//! Mirrors: players and mobs of one side of a jar shown on the other side as **real scaled NPC
//! entities** (Plan 10 C, PARITY D5).
//!
//! * `Dir::Out`: occupants (and mobs) inside the jar, shown in the outside world next to the
//!   jar at scale `1/S` to the jar's exterior viewers;
//! * `Dir::In`: players (and mobs) near the jar outside, shown inside around the cell at scale
//!   `S` to the occupants.
//!
//! A mirror is a real entity (a `mannequin` for a player, the source's own type for a mob), so
//! every client in range sees it and the server **saves it with its chunk**. Everything is built
//! around that fact:
//!
//! * it carries the custom-data tag `worldinajar:mirror = <source uuid>` so no other system
//!   (transfers, mirror collection, the scanner) ever treats it as a real entity;
//! * a persisted registry (`mirrors.json`) lists every live mirror; after a crash the entries
//!   are orphans and are removed through deferred `RemoveEntity` actions;
//! * a mirror exists only while its direction has at least one viewer;
//! * a slow sweep removes tagged entities that are not in the live table.
//!
//! No `Entity` handle is kept across ticks: a mirror (or a mobbed source) is looked up by entity
//! id (`world.get-entity-by-id`), the sources of a direction with one `world.get-entities-in-box`
//! (plan 16 phase 4, UPSTREAM E7 / E8).
//!
//! The skin of a player mirror is a per-viewer metadata packet (see
//! `wiaj_core::preview::wire::mannequin_skin_metadata`).

use std::collections::{HashMap, HashSet};

use pumpkin_plugin_api::common::{EntityPose, GameMode, Hand};
use pumpkin_plugin_api::java_packets::{CSetEntityMetadata, ClientboundPacket};
use pumpkin_plugin_api::player::JavaPlayer;
use pumpkin_plugin_api::text::TextComponent;
use pumpkin_plugin_api::uuid::Uuid;
use pumpkin_plugin_api::world::EquipmentSlot;
use pumpkin_plugin_api::{Attribute, Entity, EntityType, PersistentDataHolder, Player, Server};
use tracing::{debug, error, info, warn};
use wiaj_core::rotation::JarFrame;
use wiaj_core::deferred::Action;
use wiaj_core::ids::{JarId, PlayerId};
use wiaj_core::interior_geo::CellGeo;
use wiaj_core::preview::interior::{
    clamp_render_scale,
};
use wiaj_core::preview::mirror::{
    BodyPose, Dir, LABEL_RANGE, Look, LookChange, MAX_MOVES_PER_TICK, MIRROR_FIRE_TICKS, PROPS_REFRESH_TICKS, Pose,
    RecheckQueue, Registry, SLEEPER_PITCH, SWEEP_TICKS, TAG_KEY, TAG_NAMESPACE, in_box, is_mirrorable_type,
    look_change, name_shown, round_robin, select_nearest, uuid_from_hex, uuid_hex,
};
use wiaj_core::preview::wire::{ProfileSpec, mannequin_label_metadata, mannequin_skin_metadata};
use wiaj_core::record::JarRecord;

use crate::interior::world;
use crate::state::{self, PlayerSnapshot};
use crate::tick::{self, Budget};
use crate::transfer::mobs;
use crate::{deferred, storage};

/// File the live mirrors are listed in.
pub const REGISTRY_FILE: &str = "mirrors.json";
/// `(entity id, UUID)` of one mirror entity of a world.
type MirrorRef = (u32, (u64, u64));

/// Ticks between debounced registry saves.
const SAVE_DEBOUNCE_TICKS: u64 = 20;
/// Mirrors created per tick.
const MAX_CREATES_PER_TICK: u32 = 1;
/// Margin added to the query box around the targets.
const QUERY_MARGIN: f64 = 3.0;
/// A source whose mirror would stand farther than this from every viewer is not mirrored: the
/// client could not see it (entity tracking range is capped by its view distance) and its chunk
/// would not even be loaded, which would save the NPC to disk. 160 blocks = 10 chunks.
const MAX_MIRROR_DISTANCE: f64 = 160.0;
/// Half extent of the sweep box around every player.
const SWEEP_HALF: f64 = 64.0;
/// Players swept per sweep run.
const SWEEP_MAX_PLAYERS: usize = 16;
/// Ticks between re-reads of the skin texture of a mirrored player.
const SKIN_REFRESH_TICKS: u64 = 1200;
/// Ticks after which a skin packet is re-sent after the previous ones (the safety net: the server
/// re-sends its default profile whenever the entity enters a client's tracking range).
const SKIN_PERIOD_TICKS: u64 = 100;
/// Delays (ticks after a mirror appeared for a viewer) of the first skin packets.
const SKIN_STAGES: [u64; 4] = [2, 6, 14, 30];
/// Mirrors whose properties are refreshed per tick (the work is spread by `props_due`).
const PROPS_PER_TICK: usize = 8;
/// Sources whose look is read again per tick after an event (sneak, sprint, glide, swim).
const LOOKS_PER_TICK: usize = 16;
/// Arm swings forwarded to mirrors per tick.
const SWINGS_PER_TICK: usize = 16;
/// Ticks between two looks for mirrors that could not be removed.
const UNFOUND_CHECK_TICKS: u64 = 5;
/// Looks (made only while a player is near) before such a mirror is left to the sweep and the
/// next start.
const UNFOUND_CHECKS: u32 = 120;
/// Mirrors that could not be removed, remembered at most.
const UNFOUND_MAX: usize = 256;
/// Distance of a player to such a mirror that makes a look worthwhile (its chunk may be loaded).
const UNFOUND_NEAR: f64 = 128.0;

/// `(world, last position, UUID, looks left)` of a mirror that could not be removed.
type Unfound = (String, [f64; 3], (u64, u64), u32);
/// `(world, entity id, UUID)` of a live mirror or sleeper.
type Located = (String, u32, (u64, u64));
/// `(key, world, entity id, UUID, last position)` of a mirror about to be removed.
type RemovalRow = (MirrorKey, String, u32, (u64, u64), [f64; 3]);

/// Identity of one mirror: jar, direction and source (player id bits or entity UUID).
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
pub struct MirrorKey {
    /// The jar.
    pub jar: JarId,
    /// Direction.
    pub dir: Dir,
    /// Source UUID halves.
    pub source: (u64, u64),
}

/// What is mirrored.
#[derive(Clone, Debug)]
enum Kind {
    Player { id: PlayerId, name: String },
    Mob { entity_id: u32 },
}

#[derive(Clone, Debug)]
struct Skin {
    value: String,
    signature: Option<String>,
}

#[derive(Debug)]
struct Mirror {
    kind: Kind,
    world: String,
    entity_id: u32,
    uuid: (u64, u64),
    last: Option<Pose>,
    chunk: (i32, i32),
    props_due: u64,
    equip_sig: String,
    /// What the mirror shows (players; `None` for mobs, which copy everything `transfer::mobs`
    /// captures).
    look: Option<Look>,
    /// The player's name is shown over the mirror.
    name_shown: bool,
    skin: Option<Skin>,
    skin_due: u64,
    /// Last known position of the source (query boxes).
    src_pos: [f64; 3],
}

#[derive(Debug)]
struct Sleeper {
    entity_id: u32,
    uuid: (u64, u64),
    world: String,
    pos: [f64; 3],
    name: String,
    player: PlayerId,
    skin: Option<Skin>,
}

#[derive(Copy, Clone, Debug)]
struct SkinSchedule {
    next: u64,
    stage: u8,
}

/// Fake jar of the demo mirror.
const DEMO_JAR: JarId = JarId::from_u128(0x5e1f_7e57_0000_0000_0000_0000_0000_d3d0);
/// Ticks the demo mirror lives and moves.
const DEMO_TICKS: u64 = 30;

fn demo_key() -> MirrorKey {
    MirrorKey {
        jar: DEMO_JAR,
        dir: Dir::Out,
        source: (0x5e1f_7e57, 0xd3d0),
    }
}

/// Mirror runtime state.
#[derive(Debug, Default)]
pub struct MirrorState {
    mirrors: HashMap<MirrorKey, Mirror>,
    sleepers: HashMap<PlayerId, Sleeper>,
    registry: Registry,
    rr_cursor: usize,
    last_reconcile: u64,
    /// Tick of the last mirror creation and how many were made in it (plan 13 F: one per tick).
    create_tick: u64,
    created_in_tick: u32,
    last_sweep: u64,
    last_save: u64,
    skin_sent: HashMap<(u32, PlayerId), SkinSchedule>,
    /// Mirrored players whose look changed (events), read again within the tick budget.
    rechecks: RecheckQueue<PlayerId>,
    /// Arm swings of mirrored players waiting to be forwarded (one per player and hand).
    swings: Vec<(PlayerId, Hand)>,
    /// Players in spectator mode: never mirrored (other players do not see them either). Filled
    /// when a mirror is about to be created and by the game-mode event; emptied by that event and
    /// on quit.
    spectators: HashSet<PlayerId>,
    /// Mirrors that could not be removed (their chunk was unloaded, the entity saved with it):
    /// `(world, last position, UUID, checks left)`. The chunk loads again when a player comes
    /// back and the saved entity reappears; it is looked for at its last position every
    /// [`UNFOUND_CHECK_TICKS`] while a player is near, instead of waiting for the sweep.
    unfound: Vec<Unfound>,
    /// Host calls made by the mirror phase since start (selftest: zero while idle).
    pub host_calls: u64,
    /// Position updates applied since start.
    pub moves_total: u64,
    /// Host calls of the most recent tick that moved something.
    pub last_tick_calls: u64,
    /// Mirrors created since start.
    pub created_total: u64,
    /// Mirrors removed since start.
    pub removed_total: u64,
    /// The demo mirror of `/jar selftest mirror_demo` (bot scenario `mirrors_mobs`): runs until
    /// this tick, moving 0.1 block per tick along x from `demo_origin` in `demo_world`.
    demo_until: u64,
    demo_start: u64,
    demo_origin: [f64; 3],
    demo_world: String,
    /// Entities the last handle query returned.
    last_query_len: usize,
    demo_max_move_calls: u64,
    demo_max_other_calls: u64,
}

impl MirrorState {
    /// Number of live mirrors.
    #[must_use]
    pub fn len(&self) -> usize {
        self.mirrors.len().saturating_add(self.sleepers.len())
    }

    /// Entries of the persisted registry (selftest).
    #[must_use]
    pub fn registry_len(&self) -> usize {
        self.registry.len()
    }
}

// ---------------------------------------------------------------------------------------------
// Identification (used by every other system)
// ---------------------------------------------------------------------------------------------

/// Whether `entity` is a mirror (or sleeper) of this plugin; transfers, the mirror collection,
/// the scanner and the integrity code ignore such entities.
#[must_use]
pub fn is_mirror(entity: &Entity) -> bool {
    entity.has_custom_data(TAG_NAMESPACE, TAG_KEY)
}

fn uuid_pair(u: Uuid) -> (u64, u64) {
    (u.high, u.low)
}

fn player_pair(id: PlayerId) -> (u64, u64) {
    let b = id.as_u128();
    ((b >> 64) as u64, b as u64)
}

fn calls(n: u64) {
    state::with_mirrors(|m| m.host_calls = m.host_calls.saturating_add(n));
}

// ---------------------------------------------------------------------------------------------
// Lifecycle
// ---------------------------------------------------------------------------------------------

