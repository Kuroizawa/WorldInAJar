//! Exterior scenes: the miniature of a placed jar's interior inside its glass (Plan 09 C,
//! spec04 §5-§8, §11.1-§11.2).
//!
//! * A scene exists only while a Java player is within `preview.exterior.viewer-distance` of the
//!   jar (lazy: no viewer, no scene, no memory).
//! * Its content is sampled from the jar's **snapshot** (never from live interior blocks, the
//!   interior chunks are unloaded when nobody is inside) by an incremental [`SampleJob`] under
//!   the tick budget; later changes arrive through `section_changed` and are applied as a diff.
//! * Viewers are found by the player's chunk through the repository's viewer index.

use std::collections::{HashMap, HashSet};

use pumpkin_plugin_api::Server;
use tracing::warn;
use wiaj_core::assembly::JarAssembly;
use wiaj_core::face::Face;
use wiaj_core::ids::{JarId, PlayerId};
use wiaj_core::preview::fluid_mesh::{Quad, QuadKey, fluid_light, shaded_argb};
use wiaj_core::preview::content as be;
use wiaj_core::preview::content_display::{BlockContents, ContentSwitches, cap_contents, content_displays, within_text_range};
use wiaj_core::preview::form::{ContentForm, FluidKind};
use wiaj_core::preview::transform::{MiniatureTurn, exterior_point, exterior_quad_transform, exterior_unit, portal_transform};
use wiaj_core::preview::viewer::chunk_of;
use wiaj_core::preview::wire::Light;
use wiaj_core::preview::{
    BACK_PORTAL_INWARD, FRONT_PORTAL_INWARD, LightMode, LightPolicy, Sample, SampleJob, diff,
    dimension_has_sky, exterior_block_transform, exterior_origin, is_exterior_viewer, on_portal_side,
    portal_axis, portal_origin, unknown_states,
};
use wiaj_core::record::JarRecord;
use wiaj_core::snapshot::Snapshot;

use crate::interior::{content, palette};
use crate::preview::contents::{self, ContentEntities, ContentKey};
use crate::preview::virtual_::{EntityData, EntityKind, SceneId, note_host_calls};
use crate::state::{self, PlayerSnapshot, PreviewState};
use crate::tick::{self, Budget};

/// Work units of one sampling slice (the clock is checked between slices: "every 256 blocks").
const STEP_UNITS: u32 = 256;
/// Units sampled per tick even when the tick budget is already spent, so a scene always
/// finishes (about 50 microseconds).
const MIN_UNITS_PER_TICK: u32 = 2048;
/// Ticks a transition (respawn, world change) keeps a viewer from being shown anything.
pub const TRANSITION_QUIET_TICKS: u64 = 10;

/// What the sampling phase does with one scene.
enum Work {
    /// Continue a running job.
    Resume(Box<SampleJob>, i32, i32),
    /// Start a new job over the snapshot of `cell`.
    Start {
        cell: i32,
        scale: i32,
        assembly: JarAssembly,
        light: LightPolicy,
    },
}

/// Door facts of a scene's jar.
#[derive(Copy, Clone, Debug)]
pub struct SceneDoor {
    face: Face,
    cell: [i32; 3],
    /// Block column of the door tile in the outside world (`origin + door cell`).
    column: [i32; 2],
}

/// One exterior scene.
#[derive(Debug)]
pub struct Scene {
    jar: JarRecord,
    world: String,
    cell: i32,
    scale: i32,
    /// Interior-frame assembly (what the sample job walks).
    assembly: JarAssembly,
    /// Plan 19: how the interior-frame miniature is turned into the outside frame.
    turn: MiniatureTurn,
    /// Portal in the outside frame.
    door: Option<SceneDoor>,
    /// Lighting of the miniature (Plan 17): `[preview.lighting]` and whether the jar's world has
    /// sky light.
    light: LightPolicy,
    /// Players that currently see the scene (shown, or about to be).
    pub viewers: HashSet<PlayerId>,
    /// Viewers shown the portal in its door-side position.
    inset: HashSet<PlayerId>,
    /// Last known position of every viewer (spawns are queued nearest-to-the-viewer first).
    viewer_pos: HashMap<PlayerId, [f64; 3]>,
    /// Current content in sampling order (the `diff` baseline).
    samples: Vec<Sample>,
    /// `local position -> entity id` of the drawn blocks.
    blocks: HashMap<[i32; 3], i32>,
    /// `quad -> (entity id, colour, light)` of the drawn fluid quads (plan 18).
    quads: HashMap<QuadKey, (i32, u32, Option<Light>)>,
    portal: Option<i32>,
    /// Extra displays of block entity contents (plan 18 §3.6).
    contents: ContentEntities,
    /// Viewers within `preview.content.text-range` of the jar: they are shown the sign text.
    text_viewers: HashSet<PlayerId>,
    job: Option<SampleJob>,
    dirty: bool,
    last_start: u64,
    ready: bool,
    cap_warned: bool,
}

