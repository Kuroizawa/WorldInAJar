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

use crate::boundary::{is_cap_shell, is_margin_shell, is_margin_shell_in_world};
use crate::error::CoreError;
use crate::interior_geo::CellGeo;
use crate::legacy_shell;
use crate::shell::{self, Fill};
use crate::snapshot::{AIR_STATE, SECTION_VOLUME, Snapshot};

/// Magic of a legacy `cells/<cell>.wjm` materialization file (padding-shell era).
const MAP_MAGIC_V1: &[u8; 4] = b"WJM1";
/// Magic of a `cells/<cell>.wjm2` materialization file (margin-shell era).
const MAP_MAGIC_V2: &[u8; 4] = b"WJM2";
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

/// Whether the world block `(x, y, z)` is part of `geo`'s margin barrier shell (pure, O(1)).
#[must_use]
pub fn is_shell_block(geo: &CellGeo, x: i32, y: i32, z: i32) -> bool {
    is_margin_shell(geo, x, y, z)
}

/// Whether the world block `(x, y, z)` is part of `geo`'s barrier shell within inclusive world
/// vertical bounds `[min_y, max_y]`, including Z7 top-cap / floor-cap layers.
#[must_use]
pub fn is_shell_block_in_world(
    geo: &CellGeo,
    x: i32,
    y: i32,
    z: i32,
    min_y: i32,
    max_y: i32,
) -> bool {
    is_margin_shell_in_world(geo, x, y, z, min_y, max_y)
}

/// Whether any assembly cell box (room/content) of `geo` overlaps chunk column `(cx, cz)`.
///
/// Excludes pure-shell margin columns (those that hold only a side barrier slab at `-1` / `S`
/// and no room block).
#[must_use]
pub fn chunk_touches_content(geo: &CellGeo, cx: i32, cz: i32) -> bool {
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
        cell_x0 <= x1 && cell_x0 + s > x0 && cell_z0 <= z1 && cell_z0 + s > z0
    })
}

/// Every chunk column `(cx, cz)` that holds room/content blocks of `geo`'s assembly, in
/// `(cz, cx)` order.
#[must_use]
pub fn content_chunks(geo: &CellGeo) -> Vec<(i32, i32)> {
    let (cx0, cz0, cx1, cz1) = geo.chunk_range();
    let mut out = Vec::new();
    for cz in cz0..=cz1 {
        for cx in cx0..=cx1 {
            if chunk_touches_content(geo, cx, cz) {
                out.push((cx, cz));
            }
        }
    }
    out
}

/// Whether chunk column `(cx, cz)` holds any room block or margin shell slab of `geo`.
///
/// Corner chunks outside in both X and Z (and empty holes of concave assemblies) hold neither room
/// nor face-adjacent shell slabs and return `false`.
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
        let cx0 = i64::from(geo.min[0]) + i64::from(c.x) * s;
        let cx1 = cx0 + s - 1;
        let cz0 = i64::from(geo.min[2]) + i64::from(c.z) * s;
        let cz1 = cz0 + s - 1;
        let in_x = cx0 <= x1 && cx1 >= x0;
        let in_z = cz0 <= z1 && cz1 >= z0;
        if in_x && in_z {
            return true;
        }
        // West (-X) or East (+X) margin wall slab spans [cz0..=cz1].
        if in_z {
            let neg_x = (x0..=x1).contains(&(cx0 - 1))
                && !geo.assembly.contains(c.x.wrapping_sub(1), c.y, c.z);
            let pos_x = (x0..=x1).contains(&(cx1 + 1))
                && !geo.assembly.contains(c.x.wrapping_add(1), c.y, c.z);
            if neg_x || pos_x {
                return true;
            }
        }
        // North (-Z) or South (+Z) margin wall slab spans [cx0..=cx1].
        if in_x {
            let neg_z = (z0..=z1).contains(&(cz0 - 1))
                && !geo.assembly.contains(c.x, c.y, c.z.wrapping_sub(1));
            let pos_z = (z0..=z1).contains(&(cz1 + 1))
                && !geo.assembly.contains(c.x, c.y, c.z.wrapping_add(1));
            if neg_z || pos_z {
                return true;
            }
        }
        false
    })
}

