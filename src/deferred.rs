//! Deferred-action queue runtime: periodic view-distance probing and budgeted action application
//! (Plan 04 E2–E5).

use std::collections::HashMap;

use pumpkin_plugin_api::block_entity::{BlockEntityType, ContainerBlockEntity};
use pumpkin_plugin_api::data_components::DataComponent;
use pumpkin_plugin_api::item_stack::{DataComponentValue, ItemStack};
use pumpkin_plugin_api::world::{BlockFlags, BlockPos, World};
use pumpkin_plugin_api::{EntityType, Server};
use tracing::{debug, info, warn};
use wiaj_core::deferred::{Action, Entry, ItemBlob, patch_nbt_xyz};
use wiaj_core::snapshot::AIR_STATE;

use crate::interior::palette;
use crate::state;
use crate::tick::{self, Budget};

/// Probe cadence in server ticks (Plan 04 E2).
const PROBE_INTERVAL_TICKS: u64 = 10;
/// Duration (in ticks) to cache `server.get_view_distance()` (Plan 04 E2).
const VIEW_DISTANCE_CACHE_TICKS: u64 = 200;
/// Maximum `world.is_chunk_loaded` probes per probe run (Plan 04 E2).
const MAX_PROBES_PER_RUN: usize = 64;
/// Maximum deferred actions applied in a single server tick (Plan 04 E2).
const MAX_ACTIONS_PER_TICK: usize = 256;
/// Maximum retry attempts for `InsertItem` before moving to the `"stuck"` recovery list (Plan 04 E3).
const MAX_INSERT_ITEM_ATTEMPTS: u32 = 600;

/// Cheapest visible write flags that still notify clients without running physics or placement
/// callbacks (Plan 04 E3).
fn cheap_visible_flags() -> BlockFlags {
    BlockFlags::NOTIFY_LISTENERS | BlockFlags::SKIP_BLOCK_ADDED_CALLBACK
}

/// Outcome of attempting to apply a single deferred action on a loaded chunk (Plan 04 E3).
enum ApplyOutcome {
    Applied,
    Retry,
    Stuck(String),
    Drop(String),
}

/// Appends `action` for `world` to the persistent deferred-action queue, returning its id.
pub fn push(world: &str, action: Action) -> u64 {
    let tick_epoch = state::current_tick();
    state::with_deferred(|d| d.queue.push_at(world, tick_epoch, action)).unwrap_or(0)
}

/// Returns whether `(cx, cz)` in `world` has any pending deferred actions (O(log n)).
#[must_use]
pub fn has_pending(world: &str, cx: i32, cz: i32) -> bool {
    state::with_deferred(|d| d.queue.has_pending(world, cx, cz)).unwrap_or(false)
}

/// Whether a `SetBlockEntity` for exactly block `pos` is pending in `world` (cell materialization
/// does not queue a block entity that compose already queued).
#[must_use]
pub fn has_set_block_entity_at(world: &str, pos: [i32; 3]) -> bool {
    state::with_deferred(|d| d.queue.has_set_block_entity_at(world, pos)).unwrap_or(false)
}

/// Removes a pending entry by its unique id (used by selftest cleanup).
pub fn remove_by_id(id: u64) -> bool {
    state::with_deferred(|d| d.queue.remove_by_id(id)).unwrap_or(false)
}

/// Returns the total number of pending actions across all worlds.
#[allow(dead_code)]
#[must_use]
pub fn len() -> usize {
    state::with_deferred(|d| d.queue.len()).unwrap_or(0)
}

/// Returns the number of chunk probes performed on the most recent probe run.
#[allow(dead_code)]
#[must_use]
pub fn last_probe_count() -> u32 {
    state::with_deferred(|d| d.last_probe_count).unwrap_or(0)
}

// UPSTREAM C2 (replaced, plan 16 phase 4): world.is-chunk-loaded, no chunk resource per probe
/// Tick phase (every 10 ticks): probes pending chunks within player view distance and applies
/// loaded chunks' deferred actions under the shared tick budget (Plan 04 E2).
pub async fn tick_probe(server: &Server, budget: &mut Budget) {
    let now = state::current_tick();
    if !now.is_multiple_of(PROBE_INTERVAL_TICKS) {
        return;
    }
    let _ = probe_now(server, budget).await;
}

// UPSTREAM C1/C4 (replaced, plan 16 phase 4): world.set-chunk-force-loaded + is-chunk-generated.
// An action for an unloaded chunk no longer waits for a player when it only touches blocks, block
// entities or drops a stack: the chunk is force-loaded, the actions run, the ticket is released.
// Mob spawns and entity removals still wait for a player (see `Action::needs_player_nearby`).
/// Executes one deferred-action probe pass immediately and returns the number of chunk probes made.
///
/// Guarantees zero host calls and zero allocations when the queue is empty and no force ticket is
/// held.
pub async fn probe_now(server: &Server, budget: &mut Budget) -> u32 {
    let is_idle = state::with_deferred(|d| {
        if d.queue.is_empty() && d.queue.forced_is_empty() {
            d.last_probe_count = 0;
            true
        } else {
            false
        }
    })
    .unwrap_or(true);
    if is_idle {
        return 0;
    }

    let now = state::current_tick();
    let mut worlds_cache: HashMap<String, Option<World>> = HashMap::new();
    let mut actions_applied: usize = 0;

    // 1. The force tickets held: apply what their chunks can take, then release them.
    settle_tickets(server, &mut worlds_cache, now, budget, &mut actions_applied).await;

    let players = tick::cached_players(server);
    let view_distance = if players.is_empty() { 0 } else { cached_view_distance(server, now) };
    let vd = i64::from(view_distance);

    // Group online player chunk coordinates by world name.
    let mut players_by_world: HashMap<String, Vec<(i32, i32)>> = HashMap::new();
    for snap in &players {
        if let (Some(bx), Some(bz)) = (floor_to_i32(snap.pos[0]), floor_to_i32(snap.pos[2])) {
            players_by_world
                .entry(snap.world_name.clone())
                .or_default()
                .push((bx >> 4, bz >> 4));
        }
    }
    let near_player = |world_name: &str, cx: i32, cz: i32| {
        players_by_world.get(world_name).is_some_and(|chunks| {
            chunks.iter().any(|&(pcx, pcz)| {
                let dx = (i64::from(cx) - i64::from(pcx)).abs();
                let dz = (i64::from(cz) - i64::from(pcz)).abs();
                dx.max(dz) <= vd
            })
        })
    };

    // 2. Pending chunks within a player's view distance (every action), and the others (actions a
    //    force ticket can serve).
    let (candidates, far, start_cursor) = state::with_deferred(|d| {
        let mut near: Vec<(String, i32, i32)> = Vec::new();
        let mut far: Vec<(String, i32, i32)> = Vec::new();
        for world_name in d.queue.pending_worlds() {
            for (cx, cz) in d.queue.pending_chunks(&world_name) {
                if near_player(&world_name, cx, cz) {
                    near.push((world_name.clone(), cx, cz));
                } else if d.queue.has_ticket_work(&world_name, cx, cz) {
                    let key = (world_name.clone(), cx, cz);
                    let waiting = d.ticket_taken.contains_key(&key)
                        || d.ticket_retry_after.get(&key).is_some_and(|&t| now < t);
                    if !waiting {
                        far.push(key);
                    }
                }
            }
        }
        (near, far, d.probe_cursor)
    })
    .unwrap_or_default();

    let mut probes: usize = 0;
    if !candidates.is_empty() {
        let total = candidates.len();
        let start = start_cursor % total;
        let probe_limit = total.min(MAX_PROBES_PER_RUN);

        for offset in 0..probe_limit {
            if actions_applied >= MAX_ACTIONS_PER_TICK || !budget.time_left() {
                break;
            }
            let idx = (start + offset) % total;
            let Some((world_name, cx, cz)) = candidates.get(idx) else {
                break;
            };
            let (cx, cz) = (*cx, *cz);
            let Some(world) = world_cached(server, &mut worlds_cache, world_name) else {
                continue;
            };

            // A chunk of a jar cell that is not materialized yet holds air where the block entities
            // belong: its actions wait (no probe needed).
            if crate::interior::materialize::blocks_deferred(world_name, cx, cz) {
                continue;
            }

            probes = probes.saturating_add(1);
            if !world.is_chunk_loaded(cx, cz) {
                continue;
            }
            // Chunk is loaded: apply in push order under budget (E4).
            apply_chunk(server, world_name, world, cx, cz, false, budget, &mut actions_applied)
                .await;
        }

        let probes_u32 = u32::try_from(probes).unwrap_or(u32::MAX);
        let next_cursor = (start + probes) % total;
        state::with_deferred(|d| {
            d.probe_cursor = next_cursor;
            d.last_probe_count = probes_u32;
        });
    } else {
        state::with_deferred(|d| d.last_probe_count = 0);
    }

    // 3. Far chunks: loaded anyway (by someone else) -> apply now; otherwise take a ticket.
    take_tickets(server, &mut worlds_cache, now, &far, budget, &mut actions_applied).await;

    u32::try_from(probes).unwrap_or(u32::MAX)
}

