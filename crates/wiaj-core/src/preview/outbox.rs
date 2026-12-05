//! Per-tick packet budget with fairness across viewers (Plan 09 B3).
//!
//! Every preview packet goes through one [`Outbox`]: a queue per viewer of removes (batched into
//! one *Remove Entities* packet), in-place metadata updates and spawns (an *Add Entity* plus a
//! *Set Entity Data* packet). [`Outbox::drain`] hands out at most `budget` packets per tick:
//! removes first, then round-robin over the viewers with a per-turn quantum so one viewer with a
//! huge scene cannot starve the others. Spawns are sent in the order they were queued (the
//! caller sorts them nearest-to-the-viewer first).
//!
//! The outbox only holds ids and small variants; the plugin builds the actual packets from its
//! entity registry at send time.

use std::collections::{HashMap, HashSet, VecDeque};
use std::hash::Hash;

/// Packets of an [`Outbox::drain`] result.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Packet {
    /// One *Remove Entities* packet for all these ids.
    Remove(Vec<i32>),
    /// *Add Entity* + *Set Entity Data* of entity `id`.
    Spawn {
        /// Virtual entity id.
        id: i32,
        /// Entity-specific variant (the portal face's inset flag).
        variant: u8,
    },
    /// *Set Entity Data* with the changed fields of entity `id`.
    Meta {
        /// Virtual entity id.
        id: i32,
        /// Entity-specific variant.
        variant: u8,
    },
}

/// Budget cost of a [`Packet::Remove`] (one packet).
pub const COST_REMOVE: u32 = 1;
/// Budget cost of a [`Packet::Spawn`] (two packets).
pub const COST_SPAWN: u32 = 2;
/// Budget cost of a [`Packet::Meta`] (one packet).
pub const COST_META: u32 = 1;

impl Packet {
    /// Packets this entry puts on the wire.
    #[must_use]
    pub const fn cost(&self) -> u32 {
        match self {
            Self::Remove(_) => COST_REMOVE,
            Self::Spawn { .. } => COST_SPAWN,
            Self::Meta { .. } => COST_META,
        }
    }
}

#[derive(Debug, Default)]
struct Queue {
    removes: Vec<i32>,
    /// Spawn ids in send order; entries missing from `spawn_variant` were cancelled.
    spawns: VecDeque<i32>,
    spawn_variant: HashMap<i32, u8>,
    /// Meta ids in send order; entries missing from `meta_variant` were superseded.
    metas: VecDeque<i32>,
    meta_variant: HashMap<i32, u8>,
}

impl Queue {
    fn is_empty(&self) -> bool {
        self.removes.is_empty() && self.spawn_variant.is_empty() && self.meta_variant.is_empty()
    }

    fn front_spawn(&mut self) -> Option<(i32, u8)> {
        while let Some(&id) = self.spawns.front() {
            if let Some(&variant) = self.spawn_variant.get(&id) {
                return Some((id, variant));
            }
            self.spawns.pop_front();
        }
        None
    }

    fn front_meta(&mut self) -> Option<(i32, u8)> {
        while let Some(&id) = self.metas.front() {
            if let Some(&variant) = self.meta_variant.get(&id) {
                return Some((id, variant));
            }
            self.metas.pop_front();
        }
        None
    }
}

/// Ops a dropped viewer had pending, so the caller can release the entity references.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Dropped {
    /// Ids whose spawn was still queued.
    pub spawns: Vec<i32>,
    /// Ids whose remove was still queued.
    pub removes: Vec<i32>,
}

/// Packet queues of all viewers (keyed by `K`, a player id in the plugin).
#[derive(Debug)]
pub struct Outbox<K> {
    queues: HashMap<K, Queue>,
    order: Vec<K>,
    cursor: usize,
}

impl<K> Default for Outbox<K> {
    fn default() -> Self {
        Self {
            queues: HashMap::new(),
            order: Vec::new(),
            cursor: 0,
        }
    }
}

