//! Plan 07 selftest checks (`transfer_geometry`, `portal_spatial_index`, `carrier_index_roundtrip`,
//! `anchor_fallback`, `guard_in_flight_marker`, `walkthrough_idle`, `pending_op_discard` and the
//! asynchronous `pending_op_recovery`). Called from [`crate::selftest`].
//!
//! Everything that needs a jar record in the **global** repository uses unplaced ("carried")
//! records with reserved negative cells, so no footprint or portal index entry exists, and
//! removes them again.

use pumpkin_plugin_api::Server;
use tracing::info;
use wiaj_core::assembly::JarAssembly;
use wiaj_core::carrier_index::Holder;
use wiaj_core::face::Face;
use wiaj_core::ids::{JarId, PlayerId};
use wiaj_core::interior_geo::CellGeo;
use wiaj_core::layout::CellLayout;
use wiaj_core::pending_ops::{OpData, PendingOpRecord, PendingOps};
use wiaj_core::record::JarRecord;
use wiaj_core::repo::JarRepository;
use wiaj_core::sessions::Session;
use wiaj_core::snapshot::Snapshot;
use wiaj_core::transfer::{
    InteriorDoor, PLAYER_HEIGHT, PLAYER_WIDTH, inside_destination,
    outside_destination, within_exterior_window, within_interior_window,
};

use crate::interior::{content, policy, world};
use crate::state::PlayerSnapshot;
use crate::transfer::players;
use crate::{carrier, combine, hooks, state, storage};

pub(crate) const SCALE: i32 = 16;
/// Reserved negative cells (never allocated to real jars).
const CELL_OLD_TARGET: i32 = -30;
const CELL_OLD_SOURCE: i32 = -31;
const CELL_NEW: i32 = -32;
const CELL_WALK: i32 = -40;
const CELL_ANCHOR: i32 = -41;
const ID_TARGET: u128 = 0x5e1f_7e57_0000_0000_0000_0000_0000_0031;
const ID_SOURCE: u128 = 0x5e1f_7e57_0000_0000_0000_0000_0000_0032;
const ID_WALK: u128 = 0x5e1f_7e57_0000_0000_0000_0000_0000_0033;
const ID_ANCHOR: u128 = 0x5e1f_7e57_0000_0000_0000_0000_0000_0034;
const ID_DISCARD: u128 = 0x5e1f_7e57_0000_0000_0000_0000_0000_0035;
const PLAYER_A: u128 = 0x5e1f_7e57_0000_0000_0000_0000_0000_0041;
const PLAYER_B: u128 = 0x5e1f_7e57_0000_0000_0000_0000_0000_0042;
const PLAYER_WALK: u128 = 0x5e1f_7e57_0000_0000_0000_0000_0000_0043;
const OP_RECOVERY: u64 = 9_000_077;
const OP_DISCARD: u64 = 9_000_078;

pub(crate) fn record(id: JarId, cell: i32, door: Option<Face>, assembly: &JarAssembly, placed: bool, world: &str) -> Result<JarRecord, String> {
    JarRecord::new(
        id,
        None,
        world,
        10,
        64,
        20,
        door,
        0,
        0,
        0,
        cell,
        SCALE,
        assembly.parts().to_vec(),
        placed,
    )
    .map_err(|e| e.to_string())
}

fn first_world_name(server: &Server) -> Result<String, String> {
    server
        .get_all_worlds()
        .into_iter()
        .next()
        .map(|w| crate::worlds::key_of(&w))
        .ok_or_else(|| "the server has no world".to_owned())
}

