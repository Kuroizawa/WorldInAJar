//! Interior scenes: the outside world seen from inside a jar (Plan 10 B, spec04 §6-§8, §11.3-§11.5).
//!
//! * A scene exists only while the jar has **interior viewers**: the Java occupants with a
//!   confirmed session. A scene without viewers is kept in memory for [`SCENE_KEEP_TICKS`] (the
//!   next entry shows it at once and corrects it with a diff), then dropped.
//! * The walls, floor, ceiling and the portal are built from the jar's geometry alone; the
//!   outside blocks come from the **live outside world**, sampled by a resumable
//!   [`InteriorJob`] (one host read per offset) under the shared tick budget. The job only runs
//!   while **every chunk of the radius box is loaded** (R3: reads of unloaded chunks return air
//!   and would erase the scene); otherwise the last scene stays.
//! * A carried jar (not placed) gets the **sealed** scene: black walls and the portal slab.
//! * Changes are applied as a diff through the virtual layer of plan 09 (`SceneId::Interior`).
//! * **Light** (plan 17): every display carries a brightness override. With
//!   `preview.lighting.mode = "real"` the job reads the real light around the drawn faces (the
//!   light stage, two host calls per position, under the same budget), the outside cache keeps it
//!   for the cold path, and a change of the area is followed by one forced re-read
//!   [`LIGHT_SETTLE_TICKS`] later (the host's light engine drains its queue once per tick, so a
//!   read right after a change can see the old light).

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Instant;

use pumpkin_plugin_api::Server;
use pumpkin_plugin_api::world::BlockPos;
use tracing::{debug, warn};
use wiaj_core::assembly::JarAssembly;
use wiaj_core::ids::{JarId, PlayerId};
use wiaj_core::interior_geo::CellGeo;
use wiaj_core::config::LightingMode;
use wiaj_core::preview::LightPolicy;
use wiaj_core::preview::content_display::{BlockContents, cap_contents, content_displays};
use wiaj_core::preview::form::ContentForm;
use wiaj_core::preview::interior::interior_block_transform;
use wiaj_core::preview::wire::Light;
use wiaj_core::preview::content::{self, Content, ContentReads, ContentTarget, MAX_CONTENT_READS_PER_TICK};
use wiaj_core::preview::interior::{
    InteriorJob, JobParams, OcclusionCache, OffsetCache, OutsideLight, OutsideSample, OutsideTurn, PURE_UNIT, READ_UNIT, Stage,
    interior_center,
    occlusion_key,
};
use wiaj_core::preview::scene::{
    DoorSpec, InteriorItem, InteriorKey, InteriorScene as SampledScene, SurfaceStates, build_surfaces, diff_items,
    surface_light,
};
use wiaj_core::record::JarRecord;
use wiaj_core::scan_budget::{self, SCANNER_SHARE, UnitRequest};

use crate::interior::{palette, world};
use crate::preview::contents::{self as content_entities, ContentEntities, ContentKey};
use crate::preview::outside;
use crate::preview::virtual_::{EntityData, EntityKind, SceneId, note_host_calls};
use crate::state::{self, PlayerSnapshot, PreviewState};
use crate::tick::{self, Budget};

/// Ticks a scene without viewers stays in memory (Plan 10 B2).
pub const SCENE_KEEP_TICKS: u64 = 6000;
/// Ticks between two viewer passes (a new occupant is noticed fast: the outside chunks go away
/// soon after the player walked in).
const VIEWER_PASS_TICKS: u64 = 2;
/// Height of the world above `get_min_y` the sampling accepts (like the interior scanner).
const WORLD_HEIGHT: i32 = 384;
/// Share of the tick budget the interior sampling may use on its own (more than the scanner's
/// quarter: the scene is what the player is waiting for).
const SHARE: f64 = SCANNER_SHARE * 2.0;
/// Pure-stage units that always run per tick, so a job finishes even with no budget left.
const MIN_PURE_UNITS: usize = 2;
/// Ticks after a change of the sampled area (or a block event within light range of it) before
/// the light is read again with a forced scan: the host drains its light queue once per tick and
/// may lag a few ticks behind the blocks.
pub const LIGHT_SETTLE_TICKS: u64 = 20;
/// How far a block change can change light (a light level of 15 falls off to 0 in 15 blocks): a
/// block event this far outside the sampling box schedules a light re-read.
const LIGHT_REACH: i32 = 15;
/// Longest the synchronous light read at entry may take (after the block read of the same entry).
const ENTRY_LIGHT_LIMIT: std::time::Duration = std::time::Duration::from_millis(2);

static ACTIVE: AtomicBool = AtomicBool::new(false);

/// Whether any non-sealed interior scene exists (the place / break handlers only resolve the
/// world name for [`transport_block`] when it does: unrelated blocks cost no host call).
#[must_use]
pub fn is_active() -> bool {
    ACTIVE.load(Ordering::Relaxed)
}

/// What the last finished sampling job did (selftest / diagnostics).
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct ScanReport {
    /// Ticks from the first read to the applied result.
    pub ticks: u64,
    /// Block reads (host calls).
    pub reads: usize,
    /// Blocks drawn.
    pub blocks: usize,
    /// The occlusion result came from the cache.
    pub cache_hit: bool,
    /// The rescan found nothing changed.
    pub unchanged: bool,
}

/// One interior scene.
#[derive(Debug)]
pub struct InScene {
    jar: JarRecord,
    world: String,
    origin: [i32; 3],
    scale: i32,
    /// Interior size in blocks (interior frame).
    size: [i32; 3],
    cell_min: [i32; 3],
    /// Outside assembly: the sampling of the outside world is in the outside frame (plan 19).
    assembly: JarAssembly,
    /// Plan 19: how outside-frame samples are drawn in the interior frame.
    turn: OutsideTurn,
    sealed: bool,
    /// Confirmed Java occupants that see (or are about to see) the scene.
    pub viewers: HashSet<PlayerId>,
    /// Fixed displays (walls, floor, ceiling, portal).
    surfaces: Vec<InteriorItem>,
    /// Current displays in creation order (the diff baseline).
    items: Vec<InteriorItem>,
    ids: HashMap<InteriorKey, i32>,
    prev_states: Option<Arc<Vec<u16>>>,
    job: Option<InteriorJob>,
    job_started: u64,
    dirty: bool,
    last_start: u64,
    next_refresh: u64,
    last_viewed: u64,
    cap_warned: bool,
    /// The outside chunks were not all loaded at the last attempt.
    waiting_for_chunks: bool,
    /// Somebody is entering or inside the jar (a session exists, even a pending one): the first
    /// sampling must start at once, while the outside chunks the player just left are still
    /// loaded.
    expecting: bool,
    /// The running job was fed from the outside cache (no live reads).
    job_from_cache: bool,
    /// The "no outside cache at all" note was logged for this scene.
    cold_noted: bool,
    /// Lighting of this scene (config and whether the outside world has sky light).
    light: LightPolicy,
    /// Tick from which a forced light re-read is due (`0`: none).
    light_due: u64,
    /// The running job is such a forced re-read (it does not schedule another one).
    job_forced: bool,
    /// Contents of the drawn block entities and their read cycle (plan 18 §3.6.1).
    pub contents: ContentReads,
    /// Their extra displays (plan 18 §3.6.2); every viewer sees the text.
    content_displays: ContentEntities,
    /// The last display list of the sampling, before the blocks an item replaces were taken out.
    unfiltered: Vec<InteriorItem>,
    /// Outside blocks drawn as their item (banner, head, pot), not as a block.
    replaced: HashSet<[i32; 3]>,
}

impl InScene {
    fn needs_work(&self, now: u64, block_update: u64) -> bool {
        !self.sealed
            && (!self.viewers.is_empty() || self.expecting)
            && (self.job.is_some()
                || (self.dirty && now >= self.last_start.saturating_add(block_update))
                || now >= self.next_refresh
                || self.light_due_at(now))
    }

    /// Whether a forced light re-read is due at `now`.
    const fn light_due_at(&self, now: u64) -> bool {
        self.light_due != 0 && now >= self.light_due
    }

    /// Schedules a forced light re-read (keeps an earlier one: at most one per settle period).
    fn schedule_light(&mut self, now: u64) {
        if self.light_due == 0 && self.light.mode == wiaj_core::preview::LightMode::Real {
            self.light_due = now.saturating_add(LIGHT_SETTLE_TICKS).max(1);
        }
    }

    /// Whether `record` describes the geometry this scene was built for.
    fn matches(&self, record: &JarRecord) -> bool {
        let a = &self.jar;
        self.sealed == crate::topology::scene_sealed(record)
            && a.world() == record.world()
            && a.outside_origin() == record.outside_origin()
            && a.scale() == record.scale()
            && a.cell() == record.cell()
            && a.interior_assembly() == record.interior_assembly()
            && a.rotation() == record.rotation()
            && a.interior_door_face() == record.interior_door_face()
            && (a.interior_door_face().is_none() || a.interior_door_cell() == record.interior_door_cell())
    }

