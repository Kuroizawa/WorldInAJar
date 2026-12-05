//! View-independent occlusion culling for interior previews.
//!
//! Java: `PreviewOcclusion`, `PreviewOcclusion.OccluderGrid`.

use crate::assembly::JarAssembly;
use crate::error::CoreError;

const FNV_OFFSET_BASIS: u64 = 0xcbf2_9ce4_8422_2325;
const FNV_PRIME: u64 = 0x0100_0000_01b3;

/// View-independent voxel occlusion tracer for outside-world preview blocks.
///
/// Java: `PreviewOcclusion`.
pub struct PreviewOcclusion;

impl PreviewOcclusion {
    /// Keeps a face target just inside its block so the ray march ends on the block itself (`1e-4`).
    ///
    /// Java: `PreviewOcclusion.SURFACE_INSET`.
    pub const SURFACE_INSET: f64 = 1e-4;

    /// Corner targets are pulled in from the face edges so they stay on the intended block (`0.05`).
    ///
    /// Java: `PreviewOcclusion.CORNER_INSET`.
    pub const CORNER_INSET: f64 = 0.05;

    /// Computes flattened `[x, y, z, ...]` eye points spread over the shell (plus center) of `assembly`
    /// in outside-block offset space.
    ///
    /// Java: `PreviewOcclusion.eyePoints`.
    #[must_use]
    pub fn eye_points(
        assembly: &JarAssembly,
        scale: i32,
        spacing: i32,
        maximum_points: i32,
    ) -> Vec<f64> {
        let clamped_scale = f64::from(scale.max(1));
        let margin = 0.5 / clamped_scale;
        let mut step = f64::from(spacing.max(1)) / clamped_scale;
        let mut points: Vec<[f64; 3]> = Vec::new();

        for _attempt in 0..32 {
            let xs = axis_points(
                f64::from(assembly.min_x()) + margin,
                f64::from(assembly.max_x()) - margin,
                step,
            );
            let ys = axis_points(
                f64::from(assembly.min_y()) + margin,
                f64::from(assembly.max_y()) - margin,
                step,
            );
            let zs = axis_points(
                f64::from(assembly.min_z()) + margin,
                f64::from(assembly.max_z()) - margin,
                step,
            );
            points = shell_points(assembly, &xs, &ys, &zs);
            let under_cap = i64::try_from(points.len()).is_ok_and(|n| n <= i64::from(maximum_points));
            if under_cap || (xs.len() == 2 && ys.len() == 2 && zs.len() == 2) {
                break;
            }
            step *= 1.5;
        }

        let mut result = Vec::with_capacity(points.len() * 3);
        for [x, y, z] in points {
            result.push(x);
            result.push(y);
            result.push(z);
        }
        result
    }

    /// Reports whether the block at outside-block offset `(x, y, z)` can be seen from any eye point
    /// in `eyes` (flattened `[x, y, z, ...]` triples).
    ///
    /// Java: `PreviewOcclusion.visible`.
    #[must_use]
    pub fn visible(grid: &OccluderGrid, eyes: &[f64], x: i32, y: i32, z: i32) -> bool {
        if grid.occluding(x.wrapping_add(1), y, z)
            && grid.occluding(x.wrapping_sub(1), y, z)
            && grid.occluding(x, y.wrapping_add(1), z)
            && grid.occluding(x, y.wrapping_sub(1), z)
            && grid.occluding(x, y, z.wrapping_add(1))
            && grid.occluding(x, y, z.wrapping_sub(1))
        {
            return false;
        }
        for &[eye_x, eye_y, eye_z] in eyes.as_chunks::<3>().0 {
            for axis in 0..3u8 {
                let (eye_on_axis, minimum) = match axis {
                    0 => (eye_x, x),
                    1 => (eye_y, y),
                    _ => (eye_z, z),
                };
                let step = if eye_on_axis > f64::from(minimum.wrapping_add(1)) {
                    1
                } else if eye_on_axis < f64::from(minimum) {
                    -1
                } else {
                    0
                };
                if step == 0 {
                    continue;
                }
                let (nx, ny, nz) = match axis {
                    0 => (x.wrapping_add(step), y, z),
                    1 => (x, y.wrapping_add(step), z),
                    _ => (x, y, z.wrapping_add(step)),
                };
                if grid.occluding(nx, ny, nz) {
                    continue;
                }
                if face_visible(grid, eye_x, eye_y, eye_z, x, y, z, axis, step) {
                    return true;
                }
            }
        }
        false
    }
}

