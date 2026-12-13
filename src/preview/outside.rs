//! The persisted outside cache of placed jars: a copy of the area the interior view samples,
//! kept so the outside can be drawn while its chunks are **not loaded**.
//!
//! A plugin cannot read region files (the WASI sandbox only exposes its own data folder) and
//! cannot load chunks, so "reading cold" means reading the plugin's own copy, captured while the
//! area was loaded and stored as `outside/<jar id>.wjo` (block state **strings**, see
//! `wiaj_core::preview::outside_cache`).
//!
//! * **Capture** (this module's tick phase, [`tick`]): a placed jar is captured shortly after it
//!   was placed or its record changed, when a block changes inside its sampling box
//!   ([`transport_block`], coalesced), and at most once per `preview.block-refresh-ticks` while it
//!   has an exterior viewer. A capture is the interior sampling job in capture-only mode
//!   (`InteriorJob::capture`): the same reads, the same resumable units under the shared tick
//!   budget, the early exit when nothing changed (no write). With `preview.lighting.mode =
//!   "real"` the capture also reads the light of the light plan (plan 17), so a scene drawn from
//!   the cache is lit like a live one. **All chunks of the area must be loaded**: reads of
//!   unloaded chunks return air (and light 0), so a partially loaded area is skipped.
//! * Scenes that sample live ([`super::interior`]) hand their finished read to [`note_read`], so
//!   an occupant's entry (the synchronous read) and every rescan refresh the cache for free.
//! * **Use**: when the interior scene finds the area unloaded it asks [`lookup`] (memory, else the
//!   file, loaded lazily) and feeds the states into the same pipeline (`load_states`), so the
//!   result equals a live sampling of the same data.
//! * **Lifecycle**: [`forget`] (pick-up, delete, combine, detach) deletes the file; [`on_refresh`]
//!   drops a cache whose placement changed and asks for a new capture.
//!
//! * **Frames (plan 19)**: everything in the cache is in the **outside frame** (offsets from the
//!   jar origin, the outside assembly's floor cells, light per offset) and its key holds the
//!   outside assembly. A jar placed again at the same spot with another rotation keeps a valid
//!   cache when its outside shape is the same (the interior scene turns the samples when it
//!   draws them) and gets a new key, hence a new capture, when the shape changed; a restart in
//!   between changes nothing.
//!
//! No viewers, no wanted or dirty jar and nothing unsaved: [`tick`] returns after two cheap checks
//! (zero host calls, no allocation).

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::Instant;

use pumpkin_plugin_api::world::BlockPos;
use pumpkin_plugin_api::Server;
use tracing::{debug, error, info, warn};
use wiaj_core::assembly::JarAssembly;
use wiaj_core::ids::JarId;
use wiaj_core::preview::content::{self, ContentTarget, MAX_CONTENT_READS_PER_TICK};
use wiaj_core::preview::interior::{InteriorJob, OcclusionCache, READ_UNIT, Stage};
use wiaj_core::preview::wire::Light;
use wiaj_core::preview::outside_cache::{
    ContentRecords, Layout, Loaded, Lookup, OutsideCache, PutOutcome, canonical_order, decode, encode_with_contents,
    sample_box_contains,
};
use wiaj_core::record::JarRecord;
use wiaj_core::scan_budget::SCANNER_SHARE;

use crate::interior::palette;
use crate::preview::interior::{self, Run};
use crate::preview::virtual_::note_host_calls;
use crate::state;
use crate::tick::Budget;
use crate::storage;

/// Directory (under the data folder) of the cache files.
pub const DIR: &str = "outside";
/// Extension of a cache file.
const EXT: &str = "wjo";
/// Ticks after the first change before a dirty cache is written (a rescan loop does not write
/// twice a second).
const SAVE_DEBOUNCE_TICKS: u64 = 40;
/// Ticks a placement or a changed record waits before its first capture (the host applies the
/// placing player's block a moment after the event).
const WANTED_SETTLE_TICKS: u64 = 3;
/// Failed capture attempts (area not loaded) of a wanted jar before it is dropped; the exterior
/// viewer refresh captures it later anyway.
const WANTED_MAX_ATTEMPTS: u8 = 5;
/// Ticks a block change waits before the area is read (the host applies the change after the
/// event handler returned).
const DIRTY_SETTLE_TICKS: u64 = 5;
/// Minimum ticks between two block-change captures of one jar.
const DIRTY_COALESCE_TICKS: u64 = 20;
/// Period of the look for due refreshes while only exterior viewers exist.
const VIEWER_CHECK_TICKS: u64 = 10;
/// Capture jobs in flight at the same time.
const MAX_JOBS: usize = 4;
/// Share of the tick budget the captures may use (a quarter, like the interior scanner).
const SHARE: f64 = SCANNER_SHARE;

/// Cache file of `jar`.
fn file_of(jar: JarId) -> String {
    format!("{DIR}/{jar}.{EXT}")
}

/// A jar waiting for its (first) capture.
#[derive(Copy, Clone, Debug)]
struct Wanted {
    due: u64,
    attempts: u8,
}

