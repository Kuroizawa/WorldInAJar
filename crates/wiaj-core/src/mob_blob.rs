//! Codec of the mob properties carried in [`crate::deferred::EntityBlob::data`] (Plan 08 B2).
//!
//! A non-player mob cannot be moved between worlds by the host (UPSTREAM E1): the plugin
//! re-creates it from what the API can read. When the destination chunk is not loaded the
//! captured properties are persisted as a deferred `SpawnEntity` action; this module defines the
//! key/value vocabulary of that blob and its (lenient) decoder.
//!
//! # Keys
//!
//! | key | meaning |
//! |---|---|
//! | `v` | codec version (`"1"`) |
//! | `name`, `name_visible` | custom name (plain text) and its visibility (`"1"`/`"0"`) |
//! | `health`, `max_health`, `absorption` | living state |
//! | `age` | living age (ticks, negative = baby) |
//! | `fire` | fire ticks |
//! | `vx`, `vy`, `vz` | velocity |
//! | `silent`, `glowing`, `gravity`, `invulnerable`, `invisible`, `ai_disabled` | flags |
//! | `eq.<slot>` | equipment, an item serialized as a JSON object (see [`encode_item`]) |
//! | `kind` | mob-data variant (`sheep`, `wolf`, ... or `generic`) |
//! | `d.<field>` | fields of that variant |
//!
//! The decoder ignores unknown keys and falls back to a default for every missing or malformed
//! value, so a hand-edited or older `deferred.json` never prevents a spawn.

use crate::deferred::{ItemBlob, base64_decode, base64_encode};

/// Current codec version stored under the `v` key.
pub const VERSION: &str = "1";
/// The equipment slot names, in the order they are captured.
pub const EQUIPMENT_SLOTS: [&str; 8] = [
    "main_hand", "off_hand", "feet", "legs", "chest", "head", "body", "saddle",
];

/// The mob-specific data variant (mirrors the WIT `mob-data`).
#[derive(Clone, Debug, PartialEq)]
pub enum MobSpecific {
    /// No specialized data.
    Generic,
    /// Sheep.
    Sheep {
        /// Dye colour name (lower-case).
        color: String,
        /// Sheared.
        sheared: bool,
    },
    /// Wolf.
    Wolf {
        /// Tamed.
        tamed: bool,
        /// Owner UUID (hex, 32 chars).
        owner: Option<String>,
        /// Sitting.
        sitting: bool,
        /// Collar colour name.
        collar: String,
        /// Angry.
        angry: bool,
        /// Begging.
        begging: bool,
    },
    /// Cat.
    Cat {
        /// Tamed.
        tamed: bool,
        /// Owner UUID (hex, 32 chars).
        owner: Option<String>,
        /// Sitting.
        sitting: bool,
        /// Collar colour name.
        collar: String,
    },
    /// Villager.
    Villager {
        /// Profession name (lower-case).
        profession: String,
        /// Level.
        level: u8,
        /// Experience.
        experience: u32,
    },
    /// Creeper.
    Creeper {
        /// Powered.
        powered: bool,
        /// Fuse.
        fuse: i32,
        /// Ignited.
        ignited: bool,
        /// Explosion radius.
        radius: u8,
    },
    /// Slime / magma cube.
    Slime {
        /// Size.
        size: i32,
    },
    /// Enderman.
    Enderman {
        /// Carried block state id.
        carried: Option<u16>,
        /// Screaming.
        screaming: bool,
        /// Staring.
        staring: bool,
    },
    /// Iron golem.
    IronGolem {
        /// Built by a player.
        player_created: bool,
    },
    /// Fox.
    Fox {
        /// Sitting.
        sitting: bool,
        /// Sleeping.
        sleeping: bool,
        /// Crouching.
        crouching: bool,
    },
    /// Ageable animal.
    Ageable {
        /// Baby.
        baby: bool,
        /// Age.
        age: i32,
        /// Love ticks.
        in_love: i32,
    },
    /// Zombie.
    Zombie {
        /// Baby.
        baby: bool,
        /// Can break doors.
        can_break_doors: bool,
    },
    /// Shulker.
    Shulker {
        /// Attached face name.
        face: String,
        /// Peek amount.
        peek: u8,
        /// Colour name.
        color: Option<String>,
    },
}

