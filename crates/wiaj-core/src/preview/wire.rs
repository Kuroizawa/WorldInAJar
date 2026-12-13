//! Wire bytes of the virtual block displays: the *Add Entity* fields and the raw *Set Entity
//! Data* metadata (Plan 09 B2). Pure functions with golden-byte tests; the plugin only forwards
//! them to `JavaPlayer::send_packet`.
//!
//! One wrong index or serializer id disconnects the client, so every constant below cites the
//! source of the **running** server (Pumpkin `0.3.0+26.4-26.70`, protocol 778; unchanged from 777):
//!
//! | Constant | Value | Source |
//! |---|---|---|
//! | [`R_BLOCK_DISPLAY`] | 15 | `pumpkin-data/src/generated/entity_type.rs:1401` (`BLOCK_DISPLAY`, `id: 15`) |
//! | [`ty::BYTE`] | 0 | `pumpkin-data/src/generated/meta_data_type.rs:11` |
//! | [`ty::BOOLEAN`] | 8 | `meta_data_type.rs:10` |
//! | [`ty::FLOAT`] | 3 | `meta_data_type.rs:22` |
//! | [`ty::BLOCK_STATE`] | 14 | `meta_data_type.rs:9` |
//! | [`ty::VECTOR3`] | 39 | `meta_data_type.rs:45` |
//! | [`index::NO_GRAVITY`] | 5 (boolean) | `pumpkin-data/src/generated/tracked_data.rs:3952` (`block_display::DATA_NO_GRAVITY`) |
//! | [`index::TRANSLATION`] | 11 (vector3) | `tracked_data.rs:4000` |
//! | [`index::SCALE`] | 12 (vector3) | `tracked_data.rs:3968` |
//! | [`index::VIEW_RANGE`] | 17 (float) | `tracked_data.rs:4004` |
//! | [`index::BLOCK_STATE`] | 23 (block_state) | `tracked_data.rs:3924` |
//! | [`index::BRIGHTNESS`] | 16 (int) | `tracked_data.rs:3928-3931` (`block_display::DATA_BRIGHTNESS_OVERRIDE_ID`) |
//! | [`ty::INT`] | 1 | `meta_data_type.rs:25` |
//!
//! The brightness override is the vanilla packed light `block << 4 | sky << 20`
//! (`net.minecraft.util.LightCoordsUtil.pack(int, int)` of the 26.x server, which
//! `net.minecraft.util.Brightness.pack()` calls; `-1` = no override, the client then lights the
//! display from the light at its own position). Pumpkin writes the same field as a `VarInt`
//! (`pumpkin-core/src/entity/decoration/display.rs:229-235`, `MetadataSerializer for i32` at
//! `entity_metadata.rs:262-273`).
//!
//! The entry format (`u8 index`, `VarInt type id`, value, ..., `0xFF`) and the value encodings
//! (booleans one byte, floats big-endian, `Vector3<f32>` three floats, block state a `VarInt`)
//! are written by `pumpkin-protocol/src/java/client/play/entity_metadata.rs` (`Metadata::write`
//! `:119-170`, `bool` `:212`, `f32` `:332`, `Vector3<f32>` `:419-427`). The host copies the bytes of
//! `CSetEntityMetadata` verbatim after the entity id
//! (`pumpkin-wasm-host/src/generated_packets.rs:387-392` at 0.3.0).

/// `CSpawnEntity.r_type` of a `block_display` (protocol id, **not** the WIT enum index).
pub const R_BLOCK_DISPLAY: i32 = 15;
/// `CSpawnEntity.r_type` of a `text_display` (`pumpkin-data/src/generated/entity_type.rs`,
/// `TEXT_DISPLAY`, `id: 137`; plan 18: fluid quads and sign text).
pub const R_TEXT_DISPLAY: i32 = 137;
/// `CSpawnEntity.r_type` of an `item_display` (`entity_type.rs`, `ITEM_DISPLAY`, `id: 75`).
pub const R_ITEM_DISPLAY: i32 = 75;

/// Plan 10 C3: the skin of a mannequin mirror is sent per viewer as a *Set Entity Data* packet for
/// the mirror's **real** entity id. Every constant and layout below is the one the running server
/// writes for any mannequin that carries a profile (Pumpkin `0.3.0+26.4-26.70`, protocol 778):
///
/// | Fact | Value | Source |
/// |---|---|---|
/// | entity type id | 86 (was 84 at 26.3) | `pumpkin-data/src/generated/entity_type.rs:7252-7253` |
/// | profile index | 17 (`mannequin::DATA_PROFILE`) | `pumpkin-data/src/generated/tracked_data.rs:11749-11750` |
/// | profile serializer | 41 (`RESOLVABLE_PROFILE`) | `pumpkin-data/src/generated/meta_data_type.rs:41` |
/// | description index | 19 (`mannequin::DATA_DESCRIPTION`, optional component = 6) | `tracked_data.rs:11709-11710`, `meta_data_type.rs:30` |
/// | entry framing | `u8 index`, `VarInt type`, value | `pumpkin-protocol/.../play/entity_metadata.rs:119-135` |
/// | value codec | `ProfileImpl::serialize` (`MetadataSerializer for ProfileImpl`) | `entity_metadata.rs:517-526`, `pumpkin-protocol/src/codec/data_component.rs:2915-2970` |
/// | partial-profile golden (test "the wire form vanilla expects") | `0, 1 len name, 0, 1, 8 "textures", len value, 0, 0,0,0,0` | `data_component.rs:3649-3680` |
/// | no description | `Option<TextComponent>::None` = one `0x00` byte | `entity_metadata.rs:377-391` |
/// | the server never re-sends index 17 on its own | set once in `init_data_tracker` | `entity/decoration/mannequin.rs:154-171` |
///
/// Indices and type ids do not depend on the protocol version
/// (`TrackedId::get` / `MetaDataType::id` ignore it).
pub const R_MANNEQUIN: i32 = 86;

