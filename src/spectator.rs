//! Spectator service (Plan 11, spec03 Part C, `SpectatorService.java`).
//!
//! Two plugin-driven spectator kinds, both with a persisted return point (`spectators.json`) that
//! is on disk **before** the player's game mode or position changes:
//!
//! * `FOLLOW_CARRIER` ([`try_start`], §C.3): a player inside a **carried** jar right-clicks the
//!   exit wall and becomes a spectator locked onto the player carrying the jar. Sneaking returns.
//! * `INSPECT_JAR` ([`inspect`], §C.4): shift-right-clicking a jar item in one's own inventory
//!   lets the player fly around inside that jar; flying out of the assembly bounds returns.
//!
//! # Host facts this module relies on (verified in `.reference/pumpkin-master`)
//!
//! * **Camera.** `Player::set_camera_entity_id(id)` stores `camera_target_id` and sends
//!   `CSetCamera` (`pumpkin-core/src/entity/player.rs:4240`). While the target is in the player's
//!   own world the host moves the spectator to it **every tick** (`player.rs:3487-3510`); when
//!   the target is in another world (or gone) the host resets the camera and sends
//!   `CSetCamera(self)`. Leaving spectator mode clears the camera (`player.rs:6207`). Sneak input
//!   clears it too (`entity/player/client_move.rs:75-79`). So the lock is the host camera plus
//!   [`tick`] re-sending the packet every tick (Java `lockCamera`) and repairing a world mismatch
//!   with a plugin teleport; no tick-follow teleport is needed.
//! * **Sneak.** `PlayerToggleSneakEvent` fires for spectators (`client_move.rs:60-93`; the
//!   handler runs *before* the host applies the new state) and a cancel skips the `'after`
//!   block: sneak detection is event based, see [`SneakHandler`].
//! * **Game mode.** `Player::set_gamemode` returns `false` when the mode is unchanged or a
//!   `PlayerGamemodeChangeEvent` handler cancelled it; the result is checked through
//!   `get_gamemode`.
//! * **Teleports** are detached across worlds (`policy::teleport`): the player is not moved yet
//!   when the call returns, so everything that depends on the arrival is done by the tick.
//!
//! # Cost
//!
//! [`tick`] returns after one `is_empty` check (no host call) while nobody spectates and costs at
//! most 4 host calls per active spectator per tick (player handle, game mode, camera id,
//! `set_camera_entity_id`; an inspector: handle, position, world name). The check "the carrier
//! still holds the jar" is not made per tick: the carrier's inventory is scanned by
//! `carrier` on every relevant click / drop / pickup and every 20 ticks (the tick requests
//! that scan), and the scan result is handed to [`on_carrier_scanned`].

use std::collections::HashSet;

use pumpkin_plugin_api::common::{ClickType, GameMode as ApiGameMode};
use pumpkin_plugin_api::events::{
    EventHandler, EventPriority, InventoryClickEvent, PlayerToggleSneakEvent,
};
use pumpkin_plugin_api::{Context, Player, Server};
use tracing::{debug, warn};
use wiaj_core::ids::{JarId, PlayerId};
use wiaj_core::interior_geo::{CellGeo, DoorInfo};
use wiaj_core::item_codec;
use wiaj_core::record::JarRecord;
use wiaj_core::sessions::Session;
use wiaj_core::spectator_logic::{
    CameraState, INSPECT_GRACE_TICKS, ReturnMessage, TickGate, cell_to_absolute, classify_camera,
    pick_carrier, relative_to_cell, restores_inside_jar, retry_due, return_message, tick_gate,
};
use wiaj_core::spectator_recovery::{GameMode, Kind, SpectatorRecovery};

use crate::carrier::{self, ScanHint};
use crate::interior::{self, policy, service, world};
use crate::permissions::{self, perm};
use crate::preview::mirrors;
use crate::state::{self, RestoreRetry};
use crate::text::{self, msg};
use crate::tick::{self, Budget, Job};
use crate::transfer::slot;
use crate::{hooks, items, lore};

/// Result of [`try_start`] / [`inspect`] (Java `SpectatorService.StartResult`).
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum SpectatorStart {
    /// The spectator session started.
    Started,
    /// Not possible right now (jar placed / unknown, already spectating, no space, save failed…).
    Unavailable,
    /// Nobody (else) holds the jar.
    NoCarrier,
}

/// Slots read to answer "does the inventory contain the jar": storage `0..36`, armor `36..40`
/// and the off hand `40` (Java `getContents()`).
const PLAYER_SLOTS: u8 = 41;
/// Off-hand slot of the player inventory.
const OFFHAND_SLOT: u8 = 40;
/// Pending window of a session created ahead of a teleport (same as `interior::enter`).
const PENDING_SESSION_TICKS: u64 = 100;
/// Ticks between the carrier inventory scans requested for active followers.
const CARRIER_CHECK_TICKS: u64 = 20;
/// Minimum ticks between two world-mismatch repairs of one follower.
const REPAIR_INTERVAL_TICKS: u64 = 5;
/// Ticks an inspector may stay outside the interior world before the entry is declared failed
/// (the entry teleport is detached and may take a moment).
const INSPECT_ENTRY_WAIT_TICKS: u64 = 100;

// ---------------------------------------------------------------------------------------------
// Queries (pure, no host call)
// ---------------------------------------------------------------------------------------------

/// `hasRecovery(player)` (spec03 §C.2).
#[must_use]
pub fn has_recovery(pid: PlayerId) -> bool {
    state::with_spectators(|s| s.recoveries.contains_key(&pid)).unwrap_or(false)
}

/// Whether the spectator tick drives `pid` right now (Java `active`).
#[must_use]
pub fn is_active(pid: PlayerId) -> bool {
    state::with_spectators(|s| s.active.contains(&pid)).unwrap_or(false)
}

/// `shiftReturns(player)` (spec03 §C.2): a recovery of kind `FOLLOW_CARRIER`.
#[must_use]
pub fn shift_returns(pid: PlayerId) -> bool {
    state::with_spectators(|s| {
        s.recoveries
            .get(&pid)
            .is_some_and(|r| r.kind() == Kind::FollowCarrier)
    })
    .unwrap_or(false)
}

