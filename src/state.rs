//! Global plugin state with independent fine-grained locks.
//!
//! # Lock Ordering (Plan B3)
//!
//! To prevent deadlocks whenever more than one lock is ever needed, acquire locks strictly in
//! this order:
//!
//! `repo` -> `storage` -> `tick`
//!
//! `config` is independent and must only be locked long enough to clone or swap the `Arc<Config>`.
//! Prefer taking only one lock at a time.
//!
//! # Host Re-entrancy Rule (Workflow R2)
//!
//! Closures passed to `with_repo`, `with_storage`, `with_tick`, etc. **must NEVER call any
//! Pumpkin host function** (host calls can synchronously re-enter event handlers in this plugin).
//! Copy out the small data you need, let the guard drop, then call the host.

use std::collections::BinaryHeap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use pumpkin_plugin_api::uuid;
use wiaj_core::config::Config;
use wiaj_core::ids::{JarId, PlayerId};
use wiaj_core::repo::JarRepository;

use crate::tick::ScheduledJob;

/// Persistent storage debounce and error rate-limiting state.
#[derive(Debug, Default)]
pub struct StorageState {
    /// Server tick when `jars.json` was last successfully written.
    pub last_save_tick: u64,
    /// Server tick when a save error was last logged (rate-limited to once per 200 ticks).
    pub last_save_error_log_tick: Option<u64>,
}

/// Scheduler, delayed-job queue, and overrun accounting state.
#[derive(Debug)]
pub struct TickState {
    /// Registered repeating tick task id (cancelled in `on_unload`).
    pub task_id: Option<u32>,
    /// Min-heap (via reversed `Ord`) of delayed jobs keyed by `(due_tick, sequence)`.
    pub jobs: BinaryHeap<ScheduledJob>,
    /// Monotonic sequence number for deterministic FIFO ordering of jobs due on the same tick.
    pub next_job_seq: u64,
    /// Exponential moving average of tick wall-clock duration in milliseconds.
    pub ema_millis: f64,
    /// Whether the EMA has received its first sample.
    pub ema_initialized: bool,
    /// Total number of ticks whose wall-clock duration exceeded the configured budget.
    pub overrun_ticks: u64,
    /// Last tick on which an overrun warning was logged (rate-limited to once per 600 ticks).
    pub last_overrun_warn_tick: Option<u64>,
}

impl Default for TickState {
    fn default() -> Self {
        Self {
            task_id: None,
            jobs: BinaryHeap::new(),
            next_job_seq: 0,
            ema_millis: 0.0,
            ema_initialized: false,
            overrun_ticks: 0,
            last_overrun_warn_tick: None,
        }
    }
}

struct State {
    data_folder: String,
    config: Mutex<Arc<Config>>,
    repo: Mutex<JarRepository>,
    storage: Mutex<StorageState>,
    tick: Mutex<TickState>,
    current_tick: AtomicU64,
}

static STATE: OnceLock<State> = OnceLock::new();

/// Initializes the global plugin state once in `on_load`.
pub fn init(data_folder: String) -> Result<(), String> {
    let state = State {
        data_folder,
        config: Mutex::new(Arc::new(Config::default())),
        repo: Mutex::new(JarRepository::empty()),
        storage: Mutex::new(StorageState::default()),
        tick: Mutex::new(TickState::default()),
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