fn axis_points(minimum: f64, maximum: f64, step: f64) -> Vec<f64> {
    let raw = (((maximum - minimum) / step).floor() as i32).wrapping_add(1);
    let count = raw.max(2) as usize;
    let denom = (count - 1) as f64;
    let span = maximum - minimum;
    let mut values = Vec::with_capacity(count);
    for index in 0..count {
        values.push(minimum + span * (index as f64) / denom);
    }
    values
}

fn shell_points(assembly: &JarAssembly, xs: &[f64], ys: &[f64], zs: &[f64]) -> Vec<[f64; 3]> {
    let mut points = Vec::new();
    let mid_x = xs.len() / 2;
    let mid_y = ys.len() / 2;
    let mid_z = zs.len() / 2;
    for (i, &x) in xs.iter().enumerate() {
        for (j, &y) in ys.iter().enumerate() {
            for (k, &z) in zs.iter().enumerate() {
                let shell = i == 0
                    || i + 1 == xs.len()
                    || j == 0
                    || j + 1 == ys.len()
                    || k == 0
                    || k + 1 == zs.len();
                let centre = i == mid_x && j == mid_y && k == mid_z;
                if !shell && !centre {
                    continue;
                }
                if !assembly.contains(x.floor() as i32, y.floor() as i32, z.floor() as i32) {
                    continue;
                }
                points.push([x, y, z]);
            }
        }
    }
    points
}

#[allow(clippy::too_many_arguments)]
fn face_visible(
    grid: &OccluderGrid,
    eye_x: f64,
    eye_y: f64,
    eye_z: f64,
    x: i32,
    y: i32,
    z: i32,
    axis: u8,
    step: i32,
) -> bool {
    let on_axis_base = match axis {
        0 => f64::from(x),
        1 => f64::from(y),
        _ => f64::from(z),
    };
    let on_axis = on_axis_base
        + if step > 0 {
            1.0 - PreviewOcclusion::SURFACE_INSET
        } else {
            PreviewOcclusion::SURFACE_INSET
        };
    let (first_min, second_min) = match axis {
        0 => (f64::from(y), f64::from(z)),
        1 => (f64::from(x), f64::from(z)),
        _ => (f64::from(x), f64::from(y)),
    };

    if reaches(
        grid,
        eye_x,
        eye_y,
        eye_z,
        target(axis, on_axis, first_min + 0.5, second_min + 0.5),
        x,
        y,
        z,
    ) {
        return true;
    }

    for corner in 0..4u8 {
        let first_offset = if (corner & 1) == 0 {
            PreviewOcclusion::CORNER_INSET
        } else {
            1.0 - PreviewOcclusion::CORNER_INSET
        };
        let second_offset = if (corner & 2) == 0 {
            PreviewOcclusion::CORNER_INSET
        } else {
            1.0 - PreviewOcclusion::CORNER_INSET
        };
        if reaches(
            grid,
            eye_x,
            eye_y,
            eye_z,
            target(
                axis,
                on_axis,
                first_min + first_offset,
                second_min + second_offset,
            ),
            x,
            y,
            z,
        ) {
            return true;
        }
    }
    false
}

fn target(axis: u8, on_axis: f64, on_first: f64, on_second: f64) -> [f64; 3] {
    match axis {
        0 => [on_axis, on_first, on_second],
        1 => [on_first, on_axis, on_second],
        _ => [on_first, on_second, on_axis],
    }
}