impl Scene {
    fn new(jar: &JarRecord, cell_scale: i32, light: LightPolicy) -> Self {
        // Outside frame: the portal surface and the door-side test use the turned portal.
        let door = jar.outside_door_face().map(|face| {
            let o = jar.outside_origin();
            let c = jar.outside_door_cell();
            SceneDoor {
                face,
                cell: [c.x, c.y, c.z],
                column: [o[0].saturating_add(c.x), o[2].saturating_add(c.z)],
            }
        });
        Self {
            jar: jar.clone(),
            world: jar.world().to_owned(),
            cell: jar.cell(),
            scale: cell_scale,
            // Interior frame: the snapshot is sampled as built inside.
            assembly: jar.interior_assembly().clone(),
            turn: MiniatureTurn::of_record(jar),
            door,
            light,
            viewers: HashSet::new(),
            inset: HashSet::new(),
            viewer_pos: HashMap::new(),
            samples: Vec::new(),
            blocks: HashMap::new(),
            quads: HashMap::new(),
            portal: None,
            contents: ContentEntities::default(),
            text_viewers: HashSet::new(),
            job: None,
            dirty: true,
            last_start: 0,
            ready: false,
            cap_warned: false,
        }
    }

    /// Whether `record` describes the same geometry this scene was built for.
    fn matches(&self, record: &JarRecord) -> bool {
        let a = &self.jar;
        record.placed()
            && a.world() == record.world()
            && a.outside_origin() == record.outside_origin()
            && a.scale() == record.scale()
            && a.cell() == record.cell()
            && a.interior_assembly() == record.interior_assembly()
            && a.rotation() == record.rotation()
            && a.interior_door_face() == record.interior_door_face()
            && (a.interior_door_face().is_none() || a.interior_door_cell() == record.interior_door_cell())
    }

    /// Outside box of the jar `[lo, hi]` in world coordinates (the text range is measured to it).
    fn outside_box(&self) -> ([f64; 3], [f64; 3]) {
        let o = self.jar.outside_origin();
        let lo = [f64::from(o[0]), f64::from(o[1]), f64::from(o[2])];
        let hi = [
            lo[0] + f64::from(self.jar.outside_assembly().width()),
            lo[1] + f64::from(self.jar.outside_assembly().height()),
            lo[2] + f64::from(self.jar.outside_assembly().depth()),
        ];
        (lo, hi)
    }

    fn needs_work(&self, now: u64, block_update_ticks: u64) -> bool {
        self.job.is_some()
            || (self.dirty && now >= self.last_start.saturating_add(block_update_ticks))
    }
}

// ---------------------------------------------------------------------------------------------
// Pure state operations (called under the preview lock; no host calls)
// ---------------------------------------------------------------------------------------------

/// Door-side flag of a viewer at `pos` for `scene`'s portal.
fn inset_of(scene: &Scene, pos: [f64; 3]) -> bool {
    scene
        .door
        .is_some_and(|d| on_portal_side([pos[0], pos[2]], d.column, d.face))
}

/// Drops a scene: every viewer gets the removes, every entity is retired.
pub fn drop_scene(p: &mut PreviewState, jar: JarId) {
    let Some(scene) = p.scenes.remove(&jar) else {
        return;
    };
    for v in &scene.viewers {
        p.layer.hide_scene(*v, SceneId::Exterior(jar));
    }
    for id in scene
        .blocks
        .values()
        .copied()
        .chain(scene.quads.values().map(|q| q.0))
        .chain(scene.portal)
        .chain(scene.contents.ids())
    {
        p.layer.retire(id);
    }
}

/// Drops every scene (preview disabled, config reload, `on_unload`).
pub fn drop_all_scenes(p: &mut PreviewState) {
    let ids: Vec<JarId> = p.scenes.keys().copied().collect();
    for id in ids {
        drop_scene(p, id);
    }
}

/// Light of the portal face display: a nether portal glows with light 11 by itself.
fn portal_light(policy: &LightPolicy) -> Option<Light> {
    match policy.mode {
        LightMode::Real => policy.finish(Some(Light::new(11, 15))),
        LightMode::Fixed(_) | LightMode::Client => policy.finish(None),
    }
}

