//! The outside sun and weather inside a jar (plan 17 phase 4): pure decisions, no host calls.
//!
//! An occupant sees the time of day and the weather of the world their jar stands in. The
//! interior world is shared by jars standing in different worlds, so this is per player:
//!
//! * **Time:** an absolute per-player time equal to the outside world's time of day (the host
//!   keeps advancing it on the client at the world's rate). The host overwrites a player's own
//!   time whenever a world broadcasts its clock (`/time`, sleeping, a game rule change), and an
//!   outside clock that jumps is not seen at all; [`ClockWatch`] tells such a jump from normal
//!   ticking so the plugin re-applies the time within one check.
//! * **Weather:** per-player rain and thunder levels sent as client game events (the host's
//!   per-player weather only stores a value). [`WeatherState`] fades towards the outside weather
//!   at the vanilla transition speed and lists the events to send.
//! * **Restore:** what the player had before entry ([`SavedTime`]) is put back on every way out.

use std::collections::HashMap;

/// One check of a world clock: its time of day (total ticks, day count included) and its age.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct ClockSample {
    /// `world.get-time-of-day`.
    pub time_of_day: i64,
    /// `world.get-world-age` (ticks the world has run; never jumps).
    pub age: i64,
}

/// Difference in ticks a clock may deviate from "advanced with the age" or "stood still" without
/// counting as a jump (partial ticks, a tick between the two reads).
pub const JUMP_TOLERANCE: i64 = 2;

/// Whether a clock went from `prev` to `now` other than by ticking normally: a normal clock
/// advances exactly as much as the world age, a paused one (no daylight cycle) not at all.
#[must_use]
pub fn is_jump(prev: ClockSample, now: ClockSample) -> bool {
    let d_age = now.age.saturating_sub(prev.age);
    let d_time = now.time_of_day.saturating_sub(prev.time_of_day);
    let near = |a: i64, b: i64| a.saturating_sub(b).abs() <= JUMP_TOLERANCE;
    if d_age < 0 {
        // The world was replaced (age went back): treat as a jump.
        return true;
    }
    !(near(d_time, d_age) || near(d_time, 0))
}

/// Last clock sample per world key; reports jumps.
#[derive(Clone, Debug, Default)]
pub struct ClockWatch {
    last: HashMap<String, ClockSample>,
}

impl ClockWatch {
    /// Records `now` for `world`; `true` when the clock jumped since the last sample (a world
    /// seen for the first time does not count as a jump).
    pub fn observe(&mut self, world: &str, now: ClockSample) -> bool {
        match self.last.insert(world.to_owned(), now) {
            Some(prev) => is_jump(prev, now),
            None => false,
        }
    }

    /// Forgets every world `keep` rejects (no occupant looks at it any more).
    pub fn retain(&mut self, mut keep: impl FnMut(&str) -> bool) {
        self.last.retain(|w, _| keep(w));
    }

    /// Number of watched worlds.
    #[must_use]
    pub fn len(&self) -> usize {
        self.last.len()
    }

    /// Whether no world is watched.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.last.is_empty()
    }
}

/// A player's own time before the plugin set one: `None` = they followed their world's clock.
pub type SavedTime = Option<(u64, bool)>;

/// What to do with the player's time when they leave a jar.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum TimeRestore {
    /// `set-player-time(time, relative)`: what another plugin had set before entry.
    Set(u64, bool),
    /// `reset-player-time`: back to the clock of their world.
    Reset,
    /// Nothing: the plugin never set a time for them.
    Keep,
}

/// The restore of the time on exit: the time saved at entry, if the plugin applied one at all.
#[must_use]
pub const fn time_restore(applied: bool, saved: SavedTime) -> TimeRestore {
    match (applied, saved) {
        (false, _) => TimeRestore::Keep,
        (true, Some((t, rel))) => TimeRestore::Set(t, rel),
        (true, None) => TimeRestore::Reset,
    }
}

