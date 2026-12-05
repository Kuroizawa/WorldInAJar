//! Pure transfer geometry of `PortalTransferService` (spec03 §B.1, §B.5–§B.8, Plan 07 A).
//!
//! Every function takes plain numbers (positions, sizes, velocities, door faces, cell minimums)
//! so the walk-through math can be unit-tested natively. **No scale factor** is applied to
//! positions or velocities (spec03 §B.1): arrival points are fixed and laterally centred.
//!
//! Comparison strictness follows the Java source exactly: the approach window rejects with
//! `distance < -0.1` / `distance > maximum` (both strict), progress/velocity use strict
//! `< -0.002` / `> 0.002`, and [`overlaps`] is strict (touching intervals do not overlap).

use crate::face::Face;
use crate::ids::JarId;

/// Minimum per-tick progress or velocity component toward the portal (`APPROACH_EPSILON`).
pub const APPROACH_EPSILON: f64 = 0.002;
/// Cooldown in ticks after a successful transfer (`TRANSFER_COOLDOWN_TICKS`).
pub const TRANSFER_COOLDOWN_TICKS: u64 = 5;
/// Near side of the approach window: an entity may be up to 0.1 past the plane.
pub const APPROACH_NEAR_SIDE: f64 = -0.1;
/// Lower bound of the far side of the approach window (`max(0.85, width/2 + 0.45)`).
pub const APPROACH_FAR_MIN: f64 = 0.85;
/// Margin added to `width / 2` in the far side of the approach window.
pub const APPROACH_FAR_WIDTH_MARGIN: f64 = 0.45;
/// Exterior scan half-extent margin on X and Z (in jar blocks), added to `size / 2`.
pub const EXTERIOR_SCAN_MARGIN_XZ: f64 = 1.5;
/// Exterior scan half-extent margin on Y (in jar blocks), added to `height / 2`.
pub const EXTERIOR_SCAN_MARGIN_Y: f64 = 1.75;
/// Expansion of the thin interior door box on every side when scanning for entities.
pub const INTERIOR_SCAN_EXPAND: f64 = 0.75;
/// Thickness of the interior door box.
pub const INTERIOR_DOOR_THICKNESS: f64 = 0.01;
/// Inside arrival depth margin: `width / 2 + 0.25` from the inner wall face.
pub const INSIDE_ARRIVAL_WIDTH_MARGIN: f64 = 0.25;
/// Inside arrival depth when there is no entity.
pub const INSIDE_ARRIVAL_NO_ENTITY_OFFSET: f64 = 0.35;
/// Inside arrival height above the door tile floor for living entities.
pub const INSIDE_ARRIVAL_HEIGHT_LIVING: f64 = 1.05;
/// Inside arrival height above the door tile floor for non-living entities or no entity.
pub const INSIDE_ARRIVAL_HEIGHT_OTHER: f64 = 1.4;
/// Base of the outside arrival distance from the door block centre.
pub const OUTSIDE_ARRIVAL_BASE: f64 = 0.5;
/// Margin added to `width / 2` in the outside arrival distance.
pub const OUTSIDE_ARRIVAL_WIDTH_MARGIN: f64 = 0.2;
/// Outside arrival height above the door block Y for living entities.
pub const OUTSIDE_ARRIVAL_HEIGHT_LIVING: f64 = 0.05;
/// Outside arrival height above the door block Y for non-living entities.
pub const OUTSIDE_ARRIVAL_HEIGHT_OTHER: f64 = 0.5;
/// Lift above the carrier location when ejecting from a carried jar.
pub const CARRIED_EXIT_LIFT: f64 = 0.2;
/// Inward speed of a cursor-inserted item (plan 08).
pub const CURSOR_INSERT_INWARD_SPEED: f64 = 0.18;
/// Upward speed of a cursor-inserted item (plan 08).
pub const CURSOR_INSERT_UP_SPEED: f64 = 0.05;
/// Offset from a container block to the anchor above it: `(+0.5, +1, +0.5)`.
pub const CONTAINER_TOP_OFFSET: [f64; 3] = [0.5, 1.0, 0.5];
/// Player collision width used by the cheap candidate tests (standing).
pub const PLAYER_WIDTH: f64 = 0.6;
/// Player collision height used by the cheap candidate tests (standing).
pub const PLAYER_HEIGHT: f64 = 1.8;

/// `outwardDistance(loc, planeX, planeZ, door) = (x - planeX) * modX + (z - planeZ) * modZ`:
/// signed distance from the plane along the door's outward normal.
#[must_use]
pub fn outward_distance(x: f64, z: f64, plane_x: f64, plane_z: f64, door: Face) -> f64 {
    (x - plane_x) * f64::from(door.mod_x()) + (z - plane_z) * f64::from(door.mod_z())
}

/// `outwardProgress(from, to, door) = (to.x - from.x) * modX + (to.z - from.z) * modZ`.
#[must_use]
pub fn outward_progress(from: [f64; 3], to: [f64; 3], door: Face) -> f64 {
    (to[0] - from[0]) * f64::from(door.mod_x()) + (to[2] - from[2]) * f64::from(door.mod_z())
}

/// `outwardVelocity(entity, door) = vel.x * modX + vel.z * modZ`.
#[must_use]
pub fn outward_velocity(velocity: [f64; 3], door: Face) -> f64 {
    velocity[0] * f64::from(door.mod_x()) + velocity[2] * f64::from(door.mod_z())
}

/// Strict interval overlap: `aMax > bMin && aMin < bMax` (touching intervals do not overlap).
#[must_use]
pub fn overlaps(a_min: f64, a_max: f64, b_min: f64, b_max: f64) -> bool {
    a_max > b_min && a_min < b_max
}

/// Far side of the approach window: `max(0.85, width / 2 + 0.45)`.
#[must_use]
pub fn approach_maximum(width: f64) -> f64 {
    APPROACH_FAR_MIN.max(width / 2.0 + APPROACH_FAR_WIDTH_MARGIN)
}

/// Exterior door plane `(planeX, planeZ)` on the outer face of the door block:
/// `planeX = D.x + (EAST ? 1 : WEST ? 0 : 0.5)`, `planeZ = D.z + (SOUTH ? 1 : NORTH ? 0 : 0.5)`.
#[must_use]
pub fn exterior_plane(door: Face, door_block: [i32; 3]) -> (f64, f64) {
    let plane_x = f64::from(door_block[0])
        + match door {
            Face::East => 1.0,
            Face::West => 0.0,
            _ => 0.5,
        };
    let plane_z = f64::from(door_block[2])
        + match door {
            Face::South => 1.0,
            Face::North => 0.0,
            _ => 0.5,
        };
    (plane_x, plane_z)
}

