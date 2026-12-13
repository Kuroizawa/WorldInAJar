//! Interior session management, enter/exit transfers, environment sync, rejoin restore, and
//! jar destruction (Plan 03 C2–C9).

use std::collections::HashMap;

use pumpkin_plugin_api::events::{EventHandler, EventPriority, PlayerJoinEvent, PlayerLeaveEvent};
use pumpkin_plugin_api::world::BlockPos;
use pumpkin_plugin_api::{Context, Player, Server};
use tracing::{debug, warn};
use wiaj_core::doorway::{Aabb, DoorwayCollision};
use wiaj_core::ids::{JarId, PlayerId};
use wiaj_core::interior_geo::{CellGeo, DoorInfo};
use wiaj_core::layout;
use wiaj_core::record::JarRecord;
use wiaj_core::sessions::{Fallback, OutsideVerdict, Session, Sessions};

use crate::interior::{content, policy, scanner, world};
use crate::state;
use crate::text::{self, msg};
use crate::tick::{self, Budget, Job};

/// Pending window (in ticks) during which an entry/restore teleport is still considered in flight.
const ENTRY_PENDING_TICKS: u64 = 100;
/// Polling cadence (in ticks) for session synchronization.
const SESSION_SYNC_INTERVAL_TICKS: u64 = 5;
/// Minimum interval (in ticks) between per-player environment (time/weather) re-applications.
const ENV_REAPPLY_INTERVAL_TICKS: u64 = 100;
/// Delay (in ticks) after `PlayerJoinEvent` before restoring a persisted interior session.
const REJOIN_RESTORE_DELAY_TICKS: u64 = 10;
/// Retry interval (in ticks) if the interior world is not ready yet during rejoin restore.
const REJOIN_RETRY_DELAY_TICKS: u64 = 20;
/// Maximum number of rejoin restore retries before giving up.
const REJOIN_MAX_ATTEMPTS: u8 = 10;

/// Result of attempting a normal player exit via `/jar exit` or portal walk-out (spec02 §3.9.4).
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum ExitResult {
    Exited,
    NotInside,
    Clogged,
    /// The jar (or the cell the player stands in) is being combined / detached (Plan 06 F).
    NotReady,
}

/// Enters `jar` through its portal (spec02 §3.9.1, Plan 03 C2).
///
/// Silently returns `false` if `jar` has no portal, the interior world is not ready, the
/// repository is poisoned, or the teleport cannot be initiated.
#[allow(dead_code)]
pub async fn enter(server: &Server, player: &Player, jar: &JarRecord) -> bool {
    if !jar.has_portal() {
        return false;
    }
    enter_inner(server, player, jar, false).await
}

/// The jar's last anchor in the real world: the spot in front of its door, or (a jar without a
/// door) on top of its last placement. Where a player goes when the jar cannot take them back.
fn fallback_of(jar: &JarRecord) -> Fallback {
    let pos = match CellGeo::exit_location(jar) {
        Some(exit) => [exit[0], exit[1], exit[2]],
        None => [f64::from(jar.x()) + 0.5, f64::from(jar.y()) + 1.0, f64::from(jar.z()) + 0.5],
    };
    Fallback { world: jar.world().to_owned(), pos }
}

/// Records [`fallback_of`] for `player` (who must have a session for `jar`).
fn note_fallback(sessions: &mut Sessions, player: PlayerId, jar: &JarRecord) {
    sessions.set_fallback(player, fallback_of(jar));
}

/// Admin entry into `jar`, working without a portal and regardless of clogging (spec02 §3.9.2,
/// Plan 03 C2).
pub async fn force_enter(server: &Server, player: &Player, jar: &JarRecord) -> bool {
    enter_inner(server, player, jar, true).await
}

/// Plan 17: the arrival point of an entry. A blocked entry point moves to the nearest free spot
/// of the room; with no free spot at all an ordinary entry is refused with
/// [`msg::NO_ROOM_INSIDE`] (`None`), an admin entry (`forced`) lands on the entry point as before
/// (the admin may have come to clear the jar).
pub fn entry_point(server: &Server, player: &Player, jar: &JarRecord, intended: [f64; 3], forced: bool) -> Option<[f64; 3]> {
    use super::arrival::Place;
    match super::arrival::in_jar(server, jar, intended, &wiaj_core::arrival::Body::PLAYER) {
        Place::Keep => Some(intended),
        Place::Move(p) => {
            debug!("entry into jar {}: {intended:?} is blocked; arriving at {p:?}", jar.id());
            Some(p)
        }
        Place::Nowhere { exhausted } => {
            warn!(
                "entry into jar {}: no free place to stand{}",
                jar.id(),
                if exhausted { " within the search budget" } else { "" }
            );
            if forced {
                Some(intended)
            } else {
                text::send_player(player, msg::NO_ROOM_INSIDE);
                None
            }
        }
    }
}

async fn enter_inner(server: &Server, player: &Player, jar: &JarRecord, forced: bool) -> bool {
    if !world::ready() || crate::hooks::is_reserved(jar.id()) {
        return false;
    }
    let poisoned = state::with_repo(|r| r.is_poisoned()).unwrap_or(true);
    if poisoned {
        return false;
    }

    let active_layout = world::active_layout();
    let geo = CellGeo::from_record_with_layout(
        jar,
        active_layout.stride,
        active_layout.gap,
        active_layout.base_y,
    );
    // Plan 19 §2.6: the target comes from the interior door; the player's yaw is turned into
    // the interior frame (R⁻¹), so they keep looking the same way relative to the jar.
    let dest = geo.entry_location(
        DoorInfo::interior(jar),
        jar.rotation().inverse().apply_yaw(player.get_yaw()),
        player.get_pitch(),
    );

    let player_id = state::player_id_from_uuid(player.get_id());
    let now = state::current_tick();
    let Some(target_pos) = entry_point(server, player, jar, [dest[0], dest[1], dest[2]], forced) else {
        return false;
    };
    let target_yaw = dest[3] as f32;
    let target_pitch = dest[4] as f32;

    // Insert session BEFORE teleport with a 100-tick pending window (C2).
    // `apply_environment` runs once arrival is confirmed in `sync_sessions_tick`.
    state::with_sessions(|sessions| {
        sessions.insert(
            player_id,
            Session {
                jar: jar.id(),
                pos: target_pos,
                yaw: target_yaw,
                pitch: target_pitch,
                pending_until: Some(now.saturating_add(ENTRY_PENDING_TICKS)),
            },
        );
        note_fallback(sessions, player_id, jar);
    });

    // Plan 10 B2: the outside view is read before the player leaves the outside chunks.
    crate::hooks::preview::entering(server, jar);

    let interior_world = world::world_name();
    if !policy::teleport_exact(
        server,
        player,
        &interior_world,
        target_pos,
        target_yaw,
        target_pitch,
    ).await {
        state::with_sessions(|sessions| {
            sessions.remove(player_id);
        });
        return false;
    }

    crate::lore::request_refresh(jar.id());
    true
}

