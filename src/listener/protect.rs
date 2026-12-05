//! Glass protection and integrity (Plan 05 F, spec03 §A.35).
//!
//! # Event facts (Plan 05 F1 / F3 open questions)
//!
//! * `BlockPistonExtendEvent` / `BlockPistonRetractEvent` carry only `block_pos` (the piston
//!   base) and `direction` (`format!("{dir:?}")`, e.g. `"North"`) — no world and no moved-block
//!   list (`pumpkin-core/src/block/blocks/piston/piston.rs:138-142`, `:176-180`). The check is
//!   therefore the line `piston + dir*k` for `k = 1..=13` against the footprint index of every
//!   world (a piston in another world next to identical coordinates can be blocked: harmless).
//! * `EntityExplodeEvent` fires once per explosion from `World::run_explosion`
//!   (`pumpkin-core/src/world/mod.rs:4139`) with `entity_id` 0, the centre `position` and the
//!   yield; `BlockExplodeEvent` (`world/explosion.rs:533`) only repeats the centre for
//!   block-destroying explosions. Neither has a block list or a world, so only
//!   `EntityExplodeEvent` is registered (non-blocking) and it schedules an integrity check.

use pumpkin_plugin_api::events::{
    BlockPistonExtendEvent, BlockPistonRetractEvent, EntityExplodeEvent, EventData, EventHandler,
    EventPriority,
};
use pumpkin_plugin_api::world::BlockPos;
use pumpkin_plugin_api::{Context, Server};
use tracing::{debug, info};
use wiaj_core::face::Face;
use wiaj_core::ids::JarId;
use wiaj_core::interaction::{footprint_cells, piston_may_touch};

use crate::interior::palette;
use crate::listener::no_physics_flags;
use crate::tick::{self, Budget, Job};
use crate::{hooks, items, state};

/// Placed jars verified per tick by the integrity sweep (Plan 05 F3).
const SWEEP_JARS_PER_TICK: usize = 4;
/// Ticks a "break in progress" marker shields a jar from the sweep.
const PENDING_BREAK_TTL_TICKS: u64 = 100;
/// Radius (blocks) in which an explosion schedules integrity checks.
const EXPLOSION_RADIUS: i32 = 16;
/// Worlds with more placed jars than this rely on the sweep only (Plan 05 F3).
const EXPLOSION_MAX_JARS_PER_WORLD: usize = 64;
/// Interval (ticks) of the anvil-rename poll (Plan 05 F2).
const RENAME_POLL_INTERVAL: u64 = 20;
/// Players examined per rename poll run.
const RENAME_PLAYERS_PER_RUN: usize = 8;

/// Registers piston (blocking) and explosion (non-blocking) handlers.
pub fn register_events(context: &Context) -> Result<(), String> {
    context
        .register_event_handler::<BlockPistonExtendEvent, _>(PistonHandler, EventPriority::Highest, true)
        .map_err(|e| format!("Failed to register piston extend handler: {e}"))?;
    context
        .register_event_handler::<BlockPistonRetractEvent, _>(PistonHandler, EventPriority::Highest, true)
        .map_err(|e| format!("Failed to register piston retract handler: {e}"))?;
    context
        .register_event_handler::<EntityExplodeEvent, _>(ExplosionHandler, EventPriority::Highest, false)
        .map_err(|e| format!("Failed to register explosion handler: {e}"))?;
    Ok(())
}

/// Pure-ish piston test: any placed jar block on `piston + dir*k`, `k = 1..=13`.
#[must_use]
pub fn piston_blocked(piston: [i32; 3], direction: &str) -> bool {
    let Some(dir) = Face::from_name(direction) else {
        return false;
    };
    state::with_repo(|r| {
        r.has_placed_jars()
            && piston_may_touch(piston, dir, |p| {
                !r.placed_at_any_world(p[0], p[1], p[2]).is_empty()
            })
    })
    .unwrap_or(false)
}

struct PistonHandler;

