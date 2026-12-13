//! Pure bookkeeping of the preview mirrors (Plan 10 C): the persisted registry that makes
//! orphans removable after a crash, nearest-first source selection with caps, the round-robin
//! window of the per-tick movement budget and the exact pose comparison of §12.4.
//!
//! A mirror is a **real** scaled NPC entity, so the server saves it with its chunk. The registry
//! (`mirrors.json`) lists every live mirror (UUID, world, last position); after a crash every
//! entry of the previous run is an orphan and is removed through a deferred
//! `RemoveEntity` action.

use std::collections::HashMap;

use serde::{Deserialize, Serialize};

use crate::error::CoreError;

/// Namespace of the entity custom-data tag every mirror carries.
pub const TAG_NAMESPACE: &str = "worldinajar";
/// Key of the tag; its value is the source UUID (32 hex digits).
pub const TAG_KEY: &str = "mirror";
/// Mirror position updates per tick (Plan 10 C4).
pub const MAX_MOVES_PER_TICK: usize = 128;
/// Ticks between property refreshes of a mirror (equipment, name, flags; Plan 10 C2).
pub const PROPS_REFRESH_TICKS: u64 = 20;
/// Ticks between sweeps for tagged entities that are not in the live table (Plan 10 C5).
pub const SWEEP_TICKS: u64 = 200;
/// Pitch of a sleeping body (spec04 §12.5).
pub const SLEEPER_PITCH: f32 = 90.0;

/// Direction of a mirror relative to the jar.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Dir {
    /// Something inside the jar, shown as a miniature in the outside world (scale `1/S`).
    Out,
    /// Something outside the jar, shown as a giant inside (scale `S`).
    In,
}

/// 32 lowercase hex digits of a UUID.
#[must_use]
pub fn uuid_hex(uuid: (u64, u64)) -> String {
    format!("{:016x}{:016x}", uuid.0, uuid.1)
}

/// Parses [`uuid_hex`] output (dashes are accepted).
#[must_use]
pub fn uuid_from_hex(s: &str) -> Option<(u64, u64)> {
    let clean: String = s.chars().filter(|c| *c != '-').collect();
    if clean.len() != 32 || !clean.is_ascii() {
        return None;
    }
    let high = u64::from_str_radix(clean.get(..16)?, 16).ok()?;
    let low = u64::from_str_radix(clean.get(16..)?, 16).ok()?;
    Some((high, low))
}

/// Entity types that are never mirrored (spec04 §13.2 `eligible`: no displays, no mannequins, no
/// dropped items, no item frames) plus the plugin-internal helpers `marker` and `interaction`.
/// `key` is the registry key (`minecraft:cow`).
#[must_use]
pub fn is_mirrorable_type(key: &str) -> bool {
    let name = key.strip_prefix("minecraft:").unwrap_or(key);
    !matches!(
        name,
        "item"
            | "item_frame"
            | "glow_item_frame"
            | "block_display"
            | "item_display"
            | "text_display"
            | "mannequin"
            | "marker"
            | "interaction"
            | "player"
            | "experience_orb"
            | "lightning_bolt"
    )
}

// ---------------------------------------------------------------------------------------------
// Registry
// ---------------------------------------------------------------------------------------------

/// One live mirror as persisted.
#[derive(Clone, Debug, PartialEq)]
pub struct RegistryEntry {
    /// Entity UUID.
    pub uuid: (u64, u64),
    /// World the mirror lives in.
    pub world: String,
    /// Last known position.
    pub pos: [f64; 3],
}

#[derive(Serialize, Deserialize)]
struct WireEntry {
    uuid: String,
    world: String,
    pos: [f64; 3],
}

#[derive(Serialize, Deserialize)]
struct WireRegistry {
    version: u32,
    #[serde(default)]
    mirrors: Vec<WireEntry>,
}

/// The persisted set of live mirrors.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Registry {
    entries: HashMap<(u64, u64), RegistryEntry>,
    dirty: bool,
}

fn chunk(p: [f64; 3]) -> (i64, i64) {
    ((p[0] / 16.0).floor() as i64, (p[2] / 16.0).floor() as i64)
}

impl Registry {
    /// Creates an empty registry.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Number of registered mirrors.
    #[must_use]
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Whether nothing is registered.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Whether `uuid` is registered.
    #[must_use]
    pub fn contains(&self, uuid: (u64, u64)) -> bool {
        self.entries.contains_key(&uuid)
    }

