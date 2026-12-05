//! Runtime selftest framework and Plan 02–04 checks (Plan 02 J1–J2, Plan 03 E, Plan 04 F–G).

use std::sync::Mutex;
use std::time::{Duration, Instant};

use pumpkin_plugin_api::Server;
use pumpkin_plugin_api::data_components::DataComponent;
use pumpkin_plugin_api::world::{self as api_world, BlockPos};
use tracing::{error, info};
use wiaj_core::assembly::{Cell, JarAssembly, JarPart};
use wiaj_core::config::{Config, DEFAULT_CONFIG_TOML};
use wiaj_core::deferred::{Action, EntityBlob, ItemBlob, ItemFallback, Queue};
use wiaj_core::face::Face;
use wiaj_core::ids::{JarId, PlayerId};
use wiaj_core::interior_geo::CellGeo;
use wiaj_core::item_codec;
use wiaj_core::layout::{self, CellLayout};
use wiaj_core::repo::JarRepository;
use wiaj_core::sessions::{Session, Sessions};
use wiaj_core::shell;
use wiaj_core::snapshot::{AIR_STATE, Snapshot};

use crate::interior::{content, palette, scanner};
use crate::permissions::{self, perm};
use crate::text::{self, msg};
use crate::tick::{self, Budget, Job};
use crate::{deferred, interior, items, recipes, state, storage};

const STEP_TICK_ADVANCES: u32 = 1;
const STEP_WAIT_ASYNC: u32 = 2;
const TICK_ADVANCE_DELAY: u64 = 5;
const ASYNC_POLL_DELAY: u64 = 5;
const ASYNC_MAX_TICKS: u64 = 60;

/// Reserved negative cell indices used only by Plan 04 selftest (never allocated to real jars).
const TEST_SNAPSHOT_CELL: i32 = -1;
const TEST_COMPOSE_TARGET_CELL: i32 = -2;
const TEST_COMPOSE_SRC_A_CELL: i32 = -3;
const TEST_COMPOSE_SRC_B_CELL: i32 = -4;

#[derive(Debug)]
struct PendingComposeCheck {
    token: u64,
    expected_samples: [([i32; 3], u16); 3],
}

#[derive(Debug)]
struct ActiveRun {
    ok: u32,
    fail: u32,
    start_tick: u64,
    tick_done: bool,
    interior_ready_done: bool,
    compose_done: bool,
    pending_compose: Option<PendingComposeCheck>,
}