/// Creates the scene of `record` with its portal face entity; `sky` = the jar's world has sky
/// light (Plan 17).
pub fn create_scene(p: &mut PreviewState, record: &JarRecord, portal_state: Option<u16>, sky: bool) {
    let policy = LightPolicy::from_config(&state::config().preview.lighting, sky);
    let mut scene = Scene::new(record, record.scale(), policy);
    if let (Some(door), Some(state)) = (scene.door, portal_state) {
        let o = portal_origin(record);
        let front = portal_transform(door.face, door.cell, FRONT_PORTAL_INWARD);
        let back = portal_transform(door.face, door.cell, BACK_PORTAL_INWARD);
        scene.portal = p.layer.alloc(EntityData {
            kind: EntityKind::Portal,
            pos: o,
            state,
            translation: back,
            inset_translation: front,
            scale: [1.0; 3],
            light: portal_light(&policy),
            rotation: crate::preview::virtual_::NO_ROTATION,
            argb: 0,
            payload: None,
        });
    }
    p.scenes.insert(record.id(), scene);
}

/// Applies a finished sample list to `jar`'s scene as a diff (removes, state changes, adds) and
/// queues the matching packets for every current viewer.
pub fn apply_samples(p: &mut PreviewState, jar: JarId, new: Vec<Sample>) {
    let PreviewState { layer, scenes, .. } = p;
    let Some(scene) = scenes.get_mut(&jar) else {
        return;
    };
    let d = diff(&scene.samples, &new);
    let origin = exterior_origin(&scene.jar);
    let viewers: Vec<PlayerId> = scene.viewers.iter().copied().collect();

    // Removes first (and their ids go back to the pool once every viewer was sent the remove).
    let mut removed: Vec<i32> = Vec::with_capacity(d.remove.len());
    for pos in &d.remove {
        if let Some(id) = scene.blocks.remove(pos) {
            removed.push(id);
        }
    }
    if !removed.is_empty() {
        for v in &viewers {
            layer.hide(*v, SceneId::Exterior(jar), &removed);
        }
        for id in removed {
            layer.retire(id);
        }
    }

    // In-place block changes: one metadata packet each.
    for s in &d.change {
        let Some(&id) = scene.blocks.get(&s.local) else {
            continue;
        };
        if let Some(data) = layer.data_mut(id) {
            data.state = s.state;
            data.light = s.light;
        }
        for v in &viewers {
            layer.meta(*v, SceneId::Exterior(jar), id, 0);
        }
    }

    // New blocks.
    let mut added: Vec<i32> = Vec::with_capacity(d.add.len());
    for s in &d.add {
        let (translation, scale) = exterior_block_transform(s, scene.scale);
        // Plan 19: the cube is turned as a whole (display rotation, never the block state).
        let (translation, rotation) = scene.turn.display(translation, crate::preview::virtual_::NO_ROTATION);
        let Some(id) = layer.alloc(EntityData {
            kind: EntityKind::Block,
            pos: origin,
            state: s.state,
            translation,
            inset_translation: translation,
            scale,
            light: s.light,
            rotation,
            argb: 0,
            payload: None,
        }) else {
            warn!("preview: ran out of virtual entity ids");
            break;
        };
        scene.blocks.insert(s.local, id);
        added.push(id);
    }
    if !added.is_empty() {
        for v in &viewers {
            // Nearest to the viewer first (its last known position; sampling order without one).
            let mut order: Vec<(f64, i32)> = added
                .iter()
                .map(|&id| {
                    let d = scene.viewer_pos.get(v).map_or(0.0, |pos| {
                        layer.data(id).map_or(f64::MAX, |data| {
                            let c = data.center();
                            (c[0] - pos[0]).powi(2) + (c[1] - pos[1]).powi(2) + (c[2] - pos[2]).powi(2)
                        })
                    });
                    (d, id)
                })
                .collect();
            order.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)));
            layer.show(*v, &scene.world, SceneId::Exterior(jar), order.into_iter().map(|(_, id)| (id, 0u8)));
        }
    }
    scene.samples = new;
    scene.ready = true;
}

