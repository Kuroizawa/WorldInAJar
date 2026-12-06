//! Pure jar combination (attachment) and detachment geometry planning.
//!
//! Java: `CombinationPlanner`.

use crate::assembly::{Cell, JarAssembly, JarPart};
use crate::error::CoreError;
use crate::face::Face;
use crate::record::JarRecord;
use std::collections::HashSet;

/// One valid candidate placement for attaching a source assembly onto a target jar.
///
/// Java: `CombinationPlanner.AttachmentCandidate`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AttachmentCandidate {
    /// Outside-world X coordinate where source cell `(0, 0, 0)` lands.
    pub source_origin_x: i32,
    /// Outside-world Y coordinate where source cell `(0, 0, 0)` lands.
    pub source_origin_y: i32,
    /// Outside-world Z coordinate where source cell `(0, 0, 0)` lands.
    pub source_origin_z: i32,
    /// Un-normalized combined assembly in outside-world block coordinates
    /// (target parts first, then source parts).
    pub global: JarAssembly,
}

impl AttachmentCandidate {
    /// Outside-world X origin of the source assembly.
    ///
    /// Java: `AttachmentCandidate.sourceOriginX`.
    #[must_use]
    pub const fn source_origin_x(&self) -> i32 {
        self.source_origin_x
    }

    /// Outside-world Y origin of the source assembly.
    ///
    /// Java: `AttachmentCandidate.sourceOriginY`.
    #[must_use]
    pub const fn source_origin_y(&self) -> i32 {
        self.source_origin_y
    }

    /// Outside-world Z origin of the source assembly.
    ///
    /// Java: `AttachmentCandidate.sourceOriginZ`.
    #[must_use]
    pub const fn source_origin_z(&self) -> i32 {
        self.source_origin_z
    }

    /// Combined world-coordinate assembly.
    ///
    /// Java: `AttachmentCandidate.global`.
    #[must_use]
    pub const fn global(&self) -> &JarAssembly {
        &self.global
    }
}

/// Complete plan for detaching one part from a multi-part jar assembly.
///
/// Java: `CombinationPlanner.DetachmentPlan`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DetachmentPlan {
    /// Removed part in the old jar's local coordinates.
    pub detached_part: JarPart,
    /// Old-local X coordinate of the remaining assembly's new origin.
    pub shift_x: i32,
    /// Old-local Y coordinate of the remaining assembly's new origin.
    pub shift_y: i32,
    /// Old-local Z coordinate of the remaining assembly's new origin.
    pub shift_z: i32,
    /// Normalized remaining assembly (part order preserved).
    pub remaining: JarAssembly,
    /// Normalized single-cuboid assembly of the detached part.
    pub detached: JarAssembly,
    /// Detached cells in the **old** jar's local coordinates.
    pub detached_cells: HashSet<Cell>,
    /// Remaining cells in the **old** jar's local coordinates.
    pub remaining_cells: HashSet<Cell>,
    /// Portal face retained by the remaining jar, or `None`.
    pub remaining_portal: Option<Face>,
    /// Remaining jar's portal cell X in its new local coordinates (0 when `remaining_portal` is `None`).
    pub remaining_portal_x: i32,
    /// Remaining jar's portal cell Y in its new local coordinates (0 when `remaining_portal` is `None`).
    pub remaining_portal_y: i32,
    /// Remaining jar's portal cell Z in its new local coordinates (0 when `remaining_portal` is `None`).
    pub remaining_portal_z: i32,
    /// Portal face carried by the detached jar, or `None`.
    pub detached_portal: Option<Face>,
    /// Detached jar's portal cell X in its new local coordinates (0 when `detached_portal` is `None`).
    pub detached_portal_x: i32,
    /// Detached jar's portal cell Y in its new local coordinates (0 when `detached_portal` is `None`).
    pub detached_portal_y: i32,
    /// Detached jar's portal cell Z in its new local coordinates (0 when `detached_portal` is `None`).
    pub detached_portal_z: i32,
}

/// Pure combination and detachment geometry planner.
///
/// Java: `CombinationPlanner`.
pub struct CombinationPlanner;

