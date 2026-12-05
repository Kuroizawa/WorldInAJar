//! Exterior sampling: which interior blocks the miniature draws (spec04 §8.6 `sampleInterior`).
//!
//! The input is the jar's **snapshot** (pure data), so the whole computation needs zero host
//! calls and can be sliced across ticks by a [`SampleJob`].

use crate::assembly::{Cell, JarAssembly};
use crate::snapshot::{AIR_STATE, Section, Snapshot, StateFacts, local_to_section};

/// One interior block to draw: snapshot-local position (`world - cell min`) and block state id.
///
/// Java: `PreviewService.InteriorBox` (its `sx/sy/sz` are always 1).
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
pub struct Sample {
    /// Block position relative to the cell's minimum corner, in interior block units.
    pub local: [i32; 3],
    /// Runtime block state id.
    pub state: u16,
}

/// Coordinate ranges of one assembly cell (`min` inclusive, `max` exclusive).
#[derive(Copy, Clone, Debug)]
struct Range {
    x0: i32,
    x1: i32,
    y0: i32,
    y1: i32,
    z0: i32,
    z1: i32,
}

impl Range {
    /// spec04 §8.6: `x in [max(1, ax*S), min(sizeX-1, (ax+1)*S))`, `y in [max(0, ay*S),
    /// min(sizeY-1, (ay+1)*S))`, `z` like `x`. This skips the boundary walls and the top layer of
    /// the **whole** interior box; interfaces between adjacent cells are not skipped.
    fn of(cell: Cell, scale: i32, size: [i32; 3]) -> Self {
        let lo = |c: i32| c.saturating_mul(scale);
        let hi = |c: i32| c.saturating_add(1).saturating_mul(scale);
        Self {
            x0: lo(cell.x).max(1),
            x1: hi(cell.x).min(size[0].saturating_sub(1)),
            y0: lo(cell.y).max(0),
            y1: hi(cell.y).min(size[1].saturating_sub(1)),
            z0: lo(cell.z).max(1),
            z1: hi(cell.z).min(size[2].saturating_sub(1)),
        }
    }

    const fn is_empty(&self) -> bool {
        self.x0 >= self.x1 || self.y0 >= self.y1 || self.z0 >= self.z1
    }
}

/// Incremental sampling of one jar snapshot.
///
/// Work is counted in *units*: one per visited block (or skipped run of at most 16 blocks inside
/// one section) plus one for an exposure test. [`SampleJob::step`] never exceeds
/// `max(max_work, 2)` units, so callers can slice the job by time and by count.
#[derive(Clone, Debug)]
pub struct SampleJob {
    cells: Vec<Cell>,
    scale: i32,
    size: [i32; 3],
    maximum: usize,
    cell_idx: usize,
    range: Option<Range>,
    pos: [i32; 3],
    out: Vec<Sample>,
    done: bool,
    missing: bool,
    last_work: u32,
    snapshot_version: u64,
}

impl SampleJob {
    /// Creates a job for `assembly` at interior `scale`, keeping at most `maximum` samples.
    ///
    /// `snapshot_version` is [`Snapshot::version`] at creation; callers compare it with the
    /// snapshot's current version to know the result may be stale.
    #[must_use]
    pub fn new(assembly: &JarAssembly, scale: i32, maximum: usize, snapshot_version: u64) -> Self {
        let mut cells: Vec<Cell> = assembly.cells().to_vec();
        cells.sort_by_key(|c| (c.y, c.x, c.z));
        let size = [
            assembly.width().saturating_mul(scale),
            assembly.height().saturating_mul(scale),
            assembly.depth().saturating_mul(scale),
        ];
        Self {
            cells,
            scale,
            size,
            maximum,
            cell_idx: 0,
            range: None,
            pos: [0; 3],
            out: Vec::new(),
            done: maximum == 0 || scale <= 0,
            missing: false,
            last_work: 0,
            snapshot_version,
        }
    }

    /// Whether the job has produced its final result.
    #[must_use]
    pub const fn is_done(&self) -> bool {
        self.done
    }

