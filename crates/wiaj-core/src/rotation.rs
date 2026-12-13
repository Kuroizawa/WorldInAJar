//! Quarter-turn rotations between a jar's interior frame and the outside frame (plan 19).
//!
//! A jar's interior (cell, blocks, assembly as built, portal wall) is fixed in the **interior
//! frame** for its whole life. When the jar is placed it may be turned by `q` quarter turns
//! clockwise seen from above (north → east → south → west); [`Rotation`] is that turn and
//! [`JarFrame`] the continuous map between the two frames.
//!
//! Quarter turns swap and negate components and never use `sin`/`cos`, so coordinates that are
//! exact at `q = 0` stay exact at every `q`. The display quaternion is the only place with `√½`.
//!
//! Port-only: Java never rotates a jar (`JarRecord.movedTo` ignores its face).

use crate::assembly::{Cell, JarAssembly, JarPart};
use crate::error::CoreError;
use crate::face::Face;
use serde::{Deserialize, Serialize};
use std::fmt;

/// `sin(pi/4)` in `f64`.
const S45: f64 = std::f64::consts::FRAC_1_SQRT_2;

/// A rotation by `q` quarter turns clockwise seen from above (`q ∈ {0, 1, 2, 3}`), taking the
/// interior frame to the outside frame.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(from = "u8", into = "u8")]
pub struct Rotation(u8);

impl From<u8> for Rotation {
    fn from(q: u8) -> Self {
        Self(q & 3)
    }
}

impl From<Rotation> for u8 {
    fn from(r: Rotation) -> Self {
        r.0
    }
}

impl fmt::Display for Rotation {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.0)
    }
}

impl Rotation {
    /// No rotation (`q = 0`): both frames coincide (the behaviour before plan 19).
    pub const IDENTITY: Self = Self(0);

    /// All four rotations, `q = 0..=3`.
    pub const ALL: [Self; 4] = [Self(0), Self(1), Self(2), Self(3)];

    /// The rotation by `q` quarter turns clockwise (any integer, taken modulo 4).
    #[must_use]
    pub const fn from_quarter_turns(q: i32) -> Self {
        Self((q.rem_euclid(4)) as u8)
    }

    /// Parses a persisted quarter-turn count; `None` outside `0..=3`.
    #[must_use]
    pub fn from_persisted(q: i64) -> Option<Self> {
        u8::try_from(q).ok().filter(|q| *q < 4).map(Self)
    }

    /// Quarter turns clockwise, `0..=3`.
    #[must_use]
    pub const fn quarter_turns(self) -> u8 {
        self.0
    }

    /// Whether this is the identity.
    #[must_use]
    pub const fn is_identity(self) -> bool {
        self.0 == 0
    }

    /// The inverse rotation (`R⁻¹`).
    #[must_use]
    pub const fn inverse(self) -> Self {
        Self((4 - self.0) & 3)
    }

    /// `self` followed by `then` (quarter turns add).
    #[must_use]
    pub const fn compose(self, then: Self) -> Self {
        Self((self.0 + then.0) & 3)
    }

    /// Turns a face; `Up`/`Down` are unchanged.
    #[must_use]
    pub const fn apply_face(self, face: Face) -> Face {
        let mut f = face;
        let mut i = 0;
        while i < self.0 {
            f = match f {
                Face::North => Face::East,
                Face::East => Face::South,
                Face::South => Face::West,
                Face::West => Face::North,
                Face::Up => Face::Up,
                Face::Down => Face::Down,
            };
            i += 1;
        }
        f
    }

    /// The rotation that turns horizontal face `from` into horizontal face `to`
    /// (`between(f, t).apply_face(f) == t`). The identity when either face is vertical.
    #[must_use]
    pub const fn between(from: Face, to: Face) -> Self {
        if !from.is_horizontal() || !to.is_horizontal() {
            return Self::IDENTITY;
        }
        let mut q = 0u8;
        while q < 4 {
            let r = Self(q);
            if face_eq(r.apply_face(from), to) {
                return r;
            }
            q += 1;
        }
        Self::IDENTITY
    }