impl CombinationPlanner {
    /// Computes all geometrically valid attachment placements for `source_assembly` clicked onto
    /// `face` of block `(clicked_x, clicked_y, clicked_z)` belonging to `target`.
    ///
    /// Contact cells are tried in ascending `(y, z, x)` order. Candidates that overlap, overflow,
    /// obstruct `target`'s portal face, or exceed any configured size limit are skipped.
    ///
    /// Java: `CombinationPlanner.attachmentCandidates`.
    #[allow(clippy::too_many_arguments)]
    #[must_use]
    pub fn attachment_candidates(
        target: &JarRecord,
        clicked_x: i32,
        clicked_y: i32,
        clicked_z: i32,
        face: Face,
        source_assembly: &JarAssembly,
        maximum_combined_size: i32,
        maximum_interior_size: i32,
        maximum_interior_height: i32,
    ) -> Vec<AttachmentCandidate> {
        let mut contacts: Vec<Cell> = source_assembly
            .cells()
            .iter()
            .copied()
            .filter(|cell| {
                !source_assembly.contains(
                    cell.x.wrapping_sub(face.mod_x()),
                    cell.y.wrapping_sub(face.mod_y()),
                    cell.z.wrapping_sub(face.mod_z()),
                )
            })
            .collect();
        contacts.sort_by_key(|c| (c.y, c.z, c.x));

        let mut candidates = Vec::new();
        for contact in contacts {
            let source_origin_x = clicked_x
                .wrapping_add(face.mod_x())
                .wrapping_sub(contact.x);
            let source_origin_y = clicked_y
                .wrapping_add(face.mod_y())
                .wrapping_sub(contact.y);
            let source_origin_z = clicked_z
                .wrapping_add(face.mod_z())
                .wrapping_sub(contact.z);

            let mut global_parts =
                Vec::with_capacity(target.parts().len() + source_assembly.parts().len());
            for &part in target.parts() {
                global_parts.push(part.translated(target.x(), target.y(), target.z()));
            }
            for &part in source_assembly.parts() {
                global_parts.push(part.translated(
                    source_origin_x,
                    source_origin_y,
                    source_origin_z,
                ));
            }

            let Ok(global) = JarAssembly::new(global_parts) else {
                continue;
            };

            if let Some(door) = target.door() {
                let portal_x = target.x().wrapping_add(target.door_x());
                let portal_y = target.y().wrapping_add(target.door_y());
                let portal_z = target.z().wrapping_add(target.door_z());
                if global.contains(
                    portal_x.wrapping_add(door.mod_x()),
                    portal_y,
                    portal_z.wrapping_add(door.mod_z()),
                ) {
                    continue;
                }
            }

            let Ok(combined) = global.normalized() else {
                continue;
            };
            if combined.width() > maximum_combined_size
                || combined.height() > maximum_combined_size
                || combined.depth() > maximum_combined_size
                || combined.width().wrapping_mul(target.scale()) > maximum_interior_size
                || combined.height().wrapping_mul(target.scale()) > maximum_interior_height
                || combined.depth().wrapping_mul(target.scale()) > maximum_interior_size
            {
                continue;
            }

            candidates.push(AttachmentCandidate {
                source_origin_x,
                source_origin_y,
                source_origin_z,
                global,
            });
        }
        candidates
    }