/// Every player with a recovery (empty, unallocated, most of the time): the session sync, the
/// walk-through and the mirrors leave these players alone.
#[must_use]
pub fn recovery_ids() -> Vec<PlayerId> {
    state::with_spectators(|s| {
        if s.recoveries.is_empty() {
            Vec::new()
        } else {
            s.recoveries.keys().copied().collect()
        }
    })
    .unwrap_or_default()
}

fn pid_of(player: &Player) -> PlayerId {
    state::player_id_from_uuid(player.get_id())
}

fn player_by_id(server: &Server, pid: PlayerId) -> Option<Player> {
    server.get_player_by_uuid(state::uuid_from_player_id(pid))
}

fn jar_of(id: JarId) -> Option<JarRecord> {
    state::with_repo(|r| r.by_id(id).cloned()).flatten()
}

fn geo_of(jar: &JarRecord) -> CellGeo {
    let layout = world::active_layout();
    CellGeo::from_record_with_layout(jar, layout.stride, layout.gap, layout.base_y)
}

fn core_mode(mode: ApiGameMode) -> GameMode {
    match mode {
        ApiGameMode::Survival => GameMode::Survival,
        ApiGameMode::Creative => GameMode::Creative,
        ApiGameMode::Adventure => GameMode::Adventure,
        ApiGameMode::Spectator => GameMode::Spectator,
    }
}

fn api_mode(mode: GameMode) -> ApiGameMode {
    match mode {
        GameMode::Survival => ApiGameMode::Survival,
        GameMode::Creative => ApiGameMode::Creative,
        GameMode::Adventure => ApiGameMode::Adventure,
        GameMode::Spectator => ApiGameMode::Spectator,
    }
}

/// `interiors.ensureBuilt(jar)` (cells are generator-built): the interior world is ready and the
/// jar is not being combined / detached.
fn ensure_built(jar: JarId) -> bool {
    interior::ready() && !hooks::is_reserved(jar)
}

/// Sets `mode` and verifies it took effect (`set_gamemode` is `false` when nothing changed or a
/// handler cancelled the change).
async fn set_mode(player: &Player, mode: GameMode) -> bool {
    player.set_gamemode(api_mode(mode)).await;
    core_mode(player.get_gamemode()) == mode
}

fn fallback_of(server: &Server, jar: &JarRecord) -> Option<(String, [f64; 3])> {
    carrier::fallback_outside(server, jar).map(|a| (a.world, a.pos))
}

// ---------------------------------------------------------------------------------------------
// Persistence
// ---------------------------------------------------------------------------------------------

/// Writes `spectators.json` synchronously. `false` = it could not be written (logged).
fn save() -> bool {
    crate::storage::save_spectators().is_ok()
}

/// Stores `recovery` and persists it **before** anything else changes (spec03 §C.3 step 5,
/// §C.4 step 5). On a failed save the entry is removed again and `false` is returned.
fn commit_recovery(pid: PlayerId, recovery: SpectatorRecovery) -> bool {
    let previous = state::with_spectators(|s| s.recoveries.insert(pid, recovery)).flatten();
    crate::voice::mark_dirty();
    if save() {
        return true;
    }
    state::with_spectators(|s| match previous {
        Some(old) => {
            s.recoveries.insert(pid, old);
        }
        None => {
            s.recoveries.remove(&pid);
        }
    });
    false
}

/// Loads state after `spectators.json` was read: players that are already online (plugin reload)
/// are restored by the tick (Java `start()`: an online player without an `active` entry is
/// restored).
pub fn on_load(server: &Server) {
    let pending: Vec<PlayerId> = recovery_ids();
    if pending.is_empty() {
        return;
    }
    let now = state::current_tick();
    for player in server.get_all_players() {
        let pid = pid_of(&player);
        if pending.contains(&pid) {
            state::with_spectators(|s| {
                s.restoring.insert(pid, RestoreRetry { attempts: 0, last: now });
            });
        }
    }
}

// ---------------------------------------------------------------------------------------------
// Carrier and inventory
// ---------------------------------------------------------------------------------------------

/// Whether `player`'s inventory (main, armor, off hand; not the cursor, not the ender chest)
/// holds the jar item `jar` (Java `contains(player, jarId)`).
async fn inventory_has_jar(player: &Player, jar: JarId) -> bool {
    for slot in 0..PLAYER_SLOTS {
        if let Some(stack) = player.get_inventory_item(slot)
            && items::jar_id(&stack).await == Some(jar)
        {
            return true;
        }
    }
    false
}

/// `findCarrier(jarId, spectatorId)` (spec03 §C.3 step 2): the online player other than the
/// spectator that holds the jar, smallest UUID string first.
///
/// Runs on a player's click (rare); each player is pre-filtered with one `contains_item(glass)`
/// call so only holders of glass pay for the slot scan.
async fn find_carrier(server: &Server, jar: JarId, spectator: PlayerId) -> Option<PlayerId> {
    let material = item_codec::JAR_MATERIAL
        .strip_prefix("minecraft:")
        .unwrap_or(item_codec::JAR_MATERIAL);
    let mut holders: Vec<PlayerId> = Vec::new();
    for p in server.get_all_players() {
        let id = pid_of(&p);
        if id == spectator {
            continue;
        }
        let maybe = p.get_inventory().as_inventory().contains_item(material)
            || p.get_inventory_item(OFFHAND_SLOT).is_some();
        if maybe && inventory_has_jar(&p, jar).await {
            holders.push(id);
        }
    }
    pick_carrier(spectator, holders)
}

// ---------------------------------------------------------------------------------------------
// Session bookkeeping around teleports
// ---------------------------------------------------------------------------------------------

/// Gives `pid` a pending session in `jar` ahead of a teleport into it (like `interior::enter`),
/// so the 5-tick session sync neither drops it nor treats the arrival as a foreign move.
fn set_pending_session(pid: PlayerId, jar: JarId, pos: [f64; 3], yaw: f32, pitch: f32) {
    let now = state::current_tick();
    let previous = state::with_sessions(|s| {
        let prev = s.get(pid).map(|x| x.jar);
        s.mark_online(pid);
        s.insert(
            pid,
            Session {
                jar,
                pos,
                yaw,
                pitch,
                pending_until: Some(now.saturating_add(PENDING_SESSION_TICKS)),
            },
        );
        prev
    })
    .flatten();
    lore::request_refresh_many(&[previous, Some(jar)]);
}