    /// Turns an integer horizontal vector `(x, z)` (`(x, z) → (−z, x)` per quarter turn).
    #[must_use]
    pub const fn apply_ivec(self, x: i32, z: i32) -> (i32, i32) {
        match self.0 {
            1 => (z.wrapping_neg(), x),
            2 => (x.wrapping_neg(), z.wrapping_neg()),
            3 => (z, x.wrapping_neg()),
            _ => (x, z),
        }
    }

    /// Turns an `f64` horizontal vector `(x, z)` exactly (swaps and negations only).
    #[must_use]
    pub fn apply_vec(self, x: f64, z: f64) -> (f64, f64) {
        match self.0 {
            1 => (-z, x),
            2 => (-x, -z),
            3 => (z, -x),
            _ => (x, z),
        }
    }

    /// Turns an `f64` 3-vector about the vertical axis (positions relative to a centre,
    /// velocities).
    #[must_use]
    pub fn apply_vec3(self, v: [f64; 3]) -> [f64; 3] {
        let (x, z) = self.apply_vec(v[0], v[2]);
        [x, v[1], z]
    }

    /// Turns an `f32` 3-vector about the vertical axis.
    #[must_use]
    pub fn apply_vec3_f32(self, v: [f32; 3]) -> [f32; 3] {
        match self.0 {
            1 => [-v[2], v[1], v[0]],
            2 => [-v[0], v[1], -v[2]],
            3 => [v[2], v[1], -v[0]],
            _ => v,
        }
    }

    /// Turns a Minecraft yaw (degrees, 0 = south, 90 = west): `yaw + 90°·q`, wrapped into
    /// `(-180, 180]` when it is turned (unchanged at `q = 0`).
    #[must_use]
    pub fn apply_yaw(self, yaw: f32) -> f32 {
        if self.0 == 0 || !yaw.is_finite() {
            return yaw;
        }
        wrap_degrees(yaw + 90.0 * f32::from(self.0))
    }

    /// The display left-rotation quaternion `(x, y, z, w)` of this turn: `R_y(−90°·q)` (JOML's
    /// `rotationY` is counter-clockwise seen from above).
    #[must_use]
    pub fn quaternion(self) -> [f32; 4] {
        let q = self.quaternion_f64();
        [q[0] as f32, q[1] as f32, q[2] as f32, q[3] as f32]
    }

    /// [`Rotation::quaternion`] in `f64`.
    #[must_use]
    pub const fn quaternion_f64(self) -> [f64; 4] {
        match self.0 {
            1 => [0.0, -S45, 0.0, S45],
            2 => [0.0, 1.0, 0.0, 0.0],
            3 => [0.0, S45, 0.0, S45],
            _ => [0.0, 0.0, 0.0, 1.0],
        }
    }

    /// `quaternion(self) * left`: a display whose own left rotation is `left` turned by this
    /// rotation. Returns `left` unchanged (bit for bit) at `q = 0`.
    #[must_use]
    pub fn compose_quaternion(self, left: [f32; 4]) -> [f32; 4] {
        if self.0 == 0 {
            return left;
        }
        let a = self.quaternion_f64();
        let b = [
            f64::from(left[0]),
            f64::from(left[1]),
            f64::from(left[2]),
            f64::from(left[3]),
        ];
        let r = qmul(a, b);
        [
            snap(r[0]) as f32,
            snap(r[1]) as f32,
            snap(r[2]) as f32,
            snap(r[3]) as f32,
        ]
    }

