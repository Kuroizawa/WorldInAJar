//! Time-budget arithmetic of the interior scanner (Workflow R4): how many block reads a tick may
//! spend is derived from the remaining wall-clock budget and a measured cost per read.
//! Pure logic; the plugin supplies the clock readings.

/// Block reads of one 16x16x16 section.
pub const SECTION_READS: u32 = 4096;
/// Rows (16 reads each) of a section scanned per unit of work: 32 rows = 512 reads, about
/// 0.13 ms. A section is 256 rows, so a section is resumed over several units / ticks.
pub const ROWS_PER_UNIT: usize = 32;
/// Block reads of one unit of work.
pub const UNIT_READS: u32 = 512;
/// Initial guess of the cost of one `get_block_state_id` host call.
pub const DEFAULT_NS_PER_READ: f64 = 250.0;
/// A tick that could not afford a unit of scanning still scans one after this many such ticks.
pub const MAX_STARVED_TICKS: u32 = 8;
/// Share of the whole per-tick budget the scanner may use on its own.
pub const SCANNER_SHARE: f64 = 0.25;

/// Moving estimate of the host cost of one block read, learned from measured sections.
#[derive(Copy, Clone, Debug, PartialEq)]
pub struct ReadCost {
    ns_per_read: f64,
}

impl Default for ReadCost {
    fn default() -> Self {
        Self {
            ns_per_read: DEFAULT_NS_PER_READ,
        }
    }
}

impl ReadCost {
    /// Folds one measurement (`reads` block reads took `elapsed_ns`) into the estimate. Tiny
    /// samples are ignored: their clock overhead would dominate.
    pub fn observe(&mut self, reads: u32, elapsed_ns: u64) {
        if reads < 256 {
            return;
        }
        let sample = elapsed_ns as f64 / f64::from(reads);
        self.ns_per_read = (self.ns_per_read * 0.8 + sample * 0.2).clamp(20.0, 50_000.0);
    }

    /// Estimated nanoseconds for `reads` block reads.
    #[must_use]
    pub fn estimate_ns(&self, reads: u32) -> u64 {
        (self.ns_per_read * f64::from(reads)) as u64
    }

    /// Current estimate of nanoseconds per block read.
    #[must_use]
    pub const fn ns_per_read(&self) -> f64 {
        self.ns_per_read
    }
}

/// State of the scanner's tick when it asks whether it may start another unit of work.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct UnitRequest {
    /// Block reads of the unit ([`UNIT_READS`] for the incremental scan).
    pub unit_reads: u32,
    /// Block reads already spent this tick.
    pub reads_used: u32,
    /// Configured upper cap of reads per tick (`performance.snapshot_reads_per_tick`). The real
    /// per-tick allowance is derived from the time budget; this only limits it from above.
    pub config_cap: u32,
    /// Nanoseconds left of the shared per-tick budget.
    pub remaining_ns: u64,
    /// Nanoseconds left of the scanner's own share of the budget.
    pub share_left_ns: u64,
    /// Whether this tick already scanned a unit.
    pub scanned_this_tick: bool,
    /// Consecutive ticks that could not afford a unit.
    pub starved_ticks: u32,
}

