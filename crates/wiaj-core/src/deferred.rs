//! Pure deferred-action queue model, JSON v1 codec, local base64, and unnamed Java NBT `x/y/z`
//! coordinate patcher/validator.
//!
//! Plan 04 Requirements E1, E3 (NBT patcher), and E4.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use serde::{Deserialize, Serialize};

use crate::error::CoreError;
use crate::ids::JarId;

const JSON_VERSION: u32 = 1;
const MAX_NBT_DEPTH: usize = 512;

const B64_ALPHABET: &[u8; 64] =
    b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

/// Encodes arbitrary bytes into standard RFC 4648 base64 with `=` padding.
#[must_use]
pub fn base64_encode(input: &[u8]) -> String {
    if input.is_empty() {
        return String::new();
    }
    let out_len = input.len().div_ceil(3).saturating_mul(4);
    let mut out = String::with_capacity(out_len);
    for chunk in input.chunks(3) {
        let b0 = chunk.first().copied().unwrap_or(0);
        let b1 = chunk.get(1).copied().unwrap_or(0);
        let b2 = chunk.get(2).copied().unwrap_or(0);
        let n = (u32::from(b0) << 16) | (u32::from(b1) << 8) | u32::from(b2);

        let c0 = ((n >> 18) & 0x3F) as usize;
        let c1 = ((n >> 12) & 0x3F) as usize;
        let c2 = ((n >> 6) & 0x3F) as usize;
        let c3 = (n & 0x3F) as usize;

        if let Some(&ch) = B64_ALPHABET.get(c0) {
            out.push(ch as char);
        }
        if let Some(&ch) = B64_ALPHABET.get(c1) {
            out.push(ch as char);
        }
        if chunk.len() > 1 {
            if let Some(&ch) = B64_ALPHABET.get(c2) {
                out.push(ch as char);
            }
        } else {
            out.push('=');
        }
        if chunk.len() > 2 {
            if let Some(&ch) = B64_ALPHABET.get(c3) {
                out.push(ch as char);
            }
        } else {
            out.push('=');
        }
    }
    out
}

#[inline]
const fn b64_val(b: u8) -> Option<u8> {
    match b {
        b'A'..=b'Z' => Some(b - b'A'),
        b'a'..=b'z' => Some(b - b'a' + 26),
        b'0'..=b'9' => Some(b - b'0' + 52),
        b'+' => Some(62),
        b'/' => Some(63),
        _ => None,
    }
}

/// Decodes standard RFC 4648 base64 (with `=` padding) back to bytes.
pub fn base64_decode(input: &str) -> Result<Vec<u8>, CoreError> {
    let bytes = input.as_bytes();
    if bytes.is_empty() {
        return Ok(Vec::new());
    }
    if !bytes.len().is_multiple_of(4) {
        return Err(CoreError::Parse(format!(
            "invalid base64 length {}",
            bytes.len()
        )));
    }
    let mut out = Vec::with_capacity((bytes.len() / 4).saturating_mul(3));
    let total_chunks = bytes.len() / 4;
    for (chunk_idx, chunk) in bytes.as_chunks::<4>().0.iter().enumerate() {
        let is_last = chunk_idx + 1 == total_chunks;
        let c0 = chunk.first().copied().unwrap_or(0);
        let c1 = chunk.get(1).copied().unwrap_or(0);
        let c2 = chunk.get(2).copied().unwrap_or(0);
        let c3 = chunk.get(3).copied().unwrap_or(0);

        let v0 = b64_val(c0)
            .ok_or_else(|| CoreError::Parse("invalid base64 character".to_owned()))?;
        let v1 = b64_val(c1)
            .ok_or_else(|| CoreError::Parse("invalid base64 character".to_owned()))?;

        if c2 == b'=' {
            if !is_last || c3 != b'=' {
                return Err(CoreError::Parse("misplaced base64 padding".to_owned()));
            }
            if (v1 & 0x0F) != 0 {
                return Err(CoreError::Parse("non-zero base64 padding bits".to_owned()));
            }
            out.push((v0 << 2) | (v1 >> 4));
        } else if c3 == b'=' {
            if !is_last {
                return Err(CoreError::Parse("misplaced base64 padding".to_owned()));
            }
            let v2 = b64_val(c2)
                .ok_or_else(|| CoreError::Parse("invalid base64 character".to_owned()))?;
            if (v2 & 0x03) != 0 {
                return Err(CoreError::Parse("non-zero base64 padding bits".to_owned()));
            }
            out.push((v0 << 2) | (v1 >> 4));
            out.push((v1 << 4) | (v2 >> 2));
        } else {
            let v2 = b64_val(c2)
                .ok_or_else(|| CoreError::Parse("invalid base64 character".to_owned()))?;
            let v3 = b64_val(c3)
                .ok_or_else(|| CoreError::Parse("invalid base64 character".to_owned()))?;
            out.push((v0 << 2) | (v1 >> 4));
            out.push((v1 << 4) | (v2 >> 2));
            out.push((v2 << 6) | v3);
        }
    }
    Ok(out)
}

/// Validates an uncompressed, unnamed Java NBT compound (the exact wire format expected by
/// Pumpkin's `world.set_block_entity_nbt` / `pumpkin_nbt::Nbt::read_unnamed`) and overwrites any
/// top-level `TAG_Int` named `"x"`, `"y"`, or `"z"` with `target_pos`.
///
/// Returns `Err(CoreError::Parse(_))` on any truncated, malformed, or structurally invalid NBT
/// input so callers never pass corrupt bytes into the WASM host (where invalid NBT traps the
/// plugin).
pub fn patch_nbt_xyz(nbt: &[u8], target_pos: [i32; 3]) -> Result<Vec<u8>, CoreError> {
    let mut out = nbt.to_vec();
    let mut cursor = NbtCursor::new(nbt);

    let root_tag = cursor.read_u8()?;
    if root_tag != 10 {
        return Err(CoreError::Parse(format!(
            "expected unnamed NBT root TAG_Compound (10), got {root_tag}"
        )));
    }

    loop {
        let tag_id = cursor.read_u8()?;
        if tag_id == 0 {
            break;
        }
        let name = cursor.read_string_bytes()?;
        if tag_id == 3 && (name == b"x" || name == b"y" || name == b"z") {
            let payload_start = cursor.pos;
            cursor.skip_bytes(4)?;
            let replacement = if name == b"x" {
                target_pos[0].to_be_bytes()
            } else if name == b"y" {
                target_pos[1].to_be_bytes()
            } else {
                target_pos[2].to_be_bytes()
            };
            if let Some(dst) = out.get_mut(payload_start..payload_start.saturating_add(4)) {
                dst.copy_from_slice(&replacement);
            } else {
                return Err(CoreError::Parse("NBT int patch out of bounds".to_owned()));
            }
        } else {
            cursor.skip_payload(tag_id, 1)?;
        }
    }

    if cursor.remaining() != 0 {
        return Err(CoreError::Parse(format!(
            "unexpected {} trailing byte(s) after NBT root compound",
            cursor.remaining()
        )));
    }

    Ok(out)
}

