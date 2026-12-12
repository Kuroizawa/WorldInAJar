//! PumpkinVoice client (plan 14 B): routes the voice of a jar's occupants through the glass.
//!
//! The integration is **soft**: nothing in the plugin metadata depends on PumpkinVoice. While the
//! voice plugin is not loaded, too old, or the integration is disabled, the only work is a cheap
//! `hello` probe every [`voice_wire::PROBE_INTERVAL_TICKS`] ticks (one IPC message) and one log line
//! per state change. No audio ever passes through this plugin: we describe *who hears whom* as a
//! declarative table (`wiaj_core::voice_routes`) and keep it alive with a lease; PumpkinVoice does
//! the audio.
//!
//! Rules this module keeps:
//! * no lock is held across an IPC call (the host re-enters guest code during the call);
//! * an IPC error never traps: it is classified (`voice_wire::recovery_for`) and handled;
//! * the table is recomputed only when something changed (topology revisions, explicit
//!   [`mark_dirty`] calls, a config change), at most once per tick, and only while connected;
//! * no event is registered and no task is scheduled: [`tick`] is a phase of the one tick task.

use std::sync::Mutex;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::Instant;

use pumpkin_plugin_api::{Server, ipc};
use tracing::{debug, info, warn};
use wiaj_core::config::VoiceSettings;
use wiaj_core::ids::PlayerId;
use wiaj_core::voice_routes::{self, VoiceConfig, VoiceTable};
use wiaj_core::voice_wire::{self, HelloInfo, Recovery, ReplyError, Step};
use wiaj_core::world_key;

use crate::state;
use crate::tick::{self, Budget};

/// Longest request / reply text written to the log.
const LOG_LIMIT: usize = 4000;
/// Ticks to wait after a failed send before trying again.
const RETRY_TICKS: u64 = 200;
/// Consecutive failures that make us back off instead of retrying every tick.
const MAX_QUICK_RESENDS: u8 = 3;

/// Where the connection with the voice plugin stands.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum Link {
    /// Not probed yet.
    Idle,
    /// `voice.enabled = false`.
    Disabled,
    /// The voice plugin is not loaded.
    Absent,
    /// A release without the addon API.
    TooOld,
    /// The voice plugin refuses us (addon API disabled, not allowed, other protocol).
    Refused,
    /// The voice plugin answers something unusable.
    Unusable,
    /// Connected.
    Ready,
}

impl Link {
    /// Short name for logs and selftests.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Idle => "idle",
            Self::Disabled => "disabled",
            Self::Absent => "absent",
            Self::TooOld => "too-old",
            Self::Refused => "refused",
            Self::Unusable => "unusable",
            Self::Ready => "ready",
        }
    }
}

struct Voice {
    link: Link,
    next_probe_tick: u64,
    hello: Option<HelloInfo>,
    voice_distance: f64,
    sync: voice_wire::Sync,
    desired: VoiceTable,
    /// The table must be (re)computed and sent.
    dirty: bool,
    /// The voice plugin refused the last table for being invalid: wait for the table to change.
    rejected: bool,
    revisions: (u64, u64),
    cfg: Option<VoiceConfig>,
    retry_at_tick: u64,
    quick_resends: u8,
}

impl Voice {
    const fn new() -> Self {
        Self {
            link: Link::Idle,
            next_probe_tick: 0,
            hello: None,
            voice_distance: voice_routes::DEFAULT_VOICE_DISTANCE,
            sync: voice_wire::Sync {
                generation: None,
                sent: VoiceTable::empty(),
                last_contact_ms: 0,
            },
            desired: VoiceTable::empty(),
            dirty: false,
            rejected: false,
            revisions: (0, 0),
            cfg: None,
            retry_at_tick: 0,
            quick_resends: 0,
        }
    }

    fn reset_sync(&mut self) {
        self.sync = voice_wire::Sync::default();
        self.dirty = true;
    }
}

static VOICE: Mutex<Voice> = Mutex::new(Voice::new());
static DIRTY: AtomicBool = AtomicBool::new(false);
static CLOCK: OnceLock<Instant> = OnceLock::new();

// Counters for the selftests (`voice_absent_idle`) and the performance notes.
static MESSAGES: AtomicU64 = AtomicU64::new(0);
static PROBES: AtomicU64 = AtomicU64::new(0);
static BUILDS: AtomicU64 = AtomicU64::new(0);

