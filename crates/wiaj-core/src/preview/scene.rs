//! The interior scene as a keyed list of display descriptions and its incremental diff
//! (Plan 10 A2, B5; spec04 §11.3-§11.5).
//!
//! Java rebuilds the whole interior scene whenever its fingerprint changes (new entities first,
//! old ones after). Here every display has a stable [`InteriorKey`]; [`diff_items`] turns the old
//! and the new list into removes, in-place block-state changes and adds, exactly like the
//! exterior miniature does with `diff`.

use std::collections::{HashMap, HashSet};

use crate::assembly::JarAssembly;
use crate::face::Face;
use crate::preview::interior::{
    FloorSample, OutsideSample, SEALED_BACKING_OUTWARD, Side, face_transform, floor_transform, inner_faces,
    interior_block_transform,
};
use crate::snapshot::StateFacts;

/// Identity of one interior display.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum InteriorKey {
    /// An outside block at offset `d` from the jar origin.
    Block([i32; 3]),
    /// The support block under assembly cell `cell`.
    Floor([i32; 3]),
    /// A rectangle of the shell's inner surface on `side`, identified by the lowest cell it
    /// touches; an odd `layer` is the portal of a sealed scene's door face (drawn in addition to
    /// the black backing).
    Surface {
        /// Assembly cell.
        cell: [i32; 3],
        /// Wall of the cell.
        side: Side,
        /// `2 * n` for the `n`-th rectangle of this cell and side, `+ 1` = the sealed door portal.
        layer: u8,
    },
}

/// One interior display: block state plus its transform relative to the cell centre.
#[derive(Copy, Clone, Debug, PartialEq)]
pub struct InteriorItem {
    /// Identity.
    pub key: InteriorKey,
    /// Runtime block state id.
    pub state: u16,
    /// Translation relative to the entity position (the cell centre).
    pub translation: [f32; 3],
    /// Scale.
    pub scale: [f32; 3],
}

/// Block states the surfaces are made of (resolved by the plugin once).
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct SurfaceStates {
    /// Floor / ceiling block of the normal scene: `minecraft:glass`.
    pub glass: u16,
    /// Glass pane for walls running north-south (`east=true, west=true`): used on NORTH / SOUTH
    /// walls.
    pub pane_x: u16,
    /// Glass pane for walls running east-west (`north=true, south=true`): WEST / EAST walls.
    pub pane_z: u16,
    /// Nether portal with `axis=x` (door on a NORTH / SOUTH face), `None` if unresolved.
    pub portal_x: Option<u16>,
    /// Nether portal with `axis=z` (door on a WEST / EAST face).
    pub portal_z: Option<u16>,
    /// Black concrete of the sealed scene.
    pub black: u16,
}

/// The door of a jar for the interior surfaces.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct DoorSpec {
    /// Outward face of the door.
    pub face: Face,
    /// Assembly cell of the door.
    pub cell: [i32; 3],
}

impl SurfaceStates {
    fn portal_for(&self, door: Face) -> Option<u16> {
        match door {
            Face::North | Face::South => self.portal_x,
            Face::East | Face::West => self.portal_z,
            Face::Up | Face::Down => None,
        }
    }
}

/// Builds the wall / floor / ceiling displays (spec04 §11.5): one flattened display per
/// rectangle of the shell's inner surface ([`inner_faces`]), lying exactly on the inner faces of
/// the barrier blocks, so that nothing overlaps or crosses in the corners.
///
/// * normal scene (`sealed = false`): glass on every face, the nether portal on the door face;
/// * sealed scene: black concrete on every face (the door face pushed just behind the portal)
///   plus the portal on the door face (odd layer) when the jar has one.
///
/// `layer` of the key is `2 * n` (`+ 1` for the sealed portal), `n` counting the rectangles of
/// one `(cell, side)`.
#[must_use]
pub fn build_surfaces(
    assembly: &JarAssembly,
    scale: i32,
    size: [i32; 3],
    door: Option<DoorSpec>,
    states: &SurfaceStates,
    sealed: bool,
) -> Vec<InteriorItem> {
    let mut out = Vec::new();
    let door_side = door.map(|d| (d.cell, Side::from_face(d.face)));
    let mut counts: HashMap<([i32; 3], Side), u8> = HashMap::new();
    for face in inner_faces(assembly, scale, door_side) {
        let n = counts.entry((face.cell, face.side)).or_insert(0);
        let layer = n.saturating_mul(2);
        *n = n.saturating_add(1);
        let portal = if face.door { door.and_then(|d| states.portal_for(d.face)) } else { None };
        let mut push = |state: u16, is_portal: bool, outward: f32, layer: u8| {
            let (translation, sc) = face_transform(&face, size, is_portal, outward);
            out.push(InteriorItem {
                key: InteriorKey::Surface {
                    cell: face.cell,
                    side: face.side,
                    layer,
                },
                state,
                translation,
                scale: sc,
            });
        };
        if sealed {
            push(states.black, false, if face.door { SEALED_BACKING_OUTWARD } else { 0.0 }, layer);
            if let Some(p) = portal {
                push(p, true, 0.0, layer.saturating_add(1));
            }
        } else if let Some(p) = portal {
            push(p, true, 0.0, layer);
        } else {
            push(states.glass, false, 0.0, layer);
        }
    }
    out
}

