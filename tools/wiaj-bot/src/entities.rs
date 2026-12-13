//! Client-side entity tracking for scenario assertions: every entity the server spawns for the
//! bot (by type), removals, and the **strict** decoding of the entity metadata of
//! `block_display` entities (index, serializer id, value) so a wrong byte of the plugin's raw
//! metadata is a test failure here instead of a disconnect on a real client.
//!
//! Index/serializer tables come from `pumpkin_data::tracked_data::block_display` of the server
//! commit (f8a6960), i.e. from the same generated data the server writes with.

use std::collections::BTreeMap;

use pumpkin_data::entity::EntityType;
use pumpkin_data::tracked_data::block_display as bd;
use pumpkin_data::tracked_data::item_display as idd;
use pumpkin_data::tracked_data::text_display as td;
use pumpkin_util::math::vector3::Vector3;

/// A live (or removed) entity the server spawned for this client.
#[derive(Clone, Debug)]
pub struct TrackedEntity {
    pub id: i32,
    pub ty: i32,
    pub pos: Vector3<f64>,
    pub removed: bool,
    /// Block display: block state id (metadata index 23).
    pub block_state: Option<i32>,
    /// Block display: translation (index 11), default `0,0,0`.
    pub translation: Option<[f32; 3]>,
    /// Block display: scale (index 12), default `1,1,1`.
    pub scale: Option<[f32; 3]>,
    /// Block display: no gravity flag (index 5).
    pub no_gravity: Option<bool>,
    /// Block display: view range (index 17).
    pub view_range: Option<f32>,
    /// Block display: brightness override (index 16, `block << 4 | sky << 20`; `-1` or absent =
    /// none: the client lights the display from the light at its own position).
    pub brightness: Option<i32>,
    /// Number of metadata packets applied.
    pub meta_updates: u32,
    /// `minecraft:scale` attribute base value the server sent for this entity (Update Attributes).
    pub scale_attr: Option<f64>,
    /// Mannequin: the last metadata packet carried the resolvable profile (index 17, serializer
    /// 41); its raw value bytes.
    pub profile: Option<Vec<u8>>,
    /// Number of position updates (relative moves, position syncs) applied after the spawn.
    pub moves: u32,
    /// What the metadata packets said about name, label, pose and flags (plan 17 phase 5).
    pub seen: MetaSeen,
    /// Display: left rotation (index 13, `x, y, z, w`), default identity.
    pub rotation: Option<[f32; 4]>,
    /// Text display: the text component's network NBT (index 23).
    pub text: Option<Vec<u8>>,
    /// Text display: background colour ARGB (index 25), default `0x40000000`.
    pub background: Option<i32>,
    /// Text display: style flags (index 27), default 0.
    pub style_flags: Option<u8>,
    /// Item display: the item stack (index 23).
    pub item: Option<ItemValue>,
    /// Item display: the display context (index 24), default 0 (`NONE`).
    pub item_context: Option<u8>,
}

/// An item stack of entity metadata: item id and the components it carries (raw value bytes).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ItemValue {
    pub count: i32,
    pub id: i32,
    pub components: Vec<(i32, Vec<u8>)>,
}

impl ItemValue {
    /// The value bytes of component `id`.
    pub fn component(&self, id: i32) -> Option<&[u8]> {
        self.components.iter().find(|(c, _)| *c == id).map(|(_, v)| v.as_slice())
    }
}

impl TrackedEntity {
    pub fn new(id: i32, ty: i32, pos: Vector3<f64>) -> Self {
        Self {
            id,
            ty,
            pos,
            removed: false,
            block_state: None,
            translation: None,
            scale: None,
            no_gravity: None,
            view_range: None,
            brightness: None,
            meta_updates: 0,
            scale_attr: None,
            profile: None,
            moves: 0,
            seen: MetaSeen::default(),
            rotation: None,
            text: None,
            background: None,
            style_flags: None,
            item: None,
            item_context: None,
        }
    }

    /// Effective left rotation (identity by default).
    pub fn rotation_or_default(&self) -> [f32; 4] {
        self.rotation.unwrap_or([0.0, 0.0, 0.0, 1.0])
    }

    /// A text display's background rectangle in the world: `(lower-left corner, right axis
    /// (width), up axis (height), normal)` (the rectangle of the text `" "` spans local
    /// `x in [-0.05, 0.075]`, `y in [0, 0.25]` and faces local `+z`, `TextDisplayRenderer`).
    pub fn quad_rect(&self) -> ([f64; 3], [f64; 3], [f64; 3], [f64; 3]) {
        let q = self.rotation_or_default();
        let s = self.scale_or_default();
        let t = self.translation.unwrap_or([0.0; 3]);
        let rot = |v: [f32; 3]| rotate(q, v);
        let ll = rot([-0.05 * s[0], 0.0, 0.0]);
        let right = rot([0.125 * s[0], 0.0, 0.0]);
        let up = rot([0.0, 0.25 * s[1], 0.0]);
        let n = rot([0.0, 0.0, 1.0]);
        let f = |v: [f32; 3]| [f64::from(v[0]), f64::from(v[1]), f64::from(v[2])];
        (
            [
                self.pos.x + f64::from(t[0]) + f64::from(ll[0]),
                self.pos.y + f64::from(t[1]) + f64::from(ll[1]),
                self.pos.z + f64::from(t[2]) + f64::from(ll[2]),
            ],
            f(right),
            f(up),
            f(n),
        )
    }

