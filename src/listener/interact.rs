//! Click handling (`PlayerInteractEvent`, Plan 05 E, spec03 §A.6 / §A.7 / §A.29 / §A.30).
//!
//! The clicked face and the hand come with the event (plugin API v0.2, `clicked-face`, `hand`).
//! Up to 1.2.0 neither was known: the plugin ray-traced from the eyes to find the face (UPSTREAM
//! V1, replaced in plan 16 phase 4).
//!
//! Only a main-hand event decides, as in Java (`hand == HAND`). One click can still fire the
//! event twice for the main hand (`use_item_on`, then `use_item` with the host's own ray trace),
//! so the decision is remembered per `(player, tick)`; the off-hand event of that tick repeats
//! it, so the off-hand item is not used on a click that was already handled.

use pumpkin_plugin_api::common::Hand;
use pumpkin_plugin_api::events::{
    EventHandler, EventPriority, PlayerInteractEvent, SignChangeEvent,
};
use pumpkin_plugin_api::{BlockDirection, Context, ItemStack, Player, Server};
use tracing::debug;
use wiaj_core::face::Face;
use wiaj_core::ids::{JarId, PlayerId};
use wiaj_core::item_codec::JarClass;
use wiaj_core::interaction::{
    ClickContext, ClickDecision, HeldItemKind, PortalInstallValidation, decide_click,
    validate_portal_install,
};
use wiaj_core::record::JarRecord;

use crate::spectator::SpectatorStart;
use crate::permissions::{self, perm};
use crate::text::{self, msg};
use crate::{drop, hooks, interior, items, listener, state};

/// Registers the blocking `PlayerInteractEvent` handler.
pub fn register_events(context: &Context) -> Result<(), String> {
    context
        .register_event_handler::<PlayerInteractEvent, _>(
            JarInteractHandler,
            EventPriority::Highest,
            true,
        );
    context.register_event_handler::<SignChangeEvent, _>(SignEditHandler, EventPriority::Lowest, false);
    Ok(())
}

/// Plan 18 §3.6.3: a sign edit changes the block entity only, without a place or break event.
/// The sign is probed two ticks later (the host has written the text by then): inside a jar the
/// section is rescanned and the miniature follows, outside an interior scene rereads it.
struct SignEditHandler;

impl EventHandler<SignChangeEvent> for SignEditHandler {
    async fn handle(&self, _server: Server, event: pumpkin_plugin_api::events::EventRef<'_, SignChangeEvent>) {
        let Ok(event) = event.get() else { return };
        if !event.cancelled {
            let p = event.block_pos;
            let world = crate::worlds::key_of(&event.target_world);
            queue_probe_in(world, [p.x, p.y, p.z]);
        }
    }
}

struct JarInteractHandler;

// UPSTREAM V1 / V10 (replaced, plan 16 phase 4): `clicked-face` and `hand` come with the event
impl EventHandler<PlayerInteractEvent> for JarInteractHandler {
    async fn handle(&self, server: Server, wiaj_event: pumpkin_plugin_api::events::EventRef<'_, PlayerInteractEvent>) {
        let Ok(mut event) = wiaj_event.get() else { return };
        let wiaj_out: PlayerInteractEvent = async move {
        if !matches!(event.action, pumpkin_plugin_api::events_wit::InteractAction::RightClickBlock) || event.cancelled {
            return event;
        }
        let Some(clicked) = event.clicked_pos else {
            return event;
        };
        let pos = [clicked.x, clicked.y, clicked.z];
        let player_id = state::player_id_from_uuid(event.player.get_id());
        let tick = state::current_tick();
        if !matches!(event.hand, Hand::Right) {
            // Off hand: never decides (Java `hand == HAND`); repeats this tick's main-hand decision.
            if let Some(cancelled) = recall_click(player_id, tick) {
                event.cancelled |= cancelled;
            }
            return event;
        }
        // Every right-click-block fire site sets the face (`use_item_on.rs`, `use_item.rs`).
        let Some(face) = event.clicked_face.as_ref().map(face_from_direction) else {
            return event;
        };

        // §A.19 (LOW, before the enter/exit logic): a bed inside a jar sets the jar's respawn
        // point. Names are compared by suffix; the check is a string test, no host call.
        if event.block.ends_with("_bed") {
            if let Some(cancelled) = recall_click(player_id, tick) {
                event.cancelled |= cancelled;
                return event;
            }
            if let Some(cancel) = listener::isolation::bed_click(&event.player, pos) {
                remember_click(player_id, tick, cancel);
                event.cancelled |= cancel;
                return event;
            }
        }

        // E1 early exit (pure, no host call): the block is neither a placed-jar block nor on an
        // interior exit wall.
        let candidates: Vec<(JarId, String)> = state::with_repo(|r| {
            r.placed_at_any_world(pos[0], pos[1], pos[2])
                .iter()
                .map(|j| (j.id(), j.world().to_owned()))
                .collect()
        })
        .unwrap_or_default();
        let exit_jar = listener::exit_wall_jar_at(pos);
        if candidates.is_empty() && exit_jar.is_none() {
            return event;
        }

        // De-duplicate per (player, tick).
        if let Some(cancelled) = recall_click(player_id, tick) {
            event.cancelled |= cancelled;
            return event;
        }

        let cancel = process_click(&server, &event.player, player_id, pos, face, &candidates, exit_jar).await;
        remember_click(player_id, tick, cancel);
        event.cancelled |= cancel;
        event
    }
        .await;
        if matches!(wiaj_out.action, pumpkin_plugin_api::events_wit::InteractAction::RightClickBlock)
            && !wiaj_out.cancelled
            && let Some(clicked) = wiaj_out.clicked_pos
        {
            queue_probe_in(crate::worlds::key_of(&wiaj_out.player.get_world()), [clicked.x, clicked.y, clicked.z]);
        }
        let _ = wiaj_event.set(wiaj_out);
    }
}

