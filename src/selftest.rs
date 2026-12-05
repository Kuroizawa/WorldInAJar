//! Runtime selftest framework and Plan 02 checks (Plan J1–J2).

use std::sync::Mutex;

use pumpkin_plugin_api::Server;
use pumpkin_plugin_api::data_components::DataComponent;
use tracing::{error, info};
use wiaj_core::assembly::{JarAssembly, JarPart};
use wiaj_core::config::{Config, DEFAULT_CONFIG_TOML};
use wiaj_core::face::Face;
use wiaj_core::ids::{JarId, PlayerId};
use wiaj_core::item_codec;
use wiaj_core::repo::JarRepository;

use crate::permissions::{self, perm};
use crate::text::{self, msg};
use crate::tick::{self, Job};
use crate::{items, recipes, state, storage};

const STEP_TICK_ADVANCES: u32 = 1;
const TICK_ADVANCE_DELAY: u64 = 5;

#[derive(Debug)]
struct ActiveRun {
    ok: u32,
    fail: u32,
    start_tick: u64,
}

static ACTIVE_RUN: Mutex<Option<ActiveRun>> = Mutex::new(None);

fn record_check(ok: &mut u32, fail: &mut u32, name: &str, result: Result<(), String>) {
    match result {
        Ok(()) => {
            *ok = ok.saturating_add(1);
            info!("SELFTEST OK {name}");
        }
        Err(reason) => {
            *fail = fail.saturating_add(1);
            error!("SELFTEST FAIL {name}: {reason}");
        }
    }
}

/// Runs all synchronous Plan 02 selftest checks and schedules multi-tick steps via `Job::SelftestStep`.
pub fn run(_server: &Server) {
    let mut ok: u32 = 0;
    let mut fail: u32 = 0;

    record_check(&mut ok, &mut fail, "config_default_parses", check_config_default_parses());
    record_check(&mut ok, &mut fail, "config_file_roundtrip", check_config_file_roundtrip());
    record_check(
        &mut ok,
        &mut fail,
        "atomic_rename_overwrites",
        check_atomic_rename_overwrites(),
    );
    record_check(&mut ok, &mut fail, "repo_roundtrip", check_repo_roundtrip());
    record_check(
        &mut ok,
        &mut fail,
        "item_jar_roundtrip",
        check_item_jar_roundtrip(),
    );
    record_check(
        &mut ok,
        &mut fail,
        "item_portal_side",
        check_item_portal_side(),
    );
    record_check(&mut ok, &mut fail, "legacy_text", check_legacy_text());
    record_check(
        &mut ok,
        &mut fail,
        "uuid_random_distinct",
        check_uuid_random_distinct(),
    );
    record_check(
        &mut ok,
        &mut fail,
        "permissions_registered",
        check_permissions_registered(),
    );
    record_check(
        &mut ok,
        &mut fail,
        "recipes_registered",
        check_recipes_registered(),
    );
    record_check(&mut ok, &mut fail, "budget_stats", check_budget_stats());

    let start_tick = state::current_tick();
    {
        let mut guard = ACTIVE_RUN.lock().unwrap_or_else(|e| e.into_inner());
        *guard = Some(ActiveRun {
            ok,
            fail,
            start_tick,
        });
    }

    tick::run_later(TICK_ADVANCE_DELAY, Job::SelftestStep(STEP_TICK_ADVANCES));
}

/// Handles multi-tick selftest steps fired by `Job::SelftestStep`.
pub fn on_step(_server: &Server, step: u32) {
    if step != STEP_TICK_ADVANCES {
        return;
    }

    let active = {
        let mut guard = ACTIVE_RUN.lock().unwrap_or_else(|e| e.into_inner());
        guard.take()
    };

    let Some(mut run) = active else {
        return;
    };

    let now = state::current_tick();
    let delta = now.saturating_sub(run.start_tick);
    let tick_res = if delta >= TICK_ADVANCE_DELAY {
        Ok(())
    } else {
        Err(format!(
            "expected current_tick to advance by >= {TICK_ADVANCE_DELAY}, got {delta} (start={}, now={now})",
            run.start_tick
        ))
    };

    record_check(&mut run.ok, &mut run.fail, "tick_advances", tick_res);
    info!("SELFTEST DONE ok={} fail={}", run.ok, run.fail);
}

