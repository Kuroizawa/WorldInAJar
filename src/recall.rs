//! Recall (`retrieve(player, jarId)`, plan 12 D, spec02 §5.7): put the jar item into the
//! recalling player's inventory, wherever the jar was.
//!
//! The rule that shapes everything here: **recovery, never duplication, and a jar is never
//! lost.** Java removed every copy it could enumerate and then gave a new item, which left a
//! second item behind whenever a copy sat somewhere it could not look (an unloaded chunk, an
//! offline player's inventory, a shulker box). Here
//!
//! 1. every precondition and the free inventory slot are checked **before** anything changes;
//! 2. the copies the plugin can reach are removed (online players, the container block or item
//!    entity named by the location index; unloaded places through the deferred queue, D12);
//! 3. the jar's **item epoch** is raised, which turns every copy the plugin could not reach into
//!    a *stale* item (`items::classify`): it is deleted on sight wherever the plugin meets it
//!    and can never be placed or used;
//! 4. the new item (carrying the new epoch) is written into the slot found in step 1. Steps 3
//!    and 4 make no fallible host call in between; when the slot does not hold the item
//!    afterwards the jar is queued as a deferred drop at the player's position.

use pumpkin_plugin_api::block_entity::ContainerBlockEntity;
use pumpkin_plugin_api::world::BlockPos;
use pumpkin_plugin_api::{EntityType, Inventory, ItemStack, Player, Server, World};
use tracing::{debug, info, warn};
use wiaj_core::carrier_index::Holder;
use wiaj_core::deferred::Action;
use wiaj_core::ids::{JarId, PlayerId};
use wiaj_core::interaction::footprint_cells;
use wiaj_core::item_codec::{self, JarClass};
use wiaj_core::record::JarRecord;

use crate::interior::world;
use crate::text::{self, msg};
use crate::{carrier, deferred, doomed, hooks, items, listener, lore, state};

/// Player inventory slots read: storage `0..36`, armor `36..40`, off hand `40`.
const PLAYER_SLOTS: u8 = 41;
/// Storage slots (`0..36`): the only ones a new item is put into when the player has no copy.
const STORAGE_SLOTS: u8 = 36;
/// How often a deferred container removal looks for the block entity before it gives up.
const DEFERRED_MAX_ATTEMPTS: u32 = 5;

/// Why a recall was refused (each maps to one message; nothing was changed).
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum Refusal {
    /// The record is gone.
    JarGone,
    /// The player is not (any more) the last holder.
    NotHolder,
    /// The interior world or the jar is busy (combination in progress).
    NotReady,
    /// The repository is poisoned: records cannot be persisted.
    StorageUnavailable,
    /// No free inventory slot and no copy of the jar to replace.
    InventoryFull,
}

impl Refusal {
    /// The verbatim message (spec02 §5.8; the inventory message is plan 02's).
    #[must_use]
    pub const fn message(self) -> &'static str {
        match self {
            Self::JarGone => msg::BACK_JAR_GONE,
            Self::NotHolder => msg::BACK_NOT_HOLDER,
            Self::NotReady => msg::JAR_NOT_READY,
            Self::StorageUnavailable => msg::STORAGE_UNAVAILABLE,
            Self::InventoryFull => msg::INVENTORY_FULL,
        }
    }
}

/// What the recall of one jar did (for the log line and the selftest).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Report {
    /// Copies deleted right now (inventories, ender chests, containers, item entities).
    pub removed_now: u32,
    /// Copies in unloaded chunks queued for deletion (deferred actions).
    pub removed_deferred: u32,
    /// The jar was a placed one (its glass was taken down).
    pub was_placed: bool,
    /// The jar went to the deferred drop queue because the slot did not hold the item.
    pub dropped_deferred: bool,
    /// The epoch after the recall.
    pub epoch: u32,
}

