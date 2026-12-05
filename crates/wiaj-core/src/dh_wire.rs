//! Wire layer of the Distant Horizons integration (plan 14 C).
//!
//! `DistantHorizonsSupportPumpkin` (a release with the world policy API, fork branch
//! `feat/dh-world-policy-api`) takes JSON over plugin IPC
//! (`tools/apis/distant-horizons-support-api/docs/index.md`). We ask it for a **world policy** on
//! the interior world: no LODs there (or a capped render distance), renewed while we run and
//! cleared when we unload. We do not speak the Distant Horizons network protocol ourselves.
//!
//! A reply without `"v"` (`{"ok":false,"error":"Expansion callback refused"}`) is the answer of a
//! release from before the API: "too old". Pumpkin's own error for a plugin that is not loaded is
//! the error of the IPC call, handled by the caller.

use serde_json::{Map, Value};

/// The plugin name to send to.
pub const PLUGIN: &str = "DistantHorizonsSupportPumpkin";
/// Largest reply parsed.
pub const MAX_REPLY_BYTES: usize = 16 * 1024;
/// Lifetime requested for a policy (seconds). The API allows 5..=3600, default 60.
pub const TTL_SECONDS: u64 = 60;
/// Time between renewals: a third of the lifetime (the API suggests "well within the lifetime").
pub const RENEW_MS: u64 = TTL_SECONDS * 1000 / 3;
/// Ticks between two `hello` probes while the plugin is not (yet) usable.
pub const PROBE_INTERVAL_TICKS: u64 = 200;

/// What `hello` told us.
#[derive(Clone, Debug, PartialEq)]
pub struct HelloInfo {
    /// The plugin's version.
    pub version: String,
    /// The policy API is on.
    pub api_enabled: bool,
    /// Our plugin is allowed to set policies.
    pub allowed: bool,
}

/// Why a reply is not an acceptance.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DhError {
    /// A release from before the API (no `v` in the reply).
    TooOld,
    /// The reply is not valid (not JSON, too large, wrong shape).
    Malformed(String),
    /// The plugin refused with this error code (`not_allowed`, `api_disabled`, `invalid_argument`…).
    Refused(String),
}

impl std::fmt::Display for DhError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::TooOld => write!(f, "a release without the world policy API"),
            Self::Malformed(m) => write!(f, "malformed reply: {m}"),
            Self::Refused(c) => write!(f, "refused ({c})"),
        }
    }
}

/// Whether `world` is a name the API's `world` pattern accepts verbatim (letters, digits and
/// `_ - : @ .`, at most 150 characters; `*` and `?` would be wildcards).
#[must_use]
pub fn valid_world_name(world: &str) -> bool {
    !world.is_empty()
        && world.len() <= 150
        && world
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b':' | b'@' | b'.'))
}

fn encode(map: Map<String, Value>) -> Vec<u8> {
    Value::Object(map).to_string().into_bytes()
}

fn base(op: &str) -> Map<String, Value> {
    let mut m = Map::new();
    m.insert("v".into(), Value::from(1));
    m.insert("op".into(), Value::from(op));
    m
}

/// `{"v":1,"op":"hello"}`.
#[must_use]
pub fn hello_request() -> Vec<u8> {
    encode(base("hello"))
}

/// `{"v":1,"op":"set_world_policy","world":…,"policy":{"render_distance":N},"ttl_seconds":60}`.
#[must_use]
pub fn set_world_policy_request(world: &str, render_distance: i32) -> Vec<u8> {
    let mut m = base("set_world_policy");
    m.insert("world".into(), Value::from(world));
    let mut policy = Map::new();
    policy.insert("render_distance".into(), Value::from(render_distance.clamp(0, 4096)));
    m.insert("policy".into(), Value::Object(policy));
    m.insert("ttl_seconds".into(), Value::from(TTL_SECONDS));
    encode(m)
}

/// `{"v":1,"op":"renew"}`.
#[must_use]
pub fn renew_request() -> Vec<u8> {
    encode(base("renew"))
}