/// A capture in flight.
#[derive(Debug)]
pub struct CaptureRun {
    job: InteriorJob,
    layout: Layout,
    started: u64,
    ns: u64,
}

/// The content reads that follow a capture (plan 18 §3.6.1): the area is loaded now, so the
/// block entities of its content blocks are read too, and a scene drawn from the cache later
/// (nobody outside, the chunks unloaded) still shows sign text.
#[derive(Debug)]
struct ContentRun {
    key: u64,
    world: String,
    origin: [i32; 3],
    targets: Vec<ContentTarget>,
    next: usize,
    records: Vec<(u32, Vec<u8>)>,
}

/// Counters of the cache (selftest / diagnostics).
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct Stats {
    /// Host calls made by this feature (world lookups, chunk checks, block reads).
    pub host_calls: u64,
    /// Capture jobs started.
    pub started: u64,
    /// Capture jobs finished with new data.
    pub captured: u64,
    /// Capture jobs finished with nothing changed.
    pub unchanged: u64,
    /// Capture jobs given up (area not loaded / unloaded meanwhile).
    pub skipped: u64,
    /// Cache files written.
    pub writes: u64,
    /// Cache files loaded.
    pub loads: u64,
    /// Interior scenes built from the cache.
    pub scenes: u64,
    /// Block reads of the last finished capture.
    pub last_reads: u64,
    /// Nanoseconds of the last finished capture (reads only, summed over its ticks).
    pub last_capture_ns: u64,
    /// Bytes of the last file written.
    pub last_file_bytes: u64,
    /// Nanoseconds the last file took to encode.
    pub last_encode_ns: u64,
    /// Nanoseconds the last file took to decode.
    pub last_decode_ns: u64,
}

/// Outside-cache runtime state: the cache itself and the scheduling tables. Everything is empty
/// while no jar is placed.
#[derive(Debug, Default)]
pub struct OutsideCacheState {
    /// The in-memory cache.
    pub cache: OutsideCache,
    jobs: HashMap<JarId, CaptureRun>,
    contents: HashMap<JarId, ContentRun>,
    wanted: HashMap<JarId, Wanted>,
    dirty: HashMap<JarId, u64>,
    last_attempt: HashMap<JarId, u64>,
    starved_ticks: u32,
    last_save_error_tick: Option<u64>,
    /// A selftest corrupts a file on purpose: the quarantine is logged as a warning, not an error
    /// (the smoke run fails on `ERROR` lines).
    pub expect_corrupt: bool,
    /// Counters.
    pub stats: Stats,
}

impl OutsideCacheState {
    fn is_busy(&self) -> bool {
        !self.jobs.is_empty() || !self.contents.is_empty() || !self.wanted.is_empty() || !self.dirty.is_empty() || self.cache.has_dirty()
    }
}

/// Whether nothing is running, wanted, dirty or unsaved.
#[must_use]
pub fn is_idle() -> bool {
    !state::with_outside(|o| o.is_busy()).unwrap_or(false)
}

/// The counters.
#[must_use]
pub fn stats() -> Stats {
    state::with_outside(|o| o.stats).unwrap_or_default()
}

fn count_host(n: u64) {
    state::with_outside(|o| o.stats.host_calls = o.stats.host_calls.saturating_add(n));
    note_host_calls(n);
}

fn enabled(cfg: &wiaj_core::config::Config) -> bool {
    cfg.preview.interior.enabled && cfg.preview.interior.max_blocks > 0
}

/// The layout a sampling job of this jar produces.
#[must_use]
pub fn layout_of_job(
    world: &str,
    origin: [i32; 3],
    radius: i32,
    scale: i32,
    assembly: &JarAssembly,
    job: &InteriorJob,
) -> Layout {
    Layout {
        world: world.to_owned(),
        origin,
        radius,
        scale,
        size: [assembly.width(), assembly.height(), assembly.depth()],
        key: job.key(),
        entries: job.offsets().len().saturating_add(job.floor_len()),
    }
}

// ---------------------------------------------------------------------------------------------
// Hooks
// ---------------------------------------------------------------------------------------------

/// Whether block changes are of interest (the place / break handlers only resolve the world name
/// for [`transport_block`] when this is `true`): any placed jar has an outside cache to keep
/// current.
#[must_use]
pub fn wants_events() -> bool {
    enabled(&state::config()) && state::with_repo(|r| r.has_placed_jars()).unwrap_or(false)
}

/// A block of the outside world changed: every placed jar whose sampling box contains it gets a
/// new capture (coalesced; the area is read only if it is loaded).
pub fn transport_block(world: &str, pos: [i32; 3]) {
    let cfg = state::config();
    if !enabled(&cfg) {
        return;
    }
    let radius = cfg.preview.interior.outside_radius;
    let hits: Vec<JarId> = state::with_repo(|r| {
        r.jars_in_world(world)
            .filter(|j| j.placed() && sample_box_contains(j.outside_origin(), j.outside_assembly(), radius, pos))
            .map(JarRecord::id)
            .collect()
    })
    .unwrap_or_default();
    if hits.is_empty() {
        return;
    }
    let now = state::current_tick();
    state::with_outside(|o| {
        for id in hits {
            o.dirty.entry(id).or_insert(now);
        }
    });
}