/// Plan 18 3.4 rule 3: a click that was not cancelled can open a door or pull a lever, which
/// changes a block without a place or break event. Two ticks later (the host has written the
/// block by then) the block is read once and a preview rescan queued when it changed. Only when
/// a preview could show the block: an occupied jar (the miniature) or an interior scene.
fn queue_probe_in(world: String, pos: [i32; 3]) {
    let miniature = state::with_scanner(|s| !s.occupied_jars.is_empty()).unwrap_or(false);
    if !miniature && !hooks::preview::active() {
        return;
    }
    let tick = state::current_tick();
    let fresh = state::with_listener(|l| {
        if l.probed.0 != tick {
            l.probed = (tick, Vec::new());
        }
        if l.probed.1.contains(&pos) || l.probed.1.len() >= MAX_PROBES_PER_TICK {
            return false;
        }
        l.probed.1.push(pos);
        true
    })
    .unwrap_or(false);
    if !fresh {
        return;
    }
    crate::tick::run_later(PROBE_DELAY_TICKS, crate::tick::Job::ProbeBlock { world, pos });
}

/// Ticks between a click and the probe of the clicked block.
const PROBE_DELAY_TICKS: u64 = 2;
/// Most probes queued per tick (a click storm costs at most this many reads two ticks later).
const MAX_PROBES_PER_TICK: usize = 32;

/// Returns the cancel decision already taken for `player` in `tick`, if any (Plan 05 E1: the
/// 2nd..4th events of one physical click repeat the first decision).
pub(crate) fn recall_click(player: PlayerId, tick: u64) -> Option<bool> {
    state::with_listener(|l| match l.interact_dedupe.get(&player) {
        Some(&(t, cancelled)) if t == tick => Some(cancelled),
        _ => None,
    })
    .flatten()
}

/// Remembers the cancel decision of the first event of `player` in `tick`.
pub(crate) fn remember_click(player: PlayerId, tick: u64, cancelled: bool) {
    state::with_listener(|l| {
        l.interact_dedupe.insert(player, (tick, cancelled));
    });
}

/// Forgets the remembered decision of `player` (selftest cleanup).
pub(crate) fn forget_click(player: PlayerId) {
    state::with_listener(|l| {
        l.interact_dedupe.remove(&player);
    });
}