    /// Registers (or replaces) a mirror; always dirty.
    pub fn upsert(&mut self, uuid: (u64, u64), world: &str, pos: [f64; 3]) {
        self.entries.insert(
            uuid,
            RegistryEntry {
                uuid,
                world: world.to_owned(),
                pos,
            },
        );
        self.dirty = true;
    }

    /// Records the new position of a registered mirror. Only a chunk change (or a first move of
    /// more than 8 blocks) is worth a save: the position is only used to find the chunk the
    /// orphan sits in. Returns whether the entry was marked dirty.
    pub fn set_pos(&mut self, uuid: (u64, u64), pos: [f64; 3]) -> bool {
        let Some(e) = self.entries.get_mut(&uuid) else {
            return false;
        };
        if chunk(e.pos) == chunk(pos) {
            return false;
        }
        e.pos = pos;
        self.dirty = true;
        true
    }

    /// Removes a mirror; returns whether it was registered.
    pub fn remove(&mut self, uuid: (u64, u64)) -> bool {
        let had = self.entries.remove(&uuid).is_some();
        self.dirty |= had;
        had
    }

    /// All entries (unspecified order).
    pub fn iter(&self) -> impl Iterator<Item = &RegistryEntry> {
        self.entries.values()
    }

    /// Removes and returns every entry (the orphans of the previous run).
    pub fn drain(&mut self) -> Vec<RegistryEntry> {
        let all: Vec<RegistryEntry> = self.entries.drain().map(|(_, e)| e).collect();
        self.dirty = true;
        all
    }

    /// Returns whether the registry changed since the last call and clears the flag.
    pub fn take_dirty(&mut self) -> bool {
        std::mem::take(&mut self.dirty)
    }

    /// Marks the registry as unsaved (a failed write).
    pub fn mark_dirty(&mut self) {
        self.dirty = true;
    }

    /// Serializes to the `mirrors.json` document (entries sorted by UUID, so equal registries
    /// produce equal bytes).
    pub fn to_json(&self) -> Result<String, CoreError> {
        let mut list: Vec<&RegistryEntry> = self.entries.values().collect();
        list.sort_by_key(|e| e.uuid);
        let doc = WireRegistry {
            version: 1,
            mirrors: list
                .into_iter()
                .map(|e| WireEntry {
                    uuid: uuid_hex(e.uuid),
                    world: e.world.clone(),
                    pos: e.pos,
                })
                .collect(),
        };
        serde_json::to_string_pretty(&doc).map_err(|e| CoreError::Parse(e.to_string()))
    }

    /// Parses a `mirrors.json` document. Entries with a malformed UUID are skipped; an
    /// unsupported version or a syntax error fails (the caller quarantines the file).
    pub fn from_json(raw: &str) -> Result<Self, CoreError> {
        let doc: WireRegistry = serde_json::from_str(raw).map_err(|e| CoreError::Parse(e.to_string()))?;
        if doc.version != 1 {
            return Err(CoreError::Parse(format!("unsupported mirrors.json version {}", doc.version)));
        }
        let mut r = Self::new();
        for e in doc.mirrors {
            if let Some(uuid) = uuid_from_hex(&e.uuid) {
                r.entries.insert(
                    uuid,
                    RegistryEntry {
                        uuid,
                        world: crate::world_key::canonical(&e.world),
                        pos: e.pos,
                    },
                );
            }
        }
        r.dirty = false;
        Ok(r)
    }
}

// ---------------------------------------------------------------------------------------------
// Selection, round robin, pose
// ---------------------------------------------------------------------------------------------

/// The `cap` candidates with the smallest key, nearest first; ties keep their input order and
/// non-finite keys go last.
#[must_use]
pub fn select_nearest<T>(mut candidates: Vec<(f64, T)>, cap: usize) -> Vec<T> {
    candidates.sort_by(|a, b| a.0.total_cmp(&b.0));
    let key_ok = |k: f64| k.is_finite();
    // total_cmp puts NaN after +inf on the positive side; keep finite ones first explicitly.
    candidates.sort_by_key(|(k, _)| !key_ok(*k));
    candidates.into_iter().take(cap).map(|(_, t)| t).collect()
}