    /// Effective scale (vanilla default `1,1,1`).
    pub fn scale_or_default(&self) -> [f32; 3] {
        self.scale.unwrap_or([1.0; 3])
    }

    /// `(block, sky)` of the brightness override, `None` without one (absent or `-1`).
    pub fn light(&self) -> Option<(i32, i32)> {
        self.brightness.filter(|v| *v >= 0).map(|v| ((v >> 4) & 15, (v >> 20) & 15))
    }

    /// Minimum corner of the drawn box: `pos + translation` (block models start at the origin).
    pub fn min_corner(&self) -> [f64; 3] {
        let t = self.translation.unwrap_or([0.0; 3]);
        [
            self.pos.x + f64::from(t[0]),
            self.pos.y + f64::from(t[1]),
            self.pos.z + f64::from(t[2]),
        ]
    }
}

/// Rotates `v` by the unit quaternion `q = (x, y, z, w)`.
pub fn rotate(q: [f32; 4], v: [f32; 3]) -> [f32; 3] {
    let [x, y, z, w] = q;
    let u = [x, y, z];
    let cross = |a: [f32; 3], b: [f32; 3]| [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]];
    let t = cross(u, v).map(|c| 2.0 * c);
    let ut = cross(u, t);
    [v[0] + w * t[0] + ut[0], v[1] + w * t[1] + ut[1], v[2] + w * t[2] + ut[2]]
}

/// Which display an entity type is (the ones the plugin sends).
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum DisplayKind {
    Block,
    Text,
    Item,
}

/// The display kind of protocol entity type `ty`.
pub fn display_kind(ty: i32) -> Option<DisplayKind> {
    if ty == block_display_type() {
        Some(DisplayKind::Block)
    } else if ty == text_display_type() {
        Some(DisplayKind::Text)
    } else if ty == item_display_type() {
        Some(DisplayKind::Item)
    } else {
        None
    }
}

/// Protocol id of `item_display`.
pub fn item_display_type() -> i32 {
    i32::from(EntityType::ITEM_DISPLAY.id)
}

/// Protocol id of `text_display`.
pub fn text_display_type() -> i32 {
    i32::from(EntityType::TEXT_DISPLAY.id)
}

/// Protocol id of an entity type name (`block_display`, `item`, ...).
pub fn type_id(name: &str) -> Option<i32> {
    let name = name.strip_prefix("minecraft:").unwrap_or(name);
    EntityType::from_name(name).map(|t| i32::from(t.id))
}

/// Protocol id of `block_display`.
pub fn block_display_type() -> i32 {
    i32::from(EntityType::BLOCK_DISPLAY.id)
}

/// One decoded metadata value.
#[derive(Clone, Debug, PartialEq)]
pub enum Value {
    Byte(u8),
    Int(i32),
    Float(f32),
    Bool(bool),
    BlockState(i32),
    Vec3([f32; 3]),
    Quat([f32; 4]),
    /// A text component: its network NBT (tag type byte, payload).
    Text(Vec<u8>),
    /// An item stack.
    Item(ItemValue),
}

struct Reader<'a> {
    b: &'a [u8],
}