    /// Plans detachment of the part occupying local cell `(cell_x, cell_y, cell_z)` in `old_jar`.
    ///
    /// Returns `Ok(None)` when the cell is not in `old_jar` or when `old_jar` has only one part.
    ///
    /// Java: `CombinationPlanner.detach`.
    pub fn detach(
        old_jar: &JarRecord,
        cell_x: i32,
        cell_y: i32,
        cell_z: i32,
    ) -> Result<Option<DetachmentPlan>, CoreError> {
        let Some(detached_part) = old_jar.assembly().part_at(cell_x, cell_y, cell_z) else {
            return Ok(None);
        };
        if old_jar.parts().len() <= 1 {
            return Ok(None);
        }

        let Some(pos) = old_jar.parts().iter().position(|p| *p == detached_part) else {
            return Ok(None);
        };
        let mut remaining_parts = old_jar.parts().to_vec();
        remaining_parts.remove(pos);
        if remaining_parts.is_empty() {
            return Ok(None);
        }

        let remaining_raw = JarAssembly::new(remaining_parts)?;
        let shift_x = remaining_raw.min_x();
        let shift_y = remaining_raw.min_y();
        let shift_z = remaining_raw.min_z();
        let remaining = remaining_raw.normalized()?;
        let detached = JarAssembly::cuboid(
            detached_part.width(),
            detached_part.height(),
            detached_part.depth(),
        )?;

        let mut detached_cells = HashSet::new();
        let end_x = detached_part.x().wrapping_add(detached_part.width());
        let end_y = detached_part.y().wrapping_add(detached_part.height());
        let end_z = detached_part.z().wrapping_add(detached_part.depth());
        for x in detached_part.x()..end_x {
            for y in detached_part.y()..end_y {
                for z in detached_part.z()..end_z {
                    detached_cells.insert(Cell::new(x, y, z));
                }
            }
        }
        let mut remaining_cells: HashSet<Cell> =
            old_jar.assembly().cells().iter().copied().collect();
        for c in &detached_cells {
            remaining_cells.remove(c);
        }

        let portal_detached = old_jar.has_portal()
            && detached_cells.contains(&Cell::new(
                old_jar.door_x(),
                old_jar.door_y(),
                old_jar.door_z(),
            ));
        let remaining_portal = if old_jar.has_portal() && !portal_detached {
            old_jar.door()
        } else {
            None
        };
        let detached_portal = if portal_detached {
            old_jar.door()
        } else {
            None
        };

        let (remaining_portal_x, remaining_portal_y, remaining_portal_z) =
            if remaining_portal.is_some() {
                (
                    old_jar.door_x().wrapping_sub(shift_x),
                    old_jar.door_y().wrapping_sub(shift_y),
                    old_jar.door_z().wrapping_sub(shift_z),
                )
            } else {
                (0, 0, 0)
            };

        let (detached_portal_x, detached_portal_y, detached_portal_z) =
            if detached_portal.is_some() {
                (
                    old_jar.door_x().wrapping_sub(detached_part.x()),
                    old_jar.door_y().wrapping_sub(detached_part.y()),
                    old_jar.door_z().wrapping_sub(detached_part.z()),
                )
            } else {
                (0, 0, 0)
            };

        Ok(Some(DetachmentPlan {
            detached_part,
            shift_x,
            shift_y,
            shift_z,
            remaining,
            detached,
            detached_cells,
            remaining_cells,
            remaining_portal,
            remaining_portal_x,
            remaining_portal_y,
            remaining_portal_z,
            detached_portal,
            detached_portal_x,
            detached_portal_y,
            detached_portal_z,
        }))
    }
}

/// Computes the combined jar's portal for `candidate` as `(face, cell, adopted)`
/// (spec03 §A.31 step 3). `cell` is in the **normalized** combined assembly.
///
/// - Target has a portal: it is kept (`adopted == false`); candidates already guarantee its
///   front cell stays free.
/// - Target has none and `source` has one whose front cell is **not** part of the combined
///   assembly: the source portal is adopted (`adopted == true`).
/// - Otherwise `(None, [0, 0, 0], false)`; the source's portal side, if any, is returned to the
///   player by the caller.
///
/// Java: `JarListener.applyAttachment` steps 3 and 10 (`sourcePortalAdopted`).
#[must_use]
pub fn combined_portal(
    target: &JarRecord,
    source: Option<&JarRecord>,
    candidate: &AttachmentCandidate,
) -> (Option<Face>, [i32; 3], bool) {
    let global = candidate.global();
    let min = [global.min_x(), global.min_y(), global.min_z()];
    if let Some(face) = target.door() {
        return (
            Some(face),
            [
                target.x().wrapping_add(target.door_x()).wrapping_sub(min[0]),
                target.y().wrapping_add(target.door_y()).wrapping_sub(min[1]),
                target.z().wrapping_add(target.door_z()).wrapping_sub(min[2]),
            ],
            false,
        );
    }
    if let Some(src) = source
        && let Some(face) = src.door()
    {
        let gx = candidate.source_origin_x().wrapping_add(src.door_x());
        let gy = candidate.source_origin_y().wrapping_add(src.door_y());
        let gz = candidate.source_origin_z().wrapping_add(src.door_z());
        let front_covered = global.contains(
            gx.wrapping_add(face.mod_x()),
            gy,
            gz.wrapping_add(face.mod_z()),
        );
        if !front_covered {
            return (
                Some(face),
                [
                    gx.wrapping_sub(min[0]),
                    gy.wrapping_sub(min[1]),
                    gz.wrapping_sub(min[2]),
                ],
                true,
            );
        }
    }
    (None, [0, 0, 0], false)
}

