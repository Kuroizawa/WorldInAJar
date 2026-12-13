//! Incremental interior snapshot scanner, hot-section block events, and 25 ms final pass
//! (Plan 04 D1–D7).

use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

use pumpkin_plugin_api::events::{
    BlockBreakEvent, BlockPlaceEvent, EventHandler, EventPriority,
};
use pumpkin_plugin_api::world::BlockPos;
use pumpkin_plugin_api::{Context, Server, World};
use tracing::debug;
use wiaj_core::hot_sections;
use wiaj_core::ids::JarId;
use wiaj_core::interior_geo::CellGeo;
use wiaj_core::layout;
use wiaj_core::scan_budget::{self, ROWS_PER_UNIT, UNIT_READS, UnitRequest};
use wiaj_core::snapshot::{AIR_STATE, SECTION_VOLUME, Snapshot, section_index};

use crate::deferred;
use crate::interior::{content, materialize, palette, preview_hooks, world};
use crate::state::{self, PartialSection};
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
        );
    context
        .register_event_handler::<BlockBreakEvent, _>(
            InteriorBlockBreakHandler,
            EventPriority::Normal,
            false,
        );
    Ok(())
}

struct InteriorBlockPlaceHandler;

impl EventHandler<BlockPlaceEvent> for InteriorBlockPlaceHandler {
    async fn handle(&self, _server: Server, wiaj_event: pumpkin_plugin_api::events::EventRef<'_, BlockPlaceEvent>) {
        let Ok(event) = wiaj_event.get() else { return };
        let wiaj_out: BlockPlaceEvent = async move {
        if !event.cancelled {
            let world_name = crate::worlds::key_of(&event.player.get_world());
            if world_name == world::world_name() {
                mark_block_hot(event.block_pos);
            }
        }
        event
    }
        .await;
        let _ = wiaj_event.set(wiaj_out);
    }
}

struct InteriorBlockBreakHandler;

impl EventHandler<BlockBreakEvent> for InteriorBlockBreakHandler {
    async fn handle(&self, _server: Server, wiaj_event: pumpkin_plugin_api::events::EventRef<'_, BlockBreakEvent>) {
        let Ok(event) = wiaj_event.get() else { return };
        let wiaj_out: BlockBreakEvent = async move {
        if !event.cancelled
            && let Some(ref player) = event.player
            && crate::worlds::key_of(&player.get_world()) == world::world_name()
        {
            mark_block_hot(event.block_pos);
        }
        event
    }
        .await;
        let _ = wiaj_event.set(wiaj_out);
    }
}

fn mark_block_hot(pos: BlockPos) {
    // A temporary plugin block (the selftest scratch barrel) and the cell materialization writes are not
    // player edits.
    if materialize::is_writing() || crate::drop::is_temp_block([pos.x, pos.y, pos.z]) {
        return;
    }
    let target = locate([pos.x, pos.y, pos.z]).and_then(|t| {
        // Plan 18 3.4 rule 1: a block on a section border also queues the section across it
        // (the partner of a chest or door half can sit there).
        let keys = hot_sections::sections_for_block(t.local, &Snapshot::section_keys_for_geo(&t.geo));
        (!keys.is_empty()).then_some((t.jar, keys))
    });

    let Some((jar_id, keys)) = target else {
        return;
    };

    let due = state::current_tick().saturating_add(hot_sections::RECHECK_DELAY_TICKS);
    state::with_scanner(|s| {
        if !s.occupied_jars.contains(&jar_id) {
            return;
        }
        let cursor = s.cursors.entry(jar_id).or_default();
        for key in keys {
            if cursor.hot.len() < HOT_QUEUE_CAP && cursor.hot_set.insert(key) {
                cursor.hot.push_back(key);
            }
            // Rule 2: a second look once the block is written.
            cursor.recheck.push(key, due);
        }
    });
}

/// A block of the interior world inside a placed jar's cell.
struct Located {
    jar: JarId,
    cell: i32,
    geo: CellGeo,
    /// Cell-local coordinate (from `geo.min`).
    local: [i32; 3],
}

