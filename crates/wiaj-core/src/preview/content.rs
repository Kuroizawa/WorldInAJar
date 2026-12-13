//! Contents of block entities a preview can draw (plan 18 §3.6): sign text, banner patterns,
//! head profiles, pot sherds, campfire items and the lectern's book.
//!
//! The input is the block entity NBT the host returns for a position (`world.get-block-entity-nbt`,
//! an unnamed-root binary compound: tag id `0x0A`, then the compound's body). Parsing is pure and
//! bounded: at most [`MAX_INPUT`] bytes, [`MAX_DEPTH`] nested tags and [`MAX_NODES`] tags; every
//! failure is "no content", never a panic. Only the **content record** leaves this module: the
//! raw NBT of the world is not kept by the interior preview, and a record says nothing a look at
//! the block would not show (no container contents, no book pages).

use crate::preview::form::ContentKind;
use crate::snapshot_codec::{Reader, write_varint};

/// Largest NBT input parsed (bytes).
pub const MAX_INPUT: usize = 64 * 1024;
/// Deepest nesting of tags (the root compound is depth 1).
pub const MAX_DEPTH: usize = 16;
/// Most tags in one input.
pub const MAX_NODES: usize = 4096;
/// Most banner layers kept (vanilla shows 16; later ones are dropped).
pub const MAX_BANNER_LAYERS: usize = 16;

// ---------------------------------------------------------------------------------------------
// NBT
// ---------------------------------------------------------------------------------------------

/// One NBT tag (strings decoded from Java's modified UTF-8).
#[derive(Clone, Debug, PartialEq)]
pub enum Tag {
    /// `TAG_Byte`.
    Byte(i8),
    /// `TAG_Short`.
    Short(i16),
    /// `TAG_Int`.
    Int(i32),
    /// `TAG_Long`.
    Long(i64),
    /// `TAG_Float`.
    Float(f32),
    /// `TAG_Double`.
    Double(f64),
    /// `TAG_Byte_Array`.
    ByteArray(Vec<i8>),
    /// `TAG_String`.
    String(String),
    /// `TAG_List` with its element type id.
    List(u8, Vec<Tag>),
    /// `TAG_Compound` in file order.
    Compound(Vec<(String, Tag)>),
    /// `TAG_Int_Array`.
    IntArray(Vec<i32>),
    /// `TAG_Long_Array`.
    LongArray(Vec<i64>),
}

impl Tag {
    /// The tag type id.
    #[must_use]
    pub const fn id(&self) -> u8 {
        match self {
            Self::Byte(_) => 1,
            Self::Short(_) => 2,
            Self::Int(_) => 3,
            Self::Long(_) => 4,
            Self::Float(_) => 5,
            Self::Double(_) => 6,
            Self::ByteArray(_) => 7,
            Self::String(_) => 8,
            Self::List(..) => 9,
            Self::Compound(_) => 10,
            Self::IntArray(_) => 11,
            Self::LongArray(_) => 12,
        }
    }

    /// The child `key` of a compound.
    #[must_use]
    pub fn get(&self, key: &str) -> Option<&Self> {
        match self {
            Self::Compound(entries) => entries.iter().find(|(k, _)| k == key).map(|(_, v)| v),
            _ => None,
        }
    }

    /// The string value.
    #[must_use]
    pub fn as_str(&self) -> Option<&str> {
        match self {
            Self::String(s) => Some(s),
            _ => None,
        }
    }

    /// An integer value of any width (bytes and booleans included).
    #[must_use]
    pub fn as_int(&self) -> Option<i64> {
        match *self {
            Self::Byte(v) => Some(i64::from(v)),
            Self::Short(v) => Some(i64::from(v)),
            Self::Int(v) => Some(i64::from(v)),
            Self::Long(v) => Some(v),
            _ => None,
        }
    }

    /// The elements of a list.
    #[must_use]
    pub fn as_list(&self) -> Option<&[Self]> {
        match self {
            Self::List(_, items) => Some(items),
            _ => None,
        }
    }

    /// Writes the tag in network form: type id, then the payload (no name).
    pub fn write_network(&self, out: &mut Vec<u8>) {
        out.push(self.id());
        self.write_payload(out);
    }

    /// The tag in network form ([`Tag::write_network`]).
    #[must_use]
    pub fn to_network(&self) -> Vec<u8> {
        let mut out = Vec::new();
        self.write_network(&mut out);
        out
    }

    fn write_payload(&self, out: &mut Vec<u8>) {
        let len = |n: usize| i32::try_from(n).unwrap_or(i32::MAX).to_be_bytes();
        match self {
            Self::Byte(v) => out.extend_from_slice(&v.to_be_bytes()),
            Self::Short(v) => out.extend_from_slice(&v.to_be_bytes()),
            Self::Int(v) => out.extend_from_slice(&v.to_be_bytes()),
            Self::Long(v) => out.extend_from_slice(&v.to_be_bytes()),
            Self::Float(v) => out.extend_from_slice(&v.to_be_bytes()),
            Self::Double(v) => out.extend_from_slice(&v.to_be_bytes()),
            Self::ByteArray(v) => {
                out.extend_from_slice(&len(v.len()));
                out.extend(v.iter().flat_map(|b| b.to_be_bytes()));
            }
            Self::String(s) => write_string(out, s),
            Self::List(ty, items) => {
                out.push(if items.is_empty() { 0 } else { *ty });
                out.extend_from_slice(&len(items.len()));
                for item in items {
                    item.write_payload(out);
                }
            }
            Self::Compound(entries) => {
                for (k, v) in entries {
                    out.push(v.id());
                    write_string(out, k);
                    v.write_payload(out);
                }
                out.push(0);
            }
            Self::IntArray(v) => {
                out.extend_from_slice(&len(v.len()));
                out.extend(v.iter().flat_map(|b| b.to_be_bytes()));
            }
            Self::LongArray(v) => {
                out.extend_from_slice(&len(v.len()));
                out.extend(v.iter().flat_map(|b| b.to_be_bytes()));
            }
        }
    }
}

/// Writes an NBT string: u16 length, then Java's modified UTF-8 (cut to 65535 bytes on a
/// character boundary).
fn write_string(out: &mut Vec<u8>, s: &str) {
    let mut bytes = Vec::with_capacity(s.len());
    for ch in s.chars() {
        let mut units = [0u16; 2];
        let mut buf = Vec::with_capacity(6);
        for &u in ch.encode_utf16(&mut units).iter() {
            match u {
                0x0001..=0x007F => buf.push(u as u8),
                0x0000 | 0x0080..=0x07FF => {
                    buf.push(0xC0 | ((u >> 6) & 0x1F) as u8);
                    buf.push(0x80 | (u & 0x3F) as u8);
                }
                _ => {
                    buf.push(0xE0 | ((u >> 12) & 0x0F) as u8);
                    buf.push(0x80 | ((u >> 6) & 0x3F) as u8);
                    buf.push(0x80 | (u & 0x3F) as u8);
                }
            }
        }
        if bytes.len().saturating_add(buf.len()) > usize::from(u16::MAX) {
            break;
        }
        bytes.extend_from_slice(&buf);
    }
    out.extend_from_slice(&u16::try_from(bytes.len()).unwrap_or(u16::MAX).to_be_bytes());
    out.extend_from_slice(&bytes);
}