/// `overlapsExteriorOpening` (spec03 §B.6): lateral overlap with the door block along the door
/// plane and vertical overlap with the door block; the opening is the full 1x1 face.
#[must_use]
pub fn overlaps_exterior_opening(
    door: Face,
    door_block: [i32; 3],
    to: [f64; 3],
    width: f64,
    height: f64,
) -> bool {
    let hw = width / 2.0;
    let lateral = match door {
        Face::North | Face::South => {
            let d = f64::from(door_block[0]);
            overlaps(to[0] - hw, to[0] + hw, d, d + 1.0)
        }
        Face::East | Face::West => {
            let d = f64::from(door_block[2]);
            overlaps(to[2] - hw, to[2] + hw, d, d + 1.0)
        }
        Face::Up | Face::Down => return false,
    };
    let dy = f64::from(door_block[1]);
    lateral && overlaps(to[1], to[1] + height, dy, dy + 1.0)
}

/// Position-only half of `approachesExteriorDoor` (steps 3-6): the entity is within the
/// approach window outside the door face and overlaps the opening.
#[must_use]
pub fn within_exterior_window(
    door: Face,
    door_block: [i32; 3],
    to: [f64; 3],
    width: f64,
    height: f64,
) -> bool {
    if !door.is_horizontal() {
        return false;
    }
    let (plane_x, plane_z) = exterior_plane(door, door_block);
    let distance = outward_distance(to[0], to[2], plane_x, plane_z, door);
    let maximum = approach_maximum(width);
    if distance < APPROACH_NEAR_SIDE || distance > maximum {
        return false;
    }
    overlaps_exterior_opening(door, door_block, to, width, height)
}

/// `approachesExteriorDoor(entity, jar, from, to)` (spec03 §B.6) for a jar that has a portal:
/// inside the window and moving inward by position delta (`progress < -0.002`) **or** by
/// velocity (`outwardVelocity < -0.002`).
#[must_use]
pub fn approaches_exterior_door(
    door: Face,
    door_block: [i32; 3],
    from: [f64; 3],
    to: [f64; 3],
    width: f64,
    height: f64,
    velocity: [f64; 3],
) -> bool {
    within_exterior_window(door, door_block, to, width, height)
        && (outward_progress(from, to, door) < -APPROACH_EPSILON
            || outward_velocity(velocity, door) < -APPROACH_EPSILON)
}

/// Geometry of a jar's interior door cell in the interior world.
#[derive(Copy, Clone, Debug, PartialEq)]
pub struct InteriorDoor {
    /// Outward horizontal portal face.
    pub door: Face,
    /// Interior-world minimum block of the jar's cell (`cell.min`).
    pub cell_min: [i32; 3],
    /// Assembly cell holding the portal (`doorX, doorY, doorZ`).
    pub door_cell: [i32; 3],
    /// Interior blocks per exterior block.
    pub scale: i32,
}

impl InteriorDoor {
    /// `tile = cell.min + door cell * scale` (minimum corner of the door tile).
    #[must_use]
    pub fn tile_min(&self) -> [f64; 3] {
        let s = f64::from(self.scale);
        [
            f64::from(self.cell_min[0]) + f64::from(self.door_cell[0]) * s,
            f64::from(self.cell_min[1]) + f64::from(self.door_cell[1]) * s,
            f64::from(self.cell_min[2]) + f64::from(self.door_cell[2]) * s,
        ]
    }
}

/// `overlapsInteriorOpening` (spec03 §B.6): lateral overlap with `[min + 1, min + scale - 1]`
/// along the door plane and vertical overlap with the same range on Y.
#[must_use]
pub fn overlaps_interior_opening(d: &InteriorDoor, to: [f64; 3], width: f64, height: f64) -> bool {
    let min = d.tile_min();
    let s = f64::from(d.scale);
    let hw = width / 2.0;
    let lateral = match d.door {
        Face::North | Face::South => overlaps(to[0] - hw, to[0] + hw, min[0] + 1.0, min[0] + s - 1.0),
        Face::East | Face::West => overlaps(to[2] - hw, to[2] + hw, min[2] + 1.0, min[2] + s - 1.0),
        Face::Up | Face::Down => return false,
    };
    lateral && overlaps(to[1], to[1] + height, min[1] + 1.0, min[1] + s - 1.0)
}

/// Position-only half of `approachesInteriorDoor` (steps 2-6): the entity overlaps the inner
/// opening and is within the approach window inside the wall face.
#[must_use]
pub fn within_interior_window(d: &InteriorDoor, to: [f64; 3], width: f64, height: f64) -> bool {
    if !d.door.is_horizontal() || !overlaps_interior_opening(d, to, width, height) {
        return false;
    }
    let min = d.tile_min();
    let s = f64::from(d.scale);
    let plane_x = match d.door {
        Face::West => min[0] + 1.0,
        Face::East => min[0] + s - 1.0,
        _ => to[0],
    };
    let plane_z = match d.door {
        Face::North => min[2] + 1.0,
        Face::South => min[2] + s - 1.0,
        _ => to[2],
    };
    let distance = -outward_distance(to[0], to[2], plane_x, plane_z, d.door);
    !(distance < APPROACH_NEAR_SIDE || distance > approach_maximum(width))
}

/// `approachesInteriorDoor(entity, jar, from, to)` (spec03 §B.6) for a jar that has a portal and
/// an entity in the interior world: inside the window and moving outward by position delta
/// (`progress > 0.002`) **or** by velocity (`outwardVelocity > 0.002`).
#[must_use]
pub fn approaches_interior_door(
    d: &InteriorDoor,
    from: [f64; 3],
    to: [f64; 3],
    width: f64,
    height: f64,
    velocity: [f64; 3],
) -> bool {
    within_interior_window(d, to, width, height)
        && (outward_progress(from, to, d.door) > APPROACH_EPSILON
            || outward_velocity(velocity, d.door) > APPROACH_EPSILON)
}

