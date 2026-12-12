//! Jar and portal-side item factories, persistent-data readers, and inventory helpers (Plan G1–G4).

use pumpkin_plugin_api::data_components::DataComponent;
use pumpkin_plugin_api::player::Player;
use pumpkin_plugin_api::{ItemStack, PersistentDataHolder};
use tracing::debug;
use wiaj_core::assembly::JarAssembly;
use wiaj_core::ids::JarId;
use wiaj_core::item_codec::{self, JarClass};
use wiaj_core::lore;

use crate::{state, text};

/// Hotbar + main inventory slot count (slots `0..36`).
const PLAYER_STORAGE_SLOTS: u8 = 36;
/// Offhand slot index in Pumpkin's player inventory (`player.rs` / skill §8).
const OFFHAND_SLOT: u8 = 40;

fn local_key(namespaced: &str) -> &str {
    namespaced
        .strip_prefix(item_codec::NAMESPACE)
        .and_then(|rest| rest.strip_prefix(':'))
        .unwrap_or(namespaced)
}

/// Builds a fresh jar [`ItemStack`] carrying custom data, display name, lore, and `MaxStackSize = 1`.
///
/// `ItemStack` handles cannot be cloned; call this factory whenever a fresh stack is needed.
#[must_use]
pub async fn make_jar(
    id: Option<JarId>,
    assembly: &JarAssembly,
    scale: i32,
    occupants: &[String],
    name: Option<&str>,
) -> ItemStack {
    // Plan 12 D: the item carries the record's current epoch.
    let epoch = id
        .and_then(|jar| state::with_repo(|r| r.epoch(jar)).flatten())
        .unwrap_or(0);
    make_jar_with_epoch(id, assembly, scale, occupants, name, epoch).await
}

/// [`make_jar`] with an explicit item epoch (written only when above `0`, so items of jars that
/// were never recalled are byte-identical to the ones made before plan 12).
#[must_use]
pub async fn make_jar_with_epoch(
    id: Option<JarId>,
    assembly: &JarAssembly,
    scale: i32,
    occupants: &[String],
    name: Option<&str>,
    epoch: u32,
) -> ItemStack {
    let normalized = assembly
        .normalized()
        .unwrap_or_else(|_| JarAssembly::single());

    let stack = ItemStack::new(item_codec::JAR_MATERIAL, 1);

    let display = item_codec::display_name(&normalized, name);
    stack.set_custom_name(Some(text::legacy(&display))).await;

    let lore_lines: Vec<_> = lore::lore(id, &normalized, occupants)
        .into_iter()
        .map(|line| text::legacy(&line))
        .collect();
    stack.set_lore(lore_lines).await;

    stack.set_component(
        DataComponent::MaxStackSize,
        vec![item_codec::JAR_MAX_STACK_SIZE as u8],
    ).await;

    let ns = item_codec::NAMESPACE;
    stack.set_byte(ns, local_key(item_codec::KEY_ITEM), 1).await;
    stack.set_int(ns, local_key(item_codec::KEY_WIDTH), normalized.width()).await;
    stack.set_int(ns, local_key(item_codec::KEY_DEPTH), normalized.depth()).await;
    // Spec01 §13.2: jar_scale is stored unclamped on write, clamped on read.
    stack.set_int(ns, local_key(item_codec::KEY_SCALE), scale).await;
    stack.set_int_array(
        ns,
        local_key(item_codec::KEY_PARTS),
        item_codec::encode_parts(&normalized),
    ).await;
    stack.set_int(
        ns,
        local_key(item_codec::KEY_PARTS_VERSION),
        item_codec::PARTS_FORMAT_VERSION,
    ).await;
    if let Some(jar_id) = id {
        stack.set_string(ns, local_key(item_codec::KEY_ID), &jar_id.to_string()).await;
        if epoch > 0
            && let Ok(raw) = i32::try_from(epoch)
        {
            stack.set_int(ns, local_key(item_codec::KEY_EPOCH), raw).await;
        }
    }

    stack
}

