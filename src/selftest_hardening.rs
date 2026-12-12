//! Plan 13 selftests: world identity (B), the corrupt-file matrix and the write-failure path (E).

use std::collections::HashSet;

use pumpkin_plugin_api::Server;

use crate::worlds;

/// `world_identity`: every world has a unique key; `by_key(key_of(w))` is `w` again; a legacy bare
/// shared name resolves to the overworld; an unknown key resolves to nothing.
pub fn check_world_identity(server: &Server) -> Result<(), String> {
    let worlds_now = server.get_all_worlds();
    if worlds_now.is_empty() {
        return Err("the server lists no world".to_owned());
    }
    let mut seen = HashSet::new();
    for w in &worlds_now {
        let key = worlds::key_of(w);
        if !seen.insert(key.clone()) {
            return Err(format!("duplicate world key '{key}'"));
        }
        let back = worlds::by_key(server, &key).ok_or_else(|| format!("key '{key}' does not resolve"))?;
        if back.get_name() != w.get_name() || back.get_dimension() != w.get_dimension() {
            return Err(format!(
                "key '{key}' resolved to {}|{} instead of {}|{}",
                back.get_name(),
                back.get_dimension(),
                w.get_name(),
                w.get_dimension()
            ));
        }
    }
    // The default level has three dimensions under one name: they must be told apart.
    let overworld_key = wiaj_core::world_key::canonical(wiaj_core::world_key::DEFAULT_LEVEL_NAME);
    if let Some(w) = worlds::by_key(server, wiaj_core::world_key::DEFAULT_LEVEL_NAME)
        && wiaj_core::world_key::is_shared(wiaj_core::world_key::DEFAULT_LEVEL_NAME)
        && w.get_dimension() != wiaj_core::world_key::OVERWORLD
    {
        return Err(format!("the legacy bare name '{overworld_key}' did not resolve to the overworld"));
    }
    if worlds::by_key(server, "no such world|minecraft:overworld").is_some() || worlds::by_key(server, "no such world").is_some() {
        return Err("an unknown world key resolved".to_owned());
    }
    Ok(())
}

// ---------------------------------------------------------------------------------------------
// E4 / E5: corrupt files and write failures
// ---------------------------------------------------------------------------------------------

use crate::storage::{self, Read};
use wiaj_core::deferred::Queue as DeferredQueue;
use wiaj_core::pending_ops::PendingOps;
use wiaj_core::preview::mirror::Registry as MirrorRegistry;
use wiaj_core::repo::JarRepository;
use wiaj_core::sessions::Sessions;

/// Reserved cell index of the snapshot drill (never allocated to a real jar).
const DRILL_CELL: i32 = -91;

/// What every garbage sample must do to a loader.
fn garbage_samples(valid: &str) -> Vec<(&'static str, Vec<u8>)> {
    let half = valid.len() / 2;
    let cut = (0..=half).rev().find(|&i| valid.is_char_boundary(i)).unwrap_or(0);
    vec![
        ("binary", vec![0xff, 0xfe, 0x00, 0x13, 0x37, 0xc3, 0x28, 0x80]),
        ("not json", b"this is not a data file at all".to_vec()),
        ("unterminated", b"{\"version\": 1, \"jars\": [".to_vec()),
        ("truncated", valid.as_bytes().get(..cut).unwrap_or(&[]).to_vec()),
    ]
}