/// Whether the scanner may start another unit: its estimated cost must fit into what is left of
/// the shared budget and of the scanner's own share (so the per-tick read count follows the time
/// budget), and the total must stay below the configured cap. A tick that scanned nothing and
/// could not afford a unit for [`MAX_STARVED_TICKS`] ticks scans one anyway (still bounded by the
/// cap), so background work cannot starve forever behind latency-sensitive phases.
#[must_use]
pub fn may_start_unit(req: &UnitRequest, cost: &ReadCost) -> bool {
    if req.reads_used.saturating_add(req.unit_reads) > req.config_cap {
        return false;
    }
    let fits = cost.estimate_ns(req.unit_reads) <= req.remaining_ns.min(req.share_left_ns);
    fits || (!req.scanned_this_tick && req.starved_ticks >= MAX_STARVED_TICKS)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cost_estimate_adapts_and_ignores_tiny_samples() {
        let mut cost = ReadCost::default();
        cost.observe(10, 1_000_000_000);
        assert_eq!(cost.ns_per_read(), DEFAULT_NS_PER_READ);
        for _ in 0..50 {
            cost.observe(4096, 4096 * 100); // 100 ns per read
        }
        assert!((cost.ns_per_read() - 100.0).abs() < 1.0);
        assert!(cost.estimate_ns(SECTION_READS) < 420_000);
        // A pathological sample cannot push the estimate out of bounds.
        cost.observe(4096, u64::MAX);
        assert!(cost.ns_per_read() <= 50_000.0);
    }

    fn req() -> UnitRequest {
        UnitRequest {
            unit_reads: SECTION_READS,
            reads_used: 0,
            config_cap: 16_384,
            remaining_ns: 2_000_000,
            share_left_ns: 1_000_000_000,
            scanned_this_tick: false,
            starved_ticks: 0,
        }
    }

    #[test]
    fn the_read_allowance_follows_the_time_budget() {
        let cost = ReadCost::default(); // 250 ns per read: a section ~ 1.02 ms
        // Plenty of time: sections are started until the shared budget is used up.
        assert!(may_start_unit(&req(), &cost));
        // Less time left than a section costs: not started (resumes next tick).
        let r = UnitRequest { remaining_ns: 600_000, ..req() };
        assert!(!may_start_unit(&r, &cost));
        // A faster host (measured 100 ns per read) fits the same time.
        let mut fast = ReadCost::default();
        for _ in 0..60 {
            fast.observe(4096, 4096 * 100);
        }
        assert!(may_start_unit(&r, &fast));
        // The scanner's own share limits it independently of the shared budget.
        let r = UnitRequest { share_left_ns: 900_000, scanned_this_tick: true, starved_ticks: 99, ..req() };
        assert!(!may_start_unit(&r, &cost));
    }

    #[test]
    fn the_configured_read_count_is_only_an_upper_cap() {
        let cost = ReadCost::default();
        let r = UnitRequest { reads_used: 4096, config_cap: 4096 + 4095, ..req() };
        assert!(!may_start_unit(&r, &cost));
        let r = UnitRequest { reads_used: 4096, config_cap: 8192, ..req() };
        assert!(may_start_unit(&r, &cost));
        // Starvation never overrides the cap.
        let r = UnitRequest { config_cap: 100, starved_ticks: 99, ..req() };
        assert!(!may_start_unit(&r, &cost));
    }

    #[test]
    fn a_starved_scanner_scans_one_unit_anyway_but_never_two() {
        let cost = ReadCost::default();
        let r = UnitRequest { remaining_ns: 100_000, starved_ticks: MAX_STARVED_TICKS, ..req() };
        assert!(may_start_unit(&r, &cost));
        let r = UnitRequest { scanned_this_tick: true, ..r };
        assert!(!may_start_unit(&r, &cost));
        let r = UnitRequest { remaining_ns: 100_000, starved_ticks: MAX_STARVED_TICKS - 1, ..req() };
        assert!(!may_start_unit(&r, &cost));
    }

    /// The scanner works in small units, so even a 2 ms budget (scanner share 25 % = 0.5 ms) is
    /// used in several resumable steps instead of one 1 ms section that would not fit.
    #[test]
    fn small_units_fill_the_scanner_share_without_exceeding_it() {
        let cost = ReadCost::default(); // 250 ns per read -> 128 us per unit
        let budget_ns: u64 = 2_000_000;
        let share_ns = (budget_ns as f64 * SCANNER_SHARE) as u64;
        let (mut used_ns, mut reads_used, mut units) = (0u64, 0u32, 0u32);
        loop {
            let r = UnitRequest {
                unit_reads: UNIT_READS,
                reads_used,
                config_cap: 16_384,
                remaining_ns: budget_ns - used_ns,
                share_left_ns: share_ns.saturating_sub(used_ns),
                scanned_this_tick: units > 0,
                starved_ticks: 0,
            };
            if !may_start_unit(&r, &cost) {
                break;
            }
            used_ns += cost.estimate_ns(UNIT_READS);
            reads_used += UNIT_READS;
            units += 1;
        }
        assert!(units >= 3, "got {units} units");
        assert!(used_ns <= share_ns);
        assert_eq!(UNIT_READS as usize, ROWS_PER_UNIT * 16);
    }
}
