//! Immutable persisted jar record and default portal selection.
//!
//! Java: `JarRecord`, `JarRepository.RespawnPoint`.

use crate::assembly::{Cell, JarAssembly, JarPart};
use crate::error::CoreError;
use crate::face::Face;
use crate::ids::{JarId, PlayerId};
use crate::rotation::Rotation;
use serde::{Deserialize, Serialize};
use std::fmt;

/// Saved per-jar respawn point inside the interior world.
///
/// Java: `JarRepository.RespawnPoint`.
#[derive(Copy, Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct RespawnPoint {
    /// Interior-world respawn coordinates `[x, y, z]`.
    pub position: [f64; 3],
    /// Respawn yaw in degrees.
    pub yaw: f32,
    /// Respawn pitch in degrees (defaults to `0.0`, matching Java `JarRepository.respawn`).
    #[serde(default)]
    pub pitch: f32,
}

impl RespawnPoint {
    /// Creates a respawn point with `pitch = 0.0`.
    ///
    /// Java: `new JarRepository.RespawnPoint(double x, double y, double z, float yaw)`.
    #[must_use]
    pub const fn new(x: f64, y: f64, z: f64, yaw: f32) -> Self {
        Self {
            position: [x, y, z],
            yaw,
            pitch: 0.0,
        }
    }

    /// Creates a respawn point with an explicit pitch.
    #[must_use]
    pub const fn with_pitch(x: f64, y: f64, z: f64, yaw: f32, pitch: f32) -> Self {
        Self {
            position: [x, y, z],
            yaw,
            pitch,
        }
    }

    /// Returns `[x, y, z]`.
    #[must_use]
    pub const fn position(self) -> [f64; 3] {
        self.position
    }

    /// Returns X coordinate.
    #[must_use]
    pub const fn x(self) -> f64 {
        self.position[0]
    }

    /// Returns Y coordinate.
    #[must_use]
    pub const fn y(self) -> f64 {
        self.position[1]
    }

    /// Returns Z coordinate.
    #[must_use]
    pub const fn z(self) -> f64 {
        self.position[2]
    }

    /// Returns yaw in degrees.
    #[must_use]
    pub const fn yaw(self) -> f32 {
        self.yaw
    }

    /// Returns pitch in degrees.
    #[must_use]
    pub const fn pitch(self) -> f32 {
        self.pitch
    }
}

/// Immutable persisted state for one jar, with its validated geometry cached once.
///
/// Java: `JarRecord` (plus the per-jar metadata fields from `JarRepository.JarMeta`).
#[derive(Clone, Debug, PartialEq)]
pub struct JarRecord {
    id: JarId,
    owner: Option<PlayerId>,
    world: String,
    x: i32,
    y: i32,
    z: i32,
    door: Option<Face>,
    door_x: i32,
    door_y: i32,
    door_z: i32,
    cell: i32,
    scale: i32,
    assembly: JarAssembly,
    placed: bool,
    name: Option<String>,
    last_holder: Option<PlayerId>,
    respawn: Option<RespawnPoint>,
    epoch: u32,
    /// Plan 19: interior → outside quarter turns of the last placement.
    rotation: Rotation,
    /// Plan 19: horizontal face, in the interior frame, that faced the last breaking player.
    front: Option<Face>,
    /// `rotation` applied to `assembly` (the shape of the glass footprint).
    outside_assembly: JarAssembly,
}

