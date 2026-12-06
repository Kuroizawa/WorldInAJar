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

    /// Closed-form O(1) inverse of [`Self::cell`]: returns the cell index whose `pitch`-sized
    /// square `[min_x, min_x + pitch) × [min_z, min_z + pitch)` contains `(x, z)`, or `None` for
    /// non-positive `pitch`, negative coordinates, or indices overflowing `i32`.
    #[must_use]
    pub fn index_at(x: i32, z: i32, pitch: i32) -> Option<i32> {
        index_at(x, z, pitch)
    }

    /// Returns up to 3 distinct cell indices whose room or margin shell can contain column `(x, z)`.
    ///
    /// A jar's west (`min_x - 1`) and north (`min_z - 1`) margin slabs lie one block outside its
    /// own pitch square (in the previous pitch square, or at `-1` for ring-0 cells). Probing
    /// `(x, z)`, `(x + 1, z)`, and `(x, z + 1)` finds every cell that can own `(x, z)` as either a
    /// room block or a face-adjacent margin shell block (provided `cell_gap >= 2`).
    #[must_use]
    pub fn cells_near(x: i32, z: i32, pitch: i32) -> [Option<i32>; 3] {
        cells_near(x, z, pitch)
    }

    /// Returns all distinct cell indices whose room or margin shell can intersect chunk `(cx, cz)`.
    #[must_use]
    pub fn cells_for_chunk(cx: i32, cz: i32, pitch: i32) -> Vec<i32> {
        cells_for_chunk(cx, cz, pitch)
    }
}

fn grid_index(gx: i64, gz: i64) -> Option<i32> {
    if gx < 0 || gz < 0 {
        return None;
    }
    let ring = gx.max(gz);
    let row_start = ring.checked_mul(ring)?;
    let idx = if gx == ring {
        row_start.checked_add(gz)?
    } else {
        row_start
            .checked_add(ring)?
            .checked_add(1)?
            .checked_add(gx)?
    };
    i32::try_from(idx).ok()
}

fn index_at_i64(x: i64, z: i64, pitch: i32) -> Option<i32> {
    if pitch <= 0 || x < 0 || z < 0 {
        return None;
    }
    let p = i64::from(pitch);
    grid_index(x / p, z / p)
}

/// Closed-form O(1) inverse of [`CellLayout::cell`].
///
/// Maps any non-negative block column `(x, z)` to the monotonic cell index whose `pitch`-sized
/// square `[min_x, min_x + pitch) × [min_z, min_z + pitch)` contains it (`pitch = stride + gap`).
/// Returns `None` if `pitch <= 0`, `x < 0`, `z < 0`, or the resulting index overflows `i32`.
#[must_use]
pub fn index_at(x: i32, z: i32, pitch: i32) -> Option<i32> {
    index_at_i64(i64::from(x), i64::from(z), pitch)
}

/// Returns up to 3 deduplicated cell indices that can own block column `(x, z)` as either a room
/// block or a face-adjacent margin shell block (`{index_at(x, z), index_at(x + 1, z),
/// index_at(x, z + 1)}`).
///
/// Returned `Some` entries are packed toward the front of the array. Valid whenever `cell_gap >= 2`.
#[must_use]
pub fn cells_near(x: i32, z: i32, pitch: i32) -> [Option<i32>; 3] {
    let x = i64::from(x);
    let z = i64::from(z);
    let candidates = [
        index_at_i64(x, z, pitch),
        index_at_i64(x + 1, z, pitch),
        index_at_i64(x, z + 1, pitch),
    ];
    let mut out = [None; 3];
    let mut len = 0;
    for cand in candidates.into_iter().flatten() {
        let dup = out.iter().take(len).any(|&prev| prev == Some(cand));
        if !dup
            && let Some(slot) = out.get_mut(len)
        {
            *slot = Some(cand);
            len += 1;
        }
    }
    out
}

