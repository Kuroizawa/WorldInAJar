//! Pure interaction, placement, face-resolution, portal-validation, and piston-line helpers
//! (Plan 05 C2, E1–E3, F1, I).

use crate::assembly::{Cell, JarAssembly};
use crate::face::Face;
use crate::rotation::Rotation;

/// Maximum reach of a piston push/pull chain: 12 moved blocks plus the piston head itself.
pub const PISTON_MAX_REACH: i32 = 13;

/// Returns the anchor cell of `assembly` minimal by `(y, z, x)` (spec03 §A.3 step 8).
#[must_use]
pub fn placement_cell(assembly: &JarAssembly) -> Cell {
    assembly
        .cells()
        .iter()
        .copied()
        .min_by_key(|c| (c.y, c.z, c.x))
        .unwrap_or_else(|| Cell::new(0, 0, 0))
}

/// Computes the world-space origin `[x, y, z]` of `assembly` when placed at block `placed`
/// so that `placement_cell(assembly)` lands on `placed` (spec03 §A.3 step 8).
#[must_use]
pub fn placement_origin(assembly: &JarAssembly, placed: [i32; 3]) -> [i32; 3] {
    let anchor = placement_cell(assembly);
    [
        placed[0].wrapping_sub(anchor.x),
        placed[1].wrapping_sub(anchor.y),
        placed[2].wrapping_sub(anchor.z),
    ]
}

/// Iterates over every world-space block coordinate `[x, y, z]` occupied by `assembly`
/// placed at `origin` in deterministic assembly cell order (Plan 05 C2).
pub fn footprint_cells<'a>(
    origin: [i32; 3],
    assembly: &'a JarAssembly,
) -> impl Iterator<Item = [i32; 3]> + 'a {
    assembly.cells().iter().map(move |cell| {
        [
            origin[0].wrapping_add(cell.x),
            origin[1].wrapping_add(cell.y),
            origin[2].wrapping_add(cell.z),
        ]
    })
}

/// Derives the clicked face of `block` from the player's eye position when a ray trace misses
/// or hits a different block (Plan 05 E1).
///
/// Selects the cardinal axis with the largest absolute displacement from the block center
/// `(bx + 0.5, by + 0.5, bz + 0.5)` to `eye`, breaking exact ties deterministically (`X -> Z -> Y`)
/// and falling back to [`Face::North`] for non-finite or zero-length vectors.
#[must_use]
pub fn face_from_eye(eye: [f64; 3], block: [i32; 3]) -> Face {
    if !eye[0].is_finite() || !eye[1].is_finite() || !eye[2].is_finite() {
        return Face::North;
    }
    let dx = eye[0] - (f64::from(block[0]) + 0.5);
    let dy = eye[1] - (f64::from(block[1]) + 0.5);
    let dz = eye[2] - (f64::from(block[2]) + 0.5);

    let ax = dx.abs();
    let ay = dy.abs();
    let az = dz.abs();

    if ax == 0.0 && ay == 0.0 && az == 0.0 {
        return Face::North;
    }

    if ax >= az && ax >= ay {
        if dx >= 0.0 { Face::East } else { Face::West }
    } else if az >= ax && az >= ay {
        if dz >= 0.0 { Face::South } else { Face::North }
    } else if dy >= 0.0 {
        Face::Up
    } else {
        Face::Down
    }
}

/// Validation result for installing a portal side on a placed jar (spec03 §A.29).
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum PortalInstallValidation {
    /// Installation is permitted on `(cell, face)`.
    Ok,
    /// The jar already has a portal side (`§cThis jar already has a portal side. Remove it first.`).
    AlreadyHasPortal,
    /// The target face touches another cell of the same assembly
    /// (`§cA portal side can only be installed on an exposed face.`).
    FaceNotExposed,
}