/// The placed jar whose interior cell contains the interior-world block `pos` (no host call).
fn locate(pos: [i32; 3]) -> Option<Located> {
    let active_layout = world::active_layout();
    let [x, y, z] = pos;
    let cell_idx = layout::index_at(x, z, active_layout.pitch())?;
    state::with_repo(|repo| {
        let rec = repo.by_cell(cell_idx)?;
        let geo = CellGeo::from_record_with_layout(
            rec,
            active_layout.stride,
            active_layout.gap,
            active_layout.base_y,
        );
        if !geo.contains_block(x, y, z) {
            return None;
        }
        let local = [
            x.saturating_sub(geo.min[0]),
            y.saturating_sub(geo.min[1]),
            z.saturating_sub(geo.min[2]),
        ];
        Some(Located { jar: rec.id(), cell: rec.cell(), geo, local })
    })
    .flatten()
}

/// The interaction probe (plan 18 3.4 rule 3), two ticks after a right click on `pos` in
/// `world_key`: a door, trapdoor, gate, lever, button or repeater changes its state without a
/// place or break event. Reads the one block (chunk-loaded check first) and, when it differs
/// from what a preview last saw, queues the rescan a place or break would have queued.
pub fn probe_block(server: &Server, world_key: &str, pos: [i32; 3]) {
    let interior = world_key == world::world_name();
    // Decide relevance before any host call: an occupied jar's cell, or a sampled outside block.
    let target = if interior {
        let Some(t) = locate(pos) else { return };
        if !state::with_scanner(|s| s.occupied_jars.contains(&t.jar)).unwrap_or(false) {
            return;
        }
        Some(t)
    } else {
        if !crate::hooks::preview::active() || !crate::preview::interior_samples_block(world_key, pos) {
            return;
        }
        None
    };
    let Some(world) = crate::worlds::by_key(server, world_key) else {
        return;
    };
    let [x, y, z] = pos;
    if !world.is_chunk_loaded(x >> 4, z >> 4) {
        return;
    }
    let now = world.get_block_state_id(BlockPos { x, y, z });
    // Plan 18 §3.6.4: a dyed sign, glow ink, an item put on a campfire change the block entity
    // only. For a content kind the content is compared as well (one more read).
    let kind = palette::content_kind_of(now);
    match target {
        Some(t) => {
            let seen = state::with_snapshots(|c| c.entries.get(&t.cell).map(|e| e.snapshot.get(t.local)))
                .flatten();
            let changed = seen != Some(now)
                || kind.is_some() && {
                    let nbt = world.get_block_entity_nbt(BlockPos { x, y, z });
                    state::with_snapshots(|c| {
                        let old = c.entries.get(&t.cell).and_then(|e| e.snapshot.block_entities.get(&t.local));
                        wiaj_core::preview::content::content_changed(old.map(Vec::as_slice), nbt.as_deref())
                    })
                    .unwrap_or(false)
                };
            if changed {
                mark_block_hot(BlockPos { x, y, z });
            }
        }
        None => {
            let changed = crate::preview::interior_probe_changed(world_key, pos, now)
                || kind.is_some_and(|kind| {
                    let content = world
                        .get_block_entity_nbt(BlockPos { x, y, z })
                        .and_then(|nbt| wiaj_core::preview::content::parse(kind, &nbt));
                    crate::preview::interior_probe_content_changed(world_key, pos, content.as_ref())
                });
            if changed {
                crate::hooks::preview::transport_block(world_key, pos);
            }
        }
    }
}

/// Moves the sections whose second look is due into the hot queues (plan 18 3.4 rule 2).
fn promote_rechecks(now: u64) {
    state::with_scanner(|s| {
        for cursor in s.cursors.values_mut() {
            if cursor.recheck.is_empty() {
                continue;
            }
            for key in cursor.recheck.take_due(now) {
                if cursor.hot.len() < HOT_QUEUE_CAP && cursor.hot_set.insert(key) {
                    cursor.hot.push_back(key);
                }
            }
        }
    });
}

