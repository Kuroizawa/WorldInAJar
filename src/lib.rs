use pumpkin_plugin_api::{Context, Plugin, PluginMetadata};
use tracing::info;

struct WorldInAJar;

impl Plugin for WorldInAJar {
    fn new() -> Self {
        WorldInAJar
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
        info!("WorldInAJar loaded; data folder = {}", context.get_data_folder());
        Ok(())
    }

    fn on_unload(&self, _context: Context) -> pumpkin_plugin_api::Result<()> {
        info!("WorldInAJar unloaded");
        Ok(())
    }
}

pumpkin_plugin_api::register_plugin!(WorldInAJar);
