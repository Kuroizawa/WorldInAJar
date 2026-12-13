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
use wiaj_core::planner::{self, CombinationPlanner};
use wiaj_core::record::JarRecord;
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
use crate::{combine, deferred, doomed, hooks, interior, items, recipes, selftest_back, selftest_entities, selftest_mirrors, selftest_outside, selftest_preview, selftest_spectator, selftest_transfer, state, storage};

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
/// Plan 06 record-level flows: -10/-11 -> -12 (combine), -12 -> -13/-14 (detach).
const TEST_COMBO_A_CELL: i32 = -10;
const TEST_COMBO_B_CELL: i32 = -11;
const TEST_COMBO_OUT_CELL: i32 = -12;
const TEST_DETACH_REMAINING_CELL: i32 = -13;
const TEST_DETACH_DETACHED_CELL: i32 = -14;
const COMBO_SCALE: i32 = 16;
/// Plan 06 completion flow: -20/-21 -> -22 through the real `combine` machinery.
const TEST_DONE_TARGET_CELL: i32 = -20;
const TEST_DONE_SOURCE_CELL: i32 = -21;
const TEST_DONE_OUT_CELL: i32 = -22;
const TEST_DONE_TARGET_ID: u128 = 0x5e1f_7e57_0000_0000_0000_0000_0000_0011;
const TEST_DONE_SOURCE_ID: u128 = 0x5e1f_7e57_0000_0000_0000_0000_0000_0012;
const TEST_DONE_PLAYER_1: u128 = 0x5e1f_7e57_0000_0000_0000_0000_0000_0021;
const TEST_DONE_PLAYER_2: u128 = 0x5e1f_7e57_0000_0000_0000_0000_0000_0022;

#[derive(Debug)]
struct PendingComposeCheck {
    token: u64,
    expected_samples: [([i32; 3], u16); 3],
}

/// Which record-level flow (Plan 06 E) is waiting for compose jobs.
#[derive(Debug)]
enum ComboPhase {
    Combine,
    Detach,
}

/// Plan 06 E: a record-level combine or detach flow waiting for its `ComposeDone` token(s).
#[derive(Debug)]
struct ComboCheck {
    phase: ComboPhase,
    /// Outstanding compose tokens.
    tokens: Vec<u64>,
    /// Combined record (output of the combine phase, input of the detach phase).
    combined: JarRecord,
    /// The scratch repository both phases operate on (never the global one).
    scratch: JarRepository,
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
    combo: Option<ComboCheck>,
    combo_done: bool,
    /// Operation id of `combine_completion_flow` while it is pending.
    completion_op: Option<u64>,
    completion_done: bool,
    /// Operation id of `pending_op_recovery` (Plan 07 F) while it is pending.
    recovery_op: Option<u64>,
    recovery_done: bool,
}

