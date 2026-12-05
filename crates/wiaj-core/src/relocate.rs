//! Pure occupant relocation mapping for structural changes (Plan 06 C1).
//!
//! Java moved entities together with the block copy (`RegionCopyJob` entity phase, spec02
//! §3.8.4 steps 4–8). Here a structural change allocates a **new cell**, so every occupant of an
//! old cell is mapped to the matching position inside the cell of the jar that now owns that
//! part of the interior.

use crate::assembly::Cell;
use crate::ids::JarId;
use crate::interior_geo::CellGeo;
use std::collections::HashSet;

/// Where the cells of an old interior went: one destination jar per [`RelocTarget`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RelocTarget {
    /// Jar that owns the destination cell.
    pub jar: JarId,
    /// Geometry of the destination cell (`min` is the destination cell's minimum block).
    pub new_geo: CellGeo,
    /// Offset, in assembly cells, of the old assembly origin inside the destination assembly.
    pub offset_cells: [i32; 3],
    /// Cells of the **old** assembly (old coordinates) that moved into this destination.
    pub cells: HashSet<Cell>,
}

/// Maps `pos` (an exact position inside the old cell described by `old_geo`) to the matching
/// position inside the destination cell:
///
/// `new = old_local + offset_cells * scale + new_geo.min` where `old_local = pos - old_geo.min`.
///
/// Returns `None` when `pos` is not finite, lies outside the old assembly's cells, or lies in an
/// old cell that no target received. The caller then falls back to the new jar's entry location.
///
/// Targets are searched in order; the first target containing the old cell wins.
#[must_use]
pub fn relocate(
    old_geo: &CellGeo,
    pos: [f64; 3],
    targets: &[RelocTarget],
) -> Option<(JarId, [f64; 3])> {
    if old_geo.scale <= 0 || !pos.iter().all(|c| c.is_finite()) {
        return None;
    }
    let scale = i64::from(old_geo.scale);
    let mut cell = [0i32; 3];
    for axis in 0..3 {
        let min = i64::from(*old_geo.min.get(axis)?);
        let block = floor_to_i64(*pos.get(axis)?)?;
        let rel = block.checked_sub(min)?;
        if rel < 0 {
            return None;
        }
        *cell.get_mut(axis)? = i32::try_from(rel / scale).ok()?;
    }
    if !old_geo.assembly.contains(cell[0], cell[1], cell[2]) {
        return None;
    }
    let old_cell = Cell::new(cell[0], cell[1], cell[2]);
    let target = targets.iter().find(|t| t.cells.contains(&old_cell))?;
    let mut out = [0.0f64; 3];
    for axis in 0..3 {
        let old_min = f64::from(*old_geo.min.get(axis)?);
        let new_min = f64::from(*target.new_geo.min.get(axis)?);
        let shift = i64::from(*target.offset_cells.get(axis)?).checked_mul(scale)?;
        let mapped = *pos.get(axis)? - old_min + new_min + shift as f64;
        if !mapped.is_finite() {
            return None;
        }
        *out.get_mut(axis)? = mapped;
    }
    Some((target.jar, out))
}

