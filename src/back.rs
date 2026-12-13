//! `/jar back` (plan 12 B/C, spec02 §4.2 and §5.5–5.6): the chest menu of the jars that remember
//! the player as their last holder.
//!
//! **Click events carry no GUI identity** (UPSTREAM G3): the only thing a click says about the
//! window is its type. So the plugin remembers which menu each player has open
//! ([`state::BackMenu`]), set when the menu is opened and cleared on `InventoryCloseEvent`, on
//! quit, and when a click shows that the player is no longer in a 9×6 window. While a menu is
//! open **every** click of that player is cancelled, in the top and the bottom inventory, so a
//! display item can never be taken and the player's own items cannot be moved into the menu.
//!
//! Recalling and page changes are done by a queued job one tick after the click (never inside the
//! click event, where the host is still in the middle of the packet). A recall closes the menu
//! first, as Java does (spec02 §5.6 step 6, `player.close-inventory`); a page change opens the new
//! page. Up to 1.2.0 the plugin could not close a menu and refreshed it after a recall instead
//! (UPSTREAM G4, replaced in plan 16 phase 4).

use pumpkin_plugin_api::command::{CommandError, CommandSender, ConsumedArgs};
use pumpkin_plugin_api::commands::CommandHandler;
use pumpkin_plugin_api::events::{
    EventHandler, EventPriority, InventoryClickEvent, InventoryCloseEvent, PlayerLeaveEvent,
};
use pumpkin_plugin_api::gui::Gui;
use pumpkin_plugin_api::{Context, ItemStack, Player, Screen, Server};
use tracing::{debug, info};
use wiaj_core::back_menu::{self, INDICATOR_SLOT, MenuClick, NEXT_SLOT, PREV_SLOT};
use wiaj_core::ids::{JarId, PlayerId};
use wiaj_core::item_codec::{self, JarClass};
use wiaj_core::record::JarRecord;

use crate::permissions::{self, perm};
use crate::state::BackMenu;
use crate::tick::{self, Job};
use crate::text::{self, msg};
use crate::{carrier, items, recall, state};

/// The window type of the menu.
const MENU_SCREEN: Screen = Screen::Generic9x6;

/// What a click on the menu asked for (data only: it travels through [`Job::Back`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    /// Show page `page` (previous / next arrows).
    Open {
        /// Zero-based page.
        page: usize,
    },
    /// Recall `jar`, then show page `page` again.
    Retrieve {
        /// The jar of the clicked slot.
        jar: JarId,
        /// The page the click came from.
        page: usize,
    },
}

fn pid_of(player: &Player) -> PlayerId {
    state::player_id_from_uuid(player.get_id())
}

// ---------------------------------------------------------------------------------------------
// The command
// ---------------------------------------------------------------------------------------------

/// `/jar back` (spec02 §4.2): players only, then the `WorldInAJar:back` permission, then the menu.
pub struct BackHandler;

impl CommandHandler for BackHandler {
    async fn handle(
        &self,
        sender: CommandSender,
        _server: Server,
        _args: ConsumedArgs,
    ) -> Result<i32, CommandError> {
        let Some(player) = sender.as_player() else {
            text::send_sender(&sender, msg::PLAYERS_ONLY);
            return Ok(1);
        };
        if !permissions::has(&player, perm::BACK).await {
            text::send_player(&player, msg::NO_PERMISSION);
            return Ok(1);
        }
        open(&player).await;
        Ok(1)
    }
}

// UPSTREAM G4: no API to close a GUI (v0.2 player.close-inventory)
/// `open(player)` (spec02 §5.5): the jars whose last holder is the player, sorted by the jar id's
/// string. Nothing to show: `§cNo jars remember you as their last holder.`
pub async fn open(player: &Player) {
    let pid = pid_of(player);
    let jars = jars_of(pid);
    if jars.is_empty() {
        text::send_player(player, msg::BACK_NONE);
        return;
    }
    show(player, pid, &jars, 0).await;
}

/// Every record whose last holder is `pid`, ascending by the id's string (lexicographic UUID
/// order, spec02 §5.5 step 1). Placed and carried jars alike.
fn jars_of(pid: PlayerId) -> Vec<JarRecord> {
    state::with_repo(|r| {
        let mut v: Vec<JarRecord> = r.all().filter(|j| j.last_holder() == Some(pid)).cloned().collect();
        v.sort_by_cached_key(|j| j.id().to_string());
        v
    })
    .unwrap_or_default()
}

