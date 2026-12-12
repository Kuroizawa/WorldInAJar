//! Cell materialization: makes sure every chunk column of a jar cell holds the barrier shell and
//! the snapshot content in the **live** world, also when the chunk was generated (as void) before
//! the jar existed. The pure model, the bitmap codec and the write plan live in
//! `wiaj_core::materialize`; this module performs the host calls.
//!
//! # The problem (see the core module docs)
//!
//! A player inside one jar loads and generates every chunk within the view distance, which can
//! reach into a layout cell that is assigned to a jar only later. The chunk generator then never
//! runs for those chunks: no shell, no content — and the scanner used to read the empty chunks back
//! into the snapshot, silently erasing the composed interior.
//!
//! # How it works
//!
//! * **Record.** Per cell, a bitmap of materialized chunk columns (`cells/<cell>.wjm`, atomic
//!   writes, debounced). Cells with an index below `cells/tracked_from` were created before this
//!   fix ("legacy"): their chunks are *unknown* and are inspected once; newer cells are tracked
//!   from creation, so an unmarked chunk is known to be pre-generated.
//! * **Generator.** A chunk generated while the jar existed and its content was final is marked
//!   by the generator callback (queued under a brief lock, persisted by the tick loop). While a
//!   compose job targets the cell the content is not final, so the chunk stays unmarked and is
//!   completed by the tick loop afterwards.
//! * **Tick loop** (phase `materialize`, before the scanner). Chunks of cells near players that
//!   are loaded and not marked are written: the shell (always) and the snapshot content (only
//!   where the live block is air), then the block-entity NBT through the deferred queue, then the
//!   chunk is marked. At most once per chunk: a block that is absent later is a player's edit.
//! * **Scanner / deferred queue.** Neither reads nor applies anything in an unmaterialized chunk
//!   (see [`chunk_ready`], [`blocks_deferred`]).
//! * **Entry safety.** A player arriving next to unmaterialized loaded chunks is frozen with
//!   `set_movement_locked` while their 3x3 chunks are written with priority (a larger time slice),
//!   then released. See [`Guard`].
//!
//! # Plan 15 Stage B: migrating padding-era jars (inventory §2.3)
//!
//! * The map file is `cells/<cell>.wjm2` (magic `WJM2`, range = the shell chunk range). A bit means
//!   "this column holds the margin shell, no padding barrier and its content". The old
//!   `cells/<cell>.wjm` (`WJM1`) is only read, to classify columns, and deleted once the new map
//!   is complete.
//! * `cells/margin_from` splits the cells: those below it are padding-born and their unmarked
//!   columns get a job chosen by [`classify_column`]: **Migrate** (shell, then clear the padding
//!   barriers, never touch content: the live world is authoritative), **Full** (shell, clear,
//!   content from the stripped snapshot) or **Mark** (nothing to write). Margin-born cells use the
//!   plain job.
//! * Every write is idempotent (shell = set barrier, clear = barrier → air at padding positions
//!   only, content = only into air) and the bit is persisted only after the job finished, so a
//!   crash re-runs the job. Clears are written without neighbour updates.
//! * The scanner and the deferred queue wait for the bit, so an unmigrated column is never read
//!   back into a snapshot (it would bring the barriers back).
//!
//! # Locking
//!
//! The `materialize` lock is only ever taken on its own and never across a host call. The writes
//! made here (`set_block_state`) re-enter nothing of ours (no handler listens to plugin writes);
//! [`is_writing`] lets block handlers ignore them regardless.

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use pumpkin_plugin_api::java_packets::{CBlockUpdate, ClientboundPacket};
use pumpkin_plugin_api::world::{BlockFlags, BlockPos, World};
use pumpkin_plugin_api::{Block, Server};
use tracing::{debug, error, info, warn};
use wiaj_core::deferred::Action;
use wiaj_core::ids::{JarId, PlayerId};
use wiaj_core::interior_geo::CellGeo;
use wiaj_core::layout;
use wiaj_core::legacy_shell;
use wiaj_core::materialize::{
    self as mat, ChunkJob, ColumnJobKind, ColumnProbe, MaterialMap, Write, classify_column,
};
use wiaj_core::snapshot::AIR_STATE;

use crate::interior::{content, generator, world as interior_world};
use crate::tick::{self, Budget};
use crate::{deferred, state, storage};

/// File holding the first cell index that is tracked from creation.
pub const TRACKED_FROM_FILE: &str = "cells/tracked_from";
/// File holding the first cell index created with the margin shell (plan 15, Stage B). Cells
/// below it are "padding-born": their live chunks may still hold the old padding barrier layers
/// inside the room (local `0` / `S-1`), which the migrate jobs clear. Written atomically at the
/// first start of the margin version, before anything can allocate a cell.
pub const MARGIN_FROM_FILE: &str = "cells/margin_from";
/// Discovery cadence (ticks); aligned with the session sync so the player list is shared.
const DISCOVERY_INTERVAL_TICKS: u64 = 5;
/// Chunk probes (`get_chunk`) per discovery pass.
const MAX_PROBES_PER_PASS: usize = 48;
/// Time slice of bulk materialization (capped by what is left of the shared tick budget).
const BULK_SLICE: Duration = Duration::from_micros(1_000);
/// Time slice while a player is frozen waiting for their arrival chunks (a designed exception,
/// accounted like the scanner's final pass: it is not counted as a tick overrun).
const PRIORITY_SLICE: Duration = Duration::from_micros(6_000);
/// Writes between two clock reads.
const WRITES_PER_CLOCK_CHECK: u32 = 16;
/// Writes between two "is the chunk still loaded" probes.
const WRITES_PER_LOAD_CHECK: u64 = 256;
/// Ticks after an arrival during which the player's world change may still be in flight.
const GUARD_ARRIVAL_WAIT_TICKS: u64 = 100;
/// Hard cap on how long a player stays frozen (they are released with a warning).
const GUARD_MAX_LOCK_TICKS: u64 = 400;
/// Ticks without a needed chunk after which a guard ends.
const GUARD_CALM_TICKS: u8 = 3;
/// Ticks a frozen player waits after the last write before the blocks around them are sent again
/// (their chunk packets are on the way meanwhile).
const HEAL_SETTLE_TICKS: u64 = 10;
/// Ticks between the end of the re-send and the release.
const HEAL_RELEASE_TICKS: u64 = 3;
/// Time slice of the re-send per tick (accounted like the priority slice).
const HEAL_SLICE: Duration = Duration::from_micros(2_000);
/// Block update packets of the re-send per tick.
const HEAL_PACKETS_PER_TICK: u32 = 768;
/// Horizontal distance from the announced destination within which the player counts as arrived.
const HEAL_ARRIVAL_RADIUS: f64 = 24.0;
/// A dirty map is written this many ticks after it first changed.
const MAP_SAVE_DEBOUNCE_TICKS: u64 = 20;
/// Cache time of the server view distance.
const VIEW_DISTANCE_CACHE_TICKS: u64 = 200;
/// Positions of the "fully shelled" inspection of a legacy chunk (requirement 5).
const INSPECT_SAMPLE: usize = 64;
/// Interior world height above `min_y` (as the scanner).
const WORLD_HEIGHT: i32 = 384;

/// Set while the tick loop writes blocks of a chunk (see [`is_writing`]).
static WRITING: AtomicBool = AtomicBool::new(false);

/// Whether the plugin itself is writing materialization blocks right now: block handlers must
/// ignore such writes (like the selftest scratch barrel).
#[must_use]
pub fn is_writing() -> bool {
    WRITING.load(Ordering::Relaxed)
}

fn map_file(cell: i32) -> String {
    format!("{}/{cell}.wjm2", storage::CELLS_DIR)
}

/// The padding-era map (`WJM1`): read once to classify columns, never written again.
fn legacy_map_file(cell: i32) -> String {
    format!("{}/{cell}.wjm", storage::CELLS_DIR)
}

// ---------------------------------------------------------------------------------------------
// State
// ---------------------------------------------------------------------------------------------

/// The materialization bitmap of one cell plus the chunk columns that still have to be done.
#[derive(Debug)]
pub struct MapEntry {
    map: MaterialMap,
    /// Touching chunk columns that are not materialized yet (shrinks as chunks are marked).
    todo: Vec<(i32, i32)>,
    /// Tick when the map first changed since the last write.
    dirty_since: Option<u64>,
    /// The padding-era `WJM1` map of a padding-born cell (read-only): a set bit says the column
    /// was materialized with the padding shell. `None` when there is no (usable) old map.
    legacy: Option<MaterialMap>,
    /// The old `.wjm` file still exists and is deleted once this map is complete and saved.
    legacy_file: bool,
}

