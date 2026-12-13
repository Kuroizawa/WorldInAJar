//! Light of the exterior miniature, computed from the jar's **snapshot** (Plan 17 phase 2).
//!
//! Every miniature block display carries a brightness override (`wire::Light`): without one the
//! client lights the whole miniature from the light at the display entities' shared position, so
//! one block there (or a roof, or night) turns it black. The override is computed here, from the
//! same snapshot the miniature is drawn from, so it needs no host call per block, works while the
//! interior chunks are unloaded and gives the same answer whether they are loaded or not (no
//! flicker between the two states).
//!
//! The model follows the vanilla light rules on the per-state facts the host reports
//! (`block-state.luminance`, `block-state.opacity`):
//!
//! * **block light**: an emitter has its luminance; a neighbour gets `level - max(1, opacity)`;
//! * **sky light**: enters every column at the top of the room at 15 (the shell cap is barrier,
//!   which lets sky light through, and the interior world is open to the sky above it), stays 15
//!   straight down through blocks of opacity 0, is reduced by the opacity of a block it enters,
//!   and spreads sideways (and down from below 15) like block light.
//!
//! The domain is the room: the union of the assembly's cells (`cell * S .. (cell + 1) * S` in
//! snapshot-local coordinates). Around it lies the barrier shell (light opacity 0) in a void world
//! under the open sky, so every position outside the room reads as sky 15, block 0
//! ([`OUTSIDE`]): sky light also enters the room through its walls and floor, like daylight
//! through the glass of a jar, and the faces of blocks on the edge of the room are lit from the
//! shell side.
//!
//! [`LightGrid`] is a resumable job: [`LightGrid::step`] never exceeds its unit budget, so the
//! caller slices it across ticks like the sampling job. Domains larger than
//! [`MAX_LIGHT_VOLUME`] are not flood filled (memory); they fall back to the open-sky value
//! ([`LightGrid::is_capped`]).

use std::collections::VecDeque;

use crate::assembly::JarAssembly;
use crate::preview::wire::Light;
use crate::snapshot::{BitVec, Snapshot, StateFacts};

/// Largest room volume (blocks) that is flood filled: 2 MiB of light plus 2 MiB of facts at the
/// cap. Scale 8 up to 9x9x9 jars, scale 32 up to 4x4x4 and scale 128 single jars fit.
pub const MAX_LIGHT_VOLUME: usize = 1 << 21;

/// Light of every position outside the room (the shell and the void around it).
pub const OUTSIDE: Light = Light { block: 0, sky: 15 };

const DIRS: [[i32; 3]; 6] = [[1, 0, 0], [-1, 0, 0], [0, 1, 0], [0, -1, 0], [0, 0, 1], [0, 0, -1]];

/// Stage of a [`LightGrid`].
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
enum Stage {
    /// Reading opacity / luminance of every room block from the snapshot.
    Facts,
    /// Sky light entering through the walls and the floor.
    Walls,
    /// Straight-down sky columns.
    Sky,
    /// Breadth-first spread of block light, then of sky light.
    Spread,
    /// Finished.
    Done,
}

/// The light of one room, computed incrementally.
#[derive(Clone, Debug)]
pub struct LightGrid {
    /// Local coordinate of the bounding box minimum.
    min: [i32; 3],
    /// Bounding box size.
    dims: [usize; 3],
    /// Cells of the room (`false` = shell / not part of the assembly).
    domain: BitVec,
    /// Per block: `luminance | opacity << 4`.
    facts: Vec<u8>,
    /// Per block: [`Light::to_byte`].
    light: Vec<u8>,
    stage: Stage,
    cursor: usize,
    block_queue: VecDeque<u32>,
    sky_queue: VecDeque<u32>,
    capped: bool,
}

