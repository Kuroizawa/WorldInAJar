//! Isolation of the interior world: teleport guard, respawn, death, bed, gamemode, drop /
//! pickup / click tracking, join and quit bookkeeping (Plan 07 D, spec03 §A.8–§A.19, §A.26–§A.28).
//!
//! # Which events and what really happens (verified in `pumpkin-core`)
//!
//! * **Cross-world moves** (`player.teleport(.., other world)`, the blocking world-change API,
//!   cross-dimension respawn) fire **`PlayerChangeWorldEvent`** first. The host wraps the whole
//!   move in `send_cancellable!`: a cancelled event skips the move completely (nothing is sent to
//!   the client), so **cancel works for cross-world teleports** (`pumpkin-core`
//!   `entity/player.rs`, the `'after:` block only runs `if !is_cancelled`). The WASM bridge
//!   replaces the event with the handler's record, so the redirect fields would be applied too —
//!   we still redirect by "cancel + next-tick corrective teleport" (plan 07 D1) because the
//!   destination may be the player's current world, which the host would handle as a full
//!   respawn.
//! * **Same-world moves** fire **`PlayerTeleportEvent`** from `Player::request_teleport` via
//!   `fire_blocking`; a cancel returns before anything is sent. For cross-world moves the same
//!   event fires *after* the move with `from == to` and **must not be cancelled** (the client
//!   would hang), so equal endpoints are ignored.
//! * **Respawns** stay in the world where the player died when the respawn dimension is the same
//!   (always, for an interior death): `PlayerSpawnLocationEvent.spawn_pos` **is applied** and is
//!   used to respawn inside the jar directly; `PlayerRespawnEvent` then schedules a corrective
//!   check one tick later.

use pumpkin_plugin_api::common::{ClickType, Hand};
use wiaj_core::trip;
use pumpkin_plugin_api::events::{
    EntityPickupItemEvent, EventHandler, EventPriority, InventoryClickEvent,
    PlayerChangeWorldEvent, PlayerChangedWorldEvent, PlayerDeathEvent, PlayerDropItemEvent,
    PlayerGamemodeChangeEvent, PlayerJoinEvent, PlayerLeaveEvent, PlayerRespawnEvent,
    PlayerSpawnLocationEvent, PlayerTeleportEvent,
};
use pumpkin_plugin_api::{Context, Player, Server};
use tracing::{debug, warn};
use wiaj_core::ids::{JarId, PlayerId};
use wiaj_core::interior_geo::{CellGeo, DoorInfo};
use wiaj_core::item_codec;
use wiaj_core::record::RespawnPoint;
use wiaj_core::transfer::{AnchorState, GuardDecision, guard_decision};

use crate::carrier::{self, ScanHint};
use crate::interior::{self, policy, service, world};
use crate::text::{self, msg};
use crate::tick::{self, Job};
use crate::{hooks, items, lore, state, transfer};

/// How long a respawn marker stays valid (ticks).
const RESPAWN_MARKER_TICKS: u64 = 100;
/// Distance (blocks) within which a respawned player counts as already at the target.
const RESPAWN_TOLERANCE: f64 = 2.0;
/// Ticks in the interior world outside every jar before a player is returned (plan 07 E).
pub const STRAY_GRACE_TICKS: u64 = 40;

/// Registers every Plan 07 listener.
pub fn register_events(context: &Context) -> Result<(), String> {
    macro_rules! reg {
        ($event:ty, $handler:expr, $blocking:expr, $name:literal) => {
            context
                .register_event_handler::<$event, _>($handler, EventPriority::Highest, $blocking)
        };
    }
    reg!(PlayerChangeWorldEvent, GuardHandler, true, "PlayerChangeWorldEvent guard");
    reg!(PlayerTeleportEvent, GuardHandler, true, "PlayerTeleportEvent guard");
    reg!(PlayerChangedWorldEvent, GuardHandler, false, "PlayerChangedWorldEvent");
    reg!(PlayerSpawnLocationEvent, RespawnHandler, true, "PlayerSpawnLocationEvent");
    reg!(PlayerRespawnEvent, RespawnHandler, false, "PlayerRespawnEvent");
    reg!(PlayerDeathEvent, DeathHandler, false, "PlayerDeathEvent");
    reg!(PlayerGamemodeChangeEvent, GamemodeHandler, false, "PlayerGamemodeChangeEvent");
    reg!(PlayerDropItemEvent, TrackHandler, false, "PlayerDropItemEvent");
    reg!(EntityPickupItemEvent, TrackHandler, false, "EntityPickupItemEvent");
    reg!(InventoryClickEvent, TrackHandler, false, "InventoryClickEvent");
    reg!(PlayerJoinEvent, SessionHandler, false, "PlayerJoinEvent (isolation)");
    reg!(PlayerLeaveEvent, SessionHandler, false, "PlayerLeaveEvent (isolation)");
    Ok(())
}

