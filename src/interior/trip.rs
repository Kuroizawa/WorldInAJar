//! Trips of occupants to teleport allowed worlds (plan 17, `isolation.teleport-allowed-worlds`),
//! the glue over `wiaj_core::trip`.
//!
//! * The teleport guard ([`crate::listener::isolation`]) starts a trip when an occupant is moved
//!   from the interior world to a listed world ([`start`]), lets the return into the same jar
//!   through and bounces every other destination back to the trip's starting spot
//!   ([`schedule_bounce`]).
//! * While a trip lasts ([`suspended_jar`]), the session code treats the player as still inside:
//!   the session, its time and weather, the occupied mark of the jar and the player's miniature
//!   ([`position`]) stay; nothing of leaving a jar runs.
//! * [`arrived`] ends the trip when the player is back in the interior world; [`tick`] brings a
//!   player back whose trip outlived [`TRIP_TIMEOUT_TICKS`] (or was bounced) and forgets trips
//!   whose session is gone (the jar destroyed, the player taken out by the plugin).

use pumpkin_plugin_api::Server;
use tracing::{debug, warn};
use wiaj_core::ids::{JarId, PlayerId};
use wiaj_core::trip::{TRIP_TIMEOUT_TICKS, Trip, world_allowed};

use crate::interior::{policy, service, world};
use crate::state;
use crate::text::{self, msg};

/// Whether the world with key `key` is a teleport allowed world.
#[must_use]
pub fn allowed(key: &str) -> bool {
    world_allowed(&state::config().isolation.teleport_allowed_worlds, key)
}

/// Starts a trip of `pid` out of `jar` from `pos`.
pub fn start(pid: PlayerId, jar: JarId, pos: [f64; 3], yaw: f32, pitch: f32) {
    let deadline = state::current_tick().saturating_add(TRIP_TIMEOUT_TICKS);
    state::with_interior(|i| {
        i.trips.start(
            pid,
            Trip {
                jar,
                pos,
                yaw,
                pitch,
                deadline,
            },
        );
    });
}

/// The jar of `pid`'s trip.
#[must_use]
pub fn trip_jar(pid: PlayerId) -> Option<JarId> {
    state::with_interior(|i| i.trips.get(pid).map(|t| t.jar)).flatten()
}

/// The jar whose session `pid` keeps while standing in the world `world_key` on a trip: the trip
/// exists, the world is a teleport allowed world and the session still points at the trip's jar.
#[must_use]
pub fn suspended_jar(pid: PlayerId, world_key: &str) -> Option<JarId> {
    let jar = trip_jar(pid)?;
    if !allowed(world_key) {
        return None;
    }
    (super::session_jar(pid) == Some(jar)).then_some(jar)
}

/// Where `pid` stood in the jar when its trip started: `(jar, position, yaw, pitch)`.
#[must_use]
pub fn position(pid: PlayerId) -> Option<(JarId, [f64; 3], f32, f32)> {
    state::with_interior(|i| i.trips.get(pid).map(|t| (t.jar, t.pos, t.yaw, t.pitch))).flatten()
}

/// The player is in the interior world again (or quit, or died): the trip is over.
pub fn arrived(pid: PlayerId) {
    let ended = state::with_interior(|i| i.trips.end(pid)).flatten();
    if let Some(t) = ended {
        debug!("trip of {pid} ended (jar {})", t.jar);
    }
}

/// A teleport of `pid` that would end its trip outside the jar was cancelled: bring the player
/// back to the trip's starting spot on the next tick.
pub fn schedule_bounce(pid: PlayerId) {
    state::with_interior(|i| {
        if let Some(t) = i.trips.get(pid).cloned() {
            i.trips.end(pid);
            i.trips.start(
                pid,
                Trip {
                    deadline: 0,
                    ..t
                },
            );
        }
    });
}

/// Brings back players whose trip ran out (or was bounced) and forgets trips that no longer
/// mean anything. Nobody on a trip: one lock, no host call.
pub async fn tick(server: &Server) {
    let now = state::current_tick();
    let due = state::with_interior(|i| if i.trips.is_empty() { Vec::new() } else { i.trips.expired(now) }).unwrap_or_default();
    for pid in due {
        let Some(t) = state::with_interior(|i| i.trips.end(pid)).flatten() else {
            continue;
        };
        let Some(player) = server.get_player_by_uuid(state::uuid_from_player_id(pid)) else {
            continue;
        };
        let here = crate::worlds::key_of(&player.get_world());
        if here == world::world_name() || !allowed(&here) {
            // Back already, or gone elsewhere (the session code handles that like any move).
            continue;
        }
        // Still parked: back to where the session says the player is (the trip's spot unless a
        // combination moved the jar meanwhile), or out like a session that cannot be restored.
        let target = state::with_sessions(|s| s.get(pid).map(|se| (se.jar, se.pos, se.yaw, se.pitch))).flatten();
        let bounced = t.deadline == 0;
        if bounced {
            debug!("player {pid} tried to leave jar {} through '{here}'; bringing them back", t.jar);
        } else {
            warn!("player {pid} did not come back from the teleport allowed world '{here}' in time; bringing them back");
        }
        let moved = match target {
            Some((_, pos, yaw, pitch)) => policy::teleport(server, &player, &world::world_name(), pos, yaw, pitch).await,
            None => false,
        };
        if moved {
            if bounced {
                text::send_player(&player, msg::TELEPORT_OUT_OF_JAR);
            }
        } else {
            service::strand(server, &player, pid).await;
        }
    }
}
