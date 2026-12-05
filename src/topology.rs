//! The plugin's one view of "what contains what" (plan 14 D1): builds a
//! `wiaj_core::containment::Containment` from the repository, the sessions, the location index
//! (sightings) and the spectator recoveries. Pure state reads: no host call, no lock held while
//! another one is taken.
//!
//! * A player's **body** is where the player really is, which is not always where the session says:
//!   the camera of an `INSPECT_JAR` spectator is inside the jar, the body stays outside; the body of
//!   a `FOLLOW_CARRIER` spectator is inside the jar (the camera is on the carrier). The recovery
//!   record is the truth for spectators, `session_jar` for everybody else.
//! * A jar's **holder** is its placed block, or the player whose inventory the sighting index puts
//!   it in. Every other holder (ender chest, dropped item, container, unknown, offline carrier) is
//!   `JarHolder::None`: nobody is "with" the jar there.

use std::collections::{BTreeSet, HashMap, HashSet};

use wiaj_core::containment::{Body, Containment, FixedBody, JarHolder, Placement, SpectatorBody, ZoneInfo};
use wiaj_core::ids::{JarId, PlayerId};
use wiaj_core::interior_geo::CellGeo;
use wiaj_core::record::JarRecord;
use wiaj_core::spectator_logic::{cell_to_absolute, restores_inside_jar};
use wiaj_core::spectator_recovery::{Kind, SpectatorRecovery};

use crate::interior::{service, world};
use crate::state;

/// Most jars one build follows (a guard; real graphs are a handful of jars).
const MAX_JARS: usize = 4096;

/// Which players count as online. `None`: every player the plugin knows counts (structure only,
/// for the cycle checks, which do not care whether a carrier is connected).
pub type Online<'a> = Option<&'a HashSet<PlayerId>>;

fn is_online(online: Online<'_>, player: PlayerId) -> bool {
    online.is_none_or(|set| set.contains(&player))
}

/// Everything the body of a player is derived from, read once.
struct PlayerData {
    sessions: HashMap<PlayerId, JarId>,
    recoveries: HashMap<PlayerId, SpectatorRecovery>,
}

fn read_player_data(include_offline: bool) -> PlayerData {
    let sessions = state::with_sessions(|s| {
        s.iter()
            .filter(|(p, _)| include_offline || !s.is_offline(*p))
            .map(|(p, session)| (p, session.jar))
            .collect::<HashMap<_, _>>()
    })
    .unwrap_or_default();
    let recoveries = state::with_spectators(|s| {
        if s.recoveries.is_empty() {
            HashMap::new()
        } else {
            s.recoveries.clone()
        }
    })
    .unwrap_or_default();
    PlayerData { sessions, recoveries }
}

/// The geometry facts of a jar a body needs.
fn cell_min(rec: &JarRecord) -> [i32; 3] {
    geo_of(rec).min
}

fn geo_of(rec: &JarRecord) -> CellGeo {
    let layout = world::active_layout();
    CellGeo::from_record_with_layout(rec, layout.stride, layout.gap, layout.base_y)
}

/// Zone data of a jar: the Y of the top of its interior.
fn zone_info(rec: &JarRecord) -> ZoneInfo {
    let (_, max) = geo_of(rec).block_bounds();
    ZoneInfo {
        ceiling_y: f64::from(max[1]) + 1.0,
    }
}

fn repo_record(jar: JarId) -> Option<JarRecord> {
    state::with_repo(|r| r.by_id(jar).cloned()).flatten()
}

/// The body of `player` (see the module docs), `None` when the plugin knows nothing special:
/// callers use `Body::normal(None)` then.
fn body_of(player: PlayerId, data: &PlayerData, online: Online<'_>, interior: &str) -> Body {
    let is_on = is_online(online, player);
    if let Some(recovery) = data.recoveries.get(&player) {
        let jar = recovery.jar_id().and_then(repo_record);
        let inside = restores_inside_jar(recovery.kind(), jar.is_some());
        let kind = match recovery.kind() {
            Kind::FollowCarrier => SpectatorBody::Follow,
            Kind::InspectJar => SpectatorBody::Inspect,
        };
        return match (inside, jar) {
            (true, Some(rec)) => {
                let abs = cell_to_absolute(
                    [recovery.relative_x(), recovery.relative_y(), recovery.relative_z()],
                    cell_min(&rec),
                );
                Body {
                    zone: Some(rec.id()),
                    online: is_on,
                    fixed: Some(FixedBody {
                        world: interior.to_owned(),
                        pos: abs,
                        kind,
                    }),
                }
            }
            _ => Body {
                zone: None,
                online: is_on,
                fixed: Some(FixedBody {
                    world: recovery.fallback_world().to_owned(),
                    pos: [recovery.fallback_x(), recovery.fallback_y(), recovery.fallback_z()],
                    kind: SpectatorBody::Inspect,
                }),
            },
        };
    }
    Body {
        zone: data.sessions.get(&player).copied(),
        online: is_on,
        fixed: None,
    }
}

