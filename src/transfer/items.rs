//! Item entities through portals (spec03 §B.5, §B.7–§B.10; Plan 08 A, C2 helpers).
//!
//! # Every item entity, as in Java (plan 16 phase 4, UPSTREAM I2 replaced)
//!
//! Every tick, each portal door that has an online player within [`PLAYER_RADIUS`] (exterior
//! doors) or inside its jar (the interior door) is searched for item entities with **one**
//! native `world.get-entities-in-box` over Java's scan box (`scanExteriorItems` /
//! `scanInteriorItems`). An item that approaches the door (`approachesExteriorDoor` /
//! `approachesInteriorDoor`, with the previous position of the last tick or `position −
//! velocity`) goes through, whatever made it: a player, a dispenser, a dying mob, a broken block.
//!
//! A non-player entity cannot change worlds (`entity.teleport` refuses it, host
//! `pumpkin-wasm-host/src/entity.rs:905-909`, UPSTREAM E1), so an item is **re-created**: its
//! stack is read with the native `entity.get-item-stack` and dropped on the other side.
//!
//! # Hand-over order (R9)
//!
//! The stack must exist in exactly one place at every moment: **remove the entity** -> confirm it
//! is removed (`is-dead`) -> **read its stack** -> hopper / drop / carrier inventory, and when the
//! destination cannot take it now the persisted deferred queue (`Action::DropItem`, D12).
//! Reading only after the removal is what makes this exact: every host path that changes an item
//! entity's stack — a pickup (`pumpkin-core/src/entity/item.rs:826-835`), a merge (`:330-361`),
//! a hopper (`:189-197`) — checks the removed flag under the stack lock, so after the removal
//! the stack is final; a stack emptied in the meantime reads as none and nothing is delivered.
//!
//! # Cost
//!
//! With no player near a portal the phase makes no host call. Otherwise one box query per watched
//! door per tick, plus a few calls per entity found in the box.

use std::cell::Cell as StdCell;
use std::collections::{HashMap, HashSet};

use pumpkin_plugin_api::world::BlockPos;
use pumpkin_plugin_api::{Entity, EntityType, ItemStack, Server, World};
use tracing::{debug, warn};
use wiaj_core::carrier_index::Holder;
use wiaj_core::deferred::Action;
use wiaj_core::face::Face;
use wiaj_core::ids::{JarId, PlayerId};
use wiaj_core::layout::CellLayout;
use wiaj_core::record::JarRecord;
use wiaj_core::transfer::{
    CURSOR_INSERT_INWARD_SPEED, CURSOR_INSERT_UP_SPEED, INTERIOR_SCAN_EXPAND, InteriorDoor,
    approaches_exterior_door, approaches_interior_door, box_contains, clamp_arrival_velocity,
    exterior_scan_box, inside_destination, interior_door_bounds, outside_destination,
    synthetic_previous,
};

use crate::carrier::{self, CarrierInv};
use crate::interior::{service, world};
use crate::state::{self, PlayerSnapshot};
use crate::tick::{self, Budget};
use crate::transfer::containers;
use crate::{deferred, drop as item_drop, hooks, items};

/// Width of an item entity (vanilla `0.25`), used by the approach tests.
pub const ITEM_WIDTH: f64 = 0.25;
/// Height of an item entity (vanilla `0.25`).
pub const ITEM_HEIGHT: f64 = 0.25;
/// The body of an item entity for the arrival check (plan 17).
const ITEM_BODY: wiaj_core::arrival::Body = wiaj_core::arrival::Body {
    half_width: ITEM_WIDTH / 2.0,
    height: ITEM_HEIGHT,
    needs_support: false,
};
/// An exterior door is searched while an online player in its world is within this distance
/// (blocks) of its scan box: item entities only move in chunks a player keeps loaded.
pub const PLAYER_RADIUS: f64 = 128.0;
/// Previous positions are forgotten for entities not seen for this many ticks.
const PREV_MAX_AGE_TICKS: u64 = 2;
/// Cap of the previous-position table.
const PREV_MAX_ENTRIES: usize = 4096;