/// Applies the fluid quads of a finished job to `jar`'s scene (plan 18 §3.3): quads whose key is
/// gone are removed, new keys spawned, a changed colour or light is one metadata packet.
/// `colors` = `[water, lava]` ARGB.
pub fn apply_quads(p: &mut PreviewState, jar: JarId, quads: &[Quad], colors: [u32; 2]) {
    let PreviewState { layer, scenes, .. } = p;
    let Some(scene) = scenes.get_mut(&jar) else {
        return;
    };
    if quads.is_empty() && scene.quads.is_empty() {
        return;
    }
    let origin = exterior_origin(&scene.jar);
    let viewers: Vec<PlayerId> = scene.viewers.iter().copied().collect();
    let new: HashMap<QuadKey, (&Quad, u32, Option<Light>)> = quads
        .iter()
        .map(|q| {
            let colour = match q.fluid {
                FluidKind::Water => colors[0],
                FluidKind::Lava => colors[1],
            };
            // The light of the miniature's quads already went through the scene's policy.
            (q.key(), (q, shaded_argb(colour, q.face), fluid_light(q.light, q.fluid)))
        })
        .collect();
    let gone: Vec<QuadKey> = scene.quads.keys().filter(|k| !new.contains_key(k)).copied().collect();
    let mut removed: Vec<i32> = Vec::with_capacity(gone.len());
    for k in gone {
        if let Some((id, _, _)) = scene.quads.remove(&k) {
            removed.push(id);
        }
    }
    if !removed.is_empty() {
        for v in &viewers {
            layer.hide(*v, SceneId::Exterior(jar), &removed);
        }
        for id in removed {
            layer.retire(id);
        }
    }
    let mut added: Vec<i32> = Vec::new();
    for q in quads {
        let key = q.key();
        let Some(&(_, argb, light)) = new.get(&key) else {
            continue;
        };
        if let Some(entry) = scene.quads.get_mut(&key) {
            if (entry.1, entry.2) != (argb, light) {
                *entry = (entry.0, argb, light);
                let id = entry.0;
                if let Some(data) = layer.data_mut(id) {
                    data.argb = argb;
                    data.light = light;
                }
                for v in &viewers {
                    layer.meta(*v, SceneId::Exterior(jar), id, 0);
                }
            }
            continue;
        }
        let (translation, rotation, scale) = exterior_quad_transform(q, scene.scale);
        let (translation, rotation) = scene.turn.display(translation, rotation);
        let Some(id) = layer.alloc(EntityData {
            kind: EntityKind::Quad,
            pos: origin,
            state: 0,
            translation,
            inset_translation: translation,
            scale,
            light,
            rotation,
            argb,
            payload: None,
        }) else {
            warn!("preview: ran out of virtual entity ids");
            break;
        };
        scene.quads.insert(key, (id, argb, light));
        added.push(id);
    }
    if !added.is_empty() {
        for v in &viewers {
            layer.show(*v, &scene.world, SceneId::Exterior(jar), added.iter().map(|&id| (id, 0u8)));
        }
    }
}

/// Adds `viewer` (standing at `pos`) to `jar`'s scene and queues the whole current scene for it:
/// the portal face first, then the blocks nearest to the viewer first. A viewer already in the
/// scene is left alone.
pub fn enter_viewer(p: &mut PreviewState, jar: JarId, viewer: PlayerId, pos: [f64; 3]) {
    let PreviewState { layer, scenes, .. } = p;
    let Some(scene) = scenes.get_mut(&jar) else {
        return;
    };
    scene.viewer_pos.insert(viewer, pos);
    if !scene.viewers.insert(viewer) {
        return;
    }
    let inset = inset_of(scene, pos);
    if inset {
        scene.inset.insert(viewer);
    }
    let mut list: Vec<(f64, i32)> = Vec::with_capacity(scene.blocks.len().saturating_add(scene.quads.len()));
    let others = scene.contents.other_ids();
    for id in scene.blocks.values().copied().chain(scene.quads.values().map(|q| q.0)).chain(others) {
        let d = layer.data(id).map_or(f64::MAX, |data| {
            let c = data.center();
            (c[0] - pos[0]).powi(2) + (c[1] - pos[1]).powi(2) + (c[2] - pos[2]).powi(2)
        });
        list.push((d, id));
    }
    list.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)));
    let mut order: Vec<(i32, u8)> = Vec::with_capacity(list.len().saturating_add(1));
    if let Some(portal) = scene.portal {
        order.push((portal, u8::from(inset)));
    }
    order.extend(list.into_iter().map(|(_, id)| (id, 0)));
    let world = scene.world.clone();
    layer.show(viewer, &world, SceneId::Exterior(jar), order);
}

/// Removes `player` from every scene (no packets): the client forgot its virtual entities.
pub fn detach_viewer(p: &mut PreviewState, player: PlayerId) {
    for scene in p.scenes.values_mut() {
        scene.viewers.remove(&player);
        scene.inset.remove(&player);
        scene.viewer_pos.remove(&player);
        scene.text_viewers.remove(&player);
    }
}

/// `invalidate` / `section_changed`: marks the scene dirty so it is resampled.
pub fn mark_dirty(jar: JarId) {
    state::with_preview(|p| {
        if let Some(scene) = p.scenes.get_mut(&jar) {
            scene.dirty = true;
        }
    });
}

/// `refresh(jar)` (spec04 §5.3): a changed record rebuilds the scene (viewers re-enter it), an
/// unchanged one is resampled.
pub fn refresh(jar: JarId) {
    let record = state::with_repo(|r| r.by_id(jar).cloned()).flatten();
    state::with_preview(|p| {
        let keep = match (p.scenes.get(&jar), record.as_ref()) {
            (Some(scene), Some(rec)) => scene.matches(rec),
            _ => false,
        };
        if keep {
            if let Some(scene) = p.scenes.get_mut(&jar) {
                scene.dirty = true;
            }
        } else {
            drop_scene(p, jar);
        }
    });
}