/// `transfer_geometry`: spot checks of the walk-through math on a real jar record through the
/// same path the tick phase uses (record -> layout cell -> `InteriorDoor`).
pub fn check_transfer_geometry() -> Result<(), String> {
    let layout = world::active_layout();
    let single = JarAssembly::single();
    // Plan 19: every door face on an unturned and on turned jars (interior door inside, turned
    // door outside).
    for door in Face::HORIZONTAL {
        for q in wiaj_core::rotation::Rotation::ALL {
        let rec = record(JarId::from_u128(ID_WALK), CELL_WALK, Some(door), &single, true, "world|minecraft:overworld")?
            .with_rotation(q, None)
            .map_err(|e| e.to_string())?;
        let cell = CellLayout::cell(rec.cell(), layout.stride, layout.gap, layout.base_y);
        let d = InteriorDoor {
            door: rec.interior_door_face().ok_or("no interior door")?,
            cell_min: [cell.min_x, cell.min_y, cell.min_z],
            door_cell: [rec.interior_door_x(), rec.interior_door_y(), rec.interior_door_z()],
            scale: rec.scale(),
        };
        let geo = CellGeo::from_record_with_layout(&rec, layout.stride, layout.gap, layout.base_y);
        let inside = inside_destination(&d, Some(PLAYER_WIDTH), true).ok_or("no inside destination")?;
        if !geo.contains(inside[0], inside[1], inside[2]) {
            return Err(format!("{door:?} q={q}: inside destination {inside:?} is not inside the jar"));
        }
        if !within_interior_window(&d, inside, PLAYER_WIDTH, PLAYER_HEIGHT) {
            return Err(format!("{door:?} q={q}: inside destination is not in the interior approach window"));
        }
        let (out_face, block, scan) =
            crate::transfer::items::exterior_door_of(&rec).ok_or("no exterior door")?;
        if out_face != q.apply_face(door) {
            return Err(format!("{door:?} q={q}: outside door {out_face:?} is not the turned door"));
        }
        let outside = outside_destination(out_face, block, PLAYER_WIDTH, true).ok_or("no outside destination")?;
        if !within_exterior_window(out_face, block, outside, PLAYER_WIDTH, PLAYER_HEIGHT) {
            return Err(format!("{door:?} q={q}: outside destination is not in the exterior approach window"));
        }
        if !wiaj_core::transfer::box_contains(scan, outside) {
            return Err(format!("{door:?} q={q}: outside destination is outside the scan box"));
        }
        }
    }
    Ok(())
}

/// `portal_spatial_index`: consistency of the spatial hash after a series of repository
/// mutations on a scratch repository.
pub fn check_portal_spatial_index() -> Result<(), String> {
    let mut repo = JarRepository::empty();
    let wide = JarAssembly::cuboid(5, 2, 4).map_err(|e| e.to_string())?;
    let mut ids = Vec::new();
    for i in 0..12_u128 {
        let id = JarId::from_u128(0x5e1f_0000 + i);
        let x = i32::try_from(i).map_err(|e| e.to_string())? * 13 - 40;
        let asm = if i % 3 == 0 { &wide } else { &JarAssembly::single() };
        let world = if i % 2 == 0 { "world|minecraft:overworld" } else { "other" };
        repo.create(id, None, world, x, 64, x / 2, Face::from_yaw(i as f32 * 90.0), SCALE, asm)
            .map_err(|e| e.to_string())?;
        ids.push(id);
        if !repo.portal_index_is_consistent() {
            return Err(format!("inconsistent after creating jar {i}"));
        }
    }
    for (n, id) in ids.iter().enumerate() {
        let rec = repo.by_id(*id).cloned().ok_or("record vanished")?;
        match n % 4 {
            0 => {
                repo.put(rec.picked_up().map_err(|e| e.to_string())?);
            }
            1 => {
                repo.put(rec.without_portal().map_err(|e| e.to_string())?);
            }
            2 => {
                repo.remove(*id);
            }
            _ => {
                // Plan 19: a turned placement (the footprint index uses the outside assembly).
                let q = wiaj_core::rotation::Rotation::from_quarter_turns(i32::try_from(n).unwrap_or(0));
                repo.put(rec.moved_to("world|minecraft:overworld", 500, 70, 500, q).map_err(|e| e.to_string())?);
            }
        }
        if !repo.portal_index_is_consistent() {
            return Err(format!("inconsistent after mutation {n}"));
        }
    }
    let reloaded = JarRepository::from_json(&repo.to_json()).map_err(|e| e.to_string())?.repo;
    if !reloaded.portal_index_is_consistent() {
        return Err("inconsistent after a JSON roundtrip".to_owned());
    }
    if reloaded.has_placed_portals() != repo.has_placed_portals() {
        return Err("placed-portal flag differs after a roundtrip".to_owned());
    }
    Ok(())
}