/// Decodes Java's modified UTF-8 (`None` for a malformed sequence).
fn decode_mutf8(bytes: &[u8]) -> Option<String> {
    if let Ok(s) = std::str::from_utf8(bytes)
        && !s.contains('\0')
    {
        return Some(s.to_owned());
    }
    let mut units: Vec<u16> = Vec::with_capacity(bytes.len());
    let mut it = bytes.iter().copied();
    while let Some(b) = it.next() {
        let unit = if b & 0x80 == 0 {
            u16::from(b)
        } else if b & 0xE0 == 0xC0 {
            let b2 = it.next()?;
            if b2 & 0xC0 != 0x80 {
                return None;
            }
            (u16::from(b & 0x1F) << 6) | u16::from(b2 & 0x3F)
        } else if b & 0xF0 == 0xE0 {
            let (b2, b3) = (it.next()?, it.next()?);
            if b2 & 0xC0 != 0x80 || b3 & 0xC0 != 0x80 {
                return None;
            }
            (u16::from(b & 0x0F) << 12) | (u16::from(b2 & 0x3F) << 6) | u16::from(b3 & 0x3F)
        } else {
            return None;
        };
        units.push(unit);
    }
    String::from_utf16(&units).ok()
}

/// The bounded NBT reader.
struct NbtReader<'a> {
    r: Reader<'a>,
    nodes: usize,
}

impl NbtReader<'_> {
    fn node(&mut self) -> Option<()> {
        self.nodes = self.nodes.checked_add(1)?;
        (self.nodes <= MAX_NODES).then_some(())
    }

    fn u8(&mut self) -> Option<u8> {
        self.r.read_bytes(1).ok()?.first().copied()
    }

    fn array<const N: usize>(&mut self) -> Option<[u8; N]> {
        self.r.read_bytes(N).ok()?.try_into().ok()
    }

    fn len(&mut self, elem: usize) -> Option<usize> {
        let n = usize::try_from(i32::from_be_bytes(self.array::<4>()?)).ok()?;
        // Every element takes at least `elem` bytes: a length beyond the input is malformed.
        (n.checked_mul(elem.max(1))? <= self.r.remaining()).then_some(n)
    }

    fn string(&mut self) -> Option<String> {
        let n = usize::from(u16::from_be_bytes(self.array::<2>()?));
        decode_mutf8(self.r.read_bytes(n).ok()?)
    }

    fn payload(&mut self, ty: u8, depth: usize) -> Option<Tag> {
        if depth > MAX_DEPTH {
            return None;
        }
        self.node()?;
        Some(match ty {
            1 => Tag::Byte(i8::from_be_bytes(self.array::<1>()?)),
            2 => Tag::Short(i16::from_be_bytes(self.array::<2>()?)),
            3 => Tag::Int(i32::from_be_bytes(self.array::<4>()?)),
            4 => Tag::Long(i64::from_be_bytes(self.array::<8>()?)),
            5 => Tag::Float(f32::from_be_bytes(self.array::<4>()?)),
            6 => Tag::Double(f64::from_be_bytes(self.array::<8>()?)),
            7 => {
                let n = self.len(1)?;
                Tag::ByteArray(self.r.read_bytes(n).ok()?.iter().map(|&b| i8::from_be_bytes([b])).collect())
            }
            8 => Tag::String(self.string()?),
            9 => {
                let elem = self.u8()?;
                let n = self.len(1)?;
                if n > 0 && !(1..=12).contains(&elem) {
                    return None;
                }
                let mut items = Vec::with_capacity(n.min(MAX_NODES));
                for _ in 0..n {
                    items.push(self.payload(elem, depth.checked_add(1)?)?);
                }
                Tag::List(elem, items)
            }
            10 => {
                let mut entries = Vec::new();
                loop {
                    let child = self.u8()?;
                    if child == 0 {
                        break;
                    }
                    let key = self.string()?;
                    let value = self.payload(child, depth.checked_add(1)?)?;
                    entries.push((key, value));
                }
                Tag::Compound(entries)
            }
            11 => {
                let n = self.len(4)?;
                let mut v = Vec::with_capacity(n);
                for _ in 0..n {
                    v.push(i32::from_be_bytes(self.array::<4>()?));
                }
                Tag::IntArray(v)
            }
            12 => {
                let n = self.len(8)?;
                let mut v = Vec::with_capacity(n);
                for _ in 0..n {
                    v.push(i64::from_be_bytes(self.array::<8>()?));
                }
                Tag::LongArray(v)
            }
            _ => return None,
        })
    }
}

/// Parses unnamed-root NBT (`0x0A`, then the root compound's body), as the host's
/// `get-block-entity-nbt` returns it. `None` for anything malformed or over the limits.
#[must_use]
pub fn parse_nbt(bytes: &[u8]) -> Option<Tag> {
    if bytes.len() > MAX_INPUT {
        return None;
    }
    let mut r = NbtReader { r: Reader::new(bytes), nodes: 0 };
    if r.u8()? != 10 {
        return None;
    }
    let root = r.payload(10, 1)?;
    (r.r.remaining() == 0).then_some(root)
}

/// Parses one tag in network form (type id, then the payload), as a sign line is stored in a
/// [`SignSide`].
#[must_use]
pub fn parse_network_tag(bytes: &[u8]) -> Option<Tag> {
    if bytes.len() > MAX_INPUT {
        return None;
    }
    let mut r = NbtReader { r: Reader::new(bytes), nodes: 0 };
    let ty = r.u8()?;
    let tag = r.payload(ty, 1)?;
    (r.r.remaining() == 0).then_some(tag)
}

/// The plain text of a text component tag: a string, or a compound's `text` followed by the
/// plain text of its `extra` (translations and other non-literal parts are left out).
#[must_use]
pub fn plain_text(tag: &Tag) -> String {
    match tag {
        Tag::String(s) => s.clone(),
        Tag::Compound(_) => {
            let mut out = tag.get("text").and_then(Tag::as_str).unwrap_or_default().to_owned();
            for part in tag.get("extra").and_then(Tag::as_list).unwrap_or_default() {
                out.push_str(&plain_text(part));
            }
            out
        }
        _ => String::new(),
    }
}

/// Writes `root` (a compound) as unnamed-root NBT, the input form of [`parse_nbt`] and of the
/// host's `set-block-entity-nbt`.
#[must_use]
pub fn write_unnamed(root: &Tag) -> Vec<u8> {
    root.to_network()
}

// ---------------------------------------------------------------------------------------------
// Records
// ---------------------------------------------------------------------------------------------

/// Dye colours in vanilla order (`DyeColor` ids 0..=15).
pub const DYES: [&str; 16] = [
    "white", "orange", "magenta", "light_blue", "yellow", "lime", "pink", "gray", "light_gray", "cyan", "purple",
    "blue", "brown", "green", "red", "black",
];

/// The dye id of a dye name (with or without `minecraft:`).
#[must_use]
pub fn dye_id(name: &str) -> Option<u8> {
    let name = name.strip_prefix("minecraft:").unwrap_or(name);
    DYES.iter().position(|d| *d == name).and_then(|i| u8::try_from(i).ok())
}

/// One side of a sign.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct SignSide {
    /// The four lines as network NBT tags (a string tag or a text component compound).
    pub lines: [Vec<u8>; 4],
    /// Dye id of the text colour.
    pub dye: u8,
    /// Glow ink applied.
    pub glowing: bool,
}