struct NbtCursor<'a> {
    data: &'a [u8],
    pos: usize,
}

impl<'a> NbtCursor<'a> {
    const fn new(data: &'a [u8]) -> Self {
        Self { data, pos: 0 }
    }

    const fn remaining(&self) -> usize {
        self.data.len().saturating_sub(self.pos)
    }

    fn read_u8(&mut self) -> Result<u8, CoreError> {
        let b = self
            .data
            .get(self.pos)
            .copied()
            .ok_or_else(|| CoreError::Parse("unexpected EOF in NBT".to_owned()))?;
        self.pos = self.pos.saturating_add(1);
        Ok(b)
    }

    fn read_u16_be(&mut self) -> Result<u16, CoreError> {
        let bytes = self.read_bytes(2)?;
        let arr: [u8; 2] = bytes
            .try_into()
            .map_err(|_| CoreError::Parse("truncated u16 in NBT".to_owned()))?;
        Ok(u16::from_be_bytes(arr))
    }

    fn read_i32_be(&mut self) -> Result<i32, CoreError> {
        let bytes = self.read_bytes(4)?;
        let arr: [u8; 4] = bytes
            .try_into()
            .map_err(|_| CoreError::Parse("truncated i32 in NBT".to_owned()))?;
        Ok(i32::from_be_bytes(arr))
    }

    fn read_bytes(&mut self, len: usize) -> Result<&'a [u8], CoreError> {
        let end = self
            .pos
            .checked_add(len)
            .ok_or_else(|| CoreError::Parse("NBT length overflow".to_owned()))?;
        let slice = self
            .data
            .get(self.pos..end)
            .ok_or_else(|| CoreError::Parse("unexpected EOF in NBT".to_owned()))?;
        self.pos = end;
        Ok(slice)
    }

    fn skip_bytes(&mut self, len: usize) -> Result<(), CoreError> {
        let _ = self.read_bytes(len)?;
        Ok(())
    }

    fn read_string_bytes(&mut self) -> Result<&'a [u8], CoreError> {
        let len = usize::from(self.read_u16_be()?);
        self.read_bytes(len)
    }

    fn skip_payload(&mut self, tag_id: u8, depth: usize) -> Result<(), CoreError> {
        if depth > MAX_NBT_DEPTH {
            return Err(CoreError::Parse("NBT nesting depth exceeded".to_owned()));
        }
        match tag_id {
            1 => self.skip_bytes(1),  // TAG_Byte
            2 => self.skip_bytes(2),  // TAG_Short
            3 => self.skip_bytes(4),  // TAG_Int
            4 => self.skip_bytes(8),  // TAG_Long
            5 => self.skip_bytes(4),  // TAG_Float
            6 => self.skip_bytes(8),  // TAG_Double
            7 => {
                // TAG_Byte_Array
                let len = self.read_i32_be()?;
                let n = usize::try_from(len)
                    .map_err(|_| CoreError::Parse(format!("negative NBT byte array len {len}")))?;
                self.skip_bytes(n)
            }
            8 => {
                // TAG_String
                let _ = self.read_string_bytes()?;
                Ok(())
            }
            9 => {
                // TAG_List
                let elem_type = self.read_u8()?;
                let len = self.read_i32_be()?;
                if len <= 0 {
                    // Java NBT allows len <= 0 with elem_type 0 (or any type) as an empty list.
                    return Ok(());
                }
                let n = usize::try_from(len)
                    .map_err(|_| CoreError::Parse(format!("invalid NBT list len {len}")))?;
                if elem_type == 0 {
                    return Err(CoreError::Parse(
                        "non-empty NBT list with TAG_End element type".to_owned(),
                    ));
                }
                // Guard against absurd counts larger than remaining bytes (every non-End tag takes >= 1 byte).
                if n > self.remaining() {
                    return Err(CoreError::Parse("NBT list exceeds input size".to_owned()));
                }
                for _ in 0..n {
                    self.skip_payload(elem_type, depth.saturating_add(1))?;
                }
                Ok(())
            }
            10 => {
                // TAG_Compound
                loop {
                    let child = self.read_u8()?;
                    if child == 0 {
                        return Ok(());
                    }
                    let _ = self.read_string_bytes()?;
                    self.skip_payload(child, depth.saturating_add(1))?;
                }
            }
            11 => {
                // TAG_Int_Array
                let len = self.read_i32_be()?;
                let n = usize::try_from(len)
                    .map_err(|_| CoreError::Parse(format!("negative NBT int array len {len}")))?;
                let bytes = n
                    .checked_mul(4)
                    .ok_or_else(|| CoreError::Parse("NBT int array overflow".to_owned()))?;
                self.skip_bytes(bytes)
            }
            12 => {
                // TAG_Long_Array
                let len = self.read_i32_be()?;
                let n = usize::try_from(len)
                    .map_err(|_| CoreError::Parse(format!("negative NBT long array len {len}")))?;
                let bytes = n
                    .checked_mul(8)
                    .ok_or_else(|| CoreError::Parse("NBT long array overflow".to_owned()))?;
                self.skip_bytes(bytes)
            }
            other => Err(CoreError::Parse(format!("unknown NBT tag id {other}"))),
        }
    }
}

/// Serialized entity description for [`Action::SpawnEntity`].
///
/// Plan 06 defines the structured `data` keys; plan 04 spawns `type_key` at `pos` with rotation.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct EntityBlob {
    /// Registry key of the entity type (e.g. `"minecraft:pig"` or `"pig"`).
    pub type_key: String,
    /// Opaque key/value metadata preserved across persistence.
    pub data: Vec<(String, String)>,
}

/// Serialized item stack description for [`Action::InsertItem`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ItemBlob {
    /// Item registry key (e.g. `"minecraft:diamond"`).
    pub key: String,
    /// Stack count (`1..=99`).
    pub count: u8,
    /// Data components as `(component_key, raw_bytes)`.
    pub components: Vec<(String, Vec<u8>)>,
}

/// Fallback behavior when [`Action::InsertItem`] finds no container or no room.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ItemFallback {
    /// Retry up to 600 attempts, then move to the persistent `"stuck"` list (never delete).
    Keep,
    /// Drop the item at the specified world coordinates (plan 06; plan 04 behaves like `Keep`).
    DropAt {
        /// World coordinates `[x, y, z]`.
        pos: [f64; 3],
    },
}