/// Everything captured from a mob (apart from type, position and rotation, which travel in the
/// deferred action itself).
#[derive(Clone, Debug, PartialEq)]
pub struct MobProps {
    /// Custom name as plain text.
    pub custom_name: Option<String>,
    /// Custom name visible.
    pub name_visible: bool,
    /// Health.
    pub health: f32,
    /// Maximum health.
    pub max_health: f32,
    /// Absorption.
    pub absorption: f32,
    /// Living age (ticks).
    pub age: i32,
    /// Fire ticks.
    pub fire_ticks: i32,
    /// Velocity.
    pub velocity: [f64; 3],
    /// Silent.
    pub silent: bool,
    /// Glowing.
    pub glowing: bool,
    /// Has gravity.
    pub gravity: bool,
    /// Invulnerable.
    pub invulnerable: bool,
    /// Invisible.
    pub invisible: bool,
    /// AI disabled (`None` when the entity is not a mob).
    pub ai_disabled: Option<bool>,
    /// Specialized data.
    pub specific: MobSpecific,
    /// Equipment: `(slot name, item)`.
    pub equipment: Vec<(String, ItemBlob)>,
}

impl Default for MobProps {
    fn default() -> Self {
        Self {
            custom_name: None,
            name_visible: false,
            health: 1.0,
            max_health: 0.0,
            absorption: 0.0,
            age: 0,
            fire_ticks: 0,
            velocity: [0.0; 3],
            silent: false,
            glowing: false,
            gravity: true,
            invulnerable: false,
            invisible: false,
            ai_disabled: None,
            specific: MobSpecific::Generic,
            equipment: Vec::new(),
        }
    }
}

fn flag(v: bool) -> String {
    if v { "1" } else { "0" }.to_owned()
}

fn put(out: &mut Vec<(String, String)>, key: &str, value: String) {
    out.push((key.to_owned(), value));
}

/// Serializes an item as a compact JSON object `{"k":key,"c":count,"p":[[name,base64],...]}`.
#[must_use]
pub fn encode_item(item: &ItemBlob) -> String {
    let comps: Vec<serde_json::Value> = item
        .components
        .iter()
        .map(|(name, bytes)| serde_json::json!([name, base64_encode(bytes)]))
        .collect();
    serde_json::json!({ "k": item.key, "c": item.count, "p": comps }).to_string()
}

/// Parses an item written by [`encode_item`]; `None` when malformed.
#[must_use]
pub fn decode_item(raw: &str) -> Option<ItemBlob> {
    let value: serde_json::Value = serde_json::from_str(raw).ok()?;
    let key = value.get("k")?.as_str()?.to_owned();
    let count = u8::try_from(value.get("c")?.as_u64()?).ok()?;
    let mut components = Vec::new();
    if let Some(list) = value.get("p").and_then(serde_json::Value::as_array) {
        for pair in list {
            let arr = pair.as_array()?;
            let name = arr.first()?.as_str()?.to_owned();
            let bytes = base64_decode(arr.get(1)?.as_str()?).ok()?;
            components.push((name, bytes));
        }
    }
    Some(ItemBlob { key, count, components })
}

