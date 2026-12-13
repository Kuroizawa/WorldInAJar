//! The outside sun and weather for occupants (plan 17 phase 4), the glue over
//! `wiaj_core::environment`.
//!
//! * [`apply`] (session confirmed, every [`super::service`] re-apply period, after a respawn or a
//!   world change): the player's own time becomes the absolute time of day of the world their
//!   jar stands in ([`outside_world_of`]: a carried jar's holder, a jar inside another jar's
//!   interior followed to the real world), and their client gets that world's rain and thunder
//!   as game events (the host's `set-player-weather` only stores a value, it sends nothing).
//!   What the player had before (another plugin's per-player time) is saved once.
//! * [`tick`] (every [`CHECK_TICKS`]): one clock and weather read per world occupants look at,
//!   plus the interior world. A clock that jumped (`/time set`, sleeping) gets its occupants'
//!   time re-applied; a jump of the interior world's clock (its broadcast overwrote every
//!   occupant's own time) re-applies everybody's. Weather changes fade at the vanilla speed. The
//!   interior world is kept clear (a long clear-weather duration; rain started there anyway is
//!   stopped and the occupants' weather sent again once its fade-out broadcasts ended).
//! * [`reset`] (every way out of a jar, see the exit list in plan 17 §8.5): the saved time is put
//!   back (or the player follows their world's clock again) and the client gets the weather of the
//!   world the player stands in now.
//! * [`drop_player`] (quit): the host forgets a player's own time with the player object; only
//!   the plugin's record goes.
//!
//! Nothing applied, nobody inside: [`tick`] returns after one check (no host call).

use std::collections::{HashMap, HashSet};

use pumpkin_plugin_api::player::ClientGameEvent;
use pumpkin_plugin_api::{Player, Server};
use tracing::{debug, info};
use wiaj_core::environment::{
    ClockSample, ClockWatch, MAX_NESTING, SavedTime, TimeRestore, WeatherEvent, WeatherState, time_restore,
    weather_target,
};
use wiaj_core::ids::PlayerId;
use wiaj_core::record::JarRecord;

use crate::interior::world;
use crate::preview::virtual_::note_host_calls;
use crate::state;

/// Ticks between two checks of the clocks and the weather.
pub const CHECK_TICKS: u64 = 10;
/// Clear-weather duration given to the interior world (about 3.4 years of ticks): its own weather
/// cycle never starts rain.
const INTERIOR_CLEAR_TICKS: i32 = i32::MAX;
/// Ticks a player who left a jar is watched for the world change of their exit teleport.
const AFTER_EXIT_TICKS: u64 = 100;
/// Ticks after stopping rain in the interior world before the occupants' weather is sent again
/// (the world broadcasts its fading rain level every tick until it reaches 0).
const INTERIOR_RESEND_DELAY: u64 = 40;

/// What the plugin set for one occupant.
#[derive(Clone, Debug, Default)]
pub struct PlayerEnv {
    /// World key whose time and weather the player gets.
    pub world: String,
    /// The plugin set the player's own time.
    pub time_applied: bool,
    /// The player's own time before the first application.
    pub saved_time: SavedTime,
    /// The weather the client shows, once sent.
    pub weather: Option<WeatherState>,
}

/// Runtime state (never persisted: the host does not keep a player's own time across a restart).
#[derive(Debug, Default)]
pub struct EnvState {
    /// Occupants the plugin set time or weather for.
    pub players: HashMap<PlayerId, PlayerEnv>,
    clocks: ClockWatch,
    last_check: u64,
    /// Tick at which every occupant's weather is sent again (`0`: none due).
    resend_at: u64,
    /// Players who left a jar while still standing in the interior world (the exit teleport had
    /// not landed): the weather of the world they land in is sent once they are there, until the
    /// given tick, and the time restore is repeated there. The host sends a world's weather and
    /// clock on join only, not on a world change.
    after_exit: HashMap<PlayerId, (u64, TimeRestore, bool)>,
}