/// Most force tickets the plugin holds at once (Plan 16 C1).
const MAX_TICKETS: usize = 8;
/// A ticket whose chunk is not loaded after this many ticks is released (Plan 16 C1).
const TICKET_TIMEOUT_TICKS: u64 = 200;
/// A chunk that is not generated, or did not load in time, is tried again after this many ticks.
const TICKET_BACKOFF_TICKS: u64 = 1200;
/// A chunk with an action asking for a retry is force-loaded again after this many ticks.
const TICKET_RETRY_TICKS: u64 = 100;

fn world_cached<'a>(
    server: &Server,
    cache: &'a mut HashMap<String, Option<World>>,
    world_name: &str,
) -> Option<&'a World> {
    cache
        .entry(world_name.to_owned())
        .or_insert_with(|| crate::worlds::by_key(server, world_name))
        .as_ref()
}

/// Applies the pending actions of a loaded chunk in push order (E4). With `ticket_only`, the
/// actions that need a player nearby go back to the queue untouched, in order. Returns whether
/// actions a ticket can serve are still pending in the chunk (a retry or the budget ran out).
#[allow(clippy::too_many_arguments)]
async fn apply_chunk(
    server: &Server,
    world_name: &str,
    world: &World,
    cx: i32,
    cz: i32,
    ticket_only: bool,
    budget: &mut Budget,
    actions_applied: &mut usize,
) -> usize {
    let entries =
        state::with_deferred(|d| d.queue.take_chunk(world_name, cx, cz)).unwrap_or_default();
    if entries.is_empty() {
        return 0;
    }

    let mut applied_here: usize = 0;
    let mut to_requeue: Vec<Entry> = Vec::new();
    let mut to_stuck: Vec<(Entry, String)> = Vec::new();
    let mut iter = entries.into_iter();

    while let Some(mut entry) = iter.next() {
        if ticket_only && entry.action.needs_player_nearby() {
            to_requeue.push(entry);
            continue;
        }
        if *actions_applied >= MAX_ACTIONS_PER_TICK || !budget.time_left() {
            to_requeue.push(entry);
            to_requeue.extend(iter);
            break;
        }

        *actions_applied = actions_applied.saturating_add(1);
        match apply_entry(server, world_name, world, cx, cz, &mut entry).await {
            ApplyOutcome::Applied => applied_here = applied_here.saturating_add(1),
            ApplyOutcome::Retry => {
                entry.attempts = entry.attempts.saturating_add(1);
                if matches!(entry.action, Action::InsertItem { .. })
                    && entry.attempts >= MAX_INSERT_ITEM_ATTEMPTS
                {
                    let reason = format!(
                        "InsertItem failed after {} loaded attempts; moved to stuck list for recovery",
                        entry.attempts
                    );
                    warn!(
                        "Deferred action id={} in world '{world_name}' chunk ({cx}, {cz}): {reason}",
                        entry.id
                    );
                    to_stuck.push((entry, reason));
                } else {
                    to_requeue.push(entry);
                }
            }
            ApplyOutcome::Stuck(reason) => {
                warn!(
                    "Deferred action id={} in world '{world_name}' chunk ({cx}, {cz}) moved to stuck list: {reason}",
                    entry.id
                );
                to_stuck.push((entry, reason));
            }
            ApplyOutcome::Drop(reason) => {
                warn!(
                    "Dropping deferred action id={} in world '{world_name}' chunk ({cx}, {cz}): {reason}",
                    entry.id
                );
            }
        }
    }

    if !to_requeue.is_empty() || !to_stuck.is_empty() {
        state::with_deferred(|d| {
            if !to_requeue.is_empty() {
                d.queue.requeue(world_name, to_requeue);
            }
            for (entry, reason) in to_stuck {
                d.queue.mark_stuck(world_name, entry, reason);
            }
        });
    }
    applied_here
}

