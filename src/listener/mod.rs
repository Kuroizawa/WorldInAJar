//! World-interaction event listeners: jar placement, breaking, clicking, portal sides, and glass
//! protection (Plan 05 C–F).

pub mod attach;
pub mod break_;
pub mod detach;
pub mod interact;
pub mod isolation;
pub mod place;
pub mod protect;

use pumpkin_plugin_api::Context;
use pumpkin_plugin_api::world::BlockFlags;

use wiaj_core::interior_geo::{CellGeo, DoorInfo};
use wiaj_core::record::JarRecord;

use crate::{interior, state};

/// Exclusive upper Y bound fallback for worlds without a `get_max_y()` API (Plan 05 C1).
const DEFAULT_WORLD_MAX_Y: i32 = 320;
/// Exclusive upper Y bound of the nether and the end (height 256 from `min_y` 0).
const NETHER_END_MAX_Y: i32 = 256;

/// Returns the no-physics visible block-write flags used for jar glass placement, cleanup, and
/// integrity restoration (Plan 05 C1, D2, F3).
#[must_use]
pub(crate) fn no_physics_flags() -> BlockFlags {
    BlockFlags::NOTIFY_LISTENERS | BlockFlags::SKIP_BLOCK_ADDED_CALLBACK
}

// UPSTREAM C7: world max height not readable: assumed 320/256 (v0.2 get-max-y)
/// Returns the exclusive maximum build Y for the world with key `world_name`.
///
/// Pumpkin's WIT v0.1 `world` interface exposes `get_min_y()` but not `get_max_y()`. For the
/// interior world we use the `min_y + height` observed in `InteriorGenerator::generate_noise`
/// (default `320`); the nether and the end (dimension part of the world key) are 256 high
/// (`min_y` 0); every other world is assumed to be overworld-sized (`320`).
#[must_use]
pub(crate) fn world_max_y(world_name: &str) -> i32 {
    if world_name == interior::world_name() {
        return interior::generator::interior_max_y();
    }
    match wiaj_core::world_key::split_key(world_name).1 {
        Some("minecraft:the_nether" | "minecraft:the_end") => NETHER_END_MAX_Y,
        _ => DEFAULT_WORLD_MAX_Y,
    }
}

/// Registers all Plan 05 event handlers (place, break, interact, piston, explosion).
pub fn register_events(context: &Context) -> Result<(), String> {
    place::register_events(context)?;
    break_::register_events(context)?;
    interact::register_events(context)?;
    protect::register_events(context)?;
    isolation::register_events(context)?;
    Ok(())
}

/// Returns the jar whose interior barrier shell contains block `pos` of the shared interior
/// world (O(1): `cells_near` -> `by_cell` -> `CellGeo::is_boundary_block`; spec02 §3.4
/// `isBoundary`). Pure: makes no host call and does not know the block's world.
#[must_use]
pub(crate) fn boundary_jar_at(pos: [i32; 3]) -> Option<wiaj_core::ids::JarId> {
    let layout = interior::active_layout();
    let min_y = interior::generator::interior_min_y();
    let max_y = interior::generator::interior_max_y().saturating_sub(1);
    let near = wiaj_core::layout::cells_near(pos[0], pos[2], layout.pitch());
    state::with_repo(|repo| {
        for cell in near.into_iter().flatten() {
            let Some(rec) = repo.by_cell(cell) else {
                continue;
            };
            let geo =
                CellGeo::from_record_with_layout(rec, layout.stride, layout.gap, layout.base_y);
            if geo.is_boundary_block_in_world(pos[0], pos[1], pos[2], min_y, max_y) {
                return Some(rec.id());
            }
        }
        None
    })
    .flatten()
}

/// Returns the interior jar whose door-cell exit wall contains block `pos`, if any (pure).
#[must_use]
pub(crate) fn exit_wall_jar_at(pos: [i32; 3]) -> Option<JarRecord> {
    let layout = interior::active_layout();
    let near = wiaj_core::layout::cells_near(pos[0], pos[2], layout.pitch());
    state::with_repo(|repo| {
        for cell in near.into_iter().flatten() {
            let Some(rec) = repo.by_cell(cell) else {
                continue;
            };
            let geo =
                CellGeo::from_record_with_layout(rec, layout.stride, layout.gap, layout.base_y);
            if geo.is_exit_wall(DoorInfo::from_record(rec), pos[0], pos[1], pos[2]) {
                return Some(rec.clone());
            }
        }
        None
    })
    .flatten()
}
