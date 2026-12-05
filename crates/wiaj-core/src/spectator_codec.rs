//! `spectators.json` codec (spec03 §C.12, JSON instead of YAML; PARITY D11).
//!
//! Java wrote `spectators.yml` with one section per player UUID:
//!
//! ```yaml
//! players:
//!   <player-uuid>:
//!     kind: FOLLOW_CARRIER | INSPECT_JAR
//!     jar: <uuid>            # omitted when null
//!     carrier: <uuid>        # omitted when null
//!     game-mode: SURVIVAL | CREATIVE | ADVENTURE
//!     relative: { x, y, z }
//!     yaw: <float>
//!     pitch: <float>
//!     fallback: { world, x, y, z }
//! ```
//!
//! The JSON file has the same structure (`{"version": 1, "players": { ... }}`). Loading follows
//! `SpectatorService.load()`: defaults for absent keys (`kind` → `FOLLOW_CARRIER`, `game-mode` →
//! `SURVIVAL`, `fallback.world` → the first world's name, numbers → 0, `jar` / `carrier` → none)
//! and **every invalid entry is skipped** with the warning
//! `Skipping invalid spectator recovery <key>: <message>` while the others stay.
//!
//! Java: `SpectatorService.load` / `save` (`SpectatorService.java:381-438`).

use std::collections::{BTreeMap, HashMap};

use serde_json::{Map, Value};

use crate::error::CoreError;
use crate::ids::{JarId, PlayerId};
use crate::spectator_recovery::{GameMode, Kind, SpectatorRecovery};

/// Schema version of `spectators.json`.
pub const SPECTATORS_SCHEMA_VERSION: i64 = 1;

/// The recoveries of every player that is (or may be) in plugin-driven spectator mode.
pub type Recoveries = HashMap<PlayerId, SpectatorRecovery>;

/// Result of [`decode`]: the valid entries and one warning line per skipped entry.
#[derive(Debug, Default, PartialEq)]
pub struct Decoded {
    /// Valid recoveries.
    pub recoveries: Recoveries,
    /// `Skipping invalid spectator recovery <key>: <message>` lines (to be logged as warnings).
    pub warnings: Vec<String>,
}

/// Serializes `recoveries` (players sorted by UUID string, deterministic output).
///
/// Java: `SpectatorService.save`.
#[must_use]
pub fn encode(recoveries: &Recoveries) -> String {
    let mut players: BTreeMap<String, Value> = BTreeMap::new();
    for (player, recovery) in recoveries {
        players.insert(player.to_string(), entry_to_value(recovery));
    }
    let mut obj = Map::new();
    for (key, value) in players {
        obj.insert(key, value);
    }
    let mut root = Map::new();
    root.insert("version".to_owned(), Value::from(SPECTATORS_SCHEMA_VERSION));
    root.insert("players".to_owned(), Value::Object(obj));
    let mut out =
        serde_json::to_string_pretty(&Value::Object(root)).unwrap_or_else(|_| "{}".to_owned());
    out.push('\n');
    out
}

/// Parses a `spectators.json` document. `default_world` is the first world's name (the default
/// of `fallback.world`).
///
/// # Errors
///
/// [`CoreError::Parse`] when the text is not JSON, the root is not an object, or the version is
/// not supported (the caller quarantines the file); invalid *entries* never fail the load.
///
/// Java: `SpectatorService.load`.
pub fn decode(text: &str, default_world: &str) -> Result<Decoded, CoreError> {
    let root: Value = serde_json::from_str(text)
        .map_err(|e| CoreError::Parse(format!("Invalid spectators.json syntax: {e}")))?;
    let obj = root
        .as_object()
        .ok_or_else(|| CoreError::Parse("spectators.json root must be a JSON object".to_owned()))?;
    if let Some(version) = obj.get("version").and_then(Value::as_i64)
        && version != SPECTATORS_SCHEMA_VERSION
    {
        return Err(CoreError::Parse(format!(
            "Unsupported spectators.json version: {version} (supported: {SPECTATORS_SCHEMA_VERSION})"
        )));
    }
    let mut out = Decoded::default();
    let Some(players) = obj.get("players").and_then(Value::as_object) else {
        return Ok(out);
    };
    for (key, value) in players {
        match entry_from_value(key, value, default_world) {
            Ok((player, recovery)) => {
                out.recoveries.insert(player, recovery);
            }
            Err(message) => out
                .warnings
                .push(format!("Skipping invalid spectator recovery {key}: {message}")),
        }
    }
    out.warnings.sort();
    Ok(out)
}

fn kind_name(kind: Kind) -> &'static str {
    match kind {
        Kind::FollowCarrier => "FOLLOW_CARRIER",
        Kind::InspectJar => "INSPECT_JAR",
    }
}

fn mode_name(mode: GameMode) -> &'static str {
    match mode {
        GameMode::Survival => "SURVIVAL",
        GameMode::Creative => "CREATIVE",
        GameMode::Adventure => "ADVENTURE",
        GameMode::Spectator => "SPECTATOR",
    }
}

