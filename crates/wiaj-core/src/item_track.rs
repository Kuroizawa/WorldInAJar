//! Pure state machine of the tracked item entities (Plan 08 A1–A3, A5).
//!
//! Pumpkin's plugin API cannot read the stack of an item entity (UPSTREAM I2), so an item entity
//! may only be moved through a portal while the plugin is **certain** that it still holds exactly
//! the stack the plugin saw being created. This module owns every rule that decides whether that
//! certainty still holds; it knows nothing about the host. The stack handle type `S` is generic
//! (the plugin stores `ItemStack` copy handles, the tests store `()`).
//!
//! Rule of thumb: when in doubt, [`Table::untrack`]. A missed transfer is acceptable; a
//! duplicated or lost item is not.
//!
//! # Lifecycle
//!
//! 1. A source of certainty ([`PendingDrop`] resolved by [`resolve_drop`], or a plugin drop)
//!    produces a [`Tracked`] entry ([`Table::track`]).
//! 2. Events and polls call the `on_*` methods, which untrack with an [`Untrack`] reason:
//!    pickup, merge, hopper, age, world change, eviction, disappearance.
//! 3. A transfer happens only for an entry that passes [`Table::eligible`].

use std::collections::{HashSet, VecDeque};

/// Maximum number of simultaneously tracked item entities (oldest is evicted).
pub const MAX_TRACKED: usize = 256;
/// Tracked entities older than this many plugin ticks are untracked.
pub const MAX_AGE_TICKS: u64 = 600;
/// Maximum entities polled per tick.
pub const MAX_POLLS_PER_TICK: usize = 64;
/// A pickup event by a picker within this distance (blocks) of a tracked item of the same type
/// untracks it. (The plan says 2; the vanilla pickup box reaches further vertically, so the
/// check is deliberately a little wider: untracking is always the safe direction.)
pub const PICKUP_RADIUS: f64 = 3.0;
/// A hopper minecart within this distance untracks (it picks up partial stacks).
pub const HOPPER_MINECART_RADIUS: f64 = 3.0;
/// Another item entity of the same type within this distance untracks when no merge event exists.
pub const MERGE_NEIGHBOUR_RADIUS: f64 = 1.5;
/// A newly dropped entity must lie within this distance of the thrower's eye position.
pub const DROP_CANDIDATE_RADIUS: f64 = 2.5;
/// Ticks a [`PendingDrop`] waits for its entity before it is discarded.
pub const PENDING_DROP_TTL: u64 = 3;
/// Maximum number of simultaneously pending drops.
pub const MAX_PENDING: usize = 32;
/// A pickup event by a picker farther than this (blocks) from the eye position of a pending drop
/// cannot concern the entity that drop creates: the entity lies within [`DROP_CANDIDATE_RADIUS`]
/// of the eye (a little more while it flies), and a picker reaches [`PICKUP_RADIUS`] from it.
pub const PENDING_PICKUP_RADIUS: f64 = PICKUP_RADIUS + DROP_CANDIDATE_RADIUS + 1.5;
/// Maximum number of entries of an [`EventLog`].
pub const EVENT_LOG_CAP: usize = 256;
/// Entries of an [`EventLog`] older than this many ticks are forgotten (more than the longest
/// life of a pending drop, [`PENDING_DROP_TTL`]).
pub const EVENT_LOG_TTL: u64 = 20;
/// Tracked entities that are not "hot" are polled every this many ticks.
pub const COLD_POLL_INTERVAL: u64 = 10;
/// A stack with at most this many items becomes exactly one item entity (the scatter splits
/// larger stacks into several entities of unknown counts).
pub const SINGLE_ENTITY_MAX_COUNT: u8 = 10;

/// Why an entity stopped being tracked.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum Untrack {
    /// The entity no longer exists.
    Gone,
    /// A pickup event may have changed the stack.
    Picked,
    /// An item-merge event involved the entity.
    Merged,
    /// A hopper (block below or hopper minecart) may take part of the stack.
    Hopper,
    /// The entity existed for more than [`MAX_AGE_TICKS`] ticks.
    Aged,
    /// The entity changed world.
    WorldChanged,
    /// The table was full and this was the oldest entry.
    Evicted,
    /// The entity was replaced by a newer entry with the same id.
    Replaced,
    /// A transfer started (the entity is being removed) or was aborted.
    Transferred,
    /// The entity was not found where it was expected.
    Lost,
}

/// Why a tracked entity may not be transferred right now.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum Ineligible {
    /// Not tracked at all.
    NotTracked,
    /// The 5-tick transfer cooldown has not elapsed.
    Cooldown,
    /// Older than [`MAX_AGE_TICKS`].
    TooOld,
}

/// One tracked item entity whose stack the plugin knows for certain.
#[derive(Clone, Debug)]
pub struct Tracked<S> {
    /// Entity id (stable while the entity lives).
    pub entity: u32,
    /// World the entity was last seen in.
    pub world: String,
    /// Bare registry key of the item (`"diamond"`).
    pub item_key: String,
    /// Item count recorded when the plugin saw the stack being created.
    pub count: u8,
    /// Position at the last poll (or at creation).
    pub pos: [f64; 3],
    /// Position at the poll before the last one (`None` until polled twice).
    pub prev: Option<[f64; 3]>,
    /// Tick of the last poll (`None` = never polled).
    pub last_poll: Option<u64>,
    /// Tick the entity was tracked.
    pub born: u64,
    /// Transfers are refused before this tick.
    pub cooldown_until: u64,
    /// The jar this stack is, when it is a jar item (cycle check, sighting index).
    pub jar: Option<crate::ids::JarId>,
    /// The copy handle of the stack (full fidelity; never re-serialized).
    pub stack: S,
}

