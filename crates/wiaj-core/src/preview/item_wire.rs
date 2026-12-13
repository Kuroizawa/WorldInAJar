//! Item stacks of the content item displays (plan 18 §3.6.2): the `ITEM_STACK` metadata value
//! (`ItemStack.OPTIONAL_STREAM_CODEC`: count, item id, component patch) and the few components
//! the previews send, written by hand like the rest of the entity metadata.
//!
//! Client facts (Minecraft 26.4): `ResolvableProfile.STREAM_CODEC` (either full / partial, the
//! partial profile's optional name, optional UUID and properties, then the skin patch of four
//! optionals); `BannerPatternLayers.STREAM_CODEC` (list of layers; a layer is the pattern holder
//! — VarInt 0 then the direct pattern: asset id and translation key — and the dye id);
//! `PotDecorations.STREAM_CODEC` (four optional `ItemStackTemplate`s: item id, count, component
//! patch). Component ids from the pinned server's `data_component.rs`.

use super::content::{BannerLayer, ItemRef, Profile};
use super::item_ids::item_id;

/// Data component ids (`pumpkin-data/src/generated/data_component.rs`).
pub mod component {
    /// `minecraft:enchantment_glint_override` (boolean).
    pub const ENCHANTMENT_GLINT_OVERRIDE: i32 = 21;
    /// `minecraft:dyed_color` (int, RGB).
    pub const DYED_COLOR: i32 = 48;
    /// `minecraft:profile` (resolvable profile).
    pub const PROFILE: i32 = 73;
    /// `minecraft:banner_patterns`.
    pub const BANNER_PATTERNS: i32 = 75;
    /// `minecraft:pot_decorations`.
    pub const POT_DECORATIONS: i32 = 77;
}

/// `ItemDisplayContext.NONE`.
pub const CONTEXT_NONE: u8 = 0;
/// `ItemDisplayContext.FIXED`.
pub const CONTEXT_FIXED: u8 = 8;

/// Longest player name of a profile (`ByteBufCodecs.PLAYER_NAME`); a longer one is left out.
const MAX_NAME: usize = 16;
/// Longest property name, value and signature (`ByteBufCodecs.GAME_PROFILE_PROPERTIES`).
const MAX_PROPERTY_NAME: usize = 64;
const MAX_PROPERTY_VALUE: usize = 32_767;
const MAX_PROPERTY_SIGNATURE: usize = 1024;
/// Most properties of a profile on the wire.
const MAX_PROPERTIES: usize = 16;
/// Longest identifier / translation key written (`Identifier.STREAM_CODEC`, `STRING_UTF8`).
const MAX_STRING: usize = 32_767;

#[derive(Default)]
struct W(Vec<u8>);

impl W {
    fn varint(&mut self, v: i32) {
        let mut v = u32::from_ne_bytes(v.to_ne_bytes());
        loop {
            if v & !0x7F == 0 {
                self.0.push(v.to_le_bytes()[0]);
                return;
            }
            self.0.push((v.to_le_bytes()[0] & 0x7F) | 0x80);
            v >>= 7;
        }
    }

    fn flag(&mut self, v: bool) {
        self.0.push(u8::from(v));
    }

    /// A string (VarInt byte length, UTF-8); the caller checked the bound.
    fn string(&mut self, s: &str) {
        self.varint(i32::try_from(s.len()).unwrap_or(0));
        self.0.extend_from_slice(s.as_bytes());
    }
}

/// The `ITEM_STACK` value of one item of `id` (count 1) with the given components (`(component
/// id, value bytes)`, in order; none removed).
#[must_use]
pub fn item_stack(id: u16, components: &[(i32, Vec<u8>)]) -> Vec<u8> {
    let mut w = W::default();
    w.varint(1);
    w.varint(i32::from(id));
    w.varint(i32::try_from(components.len()).unwrap_or(0));
    w.varint(0);
    for (cid, value) in components {
        w.varint(*cid);
        w.0.extend_from_slice(value);
    }
    w.0
}

/// The `profile` component of a head: a partial profile (name, UUID, properties) with an empty
/// skin patch; `None` when nothing is left to send (no name, no UUID, no property).
#[must_use]
pub fn profile_component(p: &Profile) -> Option<Vec<u8>> {
    let name = p.name.as_deref().filter(|n| !n.is_empty() && n.len() <= MAX_NAME);
    let props: Vec<_> = p
        .properties
        .iter()
        .filter(|q| {
            !q.name.is_empty()
                && q.name.len() <= MAX_PROPERTY_NAME
                && q.value.len() <= MAX_PROPERTY_VALUE
                && q.signature.as_ref().is_none_or(|s| s.len() <= MAX_PROPERTY_SIGNATURE)
        })
        .take(MAX_PROPERTIES)
        .collect();
    if name.is_none() && p.id.is_none() && props.is_empty() {
        return None;
    }
    let mut w = W::default();
    w.flag(false); // partial
    match name {
        Some(n) => {
            w.flag(true);
            w.string(n);
        }
        None => w.flag(false),
    }
    match p.id {
        Some(id) => {
            w.flag(true);
            for part in id {
                w.0.extend_from_slice(&part.to_be_bytes());
            }
        }
        None => w.flag(false),
    }
    w.varint(i32::try_from(props.len()).unwrap_or(0));
    for q in props {
        w.string(&q.name);
        w.string(&q.value);
        match q.signature.as_deref().filter(|s| !s.is_empty()) {
            Some(s) => {
                w.flag(true);
                w.string(s);
            }
            None => w.flag(false),
        }
    }
    for _ in 0..4 {
        w.flag(false); // texture, cape, elytra, model
    }
    Some(w.0)
}

