//! Safe arrival (plan 17): the glue over `wiaj_core::arrival`.
//!
//! * Inside a jar the blocks come from the jar's snapshot (the interior chunks are usually not
//!   loaded when somebody enters, and the snapshot is what they will be built from); where a chunk
//!   is loaded **and** materialized, the blocks the chosen body touches are read live once and a
//!   difference (a block placed since the last scan) is fed back into the search. Block shapes
//!   come from the server per state id (`get-block-state-by-id`, cached for the run of the plugin).
//! * Outside, the blocks are read live (`get-block-state`, which carries the collision shapes),
//!   at most [`OUTSIDE_BUDGET`] per search; an unloaded chunk is never an arrival.
//!
//! No lock is held across a host call: the snapshot is read in its closure with a copy of the
//! shape cache; missing shapes are fetched after the closure and the search runs again.

use std::collections::{BTreeSet, HashMap};
use std::sync::{Arc, Mutex, OnceLock};

use pumpkin_plugin_api::world::{BlockPos, BlockState, BoundingBox};
use pumpkin_plugin_api::{Server, World, world as api_world};
use tracing::{debug, warn};
use wiaj_core::arrival::{
    BlockShape, Blocks, Body, Bounds, Found, INTERIOR_BUDGET, LocalBox, Lookup, OUTSIDE_BUDGET, find, outside_bounds,
};
use wiaj_core::interior_geo::CellGeo;
use wiaj_core::record::JarRecord;
use wiaj_core::snapshot::Snapshot;

use super::{content, materialize, world};

/// Rounds of "fetch the missing shapes / correct from the live blocks, search again".
const ROUNDS: usize = 4;

/// Where a body goes.
#[derive(Copy, Clone, Debug, PartialEq)]
pub enum Place {
    /// The intended point is fine (or could not be checked: no snapshot, world not loaded).
    Keep,
    /// The nearest suitable point.
    Move([f64; 3]),
    /// Nothing suitable within the bounds (or the budget).
    Nowhere { exhausted: bool },
}

impl Place {
    fn from_found(f: Found) -> Self {
        match f {
            Found::Intended => Self::Keep,
            Found::At(p) => Self::Move(p),
            Found::Nothing { exhausted } => Self::Nowhere { exhausted },
        }
    }

    /// The point to use when the caller cannot refuse: the found one, else the intended one.
    #[must_use]
    pub const fn or_intended(self, intended: [f64; 3]) -> [f64; 3] {
        match self {
            Self::Move(p) => p,
            Self::Keep | Self::Nowhere { .. } => intended,
        }
    }
}

fn shapes() -> &'static Mutex<HashMap<u16, Arc<BlockShape>>> {
    static SHAPES: OnceLock<Mutex<HashMap<u16, Arc<BlockShape>>>> = OnceLock::new();
    SHAPES.get_or_init(|| Mutex::new(HashMap::new()))
}

fn shapes_copy() -> HashMap<u16, Arc<BlockShape>> {
    shapes().lock().map(|m| m.clone()).unwrap_or_default()
}

fn local_boxes(list: &[BoundingBox]) -> Vec<LocalBox> {
    list.iter()
        .map(|bb| LocalBox::new([bb.min.0, bb.min.1, bb.min.2], [bb.max.0, bb.max.1, bb.max.2]))
        .collect()
}

fn shape_of(state: &BlockState) -> BlockShape {
    BlockShape::from_state(&state.block_name, &state.properties, local_boxes(&state.collision_shapes), state.is_liquid)
}

/// Fetches the shapes of `ids` from the server (host calls; no lock held).
fn fetch(ids: &BTreeSet<u16>) {
    let mut got: Vec<(u16, Arc<BlockShape>)> = Vec::with_capacity(ids.len());
    for &id in ids {
        // An unknown state id is treated as solid: never arrive in it.
        let s = api_world::get_block_state_by_id(id).map_or_else(BlockShape::solid, |st| shape_of(&st));
        got.push((id, Arc::new(s)));
    }
    if let Ok(mut m) = shapes().lock() {
        m.extend(got);
    }
}