/// `retrieve(player, jarId)` (spec02 §5.7). Validation first, in the Java order; the free slot is
/// checked before any copy is removed. On `Ok` the message was sent.
pub async fn retrieve(server: &Server, player: &Player, jar_id: JarId) -> Result<Report, Refusal> {
    let pid = state::player_id_from_uuid(player.get_id());

    // 1. The jar exists.
    let Some(rec) = state::with_repo(|r| r.by_id(jar_id).cloned()).flatten() else {
        return Err(Refusal::JarGone);
    };
    // 2. The player is still its last holder.
    if state::with_repo(|r| r.last_holder(jar_id)).flatten() != Some(pid) {
        return Err(Refusal::NotHolder);
    }
    // 3. The interior is ready and no combination holds the jar (Java: `interiors.isReady`).
    if !world::ready() || hooks::is_reserved(jar_id) {
        return Err(Refusal::NotReady);
    }
    // Records must be persistable (R9): the placed branch changes the record.
    if state::with_repo(|r| r.is_poisoned()).unwrap_or(true) {
        return Err(Refusal::StorageUnavailable);
    }
    // 4. A slot for the new item, found before anything is removed.
    let Some(slot) = find_slot(player, jar_id).await else {
        return Err(Refusal::InventoryFull);
    };

    let next_epoch = rec.epoch().saturating_add(1);
    let mut report = Report {
        was_placed: rec.placed(),
        ..Report::default()
    };

    // 5. Remove the copies that can be reached.
    if rec.placed() {
        // Java branch A: the record becomes "carried" and the glass comes down. Occupants stay
        // inside. No item exists for a placed jar, so there is nothing to search for.
        let Ok(carried) = rec.picked_up() else {
            return Err(Refusal::StorageUnavailable);
        };
        state::with_repo(|r| r.put(carried));
        hooks::preview::seal(jar_id);
        clear_footprint(server, &rec).await;
    } else {
        // Java branch B. The copies of the recalling player first (every slot but the target),
        // then the other online players, then what the location index names.
        report.removed_now = report
            .removed_now
            .saturating_add(remove_from_player(player, jar_id, Some(slot)).await);
        report.removed_now = report
            .removed_now
            .saturating_add(remove_from_other_players(server, pid, jar_id).await);
        let (now, later) = remove_indexed_copy(server, jar_id, next_epoch).await;
        report.removed_now = report.removed_now.saturating_add(now);
        report.removed_deferred = later;
    }

    // 6. Epoch bump + give, with no fallible host call in between (the record read for the item
    // is local state). Every copy that was not found is stale from here on.
    let bumped = state::with_repo(|r| r.bump_epoch(jar_id)).flatten();
    report.epoch = bumped.unwrap_or(rec.epoch());
    let names = lore::visible_occupant_names(server, jar_id);
    let name = state::with_repo(|r| r.name(jar_id).map(str::to_owned)).flatten();
    let assembly = rec.interior_assembly().clone();
    let scale = rec.scale();
    let make = || items::make_jar(Some(jar_id), &assembly, scale, &names, name.as_deref());
    player.set_inventory_item(slot, Some(make().await)).await;
    let given = match player.get_inventory_item(slot) {
        Some(s) => items::classify(&s).await == JarClass::Fresh(jar_id),
        None => false,
    };
    if !given {
        // Never lose the jar: the player's position is where the item will appear.
        report.dropped_deferred = true;
        defer_drop(player, jar_id, make().await).await;
    }

    // The bump must survive a crash: after a restart with the old epoch the older copies would
    // be valid again. (A recall is rare, a file write is fine here.)
    crate::storage::force_save_repo();
    if report.removed_deferred > 0 {
        crate::storage::force_save_deferred();
    }

    // 7. Bookkeeping and the message.
    let now = state::current_tick();
    state::with_repo(|r| r.record_sighting(jar_id, Holder::Player(pid), now));
    doomed::saw(jar_id);
    lore::request_refresh(jar_id);
    text::send_player(player, &msg::back_retrieved(name.as_deref()));
    info!(
        "jar {jar_id} recalled by {}: epoch {}, {} stale copy/copies removed now, {} queued{}{}",
        player.get_name(),
        report.epoch,
        report.removed_now,
        report.removed_deferred,
        if report.was_placed { ", glass taken down" } else { "" },
        if report.dropped_deferred { ", item queued as a deferred drop" } else { "" },
    );
    Ok(report)
}

// ---------------------------------------------------------------------------------------------
// Finding the slot
// ---------------------------------------------------------------------------------------------

/// The slot the new item goes into: the slot of the player's own copy of the jar when they hold
/// one (the new item replaces it, so there is never a moment with two valid items and a full
/// inventory can still recall), otherwise the first empty storage slot.
async fn find_slot(player: &Player, jar: JarId) -> Option<u8> {
    let mut first_empty: Option<u8> = None;
    let mut own: Option<u8> = None;
    for slot in 0..PLAYER_SLOTS {
        let stack = player.get_inventory_item(slot);
        if items::is_empty_stack(stack.as_ref()).await {
            if first_empty.is_none() && slot < STORAGE_SLOTS {
                first_empty = Some(slot);
            }
            continue;
        }
        if let Some(s) = stack.as_ref()
            && items::stored_jar_id(s).await == Some(jar)
            && own.is_none()
        {
            own = Some(slot);
        }
    }
    own.or(first_empty)
}

