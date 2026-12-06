//! Binary codec (`WJS1` / `WJS2`) and canonical block-state string helpers for [`Snapshot`].
//!
//! Plan 04 Requirements A4 and D4 (`block_entities`), upgraded to `WJS2` in Plan 15 Stage B
//! (margin shell; `WJS1` files are still decoded and stripped on load).
//!
//! Numeric block state ids are **never** written to disk: the file stores a palette of canonical
//! block state strings (`minecraft:oak_stairs[facing=east,half=bottom]`, properties sorted by key)
//! and resolves them back to runtime ids on load.

use std::collections::{BTreeMap, HashMap, HashSet};

use crate::error::CoreError;
use crate::snapshot::{AIR_STATE, SECTION_VOLUME, Section, Snapshot};

/// File magic header for legacy World in a Jar Snapshot format v1 (padding-shell era).
pub const MAGIC_V1: [u8; 4] = *b"WJS1";

/// File magic header for World in a Jar Snapshot format v2 (margin-shell era).
pub const MAGIC: [u8; 4] = *b"WJS2";

/// Wire format version observed when decoding a snapshot file.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum SnapshotFormat {
    /// Legacy padding-shell era snapshot (`WJS1`); padding barriers must be stripped on load.
    V1,
    /// Margin-shell era snapshot (`WJS2`); never stripped on load.
    V2,
}

const KIND_UNIFORM: u8 = 0;
const KIND_RLE: u8 = 1;

const MAX_SCALE: i32 = 1024;
const MAX_PALETTE_LEN: usize = 65_536;
const MAX_STATE_STR_LEN: usize = 4096;
const MAX_SECTIONS: usize = 65_536;
const MAX_BLOCK_ENTITIES: usize = 65_536;
const MAX_BE_NBT_LEN: usize = 1_048_576;

/// Formats a block name and property list into canonical form with keys sorted lexicographically.
///
/// Example: `("minecraft:oak_stairs", [("half","bottom"),("facing","east")])`
/// -> `"minecraft:oak_stairs[facing=east,half=bottom]"`.
#[must_use]
pub fn format_block_state(name: &str, properties: &[(String, String)]) -> String {
    if properties.is_empty() {
        return name.to_owned();
    }
    let mut sorted: Vec<(&str, &str)> = properties
        .iter()
        .map(|(k, v)| (k.as_str(), v.as_str()))
        .collect();
    sorted.sort_unstable_by(|a, b| a.0.cmp(b.0).then_with(|| a.1.cmp(b.1)));

    let mut out = String::with_capacity(name.len().saturating_add(properties.len() * 16));
    out.push_str(name);
    out.push('[');
    for (idx, (k, v)) in sorted.iter().enumerate() {
        if idx > 0 {
            out.push(',');
        }
        out.push_str(k);
        out.push('=');
        out.push_str(v);
    }
    out.push(']');
    out
}

/// `(block_name, [(key, value)])` of a parsed block state string.
pub type ParsedBlockState<'a> = (&'a str, Vec<(&'a str, &'a str)>);

/// Parses a block state string (`"minecraft:stone"` or `"minecraft:oak_stairs[facing=east,half=bottom]"`).
///
/// Returns `(block_name, properties)` where `block_name` is non-empty and each property has a
/// non-empty key and value.
pub fn parse_block_state(raw: &str) -> Result<ParsedBlockState<'_>, CoreError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(CoreError::Parse("empty block state string".to_owned()));
    }
    let Some(open) = trimmed.find('[') else {
        if trimmed.contains(']') {
            return Err(CoreError::Parse(format!(
                "unmatched ']' in block state '{trimmed}'"
            )));
        }
        return Ok((trimmed, Vec::new()));
    };
    if !trimmed.ends_with(']') {
        return Err(CoreError::Parse(format!(
            "missing closing ']' in block state '{trimmed}'"
        )));
    }
    let name = trimmed
        .get(..open)
        .ok_or_else(|| CoreError::Parse("invalid block state slice".to_owned()))?;
    if name.is_empty() {
        return Err(CoreError::Parse(format!(
            "missing block name in '{trimmed}'"
        )));
    }
    let inner_end = trimmed.len().saturating_sub(1);
    let inner = trimmed
        .get(open.saturating_add(1)..inner_end)
        .ok_or_else(|| CoreError::Parse("invalid property slice".to_owned()))?;
    if inner.is_empty() {
        return Ok((name, Vec::new()));
    }

    let mut props = Vec::new();
    for pair in inner.split(',') {
        let Some((k, v)) = pair.split_once('=') else {
            return Err(CoreError::Parse(format!(
                "malformed block state property '{pair}' in '{trimmed}'"
            )));
        };
        if k.is_empty() || v.is_empty() {
            return Err(CoreError::Parse(format!(
                "empty property key or value in '{trimmed}'"
            )));
        }
        props.push((k, v));
    }
    Ok((name, props))
}

