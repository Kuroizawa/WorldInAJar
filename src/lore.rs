//! Jar-item occupant lore refresh service (Plan 05 G, spec01 §14).
//!
//! Tracks refresh requests triggered by interior session changes, throttles refreshes to at most
//! once per jar per 20 ticks, and updates jar items across online players' inventories and ender
//! chests at a bounded rate of at most 4 players per tick.

use std::collections::HashMap;

use pumpkin_plugin_api::common::GameMode as ApiGameMode;
use pumpkin_plugin_api::{EntityType, Player, Server};
use wiaj_core::carrier_index::Holder;
use wiaj_core::ids::JarId;
use wiaj_core::item_codec::JarClass;
use wiaj_core::lore::{self as core_lore, Occupant};
use wiaj_core::spectator_recovery::GameMode as CoreGameMode;

use crate::tick::{self, Budget};
use crate::{interior, items, state};

/// Minimum interval (in ticks) between occupant-lore refreshes for the same jar (Plan 05 G).
const REFRESH_COOLDOWN_TICKS: u64 = 20;
/// Maximum online players scanned per tick during an active lore refresh batch (Plan 05 G).
const MAX_PLAYERS_PER_TICK: usize = 4;
/// Number of ender chest slots on a Minecraft player.
const ENDER_CHEST_SLOTS: u8 = 27;

/// Enqueues an occupant-lore refresh for `jar_id` (deduplicated; throttled in [`tick_lore`]).
pub fn request_refresh(jar_id: JarId) {
    state::with_lore(|l| {
        if l.pending_set.insert(jar_id) {
            l.pending.push_back(jar_id);
        }
    });
}

/// Enqueues occupant-lore refreshes for multiple optional jar ids (deduplicated).
pub fn request_refresh_many(ids: &[Option<JarId>]) {
    let unique = core_lore::dedupe_refresh_ids(ids);
    if unique.is_empty() {
        return;
    }
    state::with_lore(|l| {
        for jar_id in unique {
            if l.pending_set.insert(jar_id) {
                l.pending.push_back(jar_id);
            }
        }
    });
}

/// Computes the sorted visible occupant names currently inside `jar_id` (spec01 §14.1).
///
/// Spectators and dead players are hidden.
#[must_use]
pub fn visible_occupant_names(server: &Server, jar_id: JarId) -> Vec<String> {
    let confirmed = interior::occupants(server, jar_id);
    if confirmed.is_empty() {
        return Vec::new();
    }

    let mut owned: Vec<(String, CoreGameMode, bool)> = Vec::with_capacity(confirmed.len());
    for (player_id, name) in confirmed {
        let Some(player) = server.get_player_by_uuid(state::uuid_from_player_id(player_id)) else {
            continue;
        };
        let mode = convert_game_mode(player.get_gamemode());
        let dead = player.get_health() <= 0.0;
        owned.push((name, mode, dead));
    }

    let snapshots: Vec<Occupant<'_>> = owned
        .iter()
        .map(|(name, game_mode, dead)| Occupant {
            name: name.as_str(),
            game_mode: *game_mode,
            dead: *dead,
        })
        .collect();
    core_lore::visible_occupant_names(&snapshots)
}

// UPSTREAM G6 (kept, plan 16 phase 4: `event.wit:1910-1914`): anvil rename detected by polling
/// Refreshes occupant lore on all jar items carried in `player`'s inventory and ender chest
/// (spec01 §14.2 `refreshPlayer`, called on player join).
pub async fn refresh_player(server: &Server, player: &Player) {
    let mut name_cache: HashMap<JarId, Vec<String>> = HashMap::new();

    // Main inventory (0..36) + offhand (40).
    let mut inv_updates: Vec<(u8, JarId)> = Vec::new();
    let mut stale: Vec<(u8, JarId)> = Vec::new();
    for (slot, stack) in items::inventory_items(player) {
        match items::classify(&stack).await {
            JarClass::Fresh(jar_id) => inv_updates.push((slot, jar_id)),
            JarClass::Stale(jar_id) => stale.push((slot, jar_id)),
            JarClass::NotJar => {}
        }
    }
    // Plan 12 D: an older copy of a recalled jar is deleted on sight.
    for (slot, jar_id) in stale {
        items::purge_stale_slot(player, slot, jar_id).await;
    }
    for (slot, jar_id) in inv_updates {
        crate::doomed::saw(jar_id);
        if !jar_exists(jar_id) {
            continue;
        }
        let names = name_cache
            .entry(jar_id)
            .or_insert_with(|| visible_occupant_names(server, jar_id));
        if let Some(stack) = player.get_inventory_item(slot)
            && items::update_occupants(&stack, names).await
        {
            player.set_inventory_item(slot, Some(stack)).await;
        }
    }

    // Ender chest (0..27).
    for slot in 0..ENDER_CHEST_SLOTS {
        let Some(stack) = player.get_ender_chest_item(slot) else {
            continue;
        };
        let jar_id = match items::classify(&stack).await {
            JarClass::Fresh(id) => id,
            JarClass::Stale(id) => {
                items::purge_stale_ender_slot(player, slot, id).await;
                continue;
            }
            JarClass::NotJar => continue,
        };
        crate::doomed::saw(jar_id);
        if !jar_exists(jar_id) {
            continue;
        }
        let names = name_cache
            .entry(jar_id)
            .or_insert_with(|| visible_occupant_names(server, jar_id));
        if items::update_occupants(&stack, names).await {
            player.set_ender_chest_item(slot, Some(stack)).await;
        }
    }
}

