//! Item entities through portals (spec03 §B.5, §B.7–§B.10; Plan 08 A, C2 helpers).
//!
//! # The hard limit
//!
//! WIT v0.1 cannot read the stack of an item entity (UPSTREAM I2) and item events carry no
//! stack (I3). An item entity is therefore transferred **only while the plugin is certain it
//! still holds exactly the stack recorded when the plugin saw it being created**. Certainty
//! comes from two sources only:
//!
//! * a player drop (`PlayerDropItemEvent` fires *before* the stack leaves the hand, so the hand
//!   still holds the whole stack and a **copy handle** of it is taken; one tick later the hand
//!   delta confirms how many items left and the single new item entity near the eye is bound to
//!   the copy), and
//! * the plugin's own drops ([`crate::drop`]), whose barrel yields a copy of the dropped stack.
//!
//! It is lost — the entity is untracked and simply stays an ordinary item — on any pickup event
//! that may concern it, any item-merge event naming it, a hopper below or a hopper minecart
//! near it, an age above 600 ticks, a world change, or when it cannot be found. A missed
//! transfer is acceptable; a duplicated or lost item is not.
//!
//! # Master facts (`.reference/pumpkin-master`, `crates/pumpkin-core/src`)
//!
//! * `entity/player.rs` `drop_held_item`: `PlayerDropItemEvent { item_name, count }` is fired
//!   with `fire_blocking` **before** `item_stack.decrement(drop_amount)`; afterwards
//!   `drop_item` spawns the item entity at `eye - 0.3` through `World::spawn_entity`.
//! * `entity/item.rs` `merge_with_neighbours`: `ItemMergeEvent { entity_id: survivor,
//!   target_id: source }` is fired **before** the stacks change, only for mergeable pairs.
//! * `entity/item.rs` `on_player_collision`: `EntityPickupItemEvent { entity_id: picker,
//!   item_name, count }` is fired before the insertion (a plugin cancel is honoured); it names
//!   the **picker**, never the item entity.
//! * `block/entities/hopper.rs`: `InventoryPickupItemEvent { item_entity_id }` before a hopper
//!   takes (part of) an item entity.
//!
//! # Hand-over order (R9)
//!
//! The stack must exist in exactly one place at every moment: entity -> **remove the entity and
//! confirm it is gone** -> memory (one handler, no fallible host call that could lose it) ->
//! hopper / drop / carrier inventory, and when the destination cannot take it now the persisted
//! deferred queue (`Action::DropItem`, D12). When removing the original cannot be confirmed the
//! transfer is aborted with nothing delivered.
//!
//! # Cost
//!
//! With nothing tracked and nothing pending the phase returns after one lock: zero host calls.
//! Otherwise only tracked entities that are polled (hot ones — near a portal scan box or an
//! interior door box — every tick, the rest every 10 ticks, at most 64 per tick) cost host
//! calls, found through **one** `get_nearby_entities` per anchor player.

use std::cell::Cell as StdCell;
use std::collections::{HashMap, HashSet};

use pumpkin_plugin_api::common::Hand;
use pumpkin_plugin_api::events::{
    EntityPickupItemEvent, EventData, EventHandler, EventPriority, InventoryPickupItemEvent,
    ItemMergeEvent, PlayerDropItemEvent,
};
use pumpkin_plugin_api::world::BlockPos;
use pumpkin_plugin_api::{Context, Entity, EntityType, ItemStack, Player, Server, World};
use tracing::{debug, warn};
use wiaj_core::carrier_index::Holder;
use wiaj_core::deferred::Action;
use wiaj_core::face::Face;
use wiaj_core::ids::{JarId, PlayerId};
use wiaj_core::item_track::{
    DropProgress, DropRejected, HandAfter, MAX_POLLS_PER_TICK, PENDING_DROP_TTL, PendingDrop, SINGLE_ENTITY_MAX_COUNT,
    Tracked, Untrack, drop_progress, resolve_drop, would_cycle,
};
use wiaj_core::layout::CellLayout;
use wiaj_core::record::JarRecord;
use wiaj_core::transfer::{
    CURSOR_INSERT_INWARD_SPEED, CURSOR_INSERT_UP_SPEED, INTERIOR_SCAN_EXPAND, InteriorDoor,
    TRANSFER_COOLDOWN_TICKS, approaches_exterior_door, approaches_interior_door, box_contains,
    clamp_arrival_velocity,
    exterior_scan_box, inside_destination, interior_door_bounds, outside_destination,
    synthetic_previous,
};

use crate::carrier::{self, CarrierInv};
use crate::interior::{self, service, world};
use crate::state::{self, PlayerSnapshot};
use crate::tick::{self, Budget};
use crate::transfer::containers;
use crate::{deferred, drop as item_drop, hooks, items};