/// Counts the host calls one phase run makes (selftest / diagnostics; approximate by design).
#[derive(Copy, Clone, Debug, Default)]
pub struct Calls(pub u32);

impl Calls {
    fn add(&mut self, n: u32) {
        self.0 = self.0.saturating_add(n);
    }
}

// ---------------------------------------------------------------------------------------------
// Door geometry (pure: repository + layout only)
// ---------------------------------------------------------------------------------------------

/// One door region an entity can pass through.
#[derive(Clone, Debug)]
pub enum Door {
    /// The exterior opening of a placed jar: items go **inside**.
    Exterior {
        /// The jar.
        jar: JarId,
        /// Outward portal face.
        door: Face,
        /// `origin + door cell`.
        door_block: [i32; 3],
    },
    /// The interior opening of a jar: items go **outside**.
    Interior {
        /// The jar.
        jar: JarId,
        /// Door cell geometry.
        door: InteriorDoor,
        /// Thin door box expanded by [`INTERIOR_SCAN_EXPAND`].
        bounds: [f64; 6],
    },
}

fn expanded(b: [f64; 6], m: f64) -> [f64; 6] {
    [b[0] - m, b[1] - m, b[2] - m, b[3] + m, b[4] + m, b[5] + m]
}

fn floor_chunk(v: f64) -> i32 {
    let f = (v / 16.0).floor();
    if !f.is_finite() {
        return 0;
    }
    f.clamp(f64::from(i32::MIN), f64::from(i32::MAX)) as i32
}

/// The `InteriorDoor` of a jar record (`None` for a jar without a portal).
#[must_use]
pub fn interior_door_of(rec: &JarRecord) -> Option<InteriorDoor> {
    // Interior frame: the portal wall as built inside.
    let door = rec.interior_door_face()?;
    let layout = world::active_layout();
    let cell = CellLayout::cell(rec.cell(), layout.stride, layout.gap, layout.base_y);
    Some(InteriorDoor {
        door,
        cell_min: [cell.min_x, cell.min_y, cell.min_z],
        door_cell: [rec.interior_door_x(), rec.interior_door_y(), rec.interior_door_z()],
        scale: rec.scale(),
    })
}

/// The outside door of a placed jar record: `(R(door), turned door block, exterior scan box)`
/// (outside frame, plan 19).
#[must_use]
pub fn exterior_door_of(rec: &JarRecord) -> Option<(Face, [i32; 3], [f64; 6])> {
    let outside = rec.outside_assembly();
    Some((
        rec.outside_door_face()?,
        rec.outside_door_block()?,
        exterior_scan_box(rec.outside_origin(), outside.width(), outside.height(), outside.depth()),
    ))
}

/// Every door region that contains `pos` within `margin` blocks (scan boxes for exterior doors,
/// the expanded thin door box for interior doors). No host call.
#[must_use]
pub fn doors_near(world_name: &str, pos: [f64; 3], margin: f64) -> Vec<Door> {
    let mut out = Vec::new();
    if !pos.iter().all(|c| c.is_finite()) {
        return out;
    }
    let (cx0, cx1) = (floor_chunk(pos[0] - margin), floor_chunk(pos[0] + margin));
    let (cz0, cz1) = (floor_chunk(pos[2] - margin), floor_chunk(pos[2] + margin));
    let ids: Vec<JarId> = state::with_repo(|r| {
        let mut v: Vec<JarId> = Vec::new();
        for cx in cx0..=cx1 {
            for cz in cz0..=cz1 {
                for id in r.portal_jars_in_chunk(world_name, cx, cz) {
                    if !v.contains(&id) {
                        v.push(id);
                    }
                }
            }
        }
        v
    })
    .unwrap_or_default();
    for id in ids {
        let info = state::with_repo(|r| {
            let rec = r.by_id(id)?;
            if !rec.placed() {
                return None;
            }
            exterior_door_of(rec)
        })
        .flatten();
        if let Some((door, door_block, scan_box)) = info
            && box_contains(expanded(scan_box, margin), pos)
        {
            out.push(Door::Exterior {
                jar: id,
                door,
                door_block,
            });
        }
    }
    if world_name == world::world_name()
        && let Some(jar) = service::jar_id_at(pos)
        && let Some(d) = state::with_repo(|r| r.by_id(jar).and_then(interior_door_of)).flatten()
        && let Some(b) = interior_door_bounds(&d)
        && box_contains(expanded(b, INTERIOR_SCAN_EXPAND + margin), pos)
    {
        out.push(Door::Interior {
            jar,
            door: d,
            bounds: b,
        });
    }
    out
}

