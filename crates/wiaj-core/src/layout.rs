//! Expanding square-ring interior cell allocation layout.
//!
//! Java: `CellLayout`.

/// Static cell-layout calculator for the shared interior world.
///
/// Java: `CellLayout`.
pub struct CellLayout;

/// Minimum corner of a jar's allocated region in the shared interior world.
///
/// Java: `CellLayout.Cell`.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
pub struct Cell {
    /// Minimum interior world X block coordinate.
    pub min_x: i32,
    /// Minimum interior world Y block coordinate.
    pub min_y: i32,
    /// Minimum interior world Z block coordinate.
    pub min_z: i32,
}

impl Cell {
    /// Creates a new layout cell origin.
    ///
    /// Java: `new CellLayout.Cell(minX, minY, minZ)`.
    #[must_use]
    pub const fn new(min_x: i32, min_y: i32, min_z: i32) -> Self {
        Self { min_x, min_y, min_z }
    }

    /// Returns the minimum X coordinate.
    ///
    /// Java: `CellLayout.Cell.minX`.
    #[must_use]
    pub const fn min_x(self) -> i32 {
        self.min_x
    }

    /// Returns the minimum Y coordinate.
    ///
    /// Java: `CellLayout.Cell.minY`.
    #[must_use]
    pub const fn min_y(self) -> i32 {
        self.min_y
    }

    /// Returns the minimum Z coordinate.
    ///
    /// Java: `CellLayout.Cell.minZ`.
    #[must_use]
    pub const fn min_z(self) -> i32 {
        self.min_z
    }

    /// Returns `min_x + scale / 2` (truncating integer division).
    ///
    /// Java: `CellLayout.Cell.centerX`.
    #[must_use]
    pub const fn center_x(self, scale: i32) -> i32 {
        self.min_x.wrapping_add(scale / 2)
    }

    /// Returns `min_z + scale / 2` (truncating integer division).
    ///
    /// Java: `CellLayout.Cell.centerZ`.
    #[must_use]
    pub const fn center_z(self, scale: i32) -> i32 {
        self.min_z.wrapping_add(scale / 2)
    }
}

impl CellLayout {
    /// Maps a monotonic cell index to its minimum corner in the interior world.
    ///
    /// Note: despite the Java parameter name `scale`, production callers pass the configured
    /// `interior.allocation-stride` (e.g. 320), not the jar's individual scale.
    ///
    /// Java: `CellLayout.cell`.
    #[must_use]
    pub fn cell(index: i32, scale: i32, gap: i32, base_y: i32) -> Cell {
        let side = ((f64::from(index) + 1.0).sqrt().ceil() as i32).max(1);
        let side_minus_one = side.wrapping_sub(1);
        let row_start = side_minus_one.wrapping_mul(side_minus_one);
        let offset = index.wrapping_sub(row_start);
        let (x, z) = if offset < side {
            (side_minus_one, offset)
        } else {
            (offset.wrapping_sub(side), side_minus_one)
        };
        let stride = scale.wrapping_add(gap);
        Cell::new(x.wrapping_mul(stride), base_y, z.wrapping_mul(stride))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    // Ported from CellLayoutTest.java:11-18
    #[test]
    fn allocation_is_stable_and_unique() {
        let mut seen = HashSet::new();
        for index in 0..500 {
            let cell = CellLayout::cell(index, 320, 8, 64);
            assert_eq!(cell.min_y(), 64);
            assert!(
                seen.insert((cell.min_x(), cell.min_z())),
                "duplicate cell at index {index}: {cell:?}"
            );
        }
    }

    // Ported from CellLayoutTest.java:20-25
    #[test]
    fn starts_in_expected_square_spiral_rings() {
        assert_eq!(CellLayout::cell(0, 320, 8, 64), Cell::new(0, 64, 0));
        assert_eq!(CellLayout::cell(1, 320, 8, 64), Cell::new(328, 64, 0));
        assert_eq!(CellLayout::cell(2, 320, 8, 64), Cell::new(328, 64, 328));
        assert_eq!(CellLayout::cell(3, 320, 8, 64), Cell::new(0, 64, 328));
    }

    // Spec §17 #1: `scale` parameter is allocation stride, spacing is stride + gap
    #[test]
    fn quirk_cell_layout_stride_plus_gap() {
        let c1 = CellLayout::cell(1, 320, 24, 64);
        assert_eq!(c1, Cell::new(344, 64, 0));
        assert_eq!(c1.center_x(32), 344 + 16);
        assert_eq!(c1.center_z(32), 16);
        assert_eq!(Cell::new(0, 64, 0).center_x(-7), -3); // truncating division toward zero
    }

    // Spec §17 #3: Ring row walks from x = 0 upward, not back from corner (not a true spiral)
    #[test]
    fn quirk_cell_layout_row_walks_from_zero_not_spiral() {
        let expected = [
            (0, (0, 0)),
            (1, (1, 0)),
            (2, (1, 1)),
            (3, (0, 1)),
            (4, (2, 0)),
            (5, (2, 1)),
            (6, (2, 2)),
            (7, (0, 2)),
            (8, (1, 2)),
            (9, (3, 0)),
        ];
        for (idx, (gx, gz)) in expected {
            let cell = CellLayout::cell(idx, 1, 0, 0);
            assert_eq!((cell.min_x(), cell.min_z()), (gx, gz), "index {idx}");
        }
        // Negative index quirk (§1.1): sqrt(neg) = NaN -> side = 1 -> (0, index)
        assert_eq!(CellLayout::cell(-5, 10, 0, 64), Cell::new(0, 64, -50));
    }
}