// ---------------------------------------------------------------------------------------------
// Removing copies
// ---------------------------------------------------------------------------------------------

/// Deletes every stack of `jar` (any epoch) from `player`'s inventory (all `0..41` slots except
/// `keep`, the slot the new item replaces) and from their ender chest. Returns the number removed.
async fn remove_from_player(player: &Player, jar: JarId, keep: Option<u8>) -> u32 {
    let mut removed = 0u32;
    for slot in 0..PLAYER_SLOTS {
        if Some(slot) == keep {
            continue;
        }
        if let Some(stack) = player.get_inventory_item(slot)
            && items::stored_jar_id(&stack).await == Some(jar)
        {
            player.set_inventory_item(slot, None).await;
            removed = removed.saturating_add(1);
        }
    }
    removed.saturating_add(strip_inventory(&player.get_ender_chest(), jar, None).await)
}

/// Every other online player whose inventory or ender chest may hold glass (one cheap call each
/// before the slots are read).
async fn remove_from_other_players(server: &Server, recalling: PlayerId, jar: JarId) -> u32 {
    let material = item_codec::JAR_MATERIAL
        .strip_prefix("minecraft:")
        .unwrap_or(item_codec::JAR_MATERIAL);
    let mut removed = 0u32;
    for p in server.get_all_players() {
        if state::player_id_from_uuid(p.get_id()) == recalling {
            continue;
        }
        // `contains_item` covers the storage; armor and the off hand are probed separately.
        let in_inventory = p.get_inventory().as_inventory().contains_item(material)
            || (STORAGE_SLOTS..PLAYER_SLOTS).any(|slot| p.get_inventory_item(slot).is_some());
        let in_ender = p.get_ender_chest().contains_item(material);
        if in_inventory {
            removed = removed.saturating_add(remove_from_player_inventory_only(&p, jar).await);
        }
        if in_ender {
            removed = removed.saturating_add(strip_inventory(&p.get_ender_chest(), jar, None).await);
        }
    }
    removed
}

async fn remove_from_player_inventory_only(player: &Player, jar: JarId) -> u32 {
    let mut removed = 0u32;
    for slot in 0..PLAYER_SLOTS {
        if let Some(stack) = player.get_inventory_item(slot)
            && items::stored_jar_id(&stack).await == Some(jar)
        {
            player.set_inventory_item(slot, None).await;
            removed = removed.saturating_add(1);
        }
    }
    if removed > 0 {
        debug!("jar {jar}: {removed} copy/copies removed from {}", player.get_name());
    }
    removed
}

/// Deletes the stacks of `jar` from a plain inventory (ender chest). With `below`, only items
/// whose epoch is lower.
async fn strip_inventory(inv: &Inventory, jar: JarId, below: Option<u32>) -> u32 {
    let mut removed = 0u32;
    for slot in 0..inv.get_size() {
        let Some(stack) = inv.get_item(slot) else {
            continue;
        };
        if matches_removal(&stack, jar, below).await {
            inv.set_item(slot, None).await;
            removed = removed.saturating_add(1);
        }
    }
    removed
}

/// Deletes the stacks of `jar` from a container block entity (same filter).
pub async fn strip_container(container: &ContainerBlockEntity, jar: JarId, below: Option<u32>) -> u32 {
    let mut removed = 0u32;
    for slot in 0..container.get_size() {
        let Some(stack) = container.get_stack(slot) else {
            continue;
        };
        if matches_removal(&stack, jar, below).await {
            container.set_stack(slot, None).await;
            removed = removed.saturating_add(1);
        }
    }
    removed
}

async fn matches_removal(stack: &ItemStack, jar: JarId, below: Option<u32>) -> bool {
    if items::stored_jar_id(stack).await != Some(jar) {
        return false;
    }
    match below {
        Some(b) => items::item_epoch(stack).await < b,
        None => true,
    }
}