/// `remove(jar)` / `seal(jar)`: the scene goes away.
pub fn remove(jar: JarId) {
    state::with_preview(|p| drop_scene(p, jar));
}

// ---------------------------------------------------------------------------------------------
// Tick phases
// ---------------------------------------------------------------------------------------------

/// Tick phase: finds exterior viewers (every `preview.update-ticks`), creates and drops scenes,
/// shows and hides them, and flips the portal face per viewer.
pub fn tick_viewers(server: &Server, _budget: &mut Budget) {
    let now = state::current_tick();
    let cfg = state::config();
    let ext = &cfg.preview.exterior;

    if !ext.enabled {
        // Disabled (also after a reload): remove everything once.
        let had = state::with_preview(|p| !p.is_idle()).unwrap_or(false);
        if had {
            state::with_preview(|p| {
                drop_all_scenes(p);
                p.candidates.clear();
            });
        }
        return;
    }

    let has_jars = state::with_repo(|r| r.has_placed_jars()).unwrap_or(false);
    let idle = state::with_preview(|p| p.is_idle()).unwrap_or(true);
    if !has_jars && idle {
        return; // zero host calls, zero allocations
    }
    let period = u64::try_from(cfg.preview.update_ticks.max(1)).unwrap_or(5);
    let due = state::with_preview(|p| {
        let due = now.saturating_sub(p.last_viewer_tick) >= period;
        if due {
            p.last_viewer_tick = now;
        }
        due
    })
    .unwrap_or(false);
    if !due {
        return;
    }

    let players = tick::cached_players(server);
    viewer_pass(server, &players, now, ext.viewer_distance);
}

/// Whether the world of key `world` has sky light (Plan 17): from the dimension part of the key,
/// else one host lookup (a bare custom world name). An unknown world counts as having sky.
#[must_use]
pub fn world_has_sky(server: &Server, world: &str) -> bool {
    let canonical = wiaj_core::world_key::canonical(world);
    if let (_, Some(dimension)) = wiaj_core::world_key::split_key(&canonical) {
        return dimension_has_sky(dimension);
    }
    crate::worlds::by_key(server, world).is_none_or(|w| dimension_has_sky(&w.get_dimension()))
}

/// What one viewer pass did (selftest / diagnostics).
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct PassStats {
    /// Players inside the viewer range of a placed jar.
    pub candidates: usize,
    /// Host calls made by the pass itself (excluding the shared player cache).
    pub host_calls: u64,
}

