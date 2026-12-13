//! The persisted **outside cache** of a placed jar: the block states of the area the interior
//! view samples (the offsets of [`outside_offsets`](super::interior::outside_offsets) plus the
//! floor cells), kept so the outside can be drawn while its chunks are not loaded.
//!
//! A plugin cannot read region files and cannot load chunks, so the only way to "read cold" is
//! the plugin's own copy, captured while the area was loaded. This module is host independent:
//!
//! * [`Layout`]: what a cache is valid for (outside world, origin, radius, scale, assembly,
//!   entry count); a cache with another layout is **stale** and ignored;
//! * [`encode`] / [`decode`]: the `WJO3` file format (`WJO2` without contents and `WJO1` without
//!   light either still load). States are stored as block state
//!   **strings** (never numeric ids); the entries are written in a canonical spatial order
//!   (`y`, `x`, `z`) and run-length encoded, because the sampling order (by distance) compresses
//!   badly;
//! * [`OutsideCache`]: the in-memory LRU with dirty tracking and a byte budget.
//!
//! # File format `WJO3`
//!
//! ```text
//! "WJO3"   ("WJO2": the same without the content section, "WJO1": without light either)
//! varint radius, varint scale, varint width, varint height, varint depth
//! zigzag origin x, y, z
//! varint world-name length, world-name bytes (UTF-8)
//! u64 LE  layout key  (placement hash: world, origin, radius, scale, assembly cells)
//! varint  entries     (sampling offsets + floor cells)
//! u64 LE  payload hash (FNV-1a of every byte after this field)
//! payload:
//!   varint palette length, then per entry: varint length, block state string bytes
//!   varint run count, then per run: varint run length, varint palette index
//!   WJO2 only: u8 has-light (0 / 1); with light: varint run count, then per run: varint run
//!   length, u8 light byte (block | sky << 4, plan 17), in the same canonical order
//!   WJO3 only: u8 has-contents (0 / 1); with contents: varint count, then per record: varint
//!   entry index (sampling order), varint length, the content record
//!   ([`content::encode_record`](super::content::encode_record), plan 18; never raw NBT)
//! ```
//! Decoding never panics: truncated or garbage input returns `Err`.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use crate::assembly::JarAssembly;
use crate::error::CoreError;
use crate::ids::JarId;
use crate::preview::interior::{floor_cells, occlusion_key};
use crate::snapshot::AIR_STATE;
use crate::snapshot_codec::{Reader, write_varint, write_zigzag_i32};

/// File magic of format v1 (no light; still read).
pub const MAGIC_V1: [u8; 4] = *b"WJO1";
/// File magic of format v2 (states and light, no contents; still read).
pub const MAGIC_V2: [u8; 4] = *b"WJO2";
/// File magic of format v3 (states, light and content records), the one written.
pub const MAGIC: [u8; 4] = *b"WJO3";
/// Most content records stored per cache.
pub const MAX_CONTENT_RECORDS: usize = 4096;
/// Longest content record stored.
const MAX_CONTENT_RECORD: usize = 64 * 1024;

/// Content records by entry index (sampling order), sorted by index (plan 18 §3.6.1).
pub type ContentList = Vec<(u32, Vec<u8>)>;
/// Shared [`ContentList`].
pub type ContentRecords = Arc<ContentList>;
/// Longest outside world name accepted.
const MAX_WORLD_NAME: usize = 256;
/// Longest block state string accepted.
const MAX_STATE_STR_LEN: usize = 4096;
/// Sanity bound of a radius / scale / size field of the header.
const MAX_HEADER_FIELD: u32 = 1 << 20;
/// Fixed memory overhead charged per cache entry on top of its states.
const ENTRY_OVERHEAD: usize = 160;

const FNV_OFFSET: u64 = 0xcbf2_9ce4_8422_2325;
const FNV_PRIME: u64 = 0x0000_0100_0000_01b3;

/// FNV-1a 64 over `bytes`.
#[must_use]
pub fn fnv1a(bytes: &[u8]) -> u64 {
    let mut h = FNV_OFFSET;
    for &b in bytes {
        h ^= u64::from(b);
        h = h.wrapping_mul(FNV_PRIME);
    }
    h
}

/// What a cached state list is valid for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Layout {
    /// Outside world (folder name).
    pub world: String,
    /// Outside origin block of the jar.
    pub origin: [i32; 3],
    /// `preview.interior.outside-radius`.
    pub radius: i32,
    /// Interior scale.
    pub scale: i32,
    /// Assembly bounding size in cells `(width, height, depth)`.
    pub size: [i32; 3],
    /// Placement hash ([`Layout::key_for`]): covers world, origin, radius, scale and every cell.
    pub key: u64,
    /// Number of states: sampling offsets plus floor cells.
    pub entries: usize,
}

impl Layout {
    /// The placement hash a layout of these inputs has (the occlusion key).
    #[must_use]
    pub fn key_for(world: &str, origin: [i32; 3], radius: i32, scale: i32, assembly: &JarAssembly) -> u64 {
        occlusion_key(world, origin, radius, scale, assembly)
    }

    /// The layout of a jar whose sampling list has `offsets` entries.
    #[must_use]
    pub fn new(world: &str, origin: [i32; 3], radius: i32, scale: i32, assembly: &JarAssembly, offsets: usize) -> Self {
        Self {
            world: world.to_owned(),
            origin,
            radius,
            scale,
            size: [assembly.width(), assembly.height(), assembly.depth()],
            key: Self::key_for(world, origin, radius, scale, assembly),
            entries: offsets.saturating_add(floor_cells(assembly).len()),
        }
    }

    /// Bytes charged for a cached entry of this layout.
    #[must_use]
    pub fn memory_bytes(&self) -> usize {
        // Two bytes of state and one of light per entry.
        self.entries
            .saturating_mul(3)
            .saturating_add(ENTRY_OVERHEAD)
            .saturating_add(self.world.len())
    }
}

/// The canonical (spatial) order of a state list: `result[k]` is the sampling index of the
/// `k`-th entry in `(dy, dx, dz)` order; floor cells (entries after the offsets) keep their order
/// at the end. Used by [`encode`] and [`decode`] so runs follow the terrain, not the distance.
#[must_use]
pub fn canonical_order(offsets: &[[i32; 3]], total: usize) -> Vec<u32> {
    let mut idx: Vec<u32> = (0..offsets.len()).filter_map(|i| u32::try_from(i).ok()).collect();
    idx.sort_unstable_by_key(|&i| {
        let d = usize::try_from(i).ok().and_then(|i| offsets.get(i)).copied().unwrap_or([0; 3]);
        (d[1], d[0], d[2])
    });
    idx.extend((offsets.len()..total).filter_map(|i| u32::try_from(i).ok()));
    idx
}

/// Encodes `states` (sampling order) and, when known, their `light` bytes for `layout`.
/// `to_string` maps a runtime state id to its canonical block state string; an id it cannot name
/// is written as air.
///
/// # Errors
/// `states`, `light` or `perm` do not have `layout.entries` entries.
pub fn encode(
    layout: &Layout,
    perm: &[u32],
    states: &[u16],
    light: Option<&[u8]>,
    to_string: &dyn Fn(u16) -> Option<String>,
) -> Result<Vec<u8>, CoreError> {
    encode_with_contents(layout, perm, states, light, None, to_string)
}