/// Returns all distinct cell indices whose pitch square overlaps chunk `(cx, cz)` directly or via
/// a face-adjacent west (`x + 1`) or north (`z + 1`) margin slab.
#[must_use]
pub fn cells_for_chunk(cx: i32, cz: i32, pitch: i32) -> Vec<i32> {
    if pitch <= 0 {
        return Vec::new();
    }
    let p = i64::from(pitch);
    let x0 = i64::from(cx) << 4;
    let x1 = x0 + 15;
    let z0 = i64::from(cz) << 4;
    let z1 = z0 + 15;

    let mut out = Vec::new();
    let mut push_rect = |rx0: i64, rx1: i64, rz0: i64, rz1: i64| {
        if rx1 < 0 || rz1 < 0 {
            return;
        }
        let gx0 = rx0.max(0) / p;
        let gx1 = rx1 / p;
        let gz0 = rz0.max(0) / p;
        let gz1 = rz1 / p;
        for gx in gx0..=gx1 {
            for gz in gz0..=gz1 {
                if let Some(idx) = grid_index(gx, gz)
                    && !out.contains(&idx)
                {
                    out.push(idx);
                }
            }
        }
    };

    // Own pitch square + west (-X) margin slabs (shifted +1 in X).
    push_rect(x0, x1 + 1, z0, z1);
    // North (-Z) margin slabs (shifted +1 in Z).
    push_rect(x0, x1, z0, z1 + 1);
    out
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

    #[test]
    fn index_at_round_trips_corners_and_center_for_0_to_5000() {
        let stride = 320;
        let gap = 24;
        let pitch = stride + gap;
        let base_y = 64;
        for index in 0..5000 {
            let cell = CellLayout::cell(index, stride, gap, base_y);
            let samples = [
                (cell.min_x, cell.min_z),
                (cell.min_x + pitch - 1, cell.min_z),
                (cell.min_x, cell.min_z + pitch - 1),
                (cell.min_x + pitch - 1, cell.min_z + pitch - 1),
                (cell.min_x + pitch / 2, cell.min_z + pitch / 2),
            ];
            for (x, z) in samples {
                assert_eq!(
                    index_at(x, z, pitch),
                    Some(index),
                    "index {index} sample ({x}, {z})"
                );
            }
        }
    }

    #[test]
    fn index_at_rejects_negative_and_invalid_inputs() {
        assert_eq!(index_at(-1, 0, 344), None);
        assert_eq!(index_at(0, -1, 344), None);
        assert_eq!(index_at(-100, -100, 344), None);
        assert_eq!(index_at(0, 0, 0), None);
        assert_eq!(index_at(0, 0, -10), None);
        // Very large coordinate overflowing i32 index returns None instead of panicking.
        assert_eq!(index_at(i32::MAX, i32::MAX, 1), None);
    }

    #[test]
    fn index_at_property_10000_random_columns() {
        let stride = 320;
        let gap = 24;
        let pitch = stride + gap;
        let base_y = 64;
        let mut state: u64 = 0x5EED_CAFE_1234_5678;
        let mut next_u64 = || {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            state
        };

        for _ in 0..10_000 {
            // Mix negative, small, medium, and large coordinates.
            let x = ((next_u64() % 4_000_000) as i32) - 500_000;
            let z = ((next_u64() % 4_000_000) as i32) - 500_000;
            match index_at(x, z, pitch) {
                Some(idx) => {
                    assert!(x >= 0 && z >= 0, "Some({idx}) for negative ({x}, {z})");
                    let cell = CellLayout::cell(idx, stride, gap, base_y);
                    assert!(
                        x >= cell.min_x && x < cell.min_x + pitch,
                        "x={x} not in [{}, {}) for idx={idx}",
                        cell.min_x,
                        cell.min_x + pitch
                    );
                    assert!(
                        z >= cell.min_z && z < cell.min_z + pitch,
                        "z={z} not in [{}, {}) for idx={idx}",
                        cell.min_z,
                        cell.min_z + pitch
                    );
                }
                None => {
                    assert!(
                        x < 0 || z < 0,
                        "unexpected None for in-range non-negative ({x}, {z})"
                    );
                }
            }
        }
    }

    #[test]
    fn cells_near_finds_west_and_north_margin_slabs_across_pitch_boundaries() {
        let pitch = 848; // default 320 + 528
        // Cell 0 origin is (0, 0): west slab at x=-1, north slab at z=-1.
        assert_eq!(cells_near(-1, 0, pitch), [Some(0), None, None]);
        assert_eq!(cells_near(0, -1, pitch), [Some(0), None, None]);
        // Corner (-1, -1) is diagonal-only -> no cell owns it.
        assert_eq!(cells_near(-1, -1, pitch), [None, None, None]);
        assert_eq!(cells_near(-2, 0, pitch), [None, None, None]);

        // Cell 1 origin is (848, 0): west slab at (847, 5) sits in cell 0's pitch square!
        let near_c1_west = cells_near(pitch - 1, 5, pitch);
        assert_eq!(near_c1_west, [Some(0), Some(1), None]);

        // Cell 3 origin is (0, 848): north slab at (5, 847) sits in cell 0's pitch square!
        let near_c3_north = cells_near(5, pitch - 1, pitch);
        assert_eq!(near_c3_north, [Some(0), Some(3), None]);

        // Corner of cell 0's pitch square (847, 847) is adjacent to cell 1 (+X) and cell 3 (+Z),
        // NOT cell 2 (diagonal).
        let near_corner = cells_near(pitch - 1, pitch - 1, pitch);
        assert_eq!(near_corner, [Some(0), Some(1), Some(3)]);

        // Interior of cell 0's square returns only cell 0 (deduped).
        assert_eq!(cells_near(10, 10, pitch), [Some(0), None, None]);
    }

    #[test]
    fn cells_for_chunk_matches_union_of_cells_near_over_chunk_columns() {
        let pitches = [10, 16, 344, 848];
        for pitch in pitches {
            for cx in -2..=6 {
                for cz in -2..=6 {
                    let mut expected = HashSet::new();
                    let x0 = cx << 4;
                    let z0 = cz << 4;
                    for x in x0..x0 + 16 {
                        for z in z0..z0 + 16 {
                            for idx in cells_near(x, z, pitch).into_iter().flatten() {
                                expected.insert(idx);
                            }
                        }
                    }
                    let got = cells_for_chunk(cx, cz, pitch);
                    let got_set: HashSet<i32> = got.iter().copied().collect();
                    assert_eq!(
                        got.len(),
                        got_set.len(),
                        "duplicate entries for pitch={pitch} chunk=({cx},{cz}): {got:?}"
                    );
                    assert_eq!(
                        got_set, expected,
                        "mismatch for pitch={pitch} chunk=({cx},{cz})"
                    );
                }
            }
        }
        // Specifically verify chunk (-1, -1) has zero cells and (-1, 0)/(0, -1) find cell 0.
        assert!(cells_for_chunk(-1, -1, 848).is_empty());
        assert_eq!(cells_for_chunk(-1, 0, 848), vec![0]);
        assert_eq!(cells_for_chunk(0, -1, 848), vec![0]);
        // Chunk (52, 0) ends at x=847 = cell 1's west slab -> finds cell 0 and cell 1.
        let mut c52 = cells_for_chunk(52, 0, 848);
        c52.sort_unstable();
        assert_eq!(c52, vec![0, 1]);
    }
}