// UPSTREAM V8 (kept, plan 16 phase 4): the respawn world is chosen by dimension
// (`world/mod.rs:5108`), which the interior shares with the overworld, and the respawn event is a
// notification (`:5180`): spawn-location event + next-tick correction
/// Called once from `on_load`: remembers the entity ids of players that are already online.
pub fn init(server: &Server) {
    for player in server.get_all_players() {
        carrier::register_entity(&player);
    }
}

fn pid_of(player: &Player) -> PlayerId {
    state::player_id_from_uuid(player.get_id())
}

// ---------------------------------------------------------------------------------------------
// D1 — teleport guard
// ---------------------------------------------------------------------------------------------

struct GuardHandler;

impl EventHandler<PlayerChangeWorldEvent> for GuardHandler {
    async fn handle(&self, server: Server, wiaj_event: pumpkin_plugin_api::events::EventRef<'_, PlayerChangeWorldEvent>) {
        let Ok(mut event) = wiaj_event.get() else { return };
        let wiaj_out: PlayerChangeWorldEvent = async move {
        if event.cancelled {
            return event;
        }
        let pid = pid_of(&event.player);
        if policy::is_permitted(pid) {
            return event;
        }
        // Nothing to guard until a jar exists.
        if state::with_repo(|r| r.is_empty()).unwrap_or(true) {
            return event;
        }
        let interior_name = world::world_name();
        let from_key = crate::worlds::key_of(&event.previous_world);
        let to_key = crate::worlds::key_of(&event.new_world);
        let from_inside = from_key == interior_name;
        let to_inside = to_key == interior_name;
        if let Some(allow) = trip_verdict(&server, &event, pid, from_inside, to_inside, &to_key) {
            if !allow {
                event.cancelled = true;
            }
            return event;
        }
        if !state::config().isolation.teleports {
            return event;
        }
        if !from_inside && !to_inside {
            return event;
        }

        // A cross-dimension respawn out of the interior is resolved by the respawn handling:
        // cancelling keeps the player in the world they died in, at our spawn position.
        if from_inside && is_respawning(pid) {
            event.cancelled = true;
            return event;
        }

        let from_jar = if from_inside {
            let p = event.player.get_position();
            service::jar_id_at([p.0, p.1, p.2])
        } else {
            None
        };
        let dest = [event.position.0, event.position.1, event.position.2];
        let to_jar = if to_inside { service::jar_id_at(dest) } else { None };

        let verdict = guard_decision(from_inside, to_inside, from_jar, to_jar, || {
            anchor_state(&server, to_jar)
        });
        debug!("guard(change-world) {pid}: from_inside={from_inside} to_inside={to_inside} {verdict:?}");
        if apply_verdict(&event.player, pid, verdict, to_jar, event.yaw, event.pitch) {
            event.cancelled = true;
        }
        event
    }
        .await;
        let _ = wiaj_event.set(wiaj_out);
    }
}