// ---------------------------------------------------------------------------------------------
// Building and showing a page
// ---------------------------------------------------------------------------------------------

/// A display-only stack without any jar custom data (spec02 §5.5 `displayItem`): even a leaked
/// menu item can never act as a jar.
async fn display_item(jar: &JarRecord) -> ItemStack {
    let stack = ItemStack::new(item_codec::JAR_MATERIAL, 1);
    stack.set_custom_name(Some(text::legacy(jar.name().unwrap_or(item_codec::ITEM_NAME)))).await;
    let second = if jar.placed() {
        msg::back_placed(&wiaj_core::world_key::display_name(jar.world()), jar.x(), jar.y(), jar.z())
    } else {
        msg::BACK_LORE_LOOSE.to_owned()
    };
    stack.set_lore(vec![
        text::legacy(&msg::back_footprint(jar.outside_assembly().width(), jar.outside_assembly().height(), jar.outside_assembly().depth())),
        text::legacy(&second),
        text::legacy(msg::BACK_LORE_CLICK),
    ]).await;
    stack
}

async fn named_item(key: &str, name: &str) -> ItemStack {
    let stack = ItemStack::new(key, 1);
    stack.set_custom_name(Some(text::legacy(name))).await;
    stack
}

// UPSTREAM G3 (kept, plan 16 phase 4: `event.wit:225-235`): no GUI identity in click events:
// per-player open-menu map
/// Opens page `page` of the menu for `jars` (the whole sorted, non-empty list) and remembers it. A
/// page past the end shows the last one.
async fn show(player: &Player, pid: PlayerId, jars: &[JarRecord], page: usize) {
    let layout = back_menu::layout(jars.len(), page);
    let gui = Gui::new(MENU_SCREEN, text::legacy(msg::BACK_TITLE));
    // Both flags are copied by the host when the menu is opened: set them first.
    gui.set_allow_grab_items(false).await;
    gui.set_allow_put_items(false).await;
    let mut ids: Vec<JarId> = Vec::with_capacity(layout.count);
    for (slot, jar) in jars.iter().skip(layout.first).take(layout.count).enumerate() {
        if let Ok(slot) = u32::try_from(slot) {
            gui.set_item(slot, display_item(jar).await).await;
            ids.push(jar.id());
        }
    }
    if layout.paginated() {
        gui.set_item(
            slot_u32(INDICATOR_SLOT),
            named_item("minecraft:paper", &msg::back_page(layout.page, layout.pages)).await,
        ).await;
        if layout.has_prev() {
            gui.set_item(slot_u32(PREV_SLOT), named_item("minecraft:arrow", msg::BACK_PREV_PAGE).await).await;
        }
        if layout.has_next() {
            gui.set_item(slot_u32(NEXT_SLOT), named_item("minecraft:arrow", msg::BACK_NEXT_PAGE).await).await;
        }
    }
    let menu = BackMenu {
        page: layout.page,
        jars: ids,
        total: layout.total,
        opened_tick: state::current_tick(),
        busy: false,
    };
    // No lock is held here: `open_gui` closes a screen that is already open and fires its
    // `InventoryCloseEvent` inside the call, which clears the old entry. The new entry is
    // written after it returns, so that event cannot remove it.
    player.open_gui(gui).await;
    state::with_back(|b| b.open.insert(pid, menu));
}

fn slot_u32(slot: usize) -> u32 {
    u32::try_from(slot).unwrap_or(0)
}

// ---------------------------------------------------------------------------------------------
// Clicks
// ---------------------------------------------------------------------------------------------

struct BackClick;

