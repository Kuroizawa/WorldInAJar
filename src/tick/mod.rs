//! Single repeating 1-tick scheduler, per-tick budget, delayed-job queue, and overrun accounting
//! (Plan C1–C5).

use std::cmp::Ordering;
use std::time::{Duration, Instant};

use pumpkin_plugin_api::scheduler::{self, SchedulerExt};
use pumpkin_plugin_api::{Context, Server};
use tracing::warn;
use wiaj_core::ids::{JarId, PlayerId};

use crate::state::PlayerSnapshot;
use crate::{carrier, combine, deferred, doomed, interior, listener, lore, preview, recipes, selftest, spectator, state, storage, transfer};

/// Hard cap on delayed jobs executed in a single server tick (Plan C4).
const MAX_JOBS_PER_TICK: usize = 256;
/// Minimum ticks between overrun EMA warnings (Plan C5).
const OVERRUN_WARN_INTERVAL_TICKS: u64 = 600;
/// Smoothing factor for exponential moving average of tick wall-clock time.
const EMA_ALPHA: f64 = 0.05;

/// Data-only delayed jobs executed by tick phase 1 (Plan C4).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Job {
    /// Convert recipe marker items in a player's inventory into real jar / portal-side items.
    ConvertMarkers(PlayerId),
    /// Restore a rejoining player's persisted interior session (Plan 03 C7).
    RestoreSession { player: PlayerId, attempt: u8 },
    /// Advance an asynchronous snapshot composition job under the tick budget (Plan 04 E6).
    Compose,
    /// Completion notification for a snapshot composition job (Plan 04 E6).
    ComposeDone { target_cell: i32, token: u64 },
    /// Advance a multi-tick selftest step.
    SelftestStep(u32),
    /// Next-tick part of a jar break: pickup (or detach) once vanilla removed the glass block
    /// (Plan 05 D2, spec03 §A.4 step 7).
    AfterBreak {
        jar: JarId,
        pos: [i32; 3],
        player: Option<PlayerId>,
        detach: bool,
        /// Looks at the broken block already made (the host may remove it a moment after the
        /// next tick started, see `wiaj_core::interaction::BREAK_LOOKS`).
        attempt: u8,
    },
    /// Verifies and repairs the glass footprint of one placed jar (Plan 05 C1 / D1 / F3).
    IntegrityJar(JarId),
    /// Verifies and repairs the glass footprint of every jar with a block near `pos` after an
    /// explosion (Plan 05 F3).
    IntegrityNear { pos: [i32; 3] },
    /// Java `checkDeletedNextTick(id)` after a failed combination (Plan 06 D1, spec03 §A.33).
    CheckDeleted(JarId),
    /// Ends the "relocating" guard of an abandoned cell a while after its occupants were moved
    /// (Plan 06 C2).
    EndRelocation { cell: i32, op: u64 },
    /// Scans one player's inventory for jar items and places the jars a click named
    /// (Plan 07 C1).
    ScanPlayer {
        player: PlayerId,
        hint: carrier::ScanHint,
    },
    /// Corrective respawn check after `PlayerRespawnEvent`; `jar = None` means "leave the
    /// interior world" (Plan 07 D2).
    RespawnInsideJar { player: PlayerId, jar: Option<JarId> },
    /// `refreshAfterTransition` (spec03 §A.28): syncs the session and refreshes the lore of
    /// `jars` one tick after a transition.
    AfterTransition { player: PlayerId, jars: Vec<JarId> },
    /// Occupant-lore refresh one tick later (spec03 §A.16 / §A.17).
    RefreshLore(JarId),
    /// Teleport-guard redirect: brings a player to the jar's real-world anchor (spec03 §A.13
    /// step 7.3). The yaw / pitch travel as raw `f32` bits to keep the job `Eq`.
    GuardRedirect {
        player: PlayerId,
        jar: JarId,
        yaw_bits: u32,
        pitch_bits: u32,
    },
    /// One tick after a follow session started: latches the camera onto the carrier (Plan 11,
    /// spec03 §C.3 step 10).
    SpectatorLatch(PlayerId),
    /// A sneak asked a follower to return (Plan 11, spec03 §A.10).
    SpectatorRestore(PlayerId),
    /// Shift-right click on a jar item: starts the inspection one tick later (Plan 11, spec03
    /// §A.26 step 3.3).
    SpectatorInspect { player: PlayerId, jar: JarId },
    /// A click in the `/jar back` menu: recall or page change, one tick after the click
    /// (Plan 12 C).
    Back { player: PlayerId, action: crate::back::Action },
    /// A stale jar item (an older copy of a recalled jar) was clicked or carried: delete the
    /// copies the plugin can reach (Plan 12 D).
    PurgeStale { player: PlayerId, jar: JarId, container: bool },
    /// Marks the voice routing table dirty (a join or quit has settled).
    VoiceDirty,
}