/// Plan 17, teleport allowed worlds: `Some(true)` lets the world change happen (a trip starts, a
/// trip returns into its jar, a trip hops to another allowed world), `Some(false)` cancels it (a
/// trip may not end outside its jar: the player is brought back next tick), `None` leaves the
/// teleport to the usual guard.
fn trip_verdict(
    server: &Server,
    event: &PlayerChangeWorldEvent,
    pid: PlayerId,
    from_inside: bool,
    to_inside: bool,
    to_key: &str,
) -> Option<bool> {
    let to_allowed = interior::trip::allowed(to_key);
    if from_inside && !to_inside {
        if !to_allowed {
            return None;
        }
        let jar = interior::session_jar(pid)?;
        let rec = state::with_repo(|r| r.by_id(jar).cloned()).flatten()?;
        let jar_world = interior::environment::outside_world_of(server, &rec);
        let dest_is_jar_world = jar_world.as_deref().is_some_and(|w| wiaj_core::world_key::canonical(w) == wiaj_core::world_key::canonical(to_key));
        if trip::leave(true, true, dest_is_jar_world) != trip::Leave::Trip {
            debug!("trip refused for {pid}: '{to_key}' is the world jar {jar} stands in");
            return None;
        }
        let p = event.player.get_position();
        interior::trip::start(pid, jar, [p.0, p.1, p.2], event.player.get_yaw(), event.player.get_pitch());
        debug!("trip of {pid} out of jar {jar} to '{to_key}'");
        return Some(true);
    }
    if from_inside {
        return None;
    }
    let trip_jar = interior::trip::trip_jar(pid)?;
    let dest = [event.position.0, event.position.1, event.position.2];
    let to_jar = if to_inside { service::jar_id_at(dest) } else { None };
    match trip::trip_move(Some(trip_jar), interior::session_jar(pid), to_inside, to_jar, to_allowed) {
        trip::TripMove::NotOnTrip => {
            interior::trip::arrived(pid);
            None
        }
        trip::TripMove::Return | trip::TripMove::Hop => Some(true),
        trip::TripMove::Bounce => {
            if !state::config().isolation.teleports {
                // No isolation: the trip simply ends where the player goes.
                interior::trip::arrived(pid);
                return None;
            }
            debug!("trip of {pid}: '{to_key}' is not the way back into jar {trip_jar}; cancelled");
            interior::trip::schedule_bounce(pid);
            Some(false)
        }
    }
}

// UPSTREAM V7 (kept, plan 16 phase 4: `to` is not applied, `entity/player.rs:5351`; a rewritten
// change-world into the player's own world re-enters it, `:5212-5225`): cancel + corrective teleport
impl EventHandler<PlayerTeleportEvent> for GuardHandler {
    async fn handle(&self, _server: Server, wiaj_event: pumpkin_plugin_api::events::EventRef<'_, PlayerTeleportEvent>) {
        let Ok(mut event) = wiaj_event.get() else { return };
        let wiaj_out: PlayerTeleportEvent = async move {
        if event.cancelled || event.from_position == event.to_position {
            // Equal endpoints: arrival of a world change / respawn. Never cancel those.
            return event;
        }
        let pid = pid_of(&event.player);
        if policy::is_permitted(pid) || !state::config().isolation.teleports {
            return event;
        }
        if state::with_repo(|r| r.is_empty()).unwrap_or(true) {
            return event;
        }
        // A same-world teleport: both endpoints are in the player's world.
        if crate::worlds::key_of(&event.player.get_world()) != world::world_name() {
            return event;
        }
        let f = event.from_position;
        let t = event.to_position;
        let from_jar = service::jar_id_at([f.0, f.1, f.2]);
        let to_jar = service::jar_id_at([t.0, t.1, t.2]);
        let verdict = guard_decision(true, true, from_jar, to_jar, || AnchorState::Missing);
        debug!("guard(teleport) {pid}: {from_jar:?} -> {to_jar:?} {verdict:?}");
        if apply_verdict(&event.player, pid, verdict, to_jar, event.player.get_yaw(), event.player.get_pitch()) {
            event.cancelled = true;
        }
        event
    }
        .await;
        let _ = wiaj_event.set(wiaj_out);
    }
}

impl EventHandler<PlayerChangedWorldEvent> for GuardHandler {
    async fn handle(&self, server: Server, wiaj_event: pumpkin_plugin_api::events::EventRef<'_, PlayerChangedWorldEvent>) {
        let Ok(event) = wiaj_event.get() else { return };
        let wiaj_out: PlayerChangedWorldEvent = async move {
        // §A.15: `syncSession(player, location)` plus the lore refresh of §A.28.
        let pid = pid_of(&event.player);
        // Plan 17: back in the interior world, a trip is over (the session went on all along).
        if crate::worlds::key_of(&event.player.get_world()) == world::world_name() {
            interior::trip::arrived(pid);
        }
        let before = interior::session_jar(pid);
        hooks::preview::prepare_player_transition(pid);
        let after = interior::sync_player_now(&server, &event.player).map(|j| j.id());
        lore::request_refresh_many(&[before, after]);
        event
    }
        .await;
        let _ = wiaj_event.set(wiaj_out);
    }
}