/// Serializer type ids (`meta_data_type.rs`).
pub mod ty {
    /// Optional text component: one `0x00` byte when absent.
    pub const OPTIONAL_COMPONENT: i32 = 6;
    /// `ResolvableProfile` (`meta_data_type.rs:41`).
    pub const RESOLVABLE_PROFILE: i32 = 41;
    /// 1 byte.
    pub const BYTE: i32 = 0;
    /// `VarInt`.
    pub const INT: i32 = 1;
    /// `f32` big-endian.
    pub const FLOAT: i32 = 3;
    /// 1 byte, 0 or 1.
    pub const BOOLEAN: i32 = 8;
    /// `VarInt` global block-state id.
    pub const BLOCK_STATE: i32 = 14;
    /// 3 x `f32` big-endian.
    pub const VECTOR3: i32 = 39;
    /// Text component: the network NBT tag (type byte, payload, no name)
    /// (`meta_data_type.rs`, `COMPONENT`; `entity_metadata.rs`, `impl MetadataSerializer for
    /// TextComponent` -> `TextComponent::encode_for_version` -> `NbtTag::serialize`).
    pub const COMPONENT: i32 = 5;
    /// Item stack (`meta_data_type.rs`, `ITEM_STACK`).
    pub const ITEM_STACK: i32 = 7;
    /// 4 x `f32` big-endian, `x, y, z, w` (`meta_data_type.rs`, `QUATERNION`;
    /// `impl MetadataSerializer for [f32; 4]`).
    pub const QUATERNION: i32 = 40;
}

/// Metadata indices of a `block_display` (`tracked_data.rs`, module `block_display`).
pub mod index {
    /// Entity base: no gravity (boolean).
    pub const NO_GRAVITY: u8 = 5;
    /// Display: translation (vector3, default `0,0,0`).
    pub const TRANSLATION: u8 = 11;
    /// Display: scale (vector3, default `1,1,1`).
    pub const SCALE: u8 = 12;
    /// Display: brightness override (int, default `-1` = none), see [`pack_brightness`].
    pub const BRIGHTNESS: u8 = 16;
    /// Display: view range multiplier (float, default `1.0`).
    pub const VIEW_RANGE: u8 = 17;
    /// Block display: block state (block_state).
    pub const BLOCK_STATE: u8 = 23;
    /// Display: left rotation (quaternion, default identity) (`tracked_data.rs`, module
    /// `text_display`, `DATA_LEFT_ROTATION_ID`, the same for every display).
    pub const LEFT_ROTATION: u8 = 13;
    /// Text display: text (component) (`text_display::DATA_TEXT_ID`).
    pub const TEXT: u8 = 23;
    /// Text display: line width (int, default 200) (`DATA_LINE_WIDTH_ID`).
    pub const LINE_WIDTH: u8 = 24;
    /// Text display: background colour (int ARGB, default `0x40000000`)
    /// (`DATA_BACKGROUND_COLOR_ID`).
    pub const BACKGROUND: u8 = 25;
    /// Text display: text opacity (byte, default -1) (`DATA_TEXT_OPACITY_ID`).
    pub const TEXT_OPACITY: u8 = 26;
    /// Text display: style flags (byte: 1 shadow, 2 see-through, 4 default background, 8-16
    /// alignment; default 0) (`DATA_STYLE_FLAGS_ID`).
    pub const STYLE_FLAGS: u8 = 27;
    /// Item display: item (item stack) (`item_display::DATA_ITEM_STACK_ID`).
    pub const ITEM: u8 = 23;
    /// Item display: display context (byte) (`item_display::DATA_ITEM_DISPLAY_ID`).
    pub const ITEM_CONTEXT: u8 = 24;
}

/// Metadata indices of a `mannequin` (`tracked_data.rs`, module `mannequin`).
pub mod mannequin {
    /// Description label under the name (optional component, default "Mannequin").
    pub const DESCRIPTION: u8 = 19;
    /// Skin profile (`resolvable_profile`).
    pub const PROFILE: u8 = 17;
}

/// View range of every display (`NVF:132`): render distance is `128 * 64` blocks scaled by the
/// client's entity-distance setting, so a miniature never disappears with distance.
pub const VIEW_RANGE: f32 = 128.0;

/// High half of the deterministic UUID of virtual entities (`"WIAJVIRT"` in ASCII).
pub const UUID_HIGH: u64 = 0x5749_414A_5649_5254;

/// Builder of the raw metadata of `CSetEntityMetadata` (entries then the terminating `0xFF`).
#[derive(Clone, Debug, Default)]
pub struct MetaWriter(Vec<u8>);

impl MetaWriter {
    /// Creates an empty writer.
    #[must_use]
    pub fn new() -> Self {
        Self(Vec::with_capacity(48))
    }

    fn varint(&mut self, v: i32) {
        // Two's complement, like the protocol; ids are never negative here.
        let mut v = u32::from_ne_bytes(v.to_ne_bytes());
        loop {
            if v & !0x7F == 0 {
                self.0.push(v.to_le_bytes()[0]);
                return;
            }
            self.0.push((v.to_le_bytes()[0] & 0x7F) | 0x80);
            v >>= 7;
        }
    }

    fn head(&mut self, index: u8, type_id: i32) {
        self.0.push(index);
        self.varint(type_id);
    }

    /// Appends a boolean entry.
    #[must_use]
    pub fn boolean(mut self, index: u8, v: bool) -> Self {
        self.head(index, ty::BOOLEAN);
        self.0.push(u8::from(v));
        self
    }

    /// Appends an int (`VarInt`) entry.
    #[must_use]
    pub fn int(mut self, index: u8, v: i32) -> Self {
        self.head(index, ty::INT);
        self.varint(v);
        self
    }

    /// Appends a float entry.
    #[must_use]
    pub fn float(mut self, index: u8, v: f32) -> Self {
        self.head(index, ty::FLOAT);
        self.0.extend_from_slice(&v.to_be_bytes());
        self
    }

    /// Appends a block-state entry.
    #[must_use]
    pub fn block_state(mut self, index: u8, state: u16) -> Self {
        self.head(index, ty::BLOCK_STATE);
        self.varint(i32::from(state));
        self
    }

    /// Appends a vector3 entry.
    #[must_use]
    pub fn vector3(mut self, index: u8, v: [f32; 3]) -> Self {
        self.head(index, ty::VECTOR3);
        for c in v {
            self.0.extend_from_slice(&c.to_be_bytes());
        }
        self
    }

