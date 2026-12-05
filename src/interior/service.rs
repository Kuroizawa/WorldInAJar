//! Interior session management, enter/exit transfers, environment sync, rejoin restore, and
//! jar destruction (Plan 03 C2–C9).

use pumpkin_plugin_api::events::{EventHandler, EventPriority, PlayerJoinEvent, PlayerLeaveEvent};
use pumpkin_plugin_api::player::PlayerWeather;
use pumpkin_plugin_api::world::BlockPos;
use pumpkin_plugin_api::{Context, Player, Server};
use tracing::warn;
use wiaj_core::doorway::{Aabb, DoorwayCollision};
use wiaj_core::ids::{JarId, PlayerId};
use wiaj_core::interior_geo::{CellGeo, DoorInfo};
use wiaj_core::layout;
use wiaj_core::record::JarRecord;
use wiaj_core::sessions::Session;

use crate::interior::{content, policy, world};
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
/// Full Minecraft day length in ticks.
const DAY_TICKS: u64 = 24_000;

/// Result of attempting a normal player exit via `/jar exit` or portal walk-out (spec02 §3.9.4).
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum ExitResult {
    Exited,
    NotInside,
    Clogged,
}

/// Enters `jar` through its portal (spec02 §3.9.1, Plan 03 C2).
///
/// Silently returns `false` if `jar` has no portal, the interior world is not ready, the
/// repository is poisoned, or the teleport cannot be initiated.
#[allow(dead_code)]
pub fn enter(server: &Server, player: &Player, jar: &JarRecord) -> bool {
    if !jar.has_portal() {
        return false;
    }
    enter_inner(server, player, jar)
}

/// Admin entry into `jar`, working without a portal and regardless of clogging (spec02 §3.9.2,
/// Plan 03 C2).
pub fn force_enter(server: &Server, player: &Player, jar: &JarRecord) -> bool {
    enter_inner(server, player, jar)
}

fn enter_inner(server: &Server, player: &Player, jar: &JarRecord) -> bool {
    if !world::ready() {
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
    let dest = geo.entry_location(
        DoorInfo::from_record(jar),
        player.get_yaw(),
        player.get_pitch(),
    );

    let player_id = state::player_id_from_uuid(player.get_id());
    let now = state::current_tick();
    let target_pos = [dest[0], dest[1], dest[2]];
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
    });

    let interior_world = world::world_name();
    if !policy::teleport(
        server,
        player,
        &interior_world,
        target_pos,
        target_yaw,
        target_pitch,
    ) {
        state::with_sessions(|sessions| {
            sessions.remove(player_id);
        });
        return false;
    }

    true
}

/// Attempts a normal exit from the jar `player` is currently inside (spec02 §3.9.4, Plan 03 C3).
pub fn exit(server: &Server, player: &Player) -> ExitResult {
    let Some(jar) = sync_player_now(server, player) else {
        return ExitResult::NotInside;
    };
    if is_clogged(server, &jar) {
        return ExitResult::Clogged;
    }
    let Some(dest) = CellGeo::exit_location(&jar) else {
        return ExitResult::Clogged;
    };

    if !policy::teleport(
        server,
        player,
        jar.world(),
        [dest[0], dest[1], dest[2]],
        0.0,
        0.0,
    ) {
        // Leave session in place on teleport failure, matching spec02 §3.9.4 step 4.
        return ExitResult::NotInside;
    }

    forget(player);
    ExitResult::Exited
}