/// Anchor state of `jar` for the guard's "into a jar" branch (`realWorldAnchor`).
fn anchor_state(server: &Server, jar: Option<JarId>) -> AnchorState {
    let Some(rec) = jar.and_then(|id| state::with_repo(|r| r.by_id(id).cloned()).flatten()) else {
        return AnchorState::Missing;
    };
    match carrier::real_world_anchor(server, &rec) {
        None => AnchorState::Missing,
        Some(a) if a.world == world::world_name() => AnchorState::InsideInterior,
        Some(_) => AnchorState::Outside,
    }
}

/// Performs the verdict (message, redirect job). Returns whether the event must be cancelled.
fn apply_verdict(
    player: &Player,
    pid: PlayerId,
    verdict: GuardDecision,
    to_jar: Option<JarId>,
    yaw: f32,
    pitch: f32,
) -> bool {
    match verdict {
        GuardDecision::Allow => false,
        GuardDecision::DenyJarToJar => {
            text::send_player(player, msg::TELEPORT_BETWEEN_JARS);
            true
        }
        GuardDecision::DenyOut => {
            text::send_player(player, msg::TELEPORT_OUT_OF_JAR);
            true
        }
        GuardDecision::DenyIn => {
            text::send_player(player, msg::TELEPORT_INTO_JAR);
            true
        }
        GuardDecision::Redirect => {
            // `event.setTo(anchor)` is not applied on Pumpkin: cancel and teleport next tick.
            if let Some(jar) = to_jar {
                tick::run_later(
                    1,
                    Job::GuardRedirect {
                        player: pid,
                        jar,
                        yaw_bits: yaw.to_bits(),
                        pitch_bits: pitch.to_bits(),
                    },
                );
            }
            true
        }
    }
}

/// `Job::GuardRedirect`: brings the player to the jar's real-world anchor (spec03 §A.13 7.3).
pub async fn run_redirect(server: &Server, pid: PlayerId, jar: JarId, yaw_bits: u32, pitch_bits: u32) {
    let Some(player) = server.get_player_by_uuid(state::uuid_from_player_id(pid)) else {
        return;
    };
    let yaw = f32::from_bits(yaw_bits);
    let pitch = f32::from_bits(pitch_bits);
    let Some(rec) = state::with_repo(|r| r.by_id(jar).cloned()).flatten() else {
        text::send_player(&player, msg::TELEPORT_INTO_JAR);
        return;
    };
    match carrier::real_world_anchor(server, &rec) {
        Some(a) if a.world != world::world_name() => {
            if policy::teleport(server, &player, &a.world, a.pos, yaw, pitch).await {
                text::send_player(&player, msg::TELEPORT_REDIRECTED);
            }
        }
        _ => text::send_player(&player, msg::TELEPORT_INTO_JAR),
    }
}

/// Corrective guard (plan 07 D1 fallback): a player arrived in a jar without a permitted
/// teleport and without a session. Applies the "into a jar" rule after the fact.
pub async fn correct_foreign_arrival(server: &Server, pid: PlayerId, jar: JarId) {
    let Some(player) = server.get_player_by_uuid(state::uuid_from_player_id(pid)) else {
        return;
    };
    state::with_sessions(|s| {
        s.remove(pid);
    });
    let yaw = player.get_yaw();
    let pitch = player.get_pitch();
    warn!("player {pid} arrived in jar {jar} without a permitted teleport; applying the guard after the fact");
    let rec = state::with_repo(|r| r.by_id(jar).cloned()).flatten();
    let anchor = rec.and_then(|r| carrier::real_world_anchor(server, &r));
    match anchor {
        Some(a) if a.world != world::world_name() => {
            if policy::teleport(server, &player, &a.world, a.pos, yaw, pitch).await {
                text::send_player(&player, msg::TELEPORT_REDIRECTED);
            }
        }
        _ => {
            send_to_default_spawn(server, &player).await;
            text::send_player(&player, msg::TELEPORT_INTO_JAR);
        }
    }
}