#[allow(clippy::too_many_arguments)]
fn reaches(
    grid: &OccluderGrid,
    eye_x: f64,
    eye_y: f64,
    eye_z: f64,
    target: [f64; 3],
    block_x: i32,
    block_y: i32,
    block_z: i32,
) -> bool {
    let mut x = java_floor(eye_x);
    let mut y = java_floor(eye_y);
    let mut z = java_floor(eye_z);
    let delta_x = target[0] - eye_x;
    let delta_y = target[1] - eye_y;
    let delta_z = target[2] - eye_z;
    let step_x = direction(delta_x);
    let step_y = direction(delta_y);
    let step_z = direction(delta_z);
    let mut next_x = boundary(eye_x, x, step_x, delta_x);
    let span_x = span(delta_x);
    let mut next_y = boundary(eye_y, y, step_y, delta_y);
    let span_y = span(delta_y);
    let mut next_z = boundary(eye_z, z, step_z, delta_z);
    let span_z = span(delta_z);

    let mut start = true;
    let mut guard = grid.maximum_steps();
    while guard > 0 {
        if x == block_x && y == block_y && z == block_z {
            return true;
        }
        if !start && grid.occluding(x, y, z) {
            return false;
        }
        start = false;
        let next = next_x.min(next_y.min(next_z));
        if next > 1.0 {
            return true;
        }
        if next == next_x {
            x = x.wrapping_add(step_x);
            next_x += span_x;
        } else if next == next_y {
            y = y.wrapping_add(step_y);
            next_y += span_y;
        } else {
            z = z.wrapping_add(step_z);
            next_z += span_z;
        }
        guard -= 1;
    }
    true
}

fn direction(delta: f64) -> i32 {
    if delta > 0.0 {
        1
    } else if delta < 0.0 {
        -1
    } else {
        0
    }
}

fn boundary(origin: f64, voxel: i32, step: i32, delta: f64) -> f64 {
    if step == 0 {
        return f64::INFINITY;
    }
    let dist = if step > 0 {
        f64::from(voxel.wrapping_add(1)) - origin
    } else {
        origin - f64::from(voxel)
    };
    dist / delta.abs()
}

fn span(delta: f64) -> f64 {
    if delta == 0.0 {
        f64::INFINITY
    } else {
        1.0 / delta.abs()
    }
}

fn java_floor(value: f64) -> i32 {
    let truncated = value as i32;
    if value < f64::from(truncated) {
        truncated.wrapping_sub(1)
    } else {
        truncated
    }
}

/// Dense two-channel (`occluding` / `renderable`) bitset over an axis-aligned box of outside-block offsets.
///
/// Out-of-grid reads always return `false`; out-of-grid writes are ignored.
///
/// Java: `PreviewOcclusion.OccluderGrid`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OccluderGrid {
    min_x: i32,
    min_y: i32,
    min_z: i32,
    size_x: i32,
    size_y: i32,
    size_z: i32,
    occluding: Vec<u64>,
    renderable: Vec<u64>,
}

impl OccluderGrid {
    /// Creates an empty two-channel occluder grid with positive dimensions.
    ///
    /// Java: `new PreviewOcclusion.OccluderGrid(minX, minY, minZ, sizeX, sizeY, sizeZ)`.
    pub fn new(
        min_x: i32,
        min_y: i32,
        min_z: i32,
        size_x: i32,
        size_y: i32,
        size_z: i32,
    ) -> Result<Self, CoreError> {
        if size_x <= 0 || size_y <= 0 || size_z <= 0 {
            return Err(CoreError::InvalidArgument(
                "An occluder grid needs a positive size".to_owned(),
            ));
        }
        let total = size_x
            .checked_mul(size_y)
            .and_then(|v| v.checked_mul(size_z))
            .ok_or_else(|| CoreError::Overflow("Occluder grid size overflow".to_owned()))?;
        let words = (((total as u32).saturating_add(63)) >> 6) as usize;
        Ok(Self {
            min_x,
            min_y,
            min_z,
            size_x,
            size_y,
            size_z,
            occluding: vec![0u64; words],
            renderable: vec![0u64; words],
        })
    }

    /// Inclusive minimum X origin.
    #[must_use]
    pub const fn min_x(&self) -> i32 {
        self.min_x
    }

