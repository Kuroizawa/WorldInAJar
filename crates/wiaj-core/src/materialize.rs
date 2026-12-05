//! Cell materialization: which chunk columns of a jar cell already hold the barrier shell and the
//! snapshot content in the live world, and the pure plan that writes them.
//!
//! # Why this exists
//!
//! The original design assumed that a freshly allocated layout cell has never been generated, so
//! the plugin's `ChunkGenerator` would build the shell (and the composed snapshot content) when the
//! chunks are first generated. That is false: a player inside one jar loads — and therefore
//! *generates*, as void, because no jar is assigned there yet — every chunk within the view
//! distance, which can reach into neighbouring layout cells. A jar assigned to such a cell later
//! never gets its generator run for the already generated chunks: no shell, no content, and the
//! scanner then read those empty chunks back into the snapshot.
//!
//! The fix keeps, per cell, a bitmap of **materialized** chunk columns ([`MaterialMap`]). A chunk is
//! materialized when the generator wrote it while the jar existed, or when the tick loop wrote it
//! afterwards from the shell plan and the snapshot ([`ChunkJob`]). Everything here is pure; the
//! plugin performs the host calls.

use crate::assembly::Cell;
use crate::boundary::InteriorBoundary;
use crate::error::CoreError;
use crate::interior_geo::CellGeo;
use crate::shell::{self, Fill};
use crate::snapshot::{AIR_STATE, SECTION_VOLUME, Snapshot};

/// Magic of a `cells/<cell>.wjm` materialization file.
const MAP_MAGIC: &[u8; 4] = b"WJM1";
/// Upper bound on the chunk columns of one cell map (a 320-block stride is 21 chunks wide).
const MAX_MAP_SIDE: u32 = 256;

/// The smallest cell gap that keeps a player's view (`view_distance` chunks) from reaching a
/// neighbouring cell from the edge of its own: `view_distance * 16 + 16`.
#[must_use]
pub fn safe_gap_for_view_distance(view_distance: i32) -> i32 {
    view_distance.max(0).saturating_mul(16).saturating_add(16)
}

/// Text of the start-up warning when `view_distance` can reach into a neighbouring layout cell,
/// or `None` when the layout keeps cells out of each other's view.
///
/// The unused part of the stride (`stride - scale * max_combined`) counts towards the distance
/// because no jar block lives there.
#[must_use]
pub fn view_reach_warning(
    view_distance: i32,
    stride: i32,
    gap: i32,
    scale: i32,
    max_combined: i32,
) -> Option<String> {
    let reach = safe_gap_for_view_distance(view_distance);
    let largest = i64::from(scale.max(1)).saturating_mul(i64::from(max_combined.max(1)));
    let unused = i64::from(stride).saturating_sub(largest.min(i64::from(stride))).max(0);
    let clear = i64::from(gap).max(0).saturating_add(unused);
    if i64::from(reach) <= clear {
        return None;
    }
    Some(format!(
        "server view distance {view_distance} reaches {reach} blocks, but neighbouring jar cells are only \
         {clear} blocks apart (interior.cell-gap {gap} + unused stride {unused}): a player inside one jar can \
         generate chunks of a cell that is assigned to a jar later (chunk generation even reaches about 9 chunks \
         beyond the view distance). Such chunks are materialized lazily (shell and content are written when \
         they are first seen loaded). New servers get a larger default \
         interior.cell-gap; an existing layout cannot be changed while jars exist."
    ))
}

/// Whether the world block `(x, y, z)` is part of `geo`'s barrier shell (pure, O(1)).
#[must_use]
pub fn is_shell_block(geo: &CellGeo, x: i32, y: i32, z: i32) -> bool {
    if geo.scale <= 0 {
        return false;
    }
    let rel = [
        i64::from(x) - i64::from(geo.min[0]),
        i64::from(y) - i64::from(geo.min[1]),
        i64::from(z) - i64::from(geo.min[2]),
    ];
    if rel.iter().any(|&v| v < 0) {
        return false;
    }
    let s = i64::from(geo.scale);
    let (Ok(cx), Ok(cy), Ok(cz)) = (
        i32::try_from(rel[0] / s),
        i32::try_from(rel[1] / s),
        i32::try_from(rel[2] / s),
    ) else {
        return false;
    };
    if !geo.assembly.contains(cx, cy, cz) {
        return false;
    }
    let (Ok(lx), Ok(ly), Ok(lz)) = (
        i32::try_from(rel[0] % s),
        i32::try_from(rel[1] % s),
        i32::try_from(rel[2] % s),
    ) else {
        return false;
    };
    InteriorBoundary::is_barrier(&geo.assembly, Cell::new(cx, cy, cz), geo.scale, lx, ly, lz)
}