/// Attempts a normal exit from the jar `player` is currently inside (spec02 §3.9.4, Plan 03 C3).
pub async fn exit(server: &Server, player: &Player) -> ExitResult {
    if player_busy(player) {
        return ExitResult::NotReady;
    }
    let Some(jar) = sync_player_now(server, player) else {
        return ExitResult::NotInside;
    };
    if is_clogged(server, &jar) {
        return ExitResult::Clogged;
    }
    let Some(dest) = CellGeo::exit_location(&jar) else {
        return ExitResult::Clogged;
    };
    // Plan 17: the spot in front of the door may be built over (a block at head height, a slab,
    // lava): the nearest free spot within a few blocks, else the door counts as clogged.
    let Some(dest) = exit_point(server, &jar, [dest[0], dest[1], dest[2]]) else {
        return ExitResult::Clogged;
    };

    if !policy::teleport_exact(
        server,
        player,
        jar.world(),
        dest,
        0.0,
        0.0,
    ).await {
        // Leave session in place on teleport failure, matching spec02 §3.9.4 step 4.
        return ExitResult::NotInside;
    }

    forget(player);
    maybe_finalize_if_empty(server, jar.id(), jar.cell());
    ExitResult::Exited
}

/// Plan 17: where a player leaving `jar` through its door arrives: `intended` (the spot in front of
/// the door) when it is free, else the nearest free spot around it, `None` when there is none.
pub fn exit_point(server: &Server, jar: &JarRecord, intended: [f64; 3]) -> Option<[f64; 3]> {
    use super::arrival::Place;
    let player = wiaj_core::arrival::Body::PLAYER;
    let mut place = super::arrival::outside_of_jar(server, jar, intended, &player);
    if matches!(place, Place::Nowhere { .. }) {
        // A jar standing high in the air has no floor in reach: leaving it means a fall, as it
        // always did; only a spot the body does not fit is refused.
        let falling = wiaj_core::arrival::Body {
            needs_support: false,
            ..player
        };
        place = super::arrival::outside_of_jar(server, jar, intended, &falling);
    }
    match place {
        Place::Keep => Some(intended),
        Place::Move(p) => {
            debug!("exit from jar {}: {intended:?} is blocked; arriving at {p:?}", jar.id());
            Some(p)
        }
        Place::Nowhere { .. } => {
            debug!("exit from jar {}: no free place in front of the door", jar.id());
            None
        }
    }
}

/// Whether `player` is inside a jar that is being combined / detached right now: their session
/// jar is reserved, or they stand in an abandoned cell whose occupants are being relocated
/// (Plan 06 C2, F). Exiting is refused meanwhile (`ExitResult::NotReady`).
#[must_use]
pub fn player_busy(player: &Player) -> bool {
    let player_id = state::player_id_from_uuid(player.get_id());
    if session_jar(player_id).is_some_and(crate::hooks::is_reserved) {
        return true;
    }
    let pos = player.get_position();
    crate::combine::is_relocating_position([pos.0, pos.1, pos.2])
}

/// Returns whether `jar`'s outside portal doorway is clogged or unavailable (spec02 §3.9.4,
/// Plan 03 C3).
///
/// # Deviation from Java (Workflow R3)
///
/// Pumpkin cannot force-load chunks synchronously. If the outside chunk containing the door block
/// or the adjacent outside block is currently unloaded (`is_chunk_loaded` is false), this method
/// still requires `jar.placed()`, a portal face, and a loaded outside world, but treats the
/// doorway as **not** clogged by collision rather than reading phantom air or trapping the player
/// inside.
#[must_use]
pub fn is_clogged(server: &Server, jar: &JarRecord) -> bool {
    if !jar.placed() {
        return true;
    }
    // Plan 19: the doorway is tested outside, in front of the turned portal.
    let (Some(door), Some([door_bx, door_by, door_bz])) =
        (jar.outside_door_face(), jar.outside_door_block())
    else {
        return true;
    };
    let Some(outside_world) = crate::worlds::by_key(server, jar.world()) else {
        return true;
    };

    // R3: never read from an unloaded chunk.
    if !outside_world.is_chunk_loaded(door_bx >> 4, door_bz >> 4) {
        return false;
    }

    let door_state = outside_world.get_block_state(BlockPos {
        x: door_bx,
        y: door_by,
        z: door_bz,
    });
    let door_block_name = door_state
        .block_name
        .strip_prefix("minecraft:")
        .unwrap_or(&door_state.block_name);
    if door_block_name != "glass" {
        return true;
    }

    let front_bx = door_bx.wrapping_add(door.mod_x());
    let front_by = door_by;
    let front_bz = door_bz.wrapping_add(door.mod_z());

    if !outside_world.is_chunk_loaded(front_bx >> 4, front_bz >> 4) {
        return false;
    }

    let front_state = outside_world.get_block_state(BlockPos {
        x: front_bx,
        y: front_by,
        z: front_bz,
    });
    let boxes: Vec<Aabb> = front_state
        .collision_shapes
        .into_iter()
        .map(|bb| Aabb::new(bb.min.0, bb.min.1, bb.min.2, bb.max.0, bb.max.1, bb.max.2))
        .collect();

    DoorwayCollision::blocks_portal(&boxes, door).unwrap_or(true)
}

