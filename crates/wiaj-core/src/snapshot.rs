//! Pure interior snapshot model, bit-packed sections, state facts, and assembly composition.
//!
//! Plan 04 Requirements A1, A2, A3, A5, and D4 (`block_entities`).

use std::collections::{BTreeMap, HashMap};
use std::mem::size_of;

use crate::assembly::Cell;
use crate::boundary::InteriorBoundary;
use crate::error::CoreError;
use crate::interior_geo::CellGeo;

/// Block state id representing `minecraft:air`.
///
/// Absent sections in a [`Snapshot`] are treated as uniformly `AIR_STATE`.
pub const AIR_STATE: u16 = 0;

/// Number of blocks in one 16×16×16 section.
pub const SECTION_VOLUME: usize = 4096;

/// Edge length of a cubic snapshot section.
pub const SECTION_SIZE: i32 = 16;

const FNV_OFFSET_BASIS: u64 = 0xcbf2_9ce4_8422_2325;
const FNV_PRIME: u64 = 0x0000_0100_0000_01b3;

/// Computes the within-section block index `i = (y << 8) | (z << 4) | x`.
///
/// Returns `None` if any coordinate is outside `0..16`.
#[inline]
#[must_use]
pub const fn section_index(x: usize, y: usize, z: usize) -> Option<u16> {
    if x < 16 && y < 16 && z < 16 {
        Some(((y << 8) | (z << 4) | x) as u16)
    } else {
        None
    }
}

/// Converts a snapshot-local block coordinate `[lx, ly, lz]` to `(section_key, within_section_index)`.
///
/// Returns `None` if any coordinate is negative or the section coordinate overflows `i16`.
#[inline]
#[must_use]
pub fn local_to_section(l: [i32; 3]) -> Option<([i16; 3], u16)> {
    if l[0] < 0 || l[1] < 0 || l[2] < 0 {
        return None;
    }
    let sx = i16::try_from(l[0] >> 4).ok()?;
    let sy = i16::try_from(l[1] >> 4).ok()?;
    let sz = i16::try_from(l[2] >> 4).ok()?;
    let ix = (l[0] & 15) as usize;
    let iy = (l[1] & 15) as usize;
    let iz = (l[2] & 15) as usize;
    let idx = section_index(ix, iy, iz)?;
    Some(([sx, sy, sz], idx))
}

/// Compact growable bit vector used by [`StateFacts`].
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct BitVec {
    words: Vec<u64>,
    len: usize,
}

impl BitVec {
    /// Creates an empty bit vector.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            words: Vec::new(),
            len: 0,
        }
    }

    /// Number of bits logically tracked (one past the highest index ever set).
    #[must_use]
    pub const fn len(&self) -> usize {
        self.len
    }

    /// Returns `true` if no bits have been set.
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// Reads the bit at `index`, returning `false` if out of bounds.
    #[inline]
    #[must_use]
    pub fn get(&self, index: usize) -> bool {
        let word_idx = index >> 6;
        let bit = index & 63;
        match self.words.get(word_idx) {
            Some(&word) => ((word >> bit) & 1) != 0,
            None => false,
        }
    }

    /// Sets the bit at `index` to `value`, growing storage if needed.
    #[inline]
    pub fn set(&mut self, index: usize, value: bool) {
        let word_idx = index >> 6;
        let bit = index & 63;
        if word_idx >= self.words.len() {
            self.words.resize(word_idx.saturating_add(1), 0);
        }
        if let Some(word) = self.words.get_mut(word_idx) {
            let mask = 1u64 << bit;
            if value {
                *word |= mask;
            } else {
                *word &= !mask;
            }
        }
        let next_len = index.saturating_add(1);
        if next_len > self.len {
            self.len = next_len;
        }
    }

    /// Approximate heap memory used in bytes.
    #[must_use]
    pub fn memory_bytes(&self) -> usize {
        self.words.capacity().saturating_mul(size_of::<u64>())
    }
}

/// Pure container of per-block-state boolean facts indexed by runtime block state id.
///
/// Filled lazily by the plugin palette layer (`src/interior/palette.rs`) and consumed by the
/// scanner and preview systems.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct StateFacts {
    /// Whether this state id has already been queried from the host.
    pub known: BitVec,
    /// Whether this state id represents air.
    pub air: BitVec,
    /// Whether blocks of this state id carry a block entity.
    pub has_block_entity: BitVec,
    /// Whether the preview facts below (`occluding`, `renderable_exterior`) were recorded for
    /// this state id (Plan 09 A1).
    pub preview_known: BitVec,
    /// Equivalent of Bukkit `Material.isOccluding()`: a full opaque cube (Plan 09 A1; the plugin
    /// derives it from the host's `is-full-cube && opacity >= 15`).
    pub occluding: BitVec,
    /// spec04 §8.6 `renderable(.., includeGlass = false)`: not air, not `minecraft:glass`, not
    /// `minecraft:barrier`, not `minecraft:structure_void` (Plan 09 A1).
    pub renderable_exterior: BitVec,
    /// spec04 §8.6 `renderable(.., includeGlass = true)`: not air, not `minecraft:barrier`, not
    /// `minecraft:structure_void` (glass **is** drawn; Plan 10 A1).
    pub renderable_interior: BitVec,
}

impl StateFacts {
    /// Creates an empty [`StateFacts`] table with state id `0` pre-marked as air.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Returns whether facts for `state_id` have been recorded.
    #[inline]
    #[must_use]
    pub fn is_known(&self, state_id: u16) -> bool {
        self.known.get(usize::from(state_id))
    }

    /// Returns whether `state_id` is recorded as air.
    #[inline]
    #[must_use]
    pub fn is_air(&self, state_id: u16) -> bool {
        self.air.get(usize::from(state_id))
    }

    /// Returns whether `state_id` is recorded as having a block entity.
    #[inline]
    #[must_use]
    pub fn has_block_entity(&self, state_id: u16) -> bool {
        self.has_block_entity.get(usize::from(state_id))
    }

    /// Records the facts for `state_id`.
    #[inline]
    pub fn record(&mut self, state_id: u16, is_air: bool, has_block_entity: bool) {
        let idx = usize::from(state_id);
        self.known.set(idx, true);
        self.air.set(idx, is_air);
        self.has_block_entity.set(idx, has_block_entity);
    }

    /// Returns whether the preview facts for `state_id` have been recorded.
    #[inline]
    #[must_use]
    pub fn is_preview_known(&self, state_id: u16) -> bool {
        self.preview_known.get(usize::from(state_id))
    }

    /// Returns whether `state_id` is occluding (`Material.isOccluding`). Air (id 0) never is.
    #[inline]
    #[must_use]
    pub fn is_occluding(&self, state_id: u16) -> bool {
        self.occluding.get(usize::from(state_id))
    }

    /// Returns whether `state_id` is drawn in the exterior miniature.
    #[inline]
    #[must_use]
    pub fn is_renderable_exterior(&self, state_id: u16) -> bool {
        self.renderable_exterior.get(usize::from(state_id))
    }

    /// Returns whether `state_id` is drawn in the interior view of the outside world (glass
    /// included).
    #[inline]
    #[must_use]
    pub fn is_renderable_interior(&self, state_id: u16) -> bool {
        self.renderable_interior.get(usize::from(state_id))
    }

    /// Records the interior-view `renderable(includeGlass = true)` fact of `state_id`
    /// (Plan 10 A1; stored next to [`StateFacts::record_preview`]).
    #[inline]
    pub fn record_renderable_interior(&mut self, state_id: u16, renderable: bool) {
        self.renderable_interior.set(usize::from(state_id), renderable);
    }

