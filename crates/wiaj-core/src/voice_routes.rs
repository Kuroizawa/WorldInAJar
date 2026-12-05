//! Voice routing table (plan 14 A2): who hears whom through the glass of a jar, computed from the
//! [`Containment`] model alone. No audio, no host: the table is sent to the voice plugin only when
//! it changes ([`diff`] gives the patch), the voice plugin does the rest per frame against live
//! positions.
//!
//! # Rules (owner decisions of plan 14, research §2f)
//!
//! * **Out** (inside → holder): quiet and muffled, positioned at the holder's hip (a carried jar)
//!   or at the glass (a placed jar, with natural falloff inside the voice range). Gain
//!   `out_gain^k` and muffle `min(k, 3)` at hop `k`.
//! * **In** (holder → inside): from the ceiling, no falloff. Hop 1: gain `in_gain` (times the
//!   boost where the voice plugin can apply it), no muffle; every further hop multiplies the gain
//!   by `0.7` and adds a muffle level.
//! * Jars chain hop by hop through carriers' and placements' zones ([`Containment::jar_chain`]);
//!   a walk is cut where it would reach a zone it already passed (a loop), at `max_depth`, and
//!   when the gain falls below [`GAIN_FLOOR`].
//! * Monotone: an outward path never turns inward and vice versa, so two jars carried by the same
//!   player (siblings) never hear each other.
//! * **Exactly once**: the voice plugin serves proximity first, then the route with the lowest hop
//!   per listener. The table therefore only has to be ordered by hop.
//! * A jar in an ender chest, a dropped item, a container or at an unknown place has no holder
//!   and no route. A carrier that is offline is no holder.
//!
//! Spectators speak and hear from their *body* (a fixed point): they get a player entry with
//! `speak_from` / `listen_at` and an exemption from the voice plugin's spectator settings.
//!
//! # Identities
//!
//! Zone ids are `jar:<uuid>`. Route ids are a hash of the edge (`o-…` outward from a zone and hop,
//! `i-…` inward to a zone and hop, `ob-…` / `ib-…` bystanders), so the **same edge keeps the same
//! id** when the holder changes (handover = upsert), and equal inputs give byte-equal tables.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;

use crate::containment::{Containment, FixedBody, JarHolder, Placement};
use crate::ids::{JarId, PlayerId};

/// Gain below which a hop is inaudible and the walk stops.
pub const GAIN_FLOOR: f64 = 0.05;
/// Highest muffle level (`wall1`..`wall3`).
pub const MAX_MUFFLE: u8 = 3;
/// Factor per further inward hop.
pub const INWARD_HOP_FACTOR: f64 = 0.7;
/// Bystander out gain relative to `out_gain` (carried jar, `carried-bystander-radius`).
pub const BYSTANDER_OUT_FACTOR: f64 = 0.5;
/// Bystander in gain relative to `in_gain`.
pub const BYSTANDER_IN_FACTOR: f64 = 0.6;
/// Eye height of a standing player above the feet.
pub const EYE_HEIGHT: f64 = 1.62;
/// Offset of a carried jar from the carrier's feet/eye: the hip.
pub const HIP_OFFSET: [f64; 3] = [0.0, -0.6, 0.0];
/// Default cap of routes in one table (the voice plugin's default `max_routes`).
pub const DEFAULT_MAX_ROUTES: usize = 256;
/// Default cap of player entries.
pub const DEFAULT_MAX_PLAYERS: usize = 1024;
/// Default cap of zones.
pub const DEFAULT_MAX_ZONES: usize = 256;
/// Voice distance assumed until `server_config` was read (`max_voice_distance` default).
pub const DEFAULT_VOICE_DISTANCE: f64 = 48.0;

/// Settings of the table computation (`voice.*` of the config, plus what the voice plugin said).
#[derive(Clone, Debug, PartialEq)]
pub struct VoiceConfig {
    /// `voice.out-gain`.
    pub out_gain: f64,
    /// `voice.in-gain`.
    pub in_gain: f64,
    /// `voice.in-boost` (applied to the hop-1 inward gain only when [`Self::effects`]).
    pub in_boost: f64,
    /// `voice.muffle`: reference muffle effects (needs [`Self::effects`] too).
    pub muffle: bool,
    /// `voice.carried-bystander-radius`, 0 = off.
    pub carried_bystander_radius: f64,
    /// `voice.placed-range`, 0 = [`Self::voice_distance`].
    pub placed_range: f64,
    /// `voice.relay-whisper`.
    pub relay_whisper: bool,
    /// `voice.max-depth`.
    pub max_depth: usize,
    /// The voice plugin's `max_voice_distance`.
    pub voice_distance: f64,
    /// The voice plugin accepts effects (feature `effects` and a working transcoder).
    pub effects: bool,
    /// Route cap (the voice plugin's limit, at most [`DEFAULT_MAX_ROUTES`]).
    pub max_routes: usize,
    /// Player entry cap.
    pub max_players: usize,
    /// Zone cap.
    pub max_zones: usize,
}

impl Default for VoiceConfig {
    fn default() -> Self {
        Self {
            out_gain: 0.4,
            in_gain: 1.0,
            in_boost: 1.3,
            muffle: true,
            carried_bystander_radius: 0.0,
            placed_range: 0.0,
            relay_whisper: false,
            max_depth: 8,
            voice_distance: DEFAULT_VOICE_DISTANCE,
            effects: true,
            max_routes: DEFAULT_MAX_ROUTES,
            max_players: DEFAULT_MAX_PLAYERS,
            max_zones: DEFAULT_MAX_ZONES,
        }
    }
}

impl VoiceConfig {
    /// The radius of the "near the glass" selector of a placed jar.
    #[must_use]
    pub fn placed_radius(&self) -> f64 {
        if self.placed_range > 0.0 {
            self.placed_range
        } else {
            self.voice_distance
        }
        .clamp(1.0, 1_000_000.0)
    }
}

/// A point the voice plugin resolves: fixed, or following an online player.
#[derive(Clone, Debug, PartialEq)]
pub enum Loc {
    /// A fixed point in a world (the voice plugin's world id).
    Fixed {
        /// World id.
        world: String,
        /// Position.
        pos: [f64; 3],
    },
    /// A player's live position plus an offset.
    Follow {
        /// The followed player.
        player: PlayerId,
        /// Offset added to feet and eye.
        offset: [f64; 3],
    },
}

/// A selector of speakers or listeners.
#[derive(Clone, Debug, PartialEq)]
pub enum Sel {
    /// Everybody whose body is in this jar's zone.
    Zone(JarId),
    /// One player.
    Player(PlayerId),
    /// Players within `radius` of `at`, optionally only those in `zone` and without `exclude`.
    Near {
        /// Only members of this zone (`None`: no restriction, outside placement).
        zone: Option<JarId>,
        /// Centre.
        at: Loc,
        /// Radius in blocks.
        radius: f64,
        /// A player that is never matched (the carrier of a bystander route).
        exclude: Option<PlayerId>,
    },
}