/// Encodes `snapshot` into the binary `WJS2` format using `state_to_str` to translate runtime
/// block state ids into canonical block state strings.
///
/// Any runtime state id that `state_to_str` cannot resolve maps to `"minecraft:air"`.
#[must_use]
pub fn encode(snapshot: &Snapshot, state_to_str: &dyn Fn(u16) -> Option<String>) -> Vec<u8> {
    encode_with_magic(snapshot, state_to_str, MAGIC)
}

/// Encodes `snapshot` with the legacy `WJS1` magic header (for migration tests and selftests).
#[must_use]
pub fn encode_v1(snapshot: &Snapshot, state_to_str: &dyn Fn(u16) -> Option<String>) -> Vec<u8> {
    encode_with_magic(snapshot, state_to_str, MAGIC_V1)
}

fn encode_with_magic(
    snapshot: &Snapshot,
    state_to_str: &dyn Fn(u16) -> Option<String>,
    magic: [u8; 4],
) -> Vec<u8> {
    let mut palette_strings: Vec<String> = Vec::new();
    let mut string_to_pidx: HashMap<String, u32> = HashMap::new();
    let mut state_to_pidx: HashMap<u16, u32> = HashMap::new();

    // Index 0 is always air.
    let air_str = state_to_str(AIR_STATE).unwrap_or_else(|| "minecraft:air".to_owned());
    palette_strings.push(air_str.clone());
    string_to_pidx.insert(air_str, 0);
    state_to_pidx.insert(AIR_STATE, 0);

    let mut intern_state = |state_id: u16| -> u32 {
        if let Some(&idx) = state_to_pidx.get(&state_id) {
            return idx;
        }
        let s = match state_to_str(state_id) {
            Some(s) if !s.is_empty() => s,
            _ => {
                state_to_pidx.insert(state_id, 0);
                return 0;
            }
        };
        let pidx = if let Some(&existing) = string_to_pidx.get(&s) {
            existing
        } else {
            let next = u32::try_from(palette_strings.len()).unwrap_or(u32::MAX);
            palette_strings.push(s.clone());
            string_to_pidx.insert(s, next);
            next
        };
        state_to_pidx.insert(state_id, pidx);
        pidx
    };

    // Sort section keys deterministically (sy, sz, sx).
    let mut keys: Vec<[i16; 3]> = snapshot.sections().keys().copied().collect();
    keys.sort_unstable_by_key(|k| (k[1], k[2], k[0]));

    // Pre-pass: collect all referenced state ids into the file-level palette.
    for &key in &keys {
        if let Some(sec) = snapshot.section(key) {
            match sec {
                Section::Uniform(st) => {
                    let _ = intern_state(*st);
                }
                Section::Paletted { palette, .. } => {
                    for &st in palette {
                        let _ = intern_state(st);
                    }
                }
            }
        }
    }

    let mut out = Vec::with_capacity(256);
    out.extend_from_slice(&magic);
    let scale_u32 = u32::try_from(snapshot.scale().max(1)).unwrap_or(1);
    write_varint(&mut out, scale_u32);

    // File-level string palette.
    write_varint(
        &mut out,
        u32::try_from(palette_strings.len()).unwrap_or(u32::MAX),
    );
    for s in &palette_strings {
        let bytes = s.as_bytes();
        write_varint(&mut out, u32::try_from(bytes.len()).unwrap_or(u32::MAX));
        out.extend_from_slice(bytes);
    }

    // Sections.
    write_varint(&mut out, u32::try_from(keys.len()).unwrap_or(u32::MAX));
    let mut unpack_buf = [AIR_STATE; SECTION_VOLUME];
    for &key in &keys {
        let Some(sec) = snapshot.section(key) else {
            continue;
        };
        write_zigzag_i32(&mut out, i32::from(key[0]));
        write_zigzag_i32(&mut out, i32::from(key[1]));
        write_zigzag_i32(&mut out, i32::from(key[2]));

        match sec {
            Section::Uniform(st) => {
                out.push(KIND_UNIFORM);
                let pidx = state_to_pidx.get(st).copied().unwrap_or(0);
                write_varint(&mut out, pidx);
            }
            Section::Paletted { .. } => {
                out.push(KIND_RLE);
                sec.unpack_into(&mut unpack_buf);
                let mut runs: Vec<(u32, u32)> = Vec::with_capacity(64);
                let mut cur_pidx = state_to_pidx
                    .get(&unpack_buf[0])
                    .copied()
                    .unwrap_or(0);
                let mut cur_len: u32 = 1;
                for &st in unpack_buf.iter().skip(1) {
                    let pidx = state_to_pidx.get(&st).copied().unwrap_or(0);
                    if pidx == cur_pidx {
                        cur_len = cur_len.saturating_add(1);
                    } else {
                        runs.push((cur_len, cur_pidx));
                        cur_pidx = pidx;
                        cur_len = 1;
                    }
                }
                runs.push((cur_len, cur_pidx));

                write_varint(&mut out, u32::try_from(runs.len()).unwrap_or(u32::MAX));
                for (run_len, pidx) in runs {
                    write_varint(&mut out, run_len);
                    write_varint(&mut out, pidx);
                }
            }
        }
    }

    // Block entities (already sorted in BTreeMap order).
    write_varint(
        &mut out,
        u32::try_from(snapshot.block_entities.len()).unwrap_or(u32::MAX),
    );
    for (pos, nbt) in &snapshot.block_entities {
        write_zigzag_i32(&mut out, pos[0]);
        write_zigzag_i32(&mut out, pos[1]);
        write_zigzag_i32(&mut out, pos[2]);
        write_varint(&mut out, u32::try_from(nbt.len()).unwrap_or(u32::MAX));
        out.extend_from_slice(nbt);
    }

    out
}