/// Queue entry ordered as a min-heap on `(due_tick, seq)` inside `BinaryHeap`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ScheduledJob {
    pub due_tick: u64,
    pub seq: u64,
    pub job: Job,
}

impl Ord for ScheduledJob {
    fn cmp(&self, other: &Self) -> Ordering {
        // Reverse order so BinaryHeap pops the smallest (due_tick, seq) first.
        other
            .due_tick
            .cmp(&self.due_tick)
            .then_with(|| other.seq.cmp(&self.seq))
    }
}

impl PartialOrd for ScheduledJob {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

/// Per-tick operation and wall-clock budget shared across tick phases (Plan C3).
///
/// Every phase checks it **between units of work** and stops (resuming next tick) when it ran
/// out. The clock is read on every check: units of work are host calls (microseconds to
/// milliseconds), so a cached answer would let a phase overshoot unnoticed.
pub struct Budget {
    deadline: Instant,
    total: Duration,
    ops_left: u32,
}

impl Budget {
    /// Creates a new budget valid until `deadline` with `ops_left` operations.
    #[must_use]
    pub fn new(deadline: Instant, ops_left: u32) -> Self {
        let total = deadline.saturating_duration_since(Instant::now());
        Self {
            deadline,
            total,
            ops_left,
        }
    }

    /// Consumes `n` operation units; returns `false` when exhausted.
    #[allow(dead_code)]
    pub fn spend(&mut self, n: u32) -> bool {
        if self.ops_left < n {
            self.ops_left = 0;
            false
        } else {
            self.ops_left -= n;
            true
        }
    }

    /// Checks the wall-clock deadline right now (always queries `Instant::now()`), for loops
    /// that already slice their work into coarse chunks (Plan 09 sampling: every 256 blocks).
    pub fn check_time(&mut self) -> bool {
        self.time_left()
    }

    /// Whether the wall-clock deadline has not yet passed (reads the clock).
    pub fn time_left(&mut self) -> bool {
        Instant::now() < self.deadline
    }

    /// Wall-clock time left until the deadline (zero once it passed).
    #[must_use]
    pub fn remaining(&self) -> Duration {
        self.deadline.saturating_duration_since(Instant::now())
    }

