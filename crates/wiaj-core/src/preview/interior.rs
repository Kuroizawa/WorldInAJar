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
//! * [`OcclusionCache`]: the 64-entry LRU of visibility results (§8.6 step 2);
//! * the **light** of the outside (plan 17): after the occluder grid the job reads the real
//!   block and sky light of every non-occluding position a drawn face can look into (next to a
//!   renderable block, plus the jar's own cells), see [`InteriorJob::read_light`] and
//!   [`OutsideLight`].

use std::collections::{HashMap, VecDeque};
use std::sync::Arc;

use crate::assembly::JarAssembly;
use crate::occlusion::{OccluderGrid, OcclusionJob, PreviewOcclusion};
use crate::preview::fluid_mesh::{self, FluidCell, FluidMode, FluidStyle, Quad};
use crate::preview::wire::Light;
use crate::snapshot::{AIR_STATE, StateFacts};

/// Smallest render scale of a scaled entity (the client's limit, `NVF:208`).
pub const MIN_RENDER_SCALE: f64 = 0.0625;
/// Largest render scale of a scaled entity.
pub const MAX_RENDER_SCALE: f64 = 16.0;
/// The floor display sits this far below the cell floor plane (`PS:43`): its top lies inside the
/// floor glass slab, just under the walking surface.
pub const FLOOR_BLOCK_DROP: f32 = 0.02;
/// Outward push of the black door-face backing of a sealed scene: just behind the portal drawn
/// on the same face (Java pushed a 0.99 thick cube by 0.55, `PS:42`).
pub const SEALED_BACKING_OUTWARD: f32 = 0.012;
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

/// A dense grid over the bounding box of an offset list: offset -> index in the list (plan 18
/// 3.2, the pair rule looks up the partner of a block in O(1)). About 62 KB at radius 12.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct OffsetIndex {
    min: [i32; 3],
    size: [i32; 3],
    /// `u32::MAX` = not sampled.
    idx: Vec<u32>,
}

impl OffsetIndex {
    /// Builds the index of `offsets` (empty for an empty list or a list too large to index).
    #[must_use]
    pub fn new(offsets: &[[i32; 3]]) -> Self {
        let Some(first) = offsets.first() else {
            return Self::default();
        };
        let (mut min, mut max) = (*first, *first);
        for o in offsets {
            min = [min[0].min(o[0]), min[1].min(o[1]), min[2].min(o[2])];
            max = [max[0].max(o[0]), max[1].max(o[1]), max[2].max(o[2])];
        }
        let size = [
            max[0].saturating_sub(min[0]).saturating_add(1),
            max[1].saturating_sub(min[1]).saturating_add(1),
            max[2].saturating_sub(min[2]).saturating_add(1),
        ];
        let cells = size
            .iter()
            .try_fold(1usize, |acc, &n| usize::try_from(n).ok().and_then(|n| acc.checked_mul(n)));
        let Some(cells) = cells.filter(|&c| c <= (1 << 24)) else {
            return Self::default();
        };
        let mut out = Self { min, size, idx: vec![u32::MAX; cells] };
        for (i, o) in offsets.iter().enumerate() {
            let (Some(slot), Ok(i)) = (out.slot(*o), u32::try_from(i)) else {
                continue;
            };
            if let Some(cell) = out.idx.get_mut(slot) {
                *cell = i;
            }
        }
        out
    }

    fn slot(&self, d: [i32; 3]) -> Option<usize> {
        let axis = |v: i32, min: i32, size: i32| -> Option<usize> {
            let rel = v.checked_sub(min)?;
            if rel < 0 || rel >= size {
                return None;
            }
            usize::try_from(rel).ok()
        };
        let [x, y, z] = d;
        let [mx, my, mz] = self.min;
        let [_, sy, sz] = self.size;
        let (ax, ay, az) = (axis(x, mx, self.size[0])?, axis(y, my, sy)?, axis(z, mz, sz)?);
        let (sy, sz) = (usize::try_from(sy).ok()?, usize::try_from(sz).ok()?);
        ax.checked_mul(sy)?.checked_add(ay)?.checked_mul(sz)?.checked_add(az)
    }

    /// The index of offset `d` in the list, `None` when `d` is not sampled.
    #[must_use]
    pub fn get(&self, d: [i32; 3]) -> Option<usize> {
        let v = *self.idx.get(self.slot(d)?)?;
        (v != u32::MAX).then(|| usize::try_from(v).ok()).flatten()
    }

    /// Whether the index holds nothing.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.idx.is_empty()
    }
}

/// Memo of [`outside_offsets`] per `(radius, width, height, depth)` (Java `outsideOffsets` map),
/// with the [`OffsetIndex`] of each list.
#[derive(Debug, Default)]
pub struct OffsetCache {
    map: HashMap<OffsetKey, Arc<[[i32; 3]]>>,
    index: HashMap<OffsetKey, Arc<OffsetIndex>>,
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