/// Resolves and synchronizes a single online player's session immediately from their current
/// world and position (O(1) via `index_at` -> `repo.by_cell` -> `CellGeo::contains`).
pub fn sync_player_now(server: &Server, player: &Player) -> Option<JarRecord> {
    let interior_world = world::world_name();
    let player_world = crate::worlds::key_of(&player.get_world());
    let player_id = state::player_id_from_uuid(player.get_id());
    let now = state::current_tick();

    if player_world != interior_world {
        // Plan 17: a trip to a teleport allowed world suspends the session, it does not end it.
        if super::trip::suspended_jar(player_id, &player_world).is_some() {
            return None;
        }
        // A restoring player (offline-marked or inside a pending window) keeps the session.
        let removed_jar = state::with_sessions(|sessions| match sessions.outside_verdict(player_id, now) {
            OutsideVerdict::Drop { .. } => sessions.remove(player_id).map(|s| s.jar),
            OutsideVerdict::Keep | OutsideVerdict::NoSession => None,
        })
        .flatten();
        if let Some(old_jar) = removed_jar {
            clear_env_throttle(player_id);
            reset_environment(player);
            crate::lore::request_refresh(old_jar);
            if let Some(cell) = cell_of_jar(old_jar) {
                maybe_finalize_if_empty(server, old_jar, cell);
            }
        }
        return None;
    }

    let pos_tuple = player.get_position();
    let pos = [pos_tuple.0, pos_tuple.1, pos_tuple.2];
    let yaw = player.get_yaw();
    let pitch = player.get_pitch();

    let matched = resolve_jar_at_position(pos);
    match matched {
        Some(jar) => {
            let prev_jar = state::with_sessions(|sessions| {
                let prev = sessions.get(player_id).map(|s| s.jar);
                sessions.insert(
                    player_id,
                    Session {
                        jar: jar.id(),
                        pos,
                        yaw,
                        pitch,
                        pending_until: None,
                    },
                );
                note_fallback(sessions, player_id, &jar);
                sessions.mark_online(player_id);
                prev
            })
            .flatten();
            policy::mark_arrived(player_id);
            scanner::mark_occupied(jar.id(), jar.cell());
            if prev_jar != Some(jar.id()) {
                crate::lore::request_refresh_many(&[prev_jar, Some(jar.id())]);
            }
            if let Some(old_jar) = prev_jar
                && old_jar != jar.id()
                && let Some(old_cell) = cell_of_jar(old_jar)
            {
                maybe_finalize_if_empty(server, old_jar, old_cell);
            }
            maybe_apply_environment(server, player, player_id, &jar, now);
            Some(jar)
        }
        None => {
            // Plan 06 C2: an occupant of a cell that is being relocated keeps their session.
            if crate::combine::is_relocating_position(pos) {
                return None;
            }
            let removed_jar = state::with_sessions(|sessions| {
                sessions.remove(player_id).map(|s| s.jar)
            })
            .flatten();
            if let Some(old_jar) = removed_jar {
                clear_env_throttle(player_id);
                reset_environment(player);
                crate::lore::request_refresh(old_jar);
                if let Some(cell) = cell_of_jar(old_jar) {
                    maybe_finalize_if_empty(server, old_jar, cell);
                }
            }
            None
        }
    }
}

