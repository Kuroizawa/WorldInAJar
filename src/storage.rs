//! WASI file persistence for `config.toml`, `jars.json`, `sessions.json`, `deferred.json`, and
//! `cells/<cell>.wjs`.

use std::fs::{self, File};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use pumpkin_plugin_api::Server;
use tracing::{debug, error, warn};
use wiaj_core::config::{Config, DEFAULT_CONFIG_TOML};
use wiaj_core::deferred::Queue as DeferredQueue;
use wiaj_core::repo::{JarRepository, LayoutConfig};
use wiaj_core::sessions::Sessions;

use crate::interior::{content, generator};
use crate::state;
use crate::tick::Budget;

/// Configuration file name under the plugin data folder.
pub const CONFIG_FILE: &str = "config.toml";
/// Jar repository file name under the plugin data folder.
pub const JARS_FILE: &str = "jars.json";
/// Persisted player interior sessions file name under the plugin data folder.
pub const SESSIONS_FILE: &str = "sessions.json";
/// Persisted deferred-action queue file name under the plugin data folder.
pub const DEFERRED_FILE: &str = "deferred.json";
/// Persisted spectator return points (Plan 11, spec03 §C.12).
pub const SPECTATORS_FILE: &str = "spectators.json";
/// Journal of in-flight structural operations (Plan 07 F).
pub const PENDING_OPS_FILE: &str = "pending_ops.json";
/// Subdirectory under the plugin data folder holding binary `cells/<cell>.wjs` snapshots.
pub const CELLS_DIR: &str = "cells";

/// Minimum ticks between debounced repository / session / deferred saves in the tick loop.
const SAVE_DEBOUNCE_TICKS: u64 = 20;
/// Minimum ticks between repeated save-failure error log lines.
const SAVE_ERROR_LOG_INTERVAL_TICKS: u64 = 200;

// ---------------------------------------------------------------------------------------------
// Failure reporting, corrupt-file handling and the test seams of the hardening selftests
// ---------------------------------------------------------------------------------------------

/// While set (`jar selftest corrupt_files`), the problems the drill provokes are logged as
/// warnings (smoke and bot runs fail on `ERROR` lines) and counted in [`DRILL_REPORTS`].
static DRILL: AtomicBool = AtomicBool::new(false);
static DRILL_REPORTS: AtomicU32 = AtomicU32::new(0);
/// Number of upcoming file writes that fail with an injected error (selftest only).
static INJECT_WRITE_FAILURES: AtomicU32 = AtomicU32::new(0);

/// Starts a corrupt-file / write-failure drill: reports become warnings and are counted.
pub fn begin_drill() {
    DRILL_REPORTS.store(0, Ordering::Relaxed);
    DRILL.store(true, Ordering::Relaxed);
}

/// Ends the drill and returns how many problems were reported during it.
pub fn end_drill() -> u32 {
    DRILL.store(false, Ordering::Relaxed);
    INJECT_WRITE_FAILURES.store(0, Ordering::Relaxed);
    DRILL_REPORTS.swap(0, Ordering::Relaxed)
}

/// Makes the next `n` file writes fail (selftest of the write-failure path).
pub fn inject_write_failures(n: u32) {
    INJECT_WRITE_FAILURES.store(n, Ordering::Relaxed);
}

/// Logs a storage problem: `error!` normally, a counted `warn!` during a drill.
pub fn report_problem(msg: &str) {
    if DRILL.load(Ordering::Relaxed) {
        DRILL_REPORTS.fetch_add(1, Ordering::Relaxed);
        warn!("(drill) {msg}");
    } else {
        error!("{msg}");
    }
}

/// Outcome of [`read_checked`].
pub enum Read<T> {
    /// The file does not exist.
    Missing,
    /// The file parsed.
    Loaded(T),
    /// The file did not parse: it was moved to `moved_to`, never overwritten (R8).
    Corrupt {
        /// File name the corrupt file was moved to (`<name>.corrupt-<unix time>`).
        moved_to: String,
    },
    /// The file exists but could not be read.
    Unreadable(String),
}