/// `PreviewService.refresh(jar)`: a placed jar whose placement differs from its cache gets the
/// cache dropped and a new capture; a jar that is not placed loses its cache.
pub fn on_refresh(jar: JarId) {
    let cfg = state::config();
    let record = state::with_repo(|r| r.by_id(jar).cloned()).flatten();
    let Some(rec) = record.filter(JarRecord::placed) else {
        forget(jar);
        return;
    };
    let key = Layout::key_for(
        rec.world(),
        rec.outside_origin(),
        cfg.preview.interior.outside_radius,
        rec.scale(),
        rec.outside_assembly(),
    );
    let stale = state::with_outside(|o| o.cache.key_of(jar).is_some_and(|k| k != key)).unwrap_or(false);
    if stale {
        forget(jar);
    }
    if !enabled(&cfg) {
        return;
    }
    let now = state::current_tick();
    state::with_outside(|o| {
        if o.cache.key_of(jar) != Some(key) {
            o.wanted.entry(jar).or_insert(Wanted {
                due: now.saturating_add(WANTED_SETTLE_TICKS),
                attempts: 0,
            });
        }
    });
}

/// Pick-up, deletion, combination, detachment: the cache of `jar` (memory and file) goes away.
pub fn forget(jar: JarId) {
    let known_absent = state::with_outside(|o| {
        o.jobs.remove(&jar);
        o.wanted.remove(&jar);
        o.dirty.remove(&jar);
        o.last_attempt.remove(&jar);
        let absent = o.cache.is_absent(jar);
        o.cache.remove(jar);
        o.cache.mark_absent(jar);
        absent
    })
    .unwrap_or(false);
    if known_absent {
        return;
    }
    let rel = file_of(jar);
    if let Err(err) = storage::remove_file(&rel) {
        warn!("Failed to delete the outside cache {rel}: {err}");
    }
}

/// Drops every pending capture (the preview is disabled).
fn cancel_work() {
    state::with_outside(|o| {
        o.jobs.clear();
        o.contents.clear();
        o.wanted.clear();
        o.dirty.clear();
    });
}

/// `/jar reload` (after the force save): nothing is kept that depends on the old settings. The
/// files stay; every cache is loaded again from them at its next use (a cache of another radius
/// is recognised as stale then).
pub fn on_reload() {
    cancel_work();
    state::with_outside(|o| o.cache.clear());
}

/// Counts an interior scene that was drawn from the cache.
pub fn note_scene_from_cache(unchanged: bool) {
    state::with_outside(|o| {
        if !unchanged {
            o.stats.scenes = o.stats.scenes.saturating_add(1);
        }
    });
}

// ---------------------------------------------------------------------------------------------
// Store and lookup
// ---------------------------------------------------------------------------------------------

/// A live read of the whole area finished: `states` (sampling order) are the newest copy, and
/// `light` their light once the light stage read it (`None`: states only; equal states keep the
/// light already cached, other states drop it).
pub fn note_read(jar: JarId, layout: Layout, states: &[u16], light: Option<&[u8]>) {
    if layout.entries != states.len() || light.is_some_and(|l| l.len() != states.len()) {
        return;
    }
    store(jar, layout, Arc::new(states.to_vec()), light.map(|l| Arc::new(l.to_vec())));
}

fn store(jar: JarId, layout: Layout, states: Arc<Vec<u16>>, light: Option<Arc<Vec<u8>>>) -> PutOutcome {
    let now = state::current_tick();
    let budget = cache_budget();
    state::with_outside(|o| {
        let out = o.cache.put(jar, layout, states, light, now);
        o.cache.evict_to(budget);
        out
    })
    .unwrap_or(PutOutcome::Unchanged)
}

/// The content records read for the area of `jar` (plan 18 §3.6.1), by entry index; kept with
/// the states of the layout `key` and saved with them (`WJO3`).
pub fn note_contents(jar: JarId, key: u64, records: ContentRecords) {
    let now = state::current_tick();
    state::with_outside(|o| o.cache.put_contents(jar, key, records, now));
}

/// The content records the cache holds for `jar` under the layout `key` (after [`lookup`]).
#[must_use]
pub fn contents_for(jar: JarId, key: u64) -> Option<ContentRecords> {
    state::with_outside(|o| o.cache.contents_of(jar, key)).flatten()
}

fn cache_budget() -> usize {
    usize::try_from(state::config().performance.outside_cache_mb.clamp(4, 512))
        .unwrap_or(32)
        .saturating_mul(1024 * 1024)
}

/// What the cache holds for a jar: the states and, when they were read, their light.
pub type Cached = (Arc<Vec<u16>>, Option<Arc<Vec<u8>>>);

