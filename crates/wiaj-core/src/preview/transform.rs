//! Display transforms of the exterior preview (spec04 §11.1, §11.2) and the portal side test.
//!
//! Java: `PreviewService.spawnExteriorBlocks`, `portalTransformation`, `onPortalSide`,
//! `PreviewServiceTest`. All matrices the plugin builds are `translation x axis-aligned scale`, so a
//! transform is just `(translation, scale)`; both rotations stay identity.

use crate::face::Face;
use crate::preview::fluid_mesh::{Quad, QuadFace};
use crate::preview::sample::Sample;
use crate::record::JarRecord;

/// Inset of the miniature from the jar's glass (`PS:986`, `epsilon = 0.0005f`). Java shrank every
/// cube by this on each side, which left a `2e` gap between neighbouring cubes (dark lines across
/// the miniature); the port shrinks the grid as a whole instead (plan 17, see
/// [`exterior_block_transform`]), so the inset stays only at the glass.
pub const EXTERIOR_EPSILON: f32 = 0.0005;
/// Distance of the portal plane from the door tile origin before the viewer-specific inset
/// (`PS:1010`, `0.501f`).
pub const PORTAL_PLANE_OFFSET: f32 = 0.501;
/// Portal inset for viewers on the door side (`FRONT_PORTAL_INWARD`).
pub const FRONT_PORTAL_INWARD: f32 = 0.2;
/// Portal inset for viewers not on the door side (`BACK_PORTAL_INWARD`, negative = pushed out).
pub const BACK_PORTAL_INWARD: f32 = -0.1;
/// A viewer must be this far in front of the door plane to count as "door side"
/// (`PORTAL_SIDE_SWITCH_OFFSET`).
pub const PORTAL_SIDE_SWITCH_OFFSET: f64 = 0.1;

/// Entity position of every miniature block display of a jar: `(jx + 0.5, jy, jz + 0.5)`
/// (spec04 §11.1; `jar` is the jar's outside origin block).
#[must_use]
pub fn exterior_origin(jar: &JarRecord) -> [f64; 3] {
    let o = jar.outside_origin();
    [f64::from(o[0]) + 0.5, f64::from(o[1]), f64::from(o[2]) + 0.5]
}

/// Entity position of the portal-face display: the raw jar origin block corner (`PS:996`).
#[must_use]
pub fn portal_origin(jar: &JarRecord) -> [f64; 3] {
    let o = jar.outside_origin();
    [f64::from(o[0]), f64::from(o[1]), f64::from(o[2])]
}

/// Start of grid line `i` along one axis of the miniature, relative to the jar part's corner:
/// `e + i * unit'` with `unit' = (1 - 2e) / scale`. One block of the jar holds `scale` cubes that
/// span `[e, 1 - e]`; a combined jar keeps the same step, so each further part drifts by `2e`
/// (at most `(2n - 1) e` = 0.0085 block short of the far glass for the largest jar, n = 9).
fn grid_line(i: i32, scale: i32) -> f32 {
    let e = EXTERIOR_EPSILON;
    let unit = (1.0_f32 - 2.0 * e) / scale.max(1) as f32;
    e + i as f32 * unit
}

/// `(translation, scale)` of one miniature block, relative to [`exterior_origin`].
///
/// The grid is shrunk as a whole, not each cube (plan 17, a deviation from Java `PS:986`):
/// cube `x` spans grid lines `x .. x + 1` ([`grid_line`]), so neighbours share their faces exactly
/// and the inset `e` stays only between the miniature and the jar's glass. Both ends of a cube
/// come from the same expression (`edge = next line - this line`, in `f32`), so rounding cannot
/// open a gap wider than one ulp (about `6e-8` block). Coincident faces of two neighbours point in
/// opposite directions, so back-face culling draws one of them: no z-fighting (translucent cubes
/// show their inner faces as before).
#[must_use]
pub fn exterior_block_transform(sample: &Sample, scale: i32) -> ([f32; 3], [f32; 3]) {
    let [x, y, z] = sample.local;
    let (x0, y0, z0) = (grid_line(x, scale), grid_line(y, scale), grid_line(z, scale));
    let (x1, y1, z1) = (
        grid_line(x.saturating_add(1), scale),
        grid_line(y.saturating_add(1), scale),
        grid_line(z.saturating_add(1), scale),
    );
    let translation = [-0.5_f32 + x0, y0, -0.5_f32 + z0];
    // A fluid stand-in (plan 18, mode `blocks`) is squashed to the fluid height, bottom kept.
    let sy = if sample.shape == 0 { y1 - y0 } else { (y1 - y0) * f32::from(sample.shape.min(9)) / 9.0 };
    (translation, [x1 - x0, sy, z1 - z0])
}

