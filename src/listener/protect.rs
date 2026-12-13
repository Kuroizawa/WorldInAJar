//! Glass protection and integrity (Plan 05 F, spec03 §A.35).
//!
//! # Event facts (plan 16 phase 4, UPSTREAM V5 replaced)
//!
//! * `BlockPistonExtendEvent` / `BlockPistonRetractEvent` carry the piston's world
//!   (`target-world`) and every block it would move or break (`blocks`, `event.wit:1460-1474`;
//!   host `pumpkin-core/src/block/blocks/piston/piston.rs`: the moved and the broken blocks of the
//!   handler's preview). Java (`onPistonExtend` / `onPistonRetract`): cancel when one of them is
//!   a placed jar block.
//! * `EntityExplodeEvent` (an explosion with a source) and `BlockExplodeEvent` (without one) carry
//!   the world and the blocks the explosion would destroy (`affected-blocks`); the host destroys
//!   only the list the plugins leave (`pumpkin-core/src/world/explosion.rs:909-964`). Java
//!   (`onExplosion` / `onEntityExplosion`): remove every jar block from the list; the explosion
//!   itself goes on.
//!
//! Before v0.2 both events had neither a block list nor a world: pistons were tested along the
//! push line in every world, and an explosion scheduled a repair of the jars around it. The
//! periodic integrity sweep stays (glass can still change through other paths).

use pumpkin_plugin_api::events::{
    BlockExplodeEvent, BlockPistonExtendEvent, BlockPistonRetractEvent, EntityExplodeEvent,
    EventHandler, EventPriority,
};
use pumpkin_plugin_api::world::BlockPos;
use pumpkin_plugin_api::{Context, Server};
use tracing::{debug, info};
use wiaj_core::ids::JarId;
use wiaj_core::interaction::footprint_cells;

use crate::interior::palette;
use crate::listener::no_physics_flags;
use crate::tick::Budget;
use crate::{hooks, state};

/// Placed jars verified per tick by the integrity sweep (Plan 05 F3).
const SWEEP_JARS_PER_TICK: usize = 4;
/// Ticks a "break in progress" marker shields a jar from the sweep.
const PENDING_BREAK_TTL_TICKS: u64 = 100;

/// Registers the piston and explosion handlers (blocking: they change the events).
pub fn register_events(context: &Context) -> Result<(), String> {
    context
        .register_event_handler::<BlockPistonExtendEvent, _>(PistonHandler, EventPriority::Highest, true);
    context
        .register_event_handler::<BlockPistonRetractEvent, _>(PistonHandler, EventPriority::Highest, true);
    context
        .register_event_handler::<EntityExplodeEvent, _>(ExplosionHandler, EventPriority::Highest, true);
    context
        .register_event_handler::<BlockExplodeEvent, _>(ExplosionHandler, EventPriority::Highest, true);
    Ok(())
}

/// Whether `p` in `world` is a block of a placed jar (footprint index, no host call).
fn is_jar_block(world: &str, p: &BlockPos) -> bool {
    state::with_repo(|r| r.placed_at(world, p.x, p.y, p.z).is_some()).unwrap_or(false)
}

/// Java `onPistonExtend` / `onPistonRetract`: a piston that would move or break a placed jar
/// block of its world is cancelled.
#[must_use]
pub fn piston_blocked(world: &str, blocks: &[BlockPos]) -> bool {
    let any_jar = state::with_repo(|r| r.has_placed_jars()).unwrap_or(false);
    any_jar && blocks.iter().any(|p| is_jar_block(world, p))
}

/// Java `blockList().removeIf(jar block)`: removes the placed jar blocks of `world` from an
/// explosion's block list. Returns how many were removed.
pub fn strip_jar_blocks(world: &str, blocks: &mut Vec<BlockPos>) -> usize {
    if !state::with_repo(|r| r.has_placed_jars()).unwrap_or(false) {
        return 0;
    }
    let before = blocks.len();
    blocks.retain(|p| !is_jar_block(world, p));
    before - blocks.len()
}

struct PistonHandler;

