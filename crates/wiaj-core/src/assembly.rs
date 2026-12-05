//! Axis-aligned jar parts and validated multi-part jar assemblies.
//!
//! Java: `JarPart`, `JarAssembly`, `JarAssembly.Cell`.

use crate::error::CoreError;
use std::collections::HashSet;
use std::fmt;
use std::hash::{Hash, Hasher};

/// Maximum bounding-box volume (in cells) stored as a dense bitset (~128 KiB).
/// Larger sparse bounding boxes fall back to a `HashSet<Cell>` to avoid excessive memory use.
const MAX_BITSET_CELLS: u128 = 1_048_576;

/// One axis-aligned cuboid of assembly cells.
///
/// Occupies cells `x .. x + width`, `y .. y + height`, `z .. z + depth`.
///
/// Java: `JarPart`.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
pub struct JarPart {
    x: i32,
    y: i32,
    z: i32,
    width: i32,
    height: i32,
    depth: i32,
}

impl JarPart {
    /// Creates a validated jar part with positive dimensions.
    ///
    /// Java: `new JarPart(int x, int y, int z, int width, int height, int depth)`.
    pub fn new(
        x: i32,
        y: i32,
        z: i32,
        width: i32,
        height: i32,
        depth: i32,
    ) -> Result<Self, CoreError> {
        if width < 1 || height < 1 || depth < 1 {
            return Err(CoreError::InvalidArgument(
                "Jar part dimensions must be positive".to_owned(),
            ));
        }
        Ok(Self {
            x,
            y,
            z,
            width,
            height,
            depth,
        })
    }

    /// Creates a flat (height 1, `y = 0`) jar part.
    ///
    /// **Note argument order**: `(x, z, width, depth)` — the second argument is Z, not Y.
    ///
    /// Java: `new JarPart(int x, int z, int width, int depth)`.
    pub fn flat(x: i32, z: i32, width: i32, depth: i32) -> Result<Self, CoreError> {
        Self::new(x, 0, z, width, 1, depth)
    }

    /// Minimum X coordinate in assembly-cell space.
    ///
    /// Java: `JarPart.x`.
    #[must_use]
    pub const fn x(self) -> i32 {
        self.x
    }

    /// Minimum Y coordinate in assembly-cell space.
    ///
    /// Java: `JarPart.y`.
    #[must_use]
    pub const fn y(self) -> i32 {
        self.y
    }

    /// Minimum Z coordinate in assembly-cell space.
    ///
    /// Java: `JarPart.z`.
    #[must_use]
    pub const fn z(self) -> i32 {
        self.z
    }

    /// Extent along X (`>= 1`).
    ///
    /// Java: `JarPart.width`.
    #[must_use]
    pub const fn width(self) -> i32 {
        self.width
    }

    /// Extent along Y (`>= 1`).
    ///
    /// Java: `JarPart.height`.
    #[must_use]
    pub const fn height(self) -> i32 {
        self.height
    }

    /// Extent along Z (`>= 1`).
    ///
    /// Java: `JarPart.depth`.
    #[must_use]
    pub const fn depth(self) -> i32 {
        self.depth
    }

    /// Returns whether `(cell_x, cell_y, cell_z)` lies inside this part (wrapping upper bound).
    ///
    /// Java: `JarPart.contains`.
    #[must_use]
    pub const fn contains(self, cell_x: i32, cell_y: i32, cell_z: i32) -> bool {
        cell_x >= self.x
            && cell_x < self.x.wrapping_add(self.width)
            && cell_y >= self.y
            && cell_y < self.y.wrapping_add(self.height)
            && cell_z >= self.z
            && cell_z < self.z.wrapping_add(self.depth)
    }

    /// Returns a copy translated by `(dx, dy, dz)` using wrapping 32-bit addition.
    ///
    /// Java: `JarPart.translated`.
    #[must_use]
    pub const fn translated(self, dx: i32, dy: i32, dz: i32) -> Self {
        Self {
            x: self.x.wrapping_add(dx),
            y: self.y.wrapping_add(dy),
            z: self.z.wrapping_add(dz),
            width: self.width,
            height: self.height,
            depth: self.depth,
        }
    }
}

impl fmt::Display for JarPart {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "JarPart[x={}, y={}, z={}, width={}, height={}, depth={}]",
            self.x, self.y, self.z, self.width, self.height, self.depth
        )
    }
}

