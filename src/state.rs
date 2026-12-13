//! Global plugin state with independent fine-grained locks.
//!
//! # Lock Ordering (Plan 02 B3 + Plan 03 + Plan 04)
//!
//! To prevent deadlocks whenever more than one lock is ever needed, acquire locks strictly in
//! this order:
//!
//! `repo` -> `sessions` -> `interior` -> `snapshots` -> `scanner` -> `deferred` -> `palette` -> `storage` -> `tick`
//! -> `combine` (the combine table is only ever locked on its own)
//! -> `materialize` (cell materialization bookkeeping; only ever locked on its own, also by the chunk generator)
//! -> `preview` / `mirrors` / `outside` (Plan 09 / 10 and the outside cache; each only ever locked on its own: closures never lock another state)
//! -> `transfer` / `entity_transfer` / `carrier` / `isolation` (Plan 07/08; each is only ever locked on its own)
//! -> `spectators` (Plan 11; only ever locked on its own)
//! -> `back` (Plan 12; only ever locked on its own)
//!
//! `config` is independent and must only be locked long enough to clone or swap the `Arc<Config>`.
//! Prefer taking only one lock at a time.
//!
//! The chunk generator callback (`interior::generator`) takes `repo` briefly, releases it, then
//! `content::generate` takes `snapshots` briefly (copying only the overlapping sections) and
//! releases it before touching `ChunkBuffer`.
//!
//! # Host Re-entrancy Rule (Workflow R2)
//!
//! Closures passed to `with_repo`, `with_sessions`, `with_interior`, `with_snapshots`,
//! `with_scanner`, `with_deferred`, `with_palette`, `with_storage`, `with_tick`, etc.
//! **must NEVER call any Pumpkin host function or perform file I/O** (host calls can synchronously
//! re-enter event handlers or the chunk generator in this plugin). Copy out the small data you
//! need, let the guard drop, then call the host or filesystem.

use std::collections::{BinaryHeap, HashMap, HashSet, VecDeque};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use pumpkin_plugin_api::uuid;
use wiaj_core::config::Config;
use wiaj_core::deferred::Queue as DeferredQueue;
use wiaj_core::holder::HolderTracker;
use wiaj_core::ids::{JarId, PlayerId};
use wiaj_core::pending_ops::PendingOps;
use wiaj_core::preview::Layer;
use wiaj_core::repo::{JarRepository, LayoutConfig};
use wiaj_core::sessions::Sessions;
use wiaj_core::snapshot::{ComposeJob, Snapshot, StateFacts};
use wiaj_core::spectator_recovery::SpectatorRecovery;
use wiaj_core::transfer::Cooldowns;

use crate::combine::PendingOp;
use crate::interior::materialize::MaterializeState;
use crate::preview::{EntityData, InteriorPreview, MirrorState, OutsideCacheState, SceneId, Scene};
use crate::tick::ScheduledJob;

/// Snapshot of an online player's world and pose, refreshed at most once per server tick.
#[derive(Clone, Debug)]
pub struct PlayerSnapshot {
    pub id: PlayerId,
    /// Player name cached for later tick phases (Plan 03 C4).
    #[allow(dead_code)]
    pub name: String,
    pub world_name: String,
    pub pos: [f64; 3],
    pub yaw: f32,
    pub pitch: f32,
}

/// Runtime state for the shared interior world, layout, teleport policy, and env throttling.
#[derive(Debug)]
pub struct InteriorState {
    /// Active interior world name captured at startup (never changed live).
    pub world_name: String,
    /// Active cell layout (`stride`, `gap`, `base_y`) — locked while jars exist.
    pub layout: LayoutConfig,
    /// Whether `layout` has been locked in for the current server run.
    pub layout_initialized: bool,
    /// Registered Pumpkin chunk generator id, once registered.
    pub generator_id: Option<u32>,
    /// True once the interior world exists, generator is attached, and barrier state resolved.
    pub ready: bool,
    /// Whether the one-time `interior.mob-spawning=false` notice has been logged.
    pub mob_spawning_warned: bool,
    /// Last server tick on which `ensure_world` was attempted (retry cadence = 20 ticks).
    pub last_ensure_attempt_tick: Option<u64>,
    /// Plugin-initiated teleports currently in flight (`player -> expiry_tick`).
    pub in_flight_teleports: HashMap<PlayerId, u64>,
    /// Last tick on which `apply_environment` ran for each player (throttled to 100 ticks).
    pub env_applied_tick: HashMap<PlayerId, u64>,
    /// Plan 17: the time and weather set for occupants.
    pub environment: crate::interior::environment::EnvState,
    /// Trips of occupants to teleport allowed worlds (plan 17).
    pub trips: wiaj_core::trip::Trips,
}

impl Default for InteriorState {
    fn default() -> Self {
        let cfg = Config::default();
        Self {
            world_name: cfg.interior.world.clone(),
            layout: LayoutConfig::from_config(&cfg),
            layout_initialized: false,
            generator_id: None,
            ready: false,
            mob_spawning_warned: false,
            last_ensure_attempt_tick: None,
            in_flight_teleports: HashMap::new(),
            env_applied_tick: HashMap::new(),
            environment: crate::interior::environment::EnvState::default(),
            trips: wiaj_core::trip::Trips::default(),
        }
    }
}

