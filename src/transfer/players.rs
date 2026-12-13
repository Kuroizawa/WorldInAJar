//! Player walk-through (spec03 §B.3, §B.5, §B.7, §B.8, §B.10; Plan 07 B).
//!
//! Pumpkin has no cheap move event (workflow R6), so a **single tick phase** polls positions —
//! and only for *candidates*:
//!
//! * interior side: players the session map says are inside a jar -> only that jar's interior
//!   door is tested ([`wiaj_core::transfer::within_interior_window`]);
//! * exterior side: players standing in a chunk of the **spatial index of placed portal jars**
//!   (`JarRepository::portal_jars_in_chunk`) -> only the jars of that chunk are tested.
//!
//! Positions come from the shared per-tick player cache ([`crate::tick::cached_players`]); the
//! previous tick's position is the `from` of the progress test (`previousLivingLocation`, a first
//! sighting uses `to - velocity`). **Host calls beyond the shared cache are made only after the
//! cheap position tests passed**: `get_velocity` (only if the position delta alone did not
//! decide), the player lookup and the teleport itself.
//!
//! Like Java, a walk-through never checks the enter permission or door clogging (spec03 Part D #33).

use pumpkin_plugin_api::Server;
use tracing::{debug, warn};
use wiaj_core::face::Face;
use wiaj_core::ids::{JarId, PlayerId};
use wiaj_core::layout::CellLayout;
use wiaj_core::sessions::Session;
use wiaj_core::transfer::{
    APPROACH_EPSILON, InteriorDoor, PLAYER_HEIGHT, PLAYER_WIDTH, box_contains,
    inside_destination, outside_destination, outward_progress, outward_velocity,
    synthetic_previous, within_exterior_window, within_interior_window,
};

use crate::interior::{self, policy, world};
use crate::state::{self, PlayerSnapshot};
use crate::tick::{self, Budget};
use crate::hooks;

/// Ticks after a cross-world transfer when the preserved velocity is re-applied (the detached
/// teleport has completed by then).
const VELOCITY_REAPPLY_DELAY_TICKS: u64 = 3;
/// Pending window of the session created for an exterior -> interior walk-through.
const ENTRY_PENDING_TICKS: u64 = 100;
/// Host calls made by [`policy::teleport`]: `get_world_by_name`, `get_id`, `teleport`.
const TELEPORT_CALLS: u32 = 3;

/// What one run of the phase did (selftest / diagnostics).
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct PhaseStats {
    /// Players whose door test passed the cheap position tests.
    pub candidates: u32,
    /// Host calls made by the phase itself (excluding the shared player cache).
    pub host_calls: u32,
    /// Transfers started.
    pub transfers: u32,
}

/// Door facts of a jar's exterior opening.
struct ExteriorInfo {
    id: JarId,
    door: Face,
    door_block: [i32; 3],
    scan_box: [f64; 6],
}

/// Door facts of a jar's interior opening.
struct InteriorInfo {
    id: JarId,
    door: InteriorDoor,
}

// UPSTREAM V9 (kept, plan 16 phase 4: the move event is a blocking call per movement packet,
// `entity/player/client_move.rs:255-271`; items and mobs are polled anyway): per-tick position polling
/// Tick phase: polls walk-through candidates every tick.
pub async fn tick_walkthrough(server: &Server, _budget: &mut Budget) {
    // `transfer.players` (default off, live): without it nobody is moved by touching a portal.
    // Velocities of transfers made before a reload are still handed back.
    if !state::config().transfer.players {
        let has_state = state::with_transfer(|t| !t.pending_velocity.is_empty() || !t.prev.is_empty())
            .unwrap_or(false);
        if has_state {
            let mut stats = PhaseStats::default();
            apply_pending_velocity(server, state::current_tick(), &mut stats);
            state::with_transfer(|t| {
                t.prev.clear();
                t.cooldowns.purge(u64::MAX);
            });
        }
        return;
    }
    let has_sessions = state::with_sessions(|s| !s.is_empty()).unwrap_or(false);
    let has_portals = state::with_repo(|r| r.has_placed_portals()).unwrap_or(false);
    let has_pending = state::with_transfer(|t| !t.pending_velocity.is_empty()).unwrap_or(false);
    if !has_sessions && !has_portals && !has_pending {
        state::with_transfer(|t| {
            t.prev.clear();
            t.cooldowns.purge(u64::MAX);
        });
        return;
    }
    let players = if has_sessions || has_portals {
        tick::cached_players(server)
    } else {
        Vec::new()
    };
    let _ = run_phase(server, &players, state::current_tick()).await;
}

