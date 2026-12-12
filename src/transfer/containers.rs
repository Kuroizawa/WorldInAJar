//! Putting stacks into containers through the container API (Plan 08 C1, A4.4).
//!
//! * [`insert_stack`] — the generic "merge into equal stacks, then fill empty slots" insertion
//!   over any slot-addressed container (hopper, chest, player inventory, ender chest), driven by
//!   the pure planner [`wiaj_core::container_merge::plan_insert`].
//! * [`insert_into_attached_hoppers`] — spec03 §B.9: the hoppers touching the inside of a jar's
//!   portal wall.
//!
//! Hand-over rule (R9): the incoming stack is only consumed when its items really were written
//! into the container; whatever did not fit is returned as the remainder (same handle, count
//! reduced) and is the caller's responsibility.

use std::collections::HashMap;
use std::time::{Duration, Instant};

use pumpkin_plugin_api::block_entity::BlockEntityType;
use pumpkin_plugin_api::data_components::DataComponent;
use pumpkin_plugin_api::item_stack::DataComponentValue;
use pumpkin_plugin_api::world::BlockPos;
use pumpkin_plugin_api::{ItemStack, Server};
use tracing::debug;
use wiaj_core::assembly::Cell;
use wiaj_core::container_merge::{SlotOp, SlotView, effective_max, parse_max_stack_component, plan_insert};
use wiaj_core::layout::CellLayout;
use wiaj_core::portal_geometry::PortalAttachmentGeometry;
use wiaj_core::record::JarRecord;

use crate::interior::{palette, world};
use crate::items;

/// Wall-clock cap of one hopper search (a scale-256 wall has 65k positions).
const HOPPER_SEARCH_BUDGET: Duration = Duration::from_millis(4);
/// Positions examined between two clock reads.
const HOPPER_CLOCK_STRIDE: usize = 256;

/// The `max_stack_size` component of `components`, if the stack carries one.
fn max_stack_component(components: &[DataComponentValue]) -> Option<u8> {
    components
        .iter()
        .find(|c| c.component == DataComponent::MaxStackSize)
        .and_then(|c| parse_max_stack_component(&c.value))
}

/// The stack size limit that applies to `stack` (honours the `max_stack_size` component, which
/// the host's `get_max_count` ignores).
#[must_use]
pub async fn stack_limit(stack: &ItemStack, components: &[DataComponentValue]) -> u8 {
    effective_max(stack.get_max_count().await, max_stack_component(components))
}

fn components_equal(a: &[DataComponentValue], b: &[DataComponentValue]) -> bool {
    a.len() == b.len()
        && a.iter()
            .all(|av| b.iter().any(|bv| bv.component == av.component && bv.value == av.value))
}

/// A slot-addressed container for [`insert_stack`]: reads are copies (sync host reads), writes
/// are async host calls in API v0.2 (v0.1 took a pair of closures).
#[allow(async_fn_in_trait, reason = "used generically, never as a trait object")]
pub trait SlotStore {
    /// A copy of the stack in `slot`.
    fn get(&self, slot: u32) -> Option<ItemStack>;
    /// Writes `stack` into `slot`.
    async fn set(&self, slot: u32, stack: Option<ItemStack>);
}

impl SlotStore for pumpkin_plugin_api::block_entity::ContainerBlockEntity {
    fn get(&self, slot: u32) -> Option<ItemStack> {
        self.get_stack(slot)
    }
    async fn set(&self, slot: u32, stack: Option<ItemStack>) {
        self.set_stack(slot, stack).await;
    }
}

impl SlotStore for pumpkin_plugin_api::inventory_wit::Inventory {
    fn get(&self, slot: u32) -> Option<ItemStack> {
        self.get_item(slot)
    }
    async fn set(&self, slot: u32, stack: Option<ItemStack>) {
        self.set_item(slot, stack).await;
    }
}

/// The storage slots `0..36` of a player's own inventory.
pub struct PlayerSlots<'a>(pub &'a pumpkin_plugin_api::Player);

impl SlotStore for PlayerSlots<'_> {
    fn get(&self, slot: u32) -> Option<ItemStack> {
        u8::try_from(slot).ok().and_then(|s| self.0.get_inventory_item(s))
    }
    async fn set(&self, slot: u32, stack: Option<ItemStack>) {
        if let Ok(s) = u8::try_from(slot) {
            self.0.set_inventory_item(s, stack).await;
        }
    }
}

