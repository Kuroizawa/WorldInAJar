//! Short trips of an occupant to a *teleport allowed world* (plan 17, `isolation.teleport-allowed-worlds`).
//!
//! Some plugins park a player in a world of their own for a moment and bring them back within a
//! tick or two (a skin plugin re-sends the player's skin that way). Without an exception the
//! teleport guard refuses the hop out of a jar ("You cannot teleport out of a jar."). With the
//! world listed, the hop starts a **trip**: the session is suspended, not ended (no exit handling
//! at all), and the trip ends when the player arrives back in the jar they left.
//!
//! The pure decisions live here; `src/interior/trip.rs` is the glue.

use std::collections::HashMap;

use crate::ids::{JarId, PlayerId};
use crate::world_key;

/// Ticks a trip may last before the player is brought back into the jar (a parking plugin needs
/// one or two; ten seconds leave room for a slow server without stranding anybody).
pub const TRIP_TIMEOUT_TICKS: u64 = 200;

/// One trip: where the player stood in the jar when it started.
#[derive(Clone, Debug, PartialEq)]
pub struct Trip {
    /// The jar the player left.
    pub jar: JarId,
    /// Position in the interior world at the start.
    pub pos: [f64; 3],
    /// Yaw at the start.
    pub yaw: f32,
    /// Pitch at the start.
    pub pitch: f32,
    /// Tick after which the player is brought back.
    pub deadline: u64,
}

/// The trips in progress, by player.
#[derive(Clone, Debug, Default)]
pub struct Trips {
    by_player: HashMap<PlayerId, Trip>,
}

impl Trips {
    /// Starts (or restarts: a second hop before the first return keeps the first spot) a trip.
    pub fn start(&mut self, player: PlayerId, trip: Trip) {
        self.by_player.entry(player).or_insert(trip);
    }

    /// The trip of `player`.
    #[must_use]
    pub fn get(&self, player: PlayerId) -> Option<&Trip> {
        self.by_player.get(&player)
    }

    /// Ends the trip of `player`.
    pub fn end(&mut self, player: PlayerId) -> Option<Trip> {
        self.by_player.remove(&player)
    }

    /// Players whose trip is past its deadline at `now`.
    #[must_use]
    pub fn expired(&self, now: u64) -> Vec<PlayerId> {
        let mut v: Vec<PlayerId> = self
            .by_player
            .iter()
            .filter(|(_, t)| now > t.deadline)
            .map(|(p, _)| *p)
            .collect();
        v.sort_unstable();
        v
    }

    /// Number of trips in progress.
    #[must_use]
    pub fn len(&self) -> usize {
        self.by_player.len()
    }

    /// Whether no trip is in progress.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.by_player.is_empty()
    }
}

/// Whether the world with key `key` (see [`world_key`]) is in `allowed`. An entry may name the
/// world by its key (`pumpkinskins_limbo`, `world|minecraft:the_end`) or, for a world whose name is
/// unique, by that name; a bare shared name means the overworld, as everywhere in the plugin.
#[must_use]
pub fn world_allowed(allowed: &[String], key: &str) -> bool {
    let key = world_key::canonical(key);
    allowed.iter().any(|e| world_key::canonical(e) == key)
}

/// What a teleport of an occupant out of the interior world is.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum Leave {
    /// A trip to an allowed world: let it happen, suspend the session.
    Trip,
    /// Anything else: the guard's usual verdict (refused).
    Guard,
}

/// Decides a teleport out of the interior world. `allowed`: the destination is a teleport allowed
/// world; `in_session`: the player has a session (an occupant); `dest_is_jar_world`: the
/// destination is the world the player's jar stands in (listing that world would open every jar,
/// so it never counts).
#[must_use]
pub fn leave(allowed: bool, in_session: bool, dest_is_jar_world: bool) -> Leave {
    if allowed && in_session && !dest_is_jar_world {
        Leave::Trip
    } else {
        Leave::Guard
    }
}

/// What a teleport of a player who is on a trip is.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum TripMove {
    /// No trip (or its session is gone: the jar was destroyed, the player was taken out by the
    /// plugin): the guard's usual rules.
    NotOnTrip,
    /// Back into the jar the trip started from: let it happen; the trip ends on arrival.
    Return,
    /// To another teleport allowed world: let it happen, the trip goes on.
    Hop,
    /// Anywhere else (another jar, an ordinary world, the interior world outside the jar): cancel
    /// and bring the player back to where the trip started. A trip never ends outside the jar.
    Bounce,
}