impl<K: Copy + Eq + Hash> Outbox<K> {
    /// Creates an empty outbox (allocates nothing).
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Whether no viewer has anything queued.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.queues.is_empty()
    }

    /// Number of viewers with queued work.
    #[must_use]
    pub fn viewer_count(&self) -> usize {
        self.queues.len()
    }

    /// Whether `viewer` has anything queued.
    #[must_use]
    pub fn has_pending(&self, viewer: K) -> bool {
        self.queues.contains_key(&viewer)
    }

    /// Whether a spawn of `id` is queued (not yet sent) for `viewer`.
    #[must_use]
    pub fn spawn_pending(&self, viewer: K, id: i32) -> bool {
        self.queues
            .get(&viewer)
            .is_some_and(|q| q.spawn_variant.contains_key(&id))
    }

    /// Total queued packets (cost units) of `viewer`.
    #[must_use]
    pub fn queued_cost(&self, viewer: K) -> u32 {
        self.queues.get(&viewer).map_or(0, |q| {
            let r = u32::from(!q.removes.is_empty()) * COST_REMOVE;
            let s = u32::try_from(q.spawn_variant.len()).unwrap_or(u32::MAX).saturating_mul(COST_SPAWN);
            let m = u32::try_from(q.meta_variant.len()).unwrap_or(u32::MAX).saturating_mul(COST_META);
            r.saturating_add(s).saturating_add(m)
        })
    }

    fn queue_mut(&mut self, viewer: K) -> &mut Queue {
        if !self.queues.contains_key(&viewer) {
            self.order.push(viewer);
        }
        self.queues.entry(viewer).or_default()
    }

    /// Queues a spawn. A spawn already queued only has its variant updated.
    pub fn queue_spawn(&mut self, viewer: K, id: i32, variant: u8) {
        let q = self.queue_mut(viewer);
        if q.spawn_variant.insert(id, variant).is_none() {
            q.spawns.push_back(id);
        }
    }

    /// Queues an in-place metadata update. If the entity's spawn is still queued the spawn carries
    /// the newest variant instead. Several updates of one entity collapse into the latest.
    pub fn queue_meta(&mut self, viewer: K, id: i32, variant: u8) {
        let q = self.queue_mut(viewer);
        if let Some(v) = q.spawn_variant.get_mut(&id) {
            *v = variant;
            return;
        }
        if q.meta_variant.insert(id, variant).is_none() {
            q.metas.push_back(id);
        }
    }

    /// Queues removes. Entities whose spawn is still queued are simply cancelled (nothing was
    /// sent, nothing is removed); their ids are returned so the caller can release them. All
    /// other ids are sent in one batched *Remove Entities* packet.
    #[must_use]
    pub fn queue_remove(&mut self, viewer: K, ids: &[i32]) -> Vec<i32> {
        let q = self.queue_mut(viewer);
        let mut cancelled = Vec::new();
        for &id in ids {
            q.meta_variant.remove(&id);
            if q.spawn_variant.remove(&id).is_some() {
                cancelled.push(id);
            } else {
                q.removes.push(id);
            }
        }
        self.prune(viewer);
        cancelled
    }

    /// Drops everything queued for `viewer` without sending (offline, world change, respawn).
    pub fn drop_viewer(&mut self, viewer: K) -> Dropped {
        let Some(q) = self.queues.remove(&viewer) else {
            return Dropped::default();
        };
        self.order.retain(|k| *k != viewer);
        if self.cursor >= self.order.len() {
            self.cursor = 0;
        }
        Dropped {
            spawns: q.spawn_variant.into_keys().collect(),
            removes: q.removes,
        }
    }

    fn prune(&mut self, viewer: K) {
        if self.queues.get(&viewer).is_some_and(Queue::is_empty) {
            self.queues.remove(&viewer);
            self.order.retain(|k| *k != viewer);
            if self.cursor >= self.order.len() {
                self.cursor = 0;
            }
        }
    }

    /// Hands out at most `budget` cost units of packets into `out`; returns the units used.
    ///
    /// Pass 1 flushes the batched removes of every viewer. Pass 2 serves the viewers round-robin,
    /// at most `quantum` units per turn (metadata updates before spawns), starting where the last
    /// call ran out of budget.
    pub fn drain(&mut self, budget: u32, quantum: u32, out: &mut Vec<(K, Packet)>) -> u32 {
        let n = self.order.len();
        if n == 0 || budget == 0 {
            return 0;
        }
        let quantum = quantum.max(COST_SPAWN);
        let mut used: u32 = 0;
        let start = self.cursor.min(n.saturating_sub(1));
        let mut next_key: Option<K> = None;

        // Pass 1: removes (one packet per viewer).
        for i in 0..n {
            let Some(&k) = self.order.get((start.saturating_add(i)) % n) else {
                continue;
            };
            let Some(q) = self.queues.get_mut(&k) else { continue };
            if q.removes.is_empty() {
                continue;
            }
            if used.saturating_add(COST_REMOVE) > budget {
                next_key = Some(k);
                break;
            }
            used = used.saturating_add(COST_REMOVE);
            out.push((k, Packet::Remove(std::mem::take(&mut q.removes))));
        }

        // Pass 2: round-robin metas and spawns.
        'rounds: while next_key.is_none() {
            let mut progressed = false;
            for i in 0..n {
                let Some(&k) = self.order.get((start.saturating_add(i)) % n) else {
                    continue;
                };
                let Some(q) = self.queues.get_mut(&k) else { continue };
                let mut turn: u32 = 0;
                while turn < quantum {
                    if let Some((id, variant)) = q.front_meta() {
                        if used.saturating_add(COST_META) > budget {
                            next_key = Some(k);
                            break 'rounds;
                        }
                        q.metas.pop_front();
                        q.meta_variant.remove(&id);
                        used = used.saturating_add(COST_META);
                        turn = turn.saturating_add(COST_META);
                        out.push((k, Packet::Meta { id, variant }));
                    } else if let Some((id, variant)) = q.front_spawn() {
                        if used.saturating_add(COST_SPAWN) > budget {
                            next_key = Some(k);
                            break 'rounds;
                        }
                        q.spawns.pop_front();
                        q.spawn_variant.remove(&id);
                        used = used.saturating_add(COST_SPAWN);
                        turn = turn.saturating_add(COST_SPAWN);
                        out.push((k, Packet::Spawn { id, variant }));
                    } else {
                        break;
                    }
                    progressed = true;
                }
                if used >= budget {
                    next_key = Some(k);
                    break 'rounds;
                }
            }
            if !progressed {
                break;
            }
        }

        // Forget finished viewers and keep the round-robin position.
        let queues = &self.queues;
        self.order
            .retain(|k| queues.get(k).is_some_and(|q| !q.is_empty()));
        let gone: Vec<K> = self
            .queues
            .iter()
            .filter(|(_, q)| q.is_empty())
            .map(|(k, _)| *k)
            .collect();
        for k in gone {
            self.queues.remove(&k);
        }
        self.cursor = next_key
            .and_then(|key| self.order.iter().position(|k| *k == key))
            .unwrap_or(0);
        used
    }

    /// How many queued removes (over all viewers) reference `id`.
    #[must_use]
    pub fn pending_remove_count(&self, id: i32) -> u32 {
        let n: usize = self
            .queues
            .values()
            .map(|q| q.removes.iter().filter(|r| **r == id).count())
            .sum();
        u32::try_from(n).unwrap_or(u32::MAX)
    }

    /// Ids of all spawns still queued for `viewer` (used when a scene is removed).
    #[must_use]
    pub fn pending_spawn_ids(&self, viewer: K) -> HashSet<i32> {
        self.queues
            .get(&viewer)
            .map(|q| q.spawn_variant.keys().copied().collect())
            .unwrap_or_default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn drain_all(o: &mut Outbox<u32>, budget: u32, quantum: u32) -> Vec<Vec<(u32, Packet)>> {
        let mut ticks = Vec::new();
        while !o.is_empty() {
            let mut out = Vec::new();
            let used = o.drain(budget, quantum, &mut out);
            assert!(used <= budget);
            assert!(!out.is_empty(), "no progress");
            ticks.push(out);
            assert!(ticks.len() < 100_000);
        }
        ticks
    }

    #[test]
    fn removes_come_first_in_one_batched_packet_then_spawns_in_queue_order() {
        let mut o: Outbox<u32> = Outbox::new();
        o.queue_spawn(1, 10, 0);
        o.queue_spawn(1, 11, 0);
        let cancelled = o.queue_remove(1, &[1, 2, 3]);
        assert!(cancelled.is_empty());
        o.queue_spawn(1, 12, 1);
        let mut out = Vec::new();
        let used = o.drain(100, 64, &mut out);
        assert_eq!(used, 1 + 3 * 2);
        assert_eq!(
            out,
            vec![
                (1, Packet::Remove(vec![1, 2, 3])),
                (1, Packet::Spawn { id: 10, variant: 0 }),
                (1, Packet::Spawn { id: 11, variant: 0 }),
                (1, Packet::Spawn { id: 12, variant: 1 }),
            ]
        );
        assert!(o.is_empty());
    }

    #[test]
    fn a_queued_spawn_is_cancelled_by_a_remove() {
        let mut o: Outbox<u32> = Outbox::new();
        o.queue_spawn(7, 5, 0);
        o.queue_spawn(7, 6, 0);
        let cancelled = o.queue_remove(7, &[5, 9]);
        assert_eq!(cancelled, vec![5]);
        let mut out = Vec::new();
        o.drain(100, 64, &mut out);
        assert_eq!(
            out,
            vec![
                (7, Packet::Remove(vec![9])),
                (7, Packet::Spawn { id: 6, variant: 0 })
            ]
        );
        // Only cancellations: nothing left to send, the queue is gone.
        let mut o2: Outbox<u32> = Outbox::new();
        o2.queue_spawn(1, 1, 0);
        assert_eq!(o2.queue_remove(1, &[1]), vec![1]);
        assert!(o2.is_empty());
    }

    #[test]
    fn metas_collapse_and_update_a_pending_spawn() {
        let mut o: Outbox<u32> = Outbox::new();
        o.queue_meta(1, 4, 0);
        o.queue_meta(1, 4, 1);
        o.queue_spawn(1, 8, 0);
        o.queue_meta(1, 8, 1); // spawn not sent yet: the spawn carries the newest variant
        let mut out = Vec::new();
        o.drain(100, 64, &mut out);
        assert_eq!(
            out,
            vec![
                (1, Packet::Meta { id: 4, variant: 1 }),
                (1, Packet::Spawn { id: 8, variant: 1 })
            ]
        );
    }

    #[test]
    fn budget_is_respected_and_resumes_next_tick() {
        let mut o: Outbox<u32> = Outbox::new();
        for id in 0..10 {
            o.queue_spawn(1, id, 0);
        }
        let mut out = Vec::new();
        assert_eq!(o.drain(7, 64, &mut out), 6, "an odd leftover unit cannot buy a 2-unit spawn");
        assert_eq!(out.len(), 3);
        let mut out2 = Vec::new();
        assert_eq!(o.drain(64, 64, &mut out2), 14);
        assert_eq!(out2.len(), 7);
        let ids: Vec<i32> = out
            .iter()
            .chain(out2.iter())
            .filter_map(|(_, p)| if let Packet::Spawn { id, .. } = p { Some(*id) } else { None })
            .collect();
        assert_eq!(ids, (0..10).collect::<Vec<_>>());
        assert_eq!(o.drain(0, 8, &mut out2), 0);
    }

    #[test]
    fn viewers_are_served_round_robin() {
        let mut o: Outbox<u32> = Outbox::new();
        for id in 0..100 {
            o.queue_spawn(1, id, 0);
            o.queue_spawn(2, 1000 + id, 0);
        }
        o.queue_spawn(3, 5000, 0);
        // 40 units per tick, 8 units per turn.
        let mut seen = HashMap::<u32, u32>::new();
        let mut out = Vec::new();
        o.drain(40, 8, &mut out);
        for (k, p) in &out {
            *seen.entry(*k).or_default() += p.cost();
        }
        assert!(seen.get(&1).copied().unwrap_or(0) >= 8);
        assert!(seen.get(&2).copied().unwrap_or(0) >= 8);
        assert_eq!(seen.get(&3).copied(), Some(2), "the small viewer is served in the first tick");

        // Whole run: every viewer's spawns arrive in their queue order, nobody starves for long.
        let ticks = drain_all(&mut o, 40, 8);
        let mut per_viewer: HashMap<u32, Vec<i32>> = HashMap::new();
        for t in &ticks {
            for (k, p) in t {
                if let Packet::Spawn { id, .. } = p {
                    per_viewer.entry(*k).or_default().push(*id);
                }
            }
        }
        let first: Vec<i32> = out
            .iter()
            .filter(|(k, _)| *k == 1)
            .filter_map(|(_, p)| if let Packet::Spawn { id, .. } = p { Some(*id) } else { None })
            .collect();
        let mut all1 = first;
        all1.extend(per_viewer.get(&1).cloned().unwrap_or_default());
        assert_eq!(all1, (0..100).collect::<Vec<_>>());
    }

    #[test]
    fn two_thousand_blocks_spawn_within_ceil_4096_over_budget_ticks() {
        for budget in [512u32, 100, 16, 700] {
            let mut o: Outbox<u32> = Outbox::new();
            for id in 0..2048 {
                o.queue_spawn(1, id, 0);
            }
            let ticks = drain_all(&mut o, budget, 64);
            let want = 4096u32.div_ceil(budget) as usize;
            // An odd budget wastes one unit per tick (a spawn costs 2).
            let slack = if budget % 2 == 1 { 4096 / (budget - 1) + 1 } else { want as u32 };
            assert!(ticks.len() <= slack as usize, "budget {budget}: {} ticks", ticks.len());
            if budget % 2 == 0 {
                assert_eq!(ticks.len(), want, "budget {budget}");
            }
        }
    }

    #[test]
    fn dropping_a_viewer_forgets_everything_and_reports_the_pending_ids() {
        let mut o: Outbox<u32> = Outbox::new();
        o.queue_spawn(1, 10, 0);
        o.queue_spawn(1, 11, 0);
        let _ = o.queue_remove(1, &[3]);
        o.queue_spawn(2, 20, 0);
        let mut d = o.drop_viewer(1);
        d.spawns.sort_unstable();
        assert_eq!(d, Dropped { spawns: vec![10, 11], removes: vec![3] });
        assert!(!o.has_pending(1));
        assert_eq!(o.drop_viewer(1), Dropped::default());
        let mut out = Vec::new();
        o.drain(10, 8, &mut out);
        assert_eq!(out, vec![(2, Packet::Spawn { id: 20, variant: 0 })]);
    }

    #[test]
    fn removes_are_not_starved_by_a_big_spawn_queue() {
        let mut o: Outbox<u32> = Outbox::new();
        for id in 0..500 {
            o.queue_spawn(1, id, 0);
        }
        let mut out = Vec::new();
        o.drain(16, 8, &mut out);
        let _ = o.queue_remove(2, &[900, 901]);
        let mut out2 = Vec::new();
        o.drain(16, 8, &mut out2);
        assert_eq!(out2.first(), Some(&(2, Packet::Remove(vec![900, 901]))));
    }

    #[test]
    fn idle_outbox_allocates_nothing_and_drains_nothing() {
        let mut o: Outbox<u32> = Outbox::new();
        let mut out = Vec::new();
        assert_eq!(o.drain(512, 64, &mut out), 0);
        assert!(out.is_empty() && o.is_empty());
        assert_eq!(o.viewer_count(), 0);
    }
}