/// Reads `name` and parses it with `parse`. A file that does not parse is **quarantined**
/// (renamed to `<name>.corrupt-<unix time>`, content untouched) and reported once through
/// [`report_problem`] as `<name> is corrupt and was moved to <new name>; <consequence> (<error>)`;
/// an unreadable file is reported as `Failed to read <name>: <error>; <consequence>`. Nothing is
/// ever written here: the caller decides what the plugin does without the data.
pub fn read_checked<T, E: std::fmt::Display>(
    name: &str,
    consequence: &str,
    parse: impl FnOnce(&str) -> Result<T, E>,
) -> Read<T> {
    match read_text(name) {
        Ok(None) => Read::Missing,
        Ok(Some(text)) => match parse(&text) {
            Ok(v) => Read::Loaded(v),
            Err(err) => Read::Corrupt {
                moved_to: quarantine_reported(name, consequence, &err.to_string()),
            },
        },
        // (invalid UTF-8 is a corrupt text file, not an I/O problem)
        Err(err) if err.kind() == io::ErrorKind::InvalidData => {
            Read::Corrupt {
                moved_to: quarantine_reported(name, consequence, &err.to_string()),
            }
        }
        Err(err) => {
            report_problem(&format!("Failed to read {name}: {err}; {consequence}"));
            Read::Unreadable(err.to_string())
        }
    }
}

fn quarantine_reported(name: &str, consequence: &str, reason: &str) -> String {
    let moved_to = match quarantine(name) {
        Ok(new_name) => new_name,
        Err(q_err) => {
            report_problem(&format!("Failed to quarantine corrupt {name}: {q_err}"));
            format!("{name} (quarantine failed)")
        }
    };
    report_problem(&format!("{name} is corrupt and was moved to {moved_to}; {consequence} ({reason})"));
    moved_to
}

fn data_path(name: &str) -> PathBuf {
    Path::new(state::data_folder()).join(name)
}

/// Ensures a subdirectory `rel` exists under `data_folder`.
pub fn ensure_dir(rel: &str) -> io::Result<()> {
    let dir = data_path(rel);
    if !dir.as_os_str().is_empty() {
        fs::create_dir_all(dir)?;
    }
    Ok(())
}

/// Reads a UTF-8 file under `data_folder`, returning `Ok(None)` if it does not exist.
pub fn read_text(name: &str) -> io::Result<Option<String>> {
    let path = data_path(name);
    match fs::read_to_string(&path) {
        Ok(text) => Ok(Some(text)),
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(err) => Err(err),
    }
}

/// Reads raw bytes from a file under `data_folder`, returning `Ok(None)` if it does not exist.
pub fn read_bytes(name: &str) -> io::Result<Option<Vec<u8>>> {
    let path = data_path(name);
    match fs::read(&path) {
        Ok(bytes) => Ok(Some(bytes)),
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(err) => Err(err),
    }
}

/// Atomically writes UTF-8 `contents` to `name` under `data_folder`.
pub fn write_atomic(name: &str, contents: &str) -> io::Result<()> {
    write_atomic_bytes(name, contents.as_bytes())
}

/// Atomically writes raw `bytes` to `name` under `data_folder`.
///
/// Creates parent directories as needed (e.g. `cells/`), writes to `<name>.tmp`, attempts
/// `File::sync_all`, and renames over `<name>`. If renaming over an existing target fails, removes
/// the target and retries the rename. On any error before the target is replaced, leaves the old
/// file intact and cleans up the `.tmp` file if possible.
pub fn write_atomic_bytes(name: &str, bytes: &[u8]) -> io::Result<()> {
    write_atomic_bytes_opts(name, bytes, true)
}

/// Like [`write_atomic`] for a file that can be rebuilt after a power loss and is rewritten
/// often (`sessions.json`): the data is not fsynced (an fsync costs several milliseconds on the
/// game thread, Workflow R4). The write is still atomic (`.tmp` + rename); a file damaged by a
/// power loss is quarantined at load like any corrupt file.
pub fn write_atomic_unsynced(name: &str, contents: &str) -> io::Result<()> {
    write_atomic_bytes_opts(name, contents.as_bytes(), false)
}

/// Like [`write_atomic_bytes`] without the fsync, for the debounced background saves of the tick
/// loop (snapshots, outside caches): an fsync costs 4-10 ms on the game thread (plan 13 F, R4).
/// The write is still atomic (`.tmp` + rename), so a crash of the server process never leaves a
/// half-written file; only a power loss right after the write can lose it, and the next forced
/// flush (shutdown, recall) writes the data durably.
pub fn write_atomic_bytes_unsynced(name: &str, bytes: &[u8]) -> io::Result<()> {
    write_atomic_bytes_opts(name, bytes, false)
}