/// Width of an item entity (vanilla `0.25`), used by the approach tests.
pub const ITEM_WIDTH: f64 = 0.25;
/// Height of an item entity (vanilla `0.25`).
pub const ITEM_HEIGHT: f64 = 0.25;
/// A player drop is only tracked within this distance (blocks) of a portal door region.
const PLAYER_DROP_RADIUS: f64 = 12.0;
/// A plugin drop is only tracked within this distance (blocks) of a portal door region.
const PLUGIN_DROP_RADIUS: f64 = 8.0;
/// An entity is "hot" (polled every tick) within this distance of a door region.
const HOT_MARGIN: f64 = 3.0;
/// The anchor player of a poll must be within this distance of the tracked entity.
const ANCHOR_MAX_DISTANCE: f64 = 24.0;
/// Slack added to the `get_nearby_entities` half extents on top of the entity distance.
const QUERY_MARGIN: f64 = 3.0;
/// Extra slack per tick since the last poll (items move at most a few blocks per tick).
const QUERY_MARGIN_PER_TICK: f64 = 0.4;
/// Half extents of the "which item entities exist around the thrower" query.
const DROP_QUERY_HALF: f64 = 4.0;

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
    let door = rec.door()?;
    let layout = world::active_layout();
    let cell = CellLayout::cell(rec.cell(), layout.stride, layout.gap, layout.base_y);
    Some(InteriorDoor {
        door,
        cell_min: [cell.min_x, cell.min_y, cell.min_z],
        door_cell: [rec.door_x(), rec.door_y(), rec.door_z()],
        scale: rec.scale(),
    })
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
            Some((
                rec.door()?,
                rec.door_block()?,
                exterior_scan_box(rec.outside_origin(), rec.width(), rec.height(), rec.depth()),
            ))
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

/// Whether any jar has a portal at all (cheap pre-test of every item hook).
fn any_portal_jar() -> bool {
    state::with_repo(|r| r.all().any(JarRecord::has_portal)).unwrap_or(false)
}

/// The jar that contains `jar` (where its block or item currently is), for the cycle check
/// (spec03 §B.4 step 2, Plan 08 A5). Pure: repository, sessions and the location index.
#[must_use]
pub fn enclosing_jar(jar: JarId) -> Option<JarId> {
    let interior_name = world::world_name();
    let rec = state::with_repo(|r| r.by_id(jar).cloned()).flatten()?;
    if rec.placed() {
        if rec.world() == interior_name {
            return service::jar_id_at_block(rec.outside_origin());
        }
        return None;
    }
    let sighting = state::with_repo(|r| r.sighting(jar).cloned()).flatten()?;
    match sighting.holder {
        Holder::Player(pid) => interior::session_jar(pid),
        Holder::ItemEntity { world: w, pos, .. } if w == interior_name => service::jar_id_at(pos),
        Holder::Container { world: w, pos } if w == interior_name => service::jar_id_at_block(pos),
        Holder::EnderChest(_) | Holder::Unknown | Holder::ItemEntity { .. } | Holder::Container { .. } => None,
    }
}

/// Whether jar `moving` may enter jar `target` (not itself, not a jar it contains).
#[must_use]
pub fn may_enter(moving: JarId, target: JarId) -> bool {
    !would_cycle(moving, target, enclosing_jar)
}

// ---------------------------------------------------------------------------------------------
// Events
// ---------------------------------------------------------------------------------------------

struct ItemEvents;

/// Registers the item hooks: drop (certainty source), pickup / merge / hopper pickup
/// (certainty killers). All non-blocking: they never change the events.
pub fn register_events(context: &Context) -> Result<(), String> {
    context
        .register_event_handler::<PlayerDropItemEvent, _>(ItemEvents, EventPriority::Normal, false)
        .map_err(|e| format!("Failed to register PlayerDropItemEvent (items): {e}"))?;
    context
        .register_event_handler::<EntityPickupItemEvent, _>(ItemEvents, EventPriority::Normal, false)
        .map_err(|e| format!("Failed to register EntityPickupItemEvent (items): {e}"))?;
    context
        .register_event_handler::<ItemMergeEvent, _>(ItemEvents, EventPriority::Normal, false)
        .map_err(|e| format!("Failed to register ItemMergeEvent: {e}"))?;
    context
        .register_event_handler::<InventoryPickupItemEvent, _>(ItemEvents, EventPriority::Normal, false)
        .map_err(|e| format!("Failed to register InventoryPickupItemEvent: {e}"))?;
    Ok(())
}

// UPSTREAM I3: item events carry no stack: re-scan inventories (missing in v0.1 and v0.2)
impl EventHandler<PlayerDropItemEvent> for ItemEvents {
    fn handle(&self, _server: Server, event: EventData<PlayerDropItemEvent>) -> EventData<PlayerDropItemEvent> {
        if !event.cancelled {
            on_player_drop(&event.player, &event.item_name, event.count);
        }
        event
    }
}

impl EventHandler<EntityPickupItemEvent> for ItemEvents {
    fn handle(&self, server: Server, event: EventData<EntityPickupItemEvent>) -> EventData<EntityPickupItemEvent> {
        on_pickup(&server, event.entity_id, &event.item_name);
        event
    }
}