    /// Turns cell `(x, z)` of a bounding box with minimum `(min_x, min_z)` and size
    /// `width × depth` (x × z); the turned box keeps the same minimum corner and has size
    /// `depth × width` for odd `q`.
    #[must_use]
    pub const fn apply_cell_in_box(
        self,
        cell: Cell,
        min_x: i32,
        min_z: i32,
        width: i32,
        depth: i32,
    ) -> Cell {
        let lx = cell.x.wrapping_sub(min_x);
        let lz = cell.z.wrapping_sub(min_z);
        let (nx, nz) = match self.0 {
            1 => (depth.wrapping_sub(1).wrapping_sub(lz), lx),
            2 => (
                width.wrapping_sub(1).wrapping_sub(lx),
                depth.wrapping_sub(1).wrapping_sub(lz),
            ),
            3 => (lz, width.wrapping_sub(1).wrapping_sub(lx)),
            _ => (lx, lz),
        };
        Cell::new(min_x.wrapping_add(nx), cell.y, min_z.wrapping_add(nz))
    }

    /// Turns cell `cell` of `assembly` (the result is a cell of [`Rotation::apply_assembly`]).
    #[must_use]
    pub const fn apply_cell(self, assembly: &JarAssembly, cell: Cell) -> Cell {
        self.apply_cell_in_box(
            cell,
            assembly.min_x(),
            assembly.min_z(),
            assembly.width(),
            assembly.depth(),
        )
    }

    /// Turns a whole assembly about its bounding box: the result keeps the minimum corner
    /// (`(0, 0, 0)` for a normalised assembly) and part order. Identity at `q = 0`.
    pub fn apply_assembly(self, assembly: &JarAssembly) -> Result<JarAssembly, CoreError> {
        if self.0 == 0 {
            return Ok(assembly.clone());
        }
        let min_x = assembly.min_x();
        let min_z = assembly.min_z();
        let w = assembly.width();
        let d = assembly.depth();
        let mut parts = Vec::with_capacity(assembly.parts().len());
        for part in assembly.parts() {
            // The two opposite corner cells of the part, turned; the turned part spans them.
            let a = self.apply_cell_in_box(Cell::new(part.x(), 0, part.z()), min_x, min_z, w, d);
            let b = self.apply_cell_in_box(
                Cell::new(
                    part.x().wrapping_add(part.width()).wrapping_sub(1),
                    0,
                    part.z().wrapping_add(part.depth()).wrapping_sub(1),
                ),
                min_x,
                min_z,
                w,
                d,
            );
            let (pw, pd) = if self.0 % 2 == 1 {
                (part.depth(), part.width())
            } else {
                (part.width(), part.depth())
            };
            parts.push(JarPart::new(
                a.x.min(b.x),
                part.y(),
                a.z.min(b.z),
                pw,
                part.height(),
                pd,
            )?);
        }
        JarAssembly::new(parts)
    }
}

const fn face_eq(a: Face, b: Face) -> bool {
    matches!(
        (a, b),
        (Face::North, Face::North)
            | (Face::East, Face::East)
            | (Face::South, Face::South)
            | (Face::West, Face::West)
            | (Face::Up, Face::Up)
            | (Face::Down, Face::Down)
    )
}

/// Wraps degrees into `(-180, 180]`.
#[must_use]
pub fn wrap_degrees(deg: f32) -> f32 {
    let mut d = deg.rem_euclid(360.0);
    if d > 180.0 {
        d -= 360.0;
    }
    d
}

/// Rounds values within `1e-12` of `0`, `±½`, `±√½` or `±1` to them (quaternion products of
/// quarter turns with the quarter-turn quaternions of plan 18 are exact up to rounding).
fn snap(v: f64) -> f64 {
    for t in [0.0, 0.5, -0.5, S45, -S45, 1.0, -1.0] {
        if (v - t).abs() < 1e-12 {
            return t;
        }
    }
    v
}

/// Quaternion product `a * b` (`x, y, z, w`).
fn qmul(a: [f64; 4], b: [f64; 4]) -> [f64; 4] {
    let [ax, ay, az, aw] = a;
    let [bx, by, bz, bw] = b;
    [
        aw * bx + ax * bw + ay * bz - az * by,
        aw * by - ax * bz + ay * bw + az * bx,
        aw * bz + ax * by - ay * bx + az * bw,
        aw * bw - ax * bx - ay * by - az * bz,
    ]
}