// UPSTREAM G2 (kept, plan 16 phase 4: `events/player.rs:247-258`): click events apply only
// `cancelled`
impl EventHandler<InventoryClickEvent> for BackClick {
    async fn handle(&self, _server: Server, wiaj_event: pumpkin_plugin_api::events::EventRef<'_, InventoryClickEvent>) {
        let Ok(mut event) = wiaj_event.get() else { return };
        let was_cancelled = event.cancelled;
        let wiaj_out: InventoryClickEvent = async move {
        let pid = pid_of(&event.player);
        let Some(menu) = state::with_back(|b| b.open.get(&pid).cloned()).flatten() else {
            return guard_stale_click(event, pid).await;
        };
        if event.window_type != Some(MENU_SCREEN) {
            // The player's window is not a 9×6 chest any more (a close the plugin did not hear
            // of, e.g. the client closed its side only): the menu is gone, the click is theirs.
            state::with_back(|b| b.open.remove(&pid));
            debug!(
                "{}: a click in {:?} shows the back menu (open for {} ticks) is gone",
                event.player.get_name(),
                event.window_type,
                state::current_tick().saturating_sub(menu.opened_tick)
            );
            return guard_stale_click(event, pid).await;
        }
        // Spec02 §5.6 step 2: every click while the menu is open is cancelled, whatever the slot.
        event.cancelled = true;
        if menu.busy {
            return event;
        }
        let layout = back_menu::layout(menu.total, menu.page);
        let action = match back_menu::click_at(&layout, i32::from(event.raw_slot)) {
            MenuClick::Jar(index) => menu
                .jars
                .get(index.saturating_sub(layout.first))
                .map(|&jar| Action::Retrieve { jar, page: layout.page }),
            MenuClick::Prev => Some(Action::Open {
                page: layout.page.saturating_sub(1),
            }),
            MenuClick::Next => Some(Action::Open {
                page: layout.page.saturating_add(1),
            }),
            MenuClick::None => None,
        };
        if let Some(action) = action {
            // One action per menu: the job replaces the menu, which clears the flag.
            state::with_back(|b| {
                if let Some(m) = b.open.get_mut(&pid) {
                    m.busy = true;
                }
            });
            tick::run_later(1, Job::Back { player: pid, action });
        }
        event
    }
        .await;
        // The host's write-back clears `clicked-item` and `cursor` for every later handler
        // (UPSTREAM G2): write back only a new cancel, the one field these handlers change.
        if wiaj_out.cancelled && !was_cancelled {
            let _ = wiaj_event.set(wiaj_out);
        }
    }
}

/// A click of a player who has no menu open: a stale jar item named by the click is dealt with
/// (plan 12 D: stale copies are deleted on sight wherever the plugin meets them).
async fn guard_stale_click(mut event: InventoryClickEvent, pid: PlayerId) -> InventoryClickEvent {
    let clicked = stale_jar_opt(event.clicked_item.as_ref()).await;
    let cursor = stale_jar_opt(event.cursor.as_ref()).await;
    let container = event.window_type.is_some();
    if let Some(jar) = clicked {
        // The item must not move. Cancelling is safe: it is the clicked slot, not the cursor.
        event.cancelled = true;
        tick::run_later(1, Job::PurgeStale { player: pid, jar, container });
    }
    if let Some(jar) = cursor {
        // Never cancel for a stale cursor item (it could never be put down): the click lands it
        // somewhere, and the purge looks where it landed.
        tick::run_later(1, Job::PurgeStale { player: pid, jar, container });
        tick::run_later(3, Job::PurgeStale { player: pid, jar, container });
    }
    event
}

/// `Some(jar)` when `stack` is a stale jar item. One host call for anything that is not a jar.
async fn stale_jar_opt(stack: Option<&ItemStack>) -> Option<JarId> {
    match stack {
        Some(s) => stale_jar(s).await,
        None => None,
    }
}

async fn stale_jar(stack: &ItemStack) -> Option<JarId> {
    if !items::is_jar(stack).await {
        return None;
    }
    match items::classify(stack).await {
        JarClass::Stale(id) => Some(id),
        JarClass::Fresh(_) | JarClass::NotJar => None,
    }
}

/// `Job::PurgeStale`: the player's inventory and ender chest are read once (the carrier scan
/// deletes stale copies), and with a container window open the container in front of them is swept.
pub async fn run_purge(server: &Server, pid: PlayerId, jar: JarId, container: bool) {
    let Some(player) = server.get_player_by_uuid(state::uuid_from_player_id(pid)) else {
        return;
    };
    carrier::run_scan_job(server, pid, &carrier::ScanHint::default()).await;
    if container {
        recall::purge_open_container(&player, jar).await;
    }
}

// ---------------------------------------------------------------------------------------------
// Close, quit
// ---------------------------------------------------------------------------------------------

struct BackClose;

