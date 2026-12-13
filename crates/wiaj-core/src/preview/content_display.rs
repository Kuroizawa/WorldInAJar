//! What a preview draws for a block entity's content (plan 18 §3.6.2): the placement of each
//! extra display in the block's own coordinates, and its payload.
//!
//! Every number follows the vanilla 26.4 client renderers (named per item below). A placement is
//! given for a block at the origin with unit size; the previews map it with the same block mapping
//! as the block display beside it (translation plus uniform scale `u`): `point` goes through the
//! mapping, `scale` is multiplied by `u`, `rotation` is unchanged.
//!
//! Text displays: the client draws a text display's text under `R_y(pi)` and `S(-0.025)`
//! (`DisplayRenderer.TextDisplayRenderer.submitInner`), i.e. text pixel `(x, y)` lands at
//! `(0.025 x, -0.025 y, 0)` in the display's frame, lines `10` pixels apart, the block of `n`
//! lines shifted by `(1 - width / 2, -(10 n - 1))`. A sign draws line `i` of width `w` at
//! `(-w / 2, h i - 2 h)` (`h` = its line height) under its text transformation
//! (`AbstractSignRenderer.submitSignText`). Matching both gives the numbers below.

use std::sync::Arc;

use crate::preview::content::{Content, SignSide, Tag, parse_network_tag, plain_text};
use crate::preview::form::{ContentForm, ContentKind};
use crate::preview::item_ids::item_id;
use crate::preview::item_wire::{
    CONTEXT_FIXED, CONTEXT_NONE, banner_patterns_component, component, item_ref_stack, item_stack,
    pot_decorations_component, profile_component,
};
use crate::preview::wire::Light;

/// What an extra display shows.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Payload {
    /// A text display with this text component (network NBT).
    Text(Arc<Vec<u8>>),
    /// An item display of this item stack (`ITEM_STACK` value) in display context `context`.
    Item {
        /// The item stack bytes.
        stack: Arc<Vec<u8>>,
        /// `ItemDisplayContext` ordinal.
        context: u8,
    },
}

/// One extra display of a content, in block-local coordinates.
#[derive(Clone, Debug, PartialEq)]
pub struct ContentDisplay {
    /// Which display of the block (sign: 0 front, 1 back).
    pub part: u8,
    /// Block-local point the display's translation maps to.
    pub point: [f64; 3],
    /// Left rotation `(x, y, z, w)`.
    pub rotation: [f32; 4],
    /// Scale per block unit.
    pub scale: [f64; 3],
    /// Brightness override.
    pub light: Option<Light>,
    /// What it shows.
    pub payload: Payload,
    /// The display stands for the block itself (banner, head, pot): the block display is not
    /// drawn.
    pub replaces_block: bool,
}

impl ContentDisplay {
    /// Whether the display shows text (the miniature's text range applies).
    #[must_use]
    pub const fn is_text(&self) -> bool {
        matches!(self.payload, Payload::Text(_))
    }
}

/// Which contents are drawn and their limits (`[preview.content]`).
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct ContentSwitches {
    /// Sign and hanging-sign text.
    pub signs: bool,
    /// Banner patterns.
    pub banners: bool,
    /// Head skins.
    pub heads: bool,
    /// Pot sherds.
    pub pots: bool,
    /// Campfire items.
    pub campfires: bool,
    /// The lectern's book.
    pub lecterns: bool,
    /// A sign side whose component is larger is sent as plain text cut to 4 x 64 characters.
    pub max_text_bytes: usize,
    /// Extra displays per scene (text displays, campfire and lectern items), nearest first.
    pub max_entities: usize,
}

impl Default for ContentSwitches {
    fn default() -> Self {
        Self { signs: true, banners: true, heads: true, pots: true, campfires: true, lecterns: true, max_text_bytes: 1024, max_entities: 128 }
    }
}

// ---------------------------------------------------------------------------------------------
// Rotations
// ---------------------------------------------------------------------------------------------

/// The quaternion of a rotation by `deg` degrees about +y (JOML `rotationY`).
#[must_use]
pub fn rot_y(deg: f64) -> [f32; 4] {
    let half = deg.to_radians() / 2.0;
    [0.0, half.sin() as f32, 0.0, half.cos() as f32]
}

/// Rotates `v` by `deg` degrees about +y (right-handed, as JOML).
fn apply_y(deg: f64, v: [f64; 3]) -> [f64; 3] {
    let (s, c) = deg.to_radians().sin_cos();
    [c * v[0] + s * v[2], v[1], -s * v[0] + c * v[2]]
}

fn add(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [a[0] + b[0], a[1] + b[1], a[2] + b[2]]
}

/// Quaternion product `a * b` (`x, y, z, w`).
fn qmul(a: [f64; 4], b: [f64; 4]) -> [f64; 4] {
    let [ax, ay, az, aw] = a;
    let [bx, by, bz, bw] = b;
    [
        aw * bx + ax * bw + ay * bz - az * by,
        aw * by - ax * bz + ay * bw + az * bx,
        aw * bz + ax * by - ay * bx + az * bw,
        aw * bw - ax * bx - ay * by - az * bz,
    ]
}

/// A rotation by `deg` degrees about the unit axis `axis` (f64).
fn qaxis(axis: [f64; 3], deg: f64) -> [f64; 4] {
    let (s, c) = (deg.to_radians() / 2.0).sin_cos();
    [axis[0] * s, axis[1] * s, axis[2] * s, c]
}

/// Rotates `v` by the unit quaternion `q`.
fn qapply(q: [f64; 4], v: [f64; 3]) -> [f64; 3] {
    let u = [q[0], q[1], q[2]];
    let w = q[3];
    let cross = |a: [f64; 3], b: [f64; 3]| [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]];
    let t = cross(u, v).map(|c| 2.0 * c);
    let ut = cross(u, t);
    [v[0] + w * t[0] + ut[0], v[1] + w * t[1] + ut[1], v[2] + w * t[2] + ut[2]]
}

const fn to_f32(q: [f64; 4]) -> [f32; 4] {
    [q[0] as f32, q[1] as f32, q[2] as f32, q[3] as f32]
}

const X: [f64; 3] = [1.0, 0.0, 0.0];
const Y: [f64; 3] = [0.0, 1.0, 0.0];
const Z: [f64; 3] = [0.0, 0.0, 1.0];