/// Encodes `props` into the key/value list of an `EntityBlob`.
#[must_use]
pub fn encode(props: &MobProps) -> Vec<(String, String)> {
    let mut out = Vec::new();
    put(&mut out, "v", VERSION.to_owned());
    if let Some(name) = &props.custom_name {
        put(&mut out, "name", name.clone());
    }
    put(&mut out, "name_visible", flag(props.name_visible));
    put(&mut out, "health", format!("{:?}", props.health));
    put(&mut out, "max_health", format!("{:?}", props.max_health));
    put(&mut out, "absorption", format!("{:?}", props.absorption));
    put(&mut out, "age", props.age.to_string());
    put(&mut out, "fire", props.fire_ticks.to_string());
    put(&mut out, "vx", format!("{:?}", props.velocity[0]));
    put(&mut out, "vy", format!("{:?}", props.velocity[1]));
    put(&mut out, "vz", format!("{:?}", props.velocity[2]));
    put(&mut out, "silent", flag(props.silent));
    put(&mut out, "glowing", flag(props.glowing));
    put(&mut out, "gravity", flag(props.gravity));
    put(&mut out, "invulnerable", flag(props.invulnerable));
    put(&mut out, "invisible", flag(props.invisible));
    if let Some(ai) = props.ai_disabled {
        put(&mut out, "ai_disabled", flag(ai));
    }
    for (slot, item) in &props.equipment {
        put(&mut out, &format!("eq.{slot}"), encode_item(item));
    }
    encode_specific(&mut out, &props.specific);
    out
}

fn encode_specific(out: &mut Vec<(String, String)>, specific: &MobSpecific) {
    let mut d = |k: &str, v: String| out.push((format!("d.{k}"), v));
    let kind = match specific {
        MobSpecific::Generic => "generic",
        MobSpecific::Sheep { color, sheared } => {
            d("color", color.clone());
            d("sheared", flag(*sheared));
            "sheep"
        }
        MobSpecific::Wolf { tamed, owner, sitting, collar, angry, begging } => {
            d("tamed", flag(*tamed));
            if let Some(o) = owner {
                d("owner", o.clone());
            }
            d("sitting", flag(*sitting));
            d("collar", collar.clone());
            d("angry", flag(*angry));
            d("begging", flag(*begging));
            "wolf"
        }
        MobSpecific::Cat { tamed, owner, sitting, collar } => {
            d("tamed", flag(*tamed));
            if let Some(o) = owner {
                d("owner", o.clone());
            }
            d("sitting", flag(*sitting));
            d("collar", collar.clone());
            "cat"
        }
        MobSpecific::Villager { profession, level, experience } => {
            d("profession", profession.clone());
            d("level", level.to_string());
            d("xp", experience.to_string());
            "villager"
        }
        MobSpecific::Creeper { powered, fuse, ignited, radius } => {
            d("powered", flag(*powered));
            d("fuse", fuse.to_string());
            d("ignited", flag(*ignited));
            d("radius", radius.to_string());
            "creeper"
        }
        MobSpecific::Slime { size } => {
            d("size", size.to_string());
            "slime"
        }
        MobSpecific::Enderman { carried, screaming, staring } => {
            if let Some(c) = carried {
                d("carried", c.to_string());
            }
            d("screaming", flag(*screaming));
            d("staring", flag(*staring));
            "enderman"
        }
        MobSpecific::IronGolem { player_created } => {
            d("player_created", flag(*player_created));
            "iron_golem"
        }
        MobSpecific::Fox { sitting, sleeping, crouching } => {
            d("sitting", flag(*sitting));
            d("sleeping", flag(*sleeping));
            d("crouching", flag(*crouching));
            "fox"
        }
        MobSpecific::Ageable { baby, age, in_love } => {
            d("baby", flag(*baby));
            d("age", age.to_string());
            d("in_love", in_love.to_string());
            "ageable"
        }
        MobSpecific::Zombie { baby, can_break_doors } => {
            d("baby", flag(*baby));
            d("break_doors", flag(*can_break_doors));
            "zombie"
        }
        MobSpecific::Shulker { face, peek, color } => {
            d("face", face.clone());
            d("peek", peek.to_string());
            if let Some(c) = color {
                d("color", c.clone());
            }
            "shulker"
        }
    };
    out.push(("kind".to_owned(), kind.to_owned()));
}

