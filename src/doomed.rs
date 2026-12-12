//! Deletion of jars whose item vanished after a failed combination (Plan 06 D1–D3,
//! spec03 §A.33 `checkDeletedNextTick` / `itemExists`, §A.34 `deleteJar`).
//!
//! Java deleted such a jar at once when no loaded copy of its item could be found. The Pumpkin
//! API cannot enumerate item entities or containers cheaply, so a negative answer only puts the
//! jar on the persisted **doomed list** (`wiaj_core::doomed`) for [`GRACE_TICKS`] ticks. Any time
//! the plugin sees an item with the jar id ([`saw`]) the jar is taken off the list; a jar nobody
//! saw is deleted when the grace period ends, after one final inventory search. This is
//! deliberately more conservative than Java: a jar is never deleted while its item may still
//! exist somewhere the plugin cannot look yet.

use pumpkin_plugin_api::Server;
use tracing::{debug, info};
use wiaj_core::doomed::GRACE_TICKS;
use wiaj_core::ids::JarId;

use crate::tick::Budget;
use crate::{hooks, interior, items, state};

/// Slots searched per online player: storage `0..36`, armor `36..40`, offhand `40`.
const PLAYER_SLOTS: u8 = 41;
/// Ender chest slots.
const ENDER_SLOTS: u8 = 27;
/// Doomed countdowns are advanced every this many ticks.
const TICK_INTERVAL: u64 = 20;

/// The plugin saw an item carrying jar id `id`: the jar is no longer doomed (Plan 06 D2).
///
/// Cheap: one repository lock and an emptiness test when nothing is doomed.
pub fn saw(id: JarId) {
    let removed = state::with_repo(|r| r.doom_remove(id)).unwrap_or(false);
    if removed {
        info!("jar {id}: item seen again, no longer scheduled for deletion");
    }
}

/// Whether a jar item with id `id` exists in anything the API can read now: every online
/// player's inventory (storage, armor, offhand) and ender chest (spec03 §A.33 step 1; item
/// entities and containers in loaded chunks cannot be enumerated and are covered by the doomed
/// grace period instead).
#[must_use]
pub async fn item_exists(server: &Server, id: JarId) -> bool {
    for player in server.get_all_players() {
        for slot in 0..PLAYER_SLOTS {
            if let Some(stack) = player.get_inventory_item(slot)
                && items::jar_id(&stack).await == Some(id)
            {
                return true;
            }
        }
        for slot in 0..ENDER_SLOTS {
            if let Some(stack) = player.get_ender_chest_item(slot)
                && items::jar_id(&stack).await == Some(id)
            {
                return true;
            }
        }
    }
    false
}

/// `Job::CheckDeleted(id)` (spec03 §A.33): if the id is not reserved again, the record exists,
/// is not placed and no item is found, the jar goes on the doomed list.
pub async fn check_deleted(server: &Server, id: JarId) {
    if hooks::is_reserved(id) {
        return;
    }
    let Some(rec) = state::with_repo(|r| r.by_id(id).cloned()).flatten() else {
        return;
    };
    if rec.placed() {
        return;
    }
    if item_exists(server, id).await {
        debug!("jar {id}: item found in an online inventory; not doomed");
        saw(id);
        return;
    }
    let added = state::with_repo(|r| r.doom_add(id, GRACE_TICKS)).unwrap_or(false);
    if added {
        info!(
            "jar {id}: no item found in any online inventory; the jar is deleted in {GRACE_TICKS} ticks unless its item is seen"
        );
    }
}

/// `deleteJar(id)` (spec03 §A.34), steps in order: record lookup, spectator hook, repository
/// removal, preview hook, interior destruction (occupants are ejected), log line.
pub async fn delete_jar(server: &Server, id: JarId) {
    let Some(jar) = state::with_repo(|r| r.by_id(id).cloned()).flatten() else {
        return;
    };
    hooks::spectator::deleted(server, &jar).await;
    let _ = state::with_repo(|r| r.remove(id));
    hooks::preview::remove(id);
    interior::destroy(server, &jar).await;
    info!("Deleted jar world {id}.");
}

/// Tick phase: every 20 ticks advances the doomed countdowns; a jar whose grace period ended is
/// searched for one last time and deleted when nobody saw it.
///
/// Costs one repository lock per 20 ticks when nothing is doomed.
pub async fn tick_doomed(server: &Server, _budget: &mut Budget) {
    if !state::current_tick().is_multiple_of(TICK_INTERVAL) {
        return;
    }
    let expired = state::with_repo(|r| r.doom_advance(TICK_INTERVAL)).unwrap_or_default();
    for id in expired {
        let still_orphan = state::with_repo(|r| r.by_id(id).is_some_and(|rec| !rec.placed()))
            .unwrap_or(false);
        if !still_orphan || hooks::is_reserved(id) {
            continue;
        }
        if item_exists(server, id).await {
            info!("jar {id}: item found at the end of the grace period; kept");
            continue;
        }
        delete_jar(server, id).await;
    }
}
