//! Interior snapshot cache, `cells/<cell>.wjs` storage, chunk-generator content hook, and
//! incremental snapshot composition (Plan 04 C1–C4, E6).
//!
//! # Lock & Re-entrancy Rules
//!
//! - `snapshots` lock is **never** held across file I/O or any Pumpkin host call (including
//!   `palette::state_to_string`, `palette::string_to_state`, `ChunkBuffer` writes, or deferred
//!   queue / scanner calls).
//! - [`generate`] runs re-entrantly inside host chunk generation: it loads (if needed), takes
//!   `snapshots` briefly to clone only the overlapping sections, drops the lock, then writes to
//!   `ChunkBuffer`, never overwriting any barrier shell position.

use pumpkin_plugin_api::{ChunkBuffer, Server};
use tracing::{debug, error, warn};
use wiaj_core::assembly::Cell;
use wiaj_core::deferred::Action;
use wiaj_core::ids::JarId;
use wiaj_core::interior_geo::CellGeo;
use wiaj_core::layout;
use wiaj_core::snapshot::{
    AIR_STATE, ComposeJob, OwnedComposePart, Section, Snapshot, section_index,
};
use wiaj_core::snapshot_codec::{self, SnapshotFormat};

use crate::interior::{generator, palette, scanner, world};
use crate::state::{self, ActiveComposeJob, CachedSnapshot};
use crate::tick::{self, Budget, Job};
use crate::{deferred, selftest, storage};

/// Minimum ticks between periodic background saves of a dirty snapshot (Plan 04 C2).
const SNAPSHOT_SAVE_DEBOUNCE_TICKS: u64 = 200;
/// Maximum non-uniform source sections composed synchronously in the first step (Plan 04 E6).
const SYNC_COMPOSE_MAX_NON_UNIFORM_SECTIONS: usize = 64;
/// Sections processed per slice before re-checking the tick budget during async `Job::Compose`.
const ASYNC_COMPOSE_SLICE_SECTIONS: usize = 4;

pub(crate) fn cell_file(cell: i32) -> String {
    format!("{}/{cell}.wjs", storage::CELLS_DIR)
}

/// Resolves the [`CellGeo`] for `cell` from `repo` using lock-free layout parameters.
///
/// Only briefly locks `repo`; safe to call outside the `snapshots` lock.
fn resolve_geo_for_cell(cell: i32) -> Option<CellGeo> {
    let layout = generator::active_layout();
    state::with_repo(|repo| {
        repo.by_cell(cell)
            .map(|rec| CellGeo::from_record_with_layout(rec, layout.stride, layout.gap, layout.base_y))
    })
    .flatten()
}

/// Ensures `cell`'s snapshot is present in the in-memory cache if a file exists on disk.
///
/// Returns `true` if `cell` is now in the cache, `false` if no file exists (or the file was
/// corrupt and quarantined). Never holds `snapshots` across disk I/O or host palette calls.
pub(crate) fn ensure_loaded(cell: i32) -> bool {
    ensure_loaded_with_geo(cell, None)
}