struct View<'a> {
    data: &'a [(String, String)],
}

impl View<'_> {
    fn get(&self, key: &str) -> Option<&str> {
        self.data.iter().find(|(k, _)| k == key).map(|(_, v)| v.as_str())
    }
    fn flag(&self, key: &str, default: bool) -> bool {
        match self.get(key) {
            Some("1") => true,
            Some("0") => false,
            _ => default,
        }
    }
    fn parse<T: std::str::FromStr>(&self, key: &str, default: T) -> T {
        self.get(key).and_then(|v| v.parse().ok()).unwrap_or(default)
    }
    fn float32(&self, key: &str, default: f32) -> f32 {
        let v: f32 = self.parse(key, default);
        if v.is_finite() { v } else { default }
    }
    fn float64(&self, key: &str, default: f64) -> f64 {
        let v: f64 = self.parse(key, default);
        if v.is_finite() { v } else { default }
    }
    fn string(&self, key: &str, default: &str) -> String {
        self.get(key).unwrap_or(default).to_owned()
    }
}

/// Decodes a blob written by [`encode`]. Lenient: unknown keys are ignored and a missing or
/// malformed value takes its default. Returns `None` only for an incompatible codec version.
#[must_use]
pub fn decode(data: &[(String, String)]) -> Option<MobProps> {
    let view = View { data };
    if let Some(v) = view.get("v")
        && v != VERSION
    {
        return None;
    }
    let def = MobProps::default();
    let mut equipment = Vec::new();
    for slot in EQUIPMENT_SLOTS {
        if let Some(item) = view.get(&format!("eq.{slot}")).and_then(decode_item) {
            equipment.push((slot.to_owned(), item));
        }
    }
    Some(MobProps {
        custom_name: view.get("name").map(str::to_owned),
        name_visible: view.flag("name_visible", def.name_visible),
        health: view.float32("health", def.health),
        max_health: view.float32("max_health", def.max_health),
        absorption: view.float32("absorption", def.absorption),
        age: view.parse("age", def.age),
        fire_ticks: view.parse("fire", def.fire_ticks),
        velocity: [view.float64("vx", 0.0), view.float64("vy", 0.0), view.float64("vz", 0.0)],
        silent: view.flag("silent", def.silent),
        glowing: view.flag("glowing", def.glowing),
        gravity: view.flag("gravity", def.gravity),
        invulnerable: view.flag("invulnerable", def.invulnerable),
        invisible: view.flag("invisible", def.invisible),
        ai_disabled: view.get("ai_disabled").map(|v| v == "1"),
        specific: decode_specific(&view),
        equipment,
    })
}