impl LightGrid {
    /// A job for the room of `assembly` at interior scale `scale`.
    #[must_use]
    pub fn new(assembly: &JarAssembly, scale: i32) -> Self {
        let s = scale.max(1);
        let min = [
            assembly.min_x().saturating_mul(s),
            assembly.min_y().saturating_mul(s),
            assembly.min_z().saturating_mul(s),
        ];
        let size = |a: i32| usize::try_from(a.saturating_mul(s)).unwrap_or(0);
        let dims = [size(assembly.width()), size(assembly.height()), size(assembly.depth())];
        let volume = dims[0].saturating_mul(dims[1]).saturating_mul(dims[2]);
        let capped = volume == 0 || volume > MAX_LIGHT_VOLUME;
        let mut grid = Self {
            min,
            dims,
            domain: BitVec::new(),
            facts: Vec::new(),
            light: Vec::new(),
            stage: if capped { Stage::Done } else { Stage::Facts },
            cursor: 0,
            block_queue: VecDeque::new(),
            sky_queue: VecDeque::new(),
            capped,
        };
        if capped {
            return grid;
        }
        grid.facts = vec![0; volume];
        grid.light = vec![0; volume];
        for c in assembly.cells() {
            let lo = [c.x.saturating_mul(s), c.y.saturating_mul(s), c.z.saturating_mul(s)];
            for y in 0..s {
                for z in 0..s {
                    for x in 0..s {
                        let l = [lo[0].saturating_add(x), lo[1].saturating_add(y), lo[2].saturating_add(z)];
                        if let Some(i) = grid.index(l) {
                            grid.domain.set(i, true);
                        }
                    }
                }
            }
        }
        grid
    }

    /// Whether the room was too large to flood fill (every query then returns `None`).
    #[must_use]
    pub const fn is_capped(&self) -> bool {
        self.capped
    }

    /// Whether the light is final.
    #[must_use]
    pub fn is_done(&self) -> bool {
        self.stage == Stage::Done
    }

    fn index(&self, l: [i32; 3]) -> Option<usize> {
        let rel = |i: usize| -> Option<usize> {
            let v = l.get(i)?.checked_sub(*self.min.get(i)?)?;
            let v = usize::try_from(v).ok()?;
            (v < *self.dims.get(i)?).then_some(v)
        };
        let (x, y, z) = (rel(0)?, rel(1)?, rel(2)?);
        let [w, _, d] = self.dims;
        y.checked_mul(d)?.checked_add(z)?.checked_mul(w)?.checked_add(x)
    }

    fn coords(&self, i: usize) -> [i32; 3] {
        let [w, _, d] = self.dims;
        let w = w.max(1);
        let d = d.max(1);
        let x = i % w;
        let z = (i / w) % d;
        let y = i / w / d;
        let c = |v: usize, m: i32| m.saturating_add(i32::try_from(v).unwrap_or(i32::MAX));
        [c(x, self.min[0]), c(y, self.min[1]), c(z, self.min[2])]
    }

    fn in_domain(&self, i: usize) -> bool {
        self.domain.get(i)
    }

    fn opacity_at(&self, i: usize) -> u8 {
        self.facts.get(i).map_or(15, |f| f >> 4)
    }

    /// Light of the room block at snapshot-local `l` (`None` outside the room, or capped).
    #[must_use]
    pub fn light_at(&self, l: [i32; 3]) -> Option<Light> {
        let i = self.index(l)?;
        if !self.in_domain(i) {
            return None;
        }
        self.light.get(i).map(|b| Light::from_byte(*b))
    }

    /// Whether the room block at `l` is light-opaque (opacity 15).
    #[must_use]
    pub fn is_opaque(&self, l: [i32; 3]) -> bool {
        self.index(l).is_some_and(|i| self.in_domain(i) && self.opacity_at(i) >= 15)
    }