    /// Appends a quaternion entry (`x, y, z, w`).
    #[must_use]
    pub fn quaternion(mut self, index: u8, q: [f32; 4]) -> Self {
        self.head(index, ty::QUATERNION);
        for c in q {
            self.0.extend_from_slice(&c.to_be_bytes());
        }
        self
    }

    /// Appends a byte entry.
    #[must_use]
    pub fn byte(mut self, index: u8, v: u8) -> Self {
        self.head(index, ty::BYTE);
        self.0.push(v);
        self
    }

    /// Appends a text-component entry from its network NBT bytes (see [`nbt_string_tag`]).
    #[must_use]
    pub fn component(mut self, index: u8, nbt: &[u8]) -> Self {
        self.head(index, ty::COMPONENT);
        self.0.extend_from_slice(nbt);
        self
    }

    /// Appends an item-stack entry from its encoded value (`item_wire::item_stack`).
    #[must_use]
    pub fn item_stack(mut self, index: u8, stack: &[u8]) -> Self {
        self.head(index, ty::ITEM_STACK);
        self.0.extend_from_slice(stack);
        self
    }

    /// Appends an absent optional-component entry (a single `0x00` value byte).
    #[must_use]
    pub fn no_component(mut self, index: u8) -> Self {
        self.head(index, ty::OPTIONAL_COMPONENT);
        self.0.push(0);
        self
    }

    /// Appends a resolvable-profile entry built from `profile` (see [`ProfileSpec`]).
    #[must_use]
    pub fn profile(mut self, index: u8, profile: &ProfileSpec<'_>) -> Self {
        self.head(index, ty::RESOLVABLE_PROFILE);
        profile.write(&mut self);
        self
    }

    fn string(&mut self, s: &str) {
        // Lengths are bounded by the caller (`ProfileSpec::new`), so the cast cannot truncate.
        self.varint(i32::try_from(s.len()).unwrap_or(0));
        self.0.extend_from_slice(s.as_bytes());
    }

    fn flag(&mut self, v: bool) {
        self.0.push(u8::from(v));
    }

    /// Terminates the buffer with `0xFF` and returns the bytes.
    #[must_use]
    pub fn finish(mut self) -> Vec<u8> {
        self.0.push(0xFF);
        self.0
    }
}

/// Longest profile name vanilla accepts (`stringUtf8(16)`); a longer name is omitted.
pub const MAX_PROFILE_NAME: usize = 16;
/// Longest texture value / signature the plugin forwards (`stringUtf8(32767)` bound).
pub const MAX_PROFILE_STRING: usize = 32_000;

/// The profile of a mirrored player: name, UUID and the single `textures` property (value and
/// optional signature as returned by `Player::get_skin`).
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct ProfileSpec<'a> {
    name: Option<&'a str>,
    uuid: (u64, u64),
    value: &'a str,
    signature: Option<&'a str>,
}

impl<'a> ProfileSpec<'a> {
    /// Builds a profile; `None` when the texture is empty or too long for the wire (the caller
    /// then sends no skin, never a malformed packet). A name longer than [`MAX_PROFILE_NAME`]
    /// bytes is left out (the profile stays valid: the textures carry the skin).
    #[must_use]
    pub fn new(name: &'a str, uuid: (u64, u64), value: &'a str, signature: Option<&'a str>) -> Option<Self> {
        if value.is_empty() || value.len() > MAX_PROFILE_STRING {
            return None;
        }
        let signature = signature.filter(|s| !s.is_empty() && s.len() <= MAX_PROFILE_STRING);
        let name = (!name.is_empty() && name.len() <= MAX_PROFILE_NAME).then_some(name);
        Some(Self {
            name,
            uuid,
            value,
            signature,
        })
    }

    /// Wire form: the partial profile of `ProfileImpl::serialize` (`data_component.rs:2915`):
    /// `false`, optional name, optional UUID (16 bytes big-endian), property count, the properties
    /// (`name`, `value`, optional signature), then the four absent skin-patch options.
    fn write(&self, w: &mut MetaWriter) {
        w.flag(false);
        match self.name {
            Some(n) => {
                w.flag(true);
                w.string(n);
            }
            None => w.flag(false),
        }
        w.flag(true);
        w.0.extend_from_slice(&self.uuid.0.to_be_bytes());
        w.0.extend_from_slice(&self.uuid.1.to_be_bytes());
        w.varint(1);
        w.string("textures");
        w.string(self.value);
        match self.signature {
            Some(sig) => {
                w.flag(true);
                w.string(sig);
            }
            None => w.flag(false),
        }
        for _ in 0..4 {
            w.flag(false); // texture, cape, elytra, model
        }
    }
}

/// Metadata of the per-viewer skin packet of a mannequin mirror: the profile (index 17) and "no
/// description label" (index 19, the default "Mannequin" caption would hang under the name).
#[must_use]
pub fn mannequin_skin_metadata(profile: &ProfileSpec<'_>) -> Vec<u8> {
    MetaWriter::new()
        .profile(mannequin::PROFILE, profile)
        .no_component(mannequin::DESCRIPTION)
        .finish()
}

/// Metadata of the per-viewer label packet of a mannequin without a skin to send: only "no
/// description label" (index 19). The host has no call to hide the description (its only path is
/// the `hide_description` NBT key read when an entity is loaded or merged with `/data`).
#[must_use]
pub fn mannequin_label_metadata() -> Vec<u8> {
    MetaWriter::new().no_component(mannequin::DESCRIPTION).finish()
}

/// A light level pair for the brightness override of a display (each `0..=15`).
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash, Default)]
pub struct Light {
    /// Block light (`0..=15`).
    pub block: u8,
    /// Sky light (`0..=15`); the client still applies the time of day and the weather to it.
    pub sky: u8,
}

impl Light {
    /// Full light (`15, 15`).
    pub const FULL: Self = Self { block: 15, sky: 15 };

    /// Both levels clamped to `0..=15`.
    #[must_use]
    pub const fn new(block: u8, sky: u8) -> Self {
        Self {
            block: if block > 15 { 15 } else { block },
            sky: if sky > 15 { 15 } else { sky },
        }
    }