/// The snapshot of a jar as a block source.
struct SnapSource<'a> {
    snap: &'a Snapshot,
    geo: &'a CellGeo,
    shapes: &'a HashMap<u16, Arc<BlockShape>>,
    live: &'a HashMap<[i32; 3], u16>,
    missing: BTreeSet<u16>,
    wall: Arc<BlockShape>,
}

impl SnapSource<'_> {
    fn state_at(&self, p: [i32; 3]) -> u16 {
        if let Some(id) = self.live.get(&p) {
            return *id;
        }
        let l = [
            p[0].saturating_sub(self.geo.min[0]),
            p[1].saturating_sub(self.geo.min[1]),
            p[2].saturating_sub(self.geo.min[2]),
        ];
        self.snap.get(l)
    }
}

impl Blocks for SnapSource<'_> {
    fn shape(&mut self, p: [i32; 3]) -> Lookup {
        if !self.geo.contains_block(p[0], p[1], p[2]) {
            // The barrier shell (and beyond it, other cells): a wall and a floor.
            return Lookup::Shape(Arc::clone(&self.wall));
        }
        let id = self.state_at(p);
        match self.shapes.get(&id) {
            Some(s) => Lookup::Shape(Arc::clone(s)),
            None => {
                self.missing.insert(id);
                Lookup::Unknown
            }
        }
    }

    fn allowed(&self, p: [i32; 3]) -> bool {
        self.geo.contains_block(p[0], p[1], p[2])
    }
}

/// The blocks a body at `p` touches and stands on (for the live check).
fn touched_blocks(body: &Body, p: [f64; 3]) -> Vec<[i32; 3]> {
    let m = body.half_width + wiaj_core::arrival::TOUCH;
    let x0 = (p[0] - m).floor() as i32;
    let x1 = (p[0] + m).floor() as i32;
    let z0 = (p[2] - m).floor() as i32;
    let z1 = (p[2] + m).floor() as i32;
    let y0 = (p[1] - wiaj_core::arrival::MAX_DROP).floor() as i32;
    let y1 = (p[1] + body.height).floor() as i32;
    let mut out = Vec::new();
    for x in x0..=x1 {
        for z in z0..=z1 {
            for y in y0.saturating_sub(1)..=y1 {
                out.push([x, y, z]);
            }
        }
    }
    out
}

/// Reads the live state ids of `blocks` where their chunk is loaded and materialized; returns
/// those that differ from what the search used.
fn live_differences(
    server: &Server,
    jar: &JarRecord,
    geo: &CellGeo,
    blocks: &[[i32; 3]],
    used: &dyn Fn([i32; 3]) -> Option<u16>,
) -> Vec<([i32; 3], u16)> {
    let Some(w) = crate::worlds::by_key(server, &world::world_name()) else {
        return Vec::new();
    };
    let mut ready: HashMap<(i32, i32), bool> = HashMap::new();
    let mut out = Vec::new();
    for &p in blocks {
        if !geo.contains_block(p[0], p[1], p[2]) {
            continue;
        }
        let (cx, cz) = (p[0] >> 4, p[2] >> 4);
        let ok = *ready
            .entry((cx, cz))
            .or_insert_with(|| w.is_chunk_loaded(cx, cz) && materialize::chunk_ready(jar.cell(), geo, cx, cz));
        if !ok {
            continue;
        }
        let live = w.get_block_state_id(BlockPos { x: p[0], y: p[1], z: p[2] });
        if used(p) != Some(live) {
            out.push((p, live));
        }
    }
    out
}