/// `insideDestination(jar, entity)` (spec03 §B.7) as `[x, y, z]` in the interior world.
///
/// `width = None` means "no entity" (offset 0.35, height 1.4). Returns `None` for a
/// non-horizontal door (Java throws `IllegalStateException`).
#[must_use]
pub fn inside_destination(d: &InteriorDoor, width: Option<f64>, living: bool) -> Option<[f64; 3]> {
    let s = f64::from(d.scale);
    let tile = d.tile_min();
    let offset = width.map_or(INSIDE_ARRIVAL_NO_ENTITY_OFFSET, |w| w / 2.0 + INSIDE_ARRIVAL_WIDTH_MARGIN);
    let mut x = tile[0] + s / 2.0;
    let mut z = tile[2] + s / 2.0;
    match d.door {
        Face::North => z = tile[2] + 1.0 + offset,
        Face::South => z = tile[2] + s - 1.0 - offset,
        Face::West => x = tile[0] + 1.0 + offset,
        Face::East => x = tile[0] + s - 1.0 - offset,
        Face::Up | Face::Down => return None,
    }
    let height = if width.is_some() && living {
        INSIDE_ARRIVAL_HEIGHT_LIVING
    } else {
        INSIDE_ARRIVAL_HEIGHT_OTHER
    };
    Some([x, tile[1] + height, z])
}

/// `outsideDestination(jar, entity)` (spec03 §B.8) as `[x, y, z]` in the jar's outside world.
///
/// `door_block` is `jar origin + door cell`. Returns `None` for a non-horizontal door.
#[must_use]
pub fn outside_destination(door: Face, door_block: [i32; 3], width: f64, living: bool) -> Option<[f64; 3]> {
    if !door.is_horizontal() {
        return None;
    }
    let offset = OUTSIDE_ARRIVAL_BASE + width / 2.0 + OUTSIDE_ARRIVAL_WIDTH_MARGIN;
    let height = if living {
        OUTSIDE_ARRIVAL_HEIGHT_LIVING
    } else {
        OUTSIDE_ARRIVAL_HEIGHT_OTHER
    };
    Some([
        f64::from(door_block[0]) + 0.5 + f64::from(door.mod_x()) * offset,
        f64::from(door_block[1]) + height,
        f64::from(door_block[2]) + 0.5 + f64::from(door.mod_z()) * offset,
    ])
}

/// `interiorDoorBounds(jar)` (spec03 §B.5): the thin door box as `[minX, minY, minZ, maxX, maxY,
/// maxZ]`. Returns `None` for a non-horizontal door.
#[must_use]
pub fn interior_door_bounds(d: &InteriorDoor) -> Option<[f64; 6]> {
    let m = d.tile_min();
    let s = f64::from(d.scale);
    let t = INTERIOR_DOOR_THICKNESS;
    match d.door {
        Face::North => Some([m[0] + 1.0, m[1] + 1.0, m[2] + 1.0, m[0] + s - 1.0, m[1] + s - 1.0, m[2] + 1.0 + t]),
        Face::South => Some([
            m[0] + 1.0,
            m[1] + 1.0,
            m[2] + s - 1.0,
            m[0] + s - 1.0,
            m[1] + s - 1.0,
            m[2] + s - 1.0 + t,
        ]),
        Face::West => Some([m[0] + 1.0, m[1] + 1.0, m[2] + 1.0, m[0] + 1.0 + t, m[1] + s - 1.0, m[2] + s - 1.0]),
        Face::East => Some([
            m[0] + s - 1.0,
            m[1] + 1.0,
            m[2] + 1.0,
            m[0] + s - 1.0 + t,
            m[1] + s - 1.0,
            m[2] + s - 1.0,
        ]),
        Face::Up | Face::Down => None,
    }
}

/// `BoundingBox.of(center, hx, hy, hz)` of the exterior scan (spec03 §B.5): the box around
/// `origin + (w/2, h/2, d/2)` with half extents `(w/2 + 1.5, h/2 + 1.75, d/2 + 1.5)`, as
/// `[minX, minY, minZ, maxX, maxY, maxZ]`. `width`/`height`/`depth` are the jar's size in blocks.
#[must_use]
pub fn exterior_scan_box(origin: [i32; 3], width: i32, height: i32, depth: i32) -> [f64; 6] {
    let (w, h, d) = (f64::from(width), f64::from(height), f64::from(depth));
    let center = [
        f64::from(origin[0]) + w / 2.0,
        f64::from(origin[1]) + h / 2.0,
        f64::from(origin[2]) + d / 2.0,
    ];
    let half = [
        w / 2.0 + EXTERIOR_SCAN_MARGIN_XZ,
        h / 2.0 + EXTERIOR_SCAN_MARGIN_Y,
        d / 2.0 + EXTERIOR_SCAN_MARGIN_XZ,
    ];
    [
        center[0] - half[0],
        center[1] - half[1],
        center[2] - half[2],
        center[0] + half[0],
        center[1] + half[1],
        center[2] + half[2],
    ]
}

/// Inclusive chunk range `(cx0, cz0, cx1, cz1)` overlapped by the exterior scan box of a jar
/// (key set of the spatial index, Plan 07 B1).
#[must_use]
pub fn exterior_scan_chunks(origin: [i32; 3], width: i32, height: i32, depth: i32) -> (i32, i32, i32, i32) {
    let b = exterior_scan_box(origin, width, height, depth);
    (
        floor_chunk(b[0]),
        floor_chunk(b[2]),
        floor_chunk(b[3]),
        floor_chunk(b[5]),
    )
}

#[allow(clippy::cast_possible_truncation)]
fn floor_chunk(v: f64) -> i32 {
    let f = (v / 16.0).floor();
    if !f.is_finite() {
        return 0;
    }
    f.clamp(f64::from(i32::MIN), f64::from(i32::MAX)) as i32
}

/// Whether `pos` lies inside `bounds` (`[minX, minY, minZ, maxX, maxY, maxZ]`, inclusive).
#[must_use]
pub fn box_contains(bounds: [f64; 6], pos: [f64; 3]) -> bool {
    pos[0] >= bounds[0]
        && pos[0] <= bounds[3]
        && pos[1] >= bounds[1]
        && pos[1] <= bounds[4]
        && pos[2] >= bounds[2]
        && pos[2] <= bounds[5]
}

/// `previousLocation` fallback (spec03 §B.5): the synthetic previous position of a first
/// sighting is `current - velocity`.
#[must_use]
pub fn synthetic_previous(current: [f64; 3], velocity: [f64; 3]) -> [f64; 3] {
    [current[0] - velocity[0], current[1] - velocity[1], current[2] - velocity[2]]
}