/// Corrective guard for "a player with a confirmed session was found outside the interior world
/// without a permitted exit": brings them back where they were.
pub async fn correct_illegal_exit(server: &Server, pid: PlayerId, jar: JarId, pos: [f64; 3], yaw: f32, pitch: f32) {
    let Some(player) = server.get_player_by_uuid(state::uuid_from_player_id(pid)) else {
        return;
    };
    warn!("player {pid} left jar {jar} without a permitted teleport; bringing them back");
    let now = state::current_tick();
    state::with_sessions(|s| {
        s.insert(
            pid,
            wiaj_core::sessions::Session {
                jar,
                pos,
                yaw,
                pitch,
                pending_until: Some(now.saturating_add(100)),
            },
        );
    });
    if policy::teleport(server, &player, &world::world_name(), pos, yaw, pitch).await {
        text::send_player(&player, msg::TELEPORT_OUT_OF_JAR);
    }
}

/// Plan 07 E: moves a player found in the interior world outside every jar to the default
/// world's spawn with [`msg::OUTSIDE_ANY_JAR`].
pub async fn return_stray(server: &Server, pid: PlayerId) {
    let Some(player) = server.get_player_by_uuid(state::uuid_from_player_id(pid)) else {
        return;
    };
    send_to_default_spawn(server, &player).await;
    text::send_player(&player, msg::OUTSIDE_ANY_JAR);
}

async fn send_to_default_spawn(server: &Server, player: &Player) -> bool {
    match service::default_world_spawn(server) {
        Some((w, p, yaw, pitch)) => policy::teleport(server, player, &w, p, yaw, pitch).await,
        None => false,
    }
}

// ---------------------------------------------------------------------------------------------
// D2 — respawn and death
// ---------------------------------------------------------------------------------------------

fn is_respawning(pid: PlayerId) -> bool {
    let now = state::current_tick();
    state::with_isolation(|i| i.respawning.get(&pid).is_some_and(|(until, _)| *until > now)).unwrap_or(false)
}

/// Where a player who died in `jar` respawns: the saved bed point when it is still inside the
/// jar, else the jar's entry location (spec03 §A.18 steps 5-6). Returns `(pos, yaw, pitch)`.
///
/// Plan 17: a point that was built over moves to the nearest free spot of the room (both callers
/// get the same answer, so the corrective check compares like with like).
fn respawn_target(server: &Server, jar: JarId, yaw: f32, pitch: f32) -> Option<([f64; 3], f32, f32)> {
    let layout = world::active_layout();
    let (rec, target) = state::with_repo(|r| {
        let rec = r.by_id(jar)?;
        let geo = CellGeo::from_record_with_layout(rec, layout.stride, layout.gap, layout.base_y);
        if let Some(point) = rec.respawn()
            && geo.contains(point.x(), point.y(), point.z())
        {
            return Some((rec.clone(), (point.position(), point.yaw(), 0.0)));
        }
        let e = geo.entry_location(DoorInfo::from_record(rec), yaw, pitch);
        Some((rec.clone(), ([e[0], e[1], e[2]], e[3] as f32, e[4] as f32)))
    })
    .flatten()?;
    let pos = interior::arrival::in_jar(server, &rec, target.0, &wiaj_core::arrival::Body::PLAYER).or_intended(target.0);
    Some((pos, target.1, target.2))
}

struct RespawnHandler;

impl EventHandler<PlayerSpawnLocationEvent> for RespawnHandler {
    async fn handle(&self, server: Server, wiaj_event: pumpkin_plugin_api::events::EventRef<'_, PlayerSpawnLocationEvent>) {
        let Ok(mut event) = wiaj_event.get() else { return };
        let wiaj_out: PlayerSpawnLocationEvent = async move {
        let pid = pid_of(&event.player);
        // §A.18 step 1: always consumed, even when the feature is disabled.
        let Some(jar) = state::with_isolation(|i| i.death_jars.remove(&pid)).flatten() else {
            return event;
        };
        let until = state::current_tick().saturating_add(RESPAWN_MARKER_TICKS);
        let enabled = state::config().isolation.respawns;
        let target = if enabled {
            respawn_target(&server, jar, event.player.get_yaw(), event.player.get_pitch())
        } else {
            None
        };
        match target {
            Some((pos, _, _)) => {
                event.spawn_pos = (pos[0], pos[1], pos[2]);
                state::with_isolation(|i| {
                    i.respawning.insert(pid, (until, Some(jar)));
                });
                debug!("respawn of {pid} redirected into jar {jar} at {pos:?}");
            }
            None => {
                // Vanilla respawn on Pumpkin stays in the interior world: leave it afterwards.
                state::with_isolation(|i| {
                    i.respawning.insert(pid, (until, None));
                });
            }
        }
        event
    }
        .await;
        let _ = wiaj_event.set(wiaj_out);
    }
}