/// Rows (16 reads each) in one section: 16 y-levels x 16 z-lines.
const SECTION_ROWS: usize = 256;

/// Per-tick scanning state of the incremental scan.
struct TickScan {
    started: Instant,
    /// The scanner's own share of the tick budget, in nanoseconds.
    share_ns: u64,
    config_cap: u32,
    reads_used: u32,
    scanned_any: bool,
    /// Set when a unit of work was refused because the budget was used up.
    denied: bool,
    be_reads_left: u32,
    starved_ticks: u32,
}

impl TickScan {
    /// Whether another unit of work (`UNIT_READS` block reads) may start within the time budget.
    /// The number of reads per tick therefore follows the budget and the measured cost per read;
    /// `performance.snapshot_reads_per_tick` only caps it from above.
    fn may_start_unit(&mut self, budget: &Budget) -> bool {
        let used_ns = u64::try_from(self.started.elapsed().as_nanos()).unwrap_or(u64::MAX);
        let remaining_ns = u64::try_from(budget.remaining().as_nanos()).unwrap_or(u64::MAX);
        let cost = state::with_scanner(|s| s.read_cost).unwrap_or_default();
        let ok = scan_budget::may_start_unit(
            &UnitRequest {
                unit_reads: UNIT_READS,
                reads_used: self.reads_used,
                config_cap: self.config_cap,
                remaining_ns,
                share_left_ns: self.share_ns.saturating_sub(used_ns),
                scanned_this_tick: self.scanned_any,
                starved_ticks: self.starved_ticks,
            },
            &cost,
        );
        if !ok {
            self.denied = true;
        }
        ok
    }
}

/// Delay added to the next round-robin pass for every complete pass that found no change.
const QUIET_STEP_TICKS: u64 = 10;
/// Longest wait between two round-robin passes of a quiet interior (2 s).
const QUIET_MAX_DELAY_TICKS: u64 = 40;