/// Size of one interior block in the miniature (`unit'` of [`grid_line`]).
#[must_use]
pub fn exterior_unit(scale: i32) -> f64 {
    f64::from(1.0_f32 - 2.0 * EXTERIOR_EPSILON) / f64::from(scale.max(1))
}

/// Translation (relative to [`exterior_origin`]) of the point `p` of the interior block at
/// `local` (block-local, `0..1` spans the block): the mapping of the block's own display, for the
/// content displays of plan 18 §3.6.2.
#[must_use]
pub fn exterior_point(local: [i32; 3], p: [f64; 3], scale: i32) -> [f32; 3] {
    let e = f64::from(EXTERIOR_EPSILON);
    let u = exterior_unit(scale);
    let at = |i: usize, base: f64| {
        let l = f64::from(local.get(i).copied().unwrap_or(0));
        (base + e + (l + p.get(i).copied().unwrap_or(0.0)) * u) as f32
    };
    [at(0, -0.5), at(1, 0.0), at(2, -0.5)]
}

/// Plan 19 §2.8: the miniature of a jar turned by `R` about the centre of its footprint.
///
/// The miniature is built in the interior frame (translations relative to [`exterior_origin`],
/// spanning the interior assembly's bounding box); a turned jar maps every point `p` to
/// `Cw + R(p + h − Ci) − h` (`h = (½, 0, ½)` the offset of [`exterior_origin`] from the origin
/// block corner, `Ci`/`Cw` the centres of the interior/outside bounding boxes in outside blocks),
/// and every display's left rotation is composed with the quaternion of `R`. Quarter turns swap
/// and negate (no `sin`/`cos`), and the identity returns its input bit for bit.
#[derive(Copy, Clone, Debug, PartialEq)]
pub struct MiniatureTurn {
    /// Interior → outside rotation.
    pub rotation: crate::rotation::Rotation,
    /// Centre of the interior assembly's bounding box, in outside blocks from the origin corner.
    pub interior_center: [f64; 3],
    /// Centre of the outside assembly's bounding box, in outside blocks from the origin corner.
    pub outside_center: [f64; 3],
}

impl MiniatureTurn {
    /// The turn of `jar`'s miniature.
    #[must_use]
    pub fn of_record(jar: &JarRecord) -> Self {
        let centre = |a: &crate::assembly::JarAssembly| {
            [
                f64::from(a.min_x()) + f64::from(a.width()) / 2.0,
                f64::from(a.min_y()) + f64::from(a.height()) / 2.0,
                f64::from(a.min_z()) + f64::from(a.depth()) / 2.0,
            ]
        };
        Self {
            rotation: jar.rotation(),
            interior_center: centre(jar.interior_assembly()),
            outside_center: centre(jar.outside_assembly()),
        }
    }

    /// The identity turn (an unturned jar).
    #[must_use]
    pub const fn identity() -> Self {
        Self {
            rotation: crate::rotation::Rotation::IDENTITY,
            interior_center: [0.0; 3],
            outside_center: [0.0; 3],
        }
    }

    /// Maps a translation `p` (relative to [`exterior_origin`]) of the unturned miniature.
    #[must_use]
    pub fn point(&self, p: [f32; 3]) -> [f32; 3] {
        if self.rotation.is_identity() {
            return p;
        }
        let rel = [
            f64::from(p[0]) + 0.5 - self.interior_center[0],
            f64::from(p[1]) - self.interior_center[1],
            f64::from(p[2]) + 0.5 - self.interior_center[2],
        ];
        let r = self.rotation.apply_vec3(rel);
        [
            (self.outside_center[0] + r[0] - 0.5) as f32,
            (self.outside_center[1] + r[1]) as f32,
            (self.outside_center[2] + r[2] - 0.5) as f32,
        ]
    }

    /// `(translation, left rotation)` of a display whose unturned translation is `t` and left
    /// rotation `left`: the image of `t`, and `quaternion(R) · left`.
    #[must_use]
    pub fn display(&self, t: [f32; 3], left: [f32; 4]) -> ([f32; 3], [f32; 4]) {
        (self.point(t), self.rotation.compose_quaternion(left))
    }
}

/// `sin(pi/4)`.
const S45: f32 = std::f32::consts::FRAC_1_SQRT_2;