/// Drills one text file kind: every garbage sample is quarantined with its bytes intact, reported
/// exactly once, never overwritten, and the original name is free afterwards.
fn drill_text<T, E: std::fmt::Display>(
    kind: &str,
    valid: &str,
    parse: impl Fn(&str) -> Result<T, E>,
) -> Result<(), String> {
    let name = format!("selftest_drill_{kind}.json");
    for (label, bytes) in garbage_samples(valid) {
        // (a truncated document of a lenient format could still parse: only count real failures)
        if label == "truncated" && std::str::from_utf8(&bytes).is_ok_and(|t| parse(t).is_ok()) {
            continue;
        }
        write_raw(&name, &bytes)?;
        storage::begin_drill();
        let outcome = storage::read_checked(&name, "the drill continues", &parse);
        let reports = storage::end_drill();
        let moved = match outcome {
            Read::Corrupt { moved_to, .. } => moved_to,
            Read::Loaded(_) => return Err(format!("{kind}: '{label}' garbage was accepted")),
            Read::Missing => return Err(format!("{kind}: '{label}' garbage vanished")),
            Read::Unreadable(e) => return Err(format!("{kind}: '{label}' could not be read: {e}")),
        };
        if reports != 1 {
            return Err(format!("{kind}: '{label}' was reported {reports} times"));
        }
        if storage::exists(&name) {
            return Err(format!("{kind}: '{label}' left the original file in place"));
        }
        let kept = storage::read_bytes(&moved).map_err(|e| e.to_string())?;
        if kept.as_deref() != Some(bytes.as_slice()) {
            return Err(format!("{kind}: '{label}' quarantine {moved} changed the content"));
        }
        let _ = storage::remove_file(&moved);
    }
    Ok(())
}

fn write_raw(name: &str, bytes: &[u8]) -> Result<(), String> {
    storage::write_atomic_bytes(name, bytes).map_err(|e| format!("could not write {name}: {e}"))
}

/// `corrupt_files`: `jars.json`, `sessions.json`, `deferred.json`, `spectators.json`,
/// `pending_ops.json`, `mirrors.json`, a cell snapshot (`.wjs`), an outside cache (`.wjo`) and a
/// materialization map: garbage is quarantined, reported once, never overwritten, nothing panics.
pub fn check_corrupt_files() -> Result<(), String> {
    let jars = state::with_repo(|r| r.to_json()).ok_or("no repository")?;
    drill_text("jars", &jars, JarRepository::from_json)?;
    drill_text("sessions", &Sessions::new().to_json(), Sessions::from_json)?;
    let q = DeferredQueue::new();
    drill_text("deferred", &q.to_json().map_err(|e| e.to_string())?, DeferredQueue::from_json)?;
    let spectators = wiaj_core::spectator_codec::encode(&wiaj_core::spectator_codec::Recoveries::new());
    drill_text("spectators", &spectators, |t| wiaj_core::spectator_codec::decode(t, "world|minecraft:overworld"))?;
    drill_text("pending_ops", &PendingOps::new().to_json(), PendingOps::from_json)?;
    drill_text("mirrors", &MirrorRegistry::new().to_json().map_err(|e| e.to_string())?, MirrorRegistry::from_json)?;

    // A cell snapshot goes through the real loader (`content::ensure_loaded`).
    let rel = crate::interior::content::cell_file(DRILL_CELL);
    storage::ensure_dir(storage::CELLS_DIR).map_err(|e| e.to_string())?;
    write_raw(&rel, &[0x57, 0x4a, 0x53, 0x31, 0xff, 0xff, 0xff])?;
    storage::begin_drill();
    let present = crate::interior::content::ensure_loaded(DRILL_CELL);
    let reports = storage::end_drill();
    let moved = storage::list_dir(storage::CELLS_DIR, &format!("{DRILL_CELL}.wjs.corrupt"));
    for m in &moved {
        let _ = storage::remove_file(m);
    }
    let _ = storage::remove_file(&rel);
    if present || reports != 1 || moved.len() != 1 {
        return Err(format!("snapshot: present={present} reports={reports} quarantined={}", moved.len()));
    }

    // The other binary formats: garbage never decodes (no panic, an error the loaders quarantine).
    let junk: [&[u8]; 4] = [b"", b"\xff\xff\xff\xff\xff\xff\xff\xff\xff\xff\xff\xff", b"WJO1", b"WJM1\x00\x01"];
    for bytes in junk {
        if wiaj_core::materialize::MaterialMap::decode(bytes).is_ok() {
            return Err("a garbage materialization map was accepted".to_owned());
        }
    }
    Ok(())
}