impl Reader<'_> {
    fn u8(&mut self) -> Result<u8, String> {
        let (first, rest) = self.b.split_first().ok_or("truncated metadata")?;
        self.b = rest;
        Ok(*first)
    }

    fn varint(&mut self) -> Result<i32, String> {
        let mut v: u32 = 0;
        for i in 0..5 {
            let byte = self.u8()?;
            v |= u32::from(byte & 0x7F) << (7 * i);
            if byte & 0x80 == 0 {
                return Ok(i32::from_ne_bytes(v.to_ne_bytes()));
            }
        }
        Err("VarInt longer than 5 bytes".into())
    }

    fn f32(&mut self) -> Result<f32, String> {
        let mut a = [0u8; 4];
        for slot in &mut a {
            *slot = self.u8()?;
        }
        Ok(f32::from_be_bytes(a))
    }

    fn take(&mut self, n: usize) -> Result<(), String> {
        if self.b.len() < n {
            return Err("truncated metadata".into());
        }
        self.b = self.b.get(n..).unwrap_or_default();
        Ok(())
    }

    fn be_u16(&mut self) -> Result<usize, String> {
        let hi = self.u8()?;
        let lo = self.u8()?;
        Ok(usize::from(u16::from_be_bytes([hi, lo])))
    }

    fn be_i32(&mut self) -> Result<i32, String> {
        let mut a = [0u8; 4];
        for slot in &mut a {
            *slot = self.u8()?;
        }
        Ok(i32::from_be_bytes(a))
    }

    /// Skips the payload of one NBT tag of type `ty` (network NBT: names of compound children
    /// are present, the root has none).
    fn skip_nbt(&mut self, ty: u8, depth: u32) -> Result<(), String> {
        if depth > 32 {
            return Err("NBT nested too deep".into());
        }
        match ty {
            0 => {}
            1 => self.take(1)?,
            2 => self.take(2)?,
            3 | 5 => self.take(4)?,
            4 | 6 => self.take(8)?,
            7 => {
                let n = usize::try_from(self.be_i32()?).map_err(|_| "negative array")?;
                self.take(n)?;
            }
            8 => {
                let n = self.be_u16()?;
                self.take(n)?;
            }
            9 => {
                let t = self.u8()?;
                let n = self.be_i32()?;
                for _ in 0..n.max(0) {
                    self.skip_nbt(t, depth + 1)?;
                }
            }
            10 => loop {
                let t = self.u8()?;
                if t == 0 {
                    break;
                }
                let n = self.be_u16()?;
                self.take(n)?;
                self.skip_nbt(t, depth + 1)?;
            },
            11 => {
                let n = usize::try_from(self.be_i32()?).map_err(|_| "negative array")?;
                self.take(n.saturating_mul(4))?;
            }
            12 => {
                let n = usize::try_from(self.be_i32()?).map_err(|_| "negative array")?;
                self.take(n.saturating_mul(8))?;
            }
            other => return Err(format!("NBT tag type {other}")),
        }
        Ok(())
    }

    /// One item stack value (`ItemStack.OPTIONAL_STREAM_CODEC`): count, item id, the component
    /// patch. Only the components the plugin sends are understood (anything else is an error:
    /// the plugin must not send it).
    fn item_stack(&mut self) -> Result<ItemValue, String> {
        let count = self.varint()?;
        if count == 0 {
            return Ok(ItemValue { count, id: 0, components: Vec::new() });
        }
        let id = self.varint()?;
        let added = self.varint()?;
        let removed = self.varint()?;
        if !(0..=64).contains(&added) || removed != 0 {
            return Err(format!("item patch with {added} added / {removed} removed components"));
        }
        let mut components = Vec::new();
        for _ in 0..added {
            let cid = self.varint()?;
            let before = self.b;
            self.component(cid)?;
            let used = before.len().saturating_sub(self.b.len());
            components.push((cid, before.get(..used).unwrap_or_default().to_vec()));
        }
        Ok(ItemValue { count, id, components })
    }

    /// Skips the value of data component `cid` (the ones the plugin sends).
    fn component(&mut self, cid: i32) -> Result<(), String> {
        match cid {
            21 => {
                if self.u8()? > 1 {
                    return Err("glint override is not a boolean".into());
                }
            }
            48 => self.take(4)?,
            73 => {
                // resolvable profile: partial only (the plugin never sends a full one)
                if self.u8()? != 0 {
                    return Err("full game profile".into());
                }
                if self.flag()? {
                    self.string()?;
                }
                if self.flag()? {
                    self.take(16)?;
                }
                let n = self.varint()?;
                for _ in 0..n.max(0) {
                    self.string()?;
                    self.string()?;
                    if self.flag()? {
                        self.string()?;
                    }
                }
                for _ in 0..4 {
                    if self.flag()? {
                        return Err("skin patch entry".into());
                    }
                }
            }
            75 => {
                let n = self.varint()?;
                for _ in 0..n.max(0) {
                    if self.varint()? != 0 {
                        return Err("banner pattern by registry id (the plugin sends direct ones)".into());
                    }
                    self.string()?;
                    self.string()?;
                    self.varint()?;
                }
            }
            77 => {
                for _ in 0..4 {
                    if self.flag()? {
                        self.varint()?;
                        self.varint()?;
                        if (self.varint()?, self.varint()?) != (0, 0) {
                            return Err("pot sherd with components".into());
                        }
                    }
                }
            }
            other => return Err(format!("item component {other} not expected from the plugin")),
        }
        Ok(())
    }

    fn flag(&mut self) -> Result<bool, String> {
        match self.u8()? {
            0 => Ok(false),
            1 => Ok(true),
            b => Err(format!("boolean byte {b}")),
        }
    }

    fn string(&mut self) -> Result<(), String> {
        let n = usize::try_from(self.varint()?).map_err(|_| "negative string length".to_string())?;
        for _ in 0..n {
            self.u8()?;
        }
        Ok(())
    }
}