/// `carrier_index_roundtrip`: sightings survive `jars.json` and obey the merge rules.
pub fn check_carrier_index_roundtrip() -> Result<(), String> {
    let mut repo = JarRepository::empty();
    let id = JarId::from_u128(0x5e1f_1000);
    repo.create(id, None, "world|minecraft:overworld", 0, 64, 0, Face::North, SCALE, &JarAssembly::single())
        .map_err(|e| e.to_string())?;
    let p = PlayerId::from_u128(PLAYER_A);
    if !repo.record_sighting(id, Holder::Player(p), 100) {
        return Err("first sighting rejected".to_owned());
    }
    if repo.record_sighting(id, Holder::Unknown, 150) {
        return Err("Unknown replaced a young concrete holder".to_owned());
    }
    if !repo.record_sighting(id, Holder::Container { world: "world|minecraft:overworld".into(), pos: [1, 2, 3] }, 160) {
        return Err("newer concrete sighting rejected".to_owned());
    }
    if repo.record_sighting(id, Holder::Player(p), 120) {
        return Err("an older sighting replaced a newer one".to_owned());
    }
    let reloaded = JarRepository::from_json(&repo.to_json()).map_err(|e| e.to_string())?.repo;
    match reloaded.sighting(id).map(|s| s.holder.clone()) {
        Some(Holder::Container { world, pos }) if world == "world|minecraft:overworld" && pos == [1, 2, 3] => Ok(()),
        other => Err(format!("sighting did not survive the roundtrip: {other:?}")),
    }
}

/// `anchor_fallback`: placed jar -> top centre; unknown holder -> `fallback_outside`; unloaded
/// world -> the first world's spawn; recorded container -> block + (0.5, 1, 0.5).
pub fn check_anchor_fallback(server: &Server) -> Result<(), String> {
    let world_name = first_world_name(server)?;
    let wide = JarAssembly::cuboid(3, 2, 5).map_err(|e| e.to_string())?;
    let id = JarId::from_u128(ID_ANCHOR);

    let placed = record(id, CELL_ANCHOR, Some(Face::North), &wide, true, &world_name)?;
    let a = carrier::real_world_anchor(server, &placed).ok_or("no anchor for a placed jar")?;
    let expected = [10.0 + 3.0 / 2.0, 64.0 + 2.0, 20.0 + 5.0 / 2.0];
    if a.world != world_name || a.pos != expected {
        return Err(format!("placed anchor {a:?} != top centre {expected:?}"));
    }

    // Unplaced and unknown holder (the global repository has no such record -> no sighting).
    let carried = record(id, CELL_ANCHOR, Some(Face::North), &wide, false, &world_name)?;
    let a = carrier::real_world_anchor(server, &carried).ok_or("no fallback anchor")?;
    if a.world != world_name || a.pos != [10.5, 65.0, 20.5] {
        return Err(format!("fallback anchor {a:?} != last origin + (0.5, 1, 0.5)"));
    }

    // Unloaded outside world -> the first world's spawn.
    let lost = record(id, CELL_ANCHOR, Some(Face::North), &wide, false, "no_such_world_selftest")?;
    let a = carrier::real_world_anchor(server, &lost).ok_or("no spawn fallback")?;
    let spawn = crate::interior::service::default_world_spawn(server).ok_or("no default spawn")?;
    if a.world != spawn.0 || a.pos != spawn.1 {
        return Err(format!("spawn fallback {a:?} != {spawn:?}"));
    }

    // A recorded container location.
    state::with_repo(|r| r.put(carried.clone()));
    let result = (|| {
        let tick = state::current_tick();
        state::with_repo(|r| {
            r.record_sighting(id, Holder::Container { world: world_name.clone(), pos: [7, 70, -3] }, tick)
        });
        let a = carrier::real_world_anchor(server, &carried).ok_or("no container anchor")?;
        if a.pos != [7.5, 71.0, -2.5] {
            return Err(format!("container anchor {a:?}"));
        }
        let c = carrier::find_carrier(server, id).ok_or("no carrier")?;
        if !matches!(c.inventory, carrier::CarrierInv::Container { .. }) {
            return Err(format!("carrier inventory {:?}", c.inventory));
        }
        // A dropped item entity: last known position, no inventory.
        state::with_repo(|r| {
            r.record_sighting(
                id,
                Holder::ItemEntity { world: world_name.clone(), pos: [1.5, 80.0, 2.5], entity: None },
                tick.saturating_add(1),
            )
        });
        let c = carrier::find_carrier(server, id).ok_or("no item carrier")?;
        if c.inventory != carrier::CarrierInv::None || c.location.pos != [1.5, 80.0, 2.5] {
            return Err(format!("item carrier {c:?}"));
        }
        Ok(())
    })();
    state::with_repo(|r| r.remove(id));
    result
}