/// Decides a teleport of a player who may be on a trip. `trip_jar`: the jar of the trip;
/// `session_jar`: the jar of the player's session now; `to_inside` / `to_jar`: the destination is
/// the interior world / inside that jar; `to_allowed`: the destination is a teleport allowed
/// world.
#[must_use]
pub fn trip_move(
    trip_jar: Option<JarId>,
    session_jar: Option<JarId>,
    to_inside: bool,
    to_jar: Option<JarId>,
    to_allowed: bool,
) -> TripMove {
    let Some(jar) = trip_jar else {
        return TripMove::NotOnTrip;
    };
    if session_jar != Some(jar) {
        return TripMove::NotOnTrip;
    }
    if to_inside && to_jar == Some(jar) {
        TripMove::Return
    } else if !to_inside && to_allowed {
        TripMove::Hop
    } else {
        TripMove::Bounce
    }
}

/// Checks the configured list: blank entries and the interior world itself are dropped with a
/// warning (a trip into the interior world is no trip; it would let a player hop between jars).
#[must_use]
pub fn validate(list: &[String], interior_world: &str, warnings: &mut Vec<String>) -> Vec<String> {
    let interior = world_key::canonical(interior_world);
    let mut out: Vec<String> = Vec::new();
    for e in list {
        let t = e.trim();
        if t.is_empty() {
            warnings.push("Config key 'isolation.teleport-allowed-worlds' has an empty entry; ignoring it.".to_owned());
            continue;
        }
        if world_key::canonical(t) == interior {
            warnings.push(format!(
                "Config key 'isolation.teleport-allowed-worlds' lists the interior world '{t}'; ignoring it."
            ));
            continue;
        }
        if !out.iter().any(|x| world_key::canonical(x) == world_key::canonical(t)) {
            out.push(t.to_owned());
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn jar(n: u128) -> Option<JarId> {
        Some(JarId::from_u128(n))
    }

    #[test]
    fn worlds_match_by_key_or_unique_name() {
        let allowed = vec!["pumpkinskins_limbo".to_owned(), "world|minecraft:the_end".to_owned()];
        assert!(world_allowed(&allowed, "pumpkinskins_limbo"));
        assert!(world_allowed(&allowed, "world|minecraft:the_end"));
        assert!(!world_allowed(&allowed, "world|minecraft:overworld"));
        assert!(!world_allowed(&allowed, "other_limbo"));
        // A bare shared name means the overworld.
        assert!(world_allowed(&["world".to_owned()], "world|minecraft:overworld"));
        assert!(!world_allowed(&[], "pumpkinskins_limbo"));
    }

    #[test]
    fn only_an_occupant_going_to_a_listed_world_other_than_its_jars_starts_a_trip() {
        assert_eq!(leave(true, true, false), Leave::Trip);
        assert_eq!(leave(false, true, false), Leave::Guard, "unlisted world");
        assert_eq!(leave(true, false, false), Leave::Guard, "no session: not an occupant");
        assert_eq!(leave(true, true, true), Leave::Guard, "the jar's own outside world");
    }

    #[test]
    fn a_trip_only_ends_in_the_jar_it_started_from() {
        let j = jar(1);
        assert_eq!(trip_move(None, j, true, j, false), TripMove::NotOnTrip);
        assert_eq!(trip_move(j, None, true, j, false), TripMove::NotOnTrip, "session gone");
        assert_eq!(trip_move(j, jar(2), true, j, false), TripMove::NotOnTrip, "now in another jar");
        assert_eq!(trip_move(j, j, true, j, false), TripMove::Return);
        assert_eq!(trip_move(j, j, false, None, true), TripMove::Hop);
        assert_eq!(trip_move(j, j, true, jar(2), false), TripMove::Bounce, "another jar");
        assert_eq!(trip_move(j, j, true, None, false), TripMove::Bounce, "interior world, no jar");
        assert_eq!(trip_move(j, j, false, None, false), TripMove::Bounce, "an ordinary world");
    }

    #[test]
    fn trips_keep_the_first_spot_and_expire() {
        let mut t = Trips::default();
        let p = PlayerId::from_u128(9);
        let first = Trip {
            jar: JarId::from_u128(1),
            pos: [1.0, 2.0, 3.0],
            yaw: 0.0,
            pitch: 0.0,
            deadline: 100,
        };
        t.start(p, first.clone());
        t.start(
            p,
            Trip {
                pos: [9.0; 3],
                ..first.clone()
            },
        );
        assert_eq!(t.get(p), Some(&first));
        assert!(t.expired(100).is_empty());
        assert_eq!(t.expired(101), vec![p]);
        assert_eq!(t.end(p), Some(first));
        assert!(t.is_empty());
    }

    #[test]
    fn the_interior_world_and_blanks_are_rejected() {
        let mut w = Vec::new();
        let list = vec![
            "pumpkinskins_limbo".to_owned(),
            " ".to_owned(),
            "world_in_a_jar".to_owned(),
            "pumpkinskins_limbo".to_owned(),
        ];
        assert_eq!(validate(&list, "world_in_a_jar", &mut w), vec!["pumpkinskins_limbo".to_owned()]);
        assert_eq!(w.len(), 2);
    }
}