/// One pass over `players` (the shared per-tick cache): candidates by chunk-index lookup, Java
/// check, scene creation, enter / leave, portal flips, dropping scenes nobody sees.
#[allow(clippy::too_many_lines)]
pub fn viewer_pass(server: &Server, players: &[PlayerSnapshot], now: u64, radius: f64) -> PassStats {
    let mut host_calls: u64 = 0;
    let text_range = state::config().preview.content.text_range;
    // 1. Candidates: players inside the viewer box/sphere of a placed jar (index lookup by the
    //    player's chunk, never players x jars).
    let cands: Vec<(PlayerId, JarId, [f64; 3])> = state::with_repo(|repo| {
        let mut v: Vec<(PlayerId, JarId, [f64; 3])> = Vec::new();
        for pl in players {
            let (cx, cz) = (chunk_of(pl.pos[0]), chunk_of(pl.pos[2]));
            for &jid in repo.viewer_jars_in_chunk(&pl.world_name, cx, cz) {
                let Some(rec) = repo.by_id(jid) else { continue };
                if rec.placed() && is_exterior_viewer(pl.pos, rec.outside_center(), radius) {
                    v.push((pl.id, jid, pl.pos));
                }
            }
        }
        v
    })
    .unwrap_or_default();

    // 2. Who may be shown now: seen as a candidate before, not in a transition, Java known.
    let mut to_check: Vec<PlayerId> = Vec::new();
    let eligible: Vec<(PlayerId, JarId, [f64; 3])> = state::with_preview(|p| {
        p.candidates.retain(|pid, _| cands.iter().any(|c| c.0 == *pid));
        p.quiet_until.retain(|_, until| *until > now);
        let mut out = Vec::new();
        for &(pid, jid, pos) in &cands {
            let already = p.scenes.get(&jid).is_some_and(|s| s.viewers.contains(&pid));
            if already {
                out.push((pid, jid, pos));
                continue;
            }
            if p.quiet_until.contains_key(&pid) {
                continue;
            }
            let first = *p.candidates.entry(pid).or_insert(now);
            if first == now {
                continue; // shown one viewer-tick later
            }
            match p.java.get(&pid) {
                Some(true) => out.push((pid, jid, pos)),
                Some(false) => {}
                None => {
                    if !to_check.contains(&pid) {
                        to_check.push(pid);
                    }
                }
            }
        }
        out
    })
    .unwrap_or_default();

    // 3. Java check (host calls) for new candidates; they are shown on the next viewer pass.
    if !to_check.is_empty() {
        let mut found: Vec<(PlayerId, bool)> = Vec::new();
        for pid in to_check {
            if let Some(player) = server.get_player_by_uuid(state::uuid_from_player_id(pid)) {
                found.push((pid, player.as_java().is_some()));
            }
        }
        let n = found.len() as u64 * 2;
        host_calls = host_calls.saturating_add(n);
        note_host_calls(n);
        state::with_preview(|p| {
            for (pid, java) in found {
                p.java.insert(pid, java);
            }
        });
    }

    // 4. Scenes for jars that gained a viewer: record clone + portal block state (cached after
    //    the first resolution; host calls only the first time).
    let need: Vec<JarId> = state::with_preview(|p| {
        let mut v: Vec<JarId> = Vec::new();
        for &(_, jid, _) in &eligible {
            if !p.scenes.contains_key(&jid) && !v.contains(&jid) {
                v.push(jid);
            }
        }
        v
    })
    .unwrap_or_default();
    let mut built: Vec<(JarRecord, Option<u16>, bool)> = Vec::new();
    for jid in need {
        let Some(rec) = state::with_repo(|r| r.by_id(jid).cloned()).flatten() else {
            continue;
        };
        let portal_state = rec.outside_door_face().and_then(|face| {
            let axis = portal_axis(face)?;
            palette::string_to_state(&format!("minecraft:nether_portal[axis={axis}]"))
        });
        let sky = world_has_sky(server, rec.world());
        built.push((rec, portal_state, sky));
    }

    // 5. Apply (pure state changes under one lock).
    let by_id: HashMap<PlayerId, &PlayerSnapshot> = if players.is_empty() {
        HashMap::new()
    } else {
        players.iter().map(|s| (s.id, s)).collect()
    };
    state::with_preview(|p| {
        for (rec, portal_state, sky) in &built {
            if !p.scenes.contains_key(&rec.id()) {
                create_scene(p, rec, *portal_state, *sky);
            }
        }

        // Leaving viewers.
        let jars: Vec<JarId> = p.scenes.keys().copied().collect();
        for jid in &jars {
            let viewers: Vec<PlayerId> = p
                .scenes
                .get(jid)
                .map(|s| s.viewers.iter().copied().collect())
                .unwrap_or_default();
            for v in viewers {
                if cands.iter().any(|c| c.0 == v && c.1 == *jid) {
                    continue;
                }
                let same_world = match (by_id.get(&v), p.layer.viewer_world(v)) {
                    (None, _) => false,
                    (Some(s), Some(w)) => s.world_name == w,
                    (Some(_), None) => true,
                };
                if let Some(scene) = p.scenes.get_mut(jid) {
                    scene.viewers.remove(&v);
                    scene.inset.remove(&v);
                    scene.viewer_pos.remove(&v);
                    scene.text_viewers.remove(&v);
                }
                if same_world {
                    p.layer.hide_scene(v, SceneId::Exterior(*jid));
                } else {
                    // The client forgot the entities (world change, relog): no removes.
                    p.layer.forget(v);
                    detach_viewer(p, v);
                }
            }
        }

        // Entering viewers.
        for &(pid, jid, pos) in &eligible {
            enter_viewer(p, jid, pid, pos);
        }

        // Portal face: re-send the translation only when the viewer's side flipped. Sign text:
        // shown or hidden when the viewer crossed the text range (plan 18 §3.7).
        for &(pid, jid, pos) in &cands {
            let PreviewState { layer, scenes, .. } = p;
            let Some(scene) = scenes.get_mut(&jid) else {
                continue;
            };
            if !scene.viewers.contains(&pid) {
                continue;
            }
            scene.viewer_pos.insert(pid, pos);
            let (lo, hi) = scene.outside_box();
            let near = within_text_range(pos, lo, hi, text_range);
            if near != scene.text_viewers.contains(&pid) {
                let sid = SceneId::Exterior(jid);
                if near {
                    scene.text_viewers.insert(pid);
                    scene.contents.show_texts(layer, sid, &scene.world, pid);
                } else {
                    scene.text_viewers.remove(&pid);
                    scene.contents.hide_texts(layer, sid, pid);
                }
            }
            let Some(portal) = scene.portal else {
                continue;
            };
            let now_inset = inset_of(scene, pos);
            if now_inset != scene.inset.contains(&pid) {
                if now_inset {
                    scene.inset.insert(pid);
                } else {
                    scene.inset.remove(&pid);
                }
                layer.meta(pid, SceneId::Exterior(jid), portal, u8::from(now_inset));
            }
        }

        // Scenes nobody sees any more go away (lazy: no viewer, no scene, no memory).
        let empty: Vec<JarId> = p
            .scenes
            .iter()
            .filter(|(_, s)| s.viewers.is_empty())
            .map(|(id, _)| *id)
            .collect();
        for id in empty {
            drop_scene(p, id);
        }
    });
    PassStats {
        candidates: cands.len(),
        host_calls,
    }
}

