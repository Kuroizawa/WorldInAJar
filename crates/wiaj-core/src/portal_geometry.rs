//! Interior block positions touching the playable side of a jar's portal wall.
//!
//! Java: `PortalAttachmentGeometry`.

use crate::assembly::{Cell, JarAssembly};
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
    /// Lists every playable interior-world block directly behind the margin portal wall plane
    /// (local layer `0` for North/West, `scale - 1` for South/East, full `S × S` face per exposed
    /// cell in the door wall plane).
    ///
    /// Validates `portal_face` is horizontal before checking `scale < 1`. Ignores `door_cell.y`
    /// and includes every outer-wall cell in the same wall plane across the assembly.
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
        if scale < 1 {
            return Ok(Vec::new());
        }
        let normal_x = portal_face.mod_x();
        let normal_z = portal_face.mod_z();
        let along_x = normal_z != 0;
        let depth_local = if normal_x < 0 || normal_z < 0 {
            0
        } else {
            scale.wrapping_sub(1)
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

    fn rect_z(x0: i32, y0: i32, z: i32, s: i32) -> HashSet<BlockPosition> {
        (0..s)
            .flat_map(|dx| (0..s).map(move |dy| pos(x0 + dx, y0 + dy, z)))
            .collect()
    }

    fn rect_x(x: i32, y0: i32, z0: i32, s: i32) -> HashSet<BlockPosition> {
        (0..s)
            .flat_map(|dz| (0..s).map(move |dy| pos(x, y0 + dy, z0 + dz)))
            .collect()
    }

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
            rect_z(10, 20, 30, 4)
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
            rect_z(10, 20, 33, 4)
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
            rect_x(10, 20, 30, 4)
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
            rect_x(13, 20, 30, 4)
        );
    }

    #[test]
    fn non_positive_scale_has_no_attachment_blocks_and_scale_1_and_2_work() {
        assert_eq!(
            as_set(
                PortalAttachmentGeometry::touching_interior_face(
                    &JarAssembly::single(),
                    ORIGIN_CELL,
                    10,
                    20,
                    30,
                    0,
                    Face::North
                )
                .unwrap()
            ),
            HashSet::new()
        );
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
            rect_z(10, 20, 30, 2)
        );
    }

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
        assert_eq!(positions.len(), 25);
        assert!(positions.contains(&pos(0, 0, 0)));
        assert!(positions.contains(&pos(4, 4, 0)));
    }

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
        assert_eq!(positions.len(), 50);
        assert!(positions.contains(&pos(0, 0, 0)));
        assert!(positions.contains(&pos(scale, 0, 0)));
        assert!(positions.contains(&pos(2 * scale - 1, scale - 1, 0)));
    }

    #[test]
    fn quirk_touching_interior_face_validates_before_scale_and_ignores_door_y() {
        // Vertical face rejected even when scale < 1
        let err = PortalAttachmentGeometry::touching_interior_face(
            &JarAssembly::single(),
            ORIGIN_CELL,
            0,
            0,
            0,
            0,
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
        assert_eq!(positions.len(), 32);
        assert!(positions.contains(&pos(0, 0, 0)));
        assert!(positions.contains(&pos(3, 7, 0)));
    }
}
