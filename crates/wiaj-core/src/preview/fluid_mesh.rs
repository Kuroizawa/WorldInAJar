//! Fluids as flat translucent quads (plan 18 §3.3): the faces of a body of water or lava that can
//! be seen, merged into rectangles of at most 16x16 blocks.
//!
//! Nothing on the client draws the water texture outside chunk meshing (`water`, `lava` and
//! `bubble_column` have empty block models), so the previews imitate a fluid with the coloured
//! background rectangle of a text display: one display per merged rectangle.
//!
//! * a fluid cell has the height `n / 9` with `n = 8 - level` for levels 0..=7, `8` for falling
//!   fluid (level >= 8) and `9` when the cell above holds the same fluid (vanilla
//!   `FlowingFluid.getOwnHeight`, `FluidRenderer` draws a full cell under a fluid);
//! * top face: when the cell above is neither the same fluid nor occluding, at `y + n / 9`;
//! * side faces: toward a horizontal neighbour that is not occluding and whose height `m` (0 when
//!   it is not the same fluid) is lower: the strip from `m / 9` to `n / 9`, moved
//!   [`SIDE_INSET`] into the cell so it never shares a plane with a glass wall;
//! * no bottom face and no inner face (seen from below or from inside, the water is not drawn);
//! * a neighbour that is not in the cell list counts as air (a body cut by the sampled volume
//!   gets a face at the cut).
//!
//! Faces of the same plane, height range, fluid and light are merged greedily, first along a
//! row, then across rows.

use std::collections::{BTreeMap, HashMap};

use crate::preview::form::FluidKind;
use crate::preview::wire::Light;

pub use crate::config::FluidMode;

/// How one job draws fluids (`[preview.fluids]` with the stand-in blocks resolved).
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct FluidStyle {
    /// Mode.
    pub mode: FluidMode,
    /// Stand-in state of water in mode `blocks` (`None` hides water).
    pub water_block: Option<u16>,
    /// Stand-in state of lava in mode `blocks` (`None` hides lava).
    pub lava_block: Option<u16>,
}

impl Default for FluidStyle {
    fn default() -> Self {
        Self {
            mode: FluidMode::Quads,
            water_block: None,
            lava_block: None,
        }
    }
}

impl FluidStyle {
    /// The stand-in block of `kind` (mode `blocks`).
    #[must_use]
    pub const fn block(&self, kind: FluidKind) -> Option<u16> {
        match kind {
            FluidKind::Water => self.water_block,
            FluidKind::Lava => self.lava_block,
        }
    }
}

/// Height in ninths of a fluid cell of `level` with nothing of the same fluid above it
/// (`8 - level`, falling fluid 8): the y scale of a stand-in block is `n / 9`.
#[must_use]
pub const fn surface_height(level: u8) -> u8 {
    if level >= 8 { 8 } else { 8 - level }
}

/// The light a face of `fluid` shows given the light `l` of the place it looks into: lava glows
/// (block light 15, plan 18 §3.3); `None` (no override) stays `None`.
#[must_use]
pub fn fluid_light(l: Option<Light>, fluid: FluidKind) -> Option<Light> {
    match fluid {
        FluidKind::Lava => l.map(|l| Light::new(15, l.sky)),
        FluidKind::Water => l,
    }
}

/// Side faces are moved this far (in blocks) into their cell.
pub const SIDE_INSET: f32 = 0.001;
/// Largest edge of a merged rectangle, in blocks.
pub const MAX_QUAD: i32 = 16;

/// One fluid cell of the input.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct FluidCell {
    /// Block position (any integer frame: snapshot-local or offset from the jar).
    pub pos: [i32; 3],
    /// Fluid.
    pub kind: FluidKind,
    /// Level (`0` = source or a wet block, `1..=7` flowing, `>= 8` falling).
    pub level: u8,
}

/// The direction a quad faces (its visible side).
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum QuadFace {
    /// `+y`.
    Up,
    /// `-z`.
    North,
    /// `+z`.
    South,
    /// `-x`.
    West,
    /// `+x`.
    East,
}

