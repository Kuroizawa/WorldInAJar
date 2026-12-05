//! WASI file persistence for `config.toml` and `jars.json`.

use std::fs::{self, File};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use pumpkin_plugin_api::Server;
use tracing::{debug, error, warn};
use wiaj_core::config::{Config, DEFAULT_CONFIG_TOML};
use wiaj_core::repo::JarRepository;

use crate::state;
use crate::tick::Budget;

/// Configuration file name under the plugin data folder.
pub const CONFIG_FILE: &str = "config.toml";
/// Jar repository file name under the plugin data folder.
pub const JARS_FILE: &str = "jars.json";

/// Minimum ticks between debounced repository saves in the tick loop.
const SAVE_DEBOUNCE_TICKS: u64 = 20;
/// Minimum ticks between repeated save-failure error log lines.
const SAVE_ERROR_LOG_INTERVAL_TICKS: u64 = 200;

fn data_path(name: &str) -> PathBuf {
    Path::new(state::data_folder()).join(name)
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

/// Atomically writes `contents` to `name` under `data_folder`.
///
/// Writes to `<name>.tmp`, attempts `File::sync_all`, and renames over `<name>`. If renaming over
/// an existing target fails, removes the target and retries the rename. On any error before the
/// target is replaced, leaves the old file intact and cleans up the `.tmp` file if possible.
pub fn write_atomic(name: &str, contents: &str) -> io::Result<()> {
    let dir = Path::new(state::data_folder());
    if !dir.as_os_str().is_empty() {
        fs::create_dir_all(dir)?;
    }

    let target = data_path(name);
    let tmp = data_path(&format!("{name}.tmp"));

    let write_res = (|| -> io::Result<()> {
        let mut file = File::create(&tmp)?;
        file.write_all(contents.as_bytes())?;
        // Best-effort sync (WASI sandboxes may return ENOSYS/EINVAL).
        let _ = file.sync_all();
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

/// Loads `config.toml` into global state (Plan D2).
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

/// Loads `jars.json` into global state (Plan D3).
///
/// - Missing file: initializes an empty repository and writes the initial empty `jars.json`.
/// - Valid file: logs each `skipped` entry with `warn!` and stores the loaded repository.
/// - Corrupt file: quarantines it, logs `error!`, and installs an empty **poisoned** repository so
///   jar cell allocation is disabled until an admin restores or removes the corrupt file.
pub fn load_repo() {
    match read_text(JARS_FILE) {
        Ok(None) => {
            let repo = JarRepository::empty();
            let json = repo.to_json();
            if let Err(err) = write_atomic(JARS_FILE, &json) {
                warn!("Could not write initial {JARS_FILE}: {err}");
            }
            state::with_repo(|r| *r = repo);
        }
        Ok(Some(text)) => match JarRepository::from_json(&text) {
            Ok(outcome) => {
                for reason in outcome.skipped {
                    warn!("jars.json skipped entry: {reason}");
                }
                state::with_repo(|r| *r = outcome.repo);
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
            }
        },
        Err(err) => {
            error!(
                "Failed to read {JARS_FILE}: {err}; jar creation is disabled until an admin resolves the issue"
            );
            let mut empty = JarRepository::empty();
            empty.set_poisoned(true);
            state::with_repo(|r| *r = empty);
        }
    }
}

/// Tick phase 2: debounced save of `jars.json` when dirty (Plan D4).
pub fn tick_flush(_server: &Server, _budget: &mut Budget) {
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
            // Re-arm dirty flag under repo lock, then rate-limit error log under storage lock.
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

/// Forces an immediate save of `jars.json` if dirty (used in `on_unload` and `/jar reload`).
pub fn force_save() {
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
