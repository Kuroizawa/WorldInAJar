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
    /// Plan 19: everything here is in the **outside frame**: the target's outside assembly and
    /// outside portal, and `source_assembly` as it would stand turned by the target's rotation
    /// (see [`turned_source_assembly`]).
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

            let target_outside = target.outside_assembly();
            let mut global_parts =
                Vec::with_capacity(target_outside.parts().len() + source_assembly.parts().len());
            for &part in target_outside.parts() {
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

            if let (Some(door), Some([portal_x, portal_y, portal_z])) =
                (target.outside_door_face(), target.outside_door_block())
            {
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
    /// Plan 19: entirely in the **interior frame** (the clicked cell is an interior-assembly
    /// cell; shifts, cells and portals of the plan are interior-frame values).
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
        let Some(detached_part) = old_jar.interior_assembly().part_at(cell_x, cell_y, cell_z) else {
            return Ok(None);
        };
        if old_jar.interior_parts().len() <= 1 {
            return Ok(None);
        }

        let Some(pos) = old_jar.interior_parts().iter().position(|p| *p == detached_part) else {
            return Ok(None);
        };
        let mut remaining_parts = old_jar.interior_parts().to_vec();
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
            old_jar.interior_assembly().cells().iter().copied().collect();
        for c in &detached_cells {
            remaining_cells.remove(c);
        }

        let portal_detached = old_jar.has_portal()
            && detached_cells.contains(&old_jar.interior_door_cell());
        let remaining_portal = if old_jar.has_portal() && !portal_detached {
            old_jar.interior_door_face()
        } else {
            None
        };
        let detached_portal = if portal_detached {
            old_jar.interior_door_face()
        } else {
            None
        };

        let (remaining_portal_x, remaining_portal_y, remaining_portal_z) =
            if remaining_portal.is_some() {
                (
                    old_jar.interior_door_x().wrapping_sub(shift_x),
                    old_jar.interior_door_y().wrapping_sub(shift_y),
                    old_jar.interior_door_z().wrapping_sub(shift_z),
                )
            } else {
                (0, 0, 0)
            };

        let (detached_portal_x, detached_portal_y, detached_portal_z) =
            if detached_portal.is_some() {
                (
                    old_jar.interior_door_x().wrapping_sub(detached_part.x()),
                    old_jar.interior_door_y().wrapping_sub(detached_part.y()),
                    old_jar.interior_door_z().wrapping_sub(detached_part.z()),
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
/// Plan 19: **outside frame** (the target's outside portal; the source portal turned by the
/// target's rotation, as the source stands in the candidate). [`interior_attachment`] turns the
/// result into the interior frame.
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
    if let (Some(face), Some(block)) = (target.outside_door_face(), target.outside_door_block()) {
        return (
            Some(face),
            [
                block[0].wrapping_sub(min[0]),
                block[1].wrapping_sub(min[1]),
                block[2].wrapping_sub(min[2]),
            ],
            false,
        );
    }
    if let Some(src) = source
        && let Some(src_face) = src.interior_door_face()
    {
        // The source stands turned by the target's rotation (plan 19 §2.7).
        let q = target.rotation();
        let face = q.apply_face(src_face);
        let cell = q.apply_cell(src.interior_assembly(), src.interior_door_cell());
        let gx = candidate.source_origin_x().wrapping_add(cell.x);
        let gy = candidate.source_origin_y().wrapping_add(cell.y);
        let gz = candidate.source_origin_z().wrapping_add(cell.z);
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

/// The assembly `source_interior` as it stands outside when attached to `target`: turned by
/// the target's rotation (plan 19 §2.7, "the held jar takes the placed jar's rotation").
pub fn turned_source_assembly(
    target: &JarRecord,
    source_interior: &JarAssembly,
) -> Result<JarAssembly, CoreError> {
    target.rotation().apply_assembly(&source_interior.normalized()?)
}

/// An attachment converted into the **interior frame** of the combined jar (plan 19 §2.7).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InteriorAttachment {
    /// Outside-world block of the combined footprint's minimum corner (the record origin).
    pub outside_min: [i32; 3],
    /// Combined assembly in the interior frame (normalised); turned by the target's rotation it
    /// is the outside footprint.
    pub assembly: JarAssembly,
    /// Portal face of the combined jar in the interior frame.
    pub portal: Option<Face>,
    /// Portal cell of the combined jar in the interior assembly.
    pub portal_cell: [i32; 3],
    /// Whether the source's portal was adopted.
    pub adopted: bool,
    /// Interior-frame cell offset of the target's interior assembly inside the combined one.
    pub target_offset: [i32; 3],
    /// Interior-frame cell offset of the source's interior assembly inside the combined one.
    pub source_offset: [i32; 3],
}

/// Converts `candidate` (outside frame, planned with the target's outside assembly and the source
/// turned by the target's rotation) into the interior frame of the combined jar: the combined
/// assembly, portal and both compose offsets go through `R⁻¹`. The contents of both jars are only
/// translated (`R⁻¹ · R = id` for the source, which stood turned by the same `R`).
///
/// `source_interior` is the source's interior assembly (normalised; a blank item's assembly).
pub fn interior_attachment(
    target: &JarRecord,
    source: Option<&JarRecord>,
    source_interior: &JarAssembly,
    candidate: &AttachmentCandidate,
) -> Result<InteriorAttachment, CoreError> {
    let q = target.rotation();
    let inv = q.inverse();
    let global = candidate.global();
    let min = [global.min_x(), global.min_y(), global.min_z()];
    let outside = global.normalized()?;
    let assembly = inv.apply_assembly(&outside)?;
    let (face, cell, adopted) = combined_portal(target, source, candidate);
    let to_interior = |c: Cell| inv.apply_cell(&outside, c);

    // A cell `c` of an interior assembly `a` standing at outside block `origin` (with rotation
    // `q`) lands on combined interior cell `R⁻¹(q(c) + origin − min)`; the difference to `c` is
    // the same for every cell (a pure translation).
    let offset_of = |a: &JarAssembly, origin: [i32; 3]| -> Result<[i32; 3], CoreError> {
        let mut found: Option<[i32; 3]> = None;
        for &c in a.cells() {
            let turned = q.apply_cell(a, c);
            let combined = to_interior(Cell::new(
                turned.x.wrapping_add(origin[0]).wrapping_sub(min[0]),
                turned.y.wrapping_add(origin[1]).wrapping_sub(min[1]),
                turned.z.wrapping_add(origin[2]).wrapping_sub(min[2]),
            ));
            let off = [
                combined.x.wrapping_sub(c.x),
                combined.y.wrapping_sub(c.y),
                combined.z.wrapping_sub(c.z),
            ];
            match found {
                None => found = Some(off),
                Some(prev) if prev != off => {
                    return Err(CoreError::InvalidArgument(
                        "attachment is not a translation in the interior frame".to_owned(),
                    ));
                }
                Some(_) => {}
            }
        }
        found.ok_or_else(|| CoreError::InvalidArgument("empty assembly".to_owned()))
    };
    let source_norm = source_interior.normalized()?;
    let target_offset = offset_of(
        target.interior_assembly(),
        [target.x(), target.y(), target.z()],
    )?;
    let source_offset = offset_of(
        &source_norm,
        [
            candidate.source_origin_x(),
            candidate.source_origin_y(),
            candidate.source_origin_z(),
        ],
    )?;
    let (portal, portal_cell) = match face {
        Some(f) => {
            let c = to_interior(Cell::new(cell[0], cell[1], cell[2]));
            (Some(inv.apply_face(f)), [c.x, c.y, c.z])
        }
        None => (None, cell),
    };
    Ok(InteriorAttachment {
        outside_min: min,
        assembly,
        portal,
        portal_cell,
        adopted,
        target_offset,
        source_offset,
    })
}

/// Outside block of interior cell `cell` of placed jar `jar` (the turned cell at the record
/// origin, plan 19).
#[must_use]
pub fn outside_block_of_cell(jar: &JarRecord, cell: Cell) -> [i32; 3] {
    let c = jar.rotation().apply_cell(jar.interior_assembly(), cell);
    [
        jar.x().wrapping_add(c.x),
        jar.y().wrapping_add(c.y),
        jar.z().wrapping_add(c.z),
    ]
}

/// Interior cell of `jar` whose outside block is `pos` (plan 19), or `None` if `pos` is not part
/// of the jar's footprint.
#[must_use]
pub fn interior_cell_at(jar: &JarRecord, pos: [i32; 3]) -> Option<Cell> {
    let outside = jar.outside_assembly();
    let c = Cell::new(
        pos[0].wrapping_sub(jar.x()),
        pos[1].wrapping_sub(jar.y()),
        pos[2].wrapping_sub(jar.z()),
    );
    if !outside.contains(c.x, c.y, c.z) {
        return None;
    }
    Some(jar.rotation().inverse().apply_cell(outside, c))
}

/// Minimum outside block (the record origin of a jar made of them) of the interior cells `cells`
/// of placed jar `jar`, `None` for no cells (plan 19: detach keeps the rotation, so a part's
/// footprint is where its cells stand now).
pub fn outside_min_of_cells<'a>(
    jar: &JarRecord,
    cells: impl IntoIterator<Item = &'a Cell>,
) -> Option<[i32; 3]> {
    cells.into_iter().fold(None, |acc: Option<[i32; 3]>, &c| {
        let b = outside_block_of_cell(jar, c);
        Some(match acc {
            None => b,
            Some(m) => [m[0].min(b[0]), m[1].min(b[1]), m[2].min(b[2])],
        })
    })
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
            source.interior_assembly(),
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
            source.interior_assembly(),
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

/// Plan 19 matrix rows 7, 11 and 12: attach and detach on turned jars.
#[cfg(test)]
mod rotation_tests {
    use super::*;
    use crate::ids::JarId;
    use crate::rotation::Rotation;
    use std::collections::BTreeSet;

    const ALL_FACES: [Face; 6] = [Face::North, Face::East, Face::South, Face::West, Face::Up, Face::Down];

    fn rec(id: u128, [x, y, z]: [i32; 3], parts: Vec<JarPart>, door: Option<(Face, [i32; 3])>, q: Rotation) -> JarRecord {
        let (face, cell) = door.map_or((None, [0, 0, 0]), |(f, c)| (Some(f), c));
        JarRecord::new(JarId::from_u128(id), None, "world", x, y, z, face, cell[0], cell[1], cell[2], 0, 16, parts, true)
            .and_then(|r| r.with_rotation(q, Some(Face::North)))
            .expect("record")
    }

    /// The L shape `(0,0,0) (1,0,0) (0,0,1)` with its portal on the south side of `(1,0,0)`.
    fn l_target(q: Rotation, portal: bool) -> JarRecord {
        let parts = vec![JarPart::new(0, 0, 0, 2, 1, 1).unwrap(), JarPart::new(0, 0, 1, 1, 1, 1).unwrap()];
        rec(1, [10, 64, 20], parts, portal.then_some((Face::South, [1, 0, 0])), q)
    }

    /// A 1×1×2 bar with its portal on the east side of `(0,0,1)`.
    fn bar_source(portal: bool) -> JarRecord {
        rec(2, [0, 70, 0], vec![JarPart::new(0, 0, 0, 1, 1, 2).unwrap()], portal.then_some((Face::East, [0, 0, 1])), Rotation::IDENTITY)
    }

    fn outside_blocks(jar: &JarRecord) -> BTreeSet<[i32; 3]> {
        jar.interior_assembly().cells().iter().map(|&c| outside_block_of_cell(jar, c)).collect()
    }

    #[test]
    fn a_turned_l_jar_has_its_footprint_part_lookup_and_portal_where_the_turn_puts_them() {
        for q in Rotation::ALL {
            let jar = l_target(q, true);
            let blocks = outside_blocks(&jar);
            assert_eq!(blocks.len(), 3);
            // Footprint = the outside assembly at the record origin.
            let footprint: BTreeSet<[i32; 3]> =
                jar.outside_assembly().cells().iter().map(|c| [jar.x() + c.x, jar.y() + c.y, jar.z() + c.z]).collect();
            assert_eq!(blocks, footprint, "q {q:?}");
            for &c in jar.interior_assembly().cells() {
                assert_eq!(interior_cell_at(&jar, outside_block_of_cell(&jar, c)), Some(c));
            }
            assert_eq!(interior_cell_at(&jar, [jar.x() - 1, jar.y(), jar.z()]), None);
            // The portal: outside face R(door) at the turned cell, its front block free.
            let face = jar.outside_door_face().expect("portal");
            assert_eq!(face, q.apply_face(Face::South));
            let block = jar.outside_door_block().expect("portal");
            assert_eq!(block, outside_block_of_cell(&jar, Cell::new(1, 0, 0)));
            assert!(!blocks.contains(&[block[0] + face.mod_x(), block[1], block[2] + face.mod_z()]));
        }
    }

    /// Builds the combined record the way `attach.rs` does.
    fn combined_record(target: &JarRecord, ia: &InteriorAttachment) -> JarRecord {
        let door = ia.portal.map(|f| (f, ia.portal_cell));
        rec(1, ia.outside_min, ia.assembly.parts().to_vec(), door, target.rotation())
    }

    #[test]
    fn attaching_to_a_turned_jar_keeps_both_interiors_and_the_outside_footprint() {
        let mut checked = 0;
        for q in Rotation::ALL {
            for face in ALL_FACES {
                for (target_portal, source_portal) in [(true, true), (false, true), (false, false)] {
                    let target = l_target(q, target_portal);
                    let source = bar_source(source_portal);
                    let turned = turned_source_assembly(&target, source.interior_assembly()).expect("turn");
                    // Click every outside block of the target whose `face` side is exposed.
                    let blocks = outside_blocks(&target);
                    for b in &blocks {
                        let next = [b[0] + face.mod_x(), b[1] + face.mod_y(), b[2] + face.mod_z()];
                        if blocks.contains(&next) {
                            continue;
                        }
                        let candidates =
                            CombinationPlanner::attachment_candidates(&target, b[0], b[1], b[2], face, &turned, 9, 320, 256);
                        for cand in &candidates {
                            let ia = interior_attachment(&target, Some(&source), source.interior_assembly(), cand)
                                .expect("pure translation");
                            let combined = combined_record(&target, &ia);
                            // Outside: the combined jar stands exactly on the candidate's blocks.
                            let global: BTreeSet<[i32; 3]> =
                                cand.global().cells().iter().map(|c| [c.x, c.y, c.z]).collect();
                            assert_eq!(outside_blocks(&combined), global, "q {q:?} face {face:?}");
                            // Interior of the target: every cell keeps its outside block.
                            for &c in target.interior_assembly().cells() {
                                let moved = Cell::new(c.x + ia.target_offset[0], c.y + ia.target_offset[1], c.z + ia.target_offset[2]);
                                assert!(combined.interior_assembly().contains(moved.x, moved.y, moved.z));
                                assert_eq!(outside_block_of_cell(&combined, moved), outside_block_of_cell(&target, c));
                            }
                            // Interior of the source: unturned, only translated; it stands where
                            // the candidate put its turned shape.
                            for &c in source.interior_assembly().cells() {
                                let moved = Cell::new(c.x + ia.source_offset[0], c.y + ia.source_offset[1], c.z + ia.source_offset[2]);
                                let t = q.apply_cell(source.interior_assembly(), c);
                                let at = [cand.source_origin_x() + t.x, cand.source_origin_y() + t.y, cand.source_origin_z() + t.z];
                                assert_eq!(outside_block_of_cell(&combined, moved), at);
                            }
                            // Portal: the target's is kept where it was; otherwise the source's
                            // is adopted turned by R, or there is none.
                            if target_portal {
                                assert!(!ia.adopted);
                                assert_eq!(combined.outside_door_face(), target.outside_door_face());
                                assert_eq!(combined.outside_door_block(), target.outside_door_block());
                            } else if ia.adopted {
                                assert!(source_portal);
                                assert_eq!(combined.outside_door_face(), Some(q.apply_face(Face::East)));
                                let t = q.apply_cell(source.interior_assembly(), Cell::new(0, 0, 1));
                                let at = [cand.source_origin_x() + t.x, cand.source_origin_y() + t.y, cand.source_origin_z() + t.z];
                                assert_eq!(combined.outside_door_block(), Some(at));
                            } else {
                                assert_eq!(combined.interior_door_face(), None);
                            }
                            assert_eq!(combined.rotation(), q);
                            checked += 1;
                        }
                    }
                }
            }
        }
        assert!(checked > 100, "only {checked} attachments checked");
    }

    #[test]
    fn detaching_from_a_turned_jar_keeps_every_cell_where_it_stands() {
        for q in Rotation::ALL {
            let old = l_target(q, true);
            for &clicked in old.interior_assembly().cells() {
                let Some(plan) = CombinationPlanner::detach(&old, clicked.x, clicked.y, clicked.z).expect("plan") else {
                    continue;
                };
                let rem_min = outside_min_of_cells(&old, &plan.remaining_cells).expect("cells");
                let det_min = outside_min_of_cells(&old, &plan.detached_cells).expect("cells");
                let remaining_door = plan.remaining_portal.map(|f| (f, [plan.remaining_portal_x, plan.remaining_portal_y, plan.remaining_portal_z]));
                let detached_door = plan.detached_portal.map(|f| (f, [plan.detached_portal_x, plan.detached_portal_y, plan.detached_portal_z]));
                let remaining = rec(1, rem_min, plan.remaining.parts().to_vec(), remaining_door, q);
                let detached = rec(3, det_min, plan.detached.parts().to_vec(), detached_door, q);
                assert_eq!(rem_min[1], 64);
                for &c in &plan.remaining_cells {
                    let local = Cell::new(c.x - plan.shift_x, c.y - plan.shift_y, c.z - plan.shift_z);
                    assert_eq!(outside_block_of_cell(&remaining, local), outside_block_of_cell(&old, c), "q {q:?}");
                }
                let p = plan.detached_part;
                for &c in &plan.detached_cells {
                    let local = Cell::new(c.x - p.x(), c.y - p.y(), c.z - p.z());
                    assert_eq!(outside_block_of_cell(&detached, local), outside_block_of_cell(&old, c), "q {q:?}");
                }
                // The portal side stays on the same outside face and block.
                let kept = if plan.remaining_portal.is_some() { &remaining } else { &detached };
                assert_eq!(kept.outside_door_face(), old.outside_door_face());
                assert_eq!(kept.outside_door_block(), old.outside_door_block());
            }
        }
    }

    #[test]
    fn a_portal_installed_on_a_turned_jar_appears_on_the_clicked_outside_face() {
        // Row 9 (interact.rs `install_portal`): validated on the outside assembly, stored as
        // `(interior_cell_at(block), R⁻¹(face))`.
        let mut installed = 0;
        for q in Rotation::ALL {
            let jar = l_target(q, false);
            let blocks = outside_blocks(&jar);
            for b in &blocks {
                for face in [Face::North, Face::East, Face::South, Face::West] {
                    if blocks.contains(&[b[0] + face.mod_x(), b[1], b[2] + face.mod_z()]) {
                        continue;
                    }
                    let cell = interior_cell_at(&jar, *b).expect("own block");
                    let stored = q.inverse().apply_face(face);
                    let with = rec(1, [jar.x(), jar.y(), jar.z()], jar.interior_parts().to_vec(), Some((stored, [cell.x, cell.y, cell.z])), q);
                    assert_eq!(with.outside_door_face(), Some(face), "q {q:?}");
                    assert_eq!(with.outside_door_block(), Some(*b));
                    installed += 1;
                }
            }
        }
        // The L has 8 exposed horizontal faces in every orientation.
        assert_eq!(installed, 4 * 8);
    }

    #[test]
    fn the_detached_front_is_the_side_facing_the_detaching_player() {
        // detach.rs: `front = R⁻¹(facing)`; placing it again shows that side to the placer.
        for q in Rotation::ALL {
            for facing in [Face::North, Face::East, Face::South, Face::West] {
                let front = crate::interaction::broken_front(q, facing).expect("horizontal");
                assert_eq!(q.apply_face(front), facing);
            }
        }
    }
}