/// One integer assembly cell coordinate.
///
/// Java: `JarAssembly.Cell`.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
pub struct Cell {
    /// Assembly cell X coordinate.
    pub x: i32,
    /// Assembly cell Y coordinate.
    pub y: i32,
    /// Assembly cell Z coordinate.
    pub z: i32,
}

impl Cell {
    /// Creates a new assembly cell coordinate.
    ///
    /// Java: `new JarAssembly.Cell(x, y, z)`.
    #[must_use]
    pub const fn new(x: i32, y: i32, z: i32) -> Self {
        Self { x, y, z }
    }

    /// Cell X coordinate.
    ///
    /// Java: `JarAssembly.Cell.x`.
    #[must_use]
    pub const fn x(self) -> i32 {
        self.x
    }

    /// Cell Y coordinate.
    ///
    /// Java: `JarAssembly.Cell.y`.
    #[must_use]
    pub const fn y(self) -> i32 {
        self.y
    }

    /// Cell Z coordinate.
    ///
    /// Java: `JarAssembly.Cell.z`.
    #[must_use]
    pub const fn z(self) -> i32 {
        self.z
    }
}

#[derive(Clone, Debug)]
enum CellLookup {
    Bitset {
        bits: Vec<u64>,
        width: usize,
        depth: usize,
    },
    Sparse(HashSet<Cell>),
}

impl CellLookup {
    fn contains(&self, min_x: i32, min_y: i32, min_z: i32, x: i32, y: i32, z: i32) -> bool {
        match self {
            Self::Bitset { bits, width, depth } => {
                let lx = (i64::from(x) - i64::from(min_x)) as usize;
                let ly = (i64::from(y) - i64::from(min_y)) as usize;
                let lz = (i64::from(z) - i64::from(min_z)) as usize;
                let index = (ly * (*width) + lx) * (*depth) + lz;
                let word = index >> 6;
                let mask = 1u64 << (index & 63);
                bits.get(word).is_some_and(|w| (*w & mask) != 0)
            }
            Self::Sparse(set) => set.contains(&Cell::new(x, y, z)),
        }
    }

    /// Marks the cell as occupied; returns `false` if it was already occupied.
    fn insert(&mut self, min_x: i32, min_y: i32, min_z: i32, x: i32, y: i32, z: i32) -> bool {
        match self {
            Self::Bitset { bits, width, depth } => {
                let lx = (i64::from(x) - i64::from(min_x)) as usize;
                let ly = (i64::from(y) - i64::from(min_y)) as usize;
                let lz = (i64::from(z) - i64::from(min_z)) as usize;
                let index = (ly * (*width) + lx) * (*depth) + lz;
                let word = index >> 6;
                let mask = 1u64 << (index & 63);
                match bits.get_mut(word) {
                    Some(slot) => {
                        if (*slot & mask) != 0 {
                            false
                        } else {
                            *slot |= mask;
                            true
                        }
                    }
                    None => false,
                }
            }
            Self::Sparse(set) => set.insert(Cell::new(x, y, z)),
        }
    }
}

/// Immutable, validated shape of a jar assembly with cached bounds, cell list, and O(1) membership.
///
/// Equality and hashing are order-sensitive over [`JarAssembly::parts`], matching Java.
///
/// Java: `JarAssembly`.
#[derive(Clone, Debug)]
pub struct JarAssembly {
    parts: Vec<JarPart>,
    cells: Vec<Cell>,
    lookup: CellLookup,
    min_x: i32,
    min_y: i32,
    min_z: i32,
    max_x: i32,
    max_y: i32,
    max_z: i32,
}