/// Tick phase (every 5 ticks, budgeted): polls online players via the shared per-tick
/// `TickState.players` cache and reconciles sessions, scanner occupancy, and per-player
/// environment (Plan 03 C4–C5, Plan 04 D1/D5).
pub async fn sync_sessions_tick(server: &Server, budget: &mut Budget) {
    let now = state::current_tick();
    if !now.is_multiple_of(SESSION_SYNC_INTERVAL_TICKS) {
        return;
    }

    let players = tick::cached_players(server);
    if players.is_empty() {
        let had_occupied =
            state::with_scanner(|s| !s.occupied_jars.is_empty()).unwrap_or(false);
        if had_occupied {
            scanner::reconcile_occupied(server, &HashMap::new());
        }
        return;
    }

    let interior_world = world::world_name();
    let mut env_refresh: Vec<(PlayerId, JarRecord)> = Vec::new();
    let mut env_reset: Vec<PlayerId> = Vec::new();
    let mut lore_dirty: Vec<Option<JarId>> = Vec::new();
    let mut currently_occupied: HashMap<JarId, i32> = HashMap::new();
    let mut completed_all_players = true;
    // Plan 07 D1 fallback / E: corrective actions collected under the loop, run after it.
    let mut inside_ids: Vec<PlayerId> = Vec::new();
    let mut stray_ids: Vec<PlayerId> = Vec::new();
    let mut foreign_arrivals: Vec<(PlayerId, JarId)> = Vec::new();
    let mut illegal_exits: Vec<(PlayerId, Session)> = Vec::new();
    let mut left_ids: Vec<PlayerId> = Vec::new();
    let mut void_rescues: Vec<(PlayerId, Placement)> = Vec::new();
    // Plan 11: players in plugin-driven spectator mode are legitimately in a foreign world or
    // outside every jar; the isolation follow-ups leave them alone (empty list most of the time).
    let spectating = crate::spectator::recovery_ids();

    for snap in &players {
        if !budget.time_left() {
            completed_all_players = false;
            break;
        }

        if snap.world_name == interior_world {
            match resolve_jar_at_position(snap.pos) {
                Some(jar) => {
                    let jar_id = jar.id();
                    let cell = jar.cell();
                    let prev_jar = state::with_sessions(|sessions| {
                        let prev = sessions.get(snap.id).map(|s| s.jar);
                        sessions.insert(
                            snap.id,
                            Session {
                                jar: jar_id,
                                pos: snap.pos,
                                yaw: snap.yaw,
                                pitch: snap.pitch,
                                pending_until: None,
                            },
                        );
                        note_fallback(sessions, snap.id, &jar);
                        sessions.mark_online(snap.id);
                        prev
                    })
                    .flatten();
                    if prev_jar != Some(jar_id) {
                        lore_dirty.push(prev_jar);
                        lore_dirty.push(Some(jar_id));
                    }
                    // Plan 07 D1 fallback: a player appears in a jar without a session and
                    // without a permitted teleport -> the guard did not see the move.
                    if prev_jar.is_none() && !policy::is_permitted(snap.id) && !spectating.contains(&snap.id) {
                        foreign_arrivals.push((snap.id, jar_id));
                    }
                    inside_ids.push(snap.id);
                    policy::mark_arrived(snap.id);
                    currently_occupied.insert(jar_id, cell);
                    if env_refresh_due(snap.id, now) {
                        env_refresh.push((snap.id, jar.clone()));
                    }
                }
                None => {
                    // Plan 06 C2: a player standing in an abandoned cell that is being relocated
                    // keeps their session until the relocation teleport lands.
                    if crate::combine::is_relocating_position(snap.pos) || spectating.contains(&snap.id) {
                        continue;
                    }
                    // An occupant below the floor of their own jar fell through blocks their
                    // client did not have: they are put back instead of losing their session.
                    if let Some(target) = void_rescue_target(snap.id, snap.pos, now) {
                        void_rescues.push((snap.id, target));
                        continue;
                    }
                    // Player is in the interior world outside every jar cell: keep no session.
                    stray_ids.push(snap.id);
                    let removed = state::with_sessions(|sessions| {
                        sessions.remove(snap.id).map(|s| s.jar)
                    })
                    .flatten();
                    if let Some(old_jar) = removed {
                        clear_env_throttle(snap.id);
                        env_reset.push(snap.id);
                        lore_dirty.push(Some(old_jar));
                    }
                }
            }
        } else {
            // Plan 17: on a trip to a teleport allowed world the player is still an occupant: the
            // session, its environment and the occupied mark of the jar stay as they are.
            if let Some(jar_id) = super::trip::suspended_jar(snap.id, &snap.world_name) {
                if let Some(cell) = cell_of_jar(jar_id) {
                    currently_occupied.insert(jar_id, cell);
                }
                continue;
            }
            left_ids.push(snap.id);
            // Player is online outside the interior world: keep only if within pending window.
            // `outside_verdict` keeps the session of a restoring player: one whose join has not
            // been handled yet (Pumpkin adds a joining player to the world before it fires the
            // join event) or whose entry/restore teleport is in flight.
            let removed = state::with_sessions(|sessions| match sessions.outside_verdict(snap.id, now) {
                OutsideVerdict::NoSession | OutsideVerdict::Keep => None,
                OutsideVerdict::Drop { confirmed } => {
                    let session = sessions.remove(snap.id)?;
                    let jar = session.jar;
                    // Plan 07 D1 fallback: a confirmed occupant is outside without a permitted
                    // exit -> remember the session so the move can be undone after the loop.
                    if confirmed && !spectating.contains(&snap.id) {
                        illegal_exits.push((snap.id, session));
                    }
                    Some(jar)
                }
            })
            .flatten();
            if let Some(old_jar) = removed {
                clear_env_throttle(snap.id);
                env_reset.push(snap.id);
                lore_dirty.push(Some(old_jar));
            }
        }
    }

    if !lore_dirty.is_empty() {
        crate::lore::request_refresh_many(&lore_dirty);
    }

    for (id, (pos, yaw, pitch)) in void_rescues {
        let Some(player) = server.get_player_by_uuid(state::uuid_from_player_id(id)) else {
            continue;
        };
        warn!("player {id} fell out of their jar at the bottom; putting them back at {pos:?}");
        if policy::teleport(server, &player, &interior_world, pos, yaw, pitch).await {
            crate::interior::materialize::note_forced_arrival(id, pos);
            player.set_velocity((0.0, 0.0, 0.0));
        }
    }

    apply_isolation_followups(
        server,
        now,
        &inside_ids,
        &stray_ids,
        &left_ids,
        foreign_arrivals,
        illegal_exits,
    ).await;

    if completed_all_players {
        scanner::reconcile_occupied(server, &currently_occupied);
    } else {
        for (&jar_id, &cell) in &currently_occupied {
            scanner::mark_occupied(jar_id, cell);
        }
    }

    for (player_id, jar) in env_refresh {
        if let Some(player) = server.get_player_by_uuid(state::uuid_from_player_id(player_id)) {
            apply_environment(server, &player, &jar);
            record_env_applied(player_id, now);
        }
    }

    for player_id in env_reset {
        if let Some(player) = server.get_player_by_uuid(state::uuid_from_player_id(player_id)) {
            reset_environment(&player);
        }
    }
}

/// Plan 07 D1 fallback and E, run after the session loop: corrective teleports for moves the
/// guard did not see, and the return of players stranded in the interior world outside every
/// jar. Does nothing (no host call) when no player needs attention.
async fn apply_isolation_followups(
    server: &Server,
    now: u64,
    inside_ids: &[PlayerId],
    stray_ids: &[PlayerId],
    left_ids: &[PlayerId],
    foreign_arrivals: Vec<(PlayerId, JarId)>,
    illegal_exits: Vec<(PlayerId, Session)>,
) {
    use crate::state::OutsideState;

    if inside_ids.is_empty()
        && stray_ids.is_empty()
        && left_ids.is_empty()
        && foreign_arrivals.is_empty()
        && illegal_exits.is_empty()
    {
        return;
    }
    // Illegal exits are judged before `seen_inside` forgets the players that left.
    let mut to_correct: Vec<(PlayerId, Session)> = Vec::new();
    state::with_isolation(|i| {
        for (id, sess) in illegal_exits {
            if i.seen_inside.contains(&id) {
                to_correct.push((id, sess));
            }
        }
        for id in left_ids {
            i.seen_inside.remove(id);
            i.outside.remove(id);
        }
        for id in inside_ids {
            i.outside.remove(id);
            i.seen_inside.insert(*id);
        }
    });
    for (id, sess) in to_correct {
        if !policy::is_permitted(id) {
            crate::listener::isolation::correct_illegal_exit(server, id, sess.jar, sess.pos, sess.yaw, sess.pitch).await;
        }
    }
    for (id, jar) in foreign_arrivals {
        crate::listener::isolation::correct_foreign_arrival(server, id, jar).await;
    }

    // E: more than 40 consecutive ticks inside the interior world but in no jar.
    let mut due: Vec<PlayerId> = Vec::new();
    state::with_isolation(|i| {
        for &id in stray_ids {
            match i.outside.get(&id).copied() {
                None => {
                    i.outside.insert(id, OutsideState::Since(now));
                }
                Some(OutsideState::Since(since)) => {
                    if now.saturating_sub(since) > crate::listener::isolation::STRAY_GRACE_TICKS {
                        due.push(id);
                    }
                }
                Some(OutsideState::Exempt) => {}
            }
        }
    });
    for id in due {
        if policy::is_permitted(id) {
            state::with_isolation(|i| {
                i.outside.insert(id, OutsideState::Since(now));
            });
            continue;
        }
        let Some(player) = server.get_player_by_uuid(state::uuid_from_player_id(id)) else {
            continue;
        };
        let exempt = matches!(
            player.get_gamemode(),
            pumpkin_plugin_api::common::GameMode::Creative | pumpkin_plugin_api::common::GameMode::Spectator
        ) && crate::permissions::has(&player, crate::permissions::perm::ADMIN).await;
        if exempt {
            state::with_isolation(|i| {
                i.outside.insert(id, OutsideState::Exempt);
            });
            continue;
        }
        state::with_isolation(|i| {
            i.outside.remove(&id);
        });
        crate::listener::isolation::return_stray(server, id).await;
    }
}