/// Left rotation `(x, y, z, w)` of a quad facing `face` (plan 18 §3.3): the background of a text
/// display faces local `+z`, so South is the identity, North `R_y(180)`, East `R_y(90)`, West
/// `R_y(-90)`, Up `R_x(-90)`.
#[must_use]
pub const fn quad_rotation(face: QuadFace) -> [f32; 4] {
    match face {
        QuadFace::South => [0.0, 0.0, 0.0, 1.0],
        QuadFace::North => [0.0, 1.0, 0.0, 0.0],
        QuadFace::East => [0.0, S45, 0.0, S45],
        QuadFace::West => [0.0, -S45, 0.0, S45],
        QuadFace::Up => [-S45, 0.0, 0.0, S45],
    }
}

/// The rotated local `+x` axis of a quad facing `face` (the viewer's right).
#[must_use]
pub const fn quad_right(face: QuadFace) -> [f32; 3] {
    match face {
        QuadFace::South | QuadFace::Up => [1.0, 0.0, 0.0],
        QuadFace::North => [-1.0, 0.0, 0.0],
        QuadFace::East => [0.0, 0.0, -1.0],
        QuadFace::West => [0.0, 0.0, 1.0],
    }
}

/// `(translation, left rotation, scale)` of the text display of `quad`, for a preview whose
/// block-to-display mapping is `map` (a point in blocks of the source frame to a point relative to
/// the entity position) with `u` display units per source block. The background rectangle of the
/// text `" "` spans local `x in [-0.05, 0.075]`, `y in [0, 0.25]` (`TextDisplayRenderer`), so the
/// scale `(8a u, 4b u, 1)` makes it `a u` wide and `b u` high with its lower-left corner at local
/// `(-0.4 a u, 0, 0)`: the translation moves that corner onto `map(quad.corner)`.
#[must_use]
pub fn quad_transform(quad: &Quad, map: &dyn Fn([f32; 3]) -> [f32; 3], u: f32) -> ([f32; 3], [f32; 4], [f32; 3]) {
    let [a, b] = quad.size;
    let corner = map(quad.corner);
    let r = quad_right(quad.face);
    let k = 0.4 * a * u;
    let translation = [corner[0] + r[0] * k, corner[1] + r[1] * k, corner[2] + r[2] * k];
    (translation, quad_rotation(quad.face), [8.0 * a * u, 4.0 * b * u, 1.0])
}

/// [`quad_transform`] of the miniature: the grid of [`exterior_block_transform`] (a point `p` in
/// interior blocks maps to `(-0.5 + e + p.x u', e + p.y u', -0.5 + e + p.z u')`).
#[must_use]
pub fn exterior_quad_transform(quad: &Quad, scale: i32) -> ([f32; 3], [f32; 4], [f32; 3]) {
    let e = EXTERIOR_EPSILON;
    let unit = (1.0_f32 - 2.0 * e) / scale.max(1) as f32;
    let map = |p: [f32; 3]| [-0.5 + e + p[0] * unit, e + p[1] * unit, -0.5 + e + p[2] * unit];
    quad_transform(quad, &map, unit)
}

/// `axis` property of the exterior portal display: `x` for a north/south door, else `z`
/// (`PS:1189-1194`). `None` for a vertical door face (a jar never has one).
#[must_use]
pub const fn portal_axis(door: Face) -> Option<&'static str> {
    match door {
        Face::North | Face::South => Some("x"),
        Face::East | Face::West => Some("z"),
        Face::Up | Face::Down => None,
    }
}

/// Translation of the portal display (scale is 1) for a viewer-specific `inward`:
/// `tile = door cell offset`, `offset = 0.501 - inward`, pushed along the door normal
/// (NORTH `-z`, SOUTH `+z`, WEST `-x`, EAST `+x`). Vertical doors keep the tile position.
#[must_use]
pub fn portal_transform(door: Face, door_cell: [i32; 3], inward: f32) -> [f32; 3] {
    let tile = [door_cell[0] as f32, door_cell[1] as f32, door_cell[2] as f32];
    let offset = PORTAL_PLANE_OFFSET - inward;
    match door {
        Face::North => [tile[0], tile[1], tile[2] - offset],
        Face::South => [tile[0], tile[1], tile[2] + offset],
        Face::West => [tile[0] - offset, tile[1], tile[2]],
        Face::East => [tile[0] + offset, tile[1], tile[2]],
        Face::Up | Face::Down => tile,
    }
}