    /// Whether this (non-sealed) scene's sampling box contains the outside block `pos`.
    fn contains_block(&self, world: &str, pos: [i32; 3], radius: i32) -> bool {
        if self.sealed || self.world != world {
            return false;
        }
        let a = &self.assembly;
        let lo = |axis: usize, m: i32| self.origin.get(axis).copied().unwrap_or(0).saturating_add(m).saturating_sub(radius);
        let hi = |axis: usize, m: i32| self.origin.get(axis).copied().unwrap_or(0).saturating_add(m).saturating_add(radius);
        let p = |axis: usize| pos.get(axis).copied().unwrap_or(0);
        p(0) >= lo(0, a.min_x())
            && p(0) < hi(0, a.max_x())
            && p(1) >= lo(1, a.min_y())
            && p(1) < hi(1, a.max_y())
            && p(2) >= lo(2, a.min_z())
            && p(2) < hi(2, a.max_z())
    }

    /// Whether the scene shows the sealed room of a carried jar.
    #[must_use]
    pub const fn is_sealed(&self) -> bool {
        self.sealed
    }

    /// Whether the scene samples the outside itself right now (viewers inside, or somebody about
    /// to enter): the outside cache's capture phase leaves such a jar alone.
    #[must_use]
    pub fn samples_live(&self) -> bool {
        !self.sealed && (!self.viewers.is_empty() || self.expecting)
    }
}

/// Interior-preview state inside [`PreviewState`].
#[derive(Debug, Default)]
pub struct InteriorPreview {
    /// One scene per jar that has (or recently had) interior viewers.
    pub scenes: HashMap<JarId, InScene>,
    /// Memo of the sampling offsets.
    pub offsets: OffsetCache,
    /// Occlusion LRU (64 entries).
    pub occlusion: OcclusionCache,
    /// Resolved surface block states (once).
    pub surface_states: Option<SurfaceStates>,
    /// Tick of the last viewer pass.
    pub last_viewer_tick: u64,
    /// Consecutive ticks on which a wanted unit of work could not be afforded.
    pub starved_ticks: u32,
    /// Block reads performed since start.
    pub reads_total: u64,
    /// Report of the last finished job.
    pub last_scan: ScanReport,
    /// Scans finished since start (including unchanged ones).
    pub scans: u64,
    /// Block entity reads of the content cycle since start (plan 18).
    pub content_reads: u64,
}

impl InteriorPreview {
    /// Whether nothing is held.
    #[must_use]
    pub fn is_idle(&self) -> bool {
        self.scenes.is_empty()
    }
}

fn refresh_active(p: &PreviewState) {
    ACTIVE.store(p.interior.scenes.values().any(|s| !s.sealed), Ordering::Relaxed);
}

// ---------------------------------------------------------------------------------------------
// Pure state operations (called under the preview lock; no host calls)
// ---------------------------------------------------------------------------------------------

fn center_of(s: &InScene) -> [f64; 3] {
    interior_center(s.cell_min, s.size)
}

fn entity_of(s: &InScene, item: &InteriorItem) -> EntityData {
    EntityData {
        kind: if item.is_quad() { EntityKind::Quad } else { EntityKind::Block },
        pos: center_of(s),
        state: item.state,
        translation: item.translation,
        inset_translation: item.translation,
        scale: item.scale,
        light: item.light,
        rotation: item.rotation,
        argb: item.argb,
        payload: None,
    }
}

/// World-space centre of the drawn box of `item` (for nearest-first ordering).
fn box_center(s: &InScene, item: &InteriorItem) -> [f64; 3] {
    let c = center_of(s);
    // Plan 19: the half extent turned with the display's left rotation (identity: unchanged).
    let half = |i: usize| -> f64 {
        if item.is_quad() { 0.0 } else { f64::from(item.scale.get(i).copied().unwrap_or(0.0)) * 0.5 }
    };
    let h = wiaj_core::preview::transform::rotate_by_quaternion(item.rotation, [half(0), half(1), half(2)]);
    let at = |i: usize| -> f64 {
        c.get(i).copied().unwrap_or(0.0)
            + f64::from(item.translation.get(i).copied().unwrap_or(0.0))
            + h.get(i).copied().unwrap_or(0.0)
    };
    [at(0), at(1), at(2)]
}

fn dist2(a: [f64; 3], b: [f64; 3]) -> f64 {
    (0..3).map(|i| (a.get(i).copied().unwrap_or(0.0) - b.get(i).copied().unwrap_or(0.0)).powi(2)).sum()
}

/// Drops a scene: every viewer gets the removes, every entity is retired.
pub fn drop_scene(p: &mut PreviewState, jar: JarId) {
    let Some(scene) = p.interior.scenes.remove(&jar) else {
        return;
    };
    for v in &scene.viewers {
        p.layer.hide_scene(*v, SceneId::Interior(jar));
    }
    for id in scene.ids.values().copied().chain(scene.content_displays.ids()) {
        p.layer.retire(id);
    }
    refresh_active(p);
}

/// Drops every interior scene (preview disabled, config reload, `on_unload`).
pub fn drop_all(p: &mut PreviewState) {
    let ids: Vec<JarId> = p.interior.scenes.keys().copied().collect();
    for id in ids {
        drop_scene(p, id);
    }
}

/// The lighting of a scene of a jar standing in a world with (`sky`) or without sky light.
#[must_use]
pub fn scene_light(sky: bool) -> LightPolicy {
    LightPolicy::from_config(&state::config().preview.lighting, sky)
}

/// Creates the scene of `rec` (surfaces at once, lit by `light` without any light read yet).
pub fn create_scene(
    p: &mut PreviewState,
    rec: &JarRecord,
    cell_min: [i32; 3],
    states: &SurfaceStates,
    now: u64,
    light: LightPolicy,
) {
    let sealed = crate::topology::scene_sealed(rec);
    let size = [rec.interior_size_x(), rec.interior_size_y(), rec.interior_size_z()];
    // Interior frame: walls, floor, ceiling and the portal as built inside.
    let door = rec.interior_door_face().map(|face| DoorSpec {
        face,
        cell: [rec.interior_door_x(), rec.interior_door_y(), rec.interior_door_z()],
    });
    let turn = OutsideTurn::of_record(rec);
    let none = OutsideLight::default();
    let surfaces: Vec<InteriorItem> = build_surfaces(rec.interior_assembly(), rec.scale(), size, door, states, sealed)
        .into_iter()
        .map(|item| InteriorItem {
            light: surface_light(item.key, &none, &light, &turn),
            ..item
        })
        .collect();
    let mut scene = InScene {
        jar: rec.clone(),
        world: rec.world().to_owned(),
        origin: rec.outside_origin(),
        scale: rec.scale(),
        size,
        cell_min,
        assembly: rec.outside_assembly().clone(),
        turn,
        sealed,
        viewers: HashSet::new(),
        surfaces: surfaces.clone(),
        items: Vec::new(),
        ids: HashMap::new(),
        prev_states: None,
        job: None,
        job_started: 0,
        dirty: !sealed,
        last_start: 0,
        next_refresh: 0,
        last_viewed: now,
        cap_warned: false,
        waiting_for_chunks: false,
        expecting: true,
        job_from_cache: false,
        cold_noted: false,
        light,
        light_due: 0,
        job_forced: false,
        contents: ContentReads::default(),
        content_displays: ContentEntities::default(),
        unfiltered: Vec::new(),
        replaced: HashSet::new(),
    };
    // The surfaces exist at once; the outside blocks follow when the first job is done.
    for item in &surfaces {
        let data = entity_of(&scene, item);
        let Some(id) = p.layer.alloc(data) else {
            warn!("preview: ran out of virtual entity ids");
            break;
        };
        scene.ids.insert(item.key, id);
        scene.items.push(*item);
    }
    scene.unfiltered.clone_from(&scene.items);
    debug!(
        "interior scene of jar {} created at tick {now} ({} surfaces, sealed {sealed})",
        rec.id(),
        surfaces.len()
    );
    p.interior.scenes.insert(rec.id(), scene);
    refresh_active(p);
}

/// Adds `viewer` (standing at `pos`) and queues the whole current scene for it, nearest first.
pub fn enter_viewer(p: &mut PreviewState, jar: JarId, viewer: PlayerId, pos: [f64; 3], interior_world: &str, now: u64) {
    let PreviewState { layer, interior, .. } = p;
    let Some(scene) = interior.scenes.get_mut(&jar) else {
        return;
    };
    scene.last_viewed = now;
    if !scene.viewers.insert(viewer) {
        return;
    }
    // A scene that waited for viewers is corrected on entry.
    scene.dirty = true;
    scene.next_refresh = scene.next_refresh.min(now);
    let mut list: Vec<(f64, i32)> = scene
        .items
        .iter()
        .filter_map(|item| scene.ids.get(&item.key).map(|id| (dist2(box_center(scene, item), pos), *id)))
        .collect();
    list.extend(scene.content_displays.entries().map(|(id, d)| (dist2(d.center(), pos), id)));
    list.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)));
    layer.show(
        viewer,
        interior_world,
        SceneId::Interior(jar),
        list.into_iter().map(|(_, id)| (id, 0u8)),
    );
}