/// Client game events of the weather (`client-game-event` of the plugin API).
#[derive(Copy, Clone, Debug, PartialEq)]
pub enum WeatherEvent {
    /// `begin-raining`: the client sets its rain level to 0 and starts raining.
    BeginRaining,
    /// `end-raining`: the client sets its rain level to 1 and stops raining.
    EndRaining,
    /// `rain-level-change` (0..=1).
    RainLevel(f32),
    /// `thunder-level-change` (0..=1).
    ThunderLevel(f32),
}

/// Rain / thunder level change per tick on the client and the server (vanilla
/// `ServerLevel.advanceWeatherCycle`: 0.01 per tick).
pub const WEATHER_SPEED_PER_TICK: f32 = 0.01;

/// Target levels of a world's weather: rain 1 while raining, thunder 1 while thundering (thunder
/// only shows with rain).
#[must_use]
pub fn weather_target(raining: bool, thundering: bool) -> (f32, f32) {
    let rain = if raining { 1.0 } else { 0.0 };
    let thunder = if raining && thundering { 1.0 } else { 0.0 };
    (rain, thunder)
}

fn approach(current: f32, target: f32, step: f32) -> f32 {
    if current < target {
        (current + step).min(target)
    } else {
        (current - step).max(target)
    }
}

/// The weather one occupant's client shows, as the plugin set it.
#[derive(Copy, Clone, Debug, PartialEq)]
pub struct WeatherState {
    /// Rain level the client has (0..=1).
    pub rain: f32,
    /// Thunder level the client has (0..=1).
    pub thunder: f32,
}

impl WeatherState {
    /// Sets the client to `levels` at once (entry, a resend after a respawn, the restore on
    /// exit): the full event sequence, independent of what the client had.
    #[must_use]
    pub fn immediate(levels: (f32, f32)) -> (Self, Vec<WeatherEvent>) {
        let (rain, thunder) = (levels.0.clamp(0.0, 1.0), levels.1.clamp(0.0, 1.0));
        let start = if rain > 0.0 { WeatherEvent::BeginRaining } else { WeatherEvent::EndRaining };
        (
            Self { rain, thunder },
            vec![start, WeatherEvent::RainLevel(rain), WeatherEvent::ThunderLevel(thunder)],
        )
    }

    /// One step of `ticks` ticks towards `target` at the vanilla speed; the events that bring
    /// the client there (none when nothing changes).
    pub fn step(&mut self, target: (f32, f32), ticks: u64) -> Vec<WeatherEvent> {
        #[allow(clippy::cast_precision_loss)]
        let step = WEATHER_SPEED_PER_TICK * ticks.min(100) as f32;
        let mut out = Vec::new();
        let rain = approach(self.rain, target.0.clamp(0.0, 1.0), step);
        if (rain - self.rain).abs() > f32::EPSILON {
            if self.rain <= 0.0 && rain > 0.0 {
                out.push(WeatherEvent::BeginRaining);
            } else if rain <= 0.0 {
                // `end-raining` sets the client's level to 1: the level follows at once.
                out.push(WeatherEvent::EndRaining);
            }
            out.push(WeatherEvent::RainLevel(rain));
            self.rain = rain;
        }
        let thunder = approach(self.thunder, target.1.clamp(0.0, 1.0), step);
        if (thunder - self.thunder).abs() > f32::EPSILON {
            out.push(WeatherEvent::ThunderLevel(thunder));
            self.thunder = thunder;
        }
        out
    }

    /// Whether the client shows `target` already.
    #[must_use]
    pub fn reached(&self, target: (f32, f32)) -> bool {
        (self.rain - target.0).abs() <= f32::EPSILON && (self.thunder - target.1).abs() <= f32::EPSILON
    }
}

/// Upper bound of the nesting followed to find the world a jar stands in (a jar placed inside
/// another jar's interior, and so on); a deeper chain or a ring gives up.
pub const MAX_NESTING: usize = 8;

#[cfg(test)]
mod tests {
    use super::*;

    fn s(time_of_day: i64, age: i64) -> ClockSample {
        ClockSample { time_of_day, age }
    }