/// `(index, serializer type id)` of a display of `kind`: the shared entity and display fields of
/// [`expected_type`], then the kind's own fields, straight from the server's generated tables.
fn expected_type_of(kind: DisplayKind, index: u8) -> Option<i32> {
    match kind {
        DisplayKind::Block => expected_type(index),
        DisplayKind::Text => {
            let own = [
                (td::DATA_TEXT_ID.id.0, td::DATA_TEXT_ID.r#type.id),
                (td::DATA_LINE_WIDTH_ID.id.0, td::DATA_LINE_WIDTH_ID.r#type.id),
                (td::DATA_BACKGROUND_COLOR_ID.id.0, td::DATA_BACKGROUND_COLOR_ID.r#type.id),
                (td::DATA_TEXT_OPACITY_ID.id.0, td::DATA_TEXT_OPACITY_ID.r#type.id),
                (td::DATA_STYLE_FLAGS_ID.id.0, td::DATA_STYLE_FLAGS_ID.r#type.id),
            ];
            match own.iter().find(|(i, _)| *i == index) {
                Some((_, t)) => Some(*t),
                // shared fields only (index 23 of a block display is its block state)
                None if index < bd::DATA_BLOCK_STATE_ID.id.0 => expected_type(index),
                None => None,
            }
        }
        DisplayKind::Item => {
            let own = [
                (idd::DATA_ITEM_STACK_ID.id.0, idd::DATA_ITEM_STACK_ID.r#type.id),
                (idd::DATA_ITEM_DISPLAY_ID.id.0, idd::DATA_ITEM_DISPLAY_ID.r#type.id),
            ];
            match own.iter().find(|(i, _)| *i == index) {
                Some((_, t)) => Some(*t),
                None if index < bd::DATA_BLOCK_STATE_ID.id.0 => expected_type(index),
                None => None,
            }
        }
    }
}

/// `(index, serializer type id)` pairs of a block display (the base entity and display fields
/// plus the block state), straight from the server's generated tables.
fn expected_type(index: u8) -> Option<i32> {
    let table = [
        (bd::DATA_SHARED_FLAGS_ID.id.0, bd::DATA_SHARED_FLAGS_ID.r#type.id),
        (bd::DATA_AIR_SUPPLY_ID.id.0, bd::DATA_AIR_SUPPLY_ID.r#type.id),
        (bd::DATA_CUSTOM_NAME.id.0, bd::DATA_CUSTOM_NAME.r#type.id),
        (bd::DATA_CUSTOM_NAME_VISIBLE.id.0, bd::DATA_CUSTOM_NAME_VISIBLE.r#type.id),
        (bd::DATA_SILENT.id.0, bd::DATA_SILENT.r#type.id),
        (bd::DATA_NO_GRAVITY.id.0, bd::DATA_NO_GRAVITY.r#type.id),
        (bd::DATA_POSE.id.0, bd::DATA_POSE.r#type.id),
        (bd::DATA_TICKS_FROZEN.id.0, bd::DATA_TICKS_FROZEN.r#type.id),
        (
            bd::DATA_TRANSFORMATION_INTERPOLATION_START_DELTA_TICKS_ID.id.0,
            bd::DATA_TRANSFORMATION_INTERPOLATION_START_DELTA_TICKS_ID.r#type.id,
        ),
        (
            bd::DATA_TRANSFORMATION_INTERPOLATION_DURATION_ID.id.0,
            bd::DATA_TRANSFORMATION_INTERPOLATION_DURATION_ID.r#type.id,
        ),
        (
            bd::DATA_POS_ROT_INTERPOLATION_DURATION_ID.id.0,
            bd::DATA_POS_ROT_INTERPOLATION_DURATION_ID.r#type.id,
        ),
        (bd::DATA_TRANSLATION_ID.id.0, bd::DATA_TRANSLATION_ID.r#type.id),
        (bd::DATA_SCALE_ID.id.0, bd::DATA_SCALE_ID.r#type.id),
        (bd::DATA_LEFT_ROTATION_ID.id.0, bd::DATA_LEFT_ROTATION_ID.r#type.id),
        (bd::DATA_RIGHT_ROTATION_ID.id.0, bd::DATA_RIGHT_ROTATION_ID.r#type.id),
        (
            bd::DATA_BILLBOARD_RENDER_CONSTRAINTS_ID.id.0,
            bd::DATA_BILLBOARD_RENDER_CONSTRAINTS_ID.r#type.id,
        ),
        (bd::DATA_BRIGHTNESS_OVERRIDE_ID.id.0, bd::DATA_BRIGHTNESS_OVERRIDE_ID.r#type.id),
        (bd::DATA_VIEW_RANGE_ID.id.0, bd::DATA_VIEW_RANGE_ID.r#type.id),
        (bd::DATA_SHADOW_RADIUS_ID.id.0, bd::DATA_SHADOW_RADIUS_ID.r#type.id),
        (bd::DATA_SHADOW_STRENGTH_ID.id.0, bd::DATA_SHADOW_STRENGTH_ID.r#type.id),
        (bd::DATA_WIDTH_ID.id.0, bd::DATA_WIDTH_ID.r#type.id),
        (bd::DATA_HEIGHT_ID.id.0, bd::DATA_HEIGHT_ID.r#type.id),
        (bd::DATA_GLOW_COLOR_OVERRIDE_ID.id.0, bd::DATA_GLOW_COLOR_OVERRIDE_ID.r#type.id),
        (bd::DATA_BLOCK_STATE_ID.id.0, bd::DATA_BLOCK_STATE_ID.r#type.id),
    ];
    table.iter().find(|(i, _)| *i == index).map(|(_, t)| *t)
}

/// Decodes the raw metadata of a block display (`entries..., 0xFF`), strictly: every entry must
/// be a known index of a block display with its exact serializer id, values must parse, the
/// terminator must be the last byte.
#[cfg(test)]
pub fn decode_block_display(bytes: &[u8]) -> Result<BTreeMap<u8, Value>, String> {
    decode_display(bytes, DisplayKind::Block)
}

/// [`decode_block_display`] for any display kind the plugin sends.
pub fn decode_display(bytes: &[u8], kind: DisplayKind) -> Result<BTreeMap<u8, Value>, String> {
    let mut r = Reader { b: bytes };
    let mut out = BTreeMap::new();
    loop {
        let index = r.u8().map_err(|_| "missing 0xFF terminator".to_string())?;
        if index == 0xFF {
            if !r.b.is_empty() {
                return Err(format!("{} byte(s) after the terminator", r.b.len()));
            }
            return Ok(out);
        }
        let ty = r.varint()?;
        let want = expected_type_of(kind, index).ok_or_else(|| format!("index {index} is not a {kind:?} display field"))?;
        if ty != want {
            return Err(format!("index {index}: serializer {ty}, a {kind:?} display uses {want}"));
        }
        let value = match ty {
            0 => Value::Byte(r.u8()?),
            1 => Value::Int(r.varint()?),
            3 => Value::Float(r.f32()?),
            8 => match r.u8()? {
                0 => Value::Bool(false),
                1 => Value::Bool(true),
                other => return Err(format!("index {index}: boolean byte {other}")),
            },
            14 => Value::BlockState(r.varint()?),
            7 => Value::Item(r.item_stack()?),
            39 => Value::Vec3([r.f32()?, r.f32()?, r.f32()?]),
            40 => Value::Quat([r.f32()?, r.f32()?, r.f32()?, r.f32()?]),
            5 => {
                let before = r.b;
                let t = r.u8()?;
                r.skip_nbt(t, 0)?;
                let used = before.len().saturating_sub(r.b.len());
                Value::Text(before.get(..used).unwrap_or_default().to_vec())
            }
            other => return Err(format!("index {index}: serializer {other} not supported by the bot")),
        };
        if out.insert(index, value).is_some() {
            return Err(format!("index {index} twice"));
        }
    }
}

/// Result of scanning the metadata of a mannequin for its profile entry.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ProfileScan {
    /// The packet has a profile entry (index 17, serializer 41); its value bytes.
    Found(Vec<u8>),
    /// A well-formed packet without a profile entry.
    Absent,
    /// The walk met a serializer it does not know before it could tell.
    Unknown(String),
}

/// Walks the metadata of a **mannequin** (the serializer ids of its tracked data: byte, int,
/// optional component, boolean, pose, particles, optional block position, humanoid arm, profile)
/// and returns the raw bytes of the profile entry (index 17). The profile's end is found by
/// parsing its layout (`ProfileImpl::serialize`: partial profile with optional name / UUID, the
/// properties and four optional patch fields), so a wrong byte shows up as an error here.
pub fn scan_mannequin_profile(bytes: &[u8]) -> ProfileScan {
    scan_meta(bytes).1
}

/// The common entries of an entity's metadata a scenario checks (plan 17 phase 5): what a client
/// would show over or on the entity. `None`: not in the packets seen so far.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MetaSeen {
    /// Shared flags byte (index 0): 0x01 burning, 0x02 sneaking, 0x08 sprinting, 0x10 swimming,
    /// 0x20 invisible, 0x40 glowing, 0x80 gliding.
    pub flags: Option<u8>,
    /// A custom name is set (index 2).
    pub name: Option<bool>,
    /// The custom name is always shown (index 3).
    pub name_visible: Option<bool>,
    /// Pose id (index 6): 0 standing, 1 fall flying, 2 sleeping, 3 swimming, 5 crouching.
    pub pose: Option<i32>,
    /// Mannequin: a description label is set (index 19).
    pub description: Option<bool>,
}

impl MetaSeen {
    /// Overwrites what `newer` carries.
    pub fn merge(&mut self, newer: &MetaSeen) {
        if newer.flags.is_some() {
            self.flags = newer.flags;
        }
        if newer.name.is_some() {
            self.name = newer.name;
        }
        if newer.name_visible.is_some() {
            self.name_visible = newer.name_visible;
        }
        if newer.pose.is_some() {
            self.pose = newer.pose;
        }
        if newer.description.is_some() {
            self.description = newer.description;
        }
    }
}

/// Walks a metadata packet (the serializers mannequins and common mobs use) and returns the
/// common entries ([`MetaSeen`], everything before an unknown serializer) and the profile scan.
pub fn scan_meta(bytes: &[u8]) -> (MetaSeen, ProfileScan) {
    use pumpkin_data::tracked_data::mannequin as m;
    let mut r = Reader { b: bytes };
    let profile_index = m::DATA_PROFILE.id.0;
    let mut seen = MetaSeen::default();
    let mut profile: Option<Vec<u8>> = None;
    loop {
        let Ok(index) = r.u8() else {
            return (seen, ProfileScan::Unknown("missing 0xFF terminator".into()));
        };
        if index == 0xFF {
            return (seen, profile.map_or(ProfileScan::Absent, ProfileScan::Found));
        }
        let Ok(ty) = r.varint() else {
            return (seen, ProfileScan::Unknown("bad serializer id".into()));
        };
        let before = r.b;
        let res: Result<(), String> = (|| {
            match ty {
                0 | 8 => {
                    r.u8()?;
                }
                // int, direction, block state, pose, humanoid arm; registry holders of mob variants
                // (cow, cow sound, pig, pig sound, ...: a registry id), optional unsigned int and the
                // enum states
                1 | 12 | 14 | 19 | 20 | 21..=32 | 34..=38 | 42 | 43 => {
                    r.varint()?;
                }
                3 => {
                    r.f32()?;
                }
                5 | 6 => {
                    if ty == 5 || r.u8()? == 1 {
                        let t = r.u8()?;
                        r.skip_nbt(t, 0)?;
                    }
                }
                17 => {
                    if r.varint()? != 0 {
                        return Err("effect particles present".into());
                    }
                }
                11 => {
                    if r.u8()? == 1 {
                        for _ in 0..8 {
                            r.u8()?;
                        }
                    }
                }
                41 => {
                    // partial profile: false, opt name, opt uuid, properties, 4 optional patches
                    let full = r.u8()?;
                    if full == 1 {
                        for _ in 0..16 {
                            r.u8()?;
                        }
                        r.string()?;
                    } else {
                        if r.u8()? == 1 {
                            r.string()?;
                        }
                        if r.u8()? == 1 {
                            for _ in 0..16 {
                                r.u8()?;
                            }
                        }
                    }
                    for _ in 0..r.varint()? {
                        r.string()?;
                        r.string()?;
                        if r.u8()? == 1 {
                            r.string()?;
                        }
                    }
                    for _ in 0..3 {
                        if r.u8()? == 1 {
                            r.string()?;
                        }
                    }
                    if r.u8()? == 1 {
                        r.varint()?;
                    }
                }
                other => return Err(format!("serializer {other}")),
            }
            Ok(())
        })();
        if let Err(e) = res {
            return (seen, ProfileScan::Unknown(format!("index {index}: {e}")));
        }
        let used = before.len().saturating_sub(r.b.len());
        let value = before.get(..used).unwrap_or_default();
        let first = value.first().copied();
        match (index, ty) {
            (0, 0) => seen.flags = first,
            (2, 6) => seen.name = first.map(|b| b == 1),
            (3, 8) => seen.name_visible = first.map(|b| b == 1),
            (6, 20) => seen.pose = Reader { b: value }.varint().ok(),
            (19, 6) => seen.description = first.map(|b| b == 1),
            _ => {}
        }
        if index == profile_index {
            if ty != 41 {
                return (seen, ProfileScan::Unknown(format!("index {index} has serializer {ty}")));
            }
            profile = Some(value.to_vec());
        }
    }
}

/// Applies decoded metadata to a tracked block display.
pub fn apply(entity: &mut TrackedEntity, meta: &BTreeMap<u8, Value>) {
    for (index, value) in meta {
        match (*index, value) {
            (i, Value::BlockState(s)) if i == bd::DATA_BLOCK_STATE_ID.id.0 => entity.block_state = Some(*s),
            (i, Value::Vec3(v)) if i == bd::DATA_TRANSLATION_ID.id.0 => entity.translation = Some(*v),
            (i, Value::Vec3(v)) if i == bd::DATA_SCALE_ID.id.0 => entity.scale = Some(*v),
            (i, Value::Bool(b)) if i == bd::DATA_NO_GRAVITY.id.0 => entity.no_gravity = Some(*b),
            (i, Value::Float(f)) if i == bd::DATA_VIEW_RANGE_ID.id.0 => entity.view_range = Some(*f),
            (i, Value::Int(v)) if i == bd::DATA_BRIGHTNESS_OVERRIDE_ID.id.0 => entity.brightness = Some(*v),
            (i, Value::Quat(q)) if i == bd::DATA_LEFT_ROTATION_ID.id.0 => entity.rotation = Some(*q),
            (i, Value::Text(t)) if i == td::DATA_TEXT_ID.id.0 => entity.text = Some(t.clone()),
            (i, Value::Int(v)) if i == td::DATA_BACKGROUND_COLOR_ID.id.0 && entity.ty == text_display_type() => {
                entity.background = Some(*v);
            }
            (i, Value::Byte(b)) if i == td::DATA_STYLE_FLAGS_ID.id.0 && entity.ty == text_display_type() => {
                entity.style_flags = Some(*b);
            }
            (i, Value::Item(v)) if i == idd::DATA_ITEM_STACK_ID.id.0 => entity.item = Some(v.clone()),
            (i, Value::Byte(b)) if i == idd::DATA_ITEM_DISPLAY_ID.id.0 && entity.ty == item_display_type() => {
                entity.item_context = Some(*b);
            }
            _ => {}
        }
    }
    entity.meta_updates += 1;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_the_golden_block_display_bytes_of_the_plugin() {
        let bytes: Vec<u8> = vec![
            0x05, 0x08, 0x01, 0x0B, 0x27, 0x3E, 0x80, 0x00, 0x00, 0x3F, 0x00, 0x00, 0x00, 0x3F, 0x40, 0x00,
            0x00, 0x0C, 0x27, 0x3F, 0x00, 0x00, 0x00, 0x3F, 0x00, 0x00, 0x00, 0x3F, 0x00, 0x00, 0x00, 0x11,
            0x03, 0x43, 0x00, 0x00, 0x00, 0x17, 0x0E, 0x01, 0xFF,
        ];
        let m = decode_block_display(&bytes).unwrap();
        assert_eq!(m.get(&5), Some(&Value::Bool(true)));
        assert_eq!(m.get(&11), Some(&Value::Vec3([0.25, 0.5, 0.75])));
        assert_eq!(m.get(&12), Some(&Value::Vec3([0.5, 0.5, 0.5])));
        assert_eq!(m.get(&17), Some(&Value::Float(128.0)));
        assert_eq!(m.get(&23), Some(&Value::BlockState(1)));
    }

    #[test]
    fn decodes_the_brightness_override() {
        let m = decode_block_display(&[0x10, 0x01, 0xF0, 0x81, 0xC0, 0x07, 0xFF]).unwrap();
        assert_eq!(m.get(&16), Some(&Value::Int(15_728_880)));
        let mut e = TrackedEntity::new(1, block_display_type(), Vector3::new(0.0, 0.0, 0.0));
        assert_eq!(e.light(), None);
        apply(&mut e, &m);
        assert_eq!(e.light(), Some((15, 15)));
        apply(&mut e, &decode_block_display(&[0x10, 0x01, 0x40, 0xFF]).unwrap());
        assert_eq!(e.light(), Some((4, 0)));
        assert!(decode_block_display(&[0x10, 0x03, 0, 0, 0, 0, 0xFF]).is_err()); // brightness as float
    }

    #[test]
    fn finds_the_profile_entry_of_the_plugins_skin_packet() {
        let mut bytes: Vec<u8> = vec![0x11, 0x29, 0x00, 0x01, 0x05];
        bytes.extend_from_slice(b"Notch");
        bytes.push(0x01);
        bytes.extend_from_slice(&[0, 0, 0, 1, 0, 0, 0, 2, 0, 0, 0, 0, 0, 0, 0, 3]);
        bytes.extend_from_slice(&[0x01, 0x08]);
        bytes.extend_from_slice(b"textures");
        bytes.push(0x14);
        bytes.extend_from_slice(b"eyJ0ZXh0dXJlcyI6e319");
        bytes.extend_from_slice(&[0x00, 0x00, 0x00, 0x00, 0x00, 0x13, 0x06, 0x00, 0xFF]);
        match scan_mannequin_profile(&bytes) {
            ProfileScan::Found(v) => assert_eq!(v.len(), 61), // 1 + 7 + 17 + 1 + 9 + 21 + 1 + 4
            other => panic!("{other:?}"),
        }
        // the server's own default mannequin metadata (empty profile) is found too
        // (full = false, no name, no UUID, no properties, four empty patches: 8 bytes)
        let empty = [0x11, 0x29, 0, 0, 0, 0, 0, 0, 0, 0, 0xFF];
        assert!(matches!(scan_mannequin_profile(&empty), ProfileScan::Found(_)));
        assert_eq!(scan_mannequin_profile(&[0x00, 0x00, 0x00, 0xFF]), ProfileScan::Absent);
        assert!(matches!(scan_mannequin_profile(&[0x11, 0x29, 0x00]), ProfileScan::Unknown(_)));
    }

    /// The golden quad bytes of the plugin (`wire.rs`, `golden_quad_metadata`).
    #[test]
    fn decodes_the_golden_quad_bytes_of_the_plugin() {
        let bytes: Vec<u8> = vec![
            0x05, 0x08, 0x01, //
            0x0B, 0x27, 0x3F, 0x80, 0, 0, 0x3F, 0x00, 0, 0, 0xC0, 0x00, 0, 0, //
            0x0C, 0x27, 0x41, 0x00, 0, 0, 0x40, 0x80, 0, 0, 0x3F, 0x80, 0, 0, //
            0x0D, 0x28, 0, 0, 0, 0, 0x3F, 0x80, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, //
            0x10, 0x01, 0xC0, 0x80, 0xC0, 0x07, //
            0x11, 0x03, 0x43, 0, 0, 0, //
            0x17, 0x05, 0x08, 0x00, 0x01, 0x20, //
            0x19, 0x01, 0x9E, 0xA5, 0xB1, 0xA1, 0x0B, //
            0xFF,
        ];
        let m = decode_display(&bytes, DisplayKind::Text).unwrap();
        assert_eq!(m.get(&13), Some(&Value::Quat([0.0, 1.0, 0.0, 0.0])));
        assert_eq!(m.get(&23), Some(&Value::Text(vec![0x08, 0x00, 0x01, 0x20])));
        assert_eq!(m.get(&25), Some(&Value::Int(i32::from_ne_bytes(0xB42C_529Eu32.to_ne_bytes()))));
        // the same bytes are not a block display (index 23 is a block state there)
        assert!(decode_block_display(&bytes).is_err());
        let mut e = TrackedEntity::new(1, text_display_type(), Vector3::new(10.0, 64.0, 20.0));
        apply(&mut e, &m);
        // R_y(180), scale (8, 4): a 1 x 1 rectangle facing north; lower-left = pos + t + R(-0.4, 0, 0)
        let (ll, right, up, n) = e.quad_rect();
        let close = |a: [f64; 3], b: [f64; 3]| a.iter().zip(b).all(|(x, y)| (x - y).abs() < 1e-5);
        assert!(close(ll, [10.0 + 1.0 + 0.4, 64.5, 20.0 - 2.0]), "{ll:?}");
        assert!(close(right, [-1.0, 0.0, 0.0]) && close(up, [0.0, 1.0, 0.0]) && close(n, [0.0, 0.0, -1.0]));
    }

    /// The plugin's own item display metadata (a head with a profile) decodes strictly.
    #[test]
    fn decodes_the_item_display_metadata_of_the_plugin() {
        use wiaj_core::preview::content::Profile;
        use wiaj_core::preview::item_wire::{component, item_stack, profile_component};
        use wiaj_core::preview::wire::{ItemSpec, item_metadata};
        let id = wiaj_core::preview::item_ids::item_id("player_head").unwrap();
        let profile = profile_component(&Profile { name: Some("Alex".into()), id: None, properties: vec![] }).unwrap();
        let stack = item_stack(id, &[(component::PROFILE, profile)]);
        let bytes = item_metadata(&ItemSpec {
            translation: [0.5, 0.5, 0.5],
            rotation: [0.0, 1.0, 0.0, 0.0],
            scale: [1.0; 3],
            brightness: Some(wiaj_core::preview::wire::Light::new(4, 15)),
            stack: &stack,
            context: 0,
        });
        let m = decode_display(&bytes, DisplayKind::Item).unwrap();
        let mut e = TrackedEntity::new(1, item_display_type(), Vector3::new(0.0, 0.0, 0.0));
        apply(&mut e, &m);
        let item = e.item.clone().unwrap();
        assert_eq!((item.count, i64::from(item.id)), (1, i64::from(id)));
        assert_eq!(crate::items::profile_text(item.component(73).unwrap()).as_deref(), Some("Alex"));
        assert_eq!(e.item_context, Some(0));
        assert_eq!(e.light(), Some((4, 15)));
        // the same bytes are not a text display (index 23 is a component there)
        assert!(decode_display(&bytes, DisplayKind::Text).is_err());
    }

    #[test]
    fn rejects_wrong_serializers_unknown_indices_and_missing_terminator() {
        assert!(decode_block_display(&[0x17, 0x01, 0x01, 0xFF]).is_err()); // block state as int
        assert!(decode_block_display(&[0x63, 0x01, 0x01, 0xFF]).is_err()); // index 99
        assert!(decode_block_display(&[0x17, 0x0E, 0x01]).is_err()); // no terminator
        assert!(decode_block_display(&[0x17, 0x0E, 0x01, 0xFF, 0x00]).is_err()); // trailing byte
        assert!(decode_block_display(&[0xFF]).unwrap().is_empty());
    }
}