// UPSTREAM C6 (kept, plan 16 phase 4: `world.wit:750-758`, bulk only for generators): no bulk
// block read: per-block get_block_state_id scans
/// Tick phase: incrementally scans occupied jar interiors into their snapshots under the shared
/// wall-clock budget (Plan 04 D1–D7, Workflow R4).
///
/// The unit of work is a few rows of a section (about 0.13 ms); before each unit the remaining
/// budget (and the scanner's own quarter of it) is compared with the measured cost, so the
/// scanner stops early and resumes the same section next tick. With zero occupied jars, returns
/// after a single `HashSet::is_empty()` check with zero host calls and zero allocations
/// (Plan 04 D7, G).
pub fn tick_scan(server: &Server, budget: &mut Budget) {
    // D7 & G: zero host calls and zero allocations when idle.
    let (idle, starved_ticks) = state::with_scanner(|s| {
        let idle = s.occupied_jars.is_empty();
        if idle {
            s.last_tick_reads = 0;
            s.starved_ticks = 0;
        }
        (idle, s.starved_ticks)
    })
    .unwrap_or((true, 0));
    if idle {
        return;
    }
    // A temporary plugin block (the selftest scratch barrel) is in the world: never snapshot it (retry next tick).
    if crate::drop::any_in_flight() {
        return;
    }

    promote_rechecks(state::current_tick());

    let interior_world_name = world::world_name();
    let Some(interior_world) = crate::worlds::by_key(server, &interior_world_name) else {
        state::with_scanner(|s| s.last_tick_reads = 0);
        return;
    };

    let mut run = TickScan {
        started: Instant::now(),
        share_ns: (budget.total().as_nanos() as f64 * scan_budget::SCANNER_SHARE) as u64,
        config_cap: u32::try_from(state::config().performance.snapshot_reads_per_tick.max(1024))
            .unwrap_or(16_384),
        reads_used: 0,
        scanned_any: false,
        denied: false,
        be_reads_left: MAX_BE_NBT_READS_PER_TICK,
        starved_ticks,
    };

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

    while visited_jars < jar_list.len() && run.may_start_unit(budget) {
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
            &mut run.be_reads_left,
        );

        let all_keys = Snapshot::section_keys_for_geo(&geo);
        if all_keys.is_empty() {
            visited_jars = visited_jars.saturating_add(1);
            continue;
        }

        // Resume the section in progress, else pop the next hot section, else advance the
        // round-robin cursor across all_keys.
        let now = state::current_tick();
        let current = state::with_scanner(|s| {
            let cursor = s.cursors.entry(jar_id).or_default();
            if let Some(partial) = cursor.partial.take() {
                return Some((partial, false));
            }
            let (key, hot) = if let Some(hot_key) = cursor.hot.pop_front() {
                cursor.hot_set.remove(&hot_key);
                // An edit: the interior is not quiet, scan at full speed again.
                cursor.quiet_passes = 0;
                cursor.next_pass_tick = 0;
                (hot_key, true)
            } else {
                // Quiet backoff (plan 13 F): after complete passes that found nothing new the
                // next pass waits, up to QUIET_MAX_DELAY_TICKS. Changes the players make arrive
                // as hot sections immediately; only changes of the world itself (fluids,
                // pistons, falling blocks) wait for the next pass.
                if cursor.next_pass_tick > now {
                    return None;
                }
                let idx = cursor.section_idx % all_keys.len();
                cursor.section_idx = idx.saturating_add(1) % all_keys.len();
                if cursor.section_idx == 0 {
                    cursor.quiet_passes = if cursor.pass_changed { 0 } else { cursor.quiet_passes.saturating_add(1) };
                    cursor.pass_changed = false;
                    let delay = u64::from(cursor.quiet_passes)
                        .saturating_mul(QUIET_STEP_TICKS)
                        .min(QUIET_MAX_DELAY_TICKS);
                    cursor.next_pass_tick = now.saturating_add(delay);
                }
                (*all_keys.get(idx)?, false)
            };
            Some((
                PartialSection {
                    key,
                    next_row: 0,
                    states: vec![AIR_STATE; SECTION_VOLUME],
                    be_positions: Vec::new(),
                },
                hot,
            ))
        })
        .flatten();
        let Some((partial, was_hot)) = current else {
            visited_jars = visited_jars.saturating_add(1);
            continue;
        };
        // A section in a chunk that is not materialized yet is not scanned; a hot (edited)
        // section waits until it is.
        if !materialize::section_ready(cell, &geo, partial.key) {
            if was_hot {
                let key = partial.key;
                state::with_scanner(|s| {
                    let cursor = s.cursors.entry(jar_id).or_default();
                    if cursor.hot.len() < HOT_QUEUE_CAP && cursor.hot_set.insert(key) {
                        cursor.hot.push_back(key);
                    }
                });
            }
            visited_jars = visited_jars.saturating_add(1);
            continue;
        }

        let t0 = Instant::now();
        let (reads, remaining) = scan_unit(
            &interior_world,
            &interior_world_name,
            jar_id,
            cell,
            &geo,
            min_y,
            max_y,
            &mut chunk_cache,
            &mut run.be_reads_left,
            partial,
        );
        if reads > 0 {
            let ns = u64::try_from(t0.elapsed().as_nanos()).unwrap_or(u64::MAX);
            run.reads_used = run.reads_used.saturating_add(reads);
            run.scanned_any = true;
            state::with_scanner(|s| s.read_cost.observe(reads, ns));
        }
        if let Some(partial) = remaining {
            state::with_scanner(|s| {
                s.cursors.entry(jar_id).or_default().partial = Some(partial);
            });
        }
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
        s.last_tick_reads = run.reads_used;
        // A tick that wanted to scan but could not afford a single unit counts as starved.
        s.starved_ticks = if run.denied && !run.scanned_any {
            s.starved_ticks.saturating_add(1)
        } else {
            0
        };
    });
}

