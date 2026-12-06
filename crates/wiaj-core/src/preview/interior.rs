//! Interior preview: the outside world seen from inside a jar (Plan 10 A, B; spec04 §8.6,
//! §11.3-§11.7).
//!
//! Everything here is host independent:
//!
//! * [`outside_offsets`]: the distance-sorted sampling offsets around the jar (spec04 §8.6);
//! * the display transforms of outside blocks and the floor (§11.3, §11.4) and the marker
//!   mappings (§11.6, §11.7);
//! * [`InteriorJob`]: the **resumable** sampling pipeline. Reading the world costs one host call
//!   per offset, so the job hands the reads to a caller-supplied closure in small units, then
//!   (after the caller filled the missing block facts) builds the occluder grid, traces
//!   occlusion in slices and selects the blocks to draw;
//! * [`OcclusionCache`]: the 64-entry LRU of visibility results (§8.6 step 2).

use std::collections::{HashMap, VecDeque};
use std::sync::Arc;

use crate::assembly::JarAssembly;
use crate::occlusion::{OccluderGrid, OcclusionJob, PreviewOcclusion};
use crate::snapshot::{AIR_STATE, StateFacts};

/// Smallest render scale of a scaled entity (the client's limit, `NVF:208`).
pub const MIN_RENDER_SCALE: f64 = 0.0625;
/// Largest render scale of a scaled entity.
pub const MAX_RENDER_SCALE: f64 = 16.0;
/// Thickness of a wall / ceiling slab (`PS:1090`, `T = 0.99`).
pub const SURFACE_THICKNESS: f32 = 0.99;
/// The floor display sits this far below "one block above the cell floor plane" (`PS:43`): its
/// top lies inside the floor glass slab, just under the walking surface.
pub const FLOOR_BLOCK_DROP: f32 = 0.02;
/// Y scale of the floor glass slab (`PS:44`).
pub const FLOOR_GLASS_HEIGHT: f32 = 0.1;
/// Outward push of the black door-face backing of a sealed scene (`PS:42`).
pub const SEALED_BACKING_OUTWARD: f32 = 0.55;
/// Entries of the occlusion LRU (`OCCLUSION_CACHE_ENTRIES`).
pub const OCCLUSION_CACHE_ENTRIES: usize = 64;
/// Block reads of one unit of work of the job (same unit as the interior scanner).
pub const READ_UNIT: usize = 512;
/// Offsets handled per unit of the pure grid / selection stages.
pub const PURE_UNIT: usize = 4096;
/// Candidates traced per unit of the occlusion stage (a candidate costs up to ~100 microseconds).
pub const TRACE_UNIT: usize = 8;

/// `clamp_render_scale`: the scale attribute a mirror gets for a world scale `s`
/// (`1/16 ..= 16`, spec04 §11.6 / §11.7). Non-finite input gives `1`.
#[must_use]
pub fn clamp_render_scale(s: f64) -> f64 {
    if s.is_finite() {
        s.clamp(MIN_RENDER_SCALE, MAX_RENDER_SCALE)
    } else {
        1.0
    }
}

// ---------------------------------------------------------------------------------------------
// Offsets
// ---------------------------------------------------------------------------------------------

/// The sampling offsets `(dx, dy, dz)` (outside blocks relative to the jar origin) around an
/// assembly bounding box of `width x height x depth`: the box inflated by a rounded (Euclidean)
/// radius, sorted by squared distance to the box, nearest first. Ties keep the enumeration order
/// `dy`, then `dx`, then `dz` ascending (the sort is stable), exactly like Java
/// (`PS:926-947`).
#[must_use]
pub fn outside_offsets(radius: i32, width: i32, height: i32, depth: i32) -> Arc<[[i32; 3]]> {
    if radius < 0 || width <= 0 || height <= 0 || depth <= 0 {
        return Arc::from(Vec::new());
    }
    fn axis(d: i32, size: i32) -> i64 {
        if d < 0 {
            i64::from(-d)
        } else if d >= size {
            i64::from(d - size + 1)
        } else {
            0
        }
    }
    let r2 = i64::from(radius) * i64::from(radius);
    let mut out: Vec<(i64, [i32; 3])> = Vec::new();
    for dy in -radius..height.saturating_add(radius) {
        for dx in -radius..width.saturating_add(radius) {
            for dz in -radius..depth.saturating_add(radius) {
                let (ax, ay, az) = (axis(dx, width), axis(dy, height), axis(dz, depth));
                let dist = ax * ax + ay * ay + az * az;
                if dist <= r2 {
                    out.push((dist, [dx, dy, dz]));
                }
            }
        }
    }
    out.sort_by_key(|&(dist, _)| dist);
    Arc::from(out.into_iter().map(|(_, o)| o).collect::<Vec<_>>())
}

/// `(radius, width, height, depth)`.
type OffsetKey = (i32, i32, i32, i32);

/// Memo of [`outside_offsets`] per `(radius, width, height, depth)` (Java `outsideOffsets` map).
#[derive(Debug, Default)]
pub struct OffsetCache {
    map: HashMap<OffsetKey, Arc<[[i32; 3]]>>,
}

impl OffsetCache {
    /// The (memoized) offsets.
    pub fn get(&mut self, radius: i32, width: i32, height: i32, depth: i32) -> Arc<[[i32; 3]]> {
        Arc::clone(
            self.map
                .entry((radius, width, height, depth))
                .or_insert_with(|| outside_offsets(radius, width, height, depth)),
        )
    }

    /// Number of memoized lists.
    #[must_use]
    pub fn len(&self) -> usize {
        self.map.len()
    }

    /// Whether nothing is memoized.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.map.is_empty()
    }
}

// ---------------------------------------------------------------------------------------------
// Transforms and mappings (spec04 §11.3, §11.4, §11.6, §11.7)
// ---------------------------------------------------------------------------------------------

/// `(halfX, halfY, halfZ)` of an interior of `size` blocks (`sizeX / 2f`).
#[must_use]
pub fn half_size(size: [i32; 3]) -> [f32; 3] {
    [size[0] as f32 / 2.0, size[1] as f32 / 2.0, size[2] as f32 / 2.0]
}

/// Entity position of **every** interior display of a jar: the cell centre
/// `(cx + halfX, cy + halfY, cz + halfZ)` (spec04 §11.3).
#[must_use]
pub fn interior_center(cell_min: [i32; 3], size: [i32; 3]) -> [f64; 3] {
    [
        f64::from(cell_min[0]) + f64::from(size[0]) / 2.0,
        f64::from(cell_min[1]) + f64::from(size[1]) / 2.0,
        f64::from(cell_min[2]) + f64::from(size[2]) / 2.0,
    ]
}

/// The walking surface lies this far above the cell's floor plane (the barrier floor layer).
/// Everything of the outside world is drawn raised by it, so that the ground next to the jar is
/// level with the floor the occupant stands on (like the markers of §11.7).
pub const FLOOR_LAYER: i32 = 1;