/// Drops the player's interior session when they leave the interior (Java: the `syncSession`
/// that follows the teleport), and finalizes the jar's snapshot when they were its last
/// occupant (as `interior::exit` does).
fn leave_session(server: &Server, player: &Player, pid: PlayerId) {
    let previous = interior::session_jar(pid);
    interior::forget(player);
    if let Some(jar) = previous
        && let Some(cell) = state::with_repo(|r| r.by_id(jar).map(JarRecord::cell)).flatten()
    {
        service::maybe_finalize_if_empty(server, jar, cell);
    }
}

fn clear_runtime(pid: PlayerId) {
    state::with_spectators(|s| {
        s.active.remove(&pid);
        s.validation_after.remove(&pid);
        s.eids.remove(&pid);
        s.restoring.remove(&pid);
        s.sneak_pending.remove(&pid);
        s.last_repair.remove(&pid);
    });
}

// ---------------------------------------------------------------------------------------------
// C.3 tryStart — follow the carrier
// ---------------------------------------------------------------------------------------------

/// `tryStart(player, jar)` (spec03 §C.3, steps 1-12).
pub async fn try_start(server: &Server, player: &Player, jar: &JarRecord) -> SpectatorStart {
    let pid = pid_of(player);
    // 1.
    if jar.placed()
        || has_recovery(pid)
        || matches!(player.get_gamemode(), ApiGameMode::Spectator)
    {
        return SpectatorStart::Unavailable;
    }
    // 2.
    let Some(carrier_id) = find_carrier(server, jar.id(), pid).await else {
        return SpectatorStart::NoCarrier;
    };
    let Some(carrier_player) = player_by_id(server, carrier_id) else {
        return SpectatorStart::NoCarrier;
    };
    // 3.
    let pos = player.get_position();
    let (yaw, pitch) = (player.get_yaw(), player.get_pitch());
    let geo = geo_of(jar);
    let rel = relative_to_cell([pos.0, pos.1, pos.2], geo.min);
    let Some((fallback_world, fallback_pos)) = fallback_of(server, jar) else {
        return SpectatorStart::Unavailable;
    };
    let mode = core_mode(player.get_gamemode());
    // 4.
    let Ok(recovery) = SpectatorRecovery::new(
        Kind::FollowCarrier,
        Some(jar.id()),
        Some(carrier_id),
        mode,
        rel[0],
        rel[1],
        rel[2],
        yaw,
        pitch,
        fallback_world,
        fallback_pos[0],
        fallback_pos[1],
        fallback_pos[2],
    ) else {
        return SpectatorStart::Unavailable;
    };
    // 5. Persisted before any state change.
    if !commit_recovery(pid, recovery) {
        text::send_player(player, msg::SPECTATOR_RETURN_NOT_SAVED);
        return SpectatorStart::Unavailable;
    }
    // 6.
    let own_eid = player.as_entity().get_id();
    let carrier_eid = carrier_player.as_entity().get_id();
    state::with_spectators(|s| {
        s.active.insert(pid);
        s.eids.insert(pid, (own_eid, carrier_eid));
    });
    // 7. The sleeping stand-in marks the body.
    mirrors::sleep_inside(server, pid, &player.get_name(), jar.id(), [pos.0, pos.1, pos.2], yaw).await;
    // 8.
    if !set_mode(player, GameMode::Spectator).await {
        warn!("could not switch {} to spectator mode; the follow session is cancelled", player.get_name());
        restore_player(server, pid).await;
        return SpectatorStart::Unavailable;
    }
    // 9.
    let cpos = carrier_player.get_position();
    let cworld = crate::worlds::key_of(&carrier_player.get_world());
    if !policy::teleport(
        server,
        player,
        &cworld,
        [cpos.0, cpos.1, cpos.2],
        carrier_player.get_yaw(),
        carrier_player.get_pitch(),
    ).await {
        restore_player(server, pid).await;
        return SpectatorStart::Unavailable;
    }
    leave_session(server, player, pid);
    // 10. A game-mode change and a camera latch in the same tick are dropped by the client.
    tick::run_later(1, Job::SpectatorLatch(pid));
    // 11.
    text::send_player(player, msg::SPECTATOR_FOLLOW_STARTED);
    debug!("{} follows {carrier_id} through jar {}", player.get_name(), jar.id());
    SpectatorStart::Started
}

/// `Job::SpectatorLatch` (§C.3 step 10): one tick after the game-mode switch, if the spectator is
/// still active and online and the carrier is online, latch the camera onto the carrier.
pub fn run_latch(server: &Server, pid: PlayerId) {
    let Some(carrier_id) = state::with_spectators(|s| {
        if !s.active.contains(&pid) {
            return None;
        }
        s.recoveries.get(&pid).and_then(SpectatorRecovery::carrier_id)
    })
    .flatten() else {
        return;
    };
    let (Some(player), Some(carrier_player)) = (player_by_id(server, pid), player_by_id(server, carrier_id))
    else {
        return;
    };
    if core_mode(player.get_gamemode()) != GameMode::Spectator {
        return;
    }
    let own = player.as_entity().get_id();
    let eid = carrier_player.as_entity().get_id();
    state::with_spectators(|s| {
        s.eids.insert(pid, (own, eid));
    });
    player.set_camera_entity_id(eid);
}

// ---------------------------------------------------------------------------------------------
// C.4 inspect — inspect the own jar item
// ---------------------------------------------------------------------------------------------