/// One deferred world mutation waiting for its target chunk to be loaded.
#[derive(Clone, Debug, PartialEq)]
pub enum Action {
    /// Set a single block using a canonical block state string (never a numeric state id).
    SetBlock {
        /// Target world block coordinates.
        pos: [i32; 3],
        /// Canonical block state string.
        state: String,
    },
    /// Write block entity NBT bytes at `pos`.
    SetBlockEntity {
        /// Target world block coordinates.
        pos: [i32; 3],
        /// Unnamed Java NBT compound bytes.
        nbt: Vec<u8>,
    },
    /// Set each position in `positions` to air if its current block name equals `only_if`.
    ClearBlocksIf {
        /// Target world block coordinates (should lie in one chunk).
        positions: Vec<[i32; 3]>,
        /// Required block registry name (e.g. `"minecraft:tinted_glass"`).
        only_if: String,
    },
    /// Spawn an entity at exact world coordinates with rotation.
    SpawnEntity {
        /// Target world coordinates `[x, y, z]`.
        pos: [f64; 3],
        /// Entity yaw in degrees.
        yaw: f32,
        /// Entity pitch in degrees.
        pitch: f32,
        /// Entity type and opaque data.
        entity: EntityBlob,
    },
    /// Insert an item stack into a container block entity at `pos`.
    InsertItem {
        /// Container block coordinates.
        pos: [i32; 3],
        /// Item stack to insert.
        item: ItemBlob,
        /// Behavior if the container is missing or full.
        fallback: ItemFallback,
    },
    /// Drop an item stack via `drop_stack` (Plan 05 B2): without `velocity` the Java "drop
    /// naturally" way (a random point of the block containing `pos`, a random push); with
    /// `velocity` at exactly `pos` with that velocity (a stack sent through a portal, plan 16:
    /// dropped naturally it could drift back through the door it came through).
    DropItem {
        /// Target world coordinates `[x, y, z]`.
        pos: [f64; 3],
        /// Item stack to drop.
        item: ItemBlob,
        /// Exact drop with this velocity; `None` = drop naturally.
        velocity: Option<[f64; 3]>,
    },
    /// Removes the preview mirror NPC with entity UUID `uuid` that carries the plugin's mirror
    /// tag, standing at/near `pos` (Plan 10 C5: the orphan of a crashed run). Entities without
    /// the tag are never touched.
    RemoveEntity {
        /// Last known world coordinates `[x, y, z]` of the mirror.
        pos: [f64; 3],
        /// Entity UUID as 32 lowercase hex digits.
        uuid: String,
    },
    /// Plan 12 D: deletes every stack of jar `jar` whose item epoch is below `below_epoch` from
    /// the container block at `pos` once its chunk loads (a recall found the old item in a
    /// container whose chunk was not loaded). A fresh item of the same jar is never touched.
    RemoveItemWithJarId {
        /// Container block coordinates.
        pos: [i32; 3],
        /// The recalled jar.
        jar: JarId,
        /// Items of `jar` with an epoch below this are stale and removed.
        below_epoch: u32,
    },
    /// Plan 12 D: removes the dropped **item entity** with UUID `uuid` (a recall found the old
    /// jar item lying in an unloaded chunk; its UUID was recorded when the plugin saw the drop).
    /// Only entities of the item type are removed, and the action is dropped after a few
    /// attempts when the entity is not there any more (picked up, despawned).
    RemoveItemEntity {
        /// Last known world coordinates `[x, y, z]` of the item entity.
        pos: [f64; 3],
        /// Entity UUID as 32 lowercase hex digits.
        uuid: String,
    },
}

impl Action {
    /// Derives the chunk `(cx, cz)` governing this action using floor division by 16.
    #[must_use]
    pub fn chunk_coords(&self) -> (i32, i32) {
        match self {
            Self::SetBlock { pos, .. }
            | Self::SetBlockEntity { pos, .. }
            | Self::InsertItem { pos, .. }
            | Self::RemoveItemWithJarId { pos, .. } => (pos[0] >> 4, pos[2] >> 4),
            Self::ClearBlocksIf { positions, .. } => match positions.first() {
                Some(p) => (p[0] >> 4, p[2] >> 4),
                None => (0, 0),
            },
            Self::SpawnEntity { pos, .. }
            | Self::DropItem { pos, .. }
            | Self::RemoveEntity { pos, .. }
            | Self::RemoveItemEntity { pos, .. } => {
                (floor_div_16(pos[0]), floor_div_16(pos[2]))
            }
        }
    }

    /// Plan 16 C1: `true` for the actions that must not run in a chunk loaded only by a force
    /// ticket. A ticket loads blocks and block entities but not the chunk's saved entities (they
    /// become live only for a player's view), so `RemoveEntity` / `RemoveItemEntity` would not
    /// find their entity; and a mob spawned with no player within its despawn distance is removed
    /// on its first tick, so `SpawnEntity` waits for a player as in 1.2.0.
    #[must_use]
    pub const fn needs_player_nearby(&self) -> bool {
        matches!(
            self,
            Self::SpawnEntity { .. } | Self::RemoveEntity { .. } | Self::RemoveItemEntity { .. }
        )
    }
}

#[inline]
fn floor_div_16(v: f64) -> i32 {
    if !v.is_finite() {
        return 0;
    }
    let f = v.floor();
    let clamped = f.clamp(f64::from(i32::MIN), f64::from(i32::MAX));
    (clamped as i32) >> 4
}

/// One queued entry stored inside [`Queue`].
#[derive(Clone, Debug, PartialEq)]
pub struct Entry {
    /// Unique monotonic id assigned by [`Queue::push`].
    pub id: u64,
    /// Server tick epoch when the entry was enqueued.
    pub created_tick_epoch: u64,
    /// Number of failed retry attempts so far (used for the 600-attempt cap on `InsertItem`).
    pub attempts: u32,
    /// Deferred action payload.
    pub action: Action,
}

/// Unresolvable entry moved out of the active queue so items are never silently deleted.
#[derive(Clone, Debug, PartialEq)]
pub struct StuckEntry {
    /// Target world name.
    pub world: String,
    /// Original entry id.
    pub id: u64,
    /// Server tick epoch when originally enqueued.
    pub created_tick_epoch: u64,
    /// Number of attempts made before marking stuck.
    pub attempts: u32,
    /// Human-readable reason for admin recovery.
    pub reason: String,
    /// Preserved action payload.
    pub action: Action,
}

/// Persistent per-chunk queue of deferred world actions (PARITY D12).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Queue {
    worlds: Vec<String>,
    world_ids: HashMap<String, u32>,
    chunks: BTreeMap<(u32, i32, i32), Vec<Entry>>,
    stuck: Vec<StuckEntry>,
    next_id: u64,
    total_len: usize,
    dirty: bool,
    /// Plan 16 C1: chunks the plugin holds a force ticket on, as `(world, cx, cz)`. Persisted so a
    /// ticket left behind by a crash is released on the next start.
    forced: BTreeSet<(String, i32, i32)>,
}