/// `(translation, scale)` of an outside block at offset `d` (spec04 §11.3, with the floor layer):
/// `translation = (dx*S - halfX, dy*S + 1 - halfY, dz*S - halfZ)`, `scale = (S, S, S)`; the drawn
/// box then starts at `cell_min + d * S + (0, 1, 0)` and has edge `S`.
///
/// Java drew the blocks without the `+1`: the outside ground then lay one interior block below
/// the floor (and below the feet of the outside players' markers), which made the jar look
/// raised; hardly visible at scale 32, obvious at scale 8.
#[must_use]
pub fn interior_block_transform(d: [i32; 3], s: i32, size: [i32; 3]) -> ([f32; 3], [f32; 3]) {
    let h = half_size(size);
    let t = |i: usize| -> f32 {
        let (di, hi) = (d.get(i).copied().unwrap_or(0), h.get(i).copied().unwrap_or(0.0));
        di.saturating_mul(s) as f32 - hi
    };
    let sc = s as f32;
    ([t(0), t(1) + FLOOR_LAYER as f32, t(2)], [sc, sc, sc])
}

/// `(translation, scale)` of the floor display under assembly cell `cell` (spec04 §11.4):
/// `translation = (cellX*S - halfX, (cellY - 1)*S + 1 - 0.02 - halfY, cellZ*S - halfZ)`,
/// `scale = (S, S, S)`.
#[must_use]
pub fn floor_transform(cell: [i32; 3], s: i32, size: [i32; 3]) -> ([f32; 3], [f32; 3]) {
    let h = half_size(size);
    let sc = s as f32;
    let y_cells = cell[1].saturating_sub(1).saturating_mul(s).saturating_add(1);
    (
        [
            cell[0].saturating_mul(s) as f32 - h[0],
            y_cells as f32 - FLOOR_BLOCK_DROP - h[1],
            cell[2].saturating_mul(s) as f32 - h[2],
        ],
        [sc, sc, sc],
    )
}

/// One wall of a cell, in the order surfaces are created (`WEST, EAST, DOWN, UP, NORTH, SOUTH`).
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Side {
    /// `-x`.
    West,
    /// `+x`.
    East,
    /// `-y` (the floor).
    Down,
    /// `+y` (the ceiling).
    Up,
    /// `-z`.
    North,
    /// `+z`.
    South,
}

impl Side {
    /// The creation order of §11.5.
    pub const ORDER: [Self; 6] = [Self::West, Self::East, Self::Down, Self::Up, Self::North, Self::South];

    /// Unit step to the neighbouring cell.
    #[must_use]
    pub const fn step(self) -> [i32; 3] {
        match self {
            Self::West => [-1, 0, 0],
            Self::East => [1, 0, 0],
            Self::Down => [0, -1, 0],
            Self::Up => [0, 1, 0],
            Self::North => [0, 0, -1],
            Self::South => [0, 0, 1],
        }
    }

    /// The matching [`crate::face::Face`].
    #[must_use]
    pub const fn face(self) -> crate::face::Face {
        match self {
            Self::West => crate::face::Face::West,
            Self::East => crate::face::Face::East,
            Self::Down => crate::face::Face::Down,
            Self::Up => crate::face::Face::Up,
            Self::North => crate::face::Face::North,
            Self::South => crate::face::Face::South,
        }
    }

    /// From a [`crate::face::Face`].
    #[must_use]
    pub const fn from_face(f: crate::face::Face) -> Self {
        match f {
            crate::face::Face::West => Self::West,
            crate::face::Face::East => Self::East,
            crate::face::Face::Down => Self::Down,
            crate::face::Face::Up => Self::Up,
            crate::face::Face::North => Self::North,
            crate::face::Face::South => Self::South,
        }
    }
}

/// What a wall slab is drawn with: the part of the unit block its model fills along the wall's
/// normal decides where the display must sit for its **inner face** to lie on the inner face of
/// the barrier shell.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum SlabModel {
    /// A full cube (glass, black concrete): `0 ..= 1`.
    Full,
    /// A straight glass pane: `7/16 ..= 9/16`.
    Pane,
    /// A nether portal: `6/16 ..= 10/16`.
    Portal,
}

impl SlabModel {
    /// `(low, high)` of the model along the wall's normal, in block units.
    #[must_use]
    pub const fn extent(self) -> (f32, f32) {
        match self {
            Self::Full => (0.0, 1.0),
            Self::Pane => (7.0 / 16.0, 9.0 / 16.0),
            Self::Portal => (6.0 / 16.0, 10.0 / 16.0),
        }
    }
}

/// `(translation, scale)` of the slab on `side` of assembly cell `cell` (spec04 §11.5 table),
/// with `T = 0.99`, `ext = 1 - T`, `h = ext / 2`, `E = S + ext` and the outward push `o` (only the
/// door face of a sealed scene has one).
///
/// The shell is one barrier block thick: its inner faces are the planes `1` and `S - 1` of the
/// cell. Every slab is placed so that the face of its model that looks into the room lies exactly
/// on that plane (for a full cube this is the Java table; Java placed panes and portals the same
/// way as cubes, which left them in the middle of the barrier block, 0.43 behind its face). The
/// floor slab ends at the walking surface instead of standing 0.08 above it.
#[must_use]
pub fn surface_transform(
    side: Side,
    model: SlabModel,
    cell: [i32; 3],
    s: i32,
    size: [i32; 3],
    outward: f32,
) -> ([f32; 3], [f32; 3]) {
    let half = half_size(size);
    let (x, y, z) = (
        cell[0].saturating_mul(s) as f32 - half[0],
        cell[1].saturating_mul(s) as f32 - half[1],
        cell[2].saturating_mul(s) as f32 - half[2],
    );
    let sc = s as f32;
    let t = SURFACE_THICKNESS;
    let ext = 1.0_f32 - t;
    let h = ext / 2.0;
    let e = sc + ext;
    let o = outward;
    let (lo, hi) = model.extent();
    // Low walls: the model's high face on plane 1. High walls: its low face on plane S - 1.
    let low = 1.0 - t * hi - o;
    let high = sc - 1.0 - t * lo + o;
    match side {
        Side::West => ([x + low, y - h, z - h], [t, e, e]),
        Side::East => ([x + high, y - h, z - h], [t, e, e]),
        Side::North => ([x - h, y - h, z + low], [e, e, t]),
        Side::South => ([x - h, y - h, z + high], [e, e, t]),
        Side::Up => ([x - h, y + high, z - h], [e, t, e]),
        Side::Down => ([x, y - o + 1.0 - FLOOR_GLASS_HEIGHT, z], [sc, FLOOR_GLASS_HEIGHT, sc]),
    }
}

/// §11.6: where the marker of an occupant standing at interior position `p` stands in the
/// outside world: `(jx + (px - cx)/S, jy + (py - cy)/S, jz + (pz - cz)/S)`.
#[must_use]
pub fn occupant_marker_pos(p: [f64; 3], cell_min: [i32; 3], origin: [i32; 3], s: i32) -> [f64; 3] {
    let sf = f64::from(s.max(1));
    [
        f64::from(origin[0]) + (p[0] - f64::from(cell_min[0])) / sf,
        f64::from(origin[1]) + (p[1] - f64::from(cell_min[1])) / sf,
        f64::from(origin[2]) + (p[2] - f64::from(cell_min[2])) / sf,
    ]
}

/// §11.7: where the marker of an outside player at `p` stands in the interior world:
/// `(cx + dx*S, cy + 1 + dy*S, cz + dz*S)` with `d = p - origin`. The constant **`+1` on y** puts
/// the feet on top of the one-block floor layer; the block displays of §11.3 have no such offset.
#[must_use]
pub fn outside_marker_pos(p: [f64; 3], origin: [i32; 3], cell_min: [i32; 3], s: i32) -> [f64; 3] {
    let sf = f64::from(s.max(1));
    [
        f64::from(cell_min[0]) + (p[0] - f64::from(origin[0])) * sf,
        f64::from(cell_min[1]) + 1.0 + (p[1] - f64::from(origin[1])) * sf,
        f64::from(cell_min[2]) + (p[2] - f64::from(origin[2])) * sf,
    ]
}