fn floor_to_i64(v: f64) -> Option<i64> {
    let f = v.floor();
    if !f.is_finite() || f < -9.0e15 || f > 9.0e15 {
        return None;
    }
    Some(f as i64)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::assembly::JarAssembly;

    fn jar(n: &str) -> JarId {
        JarId::parse(n).unwrap()
    }

    const A: &str = "5b0c2d0e-6a51-4f0b-9c3e-2f6a1d7e8b90";
    const B: &str = "9a1e7c44-3d2b-4c7e-8f10-b6d5a4c3e2f1";

    fn geo(min: [i32; 3], scale: i32, assembly: JarAssembly) -> CellGeo {
        CellGeo {
            min,
            scale,
            assembly,
        }
    }

    fn cells(list: &[(i32, i32, i32)]) -> HashSet<Cell> {
        list.iter().map(|&(x, y, z)| Cell::new(x, y, z)).collect()
    }

    #[test]
    fn attach_target_moves_by_offset_and_new_min() {
        let old = geo([1000, 64, 2000], 16, JarAssembly::single());
        let new = geo([5000, 64, 6000], 16, JarAssembly::cuboid(2, 1, 1).unwrap());
        let targets = [RelocTarget {
            jar: jar(A),
            new_geo: new,
            offset_cells: [1, 0, 0],
            cells: cells(&[(0, 0, 0)]),
        }];
        let (id, p) = relocate(&old, [1003.5, 66.0, 2007.25], &targets).unwrap();
        assert_eq!(id, jar(A));
        assert_eq!(p, [5000.0 + 3.5 + 16.0, 66.0, 6000.0 + 7.25]);
    }

    #[test]
    fn detach_splits_cells_between_two_targets() {
        // Old jar: two cells side by side. Cell (1,0,0) detached, cell (0,0,0) remains.
        let old = geo([0, 64, 0], 16, JarAssembly::cuboid(2, 1, 1).unwrap());
        let remaining = RelocTarget {
            jar: jar(A),
            new_geo: geo([1000, 64, 0], 16, JarAssembly::single()),
            offset_cells: [0, 0, 0],
            cells: cells(&[(0, 0, 0)]),
        };
        let detached = RelocTarget {
            jar: jar(B),
            new_geo: geo([2000, 64, 0], 16, JarAssembly::single()),
            // detached part sits at old (1,0,0) -> offset -1
            offset_cells: [-1, 0, 0],
            cells: cells(&[(1, 0, 0)]),
        };
        let targets = [remaining, detached];
        let (id_r, p_r) = relocate(&old, [4.0, 65.0, 4.0], &targets).unwrap();
        assert_eq!(id_r, jar(A));
        assert_eq!(p_r, [1004.0, 65.0, 4.0]);
        let (id_d, p_d) = relocate(&old, [20.5, 65.0, 4.0], &targets).unwrap();
        assert_eq!(id_d, jar(B));
        assert_eq!(p_d, [2004.5, 65.0, 4.0]);
    }

    #[test]
    fn position_outside_every_target_is_none() {
        let old = geo([0, 64, 0], 16, JarAssembly::cuboid(2, 1, 1).unwrap());
        let targets = [RelocTarget {
            jar: jar(A),
            new_geo: geo([1000, 64, 0], 16, JarAssembly::single()),
            offset_cells: [0, 0, 0],
            cells: cells(&[(0, 0, 0)]),
        }];
        // Cell (1,0,0) is in no target.
        assert_eq!(relocate(&old, [20.0, 65.0, 4.0], &targets), None);
        // Outside the old assembly entirely (cell (2,0,0), below min, non finite).
        assert_eq!(relocate(&old, [40.0, 65.0, 4.0], &targets), None);
        assert_eq!(relocate(&old, [-1.0, 65.0, 4.0], &targets), None);
        assert_eq!(relocate(&old, [f64::NAN, 65.0, 4.0], &targets), None);
        assert_eq!(relocate(&old, [4.0, 65.0, 4.0], &[]), None);
    }

    #[test]
    fn negative_fractions_floor_correctly() {
        let old = geo([-100, 64, -100], 16, JarAssembly::single());
        let targets = [RelocTarget {
            jar: jar(A),
            new_geo: geo([0, 64, 0], 16, JarAssembly::single()),
            offset_cells: [0, 0, 0],
            cells: cells(&[(0, 0, 0)]),
        }];
        let (_, p) = relocate(&old, [-99.5, 64.0, -85.25], &targets).unwrap();
        assert_eq!(p, [0.5, 64.0, 14.75]);
        // x = -100.5 floors to -101: outside the cell.
        assert_eq!(relocate(&old, [-100.5, 64.0, -90.0], &targets), None);
    }
}