/// `inspect(player, jar)` (spec03 §C.4, steps 1-12).
pub async fn inspect(server: &Server, player: &Player, jar: &JarRecord) -> SpectatorStart {
    let pid = pid_of(player);
    // 1.
    if jar.placed()
        || has_recovery(pid)
        || matches!(player.get_gamemode(), ApiGameMode::Spectator)
    {
        return SpectatorStart::Unavailable;
    }
    // 2.
    if !inventory_has_jar(player, jar.id()).await {
        return SpectatorStart::NoCarrier;
    }
    // 3.
    if !ensure_built(jar.id()) {
        return SpectatorStart::Unavailable;
    }
    // 4.
    let body = player.get_position();
    let (yaw, pitch) = (player.get_yaw(), player.get_pitch());
    let body_world = crate::worlds::key_of(&player.get_world());
    let mode = core_mode(player.get_gamemode());
    let Ok(recovery) = SpectatorRecovery::new(
        Kind::InspectJar,
        Some(jar.id()),
        Some(pid),
        mode,
        0.0,
        0.0,
        0.0,
        yaw,
        pitch,
        body_world.clone(),
        body.0,
        body.1,
        body.2,
    ) else {
        return SpectatorStart::Unavailable;
    };
    // 5. Persisted before any state change.
    if !commit_recovery(pid, recovery) {
        text::send_player(player, msg::SPECTATOR_RETURN_NOT_SAVED);
        return SpectatorStart::Unavailable;
    }
    // 6.
    let now = state::current_tick();
    state::with_spectators(|s| {
        s.active.insert(pid);
        s.validation_after.insert(pid, now.saturating_add(INSPECT_GRACE_TICKS));
    });
    // 7.
    mirrors::sleep_outside(server, pid, &player.get_name(), &body_world, [body.0, body.1, body.2], yaw).await;
    // 8.
    if !set_mode(player, GameMode::Spectator).await {
        warn!("could not switch {} to spectator mode; the inspection is cancelled", player.get_name());
        restore_player(server, pid).await;
        return SpectatorStart::Unavailable;
    }
    // 9.
    let geo = geo_of(jar);
    // Plan 19: the outside yaw turned into the interior frame.
    let entry = geo.entry_location(DoorInfo::interior(jar), jar.rotation().inverse().apply_yaw(yaw), pitch);
    if !geo.contains_assembly_bounds(entry[0], entry[1], entry[2]) {
        restore_player(server, pid).await;
        return SpectatorStart::Unavailable;
    }
    let entry_pos = [entry[0], entry[1], entry[2]];
    set_pending_session(pid, jar.id(), entry_pos, entry[3] as f32, entry[4] as f32);
    if !policy::teleport(
        server,
        player,
        &world::world_name(),
        entry_pos,
        entry[3] as f32,
        entry[4] as f32,
    ).await {
        restore_player(server, pid).await;
        return SpectatorStart::Unavailable;
    }
    // 10. `setSpectatorTarget(null)`.
    player.reset_camera();
    // 11.
    text::send_player(player, msg::SPECTATOR_INSPECT_STARTED);
    debug!("{} inspects jar {}", player.get_name(), jar.id());
    SpectatorStart::Started
}

/// The trigger of §A.26 step 3: a shift-right click on a jar item in the player's own inventory.
/// Returns `true` when the click was consumed (the caller cancels it).
pub async fn on_inventory_click(event: &InventoryClickEvent) -> bool {
    if !matches!(event.click_type, ClickType::ShiftRight) || event.window_type.is_some() {
        return false;
    }
    let Some(hover) = slot::window_to_player_slot(event.slot) else {
        return false;
    };
    // `clicked_item` is `None` when the host reports the click through its out-of-sync path.
    let id = match event.clicked_item.as_ref() {
        Some(stack) => items::jar_id(stack).await,
        None => items::jar_id_opt(event.player.get_inventory_item(hover).as_ref()).await,
    };
    let Some(id) = id else {
        return false;
    };
    // 3.1 cancel (by the caller); 3.2 the permission.
    if !permissions::has(&event.player, perm::ENTER).await {
        text::send_player(&event.player, msg::NO_SPECTATE_PERMISSION);
        return true;
    }
    // 3.3 next tick.
    tick::run_later(
        1,
        Job::SpectatorInspect {
            player: pid_of(&event.player),
            jar: id,
        },
    );
    true
}

/// `Job::SpectatorInspect` (§A.26 step 3.3): re-reads the record and starts the inspection.
pub async fn run_inspect(server: &Server, pid: PlayerId, jar: JarId) {
    let Some(player) = player_by_id(server, pid) else {
        return;
    };
    let result = match jar_of(jar) {
        Some(record) => inspect(server, &player, &record).await,
        None => SpectatorStart::Unavailable,
    };
    if result != SpectatorStart::Started {
        text::send_player(&player, msg::SPECTATE_NOT_READY);
    }
}

// ---------------------------------------------------------------------------------------------
// C.13 restore
// ---------------------------------------------------------------------------------------------

/// Where [`restore_with`] puts the player.
struct Destination {
    world: String,
    pos: [f64; 3],
    yaw: f32,
    pitch: f32,
}

/// `restore(player)` (spec03 §C.2): `false` when the player has no recovery (or the restore did
/// not complete: the recovery then stays and is retried).
pub async fn restore_player(server: &Server, pid: PlayerId) -> bool {
    let Some(recovery) = state::with_spectators(|s| s.recoveries.get(&pid).cloned()).flatten() else {
        return false;
    };
    restore_with(server, pid, &recovery).await
}