// ---------------------------------------------------------------------------------------------
// Sample records
// ---------------------------------------------------------------------------------------------

/// An outside block to draw: offset from the jar origin and its block state.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
pub struct OutsideSample {
    /// `(dx, dy, dz)` in outside blocks from the jar origin block.
    pub d: [i32; 3],
    /// Runtime block state id.
    pub state: u16,
}

/// The outside block under a bottom-exposed assembly cell (air included).
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
pub struct FloorSample {
    /// Assembly cell `(x, y, z)`.
    pub cell: [i32; 3],
    /// Runtime block state id (`0` = air, or outside the height range).
    pub state: u16,
}

/// `(dx, dy, dz)` is an assembly cell of the jar itself.
fn is_cell(assembly: &JarAssembly, d: [i32; 3]) -> bool {
    assembly.contains(d[0], d[1], d[2])
}

/// Spec04 §8.6: skip offsets that are the jar's own glass or the support block under a cell
/// (`(dx, dy + 1, dz)` is a cell: drawn as the floor instead).
#[must_use]
pub fn is_skipped_offset(assembly: &JarAssembly, d: [i32; 3]) -> bool {
    is_cell(assembly, d) || is_cell(assembly, [d[0], d[1].saturating_add(1), d[2]])
}

/// Assembly cells with no cell directly below, sorted by `(y, z, x)` (spec04 §8.6
/// `sampleFloor`).
#[must_use]
pub fn floor_cells(assembly: &JarAssembly) -> Vec<[i32; 3]> {
    let mut cells: Vec<[i32; 3]> = assembly
        .cells()
        .iter()
        .filter(|c| !assembly.contains(c.x, c.y.saturating_sub(1), c.z))
        .map(|c| [c.x, c.y, c.z])
        .collect();
    cells.sort_by_key(|c| (c[1], c[2], c[0]));
    cells
}

// ---------------------------------------------------------------------------------------------
// Occlusion cache
// ---------------------------------------------------------------------------------------------

/// Cached visibility of one jar placement, valid only while the grid fingerprint matches.
#[derive(Clone, Debug)]
struct CacheEntry {
    fingerprint: u64,
    visible: Arc<Vec<bool>>,
}

/// LRU of occlusion results keyed by the placement key of [`occlusion_key`]
/// ([`OCCLUSION_CACHE_ENTRIES`] entries).
#[derive(Debug, Default)]
pub struct OcclusionCache {
    map: HashMap<u64, CacheEntry>,
    order: VecDeque<u64>,
}

impl OcclusionCache {
    /// The cached visibility of `key` if its grid fingerprint is `fingerprint` (refreshes LRU).
    pub fn get(&mut self, key: u64, fingerprint: u64) -> Option<Arc<Vec<bool>>> {
        let hit = self
            .map
            .get(&key)
            .filter(|e| e.fingerprint == fingerprint)
            .map(|e| Arc::clone(&e.visible))?;
        self.touch(key);
        Some(hit)
    }

    /// Stores a result (evicting the least recently used entry beyond the capacity).
    pub fn put(&mut self, key: u64, fingerprint: u64, visible: Arc<Vec<bool>>) {
        self.map.insert(key, CacheEntry { fingerprint, visible });
        self.touch(key);
        while self.order.len() > OCCLUSION_CACHE_ENTRIES {
            if let Some(old) = self.order.pop_front() {
                self.map.remove(&old);
            }
        }
    }

    /// Drops everything (`PreviewService.stop`).
    pub fn clear(&mut self) {
        self.map.clear();
        self.order.clear();
    }

    /// Number of cached results.
    #[must_use]
    pub fn len(&self) -> usize {
        self.map.len()
    }

    /// Whether the cache is empty.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.map.is_empty()
    }

    fn touch(&mut self, key: u64) {
        self.order.retain(|k| *k != key);
        self.order.push_back(key);
    }
}

/// 64-bit FNV-1a key of a placement: `(outside world, origin, radius, scale, assembly)`
/// (`OcclusionKey`, spec04 §4.2).
#[must_use]
pub fn occlusion_key(world: &str, origin: [i32; 3], radius: i32, scale: i32, assembly: &JarAssembly) -> u64 {
    const BASIS: u64 = 0xcbf2_9ce4_8422_2325;
    const PRIME: u64 = 0x0000_0100_0000_01b3;
    let mut h = BASIS;
    let mut feed = |v: u64| {
        h ^= v;
        h = h.wrapping_mul(PRIME);
    };
    for b in world.bytes() {
        feed(u64::from(b));
    }
    for v in origin.iter().chain([radius, scale].iter()) {
        feed(i64::from(*v) as u64);
    }
    let mut cells: Vec<[i32; 3]> = assembly.cells().iter().map(|c| [c.x, c.y, c.z]).collect();
    cells.sort_unstable();
    for c in cells {
        for v in c {
            feed(i64::from(v) as u64);
        }
    }
    h
}

// ---------------------------------------------------------------------------------------------
// The job
// ---------------------------------------------------------------------------------------------

/// Immutable inputs of one interior sampling job.
#[derive(Clone, Debug)]
pub struct JobParams {
    /// The jar's assembly.
    pub assembly: JarAssembly,
    /// Interior scale `S` (also the occlusion eye-point scale).
    pub scale: i32,
    /// `preview.interior.outside-radius`.
    pub radius: i32,
    /// Outside origin block of the jar.
    pub origin: [i32; 3],
    /// Lowest valid world y.
    pub min_y: i32,
    /// First y above the world (exclusive).
    pub max_y: i32,
    /// `preview.interior.max-blocks`.
    pub max_blocks: usize,
    /// `Some((eye-spacing, max-eye-points))` when occlusion culling is on.
    pub occlusion: Option<(i32, i32)>,
    /// The sampling offsets ([`outside_offsets`]).
    pub offsets: Arc<[[i32; 3]]>,
    /// Occlusion cache key ([`occlusion_key`]).
    pub key: u64,
}

/// Stage of an [`InteriorJob`].
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum Stage {
    /// Reading block states from the host ([`InteriorJob::read`]).
    Read,
    /// Waiting for the caller to record the facts of [`InteriorJob::missing_facts`].
    Facts,
    /// Building the occluder grid.
    Grid,
    /// Tracing occlusion.
    Trace,
    /// Selecting the blocks to draw.
    Select,
    /// Finished (see [`InteriorJob::finish`]).
    Done,
}

/// The finished job.
#[derive(Clone, Debug)]
pub struct JobOutput {
    /// Every state read equals the previous scan: nothing was computed, nothing changes.
    pub unchanged: bool,
    /// Blocks to draw, nearest first (empty when `unchanged`).
    pub blocks: Vec<OutsideSample>,
    /// One sample per bottom-exposed cell (empty when `unchanged`).
    pub floor: Vec<FloorSample>,
    /// The cap was reached (`size >= max-blocks`): farther blocks were dropped.
    pub truncated: bool,
    /// All states read, offsets first then floor cells (the next job's `prev`).
    pub states: Arc<Vec<u16>>,
    /// Occluder-grid fingerprint (0 without occlusion).
    pub grid_fingerprint: u64,
    /// The visibility came from the cache.
    pub cache_hit: bool,
    /// Block reads performed.
    pub reads: usize,
}