    /// Snapshot version the job was created for.
    #[must_use]
    pub const fn snapshot_version(&self) -> u64 {
        self.snapshot_version
    }

    /// Work units used by the last [`SampleJob::step`] call.
    #[must_use]
    pub const fn last_work(&self) -> u32 {
        self.last_work
    }

    /// Whether a non-air state without recorded preview facts was met. Its blocks were treated
    /// as invisible and non-occluding, so the caller should fill the facts and sample again.
    #[must_use]
    pub const fn missing_facts(&self) -> bool {
        self.missing
    }

    /// Samples collected so far (final once [`SampleJob::is_done`]).
    #[must_use]
    pub fn samples(&self) -> &[Sample] {
        &self.out
    }

    /// Consumes the job and returns its samples.
    #[must_use]
    pub fn finish(self) -> Vec<Sample> {
        self.out
    }

    /// Advances the job by at most `max_work` units. Returns `true` when it is done.
    pub fn step(&mut self, snapshot: &Snapshot, facts: &StateFacts, max_work: u32) -> bool {
        let mut work: u32 = 0;
        while !self.done {
            if work > 0 && work.saturating_add(2) > max_work {
                break;
            }
            let Some(r) = self.range else {
                // Enter the next assembly cell.
                match self.cells.get(self.cell_idx).copied() {
                    None => self.done = true,
                    Some(cell) => {
                        let r = Range::of(cell, self.scale, self.size);
                        work = work.saturating_add(1);
                        if r.is_empty() {
                            self.cell_idx = self.cell_idx.saturating_add(1);
                        } else {
                            self.pos = [r.x0, r.y0, r.z0];
                            self.range = Some(r);
                        }
                    }
                }
                continue;
            };
            let [x, y, z] = self.pos;
            let run_end = z.saturating_add(16).min(r.z1).min(((z >> 4).saturating_add(1)) << 4);
            work = work.saturating_add(1);

            let section = local_to_section([x, y, z]).and_then(|(key, idx)| {
                snapshot.section(key).map(|section| (section, idx))
            });
            match section {
                // Absent (all-air) section: the whole run is invisible.
                None => self.pos[2] = run_end,
                Some((section, idx)) => {
                    if let Section::Uniform(state) = section {
                        let state = *state;
                        if !self.renderable(facts, state) {
                            // Uniform section whose state is not drawn: skip the run.
                            self.pos[2] = run_end;
                        } else {
                            self.visit_block(snapshot, facts, state, x, y, z, &mut work, true);
                            self.pos[2] = z.saturating_add(1);
                        }
                    } else {
                        let state = section.get(idx);
                        self.visit_block(snapshot, facts, state, x, y, z, &mut work, false);
                        self.pos[2] = z.saturating_add(1);
                    }
                }
            }

            if self.pos[2] >= r.z1 {
                self.pos[2] = r.z0;
                self.pos[0] = self.pos[0].saturating_add(1);
                if self.pos[0] >= r.x1 {
                    self.pos[0] = r.x0;
                    self.pos[1] = self.pos[1].saturating_add(1);
                    if self.pos[1] >= r.y1 {
                        self.range = None;
                        self.cell_idx = self.cell_idx.saturating_add(1);
                    }
                }
            }
        }
        self.last_work = work;
        self.done
    }

    /// Notes a missing-facts state and returns whether `state` is drawn.
    fn renderable(&mut self, facts: &StateFacts, state: u16) -> bool {
        if state == AIR_STATE {
            return false;
        }
        if !facts.is_preview_known(state) {
            self.missing = true;
            return false;
        }
        facts.is_renderable_exterior(state)
    }