/// [`encode`] with the content records of the area (indices at or beyond the entries are
/// skipped).
///
/// # Errors
/// `states`, `light` or `perm` do not have `layout.entries` entries.
pub fn encode_with_contents(
    layout: &Layout,
    perm: &[u32],
    states: &[u16],
    light: Option<&[u8]>,
    contents: Option<&[(u32, Vec<u8>)]>,
    to_string: &dyn Fn(u16) -> Option<String>,
) -> Result<Vec<u8>, CoreError> {
    if states.len() != layout.entries
        || perm.len() != layout.entries
        || light.is_some_and(|l| l.len() != layout.entries)
    {
        return Err(CoreError::InvalidArgument(format!(
            "outside cache: {} states / {} order entries for {} entries",
            states.len(),
            perm.len(),
            layout.entries
        )));
    }
    let mut palette: Vec<String> = Vec::new();
    let mut by_string: HashMap<String, u32> = HashMap::new();
    let mut by_state: HashMap<u16, u32> = HashMap::new();
    let mut intern = |state: u16| -> u32 {
        if let Some(&i) = by_state.get(&state) {
            return i;
        }
        let name = to_string(state)
            .filter(|s| !s.is_empty() && s.len() <= MAX_STATE_STR_LEN)
            .unwrap_or_else(|| "minecraft:air".to_owned());
        let next = u32::try_from(palette.len()).unwrap_or(u32::MAX);
        let i = *by_string.entry(name.clone()).or_insert_with(|| {
            palette.push(name);
            next
        });
        by_state.insert(state, i);
        i
    };

    // Runs over the canonical order.
    let mut runs: Vec<(u32, u32)> = Vec::new();
    for &src in perm {
        let state = usize::try_from(src).ok().and_then(|i| states.get(i)).copied().unwrap_or(AIR_STATE);
        let pidx = intern(state);
        match runs.last_mut() {
            Some((len, idx)) if *idx == pidx => *len = len.saturating_add(1),
            _ => runs.push((1, pidx)),
        }
    }

    let mut payload: Vec<u8> = Vec::with_capacity(runs.len().saturating_mul(3).saturating_add(256));
    write_varint(&mut payload, u32::try_from(palette.len()).unwrap_or(u32::MAX));
    for s in &palette {
        write_varint(&mut payload, u32::try_from(s.len()).unwrap_or(u32::MAX));
        payload.extend_from_slice(s.as_bytes());
    }
    write_varint(&mut payload, u32::try_from(runs.len()).unwrap_or(u32::MAX));
    for (len, idx) in &runs {
        write_varint(&mut payload, *len);
        write_varint(&mut payload, *idx);
    }
    match light {
        None => payload.push(0),
        Some(light) => {
            payload.push(1);
            let mut lruns: Vec<(u32, u8)> = Vec::new();
            for &src in perm {
                let b = usize::try_from(src).ok().and_then(|i| light.get(i)).copied().unwrap_or(0);
                match lruns.last_mut() {
                    Some((len, v)) if *v == b => *len = len.saturating_add(1),
                    _ => lruns.push((1, b)),
                }
            }
            write_varint(&mut payload, u32::try_from(lruns.len()).unwrap_or(u32::MAX));
            for (len, v) in &lruns {
                write_varint(&mut payload, *len);
                payload.push(*v);
            }
        }
    }
    match contents {
        None => payload.push(0),
        Some(records) => {
            payload.push(1);
            let kept: Vec<&(u32, Vec<u8>)> = records
                .iter()
                .filter(|(i, r)| usize::try_from(*i).is_ok_and(|i| i < layout.entries) && !r.is_empty() && r.len() <= MAX_CONTENT_RECORD)
                .take(MAX_CONTENT_RECORDS)
                .collect();
            write_varint(&mut payload, u32::try_from(kept.len()).unwrap_or(0));
            for (i, r) in kept {
                write_varint(&mut payload, *i);
                write_varint(&mut payload, u32::try_from(r.len()).unwrap_or(0));
                payload.extend_from_slice(r);
            }
        }
    }

    let mut out: Vec<u8> = Vec::with_capacity(payload.len().saturating_add(96));
    out.extend_from_slice(&MAGIC);
    write_varint(&mut out, u32::try_from(layout.radius.max(0)).unwrap_or(0));
    write_varint(&mut out, u32::try_from(layout.scale.max(0)).unwrap_or(0));
    for v in layout.size {
        write_varint(&mut out, u32::try_from(v.max(0)).unwrap_or(0));
    }
    for v in layout.origin {
        write_zigzag_i32(&mut out, v);
    }
    write_varint(&mut out, u32::try_from(layout.world.len()).unwrap_or(0));
    out.extend_from_slice(layout.world.as_bytes());
    out.extend_from_slice(&layout.key.to_le_bytes());
    write_varint(&mut out, u32::try_from(layout.entries).unwrap_or(u32::MAX));
    out.extend_from_slice(&fnv1a(&payload).to_le_bytes());
    out.extend_from_slice(&payload);
    Ok(out)
}

/// Result of a successful [`decode`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Loaded {
    /// The file belongs to the expected layout: the states in sampling order, and the strings
    /// the resolver did not know (decoded as air).
    Fresh {
        /// One state per entry.
        states: Vec<u16>,
        /// One light byte per entry, when the file has them (`WJO2` with light).
        light: Option<Vec<u8>>,
        /// Content records by entry index (`WJO3` with contents).
        contents: Option<ContentList>,
        /// Unknown block state strings, deduplicated.
        unknown: Vec<String>,
    },
    /// A well-formed header of another layout (the jar moved, grew, the radius changed): the
    /// file is ignored.
    Stale,
}

fn parse_err(msg: &str) -> CoreError {
    CoreError::Parse(format!("outside cache: {msg}"))
}

fn header_field(r: &mut Reader<'_>, what: &str) -> Result<i32, CoreError> {
    let v = r.read_varint()?;
    if v > MAX_HEADER_FIELD {
        return Err(parse_err(&format!("{what} {v} out of range")));
    }
    i32::try_from(v).map_err(|_| parse_err(what))
}