fn write_atomic_bytes_opts(name: &str, bytes: &[u8], sync: bool) -> io::Result<()> {
    // Selftest seam: an injected failure happens before anything is touched (a full disk fails
    // while the `.tmp` file is written, which also leaves the target alone).
    if INJECT_WRITE_FAILURES
        .try_update(Ordering::Relaxed, Ordering::Relaxed, |n| n.checked_sub(1))
        .is_ok()
    {
        return Err(io::Error::other("injected write failure (selftest)"));
    }
    let target = data_path(name);
    if let Some(parent) = target.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent)?;
    }

    let tmp = data_path(&format!("{name}.tmp"));

    let write_res = (|| -> io::Result<()> {
        let mut file = File::create(&tmp)?;
        file.write_all(bytes)?;
        // Best-effort sync (WASI sandboxes may return ENOSYS/EINVAL).
        if sync {
            let _ = file.sync_all();
        }
        Ok(())
    })();

    if let Err(err) = write_res {
        let _ = fs::remove_file(&tmp);
        return Err(err);
    }

    match fs::rename(&tmp, &target) {
        Ok(()) => Ok(()),
        Err(first_err) => {
            if target.exists() {
                if let Err(remove_err) = fs::remove_file(&target) {
                    let _ = fs::remove_file(&tmp);
                    return Err(remove_err);
                }
                match fs::rename(&tmp, &target) {
                    Ok(()) => Ok(()),
                    Err(second_err) => {
                        let _ = fs::remove_file(&tmp);
                        Err(second_err)
                    }
                }
            } else {
                let _ = fs::remove_file(&tmp);
                Err(first_err)
            }
        }
    }
}

/// Renames `name` under `data_folder` to `<name>.corrupt-<unix seconds>` and returns the new file
/// name (relative to `data_folder`).
pub fn quarantine(name: &str) -> io::Result<String> {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    let source = data_path(name);

    let mut candidate = format!("{name}.corrupt-{secs}");
    let mut suffix: u32 = 1;
    while data_path(&candidate).exists() {
        candidate = format!("{name}.corrupt-{secs}-{suffix}");
        suffix = suffix.saturating_add(1);
    }

    fs::rename(&source, data_path(&candidate))?;
    Ok(candidate)
}

/// Names (relative to `data_folder`) of the entries of directory `rel` (`""` = the data folder)
/// whose file name starts with `prefix`.
#[must_use]
pub fn list_dir(rel: &str, prefix: &str) -> Vec<String> {
    let dir = data_path(rel);
    let Ok(entries) = fs::read_dir(&dir) else {
        return Vec::new();
    };
    entries
        .flatten()
        .filter_map(|e| e.file_name().into_string().ok())
        .filter(|n| n.starts_with(prefix))
        .map(|n| if rel.is_empty() { n } else { format!("{rel}/{n}") })
        .collect()
}

/// Deletes a file under `data_folder` (used by selftest cleanup).
pub fn remove_file(name: &str) -> io::Result<()> {
    let path = data_path(name);
    match fs::remove_file(&path) {
        Ok(()) => Ok(()),
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(err) => Err(err),
    }
}

/// Checks whether a file exists under `data_folder`.
#[must_use]
pub fn exists(name: &str) -> bool {
    data_path(name).exists()
}

/// Loads `config.toml` into global state (Plan 02 D2).
///
/// - Missing file: writes `DEFAULT_CONFIG_TOML` and uses defaults.
/// - Present and valid: logs any warnings with `warn!("config: {w}")` and stores the config.
/// - Syntax or read error: logs `error!`, keeps previously loaded config (or defaults at startup),
///   and never overwrites the file.
pub fn load_config() {
    match read_text(CONFIG_FILE) {
        Ok(None) => {
            if let Err(err) = write_atomic(CONFIG_FILE, DEFAULT_CONFIG_TOML) {
                warn!("Could not write default {CONFIG_FILE}: {err}");
            }
            state::set_config(Config::default());
        }
        Ok(Some(text)) => match Config::from_toml(&text) {
            Ok((cfg, warnings)) => {
                for w in warnings {
                    warn!("config: {w}");
                }
                state::set_config(cfg);
            }
            Err(err) => {
                error!("Failed to parse {CONFIG_FILE}: {err}; keeping previous configuration");
            }
        },
        Err(err) => {
            error!("Failed to read {CONFIG_FILE}: {err}; keeping previous configuration");
        }
    }
}

