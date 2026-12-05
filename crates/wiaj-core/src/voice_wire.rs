//! Wire layer of the PumpkinVoice integration (plan 14 B): turns a [`VoiceTable`] into the
//! addon API's messages (types of the fork's `pumpkin-voice-api` crate), parses the replies
//! strictly, and decides what to send next ([`plan`]). Pure: the plugin does the IPC.
//!
//! Protocol: `docs/ADDON_API.md` of the fork (branch `feat/addon-api`). Every request is JSON
//! with `v: 1`; the IPC call itself succeeds whenever PumpkinVoice is loaded, an API error is
//! `{"ok":false,"error":{"code":…}}`, an outer error means "not loaded", and an inner error
//! string means a release without the API. **Replies are untrusted input**: they are size
//! limited and parsed into typed structs, never indexed.

use pumpkin_voice_api::{
    ApiError, Bandwidth, Effect, ErrorCode, HelloResult, Lease, Locator, PlayerOverride, Removals, Render, Request,
    Route as WireRoute, Selector, ServerConfigResult, State, WhisperPolicy, Zone, decode_response,
};
use uuid::Uuid;

use crate::ids::{JarId, PlayerId};
use crate::voice_routes::{
    Dir, EffectDef, Loc, Patch, Place, PlayerEntry, Route, Sel, VoiceTable, ZoneEntry, effect_id, zone_id,
};

/// Largest reply the plugin parses (the API's own `hello` is about 600 bytes).
pub const MAX_REPLY_BYTES: usize = 64 * 1024;
/// Lease of every `set`, `patch` and `heartbeat`.
pub const TTL_MS: u64 = 15_000;
/// Time between heartbeats (a third of the lease, as the API recommends).
pub const HEARTBEAT_MS: u64 = TTL_MS / 3;
/// Ticks between two `hello` probes while the voice plugin is not (yet) usable.
pub const PROBE_INTERVAL_TICKS: u64 = 200;
/// A patch touching more entries than this is sent as a full `set` instead.
pub const PATCH_MAX_ENTRIES: usize = 64;

/// The plugin name to send to.
pub const PLUGIN: &str = pumpkin_voice_api::PLUGIN_NAME;

fn uuid_of(p: PlayerId) -> Uuid {
    Uuid::from_u128(p.as_u128())
}

fn locator(l: &Loc) -> Locator {
    match l {
        Loc::Fixed { world, pos } => Locator::fixed(world.clone(), *pos),
        Loc::Follow { player, offset } => Locator::follow(uuid_of(*player)).offset(*offset),
    }
}

fn selector(s: &Sel) -> Selector {
    match s {
        Sel::Zone(z) => Selector::zone(zone_id(*z)),
        Sel::Player(p) => Selector::player(uuid_of(*p)),
        Sel::Near { zone, at, radius, exclude } => {
            let mut sel = Selector::near(locator(at), *radius);
            if let Some(z) = zone {
                sel = Selector::zone(zone_id(*z)).and(sel);
            }
            if let Some(e) = exclude {
                sel = sel.and(Selector::player(uuid_of(*e)).not());
            }
            sel
        }
    }
}

fn route(r: &Route) -> WireRoute {
    let mut out = WireRoute::new(r.id.clone(), selector(&r.from), selector(&r.to))
        .render(match &r.place {
            Place::At(l) => Render::locational_at(locator(l)),
            Place::Ceiling => Render::overhead(),
        })
        .gain(r.gain)
        .hop(r.hop);
    if let Some(d) = r.distance {
        out = out.distance(d);
    }
    if r.muffle > 0 {
        out = out.effect(effect_id(r.muffle));
    }
    if r.relay_whisper {
        out = out.whisper(WhisperPolicy::Relay);
    }
    out
}

fn zone(z: &ZoneEntry) -> Zone {
    let out = Zone::new(zone_id(z.jar));
    match z.ceiling_y {
        Some(y) => out.ceiling_y(y),
        None => out,
    }
}