/// Placement of the two source assemblies inside the combined (normalized) assembly.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AttachmentOffsets {
    /// Outside-world block of the combined assembly's minimal cell (the combined record origin).
    pub global_min: [i32; 3],
    /// Cell offset of the target assembly inside the combined assembly.
    pub target_offset: [i32; 3],
    /// Cell offset of the source assembly inside the combined assembly.
    pub source_offset: [i32; 3],
}

/// Computes the compose offsets (in assembly cells) for `candidate` (spec03 §A.31 step 5).
#[must_use]
pub fn attachment_offsets(target: &JarRecord, candidate: &AttachmentCandidate) -> AttachmentOffsets {
    let global = candidate.global();
    let min = [global.min_x(), global.min_y(), global.min_z()];
    AttachmentOffsets {
        global_min: min,
        target_offset: [
            target.x().wrapping_sub(min[0]),
            target.y().wrapping_sub(min[1]),
            target.z().wrapping_sub(min[2]),
        ],
        source_offset: [
            candidate.source_origin_x().wrapping_sub(min[0]),
            candidate.source_origin_y().wrapping_sub(min[1]),
            candidate.source_origin_z().wrapping_sub(min[2]),
        ],
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ids::{JarId, PlayerId};

    fn test_jar_id() -> JarId {
        JarId::parse("5b0c2d0e-6a51-4f0b-9c3e-2f6a1d7e8b90").unwrap()
    }

    fn test_player_id() -> PlayerId {
        PlayerId::parse("0f8fad5b-d9cb-469f-a165-70867728950e").unwrap()
    }

    fn jar(parts: Vec<JarPart>) -> JarRecord {
        JarRecord::new(
            test_jar_id(),
            Some(test_player_id()),
            "world",
            10,
            64,
            10,
            None,
            0,
            0,
            0,
            0,
            32,
            parts,
            true,
        )
        .unwrap()
    }

    // Ported from CombinationPlannerTest.java:12-26
    #[test]
    fn calculates_attachment_without_world_access() {
        let target = jar(vec![JarPart::new(0, 0, 0, 1, 1, 1).unwrap()]);

        let candidates = CombinationPlanner::attachment_candidates(
            &target,
            10,
            64,
            10,
            Face::East,
            &JarAssembly::single(),
            9,
            320,
            256,
        );

        assert_eq!(candidates.len(), 1);
        let candidate = &candidates[0];
        assert_eq!(candidate.source_origin_x(), 11);
        assert_eq!(candidate.source_origin_y(), 64);
        assert_eq!(candidate.source_origin_z(), 10);
        assert_eq!(candidate.global().width(), 2);
    }

    // Ported from CombinationPlannerTest.java:28-37
    #[test]
    fn rejects_attachment_beyond_configured_interior_limit() {
        let target = jar(vec![JarPart::new(0, 0, 0, 1, 1, 1).unwrap()]);

        let candidates = CombinationPlanner::attachment_candidates(
            &target,
            10,
            64,
            10,
            Face::East,
            &JarAssembly::single(),
            9,
            32,
            255,
        );

        assert!(candidates.is_empty());

        // Margin ceiling leaves 255 blocks of height above base-y=64 in a 320-high overworld:
        // stacking a 7-tall scale-32 jar to 8 cells (256 blocks) must be rejected.
        let tall = jar(vec![JarPart::new(0, 0, 0, 1, 7, 1).unwrap()]);
        let too_tall = CombinationPlanner::attachment_candidates(
            &tall,
            10,
            64 + 6,
            10,
            Face::Up,
            &JarAssembly::single(),
            9,
            320,
            255,
        );
        assert!(too_tall.is_empty());

        // 6 -> 7 cells (224 <= 255) still fits.
        let fits = jar(vec![JarPart::new(0, 0, 0, 1, 6, 1).unwrap()]);
        let ok = CombinationPlanner::attachment_candidates(
            &fits,
            10,
            64 + 5,
            10,
            Face::Up,
            &JarAssembly::single(),
            9,
            320,
            255,
        );
        assert_eq!(ok.len(), 1);
    }

    // Ported from CombinationPlannerTest.java:39-55
    #[test]
    fn calculates_detachment_and_portal_ownership() {
        let record = JarRecord::new(
            test_jar_id(),
            Some(test_player_id()),
            "world",
            10,
            64,
            10,
            Some(Face::East),
            1,
            0,
            0,
            0,
            32,
            vec![
                JarPart::new(0, 0, 0, 1, 1, 1).unwrap(),
                JarPart::new(1, 0, 0, 1, 1, 1).unwrap(),
            ],
            true,
        )
        .unwrap();

        let plan = CombinationPlanner::detach(&record, 1, 0, 0).unwrap().unwrap();

        assert_eq!(plan.detached_portal, Some(Face::East));
        assert_eq!(plan.remaining_portal, None);
        assert_eq!(plan.detached_cells.len(), 1);
        assert_eq!(plan.remaining_cells.len(), 1);
        assert_eq!(plan.remaining, JarAssembly::single());
        assert_eq!(plan.detached, JarAssembly::single());
    }

    // Spec §17 #8: detach allows leaving a disconnected remainder
    #[test]
    fn quirk_assembly_and_detach_allow_disconnected_parts() {
        let bridge = jar(vec![
            JarPart::new(0, 0, 0, 1, 1, 1).unwrap(),
            JarPart::new(1, 0, 0, 1, 1, 1).unwrap(),
            JarPart::new(2, 0, 0, 1, 1, 1).unwrap(),
        ]);
        let plan = CombinationPlanner::detach(&bridge, 1, 0, 0).unwrap().unwrap();
        assert_eq!(plan.remaining.parts().len(), 2);
        assert!(plan.remaining.contains(0, 0, 0));
        assert!(!plan.remaining.contains(1, 0, 0));
        assert!(plan.remaining.contains(2, 0, 0));
    }

    // Spec §17 #28: attachmentCandidates returns un-normalized world-coord assembly, target parts
    // first then source parts, rejects target portal obstruction, tries contacts in (y, z, x) order
    #[test]
    fn quirk_attachment_candidates_unnormalized_order_and_portal_check() {
        let target_with_east_portal = JarRecord::new(
            test_jar_id(),
            None,
            "world",
            10,
            64,
            10,
            Some(Face::East),
            0,
            0,
            0,
            0,
            32,
            vec![JarPart::new(0, 0, 0, 1, 1, 1).unwrap()],
            true,
        )
        .unwrap();
        // Attaching on EAST covers target's EAST portal -> rejected
        let blocked = CombinationPlanner::attachment_candidates(
            &target_with_east_portal,
            10,
            64,
            10,
            Face::East,
            &JarAssembly::single(),
            9,
            320,
            256,
        );
        assert!(blocked.is_empty());

        // Source 1x2x2 cuboid attached to NORTH of target: contacts have no cell at z+1 (since NORTH is z-1, -face is z+1)
        // Wait: contact condition is !source.contains(c - face). For EAST (+1,0,0), contacts have x=0 -> (0,0,0),(0,0,1),(0,1,0),(0,1,1)
        // Sorted by (y, z, x): (0,0,0), (0,0,1), (0,1,0), (0,1,1)
        let target_plain = jar(vec![JarPart::new(0, 0, 0, 1, 1, 1).unwrap()]);
        let source = JarAssembly::cuboid(1, 2, 2).unwrap();
        let cands = CombinationPlanner::attachment_candidates(
            &target_plain,
            10,
            64,
            10,
            Face::East,
            &source,
            9,
            320,
            256,
        );
        assert_eq!(cands.len(), 4);
        assert_eq!(
            cands
                .iter()
                .map(|c| (c.source_origin_x, c.source_origin_y, c.source_origin_z))
                .collect::<Vec<_>>(),
            vec![(11, 64, 10), (11, 64, 9), (11, 63, 10), (11, 63, 9)]
        );
        // Un-normalized world-coord assembly, target parts first then source parts
        assert_eq!(
            cands[0].global.parts(),
            &[
                JarPart::new(10, 64, 10, 1, 1, 1).unwrap(),
                JarPart::new(11, 64, 10, 1, 2, 2).unwrap(),
            ]
        );
    }

    // Spec §17 #29: DetachmentPlan cell sets are in old coords, assemblies/portals re-based, null portal is 0,0,0
    #[test]
    fn quirk_detach_plan_coordinate_spaces_and_zeroed_null_portal() {
        let record = JarRecord::new(
            test_jar_id(),
            None,
            "world",
            10,
            64,
            10,
            Some(Face::North),
            2,
            1,
            0,
            0,
            32,
            vec![
                JarPart::new(0, 0, 0, 1, 1, 1).unwrap(),
                JarPart::new(2, 1, 0, 1, 1, 1).unwrap(),
            ],
            true,
        )
        .unwrap();
        // Detach (0,0,0): remaining part at (2,1,0) shifts by (2,1,0) and keeps the portal re-based to (0,0,0)
        let plan = CombinationPlanner::detach(&record, 0, 0, 0).unwrap().unwrap();
        assert_eq!((plan.shift_x, plan.shift_y, plan.shift_z), (2, 1, 0));
        assert_eq!(plan.detached_cells, HashSet::from([Cell::new(0, 0, 0)]));
        assert_eq!(plan.remaining_cells, HashSet::from([Cell::new(2, 1, 0)]));
        assert_eq!(plan.remaining_portal, Some(Face::North));
        assert_eq!(
            (plan.remaining_portal_x, plan.remaining_portal_y, plan.remaining_portal_z),
            (0, 0, 0)
        );
        assert_eq!(plan.detached_portal, None);
        assert_eq!(
            (plan.detached_portal_x, plan.detached_portal_y, plan.detached_portal_z),
            (0, 0, 0)
        );
    }
    fn portal_jar(
        id: &str,
        x: i32,
        door: Option<(Face, [i32; 3])>,
        parts: Vec<JarPart>,
        placed: bool,
    ) -> JarRecord {
        let (face, d) = match door {
            Some((f, d)) => (Some(f), d),
            None => (None, [0, 0, 0]),
        };
        JarRecord::new(
            JarId::parse(id).unwrap(),
            None,
            "world",
            x,
            64,
            10,
            face,
            d[0],
            d[1],
            d[2],
            0,
            32,
            parts,
            placed,
        )
        .unwrap()
    }

    const ID_A: &str = "5b0c2d0e-6a51-4f0b-9c3e-2f6a1d7e8b90";
    const ID_B: &str = "9a1e7c44-3d2b-4c7e-8f10-b6d5a4c3e2f1";

    fn one_candidate(target: &JarRecord, source: &JarRecord) -> AttachmentCandidate {
        let mut c = CombinationPlanner::attachment_candidates(
            target,
            target.x(),
            target.y(),
            target.z(),
            Face::East,
            source.assembly(),
            9,
            320,
            256,
        );
        assert!(!c.is_empty());
        c.remove(0)
    }

    #[test]
    fn combined_portal_target_has_portal() {
        let target = portal_jar(
            ID_A,
            10,
            Some((Face::North, [0, 0, 0])),
            vec![JarPart::new(0, 0, 0, 1, 1, 1).unwrap()],
            true,
        );
        let source = portal_jar(
            ID_B,
            0,
            Some((Face::North, [0, 0, 0])),
            vec![JarPart::new(0, 0, 0, 1, 1, 1).unwrap()],
            false,
        );
        let cand = one_candidate(&target, &source);
        let (face, cell, adopted) = combined_portal(&target, Some(&source), &cand);
        assert_eq!(face, Some(Face::North));
        assert_eq!(cell, [0, 0, 0]);
        assert!(!adopted);
    }

    #[test]
    fn combined_portal_target_has_portal_with_offset_origin() {
        // Source is attached on the WEST side: combined min moves, target portal follows.
        let target = portal_jar(
            ID_A,
            10,
            Some((Face::North, [0, 0, 0])),
            vec![JarPart::new(0, 0, 0, 1, 1, 1).unwrap()],
            true,
        );
        let source = portal_jar(
            ID_B,
            0,
            None,
            vec![JarPart::new(0, 0, 0, 1, 1, 1).unwrap()],
            false,
        );
        let cands = CombinationPlanner::attachment_candidates(
            &target,
            10,
            64,
            10,
            Face::West,
            source.assembly(),
            9,
            320,
            256,
        );
        let cand = cands.first().unwrap();
        let (face, cell, adopted) = combined_portal(&target, Some(&source), cand);
        assert_eq!(face, Some(Face::North));
        assert_eq!(cell, [1, 0, 0]);
        assert!(!adopted);
        let offsets = attachment_offsets(&target, cand);
        assert_eq!(offsets.global_min, [9, 64, 10]);
        assert_eq!(offsets.target_offset, [1, 0, 0]);
        assert_eq!(offsets.source_offset, [0, 0, 0]);
    }

    #[test]
    fn combined_portal_source_only_front_free_is_adopted() {
        let target = portal_jar(
            ID_A,
            10,
            None,
            vec![JarPart::new(0, 0, 0, 1, 1, 1).unwrap()],
            true,
        );
        let source = portal_jar(
            ID_B,
            0,
            Some((Face::North, [0, 0, 0])),
            vec![JarPart::new(0, 0, 0, 1, 1, 1).unwrap()],
            false,
        );
        let cand = one_candidate(&target, &source);
        // Source lands at x = 11; its north face is free.
        let (face, cell, adopted) = combined_portal(&target, Some(&source), &cand);
        assert_eq!(face, Some(Face::North));
        assert_eq!(cell, [1, 0, 0]);
        assert!(adopted);
    }

    #[test]
    fn combined_portal_source_only_front_covered_is_not_adopted() {
        // Source is an L (cells (0,0,0) and (0,0,-1)... use a 2-part source whose portal looks at
        // a cell that the combined assembly covers: source portal faces WEST at cell (0,0,0) and
        // the target sits directly west of it.
        let target = portal_jar(
            ID_A,
            10,
            None,
            vec![JarPart::new(0, 0, 0, 1, 1, 1).unwrap()],
            true,
        );
        let source = portal_jar(
            ID_B,
            0,
            Some((Face::West, [0, 0, 0])),
            vec![JarPart::new(0, 0, 0, 1, 1, 1).unwrap()],
            false,
        );
        let cand = one_candidate(&target, &source);
        let (face, cell, adopted) = combined_portal(&target, Some(&source), &cand);
        assert_eq!(face, None);
        assert_eq!(cell, [0, 0, 0]);
        assert!(!adopted);
    }

    #[test]
    fn combined_portal_neither_has_portal() {
        let target = portal_jar(
            ID_A,
            10,
            None,
            vec![JarPart::new(0, 0, 0, 1, 1, 1).unwrap()],
            true,
        );
        let source = portal_jar(
            ID_B,
            0,
            None,
            vec![JarPart::new(0, 0, 0, 1, 1, 1).unwrap()],
            false,
        );
        let cand = one_candidate(&target, &source);
        assert_eq!(
            combined_portal(&target, Some(&source), &cand),
            (None, [0, 0, 0], false)
        );
        assert_eq!(
            combined_portal(&target, None, &cand),
            (None, [0, 0, 0], false)
        );
    }

    #[test]
    fn worst_case_candidate_planning_terminates_within_bounds() {
        // 4x4x4 target + 5x5x5 source fit exactly into the 9-cell limit; 25 contact cells.
        let target = portal_jar(
            ID_A,
            10,
            None,
            vec![JarPart::new(0, 0, 0, 4, 4, 4).unwrap()],
            true,
        );
        let source = JarAssembly::cuboid(5, 5, 5).unwrap();
        let c = CombinationPlanner::attachment_candidates(
            &target, 13, 66, 12, Face::East, &source, 9, 320, 256,
        );
        assert!(c.len() <= 729);
        // A 9x9x9 source made of 81 separate 1x9x1 columns: 81 contact cells per side.
        let mut parts = Vec::new();
        for x in 0..9 {
            for z in 0..9 {
                parts.push(JarPart::new(x, 0, z, 1, 9, 1).unwrap());
            }
        }
        let columns = JarAssembly::new(parts).unwrap();
        let small = portal_jar(
            ID_A,
            10,
            None,
            vec![JarPart::new(0, 0, 0, 1, 1, 1).unwrap()],
            true,
        );
        let c2 = CombinationPlanner::attachment_candidates(
            &small, 10, 64, 10, Face::Up, &columns, 9, 320, 256,
        );
        assert!(c2.len() <= 729);
        // Full 9x9x9 target against a full 9x9x9 source: every candidate exceeds the limit.
        let full_target = portal_jar(
            ID_A,
            10,
            None,
            vec![JarPart::new(0, 0, 0, 9, 9, 9).unwrap()],
            true,
        );
        let full_source = JarAssembly::cuboid(9, 9, 9).unwrap();
        let c3 = CombinationPlanner::attachment_candidates(
            &full_target, 10, 64, 10, Face::East, &full_source, 9, 320, 256,
        );
        assert!(c3.len() <= 729);
        assert!(c3.is_empty());
    }
}