/// Decodes a `WJO2` (or `WJO1`) file for `expect`. `perm` is [`canonical_order`] of the expected offsets;
/// `resolve` maps a block state string to a runtime id.
///
/// # Errors
/// Truncated, garbage or checksum-failing input (`CoreError::Parse`).
pub fn decode(
    input: &[u8],
    expect: &Layout,
    perm: &[u32],
    resolve: &dyn Fn(&str) -> Option<u16>,
) -> Result<Loaded, CoreError> {
    let mut r = Reader::new(input);
    let magic = r.read_bytes(4)?;
    let v3 = magic == MAGIC;
    let v2 = v3 || magic == MAGIC_V2;
    if !v2 && magic != MAGIC_V1 {
        return Err(parse_err("bad magic (expected WJO3, WJO2 or WJO1)"));
    }
    let radius = header_field(&mut r, "radius")?;
    let scale = header_field(&mut r, "scale")?;
    let size = [
        header_field(&mut r, "width")?,
        header_field(&mut r, "height")?,
        header_field(&mut r, "depth")?,
    ];
    let origin = [r.read_zigzag_i32()?, r.read_zigzag_i32()?, r.read_zigzag_i32()?];
    let wlen = r.read_varint()? as usize;
    if wlen > MAX_WORLD_NAME {
        return Err(parse_err("world name too long"));
    }
    let world = std::str::from_utf8(r.read_bytes(wlen)?)
        .map_err(|_| parse_err("world name is not UTF-8"))?
        .to_owned();
    let key = u64::from_le_bytes(read8(&mut r)?);
    let entries = r.read_varint()? as usize;
    let payload_hash = u64::from_le_bytes(read8(&mut r)?);
    let payload = r.rest();
    if fnv1a(payload) != payload_hash {
        return Err(parse_err("payload checksum mismatch"));
    }
    let found = Layout {
        world,
        origin,
        radius,
        scale,
        size,
        key,
        entries,
    };
    if found != *expect {
        return Ok(Loaded::Stale);
    }
    if perm.len() != expect.entries {
        return Err(CoreError::InvalidArgument("outside cache: order does not match the layout".to_owned()));
    }

    let mut p = Reader::new(payload);
    let palette_len = p.read_varint()? as usize;
    if palette_len == 0 || palette_len > expect.entries.max(1) || palette_len > p.remaining() {
        return Err(parse_err("palette length out of range"));
    }
    let mut palette: Vec<u16> = Vec::with_capacity(palette_len);
    let mut unknown: Vec<String> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    for _ in 0..palette_len {
        let slen = p.read_varint()? as usize;
        if slen == 0 || slen > MAX_STATE_STR_LEN {
            return Err(parse_err("palette string length out of range"));
        }
        let s = std::str::from_utf8(p.read_bytes(slen)?).map_err(|_| parse_err("palette string is not UTF-8"))?;
        match resolve(s) {
            Some(id) => palette.push(id),
            None => {
                palette.push(AIR_STATE);
                if seen.insert(s.to_owned()) {
                    unknown.push(s.to_owned());
                }
            }
        }
    }
    let run_count = p.read_varint()? as usize;
    if run_count > p.remaining() {
        return Err(parse_err("run count exceeds the data"));
    }
    let mut states = vec![AIR_STATE; expect.entries];
    let mut at = 0usize;
    for _ in 0..run_count {
        let len = p.read_varint()? as usize;
        let idx = p.read_varint()? as usize;
        let state = palette.get(idx).copied().ok_or_else(|| parse_err("palette index out of range"))?;
        let end = at.checked_add(len).filter(|&e| len > 0 && e <= expect.entries).ok_or_else(|| parse_err("run overflows the entries"))?;
        for k in at..end {
            let slot = perm
                .get(k)
                .and_then(|&src| usize::try_from(src).ok())
                .and_then(|i| states.get_mut(i))
                .ok_or_else(|| parse_err("order index out of range"))?;
            *slot = state;
        }
        at = end;
    }
    if at != expect.entries {
        return Err(parse_err("runs do not cover the entries exactly"));
    }
    let light = if v2 { decode_light(&mut p, expect.entries, perm)? } else { None };
    let contents = if v3 { decode_contents(&mut p, expect.entries)? } else { None };
    if p.remaining() != 0 {
        return Err(parse_err("trailing bytes after the payload"));
    }
    Ok(Loaded::Fresh { states, light, contents, unknown })
}

/// The content section of a `WJO3` payload.
fn decode_contents(p: &mut Reader<'_>, entries: usize) -> Result<Option<ContentList>, CoreError> {
    match p.read_bytes(1)?.first().copied().unwrap_or(0) {
        0 => return Ok(None),
        1 => {}
        _ => return Err(parse_err("bad content flag")),
    }
    let count = p.read_varint()? as usize;
    if count > MAX_CONTENT_RECORDS || count > p.remaining() {
        return Err(parse_err("content count out of range"));
    }
    let mut out: Vec<(u32, Vec<u8>)> = Vec::with_capacity(count);
    for _ in 0..count {
        let index = p.read_varint()?;
        let len = p.read_varint()? as usize;
        if usize::try_from(index).map_or(true, |i| i >= entries) || len == 0 || len > MAX_CONTENT_RECORD {
            return Err(parse_err("content record out of range"));
        }
        out.push((index, p.read_bytes(len)?.to_vec()));
    }
    out.sort_by_key(|(i, _)| *i);
    out.dedup_by_key(|(i, _)| *i);
    Ok(Some(out))
}

/// The light section of a `WJO2` payload.
fn decode_light(p: &mut Reader<'_>, entries: usize, perm: &[u32]) -> Result<Option<Vec<u8>>, CoreError> {
    let flag = p.read_bytes(1)?.first().copied().unwrap_or(0);
    match flag {
        0 => return Ok(None),
        1 => {}
        _ => return Err(parse_err("bad light flag")),
    }
    let run_count = p.read_varint()? as usize;
    if run_count > p.remaining() {
        return Err(parse_err("light run count exceeds the data"));
    }
    let mut light = vec![0u8; entries];
    let mut at = 0usize;
    for _ in 0..run_count {
        let len = p.read_varint()? as usize;
        let v = p.read_bytes(1)?.first().copied().unwrap_or(0);
        let end = at.checked_add(len).filter(|&e| len > 0 && e <= entries).ok_or_else(|| parse_err("light run overflows the entries"))?;
        for k in at..end {
            let slot = perm
                .get(k)
                .and_then(|&src| usize::try_from(src).ok())
                .and_then(|i| light.get_mut(i))
                .ok_or_else(|| parse_err("order index out of range"))?;
            *slot = v;
        }
        at = end;
    }
    if at != entries {
        return Err(parse_err("light runs do not cover the entries exactly"));
    }
    Ok(Some(light))
}

fn read8(r: &mut Reader<'_>) -> Result<[u8; 8], CoreError> {
    let b = r.read_bytes(8)?;
    let mut out = [0u8; 8];
    for (slot, v) in out.iter_mut().zip(b) {
        *slot = *v;
    }
    Ok(out)
}

/// Whether the outside block `pos` lies inside the sampling box of a jar (the assembly box
/// inflated by `radius`), the same test a scene uses for `transport_block`.
#[must_use]
pub fn sample_box_contains(origin: [i32; 3], assembly: &JarAssembly, radius: i32, pos: [i32; 3]) -> bool {
    let lo = |o: i32, m: i32| o.saturating_add(m).saturating_sub(radius);
    let hi = |o: i32, m: i32| o.saturating_add(m).saturating_add(radius);
    pos[0] >= lo(origin[0], assembly.min_x())
        && pos[0] < hi(origin[0], assembly.max_x())
        && pos[1] >= lo(origin[1], assembly.min_y())
        && pos[1] < hi(origin[1], assembly.max_y())
        && pos[2] >= lo(origin[2], assembly.min_z())
        && pos[2] < hi(origin[2], assembly.max_z())
}

// ---------------------------------------------------------------------------------------------
// In-memory cache
// ---------------------------------------------------------------------------------------------

/// One cached state list.
#[derive(Clone, Debug)]
pub struct Entry {
    /// What the states are valid for.
    pub layout: Layout,
    /// The states in sampling order (shared with the scene that drew them).
    pub states: Arc<Vec<u16>>,
    /// Their light bytes, when read (plan 17).
    pub light: Option<Arc<Vec<u8>>>,
    /// Content records of the area, when read (plan 18).
    pub contents: Option<ContentRecords>,
    /// Tick the entry became dirty (not saved yet), `None` when the file is current.
    pub dirty_since: Option<u64>,
    last_access: u64,
}

/// A dirty entry due for a save: jar, layout, states, light and content records.
pub type Due = (JarId, Layout, Arc<Vec<u16>>, Option<Arc<Vec<u8>>>, Option<ContentRecords>);

/// Answer of [`OutsideCache::get`].
#[derive(Clone, Debug)]
pub enum Lookup {
    /// A current entry: states and, when read, their light.
    Hit(Arc<Vec<u16>>, Option<Arc<Vec<u8>>>),
    /// An entry of another layout was dropped: its file is stale too.
    Stale,
    /// Nothing in memory; the file has not been looked for yet.
    Cold,
    /// Nothing in memory and the disk has none either.
    Absent,
}