impl JarRecord {
    /// Constructs a validated jar record without optional metadata (`name`, `last_holder`, `respawn`).
    ///
    /// Parts are validated via [`JarAssembly::new`] without normalizing. If `door` is `Some`,
    /// it must be horizontal, `(door_x, door_y, door_z)` must belong to the assembly, and its
    /// neighbor across `door` must not belong to the assembly.
    ///
    /// Java: `new JarRecord(...)`.
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        id: JarId,
        owner: Option<PlayerId>,
        world: impl Into<String>,
        x: i32,
        y: i32,
        z: i32,
        door: Option<Face>,
        door_x: i32,
        door_y: i32,
        door_z: i32,
        cell: i32,
        scale: i32,
        parts: Vec<JarPart>,
        placed: bool,
    ) -> Result<Self, CoreError> {
        Self::new_with_meta(
            id, owner, world, x, y, z, door, door_x, door_y, door_z, cell, scale, parts, placed,
            None, None, None,
        )
    }

    /// Constructs a validated jar record including optional metadata fields.
    ///
    /// Java: `new JarRecord(...)` + `JarRepository.JarMeta`.
    #[allow(clippy::too_many_arguments)]
    pub fn new_with_meta(
        id: JarId,
        owner: Option<PlayerId>,
        world: impl Into<String>,
        x: i32,
        y: i32,
        z: i32,
        door: Option<Face>,
        door_x: i32,
        door_y: i32,
        door_z: i32,
        cell: i32,
        scale: i32,
        parts: Vec<JarPart>,
        placed: bool,
        name: Option<String>,
        last_holder: Option<PlayerId>,
        respawn: Option<RespawnPoint>,
    ) -> Result<Self, CoreError> {
        let assembly = JarAssembly::new(parts)?;
        if let Some(face) = door
            && (!face.is_horizontal()
                || !assembly.contains(door_x, door_y, door_z)
                || assembly.contains(
                    door_x.wrapping_add(face.mod_x()),
                    door_y,
                    door_z.wrapping_add(face.mod_z()),
                ))
        {
            return Err(CoreError::InvalidArgument(
                "Portal side must be on an exposed horizontal jar face".to_owned(),
            ));
        }

        let outside_assembly = assembly.clone();
        Ok(Self {
            id,
            owner,
            world: world.into(),
            x,
            y,
            z,
            door,
            door_x,
            door_y,
            door_z,
            cell,
            scale,
            assembly,
            placed,
            name,
            last_holder,
            respawn,
            epoch: 0,
            rotation: Rotation::IDENTITY,
            front: None,
            outside_assembly,
        })
    }

    /// Returns a copy with rotation `rotation` and remembered front `front` (plan 19). The
    /// front must be horizontal.
    pub fn with_rotation(mut self, rotation: Rotation, front: Option<Face>) -> Result<Self, CoreError> {
        if front.is_some_and(|f| !f.is_horizontal()) {
            return Err(CoreError::InvalidArgument("A jar front must be horizontal".to_owned()));
        }
        self.outside_assembly = rotation.apply_assembly(&self.assembly)?;
        self.rotation = rotation;
        self.front = front;
        Ok(self)
    }

    /// Plan 19: interior → outside quarter turns of the last placement (kept while carried).
    #[must_use]
    pub const fn rotation(&self) -> Rotation {
        self.rotation
    }

    /// Plan 19: horizontal face in the interior frame that faced the last player who broke the
    /// jar (`None` = never recorded).
    #[must_use]
    pub const fn front(&self) -> Option<Face> {
        self.front
    }

    /// Returns a copy remembering `front` (interior frame).
    pub fn with_front(&self, front: Option<Face>) -> Result<Self, CoreError> {
        self.clone().with_rotation(self.rotation, front)
    }

    /// Item epoch of the jar (`0` until the first recall). Jar items carry the epoch they were
    /// made with; an item whose epoch is lower than the record's is a stale copy (plan 12 D).
    ///
    /// Port-only: Java has no such concept.
    #[must_use]
    pub const fn epoch(&self) -> u32 {
        self.epoch
    }

    /// Returns a copy with item epoch `epoch` (every other field unchanged).
    #[must_use]
    pub fn with_epoch(mut self, epoch: u32) -> Self {
        self.epoch = epoch;
        self
    }

    /// Stable jar identifier.
    ///
    /// Java: `JarRecord.id`.
    #[must_use]
    pub const fn id(&self) -> JarId {
        self.id
    }

    /// Creating player, if known.
    ///
    /// Java: `JarRecord.owner`.
    #[must_use]
    pub const fn owner(&self) -> Option<PlayerId> {
        self.owner
    }

    /// Outside world name where the jar is or was last placed.
    ///
    /// Java: `JarRecord.world`.
    #[must_use]
    pub fn world(&self) -> &str {
        &self.world
    }

    /// Outside-world X block coordinate of assembly origin `(0, 0, 0)`.
    ///
    /// Java: `JarRecord.x`.
    #[must_use]
    pub const fn x(&self) -> i32 {
        self.x
    }

    /// Outside-world Y block coordinate of assembly origin `(0, 0, 0)`.
    ///
    /// Java: `JarRecord.y`.
    #[must_use]
    pub const fn y(&self) -> i32 {
        self.y
    }

    /// Outside-world Z block coordinate of assembly origin `(0, 0, 0)`.
    ///
    /// Java: `JarRecord.z`.
    #[must_use]
    pub const fn z(&self) -> i32 {
        self.z
    }

    /// Outward-facing horizontal portal face **in the interior frame**, or `None` if no portal
    /// is installed.
    ///
    /// Java: `JarRecord.door`.
    #[must_use]
    pub const fn interior_door_face(&self) -> Option<Face> {
        self.door
    }

    /// Outward-facing portal face **in the outside frame** (`R(door)`).
    #[must_use]
    pub const fn outside_door_face(&self) -> Option<Face> {
        match self.door {
            Some(f) => Some(self.rotation.apply_face(f)),
            None => None,
        }
    }

    /// Portal cell in the interior assembly (stored verbatim even when the door is `None`).
    #[must_use]
    pub const fn interior_door_cell(&self) -> Cell {
        Cell::new(self.door_x, self.door_y, self.door_z)
    }

    /// Portal cell in the outside assembly (the interior portal cell turned by `R`).
    #[must_use]
    pub const fn outside_door_cell(&self) -> Cell {
        self.rotation.apply_cell(&self.assembly, self.interior_door_cell())
    }

    /// Assembly cell X carrying the portal (stored verbatim even when `door` is `None`).
    ///
    /// Java: `JarRecord.doorX`.
    #[must_use]
    pub const fn interior_door_x(&self) -> i32 {
        self.door_x
    }

    /// Assembly cell Y carrying the portal (stored verbatim even when `door` is `None`).
    ///
    /// Java: `JarRecord.doorY`.
    #[must_use]
    pub const fn interior_door_y(&self) -> i32 {
        self.door_y
    }

    /// Assembly cell Z carrying the portal (stored verbatim even when `door` is `None`).
    ///
    /// Java: `JarRecord.doorZ`.
    #[must_use]
    pub const fn interior_door_z(&self) -> i32 {
        self.door_z
    }

    /// Interior cell index passed to [`crate::layout::CellLayout::cell`].
    ///
    /// Java: `JarRecord.cell`.
    #[must_use]
    pub const fn cell(&self) -> i32 {
        self.cell
    }

    /// Interior blocks per outside block edge (not clamped on the record).
    ///
    /// Java: `JarRecord.scale`.
    #[must_use]
    pub const fn scale(&self) -> i32 {
        self.scale
    }

    /// Parts list in construction order (interior frame).
    ///
    /// Java: `JarRecord.parts`.
    #[must_use]
    pub fn interior_parts(&self) -> &[JarPart] {
        self.assembly.parts()
    }

    /// Whether the jar is currently placed as glass blocks in the outside world.
    ///
    /// Java: `JarRecord.placed`.
    #[must_use]
    pub const fn placed(&self) -> bool {
        self.placed
    }

    /// Whether a portal face is installed (`door.is_some()`).
    ///
    /// Java: `JarRecord.hasPortal`.
    #[must_use]
    pub const fn has_portal(&self) -> bool {
        self.door.is_some()
    }

    /// Cached validated assembly geometry in the **interior frame** (as built inside).
    ///
    /// Java: `JarRecord.assembly`.
    #[must_use]
    pub const fn interior_assembly(&self) -> &JarAssembly {
        &self.assembly
    }

    /// Cached assembly in the **outside frame**: the interior assembly turned by
    /// [`JarRecord::rotation`] (the glass footprint relative to `(x, y, z)`).
    #[must_use]
    pub const fn outside_assembly(&self) -> &JarAssembly {
        &self.outside_assembly
    }

    /// Interior X extent (`width * scale`, wrapping 32-bit int multiply).
    ///
    /// Java: `JarRecord.interiorSizeX`.
    #[must_use]
    pub const fn interior_size_x(&self) -> i32 {
        self.assembly.width().wrapping_mul(self.scale)
    }

    /// Interior Y extent (`height * scale`, wrapping 32-bit int multiply).
    ///
    /// Java: `JarRecord.interiorSizeY`.
    #[must_use]
    pub const fn interior_size_y(&self) -> i32 {
        self.assembly.height().wrapping_mul(self.scale)
    }

    /// Interior Z extent (`depth * scale`, wrapping 32-bit int multiply).
    ///
    /// Java: `JarRecord.interiorSizeZ`.
    #[must_use]
    pub const fn interior_size_z(&self) -> i32 {
        self.assembly.depth().wrapping_mul(self.scale)
    }

    /// Optional custom jar name.
    ///
    /// Java: `JarRepository.name`.
    #[must_use]
    pub fn name(&self) -> Option<&str> {
        self.name.as_deref()
    }

    /// Optional last player who continuously held the jar item.
    ///
    /// Java: `JarRepository.lastHolder`.
    #[must_use]
    pub const fn last_holder(&self) -> Option<PlayerId> {
        self.last_holder
    }

    /// Optional per-jar interior respawn point.
    ///
    /// Java: `JarRepository.respawn`.
    #[must_use]
    pub const fn respawn(&self) -> Option<RespawnPoint> {
        self.respawn
    }

    /// Pure equivalent of `JarRecord.outsideLocation`: block origin `[x, y, z]`.
    ///
    /// Java: `JarRecord.outsideLocation`.
    #[must_use]
    pub const fn outside_origin(&self) -> [i32; 3] {
        [self.x, self.y, self.z]
    }

    /// Pure equivalent of `JarRecord.isAt`: whether this jar is placed and occupies
    /// `(block_x, block_y, block_z)` in `world`.
    ///
    /// Java: `JarRecord.isAt`.
    #[must_use]
    pub fn is_at(&self, world: &str, block_x: i32, block_y: i32, block_z: i32) -> bool {
        self.placed
            && self.world == world
            && self.outside_assembly.contains(
                block_x.wrapping_sub(self.x),
                block_y.wrapping_sub(self.y),
                block_z.wrapping_sub(self.z),
            )
    }

    /// Pure equivalent of `JarRecord.outsideCenter`: origin plus half the **outside** bounding
    /// box `(width/2, height/2, depth/2)`.
    ///
    /// Note: assumes normalized parts (does not add `min_x/y/z`), matching Java.
    ///
    /// Java: `JarRecord.outsideCenter`.
    #[must_use]
    pub fn outside_center(&self) -> [f64; 3] {
        [
            f64::from(self.x) + f64::from(self.outside_assembly.width()) / 2.0,
            f64::from(self.y) + f64::from(self.outside_assembly.height()) / 2.0,
            f64::from(self.z) + f64::from(self.outside_assembly.depth()) / 2.0,
        ]
    }

    /// Pure equivalent of `JarRecord.doorBlockLocation`: outside block carrying the portal
    /// (the turned portal cell), or `None` if this jar has no portal.
    ///
    /// Java: `JarRecord.doorBlockLocation`.
    #[must_use]
    pub const fn outside_door_block(&self) -> Option<[i32; 3]> {
        match self.door {
            Some(_) => {
                let c = self.outside_door_cell();
                Some([
                    self.x.wrapping_add(c.x),
                    self.y.wrapping_add(c.y),
                    self.z.wrapping_add(c.z),
                ])
            }
            None => None,
        }
    }

    /// Returns a new placed record at `(world, x, y, z)` (minimum corner of the outside
    /// footprint) turned by `rotation`. The portal face and cell stay as they are in the
    /// interior frame; `front` is kept.
    ///
    /// Java: `JarRecord.movedTo` (which never turns a jar; plan 19).
    pub fn moved_to(
        &self,
        world: impl Into<String>,
        x: i32,
        y: i32,
        z: i32,
        rotation: Rotation,
    ) -> Result<Self, CoreError> {
        Self::new_with_meta(
            self.id,
            self.owner,
            world,
            x,
            y,
            z,
            self.door,
            self.door_x,
            self.door_y,
            self.door_z,
            self.cell,
            self.scale,
            self.assembly.parts().to_vec(),
            true,
            self.name.clone(),
            self.last_holder,
            self.respawn,
        )
        .and_then(|r| r.with_epoch(self.epoch).with_rotation(rotation, self.front))
    }

    /// Returns a new unplaced record retaining the last world and coordinates.
    ///
    /// Java: `JarRecord.pickedUp`.
    pub fn picked_up(&self) -> Result<Self, CoreError> {
        Self::new_with_meta(
            self.id,
            self.owner,
            self.world.clone(),
            self.x,
            self.y,
            self.z,
            self.door,
            self.door_x,
            self.door_y,
            self.door_z,
            self.cell,
            self.scale,
            self.assembly.parts().to_vec(),
            false,
            self.name.clone(),
            self.last_holder,
            self.respawn,
        )
        .and_then(|r| r.with_epoch(self.epoch).with_rotation(self.rotation, self.front))
    }

    /// Returns a new record with the given portal cell and face (re-validated).
    ///
    /// Passing `face = None` yields a no-portal record keeping `(cell_x, cell_y, cell_z)` verbatim.
    ///
    /// Java: `JarRecord.withPortal`.
    pub fn with_portal(
        &self,
        cell_x: i32,
        cell_y: i32,
        cell_z: i32,
        face: Option<Face>,
    ) -> Result<Self, CoreError> {
        Self::new_with_meta(
            self.id,
            self.owner,
            self.world.clone(),
            self.x,
            self.y,
            self.z,
            face,
            cell_x,
            cell_y,
            cell_z,
            self.cell,
            self.scale,
            self.assembly.parts().to_vec(),
            self.placed,
            self.name.clone(),
            self.last_holder,
            self.respawn,
        )
        .and_then(|r| r.with_epoch(self.epoch).with_rotation(self.rotation, self.front))
    }

    /// Returns a new record with `door = None` and portal coordinates zeroed to `(0, 0, 0)`.
    ///
    /// Java: `JarRecord.withoutPortal`.
    pub fn without_portal(&self) -> Result<Self, CoreError> {
        Self::new_with_meta(
            self.id,
            self.owner,
            self.world.clone(),
            self.x,
            self.y,
            self.z,
            None,
            0,
            0,
            0,
            self.cell,
            self.scale,
            self.assembly.parts().to_vec(),
            self.placed,
            self.name.clone(),
            self.last_holder,
            self.respawn,
        )
        .and_then(|r| r.with_epoch(self.epoch).with_rotation(self.rotation, self.front))
    }

    /// Returns a new record with an updated custom name (re-validated).
    pub fn with_name(&self, name: Option<String>) -> Result<Self, CoreError> {
        Self::new_with_meta(
            self.id,
            self.owner,
            self.world.clone(),
            self.x,
            self.y,
            self.z,
            self.door,
            self.door_x,
            self.door_y,
            self.door_z,
            self.cell,
            self.scale,
            self.assembly.parts().to_vec(),
            self.placed,
            name,
            self.last_holder,
            self.respawn,
        )
        .and_then(|r| r.with_epoch(self.epoch).with_rotation(self.rotation, self.front))
    }

    /// Returns a new record with an updated last holder (re-validated).
    pub fn with_last_holder(&self, last_holder: Option<PlayerId>) -> Result<Self, CoreError> {
        Self::new_with_meta(
            self.id,
            self.owner,
            self.world.clone(),
            self.x,
            self.y,
            self.z,
            self.door,
            self.door_x,
            self.door_y,
            self.door_z,
            self.cell,
            self.scale,
            self.assembly.parts().to_vec(),
            self.placed,
            self.name.clone(),
            last_holder,
            self.respawn,
        )
        .and_then(|r| r.with_epoch(self.epoch).with_rotation(self.rotation, self.front))
    }

    /// Returns a new record with an updated respawn point (re-validated).
    pub fn with_respawn(&self, respawn: Option<RespawnPoint>) -> Result<Self, CoreError> {
        Self::new_with_meta(
            self.id,
            self.owner,
            self.world.clone(),
            self.x,
            self.y,
            self.z,
            self.door,
            self.door_x,
            self.door_y,
            self.door_z,
            self.cell,
            self.scale,
            self.assembly.parts().to_vec(),
            self.placed,
            self.name.clone(),
            self.last_holder,
            respawn,
        )
        .and_then(|r| r.with_epoch(self.epoch).with_rotation(self.rotation, self.front))
    }

    /// Selects the default exposed portal cell on `assembly` for `face`.
    ///
    /// Returns [`CoreError::InvalidArgument`] for `None`, [`Face::Up`], or [`Face::Down`].
    ///
    /// Java: `JarRecord.defaultPortalCell`.
    pub fn default_portal_cell(
        assembly: &JarAssembly,
        face: Option<Face>,
    ) -> Result<Cell, CoreError> {
        let Some(face) = face else {
            return Err(CoreError::InvalidArgument(
                "Jar assembly has no exposed portal face".to_owned(),
            ));
        };
        let center_x = f64::from(assembly.width()) / 2.0;
        let center_y = f64::from(assembly.height()) / 2.0;
        let center_z = f64::from(assembly.depth()) / 2.0;

        let mut selected: Option<Cell> = None;
        for &cell in assembly.cells() {
            if assembly.contains(
                cell.x.wrapping_add(face.mod_x()),
                cell.y,
                cell.z.wrapping_add(face.mod_z()),
            ) {
                continue;
            }
            let score = door_score(cell, face, center_x, center_y, center_z);
            let replace = match selected {
                None => true,
                Some(sel) => {
                    let selected_score = door_score(sel, face, center_x, center_y, center_z);
                    score > selected_score
                        || (score == selected_score
                            && (cell.y < sel.y
                                || (cell.y == sel.y
                                    && (cell.z < sel.z || (cell.z == sel.z && cell.x < sel.x)))))
                }
            };
            if replace {
                selected = Some(cell);
            }
        }
        selected.ok_or_else(|| {
            CoreError::InvalidArgument("Jar assembly has no exposed portal face".to_owned())
        })
    }
}