impl EventHandler<ItemMergeEvent> for ItemEvents {
    fn handle(&self, _server: Server, event: EventData<ItemMergeEvent>) -> EventData<ItemMergeEvent> {
        let (survivor, source) = (i64::from(event.entity_id), i64::from(event.target_id));
        let tick = state::current_tick();
        let out = state::with_entity_transfer(|s| {
            let ids = s.items.on_merge(survivor, source);
            // A pending drop does not know its entity yet: remember the ids, the resolution
            // looks its entity up (only a merge that names it makes its count uncertain).
            s.events.record(tick, survivor, source);
            (ids, s.items.take_removed())
        });
        if let Some((ids, parked)) = out {
            if !ids.is_empty() {
                debug!("item merge {survivor} + {source}: untracked {ids:?}");
            }
            drop(parked);
        }
        event
    }
}

impl EventHandler<InventoryPickupItemEvent> for ItemEvents {
    fn handle(
        &self,
        _server: Server,
        event: EventData<InventoryPickupItemEvent>,
    ) -> EventData<InventoryPickupItemEvent> {
        let id = i64::from(event.item_entity_id);
        let tick = state::current_tick();
        let out = state::with_entity_transfer(|s| {
            let hit = s.items.on_inventory_pickup(id);
            // A hopper may also have taken an item we have not bound to an entity yet: the event
            // names the entity, so a pending drop that resolves to it is rejected.
            s.events.record(tick, id, id);
            (hit, s.items.take_removed())
        });
        if let Some((hit, parked)) = out {
            if hit {
                debug!("hopper pickup of item entity {id}: untracked");
            }
            drop(parked);
        }
        event
    }
}

fn bare(key: &str) -> String {
    key.strip_prefix("minecraft:").unwrap_or(key).to_owned()
}

/// `PlayerDropItemEvent` (fires **before** the stack leaves the hand): records a copy of the
/// held stack and the item entities near the thrower; resolved one tick later.
fn on_player_drop(player: &Player, item_name: &str, count: u8) {
    if count == 0 || !any_portal_jar() {
        return;
    }
    let pos = player.get_position();
    let world_name = crate::worlds::key_of(&player.get_world());
    let near = doors_near(&world_name, [pos.0, pos.1, pos.2], PLAYER_DROP_RADIUS);
    if near.is_empty() {
        debug!("player drop of {item_name} at {pos:?} in {world_name}: no portal door within {PLAYER_DROP_RADIUS} blocks");
        return;
    }
    let Some(stack) = player.get_item_in_hand(Hand::Right) else {
        debug!("player drop of {item_name}: the main hand is already empty; not tracked");
        return;
    };
    let key = bare(item_name);
    if items::normalized_item_key(&stack) != key {
        debug!("player drop of {item_name}: the main hand holds another item; not tracked");
        return;
    }
    let hand_before = stack.get_count();
    if hand_before < count {
        debug!("player drop of {count} x {item_name}: the hand only holds {hand_before}; not tracked");
        return;
    }
    let entity = player.as_entity();
    let eye = entity.get_eye_position();
    let eye = [eye.0, eye.1 - 0.3, eye.2];
    if !eye.iter().all(|c| c.is_finite()) {
        return;
    }
    let before_ids: Vec<u32> = entity
        .get_nearby_entities(DROP_QUERY_HALF, DROP_QUERY_HALF, DROP_QUERY_HALF)
        .iter()
        .filter(|e| matches!(e.get_type(), EntityType::Item))
        .map(Entity::get_id)
        .collect();
    let jar = items::jar_id(&stack);
    let pid = state::player_id_from_uuid(player.get_id());
    let pending = PendingDrop {
        player: pid.as_u128(),
        world: world_name,
        eye,
        item_key: key,
        event_count: count,
        hand_before,
        slot: player.get_selected_slot(),
        before_ids,
        stack,
        created: state::current_tick(),
        merge_seen: false,
        jar,
    };
    let evicted = state::with_entity_transfer(|s| s.pending.push(pending));
    debug!("player drop of {count} x {item_name} near a portal: pending resolution");
    drop(evicted);
}

/// `EntityPickupItemEvent`: names the **picker**. Every tracked entity of that item type near
/// the picker (or anywhere, when the picker's position is unknown, e.g. a mob) is untracked.
fn on_pickup(server: &Server, picker_entity: i32, item_name: &str) {
    let idle = state::with_entity_transfer(|s| s.items.is_empty() && s.pending.is_empty()).unwrap_or(true);
    if idle {
        return;
    }
    let key = bare(item_name);
    let picker = carrier::player_of_entity(picker_entity)
        .and_then(|pid| server.get_player_by_uuid(state::uuid_from_player_id(pid)))
        .map(|p| {
            let pos = p.get_position();
            (crate::worlds::key_of(&p.get_world()), [pos.0, pos.1, pos.2])
        });
    let out = state::with_entity_transfer(|s| {
        let ids = s
            .items
            .on_pickup(&key, picker.as_ref().map(|(w, _)| w.as_str()), picker.as_ref().map(|(_, p)| *p));
        // Pending drops of that item near the picker may have been (partly) picked up before the
        // plugin learned their entity; far-away pickups cannot concern them.
        s.pending
            .flag_pickup(&key, picker.as_ref().map(|(w, p)| (w.as_str(), *p)));
        (ids, s.items.take_removed())
    });
    if let Some((ids, parked)) = out {
        if !ids.is_empty() {
            debug!("pickup of {key} by entity {picker_entity}: untracked {ids:?}");
        }
        drop(parked);
    }
}