/// `on_load`: reads the registry; every entry is an orphan of the previous run (a clean shutdown
/// removes its mirrors and empties the registry) and becomes a deferred `RemoveEntity`.
pub fn init() {
    let loaded = match storage::read_checked(REGISTRY_FILE, "leftover mirrors are swept instead", Registry::from_json) {
        storage::Read::Loaded(r) => r,
        storage::Read::Missing | storage::Read::Corrupt { .. } | storage::Read::Unreadable(_) => Registry::new(),
    };
    let queued = queue_orphans(loaded).len();
    if queued > 0 {
        info!("{queued} preview mirror(s) of the previous run are queued for removal");
        storage::force_save_deferred();
    }
    save_registry(true);
}

/// Queues a deferred `RemoveEntity` per entry of `registry` (which is emptied) and returns the
/// queue ids.
fn queue_orphans(mut registry: Registry) -> Vec<u64> {
    registry
        .drain()
        .into_iter()
        .map(|o| {
            deferred::push(
                &o.world,
                Action::RemoveEntity {
                    pos: o.pos,
                    uuid: uuid_hex(o.uuid),
                },
            )
        })
        .collect()
}

/// Selftest `orphan_cleanup_flow`: the startup cleanup of a registry holding one fake orphan.
/// Returns `(registry entries left, queued ids)`; the caller removes the queued actions.
pub fn simulate_orphan_cleanup(world: &str, pos: [f64; 3], uuid: (u64, u64)) -> (usize, Vec<u64>) {
    let mut r = Registry::new();
    r.upsert(uuid, world, pos);
    // The same function `init` uses, on a registry parsed back from its own JSON.
    let parsed = r.to_json().ok().and_then(|j| Registry::from_json(&j).ok()).unwrap_or_default();
    let ids = queue_orphans(parsed);
    (r.len().saturating_sub(1), ids)
}

/// Selftest `mirror_registry_roundtrip`: a fake entry goes through the real persistence
/// (`mirrors.json`) and back; nothing of it is left behind.
pub fn registry_roundtrip(uuid: (u64, u64)) -> Result<(), String> {
    state::with_mirrors(|m| m.registry.upsert(uuid, "selftest_world", [1.5, 64.0, -7.25]));
    save_registry(true);
    let text = storage::read_text(REGISTRY_FILE)
        .map_err(|e| format!("read: {e}"))?
        .ok_or("mirrors.json was not written")?;
    let parsed = Registry::from_json(&text).map_err(|e| format!("parse: {e}"))?;
    let found = parsed.iter().find(|e| e.uuid == uuid).cloned();
    state::with_mirrors(|m| m.registry.remove(uuid));
    save_registry(true);
    let after = storage::read_text(REGISTRY_FILE)
        .map_err(|e| format!("read: {e}"))?
        .ok_or("mirrors.json vanished")?;
    let parsed_after = Registry::from_json(&after).map_err(|e| format!("parse after: {e}"))?;
    match found {
        Some(e) if e.world == "selftest_world" && e.pos == [1.5, 64.0, -7.25] && !parsed_after.contains(uuid) => Ok(()),
        other => Err(format!("entry after the roundtrip: {other:?}")),
    }
}

/// `(mirror host calls, mirrors alive, moves, creations)` (selftest / diagnostics).
#[must_use]
pub fn counters() -> (u64, usize, u64, u64) {
    state::with_mirrors(|m| (m.host_calls, m.len(), m.moves_total, m.created_total)).unwrap_or_default()
}

fn save_registry(force: bool) {
    let now = state::current_tick();
    let json = state::with_mirrors(|m| {
        if !force && now.saturating_sub(m.last_save) < SAVE_DEBOUNCE_TICKS {
            return None;
        }
        if !m.registry.take_dirty() && !force {
            return None;
        }
        m.last_save = now;
        match m.registry.to_json() {
            Ok(j) => Some(j),
            Err(err) => {
                error!("Failed to serialize {REGISTRY_FILE}: {err}");
                m.registry.mark_dirty();
                None
            }
        }
    })
    .flatten();
    let Some(json) = json else {
        return;
    };
    if let Err(err) = storage::write_atomic(REGISTRY_FILE, &json) {
        state::with_mirrors(|m| m.registry.mark_dirty());
        warn!("Failed to save {REGISTRY_FILE}: {err}");
    }
}

/// `on_unload`: removes every live mirror whose chunk is loaded; the rest stays in the registry
/// (the next start removes it).
pub fn on_unload(server: &Server) {
    let (all, sleepers): (Vec<Located>, Vec<Located>) =
        state::with_mirrors(|m| {
            (
                m.mirrors.values().map(|x| (x.world.clone(), x.entity_id, x.uuid)).collect(),
                m.sleepers.values().map(|x| (x.world.clone(), x.entity_id, x.uuid)).collect(),
            )
        })
        .unwrap_or_default();
    let mut by_world: HashMap<String, Vec<MirrorRef>> = HashMap::new(); // world -> (entity id, UUID)
    for (w, id, uuid) in all.into_iter().chain(sleepers) {
        by_world.entry(w).or_default().push((id, uuid));
    }
    for (world_name, ids) in by_world {
        let Some(world) = crate::worlds::by_key(server, &world_name) else {
            continue;
        };
        // UPSTREAM E7 (replaced, plan 16 phase 4): one lookup per id, not the world's entity list.
        let mut removed: HashSet<u32> = HashSet::new();
        for (id, _) in &ids {
            if let Some(e) = entity_by_id(&world, *id)
                && is_mirror(&e)
            {
                e.remove();
                removed.insert(*id);
            }
        }
        state::with_mirrors(|m| {
            for (id, uuid) in &ids {
                if removed.contains(id) {
                    m.registry.remove(*uuid);
                }
            }
        });
    }
    state::with_mirrors(|m| {
        m.mirrors.clear();
        m.sleepers.clear();
    });
    save_registry(true);
}

/// A viewer's client forgot its entities (world change, respawn, relog): the skin of every
/// mirror has to be sent again.
pub fn forget_viewer(player: PlayerId) {
    state::with_mirrors(|m| m.skin_sent.retain(|(_, v), _| *v != player));
}

/// `/jar reload`: mirrors follow the new caps and scales at the next reconcile.
pub fn on_reload() {
    state::with_mirrors(|m| {
        for mir in m.mirrors.values_mut() {
            mir.props_due = 0;
        }
        m.last_reconcile = 0;
    });
}

// ---------------------------------------------------------------------------------------------
// Activity: which (jar, direction) pairs have viewers
// ---------------------------------------------------------------------------------------------

struct Activity {
    jar: JarId,
    dir: Dir,
    rec: JarRecord,
    cell_min: [i32; 3],
    viewers: Vec<PlayerId>,
}

fn activities() -> Vec<Activity> {
    let cfg = state::config();
    let layout = world::active_layout();
    let mut seeds: Vec<(JarId, Dir, Vec<PlayerId>)> = Vec::new();
    state::with_preview(|p| {
        if cfg.preview.exterior.enabled
            && (cfg.preview.exterior.max_player_markers > 0 || cfg.preview.exterior.max_entities > 0)
        {
            for (jar, scene) in &p.scenes {
                if !scene.viewers.is_empty() {
                    seeds.push((*jar, Dir::Out, scene.viewers.iter().copied().collect()));
                }
            }
        }
        if cfg.preview.interior.enabled
            && (cfg.preview.interior.max_player_markers > 0 || cfg.preview.interior.max_entities > 0)
        {
            for (jar, scene) in &p.interior.scenes {
                if !scene.is_sealed() && !scene.viewers.is_empty() {
                    seeds.push((*jar, Dir::In, scene.viewers.iter().copied().collect()));
                }
            }
        }
    });
    let mut out = Vec::with_capacity(seeds.len());
    for (jar, dir, viewers) in seeds {
        let Some(rec) = state::with_repo(|r| r.by_id(jar).cloned()).flatten() else {
            continue;
        };
        if !rec.placed() {
            continue;
        }
        let geo = CellGeo::from_record_with_layout(&rec, layout.stride, layout.gap, layout.base_y);
        out.push(Activity {
            jar,
            dir,
            rec,
            cell_min: geo.min,
            viewers,
        });
    }
    out
}

// ---------------------------------------------------------------------------------------------
// Sources
// ---------------------------------------------------------------------------------------------

#[derive(Clone, Debug)]
enum SrcKind {
    Player { id: PlayerId, name: String },
    Mob { entity_id: u32, etype: EntityType },
}

#[derive(Clone, Debug)]
struct Src {
    key: MirrorKey,
    kind: SrcKind,
    /// Source pose in its own world.
    pose: Pose,
}

/// Plan 19 §2.8: through the jar frame, so a turned jar turns the marker's position and yaw;
/// at rotation 0 this is exactly the old `occupant_marker_pos` / `outside_marker_pos`.
fn map_pose(act: &Activity, src: Pose) -> Pose {
    let frame = JarFrame::of_record(&act.rec, act.cell_min);
    let (pos, yaw) = match act.dir {
        Dir::Out => (frame.to_outside(src.pos), frame.yaw_to_outside(src.yaw)),
        Dir::In => (frame.to_interior(src.pos), frame.yaw_to_interior(src.yaw)),
    };
    Pose {
        pos,
        yaw,
        pitch: src.pitch,
    }
}

fn mirror_scale(act: &Activity) -> f64 {
    let s = f64::from(act.rec.scale().max(1));
    clamp_render_scale(match act.dir {
        Dir::Out => 1.0 / s,
        Dir::In => s,
    })
}

fn target_world(act: &Activity) -> String {
    match act.dir {
        Dir::Out => act.rec.world().to_owned(),
        Dir::In => world::world_name(),
    }
}

fn dist2(a: [f64; 3], b: [f64; 3]) -> f64 {
    (0..3).map(|i| (a.get(i).copied().unwrap_or(0.0) - b.get(i).copied().unwrap_or(0.0)).powi(2)).sum()
}

fn viewer_positions(act: &Activity, by_id: &HashMap<PlayerId, &PlayerSnapshot>) -> Vec<[f64; 3]> {
    act.viewers.iter().filter_map(|v| by_id.get(v).map(|s| s.pos)).collect()
}

fn nearest_viewer_dist(at: [f64; 3], viewers: &[[f64; 3]]) -> f64 {
    viewers.iter().map(|v| dist2(at, *v)).fold(f64::INFINITY, f64::min)
}

