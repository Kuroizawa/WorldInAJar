//! Distant Horizons support client (plan 14 C): keeps the interior world free of LODs.
//!
//! `DistantHorizonsSupportPumpkin` (a release with the world policy API) can limit the LOD render
//! distance of a world. We ask it for `distant-horizons.interior-render-distance` (default `0` = no
//! LODs) on the interior world, renew the policy while we run and clear it when we unload. The
//! Distant Horizons network protocol is not spoken here.
//!
//! Soft, like the voice integration: while the other plugin is absent, too old or the option is off,
//! the only work is one `hello` every [`dh_wire::PROBE_INTERVAL_TICKS`] ticks and one log line per
//! state change. No lock is held across an IPC call; no panic, no trap.

use std::sync::Mutex;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Instant;

use pumpkin_plugin_api::{Server, ipc};
use tracing::{debug, info, warn};
use wiaj_core::dh_wire::{self, DhError};

use crate::interior::world;
use crate::state;
use crate::tick::Budget;

/// Where the connection stands.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum Link {
    /// Not probed yet.
    Idle,
    /// `distant-horizons.enabled = false`.
    Disabled,
    /// The plugin is not loaded.
    Absent,
    /// A release without the policy API.
    TooOld,
    /// The API is off or this plugin may not use it.
    Refused,
    /// The plugin answers something unusable.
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

struct Dh {
    link: Link,
    next_probe_tick: u64,
    /// The policy we hold: `(world, render distance)`.
    held: Option<(String, i32)>,
    last_contact_ms: u64,
    retry_at_tick: u64,
}

static DH: Mutex<Dh> = Mutex::new(Dh {
    link: Link::Idle,
    next_probe_tick: 0,
    held: None,
    last_contact_ms: 0,
    retry_at_tick: 0,
});
static CLOCK: OnceLock<Instant> = OnceLock::new();
static MESSAGES: AtomicU64 = AtomicU64::new(0);
static PROBES: AtomicU64 = AtomicU64::new(0);

fn with_dh<R>(f: impl FnOnce(&mut Dh) -> R) -> R {
    let mut guard = DH.lock().unwrap_or_else(|e| e.into_inner());
    f(&mut guard)
}

fn now_ms() -> u64 {
    let start = CLOCK.get_or_init(Instant::now);
    u64::try_from(start.elapsed().as_millis()).unwrap_or(u64::MAX)
}

/// What the selftests look at.
#[derive(Clone, Debug, PartialEq)]
pub struct Stats {
    /// Connection state.
    pub link: Link,
    /// IPC messages sent to the DH plugin since load (probes included).
    pub messages: u64,
    /// `hello` probes sent.
    pub probes: u64,
    /// The policy held: `(world, render distance)`.
    pub held: Option<(String, i32)>,
}

/// Current counters and state.
#[must_use]
pub fn stats() -> Stats {
    with_dh(|d| Stats {
        link: d.link,
        messages: MESSAGES.load(Ordering::Relaxed),
        probes: PROBES.load(Ordering::Relaxed),
        held: d.held.clone(),
    })
}

/// `/jar selftest dh`: logs the connection and the policy held, and (when a policy is held) renews
/// it, printing how many policies the Distant Horizons plugin says it renewed. The bot scenarios read
/// these `SELFTEST DH` lines.
pub async fn report() {
    let st = stats();
    info!(
        "SELFTEST DH link={} messages={} probes={} held={:?}",
        st.link.label(),
        st.messages,
        st.probes,
        st.held
    );
    if st.held.is_none() {
        return;
    }
    match send(&dh_wire::renew_request(), false).await {
        Ok(bytes) => match dh_wire::parse_renew(&bytes) {
            Ok(n) => info!("SELFTEST DH renewed={n}"),
            Err(e) => info!("SELFTEST DH renew: unusable reply ({e})"),
        },
        Err(_) => info!("SELFTEST DH renew: no answer"),
    }
}

enum SendError {
    NotLoaded,
    Old(String),
}

fn clip(text: &str) -> String {
    const LIMIT: usize = 2000;
    if text.len() <= LIMIT {
        return text.to_owned();
    }
    let mut end = LIMIT;
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}…({} bytes)", text.get(..end).unwrap_or(""), text.len())
}