impl EventHandler<BlockPistonExtendEvent> for PistonHandler {
    fn handle(
        &self,
        _server: Server,
        mut event: EventData<BlockPistonExtendEvent>,
    ) -> EventData<BlockPistonExtendEvent> {
        if !event.cancelled
            && piston_blocked(
                [event.block_pos.x, event.block_pos.y, event.block_pos.z],
                &event.direction,
            )
        {
            event.cancelled = true;
        }
        event
    }
}

impl EventHandler<BlockPistonRetractEvent> for PistonHandler {
    fn handle(
        &self,
        _server: Server,
        mut event: EventData<BlockPistonRetractEvent>,
    ) -> EventData<BlockPistonRetractEvent> {
        if !event.cancelled
            && piston_blocked(
                [event.block_pos.x, event.block_pos.y, event.block_pos.z],
                &event.direction,
            )
        {
            event.cancelled = true;
        }
        event
    }
}

struct ExplosionHandler;

impl EventHandler<EntityExplodeEvent> for ExplosionHandler {
    fn handle(
        &self,
        _server: Server,
        event: EventData<EntityExplodeEvent>,
    ) -> EventData<EntityExplodeEvent> {
        let has_jars = state::with_repo(|r| r.has_placed_jars()).unwrap_or(false);
        if has_jars && !event.cancelled {
            let (x, y, z) = event.position;
            if let (Some(bx), Some(by), Some(bz)) = (floor_i32(x), floor_i32(y), floor_i32(z)) {
                tick::run_later(1, Job::IntegrityNear { pos: [bx, by, bz] });
            }
        }
        event
    }
}

fn floor_i32(v: f64) -> Option<i32> {
    if !v.is_finite() {
        return None;
    }
    let f = v.floor();
    if f < f64::from(i32::MIN) || f > f64::from(i32::MAX) {
        return None;
    }
    #[allow(clippy::cast_possible_truncation)]
    Some(f as i32)
}

/// `Job::IntegrityNear`: repairs every jar with a footprint block near `pos`.
pub fn integrity_near(server: &Server, pos: [i32; 3]) {
    let ids = state::with_repo(|r| {
        r.placed_near_any_world(pos, EXPLOSION_RADIUS, EXPLOSION_MAX_JARS_PER_WORLD)
    })
    .unwrap_or_default();
    for id in ids {
        integrity_jar(server, id);
    }
}

/// Verifies the glass footprint of `jar_id` and sets missing glass back (R3: loaded chunks only).
/// Returns the number of repaired blocks.
pub fn integrity_jar(server: &Server, jar_id: JarId) -> u32 {
    let Some(rec) = state::with_repo(|r| r.by_id(jar_id).cloned()).flatten() else {
        return 0;
    };
    if !rec.placed() || hooks::is_reserved(jar_id) {
        return 0;
    }
    let now = state::current_tick();
    let shielded = state::with_listener(|l| match l.pending_breaks.get(&jar_id) {
        Some(&t) if now.saturating_sub(t) < PENDING_BREAK_TTL_TICKS => true,
        Some(_) => {
            l.pending_breaks.remove(&jar_id);
            false
        }
        None => false,
    })
    .unwrap_or(false);
    if shielded {
        return 0;
    }
    let Some(glass) = palette::glass_state_id() else {
        return 0;
    };
    let Some(world) = server.get_world_by_name(rec.world()) else {
        return 0;
    };

    let mut repaired = 0u32;
    let mut chunk_cache: Option<((i32, i32), bool)> = None;
    for pos in footprint_cells(rec.outside_origin(), rec.assembly()) {
        let chunk = (pos[0] >> 4, pos[2] >> 4);
        let loaded = match chunk_cache {
            Some((c, l)) if c == chunk => l,
            _ => {
                let l = world.get_chunk(chunk.0, chunk.1).is_some();
                chunk_cache = Some((chunk, l));
                l
            }
        };
        if !loaded {
            continue;
        }
        let bp = BlockPos {
            x: pos[0],
            y: pos[1],
            z: pos[2],
        };
        if world.get_block_state_id(bp) != glass {
            world.set_block_state(bp, glass, no_physics_flags());
            hooks::preview::transport_block(rec.world(), pos);
            repaired = repaired.saturating_add(1);
        }
    }
    if repaired > 0 {
        info!("restored {repaired} glass block(s) of jar {jar_id}");
    }
    repaired
}

