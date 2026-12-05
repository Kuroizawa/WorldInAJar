//! Dropping arbitrary `ItemStack`s into worlds via Pumpkin's verified death-drop mechanism
//! (Plan 05 B1–B2, PARITY D7, `docs/port/research/pumpkin-workarounds.md` §1a).

use pumpkin_plugin_api::server::CommandSender as ServerCommandSender;
use pumpkin_plugin_api::world::{Entity, EquipmentSlot};
use pumpkin_plugin_api::{DamageType, EntityType, GameRule, ItemStack, Player, Server, uuid};
use tracing::warn;
use wiaj_core::deferred::Action;

use crate::{carrier, deferred, items, state};

/// Cache duration (in ticks) for the global `doMobLoot` (`GameRule::MobDrops`) check (Plan 05 B2).
const MOB_LOOT_CACHE_TICKS: u64 = 200;

/// Outcome of attempting to drop an item stack into a world (Plan 05 B1).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DropResult {
    /// Item entity was spawned and positioned at the target location.
    Dropped,
    /// Dropping failed (e.g., `doMobLoot` is false, world missing, or helper produced no item).
    Failed(String),
}

/// Returns whether `entity_id` belongs to a live internal death-drop helper mob (Plan 05 B1).
#[allow(dead_code)]
#[must_use]
pub fn is_helper_entity(entity_id: u32) -> bool {
    state::with_drop(|d| d.helper_entities.contains(&entity_id)).unwrap_or(false)
}

/// Drops an arbitrary [`ItemStack`] at `pos` in `world_name` using the verified bat death-drop
/// mechanism (`docs/port/research/pumpkin-workarounds.md` §1a).
///
/// The helper bat is made invisible and silent **before** it is killed and is unconditionally
/// removed before this function returns.
pub fn drop_stack(
    server: &Server,
    world_name: &str,
    pos: [f64; 3],
    make: impl FnOnce() -> ItemStack,
    natural: bool,
) -> DropResult {
    if !pos[0].is_finite() || !pos[1].is_finite() || !pos[2].is_finite() {
        return DropResult::Failed(format!("non-finite drop position {pos:?}"));
    }

    let Some(world) = server.get_world_by_name(world_name) else {
        return DropResult::Failed(format!("world '{world_name}' is not loaded"));
    };

    if !is_mob_loot_enabled(&world) {
        return DropResult::Failed("doMobLoot game rule is disabled".to_owned());
    }

    let spawn_pos = (pos[0], pos[1], pos[2]);
    let mob = world.spawn_entity(EntityType::Bat, spawn_pos);
    let mob_id = mob.get_id();
    state::with_drop(|d| {
        d.helper_entities.insert(mob_id);
    });

    // Helper must be invisible and silent BEFORE it is killed (Plan 05 B1).
    mob.set_invisible(true);
    mob.set_silent(true);

    // Record pre-existing nearby item entity ids so we only touch the newly spawned drop.
    let pre_existing_items: Vec<u32> = mob
        .get_nearby_entities(1.5, 1.5, 1.5)
        .into_iter()
        .filter(|e| matches!(e.get_type(), EntityType::Item))
        .map(|e| e.get_id())
        .collect();

    let Some(living) = mob.as_living() else {
        cleanup_helper(&mob, mob_id);
        return DropResult::Failed("helper bat did not expose LivingEntity".to_owned());
    };

    let stack = make();
    // Plan 07 C1: remember where a dropped jar item ends up (read before the stack is consumed).
    let dropped_jar = items::jar_id(&stack);
    living.set_equipment(EquipmentSlot::MainHand, Some(stack));

    let mob_uuid = mob.get_uuid();
    let uuid_str = mob_uuid.to_string();
    let merge_cmd = format!(
        "data merge entity {uuid_str} {{drop_chances:{{mainhand:2.0f}},NoAI:1b}}"
    );
    server.execute_command(&merge_cmd, ServerCommandSender::Console);

    // Synchronous death + drop of the exact ItemStack handle.
    living.damage(1.0e6, DamageType::GenericKill);

    let mut dropped_item: Option<Entity> = None;
    for candidate in mob.get_nearby_entities(1.5, 1.5, 1.5) {
        if matches!(candidate.get_type(), EntityType::Item)
            && !pre_existing_items.contains(&candidate.get_id())
        {
            dropped_item = Some(candidate);
            break;
        }
    }

    let result = match dropped_item {
        Some(item_entity) => {
            let (target_pos, velocity) = if natural {
                let (ox, oz, vx, vz) = next_natural_drop_vectors(mob_uuid);
                ((pos[0] + ox, pos[1], pos[2] + oz), (vx, 0.2, vz))
            } else {
                (spawn_pos, (0.0, 0.0, 0.0))
            };
            item_entity.teleport(target_pos, item_entity.get_world());
            item_entity.set_velocity(velocity);
            if let Some(jar) = dropped_jar {
                let uuid = item_entity.get_uuid();
                let bits = (u128::from(uuid.high) << 64) | u128::from(uuid.low);
                carrier::note_item_entity(jar, world_name, [target_pos.0, target_pos.1, target_pos.2], Some(bits));
            }
            DropResult::Dropped
        }
        None => DropResult::Failed("helper death did not produce an item entity".to_owned()),
    };

    cleanup_helper(&mob, mob_id);
    result
}