impl EventHandler<InventoryCloseEvent> for BackClose {
    async fn handle(&self, _server: Server, wiaj_event: pumpkin_plugin_api::events::EventRef<'_, InventoryCloseEvent>) {
        let Ok(event) = wiaj_event.get() else { return };
        let wiaj_out: InventoryCloseEvent = async move {
        let pid = pid_of(&event.player);
        let was_open = state::with_back(|b| b.open.remove(&pid).is_some()).unwrap_or(false);
        if was_open {
            debug!("back menu of {} closed ({:?})", event.player.get_name(), event.window_type);
        }
        event
    }
        .await;
        let _ = wiaj_event.set(wiaj_out);
    }
}

struct BackQuit;

impl EventHandler<PlayerLeaveEvent> for BackQuit {
    async fn handle(&self, _server: Server, wiaj_event: pumpkin_plugin_api::events::EventRef<'_, PlayerLeaveEvent>) {
        let Ok(event) = wiaj_event.get() else { return };
        let wiaj_out: PlayerLeaveEvent = async move {
        forget_player(pid_of(&event.player));
        event
    }
        .await;
        let _ = wiaj_event.set(wiaj_out);
    }
}

/// Forgets the menu of a player who quit.
pub fn forget_player(pid: PlayerId) {
    state::with_back(|b| b.open.remove(&pid));
}

/// Whether `pid` has a menu open (selftest, diagnostics).
#[must_use]
pub fn has_menu(pid: PlayerId) -> bool {
    state::with_back(|b| b.open.contains_key(&pid)).unwrap_or(false)
}

/// Registers the click handler (blocking: it cancels), the close handler and the quit handler.
///
/// Registered **before** every other `InventoryClickEvent` handler: the handlers of one event run
/// in registration order and each sees the previous one's result, so the menu's cancellation is
/// already in place when the others look (the slot-insert handler returns early on a cancelled
/// click).
pub fn register_events(context: &Context) -> Result<(), String> {
    context
        .register_event_handler::<InventoryClickEvent, _>(BackClick, EventPriority::Highest, true);
    context
        .register_event_handler::<InventoryCloseEvent, _>(BackClose, EventPriority::Normal, false);
    context
        .register_event_handler::<PlayerLeaveEvent, _>(BackQuit, EventPriority::Normal, false);
    Ok(())
}

// ---------------------------------------------------------------------------------------------
// The job
// ---------------------------------------------------------------------------------------------

/// `Job::Back`: the action of an accepted click, one tick after it.
pub async fn run_action(server: &Server, pid: PlayerId, action: Action) {
    let Some(player) = server.get_player_by_uuid(state::uuid_from_player_id(pid)) else {
        forget_player(pid);
        return;
    };
    let page = match action {
        Action::Open { page } => page,
        Action::Retrieve { jar, .. } => {
            // UPSTREAM G4 (replaced, plan 16 phase 4): the menu closes before the recall (spec02
            // §5.6 step 6). Only our own menu is closed: when the player closed it meanwhile or
            // another window replaced it, the close event has already forgotten it.
            close_menu(&player, pid).await;
            // Recall is validated again at click time (spec02 §5.7 / note 50): the list shown may
            // be stale. `retrieve` sends the success message; a refusal is sent here.
            match recall::retrieve(server, &player, jar).await {
                Ok(report) => debug!("recall of {jar} for {}: {report:?}", player.get_name()),
                Err(refusal) => {
                    info!("recall of {jar} refused for {}: {refusal:?}", player.get_name());
                    text::send_player(&player, refusal.message());
                }
            }
            return;
        }
    };
    // The player may have closed the menu meanwhile: then there is no page to change.
    if !has_menu(pid) {
        return;
    }
    let jars = jars_of(pid);
    if jars.is_empty() {
        // Every jar was recalled elsewhere since the menu was opened: close it, as `/jar back`
        // with nothing to show would not have opened one.
        close_menu(&player, pid).await;
        text::send_player(&player, msg::BACK_NONE);
        return;
    }
    show(&player, pid, &jars, page).await;
}

/// Closes the back menu of `pid` if it is still the open window, and forgets it.
async fn close_menu(player: &Player, pid: PlayerId) {
    if has_menu(pid) && player.has_open_inventory() {
        // Fires `InventoryCloseEvent` (host `player.rs:7164-7221`), whose handler forgets the menu.
        player.close_inventory().await;
    }
    forget_player(pid);
}