async fn send(request: &[u8], quiet: bool) -> Result<Vec<u8>, SendError> {
    MESSAGES.fetch_add(1, Ordering::Relaxed);
    let text = String::from_utf8_lossy(request);
    if quiet {
        debug!("dh ipc -> {}", clip(&text));
    } else {
        info!("dh ipc -> {}", clip(&text));
    }
    match ipc::send_ipc_message(dh_wire::PLUGIN.to_owned(), request.to_vec()).await {
        Ok(Ok(reply)) => {
            let text = String::from_utf8_lossy(&reply);
            if quiet {
                debug!("dh ipc <- {}", clip(&text));
            } else {
                info!("dh ipc <- {}", clip(&text));
            }
            Ok(reply)
        }
        Ok(Err(e)) => Err(SendError::Old(clip(&e))),
        Err(()) => Err(SendError::NotLoaded),
    }
}

fn set_link(d: &mut Dh, link: Link, message: &str) {
    if d.link != link {
        d.link = link;
        info!("{message}");
    }
}

enum Action {
    Nothing,
    Probe,
    Work,
    Shutdown,
}

/// Tick phase `dh`: probes while not connected; keeps the policy while connected.
pub async fn tick(_server: &Server, _budget: &mut Budget) {
    let now = state::current_tick();
    let enabled = state::config().distant_horizons.enabled;
    let action = with_dh(|d| {
        if !enabled {
            return if d.link == Link::Disabled { Action::Nothing } else { Action::Shutdown };
        }
        if d.link == Link::Disabled {
            d.link = Link::Idle;
            d.next_probe_tick = 0;
        }
        if d.link == Link::Ready {
            Action::Work
        } else if now >= d.next_probe_tick {
            Action::Probe
        } else {
            Action::Nothing
        }
    });
    match action {
        Action::Nothing => {}
        Action::Probe => probe(now).await,
        Action::Work => work(now).await,
        Action::Shutdown => shutdown().await,
    }
}

async fn probe(now: u64) {
    PROBES.fetch_add(1, Ordering::Relaxed);
    let outcome = match send(&dh_wire::hello_request(), true).await {
        Err(SendError::NotLoaded) => Err((
            Link::Absent,
            "DistantHorizonsSupportPumpkin is not loaded: the interior world keeps its LODs (probing again every 10 s)"
                .to_owned(),
        )),
        Err(SendError::Old(e)) => Err((
            Link::TooOld,
            format!("DistantHorizonsSupportPumpkin has no world policy API (an older release): no LOD capping ({e})"),
        )),
        Ok(bytes) => match dh_wire::parse_hello(&bytes) {
            Ok(h) if !h.api_enabled => Err((
                Link::Refused,
                "DistantHorizonsSupportPumpkin has its world policy API switched off: no LOD capping".to_owned(),
            )),
            Ok(h) if !h.allowed => Err((
                Link::Refused,
                "DistantHorizonsSupportPumpkin does not allow WorldInAJar to set world policies: no LOD capping"
                    .to_owned(),
            )),
            Ok(h) => Ok(h),
            Err(DhError::TooOld) => Err((
                Link::TooOld,
                "DistantHorizonsSupportPumpkin has no world policy API (an older release): no LOD capping".to_owned(),
            )),
            Err(DhError::Refused(code)) => Err((
                Link::Refused,
                format!("DistantHorizonsSupportPumpkin refuses the world policy API ({code}): no LOD capping"),
            )),
            Err(DhError::Malformed(m)) => Err((
                Link::Unusable,
                format!("DistantHorizonsSupportPumpkin answered something unusable to hello ({m}): no LOD capping"),
            )),
        },
    };
    with_dh(|d| match outcome {
        Err((link, message)) => {
            set_link(d, link, &message);
            d.held = None;
            d.next_probe_tick = now.saturating_add(dh_wire::PROBE_INTERVAL_TICKS);
        }
        Ok(h) => {
            d.held = None;
            d.retry_at_tick = 0;
            set_link(
                d,
                Link::Ready,
                &format!("DistantHorizonsSupportPumpkin {} found: the interior world's LODs are capped", h.version),
            );
        }
    });
}