/// Like [`ensure_loaded`], with an optional [`CellGeo`] hint used when stripping legacy `WJS1`
/// padding-shell barriers on load (Plan 15 Stage B).
///
/// Callers that already hold a `CellGeo` (such as [`generate`], [`compose_into`], or
/// `materialize`) pass `Some(geo)` so `WJS1` stripping works even when `cell` is no longer in
/// `repo` (for example during crash recovery) or inside re-entrant chunk generation.
pub(crate) fn ensure_loaded_with_geo(cell: i32, geo_hint: Option<&CellGeo>) -> bool {
    let status = state::with_snapshots(|cache| {
        if let Some(entry) = cache.entries.get_mut(&cell) {
            cache.access_clock = cache.access_clock.wrapping_add(1);
            entry.last_access = cache.access_clock;
            return if entry.needs_strip {
                LoadStatus::NeedsStrip
            } else {
                LoadStatus::Cached
            };
        }
        if cache.loading.contains(&cell) {
            return LoadStatus::InProgress;
        }
        cache.loading.insert(cell);
        LoadStatus::NeedRead
    })
    .unwrap_or(LoadStatus::InProgress);

    match status {
        LoadStatus::Cached => return true,
        LoadStatus::InProgress => return false,
        LoadStatus::NeedsStrip => {
            if let Some(geo) = geo_hint.cloned().or_else(|| resolve_geo_for_cell(cell))
                && let Some(barrier) = generator::resolve_barrier_state()
            {
                let min_y = generator::interior_min_y();
                let max_y = generator::interior_max_y().saturating_sub(1);
                let stripped = state::with_snapshots(|cache| {
                    let entry = cache.entries.get_mut(&cell)?;
                    if !entry.needs_strip {
                        return None;
                    }
                    let count = wiaj_core::legacy_shell::strip_padding_barriers(
                        &mut entry.snapshot,
                        &geo,
                        barrier,
                        min_y,
                        max_y,
                    );
                    entry.snapshot.mark_dirty();
                    entry.force_save = true;
                    entry.needs_strip = false;
                    Some(count)
                })
                .flatten();
                if let Some(count) = stripped {
                    debug!(
                        "migrated deferred WJS1 snapshot cell={cell} stripped_barriers={count}"
                    );
                }
            }
            return true;
        }
        LoadStatus::NeedRead => {}
    }

    let rel = cell_file(cell);
    let loaded = match storage::read_bytes(&rel) {
        Ok(None) => None,
        Ok(Some(bytes)) => match snapshot_codec::decode_with_format(&bytes, &palette::string_to_state) {
            Ok((mut snap, unknown, format)) => {
                if !unknown.is_empty() {
                    warn!(
                        "Snapshot {rel} contained {} unknown block state(s) decoded as air: {:?}",
                        unknown.len(),
                        unknown
                    );
                }
                let (force_save, needs_strip) = match format {
                    SnapshotFormat::V2 => (false, false),
                    SnapshotFormat::V1 => {
                        if let Some(geo) = geo_hint.cloned().or_else(|| resolve_geo_for_cell(cell))
                            && let Some(barrier) = generator::resolve_barrier_state()
                        {
                            let min_y = generator::interior_min_y();
                            let max_y = generator::interior_max_y().saturating_sub(1);
                            let count = wiaj_core::legacy_shell::strip_padding_barriers(
                                &mut snap,
                                &geo,
                                barrier,
                                min_y,
                                max_y,
                            );
                            snap.mark_dirty();
                            debug!(
                                "migrated WJS1 snapshot cell={cell} stripped_barriers={count}"
                            );
                            (true, false)
                        } else {
                            // Keep unstripped flag so we strip as soon as geo & barrier are known;
                            // never mark dirty until stripped so V1 is not prematurely saved as V2.
                            (false, true)
                        }
                    }
                };
                Some((snap, force_save, needs_strip))
            }
            Err(err) => {
                let moved = match storage::quarantine(&rel) {
                    Ok(dst) => dst,
                    Err(q_err) => {
                        storage::report_problem(&format!("Failed to quarantine corrupt snapshot {rel}: {q_err}"));
                        format!("{rel} (quarantine failed)")
                    }
                };
                storage::report_problem(&format!("Snapshot {rel} is corrupt and was moved to {moved}; treating as empty ({err})"));
                None
            }
        },
        Err(err) => {
            storage::report_problem(&format!("Failed to read snapshot {rel}: {err}; treating as empty"));
            None
        }
    };

    let now = state::current_tick();
    let present = state::with_snapshots(|cache| {
        cache.loading.remove(&cell);
        if let Some((snap, force_save, needs_strip)) = loaded {
            cache.access_clock = cache.access_clock.wrapping_add(1);
            let access = cache.access_clock;
            cache.entries.entry(cell).or_insert(CachedSnapshot {
                snapshot: snap,
                last_access: access,
                last_saved_tick: now,
                force_save,
                needs_strip,
            });
            true
        } else {
            cache.entries.contains_key(&cell)
        }
    })
    .unwrap_or(false);

    if present {
        evict_if_needed();
    }
    present
}

enum LoadStatus {
    Cached,
    NeedsStrip,
    InProgress,
    NeedRead,
}

/// Runs `f` with a read-only reference to `cell`'s snapshot (loading from disk if needed).
///
/// **Contract (R2):** `f` must NOT call any Pumpkin host function or perform file I/O.
pub fn with_snapshot<R>(cell: i32, f: impl FnOnce(Option<&Snapshot>) -> R) -> R {
    let _ = ensure_loaded(cell);
    state::with_snapshots_opt(|cache_opt| match cache_opt {
        Some(cache) => {
            if let Some(entry) = cache.entries.get_mut(&cell) {
                cache.access_clock = cache.access_clock.wrapping_add(1);
                entry.last_access = cache.access_clock;
                f(Some(&entry.snapshot))
            } else {
                f(None)
            }
        }
        None => f(None),
    })
}