impl Queue {
    /// Creates an empty deferred-action queue.
    #[must_use]
    pub fn new() -> Self {
        Self {
            worlds: Vec::new(),
            world_ids: HashMap::new(),
            chunks: BTreeMap::new(),
            stuck: Vec::new(),
            next_id: 1,
            total_len: 0,
            dirty: false,
            forced: BTreeSet::new(),
        }
    }

    fn intern_world(&mut self, world: &str) -> u32 {
        if let Some(&id) = self.world_ids.get(world) {
            return id;
        }
        let id = self.worlds.len() as u32;
        self.worlds.push(world.to_owned());
        self.world_ids.insert(world.to_owned(), id);
        id
    }

    /// Enqueues `action` for `world` at tick epoch 0 and returns its assigned entry id.
    pub fn push(&mut self, world: &str, action: Action) -> u64 {
        self.push_at(world, 0, action)
    }

    /// Enqueues `action` for `world` recording `created_tick_epoch`, returning its assigned id.
    pub fn push_at(&mut self, world: &str, created_tick_epoch: u64, action: Action) -> u64 {
        let wid = self.intern_world(world);
        let (cx, cz) = action.chunk_coords();
        let id = self.next_id.max(1);
        self.next_id = id.saturating_add(1);
        let entry = Entry {
            id,
            created_tick_epoch,
            attempts: 0,
            action,
        };
        self.chunks.entry((wid, cx, cz)).or_default().push(entry);
        self.total_len = self.total_len.saturating_add(1);
        self.dirty = true;
        id
    }

    /// Returns the list of world names that currently have at least one pending chunk.
    #[must_use]
    pub fn pending_worlds(&self) -> Vec<String> {
        let mut out = Vec::new();
        let mut last_wid: Option<u32> = None;
        for &(wid, _, _) in self.chunks.keys() {
            if last_wid != Some(wid) {
                last_wid = Some(wid);
                if let Some(name) = self.worlds.get(wid as usize) {
                    out.push(name.clone());
                }
            }
        }
        out
    }