/// `onPortalSide`: whether a viewer at `viewer_xz` is on the door side of the portal in block
/// column `portal_xz` (`jar origin + door cell`). Y is ignored; a 0.1 dead zone applies.
#[must_use]
pub fn on_portal_side(viewer_xz: [f64; 2], portal_xz: [i32; 2], face: Face) -> bool {
    let plane_x = f64::from(portal_xz[0])
        + match face {
            Face::East => 1.0,
            Face::West => 0.0,
            _ => 0.5,
        };
    let plane_z = f64::from(portal_xz[1])
        + match face {
            Face::South => 1.0,
            Face::North => 0.0,
            _ => 0.5,
        };
    let dx = viewer_xz[0] - plane_x;
    let dz = viewer_xz[1] - plane_z;
    dx * f64::from(face.mod_x()) + dz * f64::from(face.mod_z()) > PORTAL_SIDE_SWITCH_OFFSET
}

/// Rotates `v` by the unit quaternion `q = (x, y, z, w)` (the left rotation of a display).
/// The identity quaternion returns `v` exactly.
#[must_use]
pub fn rotate_by_quaternion(q: [f32; 4], v: [f64; 3]) -> [f64; 3] {
    let [x, y, z, w] = q.map(f64::from);
    let u = [x, y, z];
    let cross = |a: [f64; 3], b: [f64; 3]| [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]];
    let t = cross(u, v).map(|c| 2.0 * c);
    let ut = cross(u, t);
    [v[0] + w * t[0] + ut[0], v[1] + w * t[1] + ut[1], v[2] + w * t[2] + ut[2]]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn content_points_follow_the_block_grid() {
        let scale = 32;
        let s = Sample::new([3, 4, 5], 1);
        let (t, sc) = exterior_block_transform(&s, scale);
        let lo = exterior_point([3, 4, 5], [0.0; 3], scale);
        let hi = exterior_point([3, 4, 5], [1.0; 3], scale);
        for i in 0..3 {
            assert!((lo[i] - t[i]).abs() < 1e-6, "{lo:?} {t:?}");
            assert!((hi[i] - (t[i] + sc[i])).abs() < 1e-6, "{hi:?}");
        }
        assert!((exterior_unit(scale) - f64::from(sc[0])).abs() < 1e-7);
    }

    /// Rotates `v` by the unit quaternion `q = (x, y, z, w)`.
    fn rotate(q: [f32; 4], v: [f32; 3]) -> [f32; 3] {
        let [x, y, z, w] = q;
        let u = [x, y, z];
        let cross = |a: [f32; 3], b: [f32; 3]| [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]];
        let t = cross(u, v).map(|c| 2.0 * c);
        let ut = cross(u, t);
        [v[0] + w * t[0] + ut[0], v[1] + w * t[1] + ut[1], v[2] + w * t[2] + ut[2]]
    }

    fn close(a: [f32; 3], b: [f32; 3]) -> bool {
        a.iter().zip(b).all(|(x, y)| (x - y).abs() < 1e-5)
    }

    #[test]
    fn quad_rotations_face_the_right_way_and_their_right_axis_matches() {
        for face in [QuadFace::Up, QuadFace::North, QuadFace::South, QuadFace::West, QuadFace::East] {
            let q = quad_rotation(face);
            let n = face.step().map(|c| c as f32);
            assert!(close(rotate(q, [0.0, 0.0, 1.0]), n), "{face:?} normal");
            assert!(close(rotate(q, [1.0, 0.0, 0.0]), quad_right(face)), "{face:?} right");
            let up = rotate(q, [0.0, 1.0, 0.0]);
            // the rectangle's up is world up for the sides, -z (away from a viewer south) on top
            let want = if face == QuadFace::Up { [0.0, 0.0, -1.0] } else { [0.0, 1.0, 0.0] };
            assert!(close(up, want), "{face:?} up");
        }
    }

    /// The four corners of the drawn background (local `[-0.05, 0.075] x [0, 0.25]`) land on the
    /// rectangle of the quad, for every face.
    #[test]
    fn the_background_rectangle_lands_on_the_quad() {
        use crate::preview::form::FluidKind;
        let identity = |p: [f32; 3]| p;
        for face in [QuadFace::Up, QuadFace::North, QuadFace::South, QuadFace::West, QuadFace::East] {
            let quad = Quad { face, corner: [2.0, 3.0, 4.0], size: [3.0, 2.0], fluid: FluidKind::Water, light: None };
            let (t, r, s) = quad_transform(&quad, &identity, 1.0);
            let world = |lx: f32, ly: f32| {
                let v = rotate(r, [lx * s[0], ly * s[1], 0.0]);
                [t[0] + v[0], t[1] + v[1], t[2] + v[2]]
            };
            let right = quad_right(face);
            let up = rotate(r, [0.0, 1.0, 0.0]);
            let at = |a: f32, b: f32| {
                [2.0 + right[0] * a + up[0] * b, 3.0 + right[1] * a + up[1] * b, 4.0 + right[2] * a + up[2] * b]
            };
            assert!(close(world(-0.05, 0.0), at(0.0, 0.0)), "{face:?} lower-left");
            assert!(close(world(0.075, 0.0), at(3.0, 0.0)), "{face:?} lower-right");
            assert!(close(world(-0.05, 0.25), at(0.0, 2.0)), "{face:?} upper-left");
            assert!(close(world(0.075, 0.25), at(3.0, 2.0)), "{face:?} upper-right");
        }
    }

    #[test]
    fn a_stand_in_is_squashed_from_the_bottom() {
        let mut s = Sample::new([1, 2, 3], 5);
        let (t0, s0) = exterior_block_transform(&s, 4);
        s.shape = 8;
        let (t1, s1) = exterior_block_transform(&s, 4);
        assert_eq!(t0, t1);
        assert!((s1[1] - s0[1] * 8.0 / 9.0).abs() < 1e-7);
        assert_eq!((s1[0], s1[2]), (s0[0], s0[2]));
    }

    #[test]
    fn an_exterior_quad_lies_on_the_miniature_grid() {
        use crate::preview::form::FluidKind;
        // A 1x1 top at height 8/9 over block (0, 0, 0) of a scale-4 miniature.
        let quad = Quad { face: QuadFace::Up, corner: [0.0, 8.0 / 9.0, 1.0], size: [1.0, 1.0], fluid: FluidKind::Water, light: None };
        let (t, r, s) = exterior_quad_transform(&quad, 4);
        let (bt, bs) = exterior_block_transform(&Sample::new([0, 0, 0], 1), 4);
        let u = bs[0];
        assert!((s[0] - 8.0 * u).abs() < 1e-6 && (s[1] - 4.0 * u).abs() < 1e-6);
        // lower-left of the background = the block's (x0, y0 + 8/9 u, z1)
        let ll = rotate(r, [-0.05 * s[0], 0.0, 0.0]);
        let got = [t[0] + ll[0], t[1] + ll[1], t[2] + ll[2]];
        assert!(close(got, [bt[0], bt[1] + u * 8.0 / 9.0, bt[2] + u]), "{got:?}");
    }
    use crate::assembly::JarAssembly;
    use crate::ids::JarId;
    use crate::record::JarRecord;

    // Ported from PreviewServiceTest.java:11-25 (`onPortalSide`).
    #[test]
    fn portal_side_east_portals() {
        // viewer (11.2, 5.5): door side of an EAST portal at block x=10 (plane x=11) ...
        assert!(on_portal_side([11.2, 5.5], [10, 5], Face::East));
        // ... but not of one at x=12 (plane x=13).
        assert!(!on_portal_side([11.2, 5.5], [12, 5], Face::East));
    }

    #[test]
    fn portal_side_west_portals() {
        // viewer (9.8, 5.5): door side of a WEST portal at x=10 (plane x=10) ...
        assert!(on_portal_side([9.8, 5.5], [10, 5], Face::West));
        // ... but not of an EAST portal at x=10 (plane x=11).
        assert!(!on_portal_side([9.8, 5.5], [10, 5], Face::East));
    }

    #[test]
    fn portal_side_north_and_south_and_dead_zone() {
        // NORTH door at z=20: plane z=20, door side is z < 19.9.
        assert!(on_portal_side([3.5, 19.0], [3, 20], Face::North));
        assert!(!on_portal_side([3.5, 19.95], [3, 20], Face::North));
        assert!(!on_portal_side([3.5, 21.0], [3, 20], Face::North));
        // SOUTH door at z=20: plane z=21, door side is z > 21.1.
        assert!(on_portal_side([3.5, 22.0], [3, 20], Face::South));
        assert!(!on_portal_side([3.5, 21.05], [3, 20], Face::South));
        // Just inside the 0.1 dead zone is not "door side", just outside it is.
        assert!(!on_portal_side([3.5, 21.09], [3, 20], Face::South));
        assert!(on_portal_side([3.5, 21.11], [3, 20], Face::South));
    }

    #[test]
    fn portal_transform_for_each_door_face() {
        let cell = [2, 1, 3];
        let front = FRONT_PORTAL_INWARD; // offset 0.301
        let back = BACK_PORTAL_INWARD; // offset 0.601
        let approx = |a: [f32; 3], b: [f32; 3]| a.iter().zip(b).all(|(x, y)| (x - y).abs() < 1e-5);
        assert!(approx(portal_transform(Face::North, cell, front), [2.0, 1.0, 3.0 - 0.301]));
        assert!(approx(portal_transform(Face::North, cell, back), [2.0, 1.0, 3.0 - 0.601]));
        assert!(approx(portal_transform(Face::South, cell, front), [2.0, 1.0, 3.0 + 0.301]));
        assert!(approx(portal_transform(Face::South, cell, back), [2.0, 1.0, 3.0 + 0.601]));
        assert!(approx(portal_transform(Face::West, cell, front), [2.0 - 0.301, 1.0, 3.0]));
        assert!(approx(portal_transform(Face::West, cell, back), [2.0 - 0.601, 1.0, 3.0]));
        assert!(approx(portal_transform(Face::East, cell, front), [2.0 + 0.301, 1.0, 3.0]));
        assert!(approx(portal_transform(Face::East, cell, back), [2.0 + 0.601, 1.0, 3.0]));
        // inward 0 is the 0.501 base offset.
        assert!(approx(portal_transform(Face::East, [0; 3], 0.0), [0.501, 0.0, 0.0]));
    }

    #[test]
    fn portal_axis_per_door_face() {
        assert_eq!(portal_axis(Face::North), Some("x"));
        assert_eq!(portal_axis(Face::South), Some("x"));
        assert_eq!(portal_axis(Face::East), Some("z"));
        assert_eq!(portal_axis(Face::West), Some("z"));
        assert_eq!(portal_axis(Face::Up), None);
    }

    #[test]
    fn exterior_grid_is_shrunk_as_a_whole() {
        let e = EXTERIOR_EPSILON;
        // scale 4: unit' = (1 - 2e) / 4; block (1, 2, 3).
        let unit = (1.0_f32 - 2.0 * e) / 4.0;
        let (t, s) = exterior_block_transform(&Sample::new([1, 2, 3], 1), 4);
        let close = |a: f32, b: f32| (a - b).abs() < 1e-6;
        assert!(close(t[0], -0.5 + e + unit));
        assert!(close(t[1], e + 2.0 * unit));
        assert!(close(t[2], -0.5 + e + 3.0 * unit));
        assert!(s.iter().all(|&v| close(v, unit)));
        // The first cube starts e inside the glass, the last of a single jar ends e inside it.
        let (t0, _) = exterior_block_transform(&Sample::new([0, 0, 0], 1), 4);
        assert!(close(t0[0], -0.5 + e) && close(t0[1], e));
        let (t3, s3) = exterior_block_transform(&Sample::new([3, 3, 3], 1), 4);
        assert!(close(t3[0] + s3[0], 0.5 - e) && close(t3[1] + s3[1], 1.0 - e));
        // scale 1: one cube per jar part, the whole block less e per side (Java's size); the cube
        // of the next part of a combined jar starts where this one ends (Java: 2e further on).
        let (t1, s1) = exterior_block_transform(&Sample::new([0, 0, 0], 1), 1);
        assert!(close(t1[0], -0.5 + e) && close(t1[1], e) && close(t1[2], -0.5 + e));
        assert!(s1.iter().all(|&v| close(v, 1.0 - 2.0 * e)));
        let (t2, _) = exterior_block_transform(&Sample::new([1, 0, 1], 1), 1);
        assert!(close(t2[0], 0.5 - e) && close(t2[2], 0.5 - e));
    }

    #[test]
    fn neighbouring_cubes_share_faces_for_every_scale_and_size() {
        let e = EXTERIOR_EPSILON;
        for scale in [1, 2, 3, 4, 5, 8, 16, 32] {
            // Up to the largest combined jar (9 parts) along each axis.
            let n = 9 * scale;
            for i in 0..n {
                let (t, s) = exterior_block_transform(&Sample::new([i, i, i], 1), scale);
                let (tn, _) = exterior_block_transform(&Sample::new([i + 1, i + 1, i + 1], 1), scale);
                for a in 0..3 {
                    // No gap and no overlap wider than f32 rounding.
                    assert!((t[a] + s[a] - tn[a]).abs() < 1e-6, "scale {scale} cube {i} axis {a}");
                    assert!(s[a] > 0.0);
                }
            }
            // The far end of a 9-part jar stays inside its glass: inset between e and 17e.
            let (tl, sl) = exterior_block_transform(&Sample::new([n - 1, n - 1, n - 1], 1), scale);
            let far = 9.0 - (tl[1] + sl[1]);
            assert!(far > e * 0.99 && far < 17.0 * e * 1.01, "scale {scale}: far inset {far}");
        }
    }

    #[test]
    fn origins_come_from_the_jar_origin_block() {
        let jar = JarRecord::new(
            JarId::from_u128(1),
            None,
            "world".to_owned(),
            10,
            64,
            -20,
            Some(Face::South),
            0,
            0,
            0,
            0,
            2,
            JarAssembly::single().parts().to_vec(),
            true,
        )
        .unwrap();
        assert_eq!(exterior_origin(&jar), [10.5, 64.0, -19.5]);
        assert_eq!(portal_origin(&jar), [10.0, 64.0, -20.0]);
    }
}

