//! World identity keys (plan 13 B).
//!
//! `World::get_name()` is the world's **folder name**: the overworld, the nether and the end of
//! the default level all report the same name (`world`). A *world key* is the unique string the
//! plugin stores and compares instead:
//!
//! * a world whose name is unique (every custom world, e.g. the interior world): just the name;
//! * a world whose name is shared by several dimensions: `<name>|<dimension>`, e.g.
//!   `world|minecraft:the_nether`.
//!
//! Data written before keys existed stores the bare shared name and always meant the overworld
//! ([`canonical`] migrates it while a file is read; the file is rewritten in the new form by the
//! next regular save, nothing is lost).
//!
//! The set of shared names is process-wide (it is known once the server's worlds exist):
//! [`set_shared_names`] installs it, and until then the default level name `world` counts as
//! shared.

use std::collections::HashSet;
use std::sync::RwLock;

/// Dimension key of the overworld (what a legacy bare shared name means).
pub const OVERWORLD: &str = "minecraft:overworld";
/// Default level name of Pumpkin (`default_level_name`), shared by the three default worlds.
pub const DEFAULT_LEVEL_NAME: &str = "world";
/// Separator between the world name and the dimension in a key.
pub const SEPARATOR: char = '|';

static SHARED: RwLock<Option<HashSet<String>>> = RwLock::new(None);

/// Installs the world names that are shared by more than one dimension (computed from the
/// server's worlds at load).
pub fn set_shared_names(names: impl IntoIterator<Item = String>) {
    let set: HashSet<String> = names.into_iter().collect();
    let mut guard = SHARED.write().unwrap_or_else(|e| e.into_inner());
    *guard = Some(set);
}

/// Whether `name` is shared by several dimensions (`world` until [`set_shared_names`] ran).
#[must_use]
pub fn is_shared(name: &str) -> bool {
    let guard = SHARED.read().unwrap_or_else(|e| e.into_inner());
    match guard.as_ref() {
        Some(set) => set.contains(name),
        None => name == DEFAULT_LEVEL_NAME,
    }
}

/// The names of `(name, dimension)` pairs that occur with more than one dimension.
#[must_use]
pub fn shared_names_of<'a>(worlds: impl IntoIterator<Item = (&'a str, &'a str)>) -> Vec<String> {
    let mut seen: std::collections::HashMap<&str, HashSet<&str>> = std::collections::HashMap::new();
    for (name, dimension) in worlds {
        seen.entry(name).or_default().insert(dimension);
    }
    let mut out: Vec<String> = seen
        .into_iter()
        .filter(|(_, dims)| dims.len() > 1)
        .map(|(n, _)| n.to_owned())
        .collect();
    out.sort();
    out
}

/// The key of the world `name` in dimension `dimension`.
#[must_use]
pub fn format_key(name: &str, dimension: &str) -> String {
    if is_shared(name) {
        format!("{name}{SEPARATOR}{dimension}")
    } else {
        name.to_owned()
    }
}

/// Splits a key into `(name, dimension)`. A key without a dimension part (a bare name, also
/// every legacy value) has `None`. A `|` that is not followed by a `namespace:path` dimension is
/// part of the name.
#[must_use]
pub fn split_key(key: &str) -> (&str, Option<&str>) {
    if let Some((name, dim)) = key.rsplit_once(SEPARATOR)
        && is_dimension(dim)
        && !name.is_empty()
    {
        return (name, Some(dim));
    }
    (key, None)
}

fn is_dimension(s: &str) -> bool {
    match s.split_once(':') {
        Some((ns, path)) => {
            !ns.is_empty()
                && !path.is_empty()
                && s.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b':' | b'_' | b'-' | b'.' | b'/'))
        }
        None => false,
    }
}

/// The world as shown to players (`/jar admin info`, the `/jar back` menu): the plain name for
/// custom worlds and the overworld, `<name>_nether` / `<name>_the_end` for the other dimensions
/// of a shared name (what Paper calls the default level's worlds), so the dimension is not lost
/// in the text.
#[must_use]
pub fn display_name(key: &str) -> String {
    match split_key(key) {
        (name, Some("minecraft:the_nether")) => format!("{name}_nether"),
        (name, Some("minecraft:the_end")) => format!("{name}_the_end"),
        (name, _) => name.to_owned(),
    }
}