/// `guard_in_flight_marker`: the plugin-teleport marker lets the guard pass and is not cleared
/// by an arrival observed in the first ticks (the cross-world teleport is detached).
pub fn check_guard_in_flight_marker() -> Result<(), String> {
    let p = PlayerId::from_u128(PLAYER_B);
    let now = state::current_tick();
    state::with_interior(|i| {
        i.in_flight_teleports.insert(p, now.saturating_add(40));
    });
    let result = (|| {
        if !policy::is_permitted(p) {
            return Err("a marked player is not permitted".to_owned());
        }
        policy::mark_arrived(p);
        if !policy::is_permitted(p) {
            return Err("an arrival in the first ticks cleared the marker".to_owned());
        }
        // Issued 5 ticks ago: an observed arrival clears it. (A marker cannot be issued before
        // tick 0: right after the server start there is no "5 ticks ago" yet.)
        if now < 5 {
            info!("SELFTEST INFO guard_in_flight_marker: tick {now} is too early for the old-marker half");
            return Ok(());
        }
        state::with_interior(|i| {
            i.in_flight_teleports.insert(p, now.saturating_add(35));
        });
        policy::mark_arrived(p);
        if policy::is_permitted(p) {
            return Err("an old marker survived an observed arrival".to_owned());
        }
        Ok(())
    })();
    state::with_interior(|i| {
        i.in_flight_teleports.remove(&p);
    });
    result
}

pub(crate) fn snapshot(id: PlayerId, world: &str, pos: [f64; 3]) -> PlayerSnapshot {
    PlayerSnapshot {
        id,
        name: "selftest".to_owned(),
        world_name: world.to_owned(),
        pos,
        yaw: 0.0,
        pitch: 0.0,
    }
}