    /// Records the preview facts for `state_id` (Plan 09 A1).
    #[inline]
    pub fn record_preview(&mut self, state_id: u16, occluding: bool, renderable_exterior: bool) {
        let idx = usize::from(state_id);
        self.preview_known.set(idx, true);
        self.occluding.set(idx, occluding);
        self.renderable_exterior.set(idx, renderable_exterior);
    }
}

/// Bit-packed 16×16×16 cube of runtime block state ids in snapshot-local coordinates.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Section {
    /// All 4096 blocks hold the same state id.
    Uniform(u16),
    /// Paletted bit-packed storage with `bits` in `{1, 2, 4, 8, 16}`.
    Paletted {
        /// Distinct block state ids referenced by `data`.
        palette: Vec<u16>,
        /// Bits per entry (`1`, `2`, `4`, `8`, or `16`).
        bits: u8,
        /// Packed 64-bit words (`4096 / (64 / bits)` words).
        data: Vec<u64>,
    },
}

impl Section {
    /// Builds a compact [`Section`] from a flat 4096-element array in `i = (y<<8)|(z<<4)|x` order.
    #[must_use]
    pub fn from_states(states: &[u16; SECTION_VOLUME]) -> Self {
        let first = states.first().copied().unwrap_or(AIR_STATE);
        if states.iter().all(|&s| s == first) {
            return Self::Uniform(first);
        }

        let mut palette: Vec<u16> = Vec::with_capacity(16);
        let mut index_map: HashMap<u16, u16> = HashMap::new();
        let mut indices = [0u16; SECTION_VOLUME];

        for (slot, &state) in indices.iter_mut().zip(states.iter()) {
            let pidx = if let Some(&existing) = index_map.get(&state) {
                existing
            } else {
                let next = palette.len() as u16;
                palette.push(state);
                index_map.insert(state, next);
                next
            };
            *slot = pidx;
        }

        let bits = bits_for_palette_len(palette.len());
        let data = pack_indices(&indices, bits);
        Self::Paletted {
            palette,
            bits,
            data,
        }
    }

    /// Reads the block state at `i = (y<<8)|(z<<4)|x`, returning `AIR_STATE` if out of range.
    #[inline]
    #[must_use]
    pub fn get(&self, i: u16) -> u16 {
        let idx = usize::from(i);
        if idx >= SECTION_VOLUME {
            return AIR_STATE;
        }
        match self {
            Self::Uniform(state) => *state,
            Self::Paletted {
                palette,
                bits,
                data,
            } => {
                let pidx = read_packed(data, *bits, idx);
                palette.get(usize::from(pidx)).copied().unwrap_or(AIR_STATE)
            }
        }
    }

    /// Sets the block state at `i = (y<<8)|(z<<4)|x`.
    ///
    /// Returns `true` if the logical block value changed, `false` if unchanged or out of range.
    /// Automatically grows the palette, re-packs at 1/2/4/8/16 bits, and collapses back to
    /// [`Section::Uniform`] if all 4096 blocks now hold the same state.
    pub fn set(&mut self, i: u16, state: u16) -> bool {
        let idx = usize::from(i);
        if idx >= SECTION_VOLUME {
            return false;
        }

        match self {
            Self::Uniform(cur) => {
                if *cur == state {
                    return false;
                }
                let old = *cur;
                let bits = 1u8;
                let mut data = vec![0u64; words_for_bits(bits)];
                write_packed(&mut data, bits, idx, 1);
                *self = Self::Paletted {
                    palette: vec![old, state],
                    bits,
                    data,
                };
                true
            }
            Self::Paletted {
                palette,
                bits,
                data,
            } => {
                let cur_pidx = read_packed(data, *bits, idx);
                let cur_state = palette
                    .get(usize::from(cur_pidx))
                    .copied()
                    .unwrap_or(AIR_STATE);
                if cur_state == state {
                    return false;
                }

                let target_pidx = match palette.iter().position(|&s| s == state) {
                    Some(pos) => pos as u16,
                    None => {
                        let new_pos = palette.len();
                        palette.push(state);
                        let needed_bits = bits_for_palette_len(palette.len());
                        if needed_bits > *bits {
                            *data = repack_words(data, *bits, needed_bits);
                            *bits = needed_bits;
                        }
                        new_pos as u16
                    }
                };

                write_packed(data, *bits, idx, target_pidx);

                // Collapse immediately if all 4096 entries now hold `target_pidx`.
                let uniform_word = broadcast_word(*bits, target_pidx);
                if data.iter().all(|&w| w == uniform_word) {
                    *self = Self::Uniform(state);
                }
                true
            }
        }
    }

    /// Returns `true` if every block in this section is air (`Uniform(0)`).
    #[inline]
    #[must_use]
    pub const fn is_all_air(&self) -> bool {
        matches!(self, Self::Uniform(AIR_STATE))
    }

    /// Computes a 64-bit FNV-1a hash over the 4096 logical block states in index order `0..4096`.
    ///
    /// Independent of whether the section is `Uniform` or `Paletted`, and independent of palette
    /// ordering.
    #[must_use]
    pub fn hash(&self) -> u64 {
        let mut h = FNV_OFFSET_BASIS;
        match self {
            Self::Uniform(state) => {
                let bytes = state.to_le_bytes();
                for _ in 0..SECTION_VOLUME {
                    h ^= u64::from(bytes[0]);
                    h = h.wrapping_mul(FNV_PRIME);
                    h ^= u64::from(bytes[1]);
                    h = h.wrapping_mul(FNV_PRIME);
                }
            }
            Self::Paletted {
                palette,
                bits,
                data,
            } => {
                let b = usize::from(*bits);
                if !is_valid_bits(*bits) {
                    return Self::Uniform(AIR_STATE).hash();
                }
                let per_word = 64 / b;
                let mask = (1u64 << b) - 1;
                let mut remaining = SECTION_VOLUME;
                for &word in data {
                    let count = remaining.min(per_word);
                    let mut w = word;
                    for _ in 0..count {
                        let pidx = (w & mask) as usize;
                        let state = palette.get(pidx).copied().unwrap_or(AIR_STATE);
                        let bytes = state.to_le_bytes();
                        h ^= u64::from(bytes[0]);
                        h = h.wrapping_mul(FNV_PRIME);
                        h ^= u64::from(bytes[1]);
                        h = h.wrapping_mul(FNV_PRIME);
                        w >>= b;
                    }
                    remaining = remaining.saturating_sub(count);
                    if remaining == 0 {
                        break;
                    }
                }
                for _ in 0..remaining {
                    h ^= 0;
                    h = h.wrapping_mul(FNV_PRIME);
                    h ^= 0;
                    h = h.wrapping_mul(FNV_PRIME);
                }
            }
        }
        h
    }

    /// Counts the number of non-air blocks (`state != 0`) in this section.
    #[must_use]
    pub fn non_air_count(&self) -> u16 {
        match self {
            Self::Uniform(AIR_STATE) => 0,
            Self::Uniform(_) => SECTION_VOLUME as u16,
            Self::Paletted {
                palette,
                bits,
                data,
            } => {
                if !is_valid_bits(*bits) {
                    return 0;
                }
                let b = usize::from(*bits);
                let per_word = 64 / b;
                let mask = (1u64 << b) - 1;
                let mut count: u16 = 0;
                let mut remaining = SECTION_VOLUME;
                for &word in data {
                    let n = remaining.min(per_word);
                    let mut w = word;
                    for _ in 0..n {
                        let pidx = (w & mask) as usize;
                        let state = palette.get(pidx).copied().unwrap_or(AIR_STATE);
                        if state != AIR_STATE {
                            count = count.saturating_add(1);
                        }
                        w >>= b;
                    }
                    remaining = remaining.saturating_sub(n);
                    if remaining == 0 {
                        break;
                    }
                }
                count
            }
        }
    }

