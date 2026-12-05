//! Pure player interior session table, reverse jar→occupants index, and JSON codec.
//!
//! File I/O lives in the plugin storage layer; this module holds only in-memory state and
//! deterministic JSON serialization (`{"version":1,"sessions":[...]}`).

use crate::error::CoreError;
use crate::ids::{JarId, PlayerId};
use serde_json::{Map, Value};
use std::collections::HashMap;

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

/// In-memory map of player sessions with an automatically maintained reverse index `jar -> players`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Sessions {
    by_player: HashMap<PlayerId, Session>,
    by_jar: HashMap<JarId, Vec<PlayerId>>,
    dirty: bool,
}

impl Sessions {
    /// Creates an empty session table.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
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
        }
        table.dirty = false;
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
            .map(|(player_str, _, session)| session_to_json(player_str, session))
            .collect();

        let mut root = Map::new();
        root.insert("version".to_owned(), Value::from(SESSIONS_SCHEMA_VERSION));
        root.insert("sessions".to_owned(), Value::Array(serialized));
        let mut out = serde_json::to_string_pretty(&Value::Object(root))
            .unwrap_or_else(|_| "{}".to_owned());
        out.push('\n');
        out
    }

    /// Returns `true` once if persisted session state changed since the last call, then clears the flag.
    pub fn take_dirty(&mut self) -> bool {
        std::mem::replace(&mut self.dirty, false)
    }

    /// Returns whether there are unsaved changes.
    #[must_use]
    pub const fn is_dirty(&self) -> bool {
        self.dirty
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
    /// Marks `dirty` only when persisted fields (`jar`, `pos`, `yaw`, `pitch`) differ from any
    /// previously stored session for `player`.
    pub fn insert(&mut self, player: PlayerId, session: Session) {
        let persisted_changed = match self.by_player.get(&player) {
            Some(existing) => !same_persisted(existing, &session),
            None => true,
        };

        if let Some(old) = self.by_player.insert(player, session.clone()) {
            if old.jar != session.jar {
                self.remove_from_jar_index(old.jar, player);
                self.add_to_jar_index(session.jar, player);
            }
        } else {
            self.add_to_jar_index(session.jar, player);
        }

        if persisted_changed {
            self.dirty = true;
        }
    }

    /// Updates a player's saved position/look in place without altering their jar, if a session
    /// exists. Marks `dirty` only when the coordinates/orientation actually changed.
    pub fn update_pose(&mut self, player: PlayerId, pos: [f64; 3], yaw: f32, pitch: f32) -> bool {
        let Some(existing) = self.by_player.get_mut(&player) else {
            return false;
        };
        if existing.pos != pos || existing.yaw != yaw || existing.pitch != pitch {
            existing.pos = pos;
            existing.yaw = yaw;
            existing.pitch = pitch;
            self.dirty = true;
        }
        true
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
        self.remove_from_jar_index(removed.jar, player);
        self.dirty = true;
        Some(removed)
    }

    /// Removes all sessions pointing to `jar` and returns their `(PlayerId, Session)` entries.
    pub fn remove_jar(&mut self, jar: JarId) -> Vec<(PlayerId, Session)> {
        let Some(players) = self.by_jar.remove(&jar) else {
            return Vec::new();
        };
        let mut removed = Vec::with_capacity(players.len());
        for player in players {
            if let Some(session) = self.by_player.remove(&player) {
                removed.push((player, session));
            }
        }
        if !removed.is_empty() {
            self.dirty = true;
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

fn session_to_json(player_str: String, session: &Session) -> Value {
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
        assert!(sessions.take_dirty());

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
}