impl QuadFace {
    /// The four side faces with their outward step.
    pub const SIDES: [(Self, [i32; 3]); 4] = [
        (Self::North, [0, 0, -1]),
        (Self::South, [0, 0, 1]),
        (Self::West, [-1, 0, 0]),
        (Self::East, [1, 0, 0]),
    ];

    /// The neighbour step the face looks into.
    #[must_use]
    pub const fn step(self) -> [i32; 3] {
        match self {
            Self::Up => [0, 1, 0],
            Self::North => [0, 0, -1],
            Self::South => [0, 0, 1],
            Self::West => [-1, 0, 0],
            Self::East => [1, 0, 0],
        }
    }

    /// Short name (bot assertions, logs).
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Up => "up",
            Self::North => "north",
            Self::South => "south",
            Self::West => "west",
            Self::East => "east",
        }
    }

    /// Vanilla face shading of the client's flat lighting (`CardinalLighting.DEFAULT`): up 1.0,
    /// north / south 0.8, west / east 0.6. `FluidRenderer` multiplies the side colour by these.
    #[must_use]
    pub const fn shade(self) -> f32 {
        match self {
            Self::Up => 1.0,
            Self::North | Self::South => 0.8,
            Self::West | Self::East => 0.6,
        }
    }
}

/// A merged rectangle of fluid surface, in blocks of the input frame.
///
/// `corner` is the lower-left corner **as seen from the side the quad faces**; the rectangle
/// extends `size[0]` to the viewer's right and `size[1]` up (for [`QuadFace::Up`]: away from the
/// viewer standing south of it, toward `-z`).
#[derive(Copy, Clone, Debug, PartialEq)]
pub struct Quad {
    /// Facing.
    pub face: QuadFace,
    /// Lower-left corner (see above).
    pub corner: [f32; 3],
    /// Width (to the right) and height (up), in blocks.
    pub size: [f32; 2],
    /// Fluid.
    pub fluid: FluidKind,
    /// Light of the face (the brightness override), `None` = the client's light.
    pub light: Option<Light>,
}

/// The identity of a quad in a scene (geometry and fluid): a quad whose key is unchanged is
/// updated in place (light), a new key is removed and spawned.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct QuadKey {
    /// Facing.
    pub face: QuadFace,
    /// Corner in 1/9000 block (exact for the ninths and the side inset).
    pub corner: [i64; 3],
    /// Size in 1/9000 block.
    pub size: [i64; 2],
    /// Water (`false`) or lava (`true`).
    pub lava: bool,
}

/// `v` in 1/9000 block (all coordinates of the mesh are multiples of 1/9 or 1/1000).
fn fixed(v: f32) -> i64 {
    (f64::from(v) * 9000.0).round() as i64
}

impl Quad {
    /// The scene key of the quad.
    #[must_use]
    pub fn key(&self) -> QuadKey {
        QuadKey {
            face: self.face,
            corner: [fixed(self.corner[0]), fixed(self.corner[1]), fixed(self.corner[2])],
            size: [fixed(self.size[0]), fixed(self.size[1])],
            lava: self.fluid == FluidKind::Lava,
        }
    }
}

/// Top faces grouped by `(lava, light byte, plane in ninths)`: their cells `(x, z)`.
type TopGroups = BTreeMap<(bool, Option<u8>, i64), Vec<(i32, i32)>>;
/// Side faces grouped by `(face, lava, light byte, plane)`: their strips `(u, y, m, n)`.
type SideGroups = BTreeMap<(QuadFace, bool, Option<u8>, i32), Vec<(i32, i32, i32, i32)>>;
/// Runs along a face by `(u0, width)`: `(low, high, rows)` in ninths.
type Runs = BTreeMap<(i32, i32), Vec<(i64, i64, i32)>>;

/// Height of a cell in ninths ignoring the cell above (`8 - level`, falling fluid 8).
const fn own_height(level: u8) -> i32 {
    surface_height(level) as i32
}