    /// Iterates over all `(cx, cz)` chunks with pending actions in `world`.
    pub fn pending_chunks<'a>(&'a self, world: &str) -> impl Iterator<Item = (i32, i32)> + 'a {
        let wid_opt = self.world_ids.get(world).copied();
        let range = match wid_opt {
            Some(wid) => self
                .chunks
                .range((wid, i32::MIN, i32::MIN)..=(wid, i32::MAX, i32::MAX)),
            None => self.chunks.range((u32::MAX, 0, 0)..(u32::MAX, 0, 0)),
        };
        range.map(|(&(_, cx, cz), _)| (cx, cz))
    }

    /// Returns `true` if `world` has any pending deferred action targeting chunk `(cx, cz)` (`O(log n)`).
    #[must_use]
    pub fn has_pending(&self, world: &str, cx: i32, cz: i32) -> bool {
        let Some(&wid) = self.world_ids.get(world) else {
            return false;
        };
        self.chunks.contains_key(&(wid, cx, cz))
    }

    /// Returns `true` if a `SetBlockEntity` for exactly block `pos` is pending in `world`.
    #[must_use]
    pub fn has_set_block_entity_at(&self, world: &str, pos: [i32; 3]) -> bool {
        let Some(&wid) = self.world_ids.get(world) else {
            return false;
        };
        self.chunks
            .get(&(wid, pos[0] >> 4, pos[2] >> 4))
            .is_some_and(|entries| {
                entries.iter().any(|e| {
                    matches!(&e.action, Action::SetBlockEntity { pos: p, .. } if *p == pos)
                })
            })
    }

    /// Plan 16 C1: `true` if chunk `(cx, cz)` of `world` has a pending action that may run in a
    /// chunk loaded by a force ticket (see [`Action::needs_player_nearby`]).
    #[must_use]
    pub fn has_ticket_work(&self, world: &str, cx: i32, cz: i32) -> bool {
        let Some(&wid) = self.world_ids.get(world) else {
            return false;
        };
        self.chunks
            .get(&(wid, cx, cz))
            .is_some_and(|entries| entries.iter().any(|e| !e.action.needs_player_nearby()))
    }

    /// Plan 16 C1: records a force ticket the plugin took. Returns `false` if it was already recorded.
    pub fn note_forced(&mut self, world: &str, cx: i32, cz: i32) -> bool {
        let added = self.forced.insert((world.to_owned(), cx, cz));
        if added {
            self.dirty = true;
        }
        added
    }

    /// Plan 16 C1: forgets a force ticket the plugin released. Returns `false` if unknown.
    pub fn forget_forced(&mut self, world: &str, cx: i32, cz: i32) -> bool {
        let removed = self.forced.remove(&(world.to_owned(), cx, cz));
        if removed {
            self.dirty = true;
        }
        removed
    }

    /// Plan 16 C1: the force tickets the plugin holds (or held when it stopped), sorted.
    #[must_use]
    pub fn forced(&self) -> Vec<(String, i32, i32)> {
        self.forced.iter().cloned().collect()
    }

    /// Plan 16 C1: `true` if the plugin holds no force ticket.
    #[must_use]
    pub fn forced_is_empty(&self) -> bool {
        self.forced.is_empty()
    }

    /// Removes and returns all pending entries for `(world, cx, cz)` in push order.
    pub fn take_chunk(&mut self, world: &str, cx: i32, cz: i32) -> Vec<Entry> {
        let Some(&wid) = self.world_ids.get(world) else {
            return Vec::new();
        };
        let Some(entries) = self.chunks.remove(&(wid, cx, cz)) else {
            return Vec::new();
        };
        self.total_len = self.total_len.saturating_sub(entries.len());
        if !entries.is_empty() {
            self.dirty = true;
        }
        entries
    }

    /// Re-inserts `entries` back into `world` preserving E4 push order (prepended ahead of any
    /// entries pushed after `take_chunk`).
    pub fn requeue(&mut self, world: &str, entries: Vec<Entry>) {
        if entries.is_empty() {
            return;
        }
        let wid = self.intern_world(world);
        // Group by chunk preserving order within each chunk.
        let mut grouped: BTreeMap<(i32, i32), Vec<Entry>> = BTreeMap::new();
        for entry in entries {
            let chunk = entry.action.chunk_coords();
            grouped.entry(chunk).or_default().push(entry);
        }
        for ((cx, cz), mut batch) in grouped {
            self.total_len = self.total_len.saturating_add(batch.len());
            if let Some(existing) = self.chunks.get_mut(&(wid, cx, cz)) {
                batch.append(existing);
                *existing = batch;
            } else {
                self.chunks.insert((wid, cx, cz), batch);
            }
        }
        self.dirty = true;
    }

    /// Moves an unresolvable entry to the persistent `"stuck"` list so items are never lost.
    pub fn mark_stuck(&mut self, world: &str, entry: Entry, reason: impl Into<String>) {
        self.next_id = self.next_id.max(entry.id.saturating_add(1));
        self.stuck.push(StuckEntry {
            world: world.to_owned(),
            id: entry.id,
            created_tick_epoch: entry.created_tick_epoch,
            attempts: entry.attempts,
            reason: reason.into(),
            action: entry.action,
        });
        self.dirty = true;
    }

    /// Removes an active entry by its `id`, returning `true` if found.
    pub fn remove_by_id(&mut self, id: u64) -> bool {
        let mut empty_key: Option<(u32, i32, i32)> = None;
        let mut removed = false;
        for (&key, entries) in &mut self.chunks {
            if let Some(pos) = entries.iter().position(|e| e.id == id) {
                entries.remove(pos);
                self.total_len = self.total_len.saturating_sub(1);
                removed = true;
                if entries.is_empty() {
                    empty_key = Some(key);
                }
                break;
            }
        }
        if let Some(key) = empty_key {
            self.chunks.remove(&key);
        }
        if removed {
            self.dirty = true;
        }
        removed
    }

    /// Total number of active pending entries across all worlds and chunks.
    #[inline]
    #[must_use]
    pub const fn len(&self) -> usize {
        self.total_len
    }

    /// Returns `true` if there are no active pending entries.
    #[inline]
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.total_len == 0
    }

    /// Borrows the persistent `"stuck"` entries list.
    #[must_use]
    pub fn stuck(&self) -> &[StuckEntry] {
        &self.stuck
    }

    /// Returns `true` if the queue has unpersisted changes.
    #[inline]
    #[must_use]
    pub const fn is_dirty(&self) -> bool {
        self.dirty
    }

    /// Marks the queue as needing persistence (used on write failure).
    #[inline]
    pub fn mark_dirty(&mut self) {
        self.dirty = true;
    }

    /// Returns and clears the dirty flag.
    #[inline]
    pub fn take_dirty(&mut self) -> bool {
        let was = self.dirty;
        self.dirty = false;
        was
    }

    /// Serializes the queue (active entries + stuck list) into JSON v1 with base64 byte arrays.
    pub fn to_json(&self) -> Result<String, CoreError> {
        let mut entries = Vec::with_capacity(self.total_len);
        for (&(wid, _, _), list) in &self.chunks {
            let world = self
                .worlds
                .get(wid as usize)
                .cloned()
                .unwrap_or_default();
            for e in list {
                entries.push(WireEntry {
                    world: world.clone(),
                    id: e.id,
                    created_tick_epoch: e.created_tick_epoch,
                    attempts: e.attempts,
                    action: WireAction::from_action(&e.action),
                });
            }
        }
        let stuck = self
            .stuck
            .iter()
            .map(|s| WireStuckEntry {
                world: s.world.clone(),
                id: s.id,
                created_tick_epoch: s.created_tick_epoch,
                attempts: s.attempts,
                reason: s.reason.clone(),
                action: WireAction::from_action(&s.action),
            })
            .collect();

        let forced = self
            .forced
            .iter()
            .map(|(world, cx, cz)| WireForced {
                world: world.clone(),
                cx: *cx,
                cz: *cz,
            })
            .collect();
        let doc = WireQueue {
            version: JSON_VERSION,
            next_id: self.next_id,
            entries,
            stuck,
            forced,
        };
        serde_json::to_string_pretty(&doc)
            .map_err(|e| CoreError::Parse(format!("failed to serialize deferred.json: {e}")))
    }

    /// Deserializes a JSON v1 document into a clean (non-dirty) [`Queue`].
    pub fn from_json(raw: &str) -> Result<Self, CoreError> {
        let doc: WireQueue = serde_json::from_str(raw)
            .map_err(|e| CoreError::Parse(format!("invalid deferred.json: {e}")))?;
        if doc.version != JSON_VERSION {
            return Err(CoreError::Parse(format!(
                "unsupported deferred.json version {} (expected {JSON_VERSION})",
                doc.version
            )));
        }
        let mut q = Self::new();
        let mut max_id = doc.next_id.saturating_sub(1);

        for we in doc.entries {
            let action = we.action.into_action()?;
            let wid = q.intern_world(&crate::world_key::canonical(&we.world));
            let (cx, cz) = action.chunk_coords();
            if we.id > max_id {
                max_id = we.id;
            }
            q.chunks.entry((wid, cx, cz)).or_default().push(Entry {
                id: we.id,
                created_tick_epoch: we.created_tick_epoch,
                attempts: we.attempts,
                action,
            });
            q.total_len = q.total_len.saturating_add(1);
        }

        for ws in doc.stuck {
            let action = ws.action.into_action()?;
            if ws.id > max_id {
                max_id = ws.id;
            }
            q.stuck.push(StuckEntry {
                world: crate::world_key::canonical(&ws.world),
                id: ws.id,
                created_tick_epoch: ws.created_tick_epoch,
                attempts: ws.attempts,
                reason: ws.reason,
                action,
            });
        }

        for wf in doc.forced {
            q.forced
                .insert((crate::world_key::canonical(&wf.world), wf.cx, wf.cz));
        }

        q.next_id = doc.next_id.max(max_id.saturating_add(1)).max(1);
        q.dirty = false;
        Ok(q)
    }
}

#[derive(Serialize, Deserialize)]
struct WireQueue {
    version: u32,
    #[serde(default)]
    next_id: u64,
    #[serde(default)]
    entries: Vec<WireEntry>,
    #[serde(default)]
    stuck: Vec<WireStuckEntry>,
    /// Plan 16 C1: force tickets held by the plugin (absent in files written before 1.3.0).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    forced: Vec<WireForced>,
}

#[derive(Serialize, Deserialize)]
struct WireForced {
    world: String,
    cx: i32,
    cz: i32,
}

#[derive(Serialize, Deserialize)]
struct WireEntry {
    world: String,
    id: u64,
    #[serde(default)]
    created_tick_epoch: u64,
    #[serde(default)]
    attempts: u32,
    action: WireAction,
}

#[derive(Serialize, Deserialize)]
struct WireStuckEntry {
    world: String,
    id: u64,
    #[serde(default)]
    created_tick_epoch: u64,
    #[serde(default)]
    attempts: u32,
    reason: String,
    action: WireAction,
}

#[derive(Serialize, Deserialize)]
struct WireItemBlob {
    key: String,
    count: u8,
    #[serde(default)]
    components: Vec<(String, String)>,
}

