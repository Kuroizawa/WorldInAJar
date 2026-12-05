//! Pure player interior session table, reverse jar→occupants index, and JSON codec.
//!
//! File I/O lives in the plugin storage layer; this module holds only in-memory state and
//! deterministic JSON serialization (`{"version":1,"sessions":[...]}`).

use crate::error::CoreError;
use crate::ids::{JarId, PlayerId};
use serde_json::{Map, Value};
use std::collections::{HashMap, HashSet};

/// Current `sessions.json` schema version.
pub const SESSIONS_SCHEMA_VERSION: i64 = 1;

/// One player's interior session record.
#[derive(Clone, Debug, PartialEq)]
pub struct Session {
    /// Jar the player is inside (or entering).
    pub jar: JarId,
    /// Last known interior-world position `[x, y, z]`.
    pub pos: [f64; 3],
    /// Last known player yaw in degrees.
    pub yaw: f32,
    /// Last known player pitch in degrees.
    pub pitch: f32,
    /// Server tick until which an entry/restore teleport is still considered in flight.
    /// Runtime-only; not persisted across restarts.
    pub pending_until: Option<u64>,
}

/// Where a player is put when the jar they were inside cannot take them back (the jar record is
/// gone, or the restore gave up): the jar's last anchor in the real world.
#[derive(Clone, Debug, PartialEq)]
pub struct Fallback {
    /// World key of the outside world (see `world_key`).
    pub world: String,
    /// Position `[x, y, z]` in that world.
    pub pos: [f64; 3],
}

/// In-memory map of player sessions with an automatically maintained reverse index `jar -> players`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Sessions {
    by_player: HashMap<PlayerId, Session>,
    by_jar: HashMap<JarId, Vec<PlayerId>>,
    /// Last real-world anchor of the jar a player is inside (persisted with the session).
    fallbacks: HashMap<PlayerId, Fallback>,
    /// Players whose session was loaded from disk or kept at quit and whose join has not been
    /// handled yet. Runtime-only. Pumpkin adds a joining player to the world *before* it fires
    /// `PlayerJoinEvent`, so a poll that runs in between sees the player in the default world
    /// without a pending window; this set keeps their session safe until the join handler
    /// ([`Sessions::mark_online`]) re-arms it.
    offline: HashSet<PlayerId>,
    /// A session was added, removed or moved to another jar: persist soon.
    dirty: bool,
    /// Only a stored position / look changed: persisted with the next write and at shutdown, but
    /// it does not trigger a write (and its fsync) on its own — a walking player would otherwise
    /// rewrite the file once per second (Workflow R4).
    pose_dirty: bool,
    /// Counts changes of who is in which jar (not poses): the voice routing polls it.
    revision: crate::containment::Revision,
}

/// What the session poll does with the session of an online player who stands **outside** the
/// interior world (see [`Sessions::outside_verdict`]).
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum OutsideVerdict {
    /// The player has no session.
    NoSession,
    /// The session must stay: the player is offline-restoring or an entry teleport is in flight.
    Keep,
    /// The player really left the jar: drop the session. `confirmed` is true when the session
    /// was a settled one (no pending window), i.e. the exit was not done by the plugin.
    Drop { confirmed: bool },
}

impl Sessions {
    /// Creates an empty session table.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Counter of membership changes (a player entered, left or changed jar).
    #[must_use]
    pub fn revision(&self) -> u64 {
        self.revision.get()
    }