/// Hook of [`crate::drop::drop_stack`]: the plugin dropped a stack it knows (jar pickup, ...).
/// Tracked when it became exactly one entity near a portal.
pub fn note_plugin_drop(world_name: &str, pos: [f64; 3], entities: &[Entity], copy: Option<ItemStack>) {
    let ([entity], Some(copy)) = (entities, copy) else {
        return;
    };
    let count = copy.get_count();
    if count == 0 || count > SINGLE_ENTITY_MAX_COUNT || !any_portal_jar() {
        return;
    }
    if doors_near(world_name, pos, PLUGIN_DROP_RADIUS).is_empty() {
        return;
    }
    let tracked = Tracked {
        entity: entity.get_id(),
        world: world_name.to_owned(),
        item_key: items::normalized_item_key(&copy),
        count,
        pos,
        prev: None,
        last_poll: None,
        born: state::current_tick(),
        cooldown_until: 0,
        jar: items::jar_id(&copy),
        stack: copy,
    };
    track(tracked);
}

fn track(entry: Tracked<ItemStack>) {
    let id = entry.entity;
    let dropped = state::with_entity_transfer(|s| s.items.track(entry));
    debug!("tracking item entity {id}");
    drop(dropped);
}

// ---------------------------------------------------------------------------------------------
// Tick phase
// ---------------------------------------------------------------------------------------------

#[derive(Clone, Debug)]
struct Snap {
    id: u32,
    world: String,
    pos: [f64; 3],
    last_poll: Option<u64>,
}

/// One anchor player and the tracked entities its `get_nearby_entities` query serves.
struct Group {
    entries: Vec<Snap>,
    half: [f64; 3],
}

/// Tick phase: resolves pending drops, then polls tracked item entities and transfers those
/// that move through a door.
pub fn tick(server: &Server, _budget: &mut Budget) {
    let _ = run(server, state::current_tick());
}

/// Runs the phase at tick `now` and returns the host calls it made (selftest).
pub fn run(server: &Server, now: u64) -> u32 {
    let mut calls = Calls::default();
    let idle = state::with_entity_transfer(|s| s.items.is_empty() && s.pending.is_empty()).unwrap_or(true);
    if idle {
        state::with_entity_transfer(|s| s.last_item_calls = 0);
        return 0;
    }
    resolve_pending(server, now, &mut calls);

    let (snaps, parked) = state::with_entity_transfer(|s| {
        s.items.expire(now);
        let snaps: Vec<Snap> = s
            .items
            .iter()
            .map(|e| Snap {
                id: e.entity,
                world: e.world.clone(),
                pos: e.pos,
                last_poll: e.last_poll,
            })
            .collect();
        (snaps, s.items.take_removed())
    })
    .unwrap_or_default();
    drop(parked);
    if !snaps.is_empty() {
        let hot: HashSet<u32> = snaps
            .iter()
            .filter(|e| !doors_near(&e.world, e.pos, HOT_MARGIN).is_empty())
            .map(|e| e.id)
            .collect();
        let batch: Vec<u32> = state::with_entity_transfer(|s| {
            s.items.poll_batch(now, MAX_POLLS_PER_TICK, |e| hot.contains(&e.entity))
        })
        .unwrap_or_default();
        if !batch.is_empty() {
            let players = tick::cached_players(server);
            let groups = group_by_anchor(&batch, &snaps, &players, now);
            for (anchor, group) in groups {
                poll_group(server, now, anchor, group, &mut calls);
            }
        }
    }
    state::with_entity_transfer(|s| s.last_item_calls = calls.0);
    calls.0
}

fn group_by_anchor(
    batch: &[u32],
    snaps: &[Snap],
    players: &[PlayerSnapshot],
    now: u64,
) -> HashMap<PlayerId, Group> {
    let mut groups: HashMap<PlayerId, Group> = HashMap::new();
    for id in batch {
        let Some(sn) = snaps.iter().find(|s| s.id == *id) else {
            continue;
        };
        let best = players
            .iter()
            .filter(|p| p.world_name == sn.world)
            .map(|p| (p, wiaj_core::item_track::distance(p.pos, sn.pos)))
            .filter(|(_, d)| *d <= ANCHOR_MAX_DISTANCE)
            .min_by(|a, b| a.1.total_cmp(&b.1));
        let Some((anchor, _)) = best else {
            continue;
        };
        let since = sn.last_poll.map_or(0, |t| now.saturating_sub(t).min(20));
        let margin = QUERY_MARGIN + QUERY_MARGIN_PER_TICK * since as f64;
        let group = groups.entry(anchor.id).or_insert_with(|| Group {
            entries: Vec::new(),
            half: [0.0; 3],
        });
        for axis in 0..3 {
            let need = ((sn.pos.get(axis).copied().unwrap_or(0.0) - anchor.pos.get(axis).copied().unwrap_or(0.0)).abs()
                + margin)
                .ceil();
            if let Some(h) = group.half.get_mut(axis) {
                *h = h.max(need);
            }
        }
        group.entries.push(sn.clone());
    }
    groups
}

