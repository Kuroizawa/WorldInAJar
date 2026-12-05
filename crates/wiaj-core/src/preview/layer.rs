//! The virtual display layer's bookkeeping (Plan 09 B1, B3, B4): which virtual entities exist,
//! which viewer's client currently has which of them, and the queued packets that will bring the
//! clients in line.
//!
//! The layer never sends anything and never calls the host; the plugin drains it once per tick
//! ([`Layer::drain`]) and turns the result into `send_packet` calls. Because every transition goes
//! through here, the bookkeeping is natively unit- and property-tested.
//!
//! Model: an entity (`E` is its payload) is *held* by every viewer that shows it (the spawn is
//! queued or sent) or whose remove is still queued. An id is returned to the allocator only when
//! its scene retired it **and** no viewer holds it any more, i.e. after every viewer was handed the
//! remove. Clients forget virtual entities on world change, respawn and relog, so [`Layer::forget`]
//! drops a viewer's state *without* queueing removes.

use std::collections::{HashMap, HashSet};
use std::hash::Hash;

use crate::preview::ids::IdAllocator;
use crate::preview::outbox::{Outbox, Packet};

/// One packet group to send, with the entity payload resolved.
#[derive(Clone, Debug, PartialEq)]
pub enum Out<E> {
    /// One *Remove Entities* packet for these ids.
    Remove(Vec<i32>),
    /// *Add Entity* + *Set Entity Data*.
    Spawn {
        /// Entity id.
        id: i32,
        /// Variant chosen when the spawn was queued.
        variant: u8,
        /// Entity payload.
        data: E,
    },
    /// *Set Entity Data* with the changed fields.
    Meta {
        /// Entity id.
        id: i32,
        /// Variant chosen when the update was queued.
        variant: u8,
        /// Entity payload.
        data: E,
    },
}

#[derive(Debug)]
struct Rec<E> {
    data: E,
    holders: u32,
    retired: bool,
}

#[derive(Debug)]
struct ViewerShown<S> {
    world: String,
    shown: HashMap<S, HashSet<i32>>,
}

/// Virtual entities, per-viewer shown state and the packet outbox.
#[derive(Debug)]
pub struct Layer<K, S, E> {
    ids: IdAllocator,
    entities: HashMap<i32, Rec<E>>,
    viewers: HashMap<K, ViewerShown<S>>,
    outbox: Outbox<K>,
}

impl<K, S, E> Default for Layer<K, S, E> {
    fn default() -> Self {
        Self {
            ids: IdAllocator::new(),
            entities: HashMap::new(),
            viewers: HashMap::new(),
            outbox: Outbox::default(),
        }
    }
}

impl<K: Copy + Eq + Hash, S: Copy + Eq + Hash, E: Clone> Layer<K, S, E> {
    /// Creates an empty layer (allocates nothing).
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Whether the layer holds no entity, no viewer state and no queued packet.
    #[must_use]
    pub fn is_idle(&self) -> bool {
        self.entities.is_empty() && self.viewers.is_empty() && self.outbox.is_empty()
    }

    /// Whether any packet is queued.
    #[must_use]
    pub fn has_queued(&self) -> bool {
        !self.outbox.is_empty()
    }

    /// Number of live entities (allocated and not yet freed).
    #[must_use]
    pub fn entity_count(&self) -> usize {
        self.entities.len()
    }

    /// Number of viewers with shown state.
    #[must_use]
    pub fn viewer_count(&self) -> usize {
        self.viewers.len()
    }

    /// Creates an entity; it is shown to nobody yet.
    pub fn alloc(&mut self, data: E) -> Option<i32> {
        let id = self.ids.alloc()?;
        self.entities.insert(
            id,
            Rec {
                data,
                holders: 0,
                retired: false,
            },
        );
        Some(id)
    }

    /// Payload of entity `id`.
    #[must_use]
    pub fn data(&self, id: i32) -> Option<&E> {
        self.entities.get(&id).map(|r| &r.data)
    }

    /// Mutable payload of entity `id` (the caller queues the matching [`Layer::meta`]).
    pub fn data_mut(&mut self, id: i32) -> Option<&mut E> {
        self.entities.get_mut(&id).map(|r| &mut r.data)
    }