/// `{"v":1,"op":"clear_world_policy","world":…}`.
#[must_use]
pub fn clear_world_policy_request(world: &str) -> Vec<u8> {
    let mut m = base("clear_world_policy");
    m.insert("world".into(), Value::from(world));
    encode(m)
}

fn parse_object(bytes: &[u8]) -> Result<Map<String, Value>, DhError> {
    if bytes.len() > MAX_REPLY_BYTES {
        return Err(DhError::Malformed(format!("{} bytes", bytes.len())));
    }
    match serde_json::from_slice::<Value>(bytes) {
        Ok(Value::Object(m)) => Ok(m),
        Ok(_) => Err(DhError::Malformed("not an object".into())),
        Err(e) => Err(DhError::Malformed(e.to_string())),
    }
}

/// The reply's `ok`, or the refusal.
fn check_ok(m: &Map<String, Value>) -> Result<(), DhError> {
    if !m.contains_key("v") {
        return Err(DhError::TooOld);
    }
    match m.get("ok").and_then(Value::as_bool) {
        Some(true) => Ok(()),
        Some(false) => {
            let code = m
                .get("error")
                .and_then(|e| e.get("code"))
                .and_then(Value::as_str)
                .unwrap_or("unknown");
            Err(DhError::Refused(code.chars().take(40).collect()))
        }
        None => Err(DhError::Malformed("no `ok`".into())),
    }
}

/// Parses a `hello` reply.
pub fn parse_hello(bytes: &[u8]) -> Result<HelloInfo, DhError> {
    let m = parse_object(bytes)?;
    check_ok(&m)?;
    let api = m.get("api").and_then(Value::as_object);
    let flag = |name: &str| api.and_then(|a| a.get(name)).and_then(Value::as_bool);
    Ok(HelloInfo {
        version: m
            .get("version")
            .and_then(Value::as_str)
            .map(|v| v.chars().take(32).collect())
            .unwrap_or_default(),
        api_enabled: flag("enabled").unwrap_or(false),
        allowed: flag("allowed").unwrap_or(false),
    })
}

/// Parses a `set_world_policy` reply: the seconds until it expires.
pub fn parse_set(bytes: &[u8]) -> Result<u64, DhError> {
    let m = parse_object(bytes)?;
    check_ok(&m)?;
    m.get("expires_in_seconds")
        .and_then(Value::as_u64)
        .ok_or_else(|| DhError::Malformed("no `expires_in_seconds`".into()))
}

/// Parses a `renew` reply: how many policies were renewed.
pub fn parse_renew(bytes: &[u8]) -> Result<u64, DhError> {
    let m = parse_object(bytes)?;
    check_ok(&m)?;
    m.get("renewed")
        .and_then(Value::as_u64)
        .ok_or_else(|| DhError::Malformed("no `renewed`".into()))
}