/// Tick phase: samples scenes under the tick budget and applies finished results as diffs.
pub fn tick_sample(_server: &Server, budget: &mut Budget) {
    let now = state::current_tick();
    let cfg = state::config();
    let block_update = u64::try_from(cfg.preview.block_update_ticks.max(1)).unwrap_or(1);
    let maximum = usize::try_from(cfg.preview.exterior.max_blocks.max(0)).unwrap_or(0);

    let todo: Vec<JarId> = state::with_preview(|p| {
        if p.scenes.is_empty() {
            return Vec::new();
        }
        p.scenes
            .iter()
            .filter(|(_, s)| s.needs_work(now, block_update))
            .map(|(id, _)| *id)
            .collect()
    })
    .unwrap_or_default();
    if todo.is_empty() {
        return;
    }

    let mut floor = MIN_UNITS_PER_TICK;
    for jid in todo {
        // Take the running job out of the scene (stepping happens outside the preview lock), or
        // note that a fresh one must start: the dirty flag is cleared now so a change during the
        // job re-arms it.
        let work = state::with_preview(|p| {
            let scene = p.scenes.get_mut(&jid)?;
            if let Some(job) = scene.job.take() {
                return Some(Work::Resume(Box::new(job), scene.cell, scene.scale));
            }
            scene.dirty = false;
            scene.last_start = now;
            Some(Work::Start {
                cell: scene.cell,
                scale: scene.scale,
                assembly: scene.assembly.clone(),
                light: scene.light,
            })
        })
        .flatten();
        let (mut job, cell, scale) = match work {
            None => continue,
            Some(Work::Resume(job, cell, scale)) => (*job, cell, scale),
            Some(Work::Start {
                cell,
                scale,
                assembly,
                light,
            }) => {
                // Facts of every state in the snapshot first (one host lookup per distinct state,
                // cached), then a real job over the snapshot.
                let (version, unknown) = content::with_snapshot(cell, |snap| match snap {
                    Some(s) => (
                        s.version(),
                        state::with_palette(|pl| unknown_states(s, &pl.facts)).unwrap_or_default(),
                    ),
                    None => (0, Vec::new()),
                });
                if !unknown.is_empty() {
                    let calls = palette::ensure_preview_facts(&unknown);
                    note_host_calls(u64::from(calls));
                }
                (
                    SampleJob::with_light(&assembly, scale, maximum, version, light)
                        .with_pairs(cfg.preview.blocks.keep_pairs)
                        .with_fluids(palette::fluid_style(&cfg.preview.fluids)),
                    cell,
                    scale,
                )
            }
        };

        // Step under the budget: slices of 256 units, the clock checked between slices.
        let empty = Snapshot::new(scale);
        let mut done = job.is_done();
        while !done {
            done = content::with_snapshot(cell, |snap| {
                state::with_palette(|pl| match snap {
                    Some(s) => job.step(s, &pl.facts, STEP_UNITS),
                    None => job.step(&empty, &pl.facts, STEP_UNITS),
                })
                .unwrap_or(true)
            });
            if done {
                break;
            }
            floor = floor.saturating_sub(STEP_UNITS);
            if floor == 0 && !budget.check_time() {
                break;
            }
        }

        if done {
            let missing = job.missing_facts();
            let (mut samples, quads) = job.finish_all();
            let capped = maximum > 0 && samples.len().saturating_add(quads.len()) >= maximum;
            let switches = cfg.preview.content.switches();
            let seen = state::with_preview(|p| {
                p.scenes.get(&jid).map(|s| (exterior_origin(&s.jar), s.turn, s.viewer_pos.values().copied().collect::<Vec<_>>()))
            })
            .flatten();
            let (content_list, replaced) = seen
                .map(|(o, turn, viewers)| content_list(cell, scale, o, turn, &viewers, &samples, &switches))
                .unwrap_or_default();
            // A banner, head or pot drawn as its item is not drawn as a block as well.
            if !replaced.is_empty() {
                samples.retain(|s| !replaced.contains(&s.local));
            }
            let colors = [cfg.preview.fluids.water_color, cfg.preview.fluids.lava_color];
            let warn_now = state::with_preview(|p| {
                let warn_now = capped && p.scenes.get(&jid).is_some_and(|s| !s.cap_warned);
                apply_samples(p, jid, samples);
                apply_quads(p, jid, &quads, colors);
                apply_contents(p, jid, content_list);
                if let Some(scene) = p.scenes.get_mut(&jid) {
                    if warn_now {
                        scene.cap_warned = true;
                    }
                    if missing {
                        scene.dirty = true;
                    }
                }
                warn_now
            })
            .unwrap_or(false);
            if warn_now {
                warn!(
                    "Jar {jid} has more visible blocks than preview.exterior.max-blocks ({maximum}); the miniature is truncated."
                );
            }
        } else {
            state::with_preview(|p| {
                if let Some(scene) = p.scenes.get_mut(&jid) {
                    scene.job = Some(job);
                }
            });
        }
        if floor == 0 && !budget.check_time() {
            break;
        }
    }
}