    /// Approximate memory footprint of this section in bytes (struct + heap buffers).
    #[must_use]
    pub fn memory_bytes(&self) -> usize {
        let base = size_of::<Self>();
        match self {
            Self::Uniform(_) => base,
            Self::Paletted { palette, data, .. } => base
                .saturating_add(palette.capacity().saturating_mul(size_of::<u16>()))
                .saturating_add(data.capacity().saturating_mul(size_of::<u64>())),
        }
    }

    /// Expands this section into a 4096-element state array in `i = (y<<8)|(z<<4)|x` order.
    pub fn unpack_into(&self, out: &mut [u16; SECTION_VOLUME]) {
        match self {
            Self::Uniform(state) => {
                out.fill(*state);
            }
            Self::Paletted {
                palette,
                bits,
                data,
            } => {
                if !is_valid_bits(*bits) {
                    out.fill(AIR_STATE);
                    return;
                }
                let b = usize::from(*bits);
                let per_word = 64 / b;
                let mask = (1u64 << b) - 1;
                let mut out_idx = 0usize;
                for &word in data {
                    let mut w = word;
                    for _ in 0..per_word {
                        if let Some(slot) = out.get_mut(out_idx) {
                            let pidx = (w & mask) as usize;
                            *slot = palette.get(pidx).copied().unwrap_or(AIR_STATE);
                        } else {
                            return;
                        }
                        out_idx = out_idx.saturating_add(1);
                        w >>= b;
                    }
                }
            }
        }
    }
}

#[inline]
const fn is_valid_bits(bits: u8) -> bool {
    matches!(bits, 1 | 2 | 4 | 8 | 16)
}

#[inline]
const fn bits_for_palette_len(len: usize) -> u8 {
    if len <= 2 {
        1
    } else if len <= 4 {
        2
    } else if len <= 16 {
        4
    } else if len <= 256 {
        8
    } else {
        16
    }
}

#[inline]
const fn words_for_bits(bits: u8) -> usize {
    let per_word = 64usize / (bits as usize);
    SECTION_VOLUME / per_word
}

#[inline]
fn read_packed(data: &[u64], bits: u8, idx: usize) -> u16 {
    if !is_valid_bits(bits) {
        return 0;
    }
    let b = usize::from(bits);
    let per_word = 64 / b;
    let word_idx = idx / per_word;
    let bit_off = (idx % per_word) * b;
    let mask = (1u64 << b) - 1;
    match data.get(word_idx) {
        Some(&word) => ((word >> bit_off) & mask) as u16,
        None => 0,
    }
}

#[inline]
fn write_packed(data: &mut [u64], bits: u8, idx: usize, value: u16) {
    if !is_valid_bits(bits) {
        return;
    }
    let b = usize::from(bits);
    let per_word = 64 / b;
    let word_idx = idx / per_word;
    let bit_off = (idx % per_word) * b;
    let mask = (1u64 << b) - 1;
    if let Some(word) = data.get_mut(word_idx) {
        *word = (*word & !(mask << bit_off)) | ((u64::from(value) & mask) << bit_off);
    }
}

#[inline]
fn broadcast_word(bits: u8, value: u16) -> u64 {
    if !is_valid_bits(bits) {
        return 0;
    }
    let b = usize::from(bits);
    let per_word = 64 / b;
    let mask = (1u64 << b) - 1;
    let v = u64::from(value) & mask;
    let mut word = 0u64;
    for slot in 0..per_word {
        word |= v << (slot * b);
    }
    word
}

fn pack_indices(indices: &[u16; SECTION_VOLUME], bits: u8) -> Vec<u64> {
    let b = usize::from(bits);
    let per_word = 64 / b;
    let mask = (1u64 << b) - 1;
    let word_count = SECTION_VOLUME / per_word;
    let mut data = vec![0u64; word_count];
    for (w_idx, word) in data.iter_mut().enumerate() {
        let base = w_idx * per_word;
        let mut acc = 0u64;
        for slot in 0..per_word {
            let v = indices.get(base + slot).copied().unwrap_or(0);
            acc |= (u64::from(v) & mask) << (slot * b);
        }
        *word = acc;
    }
    data
}

fn repack_words(old_data: &[u64], old_bits: u8, new_bits: u8) -> Vec<u64> {
    let mut new_data = vec![0u64; words_for_bits(new_bits)];
    for idx in 0..SECTION_VOLUME {
        let v = read_packed(old_data, old_bits, idx);
        write_packed(&mut new_data, new_bits, idx, v);
    }
    new_data
}

/// Interior snapshot of one jar cell in snapshot-local coordinates (`world - CellGeo.min`).
///
/// Serves both as the last-observed record of generated chunks and as the blueprint for chunks
/// not yet generated.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Snapshot {
    scale: i32,
    sections: HashMap<[i16; 3], Section>,
    /// Block entity NBT blobs keyed by snapshot-local block coordinate `[lx, ly, lz]`.
    pub block_entities: BTreeMap<[i32; 3], Vec<u8>>,
    version: u64,
    dirty: bool,
}

impl Snapshot {
    /// Creates an empty (all-air) snapshot for a jar with the given `scale`.
    #[must_use]
    pub fn new(scale: i32) -> Self {
        Self {
            scale,
            sections: HashMap::new(),
            block_entities: BTreeMap::new(),
            version: 0,
            dirty: false,
        }
    }

    /// Creates a snapshot from decoded parts (used by `snapshot_codec`).
    #[must_use]
    pub fn from_parts(
        scale: i32,
        sections: HashMap<[i16; 3], Section>,
        block_entities: BTreeMap<[i32; 3], Vec<u8>>,
    ) -> Self {
        let mut clean_sections = sections;
        clean_sections.retain(|_, sec| !sec.is_all_air());
        Self {
            scale,
            sections: clean_sections,
            block_entities,
            version: 0,
            dirty: false,
        }
    }

    /// Interior scale of this jar.
    #[inline]
    #[must_use]
    pub const fn scale(&self) -> i32 {
        self.scale
    }

    /// Monotonically incremented whenever a block or block entity changes.
    #[inline]
    #[must_use]
    pub const fn version(&self) -> u64 {
        self.version
    }

    /// Whether this snapshot has unsaved modifications.
    #[inline]
    #[must_use]
    pub const fn is_dirty(&self) -> bool {
        self.dirty
    }

    /// Marks this snapshot as needing persistence.
    #[inline]
    pub fn mark_dirty(&mut self) {
        self.dirty = true;
    }

    /// Clears the dirty flag after persistence succeeds.
    #[inline]
    pub fn clear_dirty(&mut self) {
        self.dirty = false;
    }