/// `write_failures`: a failing atomic write keeps the old file byte for byte, leaves no `.tmp`,
/// and re-arms the dirty flag of `jars.json`, `sessions.json` and `deferred.json`, which the
/// next flush then writes.
pub fn check_write_failures() -> Result<(), String> {
    let name = "selftest_write_failure.json";
    storage::write_atomic(name, "old").map_err(|e| e.to_string())?;
    storage::begin_drill();
    storage::inject_write_failures(1);
    let failed = storage::write_atomic(name, "new");
    let _ = storage::end_drill();
    let kept = storage::read_text(name).map_err(|e| e.to_string())?;
    let _ = storage::remove_file(name);
    if failed.is_ok() || kept.as_deref() != Some("old") || storage::exists(&format!("{name}.tmp")) {
        return Err(format!("failed write: ok={} kept={kept:?}", failed.is_ok()));
    }

    let before = storage::read_text(storage::JARS_FILE).map_err(|e| e.to_string())?;
    state::with_repo(|r| r.mark_dirty());
    storage::begin_drill();
    storage::inject_write_failures(1);
    storage::force_save_repo();
    let reports = storage::end_drill();
    let after = storage::read_text(storage::JARS_FILE).map_err(|e| e.to_string())?;
    let rearmed = state::with_repo(|r| r.take_dirty()).unwrap_or(false);
    if before != after || !rearmed || reports == 0 {
        return Err(format!("jars.json: unchanged={} rearmed={rearmed} reports={reports}", before == after));
    }
    // the next flush writes it
    state::with_repo(|r| r.mark_dirty());
    storage::force_save_repo();
    let now = storage::read_text(storage::JARS_FILE).map_err(|e| e.to_string())?;
    let expected = state::with_repo(|r| r.to_json());
    if now != expected {
        return Err("jars.json was not written by the flush after the failure".to_owned());
    }

    state::with_sessions(|s| s.mark_dirty());
    storage::begin_drill();
    storage::inject_write_failures(1);
    storage::force_save_sessions();
    let _ = storage::end_drill();
    if !state::with_sessions(|s| s.take_dirty_forced()).unwrap_or(false) {
        return Err("sessions.json: the failed write did not re-arm the dirty flag".to_owned());
    }
    storage::force_save_sessions();

    state::with_deferred(|d| d.queue.mark_dirty());
    storage::begin_drill();
    storage::inject_write_failures(1);
    storage::force_save_deferred();
    let _ = storage::end_drill();
    if !state::with_deferred(|d| d.queue.take_dirty()).unwrap_or(false) {
        return Err("deferred.json: the failed write did not re-arm the dirty flag".to_owned());
    }
    state::with_deferred(|d| d.queue.mark_dirty());
    storage::force_save_deferred();
    Ok(())
}

/// `reload_applies_config`: the live-safe keys that are applied outside the code that reads them
/// (the mob-spawning switch of the generator and the viewer radius of the repository index)
/// follow a config change through the reload hooks and go back with the old config.
pub async fn check_reload_applies_config(server: &Server) -> Result<(), String> {
    let old = state::config();
    let mut changed = (*old).clone();
    changed.interior.mob_spawning = !old.interior.mob_spawning;
    changed.preview.exterior.viewer_distance = old.preview.exterior.viewer_distance + 3.0;
    state::set_config(changed.clone());
    crate::interior::apply_reload(server).await;
    crate::preview::apply_config();
    let spawning = crate::interior::generator::mob_spawning();
    let radius = state::with_repo(|r| r.viewer_radius()).unwrap_or(f64::NAN);
    state::set_config((*old).clone());
    crate::interior::apply_reload(server).await;
    crate::preview::apply_config();
    let restored = crate::interior::generator::mob_spawning() == old.interior.mob_spawning
        && state::with_repo(|r| r.viewer_radius()).is_some_and(|v| (v - old.preview.exterior.viewer_distance).abs() < 1e-9);
    if spawning != changed.interior.mob_spawning || (radius - changed.preview.exterior.viewer_distance).abs() > 1e-9 || !restored {
        return Err(format!("mob_spawning={spawning} viewer_radius={radius} restored={restored}"));
    }
    Ok(())
}

use crate::state;