/// The sampled part of a normal interior scene.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct InteriorScene {
    /// Outside blocks, nearest first.
    pub blocks: Vec<OutsideSample>,
    /// Support blocks under bottom-exposed cells.
    pub floor: Vec<FloorSample>,
}

impl InteriorScene {
    /// The displays of the scene in Java's order: floor, then `surfaces`, then outside blocks.
    /// Floor samples whose block is not drawn (air, barrier, ...) produce no display.
    #[must_use]
    pub fn items(
        &self,
        assembly: &JarAssembly,
        scale: i32,
        size: [i32; 3],
        surfaces: &[InteriorItem],
        facts: &StateFacts,
    ) -> Vec<InteriorItem> {
        let mut out = Vec::with_capacity(self.floor.len() + surfaces.len() + self.blocks.len());
        for f in &self.floor {
            if !facts.is_renderable_interior(f.state) {
                continue;
            }
            let (translation, sc) = floor_transform(assembly, f.cell, scale, size);
            out.push(InteriorItem {
                key: InteriorKey::Floor(f.cell),
                state: f.state,
                translation,
                scale: sc,
            });
        }
        out.extend_from_slice(surfaces);
        for b in &self.blocks {
            let (translation, sc) = interior_block_transform(b.d, scale, size);
            out.push(InteriorItem {
                key: InteriorKey::Block(b.d),
                state: b.state,
                translation,
                scale: sc,
            });
        }
        out
    }
}

/// What must change on the client to turn `old` into `new`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SceneDiff {
    /// Keys that were drawn and no longer are (in `old` order).
    pub remove: Vec<InteriorKey>,
    /// Newly drawn displays, including displays whose transform changed (in `new` order; the
    /// stale key is also in `remove`).
    pub add: Vec<InteriorItem>,
    /// Displays drawn before and now with another block state and the same transform.
    pub change: Vec<InteriorItem>,
}

impl SceneDiff {
    /// Whether nothing changed.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.remove.is_empty() && self.add.is_empty() && self.change.is_empty()
    }
}