/// One banner layer.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct BannerLayer {
    /// Pattern asset id (`minecraft:stripe_top`).
    pub asset: String,
    /// Translation key (`block.minecraft.banner.stripe_top`).
    pub translation_key: String,
    /// Dye id.
    pub dye: u8,
}

/// A profile property (`textures`).
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct ProfileProperty {
    /// Name.
    pub name: String,
    /// Value.
    pub value: String,
    /// Signature.
    pub signature: Option<String>,
}

/// A head's profile (`ResolvableProfile`).
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub struct Profile {
    /// Player name.
    pub name: Option<String>,
    /// UUID as four big-endian ints, as NBT stores it.
    pub id: Option<[i32; 4]>,
    /// Properties.
    pub properties: Vec<ProfileProperty>,
}

/// An item shown in a content (campfire, lectern).
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct ItemRef {
    /// Item id with namespace (`minecraft:beef`).
    pub id: String,
    /// `dyed_color` component.
    pub dyed_color: Option<i32>,
    /// Enchanted (or a glint override set to true).
    pub glint: bool,
}

/// What a block entity holds that a preview draws.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Content {
    /// Sign or hanging sign (whether hanging comes from the block state, [`ContentKind`]).
    Sign {
        /// Front side, `None` when all its lines are empty.
        front: Option<SignSide>,
        /// Back side, `None` when all its lines are empty.
        back: Option<SignSide>,
    },
    /// Banner patterns (at most [`MAX_BANNER_LAYERS`]).
    Banner {
        /// Layers, bottom first.
        layers: Vec<BannerLayer>,
    },
    /// Player head with a profile.
    Head {
        /// Profile.
        profile: Profile,
    },
    /// Decorated pot sherds: back, left, right, front item ids.
    Pot {
        /// Sherd item ids.
        sherds: [Option<String>; 4],
    },
    /// Campfire items per slot.
    Campfire {
        /// Items.
        items: [Option<ItemRef>; 4],
    },
    /// The lectern's book.
    Lectern {
        /// Book item.
        book: ItemRef,
    },
}

