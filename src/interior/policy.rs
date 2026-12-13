//! Plugin teleport policy using detached cross-world teleports (Plan 03 C1, spec02 §2).
//!
//! Uses the detached `player.teleport(pos, yaw, pitch, world)` exclusively — never the blocking
//! cross-world teleport API, which can deadlock when a teleport triggers our own chunk generator.

use pumpkin_plugin_api::{Player, Server};
use wiaj_core::arrival::Body;
use wiaj_core::ids::PlayerId;

use crate::state;
use crate::tick::Budget;

/// Ticks an in-flight plugin teleport marker stays valid before automatic expiry.
const IN_FLIGHT_EXPIRY_TICKS: u64 = 40;
/// Minimum age (ticks) of an in-flight marker before an observed arrival may clear it.
const ARRIVAL_CLEAR_MIN_AGE_TICKS: u64 = 3;

/// Performs a plugin-authorized teleport to `world_name` near `pos` with `(yaw, pitch)`.
///
/// Plan 17: the point is checked first (`interior::arrival::settle_or_keep`): when the player
/// would stand inside a block, in lava or in the air, the nearest suitable point is used instead
/// (inside the same jar's room for an interior point, within a few blocks outside). A player in
/// spectator mode has no collision and is moved to `pos` as it is.
///
/// Marks the player in `in_flight_teleports` before teleporting so later isolation guards can
/// allow the move, and clears the marker either when arrival is observed or 40 ticks later.
/// Returns `false` if `world_name` is not loaded.
pub async fn teleport(
    server: &Server,
    player: &Player,
    world_name: &str,
    pos: [f64; 3],
    yaw: f32,
    pitch: f32,
) -> bool {
    let pos = if matches!(player.get_gamemode(), pumpkin_plugin_api::common::GameMode::Spectator) {
        pos
    } else {
        crate::interior::arrival::settle_or_keep(server, world_name, pos, &Body::PLAYER, "teleport")
    };
    teleport_exact(server, player, world_name, pos, yaw, pitch).await
}

/// [`teleport`] to exactly `pos`, without the arrival check: for points that were settled
/// already (entries, restores) and for spectator moves.
pub async fn teleport_exact(
    server: &Server,
    player: &Player,
    world_name: &str,
    pos: [f64; 3],
    yaw: f32,
    pitch: f32,
) -> bool {
    let Some(target_world) = crate::worlds::by_key(server, world_name) else {
        return false;
    };

    let player_id = state::player_id_from_uuid(player.get_id());
    let expiry = state::current_tick().saturating_add(IN_FLIGHT_EXPIRY_TICKS);
    state::with_interior(|i| {
        i.in_flight_teleports.insert(player_id, expiry);
    });

    // A player sent into the interior world is watched until the chunks around the arrival point
    // are materialized (frozen meanwhile, see `interior::materialize`).
    if world_name == crate::interior::world::world_name() {
        crate::interior::materialize::note_arrival(player_id, pos);
    }

    // Detached teleport — lock is NOT held across this host call.
    player.teleport((pos[0], pos[1], pos[2]), Some(yaw), Some(pitch), target_world).await;
    true
}

/// Returns whether a plugin-initiated teleport is currently marked in flight for `player`
/// (`TeleportPolicy.isPermitted`, spec02 §2.3). The isolation guard lets such moves pass.
#[must_use]
pub fn is_permitted(player: PlayerId) -> bool {
    let now = state::current_tick();
    state::with_interior(|i| {
        i.in_flight_teleports
            .get(&player)
            .is_some_and(|&expiry| expiry > now)
    })
    .unwrap_or(false)
}

/// Clears the in-flight teleport marker for `player` once their arrival is observed.
///
/// A cross-world plugin teleport is detached: the host performs it shortly **after**
/// [`teleport`] returned, so a session sync that still sees the player in the old place must not
/// clear the marker before the guard saw the move. The marker is therefore only cleared once it
/// is older than [`ARRIVAL_CLEAR_MIN_AGE_TICKS`].
pub fn mark_arrived(player: PlayerId) {
    let now = state::current_tick();
    state::with_interior(|i| {
        let clearable = i.in_flight_teleports.get(&player).is_some_and(|&expiry| {
            expiry
                .saturating_sub(IN_FLIGHT_EXPIRY_TICKS)
                .saturating_add(ARRIVAL_CLEAR_MIN_AGE_TICKS)
                <= now
        });
        if clearable {
            i.in_flight_teleports.remove(&player);
        }
    });
}

/// Tick phase: expires stale in-flight teleport markers after 40 ticks.
pub fn tick_expire(_server: &Server, _budget: &mut Budget) {
    let now = state::current_tick();
    state::with_interior(|i| {
        if !i.in_flight_teleports.is_empty() {
            i.in_flight_teleports.retain(|_, &mut expiry| expiry > now);
        }
    });
}
