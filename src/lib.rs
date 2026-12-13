//! World in a Jar — Pumpkin MC WASM plugin entrypoint (Plan A1–A2, K).

#![forbid(unsafe_code)]
#![deny(
    unused_must_use,
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

mod back;
mod carrier;
mod combine;
mod commands;
mod deferred;
mod dh;
mod doomed;
mod drop;
mod entities;
mod hooks;
mod interior;
mod items;
mod listener;
mod lore;
mod permissions;
mod preview;
mod recall;
mod recipes;
mod selftest;
mod selftest_entities;
mod selftest_hardening;
mod selftest_mirrors;
mod selftest_outside;
mod selftest_preview;
mod selftest_rotation;
mod selftest_content;
mod selftest_forms;
mod selftest_back;
mod selftest_shell;
mod selftest_spectator;
mod selftest_transfer;
mod selftest_voice;
mod spectator;
mod state;
mod storage;
mod text;
mod topology;
mod voice;
mod worlds;
mod tick;
mod transfer;

use pumpkin_plugin_api::{Context, Plugin, PluginMetadata};
use tracing::{error, info, warn};

struct WorldInAJar;

impl Plugin for WorldInAJar {
    fn new() -> Self {
        Self
    }

    fn metadata(&self) -> PluginMetadata {
        PluginMetadata {
            name: "WorldInAJar".into(),
            version: env!("CARGO_PKG_VERSION").into(),
            authors: vec!["Kuroizawa".into()],
            description: env!("CARGO_PKG_DESCRIPTION").into(),
            dependencies: vec![],
            permissions: vec![
                pumpkin_plugin_api::permissions::FS_READ_DATA.into(),
                pumpkin_plugin_api::permissions::FS_WRITE_DATA.into(),
            ],
        }
    }

    async fn on_load(&self, context: Context) -> pumpkin_plugin_api::Result<()> {
        if let Err(err) = load_inner(&context).await {
            error!("WorldInAJar failed to load: {err}");
            return Err(err);
        }
        Ok(())
    }

    async fn on_unload(&self, context: Context) -> pumpkin_plugin_api::Result<()> {
        tick::stop();
        // Occupants stay online on a plugin unload: their own time and weather go back.
        interior::environment::reset_all(&context.get_server());
        preview::mirrors::on_unload(&context.get_server());
        preview::flush_all(&context.get_server()).await;
        spectator::on_unload();
        voice::on_unload().await;
        dh::on_unload().await;
        interior::materialize::on_unload(&context.get_server());
        deferred::release_all_tickets(&context.get_server());
        storage::force_save();
        info!("WorldInAJar {} unloaded", env!("CARGO_PKG_VERSION"));
        Ok(())
    }
}

// UPSTREAM S4: a trap kills the plugin until reload: panic-free code, no auto-restart (missing)
async fn load_inner(context: &Context) -> Result<(), String> {
    // Lifecycle order (Plan 02 K + Plan 03 B1 + Plan 04 C1/E5):
    // 1 init STATE (data folder) -> 2 config -> 3 repository, sessions, cells dir, deferred queue
    // -> 4 interior world & generator (before events/commands) -> 5 permissions -> 6 recipes
    // -> 7 events (recipes, interior, listener) -> 8 commands -> 9 tick task -> log summary.
    state::init(context.get_data_folder())?;
    // World identity first: the persisted files are migrated to world keys while they are read.
    let server = context.get_server();
    worlds::init(&server);
    storage::load_config();
    storage::load_repo();
    preview::apply_config();
    storage::load_sessions();
    if let Err(err) = storage::ensure_dir(storage::CELLS_DIR) {
        warn!("Failed to create cells directory '{}': {err}", storage::CELLS_DIR);
    }
    storage::load_deferred();
    storage::load_pending_ops();
    // Cell materialization (cells created before it are inspected once, newer ones are tracked).
    interior::materialize::init();
    // Plan 10 C5: mirrors of a crashed run are orphans (needs the deferred queue).
    preview::mirrors::init();
    interior::init(&server).await;
    interior::materialize::warn_view_reach(&server);
    // Plan 11: the spectator return points (the first world's name is the default fallback).
    let default_world = worlds::default_key(&server);
    let spectators = storage::load_spectators(&default_world);
    if spectators > 0 {
        info!("{spectators} spectator return point(s) loaded; the players are restored when they are online");
    }
    spectator::on_load(&server);
    // Sessions loaded from disk are held for offline players until their join is handled
    // (`Sessions::mark_offline`). Players already online at load (plugin reload) will not fire
    // a join event: release their sessions.
    let online: Vec<_> = server
        .get_all_players()
        .iter()
        .map(|p| state::player_id_from_uuid(p.get_id()))
        .collect();
    state::with_sessions(|s| {
        for id in online {
            s.mark_online(id);
        }
    });
    permissions::register_all(context)?;
    recipes::register_recipes(&server).await?;
    // The back menu's click handler goes first: it cancels every click of a player with a menu
    // open before any other handler of the same event looks at it.
    back::register_events(context)?;
    recipes::register_events(context)?;
    interior::register_events(context)?;
    listener::register_events(context)?;
    transfer::slot::register_events(context)?;
    spectator::register_events(context)?;
    listener::isolation::init(&server);
    commands::register_all(context).await?;
    tick::start();
    // Plan 07 F: finish structural operations a crash interrupted (needs the tick scheduler).
    let _ = combine::recover(&server).await;

    let jar_count = state::with_repo(|repo| repo.len()).unwrap_or(0);
    info!(
        "WorldInAJar {} enabled: {jar_count} jars loaded",
        env!("CARGO_PKG_VERSION")
    );
    Ok(())
}

pumpkin_plugin_api::register_plugin!(WorldInAJar);