/// Player sources of `act` (state and the shared player cache only).
fn player_sources(act: &Activity, players: &[PlayerSnapshot], by_id: &HashMap<PlayerId, &PlayerSnapshot>) -> Vec<(f64, Src)> {
    let cfg = state::config();
    let interior_world = world::world_name();
    let viewer_pos = viewer_positions(act, by_id);
    let mut out: Vec<(f64, Src)> = Vec::new();
    // Plan 11: a plugin spectator has a sleeping stand-in; it gets no marker of its own. A
    // player in spectator mode is not seen by others: no mirror either (plan 17 phase 5).
    let mut spectating = crate::spectator::recovery_ids();
    spectating.extend(state::with_mirrors(|m| m.spectators.iter().copied().collect::<Vec<_>>()).unwrap_or_default());
    match act.dir {
        Dir::Out => {
            if cfg.preview.exterior.max_player_markers <= 0 {
                return out;
            }
            let occupants: Vec<PlayerId> = state::with_sessions(|s| {
                s.occupants_of(act.jar)
                    .filter(|p| s.get(*p).is_some_and(|se| se.pending_until.is_none()))
                    .collect()
            })
            .unwrap_or_default();
            for pid in occupants {
                if spectating.contains(&pid) {
                    continue;
                }
                let Some(snap) = by_id.get(&pid) else { continue };
                let pose = if snap.world_name == interior_world {
                    Pose {
                        pos: snap.pos,
                        yaw: snap.yaw,
                        pitch: snap.pitch,
                    }
                } else if crate::interior::trip::suspended_jar(pid, &snap.world_name).is_some()
                    && let Some((_, pos, yaw, pitch)) = crate::interior::trip::position(pid)
                {
                    // Plan 17: on a trip the miniature stays where the player left the room.
                    Pose { pos, yaw, pitch }
                } else {
                    continue;
                };
                let mapped = map_pose(act, pose);
                let near = nearest_viewer_dist(mapped.pos, &viewer_pos);
                if near > MAX_MIRROR_DISTANCE * MAX_MIRROR_DISTANCE {
                    continue;
                }
                out.push((
                    near,
                    Src {
                        key: MirrorKey {
                            jar: act.jar,
                            dir: Dir::Out,
                            source: player_pair(pid),
                        },
                        kind: SrcKind::Player {
                            id: pid,
                            name: snap.name.clone(),
                        },
                        pose,
                    },
                ));
            }
        }
        Dir::In => {
            if !cfg.preview.interior.show_players || cfg.preview.interior.max_player_markers <= 0 {
                return out;
            }
            let center = act.rec.outside_center();
            let r = f64::from(cfg.preview.interior.outside_radius);
            for snap in players {
                if snap.world_name != act.rec.world() || act.viewers.contains(&snap.id) || spectating.contains(&snap.id) {
                    continue;
                }
                let d2 = dist2(snap.pos, center);
                let box_ok = (0..3).all(|i| (snap.pos.get(i).copied().unwrap_or(0.0) - center.get(i).copied().unwrap_or(0.0)).abs() <= r);
                if !box_ok || d2 > r * r {
                    continue;
                }
                let mapped = map_pose(
                    act,
                    Pose {
                        pos: snap.pos,
                        yaw: snap.yaw,
                        pitch: snap.pitch,
                    },
                );
                let near = nearest_viewer_dist(mapped.pos, &viewer_pos);
                if near > MAX_MIRROR_DISTANCE * MAX_MIRROR_DISTANCE {
                    continue;
                }
                out.push((
                    near,
                    Src {
                        key: MirrorKey {
                            jar: act.jar,
                            dir: Dir::In,
                            source: player_pair(snap.id),
                        },
                        kind: SrcKind::Player {
                            id: snap.id,
                            name: snap.name.clone(),
                        },
                        pose: Pose {
                            pos: snap.pos,
                            yaw: snap.yaw,
                            pitch: snap.pitch,
                        },
                    },
                ));
            }
        }
    }
    out
}

/// A non-player source found by a world query, with its live handle.
struct EntSrc {
    src: Src,
    entity: Entity,
}

/// The world a mob source of `act` lives in.
fn source_world(act: &Activity) -> String {
    match act.dir {
        Dir::Out => world::world_name(),
        Dir::In => act.rec.world().to_owned(),
    }
}

/// Entities of the source side of `act`: living, non-player, mirrorable, not mirrors themselves,
/// inside the interior (Out) / within the radius of the jar (In).
fn entity_sources(server: &Server, act: &Activity, players: &[PlayerSnapshot], cap_calls: &mut u64) -> Vec<(f64, EntSrc)> {
    let cfg = state::config();
    let (cap, anchor_world) = match act.dir {
        Dir::Out => (cfg.preview.exterior.max_entities, world::world_name()),
        Dir::In => (cfg.preview.interior.max_entities, act.rec.world().to_owned()),
    };
    if cap <= 0 {
        return Vec::new();
    }
    let geo = CellGeo::from_record_with_layout(
        &act.rec,
        world::active_layout().stride,
        world::active_layout().gap,
        world::active_layout().base_y,
    );
    let (bmin, bmax) = geo.block_bounds();
    let (region_min, region_max) = match act.dir {
        Dir::Out => (
            [f64::from(bmin[0]), f64::from(bmin[1]), f64::from(bmin[2])],
            [f64::from(bmax[0]) + 1.0, f64::from(bmax[1]) + 1.0, f64::from(bmax[2]) + 1.0],
        ),
        Dir::In => {
            let c = act.rec.outside_center();
            let r = f64::from(cfg.preview.interior.outside_radius);
            ([c[0] - r, c[1] - r, c[2] - r], [c[0] + r, c[1] + r, c[2] + r])
        }
    };
    let center = [
        (region_min[0] + region_max[0]) / 2.0,
        (region_min[1] + region_max[1]) / 2.0,
        (region_min[2] + region_max[2]) / 2.0,
    ];
    let half = [
        (region_max[0] - region_min[0]) / 2.0 + QUERY_MARGIN,
        (region_max[1] - region_min[1]) / 2.0 + QUERY_MARGIN,
        (region_max[2] - region_min[2]) / 2.0 + QUERY_MARGIN,
    ];
    let raw = query_entities(server, &anchor_world, center, half, cap_calls);
    let by_id: HashMap<PlayerId, &PlayerSnapshot> = players.iter().map(|s| (s.id, s)).collect();
    let viewer_pos = viewer_positions(act, &by_id);
    let mut out: Vec<(f64, EntSrc)> = Vec::new();
    for e in raw {
        let etype = e.get_type();
        let key = mobs::entity_type_key(etype);
        *cap_calls = cap_calls.saturating_add(2);
        if matches!(etype, EntityType::Player) || !is_mirrorable_type(&key) || !e.is_living() {
            continue;
        }
        *cap_calls = cap_calls.saturating_add(1);
        if is_mirror(&e) {
            continue;
        }
        let p = e.get_position();
        let pos = [p.0, p.1, p.2];
        *cap_calls = cap_calls.saturating_add(1);
        if !in_box(pos, region_min, region_max) {
            continue;
        }
        if act.dir == Dir::Out && !geo.contains(pos[0], pos[1], pos[2]) {
            continue;
        }
        let (id, uuid) = (e.get_id(), uuid_pair(e.get_uuid()));
        let pose = Pose {
            pos,
            yaw: e.get_yaw(),
            pitch: e.get_pitch(),
        };
        *cap_calls = cap_calls.saturating_add(4);
        let mapped = map_pose(act, pose);
        let dist = nearest_viewer_dist(mapped.pos, &viewer_pos);
        if dist > MAX_MIRROR_DISTANCE * MAX_MIRROR_DISTANCE {
            continue;
        }
        out.push((
            dist,
            EntSrc {
                src: Src {
                    key: MirrorKey {
                        jar: act.jar,
                        dir: act.dir,
                        source: uuid,
                    },
                    kind: SrcKind::Mob {
                        entity_id: id,
                        etype,
                    },
                    pose,
                },
                entity: e,
            },
        ));
    }
    out
}

// UPSTREAM E8 (replaced, plan 16 phase 4): native `world.get-entities-in-box`; before, the
// entities around the nearest player (`get_nearby_entities`), or the world's whole entity list.
/// The entities whose box meets `center ± half` in `world_name` (two host calls).
fn query_entities(server: &Server, world_name: &str, center: [f64; 3], half: [f64; 3], cap_calls: &mut u64) -> Vec<Entity> {
    *cap_calls = cap_calls.saturating_add(2);
    let Some(world) = crate::worlds::by_key(server, world_name) else {
        return Vec::new();
    };
    world.get_entities_in_box(
        (center[0] - half[0], center[1] - half[1], center[2] - half[2]),
        (center[0] + half[0], center[1] + half[1], center[2] + half[2]),
    )
}

/// The entity with runtime id `id` in `world` (native `world.get-entity-by-id`).
fn entity_by_id(world: &pumpkin_plugin_api::World, id: u32) -> Option<Entity> {
    world.get_entity_by_id(i32::try_from(id).ok()?)
}

// UPSTREAM E7 (replaced, plan 16 phase 4): native `world.get-entity-by-id`.
/// Handles of the entities `targets` (`id`, last position) in `world_name`, by id.
fn fetch_handles(server: &Server, world_name: &str, targets: &[(u32, [f64; 3])], cap_calls: &mut u64) -> HashMap<u32, Entity> {
    let mut found: HashMap<u32, Entity> = HashMap::new();
    if targets.is_empty() {
        return found;
    }
    *cap_calls = cap_calls.saturating_add(1);
    let Some(world) = crate::worlds::by_key(server, world_name) else {
        return found;
    };
    for (id, _) in targets {
        *cap_calls = cap_calls.saturating_add(1);
        if let Some(e) = entity_by_id(&world, *id) {
            found.insert(*id, e);
        }
    }
    let k = found.len();
    state::with_mirrors(|m| m.last_query_len = k);
    found
}

// ---------------------------------------------------------------------------------------------
// Creating, configuring and removing mirrors
// ---------------------------------------------------------------------------------------------

/// Spawns an NPC of `etype` in `world_name`: tagged, no gravity, invulnerable, silent, AI off,
/// scaled. Returns the handle (valid for this call frame only).
#[allow(clippy::too_many_arguments)]
async fn spawn_npc(
    server: &Server,
    world_name: &str,
    etype: EntityType,
    pos: [f64; 3],
    pose: Pose,
    scale: f64,
    tag: &str,
    cap_calls: &mut u64,
) -> Option<Entity> {
    let world = crate::worlds::by_key(server, world_name)?;
    let entity = world.spawn_entity(etype, (pos[0], pos[1], pos[2])).await;
    entity.set_string(TAG_NAMESPACE, TAG_KEY, tag).await;
    entity.set_has_gravity(false);
    entity.set_invulnerable(true);
    entity.set_silent(true);
    entity.set_rotation(pose.yaw, pose.pitch);
    if let Some(living) = entity.as_living() {
        living.set_attribute_base(Attribute::Scale, scale);
        if let Some(mob) = living.as_mob() {
            mob.set_ai_disabled(true);
        }
    }
    entity.set_velocity((0.0, 0.0, 0.0));
    *cap_calls = cap_calls.saturating_add(14);
    Some(entity)
}

async fn slot_signature(stack: Option<&pumpkin_plugin_api::ItemStack>) -> String {
    match stack {
        Some(s) if !crate::items::is_empty_stack(Some(s)).await => format!("{}x{}", s.get_registry_key().await, s.get_count().await),
        _ => String::new(),
    }
}

fn body_pose(p: EntityPose) -> BodyPose {
    match p {
        EntityPose::Crouching => BodyPose::Crouching,
        EntityPose::Swimming => BodyPose::Swimming,
        EntityPose::FallFlying => BodyPose::FallFlying,
        EntityPose::Sleeping => BodyPose::Sleeping,
        _ => BodyPose::Standing,
    }
}

fn api_pose(p: BodyPose) -> EntityPose {
    match p {
        BodyPose::Standing => EntityPose::Standing,
        BodyPose::Crouching => EntityPose::Crouching,
        BodyPose::Swimming => EntityPose::Swimming,
        BodyPose::FallFlying => EntityPose::FallFlying,
        BodyPose::Sleeping => EntityPose::Sleeping,
    }
}

/// What other players see of `player` (8 host calls).
fn read_look(player: &Player, cap_calls: &mut u64) -> Look {
    let pe = player.as_entity();
    *cap_calls = cap_calls.saturating_add(9);
    Look {
        pose: body_pose(pe.get_pose()),
        sneaking: pe.is_sneaking(),
        sprinting: pe.is_sprinting(),
        swimming: pe.is_swimming(),
        gliding: pe.is_fall_flying(),
        invisible: pe.is_invisible(),
        glowing: pe.is_glowing(),
        burning: pe.is_on_fire(),
    }
}

