//! Portal doorway clog detection from outside-block collision boxes.
//!
//! Java: `DoorwayCollision`.

use crate::error::CoreError;
use crate::face::Face;

/// Axis-aligned bounding box in block-local `[0, 1]` coordinates.
///
/// Java: `org.bukkit.util.BoundingBox`.
#[derive(Copy, Clone, Debug, PartialEq)]
pub struct Aabb {
    /// Minimum corner `[min_x, min_y, min_z]`.
    pub min: [f64; 3],
    /// Maximum corner `[max_x, max_y, max_z]`.
    pub max: [f64; 3],
}

impl Aabb {
    /// Creates an AABB from explicit minimum and maximum coordinates.
    ///
    /// Java: `new BoundingBox(minX, minY, minZ, maxX, maxY, maxZ)`.
    #[must_use]
    pub const fn new(
        min_x: f64,
        min_y: f64,
        min_z: f64,
        max_x: f64,
        max_y: f64,
        max_z: f64,
    ) -> Self {
        Self {
            min: [min_x, min_y, min_z],
            max: [max_x, max_y, max_z],
        }
    }

    /// Strict overlap test (touching faces/edges do not overlap).
    ///
    /// Java: `BoundingBox.overlaps`.
    #[must_use]
    pub fn overlaps(&self, other: &Self) -> bool {
        self.min[0] < other.max[0]
            && self.max[0] > other.min[0]
            && self.min[1] < other.max[1]
            && self.max[1] > other.min[1]
            && self.min[2] < other.max[2]
            && self.max[2] > other.min[2]
    }
}

/// Portal doorway clog detector.
///
/// Java: `DoorwayCollision`.
pub struct DoorwayCollision;

impl DoorwayCollision {
    /// Height below which floor coverings / slabs do not clog a portal (`0.5`).
    ///
    /// Java: `DoorwayCollision.STEP_HEIGHT`.
    pub const STEP_HEIGHT: f64 = 0.5;

    /// Depth of the opening test slab adjacent to the jar face (`1.0 / 16.0`).
    ///
    /// Java: `DoorwayCollision.FACE_DEPTH`.
    pub const FACE_DEPTH: f64 = 1.0 / 16.0;