/// The velocity an entity keeps after crossing a portal, minus any component that points
/// **back at the door it arrived through** (Plan 08).
///
/// Java preserves the velocity unchanged and relies on it pointing away from the portal just
/// used. A velocity recorded while the entity was nudged against the glass can point the other
/// way; applied unchanged it would carry the entity straight back through the door it arrived
/// at. `door` is the face of the **destination** door (the same face on both sides of a portal);
/// `arriving_inside` is `true` when the entity arrives inside the jar (its door wall is the one
/// whose outward normal points *toward the wall*), `false` when it arrives outside.
#[must_use]
pub fn clamp_arrival_velocity(velocity: [f64; 3], door: Face, arriving_inside: bool) -> [f64; 3] {
    let outward = outward_velocity(velocity, door);
    // Inside, "toward the portal" is along the outward normal; outside it is against it.
    let toward = if arriving_inside { outward } else { -outward };
    if toward <= 0.0 {
        return velocity;
    }
    let sign = if arriving_inside { 1.0 } else { -1.0 };
    [
        velocity[0] - sign * toward * f64::from(door.mod_x()),
        velocity[1],
        velocity[2] - sign * toward * f64::from(door.mod_z()),
    ]
}

/// Where the real-world anchor of a jar is, as far as the teleport guard cares.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum AnchorState {
    /// No anchor could be determined.
    Missing,
    /// The anchor is inside the interior world (the jar is itself inside another jar).
    InsideInterior,
    /// The anchor is in an ordinary world.
    Outside,
}

/// Verdict of the teleport boundary guard (`onBoundaryTeleport`, spec03 §A.13 steps 5-7).
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum GuardDecision {
    /// The teleport may proceed unchanged.
    Allow,
    /// Both ends inside the interior world, in different jars:
    /// `§cYou cannot teleport from one jar into another.`
    DenyJarToJar,
    /// From the interior world to anywhere else: `§cYou cannot teleport out of a jar.`
    DenyOut,
    /// Into a jar with no usable anchor: `§cYou cannot teleport into a jar from outside.`
    DenyIn,
    /// Into a jar: bring the player to the jar's anchor with
    /// `§eThat destination is inside a jar. You were brought to the jar itself.`
    Redirect,
}

/// The decision table of `onBoundaryTeleport` for a teleport that is **not** plugin-issued and
/// has isolation enabled. `from_jar` / `to_jar` are the jars containing the endpoints (only
/// meaningful for endpoints inside the interior world); `anchor` is evaluated lazily, only for
/// the "into a jar" case.
#[must_use]
pub fn guard_decision(
    from_inside: bool,
    to_inside: bool,
    from_jar: Option<JarId>,
    to_jar: Option<JarId>,
    anchor: impl FnOnce() -> AnchorState,
) -> GuardDecision {
    match (from_inside, to_inside) {
        (false, false) => GuardDecision::Allow,
        (true, true) => {
            if from_jar == to_jar {
                GuardDecision::Allow
            } else {
                GuardDecision::DenyJarToJar
            }
        }
        (true, false) => GuardDecision::DenyOut,
        (false, true) => {
            if to_jar.is_none() {
                return GuardDecision::DenyIn;
            }
            match anchor() {
                AnchorState::Outside => GuardDecision::Redirect,
                AnchorState::Missing | AnchorState::InsideInterior => GuardDecision::DenyIn,
            }
        }
    }
}

/// Per-entity transfer cooldown table (`onCooldown` / `markTransferred`, spec03 §B.10): a
/// transfer at tick `T` blocks transfers through tick `T + 4`; eligible again at `T + 5`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Cooldowns<K: std::hash::Hash + Eq> {
    until: std::collections::HashMap<K, u64>,
}

impl<K: std::hash::Hash + Eq> Default for Cooldowns<K> {
    fn default() -> Self {
        Self::new()
    }
}

impl<K: std::hash::Hash + Eq> Cooldowns<K> {
    /// Creates an empty table.
    #[must_use]
    pub fn new() -> Self {
        Self {
            until: std::collections::HashMap::new(),
        }
    }

    /// `onCooldown`: `cooldowns.getOrDefault(entity, 0) > tick`.
    #[must_use]
    pub fn on_cooldown(&self, key: &K, tick: u64) -> bool {
        self.until.get(key).copied().unwrap_or(0) > tick
    }

    /// `markTransferred`: `cooldowns.put(entity, tick + 5)`.
    pub fn mark(&mut self, key: K, tick: u64) {
        self.until.insert(key, tick.saturating_add(TRANSFER_COOLDOWN_TICKS));
    }

    /// Removes entries whose value is `<= tick` (end of every task run).
    pub fn purge(&mut self, tick: u64) {
        self.until.retain(|_, v| *v > tick);
    }

    /// Forgets `key`.
    pub fn forget(&mut self, key: &K) {
        self.until.remove(key);
    }

    /// Number of entries.
    #[must_use]
    pub fn len(&self) -> usize {
        self.until.len()
    }

    /// Whether the table is empty.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.until.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const EPS: f64 = 1e-9;

    fn near(a: f64, b: f64) -> bool {
        (a - b).abs() < EPS
    }

    // --- PortalTransferServiceTest, ported 1:1 -------------------------------------------

    #[test]
    fn outward_distance_uses_the_door_normal() {
        assert_eq!(outward_distance(5.0, 3.0, 5.0, 4.0, Face::North), 1.0);
        assert_eq!(outward_distance(5.0, 5.0, 5.0, 4.0, Face::South), 1.0);
        assert_eq!(outward_distance(3.0, 4.0, 4.0, 4.0, Face::West), 1.0);
        assert_eq!(outward_distance(5.0, 4.0, 4.0, 4.0, Face::East), 1.0);
    }

    #[test]
    fn progress_distinguishes_entering_from_exiting() {
        let outside = [5.0, 0.0, 2.0];
        let door = [5.0, 0.0, 3.0];
        assert_eq!(outward_progress(outside, door, Face::North), -1.0);
        assert_eq!(outward_progress(door, outside, Face::North), 1.0);
    }

    #[test]
    fn overlap_requires_positive_intersection() {
        assert!(overlaps(0.0, 1.0, 0.5, 1.5));
        assert!(!overlaps(0.0, 1.0, 1.0, 2.0));
        assert!(!overlaps(0.0, 1.0, 2.0, 3.0));
    }

