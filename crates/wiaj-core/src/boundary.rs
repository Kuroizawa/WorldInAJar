//! Block-level interior barrier boundary geometry for a scaled jar assembly.
//!
//! Under the margin model (Plan 15), the room is the entire union of cell boxes and the
//! one-block-thick barrier shell lies **outside** it: every world block that is not in any cell
//! box and has at least one of its 6 face neighbours inside a cell box. Edges and corners (blocks
//! outside in 2 or 3 axes) are never part of the shell.
//!
//! The pre-Plan-15 padding predicate (`InteriorBoundary::is_barrier`) lives in
//! [`crate::legacy_shell::is_padding_shell`] for Stage B migration.

use crate::interior_geo::CellGeo;

/// Pure block-level boundary geometry for a scaled jar assembly.
pub struct InteriorBoundary;

impl InteriorBoundary {
    /// Returns whether world block `(bx, by, bz)` lies on the margin barrier shell of `geo`.
    ///
    /// Delegates to [`is_margin_shell`].
    #[must_use]
    pub fn is_margin_shell(geo: &CellGeo, bx: i32, by: i32, bz: i32) -> bool {
        is_margin_shell(geo, bx, by, bz)
    }
}

/// Returns whether world block `(bx, by, bz)` lies on the one-block-thick margin barrier shell
/// of `geo` (O(1): 7 cell-box lookups, zero allocation).
///
/// A block is on the margin shell iff it is not inside any cell box of `geo` and at least one of
/// its 6 face-adjacent neighbours is inside a cell box of `geo`.
#[must_use]
pub fn is_margin_shell(geo: &CellGeo, bx: i32, by: i32, bz: i32) -> bool {
    if geo.scale <= 0 {
        return false;
    }
    let x = i64::from(bx);
    let y = i64::from(by);
    let z = i64::from(bz);
    if geo.contains_block_i64(x, y, z) {
        return false;
    }
    geo.contains_block_i64(x - 1, y, z)
        || geo.contains_block_i64(x + 1, y, z)
        || geo.contains_block_i64(x, y - 1, z)
        || geo.contains_block_i64(x, y + 1, z)
        || geo.contains_block_i64(x, y, z - 1)
        || geo.contains_block_i64(x, y, z + 1)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::assembly::{JarAssembly, JarPart};

    const SCALE: i32 = 5;

    fn geo_for(parts: Vec<JarPart>) -> CellGeo {
        CellGeo {
            min: [0, 64, 0],
            scale: SCALE,
            assembly: JarAssembly::new(parts).unwrap(),
        }
    }

    #[test]
    fn single_cell_seals_six_face_slabs_without_edges_or_corners() {
        let geo = geo_for(vec![JarPart::new(0, 0, 0, 1, 1, 1).unwrap()]);

        // Every block inside the cell box [0..5, 64..69, 0..5] is room, never shell.
        for x in 0..SCALE {
            for y in 64..64 + SCALE {
                for z in 0..SCALE {
                    assert!(!is_margin_shell(&geo, x, y, z), "({x},{y},{z}) is room");
                }
            }
        }

        // All 6 face-adjacent slabs at -1 and SCALE are shell.
        assert!(is_margin_shell(&geo, -1, 64, 0));
        assert!(is_margin_shell(&geo, SCALE, 68, 4));
        assert!(is_margin_shell(&geo, 2, 63, 2));
        assert!(is_margin_shell(&geo, 2, 64 + SCALE, 2));
        assert!(is_margin_shell(&geo, 0, 66, -1));
        assert!(is_margin_shell(&geo, 4, 66, SCALE));

        // Edges (outside in 2 axes) and corners (outside in 3 axes) are NOT shell.
        assert!(!is_margin_shell(&geo, -1, 63, 2));
        assert!(!is_margin_shell(&geo, -1, 66, -1));
        assert!(!is_margin_shell(&geo, SCALE, 66, SCALE));
        assert!(!is_margin_shell(&geo, -1, 63, -1));
        assert!(!is_margin_shell(&geo, SCALE, 64 + SCALE, SCALE));
    }

    #[test]
    fn two_by_one_keeps_shared_face_open_and_seals_outer_faces() {
        let geo = geo_for(vec![JarPart::new(0, 0, 0, 2, 1, 1).unwrap()]);

        // Shared face between (0,0,0) and (1,0,0): both sides are room.
        assert!(!is_margin_shell(&geo, SCALE - 1, 66, 2));
        assert!(!is_margin_shell(&geo, SCALE, 66, 2));

        // Outer ends at x = -1 and x = 2*SCALE, plus long sides at z = -1 / SCALE.
        assert!(is_margin_shell(&geo, -1, 66, 2));
        assert!(is_margin_shell(&geo, 2 * SCALE, 66, 2));
        assert!(is_margin_shell(&geo, SCALE, 66, -1));
        assert!(is_margin_shell(&geo, SCALE, 66, SCALE));
    }

    #[test]
    fn stacked_cells_keep_shared_floor_and_ceiling_open() {
        let geo = geo_for(vec![JarPart::new(0, 0, 0, 1, 2, 1).unwrap()]);

        // Shared horizontal boundary between (0,0,0) and (0,1,0) is open room.
        assert!(!is_margin_shell(&geo, 2, 64 + SCALE - 1, 2));
        assert!(!is_margin_shell(&geo, 2, 64 + SCALE, 2));

        // Floor only under bottom cell, ceiling only over top cell.
        assert!(is_margin_shell(&geo, 2, 63, 2));
        assert!(is_margin_shell(&geo, 2, 64 + 2 * SCALE, 2));
    }

    #[test]
    fn stepped_and_concave_joint_slabs_meet_in_missing_cell_without_entering_room() {
        // Cells (0,0,0), (1,0,0), (1,1,0); missing cell is (0,1,0) = x∈[0..5), y∈[69..74), z∈[0..5).
        let geo = geo_for(vec![
            JarPart::new(0, 0, 0, 2, 1, 1).unwrap(),
            JarPart::new(1, 1, 0, 1, 1, 1).unwrap(),
        ]);

        // Inside the upper cell (1,1,0): x=5, y=69 is room (not shell).
        assert!(!is_margin_shell(&geo, SCALE, 64 + SCALE, 2));
        // Inside the lower cell (0,0,0): x=4, y=68 is room (not shell).
        assert!(!is_margin_shell(&geo, SCALE - 1, 64 + SCALE - 1, 2));
        // Concave joint line in missing cell (0,1,0): (x=4, y=69, z=0..5) touches both (0,0,0) and (1,1,0).
        for z in 0..SCALE {
            assert!(is_margin_shell(&geo, SCALE - 1, 64 + SCALE, z));
        }
        // Rest of (0,0,0)'s ceiling slab and (1,1,0)'s west slab are shell.
        assert!(is_margin_shell(&geo, 0, 64 + SCALE, 2));
        assert!(is_margin_shell(&geo, SCALE - 1, 64 + 2 * SCALE - 1, 2));
        // Interior of missing cell (0,1,0) away from both slabs is not shell.
        assert!(!is_margin_shell(&geo, 2, 64 + SCALE + 2, 2));
    }

    #[test]
    fn l_shape_horizontal_concave_joint_seals_in_missing_corner_cell() {
        // Cells (0,0,0), (1,0,0), (0,0,1); missing cell (1,0,1).
        let geo = geo_for(vec![
            JarPart::new(0, 0, 0, 2, 1, 1).unwrap(),
            JarPart::new(0, 0, 1, 1, 1, 1).unwrap(),
        ]);
        // Joint line at (x=SCALE, y, z=SCALE) in missing cell (1,0,1) is face-adjacent to both (1,0,0) and (0,0,1).
        assert!(is_margin_shell(&geo, SCALE, 66, SCALE));
        // Further into (1,0,1) along each slab:
        assert!(is_margin_shell(&geo, SCALE + 2, 66, SCALE));
        assert!(is_margin_shell(&geo, SCALE, 66, SCALE + 2));
        // Away from both slabs in (1,0,1):
        assert!(!is_margin_shell(&geo, SCALE + 2, 66, SCALE + 2));
    }

    #[test]
    fn diagonal_only_cells_seal_separately_and_never_place_shell_inside_diagonal_cell() {
        // Cells (0,0,0) and (1,0,1) touch only along the edge (x=5, z=5).
        let geo = geo_for(vec![
            JarPart::new(0, 0, 0, 1, 1, 1).unwrap(),
            JarPart::new(1, 0, 1, 1, 1, 1).unwrap(),
        ]);
        // Diagonal corner block of (1,0,1) at (5, 66, 5) is inside (1,0,1), never shell.
        assert!(!is_margin_shell(&geo, SCALE, 66, SCALE));
        // Diagonal corner block of (0,0,0) at (4, 66, 4) is inside (0,0,0), never shell.
        assert!(!is_margin_shell(&geo, SCALE - 1, 66, SCALE - 1));
        // Face slabs in empty boxes (1,0,0) and (0,0,1) seal both rooms.
        assert!(is_margin_shell(&geo, SCALE, 66, SCALE - 1)); // east of (0,0,0) & north of (1,0,1)
        assert!(is_margin_shell(&geo, SCALE - 1, 66, SCALE)); // south of (0,0,0) & west of (1,0,1)
    }

    #[test]
    fn shell_never_lies_inside_any_cell_even_at_i32_extremes() {
        let geo = CellGeo {
            min: [i32::MIN + 1, 64, i32::MIN + 1],
            scale: 4,
            assembly: JarAssembly::single(),
        };
        assert!(is_margin_shell(&geo, i32::MIN, 64, i32::MIN + 1));
        assert!(!is_margin_shell(&geo, i32::MIN, 64, i32::MIN));
    }
}