/// Which content kind a block entity id names (`minecraft:sign`, ...).
fn kind_of_entity(id: &str) -> Option<Kind> {
    Some(match id.strip_prefix("minecraft:").unwrap_or(id) {
        "sign" | "hanging_sign" => Kind::Sign,
        "banner" => Kind::Banner,
        "skull" => Kind::Head,
        "decorated_pot" => Kind::Pot,
        "campfire" => Kind::Campfire,
        "lectern" => Kind::Lectern,
        _ => return None,
    })
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
enum Kind {
    Sign,
    Banner,
    Head,
    Pot,
    Campfire,
    Lectern,
}

const fn kind_of_form(kind: ContentKind) -> Kind {
    match kind {
        ContentKind::Sign { .. } => Kind::Sign,
        ContentKind::Banner { .. } => Kind::Banner,
        ContentKind::Head { .. } => Kind::Head,
        ContentKind::Pot => Kind::Pot,
        ContentKind::Campfire => Kind::Campfire,
        ContentKind::Lectern => Kind::Lectern,
    }
}

/// The content of the block entity NBT `nbt` of a block of kind `kind`; `None` when there is
/// nothing to draw (empty sign, banner without patterns, head without profile, ...), when the
/// NBT is of another block entity, or when it is malformed or over the limits.
#[must_use]
pub fn parse(kind: ContentKind, nbt: &[u8]) -> Option<Content> {
    let root = parse_nbt(nbt)?;
    let found = root.get("id").and_then(Tag::as_str).and_then(kind_of_entity);
    // The host always writes the id; an NBT without one is taken as the block's own.
    if found.is_some_and(|k| k != kind_of_form(kind)) {
        return None;
    }
    content_of(kind_of_form(kind), &root)
}

/// The content of `nbt` judged by its own `id` (the scanner compares contents of any block
/// entity without looking up the block state).
#[must_use]
pub fn parse_any(nbt: &[u8]) -> Option<Content> {
    let root = parse_nbt(nbt)?;
    let kind = root.get("id").and_then(Tag::as_str).and_then(kind_of_entity)?;
    content_of(kind, &root)
}

/// Whether the content of two block entity NBT blobs differs (an NBT change that is not a
/// content change, a cooking timer or a chest's items, is not a change for the previews).
#[must_use]
pub fn content_changed(old: Option<&[u8]>, new: Option<&[u8]>) -> bool {
    old.and_then(parse_any) != new.and_then(parse_any)
}

fn content_of(kind: Kind, root: &Tag) -> Option<Content> {
    match kind {
        Kind::Sign => {
            let front = root.get("front_text").and_then(sign_side);
            let back = root.get("back_text").and_then(sign_side);
            (front.is_some() || back.is_some()).then_some(Content::Sign { front, back })
        }
        Kind::Banner => {
            let layers: Vec<BannerLayer> = root
                .get("patterns")
                .and_then(Tag::as_list)?
                .iter()
                .filter_map(banner_layer)
                .take(MAX_BANNER_LAYERS)
                .collect();
            (!layers.is_empty()).then_some(Content::Banner { layers })
        }
        Kind::Head => root.get("profile").and_then(profile).map(|profile| Content::Head { profile }),
        Kind::Pot => {
            let sherds = pot_sherds(root.get("sherds")?);
            sherds.iter().any(Option::is_some).then_some(Content::Pot { sherds })
        }
        Kind::Campfire => {
            let mut items: [Option<ItemRef>; 4] = Default::default();
            for entry in root.get("Items").and_then(Tag::as_list)? {
                let slot = entry.get("Slot").and_then(Tag::as_int).and_then(|s| usize::try_from(s).ok());
                if let Some(cell) = slot.and_then(|s| items.get_mut(s)) {
                    *cell = item_ref(entry);
                }
            }
            items.iter().any(Option::is_some).then_some(Content::Campfire { items })
        }
        Kind::Lectern => root.get("Book").and_then(item_ref).map(|book| Content::Lectern { book }),
    }
}

/// Whether a sign line shows nothing: an empty string, or a compound with an empty `text` and
/// nothing else.
fn line_is_empty(tag: &Tag) -> bool {
    match tag {
        Tag::String(s) => s.is_empty(),
        Tag::Compound(entries) => entries.iter().all(|(k, v)| match k.as_str() {
            "text" => v.as_str().is_some_and(str::is_empty),
            "extra" => v.as_list().is_some_and(<[Tag]>::is_empty),
            _ => false,
        }),
        _ => true,
    }
}

fn sign_side(side: &Tag) -> Option<SignSide> {
    // Rule 3 of §3.7: the filtered text, when stored, is shown to everybody.
    let messages = side
        .get("filtered_messages")
        .and_then(Tag::as_list)
        .filter(|l| l.len() == 4)
        .or_else(|| side.get("messages").and_then(Tag::as_list))?;
    if messages.iter().all(line_is_empty) {
        return None;
    }
    let mut lines: [Vec<u8>; 4] = Default::default();
    for (slot, tag) in lines.iter_mut().zip(messages.iter()) {
        *slot = match tag {
            Tag::String(_) | Tag::Compound(_) => tag.to_network(),
            // A line that is neither text nor a component shows nothing.
            _ => Tag::String(String::new()).to_network(),
        };
    }
    for slot in &mut lines {
        if slot.is_empty() {
            *slot = Tag::String(String::new()).to_network();
        }
    }
    let dye = side.get("color").and_then(Tag::as_str).and_then(dye_id).unwrap_or(15);
    let glowing = side.get("has_glowing_text").and_then(Tag::as_int).is_some_and(|v| v != 0);
    Some(SignSide { lines, dye, glowing })
}

fn banner_layer(tag: &Tag) -> Option<BannerLayer> {
    let dye = dye_id(tag.get("color")?.as_str()?)?;
    let (asset, translation_key) = match tag.get("pattern")? {
        Tag::String(id) => {
            let asset = if id.contains(':') { id.clone() } else { format!("minecraft:{id}") };
            let path = asset.split_once(':').map_or(asset.as_str(), |(_, p)| p);
            let key = format!("block.minecraft.banner.{path}");
            (asset, key)
        }
        // An inline (data pack) pattern.
        inline @ Tag::Compound(_) => (
            inline.get("asset_id")?.as_str()?.to_owned(),
            inline.get("translation_key")?.as_str()?.to_owned(),
        ),
        _ => return None,
    };
    Some(BannerLayer { asset, translation_key, dye })
}

fn profile(tag: &Tag) -> Option<Profile> {
    match tag {
        Tag::String(name) if !name.is_empty() => Some(Profile { name: Some(name.clone()), ..Profile::default() }),
        Tag::Compound(_) => {
            let name = tag.get("name").and_then(Tag::as_str).filter(|s| !s.is_empty()).map(str::to_owned);
            let id = match tag.get("id") {
                Some(Tag::IntArray(v)) => <[i32; 4]>::try_from(v.as_slice()).ok(),
                _ => None,
            };
            let properties: Vec<ProfileProperty> = tag
                .get("properties")
                .and_then(Tag::as_list)
                .unwrap_or_default()
                .iter()
                .filter_map(|p| {
                    Some(ProfileProperty {
                        name: p.get("name")?.as_str()?.to_owned(),
                        value: p.get("value")?.as_str()?.to_owned(),
                        signature: p.get("signature").and_then(Tag::as_str).map(str::to_owned),
                    })
                })
                .collect();
            (name.is_some() || id.is_some() || !properties.is_empty()).then_some(Profile { name, id, properties })
        }
        _ => None,
    }
}

fn template_id(tag: &Tag) -> Option<String> {
    let id = match tag {
        Tag::String(s) => s.as_str(),
        Tag::Compound(_) => tag.get("id")?.as_str()?,
        _ => return None,
    };
    let id = if id.contains(':') { id.to_owned() } else { format!("minecraft:{id}") };
    (id != "minecraft:air" && id != "minecraft:brick").then_some(id)
}

fn pot_sherds(tag: &Tag) -> [Option<String>; 4] {
    match tag {
        Tag::Compound(_) => ["back", "left", "right", "front"].map(|k| tag.get(k).and_then(template_id)),
        Tag::List(_, items) => {
            let mut out: [Option<String>; 4] = Default::default();
            for (slot, item) in out.iter_mut().zip(items.iter()) {
                *slot = template_id(item);
            }
            out
        }
        _ => Default::default(),
    }
}

fn item_ref(tag: &Tag) -> Option<ItemRef> {
    let id = template_id(tag)?;
    let components = tag.get("components");
    let comp = |name: &str| components.and_then(|c| c.get(name));
    let dyed_color = match comp("minecraft:dyed_color") {
        Some(Tag::Int(v)) => Some(*v),
        Some(c @ Tag::Compound(_)) => c.get("rgb").and_then(Tag::as_int).and_then(|v| i32::try_from(v).ok()),
        _ => None,
    };
    let enchanted = |name: &str| match comp(name) {
        Some(Tag::Compound(entries)) => {
            // `{levels: {..}}` (older) or `{id: level, ..}`.
            let levels = entries.iter().find(|(k, _)| k == "levels").map(|(_, v)| v);
            match levels {
                Some(Tag::Compound(l)) => !l.is_empty(),
                _ => !entries.is_empty(),
            }
        }
        _ => false,
    };
    let glint = match comp("minecraft:enchantment_glint_override").and_then(Tag::as_int) {
        Some(v) => v != 0,
        None => enchanted("minecraft:enchantments") || enchanted("minecraft:stored_enchantments"),
    };
    Some(ItemRef { id, dyed_color, glint })
}

// ---------------------------------------------------------------------------------------------
// Record codec (the outside cache stores records, never raw NBT)
// ---------------------------------------------------------------------------------------------

fn put_bytes(out: &mut Vec<u8>, b: &[u8]) {
    write_varint(out, u32::try_from(b.len()).unwrap_or(u32::MAX));
    out.extend_from_slice(b);
}

fn put_str(out: &mut Vec<u8>, s: &str) {
    put_bytes(out, s.as_bytes());
}

fn put_opt_str(out: &mut Vec<u8>, s: Option<&str>) {
    match s {
        None => out.push(0),
        Some(s) => {
            out.push(1);
            put_str(out, s);
        }
    }
}

fn put_item(out: &mut Vec<u8>, item: Option<&ItemRef>) {
    match item {
        None => out.push(0),
        Some(i) => {
            out.push(1 | if i.glint { 2 } else { 0 } | if i.dyed_color.is_some() { 4 } else { 0 });
            put_str(out, &i.id);
            if let Some(c) = i.dyed_color {
                out.extend_from_slice(&c.to_be_bytes());
            }
        }
    }
}

/// Encodes a record (the inverse of [`decode_record`]).
#[must_use]
pub fn encode_record(c: &Content) -> Vec<u8> {
    let mut out = Vec::new();
    match c {
        Content::Sign { front, back } => {
            out.push(1);
            for side in [front, back] {
                match side {
                    None => out.push(0),
                    Some(s) => {
                        out.push(1 | if s.glowing { 2 } else { 0 });
                        out.push(s.dye);
                        for line in &s.lines {
                            put_bytes(&mut out, line);
                        }
                    }
                }
            }
        }
        Content::Banner { layers } => {
            out.push(2);
            write_varint(&mut out, u32::try_from(layers.len()).unwrap_or(0));
            for l in layers {
                put_str(&mut out, &l.asset);
                put_str(&mut out, &l.translation_key);
                out.push(l.dye);
            }
        }
        Content::Head { profile } => {
            out.push(3);
            put_opt_str(&mut out, profile.name.as_deref());
            match profile.id {
                None => out.push(0),
                Some(id) => {
                    out.push(1);
                    for v in id {
                        out.extend_from_slice(&v.to_be_bytes());
                    }
                }
            }
            write_varint(&mut out, u32::try_from(profile.properties.len()).unwrap_or(0));
            for p in &profile.properties {
                put_str(&mut out, &p.name);
                put_str(&mut out, &p.value);
                put_opt_str(&mut out, p.signature.as_deref());
            }
        }
        Content::Pot { sherds } => {
            out.push(4);
            for s in sherds {
                put_opt_str(&mut out, s.as_deref());
            }
        }
        Content::Campfire { items } => {
            out.push(5);
            for i in items {
                put_item(&mut out, i.as_ref());
            }
        }
        Content::Lectern { book } => {
            out.push(6);
            put_item(&mut out, Some(book));
        }
    }
    out
}

/// Longest string or byte field of a record.
const MAX_RECORD_FIELD: usize = 32 * 1024;

fn get_bytes(r: &mut Reader<'_>) -> Option<Vec<u8>> {
    let n = r.read_varint().ok()? as usize;
    if n > MAX_RECORD_FIELD {
        return None;
    }
    Some(r.read_bytes(n).ok()?.to_vec())
}

fn get_str(r: &mut Reader<'_>) -> Option<String> {
    String::from_utf8(get_bytes(r)?).ok()
}

fn get_u8(r: &mut Reader<'_>) -> Option<u8> {
    r.read_bytes(1).ok()?.first().copied()
}

fn get_i32(r: &mut Reader<'_>) -> Option<i32> {
    Some(i32::from_be_bytes(r.read_bytes(4).ok()?.try_into().ok()?))
}

fn get_opt_str(r: &mut Reader<'_>) -> Option<Option<String>> {
    match get_u8(r)? {
        0 => Some(None),
        1 => Some(Some(get_str(r)?)),
        _ => None,
    }
}

fn get_item(r: &mut Reader<'_>) -> Option<Option<ItemRef>> {
    let flags = get_u8(r)?;
    if flags == 0 {
        return Some(None);
    }
    let id = get_str(r)?;
    let dyed_color = if flags & 4 != 0 { Some(get_i32(r)?) } else { None };
    Some(Some(ItemRef { id, dyed_color, glint: flags & 2 != 0 }))
}

/// Decodes a record written by [`encode_record`]; `None` for anything malformed.
#[must_use]
pub fn decode_record(bytes: &[u8]) -> Option<Content> {
    let mut r = Reader::new(bytes);
    let c = match get_u8(&mut r)? {
        1 => {
            let mut sides: [Option<SignSide>; 2] = [None, None];
            for side in &mut sides {
                let flags = get_u8(&mut r)?;
                if flags == 0 {
                    continue;
                }
                let dye = get_u8(&mut r)?;
                let mut lines: [Vec<u8>; 4] = Default::default();
                for line in &mut lines {
                    *line = get_bytes(&mut r)?;
                }
                *side = Some(SignSide { lines, dye: dye.min(15), glowing: flags & 2 != 0 });
            }
            let [front, back] = sides;
            Content::Sign { front, back }
        }
        2 => {
            let n = r.read_varint().ok()? as usize;
            if n > MAX_BANNER_LAYERS {
                return None;
            }
            let mut layers = Vec::with_capacity(n);
            for _ in 0..n {
                layers.push(BannerLayer { asset: get_str(&mut r)?, translation_key: get_str(&mut r)?, dye: get_u8(&mut r)?.min(15) });
            }
            Content::Banner { layers }
        }
        3 => {
            let name = get_opt_str(&mut r)?;
            let id = match get_u8(&mut r)? {
                0 => None,
                1 => Some([get_i32(&mut r)?, get_i32(&mut r)?, get_i32(&mut r)?, get_i32(&mut r)?]),
                _ => return None,
            };
            let n = r.read_varint().ok()? as usize;
            if n > 16 {
                return None;
            }
            let mut properties = Vec::with_capacity(n);
            for _ in 0..n {
                properties.push(ProfileProperty { name: get_str(&mut r)?, value: get_str(&mut r)?, signature: get_opt_str(&mut r)? });
            }
            Content::Head { profile: Profile { name, id, properties } }
        }
        4 => Content::Pot { sherds: [get_opt_str(&mut r)?, get_opt_str(&mut r)?, get_opt_str(&mut r)?, get_opt_str(&mut r)?] },
        5 => Content::Campfire { items: [get_item(&mut r)?, get_item(&mut r)?, get_item(&mut r)?, get_item(&mut r)?] },
        6 => Content::Lectern { book: get_item(&mut r)?? },
        _ => return None,
    };
    (r.remaining() == 0).then_some(c)
}

/// Whether record `c` fits content kind `kind` (a cached record of another block is ignored).
#[must_use]
pub fn fits(c: &Content, kind: ContentKind) -> bool {
    matches!(
        (c, kind),
        (Content::Sign { .. }, ContentKind::Sign { .. })
            | (Content::Banner { .. }, ContentKind::Banner { .. })
            | (Content::Head { .. }, ContentKind::Head { .. })
            | (Content::Pot { .. }, ContentKind::Pot)
            | (Content::Campfire { .. }, ContentKind::Campfire)
            | (Content::Lectern { .. }, ContentKind::Lectern)
    )
}

// ---------------------------------------------------------------------------------------------
// The read cycle of the interior preview
// ---------------------------------------------------------------------------------------------

/// Most block entity reads of the interior preview per tick (plan 18 §3.6.1).
pub const MAX_CONTENT_READS_PER_TICK: usize = 16;

/// A drawn block of the outside whose block entity can hold a content.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct ContentTarget {
    /// Entry index of the block in the scene's read order (offset index).
    pub index: u32,
    /// Offset from the jar origin.
    pub d: [i32; 3],
    /// Content kind of its state.
    pub kind: ContentKind,
}

