//! Incremental update of the drawn set (Plan 09 A4).
//!
//! Java rebuilds the whole miniature whenever its fingerprint changes. Here the old and new
//! sample lists (both in sampling order) are compared by local position, so one changed block
//! costs one packet instead of a respawn.

use std::collections::HashMap;

use crate::preview::sample::Sample;
use crate::preview::wire::Light;

/// What must change on the client to turn `old` into `new`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Diff {
    /// Positions that were drawn and no longer are (in `old` order).
    pub remove: Vec<[i32; 3]>,
    /// Samples that are newly drawn (in `new` order).
    pub add: Vec<Sample>,
    /// Samples drawn before and now with another block state or another light (in `new` order).
    pub change: Vec<Sample>,
}

impl Diff {
    /// Whether nothing changed.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.remove.is_empty() && self.add.is_empty() && self.change.is_empty()
    }
}

/// Compares two sample lists keyed by local position in O(n).
///
/// A block that enters the capped set evicts the *last* one of the old set, which then shows up in
/// `remove` (the cap follows from the sampling order, so the lists are directly comparable).
#[must_use]
pub fn diff(old: &[Sample], new: &[Sample]) -> Diff {
    let old_map: HashMap<[i32; 3], (u16, Option<Light>, u8)> =
        old.iter().map(|s| (s.local, (s.state, s.light, s.shape))).collect();
    // A changed shape (a fluid stand-in whose height changed) changes the transform: the display
    // is removed and spawned again (plan 18).
    let new_keys: HashMap<[i32; 3], u8> = new.iter().map(|s| (s.local, s.shape)).collect();
    let mut out = Diff::default();
    for s in old {
        if new_keys.get(&s.local).is_none_or(|&shape| shape != s.shape) {
            out.remove.push(s.local);
        }
    }
    for s in new {
        match old_map.get(&s.local) {
            None => out.add.push(*s),
            Some(&(_, _, shape)) if shape != s.shape => out.add.push(*s),
            Some(&(state, light, _)) if state != s.state || light != s.light => out.change.push(*s),
            Some(_) => {}
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(x: i32, y: i32, z: i32, state: u16) -> Sample {
        Sample::new([x, y, z], state)
    }

    #[test]
    fn a_light_only_change_is_a_change() {
        let mut lit = s(2, 0, 1, 2);
        lit.light = Some(Light::new(14, 15));
        let mut dark = lit;
        dark.light = Some(Light::new(4, 0));
        let d = diff(&[lit], &[dark]);
        assert_eq!(d.change, vec![dark]);
        assert!(d.add.is_empty() && d.remove.is_empty());
        assert!(diff(&[lit], &[lit]).is_empty());
    }

    #[test]
    fn a_shape_change_is_a_remove_and_an_add() {
        let mut a = s(1, 0, 1, 7);
        a.shape = 8;
        let mut b = a;
        b.shape = 4;
        let d = diff(&[a], &[b]);
        assert_eq!(d.remove, vec![[1, 0, 1]]);
        assert_eq!(d.add, vec![b]);
        assert!(d.change.is_empty());
    }

    #[test]
    fn identical_lists_have_an_empty_diff() {
        let a = vec![s(1, 0, 1, 1), s(2, 0, 1, 2)];
        assert!(diff(&a, &a).is_empty());
        assert!(diff(&[], &[]).is_empty());
    }

    #[test]
    fn add_remove_and_change_are_separated() {
        let old = vec![s(1, 0, 1, 1), s(2, 0, 1, 2), s(3, 0, 1, 3)];
        let new = vec![s(1, 0, 1, 1), s(2, 0, 1, 9), s(4, 0, 1, 4)];
        let d = diff(&old, &new);
        assert_eq!(d.remove, vec![[3, 0, 1]]);
        assert_eq!(d.change, vec![s(2, 0, 1, 9)]);
        assert_eq!(d.add, vec![s(4, 0, 1, 4)]);
    }

    #[test]
    fn a_block_entering_the_capped_set_evicts_the_last_one() {
        // cap 3 in sampling order: a new block at the front pushes the old last one out.
        let old = vec![s(2, 0, 1, 1), s(3, 0, 1, 1), s(4, 0, 1, 1)];
        let new = vec![s(1, 0, 1, 1), s(2, 0, 1, 1), s(3, 0, 1, 1)];
        let d = diff(&old, &new);
        assert_eq!(d.remove, vec![[4, 0, 1]]);
        assert_eq!(d.add, vec![s(1, 0, 1, 1)]);
        assert!(d.change.is_empty());
    }

    #[test]
    fn applying_the_diff_to_old_gives_new() {
        let old: Vec<Sample> = (0..50).map(|i| s(i, 0, 1, (i % 3) as u16 + 1)).collect();
        let new: Vec<Sample> = (10..70).map(|i| s(i, 0, 1, (i % 5) as u16 + 1)).collect();
        let d = diff(&old, &new);
        let mut state: HashMap<[i32; 3], u16> = old.iter().map(|x| (x.local, x.state)).collect();
        for p in &d.remove {
            assert!(state.remove(p).is_some());
        }
        for a in &d.add {
            assert!(state.insert(a.local, a.state).is_none());
        }
        for c in &d.change {
            assert!(state.insert(c.local, c.state).is_some());
        }
        let want: HashMap<[i32; 3], u16> = new.iter().map(|x| (x.local, x.state)).collect();
        assert_eq!(state, want);
    }
}
