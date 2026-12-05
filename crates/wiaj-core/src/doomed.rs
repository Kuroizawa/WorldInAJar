//! The "doomed" list: jars whose item could not be found after a failed combination and that are
//! deleted only after a grace period nobody saw the item in (Plan 06 D2).
//!
//! Java deleted such a jar immediately when `itemExists` found nothing (spec03 §A.33). The Pumpkin
//! API cannot enumerate item entities or containers in loaded chunks cheaply, so the verdict is
//! deferred: the jar is listed here for [`GRACE_TICKS`] plugin ticks; any time the plugin *sees*
//! an item carrying the jar id the jar is taken off the list; when the grace period ends unseen
//! the jar may be deleted.
//!
//! Plugin ticks only advance while the server runs, so the list is stored as **remaining ticks**
//! (`{"id": ..., "remaining_ticks": ...}`) and survives restarts without a wall clock.

use crate::ids::JarId;
use serde_json::{Map, Value};

/// Grace period before an unseen jar is deleted: 6000 ticks (5 minutes).
pub const GRACE_TICKS: u64 = 6000;

/// One doomed jar.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DoomedEntry {
    /// The jar id.
    pub id: JarId,
    /// Plugin ticks left before the jar is deleted.
    pub remaining_ticks: u64,
}

/// Ordered list of doomed jars (insertion order, no duplicates).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DoomedList {
    entries: Vec<DoomedEntry>,
}