/// The cached states (and light) for `layout`: from memory, else from the file (loaded lazily,
/// once per jar until it is captured again). `None` when no cache exists for this layout.
pub fn lookup(jar: JarId, layout: &Layout, offsets: &[[i32; 3]]) -> Option<Cached> {
    match state::with_outside(|o| o.cache.get(jar, layout))? {
        Lookup::Hit(states, light) => return Some((states, light)),
        Lookup::Absent => return None,
        Lookup::Stale => {
            // Another placement: its file is stale too.
            let _ = storage::remove_file(&file_of(jar));
            return None;
        }
        Lookup::Cold => {}
    }
    let rel = file_of(jar);
    let bytes = match storage::read_bytes(&rel) {
        Ok(Some(bytes)) => bytes,
        Ok(None) => {
            state::with_outside(|o| o.cache.mark_absent(jar));
            return None;
        }
        Err(err) => {
            error!("Failed to read the outside cache {rel}: {err}");
            state::with_outside(|o| o.cache.mark_absent(jar));
            return None;
        }
    };
    let started = Instant::now();
    let perm = canonical_order(offsets, layout.entries);
    let decoded = decode(&bytes, layout, &perm, &palette::string_to_state);
    let ns = u64::try_from(started.elapsed().as_nanos()).unwrap_or(u64::MAX);
    match decoded {
        Ok(Loaded::Fresh { states, light, contents, unknown }) => {
            if !unknown.is_empty() {
                warn!(
                    "Outside cache {rel} contained {} unknown block state(s) decoded as air: {unknown:?}",
                    unknown.len()
                );
            }
            let arc = Arc::new(states);
            let light = light.map(Arc::new);
            let budget = cache_budget();
            state::with_outside(|o| {
                o.cache.insert_loaded(jar, layout.clone(), Arc::clone(&arc), light.clone(), contents.map(Arc::new));
                o.cache.evict_to(budget);
                o.stats.loads = o.stats.loads.saturating_add(1);
                o.stats.last_decode_ns = ns;
            });
            debug!("outside cache of jar {jar} loaded from {rel} ({} bytes, {} us)", bytes.len(), ns / 1000);
            Some((arc, light))
        }
        Ok(Loaded::Stale) => {
            debug!("outside cache {rel} belongs to another placement; ignored and deleted");
            let _ = storage::remove_file(&rel);
            state::with_outside(|o| o.cache.mark_absent(jar));
            None
        }
        Err(err) => {
            let moved = match storage::quarantine(&rel) {
                Ok(dst) => dst,
                Err(q_err) => {
                    error!("Failed to quarantine the corrupt outside cache {rel}: {q_err}");
                    format!("{rel} (quarantine failed)")
                }
            };
            let expected = state::with_outside(|o| o.expect_corrupt).unwrap_or(false);
            if expected {
                warn!("Outside cache {rel} is corrupt (expected by the selftest) and was moved to {moved} ({err})");
            } else {
                storage::report_problem(&format!("Outside cache {rel} is corrupt and was moved to {moved}; it is rebuilt at the next capture ({err})"));
            }
            state::with_outside(|o| o.cache.mark_absent(jar));
            None
        }
    }
}

/// Sampling offsets (relative to the jar origin) and the cached states, index for index.
pub type CachedArea = (Arc<[[i32; 3]]>, Arc<Vec<u16>>);

/// The cached outside area of a placed jar for the arrival check (plan 17): the sampling offsets
/// (relative to the jar origin) and their states, the first `offsets.len()` entries of the cache.
/// `None` without a cache for the current placement. Host calls: the world lookup and its min y.
pub fn cached_area(server: &Server, rec: &JarRecord) -> Option<CachedArea> {
    if !rec.placed() {
        return None;
    }
    let cfg = state::config();
    let world = crate::worlds::by_key(server, rec.world())?;
    let min_y = world.get_min_y();
    drop(world);
    count_host(2);
    let (layout, offsets) = layout_of_record(&cfg, rec, min_y);
    let (states, _) = lookup(rec.id(), &layout, &offsets)?;
    (states.len() >= offsets.len()).then_some((offsets, states))
}

/// The cache layout (and sample offsets) of placed jar `rec` as it stands: outside frame, keyed
/// by world, origin, radius, scale and the cells of the **outside** assembly (plan 19: a
/// re-placement with another rotation keeps the key exactly when the turned shape is the same,
/// and then the outside-frame samples are still right).
pub fn layout_of_record(cfg: &wiaj_core::config::Config, rec: &JarRecord, min_y: i32) -> (Layout, Arc<[[i32; 3]]>) {
    let params = interior::make_params(cfg, rec.world(), rec.outside_origin(), rec.scale(), rec.outside_assembly(), min_y);
    let offsets = Arc::clone(&params.offsets);
    let radius = params.radius;
    let scale = params.scale;
    let key = params.key;
    let job = InteriorJob::capture(params, None);
    let layout = Layout {
        world: rec.world().to_owned(),
        origin: rec.outside_origin(),
        radius,
        scale,
        size: [rec.outside_assembly().width(), rec.outside_assembly().height(), rec.outside_assembly().depth()],
        key,
        entries: job.offsets().len().saturating_add(job.floor_len()),
    };
    (layout, offsets)
}

// ---------------------------------------------------------------------------------------------
// Persistence
// ---------------------------------------------------------------------------------------------

