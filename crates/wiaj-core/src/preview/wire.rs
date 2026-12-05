//! Wire bytes of the virtual block displays: the *Add Entity* fields and the raw *Set Entity
//! Data* metadata (Plan 09 B2). Pure functions with golden-byte tests; the plugin only forwards
//! them to `JavaPlayer::send_packet`.
//!
//! One wrong index or serializer id disconnects the client, so every constant below cites the
//! source of the **running** server (`.reference/pumpkin-master`, protocol 777):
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
//!
//! The entry format (`u8 index`, `VarInt type id`, value, ..., `0xFF`) and the value encodings
//! (booleans one byte, floats big-endian, `Vector3<f32>` three floats, block state a `VarInt`)
//! are written by `pumpkin-protocol/src/java/client/play/entity_metadata.rs` (`Metadata::write`
//! `:119-170`, `bool` `:212`, `f32` `:332`, `Vector3<f32>` `:419-427`). The host copies the bytes of
//! `CSetEntityMetadata` verbatim after the entity id
//! (`pumpkin-wasm-host-v0_1/src/generated_packets.rs:361-364`).

/// `CSpawnEntity.r_type` of a `block_display` (protocol id, **not** the WIT enum index).
pub const R_BLOCK_DISPLAY: i32 = 15;

/// Serializer type ids (`meta_data_type.rs`).
pub mod ty {
    /// 1 byte.
    pub const BYTE: i32 = 0;
    /// `f32` big-endian.
    pub const FLOAT: i32 = 3;
    /// 1 byte, 0 or 1.
    pub const BOOLEAN: i32 = 8;
    /// `VarInt` global block-state id.
    pub const BLOCK_STATE: i32 = 14;
    /// 3 x `f32` big-endian.
    pub const VECTOR3: i32 = 39;
}

/// Metadata indices of a `block_display` (`tracked_data.rs`, module `block_display`).
pub mod index {
    /// Entity base: no gravity (boolean).
    pub const NO_GRAVITY: u8 = 5;
    /// Display: translation (vector3, default `0,0,0`).
    pub const TRANSLATION: u8 = 11;
    /// Display: scale (vector3, default `1,1,1`).
    pub const SCALE: u8 = 12;
    /// Display: view range multiplier (float, default `1.0`).
    pub const VIEW_RANGE: u8 = 17;
    /// Block display: block state (block_state).
    pub const BLOCK_STATE: u8 = 23;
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

    /// Terminates the buffer with `0xFF` and returns the bytes.
    #[must_use]
    pub fn finish(mut self) -> Vec<u8> {
        self.0.push(0xFF);
        self.0
    }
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
/// is not `0,0,0`, scale only when it is not `1,1,1`, view range `128` (default `1`), block state
/// always. Left/right rotation (identity), billboard (fixed), brightness (-1), interpolation
/// durations (0), shadow radius (0), width/height (0) and glow colour (-1) are defaults.
#[must_use]
pub fn block_display_metadata(spec: &BlockDisplaySpec) -> Vec<u8> {
    let mut w = MetaWriter::new().boolean(index::NO_GRAVITY, true);
    if spec.translation != [0.0; 3] {
        w = w.vector3(index::TRANSLATION, spec.translation);
    }
    if spec.scale != [1.0; 3] {
        w = w.vector3(index::SCALE, spec.scale);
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
    #[test]
    fn golden_block_display_metadata() {
        let spec = BlockDisplaySpec {
            pos: [10.5, 64.0, 20.5],
            state: 1,
            translation: [0.25, 0.5, 0.75],
            scale: [0.5, 0.5, 0.5],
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

    #[test]
    fn defaults_are_omitted() {
        let spec = BlockDisplaySpec {
            pos: [0.0; 3],
            state: 5534, // VarInt 0x9E 0x2B
            translation: [0.0; 3],
            scale: [1.0; 3],
        };
        assert_eq!(
            block_display_metadata(&spec),
            vec![0x05, 0x08, 0x01, 0x11, 0x03, 0x43, 0, 0, 0, 0x17, 0x0E, 0x9E, 0x2B, 0xFF]
        );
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

    #[test]
    fn writer_terminates_and_encodes_primitives() {
        let bytes = MetaWriter::new().boolean(3, false).float(1, 1.0).finish();
        assert_eq!(bytes, vec![3, 8, 0, 1, 3, 0x3F, 0x80, 0, 0, 0xFF]);
        assert_eq!(MetaWriter::new().finish(), vec![0xFF]);
    }
}