/// Applies a new display list to `jar`'s scene as a diff: removes, in-place block-state changes,
/// adds (nearest to the first viewer first).
pub fn apply_items(p: &mut PreviewState, jar: JarId, new: Vec<InteriorItem>, interior_world: &str, anchor: [f64; 3]) {
    let PreviewState { layer, interior, .. } = p;
    let Some(scene) = interior.scenes.get_mut(&jar) else {
        return;
    };
    let _ = interior_world;
    let d = diff_items(&scene.items, &new);
    let viewers: Vec<PlayerId> = scene.viewers.iter().copied().collect();

    let mut removed: Vec<i32> = Vec::with_capacity(d.remove.len());
    for key in &d.remove {
        if let Some(id) = scene.ids.remove(key) {
            removed.push(id);
        }
    }
    if !removed.is_empty() {
        for v in &viewers {
            layer.hide(*v, SceneId::Interior(jar), &removed);
        }
        for id in removed {
            layer.retire(id);
        }
    }
    for item in &d.change {
        let Some(&id) = scene.ids.get(&item.key) else {
            continue;
        };
        if let Some(data) = layer.data_mut(id) {
            data.state = item.state;
            data.light = item.light;
            data.argb = item.argb;
        }
        for v in &viewers {
            layer.meta(*v, SceneId::Interior(jar), id, 0);
        }
    }
    let mut added: Vec<(f64, i32)> = Vec::with_capacity(d.add.len());
    for item in &d.add {
        let data = entity_of(scene, item);
        let Some(id) = layer.alloc(data) else {
            warn!("preview: ran out of virtual entity ids");
            break;
        };
        scene.ids.insert(item.key, id);
        added.push((dist2(box_center(scene, item), anchor), id));
    }
    if !added.is_empty() {
        added.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)));
        for v in &viewers {
            layer.show(
                *v,
                interior_world,
                SceneId::Interior(jar),
                added.iter().map(|&(_, id)| (id, 0u8)),
            );
        }
    }
    scene.items = new;
}

/// Removes `player` from every interior scene (no packets): the client forgot its entities.
pub fn detach_viewer(p: &mut PreviewState, player: PlayerId) {
    for scene in p.interior.scenes.values_mut() {
        scene.viewers.remove(&player);
    }
}

// ---------------------------------------------------------------------------------------------
// Hooks (spec04 §5.3)
// ---------------------------------------------------------------------------------------------

/// `invalidate(jar)`: the scene is resampled.
pub fn mark_dirty(jar: JarId) {
    state::with_preview(|p| {
        if let Some(s) = p.interior.scenes.get_mut(&jar) {
            s.dirty = true;
            s.next_refresh = 0;
        }
    });
}

/// `refresh(jar)`: a changed record rebuilds the scene (viewers re-enter it on the next pass), an
/// unchanged one is resampled; a jar that is not placed has no block scene.
pub fn refresh(jar: JarId) {
    let record = state::with_repo(|r| r.by_id(jar).cloned()).flatten();
    state::with_preview(|p| {
        let keep = match (p.interior.scenes.get(&jar), record.as_ref()) {
            (Some(scene), Some(rec)) => scene.matches(rec),
            _ => false,
        };
        if keep {
            if let Some(s) = p.interior.scenes.get_mut(&jar) {
                s.dirty = true;
                s.next_refresh = 0;
            }
        } else {
            drop_scene(p, jar);
        }
    });
}

/// `remove(jar)` / `seal(jar)`: the scene goes away (a carried jar with occupants gets a sealed
/// scene from the next viewer pass).
pub fn remove(jar: JarId) {
    state::with_preview(|p| drop_scene(p, jar));
}

/// `transportBlock(world, pos)` (spec04 §8.1): a block of the outside world changed; every scene
/// whose sampling box contains it is resampled (coalesced to one scan per `block-update-ticks`).
///
/// A change within light reach of the box (inside it or up to [`LIGHT_REACH`] blocks around it)
/// also schedules a forced light re-read once the host's light engine settled.
pub fn transport_block(world: &str, pos: [i32; 3]) {
    let radius = state::config().preview.interior.outside_radius;
    let now = state::current_tick();
    state::with_preview(|p| {
        for s in p.interior.scenes.values_mut() {
            if s.contains_block(world, pos, radius) {
                s.dirty = true;
            }
            if s.contains_block(world, pos, radius.saturating_add(LIGHT_REACH)) {
                s.schedule_light(now);
            }
        }
    });
}

/// Whether a non-sealed scene samples the outside block `pos` (the interaction probe of plan 18
/// 3.4 rule 3 reads the block only then).
pub fn samples_block(world: &str, pos: [i32; 3]) -> bool {
    let radius = state::config().preview.interior.outside_radius;
    state::with_preview(|p| p.interior.scenes.values().any(|s| s.contains_block(world, pos, radius)))
        .unwrap_or(false)
}

/// Whether the outside block `pos` now reads `state_id` while a scene that samples it last saw
/// another state there (or has not finished a read yet). The interaction probe then calls
/// [`transport_block`]; an unchanged block costs nothing more.
pub fn probe_changed(world: &str, pos: [i32; 3], state_id: u16) -> bool {
    let radius = state::config().preview.interior.outside_radius;
    state::with_preview(|p| {
        let InteriorPreview { scenes, offsets, .. } = &mut p.interior;
        scenes.values().any(|s| {
            if !s.contains_block(world, pos, radius) {
                return false;
            }
            let Some(prev) = s.prev_states.as_ref() else {
                return true;
            };
            let a = &s.assembly;
            let index = offsets.index(radius, a.width(), a.height(), a.depth());
            let d = [
                pos[0].saturating_sub(s.origin[0]),
                pos[1].saturating_sub(s.origin[1]),
                pos[2].saturating_sub(s.origin[2]),
            ];
            // The read entries are the offsets in list order (then the floor cells), so the
            // offset index is the index into the stored states.
            index.get(d).and_then(|i| prev.get(i)).is_none_or(|&old| old != state_id)
        })
    })
    .unwrap_or(false)
}

/// Whether a scene that draws the outside block `pos` holds another content record for it than
/// `now` (the interaction probe of plan 18 §3.6.4: a sign dyed, an item put on a campfire).
pub fn probe_content_changed(world: &str, pos: [i32; 3], now: Option<&Content>) -> bool {
    let radius = state::config().preview.interior.outside_radius;
    state::with_preview(|p| {
        let InteriorPreview { scenes, offsets, .. } = &mut p.interior;
        scenes.values().any(|s| {
            if !s.contains_block(world, pos, radius) {
                return false;
            }
            let a = &s.assembly;
            let d = [
                pos[0].saturating_sub(s.origin[0]),
                pos[1].saturating_sub(s.origin[1]),
                pos[2].saturating_sub(s.origin[2]),
            ];
            let Some(index) = offsets.index(radius, a.width(), a.height(), a.depth()).get(d).and_then(|i| u32::try_from(i).ok())
            else {
                return false;
            };
            // Only blocks the scene draws are compared (a content of a culled block is not read).
            s.contents.targets().iter().any(|t| t.index == index) && s.contents.get(index).map(|c| c.as_ref()) != now
        })
    })
    .unwrap_or(false)
}

// ---------------------------------------------------------------------------------------------
// Tick phases
// ---------------------------------------------------------------------------------------------

/// Resolves the block states of the surfaces once (host lookups through the safe resolver).
pub fn surface_states() -> Option<SurfaceStates> {
    if let Some(s) = state::with_preview(|p| p.interior.surface_states).flatten() {
        return Some(s);
    }
    let resolved = (|| {
        let states = SurfaceStates {
            glass: palette::glass_state_id()?,
            pane_x: palette::string_to_state("minecraft:glass_pane[east=true,west=true]")?,
            pane_z: palette::string_to_state("minecraft:glass_pane[north=true,south=true]")?,
            portal_x: palette::string_to_state("minecraft:nether_portal[axis=x]"),
            portal_z: palette::string_to_state("minecraft:nether_portal[axis=z]"),
            black: palette::string_to_state("minecraft:black_concrete")?,
        };
        Some(states)
    })();
    match resolved {
        Some(s) => {
            state::with_preview(|p| p.interior.surface_states = Some(s));
            Some(s)
        }
        None => {
            warn!("interior preview: could not resolve the glass / pane / portal / black concrete block states");
            None
        }
    }
}