/// Tick phase: verifies [`SWEEP_JARS_PER_TICK`] placed jars per tick, round-robin (Plan 05 F3).
/// Makes no host call when no jar is placed.
pub fn tick_integrity_sweep(server: &Server, budget: &mut Budget) {
    if !state::with_repo(|r| r.has_placed_jars()).unwrap_or(false) {
        return;
    }
    let mut batch = next_sweep_batch();
    if batch.is_none() {
        let ids = state::with_repo(|r| r.placed_jar_ids()).unwrap_or_default();
        state::with_listener(|l| {
            l.sweep_ids = ids;
            l.integrity_cursor = 0;
        });
        batch = next_sweep_batch();
    }
    for id in batch.unwrap_or_default() {
        if !budget.time_left() {
            break;
        }
        integrity_jar(server, id);
    }
}

/// Returns the next jars of the current cycle, or `None` when the cycle is exhausted.
fn next_sweep_batch() -> Option<Vec<JarId>> {
    state::with_listener(|l| {
        if l.integrity_cursor >= l.sweep_ids.len() {
            return None;
        }
        let end = l
            .integrity_cursor
            .saturating_add(SWEEP_JARS_PER_TICK)
            .min(l.sweep_ids.len());
        let batch = l
            .sweep_ids
            .get(l.integrity_cursor..end)
            .map(<[JarId]>::to_vec)
            .unwrap_or_default();
        l.integrity_cursor = end;
        Some(batch)
    })
    .flatten()
}

/// Tick phase (Plan 05 F2): every 20 ticks, 8 online players round-robin; a jar item in a hand
/// whose custom name differs from the stored name renames the jar (spec03 §A.22 adaptation).
///
/// Hand memory is not needed: the item is still in hand during `BlockPlaceEvent` (see
/// `listener::place`), so only the rename sync remains.
pub fn tick_rename_poll(server: &Server, _budget: &mut Budget) {
    let now = state::current_tick();
    let due = state::with_listener(|l| {
        if now.saturating_sub(l.rename_last_tick) >= RENAME_POLL_INTERVAL {
            l.rename_last_tick = now;
            true
        } else {
            false
        }
    })
    .unwrap_or(false);
    if !due || state::with_repo(|r| r.is_empty()).unwrap_or(true) {
        return;
    }
    let players = tick::cached_players(server);
    if players.is_empty() {
        return;
    }
    let start = state::with_listener(|l| {
        let s = if l.rename_cursor >= players.len() { 0 } else { l.rename_cursor };
        l.rename_cursor = s.saturating_add(RENAME_PLAYERS_PER_RUN);
        s
    })
    .unwrap_or(0);
    for snap in players.iter().skip(start).take(RENAME_PLAYERS_PER_RUN) {
        let Some(player) = server.get_player_by_uuid(state::uuid_from_player_id(snap.id)) else {
            continue;
        };
        for hand in [
            pumpkin_plugin_api::common::Hand::Right,
            pumpkin_plugin_api::common::Hand::Left,
        ] {
            let Some(stack) = player.get_item_in_hand(hand) else {
                continue;
            };
            let Some(id) = items::jar_id(&stack) else {
                continue;
            };
            crate::doomed::saw(id);
            let Some(assembly) = items::jar_assembly(&stack) else {
                continue;
            };
            if let Some(name) = items::effective_custom_name(&stack, &assembly) {
                let changed = state::with_repo(|r| {
                    r.by_id(id).is_some_and(|rec| rec.name() != Some(name.as_str()))
                        && r.rename(id, Some(&name))
                })
                .unwrap_or(false);
                if changed {
                    debug!("jar {id} renamed to '{name}' (anvil rename sync)");
                }
            }
        }
    }
}