fn to_api(e: WeatherEvent) -> (ClientGameEvent, f32) {
    match e {
        WeatherEvent::BeginRaining => (ClientGameEvent::BeginRaining, 0.0),
        WeatherEvent::EndRaining => (ClientGameEvent::EndRaining, 0.0),
        WeatherEvent::RainLevel(l) => (ClientGameEvent::RainLevelChange, l),
        WeatherEvent::ThunderLevel(l) => (ClientGameEvent::ThunderLevelChange, l),
    }
}

/// Sends weather events to a Java client (Bedrock clients get none: no game-event call exists
/// for them). Returns the host calls made.
fn send_weather(player: &Player, events: &[WeatherEvent]) -> u64 {
    if events.is_empty() {
        return 0;
    }
    let Some(java) = player.as_java() else {
        return 1;
    };
    for e in events {
        let (ev, v) = to_api(*e);
        java.send_game_event(ev, v);
    }
    1 + events.len() as u64
}

/// The world `jar` really stands in: its placement world, a carried jar's holder's world, and for
/// a jar inside another jar's interior the world of that outer jar (up to [`MAX_NESTING`] levels).
/// `None` when the chain cannot be resolved (a ring, an unknown place).
#[must_use]
pub fn outside_world_of(server: &Server, jar: &JarRecord) -> Option<String> {
    let interior = world::world_name();
    let mut rec = jar.clone();
    let mut seen = HashSet::new();
    for _ in 0..MAX_NESTING {
        if !seen.insert(rec.id()) {
            return None;
        }
        let anchor = crate::carrier::real_world_anchor(server, &rec)?;
        if anchor.world != interior {
            return Some(anchor.world);
        }
        rec = super::service::jar_at_position(anchor.pos)?;
    }
    None
}

/// Applies the time and weather of the world `jar` stands in to `player` (see the module doc).
pub fn apply(server: &Server, player: &Player, jar: &JarRecord) {
    let cfg = state::config().interior.environment;
    if !cfg.sync_time && !cfg.sync_weather {
        return;
    }
    let pid = state::player_id_from_uuid(player.get_id());
    let Some(key) = outside_world_of(server, jar) else {
        return;
    };
    let Some(outside) = crate::worlds::by_key(server, &key) else {
        return;
    };
    let mut calls = 4u64;
    let mut env = state::with_interior(|i| i.environment.players.get(&pid).cloned()).flatten().unwrap_or_default();
    if cfg.sync_time {
        if !env.time_applied {
            env.saved_time = player.get_player_time().map(|t| (t, player.is_player_time_relative()));
            calls += 2;
        }
        player.set_player_time(outside.get_time_of_day(), false);
        env.time_applied = true;
        calls += 2;
    }
    if cfg.sync_weather {
        // A re-apply sends what the client should show now (a fade in progress continues from
        // there); the first one the outside weather itself.
        let levels = env
            .weather
            .filter(|_| env.world == key)
            .map_or_else(|| weather_target(outside.is_raining(), outside.is_thundering()), |w| (w.rain, w.thunder));
        let (st, events) = WeatherState::immediate(levels);
        calls += 2 + send_weather(player, &events);
        env.weather = Some(st);
    }
    env.world = key;
    state::with_interior(|i| {
        i.environment.players.insert(pid, env);
    });
    note_host_calls(calls);
}

/// Puts back what `player` had before entering a jar (see the module doc). No-op for a player
/// the plugin set nothing for.
pub fn reset(player: &Player) {
    let pid = state::player_id_from_uuid(player.get_id());
    let Some(env) = state::with_interior(|i| i.environment.players.remove(&pid)).flatten() else {
        return;
    };
    let mut calls = 2u64;
    let restore = time_restore(env.time_applied, env.saved_time);
    restore_time(player, restore);
    // Still in the interior world (the exit teleport has not landed yet): the world the player
    // lands in gets its say once they are there (see `EnvState::after_exit`).
    if crate::worlds::key_of(&player.get_world()) == world::world_name()
        && (restore != TimeRestore::Keep || env.weather.is_some())
    {
        let until = state::current_tick().saturating_add(AFTER_EXIT_TICKS);
        state::with_interior(|i| {
            i.environment.after_exit.insert(pid, (until, restore, env.weather.is_some()));
        });
    }
    if env.weather.is_some() {
        // The weather of the world the player stands in now. When that is still the interior
        // world (the exit teleport has not landed yet), the weather of the world they land in is
        // sent once they are there: the host sends weather on join only, not on a world change.
        let w = player.get_world();
        let (_, events) = WeatherState::immediate(weather_target(w.is_raining(), w.is_thundering()));
        calls += 3 + send_weather(player, &events);
    }
    note_host_calls(calls);
}