/// Tick phase 1: finds the interior viewers (every [`VIEWER_PASS_TICKS`]), creates, rebuilds and
/// drops scenes, enters and leaves viewers.
pub fn tick_viewers(server: &Server, _budget: &mut Budget) {
    let now = state::current_tick();
    let has_sessions = state::with_sessions(|s| !s.is_empty()).unwrap_or(false);
    let has_scenes = state::with_preview(|p| !p.interior.scenes.is_empty()).unwrap_or(false);
    if !has_sessions && !has_scenes {
        return; // zero host calls, zero allocations
    }
    // A jar somebody just entered gets its scene (and its first sampling) on this very tick: the
    // outside chunks are unloaded soon after the player left them.
    let entering = has_sessions && {
        let jars = session_jars();
        state::with_preview(|p| jars.iter().any(|j| !p.interior.scenes.contains_key(j))).unwrap_or(false)
    };
    let due = state::with_preview(|p| {
        let due = entering || now.saturating_sub(p.interior.last_viewer_tick) >= VIEWER_PASS_TICKS;
        if due {
            p.interior.last_viewer_tick = now;
        }
        due
    })
    .unwrap_or(false);
    if !due {
        return;
    }
    if !has_sessions {
        // Nobody inside any jar: viewers of the kept scenes are gone; only expire the scenes.
        state::with_preview(|p| {
            let ids: Vec<JarId> = p.interior.scenes.keys().copied().collect();
            for id in ids {
                let viewers: Vec<PlayerId> = p
                    .interior
                    .scenes
                    .get(&id)
                    .map(|s| s.viewers.iter().copied().collect())
                    .unwrap_or_default();
                for v in viewers {
                    // The occupant left: its client forgot (or will forget) the entities.
                    p.layer.forget(v);
                    detach_viewer(p, v);
                }
            }
            // Nobody is entering any jar: a kept scene samples nothing live any more (the outside
            // cache's capture phase keeps its copy of the area current instead).
            for s in p.interior.scenes.values_mut() {
                s.expecting = false;
            }
            expire_scenes(p, now);
        });
        return;
    }
    let players = tick::cached_players(server);
    viewer_pass(server, &players, now);
}

/// Jars somebody is entering or inside (every online session, pending ones included).
fn session_jars() -> Vec<JarId> {
    state::with_sessions(|s| {
        let mut v: Vec<JarId> = s.iter().filter(|(p, _)| !s.is_offline(*p)).map(|(_, se)| se.jar).collect();
        v.sort_unstable();
        v.dedup();
        v
    })
    .unwrap_or_default()
}

fn expire_scenes(p: &mut PreviewState, now: u64) {
    let stale: Vec<JarId> = p
        .interior
        .scenes
        .iter()
        .filter(|(_, s)| s.viewers.is_empty() && now.saturating_sub(s.last_viewed) >= SCENE_KEEP_TICKS)
        .map(|(id, _)| *id)
        .collect();
    for id in stale {
        drop_scene(p, id);
    }
}