/// Looks up the tracked entities of `group` around the anchor player, updates their position,
/// applies the untrack rules and transfers those that go through a door.
fn poll_group(server: &Server, now: u64, anchor_id: PlayerId, group: Group, calls: &mut Calls) {
    calls.add(1);
    let Some(player) = server.get_player_by_uuid(state::uuid_from_player_id(anchor_id)) else {
        return;
    };
    calls.add(2);
    let anchor = player.as_entity();
    let world = player.get_world();
    calls.add(1);
    let found = anchor.get_nearby_entities(group.half[0], group.half[1], group.half[2]);
    let wanted: HashSet<u32> = group.entries.iter().map(|e| e.id).collect();
    let mut hits: HashMap<u32, Entity> = HashMap::new();
    let mut minecarts: Vec<[f64; 3]> = Vec::new();
    for e in found {
        calls.add(1);
        let id = e.get_id();
        if wanted.contains(&id) {
            hits.insert(id, e);
        } else {
            calls.add(1);
            if matches!(e.get_type(), EntityType::HopperMinecart) {
                calls.add(1);
                let p = e.get_position();
                minecarts.push([p.0, p.1, p.2]);
            }
        }
    }

    for snap in group.entries {
        let Some(entity) = hits.remove(&snap.id) else {
            // Not where it must be: certainty lost.
            debug!("item entity {} not found near its last position: untracked", snap.id);
            untrack(snap.id, Untrack::Lost);
            continue;
        };
        calls.add(2);
        let p = entity.get_position();
        let v = entity.get_velocity();
        let (to, velocity) = ([p.0, p.1, p.2], [v.0, v.1, v.2]);
        if !to.iter().chain(velocity.iter()).all(|c| c.is_finite()) {
            untrack(snap.id, Untrack::Lost);
            continue;
        }
        let noted = state::with_entity_transfer(|s| s.items.note_poll(snap.id, &snap.world, to, now))
            .flatten();
        if noted.is_some() {
            drop_parked();
            continue;
        }
        if minecarts
            .iter()
            .any(|m| wiaj_core::item_track::distance(*m, to) <= wiaj_core::item_track::HOPPER_MINECART_RADIUS)
        {
            untrack(snap.id, Untrack::Hopper);
            continue;
        }
        if hopper_at_or_below(&world, to, calls) {
            untrack(snap.id, Untrack::Hopper);
            continue;
        }
        let Some((eligible, prev, jar)) = state::with_entity_transfer(|s| {
            let e = s.items.get(snap.id)?;
            Some((s.items.eligible(snap.id, now).is_ok(), e.prev, e.jar))
        })
        .flatten() else {
            continue;
        };
        if !eligible {
            continue;
        }
        let from = prev.unwrap_or_else(|| synthetic_previous(to, velocity));
        let ctx = Ctx {
            server,
            anchor: &anchor,
            half: group.half,
            now,
        };
        // First matching door wins (exterior doors are listed before interior ones). A refused
        // transfer (not ready, cycle, ...) is simply not retried this tick.
        for door in doors_near(&snap.world, to, 0.0) {
            match door {
                Door::Exterior {
                    jar: target,
                    door,
                    door_block,
                    ..
                } if approaches_exterior_door(door, door_block, from, to, ITEM_WIDTH, ITEM_HEIGHT, velocity) => {
                    let _ = transfer_inside(&ctx, &entity, snap.id, target, jar, velocity, calls);
                    break;
                }
                Door::Interior { jar: from_jar, door, .. }
                    if approaches_interior_door(&door, from, to, ITEM_WIDTH, ITEM_HEIGHT, velocity) =>
                {
                    let _ = transfer_outside(&ctx, &entity, snap.id, from_jar, jar, velocity, calls);
                    break;
                }
                _ => {}
            }
        }
    }
}

fn untrack(id: u32, why: Untrack) {
    let removed = state::with_entity_transfer(|s| {
        let e = s.items.untrack(id, why);
        (e, s.items.take_removed())
    });
    drop(removed);
}

fn drop_parked() {
    let parked = state::with_entity_transfer(|s| s.items.take_removed());
    drop(parked);
}

