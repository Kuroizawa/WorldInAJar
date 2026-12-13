//! Jar breaking handler (`BlockBreakEvent`, Plan 05 D, spec03 §A.4 / §A.5).
//!
//! `BlockBreakEvent` carries no world (`.reference/pumpkin/.../block_break.rs`): the world comes
//! from the breaking player. Non-player breaks (`player == None`: fluids, pistons, `/setblock`,
//! `/fill destroy`) of a placed jar's glass are cancelled and the jar gets an integrity check.

use pumpkin_plugin_api::events::{BlockBreakEvent, EventHandler, EventPriority};
use pumpkin_plugin_api::world::BlockPos;
use pumpkin_plugin_api::{Context, Player, Server, World};
use tracing::{debug, warn};
use wiaj_core::deferred::Action;
use wiaj_core::ids::{JarId, PlayerId};
use wiaj_core::interaction::{BreakFollowUp, break_follow_up, footprint_cells};
use wiaj_core::face::Face;
use wiaj_core::record::JarRecord;

use crate::interior::palette;
use crate::listener::{boundary_jar_at, detach, no_physics_flags};
use crate::text::{self, msg};
use crate::tick::{self, Job};
use crate::{deferred, drop, hooks, interior, items, lore, state};

/// Registers the blocking `BlockBreakEvent` handler.
pub fn register_events(context: &Context) -> Result<(), String> {
    context
        .register_event_handler::<BlockBreakEvent, _>(
            JarBreakHandler,
            EventPriority::Lowest,
            true,
        );
    Ok(())
}

struct JarBreakHandler;

// UPSTREAM V4 (replaced, plan 16 phase 4): the event names its world (`target-world`)
impl EventHandler<BlockBreakEvent> for JarBreakHandler {
    async fn handle(&self, _server: Server, wiaj_event: pumpkin_plugin_api::events::EventRef<'_, BlockBreakEvent>) {
        let Ok(mut event) = wiaj_event.get() else { return };
        let wiaj_out: BlockBreakEvent = async move {
        let pos = [event.block_pos.x, event.block_pos.y, event.block_pos.z];
        // Step 1.
        if event.cancelled {
            return event;
        }
        // A temporary plugin block (the selftest scratch barrel) is never a jar block; neither are the writes
        // of the cell materialization.
        if crate::interior::materialize::is_writing() || crate::drop::is_temp_block(pos) {
            return event;
        }

        // Hot path: O(1) footprint index in every world, then the O(1) barrier-shell test. Both
        // are pure; no host call unless the block can possibly belong to a jar.
        let candidates: Vec<(JarId, String)> = state::with_repo(|r| {
            r.placed_at_any_world(pos[0], pos[1], pos[2])
                .iter()
                .map(|j| (j.id(), j.world().to_owned()))
                .collect()
        })
        .unwrap_or_default();
        let boundary = if candidates.is_empty() {
            boundary_jar_at(pos)
        } else {
            None
        };
        if candidates.is_empty() && boundary.is_none() {
            // Not a jar block: only the preview notification (spec03 §A.5).
            if hooks::preview::active() && event.player.is_some() {
                hooks::preview::transport_block(&crate::worlds::key_of(&event.target_world), pos);
            }
            return event;
        }

        let world_name = crate::worlds::key_of(&event.target_world);
        let Some(player) = event.player.as_ref() else {
            // Non-player break. A jar can only be picked up by a player: cancel and verify. Only a
            // jar of the event's own world counts (up to 1.2.0 the world was unknown and a jar at
            // the same coordinates in any world was enough).
            if let Some((jar_id, _)) = candidates.iter().find(|(_, world)| *world == world_name) {
                event.cancelled = true;
                tick::run_later(1, Job::IntegrityJar(*jar_id));
                debug!("non-player break of jar block {pos:?} in {world_name} cancelled");
            }
            // A barrier shell block cannot be broken by fluids/pistons/explosions.
            return event;
        };

        // Step 2: not a placed-jar block of this world -> boundary protection.
        let jar_here = candidates
            .iter()
            .find(|(_, world)| *world == world_name)
            .map(|(id, _)| *id);
        let Some(jar_id) = jar_here else {
            let boundary = boundary.or_else(|| boundary_jar_at(pos));
            if boundary.is_some() && world_name == interior::world_name() {
                event.cancelled = true;
                text::send_player(player, msg::BOUNDARY_CANNOT_BE_BROKEN);
            } else if hooks::preview::active() {
                hooks::preview::transport_block(&world_name, pos);
            }
            return event;
        };

        // Step 3: reserved by a combination / detachment.
        if hooks::is_reserved(jar_id) {
            event.cancelled = true;
            text::send_player(player, msg::JAR_NOT_READY);
            return event;
        }

        // Step 4: sneaking selects detaching one part. Step 5 (`ensureBuilt`) is always true.
        let detach_requested = player.as_entity().is_sneaking();

        // Step 6: the host removes the one clicked block; the jar item is dropped by us.
        event.should_drop = false;

        // Step 7: next-tick part. The sweep must not restore the glass meanwhile.
        let now = state::current_tick();
        state::with_listener(|l| {
            l.pending_breaks.insert(jar_id, now);
        });
        let player_id = state::player_id_from_uuid(player.get_id());
        debug!("jar break {pos:?} accepted at tick {now}; AfterBreak scheduled (detach={detach_requested})");
        tick::run_later(
            1,
            Job::AfterBreak {
                jar: jar_id,
                pos,
                player: Some(player_id),
                detach: detach_requested,
                attempt: 0,
            },
        );
        hooks::preview::transport_block(&world_name, pos);
        event
    }
        .await;
        let _ = wiaj_event.set(wiaj_out);
    }
}