/// The copy the location index names (a container block or a dropped item entity). Loaded:
/// removed now. Not loaded: a deferred action (D12). Returns `(removed now, queued)`.
async fn remove_indexed_copy(server: &Server, jar: JarId, next_epoch: u32) -> (u32, u32) {
    let Some(sighting) = state::with_repo(|r| r.sighting(jar).cloned()).flatten() else {
        return (0, 0);
    };
    match sighting.holder {
        Holder::Container { world: world_name, pos } => {
            let loaded = crate::worlds::by_key(server, &world_name)
                .filter(|w| w.is_chunk_loaded(pos[0] >> 4, pos[2] >> 4));
            match loaded {
                Some(w) => {
                    let container = w
                        .get_block_entity(BlockPos {
                            x: pos[0],
                            y: pos[1],
                            z: pos[2],
                        })
                        .and_then(deferred::extract_container);
                    (
                        match container {
                            Some(c) => strip_container(&c, jar, None).await,
                            None => 0,
                        },
                        0,
                    )
                }
                None => {
                    deferred::push(
                        &world_name,
                        Action::RemoveItemWithJarId {
                            pos,
                            jar,
                            below_epoch: next_epoch,
                        },
                    );
                    (0, 1)
                }
            }
        }
        Holder::ItemEntity {
            world: world_name,
            pos,
            entity: Some(uuid),
        } => {
            let loaded = crate::worlds::by_key(server, &world_name)
                .filter(|w| w.is_chunk_loaded(floor_chunk(pos[0]), floor_chunk(pos[2])));
            match loaded {
                // No item entity under this uuid any more (something the plugin did not see
                // replaced it): the area search, as for a drop whose entity was never found.
                Some(w) if remove_item_entity(&w, uuid) => (1, 0),
                Some(w) => (remove_jar_items_near(&w, pos, jar).await, 0),
                None => {
                    deferred::push(
                        &world_name,
                        Action::RemoveItemEntity {
                            pos,
                            uuid: format!("{uuid:032x}"),
                        },
                    );
                    (0, 1)
                }
            }
        }
        // UPSTREAM I2 (replaced, plan 16 phase 4): a dropped item whose entity uuid is unknown (a
        // player threw it: item events carry no entity, I3) is found by its stack among the item
        // entities around its last position. Not loaded: the epoch bump makes it stale, and a stale
        // copy is deleted on sight. Players, ender chests and "unknown" were handled above.
        Holder::ItemEntity {
            world: world_name,
            pos,
            entity: None,
        } => {
            let loaded = crate::worlds::by_key(server, &world_name)
                .filter(|w| w.is_chunk_loaded(floor_chunk(pos[0]), floor_chunk(pos[2])));
            match loaded {
                Some(w) => (remove_jar_items_near(&w, pos, jar).await, 0),
                None => (0, 0),
            }
        }
        Holder::Player(_)
        | Holder::EnderChest(_)
        | Holder::Unknown => (0, 0),
    }
}

fn floor_chunk(v: f64) -> i32 {
    if !v.is_finite() {
        return 0;
    }
    let f = v.floor().clamp(f64::from(i32::MIN), f64::from(i32::MAX));
    #[allow(clippy::cast_possible_truncation)]
    {
        (f as i32) >> 4
    }
}

/// Half extent (blocks) of the box searched around a dropped jar's last known position.
const ITEM_SEARCH_HALF: f64 = 4.0;

/// Removes every item entity within [`ITEM_SEARCH_HALF`] of `pos` whose stack is a copy of `jar`
/// (native `get-entities-in-box` + `get-item-stack`). Returns how many were removed.
async fn remove_jar_items_near(world: &World, pos: [f64; 3], jar: JarId) -> u32 {
    let h = ITEM_SEARCH_HALF;
    let mut removed = 0u32;
    for e in world.get_entities_in_box((pos[0] - h, pos[1] - h, pos[2] - h), (pos[0] + h, pos[1] + h, pos[2] + h)) {
        if !matches!(e.get_type(), EntityType::Item) {
            continue;
        }
        let Some(stack) = e.get_item_stack() else {
            continue;
        };
        if matches_removal(&stack, jar, None).await {
            e.remove();
            removed = removed.saturating_add(1);
        }
    }
    removed
}

// UPSTREAM E7 (replaced, plan 16 phase 4): native `world.get-entity-by-uuid`.
/// Removes the item entity with `uuid` from a world whose chunk is loaded. Only an entity of the
/// item type is touched.
pub fn remove_item_entity(world: &World, uuid: u128) -> bool {
    match world.get_entity_by_uuid(state::wit_uuid(uuid)) {
        Some(e) if matches!(e.get_type(), EntityType::Item) => {
            debug!("item entity {uuid:032x} removed at {:?}", e.get_position());
            e.remove();
            true
        }
        _ => false,
    }
}

// ---------------------------------------------------------------------------------------------
// Deferred actions (called by `deferred::apply_entry`)
// ---------------------------------------------------------------------------------------------

/// Outcome of a deferred removal attempt.
pub enum DeferredRemoval {
    /// Done (something was removed or nothing was there to remove).
    Done,
    /// The target is not there yet; look again.
    Retry,
    /// Give up (the target no longer exists).
    GiveUp(String),
}