/// Makes `mirror` show `new` (only the setters [`look_change`] lists). A burning mirror gets its
/// fire ticks again on every call: the host counts them down and recomputes the flag every tick.
async fn apply_look(mirror: &Entity, old: Option<Look>, new: Look, cap_calls: &mut u64) {
    let c: LookChange = look_change(old, new);
    if c.pose {
        mirror.set_pose(api_pose(new.pose)).await;
    }
    if c.sneaking {
        mirror.set_sneaking(new.sneaking);
    }
    if c.sprinting {
        mirror.set_sprinting(new.sprinting);
    }
    if c.swimming {
        mirror.set_swimming(new.swimming).await;
    }
    if c.gliding {
        mirror.set_fall_flying(new.gliding);
    }
    if c.invisible {
        mirror.set_invisible(new.invisible);
    }
    if c.glowing {
        mirror.set_glowing(new.glowing);
    }
    if c.burning || new.burning {
        mirror.set_fire_ticks(if new.burning { MIRROR_FIRE_TICKS } else { 0 });
    }
    *cap_calls = cap_calls.saturating_add(u64::from(c.count()) + u64::from(new.burning && !c.burning));
}

/// Shows `name` over `mirror` or no text at all (custom name cleared, not visible).
fn apply_name(mirror: &Entity, name: Option<&str>, cap_calls: &mut u64) {
    match name {
        Some(n) => {
            mirror.set_custom_name(TextComponent::text(n));
            mirror.set_custom_name_visible(true);
        }
        None => {
            mirror.clear_custom_name();
            mirror.set_custom_name_visible(false);
        }
    }
    *cap_calls = cap_calls.saturating_add(2);
}

/// Copies the visible state of a real player onto its mannequin: look (pose, flags, fire), the
/// name when names are on, and (when changed) the equipment. `shown` is what the mirror shows
/// (`None` for a fresh entity). Returns the new `(equipment signature, look, name shown)`.
#[allow(clippy::too_many_arguments)]
async fn apply_player_props(
    player: &Player,
    mirror: &Entity,
    name: &str,
    dir: Dir,
    old_equip: &str,
    shown: Option<(Look, bool)>,
    cap_calls: &mut u64,
) -> (String, Look, bool) {
    let look = read_look(player, cap_calls).for_mirror(dir);
    apply_look(mirror, shown.map(|(l, _)| l), look, cap_calls).await;
    let named = name_shown(state::config().preview.markers.names, look);
    if shown.is_none_or(|(_, was)| was != named) {
        apply_name(mirror, named.then_some(name), cap_calls);
    }
    // Equipment: main hand, off hand, boots, leggings, chestplate, helmet.
    let reads: [(EquipmentSlot, Option<pumpkin_plugin_api::ItemStack>); 6] = [
        (EquipmentSlot::MainHand, player.get_item_in_hand(Hand::Right)),
        (EquipmentSlot::OffHand, player.get_inventory_item(40)),
        (EquipmentSlot::Feet, player.get_inventory_item(36)),
        (EquipmentSlot::Legs, player.get_inventory_item(37)),
        (EquipmentSlot::Chest, player.get_inventory_item(38)),
        (EquipmentSlot::Head, player.get_inventory_item(39)),
    ];
    *cap_calls = cap_calls.saturating_add(8);
    let mut sigs = Vec::with_capacity(reads.len());
    for (_, s) in &reads {
        sigs.push(slot_signature(s.as_ref()).await);
    }
    let sig = sigs.join("|");
    if sig != old_equip
        && let Some(living) = mirror.as_living()
    {
        for (slot, stack) in reads {
            let stack = match stack {
                Some(s) if !crate::items::is_empty_stack(Some(&s)).await => Some(s),
                _ => None,
            };
            living.set_equipment(slot, stack).await;
        }
        *cap_calls = cap_calls.saturating_add(7);
    }
    (sig, look, named)
}

/// A mob mirror keeps the mob's own name only when names are on (`transfer::mobs::apply` copies
/// the source's custom name and its visibility).
fn hide_mob_name(mirror: &Entity, cap_calls: &mut u64) {
    if !state::config().preview.markers.names {
        apply_name(mirror, None, cap_calls);
    }
}

fn read_skin(player: &Player, cap_calls: &mut u64) -> Option<Skin> {
    *cap_calls = cap_calls.saturating_add(1);
    player.get_skin().map(|s| Skin {
        value: s.value,
        signature: s.signature,
    })
}

/// Creates the mirror of `src` for `act`. `handle` is the live source entity for a mob.
#[allow(clippy::too_many_arguments)]
async fn create_mirror(
    server: &Server,
    act: &Activity,
    src: &Src,
    handle: Option<&Entity>,
    now: u64,
    cap_calls: &mut u64,
) -> bool {
    let want = map_pose(act, src.pose);
    let scale = mirror_scale(act);
    let world_name = target_world(act);
    let tag = uuid_hex(src.key.source);
    let (etype, kind) = match &src.kind {
        SrcKind::Player { id, name } => (EntityType::Mannequin, Kind::Player { id: *id, name: name.clone() }),
        SrcKind::Mob { entity_id, etype } => (*etype, Kind::Mob { entity_id: *entity_id }),
    };
    // A player source is read before anything is spawned: a spectator is never mirrored.
    let source_player = match &src.kind {
        SrcKind::Player { id, .. } => {
            *cap_calls = cap_calls.saturating_add(3);
            let Some(player) = server.get_player_by_uuid(state::uuid_from_player_id(*id)) else {
                return false;
            };
            if matches!(player.get_gamemode(), GameMode::Spectator) {
                note_spectator(*id, true);
                return false;
            }
            Some(player)
        }
        SrcKind::Mob { .. } => None,
    };
    let Some(entity) = spawn_npc(server, &world_name, etype, want.pos, want, scale, &tag, cap_calls).await else {
        return false;
    };
    let uuid = uuid_pair(entity.get_uuid());
    let entity_id = entity.get_id();
    let mut equip_sig = String::new();
    let mut look = None;
    let mut named = false;
    let mut skin = None;
    match (&src.kind, handle) {
        (SrcKind::Player { name, .. }, _) => {
            if let Some(player) = &source_player {
                let (sig, l, n) = apply_player_props(player, &entity, name, act.dir, "", None, cap_calls).await;
                equip_sig = sig;
                look = Some(l);
                named = n;
                if state::config().preview.markers.skins {
                    skin = read_skin(player, cap_calls);
                }
            }
        }
        (SrcKind::Mob { .. }, Some(source)) => {
            if let Some(cap) = mobs::capture(source).await {
                *cap_calls = cap_calls.saturating_add(40);
                mobs::apply(&entity, &cap.props, cap.equipment, want.yaw, want.pitch).await;
                hide_mob_name(&entity, cap_calls);
                // The mirror is a decoration: keep it inert whatever the source did.
                entity.set_has_gravity(false);
                entity.set_invulnerable(true);
                entity.set_silent(true);
                entity.set_velocity((0.0, 0.0, 0.0));
                if let Some(mob) = entity.as_living().and_then(|l| l.as_mob()) {
                    mob.set_ai_disabled(true);
                }
            }
        }
        _ => {}
    }
    debug!("mirror created: jar {} {:?} source {} -> entity {entity_id} in '{world_name}' at {:?} scale {scale}", act.jar, act.dir, uuid_hex(src.key.source), want.pos);
    let chunk = ((want.pos[0] / 16.0).floor() as i32, (want.pos[2] / 16.0).floor() as i32);
    state::with_mirrors(|m| {
        m.registry.upsert(uuid, &world_name, want.pos);
        m.created_total = m.created_total.saturating_add(1);
        m.mirrors.insert(
            src.key,
            Mirror {
                kind,
                world: world_name.clone(),
                entity_id,
                uuid,
                last: Some(want),
                chunk,
                props_due: now.saturating_add(PROPS_REFRESH_TICKS),
                equip_sig,
                look,
                name_shown: named,
                skin,
                skin_due: now.saturating_add(SKIN_REFRESH_TICKS),
                src_pos: src.pose.pos,
            },
        );
    });
    true
}

/// Removes the mirrors `keys` (host calls); the mirror table and the registry forget them.
fn remove_mirrors(server: &Server, keys: &[MirrorKey], cap_calls: &mut u64) {
    if keys.is_empty() {
        return;
    }
    let infos: Vec<RemovalRow> = state::with_mirrors(|m| {
        keys.iter()
            .filter_map(|k| m.mirrors.get(k).map(|x| (*k, x.world.clone(), x.entity_id, x.uuid, x.last.map_or(x.src_pos, |p| p.pos))))
            .collect()
    })
    .unwrap_or_default();
    let mut by_world: HashMap<String, Vec<(u32, [f64; 3])>> = HashMap::new();
    for (_, w, id, _, pos) in &infos {
        by_world.entry(w.clone()).or_default().push((*id, *pos));
    }
    let mut gone: HashSet<u32> = HashSet::new();
    for (w, targets) in &by_world {
        let handles = fetch_handles(server, w, targets, cap_calls);
        for (id, e) in handles {
            if is_mirror(&e) {
                e.remove();
                *cap_calls = cap_calls.saturating_add(2);
            }
            gone.insert(id);
        }
    }
    debug!("mirrors removed: {} ({} found and removed in the world)", infos.len(), gone.len());
    state::with_mirrors(|m| {
        for (k, _, id, uuid, _) in &infos {
            m.mirrors.remove(k);
            // A mirror that could not be found keeps its registry entry: its chunk may be
            // unloaded and the entity saved; the next start removes it, and it is looked for
            // again when its chunk is back (`step_unfound`).
            if gone.contains(id) {
                m.registry.remove(*uuid);
            } else if m.unfound.len() < UNFOUND_MAX {
                let pos = infos.iter().find(|r| r.3 == *uuid).map_or([0.0; 3], |r| r.4);
                let world = infos.iter().find(|r| r.3 == *uuid).map(|r| r.1.clone()).unwrap_or_default();
                m.unfound.push((world, pos, *uuid, UNFOUND_CHECKS));
            }
            m.removed_total = m.removed_total.saturating_add(1);
        }
    });
}

// ---------------------------------------------------------------------------------------------
// The tick phase
// ---------------------------------------------------------------------------------------------

/// A mirror that has to move to `want`.
struct MoveJob {
    key: MirrorKey,
    world: String,
    entity_id: u32,
    want: Pose,
    from: [f64; 3],
    /// Rotation last applied (the rotation call is skipped when it did not change).
    from_rot: Option<(f32, f32)>,
}