    /// Tests one block and pushes it when it is drawn and exposed.
    #[allow(clippy::too_many_arguments)]
    fn visit_block(
        &mut self,
        snapshot: &Snapshot,
        facts: &StateFacts,
        state: u16,
        x: i32,
        y: i32,
        z: i32,
        work: &mut u32,
        uniform_section: bool,
    ) {
        if !self.renderable(facts, state) {
            return;
        }
        // Inside a uniform occluding section a block away from the section faces is enclosed.
        if uniform_section
            && facts.is_occluding(state)
            && [x, y, z].iter().all(|c| (1..=14).contains(&(c & 15)))
        {
            return;
        }
        *work = work.saturating_add(1);
        if self.exposed(snapshot, facts, x, y, z) {
            self.out.push(Sample {
                local: [x, y, z],
                state,
            });
            if self.out.len() >= self.maximum {
                self.done = true;
            }
        }
    }

    /// spec04 §8.6 `exposed`: at least one of the six neighbours is not occluding; neighbours
    /// outside the snapshot read as air and therefore expose.
    fn exposed(&mut self, snapshot: &Snapshot, facts: &StateFacts, x: i32, y: i32, z: i32) -> bool {
        const DIRS: [[i32; 3]; 6] = [
            [1, 0, 0],
            [-1, 0, 0],
            [0, 1, 0],
            [0, -1, 0],
            [0, 0, 1],
            [0, 0, -1],
        ];
        for d in DIRS {
            let n = snapshot.get([
                x.saturating_add(d[0]),
                y.saturating_add(d[1]),
                z.saturating_add(d[2]),
            ]);
            if n != AIR_STATE && !facts.is_preview_known(n) {
                self.missing = true;
            }
            if !facts.is_occluding(n) {
                return true;
            }
        }
        false
    }
}

/// One-shot form of [`SampleJob`]: the samples of `snapshot` in sampling order, at most
/// `maximum` (what is dropped over the cap follows from the order: later cells, then higher `y`,
/// `x`, `z`).
#[must_use]
pub fn sample_interior(
    snapshot: &Snapshot,
    assembly: &JarAssembly,
    scale: i32,
    facts: &StateFacts,
    maximum: usize,
) -> Vec<Sample> {
    let mut job = SampleJob::new(assembly, scale, maximum, snapshot.version());
    while !job.step(snapshot, facts, u32::MAX) {}
    job.finish()
}