/// Decodes a binary `WJS1` or `WJS2` snapshot, resolving block state strings via `str_to_state`.
///
/// Unknown block state strings decode as air (`0`) and are returned (deduplicated, in order of
/// appearance) in the second tuple element rather than failing the load.
///
/// Malformed, truncated, or corrupt bytes always return `Err(CoreError::Parse(_))` and never panic.
pub fn decode(
    input: &[u8],
    str_to_state: &dyn Fn(&str) -> Option<u16>,
) -> Result<(Snapshot, Vec<String>), CoreError> {
    let (snap, unknown, _format) = decode_with_format(input, str_to_state)?;
    Ok((snap, unknown))
}

/// Decodes a binary `WJS1` or `WJS2` snapshot and reports which format magic was read.
pub fn decode_with_format(
    input: &[u8],
    str_to_state: &dyn Fn(&str) -> Option<u16>,
) -> Result<(Snapshot, Vec<String>, SnapshotFormat), CoreError> {
    let mut reader = Reader::new(input);
    let magic = reader.read_bytes(4)?;
    let format = if magic == MAGIC {
        SnapshotFormat::V2
    } else if magic == MAGIC_V1 {
        SnapshotFormat::V1
    } else {
        return Err(CoreError::Parse(
            "invalid snapshot magic (expected WJS1 or WJS2)".to_owned(),
        ));
    };

    let scale_u32 = reader.read_varint()?;
    let scale = i32::try_from(scale_u32)
        .map_err(|_| CoreError::Parse("snapshot scale out of range".to_owned()))?;
    if scale <= 0 || scale > MAX_SCALE {
        return Err(CoreError::Parse(format!(
            "snapshot scale {scale} out of valid range 1..={MAX_SCALE}"
        )));
    }

    let palette_len = reader.read_varint()? as usize;
    if palette_len == 0 || palette_len > MAX_PALETTE_LEN {
        return Err(CoreError::Parse(format!(
            "snapshot palette length {palette_len} out of valid range"
        )));
    }
    if palette_len > reader.remaining() {
        return Err(CoreError::Parse(
            "snapshot truncated inside palette".to_owned(),
        ));
    }

    let mut resolved_palette: Vec<u16> = Vec::with_capacity(palette_len.min(1024));
    let mut unknown_seen: HashSet<String> = HashSet::new();
    let mut unknown_states: Vec<String> = Vec::new();

    for _ in 0..palette_len {
        let slen = reader.read_varint()? as usize;
        if slen == 0 || slen > MAX_STATE_STR_LEN {
            return Err(CoreError::Parse(format!(
                "invalid palette string length {slen}"
            )));
        }
        let raw = reader.read_bytes(slen)?;
        let s = std::str::from_utf8(raw)
            .map_err(|_| CoreError::Parse("palette entry is not valid UTF-8".to_owned()))?;
        match str_to_state(s) {
            Some(id) => resolved_palette.push(id),
            None => {
                resolved_palette.push(AIR_STATE);
                if unknown_seen.insert(s.to_owned()) {
                    unknown_states.push(s.to_owned());
                }
            }
        }
    }

    let section_count = reader.read_varint()? as usize;
    if section_count > MAX_SECTIONS || section_count.saturating_mul(4) > reader.remaining() {
        return Err(CoreError::Parse(format!(
            "invalid section count {section_count}"
        )));
    }

    let mut sections: HashMap<[i16; 3], Section> = HashMap::with_capacity(section_count.min(256));
    let mut buf = [AIR_STATE; SECTION_VOLUME];

    for _ in 0..section_count {
        let sx = reader.read_zigzag_i16()?;
        let sy = reader.read_zigzag_i16()?;
        let sz = reader.read_zigzag_i16()?;
        if sx < 0 || sy < 0 || sz < 0 {
            return Err(CoreError::Parse(format!(
                "negative section key [{sx},{sy},{sz}]"
            )));
        }
        let key = [sx, sy, sz];
        let kind = reader.read_u8()?;
        let section = match kind {
            KIND_UNIFORM => {
                let pidx = reader.read_varint()? as usize;
                let state = resolved_palette
                    .get(pidx)
                    .copied()
                    .ok_or_else(|| CoreError::Parse(format!("palette index {pidx} out of range")))?;
                Section::Uniform(state)
            }
            KIND_RLE => {
                let run_count = reader.read_varint()? as usize;
                if run_count == 0 || run_count > SECTION_VOLUME {
                    return Err(CoreError::Parse(format!(
                        "invalid RLE run count {run_count}"
                    )));
                }
                if run_count.saturating_mul(2) > reader.remaining() {
                    return Err(CoreError::Parse(
                        "snapshot truncated inside RLE section".to_owned(),
                    ));
                }
                let mut cursor = 0usize;
                for _ in 0..run_count {
                    let run_len = reader.read_varint()? as usize;
                    let pidx = reader.read_varint()? as usize;
                    if run_len == 0 || run_len > SECTION_VOLUME.saturating_sub(cursor) {
                        return Err(CoreError::Parse(format!(
                            "invalid RLE run length {run_len} at offset {cursor}"
                        )));
                    }
                    let state = resolved_palette.get(pidx).copied().ok_or_else(|| {
                        CoreError::Parse(format!("palette index {pidx} out of range"))
                    })?;
                    let end = cursor.saturating_add(run_len);
                    if let Some(slice) = buf.get_mut(cursor..end) {
                        slice.fill(state);
                    } else {
                        return Err(CoreError::Parse("RLE slice out of bounds".to_owned()));
                    }
                    cursor = end;
                }
                if cursor != SECTION_VOLUME {
                    return Err(CoreError::Parse(format!(
                        "RLE section decoded {cursor} blocks, expected {SECTION_VOLUME}"
                    )));
                }
                Section::from_states(&buf)
            }
            other => {
                return Err(CoreError::Parse(format!(
                    "unknown section kind {other}"
                )));
            }
        };
        if !section.is_all_air() {
            sections.insert(key, section);
        }
    }

    let be_count = reader.read_varint()? as usize;
    if be_count > MAX_BLOCK_ENTITIES || be_count.saturating_mul(4) > reader.remaining() {
        return Err(CoreError::Parse(format!(
            "invalid block entity count {be_count}"
        )));
    }
    let mut block_entities: BTreeMap<[i32; 3], Vec<u8>> = BTreeMap::new();
    for _ in 0..be_count {
        let lx = reader.read_zigzag_i32()?;
        let ly = reader.read_zigzag_i32()?;
        let lz = reader.read_zigzag_i32()?;
        if lx < 0 || ly < 0 || lz < 0 {
            return Err(CoreError::Parse(format!(
                "negative block entity coordinate [{lx},{ly},{lz}]"
            )));
        }
        let nbt_len = reader.read_varint()? as usize;
        if nbt_len > MAX_BE_NBT_LEN {
            return Err(CoreError::Parse(format!(
                "block entity NBT length {nbt_len} exceeds limit"
            )));
        }
        let nbt = reader.read_bytes(nbt_len)?.to_vec();
        block_entities.insert([lx, ly, lz], nbt);
    }

    if reader.remaining() != 0 {
        return Err(CoreError::Parse(format!(
            "unexpected {} trailing byte(s) in snapshot",
            reader.remaining()
        )));
    }

    Ok((
        Snapshot::from_parts(scale, sections, block_entities),
        unknown_states,
        format,
    ))
}