/// Tick phase: creates, moves, refreshes and removes mirrors of the active directions. With no
/// viewer anywhere (and no mirror alive) it returns before any host call.
pub async fn tick(server: &Server, _budget: &mut Budget) {
    let now = state::current_tick();
    let acts = activities();
    let alive = state::with_mirrors(|m| !m.mirrors.is_empty() || !m.sleepers.is_empty()).unwrap_or(false);
    if acts.is_empty() && !alive {
        save_registry(false);
        return;
    }
    let players = tick::cached_players(server);
    let cfg = state::config();
    let period = u64::try_from(cfg.preview.update_ticks.max(1)).unwrap_or(5);
    let reconcile = state::with_mirrors(|m| {
        let due = now.saturating_sub(m.last_reconcile) >= period;
        if due {
            m.last_reconcile = now;
        }
        due
    })
    .unwrap_or(false);
    let mut call_count: u64 = 0;
    let by_id: HashMap<PlayerId, &PlayerSnapshot> = players.iter().map(|s| (s.id, s)).collect();

    // 1. Directions without viewers lose their mirrors at once.
    let mut active: HashSet<(JarId, Dir)> = acts.iter().map(|a| (a.jar, a.dir)).collect();
    let demo_on = state::with_mirrors(|m| m.demo_until > now).unwrap_or(false);
    if demo_on {
        active.insert((DEMO_JAR, Dir::Out));
    }
    let stale: Vec<MirrorKey> = state::with_mirrors(|m| {
        m.mirrors
            .keys()
            .filter(|k| !active.contains(&(k.jar, k.dir)))
            .copied()
            .collect()
    })
    .unwrap_or_default();
    remove_mirrors(server, &stale, &mut call_count);

    // 2. Per active direction: reconcile the sources and collect the poses.
    let mut candidates: Vec<MoveJob> = Vec::new();
    if demo_on {
        step_demo(now, &mut candidates);
    }
    for act in &acts {
        step_activity(server, act, &players, &by_id, now, reconcile, &mut call_count, &mut candidates).await;
    }

    // 3. Movement: the round-robin window of at most 128 updates.
    let had_moves = !candidates.is_empty();
    if !candidates.is_empty() {
        let start = state::with_mirrors(|m| m.rr_cursor).unwrap_or(0);
        let (window, next) = round_robin(candidates.len(), start, MAX_MOVES_PER_TICK);
        state::with_mirrors(|m| m.rr_cursor = next);
        let mut jobs: Vec<MoveJob> = Vec::with_capacity(window.len());
        let mut slots: Vec<Option<MoveJob>> = candidates.into_iter().map(Some).collect();
        for i in window {
            if let Some(job) = slots.get_mut(i).and_then(Option::take) {
                jobs.push(job);
            }
        }
        apply_moves(server, jobs, &mut call_count).await;
    }

    // 4. Properties, skins, sweep, registry.
    refresh_props(server, &acts, now, &mut call_count).await;
    send_labels(server, &acts, &players, now, &mut call_count).await;
    step_looks(server, now, &mut call_count).await;
    step_swings(server, &mut call_count).await;
    if now.is_multiple_of(UNFOUND_CHECK_TICKS) {
        step_unfound(server, &players, &mut call_count);
    }
    if now.saturating_sub(state::with_mirrors(|m| m.last_sweep).unwrap_or(0)) >= SWEEP_TICKS {
        state::with_mirrors(|m| m.last_sweep = now);
        sweep(server, &players, &mut call_count);
    }
    let demo_report = state::with_mirrors(|m| {
        m.host_calls = m.host_calls.saturating_add(call_count);
        if call_count > 0 {
            m.last_tick_calls = call_count;
        }
        if m.demo_until > 0 {
            if had_moves {
                m.demo_max_move_calls = m.demo_max_move_calls.max(call_count);
            } else {
                m.demo_max_other_calls = m.demo_max_other_calls.max(call_count);
            }
            if now >= m.demo_until && !m.mirrors.contains_key(&demo_key()) {
                let out = (m.demo_max_move_calls, m.demo_max_other_calls, m.last_query_len);
                m.demo_until = 0;
                return Some(out);
            }
        }
        None
    })
    .flatten();
    if let Some((moves, other, k)) = demo_report {
        info!(
            "SELFTEST INFO mirror_demo: finished; one moving mirror cost at most {moves} counted host calls per tick (anchored query path, {k} entity(ies) listed by the last query), the removal tick {other}"
        );
    }
    save_registry(false);
}

/// The demo mirror moves 0.1 block per tick along x.
fn step_demo(now: u64, out: &mut Vec<MoveJob>) {
    state::with_mirrors(|m| {
        let Some(mir) = m.mirrors.get(&demo_key()) else {
            return;
        };
        let steps = now.saturating_sub(m.demo_start) as f64;
        let pos = [m.demo_origin[0] + 0.1 * steps, m.demo_origin[1], m.demo_origin[2]];
        let want = Pose {
            pos,
            yaw: 0.0,
            pitch: 0.0,
        };
        if mir.last.is_none_or(|l| !l.same(&want)) {
            out.push(MoveJob {
                key: demo_key(),
                world: mir.world.clone(),
                entity_id: mir.entity_id,
                want,
                from: mir.last.map_or(mir.src_pos, |l| l.pos),
                from_rot: mir.last.map(|l| (l.yaw, l.pitch)),
            });
        }
    });
}

/// `/jar selftest mirror_demo`: spawns a miniature cow 2 blocks east of the first online player,
/// moves it for [`DEMO_TICKS`] ticks through the real move path (anchored query, teleport) and
/// removes it through the real stale-removal path. The bot scenario `mirrors_mobs` watches it.
pub async fn start_demo(server: &Server) -> Result<(), String> {
    let players = tick::cached_players(server);
    let snap = players.first().ok_or("no player online")?;
    let origin = [snap.pos[0] + 2.0, snap.pos[1], snap.pos[2]];
    let now = state::current_tick();
    let key = demo_key();
    let mut c = 0u64;
    let pose = Pose {
        pos: origin,
        yaw: 0.0,
        pitch: 0.0,
    };
    let entity = spawn_npc(
        server,
        &snap.world_name,
        EntityType::Cow,
        origin,
        pose,
        clamp_render_scale(1.0 / 32.0),
        &uuid_hex(key.source),
        &mut c,
    )
    .await.ok_or("could not spawn the demo mirror")?;
    let uuid = uuid_pair(entity.get_uuid());
    let entity_id = entity.get_id();
    state::with_mirrors(|m| {
        m.registry.upsert(uuid, &snap.world_name, origin);
        m.demo_until = now.saturating_add(DEMO_TICKS);
        m.demo_start = now;
        m.demo_origin = origin;
        m.demo_world = snap.world_name.clone();
        m.demo_max_move_calls = 0;
        m.demo_max_other_calls = 0;
        m.mirrors.insert(
            key,
            Mirror {
                kind: Kind::Mob { entity_id: 0 },
                world: snap.world_name.clone(),
                entity_id,
                uuid,
                last: Some(pose),
                chunk: ((origin[0] / 16.0).floor() as i32, (origin[2] / 16.0).floor() as i32),
                props_due: u64::MAX,
                equip_sig: String::new(),
                look: None,
                name_shown: false,
                skin: None,
                skin_due: u64::MAX,
                src_pos: origin,
            },
        );
    });
    Ok(())
}

#[allow(clippy::too_many_arguments, clippy::too_many_lines)]
/// At most one mirror is created per tick (a creation is a spawn plus a dozen property calls, a
/// few milliseconds); a source that has to wait is picked up by the reconcile of the next tick.
fn may_create(now: u64) -> bool {
    state::with_mirrors(|m| {
        if m.create_tick != now {
            m.create_tick = now;
            m.created_in_tick = 0;
        }
        if m.created_in_tick >= MAX_CREATES_PER_TICK {
            // run the reconcile again next tick
            m.last_reconcile = 0;
            return false;
        }
        m.created_in_tick += 1;
        true
    })
    .unwrap_or(false)
}

#[allow(clippy::too_many_arguments)]
async fn step_activity(
    server: &Server,
    act: &Activity,
    players: &[PlayerSnapshot],
    by_id: &HashMap<PlayerId, &PlayerSnapshot>,
    now: u64,
    reconcile: bool,
    cap_calls: &mut u64,
    out: &mut Vec<MoveJob>,
) {
    let have_entity_mirrors = state::with_mirrors(|m| {
        m.mirrors
            .iter()
            .any(|(k, mir)| k.jar == act.jar && k.dir == act.dir && matches!(mir.kind, Kind::Mob { .. }))
    })
    .unwrap_or(false);

    // Player sources: free (the shared player cache).
    let mut player_srcs = player_sources(act, players, by_id);
    let cfg = state::config();
    let (player_cap, entity_cap) = match act.dir {
        Dir::Out => (cfg.preview.exterior.max_player_markers, cfg.preview.exterior.max_entities),
        Dir::In => (cfg.preview.interior.max_player_markers, cfg.preview.interior.max_entities),
    };

    // Mob sources: a world query when reconciling or when mob mirrors have to be followed.
    let mut ent_srcs: Vec<(f64, EntSrc)> = Vec::new();
    if (reconcile || have_entity_mirrors) && entity_cap > 0 {
        ent_srcs = entity_sources(server, act, players, cap_calls);
    }

    if reconcile {
        let want_players: Vec<Src> = select_nearest(
            std::mem::take(&mut player_srcs),
            usize::try_from(player_cap.max(0)).unwrap_or(0),
        );
        let want_mobs: Vec<usize> = {
            let cands: Vec<(f64, usize)> = ent_srcs.iter().enumerate().map(|(i, (d, _))| (*d, i)).collect();
            select_nearest(cands, usize::try_from(entity_cap.max(0)).unwrap_or(0))
        };
        let mut desired: HashSet<MirrorKey> = HashSet::new();
        for s in &want_players {
            desired.insert(s.key);
        }
        for &i in &want_mobs {
            if let Some((_, e)) = ent_srcs.get(i) {
                desired.insert(e.src.key);
            }
        }
        // Remove what is no longer wanted.
        let drop_keys: Vec<MirrorKey> = state::with_mirrors(|m| {
            m.mirrors
                .keys()
                .filter(|k| k.jar == act.jar && k.dir == act.dir && !desired.contains(k))
                .copied()
                .collect()
        })
        .unwrap_or_default();
        remove_mirrors(server, &drop_keys, cap_calls);
        // Create what is new.
        let existing: HashSet<MirrorKey> =
            state::with_mirrors(|m| m.mirrors.keys().copied().collect()).unwrap_or_default();
        for s in &want_players {
            if !existing.contains(&s.key) && may_create(now) {
                create_mirror(server, act, s, None, now, cap_calls).await;
            }
        }
        for &i in &want_mobs {
            if let Some((_, e)) = ent_srcs.get(i)
                && !existing.contains(&e.src.key)
                && may_create(now)
            {
                create_mirror(server, act, &e.src, Some(&e.entity), now, cap_calls).await;
            }
        }
        player_srcs = Vec::new();
        // Re-read the player poses for the movement step below.
        let again = player_sources(act, players, by_id);
        player_srcs.extend(again);
    }

    // Poses of every source of this activity, by key.
    let mut poses: HashMap<MirrorKey, Pose> = HashMap::new();
    for (_, s) in &player_srcs {
        poses.insert(s.key, s.pose);
    }
    for (_, e) in &ent_srcs {
        poses.insert(e.src.key, e.src.pose);
    }

    // Mirrors of this activity whose source moved (exact comparison, spec04 §12.4) or vanished.
    let mut vanished: Vec<MirrorKey> = Vec::new();
    state::with_mirrors(|m| {
        for (k, mir) in &mut m.mirrors {
            if k.jar != act.jar || k.dir != act.dir {
                continue;
            }
            match poses.get(k) {
                Some(&src_pose) => {
                    mir.src_pos = src_pose.pos;
                    let want = map_pose(act, src_pose);
                    let changed = mir.last.is_none_or(|l| !l.same(&want));
                    if changed {
                        out.push(MoveJob {
                            key: *k,
                            world: mir.world.clone(),
                            entity_id: mir.entity_id,
                            want,
                            from: mir.last.map_or(mir.src_pos, |l| l.pos),
                            from_rot: mir.last.map(|l| (l.yaw, l.pitch)),
                        });
                    }
                }
                None => {
                    // Mob sources are only seen on reconcile ticks and while followed; a player
                    // source missing from the cache is offline / elsewhere: gone.
                    let is_player = matches!(mir.kind, Kind::Player { .. });
                    if is_player || reconcile || have_entity_mirrors {
                        vanished.push(*k);
                    }
                }
            }
        }
    });
    // A mob source only counts as gone when the query ran this tick (it did: `have_entity_mirrors`
    // or `reconcile` triggered it) and did not list it.
    if !vanished.is_empty() {
        debug!("mirror sources gone for jar {} {:?}: {} (reconcile {reconcile})", act.jar, act.dir, vanished.len());
        remove_mirrors(server, &vanished, cap_calls);
    }
}