/// Builds the quads of `cells`.
///
/// * `occluding(p)`: the block at `p` hides a face toward it (a full opaque cube);
/// * `light(p, fluid)`: the light a face of `fluid` looking into `p` shows (already the final
///   override; lava glows);
/// * `emit(i)`: whether the faces of `cells[i]` are drawn (the interior preview leaves out cells
///   the occlusion trace hides; their neighbours still see them as fluid).
///
/// Units: one per cell. Quads come in a stable order (face, plane, rows).
pub fn mesh(
    cells: &[FluidCell],
    occluding: &dyn Fn([i32; 3]) -> bool,
    light: &dyn Fn([i32; 3], FluidKind) -> Option<Light>,
    emit: &dyn Fn(usize) -> bool,
) -> Vec<Quad> {
    let by_pos: HashMap<[i32; 3], (FluidKind, u8)> = cells.iter().map(|c| (c.pos, (c.kind, c.level))).collect();
    let same_above = |p: [i32; 3], kind: FluidKind| -> bool {
        by_pos
            .get(&[p[0], p[1].saturating_add(1), p[2]])
            .is_some_and(|(k, _)| *k == kind)
    };
    let height = |p: [i32; 3], kind: FluidKind, level: u8| -> i32 {
        if same_above(p, kind) { 9 } else { own_height(level) }
    };

    // Up faces: plane key (fluid, light, y * 9 + n) -> cells (x, z).
    let mut tops = TopGroups::new();
    // Side faces: (face, fluid, light, plane coordinate) -> strips (u, y, m, n).
    let mut sides = SideGroups::new();

    for (i, c) in cells.iter().enumerate() {
        if !emit(i) {
            continue;
        }
        let lava = c.kind == FluidKind::Lava;
        let n = height(c.pos, c.kind, c.level);
        let [x, y, z] = c.pos;
        let up = [x, y.saturating_add(1), z];
        if !same_above(c.pos, c.kind) && !occluding(up) {
            let plane = i64::from(y) * 9 + i64::from(n);
            tops.entry((lava, light(up, c.kind).map(Light::to_byte), plane)).or_default().push((x, z));
        }
        for (face, step) in QuadFace::SIDES {
            let np = [x.saturating_add(step[0]), y, z.saturating_add(step[2])];
            if occluding(np) {
                continue;
            }
            let m = match by_pos.get(&np) {
                Some(&(k, level)) if k == c.kind => height(np, k, level),
                _ => 0,
            };
            if m >= n {
                continue;
            }
            // u runs along the face, to the viewer's right; the plane is the cell's own face.
            let (plane, u) = match face {
                QuadFace::North => (z, -x),
                QuadFace::South => (z, x),
                QuadFace::West => (x, z),
                QuadFace::East => (x, -z),
                QuadFace::Up => continue,
            };
            sides.entry((face, lava, light(np, c.kind).map(Light::to_byte), plane)).or_default().push((u, y, m, n));
        }
    }

    let mut out = Vec::new();
    for ((lava, l, plane), cells) in tops {
        let l = l.map(Light::from_byte);
        let fluid = if lava { FluidKind::Lava } else { FluidKind::Water };
        let h = plane as f32 / 9.0;
        for (x0, z0, w, d) in rectangles(&cells) {
            // Seen from the south looking north: right = +x, up = -z; lower-left = (x0, h, z0 + d).
            out.push(Quad {
                face: QuadFace::Up,
                corner: [x0 as f32, h, z0.saturating_add(d) as f32],
                size: [w as f32, d as f32],
                fluid,
                light: l,
            });
        }
    }
    for ((face, lava, l, plane), strips) in sides {
        let l = l.map(Light::from_byte);
        let fluid = if lava { FluidKind::Lava } else { FluidKind::Water };
        for (u0, w, y_lo, y_hi) in strip_rectangles(&strips) {
            out.push(side_quad(face, plane, u0, w, y_lo, y_hi, fluid, l));
        }
    }
    out
}