/// Every chunk column `(cx, cz)` that holds any room or margin-shell block of `geo`'s assembly,
/// in `(cz, cx)` order.
#[must_use]
pub fn touching_chunks(geo: &CellGeo) -> Vec<(i32, i32)> {
    let (cx0, cz0, cx1, cz1) = geo.shell_chunk_range();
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

/// Which chunk columns of one cell are materialized, as a bitmap over the cell's shell chunk range.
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
    /// An empty map (nothing materialized) covering `geo`'s bounding shell chunk range (`WJM2`).
    #[must_use]
    pub fn for_geo(geo: &CellGeo) -> Self {
        Self::for_range(geo.shell_chunk_range())
    }

    /// An empty map covering `geo`'s legacy content-only chunk range (`WJM1`).
    #[must_use]
    pub fn for_geo_legacy(geo: &CellGeo) -> Self {
        Self::for_range(geo.chunk_range())
    }

    fn for_range((cx0, cz0, cx1, cz1): (i32, i32, i32, i32)) -> Self {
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

    /// Whether this map was built for exactly `geo`'s shell chunk range (`WJM2`).
    #[must_use]
    pub fn fits(&self, geo: &CellGeo) -> bool {
        self.fits_other(&Self::for_geo(geo))
    }

    /// Whether this map was built for exactly `geo`'s legacy content chunk range (`WJM1`).
    #[must_use]
    pub fn fits_legacy(&self, geo: &CellGeo) -> bool {
        self.fits_other(&Self::for_geo_legacy(geo))
    }

    fn fits_other(&self, fresh: &Self) -> bool {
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

    /// Serializes the map: `WJM2`, `cx0`, `cz0` (`i32` LE), `width`, `height` (`u16` LE), bitmap.
    #[must_use]
    pub fn encode(&self) -> Vec<u8> {
        self.encode_with_magic(MAP_MAGIC_V2)
    }

    /// Serializes the map with legacy `WJM1` magic (for migration tests and selftests).
    #[must_use]
    pub fn encode_v1(&self) -> Vec<u8> {
        self.encode_with_magic(MAP_MAGIC_V1)
    }

    fn encode_with_magic(&self, magic: &[u8; 4]) -> Vec<u8> {
        let mut out = Vec::with_capacity(16usize.saturating_add(self.bits.len()));
        out.extend_from_slice(magic);
        out.extend_from_slice(&self.cx0.to_le_bytes());
        out.extend_from_slice(&self.cz0.to_le_bytes());
        out.extend_from_slice(&u16::try_from(self.width).unwrap_or(u16::MAX).to_le_bytes());
        out.extend_from_slice(&u16::try_from(self.height).unwrap_or(u16::MAX).to_le_bytes());
        out.extend_from_slice(&self.bits);
        out
    }

    /// Parses [`Self::encode`] (`WJM2`) output. Truncated or inconsistent input is an error, never a panic.
    pub fn decode(bytes: &[u8]) -> Result<Self, CoreError> {
        Self::decode_with_magic(bytes, MAP_MAGIC_V2)
    }

    /// Parses legacy `WJM1` output. Truncated or inconsistent input is an error, never a panic.
    pub fn decode_v1(bytes: &[u8]) -> Result<Self, CoreError> {
        Self::decode_with_magic(bytes, MAP_MAGIC_V1)
    }

    fn decode_with_magic(bytes: &[u8], expected_magic: &[u8; 4]) -> Result<Self, CoreError> {
        let bad = |why: &str| CoreError::Parse(format!("materialization map: {why}"));
        let header = bytes.get(..16).ok_or_else(|| bad("truncated header"))?;
        if header.get(..4) != Some(expected_magic.as_slice()) {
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
    sample_fills(&fills, max)
}

/// Picks up to `max` deterministic world positions spread across `fills`.
#[must_use]
pub(crate) fn sample_fills(fills: &[Fill], max: usize) -> Vec<[i32; 3]> {
    if max == 0 || fills.is_empty() {
        return Vec::new();
    }
    let total: u64 = fills.iter().map(fill_volume).sum();
    let mut out = Vec::new();
    let mut quota_left = max;
    for fill in fills {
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

/// What a materialization job must do for one chunk column (Plan 15 Stage B, inventory §2.3).
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum ColumnJobKind {
    /// Normal margin-born chunk: write margin shell, then snapshot content into air.
    Standard,
    /// Padding-born live chunk: write margin shell, then clear non-cap padding-shell barriers to
    /// air. Does **not** write snapshot content or block-entity NBT (live world is authoritative).
    Migrate,
    /// Padding-born void / unmaterialized chunk: write margin shell, clear any stray non-cap
    /// padding barriers (protects a crashed half-generated padding chunk), then write stripped
    /// snapshot content into air + block-entity NBT.
    FullWithClear,
    /// Chunk already holds the complete margin shell and no unmigrated padding barriers: mark
    /// done in `WJM2` without writing any blocks.
    MarkOnly,
}

/// Observed state of an unmarked chunk column used by [`classify_column`].
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct ColumnProbe {
    /// Whether the jar's cell index is `< margin_from` (created under the old padding model).
    pub padding_born: bool,
    /// Whether the jar's cell index is `< tracked_from` (created before `.wjm` tracking existed).
    pub legacy_untracked: bool,
    /// Whether the old `WJM1` map marked this column done.
    pub wjm1_done: bool,
    /// Whether every sampled non-cap padding-shell position currently holds barrier
    /// (`false` when the column has no non-cap padding shell).
    pub padding_all_barrier: bool,
    /// Whether at least one sampled non-cap padding-shell position currently holds barrier.
    pub padding_any_barrier: bool,
    /// Whether every sampled margin-shell position currently holds barrier
    /// (`false` when the column has no margin shell).
    pub margin_all_barrier: bool,
}

/// Classifies an unmarked chunk column into the [`ColumnJobKind`] to run (Plan 15 Stage B,
/// inventory §2.3).
#[must_use]
pub const fn classify_column(probe: ColumnProbe) -> ColumnJobKind {
    if !probe.padding_born {
        return if probe.legacy_untracked && probe.margin_all_barrier {
            ColumnJobKind::MarkOnly
        } else {
            ColumnJobKind::Standard
        };
    }
    // A padding barrier in the live column can only come from the old plugin having materialized
    // it: the live world is then authoritative (never re-place snapshot content), whatever else
    // the samples say.
    if probe.wjm1_done || probe.padding_all_barrier || probe.padding_any_barrier {
        ColumnJobKind::Migrate
    } else if probe.margin_all_barrier {
        ColumnJobKind::MarkOnly
    } else {
        ColumnJobKind::FullWithClear
    }
}

/// One block write of a [`ChunkJob`].
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum Write {
    /// Place the barrier at this position (always, whatever is there now).
    Shell([i32; 3]),
    /// Clear a legacy padding-shell barrier to air (only if the live block is barrier, without
    /// neighbour updates).
    Clear([i32; 3]),
    /// Place `state` here, but only if the live block is air.
    Content([i32; 3], u16),
}

/// The writes that materialize or migrate one chunk column of one cell: margin shell first,
/// optional padding-barrier clears second, optional snapshot content third — iterated lazily so
/// the plugin can spread them over ticks.
#[derive(Clone, Debug)]
pub struct ChunkJob {
    kind: ColumnJobKind,
    fills: Vec<Fill>,
    fill_idx: usize,
    fill_off: u64,
    clears: Vec<Fill>,
    clear_idx: usize,
    clear_off: u64,
    content: Vec<([i32; 3], u16)>,
    content_idx: usize,
    shell_total: u64,
    clear_total: u64,
}

impl ChunkJob {
    /// Plans a standard margin-born job for chunk `(cx, cz)` of `geo` within `[min_y, max_y]`;
    /// `snapshot` is the cell's snapshot (`None` = empty, shell only).
    #[must_use]
    pub fn new(
        geo: &CellGeo,
        snapshot: Option<&Snapshot>,
        cx: i32,
        cz: i32,
        min_y: i32,
        max_y: i32,
    ) -> Self {
        Self::for_kind(ColumnJobKind::Standard, geo, snapshot, cx, cz, min_y, max_y)
    }

    /// Plans chunk `(cx, cz)` of `geo` within `[min_y, max_y]` according to `kind`.
    #[must_use]
    pub fn for_kind(
        kind: ColumnJobKind,
        geo: &CellGeo,
        snapshot: Option<&Snapshot>,
        cx: i32,
        cz: i32,
        min_y: i32,
        max_y: i32,
    ) -> Self {
        if kind == ColumnJobKind::MarkOnly {
            return Self {
                kind,
                fills: Vec::new(),
                fill_idx: 0,
                fill_off: 0,
                clears: Vec::new(),
                clear_idx: 0,
                clear_off: 0,
                content: Vec::new(),
                content_idx: 0,
                shell_total: 0,
                clear_total: 0,
            };
        }
        let fills = shell::shell_fills(geo, cx, cz, min_y, max_y);
        let shell_total = fills.iter().map(fill_volume).sum();
        let clears = match kind {
            ColumnJobKind::Migrate | ColumnJobKind::FullWithClear => {
                legacy_shell::padding_clear_fills(geo, cx, cz, min_y, max_y)
            }
            ColumnJobKind::Standard | ColumnJobKind::MarkOnly => Vec::new(),
        };
        let clear_total = clears.iter().map(fill_volume).sum();
        let content = match kind {
            ColumnJobKind::Standard | ColumnJobKind::FullWithClear => snapshot
                .map(|snap| content_blocks(geo, snap, cx, cz, min_y, max_y))
                .unwrap_or_default(),
            ColumnJobKind::Migrate | ColumnJobKind::MarkOnly => Vec::new(),
        };
        Self {
            kind,
            fills,
            fill_idx: 0,
            fill_off: 0,
            clears,
            clear_idx: 0,
            clear_off: 0,
            content,
            content_idx: 0,
            shell_total,
            clear_total,
        }
    }

    /// The classification this job was built for.
    #[must_use]
    pub const fn kind(&self) -> ColumnJobKind {
        self.kind
    }

    /// Whether finishing this job should also queue block-entity NBT writes from the snapshot.
    ///
    /// Returns `false` for [`ColumnJobKind::Migrate`] (live world is authoritative) and
    /// [`ColumnJobKind::MarkOnly`].
    #[must_use]
    pub const fn should_apply_block_entities(&self) -> bool {
        matches!(self.kind, ColumnJobKind::Standard | ColumnJobKind::FullWithClear)
    }

    /// Shell blocks of this chunk.
    #[must_use]
    pub const fn shell_total(&self) -> u64 {
        self.shell_total
    }

    /// Legacy padding-shell clear candidates of this chunk.
    #[must_use]
    pub const fn clear_total(&self) -> u64 {
        self.clear_total
    }

    /// Non-air snapshot blocks of this chunk (inside the cell boxes).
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
        for (i, fill) in self.clears.iter().enumerate() {
            if i > self.clear_idx {
                left = left.saturating_add(fill_volume(fill));
            } else if i == self.clear_idx {
                left = left.saturating_add(fill_volume(fill).saturating_sub(self.clear_off));
            }
        }
        left.saturating_add(u64::try_from(self.content.len().saturating_sub(self.content_idx)).unwrap_or(0))
    }

    /// Whether every write was handed out.
    #[must_use]
    pub fn is_finished(&self) -> bool {
        self.fill_idx >= self.fills.len()
            && self.clear_idx >= self.clears.len()
            && self.content_idx >= self.content.len()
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
        while let Some(fill) = self.clears.get(self.clear_idx) {
            match fill_pos(fill, self.clear_off) {
                Some(pos) => {
                    self.clear_off = self.clear_off.saturating_add(1);
                    return Some(Write::Clear(pos));
                }
                None => {
                    self.clear_idx = self.clear_idx.saturating_add(1);
                    self.clear_off = 0;
                }
            }
        }
        let (pos, state) = *self.content.get(self.content_idx)?;
        self.content_idx = self.content_idx.saturating_add(1);
        Some(Write::Content(pos, state))
    }
}

/// Every non-air snapshot block of chunk column `(cx, cz)` inside the assembly room (excluding
/// any Z7 top-cap or floor-cap shell layer), sorted bottom-up by section.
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
            if !geo.contains_block(wx, wy, wz) || is_cap_shell(geo, wx, wy, wz, min_y, max_y) {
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
                Write::Clear(pos) => {
                    if world.get(&pos).copied() == Some(BARRIER) {
                        world.remove(&pos);
                    }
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
        let (cx0, cz0, cx1, cz1) = geo.shell_chunk_range();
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
    fn touching_chunks_include_shell_columns_and_skip_corners_and_holes() {
        // Single cell at [0, 64, 0] scale 32: 4 content chunks + 8 pure-shell wall chunks = 12;
        // 4 corner chunks (-1,-1), (-1,2), (2,-1), (2,2) hold zero shell blocks.
        let single = geo_of(JarAssembly::single(), 32, [0, 64, 0]);
        assert_eq!(content_chunks(&single).len(), 4);
        let single_touching = touching_chunks(&single);
        assert_eq!(single_touching.len(), 12);
        assert!(single_touching.contains(&(-1, 0)));
        assert!(single_touching.contains(&(0, -1)));
        assert!(single_touching.contains(&(2, 0)));
        assert!(single_touching.contains(&(0, 2)));
        assert!(!single_touching.contains(&(-1, -1)));
        assert!(!single_touching.contains(&(2, 2)));

        // An L: cells (0,0,0), (1,0,0), (0,0,1) at scale 32.
        // Content chunks skip the entire missing cell (1,0,1) = chunks (2..=3, 2..=3): 12 chunks.
        // Shell chunks include (2,2), (3,2) (south slab of (1,0,0)) and (2,3) (east slab of (0,0,1)),
        // plus outer wall chunks, but skip corner chunks and deep hole chunk (3,3).
        let assembly = JarAssembly::new(vec![
            JarPart::new(0, 0, 0, 2, 1, 1).unwrap(),
            JarPart::new(0, 0, 1, 1, 1, 1).unwrap(),
        ])
        .unwrap();
        let geo = geo_of(assembly, 32, [0, 64, 0]);
        let content = content_chunks(&geo);
        assert_eq!(content.len(), 12);
        assert!(!content.contains(&(2, 2)));
        assert!(!content.contains(&(3, 3)));
        assert!(!content.contains(&(-1, 0)));

        let touching = touching_chunks(&geo);
        assert!(touching.contains(&(-1, 0)));
        assert!(touching.contains(&(2, 2)));
        assert!(touching.contains(&(3, 2)));
        assert!(touching.contains(&(2, 3)));
        assert!(!touching.contains(&(3, 3)));
        assert!(!touching.contains(&(-1, -1)));
        assert!(!chunk_touches(&geo, 3, 3));
        assert!(!chunk_touches(&geo, -1, -1));
    }

    #[test]
    fn is_shell_block_agrees_with_the_boundary() {
        let mut seed = 0xBEEF_0000_0000_0042_u64;
        for _ in 0..40 {
            let assembly = random_assembly(&mut seed);
            let geo = geo_of(assembly, 5, [100, 64, 200]);
            let (min_b, max_b) = geo.shell_bounds();
            for x in min_b[0] - 1..=max_b[0] + 1 {
                for y in min_b[1] - 1..=max_b[1] + 1 {
                    for z in min_b[2] - 1..=max_b[2] + 1 {
                        let expected = geo.is_boundary_block(x, y, z);
                        assert_eq!(is_shell_block(&geo, x, y, z), expected, "({x},{y},{z})");
                    }
                }
            }
        }
    }

    #[test]
    fn shell_sample_is_bounded_deterministic_and_on_the_shell() {
        let geo = geo_of(JarAssembly::single(), 32, [0, 64, 0]);
        for &(cx, cz) in &touching_chunks(&geo) {
            let a = shell_sample(&geo, cx, cz, -64, 319, 64);
            let b = shell_sample(&geo, cx, cz, -64, 319, 64);
            assert_eq!(a, b);
            assert!(!a.is_empty() && a.len() <= 64, "chunk ({cx},{cz}) len {}", a.len());
            for p in &a {
                assert!(is_shell_block(&geo, p[0], p[1], p[2]), "{p:?}");
                assert_eq!(p[0] >> 4, cx);
                assert_eq!(p[2] >> 4, cz);
            }
            // The sample is spread: more than one y-level (floor + ceiling, or full wall height).
            let ys: HashSet<i32> = a.iter().map(|p| p[1]).collect();
            assert!(ys.len() > 1, "chunk ({cx},{cz}) ys={ys:?}");
        }
        assert!(shell_sample(&geo, -1, -1, -64, 319, 64).is_empty(), "corner chunk without shell");
        assert!(shell_sample(&geo, 5, 5, -64, 319, 64).is_empty(), "chunk without shell");
        assert!(shell_sample(&geo, 0, 0, -64, 319, 0).is_empty());
        // A tiny budget still returns something from the first fills.
        assert_eq!(shell_sample(&geo, 0, 0, -64, 319, 1).len(), 1);
    }

    #[test]
    fn a_void_chunk_has_no_barrier_at_any_sample_and_a_shelled_one_has_all() {
        let geo = geo_of(JarAssembly::single(), 32, [0, 64, 0]);
        for (cx, cz) in [(0, 0), (-1, 0), (2, 0)] {
            let sample = shell_sample(&geo, cx, cz, -64, 319, 64);
            let mut world: HashMap<[i32; 3], u16> = HashMap::new();
            let fully =
                |w: &HashMap<[i32; 3], u16>| sample.iter().all(|p| w.get(p) == Some(&BARRIER));
            assert!(!fully(&world));
            apply_job(&mut world, ChunkJob::new(&geo, None, cx, cz, -64, 319));
            assert!(fully(&world));
        }
    }

    #[test]
    fn job_counts_and_progress() {
        let geo = geo_of(JarAssembly::single(), 32, [0, 64, 0]);
        let mut snap = Snapshot::new(32);
        snap.set([3, 5, 3], 7);
        snap.set([20, 5, 3], 8); // other chunk
        snap.set([0, 5, 3], 9); // local x=0 is now room content (not shell!)
        let mut job = ChunkJob::new(&geo, Some(&snap), 0, 0, -64, 319);
        assert_eq!(job.content_total(), 2, "both room blocks in chunk (0,0), including local x=0");
        let total = job.remaining();
        assert_eq!(total, job.shell_total() + 2);
        let mut seen = 0u64;
        let mut last_shell = true;
        let mut written_content = Vec::new();
        while let Some(w) = job.next_write() {
            seen += 1;
            match w {
                Write::Shell(_) => assert!(last_shell, "shell before content"),
                Write::Clear(_) => panic!("standard job must not emit Clear writes"),
                Write::Content(pos, state) => {
                    last_shell = false;
                    written_content.push((pos, state));
                }
            }
        }
        assert_eq!(written_content, vec![([0, 69, 3], 9), ([3, 69, 3], 7)]);
        assert_eq!(seen, total);
        assert!(job.is_finished());
        assert_eq!(job.remaining(), 0);
        assert!(job.next_write().is_none());
    }

    #[test]
    fn content_never_overwrites_a_player_block_and_shell_always_wins() {
        let geo = geo_of(JarAssembly::single(), 16, [0, 64, 0]);
        let mut snap = Snapshot::new(16);
        snap.set([0, 0, 0], 9); // room corner block at local (0,0,0)
        snap.set([5, 5, 5], 7);
        let mut world: HashMap<[i32; 3], u16> = HashMap::new();
        world.insert([5, 69, 5], 42); // something is already there
        world.insert([0, 63, 0], 42); // margin floor shell position holding a foreign block
        apply_job(&mut world, ChunkJob::new(&geo, Some(&snap), 0, 0, -64, 319));
        assert_eq!(
            world.get(&[5, 69, 5]),
            Some(&42),
            "content is skipped where the live block is not air"
        );
        assert_eq!(
            world.get(&[0, 64, 0]),
            Some(&9),
            "local (0,0,0) is room content under margin model"
        );
        assert_eq!(world.get(&[0, 63, 0]), Some(&BARRIER), "the margin shell overwrites");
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
            let (_bmin, bmax) = geo.block_bounds();
            let (smin, smax) = geo.shell_bounds();

            // Random snapshot content, including positions at local 0 / S-1 and outside the assembly.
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
                if geo.contains_block(w[0], w[1], w[2]) {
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

            // Shell: exactly is_margin_shell over shell_bounds.
            let mut brute: HashSet<[i32; 3]> = HashSet::new();
            for x in smin[0]..=smax[0] {
                for y in smin[1]..=smax[1] {
                    for z in smin[2]..=smax[2] {
                        if is_margin_shell(&geo, x, y, z) {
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
            assert_eq!(barriers, brute, "case {case} (scale {scale}): shell differs from is_margin_shell");

            // Content: exactly the snapshot's in-assembly blocks (full room boxes).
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
        // Content chunk (0,0) holds only margin floor (y=63) + margin ceiling (y=96): 2 * 256 = 512.
        let content_job = ChunkJob::new(&geo, None, 0, 0, -64, 319);
        assert_eq!(content_job.shell_total(), 512);
        assert_eq!(content_job.remaining(), 512);
        // Pure wall chunk (-1,0) holds only the west slab (x=-1, y=64..95, z=0..15): 32 * 16 = 512.
        let wall_job = ChunkJob::new(&geo, None, -1, 0, -64, 319);
        assert_eq!(wall_job.shell_total(), 512);
        assert_eq!(wall_job.remaining(), 512);
    }

    #[test]
    fn wjm2_and_wjm1_codecs_are_distinct_and_validate_ranges() {
        let geo = geo_of(JarAssembly::single(), 32, [0, 64, 0]);
        let mut v2 = MaterialMap::for_geo(&geo);
        v2.mark(-1, 0);
        v2.mark(0, 0);
        let b2 = v2.encode();
        assert_eq!(&b2[..4], b"WJM2");
        assert!(MaterialMap::decode(&b2).unwrap().fits(&geo));
        assert!(MaterialMap::decode_v1(&b2).is_err());

        let mut v1 = MaterialMap::for_geo_legacy(&geo);
        v1.mark(0, 0);
        let b1 = v1.encode_v1();
        assert_eq!(&b1[..4], b"WJM1");
        let dec1 = MaterialMap::decode_v1(&b1).unwrap();
        assert!(dec1.fits_legacy(&geo));
        assert!(!dec1.fits(&geo));
        assert!(dec1.is_done(0, 0));
        assert!(!dec1.is_done(-1, 0));
        assert!(MaterialMap::decode(&b1).is_err());
    }

    #[test]
    fn classify_column_covers_margin_born_and_padding_born_cases() {
        // Margin-born cells ignore padding signals.
        assert_eq!(
            classify_column(ColumnProbe {
                padding_born: false,
                legacy_untracked: false,
                wjm1_done: false,
                padding_all_barrier: false,
                padding_any_barrier: false,
                margin_all_barrier: true,
            }),
            ColumnJobKind::Standard
        );
        assert_eq!(
            classify_column(ColumnProbe {
                padding_born: false,
                legacy_untracked: true,
                wjm1_done: false,
                padding_all_barrier: false,
                padding_any_barrier: false,
                margin_all_barrier: true,
            }),
            ColumnJobKind::MarkOnly
        );
        assert_eq!(
            classify_column(ColumnProbe {
                padding_born: false,
                legacy_untracked: true,
                wjm1_done: false,
                padding_all_barrier: false,
                padding_any_barrier: false,
                margin_all_barrier: false,
            }),
            ColumnJobKind::Standard
        );

        // Padding-born with WJM1 bit set -> always Migrate (even if margin shell already written).
        assert_eq!(
            classify_column(ColumnProbe {
                padding_born: true,
                legacy_untracked: false,
                wjm1_done: true,
                padding_all_barrier: false,
                padding_any_barrier: false,
                margin_all_barrier: true,
            }),
            ColumnJobKind::Migrate
        );
        // Padding-born pre-tracked_from with padding shell -> Migrate.
        assert_eq!(
            classify_column(ColumnProbe {
                padding_born: true,
                legacy_untracked: true,
                wjm1_done: false,
                padding_all_barrier: true,
                padding_any_barrier: true,
                margin_all_barrier: false,
            }),
            ColumnJobKind::Migrate
        );
        // Padding-born mid-Migrate crash (margin done, some padding barriers left) -> Migrate.
        assert_eq!(
            classify_column(ColumnProbe {
                padding_born: true,
                legacy_untracked: true,
                wjm1_done: false,
                padding_all_barrier: false,
                padding_any_barrier: true,
                margin_all_barrier: true,
            }),
            ColumnJobKind::Migrate
        );
        // Padding-born freshly generated by new generator (or already migrated) -> MarkOnly.
        assert_eq!(
            classify_column(ColumnProbe {
                padding_born: true,
                legacy_untracked: false,
                wjm1_done: false,
                padding_all_barrier: false,
                padding_any_barrier: false,
                margin_all_barrier: true,
            }),
            ColumnJobKind::MarkOnly
        );
        // Padding-born, no old map bit, a sample found a padding barrier but not all of them (a
        // player broke some): the old plugin materialized it, the live world wins -> Migrate.
        assert_eq!(
            classify_column(ColumnProbe {
                padding_born: true,
                legacy_untracked: true,
                wjm1_done: false,
                padding_all_barrier: false,
                padding_any_barrier: true,
                margin_all_barrier: false,
            }),
            ColumnJobKind::Migrate
        );
        // Padding-born void chunk / pure-shell margin column -> FullWithClear.
        assert_eq!(
            classify_column(ColumnProbe {
                padding_born: true,
                legacy_untracked: false,
                wjm1_done: false,
                padding_all_barrier: false,
                padding_any_barrier: false,
                margin_all_barrier: false,
            }),
            ColumnJobKind::FullWithClear
        );
    }

    #[test]
    fn migrate_and_full_with_clear_jobs_order_writes_and_respect_caps() {
        let geo = geo_of(JarAssembly::single(), 8, [0, 64, 0]);
        let mut snap = Snapshot::new(8);
        snap.set([2, 1, 2], 7); // old snapshot block
        snap.set([3, 3, 3], 8); // snapshot block not present in live world

        // Populate live world like a padding-era jar: padding shell + player build + room barrier.
        let mut world: HashMap<[i32; 3], u16> = HashMap::new();
        for x in 0..8 {
            for y in 64..72 {
                for z in 0..8 {
                    if legacy_shell::is_padding_shell_block(&geo, x, y, z) {
                        world.insert([x, y, z], BARRIER);
                    }
                }
            }
        }
        world.insert([2, 65, 2], 55); // newer live block than snapshot
        world.insert([4, 67, 4], BARRIER); // player-placed barrier inside room

        // Run Migrate over every touching chunk.
        for (cx, cz) in touching_chunks(&geo) {
            let mut job = ChunkJob::for_kind(
                ColumnJobKind::Migrate,
                &geo,
                Some(&snap),
                cx,
                cz,
                -64,
                319,
            );
            assert!(!job.should_apply_block_entities());
            assert_eq!(job.content_total(), 0);
            let mut phase = 0u8; // 0 = Shell, 1 = Clear
            while let Some(w) = job.next_write() {
                match w {
                    Write::Shell(pos) => {
                        assert_eq!(phase, 0, "all Shell writes must precede Clear");
                        world.insert(pos, BARRIER);
                    }
                    Write::Clear(pos) => {
                        phase = 1;
                        if world.get(&pos).copied() == Some(BARRIER) {
                            world.remove(&pos);
                        }
                    }
                    Write::Content(_, _) => panic!("Migrate must never emit Content"),
                }
            }
        }

        // Old padding layers are air, margin shell is barrier, live world untouched.
        assert_eq!(world.get(&[0, 64, 0]), None);
        assert_eq!(world.get(&[7, 71, 7]), None);
        assert_eq!(world.get(&[-1, 65, 2]), Some(&BARRIER));
        assert_eq!(world.get(&[8, 65, 2]), Some(&BARRIER));
        assert_eq!(world.get(&[2, 63, 2]), Some(&BARRIER));
        assert_eq!(world.get(&[2, 72, 2]), Some(&BARRIER));
        assert_eq!(world.get(&[2, 65, 2]), Some(&55), "live build preserved");
        assert_eq!(world.get(&[4, 67, 4]), Some(&BARRIER), "room barrier preserved");
        assert_eq!(world.get(&[3, 67, 3]), None, "Migrate must not re-place deleted snapshot blocks");

        // FullWithClear writes Shell -> Clear -> Content and enables block entities.
        let mut void_world: HashMap<[i32; 3], u16> = HashMap::new();
        void_world.insert([0, 64, 0], BARRIER); // stray padding barrier from half-generated chunk
        let mut fwc = ChunkJob::for_kind(
            ColumnJobKind::FullWithClear,
            &geo,
            Some(&snap),
            0,
            0,
            -64,
            319,
        );
        assert!(fwc.should_apply_block_entities());
        let mut phase = 0u8;
        while let Some(w) = fwc.next_write() {
            match w {
                Write::Shell(pos) => {
                    assert_eq!(phase, 0);
                    void_world.insert(pos, BARRIER);
                }
                Write::Clear(pos) => {
                    assert!(phase <= 1);
                    phase = 1;
                    if void_world.get(&pos).copied() == Some(BARRIER) {
                        void_world.remove(&pos);
                    }
                }
                Write::Content(pos, st) => {
                    phase = 2;
                    if void_world.get(&pos).copied().unwrap_or(AIR_STATE) == AIR_STATE {
                        void_world.insert(pos, st);
                    }
                }
            }
        }
        assert_eq!(void_world.get(&[0, 64, 0]), None, "stray padding barrier cleared");
        assert_eq!(void_world.get(&[2, 65, 2]), Some(&7), "snapshot content restored");
        assert_eq!(void_world.get(&[2, 63, 2]), Some(&BARRIER), "margin floor placed");

        // Top-cap jar: content_blocks skips y = 319 and Migrate preserves y = 319 barrier.
        let cap_geo = geo_of(JarAssembly::single(), 8, [0, 312, 0]);
        let mut cap_snap = Snapshot::new(8);
        cap_snap.set([3, 7, 3], 12); // y = 319 -> top-cap layer
        cap_snap.set([3, 6, 3], 13); // y = 318 -> room
        let blocks = content_blocks(&cap_geo, &cap_snap, 0, 0, -64, 319);
        assert_eq!(blocks, vec![([3, 318, 3], 13)]);
    }
}
