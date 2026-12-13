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
    FloorSample, OutsideLight, OutsideSample, SEALED_BACKING_OUTWARD, Side, face_transform, floor_transform,
    inner_faces, interior_block_transform,
};
use crate::preview::fluid_mesh::{Quad, QuadKey, fluid_light, shaded_argb};
use crate::preview::form::FluidKind;
use crate::preview::sample::LightPolicy;
use crate::preview::transform::quad_transform;
use crate::preview::wire::Light;
use crate::snapshot::StateFacts;

/// Identity of one interior display.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum InteriorKey {
    /// An outside block at offset `d` from the jar origin.
    Block([i32; 3]),
    /// The support block under assembly cell `cell`.
    Floor([i32; 3]),
    /// A rectangle of the shell's inner surface on `side` of assembly cell `cell`; an odd `layer` is the portal of a sealed scene's door face (drawn in addition to
    /// the black backing).
    Surface {
        /// Assembly cell.
        cell: [i32; 3],
        /// Wall of the cell.
        side: Side,
        /// `2 * n` for the `n`-th rectangle of this cell and side, `+ 1` = the sealed door portal.
        layer: u8,
    },
    /// A fluid quad (plan 18 §3.3): a text display showing its background rectangle.
    Quad(QuadKey),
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
    /// Brightness override (plan 17), `None` = the client's own light at the entity.
    pub light: Option<Light>,
    /// Left rotation `(x, y, z, w)` (identity for blocks; a quad's facing).
    pub rotation: [f32; 4],
    /// Background colour of a quad (ARGB, side faces shaded); `0` for blocks.
    pub argb: u32,
}

impl InteriorItem {
    /// A block display item (identity rotation, no colour).
    #[must_use]
    pub const fn block(key: InteriorKey, state: u16, translation: [f32; 3], scale: [f32; 3], light: Option<Light>) -> Self {
        Self { key, state, translation, scale, light, rotation: [0.0, 0.0, 0.0, 1.0], argb: 0 }
    }