impl ActiveRun {
    fn all_done(&self) -> bool {
        self.tick_done && self.interior_ready_done && self.compose_done
    }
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

/// Runs all synchronous Plan 02–04 selftest checks and schedules multi-tick steps via
/// `Job::SelftestStep` and `Job::Compose`.
pub fn run(server: &Server) {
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

    // Plan 03 Section E checks.
    record_check(
        &mut ok,
        &mut fail,
        "interior_world_exists",
        check_interior_world_exists(server),
    );
    record_check(
        &mut ok,
        &mut fail,
        "generator_registered",
        check_generator_registered(),
    );
    record_check(
        &mut ok,
        &mut fail,
        "barrier_state_resolved",
        check_barrier_state_resolved(),
    );
    record_check(
        &mut ok,
        &mut fail,
        "index_at_matches_layout",
        check_index_at_matches_layout(),
    );
    record_check(
        &mut ok,
        &mut fail,
        "shell_plan_single_cell",
        check_shell_plan_single_cell(server),
    );
    record_check(
        &mut ok,
        &mut fail,
        "sessions_roundtrip",
        check_sessions_roundtrip(),
    );

    // Plan 04 Section F & G checks.
    record_check(&mut ok, &mut fail, "air_is_state_zero", check_air_is_state_zero());
    record_check(&mut ok, &mut fail, "palette_roundtrip", check_palette_roundtrip());
    record_check(
        &mut ok,
        &mut fail,
        "snapshot_file_roundtrip",
        check_snapshot_file_roundtrip(),
    );
    record_check(
        &mut ok,
        &mut fail,
        "deferred_roundtrip",
        check_deferred_roundtrip(),
    );
    record_check(
        &mut ok,
        &mut fail,
        "deferred_idle_cost",
        check_deferred_idle_cost(server),
    );
    record_check(
        &mut ok,
        &mut fail,
        "scanner_idle",
        check_scanner_idle(server),
    );
    bench_4096_block_reads(server);

    // Plan 05 checks.
    record_check(&mut ok, &mut fail, "glass_state_resolved", check_glass_state_resolved());
    record_check(&mut ok, &mut fail, "face_from_eye", check_face_from_eye());
    record_check(&mut ok, &mut fail, "piston_line_helper", check_piston_line_helper());
    record_check(&mut ok, &mut fail, "interact_dedupe", check_interact_dedupe());
    record_check(
        &mut ok,
        &mut fail,
        "integrity_sweep_idle",
        check_integrity_sweep_idle(server),
    );
    record_check(&mut ok, &mut fail, "lore_idle", check_lore_idle(server));
    record_check(
        &mut ok,
        &mut fail,
        "drop_stack_creates_item",
        check_drop_stack_creates_item(server),
    );

    // Kick off async compose_job_runs before installing ACTIVE_RUN (ComposeDone runs on next tick).
    let (compose_done, pending_compose) = match start_compose_job_check(server) {
        Ok(pending) => (false, Some(pending)),
        Err(reason) => {
            cleanup_compose_test_cells();
            record_check(&mut ok, &mut fail, "compose_job_runs", Err(reason));
            (true, None)
        }
    };

    info!("SELFTEST SKIP player_paths (needs a client)");

    let start_tick = state::current_tick();
    {
        let mut guard = ACTIVE_RUN.lock().unwrap_or_else(|e| e.into_inner());
        *guard = Some(ActiveRun {
            ok,
            fail,
            start_tick,
            tick_done: false,
            interior_ready_done: false,
            compose_done,
            pending_compose,
        });
    }

    tick::run_later(TICK_ADVANCE_DELAY, Job::SelftestStep(STEP_TICK_ADVANCES));
}

/// Callback from `Job::ComposeDone { target_cell, token }` for `compose_job_runs` (Plan 04 F).
pub fn on_compose_done(target_cell: i32, token: u64) {
    let pending_match = {
        let mut guard = ACTIVE_RUN.lock().unwrap_or_else(|e| e.into_inner());
        match guard.as_mut() {
            Some(run)
                if !run.compose_done
                    && run
                        .pending_compose
                        .as_ref()
                        .is_some_and(|p| p.token == token) =>
            {
                run.pending_compose.take()
            }
            _ => None,
        }
    };

    let Some(pending) = pending_match else {
        return;
    };

    let result = verify_compose_result(target_cell, &pending.expected_samples);
    cleanup_compose_test_cells();

    let finished = {
        let mut guard = ACTIVE_RUN.lock().unwrap_or_else(|e| e.into_inner());
        let Some(run) = guard.as_mut() else {
            return;
        };
        record_check(&mut run.ok, &mut run.fail, "compose_job_runs", result);
        run.compose_done = true;
        if run.all_done() {
            guard.take()
        } else {
            None
        }
    };

    if let Some(done_run) = finished {
        info!("SELFTEST DONE ok={} fail={}", done_run.ok, done_run.fail);
    }
}

/// Handles multi-tick selftest steps fired by `Job::SelftestStep`.
pub fn on_step(_server: &Server, step: u32) {
    match step {
        STEP_TICK_ADVANCES => {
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
            run.tick_done = true;

            if interior::ready() {
                record_check(
                    &mut run.ok,
                    &mut run.fail,
                    "interior_ready_within_60_ticks",
                    Ok(()),
                );
                run.interior_ready_done = true;
            }

            if run.all_done() {
                info!("SELFTEST DONE ok={} fail={}", run.ok, run.fail);
            } else {
                {
                    let mut guard = ACTIVE_RUN.lock().unwrap_or_else(|e| e.into_inner());
                    *guard = Some(run);
                }
                tick::run_later(ASYNC_POLL_DELAY, Job::SelftestStep(STEP_WAIT_ASYNC));
            }
        }
        STEP_WAIT_ASYNC => {
            let active = {
                let mut guard = ACTIVE_RUN.lock().unwrap_or_else(|e| e.into_inner());
                guard.take()
            };
            let Some(mut run) = active else {
                return;
            };

            let now = state::current_tick();
            let elapsed = now.saturating_sub(run.start_tick);
            if !run.interior_ready_done {
                if interior::ready() {
                    record_check(
                        &mut run.ok,
                        &mut run.fail,
                        "interior_ready_within_60_ticks",
                        Ok(()),
                    );
                    run.interior_ready_done = true;
                } else if elapsed >= ASYNC_MAX_TICKS {
                    record_check(
                        &mut run.ok,
                        &mut run.fail,
                        "interior_ready_within_60_ticks",
                        Err(format!(
                            "interior::ready() remained false after {elapsed} ticks"
                        )),
                    );
                    run.interior_ready_done = true;
                }
            }

            if !run.compose_done && elapsed >= ASYNC_MAX_TICKS {
                let _ = run.pending_compose.take();
                cleanup_compose_test_cells();
                record_check(
                    &mut run.ok,
                    &mut run.fail,
                    "compose_job_runs",
                    Err(format!(
                        "ComposeDone did not fire within {elapsed} ticks"
                    )),
                );
                run.compose_done = true;
            }

            if run.all_done() {
                info!("SELFTEST DONE ok={} fail={}", run.ok, run.fail);
            } else {
                {
                    let mut guard = ACTIVE_RUN.lock().unwrap_or_else(|e| e.into_inner());
                    *guard = Some(run);
                }
                tick::run_later(ASYNC_POLL_DELAY, Job::SelftestStep(STEP_WAIT_ASYNC));
            }
        }
        _ => {}
    }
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

fn check_interior_world_exists(server: &Server) -> Result<(), String> {
    let name = interior::world_name();
    let Some(world) = server.get_world_by_name(&name) else {
        return Err(format!(
            "interior world '{name}' not fetchable via server.get_world_by_name"
        ));
    };
    let dim = world.get_dimension();
    info!("SELFTEST INFO interior_world_exists: world='{name}' dimension={dim:?}");
    Ok(())
}

fn check_generator_registered() -> Result<(), String> {
    match interior::generator_id() {
        Some(id) => {
            info!("SELFTEST INFO generator_registered: id={id}");
            Ok(())
        }
        None => Err("interior chunk generator id was not registered".to_owned()),
    }
}

fn check_barrier_state_resolved() -> Result<(), String> {
    match interior::generator::barrier_state_id() {
        Some(id) => {
            info!("SELFTEST INFO barrier_state_resolved: state_id={id}");
            Ok(())
        }
        None => Err("minecraft:barrier block state id was not resolved".to_owned()),
    }
}

fn check_index_at_matches_layout() -> Result<(), String> {
    let active = interior::active_layout();
    let pitch = active.stride + active.gap;
    if pitch <= 0 {
        return Err(format!("invalid layout pitch {pitch}"));
    }

    for &idx in &[0_i32, 1, 2, 3, 7, 15, 42, 100] {
        let cell = CellLayout::cell(idx, active.stride, active.gap, active.base_y);
        let samples = [
            (cell.min_x, cell.min_z),
            (cell.min_x + pitch - 1, cell.min_z),
            (cell.min_x, cell.min_z + pitch - 1),
            (cell.min_x + pitch - 1, cell.min_z + pitch - 1),
            (cell.min_x + pitch / 2, cell.min_z + pitch / 2),
        ];
        for (x, z) in samples {
            let got = layout::index_at(x, z, pitch);
            if got != Some(idx) {
                return Err(format!(
                    "layout::index_at({x}, {z}, {pitch}) = {got:?}, expected Some({idx})"
                ));
            }
        }
    }
    Ok(())
}

fn check_shell_plan_single_cell(server: &Server) -> Result<(), String> {
    let name = interior::world_name();
    let Some(world) = server.get_world_by_name(&name) else {
        return Err(format!(
            "cannot check shell_plan_single_cell: interior world '{name}' unavailable"
        ));
    };
    let min_y = world.get_min_y();
    // Overworld standard build height is 384 blocks (min_y..=min_y + 383); World exposes get_min_y.
    let max_y = min_y.saturating_add(383);

    let active = interior::active_layout();
    let cell0 = CellLayout::cell(0, active.stride, active.gap, active.base_y);
    let geo = CellGeo {
        min: [cell0.min_x, cell0.min_y, cell0.min_z],
        scale: 32,
        assembly: JarAssembly::single(),
    };
    let (cx0, cz0, cx1, cz1) = geo.chunk_range();
    let mut total_fills: usize = 0;

    for cx in cx0..=cx1 {
        for cz in cz0..=cz1 {
            let fills = shell::shell_fills(&geo, cx, cz, min_y, max_y);
            for fill in &fills {
                let [fx0, fy0, fz0] = fill.min;
                let [fx1, fy1, fz1] = fill.max;
                if fx0 > fx1 || fy0 > fy1 || fz0 > fz1 {
                    return Err(format!("inverted fill bounds: {fill:?}"));
                }
                if fy0 < min_y || fy1 > max_y {
                    return Err(format!(
                        "fill Y range {fy0}..={fy1} outside world height {min_y}..={max_y}"
                    ));
                }
            }
            total_fills = total_fills.saturating_add(fills.len());
        }
    }

    if total_fills == 0 {
        return Err("shell_fills produced 0 fills for scale-32 jar at cell 0".to_owned());
    }
    info!(
        "SELFTEST INFO shell_plan_single_cell: fills={total_fills} chunks=({cx0}..={cx1}, {cz0}..={cz1}) min_y={min_y}"
    );
    Ok(())
}

fn check_sessions_roundtrip() -> Result<(), String> {
    let mut sessions = Sessions::new();
    let jar_id = JarId::from_u128(0x1111_2222_3333_4444_5555_6666_7777_8888);
    let p1 = PlayerId::from_u128(1);
    let p2 = PlayerId::from_u128(2);

    sessions.insert(
        p1,
        Session {
            jar: jar_id,
            pos: [12.5, 65.0, 14.25],
            yaw: 90.0,
            pitch: -15.0,
            pending_until: Some(1234),
        },
    );
    sessions.insert(
        p2,
        Session {
            jar: jar_id,
            pos: [16.0, 65.0, 16.0],
            yaw: 0.0,
            pitch: 0.0,
            pending_until: None,
        },
    );

    let json = sessions.to_json();
    let parsed = Sessions::from_json(&json).map_err(|e| format!("Sessions::from_json failed: {e}"))?;
    if parsed.len() != 2 {
        return Err(format!("expected 2 sessions after roundtrip, got {}", parsed.len()));
    }
    let Some(s1) = parsed.get(p1) else {
        return Err("player 1 missing after sessions roundtrip".to_owned());
    };
    if s1.jar != jar_id || s1.pos != [12.5, 65.0, 14.25] || s1.pending_until.is_some() {
        return Err(format!("player 1 session mismatch after roundtrip: {s1:?}"));
    }
    let occ_count = parsed.occupants_of(jar_id).count();
    if occ_count != 2 {
        return Err(format!(
            "expected 2 occupants in reverse index after roundtrip, got {occ_count}"
        ));
    }
    Ok(())
}

fn check_air_is_state_zero() -> Result<(), String> {
    let raw = api_world::resolve_block_state("minecraft:air", &[]);
    if raw != Some(AIR_STATE) {
        error!(
            "air_is_state_zero invariant violated: minecraft:air resolved to {raw:?} (expected Some({AIR_STATE})); \
             fix by making AIR_STATE a runtime-resolved u16 instead of constant 0"
        );
        return Err(format!(
            "minecraft:air resolved to {raw:?}, expected Some({AIR_STATE}); make AIR_STATE a runtime value"
        ));
    }
    let via_palette = palette::string_to_state("minecraft:air");
    if via_palette != Some(AIR_STATE) {
        return Err(format!(
            "palette::string_to_state(\"minecraft:air\") = {via_palette:?}, expected Some({AIR_STATE})"
        ));
    }
    Ok(())
}

fn check_palette_roundtrip() -> Result<(), String> {
    const STATES: [&str; 20] = [
        "minecraft:air",
        "minecraft:stone",
        "minecraft:dirt",
        "minecraft:grass_block[snowy=false]",
        "minecraft:grass_block[snowy=true]",
        "minecraft:oak_planks",
        "minecraft:oak_log[axis=x]",
        "minecraft:oak_log[axis=y]",
        "minecraft:oak_log[axis=z]",
        "minecraft:glass",
        "minecraft:barrier[waterlogged=false]",
        "minecraft:oak_stairs[facing=east,half=bottom,shape=straight,waterlogged=false]",
        "minecraft:oak_stairs[facing=north,half=top,shape=inner_left,waterlogged=true]",
        "minecraft:oak_slab[type=top,waterlogged=false]",
        "minecraft:chest[facing=south,type=single,waterlogged=false]",
        "minecraft:furnace[facing=west,lit=true]",
        "minecraft:wall_torch[facing=north]",
        "minecraft:lever[face=wall,facing=east,powered=true]",
        "minecraft:redstone_lamp[lit=true]",
        "minecraft:oak_door[facing=west,half=lower,hinge=left,open=true,powered=false]",
    ];

    for &raw in &STATES {
        let id = palette::string_to_state(raw)
            .ok_or_else(|| format!("string_to_state returned None for '{raw}'"))?;
        let back = palette::state_to_string(id)
            .ok_or_else(|| format!("state_to_string returned None for id {id} ('{raw}')"))?;
        if back != raw {
            return Err(format!(
                "roundtrip string mismatch for '{raw}': id={id} -> '{back}'"
            ));
        }
        let id2 = palette::string_to_state(&back)
            .ok_or_else(|| format!("second string_to_state returned None for '{back}'"))?;
        if id2 != id {
            return Err(format!(
                "roundtrip id mismatch for '{raw}': {id} vs {id2}"
            ));
        }
    }

    // Verify safe resolver drops invalid property keys on a valid block without crashing host
    // (Plan 04 B1), and returns None for unknown blocks.
    let stone_id = palette::string_to_state("minecraft:stone")
        .ok_or_else(|| "failed to resolve minecraft:stone".to_owned())?;
    if palette::string_to_state("minecraft:stone[facing=east]") != Some(stone_id) {
        return Err(
            "safe resolver did not drop invalid property key to default minecraft:stone".to_owned(),
        );
    }
    if palette::string_to_state("minecraft:definitely_not_a_real_block").is_some() {
        return Err("safe resolver resolved nonexistent block".to_owned());
    }

    Ok(())
}

fn build_test_be_nbt(x: i32, y: i32, z: i32) -> Vec<u8> {
    let mut out = Vec::new();
    out.push(10); // TAG_Compound (unnamed root)
    // TAG_String "id" = "minecraft:chest"
    out.push(8);
    out.extend_from_slice(&2_u16.to_be_bytes());
    out.extend_from_slice(b"id");
    let id = b"minecraft:chest";
    out.extend_from_slice(&(id.len() as u16).to_be_bytes());
    out.extend_from_slice(id);
    // TAG_Int "x", "y", "z"
    for (name, val) in [(b"x", x), (b"y", y), (b"z", z)] {
        out.push(3);
        out.extend_from_slice(&1_u16.to_be_bytes());
        out.extend_from_slice(name);
        out.extend_from_slice(&val.to_be_bytes());
    }
    out.push(0); // TAG_End
    out
}

fn check_snapshot_file_roundtrip() -> Result<(), String> {
    let stone = palette::string_to_state("minecraft:stone")
        .ok_or_else(|| "failed to resolve minecraft:stone".to_owned())?;
    let dirt = palette::string_to_state("minecraft:dirt")
        .ok_or_else(|| "failed to resolve minecraft:dirt".to_owned())?;

    // Collect 100 distinct valid state IDs that round-trip through the palette.
    let mut distinct_ids: Vec<u16> = Vec::with_capacity(100);
    for candidate in 1_u16..35_000 {
        if let Some(s) = palette::state_to_string(candidate)
            && palette::string_to_state(&s) == Some(candidate)
        {
            distinct_ids.push(candidate);
            if distinct_ids.len() == 100 {
                break;
            }
        }
    }
    if distinct_ids.len() < 100 {
        return Err(format!(
            "only collected {} valid distinct block states (needed 100)",
            distinct_ids.len()
        ));
    }

    let mut snap = Snapshot::new(32);
    // 1. Uniform section.
    let uniform_stone = [stone; 4096];
    snap.replace_section([0, 0, 0], &uniform_stone);

    // 2. 2-value section.
    let mut two_val = [stone; 4096];
    for (i, cell) in two_val.iter_mut().enumerate() {
        if i % 2 == 1 {
            *cell = dirt;
        }
    }
    snap.replace_section([1, 0, 0], &two_val);

    // 3. 100-value section.
    let mut hundred_val = [AIR_STATE; 4096];
    for (i, cell) in hundred_val.iter_mut().enumerate() {
        if let Some(&state_id) = distinct_ids.get(i % 100) {
            *cell = state_id;
        }
    }
    snap.replace_section([0, 1, 0], &hundred_val);

    // 4. Block entity entry.
    snap.set_block_entity([2, 3, 4], build_test_be_nbt(2, 3, 4));

    // Save under reserved cell index -1, drop from memory cache, reload from disk, compare.
    content::put(TEST_SNAPSHOT_CELL, snap.clone());
    state::with_snapshots(|cache| {
        cache.entries.remove(&TEST_SNAPSHOT_CELL);
    });

    let reloaded = content::with_snapshot(TEST_SNAPSHOT_CELL, |opt| opt.cloned());
    content::forget_cell(TEST_SNAPSHOT_CELL);

    let Some(loaded) = reloaded else {
        return Err("reloaded snapshot for cell -1 was None".to_owned());
    };
    if loaded.scale() != snap.scale() {
        return Err(format!(
            "scale mismatch: {} vs {}",
            loaded.scale(),
            snap.scale()
        ));
    }
    if loaded.sections() != snap.sections() {
        return Err(format!(
            "sections mismatch after disk roundtrip (expected {}, got {})",
            snap.sections().len(),
            loaded.sections().len()
        ));
    }
    if loaded.block_entities != snap.block_entities {
        return Err("block_entities mismatch after disk roundtrip".to_owned());
    }
    Ok(())
}

fn start_compose_job_check(server: &Server) -> Result<PendingComposeCheck, String> {
    let stone = palette::string_to_state("minecraft:stone")
        .ok_or_else(|| "failed to resolve minecraft:stone".to_owned())?;
    let glass = palette::string_to_state("minecraft:glass")
        .ok_or_else(|| "failed to resolve minecraft:glass".to_owned())?;
    let dirt = palette::string_to_state("minecraft:dirt")
        .ok_or_else(|| "failed to resolve minecraft:dirt".to_owned())?;

    let scale = 16;
    let src_geo = CellGeo {
        min: [0, 64, 0],
        scale,
        assembly: JarAssembly::single(),
    };
    let target_assembly = JarAssembly::new(vec![
        JarPart::new(0, 0, 0, 2, 1, 1).map_err(|e| e.to_string())?,
    ])
    .map_err(|e| e.to_string())?;
    let target_geo = CellGeo {
        min: [0, 64, 0],
        scale,
        assembly: target_assembly,
    };

    let mut snap_a = Snapshot::new(scale);
    snap_a.set([2, 2, 2], stone);
    snap_a.set([10, 5, 10], glass);

    let mut snap_b = Snapshot::new(scale);
    snap_b.set([3, 4, 5], dirt);

    content::put(TEST_COMPOSE_SRC_A_CELL, snap_a);
    content::put(TEST_COMPOSE_SRC_B_CELL, snap_b);

    let sources = [
        content::ComposeSource {
            cell: TEST_COMPOSE_SRC_A_CELL,
            jar_id: None,
            source_geo: src_geo.clone(),
            offset_cells: [0, 0, 0],
            cells: vec![Cell::new(0, 0, 0)],
        },
        content::ComposeSource {
            cell: TEST_COMPOSE_SRC_B_CELL,
            jar_id: None,
            source_geo: src_geo,
            offset_cells: [1, 0, 0],
            cells: vec![Cell::new(0, 0, 0)],
        },
    ];

    let token = content::compose_into(server, TEST_COMPOSE_TARGET_CELL, target_geo, &sources)?;
    Ok(PendingComposeCheck {
        token,
        expected_samples: [
            ([2, 2, 2], stone),
            ([10, 5, 10], glass),
            ([scale + 3, 4, 5], dirt),
        ],
    })
}

fn verify_compose_result(
    target_cell: i32,
    expected_samples: &[([i32; 3], u16); 3],
) -> Result<(), String> {
    if target_cell != TEST_COMPOSE_TARGET_CELL {
        return Err(format!(
            "unexpected ComposeDone target_cell {target_cell}, expected {TEST_COMPOSE_TARGET_CELL}"
        ));
    }
    content::with_snapshot(target_cell, |opt| {
        let Some(snap) = opt else {
            return Err("composed target snapshot missing from cache".to_owned());
        };
        for &(pos, want) in expected_samples {
            let got = snap.get(pos);
            if got != want {
                return Err(format!(
                    "composed block mismatch at {pos:?}: got {got}, expected {want}"
                ));
            }
        }
        Ok(())
    })
}

fn cleanup_compose_test_cells() {
    content::forget_cell(TEST_COMPOSE_TARGET_CELL);
    content::forget_cell(TEST_COMPOSE_SRC_A_CELL);
    content::forget_cell(TEST_COMPOSE_SRC_B_CELL);
}

fn check_deferred_roundtrip() -> Result<(), String> {
    let world_name = interior::world_name();
    let far_x = 1_000_000_i32;
    let far_y = 64_i32;
    let far_z = 1_000_000_i32;
    let far_cx = far_x >> 4;
    let far_cz = far_z >> 4;

    let actions = vec![
        Action::SetBlock {
            pos: [far_x, far_y, far_z],
            state: "minecraft:stone".to_owned(),
        },
        Action::SetBlockEntity {
            pos: [far_x + 1, far_y, far_z],
            nbt: build_test_be_nbt(far_x + 1, far_y, far_z),
        },
        Action::ClearBlocksIf {
            positions: vec![[far_x + 2, far_y, far_z]],
            only_if: "minecraft:glass".to_owned(),
        },
        Action::SpawnEntity {
            pos: [f64::from(far_x + 3) + 0.5, f64::from(far_y) + 1.0, f64::from(far_z) + 0.5],
            yaw: 45.0,
            pitch: -10.0,
            entity: EntityBlob {
                type_key: "minecraft:armor_stand".to_owned(),
                data: vec![("marker".to_owned(), "true".to_owned())],
            },
        },
        Action::InsertItem {
            pos: [far_x + 4, far_y, far_z],
            item: ItemBlob {
                key: "minecraft:diamond".to_owned(),
                count: 3,
                components: vec![("minecraft:max_stack_size".to_owned(), vec![1, 2, 3])],
            },
            fallback: ItemFallback::DropAt {
                pos: [
                    f64::from(far_x + 4) + 0.5,
                    f64::from(far_y) + 1.5,
                    f64::from(far_z) + 0.5,
                ],
            },
        },
    ];

    let mut pushed_ids = Vec::with_capacity(actions.len());
    for action in &actions {
        pushed_ids.push(deferred::push(&world_name, action.clone()));
    }

    storage::force_save_deferred();

    let result = (|| -> Result<(), String> {
        let raw = storage::read_text(storage::DEFERRED_FILE)
            .map_err(|e| format!("failed reading {}: {e}", storage::DEFERRED_FILE))?
            .ok_or_else(|| format!("{} missing after force_save_deferred", storage::DEFERRED_FILE))?;
        let mut reloaded =
            Queue::from_json(&raw).map_err(|e| format!("Queue::from_json failed: {e}"))?;
        if !reloaded.has_pending(&world_name, far_cx, far_cz) {
            return Err("reloaded Queue missing pending test chunk".to_owned());
        }
        let entries = reloaded.take_chunk(&world_name, far_cx, far_cz);
        for (id, expected_action) in pushed_ids.iter().zip(actions.iter()) {
            let found = entries.iter().find(|e| e.id == *id);
            match found {
                None => return Err(format!("deferred entry id={id} missing after reload")),
                Some(entry) if &entry.action != expected_action => {
                    return Err(format!(
                        "deferred entry id={id} mismatch after reload: {:?} != {:?}",
                        entry.action, expected_action
                    ));
                }
                Some(_) => {}
            }
        }
        Ok(())
    })();

    for id in pushed_ids {
        let _ = deferred::remove_by_id(id);
    }
    storage::force_save_deferred();

    result
}

fn check_deferred_idle_cost(server: &Server) -> Result<(), String> {
    if deferred::len() > 0 {
        info!(
            "SELFTEST INFO deferred_idle_cost: queue has {} real pending actions, skipping empty-queue assertion",
            deferred::len()
        );
        return Ok(());
    }
    let mut budget = Budget::new(Instant::now() + Duration::from_millis(5), u32::MAX);
    let probes = deferred::probe_now(server, &mut budget);
    if probes != 0 {
        return Err(format!(
            "expected 0 probes on empty deferred queue, got {probes}"
        ));
    }
    Ok(())
}

fn check_scanner_idle(server: &Server) -> Result<(), String> {
    let occupied = !scanner::occupied_cells().is_empty();
    if occupied {
        info!(
            "SELFTEST INFO scanner_idle: player inside jar (scanner active), last_tick_reads={}",
            scanner::last_tick_reads()
        );
        return Ok(());
    }
    let mut budget = Budget::new(Instant::now() + Duration::from_millis(5), u32::MAX);
    scanner::tick_scan(server, &mut budget);
    let reads = scanner::last_tick_reads();
    if reads != 0 {
        return Err(format!(
            "expected 0 scanner reads with no occupants, got {reads}"
        ));
    }
    Ok(())
}

fn bench_4096_block_reads(server: &Server) {
    let name = interior::world_name();
    let Some(world) = server.get_world_by_name(&name) else {
        info!("SELFTEST INFO block_read_4096_bench: skipped (interior world unavailable)");
        return;
    };
    let loaded = world.get_chunk(0, 0).is_some();
    let start = Instant::now();
    let mut acc: u64 = 0;
    for y in 64_i32..80 {
        for z in 0_i32..16 {
            for x in 0_i32..16 {
                acc = acc.wrapping_add(u64::from(world.get_block_state_id(BlockPos { x, y, z })));
            }
        }
    }
    let elapsed = start.elapsed();
    let total_us = elapsed.as_micros();
    let per_read_ns = elapsed.as_nanos() / 4096;
    info!(
        "SELFTEST INFO block_read_4096_bench: loaded={loaded} total_us={total_us} per_read_ns={per_read_ns} checksum={acc}"
    );
}

// ---------------------------------------------------------------------------------------------
// Plan 05 checks
// ---------------------------------------------------------------------------------------------

fn check_glass_state_resolved() -> Result<(), String> {
    let id = palette::glass_state_id().ok_or("glass state id did not resolve")?;
    let info = api_world::block_state_to_info(id).ok_or("block_state_to_info returned None")?;
    if info.name != "minecraft:glass" {
        return Err(format!("state {id} is '{}', expected minecraft:glass", info.name));
    }
    if palette::glass_state_id() != Some(id) {
        return Err("cached glass state id changed".to_owned());
    }
    info!("SELFTEST INFO glass_state_resolved: state_id={id}");
    Ok(())
}

fn check_face_from_eye() -> Result<(), String> {
    use pumpkin_plugin_api::BlockDirection;

    use crate::listener::interact::face_from_direction;
    let pairs = [
        (BlockDirection::Down, Face::Down),
        (BlockDirection::Up, Face::Up),
        (BlockDirection::North, Face::North),
        (BlockDirection::South, Face::South),
        (BlockDirection::West, Face::West),
        (BlockDirection::East, Face::East),
    ];
    for (dir, face) in &pairs {
        if face_from_direction(dir) != *face {
            return Err(format!("host direction mapped to the wrong face for {}", face.name()));
        }
    }
    let b = [10, 64, -20];
    let cases = [
        ([13.0, 64.5, -19.5], Face::East),
        ([7.0, 64.5, -19.5], Face::West),
        ([10.5, 64.5, -16.0], Face::South),
        ([10.5, 64.5, -23.0], Face::North),
        ([10.5, 67.5, -19.5], Face::Up),
        ([10.5, 61.0, -19.5], Face::Down),
    ];
    for (eye, want) in cases {
        let got = wiaj_core::interaction::face_from_eye(eye, b);
        if got != want {
            return Err(format!("face_from_eye({eye:?}) = {} expected {}", got.name(), want.name()));
        }
    }
    Ok(())
}

fn check_piston_line_helper() -> Result<(), String> {
    use wiaj_core::interaction::piston_may_touch;
    let piston = [100, 70, 100];
    let target = [100, 70, 113];
    if !piston_may_touch(piston, Face::South, |p| p == target) {
        return Err("block 13 away on the push line must be detected".to_owned());
    }
    if piston_may_touch(piston, Face::South, |p| p == [100, 70, 114]) {
        return Err("block 14 away must not be detected".to_owned());
    }
    if piston_may_touch(piston, Face::North, |p| p == target) {
        return Err("opposite direction must not be detected".to_owned());
    }
    // Plugin path: event direction strings are `Debug` names of the host enum ("North"), and an
    // empty footprint index never blocks.
    let far = [-29_000_000, 2, -29_000_000];
    for name in ["Down", "Up", "North", "South", "West", "East"] {
        if Face::from_name(name).is_none() {
            return Err(format!("direction '{name}' does not parse"));
        }
        if crate::listener::protect::piston_blocked(far, name) {
            return Err(format!("piston at {far:?} facing {name} must not be blocked"));
        }
    }
    if crate::listener::protect::piston_blocked(far, "Sideways") {
        return Err("unknown direction must not block".to_owned());
    }
    Ok(())
}

fn check_interact_dedupe() -> Result<(), String> {
    use crate::listener::interact::{forget_click, recall_click, remember_click};
    use wiaj_core::interaction::{ClickContext, ClickDecision, HeldItemKind, decide_click};

    let player = PlayerId::from_u128(0x5e1f_7e57_0000_0000_0000_0000_0000_0005);
    forget_click(player);
    let tick = state::current_tick();
    if recall_click(player, tick).is_some() {
        return Err("fresh player has a remembered click".to_owned());
    }
    // First event decides (cancel) -> the 2nd..4th events of the same tick repeat the decision.
    let ctx = ClickContext {
        sneaking: false,
        face: Face::North,
        held: HeldItemKind::Empty,
        on_placed_jar: true,
        jar_ready: true,
        clicked_portal: true,
        has_enter_permission: true,
        interior_built: true,
        door_clogged: false,
        on_exit_wall: false,
        inside_jar_placed: true,
    };
    let first = decide_click(&ctx);
    if first != ClickDecision::Enter {
        return Err(format!("expected Enter, got {first:?}"));
    }
    remember_click(player, tick, first.should_cancel());
    for _ in 0..3 {
        if recall_click(player, tick) != Some(true) {
            return Err("repeat event in the same tick did not recall the cancel decision".to_owned());
        }
    }
    if recall_click(player, tick.saturating_add(1)).is_some() {
        return Err("decision leaked into the next tick".to_owned());
    }
    // A no-permission first decision is NOT cancelled and is recalled as such.
    let denied = decide_click(&ClickContext {
        has_enter_permission: false,
        ..ctx
    });
    remember_click(player, tick, denied.should_cancel());
    if recall_click(player, tick) != Some(false) {
        return Err("no-permission decision must recall as not cancelled".to_owned());
    }
    forget_click(player);
    Ok(())
}

fn check_integrity_sweep_idle(server: &Server) -> Result<(), String> {
    if state::with_repo(|r| r.has_placed_jars()).unwrap_or(false) {
        info!("SELFTEST INFO integrity_sweep_idle: placed jars exist, idle assertion skipped");
        return Ok(());
    }
    let before = state::with_listener(|l| (l.integrity_cursor, l.sweep_ids.len()));
    let mut budget = Budget::new(Instant::now() + Duration::from_millis(5), u32::MAX);
    let start = Instant::now();
    for _ in 0..1000 {
        crate::listener::protect::tick_integrity_sweep(server, &mut budget);
    }
    let per_call_ns = start.elapsed().as_nanos() / 1000;
    let after = state::with_listener(|l| (l.integrity_cursor, l.sweep_ids.len()));
    if before != after {
        return Err(format!("idle sweep changed state {before:?} -> {after:?}"));
    }
    // A host call costs >= 100 ns; anything with host calls would be far above this bound.
    if per_call_ns > 20_000 {
        return Err(format!("idle sweep took {per_call_ns} ns per call"));
    }
    info!("SELFTEST INFO integrity_sweep_idle: {per_call_ns} ns per call, no host call");
    Ok(())
}

fn check_lore_idle(server: &Server) -> Result<(), String> {
    let pending = state::with_lore(|l| l.pending.len() + usize::from(l.active_batch.is_some()))
        .unwrap_or(0);
    if pending != 0 {
        info!("SELFTEST INFO lore_idle: {pending} refresh request(s) pending, assertion skipped");
        return Ok(());
    }
    let mut budget = Budget::new(Instant::now() + Duration::from_millis(5), u32::MAX);
    let start = Instant::now();
    for _ in 0..1000 {
        crate::lore::tick_lore(server, &mut budget);
    }
    let per_call_ns = start.elapsed().as_nanos() / 1000;
    if per_call_ns > 20_000 {
        return Err(format!("idle lore tick took {per_call_ns} ns per call"));
    }
    // Throttle/dedupe: two requests for the same jar queue exactly once.
    let id = JarId::from_u128(0x5e1f_7e57_0000_0000_0000_0000_0000_0006);
    crate::lore::request_refresh(id);
    crate::lore::request_refresh(id);
    let queued = state::with_lore(|l| l.pending.iter().filter(|j| **j == id).count()).unwrap_or(0);
    state::with_lore(|l| {
        l.pending.retain(|j| *j != id);
        l.pending_set.remove(&id);
    });
    if queued != 1 {
        return Err(format!("duplicate refresh request queued {queued} times"));
    }
    Ok(())
}

fn check_drop_stack_creates_item(server: &Server) -> Result<(), String> {
    use pumpkin_plugin_api::{EntityType, GameRule};

    let world = server
        .get_all_worlds()
        .into_iter()
        .next()
        .ok_or("no world available")?;
    if world.get_game_rule_bool(GameRule::MobDrops) == Some(false) {
        info!("SELFTEST INFO drop_stack_creates_item: doMobLoot is off, check skipped");
        return Ok(());
    }
    let pos = [5000.5, 90.0, 5000.5];
    let near = |e: &pumpkin_plugin_api::Entity| {
        if !matches!(e.get_type(), EntityType::Item) {
            return false;
        }
        let p = e.get_position();
        (p.0 - pos[0]).abs() <= 2.0 && (p.1 - pos[1]).abs() <= 2.0 && (p.2 - pos[2]).abs() <= 2.0
    };
    let initial_total = world.get_entities().len();
    let initial_items = world.get_entities().iter().filter(|e| near(e)).count();

    let name = world.get_name();
    let start = Instant::now();
    let result = crate::drop::drop_stack(server, &name, pos, items::make_blank_jar, true);
    let elapsed = start.elapsed();
    info!("SELFTEST INFO drop_stack_creates_item: drop_stack took {elapsed:?} -> {result:?}");
    if let crate::drop::DropResult::Failed(reason) = result {
        return Err(format!("drop_stack failed: {reason}"));
    }

    let after: Vec<pumpkin_plugin_api::Entity> =
        world.get_entities().into_iter().filter(|e| near(e)).collect();
    let created = after.len().saturating_sub(initial_items);
    for e in &after {
        e.remove();
    }
    let final_total = world.get_entities().len();
    let helpers_left = state::with_drop(|d| d.helper_entities.len()).unwrap_or(0);
    if created != 1 {
        return Err(format!("{created} item entities created near the drop position, expected 1"));
    }
    if final_total != initial_total.saturating_sub(initial_items) {
        return Err(format!(
            "entity count {final_total} after cleanup, expected {} (helper left behind?)",
            initial_total.saturating_sub(initial_items)
        ));
    }
    if helpers_left != 0 {
        return Err(format!("{helpers_left} helper id(s) still tracked"));
    }
    Ok(())
}