/// Whether any assembly cell of `geo` has blocks in chunk column `(cx, cz)`.
///
/// The bounding chunk range of an L-shaped assembly can contain columns without a single jar
/// block; those never need materializing.
#[must_use]
pub fn chunk_touches(geo: &CellGeo, cx: i32, cz: i32) -> bool {
    if geo.scale <= 0 {
        return false;
    }
    let s = i64::from(geo.scale);
    let x0 = i64::from(cx) << 4;
    let z0 = i64::from(cz) << 4;
    let (x1, z1) = (x0 + 15, z0 + 15);
    geo.assembly.cells().iter().any(|c| {
        let cell_x0 = i64::from(geo.min[0]) + i64::from(c.x) * s;
        let cell_z0 = i64::from(geo.min[2]) + i64::from(c.z) * s;
        cell_x0 <= x1 && cell_x0 + s - 1 >= x0 && cell_z0 <= z1 && cell_z0 + s - 1 >= z0
    })
}

/// Every chunk column `(cx, cz)` that holds blocks of `geo`'s assembly, in `(cz, cx)` order.
#[must_use]
pub fn touching_chunks(geo: &CellGeo) -> Vec<(i32, i32)> {
    let (cx0, cz0, cx1, cz1) = geo.chunk_range();
    let mut out = Vec::new();
    for cz in cz0..=cz1 {
        for cx in cx0..=cx1 {
            if chunk_touches(geo, cx, cz) {
                out.push((cx, cz));
            }
        }
    }
    out
}

/// Which chunk columns of one cell are materialized, as a bitmap over the cell's chunk range.
///
/// A cell file stores the range it was created for; [`MaterialMap::fits`] rejects a file whose
/// range no longer matches the jar (it is then treated as "nothing materialized").
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MaterialMap {
    cx0: i32,
    cz0: i32,
    width: u32,
    height: u32,
    bits: Vec<u8>,
    dirty: bool,
}

impl MaterialMap {
    /// An empty map (nothing materialized) covering `geo`'s bounding chunk range.
    #[must_use]
    pub fn for_geo(geo: &CellGeo) -> Self {
        let (cx0, cz0, cx1, cz1) = geo.chunk_range();
        let width = u32::try_from(i64::from(cx1) - i64::from(cx0) + 1).unwrap_or(0);
        let height = u32::try_from(i64::from(cz1) - i64::from(cz0) + 1).unwrap_or(0);
        let width = width.min(MAX_MAP_SIDE);
        let height = height.min(MAX_MAP_SIDE);
        let bit_count = u64::from(width) * u64::from(height);
        let byte_count = usize::try_from(bit_count.div_ceil(8)).unwrap_or(0);
        Self {
            cx0,
            cz0,
            width,
            height,
            bits: vec![0; byte_count],
            dirty: false,
        }
    }

    /// Whether this map was built for exactly `geo`'s chunk range.
    #[must_use]
    pub fn fits(&self, geo: &CellGeo) -> bool {
        let fresh = Self::for_geo(geo);
        self.cx0 == fresh.cx0
            && self.cz0 == fresh.cz0
            && self.width == fresh.width
            && self.height == fresh.height
            && self.bits.len() == fresh.bits.len()
    }

    fn bit_index(&self, cx: i32, cz: i32) -> Option<usize> {
        let dx = u32::try_from(i64::from(cx) - i64::from(self.cx0)).ok()?;
        let dz = u32::try_from(i64::from(cz) - i64::from(self.cz0)).ok()?;
        if dx >= self.width || dz >= self.height {
            return None;
        }
        let idx = u64::from(dz) * u64::from(self.width) + u64::from(dx);
        usize::try_from(idx).ok()
    }

    /// Whether `(cx, cz)` lies inside the range of this map.
    #[must_use]
    pub fn in_range(&self, cx: i32, cz: i32) -> bool {
        self.bit_index(cx, cz).is_some()
    }

    /// Whether chunk `(cx, cz)` is materialized (`false` outside the range).
    #[must_use]
    pub fn is_done(&self, cx: i32, cz: i32) -> bool {
        let Some(idx) = self.bit_index(cx, cz) else {
            return false;
        };
        self.bits
            .get(idx / 8)
            .is_some_and(|byte| byte & (1 << (idx % 8)) != 0)
    }

    /// Marks chunk `(cx, cz)` materialized. Returns `true` when the map changed.
    pub fn mark(&mut self, cx: i32, cz: i32) -> bool {
        let Some(idx) = self.bit_index(cx, cz) else {
            return false;
        };
        let Some(byte) = self.bits.get_mut(idx / 8) else {
            return false;
        };
        let mask = 1u8 << (idx % 8);
        if *byte & mask != 0 {
            return false;
        }
        *byte |= mask;
        self.dirty = true;
        true
    }

    /// Number of materialized chunk columns.
    #[must_use]
    pub fn done_count(&self) -> u32 {
        self.bits.iter().map(|b| b.count_ones()).sum()
    }

    /// Whether every chunk of `chunks` is materialized.
    #[must_use]
    pub fn all_done(&self, chunks: &[(i32, i32)]) -> bool {
        chunks.iter().all(|&(cx, cz)| self.is_done(cx, cz))
    }

    /// Whether the map changed since the last [`Self::clear_dirty`].
    #[must_use]
    pub const fn is_dirty(&self) -> bool {
        self.dirty
    }

    /// Marks the map as saved.
    pub fn clear_dirty(&mut self) {
        self.dirty = false;
    }