#[inline]
pub(crate) fn write_varint(out: &mut Vec<u8>, mut val: u32) {
    loop {
        let mut byte = (val & 0x7F) as u8;
        val >>= 7;
        if val != 0 {
            byte |= 0x80;
        }
        out.push(byte);
        if val == 0 {
            break;
        }
    }
}

#[inline]
const fn zigzag_encode_i32(v: i32) -> u32 {
    ((v << 1) ^ (v >> 31)) as u32
}

#[inline]
const fn zigzag_decode_i32(v: u32) -> i32 {
    ((v >> 1) as i32) ^ -((v & 1) as i32)
}

#[inline]
pub(crate) fn write_zigzag_i32(out: &mut Vec<u8>, v: i32) {
    write_varint(out, zigzag_encode_i32(v));
}

pub(crate) struct Reader<'a> {
    data: &'a [u8],
    pos: usize,
}

impl<'a> Reader<'a> {
    pub(crate) const fn new(data: &'a [u8]) -> Self {
        Self { data, pos: 0 }
    }

    /// The bytes not read yet.
    pub(crate) fn rest(&self) -> &'a [u8] {
        self.data.get(self.pos..).unwrap_or(&[])
    }

    pub(crate) const fn remaining(&self) -> usize {
        self.data.len().saturating_sub(self.pos)
    }

    pub(crate) fn read_u8(&mut self) -> Result<u8, CoreError> {
        let b = self
            .data
            .get(self.pos)
            .copied()
            .ok_or_else(|| CoreError::Parse("unexpected EOF".to_owned()))?;
        self.pos = self.pos.saturating_add(1);
        Ok(b)
    }

    pub(crate) fn read_bytes(&mut self, len: usize) -> Result<&'a [u8], CoreError> {
        let end = self
            .pos
            .checked_add(len)
            .ok_or_else(|| CoreError::Parse("length overflow".to_owned()))?;
        let slice = self
            .data
            .get(self.pos..end)
            .ok_or_else(|| CoreError::Parse("unexpected EOF".to_owned()))?;
        self.pos = end;
        Ok(slice)
    }

    pub(crate) fn read_varint(&mut self) -> Result<u32, CoreError> {
        let mut result: u32 = 0;
        let mut shift: u32 = 0;
        for _ in 0..5 {
            let b = self.read_u8()?;
            let low = u32::from(b & 0x7F);
            if shift == 28 && (b & 0xF0) != 0 {
                return Err(CoreError::Parse("varint overflows u32".to_owned()));
            }
            result |= low << shift;
            if (b & 0x80) == 0 {
                return Ok(result);
            }
            shift = shift.saturating_add(7);
        }
        Err(CoreError::Parse("varint too long".to_owned()))
    }

    pub(crate) fn read_zigzag_i32(&mut self) -> Result<i32, CoreError> {
        Ok(zigzag_decode_i32(self.read_varint()?))
    }

    fn read_zigzag_i16(&mut self) -> Result<i16, CoreError> {
        let v = self.read_zigzag_i32()?;
        i16::try_from(v)
            .map_err(|_| CoreError::Parse(format!("section coord {v} overflows i16")))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_state_to_str(id: u16) -> Option<String> {
        if id == 0 {
            Some("minecraft:air".to_owned())
        } else {
            Some(format!("minecraft:test_block_{id}[variant={}]", id % 7))
        }
    }

    fn test_str_to_state(s: &str) -> Option<u16> {
        if s == "minecraft:air" {
            return Some(0);
        }
        let rest = s.strip_prefix("minecraft:test_block_")?;
        let num_str = rest.split('[').next()?;
        num_str.parse::<u16>().ok()
    }

    #[test]
    fn canonical_block_state_format_and_parse() {
        let formatted = format_block_state(
            "minecraft:oak_stairs",
            &[
                ("waterlogged".to_owned(), "false".to_owned()),
                ("facing".to_owned(), "east".to_owned()),
                ("half".to_owned(), "bottom".to_owned()),
            ],
        );
        assert_eq!(
            formatted,
            "minecraft:oak_stairs[facing=east,half=bottom,waterlogged=false]"
        );

        let (name, props) = parse_block_state(&formatted).unwrap();
        assert_eq!(name, "minecraft:oak_stairs");
        assert_eq!(
            props,
            vec![
                ("facing", "east"),
                ("half", "bottom"),
                ("waterlogged", "false")
            ]
        );

        let (plain_name, plain_props) = parse_block_state("minecraft:stone").unwrap();
        assert_eq!(plain_name, "minecraft:stone");
        assert!(plain_props.is_empty());

        assert!(parse_block_state("").is_err());
        assert!(parse_block_state("minecraft:stone[").is_err());
        assert!(parse_block_state("minecraft:stone[broken]").is_err());
    }

    #[test]
    fn roundtrip_uniform_2_value_200_value_and_block_entities() {
        let mut snap = Snapshot::new(32);

        // Uniform section at [0,0,0]
        let uniform = [5u16; SECTION_VOLUME];
        snap.replace_section([0, 0, 0], &uniform);

        // 2-value section at [1,0,0]
        let mut two_val = [0u16; SECTION_VOLUME];
        for (i, slot) in two_val.iter_mut().enumerate() {
            *slot = if i % 3 == 0 { 12 } else { 0 };
        }
        snap.replace_section([1, 0, 0], &two_val);

        // 200-value section at [0,1,0]
        let mut many_val = [0u16; SECTION_VOLUME];
        for (i, slot) in many_val.iter_mut().enumerate() {
            *slot = (i % 200) as u16;
        }
        snap.replace_section([0, 1, 0], &many_val);

        // Block entities
        snap.set_block_entity([1, 2, 3], vec![0x0A, 0x03, 0x00, 0x01, b'x', 0, 0, 0, 1, 0x00]);
        snap.set_block_entity([16, 0, 15], vec![0x0A, 0x00]);

        let bytes = encode(&snap, &test_state_to_str);
        let (decoded, unknown) = decode(&bytes, &test_str_to_state).unwrap();
        assert!(unknown.is_empty());
        assert_eq!(decoded.scale(), snap.scale());
        assert_eq!(decoded.section_count(), snap.section_count());
        assert_eq!(decoded.block_entities, snap.block_entities);

        for key in [[0, 0, 0], [1, 0, 0], [0, 1, 0]] {
            assert_eq!(
                decoded.section(key).unwrap().hash(),
                snap.section(key).unwrap().hash()
            );
        }
    }

    #[test]
    fn unknown_states_decode_as_air_and_are_reported() {
        let mut snap = Snapshot::new(32);
        snap.set([1, 1, 1], 10);
        snap.set([2, 1, 1], 20);
        snap.set([3, 1, 1], 30);

        let bytes = encode(&snap, &test_state_to_str);
        // Resolver rejects block 20
        let (decoded, unknown) = decode(&bytes, &|s| {
            if s.starts_with("minecraft:test_block_20") {
                None
            } else {
                test_str_to_state(s)
            }
        })
        .unwrap();

        assert_eq!(decoded.get([1, 1, 1]), 10);
        assert_eq!(decoded.get([2, 1, 1]), AIR_STATE);
        assert_eq!(decoded.get([3, 1, 1]), 30);
        assert_eq!(unknown, vec!["minecraft:test_block_20[variant=6]"]);
    }

    #[test]
    fn property_random_snapshots_roundtrip() {
        let mut seed: u64 = 0xC0DE_C001_5EED_9999;
        let mut next = || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed
        };

        for case in 0..30 {
            let scale = if case % 2 == 0 { 32 } else { 16 };
            let mut snap = Snapshot::new(scale);
            let sec_count = 1 + (next() % 5) as i16;
            for s in 0..sec_count {
                let kind = next() % 3;
                let mut buf = [0u16; SECTION_VOLUME];
                match kind {
                    0 => {
                        let st = 1 + (next() % 30) as u16;
                        buf.fill(st);
                    }
                    1 => {
                        let a = (next() % 50) as u16;
                        let b = 1 + (next() % 50) as u16;
                        for slot in &mut buf {
                            *slot = if next() % 2 == 0 { a } else { b };
                        }
                    }
                    _ => {
                        for slot in &mut buf {
                            *slot = (next() % 200) as u16;
                        }
                    }
                }
                snap.replace_section([s, 0, (next() % 2) as i16], &buf);
            }
            let bytes = encode(&snap, &test_state_to_str);
            let (decoded, unknown) = decode(&bytes, &test_str_to_state).unwrap();
            assert!(unknown.is_empty());
            assert_eq!(decoded.section_count(), snap.section_count());
            for (&k, sec) in snap.sections() {
                assert_eq!(decoded.section(k).unwrap().hash(), sec.hash());
            }
        }
    }

    #[test]
    fn fuzz_2000_random_byte_strings_never_panic() {
        let mut seed: u64 = 0xF022_B17E_DEAD_BEEF;
        let mut next = || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed
        };

        for i in 0..2000 {
            let len = (next() % 256) as usize;
            let mut bytes = Vec::with_capacity(len);
            if i % 4 == 0 && len >= 4 {
                // Inject valid magic to exercise deeper parser branches.
                bytes.extend_from_slice(&MAGIC);
                for _ in 4..len {
                    bytes.push((next() & 0xFF) as u8);
                }
            } else {
                for _ in 0..len {
                    bytes.push((next() & 0xFF) as u8);
                }
            }
            let _ = decode(&bytes, &test_str_to_state);
        }
    }

    #[test]
    fn fuzz_500_truncations_and_bit_flips_never_panic() {
        let mut snap = Snapshot::new(32);
        let mut buf = [0u16; SECTION_VOLUME];
        for (i, slot) in buf.iter_mut().enumerate() {
            *slot = (i % 40) as u16;
        }
        snap.replace_section([0, 0, 0], &buf);
        snap.replace_section([1, 0, 0], &[7u16; SECTION_VOLUME]);
        snap.set_block_entity([2, 3, 4], vec![0x0A, 0x00]);
        let valid = encode(&snap, &test_state_to_str);

        let mut seed: u64 = 0x511F_7A11_1234_5678;
        let mut next = || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed
        };

        for i in 0..500 {
            if i < 250 {
                // Random truncation
                let cut = (next() as usize) % valid.len();
                let res = decode(&valid[..cut], &test_str_to_state);
                assert!(res.is_err(), "truncated snapshot at {cut} unexpectedly succeeded");
            } else {
                // Random bit flips
                let mut mutated = valid.clone();
                let flips = 1 + (next() % 5) as usize;
                for _ in 0..flips {
                    let pos = (next() as usize) % mutated.len();
                    let bit = 1u8 << (next() % 8);
                    mutated[pos] ^= bit;
                }
                let _ = decode(&mutated, &test_str_to_state);
            }
        }
    }

    #[test]
    fn encode_writes_wjs2_and_decode_distinguishes_v1_and_v2() {
        let mut snap = Snapshot::new(8);
        snap.set([1, 2, 3], 42);

        let v2_bytes = encode(&snap, &test_state_to_str);
        assert_eq!(&v2_bytes[..4], b"WJS2");
        let (d2, unk2, fmt2) = decode_with_format(&v2_bytes, &test_str_to_state).unwrap();
        assert_eq!(fmt2, SnapshotFormat::V2);
        assert!(unk2.is_empty());
        assert_eq!(d2.get([1, 2, 3]), 42);

        let v1_bytes = encode_v1(&snap, &test_state_to_str);
        assert_eq!(&v1_bytes[..4], b"WJS1");
        let (d1, unk1, fmt1) = decode_with_format(&v1_bytes, &test_str_to_state).unwrap();
        assert_eq!(fmt1, SnapshotFormat::V1);
        assert!(unk1.is_empty());
        assert_eq!(d1.get([1, 2, 3]), 42);

        let mut bad = v2_bytes;
        bad[3] = b'3';
        assert!(decode_with_format(&bad, &test_str_to_state).is_err());
    }
}