/// One cached cell snapshot with LRU and persistence metadata (Plan 04 C1–C2).
#[derive(Debug)]
pub struct CachedSnapshot {
    pub snapshot: Snapshot,
    pub last_access: u64,
    pub last_saved_tick: u64,
    pub force_save: bool,
    /// True only if a `WJS1` snapshot was loaded before its `CellGeo` or barrier id was known;
    /// cleared as soon as the padding-shell strip runs and the snapshot is queued to save as `WJS2`.
    pub needs_strip: bool,
}

/// An in-flight incremental snapshot composition job (Plan 04 E6).
#[derive(Debug)]
pub struct ActiveComposeJob {
    pub target_cell: i32,
    pub token: u64,
    pub job: ComposeJob,
}

/// In-memory LRU snapshot cache and active composition job queue (Plan 04 C1, E6).
#[derive(Debug, Default)]
pub struct SnapshotCacheState {
    pub entries: HashMap<i32, CachedSnapshot>,
    /// Cells currently being read from disk outside the lock to prevent double loads.
    pub loading: HashSet<i32>,
    pub access_clock: u64,
    pub compose_jobs: Vec<ActiveComposeJob>,
    pub next_compose_token: u64,
}

/// Per-jar incremental scan cursor and hot-section queue (Plan 04 D1–D4).
#[derive(Debug, Default)]
pub struct JarScanCursor {
    /// Section being scanned row by row over several units / ticks (resumed where it stopped).
    pub partial: Option<PartialSection>,
    pub section_idx: usize,
    pub hot: VecDeque<[i16; 3]>,
    pub hot_set: HashSet<[i16; 3]>,
    /// Sections an event queued, due for a second look (plan 18 3.4 rule 2: the place event
    /// fires before the block is written).
    pub recheck: wiaj_core::hot_sections::RecheckQueue,
    pub pending_be: VecDeque<[i32; 3]>,
    /// A section changed since the round-robin pass began (plan 13 F quiet backoff).
    pub pass_changed: bool,
    /// Consecutive complete round-robin passes without any change.
    pub quiet_passes: u32,
    /// The round-robin pass does not start another section before this tick; hot (edited)
    /// sections and a section in progress are never delayed.
    pub next_pass_tick: u64,
}

/// A section scan in progress: rows `0..next_row` are in `states` (Workflow R4: the scanner never
/// spends more than its slice of the tick budget, it resumes next tick).
#[derive(Debug)]
pub struct PartialSection {
    pub key: [i16; 3],
    pub next_row: usize,
    pub states: Vec<u16>,
    pub be_positions: Vec<[i32; 3]>,
}

/// Occupied-jar tracking and scan cursors for the interior scanner (Plan 04 D1–D7).
#[derive(Debug, Default)]
pub struct ScannerState {
    pub occupied_jars: HashSet<JarId>,
    pub occupied_cells: HashSet<i32>,
    pub cursors: HashMap<JarId, JarScanCursor>,
    pub round_robin: usize,
    pub last_tick_reads: u32,
    /// Measured host cost of a block read (derives the per-tick read allowance).
    pub read_cost: wiaj_core::scan_budget::ReadCost,
    /// Consecutive ticks on which the scanner could not afford a single unit of work.
    pub starved_ticks: u32,
}

/// Persistent deferred-action queue and probe cursor (Plan 04 E2–E5).
#[derive(Debug)]
pub struct DeferredState {
    pub queue: DeferredQueue,
    pub probe_cursor: usize,
    pub cached_view_distance: Option<(u64, i32)>,
    pub last_probe_count: u32,
    /// Plan 16 C1: tick at which this run took each force ticket recorded in the queue. A recorded
    /// ticket missing here was left by an earlier run.
    pub ticket_taken: HashMap<(String, i32, i32), u64>,
    /// Plan 16 C1: a chunk is not force-loaded again before this tick (not generated, did not
    /// load in time, or an action asked for a retry).
    pub ticket_retry_after: HashMap<(String, i32, i32), u64>,
    /// Plan 16 C1: ticket chunks already seen loaded once; they are served on the next probe,
    /// after the world tick moved their block entities in (`world/mod.rs` `update_active_chunks`).
    pub ticket_seen_loaded: HashSet<(String, i32, i32)>,
}

impl Default for DeferredState {
    fn default() -> Self {
        Self {
            queue: DeferredQueue::new(),
            probe_cursor: 0,
            cached_view_distance: None,
            last_probe_count: 0,
            ticket_taken: HashMap::new(),
            ticket_retry_after: HashMap::new(),
            ticket_seen_loaded: HashSet::new(),
        }
    }
}

/// Lazy host block-state palette and [`StateFacts`] caches (Plan 04 B1).
#[derive(Debug, Default)]
pub struct PaletteState {
    pub id_to_str: HashMap<u16, Option<String>>,
    pub str_to_id: HashMap<String, Option<u16>>,
    pub valid_prop_keys: HashMap<String, Vec<String>>,
    pub facts: StateFacts,
}

