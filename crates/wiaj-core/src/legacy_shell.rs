//! Legacy "padding" barrier shell geometry (pre-Plan 15).
//!
//! Under the old padding model, the one-block-thick barrier shell lay **inside** every cell box
//! (local layers `0` and `S - 1` on every exposed cell face). Kept here exclusively for Stage B
//! migration: stripping padding barriers from `WJS1` snapshots, classifying padding-era chunks
//! during live migration, and handling the top-cap / floor-cap exception (Plan 15 Z6–Z7).
//!
//! All active runtime code uses the margin shell ([`crate::boundary::is_margin_shell`],
//! [`crate::shell::shell_fills`]).

use crate::assembly::{Cell, JarAssembly};
use crate::interior_geo::CellGeo;
use crate::materialize::sample_fills;
use crate::shell::Fill;

/// Returns whether the interior block at `(local_x, local_y, local_z)` inside `cell` was part of
/// the legacy padding barrier shell (local layer `0` or `scale - 1` on an exposed cell face).
///
/// Evaluates each of the six faces independently without allocation and without consulting
/// diagonal neighbors.
///
/// Java: `InteriorBoundary.isBarrier`.
#[must_use]
pub fn is_padding_shell(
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

/// World-coordinate wrapper around [`is_padding_shell`]: returns whether `(x, y, z)` lies inside
/// `geo`'s cell boxes on a legacy padding shell layer.
#[must_use]
pub fn is_padding_shell_block(geo: &CellGeo, x: i32, y: i32, z: i32) -> bool {
    if geo.scale <= 0 {
        return false;
    }
    let rel_x = i64::from(x) - i64::from(geo.min[0]);
    let rel_y = i64::from(y) - i64::from(geo.min[1]);
    let rel_z = i64::from(z) - i64::from(geo.min[2]);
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
    let (Ok(lx), Ok(ly), Ok(lz)) = (
        i32::try_from(rel_x % s),
        i32::try_from(rel_y % s),
        i32::try_from(rel_z % s),
    ) else {
        return false;
    };
    is_padding_shell(&geo.assembly, Cell::new(cx, cy, cz), geo.scale, lx, ly, lz)
}

/// Computes the inclusive legacy padding barrier cuboids for `geo` clipped to chunk
/// `(chunk_x, chunk_z)` and vertical range `[min_y, max_y]`.
///
/// The union of all returned fills equals the exact set of blocks in that chunk (within
/// `[min_y, max_y]`) where [`is_padding_shell_block`] is `true`, pairwise disjoint.
#[must_use]
pub fn padding_shell_fills(
    geo: &CellGeo,
    chunk_x: i32,
    chunk_z: i32,
    min_y: i32,
    max_y: i32,
) -> Vec<Fill> {
    if geo.scale <= 0 || min_y > max_y {
        return Vec::new();
    }

    let chunk_min_x = i64::from(chunk_x) << 4;
    let chunk_max_x = chunk_min_x + 15;
    let chunk_min_z = i64::from(chunk_z) << 4;
    let chunk_max_z = chunk_min_z + 15;
    let clip_min_y = i64::from(min_y);
    let clip_max_y = i64::from(max_y);

    let (bbox_min, bbox_max) = geo.block_bounds();
    if i64::from(bbox_max[0]) < chunk_min_x
        || i64::from(bbox_min[0]) > chunk_max_x
        || i64::from(bbox_max[2]) < chunk_min_z
        || i64::from(bbox_min[2]) > chunk_max_z
        || i64::from(bbox_max[1]) < clip_min_y
        || i64::from(bbox_min[1]) > clip_max_y
    {
        return Vec::new();
    }

    let s = i64::from(geo.scale);
    let origin_x = i64::from(geo.min[0]);
    let origin_y = i64::from(geo.min[1]);
    let origin_z = i64::from(geo.min[2]);

    let mut fills = Vec::new();

    for &cell in geo.assembly.cells() {
        let x0 = origin_x + i64::from(cell.x) * s;
        let x1 = x0 + s - 1;
        if x1 < chunk_min_x || x0 > chunk_max_x {
            continue;
        }
        let z0 = origin_z + i64::from(cell.z) * s;
        let z1 = z0 + s - 1;
        if z1 < chunk_min_z || z0 > chunk_max_z {
            continue;
        }
        let y0 = origin_y + i64::from(cell.y) * s;
        let y1 = y0 + s - 1;
        if y1 < clip_min_y || y0 > clip_max_y {
            continue;
        }

        let neg_y = !geo.assembly.contains(cell.x, cell.y.wrapping_sub(1), cell.z);
        let pos_y = !geo.assembly.contains(cell.x, cell.y.wrapping_add(1), cell.z);
        let neg_x = !geo.assembly.contains(cell.x.wrapping_sub(1), cell.y, cell.z);
        let pos_x = !geo.assembly.contains(cell.x.wrapping_add(1), cell.y, cell.z);
        let neg_z = !geo.assembly.contains(cell.x, cell.y, cell.z.wrapping_sub(1));
        let pos_z = !geo.assembly.contains(cell.x, cell.y, cell.z.wrapping_add(1));

        if neg_y {
            push_clipped(
                &mut fills,
                [x0, y0, z0],
                [x1, y0, z1],
                chunk_min_x,
                chunk_max_x,
                clip_min_y,
                clip_max_y,
                chunk_min_z,
                chunk_max_z,
            );
        }
        if pos_y && !(neg_y && y0 == y1) {
            push_clipped(
                &mut fills,
                [x0, y1, z0],
                [x1, y1, z1],
                chunk_min_x,
                chunk_max_x,
                clip_min_y,
                clip_max_y,
                chunk_min_z,
                chunk_max_z,
            );
        }

        let y_lo = if neg_y { y0 + 1 } else { y0 };
        let y_hi = if pos_y { y1 - 1 } else { y1 };
        if y_lo > y_hi {
            continue;
        }

        if neg_x {
            push_clipped(
                &mut fills,
                [x0, y_lo, z0],
                [x0, y_hi, z1],
                chunk_min_x,
                chunk_max_x,
                clip_min_y,
                clip_max_y,
                chunk_min_z,
                chunk_max_z,
            );
        }
        if pos_x && !(neg_x && x0 == x1) {
            push_clipped(
                &mut fills,
                [x1, y_lo, z0],
                [x1, y_hi, z1],
                chunk_min_x,
                chunk_max_x,
                clip_min_y,
                clip_max_y,
                chunk_min_z,
                chunk_max_z,
            );
        }

        let x_lo = if neg_x { x0 + 1 } else { x0 };
        let x_hi = if pos_x { x1 - 1 } else { x1 };
        if x_lo > x_hi {
            continue;
        }

        if neg_z {
            push_clipped(
                &mut fills,
                [x_lo, y_lo, z0],
                [x_hi, y_hi, z0],
                chunk_min_x,
                chunk_max_x,
                clip_min_y,
                clip_max_y,
                chunk_min_z,
                chunk_max_z,
            );
        }
        if pos_z && !(neg_z && z0 == z1) {
            push_clipped(
                &mut fills,
                [x_lo, y_lo, z1],
                [x_hi, y_hi, z1],
                chunk_min_x,
                chunk_max_x,
                clip_min_y,
                clip_max_y,
                chunk_min_z,
                chunk_max_z,
            );
        }
    }

    fills
}

/// Up to `max` deterministic world positions spread over the legacy padding shell fills of chunk
/// `(cx, cz)`, used by Stage B migration to recognize padding-materialized chunks.
#[must_use]
pub fn padding_shell_sample(
    geo: &CellGeo,
    cx: i32,
    cz: i32,
    min_y: i32,
    max_y: i32,
    max: usize,
) -> Vec<[i32; 3]> {
    let fills = padding_shell_fills(geo, cx, cz, min_y, max_y);
    sample_fills(&fills, max)
}

#[allow(clippy::too_many_arguments)]
fn push_clipped(
    out: &mut Vec<Fill>,
    min: [i64; 3],
    max: [i64; 3],
    chunk_min_x: i64,
    chunk_max_x: i64,
    clip_min_y: i64,
    clip_max_y: i64,
    chunk_min_z: i64,
    chunk_max_z: i64,
) {
    let x0 = min[0].max(chunk_min_x);
    let x1 = max[0].min(chunk_max_x);
    if x0 > x1 {
        return;
    }
    let y0 = min[1].max(clip_min_y);
    let y1 = max[1].min(clip_max_y);
    if y0 > y1 {
        return;
    }
    let z0 = min[2].max(chunk_min_z);
    let z1 = max[2].min(chunk_max_z);
    if z0 > z1 {
        return;
    }
    let (Ok(min_x), Ok(min_y), Ok(min_z), Ok(max_x), Ok(max_y), Ok(max_z)) = (
        i32::try_from(x0),
        i32::try_from(y0),
        i32::try_from(z0),
        i32::try_from(x1),
        i32::try_from(y1),
        i32::try_from(z1),
    ) else {
        return;
    };
    out.push(Fill {
        min: [min_x, min_y, min_z],
        max: [max_x, max_y, max_z],
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::assembly::JarPart;
    use std::collections::HashSet;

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

        assert!(is_padding_shell(&assembly, upper, SCALE, 0, 0, 2));
        assert!(!is_padding_shell(&assembly, upper, SCALE, 1, 0, 2));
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

        assert!(is_padding_shell(&assembly, upper, SCALE, 2, 0, 0));
        assert!(!is_padding_shell(&assembly, upper, SCALE, 2, 0, 1));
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

        assert!(is_padding_shell(&assembly, cell, SCALE, 0, 2, 0));
    }

    // Ported from InteriorBoundaryTest.java:45-55
    #[test]
    fn keeps_interior_of_shared_faces_open() {
        let assembly = JarAssembly::new(vec![
            JarPart::new(0, 0, 0, 2, 1, 1).unwrap(),
            JarPart::new(1, 1, 0, 1, 1, 1).unwrap(),
        ])
        .unwrap();

        assert!(!is_padding_shell(&assembly, Cell::new(1, 0, 0), SCALE, 0, 2, 2));
        assert!(!is_padding_shell(&assembly, Cell::new(1, 1, 0), SCALE, 2, 0, 2));
    }

    // Spec §17 #30: Each face judged independently; diagonal neighbors never consulted
    #[test]
    fn quirk_interior_boundary_independent_faces_no_diagonals() {
        let assembly = JarAssembly::new(vec![
            JarPart::new(0, 0, 0, 1, 1, 1).unwrap(),
            JarPart::new(1, 0, 1, 1, 1, 1).unwrap(),
        ])
        .unwrap();
        let cell = Cell::new(0, 0, 0);
        assert!(is_padding_shell(&assembly, cell, SCALE, 4, 2, 4));
        assert!(!is_padding_shell(&assembly, cell, SCALE, 2, 2, 2));
    }

    #[test]
    fn padding_fills_and_sample_match_padding_predicate() {
        let geo = CellGeo {
            min: [0, 64, 0],
            scale: 16,
            assembly: JarAssembly::single(),
        };
        let fills = padding_shell_fills(&geo, 0, 0, -64, 319);
        let mut from_fills = HashSet::new();
        for f in &fills {
            for x in f.min[0]..=f.max[0] {
                for y in f.min[1]..=f.max[1] {
                    for z in f.min[2]..=f.max[2] {
                        assert!(from_fills.insert((x, y, z)), "overlap at ({x},{y},{z})");
                    }
                }
            }
        }
        let mut expected = HashSet::new();
        for x in 0..16 {
            for y in 64..80 {
                for z in 0..16 {
                    if is_padding_shell_block(&geo, x, y, z) {
                        expected.insert((x, y, z));
                    }
                }
            }
        }
        assert_eq!(from_fills, expected);
        let sample = padding_shell_sample(&geo, 0, 0, -64, 319, 32);
        assert!(!sample.is_empty() && sample.len() <= 32);
        for p in sample {
            assert!(is_padding_shell_block(&geo, p[0], p[1], p[2]));
        }
    }
}
