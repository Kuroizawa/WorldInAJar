//! Where is each jar? (Plan 07 C, spec03 §B.12.)
//!
//! Java searched the whole server on demand (`findCarrier`). That is neither possible here
//! (containers and item entities cannot be enumerated) nor cheap, so the plugin keeps a
//! location **index** (`wiaj_core::carrier_index`, persisted in `jars.json`) and updates it only
//! from what it observes:
//!
//! * the plugin drops or gives a jar item ([`note_item_entity`], [`request_scan`]),
//! * a jar is placed ([`note_placed`]),
//! * the player drop / pickup / inventory-click / join / death events ([`on_drop_by_player`],
//!   [`request_scan`], [`on_death`]),
//! * a slow round-robin scan of 4 players per 20 ticks ([`tick_scan`]; ender chest on every 5th
//!   visit), which also clears the plan-06 `doomed` list ([`crate::doomed::saw`]) and carries the
//!   plan-05 anvil-rename sync, so each inventory is read once.
//!
//! [`real_world_anchor`] and [`find_carrier`] read the index; they never search.

use std::collections::HashSet;

use pumpkin_plugin_api::{EntityType, Player, Server};
use tracing::debug;
use wiaj_core::carrier_index::{self, Holder};
use wiaj_core::ids::{JarId, PlayerId};
use wiaj_core::holder::{self, Promote};
use wiaj_core::interior_geo::CellGeo;
use wiaj_core::item_codec::JarClass;
use wiaj_core::record::JarRecord;
use wiaj_core::transfer::CONTAINER_TOP_OFFSET;

use crate::tick::{self, Budget, Job};
use crate::{doomed, interior, items, state};

/// Players examined per round-robin scan run (Plan 07 C1).
const SCAN_PLAYERS_PER_RUN: usize = 4;
/// Ticks between round-robin scan runs.
const SCAN_INTERVAL_TICKS: u64 = 20;
/// The ender chest is read on every this-many-th visit of a player.
const ENDER_EVERY_NTH_VISIT: u32 = 5;
/// Slots read per player: storage `0..36`, armor `36..40`, offhand `40`.
const PLAYER_SLOTS: u8 = 41;
/// Ender chest slots.
const ENDER_SLOTS: u8 = 27;
/// Distance (blocks) of the ray trace that finds the container a player clicked into.
const CONTAINER_RAY_DISTANCE: f64 = 6.0;
/// Eye height offset of a thrown item above the eye position (Pumpkin `drop_item`: eye - 0.3).
const DROP_EYE_OFFSET: f64 = 0.3;

/// A resolved real-world location (`Location` in Java).
#[derive(Clone, Debug, PartialEq)]
pub struct Anchor {
    /// World name.
    pub world: String,
    /// Position.
    pub pos: [f64; 3],
    /// Yaw in degrees.
    pub yaw: f32,
    /// Pitch in degrees.
    pub pitch: f32,
}

/// The inventory that holds a carried jar (`Carrier.inventory`, spec03 §B.12).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CarrierInv {
    /// An online player's inventory.
    Player(PlayerId),
    /// An online player's ender chest.
    EnderChest(PlayerId),
    /// A container block.
    Container {
        /// World of the container.
        world: String,
        /// Block position.
        pos: [i32; 3],
    },
    /// A dropped item entity (no inventory).
    None,
}

/// Result of [`find_carrier`] (`Carrier(inventory, location)`).
#[derive(Clone, Debug, PartialEq)]
pub struct Carrier {
    /// Inventory holding the jar.
    pub inventory: CarrierInv,
    /// Where the holder is.
    pub location: Anchor,
}

/// Extra knowledge attached to a scan request (what the triggering click was about).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ScanHint {
    /// Jars named by the click (clicked slot / cursor) that must be located after the scan.
    pub jars: Vec<JarId>,
    /// The click happened with a container window open (`window_type` was `Some`).
    pub container_open: bool,
}

// ---------------------------------------------------------------------------------------------
// Index updates (each one cheap)
// ---------------------------------------------------------------------------------------------

/// A jar was placed: it no longer has a carrier (spec03 §B.12 anchor table).
pub fn note_placed(jar: JarId) {
    state::with_repo(|r| r.forget_sighting(jar));
}