/// Persistent storage debounce and error rate-limiting state.
#[derive(Debug, Default)]
pub struct StorageState {
    /// Server tick when `jars.json` was last successfully written.
    pub last_save_tick: u64,
    /// Server tick when a `jars.json` save error was last logged (rate-limited to once per 200 ticks).
    pub last_save_error_log_tick: Option<u64>,
    /// Server tick when `sessions.json` was last successfully written.
    pub last_sessions_save_tick: u64,
    /// Server tick when a `sessions.json` save error was last logged (rate-limited to once per 200 ticks).
    pub last_sessions_error_log_tick: Option<u64>,
    /// Server tick when `deferred.json` was last successfully written.
    pub last_deferred_save_tick: u64,
    /// Server tick when a `deferred.json` save error was last logged (rate-limited to once per 200 ticks).
    pub last_deferred_error_log_tick: Option<u64>,
}

/// Scheduler, delayed-job queue, per-tick player snapshot cache, and overrun accounting state.
#[derive(Debug)]
pub struct TickState {
    /// Registered repeating tick task id (cancelled in `on_unload`).
    pub task_id: Option<u32>,
    /// Min-heap (via reversed `Ord`) of delayed jobs keyed by `(due_tick, sequence)`.
    pub jobs: BinaryHeap<ScheduledJob>,
    /// Monotonic sequence number for deterministic FIFO ordering of jobs due on the same tick.
    pub next_job_seq: u64,
    /// Tick number on which `players_cache` was populated.
    pub players_cache_tick: Option<u64>,
    /// Online player snapshots shared across tick phases within a single tick.
    pub players_cache: Vec<PlayerSnapshot>,
    /// Exponential moving average of tick wall-clock duration in milliseconds.
    pub ema_millis: f64,
    /// Whether the EMA has received its first sample.
    pub ema_initialized: bool,
    /// Total number of ticks whose wall-clock duration exceeded the configured budget.
    pub overrun_ticks: u64,
    /// Last tick on which an overrun warning was logged (rate-limited to once per 600 ticks).
    pub last_overrun_warn_tick: Option<u64>,
    /// Per-phase wall-clock accumulators since the last `/jar selftest` report.
    pub phase_times: wiaj_core::phase_times::PhaseTimes,
    /// Nanoseconds of the running tick spent in designed budget exceptions (the synchronous D5
    /// final pass, see `scanner::final_pass_for_jar`); excluded from the overrun accounting.
    /// Reset at the start of every tick.
    pub exempt_ns: u64,
    /// Final passes since the last report: count, total and maximum nanoseconds.
    pub final_pass_count: u32,
    pub final_pass_ns: u64,
    pub final_pass_max_ns: u64,
}

impl Default for TickState {
    fn default() -> Self {
        Self {
            task_id: None,
            jobs: BinaryHeap::new(),
            next_job_seq: 0,
            players_cache_tick: None,
            players_cache: Vec::new(),
            ema_millis: 0.0,
            ema_initialized: false,
            overrun_ticks: 0,
            last_overrun_warn_tick: None,
            phase_times: wiaj_core::phase_times::PhaseTimes::new(crate::tick::PHASE_COUNT),
            exempt_ns: 0,
            final_pass_count: 0,
            final_pass_ns: 0,
            final_pass_max_ns: 0,
        }
    }
}

/// Cross-plan hook state (Plan 05 A: combination reservation set).
#[derive(Debug, Default)]
pub struct HooksState {
    pub reserved: HashSet<JarId>,
}

/// In-flight combinations / detachments and relocating cells (Plan 06 A2, C2).
#[derive(Debug, Default)]
pub struct CombineState {
    /// Monotonic operation id source.
    pub next_op: u64,
    /// Pending operations by operation id.
    pub ops: HashMap<u64, PendingOp>,
    /// Compose-job token -> operation id.
    pub token_to_op: HashMap<u64, u64>,
    /// Compose tokens of aborted operations (their `ComposeDone` only frees the orphan snapshot).
    pub aborted_tokens: HashSet<u64>,
    /// Old (abandoned) cells whose occupants are being relocated: `old cell -> operation id`.
    /// The session sync must not drop players standing in these cells (Plan 06 C2).
    pub relocating: HashMap<i32, u64>,
    /// Journal of operations in flight, mirrored to `pending_ops.json` (Plan 07 F).
    pub journal: PendingOps,
}

/// Temporary plugin blocks (`crate::drop`).
#[derive(Debug, Default)]
pub struct DropState {
    /// `(world name, block position)` of temporary plugin blocks currently placed (the selftest's
    /// scratch barrel; the item drop used one per drop up to 1.2.0). Our own handlers, the
    /// integrity sweep and the interior scanner ignore these positions.
    pub in_flight: HashSet<(String, [i32; 3])>,
}

/// Per-player interact deduplication and integrity sweep cursor (Plan 05 E–F; the rename poll moved
/// into the carrier scan in Plan 07 C1).
#[derive(Debug, Default)]
pub struct ListenerState {
    /// Last handled right-click-block `(tick, cancelled)` per player (Plan 05 E1).
    pub interact_dedupe: HashMap<PlayerId, (u64, bool)>,
    /// Positions probed this tick (plan 18 3.4 rule 3: one probe per position per tick, a click
    /// fires the event up to four times): `(tick, positions)`.
    pub probed: (u64, Vec<[i32; 3]>),
    /// Round-robin cursor into `sweep_ids` for the periodic glass integrity sweep (Plan 05 F3).
    pub integrity_cursor: usize,
    /// Placed jar ids of the current integrity-sweep cycle (refilled when exhausted).
    pub sweep_ids: Vec<JarId>,
    /// Jars whose glass was just broken by a player: `jar -> tick`; the sweep skips them until
    /// the `AfterBreak` job ran (Plan 05 D1/F3).
    pub pending_breaks: HashMap<JarId, u64>,
}