/// Returns whether `jar`'s outside portal doorway is clogged or unavailable (spec02 §3.9.4,
/// Plan 03 C3).
///
/// # Deviation from Java (Workflow R3)
///
/// Pumpkin cannot force-load chunks synchronously. If the outside chunk containing the door block
/// or the adjacent outside block is currently unloaded (`get_chunk` returns `None`), this method
/// still requires `jar.placed()`, a portal face, and a loaded outside world, but treats the
/// doorway as **not** clogged by collision rather than reading phantom air or trapping the player
/// inside.
#[must_use]
pub fn is_clogged(server: &Server, jar: &JarRecord) -> bool {
    if !jar.placed() {
        return true;
    }
    let Some(door) = jar.door() else {
        return true;
    };
    let Some(outside_world) = server.get_world_by_name(jar.world()) else {
        return true;
    };

    let door_bx = jar.x().wrapping_add(jar.door_x());
    let door_by = jar.y().wrapping_add(jar.door_y());
    let door_bz = jar.z().wrapping_add(jar.door_z());

    // R3: never read from an unloaded chunk.
    if outside_world.get_chunk(door_bx >> 4, door_bz >> 4).is_none() {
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

    if outside_world.get_chunk(front_bx >> 4, front_bz >> 4).is_none() {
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
    let player_world = player.get_world().get_name();
    let player_id = state::player_id_from_uuid(player.get_id());
    let now = state::current_tick();

    if player_world != interior_world {
        let removed = state::with_sessions(|sessions| {
            let keep_pending = sessions
                .get(player_id)
                .is_some_and(|s| s.pending_until.is_some_and(|u| u > now));
            if keep_pending {
                false
            } else {
                sessions.remove(player_id).is_some()
            }
        })
        .unwrap_or(false);
        if removed {
            clear_env_throttle(player_id);
            reset_environment(player);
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
            state::with_sessions(|sessions| {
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
            });
            policy::mark_arrived(player_id);
            maybe_apply_environment(server, player, player_id, jar.world(), now);
            Some(jar)
        }
        None => {
            let removed = state::with_sessions(|sessions| sessions.remove(player_id).is_some())
                .unwrap_or(false);
            if removed {
                clear_env_throttle(player_id);
                reset_environment(player);
            }
            None
        }
    }
}

/// Tick phase (every 5 ticks, budgeted): polls online players via the shared per-tick
/// `TickState.players` cache and reconciles sessions and per-player environment (Plan 03 C4–C5).
pub fn sync_sessions_tick(server: &Server, budget: &mut Budget) {
    let now = state::current_tick();
    if now % SESSION_SYNC_INTERVAL_TICKS != 0 {
        return;
    }

    let players = tick::cached_players(server);
    if players.is_empty() {
        return;
    }

    let interior_world = world::world_name();
    let mut env_refresh: Vec<(PlayerId, String)> = Vec::new();
    let mut env_reset: Vec<PlayerId> = Vec::new();

    for snap in &players {
        if !budget.time_left() {
            break;
        }

        if snap.world_name == interior_world {
            match resolve_jar_at_position(snap.pos) {
                Some(jar) => {
                    let jar_id = jar.id();
                    let outside_world = jar.world().to_owned();
                    state::with_sessions(|sessions| {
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
                    });
                    policy::mark_arrived(snap.id);
                    if env_refresh_due(snap.id, now) {
                        env_refresh.push((snap.id, outside_world));
                    }
                }
                None => {
                    // Player is in the interior world outside every jar cell: keep no session.
                    let removed =
                        state::with_sessions(|sessions| sessions.remove(snap.id).is_some())
                            .unwrap_or(false);
                    if removed {
                        clear_env_throttle(snap.id);
                        env_reset.push(snap.id);
                    }
                }
            }
        } else {
            // Player is online outside the interior world: keep only if within pending window.
            let removed = state::with_sessions(|sessions| {
                let Some(existing) = sessions.get(snap.id) else {
                    return false;
                };
                if existing.pending_until.is_some_and(|until| until > now) {
                    false
                } else {
                    sessions.remove(snap.id).is_some()
                }
            })
            .unwrap_or(false);
            if removed {
                clear_env_throttle(snap.id);
                env_reset.push(snap.id);
            }
        }
    }

    for (player_id, outside_world) in env_refresh {
        if let Some(player) = server.get_player_by_uuid(state::uuid_from_player_id(player_id)) {
            apply_environment(server, &player, &outside_world);
            record_env_applied(player_id, now);
        }
    }

    for player_id in env_reset {
        if let Some(player) = server.get_player_by_uuid(state::uuid_from_player_id(player_id)) {
            reset_environment(&player);
        }
    }
}

/// Applies clear weather and the outside world's relative time of day to `player` (Plan 03 C5).
pub fn apply_environment(server: &Server, player: &Player, outside_world_name: &str) {
    player.set_player_weather(PlayerWeather::Clear);
    let interior_name = world::world_name();
    let outside = server.get_world_by_name(outside_world_name);
    let interior = server.get_world_by_name(&interior_name);
    if let (Some(out_w), Some(int_w)) = (outside, interior) {
        // Use a non-negative offset in 0..24000 so host `(world_time + offset)` never overflows u64.
        let out_day = out_w.get_time_of_day() % DAY_TICKS;
        let int_day = int_w.get_time_of_day() % DAY_TICKS;
        let offset = (DAY_TICKS + out_day - int_day) % DAY_TICKS;
        player.set_player_time(offset, true);
    } else {
        player.reset_player_time();
    }
}

/// Resets per-player weather and time overrides back to world defaults (Plan 03 C5).
pub fn reset_environment(player: &Player) {
    player.reset_player_weather();
    player.reset_player_time();
}

/// Removes `player`'s session and resets their per-player environment (spec02 §3.9.6 `forget`).
pub fn forget(player: &Player) {
    let player_id = state::player_id_from_uuid(player.get_id());
    let removed =
        state::with_sessions(|sessions| sessions.remove(player_id).is_some()).unwrap_or(false);
    clear_env_throttle(player_id);
    if removed {
        reset_environment(player);
    }
}

/// Registers `PlayerJoinEvent` and `PlayerLeaveEvent` handlers for session persistence and rejoin
/// restore (Plan 03 C7).
pub fn register_events(context: &Context) -> Result<(), String> {
    context
        .register_event_handler::<PlayerJoinEvent, _>(
            InteriorJoinHandler,
            EventPriority::Normal,
            false,
        )
        .map_err(|err| format!("Failed to register PlayerJoinEvent handler: {err}"))?;
    context
        .register_event_handler::<PlayerLeaveEvent, _>(
            InteriorLeaveHandler,
            EventPriority::Normal,
            false,
        )
        .map_err(|err| format!("Failed to register PlayerLeaveEvent handler: {err}"))?;
    Ok(())
}

struct InteriorJoinHandler;

impl EventHandler<PlayerJoinEvent> for InteriorJoinHandler {
    fn handle(
        &self,
        _server: Server,
        event: pumpkin_plugin_api::events::EventData<PlayerJoinEvent>,
    ) -> pumpkin_plugin_api::events::EventData<PlayerJoinEvent> {
        let player_id = state::player_id_from_uuid(event.player.get_id());
        let has_session =
            state::with_sessions(|sessions| sessions.get(player_id).is_some()).unwrap_or(false);
        if has_session {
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
}

struct InteriorLeaveHandler;

impl EventHandler<PlayerLeaveEvent> for InteriorLeaveHandler {
    fn handle(
        &self,
        _server: Server,
        event: pumpkin_plugin_api::events::EventData<PlayerLeaveEvent>,
    ) -> pumpkin_plugin_api::events::EventData<PlayerLeaveEvent> {
        let player_id = state::player_id_from_uuid(event.player.get_id());
        let interior_world = world::world_name();
        let current_world = event.player.get_world().get_name();
        if current_world == interior_world {
            let pos = event.player.get_position();
            let yaw = event.player.get_yaw();
            let pitch = event.player.get_pitch();
            state::with_sessions(|sessions| {
                // Keep the session on disconnect so rejoin restores them to this exact pose (C7).
                let _ = sessions.update_pose(player_id, [pos.0, pos.1, pos.2], yaw, pitch);
            });
        }
        clear_env_throttle(player_id);
        policy::mark_arrived(player_id);
        event
    }
}

/// Delayed-job handler for `Job::RestoreSession` (Plan 03 C7).
pub fn restore_session(server: &Server, player_id: PlayerId, attempt: u8) {
    let Some(player) = server.get_player_by_uuid(state::uuid_from_player_id(player_id)) else {
        return;
    };
    let Some(session) = state::with_sessions(|s| s.get(player_id).cloned()).flatten() else {
        return;
    };

    if !world::ready() {
        if attempt < REJOIN_MAX_ATTEMPTS {
            tick::run_later(
                REJOIN_RETRY_DELAY_TICKS,
                Job::RestoreSession {
                    player: player_id,
                    attempt: attempt.saturating_add(1),
                },
            );
        } else {
            warn!(
                "Could not restore interior session for {player_id} after {REJOIN_MAX_ATTEMPTS} retries: interior world not ready"
            );
        }
        return;
    }

    let jar = state::with_repo(|repo| repo.by_id(session.jar).cloned()).flatten();
    let Some(jar) = jar else {
        // Jar was deleted while the player was offline: remove session and notify player (C7).
        state::with_sessions(|sessions| {
            sessions.remove(player_id);
        });
        clear_env_throttle(player_id);
        reset_environment(&player);
        text::send_player(&player, msg::JAR_NO_LONGER_EXISTS);
        return;
    };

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
            let entry = geo.entry_location(DoorInfo::from_record(&jar), session.yaw, session.pitch);
            ([entry[0], entry[1], entry[2]], entry[3] as f32, entry[4] as f32)
        };

    let now = state::current_tick();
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
    });

    let interior_world = world::world_name();
    let _ = policy::teleport(
        server,
        &player,
        &interior_world,
        target_pos,
        target_yaw,
        target_pitch,
    );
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
        if player.get_world().get_name() != interior_world {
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
pub fn destroy(server: &Server, jar: &JarRecord) {
    let evicted =
        state::with_sessions(|sessions| sessions.remove_jar(jar.id())).unwrap_or_default();

    let destination = if jar.placed()
        && server.get_world_by_name(jar.world()).is_some()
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
                let _ = policy::teleport(server, &player, dest_world, dest_pos, dest_yaw, dest_pitch);
            }
            reset_environment(&player);
        }
    }

    content::forget(jar.id());
}

/// Returns the spawn location of the first server world as `(world_name, [x, y, z], yaw, pitch)`.
pub fn default_world_spawn(server: &Server) -> Option<(String, [f64; 3], f32, f32)> {
    let worlds = server.get_all_worlds();
    let first = worlds.into_iter().next()?;
    let name = first.get_name();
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
    outside_world: &str,
    now: u64,
) {
    if env_refresh_due(player_id, now) {
        apply_environment(server, player, outside_world);
        record_env_applied(player_id, now);
    }
}

fn clear_env_throttle(player_id: PlayerId) {
    state::with_interior(|i| {
        i.env_applied_tick.remove(&player_id);
    });
}