    /// The scene no longer wants `id`: it is freed as soon as no viewer holds it.
    pub fn retire(&mut self, id: i32) {
        let free = match self.entities.get_mut(&id) {
            Some(rec) => {
                rec.retired = true;
                rec.holders == 0
            }
            None => false,
        };
        if free {
            self.entities.remove(&id);
            self.ids.free(id);
        }
    }

    fn release(&mut self, id: i32) {
        let free = match self.entities.get_mut(&id) {
            Some(rec) => {
                rec.holders = rec.holders.saturating_sub(1);
                rec.retired && rec.holders == 0
            }
            None => false,
        };
        if free {
            self.entities.remove(&id);
            self.ids.free(id);
        }
    }

    /// Viewer's world as recorded when it first got shown something.
    #[must_use]
    pub fn viewer_world(&self, viewer: K) -> Option<&str> {
        self.viewers.get(&viewer).map(|v| v.world.as_str())
    }

    /// Ids of `scene` the viewer's client has or will have.
    #[must_use]
    pub fn shown(&self, viewer: K, scene: S) -> Option<&HashSet<i32>> {
        self.viewers.get(&viewer)?.shown.get(&scene)
    }

    /// Whether `viewer` shows `id` of `scene`.
    #[must_use]
    pub fn is_shown(&self, viewer: K, scene: S, id: i32) -> bool {
        self.shown(viewer, scene).is_some_and(|s| s.contains(&id))
    }

    /// Queues spawns of `ids` (`(id, variant)` in send order) for `viewer`. Entities the viewer
    /// already shows, unknown or retired ones are skipped.
    pub fn show(&mut self, viewer: K, world: &str, scene: S, ids: impl IntoIterator<Item = (i32, u8)>) {
        for (id, variant) in ids {
            let Some(rec) = self.entities.get_mut(&id) else {
                continue;
            };
            if rec.retired {
                continue;
            }
            let vs = self.viewers.entry(viewer).or_insert_with(|| ViewerShown {
                world: world.to_owned(),
                shown: HashMap::new(),
            });
            if !vs.shown.entry(scene).or_default().insert(id) {
                continue;
            }
            rec.holders = rec.holders.saturating_add(1);
            self.outbox.queue_spawn(viewer, id, variant);
        }
    }

    /// Queues removes of those of `ids` that `viewer` shows in `scene`.
    pub fn hide(&mut self, viewer: K, scene: S, ids: &[i32]) {
        let Some(vs) = self.viewers.get_mut(&viewer) else {
            return;
        };
        let Some(set) = vs.shown.get_mut(&scene) else {
            return;
        };
        let to_remove: Vec<i32> = ids.iter().copied().filter(|id| set.remove(id)).collect();
        if set.is_empty() {
            vs.shown.remove(&scene);
        }
        if vs.shown.is_empty() {
            self.viewers.remove(&viewer);
        }
        if to_remove.is_empty() {
            return;
        }
        for id in self.outbox.queue_remove(viewer, &to_remove) {
            self.release(id);
        }
    }

    /// Queues removes of everything `viewer` shows of `scene`.
    pub fn hide_scene(&mut self, viewer: K, scene: S) {
        let ids: Vec<i32> = self
            .shown(viewer, scene)
            .map(|s| s.iter().copied().collect())
            .unwrap_or_default();
        self.hide(viewer, scene, &ids);
    }

    /// Queues an in-place metadata update of `id` if `viewer` shows it in `scene`.
    pub fn meta(&mut self, viewer: K, scene: S, id: i32, variant: u8) {
        if self.is_shown(viewer, scene, id) {
            self.outbox.queue_meta(viewer, id, variant);
        }
    }

    /// Drops all state of `viewer` **without** queueing removes: the client forgot every virtual
    /// entity (world change, respawn, relog) or is gone. Queued packets are discarded.
    pub fn forget(&mut self, viewer: K) {
        let dropped = self.outbox.drop_viewer(viewer);
        let shown: Vec<i32> = self
            .viewers
            .remove(&viewer)
            .map(|vs| vs.shown.into_values().flatten().collect())
            .unwrap_or_default();
        for id in shown {
            self.release(id);
        }
        for id in dropped.removes {
            self.release(id);
        }
    }