/// The holder of `rec` (see the module docs).
fn holder_of(rec: &JarRecord, interior: &str, online: Online<'_>) -> JarHolder {
    if rec.placed() {
        let a = CellGeo::real_world_anchor_placed(rec);
        let zone = if rec.world() == interior {
            service::jar_id_at_block(rec.outside_origin())
        } else {
            None
        };
        return JarHolder::Placed(Placement {
            world: rec.world().to_owned(),
            pos: [a[0], a[1], a[2]],
            zone,
        });
    }
    let holder = state::with_repo(|r| r.sighting(rec.id()).map(|s| s.holder.clone())).flatten();
    match holder {
        Some(wiaj_core::carrier_index::Holder::Player(pid)) if is_online(online, pid) => JarHolder::Player(pid),
        _ => JarHolder::None,
    }
}

/// Builds the model.
///
/// * `occupants`: include the body of every player that has a session or a spectator recovery
///   (voice routing needs all of them), and from them every jar that matters.
/// * `roots`: further jars to include (with their holder chain), for the cycle checks.
#[must_use]
pub fn build(online: Online<'_>, occupants: bool, roots: &[JarId]) -> Containment {
    let interior = world::world_name();
    let data = read_player_data(online.is_none());
    let mut c = Containment::new();
    let mut work: Vec<JarId> = roots.to_vec();
    if occupants {
        let mut players: BTreeSet<PlayerId> = data.sessions.keys().copied().collect();
        players.extend(data.recoveries.keys().copied());
        for p in players {
            if !is_online(online, p) {
                continue;
            }
            let body = body_of(p, &data, online, &interior);
            if let Some(z) = body.zone {
                work.push(z);
            }
            c.set_body(p, body);
        }
    }
    let mut seen: HashSet<JarId> = HashSet::new();
    while let Some(jar) = work.pop() {
        if seen.len() >= MAX_JARS || !seen.insert(jar) {
            continue;
        }
        let Some(rec) = repo_record(jar) else {
            continue;
        };
        let holder = holder_of(&rec, &interior, online);
        match &holder {
            JarHolder::Player(p) => {
                if c.body(*p).is_none() {
                    let body = body_of(*p, &data, online, &interior);
                    if let Some(z) = body.zone {
                        work.push(z);
                    }
                    c.set_body(*p, body);
                } else if let Some(z) = c.body(*p).and_then(|b| b.zone) {
                    work.push(z);
                }
            }
            JarHolder::Placed(Placement { zone: Some(z), .. }) => work.push(*z),
            JarHolder::Placed(_) | JarHolder::None => {}
        }
        c.set_jar(jar, zone_info(&rec), holder);
    }
    c
}

/// The jar that contains `jar` (where its block or item currently is), for the cycle check
/// (spec03 §B.4 step 2, plan 14 D1): through the body of the carrier, so an inspecting player
/// (camera inside, body outside) does not count as inside.
#[must_use]
pub fn enclosing_jar(jar: JarId) -> Option<JarId> {
    build(None, false, &[jar]).enclosing_jar(jar)
}

/// Whether jar `moving` may be put into jar `target`: not itself, and not a jar that (through any
/// chain of carriers and placements) contains `target`'s holder chain back to `moving`.
#[must_use]
pub fn may_enter(moving: JarId, target: JarId) -> bool {
    if moving == target {
        return false;
    }
    !build(None, false, &[moving, target]).would_cycle(moving, target)
}

/// Whether the holder chain of `jar` leads back to `jar` (a ring, or a jar that contains itself):
/// leaving it through its holder would put the player back into the jar they are leaving.
#[must_use]
pub fn in_ring(jar: JarId) -> bool {
    build(None, false, &[jar]).in_ring(jar)
}

/// Whether the interior scene of `rec` must be the sealed room instead of the outside world: a
/// carried jar (nothing to look at), or a placed jar that is part of a ring (its "outside" would be
/// its own interior: never render a jar as its own surroundings, plan 14 D3). Only a jar placed in
/// the interior world can be in a ring, so every other jar answers without building the model.
#[must_use]
pub fn scene_sealed(rec: &JarRecord) -> bool {
    if !rec.placed() {
        return true;
    }
    rec.world() == world::world_name() && build(None, false, &[rec.id()]).in_ring(rec.id())
}