/// Resolves the context, decides (pure) and performs the decided action.
/// Returns whether the event must be cancelled.
async fn process_click(
    server: &Server,
    player: &Player,
    player_id: PlayerId,
    pos: [i32; 3],
    face: Face,
    candidates: &[(JarId, String)],
    exit_jar: Option<JarRecord>,
) -> bool {
    let world_name = crate::worlds::key_of(&player.get_world());
    let jar: Option<JarRecord> = candidates
        .iter()
        .find(|(_, world)| *world == world_name)
        .and_then(|(id, _)| state::with_repo(|r| r.by_id(*id).cloned()).flatten());

    // The player's own interior session decides the exit wall (spec02 §3.4 `isExitWall`).
    let exit_inside: Option<JarRecord> = exit_jar.filter(|rec| {
        world_name == interior::world_name() && interior::session_jar(player_id) == Some(rec.id())
    });
    if jar.is_none() && exit_inside.is_none() {
        return false;
    }

    let mut held_stack: Option<ItemStack> = None;
    let mut held = HeldItemKind::Empty;
    let mut sneaking = false;
    let mut clicked_portal = false;
    let mut jar_ready = true;
    if let Some(j) = jar.as_ref() {
        // E4: main hand only, read lazily (the click concerns a jar).
        held_stack = player.get_item_in_hand(Hand::Right);
        held = classify_held(held_stack.as_ref()).await;
        sneaking = player.as_entity().is_sneaking();
        jar_ready = !hooks::is_reserved(j.id());
        clicked_portal = is_portal_click(j, face, pos);
    }

    let has_enter_permission = !clicked_portal || permissions::has(player, perm::ENTER).await;
    let interior_built = !clicked_portal || interior::ready();
    let inside_jar_placed = exit_inside.as_ref().is_none_or(JarRecord::placed);
    let on_exit_wall = exit_inside.is_some();

    let door_clogged = if clicked_portal && has_enter_permission && interior_built {
        jar.as_ref().is_some_and(|j| interior::is_clogged(server, j))
    } else if on_exit_wall && inside_jar_placed {
        exit_inside
            .as_ref()
            .is_some_and(|j| interior::is_clogged(server, j))
    } else {
        false
    };

    let ctx = ClickContext {
        sneaking,
        face,
        held,
        on_placed_jar: jar.is_some(),
        jar_ready,
        clicked_portal,
        has_enter_permission,
        interior_built,
        door_clogged,
        on_exit_wall,
        inside_jar_placed,
    };
    let decision = decide_click(&ctx);
    debug!(
        "interact {pos:?} face={} sneaking={sneaking} held={held:?} -> {decision:?}",
        face.name()
    );
    apply_decision(server, player, decision, jar.as_ref(), pos, face, held_stack).await;
    decision.should_cancel()
}

async fn apply_decision(
    server: &Server,
    player: &Player,
    decision: ClickDecision,
    jar: Option<&JarRecord>,
    pos: [i32; 3],
    face: Face,
    held_stack: Option<ItemStack>,
) {
    match decision {
        ClickDecision::Ignore => {}
        ClickDecision::NotReady | ClickDecision::EnterNotReady => {
            text::send_player(player, msg::JAR_NOT_READY);
        }
        ClickDecision::EnterNoPermission => {
            text::send_player(player, msg::NO_ENTER_PERMISSION);
        }
        ClickDecision::EnterClogged => {
            text::send_player(player, msg::DOOR_CLOGGED_ENTER);
        }
        ClickDecision::Enter => {
            if let Some(j) = jar {
                interior::enter(server, player, j).await;
            }
        }
        ClickDecision::RemovePortal => {
            if let Some(j) = jar {
                remove_portal(server, player, j, pos).await;
            }
        }
        ClickDecision::InstallPortal => {
            if let Some(j) = jar {
                install_portal(player, j, pos, face).await;
            }
        }
        ClickDecision::Attach => {
            if let (Some(j), Some(stack)) = (jar, held_stack.as_ref()) {
                listener::attach::attach(server, player, j, pos, face, stack).await;
            }
        }
        ClickDecision::ExitCarried => {
            // §A.7 step 8.3: a carried jar offers follow-carrier spectating first.
            if let Some(inside) = interior::sync_player_now(server, player)
                && !inside.placed()
            {
                match hooks::spectator::try_start(server, player, &inside).await {
                    SpectatorStart::Started => return,
                    SpectatorStart::Unavailable => {
                        text::send_player(player, msg::SPECTATOR_NOT_AVAILABLE);
                        return;
                    }
                    SpectatorStart::NoCarrier => {}
                }
            }
            exit_now(server, player).await;
        }
        ClickDecision::ExitClogged | ClickDecision::ExitPlaced => {
            let _ = interior::sync_player_now(server, player);
            exit_now(server, player).await;
        }
    }
}

async fn exit_now(server: &Server, player: &Player) {
    match interior::exit(server, player).await {
        interior::ExitResult::Clogged => text::send_player(player, msg::DOOR_CLOGGED),
        interior::ExitResult::NotReady => text::send_player(player, msg::JAR_NOT_READY),
        interior::ExitResult::Exited | interior::ExitResult::NotInside => {}
    }
}