    /// The (memoized) index of the same offsets.
    pub fn index(&mut self, radius: i32, width: i32, height: i32, depth: i32) -> Arc<OffsetIndex> {
        let offsets = self.get(radius, width, height, depth);
        Arc::clone(
            self.index
                .entry((radius, width, height, depth))
                .or_insert_with(|| Arc::new(OffsetIndex::new(&offsets))),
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

/// `(translation, scale)` of an outside block at offset `d` (spec04 §11.3, margin model):
/// `translation = (dx*S - halfX, dy*S - halfY, dz*S - halfZ)`, `scale = (S, S, S)`; the drawn
/// box starts at `cell_min + d * S` and has edge `S`. Because the room floor is at local `y = 0`
/// (margin floor barrier at `y = -1`), the ground beside the jar (`dy = -1`) tops out flush with
/// the walking surface without any vertical lift.
#[must_use]
pub fn interior_block_transform(d: [i32; 3], s: i32, size: [i32; 3]) -> ([f32; 3], [f32; 3]) {
    let h = half_size(size);
    let t = |i: usize| -> f32 {
        let (di, hi) = (d.get(i).copied().unwrap_or(0), h.get(i).copied().unwrap_or(0.0));
        di.saturating_mul(s) as f32 - hi
    };
    let sc = s as f32;
    ([t(0), t(1), t(2)], [sc, sc, sc])
}

/// `(translation, scale)` of the floor display under assembly cell `cell` (spec04 §11.4, margin
/// model): `translation = (cellX*S - halfX, (cellY - 1)*S - 0.02 - halfY, cellZ*S - halfZ)`,
/// `scale = (S, S, S)`. It covers the whole cell so that it joins the outside ground drawn around
/// the jar without a gap.
#[must_use]
pub fn floor_transform(cell: [i32; 3], s: i32, size: [i32; 3]) -> ([f32; 3], [f32; 3]) {
    let h = half_size(size);
    let sc = s as f32;
    let y_cells = cell[1].saturating_sub(1).saturating_mul(s);
    (
        [
            cell[0].saturating_mul(s) as f32 - h[0],
            y_cells as f32 - FLOOR_BLOCK_DROP - h[1],
            cell[2].saturating_mul(s) as f32 - h[2],
        ],
        [sc, sc, sc],
    )
}

/// Plan 19 §2.8: how the outside world, sampled in the **outside frame** (offsets `d` from the
/// jar origin, outside assembly), is drawn in the **interior frame** of a turned jar.
///
/// A point `p` (outside blocks from the origin block corner) is drawn at `s · R⁻¹(p − Dw/2)`
/// relative to the interior centre ([`interior_center`]), `Dw` the size of the outside bounding
/// box; every display gets the quaternion of `R⁻¹` composed with its own. Cells of the outside
/// assembly map to cells of the interior assembly by `R⁻¹`.
#[derive(Clone, Debug, PartialEq)]
pub struct OutsideTurn {
    /// Interior → outside rotation `R` of the jar.
    pub rotation: crate::rotation::Rotation,
    /// The interior assembly (interior frame).
    pub interior: JarAssembly,
    /// The outside assembly (outside frame, `R` applied to `interior`).
    pub outside: JarAssembly,
}

impl OutsideTurn {
    /// The turn of `rec`.
    #[must_use]
    pub fn of_record(rec: &crate::record::JarRecord) -> Self {
        Self {
            rotation: rec.rotation(),
            interior: rec.interior_assembly().clone(),
            outside: rec.outside_assembly().clone(),
        }
    }

    /// The identity turn over `assembly` (an unturned jar: both frames coincide).
    #[must_use]
    pub fn identity(assembly: &JarAssembly) -> Self {
        Self {
            rotation: crate::rotation::Rotation::IDENTITY,
            interior: assembly.clone(),
            outside: assembly.clone(),
        }
    }

    /// Whether the frames coincide.
    #[must_use]
    pub const fn is_identity(&self) -> bool {
        self.rotation.is_identity()
    }

    /// Translation (relative to the interior centre) of outside point `p` (outside blocks from
    /// the origin block corner), at scale `s`.
    #[must_use]
    pub fn point(&self, p: [f64; 3], s: i32) -> [f32; 3] {
        let sf = f64::from(s);
        let o = &self.outside;
        let rel = [
            p[0] - f64::from(o.min_x()) - f64::from(o.width()) / 2.0,
            p[1] - f64::from(o.min_y()) - f64::from(o.height()) / 2.0,
            p[2] - f64::from(o.min_z()) - f64::from(o.depth()) / 2.0,
        ];
        let r = self.rotation.inverse().apply_vec3(rel);
        [(r[0] * sf) as f32, (r[1] * sf) as f32, (r[2] * sf) as f32]
    }

    /// `(translation, left rotation)` of a display whose box in the outside frame starts at
    /// `corner` (outside blocks from the origin corner) and whose own left rotation is `left`.
    #[must_use]
    pub fn display(&self, corner: [f64; 3], s: i32, left: [f32; 4]) -> ([f32; 3], [f32; 4]) {
        (self.point(corner, s), self.rotation.inverse().compose_quaternion(left))
    }

    /// The interior-assembly cell of outside-assembly cell `c`.
    #[must_use]
    pub fn interior_cell(&self, c: [i32; 3]) -> [i32; 3] {
        let r = self.rotation.inverse().apply_cell(&self.outside, crate::assembly::Cell::new(c[0], c[1], c[2]));
        [r.x, r.y, r.z]
    }

    /// The outside-assembly cell of interior-assembly cell `c`.
    #[must_use]
    pub fn outside_cell(&self, c: [i32; 3]) -> [i32; 3] {
        let r = self.rotation.apply_cell(&self.interior, crate::assembly::Cell::new(c[0], c[1], c[2]));
        [r.x, r.y, r.z]
    }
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

/// Thickness of a wall face (a glass cube flattened onto the inner face of the shell).
pub const FACE_THICKNESS: f32 = 0.004;
/// Scale of the nether portal across its plane's normal: the model is 4/16 thick, so the drawn
/// portal is 0.01 thick.
pub const PORTAL_SQUASH: f32 = 0.04;

impl Side {
    /// `(axis, towards +)` of the wall's outward normal.
    #[must_use]
    pub const fn axis(self) -> (usize, bool) {
        match self {
            Self::West => (0, false),
            Self::East => (0, true),
            Self::Down => (1, false),
            Self::Up => (1, true),
            Self::North => (2, false),
            Self::South => (2, true),
        }
    }
}

/// One rectangle of the shell's inner surface: the faces of barrier blocks that touch the air of
/// the room, in blocks relative to the minimum corner of assembly cell `(0, 0, 0)`.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct InnerFace {
    /// The wall it belongs to (the direction from the room to the barrier).
    pub side: Side,
    /// Coordinate of the plane along the wall's normal.
    pub plane: i32,
    /// `[from, to)` along the lower of the two other axes.
    pub a: [i32; 2],
    /// `[from, to)` along the higher of the two other axes.
    pub b: [i32; 2],
    /// Part of the door face of the door cell.
    pub door: bool,
    /// The assembly cell the rectangle belongs to.
    pub cell: [i32; 3],
}

/// The inner surface of the margin barrier shell of `assembly` at scale `s`, as non-overlapping
/// `s x s` rectangles (one per exposed cell face), sorted by wall, plane and position.
///
/// Every jar cell keeps its own face per wall (one glass each, never one glass stretched over
/// several cells). Because the room is the full union of cell boxes `[c*S, (c+1)*S)` and the
/// margin barrier sits directly outside exposed faces, the inner surface is exactly one `S x S`
/// rectangle per `(cell, side)` whose neighbour cell is absent, at plane `c*S` (negative face) or
/// `(c+1)*S` (positive face). Adjacent walls meet cleanly at the cell edges with no short joint
/// faces.
#[must_use]
pub fn inner_faces(assembly: &JarAssembly, s: i32, door: Option<([i32; 3], Side)>) -> Vec<InnerFace> {
    if s < 1 {
        return Vec::new();
    }
    let mut out: Vec<InnerFace> = Vec::new();
    for cell in assembly.cells() {
        let c = [cell.x, cell.y, cell.z];
        for side in Side::ORDER {
            let step = side.step();
            let nx = c[0].saturating_add(step[0]);
            let ny = c[1].saturating_add(step[1]);
            let nz = c[2].saturating_add(step[2]);
            if assembly.contains(nx, ny, nz) {
                continue;
            }
            let (ax, pos) = side.axis();
            let (ta, tb) = match ax {
                0 => (1, 2),
                1 => (0, 2),
                _ => (0, 1),
            };
            let plane_cell = c.get(ax).copied().unwrap_or(0).saturating_add(i32::from(pos));
            let ca = c.get(ta).copied().unwrap_or(0);
            let cb = c.get(tb).copied().unwrap_or(0);
            out.push(InnerFace {
                side,
                plane: plane_cell.saturating_mul(s),
                a: [ca.saturating_mul(s), ca.saturating_add(1).saturating_mul(s)],
                b: [cb.saturating_mul(s), cb.saturating_add(1).saturating_mul(s)],
                door: door.is_some_and(|(dc, ds)| dc == c && ds == side),
                cell: c,
            });
        }
    }
    out.sort_by_key(|f| (f.side, f.plane, f.a, f.b));
    out
}

/// `(translation, scale)` of the display of `face` (relative to the interior centre): a cube
/// flattened to [`FACE_THICKNESS`] whose face towards the room lies **on** the inner face of the
/// shell, pushed `outward` into the barrier. With `portal` the display is a nether portal
/// instead (its model fills `6/16 ..= 10/16` across its plane; squashed by [`PORTAL_SQUASH`]
/// and placed so that its front lies on the same plane).
#[must_use]
pub fn face_transform(face: &InnerFace, size: [i32; 3], portal: bool, outward: f32) -> ([f32; 3], [f32; 3]) {
    let half = half_size(size);
    let (ax, pos) = face.side.axis();
    let (ta, tb) = match ax {
        0 => (1, 2),
        1 => (0, 2),
        _ => (0, 1),
    };
    let p = face.plane as f32;
    let (thick, start) = if portal {
        // Model `lo ..= hi` scaled by the squash: front face on the plane.
        let (lo, hi) = (6.0 / 16.0 * PORTAL_SQUASH, 10.0 / 16.0 * PORTAL_SQUASH);
        (PORTAL_SQUASH, if pos { p - lo + outward } else { p - hi - outward })
    } else {
        (FACE_THICKNESS, if pos { p + outward } else { p - FACE_THICKNESS - outward })
    };
    let mut t = [0.0_f32; 3];
    let mut sc = [1.0_f32; 3];
    let mut set = |axis: usize, from: f32, len: f32| {
        if let (Some(tv), Some(sv), Some(h)) = (t.get_mut(axis), sc.get_mut(axis), half.get(axis)) {
            *tv = from - h;
            *sv = len;
        }
    };
    set(ax, start, thick);
    set(ta, face.a[0] as f32, face.a[1].saturating_sub(face.a[0]) as f32);
    set(tb, face.b[0] as f32, face.b[1].saturating_sub(face.b[0]) as f32);
    (t, sc)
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
/// `(cx + dx*S, cy + dy*S, cz + dz*S)` with `d = p - origin`. With the margin floor at local `-1`,
/// the walking surface is `cy`, matching `occupant_marker_pos` as an exact inverse.
#[must_use]
pub fn outside_marker_pos(p: [f64; 3], origin: [i32; 3], cell_min: [i32; 3], s: i32) -> [f64; 3] {
    let sf = f64::from(s.max(1));
    [
        f64::from(cell_min[0]) + (p[0] - f64::from(origin[0])) * sf,
        f64::from(cell_min[1]) + (p[1] - f64::from(origin[1])) * sf,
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
    /// `0` = an ordinary block; `1..=9` = a fluid stand-in of height `shape / 9` (plan 18,
    /// `preview.fluids.mode = "blocks"`).
    pub shape: u8,
}

impl OutsideSample {
    /// An ordinary block.
    #[must_use]
    pub const fn new(d: [i32; 3], state: u16) -> Self {
        Self { d, state, shape: 0 }
    }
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
    /// Read the real light of the outside (`preview.lighting.mode = "real"`, plan 17).
    pub light: bool,
    /// `preview.blocks.keep-pairs` (plan 18): promotion and stand-alone rewrite of pair halves.
    pub keep_pairs: bool,
    /// The index of `offsets` ([`OffsetCache::index`]); built by the job when `None` and needed.
    pub index: Option<Arc<OffsetIndex>>,
    /// How fluids are drawn (plan 18 §3.3, `[preview.fluids]`).
    pub fluids: FluidStyle,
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
    /// Reading the light of the outside from the host ([`InteriorJob::read_light`]).
    Light,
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
    /// The light of the outside, one byte ([`Light::to_byte`]) per entry (offsets, then floor
    /// cells) — meaningful at the positions of the light plan only — or `None` when it was not
    /// read (lighting not `real`, the chunks went away, an outside cache without light).
    pub light: Option<Arc<Vec<u8>>>,
    /// The light by position for the scene ([`OutsideLight`]); empty when `light` is `None`.
    pub outside_light: OutsideLight,
    /// Fluid quads (mode `quads`, plan 18), in offset blocks; their light is the **raw** light of
    /// the place each face looks into (the scene applies the lighting policy).
    pub quads: Vec<Quad>,
}

/// The light of the outside around a jar, by offset from the jar origin: only the non-occluding
/// positions a drawn face can look into are present (see [`InteriorJob::read_light`]).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct OutsideLight {
    map: HashMap<[i32; 3], Light>,
}

impl OutsideLight {
    /// Whether no light is known.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.map.is_empty()
    }

    /// Number of positions with a known light.
    #[must_use]
    pub fn len(&self) -> usize {
        self.map.len()
    }

    /// The light at offset `d` (a non-occluding position of the plan).
    #[must_use]
    pub fn at(&self, d: [i32; 3]) -> Option<Light> {
        self.map.get(&d).copied()
    }

    /// The light a block at `d` shows, as the client lights a face: the brightest (per
    /// component) of its own position (when not occluding) and its non-occluding neighbours.
    /// `None` when none of them is known.
    #[must_use]
    pub fn face(&self, d: [i32; 3]) -> Option<Light> {
        let mut best: Option<Light> = self.at(d);
        for n in NEIGHBOURS {
            let p = [d[0].saturating_add(n[0]), d[1].saturating_add(n[1]), d[2].saturating_add(n[2])];
            if let Some(l) = self.at(p) {
                best = Some(best.map_or(l, |b| b.max(l)));
            }
        }
        best
    }

    /// Inserts a known light (tests, the cache path).
    pub fn insert(&mut self, d: [i32; 3], light: Light) {
        self.map.insert(d, light);
    }
}

/// The six face neighbours.
const NEIGHBOURS: [[i32; 3]; 6] = [[1, 0, 0], [-1, 0, 0], [0, 1, 0], [0, -1, 0], [0, 0, 1], [0, 0, -1]];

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
    /// Only the block states (and the light) are wanted (the outside cache): the job ends after
    /// the read stage, or after the light stage when light is read.
    capture_only: bool,
    /// Entry indices whose light is wanted (computed from the grid, see [`Self::read_light`]).
    light_plan: Vec<u32>,
    /// Plan entries read so far.
    light_cursor: usize,
    /// One byte per entry; complete when `light_known`.
    light: Vec<u8>,
    /// The light of every plan entry is known (read live or loaded from the cache).
    light_known: bool,
    /// Stage after the light stage.
    after_light: Stage,
    /// Light reads performed (positions; two host calls each).
    light_reads: usize,
    /// No light is read (the area is not live and the cache had none, or the chunks went away).
    light_skip: bool,
    /// The floor states after the pair rule (`None`: as read).
    floor_states: Option<Vec<u16>>,
    /// Fluid cells met by the selection and whether their faces are drawn (mode `quads`).
    fluid_cells: Vec<(FluidCell, bool)>,
    /// The fluid quads.
    quads: Vec<Quad>,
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
            light_plan: Vec::new(),
            light_cursor: 0,
            light: Vec::new(),
            light_known: false,
            after_light: Stage::Select,
            light_reads: 0,
            light_skip: false,
            floor_states: None,
            fluid_cells: Vec::new(),
            quads: Vec::new(),
            p: params,
        }
    }