/// Occupant-lore refresh request queue and per-jar throttle state (Plan 05 G).
#[derive(Debug, Default)]
pub struct LoreState {
    /// Jars awaiting an occupant-lore refresh across online player inventories.
    pub pending: VecDeque<JarId>,
    /// O(1) membership index mirroring `pending`.
    pub pending_set: HashSet<JarId>,
    /// Last tick each jar's refresh was initiated (throttled to at most once per 20 ticks).
    pub last_refresh_tick: HashMap<JarId, u64>,
    /// Active multi-tick refresh batch: `(jars_and_names, next_player_index)`.
    pub active_batch: Option<(HashMap<JarId, Vec<String>>, usize)>,
}

/// Walk-through polling state (Plan 07 B): previous positions, cooldowns, deferred velocities.
#[derive(Debug, Default)]
pub struct TransferState {
    /// Previous tick's `(world name, position)` per candidate-capable player (spec03 §B.5
    /// `previousLocation`); only kept while jars with portals or occupants exist.
    pub prev: HashMap<PlayerId, (String, [f64; 3])>,
    /// 5-tick transfer cooldown keyed by player (spec03 §B.10).
    pub cooldowns: Cooldowns<PlayerId>,
    /// Velocity to re-apply after a cross-world transfer: `player -> (due tick, velocity)`.
    pub pending_velocity: HashMap<PlayerId, (u64, [f64; 3])>,
}

/// Item entity and non-player entity transfers (Plan 08; items: plan 16 phase 4).
#[derive(Default)]
pub struct EntityTransferState {
    /// Previous position of item entities seen at a door: `entity id -> (world, position, tick)`
    /// (spec03 §B.5 `previousItemLocations`).
    pub item_prev: HashMap<u32, (String, [f64; 3], u64)>,
    /// 5-tick transfer cooldown keyed by entity id (mobs and re-created items).
    pub cooldowns: Cooldowns<u32>,
    /// Previous position of mobs seen near a door: `entity id -> (world, position, tick)`.
    pub mob_prev: HashMap<u32, (String, [f64; 3], u64)>,
    /// Last tick the mob discovery ran.
    pub last_mob_tick: u64,
    /// Host calls made by the most recent item phase run (diagnostics / selftest).
    pub last_item_calls: u32,
    /// Host calls made by the most recent mob phase run (diagnostics / selftest).
    pub last_mob_calls: u32,
}

impl std::fmt::Debug for EntityTransferState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("EntityTransferState")
            .field("item_prev", &self.item_prev.len())
            .field("mob_prev", &self.mob_prev.len())
            .finish_non_exhaustive()
    }
}

/// Jar location scan bookkeeping (Plan 07 C1).
#[derive(Debug, Default)]
pub struct CarrierState {
    /// Entity id -> player, so the pickup event (which only carries the picker's entity id) can
    /// be mapped to a player without a host call.
    pub entity_players: HashMap<u32, PlayerId>,
    /// Last player visited by the round-robin scan.
    pub scan_last: Option<PlayerId>,
    /// Visits per player (the ender chest is read on every 5th visit).
    pub visits: HashMap<PlayerId, u32>,
    /// Last tick the round-robin scan ran.
    pub last_scan_tick: u64,
    /// Last-holder state machine (plan 12 A), fed by the same scan; memory-only like Java's.
    pub holders: HolderTracker,
}

/// How long a player has been in the interior world outside every jar (Plan 07 E).
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum OutsideState {
    /// Counting since this tick.
    Since(u64),
    /// Exempt (creative / spectator admin); stays so until they are inside a jar again.
    Exempt,
}

/// Teleport / respawn isolation bookkeeping (Plan 07 D, E).
#[derive(Debug, Default)]
pub struct IsolationState {
    /// Jar a player died in, consumed by the next respawn (spec03 §A.17 `deathJars`).
    pub death_jars: HashMap<PlayerId, JarId>,
    /// Respawns being handled: `player -> (expiry tick, target jar or None for "leave")`.
    pub respawning: HashMap<PlayerId, (u64, Option<JarId>)>,
    /// Players in the interior world outside every jar.
    pub outside: HashMap<PlayerId, OutsideState>,
    /// Players seen inside a jar by the session sync in this run.
    pub seen_inside: HashSet<PlayerId>,
    /// Occupants pulled back from under their jar: `player -> tick of the last rescue`.
    pub void_rescues: HashMap<PlayerId, u64>,
}

