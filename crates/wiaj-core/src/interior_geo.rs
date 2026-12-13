//! Pure interior-cell geometry helpers derived from a [`JarRecord`] and active cell layout.
//!
//! Java: `InteriorService` §3.4 (`contains`, `containsAssemblyBounds`, `isExitWall`),
//! §3.7 (`interiorChunks`), §3.9.3 (`entryLocation`), §3.9.4 (`exit`), and
//! `PortalTransferService.realWorldAnchor` (placed branch).

use crate::assembly::JarAssembly;
use crate::config::Config;
use crate::face::Face;
use crate::layout::CellLayout;
use crate::record::JarRecord;

/// Portal cell metadata on a jar record: outward horizontal face plus assembly cell offset, in
/// the frame it was built for (see [`DoorInfo::interior`] and [`DoorInfo::outside`]).
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
pub struct DoorInfo {
    /// Outward horizontal portal face.
    pub face: Face,
    /// Assembly-local portal cell X offset.
    pub x: i32,
    /// Assembly-local portal cell Y offset.
    pub y: i32,
    /// Assembly-local portal cell Z offset.
    pub z: i32,
}

impl DoorInfo {
    /// Portal of `record` in the **interior frame** (face and cell of the interior assembly),
    /// `None` if the jar has no portal.
    #[must_use]
    pub const fn interior(record: &JarRecord) -> Option<Self> {
        match record.interior_door_face() {
            Some(face) => Some(Self {
                face,
                x: record.interior_door_x(),
                y: record.interior_door_y(),
                z: record.interior_door_z(),
            }),
            None => None,
        }
    }

    /// Portal of `record` in the **outside frame** (`R(face)`, cell of the outside assembly).
    #[must_use]
    pub const fn outside(record: &JarRecord) -> Option<Self> {
        match record.outside_door_face() {
            Some(face) => {
                let c = record.outside_door_cell();
                Some(Self { face, x: c.x, y: c.y, z: c.z })
            }
            None => None,
        }
    }
}

/// Geometry of one jar's allocated interior region in the shared interior world.
///
/// Java: `InteriorService.cell(jar)` combined with `jar.scale()` and `jar.assembly()`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CellGeo {
    /// Minimum interior world block coordinates `[min_x, min_y, min_z]` of the allocated cell.
    pub min: [i32; 3],
    /// Interior block edge length per assembly cell (`jar.scale()`).
    pub scale: i32,
    /// Validated assembly shape in cell coordinates.
    pub assembly: JarAssembly,
}

impl CellGeo {
    /// Constructs a [`CellGeo`] from a [`JarRecord`] and [`Config`].
    #[must_use]
    pub fn from_record(record: &JarRecord, config: &Config) -> Self {
        Self::from_record_with_layout(
            record,
            config.interior.allocation_stride,
            config.interior.cell_gap,
            config.interior.base_y,
        )
    }

    /// Constructs a [`CellGeo`] from a [`JarRecord`] and explicit active layout parameters.
    #[must_use]
    pub fn from_record_with_layout(
        record: &JarRecord,
        stride: i32,
        gap: i32,
        base_y: i32,
    ) -> Self {
        let origin = CellLayout::cell(record.cell(), stride, gap, base_y);
        Self {
            min: [origin.min_x, origin.min_y, origin.min_z],
            scale: record.scale(),
            assembly: record.interior_assembly().clone(),
        }
    }

    /// Returns whether exact interior-world position `(x, y, z)` lies inside one of the jar's
    /// assembly cells.
    ///
    /// Matches Java `InteriorService.contains`: floors each coordinate to its block index,
    /// subtracts `min`, rejects negative offsets, and checks `assembly.contains(rel / scale)`.
    ///
    /// Java: `InteriorService.contains` (spec02 §3.4).
    #[must_use]
    pub fn contains(&self, x: f64, y: f64, z: f64) -> bool {
        if self.scale <= 0 || !x.is_finite() || !y.is_finite() || !z.is_finite() {
            return false;
        }
        let Some(bx) = floor_to_i64(x) else {
            return false;
        };
        let Some(by) = floor_to_i64(y) else {
            return false;
        };
        let Some(bz) = floor_to_i64(z) else {
            return false;
        };
        self.contains_block_i64(bx, by, bz)
    }