    /// Returns `true` if there are no non-air sections and no block entities.
    #[inline]
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.sections.is_empty() && self.block_entities.is_empty()
    }

    /// Borrows the non-air section map.
    #[inline]
    #[must_use]
    pub fn sections(&self) -> &HashMap<[i16; 3], Section> {
        &self.sections
    }

    /// Number of stored non-air sections.
    #[inline]
    #[must_use]
    pub fn section_count(&self) -> usize {
        self.sections.len()
    }

    /// Number of non-uniform (paletted) sections in this snapshot.
    #[must_use]
    pub fn non_uniform_section_count(&self) -> usize {
        self.sections
            .values()
            .filter(|s| matches!(s, Section::Paletted { .. }))
            .count()
    }

    /// Looks up a single section by section key.
    #[inline]
    #[must_use]
    pub fn section(&self, key: [i16; 3]) -> Option<&Section> {
        self.sections.get(&key)
    }

    /// Reads the block state at snapshot-local coordinate `l = [lx, ly, lz]`.
    ///
    /// Returns `AIR_STATE` (0) if out of range or absent.
    #[inline]
    #[must_use]
    pub fn get(&self, l: [i32; 3]) -> u16 {
        let Some((key, idx)) = local_to_section(l) else {
            return AIR_STATE;
        };
        match self.sections.get(&key) {
            Some(sec) => sec.get(idx),
            None => AIR_STATE,
        }
    }

    /// Sets the block state at snapshot-local coordinate `l = [lx, ly, lz]`.
    ///
    /// Returns `true` if the block state changed. Removes sections that become all-air.
    pub fn set(&mut self, l: [i32; 3], state: u16) -> bool {
        let Some((key, idx)) = local_to_section(l) else {
            return false;
        };

        if let Some(sec) = self.sections.get_mut(&key) {
            if !sec.set(idx, state) {
                return false;
            }
            if sec.is_all_air() {
                self.sections.remove(&key);
            }
            self.version = self.version.wrapping_add(1);
            self.dirty = true;
            true
        } else {
            if state == AIR_STATE {
                return false;
            }
            let mut sec = Section::Uniform(AIR_STATE);
            sec.set(idx, state);
            self.sections.insert(key, sec);
            self.version = self.version.wrapping_add(1);
            self.dirty = true;
            true
        }
    }

    /// Replaces an entire 16³ section from a scanned block buffer.
    ///
    /// Bumps `version` and sets `dirty = true` only when the logical content hash actually changed.
    /// All-air buffers remove the section from the map.
    pub fn replace_section(&mut self, key: [i16; 3], states: &[u16; SECTION_VOLUME]) -> bool {
        let next = Section::from_states(states);
        if next.is_all_air() {
            if self.sections.remove(&key).is_some() {
                self.version = self.version.wrapping_add(1);
                self.dirty = true;
                return true;
            }
            return false;
        }

        let new_hash = next.hash();
        let unchanged = self
            .sections
            .get(&key)
            .is_some_and(|old| old.hash() == new_hash);
        if unchanged {
            return false;
        }
        self.sections.insert(key, next);
        self.version = self.version.wrapping_add(1);
        self.dirty = true;
        true
    }

    /// Inserts or updates a block entity NBT blob at snapshot-local `pos`.
    ///
    /// Returns `true` if the stored bytes changed.
    pub fn set_block_entity(&mut self, pos: [i32; 3], nbt: Vec<u8>) -> bool {
        if pos[0] < 0 || pos[1] < 0 || pos[2] < 0 {
            return false;
        }
        if self.block_entities.get(&pos).is_some_and(|cur| *cur == nbt) {
            return false;
        }
        self.block_entities.insert(pos, nbt);
        self.version = self.version.wrapping_add(1);
        self.dirty = true;
        true
    }

    /// Removes a block entity NBT blob at snapshot-local `pos`, returning `true` if one existed.
    pub fn remove_block_entity(&mut self, pos: [i32; 3]) -> bool {
        if self.block_entities.remove(&pos).is_some() {
            self.version = self.version.wrapping_add(1);
            self.dirty = true;
            true
        } else {
            false
        }
    }

    /// Removes block entity entries located inside `section_key` for which `keep(local_pos)` is false.
    ///
    /// Returns `true` if any entry was removed.
    pub fn prune_block_entities_in_section<F>(&mut self, section_key: [i16; 3], mut keep: F) -> bool
    where
        F: FnMut([i32; 3]) -> bool,
    {
        let x0 = i32::from(section_key[0]) << 4;
        let y0 = i32::from(section_key[1]) << 4;
        let z0 = i32::from(section_key[2]) << 4;
        let x1 = x0 + 15;
        let y1 = y0 + 15;
        let z1 = z0 + 15;

        let mut to_remove = Vec::new();
        for &pos in self.block_entities.keys() {
            if pos[0] >= x0
                && pos[0] <= x1
                && pos[1] >= y0
                && pos[1] <= y1
                && pos[2] >= z0
                && pos[2] <= z1
                && !keep(pos)
            {
                to_remove.push(pos);
            }
        }
        if to_remove.is_empty() {
            return false;
        }
        for pos in to_remove {
            self.block_entities.remove(&pos);
        }
        self.version = self.version.wrapping_add(1);
        self.dirty = true;
        true
    }

    /// Returns all snapshot-local section keys overlapping the inclusive local block bounds
    /// `(min_local, max_local)` in deterministic `(sy, sz, sx)` order.
    #[must_use]
    pub fn section_keys_in_bounds(bounds: ([i32; 3], [i32; 3])) -> Vec<[i16; 3]> {
        let (min_b, max_b) = bounds;
        if min_b[0] > max_b[0] || min_b[1] > max_b[1] || min_b[2] > max_b[2] {
            return Vec::new();
        }
        let sx0 = (min_b[0].max(0)) >> 4;
        let sy0 = (min_b[1].max(0)) >> 4;
        let sz0 = (min_b[2].max(0)) >> 4;
        let sx1 = (max_b[0].max(0)) >> 4;
        let sy1 = (max_b[1].max(0)) >> 4;
        let sz1 = (max_b[2].max(0)) >> 4;
        if sx0 > sx1 || sy0 > sy1 || sz0 > sz1 {
            return Vec::new();
        }
        let mut keys = Vec::new();
        for sy in sy0..=sy1 {
            let Ok(sy16) = i16::try_from(sy) else {
                continue;
            };
            for sz in sz0..=sz1 {
                let Ok(sz16) = i16::try_from(sz) else {
                    continue;
                };
                for sx in sx0..=sx1 {
                    let Ok(sx16) = i16::try_from(sx) else {
                        continue;
                    };
                    keys.push([sx16, sy16, sz16]);
                }
            }
        }
        keys
    }

    /// Returns all snapshot-local section keys covering `geo`'s assembly bounding box.
    #[must_use]
    pub fn section_keys_for_geo(geo: &CellGeo) -> Vec<[i16; 3]> {
        if geo.scale <= 0 {
            return Vec::new();
        }
        let (min_w, max_w) = geo.block_bounds();
        let min_l = [
            min_w[0].saturating_sub(geo.min[0]),
            min_w[1].saturating_sub(geo.min[1]),
            min_w[2].saturating_sub(geo.min[2]),
        ];
        let max_l = [
            max_w[0].saturating_sub(geo.min[0]),
            max_w[1].saturating_sub(geo.min[1]),
            max_w[2].saturating_sub(geo.min[2]),
        ];
        Self::section_keys_in_bounds((min_l, max_l))
    }

    /// Approximate memory usage in bytes (struct + section map + sections + block entities).
    #[must_use]
    pub fn memory_bytes(&self) -> usize {
        let mut total = size_of::<Self>();
        // HashMap bucket table overhead + entries.
        total = total.saturating_add(
            self.sections
                .capacity()
                .saturating_mul(size_of::<([i16; 3], Section)>().saturating_add(8)),
        );
        for sec in self.sections.values() {
            // Section heap allocations (avoid double-counting size_of::<Section> already in bucket).
            match sec {
                Section::Uniform(_) => {}
                Section::Paletted { palette, data, .. } => {
                    total = total
                        .saturating_add(palette.capacity().saturating_mul(size_of::<u16>()))
                        .saturating_add(data.capacity().saturating_mul(size_of::<u64>()));
                }
            }
        }
        for nbt in self.block_entities.values() {
            total = total
                .saturating_add(size_of::<([i32; 3], Vec<u8>)>().saturating_add(16))
                .saturating_add(nbt.capacity());
        }
        total
    }

    fn insert_section_raw(&mut self, key: [i16; 3], section: Section) {
        if section.is_all_air() {
            self.sections.remove(&key);
        } else {
            self.sections.insert(key, section);
        }
        self.version = self.version.wrapping_add(1);
        self.dirty = true;
    }
}