/// `Action::RemoveItemWithJarId`: the chunk is loaded now.
pub async fn apply_remove_item(world: &World, pos: [i32; 3], jar: JarId, below_epoch: u32, attempts: u32) -> DeferredRemoval {
    let container = world
        .get_block_entity(BlockPos {
            x: pos[0],
            y: pos[1],
            z: pos[2],
        })
        .and_then(deferred::extract_container);
    match container {
        Some(c) => {
            let n = strip_container(&c, jar, Some(below_epoch)).await;
            if n > 0 {
                info!("jar {jar}: {n} stale copy/copies removed from the container at {pos:?} (deferred)");
            }
            DeferredRemoval::Done
        }
        None if attempts < DEFERRED_MAX_ATTEMPTS => DeferredRemoval::Retry,
        None => DeferredRemoval::GiveUp(format!("no container at {pos:?} any more")),
    }
}

/// `Action::RemoveItemEntity`: the chunk is loaded now.
pub fn apply_remove_entity(world: &World, uuid_hex: &str, attempts: u32) -> DeferredRemoval {
    let Ok(uuid) = u128::from_str_radix(uuid_hex, 16) else {
        return DeferredRemoval::GiveUp(format!("invalid entity uuid '{uuid_hex}'"));
    };
    if remove_item_entity(world, uuid) {
        return DeferredRemoval::Done;
    }
    if attempts < 3 {
        DeferredRemoval::Retry
    } else {
        DeferredRemoval::GiveUp(format!("item entity {uuid_hex} is gone (picked up or despawned)"))
    }
}

// ---------------------------------------------------------------------------------------------
// Placed jars, failure fallback
// ---------------------------------------------------------------------------------------------

/// `clearFootprint(jar)` (spec02 §5.7 A.4) with the Java orphan-glass case fixed: glass in a loaded
/// chunk is replaced by air now, glass in an unloaded chunk (or in a world that is not loaded)
/// by a deferred `ClearBlocksIf { only_if: glass }`. Non-glass blocks are never touched.
async fn clear_footprint(server: &Server, rec: &JarRecord) {
    let cells = footprint_cells(rec.outside_origin(), rec.outside_assembly());
    match crate::worlds::by_key(server, rec.world()) {
        Some(w) => listener::break_::clear_glass_positions(&w, rec.world(), cells).await,
        None => {
            let mut by_chunk: std::collections::BTreeMap<(i32, i32), Vec<[i32; 3]>> =
                std::collections::BTreeMap::new();
            for pos in cells {
                by_chunk.entry((pos[0] >> 4, pos[2] >> 4)).or_default().push(pos);
            }
            for (_, positions) in by_chunk {
                deferred::push(
                    rec.world(),
                    Action::ClearBlocksIf {
                        positions,
                        only_if: "minecraft:glass".to_owned(),
                    },
                );
            }
            warn!(
                "jar {}: the outside world '{}' is not loaded; its glass is removed when it loads",
                rec.id(),
                rec.world()
            );
        }
    }
}

/// The new item could not be put into the inventory: the jar appears at the player's position as
/// soon as that chunk is processed (a persisted `DropItem`), so it is never lost.
async fn defer_drop(player: &Player, jar: JarId, stack: ItemStack) {
    let p = player.get_position();
    let world_name = crate::worlds::key_of(&player.get_world());
    let pos = [p.0, p.1, p.2];
    let blob = items::item_stack_to_blob(&stack).await;
    deferred::push(&world_name, Action::DropItem { pos, item: blob, velocity: None });
    carrier::note_item_entity(jar, &world_name, pos, None);
    crate::storage::force_save_deferred();
    warn!("jar {jar}: could not be put into the inventory of {}; queued as a drop at {pos:?}", player.get_name());
}

// ---------------------------------------------------------------------------------------------
// Stale items met in windows
// ---------------------------------------------------------------------------------------------

/// A player clicked (or is carrying) a stale jar item while a container window was open: the
/// container in front of them is swept for stale copies of `jar` (one ray trace, one container).
pub async fn purge_open_container(player: &Player, jar: JarId) {
    let Some(hit) = player.ray_trace_block(6.0, false) else {
        return;
    };
    let world = player.get_world();
    let Some(container) = world
        .get_block_entity(BlockPos {
            x: hit.pos.x,
            y: hit.pos.y,
            z: hit.pos.z,
        })
        .and_then(deferred::extract_container)
    else {
        return;
    };
    let record = state::with_repo(|r| r.epoch(jar)).flatten();
    let n = strip_container(&container, jar, record).await;
    if n > 0 {
        info!("jar {jar}: {n} stale copy/copies removed from the container the player had open");
    }
}