/// Synchronous D5 final pass when a jar becomes unoccupied (or before composing an occupied jar):
/// scans all hot sections plus as many remaining sections as fit within 25 ms, then marks the
/// snapshot for immediate save and flushes it.
pub fn final_pass_for_jar(server: &Server, jar_id: JarId) {
    let started = Instant::now();
    run_final_pass(server, jar_id);
    // Designed budget exception: the interior chunks are released one tick after the last
    // occupant left (probed: loaded in the transition tick, gone in the next), so the pass
    // cannot be sliced over ticks. Account for it separately instead of as a tick overrun.
    let ns = u64::try_from(started.elapsed().as_nanos()).unwrap_or(u64::MAX);
    state::with_tick(|t| {
        t.exempt_ns = t.exempt_ns.saturating_add(ns);
        t.final_pass_count = t.final_pass_count.saturating_add(1);
        t.final_pass_ns = t.final_pass_ns.saturating_add(ns);
        t.final_pass_max_ns = t.final_pass_max_ns.max(ns);
    });
}

fn run_final_pass(server: &Server, jar_id: JarId) {
    let interior_world_name = world::world_name();
    let Some(interior_world) = crate::worlds::by_key(server, &interior_world_name) else {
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
    let loaded = world.is_chunk_loaded(cx, cz);
    cache.insert((cx, cz), loaded);
    loaded
}

fn section_overlapped_chunks_ready(
    world: &World,
    world_name: &str,
    cell: i32,
    geo: &CellGeo,
    sec_key: [i16; 3],
    chunk_cache: &mut HashMap<(i32, i32), bool>,
) -> bool {
    // A chunk that was never materialized (generated as void before the jar existed) must not be
    // read: its air would overwrite the composed snapshot.
    if !materialize::section_ready(cell, geo, sec_key) {
        return false;
    }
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

/// Reads rows `rows` of the section `sec_key` (row = `dy * 16 + dz`, 16 reads each) into `states`
/// and collects the block-entity positions. Returns the number of block reads.
fn read_rows(
    world: &World,
    geo: &CellGeo,
    sec_key: [i16; 3],
    (min_y, max_y): (i32, i32),
    rows: std::ops::Range<usize>,
    states: &mut [u16],
    be_positions: &mut Vec<[i32; 3]>,
) -> u32 {
    let base_lx = i32::from(sec_key[0]) << 4;
    let base_ly = i32::from(sec_key[1]) << 4;
    let base_lz = i32::from(sec_key[2]) << 4;
    let base_wx = geo.min[0].saturating_add(base_lx);
    let base_wy = geo.min[1].saturating_add(base_ly);
    let base_wz = geo.min[2].saturating_add(base_lz);
    let mut reads: u32 = 0;

    for row in rows {
        let dy = row / 16;
        let dz = row % 16;
        let wy = base_wy.saturating_add(dy as i32);
        if wy < min_y || wy > max_y {
            continue;
        }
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
    reads
}

/// Scans (the next rows of) one section. Returns the reads done and, when the section is not
/// finished, the partial state to resume next time. A section whose chunks are not ready is
/// dropped (0 reads, nothing to resume).
#[allow(clippy::too_many_arguments)]
fn scan_unit(
    world: &World,
    world_name: &str,
    jar_id: JarId,
    cell: i32,
    geo: &CellGeo,
    min_y: i32,
    max_y: i32,
    chunk_cache: &mut HashMap<(i32, i32), bool>,
    be_reads_left: &mut u32,
    mut partial: PartialSection,
) -> (u32, Option<PartialSection>) {
    if !section_overlapped_chunks_ready(world, world_name, cell, geo, partial.key, chunk_cache) {
        return (0, None);
    }
    let end = partial.next_row.saturating_add(ROWS_PER_UNIT).min(SECTION_ROWS);
    let reads = read_rows(
        world,
        geo,
        partial.key,
        (min_y, max_y),
        partial.next_row..end,
        &mut partial.states,
        &mut partial.be_positions,
    );
    partial.next_row = end;
    if end < SECTION_ROWS {
        // A section made only of rows above/below the world or outside the cell cost nothing:
        // report at least one read so the caller does not count it as skipped.
        return (reads.max(1), Some(partial));
    }
    let Ok(states) = <[u16; SECTION_VOLUME]>::try_from(partial.states) else {
        return (reads, None);
    };
    finish_section(world, jar_id, cell, geo, partial.key, &states, partial.be_positions, be_reads_left);
    (reads.max(1), None)
}

/// Scans one whole section at once (final pass, synchronous). Returns the block reads.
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
    if !section_overlapped_chunks_ready(world, world_name, cell, geo, sec_key, chunk_cache) {
        return 0;
    }
    let mut states = [AIR_STATE; SECTION_VOLUME];
    let mut be_positions: Vec<[i32; 3]> = Vec::new();
    let reads = read_rows(
        world,
        geo,
        sec_key,
        (min_y, max_y),
        0..SECTION_ROWS,
        &mut states,
        &mut be_positions,
    );
    finish_section(world, jar_id, cell, geo, sec_key, &states, be_positions, be_reads_left);
    reads
}

/// Stores a completely scanned section into the snapshot and reads the block-entity NBT of its
/// block entities (up to the remaining per-tick cap; the overflow is deferred to the cursor).
#[allow(clippy::too_many_arguments)]
fn finish_section(
    world: &World,
    jar_id: JarId,
    cell: i32,
    geo: &CellGeo,
    sec_key: [i16; 3],
    states: &[u16; SECTION_VOLUME],
    be_positions: Vec<[i32; 3]>,
    be_reads_left: &mut u32,
) {
    // Update snapshot section and prune stale block entities in this section.
    let changed = content::with_snapshot_mut(cell, geo.scale, |snap| {
        let blocks_changed = snap.replace_section(sec_key, states);
        let be_pruned =
            snap.prune_block_entities_in_section(sec_key, |p| be_positions.contains(&p));
        blocks_changed || be_pruned
    })
    .unwrap_or(false);

    if changed {
        state::with_scanner(|s| s.cursors.entry(jar_id).or_default().pass_changed = true);
        preview_hooks::section_changed(jar_id, sec_key);
    }

    // Read block entity NBT up to remaining per-tick cap; defer overflow to `cursor.pending_be`.
    let mut overflow_be = Vec::new();
    let mut content_changed = false;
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
        content_changed |= store_block_entity(cell, geo.scale, local_pos, world.get_block_entity_nbt(wp));
    }
    // Plan 18 3.6.1: new sign text, a banner pattern or a campfire item is a change of the
    // miniature even when no block state changed.
    if content_changed && !changed {
        state::with_scanner(|s| s.cursors.entry(jar_id).or_default().pass_changed = true);
        preview_hooks::section_changed(jar_id, sec_key);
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
        if let Some(nbt) = world.get_block_entity_nbt(wp)
            && store_block_entity(cell, geo.scale, local_pos, Some(nbt))
            && let Some(key) = hot_sections::section_of(local_pos)
        {
            state::with_scanner(|s| s.cursors.entry(jar_id).or_default().pass_changed = true);
            preview_hooks::section_changed(jar_id, key);
        }
    }
}

/// Stores the block entity NBT read at snapshot-local `local` (`None`: no block entity there).
/// Returns whether what a preview draws of it changed ([`wiaj_core::preview::content`]): a
/// cooking timer or a chest's items change the bytes, not the content.
fn store_block_entity(cell: i32, scale: i32, local: [i32; 3], nbt: Option<Vec<u8>>) -> bool {
    content::with_snapshot_mut(cell, scale, |snap| {
        let old = snap.block_entities.get(&local).map(Vec::as_slice);
        if old == nbt.as_deref() {
            return false;
        }
        let changed = wiaj_core::preview::content::content_changed(old, nbt.as_deref());
        match nbt {
            Some(nbt) => {
                snap.set_block_entity(local, nbt);
            }
            None => {
                snap.remove_block_entity(local);
            }
        }
        changed
    })
    .unwrap_or(false)
}