/// The resumable pipeline `Read -> Facts -> Grid -> Trace -> Select`.
///
/// * [`InteriorJob::read`] takes the host read as a closure and stops after `max` reads;
/// * when every state is read and equals the previous result the job ends at once
///   (`unchanged`): no facts, no grid, no occlusion, no diff, no packets;
/// * [`InteriorJob::compute`] runs the pure stages in slices; the caller records the facts of
///   [`InteriorJob::missing_facts`] (host calls) before the first call.
#[derive(Debug)]
pub struct InteriorJob {
    p: JobParams,
    stage: Stage,
    cursor: usize,
    states: Vec<u16>,
    floor_cells: Vec<[i32; 3]>,
    prev: Option<Arc<Vec<u16>>>,
    reads: usize,
    grid: Option<OccluderGrid>,
    grid_fp: u64,
    cache_hit: bool,
    trace: Option<OcclusionJob>,
    candidates: Vec<usize>,
    visible: Option<Arc<Vec<bool>>>,
    select_cursor: usize,
    blocks: Vec<OutsideSample>,
    truncated: bool,
    unchanged: bool,
    /// Only the block states are wanted (the outside cache): the job ends after the read stage.
    capture_only: bool,
}

impl InteriorJob {
    /// Creates a job; `prev` is the state list of the last finished job of the same jar (for the
    /// early exit).
    #[must_use]
    pub fn new(params: JobParams, prev: Option<Arc<Vec<u16>>>) -> Self {
        let floor = floor_cells(&params.assembly);
        let total = params.offsets.len().saturating_add(floor.len());
        let done = params.max_blocks == 0 || params.scale <= 0;
        Self {
            stage: if done { Stage::Done } else { Stage::Read },
            cursor: 0,
            states: Vec::with_capacity(total),
            floor_cells: floor,
            prev,
            reads: 0,
            grid: None,
            grid_fp: 0,
            cache_hit: false,
            trace: None,
            candidates: Vec::new(),
            visible: None,
            select_cursor: 0,
            blocks: Vec::new(),
            truncated: false,
            unchanged: false,
            capture_only: false,
            p: params,
        }
    }

    /// A job that only **reads** the block states (offsets, then floor cells) and ends: the
    /// capture of the outside cache. `prev` is the cached state list; a read equal to it ends
    /// with [`JobOutput::unchanged`] set (nothing to write).
    #[must_use]
    pub fn capture(params: JobParams, prev: Option<Arc<Vec<u16>>>) -> Self {
        let mut job = Self::new(
            JobParams {
                max_blocks: params.max_blocks.max(1),
                scale: params.scale.max(1),
                ..params
            },
            prev,
        );
        job.capture_only = true;
        job
    }

    /// Current stage.
    #[must_use]
    pub const fn stage(&self) -> Stage {
        self.stage
    }

    /// Total reads the job needs (offsets inside the height range plus floor cells).
    #[must_use]
    pub fn total_entries(&self) -> usize {
        self.p.offsets.len().saturating_add(self.floor_cells.len())
    }

    /// Entries read (or skipped) so far.
    #[must_use]
    pub const fn cursor(&self) -> usize {
        self.cursor
    }

    /// World position of read entry `i` (offsets first, then floor cells), or `None` when the
    /// entry is outside the world height (read as air, no host call).
    fn position(&self, i: usize) -> Option<[i32; 3]> {
        let (d, base) = if let Some(d) = self.p.offsets.get(i) {
            (*d, self.p.origin)
        } else {
            let c = self.floor_cells.get(i.checked_sub(self.p.offsets.len())?)?;
            // The block directly below the cell.
            ([c[0], c[1].saturating_sub(1), c[2]], self.p.origin)
        };
        let pos = [
            base[0].saturating_add(d[0]),
            base[1].saturating_add(d[1]),
            base[2].saturating_add(d[2]),
        ];
        (pos[1] >= self.p.min_y && pos[1] < self.p.max_y).then_some(pos)
    }

    /// Distinct world chunks `(cx, cz)` the job reads (the caller checks that all are loaded).
    #[must_use]
    pub fn chunks(&self) -> Vec<(i32, i32)> {
        let a = &self.p.assembly;
        let r = self.p.radius;
        let lo = |o: i32, m: i32| (o.saturating_add(m).saturating_sub(r).saturating_sub(1)) >> 4;
        let hi = |o: i32, m: i32| (o.saturating_add(m).saturating_add(r).saturating_add(1)) >> 4;
        let (x0, x1) = (lo(self.p.origin[0], a.min_x()), hi(self.p.origin[0], a.max_x()));
        let (z0, z1) = (lo(self.p.origin[2], a.min_z()), hi(self.p.origin[2], a.max_z()));
        let mut v = Vec::new();
        for cx in x0..=x1 {
            for cz in z0..=z1 {
                v.push((cx, cz));
            }
        }
        v
    }

    /// Performs at most `max` host reads through `read` (`pos -> state id`). Returns the number of
    /// reads made. The closure must not hold any lock.
    pub fn read(&mut self, max: usize, read: &mut dyn FnMut([i32; 3]) -> u16) -> usize {
        if self.stage != Stage::Read {
            return 0;
        }
        let total = self.total_entries();
        let mut made = 0usize;
        while self.cursor < total && made < max {
            let state = match self.position(self.cursor) {
                Some(pos) => {
                    made += 1;
                    read(pos)
                }
                None => AIR_STATE,
            };
            self.states.push(state);
            self.cursor += 1;
        }
        self.reads = self.reads.saturating_add(made);
        if self.cursor >= total {
            self.end_read();
        }
        made
    }

    /// Every entry is in: ends early when nothing changed, else moves on (or ends, for a
    /// capture-only job).
    fn end_read(&mut self) {
        if self.prev.as_ref().is_some_and(|prev| prev.as_slice() == self.states.as_slice()) {
            self.unchanged = true;
            self.stage = Stage::Done;
        } else if self.capture_only {
            self.stage = Stage::Done;
        } else {
            self.stage = Stage::Facts;
        }
    }

    /// Feeds the whole state list (offsets first, then floor cells, exactly what [`Self::read`]
    /// collects) instead of reading the world: the **outside cache** path. Everything after the
    /// read stage then runs unchanged, so the result equals a live sampling that saw the same
    /// states. Returns `false` (and changes nothing) when the job already started or `states`
    /// has the wrong length.
    pub fn load_states(&mut self, states: &[u16]) -> bool {
        let total = self.total_entries();
        if self.stage != Stage::Read || self.cursor != 0 || !self.states.is_empty() || states.len() != total {
            return false;
        }
        self.states.extend_from_slice(states);
        self.cursor = total;
        self.end_read();
        true
    }

    /// Replaces the early-exit baseline before the first read.
    pub fn set_prev(&mut self, prev: Option<Arc<Vec<u16>>>) {
        if self.cursor == 0 {
            self.prev = prev;
        }
    }

    /// The states read so far (complete once the stage is past [`Stage::Read`]).
    #[must_use]
    pub fn states(&self) -> &[u16] {
        &self.states
    }

    /// The occlusion / placement key of the job ([`occlusion_key`]).
    #[must_use]
    pub const fn key(&self) -> u64 {
        self.p.key
    }

    /// The sampling offsets of the job.
    #[must_use]
    pub fn offsets(&self) -> &Arc<[[i32; 3]]> {
        &self.p.offsets
    }

    /// The number of floor cells (entries after the offsets).
    #[must_use]
    pub fn floor_len(&self) -> usize {
        self.floor_cells.len()
    }