fn door_score(cell: Cell, face: Face, center_x: f64, center_y: f64, center_z: f64) -> f64 {
    let outward = f64::from(
        cell.x
            .wrapping_mul(face.mod_x())
            .wrapping_add(cell.z.wrapping_mul(face.mod_z())),
    );
    let lateral = if face.mod_x() == 0 {
        (f64::from(cell.x) + 0.5 - center_x).abs()
    } else {
        (f64::from(cell.z) + 0.5 - center_z).abs()
    };
    outward * 1000.0 - lateral - (f64::from(cell.y) + 0.5 - center_y).abs()
}

impl fmt::Display for JarRecord {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "JarRecord[id={}, owner={:?}, world={}, x={}, y={}, z={}, door={:?}, doorX={}, doorY={}, doorZ={}, cell={}, scale={}, parts={}, placed={}]",
            self.id,
            self.owner,
            self.world,
            self.x,
            self.y,
            self.z,
            self.door,
            self.door_x,
            self.door_y,
            self.door_z,
            self.cell,
            self.scale,
            self.assembly,
            self.placed
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_jar_id() -> JarId {
        JarId::parse("5b0c2d0e-6a51-4f0b-9c3e-2f6a1d7e8b90").unwrap()
    }

    fn test_player_id() -> PlayerId {
        PlayerId::parse("0f8fad5b-d9cb-469f-a165-70867728950e").unwrap()
    }