/// The plugin (or a player's drop) put a jar item into the world as an item entity.
pub fn note_item_entity(jar: JarId, world: &str, pos: [f64; 3], entity: Option<u128>) {
    let now = state::current_tick();
    state::with_repo(|r| {
        r.record_sighting(
            jar,
            Holder::ItemEntity {
                world: world.to_owned(),
                pos,
                entity,
            },
            now,
        )
    });
}

/// Schedules a scan of `player` one tick from now (pickup events fire after the item is already
/// in the inventory; clicks are applied after the event).
pub fn request_scan(player: PlayerId, hint: ScanHint) {
    tick::run_later(1, Job::ScanPlayer { player, hint });
}

/// A player dropped a jar with the drop key (`PlayerDropItemEvent`, spec03 §A.27): the item
/// entity appears at the eye position; spectators following this carrier are released.
pub async fn on_drop_by_player(server: &Server, player: &Player, jar: JarId) {
    let eye = player.as_entity().get_eye_position();
    let pos = if eye.0.is_finite() && eye.1.is_finite() && eye.2.is_finite() {
        [eye.0, eye.1 - DROP_EYE_OFFSET, eye.2]
    } else {
        let p = player.get_position();
        [p.0, p.1, p.2]
    };
    let world = crate::worlds::key_of(&player.get_world());
    note_item_entity(jar, &world, pos, None);
    expect_dropped_entity(jar, &world, pos);
    crate::hooks::spectator::carrier_dropped(server, state::player_id_from_uuid(player.get_id()), jar).await;
}

/// The jar `jar` is about to become an item entity near `pos` (a player threw it or died holding
/// it): its entity is looked for from the next tick on ([`run_resolve_drop`]).
fn expect_dropped_entity(jar: JarId, world: &str, pos: [f64; 3]) {
    tick::run_later(
        1,
        Job::ResolveDrop {
            jar,
            world: world.to_owned(),
            pos: pos.map(f64::to_bits),
            attempt: 0,
        },
    );
}

// UPSTREAM I3 (worked around): the drop and death events carry no entity, and the entity may
// appear only after the event. Without its uuid the recall could only search around the throw
// position, and a thrown jar keeps moving (bot scenario `recall_dropped`: on flat ground it came to
// rest 2.7 to 4.0 blocks away, and was missed whenever it rolled past the 4-block search box).
/// `Job::ResolveDrop`: one native box search (`get-entities-in-box` + `get-item-stack`) around
/// the drop position for an item entity holding a current copy of `jar`; found, its uuid and
/// position become the jar's sighting (a newer observation than the throw, and than a scan that
/// read the hand before the host emptied it). Not found yet: again next tick, at most
/// [`carrier_index::DROP_RESOLVE_ATTEMPTS`] times; then the recall falls back to the search
/// around the drop position.
pub async fn run_resolve_drop(server: &Server, jar: JarId, world_name: &str, pos: [f64; 3], attempt: u8) {
    let Some(world) = crate::worlds::by_key(server, world_name) else {
        return;
    };
    let (Some(bx), Some(bz)) = (floor_i32(pos[0]), floor_i32(pos[2])) else {
        return;
    };
    let mut found: Vec<(u128, [f64; 3])> = Vec::new();
    if world.is_chunk_loaded(bx >> 4, bz >> 4) {
        let h = carrier_index::DROP_RESOLVE_HALF;
        for e in world.get_entities_in_box((pos[0] - h, pos[1] - h, pos[2] - h), (pos[0] + h, pos[1] + h, pos[2] + h)) {
            if !matches!(e.get_type(), EntityType::Item) || e.is_dead() {
                continue;
            }
            let Some(stack) = e.get_item_stack() else {
                continue;
            };
            if items::classify(&stack).await == JarClass::Fresh(jar) {
                let u = e.get_uuid();
                let p = e.get_position();
                found.push(((u128::from(u.high) << 64) | u128::from(u.low), [p.0, p.1, p.2]));
            }
        }
    }
    match carrier_index::pick_dropped_entity(pos, &found) {
        Some((uuid, at)) => {
            note_item_entity(jar, world_name, at, Some(uuid));
            debug!("jar {jar}: dropped item entity {uuid:032x} found at {at:?} ({} tick(s) after the drop)", attempt.saturating_add(1));
        }
        None if attempt.saturating_add(1) < carrier_index::DROP_RESOLVE_ATTEMPTS => {
            tick::run_later(
                1,
                Job::ResolveDrop {
                    jar,
                    world: world_name.to_owned(),
                    pos: pos.map(f64::to_bits),
                    attempt: attempt.saturating_add(1),
                },
            );
        }
        None => debug!("jar {jar}: no item entity found near the drop at {pos:?}; a recall searches around it"),
    }
}