fn with_voice<R>(f: impl FnOnce(&mut Voice) -> R) -> R {
    let mut guard = VOICE.lock().unwrap_or_else(|e| e.into_inner());
    f(&mut guard)
}

fn now_ms() -> u64 {
    let start = CLOCK.get_or_init(Instant::now);
    u64::try_from(start.elapsed().as_millis()).unwrap_or(u64::MAX)
}

/// Marks the routing table as possibly changed (a session, a holder, a spectator body, a world
/// change…). Costs one atomic store: call it freely at the single points where those change.
pub fn mark_dirty() {
    DIRTY.store(true, Ordering::Relaxed);
}

/// [`mark_dirty`] now and again two ticks later: a player who joins or quits is added to or
/// removed from the server's player list a moment after the event, and the table needs the
/// settled list. Does nothing while not connected.
pub fn mark_dirty_soon() {
    mark_dirty();
    if with_voice(|v| v.link == Link::Ready) {
        tick::run_later(2, tick::Job::VoiceDirty);
    }
}

/// What the selftests look at.
#[derive(Clone, Debug, PartialEq)]
pub struct Stats {
    /// Connection state.
    pub link: Link,
    /// IPC messages sent to the voice plugin since load (probes included).
    pub messages: u64,
    /// `hello` probes sent.
    pub probes: u64,
    /// Table recomputations.
    pub builds: u64,
    /// Generation the voice plugin holds of us.
    pub generation: Option<u64>,
    /// Zones, players, routes of the table the voice plugin holds.
    pub zones: usize,
    /// Player entries.
    pub players: usize,
    /// Routes.
    pub routes: usize,
}

/// Current counters and state.
#[must_use]
pub fn stats() -> Stats {
    with_voice(|v| Stats {
        link: v.link,
        messages: MESSAGES.load(Ordering::Relaxed),
        probes: PROBES.load(Ordering::Relaxed),
        builds: BUILDS.load(Ordering::Relaxed),
        generation: v.sync.generation,
        zones: v.sync.sent.zones.len(),
        players: v.sync.sent.players.len(),
        routes: v.sync.sent.routes.len(),
    })
}

/// `/jar selftest voice`: logs the connection, the table the voice plugin holds, the table the
/// current state would produce, and (when connected) what the voice plugin answers to `get_state`.
/// The bot scenarios read these `SELFTEST VOICE` lines.
pub async fn report(server: &Server) {
    let st = stats();
    info!(
        "SELFTEST VOICE link={} generation={:?} zones={} players={} routes={} messages={} probes={} builds={}",
        st.link.label(),
        st.generation,
        st.zones,
        st.players,
        st.routes,
        st.messages,
        st.probes,
        st.builds
    );
    let held = with_voice(|v| voice_routes::describe(&v.sync.sent));
    info!("SELFTEST VOICE held: {}", held.replace('\n', " | "));
    if st.link != Link::Ready {
        return;
    }
    let cfg = state::config();
    let vcfg = with_voice(|v| config_of(&cfg.voice, v));
    let now = build_table(server, &vcfg);
    info!("SELFTEST VOICE computed: {}", voice_routes::describe(&now).replace('\n', " | "));
    match send(&voice_wire::get_state_request(), "get_state").await {
        Ok(bytes) => match voice_wire::parse_state_counts(&bytes) {
            Ok((generation, zones, players, routes)) => {
                let same = (zones, players, routes) == (st.zones, st.players, st.routes)
                    && st.generation == Some(generation);
                info!(
                    "SELFTEST VOICE remote: generation={generation} zones={zones} players={players} routes={routes} {}",
                    if same { "MATCH" } else { "MISMATCH" }
                );
            }
            Err(e) => info!("SELFTEST VOICE remote: unusable reply ({e})"),
        },
        Err(_) => info!("SELFTEST VOICE remote: no answer"),
    }
}

fn config_of(s: &VoiceSettings, v: &Voice) -> VoiceConfig {
    let mut c = VoiceConfig {
        out_gain: s.out_gain,
        in_gain: s.in_gain,
        in_boost: s.in_boost,
        muffle: s.muffle,
        carried_bystander_radius: s.carried_bystander_radius,
        placed_range: s.placed_range,
        relay_whisper: s.relay_whisper,
        max_depth: usize::try_from(s.max_depth).unwrap_or(8),
        voice_distance: v.voice_distance,
        ..VoiceConfig::default()
    };
    if let Some(h) = &v.hello {
        c.effects = h.effects;
        c.max_routes = h.max_routes;
        c.max_players = h.max_players;
        c.max_zones = h.max_zones;
    }
    c
}