fn check_config_default_parses() -> Result<(), String> {
    let (parsed, warnings) =
        Config::from_toml(DEFAULT_CONFIG_TOML).map_err(|e| format!("parse failed: {e}"))?;
    if !warnings.is_empty() {
        return Err(format!("expected 0 warnings, got {warnings:?}"));
    }
    if parsed != Config::default() {
        return Err("parsed DEFAULT_CONFIG_TOML does not equal Config::default()".to_owned());
    }
    Ok(())
}

fn check_config_file_roundtrip() -> Result<(), String> {
    let name = "_selftest_config_roundtrip.toml";
    storage::write_atomic(name, DEFAULT_CONFIG_TOML)
        .map_err(|e| format!("write_atomic failed: {e}"))?;
    let read_res = storage::read_text(name);
    let _ = storage::remove_file(name);
    let read = read_res.map_err(|e| format!("read_text failed: {e}"))?;
    match read {
        Some(text) if text == DEFAULT_CONFIG_TOML => Ok(()),
        Some(_) => Err("read content did not match written DEFAULT_CONFIG_TOML".to_owned()),
        None => Err("file missing right after write_atomic".to_owned()),
    }
}

fn check_atomic_rename_overwrites() -> Result<(), String> {
    let name = "_selftest_atomic_overwrite.txt";
    let tmp_name = format!("{name}.tmp");
    storage::write_atomic(name, "first payload\n")
        .map_err(|e| format!("first write_atomic failed: {e}"))?;
    storage::write_atomic(name, "second payload\n")
        .map_err(|e| format!("second write_atomic failed: {e}"))?;

    let read_res = storage::read_text(name);
    let tmp_left = storage::exists(&tmp_name);
    let _ = storage::remove_file(name);
    let _ = storage::remove_file(&tmp_name);

    if tmp_left {
        return Err(format!("leftover temp file '{tmp_name}' exists"));
    }
    match read_res.map_err(|e| format!("read_text failed: {e}"))? {
        Some(text) if text == "second payload\n" => Ok(()),
        Some(other) => Err(format!("expected second payload, got {other:?}")),
        None => Err("target file missing after overwrite".to_owned()),
    }
}

fn check_repo_roundtrip() -> Result<(), String> {
    let mut repo = JarRepository::empty();
    let owner = PlayerId::from_u128(0x0102_0304_0506_0708_090a_0b0c_0d0e_0f10);
    let id1 = JarId::from_u128(1);
    let id2 = JarId::from_u128(2);
    let id3 = JarId::from_u128(3);

    repo.create(
        id1,
        Some(owner),
        "world",
        10,
        64,
        -5,
        Face::North,
        32,
        &JarAssembly::single(),
    )
    .map_err(|e| format!("create jar 1 failed: {e}"))?;

    let two_part = JarAssembly::new(vec![
        JarPart::new(0, 0, 0, 2, 1, 1).map_err(|e| e.to_string())?,
        JarPart::new(1, 1, 0, 1, 1, 1).map_err(|e| e.to_string())?,
    ])
    .map_err(|e| e.to_string())?;
    repo.create(
        id2,
        Some(owner),
        "world",
        20,
        70,
        15,
        Face::East,
        48,
        &two_part,
    )
    .map_err(|e| format!("create jar 2 failed: {e}"))?;
    let _ = repo.rename(id2, Some("Workshop"));

    repo.create_carried(
        id3,
        Some(owner),
        "world_nether",
        0,
        80,
        0,
        None,
        0,
        0,
        0,
        64,
        &JarAssembly::single(),
    )
    .map_err(|e| format!("create jar 3 failed: {e}"))?;

    let json = repo.to_json();
    let outcome = JarRepository::from_json(&json).map_err(|e| format!("from_json failed: {e}"))?;
    if !outcome.skipped.is_empty() {
        return Err(format!("expected 0 skipped records, got {:?}", outcome.skipped));
    }
    if outcome.repo.len() != 3 {
        return Err(format!("expected 3 jars, got {}", outcome.repo.len()));
    }
    // Clear dirty before comparing full structural equality.
    let _ = repo.take_dirty();
    if outcome.repo != repo {
        return Err("deserialized repository does not match original".to_owned());
    }
    Ok(())
}