/// Like [`with_snapshot`], passing `geo` as a hint for `WJS1` padding-shell stripping on load.
///
/// **Contract (R2):** `f` must NOT call any Pumpkin host function or perform file I/O.
pub fn with_snapshot_for_geo<R>(
    cell: i32,
    geo: &CellGeo,
    f: impl FnOnce(Option<&Snapshot>) -> R,
) -> R {
    let _ = ensure_loaded_with_geo(cell, Some(geo));
    state::with_snapshots_opt(|cache_opt| match cache_opt {
        Some(cache) => {
            if let Some(entry) = cache.entries.get_mut(&cell) {
                cache.access_clock = cache.access_clock.wrapping_add(1);
                entry.last_access = cache.access_clock;
                f(Some(&entry.snapshot))
            } else {
                f(None)
            }
        }
        None => f(None),
    })
}

/// Runs `f` with mutable access to `cell`'s snapshot, loading from disk or creating an empty
/// snapshot at `create_scale` if absent.
///
/// **Contract (R2):** `f` must NOT call any Pumpkin host function or perform file I/O.
pub fn with_snapshot_mut<R>(
    cell: i32,
    create_scale: i32,
    f: impl FnOnce(&mut Snapshot) -> R,
) -> Option<R> {
    let _ = ensure_loaded(cell);
    let now = state::current_tick();
    let res = state::with_snapshots(|cache| {
        cache.access_clock = cache.access_clock.wrapping_add(1);
        let access = cache.access_clock;
        let entry = cache.entries.entry(cell).or_insert_with(|| CachedSnapshot {
            snapshot: Snapshot::new(create_scale),
            last_access: access,
            last_saved_tick: now,
            force_save: false,
            needs_strip: false,
        });
        entry.last_access = access;
        f(&mut entry.snapshot)
    });
    evict_if_needed();
    res
}

/// Installs `snapshot` for `cell` in the cache, saves it immediately to disk, and enforces LRU
/// cache bounds.
pub fn put(cell: i32, mut snapshot: Snapshot) {
    snapshot.mark_dirty();
    let version = snapshot.version();
    let to_save = snapshot.clone();
    let now = state::current_tick();

    state::with_snapshots(|cache| {
        cache.access_clock = cache.access_clock.wrapping_add(1);
        let access = cache.access_clock;
        cache.entries.insert(
            cell,
            CachedSnapshot {
                snapshot,
                last_access: access,
                last_saved_tick: now,
                force_save: true,
                needs_strip: false,
            },
        );
    });

    if save_snapshot_to_disk(cell, &to_save, true) {
        state::with_snapshots(|cache| {
            if let Some(entry) = cache.entries.get_mut(&cell)
                && entry.snapshot.version() == version
            {
                entry.snapshot.clear_dirty();
                entry.last_saved_tick = now;
                entry.force_save = false;
            }
        });
    }

    evict_if_needed();
}

/// Marks `cell`'s cached snapshot (if present) for immediate save on the next flush.
pub fn mark_immediate_save(cell: i32) {
    state::with_snapshots(|cache| {
        if let Some(entry) = cache.entries.get_mut(&cell) {
            entry.force_save = true;
            entry.snapshot.mark_dirty();
        }
    });
}

/// Drops any cached snapshot and deletes the disk file for `jar_id` (if still present in repo).
#[allow(dead_code)]
pub fn forget(jar_id: JarId) {
    let cell = state::with_repo(|repo| repo.by_id(jar_id).map(|r| r.cell())).flatten();
    if let Some(c) = cell {
        forget_cell(c);
    }
}

/// Drops `cell` from the in-memory snapshot cache and deletes `cells/<cell>.wjs` from disk.
pub fn forget_cell(cell: i32) {
    state::with_snapshots(|cache| {
        cache.entries.remove(&cell);
        cache.loading.remove(&cell);
    });
    let rel = cell_file(cell);
    if let Err(err) = storage::remove_file(&rel) {
        warn!("Failed to delete snapshot {rel}: {err}");
    }
    // The materialization record of the abandoned cell goes with it.
    crate::interior::materialize::forget_cell(cell);
}