/// The `banner_patterns` component: every layer as a direct pattern (no registry order needed).
/// Layers with an over-long id or key are left out.
#[must_use]
pub fn banner_patterns_component(layers: &[BannerLayer]) -> Vec<u8> {
    let ok: Vec<&BannerLayer> =
        layers.iter().filter(|l| l.asset.len() <= MAX_STRING && l.translation_key.len() <= MAX_STRING).collect();
    let mut w = W::default();
    w.varint(i32::try_from(ok.len()).unwrap_or(0));
    for l in ok {
        w.varint(0); // direct holder
        w.string(&l.asset);
        w.string(&l.translation_key);
        w.varint(i32::from(l.dye));
    }
    w.0
}

/// The `pot_decorations` component (back, left, right, front); a sherd the item table does not
/// know is left empty.
#[must_use]
pub fn pot_decorations_component(sherds: &[Option<String>; 4]) -> Vec<u8> {
    let mut w = W::default();
    for s in sherds {
        match s.as_deref().and_then(item_id) {
            Some(id) => {
                w.flag(true);
                w.varint(i32::from(id));
                w.varint(1);
                w.varint(0);
                w.varint(0);
            }
            None => w.flag(false),
        }
    }
    w.0
}

/// The stack of a campfire or lectern item: its id, `dyed_color` when set and the glint when
/// enchanted; `None` for an item the table does not know.
#[must_use]
pub fn item_ref_stack(r: &ItemRef) -> Option<Vec<u8>> {
    let id = item_id(&r.id)?;
    let mut comps: Vec<(i32, Vec<u8>)> = Vec::new();
    if r.glint {
        comps.push((component::ENCHANTMENT_GLINT_OVERRIDE, vec![1]));
    }
    if let Some(c) = r.dyed_color {
        comps.push((component::DYED_COLOR, c.to_be_bytes().to_vec()));
    }
    Some(item_stack(id, &comps))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::preview::content::ProfileProperty;

    #[test]
    fn golden_item_stack() {
        // stone (id 1), no components: count 1, id 1, 0 added, 0 removed.
        assert_eq!(item_stack(1, &[]), vec![1, 1, 0, 0]);
        // id 300 (VarInt AC 02) with one component 48 of 4 bytes.
        assert_eq!(item_stack(300, &[(48, vec![0, 0x11, 0x22, 0x33])]), vec![1, 0xAC, 0x02, 1, 0, 48, 0, 0x11, 0x22, 0x33]);
    }

    #[test]
    fn golden_profile() {
        let p = Profile { name: Some("Ab".into()), id: Some([1, 2, 3, 4]), properties: vec![] };
        let mut want = vec![0, 1, 2, b'A', b'b', 1];
        for i in [1i32, 2, 3, 4] {
            want.extend_from_slice(&i.to_be_bytes());
        }
        want.extend_from_slice(&[0, 0, 0, 0, 0]); // no properties, empty patch
        assert_eq!(profile_component(&p), Some(want));
        let p = Profile {
            name: Some("a_name_longer_than_16".into()),
            id: None,
            properties: vec![ProfileProperty { name: "textures".into(), value: "v".into(), signature: Some("s".into()) }],
        };
        let b = profile_component(&p).unwrap();
        let mut want = vec![0, 0, 0, 1, 8];
        want.extend_from_slice(b"textures");
        want.extend_from_slice(&[1, b'v', 1, 1, b's', 0, 0, 0, 0]);
        assert_eq!(b, want);
        assert_eq!(profile_component(&Profile::default()), None);
    }

    #[test]
    fn golden_banner_patterns() {
        let l = BannerLayer { asset: "a:b".into(), translation_key: "k".into(), dye: 14 };
        assert_eq!(banner_patterns_component(&[l]), vec![1, 0, 3, b'a', b':', b'b', 1, b'k', 14]);
        assert_eq!(banner_patterns_component(&[]), vec![0]);
    }

    #[test]
    fn pot_decorations_and_item_refs() {
        let id = item_id("minecraft:angler_pottery_sherd").unwrap();
        let b = pot_decorations_component(&[None, Some("minecraft:angler_pottery_sherd".into()), Some("x:unknown".into()), None]);
        let mut want = vec![0, 1];
        let mut w = W::default();
        w.varint(i32::from(id));
        want.extend_from_slice(&w.0);
        want.extend_from_slice(&[1, 0, 0, 0, 0]);
        assert_eq!(b, want);
        let r = ItemRef { id: "minecraft:leather_horse_armor".into(), dyed_color: Some(0x00FF_0000), glint: true };
        let s = item_ref_stack(&r).unwrap();
        assert_eq!(s.get(..1), Some(&[1u8][..]));
        assert!(s.ends_with(&[2, 0, 21, 1, 48, 0, 0xFF, 0, 0]));
        assert_eq!(item_ref_stack(&ItemRef { id: "x:none".into(), dyed_color: None, glint: false }), None);
    }
}