    #[test]
    fn arrival_velocity_never_points_back_at_the_door() {
        // Arriving inside a jar whose door wall is south (+z): +z points at the wall.
        let v = clamp_arrival_velocity([0.1, -0.2, 0.09], Face::South, true);
        assert_eq!(v, [0.1, -0.2, 0.0]);
        // A velocity pointing away from the wall is untouched.
        let v = clamp_arrival_velocity([0.1, 0.0, -0.3], Face::South, true);
        assert_eq!(v, [0.1, 0.0, -0.3]);
        // Arriving outside: the portal is against the normal (-z for a south door).
        let v = clamp_arrival_velocity([0.0, 0.0, -0.2], Face::South, false);
        assert_eq!(v, [0.0, 0.0, 0.0]);
        let v = clamp_arrival_velocity([0.0, 0.0, 0.2], Face::South, false);
        assert_eq!(v, [0.0, 0.0, 0.2]);
        // East / west doors use x.
        assert_eq!(clamp_arrival_velocity([0.5, 0.1, 0.2], Face::East, true), [0.0, 0.1, 0.2]);
        assert_eq!(clamp_arrival_velocity([-0.5, 0.1, 0.2], Face::West, true), [0.0, 0.1, 0.2]);
        // The clamped velocity is never "approaching" in the cheap direction tests.
        for door in Face::HORIZONTAL {
            for sx in [-1.0, 0.0, 1.0] {
                for sz in [-1.0, 0.0, 1.0] {
                    let v = [0.3 * sx, 0.0, 0.3 * sz];
                    let inside = clamp_arrival_velocity(v, door, true);
                    assert!(outward_velocity(inside, door) <= 1e-12, "{door:?} {v:?}");
                    let outside = clamp_arrival_velocity(v, door, false);
                    assert!(outward_velocity(outside, door) >= -1e-12, "{door:?} {v:?}");
                }
            }
        }
    }

    #[test]
    fn outward_velocity_uses_the_door_normal() {
        assert_eq!(outward_velocity([0.5, 9.0, -2.0], Face::North), 2.0);
        assert_eq!(outward_velocity([0.5, 9.0, -2.0], Face::South), -2.0);
        assert_eq!(outward_velocity([0.5, 9.0, -2.0], Face::East), 0.5);
        assert_eq!(outward_velocity([0.5, 9.0, -2.0], Face::West), -0.5);
    }

    // --- exterior approach: every door face ------------------------------------------------
    // Door block D = (10, 64, 20); planes: N z=20, S z=21, W x=10, E x=11.

    const D: [i32; 3] = [10, 64, 20];

    /// A position `dist` outside the face, laterally centred on the door block, feet at door Y.
    fn outside_point(door: Face, dist: f64) -> [f64; 3] {
        let (px, pz) = exterior_plane(door, D);
        [
            if door.mod_x() == 0 { 10.5 } else { px + f64::from(door.mod_x()) * dist },
            64.0,
            if door.mod_z() == 0 { 20.5 } else { pz + f64::from(door.mod_z()) * dist },
        ]
    }

    fn step_toward_door(door: Face, p: [f64; 3], amount: f64) -> [f64; 3] {
        [p[0] - f64::from(door.mod_x()) * amount, p[1], p[2] - f64::from(door.mod_z()) * amount]
    }

    #[test]
    fn exterior_plane_per_face() {
        assert_eq!(exterior_plane(Face::North, D), (10.5, 20.0));
        assert_eq!(exterior_plane(Face::South, D), (10.5, 21.0));
        assert_eq!(exterior_plane(Face::West, D), (10.0, 20.5));
        assert_eq!(exterior_plane(Face::East, D), (11.0, 20.5));
    }

    #[test]
    fn exterior_inside_window_moving_toward_enters() {
        for door in Face::HORIZONTAL {
            let to = outside_point(door, 0.5);
            let from = step_toward_door(door, to, -0.1); // previous position was farther out
            assert!(
                approaches_exterior_door(door, D, from, to, PLAYER_WIDTH, PLAYER_HEIGHT, [0.0; 3]),
                "{door:?}"
            );
        }
    }

    #[test]
    fn exterior_moving_away_does_not_enter() {
        for door in Face::HORIZONTAL {
            let to = outside_point(door, 0.5);
            let from = step_toward_door(door, to, 0.1); // previous position was closer to the door
            assert!(
                !approaches_exterior_door(door, D, from, to, PLAYER_WIDTH, PLAYER_HEIGHT, [0.0; 3]),
                "{door:?}"
            );
        }
    }

    #[test]
    fn exterior_velocity_alone_can_trigger() {
        for door in Face::HORIZONTAL {
            let to = outside_point(door, 0.5);
            let vel = [-f64::from(door.mod_x()) * 0.2, 0.0, -f64::from(door.mod_z()) * 0.2];
            assert!(approaches_exterior_door(door, D, to, to, PLAYER_WIDTH, PLAYER_HEIGHT, vel), "{door:?}");
            let away = [-vel[0], 0.0, -vel[2]];
            assert!(!approaches_exterior_door(door, D, to, to, PLAYER_WIDTH, PLAYER_HEIGHT, away), "{door:?}");
        }
    }

    #[test]
    fn exterior_epsilon_is_strict_for_velocity_and_progress() {
        for door in Face::HORIZONTAL {
            let to = outside_point(door, 0.5);
            // Velocity exactly -0.002 along the normal is NOT enough (strict `<`); exactly
            // representable: 0.002 * (+-1).
            let vel_exact = [-f64::from(door.mod_x()) * APPROACH_EPSILON, 0.0, -f64::from(door.mod_z()) * APPROACH_EPSILON];
            assert!(!approaches_exterior_door(door, D, to, to, PLAYER_WIDTH, PLAYER_HEIGHT, vel_exact), "{door:?}");
            let vel_more = [-f64::from(door.mod_x()) * 0.0021, 0.0, -f64::from(door.mod_z()) * 0.0021];
            assert!(approaches_exterior_door(door, D, to, to, PLAYER_WIDTH, PLAYER_HEIGHT, vel_more), "{door:?}");
            // Position progress just below / above the epsilon.
            let below = step_toward_door(door, to, -0.0019);
            assert!(!approaches_exterior_door(door, D, below, to, PLAYER_WIDTH, PLAYER_HEIGHT, [0.0; 3]));
            let above = step_toward_door(door, to, -0.0021);
            assert!(approaches_exterior_door(door, D, above, to, PLAYER_WIDTH, PLAYER_HEIGHT, [0.0; 3]));
        }
    }

    #[test]
    fn interior_epsilon_is_strict_for_velocity() {
        for face in Face::HORIZONTAL {
            let d = idoor(face);
            let to = inner_point(&d, 0.5);
            let exact = [f64::from(face.mod_x()) * APPROACH_EPSILON, 0.0, f64::from(face.mod_z()) * APPROACH_EPSILON];
            assert!(!approaches_interior_door(&d, to, to, PLAYER_WIDTH, PLAYER_HEIGHT, exact), "{face:?}");
            let more = [f64::from(face.mod_x()) * 0.0021, 0.0, f64::from(face.mod_z()) * 0.0021];
            assert!(approaches_interior_door(&d, to, to, PLAYER_WIDTH, PLAYER_HEIGHT, more), "{face:?}");
        }
    }