/// Runs the phase for `players` at tick `now`. Split from [`tick_walkthrough`] so the selftest
/// can feed synthetic snapshots and read the host-call count.
pub async fn run_phase(server: &Server, players: &[PlayerSnapshot], now: u64) -> PhaseStats {
    let mut stats = PhaseStats::default();
    apply_pending_velocity(server, now, &mut stats);

    let has_portals = state::with_repo(|r| r.has_placed_portals()).unwrap_or(false);
    let interior_world = world::world_name();

    // One lock for the whole list: previous positions + cooldown flags.
    let tracked = state::with_transfer(|t| {
        t.cooldowns.purge(now);
        let out: Vec<(Option<[f64; 3]>, bool)> = players
            .iter()
            .map(|snap| {
                let on_cooldown = t.cooldowns.on_cooldown(&snap.id, now);
                let prev = match t.prev.get_mut(&snap.id) {
                    Some((w, p)) => {
                        let same = *w == snap.world_name;
                        let old = *p;
                        *p = snap.pos;
                        if same {
                            Some(old)
                        } else {
                            w.clone_from(&snap.world_name);
                            None
                        }
                    }
                    None => {
                        t.prev.insert(snap.id, (snap.world_name.clone(), snap.pos));
                        None
                    }
                };
                (prev, on_cooldown)
            })
            .collect();
        if t.prev.len() > players.len() {
            let live: std::collections::HashSet<PlayerId> = players.iter().map(|p| p.id).collect();
            t.prev.retain(|id, _| live.contains(id));
        }
        out
    })
    .unwrap_or_default();

    // A player whose session is still being restored (rejoined in the main world at the interior
    // coordinates, or an entry teleport is in flight) is not inside a jar and must not be moved
    // by a jar portal that happens to stand at those coordinates.
    let restoring: Vec<PlayerId> = if has_portals {
        state::with_sessions(|s| {
            if s.is_empty() {
                return Vec::new();
            }
            players
                .iter()
                .filter(|p| p.world_name != interior_world && s.is_restoring(p.id, now))
                .map(|p| p.id)
                .collect()
        })
        .unwrap_or_default()
    } else {
        Vec::new()
    };

    // Plan 11: a spectator (following a carrier, or flying through a jar) never walks through a
    // portal; its own restore decides where it goes.
    let spectating = crate::spectator::recovery_ids();

    for (snap, (prev, on_cooldown)) in players.iter().zip(tracked) {
        if on_cooldown || !snap.pos.iter().all(|c| c.is_finite()) || spectating.contains(&snap.id) {
            continue;
        }
        if snap.world_name == interior_world {
            interior_candidate(server, snap, prev, now, &mut stats).await;
        } else if has_portals && !restoring.contains(&snap.id) {
            exterior_candidate(server, snap, prev, now, &mut stats).await;
        }
    }
    stats
}

// ---------------------------------------------------------------------------------------------
// Candidates
// ---------------------------------------------------------------------------------------------

async fn interior_candidate(
    server: &Server,
    snap: &PlayerSnapshot,
    prev: Option<[f64; 3]>,
    now: u64,
    stats: &mut PhaseStats,
) {
    let Some(jar_id) = state::with_sessions(|s| s.get(snap.id).map(|x| x.jar)).flatten() else {
        return;
    };
    let layout = world::active_layout();
    let Some(info) = state::with_repo(|r| {
        let rec = r.by_id(jar_id)?;
        // Interior frame: the portal wall as built inside.
        let door = rec.interior_door_face()?;
        let cell = CellLayout::cell(rec.cell(), layout.stride, layout.gap, layout.base_y);
        Some(InteriorInfo {
            id: rec.id(),
            door: InteriorDoor {
                door,
                cell_min: [cell.min_x, cell.min_y, cell.min_z],
                door_cell: [rec.interior_door_x(), rec.interior_door_y(), rec.interior_door_z()],
                scale: rec.scale(),
            },
        })
    })
    .flatten() else {
        return;
    };
    if !within_interior_window(&info.door, snap.pos, PLAYER_WIDTH, PLAYER_HEIGHT) {
        return;
    }
    stats.candidates = stats.candidates.saturating_add(1);
    let Some(velocity) = decide(server, snap, prev, info.door.door, Direction::Outward, stats) else {
        return;
    };
    transfer_outside(server, snap, info.id, velocity, now, stats).await;
}