/// `restore(player, recovery)` (spec03 §C.13). Idempotent: every step may be repeated; the
/// recovery is removed only at the end, after the return teleport succeeded.
pub async fn restore_with(server: &Server, pid: PlayerId, recovery: &SpectatorRecovery) -> bool {
    let Some(player) = player_by_id(server, pid) else {
        return false;
    };
    // 1.
    let jar = recovery.jar_id().and_then(jar_of);
    // 2.
    let inside = restores_inside_jar(recovery.kind(), jar.is_some());
    let destination = if let (true, Some(jar)) = (inside, jar.as_ref()) {
        if !ensure_built(jar.id()) {
            return false;
        }
        let geo = geo_of(jar);
        let abs = cell_to_absolute(
            [recovery.relative_x(), recovery.relative_y(), recovery.relative_z()],
            geo.min,
        );
        let (pos, yaw, pitch) = if geo.contains(abs[0], abs[1], abs[2]) {
            (abs, recovery.yaw(), recovery.pitch())
        } else {
            // Plan 19: the player's outside yaw, turned into the interior frame.
            let e = geo.entry_location(DoorInfo::interior(jar), jar.rotation().inverse().apply_yaw(player.get_yaw()), player.get_pitch());
            ([e[0], e[1], e[2]], e[3] as f32, e[4] as f32)
        };
        Destination { world: world::world_name(), pos, yaw, pitch }
    } else if crate::worlds::by_key(server, recovery.fallback_world()).is_some() {
        Destination {
            world: recovery.fallback_world().to_owned(),
            pos: [recovery.fallback_x(), recovery.fallback_y(), recovery.fallback_z()],
            yaw: recovery.yaw(),
            pitch: recovery.pitch(),
        }
    } else if let Some((world, pos, yaw, pitch)) = service::default_world_spawn(server) {
        Destination { world, pos, yaw, pitch }
    } else {
        return false;
    };
    // Plan 17: the return point may have been built over meanwhile (the player is still in
    // spectator mode here, so `policy::teleport` would not check it).
    let mut destination = destination;
    destination.pos = crate::interior::arrival::settle_or_keep(
        server,
        &destination.world,
        destination.pos,
        &wiaj_core::arrival::Body::PLAYER,
        "spectator return",
    );
    // 3. `setSpectatorTarget(null)`.
    if matches!(player.get_gamemode(), ApiGameMode::Spectator) {
        player.reset_camera();
    }
    // The session of a destination inside a jar exists before the arrival (see `interior::enter`).
    let target_jar = if destination.world == world::world_name() {
        service::jar_id_at(destination.pos)
    } else {
        None
    };
    if let Some(j) = target_jar {
        set_pending_session(pid, j, destination.pos, destination.yaw, destination.pitch);
    }
    // 4.
    if !policy::teleport_exact(
        server,
        &player,
        &destination.world,
        destination.pos,
        destination.yaw,
        destination.pitch,
    ).await {
        retarget_carrier(server, pid, recovery);
        return false;
    }
    // 5. The saved mode is restored as Java does (unconditionally); a mode that could not be set
    // keeps the entry so the next attempt (tick / join / `/jar exit`) tries again.
    if !set_mode(&player, recovery.game_mode()).await {
        warn!(
            "could not restore the game mode of {} ({:?}); the return point is kept",
            player.get_name(),
            recovery.game_mode()
        );
        return false;
    }
    // 6.
    mirrors::wake(server, pid);
    // 7.
    clear_runtime(pid);
    state::with_spectators(|s| {
        s.recoveries.remove(&pid);
    });
    crate::voice::mark_dirty();
    save();
    // 8. `syncSession`: the destination decides whether the player is inside a jar.
    if target_jar.is_none() {
        leave_session(server, &player, pid);
    }
    // 9.
    let message = match return_message(recovery.kind(), jar.is_some()) {
        ReturnMessage::JarGone => msg::SPECTATOR_JAR_GONE,
        ReturnMessage::ReturnedInside => msg::SPECTATOR_RETURNED_INSIDE,
        ReturnMessage::ReturnedToBody => msg::SPECTATOR_RETURNED_TO_BODY,
    };
    text::send_player(&player, message);
    debug!("{} returned ({:?})", player.get_name(), recovery.kind());
    true
}

/// §C.13 step 4 failure: an active follower keeps following (`target(player, carrier)`).
fn retarget_carrier(server: &Server, pid: PlayerId, recovery: &SpectatorRecovery) {
    if !is_active(pid) {
        return;
    }
    let Some(carrier_id) = recovery.carrier_id() else {
        return;
    };
    if recovery.kind() != Kind::FollowCarrier {
        return;
    }
    if let (Some(player), Some(carrier_player)) = (player_by_id(server, pid), player_by_id(server, carrier_id))
        && core_mode(player.get_gamemode()) == GameMode::Spectator
    {
        player.set_camera_entity_id(carrier_player.as_entity().get_id());
    }
}

// ---------------------------------------------------------------------------------------------
// C.5 tick
// ---------------------------------------------------------------------------------------------

/// Host calls of the running tick phase (counted by hand: the selftest asserts the bound), and
/// whether the current spectator took a "heavy" path (restore / repair), which is not steady
/// state.
#[derive(Default)]
struct Cost {
    calls: u64,
    heavy: bool,
}

/// Maximum host calls a spectator may cost per tick in steady state (spec: plan 11 D).
pub const STEADY_CALLS_LIMIT: u64 = 4;

/// Tick phase `spectators` (spec03 §C.5). One `is_empty` check and no host call while nobody is
/// spectating; at most 4 host calls per active spectator per tick.
pub async fn tick(server: &Server, _budget: &mut Budget) {
    let work = state::with_spectators(|s| {
        if s.active.is_empty() && s.restoring.is_empty() {
            return None;
        }
        Some((
            s.active.iter().copied().collect::<Vec<_>>(),
            s.restoring.iter().map(|(p, r)| (*p, *r)).collect::<Vec<_>>(),
        ))
    })
    .flatten();
    let Some((active, restoring)) = work else {
        return;
    };
    let now = state::current_tick();
    let mut cost = Cost::default();
    let mut steady_max = 0u64;

    // Players that must be restored: joined with a recovery, or a failed restore (§C.5 step 2).
    for (pid, retry) in restoring {
        if retry_due(retry.attempts, retry.last, now) {
            run_pending_restore(server, pid, retry, now, &mut cost).await;
        }
    }

    // Active spectators (§C.5 steps 3-10).
    let mut carriers: HashSet<PlayerId> = HashSet::new();
    for pid in active {
        if is_active(pid) {
            let before = cost.calls;
            cost.heavy = false;
            tick_active(server, pid, now, &mut cost, &mut carriers).await;
            if !cost.heavy {
                steady_max = steady_max.max(cost.calls.saturating_sub(before));
            }
        }
    }
    // The carrier's inventory is re-read by the carrier scan (also on every relevant click).
    for c in carriers {
        carrier::request_scan(c, ScanHint::default());
    }
    if cost.calls > 0 {
        state::with_spectators(|s| {
            s.host_calls = s.host_calls.saturating_add(cost.calls);
            s.steady_max = s.steady_max.max(steady_max);
        });
    }
}