async fn apply_moves(server: &Server, jobs: Vec<MoveJob>, cap_calls: &mut u64) {
    let mut by_world: HashMap<String, Vec<MoveJob>> = HashMap::new();
    for j in jobs {
        by_world.entry(j.world.clone()).or_default().push(j);
    }
    for (world_name, list) in by_world {
        let targets: Vec<(u32, [f64; 3])> = list.iter().map(|j| (j.entity_id, j.from)).collect();
        let handles = fetch_handles(server, &world_name, &targets, cap_calls);
        let mut lost: Vec<MirrorKey> = Vec::new();
        for job in list {
            let Some(entity) = handles.get(&job.entity_id) else {
                lost.push(job.key);
                continue;
            };
            // `teleport` consumes the world handle: fetch a fresh one per mirror.
            let Some(world) = crate::worlds::by_key(server, &world_name) else {
                continue;
            };
            entity.teleport((job.want.pos[0], job.want.pos[1], job.want.pos[2]), world).await;
            *cap_calls = cap_calls.saturating_add(2);
            let rot = (job.want.yaw, job.want.pitch);
            if job.from_rot.is_none_or(|r| r.0.to_bits() != rot.0.to_bits() || r.1.to_bits() != rot.1.to_bits()) {
                entity.set_rotation(rot.0, rot.1);
                *cap_calls = cap_calls.saturating_add(1);
            }
            let chunk = ((job.want.pos[0] / 16.0).floor() as i32, (job.want.pos[2] / 16.0).floor() as i32);
            state::with_mirrors(|m| {
                m.moves_total = m.moves_total.saturating_add(1);
                if let Some(mir) = m.mirrors.get_mut(&job.key) {
                    mir.last = Some(job.want);
                    if mir.chunk != chunk {
                        mir.chunk = chunk;
                        m.registry.set_pos(mir.uuid, job.want.pos);
                    }
                }
            });
        }
        if !lost.is_empty() {
            // Not found where it should be: forget it (its registry entry stays for the sweep /
            // the next start); a new mirror is created at the next reconcile.
            state::with_mirrors(|m| {
                for k in &lost {
                    m.mirrors.remove(k);
                }
            });
            debug!("{} mirror(s) could not be found at their last position and were dropped", lost.len());
        }
    }
}

/// Refreshes the properties of up to [`PROPS_PER_TICK`] due mirrors (equipment, flags, name,
/// skin texture of players; everything `transfer::mobs` can capture for mobs).
async fn refresh_props(server: &Server, acts: &[Activity], now: u64, cap_calls: &mut u64) {
    struct Due {
        key: MirrorKey,
        world: String,
        entity_id: u32,
        pos: [f64; 3],
        kind: Kind,
        equip: String,
        shown: Option<(Look, bool)>,
        skin_due: bool,
    }
    let due: Vec<Due> = state::with_mirrors(|m| {
        let mut v: Vec<Due> = m
            .mirrors
            .iter()
            .filter(|(_, mir)| mir.props_due <= now)
            .map(|(k, mir)| Due {
                key: *k,
                world: mir.world.clone(),
                entity_id: mir.entity_id,
                pos: mir.last.map_or(mir.src_pos, |l| l.pos),
                kind: mir.kind.clone(),
                equip: mir.equip_sig.clone(),
                shown: mir.look.map(|l| (l, mir.name_shown)),
                skin_due: mir.skin_due <= now,
            })
            .collect();
        v.sort_by_key(|d| (d.entity_id, d.key.source));
        v.truncate(PROPS_PER_TICK);
        for d in &v {
            if let Some(mir) = m.mirrors.get_mut(&d.key) {
                mir.props_due = now.saturating_add(PROPS_REFRESH_TICKS);
            }
        }
        v
    })
    .unwrap_or_default();
    if due.is_empty() {
        return;
    }
    let skins_on = state::config().preview.markers.skins;
    let mut by_world: HashMap<String, Vec<&Due>> = HashMap::new();
    for d in &due {
        by_world.entry(d.world.clone()).or_default().push(d);
    }
    for (world_name, list) in by_world {
        let targets: Vec<(u32, [f64; 3])> = list.iter().map(|d| (d.entity_id, d.pos)).collect();
        let handles = fetch_handles(server, &world_name, &targets, cap_calls);
        for d in list {
            let Some(mirror) = handles.get(&d.entity_id) else {
                continue;
            };
            let dir = d.key.dir;
            match &d.kind {
                Kind::Player { id, name } => {
                    *cap_calls = cap_calls.saturating_add(2);
                    let Some(player) = server.get_player_by_uuid(state::uuid_from_player_id(*id)) else {
                        continue;
                    };
                    let (sig, look, named) =
                        apply_player_props(&player, mirror, name, dir, &d.equip, d.shown, cap_calls).await;
                    let skin = (skins_on && d.skin_due).then(|| read_skin(&player, cap_calls)).flatten();
                    state::with_mirrors(|m| {
                        if let Some(mir) = m.mirrors.get_mut(&d.key) {
                            mir.equip_sig = sig;
                            mir.look = Some(look);
                            mir.name_shown = named;
                            if d.skin_due {
                                mir.skin_due = now.saturating_add(SKIN_REFRESH_TICKS);
                            }
                            if skin.is_some() {
                                mir.skin = skin;
                            }
                        }
                    });
                }
                Kind::Mob { entity_id } => {
                    // The source mob is looked up by its entity id, like a mirror.
                    let src_world = match acts.iter().find(|a| a.jar == d.key.jar && a.dir == dir) {
                        Some(a) => source_world(a),
                        None => continue,
                    };
                    let src_targets = [(*entity_id, d.pos)];
                    let src = fetch_handles(server, &src_world, &src_targets, cap_calls);
                    if let Some(source) = src.get(entity_id)
                        && let Some(cap) = mobs::capture(source).await
                    {
                        *cap_calls = cap_calls.saturating_add(40);
                        let (yaw, pitch) = (mirror.get_yaw(), mirror.get_pitch());
                        mobs::apply(mirror, &cap.props, cap.equipment, yaw, pitch).await;
                        hide_mob_name(mirror, cap_calls);
                        mirror.set_has_gravity(false);
                        mirror.set_invulnerable(true);
                        mirror.set_silent(true);
                        mirror.set_velocity((0.0, 0.0, 0.0));
                        if let Some(mob) = mirror.as_living().and_then(|l| l.as_mob()) {
                            mob.set_ai_disabled(true);
                        }
                    }
                }
            }
        }
    }
}

// ---------------------------------------------------------------------------------------------
// Skins (per-viewer metadata packets)
// ---------------------------------------------------------------------------------------------

// UPSTREAM E3 (kept, plan 16 phase 4): no profile setter in v0.2: own metadata packet. Plan 17
// phase 5: and no description setter (the label "Mannequin" under every mannequin); the host's
// only path to `hide_description` is NBT read on load or by `/data merge`, which re-reads the
// whole entity. The packet hides the label (and carries the skin when there is one).
async fn send_label(java: &JavaPlayer, entity_id: u32, profile: Option<(&str, PlayerId, &Skin)>) -> bool {
    let Ok(id) = i32::try_from(entity_id) else {
        return false;
    };
    let metadata = match profile.and_then(|(name, player, skin)| {
        ProfileSpec::new(name, player_pair(player), &skin.value, skin.signature.as_deref()).map(|spec| mannequin_skin_metadata(&spec))
    }) {
        Some(m) => m,
        None => mannequin_label_metadata(),
    };
    java.send_packet(ClientboundPacket::CSetEntityMetadata(CSetEntityMetadata { entity_id: id, metadata })).await;
    true
}

/// The per-viewer metadata packets of every mannequin (mirrors of players and sleeping bodies):
/// the skin when skins are on and known, and always "no label". Sent to the viewers of the
/// mirror's direction and to every other player of its world within [`LABEL_RANGE`] (a mirror is
/// a real entity every client in range sees), on the staged schedule of [`SKIN_STAGES`], then
/// every [`SKIN_PERIOD_TICKS`] (the server sends its own metadata again whenever the entity
/// enters a client's tracking range).
async fn send_labels(server: &Server, acts: &[Activity], players: &[PlayerSnapshot], now: u64, cap_calls: &mut u64) {
    let skins_on = state::config().preview.markers.skins;
    struct Item {
        entity_id: u32,
        player: PlayerId,
        name: String,
        skin: Option<Skin>,
        audience: Vec<PlayerId>,
    }
    let near = |world: &str, at: [f64; 3], out: &mut Vec<PlayerId>| {
        for p in players {
            if p.world_name == world && dist2(p.pos, at) <= LABEL_RANGE * LABEL_RANGE && !out.contains(&p.id) {
                out.push(p.id);
            }
        }
    };
    let items: Vec<Item> = state::with_mirrors(|m| {
        let mut v = Vec::new();
        for (k, mir) in &m.mirrors {
            let Kind::Player { id, name } = &mir.kind else {
                continue;
            };
            let mut audience = acts
                .iter()
                .find(|a| a.jar == k.jar && a.dir == k.dir)
                .map(|a| a.viewers.clone())
                .unwrap_or_default();
            near(&mir.world, mir.last.map_or(mir.src_pos, |l| l.pos), &mut audience);
            v.push(Item {
                entity_id: mir.entity_id,
                player: *id,
                name: name.clone(),
                skin: mir.skin.clone().filter(|_| skins_on),
                audience,
            });
        }
        for s in m.sleepers.values() {
            let mut audience = Vec::new();
            near(&s.world, s.pos, &mut audience);
            v.push(Item {
                entity_id: s.entity_id,
                player: s.player,
                name: s.name.clone(),
                skin: s.skin.clone().filter(|_| skins_on),
                audience,
            });
        }
        v
    })
    .unwrap_or_default();
    let mut handles: HashMap<PlayerId, Option<JavaPlayer>> = HashMap::new();
    for item in items {
        for viewer in &item.audience {
            let due = state::with_mirrors(|m| {
                let e = m
                    .skin_sent
                    .entry((item.entity_id, *viewer))
                    .or_insert(SkinSchedule {
                        next: now.saturating_add(SKIN_STAGES.first().copied().unwrap_or(2)),
                        stage: 0,
                    });
                if now >= e.next {
                    e.stage = e.stage.saturating_add(1);
                    let step = SKIN_STAGES
                        .get(usize::from(e.stage))
                        .copied()
                        .map_or(SKIN_PERIOD_TICKS, |next| {
                            next.saturating_sub(SKIN_STAGES.get(usize::from(e.stage).saturating_sub(1)).copied().unwrap_or(0))
                        });
                    e.next = now.saturating_add(step.max(1));
                    true
                } else {
                    false
                }
            })
            .unwrap_or(false);
            if !due {
                continue;
            }
            let java = handles.entry(*viewer).or_insert_with(|| {
                *cap_calls = cap_calls.saturating_add(2);
                server
                    .get_player_by_uuid(state::uuid_from_player_id(*viewer))
                    .and_then(|p| p.as_java())
            });
            if let Some(java) = java {
                *cap_calls = cap_calls.saturating_add(1);
                let profile = item.skin.as_ref().map(|skin| (item.name.as_str(), item.player, skin));
                send_label(java, item.entity_id, profile).await;
            }
        }
    }
    // Forget schedules of mirrors that no longer exist.
    state::with_mirrors(|m| {
        let live: HashSet<u32> = m
            .mirrors
            .values()
            .map(|x| x.entity_id)
            .chain(m.sleepers.values().map(|x| x.entity_id))
            .collect();
        m.skin_sent.retain(|(id, _), _| live.contains(id));
    });
}