/// The continuous map between a jar's interior frame and the outside frame (plan 19 §1.3).
///
/// With `O` the minimum corner and `Dw` the size of the outside bounding box, `M` the minimum
/// corner and `Di` the size of the interior region and `s` the scale:
///
/// ```text
/// interior = (M + Di/2) + s · R⁻¹(outside − (O + Dw/2))
/// outside  = (O + Dw/2) + R(interior − (M + Di/2)) / s
/// ```
#[derive(Copy, Clone, Debug, PartialEq)]
pub struct JarFrame {
    /// Interior → outside rotation.
    pub rotation: Rotation,
    /// Centre `O + Dw/2` of the outside bounding box (outside frame).
    pub outside_center: [f64; 3],
    /// Centre `M + Di/2` of the interior region (interior frame).
    pub interior_center: [f64; 3],
    /// Interior blocks per outside block.
    pub scale: f64,
    /// Minimum corner `O` of the outside bounding box (outside frame).
    pub outside_min: [f64; 3],
    /// Minimum corner `M` of the interior region (interior frame).
    pub interior_min: [f64; 3],
}

impl JarFrame {
    /// Builds the frame of a jar from its outside bounding box (minimum corner + size, outside
    /// frame), its interior region (minimum corner + size, interior frame), scale and rotation.
    #[must_use]
    pub fn new(
        outside_min: [f64; 3],
        outside_size: [f64; 3],
        interior_min: [f64; 3],
        interior_size: [f64; 3],
        scale: f64,
        rotation: Rotation,
    ) -> Self {
        Self {
            rotation,
            outside_center: [
                outside_min[0] + outside_size[0] / 2.0,
                outside_min[1] + outside_size[1] / 2.0,
                outside_min[2] + outside_size[2] / 2.0,
            ],
            interior_center: [
                interior_min[0] + interior_size[0] / 2.0,
                interior_min[1] + interior_size[1] / 2.0,
                interior_min[2] + interior_size[2] / 2.0,
            ],
            scale,
            outside_min,
            interior_min,
        }
    }

    /// The frame of `record` whose interior cell has minimum corner `cell_min` (interior
    /// world block coordinates of assembly cell `(0, 0, 0)`).
    #[must_use]
    pub fn of_record(record: &crate::record::JarRecord, cell_min: [i32; 3]) -> Self {
        let inner = record.interior_assembly();
        let outer = record.outside_assembly();
        let s = f64::from(record.scale());
        Self::new(
            [
                f64::from(record.x()) + f64::from(outer.min_x()),
                f64::from(record.y()) + f64::from(outer.min_y()),
                f64::from(record.z()) + f64::from(outer.min_z()),
            ],
            [
                f64::from(outer.width()),
                f64::from(outer.height()),
                f64::from(outer.depth()),
            ],
            [
                f64::from(cell_min[0]) + f64::from(inner.min_x()) * s,
                f64::from(cell_min[1]) + f64::from(inner.min_y()) * s,
                f64::from(cell_min[2]) + f64::from(inner.min_z()) * s,
            ],
            [
                f64::from(inner.width()) * s,
                f64::from(inner.height()) * s,
                f64::from(inner.depth()) * s,
            ],
            s,
            record.rotation(),
        )
    }

    /// Outside position → interior position.
    #[must_use]
    pub fn to_interior(&self, p: [f64; 3]) -> [f64; 3] {
        if self.rotation.is_identity() {
            // q = 0: exactly the relation used before plan 19, `M + s · (p − O)`.
            return [
                self.interior_min[0] + (p[0] - self.outside_min[0]) * self.scale,
                self.interior_min[1] + (p[1] - self.outside_min[1]) * self.scale,
                self.interior_min[2] + (p[2] - self.outside_min[2]) * self.scale,
            ];
        }
        let rel = self.rotation.inverse().apply_vec3([
            p[0] - self.outside_center[0],
            p[1] - self.outside_center[1],
            p[2] - self.outside_center[2],
        ]);
        [
            self.interior_center[0] + rel[0] * self.scale,
            self.interior_center[1] + rel[1] * self.scale,
            self.interior_center[2] + rel[2] * self.scale,
        ]
    }