impl EventHandler<PlayerRespawnEvent> for RespawnHandler {
    async fn handle(&self, _server: Server, wiaj_event: pumpkin_plugin_api::events::EventRef<'_, PlayerRespawnEvent>) {
        let Ok(event) = wiaj_event.get() else { return };
        let wiaj_out: PlayerRespawnEvent = async move {
        let pid = pid_of(&event.player);
        hooks::preview::prepare_player_transition(pid);
        let marker = state::with_isolation(|i| i.respawning.get(&pid).copied()).flatten();
        if let Some((_, jar)) = marker {
            tick::run_later(1, Job::RespawnInsideJar { player: pid, jar });
        } else if let Some(j) = interior::session_jar(pid) {
            // §A.12: `refreshAfterTransition(player, death position, respawn location)`.
            tick::run_later(1, Job::AfterTransition { player: pid, jars: vec![j] });
        }
        event
    }
        .await;
        let _ = wiaj_event.set(wiaj_out);
    }
}

/// `Job::RespawnInsideJar`: verifies the respawn and corrects it (plan 07 D2).
pub async fn run_respawn_inside_jar(server: &Server, pid: PlayerId, jar: Option<JarId>) {
    state::with_isolation(|i| {
        i.respawning.remove(&pid);
    });
    let Some(player) = server.get_player_by_uuid(state::uuid_from_player_id(pid)) else {
        return;
    };
    let in_interior = crate::worlds::key_of(&player.get_world()) == world::world_name();
    let Some(jar_id) = jar else {
        // Respawns disabled (or the jar is gone): never keep a player in the shared void.
        if in_interior {
            interior::forget(&player);
            send_to_default_spawn(server, &player).await;
        }
        return;
    };
    let yaw = player.get_yaw();
    let pitch = player.get_pitch();
    let Some((target, tyaw, tpitch)) = respawn_target(server, jar_id, yaw, pitch) else {
        if in_interior {
            interior::forget(&player);
            send_to_default_spawn(server, &player).await;
        }
        return;
    };
    let pos = player.get_position();
    let near = in_interior
        && (pos.0 - target[0]).abs() <= RESPAWN_TOLERANCE
        && (pos.1 - target[1]).abs() <= RESPAWN_TOLERANCE
        && (pos.2 - target[2]).abs() <= RESPAWN_TOLERANCE;
    let now = state::current_tick();
    state::with_sessions(|s| {
        s.insert(
            pid,
            wiaj_core::sessions::Session {
                jar: jar_id,
                pos: target,
                yaw: tyaw,
                pitch: tpitch,
                pending_until: Some(now.saturating_add(100)),
            },
        );
    });
    if !near {
        debug!("respawn of {pid}: corrective teleport into jar {jar_id} -> {target:?}");
        policy::teleport_exact(server, &player, &world::world_name(), target, tyaw, tpitch).await;
    }
    lore::request_refresh(jar_id);
}

struct DeathHandler;

impl EventHandler<PlayerDeathEvent> for DeathHandler {
    async fn handle(&self, server: Server, wiaj_event: pumpkin_plugin_api::events::EventRef<'_, PlayerDeathEvent>) {
        let Ok(event) = wiaj_event.get() else { return };
        let wiaj_out: PlayerDeathEvent = async move {
        let pid = pid_of(&event.player);
        // Plan 17: a death on a trip counts as a death inside the jar (the session is still
        // there); the trip is over.
        interior::trip::arrived(pid);
        // §A.17: the session id, else the jar containing the death position.
        let mut jar = interior::session_jar(pid);
        if jar.is_none() && crate::worlds::key_of(&event.player.get_world()) == world::world_name() {
            let p = event.player.get_position();
            jar = service::jar_id_at([p.0, p.1, p.2]);
        }
        if let Some(j) = jar {
            state::with_isolation(|i| {
                i.death_jars.insert(pid, j);
            });
            lore::request_refresh(j);
        }
        carrier::on_death(&event.player);
        // Whatever the carrier carried is on the ground now: nobody follows a dead player.
        crate::spectator::carrier_died(&server, pid).await;
        event
    }
        .await;
        let _ = wiaj_event.set(wiaj_out);
    }
}