/// A chunk column being written (kept across ticks while the time slice is used up).
#[derive(Debug)]
pub struct ActiveJob {
    cell: i32,
    jar: JarId,
    geo: CellGeo,
    cx: i32,
    cz: i32,
    job: ChunkJob,
    legacy: bool,
    writes: u64,
    content_writes: u64,
    /// Padding barriers set to air by this job.
    cleared: u64,
    ns: u64,
    min_y: i32,
    max_y: i32,
    /// Shell blocks were written through the chunk handle and are not verified yet.
    fast_shell: bool,
    /// Use `world.set_block_state` for the shell (the fast path failed its verification).
    slow: bool,
}

/// A player waiting for their arrival chunks (frozen while any of them is unmaterialized).
#[derive(Debug)]
pub struct Guard {
    since: u64,
    locked_since: Option<u64>,
    calm: u8,
    /// Where the plugin sent the player (the arrival is waited for before anything is healed).
    target: Option<[f64; 3]>,
    /// Freeze and re-send the blocks even when nothing around is unmaterialized (a structural
    /// change moved the player, or they were pulled out of the void).
    force: bool,
    /// The running re-send of the blocks around the player.
    heal: Option<Heal>,
    healed: bool,
}

/// Re-send of the cell blocks around a frozen player (see [`heal_step`]).
#[derive(Debug)]
struct Heal {
    /// Not before this tick.
    at: u64,
    /// `[x0, y0, z0, x1, y1, z1]` (inclusive) boxes still to read.
    boxes: Vec<[i32; 6]>,
    idx: usize,
    cur: [i32; 3],
    started: bool,
    sent: u32,
    done_at: Option<u64>,
}

/// `(player, since, locked, force, target)` of one guard.
type GuardRow = (PlayerId, u64, bool, bool, Option<[f64; 3]>);

enum HealState {
    /// Keep the player frozen.
    Busy,
    /// Nothing (more) to do: the normal release rule applies.
    Done,
}

/// Counters for the selftest and the report.
#[derive(Debug, Default, Clone, Copy)]
pub struct Stats {
    /// Chunks written by the tick loop.
    pub chunks: u64,
    /// Legacy chunks found fully shelled (marked without writing).
    pub inspected_ok: u64,
    /// Chunks marked by the generator callback.
    pub generator_marks: u64,
    /// Block writes (`set_block_state`) performed.
    pub writes: u64,
    /// Nanoseconds spent in those writes (including the live reads).
    pub write_ns: u64,
    /// Slowest chunk in nanoseconds.
    pub max_chunk_ns: u64,
    /// Players frozen so far.
    pub locks: u64,
    /// Padding-born columns migrated in place (shell, clear; the live world kept).
    pub migrated: u64,
    /// Padding-born columns that needed no write (already margin form), only marked.
    pub marked_only: u64,
    /// Padding barriers cleared to air.
    pub cleared: u64,
}

/// All mutable materialization state (one lock, never held across a host call).
#[derive(Debug)]
pub struct MaterializeState {
    /// Cells with an index `>= tracked_from` are tracked from creation; older ones are legacy.
    tracked_from: i32,
    /// Cells with an index `>= margin_from` were created with the margin shell and never hold
    /// padding barriers; older ones are padding-born (plan 15 Stage B).
    margin_from: i32,
    maps: HashMap<i32, MapEntry>,
    /// `(cell, cx, cz)` marked by the generator callback, drained by the tick loop.
    marks: Vec<(i32, i32, i32)>,
    /// Cells whose compose job is running: their content is not final yet.
    compose_pending: HashSet<i32>,
    pending: VecDeque<(i32, i32, i32)>,
    pending_set: HashSet<(i32, i32, i32)>,
    active: Option<ActiveJob>,
    guards: HashMap<PlayerId, Guard>,
    view_distance: Option<(u64, i32)>,
    stats: Stats,
}

impl Default for MaterializeState {
    fn default() -> Self {
        Self {
            // Until `init` ran every cell is legacy (nothing is trusted) and padding-born (the
            // migration is idempotent, so the safe side is to clean).
            tracked_from: i32::MAX,
            margin_from: i32::MAX,
            maps: HashMap::new(),
            marks: Vec::new(),
            compose_pending: HashSet::new(),
            pending: VecDeque::new(),
            pending_set: HashSet::new(),
            active: None,
            guards: HashMap::new(),
            view_distance: None,
            stats: Stats::default(),
        }
    }
}

// ---------------------------------------------------------------------------------------------
// Start-up
// ---------------------------------------------------------------------------------------------

/// Reads the cell-index marker `file`, or creates it with `next_cell` when it does not exist (the
/// first start of the version that introduced it). `None` when it is unreadable.
fn load_or_create_marker(file: &str, next_cell: i32) -> Option<i32> {
    match storage::read_text(file) {
        Ok(Some(text)) => match text.trim().parse::<i32>() {
            Ok(v) => Some(v),
            Err(_) => {
                error!("{file} is not a number ('{}'); treating every cell as older", text.trim());
                None
            }
        },
        Ok(None) => {
            if let Err(err) = storage::write_atomic(file, &next_cell.to_string()) {
                warn!("could not write {file}: {err}; cells created this run are treated as older after a restart");
            }
            Some(next_cell)
        }
        Err(err) => {
            error!("could not read {file}: {err}; treating every cell as older");
            None
        }
    }
}

/// Loads (or creates) `cells/tracked_from` (the first cell index created after the materialization
/// fix) and `cells/margin_from` (the first cell index created with the margin shell).
///
/// A world without a file has only older cells (`next_cell` jars were allocated so far); a new
/// world starts at `0`. Both files are written here, before anything can allocate a cell.
/// Skipped while the repository is poisoned.
pub fn init() {
    let (poisoned, next_cell) =
        state::with_repo(|r| (r.is_poisoned(), r.next_cell())).unwrap_or((true, 0));
    if poisoned {
        warn!("jar repository unavailable: every cell is treated as unverified (legacy, padding-born) this run");
        return;
    }
    let margin_from = load_or_create_marker(MARGIN_FROM_FILE, next_cell);
    if let Some(v) = margin_from {
        state::with_materialize(|m| m.margin_from = v);
        info!("margin shell: cells >= {v} were created with it, {v} older cell(s) are migrated when a player comes near");
    }
    let Some(from) = load_or_create_marker(TRACKED_FROM_FILE, next_cell) else {
        return;
    };
    state::with_materialize(|m| m.tracked_from = from);
    info!("cell materialization: cells >= {from} are tracked from creation, {from} older cell(s) are inspected once");
}

/// Logs the start-up warning when the server view distance can reach a neighbouring cell
/// (requirement 6).
pub fn warn_view_reach(server: &Server) {
    let cfg = state::config();
    let layout = interior_world::active_layout();
    let vd = i32::from(server.get_view_distance());
    if let Some(why) = mat::view_reach_warning(
        vd,
        layout.stride,
        layout.gap,
        cfg.jar.scale,
        cfg.jar.max_combined_size,
    ) {
        warn!("{why}");
    }
}

// ---------------------------------------------------------------------------------------------
// Hooks used by the generator, compose and the cell lifecycle
// ---------------------------------------------------------------------------------------------

/// The generator wrote chunk `(cx, cz)` of `cell` (shell and content from the snapshot).
///
/// Queues the mark when the cell is tracked and its content is final; holds only the
/// `materialize` lock, briefly, and does no I/O (it runs inside chunk generation).
pub fn on_generated(cell: i32, geo: &CellGeo, cx: i32, cz: i32) {
    if !mat::chunk_touches(geo, cx, cz) {
        return;
    }
    state::with_materialize(|m| {
        if cell >= m.tracked_from && !m.compose_pending.contains(&cell) && m.marks.len() < 8192 {
            m.marks.push((cell, cx, cz));
        }
    });
}

/// A compose job for `cell` started: chunks generated until it finishes lack the final content.
pub fn compose_started(cell: i32) {
    state::with_materialize(|m| {
        m.compose_pending.insert(cell);
    });
}

/// The compose job for `cell` finished (its snapshot is final now).
pub fn compose_finished(cell: i32) {
    state::with_materialize(|m| {
        m.compose_pending.remove(&cell);
    });
}

/// Forgets `cell` (the jar was destroyed or the cell abandoned): drops the map and its file.
pub fn forget_cell(cell: i32) {
    state::with_materialize(|m| {
        m.maps.remove(&cell);
        m.compose_pending.remove(&cell);
        m.marks.retain(|&(c, _, _)| c != cell);
        m.pending.retain(|&(c, _, _)| c != cell);
        m.pending_set.retain(|&(c, _, _)| c != cell);
        if m.active.as_ref().is_some_and(|a| a.cell == cell) {
            m.active = None;
        }
    });
    if let Err(err) = storage::remove_file(&map_file(cell)) {
        warn!("Failed to delete materialization map of cell {cell}: {err}");
    }
    if let Err(err) = storage::remove_file(&legacy_map_file(cell)) {
        warn!("Failed to delete the padding-era materialization map of cell {cell}: {err}");
    }
}