/// What [`OutsideCache::put`] did.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum PutOutcome {
    /// Same layout and same states: nothing to write.
    Unchanged,
    /// Stored; the entry is dirty until saved.
    Stored,
}

/// LRU of the outside caches of placed jars, bounded by a byte budget.
#[derive(Debug, Default)]
pub struct OutsideCache {
    entries: HashMap<JarId, Entry>,
    /// Jars known to have no file on disk (so a miss does not probe the disk again).
    absent: HashSet<JarId>,
    dirty: HashSet<JarId>,
    clock: u64,
    bytes: usize,
}

impl OutsideCache {
    /// Looks `jar` up for `layout` (touches the entry).
    pub fn get(&mut self, jar: JarId, layout: &Layout) -> Lookup {
        self.clock = self.clock.wrapping_add(1);
        let clock = self.clock;
        match self.entries.get_mut(&jar) {
            Some(e) if e.layout == *layout => {
                e.last_access = clock;
                Lookup::Hit(Arc::clone(&e.states), e.light.clone())
            }
            Some(_) => {
                self.remove(jar);
                self.absent.insert(jar);
                Lookup::Stale
            }
            None if self.absent.contains(&jar) => Lookup::Absent,
            None => Lookup::Cold,
        }
    }

    /// The layout key of the entry of `jar`, if any (no touch).
    #[must_use]
    pub fn key_of(&self, jar: JarId) -> Option<u64> {
        self.entries.get(&jar).map(|e| e.layout.key)
    }

    /// Stores freshly read states (and their light). Equal content under the same layout is
    /// [`PutOutcome::Unchanged`]; states read without light keep the light already held for
    /// equal states.
    pub fn put(
        &mut self,
        jar: JarId,
        layout: Layout,
        states: Arc<Vec<u16>>,
        light: Option<Arc<Vec<u8>>>,
        now: u64,
    ) -> PutOutcome {
        self.clock = self.clock.wrapping_add(1);
        let clock = self.clock;
        if let Some(e) = self.entries.get_mut(&jar)
            && e.layout == layout
            && (Arc::ptr_eq(&e.states, &states) || e.states.as_slice() == states.as_slice())
            && (light.is_none() || e.light.as_deref().map(Vec::as_slice) == light.as_deref().map(Vec::as_slice))
        {
            e.last_access = clock;
            return PutOutcome::Unchanged;
        }
        let since = self
            .entries
            .get(&jar)
            .and_then(|e| e.dirty_since)
            .unwrap_or(now);
        // The content records of the same area stay (they are re-read on their own cycle).
        let contents = self.entries.get(&jar).filter(|e| e.layout == layout).and_then(|e| e.contents.clone());
        self.insert(jar, layout, states, light, contents, Some(since));
        self.dirty.insert(jar);
        PutOutcome::Stored
    }

    /// Stores states (light, content records) loaded from the file (clean).
    pub fn insert_loaded(
        &mut self,
        jar: JarId,
        layout: Layout,
        states: Arc<Vec<u16>>,
        light: Option<Arc<Vec<u8>>>,
        contents: Option<ContentRecords>,
    ) {
        self.insert(jar, layout, states, light, contents, None);
        self.dirty.remove(&jar);
    }

    /// Stores the content records read for the area of `jar` (plan 18), when the entry is of the
    /// layout `key`. Returns whether they changed (the entry is dirty then).
    pub fn put_contents(&mut self, jar: JarId, key: u64, contents: ContentRecords, now: u64) -> bool {
        let Some(e) = self.entries.get_mut(&jar) else {
            return false;
        };
        if e.layout.key != key || e.contents.as_deref().map(Vec::as_slice) == Some(contents.as_slice()) {
            return false;
        }
        let old = entry_bytes(e);
        e.contents = Some(contents);
        e.dirty_since = e.dirty_since.or(Some(now));
        let new = entry_bytes(e);
        self.bytes = self.bytes.saturating_sub(old).saturating_add(new);
        self.dirty.insert(jar);
        true
    }

    /// The content records held for `jar` under the layout `key` (no touch).
    #[must_use]
    pub fn contents_of(&self, jar: JarId, key: u64) -> Option<ContentRecords> {
        self.entries.get(&jar).filter(|e| e.layout.key == key).and_then(|e| e.contents.clone())
    }

    fn insert(
        &mut self,
        jar: JarId,
        layout: Layout,
        states: Arc<Vec<u16>>,
        light: Option<Arc<Vec<u8>>>,
        contents: Option<ContentRecords>,
        dirty_since: Option<u64>,
    ) {
        self.absent.remove(&jar);
        if let Some(old) = self.entries.remove(&jar) {
            self.bytes = self.bytes.saturating_sub(entry_bytes(&old));
        }
        let entry = Entry {
            layout,
            states,
            light,
            contents,
            dirty_since,
            last_access: self.clock,
        };
        self.bytes = self.bytes.saturating_add(entry_bytes(&entry));
        self.entries.insert(jar, entry);
    }

    /// Whether the disk is known to hold no file for `jar`.
    #[must_use]
    pub fn is_absent(&self, jar: JarId) -> bool {
        self.absent.contains(&jar)
    }

    /// A failed save: the entry stays dirty but is retried only after the debounce.
    pub fn postpone(&mut self, jar: JarId, now: u64) {
        if let Some(e) = self.entries.get_mut(&jar)
            && e.dirty_since.is_some()
        {
            e.dirty_since = Some(now);
        }
    }

    /// Notes that the disk has no file for `jar`.
    pub fn mark_absent(&mut self, jar: JarId) {
        if !self.entries.contains_key(&jar) {
            self.absent.insert(jar);
        }
    }

    /// Forgets `jar` entirely (memory, dirty and absent marks). Returns whether it held an entry.
    pub fn remove(&mut self, jar: JarId) -> bool {
        self.dirty.remove(&jar);
        self.absent.remove(&jar);
        match self.entries.remove(&jar) {
            Some(old) => {
                self.bytes = self.bytes.saturating_sub(entry_bytes(&old));
                true
            }
            None => false,
        }
    }

    /// Whether any entry waits for a save.
    #[must_use]
    pub fn has_dirty(&self) -> bool {
        !self.dirty.is_empty()
    }

    /// Dirty entries due for a save (dirty for at least `debounce` ticks, or all when `force`),
    /// oldest first, at most `limit`.
    #[must_use]
    pub fn due(&self, now: u64, debounce: u64, force: bool, limit: usize) -> Vec<Due> {
        if self.dirty.is_empty() {
            return Vec::new();
        }
        let mut v: Vec<(u64, JarId)> = self
            .dirty
            .iter()
            .filter_map(|id| {
                let since = self.entries.get(id)?.dirty_since?;
                (force || now.saturating_sub(since) >= debounce).then_some((since, *id))
            })
            .collect();
        v.sort_unstable();
        v.truncate(limit);
        v.into_iter()
            .filter_map(|(_, id)| {
                let e = self.entries.get(&id)?;
                Some((id, e.layout.clone(), Arc::clone(&e.states), e.light.clone(), e.contents.clone()))
            })
            .collect()
    }

    /// The file for `states` (and `contents`) was written: clears the dirty mark when the entry
    /// still holds those very states and records (a newer capture keeps it dirty).
    pub fn mark_saved(&mut self, jar: JarId, states: &Arc<Vec<u16>>, contents: Option<&ContentRecords>) {
        if let Some(e) = self.entries.get_mut(&jar)
            && Arc::ptr_eq(&e.states, states)
            && match (e.contents.as_ref(), contents) {
                (None, None) => true,
                (Some(a), Some(b)) => Arc::ptr_eq(a, b),
                _ => false,
            }
        {
            e.dirty_since = None;
            self.dirty.remove(&jar);
        }
    }