/// One borrowed source contribution to [`compose`].
#[derive(Clone, Copy, Debug)]
pub struct ComposePart<'a> {
    /// Source cell snapshot.
    pub source: &'a Snapshot,
    /// Geometry (assembly + scale) of the source jar.
    pub source_geo: &'a CellGeo,
    /// Cell-space offset applied to `cells` when placing them into `target`:
    /// `target_local = source_local + offset_cells * scale`.
    pub offset_cells: [i32; 3],
    /// Subset of source assembly cells to copy.
    pub cells: &'a [Cell],
}

/// Owned source contribution for [`ComposeJob`] (used by the plugin tick loop).
#[derive(Clone, Debug)]
pub struct OwnedComposePart {
    /// Owned copy of the source snapshot.
    pub source: Snapshot,
    /// Geometry (assembly + scale) of the source jar.
    pub source_geo: CellGeo,
    /// Cell-space offset into the target assembly.
    pub offset_cells: [i32; 3],
    /// Subset of source assembly cells to copy.
    pub cells: Vec<Cell>,
}

/// Precomputed copyable block box for one `(part, src_cell)` pair.
#[derive(Clone, Debug)]
struct CellCopyPlan {
    part_idx: usize,
    /// Inclusive source-local min block of the non-barrier interior box.
    src_lo: [i32; 3],
    /// Inclusive source-local max block of the non-barrier interior box.
    src_hi: [i32; 3],
    /// Block translation `offset_cells * scale`.
    delta: [i32; 3],
    /// Source-local section keys overlapping `[src_lo..=src_hi]`.
    sections: Vec<[i16; 3]>,
}

fn build_cell_copy_plan(
    part_idx: usize,
    source_geo: &CellGeo,
    offset_cells: [i32; 3],
    src_cell: Cell,
    target: &CellGeo,
) -> Option<CellCopyPlan> {
    let s = target.scale;
    if !source_geo.assembly.contains(src_cell.x, src_cell.y, src_cell.z) {
        return None;
    }
    let dst_cell = Cell::new(
        src_cell.x.checked_add(offset_cells[0])?,
        src_cell.y.checked_add(offset_cells[1])?,
        src_cell.z.checked_add(offset_cells[2])?,
    );
    if !target.assembly.contains(dst_cell.x, dst_cell.y, dst_cell.z) {
        return None;
    }

    // Because InteriorBoundary::is_barrier evaluates all 6 faces independently,
    // a block (bx, by, bz) is a barrier in EITHER source OR target iff its coordinate
    // lies on a face that is exposed in source OR exposed in target.
    let neg_x = !source_geo
        .assembly
        .contains(src_cell.x.wrapping_sub(1), src_cell.y, src_cell.z)
        || !target
            .assembly
            .contains(dst_cell.x.wrapping_sub(1), dst_cell.y, dst_cell.z);
    let pos_x = !source_geo
        .assembly
        .contains(src_cell.x.wrapping_add(1), src_cell.y, src_cell.z)
        || !target
            .assembly
            .contains(dst_cell.x.wrapping_add(1), dst_cell.y, dst_cell.z);
    let neg_y = !source_geo
        .assembly
        .contains(src_cell.x, src_cell.y.wrapping_sub(1), src_cell.z)
        || !target
            .assembly
            .contains(dst_cell.x, dst_cell.y.wrapping_sub(1), dst_cell.z);
    let pos_y = !source_geo
        .assembly
        .contains(src_cell.x, src_cell.y.wrapping_add(1), src_cell.z)
        || !target
            .assembly
            .contains(dst_cell.x, dst_cell.y.wrapping_add(1), dst_cell.z);
    let neg_z = !source_geo
        .assembly
        .contains(src_cell.x, src_cell.y, src_cell.z.wrapping_sub(1))
        || !target
            .assembly
            .contains(dst_cell.x, dst_cell.y, dst_cell.z.wrapping_sub(1));
    let pos_z = !source_geo
        .assembly
        .contains(src_cell.x, src_cell.y, src_cell.z.wrapping_add(1))
        || !target
            .assembly
            .contains(dst_cell.x, dst_cell.y, dst_cell.z.wrapping_add(1));

    let bx_lo = if neg_x { 1 } else { 0 };
    let bx_hi = if pos_x { s - 2 } else { s - 1 };
    let by_lo = if neg_y { 1 } else { 0 };
    let by_hi = if pos_y { s - 2 } else { s - 1 };
    let bz_lo = if neg_z { 1 } else { 0 };
    let bz_hi = if pos_z { s - 2 } else { s - 1 };

    if bx_lo > bx_hi || by_lo > by_hi || bz_lo > bz_hi {
        return None;
    }

    let src_origin = [
        src_cell.x.checked_mul(s)?,
        src_cell.y.checked_mul(s)?,
        src_cell.z.checked_mul(s)?,
    ];
    let delta = [
        offset_cells[0].checked_mul(s)?,
        offset_cells[1].checked_mul(s)?,
        offset_cells[2].checked_mul(s)?,
    ];

    let src_lo = [
        src_origin[0].checked_add(bx_lo)?,
        src_origin[1].checked_add(by_lo)?,
        src_origin[2].checked_add(bz_lo)?,
    ];
    let src_hi = [
        src_origin[0].checked_add(bx_hi)?,
        src_origin[1].checked_add(by_hi)?,
        src_origin[2].checked_add(bz_hi)?,
    ];

    // Verify barrier-free invariants match InteriorBoundary::is_barrier.
    debug_assert!(!InteriorBoundary::is_barrier(
        &source_geo.assembly,
        src_cell,
        s,
        bx_lo,
        by_lo,
        bz_lo
    ));
    debug_assert!(!InteriorBoundary::is_barrier(
        &target.assembly,
        dst_cell,
        s,
        bx_lo,
        by_lo,
        bz_lo
    ));

    let sections = Snapshot::section_keys_in_bounds((src_lo, src_hi));
    Some(CellCopyPlan {
        part_idx,
        src_lo,
        src_hi,
        delta,
        sections,
    })
}

