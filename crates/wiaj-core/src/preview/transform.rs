//! Display transforms of the exterior preview (spec04 §11.1, §11.2) and the portal side test.
//!
//! Java: `PreviewService.spawnExteriorBlocks`, `portalTransformation`, `onPortalSide`,
//! `PreviewServiceTest`. All matrices the plugin builds are `translation x axis-aligned scale`, so a
//! transform is just `(translation, scale)`; both rotations stay identity.

use crate::face::Face;
use crate::preview::sample::Sample;
use crate::record::JarRecord;

/// Inset of the miniature from the jar's glass (`PS:986`, `epsilon = 0.0005f`). Java shrank every
/// cube by this on each side, which left a `2e` gap between neighbouring cubes (dark lines across
/// the miniature); the port shrinks the grid as a whole instead (plan 17, see
/// [`exterior_block_transform`]), so the inset stays only at the glass.
pub const EXTERIOR_EPSILON: f32 = 0.0005;
/// Distance of the portal plane from the door tile origin before the viewer-specific inset
/// (`PS:1010`, `0.501f`).
pub const PORTAL_PLANE_OFFSET: f32 = 0.501;
/// Portal inset for viewers on the door side (`FRONT_PORTAL_INWARD`).
pub const FRONT_PORTAL_INWARD: f32 = 0.2;
/// Portal inset for viewers not on the door side (`BACK_PORTAL_INWARD`, negative = pushed out).
pub const BACK_PORTAL_INWARD: f32 = -0.1;
/// A viewer must be this far in front of the door plane to count as "door side"
/// (`PORTAL_SIDE_SWITCH_OFFSET`).
pub const PORTAL_SIDE_SWITCH_OFFSET: f64 = 0.1;

/// Entity position of every miniature block display of a jar: `(jx + 0.5, jy, jz + 0.5)`
/// (spec04 §11.1; `jar` is the jar's outside origin block).
#[must_use]
pub fn exterior_origin(jar: &JarRecord) -> [f64; 3] {
    let o = jar.outside_origin();
    [f64::from(o[0]) + 0.5, f64::from(o[1]), f64::from(o[2]) + 0.5]
}

/// Entity position of the portal-face display: the raw jar origin block corner (`PS:996`).
#[must_use]
pub fn portal_origin(jar: &JarRecord) -> [f64; 3] {
    let o = jar.outside_origin();
    [f64::from(o[0]), f64::from(o[1]), f64::from(o[2])]
}

/// Start of grid line `i` along one axis of the miniature, relative to the jar part's corner:
/// `e + i * unit'` with `unit' = (1 - 2e) / scale`. One block of the jar holds `scale` cubes that
/// span `[e, 1 - e]`; a combined jar keeps the same step, so each further part drifts by `2e`
/// (at most `(2n - 1) e` = 0.0085 block short of the far glass for the largest jar, n = 9).
fn grid_line(i: i32, scale: i32) -> f32 {
    let e = EXTERIOR_EPSILON;
    let unit = (1.0_f32 - 2.0 * e) / scale.max(1) as f32;
    e + i as f32 * unit
}

/// `(translation, scale)` of one miniature block, relative to [`exterior_origin`].
///
/// The grid is shrunk as a whole, not each cube (plan 17, a deviation from Java `PS:986`):
/// cube `x` spans grid lines `x .. x + 1` ([`grid_line`]), so neighbours share their faces exactly
/// and the inset `e` stays only between the miniature and the jar's glass. Both ends of a cube
/// come from the same expression (`edge = next line - this line`, in `f32`), so rounding cannot
/// open a gap wider than one ulp (about `6e-8` block). Coincident faces of two neighbours point in
/// opposite directions, so back-face culling draws one of them: no z-fighting (translucent cubes
/// show their inner faces as before).
#[must_use]
pub fn exterior_block_transform(sample: &Sample, scale: i32) -> ([f32; 3], [f32; 3]) {
    let [x, y, z] = sample.local;
    let (x0, y0, z0) = (grid_line(x, scale), grid_line(y, scale), grid_line(z, scale));
    let (x1, y1, z1) = (
        grid_line(x.saturating_add(1), scale),
        grid_line(y.saturating_add(1), scale),
        grid_line(z.saturating_add(1), scale),
    );
    let translation = [-0.5_f32 + x0, y0, -0.5_f32 + z0];
    (translation, [x1 - x0, y1 - y0, z1 - z0])
}

/// `axis` property of the exterior portal display: `x` for a north/south door, else `z`
/// (`PS:1189-1194`). `None` for a vertical door face (a jar never has one).
#[must_use]
pub const fn portal_axis(door: Face) -> Option<&'static str> {
    match door {
        Face::North | Face::South => Some("x"),
        Face::East | Face::West => Some("z"),
        Face::Up | Face::Down => None,
    }
}

