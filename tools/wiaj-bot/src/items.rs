//! Readable forms of the item components the plugin sends on content item displays (plan 18
//! phase 8): the bot's own decoders, written from the client's stream codecs (Pumpkin's own
//! banner pattern decoder expects registry ids and is not used).

use pumpkin_data::item::Item;

/// Dye names by id (`DyeColor`).
const DYES: [&str; 16] = [
    "white", "orange", "magenta", "light_blue", "yellow", "lime", "pink", "gray", "light_gray", "cyan", "purple",
    "blue", "brown", "green", "red", "black",
];

struct R<'a>(&'a [u8]);

impl R<'_> {
    fn u8(&mut self) -> Option<u8> {
        let (f, rest) = self.0.split_first()?;
        self.0 = rest;
        Some(*f)
    }

    fn varint(&mut self) -> Option<i32> {
        let mut v: u32 = 0;
        for i in 0..5 {
            let b = self.u8()?;
            v |= u32::from(b & 0x7F) << (7 * i);
            if b & 0x80 == 0 {
                return Some(i32::from_ne_bytes(v.to_ne_bytes()));
            }
        }
        None
    }

    fn string(&mut self) -> Option<String> {
        let n = usize::try_from(self.varint()?).ok()?;
        if self.0.len() < n {
            return None;
        }
        let (a, rest) = self.0.split_at(n);
        self.0 = rest;
        Some(String::from_utf8_lossy(a).into_owned())
    }
}

/// The item name of protocol id `id` (`minecraft:` stripped).
pub fn item_name(id: i32) -> String {
    u16::try_from(id).ok().and_then(Item::from_id).map_or_else(|| format!("#{id}"), |i| i.registry_key.to_owned())
}

/// The protocol id of item `name`.
pub fn item_id(name: &str) -> Option<i32> {
    Item::from_registry_key(name).map(|i| i32::from(i.id))
}

/// `profile`: the name of the partial profile (`-` without one).
pub fn profile_text(b: &[u8]) -> Option<String> {
    let mut r = R(b);
    if r.u8()? != 0 {
        return None;
    }
    Some(if r.u8()? == 1 { r.string()? } else { "-".to_owned() })
}

/// `banner_patterns`: `pattern/dye` per layer, comma separated (`minecraft:` stripped).
pub fn banner_patterns_text(b: &[u8]) -> Option<String> {
    let mut r = R(b);
    let n = r.varint()?;
    let mut out = Vec::new();
    for _ in 0..n.max(0) {
        if r.varint()? != 0 {
            return None;
        }
        let asset = r.string()?;
        let _key = r.string()?;
        let dye = usize::try_from(r.varint()?).ok()?;
        out.push(format!("{}/{}", asset.strip_prefix("minecraft:").unwrap_or(&asset), DYES.get(dye)?));
    }
    Some(out.join(","))
}

/// `pot_decorations`: `back,left,right,front` item names, `-` for an empty side.
pub fn pot_decorations_text(b: &[u8]) -> Option<String> {
    let mut r = R(b);
    let mut out = Vec::new();
    for _ in 0..4 {
        if r.u8()? == 1 {
            let id = r.varint()?;
            r.varint()?;
            r.varint()?;
            r.varint()?;
            out.push(item_name(id));
        } else {
            out.push("-".to_owned());
        }
    }
    Some(out.join(","))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The plugin's generated item table equals the server's own item data (plan 18 phase 8).
    #[test]
    fn item_ids_match_pumpkin_data() {
        let table = &wiaj_core::preview::item_ids::ITEMS;
        for (name, id) in table.iter() {
            let item = Item::from_registry_key(name).unwrap_or_else(|| panic!("{name} unknown to pumpkin-data"));
            assert_eq!(item.id, *id, "{name}");
        }
        // and nothing is missing: every id of pumpkin-data is in the table
        let mut n = 0;
        while let Some(item) = Item::from_id(n) {
            assert!(table.iter().any(|(k, i)| *k == item.registry_key && *i == item.id), "{} missing", item.registry_key);
            n += 1;
        }
        assert_eq!(usize::from(n), table.len());
    }

    #[test]
    fn decodes_what_the_plugin_encodes() {
        use wiaj_core::preview::content::{BannerLayer, Profile};
        use wiaj_core::preview::item_wire::{banner_patterns_component, pot_decorations_component, profile_component};
        let p = Profile { name: Some("Alex".into()), id: Some([1, 2, 3, 4]), properties: vec![] };
        assert_eq!(profile_text(&profile_component(&p).unwrap()).as_deref(), Some("Alex"));
        let l = |a: &str, dye| BannerLayer { asset: a.into(), translation_key: "k".into(), dye };
        let b = banner_patterns_component(&[l("minecraft:stripe_top", 14), l("minecraft:border", 15)]);
        assert_eq!(banner_patterns_text(&b).as_deref(), Some("stripe_top/red,border/black"));
        let s = pot_decorations_component(&[Some("minecraft:angler_pottery_sherd".into()), None, None, Some("minecraft:brick".into())]);
        assert_eq!(pot_decorations_text(&s).as_deref(), Some("angler_pottery_sherd,-,-,brick"));
    }
}