    // Ported from JarAssemblyTest.java:55-64
    #[test]
    fn default_portal_tile_is_exposed_on_requested_face() {
        let assembly = JarAssembly::new(vec![
            JarPart::flat(0, 0, 2, 1).unwrap(),
            JarPart::flat(0, 1, 1, 2).unwrap(),
        ])
        .unwrap();

        let east = JarRecord::default_portal_cell(&assembly, Some(Face::East)).unwrap();

        assert!(assembly.contains(east.x(), east.y(), east.z()));
        assert!(!assembly.contains(east.x() + 1, east.y(), east.z()));
        assert_eq!(east, Cell::new(1, 0, 0));
    }

    // Ported from JarAssemblyTest.java:66-72
    #[test]
    fn portal_cannot_be_stored_on_internal_face() {
        let err = JarRecord::new(
            test_jar_id(),
            Some(test_player_id()),
            "world",
            0,
            64,
            0,
            Some(Face::East),
            0,
            0,
            0,
            0,
            32,
            vec![JarPart::flat(0, 0, 2, 1).unwrap()],
            true,
        )
        .unwrap_err();
        assert_eq!(
            err,
            CoreError::InvalidArgument(
                "Portal side must be on an exposed horizontal jar face".to_owned()
            )
        );
    }

    // Ported from JarAssemblyTest.java:98-112
    #[test]
    fn reuses_cached_geometry() {
        let assembly = JarAssembly::new(vec![
            JarPart::new(0, 0, 0, 2, 2, 1).unwrap(),
            JarPart::new(2, 1, 0, 1, 1, 1).unwrap(),
        ])
        .unwrap();
        let jar = JarRecord::new(
            test_jar_id(),
            Some(test_player_id()),
            "world",
            0,
            64,
            0,
            Some(Face::West),
            0,
            0,
            0,
            0,
            32,
            assembly.parts().to_vec(),
            true,
        )
        .unwrap();

        assert!(std::ptr::eq(assembly.cells(), assembly.cells()));
        assert!(std::ptr::eq(jar.interior_assembly(), jar.interior_assembly()));
        assert!(std::ptr::eq(jar.interior_assembly().cells(), jar.interior_assembly().cells()));
        assert_eq!(jar.interior_assembly().width(), 3);
        assert_eq!(jar.interior_assembly().height(), 2);
    }