/// The next window of a round-robin pass over `len` items: at most `cap` indices starting at
/// `start` (wrapping), and the cursor for the next call.
#[must_use]
pub fn round_robin(len: usize, start: usize, cap: usize) -> (Vec<usize>, usize) {
    if len == 0 || cap == 0 {
        return (Vec::new(), 0);
    }
    let start = start % len;
    let n = len.min(cap);
    let idx: Vec<usize> = (0..n).map(|i| (start + i) % len).collect();
    (idx, (start + n) % len)
}

/// Position and rotation of a source as last applied to its mirror; compared **exactly**
/// (spec04 §12.4: no epsilon).
#[derive(Copy, Clone, Debug, PartialEq)]
pub struct Pose {
    /// Position.
    pub pos: [f64; 3],
    /// Yaw in degrees.
    pub yaw: f32,
    /// Pitch in degrees.
    pub pitch: f32,
}

impl Pose {
    /// Bit-exact equality (so `NaN == NaN` does not cause a resend every tick).
    #[must_use]
    pub fn same(&self, other: &Self) -> bool {
        self.pos.iter().zip(other.pos).all(|(a, b)| a.to_bits() == b.to_bits())
            && self.yaw.to_bits() == other.yaw.to_bits()
            && self.pitch.to_bits() == other.pitch.to_bits()
    }
}

/// Whether the half-open box `[min, max)` contains `p` (x, y, z).
#[must_use]
pub fn in_box(p: [f64; 3], min: [f64; 3], max: [f64; 3]) -> bool {
    p.iter()
        .zip(min.iter().zip(max.iter()))
        .all(|(v, (lo, hi))| v >= lo && v < hi)
}

// ---------------------------------------------------------------------------------------------
// The visible state of a mirrored player (plan 17 phase 5)
// ---------------------------------------------------------------------------------------------

/// Body poses a mannequin can show (vanilla `Mannequin.VALID_POSES`); every other pose of a source
/// is shown as [`BodyPose::Standing`].
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash, Default)]
pub enum BodyPose {
    /// Upright.
    #[default]
    Standing,
    /// Sneaking (or forced to crouch under a low ceiling).
    Crouching,
    /// Swimming, or crawling through a one block gap.
    Swimming,
    /// Gliding with an elytra.
    FallFlying,
    /// Lying in a bed.
    Sleeping,
}

/// What a viewer can see of a player, read from the source and copied to its mirror.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Default)]
pub struct Look {
    /// Body pose (the host's own pose of the player, so a forced crouch counts too).
    pub pose: BodyPose,
    /// Sneaking flag (dims the name tag on the client).
    pub sneaking: bool,
    /// Sprinting flag.
    pub sprinting: bool,
    /// Swimming flag.
    pub swimming: bool,
    /// Elytra flag.
    pub gliding: bool,
    /// Invisible (potion or `/effect`).
    pub invisible: bool,
    /// Glowing outline.
    pub glowing: bool,
    /// Burning.
    pub burning: bool,
}

impl Look {
    /// The look a mirror in direction `dir` shows for a source that looks like `self`.
    ///
    /// A miniature (`Dir::Out`) never sprints: the client spawns sprint particles at full size at
    /// the feet of a sprinting entity, which would bury a mirror at scale `1/S`.
    #[must_use]
    pub fn for_mirror(self, dir: Dir) -> Self {
        Self {
            sprinting: self.sprinting && dir == Dir::In,
            ..self
        }
    }
}

/// Which setters a mirror needs to go from `old` (what it shows, `None` for a fresh entity that
/// shows the defaults) to `new`.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Default)]
#[allow(clippy::struct_excessive_bools)]
pub struct LookChange {
    /// `set-pose`.
    pub pose: bool,
    /// The entity flags (`set-sneaking`, `set-sprinting`, `set-swimming`, `set-fall-flying`,
    /// `set-invisible`, `set-glowing`), each only when it differs.
    pub sneaking: bool,
    /// See [`LookChange::sneaking`].
    pub sprinting: bool,
    /// See [`LookChange::sneaking`].
    pub swimming: bool,
    /// See [`LookChange::sneaking`].
    pub gliding: bool,
    /// See [`LookChange::sneaking`].
    pub invisible: bool,
    /// See [`LookChange::sneaking`].
    pub glowing: bool,
    /// Fire (`set-fire-ticks`): the host recomputes the burning flag from the fire ticks every
    /// tick, so a burning mirror is given fire ticks, not the flag.
    pub burning: bool,
}