/// Builds a fresh blank (unbound) single-cell jar using the current configured `jar.scale`.
#[must_use]
pub async fn make_blank_jar() -> ItemStack {
    let scale = item_codec::clamp_item_scale(state::config().jar.scale);
    make_jar(None, &JarAssembly::single(), scale, &[], None).await
}

/// Builds a fresh Jar Portal Side [`ItemStack`].
///
/// Per spec01 §13.6, `MaxStackSize` is NOT overridden (portal sides stack normally).
#[must_use]
pub async fn make_portal_side() -> ItemStack {
    let stack = ItemStack::new(item_codec::PORTAL_SIDE_MATERIAL, 1);
    stack.set_custom_name(Some(text::legacy(item_codec::PORTAL_SIDE_NAME))).await;
    stack.set_lore(vec![text::legacy(item_codec::PORTAL_SIDE_LORE)]).await;
    stack.set_bool(
        item_codec::NAMESPACE,
        local_key(item_codec::KEY_PORTAL_SIDE),
        true,
    ).await;
    stack
}

/// Returns `true` if `stack` carries WorldInAJar's jar custom data (one host call; ignores material).
#[must_use]
pub async fn is_jar(stack: &ItemStack) -> bool {
    stack.has_custom_data(item_codec::NAMESPACE.to_owned(), local_key(item_codec::KEY_PARTS).to_owned()).await
}

/// Returns `true` if `stack` carries WorldInAJar's portal-side custom data (ignores material).
#[must_use]
pub async fn is_portal_side(stack: &ItemStack) -> bool {
    stack
        .get_bool(
            item_codec::NAMESPACE,
            local_key(item_codec::KEY_PORTAL_SIDE),
        )
        .await.unwrap_or(false)
}

/// The jar id stored on a jar item, whatever its epoch (`None` if unbound, invalid, or not a jar).
pub async fn stored_jar_id(stack: &ItemStack) -> Option<JarId> {
    if !is_jar(stack).await {
        return None;
    }
    let raw = stack.get_string(item_codec::NAMESPACE, local_key(item_codec::KEY_ID)).await?;
    JarId::parse(&raw)
}

/// The epoch stored on a jar item (`0` when absent).
#[must_use]
pub async fn item_epoch(stack: &ItemStack) -> u32 {
    item_codec::item_epoch_from_int(stack.get_int(item_codec::NAMESPACE, local_key(item_codec::KEY_EPOCH)).await)
}

/// **The** place that recognizes a jar item (plan 12 D): [`JarClass::Fresh`] for a valid item of
/// a bound jar, [`JarClass::Stale`] for an older copy of a jar that was recalled since (it must
/// never act as the jar), [`JarClass::NotJar`] for everything else (also blank jars: they have no
/// id; use [`is_jar`] for those).
///
/// Cost: the structural check and the id read (2 host calls, as before) plus one more read of the
/// epoch **only** for a jar whose record was recalled at least once.
#[must_use]
pub async fn classify(stack: &ItemStack) -> JarClass {
    classify_with(stack, |id| state::with_repo(|r| r.epoch(id)).flatten()).await
}

/// [`classify`] with an explicit record-epoch lookup (`None` = unknown jar), for tests.
#[must_use]
pub async fn classify_with(stack: &ItemStack, record_epoch: impl FnOnce(JarId) -> Option<u32>) -> JarClass {
    let Some(id) = stored_jar_id(stack).await else {
        return JarClass::NotJar;
    };
    match record_epoch(id) {
        // Never recalled (or unknown): nothing can be stale, skip the extra read.
        None | Some(0) => JarClass::Fresh(id),
        Some(record) => item_codec::classify_epoch(id, item_epoch(stack).await, Some(record)),
    }
}

/// Why an item of class `class` may not be placed (plan 12 D): an older copy of a recalled jar is
/// refused with `§cThis jar was recalled by its owner.` (and deleted by the caller).
#[must_use]
pub fn placement_refusal(class: JarClass) -> Option<&'static str> {
    match class {
        JarClass::Stale(_) => Some(text::msg::JAR_RECALLED_STALE),
        JarClass::Fresh(_) | JarClass::NotJar => None,
    }
}

