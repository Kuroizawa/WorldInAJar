//! How a block state is drawn in the previews (plan 18 §3.1): pairs, fluids and block-entity
//! contents, derived from the block's **name pattern and properties**, never from a list of
//! blocks, so a block a later Minecraft version adds is covered when it uses the same properties.
//!
//! * a **link** joins the two blocks of a pair (double chest, door / tall plant, bed, extended
//!   piston and its head): the offset to the other block and, when one exists, the state the
//!   block shows on its own (`chest[type=single]`, `piston[extended=false]`);
//! * a **fluid** cell (water, lava, bubble column; waterlogged blocks and the always-wet plants
//!   count as water) with its level;
//! * a **content** kind: a block whose look also depends on its block entity (sign text, banner
//!   patterns, a head's skin, pot sherds, campfire items, the lectern book).
//!
//! The plugin derives the form of every distinct state once (palette glue) and records it in a
//! [`FormTable`]; the samplers read it by state id. Unknown ids read as "no link, no fluid, no
//! content": drawn exactly as before plan 18.

use std::collections::HashMap;

/// A fluid the previews imitate.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
pub enum FluidKind {
    /// Water (also bubble columns, waterlogged blocks, kelp and seagrass).
    Water,
    /// Lava.
    Lava,
}

/// What the host says about a state's liquid (`block-state.is-liquid` and its outline shapes).
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum Liquid {
    /// Not a liquid.
    No,
    /// A liquid and nothing else (no outline shape): `water`, `lava`, `bubble_column`.
    Only,
    /// A block with a liquid in it (waterlogged blocks, kelp, seagrass).
    Wet,
}

/// A block whose block entity holds something a preview can draw (plan 18 §3.6).
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
pub enum ContentKind {
    /// A sign: standing / wall, plain / hanging.
    Sign {
        /// Attached to a wall (`*_wall_sign`, `*_wall_hanging_sign`).
        wall: bool,
        /// A hanging sign (`*_hanging_sign`).
        hanging: bool,
    },
    /// A banner (`*_banner`, `*_wall_banner`).
    Banner {
        /// A wall banner.
        wall: bool,
    },
    /// A player head (`player_head`, `player_wall_head`).
    Head {
        /// A wall head.
        wall: bool,
    },
    /// A decorated pot.
    Pot,
    /// A campfire or soul campfire.
    Campfire,
    /// A lectern holding a book (`has_book=true`).
    Lectern,
}

/// The content kind of a state with its orientation and the item that stands for the block.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct ContentForm {
    /// Kind.
    pub kind: ContentKind,
    /// Orientation in sixteenths of a turn about +y, as vanilla's `RotationSegment`: a standing
    /// block's `rotation` (0..=15), a facing south 0, west 4, north 8, east 12
    /// (`Direction.toYRot` / 22.5).
    pub yaw16: u8,
    /// Item drawn in place of the block (banner, head, pot), `None` for the other kinds.
    pub item: Option<String>,
}

/// The link of one block of a pair to the other block.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Link {
    /// Offset to the other block.
    pub offset: [i8; 3],
    /// Properties of the stand-alone look (all properties of the state, with the one that
    /// names the pair replaced), `None` when the block has no stand-alone look (door, bed, ...).
    pub alone: Option<Vec<(String, String)>>,
}

/// What [`derive`] found for one state.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Derived {
    /// Pair link.
    pub link: Option<Link>,
    /// Fluid and level (`0..=15`; 0 = source or a wet block).
    pub fluid: Option<(FluidKind, u8)>,
    /// Content kind.
    pub content: Option<ContentForm>,
}

/// One of the six directions as `(name, offset)`.
const DIRECTIONS: [(&str, [i8; 3]); 6] = [
    ("north", [0, 0, -1]),
    ("south", [0, 0, 1]),
    ("west", [-1, 0, 0]),
    ("east", [1, 0, 0]),
    ("up", [0, 1, 0]),
    ("down", [0, -1, 0]),
];

fn dir(name: &str) -> Option<[i8; 3]> {
    DIRECTIONS.iter().find(|(n, _)| *n == name).map(|(_, o)| *o)
}

fn horizontal(name: &str) -> Option<[i8; 3]> {
    dir(name).filter(|o| o[1] == 0)
}

const fn neg(o: [i8; 3]) -> [i8; 3] {
    [-o[0], -o[1], -o[2]]
}