impl LookChange {
    /// Number of setters to call.
    #[must_use]
    pub fn count(&self) -> u32 {
        [
            self.pose,
            self.sneaking,
            self.sprinting,
            self.swimming,
            self.gliding,
            self.invisible,
            self.glowing,
            self.burning,
        ]
        .iter()
        .map(|b| u32::from(*b))
        .sum()
    }

    /// Whether nothing has to be called.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.count() == 0
    }
}

/// The setters between two looks (see [`LookChange`]).
#[must_use]
pub fn look_change(old: Option<Look>, new: Look) -> LookChange {
    let o = old.unwrap_or_default();
    LookChange {
        pose: o.pose != new.pose,
        sneaking: o.sneaking != new.sneaking,
        sprinting: o.sprinting != new.sprinting,
        swimming: o.swimming != new.swimming,
        gliding: o.gliding != new.gliding,
        invisible: o.invisible != new.invisible,
        glowing: o.glowing != new.glowing,
        burning: o.burning != new.burning,
    }
}

/// Fire ticks given to the mirror of a burning source on each refresh (longer than the refresh
/// period, so the flames do not flicker between two refreshes; `0` puts them out).
pub const MIRROR_FIRE_TICKS: i32 = 40;

/// Whether the name of a mirrored player is shown over its mirror: only when the server owner
/// turned names on (`preview.markers.names`), and never for an invisible player (a floating name
/// over an invisible body would give the player away, as a hologram does).
#[must_use]
pub fn name_shown(names_enabled: bool, look: Look) -> bool {
    names_enabled && !look.invisible
}

/// Ticks after an event (sneak, sprint, glide, swim, held item) at which the state of the source
/// is read again. The host changes the pose in the player's own tick after the event, so one
/// read right after the event could still see the old pose; the second one catches it.
pub const EVENT_RECHECK_TICKS: [u64; 2] = [1, 4];

/// Sources whose visible state changed, by the tick at which they should be read again (filled by
/// the event handlers, emptied by the mirror tick within its budget).
#[derive(Clone, Debug)]
pub struct RecheckQueue<K: std::hash::Hash + Eq + Copy> {
    due: HashMap<K, Vec<u64>>,
}

impl<K: std::hash::Hash + Eq + Copy> Default for RecheckQueue<K> {
    fn default() -> Self {
        Self { due: HashMap::new() }
    }
}

impl<K: std::hash::Hash + Eq + Copy + Ord> RecheckQueue<K> {
    /// Schedules the reads of [`EVENT_RECHECK_TICKS`] after `now` (a mark while reads are pending
    /// replaces them, so a burst of events costs two reads, not two per event).
    pub fn mark(&mut self, key: K, now: u64) {
        self.due
            .insert(key, EVENT_RECHECK_TICKS.iter().map(|d| now.saturating_add(*d)).collect());
    }

    /// Up to `cap` keys with a read due at `now` (smallest key first, stable), each read
    /// consumed. Keys over the cap stay due for the next tick.
    pub fn take_due(&mut self, now: u64, cap: usize) -> Vec<K> {
        let mut keys: Vec<K> = self
            .due
            .iter()
            .filter(|(_, t)| t.iter().any(|x| *x <= now))
            .map(|(k, _)| *k)
            .collect();
        keys.sort_unstable();
        keys.truncate(cap);
        for k in &keys {
            if let Some(t) = self.due.get_mut(k) {
                // One read covers every read due by now.
                t.retain(|x| *x > now);
                if t.is_empty() {
                    self.due.remove(k);
                }
            }
        }
        keys
    }

    /// Forgets `key`.
    pub fn forget(&mut self, key: &K) {
        self.due.remove(key);
    }

    /// Number of keys with pending reads.
    #[must_use]
    pub fn len(&self) -> usize {
        self.due.len()
    }

    /// Whether nothing is pending.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.due.is_empty()
    }
}