/// Plan 19 matrix rows 16 and 17: the miniature of a turned jar.
#[cfg(test)]
mod turn_tests {
    use super::*;
    use crate::assembly::{Cell, JarPart};
    use crate::ids::JarId;
    use crate::rotation::Rotation;

    const SCALE: i32 = 4;

    fn l_jar(q: Rotation) -> JarRecord {
        // (0,0,0) (1,0,0) (0,0,1): non-square, non-convex.
        let parts = vec![JarPart::new(0, 0, 0, 2, 1, 1).unwrap(), JarPart::new(0, 0, 1, 1, 1, 1).unwrap()];
        JarRecord::new(JarId::from_u128(7), None, "w", 0, 64, 0, Some(Face::South), 1, 0, 0, 0, SCALE, parts, true)
            .and_then(|r| r.with_rotation(q, Some(Face::South)))
            .expect("record")
    }

    /// The box (min, max) a display covers on the client: `T + L(S ⊙ u)` for `u ∈ {0,1}³`,
    /// in outside blocks from the origin corner.
    fn display_box(t: [f32; 3], s: [f32; 3], left: [f32; 4]) -> ([f64; 3], [f64; 3]) {
        let mut lo = [f64::INFINITY; 3];
        let mut hi = [f64::NEG_INFINITY; 3];
        for ux in [0.0, 1.0] {
            for uy in [0.0, 1.0] {
                for uz in [0.0, 1.0] {
                    let v = [f64::from(s[0]) * ux, f64::from(s[1]) * uy, f64::from(s[2]) * uz];
                    let r = crate::preview::transform::rotate_by_quaternion(left, v);
                    let p = [f64::from(t[0]) + 0.5 + r[0], f64::from(t[1]) + r[1], f64::from(t[2]) + 0.5 + r[2]];
                    for i in 0..3 {
                        lo[i] = lo[i].min(p[i]);
                        hi[i] = hi[i].max(p[i]);
                    }
                }
            }
        }
        (lo, hi)
    }