    // Spec §17 #12: JarRecord does not normalize parts; outsideCenter & defaultPortalCell assume normalized
    #[test]
    fn quirk_record_does_not_normalize_and_center_assumes_normalized() {
        let shifted = vec![JarPart::new(2, 0, 0, 2, 1, 1).unwrap()];
        let jar = JarRecord::new(
            test_jar_id(),
            Some(test_player_id()),
            "world",
            10,
            64,
            20,
            Some(Face::East),
            3,
            0,
            0,
            0,
            32,
            shifted.clone(),
            true,
        )
        .unwrap();
        assert_eq!(jar.interior_parts(), shifted.as_slice());
        // outside_center uses width/2.0 without adding min_x (2)
        assert_eq!(jar.outside_center(), [11.0, 64.5, 20.5]);
        assert_eq!(jar.outside_door_block(), Some([13, 64, 20]));
    }

    // Spec §17 #13: defaultPortalCell ignores modY and rejects UP/DOWN/None
    #[test]
    fn quirk_default_portal_cell_rejects_vertical_and_none() {
        let single = JarAssembly::single();
        for bad in [None, Some(Face::Up), Some(Face::Down)] {
            let err = JarRecord::default_portal_cell(&single, bad).unwrap_err();
            assert_eq!(
                err,
                CoreError::InvalidArgument("Jar assembly has no exposed portal face".to_owned())
            );
        }
    }

