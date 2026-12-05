//! Custom chunk generator for the shared void interior world (Plan 03 B3–B4).
//!
//! # Re-entrancy and Lock Safety (Workflow R2, Plan 03 B3)
//!
//! Pumpkin may invoke [`InteriorGenerator::generate_noise`] **re-entrantly while one of our own
//! host calls is in flight** (for example, a teleport into an ungenerated jar cell).
//! To guarantee deadlock freedom:
//!
//! 1. This generator takes **ONLY** the `repo` lock (`state::with_repo`), briefly, to look up the
//!    at-most-4 layout cells overlapping the chunk and clone their [`CellGeo`]s.
//! 2. The `repo` lock is released **before** touching `ChunkBuffer` or calling `content::generate`.
//! 3. Active layout parameters (`stride`, `gap`, `base_y`) and the resolved barrier block state id
//!    are read lock-free via atomics.
//! 4. Nothing elsewhere in the plugin may hold `repo` across a host call (Workflow R2).
//! 5. After writing a chunk it calls [`materialize::on_generated`], which takes only the
//!    `materialize` lock, briefly (it queues "this chunk is materialized"; no I/O). A chunk the
//!    generator did **not** write because it was generated before the jar existed is completed by
//!    the tick loop instead (`interior::materialize`).

use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU32, Ordering};

use pumpkin_plugin_api::world::resolve_block_state;
use pumpkin_plugin_api::worldgen::PluginBiome;
use pumpkin_plugin_api::{ChunkBuffer, ChunkGenerator};
use tracing::{debug, error};
use wiaj_core::ids::JarId;
use wiaj_core::interior_geo::CellGeo;
use wiaj_core::layout;
use wiaj_core::repo::LayoutConfig;
use wiaj_core::shell;

use crate::interior::{content, materialize};
use crate::state;

/// Sentinel stored in [`BARRIER_STATE_ID`] until `minecraft:barrier` is resolved.
const UNRESOLVED_STATE_ID: u32 = u32::MAX;

static BARRIER_STATE_ID: AtomicU32 = AtomicU32::new(UNRESOLVED_STATE_ID);
static BARRIER_ERR_LOGGED: AtomicBool = AtomicBool::new(false);

// Active layout parameters mirrored in atomics so the generator never touches `interior` lock.
static ACTIVE_STRIDE: AtomicI32 = AtomicI32::new(320);
static ACTIVE_GAP: AtomicI32 = AtomicI32::new(24);
static ACTIVE_BASE_Y: AtomicI32 = AtomicI32::new(64);
/// Exclusive upper Y bound (`min_y + height`) observed from the interior world's `ChunkBuffer`.
static INTERIOR_MAX_Y: AtomicI32 = AtomicI32::new(320);

/// `interior.mob-spawning` mirrored lock-free for the generator (Plan 07 D5).
static MOB_SPAWNING: AtomicBool = AtomicBool::new(true);

/// Whether chunks generated now keep their biome (natural spawns) or get the void biome.
#[must_use]
pub fn mob_spawning() -> bool {
    MOB_SPAWNING.load(Ordering::Relaxed)
}

// UPSTREAM E4: natural spawns fire no event: void biome instead (missing)
/// Updates whether newly generated interior chunks may spawn mobs (`interior.mob-spawning`).
///
/// When `false`, chunks generated **from now on** get the `the_void` biome (empty spawn lists,
/// no precipitation); chunks generated earlier keep their biome.
pub fn set_mob_spawning(enabled: bool) {
    MOB_SPAWNING.store(enabled, Ordering::Relaxed);
}

/// Returns the cached exclusive upper Y bound of the interior world (default `320`).
#[must_use]
pub fn interior_max_y() -> i32 {
    INTERIOR_MAX_Y.load(Ordering::Relaxed)
}

/// Updates the lock-free layout parameters read by [`InteriorGenerator`].
pub fn set_active_layout(layout: LayoutConfig) {
    ACTIVE_STRIDE.store(layout.stride, Ordering::Relaxed);
    ACTIVE_GAP.store(layout.gap, Ordering::Relaxed);
    ACTIVE_BASE_Y.store(layout.base_y, Ordering::Relaxed);
}

/// Returns the active cell pitch (`stride + gap`) lock-free.
#[must_use]
pub fn active_pitch() -> i32 {
    ACTIVE_STRIDE
        .load(Ordering::Relaxed)
        .saturating_add(ACTIVE_GAP.load(Ordering::Relaxed))
}

/// Resolves and caches the `minecraft:barrier` default block state id (passing an **empty**
/// property list so unknown property keys can never crash the host).
pub fn resolve_barrier_state() -> Option<u16> {
    if let Some(cached) = barrier_state_id() {
        return Some(cached);
    }
    match resolve_block_state("minecraft:barrier", &[]) {
        Some(id) => {
            BARRIER_STATE_ID.store(u32::from(id), Ordering::Release);
            Some(id)
        }
        None => {
            if !BARRIER_ERR_LOGGED.swap(true, Ordering::Relaxed) {
                error!(
                    "Failed to resolve block state for 'minecraft:barrier'; interior generator will produce empty chunks"
                );
            }
            None
        }
    }
}

/// Returns the cached `minecraft:barrier` block state id, if resolved.
#[must_use]
pub fn barrier_state_id() -> Option<u16> {
    let raw = BARRIER_STATE_ID.load(Ordering::Acquire);
    if raw == UNRESOLVED_STATE_ID {
        None
    } else {
        u16::try_from(raw).ok()
    }
}

/// Void chunk generator that materializes jar barrier shells on first chunk generation.
///
/// Only `generate_noise` performs work; biomes, surface, and features remain empty.
/// No bedrock readiness markers are placed (Plan 03 B4).
pub struct InteriorGenerator;