/// The table of tracked entities (at most [`MAX_TRACKED`]).
#[derive(Debug)]
pub struct Table<S> {
    entries: Vec<Tracked<S>>,
    cursor: usize,
    /// Entries removed by the `on_*` / `expire` / `note_poll` methods. Their handles must not
    /// be dropped while the plugin's table lock is held (dropping a host resource is a host
    /// call), so they wait here until [`Table::take_removed`] hands them to the caller.
    removed: Vec<Tracked<S>>,
}

impl<S> Default for Table<S> {
    fn default() -> Self {
        Self::new()
    }
}

impl<S> Table<S> {
    /// An empty table.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            entries: Vec::new(),
            cursor: 0,
            removed: Vec::new(),
        }
    }

    /// Hands out the entries removed by the event methods since the last call (see the field
    /// docs: drop them after releasing the lock).
    pub fn take_removed(&mut self) -> Vec<Tracked<S>> {
        std::mem::take(&mut self.removed)
    }

    /// Number of tracked entities.
    #[must_use]
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Whether nothing is tracked.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Iterates over the entries.
    pub fn iter(&self) -> impl Iterator<Item = &Tracked<S>> {
        self.entries.iter()
    }

    /// The entry of `entity`.
    #[must_use]
    pub fn get(&self, entity: u32) -> Option<&Tracked<S>> {
        self.entries.iter().find(|e| e.entity == entity)
    }

    /// Mutable entry of `entity`.
    pub fn get_mut(&mut self, entity: u32) -> Option<&mut Tracked<S>> {
        self.entries.iter_mut().find(|e| e.entity == entity)
    }

    /// Whether `entity` is tracked.
    #[must_use]
    pub fn contains(&self, entity: u32) -> bool {
        self.get(entity).is_some()
    }

    /// Starts tracking `entry`. A previous entry with the same entity id is replaced; when the
    /// table is full the oldest entry is evicted. Returns the dropped entries with the reason.
    pub fn track(&mut self, entry: Tracked<S>) -> Vec<(Tracked<S>, Untrack)> {
        let mut out = Vec::new();
        if let Some(pos) = self.entries.iter().position(|e| e.entity == entry.entity) {
            out.push((self.entries.remove(pos), Untrack::Replaced));
        }
        while self.entries.len() >= MAX_TRACKED {
            let Some(oldest) = self
                .entries
                .iter()
                .enumerate()
                .min_by_key(|(_, e)| e.born)
                .map(|(i, _)| i)
            else {
                break;
            };
            out.push((self.entries.remove(oldest), Untrack::Evicted));
        }
        self.entries.push(entry);
        out
    }

    /// Stops tracking `entity`; returns the entry (the caller decides what to do with the handle).
    pub fn untrack(&mut self, entity: u32, _why: Untrack) -> Option<Tracked<S>> {
        let pos = self.entries.iter().position(|e| e.entity == entity)?;
        let removed = self.entries.remove(pos);
        if self.cursor > pos {
            self.cursor = self.cursor.saturating_sub(1);
        }
        Some(removed)
    }

    /// Like [`Table::untrack`] but parks the entry for [`Table::take_removed`].
    fn untrack_parked(&mut self, entity: u32, why: Untrack) -> bool {
        if let Some(entry) = self.untrack(entity, why) {
            self.removed.push(entry);
            true
        } else {
            false
        }
    }

    /// A pickup event for item `item_key` (bare registry key) by a picker.
    ///
    /// With `picker = Some(pos)` entries of that item within [`PICKUP_RADIUS`] are untracked;
    /// with `None` (picker position unknown, e.g. a mob) **every** entry of that item is.
    /// Returns the untracked entity ids.
    pub fn on_pickup(&mut self, item_key: &str, world: Option<&str>, picker: Option<[f64; 3]>) -> Vec<u32> {
        let hit: Vec<u32> = self
            .entries
            .iter()
            .filter(|e| e.item_key == item_key)
            .filter(|e| match (picker, world) {
                (Some(p), Some(w)) => e.world != w || distance(e.pos, p) <= PICKUP_RADIUS,
                (Some(p), None) => distance(e.pos, p) <= PICKUP_RADIUS,
                (None, _) => true,
            })
            .map(|e| e.entity)
            .collect();
        for id in &hit {
            self.untrack_parked(*id, Untrack::Picked);
        }
        hit
    }

    /// An item-merge event naming two entities: both are untracked. Returns the ids that were
    /// tracked.
    pub fn on_merge(&mut self, a: i64, b: i64) -> Vec<u32> {
        let mut out = Vec::new();
        for raw in [a, b] {
            if let Ok(id) = u32::try_from(raw)
                && self.untrack_parked(id, Untrack::Merged)
            {
                out.push(id);
            }
        }
        out
    }

    /// A hopper (or any inventory) pickup naming the item entity `entity`.
    pub fn on_inventory_pickup(&mut self, entity: i64) -> bool {
        u32::try_from(entity)
            .ok()
            .is_some_and(|id| self.untrack_parked(id, Untrack::Hopper))
    }

    /// Untracks every entry older than [`MAX_AGE_TICKS`]; returns their ids.
    pub fn expire(&mut self, now: u64) -> Vec<u32> {
        let old: Vec<u32> = self
            .entries
            .iter()
            .filter(|e| now.saturating_sub(e.born) > MAX_AGE_TICKS)
            .map(|e| e.entity)
            .collect();
        for id in &old {
            self.untrack_parked(*id, Untrack::Aged);
        }
        old
    }

    /// Records a poll result: the entity is in `world` at `pos` at tick `now`. Returns
    /// [`Untrack::WorldChanged`] (and removes the entry) when the world differs from the
    /// recorded one, otherwise `None`.
    pub fn note_poll(&mut self, entity: u32, world: &str, pos: [f64; 3], now: u64) -> Option<Untrack> {
        let changed = {
            let e = self.get_mut(entity)?;
            if e.world != world {
                true
            } else {
                e.prev = if e.last_poll.is_some_and(|t| now.saturating_sub(t) <= 2) {
                    Some(e.pos)
                } else {
                    None
                };
                e.pos = pos;
                e.last_poll = Some(now);
                false
            }
        };
        if changed {
            self.untrack_parked(entity, Untrack::WorldChanged);
            return Some(Untrack::WorldChanged);
        }
        None
    }

    /// Whether `entity` may be transferred at tick `now`.
    pub fn eligible(&self, entity: u32, now: u64) -> Result<(), Ineligible> {
        let e = self.get(entity).ok_or(Ineligible::NotTracked)?;
        if now.saturating_sub(e.born) > MAX_AGE_TICKS {
            return Err(Ineligible::TooOld);
        }
        if e.cooldown_until > now {
            return Err(Ineligible::Cooldown);
        }
        Ok(())
    }

    /// Picks up to `max` entities to poll at tick `now`, round-robin: entries that satisfy
    /// `hot` are due every tick, the others every [`COLD_POLL_INTERVAL`] ticks (staggered by id).
    pub fn poll_batch(&mut self, now: u64, max: usize, hot: impl Fn(&Tracked<S>) -> bool) -> Vec<u32> {
        let n = self.entries.len();
        if n == 0 || max == 0 {
            return Vec::new();
        }
        let start = self.cursor % n;
        let mut out = Vec::new();
        let mut visited = 0usize;
        for step in 0..n {
            let idx = (start + step) % n;
            let Some(e) = self.entries.get(idx) else {
                continue;
            };
            visited = step + 1;
            let due = hot(e) || (now.saturating_add(u64::from(e.entity)) % COLD_POLL_INTERVAL == 0);
            if due {
                out.push(e.entity);
                if out.len() >= max {
                    break;
                }
            }
        }
        self.cursor = (start + visited) % n;
        out
    }
}