    #[test]
    fn exterior_distance_window_bounds() {
        for door in Face::HORIZONTAL {
            let max = approach_maximum(PLAYER_WIDTH);
            assert!(near(max, 0.85));
            // Just inside both ends.
            let inner = outside_point(door, -0.09);
            let outer = outside_point(door, max - 0.01);
            assert!(within_exterior_window(door, D, inner, PLAYER_WIDTH, PLAYER_HEIGHT), "{door:?} inner");
            assert!(within_exterior_window(door, D, outer, PLAYER_WIDTH, PLAYER_HEIGHT), "{door:?} outer");
            // Just outside both ends (strict comparisons: exactly on the limit is still inside).
            let too_deep = outside_point(door, -0.11);
            let too_far = outside_point(door, max + 0.01);
            assert!(!within_exterior_window(door, D, too_deep, PLAYER_WIDTH, PLAYER_HEIGHT), "{door:?} deep");
            assert!(!within_exterior_window(door, D, too_far, PLAYER_WIDTH, PLAYER_HEIGHT), "{door:?} far");
        }
    }

    #[test]
    fn exterior_wide_entity_extends_the_far_limit() {
        // width 2.0 -> max(0.85, 1.45) = 1.45
        assert!(near(approach_maximum(2.0), 1.45));
        let p = outside_point(Face::North, 1.4);
        assert!(within_exterior_window(Face::North, D, p, 2.0, 1.0));
        assert!(!within_exterior_window(Face::North, D, p, PLAYER_WIDTH, PLAYER_HEIGHT));
    }

    #[test]
    fn exterior_lateral_miss() {
        for door in Face::HORIZONTAL {
            let mut p = outside_point(door, 0.5);
            // Shift two blocks sideways along the door plane.
            if door.mod_x() == 0 {
                p[0] += 2.0;
            } else {
                p[2] += 2.0;
            }
            assert!(!within_exterior_window(door, D, p, PLAYER_WIDTH, PLAYER_HEIGHT), "{door:?}");
        }
    }

    #[test]
    fn exterior_lateral_touching_edge_does_not_overlap() {
        // North door, door block x range [10, 11]: an entity whose AABB only touches x = 11.
        let p = [11.0 + PLAYER_WIDTH / 2.0, 64.0, 19.5];
        assert!(!within_exterior_window(Face::North, D, p, PLAYER_WIDTH, PLAYER_HEIGHT));
        let p = [11.0 + PLAYER_WIDTH / 2.0 - 0.01, 64.0, 19.5];
        assert!(within_exterior_window(Face::North, D, p, PLAYER_WIDTH, PLAYER_HEIGHT));
    }

    #[test]
    fn exterior_vertical_miss() {
        for door in Face::HORIZONTAL {
            let mut above = outside_point(door, 0.5);
            above[1] = 65.0; // feet exactly at the top of the door block: touching, no overlap
            assert!(!within_exterior_window(door, D, above, PLAYER_WIDTH, PLAYER_HEIGHT), "{door:?} above");
            let mut below = outside_point(door, 0.5);
            below[1] = 64.0 - PLAYER_HEIGHT; // head exactly at the bottom: touching
            assert!(!within_exterior_window(door, D, below, PLAYER_WIDTH, PLAYER_HEIGHT), "{door:?} below");
            let mut inside = outside_point(door, 0.5);
            inside[1] = 64.9;
            assert!(within_exterior_window(door, D, inside, PLAYER_WIDTH, PLAYER_HEIGHT), "{door:?} in");
        }
    }

    #[test]
    fn exterior_non_horizontal_door_never_approaches() {
        assert!(!within_exterior_window(Face::Up, D, [10.5, 64.0, 20.5], 0.6, 1.8));
        assert!(!within_exterior_window(Face::Down, D, [10.5, 64.0, 20.5], 0.6, 1.8));
    }

    // --- interior approach: every door face -------------------------------------------------
    // cell_min (1000, 64, 2000), door cell (1, 0, 2), scale 16 -> tile min (1016, 64, 2032).

    fn idoor(door: Face) -> InteriorDoor {
        InteriorDoor {
            door,
            cell_min: [1000, 64, 2000],
            door_cell: [1, 0, 2],
            scale: 16,
        }
    }

    /// A position `dist` blocks inside the wall's inner face (plane), laterally centred, at
    /// floor + 1.
    fn inner_point(d: &InteriorDoor, dist: f64) -> [f64; 3] {
        let m = d.tile_min();
        let s = f64::from(d.scale);
        let mut p = [m[0] + s / 2.0, m[1] + 1.0, m[2] + s / 2.0];
        match d.door {
            Face::North => p[2] = m[2] + 1.0 + dist,
            Face::South => p[2] = m[2] + s - 1.0 - dist,
            Face::West => p[0] = m[0] + 1.0 + dist,
            Face::East => p[0] = m[0] + s - 1.0 - dist,
            _ => {}
        }
        p
    }

    #[test]
    fn interior_tile_min() {
        assert_eq!(idoor(Face::North).tile_min(), [1016.0, 64.0, 2032.0]);
    }

    #[test]
    fn interior_moving_toward_wall_exits() {
        for face in Face::HORIZONTAL {
            let d = idoor(face);
            let to = inner_point(&d, 0.5);
            // previous position was farther from the wall (i.e. farther along -normal).
            let prev = [to[0] - f64::from(face.mod_x()) * 0.1, to[1], to[2] - f64::from(face.mod_z()) * 0.1];
            assert!(
                approaches_interior_door(&d, prev, to, PLAYER_WIDTH, PLAYER_HEIGHT, [0.0; 3]),
                "{face:?}"
            );
        }
    }

    #[test]
    fn interior_moving_away_from_wall_does_not_exit() {
        for face in Face::HORIZONTAL {
            let d = idoor(face);
            let to = inner_point(&d, 0.5);
            let prev = [to[0] + f64::from(face.mod_x()) * 0.1, to[1], to[2] + f64::from(face.mod_z()) * 0.1];
            assert!(
                !approaches_interior_door(&d, prev, to, PLAYER_WIDTH, PLAYER_HEIGHT, [0.0; 3]),
                "{face:?}"
            );
        }
    }