/// Evicts the least-recently-used non-occupied snapshots while total memory exceeds
/// `performance.snapshot-cache-mb`. Dirty snapshots are saved before eviction.
fn evict_if_needed() {
    let budget_mb = state::config().performance.snapshot_cache_mb.max(8) as usize;
    let budget_bytes = budget_mb.saturating_mul(1024 * 1024);

    // Quick check without allocating occupied set when under budget.
    let over_budget = state::with_snapshots(|cache| {
        let total: usize = cache
            .entries
            .values()
            .map(|e| e.snapshot.memory_bytes())
            .sum();
        total > budget_bytes
    })
    .unwrap_or(false);
    if !over_budget {
        return;
    }

    let occupied = scanner::occupied_cells();
    for _ in 0..64 {
        enum EvictStep {
            Done,
            EvictedClean,
            SaveThenEvict(i32, u64, Snapshot),
        }

        let step = state::with_snapshots(|cache| {
            let total: usize = cache
                .entries
                .values()
                .map(|e| e.snapshot.memory_bytes())
                .sum();
            if total <= budget_bytes {
                return EvictStep::Done;
            }
            let victim = cache
                .entries
                .iter()
                // (an unstripped WJS1 snapshot stays in memory until it is stripped and saved)
                .filter(|(cell, entry)| !occupied.contains(cell) && !entry.needs_strip)
                .min_by_key(|(_, entry)| entry.last_access)
                .map(|(&cell, entry)| (cell, entry.snapshot.is_dirty(), entry.snapshot.version()));

            let Some((cell, dirty, version)) = victim else {
                return EvictStep::Done;
            };
            if dirty {
                if let Some(entry) = cache.entries.get(&cell) {
                    EvictStep::SaveThenEvict(cell, version, entry.snapshot.clone())
                } else {
                    EvictStep::Done
                }
            } else {
                cache.entries.remove(&cell);
                EvictStep::EvictedClean
            }
        })
        .unwrap_or(EvictStep::Done);

        match step {
            EvictStep::Done => break,
            EvictStep::EvictedClean => continue,
            EvictStep::SaveThenEvict(cell, version, snap) => {
                if save_snapshot_to_disk(cell, &snap, true) {
                    state::with_snapshots(|cache| {
                        if let Some(entry) = cache.entries.get(&cell)
                            && entry.snapshot.version() == version
                        {
                            cache.entries.remove(&cell);
                        }
                    });
                } else {
                    // Don't discard unsaved data if disk write failed; stop evicting this pass.
                    break;
                }
            }
        }
    }
}

/// Persists dirty snapshots that are either due (≥ 200 ticks since last write), marked for
/// immediate save, or all dirty snapshots when `force == true`.
///
/// Performs zero allocations when no snapshot is dirty.
pub fn flush_dirty(force: bool) {
    let now = state::current_tick();

    // Fast idle check: zero allocations when nothing needs saving.
    let any_due = state::with_snapshots(|cache| {
        cache.entries.values().any(|e| {
            e.snapshot.is_dirty()
                && !e.needs_strip
                && (force
                    || e.force_save
                    || now.saturating_sub(e.last_saved_tick) >= SNAPSHOT_SAVE_DEBOUNCE_TICKS)
        })
    })
    .unwrap_or(false);
    if !any_due {
        return;
    }

    let mut due: Vec<(bool, i32, u64, Snapshot)> = state::with_snapshots(|cache| {
        cache
            .entries
            .iter()
            .filter(|(_, e)| {
                e.snapshot.is_dirty()
                    && !e.needs_strip
                    && (force
                        || e.force_save
                        || now.saturating_sub(e.last_saved_tick) >= SNAPSHOT_SAVE_DEBOUNCE_TICKS)
            })
            .map(|(&cell, e)| (e.force_save, cell, e.snapshot.version(), e.snapshot.clone()))
            .collect()
    })
    .unwrap_or_default();
    // Writes cost milliseconds (fsync): outside a forced flush at most one snapshot is written
    // per call (per tick), immediate saves first; the others follow on the next ticks (R4).
    due.sort_by_key(|&(immediate, cell, _, _)| (!immediate, cell));
    if !force {
        due.truncate(1);
    }
    let due: Vec<(i32, u64, Snapshot)> =
        due.into_iter().map(|(_, cell, version, snap)| (cell, version, snap)).collect();

    for (cell, version, snap) in due {
        if save_snapshot_to_disk(cell, &snap, force) {
            state::with_snapshots(|cache| {
                if let Some(entry) = cache.entries.get_mut(&cell)
                    && entry.snapshot.version() == version
                {
                    entry.snapshot.clear_dirty();
                    entry.last_saved_tick = now;
                    entry.force_save = false;
                }
            });
        }
    }
}