/// Whether the plugin has to treat `cell` as created before the fix.
#[must_use]
pub fn is_legacy(cell: i32) -> bool {
    state::with_materialize(|m| cell < m.tracked_from).unwrap_or(true)
}

/// Whether `cell` was created with the padding shell (an index below `cells/margin_from`): its
/// live chunks may still hold padding barriers that the migration clears.
#[must_use]
pub fn is_padding_born(cell: i32) -> bool {
    state::with_materialize(|m| cell < m.margin_from).unwrap_or(true)
}

// ---------------------------------------------------------------------------------------------
// Queries for the scanner and the deferred queue
// ---------------------------------------------------------------------------------------------

/// Whether the scanner may read chunk `(cx, cz)` of `cell`: it is materialized, or it holds no
/// block of the jar (an L-shaped assembly's bounding range).
#[must_use]
pub fn chunk_ready(cell: i32, geo: &CellGeo, cx: i32, cz: i32) -> bool {
    // Marks the generator queued in this very tick count (a final pass can run before the phase).
    if state::with_materialize(|m| !m.marks.is_empty()).unwrap_or(false) {
        drain_marks();
    }
    ensure_map(cell, geo);
    let known = state::with_materialize(|m| {
        m.maps
            .get(&cell)
            .map(|e| e.map.is_done(cx, cz) || !e.map.in_range(cx, cz))
    })
    .flatten();
    match known {
        Some(true) => true,
        Some(false) => !mat::chunk_touches(geo, cx, cz),
        None => false,
    }
}

/// Whether every chunk column a snapshot section of `geo` overlaps is ready (pure, no host call).
#[must_use]
pub fn section_ready(cell: i32, geo: &CellGeo, sec_key: [i16; 3]) -> bool {
    let wx0 = geo.min[0].saturating_add(i32::from(sec_key[0]) << 4);
    let wz0 = geo.min[2].saturating_add(i32::from(sec_key[2]) << 4);
    for cx in (wx0 >> 4)..=(wx0.saturating_add(15) >> 4) {
        for cz in (wz0 >> 4)..=(wz0.saturating_add(15) >> 4) {
            if !chunk_ready(cell, geo, cx, cz) {
                return false;
            }
        }
    }
    true
}

/// Whether deferred actions of chunk `(cx, cz)` of `world_name` must wait: it lies in a jar cell
/// and is not materialized (a block-entity NBT would hit air). One `HashMap` probe per overlapping
/// cell, no host call.
#[must_use]
pub fn blocks_deferred(world_name: &str, cx: i32, cz: i32) -> bool {
    if world_name != interior_world::world_name() {
        return false;
    }
    let pitch = interior_world::active_layout().pitch();
    for cell in cells_of_chunk(cx, cz, pitch) {
        let Some((_, geo)) = geo_for_cell(cell) else {
            continue;
        };
        if mat::chunk_touches(&geo, cx, cz) && !chunk_ready(cell, &geo, cx, cz) {
            return true;
        }
    }
    false
}

/// Whether every chunk of `jar`'s cell that holds blocks of it is materialized (selftest).
#[must_use]
pub fn cell_fully_materialized(cell: i32, geo: &CellGeo) -> bool {
    ensure_map(cell, geo);
    state::with_materialize(|m| m.maps.get(&cell).is_some_and(|e| e.todo.is_empty())).unwrap_or(false)
}

/// Counters since the plugin started (selftest / diagnostics).
#[must_use]
pub fn stats() -> Stats {
    state::with_materialize(|m| m.stats).unwrap_or_default()
}

/// Whether nothing is queued, active or guarded (the idle cost check).
#[must_use]
pub fn is_idle() -> bool {
    state::with_materialize(|m| {
        m.active.is_none() && m.pending.is_empty() && m.guards.is_empty() && m.marks.is_empty()
    })
    .unwrap_or(true)
}

// ---------------------------------------------------------------------------------------------
// Maps
// ---------------------------------------------------------------------------------------------

fn cells_of_chunk(cx: i32, cz: i32, pitch: i32) -> Vec<i32> {
    layout::cells_for_chunk(cx, cz, pitch)
}

fn geo_for_cell(cell: i32) -> Option<(JarId, CellGeo)> {
    let l = interior_world::active_layout();
    state::with_repo(|repo| {
        repo.by_cell(cell).map(|rec| {
            (
                rec.id(),
                CellGeo::from_record_with_layout(rec, l.stride, l.gap, l.base_y),
            )
        })
    })
    .flatten()
}

/// Loads (file) or creates (empty) the map of `cell` if it is not in memory yet.
///
/// The map is the `WJM2` file over the shell chunk range. For a padding-born cell the old `WJM1`
/// file is read too (never written): its bits tell which columns carry the padding shell.
fn ensure_map(cell: i32, geo: &CellGeo) {
    if state::with_materialize(|m| m.maps.contains_key(&cell)).unwrap_or(true) {
        return;
    }
    let rel = map_file(cell);
    let loaded = match storage::read_bytes(&rel) {
        Ok(Some(bytes)) => match MaterialMap::decode(&bytes) {
            Ok(map) if map.fits(geo) => Some(map),
            Ok(_) => {
                warn!("{rel} was written for another chunk range; ignoring it");
                None
            }
            Err(err) => {
                let moved = storage::quarantine(&rel).unwrap_or_else(|_| format!("{rel} (quarantine failed)"));
                storage::report_problem(&format!("{rel} is corrupt and was moved to {moved}; the cell is treated as unmaterialized ({err})"));
                None
            }
        },
        Ok(None) => None,
        Err(err) => {
            storage::report_problem(&format!("failed to read {rel}: {err}; the cell is treated as unmaterialized"));
            None
        }
    };
    let map = loaded.unwrap_or_else(|| MaterialMap::for_geo(geo));
    let (legacy, legacy_file) = if is_padding_born(cell) {
        load_legacy_map(cell, geo)
    } else {
        (None, false)
    };
    let todo: Vec<(i32, i32)> = mat::touching_chunks(geo)
        .into_iter()
        .filter(|&(cx, cz)| !map.is_done(cx, cz))
        .collect();
    state::with_materialize(|m| {
        m.maps.entry(cell).or_insert(MapEntry {
            map,
            todo,
            dirty_since: None,
            legacy,
            legacy_file,
        });
    });
}

/// Reads the padding-era `cells/<cell>.wjm` of a padding-born cell: `(map if usable, file exists)`.
/// A corrupt file is moved aside (the columns are then classified by sampling the live blocks).
fn load_legacy_map(cell: i32, geo: &CellGeo) -> (Option<MaterialMap>, bool) {
    let rel = legacy_map_file(cell);
    match storage::read_bytes(&rel) {
        Ok(Some(bytes)) => match MaterialMap::decode_v1(&bytes) {
            Ok(map) if map.fits_legacy(geo) => (Some(map), true),
            Ok(_) => {
                warn!("{rel} was written for another chunk range; ignoring it");
                (None, true)
            }
            Err(err) => {
                let moved = storage::quarantine(&rel).unwrap_or_else(|_| format!("{rel} (quarantine failed)"));
                warn!("{rel} is corrupt and was moved to {moved} ({err}); its columns are classified from the live blocks");
                (None, false)
            }
        },
        Ok(None) => (None, false),
        Err(err) => {
            warn!("failed to read {rel}: {err}; its columns are classified from the live blocks");
            (None, true)
        }
    }
}

/// Deletes the padding-era `.wjm` of every cell whose `WJM2` map is complete and saved.
fn drop_finished_legacy_files() {
    let done: Vec<i32> = state::with_materialize(|m| {
        m.maps
            .iter()
            .filter(|(_, e)| e.legacy_file && e.todo.is_empty() && !e.map.is_dirty())
            .map(|(&cell, _)| cell)
            .collect()
    })
    .unwrap_or_default();
    for cell in done {
        let removed = storage::remove_file(&legacy_map_file(cell));
        // Whatever the outcome the file is not tried again this run (no warning every tick).
        state::with_materialize(|m| {
            if let Some(e) = m.maps.get_mut(&cell) {
                e.legacy_file = false;
                e.legacy = None;
            }
        });
        match removed {
            Ok(()) => {
                debug!("cell {cell}: every column is migrated; the padding-era map file was deleted");
            }
            Err(err) => warn!("could not delete {}: {err}", legacy_map_file(cell)),
        }
    }
}