/// The content blocks among `blocks` (`(offset, state)` of the drawn blocks, nearest first),
/// with their entry index from `index_of`; blocks without a content kind or an index are left
/// out. Order is kept: the reads go nearest first.
pub fn targets<'a>(
    blocks: impl IntoIterator<Item = ([i32; 3], u16)> + 'a,
    index_of: impl Fn([i32; 3]) -> Option<usize> + 'a,
    kind_of: impl Fn(u16) -> Option<ContentKind> + 'a,
) -> Vec<ContentTarget> {
    blocks
        .into_iter()
        .filter_map(|(d, state)| {
            let kind = kind_of(state)?;
            let index = u32::try_from(index_of(d)?).ok()?;
            Some(ContentTarget { index, d, kind })
        })
        .collect()
}

/// The contents of one interior scene: which drawn blocks can hold one, what was read for them
/// and where the read cycle stands. A cycle reads every target once, nearest first, at most
/// [`MAX_CONTENT_READS_PER_TICK`] per tick across scenes; a new cycle starts with every new
/// sampling result (every `preview.block-refresh-ticks` at the latest).
#[derive(Clone, Debug, Default)]
pub struct ContentReads {
    targets: Vec<ContentTarget>,
    records: std::collections::HashMap<u32, std::sync::Arc<Content>>,
    next: usize,
    changed: bool,
    cycles: u64,
    /// A read of the current cycle was skipped (its chunk was not loaded).
    skipped: bool,
}

impl ContentReads {
    /// New targets (a new sampling result): records of blocks still targeted with a fitting kind
    /// stay, the others go; a new cycle starts.
    pub fn set_targets(&mut self, targets: Vec<ContentTarget>) {
        let before = self.records.len();
        self.records.retain(|i, rec| targets.iter().any(|t| t.index == *i && fits(rec, t.kind)));
        self.changed |= self.records.len() != before;
        self.targets = targets;
        self.next = 0;
        self.skipped = false;
    }

    /// Starts another cycle over the same targets.
    pub fn restart(&mut self) {
        self.next = 0;
        self.skipped = false;
    }

    /// A target of the current cycle could not be read (R3: its chunk is not loaded); its record
    /// stays as it was.
    pub fn skip(&mut self) {
        self.skipped = true;
    }

    /// Whether the cycle is over and read every target: only such a cycle replaces the records
    /// of the outside cache (a cycle over unloaded chunks would hand it only what it had).
    #[must_use]
    pub fn complete(&self) -> bool {
        !self.pending() && !self.skipped
    }

    /// The targets.
    #[must_use]
    pub fn targets(&self) -> &[ContentTarget] {
        &self.targets
    }

    /// Whether reads of the current cycle are left.
    #[must_use]
    pub fn pending(&self) -> bool {
        self.next < self.targets.len()
    }