/// A player died: every jar attributed to them is now an item entity at the death position
/// (a keep-inventory death is corrected by the next scan, which sees the jar again and wins).
pub fn on_death(player: &Player) {
    let pid = state::player_id_from_uuid(player.get_id());
    let held = state::with_repo(|r| r.sightings_held_by(pid)).unwrap_or_default();
    if held.is_empty() {
        return;
    }
    // Whatever they carried is on the ground now: their hold timers end (Java: not seen again).
    state::with_carrier(|c| c.holders.forget_player(pid));
    let world = crate::worlds::key_of(&player.get_world());
    let p = player.get_position();
    for (jar, ender) in held {
        if !ender {
            note_item_entity(jar, &world, [p.0, p.1, p.2], None);
            expect_dropped_entity(jar, &world, [p.0, p.1, p.2]);
        }
    }
}

/// Records which jar items a click named when no scan result could place them: a container
/// block when a window was open, otherwise `Unknown`.
fn place_hint_jars(player: &Player, hint: &ScanHint, located: &HashSet<JarId>) {
    let now = state::current_tick();
    let missing: Vec<JarId> = hint.jars.iter().copied().filter(|j| !located.contains(j)).collect();
    if missing.is_empty() {
        return;
    }
    let mut holder = Holder::Unknown;
    if hint.container_open
        && let Some(hit) = player.ray_trace_block(CONTAINER_RAY_DISTANCE, false)
    {
        holder = Holder::Container {
            world: crate::worlds::key_of(&player.get_world()),
            pos: [hit.pos.x, hit.pos.y, hit.pos.z],
        };
    }
    for jar in missing {
        let recorded = state::with_repo(|r| r.record_sighting(jar, holder.clone(), now)).unwrap_or(false);
        debug!("jar {jar} named by a click, not in the inventory: {holder:?} (recorded {recorded})");
    }
}

// ---------------------------------------------------------------------------------------------
// Scanning
// ---------------------------------------------------------------------------------------------

/// Jar ids found in one player's inventory (and optionally ender chest).
#[derive(Debug, Default)]
struct ScanResult {
    inventory: HashSet<JarId>,
    ender: HashSet<JarId>,
    ender_scanned: bool,
}

// UPSTREAM I11 (kept, plan 16 phase 4): `count-matching` / `contains-at-least` need the exact stack
// (`inventory.wit:88-91`, host `inventory.rs:687-706`), so they cannot discover which jars a player
// holds; `all-slots-by-id` filters by item id only (`inventory.rs:314-329`) and would miss jar data
// on another item. The scan reads every slot and classifies it.
/// Reads `player`'s inventory (slots `0..41`) and, when asked, the ender chest. Each stack that
/// is a jar clears the doomed flag and feeds the anvil-rename sync.
async fn scan_player(player: &Player, include_ender: bool) -> ScanResult {
    let mut out = ScanResult::default();
    for slot in 0..PLAYER_SLOTS {
        let Some(stack) = player.get_inventory_item(slot) else {
            continue;
        };
        match items::classify(&stack).await {
            JarClass::Fresh(id) => {
                sync_item_name(id, &stack).await;
                out.inventory.insert(id);
            }
            // Plan 12 D: an older copy of a recalled jar is deleted on sight.
            JarClass::Stale(id) => items::purge_stale_slot(player, slot, id).await,
            JarClass::NotJar => {}
        }
    }
    if include_ender {
        out.ender_scanned = true;
        for slot in 0..ENDER_SLOTS {
            let Some(stack) = player.get_ender_chest_item(slot) else {
                continue;
            };
            match items::classify(&stack).await {
                JarClass::Fresh(id) => {
                    sync_item_name(id, &stack).await;
                    out.ender.insert(id);
                }
                JarClass::Stale(id) => items::purge_stale_ender_slot(player, slot, id).await,
                JarClass::NotJar => {}
            }
        }
    }
    out
}