/// Pure validation for `installPortal` (spec03 §A.29 steps 1–3).
#[must_use]
pub fn validate_portal_install(
    has_portal: bool,
    assembly: &JarAssembly,
    cell: [i32; 3],
    face: Face,
) -> PortalInstallValidation {
    if has_portal {
        return PortalInstallValidation::AlreadyHasPortal;
    }
    if assembly.contains(
        cell[0].wrapping_add(face.mod_x()),
        cell[1].wrapping_add(face.mod_y()),
        cell[2].wrapping_add(face.mod_z()),
    ) {
        return PortalInstallValidation::FaceNotExposed;
    }
    PortalInstallValidation::Ok
}

/// Classification of the player's main-hand item for click decision logic (spec03 §A.6–§A.7).
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum HeldItemKind {
    /// Empty hand (`None`, zero count, or `minecraft:air`).
    Empty,
    /// A WorldInAJar jar item (`items::is_jar`).
    Jar,
    /// A WorldInAJar portal side item (`items::is_portal_side`).
    PortalSide,
    /// Any other non-empty item.
    Other,
}

/// Pure input snapshot describing a right-click-block interaction for [`decide_click`].
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct ClickContext {
    /// Whether the player is sneaking (`entity.is_sneaking()`).
    pub sneaking: bool,
    /// Resolved clicked face of the target block.
    pub face: Face,
    /// Main-hand item classification.
    pub held: HeldItemKind,
    /// Whether the clicked block belongs to a placed jar (`repository.placed_at`).
    pub on_placed_jar: bool,
    /// Whether the clicked placed jar is ready (`!is_reserved && interior_ready`).
    pub jar_ready: bool,
    /// Whether the clicked block and face match the placed jar's active portal.
    pub clicked_portal: bool,
    /// Whether the player has `WorldInAJar:enter`.
    pub has_enter_permission: bool,
    /// Whether the interior of the clicked placed jar is built (`ensureBuilt`).
    pub interior_built: bool,
    /// Whether the relevant doorway (exterior enter or interior exit) is clogged.
    pub door_clogged: bool,
    /// Whether the clicked block is the player's current interior exit wall (`CellGeo::is_exit_wall`).
    pub on_exit_wall: bool,
    /// Whether the jar the player is currently inside is placed (vs carried).
    pub inside_jar_placed: bool,
}

/// Pure decision produced by [`decide_click`] matching spec03 §A.6 (`onSneakInteract`)
/// followed by §A.7 (`onInteract`) in exact Java priority order.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum ClickDecision {
    /// §A.6 step 7: sneak + empty hand on portal face → cancel + remove portal side.
    RemovePortal,
    /// §A.6 step 8: sneak + jar item on any face of placed jar → cancel + attach.
    Attach,
    /// §A.7 step 6: horizontal face + portal-side item on placed jar → cancel + install portal.
    InstallPortal,
    /// §A.6 step 5 / §A.7 step 4: placed jar is reserved or not ready → cancel + `JAR_NOT_READY`.
    NotReady,
    /// §A.7 step 7.1: clicked portal without `worldinajar.enter` → **not cancelled** + `NO_ENTER_PERMISSION`.
    EnterNoPermission,
    /// §A.7 step 7.2: clicked portal whose interior is not built → cancel + `JAR_NOT_READY`.
    EnterNotReady,
    /// §A.7 step 7.3: clicked portal whose outside doorway is clogged → cancel + `DOOR_CLOGGED_ENTER`.
    EnterClogged,
    /// §A.7 step 7.4: enter the placed jar → cancel + `interior::enter`.
    Enter,
    /// §A.7 step 8.3: clicked interior exit wall while jar is carried → cancel + spectator follow / exit fallback.
    ExitCarried,
    /// §A.7 step 8.4: clicked interior exit wall while jar is placed but doorway is clogged → cancel + `DOOR_CLOGGED`.
    ExitClogged,
    /// §A.7 step 8.4: clicked interior exit wall while jar is placed and clear → cancel + `interior::exit`.
    ExitPlaced,
    /// Unrelated block or non-matching face/item → leave event untouched (`cancel = false`).
    Ignore,
}