/// Exterior-preview runtime state (Plan 09): the virtual display layer, the scenes, and the small
/// per-viewer bookkeeping tables. Everything is empty (and unallocated) while nobody is near a jar.
#[derive(Debug, Default)]
pub struct PreviewState {
    /// Virtual entities, per-viewer shown state and the packet outbox.
    pub layer: Layer<PlayerId, SceneId, EntityData>,
    /// One scene per placed jar that currently has an exterior viewer.
    pub scenes: HashMap<JarId, Scene>,
    /// Players that are candidate viewers: `player -> first tick seen` (a viewer is shown the
    /// scene one viewer-tick after it became a candidate, so a joining client is never sent
    /// entities before it finished loading).
    pub candidates: HashMap<PlayerId, u64>,
    /// The same for the interior view (first tick an occupant was seen). Separate from
    /// `candidates`: each viewer pass prunes its own map to its own candidates, and a shared map
    /// made the two passes erase each other's entries, so with somebody inside any jar a player
    /// outside was never shown a miniature again (and the other way round).
    pub interior_candidates: HashMap<PlayerId, u64>,
    /// Players that must not be shown anything before this tick (respawn / world change).
    pub quiet_until: HashMap<PlayerId, u64>,
    /// Java check memo: `true` = Java player, `false` = Bedrock (never a viewer).
    pub java: HashMap<PlayerId, bool>,
    /// Tick of the last viewer pass.
    pub last_viewer_tick: u64,
    /// Host calls made by the preview phases (`get_player_by_uuid`, `send_packet`, block-state
    /// lookups); the selftest asserts that it does not move while nobody can see a jar.
    pub host_calls: u64,
    /// Packets sent by the preview phases.
    pub packets_sent: u64,
    /// Packets sent by the most recent send pass.
    pub last_send_packets: u32,
    /// Interior scenes (the outside world seen from inside, plan 10).
    pub interior: InteriorPreview,
}

impl PreviewState {
    /// Whether the preview holds no scene, entity, viewer state or queued packet.
    #[must_use]
    pub fn is_idle(&self) -> bool {
        self.scenes.is_empty()
            && self.interior.is_idle()
            && self.layer.is_idle()
            && self.candidates.is_empty()
            && self.interior_candidates.is_empty()
            && self.quiet_until.is_empty()
    }
}

/// A failed restore that is retried (spec03 §C.5 step 2: "retried every tick until it succeeds").
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct RestoreRetry {
    /// Failed attempts so far.
    pub attempts: u32,
    /// Tick of the last attempt.
    pub last: u64,
}

/// Spectator service state (Plan 11, spec03 Part C). Every field is empty while nobody spectates,
/// and the tick phase returns after one `is_empty` check then.
#[derive(Debug, Default)]
pub struct SpectatorState {
    /// Persisted recoveries (`spectators.json`), one per player in (or recovering from) spectator
    /// mode. Java: `recoveries`.
    pub recoveries: HashMap<PlayerId, SpectatorRecovery>,
    /// Players whose spectating this run started (or resumed): the tick drives them. A recovery
    /// without an `active` entry belongs to an offline player or a rejoined one. Java: `active`.
    pub active: HashSet<PlayerId>,
    /// `INSPECT_JAR` grace limit per player (plugin tick). Java: `validationAfter`.
    pub validation_after: HashMap<PlayerId, u64>,
    /// `(own entity id, carrier entity id)` per `FOLLOW_CARRIER` spectator: the camera target and
    /// the "camera is not attached" id, so the per-tick camera check needs no extra host call.
    pub eids: HashMap<PlayerId, (u32, u32)>,
    /// Players that must be restored by the tick (join with a recovery, a failed restore).
    pub restoring: HashMap<PlayerId, RestoreRetry>,
    /// Players whose sneak was seen: their restore job is queued, the camera is not re-latched.
    pub sneak_pending: HashSet<PlayerId>,
    /// Last tick of the (expensive) world-mismatch repair per follow spectator.
    pub last_repair: HashMap<PlayerId, u64>,
    /// Host calls made by the spectator tick phase (the selftest asserts it stays at 0 while
    /// nobody spectates).
    pub host_calls: u64,
    /// Most host calls one spectator cost in a steady-state tick since the last report.
    pub steady_max: u64,
}

/// One open `/jar back` menu (plan 12 C). Click events carry no GUI identity, so the menu a player
/// has open is remembered here: set when the menu is opened, cleared on close / quit / when a click
/// shows the player is no longer in it.
#[derive(Clone, Debug)]
pub struct BackMenu {
    /// Zero-based page shown.
    pub page: usize,
    /// The jars of the page in slot order (`slots[i]` is the jar in window slot `i`).
    pub jars: Vec<JarId>,
    /// Number of jars of the whole list when the page was built (decides the arrows).
    pub total: usize,
    /// Tick the menu was opened.
    pub opened_tick: u64,
    /// A click was accepted and its job is queued: further clicks are swallowed until the job
    /// replaces the menu (one recall per click, however fast the player clicks).
    pub busy: bool,
}

/// State of the `/jar back` service (plan 12 C): the menu every player currently has open.
#[derive(Debug, Default)]
pub struct BackState {
    /// Open menus by player.
    pub open: HashMap<PlayerId, BackMenu>,
}

struct State {
    data_folder: String,
    config: Mutex<Arc<Config>>,
    repo: Mutex<JarRepository>,
    sessions: Mutex<Sessions>,
    interior: Mutex<InteriorState>,
    snapshots: Mutex<SnapshotCacheState>,
    scanner: Mutex<ScannerState>,
    deferred: Mutex<DeferredState>,
    palette: Mutex<PaletteState>,
    storage: Mutex<StorageState>,
    tick: Mutex<TickState>,
    hooks: Mutex<HooksState>,
    drop: Mutex<DropState>,
    listener: Mutex<ListenerState>,
    lore: Mutex<LoreState>,
    combine: Mutex<CombineState>,
    materialize: Mutex<MaterializeState>,
    transfer: Mutex<TransferState>,
    entity_transfer: Mutex<EntityTransferState>,
    carrier: Mutex<CarrierState>,
    isolation: Mutex<IsolationState>,
    preview: Mutex<PreviewState>,
    outside: Mutex<OutsideCacheState>,
    mirrors: Mutex<MirrorState>,
    spectators: Mutex<SpectatorState>,
    back: Mutex<BackState>,
    current_tick: AtomicU64,
}