/// `true` when the block at the entity's position or the one below is a hopper (a hopper takes
/// part of a stack, which would make the recorded count wrong).
fn hopper_at_or_below(world: &World, pos: [f64; 3], calls: &mut Calls) -> bool {
    let (Some(bx), Some(by), Some(bz)) = (floor_i32(pos[0]), floor_i32(pos[1]), floor_i32(pos[2])) else {
        return true;
    };
    calls.add(1);
    if world.get_chunk(bx >> 4, bz >> 4).is_none() {
        // Cannot look: certainty cannot be assumed either.
        return true;
    }
    for y in [by, by.saturating_sub(1)] {
        calls.add(1);
        let id = world.get_block_state_id(BlockPos { x: bx, y, z: bz });
        if id != 0
            && crate::interior::palette::state_to_string(id)
                .is_some_and(|s| s == "minecraft:hopper" || s.starts_with("minecraft:hopper["))
        {
            return true;
        }
    }
    false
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

// ---------------------------------------------------------------------------------------------
// Pending drops
// ---------------------------------------------------------------------------------------------

fn resolve_pending(server: &Server, now: u64, calls: &mut Calls) {
    let due = state::with_entity_transfer(|s| s.pending.take_due(now)).unwrap_or_default();
    for (pending, status) in due {
        if let Err(why) = status {
            debug!("pending drop of {} discarded: {why:?}", pending.item_key);
            continue;
        }
        if pending.merge_seen {
            debug!("pending drop of {} discarded: {:?}", pending.item_key, DropRejected::MergeSeen);
            continue;
        }
        match resolve_one(server, &pending, calls) {
            Ok((entity, pos, amount)) => {
                let PendingDrop {
                    world,
                    item_key,
                    stack,
                    jar,
                    created,
                    ..
                } = pending;
                stack.set_count(amount);
                track_resolved(
                    created,
                    Tracked {
                        entity,
                        world,
                        item_key,
                        count: amount,
                        pos,
                        prev: None,
                        last_poll: None,
                        born: now,
                        cooldown_until: 0,
                        jar,
                        stack,
                    },
                );
            }
            // The host fires the drop event, *then* takes the items out of the hand and adds the
            // dropped entity; a plugin tick that starts in between sees an unchanged hand or no
            // entity yet. Look again on the next tick (a cancelled drop simply expires).
            Err(why @ (DropRejected::NoCandidate | DropRejected::HandUnchanged))
                if now.saturating_sub(pending.created) < PENDING_DROP_TTL =>
            {
                debug!("pending drop of {} not visible yet ({why:?}); looking again next tick", pending.item_key);
                let evicted = state::with_entity_transfer(|s| s.pending.requeue(pending));
                drop(evicted);
            }
            Err(why) => debug!("pending drop of {} not tracked: {why:?}", pending.item_key),
        }
    }
}

/// Starts tracking a resolved drop unless a merge or hopper event named its entity since the drop
/// (the event fired before the plugin knew the entity, so its count is no longer certain). The
/// check and the insertion share one lock: an event arriving later finds the entry and untracks.
fn track_resolved(created: u64, entry: Tracked<ItemStack>) {
    let id = entry.entity;
    let out = state::with_entity_transfer(|s| {
        let named = s.events.names(id, created);
        if named {
            // Not tracked: the entry leaves the lock as the "parked" handle to be dropped there.
            (named, vec![entry])
        } else {
            (named, s.items.track(entry).into_iter().map(|(t, _)| t).collect())
        }
    });
    match out {
        Some((true, parked)) => {
            debug!("pending drop resolved to item entity {id}, which a merge/hopper event named: not tracked");
            drop(parked);
        }
        Some((false, evicted)) => {
            debug!("tracking item entity {id}");
            drop(evicted);
        }
        None => {}
    }
}

// UPSTREAM I2: read an item entity's stack: helper pickup (v0.2 entity.get-item-stack)
/// Confirms the hand delta and binds exactly one new item entity near the eye position.
fn resolve_one(
    server: &Server,
    pending: &PendingDrop<ItemStack>,
    calls: &mut Calls,
) -> Result<(u32, [f64; 3], u8), DropRejected> {
    calls.add(1);
    let player = server
        .get_player_by_uuid(state::uuid_from_player_id(PlayerId::from_u128(pending.player)))
        .ok_or(DropRejected::HandChanged)?;
    calls.add(2);
    if crate::worlds::key_of(&player.get_world()) != pending.world {
        return Err(DropRejected::HandChanged);
    }
    calls.add(1);
    let after = player.get_inventory_item(pending.slot);
    let after_view = after
        .as_ref()
        .filter(|s| !items::is_empty_stack(Some(*s)))
        .map(|s| (items::normalized_item_key(s), s.get_count()));
    let amount = match drop_progress(
        &pending.item_key,
        pending.hand_before,
        pending.event_count,
        after_view.as_ref().map(|(k, c)| HandAfter {
            item_key: k.as_str(),
            count: *c,
        }),
    ) {
        DropProgress::Dropped(amount) => amount,
        DropProgress::NotYet => return Err(DropRejected::HandUnchanged),
        DropProgress::Changed => return Err(DropRejected::HandChanged),
    };
    calls.add(2);
    let near = player
        .as_entity()
        .get_nearby_entities(DROP_QUERY_HALF, DROP_QUERY_HALF, DROP_QUERY_HALF);
    let mut candidates: Vec<(u32, [f64; 3])> = Vec::new();
    for e in &near {
        calls.add(1);
        if matches!(e.get_type(), EntityType::Item) {
            calls.add(2);
            let p = e.get_position();
            candidates.push((e.get_id(), [p.0, p.1, p.2]));
        }
    }
    let id = resolve_drop(&candidates, &pending.before_ids, pending.eye)?;
    let pos = candidates
        .iter()
        .find(|(cid, _)| *cid == id)
        .map_or(pending.eye, |(_, p)| *p);
    Ok((id, pos, amount))
}

// ---------------------------------------------------------------------------------------------
// Transfers
// ---------------------------------------------------------------------------------------------

struct Ctx<'a> {
    server: &'a Server,
    anchor: &'a Entity,
    half: [f64; 3],
    now: u64,
}