// UPSTREAM K5: /data modify ... from entity broken, no execute store (missing)
/// Anvil-rename adaptation (spec03 §A.22, plan 05 F2): a custom name on the item that differs
/// from the stored one renames the jar. A default-named item never clears a stored name.
async fn sync_item_name(id: JarId, stack: &pumpkin_plugin_api::ItemStack) {
    let Some(assembly) = items::jar_assembly(stack).await else {
        return;
    };
    let Some(name) = items::effective_custom_name(stack, &assembly).await else {
        return;
    };
    let changed = state::with_repo(|r| {
        r.by_id(id).is_some_and(|rec| rec.name() != Some(name.as_str())) && r.rename(id, Some(&name))
    })
    .unwrap_or(false);
    if changed {
        debug!("jar {id} renamed to '{name}' (anvil rename sync)");
    }
}

/// Applies a scan result to the index: found jars become `Player` / `EnderChest` sightings, jars
/// previously attributed to the player but not found become `Unknown` (the merge rules keep a
/// young concrete sighting, so a jar that is only briefly out of sight is not forgotten).
fn apply_scan(pid: PlayerId, result: &ScanResult) {
    for &id in result.inventory.iter().chain(result.ender.iter()) {
        doomed::saw(id);
    }
    let now = state::current_tick();
    // Plan 12 A: the same observation feeds the last-holder state machine (no second scan).
    // Only the inventory counts (Java: not the ender chest, not open containers).
    let held: Vec<JarId> = result.inventory.iter().copied().collect();
    for promote in observe_holders(pid, &held, now, holder_threshold_ticks()) {
        apply_promotion(&promote);
    }
    state::with_repo(|r| {
        for &id in &result.inventory {
            r.record_sighting(id, Holder::Player(pid), now);
        }
        for &id in &result.ender {
            r.record_sighting(id, Holder::EnderChest(pid), now);
        }
        for (id, ender) in r.sightings_held_by(pid) {
            let present = if ender {
                result.ender.contains(&id) || !result.ender_scanned
            } else {
                result.inventory.contains(&id)
            };
            if !present {
                r.record_sighting(id, Holder::Unknown, now);
            }
        }
    });
}

/// The current `jar.last-holder-minutes` as a tick threshold (read live: a reload applies it at
/// the next visit, which Java never did).
#[must_use]
pub fn holder_threshold_ticks() -> u64 {
    holder::hold_threshold_ticks(state::config().jar.last_holder_minutes)
}

/// One visit of `pid` by the carrier scan, as seen by the holder state machine: pure state, makes
/// no host call and touches neither the repository nor the config (plan 12 F `holder_tracker_idle`).
#[must_use]
pub fn observe_holders(pid: PlayerId, held: &[JarId], now: u64, threshold_ticks: u64) -> Vec<Promote> {
    state::with_carrier(|c| c.holders.visit(pid, held, now, threshold_ticks)).unwrap_or_default()
}

/// Records a promotion as the jar's last holder unless the repository already says so (Java:
/// `holding.playerId != repository.lastHolder`). A jar that no longer exists is ignored.
fn apply_promotion(p: &Promote) {
    let changed = state::with_repo(|r| r.set_last_holder(p.jar, Some(p.player))).unwrap_or(false);
    if changed {
        debug!(
            "jar {} has a new last holder: {} (held for {} ticks)",
            p.jar, p.player, p.held_ticks
        );
    }
}

/// `Job::ScanPlayer`: scans `player` now and places the jars named by the triggering click.
pub async fn run_scan_job(server: &Server, pid: PlayerId, hint: &ScanHint) {
    let Some(player) = server.get_player_by_uuid(state::uuid_from_player_id(pid)) else {
        return;
    };
    let result = scan_player(&player, hint.container_open).await;
    apply_scan(pid, &result);
    crate::spectator::on_carrier_scanned(server, pid, &result.inventory).await;
    if !hint.jars.is_empty() {
        let located: HashSet<JarId> = result.inventory.union(&result.ender).copied().collect();
        place_hint_jars(&player, hint, &located);
    }
}