// ---------------------------------------------------------------------------------------------
// Items (heads, banners, pots, campfires, lecterns)
// ---------------------------------------------------------------------------------------------
//
// An item display draws its item under `R_y(pi)` (`DisplayRenderer.ItemDisplayRenderer`), then
// the display context transform (`ItemTransform.apply`: `NONE` is only `T(-0.5,-0.5,-0.5)`) and
// the item model's own transformation (`items/*.json`, `ItemStackRenderState`). The placements
// below make that chain equal to the block entity renderer's chain on the same model.

/// Head (`SkullBlockRenderer.createGroundTransformation` / `createWallTransformation`; the item
/// `player_head` carries `T(0.5,0,0.5) R_x(180)`): standing at the block centre turned
/// `R_y(-22.5 r)`; on a wall facing `f` at `(0.5 - 0.25 fx, 0.75, 0.5 - 0.25 fz)` turned
/// `R_y(-yRot(opposite f))`.
#[must_use]
pub fn head_placement(wall: bool, yaw16: u8) -> ([f64; 3], [f32; 4]) {
    let a = 22.5 * f64::from(yaw16 % 16);
    if !wall {
        return ([0.5, 0.5, 0.5], to_f32(qaxis(Y, -a)));
    }
    let (fx, fz) = (-a.to_radians().sin(), a.to_radians().cos());
    ([0.5 - 0.25 * fx, 0.75, 0.5 - 0.25 * fz], to_f32(qaxis(Y, -(a + 180.0))))
}

/// Offset of the wall banner's cloth from the standing one's, in the banner's frame: the wall
/// model has the flag and bar at model `(0, -20.5, 10.5)`, the standing one (the only item model)
/// at `(0, -44, 0)` (`BannerFlagModel`, `BannerModel`), times the model scale `(2/3, -2/3, -2/3)`.
const BANNER_WALL_OFFSET: [f64; 3] = [0.0, -23.5 / 16.0 * (2.0 / 3.0), -10.5 / 16.0 * (2.0 / 3.0)];

/// Banner (`BannerRenderer.modelTransformation`: `T(0.5,0,0.5) R_y(-a) S(2/3,-2/3,-2/3)`, the same
/// translation and scale as the banner item): the block centre, turned `R_y(-a + 180)`; a wall
/// banner (the item is always the standing model) moved by [`BANNER_WALL_OFFSET`] turned with it.
#[must_use]
pub fn banner_placement(wall: bool, yaw16: u8) -> ([f64; 3], [f32; 4]) {
    let a = 22.5 * f64::from(yaw16 % 16);
    let mut point = [0.5, 0.5, 0.5];
    if wall {
        let off = apply_y(-a, BANNER_WALL_OFFSET);
        point = add(point, off);
    }
    (point, to_f32(qaxis(Y, 180.0 - a)))
}

/// Decorated pot (`DecoratedPotRenderer.createModelTransformation`: `R_y(180 - yRot)` about the
/// block centre; the item has no transformation): the block centre turned `R_y(-yRot)`.
#[must_use]
pub fn pot_placement(yaw16: u8) -> ([f64; 3], [f32; 4]) {
    ([0.5, 0.5, 0.5], to_f32(qaxis(Y, -22.5 * f64::from(yaw16 % 16))))
}

/// Scale of a campfire item.
pub const CAMPFIRE_ITEM_SCALE: f64 = 0.375;

/// Campfire slot `slot` (`CampfireRenderer.submit`): `T(0.5,0.44921875,0.5) R_y(-yRot(d)) R_x(90)
/// T(-0.3125,-0.3125,0) S(0.375)` with `d = from2DDataValue((slot + facing) % 4)`; the display
/// sits at that chain's origin, turned `R_y(-yRot(d)) R_x(90) R_y(180)` (undoing the display's own
/// half turn), context `FIXED` as vanilla.
#[must_use]
pub fn campfire_placement(yaw16: u8, slot: u8) -> ([f64; 3], [f32; 4]) {
    let d = (u16::from(slot) + u16::from(yaw16 / 4)) % 4;
    let yrot = 90.0 * f64::from(d);
    let turn = qmul(qaxis(Y, -yrot), qaxis(X, 90.0));
    let point = add([0.5, 0.449_218_75, 0.5], qapply(turn, [-0.3125, -0.3125, 0.0]));
    (point, to_f32(qmul(turn, qaxis(Y, 180.0))))
}

/// Scale of the lectern's book item.
pub const LECTERN_BOOK_SCALE: f64 = 0.5;

/// Lectern book, an approximation (Q4): vanilla draws an open-book model under
/// `T(0.5,1.0625,0.5) R_y(-yRot) R_z(67.5) T(0,-0.125,0)` with `yRot` of the facing turned
/// clockwise (`LecternRenderer`). The flat book item is put at that model origin, its plane in
/// the plane the open pages lie in (spine along the slope): `R_y(-yRot) R_z(67.5) R_y(90)`, the
/// display's own half turn undone.
#[must_use]
pub fn lectern_placement(yaw16: u8) -> ([f64; 3], [f32; 4]) {
    let yrot = 22.5 * f64::from(yaw16 % 16) + 90.0;
    let turn = qmul(qaxis(Y, -yrot), qaxis(Z, 67.5));
    let point = add([0.5, 1.0625, 0.5], qapply(turn, [0.0, -0.125, 0.0]));
    (point, to_f32(qmul(qmul(turn, qaxis(Y, 90.0)), qaxis(Y, -180.0))))
}

// ---------------------------------------------------------------------------------------------
// Signs
// ---------------------------------------------------------------------------------------------

/// `StandingSignRenderer` text scale `g`.
pub const SIGN_TEXT_SCALE: f64 = 0.010_416_667;
/// `HangingSignRenderer` text scale `h`.
pub const HANGING_TEXT_SCALE: f64 = 0.014_062_5;
/// Text display pixel size (`DisplayRenderer.TextDisplayRenderer`).
const DISPLAY_PIXEL: f64 = 0.025;
/// Lines of a sign.
const SIGN_LINES: usize = 4;
/// Characters per line of the plain-text fallback.
const FALLBACK_LINE_CHARS: usize = 64;
/// Line width of a sign's text display: no wrapping.
pub const SIGN_LINE_WIDTH: i32 = 100_000;

