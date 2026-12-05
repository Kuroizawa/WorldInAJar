//! Cheap per-phase wall-clock accounting of the plugin's tick (Workflow R4 diagnostics).
//!
//! The tick loop measures every phase once per tick and feeds the durations to
//! [`PhaseTimes::record`]; `/jar selftest` prints [`PhaseTimes::report`] and resets the window.
//! Fixed-size accumulators only: no allocation after construction, no host call.

/// Accumulated nanoseconds per phase plus the whole-tick total, over a window of ticks.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PhaseTimes {
    ticks: u64,
    sum_ns: Vec<u64>,
    max_ns: Vec<u64>,
    total_sum_ns: u64,
    total_max_ns: u64,
}

impl PhaseTimes {
    /// Creates a table for `phases` phases.
    #[must_use]
    pub fn new(phases: usize) -> Self {
        Self {
            ticks: 0,
            sum_ns: vec![0; phases],
            max_ns: vec![0; phases],
            total_sum_ns: 0,
            total_max_ns: 0,
        }
    }

    /// Number of ticks recorded in the current window.
    #[must_use]
    pub const fn ticks(&self) -> u64 {
        self.ticks
    }

    /// Adds one tick: `durations_ns[i]` is the time phase `i` took, `total_ns` the whole tick.
    /// Extra or missing entries are ignored.
    pub fn record(&mut self, durations_ns: &[u64], total_ns: u64) {
        self.ticks = self.ticks.saturating_add(1);
        for ((sum, max), &d) in self.sum_ns.iter_mut().zip(self.max_ns.iter_mut()).zip(durations_ns) {
            *sum = sum.saturating_add(d);
            if d > *max {
                *max = d;
            }
        }
        self.total_sum_ns = self.total_sum_ns.saturating_add(total_ns);
        if total_ns > self.total_max_ns {
            self.total_max_ns = total_ns;
        }
    }

    /// Average microseconds of phase `index` over the window (0 for an empty window).
    #[must_use]
    pub fn avg_us(&self, index: usize) -> f64 {
        match (self.sum_ns.get(index), self.ticks) {
            (Some(&sum), ticks) if ticks > 0 => sum as f64 / ticks as f64 / 1000.0,
            _ => 0.0,
        }
    }

    /// Maximum microseconds of phase `index` over the window.
    #[must_use]
    pub fn max_us(&self, index: usize) -> f64 {
        self.max_ns.get(index).map_or(0.0, |&m| m as f64 / 1000.0)
    }

    /// Average microseconds of a whole tick.
    #[must_use]
    pub fn total_avg_us(&self) -> f64 {
        if self.ticks == 0 {
            0.0
        } else {
            self.total_sum_ns as f64 / self.ticks as f64 / 1000.0
        }
    }

    /// Maximum microseconds of a whole tick.
    #[must_use]
    pub fn total_max_us(&self) -> f64 {
        self.total_max_ns as f64 / 1000.0
    }

    /// Two log lines (average and maximum µs per phase) for `names`, and clears the window.
    pub fn take_report(&mut self, names: &[&str]) -> [String; 2] {
        let mut avg = format!("ticks={} total={:.1}", self.ticks, self.total_avg_us());
        let mut max = format!("total={:.1}", self.total_max_us());
        for (i, name) in names.iter().enumerate() {
            avg.push_str(&format!(" {name}={:.1}", self.avg_us(i)));
            max.push_str(&format!(" {name}={:.1}", self.max_us(i)));
        }
        *self = Self::new(self.sum_ns.len());
        [avg, max]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn averages_and_maxima_per_phase() {
        let mut t = PhaseTimes::new(2);
        t.record(&[1_000, 4_000], 6_000);
        t.record(&[3_000, 0], 4_000);
        assert_eq!(t.ticks(), 2);
        assert!((t.avg_us(0) - 2.0).abs() < 1e-9);
        assert!((t.avg_us(1) - 2.0).abs() < 1e-9);
        assert!((t.max_us(0) - 3.0).abs() < 1e-9);
        assert!((t.max_us(1) - 4.0).abs() < 1e-9);
        assert!((t.total_avg_us() - 5.0).abs() < 1e-9);
        assert!((t.total_max_us() - 6.0).abs() < 1e-9);
    }

    #[test]
    fn report_names_every_phase_and_resets_the_window() {
        let mut t = PhaseTimes::new(2);
        t.record(&[2_000, 500], 3_000);
        let [avg, max] = t.take_report(&["jobs", "scan"]);
        assert_eq!(avg, "ticks=1 total=3.0 jobs=2.0 scan=0.5");
        assert_eq!(max, "total=3.0 jobs=2.0 scan=0.5");
        assert_eq!(t.ticks(), 0);
        assert_eq!(t.avg_us(0), 0.0);
        assert_eq!(t.take_report(&["jobs"])[0], "ticks=0 total=0.0 jobs=0.0");
    }

    #[test]
    fn short_or_long_duration_slices_do_not_panic() {
        let mut t = PhaseTimes::new(1);
        t.record(&[], 1);
        t.record(&[5, 6, 7], 1);
        assert_eq!(t.avg_us(9), 0.0);
        assert_eq!(t.max_us(9), 0.0);
    }
}