/// Translation of the portal display (scale is 1) for a viewer-specific `inward`:
/// `tile = door cell offset`, `offset = 0.501 - inward`, pushed along the door normal
/// (NORTH `-z`, SOUTH `+z`, WEST `-x`, EAST `+x`). Vertical doors keep the tile position.
#[must_use]
pub fn portal_transform(door: Face, door_cell: [i32; 3], inward: f32) -> [f32; 3] {
    let tile = [door_cell[0] as f32, door_cell[1] as f32, door_cell[2] as f32];
    let offset = PORTAL_PLANE_OFFSET - inward;
    match door {
        Face::North => [tile[0], tile[1], tile[2] - offset],
        Face::South => [tile[0], tile[1], tile[2] + offset],
        Face::West => [tile[0] - offset, tile[1], tile[2]],
        Face::East => [tile[0] + offset, tile[1], tile[2]],
        Face::Up | Face::Down => tile,
    }
}

/// `onPortalSide`: whether a viewer at `viewer_xz` is on the door side of the portal in block
/// column `portal_xz` (`jar origin + door cell`). Y is ignored; a 0.1 dead zone applies.
#[must_use]
pub fn on_portal_side(viewer_xz: [f64; 2], portal_xz: [i32; 2], face: Face) -> bool {
    let plane_x = f64::from(portal_xz[0])
        + match face {
            Face::East => 1.0,
            Face::West => 0.0,
            _ => 0.5,
        };
    let plane_z = f64::from(portal_xz[1])
        + match face {
            Face::South => 1.0,
            Face::North => 0.0,
            _ => 0.5,
        };
    let dx = viewer_xz[0] - plane_x;
    let dz = viewer_xz[1] - plane_z;
    dx * f64::from(face.mod_x()) + dz * f64::from(face.mod_z()) > PORTAL_SIDE_SWITCH_OFFSET
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::assembly::JarAssembly;
    use crate::ids::JarId;
    use crate::record::JarRecord;

    // Ported from PreviewServiceTest.java:11-25 (`onPortalSide`).
    #[test]
    fn portal_side_east_portals() {
        // viewer (11.2, 5.5): door side of an EAST portal at block x=10 (plane x=11) ...
        assert!(on_portal_side([11.2, 5.5], [10, 5], Face::East));
        // ... but not of one at x=12 (plane x=13).
        assert!(!on_portal_side([11.2, 5.5], [12, 5], Face::East));
    }

    #[test]
    fn portal_side_west_portals() {
        // viewer (9.8, 5.5): door side of a WEST portal at x=10 (plane x=10) ...
        assert!(on_portal_side([9.8, 5.5], [10, 5], Face::West));
        // ... but not of an EAST portal at x=10 (plane x=11).
        assert!(!on_portal_side([9.8, 5.5], [10, 5], Face::East));
    }

    #[test]
    fn portal_side_north_and_south_and_dead_zone() {
        // NORTH door at z=20: plane z=20, door side is z < 19.9.
        assert!(on_portal_side([3.5, 19.0], [3, 20], Face::North));
        assert!(!on_portal_side([3.5, 19.95], [3, 20], Face::North));
        assert!(!on_portal_side([3.5, 21.0], [3, 20], Face::North));
        // SOUTH door at z=20: plane z=21, door side is z > 21.1.
        assert!(on_portal_side([3.5, 22.0], [3, 20], Face::South));
        assert!(!on_portal_side([3.5, 21.05], [3, 20], Face::South));
        // Just inside the 0.1 dead zone is not "door side", just outside it is.
        assert!(!on_portal_side([3.5, 21.09], [3, 20], Face::South));
        assert!(on_portal_side([3.5, 21.11], [3, 20], Face::South));
    }

    #[test]
    fn portal_transform_for_each_door_face() {
        let cell = [2, 1, 3];
        let front = FRONT_PORTAL_INWARD; // offset 0.301
        let back = BACK_PORTAL_INWARD; // offset 0.601
        let approx = |a: [f32; 3], b: [f32; 3]| a.iter().zip(b).all(|(x, y)| (x - y).abs() < 1e-5);
        assert!(approx(portal_transform(Face::North, cell, front), [2.0, 1.0, 3.0 - 0.301]));
        assert!(approx(portal_transform(Face::North, cell, back), [2.0, 1.0, 3.0 - 0.601]));
        assert!(approx(portal_transform(Face::South, cell, front), [2.0, 1.0, 3.0 + 0.301]));
        assert!(approx(portal_transform(Face::South, cell, back), [2.0, 1.0, 3.0 + 0.601]));
        assert!(approx(portal_transform(Face::West, cell, front), [2.0 - 0.301, 1.0, 3.0]));
        assert!(approx(portal_transform(Face::West, cell, back), [2.0 - 0.601, 1.0, 3.0]));
        assert!(approx(portal_transform(Face::East, cell, front), [2.0 + 0.301, 1.0, 3.0]));
        assert!(approx(portal_transform(Face::East, cell, back), [2.0 + 0.601, 1.0, 3.0]));
        // inward 0 is the 0.501 base offset.
        assert!(approx(portal_transform(Face::East, [0; 3], 0.0), [0.501, 0.0, 0.0]));
    }

    #[test]
    fn portal_axis_per_door_face() {
        assert_eq!(portal_axis(Face::North), Some("x"));
        assert_eq!(portal_axis(Face::South), Some("x"));
        assert_eq!(portal_axis(Face::East), Some("z"));
        assert_eq!(portal_axis(Face::West), Some("z"));
        assert_eq!(portal_axis(Face::Up), None);
    }

    #[test]
    fn exterior_grid_is_shrunk_as_a_whole() {
        let e = EXTERIOR_EPSILON;
        // scale 4: unit' = (1 - 2e) / 4; block (1, 2, 3).
        let unit = (1.0_f32 - 2.0 * e) / 4.0;
        let (t, s) = exterior_block_transform(&Sample::new([1, 2, 3], 1), 4);
        let close = |a: f32, b: f32| (a - b).abs() < 1e-6;
        assert!(close(t[0], -0.5 + e + unit));
        assert!(close(t[1], e + 2.0 * unit));
        assert!(close(t[2], -0.5 + e + 3.0 * unit));
        assert!(s.iter().all(|&v| close(v, unit)));
        // The first cube starts e inside the glass, the last of a single jar ends e inside it.
        let (t0, _) = exterior_block_transform(&Sample::new([0, 0, 0], 1), 4);
        assert!(close(t0[0], -0.5 + e) && close(t0[1], e));
        let (t3, s3) = exterior_block_transform(&Sample::new([3, 3, 3], 1), 4);
        assert!(close(t3[0] + s3[0], 0.5 - e) && close(t3[1] + s3[1], 1.0 - e));
        // scale 1: one cube per jar part, the whole block less e per side (Java's size); the cube
        // of the next part of a combined jar starts where this one ends (Java: 2e further on).
        let (t1, s1) = exterior_block_transform(&Sample::new([0, 0, 0], 1), 1);
        assert!(close(t1[0], -0.5 + e) && close(t1[1], e) && close(t1[2], -0.5 + e));
        assert!(s1.iter().all(|&v| close(v, 1.0 - 2.0 * e)));
        let (t2, _) = exterior_block_transform(&Sample::new([1, 0, 1], 1), 1);
        assert!(close(t2[0], 0.5 - e) && close(t2[2], 0.5 - e));
    }

    #[test]
    fn neighbouring_cubes_share_faces_for_every_scale_and_size() {
        let e = EXTERIOR_EPSILON;
        for scale in [1, 2, 3, 4, 5, 8, 16, 32] {
            // Up to the largest combined jar (9 parts) along each axis.
            let n = 9 * scale;
            for i in 0..n {
                let (t, s) = exterior_block_transform(&Sample::new([i, i, i], 1), scale);
                let (tn, _) = exterior_block_transform(&Sample::new([i + 1, i + 1, i + 1], 1), scale);
                for a in 0..3 {
                    // No gap and no overlap wider than f32 rounding.
                    assert!((t[a] + s[a] - tn[a]).abs() < 1e-6, "scale {scale} cube {i} axis {a}");
                    assert!(s[a] > 0.0);
                }
            }
            // The far end of a 9-part jar stays inside its glass: inset between e and 17e.
            let (tl, sl) = exterior_block_transform(&Sample::new([n - 1, n - 1, n - 1], 1), scale);
            let far = 9.0 - (tl[1] + sl[1]);
            assert!(far > e * 0.99 && far < 17.0 * e * 1.01, "scale {scale}: far inset {far}");
        }
    }

    #[test]
    fn origins_come_from_the_jar_origin_block() {
        let jar = JarRecord::new(
            JarId::from_u128(1),
            None,
            "world".to_owned(),
            10,
            64,
            -20,
            Some(Face::South),
            0,
            0,
            0,
            0,
            2,
            JarAssembly::single().parts().to_vec(),
            true,
        )
        .unwrap();
        assert_eq!(exterior_origin(&jar), [10.5, 64.0, -19.5]);
        assert_eq!(portal_origin(&jar), [10.0, 64.0, -20.0]);
    }
}