    /// Distinct non-air states read whose preview facts are not recorded yet.
    #[must_use]
    pub fn missing_facts(&self, facts: &StateFacts) -> Vec<u16> {
        let mut out: Vec<u16> = Vec::new();
        for &s in &self.states {
            if s != AIR_STATE && !facts.is_preview_known(s) && !out.contains(&s) {
                out.push(s);
            }
        }
        out
    }

    /// Runs the pure stages for at most `units` units (see the `*_UNIT` constants); returns
    /// `true` when the job is done. `Facts` is passed through (the caller recorded the facts).
    pub fn compute(&mut self, facts: &StateFacts, cache: &mut OcclusionCache, units: usize) -> bool {
        let mut left = units.max(1);
        while left > 0 {
            match self.stage {
                Stage::Read | Stage::Done => break,
                Stage::Facts => {
                    self.stage = Stage::Grid;
                }
                Stage::Grid => {
                    self.build_grid(facts);
                    left = left.saturating_sub(1);
                }
                Stage::Trace => {
                    if self.step_trace(cache, left) {
                        self.stage = Stage::Select;
                    }
                    left = 0;
                }
                Stage::Select => {
                    self.select(facts);
                    left = left.saturating_sub(1);
                }
            }
        }
        self.stage == Stage::Done
    }

    fn off_state(&self, i: usize) -> u16 {
        self.states.get(i).copied().unwrap_or(AIR_STATE)
    }

    /// Spec04 §8.6 occlusion step 1: the occluder grid over `[-R, size + R)` per axis from the
    /// states read (the raw world, so buried and over-cap blocks still occlude).
    fn build_grid(&mut self, facts: &StateFacts) {
        let r = self.p.radius;
        let a = &self.p.assembly;
        let (w, h, d) = (a.width(), a.height(), a.depth());
        let grid = OccluderGrid::new(
            -r,
            -r,
            -r,
            w.saturating_add(r.saturating_mul(2)),
            h.saturating_add(r.saturating_mul(2)),
            d.saturating_add(r.saturating_mul(2)),
        );
        let Ok(mut grid) = grid else {
            self.stage = Stage::Done;
            self.unchanged = true; // nothing sensible to draw
            return;
        };
        for (i, o) in self.p.offsets.iter().enumerate() {
            let s = self.off_state(i);
            if s == AIR_STATE {
                continue;
            }
            if facts.is_occluding(s) {
                grid.set_occluding(o[0], o[1], o[2]);
            }
            if facts.is_renderable_interior(s) {
                grid.set_renderable(o[0], o[1], o[2]);
            }
        }
        self.grid_fp = grid.fingerprint();
        if self.p.occlusion.is_some() {
            self.grid = Some(grid);
            self.stage = Stage::Trace;
        } else {
            self.grid = Some(grid);
            self.stage = Stage::Select;
        }
    }

    fn step_trace(&mut self, cache: &mut OcclusionCache, units: usize) -> bool {
        // First call: cache lookup, then set up the trace job.
        if self.visible.is_none() && self.trace.is_none() {
            if let Some(hit) = cache.get(self.p.key, self.grid_fp)
                && hit.len() == self.p.offsets.len()
            {
                self.visible = Some(hit);
                self.cache_hit = true;
                return true;
            }
            let (Some(grid), Some((spacing, max_eyes))) = (self.grid.as_ref(), self.p.occlusion) else {
                return true;
            };
            let eyes = PreviewOcclusion::eye_points(&self.p.assembly, self.p.scale, spacing, max_eyes);
            self.candidates = self
                .p
                .offsets
                .iter()
                .enumerate()
                .filter(|(_, o)| !is_skipped_offset(&self.p.assembly, **o) && grid.renderable(o[0], o[1], o[2]))
                .map(|(i, _)| i)
                .collect();
            let cells: Vec<[i32; 3]> = self
                .candidates
                .iter()
                .filter_map(|&i| self.p.offsets.get(i).copied())
                .collect();
            self.trace = Some(OcclusionJob::new(grid.clone(), eyes, cells));
        }
        let Some(trace) = self.trace.as_mut() else {
            return true;
        };
        if !trace.step(units.saturating_mul(TRACE_UNIT)) {
            return false;
        }
        let bits = self.trace.take().map(OcclusionJob::into_result).unwrap_or_default();
        let mut visible = vec![false; self.p.offsets.len()];
        for (&idx, &bit) in self.candidates.iter().zip(bits.iter()) {
            if let Some(slot) = visible.get_mut(idx) {
                *slot = bit;
            }
        }
        let arc = Arc::new(visible);
        cache.put(self.p.key, self.grid_fp, Arc::clone(&arc));
        self.visible = Some(arc);
        self.candidates = Vec::new();
        true
    }

    /// Spec04 §8.6 `sampleOutside` + `sampleFloor`.
    fn select(&mut self, facts: &StateFacts) {
        let total = self.p.offsets.len();
        let end = self.select_cursor.saturating_add(PURE_UNIT).min(total);
        while self.select_cursor < end {
            let i = self.select_cursor;
            self.select_cursor += 1;
            let Some(&d) = self.p.offsets.get(i) else {
                break;
            };
            if is_skipped_offset(&self.p.assembly, d) {
                continue;
            }
            let wy = self.p.origin[1].saturating_add(d[1]);
            if wy < self.p.min_y || wy >= self.p.max_y {
                continue;
            }
            let state = self.off_state(i);
            let shown = match self.visible.as_ref() {
                Some(v) => v.get(i).copied().unwrap_or(false),
                None => facts.is_renderable_interior(state) && self.exposed(d),
            };
            if shown {
                self.blocks.push(OutsideSample { d, state });
                if self.blocks.len() >= self.p.max_blocks {
                    self.truncated = true;
                    self.select_cursor = total;
                    break;
                }
            }
        }
        if self.select_cursor >= total {
            self.stage = Stage::Done;
        }
    }

    /// At least one of the six neighbours does not occlude (outside the grid counts as air).
    fn exposed(&self, d: [i32; 3]) -> bool {
        let Some(grid) = self.grid.as_ref() else {
            return true;
        };
        [[1, 0, 0], [-1, 0, 0], [0, 1, 0], [0, -1, 0], [0, 0, 1], [0, 0, -1]]
            .iter()
            .any(|n| !grid.occluding(d[0] + n[0], d[1] + n[1], d[2] + n[2]))
    }

    /// Whether the job ended without a result worth applying ([`JobOutput::unchanged`]).
    #[must_use]
    pub const fn is_unchanged(&self) -> bool {
        self.unchanged
    }