/// Attempts `drop_stack`; if it fails, falls back to [`give_or_defer`] so no item is ever lost
/// (Plan 05 B2, Workflow R9).
pub fn drop_or_fallback(
    server: &Server,
    player: Option<&Player>,
    world_name: &str,
    pos: [f64; 3],
    natural: bool,
    make: impl Fn() -> ItemStack,
) {
    if let DropResult::Failed(reason) = drop_stack(server, world_name, pos, &make, natural) {
        warn!("drop_stack failed at {world_name} {pos:?} ({reason}); using give_or_defer fallback");
        give_or_defer(player, world_name, pos, make);
    }
}

/// Fallback when [`drop_stack`] cannot drop an item: inserts into `player`'s inventory when
/// possible, otherwise pushes a persistent `Action::DropItem` into the deferred queue so the item
/// is never discarded (Plan 05 B2, Workflow R9).
pub fn give_or_defer(
    player: Option<&Player>,
    world_name: &str,
    pos: [f64; 3],
    make: impl Fn() -> ItemStack,
) {
    if let Some(p) = player
        && items::give(p, &make)
    {
        // The jar is in the inventory now: let the next scan record the holder (plan 07 C1).
        carrier::request_scan(state::player_id_from_uuid(p.get_id()), carrier::ScanHint::default());
        return;
    }
    let stack = make();
    if let Some(jar) = items::jar_id(&stack) {
        // Deferred drop: the item will appear at `pos` once its chunk loads.
        carrier::note_item_entity(jar, world_name, pos, None);
    }
    let blob = items::item_stack_to_blob(&stack);
    let _ = deferred::push(world_name, Action::DropItem { pos, item: blob });
}

fn cleanup_helper(mob: &Entity, mob_id: u32) {
    mob.remove();
    state::with_drop(|d| {
        d.helper_entities.remove(&mob_id);
    });
}

fn is_mob_loot_enabled(world: &pumpkin_plugin_api::World) -> bool {
    let now = state::current_tick();
    let cached = state::with_drop(|d| {
        if let Some((checked_tick, enabled)) = d.mob_loot_cache
            && now.saturating_sub(checked_tick) < MOB_LOOT_CACHE_TICKS
        {
            Some(enabled)
        } else {
            None
        }
    })
    .flatten();
    if let Some(enabled) = cached {
        return enabled;
    }

    // Read outside any lock (Workflow R2). Default to true if rule lookup returns None.
    let enabled = world.get_game_rule_bool(GameRule::MobDrops).unwrap_or(true);
    state::with_drop(|d| {
        d.mob_loot_cache = Some((now, enabled));
    });
    enabled
}

/// Produces `(offset_x, offset_z, vel_x, vel_z)` for Bukkit-style `dropItemNaturally`:
/// horizontal offsets uniform in `[-0.25, +0.25)`, horizontal velocities uniform in `[-0.05, +0.05)`.
fn next_natural_drop_vectors(seed_uuid: uuid::Uuid) -> (f64, f64, f64, f64) {
    let tick = state::current_tick();
    state::with_drop(|d| {
        if d.prng_state == 0 {
            let mixed = tick
                .wrapping_mul(0x9E37_79B9_7F4A_7C15)
                ^ seed_uuid.high
                ^ seed_uuid.low.rotate_left(17);
            d.prng_state = if mixed == 0 {
                0xA076_1D64_78BD_642F
            } else {
                mixed
            };
        }
        let ox = (xorshift_unit(&mut d.prng_state) - 0.5) * 0.5;
        let oz = (xorshift_unit(&mut d.prng_state) - 0.5) * 0.5;
        let vx = (xorshift_unit(&mut d.prng_state) - 0.5) * 0.1;
        let vz = (xorshift_unit(&mut d.prng_state) - 0.5) * 0.1;
        (ox, oz, vx, vz)
    })
    .unwrap_or((0.0, 0.0, 0.0, 0.0))
}

fn xorshift_unit(state: &mut u64) -> f64 {
    let mut x = *state;
    x ^= x << 13;
    x ^= x >> 7;
    x ^= x << 17;
    *state = x;
    // Use top 53 bits for uniform [0.0, 1.0).
    ((x >> 11) as f64) * (1.0 / ((1u64 << 53) as f64))
}