fn copy_one_section(
    source: &Snapshot,
    plan: &CellCopyPlan,
    src_key: [i16; 3],
    out: &mut Snapshot,
) {
    let sx0 = i32::from(src_key[0]) << 4;
    let sy0 = i32::from(src_key[1]) << 4;
    let sz0 = i32::from(src_key[2]) << 4;
    let sx1 = sx0 + 15;
    let sy1 = sy0 + 15;
    let sz1 = sz0 + 15;

    let aligned = (plan.delta[0] & 15) == 0
        && (plan.delta[1] & 15) == 0
        && (plan.delta[2] & 15) == 0;
    let fully_inside_interior = sx0 >= plan.src_lo[0]
        && sx1 <= plan.src_hi[0]
        && sy0 >= plan.src_lo[1]
        && sy1 <= plan.src_hi[1]
        && sz0 >= plan.src_lo[2]
        && sz1 <= plan.src_hi[2];

    if aligned && fully_inside_interior {
        let dkx = i32::from(src_key[0]).saturating_add(plan.delta[0] >> 4);
        let dky = i32::from(src_key[1]).saturating_add(plan.delta[1] >> 4);
        let dkz = i32::from(src_key[2]).saturating_add(plan.delta[2] >> 4);
        if let (Ok(dx), Ok(dy), Ok(dz)) = (
            i16::try_from(dkx),
            i16::try_from(dky),
            i16::try_from(dkz),
        ) {
            let dst_key = [dx, dy, dz];
            if dx >= 0 && dy >= 0 && dz >= 0 {
                match source.section(src_key) {
                    Some(sec) => out.insert_section_raw(dst_key, sec.clone()),
                    None => {
                        if out.sections.remove(&dst_key).is_some() {
                            out.version = out.version.wrapping_add(1);
                            out.dirty = true;
                        }
                    }
                }
            }
        }
        return;
    }

    // Block-wise fallback clipped to the non-barrier interior box.
    let x0 = sx0.max(plan.src_lo[0]);
    let x1 = sx1.min(plan.src_hi[0]);
    let y0 = sy0.max(plan.src_lo[1]);
    let y1 = sy1.min(plan.src_hi[1]);
    let z0 = sz0.max(plan.src_lo[2]);
    let z1 = sz1.min(plan.src_hi[2]);
    if x0 > x1 || y0 > y1 || z0 > z1 {
        return;
    }

    let Some(sec) = source.section(src_key) else {
        // Source section is all air: only clear if target actually has non-air blocks there.
        if !out.sections.is_empty() {
            for y in y0..=y1 {
                let dy = y.saturating_add(plan.delta[1]);
                for z in z0..=z1 {
                    let dz = z.saturating_add(plan.delta[2]);
                    for x in x0..=x1 {
                        let dx = x.saturating_add(plan.delta[0]);
                        out.set([dx, dy, dz], AIR_STATE);
                    }
                }
            }
        }
        return;
    };

    match sec {
        Section::Uniform(state) => {
            let st = *state;
            for y in y0..=y1 {
                let dy = y.saturating_add(plan.delta[1]);
                for z in z0..=z1 {
                    let dz = z.saturating_add(plan.delta[2]);
                    for x in x0..=x1 {
                        let dx = x.saturating_add(plan.delta[0]);
                        out.set([dx, dy, dz], st);
                    }
                }
            }
        }
        Section::Paletted { .. } => {
            for y in y0..=y1 {
                let ly = (y - sy0) as usize;
                let dy = y.saturating_add(plan.delta[1]);
                for z in z0..=z1 {
                    let lz = (z - sz0) as usize;
                    let dz = z.saturating_add(plan.delta[2]);
                    for x in x0..=x1 {
                        let lx = (x - sx0) as usize;
                        if let Some(idx) = section_index(lx, ly, lz) {
                            let st = sec.get(idx);
                            let dx = x.saturating_add(plan.delta[0]);
                            out.set([dx, dy, dz], st);
                        }
                    }
                }
            }
        }
    }
}

fn copy_plan_block_entities(source: &Snapshot, plan: &CellCopyPlan, out: &mut Snapshot) {
    for (&src_pos, nbt) in &source.block_entities {
        if src_pos[0] >= plan.src_lo[0]
            && src_pos[0] <= plan.src_hi[0]
            && src_pos[1] >= plan.src_lo[1]
            && src_pos[1] <= plan.src_hi[1]
            && src_pos[2] >= plan.src_lo[2]
            && src_pos[2] <= plan.src_hi[2]
        {
            let dst_pos = [
                src_pos[0].saturating_add(plan.delta[0]),
                src_pos[1].saturating_add(plan.delta[1]),
                src_pos[2].saturating_add(plan.delta[2]),
            ];
            out.set_block_entity(dst_pos, nbt.clone());
        }
    }
}