/// Tick phase for debounced snapshot persistence (Plan 04 C2).
pub fn tick_flush(_server: &Server, _budget: &mut Budget) {
    flush_dirty(false);
}

fn save_snapshot_to_disk(cell: i32, snap: &Snapshot, durable: bool) -> bool {
    let bytes = snapshot_codec::encode(snap, &palette::state_to_string);
    let rel = cell_file(cell);
    let written = if durable {
        storage::write_atomic_bytes(&rel, &bytes)
    } else {
        storage::write_atomic_bytes_unsynced(&rel, &bytes)
    };
    match written {
        Ok(()) => {
            debug!(
                "snapshot saved cell={cell} sections={} block_entities={}",
                snap.section_count(),
                snap.block_entities.len()
            );
            true
        }
        Err(err) => {
            error!("Failed to save snapshot {rel}: {err}");
            false
        }
    }
}

/// Populates interior content for `jar_id` inside chunk `(chunk_x, chunk_z)` from its cell
/// snapshot after the barrier shell has been written (Plan 04 C3).
///
/// - For an empty (all-air) or missing snapshot, performs **zero** buffer writes (Plan 04 G).
/// - Writes into the full assembly cell boxes (the margin barrier shell lies outside them).
/// - Runs re-entrantly inside host chunk generation: briefly locks `snapshots` to clone only the
///   sections overlapping this chunk column, releases the lock, then writes to `buffer`.
pub fn generate(
    geo: &CellGeo,
    _jar_id: JarId,
    chunk_x: i32,
    chunk_z: i32,
    buffer: &mut ChunkBuffer,
) {
    if geo.scale <= 0 {
        return;
    }
    let pitch = generator::active_pitch();
    let Some(cell) = layout::index_at(geo.min[0], geo.min[2], pitch) else {
        return;
    };

    if !ensure_loaded_with_geo(cell, Some(geo)) {
        return;
    }

    let Some(chunk_min_x) = chunk_x.checked_mul(16) else {
        return;
    };
    let Some(chunk_max_x) = chunk_min_x.checked_add(15) else {
        return;
    };
    let Some(chunk_min_z) = chunk_z.checked_mul(16) else {
        return;
    };
    let Some(chunk_max_z) = chunk_min_z.checked_add(15) else {
        return;
    };
    let min_y = buffer.min_y();
    let height = buffer.height();
    if height == 0 {
        return;
    }
    let Some(max_y) = i64::from(min_y)
        .checked_add(i64::from(height) - 1)
        .and_then(|v| i32::try_from(v).ok())
    else {
        return;
    };

    let (bbox_min, bbox_max) = geo.block_bounds();
    let clip_wx0 = chunk_min_x.max(bbox_min[0]);
    let clip_wx1 = chunk_max_x.min(bbox_max[0]);
    let clip_wy0 = min_y.max(bbox_min[1]);
    let clip_wy1 = max_y.min(bbox_max[1]);
    let clip_wz0 = chunk_min_z.max(bbox_min[2]);
    let clip_wz1 = chunk_max_z.min(bbox_max[2]);
    if clip_wx0 > clip_wx1 || clip_wy0 > clip_wy1 || clip_wz0 > clip_wz1 {
        return;
    }

    let local_min = [
        clip_wx0.saturating_sub(geo.min[0]),
        clip_wy0.saturating_sub(geo.min[1]),
        clip_wz0.saturating_sub(geo.min[2]),
    ];
    let local_max = [
        clip_wx1.saturating_sub(geo.min[0]),
        clip_wy1.saturating_sub(geo.min[1]),
        clip_wz1.saturating_sub(geo.min[2]),
    ];

    let sx0 = (local_min[0].max(0)) >> 4;
    let sy0 = (local_min[1].max(0)) >> 4;
    let sz0 = (local_min[2].max(0)) >> 4;
    let sx1 = (local_max[0].max(0)) >> 4;
    let sy1 = (local_max[1].max(0)) >> 4;
    let sz1 = (local_max[2].max(0)) >> 4;

    // Briefly take `snapshots` lock, copy ONLY the overlapping non-air sections, release lock.
    let overlapping: Vec<([i16; 3], Section)> = state::with_snapshots(|cache| {
        let Some(entry) = cache.entries.get_mut(&cell) else {
            return Vec::new();
        };
        if entry.snapshot.sections().is_empty() {
            return Vec::new();
        }
        cache.access_clock = cache.access_clock.wrapping_add(1);
        entry.last_access = cache.access_clock;

        let mut out = Vec::new();
        for sy in sy0..=sy1 {
            let Ok(sy16) = i16::try_from(sy) else {
                continue;
            };
            for sz in sz0..=sz1 {
                let Ok(sz16) = i16::try_from(sz) else {
                    continue;
                };
                for sx in sx0..=sx1 {
                    let Ok(sx16) = i16::try_from(sx) else {
                        continue;
                    };
                    let key = [sx16, sy16, sz16];
                    if let Some(sec) = entry.snapshot.section(key)
                        && !sec.is_all_air()
                    {
                        out.push((key, sec.clone()));
                    }
                }
            }
        }
        out
    })
    .unwrap_or_default();

    if overlapping.is_empty() {
        return;
    }

    let s = geo.scale;
    for (sec_key, section) in &overlapping {
        let sec_wx0 = geo.min[0].saturating_add(i32::from(sec_key[0]) << 4);
        let sec_wy0 = geo.min[1].saturating_add(i32::from(sec_key[1]) << 4);
        let sec_wz0 = geo.min[2].saturating_add(i32::from(sec_key[2]) << 4);
        let sec_wx1 = sec_wx0.saturating_add(15);
        let sec_wy1 = sec_wy0.saturating_add(15);
        let sec_wz1 = sec_wz0.saturating_add(15);

        let ix0 = sec_wx0.max(clip_wx0);
        let ix1 = sec_wx1.min(clip_wx1);
        let iy0 = sec_wy0.max(clip_wy0);
        let iy1 = sec_wy1.min(clip_wy1);
        let iz0 = sec_wz0.max(clip_wz0);
        let iz1 = sec_wz1.min(clip_wz1);
        if ix0 > ix1 || iy0 > iy1 || iz0 > iz1 {
            continue;
        }

        match section {
            Section::Uniform(state_id) => {
                let st = *state_id;
                if st == AIR_STATE {
                    continue;
                }
                // Fill clipped to each overlapping assembly cell's full room box (margin shell is
                // outside), skipping any Z7 floor/top cap layer that holds the barrier shell.
                for &ac in geo.assembly.cells() {
                    let Some((bx0, by0, bz0, bx1, by1, bz1)) = cell_world_box(geo, ac) else {
                        continue;
                    };
                    let fx0 = ix0.max(bx0);
                    let fx1 = ix1.min(bx1);
                    let mut fy0 = iy0.max(by0);
                    let mut fy1 = iy1.min(by1);
                    if fy0 == min_y
                        && by0 <= min_y
                        && !geo.assembly.contains(ac.x, ac.y.saturating_sub(1), ac.z)
                    {
                        fy0 = fy0.saturating_add(1);
                    }
                    if fy1 == max_y
                        && by1 >= max_y
                        && !geo.assembly.contains(ac.x, ac.y.saturating_add(1), ac.z)
                    {
                        fy1 = fy1.saturating_sub(1);
                    }
                    let fz0 = iz0.max(bz0);
                    let fz1 = iz1.min(bz1);
                    if fx0 > fx1 || fy0 > fy1 || fz0 > fz1 {
                        continue;
                    }
                    if let (Ok(lx0), Ok(lx1), Ok(lz0), Ok(lz1)) = (
                        u8::try_from(fx0 - chunk_min_x),
                        u8::try_from(fx1 - chunk_min_x),
                        u8::try_from(fz0 - chunk_min_z),
                        u8::try_from(fz1 - chunk_min_z),
                    ) && lx1 < 16
                        && lz1 < 16
                    {
                        buffer.fill_cuboid(lx0, fy0, lz0, lx1, fy1, lz1, st);
                    }
                }
            }
            Section::Paletted { .. } => {
                for wy in iy0..=iy1 {
                    let sy_off = (wy - sec_wy0) as usize;
                    let rel_y = wy - geo.min[1];
                    if rel_y < 0 {
                        continue;
                    }
                    let ac_y = rel_y / s;
                    for wz in iz0..=iz1 {
                        let sz_off = (wz - sec_wz0) as usize;
                        let rel_z = wz - geo.min[2];
                        if rel_z < 0 {
                            continue;
                        }
                        let ac_z = rel_z / s;
                        let Ok(chunk_lz) = u8::try_from(wz - chunk_min_z) else {
                            continue;
                        };
                        if chunk_lz >= 16 {
                            continue;
                        }
                        for wx in ix0..=ix1 {
                            let sx_off = (wx - sec_wx0) as usize;
                            let Some(idx) = section_index(sx_off, sy_off, sz_off) else {
                                continue;
                            };
                            let st = section.get(idx);
                            if st == AIR_STATE {
                                continue;
                            }
                            let rel_x = wx - geo.min[0];
                            if rel_x < 0 {
                                continue;
                            }
                            let ac_x = rel_x / s;
                            if !geo.assembly.contains(ac_x, ac_y, ac_z) {
                                continue;
                            }
                            if wiaj_core::boundary::is_cap_shell(geo, wx, wy, wz, min_y, max_y) {
                                continue;
                            }
                            if let Ok(chunk_lx) = u8::try_from(wx - chunk_min_x)
                                && chunk_lx < 16
                            {
                                buffer.set_block(chunk_lx, wy, chunk_lz, st);
                            }
                        }
                    }
                }
            }
        }
    }
}