/// Parses a `clear_world_policy` reply (`removed`).
pub fn parse_clear(bytes: &[u8]) -> Result<bool, DhError> {
    let m = parse_object(bytes)?;
    check_ok(&m)?;
    Ok(m.get("removed").and_then(Value::as_bool).unwrap_or(false))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(b: Vec<u8>) -> String {
        String::from_utf8(b).unwrap()
    }

    // Golden strings: the examples of the fork's `distant-horizons-support-api/docs/index.md`
    // ("The messages a plugin sends to keep a world without LODs while it runs, then restore it").
    #[test]
    fn messages_match_the_documented_examples() {
        assert_eq!(s(hello_request()), r#"{"v":1,"op":"hello"}"#);
        assert_eq!(
            s(set_world_policy_request("pockets", 0)),
            r#"{"v":1,"op":"set_world_policy","world":"pockets","policy":{"render_distance":0},"ttl_seconds":60}"#
        );
        assert_eq!(s(renew_request()), r#"{"v":1,"op":"renew"}"#);
        assert_eq!(
            s(clear_world_policy_request("pockets")),
            r#"{"v":1,"op":"clear_world_policy","world":"pockets"}"#
        );
        assert_eq!(
            s(set_world_policy_request("world_in_a_jar", 12)),
            r#"{"v":1,"op":"set_world_policy","world":"world_in_a_jar","policy":{"render_distance":12},"ttl_seconds":60}"#
        );
        assert_eq!(
            s(set_world_policy_request("w", 99999)),
            r#"{"v":1,"op":"set_world_policy","world":"w","policy":{"render_distance":4096},"ttl_seconds":60}"#
        );
    }

    #[test]
    fn world_names_are_checked_against_the_pattern_alphabet() {
        assert!(valid_world_name("world_in_a_jar"));
        assert!(valid_world_name("pockets-1:a@b.c"));
        assert!(!valid_world_name(""));
        assert!(!valid_world_name("arena_*"));
        assert!(!valid_world_name("a?b"));
        assert!(!valid_world_name("with space"));
        assert!(!valid_world_name(&"x".repeat(151)));
    }

    #[test]
    fn replies_hello() {
        let ok = br#"{"v":1,"ok":true,"plugin":"DistantHorizonsSupportPumpkin","version":"0.2.0","protocols":[1],"dh":{"protocol":16,"version":"3.3.4"},"api":{"enabled":true,"allowed":true,"max_entries":64,"ttl_seconds":{"min":5,"max":3600,"default":60}}}"#;
        assert_eq!(
            parse_hello(ok).unwrap(),
            HelloInfo { version: "0.2.0".into(), api_enabled: true, allowed: true }
        );
        let denied = br#"{"v":1,"ok":true,"version":"0.2.0","api":{"enabled":true,"allowed":false}}"#;
        assert!(!parse_hello(denied).unwrap().allowed);
        let off = br#"{"v":1,"ok":true,"version":"0.2.0","api":{"enabled":false,"allowed":true}}"#;
        assert!(!parse_hello(off).unwrap().api_enabled);
        // a release from before the API answered every plugin like this
        assert_eq!(
            parse_hello(br#"{"ok":false,"error":"Expansion callback refused"}"#),
            Err(DhError::TooOld)
        );
        assert!(matches!(parse_hello(b"nope"), Err(DhError::Malformed(_))));
        assert!(matches!(parse_hello(b"[1]"), Err(DhError::Malformed(_))));
        assert!(matches!(parse_hello(br#"{"v":1}"#), Err(DhError::Malformed(_))));
        assert!(matches!(parse_hello(&vec![b' '; MAX_REPLY_BYTES + 1]), Err(DhError::Malformed(_))));
    }

    #[test]
    fn replies_set_renew_clear_and_errors() {
        assert_eq!(parse_set(br#"{"v":1,"ok":true,"expires_in_seconds":60}"#).unwrap(), 60);
        assert_eq!(parse_renew(br#"{"v":1,"ok":true,"renewed":1}"#).unwrap(), 1);
        assert_eq!(parse_renew(br#"{"v":1,"ok":true,"renewed":0}"#).unwrap(), 0);
        assert!(parse_clear(br#"{"v":1,"ok":true,"removed":true}"#).unwrap());
        assert!(!parse_clear(br#"{"v":1,"ok":true,"removed":false}"#).unwrap());
        assert_eq!(
            parse_set(br#"{"v":1,"ok":false,"error":{"code":"not_allowed","message":"x"}}"#),
            Err(DhError::Refused("not_allowed".into()))
        );
        assert_eq!(
            parse_set(br#"{"v":1,"ok":false,"error":{"code":"limit_reached","message":"x"}}"#),
            Err(DhError::Refused("limit_reached".into()))
        );
        assert!(matches!(parse_set(br#"{"v":1,"ok":true}"#), Err(DhError::Malformed(_))));
        assert!(matches!(parse_renew(br#"{"v":1,"ok":true,"renewed":-1}"#), Err(DhError::Malformed(_))));
        assert_eq!(parse_set(br#"{"ok":true}"#), Err(DhError::TooOld));
    }
}