// UPSTREAM W4: game rules/spawn are shared by all worlds: per-player weather/time (missing)
// UPSTREAM W5 (plan 17): the time is set absolute (`custom_time as i64`, no addition), so the
// unchecked `world_time + offset` of a relative time is never reached.
/// Applies the time of day and the weather of the world `jar` stands in to `player` (Plan 03 C5,
/// plan 17 phase 4: [`super::environment::apply`]).
pub fn apply_environment(server: &Server, player: &Player, jar: &JarRecord) {
    super::environment::apply(server, player, jar);
}

/// Puts back the player's own time and the weather of their world (Plan 03 C5, plan 17 phase 4:
/// [`super::environment::reset`]).
pub fn reset_environment(player: &Player) {
    super::environment::reset(player);
}

/// Removes `player`'s session and resets their per-player environment (spec02 §3.9.6 `forget`).
pub fn forget(player: &Player) {
    let player_id = state::player_id_from_uuid(player.get_id());
    let removed_jar =
        state::with_sessions(|sessions| sessions.remove(player_id).map(|s| s.jar)).flatten();
    clear_env_throttle(player_id);
    if let Some(jar_id) = removed_jar {
        reset_environment(player);
        crate::lore::request_refresh(jar_id);
    }
}

/// Registers `PlayerJoinEvent`, `PlayerLeaveEvent`, and live scanner block place/break handlers
/// (Plan 03 C7, Plan 04 D3).
pub fn register_events(context: &Context) -> Result<(), String> {
    context
        .register_event_handler::<PlayerJoinEvent, _>(
            InteriorJoinHandler,
            EventPriority::Normal,
            false,
        );
    context
        .register_event_handler::<PlayerLeaveEvent, _>(
            InteriorLeaveHandler,
            EventPriority::Normal,
            false,
        );
    scanner::register_events(context)?;
    Ok(())
}

struct InteriorJoinHandler;

impl EventHandler<PlayerJoinEvent> for InteriorJoinHandler {
    async fn handle(&self, server: Server, wiaj_event: pumpkin_plugin_api::events::EventRef<'_, PlayerJoinEvent>) {
        let Ok(event) = wiaj_event.get() else { return };
        let wiaj_out: PlayerJoinEvent = async move {
        crate::lore::refresh_player(&server, &event.player).await;
        crate::voice::mark_dirty_soon();
        let player_id = state::player_id_from_uuid(event.player.get_id());
        // §A.9 step 2: a player with a spectator recovery skips the session restore; the
        // recovery brings them back (and decides whether they are inside a jar afterwards).
        if crate::hooks::spectator::has_recovery(player_id) {
            crate::hooks::spectator::on_join(player_id);
            return event;
        }
        // A persisted session is "pending" until the restore teleport landed: without this the
        // 5-tick session sync would drop it (the player joins in the default world) before
        // `Job::RestoreSession` runs (Plan 07 D6, spec03 §A.9).
        let now = state::current_tick();
        let session_jar = state::with_sessions(|sessions| {
            // The join is handled: from here on the pending window protects the session.
            sessions.mark_online(player_id);
            let existing = sessions.get(player_id).cloned()?;
            let jar = existing.jar;
            sessions.insert(
                player_id,
                Session {
                    pending_until: Some(now.saturating_add(ENTRY_PENDING_TICKS)),
                    ..existing
                },
            );
            Some(jar)
        })
        .flatten();
        if let Some(jar_id) = session_jar {
            crate::lore::request_refresh(jar_id);
            tick::run_later(
                REJOIN_RESTORE_DELAY_TICKS,
                Job::RestoreSession {
                    player: player_id,
                    attempt: 0,
                },
            );
        }
        event
    }
        .await;
        let _ = wiaj_event.set(wiaj_out);
    }
}

struct InteriorLeaveHandler;