    // Spec §17 #14: doorX/Y/Z kept verbatim when door == None and participate in equality; only withoutPortal zeroes them
    #[test]
    fn quirk_record_keeps_door_coords_when_door_is_none() {
        let a = JarRecord::new(
            test_jar_id(),
            None,
            "world",
            0,
            64,
            0,
            None,
            5,
            6,
            7,
            0,
            32,
            vec![JarPart::flat(0, 0, 1, 1).unwrap()],
            true,
        )
        .unwrap();
        assert_eq!((a.interior_door_x(), a.interior_door_y(), a.interior_door_z()), (5, 6, 7));
        assert_eq!(a.outside_door_block(), None);
        let cleared = a.without_portal().unwrap();
        assert_eq!((cleared.interior_door_x(), cleared.interior_door_y(), cleared.interior_door_z()), (0, 0, 0));
        assert_ne!(a, cleared);

        let via_with = cleared.with_portal(2, 3, 4, None).unwrap();
        assert_eq!((via_with.interior_door_x(), via_with.interior_door_y(), via_with.interior_door_z()), (2, 3, 4));
    }

    // Spec §17 #15: movedTo ignores its face argument
    #[test]
    fn quirk_record_moved_to_keeps_the_interior_portal() {
        let jar = JarRecord::new(
            test_jar_id(),
            None,
            "world",
            0,
            64,
            0,
            Some(Face::North),
            0,
            0,
            0,
            0,
            32,
            vec![JarPart::flat(0, 0, 1, 1).unwrap()],
            false,
        )
        .unwrap();
        let moved = jar.moved_to("world_nether", 10, 70, -5, Rotation::IDENTITY).unwrap();
        assert_eq!(moved.world(), "world_nether");
        assert_eq!(moved.outside_origin(), [10, 70, -5]);
        assert!(moved.placed());
        assert_eq!(moved.interior_door_face(), Some(Face::North));
    }

    // Spec §17 #16: pickedUp keeps world/coords; isAt returns false for unplaced jars
    #[test]
    fn quirk_record_picked_up_keeps_coords_and_is_at_false() {
        let jar = JarRecord::new(
            test_jar_id(),
            None,
            "world",
            10,
            64,
            20,
            Some(Face::East),
            0,
            0,
            0,
            0,
            32,
            vec![JarPart::flat(0, 0, 1, 1).unwrap()],
            true,
        )
        .unwrap();
        assert!(jar.is_at("world", 10, 64, 20));
        let carried = jar.picked_up().unwrap();
        assert!(!carried.placed());
        assert_eq!(carried.world(), "world");
        assert_eq!(carried.outside_origin(), [10, 64, 20]);
        assert!(!carried.is_at("world", 10, 64, 20));
    }

    // Spec §17 #26: RespawnPoint defaults pitch to 0
    #[test]
    fn quirk_respawn_point_default_pitch_zero() {
        let pt = RespawnPoint::new(12.5, 65.0, 40.5, 90.0);
        assert_eq!(pt.pitch(), 0.0);
        assert_eq!(pt.yaw(), 90.0);
        assert_eq!(pt.position(), [12.5, 65.0, 40.5]);
    }
}