// ---------------------------------------------------------------------------------------------
// Events: the look of a mirrored player changed (plan 17 phase 5)
// ---------------------------------------------------------------------------------------------

/// Whether `pid` has a mirror (no host call).
fn is_mirrored(m: &MirrorState, pid: PlayerId) -> bool {
    let src = player_pair(pid);
    m.mirrors.iter().any(|(k, mir)| k.source == src && matches!(mir.kind, Kind::Player { .. }))
}

/// Sneak, sprint, glide or swim of `pid`: its look is read again within the next ticks (nothing
/// happens for a player without a mirror).
pub fn note_look_event(pid: PlayerId) {
    let now = state::current_tick();
    state::with_mirrors(|m| {
        if is_mirrored(m, pid) {
            m.rechecks.mark(pid, now);
        }
    });
}

/// [`note_look_event`] for an event that names the entity id only (glide, swim).
pub fn note_entity_look_event(entity_id: i32) {
    if let Some(pid) = crate::carrier::player_of_entity(entity_id) {
        note_look_event(pid);
    }
}

/// An arm swing of `pid`: forwarded to its mirrors on the next tick.
pub fn note_swing(pid: PlayerId, hand: Hand) {
    state::with_mirrors(|m| {
        if is_mirrored(m, pid)
            && !m.swings.iter().any(|(p, h)| *p == pid && std::mem::discriminant(h) == std::mem::discriminant(&hand))
            && m.swings.len() < SWINGS_PER_TICK * 4
        {
            m.swings.push((pid, hand));
        }
    });
}

/// The held item of `pid` changed: its mirrors refresh their equipment on the next tick.
pub fn note_held_item(pid: PlayerId) {
    let src = player_pair(pid);
    state::with_mirrors(|m| {
        for (k, mir) in &mut m.mirrors {
            if k.source == src {
                mir.props_due = 0;
            }
        }
    });
}

/// `pid` entered (`true`) or left spectator mode: a spectator is never mirrored (its mirrors go
/// at the next reconcile).
pub fn note_spectator(pid: PlayerId, spectator: bool) {
    state::with_mirrors(|m| {
        if spectator {
            m.spectators.insert(pid);
            m.last_reconcile = 0;
        } else {
            m.spectators.remove(&pid);
        }
    });
}

/// `pid` quit: nothing of it is kept (its game mode is read again when it is mirrored next).
pub fn forget_player(pid: PlayerId) {
    state::with_mirrors(|m| {
        m.spectators.remove(&pid);
        m.rechecks.forget(&pid);
        m.swings.retain(|(p, _)| *p != pid);
    });
}

/// Mirrors of player `pid`: `(key, world, entity id, last position, shown look and name)`.
type PlayerMirrorRow = (MirrorKey, String, u32, [f64; 3], Option<(Look, bool)>, String);

fn player_mirrors(pid: PlayerId) -> Vec<PlayerMirrorRow> {
    let src = player_pair(pid);
    state::with_mirrors(|m| {
        m.mirrors
            .iter()
            .filter_map(|(k, mir)| match &mir.kind {
                Kind::Player { name, .. } if k.source == src => Some((
                    *k,
                    mir.world.clone(),
                    mir.entity_id,
                    mir.last.map_or(mir.src_pos, |l| l.pos),
                    mir.look.map(|l| (l, mir.name_shown)),
                    name.clone(),
                )),
                _ => None,
            })
            .collect()
    })
    .unwrap_or_default()
}

/// Reads the look of up to [`LOOKS_PER_TICK`] players an event marked and updates their mirrors
/// (only the setters that changed). Nothing marked: one lock, no host call.
async fn step_looks(server: &Server, now: u64, cap_calls: &mut u64) {
    let due = state::with_mirrors(|m| m.rechecks.take_due(now, LOOKS_PER_TICK)).unwrap_or_default();
    let names_on = state::config().preview.markers.names;
    for pid in due {
        let rows = player_mirrors(pid);
        if rows.is_empty() {
            continue;
        }
        *cap_calls = cap_calls.saturating_add(2);
        let Some(player) = server.get_player_by_uuid(state::uuid_from_player_id(pid)) else {
            continue;
        };
        let raw = read_look(&player, cap_calls);
        let mut by_world: HashMap<String, Vec<&PlayerMirrorRow>> = HashMap::new();
        for r in &rows {
            by_world.entry(r.1.clone()).or_default().push(r);
        }
        for (world_name, list) in by_world {
            let targets: Vec<(u32, [f64; 3])> = list.iter().map(|r| (r.2, r.3)).collect();
            let handles = fetch_handles(server, &world_name, &targets, cap_calls);
            for (key, _, entity_id, _, shown, name) in list {
                let Some(mirror) = handles.get(entity_id) else {
                    continue;
                };
                let look = raw.for_mirror(key.dir);
                if shown.is_some_and(|(l, _)| l == look) {
                    continue;
                }
                apply_look(mirror, shown.map(|(l, _)| l), look, cap_calls).await;
                let named = name_shown(names_on, look);
                if shown.is_none_or(|(_, was)| was != named) {
                    apply_name(mirror, named.then_some(name.as_str()), cap_calls);
                }
                state::with_mirrors(|m| {
                    if let Some(mir) = m.mirrors.get_mut(key) {
                        mir.look = Some(look);
                        mir.name_shown = named;
                    }
                });
            }
        }
    }
}

/// Forwards up to [`SWINGS_PER_TICK`] arm swings to the mirrors of the swinging players.
async fn step_swings(server: &Server, cap_calls: &mut u64) {
    let swings: Vec<(PlayerId, Hand)> = state::with_mirrors(|m| {
        let n = m.swings.len().min(SWINGS_PER_TICK);
        m.swings.drain(..n).collect()
    })
    .unwrap_or_default();
    for (pid, hand) in swings {
        let rows = player_mirrors(pid);
        let mut by_world: HashMap<String, Vec<(u32, [f64; 3])>> = HashMap::new();
        for r in &rows {
            by_world.entry(r.1.clone()).or_default().push((r.2, r.3));
        }
        for (world_name, targets) in by_world {
            let handles = fetch_handles(server, &world_name, &targets, cap_calls);
            for mirror in handles.values() {
                if let Some(living) = mirror.as_living() {
                    living.swing_hand(hand).await;
                    *cap_calls = cap_calls.saturating_add(2);
                }
            }
        }
    }
}

// ---------------------------------------------------------------------------------------------
// Sweep
// ---------------------------------------------------------------------------------------------

/// Removes tagged entities around players that are not in the live table (orphans a crash left
/// that the registry could not name, mirrors lost track of).
fn sweep(server: &Server, players: &[PlayerSnapshot], cap_calls: &mut u64) {
    let live: HashSet<u32> = state::with_mirrors(|m| {
        m.mirrors
            .values()
            .map(|x| x.entity_id)
            .chain(m.sleepers.values().map(|x| x.entity_id))
            .collect()
    })
    .unwrap_or_default();
    let mut seen_worlds: HashSet<(String, i32, i32)> = HashSet::new();
    let mut removed = 0usize;
    for snap in players.iter().take(SWEEP_MAX_PLAYERS) {
        // One query per ~64-block cell of players: neighbours share the result.
        let key = (snap.world_name.clone(), (snap.pos[0] / SWEEP_HALF).floor() as i32, (snap.pos[2] / SWEEP_HALF).floor() as i32);
        if !seen_worlds.insert(key) {
            continue;
        }
        *cap_calls = cap_calls.saturating_add(3);
        let Some(player) = server.get_player_by_uuid(state::uuid_from_player_id(snap.id)) else {
            continue;
        };
        for e in player.as_entity().get_nearby_entities(SWEEP_HALF, SWEEP_HALF, SWEEP_HALF) {
            *cap_calls = cap_calls.saturating_add(2);
            if !is_mirror(&e) || live.contains(&e.get_id()) {
                continue;
            }
            let uuid = uuid_pair(e.get_uuid());
            e.remove();
            removed += 1;
            state::with_mirrors(|m| {
                m.registry.remove(uuid);
                m.unfound.retain(|(_, _, u, _)| *u != uuid);
            });
        }
    }
    if removed > 0 {
        info!("swept {removed} stray preview mirror(s)");
    }
}

/// Removes mirrors that could not be removed before, once their chunk is loaded again (a player
/// is near): one box query around the last position of each, at most 8 per call.
fn step_unfound(server: &Server, players: &[PlayerSnapshot], cap_calls: &mut u64) {
    let list: Vec<Unfound> = state::with_mirrors(|m| m.unfound.clone()).unwrap_or_default();
    if list.is_empty() {
        return;
    }
    let mut done: Vec<(u64, u64)> = Vec::new();
    let mut looked: Vec<(u64, u64)> = Vec::new();
    for (world, pos, uuid, _) in list.iter().filter(|(w, p, _, _)| {
        players.iter().any(|s| s.world_name == *w && dist2(s.pos, *p) <= UNFOUND_NEAR * UNFOUND_NEAR)
    }).take(8) {
        looked.push(*uuid);
        for e in query_entities(server, world, *pos, [2.0, 3.0, 2.0], cap_calls) {
            *cap_calls = cap_calls.saturating_add(2);
            if uuid_pair(e.get_uuid()) == *uuid && is_mirror(&e) {
                e.remove();
                *cap_calls = cap_calls.saturating_add(1);
                done.push(*uuid);
            }
        }
    }
    if !done.is_empty() {
        debug!("{} mirror(s) removed after their chunk was loaded again", done.len());
    }
    state::with_mirrors(|m| {
        for u in &done {
            m.registry.remove(*u);
        }
        m.unfound.retain_mut(|(_, _, u, left)| {
            if done.contains(u) {
                return false;
            }
            if looked.contains(u) {
                *left = left.saturating_sub(1);
            }
            *left > 0
        });
    });
}

// ---------------------------------------------------------------------------------------------
// Deferred RemoveEntity (D12)
// ---------------------------------------------------------------------------------------------

/// Applies a deferred `RemoveEntity`: removes the entity with UUID `uuid_hex` carrying the mirror
/// tag around `pos` in `world`. Returns whether it was found (and removed).
pub fn remove_entity_near(server: &Server, world_name: &str, pos: [f64; 3], uuid: &str) -> bool {
    let Some(target) = uuid_from_hex(uuid) else {
        return false;
    };
    let mut calls = 0u64;
    let half = [24.0, 384.0, 24.0];
    let found = query_entities(server, world_name, pos, half, &mut calls);
    let mut removed = false;
    for e in found {
        if uuid_pair(e.get_uuid()) == target && is_mirror(&e) {
            e.remove();
            removed = true;
        }
    }
    calls_note(calls);
    removed
}

fn calls_note(n: u64) {
    calls(n);
}