/// The content displays of a finished sample list (plan 18 §3.6.2): every drawn block with a
/// content form whose block entity data in the snapshot parses, mapped like its block display;
/// and the blocks whose display an item replaces. The extra displays are capped by
/// `max-entities`, nearest to a viewer first (to the jar when nobody looks, §3.6.3).
fn content_list(
    cell: i32,
    scale: i32,
    origin: [f64; 3],
    turn: MiniatureTurn,
    viewers: &[[f64; 3]],
    samples: &[Sample],
    sw: &ContentSwitches,
) -> (Vec<(ContentKey, EntityData)>, HashSet<[i32; 3]>) {
    let forms: Vec<(usize, ContentForm)> = state::with_palette(|pl| {
        samples
            .iter()
            .enumerate()
            .filter(|(_, s)| s.shape == 0)
            .filter_map(|(i, s)| pl.facts.forms.content(s.state).map(|f| (i, f.clone())))
            .collect()
    })
    .unwrap_or_default();
    if forms.is_empty() {
        return (Vec::new(), HashSet::new());
    }
    let parsed: Vec<(usize, ContentForm, be::Content)> = content::with_snapshot(cell, |snap| {
        let Some(snap) = snap else { return Vec::new() };
        forms
            .into_iter()
            .filter_map(|(i, form)| {
                let sample = samples.get(i)?;
                let nbt = snap.block_entities.get(&sample.local)?;
                let parsed = be::parse(form.kind, nbt)?;
                Some((i, form, parsed))
            })
            .collect()
    });
    let unit = exterior_unit(scale);
    let blocks: Vec<BlockContents<[i32; 3]>> = parsed
        .into_iter()
        .filter_map(|(i, form, parsed)| {
            let sample = samples.get(i)?;
            contents::note_unknown_items(&form, &parsed);
            let local = sample.local;
            let [cx, cy, cz] = turn.point(exterior_point(local, [0.5; 3], scale));
            let [ox, oy, oz] = origin;
            let at = [ox + f64::from(cx), oy + f64::from(cy), oz + f64::from(cz)];
            let dist2 = if viewers.is_empty() {
                dist2(at, origin)
            } else {
                viewers.iter().map(|v| dist2(at, *v)).fold(f64::INFINITY, f64::min)
            };
            Some(BlockContents { key: local, dist2, kind: form.kind, displays: content_displays(&form, &parsed, sample.light, sw) })
        })
        .collect();
    let mut out: Vec<(ContentKey, EntityData)> = Vec::new();
    let mut replaced: HashSet<[i32; 3]> = HashSet::new();
    for b in cap_contents(blocks, sw.max_entities) {
        let local = b.key;
        for d in b.displays {
            if d.replaces_block {
                replaced.insert(local);
            }
            let map = |p: [f64; 3]| turn.point(exterior_point(local, p, scale));
            out.push(((local, d.part), contents::entity(origin, &d, &map, unit, turn.rotation)));
        }
    }
    (out, replaced)
}

/// Squared distance.
fn dist2(a: [f64; 3], b: [f64; 3]) -> f64 {
    a.iter().zip(b.iter()).map(|(x, y)| (x - y) * (x - y)).sum()
}

/// Brings `jar`'s content displays in line with `list` (text only to the viewers in range).
fn apply_contents(p: &mut PreviewState, jar: JarId, list: Vec<(ContentKey, EntityData)>) {
    let PreviewState { layer, scenes, .. } = p;
    let Some(scene) = scenes.get_mut(&jar) else {
        return;
    };
    if list.is_empty() && scene.contents.is_empty() {
        return;
    }
    let viewers: Vec<PlayerId> = scene.viewers.iter().copied().collect();
    let text_viewers: Vec<PlayerId> = scene.text_viewers.iter().copied().collect();
    scene.contents.apply(layer, SceneId::Exterior(jar), &scene.world, list, &viewers, &text_viewers);
}