    /// Drops the state of `viewer` after a world change or respawn (plan 14 E1): like [`Self::forget`]
    /// the queued spawns are discarded, but every entity that was already **sent** is removed again
    /// with one batched remove packet. The client forgets its entities itself when the dimension
    /// packet reaches it, but the world-change event is handled up to a tick *after* that packet:
    /// whatever was sent in between (a spawn for the new surroundings) survives on the client, and
    /// the same ids would be spawned a second time once the quiet period is over. A remove of an id
    /// the client does not have is ignored by the client.
    pub fn forget_for_transition(&mut self, viewer: K) {
        let dropped = self.outbox.drop_viewer(viewer);
        let unsent: HashSet<i32> = dropped.spawns.iter().copied().collect();
        let shown: Vec<i32> = self
            .viewers
            .remove(&viewer)
            .map(|vs| vs.shown.into_values().flatten().collect())
            .unwrap_or_default();
        let mut removes: Vec<i32> = Vec::new();
        let mut seen: HashSet<i32> = HashSet::new();
        for id in shown {
            if unsent.contains(&id) {
                // never sent: nothing to remove, the holder goes away with the state
                self.release(id);
            } else if seen.insert(id) {
                // the show's hold is handed to the queued remove, which releases it when sent
                removes.push(id);
            }
        }
        for id in dropped.removes {
            // an already queued remove: its hold was dropped with the queue, hand it over again
            if seen.insert(id) {
                removes.push(id);
            }
        }
        if !removes.is_empty() {
            for id in self.outbox.queue_remove(viewer, &removes) {
                self.release(id);
            }
        }
    }

    /// Whether `viewer` has queued packets.
    #[must_use]
    pub fn has_pending(&self, viewer: K) -> bool {
        self.outbox.has_pending(viewer)
    }

    /// Viewers that have shown state or queued packets.
    #[must_use]
    pub fn viewer_ids(&self) -> Vec<K> {
        self.viewers.keys().copied().collect()
    }

    /// Hands out at most `budget` packets (see [`Outbox::drain`]) with the payloads resolved.
    /// Ids of drained removes are released here: the caller sends the returned packets right away.
    pub fn drain(&mut self, budget: u32, quantum: u32, out: &mut Vec<(K, Out<E>)>) -> u32 {
        let mut packets: Vec<(K, Packet)> = Vec::new();
        let used = self.outbox.drain(budget, quantum, &mut packets);
        for (k, p) in packets {
            match p {
                Packet::Remove(ids) => {
                    for id in &ids {
                        self.release(*id);
                    }
                    out.push((k, Out::Remove(ids)));
                }
                Packet::Spawn { id, variant } => {
                    if let Some(data) = self.data(id).cloned() {
                        out.push((k, Out::Spawn { id, variant, data }));
                    }
                }
                Packet::Meta { id, variant } => {
                    if let Some(data) = self.data(id).cloned() {
                        out.push((k, Out::Meta { id, variant, data }));
                    }
                }
            }
        }
        used
    }