fn cell_world_box(geo: &CellGeo, c: Cell) -> Option<(i32, i32, i32, i32, i32, i32)> {
    let s = geo.scale;
    if s <= 0 {
        return None;
    }
    let x0 = geo.min[0].checked_add(c.x.checked_mul(s)?)?;
    let x1 = x0.checked_add(s - 1)?;
    let y0 = geo.min[1].checked_add(c.y.checked_mul(s)?)?;
    let y1 = y0.checked_add(s - 1)?;
    let z0 = geo.min[2].checked_add(c.z.checked_mul(s)?)?;
    let z1 = z0.checked_add(s - 1)?;
    Some((x0, y0, z0, x1, y1, z1))
}

/// Source description passed to [`compose_into`] (Plan 04 E6).
#[derive(Clone, Debug)]
pub struct ComposeSource {
    /// Cell index of the source snapshot.
    pub cell: i32,
    /// Optional jar id (if currently occupied, a D5-style final scan pass runs first).
    pub jar_id: Option<JarId>,
    /// Geometry (assembly + scale) of the source jar.
    pub source_geo: CellGeo,
    /// Cell offset applied to `cells` when placing them into the target assembly.
    pub offset_cells: [i32; 3],
    /// Source assembly cells to copy.
    pub cells: Vec<Cell>,
}