    /// Returns whether integer block coordinate `(bx, by, bz)` lies inside one of the jar's
    /// assembly cells.
    #[must_use]
    pub fn contains_block(&self, bx: i32, by: i32, bz: i32) -> bool {
        self.contains_block_i64(i64::from(bx), i64::from(by), i64::from(bz))
    }

    pub(crate) fn contains_block_i64(&self, bx: i64, by: i64, bz: i64) -> bool {
        if self.scale <= 0 {
            return false;
        }
        let rel_x = bx - i64::from(self.min[0]);
        let rel_y = by - i64::from(self.min[1]);
        let rel_z = bz - i64::from(self.min[2]);
        if rel_x < 0 || rel_y < 0 || rel_z < 0 {
            return false;
        }
        let s = i64::from(self.scale);
        let (Ok(ax), Ok(ay), Ok(az)) = (
            i32::try_from(rel_x / s),
            i32::try_from(rel_y / s),
            i32::try_from(rel_z / s),
        ) else {
            return false;
        };
        self.assembly.contains(ax, ay, az)
    }

    /// Returns whether interior block `(bx, by, bz)` lies on the one-block-thick margin barrier
    /// shell of this jar assembly (O(1) arithmetic + assembly lookup).
    ///
    /// Delegates to [`crate::boundary::is_margin_shell`].
    #[must_use]
    pub fn is_boundary_block(&self, bx: i32, by: i32, bz: i32) -> bool {
        crate::boundary::is_margin_shell(self, bx, by, bz)
    }

    /// Returns whether interior block `(bx, by, bz)` lies on the barrier shell of this jar
    /// assembly within inclusive world vertical bounds `[world_min_y, world_max_y]`, including Z7
    /// top-cap / floor-cap layers.
    #[must_use]
    pub fn is_boundary_block_in_world(
        &self,
        bx: i32,
        by: i32,
        bz: i32,
        world_min_y: i32,
        world_max_y: i32,
    ) -> bool {
        crate::boundary::is_margin_shell_in_world(self, bx, by, bz, world_min_y, world_max_y)
    }

    /// Returns whether exact interior-world position `(x, y, z)` lies inside the jar assembly's
    /// axis-aligned bounding box (`min <= coord < max` on all three axes).
    ///
    /// Java: `InteriorService.containsAssemblyBounds` (spec02 §3.4).
    #[must_use]
    pub fn contains_assembly_bounds(&self, x: f64, y: f64, z: f64) -> bool {
        if self.scale <= 0 || !x.is_finite() || !y.is_finite() || !z.is_finite() {
            return false;
        }
        let s = f64::from(self.scale);
        let min_x = f64::from(self.min[0]) + f64::from(self.assembly.min_x()) * s;
        let min_y = f64::from(self.min[1]) + f64::from(self.assembly.min_y()) * s;
        let min_z = f64::from(self.min[2]) + f64::from(self.assembly.min_z()) * s;
        let max_x = f64::from(self.min[0]) + f64::from(self.assembly.max_x()) * s;
        let max_y = f64::from(self.min[1]) + f64::from(self.assembly.max_y()) * s;
        let max_z = f64::from(self.min[2]) + f64::from(self.assembly.max_z()) * s;
        x >= min_x && x < max_x && y >= min_y && y < max_y && z >= min_z && z < max_z
    }

    /// Returns the inclusive `(min_block, max_block)` world-block bounding box of the assembly
    /// room (the cell boxes themselves, excluding the outer margin barrier shell).
    #[must_use]
    pub fn block_bounds(&self) -> ([i32; 3], [i32; 3]) {
        let s = self.scale;
        let min_block = [
            self.min[0].saturating_add(self.assembly.min_x().saturating_mul(s)),
            self.min[1].saturating_add(self.assembly.min_y().saturating_mul(s)),
            self.min[2].saturating_add(self.assembly.min_z().saturating_mul(s)),
        ];
        let max_block = [
            self.min[0]
                .saturating_add(self.assembly.max_x().saturating_mul(s))
                .saturating_sub(1),
            self.min[1]
                .saturating_add(self.assembly.max_y().saturating_mul(s))
                .saturating_sub(1),
            self.min[2]
                .saturating_add(self.assembly.max_z().saturating_mul(s))
                .saturating_sub(1),
        ];
        (min_block, max_block)
    }