/// The placement of one side's text display of a sign of `kind` turned by `yaw16` sixteenths.
///
/// Standing and wall signs (`StandingSignRenderer.textTransformation`):
/// `T(0.5,0.5,0.5) R_y(-a) [wall: T(0,-0.3125,-0.4375)] [back: R_y(180)] T(0,0.33333334,0.046666667) S(g,-g,g)`;
/// hanging signs (`HangingSignRenderer.textTransformation`):
/// `T(0.5,0.9375,0.5) R_y(-a) T(0,-0.3125,0) [back: R_y(180)] T(0,-0.32,0.073) S(h,-h,h)`.
/// The display sits at `F(-k, -19 k, 0)` (standing; `k = g`) or `F(-k, -17.1 k, 0)` (hanging;
/// `k = h`), where `F` is the chain without its scale, turned as the text, scaled `k / 0.025`
/// (hanging: y `0.9` of that, so its 10-pixel lines step by the sign's 9).
#[must_use]
pub fn sign_placement(wall: bool, hanging: bool, yaw16: u8, back: bool) -> ([f64; 3], [f32; 4], [f64; 3]) {
    let a = 22.5 * f64::from(yaw16 % 16);
    let turn = -a + if back { 180.0 } else { 0.0 };
    let (base, pre, offset, k, y_lines) = if hanging {
        ([0.5, 0.9375, 0.5], [0.0, -0.3125, 0.0], [0.0, -0.32, 0.073], HANGING_TEXT_SCALE, 17.1)
    } else {
        let pre = if wall { [0.0, -0.3125, -0.4375] } else { [0.0; 3] };
        ([0.5, 0.5, 0.5], pre, [0.0, 0.333_333_34, 0.046_666_667], SIGN_TEXT_SCALE, 19.0)
    };
    // F(v) = base + R(-a) (pre + R_back (offset + v)).
    let v = [-k, -y_lines * k, 0.0];
    let inner = apply_y(if back { 180.0 } else { 0.0 }, add(offset, v));
    let point = add(base, apply_y(-a, add(pre, inner)));
    let s = k / DISPLAY_PIXEL;
    let scale = if hanging { [s, s * 0.9, s] } else { [s, s, s] };
    (point, rot_y(turn), scale)
}

/// `AbstractSignRenderer.BRIGHT_TEXT_COLORS` in dye order (RGB).
pub const SIGN_BRIGHT_COLORS: [u32; 16] = [
    0xFF_FFFF, 0xFF_681F, 0xFF_00FF, 0x9A_C0CD, 0xFF_FF00, 0xBF_FF00, 0xFF_69B4, 0x80_8080, 0xD3_D3D3, 0x00_FFFF, 0xA0_20F0,
    0x00_00FF, 0x8B_4513, 0x00_FF00, 0xFF_0000, 0x00_0000,
];

/// The text colour (RGB) of a sign side: the bright colour when glowing, else
/// `ARGB.scaleRGB(c, 0.4)` (each channel `(int)(channel * 0.4f)`).
#[must_use]
pub fn sign_text_color(dye: u8, glowing: bool) -> u32 {
    let c = SIGN_BRIGHT_COLORS.get(usize::from(dye)).copied().unwrap_or(0);
    if glowing {
        return c;
    }
    let scale = |shift: u32| -> u32 {
        let ch = ((c >> shift) & 0xFF) as f32;
        ((ch * 0.4_f32) as u32).min(255) << shift
    };
    scale(16) | scale(8) | scale(0)
}

/// The light a sign side's text is drawn at: full block and sky light when glowing, else the
/// block's own.
#[must_use]
pub const fn sign_text_light(glowing: bool, block: Option<Light>) -> Option<Light> {
    if glowing { Some(Light::new(15, 15)) } else { block }
}

fn text(s: &str) -> Tag {
    Tag::Compound(vec![("text".to_owned(), Tag::String(s.to_owned()))])
}

/// A line as a compound for an `extra` list: a string becomes `{text: s}`; an empty line becomes
/// one space, so the display always has four lines (a sign's height).
fn line_compound(line: &[u8]) -> Tag {
    let tag = parse_network_tag(line).unwrap_or(Tag::String(String::new()));
    let tag = match tag {
        Tag::String(s) => text(&s),
        c @ Tag::Compound(_) => c,
        _ => text(""),
    };
    if plain_text(&tag).is_empty() && !has_non_literal(&tag) { text(" ") } else { tag }
}

/// Whether a component holds parts that are not literal text (a translation, a keybind, a
/// score...), which can render without any `text`.
fn has_non_literal(tag: &Tag) -> bool {
    match tag {
        Tag::Compound(entries) => entries.iter().any(|(k, v)| match k.as_str() {
            "translate" | "keybind" | "score" | "selector" | "nbt" | "object" | "sprite" | "atlas" => true,
            "extra" => v.as_list().is_some_and(|l| l.iter().any(has_non_literal)),
            _ => false,
        }),
        _ => false,
    }
}

/// The text component of a sign side: `{text: "", color: "#RRGGBB", extra: [line 0, "\n",
/// line 1, "\n", line 2, "\n", line 3]}` (a line's own colours win, as on the sign). When it is
/// larger than `max_bytes`, the plain text of each line cut to 64 characters instead.
#[must_use]
pub fn sign_component(side: &SignSide, max_bytes: usize) -> Vec<u8> {
    let color = Tag::String(format!("#{:06X}", sign_text_color(side.dye, side.glowing)));
    let build = |lines: Vec<Tag>| {
        let mut extra = Vec::with_capacity(SIGN_LINES * 2);
        for (i, l) in lines.into_iter().enumerate() {
            if i > 0 {
                extra.push(text("\n"));
            }
            extra.push(l);
        }
        Tag::Compound(vec![
            ("text".to_owned(), Tag::String(String::new())),
            ("color".to_owned(), color.clone()),
            ("extra".to_owned(), Tag::List(10, extra)),
        ])
        .to_network()
    };
    let full = build(side.lines.iter().map(|l| line_compound(l)).collect());
    if full.len() <= max_bytes {
        return full;
    }
    let plain = side
        .lines
        .iter()
        .map(|l| {
            let t = parse_network_tag(l).map(|t| plain_text(&t)).unwrap_or_default();
            let cut: String = t.chars().filter(|c| *c != '\n').take(FALLBACK_LINE_CHARS).collect();
            text(if cut.is_empty() { " " } else { &cut })
        })
        .collect();
    build(plain)
}