/// Tick phase: drains due occupant-lore refresh requests (≤ 1/jar/20 ticks) and scans at most 4
/// online players per tick (Plan 05 G).
///
/// Performs zero host calls when no refresh is pending or active.
pub async fn tick_lore(server: &Server, budget: &mut Budget) {
    let now = state::current_tick();

    // Step 1: check if there is an active batch; if not, dequeue ready jar ids (throttled 20 ticks).
    let has_active = state::with_lore(|l| l.active_batch.is_some()).unwrap_or(false);
    if !has_active {
        let ready_ids: Vec<JarId> = state::with_lore(|l| {
            if l.pending.is_empty() {
                return Vec::new();
            }
            let mut ready = Vec::new();
            let mut deferred_back = Vec::new();
            while let Some(jar_id) = l.pending.pop_front() {
                let due = match l.last_refresh_tick.get(&jar_id) {
                    None => true,
                    Some(&last) => now.saturating_sub(last) >= REFRESH_COOLDOWN_TICKS,
                };
                if due {
                    l.pending_set.remove(&jar_id);
                    l.last_refresh_tick.insert(jar_id, now);
                    ready.push(jar_id);
                } else {
                    deferred_back.push(jar_id);
                }
            }
            for jar_id in deferred_back {
                l.pending.push_back(jar_id);
            }
            ready
        })
        .unwrap_or_default();

        if ready_ids.is_empty() {
            return;
        }

        // Compute visible occupant names outside any lock (Workflow R2).
        let mut batch_map: HashMap<JarId, Vec<String>> = HashMap::with_capacity(ready_ids.len());
        for jar_id in ready_ids {
            if jar_exists(jar_id) {
                batch_map.insert(jar_id, visible_occupant_names(server, jar_id));
            }
        }
        if batch_map.is_empty() {
            return;
        }
        // Jar items lying on the ground (Java does it in the same refresh, spec01 §14.2 step 4).
        refresh_ground_items(server, &batch_map).await;
        state::with_lore(|l| {
            l.active_batch = Some((batch_map, 0));
        });
    }

    // Step 2: visit at most 4 online players per tick for the active batch.
    let players = tick::cached_players(server);
    if players.is_empty() {
        state::with_lore(|l| {
            l.active_batch = None;
        });
        return;
    }

    let Some((batch_names, start_idx)) =
        state::with_lore(|l| l.active_batch.clone()).flatten()
    else {
        return;
    };

    let mut idx = start_idx;
    let mut visited = 0usize;
    while idx < players.len() && visited < MAX_PLAYERS_PER_TICK && budget.time_left() {
        if let Some(snap) = players.get(idx)
            && let Some(player) = server.get_player_by_uuid(state::uuid_from_player_id(snap.id))
        {
            refresh_player_for_batch(&player, &batch_names).await;
        }
        idx += 1;
        visited += 1;
    }

    state::with_lore(|l| {
        if idx >= players.len() {
            l.active_batch = None;
        } else if let Some((_, cursor)) = l.active_batch.as_mut() {
            *cursor = idx;
        }
    });
}