    /// Inclusive minimum Y origin.
    #[must_use]
    pub const fn min_y(&self) -> i32 {
        self.min_y
    }

    /// Inclusive minimum Z origin.
    #[must_use]
    pub const fn min_z(&self) -> i32 {
        self.min_z
    }

    /// Grid extent along X.
    #[must_use]
    pub const fn size_x(&self) -> i32 {
        self.size_x
    }

    /// Grid extent along Y.
    #[must_use]
    pub const fn size_y(&self) -> i32 {
        self.size_y
    }

    /// Grid extent along Z.
    #[must_use]
    pub const fn size_z(&self) -> i32 {
        self.size_z
    }

    /// Marks `(x, y, z)` as occluding (no-op if outside the grid).
    ///
    /// Java: `OccluderGrid.setOccluding`.
    pub fn set_occluding(&mut self, x: i32, y: i32, z: i32) {
        if let Some(index) = self.index(x, y, z)
            && let Some(word) = self.occluding.get_mut(index >> 6)
        {
            *word |= 1u64 << (index & 63);
        }
    }

    /// Marks `(x, y, z)` as renderable (no-op if outside the grid).
    ///
    /// Java: `OccluderGrid.setRenderable`.
    pub fn set_renderable(&mut self, x: i32, y: i32, z: i32) {
        if let Some(index) = self.index(x, y, z)
            && let Some(word) = self.renderable.get_mut(index >> 6)
        {
            *word |= 1u64 << (index & 63);
        }
    }

    /// Returns whether `(x, y, z)` is marked occluding (`false` outside the grid).
    ///
    /// Java: `OccluderGrid.occluding`.
    #[must_use]
    pub fn occluding(&self, x: i32, y: i32, z: i32) -> bool {
        let Some(index) = self.index(x, y, z) else {
            return false;
        };
        self.occluding
            .get(index >> 6)
            .is_some_and(|w| (*w & (1u64 << (index & 63))) != 0)
    }

    /// Returns whether `(x, y, z)` is marked renderable (`false` outside the grid).
    ///
    /// Java: `OccluderGrid.renderable`.
    #[must_use]
    pub fn renderable(&self, x: i32, y: i32, z: i32) -> bool {
        let Some(index) = self.index(x, y, z) else {
            return false;
        };
        self.renderable
            .get(index >> 6)
            .is_some_and(|w| (*w & (1u64 << (index & 63))) != 0)
    }

    /// Maximum ray-march steps for this grid (`3 * (size_x + size_y + size_z) + 8`).
    ///
    /// Java: `OccluderGrid.maximumSteps`.
    #[must_use]
    pub const fn maximum_steps(&self) -> i32 {
        3i32.wrapping_mul(
            self.size_x
                .wrapping_add(self.size_y)
                .wrapping_add(self.size_z),
        )
        .wrapping_add(8)
    }

    /// 64-bit FNV-1a word fingerprint matching Java `OccluderGrid.fingerprint` bit-for-bit
    /// (sign-extending each `i32` field to 64 bits before XOR).
    ///
    /// Java: `OccluderGrid.fingerprint`.
    #[must_use]
    pub fn fingerprint(&self) -> u64 {
        let mut hash = FNV_OFFSET_BASIS;
        hash = mix(hash, i64::from(self.min_x) as u64);
        hash = mix(hash, i64::from(self.min_y) as u64);
        hash = mix(hash, i64::from(self.min_z) as u64);
        hash = mix(hash, i64::from(self.size_x) as u64);
        hash = mix(hash, i64::from(self.size_y) as u64);
        hash = mix(hash, i64::from(self.size_z) as u64);
        for &word in &self.occluding {
            hash = mix(hash, word);
        }
        for &word in &self.renderable {
            hash = mix(hash, word);
        }
        hash
    }