fn mark_done(cell: i32, cx: i32, cz: i32) {
    let now = state::current_tick();
    state::with_materialize(|m| {
        if let Some(e) = m.maps.get_mut(&cell)
            && e.map.mark(cx, cz)
        {
            e.todo.retain(|&c| c != (cx, cz));
            e.dirty_since.get_or_insert(now);
        }
    });
}

/// Drains the generator's marks into the maps.
fn drain_marks() {
    let marks = state::with_materialize(|m| std::mem::take(&mut m.marks)).unwrap_or_default();
    if marks.is_empty() {
        return;
    }
    let mut by_cell: HashMap<i32, Vec<(i32, i32)>> = HashMap::new();
    for (cell, cx, cz) in marks {
        by_cell.entry(cell).or_default().push((cx, cz));
    }
    for (cell, chunks) in by_cell {
        let Some((_, geo)) = geo_for_cell(cell) else {
            continue;
        };
        ensure_map(cell, &geo);
        let mut marked = 0u64;
        for (cx, cz) in chunks {
            let was_done = state::with_materialize(|m| {
                m.maps.get(&cell).is_some_and(|e| e.map.is_done(cx, cz))
            })
            .unwrap_or(true);
            if !was_done {
                mark_done(cell, cx, cz);
                marked += 1;
            }
        }
        state::with_materialize(|m| m.stats.generator_marks += marked);
    }
}

/// Writes dirty maps (at most two per tick unless `force`).
pub fn flush(force: bool) {
    let now = state::current_tick();
    let due: Vec<(i32, Vec<u8>)> = state::with_materialize(|m| {
        let mut out = Vec::new();
        for (&cell, e) in &mut m.maps {
            let ready = e
                .dirty_since
                .is_some_and(|since| force || now.saturating_sub(since) >= MAP_SAVE_DEBOUNCE_TICKS);
            if ready && e.map.is_dirty() {
                out.push((cell, e.map.encode()));
                if !force && out.len() >= 2 {
                    break;
                }
            }
        }
        out
    })
    .unwrap_or_default();
    for (cell, bytes) in due {
        // A debounced save does not fsync on the game thread (plan 14 E2: the fsync of this map was
        // the 10-16 ms outlier of the materialization phase). The write is still atomic; a power
        // loss right after it only forgets which chunks were done, and they are redone (idempotent).
        // A forced flush (shutdown, reload, structural change) is durable.
        let written = if force {
            storage::write_atomic_bytes(&map_file(cell), &bytes)
        } else {
            storage::write_atomic_bytes_unsynced(&map_file(cell), &bytes)
        };
        match written {
            Ok(()) => {
                state::with_materialize(|m| {
                    if let Some(e) = m.maps.get_mut(&cell) {
                        // A mark that arrived while writing keeps the map dirty.
                        if e.map.encode() == bytes {
                            e.map.clear_dirty();
                            e.dirty_since = None;
                        } else {
                            e.dirty_since = Some(now);
                        }
                    }
                });
            }
            Err(err) => error!("failed to save {}: {err}", map_file(cell)),
        }
    }
    drop_finished_legacy_files();
}

// ---------------------------------------------------------------------------------------------
// Arrival guard
// ---------------------------------------------------------------------------------------------

/// A player was sent into the interior world: freeze them for the first ticks if chunks around
/// the arrival point are unmaterialized (see [`tick`]).
pub fn note_arrival(player: PlayerId, target: [f64; 3]) {
    arm_guard(player, target, false);
}

/// Like [`note_arrival`], for a move that must be safe whatever the client has loaded: the
/// player is frozen at once, the cell blocks around the destination are sent to them again and
/// only then are they released. Used for the occupants of a jar that grew or shrank (their new
/// cell was written while its chunks were on the way to the client, so the client can hold the
/// chunks as they were before the writes) and for a player pulled back out of the void.
pub fn note_forced_arrival(player: PlayerId, target: [f64; 3]) {
    arm_guard(player, target, true);
}

fn arm_guard(player: PlayerId, target: [f64; 3], force: bool) {
    let now = state::current_tick();
    state::with_materialize(|m| {
        let guard = m.guards.entry(player).or_insert(Guard {
            since: now,
            locked_since: None,
            calm: 0,
            target: None,
            force: false,
            heal: None,
            healed: false,
        });
        guard.since = now;
        guard.calm = 0;
        guard.target = Some(target);
        guard.force = guard.force || force;
        guard.heal = None;
        guard.healed = false;
    });
}

/// Releases every frozen player (plugin unload).
pub fn release_all(server: &Server) {
    let locked: Vec<PlayerId> = state::with_materialize(|m| {
        let ids: Vec<PlayerId> = m
            .guards
            .iter()
            .filter(|(_, g)| g.locked_since.is_some())
            .map(|(&id, _)| id)
            .collect();
        m.guards.clear();
        ids
    })
    .unwrap_or_default();
    for id in locked {
        if let Some(p) = server.get_player_by_uuid(state::uuid_from_player_id(id)) {
            p.set_movement_locked(false);
        }
    }
}

struct Need {
    cell: i32,
    cx: i32,
    cz: i32,
}

/// The unmaterialized chunks within one chunk of `(pcx, pcz)`: `(loaded ones, any not loaded)`.
fn arrival_needs(world: &World, pcx: i32, pcz: i32, pitch: i32) -> (Vec<Need>, bool) {
    let mut needs: Vec<Need> = Vec::new();
    let mut waiting = false;
    // Own chunk first, then the ring.
    let mut order: Vec<(i32, i32)> = vec![(0, 0)];
    for dz in -1..=1 {
        for dx in -1..=1 {
            if (dx, dz) != (0, 0) {
                order.push((dx, dz));
            }
        }
    }
    for (dx, dz) in order {
        let (cx, cz) = (pcx.saturating_add(dx), pcz.saturating_add(dz));
        for cell in cells_of_chunk(cx, cz, pitch) {
            let Some((_, geo)) = geo_for_cell(cell) else {
                continue;
            };
            if !mat::chunk_touches(&geo, cx, cz) {
                continue;
            }
            ensure_map(cell, &geo);
            let todo = state::with_materialize(|m| {
                m.maps.get(&cell).is_some_and(|e| e.todo.contains(&(cx, cz)))
            })
            .unwrap_or(false);
            if !todo {
                continue;
            }
            if world.get_chunk(cx, cz).is_some() {
                needs.push(Need { cell, cx, cz });
            } else {
                waiting = true;
            }
        }
    }
    (needs, waiting)
}

fn push_priority(needs: &[Need]) {
    state::with_materialize(|m| {
        // The first need is the most urgent: insert in reverse at the front.
        for n in needs.iter().rev() {
            let key = (n.cell, n.cx, n.cz);
            if m.pending_set.insert(key) {
                m.pending.push_front(key);
            } else if let Some(i) = m.pending.iter().position(|&k| k == key) {
                // Already queued as bulk: move it to the front.
                m.pending.remove(i);
                m.pending.push_front(key);
            }
        }
    });
}

