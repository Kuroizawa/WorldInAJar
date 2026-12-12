//! Jar-item occupant lore refresh service (Plan 05 G, spec01 §14).
//!
//! Tracks refresh requests triggered by interior session changes, throttles refreshes to at most
//! once per jar per 20 ticks, and updates jar items across online players' inventories and ender
//! chests at a bounded rate of at most 4 players per tick.

use std::collections::HashMap;

use pumpkin_plugin_api::common::GameMode as ApiGameMode;
use pumpkin_plugin_api::{Player, Server};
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

// UPSTREAM G6: anvil rename detected by polling (missing)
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

// UPSTREAM I4: lore of ground items cannot be refreshed (v0.2 entity.set-item-stack)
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