/// Plan 16 C1: settles the force tickets the plugin holds. A loaded chunk gets its actions and the
/// ticket is released; a ticket that did not load in time is released and the chunk backed off;
/// a ticket left by an earlier run (crash between an autosave and the release) is released.
async fn settle_tickets(
    server: &Server,
    worlds_cache: &mut HashMap<String, Option<World>>,
    now: u64,
    budget: &mut Budget,
    actions_applied: &mut usize,
) {
    let held = state::with_deferred(|d| {
        if d.queue.forced_is_empty() {
            Vec::new()
        } else {
            d.queue
                .forced()
                .into_iter()
                .map(|key| {
                    let taken = d.ticket_taken.get(&key).copied();
                    (key, taken)
                })
                .collect()
        }
    })
    .unwrap_or_default();

    for ((world_name, cx, cz), taken) in held {
        // An absent world keeps the record until it is loaded again.
        let Some(world) = world_cached(server, worlds_cache, &world_name) else {
            continue;
        };
        let key = (world_name.clone(), cx, cz);
        let Some(taken) = taken else {
            if world.is_chunk_force_loaded(cx, cz) {
                world.set_chunk_force_loaded(cx, cz, false);
            }
            state::with_deferred(|d| d.queue.forget_forced(&world_name, cx, cz));
            info!("released the force ticket of chunk ({cx}, {cz}) in '{world_name}' left by an earlier run");
            continue;
        };
        if world.is_chunk_loaded(cx, cz) {
            // First sight: the world tick moves the chunk's block entities in after it loaded;
            // the actions run on the next probe.
            let first_sight = state::with_deferred(|d| d.ticket_seen_loaded.insert(key.clone())).unwrap_or(false);
            if first_sight {
                continue;
            }
            let applied = apply_chunk(server, &world_name, world, cx, cz, true, budget, actions_applied)
                .await;
            release_ticket(world, &key);
            let left = state::with_deferred(|d| {
                let left = d.queue.has_ticket_work(&world_name, cx, cz);
                if left {
                    d.ticket_retry_after.insert(key.clone(), now.saturating_add(TICKET_RETRY_TICKS));
                }
                left
            })
            .unwrap_or(false);
            debug!(
                "force-loaded chunk ({cx}, {cz}) of '{world_name}': {applied} deferred action(s) applied, ticket released{}",
                if left { ", more to retry" } else { "" }
            );
        } else if now.saturating_sub(taken) > TICKET_TIMEOUT_TICKS {
            release_ticket(world, &key);
            state::with_deferred(|d| {
                d.ticket_retry_after.insert(key.clone(), now.saturating_add(TICKET_BACKOFF_TICKS));
            });
            warn!("chunk ({cx}, {cz}) of '{world_name}' did not load within {TICKET_TIMEOUT_TICKS} ticks of its force ticket; its deferred actions are tried again later");
        }
    }
}

fn release_ticket(world: &World, key: &(String, i32, i32)) {
    world.set_chunk_force_loaded(key.1, key.2, false);
    state::with_deferred(|d| {
        d.queue.forget_forced(&key.0, key.1, key.2);
        d.ticket_taken.remove(key);
        d.ticket_seen_loaded.remove(key);
    });
}

/// Plan 16 C1: far chunks with actions a force ticket can serve. A chunk that is loaded anyway is
/// served now; a generated one gets a ticket (up to [`MAX_TICKETS`]); a chunk someone else
/// force-loads is left to load; a chunk that is not generated waits for a player.
async fn take_tickets(
    server: &Server,
    worlds_cache: &mut HashMap<String, Option<World>>,
    now: u64,
    far: &[(String, i32, i32)],
    budget: &mut Budget,
    actions_applied: &mut usize,
) {
    let mut checks: usize = 0;
    for (world_name, cx, cz) in far {
        if checks >= MAX_PROBES_PER_RUN || *actions_applied >= MAX_ACTIONS_PER_TICK || !budget.time_left() {
            break;
        }
        let (cx, cz) = (*cx, *cz);
        let Some(world) = world_cached(server, worlds_cache, world_name) else {
            continue;
        };
        if crate::interior::materialize::blocks_deferred(world_name, cx, cz) {
            continue;
        }
        checks = checks.saturating_add(1);
        let key = (world_name.clone(), cx, cz);
        if world.is_chunk_loaded(cx, cz) {
            apply_chunk(server, world_name, world, cx, cz, true, budget, actions_applied).await;
            let left = state::with_deferred(|d| d.queue.has_ticket_work(world_name, cx, cz)).unwrap_or(false);
            if left {
                state::with_deferred(|d| {
                    d.ticket_retry_after.insert(key, now.saturating_add(TICKET_RETRY_TICKS));
                });
            }
            continue;
        }
        let held = state::with_deferred(|d| d.ticket_taken.len()).unwrap_or(MAX_TICKETS);
        if held >= MAX_TICKETS {
            continue;
        }
        // Someone else's ticket (`/forceload`): never touched; the chunk loads by itself.
        if world.is_chunk_force_loaded(cx, cz) {
            state::with_deferred(|d| {
                d.ticket_retry_after.insert(key, now.saturating_add(TICKET_RETRY_TICKS));
            });
            continue;
        }
        // A ticket would generate terrain nobody visited: such a chunk waits for a player.
        if !world.is_chunk_generated(cx, cz).await {
            state::with_deferred(|d| {
                d.ticket_retry_after.insert(key, now.saturating_add(TICKET_BACKOFF_TICKS));
            });
            continue;
        }
        world.set_chunk_force_loaded(cx, cz, true);
        state::with_deferred(|d| {
            d.queue.note_forced(world_name, cx, cz);
            d.ticket_taken.insert(key, now);
        });
        // Persist the record now: a crash before the release must not leave the ticket for good.
        crate::storage::force_save_deferred();
        debug!("force-loading chunk ({cx}, {cz}) of '{world_name}' for its deferred actions");
    }
}

/// Plan 16 C1: releases every force ticket this run took (plugin unload).
pub fn release_all_tickets(server: &Server) {
    let held: Vec<(String, i32, i32)> = state::with_deferred(|d| d.ticket_taken.keys().cloned().collect())
        .unwrap_or_default();
    for key in held {
        if let Some(world) = crate::worlds::by_key(server, &key.0) {
            release_ticket(&world, &key);
        }
    }
}

fn cached_view_distance(server: &Server, now: u64) -> i32 {
    let cached = state::with_deferred(|d| {
        if let Some((cached_tick, vd)) = d.cached_view_distance
            && now.saturating_sub(cached_tick) < VIEW_DISTANCE_CACHE_TICKS
        {
            Some(vd)
        } else {
            None
        }
    })
    .flatten();
    if let Some(vd) = cached {
        return vd;
    }

    let fresh = i32::from(server.get_view_distance());
    state::with_deferred(|d| {
        d.cached_view_distance = Some((now, fresh));
    });
    fresh
}