    /// A job that only **reads** the block states (offsets, then floor cells) and, with
    /// [`JobParams::light`], the light of the light plan, then ends: the capture of the outside
    /// cache. `prev` is the cached state list; a read equal to it ends with
    /// [`JobOutput::unchanged`] set (nothing to write).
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
        } else if self.capture_only && !self.p.light {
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
    ///
    /// `light` is the cached light of the same entries ([`JobOutput::light`]); without it the
    /// scene gets no real light (the policy's fallback) because the area cannot be read.
    pub fn load_states(&mut self, states: &[u16], light: Option<&[u8]>) -> bool {
        let total = self.total_entries();
        if self.stage != Stage::Read || self.cursor != 0 || !self.states.is_empty() || states.len() != total {
            return false;
        }
        self.states.extend_from_slice(states);
        self.cursor = total;
        match light {
            Some(l) if self.p.light && l.len() == total => {
                self.light = l.to_vec();
                self.light_known = true;
            }
            _ => {
                // Nothing to read the light from: the light stage is skipped.
                self.light_skip = true;
            }
        }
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
    /// Stops at [`Stage::Light`] (host reads, [`Self::read_light`]).
    pub fn compute(&mut self, facts: &StateFacts, cache: &mut OcclusionCache, units: usize) -> bool {
        let mut left = units.max(1);
        while left > 0 {
            match self.stage {
                Stage::Read | Stage::Light | Stage::Done => break,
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
        let next = if self.capture_only {
            Stage::Done
        } else if self.p.occlusion.is_some() {
            Stage::Trace
        } else {
            Stage::Select
        };
        self.grid = Some(grid);
        self.after_light = next;
        if self.p.light && !self.light_skip {
            self.plan_light();
            // Light loaded from the cache: the plan only names the positions.
            self.stage = if self.light_known { next } else { Stage::Light };
        } else {
            self.stage = next;
        }
    }

    /// Builds the light plan from the occluder grid: every non-occluding offset that is
    /// renderable itself or has a renderable face neighbour (a drawn face can look into it), and
    /// every cell of the jar (its glass in the real world: the light of the floor and the walls).
    fn plan_light(&mut self) {
        let Some(grid) = self.grid.as_ref() else {
            return;
        };
        let mut plan = Vec::new();
        for (i, d) in self.p.offsets.iter().enumerate() {
            let wy = self.p.origin[1].saturating_add(d[1]);
            if wy < self.p.min_y || wy >= self.p.max_y {
                continue;
            }
            let cell = is_cell(&self.p.assembly, *d);
            let wanted = cell
                || (!grid.occluding(d[0], d[1], d[2])
                    && (grid.renderable(d[0], d[1], d[2])
                        || NEIGHBOURS.iter().any(|n| grid.renderable(d[0] + n[0], d[1] + n[1], d[2] + n[2]))));
            if wanted && let Ok(i) = u32::try_from(i) {
                plan.push(i);
            }
        }
        self.light_plan = plan;
        if !self.light_known {
            self.light = vec![0; self.total_entries()];
        }
    }

    /// Number of positions the light stage reads (two host calls each); `0` before the plan.
    #[must_use]
    pub fn light_plan_len(&self) -> usize {
        self.light_plan.len()
    }

    /// Performs at most `max` light reads (positions; `read` returns block and sky light of a
    /// world position) of the light plan. Returns the number of positions read. The closure must
    /// not hold any lock; the caller checks that the area is still loaded.
    pub fn read_light(&mut self, max: usize, read: &mut dyn FnMut([i32; 3]) -> Light) -> usize {
        if self.stage != Stage::Light {
            return 0;
        }
        let mut made = 0usize;
        while self.light_cursor < self.light_plan.len() && made < max {
            let Some(&i) = self.light_plan.get(self.light_cursor) else {
                break;
            };
            self.light_cursor += 1;
            let Some(pos) = usize::try_from(i).ok().and_then(|i| self.position(i)) else {
                continue;
            };
            made += 1;
            let l = read(pos);
            if let Some(slot) = usize::try_from(i).ok().and_then(|i| self.light.get_mut(i)) {
                *slot = l.to_byte();
            }
        }
        self.light_reads = self.light_reads.saturating_add(made);
        if self.light_cursor >= self.light_plan.len() {
            self.light_known = true;
            self.stage = self.after_light;
        }
        made
    }

    /// The area cannot be read any more (its chunks went away): the job goes on without light.
    pub fn skip_light(&mut self) {
        if self.stage == Stage::Light {
            self.light_skip = true;
            self.light_known = false;
            self.light = Vec::new();
            self.stage = self.after_light;
        }
    }

    /// Light positions read so far.
    #[must_use]
    pub const fn light_reads(&self) -> usize {
        self.light_reads
    }

    /// Whether the light of the plan is known (complete).
    #[must_use]
    pub const fn light_known(&self) -> bool {
        self.light_known
    }

    /// The light bytes per entry when known ([`JobOutput::light`]).
    #[must_use]
    pub fn light_bytes(&self) -> Option<&[u8]> {
        (self.light_known && self.light.len() == self.total_entries()).then_some(self.light.as_slice())
    }

    fn outside_light(&self) -> OutsideLight {
        let mut out = OutsideLight::default();
        if !self.light_known {
            return out;
        }
        for &i in &self.light_plan {
            let Ok(i) = usize::try_from(i) else {
                continue;
            };
            let (Some(d), Some(&b)) = (self.p.offsets.get(i), self.light.get(i)) else {
                continue;
            };
            out.map.insert(*d, Light::from_byte(b));
        }
        out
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
        let pairs = self.pairs_wanted(facts);
        let visible = self.visible.clone();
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
            let shown = match visible.as_ref() {
                Some(v) => v.get(i).copied().unwrap_or(false) || (pairs && self.promoted(facts, d, state, v)),
                None => facts.is_renderable_interior(state) && self.exposed(d),
            };
            let mut sample = OutsideSample::new(d, state);
            if let Some((kind, level)) = facts.forms.fluid(state) {
                match self.p.fluids.mode {
                    FluidMode::Quads => self.fluid_cells.push((FluidCell { pos: d, kind, level }, shown)),
                    FluidMode::Blocks if facts.forms.fluid_only(state) => {
                        // A stand-in at the surface only: nothing of the same fluid above.
                        let above = self.state_at([d[0], d[1].saturating_add(1), d[2]]);
                        let covered = facts.forms.fluid(above).is_some_and(|(k, _)| k == kind);
                        match self.p.fluids.block(kind) {
                            Some(stand_in) if !covered => {
                                sample = OutsideSample { d, state: stand_in, shape: fluid_mesh::surface_height(level) };
                            }
                            _ => continue,
                        }
                    }
                    FluidMode::Blocks | FluidMode::Off => {}
                }
            }
            if facts.forms.fluid_only(state) && sample.shape == 0 {
                continue; // a fluid's own block draws nothing
            }
            if shown {
                self.blocks.push(sample);
                if self.blocks.len() >= self.p.max_blocks {
                    self.truncated = true;
                    self.select_cursor = total;
                    break;
                }
            }
        }
        if self.select_cursor >= total {
            self.mesh_fluids(facts);
            self.pair_rewrite(facts);
            self.stage = Stage::Done;
        }
    }

    /// The state read at offset `d`, air when `d` was not sampled.
    fn state_at(&mut self, d: [i32; 3]) -> u16 {
        if self.p.index.is_none() {
            self.p.index = Some(Arc::new(OffsetIndex::new(&self.p.offsets)));
        }
        self.p
            .index
            .as_ref()
            .and_then(|ix| ix.get(d))
            .map_or(AIR_STATE, |j| self.off_state(j))
    }

    /// Plan 18 §3.3: the quads of the fluid cells met by the selection (faces only for the cells
    /// drawn; hidden cells still count as fluid for their neighbours). Quads count against
    /// `max-blocks` like blocks and are kept first: the farthest blocks make room.
    fn mesh_fluids(&mut self, facts: &StateFacts) {
        if self.fluid_cells.is_empty() {
            return;
        }
        if self.p.index.is_none() {
            self.p.index = Some(Arc::new(OffsetIndex::new(&self.p.offsets)));
        }
        let cells: Vec<FluidCell> = self.fluid_cells.iter().map(|(c, _)| *c).collect();
        let emit: Vec<bool> = self.fluid_cells.iter().map(|(_, e)| *e).collect();
        let light = self.outside_light();
        let index = self.p.index.clone();
        let states = &self.states;
        let occluding = |p: [i32; 3]| {
            index
                .as_ref()
                .and_then(|ix| ix.get(p))
                .and_then(|j| states.get(j))
                .is_some_and(|&s| facts.is_occluding(s))
        };
        self.quads = fluid_mesh::mesh(&cells, &occluding, &|p, _| light.at(p), &|i| emit.get(i).copied().unwrap_or(false));
        self.fluid_cells = Vec::new();
        let max = self.p.max_blocks;
        if self.blocks.len().saturating_add(self.quads.len()) > max {
            self.truncated = true;
            if self.quads.len() >= max {
                self.quads.truncate(max);
                self.blocks.clear();
            } else {
                self.blocks.truncate(max.saturating_sub(self.quads.len()));
            }
        }
    }

    /// The pair rule is on and some state has a link: the offset index is wanted.
    fn pairs_wanted(&mut self, facts: &StateFacts) -> bool {
        if !self.p.keep_pairs || facts.forms.is_empty() {
            return false;
        }
        if self.p.index.is_none() {
            self.p.index = Some(Arc::new(OffsetIndex::new(&self.p.offsets)));
        }
        true
    }

    /// Plan 18 3.2 promotion: a pair half hidden by occlusion culling is drawn when its partner
    /// is visible (both halves of a double chest, door or bed look whole).
    fn promoted(&self, facts: &StateFacts, d: [i32; 3], state: u16, visible: &[bool]) -> bool {
        let Some((offset, _)) = facts.forms.link(state) else {
            return false;
        };
        if !facts.is_renderable_interior(state) {
            return false;
        }
        let partner = crate::preview::form::add(d, offset);
        let Some(j) = self.p.index.as_ref().and_then(|ix| ix.get(partner)) else {
            return false;
        };
        let b = self.off_state(j);
        facts.forms.mutual(offset, b) && facts.is_renderable_interior(b) && visible.get(j).copied().unwrap_or(false)
    }

    /// Plan 18 3.2 stand-alone rewrite, after the last block is selected: a selected half whose
    /// partner is not selected (cap, outside the offsets or the world height, a skipped offset)
    /// is drawn as its stand-alone state when the partner exists or cannot be known. The floor
    /// stands for one block: a linked floor state is always drawn stand-alone.
    fn pair_rewrite(&mut self, facts: &StateFacts) {
        if !self.pairs_wanted(facts) {
            return;
        }
        let selected: std::collections::HashSet<[i32; 3]> = self
            .blocks
            .iter()
            .filter(|b| facts.forms.link(b.state).is_some())
            .map(|b| b.d)
            .collect();
        if !selected.is_empty() {
            let index = self.p.index.clone();
            let mut rewrites: Vec<(usize, u16)> = Vec::new();
            for (k, b) in self.blocks.iter().enumerate() {
                let Some((offset, Some(alone))) = facts.forms.link(b.state) else {
                    continue;
                };
                let partner = crate::preview::form::add(b.d, offset);
                if selected.contains(&partner) {
                    continue; // the pair is whole
                }
                let j = index.as_ref().and_then(|ix| ix.get(partner));
                let known = j.filter(|&j| self.position(j).is_some());
                let cut = match known {
                    Some(j) => facts.forms.mutual(offset, self.off_state(j)),
                    None => true, // outside the radius or the world height: cannot be known
                };
                if cut {
                    rewrites.push((k, alone));
                }
            }
            for (k, alone) in rewrites {
                if let Some(b) = self.blocks.get_mut(k) {
                    b.state = alone;
                }
            }
        }
        let n = self.p.offsets.len();
        let floor: Vec<u16> = (0..self.floor_cells.len())
            .map(|i| {
                let s = self.off_state(n.saturating_add(i));
                match facts.forms.link(s) {
                    Some((_, Some(alone))) => alone,
                    _ => s,
                }
            })
            .collect();
        self.floor_states = Some(floor);
    }

    /// Test hook: a hand-made occlusion result (one bit per offset), used instead of the trace.
    #[cfg(test)]
    pub(crate) fn set_visible(&mut self, visible: Vec<bool>) {
        self.visible = Some(Arc::new(visible));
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
    pub fn finish(mut self) -> JobOutput {
        let n = self.p.offsets.len();
        let floor: Vec<FloorSample> = if self.unchanged {
            Vec::new()
        } else {
            self.floor_cells
                .iter()
                .enumerate()
                .map(|(i, c)| FloorSample {
                    cell: *c,
                    state: match self.floor_states.as_ref() {
                        Some(f) => f.get(i).copied().unwrap_or(AIR_STATE),
                        None => self.states.get(n.saturating_add(i)).copied().unwrap_or(AIR_STATE),
                    },
                })
                .collect()
        };
        let outside_light = if self.unchanged { OutsideLight::default() } else { self.outside_light() };
        let light = if self.light_known && self.light.len() == self.total_entries() {
            Some(Arc::new(std::mem::take(&mut self.light)))
        } else {
            None
        };
        JobOutput {
            quads: std::mem::take(&mut self.quads),
            light,
            outside_light,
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
            light: false,
            keep_pairs: true,
            index: None,
            fluids: FluidStyle::default(),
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

    /// Light of the light tests' world: sky 15 at y >= 64, block 7 in the column x == 2.
    fn light_at(p: [i32; 3]) -> Light {
        Light::new(if p[0] == 2 { 7 } else { 0 }, if p[1] >= 64 { 15 } else { 0 })
    }

    /// Runs a job to the end, light stage included; returns the light positions read.
    fn run_lit(job: &mut InteriorJob, world: &World, cache: &mut OcclusionCache) -> usize {
        let f = facts();
        while job.stage() == Stage::Read {
            job.read(READ_UNIT, &mut |p| world.get(&p).copied().unwrap_or(0));
        }
        let mut reads = 0usize;
        let mut guard = 0;
        loop {
            match job.stage() {
                Stage::Done => break,
                Stage::Light => reads += job.read_light(50, &mut light_at),
                _ => {
                    job.compute(&f, cache, 64);
                }
            }
            guard += 1;
            assert!(guard < 10_000, "job does not terminate");
        }
        reads
    }

    /// Ground of stone up to y 63 under a jar at (0, 64, 0), one stone block next to it.
    fn ground() -> World {
        let mut w = World::new();
        for x in -6..=6 {
            for z in -6..=6 {
                for y in 55..=63 {
                    w.insert([x, y, z], STONE);
                }
            }
        }
        w.insert([2, 64, 0], STONE);
        w
    }

    #[test]
    fn the_light_plan_reads_only_where_a_drawn_face_can_look() {
        let mut p = params(4, 4096, false);
        p.light = true;
        let mut job = InteriorJob::new(p.clone(), None);
        let mut cache = OcclusionCache::default();
        let reads = run_lit(&mut job, &ground(), &mut cache);
        assert_eq!(job.stage(), Stage::Done);
        assert!(job.light_known());
        assert_eq!(reads, job.light_plan_len());
        // Far fewer light reads than block reads: only the air touching the ground is read.
        assert!(reads * 4 < p.offsets.len(), "{reads} light reads for {} offsets", p.offsets.len());
        let out = job.finish();
        let light = &out.outside_light;
        assert_eq!(light.at([0, 0, 0]), Some(Light::new(0, 15)), "the jar cell");
        assert_eq!(light.at([1, 0, 0]), Some(Light::new(0, 15)), "air on the ground");
        assert_eq!(light.at([0, -2, 0]), None, "buried stone");
        assert_eq!(light.at([0, 3, 0]), None, "air touching nothing drawn");
        // A face is lit by its brightest non-occluding neighbour.
        assert_eq!(light.face([1, -1, 0]), Some(Light::new(0, 15)));
        assert_eq!(light.face([2, 0, 0]), Some(Light::new(7, 15)));
        assert_eq!(light.face([0, -3, 0]), None, "nothing known around a buried block");
        assert_eq!(out.light.as_ref().map(|l| l.len()), Some(p.offsets.len() + 1));
    }

    #[test]
    fn light_comes_from_the_cache_or_is_skipped_without_reads() {
        let mut p = params(4, 4096, false);
        p.light = true;
        let mut cache = OcclusionCache::default();
        let mut live = InteriorJob::new(p.clone(), None);
        run_lit(&mut live, &ground(), &mut cache);
        let live_out = live.finish();
        let states = live_out.states.as_ref().clone();
        let bytes = live_out.light.as_ref().map(|l| l.as_ref().clone());
        assert!(bytes.is_some());

        // Cached states and light: the same light, no light read.
        let mut cold = InteriorJob::new(p.clone(), None);
        assert!(cold.load_states(&states, bytes.as_deref()));
        assert_eq!(run_lit(&mut cold, &World::new(), &mut cache), 0);
        let cold_out = cold.finish();
        assert_eq!(cold_out.outside_light, live_out.outside_light);
        assert_eq!(cold_out.blocks, live_out.blocks);

        // Cached states without light (an old cache file): no light at all, still no reads.
        let mut dark = InteriorJob::new(p.clone(), None);
        assert!(dark.load_states(&states, None));
        assert_eq!(run_lit(&mut dark, &World::new(), &mut cache), 0);
        let dark_out = dark.finish();
        assert!(dark_out.outside_light.is_empty());
        assert!(dark_out.light.is_none());
        assert_eq!(dark_out.blocks, live_out.blocks);

        // The chunks went away during the light stage: the job ends without light.
        let mut cut = InteriorJob::new(p.clone(), None);
        let f = facts();
        while cut.stage() == Stage::Read {
            cut.read(READ_UNIT, &mut |q| ground().get(&q).copied().unwrap_or(0));
        }
        while cut.stage() != Stage::Light {
            cut.compute(&f, &mut cache, 64);
        }
        cut.read_light(3, &mut light_at);
        cut.skip_light();
        while !cut.compute(&f, &mut cache, 64) {}
        let cut_out = cut.finish();
        assert!(cut_out.outside_light.is_empty());
        assert_eq!(cut_out.blocks, live_out.blocks);
    }

    #[test]
    fn without_real_light_there_is_no_light_stage() {
        let p = params(4, 4096, false);
        let mut job = InteriorJob::new(p, None);
        let mut cache = OcclusionCache::default();
        assert_eq!(run_lit(&mut job, &ground(), &mut cache), 0);
        assert!(job.finish().outside_light.is_empty());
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
                    let want = f64::from(cell_min[i] + d[i] * s);
                    assert!((min - want).abs() < 1e-4, "s={s} d={d:?} axis {i}: {min}");
                }
            }
        }
        // Hand-computed: S=4, size 4, d=(2,0,-1) -> (2*4-2, 0-2, -4-2).
        assert_eq!(interior_block_transform([2, 0, -1], 4, [4, 4, 4]).0, [6.0, -2.0, -6.0]);
        // The top of the ground next to the jar (dy = -1) is the walking surface (cell y),
        // exactly where the feet of an outside player standing on it are drawn.
        let (t, sc) = interior_block_transform([3, -1, 0], 8, [8, 8, 8]);
        let top = interior_center([0, 40, 0], [8, 8, 8])[1] + f64::from(t[1]) + f64::from(sc[1]);
        assert!((top - 40.0).abs() < 1e-6);
        let feet = outside_marker_pos([13.5, 64.0, 20.5], [10, 64, 20], [0, 40, 0], 8);
        assert!((feet[1] - top).abs() < 1e-9);
    }

    #[test]
    fn floor_sits_just_below_the_walking_surface_and_covers_the_whole_cell() {
        let (t, sc) = floor_transform([1, 0, 0], 4, [8, 4, 4]);
        assert_eq!(sc, [4.0; 3]);
        // x = 1*4 - 4 = 0; y = (0-1)*4 - 0.02 - 2 = -6.02; z = 0 - 2
        assert!((t[0] - 0.0).abs() < 1e-6 && (t[1] + 6.02).abs() < 1e-5 && (t[2] + 2.0).abs() < 1e-6, "{t:?}");
    }

    #[test]
    fn a_single_cell_has_six_inner_faces_that_meet_only_at_their_edges() {
        let f = inner_faces(&JarAssembly::single(), 8, Some(([0, 0, 0], Side::South)));
        assert_eq!(f.len(), 6);
        for face in &f {
            // Every face spans the full cell box: 0 .. 8 in both directions.
            assert_eq!((face.a, face.b), ([0, 8], [0, 8]), "{face:?}");
            let (_, pos) = face.side.axis();
            assert_eq!(face.plane, if pos { 8 } else { 0 });
            assert_eq!(face.door, face.side == Side::South);
        }
        // The display: 8 x 8, flattened, its room-side face on the plane.
        let west = f.iter().find(|x| x.side == Side::West).unwrap();
        let (t, sc) = face_transform(west, [8, 8, 8], false, 0.0);
        assert!((t[0] + 4.0 + FACE_THICKNESS).abs() < 1e-6 && t[1] == -4.0 && t[2] == -4.0, "{t:?}");
        assert_eq!(sc, [FACE_THICKNESS, 8.0, 8.0]);
        let up = f.iter().find(|x| x.side == Side::Up).unwrap();
        let (t, sc) = face_transform(up, [8, 8, 8], false, 0.0);
        assert!((t[1] + 4.0 - 8.0).abs() < 1e-6, "{t:?}");
        assert_eq!(sc, [8.0, FACE_THICKNESS, 8.0]);
        // The portal's front lies on the same plane as a wall face would.
        let south = f.iter().find(|x| x.side == Side::South).unwrap();
        let (t, sc) = face_transform(south, [8, 8, 8], true, 0.0);
        assert!((t[2] + 4.0 + 6.0 / 16.0 * PORTAL_SQUASH - 8.0).abs() < 1e-6, "{t:?}");
        assert_eq!(sc, [8.0, 8.0, PORTAL_SQUASH]);
    }

    #[test]
    fn every_cell_of_a_combined_jar_keeps_its_own_face_per_wall() {
        // 2 x 1 along x, S = 8: room 16 x 8 x 8 -> 2 ends + 4 walls of each of the two cells.
        let a = JarAssembly::rectangle(2, 1).unwrap();
        let f = inner_faces(&a, 8, Some(([0, 0, 0], Side::South)));
        assert_eq!(f.len(), 10, "{f:?}");
        let area: i32 = f.iter().map(|x| (x.a[1] - x.a[0]) * (x.b[1] - x.b[0])).sum();
        assert_eq!(area, 2 * 64 + 4 * 16 * 8);
        // No face reaches into the other cell: the long walls end at the joint (x = 8).
        let north: Vec<[i32; 2]> = f.iter().filter(|x| x.side == Side::North).map(|x| x.a).collect();
        assert_eq!(north, vec![[0, 8], [8, 16]]);
        let door = f.iter().find(|x| x.door).unwrap();
        assert_eq!((door.side, door.plane, door.a, door.b), (Side::South, 8, [0, 8], [0, 8]));
    }

    #[test]
    fn an_l_shaped_jar_covers_the_joint_faces_without_overlap() {
        // Cells (0,0,0), (1,0,0), (0,0,1): inner surface area checked against a brute-force count
        // of room-to-non-room block faces.
        let parts = vec![
            crate::assembly::JarPart::new(0, 0, 0, 2, 1, 1).unwrap(),
            crate::assembly::JarPart::new(0, 0, 1, 1, 1, 1).unwrap(),
        ];
        let a = JarAssembly::new(parts).unwrap();
        let s = 5;
        let f = inner_faces(&a, s, None);
        let in_room = |x: i32, y: i32, z: i32| -> bool {
            a.contains(x.div_euclid(s), y.div_euclid(s), z.div_euclid(s))
        };
        let mut want = 0;
        for x in 0..2 * s {
            for y in 0..s {
                for z in 0..2 * s {
                    if !in_room(x, y, z) {
                        continue;
                    }
                    for d in [[1, 0, 0], [-1, 0, 0], [0, 1, 0], [0, -1, 0], [0, 0, 1], [0, 0, -1]] {
                        if !in_room(x + d[0], y + d[1], z + d[2]) {
                            want += 1;
                        }
                    }
                }
            }
        }
        let area: i32 = f.iter().map(|x| (x.a[1] - x.a[0]) * (x.b[1] - x.b[0])).sum();
        assert_eq!(area, want);
        assert_eq!(f.len(), 14);
        assert_eq!(area, 14 * s * s);
    }

    #[test]
    fn marker_mappings_are_exact_inverses() {
        // Occupant at (cx+2, cy+1, cz+3), S=4, jar origin (10,64,20): (10.5, 64.25, 20.75).
        let p = occupant_marker_pos([102.0, 41.0, -57.0], [100, 40, -60], [10, 64, 20], 4);
        assert!((p[0] - 10.5).abs() < 1e-9 && (p[1] - 64.25).abs() < 1e-9 && (p[2] - 20.75).abs() < 1e-9, "{p:?}");
        // Outside player at (11.5, 65, 21.5): d = (1.5, 1, 1.5) -> (cx+6, cy+4, cz+6).
        let q = outside_marker_pos([11.5, 65.0, 21.5], [10, 64, 20], [100, 40, -60], 4);
        assert!((q[0] - 106.0).abs() < 1e-9 && (q[1] - 44.0).abs() < 1e-9 && (q[2] + 54.0).abs() < 1e-9, "{q:?}");
        // The two mappings are exact inverses (no +1 floor offset).
        let back = occupant_marker_pos(q, [100, 40, -60], [10, 64, 20], 4);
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

    // --- plan 18: the pair rule -----------------------------------------------------------------

    const LEFT: u16 = 10;
    const RIGHT: u16 = 11;
    const SINGLE: u16 = 12;

    /// A chest-like pair along +x: `LEFT` at `p`, `RIGHT` at `p + x`, both stand alone as `SINGLE`.
    fn pair_facts() -> StateFacts {
        use crate::preview::form::Form;
        let mut f = facts();
        for s in [LEFT, RIGHT, SINGLE] {
            f.record_preview(s, false, false);
            f.record_renderable_interior(s, true);
        }
        let form = |o: [i8; 3]| Form { link: Some((o, Some(SINGLE))), ..Form::default() };
        f.forms.record(LEFT, form([1, 0, 0]), false);
        f.forms.record(RIGHT, form([-1, 0, 0]), false);
        f
    }

    fn run_with(job: &mut InteriorJob, world: &World, f: &StateFacts) {
        let mut cache = OcclusionCache::default();
        while job.stage() == Stage::Read {
            job.read(READ_UNIT, &mut |p| world.get(&p).copied().unwrap_or(0));
        }
        let mut guard = 0;
        while !job.compute(f, &mut cache, 64) {
            guard += 1;
            assert!(guard < 10_000, "job does not terminate");
        }
    }

    fn state_at(out: &JobOutput, d: [i32; 3]) -> Option<u16> {
        out.blocks.iter().find(|b| b.d == d).map(|b| b.state)
    }

    /// The jar sits at `[0, 64, 0]`; offsets are relative to it.
    fn at(d: [i32; 3]) -> [i32; 3] {
        [d[0], d[1] + 64, d[2]]
    }

    #[test]
    fn offset_index_maps_every_offset_and_nothing_else() {
        let offsets = outside_offsets(4, 2, 1, 3);
        let ix = OffsetIndex::new(&offsets);
        for (i, o) in offsets.iter().enumerate() {
            assert_eq!(ix.get(*o), Some(i));
        }
        assert_eq!(ix.get([100, 0, 0]), None);
        assert_eq!(ix.get([-4, -4, -4]), None, "a corner of the box beyond the rounded radius");
        assert!(OffsetIndex::new(&[]).is_empty());
        let mut cache = OffsetCache::default();
        assert!(Arc::ptr_eq(&cache.index(4, 2, 1, 3), &cache.index(4, 2, 1, 3)));
    }

    #[test]
    fn a_pair_half_hidden_by_occlusion_is_promoted() {
        let f = pair_facts();
        let (l, r) = ([2, 1, 0], [3, 1, 0]);
        let world: World = [(at(l), LEFT), (at(r), RIGHT)].into_iter().collect();
        for keep in [true, false] {
            let mut p = params(4, 4096, true);
            p.keep_pairs = keep;
            let ix = OffsetIndex::new(&p.offsets);
            let mut visible = vec![false; p.offsets.len()];
            if let Some(i) = ix.get(l) {
                visible[i] = true; // the hand-made result: only the left half is seen
            }
            let mut job = InteriorJob::new(p, None);
            job.set_visible(visible);
            run_with(&mut job, &world, &f);
            let out = job.finish();
            assert_eq!(state_at(&out, l), Some(LEFT), "keep={keep}");
            if keep {
                assert_eq!(state_at(&out, r), Some(RIGHT), "the hidden half is drawn, as the pair");
                assert_eq!(out.blocks.len(), 2);
            } else {
                assert_eq!(state_at(&out, r), None, "keep-pairs off: today's behaviour");
                assert_eq!(out.blocks.len(), 1);
            }
        }
    }

    /// The layout of the bot scenario `preview_states_interior`: the lower half of a door is
    /// walled in on every side but its top (the upper half); the real occlusion trace hides it,
    /// the promotion draws it. A gold block walled in the same way stays hidden.
    #[test]
    fn a_walled_in_door_half_is_hidden_by_the_trace_and_promoted() {
        const LOWER: u16 = 20;
        const UPPER: u16 = 21;
        const GOLD: u16 = 3;
        use crate::preview::form::Form;
        let mut f = facts();
        for s in [LOWER, UPPER] {
            f.record_preview(s, false, false);
            f.record_renderable_interior(s, true);
        }
        f.record_preview(GOLD, true, true);
        f.record_renderable_interior(GOLD, true);
        f.forms.record(LOWER, Form { link: Some(([0, 1, 0], None)), ..Form::default() }, false);
        f.forms.record(UPPER, Form { link: Some(([0, -1, 0], None)), ..Form::default() }, false);
        let mut world = World::new();
        for x in -7..=7 {
            for z in -7..=7 {
                world.insert(at([x, -1, z]), STONE);
            }
        }
        world.insert(at([3, 0, 0]), LOWER);
        world.insert(at([3, 1, 0]), UPPER);
        world.insert(at([3, 0, 3]), GOLD);
        for c in [[3, 0, 0], [3, 0, 3]] {
            for n in [[-1, 0, 0], [1, 0, 0], [0, 0, -1], [0, 0, 1]] {
                world.insert(at([c[0] + n[0], 0, c[2] + n[2]]), STONE);
            }
        }
        for keep in [true, false] {
            let mut p = params(6, 4096, true);
            p.keep_pairs = keep;
            let mut job = InteriorJob::new(p, None);
            run_with(&mut job, &world, &f);
            let out = job.finish();
            assert_eq!(state_at(&out, [3, 1, 0]), Some(UPPER), "keep={keep}");
            assert_eq!(state_at(&out, [3, 0, 3]), None, "the walled-in gold block is culled");
            let lower = state_at(&out, [3, 0, 0]);
            assert_eq!(lower, keep.then_some(LOWER), "keep={keep}");
        }
    }

    #[test]
    fn fluids_outside_are_quads_stand_ins_or_nothing() {
        use crate::preview::fluid_mesh::QuadFace;
        use crate::preview::form::{FluidKind, Form};
        const WATER: u16 = 30;
        const STAND_IN: u16 = 40;
        let mut f = facts();
        f.record_preview(WATER, false, true);
        f.record_renderable_interior(WATER, true);
        f.forms.record(WATER, Form { fluid: Some((FluidKind::Water, 0)), fluid_only: true, ..Form::default() }, false);
        // A 2x2 pond at y = -1 in a stone ground, next to the jar.
        let mut world = World::new();
        for x in -4..=4 {
            for z in -4..=4 {
                world.insert(at([x, -1, z]), STONE);
                world.insert(at([x, -2, z]), STONE);
            }
        }
        for (x, z) in [(1, 0), (2, 0), (1, 1), (2, 1)] {
            world.insert(at([x, -1, z]), WATER);
        }
        let run_mode = |mode: FluidMode, occlusion: bool| {
            let mut p = params(4, 4096, occlusion);
            p.fluids = FluidStyle { mode, water_block: Some(STAND_IN), lava_block: None };
            let mut job = InteriorJob::new(p, None);
            run_with(&mut job, &world, &f);
            job.finish()
        };
        for occlusion in [false, true] {
            let out = run_mode(FluidMode::Quads, occlusion);
            assert!(!out.blocks.iter().any(|b| b.state == WATER), "occlusion={occlusion}");
            let tops: Vec<&Quad> = out.quads.iter().filter(|q| q.face == QuadFace::Up).collect();
            assert_eq!(tops.len(), 1, "occlusion={occlusion}: {:?}", out.quads);
            assert_eq!(tops[0].size, [2.0, 2.0]);
            assert!((tops[0].corner[1] - (-1.0 + 8.0 / 9.0)).abs() < 1e-5);
            assert_eq!(out.quads.len(), 1, "sides against stone are not drawn");
        }
        let out = run_mode(FluidMode::Blocks, true);
        assert!(out.quads.is_empty());
        let stand: Vec<&OutsideSample> = out.blocks.iter().filter(|b| b.state == STAND_IN).collect();
        assert_eq!(stand.len(), 4);
        assert!(stand.iter().all(|b| b.shape == 8));
        let out = run_mode(FluidMode::Off, true);
        assert!(out.quads.is_empty());
        assert!(!out.blocks.iter().any(|b| b.state == WATER || b.state == STAND_IN));
        // The cap: quads count like blocks; a cap that reaches the pond keeps its quad and drops
        // the farthest block for it.
        let full = run_mode(FluidMode::Quads, false).blocks.len();
        let mut met = false;
        for cap in 1..=full + 1 {
            let mut p = params(4, cap, false);
            p.fluids = FluidStyle { mode: FluidMode::Quads, water_block: None, lava_block: None };
            let mut job = InteriorJob::new(p, None);
            run_with(&mut job, &world, &f);
            let out = job.finish();
            assert!(out.blocks.len() + out.quads.len() <= cap, "cap {cap}");
            if out.quads.len() == 1 && out.truncated {
                met = true;
                assert_eq!(out.blocks.len(), cap - 1);
            }
        }
        assert!(met);
    }

    #[test]
    fn a_pair_cut_by_the_interior_cap_is_drawn_alone() {
        let f = pair_facts();
        let (l, r) = ([1, 0, 0], [2, 0, 0]);
        let world: World = [(at(l), LEFT), (at(r), RIGHT)].into_iter().collect();
        let mut job = InteriorJob::new(params(4, 1, false), None);
        run_with(&mut job, &world, &f);
        let out = job.finish();
        assert!(out.truncated);
        assert_eq!(out.blocks, vec![OutsideSample::new(l, SINGLE)]);
        // Without the cap both are drawn as they are.
        let mut job = InteriorJob::new(params(4, 4096, false), None);
        run_with(&mut job, &world, &f);
        let out = job.finish();
        assert_eq!((state_at(&out, l), state_at(&out, r)), (Some(LEFT), Some(RIGHT)));
        // keep-pairs off: the cut half stays a half.
        let mut p = params(4, 1, false);
        p.keep_pairs = false;
        let mut job = InteriorJob::new(p, None);
        run_with(&mut job, &world, &f);
        assert_eq!(job.finish().blocks, vec![OutsideSample::new(l, LEFT)]);
    }

    #[test]
    fn a_pair_at_the_radius_edge_is_drawn_alone_and_a_lone_half_as_it_is() {
        let f = pair_facts();
        // radius 3: [3, 0, 0] is sampled, [4, 0, 0] is not.
        let edge = [3, 0, 0];
        // A lone left half whose partner position holds stone (inside the radius).
        let lone = [0, 0, -2];
        let world: World =
            [(at(edge), LEFT), (at([4, 0, 0]), RIGHT), (at(lone), LEFT), (at([1, 0, -2]), STONE)].into_iter().collect();
        let mut job = InteriorJob::new(params(3, 4096, false), None);
        run_with(&mut job, &world, &f);
        let out = job.finish();
        assert_eq!(state_at(&out, [4, 0, 0]), None);
        assert_eq!(state_at(&out, edge), Some(SINGLE), "partner beyond the radius cannot be known");
        assert_eq!(state_at(&out, lone), Some(LEFT), "no partner in the world: drawn as the world has it");
    }

    #[test]
    fn a_pair_half_under_the_jar_is_a_stand_alone_floor() {
        let f = pair_facts();
        // The support block [0, -1, 0] is the left half; its partner [1, -1, 0] is an ordinary
        // outside block.
        let world: World = [(at([0, -1, 0]), LEFT), (at([1, -1, 0]), RIGHT)].into_iter().collect();
        let mut job = InteriorJob::new(params(3, 4096, false), None);
        run_with(&mut job, &world, &f);
        let out = job.finish();
        assert_eq!(out.floor, vec![FloorSample { cell: [0, 0, 0], state: SINGLE }]);
        assert_eq!(state_at(&out, [1, -1, 0]), Some(SINGLE), "its partner is a skipped offset");
        // The states list (the next job's early-exit baseline) keeps the world's states.
        assert!(out.states.contains(&LEFT));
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