/// Composes one or more source snapshots into `target_cell` via the unified `Job::Compose` path
/// (Plan 04 E6).
///
/// - Any source jar that is currently occupied first receives a D5-style final scan pass.
/// - If estimated work is ≤ 64 non-uniform sections, the job completes synchronously in its first
///   step and still reports completion through `Job::ComposeDone { target_cell, token }`.
/// - Larger compositions advance incrementally under the tick `Budget` via `Job::Compose`.
/// - On completion, saves the target snapshot immediately and enqueues one `SetBlockEntity`
///   deferred action per composed block entity at its translated interior-world coordinate.
pub fn compose_into(
    server: &Server,
    target_cell: i32,
    target_geo: CellGeo,
    sources: &[ComposeSource],
) -> Result<u64, String> {
    // Bring any currently occupied source jars up to date first (Plan 04 E6).
    for src in sources {
        if let Some(jar_id) = src.jar_id
            && scanner::is_occupied(jar_id)
        {
            scanner::final_pass_for_jar(server, jar_id);
        }
    }

    let mut owned_parts = Vec::with_capacity(sources.len());
    for src in sources {
        let snap = with_snapshot_for_geo(src.cell, &src.source_geo, |opt| {
            opt.cloned()
                .unwrap_or_else(|| Snapshot::new(src.source_geo.scale))
        });
        owned_parts.push(OwnedComposePart {
            source: snap,
            source_geo: src.source_geo.clone(),
            offset_cells: src.offset_cells,
            cells: src.cells.clone(),
        });
    }

    let job = ComposeJob::new(target_geo, owned_parts).map_err(|e| e.to_string())?;
    let sync_first_step =
        job.estimated_non_uniform_sections() <= SYNC_COMPOSE_MAX_NON_UNIFORM_SECTIONS;

    // Chunks of the target cell generated from now until the job finishes lack the final content
    // (the generator must not mark them materialized).
    crate::interior::materialize::compose_started(target_cell);
    let token = state::with_snapshots(|cache| {
        cache.next_compose_token = cache.next_compose_token.wrapping_add(1).max(1);
        let tok = cache.next_compose_token;
        cache.compose_jobs.push(ActiveComposeJob {
            target_cell,
            token: tok,
            job,
        });
        tok
    })
    .ok_or_else(|| "plugin state not initialized".to_owned())?;

    if sync_first_step {
        // Complete synchronously in step 1 while still going through the single job path.
        advance_compose_job_by_token(token, None);
    } else {
        tick::run_later(1, Job::Compose);
    }

    Ok(token)
}