    /// Consumes the finished job.
    #[must_use]
    pub fn finish(self) -> JobOutput {
        let n = self.p.offsets.len();
        let floor: Vec<FloorSample> = if self.unchanged {
            Vec::new()
        } else {
            self.floor_cells
                .iter()
                .enumerate()
                .map(|(i, c)| FloorSample {
                    cell: *c,
                    state: self.states.get(n.saturating_add(i)).copied().unwrap_or(AIR_STATE),
                })
                .collect()
        };
        JobOutput {
            unchanged: self.unchanged,
            blocks: self.blocks,
            floor,
            truncated: self.truncated,
            states: Arc::new(self.states),
            grid_fingerprint: self.grid_fp,
            cache_hit: self.cache_hit,
            reads: self.reads,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const STONE: u16 = 1;
    const GLASS: u16 = 2;

    fn facts() -> StateFacts {
        let mut f = StateFacts::new();
        f.record_preview(STONE, true, true);
        f.record_renderable_interior(STONE, true);
        f.record_preview(GLASS, false, false);
        f.record_renderable_interior(GLASS, true);
        f
    }

    fn params(radius: i32, max_blocks: usize, occlusion: bool) -> JobParams {
        let assembly = JarAssembly::single();
        let offsets = outside_offsets(radius, 1, 1, 1);
        JobParams {
            key: occlusion_key("world", [0, 64, 0], radius, 4, &assembly),
            assembly,
            scale: 4,
            radius,
            origin: [0, 64, 0],
            min_y: -64,
            max_y: 320,
            max_blocks,
            occlusion: occlusion.then_some((15, 128)),
            offsets,
        }
    }

    type World = HashMap<[i32; 3], u16>;

    fn run(job: &mut InteriorJob, world: &World, cache: &mut OcclusionCache, read_chunk: usize) -> usize {
        let f = facts();
        let mut calls = 0usize;
        while job.stage() == Stage::Read {
            calls += job.read(read_chunk, &mut |p| world.get(&p).copied().unwrap_or(0));
        }
        let mut guard = 0;
        while !job.compute(&f, cache, 64) {
            guard += 1;
            assert!(guard < 10_000, "job does not terminate");
        }
        calls
    }

    #[test]
    fn offsets_of_a_unit_jar_follow_the_distance_rule_and_the_stable_order() {
        let o = outside_offsets(1, 1, 1, 1);
        assert_eq!(
            o.to_vec(),
            vec![[0, 0, 0], [0, -1, 0], [-1, 0, 0], [0, 0, -1], [0, 0, 1], [1, 0, 0], [0, 1, 0]]
        );
        // Radius 0: just the box itself.
        assert_eq!(outside_offsets(0, 2, 1, 1).to_vec(), vec![[0, 0, 0], [1, 0, 0]]);
        assert!(outside_offsets(3, 0, 1, 1).is_empty());
    }

    #[test]
    fn offsets_count_equals_brute_force_and_distances_are_sorted() {
        for (r, w, h, d) in [(12, 1, 1, 1), (5, 3, 2, 4), (24, 1, 1, 1)] {
            let o = outside_offsets(r, w, h, d);
            let ax = |v: i32, size: i32| -> i64 {
                if v < 0 {
                    i64::from(-v)
                } else if v >= size {
                    i64::from(v - size + 1)
                } else {
                    0
                }
            };
            let dist = |p: &[i32; 3]| ax(p[0], w).pow(2) + ax(p[1], h).pow(2) + ax(p[2], d).pow(2);
            let mut want = 0usize;
            for y in -r..h + r {
                for x in -r..w + r {
                    for z in -r..d + r {
                        if dist(&[x, y, z]) <= i64::from(r) * i64::from(r) {
                            want += 1;
                        }
                    }
                }
            }
            assert_eq!(o.len(), want, "r={r}");
            assert!(o.windows(2).all(|p| dist(&p[0]) <= dist(&p[1])));
            // every offset of the box itself comes first
            assert!(o.iter().take(usize::try_from(w * h * d).unwrap()).all(|p| dist(p) == 0));
        }
        // The default radius around a 1x1x1 jar samples a few thousand offsets (one read each).
        let n = outside_offsets(12, 1, 1, 1).len();
        assert!((7000..=9500).contains(&n), "{n}");
    }

    #[test]
    fn offset_cache_memoizes_per_key() {
        let mut c = OffsetCache::default();
        let a = c.get(4, 1, 1, 1);
        let b = c.get(4, 1, 1, 1);
        assert!(Arc::ptr_eq(&a, &b));
        let _ = c.get(4, 2, 1, 1);
        assert_eq!(c.len(), 2);
    }

    #[test]
    fn outside_block_boxes_start_at_cell_plus_offset_times_scale() {
        for s in [1, 4, 32] {
            let size = [3 * s, s, 2 * s];
            let cell_min = [100, 40, -60];
            let c = interior_center(cell_min, size);
            for d in [[0, 0, 0], [2, -1, 5], [-7, 3, -2]] {
                let (t, sc) = interior_block_transform(d, s, size);
                assert_eq!(sc, [s as f32; 3]);
                for i in 0..3 {
                    let min = c[i] + f64::from(t[i]);
                    // y: raised by the floor layer, so outside ground is level with the floor.
                    let lift = if i == 1 { FLOOR_LAYER } else { 0 };
                    let want = f64::from(cell_min[i] + d[i] * s + lift);
                    assert!((min - want).abs() < 1e-4, "s={s} d={d:?} axis {i}: {min}");
                }
            }
        }
        // Hand-computed: S=4, size 4, d=(2,0,-1) -> (2*4-2, 0+1-2, -4-2).
        assert_eq!(interior_block_transform([2, 0, -1], 4, [4, 4, 4]).0, [6.0, -1.0, -6.0]);
        // The top of the ground next to the jar (dy = -1) is the walking surface (cell y + 1),
        // exactly where the feet of an outside player standing on it are drawn.
        let (t, sc) = interior_block_transform([3, -1, 0], 8, [8, 8, 8]);
        let top = interior_center([0, 40, 0], [8, 8, 8])[1] + f64::from(t[1]) + f64::from(sc[1]);
        assert!((top - 41.0).abs() < 1e-6);
        let feet = outside_marker_pos([13.5, 64.0, 20.5], [10, 64, 20], [0, 40, 0], 8);
        assert!((feet[1] - top).abs() < 1e-9);
    }

    #[test]
    fn floor_sits_just_below_the_walking_surface() {
        let (t, sc) = floor_transform([1, 0, 0], 4, [8, 4, 4]);
        assert_eq!(sc, [4.0; 3]);
        // x = 1*4 - 4 = 0; y = (0-1)*4 + 1 - 0.02 - 2 = -5.02; z = 0 - 2
        assert!((t[0] - 0.0).abs() < 1e-6 && (t[1] + 5.02).abs() < 1e-5 && (t[2] + 2.0).abs() < 1e-6, "{t:?}");
        // top of the box = cy + (cellY-1)*S + 0.98 + S: y min = centre + t = cy + 2 - 5.02 = cy - 3.02
        let c = interior_center([0, 0, 0], [8, 4, 4]);
        assert!((c[1] + f64::from(t[1]) + 3.02).abs() < 1e-5);
    }

    #[test]
    fn surface_transforms_match_the_spec_table() {
        let size = [4, 4, 4];
        let ext = 1.0_f32 - 0.99;
        let h = ext / 2.0;
        let e = 4.0 + ext;
        let full = SlabModel::Full;
        let close = |a: [f32; 3], b: [f32; 3]| a.iter().zip(b).all(|(x, y)| (x - y).abs() < 1e-5);
        let (t, s) = surface_transform(Side::West, full, [0, 0, 0], 4, size, 0.0);
        assert!(close(t, [-2.0 + ext, -2.0 - h, -2.0 - h]) && close(s, [0.99, e, e]), "{t:?} {s:?}");
        let (t, s) = surface_transform(Side::East, full, [0, 0, 0], 4, size, 0.0);
        assert!(close(t, [-2.0 + 3.0, -2.0 - h, -2.0 - h]) && close(s, [0.99, e, e]));
        let (t, s) = surface_transform(Side::North, full, [0, 0, 0], 4, size, 0.55);
        assert!(close(t, [-2.0 - h, -2.0 - h, -2.0 + ext - 0.55]) && close(s, [e, e, 0.99]));
        let (t, s) = surface_transform(Side::South, full, [0, 0, 0], 4, size, 0.55);
        assert!(close(t, [-2.0 - h, -2.0 - h, -2.0 + 3.0 + 0.55]) && close(s, [e, e, 0.99]));
        let (t, s) = surface_transform(Side::Up, full, [0, 0, 0], 4, size, 0.0);
        assert!(close(t, [-2.0 - h, -2.0 + 3.0, -2.0 - h]) && close(s, [e, 0.99, e]));
        // The floor slab ends at the walking surface (one block above the cell floor plane).
        let (t, s) = surface_transform(Side::Down, full, [0, 0, 0], 4, size, 0.0);
        assert!(close(t, [-2.0, -2.0 + 1.0 - 0.1, -2.0]) && close(s, [4.0, 0.1, 4.0]));
        // A cell with an offset moves by cell * S.
        let (t, _) = surface_transform(Side::Down, full, [1, 2, 3], 4, size, 0.0);
        assert!(close(t, [-2.0 + 4.0, -2.0 + 8.0 + 1.0 - 0.1, -2.0 + 12.0]));
    }

    #[test]
    fn every_slab_shows_its_inner_face_on_the_inner_face_of_the_shell() {
        // Cell-local planes of the shell's inner faces: 1 and S - 1.
        for s in [8, 32] {
            let size = [s, s, s];
            let half = s as f32 / 2.0;
            for model in [SlabModel::Full, SlabModel::Pane, SlabModel::Portal] {
                let (lo, hi) = model.extent();
                for (side, axis, low_wall) in [
                    (Side::West, 0, true),
                    (Side::East, 0, false),
                    (Side::North, 2, true),
                    (Side::South, 2, false),
                    (Side::Up, 1, false),
                ] {
                    let (t, sc) = surface_transform(side, model, [0, 0, 0], s, size, 0.0);
                    // Local coordinate of the model face that looks into the room.
                    let inner = t[axis] + half + sc[axis] * if low_wall { hi } else { lo };
                    let want = if low_wall { 1.0 } else { s as f32 - 1.0 };
                    assert!((inner - want).abs() < 1e-4, "s={s} {model:?} {side:?}: {inner} != {want}");
                }
            }
            // Floor: the top of the slab is the walking surface.
            let (t, sc) = surface_transform(Side::Down, SlabModel::Full, [0, 0, 0], s, size, 0.0);
            assert!((t[1] + half + sc[1] - 1.0).abs() < 1e-4);
        }
    }

    #[test]
    fn marker_mappings_use_the_plus_one_only_for_outside_players() {
        // Occupant at (cx+2, cy+1, cz+3), S=4, jar origin (10,64,20): (10.5, 64.25, 20.75).
        let p = occupant_marker_pos([102.0, 41.0, -57.0], [100, 40, -60], [10, 64, 20], 4);
        assert!((p[0] - 10.5).abs() < 1e-9 && (p[1] - 64.25).abs() < 1e-9 && (p[2] - 20.75).abs() < 1e-9, "{p:?}");
        // Outside player at (11.5, 65, 21.5): d = (1.5, 1, 1.5) -> (cx+6, cy+1+4, cz+6).
        let q = outside_marker_pos([11.5, 65.0, 21.5], [10, 64, 20], [100, 40, -60], 4);
        assert!((q[0] - 106.0).abs() < 1e-9 && (q[1] - 45.0).abs() < 1e-9 && (q[2] + 54.0).abs() < 1e-9, "{q:?}");
        // The two mappings are inverse apart from the +1 floor offset.
        let back = occupant_marker_pos([q[0], q[1] - 1.0, q[2]], [100, 40, -60], [10, 64, 20], 4);
        assert!((back[0] - 11.5).abs() < 1e-9 && (back[1] - 65.0).abs() < 1e-9 && (back[2] - 21.5).abs() < 1e-9);
    }

    #[test]
    fn render_scale_is_clamped_to_the_client_limits() {
        assert_eq!(clamp_render_scale(1.0 / 32.0), 0.0625);
        assert_eq!(clamp_render_scale(32.0), 16.0);
        assert_eq!(clamp_render_scale(0.25), 0.25);
        assert_eq!(clamp_render_scale(f64::NAN), 1.0);
        assert_eq!(clamp_render_scale(f64::INFINITY), 1.0);
        assert_eq!(clamp_render_scale(-3.0), 0.0625);
    }

    #[test]
    fn skip_rules_and_floor_cells() {
        let a = JarAssembly::cuboid(2, 2, 1).unwrap();
        assert!(is_skipped_offset(&a, [0, 0, 0]));
        assert!(is_skipped_offset(&a, [1, 1, 0]));
        assert!(is_skipped_offset(&a, [0, -1, 0])); // support block under the cell
        assert!(!is_skipped_offset(&a, [0, -2, 0]));
        assert!(!is_skipped_offset(&a, [2, 0, 0]));
        // only the bottom row of cells has a floor sample; sorted by (y, z, x)
        assert_eq!(floor_cells(&a), vec![[0, 0, 0], [1, 0, 0]]);
    }

    fn flat_world() -> World {
        let mut w = World::new();
        for x in -6..=6 {
            for z in -6..=6 {
                w.insert([x, 63, z], STONE);
            }
        }
        w
    }

    #[test]
    fn job_draws_the_exposed_ground_and_skips_the_support_block() {
        let world = flat_world();
        let mut cache = OcclusionCache::default();
        let mut job = InteriorJob::new(params(3, 4096, false), None);
        run(&mut job, &world, &mut cache, 512);
        let out = job.finish();
        assert!(!out.unchanged && !out.truncated);
        assert!(out.blocks.iter().all(|b| b.d[1] == -1 && b.state == STONE));
        assert!(!out.blocks.iter().any(|b| b.d == [0, -1, 0]), "support block is the floor sample");
        // ground within the radius: lattice points (dx, dz) with dx^2 + 1 + dz^2 <= 9, minus the support
        let mut want = 0;
        for x in -3_i32..=3 {
            for z in -3_i32..=3 {
                if x * x + 1 + z * z <= 9 && (x, z) != (0, 0) {
                    want += 1;
                }
            }
        }
        assert_eq!(out.blocks.len(), want);
        assert_eq!(out.floor, vec![FloorSample { cell: [0, 0, 0], state: STONE }]);
        // nearest first
        assert_eq!(out.blocks.first().map(|b| b.d[0].abs() + b.d[2].abs()), Some(1));
    }

    #[test]
    fn job_is_resumable_in_small_units_with_the_same_result() {
        let world = flat_world();
        let mut cache = OcclusionCache::default();
        let mut big = InteriorJob::new(params(4, 4096, true), None);
        let reads_a = run(&mut big, &world, &mut cache, 100_000);
        let a = big.finish();
        let mut cache2 = OcclusionCache::default();
        let mut small = InteriorJob::new(params(4, 4096, true), None);
        let reads_b = run(&mut small, &world, &mut cache2, 7);
        let b = small.finish();
        assert_eq!(reads_a, reads_b);
        assert_eq!(a.blocks, b.blocks);
        assert_eq!(a.floor, b.floor);
        assert!(reads_a > 100);
    }

    #[test]
    fn rescan_of_an_unchanged_world_exits_after_the_reads() {
        let world = flat_world();
        let mut cache = OcclusionCache::default();
        let mut first = InteriorJob::new(params(3, 4096, true), None);
        run(&mut first, &world, &mut cache, 512);
        let first = first.finish();
        assert!(!first.unchanged);
        let mut again = InteriorJob::new(params(3, 4096, true), Some(Arc::clone(&first.states)));
        let reads = run(&mut again, &world, &mut cache, 512);
        assert!(again.is_unchanged());
        assert!(reads > 0);
        let out = again.finish();
        assert!(out.unchanged && out.blocks.is_empty() && out.floor.is_empty());
        // one changed block defeats the early exit
        let mut world2 = world.clone();
        world2.insert([1, 63, 0], GLASS);
        let mut third = InteriorJob::new(params(3, 4096, true), Some(Arc::clone(&first.states)));
        run(&mut third, &world2, &mut cache, 512);
        let third = third.finish();
        assert!(!third.unchanged);
        assert!(third.blocks.iter().any(|b| b.d == [1, -1, 0] && b.state == GLASS));
    }

    #[test]
    fn a_wall_hides_the_blocks_behind_it_only_with_occlusion() {
        let mut world = World::new();
        // A solid wall x = 3 (y 61..=67, z -6..=6) and a block right behind it.
        for y in 61..=67 {
            for z in -6..=6 {
                world.insert([3, y, z], STONE);
            }
        }
        world.insert([4, 64, 0], STONE);
        world.insert([2, 64, 0], STONE); // in front of the wall, visible
        let mut cache = OcclusionCache::default();
        let mut with = InteriorJob::new(params(6, 4096, true), None);
        run(&mut with, &world, &mut cache, 512);
        let with = with.finish();
        let mut without = InteriorJob::new(params(6, 4096, false), None);
        run(&mut without, &world, &mut cache, 512);
        let without = without.finish();
        let has = |o: &JobOutput, d: [i32; 3]| o.blocks.iter().any(|b| b.d == d);
        assert!(has(&with, [2, 0, 0]) && has(&without, [2, 0, 0]));
        assert!(!has(&with, [4, 0, 0]), "the block behind the wall must be culled");
        assert!(has(&without, [4, 0, 0]), "without occlusion only exposure counts");
        // a fully enclosed block is hidden either way
        let mut cube = World::new();
        for x in 4..=6 {
            for y in 64..=66 {
                for z in -1..=1 {
                    cube.insert([x, y, z], STONE);
                }
            }
        }
        let mut job = InteriorJob::new(params(8, 4096, false), None);
        run(&mut job, &cube, &mut cache, 512);
        assert!(!has(&job.finish(), [5, 1, 0]));
    }

    #[test]
    fn identical_grid_hits_the_occlusion_cache() {
        let world = flat_world();
        let mut cache = OcclusionCache::default();
        let mut a = InteriorJob::new(params(4, 4096, true), None);
        run(&mut a, &world, &mut cache, 512);
        assert!(!a.finish().cache_hit);
        assert_eq!(cache.len(), 1);
        let mut b = InteriorJob::new(params(4, 4096, true), None); // no `prev`: forced recompute
        run(&mut b, &world, &mut cache, 512);
        let b = b.finish();
        assert!(b.cache_hit);
        // a change of the grid (a new occluder) misses
        let mut world2 = world.clone();
        world2.insert([2, 64, 0], STONE);
        let mut c = InteriorJob::new(params(4, 4096, true), None);
        run(&mut c, &world2, &mut cache, 512);
        assert!(!c.finish().cache_hit);
    }

    #[test]
    fn cache_is_a_64_entry_lru() {
        let mut c = OcclusionCache::default();
        for k in 0..64u64 {
            c.put(k, k, Arc::new(vec![true]));
        }
        assert_eq!(c.len(), 64);
        assert!(c.get(0, 0).is_some()); // refreshes key 0
        c.put(100, 1, Arc::new(vec![false]));
        assert_eq!(c.len(), 64);
        assert!(c.get(1, 1).is_none(), "the least recently used entry is evicted");
        assert!(c.get(0, 0).is_some());
        assert!(c.get(0, 99).is_none(), "a different fingerprint is a miss");
        c.clear();
        assert!(c.is_empty());
    }

    #[test]
    fn cap_keeps_the_nearest_blocks() {
        let world = flat_world();
        let mut cache = OcclusionCache::default();
        let mut job = InteriorJob::new(params(5, 10, false), None);
        run(&mut job, &world, &mut cache, 512);
        let out = job.finish();
        assert_eq!(out.blocks.len(), 10);
        assert!(out.truncated);
        let far = out.blocks.iter().map(|b| b.d[0].pow(2) + b.d[2].pow(2)).max().unwrap();
        // ground columns by squared distance: 4 at 1, 4 at 2, then 2 of the 4 at 4
        assert!(far <= 4, "the nearest columns come first, got {far}");
        assert_eq!(out.blocks.iter().filter(|b| b.d[0].pow(2) + b.d[2].pow(2) <= 2).count(), 8);
    }

    #[test]
    fn nothing_is_read_outside_the_world_height() {
        let mut p = params(3, 4096, false);
        p.origin = [0, -64, 0];
        let mut job = InteriorJob::new(p, None);
        let mut cache = OcclusionCache::default();
        let mut min_seen = i32::MAX;
        while job.stage() == Stage::Read {
            job.read(512, &mut |pos| {
                min_seen = min_seen.min(pos[1]);
                0
            });
        }
        assert!(min_seen >= -64, "read at y={min_seen}");
        while !job.compute(&facts(), &mut cache, 64) {}
        // the floor sample below the world is air
        assert_eq!(job.finish().floor, vec![FloorSample { cell: [0, 0, 0], state: 0 }]);
    }

    #[test]
    fn chunk_coverage_includes_the_radius_box_plus_one_block() {
        let job = InteriorJob::new(params(12, 4096, true), None);
        let chunks = job.chunks();
        // origin (0, 64, 0), radius 12: blocks -13..=13 -> chunks -1..=0 on both axes
        assert_eq!(chunks.len(), 4);
        assert!(chunks.contains(&(-1, -1)) && chunks.contains(&(0, 0)));
        let mut p = params(12, 4096, true);
        p.origin = [8, 64, 8]; // blocks -5..=21 -> chunks -1..=1
        assert_eq!(InteriorJob::new(p, None).chunks().len(), 9);
    }

    #[test]
    fn disabled_cap_finishes_at_once() {
        let job = InteriorJob::new(params(3, 0, true), None);
        assert_eq!(job.stage(), Stage::Done);
    }

    #[test]
    fn occlusion_keys_differ_per_placement() {
        let a = JarAssembly::single();
        let k = |w: &str, o: [i32; 3], r: i32, s: i32| occlusion_key(w, o, r, s, &a);
        assert_eq!(k("w", [0, 0, 0], 12, 4), k("w", [0, 0, 0], 12, 4));
        assert_ne!(k("w", [0, 0, 0], 12, 4), k("w2", [0, 0, 0], 12, 4));
        assert_ne!(k("w", [0, 0, 0], 12, 4), k("w", [1, 0, 0], 12, 4));
        assert_ne!(k("w", [0, 0, 0], 12, 4), k("w", [0, 0, 0], 11, 4));
        assert_ne!(k("w", [0, 0, 0], 12, 4), k("w", [0, 0, 0], 12, 5));
        assert_ne!(k("w", [0, 0, 0], 12, 4), occlusion_key("w", [0, 0, 0], 12, 4, &JarAssembly::rectangle(2, 1).unwrap()));
    }
}
