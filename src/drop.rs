//! Dropping arbitrary `ItemStack`s into worlds through Pumpkin's native container scatter.
//!
//! There is no "drop item" API and no command may be used (ops would see the command feedback).
//! Instead a temporary barrel is placed in a free, loaded air block, the real `ItemStack` (all
//! data components intact) is moved into its slot 0, and the barrel is replaced by air **without**
//! `SKIP_BLOCK_ENTITY_REPLACED_CALLBACK`. Pumpkin then runs the block entity's replace callback,
//! which scatters the inventory as item entities (`World::scatter_inventory` →
//! `World::scatter_stack`, the same code that drops a broken chest's contents). The barrel exists
//! only for the duration of this synchronous call and is never visible to clients.
//!
//! Flags used (verified in the pinned Pumpkin source, `crates/pumpkin-core/src/world/mod.rs`):
//! - Placing the barrel uses `BlockFlags::empty()`. The barrel's block entity is created by
//!   `BlockRegistry::on_placed`, which `on_block_state_set` skips under
//!   `SKIP_BLOCK_ADDED_CALLBACK` (`if !flags.contains(BlockFlags::SKIP_BLOCK_ADDED_CALLBACK) &&
//!   is_new_block { self.on_block_placed(..) }`), so that flag must NOT be set. Without
//!   `NOTIFY_LISTENERS` clients never see the barrel; without `NOTIFY_NEIGHBORS` no
//!   `on_state_replaced`/comparator/observer updates run (shape updates of neighbours cannot be
//!   suppressed through the v0.1 WIT flags).
//! - Restoring the original (air) state uses `BlockFlags::NOTIFY_LISTENERS` only. The scatter runs
//!   in `if !flags.contains(BlockFlags::SKIP_BLOCK_ENTITY_REPLACED_CALLBACK) {
//!   entity.on_block_replaced(self, position); }`, so that flag must NOT be set.
//!   `NOTIFY_LISTENERS` makes sure a client that was sent the chunk during the window is healed.
//! - Abort paths (container unavailable, stack rejected) restore the air state **with**
//!   `SKIP_BLOCK_ENTITY_REPLACED_CALLBACK`: the barrel is empty, nothing may scatter.

use std::time::Instant;

use pumpkin_plugin_api::block_entity::{BlockEntityType, ContainerBlockEntity};
use pumpkin_plugin_api::world::{BlockFlags, BlockPos};
use pumpkin_plugin_api::{Entity, EntityType, ItemStack, Player, Server, World};
use tracing::{debug, error, warn};
use wiaj_core::deferred::Action;

use crate::interior::palette;
use crate::{carrier, deferred, items, listener, state};

/// Maximum distance (blocks) between the drop block centre and a scattered item entity for it to
/// be considered "ours" when relocating to an exact spot (`natural = false`).
const RELOCATE_RADIUS: f64 = 1.5;

/// Outcome of attempting to drop an item stack into a world (Plan 05 B1).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DropResult {
    /// Item entities were spawned at the target location.
    Dropped,
    /// Dropping failed (world missing, no loaded free block, container unavailable, ...). The
    /// stack was **not** consumed: the caller falls back to inventory/deferred.
    Failed(String),
}

/// Everything [`drop_stack_ex`] learned about a drop (Plan 08 A4).
pub struct DropOutcome {
    /// Whether the stack became item entities.
    pub result: DropResult,
    /// The new item entities (`natural = false` only; relocated to the exact drop position with
    /// the requested velocity). The scatter splits stacks of more than 10 items into several
    /// entities of unknown counts.
    pub entities: Vec<Entity>,
    /// A full-fidelity copy of the dropped stack taken from the barrel before the scatter
    /// (`ItemStack` cannot be cloned). Only meaningful when exactly one entity exists.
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

/// Returns whether any temporary drop barrel is currently in flight (no host call).
#[must_use]
pub fn any_in_flight() -> bool {
    state::with_drop(|d| !d.in_flight.is_empty()).unwrap_or(false)
}

/// Returns whether a temporary drop barrel is currently placed at `pos` (in any world; the check
/// is intentionally conservative and makes no host call).
#[must_use]
pub fn is_temp_block(pos: [i32; 3]) -> bool {
    state::with_drop(|d| d.in_flight.iter().any(|(_, p)| *p == pos)).unwrap_or(false)
}

/// Drops an arbitrary [`ItemStack`] at `pos` in `world_name` through a temporary barrel whose
/// inventory Pumpkin scatters as item entities (see the module docs).
///
/// `make` is called only once the barrel's container is ready, so a failure never consumes the
/// stack. With `natural = false` the new item entities are moved to exactly `pos` with zero
/// velocity; with `natural = true` the scatter's own random offset/velocity is kept.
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

// UPSTREAM I1: drop an arbitrary stack: bat death-drop + barrel scatter (v0.2 world.drop-item)
/// [`drop_stack`] that also reports the new entities and a copy of the stack (Plan 08 A4).
///
/// With `natural = false` every new item entity is moved to exactly `pos` and gets `velocity`
/// (zero when `None`).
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
    let Some(barrel) = barrel_state_id() else {
        return DropOutcome::failed("minecraft:barrel could not be resolved".to_owned());
    };
    let Some((target, original)) = pick_block(&world, world_name, block) else {
        return DropOutcome::failed(format!(
            "no loaded free air block at or next to {block:?} in '{world_name}'"
        ));
    };

