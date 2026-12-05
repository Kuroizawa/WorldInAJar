//! Entity ids of client-only (virtual) entities.
//!
//! The server hands out real entity ids from one global counter that starts at 1 and only grows
//! (`.reference/pumpkin-master/crates/pumpkin-core/src/entity/mod.rs:1350`, `fetch_add` at `:1849`
//! and `:1859`). Virtual entities live in the top part of the `i32` space, far above anything
//! that counter reaches (2 000 000 000 spawns would be needed), and never use negative ids.

use std::collections::HashSet;

/// First virtual entity id.
pub const VIRTUAL_ID_BASE: i32 = 2_000_000_000;

/// Whether `id` belongs to the virtual range.
#[must_use]
pub const fn is_virtual(id: i32) -> bool {
    id >= VIRTUAL_ID_BASE
}

/// Plugin-wide allocator of virtual entity ids with a free list.
///
/// An id is freed only after every viewer was sent the remove (the caller's responsibility);
/// freed ids are reused last-in-first-out.
#[derive(Clone, Debug, Default)]
pub struct IdAllocator {
    next: i32,
    free: Vec<i32>,
    free_set: HashSet<i32>,
    live: u32,
}

impl IdAllocator {
    /// Creates an allocator that starts at [`VIRTUAL_ID_BASE`].
    #[must_use]
    pub fn new() -> Self {
        Self {
            next: 0,
            free: Vec::new(),
            free_set: HashSet::new(),
            live: 0,
        }
    }

    /// Allocates an id, or `None` when the 147 million ids of the range are exhausted.
    pub fn alloc(&mut self) -> Option<i32> {
        if let Some(id) = self.free.pop() {
            self.free_set.remove(&id);
            self.live = self.live.saturating_add(1);
            return Some(id);
        }
        let id = VIRTUAL_ID_BASE.checked_add(self.next)?;
        self.next = self.next.checked_add(1)?;
        self.live = self.live.saturating_add(1);
        Some(id)
    }

    /// Returns `id` to the pool. Ids outside the allocated range and double frees are ignored.
    pub fn free(&mut self, id: i32) {
        let offset = i64::from(id) - i64::from(VIRTUAL_ID_BASE);
        if offset < 0 || offset >= i64::from(self.next) || !self.free_set.insert(id) {
            return;
        }
        self.free.push(id);
        self.live = self.live.saturating_sub(1);
    }

    /// Number of ids currently handed out.
    #[must_use]
    pub const fn live(&self) -> u32 {
        self.live
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_are_sequential_virtual_and_recycled() {
        let mut a = IdAllocator::new();
        let x = a.alloc().unwrap();
        let y = a.alloc().unwrap();
        assert_eq!(x, VIRTUAL_ID_BASE);
        assert_eq!(y, VIRTUAL_ID_BASE + 1);
        assert!(is_virtual(x) && is_virtual(y));
        assert!(!is_virtual(VIRTUAL_ID_BASE - 1));
        assert_eq!(a.live(), 2);
        a.free(x);
        assert_eq!(a.live(), 1);
        assert_eq!(a.alloc(), Some(x), "freed ids are reused");
        a.free(y);
        a.free(y); // double free is ignored
        assert_eq!(a.live(), 1);
        a.free(5); // foreign ids are ignored
        a.free(VIRTUAL_ID_BASE + 100);
        assert_eq!(a.alloc(), Some(y));
        assert_eq!(a.alloc(), Some(VIRTUAL_ID_BASE + 2));
    }

    #[test]
    fn range_fits_in_i32_and_never_goes_negative() {
        const { assert!(VIRTUAL_ID_BASE > 0) };
        assert!(i64::from(i32::MAX) - i64::from(VIRTUAL_ID_BASE) > 100_000_000);
    }
}