/// Compares two display lists by key in O(n).
#[must_use]
pub fn diff_items(old: &[InteriorItem], new: &[InteriorItem]) -> SceneDiff {
    let old_map: HashMap<InteriorKey, &InteriorItem> = old.iter().map(|i| (i.key, i)).collect();
    let new_keys: HashSet<InteriorKey> = new.iter().map(|i| i.key).collect();
    let mut out = SceneDiff::default();
    let mut replaced: HashSet<InteriorKey> = HashSet::new();
    for n in new {
        match old_map.get(&n.key) {
            None => out.add.push(*n),
            Some(o) if o.translation != n.translation || o.scale != n.scale => {
                replaced.insert(n.key);
                out.add.push(*n);
            }
            Some(o) if o.state != n.state => out.change.push(*n),
            Some(_) => {}
        }
    }
    for o in old {
        if !new_keys.contains(&o.key) || replaced.contains(&o.key) {
            out.remove.push(o.key);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::assembly::JarAssembly;

    fn states() -> SurfaceStates {
        SurfaceStates {
            glass: 10,
            pane_x: 11,
            pane_z: 12,
            portal_x: Some(20),
            portal_z: Some(21),
            black: 30,
        }
    }

    fn item(key: InteriorKey, state: u16, t: f32) -> InteriorItem {
        InteriorItem {
            key,
            state,
            translation: [t, 0.0, 0.0],
            scale: [1.0; 3],
        }
    }

    #[test]
    fn single_cell_has_six_surfaces_in_java_order() {
        let a = JarAssembly::single();
        let door = DoorSpec {
            face: Face::South,
            cell: [0, 0, 0],
        };
        let s = build_surfaces(&a, 4, [4, 4, 4], Some(door), &states(), false);
        let sides: Vec<Side> = s
            .iter()
            .map(|i| match i.key {
                InteriorKey::Surface { side, .. } => side,
                _ => Side::Up,
            })
            .collect();
        assert_eq!(sides, Side::ORDER.to_vec());
        // every wall is glass; the door face (south) is the portal (axis x for N/S).
        let by = |side: Side| s.iter().find(|i| matches!(i.key, InteriorKey::Surface { side: sd, .. } if sd == side)).map(|i| i.state);
        assert_eq!(by(Side::West), Some(10));
        assert_eq!(by(Side::East), Some(10));
        assert_eq!(by(Side::North), Some(10));
        assert_eq!(by(Side::South), Some(20));
        assert_eq!(by(Side::Down), Some(10));
        assert_eq!(by(Side::Up), Some(10));
    }

    #[test]
    fn shared_faces_of_a_two_cell_assembly_are_skipped() {
        let a = JarAssembly::rectangle(2, 1).unwrap();
        let s = build_surfaces(&a, 4, [8, 4, 4], None, &states(), false);
        // one room: 2 ends + 4 long faces (the faces of the two cells are merged)
        assert_eq!(s.len(), 6);
        let keys: HashSet<InteriorKey> = s.iter().map(|i| i.key).collect();
        assert_eq!(keys.len(), s.len());
    }

    #[test]
    fn east_door_uses_the_z_axis_portal() {
        let a = JarAssembly::single();
        let door = DoorSpec {
            face: Face::East,
            cell: [0, 0, 0],
        };
        let s = build_surfaces(&a, 4, [4, 4, 4], Some(door), &states(), false);
        let east = s.iter().find(|i| matches!(i.key, InteriorKey::Surface { side: Side::East, .. })).unwrap();
        assert_eq!(east.state, 21);
    }

    #[test]
    fn sealed_scene_is_black_with_a_pushed_backing_and_a_portal_slab() {
        let a = JarAssembly::single();
        let door = DoorSpec {
            face: Face::South,
            cell: [0, 0, 0],
        };
        let s = build_surfaces(&a, 4, [4, 4, 4], Some(door), &states(), true);
        assert_eq!(s.len(), 7); // six black slabs + the portal slab
        assert!(s.iter().filter(|i| i.state == 30).count() == 6);
        let backing = s
            .iter()
            .find(|i| matches!(i.key, InteriorKey::Surface { side: Side::South, layer: 0, .. }))
            .unwrap();
        let slab = s
            .iter()
            .find(|i| matches!(i.key, InteriorKey::Surface { side: Side::South, layer: 1, .. }))
            .unwrap();
        assert_eq!(slab.state, 20);
        // The portal's front lies on the shell's inner face (z = S - 1 = 3, local 3 - 2); the
        // black backing starts just behind the plane.
        assert!((slab.translation[2] + 6.0 / 16.0 * 0.04 - 1.0).abs() < 1e-5, "{slab:?}");
        assert!((backing.translation[2] - 1.012).abs() < 1e-5, "{backing:?}");
        // No door -> no slab.
        let nodoor = build_surfaces(&a, 4, [4, 4, 4], None, &states(), true);
        assert_eq!(nodoor.len(), 6);
    }

    #[test]
    fn diff_separates_add_remove_change_and_retransform() {
        let b1 = InteriorKey::Block([1, 0, 0]);
        let b2 = InteriorKey::Block([2, 0, 0]);
        let b3 = InteriorKey::Block([3, 0, 0]);
        let b4 = InteriorKey::Block([4, 0, 0]);
        let old = vec![item(b1, 1, 0.0), item(b2, 2, 0.0), item(b3, 3, 0.0)];
        let new = vec![item(b1, 1, 0.0), item(b2, 9, 0.0), item(b4, 4, 0.0), item(b3, 3, 7.0)];
        let d = diff_items(&old, &new);
        assert_eq!(d.change, vec![item(b2, 9, 0.0)]);
        assert_eq!(d.add, vec![item(b4, 4, 0.0), item(b3, 3, 7.0)]);
        assert_eq!(d.remove, vec![b3]);
        assert!(diff_items(&old, &old).is_empty());
        assert!(diff_items(&[], &[]).is_empty());
    }

    #[test]
    fn scene_items_follow_java_order_and_skip_undrawn_floor() {
        let mut facts = StateFacts::new();
        facts.record_renderable_interior(5, true);
        let scene = InteriorScene {
            blocks: vec![OutsideSample { d: [1, 0, 0], state: 5 }],
            floor: vec![
                FloorSample { cell: [0, 0, 0], state: 5 },
                FloorSample { cell: [1, 0, 0], state: 0 },
            ],
        };
        let surfaces = vec![item(InteriorKey::Surface { cell: [0, 0, 0], side: Side::Up, layer: 0 }, 10, 0.0)];
        let a = JarAssembly::rectangle(2, 1).unwrap();
        let items = scene.items(&a, 2, [4, 2, 2], &surfaces, &facts);
        let keys: Vec<InteriorKey> = items.iter().map(|i| i.key).collect();
        assert_eq!(
            keys,
            vec![
                InteriorKey::Floor([0, 0, 0]),
                InteriorKey::Surface { cell: [0, 0, 0], side: Side::Up, layer: 0 },
                InteriorKey::Block([1, 0, 0]),
            ]
        );
    }
}