impl JarAssembly {
    /// Constructs and validates an assembly from a non-empty list of non-overlapping parts.
    ///
    /// Cell iteration order is deterministic: parts in list order, then X ascending (outer),
    /// Y ascending (middle), Z ascending (inner).
    ///
    /// Java: `new JarAssembly(List<JarPart> parts)`.
    pub fn new(parts: Vec<JarPart>) -> Result<Self, CoreError> {
        if parts.is_empty() {
            return Err(CoreError::InvalidArgument(
                "A jar assembly needs at least one part".to_owned(),
            ));
        }

        let mut min_x = i32::MAX;
        let mut min_y = i32::MAX;
        let mut min_z = i32::MAX;
        let mut max_x = i32::MIN;
        let mut max_y = i32::MIN;
        let mut max_z = i32::MIN;
        let mut cell_count: i32 = 0;

        for part in &parts {
            min_x = min_x.min(part.x);
            min_y = min_y.min(part.y);
            min_z = min_z.min(part.z);
            let end_x = part
                .x
                .checked_add(part.width)
                .ok_or_else(|| CoreError::Overflow("integer overflow".to_owned()))?;
            let end_y = part
                .y
                .checked_add(part.height)
                .ok_or_else(|| CoreError::Overflow("integer overflow".to_owned()))?;
            let end_z = part
                .z
                .checked_add(part.depth)
                .ok_or_else(|| CoreError::Overflow("integer overflow".to_owned()))?;
            max_x = max_x.max(end_x);
            max_y = max_y.max(end_y);
            max_z = max_z.max(end_z);

            let part_cells = part
                .width
                .checked_mul(part.height)
                .and_then(|v| v.checked_mul(part.depth))
                .ok_or_else(|| CoreError::Overflow("integer overflow".to_owned()))?;
            cell_count = cell_count
                .checked_add(part_cells)
                .ok_or_else(|| CoreError::Overflow("integer overflow".to_owned()))?;
        }

        let bbox_w = (i64::from(max_x) - i64::from(min_x)) as u128;
        let bbox_h = (i64::from(max_y) - i64::from(min_y)) as u128;
        let bbox_d = (i64::from(max_z) - i64::from(min_z)) as u128;
        let bbox_volume = bbox_w.saturating_mul(bbox_h).saturating_mul(bbox_d);

        let capacity = usize::try_from(cell_count).unwrap_or(0);
        let mut lookup = if bbox_volume <= MAX_BITSET_CELLS {
            let words = bbox_volume.div_ceil(64) as usize;
            CellLookup::Bitset {
                bits: vec![0u64; words],
                width: bbox_w as usize,
                depth: bbox_d as usize,
            }
        } else {
            CellLookup::Sparse(HashSet::with_capacity(capacity))
        };

        let mut cells = Vec::with_capacity(capacity);
        for part in &parts {
            let end_x = part.x.wrapping_add(part.width);
            let end_y = part.y.wrapping_add(part.height);
            let end_z = part.z.wrapping_add(part.depth);
            for x in part.x..end_x {
                for y in part.y..end_y {
                    for z in part.z..end_z {
                        if !lookup.insert(min_x, min_y, min_z, x, y, z) {
                            return Err(CoreError::InvalidArgument(
                                "Jar parts cannot overlap".to_owned(),
                            ));
                        }
                        cells.push(Cell::new(x, y, z));
                    }
                }
            }
        }

        Ok(Self {
            parts,
            cells,
            lookup,
            min_x,
            min_y,
            min_z,
            max_x,
            max_y,
            max_z,
        })
    }

    /// Creates a single-cell `(0, 0, 0, 1, 1, 1)` assembly.
    ///
    /// Java: `JarAssembly.single`.
    #[must_use]
    pub fn single() -> Self {
        Self {
            parts: vec![JarPart {
                x: 0,
                y: 0,
                z: 0,
                width: 1,
                height: 1,
                depth: 1,
            }],
            cells: vec![Cell::new(0, 0, 0)],
            lookup: CellLookup::Bitset {
                bits: vec![1u64],
                width: 1,
                depth: 1,
            },
            min_x: 0,
            min_y: 0,
            min_z: 0,
            max_x: 1,
            max_y: 1,
            max_z: 1,
        }
    }

    /// Creates a flat `(0, 0, 0, width, 1, depth)` assembly.
    ///
    /// Java: `JarAssembly.rectangle`.
    pub fn rectangle(width: i32, depth: i32) -> Result<Self, CoreError> {
        Self::new(vec![JarPart::flat(0, 0, width, depth)?])
    }

    /// Creates a cuboid `(0, 0, 0, width, height, depth)` assembly.
    ///
    /// Java: `JarAssembly.cuboid`.
    pub fn cuboid(width: i32, height: i32, depth: i32) -> Result<Self, CoreError> {
        Self::new(vec![JarPart::new(0, 0, 0, width, height, depth)?])
    }

    /// Returns the parts in construction order.
    ///
    /// Java: `JarAssembly.parts`.
    #[must_use]
    pub fn parts(&self) -> &[JarPart] {
        &self.parts
    }

    /// Inclusive minimum X bound.
    ///
    /// Java: `JarAssembly.minX`.
    #[must_use]
    pub const fn min_x(&self) -> i32 {
        self.min_x
    }

    /// Inclusive minimum Y bound.
    ///
    /// Java: `JarAssembly.minY`.
    #[must_use]
    pub const fn min_y(&self) -> i32 {
        self.min_y
    }