// ---------------------------------------------------------------------------------------------
// Sleepers (spec04 §12.5; used by plan 11)
// ---------------------------------------------------------------------------------------------

/// Spawns a sleeping body of `player` at `pos` in `world_name`: a mannequin at scale 1 with pitch
/// 90 that is never updated afterwards. Returns whether it was created.
async fn spawn_sleeper(server: &Server, player: PlayerId, name: &str, world_name: &str, pos: [f64; 3], yaw: f32) -> bool {
    wake(server, player);
    let pose = Pose {
        pos,
        yaw,
        pitch: SLEEPER_PITCH,
    };
    let tag = uuid_hex(player_pair(player));
    let mut c = 0u64;
    let Some(entity) = spawn_npc(server, world_name, EntityType::Mannequin, pos, pose, 1.0, &tag, &mut c).await else {
        return false;
    };
    let uuid = uuid_pair(entity.get_uuid());
    let entity_id = entity.get_id();
    let mut skin = None;
    if let Some(p) = server.get_player_by_uuid(state::uuid_from_player_id(player)) {
        // The body keeps what the player looked like when it lay down.
        let _ = apply_player_props(&p, &entity, name, Dir::Out, "", None, &mut c).await;
        if state::config().preview.markers.skins {
            skin = read_skin(&p, &mut c);
        }
    } else if state::config().preview.markers.names {
        apply_name(&entity, Some(name), &mut c);
    }
    // Keep the rotation the plan asks for: head level with the bed, body at pitch 90.
    entity.set_rotation(yaw, SLEEPER_PITCH);
    state::with_mirrors(|m| {
        m.registry.upsert(uuid, world_name, pos);
        m.sleepers.insert(
            player,
            Sleeper {
                entity_id,
                uuid,
                world: world_name.to_owned(),
                pos,
                name: name.to_owned(),
                player,
                skin,
            },
        );
        m.host_calls = m.host_calls.saturating_add(c);
    });
    true
}

/// `sleepInside`: the sleeping body of `player` inside jar `jar` at `pos` (interior world).
pub async fn sleep_inside(server: &Server, player: PlayerId, name: &str, _jar: JarId, pos: [f64; 3], yaw: f32) -> bool {
    spawn_sleeper(server, player, name, &world::world_name(), pos, yaw).await
}

/// `sleepOutside`: the sleeping body of `player` in the outside world `world_name` at `pos`.
pub async fn sleep_outside(server: &Server, player: PlayerId, name: &str, world_name: &str, pos: [f64; 3], yaw: f32) -> bool {
    spawn_sleeper(server, player, name, world_name, pos, yaw).await
}

/// `moveSleeper`: re-creates the body of `player` at the new place (a body is never teleported:
/// it may change world).
pub async fn move_sleeper(server: &Server, player: PlayerId, name: &str, world_name: &str, pos: [f64; 3], yaw: f32) -> bool {
    spawn_sleeper(server, player, name, world_name, pos, yaw).await
}

/// `wake`: removes the sleeping body of `player` (if any).
pub fn wake(server: &Server, player: PlayerId) {
    let Some(s) = state::with_mirrors(|m| m.sleepers.remove(&player)).flatten() else {
        return;
    };
    let mut c = 0u64;
    let handles = fetch_handles(server, &s.world, &[(s.entity_id, s.pos)], &mut c);
    let found = handles.get(&s.entity_id).is_some_and(|e| {
        if is_mirror(e) {
            e.remove();
        }
        true
    });
    state::with_mirrors(|m| {
        if found {
            m.registry.remove(s.uuid);
        }
        m.host_calls = m.host_calls.saturating_add(c);
    });
    if !found {
        // The body lies in a chunk that is not loaded (the spectator is elsewhere: a follower's
        // body is inside an interior nobody stands in, an inspector's body outside): it cannot
        // be reached now. The persistent deferred queue (D12) removes it the first time its
        // chunk is seen loaded, i.e. when the player arrives back at it.
        deferred::push(
            &s.world,
            Action::RemoveEntity {
                pos: s.pos,
                uuid: uuid_hex(s.uuid),
            },
        );
        state::with_mirrors(|m| m.registry.remove(s.uuid));
    }
}

/// Number of live sleeping bodies.
#[must_use]
pub fn sleeper_count() -> usize {
    state::with_mirrors(|m| m.sleepers.len()).unwrap_or(0)
}

// ---------------------------------------------------------------------------------------------
// Selftest: the whole host-facing life of a mobile mirror, with no viewer and no player
// ---------------------------------------------------------------------------------------------

/// Selftest `mirror_cycle`: a cow standing in a fake interior is mirrored as a miniature next to a
/// fake jar through the real create / move / remove code (no viewer or player involved), and the
/// result is read back: tag, scale attribute `1/S`, no gravity, invulnerable, silent, AI off,
/// copied name, mapped position, registry entry, `is_mirror`; then moved, then removed.
/// Returns the number of host calls the move and the removal were counted with.
pub async fn selftest_cycle(server: &Server) -> Result<(u64, u64), String> {
    use wiaj_core::assembly::JarAssembly;
    use wiaj_core::face::Face;
    use wiaj_core::record::JarRecord;

    let world = crate::worlds::by_key(server, "world").ok_or("no overworld")?;
    let jar = JarId::from_u128(0x5e1f_7e57_0000_0000_0000_0000_0000_00c1);
    let assembly = JarAssembly::single();
    let rec = JarRecord::new(
        jar,
        None,
        wiaj_core::world_key::canonical("world"),
        6000,
        200,
        6000,
        Some(Face::South),
        0,
        0,
        0,
        -70,
        32,
        assembly.parts().to_vec(),
        true,
    )
    .map_err(|e| format!("record: {e}"))?;
    let act = Activity {
        jar,
        dir: Dir::Out,
        rec,
        cell_min: [7000, 100, 7000],
        viewers: Vec::new(),
    };
    let source = world.spawn_entity(EntityType::Cow, (7016.0, 101.0, 7016.0)).await;
    source.set_custom_name(TextComponent::text("Selftest cow"));
    source.set_custom_name_visible(true);
    let source_id = source.get_id();
    let key = MirrorKey {
        jar,
        dir: Dir::Out,
        source: uuid_pair(source.get_uuid()),
    };
    let src = Src {
        key,
        kind: SrcKind::Mob {
            entity_id: source_id,
            etype: EntityType::Cow,
        },
        pose: Pose {
            pos: [7016.0, 101.0, 7016.0],
            yaw: 30.0,
            pitch: 5.0,
        },
    };
    let result: Result<(u64, u64), String> = async {
        let mut c = 0u64;
        if is_mirror(&source) {
            return Err("the source cow already carries the mirror tag".into());
        }
        if !create_mirror(server, &act, &src, Some(&source), state::current_tick(), &mut c).await {
            return Err("create_mirror failed".into());
        }
        let (mid, muuid) = state::with_mirrors(|m| m.mirrors.get(&key).map(|x| (x.entity_id, x.uuid)))
            .flatten()
            .ok_or("the mirror is not in the table")?;
        if mid == source_id {
            return Err("the mirror is the source".into());
        }
        let find = |id: u32| entity_by_id(&world, id);
        let m = find(mid).ok_or("the mirror entity does not exist")?;
        let want = map_pose(&act, src.pose);
        let p = m.get_position();
        let near = |a: f64, b: f64| (a - b).abs() < 1e-6;
        if !(near(p.0, want.pos[0]) && near(p.1, want.pos[1]) && near(p.2, want.pos[2])) {
            return Err(format!("mirror at {p:?}, wanted {:?}", want.pos));
        }
        if !is_mirror(&m) || !crate::transfer::mobs::is_plugin_entity(&m) {
            return Err("the mirror is not recognized as a plugin entity".into());
        }
        if m.get_string(TAG_NAMESPACE, TAG_KEY).await != Some(uuid_hex(key.source)) {
            return Err(format!("tag {:?}", m.get_string(TAG_NAMESPACE, TAG_KEY).await));
        }
        if m.has_gravity() || !m.is_invulnerable() || !m.is_silent() {
            return Err(format!(
                "flags: gravity {} invulnerable {} silent {}",
                m.has_gravity(),
                m.is_invulnerable(),
                m.is_silent()
            ));
        }
        let living = m.as_living().ok_or("the mirror is not living")?;
        let scale = living.get_attribute_base(Attribute::Scale);
        if (scale - 0.0625).abs() > 1e-9 {
            return Err(format!("scale attribute {scale}, wanted 1/16 (= clamp(1/32))"));
        }
        if !living.as_mob().is_some_and(|mob| mob.is_ai_disabled()) {
            return Err("the mirror has AI".into());
        }
        // Names are off by default (plan 17 phase 5): no text over a mob mirror; with names on
        // the mob's own name is copied.
        let want_name = state::config().preview.markers.names.then(|| "Selftest cow".to_owned());
        if m.get_custom_name().map(|t| t.get_text()) != want_name || m.is_custom_name_visible() != want_name.is_some() {
            return Err(format!("the name is {:?} (visible {}), wanted {want_name:?}", m.get_custom_name().map(|t| t.get_text()), m.is_custom_name_visible()));
        }
        if state::with_mirrors(|s| s.registry.contains(muuid)) != Some(true) {
            return Err("the mirror is not in the registry".into());
        }
        drop(m);
        // Move: the source walked 8 interior blocks along x = 0.25 outside blocks.
        let moved = Pose {
            pos: [7024.0, 101.0, 7016.0],
            yaw: 90.0,
            pitch: 0.0,
        };
        let job = MoveJob {
            key,
            world: wiaj_core::world_key::canonical("world"),
            entity_id: mid,
            want: map_pose(&act, moved),
            from: want.pos,
            from_rot: Some((want.yaw, want.pitch)),
        };
        let mut move_calls = 0u64;
        apply_moves(server, vec![job], &mut move_calls).await;
        let m = find(mid).ok_or("the mirror vanished while moving")?;
        let p = m.get_position();
        let want2 = map_pose(&act, moved);
        if !(near(p.0, want2.pos[0]) && near(p.1, want2.pos[1]) && near(p.2, want2.pos[2])) {
            return Err(format!("after the move the mirror is at {p:?}, wanted {:?}", want2.pos));
        }
        if (m.get_yaw() - 90.0).abs() > 1e-4 {
            return Err(format!("yaw {}", m.get_yaw()));
        }
        drop(m);
        let mut rm_calls = 0u64;
        remove_mirrors(server, &[key], &mut rm_calls);
        if find(mid).is_some() {
            return Err("the mirror survived its removal".into());
        }
        if state::with_mirrors(|s| s.mirrors.contains_key(&key) || s.registry.contains(muuid)) != Some(false) {
            return Err("the table or the registry still knows the mirror".into());
        }
        if find(source_id).is_none() {
            return Err("the source was removed together with its mirror".into());
        }
        Ok((move_calls, rm_calls))
    }
    .await;
    // Clean up whatever is left, whatever happened.
    for e in world.get_entities() {
        if e.get_id() == source_id || (is_mirror(&e) && e.get_string(TAG_NAMESPACE, TAG_KEY).await == Some(uuid_hex(key.source))) {
            e.remove();
        }
    }
    state::with_mirrors(|m| {
        m.mirrors.remove(&key);
        let stale: Vec<(u64, u64)> = m.registry.iter().filter(|e| e.world == wiaj_core::world_key::canonical("world") && e.pos[0] > 5900.0 && e.pos[0] < 6100.0).map(|e| e.uuid).collect();
        for u in stale {
            m.registry.remove(u);
        }
    });
    result
}
