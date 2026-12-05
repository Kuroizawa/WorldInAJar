//! Last-holder tracking state machine (plan 12 A, spec02 §5.4 `scanHolders`).
//!
//! Java scanned every online inventory every 100 ticks and kept `jar -> (player, since)` in
//! memory. Here the existing round-robin carrier scan visits one player at a time, so possession
//! is measured in **ticks between observations**: a jar counts as continuously held when it was
//! present at every visit of its holder, and every visit adds the ticks since the previous one.
//! The state is memory-only exactly like Java's (it does not survive a restart or a plugin
//! reload; the persisted last holder does).

use std::collections::HashMap;

use crate::ids::{JarId, PlayerId};

/// Ticks per minute of game time.
pub const TICKS_PER_MINUTE: f64 = 1200.0;

/// Converts `jar.last-holder-minutes` (fractional allowed) to a threshold in ticks (`>= 1`).
///
/// A non-finite or non-positive value falls back to one tick so a broken config can never make
/// the threshold unreachable.
#[must_use]
pub fn hold_threshold_ticks(minutes: f64) -> u64 {
    if !minutes.is_finite() || minutes <= 0.0 {
        return 1;
    }
    let ticks = (minutes * TICKS_PER_MINUTE).round();
    if ticks >= u64::MAX as f64 {
        return u64::MAX;
    }
    (ticks as u64).max(1)
}