fn player(p: &PlayerEntry) -> PlayerOverride {
    let mut out = PlayerOverride::new(uuid_of(p.player));
    if let Some(z) = p.zone {
        out = out.zone(zone_id(z));
    }
    if let Some(b) = &p.body {
        out = out.body(Locator::fixed(b.world.clone(), b.pos));
    }
    out.spectator_exempt(p.spectator_exempt)
}

fn effect(e: &EffectDef) -> Effect {
    Effect::new(effect_id(e.level))
        .lowpass_hz(e.lowpass_hz)
        .stages(e.stages)
        .bandwidth(Bandwidth::Narrowband)
}

/// The API state of a whole table.
#[must_use]
pub fn state_of(t: &VoiceTable) -> State {
    State {
        zones: t.zones.iter().map(zone).collect(),
        players: t.players.iter().map(player).collect(),
        routes: t.routes.iter().map(route).collect(),
        effects: t.effects.iter().map(effect).collect(),
        categories: Vec::new(),
    }
}

/// `{"v":1,"op":"hello"}`.
#[must_use]
pub fn hello_request() -> Vec<u8> {
    Request::hello().encode()
}

/// `{"v":1,"op":"server_config"}`.
#[must_use]
pub fn server_config_request() -> Vec<u8> {
    Request::server_config().encode()
}

/// `{"v":1,"op":"get_state"}`.
#[must_use]
pub fn get_state_request() -> Vec<u8> {
    Request::get_state().encode()
}

/// `{"v":1,"op":"heartbeat","ttl_ms":15000}`.
#[must_use]
pub fn heartbeat_request() -> Vec<u8> {
    Request::heartbeat().ttl_ms(TTL_MS).encode()
}

/// `{"v":1,"op":"clear"}`.
#[must_use]
pub fn clear_request() -> Vec<u8> {
    Request::clear().encode()
}

/// A full `set` of `table` with the lease.
#[must_use]
pub fn set_request(t: &VoiceTable) -> Vec<u8> {
    Request::set(state_of(t)).ttl_ms(TTL_MS).encode()
}

/// A `patch` expecting generation `generation`.
#[must_use]
pub fn patch_request(p: &Patch, generation: u64) -> Vec<u8> {
    let remove = Removals {
        zones: p.remove_zones.iter().map(|z| zone_id(*z)).collect(),
        players: p.remove_players.iter().map(|x| uuid_of(*x)).collect(),
        routes: p.remove_routes.clone(),
        effects: p.remove_effects.iter().map(|l| effect_id(*l)).collect(),
        categories: Vec::new(),
    };
    let upsert = State {
        zones: p.upsert_zones.iter().map(zone).collect(),
        players: p.upsert_players.iter().map(player).collect(),
        routes: p.upsert_routes.iter().map(route).collect(),
        effects: p.upsert_effects.iter().map(effect).collect(),
        categories: Vec::new(),
    };
    Request::patch(remove, upsert).expect_gen(generation).ttl_ms(TTL_MS).encode()
}

// ---------------------------------------------------------------------------------------------
// Replies
// ---------------------------------------------------------------------------------------------

/// What the plugin needs from `hello`.
#[derive(Clone, Debug, PartialEq)]
pub struct HelloInfo {
    /// PumpkinVoice's version.
    pub plugin_version: String,
    /// The `effects` feature is offered and the transcoder works.
    pub effects: bool,
    /// Limits, clamped to this plugin's own caps.
    pub max_routes: usize,
    /// Player override cap.
    pub max_players: usize,
    /// Zone cap.
    pub max_zones: usize,
}

/// Why a reply is not a usable answer.
#[derive(Clone, Debug, PartialEq)]
pub enum ReplyError {
    /// The answer is larger than [`MAX_REPLY_BYTES`].
    TooLarge(usize),
    /// Not a valid API answer (not JSON, wrong shape).
    Malformed(String),
    /// The server answered with an API error.
    Api(ErrorCode, String),
}