/// Distinct non-air block states of `snapshot` whose preview facts are not recorded yet. The
/// plugin looks each one up once (one host call per distinct state) before sampling.
#[must_use]
pub fn unknown_states(snapshot: &Snapshot, facts: &StateFacts) -> Vec<u16> {
    let mut out: Vec<u16> = Vec::new();
    for section in snapshot.sections().values() {
        match section {
            Section::Uniform(s) => out.push(*s),
            Section::Paletted { palette, .. } => out.extend_from_slice(palette),
        }
    }
    out.retain(|s| *s != AIR_STATE && !facts.is_preview_known(*s));
    out.sort_unstable();
    out.dedup();
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const STONE: u16 = 1;
    const GLASS: u16 = 2;
    const BARRIER: u16 = 3;
    const DIRT: u16 = 4;

    fn facts() -> StateFacts {
        let mut f = StateFacts::new();
        f.record_preview(STONE, true, true);
        f.record_preview(DIRT, true, true);
        f.record_preview(GLASS, false, false);
        f.record_preview(BARRIER, false, false);
        f
    }

    fn snap_with(scale: i32, blocks: &[([i32; 3], u16)]) -> Snapshot {
        let mut s = Snapshot::new(scale);
        for (p, st) in blocks {
            s.set(*p, *st);
        }
        s
    }

    fn locals(v: &[Sample]) -> Vec<[i32; 3]> {
        v.iter().map(|s| s.local).collect()
    }

    #[test]
    fn order_is_y_then_x_then_z_and_boundary_layers_are_skipped() {
        // 1x1x1 jar at scale 4: size 4, x in [1,3), y in [0,3), z in [1,3).
        let a = JarAssembly::single();
        let snap = snap_with(
            4,
            &[
                ([2, 1, 1], STONE),
                ([1, 1, 2], STONE),
                ([1, 0, 1], STONE), // y = 0 is drawn
                ([1, 1, 1], STONE),
                ([0, 1, 1], STONE), // x = 0 wall: skipped
                ([3, 1, 1], STONE), // x = size-1 wall: skipped
                ([1, 3, 1], STONE), // top layer: skipped
                ([1, 1, 0], STONE), // z = 0 wall: skipped
                ([1, 1, 3], STONE), // z = size-1 wall: skipped
            ],
        );
        let got = sample_interior(&snap, &a, 4, &facts(), 100);
        assert_eq!(
            locals(&got),
            vec![[1, 0, 1], [1, 1, 1], [1, 1, 2], [2, 1, 1]]
        );
    }

    #[test]
    fn enclosed_block_is_not_emitted_but_its_shell_is() {
        // scale 8: x,z in [1,7), y in [0,7). A 3x3x3 stone cube at 2..=4.
        let a = JarAssembly::cuboid(1, 1, 1).unwrap();
        let mut blocks = Vec::new();
        for x in 2..=4 {
            for y in 2..=4 {
                for z in 2..=4 {
                    blocks.push(([x, y, z], STONE));
                }
            }
        }
        let snap = snap_with(8, &blocks);
        let got = sample_interior(&snap, &a, 8, &facts(), 1000);
        assert_eq!(got.len(), 26);
        assert!(!locals(&got).contains(&[3, 3, 3]));
    }

    #[test]
    fn glass_barrier_and_air_are_not_drawn() {
        let a = JarAssembly::single();
        let snap = snap_with(
            4,
            &[([1, 0, 1], GLASS), ([2, 0, 1], BARRIER), ([1, 0, 2], STONE)],
        );
        let got = sample_interior(&snap, &a, 4, &facts(), 100);
        assert_eq!(locals(&got), vec![[1, 0, 2]]);
    }

    #[test]
    fn glass_does_not_occlude_so_the_block_behind_it_is_exposed() {
        let a = JarAssembly::cuboid(1, 1, 1).unwrap();
        // stone box fully surrounded by glass blocks except it is a single stone: exposed.
        let mut blocks = vec![([3, 3, 3], STONE)];
        for d in [[1, 0, 0], [-1, 0, 0], [0, 1, 0], [0, -1, 0], [0, 0, 1], [0, 0, -1]] {
            blocks.push(([3 + d[0], 3 + d[1], 3 + d[2]], GLASS));
        }
        let snap = snap_with(8, &blocks);
        let got = sample_interior(&snap, &a, 8, &facts(), 100);
        assert_eq!(locals(&got), vec![[3, 3, 3]]);
    }

    #[test]
    fn cap_keeps_the_first_blocks_in_sampling_order() {
        let a = JarAssembly::single();
        let snap = snap_with(
            4,
            &[([1, 0, 1], STONE), ([1, 1, 1], STONE), ([2, 1, 2], STONE), ([2, 2, 2], STONE)],
        );
        let got = sample_interior(&snap, &a, 4, &facts(), 3);
        assert_eq!(locals(&got), vec![[1, 0, 1], [1, 1, 1], [2, 1, 2]]);
        assert!(sample_interior(&snap, &a, 4, &facts(), 0).is_empty());
    }

    #[test]
    fn two_cell_assembly_emits_the_interface_blocks_in_cell_order() {
        // 2x1x1 jar at scale 4: size [8,4,4]; cell 0 covers x in [1,4), cell 1 x in [4,7).
        let a = JarAssembly::cuboid(2, 1, 1).unwrap();
        let snap = snap_with(
            4,
            &[
                ([4, 1, 1], STONE), // first block of cell 1
                ([3, 1, 1], STONE), // last block of cell 0 (the interface is not skipped)
                ([1, 1, 1], STONE),
                ([7, 1, 1], STONE), // outer wall x = sizeX-1: skipped
            ],
        );
        let got = sample_interior(&snap, &a, 4, &facts(), 100);
        assert_eq!(locals(&got), vec![[1, 1, 1], [3, 1, 1], [4, 1, 1]]);
    }

    #[test]
    fn stepped_job_equals_the_one_shot_result() {
        let a = JarAssembly::cuboid(2, 1, 2).unwrap();
        let mut snap = Snapshot::new(8);
        // Checker pattern of two states over the whole interior box (paletted sections).
        for x in 0..16 {
            for y in 0..8 {
                for z in 0..16 {
                    let st = if (x + y + z) % 3 == 0 { DIRT } else if (x + y + z) % 3 == 1 { STONE } else { AIR_STATE };
                    snap.set([x, y, z], st);
                }
            }
        }
        let want = sample_interior(&snap, &a, 8, &facts(), 4096);
        assert!(!want.is_empty());
        for step in [1u32, 2, 3, 7, 64, 1000] {
            let mut job = SampleJob::new(&a, 8, 4096, snap.version());
            let mut calls = 0;
            while !job.step(&snap, &facts(), step) {
                calls += 1;
                assert!(job.last_work() <= step.max(2), "step {step} used {}", job.last_work());
                assert!(calls < 1_000_000);
            }
            assert_eq!(job.samples(), want.as_slice(), "step size {step}");
            assert!(!job.missing_facts());
        }
    }

    #[test]
    fn full_snapshot_is_sliced_across_steps_without_exceeding_the_cap() {
        // A 32^3 interior (2x2x2 cells at scale 16) whose blocks alternate so most are exposed.
        let a = JarAssembly::cuboid(2, 2, 2).unwrap();
        let mut snap = Snapshot::new(16);
        for x in 0..32 {
            for y in 0..32 {
                for z in 0..32 {
                    if (x + y + z) % 2 == 0 {
                        snap.set([x, y, z], STONE);
                    }
                }
            }
        }
        let mut job = SampleJob::new(&a, 16, 2048, snap.version());
        let cap = 512u32;
        let mut steps = 0;
        while !job.step(&snap, &facts(), cap) {
            steps += 1;
            assert!(job.last_work() <= cap);
        }
        assert!(steps > 3, "expected several steps, got {steps}");
        assert_eq!(job.samples().len(), 2048, "the cap of 2048 samples is reached");
    }

    #[test]
    fn empty_and_uniform_non_renderable_sections_are_skipped_cheaply() {
        let a = JarAssembly::cuboid(2, 2, 2).unwrap();
        let snap = Snapshot::new(16);
        let mut job = SampleJob::new(&a, 16, 2048, 0);
        assert!(job.step(&snap, &facts(), 100_000));
        assert!(job.samples().is_empty());
        // 8 cells x (14 y-rows x 15 x-columns) at most, a handful of units each.
        assert!(job.last_work() < 8 * 15 * 16 * 2, "work {}", job.last_work());

        // A uniform glass section is skipped as a run, not block by block.
        let mut glass = Snapshot::new(16);
        let mut states = [GLASS; 4096];
        states[0] = GLASS;
        glass.replace_section([0, 0, 0], &states);
        let mut job = SampleJob::new(&JarAssembly::single(), 16, 2048, 0);
        assert!(job.step(&glass, &facts(), 100_000));
        assert!(job.samples().is_empty());
        assert!(job.last_work() < 16 * 16 * 2);
    }

    #[test]
    fn unknown_facts_are_reported_not_guessed() {
        let a = JarAssembly::single();
        let snap = snap_with(4, &[([1, 0, 1], 77)]);
        let mut job = SampleJob::new(&a, 4, 100, snap.version());
        assert!(job.step(&snap, &facts(), u32::MAX));
        assert!(job.missing_facts());
        assert!(job.samples().is_empty());
        assert_eq!(unknown_states(&snap, &facts()), vec![77]);
        let mut known = facts();
        known.record_preview(77, true, true);
        assert!(unknown_states(&snap, &known).is_empty());
    }

    #[test]
    fn an_all_air_snapshot_costs_no_unknown_lookups() {
        assert!(unknown_states(&Snapshot::new(4), &StateFacts::new()).is_empty());
    }
}