    /// Returns the inclusive `(min_block, max_block)` world-block bounding box covering the
    /// assembly room **and** its one-block-thick outer margin barrier shell (`block_bounds` grown
    /// by 1 block on every axis).
    #[must_use]
    pub fn shell_bounds(&self) -> ([i32; 3], [i32; 3]) {
        let (min_b, max_b) = self.block_bounds();
        (
            [
                min_b[0].saturating_sub(1),
                min_b[1].saturating_sub(1),
                min_b[2].saturating_sub(1),
            ],
            [
                max_b[0].saturating_add(1),
                max_b[1].saturating_add(1),
                max_b[2].saturating_add(1),
            ],
        )
    }

    /// Returns the inclusive bounding chunk range `(cx0, cz0, cx1, cz1)` covering the assembly
    /// room (content chunks, excluding pure-shell margin columns).
    ///
    /// Java: `InteriorService.interiorChunks` bounds (spec02 §3.7).
    #[must_use]
    pub fn chunk_range(&self) -> (i32, i32, i32, i32) {
        let (min_b, max_b) = self.block_bounds();
        (min_b[0] >> 4, min_b[2] >> 4, max_b[0] >> 4, max_b[2] >> 4)
    }

    /// Returns the inclusive bounding chunk range `(cx0, cz0, cx1, cz1)` covering both the assembly
    /// room and its outer margin barrier shell.
    #[must_use]
    pub fn shell_chunk_range(&self) -> (i32, i32, i32, i32) {
        let (min_b, max_b) = self.shell_bounds();
        (min_b[0] >> 4, min_b[2] >> 4, max_b[0] >> 4, max_b[2] >> 4)
    }

    /// Computes `[x, y, z, yaw, pitch]` where a player lands when entering this jar.
    ///
    /// - Without a portal (`door == None`): centered horizontally on the assembly cell minimal by
    ///   `y`, then `z`, then `x`, at `cell_min_y + 0.1` (0.1 above the margin barrier floor).
    /// - With a portal (`Some(door)`): centered on the portal cell at `door.y * scale + 0.1`,
    ///   offset `1.5` blocks inward from the portal wall plane (`cell_min` / `cell_max`).
    ///
    /// Preserves `player_yaw` and `player_pitch`.
    #[must_use]
    pub fn entry_location(
        &self,
        door: Option<DoorInfo>,
        player_yaw: f32,
        player_pitch: f32,
    ) -> [f64; 5] {
        let s = f64::from(self.scale);
        let min_x = f64::from(self.min[0]);
        let min_y = f64::from(self.min[1]);
        let min_z = f64::from(self.min[2]);
        let yaw = f64::from(player_yaw);
        let pitch = f64::from(player_pitch);

        let Some(door) = door else {
            let first = self
                .assembly
                .cells()
                .iter()
                .copied()
                .min_by_key(|c| (c.y, c.z, c.x));
            let (fx, fy, fz) = match first {
                Some(c) => (f64::from(c.x), f64::from(c.y), f64::from(c.z)),
                None => (0.0, 0.0, 0.0),
            };
            return [
                min_x + fx * s + s / 2.0,
                min_y + fy * s + 0.1,
                min_z + fz * s + s / 2.0,
                yaw,
                pitch,
            ];
        };

        let tx = f64::from(door.x);
        let ty = f64::from(door.y);
        let tz = f64::from(door.z);
        let mut x = min_x + tx * s + s / 2.0;
        let y = min_y + ty * s + 0.1;
        let mut z = min_z + tz * s + s / 2.0;
        let clearance = 1.5;
        match door.face {
            Face::North => z = min_z + tz * s + clearance,
            Face::South => z = min_z + (tz + 1.0) * s - clearance,
            Face::West => x = min_x + tx * s + clearance,
            Face::East => x = min_x + (tx + 1.0) * s - clearance,
            Face::Up | Face::Down => {}
        }
        [x, y, z, yaw, pitch]
    }

    /// Computes `[x, y, z, yaw, pitch]` outside the jar's portal door for normal `/jar exit`
    /// and eviction when a placed jar is destroyed.
    ///
    /// Returns `None` if `record` has no portal. Yaw and pitch are always `0.0`. Outside frame:
    /// in front of the turned portal block, on the turned portal face.
    ///
    /// Java: `InteriorService.exit` step 3 (spec02 §3.9.4).
    #[must_use]
    pub fn exit_location(record: &JarRecord) -> Option<[f64; 5]> {
        let door = record.outside_door_face()?;
        let [door_bx, door_by, door_bz] = record.outside_door_block()?;
        Some([
            f64::from(door_bx) + 0.5 + f64::from(door.mod_x()) * 1.5,
            f64::from(door_by) + 0.2,
            f64::from(door_bz) + 0.5 + f64::from(door.mod_z()) * 1.5,
            0.0,
            0.0,
        ])
    }