/// Clockwise (seen from above) of a horizontal offset: north -> east -> south -> west.
const fn clockwise(o: [i8; 3]) -> [i8; 3] {
    [-o[2], 0, o[0]]
}

fn prop<'a>(props: &'a [(String, String)], key: &str) -> Option<&'a str> {
    props.iter().find(|(k, _)| k == key).map(|(_, v)| v.as_str())
}

fn with(props: &[(String, String)], key: &str, value: &str) -> Vec<(String, String)> {
    props
        .iter()
        .map(|(k, v)| (k.clone(), if k == key { value.to_owned() } else { v.clone() }))
        .collect()
}

/// `facing` as sixteenths of a turn (south 0, west 4, north 8, east 12).
fn facing_yaw16(props: &[(String, String)]) -> Option<u8> {
    match prop(props, "facing")? {
        "south" => Some(0),
        "west" => Some(4),
        "north" => Some(8),
        "east" => Some(12),
        _ => None,
    }
}

/// `rotation` (0..=15) of a standing block.
fn rotation(props: &[(String, String)]) -> Option<u8> {
    prop(props, "rotation")?.parse::<u8>().ok().filter(|r| *r < 16)
}

/// The pair link of a state (rules of plan 18 §3.1, first match).
fn link(props: &[(String, String)]) -> Option<Link> {
    // chest: `type` left / right with a horizontal facing (`chests.rs` `connected_direction`).
    if let (Some(t @ ("left" | "right")), Some(f)) = (prop(props, "type"), prop(props, "facing").and_then(horizontal)) {
        let offset = if t == "left" { clockwise(f) } else { neg(clockwise(f)) };
        return Some(Link {
            offset,
            alone: Some(with(props, "type", "single")),
        });
    }
    // two-high blocks: doors, tall plants, small dripleaf, pitcher plant (`half` upper / lower;
    // stairs and trapdoors use top / bottom).
    match prop(props, "half") {
        Some("lower") => return Some(Link { offset: [0, 1, 0], alone: None }),
        Some("upper") => return Some(Link { offset: [0, -1, 0], alone: None }),
        _ => {}
    }
    // bed: the foot's partner is in the facing direction, the head's opposite.
    if let (Some(part @ ("head" | "foot")), Some(f)) = (prop(props, "part"), prop(props, "facing").and_then(horizontal)) {
        let offset = if part == "foot" { f } else { neg(f) };
        return Some(Link { offset, alone: None });
    }
    // extended piston base: its head is in the facing direction.
    if prop(props, "extended") == Some("true")
        && let Some(f) = prop(props, "facing").and_then(dir)
    {
        return Some(Link {
            offset: f,
            alone: Some(with(props, "extended", "false")),
        });
    }
    // piston head: its base is behind it.
    if prop(props, "short").is_some()
        && let Some(f) = prop(props, "facing").and_then(dir)
    {
        return Some(Link { offset: neg(f), alone: None });
    }
    None
}

/// The fluid of a state.
fn fluid(name: &str, props: &[(String, String)], liquid: Liquid) -> Option<(FluidKind, u8)> {
    match liquid {
        Liquid::Only => {
            let level = prop(props, "level").and_then(|v| v.parse::<u8>().ok()).map(|l| l.min(15));
            match name {
                "bubble_column" => Some((FluidKind::Water, 0)),
                "water" => level.map(|l| (FluidKind::Water, l)),
                "lava" => level.map(|l| (FluidKind::Lava, l)),
                _ => None,
            }
        }
        Liquid::Wet => Some((FluidKind::Water, 0)),
        Liquid::No => (prop(props, "waterlogged") == Some("true")).then_some((FluidKind::Water, 0)),
    }
}