    /// Parses `sessions.json` (`{"version":1,"sessions":[...]}`).
    ///
    /// Any syntax, version, or entry validation error returns `Err(CoreError::Parse)` so the
    /// plugin can quarantine the file and start with an empty session table.
    pub fn from_json(text: &str) -> Result<Self, CoreError> {
        let root: Value = serde_json::from_str(text)
            .map_err(|e| CoreError::Parse(format!("Invalid sessions.json syntax: {e}")))?;
        let obj = root.as_object().ok_or_else(|| {
            CoreError::Parse("sessions.json root must be a JSON object".to_owned())
        })?;

        let version = obj
            .get("version")
            .and_then(Value::as_i64)
            .ok_or_else(|| {
                CoreError::Parse("sessions.json is missing integer 'version' field".to_owned())
            })?;
        if version != SESSIONS_SCHEMA_VERSION {
            return Err(CoreError::Parse(format!(
                "Unsupported sessions.json version: {version} (supported: {SESSIONS_SCHEMA_VERSION})"
            )));
        }

        let arr = obj
            .get("sessions")
            .and_then(Value::as_array)
            .ok_or_else(|| {
                CoreError::Parse("sessions.json is missing array 'sessions' field".to_owned())
            })?;

        let mut table = Self::new();
        for (idx, entry) in arr.iter().enumerate() {
            let (player, session) = parse_session_entry(entry)
                .map_err(|reason| CoreError::Parse(format!("Invalid session #{idx}: {reason}")))?;
            table.insert(player, session);
            if let Some(fb) = parse_fallback(entry) {
                table.fallbacks.insert(player, fb);
            }
        }
        // Nobody is online while the file is being loaded: every loaded session belongs to a
        // player whose join has not been handled yet.
        table.offline = table.by_player.keys().copied().collect();
        table.dirty = false;
        table.pose_dirty = false;
        Ok(table)
    }

    /// Serializes all sessions deterministically (sorted by player UUID string),
    /// pretty-printed with a trailing newline.
    ///
    /// Runtime-only `pending_until` is intentionally omitted.
    #[must_use]
    pub fn to_json(&self) -> String {
        let mut entries: Vec<(String, PlayerId, &Session)> = self
            .by_player
            .iter()
            .map(|(&player, session)| (player.to_string(), player, session))
            .collect();
        entries.sort_by(|a, b| a.0.cmp(&b.0));

        let serialized: Vec<Value> = entries
            .into_iter()
            .map(|(player_str, player, session)| session_to_json(player_str, session, self.fallbacks.get(&player)))
            .collect();

        let mut root = Map::new();
        root.insert("version".to_owned(), Value::from(SESSIONS_SCHEMA_VERSION));
        root.insert("sessions".to_owned(), Value::Array(serialized));
        let mut out = serde_json::to_string_pretty(&Value::Object(root))
            .unwrap_or_else(|_| "{}".to_owned());
        out.push('\n');
        out
    }

    /// Returns `true` once if the persisted session set changed (session added, removed or
    /// moved to another jar) since the last call, then clears the flags. Position-only changes
    /// do not count (see [`Sessions::take_dirty_forced`]) but are written along with it.
    pub fn take_dirty(&mut self) -> bool {
        let dirty = std::mem::replace(&mut self.dirty, false);
        if dirty {
            // The write carries the current positions too.
            self.pose_dirty = false;
        }
        dirty
    }

    /// Like [`Sessions::take_dirty`] but also reports position-only changes: used by the forced
    /// flush at shutdown.
    pub fn take_dirty_forced(&mut self) -> bool {
        let pose = std::mem::replace(&mut self.pose_dirty, false);
        std::mem::replace(&mut self.dirty, false) || pose
    }

    /// Returns whether there are unsaved changes that warrant a write on their own.
    #[must_use]
    pub const fn is_dirty(&self) -> bool {
        self.dirty
    }

    /// Returns whether a stored position changed since the last write.
    #[must_use]
    pub const fn is_pose_dirty(&self) -> bool {
        self.pose_dirty
    }

    /// Marks the session table dirty (e.g. after a failed flush to disk).
    pub fn mark_dirty(&mut self) {
        self.dirty = true;
    }

    /// Number of tracked sessions (online + offline).
    #[must_use]
    pub fn len(&self) -> usize {
        self.by_player.len()
    }