async fn apply_entry(
    server: &Server,
    world_name: &str,
    world: &World,
    loaded_cx: i32,
    loaded_cz: i32,
    entry: &mut Entry,
) -> ApplyOutcome {
    match &mut entry.action {
        Action::SetBlock { pos, state } => {
            let Some(state_id) = palette::string_to_state(state) else {
                return ApplyOutcome::Drop(format!("unknown block state '{state}' at {pos:?}"));
            };
            world.set_block_state(
                BlockPos {
                    x: pos[0],
                    y: pos[1],
                    z: pos[2],
                },
                state_id,
                cheap_visible_flags(),
            ).await;
            ApplyOutcome::Applied
        }
        Action::SetBlockEntity { pos, nbt } => {
            // Patch x/y/z and validate unnamed Java NBT before calling the host; invalid NBT
            // would otherwise trap inside pumpkin-wasm-host's `set_block_entity_nbt`.
            let patched = match patch_nbt_xyz(nbt, *pos) {
                Ok(bytes) => bytes,
                Err(err) => {
                    return ApplyOutcome::Drop(format!(
                        "malformed block entity NBT at {pos:?}: {err}"
                    ));
                }
            };
            match world.set_block_entity_nbt(
                BlockPos {
                    x: pos[0],
                    y: pos[1],
                    z: pos[2],
                },
                &patched,
            ) {
                Ok(()) => ApplyOutcome::Applied,
                Err(err) => ApplyOutcome::Drop(format!(
                    "set_block_entity_nbt failed at {pos:?}: {err}"
                )),
            }
        }
        Action::ClearBlocksIf { positions, only_if } => {
            let want = only_if.strip_prefix("minecraft:").unwrap_or(only_if);
            let mut remaining: Vec<[i32; 3]> = Vec::new();
            for &pos in positions.iter() {
                let pcx = pos[0] >> 4;
                let pcz = pos[2] >> 4;
                if (pcx != loaded_cx || pcz != loaded_cz) && !world.is_chunk_loaded(pcx, pcz) {
                    remaining.push(pos);
                    continue;
                }
                let bp = BlockPos {
                    x: pos[0],
                    y: pos[1],
                    z: pos[2],
                };
                let current = world.get_block_state(bp);
                let current_name = current
                    .block_name
                    .strip_prefix("minecraft:")
                    .unwrap_or(&current.block_name);
                if current_name == want {
                    world.set_block_state(bp, AIR_STATE, cheap_visible_flags()).await;
                }
            }
            if remaining.is_empty() {
                ApplyOutcome::Applied
            } else {
                *positions = remaining;
                ApplyOutcome::Retry
            }
        }
        Action::SpawnEntity {
            pos,
            yaw,
            pitch,
            entity,
        } => {
            let Some(entity_type) = parse_entity_type(&entity.type_key) else {
                return ApplyOutcome::Drop(format!(
                    "unknown entity type '{}' at {pos:?}",
                    entity.type_key
                ));
            };
            if matches!(entity_type, EntityType::Player) {
                return ApplyOutcome::Drop("cannot spawn player entity".to_owned());
            }
            let spawned = world.spawn_entity(entity_type, (pos[0], pos[1], pos[2])).await;
            spawned.set_rotation(*yaw, *pitch);
            if !entity.data.is_empty() {
                // Plan 08 B2: a re-created mob carries its captured properties.
                crate::transfer::mobs::apply_blob(&spawned, *yaw, *pitch, entity).await;
            }
            ApplyOutcome::Applied
        }
        Action::InsertItem {
            pos,
            item,
            fallback: _,
        } => apply_insert_item(world, *pos, item).await,
        Action::DropItem { pos, item, velocity } => apply_drop_item(server, world_name, *pos, item, *velocity).await,
        Action::RemoveEntity { pos, uuid } => {
            // Plan 10 C5: the orphan of a previous run. The chunk is loaded, so the entity is
            // there; it is looked for a few times (the chunk's entities may arrive a tick later)
            // and the action is dropped when it is not found (already gone).
            if crate::preview::mirrors::remove_entity_near(server, world_name, *pos, uuid) {
                ApplyOutcome::Applied
            } else if entry.attempts < 3 {
                ApplyOutcome::Retry
            } else {
                ApplyOutcome::Drop(format!("mirror {uuid} near {pos:?} was not found (already gone)"))
            }
        }
        Action::RemoveItemWithJarId {
            pos,
            jar,
            below_epoch,
        } => removal_outcome(crate::recall::apply_remove_item(
            world,
            *pos,
            *jar,
            *below_epoch,
            entry.attempts,
        ).await),
        Action::RemoveItemEntity { pos: _, uuid } => {
            removal_outcome(crate::recall::apply_remove_entity(world, uuid, entry.attempts))
        }
    }
}

fn removal_outcome(result: crate::recall::DeferredRemoval) -> ApplyOutcome {
    match result {
        crate::recall::DeferredRemoval::Done => ApplyOutcome::Applied,
        crate::recall::DeferredRemoval::Retry => ApplyOutcome::Retry,
        crate::recall::DeferredRemoval::GiveUp(reason) => ApplyOutcome::Drop(reason),
    }
}

async fn apply_drop_item(
    server: &Server,
    world_name: &str,
    pos: [f64; 3],
    item: &ItemBlob,
    velocity: Option<[f64; 3]>,
) -> ApplyOutcome {
    if item.count == 0 {
        return ApplyOutcome::Applied;
    }
    let stack = match build_item_stack(item, item.count).await {
        Ok(s) => s,
        Err(reason) => return ApplyOutcome::Stuck(reason),
    };
    // With a velocity: a stack sent through a portal, dropped exactly where it was due (plan 16).
    let outcome = crate::drop::drop_stack_ex(server, world_name, pos, async move || stack, velocity.is_none(), velocity).await;
    match outcome.result {
        crate::drop::DropResult::Dropped => {
            if velocity.is_some() {
                crate::transfer::items::mark_arrived(&outcome.entities);
            }
            ApplyOutcome::Applied
        }
        crate::drop::DropResult::Failed(_) => ApplyOutcome::Retry,
    }
}

async fn apply_insert_item(world: &World, pos: [i32; 3], item: &mut ItemBlob) -> ApplyOutcome {
    if item.count == 0 {
        return ApplyOutcome::Applied;
    }

    let probe_stack = match build_item_stack(item, item.count).await {
        Ok(s) => s,
        Err(reason) => return ApplyOutcome::Stuck(reason),
    };

    let Some(be) = world.get_block_entity(BlockPos {
        x: pos[0],
        y: pos[1],
        z: pos[2],
    }) else {
        return ApplyOutcome::Retry;
    };
    let Some(container) = extract_container(be) else {
        return ApplyOutcome::Retry;
    };

    let max_count = probe_stack.get_max_count().await.max(1);
    let incoming_key = probe_stack.get_registry_key().await;
    let incoming_comps = probe_stack.get_components().await;
    let size = container.get_size();
    let mut remaining = item.count;

    // Pass 1: stack onto existing matching stacks with available capacity.
    if max_count > 1 {
        for slot in 0..size {
            if remaining == 0 {
                break;
            }
            let Some(existing) = container.get_stack(slot) else {
                continue;
            };
            let existing_count = existing.get_count().await;
            if existing_count == 0 || existing_count >= max_count {
                continue;
            }
            if existing.get_registry_key().await != incoming_key {
                continue;
            }
            if !components_equal(&existing.get_components().await, &incoming_comps) {
                continue;
            }
            let room = max_count.saturating_sub(existing_count);
            let add = remaining.min(room);
            existing.set_count(existing_count.saturating_add(add)).await;
            container.set_stack(slot, Some(existing)).await;
            remaining = remaining.saturating_sub(add);
        }
    }

    // Pass 2: place into empty slots.
    for slot in 0..size {
        if remaining == 0 {
            break;
        }
        let is_empty = match container.get_stack(slot) {
            None => true,
            Some(existing) => {
                existing.get_count().await == 0
                    || existing
                        .get_registry_key()
                        .await.strip_prefix("minecraft:")
                        .unwrap_or(&existing.get_registry_key().await)
                        == "air"
            }
        };
        if !is_empty {
            continue;
        }
        let place = remaining.min(max_count);
        let Ok(placed) = build_item_stack(item, place).await else {
            return ApplyOutcome::Stuck(format!("failed rebuilding item '{}'", item.key));
        };
        container.set_stack(slot, Some(placed)).await;
        remaining = remaining.saturating_sub(place);
    }

    if remaining == 0 {
        ApplyOutcome::Applied
    } else {
        // Persist reduced count so partially inserted items are never duplicated on retry.
        item.count = remaining;
        ApplyOutcome::Retry
    }
}