fn check_item_jar_roundtrip() -> Result<(), String> {
    let jar_id = state::random_jar_id();
    let assembly = JarAssembly::new(vec![
        JarPart::new(0, 0, 0, 2, 1, 1).map_err(|e| e.to_string())?,
        JarPart::new(1, 1, 0, 1, 2, 1).map_err(|e| e.to_string())?,
    ])
    .map_err(|e| e.to_string())?;
    let scale = 48;
    let occupants = vec!["Alex".to_owned()];
    let stack = items::make_jar(Some(jar_id), &assembly, scale, &occupants, Some("Test Jar"));

    if !items::is_jar(&stack) {
        return Err("is_jar returned false".to_owned());
    }
    if items::is_portal_side(&stack) {
        return Err("is_portal_side returned true on jar".to_owned());
    }
    if items::jar_id(&stack) != Some(jar_id) {
        return Err(format!(
            "jar_id mismatch: expected {jar_id}, got {:?}",
            items::jar_id(&stack)
        ));
    }
    if items::jar_scale(&stack) != scale {
        return Err(format!(
            "jar_scale mismatch: expected {scale}, got {}",
            items::jar_scale(&stack)
        ));
    }
    let decoded = items::jar_assembly(&stack)
        .ok_or_else(|| "jar_assembly returned None".to_owned())?;
    if decoded != assembly {
        return Err(format!("jar_assembly mismatch: {decoded:?} != {assembly:?}"));
    }
    let name = items::custom_name_plain(&stack);
    if name.as_deref() != Some("Test Jar") {
        return Err(format!("custom_name_plain mismatch: got {name:?}"));
    }
    let has_max_stack = stack
        .get_components()
        .iter()
        .any(|c| c.component == DataComponent::MaxStackSize);
    if !has_max_stack {
        return Err("MaxStackSize component missing from jar item".to_owned());
    }
    Ok(())
}

fn check_item_portal_side() -> Result<(), String> {
    let stack = items::make_portal_side();
    if !items::is_portal_side(&stack) {
        return Err("is_portal_side returned false".to_owned());
    }
    if items::is_jar(&stack) {
        return Err("is_jar returned true on portal side".to_owned());
    }
    let name = items::custom_name_plain(&stack);
    if name.as_deref() != Some(item_codec::PORTAL_SIDE_NAME) {
        return Err(format!(
            "portal side name mismatch: expected {:?}, got {name:?}",
            item_codec::PORTAL_SIDE_NAME
        ));
    }
    let lore = stack.get_lore();
    if lore.len() != 1 {
        return Err(format!("expected 1 lore line, got {}", lore.len()));
    }
    Ok(())
}

fn check_legacy_text() -> Result<(), String> {
    for &raw in msg::ALL_CONSTANTS {
        let tc = text::legacy(raw);
        let json = tc.to_json();
        if json.is_empty() {
            return Err(format!("empty JSON for message constant {raw:?}"));
        }
    }
    Ok(())
}

fn check_uuid_random_distinct() -> Result<(), String> {
    let a = state::random_jar_id();
    let b = state::random_jar_id();
    if a == b {
        return Err(format!("two random JarIds collided: {a}"));
    }
    let reparsed = JarId::parse(&a.to_string())
        .ok_or_else(|| format!("reparse failed for JarId {a}"))?;
    if reparsed != a {
        return Err(format!("JarId string roundtrip failed: {a} != {reparsed}"));
    }
    Ok(())
}

fn check_permissions_registered() -> Result<(), String> {
    for &node in perm::ALL {
        if !permissions::is_registered(node) {
            return Err(format!("permission '{node}' not found in registered set"));
        }
    }
    Ok(())
}

fn check_recipes_registered() -> Result<(), String> {
    if recipes::recipes_registered() {
        Ok(())
    } else {
        Err("recipes were not marked registered during on_load".to_owned())
    }
}

fn check_budget_stats() -> Result<(), String> {
    let (ema_ms, overruns) = tick::budget_stats();
    info!("SELFTEST INFO budget_stats: ema={ema_ms:.3}ms overruns={overruns}");
    Ok(())
}