    /// Computes the outside top-center anchor `[x, y, z, 0.0, 0.0]` for a placed jar,
    /// used by `/jar admin exit` and teleport redirects.
    ///
    /// Java: `PortalTransferService.realWorldAnchor` (placed branch, spec03 B.12).
    #[must_use]
    pub fn real_world_anchor_placed(record: &JarRecord) -> [f64; 5] {
        [
            f64::from(record.x()) + f64::from(record.outside_assembly().width()) / 2.0,
            f64::from(record.y()) + f64::from(record.outside_assembly().height()),
            f64::from(record.z()) + f64::from(record.outside_assembly().depth()) / 2.0,
            0.0,
            0.0,
        ]
    }

    /// Returns whether interior block `(bx, by, bz)` lies on the portal cell's margin exit wall
    /// (the `S × S` barrier slab at local `-1` for North/West or local `S` for South/East).
    #[must_use]
    pub fn is_exit_wall(&self, door: Option<DoorInfo>, bx: i32, by: i32, bz: i32) -> bool {
        let Some(door) = door else {
            return false;
        };
        if self.scale <= 0 || self.contains_block(bx, by, bz) {
            return false;
        }
        let s = i64::from(self.scale);
        let min_x = i64::from(self.min[0]) + i64::from(door.x) * s;
        let min_y = i64::from(self.min[1]) + i64::from(door.y) * s;
        let min_z = i64::from(self.min[2]) + i64::from(door.z) * s;
        let bx = i64::from(bx);
        let by = i64::from(by);
        let bz = i64::from(bz);
        if by < min_y || by >= min_y + s {
            return false;
        }
        match door.face {
            Face::North => bz == min_z - 1 && bx >= min_x && bx < min_x + s,
            Face::South => bz == min_z + s && bx >= min_x && bx < min_x + s,
            Face::West => bx == min_x - 1 && bz >= min_z && bz < min_z + s,
            Face::East => bx == min_x + s && bz >= min_z && bz < min_z + s,
            Face::Up | Face::Down => false,
        }
    }
}