    /// The vanilla packed value `block << 4 | sky << 20` of this pair.
    #[must_use]
    pub const fn packed(self) -> i32 {
        pack_brightness(self.block, self.sky)
    }

    /// Component-wise maximum.
    #[must_use]
    pub fn max(self, other: Self) -> Self {
        Self::new(self.block.max(other.block), self.sky.max(other.sky))
    }

    /// The block component raised to at least `floor`.
    #[must_use]
    pub fn with_block_floor(self, floor: u8) -> Self {
        Self::new(self.block.max(floor), self.sky)
    }

    /// One byte: `block | sky << 4` (storage form).
    #[must_use]
    pub const fn to_byte(self) -> u8 {
        (self.block & 15) | ((self.sky & 15) << 4)
    }

    /// Inverse of [`Light::to_byte`].
    #[must_use]
    pub const fn from_byte(b: u8) -> Self {
        Self {
            block: b & 15,
            sky: b >> 4,
        }
    }
}

/// Vanilla `LightCoordsUtil.pack(block, sky)` = `block << 4 | sky << 20`; levels above 15 are
/// clamped (the client masks them with `& 15` anyway).
#[must_use]
pub const fn pack_brightness(block: u8, sky: u8) -> i32 {
    let b = if block > 15 { 15 } else { block } as i32;
    let s = if sky > 15 { 15 } else { sky } as i32;
    (b << 4) | (s << 20)
}

/// Metadata of an in-place brightness change (light-only update of a display).
#[must_use]
pub fn brightness_metadata(light: Light) -> Vec<u8> {
    MetaWriter::new().int(index::BRIGHTNESS, light.packed()).finish()
}

/// One miniature (or portal) block display.
#[derive(Copy, Clone, Debug, PartialEq)]
pub struct BlockDisplaySpec {
    /// Entity position (all blocks of a jar share it; see `exterior_origin`).
    pub pos: [f64; 3],
    /// Runtime block state id.
    pub state: u16,
    /// Translation relative to `pos`.
    pub translation: [f32; 3],
    /// Scale.
    pub scale: [f32; 3],
    /// Brightness override (Plan 17); `None` = the client's light at `pos` (Java behaviour).
    pub brightness: Option<Light>,
    /// Left rotation `x, y, z, w` (plan 19: the quarter turn of a turned jar; identity is not
    /// sent).
    pub rotation: [f32; 4],
}

/// Fields of the *Add Entity* packet (`CSpawnEntity` of the plugin API).
#[derive(Clone, Debug, PartialEq)]
pub struct SpawnFields {
    /// Entity id.
    pub entity_id: i32,
    /// `(high, low)` UUID halves.
    pub uuid: (u64, u64),
    /// Protocol entity type id.
    pub r_type: i32,
    /// Position.
    pub position: [f64; 3],
    /// JSON `[f64; 3]` velocity (a malformed string drops the whole packet on the host).
    pub velocity: &'static str,
    /// Pitch angle byte.
    pub pitch: u8,
    /// Yaw angle byte.
    pub yaw: u8,
    /// Head yaw angle byte.
    pub head_yaw: u8,
    /// Object data.
    pub data: i32,
}

/// Deterministic UUID of virtual entity `id`.
#[must_use]
pub fn entity_uuid(id: i32) -> (u64, u64) {
    (UUID_HIGH, u64::from(u32::from_ne_bytes(id.to_ne_bytes())))
}

/// The *Add Entity* fields of a block display with id `id` at `pos`.
#[must_use]
pub fn block_display_spawn(id: i32, pos: [f64; 3]) -> SpawnFields {
    SpawnFields {
        entity_id: id,
        uuid: entity_uuid(id),
        r_type: R_BLOCK_DISPLAY,
        position: pos,
        velocity: "[0.0,0.0,0.0]",
        pitch: 0,
        yaw: 0,
        head_yaw: 0,
        data: 0,
    }
}

/// Initial metadata of a block display: **only** fields that differ from the vanilla defaults.
///
/// Java sends every synched field (`packAll`); the visible result is identical. Compared with the
/// defaults (spec04 §10.2): no gravity `true` (default `false`) is sent, translation only when it
/// is not `0,0,0`, scale only when it is not `1,1,1`, the brightness override when the spec has
/// one (Plan 17; Java never sent it), view range `128` (default `1`), block state always.
/// Left/right rotation (identity), billboard (fixed), interpolation durations (0), shadow radius
/// (0), width/height (0) and glow colour (-1) are defaults.
#[must_use]
pub fn block_display_metadata(spec: &BlockDisplaySpec) -> Vec<u8> {
    let mut w = MetaWriter::new().boolean(index::NO_GRAVITY, true);
    if spec.translation != [0.0; 3] {
        w = w.vector3(index::TRANSLATION, spec.translation);
    }
    if spec.scale != [1.0; 3] {
        w = w.vector3(index::SCALE, spec.scale);
    }
    if spec.rotation != [0.0, 0.0, 0.0, 1.0] {
        w = w.quaternion(index::LEFT_ROTATION, spec.rotation);
    }
    if let Some(light) = spec.brightness {
        w = w.int(index::BRIGHTNESS, light.packed());
    }
    w.float(index::VIEW_RANGE, VIEW_RANGE)
        .block_state(index::BLOCK_STATE, spec.state)
        .finish()
}

/// Metadata of an in-place block change: only the block state.
#[must_use]
pub fn block_state_metadata(state: u16) -> Vec<u8> {
    MetaWriter::new().block_state(index::BLOCK_STATE, state).finish()
}

/// Metadata of an in-place change of a display's block and light (Plan 17): the brightness
/// override when there is one, then the block state. A light-only change is sent the same way
/// (the state entry is a few bytes and keeps one code path).
#[must_use]
pub fn block_change_metadata(state: u16, light: Option<Light>) -> Vec<u8> {
    let mut w = MetaWriter::new();
    if let Some(l) = light {
        w = w.int(index::BRIGHTNESS, l.packed());
    }
    w.block_state(index::BLOCK_STATE, state).finish()
}