/// `walkthrough_idle`: the phase makes no host call beyond the shared player cache when nobody is
/// near a portal or inside a jar, nor for an idle occupant; the count at the door is logged.
pub async fn check_walkthrough_idle(server: &Server) -> Result<(), String> {
    let now = state::current_tick();
    let far = [
        snapshot(PlayerId::from_u128(PLAYER_A), "world|minecraft:overworld", [5_000_000.5, 70.0, 5_000_000.5]),
        snapshot(PlayerId::from_u128(PLAYER_B), "world|minecraft:overworld", [-5_000_000.5, 70.0, 12.5]),
    ];
    let a = players::run_phase(server, &far, now).await;
    if a.host_calls != 0 || a.candidates != 0 || a.transfers != 0 {
        return Err(format!("nobody near a portal: {a:?}"));
    }

    // One occupant of a (record-only) portal jar.
    let interior_world = world::world_name();
    let layout = world::active_layout();
    let walker = PlayerId::from_u128(PLAYER_WALK);
    let jar = JarId::from_u128(ID_WALK);
    let rec = record(jar, CELL_WALK, Some(Face::North), &JarAssembly::single(), false, "world|minecraft:overworld")?;
    let geo = CellGeo::from_record_with_layout(&rec, layout.stride, layout.gap, layout.base_y);
    state::with_repo(|r| r.put(rec.clone()));
    state::with_sessions(|s| {
        s.insert(
            walker,
            Session {
                jar,
                pos: [0.0; 3],
                yaw: 0.0,
                pitch: 0.0,
                pending_until: None,
            },
        )
    });
    let result : Result<(), String> = async {
        let min = geo.min;
        let s = f64::from(SCALE);
        let middle = [f64::from(min[0]) + s / 2.0, f64::from(min[1]) + 2.0, f64::from(min[2]) + s / 2.0];
        let idle = players::run_phase(server, &[snapshot(walker, &interior_world, middle)], now).await;
        if idle.host_calls != 0 || idle.candidates != 0 {
            return Err(format!("idle occupant: {idle:?}"));
        }
        // Next to the north wall (z = min + 0.5), moving toward it: the position delta decides,
        // so the only host call is the player lookup of the transfer itself (offline test player).
        let door = [f64::from(min[0]) + s / 2.0, f64::from(min[1]) + 2.0, f64::from(min[2]) + 0.5];
        let at_door = players::run_phase(server, &[snapshot(walker, &interior_world, door)], now).await;
        // First sighting at the door (no previous position): the velocity is needed first.
        players::forget_player(walker);
        let first = players::run_phase(server, &[snapshot(walker, &interior_world, door)], now).await;
        info!(
            "SELFTEST INFO walkthrough_idle: nobody near a portal = {} host calls; idle occupant = {} host calls; \
             occupant at the door (offline test player) = {} host call(s) with a known previous position, \
             {} on a first sighting; {} candidate(s)",
            a.host_calls, idle.host_calls, at_door.host_calls, first.host_calls, at_door.candidates
        );
        if at_door.candidates != 1 {
            return Err(format!("occupant at the door was not a candidate: {at_door:?}"));
        }
        Ok(())
    }
    .await;
    state::with_sessions(|s| s.remove(walker));
    state::with_repo(|r| r.remove(jar));
    for id in [PlayerId::from_u128(PLAYER_A), PlayerId::from_u128(PLAYER_B), walker] {
        players::forget_player(id);
    }
    result
}

// ---------------------------------------------------------------------------------------------
// pending_op_discard / pending_op_recovery
// ---------------------------------------------------------------------------------------------

fn attach_record(op: u64, new_cell_in_repo: bool) -> Result<(PendingOpRecord, JarRecord, JarRecord), String> {
    let single = JarAssembly::single();
    let wide = JarAssembly::cuboid(2, 1, 1).map_err(|e| e.to_string())?;
    let tid = JarId::from_u128(ID_TARGET);
    let sid = JarId::from_u128(ID_SOURCE);
    let target = record(tid, CELL_OLD_TARGET, Some(Face::North), &single, false, "world|minecraft:overworld")?;
    let source = record(sid, CELL_OLD_SOURCE, None, &single, false, "world|minecraft:overworld")?;
    let combined = record(tid, if new_cell_in_repo { CELL_NEW } else { CELL_NEW - 100 }, Some(Face::North), &wide, false, "world|minecraft:overworld")?;
    Ok((
        PendingOpRecord {
            op,
            data: OpData::Attach {
                target,
                combined: combined.clone(),
                source: Some(source.clone()),
                target_offset: [0, 0, 0],
                source_offset: [1, 0, 0],
            },
        },
        combined,
        source,
    ))
}

