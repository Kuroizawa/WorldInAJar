//! Jar placement handler (`BlockPlaceEvent`, Plan 05 C1, spec03 §A.3 steps 1–15).
//!
//! # Hand state during the event (Plan 05 C1 open question)
//!
//! `pumpkin-core/src/net/java/play/use_item_on.rs` reads `let mut item =
//! inventory.get_stack_in_hand(hand);` (a clone), calls `run_is_block_place(..)` (which fires
//! `BlockPlaceEvent`), and only afterwards does `item.decrement(1)` and
//! `inventory.set_stack_in_hand(hand, after)`. The inventory still holds the unconsumed stack
//! while this handler runs, so the item is read straight from the hands (main hand first, then
//! off hand); no hand memory is needed.

use pumpkin_plugin_api::common::Hand;
use pumpkin_plugin_api::events::{BlockPlaceEvent, EventHandler, EventPriority};
use pumpkin_plugin_api::world::BlockPos;
use pumpkin_plugin_api::{Context, ItemStack, Player, Server, World};
use tracing::debug;
use wiaj_core::assembly::JarAssembly;
use wiaj_core::face::Face;
use wiaj_core::interaction::{footprint_cells, placement_origin};
use wiaj_core::item_codec::JarClass;
use wiaj_core::record::JarRecord;
use wiaj_core::rotation::Rotation;

use crate::interior::palette;
use crate::listener::no_physics_flags;
use crate::text::{self, msg};
use crate::tick::{self, Job};
use crate::{hooks, items, state};

/// Registers the blocking `BlockPlaceEvent` handler for jar placement.
pub fn register_events(context: &Context) -> Result<(), String> {
    context
        .register_event_handler::<BlockPlaceEvent, _>(
            JarPlaceHandler,
            EventPriority::Highest,
            true,
        );
    Ok(())
}

struct JarPlaceHandler;

// UPSTREAM V3 (kept, plan 16 phase 4: `event.wit:295-302`): place event has no hand/item/against
// position
impl EventHandler<BlockPlaceEvent> for JarPlaceHandler {
    async fn handle(&self, server: Server, wiaj_event: pumpkin_plugin_api::events::EventRef<'_, BlockPlaceEvent>) {
        let Ok(event) = wiaj_event.get() else { return };
        let wiaj_out: BlockPlaceEvent = async move {
        // A temporary plugin block (the selftest scratch barrel) is never a jar block; neither are the writes
        // of the cell materialization.
        if crate::interior::materialize::is_writing()
            || crate::drop::is_temp_block([event.block_pos.x, event.block_pos.y, event.block_pos.z])
        {
            return event;
        }
        // Hot path: every block placement on the server lands here. Only glass can be a jar, so
        // everything else returns before any host call.
        let placed_key = event
            .block_placed
            .strip_prefix("minecraft:")
            .unwrap_or(&event.block_placed);
        if placed_key != "glass" {
            if hooks::preview::active() {
                let world_name = crate::worlds::key_of(&event.player.get_world());
                hooks::preview::transport_block(
                    &world_name,
                    [event.block_pos.x, event.block_pos.y, event.block_pos.z],
                );
            }
            return event;
        }
        if event.cancelled {
            return event;
        }
        let event = handle_glass(&server, event).await;
        if event.cancelled {
            // The client already predicted the placement and took one item off its own stack;
            // the host does not correct that for a cancelled event (its stack is unchanged, so it
            // syncs nothing): without this the jar looks gone until the slot is touched.
            resync_hands(&event.player).await;
        }
        event
    }
        .await;
        let _ = wiaj_event.set(wiaj_out);
    }
}

/// Sends the server's content of both hands to the client again (no change on the server).
async fn resync_hands(player: &Player) {
    for hand in [Hand::Right, Hand::Left] {
        let stack = player.get_item_in_hand(hand);
        player.set_item_in_hand(hand, stack).await;
    }
}