    /// Inclusive minimum Z bound.
    ///
    /// Java: `JarAssembly.minZ`.
    #[must_use]
    pub const fn min_z(&self) -> i32 {
        self.min_z
    }

    /// Exclusive maximum X bound.
    ///
    /// Java: `JarAssembly.maxX`.
    #[must_use]
    pub const fn max_x(&self) -> i32 {
        self.max_x
    }

    /// Exclusive maximum Y bound.
    ///
    /// Java: `JarAssembly.maxY`.
    #[must_use]
    pub const fn max_y(&self) -> i32 {
        self.max_y
    }

    /// Exclusive maximum Z bound.
    ///
    /// Java: `JarAssembly.maxZ`.
    #[must_use]
    pub const fn max_z(&self) -> i32 {
        self.max_z
    }

    /// Bounding-box width (`max_x - min_x`).
    ///
    /// Java: `JarAssembly.width`.
    #[must_use]
    pub const fn width(&self) -> i32 {
        self.max_x.wrapping_sub(self.min_x)
    }

    /// Bounding-box height (`max_y - min_y`).
    ///
    /// Java: `JarAssembly.height`.
    #[must_use]
    pub const fn height(&self) -> i32 {
        self.max_y.wrapping_sub(self.min_y)
    }

    /// Bounding-box depth (`max_z - min_z`).
    ///
    /// Java: `JarAssembly.depth`.
    #[must_use]
    pub const fn depth(&self) -> i32 {
        self.max_z.wrapping_sub(self.min_z)
    }

    /// Returns the cached occupied cells in deterministic iteration order.
    ///
    /// Java: `JarAssembly.cells`.
    #[must_use]
    pub fn cells(&self) -> &[Cell] {
        &self.cells
    }

    /// Translates the assembly so its minimum corner is `(0, 0, 0)`, preserving part order.
    ///
    /// Java: `JarAssembly.normalized`.
    pub fn normalized(&self) -> Result<Self, CoreError> {
        if self.min_x == 0 && self.min_y == 0 && self.min_z == 0 {
            return Ok(self.clone());
        }
        self.translated(
            self.min_x.wrapping_neg(),
            self.min_y.wrapping_neg(),
            self.min_z.wrapping_neg(),
        )
    }

    /// Returns a new assembly with every part translated by `(dx, dy, dz)`.
    ///
    /// Java: `JarAssembly.translated`.
    pub fn translated(&self, dx: i32, dy: i32, dz: i32) -> Result<Self, CoreError> {
        if dx == 0 && dy == 0 && dz == 0 {
            return Ok(self.clone());
        }
        let shifted = self
            .parts
            .iter()
            .map(|part| part.translated(dx, dy, dz))
            .collect();
        Self::new(shifted)
    }

    /// O(1) cell membership test.
    ///
    /// Java: `JarAssembly.contains`.
    #[must_use]
    pub fn contains(&self, cell_x: i32, cell_y: i32, cell_z: i32) -> bool {
        if cell_x < self.min_x
            || cell_x >= self.max_x
            || cell_y < self.min_y
            || cell_y >= self.max_y
            || cell_z < self.min_z
            || cell_z >= self.max_z
        {
            return false;
        }
        self.lookup
            .contains(self.min_x, self.min_y, self.min_z, cell_x, cell_y, cell_z)
    }

    /// Returns the part containing `(cell_x, cell_y, cell_z)`, if any.
    ///
    /// Java: `JarAssembly.partAt`.
    #[must_use]
    pub fn part_at(&self, cell_x: i32, cell_y: i32, cell_z: i32) -> Option<JarPart> {
        if !self.contains(cell_x, cell_y, cell_z) {
            return None;
        }
        self.parts
            .iter()
            .copied()
            .find(|part| part.contains(cell_x, cell_y, cell_z))
    }

    /// Removes the first part equal to `removed` and returns the normalized remainder,
    /// or `Ok(None)` if `removed` is absent or was the only part.
    ///
    /// Java: `JarAssembly.without`.
    pub fn without(&self, removed: JarPart) -> Result<Option<Self>, CoreError> {
        let Some(pos) = self.parts.iter().position(|part| *part == removed) else {
            return Ok(None);
        };
        let mut remaining = self.parts.clone();
        remaining.remove(pos);
        if remaining.is_empty() {
            return Ok(None);
        }
        Self::new(remaining)?.normalized().map(Some)
    }
}

impl PartialEq for JarAssembly {
    fn eq(&self, other: &Self) -> bool {
        self.parts == other.parts
    }
}