/// `Job::AfterBreak` (spec03 §A.4 step 7): detach a part or pick the whole jar up.
///
/// The host fires `BlockBreakEvent` on the network task and writes the air block only after the
/// handler returned, while this job runs on the server tick; the tick can start right between
/// the two. A job that still sees glass therefore looks again on the next tick (up to
/// `BREAK_LOOKS` looks, `attempt` counts them) and keeps the "break pending" shield of the
/// integrity sweep up meanwhile; only a block that stays glass counts as cancelled.
pub async fn after_break(
    server: &Server,
    jar_id: JarId,
    pos: [i32; 3],
    player: Option<PlayerId>,
    detach_requested: bool,
    attempt: u8,
) {
    debug!("AfterBreak {pos:?} tick={} attempt={attempt} detach={detach_requested}", state::current_tick());
    if after_break_step(server, jar_id, pos, player, detach_requested, attempt).await {
        tick::run_later(
            1,
            Job::AfterBreak {
                jar: jar_id,
                pos,
                player,
                detach: detach_requested,
                attempt: attempt.saturating_add(1),
            },
        );
        return;
    }
    state::with_listener(|l| {
        l.pending_breaks.remove(&jar_id);
    });
}

/// One look of [`after_break`]. Returns `true` when the broken block is still glass and the
/// host may yet remove it (look again next tick).
async fn after_break_step(
    server: &Server,
    jar_id: JarId,
    pos: [i32; 3],
    player: Option<PlayerId>,
    detach_requested: bool,
    attempt: u8,
) -> bool {
    // 7.2: the record must still be a placed jar that occupies the broken block.
    let Some(current) = state::with_repo(|r| r.by_id(jar_id).cloned()).flatten() else {
        return false;
    };
    if !current.placed() || !current.is_at(current.world(), pos[0], pos[1], pos[2]) {
        return false;
    }
    let Some(world) = crate::worlds::by_key(server, current.world()) else {
        return false;
    };
    // 7.1 adaptation: if a later handler cancelled the break the glass is still there.
    let chunk_loaded = world.is_chunk_loaded(pos[0] >> 4, pos[2] >> 4);
    if !chunk_loaded {
        return false;
    }
    let glass = palette::glass_state_id();
    let state_now = world.get_block_state_id(BlockPos {
        x: pos[0],
        y: pos[1],
        z: pos[2],
    });
    match break_follow_up(glass == Some(state_now), attempt) {
        BreakFollowUp::Proceed => {}
        BreakFollowUp::LookAgain => {
            debug!("jar break at {pos:?}: the block is still glass at look {attempt}; looking again next tick");
            return true;
        }
        BreakFollowUp::Cancelled => {
            debug!("jar break at {pos:?} was cancelled by another handler; nothing to do");
            return false;
        }
    }
    debug!("jar break at {pos:?}: block gone at look {attempt}; picking up");

    let player_handle = player.and_then(|id| server.get_player_by_uuid(state::uuid_from_player_id(id)));

    // 7.3: detach granularity is a part (spec03 §A.4 step 7.3, Plan 06 B).
    if detach_requested && current.interior_parts().len() > 1 {
        detach::detach_part(server, player_handle.as_ref(), &current, pos).await;
        return false;
    }

    // The jar may have been reserved by a combination between the break and this tick (Plan 06 F):
    // the block is already gone, so put it back and tell the breaker.
    if hooks::is_reserved(jar_id) {
        restore_glass(&world, pos).await;
        if let Some(p) = player_handle.as_ref() {
            text::send_player(p, msg::JAR_STILL_BEING_CHANGED);
        }
        return false;
    }

    pick_up(server, &world, &current, pos, player_handle.as_ref()).await;
    false
}