    fn index(&self, x: i32, y: i32, z: i32) -> Option<usize> {
        let local_x = x.wrapping_sub(self.min_x);
        let local_y = y.wrapping_sub(self.min_y);
        let local_z = z.wrapping_sub(self.min_z);
        if local_x < 0
            || local_x >= self.size_x
            || local_y < 0
            || local_y >= self.size_y
            || local_z < 0
            || local_z >= self.size_z
        {
            return None;
        }
        let idx = (local_y.wrapping_mul(self.size_x).wrapping_add(local_x))
            .wrapping_mul(self.size_z)
            .wrapping_add(local_z);
        usize::try_from(idx).ok()
    }
}

const fn mix(hash: u64, value: u64) -> u64 {
    (hash ^ value).wrapping_mul(FNV_PRIME)
}

/// Incremental, allocation-free-per-step occlusion visibility job for single-threaded WASM ticks.
///
/// Replaces Java's background `WorldInAJar-block-preview` thread for occlusion tracing.
#[derive(Clone, Debug)]
pub struct OcclusionJob {
    grid: OccluderGrid,
    eyes: Vec<f64>,
    candidates: Vec<[i32; 3]>,
    cursor: usize,
    out: Vec<bool>,
}

impl OcclusionJob {
    /// Creates a new incremental occlusion job, pre-allocating the output buffer.
    #[must_use]
    pub fn new(grid: OccluderGrid, eyes: Vec<f64>, candidates: Vec<[i32; 3]>) -> Self {
        let out = Vec::with_capacity(candidates.len());
        Self {
            grid,
            eyes,
            candidates,
            cursor: 0,
            out,
        }
    }

    /// Processes up to `max_blocks` candidates without allocating; returns `true` when finished.
    pub fn step(&mut self, max_blocks: usize) -> bool {
        let end = self
            .cursor
            .saturating_add(max_blocks)
            .min(self.candidates.len());
        if let Some(slice) = self.candidates.get(self.cursor..end) {
            for &[x, y, z] in slice {
                self.out
                    .push(PreviewOcclusion::visible(&self.grid, &self.eyes, x, y, z));
            }
        }
        self.cursor = end;
        self.cursor >= self.candidates.len()
    }