impl std::fmt::Display for ReplyError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::TooLarge(n) => write!(f, "reply of {n} bytes is too large"),
            Self::Malformed(m) => write!(f, "malformed reply: {m}"),
            Self::Api(code, m) => write!(f, "{}: {m}", code.as_str()),
        }
    }
}

fn parse<T: serde::de::DeserializeOwned>(bytes: &[u8]) -> Result<T, ReplyError> {
    if bytes.len() > MAX_REPLY_BYTES {
        return Err(ReplyError::TooLarge(bytes.len()));
    }
    decode_response::<T>(bytes).map_err(|ApiError { code, message, .. }| {
        if code == ErrorCode::Internal {
            ReplyError::Malformed(message)
        } else {
            ReplyError::Api(code, message)
        }
    })
}

/// Parses the `hello` result. The protocol must offer version 1.
pub fn parse_hello(bytes: &[u8]) -> Result<HelloInfo, ReplyError> {
    let h: HelloResult = parse(bytes)?;
    if !h.supported_versions.contains(&1) {
        return Err(ReplyError::Malformed(format!(
            "no protocol version 1 in {:?}",
            h.supported_versions
        )));
    }
    let cap = |v: u32, max: usize| usize::try_from(v).unwrap_or(max).min(max);
    Ok(HelloInfo {
        plugin_version: h.plugin_version.chars().take(32).collect(),
        effects: h.has_feature("effects") && h.transcode.available,
        max_routes: cap(h.limits.max_routes, crate::voice_routes::DEFAULT_MAX_ROUTES),
        max_players: cap(h.limits.max_players, crate::voice_routes::DEFAULT_MAX_PLAYERS),
        max_zones: cap(h.limits.max_zones, crate::voice_routes::DEFAULT_MAX_ZONES),
    })
}

/// A `set` / `patch` / `heartbeat` result: the generation.
pub fn parse_lease(bytes: &[u8]) -> Result<u64, ReplyError> {
    let lease: Lease = parse(bytes)?;
    Ok(lease.generation)
}

/// A `clear` result.
pub fn parse_cleared(bytes: &[u8]) -> Result<bool, ReplyError> {
    let c: pumpkin_voice_api::Cleared = parse(bytes)?;
    Ok(c.cleared)
}

/// The voice distance of `server_config` (finite, `1..=1 000 000`).
pub fn parse_voice_distance(bytes: &[u8]) -> Result<f64, ReplyError> {
    let c: ServerConfigResult = parse(bytes)?;
    if c.max_voice_distance.is_finite() {
        Ok(c.max_voice_distance.clamp(1.0, 1_000_000.0))
    } else {
        Err(ReplyError::Malformed("max_voice_distance is not finite".into()))
    }
}

/// `get_state`: generation, and the number of zones, players and routes the voice plugin holds.
pub fn parse_state_counts(bytes: &[u8]) -> Result<(u64, usize, usize, usize), ReplyError> {
    let s: pumpkin_voice_api::StateSnapshot = parse(bytes)?;
    Ok((s.generation, s.state.zones.len(), s.state.players.len(), s.state.routes.len()))
}

// ---------------------------------------------------------------------------------------------
// What to send next
// ---------------------------------------------------------------------------------------------

/// What the voice plugin holds of us, as far as we know.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Sync {
    /// Current generation, `None` while the voice plugin has no state of ours.
    pub generation: Option<u64>,
    /// The table the voice plugin holds.
    pub sent: VoiceTable,
    /// Milliseconds (monotonic) of the last accepted `set`/`patch`/`heartbeat`.
    pub last_contact_ms: u64,
}

/// The next message to send.
#[derive(Clone, Debug, PartialEq)]
pub enum Step {
    /// Nothing to do (zero work).
    Nothing,
    /// A full `set` of the desired table.
    Set,
    /// A `patch`.
    Patch(Patch),
    /// A `heartbeat`.
    Heartbeat,
    /// A `clear` (the desired table is empty: take the voice plugin's fast path again).
    Clear,
}