async fn run_pending_restore(server: &Server, pid: PlayerId, retry: RestoreRetry, now: u64, cost: &mut Cost) {
    cost.calls += 1;
    let Some(recovery) = state::with_spectators(|s| s.recoveries.get(&pid).cloned()).flatten() else {
        state::with_spectators(|s| {
            s.restoring.remove(&pid);
        });
        return;
    };
    if player_by_id(server, pid).is_none() {
        // Offline: the join of the player starts the restore again.
        state::with_spectators(|s| {
            s.restoring.remove(&pid);
        });
        return;
    }
    if restore_with(server, pid, &recovery).await {
        return; // `restore_with` cleared the runtime state
    }
    state::with_spectators(|s| {
        if s.recoveries.contains_key(&pid) {
            s.restoring.insert(
                pid,
                RestoreRetry {
                    attempts: retry.attempts.saturating_add(1),
                    last: now,
                },
            );
        } else {
            s.restoring.remove(&pid);
        }
    });
}

async fn tick_active(server: &Server, pid: PlayerId, now: u64, cost: &mut Cost, carriers: &mut HashSet<PlayerId>) {
    let Some((recovery, validation, sneaking)) = state::with_spectators(|s| {
        s.recoveries
            .get(&pid)
            .cloned()
            .map(|r| (r, s.validation_after.get(&pid).copied(), s.sneak_pending.contains(&pid)))
    })
    .flatten() else {
        // Active without a recovery: inconsistent, forget it.
        clear_runtime(pid);
        return;
    };
    if sneaking {
        return; // the queued restore job takes the player back; do not re-latch the camera
    }
    let jar = recovery.jar_id().and_then(jar_of);
    let usable = jar.as_ref().is_some_and(|j| !j.placed());
    match tick_gate(recovery.kind(), usable, now, validation) {
        TickGate::Restore => {
            cost.heavy = true;
            restore_with(server, pid, &recovery).await;
        }
        TickGate::InspectGrace => {
            // Step 4: no bounds check yet; only keep the mode.
            let Some(player) = player_by_id(server, pid) else {
                return;
            };
            cost.calls += 2;
            if core_mode(player.get_gamemode()) != GameMode::Spectator {
                cost.calls += 1;
                cost.heavy = true;
                player.set_gamemode(ApiGameMode::Spectator).await;
            }
        }
        TickGate::InspectBounds => {
            let Some(jar) = jar else {
                return;
            };
            let Some(player) = player_by_id(server, pid) else {
                return;
            };
            cost.calls += 4; // handle, world (2), position
            // The entry teleport is detached: until the player really is in the interior world
            // there is nothing to measure (a generous wait, then the entry counts as failed).
            if crate::worlds::key_of(&player.get_world()) != world::world_name() {
                let waited_until = validation.unwrap_or(0).saturating_add(INSPECT_ENTRY_WAIT_TICKS);
                if now >= waited_until {
                    cost.heavy = true;
                    restore_with(server, pid, &recovery).await;
                }
                return;
            }
            let p = player.get_position();
            if !geo_of(&jar).contains_assembly_bounds(p.0, p.1, p.2) {
                cost.heavy = true;
                restore_with(server, pid, &recovery).await;
            }
        }
        TickGate::Follow => follow_tick(server, pid, &recovery, now, cost, carriers).await,
    }
}

/// §C.5 steps 6-10 for a `FOLLOW_CARRIER` spectator.
async fn follow_tick(
    server: &Server,
    pid: PlayerId,
    recovery: &SpectatorRecovery,
    now: u64,
    cost: &mut Cost,
    carriers: &mut HashSet<PlayerId>,
) {
    let Some(carrier_id) = recovery.carrier_id() else {
        cost.heavy = true;
        restore_with(server, pid, recovery).await;
        return;
    };
    if now.is_multiple_of(CARRIER_CHECK_TICKS) {
        carriers.insert(carrier_id);
    }
    let Some(player) = player_by_id(server, pid) else {
        return;
    };
    cost.calls += 2; // handle + game mode
    // Step 7.
    if core_mode(player.get_gamemode()) != GameMode::Spectator {
        cost.calls += 1;
        cost.heavy = true;
        player.set_gamemode(ApiGameMode::Spectator).await;
    }
    let eids = state::with_spectators(|s| s.eids.get(&pid).copied()).flatten();
    let Some((own, carrier_eid)) = eids else {
        repair(server, &player, pid, recovery, now, cost).await;
        return;
    };
    // Steps 8-10.
    cost.calls += 1;
    match classify_camera(player.get_camera_entity_id(), own, carrier_eid) {
        CameraState::Foreign => {
            cost.heavy = true;
            restore_with(server, pid, recovery).await;
        }
        CameraState::Carrier => {
            // `lockCamera`: re-sent every tick (the client detaches silently).
            cost.calls += 1;
            player.set_camera_entity_id(carrier_eid);
        }
        CameraState::Own => repair(server, &player, pid, recovery, now, cost).await,
    }
}

/// The camera is not on the carrier: the host reset it because the carrier is in another world
/// (it only follows targets of the spectator's own world), or it was never latched. Brings the
/// spectator to the carrier's world, then latches. Rate limited (a few host calls).
async fn repair(server: &Server, player: &Player, pid: PlayerId, recovery: &SpectatorRecovery, now: u64, cost: &mut Cost) {
    cost.heavy = true;
    let due = state::with_spectators(|s| {
        let last = s.last_repair.get(&pid).copied();
        if last.is_none_or(|l| now.saturating_sub(l) >= REPAIR_INTERVAL_TICKS) {
            s.last_repair.insert(pid, now);
            true
        } else {
            false
        }
    })
    .unwrap_or(false);
    if !due {
        return;
    }
    let Some(carrier_id) = recovery.carrier_id() else {
        return;
    };
    cost.calls += 1;
    let Some(carrier_player) = player_by_id(server, carrier_id) else {
        // The carrier is gone (offline): back inside the jar.
        restore_with(server, pid, recovery).await;
        return;
    };
    cost.calls += 4;
    let carrier_world = crate::worlds::key_of(&carrier_player.get_world());
    if carrier_world != crate::worlds::key_of(&player.get_world()) {
        let p = carrier_player.get_position();
        policy::teleport(
            server,
            player,
            &carrier_world,
            [p.0, p.1, p.2],
            carrier_player.get_yaw(),
            carrier_player.get_pitch(),
        ).await;
        tick::run_later(2, Job::SpectatorLatch(pid));
        return;
    }
    cost.calls += 3;
    let own = player.as_entity().get_id();
    let eid = carrier_player.as_entity().get_id();
    state::with_spectators(|s| {
        s.eids.insert(pid, (own, eid));
    });
    player.set_camera_entity_id(eid);
}

