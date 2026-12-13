//! Which snapshot sections a block edit queues for a rescan, and the "second look" queue
//! (plan 18 3.4 rules 1 and 2).
//!
//! A block edit changes its neighbours too (a chest pairs with the chest beside it, a door's
//! other half opens with it). When the edited block lies on a section border the neighbour can
//! sit in the next section, so that section is queued as well. The place event fires before the
//! block is written, so a section scanned right away can still read the old state: every section
//! an event queued is queued once more a couple of ticks later.

use std::collections::VecDeque;

/// Ticks between an event and the second look at its sections.
pub const RECHECK_DELAY_TICKS: u64 = 2;
/// Most sections waiting for a second look per jar (further ones are dropped: the round robin
/// still reaches them).
pub const RECHECK_CAP: usize = 64;

/// Section key of a cell-local block coordinate (`None` for a negative or too large one).
#[must_use]
pub fn section_of(l: [i32; 3]) -> Option<[i16; 3]> {
    let [x, y, z] = l;
    if x < 0 || y < 0 || z < 0 {
        return None;
    }
    Some([i16::try_from(x >> 4).ok()?, i16::try_from(y >> 4).ok()?, i16::try_from(z >> 4).ok()?])
}

/// The sections an edit of the cell-local block `l` queues: its own section first, then, on
/// every axis where `l & 15` is 0 or 15, the face-adjacent section across that border when it is
/// one of `valid` (the sections of the cell). At most 4 keys.
#[must_use]
pub fn sections_for_block(l: [i32; 3], valid: &[[i16; 3]]) -> Vec<[i16; 3]> {
    let Some(own) = section_of(l) else {
        return Vec::new();
    };
    let mut out = vec![own];
    for (axis, &v) in l.iter().enumerate() {
        let step: i16 = match v & 15 {
            0 => -1,
            15 => 1,
            _ => continue,
        };
        let mut key = own;
        let Some(k) = key.get_mut(axis) else { continue };
        let Some(n) = k.checked_add(step) else { continue };
        *k = n;
        if valid.contains(&key) && !out.contains(&key) {
            out.push(key);
        }
    }
    out
}

/// Sections waiting for their second look, with the tick it is due.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RecheckQueue {
    items: VecDeque<([i16; 3], u64)>,
}

impl RecheckQueue {
    /// Queues `key` for a look at tick `due`. A key already waiting moves to the later of both
    /// ticks (the second event's write can be later than the first's). Returns `false` when the
    /// queue is full and the key was not queued.
    pub fn push(&mut self, key: [i16; 3], due: u64) -> bool {
        if let Some(entry) = self.items.iter_mut().find(|(k, _)| *k == key) {
            entry.1 = entry.1.max(due);
            return true;
        }
        if self.items.len() >= RECHECK_CAP {
            return false;
        }
        self.items.push_back((key, due));
        true
    }

    /// Removes and returns the keys due at `now`, in queue order.
    pub fn take_due(&mut self, now: u64) -> Vec<[i16; 3]> {
        if !self.items.iter().any(|&(_, due)| due <= now) {
            return Vec::new();
        }
        let mut out = Vec::new();
        self.items.retain(|&(key, due)| {
            if due <= now {
                out.push(key);
                false
            } else {
                true
            }
        });
        out
    }

    /// Number of waiting keys.
    #[must_use]
    pub fn len(&self) -> usize {
        self.items.len()
    }

    /// Whether nothing waits.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    /// Drops every waiting key.
    pub fn clear(&mut self) {
        self.items.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn all(n: i16) -> Vec<[i16; 3]> {
        let mut v = Vec::new();
        for x in 0..n {
            for y in 0..n {
                for z in 0..n {
                    v.push([x, y, z]);
                }
            }
        }
        v
    }

    #[test]
    fn a_block_inside_a_section_queues_only_its_own() {
        assert_eq!(sections_for_block([5, 7, 9], &all(3)), vec![[0, 0, 0]]);
        assert_eq!(sections_for_block([20, 33, 14], &all(3)), vec![[1, 2, 0]]);
    }

    #[test]
    fn a_border_block_queues_the_section_across_each_border() {
        // x = 15: the next section in +x; z = 16: the previous one in -z.
        assert_eq!(sections_for_block([15, 4, 16], &all(3)), vec![[0, 0, 1], [1, 0, 1], [0, 0, 0]]);
        // A corner block: three more sections, one per axis, no diagonal.
        assert_eq!(
            sections_for_block([16, 31, 47], &all(4)),
            vec![[1, 1, 2], [0, 1, 2], [1, 2, 2], [1, 1, 3]]
        );
    }

    #[test]
    fn sections_outside_the_cell_are_not_queued() {
        // Local 0 on every axis: the -1 sections do not exist.
        assert_eq!(sections_for_block([0, 0, 0], &all(2)), vec![[0, 0, 0]]);
        // The last section of a 2-section cell: nothing beyond it.
        assert_eq!(sections_for_block([31, 31, 31], &all(2)), vec![[1, 1, 1]]);
        // A sparse cell (combined jars): only listed sections.
        assert_eq!(sections_for_block([15, 15, 15], &[[0, 0, 0], [0, 1, 0]]), vec![[0, 0, 0], [0, 1, 0]]);
    }

    #[test]
    fn negative_locals_queue_nothing() {
        assert!(sections_for_block([-1, 0, 0], &all(2)).is_empty());
        assert_eq!(section_of([0, -3, 0]), None);
        assert_eq!(section_of([16, 0, 47]), Some([1, 0, 2]));
    }

    #[test]
    fn rechecks_come_out_when_due_in_order() {
        let mut q = RecheckQueue::default();
        assert!(q.push([0, 0, 0], 12));
        assert!(q.push([1, 0, 0], 10));
        assert!(q.take_due(9).is_empty());
        assert_eq!(q.take_due(10), vec![[1, 0, 0]]);
        assert_eq!(q.len(), 1);
        assert_eq!(q.take_due(100), vec![[0, 0, 0]]);
        assert!(q.is_empty());
    }

    #[test]
    fn a_repeated_key_waits_for_the_later_event() {
        let mut q = RecheckQueue::default();
        assert!(q.push([2, 0, 0], 5));
        assert!(q.push([2, 0, 0], 7));
        assert!(q.push([2, 0, 0], 6));
        assert_eq!(q.len(), 1);
        assert!(q.take_due(6).is_empty());
        assert_eq!(q.take_due(7), vec![[2, 0, 0]]);
    }

    #[test]
    fn the_queue_is_capped() {
        let mut q = RecheckQueue::default();
        for i in 0..RECHECK_CAP {
            assert!(q.push([i16::try_from(i).unwrap(), 0, 0], 1));
        }
        assert!(!q.push([-1, 0, 0], 1));
        // A key already waiting is still updated at the cap.
        assert!(q.push([0, 0, 0], 3));
        assert_eq!(q.take_due(1).len(), RECHECK_CAP - 1);
        q.clear();
        assert!(q.is_empty());
    }
}