// ---------------------------------------------------------------------------------------------
// §A.16 gamemode, §A.27 drop, pickup, §A.26 click tracking
// ---------------------------------------------------------------------------------------------

struct GamemodeHandler;

impl EventHandler<PlayerGamemodeChangeEvent> for GamemodeHandler {
    async fn handle(&self, _server: Server, wiaj_event: pumpkin_plugin_api::events::EventRef<'_, PlayerGamemodeChangeEvent>) {
        let Ok(event) = wiaj_event.get() else { return };
        let wiaj_out: PlayerGamemodeChangeEvent = async move {
        // A player in spectator mode is never mirrored (plan 17 phase 5).
        crate::preview::mirrors::note_spectator(
            pid_of(&event.player),
            matches!(event.new_gamemode, pumpkin_plugin_api::common::GameMode::Spectator),
        );
        // Spectators are hidden from the lore: recompute once the mode actually changed.
        if let Some(jar) = interior::session_jar(pid_of(&event.player)) {
            tick::run_later(1, Job::RefreshLore(jar));
        }
        event
    }
        .await;
        let _ = wiaj_event.set(wiaj_out);
    }
}

struct TrackHandler;

impl EventHandler<PlayerDropItemEvent> for TrackHandler {
    async fn handle(&self, server: Server, wiaj_event: pumpkin_plugin_api::events::EventRef<'_, PlayerDropItemEvent>) {
        let Ok(event) = wiaj_event.get() else { return };
        let wiaj_out: PlayerDropItemEvent = async move {
        // The event fires **before** the item leaves the hand (`Player::drop_held_item`), so the
        // stack can still be read; it carries only the item name.
        let key = event.item_name.strip_prefix("minecraft:").unwrap_or(&event.item_name);
        let jar_key = item_codec::JAR_MATERIAL.strip_prefix("minecraft:").unwrap_or(item_codec::JAR_MATERIAL);
        if key != jar_key || event.cancelled {
            return event;
        }
        if let Some(stack) = event.player.get_item_in_hand(Hand::Right)
            && let Some(id) = items::jar_id(&stack).await
        {
            carrier::on_drop_by_player(&server, &event.player, id).await;
        }
        event
    }
        .await;
        let _ = wiaj_event.set(wiaj_out);
    }
}

impl EventHandler<EntityPickupItemEvent> for TrackHandler {
    async fn handle(&self, _server: Server, wiaj_event: pumpkin_plugin_api::events::EventRef<'_, EntityPickupItemEvent>) {
        let Ok(event) = wiaj_event.get() else { return };
        let wiaj_out: EntityPickupItemEvent = async move {
        // Only worth a scan while some jar lies on the ground; the picker is mapped from its
        // entity id without a host call. The item is already in the inventory at this point.
        if event.cancelled || !state::with_repo(|r| r.has_item_entity_sightings()).unwrap_or(false) {
            return event;
        }
        if let Some(pid) = carrier::player_of_entity(event.entity_id) {
            carrier::request_scan(pid, ScanHint::default());
        }
        event
    }
        .await;
        let _ = wiaj_event.set(wiaj_out);
    }
}

impl EventHandler<InventoryClickEvent> for TrackHandler {
    async fn handle(&self, server: Server, wiaj_event: pumpkin_plugin_api::events::EventRef<'_, InventoryClickEvent>) {
        let Ok(event) = wiaj_event.get() else { return };
        let wiaj_out: InventoryClickEvent = async move {
        let clicked = items::jar_id_opt(event.clicked_item.as_ref()).await;
        let cursor = items::jar_id_opt(event.cursor.as_ref()).await;
        if clicked.is_none() && cursor.is_none() {
            return event;
        }
        let pid = pid_of(&event.player);
        // Dropping out of an inventory screen: drop key on the slot, or a click outside.
        let dropped = match event.click_type {
            ClickType::Drop | ClickType::ControlDrop => clicked,
            _ if event.slot == -999 => cursor,
            _ => None,
        };
        if let Some(jar) = dropped {
            carrier::on_drop_by_player(&server, &event.player, jar).await;
            return event;
        }
        let jars: Vec<JarId> = clicked.into_iter().chain(cursor).collect();
        carrier::request_scan(
            pid,
            ScanHint {
                jars,
                container_open: event.window_type.is_some(),
            },
        );
        event
    }
        .await;
        let _ = wiaj_event.set(wiaj_out);
    }
}

