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
use crate::preview::wire::Light;

/// What an extra display shows.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Payload {
    /// A text display with this text component (network NBT).
    Text(Arc<Vec<u8>>),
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
}

impl Default for ContentSwitches {
    fn default() -> Self {
        Self { signs: true, banners: true, heads: true, pots: true, campfires: true, lecterns: true, max_text_bytes: 1024 }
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
                })
            })
            .collect(),
        _ => Vec::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const TOL: f64 = 1e-5;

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