#[derive(Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum WireAction {
    SetBlock {
        pos: [i32; 3],
        state: String,
    },
    SetBlockEntity {
        pos: [i32; 3],
        nbt: String,
    },
    ClearBlocksIf {
        positions: Vec<[i32; 3]>,
        only_if: String,
    },
    SpawnEntity {
        pos: [f64; 3],
        yaw: f32,
        pitch: f32,
        entity: EntityBlob,
    },
    InsertItem {
        pos: [i32; 3],
        item: WireItemBlob,
        fallback: ItemFallback,
    },
    DropItem {
        pos: [f64; 3],
        item: WireItemBlob,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        velocity: Option<[f64; 3]>,
    },
    RemoveEntity {
        pos: [f64; 3],
        uuid: String,
    },
    RemoveItemWithJarId {
        pos: [i32; 3],
        jar: String,
        #[serde(default)]
        below_epoch: u32,
    },
    RemoveItemEntity {
        pos: [f64; 3],
        uuid: String,
    },
}

impl WireAction {
    fn from_action(action: &Action) -> Self {
        match action {
            Action::SetBlock { pos, state } => Self::SetBlock {
                pos: *pos,
                state: state.clone(),
            },
            Action::SetBlockEntity { pos, nbt } => Self::SetBlockEntity {
                pos: *pos,
                nbt: base64_encode(nbt),
            },
            Action::ClearBlocksIf { positions, only_if } => Self::ClearBlocksIf {
                positions: positions.clone(),
                only_if: only_if.clone(),
            },
            Action::SpawnEntity {
                pos,
                yaw,
                pitch,
                entity,
            } => Self::SpawnEntity {
                pos: *pos,
                yaw: *yaw,
                pitch: *pitch,
                entity: entity.clone(),
            },
            Action::InsertItem {
                pos,
                item,
                fallback,
            } => Self::InsertItem {
                pos: *pos,
                item: WireItemBlob {
                    key: item.key.clone(),
                    count: item.count,
                    components: item
                        .components
                        .iter()
                        .map(|(k, v)| (k.clone(), base64_encode(v)))
                        .collect(),
                },
                fallback: fallback.clone(),
            },
            Action::DropItem { pos, item, velocity } => Self::DropItem {
                pos: *pos,
                velocity: *velocity,
                item: WireItemBlob {
                    key: item.key.clone(),
                    count: item.count,
                    components: item
                        .components
                        .iter()
                        .map(|(k, v)| (k.clone(), base64_encode(v)))
                        .collect(),
                },
            },
            Action::RemoveEntity { pos, uuid } => Self::RemoveEntity {
                pos: *pos,
                uuid: uuid.clone(),
            },
            Action::RemoveItemWithJarId {
                pos,
                jar,
                below_epoch,
            } => Self::RemoveItemWithJarId {
                pos: *pos,
                jar: jar.to_string(),
                below_epoch: *below_epoch,
            },
            Action::RemoveItemEntity { pos, uuid } => Self::RemoveItemEntity {
                pos: *pos,
                uuid: uuid.clone(),
            },
        }
    }