    #[test]
    fn interior_velocity_alone_can_trigger() {
        for face in Face::HORIZONTAL {
            let d = idoor(face);
            let to = inner_point(&d, 0.5);
            let vel = [f64::from(face.mod_x()) * 0.2, 0.0, f64::from(face.mod_z()) * 0.2];
            assert!(approaches_interior_door(&d, to, to, PLAYER_WIDTH, PLAYER_HEIGHT, vel), "{face:?}");
            let away = [-vel[0], 0.0, -vel[2]];
            assert!(!approaches_interior_door(&d, to, to, PLAYER_WIDTH, PLAYER_HEIGHT, away), "{face:?}");
        }
    }

    #[test]
    fn interior_distance_window_bounds() {
        for face in Face::HORIZONTAL {
            let d = idoor(face);
            let max = approach_maximum(PLAYER_WIDTH);
            assert!(within_interior_window(&d, inner_point(&d, 0.01), PLAYER_WIDTH, PLAYER_HEIGHT), "{face:?}");
            assert!(within_interior_window(&d, inner_point(&d, max - 0.01), PLAYER_WIDTH, PLAYER_HEIGHT));
            // 0.1 past the plane (inside the wall): still allowed; 0.11 is not.
            assert!(within_interior_window(&d, inner_point(&d, -0.09), PLAYER_WIDTH, PLAYER_HEIGHT));
            assert!(!within_interior_window(&d, inner_point(&d, -0.11), PLAYER_WIDTH, PLAYER_HEIGHT));
            assert!(!within_interior_window(&d, inner_point(&d, max + 0.01), PLAYER_WIDTH, PLAYER_HEIGHT));
        }
    }

    #[test]
    fn interior_lateral_miss() {
        for face in Face::HORIZONTAL {
            let d = idoor(face);
            let mut p = inner_point(&d, 0.5);
            // Shift along the wall beyond the opening [min + 1, min + scale - 1].
            if face.mod_x() == 0 {
                p[0] = d.tile_min()[0] + 0.5;
            } else {
                p[2] = d.tile_min()[2] + 0.5;
            }
            // AABB [p - 0.3, p + 0.3] = [0.2, 0.8] vs opening starting at +1.0: no overlap.
            assert!(!within_interior_window(&d, p, PLAYER_WIDTH, PLAYER_HEIGHT), "{face:?}");
        }
    }

    #[test]
    fn interior_vertical_miss() {
        for face in Face::HORIZONTAL {
            let d = idoor(face);
            let mut above = inner_point(&d, 0.5);
            above[1] = d.tile_min()[1] + 15.0; // opening is [65, 79]: feet at the roof, touching
            assert!(!within_interior_window(&d, above, PLAYER_WIDTH, PLAYER_HEIGHT), "{face:?} above");
            let mut below = inner_point(&d, 0.5);
            below[1] = d.tile_min()[1] + 1.0 - PLAYER_HEIGHT;
            assert!(!within_interior_window(&d, below, PLAYER_WIDTH, PLAYER_HEIGHT), "{face:?} below");
        }
    }

    // --- destinations ---------------------------------------------------------------------

    #[test]
    fn inside_destination_per_face_living_player() {
        // tile min (1016, 64, 2032), scale 16, width 0.6 -> offset 0.55.
        let w = Some(0.6);
        assert_eq!(inside_destination(&idoor(Face::North), w, true), Some([1024.0, 65.05, 2032.0 + 1.0 + 0.55]));
        assert_eq!(inside_destination(&idoor(Face::South), w, true), Some([1024.0, 65.05, 2048.0 - 1.0 - 0.55]));
        assert_eq!(inside_destination(&idoor(Face::West), w, true), Some([1016.0 + 1.0 + 0.55, 65.05, 2040.0]));
        assert_eq!(inside_destination(&idoor(Face::East), w, true), Some([1032.0 - 1.0 - 0.55, 65.05, 2040.0]));
    }

    #[test]
    fn inside_destination_item_and_no_entity() {
        // item: width 0.25 -> offset 0.375; non-living height 1.4.
        let p = inside_destination(&idoor(Face::North), Some(0.25), false).expect("north");
        assert!(near(p[2], 2032.0 + 1.0 + 0.375));
        assert!(near(p[1], 64.0 + 1.4));
        // no entity: offset 0.35, height 1.4 (even though `living` is true).
        let p = inside_destination(&idoor(Face::East), None, true).expect("east");
        assert!(near(p[0], 1032.0 - 1.0 - 0.35));
        assert!(near(p[1], 65.4));
    }

    #[test]
    fn inside_destination_vertical_door_cell() {
        let mut d = idoor(Face::North);
        d.door_cell = [0, 2, 0];
        d.cell_min = [0, 0, 0];
        let p = inside_destination(&d, Some(0.6), true).expect("north");
        assert!(near(p[1], 2.0 * 16.0 + 1.05));
    }

    #[test]
    fn inside_destination_rejects_vertical_faces() {
        assert_eq!(inside_destination(&idoor(Face::Up), Some(0.6), true), None);
        assert_eq!(inside_destination(&idoor(Face::Down), None, false), None);
    }

    #[test]
    fn outside_destination_per_face() {
        // width 0.6 -> offset 0.5 + 0.3 + 0.2 = 1.0 from the door block centre.
        let n = outside_destination(Face::North, D, 0.6, true).expect("north");
        assert!(near(n[0], 10.5) && near(n[1], 64.05) && near(n[2], 20.5 - 1.0));
        let s = outside_destination(Face::South, D, 0.6, true).expect("south");
        assert!(near(s[0], 10.5) && near(s[2], 20.5 + 1.0));
        let w = outside_destination(Face::West, D, 0.6, true).expect("west");
        assert!(near(w[0], 10.5 - 1.0) && near(w[2], 20.5));
        let e = outside_destination(Face::East, D, 0.6, true).expect("east");
        assert!(near(e[0], 10.5 + 1.0) && near(e[2], 20.5));
    }

    #[test]
    fn outside_destination_item_height() {
        let n = outside_destination(Face::North, D, 0.25, false).expect("north");
        assert!(near(n[1], 64.5));
        assert!(near(n[2], 20.5 - (0.5 + 0.125 + 0.2)));
        assert_eq!(outside_destination(Face::Up, D, 0.6, true), None);
    }

    #[test]
    fn destinations_lie_inside_the_opposite_approach_window() {
        // Spec03 Part D #17: arrival points are inside the opposite side's approach window.
        let w = PLAYER_WIDTH;
        for face in Face::HORIZONTAL {
            let d = idoor(face);
            let inside = inside_destination(&d, Some(w), true).expect("inside");
            assert!(within_interior_window(&d, inside, w, PLAYER_HEIGHT), "{face:?}");
            let outside = outside_destination(face, D, w, true).expect("outside");
            assert!(within_exterior_window(face, D, outside, w, PLAYER_HEIGHT), "{face:?}");
        }
    }