fn build_table(server: &Server, cfg: &VoiceConfig) -> VoiceTable {
    BUILDS.fetch_add(1, Ordering::Relaxed);
    let online: std::collections::HashSet<PlayerId> =
        tick::cached_players(server).into_iter().map(|p| p.id).collect();
    let containment = crate::topology::build(Some(&online), true, &[]);
    voice_routes::compute(&containment, cfg, &|key| world_key::voice_id(key))
}

// ---------------------------------------------------------------------------------------------
// IPC
// ---------------------------------------------------------------------------------------------

enum SendError {
    /// The voice plugin is not loaded (the host's own error).
    NotLoaded,
    /// The plugin answered with an error string instead of a result: a release without the API.
    Old(String),
}

fn clip(text: &str) -> String {
    if text.len() <= LOG_LIMIT {
        return text.to_owned();
    }
    let mut end = LOG_LIMIT;
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}…({} bytes)", text.get(..end).unwrap_or(""), text.len())
}

/// Sends one message. Never called with a lock held.
async fn send(request: &[u8], what: &str) -> Result<Vec<u8>, SendError> {
    MESSAGES.fetch_add(1, Ordering::Relaxed);
    let text = String::from_utf8_lossy(request);
    if what == "heartbeat" || what == "hello" || what == "server_config" {
        debug!("voice ipc -> {}", clip(&text));
    } else {
        info!("voice ipc -> {}", clip(&text));
    }
    match ipc::send_ipc_message(voice_wire::PLUGIN.to_owned(), request.to_vec()).await {
        Ok(Ok(reply)) => {
            let text = String::from_utf8_lossy(&reply);
            if what == "heartbeat" || what == "hello" || what == "server_config" {
                debug!("voice ipc <- {}", clip(&text));
            } else {
                info!("voice ipc <- {}", clip(&text));
            }
            Ok(reply)
        }
        Ok(Err(e)) => Err(SendError::Old(clip(&e))),
        Err(()) => Err(SendError::NotLoaded),
    }
}

fn set_link(v: &mut Voice, link: Link, message: &str) {
    if v.link != link {
        v.link = link;
        info!("{message}");
    }
}

// ---------------------------------------------------------------------------------------------
// The tick phase
// ---------------------------------------------------------------------------------------------

enum Action {
    Nothing,
    Probe,
    Work,
    Shutdown,
}

/// Tick phase `voice`: probes while not connected, keeps the lease and the table while connected.
pub async fn tick(server: &Server, _budget: &mut Budget) {
    let now = state::current_tick();
    let enabled = state::config().voice.enabled;
    let action = with_voice(|v| {
        if !enabled {
            return if v.link == Link::Disabled { Action::Nothing } else { Action::Shutdown };
        }
        if v.link == Link::Disabled {
            v.link = Link::Idle;
            v.next_probe_tick = 0;
        }
        if v.link == Link::Ready {
            Action::Work
        } else if now >= v.next_probe_tick {
            Action::Probe
        } else {
            Action::Nothing
        }
    });
    match action {
        Action::Nothing => {}
        Action::Probe => probe(now).await,
        Action::Work => work(server, now).await,
        Action::Shutdown => shutdown("voice.enabled is off: the voice routing is cleared").await,
    }
}