/// Whether any jar has a portal at all (cheap pre-test of the phase).
fn any_portal_jar() -> bool {
    state::with_repo(|r| r.all().any(JarRecord::has_portal)).unwrap_or(false)
}

// ---------------------------------------------------------------------------------------------
// Tick phase
// ---------------------------------------------------------------------------------------------

/// One watched door and the box searched for item entities in its world.
struct Watched {
    world: String,
    door: Door,
    scan: [f64; 6],
}

/// Tick phase: searches the watched doors for item entities and transfers those that go through.
pub async fn tick(server: &Server, _budget: &mut Budget) {
    let _ = run(server, state::current_tick()).await;
}

/// Runs the phase at tick `now` and returns the host calls it made (selftest).
pub async fn run(server: &Server, now: u64) -> u32 {
    let players = tick::cached_players(server);
    run_with(server, &players, now).await
}

/// [`run`] for given player snapshots (the selftest feeds synthetic ones).
pub async fn run_with(server: &Server, players: &[PlayerSnapshot], now: u64) -> u32 {
    let mut calls = Calls::default();
    let watched = if any_portal_jar() { watched_doors(players) } else { Vec::new() };
    if watched.is_empty() {
        state::with_entity_transfer(|s| {
            s.item_prev.clear();
            s.last_item_calls = 0;
        });
        return 0;
    }
    state::with_entity_transfer(|s| {
        s.cooldowns.purge(now);
        s.item_prev.retain(|_, (_, _, t)| now.saturating_sub(*t) <= PREV_MAX_AGE_TICKS);
    });
    let mut worlds: HashMap<String, Option<World>> = HashMap::new();
    let mut handled: HashSet<u32> = HashSet::new();
    for w in watched {
        if !worlds.contains_key(&w.world) {
            calls.add(1);
            let handle = crate::worlds::by_key(server, &w.world);
            worlds.insert(w.world.clone(), handle);
        }
        let Some(Some(world)) = worlds.get(&w.world) else {
            continue;
        };
        scan_door(server, world, &w, now, &mut handled, &mut calls).await;
    }
    state::with_entity_transfer(|s| s.last_item_calls = calls.0);
    calls.0
}

/// Every door a player can see items move at: exterior doors within [`PLAYER_RADIUS`] of a
/// player in their world, the interior door of the jar a player stands in or has a session in.
/// No host call.
fn watched_doors(players: &[PlayerSnapshot]) -> Vec<Watched> {
    let mut taken: HashSet<(JarId, bool)> = HashSet::new();
    let mut out = Vec::new();
    for p in players {
        if !p.pos.iter().all(|c| c.is_finite()) {
            continue;
        }
        let mut doors = doors_near(&p.world_name, p.pos, PLAYER_RADIUS);
        // The jar the player's session names (the mob phase's rule): also when the position does
        // not resolve to a cell, e.g. right after the entry teleport.
        if p.world_name == world::world_name()
            && let Some(jar) = state::with_sessions(|s| s.get(p.id).map(|x| x.jar)).flatten()
            && !doors.iter().any(|d| matches!(d, Door::Interior { jar: j, .. } if *j == jar))
            && let Some(d) = state::with_repo(|r| r.by_id(jar).and_then(interior_door_of)).flatten()
            && let Some(bounds) = interior_door_bounds(&d)
        {
            doors.push(Door::Interior { jar, door: d, bounds });
        }
        for door in doors {
            let (key, scan) = match &door {
                Door::Exterior { jar, .. } => {
                    let Some(scan) = state::with_repo(|r| {
                        r.by_id(*jar)
                            .and_then(|rec| exterior_door_of(rec).map(|(_, _, scan)| scan))
                    })
                    .flatten() else {
                        continue;
                    };
                    ((*jar, false), scan)
                }
                Door::Interior { jar, bounds, .. } => ((*jar, true), expanded(*bounds, INTERIOR_SCAN_EXPAND)),
            };
            if taken.insert(key) {
                out.push(Watched {
                    world: p.world_name.clone(),
                    door,
                    scan,
                });
            }
        }
    }
    out
}