impl EventHandler<PlayerLeaveEvent> for InteriorLeaveHandler {
    async fn handle(&self, server: Server, wiaj_event: pumpkin_plugin_api::events::EventRef<'_, PlayerLeaveEvent>) {
        let Ok(event) = wiaj_event.get() else { return };
        let wiaj_out: PlayerLeaveEvent = async move {
        crate::voice::mark_dirty_soon();
        let player_id = state::player_id_from_uuid(event.player.get_id());
        // The host drops the player's own time with the player object (plan 17).
        super::environment::drop_player(player_id);
        let interior_world = world::world_name();
        let current_world = crate::worlds::key_of(&event.player.get_world());
        // The session is kept for the rejoin restore (Plan 03 C7, replaces Java `interiors.forget`):
        // store the latest position when the player really stands inside a jar, then hold it for
        // the offline player so that no poll (not even the one that sees them re-added to the
        // default world before their join event) can drop it.
        let mut left_jars: Vec<Option<JarId>> = Vec::new();
        if current_world == interior_world {
            let pos = event.player.get_position();
            let pose = ([pos.0, pos.1, pos.2], event.player.get_yaw(), event.player.get_pitch());
            let at_rec = resolve_jar_at_position(pose.0);
            let at = at_rec.as_ref().map(JarRecord::id);
            let relocating = crate::combine::is_relocating_position(pose.0);
            state::with_sessions(|sessions| {
                let prev = sessions.get(player_id).map(|s| s.jar);
                match at {
                    Some(jar) => {
                        sessions.insert(
                            player_id,
                            Session {
                                jar,
                                pos: pose.0,
                                yaw: pose.1,
                                pitch: pose.2,
                                pending_until: None,
                            },
                        );
                        if let Some(rec) = &at_rec {
                            note_fallback(sessions, player_id, rec);
                        }
                        // The final pose is persisted promptly (offline player, restore data).
                        sessions.mark_dirty();
                        left_jars.push(prev);
                        left_jars.push(Some(jar));
                    }
                    // In a cell that is being relocated (combine / detach): keep the session's
                    // jar, remember where the player really stood so the relocation maps that
                    // spot into the new cell (Plan 06 C2).
                    None => {
                        if relocating && sessions.update_pose(player_id, pose.0, pose.1, pose.2) {
                            sessions.mark_dirty();
                        }
                        left_jars.push(prev);
                    }
                }
            });
        }
        state::with_sessions(|sessions| sessions.mark_offline(player_id));
        clear_env_throttle(player_id);
        policy::mark_arrived(player_id);
        state::with_listener(|l| {
            l.interact_dedupe.remove(&player_id);
        });

        // If this was the last online occupant of the jar, run the D5 final snapshot pass while
        // the interior chunks are still loaded.
        if !left_jars.is_empty() {
            crate::lore::request_refresh_many(&left_jars);
        }
        let mut finalized: Vec<JarId> = Vec::new();
        for jar_id in left_jars.iter().flatten().copied() {
            if finalized.contains(&jar_id) {
                continue;
            }
            finalized.push(jar_id);
            let others_inside = occupants(&server, jar_id)
                .into_iter()
                .any(|(pid, _)| pid != player_id);
            if !others_inside && let Some(cell) = cell_of_jar(jar_id) {
                scanner::mark_empty_and_finalize(&server, jar_id, cell);
            }
        }
        event
    }
        .await;
        let _ = wiaj_event.set(wiaj_out);
    }
}

/// [`strand_to_fallback`] with the "could not restore" message (a trip whose way back is gone,
/// plan 17).
pub async fn strand(server: &Server, player: &Player, player_id: PlayerId) {
    strand_to_fallback(server, player, player_id, msg::RESTORE_FAILED).await;
}

/// Takes `player` out of a session that cannot be restored: their stored fallback (the jar's last
/// anchor, when its world still exists), else the default world's spawn; removes the session,
/// resets the environment and sends `message`. The teleport is detached; nothing is moved when
/// even the spawn is unknown (the player stays where the server put them).
async fn strand_to_fallback(server: &Server, player: &Player, player_id: PlayerId, message: &str) {
    let fallback = state::with_sessions(|sessions| {
        let fb = sessions.fallback(player_id).cloned();
        sessions.remove(player_id);
        fb
    })
    .flatten();
    let anchor = fallback
        .filter(|fb| fb.pos.iter().all(|c| c.is_finite()) && crate::worlds::by_key(server, &fb.world).is_some())
        .map(|fb| (fb.world, fb.pos, 0.0f32, 0.0f32))
        .or_else(|| default_world_spawn(server));
    if let Some((world_key, pos, yaw, pitch)) = anchor {
        let _ = policy::teleport(server, player, &world_key, pos, yaw, pitch).await;
    }
    clear_env_throttle(player_id);
    reset_environment(player);
    text::send_player(player, message);
}

/// The restore of `player`'s session gave up after its retries: never leave them at interior
/// coordinates of the main world (plan 13 D5) — fallback location, `msg::RESTORE_FAILED`.
pub async fn give_up_restore(server: &Server, player: &Player, player_id: PlayerId) {
    strand_to_fallback(server, player, player_id, msg::RESTORE_FAILED).await;
}