/// Sends `hello` (and `server_config`) and updates the link.
async fn probe(now: u64) {
    PROBES.fetch_add(1, Ordering::Relaxed);
    let reply = send(&voice_wire::hello_request(), "hello").await;
    let outcome = match reply {
        Err(SendError::NotLoaded) => Err((
            Link::Absent,
            "PumpkinVoice is not loaded: jar voice routing stays off (probing again every 10 s)".to_owned(),
        )),
        Err(SendError::Old(e)) => Err((
            Link::TooOld,
            format!("PumpkinVoice has no addon API (an older release): jar voice routing stays off ({e})"),
        )),
        Ok(bytes) => match voice_wire::parse_hello(&bytes) {
            Ok(h) => Ok(h),
            Err(ReplyError::Api(code, message)) => Err((
                Link::Refused,
                format!("PumpkinVoice refuses the jar voice routing ({}: {message})", code.as_str()),
            )),
            Err(other) => Err((
                Link::Unusable,
                format!("PumpkinVoice answered something unusable to hello ({other}): jar voice routing stays off"),
            )),
        },
    };
    match outcome {
        Err((link, message)) => with_voice(|v| {
            set_link(v, link, &message);
            v.hello = None;
            v.next_probe_tick = now.saturating_add(voice_wire::PROBE_INTERVAL_TICKS);
            v.sync = voice_wire::Sync::default();
        }),
        Ok(hello) => {
            // The voice distance sets how far a placed jar is heard; a failure keeps the default.
            let distance = match send(&voice_wire::server_config_request(), "server_config").await {
                Ok(bytes) => voice_wire::parse_voice_distance(&bytes).ok(),
                Err(_) => None,
            };
            with_voice(|v| {
                let version = hello.plugin_version.clone();
                let effects = hello.effects;
                v.hello = Some(hello);
                if let Some(d) = distance {
                    v.voice_distance = d;
                }
                v.sync = voice_wire::Sync::default();
                v.dirty = true;
                v.rejected = false;
                v.quick_resends = 0;
                v.retry_at_tick = 0;
                v.cfg = None;
                set_link(
                    v,
                    Link::Ready,
                    &format!(
                        "PumpkinVoice {version} found: jar voice routing is on (effects {})",
                        if effects { "available" } else { "not available: gain-only routes" }
                    ),
                );
            });
        }
    }
}

enum Plan {
    Nothing,
    Send { step: Step, desired: VoiceTable },
}

/// Connected: recompute when something changed, then send the next message of the plan.
async fn work(server: &Server, now: u64) {
    // 1. Did anything change? (two cheap lock reads and one atomic)
    let revisions = (
        state::with_sessions(|s| s.revision()).unwrap_or(0),
        state::with_repo(|r| r.topology_revision()).unwrap_or(0),
    );
    let flagged = DIRTY.swap(false, Ordering::Relaxed);
    let settings = state::config().voice.clone();
    let (changed, vcfg) = with_voice(|v| {
        let vcfg = config_of(&settings, v);
        let changed = flagged || revisions != v.revisions || v.cfg.as_ref() != Some(&vcfg);
        v.revisions = revisions;
        if changed {
            v.cfg = Some(vcfg.clone());
            v.rejected = false;
        }
        if changed || v.dirty {
            v.dirty = true;
        }
        (v.dirty, vcfg)
    });
    // 2. Recompute (outside every lock) when dirty and not waiting for a retry.
    let waiting = with_voice(|v| now < v.retry_at_tick || v.rejected);
    let desired = if changed && !waiting {
        Some(build_table(server, &vcfg))
    } else {
        None
    };
    // 3. Decide.
    let plan = with_voice(|v| {
        if let Some(d) = desired {
            v.desired = d;
        }
        if waiting && v.sync.generation.is_none() && v.desired.is_empty() {
            return Plan::Nothing;
        }
        let dirty = v.dirty && !waiting;
        let step = voice_wire::plan(&v.sync, &v.desired, dirty, now_ms());
        match step {
            Step::Nothing => {
                if dirty {
                    v.dirty = false;
                }
                Plan::Nothing
            }
            step => Plan::Send { step, desired: v.desired.clone() },
        }
    });
    let Plan::Send { step, desired } = plan else {
        return;
    };
    execute(step, &desired, now).await;
}