static STATE: OnceLock<State> = OnceLock::new();

/// Initializes the global plugin state once in `on_load`.
pub fn init(data_folder: String) -> Result<(), String> {
    let state = State {
        data_folder,
        config: Mutex::new(Arc::new(Config::default())),
        repo: Mutex::new(JarRepository::empty()),
        sessions: Mutex::new(Sessions::new()),
        interior: Mutex::new(InteriorState::default()),
        snapshots: Mutex::new(SnapshotCacheState::default()),
        scanner: Mutex::new(ScannerState::default()),
        deferred: Mutex::new(DeferredState::default()),
        palette: Mutex::new(PaletteState::default()),
        storage: Mutex::new(StorageState::default()),
        tick: Mutex::new(TickState::default()),
        hooks: Mutex::new(HooksState::default()),
        drop: Mutex::new(DropState::default()),
        listener: Mutex::new(ListenerState::default()),
        lore: Mutex::new(LoreState::default()),
        combine: Mutex::new(CombineState::default()),
        materialize: Mutex::new(MaterializeState::default()),
        transfer: Mutex::new(TransferState::default()),
        entity_transfer: Mutex::new(EntityTransferState::default()),
        carrier: Mutex::new(CarrierState::default()),
        isolation: Mutex::new(IsolationState::default()),
        preview: Mutex::new(PreviewState::default()),
        outside: Mutex::new(OutsideCacheState::default()),
        mirrors: Mutex::new(MirrorState::default()),
        spectators: Mutex::new(SpectatorState::default()),
        back: Mutex::new(BackState::default()),
        current_tick: AtomicU64::new(0),
    };
    STATE
        .set(state)
        .map_err(|_| "WorldInAJar global state was already initialized".to_owned())
}

/// Returns the plugin's WASI data folder path, or `""` if state is uninitialized.
#[must_use]
pub fn data_folder() -> &'static str {
    STATE.get().map_or("", |s| s.data_folder.as_str())
}

/// Returns a cheap `Arc` clone of the current configuration and drops the lock immediately.
#[must_use]
pub fn config() -> Arc<Config> {
    STATE.get().map_or_else(
        || Arc::new(Config::default()),
        |s| {
            let guard = s.config.lock().unwrap_or_else(|e| e.into_inner());
            Arc::clone(&guard)
        },
    )
}

/// Replaces the current configuration atomically.
pub fn set_config(cfg: Config) {
    if let Some(s) = STATE.get() {
        let mut guard = s.config.lock().unwrap_or_else(|e| e.into_inner());
        *guard = Arc::new(cfg);
    }
}

/// Runs `f` with exclusive access to [`JarRepository`].
///
/// **Contract (R2):** `f` must NOT call any Pumpkin host function.
pub fn with_repo<R>(f: impl FnOnce(&mut JarRepository) -> R) -> Option<R> {
    let s = STATE.get()?;
    let mut guard = s.repo.lock().unwrap_or_else(|e| e.into_inner());
    Some(f(&mut guard))
}

/// Runs `f` with exclusive access to [`Sessions`].
///
/// **Contract (R2):** `f` must NOT call any Pumpkin host function.
pub fn with_sessions<R>(f: impl FnOnce(&mut Sessions) -> R) -> Option<R> {
    let s = STATE.get()?;
    let mut guard = s.sessions.lock().unwrap_or_else(|e| e.into_inner());
    Some(f(&mut guard))
}

/// Runs `f` with exclusive access to [`InteriorState`].
///
/// **Contract (R2):** `f` must NOT call any Pumpkin host function.
pub fn with_interior<R>(f: impl FnOnce(&mut InteriorState) -> R) -> Option<R> {
    let s = STATE.get()?;
    let mut guard = s.interior.lock().unwrap_or_else(|e| e.into_inner());
    Some(f(&mut guard))
}

/// Runs `f` with exclusive access to [`SnapshotCacheState`].
///
/// **Contract (R2):** `f` must NOT call any Pumpkin host function or perform file I/O.
pub fn with_snapshots<R>(f: impl FnOnce(&mut SnapshotCacheState) -> R) -> Option<R> {
    let s = STATE.get()?;
    let mut guard = s.snapshots.lock().unwrap_or_else(|e| e.into_inner());
    Some(f(&mut guard))
}

/// Runs `f` with `Some(&mut SnapshotCacheState)` if initialized, or `None` otherwise.
///
/// **Contract (R2):** `f` must NOT call any Pumpkin host function or perform file I/O.
pub fn with_snapshots_opt<R>(f: impl FnOnce(Option<&mut SnapshotCacheState>) -> R) -> R {
    match STATE.get() {
        Some(s) => {
            let mut guard = s.snapshots.lock().unwrap_or_else(|e| e.into_inner());
            f(Some(&mut guard))
        }
        None => f(None),
    }
}

