//! Block-level interior barrier boundary geometry for a scaled jar assembly.
//!
//! Java: `InteriorBoundary`.

use crate::assembly::{Cell, JarAssembly};

/// Pure block-level boundary geometry for a scaled jar assembly.
///
/// Java: `InteriorBoundary`.
pub struct InteriorBoundary;

impl InteriorBoundary {
    /// Returns whether the interior block at `(local_x, local_y, local_z)` inside `cell`
    /// is part of the one-block-thick barrier wall.
    ///
    /// Evaluates each of the six faces independently without allocation and without consulting
    /// diagonal neighbors.
    ///
    /// Java: `InteriorBoundary.isBarrier`.
    #[must_use]
    pub fn is_barrier(
        assembly: &JarAssembly,
        cell: Cell,
        scale: i32,
        local_x: i32,
        local_y: i32,
        local_z: i32,
    ) -> bool {
        let last = scale.wrapping_sub(1);
        (local_x == 0 && !assembly.contains(cell.x.wrapping_sub(1), cell.y, cell.z))
            || (local_x == last && !assembly.contains(cell.x.wrapping_add(1), cell.y, cell.z))
            || (local_y == 0 && !assembly.contains(cell.x, cell.y.wrapping_sub(1), cell.z))
            || (local_y == last && !assembly.contains(cell.x, cell.y.wrapping_add(1), cell.z))
            || (local_z == 0 && !assembly.contains(cell.x, cell.y, cell.z.wrapping_sub(1)))
            || (local_z == last && !assembly.contains(cell.x, cell.y, cell.z.wrapping_add(1)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::assembly::JarPart;

    const SCALE: i32 = 5;

    // Ported from InteriorBoundaryTest.java:13-22
    #[test]
    fn seals_exposed_side_at_open_floor_of_stepped_assembly() {
        let assembly = JarAssembly::new(vec![
            JarPart::new(0, 0, 0, 2, 1, 1).unwrap(),
            JarPart::new(1, 1, 0, 1, 1, 1).unwrap(),
        ])
        .unwrap();
        let upper = Cell::new(1, 1, 0);

        assert!(InteriorBoundary::is_barrier(&assembly, upper, SCALE, 0, 0, 2));
        assert!(!InteriorBoundary::is_barrier(&assembly, upper, SCALE, 1, 0, 2));
    }

    // Ported from InteriorBoundaryTest.java:24-33
    #[test]
    fn seals_exposed_depth_side_at_open_floor_of_stepped_assembly() {
        let assembly = JarAssembly::new(vec![
            JarPart::new(0, 0, 0, 1, 1, 2).unwrap(),
            JarPart::new(0, 1, 1, 1, 1, 1).unwrap(),
        ])
        .unwrap();
        let upper = Cell::new(0, 1, 1);

        assert!(InteriorBoundary::is_barrier(&assembly, upper, SCALE, 2, 0, 0));
        assert!(!InteriorBoundary::is_barrier(&assembly, upper, SCALE, 2, 0, 1));
    }

    // Ported from InteriorBoundaryTest.java:35-43
    #[test]
    fn seals_exposed_side_when_another_side_at_the_same_corner_is_shared() {
        let assembly = JarAssembly::new(vec![
            JarPart::new(0, 0, 0, 1, 1, 1).unwrap(),
            JarPart::new(0, 0, -1, 1, 1, 1).unwrap(),
        ])
        .unwrap();
        let cell = Cell::new(0, 0, 0);

        assert!(InteriorBoundary::is_barrier(&assembly, cell, SCALE, 0, 2, 0));
    }

    // Ported from InteriorBoundaryTest.java:45-55
    #[test]
    fn keeps_interior_of_shared_faces_open() {
        let assembly = JarAssembly::new(vec![
            JarPart::new(0, 0, 0, 2, 1, 1).unwrap(),
            JarPart::new(1, 1, 0, 1, 1, 1).unwrap(),
        ])
        .unwrap();

        assert!(!InteriorBoundary::is_barrier(
            &assembly,
            Cell::new(1, 0, 0),
            SCALE,
            0,
            2,
            2
        ));
        assert!(!InteriorBoundary::is_barrier(
            &assembly,
            Cell::new(1, 1, 0),
            SCALE,
            2,
            0,
            2
        ));
    }

    // Spec §17 #30: Each face judged independently; diagonal neighbors never consulted
    #[test]
    fn quirk_interior_boundary_independent_faces_no_diagonals() {
        // Two cells touching only diagonally: (0,0,0) and (1,0,1)
        let assembly = JarAssembly::new(vec![
            JarPart::new(0, 0, 0, 1, 1, 1).unwrap(),
            JarPart::new(1, 0, 1, 1, 1, 1).unwrap(),
        ])
        .unwrap();
        let cell = Cell::new(0, 0, 0);
        // Corner facing (1,0,1) is still a barrier because neither (1,0,0) nor (0,0,1) exists
        assert!(InteriorBoundary::is_barrier(&assembly, cell, SCALE, 4, 2, 4));
        // Interior of cell is open
        assert!(!InteriorBoundary::is_barrier(&assembly, cell, SCALE, 2, 2, 2));
    }
}