// UPSTREAM W2: players rejoin in the default world: persisted sessions + restore teleport (missing)
/// Delayed-job handler for `Job::RestoreSession` (Plan 03 C7).
///
/// Pumpkin puts a player who quit inside the interior world back into the default world at the
/// same coordinates, so until this job's teleport lands the player stands in the main world. The
/// session stays protected meanwhile (offline mark, then a pending window that every attempt
/// re-arms) and the walk-through phase ignores such players.
pub async fn restore_session(server: &Server, player_id: PlayerId, attempt: u8) {
    let Some(player) = server.get_player_by_uuid(state::uuid_from_player_id(player_id)) else {
        return;
    };
    let Some(session) = state::with_sessions(|s| s.get(player_id).cloned()).flatten() else {
        return;
    };
    let retry = async |reason: &str| {
        if attempt < REJOIN_MAX_ATTEMPTS {
            // Keep the session pending until the retry runs.
            let now = state::current_tick();
            state::with_sessions(|s| {
                s.mark_online(player_id);
                if let Some(existing) = s.get(player_id).cloned() {
                    s.insert(
                        player_id,
                        Session {
                            pending_until: Some(now.saturating_add(ENTRY_PENDING_TICKS)),
                            ..existing
                        },
                    );
                }
            });
            tick::run_later(
                REJOIN_RETRY_DELAY_TICKS,
                Job::RestoreSession {
                    player: player_id,
                    attempt: attempt.saturating_add(1),
                },
            );
        } else {
            warn!(
                "Could not restore interior session for {player_id} after {REJOIN_MAX_ATTEMPTS} retries: {reason}"
            );
            give_up_restore(server, &player, player_id).await;
        }
    };

    if !world::ready() {
        retry("interior world not ready").await;
        return;
    }

    let jar = state::with_repo(|repo| repo.by_id(session.jar).cloned()).flatten();
    let Some(jar) = jar else {
        // Jar was deleted while the player was offline (C7, plan 13 D4): the server put the player
        // into the main world at interior coordinates; move them to the jar's last anchor.
        strand_to_fallback(server, &player, player_id, msg::JAR_NO_LONGER_EXISTS).await;
        return;
    };

    // Plan 06 F: never restore into a jar that is being combined / detached; its new cell is
    // not composed yet (the relocation at completion rewrites the session). Retry later.
    if crate::hooks::is_reserved(jar.id()) {
        retry("the jar is still being changed").await;
        return;
    }

    let interior_world = world::world_name();
    // A future Pumpkin may already put the player back into the plugin world: nothing to do,
    // the session poll confirms the session.
    if crate::worlds::key_of(&player.get_world()) == interior_world {
        let pos = player.get_position();
        if resolve_jar_at_position([pos.0, pos.1, pos.2]).is_some_and(|r| r.id() == jar.id()) {
            return;
        }
    }

    let active_layout = world::active_layout();
    let geo = CellGeo::from_record_with_layout(
        &jar,
        active_layout.stride,
        active_layout.gap,
        active_layout.base_y,
    );
    let (target_pos, target_yaw, target_pitch) =
        if geo.contains(session.pos[0], session.pos[1], session.pos[2]) {
            (session.pos, session.yaw, session.pitch)
        } else {
            let entry = geo.entry_location(DoorInfo::interior(&jar), session.yaw, session.pitch);
            ([entry[0], entry[1], entry[2]], entry[3] as f32, entry[4] as f32)
        };
    // Plan 17: the spot may have been built over while the player was away.
    let target_pos = super::arrival::in_jar(server, &jar, target_pos, &wiaj_core::arrival::Body::PLAYER).or_intended(target_pos);

    let now = state::current_tick();
    state::with_sessions(|sessions| {
        sessions.mark_online(player_id);
        sessions.insert(
            player_id,
            Session {
                jar: jar.id(),
                pos: target_pos,
                yaw: target_yaw,
                pitch: target_pitch,
                pending_until: Some(now.saturating_add(ENTRY_PENDING_TICKS)),
            },
        );
    });

    if !policy::teleport_exact(
        server,
        &player,
        &interior_world,
        target_pos,
        target_yaw,
        target_pitch,
    ).await {
        retry("the teleport could not be started").await;
    }
}

/// Returns all online players with a confirmed session inside `jar` (Plan 03 C8, spec02 §3.9.6).
#[must_use]
pub fn occupants(server: &Server, jar_id: JarId) -> Vec<(PlayerId, String)> {
    let candidates: Vec<PlayerId> =
        state::with_sessions(|sessions| sessions.occupants_of(jar_id).collect())
            .unwrap_or_default();
    if candidates.is_empty() {
        return Vec::new();
    }

    let active_layout = world::active_layout();
    let Some(geo) = state::with_repo(|repo| {
        repo.by_id(jar_id).map(|rec| {
            CellGeo::from_record_with_layout(
                rec,
                active_layout.stride,
                active_layout.gap,
                active_layout.base_y,
            )
        })
    })
    .flatten() else {
        return Vec::new();
    };

    let interior_world = world::world_name();
    let mut confirmed = Vec::new();
    for player_id in candidates {
        let Some(player) = server.get_player_by_uuid(state::uuid_from_player_id(player_id)) else {
            continue;
        };
        if crate::worlds::key_of(&player.get_world()) != interior_world {
            continue;
        }
        let pos = player.get_position();
        if geo.contains(pos.0, pos.1, pos.2) {
            confirmed.push((player_id, player.get_name()));
        }
    }
    confirmed
}

/// Returns the jar id of `player`'s current session, if any (Plan 03 C8).
#[allow(dead_code)]
#[must_use]
pub fn session_jar(player: PlayerId) -> Option<JarId> {
    state::with_sessions(|sessions| sessions.get(player).map(|s| s.jar)).flatten()
}

/// Returns whether `player` currently has an interior session (Plan 03 C8).
#[allow(dead_code)]
#[must_use]
pub fn is_inside(player: PlayerId) -> bool {
    session_jar(player).is_some()
}

/// Evicts all online occupants of `jar`, removes offline sessions, and forgets cached content
/// (Plan 03 C9, spec02 §3.8.8).
///
/// The cell index is never reused and no blocks are wiped.
#[allow(dead_code)]
pub async fn destroy(server: &Server, jar: &JarRecord) {
    let evicted =
        state::with_sessions(|sessions| sessions.remove_jar(jar.id())).unwrap_or_default();

    let destination = if jar.placed()
        && crate::worlds::by_key(server, jar.world()).is_some()
        && let Some(exit) = CellGeo::exit_location(jar)
    {
        Some((jar.world().to_owned(), [exit[0], exit[1], exit[2]], 0.0f32, 0.0f32))
    } else {
        default_world_spawn(server)
    };

    for (player_id, _session) in evicted {
        clear_env_throttle(player_id);
        if let Some(player) = server.get_player_by_uuid(state::uuid_from_player_id(player_id)) {
            if let Some((ref dest_world, dest_pos, dest_yaw, dest_pitch)) = destination {
                let _ = policy::teleport(server, &player, dest_world, dest_pos, dest_yaw, dest_pitch).await;
            }
            reset_environment(&player);
        }
    }

    scanner::forget_jar(jar.id(), jar.cell());
    content::forget_cell(jar.cell());
}

/// Forgets an abandoned cell after a structural change (spec02 §3.8.7 `destroyCell`, adapted):
/// drops its scanner occupancy and snapshot (memory and file). No block is wiped: the cell index
/// is never reused (Plan 06 A2 step 11.1).
pub fn destroy_cell(cell: i32) {
    state::with_scanner(|s| {
        s.occupied_cells.remove(&cell);
    });
    content::forget_cell(cell);
}