    /// The length of the whole budget this tick started with.
    #[must_use]
    pub const fn total(&self) -> Duration {
        self.total
    }
}

// UPSTREAM S2: tasks do not run during /tick freeze (missing)
/// One tick phase: a name (for the timing table) and its entry point.
type Phase = (&'static str, fn(&Server, &mut Budget));

/// Ordered tick phases executed on every server tick (Plan C2).
///
/// Order = priority: cheap latency-sensitive work (queued jobs, session sync, walk-through
/// detection) runs before bulk background work (scanner, probes, integrity sweep, carrier scan,
/// lore), which only gets what is left of the shared [`Budget`]. Later plans append one entry
/// here instead of registering additional scheduled tasks.
const PHASES: &[Phase] = &[
    // Cheap, latency-sensitive: world readiness, teleport marks, walk-through detection (every
    // tick), session sync (every 5th tick), queued jobs (restore, redirects, after-transition).
    ("ensure_world", interior::tick_ensure_world),
    ("policy_expire", interior::policy::tick_expire),
    ("walkthrough", transfer::players::tick_walkthrough),
    // Spectators: the camera lock / bounds check (one is_empty check while nobody spectates).
    ("spectators", spectator::tick),
    ("sync_sessions", interior::sync_sessions_tick),
    ("items", transfer::items::tick),
    ("mobs", transfer::mobs::tick),
    // Mirrors follow their sources every tick (smooth movement); idle without viewers.
    ("mirrors", preview::mirrors::tick),
    ("jobs", phase_delayed_jobs),
    // Bulk background work, in the order of how soon its result is needed. It only gets what is
    // left of the shared budget.
    // Cell materialization first: the scanner must not read a chunk before it was written, and
    // an arriving player is frozen until their chunks are done (priority slice).
    ("materialize", interior::materialize::tick),
    ("scanner", interior::scanner::tick_scan),
    ("preview_viewers", preview::tick_viewers),
    ("preview_sample", preview::tick_sample),
    ("interior_viewers", preview::interior::tick_viewers),
    ("interior_sample", preview::interior::tick_sample),
    // The persisted outside cache: captures of unviewed jars, dirty writes (idle: two checks).
    ("outside_capture", preview::outside::tick),
    ("preview_send", preview::tick_send),
    ("integrity", listener::protect::tick_integrity_sweep),
    ("carrier", carrier::tick_scan),
    ("lore", lore::tick_lore),
    ("probe", deferred::tick_probe),
    ("doomed", doomed::tick_doomed),
    // Soft integrations: a cheap probe every 200 ticks while the other plugin is absent, nothing
    // else (plan 14 B / C).
    ("voice", crate::voice::tick),
    ("dh", crate::dh::tick),
    ("content_flush", interior::content::tick_flush),
    ("storage_flush", storage::tick_flush),
];

/// Number of tick phases (size of the timing table).
pub const PHASE_COUNT: usize = PHASES.len();

/// Cumulative `(packets, host calls)` counted by the preview and mirror layers at the previous
/// [`log_phase_times`] call, and the tick it happened at.
static LAST_COUNTERS: std::sync::Mutex<(u64, u64, u64)> = std::sync::Mutex::new((0, 0, 0));

/// Prints the counted packets and host calls per tick since the previous call:
/// `SELFTEST INFO counters: ticks=<n> packets/tick=<x> host_calls/tick=<y> (preview, mirrors,
/// counted calls only)`. Host calls of the other phases are not counted individually; their cost
/// is in the phase times.
fn log_counters() {
    let stats = preview::stats();
    let mirror_calls = state::with_mirrors(|m| m.host_calls).unwrap_or(0);
    let now_tick = state::current_tick();
    let calls = stats.host_calls.saturating_add(mirror_calls);
    let (ticks, packets, calls_delta) = {
        let mut last = LAST_COUNTERS.lock().unwrap_or_else(|e| e.into_inner());
        let out = (
            now_tick.saturating_sub(last.0),
            stats.packets_sent.saturating_sub(last.1),
            calls.saturating_sub(last.2),
        );
        *last = (now_tick, stats.packets_sent, calls);
        out
    };
    let per = |n: u64| if ticks == 0 { 0.0 } else { n as f64 / ticks as f64 };
    tracing::info!(
        "SELFTEST INFO counters: ticks={ticks} packets/tick={:.2} host_calls/tick={:.2} (preview + mirrors, counted calls only)",
        per(packets),
        per(calls_delta)
    );
}

/// Prints (and resets) the per-phase timing window as two `SELFTEST INFO` lines:
/// the average and the maximum microseconds per phase since the previous call.
pub fn log_phase_times() {
    log_counters();
    spectator::log_stats();
    preview::outside::log_summary();
    interior::materialize::log_stats();
    let names: Vec<&str> = PHASES.iter().map(|&(name, _)| name).collect();
    let lines = state::with_tick(|t| t.phase_times.take_report(&names));
    if let Some([avg, max]) = lines {
        tracing::info!("SELFTEST INFO phase_times: {avg}");
        tracing::info!("SELFTEST INFO phase_max_us: {max}");
    }
    let fp = state::with_tick(|t| {
        let out = (t.final_pass_count, t.final_pass_ns, t.final_pass_max_ns);
        t.final_pass_count = 0;
        t.final_pass_ns = 0;
        t.final_pass_max_ns = 0;
        out
    });
    if let Some((count, total_ns, max_ns)) = fp {
        tracing::info!(
            "SELFTEST INFO final_pass: count={count} total_us={:.0} max_us={:.0} (designed exception, not counted as overrun)",
            total_ns as f64 / 1000.0,
            max_ns as f64 / 1000.0
        );
    }
}

// UPSTREAM S3: handlers stall the tick, one global guest permit, no threads: budgeted queues (missing)
/// Starts the single repeating 1-tick task for the entire plugin (Plan C1).
pub fn start(context: &Context) {
    let task_id = context.schedule_repeating_task(1, 1, on_tick);
    state::with_tick(|t| {
        t.task_id = Some(task_id);
    });
}

/// Cancels the repeating tick task during `on_unload` (Plan C1).
pub fn stop() {
    let task_id = state::with_tick(|t| t.task_id.take()).flatten();
    if let Some(id) = task_id {
        scheduler::cancel_task(id);
    }
}

/// Enqueues `job` to run after `ticks` server ticks (Plan C4).
pub fn run_later(ticks: u64, job: Job) {
    let due_tick = state::current_tick().saturating_add(ticks);
    state::with_tick(|t| {
        let seq = t.next_job_seq;
        t.next_job_seq = t.next_job_seq.wrapping_add(1);
        t.jobs.push(ScheduledJob { due_tick, seq, job });
    });
}

/// Returns `(ema_millis, overrun_ticks)` for diagnostics and selftest (Plan C5).
#[must_use]
pub fn budget_stats() -> (f64, u64) {
    state::with_tick(|t| (t.ema_millis, t.overrun_ticks)).unwrap_or((0.0, 0))
}

/// Returns the cached online player snapshot list for the current tick, fetching from the host
/// at most once per tick (Plan 03 C4, F).
#[must_use]
pub fn cached_players(server: &Server) -> Vec<PlayerSnapshot> {
    let now = state::current_tick();
    let cached = state::with_tick(|t| {
        if t.players_cache_tick == Some(now) {
            Some(t.players_cache.clone())
        } else {
            None
        }
    })
    .flatten();
    if let Some(snaps) = cached {
        return snaps;
    }

    // Fetch outside any lock (Workflow R2).
    let snaps: Vec<PlayerSnapshot> = server
        .get_all_players()
        .into_iter()
        .map(|p| {
            let pos = p.get_position();
            PlayerSnapshot {
                id: state::player_id_from_uuid(p.get_id()),
                name: p.get_name(),
                world_name: crate::worlds::key_of(&p.get_world()),
                pos: [pos.0, pos.1, pos.2],
                yaw: p.get_yaw(),
                pitch: p.get_pitch(),
            }
        })
        .collect();

    state::with_tick(|t| {
        t.players_cache_tick = Some(now);
        t.players_cache = snaps.clone();
    });

    snaps
}

// UPSTREAM S1: every schedule_* leaks its closure: one repeating task (fixed only in the v0.2 SDK)
fn on_tick(server: Server) {
    let start = Instant::now();
    let tick = state::increment_tick();
    state::with_tick(|t| t.exempt_ns = 0);

    let cfg = state::config();
    let budget_ms = cfg.performance.max_millis_per_tick;
    let budget_dur = Duration::from_secs_f64(budget_ms.max(0.1) / 1000.0);
    let mut budget = Budget::new(start + budget_dur, u32::MAX);

    // Per-phase wall-clock accounting: two clock reads per phase, one lock per tick.
    let mut phase_ns = [0u64; PHASE_COUNT];
    let mut phase_start = start;
    for (&(_, phase), slot) in PHASES.iter().zip(phase_ns.iter_mut()) {
        phase(&server, &mut budget);
        let phase_end = Instant::now();
        *slot = u64::try_from(phase_end.duration_since(phase_start).as_nanos()).unwrap_or(u64::MAX);
        phase_start = phase_end;
    }

    let elapsed = start.elapsed();
    let total_ns = u64::try_from(elapsed.as_nanos()).unwrap_or(u64::MAX);
    let warn_info = state::with_tick(|t| {
        t.phase_times.record(&phase_ns, total_ns);
        // The synchronous final pass (chunks of an abandoned cell are gone one tick later, so it
        // cannot be spread over ticks) is a designed exception: it does not count as an overrun.
        let elapsed_ms = total_ns.saturating_sub(t.exempt_ns) as f64 / 1_000_000.0;
        t.players_cache.clear();
        t.players_cache_tick = None;
        if t.ema_initialized {
            t.ema_millis = t.ema_millis * (1.0 - EMA_ALPHA) + elapsed_ms * EMA_ALPHA;
        } else {
            t.ema_millis = elapsed_ms;
            t.ema_initialized = true;
        }
        if elapsed_ms > budget_ms {
            t.overrun_ticks = t.overrun_ticks.saturating_add(1);
        }
        if t.ema_millis > budget_ms {
            let can_warn = match t.last_overrun_warn_tick {
                None => true,
                Some(prev) => tick.saturating_sub(prev) >= OVERRUN_WARN_INTERVAL_TICKS,
            };
            if can_warn {
                t.last_overrun_warn_tick = Some(tick);
                return Some((t.ema_millis, t.overrun_ticks));
            }
        }
        None
    })
    .flatten();

    if let Some((ema, overruns)) = warn_info {
        warn!(
            "Tick loop EMA ({ema:.2} ms) exceeds budget ({budget_ms:.2} ms); total overrun ticks = {overruns}"
        );
    }
}

fn phase_delayed_jobs(server: &Server, budget: &mut Budget) {
    let now = state::current_tick();
    let mut executed = 0usize;
    // Jobs are popped one at a time so the budget is checked between them; whatever is still
    // due when it runs out stays queued (order preserved) and runs next tick. The first job of a
    // tick always runs so the queue cannot starve behind the earlier phases.
    while executed < MAX_JOBS_PER_TICK && (executed == 0 || budget.time_left()) {
        let next = state::with_tick(|t| {
            let is_due = t.jobs.peek().is_some_and(|next| next.due_tick <= now);
            if is_due { t.jobs.pop().map(|entry| entry.job) } else { None }
        })
        .flatten();
        let Some(job) = next else {
            break;
        };
        executed += 1;
        run_job(server, budget, job);
    }
}

fn run_job(server: &Server, budget: &mut Budget, job: Job) {
    match job {
            Job::ConvertMarkers(player_id) => {
                if let Some(player) =
                    server.get_player_by_uuid(state::uuid_from_player_id(player_id))
                {
                    let _ = recipes::convert_markers(&player);
                }
            }
            Job::RestoreSession { player, attempt } => {
                interior::restore_session(server, player, attempt);
            }
            Job::Compose => {
                interior::content::step_compose(server, budget);
            }
            Job::ComposeDone { target_cell, token } => {
                if !combine::on_compose_done(server, target_cell, token) {
                    interior::content::on_compose_done(server, target_cell, token);
                }
            }
            Job::SelftestStep(step) => {
                selftest::on_step(server, step);
            }
            Job::AfterBreak {
                jar,
                pos,
                player,
                detach,
                attempt,
            } => {
                listener::break_::after_break(server, jar, pos, player, detach, attempt);
            }
            Job::IntegrityJar(jar) => {
                listener::protect::integrity_jar(server, jar);
            }
            Job::IntegrityNear { pos } => {
                listener::protect::integrity_near(server, pos);
            }
            Job::CheckDeleted(id) => {
                doomed::check_deleted(server, id);
            }
            Job::EndRelocation { cell, op } => {
                combine::end_relocation(server, cell, op);
            }
            Job::ScanPlayer { player, hint } => {
                carrier::run_scan_job(server, player, &hint);
            }
            Job::RespawnInsideJar { player, jar } => {
                listener::isolation::run_respawn_inside_jar(server, player, jar);
            }
            Job::AfterTransition { player, jars } => {
                listener::isolation::run_after_transition(server, player, &jars);
            }
            Job::RefreshLore(jar) => {
                lore::request_refresh(jar);
            }
            Job::GuardRedirect {
                player,
                jar,
                yaw_bits,
                pitch_bits,
            } => {
                listener::isolation::run_redirect(server, player, jar, yaw_bits, pitch_bits);
            }
            Job::SpectatorLatch(player) => {
                spectator::run_latch(server, player);
            }
            Job::SpectatorRestore(player) => {
                spectator::run_restore_job(server, player);
            }
            Job::SpectatorInspect { player, jar } => {
                spectator::run_inspect(server, player, jar);
            }
            Job::Back { player, action } => {
                crate::back::run_action(server, player, action);
            }
            Job::PurgeStale { player, jar, container } => {
                crate::back::run_purge(server, player, jar, container);
            }
            Job::VoiceDirty => crate::voice::mark_dirty(),
    }
}
