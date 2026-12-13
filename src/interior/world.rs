//! Interior world creation, generator attachment, settings application, and tick retry
//! (Plan 03 B1–B2, D3).

use pumpkin_plugin_api::{Dimension, GeneratorManager, Server};
use tracing::{info, warn};
use wiaj_core::repo::LayoutConfig;

use crate::interior::generator::{self, InteriorGenerator};
use crate::state;
use crate::storage;
use crate::tick::Budget;

/// Retry interval (in server ticks) when interior world setup fails during `on_load`.
const ENSURE_RETRY_INTERVAL_TICKS: u64 = 20;

/// Returns whether the shared interior world has been created, fetched, and configured.
#[must_use]
pub fn ready() -> bool {
    state::with_interior(|i| i.ready).unwrap_or(false)
}

/// Returns the active interior world name captured at startup.
#[must_use]
pub fn world_name() -> String {
    state::with_interior(|i| i.world_name.clone())
        .unwrap_or_else(|| state::config().interior.world.clone())
}

/// Returns the active interior layout parameters (`stride`, `gap`, `base_y`).
#[must_use]
pub fn active_layout() -> LayoutConfig {
    state::with_interior(|i| i.layout)
        .unwrap_or_else(|| LayoutConfig::from_config(&state::config()))
}

/// Returns the registered chunk generator id, if registered.
#[must_use]
pub fn generator_id() -> Option<u32> {
    state::with_interior(|i| i.generator_id).flatten()
}

/// Initializes interior world state and attempts world creation + generator attachment during
/// `on_load` (Plan 03 B1).
///
/// If world creation or verification fails during `on_load`, `ready()` stays `false` and
/// [`tick_ensure_world`] retries every 20 ticks.
pub async fn init(server: &Server) {
    let cfg = state::config();
    let configured_name = cfg.interior.world.clone();
    state::with_interior(|i| {
        i.world_name = configured_name;
    });
    generator::set_mob_spawning(cfg.interior.mob_spawning);
    log_mob_spawning_notice(cfg.interior.mob_spawning);
    let _ = ensure_world(server, true).await;
}

/// Tick phase: retries interior world creation every 20 ticks until [`ready`] becomes `true`.
pub async fn tick_ensure_world(server: &Server, _budget: &mut Budget) {
    if ready() {
        return;
    }
    let now = state::current_tick();
    let should_try = state::with_interior(|i| match i.last_ensure_attempt_tick {
        None => {
            i.last_ensure_attempt_tick = Some(now);
            true
        }
        Some(prev) if now.saturating_sub(prev) >= ENSURE_RETRY_INTERVAL_TICKS => {
            i.last_ensure_attempt_tick = Some(now);
            true
        }
        Some(_) => false,
    })
    .unwrap_or(false);

    if should_try {
        let _ = ensure_world(server, false).await;
    }
}

/// Re-applies live-safe `interior.*` settings on `/jar reload` and guards immutable layout keys
/// (Plan 03 D3).
pub async fn apply_reload(server: &Server) {
    let cfg = state::config();
    let requested_layout = LayoutConfig::from_config(&cfg);
    let (started_name, started_layout) = state::with_interior(|i| (i.world_name.clone(), i.layout))
        .unwrap_or_else(|| (cfg.interior.world.clone(), requested_layout));

    if cfg.interior.world != started_name {
        warn!(
            "interior.world cannot be changed live on reload (running '{started_name}', configured '{}'); restart to switch worlds",
            cfg.interior.world
        );
    }

    if requested_layout != started_layout {
        storage::log_layout_mismatch(started_layout, requested_layout);
    }

    generator::set_mob_spawning(cfg.interior.mob_spawning);
    log_mob_spawning_notice(cfg.interior.mob_spawning);

    if let Some(world) = crate::worlds::by_key(server, &started_name) {
        apply_world_settings(&world).await;
    }
}

// UPSTREAM W1: custom worlds are not reloaded and the generator is not remembered (missing)
async fn ensure_world(server: &Server, from_on_load: bool) -> bool {
    let name = world_name();

    // 1. Resolve and cache minecraft:barrier state id (empty property list).
    let barrier_id = generator::resolve_barrier_state();

    // 2. Register the custom chunk generator once.
    let gen_id = match generator_id() {
        Some(existing) => existing,
        None => {
            let id = GeneratorManager::register(InteriorGenerator);
            state::with_interior(|i| {
                i.generator_id = Some(id);
            });
            id
        }
    };

    // 3. Reuse if already loaded, otherwise create the shared Overworld-dimension void world.
    let world = match server.get_world_by_name(&name) {
        Some(w) => w,
        None => server.create_world(name.clone(), Dimension::Overworld).await,
    };

    // Attach our chunk generator immediately so all newly generated chunks go through it.
    world.set_chunk_generator(gen_id);
    apply_world_settings(&world).await;

    // Verify the world is fetchable by name (plan B1).
    let Some(verified) = crate::worlds::by_key(server, &name) else {
        warn!(
            "Interior world '{name}' was not fetchable after create_world (from_on_load={from_on_load}); will retry in {ENSURE_RETRY_INTERVAL_TICKS} ticks"
        );
        return false;
    };

    generator::set_interior_min_y(verified.get_min_y());
    let dimension = verified.get_dimension();
    state::with_interior(|i| {
        i.ready = true;
    });

    if from_on_load {
        info!(
            "Interior world '{name}' ready directly in on_load (dimension={dimension}, generator_id={gen_id}, barrier_state={barrier_id:?})"
        );
    } else {
        info!(
            "Interior world '{name}' ready after tick retry (dimension={dimension}, generator_id={gen_id}, barrier_state={barrier_id:?})"
        );
    }
    true
}

async fn apply_world_settings(world: &pumpkin_plugin_api::World) {
    // Spec02 §3.3 + PARITY D9: clear weather only; do NOT mutate global game rules. Plan 17: a
    // long clear-weather duration keeps the world's own cycle from starting rain (occupants get
    // the weather of the world their jar stands in, per player).
    super::environment::keep_interior_clear(world).await;
}

fn log_mob_spawning_notice(mob_spawning: bool) {
    // Only worth a line when jars (hence generated interior chunks) already exist.
    if mob_spawning || state::with_repo(|r| r.is_empty()).unwrap_or(true) {
        return;
    }
    let should_log = state::with_interior(|i| {
        if i.mob_spawning_warned {
            false
        } else {
            i.mob_spawning_warned = true;
            true
        }
    })
    .unwrap_or(false);

    if should_log {
        warn!(
            "interior.mob-spawning=false: interior chunks generated from now on use the void biome (no natural mob spawns); chunks generated earlier keep their biome."
        );
    }
}