// UPSTREAM G5 (partly used, plan 16 phase 4): item entities are searched natively (I2, I4); block
// entities still cannot be enumerated: sightings index
/// Tick phase: every 20 ticks scans the next 4 online players round-robin (inventory, offhand
/// and armor; ender chest on every 5th visit).
///
/// Makes no host call on the other 19 ticks, and none at all while no jar record exists.
pub async fn tick_scan(server: &Server, budget: &mut Budget) {
    let now = state::current_tick();
    let due = state::with_carrier(|c| {
        if now.saturating_sub(c.last_scan_tick) >= SCAN_INTERVAL_TICKS {
            c.last_scan_tick = now;
            true
        } else {
            false
        }
    })
    .unwrap_or(false);
    if !due || state::with_repo(|r| r.is_empty()).unwrap_or(true) {
        return;
    }
    let mut players = tick::cached_players(server);
    if players.is_empty() {
        return;
    }
    players.sort_by_key(|p| p.id.as_u128());
    let last = state::with_carrier(|c| c.scan_last).flatten();
    let start = match last {
        Some(prev) => players
            .iter()
            .position(|p| p.id.as_u128() > prev.as_u128())
            .unwrap_or(0),
        None => 0,
    };
    let count = players.len().min(SCAN_PLAYERS_PER_RUN);
    for offset in 0..count {
        if !budget.time_left() {
            break;
        }
        let Some(snap) = players.get((start + offset) % players.len()) else {
            continue;
        };
        let pid = snap.id;
        state::with_carrier(|c| c.scan_last = Some(pid));
        let Some(player) = server.get_player_by_uuid(state::uuid_from_player_id(pid)) else {
            continue;
        };
        let visit = state::with_carrier(|c| {
            let v = c.visits.entry(pid).or_insert(0);
            *v = v.wrapping_add(1);
            *v
        })
        .unwrap_or(1);
        let include_ender = visit % ENDER_EVERY_NTH_VISIT == 0;
        let result = scan_player(&player, include_ender).await;
        apply_scan(pid, &result);
        crate::spectator::on_carrier_scanned(server, pid, &result.inventory).await;
    }
}

/// Forgets per-player scan bookkeeping (player quit).
pub fn forget_player(pid: PlayerId) {
    state::with_carrier(|c| {
        c.holders.forget_player(pid);
        c.visits.remove(&pid);
        c.entity_players.retain(|_, p| *p != pid);
        if c.scan_last == Some(pid) {
            c.scan_last = None;
        }
    });
}

/// Remembers which entity id belongs to `player` so the pickup event can be mapped back.
pub fn register_entity(player: &Player) {
    let pid = state::player_id_from_uuid(player.get_id());
    let eid = player.as_entity().get_id();
    state::with_carrier(|c| {
        c.entity_players.insert(eid, pid);
    });
}

/// The player owning entity id `entity_id`, if known.
#[must_use]
pub fn player_of_entity(entity_id: i32) -> Option<PlayerId> {
    let eid = u32::try_from(entity_id).ok()?;
    state::with_carrier(|c| c.entity_players.get(&eid).copied()).flatten()
}

// ---------------------------------------------------------------------------------------------
// Anchors and carriers
// ---------------------------------------------------------------------------------------------

/// `fallbackOutside(jar)` (spec03 §B.12): the last placed origin `+ (0.5, 1, 0.5)` when that
/// world is loaded, otherwise the first world's spawn.
#[must_use]
pub fn fallback_outside(server: &Server, jar: &JarRecord) -> Option<Anchor> {
    if crate::worlds::by_key(server, jar.world()).is_some() {
        let o = jar.outside_origin();
        return Some(Anchor {
            world: jar.world().to_owned(),
            pos: [
                f64::from(o[0]) + CONTAINER_TOP_OFFSET[0],
                f64::from(o[1]) + CONTAINER_TOP_OFFSET[1],
                f64::from(o[2]) + CONTAINER_TOP_OFFSET[2],
            ],
            yaw: 0.0,
            pitch: 0.0,
        });
    }
    let (world, pos, yaw, pitch) = interior::service::default_world_spawn(server)?;
    Some(Anchor { world, pos, yaw, pitch })
}

/// `realWorldAnchor(jar)` (spec03 §B.12). A placed jar is its top centre; a carried jar is where
/// the location index says it is; anything unknown falls back to [`fallback_outside`].
///
/// The result is in the interior world only when the holder really is inside another jar;
/// callers treat that as Java does.
#[must_use]
pub fn real_world_anchor(server: &Server, jar: &JarRecord) -> Option<Anchor> {
    if jar.placed() {
        if crate::worlds::by_key(server, jar.world()).is_some() {
            let a = CellGeo::real_world_anchor_placed(jar);
            return Some(Anchor {
                world: jar.world().to_owned(),
                pos: [a[0], a[1], a[2]],
                yaw: 0.0,
                pitch: 0.0,
            });
        }
        return fallback_outside(server, jar);
    }
    match find_exit_carrier(server, jar.id()) {
        Some(c) => Some(c.location),
        None => ring_safe_fallback(server, jar),
    }
}