async fn handle_glass(server: &Server, mut event: BlockPlaceEvent) -> BlockPlaceEvent {
    let placed_pos = [event.block_pos.x, event.block_pos.y, event.block_pos.z];

    // Step 2 (before step 1's world lookup, which only matters once previews exist): the jar
    // item must be in a hand and its block must be the placed block. Plain glass returns here
    // after at most two hand reads.
    let Some(stack) = find_placed_jar_hand(&event.player).await else {
        if hooks::preview::active() {
            let world_name = crate::worlds::key_of(&event.player.get_world());
            hooks::preview::transport_block(&world_name, placed_pos);
        }
        return event;
    };
    // Plan 12 D: a copy of the jar's item made before the jar was recalled is refused and
    // deleted (the placement is cancelled, so the host does not consume it itself).
    let class = items::classify(&stack).await;
    if let (JarClass::Stale(id), Some(refusal)) = (class, items::placement_refusal(class)) {
        event.cancelled = true;
        remove_stale_from_hands(&event.player, id).await;
        text::send_player(&event.player, refusal);
        return event;
    }
    let world = event.player.get_world();
    let world_name = crate::worlds::key_of(&world);

    // Step 1: preview notification for every block placement (jar or not).
    hooks::preview::transport_block(&world_name, placed_pos);

    // Step 3: decode item assembly.
    let Some(mut assembly) = items::jar_assembly(&stack).await else {
        event.cancelled = true;
        text::send_player(&event.player, msg::INVALID_ASSEMBLY);
        return event;
    };

    // Step 4: item scale (clamped 8..=256).
    let mut scale = items::jar_scale(&stack).await;

    // Step 5: record bound to the item id, if the repository knows it.
    let stored_id = items::jar_id(&stack).await;
    let existing_jar: Option<JarRecord> =
        stored_id.and_then(|id| state::with_repo(|r| r.by_id(id).cloned()).flatten());
    if let Some(id) = stored_id {
        // The plugin saw this jar's item: it is no longer a deletion candidate (Plan 06 D2).
        crate::doomed::saw(id);
    }

    // Step 6: refuse while the jar is reserved by a combination / detachment.
    if let Some(jar) = existing_jar.as_ref()
        && hooks::is_reserved(jar.id())
    {
        event.cancelled = true;
        text::send_player(&event.player, msg::JAR_STILL_BEING_CHANGED);
        return event;
    }

    // Step 7: the record wins over the item's own data (interior frame).
    if let Some(jar) = existing_jar.as_ref() {
        assembly = jar.interior_assembly().clone();
        scale = jar.scale();
    }

    // Step 10 (moved before the footprint, plan 19 §2.3): the side that faces the placing player
    // (outside frame); a carried jar is turned so that its remembered front faces it. Decided
    // here, stored only when the placement succeeds.
    let facing = Face::from_yaw(event.player.get_yaw()).opposite();
    let rotation = placement_rotation_for(existing_jar.as_ref(), facing);
    let Ok(outside_assembly) = rotation.apply_assembly(&assembly) else {
        event.cancelled = true;
        text::send_player(&event.player, msg::INVALID_ASSEMBLY);
        return event;
    };

    // Step 8: placement origin (the placed block becomes the minimal (y, z, x) cell of the
    // outside assembly).
    let origin = placement_origin(&outside_assembly, placed_pos);

    // Step 9: footprint must fit (height, loaded chunks, free of blocks and of other jars), by
    // the turned shape.
    if !can_place_footprint(&world, &world_name, origin, &outside_assembly, placed_pos) {
        event.cancelled = true;
        text::send_player(
            &event.player,
            &msg::not_enough_space(outside_assembly.width(), outside_assembly.height(), outside_assembly.depth()),
        );
        return event;
    }
    let door = facing;

    // Step 11 (stale sweep): step 9 already rejects any footprint that overlaps a placed record
    // (including `placed_pos`), so there is never a stale record at the placed block here.

    // Step 12: repository update; refuse when the repository is poisoned.
    if state::with_repo(|r| r.is_poisoned()).unwrap_or(true) {
        event.cancelled = true;
        text::send_player(&event.player, msg::STORAGE_UNAVAILABLE);
        return event;
    }
    let item_name = items::effective_custom_name(&stack, &assembly).await;
    let player_id = state::player_id_from_uuid(event.player.get_id());

    let placed_jar = match existing_jar {
        Some(ref jar) if !jar.placed() => {
            let Ok(moved) = jar.moved_to(&world_name, origin[0], origin[1], origin[2], rotation)
            else {
                event.cancelled = true;
                text::send_player(&event.player, msg::STORAGE_UNAVAILABLE);
                return event;
            };
            state::with_repo(|r| {
                r.put(moved.clone());
                sync_name(r, &moved, item_name.as_deref());
            });
            moved
        }
        _ => {
            // Blank jar, unknown id, or a creative-mode copy of an already placed jar: a new
            // jar with the same shape and scale (spec03 §A.3 step 12).
            let new_id = state::random_jar_id();
            let created = state::with_repo(|r| {
                let rec = r.create(
                    new_id,
                    Some(player_id),
                    world_name.as_str(),
                    origin[0],
                    origin[1],
                    origin[2],
                    door,
                    scale,
                    &assembly,
                )?;
                sync_name(r, &rec, item_name.as_deref());
                Ok::<_, wiaj_core::error::CoreError>(rec)
            });
            match created {
                Some(Ok(rec)) => rec,
                _ => {
                    event.cancelled = true;
                    text::send_player(&event.player, msg::STORAGE_UNAVAILABLE);
                    return event;
                }
            }
        }
    };

    // Step 13: glass footprint (no physics). The block the player placed is written by the host
    // right after this uncancelled event, so it is skipped; `IntegrityJar` verifies next tick.
    place_footprint(&world, &world_name, &placed_jar, Some(placed_pos)).await;
    tick::run_later(1, Job::IntegrityJar(placed_jar.id()));

    // Step 14: the interior is generator-built (no async build): run the callback hooks now.
    hooks::preview::invalidate(placed_jar.id());
    hooks::preview::refresh(placed_jar.id());
    hooks::spectator::placed(server, placed_jar.id()).await;
    // A placed jar has no carrier any more (spec03 §B.12 anchor table, plan 07 C1).
    crate::carrier::note_placed(placed_jar.id());

    // Step 15: confirmation (event stays uncancelled so the host places the block).
    text::send_player(&event.player, msg::JAR_PLACED);
    debug!(
        "jar {} placed in {world_name} at {origin:?} facing={} rotation={} front={:?}",
        placed_jar.id(),
        door.name(),
        placed_jar.rotation(),
        placed_jar.front()
    );
    event
}