fn journal_file_ops() -> Result<usize, String> {
    let text = storage::read_text(storage::PENDING_OPS_FILE)
        .map_err(|e| format!("read {}: {e}", storage::PENDING_OPS_FILE))?
        .ok_or_else(|| format!("{} does not exist", storage::PENDING_OPS_FILE))?;
    PendingOps::from_json(&text).map(|j| j.len()).map_err(|e| e.to_string())
}

/// `pending_op_discard`: an operation whose records never reached the repository is dropped and
/// the journal file ends up empty.
pub async fn check_pending_op_discard(server: &Server) -> Result<(), String> {
    let (mut rec, _, _) = attach_record(OP_DISCARD, false)?;
    // `combined` is NOT in the global repository: the operation never took effect.
    if let OpData::Attach { combined, .. } = &mut rec.data {
        let id = JarId::from_u128(ID_DISCARD);
        *combined = record(id, CELL_NEW - 100, Some(Face::North), &JarAssembly::single(), false, "world|minecraft:overworld")?;
    }
    let before = state::with_combine(|c| c.journal.len()).unwrap_or(0);
    state::with_combine(|c| c.journal.add(rec.clone()));
    combine::persist_journal();
    if journal_file_ops()? != before.saturating_add(1) {
        return Err("the journal file does not contain the persisted operation".to_owned());
    }
    let summary = combine::recover_ops(server, &[rec]).await;
    if summary.discarded != 1 || summary.recomposed != 0 || summary.completed != 0 {
        return Err(format!("unexpected summary {summary:?}"));
    }
    if journal_file_ops()? != before {
        return Err("the discarded operation is still in the journal file".to_owned());
    }
    Ok(())
}

/// Starts `pending_op_recovery`: persists a fake attach operation whose new records are in the
/// repository but whose target snapshot is missing, runs the recovery routine and returns the
/// operation id to poll. [`verify_recovery`] checks the result.
pub async fn start_pending_op_recovery(server: &Server) -> Result<u64, String> {
    use pumpkin_plugin_api::world::resolve_block_state;
    let stone = resolve_block_state("minecraft:stone", &[]).ok_or("no stone state")?;
    let dirt = resolve_block_state("minecraft:dirt", &[]).ok_or("no dirt state")?;

    let (rec, combined, source) = attach_record(OP_RECOVERY, true)?;
    let tid = JarId::from_u128(ID_TARGET);

    // Old snapshots survive the "crash"; the new cell has none.
    let mut snap_t = Snapshot::new(SCALE);
    snap_t.set([2, 2, 2], stone);
    let mut snap_s = Snapshot::new(SCALE);
    snap_s.set([3, 4, 5], dirt);
    content::put(CELL_OLD_TARGET, snap_t);
    content::put(CELL_OLD_SOURCE, snap_s);
    content::forget_cell(CELL_NEW);

    // The records were switched and persisted (`combined` replaces the target, the source is
    // still there); two offline occupants stand in the old cells.
    state::with_repo(|r| {
        r.put(combined);
        r.put(source);
    });
    let session = |jar: JarId, pos: [f64; 3]| Session {
        jar,
        pos,
        yaw: 10.0,
        pitch: 5.0,
        pending_until: None,
    };
    let layout = world::active_layout();
    let old_t = CellGeo::from_record_with_layout(
        &match &rec.data {
            OpData::Attach { target, .. } => target.clone(),
            OpData::Detach { old, .. } => old.clone(),
        },
        layout.stride,
        layout.gap,
        layout.base_y,
    );
    let at = |m: [i32; 3], d: [f64; 3]| [f64::from(m[0]) + d[0], f64::from(m[1]) + d[1], f64::from(m[2]) + d[2]];
    state::with_sessions(|s| {
        s.insert(PlayerId::from_u128(PLAYER_A), session(tid, at(old_t.min, [5.5, 2.0, 5.5])));
    });

    state::with_combine(|c| c.journal.add(rec.clone()));
    combine::persist_journal();
    if journal_file_ops().is_err_and(|_| true) {
        return Err("could not persist the fake operation".to_owned());
    }
    let summary = combine::recover_ops(server, &[rec]).await;
    if summary.recomposed != 1 {
        return Err(format!("expected one recomposed operation, got {summary:?}"));
    }
    summary.last_op.ok_or_else(|| "recovery registered no operation".to_owned())
}