    /// Serializes the map: `WJM1`, `cx0`, `cz0` (`i32` LE), `width`, `height` (`u16` LE), bitmap.
    #[must_use]
    pub fn encode(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(16usize.saturating_add(self.bits.len()));
        out.extend_from_slice(MAP_MAGIC);
        out.extend_from_slice(&self.cx0.to_le_bytes());
        out.extend_from_slice(&self.cz0.to_le_bytes());
        out.extend_from_slice(&u16::try_from(self.width).unwrap_or(u16::MAX).to_le_bytes());
        out.extend_from_slice(&u16::try_from(self.height).unwrap_or(u16::MAX).to_le_bytes());
        out.extend_from_slice(&self.bits);
        out
    }

    /// Parses [`Self::encode`] output. Truncated or inconsistent input is an error, never a panic.
    pub fn decode(bytes: &[u8]) -> Result<Self, CoreError> {
        let bad = |why: &str| CoreError::Parse(format!("materialization map: {why}"));
        let header = bytes.get(..16).ok_or_else(|| bad("truncated header"))?;
        if header.get(..4) != Some(MAP_MAGIC.as_slice()) {
            return Err(bad("bad magic"));
        }
        let word = |at: usize| -> Option<[u8; 4]> {
            let s = header.get(at..at.checked_add(4)?)?;
            <[u8; 4]>::try_from(s).ok()
        };
        let half = |at: usize| -> Option<[u8; 2]> {
            let s = header.get(at..at.checked_add(2)?)?;
            <[u8; 2]>::try_from(s).ok()
        };
        let cx0 = i32::from_le_bytes(word(4).ok_or_else(|| bad("cx0"))?);
        let cz0 = i32::from_le_bytes(word(8).ok_or_else(|| bad("cz0"))?);
        let width = u32::from(u16::from_le_bytes(half(12).ok_or_else(|| bad("width"))?));
        let height = u32::from(u16::from_le_bytes(half(14).ok_or_else(|| bad("height"))?));
        if width > MAX_MAP_SIDE || height > MAX_MAP_SIDE {
            return Err(bad("range too large"));
        }
        let expected = usize::try_from((u64::from(width) * u64::from(height)).div_ceil(8))
            .map_err(|_| bad("size"))?;
        let body = bytes.get(16..).ok_or_else(|| bad("truncated body"))?;
        if body.len() != expected {
            return Err(bad("bitmap length does not match the range"));
        }
        Ok(Self {
            cx0,
            cz0,
            width,
            height,
            bits: body.to_vec(),
            dirty: false,
        })
    }
}

/// Up to `max` world positions spread over the shell fills of chunk `(cx, cz)`.
///
/// If every returned position already holds a barrier, the chunk was generated by our generator
/// with the jar present ("fully shelled"); a void chunk generated earlier holds none of them. The
/// plan is deterministic: fills are visited in order, each gets a share proportional to its
/// volume (at least one position while the budget lasts), and the positions of a fill are evenly
/// spread over its linear index.
#[must_use]
pub fn shell_sample(
    geo: &CellGeo,
    cx: i32,
    cz: i32,
    min_y: i32,
    max_y: i32,
    max: usize,
) -> Vec<[i32; 3]> {
    if max == 0 {
        return Vec::new();
    }
    let fills = shell::shell_fills(geo, cx, cz, min_y, max_y);
    if fills.is_empty() {
        return Vec::new();
    }
    let total: u64 = fills.iter().map(fill_volume).sum();
    let mut out = Vec::new();
    let mut quota_left = max;
    for fill in &fills {
        if quota_left == 0 {
            break;
        }
        let vol = fill_volume(fill);
        let proportional = usize::try_from(
            (u128::from(vol) * u128::try_from(max).unwrap_or(0))
                .checked_div(u128::from(total.max(1)))
                .unwrap_or(0),
        )
        .unwrap_or(0);
        // At least one per fill while there is budget for every remaining fill.
        let share = proportional
            .max(1)
            .min(quota_left)
            .min(usize::try_from(vol).unwrap_or(usize::MAX));
        for k in 0..share {
            let k = u64::try_from(k).unwrap_or(0);
            let n = u64::try_from(share).unwrap_or(1).max(1);
            let offset = (k * 2 + 1).saturating_mul(vol) / (2 * n);
            if let Some(pos) = fill_pos(fill, offset.min(vol.saturating_sub(1))) {
                out.push(pos);
            }
        }
        quota_left = quota_left.saturating_sub(share);
    }
    out
}

/// Number of blocks in `fill`.
#[must_use]
pub fn fill_volume(fill: &Fill) -> u64 {
    let d = |a: i32, b: i32| u64::try_from(i64::from(b) - i64::from(a) + 1).unwrap_or(0);
    d(fill.min[0], fill.max[0])
        .saturating_mul(d(fill.min[1], fill.max[1]))
        .saturating_mul(d(fill.min[2], fill.max[2]))
}