/// Connected: set the policy when it is not held (or the wanted distance changed), renew it.
async fn work(now: u64) {
    if !world::ready() {
        return;
    }
    let name = world::world_name();
    let distance = state::config().distant_horizons.interior_render_distance;
    let wanted = (name.clone(), distance);
    let step = with_dh(|d| {
        if now < d.retry_at_tick {
            return None;
        }
        match &d.held {
            Some(held) if *held == wanted => {
                (now_ms().saturating_sub(d.last_contact_ms) >= dh_wire::RENEW_MS).then_some(Step::Renew)
            }
            Some(old) => Some(Step::Replace(old.0.clone())),
            None => Some(Step::Set),
        }
    });
    let Some(step) = step else {
        return;
    };
    if !dh_wire::valid_world_name(&name) {
        with_dh(|d| {
            d.retry_at_tick = u64::MAX;
        });
        warn!("the interior world name '{name}' is not accepted by the DistantHorizonsSupportPumpkin world pattern: no LOD capping");
        return;
    }
    match step {
        Step::Renew => renew(now, &wanted).await,
        Step::Replace(old) => {
            // another world or distance than the held one: drop the old policy first (best effort)
            if old != name {
                let _ = send(&dh_wire::clear_world_policy_request(&old), false).await;
            }
            set_policy(now, &wanted).await;
        }
        Step::Set => set_policy(now, &wanted).await,
    }
}

enum Step {
    Set,
    Renew,
    Replace(String),
}

async fn set_policy(now: u64, wanted: &(String, i32)) {
    let reply = send(&dh_wire::set_world_policy_request(&wanted.0, wanted.1), false).await;
    with_dh(|d| match reply {
        Err(SendError::NotLoaded) => gone(d, now, Link::Absent, "DistantHorizonsSupportPumpkin was unloaded"),
        Err(SendError::Old(_)) => gone(d, now, Link::TooOld, "DistantHorizonsSupportPumpkin no longer answers the policy API"),
        Ok(bytes) => match dh_wire::parse_set(&bytes) {
            Ok(_) => {
                d.held = Some(wanted.clone());
                d.last_contact_ms = now_ms();
            }
            Err(DhError::Refused(code)) => {
                warn!("DistantHorizonsSupportPumpkin refused the world policy ({code}); retrying in 10 s");
                d.retry_at_tick = now.saturating_add(dh_wire::PROBE_INTERVAL_TICKS);
            }
            Err(e) => {
                debug!("dh: unusable reply to set_world_policy ({e}); retrying in 10 s");
                d.retry_at_tick = now.saturating_add(dh_wire::PROBE_INTERVAL_TICKS);
            }
        },
    });
}

async fn renew(now: u64, wanted: &(String, i32)) {
    let reply = send(&dh_wire::renew_request(), true).await;
    with_dh(|d| match reply {
        Err(SendError::NotLoaded) => gone(d, now, Link::Absent, "DistantHorizonsSupportPumpkin was unloaded"),
        Err(SendError::Old(_)) => gone(d, now, Link::TooOld, "DistantHorizonsSupportPumpkin no longer answers the policy API"),
        Ok(bytes) => match dh_wire::parse_renew(&bytes) {
            Ok(0) => {
                // the DH plugin restarted (or dropped our policy): set it again
                debug!("dh: nothing to renew, setting the policy of '{}' again", wanted.0);
                d.held = None;
            }
            Ok(_) => d.last_contact_ms = now_ms(),
            Err(DhError::Refused(code)) => {
                debug!("dh: renew refused ({code}); setting the policy again");
                d.held = None;
            }
            Err(e) => {
                debug!("dh: unusable reply to renew ({e}); retrying in 10 s");
                d.retry_at_tick = now.saturating_add(dh_wire::PROBE_INTERVAL_TICKS);
            }
        },
    });
}

fn gone(d: &mut Dh, now: u64, link: Link, message: &str) {
    set_link(d, link, message);
    d.held = None;
    d.next_probe_tick = now.saturating_add(dh_wire::PROBE_INTERVAL_TICKS);
}

/// Best-effort `clear_world_policy` of the held policy.
async fn clear_held() {
    let held = with_dh(|d| d.held.take());
    if let Some((world, _)) = held
        && let Ok(bytes) = send(&dh_wire::clear_world_policy_request(&world), false).await
    {
        let _ = dh_wire::parse_clear(&bytes);
    }
}

async fn shutdown() {
    let had = with_dh(|d| d.held.is_some());
    clear_held().await;
    with_dh(|d| {
        if d.link != Link::Disabled {
            d.link = Link::Disabled;
            if had {
                info!("distant-horizons.enabled is off: the world policy is cleared");
            }
        }
    });
}

/// `on_unload`: clears our policy so the interior world gets its LODs back.
pub async fn on_unload() {
    clear_held().await;
    with_dh(|d| d.link = Link::Idle);
}