/// The network NBT of a plain text component: a string tag (`0x08`, `u16` length, modified
/// UTF-8). `None` when the text is too long for one tag or holds a NUL or a character outside the
/// basic plane (their modified UTF-8 differs from UTF-8; the caller falls back to a compound).
#[must_use]
pub fn nbt_string_tag(text: &str) -> Option<Vec<u8>> {
    if text.chars().any(|c| c == '\0' || u32::from(c) > 0xFFFF) {
        return None;
    }
    let len = u16::try_from(text.len()).ok()?;
    let mut v = Vec::with_capacity(text.len().saturating_add(3));
    v.push(0x08);
    v.extend_from_slice(&len.to_be_bytes());
    v.extend_from_slice(text.as_bytes());
    Some(v)
}

/// The text of a fluid quad: one space (width 4 in the default font), so the background is a
/// rectangle of known size (plan 18 §3.3).
pub const QUAD_TEXT: [u8; 4] = [0x08, 0x00, 0x01, 0x20];

/// One fluid quad: a text display showing only its background rectangle.
#[derive(Copy, Clone, Debug, PartialEq)]
pub struct QuadSpec {
    /// Entity position.
    pub pos: [f64; 3],
    /// Translation relative to `pos`.
    pub translation: [f32; 3],
    /// Left rotation `x, y, z, w`.
    pub rotation: [f32; 4],
    /// Scale.
    pub scale: [f32; 3],
    /// Background colour, ARGB.
    pub argb: u32,
    /// Brightness override.
    pub brightness: Option<Light>,
}

/// The *Add Entity* fields of a display of protocol type `r_type` with id `id` at `pos`.
#[must_use]
pub fn display_spawn(id: i32, r_type: i32, pos: [f64; 3]) -> SpawnFields {
    SpawnFields {
        r_type,
        ..block_display_spawn(id, pos)
    }
}

/// `argb` as the signed int of the wire.
const fn argb_int(argb: u32) -> i32 {
    i32::from_ne_bytes(argb.to_ne_bytes())
}

/// Initial metadata of a fluid quad: no gravity, translation, scale, left rotation (when not
/// identity), the brightness override, view range, the text [`QUAD_TEXT`] and the background
/// colour. Style flags stay 0 (no shadow, not see-through, no default background), billboard
/// stays fixed, line width and opacity keep their defaults.
#[must_use]
pub fn quad_metadata(spec: &QuadSpec) -> Vec<u8> {
    let mut w = MetaWriter::new()
        .boolean(index::NO_GRAVITY, true)
        .vector3(index::TRANSLATION, spec.translation)
        .vector3(index::SCALE, spec.scale);
    if spec.rotation != [0.0, 0.0, 0.0, 1.0] {
        w = w.quaternion(index::LEFT_ROTATION, spec.rotation);
    }
    if let Some(light) = spec.brightness {
        w = w.int(index::BRIGHTNESS, light.packed());
    }
    w.float(index::VIEW_RANGE, VIEW_RANGE)
        .component(index::TEXT, &QUAD_TEXT)
        .int(index::BACKGROUND, argb_int(spec.argb))
        .finish()
}

/// Metadata of an in-place change of a quad's colour and light.
#[must_use]
pub fn quad_change_metadata(argb: u32, light: Option<Light>) -> Vec<u8> {
    let mut w = MetaWriter::new();
    if let Some(l) = light {
        w = w.int(index::BRIGHTNESS, l.packed());
    }
    w.int(index::BACKGROUND, argb_int(argb)).finish()
}

/// A text display showing a content's text (plan 18 §3.6.2: sign text).
#[derive(Copy, Clone, Debug, PartialEq)]
pub struct TextSpec<'a> {
    /// Translation relative to the entity position.
    pub translation: [f32; 3],
    /// Left rotation `x, y, z, w`.
    pub rotation: [f32; 4],
    /// Scale.
    pub scale: [f32; 3],
    /// Brightness override.
    pub brightness: Option<Light>,
    /// The text component (network NBT).
    pub component: &'a [u8],
    /// Line width in pixels (no wrapping below it).
    pub line_width: i32,
}

/// Initial metadata of a content text display: no gravity, translation, scale, left rotation
/// (when not identity), the brightness override, view range, the text, the line width and a
/// transparent background. Style flags stay 0 (no shadow, not see-through, centred), the text
/// opacity keeps its default (opaque).
#[must_use]
pub fn text_metadata(spec: &TextSpec<'_>) -> Vec<u8> {
    let mut w = MetaWriter::new()
        .boolean(index::NO_GRAVITY, true)
        .vector3(index::TRANSLATION, spec.translation)
        .vector3(index::SCALE, spec.scale);
    if spec.rotation != [0.0, 0.0, 0.0, 1.0] {
        w = w.quaternion(index::LEFT_ROTATION, spec.rotation);
    }
    if let Some(light) = spec.brightness {
        w = w.int(index::BRIGHTNESS, light.packed());
    }
    w.float(index::VIEW_RANGE, VIEW_RANGE)
        .component(index::TEXT, spec.component)
        .int(index::LINE_WIDTH, spec.line_width)
        .int(index::BACKGROUND, 0)
        .finish()
}

/// Metadata of an in-place change of a content text display's text and light.
#[must_use]
pub fn text_change_metadata(component: &[u8], light: Option<Light>) -> Vec<u8> {
    let mut w = MetaWriter::new();
    if let Some(l) = light {
        w = w.int(index::BRIGHTNESS, l.packed());
    }
    w.component(index::TEXT, component).finish()
}

/// An item display showing a content's item (plan 18 §3.6.2: heads, banners, pots, campfire
/// items, the lectern's book).
#[derive(Copy, Clone, Debug, PartialEq)]
pub struct ItemSpec<'a> {
    /// Translation relative to the entity position.
    pub translation: [f32; 3],
    /// Left rotation `x, y, z, w`.
    pub rotation: [f32; 4],
    /// Scale.
    pub scale: [f32; 3],
    /// Brightness override.
    pub brightness: Option<Light>,
    /// The item stack value (`item_wire::item_stack`).
    pub stack: &'a [u8],
    /// `ItemDisplayContext` ordinal.
    pub context: u8,
}