/// Advances queued `Job::Compose` jobs under the tick `Budget` (Plan 04 E6).
pub fn step_compose(_server: &Server, budget: &mut Budget) {
    let token = state::with_snapshots(|cache| cache.compose_jobs.first().map(|j| j.token)).flatten();
    let Some(tok) = token else {
        return;
    };

    let more_left = advance_compose_job_by_token(tok, Some(budget));
    if more_left {
        tick::run_later(1, Job::Compose);
    }
}

/// Returns `true` if there is still compose work remaining after this call.
fn advance_compose_job_by_token(token: u64, budget: Option<&mut Budget>) -> bool {
    let mut active = state::with_snapshots(|cache| {
        let pos = cache.compose_jobs.iter().position(|j| j.token == token)?;
        Some(cache.compose_jobs.remove(pos))
    })
    .flatten();

    let Some(mut job_entry) = active.take() else {
        return state::with_snapshots(|c| !c.compose_jobs.is_empty()).unwrap_or(false);
    };

    let finished = match budget {
        None => {
            // Synchronous first-step completion.
            job_entry.job.step(usize::MAX)
        }
        Some(b) => {
            let mut done = false;
            while b.time_left() {
                if job_entry.job.step(ASYNC_COMPOSE_SLICE_SECTIONS) {
                    done = true;
                    break;
                }
            }
            done
        }
    };

    if !finished {
        state::with_snapshots(|cache| {
            cache.compose_jobs.insert(0, job_entry);
        });
        return true;
    }

    let target_cell = job_entry.target_cell;
    let tok = job_entry.token;
    let target_min = job_entry.job.target_geo().min;
    let result_snap = job_entry.job.finish();

    // Enqueue one SetBlockEntity deferred action per composed block entity at its translated
    // interior-world coordinate (Plan 04 E6).
    if !result_snap.block_entities.is_empty() {
        let interior_world = world::world_name();
        for (&local_pos, nbt) in &result_snap.block_entities {
            let world_pos = [
                target_min[0].saturating_add(local_pos[0]),
                target_min[1].saturating_add(local_pos[1]),
                target_min[2].saturating_add(local_pos[2]),
            ];
            let _ = deferred::push(
                &interior_world,
                Action::SetBlockEntity {
                    pos: world_pos,
                    nbt: nbt.clone(),
                },
            );
        }
    }

    // Store & save immediately.
    put(target_cell, result_snap);
    // The snapshot is final: chunks generated from now on get the complete content.
    crate::interior::materialize::compose_finished(target_cell);

    // Notify completion through the unified Job::ComposeDone event.
    tick::run_later(
        0,
        Job::ComposeDone {
            target_cell,
            token: tok,
        },
    );

    state::with_snapshots(|c| !c.compose_jobs.is_empty()).unwrap_or(false)
}

/// Callback entrypoint invoked by `Job::ComposeDone { target_cell, token }` (Plan 04 E6).
///
/// Combination / detachment completions are handled first by [`crate::combine::on_compose_done`]
/// (Plan 06); tokens that are not theirs (selftest jobs) are forwarded to the selftest.
pub fn on_compose_done(server: &Server, target_cell: i32, token: u64) {
    selftest::on_compose_done(server, target_cell, token);
}