impl DoomedList {
    /// Creates an empty list.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            entries: Vec::new(),
        }
    }

    /// Number of doomed jars.
    #[must_use]
    pub const fn len(&self) -> usize {
        self.entries.len()
    }

    /// Whether no jar is doomed.
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Whether `id` is doomed.
    #[must_use]
    pub fn contains(&self, id: JarId) -> bool {
        self.entries.iter().any(|e| e.id == id)
    }

    /// Remaining ticks of `id`, if doomed.
    #[must_use]
    pub fn remaining(&self, id: JarId) -> Option<u64> {
        self.entries
            .iter()
            .find(|e| e.id == id)
            .map(|e| e.remaining_ticks)
    }

    /// Iterates the entries in insertion order.
    pub fn iter(&self) -> impl Iterator<Item = &DoomedEntry> {
        self.entries.iter()
    }

    /// Adds `id` with `grace` ticks. Returns `false` (and keeps the existing countdown) if it was
    /// already doomed.
    pub fn add(&mut self, id: JarId, grace: u64) -> bool {
        if self.contains(id) {
            return false;
        }
        self.entries.push(DoomedEntry {
            id,
            remaining_ticks: grace,
        });
        true
    }

    /// Takes `id` off the list (the item was seen). Returns whether it was listed.
    pub fn remove(&mut self, id: JarId) -> bool {
        let before = self.entries.len();
        self.entries.retain(|e| e.id != id);
        self.entries.len() != before
    }

    /// Advances every countdown by `ticks` and returns (and removes) the jars whose grace period
    /// ended, in insertion order.
    pub fn advance(&mut self, ticks: u64) -> Vec<JarId> {
        let mut expired = Vec::new();
        self.entries.retain_mut(|e| {
            if e.remaining_ticks <= ticks {
                expired.push(e.id);
                false
            } else {
                e.remaining_ticks -= ticks;
                true
            }
        });
        expired
    }

    /// Serializes to a JSON array `[{"id": "...", "remaining_ticks": N}, ...]`.
    #[must_use]
    pub fn to_value(&self) -> Value {
        Value::Array(
            self.entries
                .iter()
                .map(|e| {
                    let mut m = Map::new();
                    m.insert("id".to_owned(), Value::from(e.id.to_string()));
                    m.insert("remaining_ticks".to_owned(), Value::from(e.remaining_ticks));
                    Value::Object(m)
                })
                .collect(),
        )
    }

    /// Parses the array written by [`DoomedList::to_value`].
    ///
    /// Lenient on purpose (a damaged doomed list must never poison the repository): entries
    /// with a missing or invalid id are skipped, a missing or invalid `remaining_ticks` becomes a
    /// full [`GRACE_TICKS`], values above [`GRACE_TICKS`] are clamped and duplicates are dropped.
    /// Returns the list and the number of skipped entries.
    #[must_use]
    pub fn from_value(value: &Value) -> (Self, usize) {
        let mut list = Self::new();
        let mut skipped = 0usize;
        let Some(arr) = value.as_array() else {
            return (list, usize::from(!value.is_null()));
        };
        for item in arr {
            let id = item
                .get("id")
                .and_then(Value::as_str)
                .and_then(JarId::parse);
            let Some(id) = id else {
                skipped += 1;
                continue;
            };
            let remaining = item
                .get("remaining_ticks")
                .and_then(Value::as_u64)
                .map_or(GRACE_TICKS, |v| v.min(GRACE_TICKS));
            if !list.add(id, remaining) {
                skipped += 1;
            }
        }
        (list, skipped)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn id(n: &str) -> JarId {
        JarId::parse(n).unwrap()
    }

    const A: &str = "5b0c2d0e-6a51-4f0b-9c3e-2f6a1d7e8b90";
    const B: &str = "9a1e7c44-3d2b-4c7e-8f10-b6d5a4c3e2f1";

    #[test]
    fn add_remove_contains() {
        let mut l = DoomedList::new();
        assert!(l.add(id(A), 10));
        assert!(!l.add(id(A), 99), "second add keeps the first countdown");
        assert_eq!(l.remaining(id(A)), Some(10));
        assert!(l.contains(id(A)));
        assert!(l.remove(id(A)));
        assert!(!l.remove(id(A)));
        assert!(l.is_empty());
    }

    #[test]
    fn advance_expires_in_order() {
        let mut l = DoomedList::new();
        l.add(id(A), 20);
        l.add(id(B), 40);
        assert!(l.advance(19).is_empty());
        assert_eq!(l.advance(1), vec![id(A)]);
        assert_eq!(l.remaining(id(B)), Some(20));
        assert_eq!(l.advance(1000), vec![id(B)]);
        assert!(l.is_empty());
    }

    #[test]
    fn seen_item_takes_jar_off_before_expiry() {
        let mut l = DoomedList::new();
        l.add(id(A), GRACE_TICKS);
        l.advance(GRACE_TICKS - 1);
        assert!(l.remove(id(A)));
        assert!(l.advance(10).is_empty());
    }

    #[test]
    fn json_roundtrip() {
        let mut l = DoomedList::new();
        l.add(id(A), 123);
        l.add(id(B), GRACE_TICKS);
        let v = l.to_value();
        let (back, skipped) = DoomedList::from_value(&v);
        assert_eq!(skipped, 0);
        assert_eq!(back, l);
        let text = serde_json::to_string(&v).unwrap();
        let reparsed: Value = serde_json::from_str(&text).unwrap();
        assert_eq!(DoomedList::from_value(&reparsed).0, l);
    }

    #[test]
    fn lenient_parse() {
        let v: Value = serde_json::from_str(
            r#"[
              {"id":"5b0c2d0e-6a51-4f0b-9c3e-2f6a1d7e8b90","remaining_ticks":99999999},
              {"id":"not-a-uuid","remaining_ticks":5},
              {"remaining_ticks":5},
              {"id":"9a1e7c44-3d2b-4c7e-8f10-b6d5a4c3e2f1"},
              {"id":"9a1e7c44-3d2b-4c7e-8f10-b6d5a4c3e2f1","remaining_ticks":7}
            ]"#,
        )
        .unwrap();
        let (l, skipped) = DoomedList::from_value(&v);
        assert_eq!(skipped, 3);
        assert_eq!(l.remaining(id(A)), Some(GRACE_TICKS));
        assert_eq!(l.remaining(id(B)), Some(GRACE_TICKS));
        assert_eq!(l.len(), 2);
        let (none, s) = DoomedList::from_value(&Value::Null);
        assert!(none.is_empty());
        assert_eq!(s, 0);
        let (none, s) = DoomedList::from_value(&Value::from(3));
        assert!(none.is_empty());
        assert_eq!(s, 1);
    }
}