    // --- boxes ----------------------------------------------------------------------------

    #[test]
    fn interior_door_bounds_per_face() {
        // tile min (1016, 64, 2032), scale 16.
        assert_eq!(
            interior_door_bounds(&idoor(Face::North)),
            Some([1017.0, 65.0, 2033.0, 1031.0, 79.0, 2033.01])
        );
        assert_eq!(
            interior_door_bounds(&idoor(Face::South)),
            Some([1017.0, 65.0, 2047.0, 1031.0, 79.0, 2047.01])
        );
        assert_eq!(
            interior_door_bounds(&idoor(Face::West)),
            Some([1017.0, 65.0, 2033.0, 1017.01, 79.0, 2047.0])
        );
        assert_eq!(
            interior_door_bounds(&idoor(Face::East)),
            Some([1031.0, 65.0, 2033.0, 1031.01, 79.0, 2047.0])
        );
        assert_eq!(interior_door_bounds(&idoor(Face::Up)), None);
    }

    #[test]
    fn exterior_scan_box_matches_java_formula() {
        // 2x1x3 jar at origin (10, 64, 20): centre (11, 64.5, 21.5), half (2.5, 2.25, 3.0).
        let b = exterior_scan_box([10, 64, 20], 2, 1, 3);
        assert!(near(b[0], 8.5) && near(b[3], 13.5));
        assert!(near(b[1], 62.25) && near(b[4], 66.75));
        let half_z = 3.0 / 2.0 + 1.5;
        assert!(near(b[2], 21.5 - half_z) && near(b[5], 21.5 + half_z));
    }

    #[test]
    fn exterior_scan_chunks_cover_the_box() {
        // Box x [8.5, 13.5] -> chunk 0; z [18.5, 24.5] -> chunk 1.
        assert_eq!(exterior_scan_chunks([10, 64, 20], 2, 1, 3), (0, 1, 0, 1));
        // z [10.5, 16.5] straddles the chunk border at 16.
        assert_eq!(exterior_scan_chunks([10, 64, 12], 2, 1, 3), (0, 0, 0, 1));
        // Negative coordinates floor toward -inf.
        let (cx0, _, cx1, _) = exterior_scan_chunks([-1, 64, 0], 1, 1, 1);
        assert_eq!((cx0, cx1), (-1, 0));
    }

    #[test]
    fn box_contains_is_inclusive() {
        let b = [0.0, 0.0, 0.0, 1.0, 1.0, 1.0];
        assert!(box_contains(b, [0.0, 1.0, 0.5]));
        assert!(!box_contains(b, [1.01, 0.5, 0.5]));
    }

    #[test]
    fn synthetic_previous_subtracts_velocity() {
        assert_eq!(synthetic_previous([5.0, 6.0, 7.0], [1.0, 0.5, -1.0]), [4.0, 5.5, 8.0]);
    }

    // --- teleport guard decision ----------------------------------------------------------

    fn j(n: u128) -> Option<JarId> {
        Some(JarId::from_u128(n))
    }

    #[test]
    fn guard_neither_end_inside_allows() {
        assert_eq!(guard_decision(false, false, None, None, || AnchorState::Missing), GuardDecision::Allow);
    }

    #[test]
    fn guard_inside_to_inside() {
        // same jar and free-space to free-space are allowed, different jars are not.
        assert_eq!(guard_decision(true, true, j(1), j(1), || AnchorState::Missing), GuardDecision::Allow);
        assert_eq!(guard_decision(true, true, None, None, || AnchorState::Missing), GuardDecision::Allow);
        assert_eq!(guard_decision(true, true, j(1), j(2), || AnchorState::Missing), GuardDecision::DenyJarToJar);
        assert_eq!(guard_decision(true, true, j(1), None, || AnchorState::Missing), GuardDecision::DenyJarToJar);
        assert_eq!(guard_decision(true, true, None, j(2), || AnchorState::Missing), GuardDecision::DenyJarToJar);
    }

    #[test]
    fn guard_out_of_the_interior_is_denied() {
        assert_eq!(guard_decision(true, false, j(1), None, || AnchorState::Outside), GuardDecision::DenyOut);
        assert_eq!(guard_decision(true, false, None, None, || AnchorState::Outside), GuardDecision::DenyOut);
    }

    #[test]
    fn guard_into_a_jar_redirects_only_with_an_outside_anchor() {
        assert_eq!(guard_decision(false, true, None, j(1), || AnchorState::Outside), GuardDecision::Redirect);
        assert_eq!(guard_decision(false, true, None, j(1), || AnchorState::Missing), GuardDecision::DenyIn);
        assert_eq!(
            guard_decision(false, true, None, j(1), || AnchorState::InsideInterior),
            GuardDecision::DenyIn
        );
        // a destination inside the interior world but in no jar has no anchor at all.
        assert_eq!(guard_decision(false, true, None, None, || AnchorState::Outside), GuardDecision::DenyIn);
    }

    #[test]
    fn guard_anchor_is_only_evaluated_for_the_into_case() {
        let mut calls = 0;
        let _ = guard_decision(true, true, j(1), j(2), || {
            calls += 1;
            AnchorState::Outside
        });
        let _ = guard_decision(true, false, j(1), None, || {
            calls += 1;
            AnchorState::Outside
        });
        assert_eq!(calls, 0);
        let _ = guard_decision(false, true, None, j(1), || {
            calls += 1;
            AnchorState::Outside
        });
        assert_eq!(calls, 1);
    }

    // --- cooldowns ------------------------------------------------------------------------

    #[test]
    fn cooldown_blocks_four_ticks_and_expires_on_the_fifth() {
        let mut c = Cooldowns::<u32>::new();
        assert!(!c.on_cooldown(&1, 100));
        c.mark(1, 100);
        for t in 100..105 {
            assert!(c.on_cooldown(&1, t), "tick {t}");
        }
        assert!(!c.on_cooldown(&1, 105));
        c.purge(105);
        assert!(c.is_empty());
    }

    #[test]
    fn cooldown_purge_keeps_active_entries() {
        let mut c = Cooldowns::<u32>::new();
        c.mark(1, 10);
        c.mark(2, 12);
        c.purge(15);
        assert_eq!(c.len(), 1);
        assert!(c.on_cooldown(&2, 16));
        c.forget(&2);
        assert!(c.is_empty());
    }
}