    /// Whether no sessions are tracked.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.by_player.is_empty()
    }

    /// Looks up a player's current session.
    #[must_use]
    pub fn get(&self, player: PlayerId) -> Option<&Session> {
        self.by_player.get(&player)
    }

    /// Iterates over all `(player, session)` pairs.
    pub fn iter(&self) -> impl Iterator<Item = (PlayerId, &Session)> {
        self.by_player.iter().map(|(&p, s)| (p, s))
    }

    /// Iterates over all player IDs whose session points to `jar`.
    pub fn occupants_of(&self, jar: JarId) -> impl Iterator<Item = PlayerId> + '_ {
        self.by_jar
            .get(&jar)
            .map(Vec::as_slice)
            .unwrap_or(&[])
            .iter()
            .copied()
    }

    /// Inserts or replaces a player's session, keeping the reverse index in sync.
    ///
    /// Marks `dirty` when the session is new or its jar changed, and only `pose_dirty` when just
    /// the position / look differ from the previously stored session for `player`.
    pub fn insert(&mut self, player: PlayerId, session: Session) {
        let (jar_changed, pose_changed) = match self.by_player.get(&player) {
            Some(existing) => (existing.jar != session.jar, !same_persisted(existing, &session)),
            None => (true, true),
        };

        if let Some(old) = self.by_player.insert(player, session.clone()) {
            if old.jar != session.jar {
                self.remove_from_jar_index(old.jar, player);
                self.add_to_jar_index(session.jar, player);
            }
        } else {
            self.add_to_jar_index(session.jar, player);
        }

        if jar_changed {
            self.dirty = true;
            self.revision.bump();
        } else if pose_changed {
            self.pose_dirty = true;
        }
    }

    /// Remembers the real-world anchor to move `player` to when their jar cannot take them back.
    /// Only a player with a session has one; a change is persisted with the next write.
    pub fn set_fallback(&mut self, player: PlayerId, fallback: Fallback) {
        if !self.by_player.contains_key(&player) || self.fallbacks.get(&player) == Some(&fallback) {
            return;
        }
        self.fallbacks.insert(player, fallback);
        self.pose_dirty = true;
    }

    /// The stored fallback of `player`.
    #[must_use]
    pub fn fallback(&self, player: PlayerId) -> Option<&Fallback> {
        self.fallbacks.get(&player)
    }

    /// Updates a player's saved position/look in place without altering their jar, if a session
    /// exists. Marks `pose_dirty` only when the coordinates/orientation actually changed.
    pub fn update_pose(&mut self, player: PlayerId, pos: [f64; 3], yaw: f32, pitch: f32) -> bool {
        let Some(existing) = self.by_player.get_mut(&player) else {
            return false;
        };
        if existing.pos != pos || existing.yaw != yaw || existing.pitch != pitch {
            existing.pos = pos;
            existing.yaw = yaw;
            existing.pitch = pitch;
            self.pose_dirty = true;
        }
        true
    }

    /// Marks `player`'s session (if any) as belonging to an offline / not-yet-joined player. The
    /// session is then never dropped by the outside-world poll. Returns whether a session exists.
    pub fn mark_offline(&mut self, player: PlayerId) -> bool {
        if self.by_player.contains_key(&player) {
            self.offline.insert(player);
            true
        } else {
            false
        }
    }

    /// Clears the offline mark of `player` (their join was handled, or they are seen online
    /// inside a jar). Does not touch the persisted state.
    pub fn mark_online(&mut self, player: PlayerId) {
        self.offline.remove(&player);
    }

    /// Whether `player`'s session is held for an offline / not-yet-joined player.
    #[must_use]
    pub fn is_offline(&self, player: PlayerId) -> bool {
        self.offline.contains(&player)
    }

    /// Whether `player` has a session that is still being restored or entered: the player is
    /// offline-marked, or an entry/restore teleport is in flight at tick `now`. Such a player
    /// standing in the main world is *not* inside a jar yet and must not be treated as being in
    /// one (nor transferred by a jar portal next to them).
    #[must_use]
    pub fn is_restoring(&self, player: PlayerId, now: u64) -> bool {
        match self.by_player.get(&player) {
            Some(s) => self.offline.contains(&player) || s.pending_until.is_some_and(|u| u > now),
            None => false,
        }
    }

    /// The poll's decision for an online player who is **not** in the interior world at tick
    /// `now`: keep the session while the player is restoring, otherwise drop it.
    #[must_use]
    pub fn outside_verdict(&self, player: PlayerId, now: u64) -> OutsideVerdict {
        let Some(session) = self.by_player.get(&player) else {
            return OutsideVerdict::NoSession;
        };
        if self.offline.contains(&player) || session.pending_until.is_some_and(|u| u > now) {
            return OutsideVerdict::Keep;
        }
        OutsideVerdict::Drop {
            confirmed: session.pending_until.is_none(),
        }
    }

    /// Clears `pending_until` on a player's session without marking disk state dirty.
    pub fn clear_pending(&mut self, player: PlayerId) {
        if let Some(existing) = self.by_player.get_mut(&player) {
            existing.pending_until = None;
        }
    }

    /// Removes a player's session, updating the reverse index and marking `dirty` if present.
    pub fn remove(&mut self, player: PlayerId) -> Option<Session> {
        let removed = self.by_player.remove(&player)?;
        self.fallbacks.remove(&player);
        self.offline.remove(&player);
        self.remove_from_jar_index(removed.jar, player);
        self.dirty = true;
        self.revision.bump();
        Some(removed)
    }

    /// Removes all sessions pointing to `jar` and returns their `(PlayerId, Session)` entries.
    pub fn remove_jar(&mut self, jar: JarId) -> Vec<(PlayerId, Session)> {
        let Some(players) = self.by_jar.remove(&jar) else {
            return Vec::new();
        };
        let mut removed = Vec::with_capacity(players.len());
        for player in players {
            self.offline.remove(&player);
            self.fallbacks.remove(&player);
            if let Some(session) = self.by_player.remove(&player) {
                removed.push((player, session));
            }
        }
        if !removed.is_empty() {
            self.dirty = true;
            self.revision.bump();
        }
        removed
    }

    fn add_to_jar_index(&mut self, jar: JarId, player: PlayerId) {
        let list = self.by_jar.entry(jar).or_default();
        if !list.contains(&player) {
            list.push(player);
        }
    }

    fn remove_from_jar_index(&mut self, jar: JarId, player: PlayerId) {
        let remove_entry = if let Some(list) = self.by_jar.get_mut(&jar) {
            list.retain(|&p| p != player);
            list.is_empty()
        } else {
            false
        };
        if remove_entry {
            self.by_jar.remove(&jar);
        }
    }
}