/// Inserts `stack` into a container of `size` slots addressed through `store`.
///
/// Equal stacks are topped up first (respecting the stack size limit), then empty slots are
/// filled. Returns the remainder (`None` = everything was accepted). The `set` closure receives
/// slot writes; `get` must return copies (as every container read does).
pub async fn insert_stack(
    size: u32,
    store: &impl SlotStore,
    stack: ItemStack,
) -> Option<ItemStack> {
    let count = stack.get_count().await;
    if count == 0 || size == 0 {
        return Some(stack);
    }
    let key = stack.get_registry_key().await;
    let components = stack.get_components().await;
    let max = stack_limit(&stack, &components).await;

    let mut held: Vec<Option<ItemStack>> = Vec::new();
    let mut views: Vec<SlotView> = Vec::new();
    for slot in 0..size {
        let current = store.get(slot);
        let view = match &current {
            None => SlotView::empty(),
            Some(s) if items::is_empty_stack(Some(s)).await => SlotView::empty(),
            Some(s) => {
                // Equality is only needed when stacks can merge at all.
                let matches = max > 1
                    && s.get_registry_key().await == key
                    && components_equal(&s.get_components().await, &components);
                SlotView {
                    empty: false,
                    matches,
                    count: u32::from(s.get_count().await),
                }
            }
        };
        views.push(view);
        held.push(current);
    }

    let plan = plan_insert(&views, u32::from(count), u32::from(max));
    let mut remaining = u32::from(count);
    let mut place: Option<(u32, u32)> = None;
    for op in &plan.ops {
        match *op {
            SlotOp::TopUp { slot, new_count } => {
                let Some(Some(existing)) = usize::try_from(slot).ok().and_then(|i| held.get_mut(i)).map(Option::take)
                else {
                    continue;
                };
                let Ok(new_u8) = u8::try_from(new_count) else {
                    continue;
                };
                let added = u32::from(new_u8).saturating_sub(u32::from(existing.get_count().await));
                existing.set_count(new_u8).await;
                store.set(slot, Some(existing)).await;
                remaining = remaining.saturating_sub(added);
            }
            SlotOp::Place { slot, count: put } => {
                // The incoming handle can only be written once: a single placement of the whole
                // remainder. A stack larger than its limit (creative / commands) is not split.
                if place.is_none() && put == remaining {
                    place = Some((slot, put));
                }
            }
        }
    }
    if let Some((slot, put)) = place
        && let Ok(put_u8) = u8::try_from(put)
    {
        stack.set_count(put_u8).await;
        store.set(slot, Some(stack)).await;
        return None;
    }
    if remaining == 0 {
        return None;
    }
    // `remaining <= count <= u8::MAX` by construction.
    stack.set_count(u8::try_from(remaining).unwrap_or(count)).await;
    Some(stack)
}

/// Whether the block state `id` is a hopper (cached palette lookup; air is skipped by callers).
fn is_hopper_state(id: u16) -> bool {
    palette::state_to_string(id).is_some_and(|s| s == "minecraft:hopper" || s.starts_with("minecraft:hopper["))
}

/// `insertIntoAttachedHoppers(jar, payload)` (spec03 §B.9): offers `stack` to every hopper block
/// touching the inside of the portal wall, in the spec's position order, and returns what no
/// hopper accepted (`None` = everything was accepted) plus the position of the last hopper that
/// took items.
///
/// Positions in unloaded chunks are skipped (R3); with the interior unloaded the whole stack is
/// the remainder.
pub async fn insert_into_attached_hoppers(
    server: &Server,
    rec: &JarRecord,
    stack: ItemStack,
) -> (Option<ItemStack>, Option<[i32; 3]>) {
    let Some(door) = rec.door() else {
        return (Some(stack), None);
    };
    let layout = world::active_layout();
    let cell = CellLayout::cell(rec.cell(), layout.stride, layout.gap, layout.base_y);
    let positions = match PortalAttachmentGeometry::touching_interior_face(
        rec.assembly(),
        Cell::new(rec.door_x(), rec.door_y(), rec.door_z()),
        cell.min_x,
        cell.min_y,
        cell.min_z,
        rec.scale(),
        door,
    ) {
        Ok(p) if !p.is_empty() => p,
        _ => return (Some(stack), None),
    };
    let Some(interior) = crate::worlds::by_key(server, &world::world_name()) else {
        return (Some(stack), None);
    };

    let started = Instant::now();
    let mut chunk_loaded: HashMap<(i32, i32), bool> = HashMap::new();
    let mut hopper_cache: HashMap<u16, bool> = HashMap::new();
    let mut remainder = Some(stack);
    let mut used: Option<[i32; 3]> = None;
    for (i, p) in positions.iter().enumerate() {
        if i % HOPPER_CLOCK_STRIDE == HOPPER_CLOCK_STRIDE - 1 && started.elapsed() > HOPPER_SEARCH_BUDGET {
            debug!("hopper search stopped after {i} of {} positions (time budget)", positions.len());
            break;
        }
        if remainder.is_none() {
            break;
        }
        let key = (p.x >> 4, p.z >> 4);
        let loaded = *chunk_loaded
            .entry(key)
            .or_insert_with(|| interior.get_chunk(key.0, key.1).is_some());
        if !loaded {
            continue;
        }
        let bp = BlockPos { x: p.x, y: p.y, z: p.z };
        let id = interior.get_block_state_id(bp);
        if id == 0 || !*hopper_cache.entry(id).or_insert_with(|| is_hopper_state(id)) {
            continue;
        }
        let Some(BlockEntityType::HopperBlockEntity(hopper)) = interior.get_block_entity(bp) else {
            continue;
        };
        let container = hopper.get_container();
        let size = container.get_size();
        let Some(incoming) = remainder.take() else {
            break;
        };
        let before = incoming.get_count().await;
        remainder = insert_stack(size, &container, incoming).await;
        let after = match remainder.as_ref() {
            Some(s) => s.get_count().await,
            None => 0,
        };
        if after < before {
            used = Some([p.x, p.y, p.z]);
        }
        if remainder.is_none() {
            break;
        }
    }
    (remainder, used)
}
