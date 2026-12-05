//! Incremental interior snapshot scanner, hot-section block events, and 25 ms final pass
//! (Plan 04 D1–D7).

use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

use pumpkin_plugin_api::events::{
    BlockBreakEvent, BlockPlaceEvent, EventData, EventHandler, EventPriority,
};
use pumpkin_plugin_api::world::BlockPos;
use pumpkin_plugin_api::{Context, Server, World};
use tracing::debug;
use wiaj_core::ids::JarId;
use wiaj_core::interior_geo::CellGeo;
use wiaj_core::layout;
use wiaj_core::snapshot::{AIR_STATE, SECTION_VOLUME, Snapshot, section_index};

use crate::deferred;
use crate::interior::{content, palette, preview_hooks, world};
use crate::state;
use crate::tick::Budget;

/// Maximum deduplicated hot sections buffered per jar (Plan 04 D3).
const HOT_QUEUE_CAP: usize = 256;
/// Maximum block-entity NBT host reads performed per tick across all jars (Plan 04 D4).
const MAX_BE_NBT_READS_PER_TICK: u32 = 64;
/// Maximum wall-clock time spent on a synchronous final pass when a jar becomes empty (Plan 04 D5).
const FINAL_PASS_BUDGET: Duration = Duration::from_millis(25);
/// Standard overworld height above `world.get_min_y()`.
const WORLD_HEIGHT: i32 = 384;

/// Returns whether `jar_id` currently has at least one confirmed online occupant.
#[must_use]
pub fn is_occupied(jar_id: JarId) -> bool {
    state::with_scanner(|s| s.occupied_jars.contains(&jar_id)).unwrap_or(false)
}

/// Returns a copy of currently occupied cell indices (used by LRU eviction in `content`).
#[must_use]
pub fn occupied_cells() -> HashSet<i32> {
    state::with_scanner(|s| s.occupied_cells.clone()).unwrap_or_default()
}

/// Returns the number of block reads performed during the most recent `tick_scan` (selftest).
#[must_use]
pub fn last_tick_reads() -> u32 {
    state::with_scanner(|s| s.last_tick_reads).unwrap_or(0)
}

/// Marks `jar_id` (with `cell`) as occupied by at least one confirmed online player (Plan 04 D1).
pub fn mark_occupied(jar_id: JarId, cell: i32) {
    state::with_scanner(|s| {
        s.occupied_jars.insert(jar_id);
        s.occupied_cells.insert(cell);
        s.cursors.entry(jar_id).or_default();
    });
}

/// Removes `jar_id` from scanner tracking when a jar is destroyed.
pub fn forget_jar(jar_id: JarId, cell: i32) {
    state::with_scanner(|s| {
        s.occupied_jars.remove(&jar_id);
        s.occupied_cells.remove(&cell);
        s.cursors.remove(&jar_id);
    });
}

/// Updates the occupied-jar set against the current confirmed online occupants and runs a D5
/// final pass for every jar that transitioned from occupied (≥ 1) to empty (0).
pub fn reconcile_occupied(server: &Server, currently_occupied: &HashMap<JarId, i32>) {
    let newly_empty: Vec<JarId> = state::with_scanner(|s| {
        let mut left = Vec::new();
        for &jar_id in &s.occupied_jars {
            if !currently_occupied.contains_key(&jar_id) {
                left.push(jar_id);
            }
        }
        s.occupied_jars.clear();
        s.occupied_cells.clear();
        for (&jar_id, &cell) in currently_occupied {
            s.occupied_jars.insert(jar_id);
            s.occupied_cells.insert(cell);
            s.cursors.entry(jar_id).or_default();
        }
        left
    })
    .unwrap_or_default();

    for jar_id in newly_empty {
        final_pass_for_jar(server, jar_id);
        state::with_scanner(|s| {
            if !s.occupied_jars.contains(&jar_id) {
                s.cursors.remove(&jar_id);
            }
        });
    }
}

/// Marks `jar_id` as unoccupied (if no other online occupant remains) and runs the D5 final pass.
pub fn mark_empty_and_finalize(server: &Server, jar_id: JarId, cell: i32) {
    let was_occupied = state::with_scanner(|s| {
        let removed = s.occupied_jars.remove(&jar_id);
        s.occupied_cells.remove(&cell);
        removed
    })
    .unwrap_or(false);

    if was_occupied {
        final_pass_for_jar(server, jar_id);
        state::with_scanner(|s| {
            if !s.occupied_jars.contains(&jar_id) {
                s.cursors.remove(&jar_id);
            }
        });
    }
}