impl ChunkGenerator for InteriorGenerator {
    /// Natural spawns fire no event (`pumpkin-workarounds.md` §7): the only control is the
    /// biome. `the_void` has empty spawn lists and no precipitation.
    fn generate_biomes(&self, buffer: &mut ChunkBuffer) {
        if !MOB_SPAWNING.load(Ordering::Relaxed) {
            buffer.fill_biome(PluginBiome::TheVoid);
        }
    }

    fn generate_noise(&self, buffer: &mut ChunkBuffer) {
        let Some(barrier_state) = barrier_state_id() else {
            if !BARRIER_ERR_LOGGED.swap(true, Ordering::Relaxed) {
                error!(
                    "Interior generator invoked without resolved 'minecraft:barrier' state id; skipping chunk generation"
                );
            }
            return;
        };

        let cx = buffer.x();
        let cz = buffer.z();
        let min_y = buffer.min_y();
        let height = buffer.height();
        if height == 0 {
            return;
        }
        if let Some(excl_max_y) = i64::from(min_y)
            .checked_add(i64::from(height))
            .and_then(|v| i32::try_from(v).ok())
        {
            INTERIOR_MAX_Y.store(excl_max_y, Ordering::Relaxed);
        }
        let Some(max_y) = i64::from(min_y)
            .checked_add(i64::from(height) - 1)
            .and_then(|v| i32::try_from(v).ok())
        else {
            return;
        };

        let stride = ACTIVE_STRIDE.load(Ordering::Relaxed);
        let gap = ACTIVE_GAP.load(Ordering::Relaxed);
        let base_y = ACTIVE_BASE_Y.load(Ordering::Relaxed);
        let pitch = stride.saturating_add(gap);
        if pitch <= 0 {
            return;
        }

        // Compute the <= 4 layout cell indices covered by this chunk's four corner columns.
        let Some(chunk_min_x) = cx.checked_mul(16) else {
            return;
        };
        let Some(chunk_max_x) = chunk_min_x.checked_add(15) else {
            return;
        };
        let Some(chunk_min_z) = cz.checked_mul(16) else {
            return;
        };
        let Some(chunk_max_z) = chunk_min_z.checked_add(15) else {
            return;
        };

        let corners = [
            (chunk_min_x, chunk_min_z),
            (chunk_max_x, chunk_min_z),
            (chunk_min_x, chunk_max_z),
            (chunk_max_x, chunk_max_z),
        ];

        let mut cell_indices = [0i32; 4];
        let mut cell_count: usize = 0;
        for (bx, bz) in corners {
            if let Some(idx) = layout::index_at(bx, bz, pitch)
                && !cell_indices
                    .get(..cell_count)
                    .is_some_and(|slice| slice.contains(&idx))
                && let Some(slot) = cell_indices.get_mut(cell_count)
            {
                *slot = idx;
                cell_count += 1;
            }
        }

        if cell_count == 0 {
            return;
        }

        // Briefly lock ONLY `repo` to look up jars by cell index and clone their CellGeos.
        // The lock is dropped before touching `buffer`.
        let matching_geos: Vec<(JarId, CellGeo, i32)> = state::with_repo(|repo| {
            let mut found = Vec::new();
            if let Some(indices) = cell_indices.get(..cell_count) {
                for &cell_idx in indices {
                    if let Some(record) = repo.by_cell(cell_idx) {
                        let geo =
                            CellGeo::from_record_with_layout(record, stride, gap, base_y);
                        found.push((record.id(), geo, cell_idx));
                    }
                }
            }
            found
        })
        .unwrap_or_default();

        if matching_geos.is_empty() {
            return;
        }

        for (jar_id, geo, cell_idx) in &matching_geos {
            let fills = shell::shell_fills(geo, cx, cz, min_y, max_y);
            let mut complete = true;
            for fill in fills {
                let Some(lx0) = fill
                    .min[0]
                    .checked_sub(chunk_min_x)
                    .and_then(|v| u8::try_from(v).ok())
                    .filter(|&v| v < 16)
                else {
                    debug!("Skipping shell fill with invalid local min_x in chunk ({cx}, {cz}): {fill:?}");
                    complete = false;
                    continue;
                };
                let Some(lx1) = fill
                    .max[0]
                    .checked_sub(chunk_min_x)
                    .and_then(|v| u8::try_from(v).ok())
                    .filter(|&v| v < 16)
                else {
                    debug!("Skipping shell fill with invalid local max_x in chunk ({cx}, {cz}): {fill:?}");
                    complete = false;
                    continue;
                };
                let Some(lz0) = fill
                    .min[2]
                    .checked_sub(chunk_min_z)
                    .and_then(|v| u8::try_from(v).ok())
                    .filter(|&v| v < 16)
                else {
                    debug!("Skipping shell fill with invalid local min_z in chunk ({cx}, {cz}): {fill:?}");
                    complete = false;
                    continue;
                };
                let Some(lz1) = fill
                    .max[2]
                    .checked_sub(chunk_min_z)
                    .and_then(|v| u8::try_from(v).ok())
                    .filter(|&v| v < 16)
                else {
                    debug!("Skipping shell fill with invalid local max_z in chunk ({cx}, {cz}): {fill:?}");
                    complete = false;
                    continue;
                };

                buffer.fill_cuboid(lx0, fill.min[1], lz0, lx1, fill.max[1], lz1, barrier_state);
            }

            content::generate(geo, *jar_id, cx, cz, buffer);
            // Shell and content were written while the jar existed: the chunk is materialized
            // (queued under a brief lock; persisted by the tick loop, no I/O here).
            if complete {
                materialize::on_generated(*cell_idx, geo, cx, cz);
            }
        }
    }
}