/// The `offset`-th block of `fill` (x fastest, then z, then y).
fn fill_pos(fill: &Fill, offset: u64) -> Option<[i32; 3]> {
    let d = |a: i32, b: i32| u64::try_from(i64::from(b) - i64::from(a) + 1).ok().filter(|&v| v > 0);
    let dx = d(fill.min[0], fill.max[0])?;
    let dy = d(fill.min[1], fill.max[1])?;
    let dz = d(fill.min[2], fill.max[2])?;
    if offset >= dx.checked_mul(dy)?.checked_mul(dz)? {
        return None;
    }
    let x = offset % dx;
    let z = (offset / dx) % dz;
    let y = offset / dx / dz;
    Some([
        i32::try_from(i64::from(fill.min[0]) + i64::try_from(x).ok()?).ok()?,
        i32::try_from(i64::from(fill.min[1]) + i64::try_from(y).ok()?).ok()?,
        i32::try_from(i64::from(fill.min[2]) + i64::try_from(z).ok()?).ok()?,
    ])
}

/// One block write of a [`ChunkJob`].
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum Write {
    /// Place the barrier at this position (always, whatever is there now).
    Shell([i32; 3]),
    /// Place `state` here, but only if the live block is air.
    Content([i32; 3], u16),
}

/// The writes that materialize one chunk column of one cell: the shell first, then the snapshot
/// content (never on a shell position), iterated lazily so the plugin can spread them over ticks.
#[derive(Clone, Debug)]
pub struct ChunkJob {
    fills: Vec<Fill>,
    fill_idx: usize,
    fill_off: u64,
    content: Vec<([i32; 3], u16)>,
    content_idx: usize,
    shell_total: u64,
}

impl ChunkJob {
    /// Plans chunk `(cx, cz)` of `geo` within `[min_y, max_y]`; `snapshot` is the cell's snapshot
    /// (`None` = empty, shell only).
    #[must_use]
    pub fn new(
        geo: &CellGeo,
        snapshot: Option<&Snapshot>,
        cx: i32,
        cz: i32,
        min_y: i32,
        max_y: i32,
    ) -> Self {
        let fills = shell::shell_fills(geo, cx, cz, min_y, max_y);
        let shell_total = fills.iter().map(fill_volume).sum();
        let content = snapshot
            .map(|snap| content_blocks(geo, snap, cx, cz, min_y, max_y))
            .unwrap_or_default();
        Self {
            fills,
            fill_idx: 0,
            fill_off: 0,
            content,
            content_idx: 0,
            shell_total,
        }
    }

    /// Shell blocks of this chunk.
    #[must_use]
    pub const fn shell_total(&self) -> u64 {
        self.shell_total
    }

    /// Non-air snapshot blocks of this chunk (outside the shell).
    #[must_use]
    pub fn content_total(&self) -> usize {
        self.content.len()
    }

    /// Writes still to do.
    #[must_use]
    pub fn remaining(&self) -> u64 {
        let mut left = 0u64;
        for (i, fill) in self.fills.iter().enumerate() {
            if i > self.fill_idx {
                left = left.saturating_add(fill_volume(fill));
            } else if i == self.fill_idx {
                left = left.saturating_add(fill_volume(fill).saturating_sub(self.fill_off));
            }
        }
        left.saturating_add(u64::try_from(self.content.len().saturating_sub(self.content_idx)).unwrap_or(0))
    }

    /// Whether every write was handed out.
    #[must_use]
    pub fn is_finished(&self) -> bool {
        self.fill_idx >= self.fills.len() && self.content_idx >= self.content.len()
    }

    /// The next write, or `None` when the job is finished.
    pub fn next_write(&mut self) -> Option<Write> {
        while let Some(fill) = self.fills.get(self.fill_idx) {
            match fill_pos(fill, self.fill_off) {
                Some(pos) => {
                    self.fill_off = self.fill_off.saturating_add(1);
                    return Some(Write::Shell(pos));
                }
                None => {
                    self.fill_idx = self.fill_idx.saturating_add(1);
                    self.fill_off = 0;
                }
            }
        }
        let (pos, state) = *self.content.get(self.content_idx)?;
        self.content_idx = self.content_idx.saturating_add(1);
        Some(Write::Content(pos, state))
    }
}