/// `scanExteriorItems` / `scanInteriorItems` for one door.
async fn scan_door(
    server: &Server,
    world: &World,
    w: &Watched,
    now: u64,
    handled: &mut HashSet<u32>,
    calls: &mut Calls,
) {
    let [x0, y0, z0, x1, y1, z1] = w.scan;
    calls.add(1);
    let found = world.get_entities_in_box((x0, y0, z0), (x1, y1, z1));
    for entity in &found {
        calls.add(1);
        if !matches!(entity.get_type(), EntityType::Item) {
            continue;
        }
        calls.add(3);
        let id = entity.get_id();
        let p = entity.get_position();
        let v = entity.get_velocity();
        let (to, velocity) = ([p.0, p.1, p.2], [v.0, v.1, v.2]);
        if !to.iter().chain(velocity.iter()).all(|c| c.is_finite()) || !handled.insert(id) {
            continue;
        }
        // `previousLocation`: recorded even while on cooldown.
        let (prev, cooling) = state::with_entity_transfer(|s| {
            let old = s.item_prev.get(&id).filter(|(wn, _, _)| *wn == w.world).map(|(_, p, _)| *p);
            if s.item_prev.len() < PREV_MAX_ENTRIES || s.item_prev.contains_key(&id) {
                s.item_prev.insert(id, (w.world.clone(), to, now));
            }
            (old, s.cooldowns.on_cooldown(&id, now))
        })
        .unwrap_or((None, true));
        if cooling {
            continue;
        }
        let from = prev.unwrap_or_else(|| synthetic_previous(to, velocity));
        match &w.door {
            Door::Exterior { jar, door, door_block }
                if approaches_exterior_door(*door, *door_block, from, to, ITEM_WIDTH, ITEM_HEIGHT, velocity) =>
            {
                let _ = transfer_inside(server, entity, id, *jar, velocity, now, calls).await;
            }
            Door::Interior { jar, door, .. }
                if approaches_interior_door(door, from, to, ITEM_WIDTH, ITEM_HEIGHT, velocity) =>
            {
                let _ = transfer_outside(server, entity, id, *jar, velocity, now, calls).await;
            }
            _ => {}
        }
    }
}

fn mark_cooldown(id: u32, now: u64) {
    state::with_entity_transfer(|s| s.cooldowns.mark(id, now));
}

fn mark_arrived_at(entities: &[Entity], now: u64) {
    for e in entities {
        mark_cooldown(e.get_id(), now);
    }
}

/// `markTransferred` for the entities of a transferred stack that was queued and is dropped now
/// (deferred `DropItem` with a velocity).
pub fn mark_arrived(entities: &[Entity]) {
    mark_arrived_at(entities, state::current_tick());
}

// ---------------------------------------------------------------------------------------------
// Transfers
// ---------------------------------------------------------------------------------------------

/// The jar an item entity's stack is, read before anything is changed (cycle test).
async fn peek_jar(entity: &Entity, calls: &mut Calls) -> Option<Option<JarId>> {
    calls.add(1);
    let stack = entity.get_item_stack()?;
    calls.add(1);
    Some(items::jar_id(&stack).await)
}