async fn tick_guards(server: &Server, world: &World, pitch: i32, now: u64) {
    let ids: Vec<GuardRow> = state::with_materialize(|m| {
        m.guards
            .iter()
            .map(|(&id, g)| (id, g.since, g.locked_since.is_some(), g.force, g.target))
            .collect()
    })
    .unwrap_or_default();
    if ids.is_empty() {
        return;
    }
    let interior_name = interior_world::world_name();
    for (id, since, was_locked, force, target) in ids {
        let Some(player) = server.get_player_by_uuid(state::uuid_from_player_id(id)) else {
            state::with_materialize(|m| m.guards.remove(&id));
            continue;
        };
        let in_interior = crate::worlds::key_of(&player.get_world()) == interior_name;
        if !in_interior {
            // A frozen player who left the interior world (exit, death...) is released at once; a
            // player whose world change is still in flight is waited for.
            if was_locked {
                player.set_movement_locked(false);
                state::with_materialize(|m| m.guards.remove(&id));
            } else if now.saturating_sub(since) > GUARD_ARRIVAL_WAIT_TICKS {
                state::with_materialize(|m| m.guards.remove(&id));
            }
            continue;
        }
        let pos = player.get_position();
        let (Some(bx), Some(bz)) = (floor_i32(pos.0), floor_i32(pos.2)) else {
            continue;
        };
        // A forced guard freezes at once: the player may be falling on their own screen already.
        let mut was_locked = was_locked;
        if force && !was_locked {
            player.set_movement_locked(true);
            state::with_materialize(|m| {
                if let Some(g) = m.guards.get_mut(&id) {
                    g.locked_since = Some(now);
                }
                m.stats.locks += 1;
            });
            was_locked = true;
            debug!("player {id} frozen until the blocks around the destination were sent again");
        }
        // The teleport may not have been carried out yet: nothing is measured at the old place.
        let arrived = target.is_none_or(|t| {
            let (dx, dz) = (pos.0 - t[0], pos.2 - t[2]);
            dx * dx + dz * dz <= HEAL_ARRIVAL_RADIUS * HEAL_ARRIVAL_RADIUS
        });
        if !arrived && now.saturating_sub(since) <= GUARD_ARRIVAL_WAIT_TICKS {
            continue;
        }
        let (needs, waiting) = arrival_needs(world, bx >> 4, bz >> 4, pitch);
        if !needs.is_empty() {
            // Chunks are being written again: a re-send that was planned starts over afterwards.
            state::with_materialize(|m| {
                if let Some(g) = m.guards.get_mut(&id) {
                    g.heal = None;
                    g.healed = false;
                }
            });
            if !was_locked {
                player.set_movement_locked(true);
                state::with_materialize(|m| {
                    if let Some(g) = m.guards.get_mut(&id) {
                        g.locked_since = Some(now);
                    }
                    m.stats.locks += 1;
                });
                debug!(
                    "player {id} frozen at chunk ({}, {}): {} unmaterialized loaded chunk(s) around the arrival point",
                    bx >> 4,
                    bz >> 4,
                    needs.len()
                );
            }
            state::with_materialize(|m| {
                if let Some(g) = m.guards.get_mut(&id) {
                    g.calm = 0;
                }
            });
            push_priority(&needs);
            // A stuck materialization must not freeze anyone for good.
            let locked_for = state::with_materialize(|m| {
                m.guards
                    .get(&id)
                    .and_then(|g| g.locked_since)
                    .map(|t| now.saturating_sub(t))
            })
            .flatten()
            .unwrap_or(0);
            if locked_for > GUARD_MAX_LOCK_TICKS {
                warn!("player {id} was frozen for {locked_for} ticks waiting for chunk materialization; releasing them");
                player.set_movement_locked(false);
                state::with_materialize(|m| m.guards.remove(&id));
            }
            continue;
        }
        // Nothing to write around the player (right now). A player who was frozen gets the cell
        // blocks around them once more before the release: the writes above were broadcast while
        // the chunk packets were still on their way, and a client drops block updates of chunks
        // it does not have yet (it would then stand in the chunk as it was before the writes).
        if was_locked {
            let locked_for = state::with_materialize(|m| {
                m.guards.get(&id).and_then(|g| g.locked_since).map(|t| now.saturating_sub(t))
            })
            .flatten()
            .unwrap_or(0);
            if locked_for > GUARD_MAX_LOCK_TICKS {
                warn!("player {id} was frozen for {locked_for} ticks; releasing them");
                player.set_movement_locked(false);
                state::with_materialize(|m| m.guards.remove(&id));
                continue;
            }
            if waiting {
                continue; // chunks next to the player are still loading
            }
            if matches!(heal_step(world, &player, id, (bx >> 4, bz >> 4), pitch, now).await, HealState::Busy) {
                continue;
            }
        }
        let calm = state::with_materialize(|m| {
            m.guards.get_mut(&id).map(|g| {
                g.calm = g.calm.saturating_add(1);
                g.calm
            })
        })
        .flatten()
        .unwrap_or(GUARD_CALM_TICKS);
        let settled = !waiting && calm >= GUARD_CALM_TICKS;
        // A frozen player is only released by the rule above or by the lock cap.
        let gave_up = !was_locked && now.saturating_sub(since) > GUARD_ARRIVAL_WAIT_TICKS;
        if settled || gave_up {
            if was_locked {
                player.set_movement_locked(false);
                debug!("player {id} released: the chunks around them are materialized");
            }
            state::with_materialize(|m| m.guards.remove(&id));
        }
    }
}

/// The room and margin-shell blocks of every chunk within one chunk of `(pcx, pcz)`, as
/// inclusive boxes. Including the shell slabs ensures a frozen player receives the floor barrier
/// at local `y = -1` (outside the cell box) before being unfrozen.
fn heal_boxes(pcx: i32, pcz: i32, pitch: i32, min_y: i32, max_y: i32) -> Vec<[i32; 6]> {
    let mut boxes: Vec<[i32; 6]> = Vec::new();
    for dz in -1..=1 {
        for dx in -1..=1 {
            let (cx, cz) = (pcx.saturating_add(dx), pcz.saturating_add(dz));
            let (x0, z0) = (cx.saturating_mul(16), cz.saturating_mul(16));
            let (x1, z1) = (x0.saturating_add(15), z0.saturating_add(15));
            for cell in cells_of_chunk(cx, cz, pitch) {
                let Some((_, geo)) = geo_for_cell(cell) else {
                    continue;
                };
                let s = geo.scale;
                if s <= 0 {
                    continue;
                }
                for c in geo.assembly.cells() {
                    let bx0 = geo.min[0].saturating_add(c.x.saturating_mul(s));
                    let by0 = geo.min[1].saturating_add(c.y.saturating_mul(s)).max(min_y);
                    let bz0 = geo.min[2].saturating_add(c.z.saturating_mul(s));
                    let (bx1, by1, bz1) = (
                        bx0.saturating_add(s - 1),
                        geo.min[1]
                            .saturating_add(c.y.saturating_mul(s))
                            .saturating_add(s - 1)
                            .min(max_y),
                        bz0.saturating_add(s - 1),
                    );
                    let (ax0, ax1) = (bx0.max(x0), bx1.min(x1));
                    let (az0, az1) = (bz0.max(z0), bz1.min(z1));
                    if ax0 <= ax1 && by0 <= by1 && az0 <= az1 {
                        boxes.push([ax0, by0, az0, ax1, by1, az1]);
                    }
                }
                for fill in wiaj_core::shell::shell_fills(&geo, cx, cz, min_y, max_y) {
                    boxes.push([
                        fill.min[0],
                        fill.min[1],
                        fill.min[2],
                        fill.max[0],
                        fill.max[1],
                        fill.max[2],
                    ]);
                }
            }
        }
    }
    boxes
}

/// One tick of the re-send for the frozen player `id` standing in chunk `pchunk`: after
/// [`HEAL_SETTLE_TICKS`] every non-air cell and shell block of the 3x3 chunks is sent to that
/// player as a block update (budgeted by time and packets), then [`HEAL_RELEASE_TICKS`] pass.
async fn heal_step(
    world: &World,
    player: &pumpkin_plugin_api::player::Player,
    id: PlayerId,
    pchunk: (i32, i32),
    pitch: i32,
    now: u64,
) -> HealState {
    let taken = state::with_materialize(|m| {
        let g = m.guards.get_mut(&id)?;
        if g.healed {
            return None;
        }
        Some(g.heal.take())
    })
    .flatten();
    let Some(taken) = taken else {
        return HealState::Done; // healed already (or the guard is gone)
    };
    let mut heal = taken.unwrap_or_else(|| {
        let min_y = world.get_min_y();
        let max_y = min_y.saturating_add(WORLD_HEIGHT - 1);
        Heal {
            at: now.saturating_add(HEAL_SETTLE_TICKS),
            boxes: heal_boxes(pchunk.0, pchunk.1, pitch, min_y, max_y),
            idx: 0,
            cur: [0; 3],
            started: false,
            sent: 0,
            done_at: None,
        }
    });
    let put_back = |heal: Heal, healed: bool| {
        state::with_materialize(|m| {
            if let Some(g) = m.guards.get_mut(&id) {
                if healed {
                    g.healed = true;
                    g.heal = None;
                } else {
                    g.heal = Some(heal);
                }
            }
        });
    };
    if let Some(done) = heal.done_at {
        if now.saturating_sub(done) >= HEAL_RELEASE_TICKS {
            debug!("player {id}: {} block(s) around them were sent again", heal.sent);
            put_back(heal, true);
            return HealState::Done;
        }
        put_back(heal, false);
        return HealState::Busy;
    }
    if now < heal.at {
        put_back(heal, false);
        return HealState::Busy;
    }
    // Bedrock clients are not sent raw Java packets: they only get the settle time.
    let Some(java) = player.as_java() else {
        heal.done_at = Some(now);
        put_back(heal, false);
        return HealState::Busy;
    };
    let start = Instant::now();
    let deadline = start + HEAL_SLICE;
    let mut packets: u32 = 0;
    let mut reads: u32 = 0;
    'outer: while let Some(b) = heal.boxes.get(heal.idx).copied() {
        if !heal.started {
            heal.cur = [b[0], b[1], b[2]];
            heal.started = true;
        }
        // The chunk can unload under a frozen player only if they left: stop quietly.
        if world.get_chunk(b[0] >> 4, b[2] >> 4).is_none() {
            heal.idx += 1;
            heal.started = false;
            continue;
        }
        loop {
            let [x, y, z] = heal.cur;
            let state = world.get_block_state_id(BlockPos { x, y, z });
            reads += 1;
            if state != AIR_STATE {
                java.send_packet(ClientboundPacket::CBlockUpdate(CBlockUpdate {
                    location: (x, y, z),
                    state_id: i32::from(state),
                })).await;
                packets += 1;
                heal.sent = heal.sent.saturating_add(1);
            }
            // Advance y, then z, then x.
            if y < b[4] {
                heal.cur[1] = y + 1;
            } else if z < b[5] {
                heal.cur = [x, b[1], z + 1];
            } else if x < b[3] {
                heal.cur = [x + 1, b[1], b[2]];
            } else {
                heal.idx += 1;
                heal.started = false;
                continue 'outer;
            }
            if packets >= HEAL_PACKETS_PER_TICK || (reads.is_multiple_of(256) && Instant::now() >= deadline) {
                break 'outer;
            }
        }
    }
    let spent = u64::try_from(start.elapsed().as_nanos()).unwrap_or(u64::MAX);
    state::with_tick(|t| t.exempt_ns = t.exempt_ns.saturating_add(spent));
    if heal.idx >= heal.boxes.len() {
        heal.done_at = Some(now);
    }
    put_back(heal, false);
    HealState::Busy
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