/// Writes dirty caches (at most one file per call, debounced) or all of them when `force`
/// (`on_unload`, `/jar reload`). File I/O and the palette lookups happen outside every lock.
pub fn flush(force: bool) {
    let now = state::current_tick();
    let due = state::with_outside(|o| {
        if o.cache.has_dirty() {
            o.cache.due(now, SAVE_DEBOUNCE_TICKS, force, if force { usize::MAX } else { 1 })
        } else {
            Vec::new()
        }
    })
    .unwrap_or_default();
    for (jar, layout, states, light, contents) in due {
        let offsets = state::with_preview(|p| {
            p.interior
                .offsets
                .get(layout.radius, layout.size[0], layout.size[1], layout.size[2])
        })
        .unwrap_or_else(|| Arc::from(Vec::new()));
        let started = Instant::now();
        let perm = canonical_order(&offsets, layout.entries);
        let bytes = match encode_with_contents(
            &layout,
            &perm,
            &states,
            light.as_deref().map(Vec::as_slice),
            contents.as_deref().map(Vec::as_slice),
            &palette::state_to_string,
        ) {
            Ok(b) => b,
            Err(err) => {
                error!("Cannot encode the outside cache of jar {jar}: {err}");
                state::with_outside(|o| o.cache.remove(jar));
                continue;
            }
        };
        let encode_ns = u64::try_from(started.elapsed().as_nanos()).unwrap_or(u64::MAX);
        let rel = file_of(jar);
        let written = if force {
            storage::write_atomic_bytes(&rel, &bytes)
        } else {
            storage::write_atomic_bytes_unsynced(&rel, &bytes)
        };
        match written {
            Ok(()) => {
                let budget = cache_budget();
                state::with_outside(|o| {
                    o.cache.mark_saved(jar, &states, contents.as_ref());
                    o.cache.evict_to(budget);
                    o.stats.writes = o.stats.writes.saturating_add(1);
                    o.stats.last_file_bytes = bytes.len() as u64;
                    o.stats.last_encode_ns = encode_ns;
                });
                debug!("outside cache of jar {jar} saved ({} bytes, encoded in {} us)", bytes.len(), encode_ns / 1000);
            }
            Err(err) => {
                let log = state::with_outside(|o| {
                    let log = o.last_save_error_tick.is_none_or(|t| now.saturating_sub(t) >= 200);
                    if log {
                        o.last_save_error_tick = Some(now);
                    }
                    // Retry after the debounce, not on the very next tick.
                    o.cache.postpone(jar, now);
                    log
                })
                .unwrap_or(true);
                if log {
                    error!("Failed to save the outside cache {rel}: {err}");
                }
            }
        }
    }
}

// ---------------------------------------------------------------------------------------------
// The capture phase
// ---------------------------------------------------------------------------------------------

fn ticks(v: i32) -> u64 {
    u64::try_from(v.max(1)).unwrap_or(1)
}

/// Tick phase: starts due captures, steps the running ones under the shared budget, writes dirty
/// caches. Idle (no exterior viewer, nothing wanted, dirty or unsaved) it returns after two
/// cheap checks.
pub fn tick(server: &Server, budget: &mut Budget) {
    let busy = state::with_outside(|o| o.is_busy()).unwrap_or(false);
    let viewed = state::with_preview(|p| p.scenes.values().any(|s| !s.viewers.is_empty())).unwrap_or(false);
    if !busy && !viewed {
        return;
    }
    let cfg = state::config();
    if !enabled(&cfg) {
        cancel_work();
        flush(false);
        return;
    }
    let now = state::current_tick();
    // With nothing but viewers (no wanted / dirty jar, no job) the next refresh is a hundred ticks
    // away: look every tenth tick, not every tick.
    if busy || now.is_multiple_of(VIEWER_CHECK_TICKS) {
        start_due(server, &cfg, now);
    }
    step_jobs(server, budget, &cfg, now);
    step_contents(server, budget);
    flush(false);
}

/// Picks at most one jar that is due and starts its capture job.
fn start_due(server: &Server, cfg: &wiaj_core::config::Config, now: u64) {
    let refresh = ticks(cfg.preview.block_refresh_ticks);
    let (viewed, live): (Vec<JarId>, HashSet<JarId>) = state::with_preview(|p| {
        (
            p.scenes
                .iter()
                .filter(|(_, s)| !s.viewers.is_empty())
                .map(|(id, _)| *id)
                .collect(),
            p.interior
                .scenes
                .iter()
                .filter(|(_, s)| s.samples_live())
                .map(|(id, _)| *id)
                .collect(),
        )
    })
    .unwrap_or_default();

    let pick = state::with_outside(|o| {
        // A jar somebody samples live (an occupant, or one about to enter) stores what it reads
        // itself: no capture needed.
        o.wanted.retain(|id, _| !live.contains(id));
        o.dirty.retain(|id, _| !live.contains(id));
        if o.jobs.len() >= MAX_JOBS {
            return None;
        }
        let last = |o: &OutsideCacheState, id: &JarId| o.last_attempt.get(id).copied();
        let mut cands: Vec<JarId> = Vec::new();
        for (id, w) in &o.wanted {
            if now >= w.due {
                cands.push(*id);
            }
        }
        for (id, since) in &o.dirty {
            let settled = now >= since.saturating_add(DIRTY_SETTLE_TICKS);
            let spaced = last(o, id).is_none_or(|t| now >= t.saturating_add(DIRTY_COALESCE_TICKS));
            if settled && spaced {
                cands.push(*id);
            }
        }
        for id in &viewed {
            if last(o, id).is_none_or(|t| now >= t.saturating_add(refresh)) {
                cands.push(*id);
            }
        }
        cands.retain(|id| !o.jobs.contains_key(id) && !live.contains(id));
        cands.sort_unstable();
        cands.dedup();
        cands.first().copied()
    })
    .flatten();
    let Some(jar) = pick else {
        return;
    };
    begin(server, cfg, jar, now);
}