/// Removes the original, confirms the removal, then reads the final stack (module docs, R9).
/// `None`: nothing to deliver (the removal did not take, or the stack was emptied meanwhile).
fn take_original(entity: &Entity, id: u32, calls: &mut Calls) -> Option<ItemStack> {
    calls.add(2);
    entity.remove();
    if !entity.is_dead() {
        warn!("item entity {id} could not be removed; transfer aborted, nothing delivered");
        return None;
    }
    calls.add(1);
    let stack = entity.get_item_stack();
    if stack.is_none() {
        debug!("item entity {id} was emptied while it was removed: nothing to deliver");
    }
    stack
}

/// `transferInside(item, jar)` (spec03 §B.7): into the jar of the exterior door.
async fn transfer_inside(
    server: &Server,
    entity: &Entity,
    id: u32,
    target: JarId,
    velocity: [f64; 3],
    now: u64,
    calls: &mut Calls,
) -> bool {
    if !world::ready() || hooks::is_reserved(target) {
        return false;
    }
    let Some(rec) = state::with_repo(|r| r.by_id(target).cloned()).flatten() else {
        return false;
    };
    let Some(d) = interior_door_of(&rec) else {
        return false;
    };
    let Some(dest) = inside_destination(&d, Some(ITEM_WIDTH), false) else {
        return false;
    };
    let Some(moving) = peek_jar(entity, calls).await else {
        return false;
    };
    if let Some(m) = moving
        && !crate::topology::may_enter(m, target)
    {
        debug!("jar {m} may not enter jar {target} (itself or contained): not transferred");
        mark_cooldown(id, now);
        return false;
    }
    let Some(stack) = take_original(entity, id, calls) else {
        return false;
    };
    // From here on the stack exists only in memory: it must reach a hopper, the ground or the
    // persisted queue.
    // Plan 19 §2.6: the velocity is turned into the interior frame (R⁻¹) before the clamp.
    let velocity = clamp_arrival_velocity(rec.rotation().inverse().apply_vec3(velocity), d.door, true);
    let total = stack.get_count().await;
    let (remainder, used) = containers::insert_into_attached_hoppers(server, &rec, stack).await;
    let left = match remainder.as_ref() {
        Some(s) => s.get_count().await,
        None => 0,
    };
    if let (Some(j), Some(pos), None) = (moving, used, remainder.as_ref()) {
        let w = world::world_name();
        state::with_repo(|r| r.record_sighting(j, Holder::Container { world: w, pos }, now));
    }
    if let Some(rest) = remainder {
        deliver_drop(server, &world::world_name(), dest, rest, Some(velocity), moving, now).await;
    }
    debug!(
        "item entity {id} entered jar {target}: hoppers took {} of {total}, {left} dropped inside",
        total.saturating_sub(left)
    );
    true
}

/// `transferOutside(item, jar)` (spec03 §B.8): out of the jar of the interior door.
async fn transfer_outside(
    server: &Server,
    entity: &Entity,
    id: u32,
    from_jar: JarId,
    velocity: [f64; 3],
    now: u64,
    calls: &mut Calls,
) -> bool {
    let Some(rec) = state::with_repo(|r| r.by_id(from_jar).cloned()).flatten() else {
        return false;
    };
    let Some(moving) = peek_jar(entity, calls).await else {
        return false;
    };
    if rec.placed() {
        let (Some(door), Some(door_block)) = (rec.outside_door_face(), rec.outside_door_block()) else {
            return false;
        };
        let Some(dest) = outside_destination(door, door_block, ITEM_WIDTH, false) else {
            return false;
        };
        calls.add(1);
        if crate::worlds::by_key(server, rec.world()).is_none() {
            warn!("item leaving jar {from_jar}: the jar's outside world is not loaded");
            return false;
        }
        let Some(stack) = take_original(entity, id, calls) else {
            return false;
        };
        // Plan 19 §2.6: the velocity is turned into the outside frame (R).
        let velocity = clamp_arrival_velocity(rec.rotation().apply_vec3(velocity), door, false);
        deliver_drop(server, rec.world(), dest, stack, Some(velocity), moving, now).await;
        debug!("item entity {id} left jar {from_jar}");
        return true;
    }
    // A carried jar: the item lands in the inventory that holds the jar.
    let Some(stack) = take_original(entity, id, calls) else {
        return false;
    };
    deliver_to_carrier(server, &rec, stack, moving, now).await;
    debug!("item entity {id} left carried jar {from_jar}");
    true
}

