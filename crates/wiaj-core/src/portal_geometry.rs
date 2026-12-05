//! Interior block positions touching the playable side of a jar's portal wall.
//!
//! Java: `PortalAttachmentGeometry`.

use crate::assembly::{Cell, JarAssembly};
use crate::boundary::InteriorBoundary;
use crate::error::CoreError;
use crate::face::Face;

/// An integer interior-world block position.
///
/// Java: `PortalAttachmentGeometry.BlockPosition`.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
pub struct BlockPosition {
    /// Block X coordinate.
    pub x: i32,
    /// Block Y coordinate.
    pub y: i32,
    /// Block Z coordinate.
    pub z: i32,
}

impl BlockPosition {
    /// Creates a new block position.
    ///
    /// Java: `new PortalAttachmentGeometry.BlockPosition(x, y, z)`.
    #[must_use]
    pub const fn new(x: i32, y: i32, z: i32) -> Self {
        Self { x, y, z }
    }
}

/// Pure geometry for blocks touching the playable side of an interior portal surface.
///
/// Java: `PortalAttachmentGeometry`.
pub struct PortalAttachmentGeometry;

impl PortalAttachmentGeometry {
    /// Lists every playable interior-world block directly behind the portal wall plane.
    ///
    /// Validates `portal_face` is horizontal before checking `scale <= 2`. Ignores `door_cell.y`
    /// and includes every outer-wall cell in the same wall plane across the assembly.
    ///
    /// Java: `PortalAttachmentGeometry.touchingInteriorFace`.
    pub fn touching_interior_face(
        assembly: &JarAssembly,
        door_cell: Cell,
        origin_x: i32,
        origin_y: i32,
        origin_z: i32,
        scale: i32,
        portal_face: Face,
    ) -> Result<Vec<BlockPosition>, CoreError> {
        if !portal_face.is_horizontal() {
            return Err(CoreError::InvalidArgument(format!(
                "Portal face must be horizontal: {portal_face}"
            )));
        }
        if scale <= 2 {
            return Ok(Vec::new());
        }
        let normal_x = portal_face.mod_x();
        let normal_z = portal_face.mod_z();
        let along_x = normal_z != 0;
        let depth_local = if normal_x < 0 || normal_z < 0 {
            1
        } else {
            scale.wrapping_sub(2)
        };
        let mut positions = Vec::new();
        for &cell in assembly.cells() {
            let same_plane = if along_x {
                cell.z == door_cell.z
            } else {
                cell.x == door_cell.x
            };
            if !same_plane {
                continue;
            }
            if assembly.contains(
                cell.x.wrapping_add(normal_x),
                cell.y,
                cell.z.wrapping_add(normal_z),
            ) {
                continue;
            }
            let base_x = origin_x.wrapping_add(cell.x.wrapping_mul(scale));
            let base_y = origin_y.wrapping_add(cell.y.wrapping_mul(scale));
            let base_z = origin_z.wrapping_add(cell.z.wrapping_mul(scale));
            for vertical in 0..scale {
                for lateral in 0..scale {
                    let local_x = if along_x { lateral } else { depth_local };
                    let local_z = if along_x { depth_local } else { lateral };
                    if InteriorBoundary::is_barrier(
                        assembly, cell, scale, local_x, vertical, local_z,
                    ) {
                        continue;
                    }
                    positions.push(BlockPosition::new(
                        base_x.wrapping_add(local_x),
                        base_y.wrapping_add(vertical),
                        base_z.wrapping_add(local_z),
                    ));
                }
            }
        }
        Ok(positions)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::assembly::JarPart;
    use std::collections::HashSet;

    const ORIGIN_CELL: Cell = Cell::new(0, 0, 0);

    fn pos(x: i32, y: i32, z: i32) -> BlockPosition {
        BlockPosition::new(x, y, z)
    }

    fn as_set(v: Vec<BlockPosition>) -> HashSet<BlockPosition> {
        v.into_iter().collect()
    }

    // Ported from PortalAttachmentGeometryTest.java:15-33
    #[test]
    fn finds_every_block_touching_the_open_interior_face() {
        let single = JarAssembly::single();
        assert_eq!(
            as_set(
                PortalAttachmentGeometry::touching_interior_face(
                    &single,
                    ORIGIN_CELL,
                    10,
                    20,
                    30,
                    4,
                    Face::North
                )
                .unwrap()
            ),
            HashSet::from([
                pos(11, 21, 31),
                pos(12, 21, 31),
                pos(11, 22, 31),
                pos(12, 22, 31)
            ])
        );
        assert_eq!(
            as_set(
                PortalAttachmentGeometry::touching_interior_face(
                    &single,
                    ORIGIN_CELL,
                    10,
                    20,
                    30,
                    4,
                    Face::South
                )
                .unwrap()
            ),
            HashSet::from([
                pos(11, 21, 32),
                pos(12, 21, 32),
                pos(11, 22, 32),
                pos(12, 22, 32)
            ])
        );
        assert_eq!(
            as_set(
                PortalAttachmentGeometry::touching_interior_face(
                    &single,
                    ORIGIN_CELL,
                    10,
                    20,
                    30,
                    4,
                    Face::West
                )
                .unwrap()
            ),
            HashSet::from([
                pos(11, 21, 31),
                pos(11, 21, 32),
                pos(11, 22, 31),
                pos(11, 22, 32)
            ])
        );
        assert_eq!(
            as_set(
                PortalAttachmentGeometry::touching_interior_face(
                    &single,
                    ORIGIN_CELL,
                    10,
                    20,
                    30,
                    4,
                    Face::East
                )
                .unwrap()
            ),
            HashSet::from([
                pos(12, 21, 31),
                pos(12, 21, 32),
                pos(12, 22, 31),
                pos(12, 22, 32)
            ])
        );
    }

    // Ported from PortalAttachmentGeometryTest.java:35-39
    #[test]
    fn faces_without_an_interior_opening_have_no_attachment_blocks() {
        assert_eq!(
            as_set(
                PortalAttachmentGeometry::touching_interior_face(
                    &JarAssembly::single(),
                    ORIGIN_CELL,
                    10,
                    20,
                    30,
                    2,
                    Face::North
                )
                .unwrap()
            ),
            HashSet::new()
        );
    }

    // Ported from PortalAttachmentGeometryTest.java:41-46
    #[test]
    fn rejects_vertical_portal_faces() {
        let err = PortalAttachmentGeometry::touching_interior_face(
            &JarAssembly::single(),
            ORIGIN_CELL,
            10,
            20,
            30,
            4,
            Face::Up,
        )
        .unwrap_err();
        assert_eq!(
            err,
            CoreError::InvalidArgument("Portal face must be horizontal: UP".to_owned())
        );
    }

    // Ported from PortalAttachmentGeometryTest.java:48-57
    #[test]
    fn includes_corners_of_the_room_against_the_side_walls() {
        let positions = as_set(
            PortalAttachmentGeometry::touching_interior_face(
                &JarAssembly::single(),
                ORIGIN_CELL,
                0,
                0,
                0,
                5,
                Face::North,
            )
            .unwrap(),
        );
        assert!(positions.contains(&pos(1, 1, 1)));
        assert!(positions.contains(&pos(3, 3, 1)));
    }

    // Ported from PortalAttachmentGeometryTest.java:59-73
    #[test]
    fn includes_hoppers_across_adjoining_cells_of_a_combined_wall() {
        let assembly = JarAssembly::rectangle(2, 1).unwrap();
        let scale = 5;
        let positions = as_set(
            PortalAttachmentGeometry::touching_interior_face(
                &assembly,
                ORIGIN_CELL,
                0,
                0,
                0,
                scale,
                Face::North,
            )
            .unwrap(),
        );
        assert!(positions.contains(&pos(scale, 1, 1)));
        assert!(positions.contains(&pos(2 * scale - 2, 3, 1)));
    }

    // Spec §17 #32: Face validated before scale <= 2 check; doorCell.y ignored
    #[test]
    fn quirk_touching_interior_face_validates_before_scale_and_ignores_door_y() {
        // Vertical face rejected even when scale <= 2
        let err = PortalAttachmentGeometry::touching_interior_face(
            &JarAssembly::single(),
            ORIGIN_CELL,
            0,
            0,
            0,
            1,
            Face::Down,
        )
        .unwrap_err();
        assert_eq!(
            err,
            CoreError::InvalidArgument("Portal face must be horizontal: DOWN".to_owned())
        );

        // Two vertically stacked cells: doorCell.y = 99 still includes both y=0 and y=1 cells in z=0 plane
        let stacked = JarAssembly::new(vec![
            JarPart::new(0, 0, 0, 1, 1, 1).unwrap(),
            JarPart::new(0, 1, 0, 1, 1, 1).unwrap(),
        ])
        .unwrap();
        let positions = as_set(
            PortalAttachmentGeometry::touching_interior_face(
                &stacked,
                Cell::new(0, 99, 0),
                0,
                0,
                0,
                4,
                Face::North,
            )
            .unwrap(),
        );
        assert!(positions.contains(&pos(1, 1, 1)));
        assert!(positions.contains(&pos(1, 6, 1)));
    }
}