    /// Every miniature cube of the L jar, turned, as `(interior cell, local, box)`.
    fn cubes(q: Rotation) -> Vec<(Cell, [i32; 3], ([f64; 3], [f64; 3]))> {
        let jar = l_jar(q);
        let turn = MiniatureTurn::of_record(&jar);
        let mut out = Vec::new();
        for &cell in jar.interior_assembly().cells() {
            for dx in 0..SCALE {
                for dy in 0..SCALE {
                    for dz in 0..SCALE {
                        let local = [cell.x * SCALE + dx, cell.y * SCALE + dy, cell.z * SCALE + dz];
                        let sample = Sample::new(local, 1);
                        let (t, s) = exterior_block_transform(&sample, SCALE);
                        let (t2, left) = turn.display(t, [0.0, 0.0, 0.0, 1.0]);
                        out.push((cell, local, display_box(t2, s, left)));
                    }
                }
            }
        }
        out
    }

    #[test]
    fn identity_turn_returns_its_input_bit_for_bit() {
        let turn = MiniatureTurn::of_record(&l_jar(Rotation::IDENTITY));
        for t in [[-0.4995_f32, 0.0005, -0.4995], [0.123_456_7, 1.5, -3.25]] {
            assert_eq!(turn.point(t).map(f32::to_bits), t.map(f32::to_bits));
            assert_eq!(turn.display(t, [0.0, 0.0, 0.0, 1.0]).1, [0.0, 0.0, 0.0, 1.0]);
        }
    }