/// Initial metadata of a content item display: no gravity, translation, scale, left rotation
/// (when not identity), the brightness override, view range, the item and its display context.
#[must_use]
pub fn item_metadata(spec: &ItemSpec<'_>) -> Vec<u8> {
    let mut w = MetaWriter::new()
        .boolean(index::NO_GRAVITY, true)
        .vector3(index::TRANSLATION, spec.translation)
        .vector3(index::SCALE, spec.scale);
    if spec.rotation != [0.0, 0.0, 0.0, 1.0] {
        w = w.quaternion(index::LEFT_ROTATION, spec.rotation);
    }
    if let Some(light) = spec.brightness {
        w = w.int(index::BRIGHTNESS, light.packed());
    }
    w.float(index::VIEW_RANGE, VIEW_RANGE)
        .item_stack(index::ITEM, spec.stack)
        .byte(index::ITEM_CONTEXT, spec.context)
        .finish()
}

/// Metadata of an in-place change of a content item display's item and light.
#[must_use]
pub fn item_change_metadata(stack: &[u8], light: Option<Light>) -> Vec<u8> {
    let mut w = MetaWriter::new();
    if let Some(l) = light {
        w = w.int(index::BRIGHTNESS, l.packed());
    }
    w.item_stack(index::ITEM, stack).finish()
}