/// A drop by a player (`PlayerDropItemEvent`, fired **before** the stack leaves the hand) waiting
/// to be resolved one tick later (Plan 08 A1a).
#[derive(Clone, Debug)]
pub struct PendingDrop<S> {
    /// The dropping player.
    pub player: u128,
    /// World of the drop.
    pub world: String,
    /// Eye position of the player at the event.
    pub eye: [f64; 3],
    /// Bare registry key of the dropped item (from the event).
    pub item_key: String,
    /// Count the event announced.
    pub event_count: u8,
    /// Count held in the hand when the event fired.
    pub hand_before: u8,
    /// The hotbar slot (`0..9`) that held the stack.
    pub slot: u8,
    /// Item entity ids that existed near the player before the drop.
    pub before_ids: Vec<u32>,
    /// Copy of the whole held stack (count is set to the dropped amount on resolution).
    pub stack: S,
    /// Tick of the event.
    pub created: u64,
    /// Set when an item-merge event fired while this drop was unresolved (the new entity may
    /// have been merged into: its count is no longer certain).
    pub merge_seen: bool,
    /// The jar this stack is, if it is a jar item.
    pub jar: Option<crate::ids::JarId>,
}

/// Why a [`PendingDrop`] cannot be turned into a tracked entity.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum DropRejected {
    /// The hand slot changed in some way other than losing exactly the dropped amount.
    HandChanged,
    /// The hand still holds exactly what it held at the event: the host fires the drop event
    /// *before* it takes the items out of the hand, and the plugin tick can run in between. Not
    /// a rejection yet: look again next tick.
    HandUnchanged,
    /// A merge event fired while the drop was unresolved.
    MergeSeen,
    /// No new item entity near the eye position.
    NoCandidate,
    /// More than one new item entity near the eye position.
    Ambiguous,
    /// The drop was never confirmed in time.
    Expired,
}

/// The slot content after the drop, as far as it matters: `None` = empty.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct HandAfter<'a> {
    /// Bare registry key of the item now in the slot.
    pub item_key: &'a str,
    /// Count now in the slot.
    pub count: u8,
}