/// Direction of a route: through the glass outward or inward.
#[derive(Copy, Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Dir {
    /// Inside → holder.
    Out,
    /// Holder → inside.
    In,
}

/// How the sound is placed for the listener.
#[derive(Clone, Debug, PartialEq)]
pub enum Place {
    /// At an anchor with natural falloff (the voice plugin's `locational` mode).
    At(Loc),
    /// From the ceiling of the listener's zone, no falloff (`overhead`).
    Ceiling,
}

/// One route.
#[derive(Clone, Debug, PartialEq)]
pub struct Route {
    /// Stable id of the edge.
    pub id: String,
    /// Direction.
    pub dir: Dir,
    /// Relay depth (1 = the glass of the speaker's own jar).
    pub hop: u8,
    /// Speakers.
    pub from: Sel,
    /// Listeners.
    pub to: Sel,
    /// Placement of the sound.
    pub place: Place,
    /// Attenuation distance (`None`: the speaker's).
    pub distance: Option<f64>,
    /// Gain; above 1 only where the voice plugin transcodes.
    pub gain: f64,
    /// Muffle level 0..=3 (0 = no effect).
    pub muffle: u8,
    /// Whispered frames are relayed too.
    pub relay_whisper: bool,
}

/// A zone of the table.
#[derive(Clone, Debug, PartialEq)]
pub struct ZoneEntry {
    /// The jar.
    pub jar: JarId,
    /// Ceiling for overhead rendering.
    pub ceiling_y: Option<f64>,
}

/// Where a spectator's body is, in the voice plugin's terms.
#[derive(Clone, Debug, PartialEq)]
pub struct BodyEntry {
    /// World id.
    pub world: String,
    /// Position.
    pub pos: [f64; 3],
}

/// A player override.
#[derive(Clone, Debug, PartialEq)]
pub struct PlayerEntry {
    /// The player.
    pub player: PlayerId,
    /// The zone of their body.
    pub zone: Option<JarId>,
    /// Spectators: speak and listen from here instead of the camera.
    pub body: Option<BodyEntry>,
    /// Ignore the voice plugin's spectator settings (set whenever `body` is).
    pub spectator_exempt: bool,
}

/// A muffle effect definition (`wall1`..`wall3`).
#[derive(Clone, Debug, PartialEq)]
pub struct EffectDef {
    /// Level 1..=3.
    pub level: u8,
    /// Low-pass cutoff in Hz.
    pub lowpass_hz: f64,
    /// Biquad sections.
    pub stages: u8,
}

/// Effects referenced by [`Route::muffle`].
pub const EFFECTS: [EffectDef; 3] = [
    EffectDef { level: 1, lowpass_hz: 1200.0, stages: 2 },
    EffectDef { level: 2, lowpass_hz: 700.0, stages: 2 },
    EffectDef { level: 3, lowpass_hz: 400.0, stages: 3 },
];

/// Id of the effect of a muffle level (`wall1`..).
#[must_use]
pub fn effect_id(level: u8) -> String {
    format!("wall{level}")
}

/// The whole routing state of this plugin.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct VoiceTable {
    /// Zones, sorted by id.
    pub zones: Vec<ZoneEntry>,
    /// Player overrides, sorted by player.
    pub players: Vec<PlayerEntry>,
    /// Effects in use (empty without muffle).
    pub effects: Vec<EffectDef>,
    /// Routes, sorted by `(hop, id)`.
    pub routes: Vec<Route>,
    /// Some routes were dropped to respect the cap.
    pub truncated: bool,
}

impl VoiceTable {
    /// The empty table (`const`, for statics).
    #[must_use]
    pub const fn empty() -> Self {
        Self {
            zones: Vec::new(),
            players: Vec::new(),
            effects: Vec::new(),
            routes: Vec::new(),
            truncated: false,
        }
    }

    /// Nothing to send: no occupied jar, no spectator body.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.zones.is_empty() && self.players.is_empty() && self.routes.is_empty()
    }
}

/// Zone id on the wire.
#[must_use]
pub fn zone_id(jar: JarId) -> String {
    format!("jar:{jar}")
}

fn fnv1a(parts: &[&str]) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for part in parts {
        for b in part.bytes().chain(std::iter::once(0x1f)) {
            h ^= u64::from(b);
            h = h.wrapping_mul(0x0100_0000_01b3);
        }
    }
    h
}

fn edge_id(kind: &str, jar: JarId, hop: u8) -> String {
    let h = fnv1a(&[kind, &jar.to_string(), &hop.to_string()]);
    format!("{kind}-{h:016x}")
}

/// The anchor of a carried jar on `carrier`'s body (hip of the live player, or the fixed body of
/// a spectator).
fn carrier_anchor(c: &Containment, carrier: PlayerId, voice_world: &dyn Fn(&str) -> Option<String>) -> Option<Loc> {
    match c.body(carrier).and_then(|b| b.fixed.as_ref()) {
        Some(fixed) => Some(Loc::Fixed {
            world: voice_world(&fixed.world)?,
            pos: [
                fixed.pos[0] + HIP_OFFSET[0],
                fixed.pos[1] + HIP_OFFSET[1] + EYE_HEIGHT,
                fixed.pos[2] + HIP_OFFSET[2],
            ],
        }),
        None => Some(Loc::Follow {
            player: carrier,
            offset: HIP_OFFSET,
        }),
    }
}

/// How a holder looks to the walks.
struct HolderView {
    /// Selector matching the holder's listeners (a carrier, or the players at the glass).
    listeners: Sel,
    /// Selector matching the holder as a speaker.
    speakers: Sel,
    /// Anchor of the sound for outward routes.
    anchor: Loc,
    /// Attenuation distance of outward routes (`None` for a carried jar).
    distance: Option<f64>,
    /// Zone the holder is in (`None`: outside).
    zone: Option<JarId>,
}

fn holder_view(
    c: &Containment,
    jar: JarId,
    cfg: &VoiceConfig,
    voice_world: &dyn Fn(&str) -> Option<String>,
) -> Option<HolderView> {
    match c.holder(jar) {
        JarHolder::None => None,
        JarHolder::Player(p) => {
            let body = c.body(*p)?;
            if !body.online {
                return None;
            }
            Some(HolderView {
                listeners: Sel::Player(*p),
                speakers: Sel::Player(*p),
                anchor: carrier_anchor(c, *p, voice_world)?,
                distance: None,
                zone: body.zone,
            })
        }
        JarHolder::Placed(Placement { world, pos, zone }) => {
            let world = voice_world(world)?;
            let at = Loc::Fixed { world, pos: *pos };
            let radius = cfg.placed_radius();
            let sel = Sel::Near {
                zone: *zone,
                at: at.clone(),
                radius,
                exclude: None,
            };
            Some(HolderView {
                listeners: sel.clone(),
                speakers: sel,
                anchor: at,
                distance: Some(radius),
                zone: *zone,
            })
        }
    }
}

fn hop_u8(hop: usize) -> u8 {
    u8::try_from(hop).unwrap_or(u8::MAX)
}

fn clamp_gain(g: f64) -> f64 {
    if g.is_finite() { g.clamp(0.0, 4.0) } else { 0.0 }
}