/// Starts the capture of `jar` if its area is completely loaded.
fn begin(server: &Server, cfg: &wiaj_core::config::Config, jar: JarId, now: u64) {
    let refresh = ticks(cfg.preview.block_refresh_ticks);
    let was_wanted = state::with_outside(|o| {
        o.last_attempt.insert(jar, now);
        o.dirty.remove(&jar);
        o.wanted.remove(&jar)
    })
    .flatten();
    let record = state::with_repo(|r| r.by_id(jar).cloned()).flatten().filter(JarRecord::placed);
    let Some(rec) = record else {
        state::with_outside(|o| {
            o.last_attempt.remove(&jar);
        });
        return;
    };
    let retry = || {
        // Not loaded: try again a refresh interval later (a few times).
        if let Some(mut w) = was_wanted {
            w.attempts = w.attempts.saturating_add(1);
            if w.attempts < WANTED_MAX_ATTEMPTS {
                w.due = now.saturating_add(refresh);
                state::with_outside(|o| o.wanted.insert(jar, w));
            }
        }
    };
    let Some(world) = crate::worlds::by_key(server, rec.world()) else {
        count_host(1);
        return;
    };
    let min_y = world.get_min_y();
    let params = interior::make_params(cfg, rec.world(), rec.outside_origin(), rec.scale(), rec.outside_assembly(), min_y);
    let radius = params.radius;
    let scale = params.scale;
    let key = params.key;
    let offsets = Arc::clone(&params.offsets);
    let want_light = params.light;
    let mut job = InteriorJob::capture(params, None);
    let layout = Layout {
        world: rec.world().to_owned(),
        origin: rec.outside_origin(),
        radius,
        scale,
        size: [rec.outside_assembly().width(), rec.outside_assembly().height(), rec.outside_assembly().depth()],
        key,
        entries: job.offsets().len().saturating_add(job.floor_len()),
    };
    let mut calls = 2u64;
    for (cx, cz) in job.chunks() {
        calls += 1;
        if !world.is_chunk_loaded(cx, cz) {
            drop(world);
            count_host(calls);
            state::with_outside(|o| o.stats.skipped = o.stats.skipped.saturating_add(1));
            debug!("outside capture of jar {jar} skipped: chunk ({cx}, {cz}) of '{}' is not loaded", rec.world());
            retry();
            return;
        }
    }
    drop(world);
    count_host(calls);
    // What the cache holds now (memory, else the file): an equal read ends without a write —
    // unless the cache has no light yet and light is wanted (an old file, a skipped light stage).
    job.set_prev(lookup(jar, &layout, &offsets).and_then(|(states, light)| (light.is_some() || !want_light).then_some(states)));
    state::with_outside(|o| {
        o.stats.started = o.stats.started.saturating_add(1);
        o.jobs.insert(
            jar,
            CaptureRun {
                job,
                layout,
                started: now,
                ns: 0,
            },
        );
    });
}