impl Eq for JarAssembly {}

impl Hash for JarAssembly {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.parts.hash(state);
    }
}

impl fmt::Display for JarAssembly {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("JarAssembly[parts=[")?;
        for (i, part) in self.parts.iter().enumerate() {
            if i > 0 {
                f.write_str(", ")?;
            }
            write!(f, "{part}")?;
        }
        f.write_str("]]")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // Ported from JarAssemblyTest.java:12-24
    #[test]
    fn supports_non_rectangular_parts_and_holes() {
        let assembly = JarAssembly::new(vec![
            JarPart::flat(0, 0, 2, 1).unwrap(),
            JarPart::flat(0, 1, 1, 2).unwrap(),
            JarPart::flat(2, 2, 1, 1).unwrap(),
        ])
        .unwrap();

        assert_eq!(assembly.width(), 3);
        assert_eq!(assembly.depth(), 3);
        assert_eq!(assembly.cells().len(), 5);
        assert!(!assembly.contains(1, 0, 1));
        assert!(assembly.contains(2, 0, 2));
    }

    // Ported from JarAssemblyTest.java:26-30
    #[test]
    fn rejects_overlapping_parts() {
        let err = JarAssembly::new(vec![
            JarPart::flat(0, 0, 2, 2).unwrap(),
            JarPart::flat(1, 1, 1, 1).unwrap(),
        ])
        .unwrap_err();
        assert_eq!(
            err,
            CoreError::InvalidArgument("Jar parts cannot overlap".to_owned())
        );
    }

    // Ported from JarAssemblyTest.java:32-41
    #[test]
    fn normalization_preserves_relative_layout() {
        let normalized = JarAssembly::new(vec![
            JarPart::flat(-2, 4, 1, 1).unwrap(),
            JarPart::flat(1, 6, 2, 1).unwrap(),
        ])
        .unwrap()
        .normalized()
        .unwrap();

        assert_eq!(normalized.parts()[0], JarPart::flat(0, 0, 1, 1).unwrap());
        assert_eq!(normalized.parts()[1], JarPart::flat(3, 2, 2, 1).unwrap());
        assert_eq!(normalized.width(), 5);
        assert_eq!(normalized.depth(), 3);
    }

    // Ported from JarAssemblyTest.java:43-53
    #[test]
    fn removing_part_returns_normalized_remaining_assembly() {
        let removed = JarPart::flat(0, 0, 1, 1).unwrap();
        let assembly = JarAssembly::new(vec![
            removed,
            JarPart::flat(2, 1, 1, 2).unwrap(),
            JarPart::flat(3, 2, 1, 1).unwrap(),
        ])
        .unwrap();

        let remaining = assembly.without(removed).unwrap().unwrap();

        assert_eq!(
            remaining.parts(),
            &[
                JarPart::flat(0, 0, 1, 2).unwrap(),
                JarPart::flat(1, 1, 1, 1).unwrap(),
            ]
        );
    }

    // Ported from JarAssemblyTest.java:74-85
    #[test]
    fn supports_vertical_parts_and_open_shared_faces() {
        let assembly = JarAssembly::new(vec![
            JarPart::new(0, 0, 0, 1, 1, 1).unwrap(),
            JarPart::new(0, 1, 0, 1, 1, 1).unwrap(),
        ])
        .unwrap();

        assert_eq!(assembly.height(), 2);
        assert_eq!(assembly.cells().len(), 2);
        assert!(assembly.contains(0, 0, 0));
        assert!(assembly.contains(0, 1, 0));
        assert!(!assembly.contains(0, 2, 0));
    }

    // Ported from JarAssemblyTest.java:87-96
    #[test]
    fn normalization_preserves_vertical_offsets() {
        let normalized = JarAssembly::new(vec![
            JarPart::new(0, -2, 0, 1, 1, 1).unwrap(),
            JarPart::new(1, 1, 0, 1, 2, 1).unwrap(),
        ])
        .unwrap()
        .normalized()
        .unwrap();

        assert_eq!(
            normalized.parts()[0],
            JarPart::new(0, 0, 0, 1, 1, 1).unwrap()
        );
        assert_eq!(
            normalized.parts()[1],
            JarPart::new(1, 3, 0, 1, 2, 1).unwrap()
        );
        assert_eq!(normalized.height(), 5);
    }