impl ClickDecision {
    /// Returns whether the `PlayerInteractEvent` must be cancelled for this decision.
    ///
    /// Note that [`ClickDecision::EnterNoPermission`] intentionally returns `false`
    /// (spec03 §A.7 step 7.1).
    #[must_use]
    pub const fn should_cancel(self) -> bool {
        !matches!(self, Self::Ignore | Self::EnterNoPermission)
    }
}

/// Evaluates §A.6 (`onSneakInteract`) followed by §A.7 (`onInteract`) in exact Java order.
#[must_use]
pub const fn decide_click(ctx: &ClickContext) -> ClickDecision {
    // §A.6 onSneakInteract (runs first at LOWEST priority in Java).
    if ctx.sneaking && ctx.on_placed_jar {
        if !ctx.jar_ready {
            return ClickDecision::NotReady;
        }
        if ctx.clicked_portal && matches!(ctx.held, HeldItemKind::Empty) {
            return ClickDecision::RemovePortal;
        }
        if matches!(ctx.held, HeldItemKind::Jar) {
            return ClickDecision::Attach;
        }
        // Step 9: otherwise fall through to §A.7 onInteract untouched.
    }

    // §A.7 onInteract (runs at HIGHEST priority in Java when not cancelled by §A.6).
    if ctx.on_placed_jar {
        if !ctx.jar_ready {
            return ClickDecision::NotReady;
        }
        if ctx.face.is_horizontal() && matches!(ctx.held, HeldItemKind::PortalSide) {
            return ClickDecision::InstallPortal;
        }
        if ctx.clicked_portal {
            if !ctx.has_enter_permission {
                return ClickDecision::EnterNoPermission;
            }
            if !ctx.interior_built {
                return ClickDecision::EnterNotReady;
            }
            if ctx.door_clogged {
                return ClickDecision::EnterClogged;
            }
            return ClickDecision::Enter;
        }
    }

    // §A.7 step 8: else if isExitWall
    if ctx.on_exit_wall {
        if !ctx.inside_jar_placed {
            return ClickDecision::ExitCarried;
        }
        if ctx.door_clogged {
            return ClickDecision::ExitClogged;
        }
        return ClickDecision::ExitPlaced;
    }

    ClickDecision::Ignore
}

/// Returns `true` if a piston at `piston` facing `dir` could touch any placed jar block on the
/// line `piston + dir * k` for `k = 1..=13` (12 pushed blocks + head, Plan 05 F1).
#[must_use]
pub fn piston_may_touch(
    piston: [i32; 3],
    dir: Face,
    mut lookup: impl FnMut([i32; 3]) -> bool,
) -> bool {
    let dx = dir.mod_x();
    let dy = dir.mod_y();
    let dz = dir.mod_z();
    for k in 1..=PISTON_MAX_REACH {
        let pos = [
            piston[0].wrapping_add(dx.wrapping_mul(k)),
            piston[1].wrapping_add(dy.wrapping_mul(k)),
            piston[2].wrapping_add(dz.wrapping_mul(k)),
        ];
        if lookup(pos) {
            return true;
        }
    }
    false
}

/// How many times the next-tick part of a jar break may look at the broken block before it
/// concludes that another handler cancelled the break.
///
/// The host fires `BlockBreakEvent` on the network task and removes the block only after the
/// handler returned. The plugin's repeating tick runs on another task and can start the very
/// next instant, so a job scheduled for "the next tick" may see the glass that is about to be
/// removed. Every look is one tick (50 ms) after the previous one.
pub const BREAK_LOOKS: u8 = 5;

/// What the next-tick part of a jar break does after looking at the broken block.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum BreakFollowUp {
    /// The block is gone: pick the jar up / detach the part.
    Proceed,
    /// The block is still glass but the host may not have removed it yet: look again next tick
    /// (the "break pending" shield of the integrity sweep stays up meanwhile).
    LookAgain,
    /// The block stayed glass for [`BREAK_LOOKS`] looks: a later handler cancelled the break.
    Cancelled,
}

