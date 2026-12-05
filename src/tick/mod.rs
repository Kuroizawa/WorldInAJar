//! Single repeating 1-tick scheduler, per-tick budget, delayed-job queue, and overrun accounting
//! (Plan C1–C5).

use std::cmp::Ordering;
use std::time::{Duration, Instant};

use pumpkin_plugin_api::scheduler::{self, SchedulerExt};
use pumpkin_plugin_api::{Context, Server};
use tracing::warn;
use wiaj_core::ids::{JarId, PlayerId};

use crate::state::PlayerSnapshot;
use crate::{carrier, combine, deferred, doomed, interior, listener, lore, preview, recipes, selftest, state, storage, transfer};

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
pub struct Budget {
    deadline: Instant,
    ops_left: u32,
    check_counter: u8,
    cached_has_time: bool,
}

impl Budget {
    /// Creates a new budget valid until `deadline` with `ops_left` operations.
    #[must_use]
    pub fn new(deadline: Instant, ops_left: u32) -> Self {
        Self {
            deadline,
            ops_left,
            check_counter: 0,
            cached_has_time: true,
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
        self.cached_has_time = Instant::now() < self.deadline;
        self.cached_has_time
    }

    /// Checks whether the wall-clock deadline has not yet passed.
    ///
    /// Queries `Instant::now()` only every 64th invocation and caches the result in between.
    pub fn time_left(&mut self) -> bool {
        if self.check_counter & 63 == 0 {
            self.cached_has_time = Instant::now() < self.deadline;
        }
        self.check_counter = self.check_counter.wrapping_add(1);
        self.cached_has_time
    }
}

/// Ordered tick phases executed on every server tick (Plan C2).
///
/// Later plans append one entry here instead of registering additional scheduled tasks.
const PHASES: &[fn(&Server, &mut Budget)] = &[
    phase_delayed_jobs,
    interior::tick_ensure_world,
    interior::policy::tick_expire,
    interior::sync_sessions_tick,
    transfer::players::tick_walkthrough,
    transfer::items::tick,
    transfer::mobs::tick,
    interior::scanner::tick_scan,
    preview::tick_viewers,
    preview::tick_sample,
    preview::tick_send,
    deferred::tick_probe,
    listener::protect::tick_integrity_sweep,
    carrier::tick_scan,
    lore::tick_lore,
    doomed::tick_doomed,
    interior::content::tick_flush,
    storage::tick_flush,
];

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
                world_name: p.get_world().get_name(),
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

fn on_tick(server: Server) {
    let start = Instant::now();
    let tick = state::increment_tick();

    let cfg = state::config();
    let budget_ms = cfg.performance.max_millis_per_tick;
    let budget_dur = Duration::from_secs_f64(budget_ms.max(0.1) / 1000.0);
    let mut budget = Budget::new(start + budget_dur, u32::MAX);

    for &phase in PHASES {
        phase(&server, &mut budget);
    }

    let elapsed_ms = start.elapsed().as_secs_f64() * 1000.0;
    let warn_info = state::with_tick(|t| {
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
    let due_jobs = state::with_tick(|t| {
        let mut ready = Vec::new();
        while ready.len() < MAX_JOBS_PER_TICK {
            let is_due = t.jobs.peek().is_some_and(|next| next.due_tick <= now);
            if !is_due {
                break;
            }
            if let Some(entry) = t.jobs.pop() {
                ready.push(entry.job);
            }
        }
        ready
    })
    .unwrap_or_default();

    for job in due_jobs {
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
            } => {
                listener::break_::after_break(server, jar, pos, player, detach);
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
        }
    }
}
