//! Chunk-clipped margin barrier shell fill planner for generator-built jar interiors.
//!
//! Produces inclusive world-block cuboids whose union equals the exact set of blocks in a chunk
//! where [`crate::boundary::is_margin_shell`] is true, with zero allocation proportional to
//! `scale³`. Slabs are strictly outside every cell box and may overlap only on 1D lines at
//! concave joints between cells.

use crate::interior_geo::CellGeo;

/// Inclusive world-block cuboid `[min[0]..=max[0]] × [min[1]..=max[1]] × [min[2]..=max[2]]`.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
pub struct Fill {
    /// Inclusive minimum world block coordinates `[x, y, z]`.
    pub min: [i32; 3],
    /// Inclusive maximum world block coordinates `[x, y, z]`.
    pub max: [i32; 3],
}

/// Computes the exact list of inclusive margin barrier cuboids for `geo` clipped to chunk
/// `(chunk_x, chunk_z)` and vertical range `[min_y, max_y]`.
///
/// The union of all returned fills is mathematically identical to the set of blocks in that
/// chunk (and within `[min_y, max_y]`) for which [`crate::boundary::is_margin_shell`] returns
/// `true`. For each exposed face of each assembly cell, one `S × S` slab is emitted at local
/// `-1` / `S`; slabs never overlap for convex shapes and overlap only along 1D lines inside
/// missing cells at concave joints.
///
/// Returns an empty `Vec` if the chunk does not touch `geo`'s shell, `geo.scale <= 0`, or
/// `min_y > max_y`.
#[must_use]
pub fn shell_fills(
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

    // Fast bounding-box reject against the margin shell bounds before visiting individual cells.
    let (bbox_min, bbox_max) = geo.shell_bounds();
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
        if x1 + 1 < chunk_min_x || x0 - 1 > chunk_max_x {
            continue;
        }
        let z0 = origin_z + i64::from(cell.z) * s;
        let z1 = z0 + s - 1;
        if z1 + 1 < chunk_min_z || z0 - 1 > chunk_max_z {
            continue;
        }
        let y0 = origin_y + i64::from(cell.y) * s;
        let y1 = y0 + s - 1;
        if y1 + 1 < clip_min_y || y0 - 1 > clip_max_y {
            continue;
        }

        let neg_y = !geo.assembly.contains(cell.x, cell.y.wrapping_sub(1), cell.z);
        let pos_y = !geo.assembly.contains(cell.x, cell.y.wrapping_add(1), cell.z);
        let neg_x = !geo.assembly.contains(cell.x.wrapping_sub(1), cell.y, cell.z);
        let pos_x = !geo.assembly.contains(cell.x.wrapping_add(1), cell.y, cell.z);
        let neg_z = !geo.assembly.contains(cell.x, cell.y, cell.z.wrapping_sub(1));
        let pos_z = !geo.assembly.contains(cell.x, cell.y, cell.z.wrapping_add(1));

        // 1. Floor (-Y) and ceiling (+Y) slabs sit at y0 - 1 and y1 + 1, or fall back to the
        //    Z7 cap layer at clip_min_y / clip_max_y when world vertical bounds leave no margin
        //    room (Plan 15 Z7).
        let mut emitted_floor_y: Option<i64> = None;
        if neg_y {
            let floor_y = if y0 > clip_min_y {
                Some(y0 - 1)
            } else if y1 >= clip_min_y {
                Some(clip_min_y)
            } else {
                None
            };
            if let Some(fy) = floor_y {
                emitted_floor_y = Some(fy);
                push_clipped(
                    &mut fills,
                    [x0, fy, z0],
                    [x1, fy, z1],
                    chunk_min_x,
                    chunk_max_x,
                    clip_min_y,
                    clip_max_y,
                    chunk_min_z,
                    chunk_max_z,
                );
            }
        }
        if pos_y {
            let ceil_y = if y1 < clip_max_y {
                Some(y1 + 1)
            } else if y0 <= clip_max_y {
                Some(clip_max_y)
            } else {
                None
            };
            if let Some(cy) = ceil_y
                && emitted_floor_y != Some(cy)
            {
                push_clipped(
                    &mut fills,
                    [x0, cy, z0],
                    [x1, cy, z1],
                    chunk_min_x,
                    chunk_max_x,
                    clip_min_y,
                    clip_max_y,
                    chunk_min_z,
                    chunk_max_z,
                );
            }
        }

        // 2. West (-X) and East (+X) slabs sit at x0 - 1 and x1 + 1, spanning [y0..=y1] × [z0..=z1].
        if neg_x {
            push_clipped(
                &mut fills,
                [x0 - 1, y0, z0],
                [x0 - 1, y1, z1],
                chunk_min_x,
                chunk_max_x,
                clip_min_y,
                clip_max_y,
                chunk_min_z,
                chunk_max_z,
            );
        }
        if pos_x {
            push_clipped(
                &mut fills,
                [x1 + 1, y0, z0],
                [x1 + 1, y1, z1],
                chunk_min_x,
                chunk_max_x,
                clip_min_y,
                clip_max_y,
                chunk_min_z,
                chunk_max_z,
            );
        }

        // 3. North (-Z) and South (+Z) slabs sit at z0 - 1 and z1 + 1, spanning [x0..=x1] × [y0..=y1].
        if neg_z {
            push_clipped(
                &mut fills,
                [x0, y0, z0 - 1],
                [x1, y1, z0 - 1],
                chunk_min_x,
                chunk_max_x,
                clip_min_y,
                clip_max_y,
                chunk_min_z,
                chunk_max_z,
            );
        }
        if pos_z {
            push_clipped(
                &mut fills,
                [x0, y0, z1 + 1],
                [x1, y1, z1 + 1],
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
    use crate::assembly::{JarAssembly, JarPart};
    use crate::boundary::{is_cap_shell, is_margin_shell, is_margin_shell_in_world};
    use std::collections::HashSet;

    fn brute_force_barriers(
        geo: &CellGeo,
        cx: i32,
        cz: i32,
        min_y: i32,
        max_y: i32,
    ) -> HashSet<(i32, i32, i32)> {
        let mut set = HashSet::new();
        let x_start = cx << 4;
        let z_start = cz << 4;
        let (bmin, bmax) = geo.shell_bounds();
        let x0 = bmin[0].max(x_start);
        let x1 = bmax[0].min(x_start + 15);
        let z0 = bmin[2].max(z_start);
        let z1 = bmax[2].min(z_start + 15);
        let y0 = bmin[1].max(min_y);
        let y1 = bmax[1].min(max_y);
        for x in x0..=x1 {
            for y in y0..=y1 {
                for z in z0..=z1 {
                    if is_margin_shell_in_world(geo, x, y, z, min_y, max_y) {
                        set.insert((x, y, z));
                    }
                }
            }
        }
        set
    }

    #[test]
    fn single_cell_scale_32_uses_at_most_6_fills_per_chunk() {
        let assembly = JarAssembly::new(vec![JarPart::new(0, 0, 0, 1, 1, 1).unwrap()]).unwrap();
        let geo = CellGeo {
            min: [0, 64, 0],
            scale: 32,
            assembly,
        };
        let (cx0, cz0, cx1, cz1) = geo.shell_chunk_range();
        assert_eq!((cx0, cz0, cx1, cz1), (-1, -1, 2, 2));
        let mut non_empty_chunks = 0;
        for cx in cx0..=cx1 {
            for cz in cz0..=cz1 {
                let fills = shell_fills(&geo, cx, cz, -64, 319);
                let is_corner = (cx == -1 || cx == 2) && (cz == -1 || cz == 2);
                if is_corner {
                    assert!(
                        fills.is_empty(),
                        "corner chunk ({cx},{cz}) must have no margin shell fills"
                    );
                } else {
                    non_empty_chunks += 1;
                    assert!(
                        !fills.is_empty() && fills.len() <= 6,
                        "chunk ({cx},{cz}) fill count = {}",
                        fills.len()
                    );
                }
                let expected = brute_force_barriers(&geo, cx, cz, -64, 319);
                let mut actual = HashSet::new();
                for f in &fills {
                    for x in f.min[0]..=f.max[0] {
                        for y in f.min[1]..=f.max[1] {
                            for z in f.min[2]..=f.max[2] {
                                assert!(
                                    actual.insert((x, y, z)),
                                    "overlapping fill at ({x},{y},{z})"
                                );
                                assert!(
                                    !geo.contains_block(x, y, z),
                                    "shell block inside room at ({x},{y},{z})"
                                );
                            }
                        }
                    }
                }
                assert_eq!(actual, expected, "chunk ({cx},{cz})");
            }
        }
        // 4 content chunks (floor + ceiling) + 8 wall chunks = 12 touching chunks.
        assert_eq!(non_empty_chunks, 12);
        // Non-touching chunks yield empty vec.
        assert!(shell_fills(&geo, 3, 0, -64, 319).is_empty());
        assert!(shell_fills(&geo, -2, 0, -64, 319).is_empty());
    }

    #[test]
    fn property_200_random_assemblies_match_brute_force_and_enclose_room() {
        let mut seed: u64 = 0xA11_5EED_0000_0200;
        let mut next = || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed
        };

        for case_idx in 0..200 {
            let target_parts = 1 + (next() % 6) as usize;
            let mut occupied = HashSet::new();
            let mut parts = Vec::new();
            let mut attempts = 0;
            while parts.len() < target_parts && attempts < 40 {
                attempts += 1;
                let x = (next() % 3) as i32;
                let y = (next() % 3) as i32;
                let z = (next() % 3) as i32;
                let w = 1 + (next() % (3 - x as u64)) as i32;
                let h = 1 + (next() % (3 - y as u64)) as i32;
                let d = 1 + (next() % (3 - z as u64)) as i32;
                let mut overlaps = false;
                'check: for cx in x..x + w {
                    for cy in y..y + h {
                        for cz in z..z + d {
                            if occupied.contains(&(cx, cy, cz)) {
                                overlaps = true;
                                break 'check;
                            }
                        }
                    }
                }
                if overlaps {
                    continue;
                }
                for cx in x..x + w {
                    for cy in y..y + h {
                        for cz in z..z + d {
                            occupied.insert((cx, cy, cz));
                        }
                    }
                }
                parts.push(JarPart::new(x, y, z, w, h, d).unwrap());
            }
            if parts.is_empty() {
                parts.push(JarPart::new(0, 0, 0, 1, 1, 1).unwrap());
            }
            let assembly = JarAssembly::new(parts).unwrap();
            let scale = if case_idx % 2 == 0 { 5 } else { 16 };
            let min_x = ((next() % 31) as i32) * 3;
            let min_z = ((next() % 31) as i32) * 3;
            let geo = CellGeo {
                min: [min_x, 64, min_z],
                scale,
                assembly,
            };

            let (cx0, cz0, cx1, cz1) = geo.shell_chunk_range();
            // Exercise both full vertical coverage and world-capped (Z7) windows across cases.
            let (min_y, max_y) = if case_idx % 3 == 0 {
                (64, 64 + 3 * scale - 1)
            } else {
                (63, 64 + 3 * scale)
            };
            let (bmin, bmax) = geo.block_bounds();
            let uncapped = min_y < bmin[1] && max_y > bmax[1];

            for cx in cx0..=cx1 {
                for cz in cz0..=cz1 {
                    let fills = shell_fills(&geo, cx, cz, min_y, max_y);
                    let expected = brute_force_barriers(&geo, cx, cz, min_y, max_y);
                    let mut actual = HashSet::new();
                    let mut total_written: usize = 0;

                    for f in &fills {
                        assert!(f.min[0] <= f.max[0]);
                        assert!(f.min[1] <= f.max[1]);
                        assert!(f.min[2] <= f.max[2]);
                        assert!(f.min[0] >= (cx << 4) && f.max[0] <= (cx << 4) + 15);
                        assert!(f.min[2] >= (cz << 4) && f.max[2] <= (cz << 4) + 15);
                        assert!(f.min[1] >= min_y && f.max[1] <= max_y);
                        for x in f.min[0]..=f.max[0] {
                            for y in f.min[1]..=f.max[1] {
                                for z in f.min[2]..=f.max[2] {
                                    // Property: no shell position lies inside any cell box unless
                                    // it is a Z7 floor-cap / top-cap layer.
                                    if uncapped {
                                        assert!(
                                            !geo.contains_block(x, y, z),
                                            "case {case_idx}: uncapped shell fill overlapped room at ({x},{y},{z})"
                                        );
                                    } else {
                                        assert!(
                                            !geo.contains_block(x, y, z)
                                                || is_cap_shell(&geo, x, y, z, min_y, max_y),
                                            "case {case_idx}: shell fill overlapped non-cap room at ({x},{y},{z})"
                                        );
                                    }
                                    total_written += 1;
                                    actual.insert((x, y, z));
                                }
                            }
                        }
                    }

                    assert_eq!(
                        actual, expected,
                        "case {case_idx} scale {scale} chunk ({cx},{cz}) mismatch"
                    );
                    // Each empty position has at most 6 face-adjacent occupied cells -> <= 6x overlap.
                    assert!(
                        total_written <= expected.len().saturating_mul(6),
                        "case {case_idx} chunk ({cx},{cz}) overlap exceeded 6x: {total_written} vs {}",
                        expected.len()
                    );
                }
            }

            // Property (inv §6.2): every room block's 6 face neighbours are either room or shell.
            // Check every block for small scale (5) so it stays fast and exhaustive.
            if scale == 5 {
                for x in bmin[0]..=bmax[0] {
                    for y in bmin[1]..=bmax[1] {
                        for z in bmin[2]..=bmax[2] {
                            if !geo.contains_block(x, y, z) {
                                continue;
                            }
                            assert!(
                                !is_margin_shell(&geo, x, y, z),
                                "case {case_idx}: room block ({x},{y},{z}) flagged as shell"
                            );
                            for (nx, ny, nz) in [
                                (x - 1, y, z),
                                (x + 1, y, z),
                                (x, y - 1, z),
                                (x, y + 1, z),
                                (x, y, z - 1),
                                (x, y, z + 1),
                            ] {
                                assert!(
                                    geo.contains_block(nx, ny, nz)
                                        || is_margin_shell(&geo, nx, ny, nz),
                                    "case {case_idx}: room block ({x},{y},{z}) has unsealed neighbour ({nx},{ny},{nz})"
                                );
                            }
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn top_cap_and_floor_cap_fills_match_world_shell_predicate() {
        // Top-cap jar: height 8 * scale 32 from y=64 -> y1 = 319 (world_max_y).
        let top_geo = CellGeo {
            min: [0, 64, 0],
            scale: 32,
            assembly: JarAssembly::new(vec![JarPart::new(0, 0, 0, 1, 8, 1).unwrap()]).unwrap(),
        };
        let top_fills = shell_fills(&top_geo, 0, 0, -64, 319);
        let mut actual = HashSet::new();
        for f in &top_fills {
            for x in f.min[0]..=f.max[0] {
                for y in f.min[1]..=f.max[1] {
                    for z in f.min[2]..=f.max[2] {
                        actual.insert((x, y, z));
                    }
                }
            }
        }
        assert_eq!(actual, brute_force_barriers(&top_geo, 0, 0, -64, 319));
        assert!(actual.contains(&(5, 319, 5)), "top cap at y=319 must be filled");
        assert!(actual.contains(&(5, 63, 5)), "normal margin floor at y=63");

        // Floor-cap jar: base_y = -64, scale 8.
        let floor_geo = CellGeo {
            min: [0, -64, 0],
            scale: 8,
            assembly: JarAssembly::single(),
        };
        let floor_fills = shell_fills(&floor_geo, 0, 0, -64, 319);
        let mut floor_actual = HashSet::new();
        for f in &floor_fills {
            for x in f.min[0]..=f.max[0] {
                for y in f.min[1]..=f.max[1] {
                    for z in f.min[2]..=f.max[2] {
                        floor_actual.insert((x, y, z));
                    }
                }
            }
        }
        assert_eq!(floor_actual, brute_force_barriers(&floor_geo, 0, 0, -64, 319));
        assert!(floor_actual.contains(&(3, -64, 3)), "floor cap at y=-64 must be filled");
        assert!(floor_actual.contains(&(3, -56, 3)), "normal margin ceiling at y=-56");
    }
}
