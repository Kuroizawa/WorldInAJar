//! Dropping arbitrary `ItemStack`s into worlds.
//!
//! Plugin API v0.2 drops a stack natively (`world.drop-item` / `drop-item-naturally`,
//! `world.wit:1117-1120`), the same as Java's `dropItem` / `dropItemNaturally`. Up to 1.2.0 the
//! plugin had no such call and moved the stack through a temporary barrel that the host scattered
//! (UPSTREAM I1, replaced in plan 16 phase 4).
//!
//! A drop needs a loaded chunk; otherwise it fails before the stack is built and the caller falls
//! back to the inventory or the persistent deferred queue, so an item is never lost.
use std::time::Instant;

use pumpkin_plugin_api::{Entity, ItemStack, Player, Server};
use tracing::{debug, warn};
use wiaj_core::deferred::Action;

use crate::{carrier, deferred, items, state};

/// Outcome of attempting to drop an item stack into a world (Plan 05 B1).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DropResult {
    /// Item entities were spawned at the target location.
    Dropped,
    /// Dropping failed (world missing, chunk not loaded, empty stack, spawn cancelled by another
    /// plugin, ...). Nothing lies on the ground: the caller falls back to inventory/deferred from
    /// its own source (`make` again, or the blob it serialized first).
    Failed(String),
}

/// Everything [`drop_stack_ex`] learned about a drop (Plan 08 A4).
pub struct DropOutcome {
    /// Whether the stack became an item entity.
    pub result: DropResult,
    /// The new item entity (one per drop since the native drop; empty when the drop failed).
    pub entities: Vec<Entity>,
    /// A full-fidelity copy of the stack on the ground (`entity.get-item-stack`).
    pub copy: Option<ItemStack>,
}

impl DropOutcome {
    fn failed(reason: String) -> Self {
        Self {
            result: DropResult::Failed(reason),
            entities: Vec::new(),
            copy: None,
        }
    }
}

/// Returns whether any temporary plugin block is registered (no host call). Since the native drop
/// (plan 16) only the selftest's scratch barrel registers one.
#[must_use]
pub fn any_in_flight() -> bool {
    state::with_drop(|d| !d.in_flight.is_empty()).unwrap_or(false)
}

/// Returns whether a temporary plugin block is registered at `pos` (in any world; the check is
/// intentionally conservative and makes no host call). Our listeners ignore such blocks.
#[must_use]
pub fn is_temp_block(pos: [i32; 3]) -> bool {
    state::with_drop(|d| d.in_flight.iter().any(|(_, p)| *p == pos)).unwrap_or(false)
}

/// Drops an arbitrary [`ItemStack`] at `pos` in `world_name` (see the module docs).
///
/// `make` is called only once the world and chunk are ready, so a failure never consumes the
/// stack. With `natural = false` the item entity appears at exactly `pos` with zero velocity; with
/// `natural = true` at a random point of the block containing `pos`.
pub async fn drop_stack(
    server: &Server,
    world_name: &str,
    pos: [f64; 3],
    make: impl AsyncFnOnce() -> ItemStack,
    natural: bool,
) -> DropResult {
    let outcome = drop_stack_ex(server, world_name, pos, make, natural, None).await;
    if matches!(outcome.result, DropResult::Dropped) && !natural {
        // Plan 08 A1b: a stack the plugin dropped near a portal is known for certain.
        crate::transfer::items::note_plugin_drop(world_name, pos, &outcome.entities, outcome.copy).await;
    }
    outcome.result
}