/// Registers `BlockPlaceEvent` and `BlockBreakEvent` handlers that mark edited sections hot
/// (Plan 04 D3).
pub fn register_events(context: &Context) -> Result<(), String> {
    context
        .register_event_handler::<BlockPlaceEvent, _>(
            InteriorBlockPlaceHandler,
            EventPriority::Normal,
            false,
        )
        .map_err(|err| format!("Failed to register BlockPlaceEvent handler: {err}"))?;
    context
        .register_event_handler::<BlockBreakEvent, _>(
            InteriorBlockBreakHandler,
            EventPriority::Normal,
            false,
        )
        .map_err(|err| format!("Failed to register BlockBreakEvent handler: {err}"))?;
    Ok(())
}

struct InteriorBlockPlaceHandler;

impl EventHandler<BlockPlaceEvent> for InteriorBlockPlaceHandler {
    fn handle(&self, _server: Server, event: EventData<BlockPlaceEvent>) -> EventData<BlockPlaceEvent> {
        if !event.cancelled {
            let world_name = event.player.get_world().get_name();
            if world_name == world::world_name() {
                mark_block_hot(event.block_pos);
            }
        }
        event
    }
}

struct InteriorBlockBreakHandler;

impl EventHandler<BlockBreakEvent> for InteriorBlockBreakHandler {
    fn handle(&self, _server: Server, event: EventData<BlockBreakEvent>) -> EventData<BlockBreakEvent> {
        if !event.cancelled
            && let Some(ref player) = event.player
            && player.get_world().get_name() == world::world_name()
        {
            mark_block_hot(event.block_pos);
        }
        event
    }
}

fn mark_block_hot(pos: BlockPos) {
    // The temporary barrel of `drop::drop_stack` is not a player edit.
    if crate::drop::is_temp_block([pos.x, pos.y, pos.z]) {
        return;
    }
    let active_layout = world::active_layout();
    let pitch = active_layout.pitch();
    let Some(cell_idx) = layout::index_at(pos.x, pos.z, pitch) else {
        return;
    };

    let target = state::with_repo(|repo| {
        let rec = repo.by_cell(cell_idx)?;
        let geo = CellGeo::from_record_with_layout(
            rec,
            active_layout.stride,
            active_layout.gap,
            active_layout.base_y,
        );
        if !geo.contains_block(pos.x, pos.y, pos.z) {
            return None;
        }
        let lx = pos.x - geo.min[0];
        let ly = pos.y - geo.min[1];
        let lz = pos.z - geo.min[2];
        if lx < 0 || ly < 0 || lz < 0 {
            return None;
        }
        let sx = i16::try_from(lx >> 4).ok()?;
        let sy = i16::try_from(ly >> 4).ok()?;
        let sz = i16::try_from(lz >> 4).ok()?;
        Some((rec.id(), [sx, sy, sz]))
    })
    .flatten();

    let Some((jar_id, sec_key)) = target else {
        return;
    };

    state::with_scanner(|s| {
        if !s.occupied_jars.contains(&jar_id) {
            return;
        }
        let cursor = s.cursors.entry(jar_id).or_default();
        if cursor.hot.len() < HOT_QUEUE_CAP && cursor.hot_set.insert(sec_key) {
            cursor.hot.push_back(sec_key);
        }
    });
}