impl EventHandler<BlockPistonExtendEvent> for PistonHandler {
    async fn handle(&self, _server: Server, wiaj_event: pumpkin_plugin_api::events::EventRef<'_, BlockPistonExtendEvent>) {
        let Ok(mut event) = wiaj_event.get() else { return };
        let wiaj_out: BlockPistonExtendEvent = async move {
        if !event.cancelled && piston_blocked(&crate::worlds::key_of(&event.target_world), &event.blocks) {
            debug!("piston at {:?} would move a jar block: cancelled", event.block_pos);
            event.cancelled = true;
        }
        event
    }
        .await;
        let _ = wiaj_event.set(wiaj_out);
    }
}

impl EventHandler<BlockPistonRetractEvent> for PistonHandler {
    async fn handle(&self, _server: Server, wiaj_event: pumpkin_plugin_api::events::EventRef<'_, BlockPistonRetractEvent>) {
        let Ok(mut event) = wiaj_event.get() else { return };
        let wiaj_out: BlockPistonRetractEvent = async move {
        if !event.cancelled && piston_blocked(&crate::worlds::key_of(&event.target_world), &event.blocks) {
            debug!("piston at {:?} would pull a jar block: cancelled", event.block_pos);
            event.cancelled = true;
        }
        event
    }
        .await;
        let _ = wiaj_event.set(wiaj_out);
    }
}

struct ExplosionHandler;

impl EventHandler<EntityExplodeEvent> for ExplosionHandler {
    async fn handle(&self, _server: Server, wiaj_event: pumpkin_plugin_api::events::EventRef<'_, EntityExplodeEvent>) {
        let Ok(mut event) = wiaj_event.get() else { return };
        let wiaj_out: EntityExplodeEvent = async move {
        if !event.cancelled {
            let n = strip_jar_blocks(&crate::worlds::key_of(&event.target_world), &mut event.affected_blocks);
            if n > 0 {
                debug!("explosion at {:?}: {n} jar block(s) kept out of its block list", event.position);
            }
        }
        event
    }
        .await;
        let _ = wiaj_event.set(wiaj_out);
    }
}

impl EventHandler<BlockExplodeEvent> for ExplosionHandler {
    async fn handle(&self, _server: Server, wiaj_event: pumpkin_plugin_api::events::EventRef<'_, BlockExplodeEvent>) {
        let Ok(mut event) = wiaj_event.get() else { return };
        let wiaj_out: BlockExplodeEvent = async move {
        if !event.cancelled {
            let n = strip_jar_blocks(&crate::worlds::key_of(&event.target_world), &mut event.affected_blocks);
            if n > 0 {
                debug!("explosion at {:?}: {n} jar block(s) kept out of its block list", event.block_pos);
            }
        }
        event
    }
        .await;
        let _ = wiaj_event.set(wiaj_out);
    }
}

/// Verifies the glass footprint of `jar_id` and sets missing glass back (R3: loaded chunks only).
/// Returns the number of repaired blocks.
pub async fn integrity_jar(server: &Server, jar_id: JarId) -> u32 {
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
    let Some(world) = crate::worlds::by_key(server, rec.world()) else {
        return 0;
    };

    let mut repaired = 0u32;
    let mut chunk_cache: Option<((i32, i32), bool)> = None;
    for pos in footprint_cells(rec.outside_origin(), rec.outside_assembly()) {
        let chunk = (pos[0] >> 4, pos[2] >> 4);
        let loaded = match chunk_cache {
            Some((c, l)) if c == chunk => l,
            _ => {
                let l = world.is_chunk_loaded(chunk.0, chunk.1);
                chunk_cache = Some((chunk, l));
                l
            }
        };
        if !loaded || crate::drop::is_temp_block(pos) {
            continue;
        }
        let bp = BlockPos {
            x: pos[0],
            y: pos[1],
            z: pos[2],
        };
        if world.get_block_state_id(bp) != glass {
            debug!("integrity restores glass at {pos:?} of jar {jar_id} (tick {})", state::current_tick());
            world.set_block_state(bp, glass, no_physics_flags()).await;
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
pub async fn tick_integrity_sweep(server: &Server, budget: &mut Budget) {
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
        integrity_jar(server, id).await;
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