/// Composes one or more source snapshots into a fresh target [`Snapshot`].
///
/// For each source cell, copies every block to `target_local = source_local + offset_cells * scale`,
/// excluding blocks on either the source's barrier shell or the target's barrier shell.
/// Also copies and translates block entities within the non-barrier volume.
///
/// Fails with [`CoreError::InvalidArgument`] if `target.scale <= 0` or any part's scale differs
/// from `target.scale`.
pub fn compose(target: &CellGeo, parts: &[ComposePart<'_>]) -> Result<Snapshot, CoreError> {
    if target.scale <= 0 {
        return Err(CoreError::InvalidArgument(format!(
            "target scale must be positive, got {}",
            target.scale
        )));
    }
    for (idx, part) in parts.iter().enumerate() {
        if part.source_geo.scale != target.scale || part.source.scale() != target.scale {
            return Err(CoreError::InvalidArgument(format!(
                "compose part {idx} scale mismatch: source_geo={} snapshot={} target={}",
                part.source_geo.scale,
                part.source.scale(),
                target.scale
            )));
        }
    }

    let mut out = Snapshot::new(target.scale);
    for (part_idx, part) in parts.iter().enumerate() {
        for &cell in part.cells {
            let Some(plan) =
                build_cell_copy_plan(part_idx, part.source_geo, part.offset_cells, cell, target)
            else {
                continue;
            };
            for &sec_key in &plan.sections {
                copy_one_section(part.source, &plan, sec_key, &mut out);
            }
            copy_plan_block_entities(part.source, &plan, &mut out);
        }
    }
    Ok(out)
}

/// Incremental, tick-budgeted snapshot composer sharing the exact copy logic of [`compose`].
#[derive(Clone, Debug)]
pub struct ComposeJob {
    target: CellGeo,
    parts: Vec<OwnedComposePart>,
    plans: Vec<CellCopyPlan>,
    plan_idx: usize,
    sec_idx: usize,
    out: Snapshot,
    be_copied: bool,
}

impl ComposeJob {
    /// Validates scales and builds the incremental composition plan.
    pub fn new(target: CellGeo, parts: Vec<OwnedComposePart>) -> Result<Self, CoreError> {
        if target.scale <= 0 {
            return Err(CoreError::InvalidArgument(format!(
                "target scale must be positive, got {}",
                target.scale
            )));
        }
        for (idx, part) in parts.iter().enumerate() {
            if part.source_geo.scale != target.scale || part.source.scale() != target.scale {
                return Err(CoreError::InvalidArgument(format!(
                    "compose part {idx} scale mismatch: source_geo={} snapshot={} target={}",
                    part.source_geo.scale,
                    part.source.scale(),
                    target.scale
                )));
            }
        }
        let mut plans = Vec::new();
        for (part_idx, part) in parts.iter().enumerate() {
            for &cell in &part.cells {
                if let Some(plan) = build_cell_copy_plan(
                    part_idx,
                    &part.source_geo,
                    part.offset_cells,
                    cell,
                    &target,
                ) {
                    plans.push(plan);
                }
            }
        }
        let out = Snapshot::new(target.scale);
        Ok(Self {
            target,
            parts,
            plans,
            plan_idx: 0,
            sec_idx: 0,
            out,
            be_copied: false,
        })
    }

    /// Borrows the target geometry.
    #[must_use]
    pub const fn target_geo(&self) -> &CellGeo {
        &self.target
    }

    /// Estimates the number of non-uniform source sections involved in this compose job.
    #[must_use]
    pub fn estimated_non_uniform_sections(&self) -> usize {
        self.parts
            .iter()
            .map(|p| p.source.non_uniform_section_count())
            .sum()
    }

    /// Advances composition by up to `max_sections` sections.
    ///
    /// Returns `true` when all sections and block entities have been copied.
    pub fn step(&mut self, max_sections: usize) -> bool {
        let budget = max_sections.max(1);
        let mut done_here = 0usize;

        while self.plan_idx < self.plans.len() && done_here < budget {
            let Some(plan) = self.plans.get(self.plan_idx) else {
                break;
            };
            if let Some(&sec_key) = plan.sections.get(self.sec_idx) {
                if let Some(part) = self.parts.get(plan.part_idx) {
                    copy_one_section(&part.source, plan, sec_key, &mut self.out);
                }
                self.sec_idx = self.sec_idx.saturating_add(1);
                done_here = done_here.saturating_add(1);
            } else {
                self.plan_idx = self.plan_idx.saturating_add(1);
                self.sec_idx = 0;
            }
        }

        if self.plan_idx >= self.plans.len() {
            if !self.be_copied {
                for plan in &self.plans {
                    if let Some(part) = self.parts.get(plan.part_idx) {
                        copy_plan_block_entities(&part.source, plan, &mut self.out);
                    }
                }
                self.be_copied = true;
            }
            true
        } else {
            false
        }
    }

    /// Consumes a completed job and returns the composed target [`Snapshot`].
    #[must_use]
    pub fn finish(self) -> Snapshot {
        self.out
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn interior_renderable_fact_is_separate_from_the_exterior_one() {
        let mut f = StateFacts::new();
        // glass: drawn in the interior view (includeGlass = true), not in the miniature
        f.record_preview(7, false, false);
        f.record_renderable_interior(7, true);
        assert!(f.is_renderable_interior(7) && !f.is_renderable_exterior(7));
        assert!(!f.is_renderable_interior(8));
    }

    use super::*;
    use crate::assembly::{JarAssembly, JarPart};

    fn single_geo(scale: i32) -> CellGeo {
        CellGeo {
            min: [0, 64, 0],
            scale,
            assembly: JarAssembly::new(vec![JarPart::new(0, 0, 0, 1, 1, 1).unwrap()]).unwrap(),
        }
    }

    fn brute_force_compose(target: &CellGeo, parts: &[ComposePart<'_>]) -> Snapshot {
        let s = target.scale;
        let mut out = Snapshot::new(s);
        for part in parts {
            for &src_cell in part.cells {
                if !part
                    .source_geo
                    .assembly
                    .contains(src_cell.x, src_cell.y, src_cell.z)
                {
                    continue;
                }
                let dst_cell = Cell::new(
                    src_cell.x + part.offset_cells[0],
                    src_cell.y + part.offset_cells[1],
                    src_cell.z + part.offset_cells[2],
                );
                if !target.assembly.contains(dst_cell.x, dst_cell.y, dst_cell.z) {
                    continue;
                }
                for by in 0..s {
                    for bz in 0..s {
                        for bx in 0..s {
                            if InteriorBoundary::is_barrier(
                                &part.source_geo.assembly,
                                src_cell,
                                s,
                                bx,
                                by,
                                bz,
                            ) {
                                continue;
                            }
                            if InteriorBoundary::is_barrier(
                                &target.assembly,
                                dst_cell,
                                s,
                                bx,
                                by,
                                bz,
                            ) {
                                continue;
                            }
                            let src_l = [
                                src_cell.x * s + bx,
                                src_cell.y * s + by,
                                src_cell.z * s + bz,
                            ];
                            let dst_l = [
                                dst_cell.x * s + bx,
                                dst_cell.y * s + by,
                                dst_cell.z * s + bz,
                            ];
                            let st = part.source.get(src_l);
                            out.set(dst_l, st);
                            if let Some(nbt) = part.source.block_entities.get(&src_l) {
                                out.set_block_entity(dst_l, nbt.clone());
                            }
                        }
                    }
                }
            }
        }
        out
    }

    fn assert_snapshots_equal(a: &Snapshot, b: &Snapshot, bounds: ([i32; 3], [i32; 3])) {
        assert_eq!(a.scale(), b.scale());
        for y in bounds.0[1]..=bounds.1[1] {
            for z in bounds.0[2]..=bounds.1[2] {
                for x in bounds.0[0]..=bounds.1[0] {
                    assert_eq!(
                        a.get([x, y, z]),
                        b.get([x, y, z]),
                        "block mismatch at [{x},{y},{z}]"
                    );
                }
            }
        }
        assert_eq!(a.block_entities, b.block_entities);
    }

    #[test]
    fn section_repack_collapse_hash_and_bounds() {
        let mut sec = Section::Uniform(0);
        assert_eq!(sec.non_air_count(), 0);
        assert_eq!(sec.get(4096), AIR_STATE);
        assert!(!sec.set(4096, 5));
        assert!(!sec.set(0, 0));

        // 2 distinct states -> 1 bit
        assert!(sec.set(0, 10));
        assert!(matches!(sec, Section::Paletted { bits: 1, .. }));
        assert_eq!(sec.get(0), 10);
        assert_eq!(sec.get(1), 0);
        assert_eq!(sec.non_air_count(), 1);

        // 3rd state -> 2 bits
        assert!(sec.set(1, 20));
        assert!(matches!(sec, Section::Paletted { bits: 2, .. }));

        // 5th state -> 4 bits
        assert!(sec.set(2, 30));
        assert!(sec.set(3, 40));
        assert!(sec.set(4, 50));
        assert!(matches!(sec, Section::Paletted { bits: 4, .. }));

        // Hash matches from_states independent of palette ordering
        let mut flat = [0u16; SECTION_VOLUME];
        flat[0] = 10;
        flat[1] = 20;
        flat[2] = 30;
        flat[3] = 40;
        flat[4] = 50;
        let rebuilt = Section::from_states(&flat);
        assert_eq!(sec.hash(), rebuilt.hash());

        // Grow to > 16 states -> 8 bits, > 256 states -> 16 bits
        for i in 5..20u16 {
            assert!(sec.set(i, 100 + i));
        }
        assert!(matches!(sec, Section::Paletted { bits: 8, .. }));
        for i in 20..270u16 {
            assert!(sec.set(i, 100 + i));
        }
        assert!(matches!(sec, Section::Paletted { bits: 16, .. }));
        for i in 5..270u16 {
            assert_eq!(sec.get(i), 100 + i);
        }
        assert_eq!(sec.non_air_count(), 270);

        // Clear all back to air -> collapses to Uniform(0)
        for i in 0..270u16 {
            assert!(sec.set(i, 0));
        }
        assert_eq!(sec, Section::Uniform(0));
        assert_eq!(sec.non_air_count(), 0);
        assert_eq!(sec.hash(), Section::Uniform(0).hash());
    }

    #[test]
    fn snapshot_memory_8_sections_16_states_under_40kb() {
        let mut snap = Snapshot::new(32);
        for sy in 0..2 {
            for sz in 0..2 {
                for sx in 0..2 {
                    let mut buf = [0u16; SECTION_VOLUME];
                    for (i, slot) in buf.iter_mut().enumerate() {
                        *slot = (i % 16) as u16;
                    }
                    assert!(snap.replace_section([sx, sy, sz], &buf));
                }
            }
        }
        assert_eq!(snap.section_count(), 8);
        let bytes = snap.memory_bytes();
        assert!(
            bytes < 40 * 1024,
            "8 sections with 16 states used {bytes} bytes (>= 40 KB)"
        );
    }

    #[test]
    fn snapshot_replace_section_dirty_and_all_air_removal() {
        let mut snap = Snapshot::new(32);
        let air = [0u16; SECTION_VOLUME];
        assert!(!snap.replace_section([0, 0, 0], &air));
        assert_eq!(snap.version(), 0);
        assert!(!snap.is_dirty());

        let mut stone = [0u16; SECTION_VOLUME];
        stone[123] = 7;
        assert!(snap.replace_section([0, 0, 0], &stone));
        assert_eq!(snap.version(), 1);
        assert!(snap.is_dirty());
        assert_eq!(snap.section_count(), 1);

        // Replacing with identical content does not bump version
        snap.clear_dirty();
        assert!(!snap.replace_section([0, 0, 0], &stone));
        assert_eq!(snap.version(), 1);
        assert!(!snap.is_dirty());

        // Replacing with all air removes section
        assert!(snap.replace_section([0, 0, 0], &air));
        assert_eq!(snap.section_count(), 0);
        assert_eq!(snap.version(), 2);
        assert!(snap.is_dirty());

        // Out-of-range coordinates never panic
        assert_eq!(snap.get([-1, 0, 0]), 0);
        assert!(!snap.set([-1, 0, 0], 42));
    }

    #[test]
    fn compose_single_cell_strips_barriers_and_preserves_interior() {
        let geo = single_geo(32);
        let mut src = Snapshot::new(32);
        // Put barrier marker (99) on shell faces and stone (1) inside.
        for x in 0..32 {
            for y in 0..32 {
                for z in 0..32 {
                    let is_shell =
                        x == 0 || x == 31 || y == 0 || y == 31 || z == 0 || z == 31;
                    if is_shell {
                        src.set([x, y, z], 99);
                    } else if (x + y + z) % 7 == 0 {
                        src.set([x, y, z], 1);
                    }
                }
            }
        }
        src.set_block_entity([5, 5, 5], vec![10, 0]);
        src.set_block_entity([0, 5, 5], vec![10, 0]); // on shell -> must be dropped

        let cells = [Cell::new(0, 0, 0)];
        let parts = [ComposePart {
            source: &src,
            source_geo: &geo,
            offset_cells: [0, 0, 0],
            cells: &cells,
        }];
        let composed = compose(&geo, &parts).unwrap();
        let expected = brute_force_compose(&geo, &parts);
        assert_snapshots_equal(&composed, &expected, ([0, 0, 0], [31, 31, 31]));
        assert_eq!(composed.get([0, 5, 5]), 0);
        assert_eq!(composed.get([1, 2, 4]), 1);
        assert!(composed.block_entities.contains_key(&[5, 5, 5]));
        assert!(!composed.block_entities.contains_key(&[0, 5, 5]));
    }

    #[test]
    fn compose_two_attached_along_x_no_barrier_remnants() {
        let src_geo = single_geo(32);
        let target_geo = CellGeo {
            min: [0, 64, 0],
            scale: 32,
            assembly: JarAssembly::new(vec![JarPart::new(0, 0, 0, 2, 1, 1).unwrap()]).unwrap(),
        };

        let mut left = Snapshot::new(32);
        let mut right = Snapshot::new(32);
        // Simulate real scanned snapshots that include barrier (999) on their outer shell.
        for y in 0..32 {
            for z in 0..32 {
                left.set([31, y, z], 999);
                right.set([0, y, z], 999);
            }
        }
        left.set([30, 10, 10], 11);
        right.set([1, 10, 10], 22);
        right.set_block_entity([4, 4, 4], vec![0x0A, 0x00]);

        let c0 = [Cell::new(0, 0, 0)];
        let parts = [
            ComposePart {
                source: &left,
                source_geo: &src_geo,
                offset_cells: [0, 0, 0],
                cells: &c0,
            },
            ComposePart {
                source: &right,
                source_geo: &src_geo,
                offset_cells: [1, 0, 0],
                cells: &c0,
            },
        ];

        let composed = compose(&target_geo, &parts).unwrap();
        let expected = brute_force_compose(&target_geo, &parts);
        assert_snapshots_equal(&composed, &expected, ([0, 0, 0], [63, 31, 31]));

        // Joined seam at x=31 and x=32 has NO barrier remnants from either source.
        for y in 1..31 {
            for z in 1..31 {
                assert_eq!(composed.get([31, y, z]), 0);
                assert_eq!(composed.get([32, y, z]), 0);
            }
        }
        assert_eq!(composed.get([30, 10, 10]), 11);
        assert_eq!(composed.get([33, 10, 10]), 22);
        assert_eq!(
            composed.block_entities.get(&[36, 4, 4]),
            Some(&vec![0x0A, 0x00])
        );
    }

    #[test]
    fn compose_detach_negative_offset_and_scale_16_and_20_match_brute_force() {
        for &scale in &[16, 20] {
            let src_geo = CellGeo {
                min: [0, 64, 0],
                scale,
                assembly: JarAssembly::new(vec![JarPart::new(0, 0, 0, 2, 1, 2).unwrap()]).unwrap(),
            };
            let dst_geo = CellGeo {
                min: [0, 64, 0],
                scale,
                assembly: JarAssembly::new(vec![JarPart::new(0, 0, 0, 1, 1, 1).unwrap()]).unwrap(),
            };

            let mut src = Snapshot::new(scale);
            let mut seed: u64 = 0x5EED_1234_u64 ^ (scale as u64);
            for y in 0..scale {
                for z in 0..(scale * 2) {
                    for x in 0..(scale * 2) {
                        seed ^= seed << 13;
                        seed ^= seed >> 7;
                        seed ^= seed << 17;
                        if seed.is_multiple_of(5) {
                            src.set([x, y, z], ((seed >> 8) % 25) as u16);
                        }
                    }
                }
            }
            src.set_block_entity([scale + 3, 2, scale + 4], vec![10, 0]);

            // Detach cell (1, 0, 1) with negative offset [-1, 0, -1]
            let cells = [Cell::new(1, 0, 1)];
            let parts = [ComposePart {
                source: &src,
                source_geo: &src_geo,
                offset_cells: [-1, 0, -1],
                cells: &cells,
            }];

            let composed = compose(&dst_geo, &parts).unwrap();
            let expected = brute_force_compose(&dst_geo, &parts);
            assert_snapshots_equal(&composed, &expected, ([0, 0, 0], [scale - 1, scale - 1, scale - 1]));

            // Also verify ComposeJob produces the exact same result when stepped 1 section at a time.
            let mut job = ComposeJob::new(
                dst_geo.clone(),
                vec![OwnedComposePart {
                    source: src.clone(),
                    source_geo: src_geo.clone(),
                    offset_cells: [-1, 0, -1],
                    cells: cells.to_vec(),
                }],
            )
            .unwrap();
            while !job.step(1) {}
            let from_job = job.finish();
            assert_snapshots_equal(&from_job, &expected, ([0, 0, 0], [scale - 1, scale - 1, scale - 1]));
        }
    }

    #[test]
    fn compose_scale_mismatch_returns_err() {
        let g16 = single_geo(16);
        let g32 = single_geo(32);
        let s16 = Snapshot::new(16);
        let c0 = [Cell::new(0, 0, 0)];
        let res = compose(
            &g32,
            &[ComposePart {
                source: &s16,
                source_geo: &g16,
                offset_cells: [0, 0, 0],
                cells: &c0,
            }],
        );
        assert!(matches!(res, Err(CoreError::InvalidArgument(_))));
    }

    #[test]
    fn state_facts_bitvec_operations() {
        let mut facts = StateFacts::new();
        assert!(!facts.is_known(0));
        assert!(!facts.has_block_entity(500));
        facts.record(0, true, false);
        facts.record(500, false, true);
        assert!(facts.is_known(0));
        assert!(facts.is_air(0));
        assert!(!facts.has_block_entity(0));
        assert!(facts.is_known(500));
        assert!(!facts.is_air(500));
        assert!(facts.has_block_entity(500));
    }
}
