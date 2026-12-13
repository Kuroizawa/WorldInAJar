//! Exterior sampling: which interior blocks the miniature draws (spec04 §8.6 `sampleInterior`).
//!
//! The input is the jar's **snapshot** (pure data), so the whole computation needs zero host
//! calls and can be sliced across ticks by a [`SampleJob`].

use crate::assembly::{Cell, JarAssembly};
use crate::preview::fluid_mesh::{self, FluidCell, FluidMode, FluidStyle, Quad};
use crate::preview::light::LightGrid;
use crate::preview::wire::Light;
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
    /// Brightness override of the display (Plan 17); `None` = no override (`client` mode).
    pub light: Option<Light>,
    /// `0` = an ordinary block; `1..=9` = a fluid stand-in block of height `shape / 9` (plan 18,
    /// `preview.fluids.mode = "blocks"`).
    pub shape: u8,
}

impl Sample {
    /// A sample without a light value (set by the job's light stage).
    #[must_use]
    pub const fn new(local: [i32; 3], state: u16) -> Self {
        Self { local, state, light: None, shape: 0 }
    }
}

/// How the miniature is lit (`[preview.lighting]`, Plan 17).
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum LightMode {
    /// Light computed per block from the snapshot ([`LightGrid`]).
    Real,
    /// One level for every display.
    Fixed(Light),
    /// No override: the client lights every display from the light at its position (the Java
    /// behaviour; an escape hatch).
    Client,
}

/// The lighting settings of one scene.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct LightPolicy {
    /// Mode.
    pub mode: LightMode,
    /// `preview.lighting.min-block-light`: the block component is at least this (real mode).
    pub min_block: u8,
    /// Whether the world the jar stands in has sky light (not the Nether or the End): without it
    /// the sky component is 0 and only the block light (with its floor) lights the miniature.
    pub sky: bool,
}

impl Default for LightPolicy {
    fn default() -> Self {
        Self {
            mode: LightMode::Real,
            min_block: 4,
            sky: true,
        }
    }
}

impl LightPolicy {
    /// The policy of a scene from `[preview.lighting]`; `sky` = the world has sky light
    /// ([`dimension_has_sky`]).
    #[must_use]
    pub fn from_config(cfg: &crate::config::LightingConfig, sky: bool) -> Self {
        use crate::config::LightingMode as M;
        let mode = match cfg.mode {
            M::Real => LightMode::Real,
            M::Fixed => LightMode::Fixed(Light::new(cfg.fixed_block_light, cfg.fixed_sky_light)),
            M::Client => LightMode::Client,
        };
        Self {
            mode,
            min_block: cfg.min_block_light,
            sky,
        }
    }

    /// The override of a display whose computed light is `computed` (`None` = unknown: a room too
    /// large to flood fill, or no room block next to it, read as the open sky).
    #[must_use]
    pub fn finish(&self, computed: Option<Light>) -> Option<Light> {
        match self.mode {
            LightMode::Client => None,
            LightMode::Fixed(l) => Some(l),
            LightMode::Real => {
                let l = computed.unwrap_or(Light::new(0, 15));
                let l = if self.sky { l } else { Light::new(l.block, 0) };
                Some(l.with_block_floor(self.min_block))
            }
        }
    }
}