/// A holder that has held a jar for the whole threshold and should be recorded as its last
/// holder (the caller skips it when the repository already says so, like Java).
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct Promote {
    /// The jar.
    pub jar: JarId,
    /// The player who held it.
    pub player: PlayerId,
    /// Ticks held so far.
    pub held_ticks: u64,
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
struct Holding {
    player: PlayerId,
    held: u64,
    last_observed: u64,
}

/// `Map<jar, Holding>` of Java's `JarBackService.holdings`.
#[derive(Clone, Debug, Default)]
pub struct HolderTracker {
    holdings: HashMap<JarId, Holding>,
}

impl HolderTracker {
    /// An empty tracker.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// `player` has `jar` in the inventory at plugin tick `now_tick`.
    ///
    /// * No holding, or one by another player: a new timer starts at `now_tick` (never promotes
    ///   in the same call, like Java's `continue`).
    /// * Held by the same player: the ticks since the previous observation are added; the
    ///   result is a [`Promote`] once the total reaches `threshold_ticks`. The threshold is a
    ///   parameter so a config change takes effect at the next visit without resetting timers.
    pub fn observe(
        &mut self,
        player: PlayerId,
        jar: JarId,
        now_tick: u64,
        threshold_ticks: u64,
    ) -> Option<Promote> {
        match self.holdings.get_mut(&jar) {
            Some(h) if h.player == player => {
                h.held = h.held.saturating_add(now_tick.saturating_sub(h.last_observed));
                h.last_observed = now_tick;
                (h.held >= threshold_ticks).then_some(Promote {
                    jar,
                    player,
                    held_ticks: h.held,
                })
            }
            _ => {
                self.holdings.insert(
                    jar,
                    Holding {
                        player,
                        held: 0,
                        last_observed: now_tick,
                    },
                );
                None
            }
        }
    }

    /// `player` was visited and `jar` is not in the inventory: that player's timer for it ends
    /// (a timer of another player is untouched).
    pub fn missing(&mut self, player: PlayerId, jar: JarId) {
        if self.holdings.get(&jar).is_some_and(|h| h.player == player) {
            self.holdings.remove(&jar);
        }
    }

    /// One whole visit of `player`: every jar of `present` is observed, every other timer of the
    /// player ends. Returns the promotions in the order of `present`.
    pub fn visit(
        &mut self,
        player: PlayerId,
        present: &[JarId],
        now_tick: u64,
        threshold_ticks: u64,
    ) -> Vec<Promote> {
        let mut out = Vec::new();
        for &jar in present {
            if let Some(p) = self.observe(player, jar, now_tick, threshold_ticks) {
                out.push(p);
            }
        }
        if !self.holdings.is_empty() {
            self.holdings
                .retain(|jar, h| h.player != player || present.contains(jar));
        }
        out
    }

    /// The player left (or died): every timer of theirs ends (Java: not seen in the next scan).
    pub fn forget_player(&mut self, player: PlayerId) {
        if !self.holdings.is_empty() {
            self.holdings.retain(|_, h| h.player != player);
        }
    }

    /// Drops every timer (`stop()` in Java).
    pub fn clear(&mut self) {
        self.holdings.clear();
    }

    /// Number of running timers.
    #[must_use]
    pub fn len(&self) -> usize {
        self.holdings.len()
    }

    /// Whether no timer runs (the idle state: a visit of a player without jars does no work).
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.holdings.is_empty()
    }

    /// The player whose timer runs for `jar`.
    #[must_use]
    pub fn holder_of(&self, jar: JarId) -> Option<PlayerId> {
        self.holdings.get(&jar).map(|h| h.player)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn jar(n: u128) -> JarId {
        JarId::from_u128(n)
    }
    fn pl(n: u128) -> PlayerId {
        PlayerId::from_u128(n)
    }

    #[test]
    fn threshold_conversion() {
        assert_eq!(hold_threshold_ticks(5.0), 6000);
        assert_eq!(hold_threshold_ticks(1.0), 1200);
        assert_eq!(hold_threshold_ticks(0.05), 60);
        assert_eq!(hold_threshold_ticks(0.0), 1);
        assert_eq!(hold_threshold_ticks(-3.0), 1);
        assert_eq!(hold_threshold_ticks(f64::NAN), 1);
        assert_eq!(hold_threshold_ticks(f64::INFINITY), 1);
        assert_eq!(hold_threshold_ticks(0.0001), 1);
    }

    #[test]
    fn promotion_exactly_at_the_threshold() {
        let mut t = HolderTracker::new();
        // First sighting starts the timer and never promotes, whatever the threshold.
        assert_eq!(t.observe(pl(1), jar(1), 1000, 0), None);
        // 99 ticks later: not yet; at exactly 100: promoted.
        assert_eq!(t.observe(pl(1), jar(1), 1099, 100), None);
        let p = t.observe(pl(1), jar(1), 1100, 100).expect("promotion at the threshold");
        assert_eq!(p, Promote { jar: jar(1), player: pl(1), held_ticks: 100 });
        // Later visits keep reporting (the caller filters on the repository's last holder).
        assert!(t.observe(pl(1), jar(1), 1120, 100).is_some());
    }

    #[test]
    fn irregular_visit_spacing_adds_up() {
        let mut t = HolderTracker::new();
        assert_eq!(t.observe(pl(1), jar(1), 0, 100), None);
        assert_eq!(t.observe(pl(1), jar(1), 40, 100), None);
        assert_eq!(t.observe(pl(1), jar(1), 80, 100), None);
        // The visit that crosses the threshold promotes even when it overshoots it.
        assert_eq!(t.observe(pl(1), jar(1), 130, 100).map(|p| p.held_ticks), Some(130));
    }

    #[test]
    fn interruption_resets_the_timer() {
        let mut t = HolderTracker::new();
        t.observe(pl(1), jar(1), 0, 100);
        t.observe(pl(1), jar(1), 90, 100);
        t.missing(pl(1), jar(1));
        assert!(t.is_empty());
        // Back after the interruption: a fresh timer, 95 ticks after the restart is not enough.
        assert_eq!(t.observe(pl(1), jar(1), 100, 100), None);
        assert_eq!(t.observe(pl(1), jar(1), 195, 100), None);
        assert!(t.observe(pl(1), jar(1), 200, 100).is_some());
    }

    #[test]
    fn missing_of_another_player_does_not_end_the_timer() {
        let mut t = HolderTracker::new();
        t.observe(pl(1), jar(1), 0, 100);
        t.missing(pl(2), jar(1));
        assert_eq!(t.holder_of(jar(1)), Some(pl(1)));
    }

    #[test]
    fn a_new_holder_restarts_the_timer() {
        let mut t = HolderTracker::new();
        t.observe(pl(1), jar(1), 0, 100);
        t.observe(pl(1), jar(1), 90, 100);
        // Player 2 now has it: their timer starts at 100, player 1's progress is gone.
        assert_eq!(t.observe(pl(2), jar(1), 100, 100), None);
        assert_eq!(t.holder_of(jar(1)), Some(pl(2)));
        assert_eq!(t.observe(pl(2), jar(1), 199, 100), None);
        assert!(t.observe(pl(2), jar(1), 200, 100).is_some());
    }

    #[test]
    fn two_jars_are_independent() {
        let mut t = HolderTracker::new();
        t.observe(pl(1), jar(1), 0, 100);
        t.observe(pl(1), jar(2), 50, 100);
        assert!(t.observe(pl(1), jar(1), 100, 100).is_some());
        assert!(t.observe(pl(1), jar(2), 100, 100).is_none());
        assert!(t.observe(pl(1), jar(2), 150, 100).is_some());
        // Dropping jar 1 does not touch jar 2.
        t.missing(pl(1), jar(1));
        assert_eq!(t.len(), 1);
        assert_eq!(t.holder_of(jar(2)), Some(pl(1)));
    }

    #[test]
    fn visit_ends_the_timers_of_absent_jars_only() {
        let mut t = HolderTracker::new();
        assert!(t.visit(pl(1), &[jar(1), jar(2)], 0, 100).is_empty());
        assert!(t.visit(pl(2), &[jar(3)], 10, 100).is_empty());
        // Player 1 still has jar 1 but not jar 2; player 2's timer is untouched.
        let promoted = t.visit(pl(1), &[jar(1)], 100, 100);
        assert_eq!(promoted.len(), 1);
        assert_eq!(promoted.first().map(|p| p.jar), Some(jar(1)));
        assert_eq!(t.holder_of(jar(2)), None);
        assert_eq!(t.holder_of(jar(3)), Some(pl(2)));
        // An empty visit ends everything of that player.
        assert!(t.visit(pl(1), &[], 120, 100).is_empty());
        assert_eq!(t.holder_of(jar(1)), None);
        assert_eq!(t.len(), 1);
    }

    #[test]
    fn idle_visit_of_a_player_without_jars_does_nothing() {
        let mut t = HolderTracker::new();
        assert!(t.visit(pl(1), &[], 5, 100).is_empty());
        assert!(t.is_empty());
    }

    #[test]
    fn offline_player_loses_the_timer() {
        let mut t = HolderTracker::new();
        t.observe(pl(1), jar(1), 0, 100);
        t.observe(pl(1), jar(1), 90, 100);
        t.forget_player(pl(1));
        assert!(t.is_empty());
        // Rejoining starts from zero.
        assert_eq!(t.observe(pl(1), jar(1), 1000, 100), None);
        assert_eq!(t.observe(pl(1), jar(1), 1099, 100), None);
        assert!(t.observe(pl(1), jar(1), 1100, 100).is_some());
        // The timer of another player survives.
        t.observe(pl(2), jar(2), 0, 100);
        t.forget_player(pl(1));
        assert_eq!(t.holder_of(jar(2)), Some(pl(2)));
    }

    #[test]
    fn config_change_applies_at_the_next_visit() {
        // Lowered threshold: the accumulated time already exceeds it, so the next visit promotes.
        let mut t = HolderTracker::new();
        t.observe(pl(1), jar(1), 0, 6000);
        assert_eq!(t.observe(pl(1), jar(1), 500, 6000), None);
        assert!(t.observe(pl(1), jar(1), 520, 300).is_some());
        // Raised threshold: the timer keeps its progress and just needs longer.
        let mut t = HolderTracker::new();
        t.observe(pl(1), jar(1), 0, 100);
        assert_eq!(t.observe(pl(1), jar(1), 90, 1000), None);
        assert_eq!(t.observe(pl(1), jar(1), 500, 1000), None);
        assert!(t.observe(pl(1), jar(1), 1000, 1000).is_some());
    }

    #[test]
    fn clear_forgets_everything() {
        let mut t = HolderTracker::new();
        t.observe(pl(1), jar(1), 0, 100);
        t.clear();
        assert!(t.is_empty());
    }
}
