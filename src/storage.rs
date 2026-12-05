//! WASI file persistence for `config.toml`, `jars.json`, `sessions.json`, `deferred.json`, and
//! `cells/<cell>.wjs`.

use std::fs::{self, File};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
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

fn write_atomic_bytes_opts(name: &str, bytes: &[u8], sync: bool) -> io::Result<()> {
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

    match read_text(JARS_FILE) {
        Ok(None) => {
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
        Ok(Some(text)) => match JarRepository::from_json(&text) {
            Ok(mut outcome) => {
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
            Err(err) => {
                let moved_to = match quarantine(JARS_FILE) {
                    Ok(new_name) => new_name,
                    Err(q_err) => {
                        error!("Failed to quarantine corrupt {JARS_FILE}: {q_err}");
                        format!("{JARS_FILE} (quarantine failed)")
                    }
                };
                error!(
                    "jars.json is corrupt and was moved to {moved_to}; jar creation is disabled until an admin restores or deletes it ({err})"
                );
                let mut empty = JarRepository::empty();
                empty.set_poisoned(true);
                state::with_repo(|r| *r = empty);
                if already_started.is_none() {
                    apply_active_layout(cfg_layout);
                }
            }
        },
        Err(err) => {
            error!(
                "Failed to read {JARS_FILE}: {err}; jar creation is disabled until an admin resolves the issue"
            );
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
    match read_text(SESSIONS_FILE) {
        Ok(None) => {
            state::with_sessions(|s| *s = Sessions::new());
        }
        Ok(Some(text)) => match Sessions::from_json(&text) {
            Ok(sessions) => {
                state::with_sessions(|s| *s = sessions);
            }
            Err(err) => {
                let moved_to = match quarantine(SESSIONS_FILE) {
                    Ok(new_name) => new_name,
                    Err(q_err) => {
                        error!("Failed to quarantine corrupt {SESSIONS_FILE}: {q_err}");
                        format!("{SESSIONS_FILE} (quarantine failed)")
                    }
                };
                error!(
                    "sessions.json is corrupt and was moved to {moved_to}; starting with empty sessions ({err})"
                );
                state::with_sessions(|s| *s = Sessions::new());
            }
        },
        Err(err) => {
            error!("Failed to read {SESSIONS_FILE}: {err}; starting with empty sessions");
            state::with_sessions(|s| *s = Sessions::new());
        }
    }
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
    let loaded = match read_text(SPECTATORS_FILE) {
        Ok(None) => spectator_codec::Decoded::default(),
        Ok(Some(text)) => match spectator_codec::decode(&text, default_world) {
            Ok(decoded) => decoded,
            Err(err) => {
                let moved_to = match quarantine(SPECTATORS_FILE) {
                    Ok(new_name) => new_name,
                    Err(q_err) => {
                        error!("Failed to quarantine corrupt {SPECTATORS_FILE}: {q_err}");
                        format!("{SPECTATORS_FILE} (quarantine failed)")
                    }
                };
                error!(
                    "{SPECTATORS_FILE} is corrupt and was moved to {moved_to}; no spectator return points were loaded ({err})"
                );
                spectator_codec::Decoded::default()
            }
        },
        Err(err) => {
            error!("Failed to read {SPECTATORS_FILE}: {err}; no spectator return points were loaded");
            spectator_codec::Decoded::default()
        }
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
    match read_text(DEFERRED_FILE) {
        Ok(None) => {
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
            state::with_deferred(|d| {
                d.queue = q;
            });
        }
        Ok(Some(text)) => match DeferredQueue::from_json(&text) {
            Ok(q) => {
                state::with_deferred(|d| {
                    d.queue = q;
                });
            }
            Err(err) => {
                let moved_to = match quarantine(DEFERRED_FILE) {
                    Ok(new_name) => new_name,
                    Err(q_err) => {
                        error!("Failed to quarantine corrupt {DEFERRED_FILE}: {q_err}");
                        format!("{DEFERRED_FILE} (quarantine failed)")
                    }
                };
                error!(
                    "{DEFERRED_FILE} is corrupt and was moved to {moved_to}; starting with empty deferred queue ({err})"
                );
                state::with_deferred(|d| {
                    d.queue = DeferredQueue::new();
                });
            }
        },
        Err(err) => {
            error!("Failed to read {DEFERRED_FILE}: {err}; starting with empty deferred queue");
            state::with_deferred(|d| {
                d.queue = DeferredQueue::new();
            });
        }
    }
}

/// Loads `pending_ops.json` into the combine state (Plan 07 F).
///
/// A file that does not parse is moved aside (`*.corrupt-<unix time>`) and the journal starts
/// empty: a half-understood journal must never be partially applied.
pub fn load_pending_ops() {
    use wiaj_core::pending_ops::PendingOps;
    let journal = match read_text(PENDING_OPS_FILE) {
        Ok(None) => PendingOps::new(),
        Ok(Some(text)) => match PendingOps::from_json(&text) {
            Ok(j) => j,
            Err(err) => {
                let moved = quarantine(PENDING_OPS_FILE)
                    .unwrap_or_else(|q| format!("{PENDING_OPS_FILE} (quarantine failed: {q})"));
                error!("{PENDING_OPS_FILE} is corrupt and was moved to {moved}: {err}");
                PendingOps::new()
            }
        },
        Err(err) => {
            error!("Failed to read {PENDING_OPS_FILE}: {err}");
            PendingOps::new()
        }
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
    match write_atomic(JARS_FILE, &json) {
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
                error!("Failed to save {JARS_FILE}: {err}");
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
                error!("Failed to save {SESSIONS_FILE}: {err}");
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
                error!("Failed to serialize {DEFERRED_FILE}: {err}");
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
    match write_atomic(DEFERRED_FILE, &json) {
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
                error!("Failed to save {DEFERRED_FILE}: {err}");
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
                error!("Failed to serialize {DEFERRED_FILE} during forced flush: {err}");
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
            error!("Failed to save {DEFERRED_FILE} during forced flush: {err}");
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
            error!("Failed to save {JARS_FILE} during forced flush: {err}");
        }
    }
}

fn force_save_sessions() {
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
            error!("Failed to save {SESSIONS_FILE} during forced flush: {err}");
        }
    }
}
