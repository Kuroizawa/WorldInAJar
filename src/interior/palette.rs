//! Lazy cached block-state palette and [`StateFacts`](wiaj_core::snapshot::StateFacts) bridge
//! (Plan 04 B1).
//!
//! # Safety Rules
//!
//! - Every host lookup happens **outside** the `palette` lock (Workflow R2).
//! - `world::resolve_block_state` is **only** ever called with property keys verified to exist on
//!   that block type (passing an unknown property key panics the Pumpkin host).
//! - Unknown state ids return `"minecraft:air"` from `world::block_state_to_info`; any non-zero
//!   state id mapping to `"minecraft:air"` is treated as unknown (`None`).

use std::sync::atomic::{AtomicU32, Ordering};

use pumpkin_plugin_api::world;
use wiaj_core::snapshot_codec::{format_block_state, parse_block_state};

use crate::state;

const UNRESOLVED_GLASS_STATE: u32 = u32::MAX;
static GLASS_STATE_ID: AtomicU32 = AtomicU32::new(UNRESOLVED_GLASS_STATE);

/// Resolves and caches the runtime block state id for `minecraft:glass` (Plan 05 C1, I).
#[must_use]
pub fn glass_state_id() -> Option<u16> {
    let cached = GLASS_STATE_ID.load(Ordering::Acquire);
    if cached != UNRESOLVED_GLASS_STATE {
        return u16::try_from(cached).ok();
    }
    let id = world::resolve_block_state("minecraft:glass", &[])?;
    GLASS_STATE_ID.store(u32::from(id), Ordering::Release);
    Some(id)
}

/// Translates a runtime block state id into its canonical sorted block state string
/// (`minecraft:oak_stairs[facing=east,half=bottom]`), caching the result per server run.
#[must_use]
pub fn state_to_string(state_id: u16) -> Option<String> {
    if let Some(cached) = state::with_palette(|p| p.id_to_str.get(&state_id).cloned()).flatten() {
        return cached;
    }

    // Host lookup strictly outside any lock.
    let resolved = world::block_state_to_info(state_id).and_then(|info| {
        if state_id != 0 && info.name == "minecraft:air" {
            None
        } else {
            Some(format_block_state(&info.name, &info.properties))
        }
    });

    state::with_palette(|p| {
        p.id_to_str.insert(state_id, resolved.clone());
    });
    resolved
}

// UPSTREAM C9: a wrong property key in resolve_block_state crashes the server: whitelist (missing)
/// Safely resolves a block state string (`"minecraft:stone"` or
/// `"minecraft:oak_stairs[facing=east,half=bottom]"`) to a runtime block state id, caching the
/// result per server run.
///
/// Unknown property keys are dropped before calling `world::resolve_block_state` (preventing the
/// host panic on unknown keys). Invalid property values are detected via `block_state_to_info`
/// verification and return `None`.
#[must_use]
pub fn string_to_state(raw: &str) -> Option<u16> {
    if let Some(cached) = state::with_palette(|p| p.str_to_id.get(raw).copied()).flatten() {
        return cached;
    }

    let resolved = resolve_safe_uncached(raw);

    state::with_palette(|p| {
        p.str_to_id.insert(raw.to_owned(), resolved);
    });
    resolved
}

fn resolve_safe_uncached(raw: &str) -> Option<u16> {
    let (name, props) = parse_block_state(raw).ok()?;
    if props.is_empty() {
        return world::resolve_block_state(name, &[]);
    }

    // Obtain valid property keys for `name` (cached per block name, looked up outside lock).
    let valid_keys = match state::with_palette(|p| p.valid_prop_keys.get(name).cloned()).flatten() {
        Some(keys) => keys,
        None => {
            let default_id = world::resolve_block_state(name, &[])?;
            let info = world::block_state_to_info(default_id)?;
            let keys: Vec<String> = info.properties.into_iter().map(|(k, _)| k).collect();
            state::with_palette(|p| {
                p.valid_prop_keys.insert(name.to_owned(), keys.clone());
            });
            keys
        }
    };

    // Filter out any property key not valid for this block (prevents host panic!).
    let filtered: Vec<(String, String)> = props
        .into_iter()
        .filter(|(k, _)| valid_keys.iter().any(|vk| vk == k))
        .map(|(k, v)| (k.to_owned(), v.to_owned()))
        .collect();

    let state_id = world::resolve_block_state(name, &filtered)?;
    if filtered.is_empty() {
        return Some(state_id);
    }

    // Verify all requested (valid-key) property values actually took effect
    // (invalid property values silently fall back to the default state on Pumpkin).
    let actual = world::block_state_to_info(state_id)?;
    for (k, v) in &filtered {
        if !actual
            .properties
            .iter()
            .any(|(ak, av)| ak == k && av == v)
        {
            return None;
        }
    }
    Some(state_id)
}