pub(crate) async fn build_item_stack(item: &ItemBlob, count: u8) -> Result<ItemStack, String> {
    let stack = ItemStack::new(&item.key, count);
    let want = item.key.strip_prefix("minecraft:").unwrap_or(&item.key);
    let got_key = stack.get_registry_key().await;
    let got = got_key.strip_prefix("minecraft:").unwrap_or(&got_key);
    if got == "air" && want != "air" {
        return Err(format!("unresolvable item registry key '{}'", item.key));
    }
    for (comp_name, bytes) in &item.components {
        match parse_data_component(comp_name) {
            Some(dc) => stack.set_component(dc, bytes.clone()).await,
            None => warn!(
                "Deferred InsertItem: unknown data component '{comp_name}' on '{}'",
                item.key
            ),
        }
    }
    Ok(stack)
}

fn components_equal(a: &[DataComponentValue], b: &[DataComponentValue]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    a.iter().all(|av| {
        b.iter()
            .any(|bv| bv.component == av.component && bv.value == av.value)
    })
}

pub(crate) fn extract_container(be: BlockEntityType) -> Option<ContainerBlockEntity> {
    match be {
        BlockEntityType::ContainerBlockEntity(c) => Some(c),
        BlockEntityType::ChestBlockEntity(b) => Some(b.get_container()),
        BlockEntityType::TrappedChestBlockEntity(b) => Some(b.get_container()),
        BlockEntityType::BarrelBlockEntity(b) => Some(b.get_container()),
        BlockEntityType::ShulkerBoxBlockEntity(b) => Some(b.get_container()),
        BlockEntityType::HopperBlockEntity(b) => Some(b.get_container()),
        BlockEntityType::DispenserBlockEntity(b) => Some(b.get_container()),
        BlockEntityType::DropperBlockEntity(b) => Some(b.get_container()),
        BlockEntityType::FurnaceBlockEntity(b) => Some(b.get_container()),
        BlockEntityType::BlastingFurnaceBlockEntity(b) => Some(b.get_container()),
        BlockEntityType::SmokerBlockEntity(b) => Some(b.get_container()),
        BlockEntityType::BrewingStandBlockEntity(b) => Some(b.get_container()),
        BlockEntityType::CrafterBlockEntity(b) => Some(b.get_container()),
        BlockEntityType::CampfireBlockEntity(b) => Some(b.get_container()),
        BlockEntityType::ChiseledBookshelfBlockEntity(b) => Some(b.get_container()),
        BlockEntityType::JukeboxBlockEntity(b) => Some(b.get_container()),
        BlockEntityType::LecternBlockEntity(b) => Some(b.get_container()),
        BlockEntityType::ShelfBlockEntity(b) => Some(b.get_container()),
        BlockEntityType::BeaconBlockEntity(b) => Some(b.get_container()),
        _ => None,
    }
}

fn floor_to_i32(v: f64) -> Option<i32> {
    if !v.is_finite() {
        return None;
    }
    let f = v.floor();
    if f < f64::from(i32::MIN) || f > f64::from(i32::MAX) {
        return None;
    }
    Some(f as i32)
}