/// The player quit: the host drops their own time with the player object.
pub fn drop_player(pid: PlayerId) {
    state::with_interior(|i| {
        i.environment.players.remove(&pid);
        i.environment.after_exit.remove(&pid);
    });
}

/// Puts a player's own time back as decided by [`time_restore`].
fn restore_time(player: &Player, restore: TimeRestore) {
    match restore {
        TimeRestore::Set(t, rel) => player.set_player_time(t, rel),
        TimeRestore::Reset => player.reset_player_time(),
        TimeRestore::Keep => {}
    }
}

/// Repeats the time restore and sends the weather of the world they landed in to players who left
/// a jar (see [`EnvState::after_exit`]). Nothing pending: one lock, no host call.
fn finish_exits(server: &Server, now: u64) {
    let pending: Vec<(PlayerId, (u64, TimeRestore, bool))> = state::with_interior(|i| {
        i.environment.after_exit.iter().map(|(k, v)| (*k, *v)).collect()
    })
    .unwrap_or_default();
    if pending.is_empty() {
        return;
    }
    let interior = world::world_name();
    let mut calls = 0u64;
    for (pid, (until, restore, weather)) in pending {
        calls += 1;
        let done = match server.get_player_by_uuid(state::uuid_from_player_id(pid)) {
            None => true,
            Some(player) => {
                let w = player.get_world();
                calls += 2;
                if crate::worlds::key_of(&w) == interior {
                    // Still in the interior world (inside a jar again: a new session owns it).
                    now >= until || state::with_interior(|i| i.environment.players.contains_key(&pid)).unwrap_or(true)
                } else {
                    // Landed: the time (sent against the new world's clock) and its weather.
                    restore_time(&player, restore);
                    calls += 1;
                    if weather {
                        let (_, events) = WeatherState::immediate(weather_target(w.is_raining(), w.is_thundering()));
                        calls += 2 + send_weather(&player, &events);
                    }
                    true
                }
            }
        };
        if done {
            state::with_interior(|i| {
                i.environment.after_exit.remove(&pid);
            });
        }
    }
    note_host_calls(calls);
}

/// Every occupant's time and weather are re-applied by the next session sync (after a respawn or
/// a world change the client starts a new level: clear weather).
pub fn invalidate(pid: PlayerId) {
    state::with_interior(|i| {
        i.env_applied_tick.remove(&pid);
    });
}

/// The interior world never rains on its own (called when it is ready and by [`tick`]).
pub async fn keep_interior_clear(world: &pumpkin_plugin_api::World) -> bool {
    world.set_clear_weather_duration(INTERIOR_CLEAR_TICKS);
    if world.is_raining() || world.is_thundering() {
        world.set_raining(false).await;
        world.set_thundering(false).await;
        return true;
    }
    false
}