    /// Evicts least recently used **clean** entries until at most `budget_bytes` are held (dirty
    /// ones wait for their save). Returns how many were dropped.
    pub fn evict_to(&mut self, budget_bytes: usize) -> usize {
        if self.bytes <= budget_bytes {
            return 0;
        }
        let mut clean: Vec<(u64, JarId)> = self
            .entries
            .iter()
            .filter(|(id, _)| !self.dirty.contains(id))
            .map(|(id, e)| (e.last_access, *id))
            .collect();
        clean.sort_unstable();
        let mut dropped = 0usize;
        for (_, id) in clean {
            if self.bytes <= budget_bytes {
                break;
            }
            if let Some(old) = self.entries.remove(&id) {
                self.bytes = self.bytes.saturating_sub(entry_bytes(&old));
                dropped += 1;
            }
        }
        dropped
    }

    /// Bytes charged to the cache.
    #[must_use]
    pub const fn memory_bytes(&self) -> usize {
        self.bytes
    }

    /// Number of entries in memory.
    #[must_use]
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Whether nothing is held (no entry, no mark).
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty() && self.absent.is_empty()
    }

    /// Drops everything (`/jar reload`, tests).
    pub fn clear(&mut self) {
        self.entries.clear();
        self.absent.clear();
        self.dirty.clear();
        self.bytes = 0;
    }
}