/// Whether a dimension type (`minecraft:the_nether`, ...) has sky light: every dimension except
/// the Nether and the End (custom dimensions are assumed to be overworld-like).
#[must_use]
pub fn dimension_has_sky(dimension: &str) -> bool {
    !matches!(dimension, "minecraft:the_nether" | "minecraft:the_end")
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
    /// Margin model: every block inside `[c*S, (c+1)*S)` on all three axes is room content;
    /// the barrier shell lies outside the cell box so no boundary layer is skipped.
    fn of(cell: Cell, scale: i32) -> Self {
        let lo = |c: i32| c.saturating_mul(scale);
        let hi = |c: i32| c.saturating_add(1).saturating_mul(scale);
        Self {
            x0: lo(cell.x),
            x1: hi(cell.x),
            y0: lo(cell.y),
            y1: hi(cell.y),
            z0: lo(cell.z),
            z1: hi(cell.z),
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
    maximum: usize,
    cell_idx: usize,
    range: Option<Range>,
    pos: [i32; 3],
    out: Vec<Sample>,
    done: bool,
    missing: bool,
    last_work: u32,
    snapshot_version: u64,
    assembly: JarAssembly,
    policy: LightPolicy,
    grid: Option<LightGrid>,
    lit: bool,
    /// Plan 18 §3.2: a pair is never drawn as a cut half (`preview.blocks.keep-pairs`).
    keep_pairs: bool,
    /// The pair pass ran (after sampling, before the light stage).
    paired: bool,
    /// How fluids are drawn (plan 18 §3.3).
    fluids: FluidStyle,
    /// Fluid cells met while sampling (mode `quads`).
    fluid_cells: Vec<FluidCell>,
    /// The fluid quads (final once done).
    quads: Vec<Quad>,
    /// The mesh stage ran (after the light stage).
    meshed: bool,
}

impl SampleJob {
    /// Creates a job for `assembly` at interior `scale`, keeping at most `maximum` samples.
    ///
    /// `snapshot_version` is [`Snapshot::version`] at creation; callers compare it with the
    /// snapshot's current version to know the result may be stale.
    #[must_use]
    pub fn new(assembly: &JarAssembly, scale: i32, maximum: usize, snapshot_version: u64) -> Self {
        Self::with_light(assembly, scale, maximum, snapshot_version, LightPolicy::default())
    }

    /// [`SampleJob::new`] with the lighting settings of the scene: after sampling, the job runs a
    /// light stage ([`LightGrid`] in [`LightMode::Real`]) and sets [`Sample::light`].
    #[must_use]
    pub fn with_light(
        assembly: &JarAssembly,
        scale: i32,
        maximum: usize,
        snapshot_version: u64,
        policy: LightPolicy,
    ) -> Self {
        let mut cells: Vec<Cell> = assembly.cells().to_vec();
        cells.sort_by_key(|c| (c.y, c.x, c.z));
        Self {
            cells,
            scale,
            maximum,
            cell_idx: 0,
            range: None,
            pos: [0; 3],
            out: Vec::new(),
            done: maximum == 0 || scale <= 0,
            missing: false,
            last_work: 0,
            snapshot_version,
            assembly: assembly.clone(),
            policy,
            grid: None,
            lit: false,
            keep_pairs: true,
            paired: false,
            fluids: FluidStyle::default(),
            fluid_cells: Vec::new(),
            quads: Vec::new(),
            meshed: false,
        }
    }

    /// Sets how fluids are drawn (plan 18 §3.3, `[preview.fluids]`; default: quads).
    #[must_use]
    pub const fn with_fluids(mut self, style: FluidStyle) -> Self {
        self.fluids = style;
        self
    }

    /// Sets whether a pair cut by the cap is drawn as its stand-alone state (plan 18 §3.2,
    /// `preview.blocks.keep-pairs`, default on).
    #[must_use]
    pub const fn with_pairs(mut self, keep: bool) -> Self {
        self.keep_pairs = keep;
        self
    }

    /// Whether the job has produced its final result (samples and their light).
    #[must_use]
    pub const fn is_done(&self) -> bool {
        self.done && self.lit && self.meshed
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

    /// The fluid quads (final once [`SampleJob::is_done`]).
    #[must_use]
    pub fn quads(&self) -> &[Quad] {
        &self.quads
    }

    /// Consumes the job and returns its samples and its fluid quads.
    #[must_use]
    pub fn finish_all(self) -> (Vec<Sample>, Vec<Quad>) {
        (self.out, self.quads)
    }

    /// Advances the job by at most `max_work` units (sampling, then the light stage). Returns
    /// `true` when it is done.
    pub fn step(&mut self, snapshot: &Snapshot, facts: &StateFacts, max_work: u32) -> bool {
        if self.done {
            self.last_work = 0;
        } else {
            self.sample_step(snapshot, facts, max_work);
            if !self.done {
                return false;
            }
            self.pair_pass(snapshot, facts);
            if self.last_work >= max_work {
                // The light stage starts next call (at once when it needs no flood fill).
                self.light_trivially();
                return self.is_done();
            }
        }
        if !self.lit {
            let left = max_work.saturating_sub(self.last_work).max(1);
            self.light_step(snapshot, facts, left);
            if !self.lit {
                return false;
            }
            if self.grid.is_some() {
                // A flood fill ran in this call: the mesh stage runs on the next one.
                self.last_work = max_work;
            }
        }
        if !self.meshed {
            let cost = u32::try_from(self.fluid_cells.len()).unwrap_or(u32::MAX);
            if self.last_work > 0 && self.last_work.saturating_add(cost) > max_work {
                return false; // the mesh stage runs on the next call
            }
            self.mesh_stage(snapshot, facts);
            self.last_work = self.last_work.saturating_add(cost);
        }
        self.is_done()
    }

    /// Plan 18 §3.3: the fluid quads (mode `quads`) from the fluid cells and the light of the
    /// light stage; then the cap: quads count against `max-blocks` like blocks and are kept
    /// first, the last samples make room (a pair cut by that is drawn stand-alone again).
    fn mesh_stage(&mut self, snapshot: &Snapshot, facts: &StateFacts) {
        self.meshed = true;
        if self.fluid_cells.is_empty() {
            self.grid = None;
            return;
        }
        let cells = std::mem::take(&mut self.fluid_cells);
        let policy = self.policy;
        let grid = self.grid.take();
        let quads = fluid_mesh::mesh(
            &cells,
            &|p| facts.is_occluding(snapshot.get(p)),
            &|p, kind| {
                let base = match policy.mode {
                    LightMode::Real => grid.as_ref().and_then(|g| g.light_at(p)),
                    LightMode::Fixed(_) | LightMode::Client => None,
                };
                fluid_mesh::fluid_light(policy.finish(base), kind)
            },
            &|_| true,
        );
        self.quads = quads;
        if self.out.len().saturating_add(self.quads.len()) > self.maximum {
            if self.quads.len() >= self.maximum {
                self.quads.truncate(self.maximum);
                self.out.clear();
            } else {
                self.out.truncate(self.maximum.saturating_sub(self.quads.len()));
            }
            self.pair_fix(snapshot, facts);
        }
    }

    /// Plan 18 §3.2, miniature: exposure never splits a pair (each half has a non-occluding
    /// neighbour, the other half), only the cap does. A sample whose partner exists in the
    /// snapshot (the link is mutual) but was not sampled is drawn as its stand-alone state when it
    /// has one (`chest[type=single]`, `piston[extended=false]`); a door, bed or tall-plant half
    /// stays as it is (no such state exists). A half whose partner does not exist (a lone
    /// `type=left` chest made with `/setblock`) is left as the world has it. One unit per linked
    /// sample, no host call.
    fn pair_pass(&mut self, snapshot: &Snapshot, facts: &StateFacts) {
        if self.paired {
            return;
        }
        self.paired = true;
        self.pair_fix(snapshot, facts);
    }

    /// The pair rule over the current samples (see [`Self::pair_pass`]); a state already drawn
    /// stand-alone has no link, so running it again changes nothing more.
    fn pair_fix(&mut self, snapshot: &Snapshot, facts: &StateFacts) {
        if !self.keep_pairs || facts.forms.is_empty() {
            return;
        }
        let linked: Vec<usize> = self
            .out
            .iter()
            .enumerate()
            .filter(|(_, s)| facts.forms.link(s.state).is_some())
            .map(|(i, _)| i)
            .collect();
        if linked.is_empty() {
            return;
        }
        let positions: std::collections::HashSet<[i32; 3]> =
            linked.iter().filter_map(|&i| self.out.get(i)).map(|s| s.local).collect();
        self.last_work = self.last_work.saturating_add(u32::try_from(linked.len()).unwrap_or(u32::MAX));
        for i in linked {
            let Some(sample) = self.out.get_mut(i) else {
                continue;
            };
            let Some((offset, alone)) = facts.forms.link(sample.state) else {
                continue;
            };
            let partner = crate::preview::form::add(sample.local, offset);
            if !facts.forms.mutual(offset, snapshot.get(partner)) || positions.contains(&partner) {
                continue; // no partner in the world, or the pair is whole
            }
            if let Some(alone) = alone {
                sample.state = alone;
            }
        }
    }

    /// Finishes the light stage at once when it needs no flood fill (`fixed`, `client`, nothing
    /// sampled). Returns whether the light stage is done.
    fn light_trivially(&mut self) -> bool {
        if !self.lit
            && (self.policy.mode != LightMode::Real || (self.out.is_empty() && self.fluid_cells.is_empty()))
        {
            let policy = self.policy;
            for s in &mut self.out {
                s.light = policy.finish(None);
            }
            self.lit = true;
        }
        self.lit
    }

    fn light_step(&mut self, snapshot: &Snapshot, facts: &StateFacts, max_work: u32) {
        if self.light_trivially() {
            return;
        }
        let grid = self.grid.get_or_insert_with(|| LightGrid::new(&self.assembly, self.scale));
        if !grid.step(snapshot, facts, max_work) {
            return;
        }
        let policy = self.policy;
        for s in &mut self.out {
            s.light = policy.finish(grid.face_light(s.local));
        }
        // The grid is kept for the mesh stage (the light of the fluid faces), then dropped.
        if self.fluid_cells.is_empty() {
            self.grid = None;
        }
        self.lit = true;
    }

    fn sample_step(&mut self, snapshot: &Snapshot, facts: &StateFacts, max_work: u32) {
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
                        let r = Range::of(cell, self.scale);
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
                        if !self.visits(facts, state) {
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
    }

    /// Whether a block of `state` is looked at: drawn, or a fluid the fluid mode draws.
    fn visits(&mut self, facts: &StateFacts, state: u16) -> bool {
        if self.renderable(facts, state) {
            return true;
        }
        facts.forms.fluid(state).is_some()
            && match self.fluids.mode {
                FluidMode::Quads => true,
                FluidMode::Blocks => facts.forms.fluid_only(state),
                FluidMode::Off => false,
            }
    }

    /// Notes a missing-facts state and returns whether `state` is drawn as a block (a fluid-only
    /// state never is: its model is empty).
    fn renderable(&mut self, facts: &StateFacts, state: u16) -> bool {
        if state == AIR_STATE {
            return false;
        }
        if !facts.is_preview_known(state) {
            self.missing = true;
            return false;
        }
        facts.is_renderable_exterior(state) && !facts.forms.fluid_only(state)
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
        if let Some((kind, level)) = facts.forms.fluid(state) {
            match self.fluids.mode {
                FluidMode::Quads => {
                    *work = work.saturating_add(1);
                    self.fluid_cells.push(FluidCell { pos: [x, y, z], kind, level });
                }
                FluidMode::Blocks if facts.forms.fluid_only(state) => {
                    *work = work.saturating_add(1);
                    // Surface blocks only: nothing of the same fluid above.
                    let above = snapshot.get([x, y.saturating_add(1), z]);
                    let covered = facts.forms.fluid(above).is_some_and(|(k, _)| k == kind);
                    if !covered && let Some(stand_in) = self.fluids.block(kind) {
                        let mut sample = Sample::new([x, y, z], stand_in);
                        sample.shape = fluid_mesh::surface_height(level);
                        self.out.push(sample);
                        if self.out.len() >= self.maximum {
                            self.done = true;
                        }
                    }
                    return;
                }
                FluidMode::Blocks | FluidMode::Off => {}
            }
        }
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
            self.out.push(Sample::new([x, y, z], state));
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

    fn pair_facts() -> StateFacts {
        use crate::preview::form::Form;
        let mut f = facts();
        // 10 = chest left (partner +x), 11 = chest right (partner -x), 12 = single;
        // 20 = door lower (partner +y), 21 = door upper (partner -y)
        for (st, link) in [(10, ([1, 0, 0], Some(12))), (11, ([-1, 0, 0], Some(12))), (20, ([0, 1, 0], None)), (21, ([0, -1, 0], None))] {
            f.record_preview(st, false, true);
            f.forms.record(st, Form { link: Some(link), ..Form::default() }, false);
        }
        f.record_preview(12, false, true);
        f
    }

    const WATER: u16 = 30;
    const LAVA: u16 = 31;
    const WET_SLAB: u16 = 32;
    const STAND_IN: u16 = 40;

    fn fluid_facts() -> StateFacts {
        use crate::preview::form::{FluidKind, Form};
        let mut f = facts();
        for (st, kind, only) in [(WATER, FluidKind::Water, true), (LAVA, FluidKind::Lava, true), (WET_SLAB, FluidKind::Water, false)] {
            f.record_preview(st, false, true);
            f.forms.record(st, Form { fluid: Some((kind, 0)), fluid_only: only, ..Form::default() }, false);
        }
        f.record_preview(STAND_IN, false, true);
        f
    }

    fn run_style(snap: &Snapshot, f: &StateFacts, style: FluidStyle, max: usize, policy: LightPolicy) -> (Vec<Sample>, Vec<Quad>) {
        let a = JarAssembly::single();
        let mut job = SampleJob::with_light(&a, 4, max, snap.version(), policy).with_fluids(style);
        let mut guard = 0;
        while !job.step(snap, f, 64) {
            guard += 1;
            assert!(guard < 10_000);
        }
        job.finish_all()
    }

    fn quads_style() -> FluidStyle {
        FluidStyle { mode: FluidMode::Quads, water_block: Some(STAND_IN), lava_block: None }
    }

    #[test]
    fn fluids_are_quads_not_blocks() {
        use crate::preview::fluid_mesh::QuadFace;
        // A 2x1 pool of water (one of them a waterlogged slab) on stone, a lava cell apart.
        let snap = snap_with(4, &[([0, 0, 0], STONE), ([1, 0, 0], STONE), ([3, 0, 0], STONE),
            ([0, 1, 0], WATER), ([1, 1, 0], WET_SLAB), ([3, 1, 0], LAVA)]);
        let f = fluid_facts();
        let fixed = LightPolicy { mode: LightMode::Fixed(Light::new(2, 9)), ..LightPolicy::default() };
        let (samples, quads) = run_style(&snap, &f, quads_style(), 100, fixed);
        let states: Vec<u16> = samples.iter().map(|s| s.state).collect();
        assert!(!states.contains(&WATER) && !states.contains(&LAVA), "{states:?}");
        assert!(states.contains(&WET_SLAB), "a waterlogged block keeps its display");
        let water_tops: Vec<&Quad> = quads.iter().filter(|q| q.face == QuadFace::Up && q.fluid == crate::preview::form::FluidKind::Water).collect();
        assert_eq!(water_tops.len(), 1);
        assert_eq!(water_tops[0].size, [2.0, 1.0]);
        assert!((water_tops[0].corner[1] - (1.0 + 8.0 / 9.0)).abs() < 1e-5);
        assert_eq!(water_tops[0].light, Some(Light::new(2, 9)));
        let lava: Vec<&Quad> = quads.iter().filter(|q| q.fluid == crate::preview::form::FluidKind::Lava).collect();
        assert_eq!(lava.len(), 5);
        assert!(lava.iter().all(|q| q.light == Some(Light::new(15, 9))), "lava glows");
        // The real light stage gives the quads a light as well (the open room: sky 15).
        let (_, quads) = run_style(&snap, &f, quads_style(), 100, LightPolicy::default());
        assert!(quads.iter().all(|q| q.light.is_some_and(|l| l.sky == 15)), "{quads:?}");
    }

    #[test]
    fn blocks_mode_draws_a_squashed_stand_in_at_the_surface_only() {
        let snap = snap_with(4, &[([0, 0, 0], WATER), ([0, 1, 0], WATER), ([2, 0, 0], LAVA)]);
        let f = fluid_facts();
        let style = FluidStyle { mode: FluidMode::Blocks, water_block: Some(STAND_IN), lava_block: None };
        let (samples, quads) = run_style(&snap, &f, style, 100, LightPolicy::default());
        assert!(quads.is_empty());
        assert_eq!(samples.iter().map(|s| (s.local, s.state, s.shape)).collect::<Vec<_>>(), vec![([0, 1, 0], STAND_IN, 8)]);
        // off: nothing at all
        let off = FluidStyle { mode: FluidMode::Off, ..style };
        let (samples, quads) = run_style(&snap, &f, off, 100, LightPolicy::default());
        assert!(samples.is_empty() && quads.is_empty());
    }

    #[test]
    fn quads_count_against_the_cap_and_come_first() {
        let snap = snap_with(4, &[([0, 0, 0], STONE), ([1, 0, 0], STONE), ([2, 0, 0], STONE), ([3, 3, 3], WATER)]);
        let f = fluid_facts();
        // 1 water cell in the open: 5 quads; cap 6 leaves one stone.
        let (samples, quads) = run_style(&snap, &f, quads_style(), 6, LightPolicy::default());
        assert_eq!(quads.len(), 5);
        assert_eq!(samples.len(), 1);
        let (samples, quads) = run_style(&snap, &f, quads_style(), 4, LightPolicy::default());
        assert_eq!((samples.len(), quads.len()), (0, 4));
    }

    #[test]
    fn a_whole_section_of_water_is_one_body() {
        // A uniform section of water (scale 16: the whole cell): 1 top and 4 sides of 16x16.
        let mut snap = Snapshot::new(16);
        for x in 0..16 {
            for y in 0..16 {
                for z in 0..16 {
                    snap.set([x, y, z], WATER);
                }
            }
        }
        let a = JarAssembly::single();
        let f = fluid_facts();
        let mut job = SampleJob::new(&a, 16, 4096, snap.version()).with_fluids(quads_style());
        while !job.step(&snap, &f, 256) {}
        let (samples, quads) = job.finish_all();
        assert!(samples.is_empty());
        assert_eq!(quads.len(), 5, "{quads:#?}");
        assert!(quads.iter().all(|q| q.size[0] == 16.0));
    }

    #[test]
    fn a_pair_cut_by_the_cap_is_drawn_alone() {
        let a = JarAssembly::single();
        // sampling order y, x, z: the left half (x = 1) comes first, the right half (x = 2) is cut
        let snap = snap_with(4, &[([1, 0, 1], 10), ([2, 0, 1], 11)]);
        let f = pair_facts();
        let mut job = SampleJob::new(&a, 4, 1, snap.version());
        while !job.step(&snap, &f, u32::MAX) {}
        assert_eq!(job.samples().iter().map(|s| (s.local, s.state)).collect::<Vec<_>>(), vec![([1, 0, 1], 12)]);
        // the whole pair fits: both halves keep their states
        let got = sample_interior(&snap, &a, 4, &f, 10);
        assert_eq!(got.iter().map(|s| s.state).collect::<Vec<_>>(), vec![10, 11]);
        // keep-pairs off: the cut half stays a lone left half (the behaviour before plan 18)
        let mut job = SampleJob::new(&a, 4, 1, snap.version()).with_pairs(false);
        while !job.step(&snap, &f, u32::MAX) {}
        assert_eq!(job.samples().first().map(|s| s.state), Some(10));
        // a door cut by the cap has no stand-alone state: the lower half stays as it is
        let snap = snap_with(4, &[([1, 0, 1], 20), ([1, 1, 1], 21)]);
        let mut job = SampleJob::new(&a, 4, 1, snap.version());
        while !job.step(&snap, &f, u32::MAX) {}
        assert_eq!(job.samples().first().map(|s| s.state), Some(20));
    }

    #[test]
    fn a_lone_half_without_its_partner_is_drawn_as_the_world_has_it() {
        let a = JarAssembly::single();
        let f = pair_facts();
        // left half alone, nothing at +x
        let snap = snap_with(4, &[([1, 0, 1], 10)]);
        assert_eq!(sample_interior(&snap, &a, 4, &f, 1).first().map(|s| s.state), Some(10));
        // two left halves side by side do not point at each other: no pair, no rewrite
        let snap = snap_with(4, &[([1, 0, 1], 10), ([2, 0, 1], 10)]);
        assert_eq!(sample_interior(&snap, &a, 4, &f, 1).first().map(|s| s.state), Some(10));
    }

    #[test]
    fn order_is_y_then_x_then_z_and_covers_the_full_cell_box() {
        // 1x1x1 jar at scale 4: margin shell is outside, so x, y, z all span [0, 4).
        let a = JarAssembly::single();
        let snap = snap_with(
            4,
            &[
                ([2, 1, 1], STONE),
                ([1, 1, 2], STONE),
                ([1, 0, 1], STONE),
                ([1, 1, 1], STONE),
                ([0, 1, 1], STONE), // x = 0: drawn
                ([3, 1, 1], STONE), // x = size-1: drawn
                ([1, 3, 1], STONE), // top layer y = size-1: drawn
                ([1, 1, 0], STONE), // z = 0: drawn
                ([1, 1, 3], STONE), // z = size-1: drawn
            ],
        );
        let got = sample_interior(&snap, &a, 4, &facts(), 100);
        assert_eq!(
            locals(&got),
            vec![
                [1, 0, 1],
                [0, 1, 1],
                [1, 1, 0],
                [1, 1, 1],
                [1, 1, 2],
                [1, 1, 3],
                [2, 1, 1],
                [3, 1, 1],
                [1, 3, 1],
            ]
        );
    }

    #[test]
    fn enclosed_block_is_not_emitted_but_its_shell_is() {
        // scale 8: x,y,z in [0,8). A 3x3x3 stone cube at 2..=4.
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
    fn two_cell_assembly_emits_the_interface_and_outer_blocks_in_cell_order() {
        // 2x1x1 jar at scale 4: cell 0 covers x in [0,4), cell 1 covers x in [4,8).
        let a = JarAssembly::cuboid(2, 1, 1).unwrap();
        let snap = snap_with(
            4,
            &[
                ([4, 1, 1], STONE), // first block of cell 1
                ([3, 1, 1], STONE), // last block of cell 0 (the interface is not skipped)
                ([0, 1, 1], STONE), // outer face x = 0: drawn
                ([7, 1, 1], STONE), // outer face x = sizeX-1: drawn
            ],
        );
        let got = sample_interior(&snap, &a, 4, &facts(), 100);
        assert_eq!(locals(&got), vec![[0, 1, 1], [3, 1, 1], [4, 1, 1], [7, 1, 1]]);
    }

    #[test]
    fn policy_from_config_and_dimensions() {
        use crate::config::{LightingConfig, LightingMode as M};
        let cfg = LightingConfig::default();
        assert_eq!(LightPolicy::from_config(&cfg, true), LightPolicy::default());
        let fixed = LightingConfig { mode: M::Fixed, fixed_block_light: 9, fixed_sky_light: 2, ..cfg.clone() };
        assert_eq!(LightPolicy::from_config(&fixed, false).finish(None), Some(Light::new(9, 2)));
        let client = LightingConfig { mode: M::Client, ..cfg };
        assert_eq!(LightPolicy::from_config(&client, true).finish(Some(Light::FULL)), None);
        assert!(dimension_has_sky("minecraft:overworld"));
        assert!(dimension_has_sky("custom:sky_islands"));
        assert!(!dimension_has_sky("minecraft:the_nether"));
        assert!(!dimension_has_sky("minecraft:the_end"));
    }

    /// Plan 17: the light stage sets every sample's override from the snapshot.
    #[test]
    fn samples_carry_the_light_of_their_room() {
        const TORCH: u16 = 7;
        let mut f = facts();
        f.record_preview(TORCH, false, true);
        f.record_light(TORCH, 14, 0);
        f.record_light(STONE, 0, 15);
        f.record_light(DIRT, 0, 15);
        let a = JarAssembly::single();
        // A closed stone box (walls, floor and roof are the outer layers of the room) with a torch
        // and a dirt block three blocks east of it.
        let mut blocks: Vec<([i32; 3], u16)> = Vec::new();
        for a in 0..8 {
            for b in 0..8 {
                blocks.push(([a, 7, b], STONE));
                blocks.push(([a, 0, b], STONE));
                blocks.push(([0, a, b], STONE));
                blocks.push(([7, a, b], STONE));
                blocks.push(([a, b, 0], STONE));
                blocks.push(([a, b, 7], STONE));
            }
        }
        blocks.push(([2, 1, 2], TORCH));
        blocks.push(([5, 1, 2], DIRT));
        let snap = snap_with(8, &blocks);
        let light_of = |policy: LightPolicy, p: [i32; 3]| {
            let mut job = SampleJob::with_light(&a, 8, 4096, snap.version(), policy);
            while !job.step(&snap, &f, 5) {}
            job.samples().iter().find(|s| s.local == p).and_then(|s| s.light)
        };
        let real = LightPolicy { mode: LightMode::Real, min_block: 0, sky: true };
        // the torch: its own light; the dirt: its west face is two steps from the torch.
        assert_eq!(light_of(real, [2, 1, 2]), Some(Light::new(14, 0)));
        assert_eq!(light_of(real, [5, 1, 2]), Some(Light::new(12, 0)), "its west face, two steps away");
        // the roof: its top face looks at the open sky (shell side), its bottom face at the
        // torch-lit room: the display takes the brightest of both, per component
        assert_eq!(light_of(real, [3, 7, 3]), Some(Light::new(7, 15)));
        // a corner of the box only faces the shell
        assert_eq!(light_of(real, [7, 7, 7]), Some(Light::new(0, 15)));
        let floor = LightPolicy { min_block: 4, ..real };
        assert_eq!(light_of(floor, [5, 1, 2]), Some(Light::new(12, 0)));
        assert_eq!(light_of(floor, [7, 7, 7]), Some(Light::new(4, 15)), "dark but not black");
        // Nether / End: no sky component.
        let nether = LightPolicy { sky: false, ..floor };
        assert_eq!(light_of(nether, [7, 7, 7]), Some(Light::new(4, 0)));
        // fixed and client
        let fixed = LightPolicy { mode: LightMode::Fixed(Light::new(15, 15)), ..real };
        assert_eq!(light_of(fixed, [5, 1, 2]), Some(Light::FULL));
        let client = LightPolicy { mode: LightMode::Client, ..real };
        assert_eq!(light_of(client, [5, 1, 2]), None);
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