/// Tick phase (every [`CHECK_TICKS`]): clock jumps, weather fades, the interior world's weather.
pub async fn tick(server: &Server) {
    let now = state::current_tick();
    finish_exits(server, now);
    let (due, worlds, last) = state::with_interior(|i| {
        let e = &mut i.environment;
        if e.players.is_empty() || now.saturating_sub(e.last_check) < CHECK_TICKS {
            return (false, Vec::new(), 0);
        }
        let last = e.last_check;
        e.last_check = now;
        let mut w: Vec<String> = e.players.values().map(|p| p.world.clone()).collect();
        w.sort_unstable();
        w.dedup();
        (true, w, last)
    })
    .unwrap_or((false, Vec::new(), 0));
    if !due {
        return;
    }
    let cfg = state::config().interior.environment;
    let elapsed = now.saturating_sub(last).clamp(1, 100);
    let mut calls = 0u64;

    // The worlds: clocks (jumps) and weather targets.
    let mut jumped: HashSet<String> = HashSet::new();
    let mut targets: HashMap<String, (f32, f32)> = HashMap::new();
    let mut times: HashMap<String, u64> = HashMap::new();
    for key in &worlds {
        calls += 1;
        let Some(w) = crate::worlds::by_key(server, key) else {
            continue;
        };
        let tod = w.get_time_of_day();
        let sample = ClockSample {
            time_of_day: i64::try_from(tod).unwrap_or(i64::MAX),
            age: w.get_world_age(),
        };
        targets.insert(key.clone(), weather_target(w.is_raining(), w.is_thundering()));
        times.insert(key.clone(), tod);
        calls += 4;
        if state::with_interior(|i| i.environment.clocks.observe(key, sample)).unwrap_or(false) {
            jumped.insert(key.clone());
        }
    }
    let interior_key = world::world_name();
    let mut interior_jump = false;
    if let Some(iw) = crate::worlds::by_key(server, &interior_key) {
        let sample = ClockSample {
            time_of_day: i64::try_from(iw.get_time_of_day()).unwrap_or(i64::MAX),
            age: iw.get_world_age(),
        };
        calls += 3;
        interior_jump = state::with_interior(|i| i.environment.clocks.observe(&interior_key, sample)).unwrap_or(false);
        calls += 4;
        if keep_interior_clear(&iw).await {
            debug!("environment: rain started in the interior world was stopped; occupants' weather follows");
            state::with_interior(|i| i.environment.resend_at = now.saturating_add(INTERIOR_RESEND_DELAY));
        }
    }
    state::with_interior(|i| {
        let keep: HashSet<&String> = worlds.iter().collect();
        i.environment.clocks.retain(|w| w == interior_key || keep.contains(&w.to_owned()));
    });
    let resend_all = state::with_interior(|i| {
        let due = i.environment.resend_at != 0 && now >= i.environment.resend_at;
        if due {
            i.environment.resend_at = 0;
        }
        due
    })
    .unwrap_or(false);

    // The players.
    let mut reapplied = 0u32;
    let players: Vec<(PlayerId, PlayerEnv)> = state::with_interior(|i| {
        i.environment.players.iter().map(|(k, v)| (*k, v.clone())).collect()
    })
    .unwrap_or_default();
    for (pid, mut env) in players {
        let time_due = cfg.sync_time && env.time_applied && (interior_jump || jumped.contains(&env.world));
        let mut events: Vec<WeatherEvent> = Vec::new();
        if cfg.sync_weather
            && let (Some(st), Some(target)) = (env.weather.as_mut(), targets.get(&env.world))
        {
            events = if resend_all {
                st.step(*target, elapsed);
                WeatherState::immediate((st.rain, st.thunder)).1
            } else {
                st.step(*target, elapsed)
            };
        }
        if !time_due && events.is_empty() {
            continue;
        }
        calls += 1;
        let Some(player) = server.get_player_by_uuid(state::uuid_from_player_id(pid)) else {
            continue;
        };
        if time_due && let Some(&tod) = times.get(&env.world) {
            player.set_player_time(tod, false);
            calls += 1;
            reapplied += 1;
        }
        calls += send_weather(&player, &events);
        state::with_interior(|i| {
            if let Some(slot) = i.environment.players.get_mut(&pid) {
                slot.weather = env.weather;
            }
        });
    }
    if reapplied > 0 {
        let mut which: Vec<&String> = jumped.iter().collect();
        which.sort_unstable();
        info!(
            "environment: time re-applied to {reapplied} occupant(s) after a clock jump (outside {which:?}, interior world {interior_jump})"
        );
    }
    note_host_calls(calls);
}

/// Resets every occupant the plugin set something for (plugin unload: the players stay online).
pub fn reset_all(server: &Server) {
    let ids: Vec<PlayerId> =
        state::with_interior(|i| i.environment.players.keys().copied().collect()).unwrap_or_default();
    for pid in ids {
        match server.get_player_by_uuid(state::uuid_from_player_id(pid)) {
            Some(player) => reset(&player),
            None => drop_player(pid),
        }
    }
}