async fn execute(step: Step, desired: &VoiceTable, now: u64) {
    let generation = with_voice(|v| v.sync.generation);
    let (what, request) = match &step {
        Step::Set => ("set", voice_wire::set_request(desired)),
        Step::Patch(p) => ("patch", voice_wire::patch_request(p, generation.unwrap_or(0))),
        Step::Heartbeat => ("heartbeat", voice_wire::heartbeat_request()),
        Step::Clear => ("clear", voice_wire::clear_request()),
        Step::Nothing => return,
    };
    let reply = send(&request, what).await;
    let outcome: Result<Applied, Failure> = match reply {
        Err(SendError::NotLoaded) => Err(Failure::Gone(Link::Absent, "PumpkinVoice was unloaded".to_owned())),
        Err(SendError::Old(e)) => Err(Failure::Gone(
            Link::TooOld,
            format!("PumpkinVoice no longer answers the addon API ({e})"),
        )),
        Ok(bytes) => {
            if matches!(step, Step::Clear) {
                voice_wire::parse_cleared(&bytes).map(|_| Applied::Cleared).map_err(Failure::Reply)
            } else {
                voice_wire::parse_lease(&bytes).map(Applied::Generation).map_err(Failure::Reply)
            }
        }
    };
    with_voice(|v| match outcome {
        Ok(Applied::Cleared) => {
            v.sync = voice_wire::Sync { last_contact_ms: now_ms(), ..voice_wire::Sync::default() };
            v.dirty = false;
            v.quick_resends = 0;
        }
        Ok(Applied::Generation(g)) => {
            if matches!(step, Step::Heartbeat) {
                if v.sync.generation == Some(g) {
                    v.sync.last_contact_ms = now_ms();
                } else {
                    // somebody else changed the state of the voice plugin: send everything again
                    debug!("voice: generation drifted ({:?} -> {g}); sending the table again", v.sync.generation);
                    v.reset_sync();
                }
            } else {
                v.sync.generation = Some(g);
                v.sync.sent = desired.clone();
                v.sync.last_contact_ms = now_ms();
                v.dirty = v.desired != *desired;
                v.quick_resends = 0;
            }
        }
        Err(Failure::Gone(link, message)) => {
            set_link(v, link, &message);
            v.hello = None;
            v.sync = voice_wire::Sync::default();
            v.next_probe_tick = now.saturating_add(voice_wire::PROBE_INTERVAL_TICKS);
        }
        Err(Failure::Reply(ReplyError::Api(code, message))) => match voice_wire::recovery_for(code) {
            Recovery::Resend => {
                debug!("voice: {} ({message}); sending the table again", code.as_str());
                v.reset_sync();
                v.quick_resends = v.quick_resends.saturating_add(1);
                if v.quick_resends > MAX_QUICK_RESENDS {
                    v.quick_resends = 0;
                    v.retry_at_tick = now.saturating_add(RETRY_TICKS);
                }
            }
            Recovery::Refused => {
                set_link(
                    v,
                    Link::Refused,
                    &format!("PumpkinVoice refuses the jar voice routing ({}: {message})", code.as_str()),
                );
                v.sync = voice_wire::Sync::default();
                v.next_probe_tick = now.saturating_add(voice_wire::PROBE_INTERVAL_TICKS);
            }
            Recovery::Rejected => {
                warn!("PumpkinVoice rejected the voice table ({}: {message}); waiting for a change", code.as_str());
                v.rejected = true;
                v.dirty = false;
            }
            Recovery::Retry => {
                debug!("voice: {} ({message}); retrying later", code.as_str());
                v.retry_at_tick = now.saturating_add(RETRY_TICKS);
                v.dirty = true;
            }
        },
        Err(Failure::Reply(other)) => {
            debug!("voice: unusable reply ({other}); retrying later");
            v.retry_at_tick = now.saturating_add(RETRY_TICKS);
            v.dirty = true;
        }
    });
}

enum Applied {
    Cleared,
    Generation(u64),
}

enum Failure {
    /// The plugin vanished or lost the API: back to probing.
    Gone(Link, String),
    /// The plugin answered with an error or garbage.
    Reply(ReplyError),
}

// ---------------------------------------------------------------------------------------------
// Unload / disable
// ---------------------------------------------------------------------------------------------

/// Best-effort `clear` (when the voice plugin holds state of ours), then the link is `Disabled`.
async fn shutdown(message: &str) {
    let hold = with_voice(|v| v.sync.generation.is_some() && v.link == Link::Ready);
    if hold {
        // errors are ignored: the lease expires by itself
        if let Ok(bytes) = send(&voice_wire::clear_request(), "clear").await {
            let _ = voice_wire::parse_cleared(&bytes);
        }
    }
    with_voice(|v| {
        v.sync = voice_wire::Sync::default();
        v.desired = VoiceTable::empty();
        v.hello = None;
        if v.link != Link::Disabled {
            v.link = Link::Disabled;
            if hold {
                info!("{message}");
            }
        }
    });
}

/// `on_unload`: clears our state in the voice plugin so nobody is left on stale routes.
pub async fn on_unload() {
    let hold = with_voice(|v| v.sync.generation.is_some() && v.link == Link::Ready);
    if hold && let Ok(bytes) = send(&voice_wire::clear_request(), "clear").await {
        let _ = voice_wire::parse_cleared(&bytes);
    }
    with_voice(|v| {
        v.sync = voice_wire::Sync::default();
        v.link = Link::Idle;
    });
}