    /// Interior position → outside position.
    #[must_use]
    pub fn to_outside(&self, p: [f64; 3]) -> [f64; 3] {
        if self.rotation.is_identity() {
            return [
                self.outside_min[0] + (p[0] - self.interior_min[0]) / self.scale,
                self.outside_min[1] + (p[1] - self.interior_min[1]) / self.scale,
                self.outside_min[2] + (p[2] - self.interior_min[2]) / self.scale,
            ];
        }
        let rel = self.rotation.apply_vec3([
            p[0] - self.interior_center[0],
            p[1] - self.interior_center[1],
            p[2] - self.interior_center[2],
        ]);
        [
            self.outside_center[0] + rel[0] / self.scale,
            self.outside_center[1] + rel[1] / self.scale,
            self.outside_center[2] + rel[2] / self.scale,
        ]
    }

    /// Outside vector (velocity, offset) → interior vector, without scaling.
    #[must_use]
    pub fn vec_to_interior(&self, v: [f64; 3]) -> [f64; 3] {
        self.rotation.inverse().apply_vec3(v)
    }

    /// Interior vector → outside vector, without scaling.
    #[must_use]
    pub fn vec_to_outside(&self, v: [f64; 3]) -> [f64; 3] {
        self.rotation.apply_vec3(v)
    }

    /// Outside yaw → interior yaw.
    #[must_use]
    pub fn yaw_to_interior(&self, yaw: f32) -> f32 {
        self.rotation.inverse().apply_yaw(yaw)
    }

    /// Interior yaw → outside yaw.
    #[must_use]
    pub fn yaw_to_outside(&self, yaw: f32) -> f32 {
        self.rotation.apply_yaw(yaw)
    }

    /// Outside face → interior face.
    #[must_use]
    pub const fn face_to_interior(&self, face: Face) -> Face {
        self.rotation.inverse().apply_face(face)
    }