/// One pass over `players` (the shared per-tick cache).
#[allow(clippy::too_many_lines)]
pub fn viewer_pass(server: &Server, players: &[PlayerSnapshot], now: u64) {
    let cfg = state::config();
    let interior_name = world::world_name();
    let by_id: HashMap<PlayerId, &PlayerSnapshot> = players.iter().map(|s| (s.id, s)).collect();

    // 1. Confirmed occupants that stand in the interior world.
    let occupants: Vec<(PlayerId, JarId, [f64; 3])> = state::with_sessions(|s| {
        s.iter()
            .filter(|(_, se)| se.pending_until.is_none())
            .filter_map(|(pid, se)| {
                let snap = by_id.get(&pid)?;
                (snap.world_name == interior_name).then_some((pid, se.jar, snap.pos))
            })
            .collect()
    })
    .unwrap_or_default();

    // 2. Who may be shown now (Java known, not in a transition, seen as a candidate before).
    let mut to_check: Vec<PlayerId> = Vec::new();
    let eligible: Vec<(PlayerId, JarId, [f64; 3])> = state::with_preview(|p| {
        p.interior_candidates.retain(|pid, _| occupants.iter().any(|o| o.0 == *pid));
        let mut out = Vec::new();
        for &(pid, jid, pos) in &occupants {
            let already = p.interior.scenes.get(&jid).is_some_and(|s| s.viewers.contains(&pid));
            if already {
                out.push((pid, jid, pos));
                continue;
            }
            if p.quiet_until.get(&pid).is_some_and(|until| *until > now) {
                continue;
            }
            let first = *p.interior_candidates.entry(pid).or_insert(now);
            if first == now {
                continue;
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

    // 3. Java check for new candidates (host calls); they are shown on the next pass.
    if !to_check.is_empty() {
        let mut found: Vec<(PlayerId, bool)> = Vec::new();
        for pid in to_check {
            if let Some(player) = server.get_player_by_uuid(state::uuid_from_player_id(pid)) {
                found.push((pid, player.as_java().is_some()));
            }
        }
        note_host_calls(found.len() as u64 * 2);
        state::with_preview(|p| {
            for (pid, java) in found {
                p.java.insert(pid, java);
            }
        });
    }

    // 4. Scenes that must be (re)built for everybody entering or inside a jar.
    let wanted: Vec<JarId> = session_jars();
    let mut built: Vec<(JarRecord, [i32; 3], LightPolicy)> = Vec::new();
    let layout = world::active_layout();
    if !wanted.is_empty() {
        let mut records: Vec<JarRecord> = Vec::new();
        for jid in &wanted {
            let Some(rec) = state::with_repo(|r| r.by_id(*jid).cloned()).flatten() else {
                continue;
            };
            // A placed jar's scene needs the interior preview to be enabled; a sealed one does not.
            if !crate::topology::scene_sealed(&rec) && !cfg.preview.interior.enabled {
                continue;
            }
            records.push(rec);
        }
        let need: Vec<JarRecord> = state::with_preview(|p| {
            records
                .into_iter()
                .filter(|rec| p.interior.scenes.get(&rec.id()).is_none_or(|s| !s.matches(rec)))
                .collect()
        })
        .unwrap_or_default();
        for rec in need {
            let geo = CellGeo::from_record_with_layout(&rec, layout.stride, layout.gap, layout.base_y);
            let light = scene_light(crate::preview::exterior::world_has_sky(server, rec.world()));
            built.push((rec, geo.min, light));
        }
    }
    let states = if built.is_empty() { None } else { surface_states() };

    // 5. Apply under one lock.
    let enter_world = interior_name.clone();
    state::with_preview(|p| {
        if let Some(states) = &states {
            for (rec, cell_min, light) in &built {
                drop_scene(p, rec.id());
                create_scene(p, rec, *cell_min, states, now, *light);
            }
        }
        // Leaving viewers.
        let jars: Vec<JarId> = p.interior.scenes.keys().copied().collect();
        for jid in &jars {
            let viewers: Vec<PlayerId> = p
                .interior
                .scenes
                .get(jid)
                .map(|s| s.viewers.iter().copied().collect())
                .unwrap_or_default();
            for v in viewers {
                if occupants.iter().any(|o| o.0 == v && o.1 == *jid) {
                    continue;
                }
                let same_world = match (by_id.get(&v), p.layer.viewer_world(v)) {
                    (None, _) => false,
                    (Some(s), Some(w)) => s.world_name == w,
                    (Some(_), None) => true,
                };
                if let Some(scene) = p.interior.scenes.get_mut(jid) {
                    scene.viewers.remove(&v);
                    scene.last_viewed = now;
                }
                if same_world {
                    p.layer.hide_scene(v, SceneId::Interior(*jid));
                } else {
                    p.layer.forget(v);
                    detach_viewer(p, v);
                }
            }
        }
        // Entering viewers.
        for &(pid, jid, pos) in &eligible {
            if p.interior.scenes.contains_key(&jid) {
                enter_viewer(p, jid, pid, pos, &enter_world, now);
            }
        }
        // Keep the scenes of present viewers fresh, expire the long abandoned ones.
        for (jid, s) in &mut p.interior.scenes {
            s.expecting = wanted.contains(jid);
            if !s.viewers.is_empty() || s.expecting {
                s.last_viewed = now;
            }
        }
        expire_scenes(p, now);
    });
}


/// The parameters of a sampling job over the outside world around `origin` (offsets memoized in
/// the state).
pub(super) fn make_params(
    cfg: &wiaj_core::config::Config,
    world_name: &str,
    origin: [i32; 3],
    scale: i32,
    assembly: &JarAssembly,
    min_y: i32,
) -> JobParams {
    let radius = cfg.preview.interior.outside_radius;
    // Host calls (the stand-in blocks, cached after the first time) before the preview lock.
    let fluids = crate::interior::palette::fluid_style(&cfg.preview.fluids);
    let (offsets, index, key) = state::with_preview(|p| {
        let (w, h, d) = (assembly.width(), assembly.height(), assembly.depth());
        let offsets = p.interior.offsets.get(radius, w, h, d);
        let index = Some(p.interior.offsets.index(radius, w, h, d));
        (offsets, index, occlusion_key(world_name, origin, radius, scale, assembly))
    })
    .unwrap_or_else(|| (Arc::from(Vec::new()), None, 0));
    let occ = &cfg.preview.interior.occlusion;
    JobParams {
        assembly: assembly.clone(),
        scale,
        radius,
        origin,
        min_y,
        max_y: min_y.saturating_add(WORLD_HEIGHT),
        max_blocks: usize::try_from(cfg.preview.interior.max_blocks.max(0)).unwrap_or(0),
        occlusion: occ.enabled.then_some((occ.eye_spacing, occ.max_eye_points)),
        offsets,
        key,
        light: cfg.preview.lighting.mode == LightingMode::Real,
        keep_pairs: cfg.preview.blocks.keep_pairs,
        index,
        fluids,
    }
}

/// A fresh sampling job over the outside world around `origin`.
fn make_job(
    cfg: &wiaj_core::config::Config,
    world_name: &str,
    origin: [i32; 3],
    scale: i32,
    assembly: &JarAssembly,
    min_y: i32,
    prev: Option<Arc<Vec<u16>>>,
) -> InteriorJob {
    InteriorJob::new(make_params(cfg, world_name, origin, scale, assembly, min_y), prev)
}

/// Longest the synchronous first read of a scene may take (a designed exception to the tick
/// budget, like the final snapshot pass: the outside chunks are unloaded right after the player
/// walked into the jar, so they have to be read before).
const ENTRY_READ_LIMIT: std::time::Duration = std::time::Duration::from_millis(3);

/// `hooks::preview::entering`: somebody is about to enter the placed jar `rec`. Makes sure the
/// scene exists and reads the outside blocks **now**, while the chunks the player is leaving are
/// still loaded; the pure stages (grid, occlusion, selection) run later under the tick budget.
pub fn prepare_entry(server: &Server, rec: &JarRecord) {
    let cfg = state::config();
    if crate::topology::scene_sealed(rec) || !cfg.preview.interior.enabled || cfg.preview.interior.max_blocks <= 0 {
        return;
    }
    let now = state::current_tick();
    let layout = world::active_layout();
    let geo = CellGeo::from_record_with_layout(rec, layout.stride, layout.gap, layout.base_y);
    let Some(states) = surface_states() else {
        return;
    };
    let id = rec.id();
    let rebuild = state::with_preview(|p| p.interior.scenes.get(&id).is_none_or(|s| !s.matches(rec))).unwrap_or(false);
    if rebuild {
        let light = scene_light(crate::preview::exterior::world_has_sky(server, rec.world()));
        state::with_preview(|p| {
            if p.interior.scenes.get(&id).is_none_or(|s| !s.matches(rec)) {
                drop_scene(p, id);
                create_scene(p, rec, geo.min, &states, now, light);
            }
        });
    }
    // A scene that is already being sampled keeps its job.
    if state::with_preview(|p| p.interior.scenes.get(&id).is_none_or(|s| s.job.is_some())).unwrap_or(true) {
        return;
    }
    let Some(outside) = crate::worlds::by_key(server, rec.world()) else {
        return;
    };
    let min_y = outside.get_min_y();
    // A due light re-read makes this a full scan (no early exit on equal states).
    let (prev, forced) = state::with_preview(|p| {
        p.interior.scenes.get_mut(&id).map_or((None, false), |s| {
            let forced = s.light_due_at(now);
            if forced {
                s.light_due = 0;
            }
            (if forced { None } else { s.prev_states.clone() }, forced)
        })
    })
    .unwrap_or((None, false));
    let mut job = make_job(&cfg, rec.world(), rec.outside_origin(), rec.scale(), rec.outside_assembly(), min_y, prev);
    let mut calls = 2u64;
    for (cx, cz) in job.chunks() {
        calls += 1;
        if !outside.is_chunk_loaded(cx, cz) {
            note_host_calls(calls);
            return; // keep the last scene
        }
    }
    let started = Instant::now();
    let mut reads = 0u64;
    while job.stage() == Stage::Read && started.elapsed() < ENTRY_READ_LIMIT {
        let made = job.read(READ_UNIT, &mut |pos| {
            outside.get_block_state_id(BlockPos {
                x: pos[0],
                y: pos[1],
                z: pos[2],
            })
        });
        reads = reads.saturating_add(made as u64);
    }
    let layout = outside::layout_of_job(rec.world(), rec.outside_origin(), cfg.preview.interior.outside_radius, rec.scale(), rec.outside_assembly(), &job);
    if job.stage() != Stage::Read {
        // The area was read completely, live: the outside cache keeps this copy (the player is
        // about to leave these chunks).
        outside::note_read(id, layout.clone(), job.states(), None);
    }
    // The light of the same area, also while it is still loaded (plan 17).
    let mut light_calls = 0u64;
    if job.stage() == Stage::Facts {
        let missing = state::with_palette(|pl| job.missing_facts(&pl.facts)).unwrap_or_default();
        if !missing.is_empty() {
            calls = calls.saturating_add(u64::from(palette::ensure_preview_facts(&missing)));
        }
        // Facts -> grid -> light stage (one pure unit).
        let mut cache = state::with_preview(|p| std::mem::take(&mut p.interior.occlusion)).unwrap_or_default();
        state::with_palette(|pl| job.compute(&pl.facts, &mut cache, 1));
        state::with_preview(|p| p.interior.occlusion = cache);
        let light_started = Instant::now();
        while job.stage() == Stage::Light && light_started.elapsed() < ENTRY_LIGHT_LIMIT {
            let made = job.read_light(READ_UNIT / 2, &mut |pos| outside::read_light(&outside, pos));
            light_calls = light_calls.saturating_add(made as u64 * 2);
        }
        if let Some(light) = job.light_bytes() {
            outside::note_read(id, layout, job.states(), Some(light));
        }
    }
    drop(outside);
    let ns = u64::try_from(started.elapsed().as_nanos()).unwrap_or(u64::MAX);
    state::with_scanner(|s| s.read_cost.observe(u32::try_from(reads).unwrap_or(u32::MAX), ns));
    state::with_tick(|t| t.exempt_ns = t.exempt_ns.saturating_add(ns));
    note_host_calls(calls.saturating_add(reads).saturating_add(light_calls));
    let refresh = u64::try_from(cfg.preview.block_refresh_ticks.max(1)).unwrap_or(100);
    state::with_preview(|p| {
        p.interior.reads_total = p.interior.reads_total.saturating_add(reads);
        if let Some(s) = p.interior.scenes.get_mut(&id) {
            s.job_forced = forced;
            s.job = Some(job);
            s.job_started = now;
            s.dirty = false;
            s.last_start = now;
            s.next_refresh = now.saturating_add(refresh);
            s.expecting = true;
        }
    });
    debug!(
        "interior scene of jar {id}: {reads} outside blocks and {} light positions read in {} us at entry (tick {now})",
        light_calls / 2,
        ns / 1000
    );
}

/// What one scene needs the sampling phase to do.
enum Work {
    Resume(Box<InteriorJob>),
    Start,
}

/// Facts the sampling phase needs from a scene while the preview lock is not held.
struct Ctx {
    world: String,
    origin: [i32; 3],
    scale: i32,
    size: [i32; 3],
    /// Outside assembly (sampling frame).
    assembly: JarAssembly,
    turn: OutsideTurn,
    surfaces: Vec<InteriorItem>,
    prev: Option<Arc<Vec<u16>>>,
    viewer_pos: [f64; 3],
    /// The job taken from the scene was fed from the outside cache.
    from_cache: bool,
    /// Lighting of the scene.
    light: LightPolicy,
}

/// The read allowance of one tick (budget share, configured cap, starvation guard).
pub(super) struct Run {
    started: Instant,
    share_ns: u64,
    config_cap: u32,
    reads_used: u32,
    pub(super) scanned_any: bool,
    pub(super) denied: bool,
    starved_ticks: u32,
}

impl Run {
    /// A tick's allowance: `share` of the whole budget, at most `config_cap` reads, and one unit
    /// regardless after `starved_ticks` ticks that could not afford any.
    pub(super) fn new(budget: &Budget, share: f64, config_cap: u32, starved_ticks: u32) -> Self {
        Self {
            started: Instant::now(),
            share_ns: (budget.total().as_nanos() as f64 * share) as u64,
            config_cap,
            reads_used: 0,
            scanned_any: false,
            denied: false,
            starved_ticks,
        }
    }

    /// Records `reads` reads made.
    pub(super) fn used(&mut self, reads: u32) {
        self.reads_used = self.reads_used.saturating_add(reads);
        self.scanned_any = true;
    }

    pub(super) fn may_start_unit(&mut self, budget: &Budget) -> bool {
        let used_ns = u64::try_from(self.started.elapsed().as_nanos()).unwrap_or(u64::MAX);
        let remaining_ns = u64::try_from(budget.remaining().as_nanos()).unwrap_or(u64::MAX);
        let cost = state::with_scanner(|s| s.read_cost).unwrap_or_default();
        let ok = scan_budget::may_start_unit(
            &UnitRequest {
                unit_reads: u32::try_from(READ_UNIT).unwrap_or(512),
                reads_used: self.reads_used,
                config_cap: self.config_cap,
                remaining_ns,
                share_left_ns: self.share_ns.saturating_sub(used_ns),
                scanned_this_tick: self.scanned_any,
                starved_ticks: self.starved_ticks,
            },
            &cost,
        );
        if !ok {
            self.denied = true;
        }
        ok
    }
}

/// Tick phase 2: runs the sampling jobs of scenes that need one under the shared budget and
/// applies finished results as diffs.
#[allow(clippy::too_many_lines)]
pub fn tick_sample(server: &Server, budget: &mut Budget) {
    tick_contents(server, budget);
    let now = state::current_tick();
    let cfg = state::config();
    let block_update = u64::try_from(cfg.preview.block_update_ticks.max(1)).unwrap_or(1);
    let refresh = u64::try_from(cfg.preview.block_refresh_ticks.max(1)).unwrap_or(100);

    let todo: Vec<JarId> = state::with_preview(|p| {
        if p.interior.scenes.is_empty() {
            return Vec::new();
        }
        let mut v: Vec<JarId> = p
            .interior
            .scenes
            .iter()
            .filter(|(_, s)| s.needs_work(now, block_update))
            .map(|(id, _)| *id)
            .collect();
        v.sort_unstable();
        v
    })
    .unwrap_or_default();
    if todo.is_empty() {
        state::with_preview(|p| p.interior.starved_ticks = 0);
        return;
    }
    let interior_world = world::world_name();
    let starved = state::with_preview(|p| p.interior.starved_ticks).unwrap_or(0);
    let mut run = Run::new(
        budget,
        SHARE,
        u32::try_from(cfg.performance.snapshot_reads_per_tick.max(1024)).unwrap_or(16_384),
        starved,
    );
    let mut chunk_cache: HashMap<(String, i32, i32), bool> = HashMap::new();
    let mut pure_floor = MIN_PURE_UNITS;

    for jid in todo {
        let job_t0 = Instant::now();
        // Take the running job out of the scene or start a new one.
        let taken = state::with_preview(|p| {
            let scene = p.interior.scenes.get_mut(&jid)?;
            let ctx = Ctx {
                world: scene.world.clone(),
                origin: scene.origin,
                scale: scene.scale,
                size: scene.size,
                assembly: scene.assembly.clone(),
                turn: scene.turn.clone(),
                surfaces: scene.surfaces.clone(),
                prev: scene.prev_states.clone(),
                viewer_pos: [0.0; 3],
                from_cache: scene.job_from_cache,
                light: scene.light,
            };
            if let Some(job) = scene.job.take() {
                return Some((Work::Resume(Box::new(job)), ctx));
            }
            scene.dirty = false;
            scene.last_start = now;
            scene.next_refresh = now.saturating_add(refresh);
            // A due light re-read is a full scan: no early exit on equal states.
            scene.job_forced = scene.light_due_at(now);
            let mut ctx = ctx;
            if scene.job_forced {
                scene.light_due = 0;
                ctx.prev = None;
            }
            Some((Work::Start, ctx))
        })
        .flatten();
        let Some((work, mut ctx)) = taken else {
            continue;
        };
        ctx.viewer_pos = viewer_anchor(jid);

        // The outside world must be there, and every chunk of the box loaded (R3).
        let outside = crate::worlds::by_key(server, &ctx.world);
        note_host_calls(1);
        let Some(outside) = outside else {
            state::with_preview(|p| {
                if let Some(s) = p.interior.scenes.get_mut(&jid) {
                    s.job = None;
                }
            });
            continue;
        };

        let mut from_cache = matches!(work, Work::Resume(_)) && ctx.from_cache;
        let mut job = match work {
            Work::Resume(job) => *job,
            Work::Start => {
                let min_y = outside.get_min_y();
                note_host_calls(1);
                make_job(&cfg, &ctx.world, ctx.origin, ctx.scale, &ctx.assembly, min_y, ctx.prev.clone())
            }
        };
        if job.stage() == Stage::Read {
            // R3: never read an unloaded chunk (it returns air and would erase the scene).
            let mut all_loaded = true;
            let mut missing: Vec<(i32, i32)> = Vec::new();
            for (cx, cz) in job.chunks() {
                let loaded = *chunk_cache.entry((ctx.world.clone(), cx, cz)).or_insert_with(|| {
                    note_host_calls(1);
                    outside.is_chunk_loaded(cx, cz)
                });
                if !loaded {
                    all_loaded = false;
                    missing.push((cx, cz));
                }
            }
            if !all_loaded {
                // The outside is not loaded: draw it from the plugin's own persisted copy of the
                // area (it cannot read region files), if one exists.
                let layout = outside::layout_of_job(&ctx.world, ctx.origin, cfg.preview.interior.outside_radius, ctx.scale, &ctx.assembly, &job);
                let cached = outside::lookup(jid, &layout, job.offsets());
                let fed = cached.and_then(|(states, light)| {
                    if job.cursor() != 0 {
                        // A half-read job (the chunks went away meanwhile) starts over from the cache.
                        let min_y = outside.get_min_y();
                        note_host_calls(1);
                        job = make_job(&cfg, &ctx.world, ctx.origin, ctx.scale, &ctx.assembly, min_y, ctx.prev.clone());
                    }
                    job.load_states(&states, light.as_deref().map(Vec::as_slice)).then_some(())
                });
                if fed.is_none() {
                    // No copy (never captured, or another layout): keep the last scene, try again
                    // at the next refresh. One debug line per scene, nothing for the player.
                    let first = state::with_preview(|p| {
                        p.interior.scenes.get_mut(&jid).is_some_and(|s| {
                            s.job = None;
                            s.waiting_for_chunks = true;
                            !std::mem::replace(&mut s.cold_noted, true)
                        })
                    })
                    .unwrap_or(false);
                    if first {
                        debug!(
                            "interior preview of jar {jid}: outside chunks {missing:?} of '{}' are not loaded and there is no outside cache; showing the surfaces only (tick {now})",
                            ctx.world
                        );
                    }
                    debug!(
                        "interior preview of jar {jid}: outside chunks {missing:?} of '{}' are not loaded at tick {now}; keeping the last scene",
                        ctx.world
                    );
                    continue;
                }
                from_cache = true;
                debug!(
                    "interior preview of jar {jid}: outside chunks {missing:?} of '{}' are not loaded at tick {now}; drawing from the outside cache",
                    ctx.world
                );
                state::with_preview(|p| {
                    if let Some(s) = p.interior.scenes.get_mut(&jid) {
                        s.waiting_for_chunks = false;
                        s.job_started = now;
                        s.cold_noted = false;
                    }
                });
            } else {
                state::with_preview(|p| {
                    if let Some(s) = p.interior.scenes.get_mut(&jid) {
                        s.waiting_for_chunks = false;
                        if s.job_started == 0 || job.cursor() == 0 {
                            s.job_started = now;
                        }
                    }
                });
            }
        }

        // Reads: units of 512, each checked against the budget and the measured cost.
        let mut reads_this_job = 0u32;
        let reading_live = job.stage() == Stage::Read && !from_cache;
        while job.stage() == Stage::Read {
            if !run.may_start_unit(budget) {
                break;
            }
            let t0 = Instant::now();
            let made = job.read(READ_UNIT, &mut |pos| {
                outside.get_block_state_id(BlockPos {
                    x: pos[0],
                    y: pos[1],
                    z: pos[2],
                })
            });
            let made_u32 = u32::try_from(made).unwrap_or(u32::MAX);
            let ns = u64::try_from(t0.elapsed().as_nanos()).unwrap_or(u64::MAX);
            state::with_scanner(|s| s.read_cost.observe(made_u32, ns));
            run.used(made_u32);
            reads_this_job = reads_this_job.saturating_add(made_u32);
            note_host_calls(u64::from(made_u32));
            state::with_preview(|p| p.interior.reads_total = p.interior.reads_total.saturating_add(u64::from(made_u32)));
        }
        drop(outside);
        if reading_live && job.stage() != Stage::Read {
            // Every state was read live: the outside cache keeps the newest copy.
            let layout = outside::layout_of_job(&ctx.world, ctx.origin, cfg.preview.interior.outside_radius, ctx.scale, &ctx.assembly, &job);
            outside::note_read(jid, layout, job.states(), None);
        }

        // Pure stages in slices.
        if job.stage() == Stage::Facts {
            let missing = state::with_palette(|pl| job.missing_facts(&pl.facts)).unwrap_or_default();
            if !missing.is_empty() {
                let calls = palette::ensure_preview_facts(&missing);
                note_host_calls(u64::from(calls));
            }
        }
        let mut finished = run_pure(&mut job, &mut pure_floor, budget);

        // The light stage (plan 17): host reads of the light plan while the area is loaded.
        if job.stage() == Stage::Light {
            let world = if from_cache { None } else { crate::worlds::by_key(server, &ctx.world) };
            note_host_calls(1);
            let loaded = world.as_ref().is_some_and(|w| {
                job.chunks().into_iter().all(|(cx, cz)| {
                    *chunk_cache.entry((ctx.world.clone(), cx, cz)).or_insert_with(|| {
                        note_host_calls(1);
                        w.is_chunk_loaded(cx, cz)
                    })
                })
            });
            match world {
                Some(w) if loaded => {
                    while job.stage() == Stage::Light {
                        if !run.may_start_unit(budget) {
                            break;
                        }
                        let t0 = Instant::now();
                        let made = job.read_light(READ_UNIT / 2, &mut |pos| outside::read_light(&w, pos));
                        let calls = u32::try_from(made.saturating_mul(2)).unwrap_or(u32::MAX);
                        let ns = u64::try_from(t0.elapsed().as_nanos()).unwrap_or(u64::MAX);
                        state::with_scanner(|s| s.read_cost.observe(calls, ns));
                        run.used(calls);
                        note_host_calls(u64::from(calls));
                    }
                    if let Some(light) = job.light_bytes() {
                        // The light is complete: the outside cache keeps it with the states.
                        let layout = outside::layout_of_job(&ctx.world, ctx.origin, cfg.preview.interior.outside_radius, ctx.scale, &ctx.assembly, &job);
                        outside::note_read(jid, layout, job.states(), Some(light));
                    }
                }
                _ => {
                    // Drawn from the cache, or the area went away: no (more) light reads.
                    job.skip_light();
                }
            }
            finished = run_pure(&mut job, &mut pure_floor, budget);
        }

        if finished {
            let started = state::with_preview(|p| p.interior.scenes.get(&jid).map_or(now, |s| s.job_started)).unwrap_or(now);
            let out = job.finish();
            let report = ScanReport {
                ticks: now.saturating_sub(started).saturating_add(1),
                reads: out.reads,
                blocks: out.blocks.len(),
                cache_hit: out.cache_hit,
                unchanged: out.unchanged,
            };
            // Plan 18 §3.6.1: the drawn blocks that can hold a content, nearest first.
            let radius = cfg.preview.interior.outside_radius;
            let targets = (!out.unchanged).then(|| content_targets(&ctx.assembly, radius, &out.blocks));
            let cached_contents = if from_cache {
                outside::contents_for(jid, occlusion_key(&ctx.world, ctx.origin, radius, ctx.scale, &ctx.assembly))
            } else {
                None
            };
            let items = if out.unchanged {
                None
            } else {
                let fl = &cfg.preview.fluids;
                let sampled = SampledScene {
                    blocks: out.blocks,
                    floor: out.floor,
                    light: out.outside_light,
                    quads: out.quads,
                    fluid_colors: [fl.water_color, fl.lava_color],
                };
                state::with_palette(|pl| Some(sampled.items(ctx.scale, ctx.size, &ctx.surfaces, &pl.facts, &ctx.light, &ctx.turn)))
                    .flatten()
            };
            let truncated = out.truncated;
            let states = out.states;
            if !report.unchanged
                && let Some(prev) = ctx.prev.as_ref()
            {
                // Diagnostics: what changed since the previous scan (debug level).
                let a = &ctx.assembly;
                let offsets = state::with_preview(|p| {
                    p.interior.offsets.get(cfg.preview.interior.outside_radius, a.width(), a.height(), a.depth())
                })
                .unwrap_or_else(|| Arc::from(Vec::new()));
                let changed: Vec<String> = prev
                    .iter()
                    .zip(states.iter())
                    .enumerate()
                    .filter(|(_, (x, y))| x != y)
                    .take(4)
                    .map(|(i, (x, y))| {
                        let at = offsets.get(i).map_or_else(|| format!("floor#{i}"), |d| format!("{d:?}"));
                        format!("{at}: {x} -> {y}")
                    })
                    .collect();
                debug!("interior preview of jar {jid}: changed since the last scan: {}", changed.join("; "));
            }
            let warn_now = state::with_preview(|p| {
                p.interior.last_scan = report;
                p.interior.scans = p.interior.scans.saturating_add(1);
                let warn_now = truncated && p.interior.scenes.get(&jid).is_some_and(|s| !s.cap_warned);
                if let Some(s) = p.interior.scenes.get_mut(&jid) {
                    // A change of the area found by a normal scan: read the light again once the
                    // host's light engine settled (a forced re-read does not schedule another).
                    if !report.unchanged && s.prev_states.is_some() && !s.job_forced {
                        s.schedule_light(now);
                    }
                    s.job_forced = false;
                    s.prev_states = Some(states);
                    match targets {
                        Some(t) => s.contents.set_targets(t),
                        None => s.contents.restart(),
                    }
                    if let Some(recs) = cached_contents.as_deref() {
                        s.contents.load_cache(recs);
                    }
                    s.job = None;
                    s.job_from_cache = false;
                    if warn_now {
                        s.cap_warned = true;
                    }
                }
                if let Some(items) = items {
                    let shown = p.interior.scenes.get_mut(&jid).map(|s| {
                        let shown = without_replaced(&items, &s.replaced);
                        s.unfiltered = items;
                        shown
                    });
                    if let Some(shown) = shown {
                        apply_items(p, jid, shown, &interior_world, ctx.viewer_pos);
                    }
                }
                warn_now
            })
            .unwrap_or(false);
            refresh_contents(jid, &interior_world);
            debug!(
                "interior preview of jar {jid}: {} reads, {} blocks, {} ticks, cache hit {}, unchanged {}",
                report.reads, report.blocks, report.ticks, report.cache_hit, report.unchanged
            );
            if from_cache {
                outside::note_scene_from_cache(report.unchanged);
                if report.unchanged {
                    debug!("interior scene for jar {jid} already matches the outside cache");
                } else {
                    debug!(
                        "interior scene for jar {jid} built from outside cache ({} blocks, {} us of this tick, {} tick(s))",
                        report.blocks,
                        job_t0.elapsed().as_micros(),
                        report.ticks
                    );
                }
            }
            if warn_now {
                warn!(
                    "Jar {jid} has more visible blocks than preview.interior.max-blocks ({}); the outside view is truncated.",
                    cfg.preview.interior.max_blocks
                );
            }
        } else {
            state::with_preview(|p| {
                if let Some(s) = p.interior.scenes.get_mut(&jid) {
                    s.job = Some(job);
                    s.job_from_cache = from_cache;
                }
            });
        }
        if run.denied && pure_floor == 0 && !budget.check_time() {
            break;
        }
    }
    let denied = run.denied && !run.scanned_any;
    state::with_preview(|p| {
        p.interior.starved_ticks = if denied { p.interior.starved_ticks.saturating_add(1) } else { 0 };
    });
}

/// The content targets among the drawn blocks `blocks` (plan 18 §3.6.1).
fn content_targets(assembly: &JarAssembly, radius: i32, blocks: &[OutsideSample]) -> Vec<ContentTarget> {
    let Some(index) =
        state::with_preview(|p| p.interior.offsets.index(radius, assembly.width(), assembly.height(), assembly.depth()))
    else {
        return Vec::new();
    };
    state::with_palette(|pl| {
        content::targets(
            blocks.iter().map(|b| (b.d, b.state)),
            |d| index.get(d),
            |state| pl.facts.forms.content(state).map(|c| c.kind),
        )
    })
    .unwrap_or_default()
}

/// The content read cycle (plan 18 §3.6.1): at most [`MAX_CONTENT_READS_PER_TICK`] block entity
/// reads per tick across the scenes that are watched, nearest block first, chunk-loaded check
/// first (R3: a block in an unloaded chunk keeps its record, from the outside cache when the
/// scene was drawn from it). A finished cycle hands its records to the outside cache.
pub fn tick_contents(server: &Server, budget: &mut Budget) {
    let radius = state::config().preview.interior.outside_radius;
    let batches: Vec<(JarId, String, [i32; 3], Vec<ContentTarget>)> = state::with_preview(|p| {
        let mut ids: Vec<JarId> = p
            .interior
            .scenes
            .iter()
            .filter(|(_, s)| !s.sealed && (!s.viewers.is_empty() || s.expecting) && s.contents.pending())
            .map(|(id, _)| *id)
            .collect();
        ids.sort_unstable();
        let mut left = MAX_CONTENT_READS_PER_TICK;
        let mut out = Vec::new();
        for id in ids {
            if left == 0 {
                break;
            }
            let Some(s) = p.interior.scenes.get_mut(&id) else { continue };
            let batch = s.contents.next_batch(left);
            left = left.saturating_sub(batch.len());
            out.push((id, s.world.clone(), s.origin, batch));
        }
        out
    })
    .unwrap_or_default();
    for (jid, world_key, origin, batch) in batches {
        let world = if budget.time_left() { crate::worlds::by_key(server, &world_key) } else { None };
        let Some(world) = world else {
            // Not read this cycle (no time left, or the world is gone): the records stay, the
            // cycle does not count as complete; the next one comes with the next sampling result.
            state::with_preview(|p| {
                if let Some(s) = p.interior.scenes.get_mut(&jid) {
                    s.contents.skip();
                }
            });
            continue;
        };
        note_host_calls(1);
        let mut loaded: HashMap<(i32, i32), bool> = HashMap::new();
        let mut read: Vec<(u32, Option<Content>)> = Vec::with_capacity(batch.len());
        let mut skipped = false;
        for t in batch {
            let [x, y, z] = [
                origin[0].saturating_add(t.d[0]),
                origin[1].saturating_add(t.d[1]),
                origin[2].saturating_add(t.d[2]),
            ];
            let chunk_loaded = *loaded.entry((x >> 4, z >> 4)).or_insert_with(|| {
                note_host_calls(1);
                world.is_chunk_loaded(x >> 4, z >> 4)
            });
            if !chunk_loaded {
                skipped = true;
                continue;
            }
            note_host_calls(1);
            let nbt = world.get_block_entity_nbt(BlockPos { x, y, z });
            read.push((t.index, nbt.and_then(|n| content::parse(t.kind, &n))));
        }
        let (done, changed) = state::with_preview(|p| {
            p.interior.content_reads = p.interior.content_reads.saturating_add(read.len() as u64);
            let Some(s) = p.interior.scenes.get_mut(&jid) else { return (None, false) };
            for (index, c) in read {
                s.contents.store(index, c);
            }
            if skipped {
                s.contents.skip();
            }
            let changed = s.contents.take_changed();
            let done = s.contents.complete().then(|| {
                (occlusion_key(&s.world, s.origin, radius, s.scale, &s.assembly), s.contents.to_cache())
            });
            (done, changed)
        })
        .unwrap_or((None, false));
        if changed {
            refresh_contents(jid, &world::world_name());
        }
        if let Some((key, records)) = done {
            outside::note_contents(jid, key, Arc::new(records));
        }
    }
}

/// Position of the first viewer of `jar` (sort anchor for new displays); the cell centre when
/// unknown.
fn viewer_anchor(jar: JarId) -> [f64; 3] {
    state::with_preview(|p| p.interior.scenes.get(&jar).map(center_of)).flatten().unwrap_or([0.0; 3])
}

/// Runs the pure stages of `job` in slices while the tick has time (at least `pure_floor` units
/// regardless); stops at the light stage. Returns whether the job is done.
fn run_pure(job: &mut InteriorJob, pure_floor: &mut usize, budget: &mut Budget) -> bool {
    if matches!(job.stage(), Stage::Read | Stage::Light | Stage::Done) {
        return job.stage() == Stage::Done;
    }
    // The occlusion cache moves out of the preview state for the duration of the slice (locks
    // are never nested).
    let mut cache = state::with_preview(|p| std::mem::take(&mut p.interior.occlusion)).unwrap_or_default();
    let mut finished = false;
    while !finished && job.stage() != Stage::Light {
        if *pure_floor == 0 && !budget.check_time() {
            break;
        }
        *pure_floor = pure_floor.saturating_sub(1);
        finished = state::with_palette(|pl| job.compute(&pl.facts, &mut cache, 1)).unwrap_or(true);
        let _ = PURE_UNIT;
    }
    state::with_preview(|p| p.interior.occlusion = cache);
    finished
}

/// Brings `jar`'s content displays in line with its read records (plan 18 §3.6.2): every target
/// with a record, at its block display's place and light. Three short lock scopes (scene, palette,
/// scene); no host call.
fn refresh_contents(jar: JarId, interior_world: &str) {
    struct Found {
        d: [i32; 3],
        state: u16,
        content: Arc<Content>,
        light: Option<Light>,
    }
    let cfg = state::config();
    let switches = cfg.preview.content.switches();
    let Some((found, center, scale, size, turn)) = state::with_preview(|p| {
        let s = p.interior.scenes.get(&jar)?;
        // The drawn block of each target: its state and light (a target that is not drawn any
        // more has no display). Before the replaced blocks were taken out.
        let drawn: HashMap<[i32; 3], (u16, Option<Light>)> = s
            .unfiltered
            .iter()
            .filter_map(|item| match item.key {
                InteriorKey::Block(d) => Some((d, (item.state, item.light))),
                _ => None,
            })
            .collect();
        let found: Vec<Found> = s
            .contents
            .targets()
            .iter()
            .filter_map(|t| {
                let content = s.contents.get(t.index)?.clone();
                let (state, light) = *drawn.get(&t.d)?;
                Some(Found { d: t.d, state, content, light })
            })
            .collect();
        debug!(
            "interior preview of jar {jar}: {} content target(s), {} record(s), {} with a drawn block",
            s.contents.targets().len(),
            s.contents.len(),
            found.len()
        );
        Some((found, center_of(s), s.scale, s.size, s.turn.clone()))
    })
    .flatten() else {
        return;
    };
    let forms: Vec<Option<ContentForm>> =
        state::with_palette(|pl| found.iter().map(|f| pl.facts.forms.content(f.state).cloned()).collect())
            .unwrap_or_default();
    let unit = f64::from(scale);
    // Nearest to the jar first, the order the blocks are selected in (plan 18 §3.6.3).
    let blocks: Vec<BlockContents<[i32; 3]>> = found
        .iter()
        .zip(forms)
        .filter_map(|(f, form)| {
            let form = form?;
            content_entities::note_unknown_items(&form, &f.content);
            let [x, y, z] = f.d.map(f64::from);
            Some(BlockContents {
                key: f.d,
                dist2: x * x + y * y + z * z,
                kind: form.kind,
                displays: content_displays(&form, &f.content, f.light, &switches),
            })
        })
        .collect();
    let mut list: Vec<(ContentKey, EntityData)> = Vec::new();
    let mut replaced: HashSet<[i32; 3]> = HashSet::new();
    for b in cap_contents(blocks, switches.max_entities) {
        let d = b.key;
        let (corner, _) = interior_block_transform(d, scale, size);
        for disp in b.displays {
            if disp.replaces_block {
                replaced.insert(d);
            }
            let map = |p: [f64; 3]| {
                if turn.is_identity() {
                    let at = |i: usize| (f64::from(corner.get(i).copied().unwrap_or(0.0)) + p.get(i).copied().unwrap_or(0.0) * unit) as f32;
                    [at(0), at(1), at(2)]
                } else {
                    // Plan 19: the point of the outside block `d` (outside frame), drawn turned.
                    let at = |i: usize| f64::from(d.get(i).copied().unwrap_or(0)) + p.get(i).copied().unwrap_or(0.0);
                    turn.point([at(0), at(1), at(2)], scale)
                }
            };
            list.push(((d, disp.part), content_entities::entity(center, &disp, &map, unit, turn.rotation.inverse())));
        }
    }
    state::with_preview(|p| {
        let reshown = {
            let PreviewState { layer, interior, .. } = &mut *p;
            let Some(s) = interior.scenes.get_mut(&jar) else { return };
            if !(list.is_empty() && s.content_displays.is_empty()) {
                let viewers: Vec<PlayerId> = s.viewers.iter().copied().collect();
                s.content_displays.apply(layer, SceneId::Interior(jar), interior_world, list, &viewers, &viewers);
            }
            // A block newly drawn as its item leaves, one no longer drawn so comes back.
            (s.replaced != replaced).then(|| {
                s.replaced = replaced;
                without_replaced(&s.unfiltered, &s.replaced)
            })
        };
        if let Some(items) = reshown {
            let anchor = p.interior.scenes.get(&jar).map(center_of).unwrap_or([0.0; 3]);
            apply_items(p, jar, items, interior_world, anchor);
        }
    });
}

/// `items` without the outside blocks in `replaced`.
fn without_replaced(items: &[InteriorItem], replaced: &HashSet<[i32; 3]>) -> Vec<InteriorItem> {
    items
        .iter()
        .filter(|i| !matches!(i.key, InteriorKey::Block(d) if replaced.contains(&d)))
        .copied()
        .collect()
}