/// A side quad: `u0..u0 + w` along the face (viewer's right), `y_lo..y_hi` in ninths.
#[allow(clippy::too_many_arguments)]
fn side_quad(face: QuadFace, plane: i32, u0: i32, w: i32, y_lo: i64, y_hi: i64, fluid: FluidKind, light: Option<Light>) -> Quad {
    let y = y_lo as f32 / 9.0;
    let h = (y_hi - y_lo) as f32 / 9.0;
    let p = plane as f32;
    let corner = match face {
        // facing -z, right = -x: lower-left at the largest x; plane = cell's z, face at z.
        QuadFace::North => [(-u0) as f32 + 1.0, y, p + SIDE_INSET],
        // facing +z, right = +x: face at z + 1.
        QuadFace::South => [u0 as f32, y, p + 1.0 - SIDE_INSET],
        // facing -x, right = +z.
        QuadFace::West => [p + SIDE_INSET, y, u0 as f32],
        // facing +x, right = -z: lower-left at the largest z.
        QuadFace::East => [p + 1.0 - SIDE_INSET, y, (-u0) as f32 + 1.0],
        QuadFace::Up => [0.0, y, 0.0],
    };
    Quad { face, corner, size: [w as f32, h], fluid, light }
}

/// Greedy rectangles over a set of grid cells `(a, b)`: each rectangle `(a0, b0, wa, wb)` grows
/// along `a` first, then along `b`, both at most [`MAX_QUAD`].
fn rectangles(cells: &[(i32, i32)]) -> Vec<(i32, i32, i32, i32)> {
    let mut left: std::collections::BTreeSet<(i32, i32)> = cells.iter().map(|&(a, b)| (b, a)).collect();
    let mut out = Vec::new();
    while let Some(&(b0, a0)) = left.iter().next() {
        let mut wa = 1;
        while wa < MAX_QUAD && left.contains(&(b0, a0.saturating_add(wa))) {
            wa += 1;
        }
        let mut wb = 1;
        'grow: while wb < MAX_QUAD {
            for k in 0..wa {
                if !left.contains(&(b0.saturating_add(wb), a0.saturating_add(k))) {
                    break 'grow;
                }
            }
            wb += 1;
        }
        for j in 0..wb {
            for k in 0..wa {
                left.remove(&(b0.saturating_add(j), a0.saturating_add(k)));
            }
        }
        out.push((a0, b0, wa, wb));
    }
    out
}

/// Merges side strips `(u, y, m, n)` (cell `u` along the face, block row `y`, from `m/9` to
/// `n/9`): first into runs along `u` with the same row and range, then runs stacked exactly on
/// each other (the lower one reaching the top of its block, the upper one starting at its
/// bottom) into taller rectangles. Returns `(u0, width, y_lo, y_hi)` with heights in ninths.
fn strip_rectangles(strips: &[(i32, i32, i32, i32)]) -> Vec<(i32, i32, i64, i64)> {
    // Runs along u.
    let mut rows: BTreeMap<(i32, i32, i32), Vec<i32>> = BTreeMap::new();
    for &(u, y, m, n) in strips {
        rows.entry((y, m, n)).or_default().push(u);
    }
    // (u0, w) -> runs (y_lo, y_hi, rows) in ninths, sorted by y_lo
    let mut runs = Runs::new();
    for ((y, m, n), mut us) in rows {
        us.sort_unstable();
        us.dedup();
        let mut k = 0;
        while let Some(&start) = us.get(k) {
            let mut w = 1;
            while w < MAX_QUAD && us.get(k.saturating_add(usize::try_from(w).unwrap_or(0))) == Some(&start.saturating_add(w)) {
                w += 1;
            }
            k = k.saturating_add(usize::try_from(w).unwrap_or(1));
            let lo = i64::from(y) * 9 + i64::from(m);
            let hi = i64::from(y) * 9 + i64::from(n);
            runs.entry((start, w)).or_default().push((lo, hi, 1));
        }
    }
    let mut out = Vec::new();
    for ((u0, w), mut list) in runs {
        list.sort_unstable();
        let mut merged: Vec<(i64, i64, i32)> = Vec::new();
        for r in list {
            match merged.last_mut() {
                // Stacked exactly and still at most MAX_QUAD blocks tall.
                Some(last) if last.1 == r.0 && last.2.saturating_add(r.2) <= MAX_QUAD => {
                    last.1 = r.1;
                    last.2 = last.2.saturating_add(r.2);
                }
                _ => merged.push(r),
            }
        }
        out.extend(merged.into_iter().map(|(lo, hi, _)| (u0, w, lo, hi)));
    }
    out
}

