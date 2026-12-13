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
use wiaj_core::preview::form::{self, Form, Liquid};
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

/// The fluid style of `[preview.fluids]` with the stand-in blocks of mode `blocks` resolved
/// (plan 18 §3.3; cached by the resolver, so a host call only the first time). `""` hides that
/// fluid; a name that does not resolve hides it too and is logged once.
#[must_use]
pub fn fluid_style(cfg: &wiaj_core::config::FluidsConfig) -> wiaj_core::preview::fluid_mesh::FluidStyle {
    use wiaj_core::config::FluidMode;
    let resolve = |raw: &str, key: &str| -> Option<u16> {
        let raw = raw.trim();
        if raw.is_empty() || cfg.mode != FluidMode::Blocks {
            return None;
        }
        let first = !state::with_palette(|p| p.str_to_id.contains_key(raw)).unwrap_or(true);
        let id = string_to_state(raw);
        if id.is_none() && first {
            tracing::warn!("preview.fluids.{key} = '{raw}' is not a block state; that fluid is not drawn");
        }
        id
    };
    wiaj_core::preview::fluid_mesh::FluidStyle {
        mode: cfg.mode,
        water_block: resolve(&cfg.water_block, "water-block"),
        lava_block: resolve(&cfg.lava_block, "lava-block"),
    }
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
const UNDRAWN_BLOCKS: [&str; 5] = ["glass", "barrier", "structure_void", "light", "moving_piston"];
/// Blocks that are never drawn in the interior view of the outside world (`includeGlass = true`:
/// glass **is** drawn).
const UNDRAWN_INTERIOR_BLOCKS: [&str; 4] = ["barrier", "structure_void", "light", "moving_piston"];
/// Plan 18 §3.1: blocks whose block display draws nothing on a 26.4 client (an empty model and no
/// special model, from the client's blockstate and model files; see `tools/preview-audit/`), on
/// top of air, barrier and structure void. They are not drawn at all (each would cost an entity).
pub const INVISIBLE_BLOCKS: [&str; 2] = ["light", "moving_piston"];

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
    // A pair's stand-alone state is drawn in place of the state read (plan 18 §3.2), so its facts
    // are recorded too: the work list grows by at most one state per linked state.
    let mut work: Vec<u16> = states.to_vec();
    let mut next = 0usize;
    while let Some(&state_id) = work.get(next) {
        next = next.saturating_add(1);
        if state_id == 0 {
            continue;
        }
        let known = state::with_palette(|p| p.facts.is_preview_known(state_id)).unwrap_or(true);
        if known {
            continue;
        }
        // Host lookup strictly outside any lock.
        let (occluding, renderable, renderable_interior, luminance, opacity, liquid) = match world::get_block_state_by_id(state_id) {
            Some(bs) => {
                let name = bs.block_name.strip_prefix("minecraft:").unwrap_or(&bs.block_name);
                // `is-liquid` without an outline shape: water, lava and bubble columns (kelp,
                // seagrass and waterlogged blocks have one).
                let liquid = match (bs.is_liquid, bs.outline_shapes.is_empty()) {
                    (false, _) => Liquid::No,
                    (true, true) => Liquid::Only,
                    (true, false) => Liquid::Wet,
                };
                (
                    bs.is_full_cube && bs.opacity >= 15,
                    !bs.is_air && !UNDRAWN_BLOCKS.contains(&name),
                    !bs.is_air && !UNDRAWN_INTERIOR_BLOCKS.contains(&name),
                    bs.luminance,
                    bs.opacity,
                    liquid,
                )
            }
            None => (false, false, false, 0, 0, Liquid::No),
        };
        calls = calls.saturating_add(1);
        // Plan 18 §3.1: how the state is drawn (pair link, fluid, content), from its name and
        // properties (cached string, else one more host call) and the host's liquid facts.
        let (form, form_calls) = derive_form(state_id, liquid);
        calls = calls.saturating_add(form_calls);
        if let Some((_, Some(alone))) = form.link
            && !work.contains(&alone)
        {
            work.push(alone);
        }
        state::with_palette(|p| {
            p.facts.record_preview(state_id, occluding, renderable);
            p.facts.record_renderable_interior(state_id, renderable_interior);
            p.facts.record_light(state_id, luminance, opacity);
            p.facts.forms.record(state_id, form, occluding);
        });
    }
    calls
}

/// The form of `state_id` (plan 18 §3.1) and the host calls it took: the properties come from the
/// cached state string (one `block-state-to-info` the first time), the stand-alone state of a
/// pair from the safe resolver (cached per string).
fn derive_form(state_id: u16, liquid: Liquid) -> (Form, u32) {
    let cached = state::with_palette(|p| p.id_to_str.contains_key(&state_id)).unwrap_or(false);
    let mut calls = u32::from(!cached);
    let Some(text) = state_to_string(state_id) else {
        return (Form::default(), calls);
    };
    let Ok((name, props)) = parse_block_state(&text) else {
        return (Form::default(), calls);
    };
    let props: Vec<(String, String)> = props.into_iter().map(|(k, v)| (k.to_owned(), v.to_owned())).collect();
    let derived = form::derive(name, &props, liquid);
    let link = derived.link.map(|l| {
        let alone = l.alone.and_then(|alone| {
            let raw = format_block_state(name, &alone);
            if !state::with_palette(|p| p.str_to_id.contains_key(&raw)).unwrap_or(false) {
                calls = calls.saturating_add(2);
            }
            string_to_state(&raw)
        });
        (l.offset, alone)
    });
    if liquid == Liquid::Only && derived.fluid.is_none() {
        tracing::warn!("preview: '{text}' is a fluid the previews do not know; it is not drawn");
    }
    (
        Form {
            link,
            fluid: derived.fluid,
            content: derived.content,
            fluid_only: liquid == Liquid::Only,
        },
        calls,
    )
}

/// The content kind of `state_id` (plan 18 §3.6.1), recording its facts first when unknown.
#[must_use]
pub fn content_kind_of(state_id: u16) -> Option<wiaj_core::preview::form::ContentKind> {
    ensure_preview_facts(&[state_id]);
    state::with_palette(|p| p.facts.forms.content(state_id).map(|c| c.kind)).flatten()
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