fn entry_to_value(r: &SpectatorRecovery) -> Value {
    let mut obj = Map::new();
    obj.insert("kind".to_owned(), Value::from(kind_name(r.kind())));
    if let Some(jar) = r.jar_id() {
        obj.insert("jar".to_owned(), Value::from(jar.to_string()));
    }
    if let Some(carrier) = r.carrier_id() {
        obj.insert("carrier".to_owned(), Value::from(carrier.to_string()));
    }
    obj.insert("game-mode".to_owned(), Value::from(mode_name(r.game_mode())));
    obj.insert(
        "relative".to_owned(),
        xyz(r.relative_x(), r.relative_y(), r.relative_z(), None),
    );
    obj.insert("yaw".to_owned(), Value::from(f64::from(r.yaw())));
    obj.insert("pitch".to_owned(), Value::from(f64::from(r.pitch())));
    obj.insert(
        "fallback".to_owned(),
        xyz(
            r.fallback_x(),
            r.fallback_y(),
            r.fallback_z(),
            Some(r.fallback_world()),
        ),
    );
    Value::Object(obj)
}

fn xyz(x: f64, y: f64, z: f64, world: Option<&str>) -> Value {
    let mut obj = Map::new();
    if let Some(w) = world {
        obj.insert("world".to_owned(), Value::from(w));
    }
    obj.insert("x".to_owned(), Value::from(x));
    obj.insert("y".to_owned(), Value::from(y));
    obj.insert("z".to_owned(), Value::from(z));
    Value::Object(obj)
}

fn entry_from_value(
    key: &str,
    value: &Value,
    default_world: &str,
) -> Result<(PlayerId, SpectatorRecovery), String> {
    let player = PlayerId::parse(key).ok_or_else(|| format!("Invalid UUID string: {key}"))?;
    let obj = value
        .as_object()
        .ok_or_else(|| "the entry is not a section".to_owned())?;

    let kind = match obj.get("kind").and_then(Value::as_str) {
        None | Some("FOLLOW_CARRIER") => Kind::FollowCarrier,
        Some("INSPECT_JAR") => Kind::InspectJar,
        Some(other) => return Err(format!("No enum constant Kind.{other}")),
    };
    let mode = match obj.get("game-mode").and_then(Value::as_str) {
        None | Some("SURVIVAL") => GameMode::Survival,
        Some("CREATIVE") => GameMode::Creative,
        Some("ADVENTURE") => GameMode::Adventure,
        Some("SPECTATOR") => GameMode::Spectator,
        Some(other) => return Err(format!("No enum constant GameMode.{other}")),
    };
    let jar = optional_uuid(obj, "jar")?.map(|u| JarId::from_u128(u.as_u128()));
    let carrier = optional_uuid(obj, "carrier")?;

    let rel = obj.get("relative");
    let fallback = obj.get("fallback");
    let world = fallback
        .and_then(|f| f.get("world"))
        .and_then(Value::as_str)
        .map_or_else(|| default_world.to_owned(), crate::world_key::canonical);
    let world = world.as_str();
    let recovery = SpectatorRecovery::new(
        kind,
        jar,
        carrier,
        mode,
        number(rel, "x"),
        number(rel, "y"),
        number(rel, "z"),
        number(Some(value), "yaw") as f32,
        number(Some(value), "pitch") as f32,
        world,
        number(fallback, "x"),
        number(fallback, "y"),
        number(fallback, "z"),
    )
    .map_err(|e| e.to_string())?;
    Ok((player, recovery))
}

fn optional_uuid(obj: &Map<String, Value>, key: &str) -> Result<Option<PlayerId>, String> {
    match obj.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(s)) => PlayerId::parse(s)
            .map(Some)
            .ok_or_else(|| format!("Invalid UUID string: {s}")),
        Some(_) => Err(format!("{key} is not a string")),
    }
}