/// Range (blocks) within which a client draws name tags; players this close to a mannequin in
/// its world get the per-viewer metadata packet that hides its label, viewers or not.
pub const LABEL_RANGE: f64 = 64.0;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn uuid_hex_roundtrips_and_rejects_garbage() {
        let u = (0x0011_2233_4455_6677, 0x8899_aabb_ccdd_eeff);
        let h = uuid_hex(u);
        assert_eq!(h, "00112233445566778899aabbccddeeff");
        assert_eq!(uuid_from_hex(&h), Some(u));
        assert_eq!(uuid_from_hex("00112233-4455-6677-8899-aabbccddeeff"), Some(u));
        assert_eq!(uuid_from_hex("xyz"), None);
        assert_eq!(uuid_from_hex(&h[..31]), None);
        assert_eq!(uuid_from_hex(&"g".repeat(32)), None);
        assert_eq!(uuid_from_hex("é0112233445566778899aabbccddeef"), None);
    }

    #[test]
    fn eligible_types_follow_the_java_exclusions() {
        for key in ["minecraft:cow", "minecraft:zombie", "minecraft:armor_stand", "villager"] {
            assert!(is_mirrorable_type(key), "{key}");
        }
        for key in [
            "minecraft:item",
            "minecraft:item_frame",
            "minecraft:glow_item_frame",
            "minecraft:block_display",
            "minecraft:text_display",
            "minecraft:item_display",
            "minecraft:mannequin",
            "minecraft:player",
        ] {
            assert!(!is_mirrorable_type(key), "{key}");
        }
    }

    #[test]
    fn registry_roundtrip_dirty_flags_and_drain() {
        let mut r = Registry::new();
        assert!(r.is_empty() && !r.take_dirty());
        let a = (1, 2);
        let b = (3, 4);
        r.upsert(a, "world|minecraft:overworld", [10.5, 64.0, -3.5]);
        r.upsert(b, "wiaj_interior", [-100.0, 70.0, 5000.0]);
        assert_eq!(r.len(), 2);
        assert!(r.take_dirty() && !r.take_dirty());
        // moving inside the chunk is free, crossing a chunk border dirties
        assert!(!r.set_pos(a, [11.5, 64.0, -3.0]));
        assert!(!r.take_dirty());
        assert!(r.set_pos(a, [30.0, 64.0, -3.0]));
        assert!(r.take_dirty());
        assert!(!r.set_pos((9, 9), [0.0; 3]));
        let json = r.to_json().unwrap();
        let back = Registry::from_json(&json).unwrap();
        assert_eq!(back.len(), 2);
        assert_eq!(back.to_json().unwrap(), json, "stable bytes");
        assert!(!back.clone().take_dirty());
        let mut orphans = back.clone().drain();
        orphans.sort_by_key(|e| e.uuid);
        assert_eq!(orphans[0].world, "world|minecraft:overworld");
        assert_eq!(orphans[0].pos, [30.0, 64.0, -3.0]);
        assert_eq!(orphans[1].uuid, b);
        let mut d = back;
        assert_eq!(d.drain().len(), 2);
        assert!(d.is_empty() && d.take_dirty());
        assert!(r.remove(a) && !r.remove(a));
    }

    #[test]
    fn registry_parsing_is_tolerant_but_strict_on_syntax_and_version() {
        let ok = r#"{"version":1,"mirrors":[{"uuid":"zz","world":"w","pos":[0,0,0]},{"uuid":"00000000000000010000000000000002","world":"w","pos":[1,2,3]}]}"#;
        let r = Registry::from_json(ok).unwrap();
        assert_eq!(r.len(), 1);
        assert!(r.contains((1, 2)));
        assert!(Registry::from_json("{").is_err());
        assert!(Registry::from_json(r#"{"version":2,"mirrors":[]}"#).is_err());
        assert!(Registry::from_json(r#"{"version":1}"#).unwrap().is_empty());
    }

    #[test]
    fn nearest_selection_caps_and_keeps_ties_stable() {
        let c = vec![(5.0, 'e'), (1.0, 'a'), (3.0, 'c'), (1.0, 'b'), (f64::NAN, 'z'), (2.0, 'x')];
        assert_eq!(select_nearest(c.clone(), 3), vec!['a', 'b', 'x']);
        assert_eq!(select_nearest(c.clone(), 0), Vec::<char>::new());
        assert_eq!(select_nearest(c, 99), vec!['a', 'b', 'x', 'c', 'e', 'z']);
    }

    #[test]
    fn round_robin_covers_everything_and_wraps() {
        assert_eq!(round_robin(0, 5, 3), (vec![], 0));
        assert_eq!(round_robin(5, 0, 3), (vec![0, 1, 2], 3));
        assert_eq!(round_robin(5, 3, 3), (vec![3, 4, 0], 1));
        assert_eq!(round_robin(2, 1, 128), (vec![1, 0], 1));
        // A budget smaller than the table visits every item within ceil(len / cap) calls.
        let mut cursor = 0;
        let mut seen = std::collections::HashSet::new();
        for _ in 0..4 {
            let (idx, next) = round_robin(10, cursor, 3);
            cursor = next;
            seen.extend(idx);
        }
        assert_eq!(seen.len(), 10);
    }

    #[test]
    fn pose_comparison_is_bit_exact() {
        let a = Pose {
            pos: [1.0, 2.0, 3.0],
            yaw: 90.0,
            pitch: 0.0,
        };
        assert!(a.same(&a));
        let mut b = a;
        b.pos[1] = 2.000_000_000_000_000_4;
        assert!(!a.same(&b));
        let mut n = a;
        n.yaw = f32::NAN;
        assert!(n.same(&n));
        let mut z = a;
        z.pitch = -0.0;
        assert!(!a.same(&z));
    }

    #[test]
    fn box_test_is_half_open() {
        assert!(in_box([0.0, 0.0, 0.0], [0.0; 3], [1.0; 3]));
        assert!(!in_box([1.0, 0.5, 0.5], [0.0; 3], [1.0; 3]));
        assert!(!in_box([f64::NAN, 0.5, 0.5], [0.0; 3], [1.0; 3]));
    }

    #[test]
    fn legacy_bare_world_of_a_registry_entry_means_the_overworld() {
        let legacy = r#"{"version":1,"mirrors":[{"uuid":"00000000000000010000000000000002","world":"world","pos":[1,2,3]}]}"#;
        let mut r = Registry::from_json(legacy).unwrap();
        let orphans = r.drain();
        assert_eq!(orphans.first().map(|e| e.world.as_str()), Some("world|minecraft:overworld"));
    }
    #[test]
    fn a_miniature_never_sprints_and_the_change_lists_only_what_differs() {
        let src = Look {
            pose: BodyPose::Crouching,
            sneaking: true,
            sprinting: true,
            ..Look::default()
        };
        assert!(!src.for_mirror(Dir::Out).sprinting);
        assert!(src.for_mirror(Dir::In).sprinting);
        // A fresh mirror shows the defaults: only the differing setters are called.
        let c = look_change(None, src.for_mirror(Dir::Out));
        assert!(c.pose && c.sneaking && !c.sprinting && !c.burning);
        assert_eq!(c.count(), 2);
        assert!(look_change(Some(src), src).is_empty());
        let burning = Look { burning: true, ..src };
        let c = look_change(Some(src), burning);
        assert_eq!(c.count(), 1);
        assert!(c.burning);
        assert!(look_change(None, Look::default()).is_empty(), "a standing idle player costs no setter");
    }

    #[test]
    fn names_are_off_by_default_and_never_shown_over_an_invisible_player() {
        let seen = Look::default();
        let hidden = Look {
            invisible: true,
            ..Look::default()
        };
        assert!(!name_shown(false, seen));
        assert!(name_shown(true, seen));
        assert!(!name_shown(true, hidden));
        assert!(!name_shown(false, hidden));
    }

    #[test]
    fn recheck_queue_reads_twice_after_an_event_and_respects_the_cap() {
        let mut q: RecheckQueue<u32> = RecheckQueue::default();
        q.mark(7, 100);
        assert!(q.take_due(100, 8).is_empty(), "nothing on the event's own tick");
        assert_eq!(q.take_due(101, 8), vec![7]);
        assert!(q.take_due(102, 8).is_empty());
        assert_eq!(q.take_due(104, 8), vec![7]);
        assert!(q.is_empty());
        // A burst of events: still two reads.
        q.mark(1, 10);
        q.mark(1, 10);
        q.mark(1, 11);
        assert_eq!(q.take_due(12, 8), vec![1]);
        assert_eq!(q.take_due(15, 8), vec![1]);
        assert!(q.is_empty());
        // Over the cap: the rest is read on the next tick.
        for k in 0..5 {
            q.mark(k, 0);
        }
        assert_eq!(q.take_due(1, 3), vec![0, 1, 2]);
        assert_eq!(q.take_due(2, 3), vec![3, 4]);
        q.forget(&0);
        assert_eq!(q.len(), 4);
    }
}