    #[test]
    fn a_ticking_or_paused_clock_is_no_jump() {
        assert!(!is_jump(s(1000, 50), s(1010, 60)));
        assert!(!is_jump(s(1000, 50), s(1011, 60)), "one tick between the reads");
        assert!(!is_jump(s(1000, 50), s(1000, 60)), "daylight cycle off");
        assert!(!is_jump(s(1000, 50), s(1000, 50)));
    }

    #[test]
    fn time_set_sleep_and_a_replaced_world_are_jumps() {
        assert!(is_jump(s(13_000, 50), s(1000, 60)), "/time set day");
        assert!(is_jump(s(1000, 50), s(24_000, 60)), "slept through the night");
        assert!(is_jump(s(1000, 50), s(1100, 60)), "/time add 90");
        assert!(is_jump(s(1000, 50), s(1000, 10)), "age went back");
    }

    #[test]
    fn the_watch_reports_jumps_per_world() {
        let mut w = ClockWatch::default();
        assert!(!w.observe("world", s(0, 0)), "first sight");
        assert!(!w.observe("nether", s(500, 0)));
        assert!(!w.observe("world", s(10, 10)));
        assert!(w.observe("world", s(6000, 20)));
        assert!(!w.observe("nether", s(500, 20)));
        w.retain(|k| k == "world");
        assert_eq!(w.len(), 1);
    }

    #[test]
    fn restore_puts_back_what_the_player_had() {
        assert_eq!(time_restore(false, Some((5, true))), TimeRestore::Keep);
        assert_eq!(time_restore(true, Some((18_000, false))), TimeRestore::Set(18_000, false));
        assert_eq!(time_restore(true, Some((300, true))), TimeRestore::Set(300, true));
        assert_eq!(time_restore(true, None), TimeRestore::Reset);
    }

    #[test]
    fn immediate_weather_is_a_full_sequence() {
        let (st, ev) = WeatherState::immediate(weather_target(true, true));
        assert_eq!(st, WeatherState { rain: 1.0, thunder: 1.0 });
        assert_eq!(
            ev,
            vec![WeatherEvent::BeginRaining, WeatherEvent::RainLevel(1.0), WeatherEvent::ThunderLevel(1.0)]
        );
        let (st, ev) = WeatherState::immediate(weather_target(false, true));
        assert_eq!(st, WeatherState { rain: 0.0, thunder: 0.0 }, "no thunder without rain");
        assert_eq!(
            ev,
            vec![WeatherEvent::EndRaining, WeatherEvent::RainLevel(0.0), WeatherEvent::ThunderLevel(0.0)]
        );
    }

    #[test]
    fn weather_fades_at_the_vanilla_speed() {
        let (mut st, _) = WeatherState::immediate((0.0, 0.0));
        // Rain starts: begin-raining once, then levels in steps of 0.1 per 10 ticks.
        let ev = st.step((1.0, 0.0), 10);
        assert_eq!(ev.first(), Some(&WeatherEvent::BeginRaining));
        assert!(matches!(ev.get(1), Some(WeatherEvent::RainLevel(l)) if (l - 0.1).abs() < 1e-6));
        let mut steps = 1;
        while !st.reached((1.0, 0.0)) {
            let ev = st.step((1.0, 0.0), 10);
            assert!(!ev.contains(&WeatherEvent::BeginRaining));
            steps += 1;
            assert!(steps < 20);
        }
        assert_eq!(steps, 10, "100 ticks from clear to full rain, like vanilla");
        assert!(st.step((1.0, 0.0), 10).is_empty(), "nothing to send once reached");
        // Rain stops: levels go down; the last step sends end-raining before the 0 level.
        let mut last = Vec::new();
        while !st.reached((0.0, 0.0)) {
            last = st.step((0.0, 0.0), 10);
        }
        assert_eq!(last, vec![WeatherEvent::EndRaining, WeatherEvent::RainLevel(0.0)]);
    }
}
