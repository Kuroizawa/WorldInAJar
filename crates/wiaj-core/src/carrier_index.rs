//! Pure jar location index ("where is each jar item right now?", Plan 07 C4, spec03 §B.12).
//!
//! Java searched the whole server on demand (`findCarrier`). Pumpkin can neither enumerate
//! containers / item entities nor afford the search, so the plugin keeps a [`Sighting`] per
//! jar, updated only from what it observes (events and a slow round-robin scan).
//!
//! # Merge rules ([`CarrierIndex::record`])
//!
//! * A sighting whose tick is **older** than the stored one never replaces it ("newer wins";
//!   equal ticks replace).
//! * [`Holder::Unknown`] never replaces a concrete holder younger than
//!   [`UNKNOWN_REPLACE_MIN_AGE_TICKS`] (200) ticks.
//! * Recording the identical holder again only refreshes the tick (no persistence needed).

use crate::ids::{JarId, PlayerId};
use serde_json::{Map, Value};
use std::collections::HashMap;

/// Age (ticks) a concrete sighting must reach before an `Unknown` sighting may replace it.
pub const UNKNOWN_REPLACE_MIN_AGE_TICKS: u64 = 200;

/// Where a jar item was last seen.
#[derive(Clone, Debug, PartialEq)]
pub enum Holder {
    /// In an online player's inventory (main, hotbar, armor, offhand, cursor).
    Player(PlayerId),
    /// In a player's ender chest.
    EnderChest(PlayerId),
    /// A dropped item entity at its last known position.
    ItemEntity {
        /// World name of the item entity.
        world: String,
        /// Last known position.
        pos: [f64; 3],
        /// UUID of the item entity when the plugin created or recognized it.
        entity: Option<u128>,
    },
    /// Inside a container block.
    Container {
        /// World name of the container.
        world: String,
        /// Block position of the container.
        pos: [i32; 3],
    },
    /// Somewhere the plugin cannot see (offline holder, unloaded chunk, nested container).
    Unknown,
}

impl Holder {
    /// Whether this is a concrete (not [`Holder::Unknown`]) holder.
    #[must_use]
    pub const fn is_concrete(&self) -> bool {
        !matches!(self, Self::Unknown)
    }
}

/// One observation of a jar item.
#[derive(Clone, Debug, PartialEq)]
pub struct Sighting {
    /// Where the item was seen.
    pub holder: Holder,
    /// Plugin tick counter of the observation. Session-relative: reset by
    /// [`CarrierIndex::rebase`] after a load because the counter restarts at 0.
    pub tick_epoch: u64,
}

/// Index of the last [`Sighting`] of every jar item.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct CarrierIndex {
    map: HashMap<JarId, Sighting>,
}

impl CarrierIndex {
    /// Creates an empty index.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Number of jars with a sighting.
    #[must_use]
    pub fn len(&self) -> usize {
        self.map.len()
    }