    /// Whether the item is a fluid quad (a text display).
    #[must_use]
    pub const fn is_quad(&self) -> bool {
        matches!(self.key, InteriorKey::Quad(_))
    }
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
            out.push(InteriorItem::block(
                InteriorKey::Surface {
                    cell: face.cell,
                    side: face.side,
                    layer,
                },
                state,
                translation,
                sc,
                None,
            ));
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
#[derive(Clone, Debug, Default, PartialEq)]
pub struct InteriorScene {
    /// Outside blocks, nearest first.
    pub blocks: Vec<OutsideSample>,
    /// Support blocks under bottom-exposed cells.
    pub floor: Vec<FloorSample>,
    /// The light of the outside (empty when it was not read).
    pub light: OutsideLight,
    /// Fluid quads (plan 18), raw light.
    pub quads: Vec<Quad>,
    /// `[water, lava]` ARGB colours of the quads (`preview.fluids.*-color`).
    pub fluid_colors: [u32; 2],
}

/// The brightness of a surface (wall, floor glass, ceiling, portal) of the jar: the light of the
/// jar block of its cell in the real world, through `policy`.
#[must_use]
pub fn surface_light(key: InteriorKey, light: &OutsideLight, policy: &LightPolicy) -> Option<Light> {
    let cell = match key {
        InteriorKey::Surface { cell, .. } | InteriorKey::Floor(cell) => Some(cell),
        InteriorKey::Block(_) | InteriorKey::Quad(_) => None,
    };
    policy.finish(cell.and_then(|c| light.at(c)))
}

impl InteriorScene {
    /// The displays of the scene in Java's order: floor, then `surfaces`, then outside blocks.
    /// Floor samples whose block is not drawn (air, barrier, ...) produce no display.
    #[must_use]
    pub fn items(
        &self,
        scale: i32,
        size: [i32; 3],
        surfaces: &[InteriorItem],
        facts: &StateFacts,
        policy: &LightPolicy,
    ) -> Vec<InteriorItem> {
        let mut out = Vec::with_capacity(self.floor.len() + surfaces.len() + self.blocks.len());
        for f in &self.floor {
            if !facts.is_renderable_interior(f.state) {
                continue;
            }
            let (translation, sc) = floor_transform(f.cell, scale, size);
            // The floor block's visible face is its top: the light of the jar cell above it.
            out.push(InteriorItem::block(
                InteriorKey::Floor(f.cell),
                f.state,
                translation,
                sc,
                surface_light(InteriorKey::Floor(f.cell), &self.light, policy),
            ));
        }
        out.extend(surfaces.iter().map(|s| InteriorItem {
            light: surface_light(s.key, &self.light, policy),
            ..*s
        }));
        for b in &self.blocks {
            let (translation, mut sc) = interior_block_transform(b.d, scale, size);
            if b.shape != 0 {
                // A fluid stand-in (plan 18, mode `blocks`): squashed to the fluid height.
                sc[1] = sc[1] * f32::from(b.shape.min(9)) / 9.0;
            }
            out.push(InteriorItem::block(
                InteriorKey::Block(b.d),
                b.state,
                translation,
                sc,
                policy.finish(self.light.face(b.d)),
            ));
        }
        let h = super::interior::half_size(size);
        let s = scale as f32;
        let map = |p: [f32; 3]| [p[0] * s - h[0], p[1] * s - h[1], p[2] * s - h[2]];
        for q in &self.quads {
            let (translation, rotation, sc) = quad_transform(q, &map, s);
            let colour = match q.fluid {
                FluidKind::Water => self.fluid_colors[0],
                FluidKind::Lava => self.fluid_colors[1],
            };
            out.push(InteriorItem {
                key: InteriorKey::Quad(q.key()),
                state: 0,
                translation,
                scale: sc,
                light: fluid_light(policy.finish(q.light), q.fluid),
                rotation,
                argb: shaded_argb(colour, q.face),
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
            Some(o) if o.translation != n.translation || o.scale != n.scale || o.rotation != n.rotation => {
                replaced.insert(n.key);
                out.add.push(*n);
            }
            Some(o) if o.state != n.state || o.light != n.light || o.argb != n.argb => out.change.push(*n),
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
        InteriorItem::block(key, state, [t, 0.0, 0.0], [1.0; 3], None)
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
        // 2 ends + 4 walls per cell: every cell has its own glass per wall
        assert_eq!(s.len(), 10);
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
        // The portal's front lies on the shell's inner face (z = S = 4, local 4 - 2 = 2); the
        // black backing starts just behind the plane.
        assert!((slab.translation[2] + 6.0 / 16.0 * 0.04 - 2.0).abs() < 1e-5, "{slab:?}");
        assert!((backing.translation[2] - 2.012).abs() < 1e-5, "{backing:?}");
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
    fn scene_items_carry_the_light_of_the_outside() {
        use crate::preview::sample::LightMode;
        let mut facts = StateFacts::new();
        facts.record_renderable_interior(5, true);
        let mut light = OutsideLight::default();
        light.insert([0, 0, 0], Light::new(2, 15)); // the jar cell
        light.insert([2, 0, 0], Light::new(12, 9)); // air next to the outside block
        let scene = InteriorScene {
            blocks: vec![OutsideSample::new([1, 0, 0], 5), OutsideSample::new([5, 5, 5], 5)],
            floor: vec![FloorSample { cell: [0, 0, 0], state: 5 }],
            light,
            ..InteriorScene::default()
        };
        let surfaces = vec![item(InteriorKey::Surface { cell: [0, 0, 0], side: Side::Up, layer: 0 }, 10, 0.0)];
        let policy = LightPolicy::default();
        let items = scene.items(2, [2, 2, 2], &surfaces, &facts, &policy);
        let of = |k: InteriorKey| items.iter().find(|i| i.key == k).and_then(|i| i.light);
        // Floor and surfaces: the jar cell's light, with the block floor of 4.
        assert_eq!(of(InteriorKey::Floor([0, 0, 0])), Some(Light::new(4, 15)));
        assert_eq!(of(InteriorKey::Surface { cell: [0, 0, 0], side: Side::Up, layer: 0 }), Some(Light::new(4, 15)));
        // An outside block: its brightest neighbour (the jar cell counts too).
        assert_eq!(of(InteriorKey::Block([1, 0, 0])), Some(Light::new(12, 15)));
        // Nothing known around it: the fallback, never 0.
        assert_eq!(of(InteriorKey::Block([5, 5, 5])), Some(Light::new(4, 15)));
        // Client mode: no override at all.
        let client = LightPolicy { mode: LightMode::Client, ..policy };
        assert!(scene.items(2, [2, 2, 2], &surfaces, &facts, &client).iter().all(|i| i.light.is_none()));
    }

    #[test]
    fn a_light_only_change_is_an_in_place_change() {
        let k = InteriorKey::Block([1, 0, 0]);
        let a = InteriorItem { light: Some(Light::new(4, 15)), ..item(k, 5, 0.0) };
        let b = InteriorItem { light: Some(Light::new(14, 15)), ..a };
        let d = diff_items(&[a], &[b]);
        assert!(d.add.is_empty() && d.remove.is_empty());
        assert_eq!(d.change, vec![b]);
        assert!(diff_items(&[a], &[a]).is_empty());
    }

    #[test]
    fn scene_items_follow_java_order_and_skip_undrawn_floor() {
        let mut facts = StateFacts::new();
        facts.record_renderable_interior(5, true);
        let scene = InteriorScene {
            blocks: vec![OutsideSample::new([1, 0, 0], 5)],
            floor: vec![
                FloorSample { cell: [0, 0, 0], state: 5 },
                FloorSample { cell: [1, 0, 0], state: 0 },
            ],
            light: OutsideLight::default(),
            ..InteriorScene::default()
        };
        let surfaces = vec![item(InteriorKey::Surface { cell: [0, 0, 0], side: Side::Up, layer: 0 }, 10, 0.0)];
        let items = scene.items(2, [4, 2, 2], &surfaces, &facts, &LightPolicy::default());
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