/// [`find_carrier`] for **leaving** the jar (plan 14 D2): `None` when the holder chain of the jar
/// leads back to the jar itself (its carrier stands inside it, or any longer ring). A carrier found
/// there would put the player back into the jar they are leaving, so the exit takes the branch Java
/// has for a carried jar without a carrier: [`ring_safe_fallback`].
#[must_use]
pub fn find_exit_carrier(server: &Server, jar: JarId) -> Option<Carrier> {
    if crate::topology::in_ring(jar) {
        return None;
    }
    find_carrier(server, jar)
}

/// [`fallback_outside`], and never a place inside the interior world: a jar whose last placement
/// was inside another jar sends the player to the default world's spawn when the exit is a ring
/// exit (no carrier is reachable and the old placement may itself be part of the ring).
#[must_use]
pub fn ring_safe_fallback(server: &Server, jar: &JarRecord) -> Option<Anchor> {
    let anchor = fallback_outside(server, jar)?;
    if crate::topology::in_ring(jar.id()) && anchor.world == interior::world::world_name() {
        let (world, pos, yaw, pitch) = interior::service::default_world_spawn(server)?;
        return Some(Anchor { world, pos, yaw, pitch });
    }
    Some(anchor)
}

/// `findCarrier(jarId)` (spec03 §B.12) answered from the location index.
///
/// Returns `None` when the holder is unknown, offline or in an unloaded world.
#[must_use]
pub fn find_carrier(server: &Server, jar: JarId) -> Option<Carrier> {
    let sighting = state::with_repo(|r| r.sighting(jar).cloned()).flatten()?;
    match sighting.holder {
        Holder::Player(pid) | Holder::EnderChest(pid) => {
            let player = server.get_player_by_uuid(state::uuid_from_player_id(pid))?;
            let p = player.get_position();
            let location = Anchor {
                world: crate::worlds::key_of(&player.get_world()),
                pos: [p.0, p.1, p.2],
                yaw: player.get_yaw(),
                pitch: player.get_pitch(),
            };
            let inventory = if matches!(sighting.holder, Holder::EnderChest(_)) {
                CarrierInv::EnderChest(pid)
            } else {
                CarrierInv::Player(pid)
            };
            Some(Carrier { inventory, location })
        }
        Holder::ItemEntity { world, pos, entity } => {
            let w = crate::worlds::by_key(server, &world)?;
            let pos = entity
                .and_then(|uuid| refresh_item_position(&w, pos, uuid))
                .unwrap_or(pos);
            Some(Carrier {
                inventory: CarrierInv::None,
                location: Anchor {
                    world,
                    pos,
                    yaw: 0.0,
                    pitch: 0.0,
                },
            })
        }
        Holder::Container { world, pos } => {
            crate::worlds::by_key(server, &world)?;
            Some(Carrier {
                location: Anchor {
                    world: world.clone(),
                    pos: [
                        f64::from(pos[0]) + CONTAINER_TOP_OFFSET[0],
                        f64::from(pos[1]) + CONTAINER_TOP_OFFSET[1],
                        f64::from(pos[2]) + CONTAINER_TOP_OFFSET[2],
                    ],
                    yaw: 0.0,
                    pitch: 0.0,
                },
                inventory: CarrierInv::Container { world, pos },
            })
        }
        Holder::Unknown => None,
    }
}

// UPSTREAM E7 (replaced, plan 16 phase 4): native `world.get-entity-by-uuid`.
/// Refreshes the position of a dropped item entity whose UUID is known, **only when asked**
/// (never per tick): requires the last known chunk to be loaded; one lookup by UUID.
fn refresh_item_position(world: &pumpkin_plugin_api::World, last: [f64; 3], uuid: u128) -> Option<[f64; 3]> {
    let (bx, bz) = (floor_i32(last[0])?, floor_i32(last[2])?);
    if !world.is_chunk_loaded(bx >> 4, bz >> 4) {
        return None;
    }
    let e = world.get_entity_by_uuid(state::wit_uuid(uuid))?;
    let p = e.get_position();
    Some([p.0, p.1, p.2])
}

fn floor_i32(v: f64) -> Option<i32> {
    if !v.is_finite() {
        return None;
    }
    let f = v.floor();
    if f < f64::from(i32::MIN) || f > f64::from(i32::MAX) {
        return None;
    }
    #[allow(clippy::cast_possible_truncation)]
    Some(f as i32)
}