    /// Whether no sighting is stored.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.map.is_empty()
    }

    /// The stored sighting of `jar`.
    #[must_use]
    pub fn get(&self, jar: JarId) -> Option<&Sighting> {
        self.map.get(&jar)
    }

    /// Iterates over all sightings.
    pub fn iter(&self) -> impl Iterator<Item = (JarId, &Sighting)> {
        self.map.iter().map(|(&id, s)| (id, s))
    }

    /// Jars last seen in `player`'s inventory (`false`) or ender chest (`true`).
    #[must_use]
    pub fn held_by(&self, player: PlayerId) -> Vec<(JarId, bool)> {
        self.map
            .iter()
            .filter_map(|(&id, s)| match s.holder {
                Holder::Player(p) if p == player => Some((id, false)),
                Holder::EnderChest(p) if p == player => Some((id, true)),
                _ => None,
            })
            .collect()
    }

    /// Whether any jar is last seen as a dropped item entity (cheap pre-test of the pickup
    /// event handler).
    #[must_use]
    pub fn has_item_entities(&self) -> bool {
        self.map
            .values()
            .any(|s| matches!(s.holder, Holder::ItemEntity { .. }))
    }

    /// Records an observation applying the merge rules. Returns `true` when the stored
    /// sighting changed in a way that needs persisting (a tick-only refresh returns `false`).
    pub fn record(&mut self, jar: JarId, holder: Holder, tick: u64) -> bool {
        let Some(existing) = self.map.get_mut(&jar) else {
            self.map.insert(jar, Sighting { holder, tick_epoch: tick });
            return true;
        };
        if tick < existing.tick_epoch {
            return false;
        }
        if matches!(holder, Holder::Unknown)
            && existing.holder.is_concrete()
            && tick.saturating_sub(existing.tick_epoch) < UNKNOWN_REPLACE_MIN_AGE_TICKS
        {
            return false;
        }
        if existing.holder == holder {
            existing.tick_epoch = tick;
            return false;
        }
        *existing = Sighting { holder, tick_epoch: tick };
        true
    }

    /// Forgets `jar` (placed, deleted). Returns whether an entry existed.
    pub fn forget(&mut self, jar: JarId) -> bool {
        self.map.remove(&jar).is_some()
    }

    /// Keeps only the jars for which `keep` returns `true`; returns the number removed.
    pub fn retain_jars(&mut self, mut keep: impl FnMut(JarId) -> bool) -> usize {
        let before = self.map.len();
        self.map.retain(|&id, _| keep(id));
        before - self.map.len()
    }

    /// Sets every sighting's tick to `tick` (after loading from disk, the counter restarts).
    pub fn rebase(&mut self, tick: u64) {
        for s in self.map.values_mut() {
            s.tick_epoch = tick;
        }
    }

    /// Serializes to a JSON array sorted by jar id (deterministic).
    #[must_use]
    pub fn to_value(&self) -> Value {
        let mut rows: Vec<(&JarId, &Sighting)> = self.map.iter().collect();
        rows.sort_by(|a, b| a.0.cmp_by_string(b.0));
        Value::Array(
            rows.into_iter()
                .map(|(id, s)| {
                    let mut m = Map::new();
                    m.insert("jar".to_owned(), Value::from(id.to_string()));
                    m.insert("holder".to_owned(), holder_to_value(&s.holder));
                    Value::Object(m)
                })
                .collect(),
        )
    }

    /// Parses the array written by [`Self::to_value`]; invalid entries are skipped and counted.
    /// Every tick is 0 afterwards.
    #[must_use]
    pub fn from_value(value: &Value) -> (Self, usize) {
        let mut out = Self::new();
        let mut bad = 0usize;
        let Some(arr) = value.as_array() else {
            return (out, 1);
        };
        for item in arr {
            match parse_row(item) {
                Some((jar, holder)) => {
                    out.map.insert(jar, Sighting { holder, tick_epoch: 0 });
                }
                None => bad += 1,
            }
        }
        (out, bad)
    }
}

fn parse_row(item: &Value) -> Option<(JarId, Holder)> {
    let obj = item.as_object()?;
    let jar = JarId::parse(obj.get("jar")?.as_str()?)?;
    let holder = holder_from_value(obj.get("holder")?)?;
    Some((jar, holder))
}

fn holder_to_value(h: &Holder) -> Value {
    let mut m = Map::new();
    match h {
        Holder::Player(p) => {
            m.insert("kind".to_owned(), Value::from("player"));
            m.insert("player".to_owned(), Value::from(p.to_string()));
        }
        Holder::EnderChest(p) => {
            m.insert("kind".to_owned(), Value::from("ender_chest"));
            m.insert("player".to_owned(), Value::from(p.to_string()));
        }
        Holder::ItemEntity { world, pos, entity } => {
            m.insert("kind".to_owned(), Value::from("item"));
            m.insert("world".to_owned(), Value::from(world.as_str()));
            m.insert("pos".to_owned(), Value::from(pos.to_vec()));
            if let Some(e) = entity {
                m.insert("entity".to_owned(), Value::from(format!("{e:032x}")));
            }
        }
        Holder::Container { world, pos } => {
            m.insert("kind".to_owned(), Value::from("container"));
            m.insert("world".to_owned(), Value::from(world.as_str()));
            m.insert("pos".to_owned(), Value::from(pos.to_vec()));
        }
        Holder::Unknown => {
            m.insert("kind".to_owned(), Value::from("unknown"));
        }
    }
    Value::Object(m)
}

