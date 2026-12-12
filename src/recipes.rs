//! Shaped crafting recipes, marker conversion, and workstation ingredient protection (Plan H1–H4).

use std::sync::atomic::{AtomicBool, Ordering};

use pumpkin_plugin_api::common::ClickType;
use pumpkin_plugin_api::data_components::DataComponent;
use pumpkin_plugin_api::events::{
    CraftItemEvent, EventHandler, EventPriority, InventoryClickEvent, PlayerJoinEvent,
};
use pumpkin_plugin_api::player::Player;
use pumpkin_plugin_api::recipe::{RecipeCategory, ShapedRecipeBuilder};
use pumpkin_plugin_api::{Context, ItemStack, Screen, Server};
use wiaj_core::item_codec;
use wiaj_core::workstation::{WindowKind, click_feeds_workstation};

use crate::tick::{self, Job};
use crate::{items, state};

/// Shaped recipe id for crafting a blank World Jar (Plan H1).
pub const JAR_RECIPE_ID: &str = "worldinajar:jar";
/// Shaped recipe id for crafting a Jar Portal Side (Plan H1).
pub const PORTAL_SIDE_RECIPE_ID: &str = "worldinajar:portal_side";

/// Vanilla marker item output by the blank jar recipe (unobtainable in survival, unstackable).
const JAR_MARKER_ITEM: &str = "minecraft:knowledge_book";
/// Vanilla marker item output by the portal-side recipe (unobtainable in survival, unstackable).
const PORTAL_SIDE_MARKER_ITEM: &str = "minecraft:debug_stick";

static RECIPES_REGISTERED: AtomicBool = AtomicBool::new(false);

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
enum MarkerKind {
    Jar,
    PortalSide,
}

// UPSTREAM I10 (kept, plan 16 phase 4: `recipe.wit:79-85` has no unregister): plugin recipes
// cannot be unregistered, /reload wipes them
/// Returns whether recipe registration succeeded during `on_load` (used by selftest).
#[must_use]
pub fn recipes_registered() -> bool {
    RECIPES_REGISTERED.load(Ordering::Relaxed)
}

// UPSTREAM I9 (kept, plan 16 phase 4: host `recipe.rs:51-53` keeps id + count only): recipe
// output loses components: marker items + sweep
/// Registers both shaped crafting recipes in `on_load` (Plan H1).
pub async fn register_recipes(server: &Server) -> Result<(), String> {
    let manager = server.get_recipe_manager();

    let jar_recipe = ShapedRecipeBuilder::new(JAR_RECIPE_ID, ItemStack::new(JAR_MARKER_ITEM, 1))
        .pattern(item_codec::JAR_RECIPE_PATTERN)
        .key(
            item_codec::JAR_RECIPE_INGREDIENT_KEY,
            item_codec::JAR_RECIPE_INGREDIENT,
        )
        .category(RecipeCategory::Misc);

    manager
        .register(jar_recipe)
        .await.map_err(|err| format!("Failed to register recipe '{JAR_RECIPE_ID}': {err}"))?;

    let portal_recipe = ShapedRecipeBuilder::new(
        PORTAL_SIDE_RECIPE_ID,
        ItemStack::new(PORTAL_SIDE_MARKER_ITEM, 1),
    )
    .pattern(item_codec::PORTAL_RECIPE_PATTERN)
    .key(
        item_codec::PORTAL_RECIPE_INGREDIENT_KEY,
        item_codec::PORTAL_RECIPE_INGREDIENT,
    )
    .category(RecipeCategory::Misc);

    manager
        .register(portal_recipe)
        .await.map_err(|err| format!("Failed to register recipe '{PORTAL_SIDE_RECIPE_ID}': {err}"))?;

    RECIPES_REGISTERED.store(true, Ordering::Relaxed);
    Ok(())
}

fn marker_kind_from_key(key: &str) -> Option<MarkerKind> {
    let stripped = key.strip_prefix("minecraft:").unwrap_or(key);
    match stripped {
        "knowledge_book" | JAR_RECIPE_ID => Some(MarkerKind::Jar),
        "debug_stick" | PORTAL_SIDE_RECIPE_ID => Some(MarkerKind::PortalSide),
        _ => None,
    }
}

async fn has_any_custom_data(stack: &ItemStack) -> bool {
    stack
        .get_components()
        .await.iter()
        .any(|c| c.component == DataComponent::CustomData)
}

async fn unmodified_marker_kind(stack: &ItemStack) -> Option<MarkerKind> {
    let kind = marker_kind_from_key(&stack.get_registry_key().await)?;
    if stack.get_custom_name().await.is_some() || has_any_custom_data(stack).await {
        return None;
    }
    Some(kind)
}

/// Scans `player`'s inventory (`0..36` + offhand) and replaces unmodified marker items with real
/// jar or portal-side items (Plan H2).
pub async fn convert_markers(player: &Player) -> u32 {
    let mut to_replace: Vec<(u8, MarkerKind)> = Vec::new();
    for (slot, stack) in items::inventory_items(player) {
        if let Some(kind) = unmodified_marker_kind(&stack).await {
            to_replace.push((slot, kind));
        }
    }

    let mut converted: u32 = 0;
    for (slot, kind) in to_replace {
        let replacement = match kind {
            MarkerKind::Jar => items::make_blank_jar().await,
            MarkerKind::PortalSide => items::make_portal_side().await,
        };
        player.set_inventory_item(slot, Some(replacement)).await;
        converted = converted.saturating_add(1);
    }
    converted
}