/// How many items really left the hand: `before - after`, and it must equal the announced
/// `event_count`, otherwise the slot changed in some other way (cancelled drop, swap, ...).
///
/// `after = None` means the slot is empty.
#[must_use]
pub fn dropped_amount(
    item_key: &str,
    hand_before: u8,
    event_count: u8,
    after: Option<HandAfter<'_>>,
) -> Option<u8> {
    if event_count == 0 || event_count > hand_before {
        return None;
    }
    let remaining = hand_before - event_count;
    match after {
        None if remaining == 0 => Some(event_count),
        Some(a) if remaining > 0 && a.item_key == item_key && a.count == remaining => Some(event_count),
        _ => None,
    }
}

/// What the hand slot says about a pending drop.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum DropProgress {
    /// Exactly `event_count` items left the hand (see [`dropped_amount`]): this many were dropped.
    Dropped(u8),
    /// The hand is exactly as it was at the event: the host has not taken the items yet (or the
    /// drop was cancelled; either way nothing certain can be said yet).
    NotYet,
    /// The slot changed in some other way: the drop cannot be tracked.
    Changed,
}

/// Classifies the hand slot after a drop event: [`dropped_amount`] for the exact delta, and "not
/// yet" when the slot still holds the whole stack the event saw.
#[must_use]
pub fn drop_progress(
    item_key: &str,
    hand_before: u8,
    event_count: u8,
    after: Option<HandAfter<'_>>,
) -> DropProgress {
    if let Some(amount) = dropped_amount(item_key, hand_before, event_count, after) {
        return DropProgress::Dropped(amount);
    }
    match after {
        Some(a) if event_count > 0 && event_count <= hand_before && a.item_key == item_key && a.count == hand_before => {
            DropProgress::NotYet
        }
        _ => DropProgress::Changed,
    }
}

/// Item-entity ids named by recent merge / hopper events, to tell whether the entity a pending
/// drop resolves to took part in one before the plugin knew its id.
///
/// `ItemMergeEvent` names the survivor and the source entity, `InventoryPickupItemEvent` the
/// entity; both fire before the stack changes. A drop's entity id is unknown until it is
/// resolved, so events are remembered by id for a few ticks and looked up at resolution: only a
/// merge that really names the resolved entity makes its count uncertain (an unrelated merge
/// elsewhere on the server must not).
#[derive(Debug, Default)]
pub struct EventLog {
    entries: VecDeque<(u64, i64, i64)>,
    /// Tick of the newest entry that had to be evicted for space (everything since is unknown).
    overflow_tick: Option<u64>,
}

impl EventLog {
    /// An empty log.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            entries: VecDeque::new(),
            overflow_tick: None,
        }
    }

    /// Number of remembered events.
    #[must_use]
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Whether nothing is remembered.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Remembers an event at `tick` naming the entities `a` and `b` (pass the same id twice for a
    /// single-entity event). Forgets entries older than [`EVENT_LOG_TTL`] and, when the log is
    /// full, the oldest entry (remembering that something may be missing since its tick).
    pub fn record(&mut self, tick: u64, a: i64, b: i64) {
        while self
            .entries
            .front()
            .is_some_and(|(t, _, _)| t.saturating_add(EVENT_LOG_TTL) < tick)
        {
            self.entries.pop_front();
        }
        if self.entries.len() >= EVENT_LOG_CAP
            && let Some((t, _, _)) = self.entries.pop_front()
        {
            self.overflow_tick = Some(self.overflow_tick.map_or(t, |o| o.max(t)));
        }
        self.entries.push_back((tick, a, b));
    }

    /// Whether an event at tick `since` or later names `entity` — or may have, because the log
    /// lost entries since then (then the answer is the safe "yes").
    #[must_use]
    pub fn names(&self, entity: u32, since: u64) -> bool {
        if self.overflow_tick.is_some_and(|o| o >= since) {
            return true;
        }
        let id = i64::from(entity);
        self.entries
            .iter()
            .any(|&(t, a, b)| t >= since && (a == id || b == id))
    }
}

/// Picks the entity created by a drop: exactly one new item entity (not in `before`) within
/// [`DROP_CANDIDATE_RADIUS`] of `eye`.
pub fn resolve_drop(
    candidates: &[(u32, [f64; 3])],
    before: &[u32],
    eye: [f64; 3],
) -> Result<u32, DropRejected> {
    let fresh: Vec<u32> = candidates
        .iter()
        .filter(|(id, p)| !before.contains(id) && distance(*p, eye) <= DROP_CANDIDATE_RADIUS)
        .map(|(id, _)| *id)
        .collect();
    match fresh.as_slice() {
        [] => Err(DropRejected::NoCandidate),
        [one] => Ok(*one),
        _ => Err(DropRejected::Ambiguous),
    }
}

/// The pending drops (`PlayerDropItemEvent` happened, entity not resolved yet).
#[derive(Debug)]
pub struct Pending<S> {
    drops: Vec<PendingDrop<S>>,
}

impl<S> Default for Pending<S> {
    fn default() -> Self {
        Self::new()
    }
}

impl<S> Pending<S> {
    /// An empty list.
    #[must_use]
    pub const fn new() -> Self {
        Self { drops: Vec::new() }
    }