/// Tick phase: incrementally scans occupied jar interiors into their snapshots under the
/// per-tick read and wall-clock budgets (Plan 04 D1–D7).
///
/// With zero occupied jars, returns after a single `HashSet::is_empty()` check with zero host
/// calls and zero allocations (Plan 04 D7, G).
pub fn tick_scan(server: &Server, budget: &mut Budget) {
    // D7 & G: zero host calls and zero allocations when idle.
    let idle = state::with_scanner(|s| {
        if s.occupied_jars.is_empty() {
            s.last_tick_reads = 0;
            true
        } else {
            false
        }
    })
    .unwrap_or(true);
    if idle {
        return;
    }
    // A temporary drop barrel is in the world: never snapshot it (retry next tick).
    if crate::drop::any_in_flight() {
        return;
    }

    let interior_world_name = world::world_name();
    let Some(interior_world) = server.get_world_by_name(&interior_world_name) else {
        state::with_scanner(|s| s.last_tick_reads = 0);
        return;
    };

    let max_reads = u32::try_from(state::config().performance.snapshot_reads_per_tick.max(1024))
        .unwrap_or(16_384);
    let mut reads_used: u32 = 0;
    let mut be_reads_left: u32 = MAX_BE_NBT_READS_PER_TICK;

    let min_y = interior_world.get_min_y();
    let max_y = min_y.saturating_add(WORLD_HEIGHT - 1);
    let active_layout = world::active_layout();

    let (jar_list, start_idx) = state::with_scanner(|s| {
        let mut jars: Vec<JarId> = s.occupied_jars.iter().copied().collect();
        jars.sort_unstable();
        let idx = if jars.is_empty() {
            0
        } else {
            s.round_robin % jars.len()
        };
        (jars, idx)
    })
    .unwrap_or_default();

    if jar_list.is_empty() {
        state::with_scanner(|s| s.last_tick_reads = 0);
        return;
    }

    // Per-tick chunk loaded cache (R3: never stored across ticks).
    let mut chunk_cache: HashMap<(i32, i32), bool> = HashMap::new();
    let mut visited_jars = 0usize;
    let mut rr_offset = start_idx;

    while reads_used < max_reads && budget.time_left() && visited_jars < jar_list.len() {
        let Some(&jar_id) = jar_list.get(rr_offset % jar_list.len()) else {
            break;
        };
        rr_offset = rr_offset.wrapping_add(1);

        let jar_info = state::with_repo(|repo| {
            let rec = repo.by_id(jar_id)?;
            let geo = CellGeo::from_record_with_layout(
                rec,
                active_layout.stride,
                active_layout.gap,
                active_layout.base_y,
            );
            Some((rec.cell(), geo))
        })
        .flatten();

        let Some((cell, geo)) = jar_info else {
            visited_jars = visited_jars.saturating_add(1);
            continue;
        };

        // First drain any pending block-entity NBT reads for this jar (D4).
        drain_pending_be_nbt(
            &interior_world,
            &interior_world_name,
            jar_id,
            cell,
            &geo,
            &mut chunk_cache,
            &mut be_reads_left,
        );

        let all_keys = Snapshot::section_keys_for_geo(&geo);
        if all_keys.is_empty() {
            visited_jars = visited_jars.saturating_add(1);
            continue;
        }

        // Pop next hot section, or advance round-robin cursor across all_keys.
        let next_key = state::with_scanner(|s| {
            let cursor = s.cursors.entry(jar_id).or_default();
            if let Some(hot_key) = cursor.hot.pop_front() {
                cursor.hot_set.remove(&hot_key);
                return Some(hot_key);
            }
            let idx = cursor.section_idx % all_keys.len();
            cursor.section_idx = idx.saturating_add(1) % all_keys.len();
            all_keys.get(idx).copied()
        })
        .flatten();

        let Some(sec_key) = next_key else {
            visited_jars = visited_jars.saturating_add(1);
            continue;
        };

        let reads = scan_one_section(
            &interior_world,
            &interior_world_name,
            jar_id,
            cell,
            &geo,
            sec_key,
            min_y,
            max_y,
            &mut chunk_cache,
            &mut be_reads_left,
        );
        reads_used = reads_used.saturating_add(reads);
        if reads == 0 {
            // Skipped (unloaded or pending deferred): count jar as visited so we don't spin forever
            // if every section of every jar is currently unloaded.
            visited_jars = visited_jars.saturating_add(1);
        } else {
            visited_jars = 0;
        }
    }

    state::with_scanner(|s| {
        s.round_robin = rr_offset;
        s.last_tick_reads = reads_used;
    });
}