/// Every non-air snapshot block of chunk column `(cx, cz)` inside the assembly and off the shell
/// (the blocks [`ChunkJob`] writes after the shell), sorted bottom-up by section.
#[must_use]
pub fn content_blocks(
    geo: &CellGeo,
    snap: &Snapshot,
    cx: i32,
    cz: i32,
    min_y: i32,
    max_y: i32,
) -> Vec<([i32; 3], u16)> {
    if geo.scale <= 0 {
        return Vec::new();
    }
    let chunk_x0 = i64::from(cx) << 4;
    let chunk_z0 = i64::from(cz) << 4;
    let mut keys: Vec<[i16; 3]> = snap.sections().keys().copied().collect();
    keys.sort_unstable_by_key(|k| (k[1], k[2], k[0]));
    let mut out = Vec::new();
    let mut states = [AIR_STATE; SECTION_VOLUME];
    for key in keys {
        let base = [
            i64::from(geo.min[0]) + (i64::from(key[0]) << 4),
            i64::from(geo.min[1]) + (i64::from(key[1]) << 4),
            i64::from(geo.min[2]) + (i64::from(key[2]) << 4),
        ];
        // The section must overlap the chunk column and the vertical range.
        if base[0] + 15 < chunk_x0
            || base[0] > chunk_x0 + 15
            || base[2] + 15 < chunk_z0
            || base[2] > chunk_z0 + 15
            || base[1] + 15 < i64::from(min_y)
            || base[1] > i64::from(max_y)
        {
            continue;
        }
        let Some(section) = snap.section(key) else {
            continue;
        };
        if section.is_all_air() {
            continue;
        }
        section.unpack_into(&mut states);
        for (i, &state) in states.iter().enumerate() {
            if state == AIR_STATE {
                continue;
            }
            let (x, y, z) = (
                base[0] + i64::try_from(i & 15).unwrap_or(0),
                base[1] + i64::try_from(i >> 8).unwrap_or(0),
                base[2] + i64::try_from((i >> 4) & 15).unwrap_or(0),
            );
            if x < chunk_x0 || x > chunk_x0 + 15 || z < chunk_z0 || z > chunk_z0 + 15 {
                continue;
            }
            if y < i64::from(min_y) || y > i64::from(max_y) {
                continue;
            }
            let (Ok(wx), Ok(wy), Ok(wz)) = (i32::try_from(x), i32::try_from(y), i32::try_from(z))
            else {
                continue;
            };
            if !geo.contains_block(wx, wy, wz) || is_shell_block(geo, wx, wy, wz) {
                continue;
            }
            out.push(([wx, wy, wz], state));
        }
    }
    out
}