fn holder_from_value(v: &Value) -> Option<Holder> {
    let obj = v.as_object()?;
    match obj.get("kind")?.as_str()? {
        "player" => Some(Holder::Player(PlayerId::parse(obj.get("player")?.as_str()?)?)),
        "ender_chest" => Some(Holder::EnderChest(PlayerId::parse(obj.get("player")?.as_str()?)?)),
        "item" => {
            let world = crate::world_key::canonical(obj.get("world")?.as_str()?);
            let arr = obj.get("pos")?.as_array()?;
            let mut pos = [0.0f64; 3];
            if arr.len() != 3 {
                return None;
            }
            for (slot, e) in pos.iter_mut().zip(arr) {
                let n = e.as_f64()?;
                if !n.is_finite() {
                    return None;
                }
                *slot = n;
            }
            let entity = match obj.get("entity") {
                None | Some(Value::Null) => None,
                Some(e) => Some(u128::from_str_radix(e.as_str()?, 16).ok()?),
            };
            Some(Holder::ItemEntity { world, pos, entity })
        }
        "container" => {
            let world = crate::world_key::canonical(obj.get("world")?.as_str()?);
            let arr = obj.get("pos")?.as_array()?;
            if arr.len() != 3 {
                return None;
            }
            let mut pos = [0i32; 3];
            for (slot, e) in pos.iter_mut().zip(arr) {
                *slot = i32::try_from(e.as_i64()?).ok()?;
            }
            Some(Holder::Container { world, pos })
        }
        "unknown" => Some(Holder::Unknown),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn jar(n: u128) -> JarId {
        JarId::from_u128(n)
    }
    fn player(n: u128) -> PlayerId {
        PlayerId::from_u128(n)
    }

    #[test]
    fn first_sighting_is_stored() {
        let mut idx = CarrierIndex::new();
        assert!(idx.record(jar(1), Holder::Player(player(7)), 10));
        assert_eq!(idx.get(jar(1)).map(|s| s.tick_epoch), Some(10));
        assert_eq!(idx.len(), 1);
    }

    #[test]
    fn newer_sighting_wins_older_is_ignored() {
        let mut idx = CarrierIndex::new();
        idx.record(jar(1), Holder::Player(player(1)), 100);
        assert!(idx.record(jar(1), Holder::Player(player(2)), 150));
        assert_eq!(idx.get(jar(1)).map(|s| s.holder.clone()), Some(Holder::Player(player(2))));
        // older observation
        assert!(!idx.record(jar(1), Holder::Player(player(3)), 120));
        assert_eq!(idx.get(jar(1)).map(|s| s.holder.clone()), Some(Holder::Player(player(2))));
        // equal tick replaces
        assert!(idx.record(jar(1), Holder::Player(player(4)), 150));
    }

    #[test]
    fn unknown_never_replaces_a_young_concrete_holder() {
        let mut idx = CarrierIndex::new();
        idx.record(jar(1), Holder::Player(player(1)), 1000);
        assert!(!idx.record(jar(1), Holder::Unknown, 1000));
        assert!(!idx.record(jar(1), Holder::Unknown, 1199));
        assert!(idx.get(jar(1)).is_some_and(|s| s.holder.is_concrete()));
        // exactly 200 ticks old: may be replaced.
        assert!(idx.record(jar(1), Holder::Unknown, 1200));
        assert_eq!(idx.get(jar(1)).map(|s| s.holder.clone()), Some(Holder::Unknown));
    }

    #[test]
    fn concrete_replaces_unknown_immediately() {
        let mut idx = CarrierIndex::new();
        idx.record(jar(1), Holder::Unknown, 10);
        assert!(idx.record(jar(1), Holder::Container { world: "w".into(), pos: [1, 2, 3] }, 11));
    }

    #[test]
    fn identical_holder_refreshes_tick_without_requesting_a_save() {
        let mut idx = CarrierIndex::new();
        idx.record(jar(1), Holder::Player(player(1)), 10);
        assert!(!idx.record(jar(1), Holder::Player(player(1)), 50));
        assert_eq!(idx.get(jar(1)).map(|s| s.tick_epoch), Some(50));
        // a refreshed concrete holder shields against Unknown for another 200 ticks.
        assert!(!idx.record(jar(1), Holder::Unknown, 240));
    }

    #[test]
    fn item_entity_position_change_is_a_change() {
        let mut idx = CarrierIndex::new();
        let a = Holder::ItemEntity { world: "w".into(), pos: [1.0, 2.0, 3.0], entity: Some(5) };
        let b = Holder::ItemEntity { world: "w".into(), pos: [1.0, 2.0, 4.0], entity: Some(5) };
        idx.record(jar(1), a, 1);
        assert!(idx.record(jar(1), b, 2));
        assert!(idx.has_item_entities());
    }

    #[test]
    fn forget_and_retain() {
        let mut idx = CarrierIndex::new();
        idx.record(jar(1), Holder::Unknown, 1);
        idx.record(jar(2), Holder::Unknown, 1);
        idx.record(jar(3), Holder::Unknown, 1);
        assert!(idx.forget(jar(1)));
        assert!(!idx.forget(jar(1)));
        assert_eq!(idx.retain_jars(|id| id == jar(2)), 1);
        assert_eq!(idx.len(), 1);
        assert!(!idx.has_item_entities());
    }

    #[test]
    fn json_roundtrip_all_holder_kinds() {
        let mut idx = CarrierIndex::new();
        idx.record(jar(1), Holder::Player(player(11)), 5);
        idx.record(jar(2), Holder::EnderChest(player(12)), 5);
        idx.record(
            jar(3),
            Holder::ItemEntity { world: "world_nether".into(), pos: [1.5, -64.0, 1e6], entity: Some(u128::MAX - 3) },
            5,
        );
        idx.record(jar(4), Holder::ItemEntity { world: "w".into(), pos: [0.0, 0.0, 0.0], entity: None }, 5);
        idx.record(jar(5), Holder::Container { world: "w".into(), pos: [-3, 70, 99] }, 5);
        idx.record(jar(6), Holder::Unknown, 5);
        let value = idx.to_value();
        let (back, bad) = CarrierIndex::from_value(&value);
        assert_eq!(bad, 0);
        let mut expected = idx.clone();
        expected.rebase(0);
        assert_eq!(back, expected);
        // deterministic
        assert_eq!(idx.to_value(), value);
    }

    #[test]
    fn invalid_rows_are_skipped_and_counted() {
        let v: Value = serde_json::from_str(
            r#"[{"jar":"nope","holder":{"kind":"unknown"}},
                {"jar":"00000000-0000-0000-0000-000000000001","holder":{"kind":"bogus"}},
                {"jar":"00000000-0000-0000-0000-000000000002","holder":{"kind":"container","world":"w","pos":[1,2]}},
                {"jar":"00000000-0000-0000-0000-000000000003","holder":{"kind":"unknown"}}]"#,
        )
        .expect("json");
        let (idx, bad) = CarrierIndex::from_value(&v);
        assert_eq!(bad, 3);
        assert_eq!(idx.len(), 1);
        let (_, bad) = CarrierIndex::from_value(&Value::from(3));
        assert_eq!(bad, 1);
    }

    #[test]
    fn held_by_lists_inventory_and_ender_chest_jars_of_one_player() {
        let mut idx = CarrierIndex::new();
        idx.record(jar(1), Holder::Player(player(1)), 1);
        idx.record(jar(2), Holder::EnderChest(player(1)), 1);
        idx.record(jar(3), Holder::Player(player(2)), 1);
        idx.record(jar(4), Holder::Unknown, 1);
        let mut held = idx.held_by(player(1));
        held.sort();
        assert_eq!(held, vec![(jar(1), false), (jar(2), true)]);
        assert!(idx.held_by(player(9)).is_empty());
    }

    #[test]
    fn rebase_resets_all_ticks() {
        let mut idx = CarrierIndex::new();
        idx.record(jar(1), Holder::Unknown, 900);
        idx.rebase(0);
        assert_eq!(idx.get(jar(1)).map(|s| s.tick_epoch), Some(0));
    }

    #[test]
    fn legacy_bare_world_of_a_holder_means_the_overworld() {
        let v: Value = serde_json::from_str(
            r#"[{"jar":"00000000-0000-0000-0000-000000000002","tick":0,"holder":{"kind":"container","world":"world","pos":[1,2,3]}}]"#,
        )
        .expect("json");
        let (idx, bad) = CarrierIndex::from_value(&v);
        assert_eq!(bad, 0);
        match idx.get(jar(2)).map(|s| s.holder.clone()) {
            Some(Holder::Container { world, .. }) => assert_eq!(world, "world|minecraft:overworld"),
            other => panic!("unexpected {other:?}"),
        }
    }
}
