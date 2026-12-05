//! Plan 14 selftest checks: `voice_absent_idle`, `dh_absent_idle`, `voice_table_synthetic` and
//! `containment_ring_safe`. Called from [`crate::selftest`].
//!
//! The synthetic checks put unplaced jar records with reserved negative cells into the global
//! repository (no footprint, no portal index entry), add sessions and sightings for fake players,
//! build the model through the plugin path (`topology::build`) and compute the table with the pure
//! `wiaj_core::voice_routes`. Everything is removed again before the check returns; nothing here
//! sends an IPC message.

use std::collections::HashSet;

use pumpkin_plugin_api::Server;
use tracing::info;
use wiaj_core::assembly::JarAssembly;
use wiaj_core::carrier_index::Holder;
use wiaj_core::containment::ExitTarget;
use wiaj_core::ids::{JarId, PlayerId};
use wiaj_core::sessions::Session;
use wiaj_core::voice_routes::{self, Dir, VoiceConfig};
use wiaj_core::world_key;

use crate::selftest_transfer::record;
use crate::{dh, state, topology, voice};

const CELL_A: i32 = -9101;
const CELL_B: i32 = -9102;
const CELL_C: i32 = -9103;
const JAR_A: u128 = 0x5e1f_7e57_0000_0000_0000_0000_0000_0071;
const JAR_B: u128 = 0x5e1f_7e57_0000_0000_0000_0000_0000_0072;
const JAR_C: u128 = 0x5e1f_7e57_0000_0000_0000_0000_0000_0073;
const P1: u128 = 0x5e1f_7e57_0000_0000_0000_0000_0000_0081;
const P2: u128 = 0x5e1f_7e57_0000_0000_0000_0000_0000_0082;
const P3: u128 = 0x5e1f_7e57_0000_0000_0000_0000_0000_0083;

fn jid(n: u128) -> JarId {
    JarId::from_u128(n)
}

fn pid(n: u128) -> PlayerId {
    PlayerId::from_u128(n)
}

/// How many probes may have been sent by `tick`: one at the first tick and one per interval.
fn probe_budget(tick: u64, interval: u64) -> u64 {
    tick / interval.max(1) + 2
}

/// `voice_absent_idle`: while the voice plugin is not connected, nothing but `hello` probes is
/// sent (at most one per probe interval), no table is ever computed and no table is held.
pub fn check_voice_absent_idle() -> Result<(), String> {
    let s = voice::stats();
    info!(
        "SELFTEST INFO voice link={} messages={} probes={} builds={}",
        s.link.label(),
        s.messages,
        s.probes,
        s.builds
    );
    if s.link == voice::Link::Ready {
        // Connected: the idle rule does not apply (the bot scenarios cover this state).
        return Ok(());
    }
    if s.messages != s.probes {
        return Err(format!("{} messages but only {} probes while not connected", s.messages, s.probes));
    }
    let tick = state::current_tick();
    let allowed = probe_budget(tick, wiaj_core::voice_wire::PROBE_INTERVAL_TICKS);
    if s.probes > allowed {
        return Err(format!("{} probes in {tick} ticks (at most {allowed})", s.probes));
    }
    if s.builds != 0 || s.generation.is_some() || s.routes != 0 || s.zones != 0 || s.players != 0 {
        return Err(format!("a table was built or held while not connected: {s:?}"));
    }
    Ok(())
}

/// `dh_absent_idle`: the same for the Distant Horizons client.
pub fn check_dh_absent_idle() -> Result<(), String> {
    let s = dh::stats();
    info!("SELFTEST INFO dh link={} messages={} probes={}", s.link.label(), s.messages, s.probes);
    if s.link == dh::Link::Ready {
        return Ok(());
    }
    if s.messages != s.probes {
        return Err(format!("{} messages but only {} probes while not connected", s.messages, s.probes));
    }
    let tick = state::current_tick();
    let allowed = probe_budget(tick, wiaj_core::dh_wire::PROBE_INTERVAL_TICKS);
    if s.probes > allowed {
        return Err(format!("{} probes in {tick} ticks (at most {allowed})", s.probes));
    }
    if s.held.is_some() {
        return Err("a policy is held while not connected".to_owned());
    }
    Ok(())
}

/// The synthetic world removes itself, whatever happens in between.
struct Scenario {
    jars: Vec<JarId>,
    players: Vec<PlayerId>,
}

impl Scenario {
    fn new() -> Self {
        Self { jars: Vec::new(), players: Vec::new() }
    }

    fn add_jar(&mut self, id: u128, cell: i32) -> Result<JarId, String> {
        let rec = record(jid(id), cell, None, &JarAssembly::single(), false, "world|minecraft:overworld")?;
        state::with_repo(|r| r.put(rec)).ok_or("no repository")?;
        self.jars.push(jid(id));
        Ok(jid(id))
    }

    fn session(&mut self, player: u128, jar: JarId) {
        let p = pid(player);
        state::with_sessions(|s| {
            s.insert(
                p,
                Session {
                    jar,
                    pos: [0.5, 70.0, 0.5],
                    yaw: 0.0,
                    pitch: 0.0,
                    pending_until: None,
                },
            );
        });
        self.players.push(p);
    }

    fn held_by(&self, jar: u128, holder: Option<u128>) {
        let tick = state::current_tick().saturating_add(1_000_000);
        state::with_repo(|r| {
            // a concrete sighting replaces whatever was there only when it is newer
            r.forget_sighting(jid(jar));
            if let Some(p) = holder {
                r.record_sighting(jid(jar), Holder::Player(pid(p)), tick);
            }
        });
    }
}