/// `transferFromCarriedJar` item branch (spec03 §B.8): into the carrier's inventory, overflow
/// dropped at the carrier location, no carrier -> `fallbackOutside`.
pub async fn deliver_to_carrier(server: &Server, rec: &JarRecord, stack: ItemStack, moving: Option<JarId>, now: u64) {
    let carrier = carrier::find_carrier(server, rec.id());
    let (inventory, location) = match carrier {
        Some(c) => (c.inventory, c.location),
        None => match carrier::fallback_outside(server, rec) {
            Some(a) => (CarrierInv::None, a),
            None => {
                // No world at all: persist at the jar's last outside position.
                let o = rec.outside_origin();
                let a = carrier::Anchor {
                    world: rec.world().to_owned(),
                    pos: [f64::from(o[0]) + 0.5, f64::from(o[1]) + 1.0, f64::from(o[2]) + 0.5],
                    yaw: 0.0,
                    pitch: 0.0,
                };
                (CarrierInv::None, a)
            }
        },
    };
    let remainder = match inventory {
        CarrierInv::Player(pid) => {
            let rest = insert_into_player(server, pid, stack).await;
            if moving.is_some() {
                carrier::request_scan(pid, carrier::ScanHint::default());
            }
            rest
        }
        CarrierInv::EnderChest(pid) => {
            let rest = insert_into_ender_chest(server, pid, stack).await;
            if moving.is_some() {
                carrier::request_scan(pid, carrier::ScanHint::default());
            }
            rest
        }
        CarrierInv::Container { world: w, pos } => {
            let rest = insert_into_container_block(server, &w, pos, stack).await;
            if rest.is_none()
                && let Some(j) = moving
            {
                state::with_repo(|r| r.record_sighting(j, Holder::Container { world: w, pos }, now));
            }
            rest
        }
        CarrierInv::None => Some(stack),
    };
    if let Some(rest) = remainder {
        deliver_drop(server, &location.world, location.pos, rest, None, moving, now).await;
    }
}

async fn insert_into_player(server: &Server, pid: PlayerId, stack: ItemStack) -> Option<ItemStack> {
    let Some(player) = server.get_player_by_uuid(state::uuid_from_player_id(pid)) else {
        return Some(stack);
    };
    containers::insert_stack(36, &containers::PlayerSlots(&player), stack).await
}

async fn insert_into_ender_chest(server: &Server, pid: PlayerId, stack: ItemStack) -> Option<ItemStack> {
    let Some(player) = server.get_player_by_uuid(state::uuid_from_player_id(pid)) else {
        return Some(stack);
    };
    let inv = player.get_ender_chest();
    containers::insert_stack(inv.get_size(), &inv, stack).await
}

async fn insert_into_container_block(server: &Server, world_name: &str, pos: [i32; 3], stack: ItemStack) -> Option<ItemStack> {
    let Some(world) = crate::worlds::by_key(server, world_name) else {
        return Some(stack);
    };
    if !world.is_chunk_loaded(pos[0] >> 4, pos[2] >> 4) {
        return Some(stack);
    }
    let Some(container) = world
        .get_block_entity(BlockPos {
            x: pos[0],
            y: pos[1],
            z: pos[2],
        })
        .and_then(deferred::extract_container)
    else {
        return Some(stack);
    };
    containers::insert_stack(container.get_size(), &container, stack).await
}