async fn exterior_candidate(
    server: &Server,
    snap: &PlayerSnapshot,
    prev: Option<[f64; 3]>,
    now: u64,
    stats: &mut PhaseStats,
) {
    let (Some(bx), Some(bz)) = (floor_i32(snap.pos[0]), floor_i32(snap.pos[2])) else {
        return;
    };
    let ids = state::with_repo(|r| r.portal_jars_in_chunk(&snap.world_name, bx >> 4, bz >> 4))
        .unwrap_or_default();
    for id in ids {
        let Some(info) = state::with_repo(|r| {
            let rec = r.by_id(id)?;
            if !rec.placed() {
                return None;
            }
            // Outside frame: the turned portal.
            let (door, door_block, scan_box) = crate::transfer::items::exterior_door_of(rec)?;
            Some(ExteriorInfo {
                id,
                door,
                door_block,
                scan_box,
            })
        })
        .flatten() else {
            continue;
        };
        if !box_contains(info.scan_box, snap.pos)
            || !within_exterior_window(info.door, info.door_block, snap.pos, PLAYER_WIDTH, PLAYER_HEIGHT)
        {
            continue;
        }
        stats.candidates = stats.candidates.saturating_add(1);
        let Some(velocity) = decide(server, snap, prev, info.door, Direction::Inward, stats) else {
            continue;
        };
        transfer_inside(server, snap, info.id, velocity, now, stats).await;
        return; // first match wins (spec03 §B.3 step 3)
    }
}

#[derive(Copy, Clone, PartialEq, Eq)]
enum Direction {
    /// Moving toward the exterior door face (progress `< -0.002`).
    Inward,
    /// Moving toward the interior wall (progress `> 0.002`).
    Outward,
}

/// The direction test of `approachesExteriorDoor` / `approachesInteriorDoor` after the window
/// passed: position delta first (no host call); the velocity is fetched **only** when the delta
/// did not decide (or the previous position is unknown). Returns the velocity to preserve
/// (fetched lazily) when the player is moving through the door.
fn decide(
    server: &Server,
    snap: &PlayerSnapshot,
    prev: Option<[f64; 3]>,
    door: Face,
    direction: Direction,
    stats: &mut PhaseStats,
) -> Option<Option<[f64; 3]>> {
    let moving = |progress: f64, velocity: f64| match direction {
        Direction::Inward => progress < -APPROACH_EPSILON || velocity < -APPROACH_EPSILON,
        Direction::Outward => progress > APPROACH_EPSILON || velocity > APPROACH_EPSILON,
    };
    if let Some(from) = prev {
        let progress = outward_progress(from, snap.pos, door);
        let decided = match direction {
            Direction::Inward => progress < -APPROACH_EPSILON,
            Direction::Outward => progress > APPROACH_EPSILON,
        };
        if decided {
            return Some(None);
        }
    }
    // The position delta did not decide: one host call for the velocity.
    let velocity = read_velocity(server, snap.id, stats)?;
    let from = prev.unwrap_or_else(|| synthetic_previous(snap.pos, velocity));
    moving(outward_progress(from, snap.pos, door), outward_velocity(velocity, door)).then_some(Some(velocity))
}

fn read_velocity(server: &Server, id: PlayerId, stats: &mut PhaseStats) -> Option<[f64; 3]> {
    // get_player_by_uuid; then as_entity + get_velocity.
    stats.host_calls = stats.host_calls.saturating_add(1);
    let player = server.get_player_by_uuid(state::uuid_from_player_id(id))?;
    stats.host_calls = stats.host_calls.saturating_add(2);
    let v = player.as_entity().get_velocity();
    (v.0.is_finite() && v.1.is_finite() && v.2.is_finite()).then_some([v.0, v.1, v.2])
}

// ---------------------------------------------------------------------------------------------
// Transfers
// ---------------------------------------------------------------------------------------------