/// Whole pickup (spec03 §A.4 step 7.4): record, hooks, footprint -> air, item drop.
async fn pick_up(
    server: &Server,
    world: &World,
    current: &JarRecord,
    broken: [i32; 3],
    player: Option<&Player>,
) {
    // Plan 19 §2.2: a player breaking the jar leaves its front (the side that faced them, in the
    // interior frame); the rotation is kept. Pick-ups without a breaking player keep both.
    let picked = current.picked_up().and_then(|c| match player {
        Some(p) => {
            let facing = Face::from_yaw(p.get_yaw()).opposite();
            let front = wiaj_core::interaction::broken_front(c.rotation(), facing);
            c.with_front(front)
        }
        None => Ok(c),
    });
    let Ok(carried) = picked else {
        warn!("jar {} could not be marked picked up; restoring glass", current.id());
        restore_glass(world, broken).await;
        return;
    };
    // R9: persist the new state first; refuse (and restore the block) when storage is poisoned.
    let stored = state::with_repo(|r| {
        if r.is_poisoned() {
            false
        } else {
            r.put(carried.clone());
            true
        }
    })
    .unwrap_or(false);
    if !stored {
        restore_glass(world, broken).await;
        if let Some(p) = player {
            text::send_player(p, msg::STORAGE_UNAVAILABLE);
        }
        return;
    }
    hooks::preview::seal(carried.id());

    clear_footprint(world, current).await;

    // Item: id, shape, scale, occupant lore and the persisted name.
    let names = lore::visible_occupant_names(server, current.id());
    let name = state::with_repo(|r| r.name(current.id()).map(str::to_owned)).flatten();
    let assembly = current.interior_assembly().clone();
    let scale = current.scale();
    let id = current.id();
    let drop_pos = [
        f64::from(broken[0]) + 0.5,
        f64::from(broken[1]) + 0.5,
        f64::from(broken[2]) + 0.5,
    ];
    drop::drop_or_fallback(server, player, current.world(), drop_pos, true, async move || {
        items::make_jar(Some(id), &assembly, scale, &names, name.as_deref()).await
    }).await;
    lore::request_refresh(id);
}

/// Sets every footprint block that is still glass to air (spec03 §A.28 `placeFootprint(AIR)`).
/// Blocks in unloaded chunks are cleared later through the deferred queue (D12, R3).
async fn clear_footprint(world: &World, jar: &JarRecord) {
    clear_glass_positions(world, jar.world(), footprint_cells(jar.outside_origin(), jar.outside_assembly())).await;
}

/// Sets every position of `positions` that is still glass to air (no physics); positions in
/// unloaded chunks are pushed to the deferred queue (D12, R3). Notifies the preview hook for each.
pub(crate) async fn clear_glass_positions(
    world: &World,
    world_name: &str,
    positions: impl Iterator<Item = [i32; 3]>,
) {
    let glass = palette::glass_state_id();
    let mut deferred_by_chunk: std::collections::BTreeMap<(i32, i32), Vec<[i32; 3]>> =
        std::collections::BTreeMap::new();
    for pos in positions {
        let chunk = (pos[0] >> 4, pos[2] >> 4);
        if world.is_chunk_loaded(chunk.0, chunk.1) {
            let bp = BlockPos {
                x: pos[0],
                y: pos[1],
                z: pos[2],
            };
            if glass == Some(world.get_block_state_id(bp)) {
                world.set_block_state(bp, 0, no_physics_flags()).await;
            }
        } else {
            deferred_by_chunk.entry(chunk).or_default().push(pos);
        }
        hooks::preview::transport_block(world_name, pos);
    }
    for (_, positions) in deferred_by_chunk {
        deferred::push(
            world_name,
            Action::ClearBlocksIf {
                positions,
                only_if: "minecraft:glass".to_owned(),
            },
        );
    }
}

/// Puts the glass block back at `pos` (loaded chunks only).
pub(crate) async fn restore_glass(world: &World, pos: [i32; 3]) {
    if let Some(id) = palette::glass_state_id()
        && world.is_chunk_loaded(pos[0] >> 4, pos[2] >> 4)
    {
        world.set_block_state(
            BlockPos {
                x: pos[0],
                y: pos[1],
                z: pos[2],
            },
            id,
            no_physics_flags(),
        ).await;
    }
}