    /// The next `n` targets to read (the cursor moves past them).
    pub fn next_batch(&mut self, n: usize) -> Vec<ContentTarget> {
        let end = self.next.saturating_add(n).min(self.targets.len());
        let batch = self.targets.get(self.next..end).map(<[ContentTarget]>::to_vec).unwrap_or_default();
        self.next = end;
        if !self.pending() && !batch.is_empty() {
            self.cycles = self.cycles.saturating_add(1);
        }
        batch
    }

    /// Stores what was read for `index` (`None`: nothing to draw there). Returns whether it
    /// changed.
    pub fn store(&mut self, index: u32, content: Option<Content>) -> bool {
        let changed = match content {
            Some(c) => {
                if self.records.get(&index).is_some_and(|old| **old == c) {
                    false
                } else {
                    self.records.insert(index, std::sync::Arc::new(c));
                    true
                }
            }
            None => self.records.remove(&index).is_some(),
        };
        self.changed |= changed;
        changed
    }

    /// The record of `index`.
    #[must_use]
    pub fn get(&self, index: u32) -> Option<&std::sync::Arc<Content>> {
        self.records.get(&index)
    }

    /// Number of records held.
    #[must_use]
    pub fn len(&self) -> usize {
        self.records.len()
    }

    /// Whether no record is held.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.records.is_empty()
    }

    /// Completed cycles.
    #[must_use]
    pub const fn cycles(&self) -> u64 {
        self.cycles
    }

    /// Returns and clears the "records changed" mark.
    pub fn take_changed(&mut self) -> bool {
        std::mem::take(&mut self.changed)
    }

    /// The records for the outside cache, by index.
    #[must_use]
    pub fn to_cache(&self) -> Vec<(u32, Vec<u8>)> {
        let mut out: Vec<(u32, Vec<u8>)> = self.records.iter().map(|(i, r)| (*i, encode_record(r))).collect();
        out.sort_by_key(|(i, _)| *i);
        out
    }

    /// Takes the records of the outside cache for the current targets (a scene drawn from the
    /// cache while the outside is not loaded). Records that do not decode or do not fit their
    /// target's kind are skipped.
    pub fn load_cache(&mut self, records: &[(u32, Vec<u8>)]) {
        for (i, bytes) in records {
            let Some(t) = self.targets.iter().find(|t| t.index == *i) else { continue };
            if let Some(rec) = decode_record(bytes).filter(|r| fits(r, t.kind)) {
                self.store(*i, Some(rec));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_cycle_with_a_skipped_read_is_not_complete() {
        let t = |i: u32| ContentTarget { index: i, d: [i32::try_from(i).unwrap_or(0), 0, 0], kind: ContentKind::Pot };
        let mut r = ContentReads::default();
        r.set_targets(vec![t(0), t(1)]);
        assert!(!r.complete());
        let _ = r.next_batch(1);
        r.skip();
        let _ = r.next_batch(1);
        assert!(!r.pending() && !r.complete(), "skipped");
        r.restart();
        let _ = r.next_batch(2);
        assert!(r.complete());
    }

    fn s(v: &str) -> Tag {
        Tag::String(v.to_owned())
    }

    fn c(entries: Vec<(&str, Tag)>) -> Tag {
        Tag::Compound(entries.into_iter().map(|(k, v)| (k.to_owned(), v)).collect())
    }

    fn list(ty: u8, items: Vec<Tag>) -> Tag {
        Tag::List(ty, items)
    }

    fn sign_text(lines: [&str; 4], color: &str, glow: bool) -> Tag {
        c(vec![
            ("has_glowing_text", Tag::Byte(i8::from(glow))),
            ("color", s(color)),
            ("messages", list(8, lines.iter().map(|l| s(l)).collect())),
        ])
    }

    fn sign(front: Tag, back: Tag) -> Vec<u8> {
        write_unnamed(&c(vec![
            ("id", s("minecraft:sign")),
            ("x", Tag::Int(1)),
            ("y", Tag::Int(2)),
            ("z", Tag::Int(3)),
            ("front_text", front),
            ("back_text", back),
            ("is_waxed", Tag::Byte(0)),
        ]))
    }

    const SIGN: ContentKind = ContentKind::Sign { wall: false, hanging: false };

    #[test]
    fn nbt_round_trips_every_tag_type() {
        let root = c(vec![
            ("b", Tag::Byte(-3)),
            ("s", Tag::Short(-300)),
            ("i", Tag::Int(70_000)),
            ("l", Tag::Long(-1 << 40)),
            ("f", Tag::Float(1.5)),
            ("d", Tag::Double(-2.25)),
            ("ba", Tag::ByteArray(vec![1, -1])),
            ("str", s("h\u{e9}llo \u{1F600} \0")),
            ("li", list(3, vec![Tag::Int(1), Tag::Int(2)])),
            ("empty", list(0, vec![])),
            ("ia", Tag::IntArray(vec![1, -2, 3, 4])),
            ("la", Tag::LongArray(vec![5])),
            ("nested", c(vec![("x", s(""))])),
        ]);
        let bytes = write_unnamed(&root);
        assert_eq!(bytes.first(), Some(&10));
        assert_eq!(parse_nbt(&bytes), Some(root));
    }

    #[test]
    fn modified_utf8_encodes_nul_and_supplementary_characters_as_java_does() {
        let mut out = Vec::new();
        write_string(&mut out, "\0\u{1F600}");
        // NUL as C0 80, the emoji as a surrogate pair of three bytes each.
        assert_eq!(out, vec![0, 8, 0xC0, 0x80, 0xED, 0xA0, 0xBD, 0xED, 0xB8, 0x80]);
        assert_eq!(decode_mutf8(out.get(2..).unwrap()).as_deref(), Some("\0\u{1F600}"));
    }

    #[test]
    fn a_sign_with_both_sides_colour_and_glow() {
        let nbt = sign(sign_text(["Hi", "", "there", ""], "red", true), sign_text(["", "", "", "back"], "black", false));
        let Some(Content::Sign { front: Some(f), back: Some(b) }) = parse(SIGN, &nbt) else { panic!("no sign") };
        assert_eq!((f.dye, f.glowing), (14, true));
        assert_eq!((b.dye, b.glowing), (15, false));
        assert_eq!(f.lines[0], s("Hi").to_network());
        assert_eq!(b.lines[3], s("back").to_network());
        // The record survives the cache codec.
        let rec = parse(SIGN, &nbt).unwrap();
        assert_eq!(decode_record(&encode_record(&rec)), Some(rec));
    }

    #[test]
    fn empty_sides_and_empty_signs() {
        let empty = sign_text(["", "", "", ""], "black", false);
        let one = sign(sign_text(["a", "", "", ""], "black", false), empty.clone());
        assert!(matches!(parse(SIGN, &one), Some(Content::Sign { front: Some(_), back: None })));
        assert_eq!(parse(SIGN, &sign(empty.clone(), empty)), None);
        // A component with an empty text and nothing else is empty too.
        let comp = c(vec![
            ("color", s("black")),
            ("messages", list(10, vec![c(vec![("text", s(""))]); 4])),
        ]);
        assert_eq!(parse(SIGN, &sign(comp.clone(), comp)), None);
    }

    #[test]
    fn component_lines_are_kept_as_network_tags() {
        let line = c(vec![("text", s("Red")), ("color", s("red")), ("bold", Tag::Byte(1))]);
        let front = c(vec![
            ("color", s("black")),
            ("messages", list(10, vec![line.clone(), c(vec![("text", s(""))]), c(vec![("text", s(""))]), c(vec![("text", s(""))])])),
        ]);
        let Some(Content::Sign { front: Some(f), .. }) = parse(SIGN, &sign(front, sign_text(["", "", "", ""], "black", false))) else {
            panic!("no sign")
        };
        assert_eq!(f.lines[0], line.to_network());
        assert_eq!(f.lines[0].first(), Some(&10));
        let back = parse_network_tag(&f.lines[0]).unwrap();
        assert_eq!(back, line);
        assert_eq!(plain_text(&back), "Red");
        let nested = c(vec![("text", s("a")), ("extra", list(10, vec![c(vec![("text", s("b"))]), s("c")]))]);
        assert_eq!(plain_text(&nested), "abc");
        assert_eq!(parse_network_tag(&[8, 0, 2, b'h']), None);
    }

    #[test]
    fn filtered_messages_win_for_everybody() {
        let front = c(vec![
            ("color", s("black")),
            ("messages", list(8, vec![s("rude"), s(""), s(""), s("")])),
            ("filtered_messages", list(8, vec![s("****"), s(""), s(""), s("")])),
        ]);
        let Some(Content::Sign { front: Some(f), .. }) = parse(SIGN, &sign(front, sign_text(["", "", "", ""], "black", false))) else {
            panic!("no sign")
        };
        assert_eq!(f.lines[0], s("****").to_network());
    }

    fn banner(n: usize) -> Vec<u8> {
        let layers = (0..n)
            .map(|i| c(vec![("pattern", s("minecraft:stripe_top")), ("color", s(DYES.get(i % 16).unwrap()))]))
            .collect();
        write_unnamed(&c(vec![("id", s("minecraft:banner")), ("patterns", list(10, layers))]))
    }

    #[test]
    fn banner_layers_are_capped_at_sixteen() {
        let kind = ContentKind::Banner { wall: false };
        let Some(Content::Banner { layers }) = parse(kind, &banner(20)) else { panic!("no banner") };
        assert_eq!(layers.len(), 16);
        assert_eq!(layers[3].dye, 3);
        assert_eq!(layers[0].asset, "minecraft:stripe_top");
        assert_eq!(layers[0].translation_key, "block.minecraft.banner.stripe_top");
        let Some(Content::Banner { layers }) = parse(kind, &banner(16)) else { panic!("no banner") };
        assert_eq!(layers.len(), 16);
        // No pattern: no content (the block display stays).
        assert_eq!(parse(kind, &banner(0)), None);
        assert_eq!(parse(kind, &write_unnamed(&c(vec![("id", s("minecraft:banner"))]))), None);
    }

    #[test]
    fn an_unknown_dye_drops_that_layer() {
        let nbt = write_unnamed(&c(vec![
            ("id", s("minecraft:banner")),
            (
                "patterns",
                list(10, vec![
                    c(vec![("pattern", s("minecraft:cross")), ("color", s("ultraviolet"))]),
                    c(vec![("pattern", s("creeper")), ("color", s("lime"))]),
                    c(vec![
                        ("pattern", c(vec![("asset_id", s("pack:wave")), ("translation_key", s("pack.wave"))])),
                        ("color", s("blue")),
                    ]),
                ]),
            ),
        ]));
        let Some(Content::Banner { layers }) = parse(ContentKind::Banner { wall: true }, &nbt) else { panic!() };
        assert_eq!(layers.len(), 2);
        assert_eq!((layers[0].asset.as_str(), layers[0].dye), ("minecraft:creeper", 5));
        assert_eq!((layers[1].asset.as_str(), layers[1].translation_key.as_str()), ("pack:wave", "pack.wave"));
    }

    #[test]
    fn heads_with_full_profiles_names_or_none() {
        let kind = ContentKind::Head { wall: false };
        let full = write_unnamed(&c(vec![
            ("id", s("minecraft:skull")),
            (
                "profile",
                c(vec![
                    ("name", s("Steve")),
                    ("id", Tag::IntArray(vec![1, 2, 3, 4])),
                    ("properties", list(10, vec![c(vec![("name", s("textures")), ("value", s("abc")), ("signature", s("sig"))])])),
                ]),
            ),
        ]));
        let Some(Content::Head { profile }) = parse(kind, &full) else { panic!() };
        assert_eq!(profile.name.as_deref(), Some("Steve"));
        assert_eq!(profile.id, Some([1, 2, 3, 4]));
        assert_eq!(profile.properties[0].signature.as_deref(), Some("sig"));
        let rec = Content::Head { profile };
        assert_eq!(decode_record(&encode_record(&rec)), Some(rec));
        let name_only = write_unnamed(&c(vec![("id", s("minecraft:skull")), ("profile", s("Alex"))]));
        assert!(matches!(parse(kind, &name_only), Some(Content::Head { profile }) if profile.name.as_deref() == Some("Alex")));
        // No profile (a plain player head, a mob head): no content.
        assert_eq!(parse(kind, &write_unnamed(&c(vec![("id", s("minecraft:skull"))]))), None);
    }

    #[test]
    fn pot_sherds_in_both_layouts() {
        let compound = write_unnamed(&c(vec![
            ("id", s("minecraft:decorated_pot")),
            ("sherds", c(vec![("back", c(vec![("id", s("minecraft:angler_pottery_sherd"))])), ("front", s("minecraft:skull_pottery_sherd"))])),
        ]));
        let Some(Content::Pot { sherds }) = parse(ContentKind::Pot, &compound) else { panic!() };
        assert_eq!(sherds[0].as_deref(), Some("minecraft:angler_pottery_sherd"));
        assert_eq!(sherds[1], None);
        assert_eq!(sherds[3].as_deref(), Some("minecraft:skull_pottery_sherd"));
        let legacy = write_unnamed(&c(vec![
            ("id", s("minecraft:decorated_pot")),
            ("sherds", list(8, vec![s("minecraft:brick"), s("minecraft:arms_up_pottery_sherd"), s("minecraft:brick"), s("minecraft:brick")])),
        ]));
        let Some(Content::Pot { sherds }) = parse(ContentKind::Pot, &legacy) else { panic!() };
        assert_eq!(sherds, [None, Some("minecraft:arms_up_pottery_sherd".to_owned()), None, None]);
        // Plain bricks only: nothing to draw.
        let plain = write_unnamed(&c(vec![("id", s("minecraft:decorated_pot")), ("sherds", list(8, vec![s("minecraft:brick"); 4]))]));
        assert_eq!(parse(ContentKind::Pot, &plain), None);
    }

    #[test]
    fn campfire_items_by_slot_and_the_lectern_book() {
        let item = |slot: i8, id: &str, comps: Option<Tag>| {
            let mut e = vec![("id", s(id)), ("count", Tag::Int(1)), ("Slot", Tag::Byte(slot))];
            if let Some(comps) = comps {
                e.push(("components", comps));
            }
            c(e)
        };
        let nbt = write_unnamed(&c(vec![
            ("id", s("minecraft:campfire")),
            (
                "Items",
                list(10, vec![
                    item(0, "minecraft:beef", None),
                    item(2, "minecraft:leather_helmet", Some(c(vec![("minecraft:dyed_color", Tag::Int(0x00FF_0000))]))),
                    item(9, "minecraft:cod", None),
                ]),
            ),
            ("CookingTimes", Tag::IntArray(vec![1, 2, 3, 4])),
        ]));
        let Some(Content::Campfire { items }) = parse(ContentKind::Campfire, &nbt) else { panic!() };
        assert_eq!(items[0].as_ref().map(|i| i.id.as_str()), Some("minecraft:beef"));
        assert_eq!(items[1], None);
        assert_eq!(items[2].as_ref().and_then(|i| i.dyed_color), Some(0x00FF_0000));
        assert_eq!(items[3], None);
        let book = write_unnamed(&c(vec![
            ("id", s("minecraft:lectern")),
            (
                "Book",
                c(vec![
                    ("id", s("minecraft:enchanted_book")),
                    ("count", Tag::Int(1)),
                    ("components", c(vec![("minecraft:stored_enchantments", c(vec![("minecraft:mending", Tag::Int(1))]))])),
                ]),
            ),
            ("Page", Tag::Int(3)),
        ]));
        let Some(Content::Lectern { book }) = parse(ContentKind::Lectern, &book) else { panic!() };
        assert_eq!((book.id.as_str(), book.glint), ("minecraft:enchanted_book", true));
        let rec = Content::Lectern { book };
        assert_eq!(decode_record(&encode_record(&rec)), Some(rec));
    }

    #[test]
    fn a_cooking_timer_is_no_content_change() {
        let at = |t: i32| {
            write_unnamed(&c(vec![
                ("id", s("minecraft:campfire")),
                ("Items", list(10, vec![c(vec![("id", s("minecraft:beef")), ("count", Tag::Int(1)), ("Slot", Tag::Byte(0))])])),
                ("CookingTimes", Tag::IntArray(vec![t, 0, 0, 0])),
            ]))
        };
        assert!(!content_changed(Some(&at(1)), Some(&at(2))));
        assert!(content_changed(Some(&at(1)), None));
        // A chest is never a content.
        let chest = write_unnamed(&c(vec![("id", s("minecraft:chest")), ("Items", list(0, vec![]))]));
        assert!(!content_changed(Some(&chest), None));
    }

    #[test]
    fn nbt_of_another_block_entity_is_no_content() {
        assert_eq!(parse(ContentKind::Banner { wall: false }, &sign(sign_text(["a", "", "", ""], "black", false), sign_text(["", "", "", ""], "black", false))), None);
    }

    #[test]
    fn truncated_oversized_and_too_deep_inputs_are_no_content() {
        let nbt = sign(sign_text(["Hi", "", "", ""], "black", false), sign_text(["", "", "", ""], "black", false));
        for cut in 0..nbt.len() {
            assert_eq!(parse(SIGN, nbt.get(..cut).unwrap()), None, "cut at {cut}");
        }
        // Trailing garbage.
        let mut long = nbt.clone();
        long.push(0);
        assert_eq!(parse(SIGN, &long), None);
        // Over 64 KiB.
        let big = write_unnamed(&c(vec![("id", s("minecraft:sign")), ("pad", Tag::ByteArray(vec![0; MAX_INPUT]))]));
        assert!(big.len() > MAX_INPUT);
        assert_eq!(parse_nbt(&big), None);
        // Depth: 16 nested compounds parse, 17 do not.
        let nest = |n: usize| {
            let mut t = c(vec![]);
            for _ in 1..n {
                t = c(vec![("x", t)]);
            }
            write_unnamed(&t)
        };
        assert!(parse_nbt(&nest(16)).is_some());
        assert_eq!(parse_nbt(&nest(17)), None);
        // Too many nodes.
        let many = write_unnamed(&c(vec![("l", list(1, vec![Tag::Byte(0); MAX_NODES]))]));
        assert_eq!(parse_nbt(&many), None);
        // A list length beyond the input.
        assert_eq!(parse_nbt(&[10, 9, 0, 1, b'l', 1, 0x7F, 0xFF, 0xFF, 0xFF, 0]), None);
        // Garbage records.
        for b in [&[][..], &[9], &[1, 1], &[6, 0], &[2, 200]] {
            assert_eq!(decode_record(b), None);
        }
    }

    fn pot(n: usize) -> Content {
        Content::Pot { sherds: [None, None, None, Some(format!("minecraft:sherd_{n}"))] }
    }

    #[test]
    fn targets_keep_the_order_and_skip_blocks_without_content() {
        let blocks = vec![([0, 0, 1], 5u16), ([1, 0, 0], 6), ([2, 0, 0], 5), ([9, 9, 9], 5)];
        let t = targets(
            blocks,
            |d| (d[0] < 5).then_some(usize::try_from(d[0]).unwrap() * 10),
            |s| (s == 5).then_some(ContentKind::Pot),
        );
        assert_eq!(t.iter().map(|t| (t.index, t.d)).collect::<Vec<_>>(), vec![(0, [0, 0, 1]), (20, [2, 0, 0])]);
    }

    #[test]
    fn a_read_cycle_goes_in_batches_and_keeps_fitting_records() {
        let t = |index: u32, kind: ContentKind| ContentTarget { index, d: [0, 0, 0], kind };
        let mut r = ContentReads::default();
        r.set_targets((0..20).map(|i| t(i, ContentKind::Pot)).collect());
        assert!(r.pending());
        assert_eq!(r.next_batch(MAX_CONTENT_READS_PER_TICK).len(), 16);
        assert_eq!(r.cycles(), 0);
        let rest = r.next_batch(16);
        assert_eq!(rest.iter().map(|t| t.index).collect::<Vec<_>>(), vec![16, 17, 18, 19]);
        assert!(!r.pending());
        assert_eq!(r.cycles(), 1);
        assert!(r.next_batch(16).is_empty());
        // Store, compare, drop.
        assert!(r.store(3, Some(pot(1))));
        assert!(!r.store(3, Some(pot(1))));
        assert!(r.store(3, Some(pot(2))));
        assert!(r.store(4, Some(pot(4))));
        assert!(r.take_changed());
        assert!(!r.take_changed());
        assert!(r.store(4, None));
        assert!(!r.store(4, None));
        // New targets: index 3 is now a campfire (the pot record does not fit), 5 stays a pot.
        r.store(5, Some(pot(5)));
        r.take_changed();
        r.set_targets(vec![t(3, ContentKind::Campfire), t(5, ContentKind::Pot)]);
        assert!(r.take_changed());
        assert!(r.get(3).is_none());
        assert_eq!(r.get(5).map(|c| (**c).clone()), Some(pot(5)));
        assert!(r.pending());
        r.restart();
        assert_eq!(r.next_batch(16).len(), 2);
        // The cache form round-trips into another scene with the same targets.
        let cached = r.to_cache();
        let mut other = ContentReads::default();
        other.set_targets(vec![t(3, ContentKind::Campfire), t(5, ContentKind::Pot)]);
        other.load_cache(&cached);
        other.load_cache(&[(3, encode_record(&pot(9))), (7, encode_record(&pot(7))), (5, vec![0xFF])]);
        assert_eq!(other.len(), 1);
        assert_eq!(other.get(5).map(|c| (**c).clone()), Some(pot(5)));
    }

    #[test]
    fn records_fit_only_their_kind() {
        let rec = Content::Pot { sherds: [None, None, None, Some("minecraft:skull_pottery_sherd".to_owned())] };
        assert!(fits(&rec, ContentKind::Pot));
        assert!(!fits(&rec, ContentKind::Campfire));
        assert_eq!(decode_record(&encode_record(&rec)), Some(rec));
    }
}