impl Drop for Scenario {
    fn drop(&mut self) {
        state::with_repo(|r| {
            for j in &self.jars {
                r.remove(*j);
            }
        });
        state::with_sessions(|s| {
            for p in &self.players {
                s.remove(*p);
            }
        });
    }
}

fn online() -> HashSet<PlayerId> {
    [pid(P1), pid(P2), pid(P3)].into_iter().collect()
}

fn table(cfg: &VoiceConfig) -> voice_routes::VoiceTable {
    let c = topology::build(Some(&online()), true, &[]);
    voice_routes::compute(&c, cfg, &|k| world_key::voice_id(k))
}

/// `voice_table_synthetic`: a nest (A in C, carried through the inside of C) and then a ring,
/// through the plugin path. The table must be finite, deterministic and cut at the loop point.
pub fn check_voice_table_synthetic(_server: &Server) -> Result<(), String> {
    let mut sc = Scenario::new();
    let a = sc.add_jar(JAR_A, CELL_A)?;
    let c = sc.add_jar(JAR_C, CELL_C)?;
    // P2 stands in A. P1 stands in C and carries A. P3 is outside and carries C.
    sc.session(P2, a);
    sc.session(P1, c);
    sc.held_by(JAR_A, Some(P1));
    sc.held_by(JAR_C, Some(P3));
    let cfg = VoiceConfig::default();

    let nest = table(&cfg);
    if nest.routes.is_empty() || nest.zones.len() < 2 {
        return Err(format!("the nest produced no routes: {}", voice_routes::describe(&nest)));
    }
    info!("SELFTEST INFO voice nest table: {}", voice_routes::describe(&nest).replace('\n', " | "));
    if topology::enclosing_jar(a) != Some(c) || topology::enclosing_jar(c).is_some() {
        return Err("the nest's enclosing jars are wrong".to_owned());
    }
    // exactly once: no two routes with the same id, hop-1 outward from A heard by P1 first
    let ids: HashSet<&str> = nest.routes.iter().map(|r| r.id.as_str()).collect();
    if ids.len() != nest.routes.len() {
        return Err("duplicate route ids in the nest".to_owned());
    }
    if !nest.routes.iter().any(|r| r.dir == Dir::Out && r.hop >= 2) {
        return Err("no hop-2 outward route through the nest".to_owned());
    }
    if table(&cfg) != nest {
        return Err("the table is not deterministic".to_owned());
    }

    // The ring: C is carried by P2, who stands in A: A -> P1 -> C -> P2 -> A.
    sc.held_by(JAR_C, Some(P2));
    let ring = table(&cfg);
    info!("SELFTEST INFO voice ring table: {}", voice_routes::describe(&ring).replace('\n', " | "));
    if ring.routes.len() > cfg.max_routes {
        return Err("the ring exceeded the route cap".to_owned());
    }
    let max_hop = ring.routes.iter().map(|r| r.hop).max().unwrap_or(0);
    if max_hop > 8 {
        return Err(format!("a ring route has hop {max_hop} (max 8)"));
    }
    if table(&cfg) != ring {
        return Err("the ring table is not deterministic".to_owned());
    }

    // A jar that contains itself: B is carried by P1 who stands in B.
    let b = sc.add_jar(JAR_B, CELL_B)?;
    sc.session(P3, b);
    sc.held_by(JAR_B, Some(P3));
    let own = table(&cfg);
    if own.routes.iter().any(|r| r.hop > 8) {
        return Err("the self-containing jar produced a hop above 8".to_owned());
    }
    info!("SELFTEST INFO voice self table: {}", voice_routes::describe(&own).replace('\n', " | "));
    Ok(())
}

/// `containment_ring_safe`: rings and self-containment through the plugin path: refused as
/// entries, reported as a ring for exits, finite as walks.
pub fn check_containment_ring_safe() -> Result<(), String> {
    let mut sc = Scenario::new();
    let a = sc.add_jar(JAR_A, CELL_A)?;
    let c = sc.add_jar(JAR_C, CELL_C)?;
    // A is carried by P1 who stands in C; C is carried by P2 who stands in A (a ring of two).
    sc.session(P1, c);
    sc.session(P2, a);
    sc.held_by(JAR_A, Some(P1));
    sc.held_by(JAR_C, Some(P2));
    let model = topology::build(Some(&online()), true, &[a, c]);
    if model.exit_target(a) != ExitTarget::Ring || model.exit_target(c) != ExitTarget::Ring {
        return Err("a ring of two is not reported as a ring".to_owned());
    }
    if topology::may_enter(a, c) || topology::may_enter(c, a) || topology::may_enter(a, a) {
        return Err("a ring jar may enter its partner or itself".to_owned());
    }
    // nothing may be put into a ring either: the walk up from it never ends (the existing rule
    // "a cycle in the chain forbids", kept)
    let b = sc.add_jar(JAR_B, CELL_B)?;
    if topology::may_enter(b, a) {
        return Err("an unrelated jar may enter a ring jar".to_owned());
    }
    // the carrier of A stands in A itself: a ring of one
    sc.session(P3, b);
    sc.held_by(JAR_B, Some(P3));
    let one = topology::build(Some(&online()), true, &[b]);
    if one.exit_target(b) != ExitTarget::Ring {
        return Err("a jar carried by its own occupant is not a ring".to_owned());
    }
    // breaking the ring makes exits and entries normal again
    sc.held_by(JAR_C, None);
    let broken = topology::build(Some(&online()), true, &[a, c]);
    if broken.exit_target(a) == ExitTarget::Ring {
        return Err("the ring was not cleared when it was broken".to_owned());
    }
    Ok(())
}