/// Where `body` may arrive in `jar` near `intended` (an interior-world position in the jar's room).
pub fn in_jar(server: &Server, jar: &JarRecord, intended: [f64; 3], body: &Body) -> Place {
    let layout = world::active_layout();
    let geo = CellGeo::from_record_with_layout(jar, layout.stride, layout.gap, layout.base_y);
    let (min, max) = geo.block_bounds();
    let bounds = Bounds { min, max };
    let wall = Arc::new(BlockShape::solid());
    let mut live: HashMap<[i32; 3], u16> = HashMap::new();
    let mut last = Place::Keep;
    for _ in 0..ROUNDS {
        let shapes = shapes_copy();
        let outcome = content::with_snapshot_for_geo(jar.cell(), &geo, |snap| {
            let snap = snap?;
            let mut src = SnapSource {
                snap,
                geo: &geo,
                shapes: &shapes,
                live: &live,
                missing: BTreeSet::new(),
                wall: Arc::clone(&wall),
            };
            let found = find(&mut src, body, intended, bounds, INTERIOR_BUDGET);
            // The state ids the search would have used at the blocks the result touches.
            let at = match found {
                Found::Intended => Some(intended),
                Found::At(p) => Some(p),
                Found::Nothing { .. } => None,
            };
            let used: Vec<([i32; 3], u16)> = at
                .map(|p| touched_blocks(body, p).into_iter().map(|b| (b, src.state_at(b))).collect())
                .unwrap_or_default();
            Some((found, src.missing, used))
        });
        let Some((found, missing, used)) = outcome else {
            // No snapshot: nothing to check against (a jar that was never built); as before.
            return Place::Keep;
        };
        last = Place::from_found(found);
        if !missing.is_empty() {
            fetch(&missing);
            continue;
        }
        if used.is_empty() {
            return last;
        }
        let used_map: HashMap<[i32; 3], u16> = used.iter().copied().collect();
        let blocks: Vec<[i32; 3]> = used.iter().map(|(b, _)| *b).collect();
        let diff = live_differences(server, jar, &geo, &blocks, &|p| used_map.get(&p).copied());
        if diff.is_empty() {
            return last;
        }
        debug!("arrival in jar {}: {} block(s) differ from the snapshot; searching again", jar.id(), diff.len());
        live.extend(diff);
    }
    last
}

/// Live blocks of an outside world as a block source.
struct LiveSource<'a> {
    world: &'a World,
    bounds: Bounds,
    loaded: HashMap<(i32, i32), bool>,
}

impl Blocks for LiveSource<'_> {
    fn shape(&mut self, p: [i32; 3]) -> Lookup {
        let (cx, cz) = (p[0] >> 4, p[2] >> 4);
        let world = self.world;
        let loaded = *self.loaded.entry((cx, cz)).or_insert_with(|| world.is_chunk_loaded(cx, cz));
        if !loaded {
            return Lookup::Unknown;
        }
        let st = self.world.get_block_state(BlockPos { x: p[0], y: p[1], z: p[2] });
        Lookup::Shape(Arc::new(shape_of(&st)))
    }

    fn allowed(&self, p: [i32; 3]) -> bool {
        self.bounds.contains(p)
    }
}

/// Where `body` may arrive near `intended` in the (non-interior) world `w`. `Keep` when the chunk of
/// the point is not loaded: nothing can be read there (a plugin cannot load chunks or read region
/// files), the arrival is as before.
pub fn outside(w: &World, intended: [f64; 3], body: &Body) -> Place {
    let (cx, cz) = (((intended[0].floor()) as i32) >> 4, ((intended[2].floor()) as i32) >> 4);
    if !w.is_chunk_loaded(cx, cz) {
        return Place::Keep;
    }
    let bounds = outside_bounds(intended);
    let mut src = LiveSource {
        world: w,
        bounds,
        loaded: HashMap::new(),
    };
    Place::from_found(find(&mut src, body, intended, bounds, OUTSIDE_BUDGET))
}

/// Where `body` may arrive near `intended` in the world with key `world_key`: inside the jar whose
/// room holds the point, or outside. `Keep` when there is nothing to check (an interior point
/// outside every jar, a world that is not loaded).
pub fn settle(server: &Server, world_key: &str, intended: [f64; 3], body: &Body) -> Place {
    if world_key == world::world_name() {
        return match super::service::jar_at_position(intended) {
            Some(jar) => in_jar(server, &jar, intended, body),
            None => Place::Keep,
        };
    }
    match crate::worlds::by_key(server, world_key) {
        Some(w) => outside(&w, intended, body),
        None => Place::Keep,
    }
}