/// Logs an error for every layout key (`allocation-stride`, `cell-gap`, `base-y`) that differs
/// between `active` and `requested` (Plan 03 D3).
pub fn log_layout_mismatch(active: LayoutConfig, requested: LayoutConfig) {
    if requested.stride != active.stride {
        error!(
            "interior.allocation-stride cannot be changed while jars exist; restart with the old value or delete all jars"
        );
    }
    if requested.gap != active.gap {
        error!(
            "interior.cell-gap cannot be changed while jars exist; restart with the old value or delete all jars"
        );
    }
    if requested.base_y != active.base_y {
        error!(
            "interior.base-y cannot be changed while jars exist; restart with the old value or delete all jars"
        );
    }
}

/// Loads `jars.json` into global state and reconciles the persisted interior layout (Plan 02 D3,
/// Plan 03 D3).
///
/// - Missing file: initializes an empty repository stamped with the current config layout and
///   writes the initial `jars.json`.
/// - Valid file: logs each `skipped` entry with `warn!`. When at least one jar exists and a
///   stored layout differs from config, the stored layout wins and an `error!` is logged per key.
///   On live reload (when `interior.layout_initialized` is already true), the started layout is
///   preserved.
/// - Corrupt file: quarantines it, logs `error!`, and installs an empty **poisoned** repository so
///   jar cell allocation is disabled until an admin restores or removes the corrupt file.
pub fn load_repo() {
    let cfg = state::config();
    let cfg_layout = LayoutConfig::from_config(&cfg);
    let already_started = state::with_interior(|i| {
        if i.layout_initialized {
            Some(i.layout)
        } else {
            None
        }
    })
    .flatten();

    match read_checked(
        JARS_FILE,
        "jar creation is disabled until an admin restores or deletes the file",
        JarRepository::from_json,
    ) {
        Read::Missing => {
            let active_layout = already_started.unwrap_or(cfg_layout);
            let mut repo = JarRepository::empty();
            repo.set_layout(active_layout);
            let _ = repo.take_dirty();
            let json = repo.to_json();
            if let Err(err) = write_atomic(JARS_FILE, &json) {
                warn!("Could not write initial {JARS_FILE}: {err}");
            }
            state::with_repo(|r| *r = repo);
            apply_active_layout(active_layout);
        }
        Read::Loaded(mut outcome) => {
            {
                for reason in outcome.skipped {
                    warn!("jars.json skipped entry: {reason}");
                }

                let active_layout = if let Some(started) = already_started {
                    // Reload path: never relocate active cells live; reload_hooks logs any mismatch.
                    if outcome.repo.layout().is_none() {
                        outcome.repo.set_layout(started);
                    }
                    started
                } else {
                    match outcome.repo.layout() {
                        Some(stored) => {
                            if !outcome.repo.is_empty() && stored != cfg_layout {
                                log_layout_mismatch(stored, cfg_layout);
                                stored
                            } else if outcome.repo.is_empty() && stored != cfg_layout {
                                outcome.repo.set_layout(cfg_layout);
                                cfg_layout
                            } else {
                                stored
                            }
                        }
                        None => {
                            outcome.repo.set_layout(cfg_layout);
                            cfg_layout
                        }
                    }
                };

                let tick = state::current_tick();
                state::with_repo(|r| {
                    *r = outcome.repo;
                    // The tick counter restarts at load; persisted sightings are session-relative.
                    r.rebase_sightings(tick);
                });
                apply_active_layout(active_layout);
            }
        }
        // A file that cannot be used poisons the repository: no cell is allocated and nothing is
        // saved over it until an admin restores or deletes the file.
        Read::Corrupt { .. } | Read::Unreadable(_) => {
            let mut empty = JarRepository::empty();
            empty.set_poisoned(true);
            state::with_repo(|r| *r = empty);
            if already_started.is_none() {
                apply_active_layout(cfg_layout);
            }
        }
    }
}

fn apply_active_layout(layout: LayoutConfig) {
    state::with_interior(|i| {
        i.layout = layout;
        i.layout_initialized = true;
    });
    generator::set_active_layout(layout);
}