/// [`jar_id`] of an optional stack (`None` for no stack).
pub async fn jar_id_opt(stack: Option<&ItemStack>) -> Option<JarId> {
    match stack {
        Some(s) => jar_id(s).await,
        None => None,
    }
}

/// Returns the bound [`JarId`] of a **valid** jar item, or `None` if unbound, invalid, stale or
/// not a jar. A stale copy is invisible to every caller (it can never be placed, tracked,
/// inserted or counted as seen); callers that own the slot additionally [`purge_stale`] it.
#[must_use]
pub async fn jar_id(stack: &ItemStack) -> Option<JarId> {
    classify(stack).await.fresh_id()
}

/// Returns the clamped scale (`8..=256`) stored on a jar item, falling back to config `jar.scale`.
#[must_use]
pub async fn jar_scale(stack: &ItemStack) -> i32 {
    let fallback = item_codec::clamp_item_scale(state::config().jar.scale);
    if !is_jar(stack).await {
        return fallback;
    }
    stack
        .get_int(item_codec::NAMESPACE, local_key(item_codec::KEY_SCALE))
        .await.map_or(fallback, item_codec::clamp_item_scale)
}

/// Decodes the [`JarAssembly`] from a jar item's custom data, logging at debug on invalid data.
#[must_use]
pub async fn jar_assembly(stack: &ItemStack) -> Option<JarAssembly> {
    if !is_jar(stack).await {
        return None;
    }
    let ns = item_codec::NAMESPACE;
    let version = stack.get_int(ns, local_key(item_codec::KEY_PARTS_VERSION)).await;
    let encoded = stack.get_int_array(ns, local_key(item_codec::KEY_PARTS)).await;
    let width = stack.get_int(ns, local_key(item_codec::KEY_WIDTH)).await;
    let depth = stack.get_int(ns, local_key(item_codec::KEY_DEPTH)).await;
    // Java `JarItems.assembly` (spec01 §13.5): v2 tuples, legacy 4-int tuples, width x depth.
    let decoded = item_codec::decode_item_assembly(version, encoded.as_deref(), width, depth);
    if decoded.is_none() {
        debug!("Invalid jar_parts (version {version:?}) on jar item stack");
    }
    decoded
}

/// Returns the plain text of an item's custom name, if set.
#[must_use]
pub async fn custom_name_plain(stack: &ItemStack) -> Option<String> {
    stack.get_custom_name().await.map(|tc| tc.get_text())
}

/// Returns the user-set anvil custom name for a jar item, or `None` if unnamed / default display
/// name / blank (Plan 05 C1, F2, spec03 §A.22).
#[must_use]
pub async fn effective_custom_name(stack: &ItemStack, assembly: &JarAssembly) -> Option<String> {
    let plain = custom_name_plain(stack).await?;
    if plain.trim().is_empty() {
        return None;
    }
    let normalized = assembly
        .normalized()
        .unwrap_or_else(|_| JarAssembly::single());
    let default_name = item_codec::display_name(&normalized, None);
    if plain == default_name {
        None
    } else {
        Some(plain)
    }
}

/// Returns `true` if `stack` is absent, has zero count, or is air.
#[must_use]
pub async fn is_empty_stack(stack: Option<&ItemStack>) -> bool {
    match stack {
        None => true,
        Some(s) => {
            if s.get_count().await == 0 {
                return true;
            }
            let key = s.get_registry_key().await;
            key == "air" || key == "minecraft:air"
        }
    }
}

/// Returns the item's registry key stripped of any `"minecraft:"` prefix.
#[must_use]
pub async fn normalized_item_key(stack: &ItemStack) -> String {
    let key = stack.get_registry_key().await;
    key.strip_prefix("minecraft:").unwrap_or(&key).to_owned()
}