/// Returns whether runtime block state `state_id` carries a block entity, caching facts in
/// [`StateFacts`](wiaj_core::snapshot::StateFacts).
#[must_use]
pub fn has_block_entity(state_id: u16) -> bool {
    if state_id == 0 {
        return false;
    }
    if let Some(val) = state::with_palette(|p| {
        if p.facts.is_known(state_id) {
            Some(p.facts.has_block_entity(state_id))
        } else {
            None
        }
    })
    .flatten()
    {
        return val;
    }

    let (is_air, has_be) = query_state_facts_host(state_id);
    state::with_palette(|p| {
        p.facts.record(state_id, is_air, has_be);
    });
    has_be
}

/// Returns whether runtime block state `state_id` is considered air, caching facts in
/// [`StateFacts`](wiaj_core::snapshot::StateFacts).
#[allow(dead_code)]
#[must_use]
pub fn is_air(state_id: u16) -> bool {
    if state_id == 0 {
        return true;
    }
    if let Some(val) = state::with_palette(|p| {
        if p.facts.is_known(state_id) {
            Some(p.facts.is_air(state_id))
        } else {
            None
        }
    })
    .flatten()
    {
        return val;
    }

    let (is_air_val, has_be) = query_state_facts_host(state_id);
    state::with_palette(|p| {
        p.facts.record(state_id, is_air_val, has_be);
    });
    is_air_val
}

fn query_state_facts_host(state_id: u16) -> (bool, bool) {
    match world::get_block_state_by_id(state_id) {
        Some(bs) => (bs.is_air, bs.block_entity_type != u16::MAX),
        None => (state_id == 0, false),
    }
}

/// Block names (without namespace) the exterior miniature never draws (spec04 §8.6
/// `renderable(.., includeGlass = false)`: plain glass, barrier, structure void; air is excluded by
/// the `is-air` flag). The host's `block-state.block-name` is the bare registry name (`glass`),
/// not `minecraft:glass`; both spellings are accepted.
const UNDRAWN_BLOCKS: [&str; 3] = ["glass", "barrier", "structure_void"];
/// Blocks that are never drawn in the interior view of the outside world (`includeGlass = true`:
/// glass **is** drawn).
const UNDRAWN_INTERIOR_BLOCKS: [&str; 2] = ["barrier", "structure_void"];

/// Records the exterior-preview facts of every state in `states` that is not known yet, one host
/// lookup per distinct state (Plan 09 A1). Returns the number of host calls made.
///
/// * `occluding` (Bukkit `Material.isOccluding`: a full **opaque** cube) =
///   `is-full-cube && opacity >= 15` of the host's `block-state` record (the light opacity is 15
///   exactly for opaque full cubes). Glass (opacity 0), leaves and ice (1) and the barrier are full
///   cubes that do not occlude. `is-solid-block` (the redstone-conductor flag) is *not* used: it is
///   true for the barrier, which would make a solid jar look hollow.
/// * `renderable_exterior` = not `is-air` and `block-name` not in [`UNDRAWN_BLOCKS`].
/// * light facts (Plan 17): `luminance` and `opacity` of the same record, for the miniature's
///   light ([`wiaj_core::preview::light::LightGrid`]).
///
/// A state the host does not know (`None`) is recorded as neither occluding nor drawn.
pub fn ensure_preview_facts(states: &[u16]) -> u32 {
    let mut calls: u32 = 0;
    for &state_id in states {
        if state_id == 0 {
            continue;
        }
        let known = state::with_palette(|p| p.facts.is_preview_known(state_id)).unwrap_or(true);
        if known {
            continue;
        }
        // Host lookup strictly outside any lock.
        let (occluding, renderable, renderable_interior, luminance, opacity) = match world::get_block_state_by_id(state_id) {
            Some(bs) => {
                let name = bs.block_name.strip_prefix("minecraft:").unwrap_or(&bs.block_name);
                (
                    bs.is_full_cube && bs.opacity >= 15,
                    !bs.is_air && !UNDRAWN_BLOCKS.contains(&name),
                    !bs.is_air && !UNDRAWN_INTERIOR_BLOCKS.contains(&name),
                    bs.luminance,
                    bs.opacity,
                )
            }
            None => (false, false, false, 0, 0),
        };
        calls = calls.saturating_add(1);
        state::with_palette(|p| {
            p.facts.record_preview(state_id, occluding, renderable);
            p.facts.record_renderable_interior(state_id, renderable_interior);
            p.facts.record_light(state_id, luminance, opacity);
        });
    }
    calls
}

/// Returns the recorded `(occluding, renderable_exterior)` facts of `state_id` (selftest).
#[must_use]
pub fn preview_facts_of(state_id: u16) -> Option<(bool, bool)> {
    state::with_palette(|p| {
        p.facts
            .is_preview_known(state_id)
            .then(|| (p.facts.is_occluding(state_id), p.facts.is_renderable_exterior(state_id)))
    })
    .flatten()
}