/// Block entities of `snap` whose block lies in chunk column `(cx, cz)`, as **world** positions.
#[must_use]
pub fn block_entities_in_chunk(
    geo: &CellGeo,
    snap: &Snapshot,
    cx: i32,
    cz: i32,
) -> Vec<([i32; 3], Vec<u8>)> {
    let mut out = Vec::new();
    for (local, nbt) in &snap.block_entities {
        let (Some(x), Some(y), Some(z)) = (
            geo.min[0].checked_add(local[0]),
            geo.min[1].checked_add(local[1]),
            geo.min[2].checked_add(local[2]),
        ) else {
            continue;
        };
        if (x >> 4) == cx && (z >> 4) == cz {
            out.push(([x, y, z], nbt.clone()));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::assembly::{JarAssembly, JarPart};
    use std::collections::{HashMap, HashSet};

    const BARRIER: u16 = 9_999;

    fn xorshift(seed: &mut u64) -> u64 {
        *seed ^= *seed << 13;
        *seed ^= *seed >> 7;
        *seed ^= *seed << 17;
        *seed
    }

    fn random_assembly(seed: &mut u64) -> JarAssembly {
        let target_parts = 1 + (xorshift(seed) % 6) as usize;
        let mut occupied = HashSet::new();
        let mut parts = Vec::new();
        let mut attempts = 0;
        while parts.len() < target_parts && attempts < 40 {
            attempts += 1;
            let x = (xorshift(seed) % 3) as i32;
            let y = (xorshift(seed) % 3) as i32;
            let z = (xorshift(seed) % 3) as i32;
            let w = 1 + (xorshift(seed) % (3 - x as u64)) as i32;
            let h = 1 + (xorshift(seed) % (3 - y as u64)) as i32;
            let d = 1 + (xorshift(seed) % (3 - z as u64)) as i32;
            let mut free = true;
            for cx in x..x + w {
                for cy in y..y + h {
                    for cz in z..z + d {
                        if occupied.contains(&(cx, cy, cz)) {
                            free = false;
                        }
                    }
                }
            }
            if !free {
                continue;
            }
            for cx in x..x + w {
                for cy in y..y + h {
                    for cz in z..z + d {
                        occupied.insert((cx, cy, cz));
                    }
                }
            }
            parts.push(JarPart::new(x, y, z, w, h, d).unwrap());
        }
        if parts.is_empty() {
            parts.push(JarPart::new(0, 0, 0, 1, 1, 1).unwrap());
        }
        JarAssembly::new(parts).unwrap()
    }

    fn geo_of(assembly: JarAssembly, scale: i32, min: [i32; 3]) -> CellGeo {
        CellGeo { min, scale, assembly }
    }

    /// Runs the whole job against a map-backed fake world, the way the plugin applies it.
    fn apply_job(world: &mut HashMap<[i32; 3], u16>, mut job: ChunkJob) {
        while let Some(write) = job.next_write() {
            match write {
                Write::Shell(pos) => {
                    world.insert(pos, BARRIER);
                }
                Write::Content(pos, state) => {
                    let live = world.get(&pos).copied().unwrap_or(AIR_STATE);
                    if live == AIR_STATE {
                        world.insert(pos, state);
                    }
                }
            }
        }
    }

    #[test]
    fn safe_gap_and_default_gap_cover_view_distance_32() {
        assert_eq!(safe_gap_for_view_distance(32), 528);
        assert_eq!(safe_gap_for_view_distance(10), 176);
        assert_eq!(safe_gap_for_view_distance(-3), 16);
        // 528 is the shipped default gap: cells never see each other even at view distance 32.
        assert!(view_reach_warning(32, 320, 528, 32, 9).is_none());
    }

    #[test]
    fn view_reach_warning_names_the_distances() {
        // Old default layout: gap 24, 9 cells of scale 32 fill 288 of the 320 stride.
        let msg = view_reach_warning(16, 320, 24, 32, 9).expect("view 16 reaches the next cell");
        assert!(msg.contains("view distance 16"), "{msg}");
        assert!(msg.contains("272 blocks"), "{msg}");
        assert!(msg.contains("56 blocks apart"), "{msg}");
        // A small view distance on the old layout is fine.
        assert!(view_reach_warning(2, 320, 24, 32, 9).is_none());
        // The unused stride counts: scale 16 * 4 cells leaves 256 free blocks.
        assert!(view_reach_warning(16, 320, 24, 16, 4).is_none());
    }

    #[test]
    fn map_marks_and_reports_chunks() {
        let geo = geo_of(JarAssembly::single(), 32, [848, 64, 0]);
        let mut map = MaterialMap::for_geo(&geo);
        let (cx0, cz0, cx1, cz1) = geo.chunk_range();
        assert!(!map.is_dirty());
        assert!(!map.is_done(cx0, cz0));
        assert!(map.mark(cx0, cz0));
        assert!(!map.mark(cx0, cz0), "second mark changes nothing");
        assert!(map.is_done(cx0, cz0));
        assert!(map.is_dirty());
        assert!(!map.is_done(cx1, cz1));
        assert!(!map.mark(cx1 + 5, cz1), "outside the range");
        assert!(!map.is_done(cx1 + 5, cz1));
        assert_eq!(map.done_count(), 1);
        for (cx, cz) in touching_chunks(&geo) {
            map.mark(cx, cz);
        }
        assert!(map.all_done(&touching_chunks(&geo)));
    }

    #[test]
    fn map_codec_round_trips_and_rejects_garbage() {
        let geo = geo_of(
            JarAssembly::new(vec![JarPart::new(0, 0, 0, 3, 1, 2).unwrap()]).unwrap(),
            20,
            [17, 64, 5],
        );
        let mut map = MaterialMap::for_geo(&geo);
        let chunks = touching_chunks(&geo);
        for (i, &(cx, cz)) in chunks.iter().enumerate() {
            if i % 3 != 0 {
                map.mark(cx, cz);
            }
        }
        let bytes = map.encode();
        let mut back = MaterialMap::decode(&bytes).unwrap();
        assert!(!back.is_dirty());
        back.dirty = map.dirty;
        assert_eq!(back, map);
        assert!(back.fits(&geo));
        let other = geo_of(JarAssembly::single(), 20, [17, 64, 5]);
        assert!(!back.fits(&other));

        assert!(MaterialMap::decode(&[]).is_err());
        assert!(MaterialMap::decode(b"WJM1").is_err());
        assert!(MaterialMap::decode(&bytes[..bytes.len() - 1]).is_err());
        let mut wrong_magic = bytes.clone();
        wrong_magic[0] = b'X';
        assert!(MaterialMap::decode(&wrong_magic).is_err());
        let mut extra = bytes.clone();
        extra.push(0);
        assert!(MaterialMap::decode(&extra).is_err());
        // A header claiming an absurd range must not allocate.
        let mut huge = bytes;
        huge[12] = 0xFF;
        huge[13] = 0xFF;
        assert!(MaterialMap::decode(&huge).is_err());
        // Fuzz: random bytes never panic.
        let mut seed = 0x1234_5678_9ABC_DEF1_u64;
        for _ in 0..2000 {
            let len = (xorshift(&mut seed) % 40) as usize;
            let junk: Vec<u8> = (0..len).map(|_| xorshift(&mut seed) as u8).collect();
            let _ = MaterialMap::decode(&junk);
        }
    }

    #[test]
    fn touching_chunks_skip_holes_of_an_l_shape() {
        // An L: cells (0,0,0) and (1,0,0) and (0,0,1) at scale 32: the chunk columns of cell
        // (1,0,1) (x 32..63, z 32..63) hold no jar block.
        let assembly = JarAssembly::new(vec![
            JarPart::new(0, 0, 0, 2, 1, 1).unwrap(),
            JarPart::new(0, 0, 1, 1, 1, 1).unwrap(),
        ])
        .unwrap();
        let geo = geo_of(assembly, 32, [0, 64, 0]);
        let touching = touching_chunks(&geo);
        let (cx0, cz0, cx1, cz1) = geo.chunk_range();
        let bbox = usize::try_from((cx1 - cx0 + 1) * (cz1 - cz0 + 1)).unwrap();
        assert_eq!(bbox, 16);
        assert_eq!(touching.len(), 12);
        assert!(!touching.contains(&(2, 2)));
        assert!(touching.contains(&(0, 0)));
        assert!(!chunk_touches(&geo, 2, 2));
        assert!(!chunk_touches(&geo, -1, 0));
    }

    #[test]
    fn is_shell_block_agrees_with_the_boundary() {
        let mut seed = 0xBEEF_0000_0000_0042_u64;
        for _ in 0..40 {
            let assembly = random_assembly(&mut seed);
            let geo = geo_of(assembly, 5, [100, 64, 200]);
            let (min_b, max_b) = geo.block_bounds();
            for x in min_b[0] - 1..=max_b[0] + 1 {
                for y in min_b[1] - 1..=max_b[1] + 1 {
                    for z in min_b[2] - 1..=max_b[2] + 1 {
                        let expected = geo.contains_block(x, y, z) && geo.is_boundary_block(x, y, z);
                        assert_eq!(is_shell_block(&geo, x, y, z), expected, "({x},{y},{z})");
                    }
                }
            }
        }
    }

    #[test]
    fn shell_sample_is_bounded_deterministic_and_on_the_shell() {
        let geo = geo_of(JarAssembly::single(), 32, [0, 64, 0]);
        for cx in 0..=1 {
            for cz in 0..=1 {
                let a = shell_sample(&geo, cx, cz, -64, 319, 64);
                let b = shell_sample(&geo, cx, cz, -64, 319, 64);
                assert_eq!(a, b);
                assert!(!a.is_empty() && a.len() <= 64, "len {}", a.len());
                for p in &a {
                    assert!(is_shell_block(&geo, p[0], p[1], p[2]), "{p:?}");
                    assert_eq!(p[0] >> 4, cx);
                    assert_eq!(p[2] >> 4, cz);
                }
                // The sample is spread: more than one y-level and more than one x column.
                let ys: HashSet<i32> = a.iter().map(|p| p[1]).collect();
                assert!(ys.len() > 1);
            }
        }
        assert!(shell_sample(&geo, 5, 5, -64, 319, 64).is_empty(), "chunk without shell");
        assert!(shell_sample(&geo, 0, 0, -64, 319, 0).is_empty());
        // A tiny budget still returns something from the first fills.
        assert_eq!(shell_sample(&geo, 0, 0, -64, 319, 1).len(), 1);
    }

    #[test]
    fn a_void_chunk_has_no_barrier_at_any_sample_and_a_shelled_one_has_all() {
        let geo = geo_of(JarAssembly::single(), 32, [0, 64, 0]);
        let sample = shell_sample(&geo, 0, 0, -64, 319, 64);
        let mut world: HashMap<[i32; 3], u16> = HashMap::new();
        let fully = |w: &HashMap<[i32; 3], u16>| sample.iter().all(|p| w.get(p) == Some(&BARRIER));
        assert!(!fully(&world));
        apply_job(&mut world, ChunkJob::new(&geo, None, 0, 0, -64, 319));
        assert!(fully(&world));
    }

    #[test]
    fn job_counts_and_progress() {
        let geo = geo_of(JarAssembly::single(), 32, [0, 64, 0]);
        let mut snap = Snapshot::new(32);
        snap.set([3, 5, 3], 7);
        snap.set([20, 5, 3], 8); // other chunk
        snap.set([0, 5, 3], 9); // shell (west wall)
        let mut job = ChunkJob::new(&geo, Some(&snap), 0, 0, -64, 319);
        assert_eq!(job.content_total(), 1, "only the block of this chunk and off the shell");
        let total = job.remaining();
        assert_eq!(total, job.shell_total() + 1);
        let mut seen = 0u64;
        let mut last_shell = true;
        while let Some(w) = job.next_write() {
            seen += 1;
            match w {
                Write::Shell(_) => assert!(last_shell, "shell before content"),
                Write::Content(pos, state) => {
                    last_shell = false;
                    assert_eq!((pos, state), ([3, 69, 3], 7));
                }
            }
        }
        assert_eq!(seen, total);
        assert!(job.is_finished());
        assert_eq!(job.remaining(), 0);
        assert!(job.next_write().is_none());
    }

    #[test]
    fn content_never_overwrites_a_player_block_and_shell_always_wins() {
        let geo = geo_of(JarAssembly::single(), 16, [0, 64, 0]);
        let mut snap = Snapshot::new(16);
        snap.set([5, 5, 5], 7);
        let mut world: HashMap<[i32; 3], u16> = HashMap::new();
        world.insert([5, 69, 5], 42); // something is already there
        world.insert([0, 64, 0], 42); // a shell position holding a foreign block
        apply_job(&mut world, ChunkJob::new(&geo, Some(&snap), 0, 0, -64, 319));
        assert_eq!(world.get(&[5, 69, 5]), Some(&42), "content is skipped where the live block is not air");
        assert_eq!(world.get(&[0, 64, 0]), Some(&BARRIER), "the shell overwrites");
    }

    #[test]
    fn property_materializing_every_chunk_reproduces_the_shell_and_the_content() {
        let mut seed = 0xC0FF_EE00_5EED_0001_u64;
        for case in 0..120 {
            let assembly = random_assembly(&mut seed);
            let scale = if case % 2 == 0 { 5 } else { 16 };
            let min = [
                ((xorshift(&mut seed) % 61) as i32) * 3,
                64,
                ((xorshift(&mut seed) % 61) as i32) * 3,
            ];
            let geo = geo_of(assembly, scale, min);
            let (bmin, bmax) = geo.block_bounds();

            // Random snapshot content, including positions on the shell and outside the assembly.
            let mut snap = Snapshot::new(scale);
            let mut want: HashMap<[i32; 3], u16> = HashMap::new();
            for _ in 0..200 {
                let l = [
                    (xorshift(&mut seed) % u64::try_from(bmax[0] - min[0] + 3).unwrap()) as i32 - 1,
                    (xorshift(&mut seed) % u64::try_from(bmax[1] - min[1] + 3).unwrap()) as i32 - 1,
                    (xorshift(&mut seed) % u64::try_from(bmax[2] - min[2] + 3).unwrap()) as i32 - 1,
                ];
                let state = 1 + (xorshift(&mut seed) % 50) as u16;
                if l.iter().any(|&v| v < 0) {
                    continue;
                }
                snap.set(l, state);
                let w = [min[0] + l[0], min[1] + l[1], min[2] + l[2]];
                if geo.contains_block(w[0], w[1], w[2]) && !is_shell_block(&geo, w[0], w[1], w[2]) {
                    want.insert(w, state);
                }
            }

            // From an empty world, in a scrambled chunk order, one job per touching chunk.
            let mut chunks = touching_chunks(&geo);
            chunks.sort_by_key(|&(cx, cz)| (cx.wrapping_mul(7919) ^ cz.wrapping_mul(104_729), cx, cz));
            let mut world: HashMap<[i32; 3], u16> = HashMap::new();
            let (min_y, max_y) = (-64, 319);
            for &(cx, cz) in &chunks {
                let job = ChunkJob::new(&geo, Some(&snap), cx, cz, min_y, max_y);
                apply_job(&mut world, job);
            }

            // Shell: exactly InteriorBoundary::is_barrier over the bounding box.
            let mut brute: HashSet<[i32; 3]> = HashSet::new();
            for x in bmin[0]..=bmax[0] {
                for y in bmin[1]..=bmax[1] {
                    for z in bmin[2]..=bmax[2] {
                        if !geo.contains_block(x, y, z) {
                            continue;
                        }
                        let rel = [x - min[0], y - min[1], z - min[2]];
                        let cell = Cell::new(rel[0] / scale, rel[1] / scale, rel[2] / scale);
                        if InteriorBoundary::is_barrier(
                            &geo.assembly,
                            cell,
                            scale,
                            rel[0] % scale,
                            rel[1] % scale,
                            rel[2] % scale,
                        ) {
                            brute.insert([x, y, z]);
                        }
                    }
                }
            }
            let barriers: HashSet<[i32; 3]> = world
                .iter()
                .filter(|&(_, &s)| s == BARRIER)
                .map(|(p, _)| *p)
                .collect();
            assert_eq!(barriers, brute, "case {case} (scale {scale}): shell differs from is_barrier");

            // Content: exactly the snapshot's non-shell, in-assembly blocks.
            let content: HashMap<[i32; 3], u16> = world
                .iter()
                .filter(|&(_, &s)| s != BARRIER)
                .map(|(p, &s)| (*p, s))
                .collect();
            assert_eq!(content, want, "case {case} (scale {scale}): content differs");

            // Every touching chunk had work or is empty-but-touching; chunks that do not touch got none.
            assert!(
                world.keys().all(|p| chunks.contains(&(p[0] >> 4, p[2] >> 4))),
                "case {case}: a write landed in a chunk that does not touch the jar"
            );
        }
    }

    #[test]
    fn block_entities_are_reported_per_chunk_in_world_coordinates() {
        let geo = geo_of(JarAssembly::single(), 32, [344, 64, 0]);
        let mut snap = Snapshot::new(32);
        snap.set_block_entity([5, 6, 7], vec![1, 2, 3]);
        snap.set_block_entity([20, 6, 7], vec![4]);
        let first = block_entities_in_chunk(&geo, &snap, 344 >> 4, 0);
        assert_eq!(first, vec![([349, 70, 7], vec![1, 2, 3])]);
        let second = block_entities_in_chunk(&geo, &snap, (344 + 20) >> 4, 0);
        assert_eq!(second, vec![([364, 70, 7], vec![4])]);
        assert!(block_entities_in_chunk(&geo, &snap, 0, 0).is_empty());
    }

    #[test]
    fn scale_32_chunk_job_is_cheap_to_plan() {
        let geo = geo_of(JarAssembly::single(), 32, [0, 64, 0]);
        let job = ChunkJob::new(&geo, None, 0, 0, -64, 319);
        // floor + ceiling (2 * 256) + west wall (16 * 30) + north wall (15 * 30, the shared edge
        // column belongs to the west wall): nothing is written twice.
        assert_eq!(job.shell_total(), 512 + 16 * 30 + 15 * 30);
        assert_eq!(job.remaining(), job.shell_total());
    }
}