/// Resolves a Minecraft entity registry key (with or without `"minecraft:"` prefix) to `EntityType`.
#[must_use]
pub fn parse_entity_type(key: &str) -> Option<EntityType> {
    let bare = key.strip_prefix("minecraft:").unwrap_or(key);
    Some(match bare {
        "acacia_boat" => EntityType::AcaciaBoat,
        "acacia_chest_boat" => EntityType::AcaciaChestBoat,
        "allay" => EntityType::Allay,
        "area_effect_cloud" => EntityType::AreaEffectCloud,
        "armadillo" => EntityType::Armadillo,
        "armor_stand" => EntityType::ArmorStand,
        "arrow" => EntityType::Arrow,
        "axolotl" => EntityType::Axolotl,
        "bamboo_chest_raft" => EntityType::BambooChestRaft,
        "bamboo_raft" => EntityType::BambooRaft,
        "bat" => EntityType::Bat,
        "bee" => EntityType::Bee,
        "birch_boat" => EntityType::BirchBoat,
        "birch_chest_boat" => EntityType::BirchChestBoat,
        "blaze" => EntityType::Blaze,
        "block_display" => EntityType::BlockDisplay,
        "bogged" => EntityType::Bogged,
        "breeze" => EntityType::Breeze,
        "breeze_wind_charge" => EntityType::BreezeWindCharge,
        "camel" => EntityType::Camel,
        "camel_husk" => EntityType::CamelHusk,
        "cat" => EntityType::Cat,
        "cave_spider" => EntityType::CaveSpider,
        "cherry_boat" => EntityType::CherryBoat,
        "cherry_chest_boat" => EntityType::CherryChestBoat,
        "chest_minecart" => EntityType::ChestMinecart,
        "chicken" => EntityType::Chicken,
        "cod" => EntityType::Cod,
        "command_block_minecart" => EntityType::CommandBlockMinecart,
        "copper_golem" => EntityType::CopperGolem,
        "cow" => EntityType::Cow,
        "creaking" => EntityType::Creaking,
        "creeper" => EntityType::Creeper,
        "cushion" => EntityType::Cushion,
        "dark_oak_boat" => EntityType::DarkOakBoat,
        "dark_oak_chest_boat" => EntityType::DarkOakChestBoat,
        "dolphin" => EntityType::Dolphin,
        "donkey" => EntityType::Donkey,
        "dragon_fireball" => EntityType::DragonFireball,
        "drowned" => EntityType::Drowned,
        "egg" => EntityType::Egg,
        "elder_guardian" => EntityType::ElderGuardian,
        "end_crystal" => EntityType::EndCrystal,
        "ender_dragon" => EntityType::EnderDragon,
        "ender_pearl" => EntityType::EnderPearl,
        "enderman" => EntityType::Enderman,
        "endermite" => EntityType::Endermite,
        "evoker" => EntityType::Evoker,
        "evoker_fangs" => EntityType::EvokerFangs,
        "experience_bottle" => EntityType::ExperienceBottle,
        "experience_orb" => EntityType::ExperienceOrb,
        "eye_of_ender" => EntityType::EyeOfEnder,
        "falling_block" => EntityType::FallingBlock,
        "fireball" => EntityType::Fireball,
        "firework_rocket" => EntityType::FireworkRocket,
        "fishing_bobber" => EntityType::FishingBobber,
        "fox" => EntityType::Fox,
        "frog" => EntityType::Frog,
        "furnace_minecart" => EntityType::FurnaceMinecart,
        "ghast" => EntityType::Ghast,
        "giant" => EntityType::Giant,
        "glow_item_frame" => EntityType::GlowItemFrame,
        "glow_squid" => EntityType::GlowSquid,
        "goat" => EntityType::Goat,
        "guardian" => EntityType::Guardian,
        "happy_ghast" => EntityType::HappyGhast,
        "hoglin" => EntityType::Hoglin,
        "hopper_minecart" => EntityType::HopperMinecart,
        "horse" => EntityType::Horse,
        "husk" => EntityType::Husk,
        "illusioner" => EntityType::Illusioner,
        "interaction" => EntityType::Interaction,
        "iron_golem" => EntityType::IronGolem,
        "item" => EntityType::Item,
        "item_display" => EntityType::ItemDisplay,
        "item_frame" => EntityType::ItemFrame,
        "jungle_boat" => EntityType::JungleBoat,
        "jungle_chest_boat" => EntityType::JungleChestBoat,
        "leash_knot" => EntityType::LeashKnot,
        "lightning_bolt" => EntityType::LightningBolt,
        "lingering_potion" => EntityType::LingeringPotion,
        "llama" => EntityType::Llama,
        "llama_spit" => EntityType::LlamaSpit,
        "magma_cube" => EntityType::MagmaCube,
        "mangrove_boat" => EntityType::MangroveBoat,
        "mangrove_chest_boat" => EntityType::MangroveChestBoat,
        "mannequin" => EntityType::Mannequin,
        "marker" => EntityType::Marker,
        "minecart" => EntityType::Minecart,
        "mooshroom" => EntityType::Mooshroom,
        "mule" => EntityType::Mule,
        "nautilus" => EntityType::Nautilus,
        "oak_boat" => EntityType::OakBoat,
        "oak_chest_boat" => EntityType::OakChestBoat,
        "ocelot" => EntityType::Ocelot,
        "ominous_item_spawner" => EntityType::OminousItemSpawner,
        "painting" => EntityType::Painting,
        "pale_oak_boat" => EntityType::PaleOakBoat,
        "pale_oak_chest_boat" => EntityType::PaleOakChestBoat,
        "panda" => EntityType::Panda,
        "parched" => EntityType::Parched,
        "parrot" => EntityType::Parrot,
        "phantom" => EntityType::Phantom,
        "pig" => EntityType::Pig,
        "piglin" => EntityType::Piglin,
        "piglin_brute" => EntityType::PiglinBrute,
        "pillager" => EntityType::Pillager,
        "player" => EntityType::Player,
        "polar_bear" => EntityType::PolarBear,
        "poplar_boat" => EntityType::PoplarBoat,
        "poplar_chest_boat" => EntityType::PoplarChestBoat,
        "pufferfish" => EntityType::Pufferfish,
        "rabbit" => EntityType::Rabbit,
        "ravager" => EntityType::Ravager,
        "salmon" => EntityType::Salmon,
        "sheep" => EntityType::Sheep,
        "shulker" => EntityType::Shulker,
        "shulker_bullet" => EntityType::ShulkerBullet,
        "silverfish" => EntityType::Silverfish,
        "skeleton" => EntityType::Skeleton,
        "skeleton_horse" => EntityType::SkeletonHorse,
        "slime" => EntityType::Slime,
        "small_fireball" => EntityType::SmallFireball,
        "sniffer" => EntityType::Sniffer,
        "snow_golem" => EntityType::SnowGolem,
        "snowball" => EntityType::Snowball,
        "spawner_minecart" => EntityType::SpawnerMinecart,
        "spectral_arrow" => EntityType::SpectralArrow,
        "spider" => EntityType::Spider,
        "splash_potion" => EntityType::SplashPotion,
        "spruce_boat" => EntityType::SpruceBoat,
        "spruce_chest_boat" => EntityType::SpruceChestBoat,
        "squid" => EntityType::Squid,
        "stray" => EntityType::Stray,
        "strider" => EntityType::Strider,
        "sulfur_cube" => EntityType::SulfurCube,
        "tadpole" => EntityType::Tadpole,
        "text_display" => EntityType::TextDisplay,
        "tnt" => EntityType::Tnt,
        "tnt_minecart" => EntityType::TntMinecart,
        "trader_llama" => EntityType::TraderLlama,
        "trident" => EntityType::Trident,
        "tropical_fish" => EntityType::TropicalFish,
        "turtle" => EntityType::Turtle,
        "vex" => EntityType::Vex,
        "villager" => EntityType::Villager,
        "vindicator" => EntityType::Vindicator,
        "wandering_trader" => EntityType::WanderingTrader,
        "warden" => EntityType::Warden,
        "wind_charge" => EntityType::WindCharge,
        "witch" => EntityType::Witch,
        "wither" => EntityType::Wither,
        "wither_skeleton" => EntityType::WitherSkeleton,
        "wither_skull" => EntityType::WitherSkull,
        "wolf" => EntityType::Wolf,
        "zoglin" => EntityType::Zoglin,
        "zombie" => EntityType::Zombie,
        "zombie_horse" => EntityType::ZombieHorse,
        "zombie_nautilus" => EntityType::ZombieNautilus,
        "zombie_villager" => EntityType::ZombieVillager,
        "zombified_piglin" => EntityType::ZombifiedPiglin,
        _ => return None,
    })
}