/// Whether a viewer at `pos` gets the miniature's sign text: its distance to the jar's outside
/// box `[lo, hi]` is at most `range` blocks (plan 18 §3.7); `range <= 0` = never.
#[must_use]
pub fn within_text_range(pos: [f64; 3], lo: [f64; 3], hi: [f64; 3], range: f64) -> bool {
    if range.is_nan() || range <= 0.0 {
        return false;
    }
    let mut d2 = 0.0;
    for ((p, l), h) in pos.iter().zip(lo.iter()).zip(hi.iter()) {
        let out = if p < l { l - p } else if p > h { p - h } else { 0.0 };
        d2 += out * out;
    }
    d2 <= range * range
}

/// The extra displays of `content` on a block of form `form` whose block display has the light
/// `block_light`; nothing for a kind that is switched off (phase 7: signs).
#[must_use]
pub fn content_displays(form: &ContentForm, content: &Content, block_light: Option<Light>, sw: &ContentSwitches) -> Vec<ContentDisplay> {
    match (form.kind, content) {
        (ContentKind::Sign { wall, hanging }, Content::Sign { front, back }) if sw.signs => [(0u8, front), (1u8, back)]
            .into_iter()
            .filter_map(|(part, side)| {
                let side = side.as_ref()?;
                let (point, rotation, scale) = sign_placement(wall, hanging, form.yaw16, part == 1);
                Some(ContentDisplay {
                    part,
                    point,
                    rotation,
                    scale,
                    light: sign_text_light(side.glowing, block_light),
                    payload: Payload::Text(Arc::new(sign_component(side, sw.max_text_bytes))),
                    replaces_block: false,
                })
            })
            .collect(),
        (ContentKind::Head { wall }, Content::Head { profile }) if sw.heads => {
            let Some((id, bytes)) = form.item.as_deref().and_then(item_id).zip(profile_component(profile)) else {
                return Vec::new();
            };
            let (point, rotation) = head_placement(wall, form.yaw16);
            vec![block_item(point, rotation, block_light, item_stack(id, &[(component::PROFILE, bytes)]))]
        }
        (ContentKind::Banner { wall }, Content::Banner { layers }) if sw.banners && !layers.is_empty() => {
            let Some(id) = form.item.as_deref().and_then(item_id) else { return Vec::new() };
            let (point, rotation) = banner_placement(wall, form.yaw16);
            let comp = banner_patterns_component(layers);
            vec![block_item(point, rotation, block_light, item_stack(id, &[(component::BANNER_PATTERNS, comp)]))]
        }
        (ContentKind::Pot, Content::Pot { sherds }) if sw.pots && sherds.iter().any(Option::is_some) => {
            let Some(id) = form.item.as_deref().and_then(item_id) else { return Vec::new() };
            let (point, rotation) = pot_placement(form.yaw16);
            let comp = pot_decorations_component(sherds);
            vec![block_item(point, rotation, block_light, item_stack(id, &[(component::POT_DECORATIONS, comp)]))]
        }
        (ContentKind::Campfire, Content::Campfire { items }) if sw.campfires => items
            .iter()
            .enumerate()
            .filter_map(|(slot, item)| {
                let stack = item_ref_stack(item.as_ref()?)?;
                let (point, rotation) = campfire_placement(form.yaw16, u8::try_from(slot).ok()?);
                Some(ContentDisplay {
                    part: u8::try_from(slot).ok()?,
                    point,
                    rotation,
                    scale: [CAMPFIRE_ITEM_SCALE; 3],
                    light: block_light,
                    payload: Payload::Item { stack: Arc::new(stack), context: CONTEXT_FIXED },
                    replaces_block: false,
                })
            })
            .collect(),
        (ContentKind::Lectern, Content::Lectern { book }) if sw.lecterns => {
            let Some(stack) = item_ref_stack(book) else { return Vec::new() };
            let (point, rotation) = lectern_placement(form.yaw16);
            vec![ContentDisplay {
                part: 0,
                point,
                rotation,
                scale: [LECTERN_BOOK_SCALE; 3],
                light: block_light,
                payload: Payload::Item { stack: Arc::new(stack), context: CONTEXT_FIXED },
                replaces_block: false,
            }]
        }
        _ => Vec::new(),
    }
}

/// Item names of a drawn content that the id table does not know (newer server data, a modded
/// item): the block's own item (banner, head, pot) and the items in it. Such an item is not drawn
/// (§5); the plugin logs each name once.
#[must_use]
pub fn unknown_item_names(form: &ContentForm, content: &Content) -> Vec<String> {
    let mut names: Vec<&str> = Vec::new();
    match content {
        Content::Sign { .. } => {}
        Content::Banner { .. } | Content::Head { .. } => names.extend(form.item.as_deref()),
        Content::Pot { sherds } => {
            names.extend(form.item.as_deref());
            names.extend(sherds.iter().flatten().map(String::as_str));
        }
        Content::Campfire { items } => names.extend(items.iter().flatten().map(|i| i.id.as_str())),
        Content::Lectern { book } => names.push(book.id.as_str()),
    }
    names.into_iter().filter(|n| item_id(n).is_none()).map(str::to_owned).collect()
}

/// The contents of one drawn block, before the content cap.
#[derive(Clone, Debug, PartialEq)]
pub struct BlockContents<K> {
    /// The block's key in its scene.
    pub key: K,
    /// Squared distance that orders the blocks (miniature: to the nearest viewer; interior
    /// preview: to the jar).
    pub dist2: f64,
    /// The block's content kind.
    pub kind: ContentKind,
    /// Its displays (`content_displays`).
    pub displays: Vec<ContentDisplay>,
}

/// Order among equally near contents (plan 18 §3.6.3): signs, then campfires, then lecterns.
/// Banners, heads and pots replace their block and are never capped (rank 3).
#[must_use]
pub const fn cap_rank(kind: ContentKind) -> u8 {
    match kind {
        ContentKind::Sign { .. } => 0,
        ContentKind::Campfire => 1,
        ContentKind::Lectern => 2,
        ContentKind::Banner { .. } | ContentKind::Head { .. } | ContentKind::Pot => 3,
    }
}