/// Whether the item entity `id` can still be found around the anchor.
fn still_exists(ctx: &Ctx<'_>, id: u32, calls: &mut Calls) -> bool {
    calls.add(1);
    let near = ctx.anchor.get_nearby_entities(ctx.half[0], ctx.half[1], ctx.half[2]);
    near.iter().any(|e| {
        calls.add(1);
        e.get_id() == id
    })
}

/// Takes the tracked entry out of the table (the stack handle now belongs to the caller).
fn claim(id: u32) -> Option<Tracked<ItemStack>> {
    let (entry, parked) = state::with_entity_transfer(|s| {
        let e = s.items.untrack(id, Untrack::Transferred);
        (e, s.items.take_removed())
    })?;
    drop(parked);
    entry
}

/// Removes the original and confirms it is gone. `false` = the original still exists: nothing
/// was delivered, the caller must deliver nothing.
fn remove_original(ctx: &Ctx<'_>, entity: &Entity, id: u32, calls: &mut Calls) -> bool {
    calls.add(1);
    entity.remove();
    if still_exists(ctx, id, calls) {
        warn!("item entity {id} could not be removed; transfer aborted, nothing delivered");
        return false;
    }
    true
}

/// `transferInside(item, jar)` (spec03 §B.7): into the jar of the exterior door.
fn transfer_inside(
    ctx: &Ctx<'_>,
    entity: &Entity,
    id: u32,
    target: JarId,
    moving: Option<JarId>,
    velocity: [f64; 3],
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
    if let Some(m) = moving
        && !may_enter(m, target)
    {
        debug!("jar {m} may not enter jar {target} (itself or contained): not transferred");
        untrack(id, Untrack::Transferred);
        return false;
    }
    let Some(entry) = claim(id) else {
        return false;
    };
    let stack = entry.stack;
    if !remove_original(ctx, entity, id, calls) {
        return false;
    }
    // From here on the stack exists only in memory: it must reach a hopper, the ground or the
    // persisted queue.
    let velocity = clamp_arrival_velocity(velocity, d.door, true);
    let total = stack.get_count();
    let (remainder, used) = containers::insert_into_attached_hoppers(ctx.server, &rec, stack);
    let left = remainder.as_ref().map_or(0, ItemStack::get_count);
    if let (Some(j), Some(pos), None) = (moving, used, remainder.as_ref()) {
        let now = ctx.now;
        let w = world::world_name();
        state::with_repo(|r| r.record_sighting(j, Holder::Container { world: w, pos }, now));
    }
    if let Some(rest) = remainder {
        deliver_drop(ctx.server, &world::world_name(), dest, rest, Some(velocity), moving, ctx.now);
    }
    debug!(
        "item entity {id} entered jar {target}: hoppers took {} of {total}, {left} dropped inside",
        total.saturating_sub(left)
    );
    true
}

/// `transferOutside(item, jar)` (spec03 §B.8): out of the jar of the interior door.
fn transfer_outside(
    ctx: &Ctx<'_>,
    entity: &Entity,
    id: u32,
    from_jar: JarId,
    moving: Option<JarId>,
    velocity: [f64; 3],
    calls: &mut Calls,
) -> bool {
    let Some(rec) = state::with_repo(|r| r.by_id(from_jar).cloned()).flatten() else {
        return false;
    };
    if rec.placed() {
        let (Some(door), Some(door_block)) = (rec.door(), rec.door_block()) else {
            return false;
        };
        let Some(dest) = outside_destination(door, door_block, ITEM_WIDTH, false) else {
            return false;
        };
        calls.add(1);
        if crate::worlds::by_key(ctx.server, rec.world()).is_none() {
            warn!("item leaving jar {from_jar}: the jar's outside world is not loaded");
            return false;
        }
        let Some(entry) = claim(id) else {
            return false;
        };
        let stack = entry.stack;
        if !remove_original(ctx, entity, id, calls) {
            return false;
        }
        let velocity = clamp_arrival_velocity(velocity, door, false);
        deliver_drop(ctx.server, rec.world(), dest, stack, Some(velocity), moving, ctx.now);
        debug!("item entity {id} left jar {from_jar}");
        return true;
    }
    // A carried jar: the item lands in the inventory that holds the jar.
    let Some(entry) = claim(id) else {
        return false;
    };
    let stack = entry.stack;
    if !remove_original(ctx, entity, id, calls) {
        return false;
    }
    deliver_to_carrier(ctx.server, &rec, stack, moving, ctx.now);
    debug!("item entity {id} left carried jar {from_jar}");
    true
}