fn same_persisted(a: &Session, b: &Session) -> bool {
    a.jar == b.jar && a.pos == b.pos && a.yaw == b.yaw && a.pitch == b.pitch
}

fn parse_session_entry(value: &Value) -> Result<(PlayerId, Session), String> {
    let obj = value
        .as_object()
        .ok_or_else(|| "entry must be a JSON object".to_owned())?;

    let player_str = obj
        .get("player")
        .and_then(Value::as_str)
        .ok_or_else(|| "missing string field 'player'".to_owned())?;
    let player =
        PlayerId::parse(player_str).ok_or_else(|| format!("invalid player UUID '{player_str}'"))?;

    let jar_str = obj
        .get("jar")
        .and_then(Value::as_str)
        .ok_or_else(|| "missing string field 'jar'".to_owned())?;
    let jar = JarId::parse(jar_str).ok_or_else(|| format!("invalid jar UUID '{jar_str}'"))?;

    let pos_arr = obj
        .get("pos")
        .and_then(Value::as_array)
        .ok_or_else(|| "missing array field 'pos'".to_owned())?;
    if pos_arr.len() != 3 {
        return Err(format!("'pos' must have 3 numbers, got {}", pos_arr.len()));
    }
    let mut pos = [0.0f64; 3];
    for (slot, elem) in pos.iter_mut().zip(pos_arr.iter()) {
        let num = elem
            .as_f64()
            .filter(|n| n.is_finite())
            .ok_or_else(|| "'pos' elements must be finite numbers".to_owned())?;
        *slot = num;
    }

    let yaw = obj
        .get("yaw")
        .and_then(Value::as_f64)
        .filter(|n| n.is_finite())
        .map(|n| n as f32)
        .ok_or_else(|| "missing finite number field 'yaw'".to_owned())?;

    let pitch = obj
        .get("pitch")
        .and_then(Value::as_f64)
        .filter(|n| n.is_finite())
        .map(|n| n as f32)
        .ok_or_else(|| "missing finite number field 'pitch'".to_owned())?;

    Ok((
        player,
        Session {
            jar,
            pos,
            yaw,
            pitch,
            pending_until: None,
        },
    ))
}