    /// Consumes the job and returns the visibility bit per candidate in input order.
    #[must_use]
    pub fn into_result(self) -> Vec<bool> {
        self.out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::assembly::JarPart;

    const RADIUS: i32 = 8;

    fn grid() -> OccluderGrid {
        OccluderGrid::new(
            -RADIUS,
            -RADIUS,
            -RADIUS,
            1 + 2 * RADIUS,
            1 + 2 * RADIUS,
            1 + 2 * RADIUS,
        )
        .unwrap()
    }

    fn centre() -> [f64; 3] {
        [0.5, 0.5, 0.5]
    }

    fn solid(grid: &mut OccluderGrid, x: i32, y: i32, z: i32) {
        grid.set_occluding(x, y, z);
        grid.set_renderable(x, y, z);
    }

    fn wall(grid: &mut OccluderGrid, x: i32) {
        for y in -RADIUS..=RADIUS {
            for z in -RADIUS..=RADIUS {
                solid(grid, x, y, z);
            }
        }
    }

    // Ported from PreviewOcclusionTest.java:15-21
    #[test]
    fn block_facing_open_air_is_visible() {
        let mut g = grid();
        solid(&mut g, 4, 0, 0);

        assert!(PreviewOcclusion::visible(&g, &centre(), 4, 0, 0));
    }

    // Ported from PreviewOcclusionTest.java:23-30
    #[test]
    fn block_behind_a_wall_is_culled() {
        let mut g = grid();
        wall(&mut g, 2);
        solid(&mut g, 4, 0, 0);

        assert!(!PreviewOcclusion::visible(&g, &centre(), 4, 0, 0));
    }

    // Ported from PreviewOcclusionTest.java:32-38
    #[test]
    fn wall_itself_stays_visible() {
        let mut g = grid();
        wall(&mut g, 2);

        assert!(PreviewOcclusion::visible(&g, &centre(), 2, 0, 0));
    }

    // Ported from PreviewOcclusionTest.java:40-48
    #[test]
    fn buried_block_is_culled() {
        let mut g = grid();
        for x in 3..=5 {
            for y in -1..=1 {
                for z in -1..=1 {
                    solid(&mut g, x, y, z);
                }
            }
        }

        assert!(!PreviewOcclusion::visible(&g, &centre(), 4, 0, 0));
    }

    // Ported from PreviewOcclusionTest.java:50-60
    #[test]
    fn block_hidden_from_one_eye_point_is_kept_when_another_sees_it() {
        let mut g = grid();
        for y in -RADIUS..=RADIUS {
            for z in -RADIUS..=1 {
                solid(&mut g, 1, y, z);
            }
        }
        solid(&mut g, 4, 0, 2);

        assert!(!PreviewOcclusion::visible(&g, &centre(), 4, 0, 2));
        assert!(PreviewOcclusion::visible(
            &g,
            &[0.5, 0.5, 0.5, 0.5, 0.5, 2.5],
            4,
            0,
            2
        ));
    }

    // Ported from PreviewOcclusionTest.java:62-70
    #[test]
    fn block_just_past_an_edge_is_kept_by_the_corner_rays() {
        let mut g = grid();
        solid(&mut g, 2, 0, 0);
        solid(&mut g, 3, 0, 0);

        assert!(PreviewOcclusion::visible(&g, &centre(), 3, 0, 1));
    }

    // Ported from PreviewOcclusionTest.java:72-77
    #[test]
    fn block_outside_the_grid_is_treated_as_visible() {
        let g = grid();

        assert!(PreviewOcclusion::visible(&g, &centre(), RADIUS + 4, 0, 0));
    }

    // Ported from PreviewOcclusionTest.java:79-88
    #[test]
    fn fingerprint_tracks_the_block_layout() {
        let empty = grid();
        let mut occupied = grid();
        let before = occupied.fingerprint();
        solid(&mut occupied, 4, 0, 0);

        assert_ne!(before, occupied.fingerprint());
        assert_ne!(empty.fingerprint(), occupied.fingerprint());
    }

    // Ported from PreviewOcclusionTest.java:90-104
    #[test]
    fn eye_points_cover_the_jar_and_respect_the_budget() {
        let eyes = PreviewOcclusion::eye_points(&JarAssembly::single(), 32, 5, 128);

        assert!(!eyes.is_empty() && eyes.len().is_multiple_of(3));
        assert!(eyes.len() / 3 <= 128);
        assert_eq!(eyes.len() / 3, 99);
        let mut minimum = 1.0_f64;
        let mut maximum = 0.0_f64;
        for &coordinate in &eyes {
            assert!(coordinate > 0.0 && coordinate < 1.0);
            minimum = minimum.min(coordinate);
            maximum = maximum.max(coordinate);
        }
        assert!(minimum < 0.05 && maximum > 0.95);
    }

    // Ported from PreviewOcclusionTest.java:106-118
    #[test]
    fn eye_points_skip_cells_the_assembly_does_not_have() {
        let assembly = JarAssembly::new(vec![
            JarPart::new(0, 0, 0, 2, 1, 1).unwrap(),
            JarPart::new(0, 0, 1, 1, 1, 1).unwrap(),
        ])
        .unwrap();

        let eyes = PreviewOcclusion::eye_points(&assembly, 32, 5, 4096);
        assert_eq!(eyes.len() / 3, 415);

        for chunk in eyes.as_chunks::<3>().0 {
            assert!(assembly.contains(
                chunk[0].floor() as i32,
                chunk[1].floor() as i32,
                chunk[2].floor() as i32,
            ));
        }
    }

    // Ported from PreviewOcclusionTest.java:120-125
    #[test]
    fn tight_budget_falls_back_to_the_corners_of_the_jar() {
        let eyes = PreviewOcclusion::eye_points(&JarAssembly::single(), 32, 1, 1);

        assert_eq!(eyes.len() / 3, 8);
    }

    // Plan R9: Hand-computed fingerprint test vectors derived from spec §10.4
    #[test]
    fn quirk_occluder_grid_fingerprint_sign_extension_and_layout() {
        // Case 1: (0,0,0) size (1,1,1), empty
        let g1 = OccluderGrid::new(0, 0, 0, 1, 1, 1).unwrap();
        assert_eq!(g1.fingerprint(), 0x336a_460f_fc18_8d48);

        // Case 2: (-1,-2,-3) size (2,2,2), empty (verifies i32 -> i64 sign extension)
        let g2 = OccluderGrid::new(-1, -2, -3, 2, 2, 2).unwrap();
        assert_eq!(g2.fingerprint(), 0xc278_f6da_f5ee_83e7);

        // Case 3: (-1,-2,-3) size (2,2,2) with occluding(0,-1,-2) -> bit 7 and renderable(-1,-2,-3) -> bit 0
        let mut g3 = OccluderGrid::new(-1, -2, -3, 2, 2, 2).unwrap();
        g3.set_occluding(0, -1, -2);
        g3.set_renderable(-1, -2, -3);
        assert_eq!(g3.fingerprint(), 0xc0c5_f5da_f47c_edb4);

        // Rejects non-positive size
        assert_eq!(
            OccluderGrid::new(0, 0, 0, 0, 1, 1).unwrap_err(),
            CoreError::InvalidArgument("An occluder grid needs a positive size".to_owned())
        );
    }

    // Spec §17 #33: Occlusion errs toward visible; eye's own voxel never occludes; empty eyes -> invisible
    #[test]
    fn quirk_occlusion_errs_toward_visible_and_empty_eyes_invisible() {
        let mut g = grid();
        // Eye voxel (0,0,0) is occluding, yet eye at (0.5, 0.5, 0.5) still sees (4,0,0)
        solid(&mut g, 0, 0, 0);
        assert!(PreviewOcclusion::visible(&g, &centre(), 4, 0, 0));
        // Empty eye list makes everything invisible
        assert!(!PreviewOcclusion::visible(&g, &[], 4, 0, 0));
        // Trailing partial triple is ignored
        assert!(!PreviewOcclusion::visible(&g, &[0.5, 0.5], 4, 0, 0));
    }

    // Spec §17 #34: eyePoints may exceed maximumPoints (2x2x2 floor)
    #[test]
    fn quirk_eye_points_may_exceed_maximum_points() {
        let eyes = PreviewOcclusion::eye_points(&JarAssembly::single(), 32, 1, 0);
        assert_eq!(eyes.len() / 3, 8);
    }

    // Spec §17 #36: visible step test is inclusive of block slab (eye == min or min+1 -> step 0)
    #[test]
    fn quirk_occlusion_visible_step_inclusive_of_slab() {
        let g = grid();
        // Eye at (1.0, 0.0, 0.0) is on the exact slab boundary of block (0, 0, 0) on all 3 axes -> step 0 on all axes -> false
        assert!(!PreviewOcclusion::visible(&g, &[1.0, 0.0, 0.0], 0, 0, 0));
        // Moving slightly outside slab makes it visible
        assert!(PreviewOcclusion::visible(&g, &[1.0001, 0.0, 0.0], 0, 0, 0));
    }

    // Plan R9: Incremental OcclusionJob stepping matches direct visible() for max_blocks = 1, 7, usize::MAX
    #[test]
    fn occlusion_job_stepping_matches_direct_visible() {
        let mut g = grid();
        wall(&mut g, 2);
        for y in -2..=2 {
            for z in -2..=2 {
                solid(&mut g, 4, y, z);
            }
        }
        let eyes = PreviewOcclusion::eye_points(&JarAssembly::single(), 32, 15, 128);
        let mut candidates = Vec::new();
        for x in -3..=5 {
            for y in -2..=2 {
                for z in -2..=2 {
                    candidates.push([x, y, z]);
                }
            }
        }

        let expected: Vec<bool> = candidates
            .iter()
            .map(|&[x, y, z]| PreviewOcclusion::visible(&g, &eyes, x, y, z))
            .collect();

        for step_size in [1usize, 7, usize::MAX] {
            let mut job = OcclusionJob::new(g.clone(), eyes.clone(), candidates.clone());
            while !job.step(step_size) {}
            assert_eq!(job.into_result(), expected, "step_size={step_size}");
        }
    }
}