/// The id PumpkinVoice uses for the world with `key`: its bare folder name. The overworld of a
/// shared name is addressed by that name; the Nether and the End of it are not (the voice plugin
/// cannot tell them from the overworld), so they have no id.
#[must_use]
pub fn voice_id(key: &str) -> Option<String> {
    let canonical = canonical(key);
    match split_key(&canonical) {
        (name, None) => Some(name.to_owned()),
        (name, Some(OVERWORLD)) => Some(name.to_owned()),
        (_, Some(_)) => None,
    }
}

/// Migrates a stored world value to the key form: a bare shared name meant the overworld.
/// Idempotent; every other value (a custom world, an already keyed value, garbage) is returned
/// unchanged.
#[must_use]
pub fn canonical(raw: &str) -> String {
    match split_key(raw) {
        (name, None) if is_shared(name) => format!("{name}{SEPARATOR}{OVERWORLD}"),
        _ => raw.to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn voice_ids_are_bare_names_and_ambiguous_dimensions_have_none() {
        set_shared_names(vec!["world".to_owned()]);
        assert_eq!(voice_id("pockets").as_deref(), Some("pockets"));
        assert_eq!(voice_id("world|minecraft:overworld").as_deref(), Some("world"));
        assert_eq!(voice_id("world").as_deref(), Some("world"));
        assert_eq!(voice_id("world|minecraft:the_nether"), None);
        assert_eq!(voice_id("world|minecraft:the_end"), None);
    }


    #[test]
    fn shared_names_get_a_dimension_and_custom_worlds_do_not() {
        assert_eq!(format_key("world", "minecraft:overworld"), "world|minecraft:overworld");
        assert_eq!(format_key("world", "minecraft:the_nether"), "world|minecraft:the_nether");
        assert_eq!(format_key("world", "minecraft:the_end"), "world|minecraft:the_end");
        assert_eq!(format_key("wiaj_interior", "minecraft:overworld"), "wiaj_interior");
    }

    #[test]
    fn keys_split_back_into_name_and_dimension() {
        assert_eq!(split_key("world|minecraft:the_nether"), ("world", Some("minecraft:the_nether")));
        assert_eq!(split_key("world"), ("world", None));
        assert_eq!(split_key("wiaj_interior"), ("wiaj_interior", None));
        // a '|' that does not introduce a dimension belongs to the name
        assert_eq!(split_key("a|b"), ("a|b", None));
        assert_eq!(split_key("a|b|minecraft:overworld"), ("a|b", Some("minecraft:overworld")));
        assert_eq!(split_key("|minecraft:overworld"), ("|minecraft:overworld", None));
        assert_eq!(split_key(""), ("", None));
        assert_eq!(split_key("world|"), ("world|", None));
        assert_eq!(split_key("world|Minecraft:Overworld"), ("world|Minecraft:Overworld", None));
    }

    #[test]
    fn legacy_bare_shared_name_means_the_overworld() {
        assert_eq!(canonical("world"), "world|minecraft:overworld");
        // idempotent, and keyed values are untouched
        assert_eq!(canonical("world|minecraft:overworld"), "world|minecraft:overworld");
        assert_eq!(canonical("world|minecraft:the_nether"), "world|minecraft:the_nether");
        assert_eq!(canonical(&canonical("world")), "world|minecraft:overworld");
        // custom worlds and unknown text are never touched
        assert_eq!(canonical("wiaj_interior"), "wiaj_interior");
        assert_eq!(canonical("world_nether"), "world_nether");
        assert_eq!(canonical(""), "");
        assert_eq!(canonical("???|"), "???|");
    }

    #[test]
    fn players_see_a_readable_world_name() {
        assert_eq!(display_name("world|minecraft:overworld"), "world");
        assert_eq!(display_name("world|minecraft:the_nether"), "world_nether");
        assert_eq!(display_name("world|minecraft:the_end"), "world_the_end");
        assert_eq!(display_name("wiaj_interior"), "wiaj_interior");
        assert_eq!(display_name("world"), "world");
        assert_eq!(display_name(""), "");
    }

    #[test]
    fn shared_names_come_from_the_dimensions_that_repeat() {
        let worlds = [
            ("kids", "minecraft:overworld"),
            ("kids", "minecraft:the_nether"),
            ("kids", "minecraft:the_end"),
            ("wiaj_interior", "minecraft:overworld"),
        ];
        assert_eq!(shared_names_of(worlds), vec!["kids".to_owned()]);
        assert!(shared_names_of([("a", "minecraft:overworld")]).is_empty());
    }
}