async fn refresh_player_for_batch(player: &Player, batch: &HashMap<JarId, Vec<String>>) {
    let mut matching_slots: Vec<(u8, JarId)> = Vec::new();
    let mut stale: Vec<(u8, JarId)> = Vec::new();
    for (slot, stack) in items::inventory_items(player) {
        match items::classify(&stack).await {
            JarClass::Fresh(jar_id) => {
                crate::doomed::saw(jar_id);
                if batch.contains_key(&jar_id) {
                    matching_slots.push((slot, jar_id));
                }
            }
            JarClass::Stale(jar_id) => stale.push((slot, jar_id)),
            JarClass::NotJar => {}
        }
    }
    for (slot, jar_id) in stale {
        items::purge_stale_slot(player, slot, jar_id).await;
    }
    for (slot, jar_id) in matching_slots {
        if let Some(names) = batch.get(&jar_id)
            && let Some(stack) = player.get_inventory_item(slot)
            && items::update_occupants(&stack, names).await
        {
            player.set_inventory_item(slot, Some(stack)).await;
        }
    }

    // The item on the cursor (Java `setItemOnCursor`, spec01 §14.2 step 3; plan 16 phase 4, G1:
    // `get-cursor-item` / `set-cursor-item`). A stale copy on the cursor is left to the slot it
    // is put into (the scans purge it there).
    let inventory = player.get_inventory();
    if let Some(stack) = inventory.get_cursor_item()
        && let JarClass::Fresh(jar_id) = items::classify(&stack).await
        && let Some(names) = batch.get(&jar_id)
        && items::update_occupants(&stack, names).await
    {
        inventory.set_cursor_item(Some(stack)).await;
    }

    for slot in 0..ENDER_CHEST_SLOTS {
        let Some(stack) = player.get_ender_chest_item(slot) else {
            continue;
        };
        match items::classify(&stack).await {
            JarClass::Fresh(jar_id) => {
                crate::doomed::saw(jar_id);
                if let Some(names) = batch.get(&jar_id)
                    && items::update_occupants(&stack, names).await
                {
                    player.set_ender_chest_item(slot, Some(stack)).await;
                }
            }
            JarClass::Stale(jar_id) => items::purge_stale_ender_slot(player, slot, jar_id).await,
            JarClass::NotJar => {}
        }
    }
}

/// Half size of the box searched around a ground jar's last known position when its entity's uuid
/// is not known (it may have been pushed or have fallen a little since it was seen).
const GROUND_SEARCH_HALF: f64 = 4.0;

// UPSTREAM I4 (replaced, plan 16 phase 4): `entity.get-item-stack` / `set-item-stack`
/// Refreshes the occupant lore of the jar items of `batch` that lie on the ground. A jar item
/// exists once (older copies are stale and purged), so its ground copy is the item entity of its
/// last sighting: found by uuid when the plugin knows it, else among the item entities around the
/// last position. A jar seen anywhere else, or in an unloaded chunk, is skipped; its lore is
/// rebuilt when it is picked up, as before.
async fn refresh_ground_items(server: &Server, batch: &HashMap<JarId, Vec<String>>) {
    for (jar_id, names) in batch {
        let holder = state::with_repo(|r| r.sighting(*jar_id).map(|s| s.holder.clone())).flatten();
        let Some(Holder::ItemEntity { world, pos, entity }) = holder else {
            continue;
        };
        if !pos.iter().all(|c| c.is_finite()) {
            continue;
        }
        let Some(w) = crate::worlds::by_key(server, &world) else {
            continue;
        };
        #[allow(clippy::cast_possible_truncation)]
        let (cx, cz) = ((pos[0].floor() as i32) >> 4, (pos[2].floor() as i32) >> 4);
        if !w.is_chunk_loaded(cx, cz) {
            continue;
        }
        let by_uuid = entity.and_then(|u| {
            w.get_entity_by_uuid(pumpkin_plugin_api::uuid::Uuid {
                high: (u >> 64) as u64,
                low: u as u64,
            })
        });
        let candidates = match by_uuid {
            Some(e) => vec![e],
            None => {
                let h = GROUND_SEARCH_HALF;
                w.get_entities_in_box((pos[0] - h, pos[1] - h, pos[2] - h), (pos[0] + h, pos[1] + h, pos[2] + h))
                    .into_iter()
                    .filter(|e| matches!(e.get_type(), EntityType::Item))
                    .collect()
            }
        };
        for e in candidates {
            let Some(stack) = e.get_item_stack() else {
                continue;
            };
            if !matches!(items::classify(&stack).await, JarClass::Fresh(id) if id == *jar_id) {
                continue;
            }
            if items::update_occupants(&stack, names).await {
                let applied = e.set_item_stack(stack).await;
                tracing::debug!("ground item of jar {jar_id}: occupant lore refreshed (applied={applied})");
            }
            break;
        }
    }
}

fn jar_exists(jar_id: JarId) -> bool {
    state::with_repo(|r| r.by_id(jar_id).is_some()).unwrap_or(false)
}

const fn convert_game_mode(mode: ApiGameMode) -> CoreGameMode {
    match mode {
        ApiGameMode::Survival => CoreGameMode::Survival,
        ApiGameMode::Creative => CoreGameMode::Creative,
        ApiGameMode::Adventure => CoreGameMode::Adventure,
        ApiGameMode::Spectator => CoreGameMode::Spectator,
    }
}