    // Spec §17 #5: 4-argument JarPart constructor is (x, z, width, depth)
    #[test]
    fn quirk_jar_part_flat_arg_order_x_z_w_d() {
        let part = JarPart::flat(3, 7, 2, 5).unwrap();
        assert_eq!(part, JarPart::new(3, 0, 7, 2, 1, 5).unwrap());
        assert_eq!(
            JarPart::new(0, 0, 0, 0, 1, 1).unwrap_err(),
            CoreError::InvalidArgument("Jar part dimensions must be positive".to_owned())
        );
    }

    // Spec §17 #6: maxX/maxY/maxZ are exclusive; width = maxX - minX
    #[test]
    fn quirk_assembly_max_bounds_are_exclusive() {
        let a = JarAssembly::new(vec![JarPart::new(-2, 1, 3, 4, 2, 5).unwrap()]).unwrap();
        assert_eq!((a.min_x(), a.min_y(), a.min_z()), (-2, 1, 3));
        assert_eq!((a.max_x(), a.max_y(), a.max_z()), (2, 3, 8));
        assert_eq!((a.width(), a.height(), a.depth()), (4, 2, 5));
        assert!(a.contains(1, 2, 7));
        assert!(!a.contains(2, 2, 7));
    }

    // Spec §17 #7: JarAssembly equality is part-list equality (order-sensitive)
    #[test]
    fn quirk_assembly_equality_is_order_sensitive() {
        let a = JarAssembly::new(vec![
            JarPart::new(0, 0, 0, 1, 1, 1).unwrap(),
            JarPart::new(1, 0, 0, 1, 1, 1).unwrap(),
        ])
        .unwrap();
        let b = JarAssembly::new(vec![
            JarPart::new(1, 0, 0, 1, 1, 1).unwrap(),
            JarPart::new(0, 0, 0, 1, 1, 1).unwrap(),
        ])
        .unwrap();
        let c = JarAssembly::rectangle(2, 1).unwrap();
        assert_ne!(a, b);
        assert_ne!(a, c);
        assert_eq!(a.cells().len(), c.cells().len());
    }

    // Spec §17 #9: cells() iteration order is parts in order; X outer, Y middle, Z inner
    #[test]
    fn quirk_assembly_cells_iteration_order() {
        let a = JarAssembly::new(vec![
            JarPart::new(0, 0, 0, 2, 2, 2).unwrap(),
            JarPart::new(5, 0, 0, 1, 1, 1).unwrap(),
        ])
        .unwrap();
        assert_eq!(
            a.cells(),
            &[
                Cell::new(0, 0, 0),
                Cell::new(0, 0, 1),
                Cell::new(0, 1, 0),
                Cell::new(0, 1, 1),
                Cell::new(1, 0, 0),
                Cell::new(1, 0, 1),
                Cell::new(1, 1, 0),
                Cell::new(1, 1, 1),
                Cell::new(5, 0, 0),
            ]
        );
    }

    // Spec §17 #10: Overflow surfaces as CoreError::Overflow, not InvalidArgument
    #[test]
    fn quirk_assembly_overflow_is_overflow_error() {
        let err = JarAssembly::new(vec![JarPart::new(i32::MAX, 0, 0, 1, 1, 1).unwrap()]).unwrap_err();
        assert!(matches!(err, CoreError::Overflow(_)));

        let err2 = JarAssembly::new(vec![JarPart::new(0, 0, 0, 2000, 2000, 2000).unwrap()]).unwrap_err();
        assert!(matches!(err2, CoreError::Overflow(_)));

        let empty_err = JarAssembly::new(vec![]).unwrap_err();
        assert_eq!(
            empty_err,
            CoreError::InvalidArgument("A jar assembly needs at least one part".to_owned())
        );
    }

    // Spec §17 #11: normalized() and translated(0,0,0) are no-ops when already at origin
    #[test]
    fn quirk_assembly_normalized_and_zero_translate_noop() {
        let a = JarAssembly::single();
        assert_eq!(a.normalized().unwrap(), a);
        assert_eq!(a.translated(0, 0, 0).unwrap(), a);
    }

    #[test]
    fn sparse_fallback_works_for_huge_disjoint_bbox() {
        let a = JarAssembly::new(vec![
            JarPart::new(-100_000, -100_000, -100_000, 1, 1, 1).unwrap(),
            JarPart::new(100_000, 100_000, 100_000, 1, 1, 1).unwrap(),
        ])
        .unwrap();
        assert_eq!(a.cells().len(), 2);
        assert!(a.contains(-100_000, -100_000, -100_000));
        assert!(a.contains(100_000, 100_000, 100_000));
        assert!(!a.contains(0, 0, 0));
    }
}