    #[test]
    fn turned_cubes_stay_in_their_outside_block_inside_the_glass_and_share_faces() {
        for q in Rotation::ALL {
            let jar = l_jar(q);
            let list = cubes(q);
            let e = f64::from(EXTERIOR_EPSILON);
            for (cell, _, (lo, hi)) in &list {
                // The turned cell's outside block.
                let o = q.apply_cell(jar.interior_assembly(), *cell);
                let block = [f64::from(o.x), f64::from(o.y), f64::from(o.z)];
                // Within its block up to the grid drift of plan 17 (≤ (2n − 1)e between parts;
                // the glass faces are checked strictly below).
                let drift = 0.0085;
                for i in 0..3 {
                    assert!(lo[i] >= block[i] - drift, "q {q:?} {cell:?} axis {i}: {lo:?}");
                    assert!(hi[i] <= block[i] + 1.0 + drift, "q {q:?} {cell:?} axis {i}: {hi:?}");
                }
                // Against the glass (a face with no jar neighbour) at least most of the inset.
                for (i, step) in [[1, 0, 0], [0, 1, 0], [0, 0, 1]].iter().enumerate() {
                    let up = Cell::new(o.x + step[0], o.y + step[1], o.z + step[2]);
                    let down = Cell::new(o.x - step[0], o.y - step[1], o.z - step[2]);
                    if !jar.outside_assembly().contains(up.x, up.y, up.z) {
                        assert!(block[i] + 1.0 - hi[i] >= e * 0.99, "q {q:?} {cell:?} +{i}");
                    }
                    if !jar.outside_assembly().contains(down.x, down.y, down.z) {
                        assert!(lo[i] - block[i] >= e * 0.99, "q {q:?} {cell:?} -{i}");
                    }
                }
            }
            // Neighbours along each interior axis still share a face exactly (no gap, plan 17).
            let by_local: std::collections::HashMap<[i32; 3], ([f64; 3], [f64; 3])> =
                list.iter().map(|(_, l, b)| (*l, *b)).collect();
            let mut shared = 0;
            for (l, (alo, ahi)) in &by_local {
                for step in [[1, 0, 0], [0, 1, 0], [0, 0, 1]] {
                    let n = [l[0] + step[0], l[1] + step[1], l[2] + step[2]];
                    let Some((blo, bhi)) = by_local.get(&n) else { continue };
                    // Exactly one axis separates them, and there the faces touch.
                    let touch = |i: usize| (ahi[i] - blo[i]).abs() < 1e-6 || (bhi[i] - alo[i]).abs() < 1e-6;
                    let same = |i: usize| (alo[i] - blo[i]).abs() < 1e-6 && (ahi[i] - bhi[i]).abs() < 1e-6;
                    let ok = (0..3).any(|i| touch(i) && (0..3).filter(|&j| j != i).all(same));
                    assert!(ok, "q {q:?} {l:?} -> {n:?}: {alo:?}..{ahi:?} vs {blo:?}..{bhi:?}");
                    shared += 1;
                }
            }
            assert!(shared > 300, "{shared}");
        }
    }