/// `transferInside(entity, jar)` for a player (spec03 §B.7).
async fn transfer_inside(
    server: &Server,
    snap: &PlayerSnapshot,
    jar_id: JarId,
    velocity: Option<[f64; 3]>,
    now: u64,
    stats: &mut PhaseStats,
) {
    // `ensureBuilt` (spec03 §B.7 step 1): not while the cell is being combined / detached.
    if !world::ready() || hooks::is_reserved(jar_id) {
        return;
    }
    let layout = world::active_layout();
    let Some((door, rec)) = state::with_repo(|r| {
        let rec = r.by_id(jar_id)?;
        let door = rec.interior_door_face()?;
        Some((door, rec.clone()))
    })
    .flatten() else {
        return;
    };
    let cell = CellLayout::cell(rec.cell(), layout.stride, layout.gap, layout.base_y);
    let d = InteriorDoor {
        door,
        cell_min: [cell.min_x, cell.min_y, cell.min_z],
        door_cell: [rec.interior_door_x(), rec.interior_door_y(), rec.interior_door_z()],
        scale: rec.scale(),
    };
    let Some(dest) = inside_destination(&d, Some(PLAYER_WIDTH), true) else {
        return;
    };
    stats.host_calls = stats.host_calls.saturating_add(1);
    let Some(player) = server.get_player_by_uuid(state::uuid_from_player_id(snap.id)) else {
        return;
    };
    // Plan 17: a built-over arrival spot moves to the nearest free one; a jar without any is not
    // entered (the message once per cooldown).
    stats.host_calls = stats.host_calls.saturating_add(1);
    let Some(dest) = interior::service::entry_point(server, &player, &rec, dest, false) else {
        state::with_transfer(|t| t.cooldowns.mark(snap.id, now));
        return;
    };
    // Plan 19 §2.6: velocity and yaw are turned into the interior frame (R⁻¹).
    let inv = rec.rotation().inverse();
    let velocity = velocity.or_else(|| read_velocity_of(&player, stats)).map(|v| inv.apply_vec3(v));
    let yaw = inv.apply_yaw(snap.yaw);

    // Session first, with a pending window (the teleport is detached): like `enter`.
    state::with_sessions(|s| {
        s.insert(
            snap.id,
            Session {
                jar: jar_id,
                pos: dest,
                yaw,
                pitch: snap.pitch,
                pending_until: Some(now.saturating_add(ENTRY_PENDING_TICKS)),
            },
        );
    });
    // Plan 10 B2: the outside view is read before the player leaves the outside chunks.
    crate::hooks::preview::entering(server, &rec);
    let interior_world = world::world_name();
    // `policy::teleport`: get_world_by_name + get_id + teleport.
    stats.host_calls = stats.host_calls.saturating_add(TELEPORT_CALLS);
    if !policy::teleport_exact(server, &player, &interior_world, dest, yaw, snap.pitch).await {
        state::with_sessions(|s| {
            s.remove(snap.id);
        });
        return;
    }
    finish_transfer(snap.id, velocity, now, stats);
    crate::lore::request_refresh(jar_id);
    tick::run_later(2, crate::tick::Job::AfterTransition { player: snap.id, jars: vec![jar_id] });
    debug!("walk-through: {} entered jar {jar_id} at {dest:?}", snap.name);
}