/// Loads `sessions.json` into global state (Plan 03 C6).
///
/// - Missing file: starts with an empty session table.
/// - Valid file: installs the loaded sessions.
/// - Corrupt file: quarantines it, logs `error!`, and starts with an empty session table
///   (sessions are recoverable from player positions, so the repository is not poisoned).
pub fn load_sessions() {
    let sessions = match read_checked(SESSIONS_FILE, "starting with empty sessions", Sessions::from_json) {
        Read::Loaded(sessions) => sessions,
        Read::Missing | Read::Corrupt { .. } | Read::Unreadable(_) => Sessions::new(),
    };
    state::with_sessions(|s| *s = sessions);
}

/// Loads `spectators.json` into the spectator state (Plan 11, spec03 §C.12).
///
/// - Missing file: no recoveries.
/// - Valid file: every valid entry is installed, every invalid entry is skipped with the warning
///   `Skipping invalid spectator recovery <key>: <message>`.
/// - Unparseable file: quarantined (`*.corrupt-<unix time>`), an error is logged, and no recovery
///   is loaded (R8: the file is never overwritten while it is unreadable).
///
/// `default_world` is the first world's name (the default of `fallback.world`).
pub fn load_spectators(default_world: &str) -> usize {
    use wiaj_core::spectator_codec;
    let loaded = match read_checked(SPECTATORS_FILE, "no spectator return points were loaded", |text| {
        spectator_codec::decode(text, default_world)
    }) {
        Read::Loaded(decoded) => decoded,
        Read::Missing | Read::Corrupt { .. } | Read::Unreadable(_) => spectator_codec::Decoded::default(),
    };
    for warning in &loaded.warnings {
        warn!("{warning}");
    }
    let count = loaded.recoveries.len();
    state::with_spectators(|s| {
        s.recoveries = loaded.recoveries;
        s.active.clear();
        s.validation_after.clear();
    });
    crate::voice::mark_dirty();
    count
}

/// Writes `spectators.json` **synchronously** (`.tmp` + fsync + rename): the return point must be
/// on disk before the player's game mode or position changes (spec03 §C.3 step 5, §D 7).
/// `Err` = the file could not be written (logged as `Could not save spectators.json: <msg>`).
pub fn save_spectators() -> io::Result<()> {
    let text = state::with_spectators(|s| wiaj_core::spectator_codec::encode(&s.recoveries))
        .ok_or_else(|| io::Error::other("plugin state is not initialized"))?;
    write_atomic(SPECTATORS_FILE, &text).inspect_err(|err| {
        error!("Could not save {SPECTATORS_FILE}: {err}");
    })
}

/// Loads `deferred.json` into global state (Plan 04 E5).
///
/// - Missing file: initializes an empty queue and writes an initial valid `deferred.json`.
/// - Valid file: installs the loaded queue.
/// - Corrupt file: quarantines it, logs `error!`, and starts with an empty queue.
pub fn load_deferred() {
    let queue = match read_checked(DEFERRED_FILE, "starting with empty deferred queue", DeferredQueue::from_json) {
        Read::Loaded(q) => q,
        Read::Missing => {
            let q = DeferredQueue::new();
            match q.to_json() {
                Ok(json) => {
                    if let Err(err) = write_atomic(DEFERRED_FILE, &json) {
                        warn!("Could not write initial {DEFERRED_FILE}: {err}");
                    }
                }
                Err(err) => {
                    warn!("Could not serialize initial {DEFERRED_FILE}: {err}");
                }
            }
            q
        }
        Read::Corrupt { .. } | Read::Unreadable(_) => DeferredQueue::new(),
    };
    state::with_deferred(|d| {
        d.queue = queue;
    });
}

/// Loads `pending_ops.json` into the combine state (Plan 07 F).
///
/// A file that does not parse is moved aside (`*.corrupt-<unix time>`) and the journal starts
/// empty: a half-understood journal must never be partially applied.
pub fn load_pending_ops() {
    use wiaj_core::pending_ops::PendingOps;
    // (a half-understood journal must never be partially applied: it starts empty)
    let journal = match read_checked(PENDING_OPS_FILE, "starting with an empty journal", PendingOps::from_json) {
        Read::Loaded(j) => j,
        Read::Missing | Read::Corrupt { .. } | Read::Unreadable(_) => PendingOps::new(),
    };
    state::with_combine(|c| c.journal = journal);
}