// ---------------------------------------------------------------------------------------------
// D6 — join / quit
// ---------------------------------------------------------------------------------------------

struct SessionHandler;

impl EventHandler<PlayerJoinEvent> for SessionHandler {
    async fn handle(&self, _server: Server, wiaj_event: pumpkin_plugin_api::events::EventRef<'_, PlayerJoinEvent>) {
        let Ok(event) = wiaj_event.get() else { return };
        let wiaj_out: PlayerJoinEvent = async move {
        // §A.9: the lore refresh and the session restore are done by `interior::service`; this
        // adds the entity-id map and a first location scan of the joining player.
        carrier::register_entity(&event.player);
        let pid = pid_of(&event.player);
        if hooks::spectator::has_recovery(pid) {
            return event;
        }
        carrier::request_scan(pid, ScanHint::default());
        event
    }
        .await;
        let _ = wiaj_event.set(wiaj_out);
    }
}

impl EventHandler<PlayerLeaveEvent> for SessionHandler {
    async fn handle(&self, server: Server, wiaj_event: pumpkin_plugin_api::events::EventRef<'_, PlayerLeaveEvent>) {
        let Ok(event) = wiaj_event.get() else { return };
        let wiaj_out: PlayerLeaveEvent = async move {
        // §A.8 in order: deathJars.remove, previous = sessionId, spectators.onQuit,
        // interiors.forget (the session is kept for the rejoin restore, plan 03 C7),
        // previews.forget, itemLore.refresh(previous).
        let pid = pid_of(&event.player);
        state::with_isolation(|i| {
            i.death_jars.remove(&pid);
            i.respawning.remove(&pid);
            i.outside.remove(&pid);
            i.seen_inside.remove(&pid);
            i.void_rescues.remove(&pid);
        });
        let previous = interior::session_jar(pid);
        hooks::spectator::on_quit(&server, pid).await;
        hooks::preview::forget(pid);
        crate::preview::mirrors::forget_player(pid);
        // Plan 17: the session is kept for the rejoin restore, the trip is over.
        interior::trip::arrived(pid);
        transfer::players::forget_player(pid);
        carrier::forget_player(pid);
        if let Some(jar) = previous {
            lore::request_refresh(jar);
        }
        event
    }
        .await;
        let _ = wiaj_event.set(wiaj_out);
    }
}

// ---------------------------------------------------------------------------------------------
// D3 — bed inside a jar (called from the interact handler)
// ---------------------------------------------------------------------------------------------

/// `onBedInsideJar` (spec03 §A.19). Returns `Some(cancel)` when the click was handled here.
///
/// The caller has checked that the clicked block name ends in `_bed` and has already
/// de-duplicated per `(player, tick)`.
pub fn bed_click(player: &Player, pos: [i32; 3]) -> Option<bool> {
    if !state::config().isolation.respawns {
        return None;
    }
    if crate::worlds::key_of(&player.get_world()) != world::world_name() {
        return None;
    }
    let jar = service::jar_id_at_block(pos)?;
    let point = RespawnPoint::new(
        f64::from(pos[0]) + 0.5,
        f64::from(pos[1]) + 0.5625,
        f64::from(pos[2]) + 0.5,
        player.get_yaw(),
    );
    state::with_repo(|r| r.set_respawn(jar, point));
    text::send_player(player, msg::RESPAWN_POINT_SET);
    debug!("respawn point of jar {jar} set to {point:?}");
    Some(true)
}

/// `Job::AfterTransition` (spec03 §A.28 `refreshAfterTransition`, next tick): syncs the session
/// and refreshes the lore of every affected jar.
pub fn run_after_transition(server: &Server, pid: PlayerId, jars: &[JarId]) {
    let Some(player) = server.get_player_by_uuid(state::uuid_from_player_id(pid)) else {
        lore::request_refresh_many(&jars.iter().map(|j| Some(*j)).collect::<Vec<_>>());
        return;
    };
    // A respawn or world change gave the client a new level (clear weather): re-apply at once.
    interior::environment::invalidate(pid);
    let current = interior::sync_player_now(server, &player).map(|j| j.id());
    let mut ids: Vec<Option<JarId>> = jars.iter().map(|j| Some(*j)).collect();
    ids.push(current);
    ids.push(interior::session_jar(pid));
    lore::request_refresh_many(&ids);
}