// ---------------------------------------------------------------------------------------------
// Discovery
// ---------------------------------------------------------------------------------------------

fn view_distance(server: &Server, now: u64) -> i32 {
    let cached = state::with_materialize(|m| match m.view_distance {
        Some((t, vd)) if now.saturating_sub(t) < VIEW_DISTANCE_CACHE_TICKS => Some(vd),
        _ => None,
    })
    .flatten();
    if let Some(vd) = cached {
        return vd;
    }
    let fresh = i32::from(server.get_view_distance());
    state::with_materialize(|m| m.view_distance = Some((now, fresh)));
    fresh
}

/// Finds loaded, unmaterialized chunks of the cells around interior-world players and queues them.
fn discover(world: &World, players: &[(i32, i32)], vd: i32, pitch: i32) {
    if pitch <= 0 {
        return;
    }
    let reach = vd.saturating_add(1);
    let mut probes = 0usize;
    for &(pcx, pcz) in players {
        // Inclusive block window of chunks [pcx - reach, pcx + reach] x [pcz - reach, pcz + reach].
        // A cell at pitch square (gx, gz) has its west/north margin slabs at (gx*pitch - 1) /
        // (gz*pitch - 1), so a cell can touch the window iff gx*pitch <= x1 + 1 (i.e. x1 >= -1)
        // and (gx + 1)*pitch - 1 >= x0 (and analogously for z). This matches the union of
        // `layout::cells_near(x, z, pitch)` over the window.
        let x0 = pcx.saturating_sub(reach).saturating_mul(16);
        let z0 = pcz.saturating_sub(reach).saturating_mul(16);
        let x1_plus_1 = pcx.saturating_add(reach.saturating_add(1)).saturating_mul(16);
        let z1_plus_1 = pcz.saturating_add(reach.saturating_add(1)).saturating_mul(16);
        if x1_plus_1 < 0 || z1_plus_1 < 0 {
            continue;
        }
        let gx0 = x0.max(0) / pitch;
        let gz0 = z0.max(0) / pitch;
        let gx1 = x1_plus_1 / pitch;
        let gz1 = z1_plus_1 / pitch;
        for gz in gz0..=gz1 {
            for gx in gx0..=gx1 {
                let Some(cell) = layout::index_at(
                    gx.saturating_mul(pitch),
                    gz.saturating_mul(pitch),
                    pitch,
                ) else {
                    continue;
                };
                let Some((_, geo)) = geo_for_cell(cell) else {
                    continue;
                };
                ensure_map(cell, &geo);
                let candidates: Vec<(i32, i32)> = state::with_materialize(|m| {
                    m.maps
                        .get(&cell)
                        .map(|e| {
                            e.todo
                                .iter()
                                .copied()
                                .filter(|&(cx, cz)| {
                                    (i64::from(cx) - i64::from(pcx)).abs() <= i64::from(reach)
                                        && (i64::from(cz) - i64::from(pcz)).abs() <= i64::from(reach)
                                })
                                .collect()
                        })
                        .unwrap_or_default()
                })
                .unwrap_or_default();
                for (cx, cz) in candidates {
                    let queued = state::with_materialize(|m| m.pending_set.contains(&(cell, cx, cz)))
                        .unwrap_or(true);
                    if queued {
                        continue;
                    }
                    if probes >= MAX_PROBES_PER_PASS {
                        return;
                    }
                    probes += 1;
                    if world.get_chunk(cx, cz).is_none() {
                        continue;
                    }
                    state::with_materialize(|m| {
                        if m.pending_set.insert((cell, cx, cz)) {
                            m.pending.push_back((cell, cx, cz));
                        }
                    });
                }
            }
        }
    }
}

// ---------------------------------------------------------------------------------------------
// The tick phase
// ---------------------------------------------------------------------------------------------

/// Tick phase `materialize` (before the scanner): drains the generator's marks, saves dirty maps,
/// freezes arriving players where needed and writes unmaterialized chunks.
pub async fn tick(server: &Server, budget: &mut Budget) {
    drain_marks();
    flush(false);

    let now = state::current_tick();
    let (busy, guarded) = state::with_materialize(|m| {
        (m.active.is_some() || !m.pending.is_empty(), !m.guards.is_empty())
    })
    .unwrap_or((false, false));
    let discovery_due = now.is_multiple_of(DISCOVERY_INTERVAL_TICKS);
    if !busy && !guarded && !discovery_due {
        return;
    }

    let interior_name = interior_world::world_name();
    let mut chunk_positions: Vec<(i32, i32)> = Vec::new();
    if discovery_due {
        // Shared with the session sync of this tick (one `get_all_players` per tick at most).
        for snap in tick::cached_players(server) {
            if snap.world_name == interior_name
                && let (Some(bx), Some(bz)) = (floor_i32(snap.pos[0]), floor_i32(snap.pos[2]))
            {
                chunk_positions.push((bx >> 4, bz >> 4));
            }
        }
    }
    if chunk_positions.is_empty() && !busy && !guarded {
        return;
    }
    let Some(world) = crate::worlds::by_key(server, &interior_name) else {
        return;
    };
    let pitch = interior_world::active_layout().pitch();

    if discovery_due && !chunk_positions.is_empty() {
        let vd = view_distance(server, now);
        discover(&world, &chunk_positions, vd, pitch);
    }
    // Guards come from `note_arrival` (every plugin teleport); players that reached the interior
    // another way get one here when unmaterialized chunks are next to them.
    if discovery_due {
        observe_unguarded_players(server, &world, pitch, now);
    }
    tick_guards(server, &world, pitch, now).await;

    let priority = state::with_materialize(|m| {
        m.guards.values().any(|g| g.locked_since.is_some())
    })
    .unwrap_or(false);
    let start = Instant::now();
    let slice = if priority {
        PRIORITY_SLICE
    } else {
        BULK_SLICE.min(budget.remaining())
    };
    if slice.is_zero() {
        return;
    }
    let spent = process(&world, start + slice).await;
    if priority {
        // Designed exception (like the final scanner pass): not counted as a tick overrun.
        state::with_tick(|t| t.exempt_ns = t.exempt_ns.saturating_add(spent));
    }
}

/// Creates guards for interior players that are standing next to unmaterialized loaded chunks but
/// were not announced through [`note_arrival`] (a path that bypassed `policy::teleport`).
fn observe_unguarded_players(server: &Server, world: &World, pitch: i32, now: u64) {
    let pending_any = state::with_materialize(|m| !m.pending.is_empty()).unwrap_or(false);
    if !pending_any {
        return;
    }
    let interior_name = interior_world::world_name();
    for snap in tick::cached_players(server) {
        if snap.world_name != interior_name {
            continue;
        }
        let guarded = state::with_materialize(|m| m.guards.contains_key(&snap.id)).unwrap_or(true);
        if guarded {
            continue;
        }
        let (Some(bx), Some(bz)) = (floor_i32(snap.pos[0]), floor_i32(snap.pos[2])) else {
            continue;
        };
        let (needs, _) = arrival_needs(world, bx >> 4, bz >> 4, pitch);
        if !needs.is_empty() {
            state::with_materialize(|m| {
                m.guards.insert(
                    snap.id,
                    Guard {
                        since: now,
                        locked_since: None,
                        calm: 0,
                        target: None,
                        force: false,
                        heal: None,
                        healed: false,
                    },
                );
            });
        }
    }
}