/// Tick phase: debounced save of `jars.json`, `sessions.json`, and `deferred.json` when dirty
/// (Plan 02 D4, Plan 03 C6, Plan 04 E5).
pub fn tick_flush(_server: &Server, _budget: &mut Budget) {
    flush_repo_if_due();
    flush_sessions_if_due();
    flush_deferred_if_due();
}

fn flush_repo_if_due() {
    let now = state::current_tick();
    let last_save = state::with_storage(|s| s.last_save_tick).unwrap_or(0);
    if now.saturating_sub(last_save) < SAVE_DEBOUNCE_TICKS {
        return;
    }

    let serialized = state::with_repo(|repo| {
        if repo.is_poisoned() {
            return None;
        }
        if !repo.take_dirty() {
            return None;
        }
        let start = Instant::now();
        let json = repo.to_json();
        Some((json, start.elapsed()))
    })
    .flatten();

    let Some((json, elapsed)) = serialized else {
        return;
    };

    debug!("Serialized {JARS_FILE} ({} bytes) in {elapsed:?}", json.len());
    match write_atomic_unsynced(JARS_FILE, &json) {
        Ok(()) => {
            state::with_storage(|s| {
                s.last_save_tick = now;
                s.last_save_error_log_tick = None;
            });
        }
        Err(err) => {
            state::with_repo(|repo| repo.mark_dirty());
            let should_log = state::with_storage(|s| match s.last_save_error_log_tick {
                None => {
                    s.last_save_error_log_tick = Some(now);
                    true
                }
                Some(prev) if now.saturating_sub(prev) >= SAVE_ERROR_LOG_INTERVAL_TICKS => {
                    s.last_save_error_log_tick = Some(now);
                    true
                }
                Some(_) => false,
            })
            .unwrap_or(true);
            if should_log {
                report_problem(&format!("Failed to save {JARS_FILE}: {err}"));
            }
        }
    }
}

fn flush_sessions_if_due() {
    let now = state::current_tick();
    let last_save = state::with_storage(|s| s.last_sessions_save_tick).unwrap_or(0);
    if now.saturating_sub(last_save) < SAVE_DEBOUNCE_TICKS {
        return;
    }

    let serialized = state::with_sessions(|sessions| {
        if !sessions.take_dirty() {
            return None;
        }
        let start = Instant::now();
        let json = sessions.to_json();
        Some((json, start.elapsed()))
    })
    .flatten();

    let Some((json, elapsed)) = serialized else {
        return;
    };

    debug!(
        "Serialized {SESSIONS_FILE} ({} bytes) in {elapsed:?}",
        json.len()
    );
    match write_atomic_unsynced(SESSIONS_FILE, &json) {
        Ok(()) => {
            state::with_storage(|s| {
                s.last_sessions_save_tick = now;
                s.last_sessions_error_log_tick = None;
            });
        }
        Err(err) => {
            state::with_sessions(|sessions| sessions.mark_dirty());
            let should_log = state::with_storage(|s| match s.last_sessions_error_log_tick {
                None => {
                    s.last_sessions_error_log_tick = Some(now);
                    true
                }
                Some(prev) if now.saturating_sub(prev) >= SAVE_ERROR_LOG_INTERVAL_TICKS => {
                    s.last_sessions_error_log_tick = Some(now);
                    true
                }
                Some(_) => false,
            })
            .unwrap_or(true);
            if should_log {
                report_problem(&format!("Failed to save {SESSIONS_FILE}: {err}"));
            }
        }
    }
}

fn flush_deferred_if_due() {
    let now = state::current_tick();
    let last_save = state::with_storage(|s| s.last_deferred_save_tick).unwrap_or(0);
    if now.saturating_sub(last_save) < SAVE_DEBOUNCE_TICKS {
        return;
    }

    let serialized = state::with_deferred(|d| {
        if !d.queue.take_dirty() {
            return None;
        }
        let start = Instant::now();
        match d.queue.to_json() {
            Ok(json) => Some((json, start.elapsed())),
            Err(err) => {
                d.queue.mark_dirty();
                report_problem(&format!("Failed to serialize {DEFERRED_FILE}: {err}"));
                None
            }
        }
    })
    .flatten();

    let Some((json, elapsed)) = serialized else {
        return;
    };

    debug!(
        "Serialized {DEFERRED_FILE} ({} bytes) in {elapsed:?}",
        json.len()
    );
    match write_atomic_unsynced(DEFERRED_FILE, &json) {
        Ok(()) => {
            state::with_storage(|s| {
                s.last_deferred_save_tick = now;
                s.last_deferred_error_log_tick = None;
            });
        }
        Err(err) => {
            state::with_deferred(|d| d.queue.mark_dirty());
            let should_log = state::with_storage(|s| match s.last_deferred_error_log_tick {
                None => {
                    s.last_deferred_error_log_tick = Some(now);
                    true
                }
                Some(prev) if now.saturating_sub(prev) >= SAVE_ERROR_LOG_INTERVAL_TICKS => {
                    s.last_deferred_error_log_tick = Some(now);
                    true
                }
                Some(_) => false,
            })
            .unwrap_or(true);
            if should_log {
                report_problem(&format!("Failed to save {DEFERRED_FILE}: {err}"));
            }
        }
    }
}