/// `transferFromCarriedJar` item branch (spec03 §B.8): into the carrier's inventory, overflow
/// dropped at the carrier location, no carrier -> `fallbackOutside`.
pub fn deliver_to_carrier(server: &Server, rec: &JarRecord, stack: ItemStack, moving: Option<JarId>, now: u64) {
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
            let rest = insert_into_player(server, pid, stack);
            if moving.is_some() {
                carrier::request_scan(pid, carrier::ScanHint::default());
            }
            rest
        }
        CarrierInv::EnderChest(pid) => {
            let rest = insert_into_ender_chest(server, pid, stack);
            if moving.is_some() {
                carrier::request_scan(pid, carrier::ScanHint::default());
            }
            rest
        }
        CarrierInv::Container { world: w, pos } => {
            let rest = insert_into_container_block(server, &w, pos, stack);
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
        deliver_drop(server, &location.world, location.pos, rest, None, moving, now);
    }
}

fn insert_into_player(server: &Server, pid: PlayerId, stack: ItemStack) -> Option<ItemStack> {
    let Some(player) = server.get_player_by_uuid(state::uuid_from_player_id(pid)) else {
        return Some(stack);
    };
    containers::insert_stack(
        36,
        |s| u8::try_from(s).ok().and_then(|slot| player.get_inventory_item(slot)),
        |s, v| {
            if let Ok(slot) = u8::try_from(s) {
                player.set_inventory_item(slot, v);
            }
        },
        stack,
    )
}

fn insert_into_ender_chest(server: &Server, pid: PlayerId, stack: ItemStack) -> Option<ItemStack> {
    let Some(player) = server.get_player_by_uuid(state::uuid_from_player_id(pid)) else {
        return Some(stack);
    };
    let inv = player.get_ender_chest();
    containers::insert_stack(inv.get_size(), |s| inv.get_item(s), |s, v| inv.set_item(s, v), stack)
}

fn insert_into_container_block(server: &Server, world_name: &str, pos: [i32; 3], stack: ItemStack) -> Option<ItemStack> {
    let Some(world) = crate::worlds::by_key(server, world_name) else {
        return Some(stack);
    };
    if world.get_chunk(pos[0] >> 4, pos[2] >> 4).is_none() {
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
    containers::insert_stack(
        container.get_size(),
        |s| container.get_stack(s),
        |s, v| container.set_stack(s, v),
        stack,
    )
}

/// Drops `stack` at `pos` in `world_name` (exact position, `velocity`), or — when that cannot
/// happen now (world / chunk not loaded) — persists it as `Action::DropItem`. The stack is
/// never discarded. Returns `true` when it was dropped now.
///
/// When the drop produced exactly one entity the new entity is tracked again (5-tick
/// cooldown), so it can pass the next portal it meets.
pub fn deliver_drop(
    server: &Server,
    world_name: &str,
    pos: [f64; 3],
    stack: ItemStack,
    velocity: Option<[f64; 3]>,
    jar: Option<JarId>,
    now: u64,
) -> bool {
    // The persisted fallback is prepared **before** the stack is moved into the barrel: a
    // failure after that point must still not lose it. (Re-serialization is only used for this
    // persisted path; the live path keeps the original components.)
    let blob = items::item_stack_to_blob(&stack);
    let key = items::normalized_item_key(&stack);
    let count = stack.get_count();
    let slot = StdCell::new(Some(stack));
    let outcome = item_drop::drop_stack_ex(
        server,
        world_name,
        pos,
        || slot.take().unwrap_or_else(|| ItemStack::new("minecraft:air", 1)),
        false,
        Some(velocity.unwrap_or([0.0; 3])),
    );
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
            if let ([entity], Some(copy)) = (outcome.entities.as_slice(), outcome.copy)
                && count <= SINGLE_ENTITY_MAX_COUNT
                && count > 0
            {
                track(Tracked {
                    entity: entity.get_id(),
                    world: world_name.to_owned(),
                    item_key: key,
                    count,
                    pos,
                    prev: None,
                    last_poll: None,
                    born: now,
                    cooldown_until: now.saturating_add(TRANSFER_COOLDOWN_TICKS),
                    jar,
                    stack: copy,
                });
            }
            true
        }
        item_drop::DropResult::Failed(reason) => {
            warn!("could not drop a transferred stack at {world_name} {pos:?} ({reason}); queued for later");
            if let Some(j) = jar {
                carrier::note_item_entity(j, world_name, pos, None);
            }
            if blob.count > 0 {
                let _ = deferred::push(world_name, Action::DropItem { pos, item: blob });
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
pub fn insert_into_jar(server: &Server, rec: &JarRecord, stack: ItemStack, moving: Option<JarId>, now: u64) -> bool {
    let Some(d) = interior_door_of(rec) else {
        return false;
    };
    let Some(dest) = inside_destination(&d, None, false) else {
        return false;
    };
    let (remainder, used) = containers::insert_into_attached_hoppers(server, rec, stack);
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
        );
    }
    true
}