/// The content kind of a state, from its name pattern.
fn content(name: &str, props: &[(String, String)]) -> Option<ContentForm> {
    let standing = |kind: ContentKind, item: Option<String>| {
        rotation(props).map(|yaw16| ContentForm { kind, yaw16, item })
    };
    let walled = |kind: ContentKind, item: Option<String>| {
        facing_yaw16(props).map(|yaw16| ContentForm { kind, yaw16, item })
    };
    if name.ends_with("_wall_hanging_sign") {
        return walled(ContentKind::Sign { wall: true, hanging: true }, None);
    }
    if name.ends_with("_hanging_sign") {
        return standing(ContentKind::Sign { wall: false, hanging: true }, None);
    }
    if name.ends_with("_wall_sign") {
        return walled(ContentKind::Sign { wall: true, hanging: false }, None);
    }
    if name.ends_with("_sign") {
        return standing(ContentKind::Sign { wall: false, hanging: false }, None);
    }
    if let Some(color) = name.strip_suffix("_wall_banner") {
        return walled(ContentKind::Banner { wall: true }, Some(format!("{color}_banner")));
    }
    if name.ends_with("_banner") {
        return standing(ContentKind::Banner { wall: false }, Some(name.to_owned()));
    }
    match name {
        "player_head" => standing(ContentKind::Head { wall: false }, Some("player_head".to_owned())),
        "player_wall_head" => walled(ContentKind::Head { wall: true }, Some("player_head".to_owned())),
        "decorated_pot" => walled(ContentKind::Pot, Some("decorated_pot".to_owned())),
        "campfire" | "soul_campfire" => walled(ContentKind::Campfire, None),
        "lectern" if prop(props, "has_book") == Some("true") => walled(ContentKind::Lectern, None),
        _ => None,
    }
}

/// Blocks the content rules deliberately leave alone: mob heads and skulls are drawn by their
/// block state (their look is fixed per block).
#[must_use]
pub fn content_excluded(name: &str) -> bool {
    let name = name.strip_prefix("minecraft:").unwrap_or(name);
    (name.ends_with("_head") || name.ends_with("_skull")) && !name.starts_with("player_")
}

/// Whether the registry check (selftest `preview_forms_registry`) expects a content rule for this
/// block: a `rotation` 0..=15 property or a name ending in `sign`, `banner`, `head` or `skull`.
#[must_use]
pub fn wants_content_rule(name: &str, props: &[(String, String)]) -> bool {
    let name = name.strip_prefix("minecraft:").unwrap_or(name);
    rotation(props).is_some() || ["sign", "banner", "head", "skull"].iter().any(|s| name.ends_with(s))
}

/// Derives how a state is drawn from its block name (`minecraft:` optional) and properties.
#[must_use]
pub fn derive(name: &str, props: &[(String, String)], liquid: Liquid) -> Derived {
    let name = name.strip_prefix("minecraft:").unwrap_or(name);
    Derived {
        link: link(props),
        fluid: fluid(name, props, liquid),
        content: content(name, props),
    }
}

/// The recorded form of one state id.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Form {
    /// `(offset, stand-alone state id)` of a pair link.
    pub link: Option<([i8; 3], Option<u16>)>,
    /// Fluid and level.
    pub fluid: Option<(FluidKind, u8)>,
    /// Content kind.
    pub content: Option<ContentForm>,
    /// The state is a fluid and nothing else (`water`, `lava`, `bubble_column`, or an unknown
    /// fluid-only block): its block model is empty, the previews never draw it as a block.
    pub fluid_only: bool,
}

/// Forms by state id (sparse: only states with a link, a fluid or a content are stored).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FormTable {
    map: HashMap<u16, Form>,
}

impl FormTable {
    /// Records the form of `state`. A link of an occluding state is refused (defensive: no such
    /// state exists in 26.4; an occluding block never needs its partner to look whole).
    pub fn record(&mut self, state: u16, mut form: Form, occluding: bool) {
        if occluding {
            form.link = None;
        }
        if form == Form::default() {
            self.map.remove(&state);
        } else {
            self.map.insert(state, form);
        }
    }

    /// The form of `state`, `None` for an ordinary state (or one never recorded).
    #[must_use]
    pub fn get(&self, state: u16) -> Option<&Form> {
        self.map.get(&state)
    }

    /// The pair link of `state`.
    #[must_use]
    pub fn link(&self, state: u16) -> Option<([i8; 3], Option<u16>)> {
        self.map.get(&state).and_then(|f| f.link)
    }

    /// The fluid of `state`.
    #[must_use]
    pub fn fluid(&self, state: u16) -> Option<(FluidKind, u8)> {
        self.map.get(&state).and_then(|f| f.fluid)
    }

    /// Whether `state` is a fluid and nothing else ([`Form::fluid_only`]).
    #[must_use]
    pub fn fluid_only(&self, state: u16) -> bool {
        self.map.get(&state).is_some_and(|f| f.fluid_only)
    }

    /// The content form of `state`.
    #[must_use]
    pub fn content(&self, state: u16) -> Option<&ContentForm> {
        self.map.get(&state).and_then(|f| f.content.as_ref())
    }

    /// Whether `a` (with `a`'s link offset `offset`) and `b` (the state at `pos(a) + offset`)
    /// point at each other: only then are they a pair.
    #[must_use]
    pub fn mutual(&self, offset: [i8; 3], b: u16) -> bool {
        self.link(b).is_some_and(|(o, _)| o == neg(offset))
    }