/// Computes the routing table.
///
/// `voice_world` maps a world key of this plugin to the id the voice plugin uses for it, or `None`
/// when that id would be ambiguous (the Nether and the End of a level share their folder name with
/// the overworld): such a place cannot be addressed and is left out.
#[must_use]
pub fn compute(
    c: &Containment,
    cfg: &VoiceConfig,
    voice_world: &dyn Fn(&str) -> Option<String>,
) -> VoiceTable {
    let max_depth = cfg.max_depth.clamp(1, 8);
    let mut routes: Vec<Route> = Vec::new();
    let mut zones: BTreeSet<JarId> = BTreeSet::new();

    // Occupied zones: at least one online body (spectator bodies count: they speak and hear there).
    let mut occupied: BTreeMap<JarId, usize> = BTreeMap::new();
    for (_, body) in c.bodies() {
        if body.online
            && let Some(z) = body.zone
        {
            *occupied.entry(z).or_insert(0) += 1;
        }
    }

    for &jar in occupied.keys() {
        zones.insert(jar);
        let chain = c.jar_chain(jar, max_depth.saturating_add(1));
        outward_routes(c, cfg, voice_world, jar, &chain, max_depth, &mut routes);
        inward_routes(c, cfg, voice_world, jar, &chain, max_depth, &mut routes);
        bystander_routes(c, cfg, jar, &mut routes);
    }

    // Zones referenced by routes must exist.
    for r in &routes {
        for sel in [&r.from, &r.to] {
            match sel {
                Sel::Zone(z) => {
                    zones.insert(*z);
                }
                Sel::Near { zone: Some(z), .. } => {
                    zones.insert(*z);
                }
                _ => {}
            }
        }
    }

    // Player entries: everybody inside a zone, plus every spectator body.
    let mut players: Vec<PlayerEntry> = Vec::new();
    for (pid, body) in c.bodies() {
        if !body.online {
            continue;
        }
        let spectator_body = body.fixed.as_ref().and_then(|f| fixed_entry(f, voice_world));
        if body.zone.is_none() && spectator_body.is_none() {
            continue;
        }
        if let Some(z) = body.zone {
            zones.insert(z);
        }
        players.push(PlayerEntry {
            player: pid,
            zone: body.zone,
            spectator_exempt: spectator_body.is_some(),
            body: spectator_body,
        });
    }

    let mut table = VoiceTable {
        zones: zones
            .into_iter()
            .map(|jar| ZoneEntry {
                jar,
                ceiling_y: c.zone_info(jar).map(|z| z.ceiling_y).filter(|y| y.is_finite()),
            })
            .collect(),
        ..VoiceTable::default()
    };
    table.zones.sort_by_key(|z| zone_id(z.jar));
    if table.zones.len() > cfg.max_zones {
        table.zones.truncate(cfg.max_zones);
        table.truncated = true;
    }
    players.sort_by_key(|p| p.player);
    if players.len() > cfg.max_players {
        players.truncate(cfg.max_players);
        table.truncated = true;
    }
    table.players = players;

    // A route may only name zones that made it into the table.
    let have: BTreeSet<JarId> = table.zones.iter().map(|z| z.jar).collect();
    routes.retain(|r| [&r.from, &r.to].into_iter().all(|s| sel_zones_present(s, &have)));
    for p in &mut table.players {
        if p.zone.is_some_and(|z| !have.contains(&z)) {
            p.zone = None;
        }
    }

    // Effects are only referenced, and only defined, when they can be applied.
    if !(cfg.effects && cfg.muffle) {
        for r in &mut routes {
            r.muffle = 0;
        }
    }
    if !cfg.effects {
        for r in &mut routes {
            r.gain = r.gain.min(1.0);
        }
    }
    routes.sort_by(|a, b| (a.hop, &a.id).cmp(&(b.hop, &b.id)));
    routes.dedup_by(|b, a| a.id == b.id);
    if routes.len() > cfg.max_routes {
        routes.truncate(cfg.max_routes);
        table.truncated = true;
    }
    let used: BTreeSet<u8> = routes.iter().map(|r| r.muffle).filter(|&m| m > 0).collect();
    table.effects = EFFECTS.iter().filter(|e| used.contains(&e.level)).cloned().collect();
    table.routes = routes;
    table
}

fn sel_zones_present(sel: &Sel, have: &BTreeSet<JarId>) -> bool {
    match sel {
        Sel::Zone(z) => have.contains(z),
        Sel::Near { zone: Some(z), .. } => have.contains(z),
        _ => true,
    }
}

/// Height above the feet at which a spectator's body speaks and listens: a compromise between the
/// feet position the voice plugin measures distances from and the eye its sound geometry uses.
pub const BODY_HEIGHT: f64 = 1.0;

fn fixed_entry(f: &FixedBody, voice_world: &dyn Fn(&str) -> Option<String>) -> Option<BodyEntry> {
    Some(BodyEntry {
        world: voice_world(&f.world)?,
        pos: [f.pos[0], f.pos[1] + BODY_HEIGHT, f.pos[2]],
    })
}

/// Outward walk for the speakers inside `start` (§2f "Outward walk").
fn outward_routes(
    c: &Containment,
    cfg: &VoiceConfig,
    voice_world: &dyn Fn(&str) -> Option<String>,
    start: JarId,
    chain: &[JarId],
    max_depth: usize,
    out: &mut Vec<Route>,
) {
    for k in 1..=max_depth {
        let Some(&here) = chain.get(k - 1) else {
            break;
        };
        let gain = cfg.out_gain.powi(i32::try_from(k).unwrap_or(8));
        if gain < GAIN_FLOOR {
            break;
        }
        let Some(view) = holder_view(c, here, cfg, voice_world) else {
            break;
        };
        // Loop cut: the holder is in a zone the walk already passed (`chain[..k]`): its listeners
        // hear by proximity already, relaying further would only revisit.
        if view.zone.is_some_and(|z| chain.iter().take(k).any(|&v| v == z)) {
            break;
        }
        let hop = hop_u8(k);
        out.push(Route {
            id: edge_id("o", start, hop),
            dir: Dir::Out,
            hop,
            from: Sel::Zone(start),
            to: view.listeners,
            place: Place::At(view.anchor),
            distance: view.distance,
            gain: clamp_gain(gain),
            muffle: hop.min(MAX_MUFFLE),
            relay_whisper: cfg.relay_whisper,
        });
        if view.zone.is_none() {
            break;
        }
    }
}

