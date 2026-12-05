//! World in a Jar — Pumpkin MC WASM plugin entrypoint (Plan A1–A2, K).

#![forbid(unsafe_code)]
#![deny(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

mod commands;
mod items;
mod permissions;
mod recipes;
mod selftest;
mod state;
mod storage;
mod text;
mod tick;

use pumpkin_plugin_api::{Context, Plugin, PluginMetadata};
use tracing::{error, info};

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
            permissions: vec!["fs.read.data".into(), "fs.write.data".into()],
        }
    }

    fn on_load(&self, context: Context) -> pumpkin_plugin_api::Result<()> {
        if let Err(err) = load_inner(&context) {
            error!("WorldInAJar failed to load: {err}");
            return Err(err);
        }
        Ok(())
    }

    fn on_unload(&self, _context: Context) -> pumpkin_plugin_api::Result<()> {
        tick::stop();
        storage::force_save();
        info!("WorldInAJar {} unloaded", env!("CARGO_PKG_VERSION"));
        Ok(())
    }
}

fn load_inner(context: &Context) -> Result<(), String> {
    // Plan K exact lifecycle order:
    // 1 init STATE (data folder) -> 2 config -> 3 repository -> 4 permissions ->
    // 5 recipes -> 6 events -> 7 commands -> 8 tick task -> log summary.
    state::init(context.get_data_folder())?;
    storage::load_config();
    storage::load_repo();
    permissions::register_all(context)?;
    let server = context.get_server();
    recipes::register_recipes(&server)?;
    recipes::register_events(context)?;
    commands::register_all(context)?;
    tick::start(context);

    let jar_count = state::with_repo(|repo| repo.len()).unwrap_or(0);
    info!(
        "WorldInAJar {} enabled: {jar_count} jars loaded",
        env!("CARGO_PKG_VERSION")
    );
    Ok(())
}

pumpkin_plugin_api::register_plugin!(WorldInAJar);