/// Decides the next message. `desired` is the freshly computed table (only meaningful when
/// `dirty`, but cheap to compare: tables are small).
#[must_use]
pub fn plan(sync: &Sync, desired: &VoiceTable, dirty: bool, now_ms: u64) -> Step {
    match (sync.generation, desired.is_empty()) {
        (None, true) => Step::Nothing,
        (None, false) => Step::Set,
        (Some(_), true) => Step::Clear,
        (Some(_), false) => {
            if dirty {
                let p = crate::voice_routes::diff(&sync.sent, desired);
                if p.len() > PATCH_MAX_ENTRIES {
                    return Step::Set;
                }
                if !p.is_empty() {
                    return Step::Patch(p);
                }
            }
            if now_ms.saturating_sub(sync.last_contact_ms) >= HEARTBEAT_MS {
                Step::Heartbeat
            } else {
                Step::Nothing
            }
        }
    }
}

/// How the sender reacts to an API error code.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum Recovery {
    /// Forget the generation and send a full `set` next time (state lost or generation drifted).
    Resend,
    /// The voice plugin refuses us (`forbidden`, `api_disabled`, `unsupported_version`): stop and
    /// probe again later.
    Refused,
    /// Something is wrong with the state itself (`invalid_argument`, `limit_exceeded`,
    /// `conflict`): drop it and retry a full `set` after the next change; log.
    Rejected,
    /// A server-side failure: retry later.
    Retry,
}

/// Classifies an API error.
#[must_use]
pub fn recovery_for(code: ErrorCode) -> Recovery {
    match code {
        ErrorCode::NoState | ErrorCode::GenMismatch => Recovery::Resend,
        ErrorCode::Forbidden | ErrorCode::ApiDisabled | ErrorCode::UnsupportedVersion => Recovery::Refused,
        ErrorCode::InvalidArgument | ErrorCode::LimitExceeded | ErrorCode::Conflict | ErrorCode::BadRequest => {
            Recovery::Rejected
        }
        ErrorCode::NotImplemented | ErrorCode::UnknownOp | ErrorCode::Internal | ErrorCode::Unknown => {
            Recovery::Retry
        }
    }
}

/// Direction label for logs.
#[must_use]
pub fn dir_label(d: Dir) -> &'static str {
    match d {
        Dir::Out => "out",
        Dir::In => "in",
    }
}