/// Resolves a Minecraft data component key (with or without `"minecraft:"` prefix) to `DataComponent`.
#[must_use]
pub fn parse_data_component(key: &str) -> Option<DataComponent> {
    let bare = key.strip_prefix("minecraft:").unwrap_or(key);
    Some(match bare {
        "custom_data" => DataComponent::CustomData,
        "max_stack_size" => DataComponent::MaxStackSize,
        "max_damage" => DataComponent::MaxDamage,
        "damage" => DataComponent::Damage,
        "unbreakable" => DataComponent::Unbreakable,
        "use_effects" => DataComponent::UseEffects,
        "custom_name" => DataComponent::CustomName,
        "minimum_attack_charge" => DataComponent::MinimumAttackCharge,
        "damage_type" => DataComponent::DamageType,
        "item_name" => DataComponent::ItemName,
        "item_model" => DataComponent::ItemModel,
        "lore" => DataComponent::Lore,
        "rarity" => DataComponent::Rarity,
        "enchantments" => DataComponent::Enchantments,
        "can_place_on" => DataComponent::CanPlaceOn,
        "can_break" => DataComponent::CanBreak,
        "attribute_modifiers" => DataComponent::AttributeModifiers,
        "custom_model_data" => DataComponent::CustomModelData,
        "tooltip_display" => DataComponent::TooltipDisplay,
        "repair_cost" => DataComponent::RepairCost,
        "creative_slot_lock" => DataComponent::CreativeSlotLock,
        "enchantment_glint_override" => DataComponent::EnchantmentGlintOverride,
        "intangible_projectile" => DataComponent::IntangibleProjectile,
        "food" => DataComponent::Food,
        "consumable" => DataComponent::Consumable,
        "use_remainder" => DataComponent::UseRemainder,
        "use_cooldown" => DataComponent::UseCooldown,
        "damage_resistant" => DataComponent::DamageResistant,
        "tool" => DataComponent::Tool,
        "weapon" => DataComponent::Weapon,
        "attack_range" => DataComponent::AttackRange,
        "enchantable" => DataComponent::Enchantable,
        "equippable" => DataComponent::Equippable,
        "repairable" => DataComponent::Repairable,
        "glider" => DataComponent::Glider,
        "tooltip_style" => DataComponent::TooltipStyle,
        "death_protection" => DataComponent::DeathProtection,
        "blocks_attacks" => DataComponent::BlocksAttacks,
        "piercing_weapon" => DataComponent::PiercingWeapon,
        "kinetic_weapon" => DataComponent::KineticWeapon,
        "attack_animation" => DataComponent::AttackAnimation,
        "interact_animation" => DataComponent::InteractAnimation,
        "additional_trade_cost" => DataComponent::AdditionalTradeCost,
        "block_transformer" => DataComponent::BlockTransformer,
        "villager_food" => DataComponent::VillagerFood,
        "dispense_behavior" => DataComponent::DispenseBehavior,
        "stored_enchantments" => DataComponent::StoredEnchantments,
        "dye" => DataComponent::Dye,
        "dyed_color" => DataComponent::DyedColor,
        "map_id" => DataComponent::MapId,
        "map_decorations" => DataComponent::MapDecorations,
        "map_post_processing" => DataComponent::MapPostProcessing,
        "charged_projectiles" => DataComponent::ChargedProjectiles,
        "bundle_contents" => DataComponent::BundleContents,
        "potion_contents" => DataComponent::PotionContents,
        "potion_duration_scale" => DataComponent::PotionDurationScale,
        "suspicious_stew_effects" => DataComponent::SuspiciousStewEffects,
        "writable_book_content" => DataComponent::WritableBookContent,
        "written_book_content" => DataComponent::WrittenBookContent,
        "trim" => DataComponent::Trim,
        "debug_stick_state" => DataComponent::DebugStickState,
        "entity_data" => DataComponent::EntityData,
        "bucket_entity_data" => DataComponent::BucketEntityData,
        "block_entity_data" => DataComponent::BlockEntityData,
        "instrument" => DataComponent::Instrument,
        "provides_trim_material" => DataComponent::ProvidesTrimMaterial,
        "ominous_bottle_amplifier" => DataComponent::OminousBottleAmplifier,
        "jukebox_playable" => DataComponent::JukeboxPlayable,
        "provides_banner_patterns" => DataComponent::ProvidesBannerPatterns,
        "recipes" => DataComponent::Recipes,
        "lodestone_tracker" => DataComponent::LodestoneTracker,
        "firework_explosion" => DataComponent::FireworkExplosion,
        "fireworks" => DataComponent::Fireworks,
        "profile" => DataComponent::Profile,
        "note_block_sound" => DataComponent::NoteBlockSound,
        "banner_patterns" => DataComponent::BannerPatterns,
        "base_color" => DataComponent::BaseColor,
        "pot_decorations" => DataComponent::PotDecorations,
        "container" => DataComponent::Container,
        "block_state" => DataComponent::BlockState,
        "bees" => DataComponent::Bees,
        "sulfur_cube_content" => DataComponent::SulfurCubeContent,
        "lock" => DataComponent::Lock,
        "container_loot" => DataComponent::ContainerLoot,
        "break_sound" => DataComponent::BreakSound,
        "compostable" => DataComponent::Compostable,
        "cooking_fuel" => DataComponent::CookingFuel,
        "brewing_fuel" => DataComponent::BrewingFuel,
        "mob_visibility" => DataComponent::MobVisibility,
        "villager_variant" => DataComponent::VillagerVariant,
        "wolf_variant" => DataComponent::WolfVariant,
        "wolf_sound_variant" => DataComponent::WolfSoundVariant,
        "wolf_collar" => DataComponent::WolfCollar,
        "fox_variant" => DataComponent::FoxVariant,
        "salmon_size" => DataComponent::SalmonSize,
        "parrot_variant" => DataComponent::ParrotVariant,
        "tropical_fish_pattern" => DataComponent::TropicalFishPattern,
        "tropical_fish_base_color" => DataComponent::TropicalFishBaseColor,
        "tropical_fish_pattern_color" => DataComponent::TropicalFishPatternColor,
        "mooshroom_variant" => DataComponent::MooshroomVariant,
        "rabbit_variant" => DataComponent::RabbitVariant,
        "pig_variant" => DataComponent::PigVariant,
        "pig_sound_variant" => DataComponent::PigSoundVariant,
        "cow_variant" => DataComponent::CowVariant,
        "cow_sound_variant" => DataComponent::CowSoundVariant,
        "chicken_variant" => DataComponent::ChickenVariant,
        "chicken_sound_variant" => DataComponent::ChickenSoundVariant,
        "zombie_nautilus_variant" => DataComponent::ZombieNautilusVariant,
        "frog_variant" => DataComponent::FrogVariant,
        "horse_variant" => DataComponent::HorseVariant,
        "painting_variant" => DataComponent::PaintingVariant,
        "llama_variant" => DataComponent::LlamaVariant,
        "axolotl_variant" => DataComponent::AxolotlVariant,
        "cat_variant" => DataComponent::CatVariant,
        "cat_sound_variant" => DataComponent::CatSoundVariant,
        "cat_collar" => DataComponent::CatCollar,
        "sheep_color" => DataComponent::SheepColor,
        "shulker_color" => DataComponent::ShulkerColor,
        "provides_pottery_pattern" => DataComponent::ProvidesPotteryPattern,
        "sign_text_front" => DataComponent::SignTextFront,
        "sign_text_back" => DataComponent::SignTextBack,
        "waxed" => DataComponent::Waxed,
        "cushion_color" => DataComponent::CushionColor,
        _ => return None,
    })
}