/// Reads the running captures under the shared budget; finished ones are stored.
fn step_jobs(server: &Server, budget: &mut Budget, cfg: &wiaj_core::config::Config, now: u64) {
    let ids: Vec<JarId> = state::with_outside(|o| o.jobs.keys().copied().collect()).unwrap_or_default();
    if ids.is_empty() {
        return;
    }
    let starved = state::with_outside(|o| o.starved_ticks).unwrap_or(0);
    let mut run = Run::new(
        budget,
        SHARE,
        u32::try_from(cfg.performance.snapshot_reads_per_tick.max(1024)).unwrap_or(16_384),
        starved,
    );
    let mut loaded: HashMap<(String, i32, i32), bool> = HashMap::new();
    for jar in ids {
        let Some(mut cr) = state::with_outside(|o| o.jobs.remove(&jar)).flatten() else {
            continue;
        };
        let Some(world) = crate::worlds::by_key(server, &cr.layout.world) else {
            count_host(1);
            continue;
        };
        count_host(1);
        // R3, at every resume: the area must still be loaded completely.
        let mut all_loaded = true;
        for (cx, cz) in cr.job.chunks() {
            let ok = *loaded.entry((cr.layout.world.clone(), cx, cz)).or_insert_with(|| {
                count_host(1);
                world.is_chunk_loaded(cx, cz)
            });
            if !ok {
                all_loaded = false;
                break;
            }
        }
        if !all_loaded {
            state::with_outside(|o| o.stats.skipped = o.stats.skipped.saturating_add(1));
            debug!("outside capture of jar {jar} dropped: the area was unloaded while it was read");
            continue;
        }
        let mut reads = 0u64;
        let mut light_reads = 0u64;
        while cr.job.stage() == Stage::Read && run.may_start_unit(budget) {
            let t0 = Instant::now();
            let made = cr.job.read(READ_UNIT, &mut |pos| {
                world.get_block_state_id(BlockPos {
                    x: pos[0],
                    y: pos[1],
                    z: pos[2],
                })
            });
            let made32 = u32::try_from(made).unwrap_or(u32::MAX);
            let ns = u64::try_from(t0.elapsed().as_nanos()).unwrap_or(u64::MAX);
            state::with_scanner(|s| s.read_cost.observe(made32, ns));
            cr.ns = cr.ns.saturating_add(ns);
            run.used(made32);
            reads = reads.saturating_add(made as u64);
        }
        if cr.job.stage() == Stage::Facts {
            // The light plan needs the facts of the states read (host lookups, once per state).
            let missing = state::with_palette(|pl| cr.job.missing_facts(&pl.facts)).unwrap_or_default();
            if !missing.is_empty() {
                count_host(u64::from(palette::ensure_preview_facts(&missing)));
            }
            // Facts -> grid -> light plan (one pure unit; no occlusion is traced by a capture).
            let mut none = OcclusionCache::default();
            state::with_palette(|pl| cr.job.compute(&pl.facts, &mut none, 1));
        }
        while cr.job.stage() == Stage::Light && run.may_start_unit(budget) {
            let t0 = Instant::now();
            let made = cr.job.read_light(READ_UNIT / 2, &mut |pos| read_light(&world, pos));
            let calls = u32::try_from(made.saturating_mul(2)).unwrap_or(u32::MAX);
            let ns = u64::try_from(t0.elapsed().as_nanos()).unwrap_or(u64::MAX);
            state::with_scanner(|s| s.read_cost.observe(calls, ns));
            cr.ns = cr.ns.saturating_add(ns);
            run.used(calls);
            light_reads = light_reads.saturating_add(u64::from(calls));
        }
        drop(world);
        count_host(reads.saturating_add(light_reads));
        if matches!(cr.job.stage(), Stage::Read | Stage::Facts | Stage::Light) {
            state::with_outside(|o| {
                o.jobs.insert(jar, cr);
            });
            continue;
        }
        finish(jar, cr, now);
    }
    let denied = run.denied && !run.scanned_any;
    state::with_outside(|o| o.starved_ticks = if denied { o.starved_ticks.saturating_add(1) } else { 0 });
}

fn finish(jar: JarId, cr: CaptureRun, now: u64) {
    let CaptureRun { job, layout, started, ns } = cr;
    let offsets = Arc::clone(job.offsets());
    let out = job.finish();
    // The content blocks of the area, nearest first (the offsets are in that order); read even
    // when the states are unchanged (a sign edit changes no state).
    let targets: Vec<ContentTarget> = state::with_palette(|pl| {
        offsets
            .iter()
            .zip(out.states.iter())
            .enumerate()
            .filter_map(|(i, (d, s))| {
                let kind = pl.facts.forms.content(*s)?.kind;
                Some(ContentTarget { index: u32::try_from(i).ok()?, d: *d, kind })
            })
            .collect()
    })
    .unwrap_or_default();
    let run = ContentRun {
        key: layout.key,
        world: layout.world.clone(),
        origin: layout.origin,
        targets,
        next: 0,
        records: Vec::new(),
    };
    if out.unchanged {
        state::with_outside(|o| {
            o.stats.unchanged = o.stats.unchanged.saturating_add(1);
            o.stats.last_reads = out.reads as u64;
            o.stats.last_capture_ns = ns;
        });
        debug!("outside capture of jar {jar}: unchanged ({} reads, {} us)", out.reads, ns / 1000);
        state::with_outside(|o| o.contents.insert(jar, run));
        return;
    }
    let outcome = store(jar, layout, out.states, out.light);
    state::with_outside(|o| {
        o.stats.captured = o.stats.captured.saturating_add(1);
        o.stats.last_reads = out.reads as u64;
        o.stats.last_capture_ns = ns;
    });
    debug!(
        "outside capture of jar {jar}: {} reads in {} us over {} tick(s), {outcome:?}",
        out.reads,
        ns / 1000,
        now.saturating_sub(started).saturating_add(1)
    );
    state::with_outside(|o| o.contents.insert(jar, run));
    if outcome == PutOutcome::Stored {
        // A scene that is drawn from the cache (nobody can sample the area live) picks it up.
        interior::mark_dirty(jar);
    }
}