/// Finalizes and marks `jar_id` empty in the live scanner if no confirmed online occupants remain
/// (Plan 04 D5).
pub fn maybe_finalize_if_empty(server: &Server, jar_id: JarId, cell: i32) {
    if occupants(server, jar_id).is_empty() {
        scanner::mark_empty_and_finalize(server, jar_id, cell);
    }
}

fn cell_of_jar(jar_id: JarId) -> Option<i32> {
    state::with_repo(|repo| repo.by_id(jar_id).map(|r| r.cell())).flatten()
}

/// Returns the spawn location of the first server world as `(world_name, [x, y, z], yaw, pitch)`.
pub fn default_world_spawn(server: &Server) -> Option<(String, [f64; 3], f32, f32)> {
    let worlds = server.get_all_worlds();
    let first = worlds.into_iter().next()?;
    let name = crate::worlds::key_of(&first);
    let spawn = first.get_spawn_location();
    Some((
        name,
        [
            f64::from(spawn.pos.x) + 0.5,
            f64::from(spawn.pos.y),
            f64::from(spawn.pos.z) + 0.5,
        ],
        spawn.yaw,
        spawn.pitch,
    ))
}

/// `jarAt(location)` (spec03 §A.28) for an exact interior-world position: the id of the jar
/// whose cells contain it (O(1): `index_at` -> `by_cell` -> `CellGeo::contains`; pure).
#[must_use]
pub fn jar_id_at(pos: [f64; 3]) -> Option<JarId> {
    resolve_jar_at_position(pos).map(|r| r.id())
}

/// `jarAt(block location)` for an interior-world block position (pure).
#[must_use]
pub fn jar_id_at_block(pos: [i32; 3]) -> Option<JarId> {
    let layout = world::active_layout();
    let cell = layout::index_at(pos[0], pos[2], layout.pitch())?;
    state::with_repo(|repo| {
        let rec = repo.by_cell(cell)?;
        let geo = CellGeo::from_record_with_layout(rec, layout.stride, layout.gap, layout.base_y);
        geo.contains_block(pos[0], pos[1], pos[2]).then(|| rec.id())
    })
    .flatten()
}

/// `(position, yaw, pitch)`.
type Placement = ([f64; 3], f32, f32);

/// Ticks within which a second rescue of the same player uses the jar's entry location instead
/// of their last position (which may be the hole they fell through).
const VOID_RESCUE_REPEAT_TICKS: u64 = 200;

/// Where the session owner `player`, found at `pos` in the interior world outside every jar, is
/// put back: only when they are **below the floor** of the jar their session names (nothing in a
/// jar leads there: the shell cannot be left downwards). `None` for everybody else.
fn void_rescue_target(player: PlayerId, pos: [f64; 3], now: u64) -> Option<Placement> {
    if !pos[1].is_finite() {
        return None;
    }
    let session = state::with_sessions(|s| s.get(player).cloned()).flatten()?;
    let layout = world::active_layout();
    let (geo, door) = state::with_repo(|r| {
        r.by_id(session.jar).map(|rec| {
            (
                CellGeo::from_record_with_layout(rec, layout.stride, layout.gap, layout.base_y),
                wiaj_core::interior_geo::DoorInfo::interior(rec),
            )
        })
    })
    .flatten()?;
    if pos[1] >= f64::from(geo.min[1]) {
        return None;
    }
    let repeated = state::with_isolation(|i| {
        let last = i.void_rescues.insert(player, now);
        last.is_some_and(|t| now.saturating_sub(t) <= VOID_RESCUE_REPEAT_TICKS)
    })
    .unwrap_or(false);
    let inside = geo.contains(session.pos[0], session.pos[1], session.pos[2]);
    if repeated || !inside {
        let e = geo.entry_location(door, session.yaw, session.pitch);
        return Some(([e[0], e[1], e[2]], e[3] as f32, e[4] as f32));
    }
    Some((session.pos, session.yaw, session.pitch))
}

/// The jar whose cell contains the interior-world position `pos` (see [`resolve_jar_at_position`]).
#[must_use]
pub fn jar_at_position(pos: [f64; 3]) -> Option<JarRecord> {
    resolve_jar_at_position(pos)
}

fn resolve_jar_at_position(pos: [f64; 3]) -> Option<JarRecord> {
    if !pos[0].is_finite() || !pos[1].is_finite() || !pos[2].is_finite() {
        return None;
    }
    let active_layout = world::active_layout();
    let pitch = active_layout.pitch();
    let bx = floor_to_i32(pos[0])?;
    let bz = floor_to_i32(pos[2])?;
    let cell_idx = layout::index_at(bx, bz, pitch)?;

    state::with_repo(|repo| {
        let rec = repo.by_cell(cell_idx)?;
        let geo = CellGeo::from_record_with_layout(
            rec,
            active_layout.stride,
            active_layout.gap,
            active_layout.base_y,
        );
        if geo.contains(pos[0], pos[1], pos[2]) {
            Some(rec.clone())
        } else {
            None
        }
    })
    .flatten()
}

fn floor_to_i32(v: f64) -> Option<i32> {
    if !v.is_finite() {
        return None;
    }
    let f = v.floor();
    if f < f64::from(i32::MIN) || f > f64::from(i32::MAX) {
        return None;
    }
    Some(f as i32)
}

fn env_refresh_due(player_id: PlayerId, now: u64) -> bool {
    state::with_interior(|i| match i.env_applied_tick.get(&player_id) {
        None => true,
        Some(&last) => now.saturating_sub(last) >= ENV_REAPPLY_INTERVAL_TICKS,
    })
    .unwrap_or(true)
}

fn record_env_applied(player_id: PlayerId, now: u64) {
    state::with_interior(|i| {
        i.env_applied_tick.insert(player_id, now);
    });
}

fn maybe_apply_environment(
    server: &Server,
    player: &Player,
    player_id: PlayerId,
    jar: &JarRecord,
    now: u64,
) {
    if env_refresh_due(player_id, now) {
        apply_environment(server, player, jar);
        record_env_applied(player_id, now);
    }
}

fn clear_env_throttle(player_id: PlayerId) {
    state::with_interior(|i| {
        i.env_applied_tick.remove(&player_id);
    });
}