/// AARRGGBB colour of a face: the configured colour with the RGB channels darkened by the face
/// shade ([`QuadFace::shade`]); alpha unchanged.
#[must_use]
pub fn shaded_argb(argb: u32, face: QuadFace) -> u32 {
    let s = face.shade();
    let ch = |shift: u32| -> u32 {
        let c = (argb >> shift) & 0xFF;
        ((c as f32 * s).round() as u32).min(255) << shift
    };
    (argb & 0xFF00_0000) | ch(16) | ch(8) | ch(0)
}

/// Parses an `AARRGGBB` (or `RRGGBB`, alpha FF) hex colour.
#[must_use]
pub fn parse_argb(s: &str) -> Option<u32> {
    let t = s.trim().trim_start_matches('#');
    let v = u32::from_str_radix(t, 16).ok()?;
    match t.len() {
        8 => Some(v),
        6 => Some(0xFF00_0000 | v),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn water(pos: [i32; 3], level: u8) -> FluidCell {
        FluidCell { pos, kind: FluidKind::Water, level }
    }

    fn run(cells: &[FluidCell], solid: &[[i32; 3]]) -> Vec<Quad> {
        mesh(cells, &|p| solid.contains(&p), &|_, _| None, &|_| true)
    }

    fn count(q: &[Quad], face: QuadFace) -> usize {
        q.iter().filter(|q| q.face == face).count()
    }

    fn approx(a: f32, b: f32) -> bool {
        (a - b).abs() < 1e-5
    }

    #[test]
    fn levels_give_the_vanilla_heights() {
        for level in 0..=15u8 {
            let q = run(&[water([0, 0, 0], level)], &[]);
            let top = q.iter().find(|q| q.face == QuadFace::Up).copied();
            let n = if level >= 8 { 8 } else { 8 - i32::from(level) };
            let top = top.unwrap_or_else(|| panic!("level {level}: no top"));
            assert!(approx(top.corner[1], n as f32 / 9.0), "level {level}");
            assert_eq!(count(&q, QuadFace::North) + count(&q, QuadFace::South), 2);
            for s in q.iter().filter(|q| q.face != QuadFace::Up) {
                assert!(approx(s.size[1], n as f32 / 9.0));
                assert!(approx(s.corner[1], 0.0));
            }
        }
    }

    #[test]
    fn a_covered_or_submerged_cell_has_no_top_and_is_full_height() {
        // stone above: no top face; sides still 8/9.
        let q = run(&[water([0, 0, 0], 0)], &[[0, 1, 0]]);
        assert_eq!(count(&q, QuadFace::Up), 0);
        assert!(q.iter().all(|q| approx(q.size[1], 8.0 / 9.0)));
        // water above: the lower cell is full height and its sides merge with the upper one.
        let q = run(&[water([0, 0, 0], 0), water([0, 1, 0], 0)], &[]);
        assert_eq!(count(&q, QuadFace::Up), 1);
        assert_eq!(q.len(), 5);
        for s in q.iter().filter(|q| q.face != QuadFace::Up) {
            assert!(approx(s.size[1], 1.0 + 8.0 / 9.0), "{s:?}");
        }
    }

    #[test]
    fn falling_water_is_level_eight_height() {
        let q = run(&[water([0, 0, 0], 8)], &[]);
        assert!(q.iter().any(|q| q.face == QuadFace::Up && approx(q.corner[1], 8.0 / 9.0)));
    }

    #[test]
    fn a_16x16_pond_is_one_top_quad() {
        let mut cells = Vec::new();
        let mut solid = Vec::new();
        for x in 0..16 {
            for z in 0..16 {
                cells.push(water([x, 0, z], 0));
            }
        }
        for x in -1..=16 {
            for z in -1..=16 {
                if !(0..16).contains(&x) || !(0..16).contains(&z) {
                    solid.push([x, 0, z]);
                }
            }
        }
        let q = run(&cells, &solid);
        assert_eq!(q.len(), 1);
        let top = q.first().copied().unwrap_or_else(|| panic!("no quad"));
        assert_eq!(top.face, QuadFace::Up);
        assert_eq!(top.size, [16.0, 16.0]);
        // lower-left seen from the south: (0, 8/9, 16)
        assert!(approx(top.corner[0], 0.0) && approx(top.corner[1], 8.0 / 9.0) && approx(top.corner[2], 16.0));
    }

    #[test]
    fn a_3x3x3_body_in_the_open_is_one_top_and_four_sides() {
        let mut cells = Vec::new();
        for x in 0..3 {
            for y in 0..3 {
                for z in 0..3 {
                    cells.push(water([x, y, z], 0));
                }
            }
        }
        let q = run(&cells, &[]);
        assert_eq!(q.len(), 5, "{q:#?}");
        assert_eq!(count(&q, QuadFace::Up), 1);
        for f in [QuadFace::North, QuadFace::South, QuadFace::West, QuadFace::East] {
            let s: Vec<&Quad> = q.iter().filter(|q| q.face == f).collect();
            assert_eq!(s.len(), 1, "{f:?}");
            let s = s[0];
            assert_eq!(s.size[0], 3.0);
            assert!(approx(s.size[1], 2.0 + 8.0 / 9.0));
            assert!(approx(s.corner[1], 0.0));
        }
        // Corners: north face at z = 0 + inset, lower-left at x = 3 (viewer's left looking south).
        let north = q.iter().find(|q| q.face == QuadFace::North).copied();
        let north = north.unwrap_or_else(|| panic!("no north"));
        assert!(approx(north.corner[0], 3.0) && approx(north.corner[2], SIDE_INSET));
        let east = q.iter().find(|q| q.face == QuadFace::East).copied().unwrap_or_else(|| panic!("no east"));
        assert!(approx(east.corner[0], 3.0 - SIDE_INSET) && approx(east.corner[2], 3.0));
        let west = q.iter().find(|q| q.face == QuadFace::West).copied().unwrap_or_else(|| panic!("no west"));
        assert!(approx(west.corner[0], SIDE_INSET) && approx(west.corner[2], 0.0));
        let south = q.iter().find(|q| q.face == QuadFace::South).copied().unwrap_or_else(|| panic!("no south"));
        assert!(approx(south.corner[0], 0.0) && approx(south.corner[2], 3.0 - SIDE_INSET));
    }

    #[test]
    fn a_body_behind_glass_keeps_its_sides_just_inside() {
        // Glass does not occlude: the side toward it is drawn, 0.001 inside the cell.
        let q = run(&[water([0, 0, 0], 0)], &[]);
        let west = q.iter().find(|q| q.face == QuadFace::West).copied().unwrap_or_else(|| panic!("no west"));
        assert!(approx(west.corner[0], 0.001));
        assert!(west.corner[0] > 0.0);
    }

    #[test]
    fn a_step_between_two_levels_gives_the_strip_between_them() {
        // source (8/9) next to level 4 (4/9) on +x
        let q = run(&[water([0, 0, 0], 0), water([1, 0, 0], 4)], &[]);
        let east: Vec<&Quad> = q.iter().filter(|q| q.face == QuadFace::East).collect();
        // the source's east face toward the lower cell: 4/9 .. 8/9; the low cell's east face 0..4/9
        assert_eq!(east.len(), 2);
        assert!(east.iter().any(|q| approx(q.corner[1], 4.0 / 9.0) && approx(q.size[1], 4.0 / 9.0) && approx(q.corner[0], 1.0 - SIDE_INSET)));
        assert!(east.iter().any(|q| approx(q.corner[1], 0.0) && approx(q.size[1], 4.0 / 9.0) && approx(q.corner[0], 2.0 - SIDE_INSET)));
        // the low cell has no west face toward the higher one
        let west: Vec<&Quad> = q.iter().filter(|q| q.face == QuadFace::West).collect();
        assert_eq!(west.len(), 1);
        assert!(approx(west[0].corner[0], SIDE_INSET));
        // two tops at their own heights
        assert_eq!(count(&q, QuadFace::Up), 2);
    }

    #[test]
    fn a_waterlogged_slab_joins_the_mesh() {
        // A waterlogged block is water level 0 for the mesh: a 2x1 strip has one top quad.
        let q = run(&[water([0, 0, 0], 0), water([1, 0, 0], 0)], &[]);
        assert_eq!(count(&q, QuadFace::Up), 1);
        assert_eq!(q.iter().find(|q| q.face == QuadFace::Up).map(|q| q.size), Some([2.0, 1.0]));
    }

    #[test]
    fn a_17x1_run_splits_in_two() {
        let cells: Vec<FluidCell> = (0..17).map(|x| water([x, 0, 0], 0)).collect();
        let q = run(&cells, &[]);
        let tops: Vec<&Quad> = q.iter().filter(|q| q.face == QuadFace::Up).collect();
        assert_eq!(tops.len(), 2);
        let mut widths: Vec<f32> = tops.iter().map(|q| q.size[0]).collect();
        widths.sort_by(f32::total_cmp);
        assert_eq!(widths, vec![1.0, 16.0]);
        assert_eq!(count(&q, QuadFace::North), 2);
    }

    #[test]
    fn water_next_to_lava_draws_both_faces_and_light_splits() {
        let cells = [water([0, 0, 0], 0), FluidCell { pos: [1, 0, 0], kind: FluidKind::Lava, level: 0 }];
        let q = run(&cells, &[]);
        assert!(q.iter().any(|q| q.face == QuadFace::East && q.fluid == FluidKind::Water && approx(q.corner[0], 1.0 - SIDE_INSET)));
        assert!(q.iter().any(|q| q.face == QuadFace::West && q.fluid == FluidKind::Lava && approx(q.corner[0], 1.0 + SIDE_INSET)));
        // Different light values are not merged.
        let cells: Vec<FluidCell> = (0..4).map(|x| water([x, 0, 0], 0)).collect();
        let q = mesh(&cells, &|_| false, &|p, _| Some(Light::new(if p[0] < 2 { 0 } else { 15 }, 15)), &|_| true);
        assert_eq!(count(&q, QuadFace::Up), 2);
    }

    #[test]
    fn emit_leaves_out_hidden_cells_but_they_still_count_as_fluid() {
        let cells = [water([0, 0, 0], 0), water([1, 0, 0], 0)];
        let q = mesh(&cells, &|_| false, &|_, _| None, &|i| i == 0);
        // only cell 0: top, north, south, west; no east face toward the hidden water
        assert_eq!(q.len(), 4);
        assert_eq!(count(&q, QuadFace::East), 0);
    }

    #[test]
    fn keys_are_stable_and_distinguish_geometry() {
        let a = run(&[water([0, 0, 0], 0)], &[]);
        let b = run(&[water([0, 0, 0], 0)], &[]);
        assert_eq!(a.iter().map(Quad::key).collect::<Vec<_>>(), b.iter().map(Quad::key).collect::<Vec<_>>());
        let c = run(&[water([0, 0, 0], 1)], &[]);
        assert_ne!(a.iter().map(Quad::key).collect::<Vec<_>>(), c.iter().map(Quad::key).collect::<Vec<_>>());
    }

    #[test]
    fn colours_parse_and_shade_like_the_client() {
        assert_eq!(parse_argb("B42C529E"), Some(0xB42C_529E));
        assert_eq!(parse_argb("#2C529E"), Some(0xFF2C_529E));
        assert_eq!(parse_argb("nope"), None);
        assert_eq!(parse_argb("12345"), None);
        assert_eq!(shaded_argb(0xB42C_529E, QuadFace::Up), 0xB42C_529E);
        // 0x2C = 44 * 0.8 = 35.2 -> 35 (0x23); 0x52 = 82 -> 65.6 -> 66 (0x42); 0x9E = 158 -> 126.4 -> 126 (0x7E)
        assert_eq!(shaded_argb(0xB42C_529E, QuadFace::North), 0xB423_427E);
        // * 0.6: 26.4 -> 26 (0x1A), 49.2 -> 49 (0x31), 94.8 -> 95 (0x5F)
        assert_eq!(shaded_argb(0xB42C_529E, QuadFace::East), 0xB41A_315F);
    }
}