/// `yaml.getDouble(path)`: absent or not a number → 0.
fn number(section: Option<&Value>, key: &str) -> f64 {
    section
        .and_then(|s| s.get(key))
        .and_then(Value::as_f64)
        .unwrap_or(0.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pid(n: u128) -> PlayerId {
        PlayerId::from_u128(n)
    }

    fn follow() -> SpectatorRecovery {
        SpectatorRecovery::new(
            Kind::FollowCarrier,
            Some(JarId::from_u128(7)),
            Some(pid(9)),
            GameMode::Adventure,
            12.25,
            20.5,
            6.75,
            40.0,
            -10.0,
            "outside",
            0.5,
            65.0,
            0.5,
        )
        .unwrap()
    }

    fn inspect() -> SpectatorRecovery {
        SpectatorRecovery::new(
            Kind::InspectJar,
            Some(JarId::from_u128(8)),
            Some(pid(2)),
            GameMode::Creative,
            0.0,
            0.0,
            0.0,
            -90.5,
            12.25,
            "world|minecraft:overworld",
            -3.5,
            70.0,
            101.25,
        )
        .unwrap()
    }

    #[test]
    fn round_trip_keeps_every_field() {
        let mut map = Recoveries::new();
        map.insert(pid(2), inspect());
        map.insert(pid(1), follow());
        let text = encode(&map);
        let back = decode(&text, "world").unwrap();
        assert!(back.warnings.is_empty());
        assert_eq!(back.recoveries, map);
    }

    #[test]
    fn deleted_jar_recovery_round_trips_without_jar_and_carrier() {
        let gone = follow().fallback("outside", 1.0, 2.0, 3.0).unwrap();
        let mut map = Recoveries::new();
        map.insert(pid(1), gone.clone());
        let text = encode(&map);
        assert!(!text.contains("\"jar\""));
        assert!(!text.contains("\"carrier\""));
        let back = decode(&text, "world").unwrap();
        assert_eq!(back.recoveries.get(&pid(1)), Some(&gone));
    }

    #[test]
    fn encoding_is_deterministic() {
        let mut map = Recoveries::new();
        map.insert(pid(3), follow());
        map.insert(pid(1), inspect());
        map.insert(pid(2), follow());
        assert_eq!(encode(&map), encode(&map));
        let text = encode(&map);
        let a = text.find(&pid(1).to_string()).unwrap();
        let b = text.find(&pid(2).to_string()).unwrap();
        let c = text.find(&pid(3).to_string()).unwrap();
        assert!(a < b && b < c);
    }

    #[test]
    fn empty_file_and_empty_players_load_empty() {
        let d = decode(&encode(&Recoveries::new()), "world").unwrap();
        assert!(d.recoveries.is_empty() && d.warnings.is_empty());
        let d = decode("{}", "world").unwrap();
        assert!(d.recoveries.is_empty() && d.warnings.is_empty());
    }

    #[test]
    fn defaults_follow_java_load() {
        let key = pid(5).to_string();
        let text = format!(r#"{{"players": {{"{key}": {{}}}}}}"#);
        let d = decode(&text, "first-world").unwrap();
        let r = d.recoveries.get(&pid(5)).unwrap();
        assert_eq!(r.kind(), Kind::FollowCarrier);
        assert_eq!(r.game_mode(), GameMode::Survival);
        assert_eq!(r.fallback_world(), "first-world");
        assert_eq!(r.jar_id(), None);
        assert_eq!(r.carrier_id(), None);
        assert_eq!(
            (r.relative_x(), r.fallback_y(), f64::from(r.yaw())),
            (0.0, 0.0, 0.0)
        );
    }

    #[test]
    fn invalid_entries_are_skipped_with_a_warning_and_valid_ones_stay() {
        let good = pid(1);
        let jar_without_carrier = pid(2);
        let spectator_mode = pid(3);
        let bad_kind = pid(4);
        let bad_uuid = "not-a-uuid";
        let text = format!(
            r#"{{"version":1,"players":{{
              "{good}": {{"kind":"INSPECT_JAR","jar":"{jar}","carrier":"{good}","game-mode":"SURVIVAL"}},
              "{jar_without_carrier}": {{"jar":"{jar}"}},
              "{spectator_mode}": {{"game-mode":"SPECTATOR"}},
              "{bad_kind}": {{"kind":"WALK"}},
              "{bad_uuid}": {{}},
              "{good2}": 5
            }}}}"#,
            jar = JarId::from_u128(77),
            good2 = pid(6),
        );
        let d = decode(&text, "world").unwrap();
        assert_eq!(d.recoveries.len(), 1);
        assert!(d.recoveries.contains_key(&good));
        assert_eq!(d.warnings.len(), 5);
        assert!(
            d.warnings
                .iter()
                .all(|w| w.starts_with("Skipping invalid spectator recovery "))
        );
        assert!(d.warnings.iter().any(|w| w.contains("Invalid spectator recovery data")));
        assert!(d.warnings.iter().any(|w| w.contains(bad_uuid)));
    }

    #[test]
    fn invalid_syntax_and_wrong_root_fail_the_load() {
        assert!(decode("{", "w").is_err());
        assert!(decode("[]", "w").is_err());
        assert!(decode(r#"{"version": 2, "players": {}}"#, "w").is_err());
    }

    #[test]
    fn legacy_fallback_world_means_the_overworld_and_the_default_follows_the_key() {
        let jar = JarId::from_u128(3);
        let text = format!(
            r#"{{"version":1,"players":{{"{p}":{{"kind":"INSPECT_JAR","jar":"{jar}","carrier":"{p}","game-mode":"SURVIVAL","fallback":{{"world":"world","x":1,"y":2,"z":3}}}},
              "{q}":{{"kind":"INSPECT_JAR","jar":"{jar}","carrier":"{p}","game-mode":"SURVIVAL"}}}}}}"#,
            p = pid(1),
            q = pid(2),
        );
        let d = decode(&text, "world|minecraft:the_nether").unwrap();
        assert_eq!(d.recoveries.get(&pid(1)).unwrap().fallback_world(), "world|minecraft:overworld");
        // no fallback stored: the caller's default (already a key) is used unchanged
        assert_eq!(d.recoveries.get(&pid(2)).unwrap().fallback_world(), "world|minecraft:the_nether");
    }
}