/// Anvil-name adaptation (spec03 §A.22): an item name different from the stored name replaces
/// it. A default-named item never clears a stored name (it may simply be a stale copy).
fn sync_name(
    repo: &mut wiaj_core::repo::JarRepository,
    record: &JarRecord,
    item_name: Option<&str>,
) {
    if let Some(name) = item_name
        && record.name() != Some(name)
    {
        repo.rename(record.id(), Some(name));
    }
}

/// Deletes every stale copy of jar `jar` from the two hands.
async fn remove_stale_from_hands(player: &Player, jar: wiaj_core::ids::JarId) {
    for hand in [Hand::Right, Hand::Left] {
        if let Some(stack) = player.get_item_in_hand(hand)
            && items::classify(&stack).await == JarClass::Stale(jar)
        {
            player.set_item_in_hand(hand, None).await;
        }
    }
}

/// Main hand first, then off hand: the first stack that is a jar whose item is glass.
async fn find_placed_jar_hand(player: &Player) -> Option<ItemStack> {
    for hand in [Hand::Right, Hand::Left] {
        if let Some(stack) = player.get_item_in_hand(hand)
            && items::normalized_item_key(&stack).await == "glass"
            && items::is_jar(&stack).await
        {
            return Some(stack);
        }
    }
    None
}

/// `canPlaceFootprint` (spec03 §A.3 step 9) with R3: unloaded footprint chunks mean no space.
fn can_place_footprint(
    world: &World,
    world_name: &str,
    origin: [i32; 3],
    assembly: &JarAssembly,
    placed_pos: [i32; 3],
) -> bool {
    let min_y = world.get_min_y();
    let max_y = world.get_max_y();
    let cells: Vec<[i32; 3]> = footprint_cells(origin, assembly).collect();
    if cells.iter().any(|p| p[1] < min_y || p[1] >= max_y) {
        return false;
    }
    let overlaps_jar = state::with_repo(|r| {
        cells
            .iter()
            .any(|p| r.placed_at(world_name, p[0], p[1], p[2]).is_some())
    })
    .unwrap_or(true);
    if overlaps_jar {
        return false;
    }
    let mut last_chunk: Option<(i32, i32)> = None;
    for pos in &cells {
        let chunk = (pos[0] >> 4, pos[2] >> 4);
        if last_chunk != Some(chunk) {
            if !world.is_chunk_loaded(chunk.0, chunk.1) {
                return false;
            }
            last_chunk = Some(chunk);
        }
        if *pos != placed_pos {
            let id = world.get_block_state_id(BlockPos {
                x: pos[0],
                y: pos[1],
                z: pos[2],
            });
            if !palette::is_air(id) {
                return false;
            }
        }
    }
    true
}

/// Plan 19 §2.3: the rotation a placement gives the jar the item names (`existing`), for a
/// player facing side `facing` (outside frame): a carried known jar turns its front to the
/// placer (`jar.rotate-on-place`); a new record (blank item, unknown id, creative copy of a
/// placed jar) is unturned and gets its portal toward the placer.
#[must_use]
pub fn placement_rotation_for(existing: Option<&JarRecord>, facing: Face) -> Rotation {
    match existing {
        Some(jar) if !jar.placed() => wiaj_core::interaction::placement_rotation(
            jar.rotation(),
            jar.front(),
            facing,
            state::config().jar.rotate_on_place,
        ),
        _ => Rotation::IDENTITY,
    }
}

/// `placeFootprint(jar, GLASS)` (spec03 §A.3 step 13).
async fn place_footprint(world: &World, world_name: &str, jar: &JarRecord, skip: Option<[i32; 3]>) {
    let glass = palette::glass_state_id();
    for pos in footprint_cells(jar.outside_origin(), jar.outside_assembly()) {
        if Some(pos) != skip
            && let Some(id) = glass
            && world.is_chunk_loaded(pos[0] >> 4, pos[2] >> 4)
        {
            world.set_block_state(
                BlockPos {
                    x: pos[0],
                    y: pos[1],
                    z: pos[2],
                },
                id,
                no_physics_flags(),
            ).await;
        }
        hooks::preview::transport_block(world_name, pos);
    }
}