    // Existing item entities, so only the freshly scattered ones are relocated (exact drops only).
    let before: Vec<u32> = if natural { Vec::new() } else { item_entity_ids(&world) };

    let target_arr = [target.x, target.y, target.z];
    state::with_drop(|d| {
        d.in_flight.insert((world_name.to_owned(), target_arr));
    });
    let result = scatter_through_barrel(&world, target, original, barrel, make).await;
    state::with_drop(|d| {
        d.in_flight.remove(&(world_name.to_owned(), target_arr));
    });

    let (dropped_jar, copy) = match result {
        Ok(ok) => ok,
        Err(reason) => return DropOutcome::failed(reason),
    };
    if let Some(jar) = dropped_jar {
        // The scattered item entity's uuid is unknown; its position is the drop point.
        carrier::note_item_entity(jar, world_name, pos, None);
    }
    let entities = if natural {
        Vec::new()
    } else {
        relocate_new_items(&world, target, pos, &before, velocity.unwrap_or([0.0; 3])).await
    };
    debug!(
        "drop_stack ok at {world_name} {pos:?} (block {target_arr:?}, natural={natural}) in {:?}",
        started.elapsed()
    );
    DropOutcome {
        result: DropResult::Dropped,
        entities,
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
    if let Some(p) = player
        && items::give(p, &make).await
    {
        // The jar is in the inventory now: let the next scan record the holder (plan 07 C1).
        carrier::request_scan(state::player_id_from_uuid(p.get_id()), carrier::ScanHint::default());
        return None;
    }
    let stack = make().await;
    if let Some(jar) = items::jar_id(&stack).await {
        // Deferred drop: the item will appear at `pos` once its chunk loads.
        carrier::note_item_entity(jar, world_name, pos, None);
    }
    let blob = items::item_stack_to_blob(&stack).await;
    Some(deferred::push(world_name, Action::DropItem { pos, item: blob }))
}

/// Places the barrel, moves the stack in, replaces the barrel by its original state (which
/// scatters the stack) and verifies that no barrel is left behind. Returns the dropped jar id (if
/// the stack is a jar) and a copy of the stack taken from the barrel before the scatter.
async fn scatter_through_barrel(
    world: &World,
    target: BlockPos,
    original: u16,
    barrel: u16,
    make: impl AsyncFnOnce() -> ItemStack,
) -> Result<(Option<wiaj_core::ids::JarId>, Option<ItemStack>), String> {
    // Step 1: the block entity is created by the placed callback, so no SKIP_BLOCK_ADDED_CALLBACK.
    world.set_block_state(target, barrel, BlockFlags::empty()).await;
    if world.get_block_state_id(target) != barrel {
        // The write did not land (chunk vanished?); whatever is there now is not ours to touch.
        return Err("barrel placement had no effect".to_owned());
    }

    // Step 2: the live container of the new barrel.
    let Some(container) = world.get_block_entity(target).and_then(barrel_container) else {
        remove_empty_barrel(world, target, original, barrel).await;
        return Err("barrel block entity / container unavailable".to_owned());
    };

    // Step 3: only now build the stack; `set_stack` moves the real stack (components intact).
    let stack = make().await;
    // Plan 07 C1: remember which jar (if any) is being dropped, before the stack is consumed.
    let dropped_jar = items::jar_id(&stack).await;
    container.set_stack(0, Some(stack)).await;
    // `get_stack` returns a full-fidelity copy: it doubles as the "did the host keep it" probe
    // and as the tracking handle of Plan 08 (the stack itself is moved into the barrel).
    let kept = container.get_stack(0);
    if kept.is_none() {
        // The host did not keep the stack; nothing to scatter. The caller rebuilds the item.
        remove_empty_barrel(world, target, original, barrel).await;
        return Err("barrel inventory rejected the stack".to_owned());
    }

    // Step 4: replace the barrel WITHOUT SKIP_BLOCK_ENTITY_REPLACED_CALLBACK → scatter.
    world.set_block_state(target, original, BlockFlags::NOTIFY_LISTENERS).await;
    if world.get_block_state_id(target) == barrel {
        // Retry once through the same (scattering) path before resorting to force-removal.
        error!("drop barrel still present at {target:?} after the first removal; retrying");
        world.set_block_state(target, original, BlockFlags::NOTIFY_LISTENERS).await;
    }
    if world.get_block_state_id(target) == barrel {
        // Never leave a stray barrel in the world. Empty it first so the skip flag cannot
        // swallow items that were still inside (the caller rebuilds the stack from `make`).
        error!("drop barrel could not be replaced normally at {target:?}; force-removing it");
        container.clear();
        remove_empty_barrel(world, target, original, barrel).await;
        return Err("temporary barrel could not be removed through the scatter".to_owned());
    }
    if !container.is_empty() {
        // The block entity callback did not run, so the stack never became an entity.
        container.clear();
        return Err("barrel inventory was not scattered".to_owned());
    }
    Ok((dropped_jar, kept))
}

/// Restores `original` over an **empty** barrel with the skip-callback flag (nothing may scatter)
/// and logs an error when the barrel cannot be removed.
async fn remove_empty_barrel(world: &World, target: BlockPos, original: u16, barrel: u16) {
    world.set_block_state(
        target,
        original,
        BlockFlags::NOTIFY_LISTENERS | BlockFlags::SKIP_BLOCK_ENTITY_REPLACED_CALLBACK,
    ).await;
    if world.get_block_state_id(target) == barrel {
        error!("temporary drop barrel at {target:?} could not be removed");
    }
}

fn barrel_container(entity: BlockEntityType) -> Option<ContainerBlockEntity> {
    match entity {
        BlockEntityType::BarrelBlockEntity(b) => Some(b.get_container()),
        _ => None,
    }
}

/// Resolves (and caches) the default state id of `minecraft:barrel` (no properties passed, so the
/// `resolve_block_state` crash hazard cannot trigger).
fn barrel_state_id() -> Option<u16> {
    if let Some(Some(id)) = state::with_drop(|d| d.barrel_state) {
        return Some(id);
    }
    let id = pumpkin_plugin_api::world::resolve_block_state("minecraft:barrel", &[])?;
    state::with_drop(|d| d.barrel_state = Some(id));
    Some(id)
}

/// Picks the block containing the drop position, or one of its 6 neighbours, that lies in a loaded
/// chunk, inside the build height and is currently air. Returns the position and its air state.
fn pick_block(world: &World, world_name: &str, block: [i32; 3]) -> Option<(BlockPos, u16)> {
    const OFFSETS: [[i32; 3]; 7] = [
        [0, 0, 0],
        [0, 1, 0],
        [1, 0, 0],
        [-1, 0, 0],
        [0, 0, 1],
        [0, 0, -1],
        [0, -1, 0],
    ];
    let min_y = world.get_min_y();
    let max_y = listener::world_max_y(world_name);
    let mut chunk_cache: Option<((i32, i32), bool)> = None;
    for off in OFFSETS {
        let x = block[0].checked_add(off[0])?;
        let y = block[1].checked_add(off[1])?;
        let z = block[2].checked_add(off[2])?;
        if y < min_y || y >= max_y {
            continue;
        }
        let chunk = (x >> 4, z >> 4);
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
        let bp = BlockPos { x, y, z };
        let id = world.get_block_state_id(bp);
        if palette::is_air(id) {
            return Some((bp, id));
        }
    }
    None
}

fn item_entity_ids(world: &World) -> Vec<u32> {
    world
        .get_entities()
        .into_iter()
        .filter(|e| matches!(e.get_type(), EntityType::Item))
        .map(|e| e.get_id())
        .collect()
}

/// Moves the item entities that appeared near `target` since `before` to the exact `pos` with
/// `velocity` (`natural = false` only) and returns them.
async fn relocate_new_items(
    world: &World,
    target: BlockPos,
    pos: [f64; 3],
    before: &[u32],
    velocity: [f64; 3],
) -> Vec<Entity> {
    let cx = f64::from(target.x) + 0.5;
    let cy = f64::from(target.y) + 0.5;
    let cz = f64::from(target.z) + 0.5;
    let mut moved = Vec::new();
    for entity in world.get_entities() {
        if !matches!(entity.get_type(), EntityType::Item) || before.contains(&entity.get_id()) {
            continue;
        }
        let p = entity.get_position();
        if (p.0 - cx).abs() > RELOCATE_RADIUS
            || (p.1 - cy).abs() > RELOCATE_RADIUS
            || (p.2 - cz).abs() > RELOCATE_RADIUS
        {
            continue;
        }
        entity.teleport((pos[0], pos[1], pos[2]), entity.get_world()).await;
        entity.set_velocity((velocity[0], velocity[1], velocity[2]));
        moved.push(entity);
    }
    moved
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