// UPSTREAM I1 (replaced, plan 16 phase 4): native world.drop-item / drop-item-naturally
/// [`drop_stack`] that also reports the new entity and a copy of the stack (Plan 08 A4).
///
/// With `natural = false` the item entity appears at exactly `pos` with `velocity` (zero when
/// `None`). With `natural = true` it appears at a random point of the block that contains `pos`
/// (the host adds Java's 0.25..0.75 offset to the block corner).
pub async fn drop_stack_ex(
    server: &Server,
    world_name: &str,
    pos: [f64; 3],
    make: impl AsyncFnOnce() -> ItemStack,
    natural: bool,
    velocity: Option<[f64; 3]>,
) -> DropOutcome {
    let started = Instant::now();
    let Some(block) = floor_block(pos) else {
        return DropOutcome::failed(format!("non-finite or out-of-range drop position {pos:?}"));
    };
    let Some(world) = crate::worlds::by_key(server, world_name) else {
        return DropOutcome::failed(format!("world '{world_name}' is not loaded"));
    };
    if block[1] < world.get_min_y() || block[1] >= world.get_max_y() {
        return DropOutcome::failed(format!("drop position {pos:?} is outside the build height"));
    }
    // The host would spawn into an unloaded chunk too; the deferred queue handles those (D12).
    if !world.is_chunk_loaded(block[0] >> 4, block[2] >> 4) {
        return DropOutcome::failed(format!("chunk of {block:?} in '{world_name}' is not loaded"));
    }

    // Only now build the stack: every failure above leaves it unbuilt.
    let stack = make().await;
    if items::is_empty_stack(Some(&stack)).await {
        return DropOutcome::failed("empty stack".to_owned());
    }
    // Plan 07 C1: remember which jar (if any) is being dropped, before the stack is consumed.
    let dropped_jar = items::jar_id(&stack).await;
    let entity = if natural {
        let corner = [f64::from(block[0]), f64::from(block[1]), f64::from(block[2])];
        world.drop_item_naturally((corner[0], corner[1], corner[2]), stack).await
    } else {
        world.drop_item((pos[0], pos[1], pos[2]), stack).await
    };
    // Another plugin may cancel the spawn event: the host still returns the entity, which never
    // entered the world. It is neither indexed nor removed then (a merged or picked-up item is
    // removed), so the caller rebuilds the stack instead of losing it.
    let indexed = i32::try_from(entity.get_id())
        .ok()
        .is_none_or(|id| world.get_entity_by_id(id).is_some());
    if !indexed && !entity.is_dead() {
        return DropOutcome::failed("the item entity was not added to the world (spawn cancelled)".to_owned());
    }
    if !natural && let Some(v) = velocity {
        entity.set_velocity((v[0], v[1], v[2]));
    }
    if let Some(jar) = dropped_jar {
        let u = entity.get_uuid();
        let uuid = (u128::from(u.high) << 64) | u128::from(u.low);
        carrier::note_item_entity(jar, world_name, pos, Some(uuid));
    }
    // A full-fidelity copy of what lies on the ground (tracking handle of Plan 08).
    let copy = entity.get_item_stack();
    debug!(
        "drop_stack ok at {world_name} {pos:?} (natural={natural}) in {:?}",
        started.elapsed()
    );
    DropOutcome {
        result: DropResult::Dropped,
        entities: vec![entity],
        copy,
    }
}

/// Attempts `drop_stack`; if it fails, falls back to [`give_or_defer`] so no item is ever lost
/// (Plan 05 B2, Workflow R9).
pub async fn drop_or_fallback(
    server: &Server,
    player: Option<&Player>,
    world_name: &str,
    pos: [f64; 3],
    natural: bool,
    make: impl AsyncFn() -> ItemStack,
) {
    if let DropResult::Failed(reason) = drop_stack(server, world_name, pos, &make, natural).await {
        warn!("drop_stack failed at {world_name} {pos:?} ({reason}); using give_or_defer fallback");
        let _ = give_or_defer(player, world_name, pos, make).await;
    }
}

/// Fallback when [`drop_stack`] cannot drop an item: inserts into `player`'s inventory when
/// possible, otherwise pushes a persistent `Action::DropItem` into the deferred queue so the item
/// is never discarded (Plan 05 B2, Workflow R9). Returns the deferred entry id when queued.
pub async fn give_or_defer(
    player: Option<&Player>,
    world_name: &str,
    pos: [f64; 3],
    make: impl AsyncFn() -> ItemStack,
) -> Option<u64> {
    let mut stack = make().await;
    if let Some(p) = player {
        match items::give_stack(p, stack).await {
            None => {
                // The jar is in the inventory now: let the next scan record the holder (plan 07 C1).
                carrier::request_scan(state::player_id_from_uuid(p.get_id()), carrier::ScanHint::default());
                return None;
            }
            Some(leftover) => stack = leftover,
        }
    }
    if let Some(jar) = items::jar_id(&stack).await {
        // Deferred drop: the item will appear at `pos` once its chunk loads.
        carrier::note_item_entity(jar, world_name, pos, None);
    }
    let blob = items::item_stack_to_blob(&stack).await;
    Some(deferred::push(world_name, Action::DropItem { pos, item: blob }))
}

/// Floors a finite world position to block coordinates, or `None` when out of `i32` range.
fn floor_block(pos: [f64; 3]) -> Option<[i32; 3]> {
    let mut out = [0i32; 3];
    for (slot, v) in out.iter_mut().zip(pos) {
        if !v.is_finite() {
            return None;
        }
        let f = v.floor();
        // Keep a margin so neighbour offsets cannot overflow.
        if f < f64::from(i32::MIN) + 2.0 || f > f64::from(i32::MAX) - 2.0 {
            return None;
        }
        *slot = f as i32;
    }
    Some(out)
}