fn screen_to_window_kind(window_type: Option<Screen>) -> WindowKind {
    match window_type {
        None => WindowKind::PlayerInventory,
        Some(Screen::Crafting) => WindowKind::Crafting,
        Some(Screen::Crafter3x3) => WindowKind::Crafter3x3,
        Some(Screen::Anvil) => WindowKind::Anvil,
        Some(Screen::Grindstone) => WindowKind::Grindstone,
        Some(Screen::Smithing) => WindowKind::Smithing,
        Some(Screen::Stonecutter) => WindowKind::Stonecutter,
        Some(Screen::Loom) => WindowKind::Loom,
        Some(Screen::CartographyTable) => WindowKind::CartographyTable,
        Some(_) => WindowKind::Other,
    }
}

async fn is_protected_item(stack: &ItemStack) -> bool {
    items::is_jar(stack).await || items::is_portal_side(stack).await
}

async fn is_protected_opt(stack: Option<&ItemStack>) -> bool {
    match stack {
        Some(s) => is_protected_item(s).await,
        None => false,
    }
}

struct CraftMarkerTrigger;

// UPSTREAM G7 (kept, plan 16 phase 4: `entity/player.rs:7759-7763`): CraftItemEvent.recipe_id is
// the clicked item key
impl EventHandler<CraftItemEvent> for CraftMarkerTrigger {
    async fn handle(&self, _server: Server, wiaj_event: pumpkin_plugin_api::events::EventRef<'_, CraftItemEvent>) {
        let Ok(event) = wiaj_event.get() else { return };
        let wiaj_out: CraftItemEvent = async move {
        if marker_kind_from_key(&event.recipe_id).is_some() {
            let pid = state::player_id_from_uuid(event.player.get_id());
            tick::run_later(1, Job::ConvertMarkers(pid));
            tick::run_later(3, Job::ConvertMarkers(pid));
        }
        event
    }
        .await;
        let _ = wiaj_event.set(wiaj_out);
    }
}

struct JoinMarkerTrigger;

impl EventHandler<PlayerJoinEvent> for JoinMarkerTrigger {
    async fn handle(&self, _server: Server, wiaj_event: pumpkin_plugin_api::events::EventRef<'_, PlayerJoinEvent>) {
        let Ok(event) = wiaj_event.get() else { return };
        let wiaj_out: PlayerJoinEvent = async move {
        let pid = state::player_id_from_uuid(event.player.get_id());
        tick::run_later(20, Job::ConvertMarkers(pid));
        event
    }
        .await;
        let _ = wiaj_event.set(wiaj_out);
    }
}

struct InventoryGuardAndMarkerTrigger;

impl EventHandler<InventoryClickEvent> for InventoryGuardAndMarkerTrigger {
    async fn handle(&self, _server: Server, wiaj_event: pumpkin_plugin_api::events::EventRef<'_, InventoryClickEvent>) {
        let Ok(mut event) = wiaj_event.get() else { return };
        let was_cancelled = event.cancelled;
        let wiaj_out: InventoryClickEvent = async move {
        // H4: prevent jar and portal-side items from entering workstation ingredient slots.
        let window = screen_to_window_kind(event.window_type);
        let shift = matches!(
            event.click_type,
            ClickType::ShiftLeft | ClickType::ShiftRight
        );
        if click_feeds_workstation(window, i32::from(event.raw_slot), shift) {
            let clicked_protected = is_protected_opt(event.clicked_item.as_ref()).await;
            let cursor_protected = is_protected_opt(event.cursor.as_ref()).await;
            let hotbar_protected = event.click_type == ClickType::NumberKey
                && (0..9).contains(&event.hotbar_button)
                && is_protected_opt(
                    event
                        .player
                        .get_inventory_item(event.hotbar_button as u8)
                        .as_ref(),
                )
                .await;
            if clicked_protected || cursor_protected || hotbar_protected {
                event.cancelled = true;
                return event;
            }
        }

        // H3(b): schedule marker conversion when a marker stack is clicked or held on cursor.
        let clicked_marker = match event.clicked_item.as_ref() {
            Some(s) => unmodified_marker_kind(s).await.is_some(),
            None => false,
        };
        let cursor_marker = match event.cursor.as_ref() {
            Some(s) => unmodified_marker_kind(s).await.is_some(),
            None => false,
        };
        if clicked_marker || cursor_marker {
            let pid = state::player_id_from_uuid(event.player.get_id());
            tick::run_later(1, Job::ConvertMarkers(pid));
            tick::run_later(3, Job::ConvertMarkers(pid));
        }

        event
    }
        .await;
        // The host's write-back clears `clicked-item` and `cursor` for every later handler
        // (UPSTREAM G2): write back only a new cancel, the one field these handlers change.
        if wiaj_out.cancelled && !was_cancelled {
            let _ = wiaj_event.set(wiaj_out);
        }
    }
}

/// Registers recipe marker triggers (H3) and workstation ingredient guard (H4) events.
///
/// Registration modes:
/// - `CraftItemEvent` and `PlayerJoinEvent`: `blocking = false` (host still delivers full event
///   data and awaits completion, but skips writing event fields back to the host).
/// - `InventoryClickEvent`: `blocking = true` (required by H4 to write `event.cancelled = true`
///   back to the host; H3(b) shares this single handler to avoid a second WASM round-trip).
pub fn register_events(context: &Context) -> Result<(), String> {
    context
        .register_event_handler::<CraftItemEvent, _>(
            CraftMarkerTrigger,
            EventPriority::Normal,
            false,
        );

    context
        .register_event_handler::<PlayerJoinEvent, _>(
            JoinMarkerTrigger,
            EventPriority::Normal,
            false,
        );

    context
        .register_event_handler::<InventoryClickEvent, _>(
            InventoryGuardAndMarkerTrigger,
            EventPriority::High,
            true,
        );

    Ok(())
}