/// Bytes charged for `e`: its layout's share plus its content records.
fn entry_bytes(e: &Entry) -> usize {
    let contents = e
        .contents
        .as_ref()
        .map_or(0, |c| c.iter().fold(0usize, |n, (_, r)| n.saturating_add(r.len()).saturating_add(32)));
    e.layout.memory_bytes().saturating_add(contents)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::preview::interior::{
        InteriorJob, JobParams, OcclusionCache, READ_UNIT, Stage, outside_offsets,
    };
    use crate::snapshot::StateFacts;

    const STONE: u16 = 1;
    const GLASS: u16 = 2;
    const GOLD: u16 = 41;

    fn name(id: u16) -> Option<String> {
        match id {
            0 => Some("minecraft:air".to_owned()),
            1 => Some("minecraft:stone".to_owned()),
            2 => Some("minecraft:glass".to_owned()),
            n => Some(format!("minecraft:test_block_{n}[facing=east,half=bottom]")),
        }
    }

    fn resolve(s: &str) -> Option<u16> {
        match s {
            "minecraft:air" => Some(0),
            "minecraft:stone" => Some(1),
            "minecraft:glass" => Some(2),
            other => other
                .strip_prefix("minecraft:test_block_")
                .and_then(|r| r.split('[').next())
                .and_then(|n| n.parse().ok()),
        }
    }

    fn facts() -> StateFacts {
        let mut f = StateFacts::new();
        f.record_preview(STONE, true, true);
        f.record_renderable_interior(STONE, true);
        f.record_preview(GLASS, false, false);
        f.record_renderable_interior(GLASS, true);
        f.record_preview(GOLD, true, true);
        f.record_renderable_interior(GOLD, true);
        f
    }

    fn params(assembly: JarAssembly, radius: i32, origin: [i32; 3], occlusion: bool) -> JobParams {
        let offsets = outside_offsets(radius, assembly.width(), assembly.height(), assembly.depth());
        JobParams {
            key: Layout::key_for("world", origin, radius, 4, &assembly),
            assembly,
            scale: 4,
            radius,
            origin,
            min_y: -64,
            max_y: 320,
            max_blocks: 4096,
            occlusion: occlusion.then_some((15, 128)),
            offsets,
            light: false,
            keep_pairs: true,
            index: None,
            fluids: crate::preview::fluid_mesh::FluidStyle::default(),
        }
    }

    type World = HashMap<[i32; 3], u16>;

    /// Ground at y <= 63 with some features, like a real outside.
    fn terrain(origin: [i32; 3]) -> World {
        let mut w = World::new();
        for x in -20..20 {
            for z in -20..20 {
                for y in 50..=63 {
                    w.insert([origin[0] + x, y, origin[2] + z], STONE);
                }
            }
        }
        w.insert([origin[0] - 2, 64, origin[2]], GOLD);
        w.insert([origin[0] + 3, 64, origin[2] + 1], GLASS);
        w.insert([origin[0], 66, origin[2] - 4], GOLD);
        w
    }

    fn drive(job: &mut InteriorJob) {
        let f = facts();
        let mut cache = OcclusionCache::default();
        let mut guard = 0;
        while !job.compute(&f, &mut cache, 64) {
            guard += 1;
            assert!(guard < 10_000);
        }
    }

    fn read_all(job: &mut InteriorJob, world: &World) {
        while job.stage() == Stage::Read {
            job.read(READ_UNIT, &mut |p| world.get(&p).copied().unwrap_or(0));
        }
    }

    fn layout_of(p: &JobParams) -> Layout {
        Layout::new("world", p.origin, p.radius, p.scale, &p.assembly, p.offsets.len())
    }

    #[test]
    fn light_is_captured_stored_and_read_back() {
        use crate::preview::wire::Light;
        let origin = [100, 64, -40];
        let mut p = params(JarAssembly::single(), 12, origin, true);
        p.light = true;
        let layout = layout_of(&p);
        let world = terrain(origin);
        let f = facts();
        let mut cache = OcclusionCache::default();
        let mut job = InteriorJob::capture(p.clone(), None);
        read_all(&mut job, &world);
        // With light the capture goes on: facts, grid, then the light reads.
        assert_eq!(job.stage(), Stage::Facts);
        while job.stage() != Stage::Light {
            job.compute(&f, &mut cache, 8);
        }
        let mut reads = 0;
        while job.stage() == Stage::Light {
            reads += job.read_light(64, &mut |q| Light::new(u8::try_from(q[0].rem_euclid(16)).unwrap(), 15));
        }
        assert_eq!(job.stage(), Stage::Done);
        assert!(reads > 0);
        let out = job.finish();
        let light = out.light.clone().unwrap();
        let perm = canonical_order(&p.offsets, layout.entries);
        let bytes = encode(&layout, &perm, &out.states, Some(&light), &name).unwrap();
        assert!(bytes.starts_with(b"WJO3"));
        match decode(&bytes, &layout, &perm, &resolve).unwrap() {
            Loaded::Fresh { states, light: back, .. } => {
                assert_eq!(&states, out.states.as_ref());
                assert_eq!(back.as_deref(), Some(light.as_slice()));
            }
            Loaded::Stale => panic!("stale"),
        }
        // The in-memory cache: equal states with other light is a change; without light it is not.
        let mut c = OutsideCache::default();
        let jar = jid(7);
        assert_eq!(c.put(jar, layout.clone(), Arc::clone(&out.states), Some(Arc::clone(&light)), 1), PutOutcome::Stored);
        assert_eq!(c.put(jar, layout.clone(), Arc::clone(&out.states), None, 2), PutOutcome::Unchanged);
        assert!(matches!(c.get(jar, &layout), Lookup::Hit(_, Some(_))));
        let other: Vec<u8> = light.iter().map(|b| b ^ 1).collect();
        assert_eq!(c.put(jar, layout.clone(), Arc::clone(&out.states), Some(Arc::new(other)), 3), PutOutcome::Stored);
    }

    /// Rebuilds `v3` (written without contents) as a file of `magic` whose payload lacks the
    /// last `strip` bytes.
    fn older_file(v3: &[u8], magic: &[u8; 4], strip: usize) -> Vec<u8> {
        let split = (12..v3.len())
            .find(|&k| fnv1a(&v3[k..]) == u64::from_le_bytes(v3[k - 8..k].try_into().unwrap()))
            .unwrap();
        let payload = &v3[split..v3.len() - strip];
        let mut out = magic.to_vec();
        out.extend_from_slice(&v3[4..split - 8]);
        out.extend_from_slice(&fnv1a(payload).to_le_bytes());
        out.extend_from_slice(payload);
        out
    }

    #[test]
    fn content_records_round_trip_and_a_wjo2_file_loads_without_them() {
        let origin = [100, 64, -40];
        let p = params(JarAssembly::single(), 12, origin, true);
        let layout = layout_of(&p);
        let mut job = InteriorJob::capture(p.clone(), None);
        read_all(&mut job, &terrain(origin));
        let states = job.states().to_vec();
        let perm = canonical_order(&p.offsets, layout.entries);
        let rec = crate::preview::content::encode_record(&crate::preview::content::Content::Pot {
            sherds: [None, None, None, Some("minecraft:skull_pottery_sherd".to_owned())],
        });
        let last = u32::try_from(layout.entries - 1).unwrap();
        let contents = vec![(3u32, rec.clone()), (last, vec![9, 9]), (last + 5, vec![1])];
        let bytes = encode_with_contents(&layout, &perm, &states, None, Some(&contents), &name).unwrap();
        match decode(&bytes, &layout, &perm, &resolve).unwrap() {
            Loaded::Fresh { states: back, contents: Some(c), .. } => {
                assert_eq!(back, states);
                // The record beyond the entries was not written.
                assert_eq!(c, vec![(3, rec), (last, vec![9, 9])]);
            }
            other => panic!("{other:?}"),
        }
        // Truncations of the content section are errors, never a panic.
        for cut in 1..12 {
            assert!(decode(bytes.get(..bytes.len() - cut).unwrap(), &layout, &perm, &resolve).is_err(), "cut {cut}");
        }
        // A WJO2 file: the payload without the content flag.
        let v3 = encode(&layout, &perm, &states, None, &name).unwrap();
        let v2 = older_file(&v3, b"WJO2", 1);
        match decode(&v2, &layout, &perm, &resolve).unwrap() {
            Loaded::Fresh { states: back, light, contents, .. } => {
                assert_eq!(back, states);
                assert!(light.is_none() && contents.is_none());
            }
            Loaded::Stale => panic!("stale"),
        }
        // A WJO2 file with a content section is malformed (trailing bytes).
        assert!(decode(&older_file(&bytes, b"WJO2", 0), &layout, &perm, &resolve).is_err());
    }

    #[test]
    fn contents_dirty_the_entry_and_survive_a_state_update() {
        let mut c = OutsideCache::default();
        let jar = jid(3);
        let layout = lay(10);
        let states = Arc::new(vec![0u16; 10]);
        assert_eq!(c.put(jar, layout.clone(), Arc::clone(&states), None, 1), PutOutcome::Stored);
        c.mark_saved(jar, &states, None);
        assert!(!c.has_dirty());
        let recs: ContentRecords = Arc::new(vec![(2, vec![4, 1])]);
        // Another layout key: ignored.
        assert!(!c.put_contents(jar, layout.key ^ 1, Arc::clone(&recs), 5));
        assert!(c.put_contents(jar, layout.key, Arc::clone(&recs), 5));
        assert!(!c.put_contents(jar, layout.key, Arc::new(vec![(2, vec![4, 1])]), 6), "equal records");
        let due = c.due(0, 0, true, 4);
        let (_, _, due_states, _, due_contents) = due.first().cloned().unwrap();
        assert_eq!(due_contents.as_deref(), Some(recs.as_ref()));
        // New records after the save started keep the entry dirty.
        let newer: ContentRecords = Arc::new(vec![(2, vec![4, 2])]);
        assert!(c.put_contents(jar, layout.key, Arc::clone(&newer), 7));
        c.mark_saved(jar, &due_states, due_contents.as_ref());
        assert!(c.has_dirty());
        c.mark_saved(jar, &due_states, Some(&newer));
        assert!(!c.has_dirty());
        // New states of the same layout keep the records.
        let changed = Arc::new(vec![1u16; 10]);
        assert_eq!(c.put(jar, layout.clone(), changed, None, 8), PutOutcome::Stored);
        assert_eq!(c.contents_of(jar, layout.key).as_deref(), Some(newer.as_ref()));
    }

    #[test]
    fn an_old_wjo1_file_still_loads_without_light() {
        let origin = [100, 64, -40];
        let p = params(JarAssembly::single(), 12, origin, true);
        let layout = layout_of(&p);
        let mut job = InteriorJob::capture(p.clone(), None);
        read_all(&mut job, &terrain(origin));
        let states = job.states().to_vec();
        let perm = canonical_order(&p.offsets, layout.entries);
        let v2 = encode(&layout, &perm, &states, None, &name).unwrap();
        // Rebuild the v1 file: same header, the payload without the light and content flags, its
        // own hash.
        let split = (12..v2.len())
            .find(|&k| fnv1a(&v2[k..]) == u64::from_le_bytes(v2[k - 8..k].try_into().unwrap()))
            .unwrap();
        let payload = &v2[split..v2.len() - 2];
        let mut v1 = b"WJO1".to_vec();
        v1.extend_from_slice(&v2[4..split - 8]);
        v1.extend_from_slice(&fnv1a(payload).to_le_bytes());
        v1.extend_from_slice(payload);
        match decode(&v1, &layout, &perm, &resolve).unwrap() {
            Loaded::Fresh { states: back, light, .. } => {
                assert_eq!(back, states);
                assert!(light.is_none());
            }
            Loaded::Stale => panic!("stale"),
        }
        let mut bad = v1.clone();
        bad[3] = b'9';
        assert!(decode(&bad, &layout, &perm, &resolve).is_err());
    }

    #[test]
    fn roundtrip_restores_every_state_in_sampling_order() {
        let origin = [100, 64, -40];
        let p = params(JarAssembly::single(), 12, origin, true);
        let layout = layout_of(&p);
        let world = terrain(origin);
        let mut job = InteriorJob::capture(p.clone(), None);
        read_all(&mut job, &world);
        assert_eq!(job.stage(), Stage::Done);
        let states = job.states().to_vec();
        assert_eq!(states.len(), layout.entries);
        let perm = canonical_order(&p.offsets, layout.entries);
        let bytes = encode(&layout, &perm, &states, None, &name).unwrap();
        // Default radius: the whole cache of a jar is a small file (terrain compresses by runs).
        assert!(bytes.len() < 4000, "{} bytes", bytes.len());
        match decode(&bytes, &layout, &perm, &resolve).unwrap() {
            Loaded::Fresh { states: back, unknown, .. } => {
                assert!(unknown.is_empty());
                assert_eq!(back, states);
            }
            Loaded::Stale => panic!("stale"),
        }
    }

    #[test]
    fn file_stores_strings_never_numeric_ids() {
        let origin = [0, 64, 0];
        let p = params(JarAssembly::single(), 3, origin, false);
        let layout = layout_of(&p);
        let perm = canonical_order(&p.offsets, layout.entries);
        let mut states = vec![0u16; layout.entries];
        if let Some(s) = states.get_mut(0) {
            *s = GOLD;
        }
        let bytes = encode(&layout, &perm, &states, None, &name).unwrap();
        let text = String::from_utf8_lossy(&bytes);
        assert!(text.contains("minecraft:test_block_41[facing=east,half=bottom]"));
        assert!(text.contains("minecraft:air"));
        assert!(bytes.starts_with(b"WJO3"));
    }

    #[test]
    fn unknown_strings_decode_as_air_and_are_reported() {
        let origin = [0, 64, 0];
        let p = params(JarAssembly::single(), 3, origin, false);
        let layout = layout_of(&p);
        let perm = canonical_order(&p.offsets, layout.entries);
        let mut states = vec![STONE; layout.entries];
        if let Some(s) = states.get_mut(5) {
            *s = GOLD;
        }
        let bytes = encode(&layout, &perm, &states, None, &name).unwrap();
        let only_stone = |s: &str| (s == "minecraft:stone" || s == "minecraft:air").then_some(if s == "minecraft:air" { 0 } else { 1 });
        match decode(&bytes, &layout, &perm, &only_stone).unwrap() {
            Loaded::Fresh { states: back, unknown, .. } => {
                assert_eq!(unknown, vec!["minecraft:test_block_41[facing=east,half=bottom]".to_owned()]);
                assert_eq!(back.get(5), Some(&0));
                assert_eq!(back.get(6), Some(&STONE));
            }
            Loaded::Stale => panic!("stale"),
        }
    }

    #[test]
    fn a_changed_layout_makes_the_file_stale() {
        let origin = [100, 64, -40];
        let a = params(JarAssembly::single(), 6, origin, false);
        let layout = layout_of(&a);
        let perm = canonical_order(&a.offsets, layout.entries);
        let bytes = encode(&layout, &perm, &vec![STONE; layout.entries], None, &name).unwrap();
        // Moved, other radius, other world, other scale: every one is ignored.
        let moved = Layout { origin: [101, 64, -40], key: Layout::key_for("world", [101, 64, -40], 6, 4, &a.assembly), ..layout.clone() };
        let wider = Layout { radius: 7, key: Layout::key_for("world", origin, 7, 4, &a.assembly), ..layout.clone() };
        let other_world = Layout { world: "nether".into(), ..layout.clone() };
        let other_scale = Layout { scale: 8, ..layout.clone() };
        for other in [moved, wider, other_world, other_scale] {
            assert_eq!(decode(&bytes, &other, &perm, &resolve).unwrap(), Loaded::Stale, "{other:?}");
        }
    }

    #[test]
    fn a_different_assembly_changes_key_and_entries() {
        let origin = [0, 64, 0];
        let single = JarAssembly::single();
        let a = Layout::new("world", origin, 6, 4, &single, outside_offsets(6, 1, 1, 1).len());
        let wide = JarAssembly::rectangle(2, 1).unwrap();
        let b = Layout::new("world", origin, 6, 4, &wide, outside_offsets(6, wide.width(), wide.height(), wide.depth()).len());
        assert_ne!(a.key, b.key);
        assert_ne!(a.entries, b.entries);
        assert_ne!(a.size, b.size);
        // The same inputs always give the same key.
        assert_eq!(a, Layout::new("world", origin, 6, 4, &single, outside_offsets(6, 1, 1, 1).len()));
    }

    #[test]
    fn corrupt_input_is_an_error_and_never_a_panic() {
        let origin = [5, 70, 9];
        let p = params(JarAssembly::single(), 5, origin, false);
        let layout = layout_of(&p);
        let perm = canonical_order(&p.offsets, layout.entries);
        let mut states = vec![0u16; layout.entries];
        for (i, s) in states.iter_mut().enumerate() {
            *s = [0, STONE, GLASS, GOLD][i % 4];
        }
        let good = encode(&layout, &perm, &states, None, &name).unwrap();
        assert!(matches!(decode(&good, &layout, &perm, &resolve), Ok(Loaded::Fresh { .. })));
        // Every truncation is an error.
        for cut in 0..good.len() {
            assert!(decode(good.get(..cut).unwrap(), &layout, &perm, &resolve).is_err(), "cut {cut}");
        }
        // Garbage and bit flips never panic, and a flip in the payload is caught by the checksum.
        let mut seed = 0x9e37_79b9_7f4a_7c15_u64;
        let mut next = || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed
        };
        for _ in 0..2000 {
            let len = (next() % 600) as usize;
            let junk: Vec<u8> = (0..len).map(|_| next().to_le_bytes()[0]).collect();
            let _ = decode(&junk, &layout, &perm, &resolve);
            let mut with_magic = b"WJO1".to_vec();
            with_magic.extend_from_slice(&junk);
            let _ = decode(&with_magic, &layout, &perm, &resolve);
        }
        for _ in 0..500 {
            let mut bad = good.clone();
            let at = (next() as usize) % bad.len();
            if let Some(b) = bad.get_mut(at) {
                *b ^= 1 << (next() % 8);
            }
            if let Ok(Loaded::Fresh { states: back, .. }) = decode(&bad, &layout, &perm, &resolve) {
                // A flip that still decodes can only be one in the header that left the layout
                // intact (impossible: every header byte is compared) or in the hash field.
                assert_eq!(back, states, "a flipped file decoded to other states (byte {at})");
            }
        }
    }

    #[test]
    fn encode_rejects_a_state_list_of_the_wrong_length() {
        let p = params(JarAssembly::single(), 2, [0, 64, 0], false);
        let layout = layout_of(&p);
        let perm = canonical_order(&p.offsets, layout.entries);
        assert!(encode(&layout, &perm, &[0, 1, 2], None, &name).is_err());
        assert!(encode(&layout, &perm[1..], &vec![0; layout.entries], None, &name).is_err());
    }

    #[test]
    fn canonical_order_is_a_permutation_with_floor_cells_last() {
        let p = params(JarAssembly::single(), 4, [0, 64, 0], false);
        let total = p.offsets.len() + 1;
        let perm = canonical_order(&p.offsets, total);
        let mut sorted = perm.clone();
        sorted.sort_unstable();
        assert_eq!(sorted, (0..total as u32).collect::<Vec<_>>());
        assert_eq!(perm.last().copied(), Some(p.offsets.len() as u32));
        // y never decreases along the order.
        let ys: Vec<i32> = perm[..p.offsets.len()].iter().map(|&i| p.offsets[i as usize][1]).collect();
        assert!(ys.windows(2).all(|w| w[0] <= w[1]));
    }

    #[test]
    fn scene_from_cache_equals_scene_sampled_live() {
        for occlusion in [false, true] {
            let origin = [100, 64, -40];
            let p = params(JarAssembly::single(), 12, origin, occlusion);
            let world = terrain(origin);

            // Live: read the world, run the pipeline.
            let mut live = InteriorJob::new(p.clone(), None);
            read_all(&mut live, &world);
            let live_states = live.states().to_vec();
            drive(&mut live);
            let live_out = live.finish();
            assert!(!live_out.blocks.is_empty());

            // Through the file: encode, decode, feed.
            let layout = layout_of(&p);
            let perm = canonical_order(&p.offsets, layout.entries);
            let bytes = encode(&layout, &perm, &live_states, None, &name).unwrap();
            let Loaded::Fresh { states: back, .. } = decode(&bytes, &layout, &perm, &resolve).unwrap() else {
                panic!("stale");
            };
            let mut cold = InteriorJob::new(p.clone(), None);
            assert!(cold.load_states(&back, None));
            assert_eq!(cold.stage(), Stage::Facts);
            drive(&mut cold);
            let cold_out = cold.finish();

            assert_eq!(cold_out.blocks, live_out.blocks, "occlusion {occlusion}");
            assert_eq!(cold_out.floor, live_out.floor);
            assert_eq!(cold_out.truncated, live_out.truncated);
            assert_eq!(cold_out.grid_fingerprint, live_out.grid_fingerprint);
            assert_eq!(*cold_out.states, *live_out.states);
            assert_eq!(cold_out.reads, 0, "a cache load makes no host read");
            assert!(live_out.reads > 1000);
        }
    }

    #[test]
    fn a_cache_equal_to_the_scene_is_unchanged_and_a_different_one_is_not() {
        let origin = [0, 64, 0];
        let p = params(JarAssembly::single(), 6, origin, false);
        let world = terrain(origin);
        let mut live = InteriorJob::new(p.clone(), None);
        read_all(&mut live, &world);
        let states = Arc::new(live.states().to_vec());

        let mut same = InteriorJob::new(p.clone(), Some(Arc::clone(&states)));
        assert!(same.load_states(&states, None));
        assert!(same.is_unchanged());
        assert_eq!(same.stage(), Stage::Done);

        let mut other = (*states).clone();
        if let Some(s) = other.get_mut(10) {
            *s = GOLD;
        }
        let mut diff = InteriorJob::new(p, Some(states));
        assert!(diff.load_states(&other, None));
        assert!(!diff.is_unchanged());
        assert_eq!(diff.stage(), Stage::Facts);
    }

    #[test]
    fn load_states_refuses_a_wrong_length_or_a_started_job() {
        let p = params(JarAssembly::single(), 3, [0, 64, 0], false);
        let n = layout_of(&p).entries;
        let mut job = InteriorJob::new(p.clone(), None);
        assert!(!job.load_states(&vec![0; n - 1], None));
        assert!(!job.load_states(&vec![0; n + 1], None));
        assert_eq!(job.stage(), Stage::Read);
        let mut started = InteriorJob::new(p, None);
        started.read(10, &mut |_| 0);
        assert!(!started.load_states(&vec![0; n], None));
    }

    #[test]
    fn a_capture_job_only_reads_and_stops_at_an_unchanged_world() {
        let origin = [0, 64, 0];
        let p = params(JarAssembly::single(), 6, origin, true);
        let world = terrain(origin);
        let mut a = InteriorJob::capture(p.clone(), None);
        read_all(&mut a, &world);
        assert_eq!(a.stage(), Stage::Done);
        let out = a.finish();
        assert!(!out.unchanged);
        assert!(out.blocks.is_empty(), "a capture draws nothing");
        assert!(out.reads > 0);

        let mut b = InteriorJob::capture(p.clone(), Some(Arc::clone(&out.states)));
        read_all(&mut b, &world);
        assert!(b.finish().unchanged);

        let mut changed = world.clone();
        changed.insert([origin[0] + 1, 64, origin[2]], GOLD);
        let mut c = InteriorJob::capture(p, Some(out.states));
        read_all(&mut c, &changed);
        assert!(!c.finish().unchanged);
    }

    fn jid(n: u128) -> JarId {
        JarId::from_u128(n)
    }

    fn lay(n: usize) -> Layout {
        Layout {
            world: "world".into(),
            origin: [0, 64, 0],
            radius: 12,
            scale: 4,
            size: [1, 1, 1],
            key: 7,
            entries: n,
        }
    }

    #[test]
    fn cache_put_get_stale_and_absent() {
        let mut c = OutsideCache::default();
        let a = jid(1);
        assert!(matches!(c.get(a, &lay(10)), Lookup::Cold));
        c.mark_absent(a);
        assert!(matches!(c.get(a, &lay(10)), Lookup::Absent));
        assert_eq!(c.put(a, lay(10), Arc::new(vec![1; 10]), None, 5), PutOutcome::Stored);
        assert!(c.has_dirty());
        assert!(matches!(c.get(a, &lay(10)), Lookup::Hit(s, _) if s.len() == 10));
        // Same content: unchanged.
        assert_eq!(c.put(a, lay(10), Arc::new(vec![1; 10]), None, 6), PutOutcome::Unchanged);
        // Other content: stored again, dirty since the FIRST change.
        assert_eq!(c.put(a, lay(10), Arc::new(vec![2; 10]), None, 9), PutOutcome::Stored);
        assert_eq!(c.due(24, 20, false, 8).len(), 0, "dirty since 5: due at 25");
        assert_eq!(c.due(25, 20, false, 8).len(), 1);
        // Another layout: the entry goes away and the disk copy is stale too.
        let other = Layout { key: 8, ..lay(10) };
        assert!(matches!(c.get(a, &other), Lookup::Stale));
        assert!(c.is_empty() || matches!(c.get(a, &other), Lookup::Absent));
        assert!(!c.has_dirty());
        assert_eq!(c.memory_bytes(), 0);
    }

    #[test]
    fn saving_clears_dirty_only_for_the_saved_states() {
        let mut c = OutsideCache::default();
        let a = jid(1);
        let first = Arc::new(vec![1u16; 10]);
        c.put(a, lay(10), Arc::clone(&first), None, 0);
        let due = c.due(0, 100, true, 4);
        assert_eq!(due.len(), 1);
        // A newer capture lands while the file of `first` is being written.
        c.put(a, lay(10), Arc::new(vec![3u16; 10]), None, 1);
        c.mark_saved(a, &first, None);
        assert!(c.has_dirty(), "the newer states are still unsaved");
        let due = c.due(1, 100, true, 4);
        let newest = due.first().map(|d| Arc::clone(&d.2)).unwrap();
        c.mark_saved(a, &newest, None);
        assert!(!c.has_dirty());
    }

    #[test]
    fn eviction_drops_clean_least_recently_used_first_and_keeps_dirty() {
        let mut c = OutsideCache::default();
        let per = lay(1000).memory_bytes();
        for n in 1..=5u128 {
            c.insert_loaded(jid(n), lay(1000), Arc::new(vec![0; 1000]), None, None);
        }
        assert_eq!(c.memory_bytes(), per * 5);
        // Touch 1 and 2; 3 is the oldest now.
        for n in [1u128, 2] {
            assert!(matches!(c.get(jid(n), &lay(1000)), Lookup::Hit(..)));
        }
        c.put(jid(4), lay(1000), Arc::new(vec![9; 1000]), None, 0); // dirty: never evicted
        let dropped = c.evict_to(per * 3);
        assert_eq!(dropped, 2);
        assert!(matches!(c.get(jid(3), &lay(1000)), Lookup::Cold), "3 and 5 were the oldest clean ones");
        assert!(matches!(c.get(jid(5), &lay(1000)), Lookup::Cold));
        assert!(matches!(c.get(jid(4), &lay(1000)), Lookup::Hit(..)));
        // Everything left is dirty or recently used; a budget of zero keeps the dirty one.
        c.evict_to(0);
        assert_eq!(c.len(), 1);
        assert!(c.remove(jid(4)));
        assert_eq!(c.memory_bytes(), 0);
    }

    #[test]
    fn sample_box_matches_the_scene_rule() {
        let a = JarAssembly::single();
        let o = [10, 64, 10];
        assert!(sample_box_contains(o, &a, 12, [10, 64, 10]));
        assert!(sample_box_contains(o, &a, 12, [10 - 12, 64, 10]));
        assert!(!sample_box_contains(o, &a, 12, [10 - 13, 64, 10]));
        assert!(sample_box_contains(o, &a, 12, [10 + 12, 64, 10]));
        assert!(!sample_box_contains(o, &a, 12, [10 + 13, 64, 10]));
        assert!(!sample_box_contains(o, &a, 12, [10, 64 + 13, 10]));
    }
}