    #[test]
    fn a_turned_content_point_is_the_turned_point_of_the_unturned_miniature() {
        // Row 17: contents/quads compose their own rotation with R; their anchor point is the
        // same affine image as the blocks'. Compare with turning the q = 0 result by hand.
        let base = MiniatureTurn::of_record(&l_jar(Rotation::IDENTITY));
        for q in Rotation::ALL {
            let turn = MiniatureTurn::of_record(&l_jar(q));
            for p in [[0.25_f32, 0.5, 0.75], [1.2, 0.1, -0.3], [-0.4995, 0.0005, 1.4]] {
                let unturned = base.point(p);
                // By hand: about the centres, origin offset h = (½, 0, ½).
                let ci = turn.interior_center;
                let cw = turn.outside_center;
                let rel = [f64::from(unturned[0]) + 0.5 - ci[0], f64::from(unturned[1]) - ci[1], f64::from(unturned[2]) + 0.5 - ci[2]];
                let r = q.apply_vec3(rel);
                let want = [cw[0] + r[0] - 0.5, cw[1] + r[1], cw[2] + r[2] - 0.5];
                let got = turn.point(p);
                for i in 0..3 {
                    assert!((f64::from(got[i]) - want[i]).abs() < 1e-6, "q {q:?}: {got:?} vs {want:?}");
                }
                // The quad of a sign facing south now faces R(south).
                let (_, left) = turn.display(p, quad_rotation(QuadFace::South));
                let n = crate::preview::transform::rotate_by_quaternion(left, [0.0, 0.0, 1.0]);
                let f = q.apply_face(Face::South);
                assert!((n[0] - f64::from(f.mod_x())).abs() < 1e-6 && (n[2] - f64::from(f.mod_z())).abs() < 1e-6, "q {q:?} {n:?}");
            }
        }
    }
}