    /// The light a drawn block at `l` shows: the brightest of its own position (when it is not
    /// opaque: torches, slabs, glass panes) and of its non-opaque neighbours (the faces a viewer
    /// can see; a neighbour outside the room is [`OUTSIDE`]), per component, like the client
    /// lights a block face from the block in front of it. `None` when every neighbour is opaque
    /// (a fully enclosed block, never drawn) or the room is capped.
    #[must_use]
    pub fn face_light(&self, l: [i32; 3]) -> Option<Light> {
        if self.capped {
            return None;
        }
        let mut best: Option<Light> = None;
        let mut consider = |p: [i32; 3]| {
            let v = match self.index(p) {
                Some(i) if self.in_domain(i) => {
                    if self.opacity_at(i) >= 15 {
                        return;
                    }
                    match self.light.get(i) {
                        Some(b) => Light::from_byte(*b),
                        None => return,
                    }
                }
                _ => OUTSIDE,
            };
            best = Some(best.map_or(v, |o| o.max(v)));
        };
        consider(l);
        for d in DIRS {
            consider([l[0].saturating_add(d[0]), l[1].saturating_add(d[1]), l[2].saturating_add(d[2])]);
        }
        best
    }

    /// Advances the job by at most `max_units` units (one unit per block read, column step or
    /// queue entry). Returns `true` when the light is final.
    pub fn step(&mut self, snapshot: &Snapshot, facts: &StateFacts, max_units: u32) -> bool {
        let mut left = max_units.max(1);
        while left > 0 {
            match self.stage {
                Stage::Done => break,
                Stage::Facts => {
                    let total = self.facts.len();
                    while left > 0 && self.cursor < total {
                        let i = self.cursor;
                        self.cursor += 1;
                        left -= 1;
                        if !self.in_domain(i) {
                            continue;
                        }
                        let state = snapshot.get(self.coords(i));
                        let lum = facts.luminance(state);
                        let op = facts.opacity(state);
                        if let Some(slot) = self.facts.get_mut(i) {
                            *slot = lum | (op << 4);
                        }
                        if lum > 0 {
                            if let Some(slot) = self.light.get_mut(i) {
                                *slot = (*slot & 0xF0) | lum;
                            }
                            if let Ok(q) = u32::try_from(i) {
                                self.block_queue.push_back(q);
                            }
                        }
                    }
                    if self.cursor >= total {
                        self.cursor = 0;
                        self.stage = Stage::Walls;
                    }
                }
                Stage::Walls => {
                    let total = self.facts.len();
                    while left > 0 && self.cursor < total {
                        let i = self.cursor;
                        self.cursor += 1;
                        left -= 1;
                        self.seed_wall(i);
                    }
                    if self.cursor >= total {
                        self.cursor = 0;
                        self.stage = Stage::Sky;
                    }
                }
                Stage::Sky => {
                    let [w, h, d] = self.dims;
                    let columns = w.saturating_mul(d);
                    while left > 0 && self.cursor < columns {
                        let (x, z) = (self.cursor % w.max(1), self.cursor / w.max(1));
                        self.cursor += 1;
                        left = left.saturating_sub(1);
                        let mut level: u8 = 15;
                        for yy in (0..h).rev() {
                            let i = yy.saturating_mul(d).saturating_add(z).saturating_mul(w).saturating_add(x);
                            if !self.in_domain(i) {
                                continue; // the shell / no cell: sky passes on
                            }
                            let op = self.opacity_at(i);
                            if !(level == 15 && op == 0) {
                                level = level.saturating_sub(op.max(1));
                            }
                            if level == 0 {
                                break;
                            }
                            if level > self.level(i, true) {
                                if let Some(slot) = self.light.get_mut(i) {
                                    *slot = (*slot & 0x0F) | (level << 4);
                                }
                                if let Ok(q) = u32::try_from(i) {
                                    self.sky_queue.push_back(q);
                                }
                            }
                        }
                    }
                    if self.cursor >= columns {
                        self.cursor = 0;
                        self.stage = Stage::Spread;
                    }
                }
                Stage::Spread => {
                    let (sky, next) = if let Some(n) = self.block_queue.pop_front() {
                        (false, n)
                    } else if let Some(n) = self.sky_queue.pop_front() {
                        (true, n)
                    } else {
                        self.block_queue = VecDeque::new();
                        self.sky_queue = VecDeque::new();
                        self.stage = Stage::Done;
                        break;
                    };
                    left -= 1;
                    self.spread_from(usize::try_from(next).unwrap_or(usize::MAX), sky);
                }
            }
        }
        self.is_done()
    }