/// Runs `f` with exclusive access to [`ScannerState`].
///
/// **Contract (R2):** `f` must NOT call any Pumpkin host function.
pub fn with_scanner<R>(f: impl FnOnce(&mut ScannerState) -> R) -> Option<R> {
    let s = STATE.get()?;
    let mut guard = s.scanner.lock().unwrap_or_else(|e| e.into_inner());
    Some(f(&mut guard))
}

/// Runs `f` with exclusive access to [`DeferredState`].
///
/// **Contract (R2):** `f` must NOT call any Pumpkin host function.
pub fn with_deferred<R>(f: impl FnOnce(&mut DeferredState) -> R) -> Option<R> {
    let s = STATE.get()?;
    let mut guard = s.deferred.lock().unwrap_or_else(|e| e.into_inner());
    Some(f(&mut guard))
}

/// Runs `f` with exclusive access to the cell materialization state (only ever locked on its own).
///
/// **Contract (R2):** `f` must NOT call any Pumpkin host function or perform file I/O.
pub fn with_materialize<R>(f: impl FnOnce(&mut MaterializeState) -> R) -> Option<R> {
    let s = STATE.get()?;
    let mut guard = s.materialize.lock().unwrap_or_else(|e| e.into_inner());
    Some(f(&mut guard))
}

/// Runs `f` with exclusive access to [`PaletteState`].
///
/// **Contract (R2):** `f` must NOT call any Pumpkin host function.
pub fn with_palette<R>(f: impl FnOnce(&mut PaletteState) -> R) -> Option<R> {
    let s = STATE.get()?;
    let mut guard = s.palette.lock().unwrap_or_else(|e| e.into_inner());
    Some(f(&mut guard))
}

/// Runs `f` with exclusive access to [`StorageState`].
///
/// **Contract (R2):** `f` must NOT call any Pumpkin host function.
pub fn with_storage<R>(f: impl FnOnce(&mut StorageState) -> R) -> Option<R> {
    let s = STATE.get()?;
    let mut guard = s.storage.lock().unwrap_or_else(|e| e.into_inner());
    Some(f(&mut guard))
}

/// Runs `f` with exclusive access to [`TickState`].
///
/// **Contract (R2):** `f` must NOT call any Pumpkin host function.
pub fn with_tick<R>(f: impl FnOnce(&mut TickState) -> R) -> Option<R> {
    let s = STATE.get()?;
    let mut guard = s.tick.lock().unwrap_or_else(|e| e.into_inner());
    Some(f(&mut guard))
}

/// Runs `f` with exclusive access to [`HooksState`].
///
/// **Contract (R2):** `f` must NOT call any Pumpkin host function.
pub fn with_hooks<R>(f: impl FnOnce(&mut HooksState) -> R) -> Option<R> {
    let s = STATE.get()?;
    let mut guard = s.hooks.lock().unwrap_or_else(|e| e.into_inner());
    Some(f(&mut guard))
}

/// Runs `f` with exclusive access to [`DropState`].
///
/// **Contract (R2):** `f` must NOT call any Pumpkin host function.
pub fn with_drop<R>(f: impl FnOnce(&mut DropState) -> R) -> Option<R> {
    let s = STATE.get()?;
    let mut guard = s.drop.lock().unwrap_or_else(|e| e.into_inner());
    Some(f(&mut guard))
}

/// Runs `f` with exclusive access to [`ListenerState`].
///
/// **Contract (R2):** `f` must NOT call any Pumpkin host function.
pub fn with_listener<R>(f: impl FnOnce(&mut ListenerState) -> R) -> Option<R> {
    let s = STATE.get()?;
    let mut guard = s.listener.lock().unwrap_or_else(|e| e.into_inner());
    Some(f(&mut guard))
}

/// Runs `f` with exclusive access to [`LoreState`].
///
/// **Contract (R2):** `f` must NOT call any Pumpkin host function.
pub fn with_lore<R>(f: impl FnOnce(&mut LoreState) -> R) -> Option<R> {
    let s = STATE.get()?;
    let mut guard = s.lore.lock().unwrap_or_else(|e| e.into_inner());
    Some(f(&mut guard))
}

/// Runs `f` with exclusive access to [`CombineState`].
///
/// **Contract (R2):** `f` must NOT call any Pumpkin host function.
pub fn with_combine<R>(f: impl FnOnce(&mut CombineState) -> R) -> Option<R> {
    let s = STATE.get()?;
    let mut guard = s.combine.lock().unwrap_or_else(|e| e.into_inner());
    Some(f(&mut guard))
}

/// Runs `f` with exclusive access to [`TransferState`].
///
/// **Contract (R2):** `f` must NOT call any Pumpkin host function.
pub fn with_transfer<R>(f: impl FnOnce(&mut TransferState) -> R) -> Option<R> {
    let s = STATE.get()?;
    let mut guard = s.transfer.lock().unwrap_or_else(|e| e.into_inner());
    Some(f(&mut guard))
}