    /// Number of states with a recorded form.
    #[must_use]
    pub fn len(&self) -> usize {
        self.map.len()
    }

    /// Whether nothing is recorded.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.map.is_empty()
    }
}

/// `pos + offset`.
#[must_use]
pub fn add(pos: [i32; 3], offset: [i8; 3]) -> [i32; 3] {
    [
        pos[0].saturating_add(i32::from(offset[0])),
        pos[1].saturating_add(i32::from(offset[1])),
        pos[2].saturating_add(i32::from(offset[2])),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(list: &[(&str, &str)]) -> Vec<(String, String)> {
        list.iter().map(|(k, v)| ((*k).to_owned(), (*v).to_owned())).collect()
    }

    fn link_of(name: &str, list: &[(&str, &str)]) -> Option<Link> {
        derive(name, &p(list), Liquid::No).link
    }

    #[test]
    fn chest_halves_point_at_each_other_in_every_facing() {
        // (facing, offset of the left half's partner = clockwise of the facing)
        let cases = [
            ("north", [1, 0, 0]),
            ("east", [0, 0, 1]),
            ("south", [-1, 0, 0]),
            ("west", [0, 0, -1]),
        ];
        for (facing, want) in cases {
            for block in ["chest", "trapped_chest", "copper_chest", "minecraft:waxed_oxidized_copper_chest"] {
                let left = link_of(block, &[("facing", facing), ("type", "left"), ("waterlogged", "false")]).unwrap();
                let right = link_of(block, &[("facing", facing), ("type", "right"), ("waterlogged", "false")]).unwrap();
                assert_eq!(left.offset, want, "{block} {facing}");
                assert_eq!(right.offset, neg(want), "{block} {facing}");
                assert_eq!(
                    left.alone,
                    Some(p(&[("facing", facing), ("type", "single"), ("waterlogged", "false")]))
                );
            }
            assert!(link_of("chest", &[("facing", facing), ("type", "single")]).is_none());
        }
        // a slab's `type` is not a chest type, an ender chest has none
        assert!(link_of("oak_slab", &[("type", "top")]).is_none());
        assert!(link_of("ender_chest", &[("facing", "north")]).is_none());
    }

    #[test]
    fn two_high_blocks_beds_and_pistons() {
        let lower = link_of("oak_door", &[("facing", "north"), ("half", "lower"), ("hinge", "left")]).unwrap();
        assert_eq!((lower.offset, lower.alone), ([0, 1, 0], None));
        assert_eq!(link_of("sunflower", &[("half", "upper")]).unwrap().offset, [0, -1, 0]);
        assert_eq!(link_of("small_dripleaf", &[("facing", "east"), ("half", "lower")]).unwrap().offset, [0, 1, 0]);
        assert!(link_of("oak_stairs", &[("facing", "north"), ("half", "top")]).is_none());
        assert!(link_of("oak_trapdoor", &[("half", "bottom")]).is_none());
        for (facing, o) in [("north", [0, 0, -1]), ("south", [0, 0, 1]), ("west", [-1, 0, 0]), ("east", [1, 0, 0])] {
            assert_eq!(link_of("red_bed", &[("facing", facing), ("part", "foot")]).unwrap().offset, o);
            assert_eq!(link_of("red_bed", &[("facing", facing), ("part", "head")]).unwrap().offset, neg(o));
        }
        for (facing, o) in DIRECTIONS {
            let base = link_of("sticky_piston", &[("extended", "true"), ("facing", facing)]).unwrap();
            assert_eq!(base.offset, o);
            assert_eq!(base.alone, Some(p(&[("extended", "false"), ("facing", facing)])));
            let head = link_of("piston_head", &[("facing", facing), ("short", "false"), ("type", "normal")]).unwrap();
            assert_eq!(head.offset, neg(o));
            assert!(link_of("piston", &[("extended", "false"), ("facing", facing)]).is_none());
        }
    }

    #[test]
    fn fluids_waterlogged_and_wet_plants() {
        let f = |name: &str, list: &[(&str, &str)], l: Liquid| derive(name, &p(list), l).fluid;
        assert_eq!(f("water", &[("level", "0")], Liquid::Only), Some((FluidKind::Water, 0)));
        assert_eq!(f("water", &[("level", "9")], Liquid::Only), Some((FluidKind::Water, 9)));
        assert_eq!(f("lava", &[("level", "3")], Liquid::Only), Some((FluidKind::Lava, 3)));
        assert_eq!(f("bubble_column", &[("drag", "true")], Liquid::Only), Some((FluidKind::Water, 0)));
        // an unknown fluid-only block: no fluid (the plugin hides it and logs once)
        assert_eq!(f("tar", &[("level", "0")], Liquid::Only), None);
        assert_eq!(f("kelp", &[("age", "3")], Liquid::Wet), Some((FluidKind::Water, 0)));
        assert_eq!(f("oak_stairs", &[("waterlogged", "true")], Liquid::No), Some((FluidKind::Water, 0)));
        assert_eq!(f("oak_stairs", &[("waterlogged", "false")], Liquid::No), None);
        assert_eq!(f("stone", &[], Liquid::No), None);
    }

    #[test]
    fn content_kinds_by_name_and_orientation() {
        let c = |name: &str, list: &[(&str, &str)]| derive(name, &p(list), Liquid::No).content;
        let sign = c("oak_sign", &[("rotation", "5"), ("waterlogged", "false")]).unwrap();
        assert_eq!((sign.kind, sign.yaw16, sign.item), (ContentKind::Sign { wall: false, hanging: false }, 5, None));
        let wall = c("birch_wall_sign", &[("facing", "east")]).unwrap();
        assert_eq!((wall.kind, wall.yaw16), (ContentKind::Sign { wall: true, hanging: false }, 12));
        let hang = c("oak_hanging_sign", &[("attached", "false"), ("rotation", "0")]).unwrap();
        assert_eq!(hang.kind, ContentKind::Sign { wall: false, hanging: true });
        let wh = c("oak_wall_hanging_sign", &[("facing", "north")]).unwrap();
        assert_eq!((wh.kind, wh.yaw16), (ContentKind::Sign { wall: true, hanging: true }, 8));
        let banner = c("red_banner", &[("rotation", "8")]).unwrap();
        assert_eq!((banner.kind, banner.item.as_deref()), (ContentKind::Banner { wall: false }, Some("red_banner")));
        let wb = c("light_blue_wall_banner", &[("facing", "west")]).unwrap();
        assert_eq!((wb.kind, wb.yaw16, wb.item.as_deref()), (ContentKind::Banner { wall: true }, 4, Some("light_blue_banner")));
        assert_eq!(c("player_head", &[("powered", "false"), ("rotation", "3")]).unwrap().kind, ContentKind::Head { wall: false });
        assert_eq!(c("player_wall_head", &[("facing", "south")]).unwrap().item.as_deref(), Some("player_head"));
        assert_eq!(c("decorated_pot", &[("cracked", "false"), ("facing", "north")]).unwrap().kind, ContentKind::Pot);
        assert_eq!(c("soul_campfire", &[("facing", "west"), ("lit", "true")]).unwrap().kind, ContentKind::Campfire);
        assert_eq!(c("lectern", &[("facing", "north"), ("has_book", "true")]).unwrap().kind, ContentKind::Lectern);
        assert!(c("lectern", &[("facing", "north"), ("has_book", "false")]).is_none());
        assert!(c("zombie_head", &[("rotation", "0")]).is_none());
        assert!(content_excluded("zombie_head") && content_excluded("minecraft:skeleton_wall_skull"));
        assert!(!content_excluded("player_head"));
        assert!(wants_content_rule("oak_sign", &[]) && wants_content_rule("x", &p(&[("rotation", "3")])));
        assert!(!wants_content_rule("stone", &[]));
    }

    #[test]
    fn table_records_and_checks_mutual_links() {
        let mut t = FormTable::default();
        t.record(10, Form { link: Some(([1, 0, 0], Some(12))), ..Form::default() }, false);
        t.record(11, Form { link: Some(([-1, 0, 0], Some(13))), ..Form::default() }, false);
        t.record(20, Form { link: Some(([0, 1, 0], None)), ..Form::default() }, true); // occluding: refused
        t.record(30, Form::default(), false);
        assert_eq!(t.len(), 1 + 1);
        assert!(t.mutual([1, 0, 0], 11));
        assert!(!t.mutual([1, 0, 0], 10));
        assert!(!t.mutual([1, 0, 0], 999));
        assert_eq!(t.link(20), None);
        assert_eq!(t.get(30), None);
        assert_eq!(add([1, 2, 3], [-1, 0, 1]), [0, 2, 4]);
    }
}