/// Forces an immediate save of `jars.json`, `sessions.json`, `deferred.json`, and all dirty
/// snapshots (used in `on_unload` and `/jar reload`).
pub fn force_save() {
    force_save_repo();
    force_save_sessions();
    force_save_deferred();
    content::flush_dirty(true);
    crate::preview::outside::flush(true);
}

/// Forces an immediate save of `deferred.json` if dirty (also used by selftest).
pub fn force_save_deferred() {
    let serialized = state::with_deferred(|d| {
        if !d.queue.take_dirty() {
            return None;
        }
        let start = Instant::now();
        match d.queue.to_json() {
            Ok(json) => Some((json, start.elapsed())),
            Err(err) => {
                d.queue.mark_dirty();
                report_problem(&format!("Failed to serialize {DEFERRED_FILE} during forced flush: {err}"));
                None
            }
        }
    })
    .flatten();

    let Some((json, elapsed)) = serialized else {
        return;
    };

    debug!(
        "Forced serialization of {DEFERRED_FILE} ({} bytes) in {elapsed:?}",
        json.len()
    );
    match write_atomic(DEFERRED_FILE, &json) {
        Ok(()) => {
            let now = state::current_tick();
            state::with_storage(|s| {
                s.last_deferred_save_tick = now;
                s.last_deferred_error_log_tick = None;
            });
        }
        Err(err) => {
            state::with_deferred(|d| d.queue.mark_dirty());
            report_problem(&format!("Failed to save {DEFERRED_FILE} during forced flush: {err}"));
        }
    }
}

/// Forces an immediate save of `jars.json` if dirty (used by recall: the epoch bump must be durable).
pub fn force_save_repo() {
    let serialized = state::with_repo(|repo| {
        if repo.is_poisoned() {
            return None;
        }
        if !repo.take_dirty() {
            return None;
        }
        let start = Instant::now();
        let json = repo.to_json();
        Some((json, start.elapsed()))
    })
    .flatten();

    let Some((json, elapsed)) = serialized else {
        return;
    };

    debug!(
        "Forced serialization of {JARS_FILE} ({} bytes) in {elapsed:?}",
        json.len()
    );
    match write_atomic(JARS_FILE, &json) {
        Ok(()) => {
            let now = state::current_tick();
            state::with_storage(|s| {
                s.last_save_tick = now;
                s.last_save_error_log_tick = None;
            });
        }
        Err(err) => {
            state::with_repo(|repo| repo.mark_dirty());
            report_problem(&format!("Failed to save {JARS_FILE} during forced flush: {err}"));
        }
    }
}

pub(crate) fn force_save_sessions() {
    let serialized = state::with_sessions(|sessions| {
        if !sessions.take_dirty_forced() {
            return None;
        }
        let start = Instant::now();
        let json = sessions.to_json();
        Some((json, start.elapsed()))
    })
    .flatten();

    let Some((json, elapsed)) = serialized else {
        return;
    };

    debug!(
        "Forced serialization of {SESSIONS_FILE} ({} bytes) in {elapsed:?}",
        json.len()
    );
    match write_atomic(SESSIONS_FILE, &json) {
        Ok(()) => {
            let now = state::current_tick();
            state::with_storage(|s| {
                s.last_sessions_save_tick = now;
                s.last_sessions_error_log_tick = None;
            });
        }
        Err(err) => {
            state::with_sessions(|sessions| sessions.mark_dirty());
            report_problem(&format!("Failed to save {SESSIONS_FILE} during forced flush: {err}"));
        }
    }
}