fn floor_to_i64(v: f64) -> Option<i64> {
    if !v.is_finite() {
        return None;
    }
    let f = v.floor();
    // Safe range for exact conversion into i64.
    if f < (i64::MIN as f64) || f >= (i64::MAX as f64) {
        return None;
    }
    Some(f as i64)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::assembly::JarPart;
    use crate::ids::JarId;

    fn make_record(
        cell: i32,
        scale: i32,
        parts: Vec<JarPart>,
        door: Option<Face>,
        door_x: i32,
        door_y: i32,
        door_z: i32,
    ) -> JarRecord {
        JarRecord::new(
            JarId::from_u128(1),
            None,
            "world",
            10,
            64,
            -20,
            door,
            door_x,
            door_y,
            door_z,
            cell,
            scale,
            parts,
            true,
        )
        .unwrap()
    }

    #[test]
    fn single_cell_jar_all_four_door_faces() {
        let cfg = Config::default(); // stride=320, gap=528, base_y=64
        let parts = vec![JarPart::new(0, 0, 0, 1, 1, 1).unwrap()];
        let scale = 32;

        // Cell 0 -> min = [0, 64, 0]
        let expected_entries = [
            (Face::North, [16.0, 64.1, 1.5, 45.0, -10.0]),
            (Face::South, [16.0, 64.1, 30.5, 45.0, -10.0]),
            (Face::West, [1.5, 64.1, 16.0, 45.0, -10.0]),
            (Face::East, [30.5, 64.1, 16.0, 45.0, -10.0]),
        ];
        let expected_exits = [
            (Face::North, [10.5, 64.2, -21.0, 0.0, 0.0]),
            (Face::South, [10.5, 64.2, -18.0, 0.0, 0.0]),
            (Face::West, [9.0, 64.2, -19.5, 0.0, 0.0]),
            (Face::East, [12.0, 64.2, -19.5, 0.0, 0.0]),
        ];

        for ((face, want_entry), (_, want_exit)) in
            expected_entries.into_iter().zip(expected_exits)
        {
            let rec = make_record(0, scale, parts.clone(), Some(face), 0, 0, 0);
            let geo = CellGeo::from_record(&rec, &cfg);
            assert_eq!(geo.min, [0, 64, 0]);
            assert_eq!(geo.block_bounds(), ([0, 64, 0], [31, 95, 31]));
            assert_eq!(geo.shell_bounds(), ([-1, 63, -1], [32, 96, 32]));
            assert_eq!(geo.chunk_range(), (0, 0, 1, 1));
            assert_eq!(geo.shell_chunk_range(), (-1, -1, 2, 2));
            let door = DoorInfo::interior(&rec);
            assert_eq!(geo.entry_location(door, 45.0, -10.0), want_entry);
            assert_eq!(CellGeo::exit_location(&rec), Some(want_exit));
            assert!(geo.contains(0.0, 64.0, 0.0));
            assert!(geo.contains(31.999, 95.999, 31.999));
            assert!(!geo.contains(-0.001, 64.0, 0.0));
            assert!(!geo.contains(32.0, 64.0, 0.0));
            assert!(!geo.contains(0.0, 96.0, 0.0));
            assert!(!geo.contains(0.0, 64.0, 32.0));

            // Margin exit wall sits on local -1 (N/W) or S (S/E).
            match face {
                Face::North => {
                    assert!(geo.is_exit_wall(door, 0, 64, -1));
                    assert!(geo.is_exit_wall(door, 31, 95, -1));
                    assert!(!geo.is_exit_wall(door, 0, 64, 0));
                    assert!(!geo.is_exit_wall(door, -1, 64, -1));
                }
                Face::South => {
                    assert!(geo.is_exit_wall(door, 0, 64, 32));
                    assert!(geo.is_exit_wall(door, 31, 95, 32));
                    assert!(!geo.is_exit_wall(door, 0, 64, 31));
                }
                Face::West => {
                    assert!(geo.is_exit_wall(door, -1, 64, 0));
                    assert!(geo.is_exit_wall(door, -1, 95, 31));
                    assert!(!geo.is_exit_wall(door, 0, 64, 0));
                }
                Face::East => {
                    assert!(geo.is_exit_wall(door, 32, 64, 0));
                    assert!(geo.is_exit_wall(door, 32, 95, 31));
                    assert!(!geo.is_exit_wall(door, 31, 64, 0));
                }
                Face::Up | Face::Down => {}
            }
        }

        // No-portal branch
        let rec_no_portal = make_record(0, scale, parts, None, 0, 0, 0);
        let geo = CellGeo::from_record(&rec_no_portal, &cfg);
        assert_eq!(
            geo.entry_location(None, 90.0, 5.0),
            [16.0, 64.1, 16.0, 90.0, 5.0]
        );
        assert_eq!(CellGeo::exit_location(&rec_no_portal), None);
    }

    #[test]
    fn two_by_one_by_two_assembly_with_non_origin_door() {
        // stride=320, gap=24 (the old default, set explicitly), base_y=64 -> cell 1 is [344, 64, 0]
        let mut cfg = Config::default();
        cfg.interior.cell_gap = 24;
        let parts = vec![JarPart::new(0, 0, 0, 2, 1, 2).unwrap()];
        let rec = make_record(1, 32, parts, Some(Face::East), 1, 0, 1);
        let geo = CellGeo::from_record(&rec, &cfg);
        assert_eq!(geo.min, [344, 64, 0]);
        assert_eq!(geo.block_bounds(), ([344, 64, 0], [407, 95, 63]));
        assert_eq!(geo.shell_bounds(), ([343, 63, -1], [408, 96, 64]));
        assert_eq!(geo.chunk_range(), (344 >> 4, 0, 407 >> 4, 63 >> 4));
        assert_eq!(geo.chunk_range(), (21, 0, 25, 3));
        assert_eq!(geo.shell_chunk_range(), (21, -1, 25, 4));

        // Door cell (1,0,1) spans x=[376, 407], y=[64, 95], z=[32, 63].
        // East door: x = 344 + (1+1)*32 - 1.5 = 406.5; y = 64.1; z = 0 + 1*32 + 16 = 48.0.
        let door = DoorInfo::interior(&rec);
        assert_eq!(
            geo.entry_location(door, -90.0, 12.5),
            [406.5, 64.1, 48.0, -90.0, 12.5]
        );
        // Outside door block is (10+1, 64+0, -20+1) = (11, 64, -19); East (+1, 0, 0) * 1.5
        assert_eq!(
            CellGeo::exit_location(&rec),
            Some([13.0, 64.2, -18.5, 0.0, 0.0])
        );
        // Margin exit wall: x == 408, y in 64..96, z in 32..64
        assert!(geo.is_exit_wall(door, 408, 64, 32));
        assert!(geo.is_exit_wall(door, 408, 95, 63));
        assert!(!geo.is_exit_wall(door, 407, 64, 32));
        assert!(!geo.is_exit_wall(door, 408, 64, 31)); // adjacent cell (1,0,0), not portal cell
        assert!(!geo.is_exit_wall(door, 408, 96, 32));
        assert_eq!(
            CellGeo::real_world_anchor_placed(&rec),
            [11.0, 65.0, -19.0, 0.0, 0.0]
        );
    }

    #[test]
    fn contains_distinguishes_l_shaped_assembly_from_bounding_box() {
        let cfg = Config::default();
        let parts = vec![
            JarPart::new(0, 0, 0, 2, 1, 1).unwrap(),
            JarPart::new(0, 0, 1, 1, 1, 1).unwrap(),
        ];
        let rec = make_record(0, 16, parts, Some(Face::North), 0, 0, 0);
        let geo = CellGeo::from_record(&rec, &cfg);
        // Missing corner cell (1, 0, 1) -> blocks [16..32, 64..80, 16..32]
        assert!(geo.contains_assembly_bounds(20.0, 70.0, 20.0));
        assert!(!geo.contains(20.0, 70.0, 20.0));
        // Occupied cell (0, 0, 1) -> blocks [0..16, 64..80, 16..32]
        assert!(geo.contains(10.0, 70.0, 20.0));
        // Non-finite inputs return false
        assert!(!geo.contains(f64::NAN, 70.0, 20.0));
        assert!(!geo.contains_assembly_bounds(f64::INFINITY, 70.0, 20.0));
    }

    #[test]
    fn boundary_block_is_the_one_block_margin_shell_of_the_assembly() {
        // Single cell, scale 16, cell min (0, 64, 0): room = [0..16, 64..80, 0..16],
        // shell = face-adjacent slabs at -1 and 16 (y: 63 and 80).
        let rec = make_record(
            0,
            16,
            vec![JarPart::new(0, 0, 0, 1, 1, 1).unwrap()],
            Some(Face::North),
            0,
            0,
            0,
        );
        let geo = CellGeo::from_record_with_layout(&rec, 320, 24, 64);
        assert!(geo.is_boundary_block(-1, 70, 5), "west slab");
        assert!(geo.is_boundary_block(16, 70, 5), "east slab");
        assert!(geo.is_boundary_block(5, 63, 5), "floor slab");
        assert!(geo.is_boundary_block(5, 80, 5), "ceiling slab");
        assert!(geo.is_boundary_block(5, 70, -1), "north slab");
        assert!(geo.is_boundary_block(5, 70, 16), "south slab");

        // Room positions (including former padding layers 0 and 15) are NOT boundary.
        assert!(!geo.is_boundary_block(0, 70, 5), "x == min is room");
        assert!(!geo.is_boundary_block(15, 70, 5), "x == max is room");
        assert!(!geo.is_boundary_block(5, 64, 5), "y == min is room");
        assert!(!geo.is_boundary_block(5, 79, 5), "y == max is room");
        assert!(!geo.is_boundary_block(5, 70, 5), "interior block");

        // Edges and corners outside in >= 2 axes are NOT boundary.
        assert!(!geo.is_boundary_block(-1, 63, 5), "edge");
        assert!(!geo.is_boundary_block(-1, 70, -1), "edge");
        assert!(!geo.is_boundary_block(16, 80, 16), "corner");

        // 2x1x1 jar: shared face between (0,0,0) and (1,0,0) is NOT boundary; outer faces are.
        let two = make_record(
            0,
            16,
            vec![JarPart::new(0, 0, 0, 2, 1, 1).unwrap()],
            Some(Face::North),
            0,
            0,
            0,
        );
        let geo2 = CellGeo::from_record_with_layout(&two, 320, 24, 64);
        assert!(!geo2.is_boundary_block(15, 70, 5));
        assert!(!geo2.is_boundary_block(16, 70, 5));
        assert!(geo2.is_boundary_block(-1, 70, 5));
        assert!(geo2.is_boundary_block(32, 70, 5));
        assert!(geo2.is_boundary_block(20, 70, -1));
    }
}