/// [`settle`] for a move that cannot be refused: the found point, or the intended one with a
/// warning when nothing is free.
pub fn settle_or_keep(server: &Server, world_key: &str, intended: [f64; 3], body: &Body, what: &str) -> [f64; 3] {
    let place = settle(server, world_key, intended, body);
    match place {
        Place::Keep => {}
        Place::Move(p) => debug!("arrival ({what}): {intended:?} is blocked; moved to {p:?}"),
        Place::Nowhere { exhausted } => warn!(
            "arrival ({what}): no free place near {intended:?} in '{world_key}'{}; using it as it is",
            if exhausted { " within the search budget" } else { "" }
        ),
    }
    place.or_intended(intended)
}

/// The persisted outside cache of a jar as a block source (its sampling ball around the jar).
struct CachedSource<'a> {
    origin: [i32; 3],
    index: &'a HashMap<[i32; 3], usize>,
    states: &'a [u16],
    shapes: &'a HashMap<u16, Arc<BlockShape>>,
    missing: BTreeSet<u16>,
    bounds: Bounds,
}

impl Blocks for CachedSource<'_> {
    fn shape(&mut self, p: [i32; 3]) -> Lookup {
        let o = [
            p[0].saturating_sub(self.origin[0]),
            p[1].saturating_sub(self.origin[1]),
            p[2].saturating_sub(self.origin[2]),
        ];
        let Some(id) = self.index.get(&o).and_then(|&i| self.states.get(i)).copied() else {
            return Lookup::Unknown;
        };
        match self.shapes.get(&id) {
            Some(s) => Lookup::Shape(Arc::clone(s)),
            None => {
                self.missing.insert(id);
                Lookup::Unknown
            }
        }
    }

    fn allowed(&self, p: [i32; 3]) -> bool {
        self.bounds.contains(p)
    }
}

/// Where `body` leaving `jar` may arrive near `intended` (in the jar's outside world): read live
/// where the chunk is loaded, else from the jar's outside cache (the copy the interior view of the
/// outside is drawn from), else `Keep`.
pub fn outside_of_jar(server: &Server, jar: &JarRecord, intended: [f64; 3], body: &Body) -> Place {
    let Some(w) = crate::worlds::by_key(server, jar.world()) else {
        return Place::Keep;
    };
    let (cx, cz) = (((intended[0].floor()) as i32) >> 4, ((intended[2].floor()) as i32) >> 4);
    if w.is_chunk_loaded(cx, cz) {
        return outside(&w, intended, body);
    }
    drop(w);
    let Some((offsets, states)) = crate::preview::outside::cached_area(server, jar) else {
        debug!("arrival outside jar {}: chunk not loaded and no outside cache; not checked", jar.id());
        return Place::Keep;
    };
    debug!("arrival outside jar {}: chunk not loaded; checking against the outside cache", jar.id());
    let index: HashMap<[i32; 3], usize> = offsets.iter().enumerate().map(|(i, o)| (*o, i)).collect();
    let bounds = outside_bounds(intended);
    let mut last = Place::Keep;
    for _ in 0..ROUNDS {
        let shapes = shapes_copy();
        let mut src = CachedSource {
            origin: jar.outside_origin(),
            index: &index,
            states: &states,
            shapes: &shapes,
            missing: BTreeSet::new(),
            bounds,
        };
        // The cache is plugin memory: no host call per lookup, the interior budget applies.
        last = Place::from_found(find(&mut src, body, intended, bounds, INTERIOR_BUDGET));
        if src.missing.is_empty() {
            return last;
        }
        let missing = std::mem::take(&mut src.missing);
        fetch(&missing);
    }
    last
}