    /// Checks the holder bookkeeping: every entity is held by exactly the viewers that show it
    /// plus the queued removes that still reference it, and a retired entity nobody holds is gone
    /// (tests and the plugin selftest; O(entities x viewers)).
    #[must_use]
    pub fn is_consistent(&self) -> bool {
        self.entities.iter().all(|(id, rec)| {
            let showing = self
                .viewers
                .values()
                .flat_map(|vs| vs.shown.values())
                .filter(|s| s.contains(id))
                .count();
            let showing = u32::try_from(showing).unwrap_or(u32::MAX);
            let want = showing.saturating_add(self.outbox.pending_remove_count(*id));
            rec.holders == want && !(rec.retired && rec.holders == 0)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    type L = Layer<u32, u32, &'static str>;
    type Client = HashMap<u32, HashSet<i32>>;

    /// Delivers every queued packet to a model of the clients and checks that no packet is
    /// nonsensical (duplicate spawn, remove or update of something the client does not have).
    fn drain_all(l: &mut L, client: &mut Client, budget: u32) {
        let mut guard = 0;
        while l.has_queued() {
            let mut out = Vec::new();
            l.drain(budget, 8, &mut out);
            for (k, o) in out {
                let set = client.entry(k).or_default();
                match o {
                    Out::Spawn { id, .. } => assert!(set.insert(id), "duplicate spawn of {id}"),
                    Out::Remove(ids) => {
                        for id in ids {
                            assert!(set.remove(&id), "remove of unknown {id}");
                        }
                    }
                    Out::Meta { id, .. } => assert!(set.contains(&id), "meta of unknown {id}"),
                }
            }
            guard += 1;
            assert!(guard < 10_000);
        }
    }

    #[test]
    fn show_hide_and_recycle() {
        let mut l: L = Layer::new();
        assert!(l.is_idle());
        let a = l.alloc("a").unwrap();
        let b = l.alloc("b").unwrap();
        l.show(1, "world", 7, [(a, 0), (b, 0)]);
        l.show(2, "world", 7, [(a, 0)]);
        l.show(1, "world", 7, [(a, 0)]); // already shown: no second spawn
        assert!(l.is_consistent());
        let mut client = Client::new();
        drain_all(&mut l, &mut client, 100);
        assert_eq!(client[&1], HashSet::from([a, b]));
        assert_eq!(client[&2], HashSet::from([a]));

        // Retired while held: kept until every viewer was handed the remove.
        l.retire(a);
        assert_eq!(l.entity_count(), 2);
        l.hide(1, 7, &[a]);
        assert!(l.is_consistent());
        l.retire(b);
        l.hide_scene(1, 7);
        l.hide_scene(2, 7);
        assert!(l.is_consistent());
        assert_eq!(l.entity_count(), 2, "removes are still queued");
        drain_all(&mut l, &mut client, 100);
        assert_eq!(l.entity_count(), 0);
        assert!(client.values().all(HashSet::is_empty));
        assert!(l.is_idle());
        let c = l.alloc("c").unwrap();
        assert!(c == a || c == b, "ids are recycled");
    }

    #[test]
    fn a_quick_leave_cancels_the_queued_spawns() {
        let mut l: L = Layer::new();
        let ids: Vec<i32> = (0..5).map(|_| l.alloc("x").unwrap()).collect();
        l.show(1, "w", 1, ids.iter().map(|i| (*i, 0)));
        l.hide_scene(1, 1);
        assert!(l.is_consistent());
        assert!(!l.has_queued(), "nothing was sent, nothing to remove");
        assert_eq!(l.viewer_count(), 0);
        for id in ids {
            l.retire(id);
        }
        assert!(l.is_idle());
    }

    #[test]
    fn forget_drops_state_without_removes_and_releases_ids() {
        let mut l: L = Layer::new();
        let a = l.alloc("a").unwrap();
        let b = l.alloc("b").unwrap();
        l.show(1, "w", 1, [(a, 0), (b, 0)]);
        let mut client = Client::new();
        drain_all(&mut l, &mut client, 100);
        l.hide(1, 1, &[a]); // remove queued
        l.show(1, "w", 2, [(b, 0)]);
        l.retire(a);
        l.retire(b);
        l.forget(1);
        client.remove(&1); // the client forgot the entities itself
        assert!(l.is_idle(), "no packet is queued for a forgotten viewer");
        assert!(l.is_consistent());
        assert!(l.viewer_world(1).is_none());
    }

    #[test]
    fn a_transition_removes_what_was_sent_so_ids_are_never_spawned_twice() {
        let mut l: L = Layer::new();
        let a = l.alloc("a").unwrap();
        let b = l.alloc("b").unwrap();
        let c = l.alloc("c").unwrap();
        l.show(1, "w", 1, [(a, 0), (b, 0)]);
        let mut client = Client::new();
        drain_all(&mut l, &mut client, 100);
        // c is queued but not yet sent; b has a queued remove
        l.hide(1, 1, &[b]);
        l.show(1, "w", 2, [(c, 0)]);
        // the world-change event arrives after the client already holds a and b
        l.forget_for_transition(1);
        assert!(l.is_consistent());
        // the same ids are shown again after the quiet period: no duplicate spawn, no unknown remove
        l.show(1, "w", 3, [(a, 0), (c, 0)]);
        drain_all(&mut l, &mut client, 100);
        assert_eq!(client[&1], HashSet::from([a, c]));
        assert!(l.is_consistent());
        l.retire(a);
        l.retire(b);
        l.retire(c);
        l.hide_scene(1, 3);
        drain_all(&mut l, &mut client, 100);
        assert!(l.is_idle());
    }

    #[test]
    fn meta_only_for_shown_entities_and_changes_collapse() {
        let mut l: L = Layer::new();
        let a = l.alloc("a").unwrap();
        l.meta(1, 1, a, 1); // not shown: ignored
        assert!(!l.has_queued());
        l.show(1, "w", 1, [(a, 0)]);
        l.meta(1, 1, a, 1); // spawn still queued: carried by the spawn
        let mut out = Vec::new();
        l.drain(100, 8, &mut out);
        assert_eq!(out.len(), 1);
        assert!(matches!(out[0].1, Out::Spawn { variant: 1, .. }));
        l.meta(1, 1, a, 0);
        l.meta(1, 1, a, 1);
        let mut out = Vec::new();
        l.drain(100, 8, &mut out);
        assert_eq!(out.len(), 1);
        assert!(matches!(out[0].1, Out::Meta { variant: 1, .. }));
    }

    /// Tiny deterministic generator (no external crates).
    struct Lcg(u64);
    impl Lcg {
        fn next(&mut self, n: u32) -> u32 {
            self.0 = self.0.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            ((self.0 >> 33) as u32) % n.max(1)
        }
    }

    #[test]
    fn random_operations_keep_clients_and_bookkeeping_in_agreement() {
        for seed in 0..40u64 {
            let mut rng = Lcg(seed + 1);
            let mut l: L = Layer::new();
            let mut client = Client::new();
            let mut live: Vec<i32> = Vec::new();
            for _ in 0..400 {
                match rng.next(9) {
                    0 | 1 => {
                        if let Some(id) = l.alloc("e") {
                            assert!(
                                !client.values().any(|s| s.contains(&id)),
                                "id {id} reused while a client still has it"
                            );
                            live.push(id);
                        }
                    }
                    2 | 3 => {
                        let v = rng.next(3);
                        let scene = rng.next(2);
                        let n = rng.next(6) as usize;
                        // An entity belongs to one scene (as in the plugin): scene = id parity.
                        let ids: Vec<(i32, u8)> = (0..n)
                            .filter_map(|_| live.get(rng.next(live.len() as u32) as usize).map(|i| (*i, 0u8)))
                            .filter(|(i, _)| (*i as u32 % 2) == scene)
                            .collect();
                        l.show(v, "w", scene, ids);
                    }
                    4 => {
                        let v = rng.next(3);
                        let scene = rng.next(2);
                        l.hide_scene(v, scene);
                    }
                    5 => {
                        let v = rng.next(3);
                        let scene = rng.next(2);
                        let ids: Vec<i32> = (0..3)
                            .filter_map(|_| live.get(rng.next(live.len() as u32) as usize).copied())
                            .filter(|i| (*i as u32 % 2) == scene)
                            .collect();
                        l.hide(v, scene, &ids);
                    }
                    6 => {
                        if !live.is_empty() {
                            let i = rng.next(live.len() as u32) as usize;
                            let id = live.swap_remove(i);
                            l.retire(id);
                        }
                    }
                    7 => {
                        let v = rng.next(3);
                        l.forget(v);
                        client.remove(&v);
                    }
                    _ => {
                        let mut out = Vec::new();
                        l.drain(rng.next(12) + 2, 4, &mut out);
                        for (k, o) in out {
                            let set = client.entry(k).or_default();
                            match o {
                                Out::Spawn { id, .. } => assert!(set.insert(id), "duplicate spawn"),
                                Out::Remove(ids) => {
                                    for id in ids {
                                        assert!(set.remove(&id), "remove of unknown");
                                    }
                                }
                                Out::Meta { id, .. } => assert!(set.contains(&id), "meta of unknown"),
                            }
                        }
                    }
                }
                assert!(l.is_consistent(), "seed {seed}");
            }
            // Quiesce: everything delivered, every client equals the shown state.
            drain_all(&mut l, &mut client, 64);
            for v in 0..3u32 {
                let mut want: HashSet<i32> = HashSet::new();
                for scene in 0..2u32 {
                    if let Some(s) = l.shown(v, scene) {
                        want.extend(s.iter().copied());
                    }
                }
                let got = client.get(&v).cloned().unwrap_or_default();
                assert_eq!(got, want, "seed {seed} viewer {v}");
            }
            // Tear everything down: nothing leaks.
            for id in live {
                l.retire(id);
            }
            for v in 0..3u32 {
                for scene in 0..2u32 {
                    l.hide_scene(v, scene);
                }
            }
            drain_all(&mut l, &mut client, 64);
            assert!(l.is_idle(), "seed {seed}: layer not idle after teardown");
            assert!(client.values().all(HashSet::is_empty), "seed {seed}");
        }
    }
}
