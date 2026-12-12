//! Sending an inventory stack into a carried jar (Plan 08 C2, spec03 §A.26 step 4 / §B.4,
//! UPSTREAM G1).
//!
//! Java inserted the **cursor** stack into a carried jar the player clicked. The cursor cannot be
//! written on Pumpkin (the click event applies only `cancelled`), so the gesture becomes: hover
//! the carried jar in your own inventory and press a hotbar number key (`1`–`9`) or `F` (swap
//! with the off hand). The click is cancelled and the stack of the **named hotbar slot / off
//! hand** is sent into the jar: hoppers touching the inside of the portal wall first, the rest
//! dropped inside with the inward velocity `0.18` / `0.05` (persisted when the interior is not
//! loaded). The source slot is cleared only after the stack was handed over.
//!
//! Nothing is duplicated: the stack is a copy read from server-side state; the slot is cleared
//! right after the hand-over inside the same handler, and the cancel makes the host resend the
//! slots.

use pumpkin_plugin_api::common::ClickType;
use pumpkin_plugin_api::events::{EventHandler, EventPriority, InventoryClickEvent};
use pumpkin_plugin_api::{Context, Player, Server};
use tracing::debug;
use wiaj_core::ids::JarId;

use crate::interior::world;
use crate::text::{self, msg};
use crate::transfer::items as transfer_items;
use crate::{carrier, hooks, items, state};

/// Window slot of the off hand in the player's own inventory screen.
const WINDOW_OFFHAND: i16 = 45;
/// `hotbar_button` the client sends for the swap-with-off-hand key `F`.
const BUTTON_OFFHAND: i32 = 40;
/// Player inventory slot of the off hand.
const PLAYER_OFFHAND_SLOT: u8 = 40;

struct SlotInsert;

/// Registers the blocking click handler.
pub fn register_events(context: &Context) -> Result<(), String> {
    context
        .register_event_handler::<InventoryClickEvent, _>(SlotInsert, EventPriority::Normal, true);
    Ok(())
}

/// Maps a window slot of the player's own inventory screen to a player inventory slot
/// (`9..=35` main storage, `36..=44` hotbar, `45` off hand; crafting / armor slots are `None`).
#[must_use]
pub fn window_to_player_slot(raw: i16) -> Option<u8> {
    match raw {
        9..=35 => u8::try_from(raw).ok(),
        36..=44 => u8::try_from(raw - 36).ok(),
        WINDOW_OFFHAND => Some(PLAYER_OFFHAND_SLOT),
        _ => None,
    }
}

/// The player inventory slot named by the key of a `NumberKey` click (`0..=8` hotbar, `40` off
/// hand).
#[must_use]
pub fn source_slot(button: i32) -> Option<u8> {
    match button {
        0..=8 => u8::try_from(button).ok(),
        BUTTON_OFFHAND => Some(PLAYER_OFFHAND_SLOT),
        _ => None,
    }
}

// UPSTREAM G1: cursor item cannot be written: hover + hotbar key gesture (v0.2 set-cursor-item)
impl EventHandler<InventoryClickEvent> for SlotInsert {
    async fn handle(&self, server: Server, wiaj_event: pumpkin_plugin_api::events::EventRef<'_, InventoryClickEvent>) {
        let Ok(mut event) = wiaj_event.get() else { return };
        let wiaj_out: InventoryClickEvent = async move {
        if event.cancelled || event.window_type.is_some() {
            return event;
        }
        // `NumberKey`: hover a carried jar and press a hotbar key / F (plan 08). `ShiftRight`: a
        // shift-right click on a jar item in the own inventory inspects it (plan 11, spec03 §A.26
        // step 3). Both consume (cancel) the click.
        let consumed = match event.click_type {
            ClickType::NumberKey => on_swap_click(&server, &event).await,
            ClickType::ShiftRight => crate::spectator::on_inventory_click(&event).await,
            _ => false,
        };
        if consumed {
            event.cancelled = true;
        }
        event
    }
        .await;
        let _ = wiaj_event.set(wiaj_out);
    }
}

/// Handles a number-key / swap-off-hand click in the player's own inventory. Returns `true` when
/// the click was consumed (the caller cancels it).
async fn on_swap_click(server: &Server, event: &InventoryClickEvent) -> bool {
    let (Some(hover), Some(source)) = (window_to_player_slot(event.slot), source_slot(event.hotbar_button)) else {
        debug!("swap click: window slot {} / button {} are not inventory slots", event.slot, event.hotbar_button);
        return false;
    };
    if hover == source {
        debug!("swap click: the key names the hovered slot itself");
        return false;
    }
    let player: &Player = &event.player;
    // The hovered stack is read from the inventory: the event's own copy is absent when the
    // host reports the click through its "window out of sync" path (observed with the bot).
    let clicked = match event.clicked_item.as_ref() {
        Some(c) => items::jar_id(c).await,
        None => items::jar_id_opt(player.get_inventory_item(hover).as_ref()).await,
    };
    let Some(target_id) = clicked else {
        return false;
    };
    let Some(rec) = state::with_repo(|r| r.by_id(target_id).cloned()).flatten() else {
        debug!("swap click on an unknown jar {target_id}");
        return false;
    };
    // The jar must be carried (not placed) and have a portal.
    if rec.placed() || !rec.has_portal() {
        debug!("swap click on jar {target_id}: placed={} portal={}; vanilla swap", rec.placed(), rec.has_portal());
        return false;
    }
    let Some(stack) = player.get_inventory_item(source) else {
        debug!("swap click on jar {target_id}: source slot {source} is empty; vanilla swap");
        return false;
    };
    if items::is_empty_stack(Some(&stack)).await {
        return false;
    }
    // A jar never goes into itself (by id) nor into a jar it contains.
    let moving: Option<JarId> = items::jar_id(&stack).await;
    if let Some(m) = moving
        && !crate::topology::may_enter(m, target_id)
    {
        debug!("slot insert refused: jar {m} may not enter jar {target_id}");
        return false;
    }
    if !world::ready() || hooks::is_reserved(target_id) {
        text::send_player(player, msg::JAR_NOT_READY);
        return true;
    }
    let now = state::current_tick();
    if !transfer_items::insert_into_jar(server, &rec, stack, moving, now).await {
        return false;
    }
    // Handed over (hopper, drop or persisted queue): now the source slot may be cleared.
    player.set_inventory_item(source, None).await;
    if moving.is_some() {
        carrier::request_scan(state::player_id_from_uuid(player.get_id()), carrier::ScanHint::default());
    }
    debug!("slot {source} of {} sent into carried jar {target_id}", player.get_name());
    true
}