/// Inward routes into `target` from the holder of every jar of the chain (§2f "Inward walk").
fn inward_routes(
    c: &Containment,
    cfg: &VoiceConfig,
    voice_world: &dyn Fn(&str) -> Option<String>,
    target: JarId,
    chain: &[JarId],
    max_depth: usize,
    out: &mut Vec<Route>,
) {
    for (j, &level) in chain.iter().enumerate() {
        let h = j + 1;
        if h > max_depth {
            break;
        }
        let steps = i32::try_from(h - 1).unwrap_or(8);
        let mut gain = cfg.in_gain * INWARD_HOP_FACTOR.powi(steps);
        if h == 1 && cfg.effects {
            gain *= cfg.in_boost.max(1.0);
        }
        if gain < GAIN_FLOOR {
            break;
        }
        let Some(view) = holder_view(c, level, cfg, voice_world) else {
            break;
        };
        // The speakers stand in `view.zone`; if that is a zone of the path (a loop) they are
        // already heard there by proximity.
        if view.zone.is_some_and(|z| chain.iter().take(j + 1).any(|&v| v == z)) {
            break;
        }
        let hop = hop_u8(h);
        out.push(Route {
            id: edge_id("i", target, hop),
            dir: Dir::In,
            hop,
            from: view.speakers,
            to: Sel::Zone(target),
            place: Place::Ceiling,
            distance: None,
            gain: clamp_gain(gain),
            muffle: hop.saturating_sub(1).min(MAX_MUFFLE),
            relay_whisper: cfg.relay_whisper,
        });
        if view.zone.is_none() {
            break;
        }
    }
}

/// Optional: bystanders near a carrier (hop 1 only).
fn bystander_routes(c: &Containment, cfg: &VoiceConfig, jar: JarId, out: &mut Vec<Route>) {
    let r = cfg.carried_bystander_radius;
    if !(r.is_finite() && r > 0.0) {
        return;
    }
    let r = r.min(16.0);
    let JarHolder::Player(p) = c.holder(jar) else {
        return;
    };
    let Some(body) = c.body(*p) else {
        return;
    };
    // A spectator carrier has no live position near anybody: no bystanders.
    if !body.online || body.fixed.is_some() || body.zone == Some(jar) {
        return;
    }
    let at = Loc::Follow {
        player: *p,
        offset: [0.0; 3],
    };
    let near = Sel::Near {
        zone: None,
        at,
        radius: r,
        exclude: Some(*p),
    };
    out.push(Route {
        id: edge_id("ob", jar, 1),
        dir: Dir::Out,
        hop: 1,
        from: Sel::Zone(jar),
        to: near.clone(),
        place: Place::At(Loc::Follow {
            player: *p,
            offset: HIP_OFFSET,
        }),
        distance: None,
        gain: clamp_gain(cfg.out_gain * BYSTANDER_OUT_FACTOR),
        muffle: 1,
        relay_whisper: cfg.relay_whisper,
    });
    out.push(Route {
        id: edge_id("ib", jar, 1),
        dir: Dir::In,
        hop: 1,
        from: near,
        to: Sel::Zone(jar),
        place: Place::Ceiling,
        distance: None,
        gain: clamp_gain(cfg.in_gain * BYSTANDER_IN_FACTOR),
        muffle: 0,
        relay_whisper: cfg.relay_whisper,
    });
}

/// Changes between two tables by id.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Patch {
    /// Zones to remove.
    pub remove_zones: Vec<JarId>,
    /// Player overrides to remove.
    pub remove_players: Vec<PlayerId>,
    /// Routes to remove.
    pub remove_routes: Vec<String>,
    /// Zones to insert or replace.
    pub upsert_zones: Vec<ZoneEntry>,
    /// Player overrides to insert or replace.
    pub upsert_players: Vec<PlayerEntry>,
    /// Routes to insert or replace.
    pub upsert_routes: Vec<Route>,
    /// Effects to insert or replace (the set of effects in use changed).
    pub upsert_effects: Vec<EffectDef>,
    /// Effect levels to remove.
    pub remove_effects: Vec<u8>,
}

impl Patch {
    /// Nothing changes.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.remove_zones.is_empty()
            && self.remove_players.is_empty()
            && self.remove_routes.is_empty()
            && self.upsert_zones.is_empty()
            && self.upsert_players.is_empty()
            && self.upsert_routes.is_empty()
            && self.upsert_effects.is_empty()
            && self.remove_effects.is_empty()
    }

    /// Number of entries touched.
    #[must_use]
    pub fn len(&self) -> usize {
        self.remove_zones.len()
            + self.remove_players.len()
            + self.remove_routes.len()
            + self.upsert_zones.len()
            + self.upsert_players.len()
            + self.upsert_routes.len()
            + self.upsert_effects.len()
            + self.remove_effects.len()
    }
}

/// Upserts and removals that turn `old` into `new`.
#[must_use]
pub fn diff(old: &VoiceTable, new: &VoiceTable) -> Patch {
    let mut p = Patch::default();
    let old_zones: BTreeMap<JarId, &ZoneEntry> = old.zones.iter().map(|z| (z.jar, z)).collect();
    let new_zones: BTreeMap<JarId, &ZoneEntry> = new.zones.iter().map(|z| (z.jar, z)).collect();
    p.remove_zones = old_zones.keys().filter(|k| !new_zones.contains_key(k)).copied().collect();
    p.upsert_zones = new_zones
        .iter()
        .filter(|(k, v)| old_zones.get(k) != Some(v))
        .map(|(_, v)| (*v).clone())
        .collect();

    let old_players: BTreeMap<PlayerId, &PlayerEntry> = old.players.iter().map(|z| (z.player, z)).collect();
    let new_players: BTreeMap<PlayerId, &PlayerEntry> = new.players.iter().map(|z| (z.player, z)).collect();
    p.remove_players = old_players.keys().filter(|k| !new_players.contains_key(k)).copied().collect();
    p.upsert_players = new_players
        .iter()
        .filter(|(k, v)| old_players.get(k) != Some(v))
        .map(|(_, v)| (*v).clone())
        .collect();

    let old_routes: BTreeMap<&str, &Route> = old.routes.iter().map(|r| (r.id.as_str(), r)).collect();
    let new_routes: BTreeMap<&str, &Route> = new.routes.iter().map(|r| (r.id.as_str(), r)).collect();
    p.remove_routes = old_routes
        .keys()
        .filter(|k| !new_routes.contains_key(*k))
        .map(|k| (*k).to_owned())
        .collect();
    p.upsert_routes = new
        .routes
        .iter()
        .filter(|r| old_routes.get(r.id.as_str()) != Some(r))
        .cloned()
        .collect();

    p.remove_effects = old
        .effects
        .iter()
        .filter(|e| !new.effects.iter().any(|n| n.level == e.level))
        .map(|e| e.level)
        .collect();
    p.upsert_effects = new
        .effects
        .iter()
        .filter(|e| !old.effects.contains(e))
        .cloned()
        .collect();
    p
}