/// The carrier scan of `carrier` found `jars` in its inventory: every follower of a jar that is
/// missing is returned (spec03 §C.5 step 6: "the carrier's main inventory no longer contains the
/// jar").
pub async fn on_carrier_scanned(server: &Server, carrier: PlayerId, jars: &HashSet<JarId>) {
    let lost: Vec<PlayerId> = state::with_spectators(|s| {
        if s.active.is_empty() {
            return Vec::new();
        }
        s.active
            .iter()
            .filter(|p| {
                s.recoveries.get(p).is_some_and(|r| {
                    r.kind() == Kind::FollowCarrier
                        && r.carrier_id() == Some(carrier)
                        && r.jar_id().is_some_and(|j| !jars.contains(&j))
                })
            })
            .copied()
            .collect()
    })
    .unwrap_or_default();
    for pid in lost {
        debug!("{carrier} no longer holds the jar of follower {pid}");
        restore_player(server, pid).await;
    }
}

// ---------------------------------------------------------------------------------------------
// Events: sneak (A.10)
// ---------------------------------------------------------------------------------------------

/// Registers the sneak handler (the inspect trigger lives in the inventory click handler of
/// `transfer::slot`).
pub fn register_events(context: &Context) -> Result<(), String> {
    context
        .register_event_handler::<PlayerToggleSneakEvent, _>(SneakHandler, EventPriority::Highest, true);
    Ok(())
}

/// §A.10: sneaking returns a `FOLLOW_CARRIER` spectator. Event based: the host fires
/// `PlayerToggleSneakEvent` for spectators and honors the cancel (verified in master,
/// `client_move.rs:60-93`). The handler is blocking only to cancel; the restore itself runs one
/// tick later as a job (the event fires before the host applies the change, and a restore inside
/// the handler would re-enter the host while the player's input is being processed).
struct SneakHandler;

impl EventHandler<PlayerToggleSneakEvent> for SneakHandler {
    async fn handle(&self, _server: Server, wiaj_event: pumpkin_plugin_api::events::EventRef<'_, PlayerToggleSneakEvent>) {
        let Ok(mut event) = wiaj_event.get() else { return };
        let wiaj_out: PlayerToggleSneakEvent = async move {
        // Sneaking is a hot event: no host call unless somebody has a recovery.
        if !event.is_sneaking || event.cancelled || state::with_spectators(|s| s.recoveries.is_empty()).unwrap_or(true) {
            return event;
        }
        let pid = pid_of(&event.player);
        if !shift_returns(pid) {
            return event;
        }
        event.cancelled = true;
        let first = state::with_spectators(|s| s.sneak_pending.insert(pid)).unwrap_or(false);
        if first {
            tick::run_later(1, Job::SpectatorRestore(pid));
        }
        event
    }
        .await;
        let _ = wiaj_event.set(wiaj_out);
    }
}

/// `Job::SpectatorRestore`: the restore a sneak asked for. A failed restore is retried.
pub async fn run_restore_job(server: &Server, pid: PlayerId) {
    state::with_spectators(|s| {
        s.sneak_pending.remove(&pid);
    });
    if has_recovery(pid) && !restore_player(server, pid).await {
        let now = state::current_tick();
        state::with_spectators(|s| {
            s.restoring.insert(pid, RestoreRetry { attempts: 0, last: now });
        });
    }
}

// ---------------------------------------------------------------------------------------------
// Hooks (C.6 - C.11)
// ---------------------------------------------------------------------------------------------

/// `onJoin(player)` (spec03 §C.6): the player is no longer active; the restore happens next tick
/// and is retried every tick until it succeeds.
pub fn on_join(pid: PlayerId) {
    let now = state::current_tick();
    state::with_spectators(|s| {
        s.active.remove(&pid);
        s.validation_after.remove(&pid);
        s.eids.remove(&pid);
        s.sneak_pending.remove(&pid);
        s.restoring.insert(pid, RestoreRetry { attempts: 0, last: now });
    });
    // The persisted interior session of a quit inspector is stale: the restore decides.
    state::with_sessions(|s| {
        s.mark_online(pid);
        s.remove(pid);
    });
}

/// `onQuit(player)` (spec03 §C.7): the quitting player's own recovery stays (memory and disk);
/// everybody who follows them is returned at once.
pub async fn on_quit(server: &Server, pid: PlayerId) {
    let followers: Vec<(PlayerId, SpectatorRecovery)> = state::with_spectators(|s| {
        s.active.remove(&pid);
        s.validation_after.remove(&pid);
        s.eids.remove(&pid);
        s.restoring.remove(&pid);
        s.sneak_pending.remove(&pid);
        s.last_repair.remove(&pid);
        s.active
            .iter()
            .filter_map(|p| {
                let r = s.recoveries.get(p)?;
                (r.carrier_id() == Some(pid)).then(|| (*p, r.clone()))
            })
            .collect()
    })
    .unwrap_or_default();
    for (spectator, recovery) in followers {
        restore_with(server, spectator, &recovery).await;
    }
    // Java saves here; every change of the recoveries is already persisted when it happens.
}

/// `carrierDropped(carrier, jarId)` (spec03 §C.8): anyone following `carrier` through `jar` is
/// returned at once.
pub async fn carrier_dropped(server: &Server, carrier: PlayerId, jar: JarId) {
    let followers: Vec<(PlayerId, SpectatorRecovery)> = state::with_spectators(|s| {
        s.active
            .iter()
            .filter_map(|p| {
                let r = s.recoveries.get(p)?;
                (r.jar_id() == Some(jar) && r.carrier_id() == Some(carrier)).then(|| (*p, r.clone()))
            })
            .collect()
    })
    .unwrap_or_default();
    for (spectator, recovery) in followers {
        restore_with(server, spectator, &recovery).await;
    }
}