/// Verifies the outcome of [`start_pending_op_recovery`] after the compose job finished.
pub fn verify_recovery() -> Result<(), String> {
    use pumpkin_plugin_api::world::resolve_block_state;
    let stone = resolve_block_state("minecraft:stone", &[]).ok_or("no stone state")?;
    let dirt = resolve_block_state("minecraft:dirt", &[]).ok_or("no dirt state")?;
    let tid = JarId::from_u128(ID_TARGET);
    let sid = JarId::from_u128(ID_SOURCE);

    // The composed snapshot: stone from the target part, dirt shifted by one cell.
    let (got_stone, got_dirt) = content::with_snapshot(CELL_NEW, |s| {
        s.map(|s| (s.get([2, 2, 2]), s.get([SCALE + 3, 4, 5])))
    })
    .ok_or("the new cell has no snapshot after recovery")?;
    if got_stone != stone || got_dirt != dirt {
        return Err(format!("composed snapshot wrong: stone={got_stone} dirt={got_dirt}"));
    }
    // The persisted occupant was relocated into the new cell.
    let sess = state::with_sessions(|s| s.get(PlayerId::from_u128(PLAYER_A)).cloned())
        .flatten()
        .ok_or("the occupant's session vanished")?;
    let layout = world::active_layout();
    let new_rec = state::with_repo(|r| r.by_id(tid).cloned())
        .flatten()
        .ok_or("the combined record vanished")?;
    let new_geo = CellGeo::from_record_with_layout(&new_rec, layout.stride, layout.gap, layout.base_y);
    if sess.jar != tid || !new_geo.contains(sess.pos[0], sess.pos[1], sess.pos[2]) {
        return Err(format!("occupant not relocated into the new cell: {sess:?}"));
    }
    // Source record gone, reservations released, old snapshots forgotten, journal empty.
    if state::with_repo(|r| r.by_id(sid).is_some()).unwrap_or(true) {
        return Err("the source record was not removed".to_owned());
    }
    if hooks::is_reserved(tid) || hooks::is_reserved(sid) {
        return Err("a reservation was not released".to_owned());
    }
    for cell in [CELL_OLD_TARGET, CELL_OLD_SOURCE] {
        if !content::with_snapshot(cell, |s| s.is_none()) {
            return Err(format!("old snapshot of cell {cell} was not forgotten"));
        }
    }
    if state::with_combine(|c| c.journal.ops().iter().any(|o| o.op == OP_RECOVERY)).unwrap_or(true) {
        return Err("the operation is still journaled in memory".to_owned());
    }
    let remaining = journal_file_ops()?;
    let others = state::with_combine(|c| c.journal.len()).unwrap_or(0);
    if remaining != others {
        return Err(format!("{} lists {remaining} op(s), memory {others}", storage::PENDING_OPS_FILE));
    }
    Ok(())
}

/// Removes everything the recovery check created.
pub fn cleanup_recovery() {
    state::with_sessions(|s| s.remove(PlayerId::from_u128(PLAYER_A)));
    state::with_repo(|r| {
        r.remove(JarId::from_u128(ID_TARGET));
        r.remove(JarId::from_u128(ID_SOURCE));
    });
    hooks::release_all(&[JarId::from_u128(ID_TARGET), JarId::from_u128(ID_SOURCE)]);
    for cell in [CELL_OLD_TARGET, CELL_OLD_SOURCE, CELL_NEW] {
        content::forget_cell(cell);
    }
    let removed = state::with_combine(|c| {
        let a = c.journal.remove(OP_RECOVERY);
        let b = c.journal.remove(OP_DISCARD);
        a || b
    })
    .unwrap_or(false);
    if removed {
        combine::persist_journal();
    }
}