    /// Whether nothing is pending.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.drops.is_empty()
    }

    /// Number of pending drops.
    #[must_use]
    pub fn len(&self) -> usize {
        self.drops.len()
    }

    /// Adds a drop. At most [`MAX_PENDING`]; when full the oldest is returned (drop it after
    /// releasing the plugin lock: it owns a host handle).
    pub fn push(&mut self, drop: PendingDrop<S>) -> Option<PendingDrop<S>> {
        let evicted = if self.drops.len() >= MAX_PENDING {
            Some(self.drops.remove(0))
        } else {
            None
        };
        self.drops.push(drop);
        evicted
    }

    /// Puts a drop back (its entity did not exist yet when it was examined: the plugin tick can
    /// run between the drop event and the moment the host adds the entity). Same as
    /// [`Pending::push`]; the creation tick is kept so the drop still expires after
    /// [`PENDING_DROP_TTL`] ticks.
    pub fn requeue(&mut self, drop: PendingDrop<S>) -> Option<PendingDrop<S>> {
        self.push(drop)
    }

    /// A pickup event for `item_key` fired: unresolved drops of that item may have been picked
    /// up (or partly so) before the plugin learned their entity. The event names the picker only;
    /// when its position is known, drops farther than [`PENDING_PICKUP_RADIUS`] from it (or in
    /// another world) cannot be concerned and are left alone, with `None` every drop of the item
    /// is flagged (a mob picked it up).
    pub fn flag_pickup(&mut self, item_key: &str, picker: Option<(&str, [f64; 3])>) {
        for d in &mut self.drops {
            if d.item_key != item_key {
                continue;
            }
            let concerned = match picker {
                Some((world, pos)) => d.world == world && distance(d.eye, pos) <= PENDING_PICKUP_RADIUS,
                None => true,
            };
            if concerned {
                d.merge_seen = true;
            }
        }
    }

    /// Removes and returns every drop created before `now` (i.e. due for resolution) with
    /// `Ok(())`, or `Err(Expired)` when it waited longer than [`PENDING_DROP_TTL`] (the caller
    /// must not track those). Drops created this very tick stay.
    pub fn take_due(&mut self, now: u64) -> Vec<(PendingDrop<S>, Result<(), DropRejected>)> {
        let mut out = Vec::new();
        let mut keep = Vec::new();
        for d in self.drops.drain(..) {
            if d.created >= now {
                keep.push(d);
            } else if now.saturating_sub(d.created) > PENDING_DROP_TTL {
                out.push((d, Err(DropRejected::Expired)));
            } else {
                out.push((d, Ok(())));
            }
        }
        self.drops = keep;
        out
    }
}

/// Euclidean distance.
#[must_use]
pub fn distance(a: [f64; 3], b: [f64; 3]) -> f64 {
    let dx = a[0] - b[0];
    let dy = a[1] - b[1];
    let dz = a[2] - b[2];
    (dx * dx + dy * dy + dz * dz).sqrt()
}