/// The carrier died: its inventory is on the ground (or kept), but a corpse is nobody to follow.
/// Java had no such hook (the tick noticed the empty inventory); returning the followers now
/// avoids a window of up to a second.
pub async fn carrier_died(server: &Server, carrier: PlayerId) {
    let followers: Vec<(PlayerId, SpectatorRecovery)> = state::with_spectators(|s| {
        s.active
            .iter()
            .filter_map(|p| {
                let r = s.recoveries.get(p)?;
                (r.carrier_id() == Some(carrier) && r.kind() == Kind::FollowCarrier).then(|| (*p, r.clone()))
            })
            .collect()
    })
    .unwrap_or_default();
    for (spectator, recovery) in followers {
        restore_with(server, spectator, &recovery).await;
    }
}

/// `placed(jar)` (spec03 §C.9): everybody whose recovery points at the jar is restored (online
/// players only; offline ones are restored when they join).
pub async fn placed(server: &Server, jar: JarId) {
    let affected: Vec<(PlayerId, SpectatorRecovery)> = state::with_spectators(|s| {
        s.recoveries
            .iter()
            .filter(|(_, r)| r.jar_id() == Some(jar))
            .map(|(p, r)| (*p, r.clone()))
            .collect()
    })
    .unwrap_or_default();
    for (pid, recovery) in affected {
        restore_with(server, pid, &recovery).await;
    }
}

/// `prepareAttachment(source, combined, offsets)` (spec03 §C.10): remaps the recoveries of the
/// source jar onto the combined jar before the source record disappears. Offsets are in
/// assembly cells.
pub async fn prepare_attachment(server: &Server, source: &JarRecord, combined: &JarRecord, offset: [i32; 3]) {
    let affected: Vec<(PlayerId, SpectatorRecovery)> = state::with_spectators(|s| {
        s.recoveries
            .iter()
            .filter(|(_, r)| r.jar_id() == Some(source.id()))
            .map(|(p, r)| (*p, r.clone()))
            .collect()
    })
    .unwrap_or_default();
    if affected.is_empty() {
        return;
    }
    let Some((fallback_world, fallback_pos)) = fallback_of(server, combined) else {
        warn!("no fallback location for jar {}; its spectators keep the old return point", combined.id());
        return;
    };
    let combined_geo = geo_of(combined);
    for (pid, recovery) in affected {
        let remapped = match recovery.remap(
            Some(combined.id()),
            offset[0],
            offset[1],
            offset[2],
            source.scale(),
            fallback_world.clone(),
            fallback_pos[0],
            fallback_pos[1],
            fallback_pos[2],
        ) {
            Ok(r) => r,
            Err(err) => {
                warn!("could not remap the spectator recovery of {pid}: {err}");
                continue;
            }
        };
        state::with_spectators(|s| {
            s.recoveries.insert(pid, remapped.clone());
        });
        crate::voice::mark_dirty();
        if recovery.kind() == Kind::FollowCarrier
            && let Some(player) = player_by_id(server, pid)
        {
            let abs = cell_to_absolute(
                [remapped.relative_x(), remapped.relative_y(), remapped.relative_z()],
                combined_geo.min,
            );
            mirrors::move_sleeper(server, pid, &player.get_name(), &world::world_name(), abs, remapped.yaw()).await;
        }
    }
    save();
}

/// `deleted(jar)` (spec03 §C.11): every recovery of the jar becomes a plain fallback return and
/// its owner is restored when online.
pub async fn deleted(server: &Server, jar: &JarRecord) {
    let affected: Vec<(PlayerId, SpectatorRecovery)> = state::with_spectators(|s| {
        s.recoveries
            .iter()
            .filter(|(_, r)| r.jar_id() == Some(jar.id()))
            .map(|(p, r)| (*p, r.clone()))
            .collect()
    })
    .unwrap_or_default();
    if affected.is_empty() {
        return;
    }
    let fallback = fallback_of(server, jar)
        .or_else(|| service::default_world_spawn(server).map(|(w, p, _, _)| (w, p)));
    let Some((world_name, pos)) = fallback else {
        return;
    };
    for (pid, recovery) in affected {
        let updated = match recovery.fallback(world_name.clone(), pos[0], pos[1], pos[2]) {
            Ok(u) => u,
            Err(err) => {
                warn!("could not convert the spectator recovery of {pid}: {err}");
                continue;
            }
        };
        state::with_spectators(|s| {
            s.recoveries.insert(pid, updated.clone());
        });
        crate::voice::mark_dirty();
        mirrors::wake(server, pid);
        restore_with(server, pid, &updated).await;
    }
    save();
}

/// `SELFTEST INFO spectator_calls` (printed by `/jar selftest phases`): the host calls of the
/// spectator tick phase and the most one spectator cost in a steady-state tick; a value above
/// [`STEADY_CALLS_LIMIT`] is a `SELFTEST FAIL`.
pub fn log_stats() {
    let Some((calls, steady)) = state::with_spectators(|s| {
        let out = (s.host_calls, s.steady_max);
        s.host_calls = 0;
        s.steady_max = 0;
        out
    }) else {
        return;
    };
    if calls == 0 {
        return;
    }
    if steady > STEADY_CALLS_LIMIT {
        tracing::error!(
            "SELFTEST FAIL spectator_calls: a spectator cost {steady} host calls in one steady tick (limit {STEADY_CALLS_LIMIT})"
        );
    } else {
        tracing::info!(
            "SELFTEST INFO spectator_calls: {calls} host calls in the window, at most {steady} per spectator per steady tick (limit {STEADY_CALLS_LIMIT})"
        );
    }
}

/// Plugin unload: nothing to flush (every change is persisted when it happens); spectators are
/// **not** restored at shutdown, they are restored the next time they are online (§C.2).
pub fn on_unload() {
    let any = state::with_spectators(|s| !s.recoveries.is_empty()).unwrap_or(false);
    if any || crate::storage::exists(crate::storage::SPECTATORS_FILE) {
        let _ = save();
    }
}