/// Synchronous D5 final pass when a jar becomes unoccupied (or before composing an occupied jar):
/// scans all hot sections plus as many remaining sections as fit within 25 ms, then marks the
/// snapshot for immediate save and flushes it.
pub fn final_pass_for_jar(server: &Server, jar_id: JarId) {
    let interior_world_name = world::world_name();
    let Some(interior_world) = server.get_world_by_name(&interior_world_name) else {
        return;
    };

    let active_layout = world::active_layout();
    let jar_info = state::with_repo(|repo| {
        let rec = repo.by_id(jar_id)?;
        let geo = CellGeo::from_record_with_layout(
            rec,
            active_layout.stride,
            active_layout.gap,
            active_layout.base_y,
        );
        Some((rec.cell(), geo))
    })
    .flatten();

    let Some((cell, geo)) = jar_info else {
        return;
    };

    let deadline = Instant::now() + FINAL_PASS_BUDGET;
    let min_y = interior_world.get_min_y();
    let max_y = min_y.saturating_add(WORLD_HEIGHT - 1);
    let mut chunk_cache: HashMap<(i32, i32), bool> = HashMap::new();
    let mut be_reads_left: u32 = MAX_BE_NBT_READS_PER_TICK;

    // Drain hot queue first (D5).
    let hot_keys: Vec<[i16; 3]> = state::with_scanner(|s| {
        let Some(cursor) = s.cursors.get_mut(&jar_id) else {
            return Vec::new();
        };
        cursor.hot_set.clear();
        cursor.hot.drain(..).collect()
    })
    .unwrap_or_default();

    let mut scanned_set: HashSet<[i16; 3]> = HashSet::new();
    for key in hot_keys {
        if Instant::now() >= deadline {
            break;
        }
        let _ = scan_one_section(
            &interior_world,
            &interior_world_name,
            jar_id,
            cell,
            &geo,
            key,
            min_y,
            max_y,
            &mut chunk_cache,
            &mut be_reads_left,
        );
        scanned_set.insert(key);
    }

    // Scan remaining sections in bounding box within the remaining 25 ms deadline.
    let all_keys = Snapshot::section_keys_for_geo(&geo);
    let mut not_reached: usize = 0;
    for key in all_keys {
        if scanned_set.contains(&key) {
            continue;
        }
        if Instant::now() >= deadline {
            not_reached = not_reached.saturating_add(1);
            continue;
        }
        let _ = scan_one_section(
            &interior_world,
            &interior_world_name,
            jar_id,
            cell,
            &geo,
            key,
            min_y,
            max_y,
            &mut chunk_cache,
            &mut be_reads_left,
        );
    }

    // Drain any remaining pending BE NBT reads while time remains.
    if Instant::now() < deadline {
        drain_pending_be_nbt(
            &interior_world,
            &interior_world_name,
            jar_id,
            cell,
            &geo,
            &mut chunk_cache,
            &mut be_reads_left,
        );
    }

    content::mark_immediate_save(cell);
    content::flush_dirty(false);
    debug!(
        "Final snapshot pass for jar={jar_id} cell={cell} complete; sections_not_reached={not_reached}"
    );
}

fn chunk_is_loaded(
    world: &World,
    cache: &mut HashMap<(i32, i32), bool>,
    cx: i32,
    cz: i32,
) -> bool {
    if let Some(&loaded) = cache.get(&(cx, cz)) {
        return loaded;
    }
    let loaded = world.get_chunk(cx, cz).is_some();
    cache.insert((cx, cz), loaded);
    loaded
}

fn section_overlapped_chunks_ready(
    world: &World,
    world_name: &str,
    geo: &CellGeo,
    sec_key: [i16; 3],
    chunk_cache: &mut HashMap<(i32, i32), bool>,
) -> bool {
    let wx0 = geo.min[0].saturating_add(i32::from(sec_key[0]) << 4);
    let wz0 = geo.min[2].saturating_add(i32::from(sec_key[2]) << 4);
    let wx1 = wx0.saturating_add(15);
    let wz1 = wz0.saturating_add(15);

    let cx0 = wx0 >> 4;
    let cx1 = wx1 >> 4;
    let cz0 = wz0 >> 4;
    let cz1 = wz1 >> 4;

    for cx in cx0..=cx1 {
        for cz in cz0..=cz1 {
            if deferred::has_pending(world_name, cx, cz) {
                return false;
            }
            if !chunk_is_loaded(world, chunk_cache, cx, cz) {
                return false;
            }
        }
    }
    true
}