/// Reads the content blocks of finished captures: at most [`MAX_CONTENT_READS_PER_TICK`] block
/// entities per tick, every chunk checked first (R3: an unloaded chunk ends the run, the cache
/// keeps its older records). A finished run replaces the jar's content records.
fn step_contents(server: &Server, budget: &mut Budget) {
    let ids: Vec<JarId> = state::with_outside(|o| {
        let mut v: Vec<JarId> = o.contents.keys().copied().collect();
        v.sort_unstable();
        v
    })
    .unwrap_or_default();
    let mut left = MAX_CONTENT_READS_PER_TICK;
    for jar in ids {
        if left == 0 || !budget.time_left() {
            break;
        }
        let Some(mut run) = state::with_outside(|o| o.contents.remove(&jar)).flatten() else {
            continue;
        };
        let Some(world) = crate::worlds::by_key(server, &run.world) else {
            count_host(1);
            continue;
        };
        let mut calls = 1u64;
        let mut loaded: HashMap<(i32, i32), bool> = HashMap::new();
        let mut gone = false;
        while left > 0 {
            let Some(t) = run.targets.get(run.next).copied() else { break };
            let [x, y, z] = [
                run.origin[0].saturating_add(t.d[0]),
                run.origin[1].saturating_add(t.d[1]),
                run.origin[2].saturating_add(t.d[2]),
            ];
            let ok = *loaded.entry((x >> 4, z >> 4)).or_insert_with(|| {
                calls += 1;
                world.is_chunk_loaded(x >> 4, z >> 4)
            });
            if !ok {
                gone = true;
                break;
            }
            calls += 1;
            left -= 1;
            let parsed = world.get_block_entity_nbt(BlockPos { x, y, z }).and_then(|n| content::parse(t.kind, &n));
            if let Some(c) = parsed {
                run.records.push((t.index, content::encode_record(&c)));
            }
            run.next += 1;
        }
        drop(world);
        count_host(calls);
        if gone {
            debug!("outside content reads of jar {jar} dropped: the area was unloaded");
            continue;
        }
        if run.next < run.targets.len() {
            state::with_outside(|o| o.contents.insert(jar, run));
            continue;
        }
        run.records.sort_by_key(|(i, _)| *i);
        let n = run.records.len();
        note_contents(jar, run.key, Arc::new(run.records));
        debug!("outside content reads of jar {jar}: {n} record(s) of {} block(s)", run.targets.len());
    }
}

// ---------------------------------------------------------------------------------------------
// Selftest support
// ---------------------------------------------------------------------------------------------

/// Stores `states` for `jar` as a live read would and writes the file at once.
pub fn store_for_test(jar: JarId, layout: Layout, states: Vec<u16>) -> PutOutcome {
    let out = store(jar, layout, Arc::new(states), None);
    flush(true);
    out
}

/// `/jar selftest outside_drop`: every placed jar loses its cache (memory and file), so a bot
/// scenario can observe a jar that was never captured. Returns how many jars were handled.
pub fn drop_all_for_test() -> usize {
    let ids: Vec<JarId> = state::with_repo(|r| r.all().filter(|j| j.placed()).map(JarRecord::id).collect()).unwrap_or_default();
    for id in &ids {
        forget(*id);
    }
    ids.len()
}

/// Marks the next corrupt file as intended (see [`OutsideCacheState::expect_corrupt`]).
pub fn expect_corrupt_for_test(on: bool) {
    state::with_outside(|o| o.expect_corrupt = on);
}

/// Drops the in-memory entry of `jar` (the file stays).
pub fn drop_memory_for_test(jar: JarId) {
    state::with_outside(|o| {
        o.cache.remove(jar);
    });
}

/// Whether the file of `jar` exists.
#[must_use]
pub fn file_exists(jar: JarId) -> bool {
    storage::exists(&file_of(jar))
}

/// The path of the file of `jar` relative to the data folder.
#[must_use]
pub fn file_name(jar: JarId) -> String {
    file_of(jar)
}

/// One line for the log: what the cache holds.
pub fn log_summary() {
    let (entries, bytes, st) = state::with_outside(|o| (o.cache.len(), o.cache.memory_bytes(), o.stats)).unwrap_or_default();
    info!(
        "outside cache: {entries} entries, {bytes} bytes; {} captures ({} unchanged, {} skipped), {} writes, {} loads, {} scenes from cache",
        st.captured, st.unchanged, st.skipped, st.writes, st.loads, st.scenes
    );
    info!(
        "SELFTEST INFO outside_cache: last capture {} reads in {} us (read time), last file {} bytes (encode {} us), last load decode {} us, host calls {}",
        st.last_reads,
        st.last_capture_ns / 1000,
        st.last_file_bytes,
        st.last_encode_ns / 1000,
        st.last_decode_ns / 1000,
        st.host_calls
    );
}

/// Block and sky light of a world position (two host calls; an unloaded chunk reads 0 / 0, the
/// callers only read loaded areas).
pub fn read_light(world: &pumpkin_plugin_api::World, pos: [i32; 3]) -> Light {
    let bp = BlockPos {
        x: pos[0],
        y: pos[1],
        z: pos[2],
    };
    Light::new(world.get_block_light(bp), world.get_sky_light(bp))
}