// ---------------------------------------------------------------------------------------------
// Writing
// ---------------------------------------------------------------------------------------------

fn cheap_flags() -> BlockFlags {
    BlockFlags::NOTIFY_LISTENERS | BlockFlags::SKIP_BLOCK_ADDED_CALLBACK
}

enum RunResult {
    Finished,
    Yield,
    Unloaded,
}

/// Works through pending chunks until `deadline`. Returns the nanoseconds spent.
async fn process(world: &World, deadline: Instant) -> u64 {
    let began = Instant::now();
    let Some(barrier) = generator::barrier_state_id() else {
        return 0;
    };
    let min_y = world.get_min_y();
    let max_y = min_y.saturating_add(WORLD_HEIGHT - 1);
    let state_limit = Block::total_state_count();
    let mut starts = 0u32;

    while Instant::now() < deadline {
        let job = match state::with_materialize(|m| m.active.take()).flatten() {
            Some(j) => Some(j),
            None => {
                if starts >= 16 {
                    None
                } else {
                    starts += 1;
                    start_next(world, min_y, max_y)
                }
            }
        };
        let Some(mut job) = job else {
            break;
        };
        let chunk_start = Instant::now();
        let result = run_writes(world, &mut job, deadline, barrier, state_limit).await;
        let ns = u64::try_from(chunk_start.elapsed().as_nanos()).unwrap_or(u64::MAX);
        job.ns = job.ns.saturating_add(ns);
        match result {
            RunResult::Finished => finish(world, job),
            RunResult::Yield => {
                state::with_materialize(|m| m.active = Some(job));
                break;
            }
            RunResult::Unloaded => {
                debug!(
                    "chunk ({}, {}) of cell {} unloaded while it was written; it is redone when it loads again",
                    job.cx, job.cz, job.cell
                );
            }
        }
    }
    u64::try_from(began.elapsed().as_nanos()).unwrap_or(u64::MAX)
}

/// Pops the next valid pending chunk and plans it (inspecting legacy chunks first).
fn start_next(world: &World, min_y: i32, max_y: i32) -> Option<ActiveJob> {
    for _ in 0..8 {
        let (cell, cx, cz) = state::with_materialize(|m| {
            let next = m.pending.pop_front();
            if let Some(k) = next {
                m.pending_set.remove(&k);
            }
            next
        })
        .flatten()?;
        let Some((jar, geo)) = geo_for_cell(cell) else {
            continue;
        };
        ensure_map(cell, &geo);
        let todo = state::with_materialize(|m| {
            m.maps.get(&cell).is_some_and(|e| e.todo.contains(&(cx, cz)))
        })
        .unwrap_or(false);
        if !todo || world.get_chunk(cx, cz).is_none() {
            continue;
        }
        let legacy = is_legacy(cell);
        let padding_born = is_padding_born(cell);
        let kind = classify_unmarked_column(world, &geo, cell, cx, cz, min_y, max_y, legacy, padding_born);
        if kind == ColumnJobKind::MarkOnly {
            mark_done(cell, cx, cz);
            state::with_materialize(|m| {
                m.stats.inspected_ok += 1;
                if padding_born {
                    m.stats.marked_only += 1;
                }
            });
            debug!("chunk ({cx}, {cz}) of cell {cell} already holds its shell and no padding barrier; marked materialized without writing");
            continue;
        }
        let job = content::with_snapshot_for_geo(cell, &geo, |snap| {
            ChunkJob::for_kind(kind, &geo, snap, cx, cz, min_y, max_y)
        });
        return Some(ActiveJob {
            cell,
            jar,
            geo,
            cx,
            cz,
            job,
            legacy,
            writes: 0,
            content_writes: 0,
            cleared: 0,
            ns: 0,
            min_y,
            max_y,
            fast_shell: false,
            slow: false,
        });
    }
    None
}

/// Whether every / any of `positions` currently holds `barrier`.
fn barrier_census(world: &World, positions: &[[i32; 3]], barrier: u16) -> (bool, bool) {
    let mut all = !positions.is_empty();
    let mut any = false;
    for p in positions {
        let is_barrier = world.get_block_state_id(BlockPos {
            x: p[0],
            y: p[1],
            z: p[2],
        }) == barrier;
        any |= is_barrier;
        all &= is_barrier;
    }
    (all, any)
}

/// Whether any legacy padding barrier that the migration would clear is left in the column
/// (exhaustive, early exit; at most a few thousand reads).
fn any_padding_barrier_left(world: &World, geo: &CellGeo, cx: i32, cz: i32, min_y: i32, max_y: i32, barrier: u16) -> bool {
    for fill in legacy_shell::padding_clear_fills(geo, cx, cz, min_y, max_y) {
        for x in fill.min[0]..=fill.max[0] {
            for z in fill.min[2]..=fill.max[2] {
                for y in fill.min[1]..=fill.max[1] {
                    if world.get_block_state_id(BlockPos { x, y, z }) == barrier {
                        return true;
                    }
                }
            }
        }
    }
    false
}

/// Picks the job of an unmarked, loaded chunk column (plan 15 Stage B, inventory §2.3).
///
/// Margin-born cells that are tracked from creation need no probe (plain job). Legacy cells are
/// inspected for an already complete margin shell (the old requirement 5) and padding-born cells
/// additionally for padding barriers and the old `WJM1` bit; [`classify_column`] decides.
#[allow(clippy::too_many_arguments)]
fn classify_unmarked_column(
    world: &World,
    geo: &CellGeo,
    cell: i32,
    cx: i32,
    cz: i32,
    min_y: i32,
    max_y: i32,
    legacy: bool,
    padding_born: bool,
) -> ColumnJobKind {
    if !legacy && !padding_born {
        return ColumnJobKind::Standard;
    }
    let Some(barrier) = generator::barrier_state_id() else {
        // Nothing can be probed: the safe side for a padding-born column is the migration, for the
        // rest the plain job (every write is idempotent).
        return if padding_born { ColumnJobKind::FullWithClear } else { ColumnJobKind::Standard };
    };
    let margin = mat::shell_sample(geo, cx, cz, min_y, max_y, INSPECT_SAMPLE);
    let (margin_all_barrier, _) = barrier_census(world, &margin, barrier);
    let (mut padding_all_barrier, mut padding_any_barrier, mut wjm1_done) = (false, false, false);
    if padding_born {
        let sample = legacy_shell::padding_clear_sample(geo, cx, cz, min_y, max_y, INSPECT_SAMPLE);
        (padding_all_barrier, padding_any_barrier) = barrier_census(world, &sample, barrier);
        wjm1_done = state::with_materialize(|m| {
            m.maps
                .get(&cell)
                .and_then(|e| e.legacy.as_ref())
                .is_some_and(|old| old.is_done(cx, cz))
        })
        .unwrap_or(false);
        // A sample can miss a few leftover barriers (a crash in the middle of a migration): before
        // a column is only marked, look at every position the migration would clear.
        if margin_all_barrier
            && !wjm1_done
            && !padding_all_barrier
            && !padding_any_barrier
            && any_padding_barrier_left(world, geo, cx, cz, min_y, max_y, barrier)
        {
            padding_any_barrier = true;
        }
    }
    classify_column(ColumnProbe {
        padding_born,
        legacy_untracked: legacy,
        wjm1_done,
        padding_all_barrier,
        padding_any_barrier,
        margin_all_barrier,
    })
}

/// Set to `false` for the rest of the run if the chunk-handle fast path ever fails its read-back
/// verification (every shell write then goes through `world.set_block_state`).
static FAST_SHELL_OK: AtomicBool = AtomicBool::new(true);

/// Reads back a few shell positions of the chunk through the world API.
fn verify_shell(world: &World, job: &ActiveJob, barrier: u16) -> bool {
    mat::shell_sample(&job.geo, job.cx, job.cz, job.min_y, job.max_y, 8)
        .iter()
        .all(|p| {
            world.get_block_state_id(BlockPos {
                x: p[0],
                y: p[1],
                z: p[2],
            }) == barrier
        })
}