fn decode_specific(v: &View<'_>) -> MobSpecific {
    let owner = v
        .get("d.owner")
        .filter(|o| o.len() == 32 && o.bytes().all(|b| b.is_ascii_hexdigit()))
        .map(str::to_owned);
    match v.get("kind") {
        Some("sheep") => MobSpecific::Sheep {
            color: v.string("d.color", "white"),
            sheared: v.flag("d.sheared", false),
        },
        Some("wolf") => MobSpecific::Wolf {
            tamed: v.flag("d.tamed", false),
            owner,
            sitting: v.flag("d.sitting", false),
            collar: v.string("d.collar", "red"),
            angry: v.flag("d.angry", false),
            begging: v.flag("d.begging", false),
        },
        Some("cat") => MobSpecific::Cat {
            tamed: v.flag("d.tamed", false),
            owner,
            sitting: v.flag("d.sitting", false),
            collar: v.string("d.collar", "red"),
        },
        Some("villager") => MobSpecific::Villager {
            profession: v.string("d.profession", "none"),
            level: v.parse("d.level", 1u8),
            experience: v.parse("d.xp", 0u32),
        },
        Some("creeper") => MobSpecific::Creeper {
            powered: v.flag("d.powered", false),
            fuse: v.parse("d.fuse", 30i32),
            ignited: v.flag("d.ignited", false),
            radius: v.parse("d.radius", 3u8),
        },
        Some("slime") => MobSpecific::Slime { size: v.parse("d.size", 1i32) },
        Some("enderman") => MobSpecific::Enderman {
            carried: v.get("d.carried").and_then(|c| c.parse().ok()),
            screaming: v.flag("d.screaming", false),
            staring: v.flag("d.staring", false),
        },
        Some("iron_golem") => MobSpecific::IronGolem { player_created: v.flag("d.player_created", false) },
        Some("fox") => MobSpecific::Fox {
            sitting: v.flag("d.sitting", false),
            sleeping: v.flag("d.sleeping", false),
            crouching: v.flag("d.crouching", false),
        },
        Some("ageable") => MobSpecific::Ageable {
            baby: v.flag("d.baby", false),
            age: v.parse("d.age", 0i32),
            in_love: v.parse("d.in_love", 0i32),
        },
        Some("zombie") => MobSpecific::Zombie {
            baby: v.flag("d.baby", false),
            can_break_doors: v.flag("d.break_doors", false),
        },
        Some("shulker") => MobSpecific::Shulker {
            face: v.string("d.face", "down"),
            peek: v.parse("d.peek", 0u8),
            color: v.get("d.color").map(str::to_owned),
        },
        _ => MobSpecific::Generic,
    }
}

/// Normalizes an entity type key for comparisons: lower-case, without the `minecraft:` prefix.
#[must_use]
pub fn normalize_type_key(key: &str) -> String {
    let lower = key.trim().to_ascii_lowercase();
    lower.strip_prefix("minecraft:").unwrap_or(&lower).to_owned()
}