/// Decides the next step of a jar break from what the block looks like now. `attempt` counts the
/// looks already made before this one (0 for the first).
#[must_use]
pub const fn break_follow_up(glass_still_there: bool, attempt: u8) -> BreakFollowUp {
    if !glass_still_there {
        BreakFollowUp::Proceed
    } else if attempt.saturating_add(1) < BREAK_LOOKS {
        BreakFollowUp::LookAgain
    } else {
        BreakFollowUp::Cancelled
    }
}

/// Plan 19 §2.3: the rotation of a carried jar placed by a player facing side `facing`
/// (outside frame, `Face::from_yaw(yaw).opposite()`): its remembered front is turned to face the
/// placer; without a front (1.3.0 data) or with `jar.rotate-on-place = false` it keeps
/// `current`.
#[must_use]
pub fn placement_rotation(
    current: Rotation,
    front: Option<Face>,
    facing: Face,
    rotate_on_place: bool,
) -> Rotation {
    match front {
        Some(f) if rotate_on_place && f.is_horizontal() && facing.is_horizontal() => {
            Rotation::between(f, facing)
        }
        _ => current,
    }
}

/// Plan 19 §2.2: the front a player facing side `facing` (outside frame) leaves on a jar turned
/// by `rotation` when breaking it (interior frame, `R⁻¹(facing)`).
#[must_use]
pub fn broken_front(rotation: Rotation, facing: Face) -> Option<Face> {
    facing.is_horizontal().then(|| rotation.inverse().apply_face(facing))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::assembly::JarPart;

    // ---- plan 19 (matrix rows 2, 3, 13, 19, 21) ----

    const HORIZONTAL: [Face; 4] = [Face::North, Face::East, Face::South, Face::West];

    /// The yaw of a player who looks at side `side` of a block (stands in front of it).
    fn yaw_facing_side(side: Face) -> f32 {
        // `Face::from_yaw(yaw).opposite() == side`: look in the direction opposite to `side`.
        match side {
            Face::South => 180.0, // looking north
            Face::North => 0.0,   // looking south
            Face::West => -90.0,  // looking east
            _ => 90.0,            // East: looking west
        }
    }

    #[test]
    fn broken_side_faces_the_placer_for_all_16_combinations_and_every_start_rotation() {
        for start in Rotation::ALL {
            for broke_from in HORIZONTAL {
                for placed_from in HORIZONTAL {
                    // Player A breaks, player B places (row 21): only their yaws matter.
                    let facing_a = Face::from_yaw(yaw_facing_side(broke_from)).opposite();
                    assert_eq!(facing_a, broke_from);
                    let front = broken_front(start, facing_a);
                    // The physical side: the outside side `broke_from` at `start` is this interior side.
                    assert_eq!(front.map(|f| start.apply_face(f)), Some(broke_from));
                    let facing_b = Face::from_yaw(yaw_facing_side(placed_from)).opposite();
                    let placed = placement_rotation(start, front, facing_b, true);
                    let shown = front.map(|f| placed.apply_face(f));
                    assert_eq!(shown, Some(placed_from), "start {start:?} broke {broke_from:?} placed {placed_from:?}");
                }
            }
        }
    }

    #[test]
    fn looking_straight_down_or_up_still_has_a_side() {
        // Row 3: pitch is not an input; any yaw, also non-finite, gives a horizontal side.
        for yaw in [0.0_f32, 45.0, 44.9, 135.0, -135.0, 359.9, -720.0, f32::NAN, f32::INFINITY] {
            let facing = Face::from_yaw(yaw).opposite();
            assert!(facing.is_horizontal(), "{yaw}");
            for r in Rotation::ALL {
                let front = broken_front(r, facing);
                assert!(front.is_some_and(Face::is_horizontal));
                let _ = placement_rotation(r, front, facing, true);
            }
        }
        // A vertical facing (never produced by the yaw rule) changes nothing.
        assert_eq!(broken_front(Rotation::from_quarter_turns(1), Face::Up), None);
        assert_eq!(
            placement_rotation(Rotation::from_quarter_turns(2), Some(Face::North), Face::Down, true),
            Rotation::from_quarter_turns(2)
        );
    }

    #[test]
    fn without_a_front_or_with_rotate_on_place_off_the_rotation_is_kept() {
        for current in Rotation::ALL {
            for facing in HORIZONTAL {
                // Row 4: 1.3.0 data has no front.
                assert_eq!(placement_rotation(current, None, facing, true), current);
                // Row 19: the config switch.
                for front in HORIZONTAL {
                    assert_eq!(placement_rotation(current, Some(front), facing, false), current);
                }
            }
        }
    }

    #[test]
    fn recall_keeps_the_front_so_the_previous_front_faces_the_next_placer() {
        // Row 13: a pick-up without a player leaves front and rotation alone (break_.rs only
        // calls `broken_front` for a breaking player); the next placement turns that front.
        let rotation = Rotation::from_quarter_turns(1);
        let front = broken_front(rotation, Face::East); // broken by a player at the east side
        for placer in HORIZONTAL {
            let placed = placement_rotation(rotation, front, placer, true);
            assert_eq!(front.map(|f| placed.apply_face(f)), Some(placer));
        }
    }

    fn base_ctx() -> ClickContext {
        ClickContext {
            sneaking: false,
            face: Face::North,
            held: HeldItemKind::Empty,
            on_placed_jar: false,
            jar_ready: true,
            clicked_portal: false,
            has_enter_permission: true,
            interior_built: true,
            door_clogged: false,
            on_exit_wall: false,
            inside_jar_placed: true,
        }
    }

    #[test]
    fn placement_origin_and_footprint_single_and_l_shape() {
        let single = JarAssembly::single();
        assert_eq!(placement_cell(&single), Cell::new(0, 0, 0));
        assert_eq!(placement_origin(&single, [10, 64, -5]), [10, 64, -5]);
        let cells: Vec<[i32; 3]> = footprint_cells([10, 64, -5], &single).collect();
        assert_eq!(cells, vec![[10, 64, -5]]);

        // Assembly where (0,0,0) is NOT occupied: lowest/northmost/westmost is (1, 0, 0).
        let stepped = JarAssembly::new(vec![
            JarPart::new(0, 1, 0, 2, 1, 1).unwrap(),
            JarPart::new(1, 0, 0, 1, 1, 1).unwrap(),
        ])
        .unwrap();
        assert_eq!(placement_cell(&stepped), Cell::new(1, 0, 0));
        // Placing at (5, 64, 5) puts anchor (1,0,0) at (5,64,5), so origin is (4, 64, 5).
        let origin = placement_origin(&stepped, [5, 64, 5]);
        assert_eq!(origin, [4, 64, 5]);
        let fp: Vec<[i32; 3]> = footprint_cells(origin, &stepped).collect();
        assert_eq!(fp, vec![[4, 65, 5], [5, 65, 5], [5, 64, 5]]);
        assert!(fp.contains(&[5, 64, 5]));
    }

    #[test]
    fn face_from_eye_all_six_directions_and_edge_cases() {
        let b = [10, 64, -20];
        assert_eq!(face_from_eye([13.0, 64.5, -19.5], b), Face::East);
        assert_eq!(face_from_eye([7.0, 64.5, -19.5], b), Face::West);
        assert_eq!(face_from_eye([10.5, 64.5, -16.0], b), Face::South);
        assert_eq!(face_from_eye([10.5, 64.5, -23.0], b), Face::North);
        assert_eq!(face_from_eye([10.5, 67.5, -19.5], b), Face::Up);
        assert_eq!(face_from_eye([10.5, 61.0, -19.5], b), Face::Down);
        // Zero-length and NaN fallbacks are deterministic and never panic.
        assert_eq!(face_from_eye([10.5, 64.5, -19.5], b), Face::North);
        assert_eq!(face_from_eye([f64::NAN, 64.5, -19.5], b), Face::North);
        // Tie-break: X >= Z >= Y
        assert_eq!(face_from_eye([11.5, 65.5, -18.5], b), Face::East);
    }

    #[test]
    fn validate_portal_install_checks_existing_and_exposure() {
        let two = JarAssembly::new(vec![JarPart::new(0, 0, 0, 2, 1, 1).unwrap()]).unwrap();
        assert_eq!(
            validate_portal_install(true, &two, [0, 0, 0], Face::North),
            PortalInstallValidation::AlreadyHasPortal
        );
        // Cell (0,0,0) facing East touches (1,0,0) -> not exposed.
        assert_eq!(
            validate_portal_install(false, &two, [0, 0, 0], Face::East),
            PortalInstallValidation::FaceNotExposed
        );
        // Cell (0,0,0) facing West/North/South is exposed.
        assert_eq!(
            validate_portal_install(false, &two, [0, 0, 0], Face::West),
            PortalInstallValidation::Ok
        );
        assert_eq!(
            validate_portal_install(false, &two, [1, 0, 0], Face::East),
            PortalInstallValidation::Ok
        );
    }

    // One unit test per branch of decide_click (Plan 05 I).
    #[test]
    fn decide_click_remove_portal() {
        let ctx = ClickContext {
            sneaking: true,
            on_placed_jar: true,
            clicked_portal: true,
            held: HeldItemKind::Empty,
            ..base_ctx()
        };
        let d = decide_click(&ctx);
        assert_eq!(d, ClickDecision::RemovePortal);
        assert!(d.should_cancel());
    }

    #[test]
    fn decide_click_attach() {
        let ctx = ClickContext {
            sneaking: true,
            on_placed_jar: true,
            face: Face::Up,
            held: HeldItemKind::Jar,
            ..base_ctx()
        };
        let d = decide_click(&ctx);
        assert_eq!(d, ClickDecision::Attach);
        assert!(d.should_cancel());
    }

    #[test]
    fn decide_click_install_portal_normal_and_sneaking() {
        let normal = ClickContext {
            sneaking: false,
            on_placed_jar: true,
            face: Face::East,
            held: HeldItemKind::PortalSide,
            clicked_portal: true, // installPortal is checked BEFORE entering (§A.7 step 6)
            ..base_ctx()
        };
        assert_eq!(decide_click(&normal), ClickDecision::InstallPortal);
        assert!(decide_click(&normal).should_cancel());

        // Sneaking with portal side falls through §A.6 step 9 into §A.7 step 6.
        let sneaking = ClickContext {
            sneaking: true,
            ..normal
        };
        assert_eq!(decide_click(&sneaking), ClickDecision::InstallPortal);

        // Vertical face does not install portal.
        let top = ClickContext {
            face: Face::Up,
            clicked_portal: false,
            ..normal
        };
        assert_eq!(decide_click(&top), ClickDecision::Ignore);
    }

    #[test]
    fn decide_click_not_ready() {
        let normal = ClickContext {
            on_placed_jar: true,
            jar_ready: false,
            clicked_portal: true,
            ..base_ctx()
        };
        assert_eq!(decide_click(&normal), ClickDecision::NotReady);
        assert!(decide_click(&normal).should_cancel());

        let sneaking = ClickContext {
            sneaking: true,
            ..normal
        };
        assert_eq!(decide_click(&sneaking), ClickDecision::NotReady);
    }

    #[test]
    fn decide_click_enter_without_permission_does_not_cancel() {
        let ctx = ClickContext {
            on_placed_jar: true,
            clicked_portal: true,
            has_enter_permission: false,
            ..base_ctx()
        };
        let d = decide_click(&ctx);
        assert_eq!(d, ClickDecision::EnterNoPermission);
        assert!(!d.should_cancel());
    }

    #[test]
    fn decide_click_enter_not_ready() {
        let ctx = ClickContext {
            on_placed_jar: true,
            clicked_portal: true,
            interior_built: false,
            ..base_ctx()
        };
        let d = decide_click(&ctx);
        assert_eq!(d, ClickDecision::EnterNotReady);
        assert!(d.should_cancel());
    }

    #[test]
    fn decide_click_enter_clogged() {
        let ctx = ClickContext {
            on_placed_jar: true,
            clicked_portal: true,
            door_clogged: true,
            ..base_ctx()
        };
        let d = decide_click(&ctx);
        assert_eq!(d, ClickDecision::EnterClogged);
        assert!(d.should_cancel());
    }

    #[test]
    fn decide_click_enter_ok_including_sneak_with_other_item() {
        let ctx = ClickContext {
            on_placed_jar: true,
            clicked_portal: true,
            ..base_ctx()
        };
        let d = decide_click(&ctx);
        assert_eq!(d, ClickDecision::Enter);
        assert!(d.should_cancel());

        // Sneaking with non-empty non-jar item on portal face falls through §A.6 to enter (§A.6 step 9).
        let sneak_other = ClickContext {
            sneaking: true,
            held: HeldItemKind::Other,
            ..ctx
        };
        assert_eq!(decide_click(&sneak_other), ClickDecision::Enter);
    }

    #[test]
    fn decide_click_exit_wall_carried() {
        let ctx = ClickContext {
            on_exit_wall: true,
            inside_jar_placed: false,
            ..base_ctx()
        };
        let d = decide_click(&ctx);
        assert_eq!(d, ClickDecision::ExitCarried);
        assert!(d.should_cancel());
    }

    #[test]
    fn decide_click_exit_wall_placed() {
        let ctx = ClickContext {
            on_exit_wall: true,
            inside_jar_placed: true,
            door_clogged: false,
            ..base_ctx()
        };
        let d = decide_click(&ctx);
        assert_eq!(d, ClickDecision::ExitPlaced);
        assert!(d.should_cancel());
    }

    #[test]
    fn decide_click_exit_wall_clogged() {
        let ctx = ClickContext {
            on_exit_wall: true,
            inside_jar_placed: true,
            door_clogged: true,
            ..base_ctx()
        };
        let d = decide_click(&ctx);
        assert_eq!(d, ClickDecision::ExitClogged);
        assert!(d.should_cancel());
    }

    #[test]
    fn decide_click_unrelated_block() {
        let ctx = base_ctx();
        let d = decide_click(&ctx);
        assert_eq!(d, ClickDecision::Ignore);
        assert!(!d.should_cancel());

        // Wrong face of a placed jar also ignores.
        let wrong_face = ClickContext {
            on_placed_jar: true,
            clicked_portal: false,
            ..base_ctx()
        };
        assert_eq!(decide_click(&wrong_face), ClickDecision::Ignore);
    }

    #[test]
    fn piston_line_checks_1_through_13_only() {
        let piston = [10, 64, 20];
        // k = 0 (piston itself) is NOT checked.
        assert!(!piston_may_touch(piston, Face::East, |p| p == piston));
        // k = 1..=13 are checked.
        for k in 1..=13 {
            let target = [10 + k, 64, 20];
            assert!(piston_may_touch(piston, Face::East, |p| p == target));
        }
        // k = 14 is outside reach.
        assert!(!piston_may_touch(piston, Face::East, |p| p == [24, 64, 20]));
        // Opposite direction does not trigger.
        assert!(!piston_may_touch(piston, Face::West, |p| p == [11, 64, 20]));
        // Vertical direction works.
        assert!(piston_may_touch(piston, Face::Up, |p| p == [10, 77, 20]));
        assert!(!piston_may_touch(piston, Face::Up, |p| p == [10, 78, 20]));
    }

    #[test]
    fn break_follow_up_waits_for_the_host_before_calling_it_cancelled() {
        // Block already gone: proceed on any look.
        for attempt in 0..BREAK_LOOKS {
            assert_eq!(break_follow_up(false, attempt), BreakFollowUp::Proceed);
        }
        // Glass still there: look again until the last look, then it counts as cancelled.
        for attempt in 0..BREAK_LOOKS - 1 {
            assert_eq!(break_follow_up(true, attempt), BreakFollowUp::LookAgain);
        }
        assert_eq!(break_follow_up(true, BREAK_LOOKS - 1), BreakFollowUp::Cancelled);
        assert_eq!(break_follow_up(true, u8::MAX), BreakFollowUp::Cancelled);
    }
}