/// Drops `stack` at `pos` in `world_name` (exact position, `velocity`), or — when that cannot
/// happen now (world / chunk not loaded) — persists it as `Action::DropItem`. The stack is
/// never discarded. Returns `true` when it was dropped now.
///
/// The new entity gets the 5-tick transfer cooldown (spec03 §B.10); after it, it can pass the
/// next portal it meets like any other item.
pub async fn deliver_drop(
    server: &Server,
    world_name: &str,
    pos: [f64; 3],
    stack: ItemStack,
    velocity: Option<[f64; 3]>,
    jar: Option<JarId>,
    now: u64,
) -> bool {
    // Plan 17: an item dropped through a portal into a block moves to the nearest free spot (it
    // needs no floor); nothing free: dropped where it was meant to go, as before.
    let pos = crate::interior::arrival::settle_or_keep(server, world_name, pos, &ITEM_BODY, "item through a portal");
    // The persisted fallback is prepared **before** the stack is handed to the host: a
    // failure after that point must still not lose it. (Re-serialization is only used for this
    // persisted path; the live path keeps the original components.)
    let blob = items::item_stack_to_blob(&stack).await;
    let slot = StdCell::new(Some(stack));
    let outcome = item_drop::drop_stack_ex(
        server,
        world_name,
        pos,
        async || slot.take().unwrap_or_else(|| ItemStack::new("minecraft:air", 1)),
        false,
        Some(velocity.unwrap_or([0.0; 3])),
    ).await;
    drop(slot);
    match outcome.result {
        item_drop::DropResult::Dropped => {
            if let Some(j) = jar {
                let uuid = outcome.entities.first().map(|e| {
                    let u = e.get_uuid();
                    (u128::from(u.high) << 64) | u128::from(u.low)
                });
                carrier::note_item_entity(j, world_name, pos, uuid);
            }
            // `markTransferred` (spec03 §B.10): the new entity is not sent back at once.
            mark_arrived_at(&outcome.entities, now);
            true
        }
        item_drop::DropResult::Failed(reason) => {
            warn!("could not drop a transferred stack at {world_name} {pos:?} ({reason}); queued for later");
            if let Some(j) = jar {
                carrier::note_item_entity(j, world_name, pos, None);
            }
            if blob.count > 0 {
                let _ = deferred::push(
                    world_name,
                    Action::DropItem {
                        pos,
                        item: blob,
                        velocity: Some(velocity.unwrap_or([0.0; 3])),
                    },
                );
                // The source is already gone: make the queue durable right now.
                crate::storage::force_save_deferred();
            }
            false
        }
    }
}

/// The inward launch velocity of an item sent into a jar by hand (`inwardVelocity(door, 0.18)`
/// with `0.05` upwards, spec03 §B.4 step 5).
#[must_use]
pub fn inward_velocity(door: Face) -> [f64; 3] {
    [
        -f64::from(door.mod_x()) * CURSOR_INSERT_INWARD_SPEED,
        CURSOR_INSERT_UP_SPEED,
        -f64::from(door.mod_z()) * CURSOR_INSERT_INWARD_SPEED,
    ]
}

/// Sends `stack` into the carried jar `rec` (spec03 §B.4 steps 4–5): hoppers first, the remainder
/// dropped inside with the inward velocity (persisted when the interior is not loaded).
///
/// The caller has checked that the jar is carried, has a portal and is ready; the source of the
/// stack is cleared by the caller **after** this returns.
pub async fn insert_into_jar(server: &Server, rec: &JarRecord, stack: ItemStack, moving: Option<JarId>, now: u64) -> bool {
    let Some(d) = interior_door_of(rec) else {
        return false;
    };
    let Some(dest) = inside_destination(&d, None, false) else {
        return false;
    };
    let (remainder, used) = containers::insert_into_attached_hoppers(server, rec, stack).await;
    if let (Some(j), Some(pos), None) = (moving, used, remainder.as_ref()) {
        let w = world::world_name();
        state::with_repo(|r| r.record_sighting(j, Holder::Container { world: w, pos }, now));
    }
    if let Some(rest) = remainder {
        deliver_drop(
            server,
            &world::world_name(),
            dest,
            rest,
            Some(inward_velocity(d.door)),
            moving,
            now,
        ).await;
    }
    true
}