    /// Returns whether any block-local collision box in `collision_boxes` clogs the portal
    /// facing `outward_face`.
    ///
    /// Java: `DoorwayCollision.blocksPortal`.
    pub fn blocks_portal(collision_boxes: &[Aabb], outward_face: Face) -> Result<bool, CoreError> {
        let opening = match outward_face {
            Face::North => Aabb::new(0.0, Self::STEP_HEIGHT, 1.0 - Self::FACE_DEPTH, 1.0, 1.0, 1.0),
            Face::South => Aabb::new(0.0, Self::STEP_HEIGHT, 0.0, 1.0, 1.0, Self::FACE_DEPTH),
            Face::West => Aabb::new(1.0 - Self::FACE_DEPTH, Self::STEP_HEIGHT, 0.0, 1.0, 1.0, 1.0),
            Face::East => Aabb::new(0.0, Self::STEP_HEIGHT, 0.0, Self::FACE_DEPTH, 1.0, 1.0),
            Face::Up | Face::Down => {
                return Err(CoreError::InvalidArgument(format!(
                    "Portal face must be horizontal: {outward_face}"
                )));
            }
        };
        Ok(collision_boxes.iter().any(|b| opening.overlaps(b)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn b(min_x: f64, min_y: f64, min_z: f64, max_x: f64, max_y: f64, max_z: f64) -> Aabb {
        Aabb::new(min_x, min_y, min_z, max_x, max_y, max_z)
    }

    // Ported from DoorwayCollisionTest.java:13-21
    #[test]
    fn full_blocks_clog_every_portal_face() {
        let full_block = [b(0.0, 0.0, 0.0, 1.0, 1.0, 1.0)];

        assert!(DoorwayCollision::blocks_portal(&full_block, Face::North).unwrap());
        assert!(DoorwayCollision::blocks_portal(&full_block, Face::South).unwrap());
        assert!(DoorwayCollision::blocks_portal(&full_block, Face::West).unwrap());
        assert!(DoorwayCollision::blocks_portal(&full_block, Face::East).unwrap());
    }

    // Ported from DoorwayCollisionTest.java:23-31
    #[test]
    fn floor_coverings_and_shallow_snow_do_not_clog() {
        assert!(
            !DoorwayCollision::blocks_portal(&[b(0.0, 0.0, 0.0, 1.0, 1.0 / 16.0, 1.0)], Face::East)
                .unwrap()
        );
        assert!(
            !DoorwayCollision::blocks_portal(&[b(0.0, 0.0, 0.0, 1.0, 0.5, 1.0)], Face::East)
                .unwrap()
        );
        assert!(
            DoorwayCollision::blocks_portal(&[b(0.0, 0.0, 0.0, 1.0, 9.0 / 16.0, 1.0)], Face::East)
                .unwrap()
        );
    }

    // Ported from DoorwayCollisionTest.java:33-44
    #[test]
    fn door_only_clogs_when_its_current_shape_reaches_portal_side() {
        assert!(
            DoorwayCollision::blocks_portal(&[b(0.0, 0.0, 0.0, 3.0 / 16.0, 1.0, 1.0)], Face::East)
                .unwrap()
        );
        assert!(
            !DoorwayCollision::blocks_portal(
                &[b(13.0 / 16.0, 0.0, 0.0, 1.0, 1.0, 1.0)],
                Face::East
            )
            .unwrap()
        );

        assert!(
            DoorwayCollision::blocks_portal(&[b(0.0, 0.0, 0.0, 1.0, 1.0, 3.0 / 16.0)], Face::South)
                .unwrap()
        );
        assert!(
            !DoorwayCollision::blocks_portal(
                &[b(0.0, 0.0, 13.0 / 16.0, 1.0, 1.0, 1.0)],
                Face::South
            )
            .unwrap()
        );
    }

    // Ported from DoorwayCollisionTest.java:46-56
    #[test]
    fn trapdoor_uses_open_orientation_and_closed_half() {
        assert!(
            DoorwayCollision::blocks_portal(&[b(0.0, 0.0, 0.0, 3.0 / 16.0, 1.0, 1.0)], Face::East)
                .unwrap()
        );
        assert!(
            !DoorwayCollision::blocks_portal(
                &[b(13.0 / 16.0, 0.0, 0.0, 1.0, 1.0, 1.0)],
                Face::East
            )
            .unwrap()
        );
        assert!(
            !DoorwayCollision::blocks_portal(&[b(0.0, 0.0, 0.0, 1.0, 3.0 / 16.0, 1.0)], Face::East)
                .unwrap()
        );
        assert!(
            DoorwayCollision::blocks_portal(&[b(0.0, 13.0 / 16.0, 0.0, 1.0, 1.0, 1.0)], Face::East)
                .unwrap()
        );
    }

    // Spec §17 #31: Strict overlap (touching at y=0.5 or 1/16 from face does not clog); rejects vertical faces
    #[test]
    fn quirk_doorway_collision_strict_overlap() {
        // Touching exact x = 1/16 on EAST face does not clog
        assert!(
            !DoorwayCollision::blocks_portal(&[b(1.0 / 16.0, 0.5, 0.0, 1.0, 1.0, 1.0)], Face::East)
                .unwrap()
        );
        assert!(!DoorwayCollision::blocks_portal(&[], Face::North).unwrap());
        let err = DoorwayCollision::blocks_portal(&[], Face::Up).unwrap_err();
        assert_eq!(
            err,
            CoreError::InvalidArgument("Portal face must be horizontal: UP".to_owned())
        );
    }
}