/// Applies `preview.content.max-entities` (plan 18 §3.6.3): the blocks are taken nearest first
/// (ties: [`cap_rank`], then the key), each with all of its extra displays (those that do not
/// replace their block) while they fit in `max`; a block whose extras do not fit loses them
/// all (a sign is never drawn with one side only), and a farther block with fewer may still
/// fit. Displays that replace their block are always kept: they cost no entity. The result is in
/// that order.
#[must_use]
pub fn cap_contents<K: Ord>(mut blocks: Vec<BlockContents<K>>, max: usize) -> Vec<BlockContents<K>> {
    blocks.sort_by(|a, b| {
        a.dist2
            .total_cmp(&b.dist2)
            .then(cap_rank(a.kind).cmp(&cap_rank(b.kind)))
            .then(a.key.cmp(&b.key))
    });
    let mut left = max;
    for b in &mut blocks {
        let extra = b.displays.iter().filter(|d| !d.replaces_block).count();
        if extra <= left {
            left -= extra;
        } else {
            b.displays.retain(|d| d.replaces_block);
        }
    }
    blocks
}

/// An item display that stands for its block (context `NONE`, unit scale).
fn block_item(point: [f64; 3], rotation: [f32; 4], light: Option<Light>, stack: Vec<u8>) -> ContentDisplay {
    ContentDisplay {
        part: 0,
        point,
        rotation,
        scale: [1.0; 3],
        light,
        payload: Payload::Item { stack: Arc::new(stack), context: CONTEXT_NONE },
        replaces_block: true,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const TOL: f64 = 1e-5;

    // 4x4 affine matrices for the item chains (column vectors, row-major storage).
    type M = [[f64; 4]; 4];

    fn mmul(a: M, b: M) -> M {
        let mut r = [[0.0; 4]; 4];
        for i in 0..4 {
            for j in 0..4 {
                r[i][j] = (0..4).map(|k| a[i][k] * b[k][j]).sum();
            }
        }
        r
    }

    fn tr(v: [f64; 3]) -> M {
        [[1.0, 0.0, 0.0, v[0]], [0.0, 1.0, 0.0, v[1]], [0.0, 0.0, 1.0, v[2]], [0.0, 0.0, 0.0, 1.0]]
    }

    fn sc(v: [f64; 3]) -> M {
        [[v[0], 0.0, 0.0, 0.0], [0.0, v[1], 0.0, 0.0], [0.0, 0.0, v[2], 0.0], [0.0, 0.0, 0.0, 1.0]]
    }

    fn rq(q: [f64; 4]) -> M {
        let c = |v: [f64; 3]| qapply(q, v);
        let (x, y, z) = (c(X), c(Y), c(Z));
        [[x[0], y[0], z[0], 0.0], [x[1], y[1], z[1], 0.0], [x[2], y[2], z[2], 0.0], [0.0, 0.0, 0.0, 1.0]]
    }

    fn rot(axis: [f64; 3], deg: f64) -> M {
        rq(qaxis(axis, deg))
    }

    fn chain(ms: &[M]) -> M {
        ms.iter().fold(tr([0.0; 3]), |acc, m| mmul(acc, *m))
    }

    fn at(m: M, p: [f64; 3]) -> [f64; 3] {
        let v = [p[0], p[1], p[2], 1.0];
        let r = |i: usize| (0..4).map(|k| m[i][k] * v[k]).sum::<f64>();
        [r(0), r(1), r(2)]
    }

    /// The item display chain of a placement: `T(point) R(q) S(scale) R_y(180)` (the display's own
    /// half turn), for a block at the origin with unit size.
    fn display(point: [f64; 3], q: [f32; 4], scale: f64) -> M {
        let q = [f64::from(q[0]), f64::from(q[1]), f64::from(q[2]), f64::from(q[3])];
        chain(&[tr(point), rq(q), sc([scale; 3]), rot(Y, 180.0)])
    }

    fn same(a: M, b: M) {
        let pts = [[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0], [0.3, -0.7, 0.45], [-2.0, 1.5, 0.25]];
        for p in pts {
            let (x, y) = (at(a, p), at(b, p));
            assert!(close(x, y), "{p:?}: {x:?} vs {y:?}");
        }
    }

    /// `NONE` context: `T(-0.5,-0.5,-0.5)`, then the item model's transformation.
    fn none_ctx(item: M) -> M {
        mmul(tr([-0.5; 3]), item)
    }

    #[test]
    fn heads_land_on_the_skull_renderer() {
        let item = chain(&[tr([0.5, 0.0, 0.5]), rot(X, 180.0)]); // items/player_head.json
        for r in 0..16u8 {
            let (p, q) = head_placement(false, r);
            let vanilla = chain(&[tr([0.5, 0.0, 0.5]), rot(Y, -22.5 * f64::from(r)), sc([-1.0, -1.0, 1.0])]);
            same(mmul(display(p, q, 1.0), none_ctx(item)), vanilla);
        }
        // wall facings south, west, north, east (step x, z) and yRot of the opposite facing
        for (yaw16, f, opp) in [(0u8, [0.0, 1.0], 180.0), (4, [-1.0, 0.0], 270.0), (8, [0.0, -1.0], 0.0), (12, [1.0, 0.0], 90.0)] {
            let (p, q) = head_placement(true, yaw16);
            let vanilla = chain(&[tr([0.5 - f[0] * 0.25, 0.25, 0.5 - f[1] * 0.25]), rot(Y, -opp), sc([-1.0, -1.0, 1.0])]);
            same(mmul(display(p, q, 1.0), none_ctx(item)), vanilla);
        }
    }

    #[test]
    fn banners_land_on_the_banner_renderer() {
        let k = 2.0 / 3.0;
        let item = chain(&[tr([0.5, 0.0, 0.5]), sc([k, -k, -k])]); // items/*_banner.json
        for r in 0..16u8 {
            let (p, q) = banner_placement(false, r);
            let vanilla = chain(&[tr([0.5, 0.0, 0.5]), rot(Y, -22.5 * f64::from(r)), sc([k, -k, -k])]);
            same(mmul(display(p, q, 1.0), none_ctx(item)), vanilla);
        }
        // Wall: the standing model's point p is drawn where the wall model draws p + (0, 23.5,
        // 10.5) / 16 (flag and bar moved from (0,-44,0) to (0,-20.5,10.5)).
        let shift = tr([0.0, 23.5 / 16.0, 10.5 / 16.0]);
        for yaw16 in [0u8, 4, 8, 12] {
            let (p, q) = banner_placement(true, yaw16);
            let vanilla = chain(&[tr([0.5, 0.0, 0.5]), rot(Y, -22.5 * f64::from(yaw16)), sc([k, -k, -k]), shift]);
            same(mmul(display(p, q, 1.0), none_ctx(item)), vanilla);
        }
    }

    #[test]
    fn pots_land_on_the_pot_renderer() {
        for yaw16 in [0u8, 4, 8, 12] {
            let (p, q) = pot_placement(yaw16);
            let c = [0.5, 0.5, 0.5];
            let vanilla = chain(&[tr(c), rot(Y, 180.0 - 22.5 * f64::from(yaw16)), tr([-0.5; 3])]);
            same(mmul(display(p, q, 1.0), none_ctx(tr([0.0; 3]))), vanilla);
        }
    }

    #[test]
    fn campfire_items_land_on_the_campfire_renderer() {
        // Both chains end in the same FIXED item transform, so the chains before it must agree.
        for yaw16 in [0u8, 4, 8, 12] {
            for slot in 0..4u8 {
                let (p, q) = campfire_placement(yaw16, slot);
                let d = f64::from((u16::from(slot) + u16::from(yaw16 / 4)) % 4);
                let vanilla = chain(&[
                    tr([0.5, 0.449_218_75, 0.5]),
                    rot(Y, -90.0 * d),
                    rot(X, 90.0),
                    tr([-0.3125, -0.3125, 0.0]),
                    sc([0.375; 3]),
                ]);
                same(display(p, q, CAMPFIRE_ITEM_SCALE), vanilla);
            }
        }
        // slot 0 of a campfire facing south: d = south, the item lies flat, its corner pulled to
        // (0.5 - 0.3125, 0.449, 0.5 + 0.3125)... as vanilla: R_x(90) maps -y to +z.
        let (p, _) = campfire_placement(0, 0);
        assert!(close(p, [0.1875, 0.449_218_75, 0.1875]), "{p:?}");
    }

    #[test]
    fn the_lectern_book_lies_in_the_page_plane() {
        for yaw16 in [0u8, 4, 8, 12] {
            let (p, q) = lectern_placement(yaw16);
            let yrot = 22.5 * f64::from(yaw16) + 90.0;
            let book = chain(&[tr([0.5, 1.0625, 0.5]), rot(Y, -yrot), rot(Z, 67.5), tr([0.0, -0.125, 0.0])]);
            // the anchor is the book model's origin
            assert!(close(p, at(book, [0.0; 3])), "{p:?}");
            // the item's up (spine) and its normal, after the display's half turn
            let m = display([0.0; 3], q, 1.0);
            let up = at(m, Y);
            let normal = at(m, Z);
            let spine = at(chain(&[rot(Y, -yrot), rot(Z, 67.5)]), Y);
            let page_normal = at(chain(&[rot(Y, -yrot), rot(Z, 67.5)]), X);
            assert!(close(up, spine), "{up:?} {spine:?}");
            assert!(close(normal, page_normal) || close(normal, page_normal.map(|c| -c)), "{normal:?} {page_normal:?}");
        }
    }

    #[test]
    fn item_contents_per_kind_with_switches_and_fallbacks() {
        use crate::preview::content::{BannerLayer, ItemRef, Profile};
        let sw = ContentSwitches::default();
        let form = |kind: ContentKind, item: Option<&str>| ContentForm { kind, yaw16: 4, item: item.map(str::to_owned) };
        let head = form(ContentKind::Head { wall: false }, Some("player_head"));
        let profile = Content::Head { profile: Profile { name: Some("Alex".into()), id: None, properties: vec![] } };
        let d = content_displays(&head, &profile, Some(Light::new(3, 9)), &sw);
        assert_eq!(d.len(), 1);
        assert!(d[0].replaces_block && !d[0].is_text());
        assert_eq!(d[0].light, Some(Light::new(3, 9)));
        assert!(matches!(&d[0].payload, Payload::Item { context: CONTEXT_NONE, .. }));
        // no profile left to send, a foreign item, the switch off: nothing (the block stays)
        assert!(content_displays(&head, &Content::Head { profile: Profile::default() }, None, &sw).is_empty());
        assert!(content_displays(&form(ContentKind::Head { wall: false }, Some("x:head")), &profile, None, &sw).is_empty());
        assert!(content_displays(&head, &profile, None, &ContentSwitches { heads: false, ..sw }).is_empty());

        let banner = form(ContentKind::Banner { wall: true }, Some("red_banner"));
        let layers = vec![BannerLayer { asset: "minecraft:stripe_top".into(), translation_key: "k".into(), dye: 0 }];
        assert_eq!(content_displays(&banner, &Content::Banner { layers: layers.clone() }, None, &sw).len(), 1);
        assert!(content_displays(&banner, &Content::Banner { layers: vec![] }, None, &sw).is_empty());
        assert!(content_displays(&banner, &Content::Banner { layers }, None, &ContentSwitches { banners: false, ..sw }).is_empty());

        let pot = form(ContentKind::Pot, Some("decorated_pot"));
        let sherds = Content::Pot { sherds: [None, Some("minecraft:angler_pottery_sherd".into()), None, None] };
        assert_eq!(content_displays(&pot, &sherds, None, &sw).len(), 1);
        assert!(content_displays(&pot, &sherds, None, &ContentSwitches { pots: false, ..sw }).is_empty());

        let item = |id: &str| Some(ItemRef { id: id.into(), dyed_color: None, glint: false });
        let fire = Content::Campfire { items: [item("minecraft:beef"), None, item("x:unknown"), item("minecraft:cod")] };
        let d = content_displays(&form(ContentKind::Campfire, None), &fire, None, &sw);
        assert_eq!(d.iter().map(|c| c.part).collect::<Vec<_>>(), vec![0, 3], "unknown items are not drawn");
        assert!(d.iter().all(|c| !c.replaces_block && c.scale == [CAMPFIRE_ITEM_SCALE; 3]));
        assert!(matches!(&d[0].payload, Payload::Item { context: CONTEXT_FIXED, .. }));
        assert!(content_displays(&form(ContentKind::Campfire, None), &fire, None, &ContentSwitches { campfires: false, ..sw }).is_empty());

        let book = Content::Lectern { book: ItemRef { id: "minecraft:written_book".into(), dyed_color: None, glint: false } };
        assert_eq!(content_displays(&form(ContentKind::Lectern, None), &book, None, &sw).len(), 1);
        assert!(content_displays(&form(ContentKind::Lectern, None), &book, None, &ContentSwitches { lecterns: false, ..sw }).is_empty());
        // a content of another kind than the state's (stale record): nothing
        assert!(content_displays(&pot, &fire, None, &sw).is_empty());
    }

    #[test]
    fn text_range_is_measured_to_the_jar_box() {
        let (lo, hi) = ([0.0, 64.0, 0.0], [5.0, 69.0, 5.0]);
        assert!(within_text_range([2.0, 65.0, 2.0], lo, hi, 8.0), "inside");
        assert!(within_text_range([13.0, 65.0, 2.0], lo, hi, 8.0), "8 blocks east of the box");
        assert!(!within_text_range([13.01, 65.0, 2.0], lo, hi, 8.0));
        assert!(!within_text_range([11.0, 71.0, 11.0], lo, hi, 8.0), "6,2,6 away: 8.7 blocks");
        assert!(!within_text_range([2.0, 65.0, 2.0], lo, hi, 0.0), "0 = never");
        assert!(!within_text_range([2.0, 65.0, 2.0], lo, hi, f64::NAN));
    }

    #[test]
    fn unknown_items_are_named() {
        use crate::preview::content::ItemRef;
        let item = |id: &str| Some(ItemRef { id: id.to_owned(), dyed_color: None, glint: false });
        let campfire = ContentForm { kind: ContentKind::Campfire, yaw16: 0, item: None };
        let c = Content::Campfire { items: [item("minecraft:beef"), None, item("mod:gadget"), item("cod")] };
        assert_eq!(unknown_item_names(&campfire, &c), vec!["mod:gadget".to_owned()]);
        let pot = ContentForm { kind: ContentKind::Pot, yaw16: 0, item: Some("minecraft:decorated_pot".to_owned()) };
        let c = Content::Pot { sherds: [Some("minecraft:future_sherd".to_owned()), None, None, None] };
        assert_eq!(unknown_item_names(&pot, &c), vec!["minecraft:future_sherd".to_owned()]);
        let c = Content::Lectern { book: ItemRef { id: "minecraft:writable_book".to_owned(), dyed_color: None, glint: false } };
        assert!(unknown_item_names(&ContentForm { kind: ContentKind::Lectern, yaw16: 0, item: None }, &c).is_empty());
    }

    #[test]
    fn the_content_cap_takes_the_nearest_blocks_whole() {
        let disp = |part: u8, replaces_block: bool| ContentDisplay {
            part,
            point: [0.5; 3],
            rotation: [0.0, 0.0, 0.0, 1.0],
            scale: [1.0; 3],
            light: None,
            payload: Payload::Text(Arc::new(Vec::new())),
            replaces_block,
        };
        let sign = ContentKind::Sign { wall: false, hanging: false };
        let block = |key: i32, dist2: f64, kind: ContentKind, n: u8| BlockContents {
            key,
            dist2,
            kind,
            displays: (0..n).map(|p| disp(p, false)).collect(),
        };
        let kept = |blocks: &[BlockContents<i32>]| -> Vec<(i32, usize)> {
            blocks.iter().filter(|b| !b.displays.is_empty()).map(|b| (b.key, b.displays.len())).collect()
        };
        // 20 one-sided signs, cap 5: the five nearest, whatever the input order.
        let signs: Vec<_> = (0..20).rev().map(|i| block(i, f64::from(i * i), sign, 1)).collect();
        assert_eq!(kept(&cap_contents(signs, 5)), vec![(0, 1), (1, 1), (2, 1), (3, 1), (4, 1)]);
        // Equal distance: signs, then campfires, then lecterns.
        let tie = vec![
            block(1, 4.0, ContentKind::Lectern, 1),
            block(2, 4.0, ContentKind::Campfire, 2),
            block(3, 4.0, sign, 1),
        ];
        assert_eq!(kept(&cap_contents(tie.clone(), 3)), vec![(3, 1), (2, 2)]);
        assert_eq!(kept(&cap_contents(tie, 4)), vec![(3, 1), (2, 2), (1, 1)]);
        // A two-sided sign that does not fit loses both sides; a farther one-sided one fits.
        let mixed = vec![block(1, 1.0, sign, 2), block(2, 2.0, sign, 2), block(3, 3.0, sign, 1)];
        assert_eq!(kept(&cap_contents(mixed, 3)), vec![(1, 2), (3, 1)]);
        // Displays that replace their block cost nothing and survive a cap of 0.
        let mut head = block(9, 0.0, ContentKind::Head { wall: false }, 0);
        head.displays.push(disp(0, true));
        let out = cap_contents(vec![head, block(1, 1.0, sign, 1)], 0);
        assert_eq!(kept(&out), vec![(9, 1)]);
        assert_eq!(cap_rank(ContentKind::Pot), 3);
    }

    fn close(a: [f64; 3], b: [f64; 3]) -> bool {
        a.iter().zip(b.iter()).all(|(x, y)| (x - y).abs() < TOL)
    }

    /// The sign chain applied the long way: the vanilla matrix chain on the point a sign draws
    /// line `i` of width `w` at, against the text display's own chain on the same line.
    fn sign_line_world(wall: bool, hanging: bool, yaw16: u8, back: bool, i: f64, w: f64) -> [f64; 3] {
        let a = 22.5 * f64::from(yaw16);
        let (base, pre, offset, k, lh) = if hanging {
            ([0.5, 0.9375, 0.5], [0.0, -0.3125, 0.0], [0.0, -0.32, 0.073], HANGING_TEXT_SCALE, 9.0)
        } else {
            let pre = if wall { [0.0, -0.3125, -0.4375] } else { [0.0; 3] };
            ([0.5, 0.5, 0.5], pre, [0.0, 0.333_333_34, 0.046_666_667], SIGN_TEXT_SCALE, 10.0)
        };
        let text = [-w / 2.0, lh * i - 2.0 * lh, 0.0];
        let scaled = [k * text[0], -k * text[1], k * text[2]];
        let inner = apply_y(if back { 180.0 } else { 0.0 }, add(offset, scaled));
        add(base, apply_y(-a, add(pre, inner)))
    }

    fn display_line_world(p: ([f64; 3], [f32; 4], [f64; 3]), i: f64, w: f64) -> [f64; 3] {
        let (t, q, s) = p;
        // Text display: line i of 4 at (1 - w/2, 10 i - 39), pixel (x, y) -> (0.025 x, -0.025 y).
        let local = [DISPLAY_PIXEL * (1.0 - w / 2.0) * s[0], -DISPLAY_PIXEL * (10.0 * i - 39.0) * s[1], 0.0];
        // q is a pure y rotation: recover its angle.
        let deg = 2.0 * f64::from(q[1]).atan2(f64::from(q[3])).to_degrees();
        add(t, apply_y(deg, local))
    }

    #[test]
    fn the_plan_numbers() {
        let (t, q, s) = sign_placement(false, false, 0, false);
        assert!(close(t, [0.489_583_3, 0.635_416_7, 0.546_666_7]), "{t:?}");
        assert_eq!(q, [0.0, 0.0, 0.0, 1.0]);
        assert!(close(s, [0.416_666_7; 3]));
        let (t, _, _) = sign_placement(true, false, 0, false);
        assert!(close(t, [0.489_583_3, 0.322_916_7, 0.109_166_7]), "{t:?}");
        let (t, _, s) = sign_placement(false, true, 0, false);
        assert!(close(t, [0.485_937_5, 0.064_531_25, 0.573]), "{t:?}");
        assert!(close(s, [0.5625, 0.50625, 0.5625]));
    }

    #[test]
    fn every_line_lands_where_the_sign_draws_it() {
        for hanging in [false, true] {
            for wall in [false, true] {
                for yaw16 in 0..16u8 {
                    if wall && yaw16 % 4 != 0 {
                        continue;
                    }
                    for back in [false, true] {
                        let p = sign_placement(wall, hanging, yaw16, back);
                        for i in 0..4 {
                            for w in [0.0, 12.0, 90.0] {
                                let want = sign_line_world(wall, hanging, yaw16, back, f64::from(i), w);
                                let got = display_line_world(p, f64::from(i), w);
                                assert!(close(want, got), "wall {wall} hanging {hanging} yaw {yaw16} back {back} line {i} w {w}: {want:?} vs {got:?}");
                            }
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn back_text_faces_the_other_way() {
        let (_, q, _) = sign_placement(false, false, 4, true);
        // a = 90: front R_y(-90), back R_y(90).
        let want = rot_y(90.0);
        assert!(q.iter().zip(want.iter()).all(|(a, b)| (a - b).abs() < 1e-6), "{q:?}");
    }

    #[test]
    fn colours_follow_the_client_tables() {
        assert_eq!(sign_text_color(15, false), 0x000000);
        assert_eq!(sign_text_color(0, false), 0x666666);
        assert_eq!(sign_text_color(14, false), 0x660000);
        assert_eq!(sign_text_color(1, false), 0x66290C);
        assert_eq!(sign_text_color(14, true), 0xFF0000);
        assert_eq!(sign_text_color(3, true), 0x9AC0CD);
        assert_eq!(sign_text_light(true, Some(Light::new(2, 3))), Some(Light::new(15, 15)));
        assert_eq!(sign_text_light(false, Some(Light::new(2, 3))), Some(Light::new(2, 3)));
    }

    fn side(lines: [Tag; 4], dye: u8, glowing: bool) -> SignSide {
        SignSide { lines: lines.map(|l| l.to_network()), dye, glowing }
    }

    #[test]
    fn the_component_has_four_lines_and_the_side_colour() {
        let s = |v: &str| Tag::String(v.to_owned());
        let red = Tag::Compound(vec![("text".into(), s("Red")), ("color".into(), s("red"))]);
        let comp = sign_component(&side([s("Hi"), s(""), red.clone(), s("")], 14, false), 1024);
        let tag = parse_network_tag(&comp).unwrap();
        assert_eq!(tag.get("color").and_then(Tag::as_str), Some("#660000"));
        assert_eq!(plain_text(&tag), "Hi\n \nRed\n ");
        let extra = tag.get("extra").and_then(Tag::as_list).unwrap();
        assert_eq!(extra.len(), 7);
        assert_eq!(extra[4], red, "a line's own colour is kept");
        // A translated line is not blanked.
        let tr = Tag::Compound(vec![("translate".into(), s("block.minecraft.stone"))]);
        let comp = sign_component(&side([tr.clone(), s(""), s(""), s("")], 15, false), 1024);
        assert_eq!(parse_network_tag(&comp).unwrap().get("extra").and_then(Tag::as_list).unwrap()[0], tr);
    }

    #[test]
    fn a_large_component_falls_back_to_cut_plain_text() {
        let s = |v: &str| Tag::String(v.to_owned());
        let long = "x".repeat(300);
        let heavy = Tag::Compound(vec![
            ("text".into(), s(&long)),
            ("bold".into(), Tag::Byte(1)),
            ("hover_event".into(), Tag::Compound(vec![("action".into(), s("show_text")), ("value".into(), s(&long))])),
        ]);
        let comp = sign_component(&side([heavy, s("b"), s(""), s("")], 15, true), 512);
        assert!(comp.len() <= 512, "{}", comp.len());
        let tag = parse_network_tag(&comp).unwrap();
        assert_eq!(plain_text(&tag), format!("{}\nb\n \n ", "x".repeat(64)));
        assert_eq!(tag.get("color").and_then(Tag::as_str), Some("#000000"));
    }

    #[test]
    fn displays_per_side_and_switch() {
        let s = |v: &str| Tag::String(v.to_owned());
        let form = ContentForm { kind: ContentKind::Sign { wall: true, hanging: false }, yaw16: 8, item: None };
        let content = Content::Sign { front: Some(side([s("a"), s(""), s(""), s("")], 15, false)), back: None };
        let on = content_displays(&form, &content, Some(Light::new(3, 9)), &ContentSwitches::default());
        assert_eq!(on.len(), 1);
        assert_eq!((on[0].part, on[0].light), (0, Some(Light::new(3, 9))));
        assert!(on[0].is_text());
        let off = ContentSwitches { signs: false, ..ContentSwitches::default() };
        assert!(content_displays(&form, &content, None, &off).is_empty());
        // A record of another kind draws nothing.
        let pot = Content::Pot { sherds: Default::default() };
        assert!(content_displays(&form, &pot, None, &ContentSwitches::default()).is_empty());
    }
}