/// Runs `f` with exclusive access to [`EntityTransferState`] (Plan 08).
///
/// **Contract (R2):** `f` must NOT call any Pumpkin host function (dropping an `ItemStack`
/// handle is a host call: take handles out of the closure before dropping them).
pub fn with_entity_transfer<R>(f: impl FnOnce(&mut EntityTransferState) -> R) -> Option<R> {
    let s = STATE.get()?;
    let mut guard = s.entity_transfer.lock().unwrap_or_else(|e| e.into_inner());
    Some(f(&mut guard))
}

/// Runs `f` with exclusive access to [`CarrierState`].
///
/// **Contract (R2):** `f` must NOT call any Pumpkin host function.
pub fn with_carrier<R>(f: impl FnOnce(&mut CarrierState) -> R) -> Option<R> {
    let s = STATE.get()?;
    let mut guard = s.carrier.lock().unwrap_or_else(|e| e.into_inner());
    Some(f(&mut guard))
}

/// Runs `f` with exclusive access to [`IsolationState`].
///
/// **Contract (R2):** `f` must NOT call any Pumpkin host function.
pub fn with_isolation<R>(f: impl FnOnce(&mut IsolationState) -> R) -> Option<R> {
    let s = STATE.get()?;
    let mut guard = s.isolation.lock().unwrap_or_else(|e| e.into_inner());
    Some(f(&mut guard))
}

/// Runs `f` with exclusive access to [`PreviewState`] (Plan 09).
///
/// **Contract (R2):** `f` must NOT call any Pumpkin host function or lock another state.
pub fn with_preview<R>(f: impl FnOnce(&mut PreviewState) -> R) -> Option<R> {
    let s = STATE.get()?;
    let mut guard = s.preview.lock().unwrap_or_else(|e| e.into_inner());
    Some(f(&mut guard))
}

/// Runs `f` with exclusive access to [`OutsideCacheState`] (the persisted outside cache).
///
/// **Contract (R2):** `f` must NOT call any Pumpkin host function, perform file I/O or lock
/// another state.
pub fn with_outside<R>(f: impl FnOnce(&mut OutsideCacheState) -> R) -> Option<R> {
    let s = STATE.get()?;
    let mut guard = s.outside.lock().unwrap_or_else(|e| e.into_inner());
    Some(f(&mut guard))
}

/// Runs `f` with exclusive access to [`MirrorState`] (Plan 10).
///
/// **Contract (R2):** `f` must NOT call any Pumpkin host function or lock another state.
pub fn with_mirrors<R>(f: impl FnOnce(&mut MirrorState) -> R) -> Option<R> {
    let s = STATE.get()?;
    let mut guard = s.mirrors.lock().unwrap_or_else(|e| e.into_inner());
    Some(f(&mut guard))
}

/// Runs `f` with exclusive access to [`SpectatorState`] (Plan 11).
///
/// **Contract (R2):** `f` must NOT call any Pumpkin host function or file I/O.
pub fn with_spectators<R>(f: impl FnOnce(&mut SpectatorState) -> R) -> Option<R> {
    let s = STATE.get()?;
    let mut guard = s.spectators.lock().unwrap_or_else(|e| e.into_inner());
    Some(f(&mut guard))
}

/// Runs `f` with exclusive access to [`BackState`] (Plan 12).
///
/// **Contract (R2):** `f` must NOT call any Pumpkin host function or lock another state.
pub fn with_back<R>(f: impl FnOnce(&mut BackState) -> R) -> Option<R> {
    let s = STATE.get()?;
    let mut guard = s.back.lock().unwrap_or_else(|e| e.into_inner());
    Some(f(&mut guard))
}

/// Returns the current plugin tick counter.
#[must_use]
pub fn current_tick() -> u64 {
    STATE
        .get()
        .map_or(0, |s| s.current_tick.load(Ordering::Relaxed))
}

/// Advances the plugin tick counter by 1 and returns the new value.
pub fn increment_tick() -> u64 {
    STATE
        .get()
        .map_or(0, |s| s.current_tick.fetch_add(1, Ordering::Relaxed) + 1)
}

/// Converts a Pumpkin WIT [`uuid::Uuid`] to a [`PlayerId`].
#[must_use]
pub fn player_id_from_uuid(id: uuid::Uuid) -> PlayerId {
    PlayerId::from_u128((u128::from(id.high) << 64) | u128::from(id.low))
}

/// Converts the 128 bits of a UUID to a Pumpkin WIT [`uuid::Uuid`].
#[must_use]
pub fn wit_uuid(bits: u128) -> uuid::Uuid {
    #[allow(clippy::cast_possible_truncation)]
    uuid::Uuid {
        high: (bits >> 64) as u64,
        low: bits as u64,
    }
}

/// Converts a [`PlayerId`] to a Pumpkin WIT [`uuid::Uuid`].
#[must_use]
pub fn uuid_from_player_id(id: PlayerId) -> uuid::Uuid {
    let bits = id.as_u128();
    uuid::Uuid {
        high: (bits >> 64) as u64,
        low: bits as u64,
    }
}

/// Converts a Pumpkin WIT [`uuid::Uuid`] to a [`JarId`].
#[must_use]
pub fn jar_id_from_uuid(id: uuid::Uuid) -> JarId {
    JarId::from_u128((u128::from(id.high) << 64) | u128::from(id.low))
}

/// Generates a new random v4 [`JarId`] using the host UUID generator.
#[must_use]
pub fn random_jar_id() -> JarId {
    jar_id_from_uuid(uuid::generate())
}