/// `transferOutside(entity, jar)` for a player (spec03 §B.8).
async fn transfer_outside(
    server: &Server,
    snap: &PlayerSnapshot,
    jar_id: JarId,
    velocity: Option<[f64; 3]>,
    now: u64,
    stats: &mut PhaseStats,
) {
    let Some(rec) = state::with_repo(|r| r.by_id(jar_id).cloned()).flatten() else {
        return;
    };
    stats.host_calls = stats.host_calls.saturating_add(1);
    let Some(player) = server.get_player_by_uuid(state::uuid_from_player_id(snap.id)) else {
        return;
    };
    // Plan 19 §2.6: velocity and yaw are turned into the outside frame (R).
    let velocity = velocity.or_else(|| read_velocity_of(&player, stats)).map(|v| rec.rotation().apply_vec3(v));

    let (world_name, dest, yaw, pitch) = if rec.placed() {
        let (Some(door), Some(door_block)) = (rec.outside_door_face(), rec.outside_door_block()) else {
            return;
        };
        let Some(dest) = outside_destination(door, door_block, PLAYER_WIDTH, true) else {
            return;
        };
        stats.host_calls = stats.host_calls.saturating_add(1);
        if crate::worlds::by_key(server, rec.world()).is_none() {
            warn!("walk-through exit of jar {jar_id}: the jar's outside world is not loaded");
            return;
        }
        // Plan 17: the nearest free spot in front of the door; none: the door is clogged.
        stats.host_calls = stats.host_calls.saturating_add(4);
        let Some(dest) = interior::service::exit_point(server, &rec, dest) else {
            state::with_transfer(|t| t.cooldowns.mark(snap.id, now));
            return;
        };
        (rec.world().to_owned(), dest, rec.rotation().apply_yaw(snap.yaw), snap.pitch)
    } else {
        // A carried jar has no door to walk out of. Java threw the player out next to the carrier
        // (spec03 §B.8); the owner decided that an occupant stays locked inside and watches the
        // outside instead: the same follow mode as a right-click on the exit wall. Without an
        // online carrier nothing happens. The cooldown keeps a player who keeps pushing against
        // the wall from asking again every tick.
        state::with_transfer(|t| t.cooldowns.mark(snap.id, now));
        stats.host_calls = stats.host_calls.saturating_add(TELEPORT_CALLS);
        match crate::hooks::spectator::try_start(server, &player, &rec).await {
            crate::spectator::SpectatorStart::Started => {
                debug!("walk-through: {} watches the carrier of jar {jar_id}", snap.name);
            }
            // Silent: a player leaning on the wall (or flying through it in spectator mode) must
            // not be told so every cooldown.
            crate::spectator::SpectatorStart::Unavailable | crate::spectator::SpectatorStart::NoCarrier => {}
        }
        return;
    };
    if world_name.is_empty() {
        return;
    }
    stats.host_calls = stats.host_calls.saturating_add(TELEPORT_CALLS);
    if !policy::teleport_exact(server, &player, &world_name, dest, yaw, pitch).await {
        return;
    }
    finish_transfer(snap.id, velocity, now, stats);
    // Session bookkeeping like `exit` (the detached teleport has not run yet).
    interior::forget(&player);
    interior::service::maybe_finalize_if_empty(server, jar_id, rec.cell());
    tick::run_later(2, crate::tick::Job::AfterTransition { player: snap.id, jars: vec![jar_id] });
    debug!("walk-through: {} left jar {jar_id} to {world_name} {dest:?}", snap.name);
}

fn read_velocity_of(player: &pumpkin_plugin_api::Player, stats: &mut PhaseStats) -> Option<[f64; 3]> {
    // as_entity + get_velocity.
    stats.host_calls = stats.host_calls.saturating_add(2);
    let v = player.as_entity().get_velocity();
    (v.0.is_finite() && v.1.is_finite() && v.2.is_finite()).then_some([v.0, v.1, v.2])
}

/// `markTransferred` + deferred velocity re-application (spec03 §B.7 steps 5-6).
fn finish_transfer(id: PlayerId, velocity: Option<[f64; 3]>, now: u64, stats: &mut PhaseStats) {
    stats.transfers = stats.transfers.saturating_add(1);
    state::with_transfer(|t| {
        t.cooldowns.mark(id, now);
        if let Some(v) = velocity {
            t.pending_velocity
                .insert(id, (now.saturating_add(VELOCITY_REAPPLY_DELAY_TICKS), v));
        }
    });
}

/// Re-applies the velocity preserved by a transfer once the detached teleport has completed.
fn apply_pending_velocity(server: &Server, now: u64, stats: &mut PhaseStats) {
    let due: Vec<(PlayerId, [f64; 3])> = state::with_transfer(|t| {
        if t.pending_velocity.is_empty() {
            return Vec::new();
        }
        let ids: Vec<PlayerId> = t
            .pending_velocity
            .iter()
            .filter(|(_, (when, _))| *when <= now)
            .map(|(id, _)| *id)
            .collect();
        ids.into_iter()
            .filter_map(|id| t.pending_velocity.remove(&id).map(|(_, v)| (id, v)))
            .collect()
    })
    .unwrap_or_default();
    for (id, v) in due {
        stats.host_calls = stats.host_calls.saturating_add(1);
        if let Some(player) = server.get_player_by_uuid(state::uuid_from_player_id(id)) {
            stats.host_calls = stats.host_calls.saturating_add(2);
            player.as_entity().set_velocity((v[0], v[1], v[2]));
        }
    }
}

/// Forgets walk-through bookkeeping of a quitting player.
pub fn forget_player(id: PlayerId) {
    state::with_transfer(|t| {
        t.prev.remove(&id);
        t.cooldowns.forget(&id);
        t.pending_velocity.remove(&id);
    });
}

fn floor_i32(v: f64) -> Option<i32> {
    if !v.is_finite() {
        return None;
    }
    let f = v.floor();
    if f < f64::from(i32::MIN) || f > f64::from(i32::MAX) {
        return None;
    }
    #[allow(clippy::cast_possible_truncation)]
    Some(f as i32)
}