/// Reads the optional `fallback` of a session entry; an invalid one is ignored (it is a hint).
fn parse_fallback(entry: &Value) -> Option<Fallback> {
    let fb = entry.get("fallback")?.as_object()?;
    let world = crate::world_key::canonical(fb.get("world")?.as_str()?);
    let arr = fb.get("pos")?.as_array()?;
    if arr.len() != 3 {
        return None;
    }
    let mut pos = [0.0f64; 3];
    for (slot, e) in pos.iter_mut().zip(arr) {
        *slot = e.as_f64().filter(|n| n.is_finite())?;
    }
    Some(Fallback { world, pos })
}

fn session_to_json(player_str: String, session: &Session, fallback: Option<&Fallback>) -> Value {
    let mut obj = Map::new();
    obj.insert("player".to_owned(), Value::String(player_str));
    obj.insert("jar".to_owned(), Value::String(session.jar.to_string()));
    obj.insert(
        "pos".to_owned(),
        Value::Array(vec![
            Value::from(session.pos[0]),
            Value::from(session.pos[1]),
            Value::from(session.pos[2]),
        ]),
    );
    obj.insert("yaw".to_owned(), Value::from(f64::from(session.yaw)));
    obj.insert("pitch".to_owned(), Value::from(f64::from(session.pitch)));
    if let Some(fb) = fallback {
        let mut f = Map::new();
        f.insert("world".to_owned(), Value::String(fb.world.clone()));
        f.insert("pos".to_owned(), Value::Array(fb.pos.iter().map(|&n| Value::from(n)).collect()));
        obj.insert("fallback".to_owned(), Value::Object(f));
    }
    Value::Object(obj)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn session(jar_num: u128, x: f64, y: f64, z: f64) -> Session {
        Session {
            jar: JarId::from_u128(jar_num),
            pos: [x, y, z],
            yaw: 90.0,
            pitch: -15.5,
            pending_until: Some(120),
        }
    }

    #[test]
    fn fallback_is_persisted_with_the_session_and_dropped_with_it() {
        let mut s = Sessions::new();
        let p = PlayerId::from_u128(1);
        let fb = Fallback { world: "world|minecraft:the_nether".to_owned(), pos: [1.5, 64.2, -9.5] };
        s.set_fallback(p, fb.clone());
        assert!(s.fallback(p).is_none(), "no session, no fallback");
        s.insert(p, session(7, 1.0, 2.0, 3.0));
        s.set_fallback(p, fb.clone());
        assert!(s.is_pose_dirty());
        let back = Sessions::from_json(&s.to_json()).unwrap();
        assert_eq!(back.fallback(p), Some(&fb));
        assert_eq!(back.to_json(), s.to_json());
        // an unchanged value does not dirty the table again
        let _ = s.take_dirty_forced();
        s.set_fallback(p, fb);
        assert!(!s.is_pose_dirty());
        s.remove(p);
        assert!(s.fallback(p).is_none());
    }

    #[test]
    fn legacy_and_invalid_fallbacks_are_read_leniently() {
        let p = PlayerId::from_u128(2);
        let text = format!(
            r#"{{"version":1,"sessions":[
              {{"player":"{p}","jar":"{j}","pos":[1,2,3],"yaw":0,"pitch":0,"fallback":{{"world":"world","pos":[5,6,7]}}}},
              {{"player":"{q}","jar":"{j}","pos":[1,2,3],"yaw":0,"pitch":0,"fallback":{{"world":"w","pos":[5,6]}}}},
              {{"player":"{r}","jar":"{j}","pos":[1,2,3],"yaw":0,"pitch":0}}]}}"#,
            j = JarId::from_u128(9),
            q = PlayerId::from_u128(3),
            r = PlayerId::from_u128(4),
        );
        let s = Sessions::from_json(&text).unwrap();
        assert_eq!(s.len(), 3);
        // a bare shared name is the overworld; a broken fallback is only dropped
        assert_eq!(s.fallback(p).map(|f| f.world.as_str()), Some("world|minecraft:overworld"));
        assert!(s.fallback(PlayerId::from_u128(3)).is_none());
        assert!(s.fallback(PlayerId::from_u128(4)).is_none());
    }

    #[test]
    fn json_roundtrip_drops_runtime_pending_until_and_is_clean() {
        let mut sessions = Sessions::new();
        let p1 = PlayerId::from_u128(10);
        let p2 = PlayerId::from_u128(20);
        sessions.insert(p1, session(1, 16.0, 65.1, 2.5));
        sessions.insert(p2, session(2, 360.0, 65.1, 16.0));
        assert!(sessions.take_dirty());
        assert!(!sessions.take_dirty());

        let json = sessions.to_json();
        let mut decoded = Sessions::from_json(&json).unwrap();
        assert!(!decoded.take_dirty());
        assert_eq!(decoded.len(), 2);

        let s1 = decoded.get(p1).unwrap();
        assert_eq!(s1.jar, JarId::from_u128(1));
        assert_eq!(s1.pos, [16.0, 65.1, 2.5]);
        assert_eq!(s1.yaw, 90.0);
        assert_eq!(s1.pitch, -15.5);
        assert_eq!(s1.pending_until, None);

        let occ1: Vec<_> = decoded.occupants_of(JarId::from_u128(1)).collect();
        assert_eq!(occ1, vec![p1]);
        let occ2: Vec<_> = decoded.occupants_of(JarId::from_u128(2)).collect();
        assert_eq!(occ2, vec![p2]);
    }

    #[test]
    fn reverse_index_stays_consistent_across_insert_move_and_remove() {
        let mut sessions = Sessions::new();
        let p1 = PlayerId::from_u128(1);
        let p2 = PlayerId::from_u128(2);
        let j1 = JarId::from_u128(100);
        let j2 = JarId::from_u128(200);

        // Insert two players into j1
        sessions.insert(p1, session(100, 1.0, 65.0, 1.0));
        sessions.insert(p2, session(100, 2.0, 65.0, 2.0));
        let mut occ_j1: Vec<_> = sessions.occupants_of(j1).collect();
        occ_j1.sort();
        assert_eq!(occ_j1, vec![p1, p2]);

        // Move p1 to j2
        sessions.insert(p1, session(200, 5.0, 65.0, 5.0));
        assert_eq!(sessions.occupants_of(j1).collect::<Vec<_>>(), vec![p2]);
        assert_eq!(sessions.occupants_of(j2).collect::<Vec<_>>(), vec![p1]);

        // Update pose without changing jar
        assert!(sessions.take_dirty());
        sessions.update_pose(p1, [5.0, 65.0, 5.0], 90.0, -15.5);
        assert!(!sessions.is_dirty());
        sessions.update_pose(p1, [6.0, 65.0, 5.0], 90.0, -15.5);
        // A moved position alone does not ask for a write ...
        assert!(!sessions.is_dirty());
        assert!(sessions.is_pose_dirty());
        assert!(!sessions.take_dirty());
        assert!(sessions.is_pose_dirty(), "a skipped pose change is kept for the forced flush");
        // ... but a forced flush (shutdown) writes it.
        sessions.update_pose(p1, [7.0, 65.0, 5.0], 90.0, -15.5);
        assert!(sessions.take_dirty_forced());
        assert!(!sessions.take_dirty_forced());
        sessions.mark_dirty();

        // Remove p2 -> j1 has no occupants left
        assert!(sessions.remove(p2).is_some());
        assert_eq!(sessions.occupants_of(j1).count(), 0);
        assert!(sessions.take_dirty());

        // Remove jar j2 -> removes p1
        let removed = sessions.remove_jar(j2);
        assert_eq!(removed.len(), 1);
        assert_eq!(removed[0].0, p1);
        assert!(sessions.is_empty());
        assert_eq!(sessions.occupants_of(j2).count(), 0);
    }

    #[test]
    fn rejects_corrupt_or_unknown_version_json() {
        assert!(Sessions::from_json("not json").is_err());
        assert!(Sessions::from_json(r#"{"version":2,"sessions":[]}"#).is_err());
        assert!(Sessions::from_json(r#"{"sessions":[]}"#).is_err());
        assert!(
            Sessions::from_json(r#"{"version":1,"sessions":[{"player":"bad","jar":"bad","pos":[0,0,0],"yaw":0,"pitch":0}]}"#)
                .is_err()
        );
    }

    fn settled(jar_num: u128) -> Session {
        Session {
            pending_until: None,
            ..session(jar_num, 16.0, 65.1, 29.5)
        }
    }

    /// Regression: a player who quit inside a jar rejoins in the default world. Pumpkin adds them
    /// to the world before `PlayerJoinEvent` fires, so a poll in between sees a settled session
    /// with the player outside the interior world. It must be kept (offline mark), not dropped.
    #[test]
    fn loaded_sessions_are_offline_and_survive_the_pre_join_poll() {
        let p = PlayerId::from_u128(7);
        let mut sessions = Sessions::new();
        sessions.insert(p, settled(1));
        let json = sessions.to_json();

        let loaded = Sessions::from_json(&json).unwrap();
        assert!(loaded.is_offline(p));
        assert_eq!(loaded.outside_verdict(p, 1_000), OutsideVerdict::Keep);
        assert!(loaded.is_restoring(p, 1_000));
    }

    #[test]
    fn quit_inside_keeps_the_session_through_the_rejoin_race() {
        let p = PlayerId::from_u128(8);
        let mut sessions = Sessions::new();
        sessions.insert(p, settled(1));
        // Online and settled, standing outside the interior world: a real (illegal) exit.
        assert_eq!(
            sessions.outside_verdict(p, 50),
            OutsideVerdict::Drop { confirmed: true }
        );

        // Quit handler: keep the session, hold it for the offline player.
        assert!(sessions.mark_offline(p));
        sessions.update_pose(p, [16.0, 65.1, 30.0], 10.0, 5.0);
        // The poll ticks many times while the player is away and right after they are re-added
        // to the world (join event not handled yet): the session survives.
        for tick in [60, 65, 1_000, 100_000] {
            assert_eq!(sessions.outside_verdict(p, tick), OutsideVerdict::Keep);
        }
        assert!(sessions.get(p).is_some());

        // Join handler: online again with a pending restore window.
        sessions.mark_online(p);
        sessions.insert(
            p,
            Session {
                pending_until: Some(200),
                ..settled(1)
            },
        );
        assert_eq!(sessions.outside_verdict(p, 150), OutsideVerdict::Keep);
        assert!(sessions.is_restoring(p, 150));
        // The window expires without a landed restore: now the session may be dropped, and the
        // exit was not a confirmed illegal one.
        assert_eq!(
            sessions.outside_verdict(p, 200),
            OutsideVerdict::Drop { confirmed: false }
        );
        assert!(!sessions.is_restoring(p, 200));
    }

    #[test]
    fn insert_keeps_the_offline_mark_and_remove_clears_it() {
        let p = PlayerId::from_u128(9);
        let q = PlayerId::from_u128(10);
        let mut sessions = Sessions::new();
        assert!(!sessions.mark_offline(p), "no session, nothing to hold");
        sessions.insert(p, settled(1));
        sessions.insert(q, settled(1));
        assert!(sessions.mark_offline(p));
        // A relocation rewrites the session of an offline player: still held.
        sessions.insert(p, session(2, 400.0, 65.0, 10.0));
        assert!(sessions.is_offline(p));
        assert!(!sessions.is_offline(q));
        assert_eq!(sessions.outside_verdict(q, 500), OutsideVerdict::Drop { confirmed: true });

        sessions.remove(p);
        assert!(!sessions.is_offline(p));
        assert_eq!(sessions.outside_verdict(p, 0), OutsideVerdict::NoSession);

        assert!(sessions.mark_offline(q));
        sessions.remove_jar(JarId::from_u128(1));
        assert!(!sessions.is_offline(q));
    }

    /// Regression (Workflow R4): a player walking around inside a jar changes the stored position
    /// every poll; that must not make the table ask for a write (fsync) each second.
    #[test]
    fn walking_inside_does_not_dirty_the_file_but_a_jar_change_does() {
        let p = PlayerId::from_u128(11);
        let mut sessions = Sessions::new();
        sessions.insert(p, settled(1));
        assert!(sessions.take_dirty());
        for step in 0..20 {
            sessions.insert(
                p,
                Session {
                    pos: [16.0 + f64::from(step), 65.1, 29.5],
                    ..settled(1)
                },
            );
            assert!(!sessions.take_dirty(), "pose-only change at step {step}");
        }
        sessions.insert(p, settled(2));
        assert!(sessions.take_dirty());
        // Quit handler stores the final pose and asks for a write explicitly.
        sessions.update_pose(p, [20.0, 65.1, 20.0], 1.0, 2.0);
        sessions.mark_dirty();
        assert!(sessions.take_dirty());
    }
}