    /// Sky light entering through the walls and the floor: a room block next to a position
    /// outside the room (sideways or below) gets `15 - max(1, opacity)`. The top is the sky
    /// column stage.
    fn seed_wall(&mut self, i: usize) {
        if !self.in_domain(i) {
            return;
        }
        let here = self.coords(i);
        let open = DIRS.iter().filter(|d| d[1] != 1).any(|d| {
            let n = [here[0].saturating_add(d[0]), here[1].saturating_add(d[1]), here[2].saturating_add(d[2])];
            self.index(n).is_none_or(|j| !self.in_domain(j))
        });
        if !open {
            return;
        }
        let new = OUTSIDE.sky.saturating_sub(self.opacity_at(i).max(1));
        if new > self.level(i, true) {
            if let Some(slot) = self.light.get_mut(i) {
                *slot = (*slot & 0x0F) | (new << 4);
            }
            if let Ok(q) = u32::try_from(i) {
                self.sky_queue.push_back(q);
            }
        }
    }

    fn level(&self, i: usize, sky: bool) -> u8 {
        let b = self.light.get(i).copied().unwrap_or(0);
        if sky { b >> 4 } else { b & 15 }
    }

    fn spread_from(&mut self, i: usize, sky: bool) {
        let level = self.level(i, sky);
        if level <= 1 {
            return;
        }
        let here = self.coords(i);
        for d in DIRS {
            let n = [here[0].saturating_add(d[0]), here[1].saturating_add(d[1]), here[2].saturating_add(d[2])];
            let Some(j) = self.index(n) else { continue };
            if !self.in_domain(j) {
                continue;
            }
            let op = self.opacity_at(j);
            let new = if sky && level == 15 && d[1] == -1 && op == 0 {
                15
            } else {
                level.saturating_sub(op.max(1))
            };
            if new <= self.level(j, sky) {
                continue;
            }
            if let Some(slot) = self.light.get_mut(j) {
                *slot = if sky { (*slot & 0x0F) | (new << 4) } else { (*slot & 0xF0) | new };
            }
            if let Ok(q) = u32::try_from(j) {
                if sky {
                    self.sky_queue.push_back(q);
                } else {
                    self.block_queue.push_back(q);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::assembly::{JarAssembly, JarPart};

    const STONE: u16 = 1;
    const TORCH: u16 = 2;
    const GLASS: u16 = 3;
    const WATER: u16 = 4;
    const GLOWSTONE: u16 = 5;

    fn facts() -> StateFacts {
        let mut f = StateFacts::new();
        f.record_light(STONE, 0, 15);
        f.record_light(TORCH, 14, 0);
        f.record_light(GLASS, 0, 0);
        f.record_light(WATER, 0, 1);
        f.record_light(GLOWSTONE, 15, 15);
        f
    }

    fn single() -> JarAssembly {
        JarAssembly::single()
    }

    fn run(grid: &mut LightGrid, snap: &Snapshot, f: &StateFacts) {
        let mut guard = 0;
        while !grid.step(snap, f, 7) {
            guard += 1;
            assert!(guard < 1_000_000, "the job ends");
        }
    }

    fn snap(scale: i32, blocks: &[([i32; 3], u16)]) -> Snapshot {
        let mut s = Snapshot::new(scale);
        for (p, st) in blocks {
            s.set(*p, *st);
        }
        s
    }

    #[test]
    fn open_room_is_sky_lit_everywhere() {
        let f = facts();
        let s = snap(8, &[]);
        let mut g = LightGrid::new(&single(), 8);
        run(&mut g, &s, &f);
        for p in [[0, 0, 0], [7, 7, 7], [3, 0, 5]] {
            assert_eq!(g.light_at(p), Some(Light::new(0, 15)), "{p:?}");
        }
        assert_eq!(g.light_at([8, 0, 0]), None, "outside the room");
        assert_eq!(g.light_at([-1, 0, 0]), None);
    }

    /// Stone walls on x = 0 / 7 and z = 0 / 7 and a stone floor at y 0 (the jar's own walls let
    /// the sky in).
    fn walled(mut blocks: Vec<([i32; 3], u16)>) -> Vec<([i32; 3], u16)> {
        for a in 0..8 {
            for y in 0..8 {
                blocks.push(([0, y, a], STONE));
                blocks.push(([7, y, a], STONE));
                blocks.push(([a, y, 0], STONE));
                blocks.push(([a, y, 7], STONE));
            }
            for b in 0..8 {
                blocks.push(([a, 0, b], STONE));
            }
        }
        blocks
    }

    #[test]
    fn the_jar_walls_let_the_sky_in() {
        let f = facts();
        // A stone roof over the whole room at y 4: the sky still enters through the walls.
        let mut blocks = Vec::new();
        for x in 0..8 {
            for z in 0..8 {
                blocks.push(([x, 4, z], STONE));
            }
        }
        let s = snap(8, &blocks);
        let mut g = LightGrid::new(&single(), 8);
        run(&mut g, &s, &f);
        assert_eq!(g.light_at([0, 2, 3]).map(|l| l.sky), Some(14), "next to the wall");
        assert_eq!(g.light_at([3, 3, 3]).map(|l| l.sky), Some(11), "three steps from the walls and the floor");
        // the bottom face of a block on the floor looks into the shell: open sky
        assert_eq!(g.face_light([3, 4, 3]).map(|l| l.sky), Some(15), "the roof's top face");
    }

    #[test]
    fn a_roof_shades_the_room_below_and_sky_creeps_in_from_the_side() {
        let f = facts();
        // Inside stone walls: a stone roof over x 1..=4 at y 6; columns x 5, 6 stay open.
        let mut blocks = Vec::new();
        for x in 1..5 {
            for z in 1..7 {
                blocks.push(([x, 6, z], STONE));
            }
        }
        let blocks = walled(blocks);
        let s = snap(8, &blocks);
        let mut g = LightGrid::new(&single(), 8);
        run(&mut g, &s, &f);
        assert_eq!(g.light_at([5, 1, 3]).map(|l| l.sky), Some(15), "open column");
        assert_eq!(g.light_at([4, 1, 3]).map(|l| l.sky), Some(14), "one step from the open column");
        assert_eq!(g.light_at([1, 1, 3]).map(|l| l.sky), Some(11), "four steps from the open column");
        assert_eq!(g.light_at([3, 6, 3]).map(|l| l.sky), Some(0), "inside the stone");
        assert_eq!(g.light_at([3, 7, 3]).map(|l| l.sky), Some(15), "on the roof");
    }

    #[test]
    fn a_torch_lights_a_closed_room_and_walls_stop_it() {
        let f = facts();
        // Closed box: stone walls, floor and roof (y 6), an inner stone wall at x 4.
        let mut blocks = Vec::new();
        for x in 0..8 {
            for z in 0..8 {
                blocks.push(([x, 6, z], STONE));
            }
        }
        for y in 0..6 {
            for z in 0..8 {
                blocks.push(([4, y, z], STONE));
            }
        }
        let mut blocks = walled(blocks);
        blocks.push(([1, 1, 1], TORCH));
        let s = snap(8, &blocks);
        let mut g = LightGrid::new(&single(), 8);
        run(&mut g, &s, &f);
        assert_eq!(g.light_at([1, 1, 1]), Some(Light::new(14, 0)));
        assert_eq!(g.light_at([2, 1, 1]), Some(Light::new(13, 0)));
        assert_eq!(g.light_at([3, 1, 3]).map(|l| l.block), Some(10), "Manhattan distance 4");
        assert_eq!(g.light_at([5, 1, 1]), Some(Light::new(0, 0)), "behind the wall, closed in");
        // The inner wall's face towards the torch is lit, the far side is not.
        assert_eq!(g.face_light([4, 1, 1]).map(|l| l.block), Some(12));
        assert_eq!(g.light_at([6, 3, 6]).map(|l| l.block), Some(0));
    }

    #[test]
    fn opaque_emitters_and_partial_opacity() {
        let f = facts();
        let mut blocks = vec![([2, 2, 2], GLOWSTONE)];
        // Water column under the open sky: sky drops by one per block entered.
        for y in 0..8 {
            blocks.push(([5, y, 5], WATER));
        }
        // Glass passes sky straight down.
        blocks.push(([0, 7, 0], GLASS));
        let s = snap(8, &blocks);
        let mut g = LightGrid::new(&single(), 8);
        run(&mut g, &s, &f);
        assert_eq!(g.light_at([2, 2, 2]).map(|l| l.block), Some(15));
        assert_eq!(g.light_at([3, 2, 2]).map(|l| l.block), Some(14));
        assert_eq!(g.light_at([5, 7, 5]).map(|l| l.sky), Some(14), "entering water");
        assert_eq!(g.light_at([5, 3, 5]).map(|l| l.sky), Some(14), "lit from the open sides");
        assert_eq!(g.light_at([0, 0, 0]).map(|l| l.sky), Some(15), "under glass");
        assert!(g.is_opaque([2, 2, 2]));
        assert!(!g.is_opaque([5, 3, 5]));
    }

    #[test]
    fn combined_jars_light_across_their_joint_and_ignore_cells_not_in_the_assembly() {
        let f = facts();
        // An L: cells (0,0,0), (1,0,0), (1,1,0); cell (0,0,0) is a closed stone box except
        // towards cell (1,0,0) (x = 7 stays open).
        let a = JarAssembly::new(vec![
            JarPart::new(0, 0, 0, 1, 1, 1).unwrap(),
            JarPart::new(1, 0, 0, 1, 2, 1).unwrap(),
        ])
        .unwrap();
        let mut blocks = Vec::new();
        for a in 0..8 {
            for b in 0..8 {
                blocks.push(([a, 7, b], STONE));
                blocks.push(([0, a, b], STONE));
                blocks.push(([a, b, 0], STONE));
                blocks.push(([a, b, 7], STONE));
                blocks.push(([a, 0, b], STONE));
            }
        }
        let s = snap(8, &blocks);
        let mut g = LightGrid::new(&a, 8);
        run(&mut g, &s, &f);
        assert_eq!(g.light_at([0, 8, 0]), None, "cell (0,1,0) is not part of the jar");
        assert_eq!(g.light_at([12, 0, 4]).map(|l| l.sky), Some(15), "the open half");
        assert_eq!(g.light_at([6, 3, 4]).map(|l| l.sky), Some(13), "through the joint, under the roof");
        assert_eq!(g.light_at([2, 3, 4]).map(|l| l.sky), Some(9));
        assert_eq!(g.light_at([12, 15, 4]).map(|l| l.sky), Some(15), "the upper cell");
    }

    #[test]
    fn too_large_rooms_are_not_flood_filled() {
        let g = LightGrid::new(&single(), 256);
        assert!(g.is_capped());
        assert!(g.is_done());
        assert_eq!(g.light_at([0, 0, 0]), None);
        assert_eq!(g.face_light([0, 0, 0]), None);
    }

    #[test]
    fn the_step_budget_is_respected_and_the_result_does_not_depend_on_it() {
        let f = facts();
        let s = snap(8, &[([3, 3, 3], TORCH), ([1, 5, 1], STONE)]);
        let mut a = LightGrid::new(&single(), 8);
        run(&mut a, &s, &f);
        let mut b = LightGrid::new(&single(), 8);
        while !b.step(&s, &f, u32::MAX) {}
        for y in 0..8 {
            for z in 0..8 {
                for x in 0..8 {
                    assert_eq!(a.light_at([x, y, z]), b.light_at([x, y, z]));
                }
            }
        }
    }
}