    /// Interior face → outside face.
    #[must_use]
    pub const fn face_to_outside(&self, face: Face) -> Face {
        self.rotation.apply_face(face)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::record::JarRecord;

    fn l_shape() -> JarAssembly {
        // ##
        // #.     (x right, z down), two layers on the long arm
        JarAssembly::new(vec![
            JarPart::new(0, 0, 0, 2, 2, 1).unwrap(),
            JarPart::new(0, 0, 1, 1, 1, 1).unwrap(),
        ])
        .unwrap()
    }

    fn bar() -> JarAssembly {
        JarAssembly::cuboid(3, 1, 2).unwrap()
    }

    fn cell_set(a: &JarAssembly) -> std::collections::BTreeSet<(i32, i32, i32)> {
        a.cells().iter().map(|c| (c.x, c.y, c.z)).collect()
    }

    #[test]
    fn group_laws() {
        for r in Rotation::ALL {
            assert_eq!(r.compose(r.inverse()), Rotation::IDENTITY);
            assert_eq!(r.compose(r).compose(r).compose(r), Rotation::IDENTITY);
            for f in Face::ALL {
                assert_eq!(r.inverse().apply_face(r.apply_face(f)), f);
            }
            for s in Rotation::ALL {
                for f in Face::HORIZONTAL {
                    assert_eq!(r.compose(s).apply_face(f), s.apply_face(r.apply_face(f)));
                }
            }
        }
        assert_eq!(Rotation::from_quarter_turns(-1), Rotation::from(3));
        assert_eq!(Rotation::from_quarter_turns(5).quarter_turns(), 1);
        assert_eq!(Rotation::from_persisted(4), None);
        assert_eq!(Rotation::from_persisted(2), Some(Rotation::from(2)));
    }

    #[test]
    fn faces_turn_clockwise() {
        let r = Rotation::from(1);
        assert_eq!(r.apply_face(Face::North), Face::East);
        assert_eq!(r.apply_face(Face::East), Face::South);
        assert_eq!(r.apply_face(Face::South), Face::West);
        assert_eq!(r.apply_face(Face::West), Face::North);
        assert_eq!(r.apply_face(Face::Up), Face::Up);
        // Vectors agree with faces.
        for q in Rotation::ALL {
            for f in Face::HORIZONTAL {
                let (x, z) = q.apply_ivec(f.mod_x(), f.mod_z());
                let g = q.apply_face(f);
                assert_eq!((x, z), (g.mod_x(), g.mod_z()));
                let (fx, fz) = q.apply_vec(f64::from(f.mod_x()), f64::from(f.mod_z()));
                assert_eq!((fx, fz), (f64::from(g.mod_x()), f64::from(g.mod_z())));
            }
        }
    }

    /// Plan 19 matrix row 2: every (broken side, placing direction) pair.
    #[test]
    fn between_turns_every_front_to_every_facing() {
        for from in Face::HORIZONTAL {
            for to in Face::HORIZONTAL {
                assert_eq!(Rotation::between(from, to).apply_face(from), to, "{from:?}->{to:?}");
            }
        }
        assert_eq!(Rotation::between(Face::Up, Face::North), Rotation::IDENTITY);
    }

    #[test]
    fn yaws_turn_with_faces() {
        for q in Rotation::ALL {
            for yaw in [0.0f32, 45.0, 90.0, 179.0, -90.0, -135.5, 270.0] {
                let turned = q.apply_yaw(yaw);
                assert_eq!(Face::from_yaw(turned), q.apply_face(Face::from_yaw(yaw)), "q={q} yaw={yaw}");
                assert!(turned > -180.0 - 1e-3 && turned <= 180.0 + 1e-3 || q.is_identity());
                let back = q.inverse().apply_yaw(turned);
                assert!((wrap_degrees(back) - wrap_degrees(yaw)).abs() < 1e-3);
            }
        }
        assert_eq!(Rotation::IDENTITY.apply_yaw(270.0), 270.0, "q = 0 leaves yaws untouched");
        assert!(Rotation::from(1).apply_yaw(f32::NAN).is_nan());
    }

    #[test]
    fn quaternion_rotates_like_the_vector_map() {
        for q in Rotation::ALL {
            let quat = q.quaternion_f64();
            for v in [[1.0, 0.0, 0.0], [0.0, 0.0, 1.0], [0.3, 0.7, -2.0]] {
                // v' = q v q*
                let p = [v[0], v[1], v[2], 0.0];
                let conj = [-quat[0], -quat[1], -quat[2], quat[3]];
                let r = qmul(qmul(quat, p), conj);
                let want = q.apply_vec3(v);
                for i in 0..3 {
                    assert!((r[i] - want[i]).abs() < 1e-12, "q={q} v={v:?}");
                }
            }
        }
        assert_eq!(Rotation::IDENTITY.quaternion(), [0.0, 0.0, 0.0, 1.0]);
        let left = [0.1f32, 0.2, 0.3, 0.9];
        assert_eq!(Rotation::IDENTITY.compose_quaternion(left), left);
        // Composition with the quad quaternions stays on the quarter-turn grid exactly.
        let s = std::f32::consts::FRAC_1_SQRT_2;
        assert_eq!(Rotation::from(1).compose_quaternion([0.0, 0.0, 0.0, 1.0]), [0.0, -s, 0.0, s]);
        assert_eq!(Rotation::from(1).compose_quaternion([0.0, -s, 0.0, s]), [0.0, -1.0, 0.0, 0.0]);
        assert_eq!(Rotation::from(2).compose_quaternion([0.0, 1.0, 0.0, 0.0]), [0.0, 0.0, 0.0, -1.0]);
    }

    #[test]
    fn assemblies_turn_and_come_back() {
        for asm in [l_shape(), bar(), JarAssembly::single()] {
            for q in Rotation::ALL {
                let t = q.apply_assembly(&asm).unwrap();
                assert_eq!(t.cells().len(), asm.cells().len());
                assert_eq!((t.min_x(), t.min_y(), t.min_z()), (0, 0, 0));
                if q.quarter_turns() % 2 == 1 {
                    assert_eq!((t.width(), t.height(), t.depth()), (asm.depth(), asm.height(), asm.width()));
                } else {
                    assert_eq!((t.width(), t.height(), t.depth()), (asm.width(), asm.height(), asm.depth()));
                }
                // contains agrees with the turned cells, cell by cell.
                for &c in asm.cells() {
                    let tc = q.apply_cell(&asm, c);
                    assert!(t.contains(tc.x, tc.y, tc.z), "q={q} {c:?}->{tc:?}");
                }
                assert_eq!(cell_set(&t), asm.cells().iter().map(|&c| q.apply_cell(&asm, c)).map(|c| (c.x, c.y, c.z)).collect());
                // Four quarter turns give the assembly back.
                let mut back = asm.clone();
                for _ in 0..4 {
                    back = q.apply_assembly(&back).unwrap();
                }
                assert_eq!(cell_set(&back), cell_set(&asm));
                // R⁻¹ undoes R.
                let inv = q.inverse().apply_assembly(&t).unwrap();
                assert_eq!(cell_set(&inv), cell_set(&asm));
                for &c in asm.cells() {
                    assert_eq!(q.inverse().apply_cell(&t, q.apply_cell(&asm, c)), c);
                }
            }
        }
        let one = Rotation::from(1).apply_assembly(&JarAssembly::cuboid(3, 1, 1).unwrap()).unwrap();
        assert_eq!((one.width(), one.height(), one.depth()), (1, 1, 3), "3×1×1 → 1×1×3");
    }

    #[test]
    fn identity_keeps_parts_bit_for_bit() {
        let asm = l_shape();
        assert_eq!(Rotation::IDENTITY.apply_assembly(&asm).unwrap(), asm);
    }

    #[test]
    fn a_valid_portal_stays_valid() {
        for asm in [l_shape(), bar()] {
            for q in Rotation::ALL {
                let t = q.apply_assembly(&asm).unwrap();
                for &c in asm.cells() {
                    for f in Face::HORIZONTAL {
                        let exposed = !asm.contains(c.x + f.mod_x(), c.y, c.z + f.mod_z());
                        let tc = q.apply_cell(&asm, c);
                        let tf = q.apply_face(f);
                        let t_exposed = !t.contains(tc.x + tf.mod_x(), tc.y, tc.z + tf.mod_z());
                        assert_eq!(exposed, t_exposed, "q={q} cell={c:?} face={f:?}");
                    }
                }
            }
        }
    }

    fn record(asm: &JarAssembly, q: Rotation) -> JarRecord {
        JarRecord::new(
            crate::ids::JarId::from_u128(7),
            None,
            "world",
            100,
            64,
            -40,
            None,
            0,
            0,
            0,
            0,
            8,
            asm.parts().to_vec(),
            true,
        )
        .unwrap()
        .with_rotation(q, None)
        .unwrap()
    }

    #[test]
    fn frame_round_trips_grid_points_exactly() {
        for asm in [l_shape(), bar()] {
            for q in Rotation::ALL {
                let rec = record(&asm, q);
                let frame = JarFrame::of_record(&rec, [320, 64, 0]);
                for x in -3..8 {
                    for z in -3..8 {
                        for y in [63.0, 64.5, 66.0] {
                            let p = [100.0 + f64::from(x) * 0.5, y, -40.0 + f64::from(z) * 0.25];
                            assert_eq!(frame.to_outside(frame.to_interior(p)), p);
                            let i = [320.0 + f64::from(x), y * 8.0, f64::from(z) * 3.0];
                            assert_eq!(frame.to_interior(frame.to_outside(i)), i);
                        }
                    }
                }
                // Each interior cell maps to the outside block of its turned cell.
                let outer = rec.outside_assembly();
                for &c in asm.cells() {
                    let centre = [
                        320.0 + (f64::from(c.x) + 0.5) * 8.0,
                        64.0 + (f64::from(c.y) + 0.5) * 8.0,
                        (f64::from(c.z) + 0.5) * 8.0,
                    ];
                    let o = frame.to_outside(centre);
                    let tc = q.apply_cell(&asm, c);
                    assert!(outer.contains(tc.x, tc.y, tc.z));
                    assert_eq!(o, [100.0 + f64::from(tc.x) + 0.5, 64.0 + f64::from(tc.y) + 0.5, -40.0 + f64::from(tc.z) + 0.5]);
                }
                for f in Face::HORIZONTAL {
                    assert_eq!(frame.face_to_interior(frame.face_to_outside(f)), f);
                    let v = frame.vec_to_outside([f64::from(f.mod_x()), 0.0, f64::from(f.mod_z())]);
                    let g = frame.face_to_outside(f);
                    assert_eq!(v, [f64::from(g.mod_x()), 0.0, f64::from(g.mod_z())]);
                }
            }
        }
    }

    #[test]
    fn identity_frame_is_the_old_scaling() {
        // q = 0: interior = M + s · (outside − O) (the 1.3.0 relation) for any point.
        let asm = bar();
        let rec = record(&asm, Rotation::IDENTITY);
        let frame = JarFrame::of_record(&rec, [320, 64, 0]);
        for p in [[100.0, 64.0, -40.0], [101.3, 64.9, -39.2], [102.999, 64.5, -38.5]] {
            let i = frame.to_interior(p);
            let old = [
                320.0 + (p[0] - 100.0) * 8.0,
                64.0 + (p[1] - 64.0) * 8.0,
                (p[2] + 40.0) * 8.0,
            ];
            assert_eq!(i, old);
        }
        assert_eq!(frame.yaw_to_outside(123.0), 123.0);
    }

    #[test]
    fn a_mirrored_pose_keeps_where_it_stands_and_where_it_looks() {
        // Row 18 (mirrors.rs `map_pose`): an occupant at an interior point looking at interior
        // side `f` is shown outside at `to_outside(p)` looking at side `R(f)`, and back.
        for asm in [l_shape(), bar()] {
            for q in Rotation::ALL {
                let rec = record(&asm, q);
                let frame = JarFrame::of_record(&rec, [320, 64, 0]);
                for f in Face::HORIZONTAL {
                    // A yaw that looks towards `f` (`Face::from_yaw` is the direction looked in).
                    let yaw = match f {
                        Face::South => 0.0,
                        Face::West => 90.0,
                        Face::North => 180.0,
                        _ => -90.0,
                    };
                    assert_eq!(Face::from_yaw(yaw), f);
                    let out = frame.yaw_to_outside(yaw);
                    assert_eq!(Face::from_yaw(out), q.apply_face(f), "q={q}");
                    assert_eq!(Face::from_yaw(frame.yaw_to_interior(out)), f);
                    // Two steps forward inside are two steps / s forward outside.
                    let p = [330.0, 66.0, 5.0];
                    let step = [f64::from(f.mod_x()) * 2.0, 0.0, f64::from(f.mod_z()) * 2.0];
                    let a = frame.to_outside(p);
                    let b = frame.to_outside([p[0] + step[0], p[1], p[2] + step[2]]);
                    let g = q.apply_face(f);
                    let want = [f64::from(g.mod_x()) * 2.0 / 8.0, 0.0, f64::from(g.mod_z()) * 2.0 / 8.0];
                    for i in 0..3 {
                        assert!((b[i] - a[i] - want[i]).abs() < 1e-12, "q={q} f={f:?}");
                    }
                    let back = frame.to_interior(a);
                    assert!((0..3).all(|i| (back[i] - p[i]).abs() < 1e-9));
                }
            }
        }
    }
}
