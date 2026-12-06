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

/// Default inclusive minimum world Y of the overworld interior dimension.
pub const DEFAULT_WORLD_MIN_Y: i32 = -64;

/// Default inclusive maximum world Y of the overworld interior dimension.
pub const DEFAULT_WORLD_MAX_Y: i32 = 319;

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

    /// Returns whether world block `(bx, by, bz)` lies on the barrier shell of `geo` within
    /// inclusive world vertical bounds `[world_min_y, world_max_y]`, including the Z7 top-cap and
    /// floor-cap layers when a jar cell touches or exceeds a world vertical limit.
    ///
    /// Delegates to [`is_margin_shell_in_world`].
    #[must_use]
    pub fn is_margin_shell_in_world(
        geo: &CellGeo,
        bx: i32,
        by: i32,
        bz: i32,
        world_min_y: i32,
        world_max_y: i32,
    ) -> bool {
        is_margin_shell_in_world(geo, bx, by, bz, world_min_y, world_max_y)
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

/// Returns whether world block `(bx, by, bz)` lies on a Z7 top-cap or floor-cap barrier layer
/// inside a cell of `geo` because the world vertical bounds `[world_min_y, world_max_y]`
/// (inclusive) leave no room outside the cell for a margin ceiling or floor.
///
/// - **Top cap**: `(bx, by, bz)` is inside an assembly cell `c` whose `+Y` face is exposed,
///   its ceiling `y1 >= world_max_y` (so `y1 + 1` is outside the world), and `by == world_max_y`.
/// - **Floor cap**: `(bx, by, bz)` is inside an assembly cell `c` whose `-Y` face is exposed,
///   its floor `y0 <= world_min_y` (so `y0 - 1` is outside the world), and `by == world_min_y`.
#[must_use]
pub fn is_cap_shell(
    geo: &CellGeo,
    bx: i32,
    by: i32,
    bz: i32,
    world_min_y: i32,
    world_max_y: i32,
) -> bool {
    if geo.scale <= 0 || world_min_y > world_max_y || by < world_min_y || by > world_max_y {
        return false;
    }
    if by != world_min_y && by != world_max_y {
        return false;
    }
    let rel_x = i64::from(bx) - i64::from(geo.min[0]);
    let rel_y = i64::from(by) - i64::from(geo.min[1]);
    let rel_z = i64::from(bz) - i64::from(geo.min[2]);
    if rel_x < 0 || rel_y < 0 || rel_z < 0 {
        return false;
    }
    let s = i64::from(geo.scale);
    let (Ok(cx), Ok(cy), Ok(cz)) = (
        i32::try_from(rel_x / s),
        i32::try_from(rel_y / s),
        i32::try_from(rel_z / s),
    ) else {
        return false;
    };
    if !geo.assembly.contains(cx, cy, cz) {
        return false;
    }
    let y0 = i64::from(geo.min[1]) + i64::from(cy) * s;
    let y1 = y0 + s - 1;
    let min_y = i64::from(world_min_y);
    let max_y = i64::from(world_max_y);
    let by64 = i64::from(by);

    let floor_cap = by64 == min_y
        && y0 <= min_y
        && !geo.assembly.contains(cx, cy.wrapping_sub(1), cz);
    let top_cap = by64 == max_y
        && y1 >= max_y
        && !geo.assembly.contains(cx, cy.wrapping_add(1), cz);
    floor_cap || top_cap
}

/// Returns whether world block `(bx, by, bz)` lies on the barrier shell of `geo` within inclusive
/// world vertical bounds `[world_min_y, world_max_y]`: either on the normal outer margin shell
/// ([`is_margin_shell`]) or on a Z7 top-cap / floor-cap layer ([`is_cap_shell`]).
#[must_use]
pub fn is_margin_shell_in_world(
    geo: &CellGeo,
    bx: i32,
    by: i32,
    bz: i32,
    world_min_y: i32,
    world_max_y: i32,
) -> bool {
    if world_min_y > world_max_y || by < world_min_y || by > world_max_y {
        return false;
    }
    is_margin_shell(geo, bx, by, bz) || is_cap_shell(geo, bx, by, bz, world_min_y, world_max_y)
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

    #[test]
    fn top_cap_and_floor_cap_keep_padding_layer_as_shell() {
        // Height 8 at scale 32 from base_y 64 reaches y = 64 + 256 - 1 = 319 (world_max_y).
        let top_geo = CellGeo {
            min: [0, 64, 0],
            scale: 32,
            assembly: JarAssembly::new(vec![JarPart::new(0, 0, 0, 1, 8, 1).unwrap()]).unwrap(),
        };
        // Normal margin ceiling at 320 is outside world bounds.
        assert!(!is_margin_shell_in_world(&top_geo, 5, 320, 5, -64, 319));
        // Top-cap layer at y = 319 IS shell inside world bounds.
        assert!(is_cap_shell(&top_geo, 5, 319, 5, -64, 319));
        assert!(is_margin_shell_in_world(&top_geo, 5, 319, 5, -64, 319));
        // One block below top cap (y = 318) is room, not shell.
        assert!(!is_cap_shell(&top_geo, 5, 318, 5, -64, 319));
        assert!(!is_margin_shell_in_world(&top_geo, 5, 318, 5, -64, 319));
        // Floor has room at y = 63, so y = 64 is room (not floor cap).
        assert!(!is_cap_shell(&top_geo, 5, 64, 5, -64, 319));
        assert!(is_margin_shell_in_world(&top_geo, 5, 63, 5, -64, 319));

        // Stored layout with base_y == world_min_y (-64): floor cap at y = -64.
        let floor_geo = CellGeo {
            min: [0, -64, 0],
            scale: 8,
            assembly: JarAssembly::single(),
        };
        assert!(!is_margin_shell_in_world(&floor_geo, 3, -65, 3, -64, 319));
        assert!(is_cap_shell(&floor_geo, 3, -64, 3, -64, 319));
        assert!(is_margin_shell_in_world(&floor_geo, 3, -64, 3, -64, 319));
        assert!(!is_cap_shell(&floor_geo, 3, -63, 3, -64, 319));
        assert!(is_margin_shell_in_world(&floor_geo, 3, -56, 3, -64, 319));
    }
}

