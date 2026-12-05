//! World identity (plan 13 B): `World::get_name()` is the **folder** name, shared by the
//! overworld, the nether and the end of the default level. Everything the plugin stores or
//! compares uses a *world key* instead (`wiaj_core::world_key`): the bare name for custom worlds,
//! `<name>|<dimension>` for shared names.
//!
//! * [`key_of`] — key of a live world (1–2 host calls: `get_name`, and `get_dimension` for a
//!   shared name).
//! * [`by_key`] — the world of a key. A bare shared name (legacy data) means the overworld.
//!
//! Events that carry no world (piston, explosion, non-player block break) stay world-blind.

use pumpkin_plugin_api::{Server, World};
use tracing::info;
use wiaj_core::world_key;

/// Installs the shared world names; call once in `on_load` **before** any persisted file is read
/// (the files are migrated while they are parsed).
pub fn init(server: &Server) {
    let worlds = server.get_all_worlds();
    let pairs: Vec<(String, String)> = worlds.iter().map(|w| (w.get_name(), w.get_dimension())).collect();
    let shared = world_key::shared_names_of(pairs.iter().map(|(n, d)| (n.as_str(), d.as_str())));
    info!("world identity: shared world names {shared:?}");
    world_key::set_shared_names(shared);
}

/// The key of `world`.
#[must_use]
pub fn key_of(world: &World) -> String {
    let name = world.get_name();
    if world_key::is_shared(&name) {
        world_key::format_key(&name, &world.get_dimension())
    } else {
        name
    }
}

/// The world with `key`, if it exists. Bare shared names (data of an older version) mean the
/// overworld. The fast path is one lookup by name verified against the dimension; only when that
/// misses (the first hit of a shared name belongs to another dimension) are all worlds scanned.
#[must_use]
pub fn by_key(server: &Server, key: &str) -> Option<World> {
    let canonical = world_key::canonical(key);
    let (name, dimension) = world_key::split_key(&canonical);
    let Some(dimension) = dimension else {
        return server.get_world_by_name(name);
    };
    if let Some(w) = server.get_world_by_name(name)
        && w.get_name() == name
        && w.get_dimension() == dimension
    {
        return Some(w);
    }
    server
        .get_all_worlds()
        .into_iter()
        .find(|w| w.get_name() == name && w.get_dimension() == dimension)
}

/// The key of the default overworld (the first overworld-dimension world; the first world as a
/// last resort; `world|minecraft:overworld` when the server lists none).
#[must_use]
pub fn default_key(server: &Server) -> String {
    let worlds = server.get_all_worlds();
    worlds
        .iter()
        .find(|w| w.get_dimension() == world_key::OVERWORLD)
        .or_else(|| worlds.first())
        .map_or_else(
            || world_key::canonical(world_key::DEFAULT_LEVEL_NAME),
            key_of,
        )
}