/// The zone-id string of a jar (re-exported for log lines).
#[must_use]
pub fn zone_label(j: JarId) -> String {
    zone_id(j)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::containment::{Body, Containment, JarHolder, ZoneInfo};
    use crate::voice_routes::{VoiceConfig, compute};

    fn j(n: u128) -> JarId {
        JarId::from_u128(n)
    }
    fn p(n: u128) -> PlayerId {
        PlayerId::from_u128(0x61699b2e_d327_4a01_9f1e_0ea8c3f06bc0 + n)
    }
    fn s(bytes: Vec<u8>) -> String {
        String::from_utf8(bytes).unwrap()
    }
    fn world() -> Containment {
        let mut c = Containment::new();
        c.set_jar(j(0x6f1e), ZoneInfo { ceiling_y: 118.0 }, JarHolder::Player(p(1)));
        c.set_body(p(1), Body::normal(None));
        c.set_body(p(2), Body::normal(Some(j(0x6f1e))));
        c
    }
    fn table() -> VoiceTable {
        compute(&world(), &VoiceConfig::default(), &|w: &str| Some(w.to_owned()))
    }

    // Golden JSON: every message the plugin sends to PumpkinVoice. Changing one is a protocol
    // change (compare `pumpkin-voice-api/src/tests.rs` of the fork).

    #[test]
    fn simple_messages_match_golden_json() {
        assert_eq!(s(hello_request()), r#"{"v":1,"op":"hello"}"#);
        assert_eq!(s(server_config_request()), r#"{"v":1,"op":"server_config"}"#);
        assert_eq!(s(get_state_request()), r#"{"v":1,"op":"get_state"}"#);
        assert_eq!(s(clear_request()), r#"{"v":1,"op":"clear"}"#);
        assert_eq!(s(heartbeat_request()), r#"{"v":1,"op":"heartbeat","ttl_ms":15000}"#);
    }

    #[test]
    fn set_matches_golden_json() {
        let golden = concat!(
            r#"{"v":1,"op":"set","ttl_ms":15000,"state":{"#,
            r#""zones":[{"id":"jar:00000000-0000-0000-0000-000000006f1e","hears_outside":false,"heard_outside":false,"ceiling_y":118.0}],"#,
            r#""players":[{"player":"61699b2e-d327-4a01-9f1e-0ea8c3f06bc2","priority":0,"zone":"jar:00000000-0000-0000-0000-000000006f1e","#,
            r#""spectator_exempt":false,"mute":false,"deafen":false}],"#,
            r#""routes":["#,
            r#"{"id":"i-136f9cb153bae558","from":{"player":"61699b2e-d327-4a01-9f1e-0ea8c3f06bc1"},"to":{"zone":"jar:00000000-0000-0000-0000-000000006f1e"},"#,
            r#""render":{"mode":"overhead"},"gain":1.3,"priority":0,"hop":1,"whisper":"drop","include_group_audio":false,"reach_isolated_groups":false},"#,
            r#"{"id":"o-d75ee7d0938cb896","from":{"zone":"jar:00000000-0000-0000-0000-000000006f1e"},"to":{"player":"61699b2e-d327-4a01-9f1e-0ea8c3f06bc1"},"#,
            r#""render":{"mode":"locational","anchor":{"follow":{"player":"61699b2e-d327-4a01-9f1e-0ea8c3f06bc1","offset":[0.0,-0.6,0.0]}}},"#,
            r#""gain":0.4,"effect":"wall1","priority":0,"hop":1,"whisper":"drop","include_group_audio":false,"reach_isolated_groups":false}],"#,
            r#""effects":[{"id":"wall1","gain":1.0,"lowpass_hz":1200.0,"stages":2,"bandwidth":"narrowband","soft_clip":true}]}}"#,
        );
        assert_eq!(s(set_request(&table())), golden);
        // the fork's strict parser accepts exactly what we send
        assert_eq!(Request::decode(golden.as_bytes()).unwrap().encode(), golden.as_bytes());
    }

    #[test]
    fn route_ids_are_stable_hashes() {
        let t = table();
        let ids: Vec<&str> = t.routes.iter().map(|r| r.id.as_str()).collect();
        assert_eq!(ids.len(), 2);
        assert!(ids.iter().all(|i| i.len() == 18 && (i.starts_with("o-") || i.starts_with("i-"))));
        // hashes of a fixed edge never change between releases
        assert_eq!(ids, vec!["i-136f9cb153bae558", "o-d75ee7d0938cb896"]);
    }

    #[test]
    fn patch_matches_golden_json_and_roundtrips_through_the_fork_parser() {
        let before = table();
        let mut c = world();
        c.set_body(p(3), Body::normal(None));
        c.set_holder(j(0x6f1e), JarHolder::Player(p(3)));
        let after = compute(&c, &VoiceConfig::default(), &|w: &str| Some(w.to_owned()));
        let patch = crate::voice_routes::diff(&before, &after);
        let req = patch_request(&patch, 7);
        let text = s(req.clone());
        assert!(text.starts_with(r#"{"v":1,"op":"patch","gen":7,"ttl_ms":15000,"upsert":{"routes":["#), "{text}");
        assert!(!text.contains(r#""remove""#), "same ids: nothing to remove: {text}");
        // the fork's own parser accepts what we send (strict: unknown fields are rejected)
        let parsed = Request::decode(&req).unwrap();
        assert_eq!(parsed.encode(), req);
        // removals
        let mut c = world();
        c.set_holder(j(0x6f1e), JarHolder::None);
        let none = compute(&c, &VoiceConfig::default(), &|w: &str| Some(w.to_owned()));
        let text = s(patch_request(&crate::voice_routes::diff(&before, &none), 2));
        assert!(text.contains(r#""remove":{"routes":["#) && text.contains(r#""effects":["wall1"]"#), "{text}");
        assert!(Request::decode(text.as_bytes()).is_ok());
    }

    #[test]
    fn spectator_override_and_selectors_roundtrip() {
        use crate::containment::{FixedBody, SpectatorBody};
        let mut c = Containment::new();
        c.set_jar(j(1), ZoneInfo { ceiling_y: 100.0 }, JarHolder::Player(p(1)));
        c.set_body(p(1), Body::normal(None));
        c.set_body(
            p(2),
            Body { zone: Some(j(1)), online: true, fixed: Some(FixedBody { world: "wij".into(), pos: [1.0, 2.0, 3.0], kind: SpectatorBody::Follow }) },
        );
        let mut cf = VoiceConfig::default();
        cf.carried_bystander_radius = 6.0;
        let t = compute(&c, &cf, &|w: &str| Some(w.to_owned()));
        let text = s(set_request(&t));
        assert!(text.contains(r#""speak_from":{"fixed":{"world":"wij","pos":[1.0,3.0,3.0]}}"#), "{text}");
        assert!(text.contains(r#""listen_at":{"fixed":{"world":"wij","pos":[1.0,3.0,3.0]}}"#), "{text}");
        assert!(text.contains(r#""spectator_exempt":true"#));
        assert!(text.contains(r#""all_of":[{"near":{"at":{"follow":{"player""#), "{text}");
        assert!(text.contains(r#"{"not":{"player":"#), "{text}");
        let parsed = Request::decode(text.as_bytes()).unwrap();
        assert_eq!(parsed.encode(), text.as_bytes());
    }

    #[test]
    fn replies_are_parsed_strictly() {
        let hello = br#"{"v":1,"ok":true,"result":{"protocol":1,"supported_versions":[1],"plugin_version":"1.2.0","features":["overrides","zones","routes","effects"],"transcode":{"available":true,"budget_us_per_tick":3000,"max_streams":32},"ttl_ms":{"default":10000,"min":1000,"max":300000},"limits":{"max_zones":256,"max_players":1024,"max_routes":100,"max_effects":16,"max_categories":8,"max_selector_terms":256,"max_deliveries_per_frame":512,"max_message_bytes":1048576},"allow_group_audio_routes":false}}"#;
        let h = parse_hello(hello).unwrap();
        assert!(h.effects);
        assert_eq!((h.max_routes, h.max_players, h.max_zones), (100, 1024, 256));
        assert_eq!(h.plugin_version, "1.2.0");
        // without the transcoder: no effects
        let no_fx = String::from_utf8(hello.to_vec()).unwrap().replace(r#""available":true"#, r#""available":false"#);
        assert!(!parse_hello(no_fx.as_bytes()).unwrap().effects);
        let no_feature = String::from_utf8(hello.to_vec()).unwrap().replace(r#","effects""#, "");
        assert!(!parse_hello(no_feature.as_bytes()).unwrap().effects);
        // limits above our caps are clamped
        let big = String::from_utf8(hello.to_vec()).unwrap().replace(r#""max_routes":100"#, r#""max_routes":99999"#);
        assert_eq!(parse_hello(big.as_bytes()).unwrap().max_routes, 256);
        // garbage, wrong shape, wrong version, oversize
        assert!(matches!(parse_hello(b"not json"), Err(ReplyError::Malformed(_))));
        assert!(matches!(parse_hello(br#"{"ok":true}"#), Err(ReplyError::Malformed(_))));
        assert!(matches!(parse_hello(br#"{"v":1,"ok":true,"result":{"x":1}}"#), Err(ReplyError::Malformed(_))));
        let v2 = String::from_utf8(hello.to_vec()).unwrap().replace(r#""supported_versions":[1]"#, r#""supported_versions":[2]"#);
        assert!(matches!(parse_hello(v2.as_bytes()), Err(ReplyError::Malformed(_))));
        assert!(matches!(parse_hello(&vec![b' '; MAX_REPLY_BYTES + 1]), Err(ReplyError::TooLarge(_))));
        // api errors keep their code
        let err = br#"{"v":1,"ok":false,"error":{"code":"no_state","message":"x"}}"#;
        assert!(matches!(parse_lease(err), Err(ReplyError::Api(ErrorCode::NoState, _))));
        assert_eq!(parse_lease(br#"{"v":1,"ok":true,"result":{"gen":4,"expires_in_ms":15000}}"#).unwrap(), 4);
        assert!(parse_lease(br#"{"v":1,"ok":true,"result":{"gen":-1,"expires_in_ms":1}}"#).is_err());
        assert_eq!(parse_cleared(br#"{"v":1,"ok":true,"result":{"cleared":true}}"#).unwrap(), true);
        let cfg = br#"{"v":1,"ok":true,"result":{"max_voice_distance":32.0,"whisper_distance":8.0,"broadcast_range":33.0,"codec":"VOIP","mtu_size":1024,"groups_enabled":true,"spectator_interaction":false,"spectator_player_possession":false,"categories":[]}}"#;
        assert_eq!(parse_voice_distance(cfg).unwrap(), 32.0);
        assert!(parse_voice_distance(br#"{"v":1,"ok":true,"result":{"max_voice_distance":1e999}}"#).is_err());
    }

    #[test]
    fn plan_walks_the_lifecycle() {
        let empty = VoiceTable::default();
        let t = table();
        let mut sync = Sync::default();
        assert_eq!(plan(&sync, &empty, true, 0), Step::Nothing, "nothing occupied, nothing remote: zero work");
        assert_eq!(plan(&sync, &t, true, 0), Step::Set);
        sync = Sync { generation: Some(3), sent: t.clone(), last_contact_ms: 1_000 };
        assert_eq!(plan(&sync, &t, true, 1_100), Step::Nothing);
        assert_eq!(plan(&sync, &t, false, 1_000 + HEARTBEAT_MS), Step::Heartbeat);
        assert_eq!(plan(&sync, &t, false, 1_000 + HEARTBEAT_MS - 1), Step::Nothing);
        assert_eq!(plan(&sync, &empty, true, 1_100), Step::Clear);
        let mut c = world();
        c.set_body(p(3), Body::normal(Some(j(0x6f1e))));
        let more = compute(&c, &VoiceConfig::default(), &|w: &str| Some(w.to_owned()));
        match plan(&sync, &more, true, 1_100) {
            Step::Patch(patch) => assert_eq!(patch.upsert_players.len(), 1),
            other => panic!("{other:?}"),
        }
        // a huge change is a full set
        let mut big = Containment::new();
        for n in 1..=100u128 {
            big.set_jar(j(n), ZoneInfo { ceiling_y: 1.0 }, JarHolder::Player(p(n)));
            big.set_body(p(n), Body::normal(None));
            big.set_body(p(500 + n), Body::normal(Some(j(n))));
        }
        let big_t = compute(&big, &VoiceConfig::default(), &|w: &str| Some(w.to_owned()));
        assert_eq!(plan(&sync, &big_t, true, 1_100), Step::Set);
    }

    #[test]
    fn error_codes_map_to_recoveries() {
        assert_eq!(recovery_for(ErrorCode::NoState), Recovery::Resend);
        assert_eq!(recovery_for(ErrorCode::GenMismatch), Recovery::Resend);
        assert_eq!(recovery_for(ErrorCode::Forbidden), Recovery::Refused);
        assert_eq!(recovery_for(ErrorCode::ApiDisabled), Recovery::Refused);
        assert_eq!(recovery_for(ErrorCode::LimitExceeded), Recovery::Rejected);
        assert_eq!(recovery_for(ErrorCode::Internal), Recovery::Retry);
        assert_eq!(recovery_for(ErrorCode::Unknown), Recovery::Retry);
    }
}