/// Jar-in-itself / jar-in-contained-jar check (Plan 08 A5, spec03 §B.4 step 2).
///
/// `moving` is the jar whose item is about to enter jar `target`. Forbidden when
/// `moving == target`, or when `target` lies (transitively) inside `moving`: following
/// `enclosing` (the jar that contains a jar: where its item or placed block is) from `target`
/// reaches `moving`. A cycle in the chain or a chain longer than 64 also forbids.
#[must_use]
pub fn would_cycle(
    moving: crate::ids::JarId,
    target: crate::ids::JarId,
    mut enclosing: impl FnMut(crate::ids::JarId) -> Option<crate::ids::JarId>,
) -> bool {
    if moving == target {
        return true;
    }
    let mut seen: HashSet<crate::ids::JarId> = HashSet::new();
    let mut cur = target;
    for _ in 0..64 {
        if !seen.insert(cur) {
            return true;
        }
        match enclosing(cur) {
            None => return false,
            Some(parent) if parent == moving => return true,
            Some(parent) => cur = parent,
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ids::JarId;

    fn entry(entity: u32, born: u64) -> Tracked<()> {
        Tracked {
            entity,
            world: "world".into(),
            item_key: "diamond".into(),
            count: 3,
            pos: [0.0, 64.0, 0.0],
            prev: None,
            last_poll: None,
            born,
            cooldown_until: 0,
            jar: None,
            stack: (),
        }
    }

    fn jid(n: u128) -> JarId {
        JarId::from_u128(n)
    }

    #[test]
    fn track_and_replace_and_evict_oldest() {
        let mut t: Table<()> = Table::new();
        assert!(t.is_empty());
        assert!(t.track(entry(1, 10)).is_empty());
        let replaced = t.track(entry(1, 11));
        assert_eq!(replaced.len(), 1);
        assert_eq!(replaced[0].1, Untrack::Replaced);
        assert_eq!(t.len(), 1);
        let mut t: Table<()> = Table::new();
        for i in 0..MAX_TRACKED as u32 {
            assert!(t.track(entry(i, u64::from(i) + 100)).is_empty());
        }
        let ev = t.track(entry(9999, 5000));
        assert_eq!(ev.len(), 1);
        assert_eq!(ev[0].1, Untrack::Evicted);
        assert_eq!(ev[0].0.entity, 0, "the oldest (smallest born) is evicted");
        assert_eq!(t.len(), MAX_TRACKED);
        assert!(t.contains(9999) && !t.contains(0));
    }

    #[test]
    fn untrack_returns_the_entry_once() {
        let mut t: Table<()> = Table::new();
        let _ = t.track(entry(7, 0));
        assert!(t.untrack(7, Untrack::Gone).is_some());
        assert!(t.untrack(7, Untrack::Gone).is_none());
        assert!(t.is_empty());
    }

    #[test]
    fn pickup_untracks_by_item_and_distance() {
        let mut t: Table<()> = Table::new();
        let _ = t.track(entry(1, 0));
        let mut far = entry(2, 0);
        far.pos = [50.0, 64.0, 0.0];
        let _ = t.track(far);
        let mut other = entry(3, 0);
        other.item_key = "stone".into();
        let _ = t.track(other);
        // picker near entity 1 only: entity 2 (far) and 3 (other item) stay
        let gone = t.on_pickup("diamond", Some("world"), Some([1.0, 64.0, 0.0]));
        assert_eq!(gone, vec![1]);
        assert!(t.contains(2) && t.contains(3));
        // unknown picker position (a mob): every entry of that item goes
        let gone = t.on_pickup("diamond", None, None);
        assert_eq!(gone, vec![2]);
        assert!(t.contains(3));
        // a picker whose world differs from the entry's is treated conservatively (untracks)
        let mut t: Table<()> = Table::new();
        let _ = t.track(entry(1, 0));
        assert!(!t.on_pickup("diamond", Some("nether"), Some([0.0, 64.0, 0.0])).is_empty());
    }

    #[test]
    fn merge_event_untracks_both() {
        let mut t: Table<()> = Table::new();
        let _ = t.track(entry(1, 0));
        let _ = t.track(entry(2, 0));
        let _ = t.track(entry(3, 0));
        let gone = t.on_merge(1, 2);
        assert_eq!(gone, vec![1, 2]);
        assert!(t.contains(3));
        assert!(t.on_merge(-5, 99).is_empty());
    }

    #[test]
    fn event_removals_are_parked_for_the_caller() {
        let mut t: Table<()> = Table::new();
        let _ = t.track(entry(1, 0));
        let _ = t.track(entry(2, 0));
        assert!(t.on_inventory_pickup(1));
        let parked = t.take_removed();
        assert_eq!(parked.len(), 1);
        assert_eq!(parked[0].entity, 1);
        assert!(t.take_removed().is_empty());
        assert_eq!(t.expire(10_000), vec![2]);
        assert_eq!(t.take_removed().len(), 1);
    }

    #[test]
    fn hopper_pickup_untracks_by_entity() {
        let mut t: Table<()> = Table::new();
        let _ = t.track(entry(4, 0));
        assert!(!t.on_inventory_pickup(5));
        assert!(t.on_inventory_pickup(4));
        assert!(t.is_empty());
    }

    #[test]
    fn age_limit_untracks() {
        let mut t: Table<()> = Table::new();
        let _ = t.track(entry(1, 0));
        let _ = t.track(entry(2, 500));
        assert!(t.expire(600).is_empty(), "exactly 600 ticks old is still fine");
        assert_eq!(t.expire(601), vec![1]);
        assert!(t.contains(2));
    }

    #[test]
    fn world_change_untracks_on_poll() {
        let mut t: Table<()> = Table::new();
        let _ = t.track(entry(1, 0));
        assert_eq!(t.note_poll(1, "world", [1.0, 64.0, 0.0], 5), None);
        assert_eq!(t.get(1).unwrap().pos, [1.0, 64.0, 0.0]);
        assert_eq!(t.note_poll(1, "other", [1.0, 64.0, 0.0], 6), Some(Untrack::WorldChanged));
        assert!(t.is_empty());
        assert_eq!(t.note_poll(1, "world", [0.0; 3], 7), None);
    }

    #[test]
    fn poll_keeps_previous_position_only_when_recent() {
        let mut t: Table<()> = Table::new();
        let _ = t.track(entry(1, 0));
        let _ = t.note_poll(1, "world", [1.0, 64.0, 0.0], 5);
        assert_eq!(t.get(1).unwrap().prev, None, "first poll has no previous position");
        let _ = t.note_poll(1, "world", [2.0, 64.0, 0.0], 6);
        assert_eq!(t.get(1).unwrap().prev, Some([1.0, 64.0, 0.0]));
        let _ = t.note_poll(1, "world", [3.0, 64.0, 0.0], 20);
        assert_eq!(t.get(1).unwrap().prev, None, "a stale previous position is discarded");
    }

    #[test]
    fn eligibility_reflects_cooldown_age_and_presence() {
        let mut t: Table<()> = Table::new();
        let mut e = entry(1, 0);
        e.cooldown_until = 10;
        let _ = t.track(e);
        assert_eq!(t.eligible(9, 0), Err(Ineligible::NotTracked));
        assert_eq!(t.eligible(1, 9), Err(Ineligible::Cooldown));
        assert_eq!(t.eligible(1, 10), Ok(()));
        assert_eq!(t.eligible(1, 601), Err(Ineligible::TooOld));
    }

    #[test]
    fn poll_batch_is_round_robin_and_capped() {
        let mut t: Table<()> = Table::new();
        for i in 0..10u32 {
            let _ = t.track(entry(i, 0));
        }
        let a = t.poll_batch(1, 4, |_| true);
        let b = t.poll_batch(2, 4, |_| true);
        let c = t.poll_batch(3, 4, |_| true);
        assert_eq!(a.len(), 4);
        assert_eq!(b.len(), 4);
        assert!(a.iter().all(|id| !b.contains(id)), "second batch continues where the first stopped");
        assert_eq!(c.len(), 4);
        // cold entries are only due every COLD_POLL_INTERVAL ticks
        let cold = t.poll_batch(1, 64, |_| false);
        assert!(cold.len() <= 2, "{cold:?}");
        // an empty table polls nothing
        let mut e: Table<()> = Table::new();
        assert!(e.poll_batch(1, 64, |_| true).is_empty());
    }

    #[test]
    fn dropped_amount_requires_exact_hand_delta() {
        // whole stack dropped, slot empty
        assert_eq!(dropped_amount("diamond", 5, 5, None), Some(5));
        // one dropped from a stack of 5
        let after = HandAfter { item_key: "diamond", count: 4 };
        assert_eq!(dropped_amount("diamond", 5, 1, Some(after)), Some(1));
        // cancelled drop: hand unchanged
        let same = HandAfter { item_key: "diamond", count: 5 };
        assert_eq!(dropped_amount("diamond", 5, 1, Some(same)), None);
        // slot replaced by something else
        let other = HandAfter { item_key: "stone", count: 4 };
        assert_eq!(dropped_amount("diamond", 5, 1, Some(other)), None);
        // slot empty although items should remain
        assert_eq!(dropped_amount("diamond", 5, 1, None), None);
        // slot not empty although the whole stack was dropped
        assert_eq!(dropped_amount("diamond", 1, 1, Some(HandAfter { item_key: "diamond", count: 1 })), None);
        // nonsense counts
        assert_eq!(dropped_amount("diamond", 3, 4, None), None);
        assert_eq!(dropped_amount("diamond", 3, 0, None), None);
    }

    #[test]
    fn resolve_drop_needs_exactly_one_new_entity_near_the_eye() {
        let eye = [10.0, 65.0, 10.0];
        let before = [1u32, 2];
        // old entities do not count
        assert_eq!(resolve_drop(&[(1, eye), (2, eye)], &before, eye), Err(DropRejected::NoCandidate));
        // one new near
        assert_eq!(resolve_drop(&[(1, eye), (3, [10.5, 65.0, 10.5])], &before, eye), Ok(3));
        // one new far away does not count
        assert_eq!(resolve_drop(&[(3, [30.0, 65.0, 10.0])], &before, eye), Err(DropRejected::NoCandidate));
        // two new near: ambiguous
        assert_eq!(
            resolve_drop(&[(3, eye), (4, [10.5, 65.0, 10.0])], &before, eye),
            Err(DropRejected::Ambiguous)
        );
    }

    fn pd(created: u64) -> PendingDrop<()> {
        PendingDrop {
            player: 1,
            world: "world".into(),
            eye: [0.0; 3],
            item_key: "diamond".into(),
            event_count: 1,
            hand_before: 1,
            slot: 0,
            before_ids: Vec::new(),
            stack: (),
            created,
            merge_seen: false,
            jar: None,
        }
    }

    #[test]
    fn pending_drops_resolve_one_tick_later_and_expire() {
        let mut p: Pending<()> = Pending::new();
        let _ = p.push(pd(10));
        assert!(p.take_due(10).is_empty(), "not due in the same tick");
        let due = p.take_due(11);
        assert_eq!(due.len(), 1);
        assert!(due[0].1.is_ok());
        assert!(p.is_empty());
        let _ = p.push(pd(10));
        let due = p.take_due(20);
        assert_eq!(due.len(), 1);
        assert_eq!(due[0].1, Err(DropRejected::Expired));
    }

    #[test]
    fn requeued_drops_keep_their_age_and_expire() {
        let mut p: Pending<()> = Pending::new();
        let _ = p.push(pd(10));
        let due = p.take_due(11);
        let (d, _) = due.into_iter().next().unwrap();
        assert!(p.requeue(d).is_none());
        // due again on the next tick, expired after the TTL
        assert_eq!(p.take_due(12).len(), 1);
        let _ = p.push(pd(10));
        assert_eq!(p.take_due(10 + PENDING_DROP_TTL + 1)[0].1, Err(DropRejected::Expired));
    }

    #[test]
    fn pickup_flags_only_drops_of_that_item_near_the_picker() {
        let mut p: Pending<()> = Pending::new();
        let _ = p.push(pd(10)); // diamond at the origin, world "world"
        let mut other = pd(10);
        other.item_key = "stone".into();
        let _ = p.push(other);
        // a picker far away (e.g. a hopper-less player across the map) concerns nobody
        p.flag_pickup("diamond", Some(("world", [50.0, 0.0, 0.0])));
        // another world concerns nobody
        p.flag_pickup("diamond", Some(("other", [0.0, 0.0, 0.0])));
        let due = p.take_due(11);
        assert!(due.iter().all(|(d, _)| !d.merge_seen));
        for (d, _) in due {
            let _ = p.requeue(d);
        }
        // a picker within reach flags the drops of that item only
        p.flag_pickup("diamond", Some(("world", [3.0, 0.0, 0.0])));
        let due = p.take_due(12);
        assert!(due.iter().find(|(d, _)| d.item_key == "diamond").is_some_and(|(d, _)| d.merge_seen));
        assert!(due.iter().find(|(d, _)| d.item_key == "stone").is_some_and(|(d, _)| !d.merge_seen));
        for (d, _) in due {
            let _ = p.requeue(d);
        }
        // an unknown picker (a mob) flags every drop of the item
        let mut q: Pending<()> = Pending::new();
        let _ = q.push(pd(10));
        q.flag_pickup("diamond", None);
        assert!(q.take_due(11).iter().all(|(d, _)| d.merge_seen));
    }

    #[test]
    fn drop_progress_tells_not_yet_from_changed() {
        let full = HandAfter { item_key: "diamond", count: 5 };
        let rest = HandAfter { item_key: "diamond", count: 4 };
        let other = HandAfter { item_key: "stone", count: 5 };
        // 1 of 5 thrown, hand now 4: done
        assert_eq!(drop_progress("diamond", 5, 1, Some(rest)), DropProgress::Dropped(1));
        // the whole stack thrown, hand empty: done
        assert_eq!(drop_progress("diamond", 5, 5, None), DropProgress::Dropped(5));
        // the hand still holds the whole stack the event saw: the host has not taken it yet
        assert_eq!(drop_progress("diamond", 5, 1, Some(full)), DropProgress::NotYet);
        assert_eq!(drop_progress("diamond", 5, 5, Some(full)), DropProgress::NotYet);
        // anything else is a real change
        assert_eq!(drop_progress("diamond", 5, 1, Some(other)), DropProgress::Changed);
        assert_eq!(drop_progress("diamond", 5, 1, Some(HandAfter { item_key: "diamond", count: 3 })), DropProgress::Changed);
        assert_eq!(drop_progress("diamond", 5, 1, None), DropProgress::Changed);
        // a nonsensical event never waits
        assert_eq!(drop_progress("diamond", 5, 0, Some(full)), DropProgress::Changed);
        assert_eq!(drop_progress("diamond", 3, 4, Some(HandAfter { item_key: "diamond", count: 3 })), DropProgress::Changed);
    }

    #[test]
    fn event_log_names_only_the_entities_of_events_since_the_drop() {
        let mut log = EventLog::new();
        // an unrelated merge elsewhere does not concern entity 7
        log.record(10, 100, 101);
        assert!(!log.names(7, 10));
        // a merge naming 7 as survivor or as source does, from the tick of the drop on
        log.record(11, 7, 200);
        log.record(11, 300, 8);
        assert!(log.names(7, 10));
        assert!(log.names(8, 11));
        // events before the drop do not count
        assert!(!log.names(7, 12));
        assert!(!log.names(100, 11));
        // a single-entity (hopper) event names that entity
        log.record(12, 9, 9);
        assert!(log.names(9, 12));
    }

    #[test]
    fn event_log_forgets_old_events_and_is_conservative_when_full() {
        let mut log = EventLog::new();
        log.record(1, 5, 6);
        log.record(1 + EVENT_LOG_TTL + 1, 1, 2);
        assert_eq!(log.len(), 1, "the old entry was forgotten");
        // overflow within one tick: the lost entries make every later question answer "yes"
        let mut log = EventLog::new();
        for i in 0..=EVENT_LOG_CAP {
            log.record(100, i as i64, i as i64 + 1_000_000);
        }
        assert_eq!(log.len(), EVENT_LOG_CAP);
        assert!(log.names(4_000_000, 100), "an evicted entry may have named it");
        assert!(!log.names(4_000_000, 101), "but not for drops created after the overflow");
    }

    #[test]
    fn pending_is_capped() {
        let mut p: Pending<()> = Pending::new();
        let mut evicted = 0;
        for i in 0..(MAX_PENDING + 5) {
            if p.push(pd(i as u64)).is_some() {
                evicted += 1;
            }
        }
        assert_eq!(p.len(), MAX_PENDING);
        assert_eq!(evicted, 5);
    }

    #[test]
    fn jar_cannot_enter_itself_or_a_jar_it_contains() {
        // chain: 3 is inside 2, 2 is inside 1 (jar 1 holds jar 2 holds jar 3)
        let parent = |j: JarId| match j.as_u128() {
            3 => Some(jid(2)),
            2 => Some(jid(1)),
            _ => None,
        };
        // into itself
        assert!(would_cycle(jid(1), jid(1), parent));
        // jar 1 into jar 3: jar 3 is (transitively) inside jar 1 -> forbidden
        assert!(would_cycle(jid(1), jid(3), parent));
        assert!(would_cycle(jid(2), jid(3), parent));
        // jar 3 into jar 1: fine (jar 1 is not inside jar 3)
        assert!(!would_cycle(jid(3), jid(1), parent));
        // unrelated jar
        assert!(!would_cycle(jid(9), jid(3), parent));
        // a cycle in the chain itself forbids
        let cyc = |j: JarId| match j.as_u128() {
            5 => Some(jid(6)),
            6 => Some(jid(5)),
            _ => None,
        };
        assert!(would_cycle(jid(9), jid(5), cyc));
        // an endless chain is cut off
        let endless = |j: JarId| Some(JarId::from_u128(j.as_u128() + 1));
        assert!(would_cycle(jid(0xffff_ffff), jid(1), endless));
    }
}