/// Converts a `DataComponent` enum variant to its Minecraft component name (Plan 05 B2).
#[must_use]
pub const fn data_component_name(component: DataComponent) -> &'static str {
    match component {
        DataComponent::CustomData => "custom_data",
        DataComponent::MaxStackSize => "max_stack_size",
        DataComponent::MaxDamage => "max_damage",
        DataComponent::Damage => "damage",
        DataComponent::Unbreakable => "unbreakable",
        DataComponent::UseEffects => "use_effects",
        DataComponent::CustomName => "custom_name",
        DataComponent::MinimumAttackCharge => "minimum_attack_charge",
        DataComponent::DamageType => "damage_type",
        DataComponent::ItemName => "item_name",
        DataComponent::ItemModel => "item_model",
        DataComponent::Lore => "lore",
        DataComponent::Rarity => "rarity",
        DataComponent::Enchantments => "enchantments",
        DataComponent::CanPlaceOn => "can_place_on",
        DataComponent::CanBreak => "can_break",
        DataComponent::AttributeModifiers => "attribute_modifiers",
        DataComponent::CustomModelData => "custom_model_data",
        DataComponent::TooltipDisplay => "tooltip_display",
        DataComponent::RepairCost => "repair_cost",
        DataComponent::CreativeSlotLock => "creative_slot_lock",
        DataComponent::EnchantmentGlintOverride => "enchantment_glint_override",
        DataComponent::IntangibleProjectile => "intangible_projectile",
        DataComponent::Food => "food",
        DataComponent::Consumable => "consumable",
        DataComponent::UseRemainder => "use_remainder",
        DataComponent::UseCooldown => "use_cooldown",
        DataComponent::DamageResistant => "damage_resistant",
        DataComponent::Tool => "tool",
        DataComponent::Weapon => "weapon",
        DataComponent::AttackRange => "attack_range",
        DataComponent::Enchantable => "enchantable",
        DataComponent::Equippable => "equippable",
        DataComponent::Repairable => "repairable",
        DataComponent::Glider => "glider",
        DataComponent::TooltipStyle => "tooltip_style",
        DataComponent::DeathProtection => "death_protection",
        DataComponent::BlocksAttacks => "blocks_attacks",
        DataComponent::PiercingWeapon => "piercing_weapon",
        DataComponent::KineticWeapon => "kinetic_weapon",
        DataComponent::AttackAnimation => "attack_animation",
        DataComponent::InteractAnimation => "interact_animation",
        DataComponent::AdditionalTradeCost => "additional_trade_cost",
        DataComponent::BlockTransformer => "block_transformer",
        DataComponent::VillagerFood => "villager_food",
        DataComponent::DispenseBehavior => "dispense_behavior",
        DataComponent::StoredEnchantments => "stored_enchantments",
        DataComponent::Dye => "dye",
        DataComponent::DyedColor => "dyed_color",
        DataComponent::MapId => "map_id",
        DataComponent::MapDecorations => "map_decorations",
        DataComponent::MapPostProcessing => "map_post_processing",
        DataComponent::ChargedProjectiles => "charged_projectiles",
        DataComponent::BundleContents => "bundle_contents",
        DataComponent::PotionContents => "potion_contents",
        DataComponent::PotionDurationScale => "potion_duration_scale",
        DataComponent::SuspiciousStewEffects => "suspicious_stew_effects",
        DataComponent::WritableBookContent => "writable_book_content",
        DataComponent::WrittenBookContent => "written_book_content",
        DataComponent::Trim => "trim",
        DataComponent::DebugStickState => "debug_stick_state",
        DataComponent::EntityData => "entity_data",
        DataComponent::BucketEntityData => "bucket_entity_data",
        DataComponent::BlockEntityData => "block_entity_data",
        DataComponent::Instrument => "instrument",
        DataComponent::ProvidesTrimMaterial => "provides_trim_material",
        DataComponent::OminousBottleAmplifier => "ominous_bottle_amplifier",
        DataComponent::JukeboxPlayable => "jukebox_playable",
        DataComponent::ProvidesBannerPatterns => "provides_banner_patterns",
        DataComponent::Recipes => "recipes",
        DataComponent::LodestoneTracker => "lodestone_tracker",
        DataComponent::FireworkExplosion => "firework_explosion",
        DataComponent::Fireworks => "fireworks",
        DataComponent::Profile => "profile",
        DataComponent::NoteBlockSound => "note_block_sound",
        DataComponent::BannerPatterns => "banner_patterns",
        DataComponent::BaseColor => "base_color",
        DataComponent::PotDecorations => "pot_decorations",
        DataComponent::Container => "container",
        DataComponent::BlockState => "block_state",
        DataComponent::Bees => "bees",
        DataComponent::SulfurCubeContent => "sulfur_cube_content",
        DataComponent::Lock => "lock",
        DataComponent::ContainerLoot => "container_loot",
        DataComponent::BreakSound => "break_sound",
        DataComponent::Compostable => "compostable",
        DataComponent::CookingFuel => "cooking_fuel",
        DataComponent::BrewingFuel => "brewing_fuel",
        DataComponent::MobVisibility => "mob_visibility",
        DataComponent::VillagerVariant => "villager_variant",
        DataComponent::WolfVariant => "wolf_variant",
        DataComponent::WolfSoundVariant => "wolf_sound_variant",
        DataComponent::WolfCollar => "wolf_collar",
        DataComponent::FoxVariant => "fox_variant",
        DataComponent::SalmonSize => "salmon_size",
        DataComponent::ParrotVariant => "parrot_variant",
        DataComponent::TropicalFishPattern => "tropical_fish_pattern",
        DataComponent::TropicalFishBaseColor => "tropical_fish_base_color",
        DataComponent::TropicalFishPatternColor => "tropical_fish_pattern_color",
        DataComponent::MooshroomVariant => "mooshroom_variant",
        DataComponent::RabbitVariant => "rabbit_variant",
        DataComponent::PigVariant => "pig_variant",
        DataComponent::PigSoundVariant => "pig_sound_variant",
        DataComponent::CowVariant => "cow_variant",
        DataComponent::CowSoundVariant => "cow_sound_variant",
        DataComponent::ChickenVariant => "chicken_variant",
        DataComponent::ChickenSoundVariant => "chicken_sound_variant",
        DataComponent::ZombieNautilusVariant => "zombie_nautilus_variant",
        DataComponent::FrogVariant => "frog_variant",
        DataComponent::HorseVariant => "horse_variant",
        DataComponent::PaintingVariant => "painting_variant",
        DataComponent::LlamaVariant => "llama_variant",
        DataComponent::AxolotlVariant => "axolotl_variant",
        DataComponent::CatVariant => "cat_variant",
        DataComponent::CatSoundVariant => "cat_sound_variant",
        DataComponent::CatCollar => "cat_collar",
        DataComponent::SheepColor => "sheep_color",
        DataComponent::ShulkerColor => "shulker_color",
        DataComponent::ProvidesPotteryPattern => "provides_pottery_pattern",
        DataComponent::SignTextFront => "sign_text_front",
        DataComponent::SignTextBack => "sign_text_back",
        DataComponent::Waxed => "waxed",
        DataComponent::CushionColor => "cushion_color",
    }
}