    fn into_action(self) -> Result<Action, CoreError> {
        match self {
            Self::SetBlock { pos, state } => Ok(Action::SetBlock { pos, state }),
            Self::SetBlockEntity { pos, nbt } => Ok(Action::SetBlockEntity {
                pos,
                nbt: base64_decode(&nbt)?,
            }),
            Self::ClearBlocksIf { positions, only_if } => {
                Ok(Action::ClearBlocksIf { positions, only_if })
            }
            Self::SpawnEntity {
                pos,
                yaw,
                pitch,
                entity,
            } => Ok(Action::SpawnEntity {
                pos,
                yaw,
                pitch,
                entity,
            }),
            Self::InsertItem {
                pos,
                item,
                fallback,
            } => {
                let mut components = Vec::with_capacity(item.components.len());
                for (k, v_b64) in item.components {
                    components.push((k, base64_decode(&v_b64)?));
                }
                Ok(Action::InsertItem {
                    pos,
                    item: ItemBlob {
                        key: item.key,
                        count: item.count,
                        components,
                    },
                    fallback,
                })
            }
            Self::RemoveEntity { pos, uuid } => Ok(Action::RemoveEntity { pos, uuid }),
            Self::RemoveItemWithJarId {
                pos,
                jar,
                below_epoch,
            } => Ok(Action::RemoveItemWithJarId {
                pos,
                jar: JarId::parse(&jar)
                    .ok_or_else(|| CoreError::Parse(format!("invalid jar id '{jar}'")))?,
                below_epoch,
            }),
            Self::RemoveItemEntity { pos, uuid } => Ok(Action::RemoveItemEntity { pos, uuid }),
            Self::DropItem { pos, item, velocity } => {
                let mut components = Vec::with_capacity(item.components.len());
                for (k, v_b64) in item.components {
                    components.push((k, base64_decode(&v_b64)?));
                }
                Ok(Action::DropItem {
                    pos,
                    item: ItemBlob {
                        key: item.key,
                        count: item.count,
                        components,
                    },
                    velocity,
                })
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base64_rfc4648_vectors_and_invalid_inputs() {
        let vectors: &[(&[u8], &str)] = &[
            (b"", ""),
            (b"f", "Zg=="),
            (b"fo", "Zm8="),
            (b"foo", "Zm9v"),
            (b"foob", "Zm9vYg=="),
            (b"fooba", "Zm9vYmE="),
            (b"foobar", "Zm9vYmFy"),
            (&[0x00, 0xFF, 0x80, 0x7F, 0x0A], "AP+Afw=="),
        ];
        // Note: check actual encoding for binary vector via roundtrip
        for &(raw, expected) in &vectors[..7] {
            let enc = base64_encode(raw);
            assert_eq!(enc, expected);
            let dec = base64_decode(&enc).unwrap();
            assert_eq!(dec, raw);
        }
        let bin: Vec<u8> = (0..=255u8).collect();
        let enc = base64_encode(&bin);
        assert_eq!(base64_decode(&enc).unwrap(), bin);

        assert!(base64_decode("abc").is_err());
        assert!(base64_decode("!!!!").is_err());
        assert!(base64_decode("Z=== ").is_err());
        assert!(base64_decode("Zg==Zg==").is_err());
        // Non-zero trailing padding bits
        assert!(base64_decode("Zh==").is_err());
    }

    fn push_nbt_name(buf: &mut Vec<u8>, name: &str) {
        buf.extend_from_slice(&(name.len() as u16).to_be_bytes());
        buf.extend_from_slice(name.as_bytes());
    }

    fn build_chest_nbt(x: i32, y: i32, z: i32) -> Vec<u8> {
        let mut nbt = Vec::new();
        nbt.push(10); // unnamed TAG_Compound
        // TAG_String "id" = "minecraft:chest"
        nbt.push(8);
        push_nbt_name(&mut nbt, "id");
        push_nbt_name(&mut nbt, "minecraft:chest");
        // Nested compound with its OWN x/y/z that MUST NOT be patched
        nbt.push(10);
        push_nbt_name(&mut nbt, "nested");
        nbt.push(3);
        push_nbt_name(&mut nbt, "x");
        nbt.extend_from_slice(&999i32.to_be_bytes());
        nbt.push(0); // end nested
        // TAG_List "Items" of 1 compound
        nbt.push(9);
        push_nbt_name(&mut nbt, "Items");
        nbt.push(10); // element type Compound
        nbt.extend_from_slice(&1i32.to_be_bytes()); // length 1
        nbt.push(1); // TAG_Byte "Slot" = 0
        push_nbt_name(&mut nbt, "Slot");
        nbt.push(0);
        nbt.push(0); // end item compound
        // Top-level x, y, z
        nbt.push(3);
        push_nbt_name(&mut nbt, "x");
        nbt.extend_from_slice(&x.to_be_bytes());
        nbt.push(3);
        push_nbt_name(&mut nbt, "y");
        nbt.extend_from_slice(&y.to_be_bytes());
        nbt.push(3);
        push_nbt_name(&mut nbt, "z");
        nbt.extend_from_slice(&z.to_be_bytes());
        nbt.push(0); // end root compound
        nbt
    }

    #[test]
    fn patch_nbt_xyz_overwrites_top_level_only_and_rejects_malformed() {
        let orig = build_chest_nbt(10, 64, -20);
        let patched = patch_nbt_xyz(&orig, [344, 70, 512]).unwrap();
        let expected = build_chest_nbt(344, 70, 512);
        assert_eq!(patched, expected);

        // Empty compound is valid and unchanged.
        assert_eq!(patch_nbt_xyz(&[10, 0], [1, 2, 3]).unwrap(), vec![10, 0]);

        // Malformed inputs return Err, never panic.
        assert!(patch_nbt_xyz(&[], [0, 0, 0]).is_err());
        assert!(patch_nbt_xyz(&[8, 0], [0, 0, 0]).is_err()); // not TAG_Compound
        assert!(patch_nbt_xyz(&[10], [0, 0, 0]).is_err()); // missing TAG_End
        assert!(patch_nbt_xyz(&[10, 0, 0], [0, 0, 0]).is_err()); // trailing byte
        assert!(patch_nbt_xyz(&[10, 99, 0, 0, 0], [0, 0, 0]).is_err()); // unknown tag id
        assert!(patch_nbt_xyz(&orig[..orig.len() - 3], [1, 2, 3]).is_err()); // truncated
    }

    #[test]
    fn negative_coordinate_chunk_derivation() {
        let cases = [
            (0, 0, (0, 0)),
            (15, 15, (0, 0)),
            (16, 16, (1, 1)),
            (-1, -1, (-1, -1)),
            (-16, -16, (-1, -1)),
            (-17, -17, (-2, -2)),
        ];
        for (x, z, expected) in cases {
            let a = Action::SetBlock {
                pos: [x, 64, z],
                state: "minecraft:stone".to_owned(),
            };
            assert_eq!(a.chunk_coords(), expected);
        }

        let spawn_neg = Action::SpawnEntity {
            pos: [-0.1, 64.0, -16.1],
            yaw: 0.0,
            pitch: 0.0,
            entity: EntityBlob {
                type_key: "minecraft:pig".to_owned(),
                data: Vec::new(),
            },
        };
        assert_eq!(spawn_neg.chunk_coords(), (-1, -2));
        let drop_neg = Action::DropItem {
            pos: [-16.5, 64.5, -0.5],
            item: ItemBlob {
                key: "minecraft:glass".to_owned(),
                count: 1,
                components: Vec::new(),
            },
            velocity: None,
        };
        assert_eq!(drop_neg.chunk_coords(), (-2, -1));
    }

    #[test]
    fn has_set_block_entity_at_matches_only_the_exact_position() {
        let mut q = Queue::new();
        q.push("w", Action::SetBlockEntity { pos: [17, 70, -5], nbt: vec![1] });
        q.push("w", Action::SetBlock { pos: [18, 70, -5], state: "minecraft:stone".into() });
        assert!(q.has_set_block_entity_at("w", [17, 70, -5]));
        assert!(!q.has_set_block_entity_at("w", [18, 70, -5]), "a SetBlock is not a block entity");
        assert!(!q.has_set_block_entity_at("w", [17, 71, -5]));
        assert!(!q.has_set_block_entity_at("other", [17, 70, -5]));
        let taken = q.take_chunk("w", 1, -1);
        assert_eq!(taken.len(), 2);
        assert!(!q.has_set_block_entity_at("w", [17, 70, -5]));
    }

    #[test]
    fn queue_push_take_requeue_has_pending_and_json_roundtrip_all_variants() {
        let mut q = Queue::new();
        assert!(q.is_empty());
        assert!(!q.take_dirty());

        let id1 = q.push_at(
            "world_in_a_jar",
            10,
            Action::SetBlock {
                pos: [-17, 65, 32],
                state: "minecraft:oak_stairs[facing=east,half=bottom]".to_owned(),
            },
        );
        let id2 = q.push_at(
            "world_in_a_jar",
            11,
            Action::SetBlockEntity {
                pos: [-17, 65, 32],
                nbt: build_chest_nbt(-17, 65, 32),
            },
        );
        let id3 = q.push_at(
            "world_in_a_jar",
            12,
            Action::ClearBlocksIf {
                positions: vec![[-18, 65, 33], [-19, 65, 34]],
                only_if: "minecraft:tinted_glass".to_owned(),
            },
        );
        let id4 = q.push_at(
            "overworld",
            13,
            Action::SpawnEntity {
                pos: [100.5, 70.0, -25.25],
                yaw: 90.0,
                pitch: -15.0,
                entity: EntityBlob {
                    type_key: "minecraft:cow".to_owned(),
                    data: vec![("custom_name".to_owned(), "Bessie".to_owned())],
                },
            },
        );
        let id5 = q.push_at(
            "overworld",
            14,
            Action::InsertItem {
                pos: [100, 70, -26],
                item: ItemBlob {
                    key: "minecraft:diamond".to_owned(),
                    count: 5,
                    components: vec![("custom_name".to_owned(), vec![1, 2, 3, 4])],
                },
                fallback: ItemFallback::DropAt {
                    pos: [100.5, 71.0, -25.5],
                },
            },
        );
        let id_drop = q.push_at(
            "overworld",
            15,
            Action::DropItem {
                pos: [100.5, 71.5, -25.5],
                item: ItemBlob {
                    key: "minecraft:glass".to_owned(),
                    count: 1,
                    components: vec![("custom_data".to_owned(), vec![10, 0])],
                },
                velocity: None,
            },
        );
        let id_remove = q.push_at(
            "overworld",
            16,
            Action::RemoveEntity {
                pos: [-3.5, 64.0, 130.25],
                uuid: "00112233445566778899aabbccddeeff".to_owned(),
            },
        );
        let id_rm_item = q.push_at(
            "overworld",
            17,
            Action::RemoveItemWithJarId {
                pos: [-17, 64, 129],
                jar: JarId::from_u128(0x1234_5678_9abc_def0_1234_5678_9abc_def0),
                below_epoch: 3,
            },
        );
        let id_rm_entity = q.push_at(
            "overworld",
            18,
            Action::RemoveItemEntity {
                pos: [-3.5, 64.0, 131.25],
                uuid: "ffeeddccbbaa99887766554433221100".to_owned(),
            },
        );
        q.mark_stuck(
            "overworld",
            Entry {
                id: 99,
                created_tick_epoch: 5,
                attempts: 600,
                action: Action::InsertItem {
                    pos: [0, 64, 0],
                    item: ItemBlob {
                        key: "minecraft:emerald".to_owned(),
                        count: 1,
                        components: Vec::new(),
                    },
                    fallback: ItemFallback::Keep,
                },
            },
            "container full",
        );

        assert_eq!(q.len(), 9);
        // The two plan-12 removals are indexed by the chunk of their position (floor division).
        assert!(q.has_pending("overworld", -2, 8));
        assert!(q.has_pending("overworld", -1, 8));
        assert!(q.has_pending("world_in_a_jar", -2, 2));
        assert!(q.has_pending("overworld", 6, -2));
        // RemoveEntity is indexed by the chunk of its position (floor division, negative x).
        assert!(q.has_pending("overworld", -1, 8));
        assert!(!q.has_pending("overworld", 0, 0));
        assert!(q.take_dirty());
        assert!(!q.take_dirty());

        // JSON roundtrip
        let json = q.to_json().unwrap();
        let mut restored = Queue::from_json(&json).unwrap();
        assert_eq!(restored, q);
        assert!(!restored.is_dirty());

        // Take chunk preserves push order and updates has_pending
        let taken = restored.take_chunk("world_in_a_jar", -2, 2);
        let ids: Vec<u64> = taken.iter().map(|e| e.id).collect();
        assert_eq!(ids, vec![id1, id2, id3]);
        assert!(!restored.has_pending("world_in_a_jar", -2, 2));
        assert_eq!(restored.len(), 6);

        // Push a new entry while chunk is taken, then requeue: requeued entries must come first (E4)
        let id6 = restored.push(
            "world_in_a_jar",
            Action::SetBlock {
                pos: [-17, 66, 32],
                state: "minecraft:stone".to_owned(),
            },
        );
        restored.requeue("world_in_a_jar", taken);
        assert!(restored.has_pending("world_in_a_jar", -2, 2));
        let re_taken = restored.take_chunk("world_in_a_jar", -2, 2);
        let re_ids: Vec<u64> = re_taken.iter().map(|e| e.id).collect();
        assert_eq!(re_ids, vec![id1, id2, id3, id6]);

        // remove_by_id
        assert!(restored.remove_by_id(id4));
        assert!(restored.remove_by_id(id5));
        assert!(restored.remove_by_id(id_drop));
        assert!(!restored.has_pending("overworld", 6, -2));
        assert!(restored.remove_by_id(id_remove));
        assert!(restored.remove_by_id(id_rm_item));
        assert!(restored.remove_by_id(id_rm_entity));
        assert!(restored.is_empty());
    }

    #[test]
    fn legacy_bare_world_of_a_queued_action_means_the_overworld() {
        let mut q = Queue::new();
        q.push("world", Action::SetBlock { pos: [1, 64, 2], state: "minecraft:stone".into() });
        let legacy = q.to_json().unwrap();
        assert!(legacy.contains("\"world\""));
        let mut back = Queue::from_json(&legacy).unwrap();
        assert!(back.has_pending("world|minecraft:overworld", 0, 0));
        assert!(!back.has_pending("world", 0, 0));
        assert_eq!(back.take_chunk("world|minecraft:overworld", 0, 0).len(), 1);
    }

    #[test]
    fn drop_item_velocity_roundtrips_and_an_entry_without_one_drops_naturally() {
        let blob = || ItemBlob {
            key: "minecraft:cobblestone".to_owned(),
            count: 20,
            components: Vec::new(),
        };
        let mut q = Queue::new();
        q.push(
            "world|minecraft:overworld",
            Action::DropItem { pos: [1.5, 64.0, 2.5], item: blob(), velocity: Some([0.0, 0.05, -0.18]) },
        );
        q.push("world|minecraft:overworld", Action::DropItem { pos: [3.5, 64.0, 2.5], item: blob(), velocity: None });
        let json = q.to_json().unwrap();
        // An entry without a velocity is written as before plan 16 (no `velocity` key).
        assert_eq!(json.matches("velocity").count(), 1);
        let mut back = Queue::from_json(&json).unwrap();
        let velocities: Vec<Option<[f64; 3]>> = back
            .take_chunk("world|minecraft:overworld", 0, 0)
            .into_iter()
            .map(|e| match e.action {
                Action::DropItem { velocity, .. } => velocity,
                other => panic!("unexpected {other:?}"),
            })
            .collect();
        assert_eq!(velocities, vec![Some([0.0, 0.05, -0.18]), None]);
    }

    #[test]
    fn ticket_work_skips_entity_actions_and_forced_chunks_roundtrip() {
        let w = "world|minecraft:overworld";
        let mut q = Queue::new();
        q.push(w, Action::RemoveItemEntity { pos: [1.0, 64.0, 1.0], uuid: "00".repeat(16) });
        q.push(
            w,
            Action::SpawnEntity {
                pos: [2.0, 64.0, 2.0],
                yaw: 0.0,
                pitch: 0.0,
                entity: EntityBlob { type_key: "minecraft:zombie".to_owned(), data: Vec::new() },
            },
        );
        assert!(q.has_pending(w, 0, 0));
        assert!(!q.has_ticket_work(w, 0, 0), "entity actions alone never take a ticket");
        q.push(w, Action::SetBlock { pos: [3, 64, 3], state: "minecraft:stone".to_owned() });
        assert!(q.has_ticket_work(w, 0, 0));
        assert!(!q.has_ticket_work(w, 5, 5));
        assert!(!q.has_ticket_work("other", 0, 0));

        // An old file has no `forced` key; an empty set writes none.
        assert!(!q.to_json().unwrap().contains("forced"));
        assert!(q.forced_is_empty());
        let _ = q.take_dirty();
        assert!(q.note_forced(w, 0, 0));
        assert!(!q.note_forced(w, 0, 0));
        assert!(q.note_forced(w, -3, 7));
        assert!(q.take_dirty());
        let back = Queue::from_json(&q.to_json().unwrap()).unwrap();
        assert_eq!(back.forced(), vec![(w.to_owned(), -3, 7), (w.to_owned(), 0, 0)]);
        let mut back = back;
        assert!(back.forget_forced(w, 0, 0));
        assert!(!back.forget_forced(w, 0, 0));
        assert_eq!(back.forced(), vec![(w.to_owned(), -3, 7)]);
        assert_eq!(back.len(), 3, "entries survive next to the forced list");
    }
}