async fn classify_held(stack: Option<&ItemStack>) -> HeldItemKind {
    let Some(s) = stack else {
        return HeldItemKind::Empty;
    };
    if items::is_empty_stack(Some(s)).await {
        HeldItemKind::Empty
    } else if items::is_jar(s).await {
        // Plan 12 D: an older copy of a recalled jar is inert (it is refused and deleted when
        // placed): it must not combine with another jar as if it were a blank one.
        if matches!(items::classify(s).await, JarClass::Stale(_)) {
            HeldItemKind::Other
        } else {
            HeldItemKind::Jar
        }
    } else if items::is_portal_side(s).await {
        HeldItemKind::PortalSide
    } else {
        HeldItemKind::Other
    }
}

/// `clickedPortal` (spec03 §A.6 step 6): the jar has a portal, the clicked face is the portal
/// face and the block is the door block.
/// Plan 19: the clicked face and block are in the outside frame (the turned portal).
fn is_portal_click(jar: &JarRecord, face: Face, pos: [i32; 3]) -> bool {
    jar.outside_door_face() == Some(face) && jar.outside_door_block() == Some(pos)
}

/// Maps the host block direction to the core [`Face`].
pub(crate) const fn face_from_direction(direction: &BlockDirection) -> Face {
    match direction {
        BlockDirection::Down => Face::Down,
        BlockDirection::Up => Face::Up,
        BlockDirection::North => Face::North,
        BlockDirection::South => Face::South,
        BlockDirection::West => Face::West,
        BlockDirection::East => Face::East,
    }
}

/// `installPortal` (spec03 §A.29).
async fn install_portal(player: &Player, jar: &JarRecord, block: [i32; 3], face: Face) {
    let origin = jar.outside_origin();
    let cell = [
        block[0].wrapping_sub(origin[0]),
        block[1].wrapping_sub(origin[1]),
        block[2].wrapping_sub(origin[2]),
    ];
    // Plan 19 §2.5: validated on the clicked outside face of the outside assembly, stored in the
    // interior frame (the cell and face turned back by R⁻¹).
    match validate_portal_install(jar.has_portal(), jar.outside_assembly(), cell, face) {
        PortalInstallValidation::AlreadyHasPortal => {
            text::send_player(player, msg::ALREADY_HAS_PORTAL);
            return;
        }
        PortalInstallValidation::FaceNotExposed => {
            text::send_player(player, msg::PORTAL_NEEDS_EXPOSED_FACE);
            return;
        }
        PortalInstallValidation::Ok => {}
    }
    let Some(interior_cell) = wiaj_core::planner::interior_cell_at(jar, block) else {
        text::send_player(player, msg::PORTAL_NEEDS_EXPOSED_FACE);
        return;
    };
    let interior_face = jar.rotation().inverse().apply_face(face);
    let Ok(updated) =
        jar.with_portal(interior_cell.x, interior_cell.y, interior_cell.z, Some(interior_face))
    else {
        text::send_player(player, msg::PORTAL_NEEDS_EXPOSED_FACE);
        return;
    };
    // R9: the record is written first; the item is consumed only after that succeeded.
    let stored = state::with_repo(|r| {
        if r.is_poisoned() {
            false
        } else {
            r.put(updated.clone());
            true
        }
    })
    .unwrap_or(false);
    if !stored {
        text::send_player(player, msg::STORAGE_UNAVAILABLE);
        return;
    }
    items::consume_main_hand(player).await;
    hooks::preview::refresh(updated.id());
    text::send_player(player, msg::PORTAL_INSTALLED);
}

/// `removePortal` (spec03 §A.30).
async fn remove_portal(server: &Server, player: &Player, jar: &JarRecord, block: [i32; 3]) {
    // Outside frame: the side item drops in front of the clicked (turned) portal face.
    let Some(old_door) = jar.outside_door_face() else {
        return;
    };
    let Ok(updated) = jar.without_portal() else {
        return;
    };
    let stored = state::with_repo(|r| {
        if r.is_poisoned() {
            false
        } else {
            r.put(updated.clone());
            true
        }
    })
    .unwrap_or(false);
    if !stored {
        text::send_player(player, msg::STORAGE_UNAVAILABLE);
        return;
    }
    hooks::preview::refresh(updated.id());
    let drop_pos = [
        f64::from(block[0]) + 0.5 + f64::from(old_door.mod_x()) * 0.6,
        f64::from(block[1]) + 0.5,
        f64::from(block[2]) + 0.5 + f64::from(old_door.mod_z()) * 0.6,
    ];
    drop::drop_or_fallback(
        server,
        Some(player),
        jar.world(),
        drop_pos,
        true,
        items::make_portal_side,
    ).await;
    text::send_player(player, msg::PORTAL_REMOVED);
}