/// Updates the occupant-list lore on a bound jar item if it changed (spec01 §13.4, Plan 05 G).
///
/// Returns `true` if `stack` was mutated and should be written back to its inventory slot.
pub async fn update_occupants(stack: &ItemStack, occupants: &[String]) -> bool {
    let Some(id) = jar_id(stack).await else {
        return false;
    };
    let Some(assembly) = jar_assembly(stack).await else {
        return false;
    };
    let current_lore: Vec<String> = stack
        .get_lore()
        .await
        .into_iter()
        .map(|tc| tc.get_text())
        .collect();
    let current_ref = if current_lore.is_empty() {
        None
    } else {
        Some(current_lore.as_slice())
    };
    let Some(updated) = lore::updated_lore_if_changed(Some(id), &assembly, occupants, current_ref)
    else {
        return false;
    };
    let components: Vec<_> = updated.into_iter().map(|line| text::legacy(&line)).collect();
    stack.set_lore(components).await;
    true
}

/// Consumes one item from `player`'s main hand in every game mode (spec03 §A.29 step 5).
pub async fn consume_main_hand(player: &Player) {
    use pumpkin_plugin_api::common::Hand;

    let Some(stack) = player.get_item_in_hand(Hand::Right) else {
        return;
    };
    let count = stack.get_count().await;
    if count <= 1 {
        player.set_item_in_hand(Hand::Right, None).await;
    } else {
        stack.set_count(count - 1).await;
        player.set_item_in_hand(Hand::Right, Some(stack)).await;
    }
}

/// Serializes a live [`ItemStack`] into a persistent [`wiaj_core::deferred::ItemBlob`] (Plan 05 B2).
#[must_use]
pub async fn item_stack_to_blob(stack: &ItemStack) -> wiaj_core::deferred::ItemBlob {
    let components = stack
        .get_components()
        .await
        .into_iter()
        .map(|dcv| (crate::deferred::data_component_name(dcv.component).to_owned(), dcv.value))
        .collect();
    wiaj_core::deferred::ItemBlob {
        key: stack.get_registry_key().await,
        count: stack.get_count().await,
        components,
    }
}

// UPSTREAM I5 (replaced, plan 16 phase 4): native `player-inventory.give-item`.
/// Gives `stack` to `player` with the host's vanilla insertion (`give-item`, no drop). A jar has a
/// stack size of 1, so it lands in the first empty slot in `0..36` (hotbar first), the order the
/// old slot scan used. Returns the stack when the storage inventory is full (nothing changed).
pub async fn give_stack(player: &Player, stack: ItemStack) -> Option<ItemStack> {
    player.get_inventory().give_item(stack, false).await
}

/// Builds an item with `make` and gives it to `player` ([`give_stack`]).
///
/// Returns `false` if the player's storage inventory is full; the built item is discarded then
/// (the callers build items that carry no state: a blank jar).
pub async fn give(player: &Player, make: impl AsyncFn() -> ItemStack) -> bool {
    give_stack(player, make().await).await.is_none()
}

/// Reads slots `0..36` plus offhand (`40`), performing exactly one host call per slot.
///
/// (v0.1 took a callback; item checks are async in v0.2, so the caller loops over the result.)
pub fn inventory_items(player: &Player) -> Vec<(u8, ItemStack)> {
    let mut out = Vec::new();
    for slot in (0..PLAYER_STORAGE_SLOTS).chain(std::iter::once(OFFHAND_SLOT)) {
        if let Some(stack) = player.get_inventory_item(slot) {
            out.push((slot, stack));
        }
    }
    out
}

/// Replaces the stale jar copy in player inventory `slot` with nothing (plan 12 D: a stale copy is
/// deleted on sight). Logs once per copy. `slot` is a player inventory slot (`0..41`).
pub async fn purge_stale_slot(player: &Player, slot: u8, jar: JarId) {
    player.set_inventory_item(slot, None).await;
    debug!("stale copy of jar {jar} removed from {} (slot {slot})", player.get_name());
}

/// Same for an ender chest slot.
pub async fn purge_stale_ender_slot(player: &Player, slot: u8, jar: JarId) {
    player.set_ender_chest_item(slot, None).await;
    debug!("stale copy of jar {jar} removed from the ender chest of {} (slot {slot})", player.get_name());
}