/// Metadata of an in-place translation change (the portal face flipping sides).
#[must_use]
pub fn translation_metadata(translation: [f32; 3]) -> Vec<u8> {
    MetaWriter::new().vector3(index::TRANSLATION, translation).finish()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Hand-computed bytes of one block display: stone (state 1) at translation
    /// `(0.25, 0.5, 0.75)` and scale `0.5`.
    ///
    /// `05 08 01` no gravity; `0B 27 3E800000 3F000000 3F400000` translation;
    /// `0C 27 3F000000 x3` scale; `11 03 43000000` view range 128.0; `17 0E 01` block state 1; `FF`.
    /// Hand-computed bytes of a sign text display: translation (0.5, 0, 0), identity rotation,
    /// scale 0.5, light (15, 15), text `" "`, line width 100000.
    ///
    /// `05 08 01`; `0B 27 3F000000 0 0`; `0C 27 3F000000 x3`; brightness `(15 << 4) | (15 << 20)`
    /// = 0x00F000F0 as VarInt `10 01 F0 81 C0 07`; `11 03 43000000`; `17 05 08 0001 20`;
    /// `18 01 A0 8D 06` (100000); `19 01 00`; `FF`.
    #[test]
    fn golden_text_metadata() {
        let spec = TextSpec {
            translation: [0.5, 0.0, 0.0],
            rotation: [0.0, 0.0, 0.0, 1.0],
            scale: [0.5, 0.5, 0.5],
            brightness: Some(Light::new(15, 15)),
            component: &QUAD_TEXT,
            line_width: 100_000,
        };
        let want: Vec<u8> = vec![
            0x05, 0x08, 0x01, //
            0x0B, 0x27, 0x3F, 0x00, 0x00, 0x00, 0, 0, 0, 0, 0, 0, 0, 0, //
            0x0C, 0x27, 0x3F, 0x00, 0x00, 0x00, 0x3F, 0x00, 0x00, 0x00, 0x3F, 0x00, 0x00, 0x00, //
            0x10, 0x01, 0xF0, 0x81, 0xC0, 0x07, //
            0x11, 0x03, 0x43, 0x00, 0x00, 0x00, //
            0x17, 0x05, 0x08, 0x00, 0x01, 0x20, //
            0x18, 0x01, 0xA0, 0x8D, 0x06, //
            0x19, 0x01, 0x00, //
            0xFF,
        ];
        assert_eq!(text_metadata(&spec), want);
        assert_eq!(text_change_metadata(&QUAD_TEXT, None), vec![0x17, 0x05, 0x08, 0x00, 0x01, 0x20, 0xFF]);
    }

    /// Hand-computed bytes of an item display: stone (`01 01 00 00`), translation (0.5, 0, 0),
    /// rotation (0, 1, 0, 0), scale 1, no light override, context FIXED (8).
    ///
    /// `05 08 01`; `0B 27 3F000000 0 0`; `0C 27 3F800000 x3`; `0D 28 0 3F800000 0 0`;
    /// `11 03 43000000`; `17 07 01 01 00 00`; `18 00 08`; `FF`.
    #[test]
    fn golden_item_metadata() {
        let stack = [1u8, 1, 0, 0];
        let spec = ItemSpec {
            translation: [0.5, 0.0, 0.0],
            rotation: [0.0, 1.0, 0.0, 0.0],
            scale: [1.0; 3],
            brightness: None,
            stack: &stack,
            context: 8,
        };
        let want: Vec<u8> = vec![
            0x05, 0x08, 0x01, //
            0x0B, 0x27, 0x3F, 0x00, 0x00, 0x00, 0, 0, 0, 0, 0, 0, 0, 0, //
            0x0C, 0x27, 0x3F, 0x80, 0, 0, 0x3F, 0x80, 0, 0, 0x3F, 0x80, 0, 0, //
            0x0D, 0x28, 0, 0, 0, 0, 0x3F, 0x80, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, //
            0x11, 0x03, 0x43, 0x00, 0x00, 0x00, //
            0x17, 0x07, 0x01, 0x01, 0x00, 0x00, //
            0x18, 0x00, 0x08, //
            0xFF,
        ];
        assert_eq!(item_metadata(&spec), want);
        assert_eq!(item_change_metadata(&stack, Some(Light::new(1, 2))), vec![0x10, 0x01, 0x90, 0x80, 0x80, 0x01, 0x17, 0x07, 1, 1, 0, 0, 0xFF]);
    }

    #[test]
    fn golden_block_display_metadata() {
        let spec = BlockDisplaySpec {
            pos: [10.5, 64.0, 20.5],
            state: 1,
            translation: [0.25, 0.5, 0.75],
            scale: [0.5, 0.5, 0.5],
            brightness: None,
            rotation: [0.0, 0.0, 0.0, 1.0],
        };
        let want: Vec<u8> = vec![
            0x05, 0x08, 0x01, //
            0x0B, 0x27, 0x3E, 0x80, 0x00, 0x00, 0x3F, 0x00, 0x00, 0x00, 0x3F, 0x40, 0x00, 0x00, //
            0x0C, 0x27, 0x3F, 0x00, 0x00, 0x00, 0x3F, 0x00, 0x00, 0x00, 0x3F, 0x00, 0x00, 0x00, //
            0x11, 0x03, 0x43, 0x00, 0x00, 0x00, //
            0x17, 0x0E, 0x01, //
            0xFF,
        ];
        assert_eq!(block_display_metadata(&spec), want);
    }

    /// Plan 19: a miniature block of a jar turned by two quarters carries `R_y(180)` =
    /// `(0, 1, 0, 0)` as its left rotation (`0D 28 ...`), between scale and view range.
    #[test]
    fn golden_turned_block_display_metadata() {
        let spec = BlockDisplaySpec {
            pos: [0.0; 3],
            state: 1,
            translation: [0.0; 3],
            scale: [1.0; 3],
            brightness: None,
            rotation: crate::rotation::Rotation::from_quarter_turns(2).quaternion(),
        };
        let want: Vec<u8> = vec![
            0x05, 0x08, 0x01, //
            0x0D, 0x28, 0x00, 0x00, 0x00, 0x00, 0x3F, 0x80, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, //
            0x11, 0x03, 0x43, 0x00, 0x00, 0x00, //
            0x17, 0x0E, 0x01, //
            0xFF,
        ];
        assert_eq!(block_display_metadata(&spec), want);
    }

    #[test]
    fn defaults_are_omitted() {
        let spec = BlockDisplaySpec {
            pos: [0.0; 3],
            state: 5534, // VarInt 0x9E 0x2B
            translation: [0.0; 3],
            scale: [1.0; 3],
            brightness: None,
            rotation: [0.0, 0.0, 0.0, 1.0],
        };
        assert_eq!(
            block_display_metadata(&spec),
            vec![0x05, 0x08, 0x01, 0x11, 0x03, 0x43, 0, 0, 0, 0x17, 0x0E, 0x9E, 0x2B, 0xFF]
        );
        // With an override: `10 01 <VarInt>` between scale and view range.
        let lit = BlockDisplaySpec {
            brightness: Some(Light::new(4, 0)),
            ..spec
        };
        assert_eq!(
            block_display_metadata(&lit),
            vec![0x05, 0x08, 0x01, 0x10, 0x01, 0x40, 0x11, 0x03, 0x43, 0, 0, 0, 0x17, 0x0E, 0x9E, 0x2B, 0xFF]
        );
        assert_eq!(block_change_metadata(1, Some(Light::FULL)), vec![0x10, 0x01, 0xF0, 0x81, 0xC0, 0x07, 0x17, 0x0E, 0x01, 0xFF]);
        assert_eq!(block_change_metadata(1, None), block_state_metadata(1));
    }

    /// Hand-computed bytes of one water quad: translation `(1, 0.5, -2)`, rotation `R_y(180)`
    /// = `(0, 1, 0, 0)`, scale `(8, 4, 1)`, light (4, 15), colour `B42C529E`.
    ///
    /// `05 08 01`; `0B 27 3F800000 3F000000 C0000000`; `0C 27 41000000 40800000 3F800000`;
    /// `0D 28 00000000 3F800000 00000000 00000000`; `10 01 VarInt(4 << 4 | 15 << 20 = 0xF00040)
    /// = C0 80 C0 07`; `11 03 43000000`; `17 05 08 0001 20`; `19 01 VarInt(0xB42C529E as i32,
    /// negative: 5 bytes) = 9E A5 B1 A1 0B`; `FF`.
    #[test]
    fn golden_quad_metadata() {
        let spec = QuadSpec {
            pos: [0.0; 3],
            translation: [1.0, 0.5, -2.0],
            rotation: [0.0, 1.0, 0.0, 0.0],
            scale: [8.0, 4.0, 1.0],
            argb: 0xB42C_529E,
            brightness: Some(Light::new(4, 15)),
        };
        let want: Vec<u8> = vec![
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
        assert_eq!(quad_metadata(&spec), want);
        // Identity rotation is omitted.
        let plain = QuadSpec { rotation: [0.0, 0.0, 0.0, 1.0], brightness: None, ..spec };
        assert!(!quad_metadata(&plain).windows(2).any(|w| w == [0x0D, 0x28]));
        assert_eq!(quad_change_metadata(0xFF00_0000, None), vec![0x19, 0x01, 0x80, 0x80, 0x80, 0xF8, 0x0F, 0xFF]);
        assert_eq!(display_spawn(7, R_TEXT_DISPLAY, [1.0, 2.0, 3.0]).r_type, 137);
    }

    #[test]
    fn nbt_string_tags() {
        assert_eq!(nbt_string_tag(" "), Some(QUAD_TEXT.to_vec()));
        assert_eq!(nbt_string_tag("ab"), Some(vec![0x08, 0, 2, b'a', b'b']));
        assert_eq!(nbt_string_tag("\u{1F600}"), None);
        assert_eq!(nbt_string_tag("a\0b"), None);
    }

    #[test]
    fn change_and_translation_metadata() {
        assert_eq!(block_state_metadata(1), vec![0x17, 0x0E, 0x01, 0xFF]);
        assert_eq!(block_state_metadata(127), vec![0x17, 0x0E, 0x7F, 0xFF]);
        assert_eq!(block_state_metadata(128), vec![0x17, 0x0E, 0x80, 0x01, 0xFF]);
        assert_eq!(
            translation_metadata([1.0, 0.0, -1.0]),
            vec![0x0B, 0x27, 0x3F, 0x80, 0, 0, 0, 0, 0, 0, 0xBF, 0x80, 0, 0, 0xFF]
        );
    }

    #[test]
    fn spawn_fields_are_deterministic_and_use_the_protocol_type_id() {
        let a = block_display_spawn(2_000_000_005, [1.0, 2.0, 3.0]);
        assert_eq!(a.r_type, 15);
        assert_eq!(a.uuid, (UUID_HIGH, 2_000_000_005));
        assert_eq!(a.velocity, "[0.0,0.0,0.0]");
        assert_eq!(a, block_display_spawn(2_000_000_005, [1.0, 2.0, 3.0]));
        let parsed: [f64; 3] = serde_json::from_str(a.velocity).unwrap();
        assert_eq!(parsed, [0.0; 3]);
        assert_ne!(entity_uuid(1), entity_uuid(2));
    }

    /// Hand-computed bytes of the skin packet of player `Notch` with the (unsigned) texture
    /// `eyJ0ZXh0dXJlcyI6e319` and UUID `00000001-0000-0002-0000-000000000003`.
    ///
    /// `11 29` index 17, serializer 41; `00` partial profile; `01 05 "Notch"` name; `01` + 16 UUID
    /// bytes; `01` one property; `08 "textures"`; `14 "eyJ0ZXh0dXJlcyI6e319"` (20 bytes); `00` no
    /// signature; `00 00 00 00` no texture/cape/elytra/model patch; `13 06 00` index 19, optional
    /// component, absent; `FF`. The profile part equals the pumpkin test
    /// `textured_profile_bytes` (`data_component.rs:3660-3675`) plus the UUID.
    #[test]
    fn golden_mannequin_skin_metadata() {
        let spec = ProfileSpec::new("Notch", (0x0000_0001_0000_0002, 0x0000_0000_0000_0003), "eyJ0ZXh0dXJlcyI6e319", None)
            .unwrap();
        let mut want: Vec<u8> = vec![0x11, 0x29, 0x00, 0x01, 0x05];
        want.extend_from_slice(b"Notch");
        want.push(0x01);
        want.extend_from_slice(&[0, 0, 0, 1, 0, 0, 0, 2, 0, 0, 0, 0, 0, 0, 0, 3]);
        want.extend_from_slice(&[0x01, 0x08]);
        want.extend_from_slice(b"textures");
        want.push(0x14);
        want.extend_from_slice(b"eyJ0ZXh0dXJlcyI6e319");
        want.extend_from_slice(&[0x00, 0x00, 0x00, 0x00, 0x00]);
        want.extend_from_slice(&[0x13, 0x06, 0x00, 0xFF]);
        assert_eq!(mannequin_skin_metadata(&spec), want);
    }

    #[test]
    fn profile_is_signed_and_bounded() {
        let spec = ProfileSpec::new("Alex", (1, 2), "VAL", Some("SIG")).unwrap();
        let bytes = mannequin_skin_metadata(&spec);
        // ... property: name "textures", value "VAL", signature present "SIG".
        let tail: Vec<u8> = vec![0x01, 0x03, b'S', b'I', b'G', 0, 0, 0, 0, 0x13, 0x06, 0x00, 0xFF];
        assert!(bytes.ends_with(&tail), "{bytes:02x?}");
        // A name over 16 bytes is omitted (option byte 0), an empty or oversized texture is refused.
        let long = ProfileSpec::new("ABCDEFGHIJKLMNOPQ", (1, 2), "V", None).unwrap();
        assert_eq!(&mannequin_skin_metadata(&long)[..4], &[0x11, 0x29, 0x00, 0x00]);
        // Without a skin: index 19, optional component (6), absent, end.
        assert_eq!(mannequin_label_metadata(), vec![0x13, 0x06, 0x00, 0xFF]);
        assert!(ProfileSpec::new("A", (1, 2), "", None).is_none());
        let huge = "x".repeat(MAX_PROFILE_STRING + 1);
        assert!(ProfileSpec::new("A", (1, 2), &huge, None).is_none());
        // A texture over 127 bytes needs a two-byte length.
        let v = "y".repeat(200);
        let bytes = mannequin_skin_metadata(&ProfileSpec::new("A", (1, 2), &v, None).unwrap());
        assert!(bytes.windows(2).any(|w| w == [0xC8, 0x01]));
    }

    /// The packed values of vanilla `LightCoordsUtil.pack` (26.x server jar): full bright is
    /// `15728880` (`0x00F000F0`, the constant the client uses for `FULL_BRIGHT`).
    #[test]
    fn brightness_packs_like_vanilla() {
        assert_eq!(pack_brightness(15, 15), 15_728_880);
        assert_eq!(pack_brightness(0, 0), 0);
        assert_eq!(pack_brightness(4, 0), 64);
        assert_eq!(pack_brightness(0, 15), 15 << 20);
        assert_eq!(pack_brightness(7, 3), (7 << 4) | (3 << 20));
        // Over-range levels clamp to 15 instead of spilling into the other component.
        assert_eq!(pack_brightness(200, 99), 15_728_880);
        // Unpack like vanilla `LightCoordsUtil.block` / `.sky`: `(v >> 4) & 15`, `(v >> 20) & 15`.
        for b in 0..=15u8 {
            for s in 0..=15u8 {
                let v = pack_brightness(b, s);
                assert_eq!(((v >> 4) & 15, (v >> 20) & 15), (i32::from(b), i32::from(s)));
                assert!(v >= 0, "never the -1 'no override' value");
                assert_eq!(Light::from_byte(Light::new(b, s).to_byte()), Light::new(b, s));
            }
        }
    }

    /// `10 01 F0 81 C0 07 FF`: index 16, serializer 1 (int), `VarInt(15728880)`, terminator; the
    /// bytes Pumpkin's own `DisplayEntity::set_brightness` writes for the same value.
    #[test]
    fn golden_brightness_metadata() {
        assert_eq!(brightness_metadata(Light::FULL), vec![0x10, 0x01, 0xF0, 0x81, 0xC0, 0x07, 0xFF]);
        assert_eq!(brightness_metadata(Light::new(4, 0)), vec![0x10, 0x01, 0x40, 0xFF]);
        assert_eq!(MetaWriter::new().int(index::BRIGHTNESS, -1).finish(), vec![0x10, 0x01, 0xFF, 0xFF, 0xFF, 0xFF, 0x0F, 0xFF]);
        let l = Light::new(3, 9).max(Light::new(5, 2)).with_block_floor(4);
        assert_eq!(l, Light::new(5, 9));
        assert_eq!(Light::new(1, 9).with_block_floor(4), Light::new(4, 9));
    }

    #[test]
    fn writer_terminates_and_encodes_primitives() {
        let bytes = MetaWriter::new().boolean(3, false).float(1, 1.0).finish();
        assert_eq!(bytes, vec![3, 8, 0, 1, 3, 0x3F, 0x80, 0, 0, 0xFF]);
        assert_eq!(MetaWriter::new().finish(), vec![0xFF]);
    }
}