impl ActiveRun {
    fn all_done(&self) -> bool {
        self.tick_done
            && self.interior_ready_done
            && self.compose_done
            && self.combo_done
            && self.completion_done
            && self.recovery_done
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
pub async fn run(server: &Server) {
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
        check_item_jar_roundtrip().await,
    );
    record_check(
        &mut ok,
        &mut fail,
        "item_portal_side",
        check_item_portal_side().await,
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

    record_check(
        &mut ok,
        &mut fail,
        "world_identity",
        crate::selftest_hardening::check_world_identity(server),
    );

    record_check(&mut ok, &mut fail, "corrupt_files", crate::selftest_hardening::check_corrupt_files());
    record_check(&mut ok, &mut fail, "write_failures", crate::selftest_hardening::check_write_failures());
    record_check(
        &mut ok,
        &mut fail,
        "reload_applies_config",
        crate::selftest_hardening::check_reload_applies_config(server).await,
    );

    // Cell materialization.
    record_check(
        &mut ok,
        &mut fail,
        "materialize_map_file",
        crate::selftest_shell::check_materialize_map_file(),
    );
    record_check(
        &mut ok,
        &mut fail,
        "materialize_idle",
        crate::selftest_shell::check_materialize_idle(),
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
        check_deferred_roundtrip().await,
    );
    record_check(
        &mut ok,
        &mut fail,
        "deferred_idle_cost",
        check_deferred_idle_cost(server).await,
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
        check_integrity_sweep_idle(server).await,
    );
    record_check(&mut ok, &mut fail, "lore_idle", check_lore_idle(server).await);
    record_check(
        &mut ok,
        &mut fail,
        "drop_stack_failure_defers",
        check_drop_stack_failure_defers(server).await,
    );
    match check_drop_stack_creates_item(server).await {
        Ok(true) => record_check(&mut ok, &mut fail, "drop_stack_creates_item", Ok(())),
        Ok(false) => info!("SELFTEST SKIP drop_stack_creates_item (needs a loaded chunk)"),
        Err(reason) => record_check(&mut ok, &mut fail, "drop_stack_creates_item", Err(reason)),
    }

    // Kick off async compose_job_runs before installing ACTIVE_RUN (ComposeDone runs on next tick).
    let (compose_done, pending_compose) = match start_compose_job_check(server) {
        Ok(pending) => (false, Some(pending)),
        Err(reason) => {
            cleanup_compose_test_cells();
            record_check(&mut ok, &mut fail, "compose_job_runs", Err(reason));
            (true, None)
        }
    };

    // Plan 06 checks.
    record_check(
        &mut ok,
        &mut fail,
        "combine_reservation",
        check_combine_reservation(),
    );
    record_check(
        &mut ok,
        &mut fail,
        "doomed_flow",
        check_doomed_flow(),
    );
    let (combo_done, combo) = match start_combine_flow(server) {
        Ok(check) => (false, Some(check)),
        Err(reason) => {
            cleanup_combo_cells();
            record_check(&mut ok, &mut fail, "combine_records_flow", Err(reason));
            (true, None)
        }
    };

    let (completion_op, completion_done) = match start_completion_flow(server) {
        Ok(op_id) => (Some(op_id), false),
        Err(reason) => {
            cleanup_completion_flow();
            record_check(&mut ok, &mut fail, "combine_completion_flow", Err(reason));
            (None, true)
        }
    };

    // Plan 07 checks.
    record_check(&mut ok, &mut fail, "transfer_geometry", selftest_transfer::check_transfer_geometry());
    record_check(
        &mut ok,
        &mut fail,
        "portal_spatial_index",
        selftest_transfer::check_portal_spatial_index(),
    );
    record_check(
        &mut ok,
        &mut fail,
        "carrier_index_roundtrip",
        selftest_transfer::check_carrier_index_roundtrip(),
    );
    record_check(
        &mut ok,
        &mut fail,
        "anchor_fallback",
        selftest_transfer::check_anchor_fallback(server),
    );
    record_check(
        &mut ok,
        &mut fail,
        "guard_in_flight_marker",
        selftest_transfer::check_guard_in_flight_marker(),
    );
    record_check(
        &mut ok,
        &mut fail,
        "walkthrough_idle",
        selftest_transfer::check_walkthrough_idle(server).await,
    );
    record_check(
        &mut ok,
        &mut fail,
        "pending_op_discard",
        selftest_transfer::check_pending_op_discard(server).await,
    );
    // Plan 08 checks.
    record_check(
        &mut ok,
        &mut fail,
        "item_tracking_idle",
        selftest_entities::check_item_tracking_idle(server).await,
    );
    record_check(
        &mut ok,
        &mut fail,
        "mob_scan_idle",
        selftest_entities::check_mob_scan_idle(server).await,
    );
    record_check(
        &mut ok,
        &mut fail,
        "entity_blob_roundtrip",
        selftest_entities::check_entity_blob_roundtrip(server).await,
    );
    record_check(
        &mut ok,
        &mut fail,
        "hopper_merge_plan",
        selftest_entities::check_hopper_merge_plan().await,
    );
    record_check(
        &mut ok,
        &mut fail,
        "slot_gesture_helpers",
        selftest_entities::check_slot_gesture_helpers(),
    );
    match selftest_entities::check_drop_live(server).await {
        Ok(true) => record_check(&mut ok, &mut fail, "drop_live", Ok(())),
        Ok(false) => info!("SELFTEST SKIP drop_live (needs a player inside the interior world)"),
        Err(reason) => record_check(&mut ok, &mut fail, "drop_live", Err(reason)),
    }
    match selftest_entities::check_hopper_live(server).await {
        Ok(true) => record_check(&mut ok, &mut fail, "hopper_live", Ok(())),
        Ok(false) => info!("SELFTEST SKIP hopper_live (needs a player inside a jar with a hopper at its door wall)"),
        Err(reason) => record_check(&mut ok, &mut fail, "hopper_live", Err(reason)),
    }
    // Plan 09 checks.
    record_check(&mut ok, &mut fail, "preview_wire_golden", selftest_preview::check_wire_golden());
    record_check(&mut ok, &mut fail, "preview_idle", selftest_preview::check_idle(server).await);
    record_check(&mut ok, &mut fail, "portal_state_resolved", selftest_preview::check_portal_state());
    record_check(&mut ok, &mut fail, "sample_job_budget", selftest_preview::check_sample_job_budget());
    record_check(&mut ok, &mut fail, "viewer_index", selftest_preview::check_viewer_index());
    record_check(&mut ok, &mut fail, "preview_incremental", selftest_preview::check_incremental());
    record_check(&mut ok, &mut fail, "preview_forms", crate::selftest_forms::check_forms());
    record_check(&mut ok, &mut fail, "preview_forms_registry", crate::selftest_forms::check_forms_registry());
    // Plan 10 checks.
    record_check(&mut ok, &mut fail, "pane_states_resolved", selftest_mirrors::check_pane_states());
    record_check(&mut ok, &mut fail, "interior_idle", selftest_mirrors::check_interior_idle(server));
    record_check(&mut ok, &mut fail, "interior_incremental", selftest_mirrors::check_interior_incremental());
    record_check(&mut ok, &mut fail, "mirrors_idle", selftest_mirrors::check_mirrors_idle(server).await);
    record_check(&mut ok, &mut fail, "mirror_registry_roundtrip", selftest_mirrors::check_registry_roundtrip());
    record_check(&mut ok, &mut fail, "orphan_cleanup_flow", selftest_mirrors::check_orphan_cleanup());
    record_check(&mut ok, &mut fail, "mannequin_profile_golden", selftest_mirrors::check_mannequin_golden());
    record_check(&mut ok, &mut fail, "mirror_cycle", selftest_mirrors::check_mirror_cycle(server).await);
    record_check(&mut ok, &mut fail, "sleeper_flow", selftest_mirrors::check_sleeper_flow(server).await);
    record_check(&mut ok, &mut fail, "interior_scan_cost", selftest_mirrors::check_scan_cost(server));
    // Outside cache checks.
    record_check(&mut ok, &mut fail, "outside_cache_roundtrip", selftest_outside::check_roundtrip());
    record_check(&mut ok, &mut fail, "outside_cache_idle", selftest_outside::check_idle(server));
    record_check(&mut ok, &mut fail, "rotation_legacy", crate::selftest_rotation::check_legacy());
    record_check(&mut ok, &mut fail, "rotation_outside_cache", crate::selftest_rotation::check_outside_cache());
    // Plan 11 checks.
    record_check(&mut ok, &mut fail, "spectators_roundtrip", selftest_spectator::check_roundtrip());
    record_check(&mut ok, &mut fail, "spectator_hooks", selftest_spectator::check_hooks(server).await);
    record_check(&mut ok, &mut fail, "spectator_idle", selftest_spectator::check_idle(server).await);

    // Plan 12 checks.
    record_check(&mut ok, &mut fail, "holder_tracker_idle", selftest_back::check_holder_tracker_idle());
    record_check(&mut ok, &mut fail, "epoch_classify", selftest_back::check_epoch_classify().await);
    record_check(&mut ok, &mut fail, "back_menu_layout", selftest_back::check_back_menu_layout());
    match selftest_back::check_recall_container_strip(server).await {
        Ok(true) => record_check(&mut ok, &mut fail, "recall_container_strip", Ok(())),
        Ok(false) => info!("SELFTEST SKIP recall_container_strip (needs a player in a loaded chunk)"),
        Err(reason) => record_check(&mut ok, &mut fail, "recall_container_strip", Err(reason)),
    }
    let (recovery_op, recovery_done) = match selftest_transfer::start_pending_op_recovery(server).await {
        Ok(op_id) => (Some(op_id), false),
        Err(reason) => {
            selftest_transfer::cleanup_recovery();
            record_check(&mut ok, &mut fail, "pending_op_recovery", Err(reason));
            (None, true)
        }
    };

    // Plan 14 checks.
    record_check(&mut ok, &mut fail, "voice_absent_idle", crate::selftest_voice::check_voice_absent_idle());
    record_check(&mut ok, &mut fail, "dh_absent_idle", crate::selftest_voice::check_dh_absent_idle());
    record_check(&mut ok, &mut fail, "voice_table_synthetic", crate::selftest_voice::check_voice_table_synthetic(server));
    record_check(&mut ok, &mut fail, "containment_ring_safe", crate::selftest_voice::check_containment_ring_safe());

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
            combo,
            combo_done,
            completion_op,
            completion_done,
            recovery_op,
            recovery_done,
        });
    }

    tick::run_later(TICK_ADVANCE_DELAY, Job::SelftestStep(STEP_TICK_ADVANCES));
}

/// Callback from `Job::ComposeDone { target_cell, token }` for `compose_job_runs` (Plan 04 F) and
/// the Plan 06 record-level combine / detach flows.
pub fn on_compose_done(server: &Server, target_cell: i32, token: u64) {
    enum Matched {
        Compose(PendingComposeCheck),
        Combo(Box<ComboCheck>),
        None,
    }
    let matched = {
        let mut guard = ACTIVE_RUN.lock().unwrap_or_else(|e| e.into_inner());
        match guard.as_mut() {
            Some(run)
                if !run.compose_done
                    && run
                        .pending_compose
                        .as_ref()
                        .is_some_and(|p| p.token == token) =>
            {
                run.pending_compose.take().map_or(Matched::None, Matched::Compose)
            }
            Some(run)
                if !run.combo_done
                    && run.combo.as_ref().is_some_and(|c| c.tokens.contains(&token)) =>
            {
                run.combo.take().map_or(Matched::None, |c| Matched::Combo(Box::new(c)))
            }
            _ => Matched::None,
        }
    };

    match matched {
        Matched::None => {}
        Matched::Compose(pending) => {
            let result = verify_compose_result(target_cell, &pending.expected_samples);
            cleanup_compose_test_cells();
            finish_check("compose_job_runs", result, |run| run.compose_done = true);
        }
        Matched::Combo(check) => on_combo_compose_done(server, *check, token),
    }
}