/// A multi-line description of the table for the logs and `/jar selftest voice`.
#[must_use]
pub fn describe(t: &VoiceTable) -> String {
    let mut s = String::new();
    let _ = writeln!(
        s,
        "zones={} players={} effects={} routes={}{}",
        t.zones.len(),
        t.players.len(),
        t.effects.len(),
        t.routes.len(),
        if t.truncated { " (truncated)" } else { "" }
    );
    for p in &t.players {
        let _ = write!(
            s,
            "  player({}) zone={}",
            p.player.to_string().chars().take(8).collect::<String>(),
            p.zone.map_or_else(|| "-".to_owned(), short)
        );
        if let Some(b) = &p.body {
            let _ = write!(s, " body={}@{:.1},{:.1},{:.1}", b.world, b.pos[0], b.pos[1], b.pos[2]);
        }
        if p.spectator_exempt {
            let _ = write!(s, " exempt");
        }
        let _ = writeln!(s);
    }
    for r in &t.routes {
        let _ = writeln!(
            s,
            "  {} {:?} hop{} gain={:.3} muffle={} {} -> {}",
            r.id,
            r.dir,
            r.hop,
            r.gain,
            r.muffle,
            describe_sel(&r.from),
            describe_sel(&r.to)
        );
    }
    s
}

fn short(jar: JarId) -> String {
    jar.to_string().chars().take(8).collect()
}