/// Whether `type_key` is on the `transfer.mob-blacklist` (prefix- and case-insensitive).
#[must_use]
pub fn is_blacklisted(blacklist: &[String], type_key: &str) -> bool {
    let want = normalize_type_key(type_key);
    blacklist.iter().any(|b| normalize_type_key(b) == want)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_item() -> ItemBlob {
        ItemBlob {
            key: "minecraft:diamond_sword".into(),
            count: 1,
            components: vec![
                ("custom_name".into(), vec![1, 2, 3, 255, 0]),
                ("enchantments".into(), vec![]),
            ],
        }
    }

    fn full_props(specific: MobSpecific) -> MobProps {
        MobProps {
            custom_name: Some("Bob \"the\" cow".into()),
            name_visible: true,
            health: 7.5,
            max_health: 10.0,
            absorption: 2.0,
            age: -24000,
            fire_ticks: 40,
            velocity: [0.1, -0.0784, 0.25],
            silent: true,
            glowing: true,
            gravity: false,
            invulnerable: true,
            invisible: true,
            ai_disabled: Some(true),
            specific,
            equipment: vec![("main_hand".into(), sample_item()), ("head".into(), sample_item())],
        }
    }

    #[test]
    fn item_codec_roundtrips_binary_components() {
        let item = sample_item();
        assert_eq!(decode_item(&encode_item(&item)), Some(item));
        assert_eq!(decode_item("not json"), None);
        assert_eq!(decode_item("{\"k\":\"x\",\"c\":300}"), None);
        assert_eq!(decode_item("{\"k\":\"x\",\"c\":2,\"p\":[[\"a\",\"@@\"]]}"), None);
    }

    #[test]
    fn every_variant_roundtrips() {
        let variants = vec![
            MobSpecific::Generic,
            MobSpecific::Sheep { color: "pink".into(), sheared: true },
            MobSpecific::Wolf {
                tamed: true,
                owner: Some("00000000000000000000000000000001".into()),
                sitting: true,
                collar: "blue".into(),
                angry: false,
                begging: true,
            },
            MobSpecific::Cat { tamed: true, owner: None, sitting: false, collar: "red".into() },
            MobSpecific::Villager { profession: "farmer".into(), level: 3, experience: 20 },
            MobSpecific::Creeper { powered: true, fuse: 12, ignited: false, radius: 5 },
            MobSpecific::Slime { size: 4 },
            MobSpecific::Enderman { carried: Some(9), screaming: true, staring: false },
            MobSpecific::IronGolem { player_created: true },
            MobSpecific::Fox { sitting: true, sleeping: false, crouching: true },
            MobSpecific::Ageable { baby: true, age: -100, in_love: 600 },
            MobSpecific::Zombie { baby: true, can_break_doors: true },
            MobSpecific::Shulker { face: "up".into(), peek: 30, color: Some("lime".into()) },
        ];
        for specific in variants {
            let props = full_props(specific);
            let blob = encode(&props);
            assert_eq!(decode(&blob), Some(props.clone()), "{props:?}");
        }
    }

    #[test]
    fn roundtrip_survives_the_deferred_json_codec() {
        use crate::deferred::{Action, EntityBlob, Queue};
        let props = full_props(MobSpecific::Sheep { color: "red".into(), sheared: false });
        let mut q = Queue::new();
        let _ = q.push(
            "world|minecraft:overworld",
            Action::SpawnEntity {
                pos: [1.5, 64.0, -3.5],
                yaw: 90.0,
                pitch: 5.0,
                entity: EntityBlob { type_key: "minecraft:sheep".into(), data: encode(&props) },
            },
        );
        let json = q.to_json().unwrap();
        let mut back = Queue::from_json(&json).unwrap();
        let entries = back.take_chunk("world|minecraft:overworld", 0, -1);
        assert_eq!(entries.len(), 1);
        match &entries[0].action {
            Action::SpawnEntity { entity, .. } => assert_eq!(decode(&entity.data), Some(props)),
            other => panic!("unexpected {other:?}"),
        }
    }

    #[test]
    fn decoder_is_lenient() {
        // empty blob: all defaults
        let props = decode(&[]).unwrap();
        assert_eq!(props, MobProps::default());
        // garbage values fall back, unknown keys are ignored
        let data = vec![
            ("health".to_owned(), "NaN".to_owned()),
            ("age".to_owned(), "soon".to_owned()),
            ("vx".to_owned(), "inf".to_owned()),
            ("kind".to_owned(), "dragon".to_owned()),
            ("eq.head".to_owned(), "{broken".to_owned()),
            ("eq.nowhere".to_owned(), "{}".to_owned()),
            ("future.key".to_owned(), "x".to_owned()),
        ];
        let props = decode(&data).unwrap();
        assert_eq!(props.health, 1.0);
        assert_eq!(props.age, 0);
        assert_eq!(props.velocity, [0.0; 3]);
        assert_eq!(props.specific, MobSpecific::Generic);
        assert!(props.equipment.is_empty());
        // an incompatible version is refused
        assert_eq!(decode(&[("v".to_owned(), "2".to_owned())]), None);
        // a malformed owner uuid is dropped
        let data = vec![
            ("kind".to_owned(), "wolf".to_owned()),
            ("d.owner".to_owned(), "zz".to_owned()),
        ];
        match decode(&data).unwrap().specific {
            MobSpecific::Wolf { owner, .. } => assert_eq!(owner, None),
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn blacklist_matching_ignores_prefix_and_case() {
        let list = vec!["minecraft:villager".to_owned(), "Wither".to_owned()];
        assert!(is_blacklisted(&list, "minecraft:villager"));
        assert!(is_blacklisted(&list, "villager"));
        assert!(is_blacklisted(&list, "minecraft:wither"));
        assert!(!is_blacklisted(&list, "minecraft:wither_skeleton"));
        assert!(!is_blacklisted(&[], "villager"));
    }
}