/// Applies the writes of `job` until `deadline`.
///
/// # Shell: chunk-handle fast path (deviation from "everything through `world.set_block_state`")
///
/// `world.set_block_state` costs about 20 µs per block (measured: 25–40 ms for the ~1 400 shell
/// blocks of one chunk), which would keep an arriving player frozen for seconds and a repaired
/// 9x9-cell jar busy for minutes. The barrier does not influence light and needs no neighbour
/// update or block entity, so the shell is written through the chunk handle instead
/// (`Chunk::set_block_state`, about 0.2 µs). The handle is fetched here, used within this call
/// only, and dropped before the first content write; the result is read back through the world
/// API, and a mismatch switches the rest of the run to `world.set_block_state` and redoes the
/// chunk. The snapshot content (any block, lighting, block entities) always uses
/// `world.set_block_state` with the cheapest flags that still update clients.
async fn run_writes(world: &World, job: &mut ActiveJob, deadline: Instant, barrier: u16, state_limit: u32) -> RunResult {
    WRITING.store(true, Ordering::Relaxed);
    let mut chunk = if job.slow || !FAST_SHELL_OK.load(Ordering::Relaxed) {
        None
    } else {
        world.get_chunk(job.cx, job.cz)
    };
    let mut since_clock = 0u32;
    let mut result = RunResult::Finished;
    while let Some(write) = job.job.next_write() {
        match write {
            Write::Shell(pos) => {
                if let Some(c) = chunk.as_ref() {
                    let local = BlockPos {
                        x: pos[0] & 15,
                        y: pos[1],
                        z: pos[2] & 15,
                    };
                    if c.get_block_state_id(local) != barrier {
                        c.set_block_state(local, barrier);
                        job.writes += 1;
                    }
                    job.fast_shell = true;
                } else {
                    let bp = BlockPos {
                        x: pos[0],
                        y: pos[1],
                        z: pos[2],
                    };
                    if world.get_block_state_id(bp) != barrier {
                        world.set_block_state(bp, barrier, cheap_flags()).await;
                        job.writes += 1;
                    }
                }
            }
            Write::Clear(pos) => {
                if !end_fast_shell(world, job, barrier, &mut chunk) {
                    result = RunResult::Yield;
                    break;
                }
                // Through the world API (not the chunk handle) so that clients that already hold
                // the chunk see the barrier go; no neighbour updates, so nothing attached to the
                // old walls or floor pops off.
                let bp = BlockPos {
                    x: pos[0],
                    y: pos[1],
                    z: pos[2],
                };
                if world.get_block_state_id(bp) == barrier {
                    world.set_block_state(bp, AIR_STATE, cheap_flags()).await;
                    job.writes += 1;
                    job.cleared += 1;
                    if job.cleared.is_multiple_of(WRITES_PER_LOAD_CHECK) && world.get_chunk(job.cx, job.cz).is_none() {
                        result = RunResult::Unloaded;
                        break;
                    }
                }
            }
            Write::Content(pos, state) => {
                if !end_fast_shell(world, job, barrier, &mut chunk) {
                    result = RunResult::Yield;
                    break;
                }
                let bp = BlockPos {
                    x: pos[0],
                    y: pos[1],
                    z: pos[2],
                };
                if world.get_block_state_id(bp) == AIR_STATE && u32::from(state) < state_limit {
                    world.set_block_state(bp, state, cheap_flags()).await;
                    job.writes += 1;
                    job.content_writes += 1;
                    if job.content_writes.is_multiple_of(WRITES_PER_LOAD_CHECK)
                        && world.get_chunk(job.cx, job.cz).is_none()
                    {
                        result = RunResult::Unloaded;
                        break;
                    }
                }
            }
        }
        since_clock += 1;
        if since_clock >= WRITES_PER_CLOCK_CHECK {
            since_clock = 0;
            if Instant::now() >= deadline {
                result = RunResult::Yield;
                break;
            }
        }
    }
    // A job that ended inside the shell phase (no clear, no content) still has to be verified.
    if matches!(result, RunResult::Finished) && !end_fast_shell(world, job, barrier, &mut chunk) {
        result = RunResult::Yield;
    }
    drop(chunk);
    WRITING.store(false, Ordering::Relaxed);
    // The chunk may have been dropped between the last probe and the end of the writes.
    if matches!(result, RunResult::Finished) && world.get_chunk(job.cx, job.cz).is_none() {
        result = RunResult::Unloaded;
    }
    result
}

/// Ends the chunk-handle shell phase before the first world-API write: drops the handle and reads
/// a few shell positions back through the world API. Returns `false` when they are not visible:
/// the rest of the run then uses `world.set_block_state` for the shell and the job restarts.
fn end_fast_shell(
    world: &World,
    job: &mut ActiveJob,
    barrier: u16,
    chunk: &mut Option<pumpkin_plugin_api::world::Chunk>,
) -> bool {
    if chunk.is_none() && !job.fast_shell {
        return true;
    }
    *chunk = None;
    if !job.fast_shell {
        return true;
    }
    job.fast_shell = false;
    if verify_shell(world, job, barrier) {
        return true;
    }
    error!(
        "chunk-handle shell write of chunk ({}, {}) was not visible through the world API; \
         falling back to world.set_block_state for the rest of this run",
        job.cx, job.cz
    );
    FAST_SHELL_OK.store(false, Ordering::Relaxed);
    job.slow = true;
    let (geo, cell, kind) = (job.geo.clone(), job.cell, job.job.kind());
    job.job = content::with_snapshot_for_geo(cell, &geo, |snap| {
        ChunkJob::for_kind(kind, &geo, snap, job.cx, job.cz, job.min_y, job.max_y)
    });
    false
}

/// Queues the block-entity NBT of the chunk (unless compose already did), then marks it.
fn finish(_world: &World, job: ActiveJob) {
    let world_name = interior_world::world_name();
    // A migrated column keeps the live blocks: the block entities in it are alive already.
    let entities = if job.job.should_apply_block_entities() {
        content::with_snapshot_for_geo(job.cell, &job.geo, |snap| {
            snap.map(|s| mat::block_entities_in_chunk(&job.geo, s, job.cx, job.cz))
        })
        .unwrap_or_default()
    } else {
        Vec::new()
    };
    let mut queued = 0usize;
    for (pos, nbt) in entities {
        if deferred::has_set_block_entity_at(&world_name, pos) {
            continue;
        }
        deferred::push(&world_name, Action::SetBlockEntity { pos, nbt });
        queued += 1;
    }
    mark_done(job.cell, job.cx, job.cz);
    state::with_materialize(|m| {
        m.stats.chunks += 1;
        if job.job.kind() == ColumnJobKind::Migrate {
            m.stats.migrated += 1;
        }
        m.stats.cleared += job.cleared;
        m.stats.writes += job.writes;
        m.stats.write_ns = m.stats.write_ns.saturating_add(job.ns);
        m.stats.max_chunk_ns = m.stats.max_chunk_ns.max(job.ns);
    });
    debug!(
        "materialized cell={} jar={} chunk=({}, {}) kind={:?} legacy={} shell_blocks={} clear_candidates={} cleared={} content_blocks={} writes={} block_entities={queued} took {} us",
        job.cell,
        job.jar,
        job.cx,
        job.cz,
        job.job.kind(),
        job.legacy,
        job.job.shell_total(),
        job.job.clear_total(),
        job.cleared,
        job.job.content_total(),
        job.writes,
        job.ns / 1000
    );
}

/// Flushes everything (plugin unload).
pub fn on_unload(server: &Server) {
    release_all(server);
    flush(true);
}

/// Prints the materialization counters as one `SELFTEST INFO` line (`/jar selftest phases`).
pub fn log_stats() {
    let st = stats();
    let per_write = if st.writes == 0 { 0.0 } else { st.write_ns as f64 / st.writes as f64 / 1000.0 };
    info!(
        "SELFTEST INFO materialize: chunks={} generator_marks={} inspected_ok={} migrated={} marked_only={} cleared={} writes={} us_per_write={per_write:.2} max_chunk_ms={:.2} locks={}",
        st.chunks,
        st.generator_marks,
        st.inspected_ok,
        st.migrated,
        st.marked_only,
        st.cleared,
        st.writes,
        st.max_chunk_ns as f64 / 1_000_000.0,
        st.locks
    );
}

/// `/jar selftest legacy` (admin, bot scenarios): behave as if the plugin had just been upgraded —
/// every existing cell becomes legacy (unknown chunks, inspected once) and all materialization
/// records are forgotten. Memory only: `cells/tracked_from` is not touched, a restart undoes it.
pub fn debug_make_legacy() -> usize {
    let next_cell = state::with_repo(|r| r.next_cell()).unwrap_or(0);
    let forgotten = state::with_materialize(|m| {
        m.tracked_from = next_cell;
        let n = m.maps.len();
        m.maps.clear();
        m.marks.clear();
        m.pending.clear();
        m.pending_set.clear();
        m.active = None;
        n
    })
    .unwrap_or(0);
    for cell in 0..next_cell {
        let _ = storage::remove_file(&map_file(cell));
    }
    forgotten
}