fn describe_sel(s: &Sel) -> String {
    match s {
        Sel::Zone(z) => format!("zone({})", short(*z)),
        Sel::Player(p) => format!("player({})", p.to_string().chars().take(8).collect::<String>()),
        Sel::Near { zone, at, radius, exclude } => {
            let at = match at {
                Loc::Fixed { world, pos } => format!("{world}@{:.0},{:.0},{:.0}", pos[0], pos[1], pos[2]),
                Loc::Follow { player, .. } => {
                    format!("follow({})", player.to_string().chars().take(8).collect::<String>())
                }
            };
            format!(
                "near({at} r={radius:.0}{}{})",
                zone.map(|z| format!(" zone={}", short(z))).unwrap_or_default(),
                exclude.map(|_| " excl".to_owned()).unwrap_or_default()
            )
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::containment::{Body, FixedBody, SpectatorBody, ZoneInfo};

    fn j(n: u128) -> JarId {
        JarId::from_u128(n)
    }
    fn p(n: u128) -> PlayerId {
        PlayerId::from_u128(0x100 + n)
    }
    fn info() -> ZoneInfo {
        ZoneInfo { ceiling_y: 118.0 }
    }
    fn vw(w: &str) -> Option<String> {
        Some(w.to_owned())
    }
    fn cfg() -> VoiceConfig {
        VoiceConfig::default()
    }
    fn placed(zone: Option<JarId>, x: f64) -> JarHolder {
        JarHolder::Placed(Placement {
            world: if zone.is_some() { "wij".into() } else { "world".into() },
            pos: [x, 70.0, 0.0],
            zone,
        })
    }
    fn routes_of<'a>(t: &'a VoiceTable, dir: Dir) -> Vec<&'a Route> {
        t.routes.iter().filter(|r| r.dir == dir).collect()
    }
    fn find<'a>(t: &'a VoiceTable, from: &Sel, to: &Sel) -> Option<&'a Route> {
        t.routes.iter().find(|r| &r.from == from && &r.to == to)
    }
    fn hop_of(r: &Route) -> u8 {
        r.hop
    }

    /// Case 1: jar J carried by P; occupant O.
    fn carried_world() -> Containment {
        let mut c = Containment::new();
        c.set_jar(j(1), info(), JarHolder::Player(p(1)));
        c.set_body(p(1), Body::normal(None)); // carrier P
        c.set_body(p(2), Body::normal(Some(j(1)))); // occupant O
        c.set_body(p(3), Body::normal(None)); // bystander
        c
    }

    #[test]
    fn empty_table_without_occupants() {
        let mut c = Containment::new();
        c.set_jar(j(1), info(), JarHolder::Player(p(1)));
        c.set_body(p(1), Body::normal(None));
        let t = compute(&c, &cfg(), &vw);
        assert!(t.is_empty(), "{t:?}");
        assert!(compute(&Containment::new(), &cfg(), &vw).is_empty());
    }

    #[test]
    fn case_1_carried_jar_out_and_in() {
        let t = compute(&carried_world(), &cfg(), &vw);
        assert_eq!(t.routes.len(), 2, "{}", describe(&t));
        let out = find(&t, &Sel::Zone(j(1)), &Sel::Player(p(1))).expect("out route");
        assert_eq!((out.dir, out.hop, out.muffle), (Dir::Out, 1, 1));
        assert!((out.gain - 0.4).abs() < 1e-9);
        assert_eq!(
            out.place,
            Place::At(Loc::Follow { player: p(1), offset: HIP_OFFSET }),
            "the voice follows the carrier's hip"
        );
        let inn = find(&t, &Sel::Player(p(1)), &Sel::Zone(j(1))).expect("in route");
        assert_eq!((inn.dir, inn.hop, inn.muffle, &inn.place), (Dir::In, 1, 0, &Place::Ceiling));
        assert!((inn.gain - 1.3).abs() < 1e-9, "boost is applied where effects exist");
        assert_eq!(t.zones.len(), 1);
        assert_eq!(t.zones[0].ceiling_y, Some(118.0));
        assert_eq!(t.players.len(), 1, "only the occupant needs an entry");
        assert_eq!(t.players[0].zone, Some(j(1)));
        assert!(t.players[0].body.is_none() && !t.players[0].spectator_exempt);
        assert_eq!(t.effects.len(), 1, "only wall1 is defined");
        // bystanders are off by default: nothing for P3
        assert!(t.routes.iter().all(|r| !matches!(r.to, Sel::Near { .. })));
    }

    #[test]
    fn effects_off_means_gain_only() {
        let mut cf = cfg();
        cf.effects = false;
        let t = compute(&carried_world(), &cf, &vw);
        assert!(t.effects.is_empty());
        assert!(t.routes.iter().all(|r| r.muffle == 0 && r.gain <= 1.0));
        let mut cf = cfg();
        cf.muffle = false;
        let t = compute(&carried_world(), &cf, &vw);
        assert!(t.routes.iter().all(|r| r.muffle == 0));
        assert!(t.effects.is_empty());
    }

    #[test]
    fn case_1_bystanders_behind_the_radius() {
        let mut cf = cfg();
        cf.carried_bystander_radius = 8.0;
        let t = compute(&carried_world(), &cf, &vw);
        assert_eq!(t.routes.len(), 4, "{}", describe(&t));
        let ob = t.routes.iter().find(|r| r.id.starts_with("ob-")).expect("bystander out");
        assert!((ob.gain - 0.2).abs() < 1e-9 && ob.muffle == 1);
        let ib = t.routes.iter().find(|r| r.id.starts_with("ib-")).expect("bystander in");
        assert!((ib.gain - 0.6).abs() < 1e-9);
        assert!(matches!(ib.from, Sel::Near { exclude: Some(e), radius, .. } if e == p(1) && (radius - 8.0).abs() < 1e-9));
        cf.carried_bystander_radius = 99.0;
        let t = compute(&carried_world(), &cf, &vw);
        assert!(t.routes.iter().any(|r| matches!(&r.to, Sel::Near { radius, .. } if (*radius - 16.0).abs() < 1e-9)));
    }

    /// Case 2: P carries two occupied jars: P hears both, never A→B.
    #[test]
    fn case_2_two_jars_carried_by_one_player_are_siblings() {
        let mut c = Containment::new();
        c.set_jar(j(1), info(), JarHolder::Player(p(1)));
        c.set_jar(j(2), info(), JarHolder::Player(p(1)));
        c.set_body(p(1), Body::normal(None));
        c.set_body(p(2), Body::normal(Some(j(1))));
        c.set_body(p(3), Body::normal(Some(j(2))));
        let t = compute(&c, &cfg(), &vw);
        assert_eq!(t.routes.len(), 4, "{}", describe(&t));
        for a in [j(1), j(2)] {
            assert!(find(&t, &Sel::Zone(a), &Sel::Player(p(1))).is_some());
            assert!(find(&t, &Sel::Player(p(1)), &Sel::Zone(a)).is_some());
        }
        assert!(find(&t, &Sel::Zone(j(1)), &Sel::Zone(j(2))).is_none());
        assert!(find(&t, &Sel::Zone(j(2)), &Sel::Zone(j(1))).is_none());
        assert!(t.routes.iter().all(|r| r.hop == 1));
    }

    /// Case 3, loop test 4 and compounding: B placed in A (point Y in the pockets), A carried by C.
    /// The five routes of the PumpkinVoice report with the stated gains and effects.
    #[test]
    fn case_3_nested_two_level_five_routes_of_the_report() {
        let (a, b) = (j(1), j(2));
        let mut c = Containment::new();
        c.set_jar(a, info(), JarHolder::Player(p(1))); // A carried by C
        c.set_jar(b, info(), placed(Some(a), 10.5)); // B placed inside A
        c.set_body(p(1), Body::normal(None));
        c.set_body(p(2), Body::normal(Some(a))); // O1 in A
        c.set_body(p(3), Body::normal(Some(b))); // O2 in B
        let mut cf = cfg();
        cf.placed_range = 48.0;
        let t = compute(&c, &cf, &vw);
        // outward from B: B>A (hop1), B>C (hop2); outward from A: A>C (hop1);
        // inward into B: A-near>B (hop1), C>B (hop2); inward into A: C>A (hop1).
        assert_eq!(t.routes.len(), 6, "{}", describe(&t));
        let near_y = Sel::Near {
            zone: Some(a),
            at: Loc::Fixed { world: "wij".into(), pos: [10.5, 70.0, 0.0] },
            radius: 48.0,
            exclude: None,
        };
        let b_to_a = find(&t, &Sel::Zone(b), &near_y).expect("B>A");
        assert_eq!((b_to_a.hop, b_to_a.muffle, b_to_a.distance), (1, 1, Some(48.0)));
        assert!((b_to_a.gain - 0.4).abs() < 1e-9);
        let b_to_c = find(&t, &Sel::Zone(b), &Sel::Player(p(1))).expect("B>C");
        assert_eq!((b_to_c.hop, b_to_c.muffle), (2, 2));
        assert!((b_to_c.gain - 0.16).abs() < 1e-9, "0.4 per wall, compounded");
        let c_to_a = find(&t, &Sel::Player(p(1)), &Sel::Zone(a)).expect("C>A");
        assert_eq!((c_to_a.hop, c_to_a.muffle), (1, 0));
        let c_to_b = find(&t, &Sel::Player(p(1)), &Sel::Zone(b)).expect("C>B");
        assert_eq!((c_to_b.hop, c_to_b.muffle), (2, 1));
        assert!((c_to_b.gain - 0.7).abs() < 1e-9, "inward: x0.7 per further wall");
        let a_to_b = find(&t, &near_y, &Sel::Zone(b)).expect("A(near B)>B");
        assert_eq!((a_to_b.hop, a_to_b.muffle, &a_to_b.place), (1, 0, &Place::Ceiling));
        assert!(find(&t, &Sel::Zone(a), &Sel::Player(p(1))).is_some());
        assert_eq!(t.effects.iter().map(|e| e.level).collect::<Vec<_>>(), vec![1, 2]);
        // sorted by hop, then id
        assert!(t.routes.windows(2).all(|w| (w[0].hop, &w[0].id) <= (w[1].hop, &w[1].id)));
    }

    /// Case 4: jar placed in the real world.
    #[test]
    fn case_4_placed_jar_relays_near_the_glass() {
        let mut c = Containment::new();
        c.set_jar(j(1), info(), placed(None, 5.5));
        c.set_body(p(2), Body::normal(Some(j(1))));
        let t = compute(&c, &cfg(), &vw);
        assert_eq!(t.routes.len(), 2, "{}", describe(&t));
        let near = Sel::Near {
            zone: None,
            at: Loc::Fixed { world: "world".into(), pos: [5.5, 70.0, 0.0] },
            radius: 48.0,
            exclude: None,
        };
        let out = find(&t, &Sel::Zone(j(1)), &near).expect("out near the glass");
        assert_eq!(out.place, Place::At(Loc::Fixed { world: "world".into(), pos: [5.5, 70.0, 0.0] }));
        assert_eq!(out.distance, Some(48.0));
        let inn = find(&t, &near, &Sel::Zone(j(1))).expect("in from near the glass");
        assert_eq!(inn.place, Place::Ceiling);
        let mut cf = cfg();
        cf.placed_range = 24.0;
        let t = compute(&c, &cf, &vw);
        assert!(t.routes.iter().all(|r| match (&r.from, &r.to) {
            (Sel::Near { radius, .. }, _) | (_, Sel::Near { radius, .. }) => (*radius - 24.0).abs() < 1e-9,
            _ => true,
        }));
    }

    /// Case 5: dropped, in a container, in an ender chest or unknown: no routes at all.
    #[test]
    fn case_5_jars_without_a_holder_have_no_routes() {
        let mut c = Containment::new();
        c.set_jar(j(1), info(), JarHolder::None);
        c.set_body(p(2), Body::normal(Some(j(1))));
        let t = compute(&c, &cfg(), &vw);
        assert!(t.routes.is_empty(), "{}", describe(&t));
        assert_eq!(t.players.len(), 1, "the occupant still has a zone (isolation)");
    }

    /// Case 6: handover = upsert under the same ids.
    #[test]
    fn case_6_handover_is_an_upsert_with_the_same_ids() {
        let mut c = carried_world();
        c.set_body(p(4), Body::normal(None)); // D
        let before = compute(&c, &cfg(), &vw);
        c.set_holder(j(1), JarHolder::Player(p(4)));
        let after = compute(&c, &cfg(), &vw);
        let ids = |t: &VoiceTable| t.routes.iter().map(|r| r.id.clone()).collect::<Vec<_>>();
        assert_eq!(ids(&before), ids(&after));
        let patch = diff(&before, &after);
        assert!(patch.remove_routes.is_empty() && patch.remove_zones.is_empty() && patch.remove_players.is_empty());
        assert_eq!(patch.upsert_routes.len(), 2);
        assert!(patch.upsert_zones.is_empty() && patch.upsert_players.is_empty());
        assert!(diff(&after, &after).is_empty());
        // drop: the routes are removed
        c.set_holder(j(1), JarHolder::None);
        let dropped = compute(&c, &cfg(), &vw);
        let patch = diff(&after, &dropped);
        assert_eq!(patch.remove_routes.len(), 2);
        assert!(patch.upsert_routes.is_empty());
        // carrier goes offline: no holder either
        let mut c = carried_world();
        let mut off = Body::normal(None);
        off.online = false;
        c.set_body(p(1), off);
        assert!(compute(&c, &cfg(), &vw).routes.is_empty());
    }

    /// Case 7a: FOLLOW_CARRIER: the body is inside J, the camera is on the carrier.
    #[test]
    fn case_7_follow_spectator_speaks_from_the_body() {
        let mut c = carried_world();
        c.set_body(
            p(5),
            Body {
                zone: Some(j(1)),
                online: true,
                fixed: Some(FixedBody { world: "wij".into(), pos: [3.0, 70.0, 4.0], kind: SpectatorBody::Follow }),
            },
        );
        let t = compute(&c, &cfg(), &vw);
        let e = t.players.iter().find(|e| e.player == p(5)).expect("entry");
        assert_eq!(e.zone, Some(j(1)));
        assert_eq!(e.body, Some(BodyEntry { world: "wij".into(), pos: [3.0, 71.0, 4.0] }));
        assert!(e.spectator_exempt);
        // the carrier hears them through the zone route exactly once: the same two routes, no
        // extra route for the spectator, and the carrier is in no zone (no proximity)
        assert_eq!(t.routes.len(), 2);
        assert_eq!(c.body(p(1)).and_then(|b| b.zone), None);
    }

    /// Case 7b: INSPECT_JAR: the inspector holds J, the body is outside at the stand-in.
    #[test]
    fn case_7_inspect_spectator_is_heard_by_the_jar_as_its_holder() {
        let mut c = Containment::new();
        c.set_jar(j(1), info(), JarHolder::Player(p(1)));
        c.set_body(
            p(1),
            Body {
                zone: None,
                online: true,
                fixed: Some(FixedBody { world: "world".into(), pos: [5.0, 64.0, 5.0], kind: SpectatorBody::Inspect }),
            },
        );
        c.set_body(p(2), Body::normal(Some(j(1))));
        let t = compute(&c, &cfg(), &vw);
        let e = t.players.iter().find(|e| e.player == p(1)).expect("entry of the inspector");
        assert_eq!(e.zone, None);
        assert_eq!(e.body, Some(BodyEntry { world: "world".into(), pos: [5.0, 65.0, 5.0] }));
        assert!(e.spectator_exempt);
        let inn = find(&t, &Sel::Player(p(1)), &Sel::Zone(j(1))).expect("heard by the occupants once");
        assert_eq!(inn.hop, 1);
        // the inspector hears the occupants at the BODY (fixed anchor), not at the camera
        let out = find(&t, &Sel::Zone(j(1)), &Sel::Player(p(1))).expect("out");
        assert!(matches!(&out.place, Place::At(Loc::Fixed { world, .. }) if world == "world"));
    }

    /// Case 9: occupants of one jar (combined assembly = one zone) and different jars never mix.
    #[test]
    fn case_9_one_zone_per_jar_and_siblings_stay_apart() {
        let mut c = Containment::new();
        c.set_jar(j(1), info(), placed(None, 0.5));
        c.set_jar(j(2), info(), placed(None, 40.5));
        c.set_body(p(1), Body::normal(Some(j(1))));
        c.set_body(p(2), Body::normal(Some(j(1))));
        c.set_body(p(3), Body::normal(Some(j(2))));
        let t = compute(&c, &cfg(), &vw);
        assert_eq!(t.zones.len(), 2);
        assert!(t.players.iter().filter(|e| e.zone == Some(j(1))).count() == 2);
        // no route connects zone 1 and zone 2
        assert!(find(&t, &Sel::Zone(j(1)), &Sel::Zone(j(2))).is_none());
        assert!(find(&t, &Sel::Zone(j(2)), &Sel::Zone(j(1))).is_none());
    }

    /// Case 10: P stands inside A while carrying B.
    #[test]
    fn case_10_carrier_inside_one_jar_carrying_another() {
        let (a, b) = (j(1), j(2));
        let mut c = Containment::new();
        c.set_jar(a, info(), JarHolder::Player(p(9))); // A carried by Q (outside)
        c.set_jar(b, info(), JarHolder::Player(p(1))); // B carried by P, P inside A
        c.set_body(p(9), Body::normal(None));
        c.set_body(p(1), Body::normal(Some(a)));
        c.set_body(p(2), Body::normal(Some(b))); // O in B
        c.set_body(p(3), Body::normal(Some(a))); // O' in A
        let t = compute(&c, &cfg(), &vw);
        // B's occupants hear P (hop 1) and, one wall further, Q (hop 2)
        assert!(find(&t, &Sel::Zone(b), &Sel::Player(p(1))).is_some_and(|r| r.hop == 1));
        assert!(find(&t, &Sel::Zone(b), &Sel::Player(p(9))).is_some_and(|r| r.hop == 2));
        // P is heard in B, but A's other occupants are not relayed into B
        assert!(find(&t, &Sel::Player(p(1)), &Sel::Zone(b)).is_some_and(|r| r.hop == 1));
        assert!(find(&t, &Sel::Zone(a), &Sel::Zone(b)).is_none(), "P is a holder, not a speaker of A");
        // and B's occupants are never relayed to A's occupants
        assert!(find(&t, &Sel::Zone(b), &Sel::Zone(a)).is_none());
        assert_eq!(routes_of(&t, Dir::Out).iter().map(|r| hop_of(r)).max(), Some(2));
    }

    /// Case 11: no echo: no route from a selector to itself; every (from, to, id) is unique.
    #[test]
    fn case_11_ids_unique_and_no_self_routes() {
        let mut c = carried_world();
        c.set_jar(j(2), info(), JarHolder::Player(p(1)));
        c.set_body(p(4), Body::normal(Some(j(2))));
        let t = compute(&c, &cfg(), &vw);
        let ids: BTreeSet<&str> = t.routes.iter().map(|r| r.id.as_str()).collect();
        assert_eq!(ids.len(), t.routes.len());
        assert!(t.routes.iter().all(|r| r.from != r.to));
        assert!(t.routes.iter().all(|r| r.id.len() <= 64 && r.id.bytes().all(|b| (b'!'..=b'~').contains(&b))));
        assert!(zone_id(j(1)).len() <= 64);
    }

    // -- loop cases (§2f) --------------------------------------------------------------------

    #[test]
    fn loop_1_a_in_b_and_b_in_a() {
        let (a, b) = (j(1), j(2));
        let mut c = Containment::new();
        c.set_jar(a, info(), placed(Some(b), 1.5));
        c.set_jar(b, info(), placed(Some(a), 2.5));
        c.set_body(p(1), Body::normal(Some(a)));
        c.set_body(p(2), Body::normal(Some(b)));
        let t = compute(&c, &cfg(), &vw);
        // A's speaker reaches the bystanders at B's glass at hop 1; then B's holder is placed in
        // zone A, the walk's own zone: cut.
        let out_a: Vec<_> = t.routes.iter().filter(|r| r.from == Sel::Zone(a)).collect();
        assert_eq!(out_a.len(), 1, "{}", describe(&t));
        assert_eq!(out_a[0].hop, 1);
        // symmetrical for B; inward only the hop-1 glass routes
        let out_b: Vec<_> = t.routes.iter().filter(|r| r.from == Sel::Zone(b)).collect();
        assert_eq!(out_b.len(), 1);
        assert!(t.routes.iter().all(|r| r.hop == 1));
        assert!(t.routes.len() <= 4);
    }

    #[test]
    fn loop_2_carrier_inside_the_jar_it_carries() {
        let mut c = Containment::new();
        c.set_jar(j(1), info(), JarHolder::Player(p(1)));
        c.set_body(p(1), Body::normal(Some(j(1))));
        c.set_body(p(2), Body::normal(Some(j(1))));
        let t = compute(&c, &cfg(), &vw);
        // everybody hears everybody by proximity: no relay at all, never a route into the zone
        // the speaker is in
        assert!(t.routes.is_empty(), "{}", describe(&t));
        assert_eq!(t.players.len(), 2);
    }

    #[test]
    fn loop_3_ring_of_three_placed_jars() {
        let (a, b, cc) = (j(1), j(2), j(3));
        let mut c = Containment::new();
        c.set_jar(a, info(), placed(Some(b), 1.5)); // A in B
        c.set_jar(b, info(), placed(Some(cc), 2.5)); // B in C
        c.set_jar(cc, info(), placed(Some(a), 3.5)); // C in A
        c.set_body(p(1), Body::normal(Some(a)));
        let t = compute(&c, &cfg(), &vw);
        // outward from A: hop 1 into B's zone, hop 2 into C's zone, then the next holder is in
        // zone A (visited): cut
        let out: Vec<_> = t.routes.iter().filter(|r| r.dir == Dir::Out).collect();
        assert_eq!(out.len(), 2, "{}", describe(&t));
        assert_eq!(out.iter().map(|r| r.hop).collect::<Vec<_>>(), vec![1, 2]);
        // inward into A: the chain A, B, C returns to A at the third step: holders of A (in B) and
        // of B (in C) speak into A at hops 1 and 2; C's holder stands in A itself: cut
        let inn: Vec<_> = t.routes.iter().filter(|r| r.dir == Dir::In).collect();
        assert_eq!(inn.len(), 2, "{}", describe(&t));
        assert!(inn.iter().all(|r| r.to == Sel::Zone(a)));
        assert!(t.routes.len() <= 4);
    }

    #[test]
    fn loop_4_chain_of_ten_stops_at_depth_and_gain_floor() {
        let mut c = Containment::new();
        for n in 1..=10u128 {
            let holder = if n < 10 { placed(Some(j(n + 1)), n as f64) } else { placed(None, 99.0) };
            c.set_jar(j(n), info(), holder);
        }
        c.set_body(p(1), Body::normal(Some(j(1))));
        let mut cf = cfg();
        cf.out_gain = 0.9; // not the floor: depth must stop it
        let t = compute(&c, &cf, &vw);
        let out: Vec<_> = t.routes.iter().filter(|r| r.dir == Dir::Out).collect();
        assert_eq!(out.len(), 8, "stops at max depth 8: {}", describe(&t));
        assert_eq!(out.iter().map(|r| r.hop).max(), Some(8));
        // default out gain: 0.4^4 = 0.0256 < 0.05, the walk stops after three hops
        let t = compute(&c, &cfg(), &vw);
        let out: Vec<_> = t.routes.iter().filter(|r| r.dir == Dir::Out).collect();
        assert_eq!(out.len(), 3, "{}", describe(&t));
        // max-depth config
        let mut cf = cfg();
        cf.max_depth = 2;
        cf.out_gain = 0.9;
        let t = compute(&c, &cf, &vw);
        assert_eq!(t.routes.iter().filter(|r| r.dir == Dir::Out).count(), 2);
    }

    #[test]
    fn loop_5_siblings_never_cross_talk() {
        // covered by case_2; here with an occupant in each and a third nested sibling
        let mut c = Containment::new();
        for n in 1..=3u128 {
            c.set_jar(j(n), info(), JarHolder::Player(p(1)));
            c.set_body(p(10 + n), Body::normal(Some(j(n))));
        }
        c.set_body(p(1), Body::normal(None));
        let t = compute(&c, &cfg(), &vw);
        for from in 1..=3u128 {
            for to in 1..=3u128 {
                if from != to {
                    assert!(find(&t, &Sel::Zone(j(from)), &Sel::Zone(j(to))).is_none());
                }
            }
        }
        assert_eq!(t.routes.len(), 6);
    }

    #[test]
    fn loop_8_ender_chest_jar_has_no_route() {
        let mut c = Containment::new();
        c.set_jar(j(1), info(), JarHolder::None); // the builder maps ender chests to None
        c.set_body(p(1), Body::normal(None));
        c.set_body(p(2), Body::normal(Some(j(1))));
        assert!(compute(&c, &cfg(), &vw).routes.is_empty());
    }

    #[test]
    fn ambiguous_worlds_are_left_out() {
        let mut c = Containment::new();
        c.set_jar(j(1), info(), JarHolder::Placed(Placement { world: "world|minecraft:the_nether".into(), pos: [1.0, 2.0, 3.0], zone: None }));
        c.set_body(p(2), Body::normal(Some(j(1))));
        let none = |_: &str| None;
        let t = compute(&c, &cfg(), &none);
        assert!(t.routes.is_empty());
    }

    #[test]
    fn determinism_and_caps() {
        let mut c = Containment::new();
        c.set_jar(j(1), info(), JarHolder::Player(p(1)));
        c.set_body(p(1), Body::normal(None));
        c.set_body(p(2), Body::normal(Some(j(1))));
        assert_eq!(compute(&c, &cfg(), &vw), compute(&c, &cfg(), &vw));
        // 300 occupied jars carried by 300 players: 600 routes, capped at 256, lowest hops first
        let mut big = Containment::new();
        for n in 1..=300u128 {
            big.set_jar(j(n), info(), JarHolder::Player(p(n)));
            big.set_body(p(n), Body::normal(None));
            big.set_body(p(1000 + n), Body::normal(Some(j(n))));
        }
        let t = compute(&big, &cfg(), &vw);
        assert!(t.routes.len() <= DEFAULT_MAX_ROUTES);
        assert!(t.truncated);
        assert!(t.zones.len() <= DEFAULT_MAX_ZONES);
        // every route names a zone that is in the table
        let have: BTreeSet<JarId> = t.zones.iter().map(|z| z.jar).collect();
        assert!(t.routes.iter().all(|r| sel_zones_present(&r.from, &have) && sel_zones_present(&r.to, &have)));
    }

    #[test]
    fn describe_lists_routes() {
        let t = compute(&carried_world(), &cfg(), &vw);
        let s = describe(&t);
        assert!(s.contains("routes=2") && s.contains("Out") && s.contains("In"), "{s}");
    }
}