/// Records one check result on the active run and prints `SELFTEST DONE` when everything ended.
fn finish_check(name: &str, result: Result<(), String>, mark: impl FnOnce(&mut ActiveRun)) {
    let finished = {
        let mut guard = ACTIVE_RUN.lock().unwrap_or_else(|e| e.into_inner());
        let Some(run) = guard.as_mut() else {
            return;
        };
        record_check(&mut run.ok, &mut run.fail, name, result);
        mark(run);
        if run.all_done() { guard.take() } else { None }
    };
    if let Some(done_run) = finished {
        info!("SELFTEST DONE ok={} fail={}", done_run.ok, done_run.fail);
    }
}

fn put_combo_back(check: ComboCheck) {
    let mut guard = ACTIVE_RUN.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(run) = guard.as_mut() {
        run.combo = Some(check);
    }
}

fn on_combo_compose_done(server: &Server, mut check: ComboCheck, token: u64) {
    check.tokens.retain(|t| *t != token);
    if !check.tokens.is_empty() {
        put_combo_back(check);
        return;
    }
    match check.phase {
        ComboPhase::Combine => match verify_combine_result().and_then(|()| start_detach_flow(server, check)) {
            Ok(next) => {
                // `combine_records_flow` is counted as soon as its result is known; the detach
                // phase continues in the background.
                {
                    let mut guard = ACTIVE_RUN.lock().unwrap_or_else(|e| e.into_inner());
                    if let Some(run) = guard.as_mut() {
                        record_check(&mut run.ok, &mut run.fail, "combine_records_flow", Ok(()));
                    }
                }
                put_combo_back(next);
            }
            Err(reason) => {
                cleanup_combo_cells();
                finish_check("combine_records_flow", Err(reason), |run| {
                    run.combo_done = true;
                });
            }
        },
        ComboPhase::Detach => {
            let result = verify_detach_result();
            cleanup_combo_cells();
            finish_check("detach_records_flow", result, |run| run.combo_done = true);
        }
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

            if let Some(op_id) = run.completion_op
                && (!combine::is_pending(op_id) || elapsed >= ASYNC_MAX_TICKS)
            {
                let result = if combine::is_pending(op_id) {
                    let _ = combine::abort(op_id);
                    Err(format!("combination did not complete within {elapsed} ticks"))
                } else {
                    verify_completion_flow()
                };
                cleanup_completion_flow();
                record_check(&mut run.ok, &mut run.fail, "combine_completion_flow", result);
                run.completion_op = None;
                run.completion_done = true;
            }

            if let Some(op_id) = run.recovery_op
                && (!combine::is_pending(op_id) || elapsed >= ASYNC_MAX_TICKS)
            {
                let result = if combine::is_pending(op_id) {
                    let _ = combine::abort(op_id);
                    Err(format!("recovery did not complete within {elapsed} ticks"))
                } else {
                    selftest_transfer::verify_recovery()
                };
                selftest_transfer::cleanup_recovery();
                record_check(&mut run.ok, &mut run.fail, "pending_op_recovery", result);
                run.recovery_op = None;
                run.recovery_done = true;
            }

            if !run.combo_done && elapsed >= ASYNC_MAX_TICKS {
                let _ = run.combo.take();
                cleanup_combo_cells();
                record_check(
                    &mut run.ok,
                    &mut run.fail,
                    "combine_records_flow",
                    Err(format!("ComposeDone did not fire within {elapsed} ticks")),
                );
                run.combo_done = true;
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
        "world|minecraft:overworld",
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
        "world|minecraft:overworld",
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

async fn check_item_jar_roundtrip() -> Result<(), String> {
    let jar_id = state::random_jar_id();
    let assembly = JarAssembly::new(vec![
        JarPart::new(0, 0, 0, 2, 1, 1).map_err(|e| e.to_string())?,
        JarPart::new(1, 1, 0, 1, 2, 1).map_err(|e| e.to_string())?,
    ])
    .map_err(|e| e.to_string())?;
    let scale = 48;
    let occupants = vec!["Alex".to_owned()];
    let stack = items::make_jar(Some(jar_id), &assembly, scale, &occupants, Some("Test Jar")).await;

    if !items::is_jar(&stack).await {
        return Err("is_jar returned false".to_owned());
    }
    if items::is_portal_side(&stack).await {
        return Err("is_portal_side returned true on jar".to_owned());
    }
    let got_id = items::jar_id(&stack).await;
    if got_id != Some(jar_id) {
        return Err(format!("jar_id mismatch: expected {jar_id}, got {got_id:?}"));
    }
    if items::jar_scale(&stack).await != scale {
        return Err(format!(
            "jar_scale mismatch: expected {scale}, got {}",
            items::jar_scale(&stack).await
        ));
    }
    let decoded = items::jar_assembly(&stack)
        .await.ok_or_else(|| "jar_assembly returned None".to_owned())?;
    if decoded != assembly {
        return Err(format!("jar_assembly mismatch: {decoded:?} != {assembly:?}"));
    }
    let name = items::custom_name_plain(&stack).await;
    if name.as_deref() != Some("Test Jar") {
        return Err(format!("custom_name_plain mismatch: got {name:?}"));
    }
    let has_max_stack = stack
        .get_components()
        .await
        .iter()
        .any(|c| c.component == DataComponent::MaxStackSize);
    if !has_max_stack {
        return Err("MaxStackSize component missing from jar item".to_owned());
    }
    Ok(())
}

async fn check_item_portal_side() -> Result<(), String> {
    let stack = items::make_portal_side().await;
    if !items::is_portal_side(&stack).await {
        return Err("is_portal_side returned false".to_owned());
    }
    if items::is_jar(&stack).await {
        return Err("is_jar returned true on portal side".to_owned());
    }
    let name = items::custom_name_plain(&stack).await;
    if name.as_deref() != Some(item_codec::PORTAL_SIDE_NAME) {
        return Err(format!(
            "portal side name mismatch: expected {:?}, got {name:?}",
            item_codec::PORTAL_SIDE_NAME
        ));
    }
    let lore = stack.get_lore().await;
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
    tick::log_phase_times();
    Ok(())
}

fn check_interior_world_exists(server: &Server) -> Result<(), String> {
    let name = interior::world_name();
    let Some(world) = crate::worlds::by_key(server, &name) else {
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
        // West and north margin slabs sit at min-1 (in the previous pitch square or negative coords).
        for (x, z) in [(cell.min_x - 1, cell.min_z), (cell.min_x, cell.min_z - 1)] {
            let near = layout::cells_near(x, z, pitch);
            if !near.contains(&Some(idx)) {
                return Err(format!(
                    "layout::cells_near({x}, {z}, {pitch}) = {near:?}, expected to contain Some({idx})"
                ));
            }
            let chunk_cells = layout::cells_for_chunk(x >> 4, z >> 4, pitch);
            if !chunk_cells.contains(&idx) {
                return Err(format!(
                    "layout::cells_for_chunk({}, {}, {pitch}) = {chunk_cells:?}, expected to contain {idx}",
                    x >> 4,
                    z >> 4
                ));
            }
        }
    }
    Ok(())
}

fn check_shell_plan_single_cell(server: &Server) -> Result<(), String> {
    let name = interior::world_name();
    let Some(world) = crate::worlds::by_key(server, &name) else {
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
    let (cx0, cz0, cx1, cz1) = geo.shell_chunk_range();
    if cx0 != -1 || cz0 != -1 {
        return Err(format!(
            "cell 0 margin shell chunk range expected to start at (-1, -1), got ({cx0}, {cz0})"
        ));
    }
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

    if shell::shell_fills(&geo, -1, 0, min_y, max_y).is_empty()
        || shell::shell_fills(&geo, 0, -1, min_y, max_y).is_empty()
    {
        return Err("west/north margin chunks (-1, 0) and (0, -1) produced 0 shell fills".to_owned());
    }
    if !shell::shell_fills(&geo, -1, -1, min_y, max_y).is_empty() {
        return Err("corner chunk (-1, -1) should have 0 margin shell fills".to_owned());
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
    check_wjs1_strip_roundtrip()
}

/// Plan 15 Stage B: a padding-era `WJS1` file is stripped of its padding barriers when it is
/// loaded, saved as `WJS2`, never stripped again; the top-cap layer of a jar at the world top
/// keeps its barrier.
fn check_wjs1_strip_roundtrip() -> Result<(), String> {
    use wiaj_core::legacy_shell::is_padding_shell_block;

    const STRIP_CELL: i32 = -40;
    const CAP_CELL: i32 = -41;
    let stone = palette::string_to_state("minecraft:stone")
        .ok_or_else(|| "failed to resolve minecraft:stone".to_owned())?;
    let barrier = interior::generator::resolve_barrier_state()
        .ok_or_else(|| "failed to resolve minecraft:barrier".to_owned())?;
    let max_y = interior::generator::interior_max_y().saturating_sub(1);
    let scale = 8;

    let cleanup = || {
        content::forget_cell(STRIP_CELL);
        content::forget_cell(CAP_CELL);
    };
    let run = || -> Result<(), String> {
        let write_v1 = |cell: i32, snap: &Snapshot| -> Result<(), String> {
            let bytes = wiaj_core::snapshot_codec::encode_v1(snap, &palette::state_to_string);
            storage::ensure_dir(storage::CELLS_DIR).map_err(|e| e.to_string())?;
            storage::write_atomic_bytes(&content::cell_file(cell), &bytes).map_err(|e| e.to_string())?;
            state::with_snapshots(|cache| {
                cache.entries.remove(&cell);
            });
            Ok(())
        };
        let magic_of = |cell: i32| -> Result<Vec<u8>, String> {
            let bytes = storage::read_bytes(&content::cell_file(cell))
                .map_err(|e| e.to_string())?
                .ok_or_else(|| "snapshot file missing".to_owned())?;
            Ok(bytes.get(..4).map(<[u8]>::to_vec).unwrap_or_default())
        };

        // Two cells side by side, base y 64: padding barriers everywhere on the shell, a stone
        // block on the old floor layer, a barrier a player put inside the room.
        let geo = CellGeo {
            min: [0, 64, 0],
            scale,
            assembly: JarAssembly::new(vec![JarPart::new(0, 0, 0, 2, 1, 1).map_err(|e| e.to_string())?])
                .map_err(|e| e.to_string())?,
        };
        let mut old = Snapshot::new(scale);
        for x in 0..2 * scale {
            for y in 0..scale {
                for z in 0..scale {
                    if is_padding_shell_block(&geo, x, 64 + y, z) {
                        old.set([x, y, z], barrier);
                    }
                }
            }
        }
        old.set([3, 3, 3], barrier); // inside the room: content
        old.set([4, 0, 4], stone); // on the old floor layer: replaces the barrier there
        write_v1(STRIP_CELL, &old)?;
        if !content::ensure_loaded_with_geo(STRIP_CELL, Some(&geo)) {
            return Err("the WJS1 snapshot did not load".to_owned());
        }
        let probe = |cell: i32, p: [i32; 3]| content::with_snapshot(cell, |s| s.map(|s| s.get(p)));
        for (p, want, what) in [
            ([0, 0, 0], AIR_STATE, "old corner"),
            ([9, 7, 4], AIR_STATE, "old ceiling"),
            ([0, 3, 3], AIR_STATE, "old west wall"),
            ([15, 3, 3], AIR_STATE, "old east wall"),
            ([3, 3, 3], barrier, "room barrier"),
            ([4, 0, 4], stone, "floor stone"),
        ] {
            if probe(STRIP_CELL, p) != Some(want) {
                return Err(format!("{what} at {p:?} is {:?} after the strip", probe(STRIP_CELL, p)));
            }
        }
        content::flush_dirty(true);
        if magic_of(STRIP_CELL)? != b"WJS2" {
            return Err("the stripped snapshot was not saved as WJS2".to_owned());
        }
        // A WJS2 file is never stripped: a barrier put on the old wall layer is content.
        content::with_snapshot_mut(STRIP_CELL, scale, |snap| snap.set([0, 3, 3], barrier));
        content::flush_dirty(true);
        state::with_snapshots(|cache| {
            cache.entries.remove(&STRIP_CELL);
        });
        if !content::ensure_loaded_with_geo(STRIP_CELL, Some(&geo)) || probe(STRIP_CELL, [0, 3, 3]) != Some(barrier) {
            return Err("a barrier in a WJS2 snapshot was stripped".to_owned());
        }

        // Top cap: a jar whose top layer is the last layer of the world keeps it as its shell.
        let cap_geo = CellGeo {
            min: [0, max_y + 1 - scale, 0],
            scale,
            assembly: JarAssembly::single(),
        };
        let mut cap = Snapshot::new(scale);
        for x in 0..scale {
            for y in 0..scale {
                for z in 0..scale {
                    if is_padding_shell_block(&cap_geo, x, cap_geo.min[1] + y, z) {
                        cap.set([x, y, z], barrier);
                    }
                }
            }
        }
        write_v1(CAP_CELL, &cap)?;
        if !content::ensure_loaded_with_geo(CAP_CELL, Some(&cap_geo)) {
            return Err("the top-cap WJS1 snapshot did not load".to_owned());
        }
        if probe(CAP_CELL, [4, scale - 1, 4]) != Some(barrier) {
            return Err("the top-cap layer lost its barrier".to_owned());
        }
        if probe(CAP_CELL, [4, 0, 4]) != Some(AIR_STATE) || probe(CAP_CELL, [0, 3, 3]) != Some(AIR_STATE) {
            return Err("the top-cap jar kept padding barriers below its cap".to_owned());
        }
        Ok(())
    };
    let result = run();
    cleanup();
    result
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

// ---------------------------------------------------------------------------------------------
// Plan 06 checks
// ---------------------------------------------------------------------------------------------

fn check_combine_reservation() -> Result<(), String> {
    let a = JarId::from_u128(0x5e1f_7e57_0000_0000_0000_0000_0000_00a1);
    let b = JarId::from_u128(0x5e1f_7e57_0000_0000_0000_0000_0000_00b2);
    let c = JarId::from_u128(0x5e1f_7e57_0000_0000_0000_0000_0000_00c3);
    if !hooks::reserve(a, Some(b)) {
        return Err("first reserve(a, b) failed".to_owned());
    }
    if !(hooks::is_reserved(a) && hooks::is_reserved(b)) {
        hooks::release_all(&[a, b]);
        return Err("reserve(a, b) did not reserve both ids".to_owned());
    }
    let second_a = hooks::reserve(a, None);
    let second_b = hooks::reserve(b, None);
    let third = hooks::reserve(c, Some(a));
    let c_leaked = hooks::is_reserved(c);
    hooks::release(a, Some(b)); // no records -> no CheckDeleted job
    let leftover = hooks::is_reserved(a) || hooks::is_reserved(b);
    if second_a || second_b || third {
        return Err("a second reservation of an already reserved jar was accepted".to_owned());
    }
    if c_leaked {
        hooks::release_all(&[c]);
        return Err("a failed reserve(c, a) left c reserved".to_owned());
    }
    if leftover {
        return Err("release did not clear the reservation".to_owned());
    }
    if !hooks::reserve_extra(c) || hooks::reserve_extra(c) {
        hooks::release_all(&[c]);
        return Err("reserve_extra semantics are wrong".to_owned());
    }
    hooks::release_all(&[c]);
    if hooks::is_reserved(c) {
        return Err("release_all did not clear the extra reservation".to_owned());
    }
    if combine::pending_count() != 0 {
        info!("SELFTEST INFO combine_reservation: {} real operation(s) pending", combine::pending_count());
    }
    Ok(())
}

fn check_doomed_flow() -> Result<(), String> {
    use wiaj_core::doomed::GRACE_TICKS;
    // `saw` on an empty list must be a no-op without touching anything else.
    doomed::saw(JarId::from_u128(0x5e1f_7e57_0000_0000_0000_0000_0000_00d4));

    let mut scratch = JarRepository::empty();
    let id = JarId::from_u128(0x5e1f_7e57_0000_0000_0000_0000_0000_00e5);
    scratch
        .create_carried(
            id,
            None,
            "selftest",
            0,
            0,
            0,
            None,
            0,
            0,
            0,
            COMBO_SCALE,
            &JarAssembly::single(),
        )
        .map_err(|e| e.to_string())?;
    if !scratch.doom_add(id, GRACE_TICKS) {
        return Err("doom_add refused an existing jar".to_owned());
    }
    let json = scratch.to_json();
    let loaded = JarRepository::from_json(&json).map_err(|e| e.to_string())?;
    if loaded.repo.doomed().remaining(id) != Some(GRACE_TICKS) {
        return Err("doomed list did not survive the jars.json roundtrip".to_owned());
    }
    let mut repo = loaded.repo;
    if !repo.doom_advance(GRACE_TICKS - 1).is_empty() {
        return Err("doomed jar expired early".to_owned());
    }
    if repo.doom_advance(1) != vec![id] {
        return Err("doomed jar did not expire on time".to_owned());
    }
    Ok(())
}

fn combo_state(name: &str) -> Result<u16, String> {
    palette::string_to_state(name).ok_or_else(|| format!("failed to resolve {name}"))
}

fn test_geo(assembly: &JarAssembly) -> CellGeo {
    CellGeo {
        min: [0, 64, 0],
        scale: COMBO_SCALE,
        assembly: assembly.clone(),
    }
}

/// `combine_records_flow` (Plan 06 E): the record-level flow of an attachment against a scratch
/// repository: planner -> portal/offset math -> `replace_in_new_cell` -> the real
/// `compose_into` job path for cells -10/-11 -> -12.
fn start_combine_flow(server: &Server) -> Result<ComboCheck, String> {
    let stone = combo_state("minecraft:stone")?;
    let dirt = combo_state("minecraft:dirt")?;
    let barrier = combo_state("minecraft:barrier")?;

    let mut scratch = JarRepository::empty();
    let target = scratch
        .create(
            JarId::from_u128(0x5e1f_7e57_0000_0000_0000_0000_0000_0001),
            None,
            "selftest",
            100,
            64,
            100,
            Face::North,
            COMBO_SCALE,
            &JarAssembly::single(),
        )
        .map_err(|e| e.to_string())?;
    let source = scratch
        .create_carried(
            JarId::from_u128(0x5e1f_7e57_0000_0000_0000_0000_0000_0002),
            None,
            "selftest",
            0,
            0,
            0,
            None,
            0,
            0,
            0,
            COMBO_SCALE,
            &JarAssembly::single(),
        )
        .map_err(|e| e.to_string())?;

    let candidates = CombinationPlanner::attachment_candidates(
        &target,
        100,
        64,
        100,
        Face::East,
        source.interior_assembly(),
        9,
        320,
        256,
    );
    let plan = candidates
        .first()
        .ok_or_else(|| "planner returned no candidate".to_owned())?;
    let (face, cell, adopted) = planner::combined_portal(&target, Some(&source), plan);
    if face != Some(Face::North) || cell != [0, 0, 0] || adopted {
        return Err(format!("unexpected combined portal {face:?} {cell:?} adopted={adopted}"));
    }
    let offsets = planner::attachment_offsets(&target, plan);
    if offsets.target_offset != [0, 0, 0] || offsets.source_offset != [1, 0, 0] {
        return Err(format!("unexpected offsets {offsets:?}"));
    }
    let combined = scratch
        .replace_in_new_cell(
            &target,
            "selftest",
            offsets.global_min[0],
            offsets.global_min[1],
            offsets.global_min[2],
            face,
            cell[0],
            cell[1],
            cell[2],
            plan.global(),
            true,
        )
        .map_err(|e| e.to_string())?;
    if combined.id() != target.id() || combined.cell() == target.cell() || combined.outside_assembly().width() != 2 {
        return Err("replace_in_new_cell did not keep the id / allocate a new cell".to_owned());
    }

    // The target is a padding-era snapshot (`WJS1`): its barriers on the old east wall (the face
    // that gets joined), west wall and floor are padding and must be stripped when the compose job
    // loads it. The source is a margin snapshot (`WJS2`): the barrier on its west layer is content
    // and is copied.
    let mut snap_a = Snapshot::new(COMBO_SCALE);
    snap_a.set([2, 2, 2], stone);
    for p in [[15, 5, 5], [0, 5, 5], [5, 0, 5]] {
        snap_a.set(p, barrier);
    }
    let mut snap_b = Snapshot::new(COMBO_SCALE);
    snap_b.set([3, 4, 5], dirt);
    snap_b.set([0, 5, 5], barrier);
    let old_bytes = wiaj_core::snapshot_codec::encode_v1(&snap_a, &palette::state_to_string);
    storage::ensure_dir(storage::CELLS_DIR).map_err(|e| e.to_string())?;
    storage::write_atomic_bytes(&content::cell_file(TEST_COMBO_A_CELL), &old_bytes).map_err(|e| e.to_string())?;
    state::with_snapshots(|cache| {
        cache.entries.remove(&TEST_COMBO_A_CELL);
    });
    content::put(TEST_COMBO_B_CELL, snap_b);

    let sources = [
        content::ComposeSource {
            cell: TEST_COMBO_A_CELL,
            jar_id: None,
            source_geo: test_geo(target.interior_assembly()),
            offset_cells: offsets.target_offset,
            cells: target.interior_assembly().cells().to_vec(),
        },
        content::ComposeSource {
            cell: TEST_COMBO_B_CELL,
            jar_id: None,
            source_geo: test_geo(source.interior_assembly()),
            offset_cells: offsets.source_offset,
            cells: source.interior_assembly().cells().to_vec(),
        },
    ];
    let token = content::compose_into(
        server,
        TEST_COMBO_OUT_CELL,
        test_geo(combined.interior_assembly()),
        &sources,
    )?;
    Ok(ComboCheck {
        phase: ComboPhase::Combine,
        tokens: vec![token],
        combined,
        scratch,
    })
}

fn expect_blocks(cell: i32, present: &[([i32; 3], u16)], air: &[[i32; 3]]) -> Result<(), String> {
    content::with_snapshot(cell, |opt| {
        let Some(snap) = opt else {
            return Err(format!("snapshot of cell {cell} missing"));
        };
        for &(pos, want) in present {
            let got = snap.get(pos);
            if got != want {
                return Err(format!("cell {cell}: block at {pos:?} is {got}, expected {want}"));
            }
        }
        for &pos in air {
            let got = snap.get(pos);
            if got != AIR_STATE {
                return Err(format!("cell {cell}: block at {pos:?} is {got}, expected air"));
            }
        }
        Ok(())
    })
}

fn verify_combine_result() -> Result<(), String> {
    let stone = combo_state("minecraft:stone")?;
    let dirt = combo_state("minecraft:dirt")?;
    let barrier = combo_state("minecraft:barrier")?;
    // Margin model: the shell lies outside the cell boxes, so a barrier of a margin snapshot on the
    // joined face (x = 0 -> 16 of the source) is ordinary content and copied intact, while the
    // padding barriers of the padding-era target (east wall x = 15, west wall, floor) are gone.
    expect_blocks(
        TEST_COMBO_OUT_CELL,
        &[
            ([2, 2, 2], stone),
            ([COMBO_SCALE + 3, 4, 5], dirt),
            ([COMBO_SCALE, 5, 5], barrier),
        ],
        &[[7, 7, 7], [15, 5, 5], [0, 5, 5], [5, 0, 5]],
    )
}

/// `detach_records_flow` (Plan 06 E): detaches the source part again: planner -> records ->
/// two compose jobs (-12 -> -13 remaining, -12 -> -14 detached) sharing a countdown.
fn start_detach_flow(server: &Server, check: ComboCheck) -> Result<ComboCheck, String> {
    let ComboCheck {
        mut scratch,
        combined,
        ..
    } = check;
    let plan = CombinationPlanner::detach(&combined, 1, 0, 0)
        .map_err(|e| e.to_string())?
        .ok_or_else(|| "no detachment plan".to_owned())?;
    if plan.remaining_portal != Some(Face::North) || plan.detached_portal.is_some() {
        return Err("the portal did not stay with the remaining jar".to_owned());
    }
    let part = plan.detached_part;
    let remaining = scratch
        .replace_in_new_cell(
            &combined,
            "selftest",
            combined.x().wrapping_add(plan.shift_x),
            combined.y().wrapping_add(plan.shift_y),
            combined.z().wrapping_add(plan.shift_z),
            plan.remaining_portal,
            plan.remaining_portal_x,
            plan.remaining_portal_y,
            plan.remaining_portal_z,
            &plan.remaining,
            true,
        )
        .map_err(|e| e.to_string())?;
    let detached = scratch
        .create_carried(
            JarId::from_u128(0x5e1f_7e57_0000_0000_0000_0000_0000_0003),
            None,
            "selftest",
            combined.x().wrapping_add(part.x()),
            combined.y().wrapping_add(part.y()),
            combined.z().wrapping_add(part.z()),
            plan.detached_portal,
            plan.detached_portal_x,
            plan.detached_portal_y,
            plan.detached_portal_z,
            combined.scale(),
            &plan.detached,
        )
        .map_err(|e| e.to_string())?;
    if remaining.id() != combined.id() || remaining.cell() == combined.cell() || detached.placed()
    {
        return Err("detached records are inconsistent".to_owned());
    }

    let old_geo = test_geo(combined.interior_assembly());
    let t_detached = content::compose_into(
        server,
        TEST_DETACH_DETACHED_CELL,
        test_geo(detached.interior_assembly()),
        &[content::ComposeSource {
            cell: TEST_COMBO_OUT_CELL,
            jar_id: None,
            source_geo: old_geo.clone(),
            offset_cells: [
                part.x().wrapping_neg(),
                part.y().wrapping_neg(),
                part.z().wrapping_neg(),
            ],
            cells: plan.detached_cells.iter().copied().collect(),
        }],
    )?;
    let t_remaining = content::compose_into(
        server,
        TEST_DETACH_REMAINING_CELL,
        test_geo(remaining.interior_assembly()),
        &[content::ComposeSource {
            cell: TEST_COMBO_OUT_CELL,
            jar_id: None,
            source_geo: old_geo,
            offset_cells: [
                plan.shift_x.wrapping_neg(),
                plan.shift_y.wrapping_neg(),
                plan.shift_z.wrapping_neg(),
            ],
            cells: plan.remaining_cells.iter().copied().collect(),
        }],
    )?;
    Ok(ComboCheck {
        phase: ComboPhase::Detach,
        tokens: vec![t_detached, t_remaining],
        combined,
        scratch,
    })
}

fn verify_detach_result() -> Result<(), String> {
    let stone = combo_state("minecraft:stone")?;
    let dirt = combo_state("minecraft:dirt")?;
    expect_blocks(
        TEST_DETACH_REMAINING_CELL,
        &[([2, 2, 2], stone)],
        &[[COMBO_SCALE + 3, 4, 5], [3, 4, 5]],
    )?;
    expect_blocks(
        TEST_DETACH_DETACHED_CELL,
        &[([3, 4, 5], dirt)],
        &[[2, 2, 2]],
    )
}

/// `combine_completion_flow` (Plan 06 A2 completion, C1): registers a real [`combine`] operation
/// whose records exist only in memory (negative cells, never in the global repository), runs
/// the real compose job and lets `ComposeDone` drive `combine::finish`. Two fake **offline**
/// sessions (one per old cell) must be relocated to the matching position of the new cell, the
/// old snapshots forgotten and the reservation released.
fn start_completion_flow(server: &Server) -> Result<u64, String> {
    use wiaj_core::relocate::RelocTarget;

    let stone = combo_state("minecraft:stone")?;
    let dirt = combo_state("minecraft:dirt")?;
    let tid = JarId::from_u128(TEST_DONE_TARGET_ID);
    let sid = JarId::from_u128(TEST_DONE_SOURCE_ID);
    let single = JarAssembly::single();
    let wide = JarAssembly::cuboid(2, 1, 1).map_err(|e| e.to_string())?;
    let make = |id: JarId, cell: i32, door: Option<Face>, assembly: &JarAssembly, placed: bool| {
        JarRecord::new(
            id,
            None,
            "selftest",
            100,
            64,
            100,
            door,
            0,
            0,
            0,
            cell,
            COMBO_SCALE,
            assembly.parts().to_vec(),
            placed,
        )
        .map_err(|e| e.to_string())
    };
    let target = make(tid, TEST_DONE_TARGET_CELL, Some(Face::North), &single, true)?;
    let source = make(sid, TEST_DONE_SOURCE_CELL, None, &single, false)?;
    let combined = make(tid, TEST_DONE_OUT_CELL, Some(Face::North), &wide, true)?;

    let old_geo = test_geo(&single);
    let new_geo = CellGeo {
        min: [1000, 64, 0],
        scale: COMBO_SCALE,
        assembly: wide.clone(),
    };
    let cells_of = |a: &JarAssembly| -> std::collections::HashSet<Cell> {
        a.cells().iter().copied().collect()
    };

    let mut snap_t = Snapshot::new(COMBO_SCALE);
    snap_t.set([2, 2, 2], stone);
    let mut snap_s = Snapshot::new(COMBO_SCALE);
    snap_s.set([3, 4, 5], dirt);
    content::put(TEST_DONE_TARGET_CELL, snap_t);
    content::put(TEST_DONE_SOURCE_CELL, snap_s);

    if !hooks::reserve(tid, Some(sid)) {
        return Err("could not reserve the test jars".to_owned());
    }
    let session = |pos: [f64; 3]| Session {
        jar: tid,
        pos,
        yaw: 10.0,
        pitch: 5.0,
        pending_until: None,
    };
    state::with_sessions(|s| {
        s.insert(PlayerId::from_u128(TEST_DONE_PLAYER_1), session([5.5, 66.0, 5.5]));
        s.insert(
            PlayerId::from_u128(TEST_DONE_PLAYER_2),
            Session {
                jar: sid,
                ..session([3.5, 66.0, 3.5])
            },
        );
    });

    let op = combine::PendingOp {
        kind: combine::OpKind::Attach {
            target: target.clone(),
            combined: combined.clone(),
            source: Some(source.clone()),
        },
        old_cells: vec![
            combine::OldCell {
                old_jar: tid,
                old_cell: TEST_DONE_TARGET_CELL,
                old_geo: old_geo.clone(),
                targets: vec![RelocTarget {
                    jar: tid,
                    new_geo: new_geo.clone(),
                    offset_cells: [0, 0, 0],
                    cells: cells_of(&single),
                }],
            },
            combine::OldCell {
                old_jar: sid,
                old_cell: TEST_DONE_SOURCE_CELL,
                old_geo: old_geo.clone(),
                targets: vec![RelocTarget {
                    jar: tid,
                    new_geo: new_geo.clone(),
                    offset_cells: [1, 0, 0],
                    cells: cells_of(&single),
                }],
            },
        ],
        tokens_left: 0,
        fallback: tid,
        record: None,
    };
    let op_id = combine::begin(op).ok_or_else(|| "combine::begin failed".to_owned())?;
    let sources = [
        content::ComposeSource {
            cell: TEST_DONE_TARGET_CELL,
            jar_id: None,
            source_geo: old_geo.clone(),
            offset_cells: [0, 0, 0],
            cells: single.cells().to_vec(),
        },
        content::ComposeSource {
            cell: TEST_DONE_SOURCE_CELL,
            jar_id: None,
            source_geo: old_geo,
            offset_cells: [1, 0, 0],
            cells: single.cells().to_vec(),
        },
    ];
    match content::compose_into(server, TEST_DONE_OUT_CELL, new_geo, &sources) {
        Ok(token) => {
            combine::register_token(op_id, token);
            Ok(op_id)
        }
        Err(err) => {
            let _ = combine::abort(op_id);
            Err(err)
        }
    }
}

fn verify_completion_flow() -> Result<(), String> {
    let stone = combo_state("minecraft:stone")?;
    let dirt = combo_state("minecraft:dirt")?;
    let tid = JarId::from_u128(TEST_DONE_TARGET_ID);
    let sid = JarId::from_u128(TEST_DONE_SOURCE_ID);

    let p1 = state::with_sessions(|s| s.get(PlayerId::from_u128(TEST_DONE_PLAYER_1)).cloned())
        .flatten()
        .ok_or_else(|| "session of occupant 1 vanished".to_owned())?;
    // Target part: offset 0 -> x + 1000.
    if p1.jar != tid || p1.pos != [1005.5, 66.0, 5.5] || p1.pending_until.is_some() {
        return Err(format!("occupant 1 relocated wrongly: {p1:?}"));
    }
    let p2 = state::with_sessions(|s| s.get(PlayerId::from_u128(TEST_DONE_PLAYER_2)).cloned())
        .flatten()
        .ok_or_else(|| "session of occupant 2 vanished".to_owned())?;
    // Source part: offset 1 cell (16 blocks) -> x + 1000 + 16, and the source id is gone.
    if p2.jar != tid || p2.pos != [1019.5, 66.0, 3.5] || (p2.yaw - 10.0).abs() > f32::EPSILON {
        return Err(format!("occupant 2 relocated wrongly: {p2:?}"));
    }
    if hooks::is_reserved(tid) || hooks::is_reserved(sid) {
        return Err("the reservation was not released".to_owned());
    }
    for cell in [TEST_DONE_TARGET_CELL, TEST_DONE_SOURCE_CELL] {
        let gone = content::with_snapshot(cell, |o| o.is_none());
        if !gone {
            return Err(format!("old snapshot of cell {cell} was not forgotten"));
        }
    }
    expect_blocks(
        TEST_DONE_OUT_CELL,
        &[([2, 2, 2], stone), ([COMBO_SCALE + 3, 4, 5], dirt)],
        &[],
    )
}

fn cleanup_completion_flow() {
    state::with_sessions(|s| {
        s.remove(PlayerId::from_u128(TEST_DONE_PLAYER_1));
        s.remove(PlayerId::from_u128(TEST_DONE_PLAYER_2));
    });
    hooks::release_all(&[
        JarId::from_u128(TEST_DONE_TARGET_ID),
        JarId::from_u128(TEST_DONE_SOURCE_ID),
    ]);
    for cell in [TEST_DONE_TARGET_CELL, TEST_DONE_SOURCE_CELL, TEST_DONE_OUT_CELL] {
        content::forget_cell(cell);
    }
}

fn cleanup_combo_cells() {
    for cell in [
        TEST_COMBO_A_CELL,
        TEST_COMBO_B_CELL,
        TEST_COMBO_OUT_CELL,
        TEST_DETACH_REMAINING_CELL,
        TEST_DETACH_DETACHED_CELL,
    ] {
        content::forget_cell(cell);
    }
}

async fn check_deferred_roundtrip() -> Result<(), String> {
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

    let result: Result<(), String> = async {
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
    }
    .await;

    for id in pushed_ids {
        let _ = deferred::remove_by_id(id);
    }
    storage::force_save_deferred();

    result
}

async fn check_deferred_idle_cost(server: &Server) -> Result<(), String> {
    if deferred::len() > 0 {
        info!(
            "SELFTEST INFO deferred_idle_cost: queue has {} real pending actions, skipping empty-queue assertion",
            deferred::len()
        );
        return Ok(());
    }
    let mut budget = Budget::new(Instant::now() + Duration::from_millis(5), u32::MAX);
    let probes = deferred::probe_now(server, &mut budget).await;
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
    let Some(world) = crate::worlds::by_key(server, &name) else {
        info!("SELFTEST INFO block_read_4096_bench: skipped (interior world unavailable)");
        return;
    };
    let loaded = world.is_chunk_loaded(0, 0);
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

/// `piston_line_helper` (plan 16 phase 4, V5): the piston and explosion events name their world and
/// their blocks. A placed (record-only) jar in a world no real jar uses: a piston whose block list
/// has one of its blocks is blocked, the same coordinates in another world are not; an explosion's
/// list loses exactly the jar block. The core push-line helper of 1.2.0 is still checked.
fn check_piston_line_helper() -> Result<(), String> {
    use pumpkin_plugin_api::world::BlockPos;
    use wiaj_core::interaction::piston_may_touch;
    let piston = [100, 70, 100];
    if !piston_may_touch(piston, Face::South, |p| p == [100, 70, 113]) || piston_may_touch(piston, Face::South, |p| p == [100, 70, 114]) {
        return Err("core push line: 13 blocks are reached, 14 are not".to_owned());
    }
    let world = "selftest|minecraft:piston";
    let other = "selftest|minecraft:elsewhere";
    let jar = JarId::from_u128(0x5e1f_7e57_0000_0000_0000_0000_0000_0071);
    let rec = crate::selftest_transfer::record(jar, -71, Some(Face::North), &wiaj_core::assembly::JarAssembly::single(), true, world)?;
    // The record's origin is (10, 64, 20). Put, test, remove: no await in between.
    state::with_repo(|r| r.put(rec));
    let bp = |x: i32, y: i32, z: i32| BlockPos { x, y, z };
    let jar_block = bp(10, 64, 20);
    let blocked = crate::listener::protect::piston_blocked(world, &[bp(10, 64, 21), jar_block]);
    let free = crate::listener::protect::piston_blocked(world, &[bp(10, 64, 21), bp(11, 64, 20)]);
    let elsewhere = crate::listener::protect::piston_blocked(other, &[jar_block]);
    let mut list = vec![bp(9, 64, 20), jar_block, bp(10, 65, 20)];
    let stripped = crate::listener::protect::strip_jar_blocks(world, &mut list);
    let mut list_other = vec![jar_block];
    let stripped_other = crate::listener::protect::strip_jar_blocks(other, &mut list_other);
    state::with_repo(|r| r.remove(jar));
    if !blocked || free || elsewhere {
        return Err(format!("piston: jar block {blocked} (want true), no jar block {free}, other world {elsewhere} (want false)"));
    }
    if stripped != 1 || list.len() != 2 || list.iter().any(|p| (p.x, p.y, p.z) == (10, 64, 20)) {
        return Err(format!("explosion list: removed {stripped}, left {list:?}"));
    }
    if stripped_other != 0 || list_other.len() != 1 {
        return Err("an explosion in another world must keep the same coordinates".to_owned());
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

async fn check_integrity_sweep_idle(server: &Server) -> Result<(), String> {
    if state::with_repo(|r| r.has_placed_jars()).unwrap_or(false) {
        info!("SELFTEST INFO integrity_sweep_idle: placed jars exist, idle assertion skipped");
        return Ok(());
    }
    let before = state::with_listener(|l| (l.integrity_cursor, l.sweep_ids.len()));
    let mut budget = Budget::new(Instant::now() + Duration::from_millis(5), u32::MAX);
    let start = Instant::now();
    for _ in 0..1000 {
        crate::listener::protect::tick_integrity_sweep(server, &mut budget).await;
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

async fn check_lore_idle(server: &Server) -> Result<(), String> {
    let pending = state::with_lore(|l| l.pending.len() + usize::from(l.active_batch.is_some()))
        .unwrap_or(0);
    if pending != 0 {
        info!("SELFTEST INFO lore_idle: {pending} refresh request(s) pending, assertion skipped");
        return Ok(());
    }
    let mut budget = Budget::new(Instant::now() + Duration::from_millis(5), u32::MAX);
    let start = Instant::now();
    for _ in 0..1000 {
        crate::lore::tick_lore(server, &mut budget).await;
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

/// Failed → fallback path of `drop::drop_stack`: an unloaded chunk must yield `Failed` (stack not
/// built) and the fallback must persist a deferred `DropItem` (never lost).
async fn check_drop_stack_failure_defers(server: &Server) -> Result<(), String> {
    let world = server
        .get_all_worlds()
        .into_iter()
        .next()
        .ok_or("no world available")?;
    let name = crate::worlds::key_of(&world);
    // Far outside anything a test server ever loads: chunk (62500, 62500).
    let pos = [1_000_000.5, 90.0, 1_000_000.5];
    let (cx, cz) = (62_500, 62_500);
    if world.is_chunk_loaded(cx, cz) {
        return Err("selftest chunk unexpectedly loaded".to_owned());
    }

    let mut made = false;
    let result = crate::drop::drop_stack(server, &name, pos, async || {
        made = true;
        items::make_blank_jar().await
    }, true).await;
    if !matches!(result, crate::drop::DropResult::Failed(_)) {
        return Err(format!("drop into an unloaded chunk returned {result:?}"));
    }
    if made {
        return Err("drop_stack built the stack although it failed".to_owned());
    }
    if crate::drop::any_in_flight() {
        return Err("in-flight drop position leaked".to_owned());
    }

    let before = deferred::len();
    let id = crate::drop::give_or_defer(None, &name, pos, items::make_blank_jar)
        .await
        .ok_or("fallback did not queue a deferred drop")?;
    let queued = deferred::len().saturating_sub(before);
    let pending = deferred::has_pending(&name, cx, cz);
    let removed = deferred::remove_by_id(id);
    if queued != 1 || !pending || !removed {
        return Err(format!(
            "deferred fallback: queued={queued} pending={pending} removed={removed}"
        ));
    }
    Ok(())
}

/// Native drop (`world.drop-item-naturally`). Needs a loaded chunk (an online player); returns
/// `Ok(false)` (skipped) when none is available, e.g. in the headless smoke run.
async fn check_drop_stack_creates_item(server: &Server) -> Result<bool, String> {
    use pumpkin_plugin_api::EntityType;

    let Some(player) = server.get_all_players().into_iter().next() else {
        return Ok(false);
    };
    let world = player.get_world();
    let name = crate::worlds::key_of(&world);
    let pp = player.get_position();
    let base = [pp.0.floor() + 0.5, pp.1.floor() + 4.0, pp.2.floor() + 0.5];
    let bp = BlockPos {
        x: base[0].floor() as i32,
        y: base[1].floor() as i32,
        z: base[2].floor() as i32,
    };
    if !world.is_chunk_loaded(bp.x >> 4, bp.z >> 4) || !palette::is_air(world.get_block_state_id(bp)) {
        return Ok(false);
    }
    let near = |e: &pumpkin_plugin_api::Entity, p: [f64; 3]| {
        if !matches!(e.get_type(), EntityType::Item) {
            return false;
        }
        let q = e.get_position();
        (q.0 - p[0]).abs() <= 2.0 && (q.1 - p[1]).abs() <= 2.0 && (q.2 - p[2]).abs() <= 2.0
    };
    let before = world.get_entities().iter().filter(|e| near(e, base)).count();
    let original = world.get_block_state_id(bp);

    let start = Instant::now();
    let result = crate::drop::drop_stack(server, &name, base, items::make_blank_jar, true).await;
    info!("SELFTEST INFO drop_stack_creates_item: drop_stack took {:?} -> {result:?}", start.elapsed());
    if let crate::drop::DropResult::Failed(reason) = result {
        return Err(format!("drop_stack failed: {reason}"));
    }
    let created: Vec<pumpkin_plugin_api::Entity> =
        world.get_entities().into_iter().filter(|e| near(e, base)).collect();
    let created_n = created.len().saturating_sub(before);
    for e in &created {
        e.remove();
    }
    if created_n != 1 {
        return Err(format!("{created_n} item entities created, expected 1"));
    }
    if world.get_block_state_id(bp) != original || world.get_block_entity(bp).is_some() {
        return Err("the drop changed the block at the drop position".to_owned());
    }
    if crate::drop::any_in_flight() {
        return Err("in-flight drop position leaked".to_owned());
    }
    Ok(true)
}