#[allow(clippy::too_many_arguments)]
fn scan_one_section(
    world: &World,
    world_name: &str,
    jar_id: JarId,
    cell: i32,
    geo: &CellGeo,
    sec_key: [i16; 3],
    min_y: i32,
    max_y: i32,
    chunk_cache: &mut HashMap<(i32, i32), bool>,
    be_reads_left: &mut u32,
) -> u32 {
    if !section_overlapped_chunks_ready(world, world_name, geo, sec_key, chunk_cache) {
        return 0;
    }

    let base_lx = i32::from(sec_key[0]) << 4;
    let base_ly = i32::from(sec_key[1]) << 4;
    let base_lz = i32::from(sec_key[2]) << 4;
    let base_wx = geo.min[0].saturating_add(base_lx);
    let base_wy = geo.min[1].saturating_add(base_ly);
    let base_wz = geo.min[2].saturating_add(base_lz);

    let mut states = [AIR_STATE; SECTION_VOLUME];
    let mut be_positions: Vec<[i32; 3]> = Vec::new();
    let mut reads: u32 = 0;

    for dy in 0..16usize {
        let wy = base_wy.saturating_add(dy as i32);
        if wy < min_y || wy > max_y {
            continue;
        }
        for dz in 0..16usize {
            let wz = base_wz.saturating_add(dz as i32);
            for dx in 0..16usize {
                let wx = base_wx.saturating_add(dx as i32);
                if !geo.contains_block(wx, wy, wz) {
                    continue;
                }
                let state_id = world.get_block_state_id(BlockPos {
                    x: wx,
                    y: wy,
                    z: wz,
                });
                reads = reads.saturating_add(1);
                if let Some(idx) = section_index(dx, dy, dz)
                    && let Some(slot) = states.get_mut(usize::from(idx))
                {
                    *slot = state_id;
                }
                if state_id != AIR_STATE && palette::has_block_entity(state_id) {
                    be_positions.push([
                        base_lx.saturating_add(dx as i32),
                        base_ly.saturating_add(dy as i32),
                        base_lz.saturating_add(dz as i32),
                    ]);
                }
            }
        }
    }

    // Update snapshot section and prune stale block entities in this section.
    let changed = content::with_snapshot_mut(cell, geo.scale, |snap| {
        let blocks_changed = snap.replace_section(sec_key, &states);
        let be_pruned =
            snap.prune_block_entities_in_section(sec_key, |p| be_positions.contains(&p));
        blocks_changed || be_pruned
    })
    .unwrap_or(false);

    if changed {
        preview_hooks::section_changed(jar_id, sec_key);
    }

    // Read block entity NBT up to remaining per-tick cap; defer overflow to `cursor.pending_be`.
    let mut overflow_be = Vec::new();
    for local_pos in be_positions {
        if *be_reads_left == 0 {
            overflow_be.push(local_pos);
            continue;
        }
        *be_reads_left = be_reads_left.saturating_sub(1);
        let wp = BlockPos {
            x: geo.min[0].saturating_add(local_pos[0]),
            y: geo.min[1].saturating_add(local_pos[1]),
            z: geo.min[2].saturating_add(local_pos[2]),
        };
        if let Some(nbt) = world.get_block_entity_nbt(wp) {
            let _ = content::with_snapshot_mut(cell, geo.scale, |snap| {
                snap.set_block_entity(local_pos, nbt);
            });
        } else {
            let _ = content::with_snapshot_mut(cell, geo.scale, |snap| {
                snap.remove_block_entity(local_pos);
            });
        }
    }

    if !overflow_be.is_empty() {
        state::with_scanner(|s| {
            let cursor = s.cursors.entry(jar_id).or_default();
            for p in overflow_be {
                if cursor.pending_be.len() < 1024 {
                    cursor.pending_be.push_back(p);
                }
            }
        });
    }

    reads
}

fn drain_pending_be_nbt(
    world: &World,
    world_name: &str,
    jar_id: JarId,
    cell: i32,
    geo: &CellGeo,
    chunk_cache: &mut HashMap<(i32, i32), bool>,
    be_reads_left: &mut u32,
) {
    while *be_reads_left > 0 {
        let next_pos = state::with_scanner(|s| {
            s.cursors
                .get_mut(&jar_id)
                .and_then(|c| c.pending_be.pop_front())
        })
        .flatten();
        let Some(local_pos) = next_pos else {
            break;
        };

        let wx = geo.min[0].saturating_add(local_pos[0]);
        let wy = geo.min[1].saturating_add(local_pos[1]);
        let wz = geo.min[2].saturating_add(local_pos[2]);
        let cx = wx >> 4;
        let cz = wz >> 4;
        if deferred::has_pending(world_name, cx, cz) || !chunk_is_loaded(world, chunk_cache, cx, cz)
        {
            continue;
        }

        *be_reads_left = be_reads_left.saturating_sub(1);
        let wp = BlockPos {
            x: wx,
            y: wy,
            z: wz,
        };
        if let Some(nbt) = world.get_block_entity_nbt(wp) {
            let _ = content::with_snapshot_mut(cell, geo.scale, |snap| {
                snap.set_block_entity(local_pos, nbt);
            });
        }
    }
}
