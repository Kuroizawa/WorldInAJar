//! Non-player living entities through portals (spec03 §B.3, §B.7, §B.8 living branches;
//! Plan 08 B) and the capture / re-creation code shared with `entities::relocate_cell`.
//!
//! # Transfer = re-create (UPSTREAM E1)
//!
//! The host cannot move a non-player entity between worlds (`Entity::teleport` ignores the
//! world). A mob therefore crosses a portal as a **copy**: the properties the API can read
//! ([`capture`]) are applied to a freshly spawned entity of the same type at the destination
//! ([`spawn_copy`]), and only then is the original removed and its disappearance confirmed. When
//! the destination chunk is not loaded the captured properties are persisted as a deferred
//! `SpawnEntity` ([`wiaj_core::mob_blob`]) **before** the original is removed.
//!
//! # What is copied
//!
//! type; custom name (plain text, styling is flattened by the host) and its visibility; health,
//! maximum health, absorption; age (baby / adult); the mob-data variant (sheep colour/sheared,
//! wolf and cat tame/owner/sitting/collar/anger/begging, villager profession/level/xp, creeper
//! powered/fuse/ignited/radius, slime size, enderman carried block/screaming/staring, iron golem
//! player-created, fox sitting/sleeping/crouching, ageable baby/age/love, zombie baby/door
//! breaking, shulker face/peek/colour); all eight equipment slots as full stacks; fire ticks;
//! velocity; yaw and pitch; the silent, glowing, gravity, invulnerable and invisible flags; AI
//! disabled.
//!
//! Not copied (the API cannot read it): UUID, villager trades and biome type, wolf / cat /
//! frog / axolotl variants, potion effects, the brain (memories, targets), leash holder,
//! chest / saddle inventories of horses and llamas, entity custom data of other plugins,
//! passengers (a mob with a passenger or vehicle never transfers).
//!
//! # Cost
//!
//! Discovery runs every 2 ticks and only around portals that have an online player within
//! 48 blocks (exterior) or an occupant (interior door): one `get_nearby_entities` per anchor
//! player, at most 16 mobs evaluated per run. With no player near a portal the phase makes no
//! host call at all.

use std::collections::HashSet;

use pumpkin_plugin_api::text::TextComponent;
use pumpkin_plugin_api::uuid::Uuid;
use pumpkin_plugin_api::world::EquipmentSlot;
use pumpkin_plugin_api::{
    AgeableData, CatData, CreeperData, DyeColor, EndermanData, Entity, EntityType, FoxData, IronGolemData,
    MobData, Server, SheepData, ShulkerData, SlimeData, VillagerData, VillagerProfession, World, WolfData,
    ZombieData,
};
use pumpkin_plugin_api::BlockDirection;
use tracing::{debug, warn};
use wiaj_core::deferred::{Action, EntityBlob};
use wiaj_core::face::Face;
use wiaj_core::ids::JarId;
use wiaj_core::mob_blob::{self, EQUIPMENT_SLOTS, MobProps, MobSpecific};
use wiaj_core::transfer::{
    CARRIED_EXIT_LIFT, approaches_exterior_door, approaches_interior_door, box_contains,
    inside_destination, outside_destination, synthetic_previous,
};

use crate::interior::arrival::Place;
use crate::interior::world;
use crate::state::{self, PlayerSnapshot};
use crate::tick::{self, Budget};
use crate::transfer::items::{Door, doors_near, interior_door_of};
use crate::{carrier, deferred, hooks, items, storage};

/// Mob discovery interval (ticks).
const SCAN_INTERVAL_TICKS: u64 = 2;
/// Exterior portals are only watched while a player is within this distance of their scan box.
pub const PLAYER_RADIUS: f64 = 48.0;
/// Mobs evaluated (past the coarse region test) per run.
const MAX_EVALUATED_PER_RUN: u32 = 16;
/// Region around a door (blocks) inside which a mob is evaluated at all.
const REGION_MARGIN: f64 = 4.0;
/// Previous mob positions older than this are forgotten.
const PREV_MAX_AGE_TICKS: u64 = 20;
/// Maximum remembered previous positions.
const PREV_MAX_ENTRIES: usize = 256;

/// What one run of the phase did (selftest / diagnostics).
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct PhaseStats {
    /// Mobs that passed the coarse region test.
    pub evaluated: u32,
    /// Host calls made by the phase itself (excluding the shared player cache).
    pub host_calls: u32,
    /// Mobs transferred.
    pub transfers: u32,
}

impl PhaseStats {
    fn calls(&mut self, n: u32) {
        self.host_calls = self.host_calls.saturating_add(n);
    }
}

// ---------------------------------------------------------------------------------------------
// Entity type keys and mob-data conversions
// ---------------------------------------------------------------------------------------------

/// The registry key (`minecraft:zombified_piglin`) of an entity type, derived from the binding's
/// `Debug` output (`EntityType::ZombifiedPiglin`).
#[must_use]
pub fn entity_type_key(t: EntityType) -> String {
    let dbg = format!("{t:?}");
    let name = dbg.rsplit("::").next().unwrap_or(&dbg);
    let mut out = String::from("minecraft:");
    for (i, ch) in name.chars().enumerate() {
        if ch.is_ascii_uppercase() {
            if i > 0 {
                out.push('_');
            }
            out.push(ch.to_ascii_lowercase());
        } else {
            out.push(ch);
        }
    }
    out
}

fn dye_name(c: DyeColor) -> &'static str {
    match c {
        DyeColor::White => "white",
        DyeColor::Orange => "orange",
        DyeColor::Magenta => "magenta",
        DyeColor::LightBlue => "light_blue",
        DyeColor::Yellow => "yellow",
        DyeColor::Lime => "lime",
        DyeColor::Pink => "pink",
        DyeColor::Gray => "gray",
        DyeColor::LightGray => "light_gray",
        DyeColor::Cyan => "cyan",
        DyeColor::Purple => "purple",
        DyeColor::Blue => "blue",
        DyeColor::Brown => "brown",
        DyeColor::Green => "green",
        DyeColor::Red => "red",
        DyeColor::Black => "black",
    }
}

fn dye_from(name: &str) -> DyeColor {
    match name {
        "orange" => DyeColor::Orange,
        "magenta" => DyeColor::Magenta,
        "light_blue" => DyeColor::LightBlue,
        "yellow" => DyeColor::Yellow,
        "lime" => DyeColor::Lime,
        "pink" => DyeColor::Pink,
        "gray" => DyeColor::Gray,
        "light_gray" => DyeColor::LightGray,
        "cyan" => DyeColor::Cyan,
        "purple" => DyeColor::Purple,
        "blue" => DyeColor::Blue,
        "brown" => DyeColor::Brown,
        "green" => DyeColor::Green,
        "red" => DyeColor::Red,
        "black" => DyeColor::Black,
        _ => DyeColor::White,
    }
}

fn profession_name(p: VillagerProfession) -> &'static str {
    match p {
        VillagerProfession::None => "none",
        VillagerProfession::Armorer => "armorer",
        VillagerProfession::Butcher => "butcher",
        VillagerProfession::Cartographer => "cartographer",
        VillagerProfession::Cleric => "cleric",
        VillagerProfession::Farmer => "farmer",
        VillagerProfession::Fisherman => "fisherman",
        VillagerProfession::Fletcher => "fletcher",
        VillagerProfession::Leatherworker => "leatherworker",
        VillagerProfession::Librarian => "librarian",
        VillagerProfession::Mason => "mason",
        VillagerProfession::Nitwit => "nitwit",
        VillagerProfession::Shepherd => "shepherd",
        VillagerProfession::Toolsmith => "toolsmith",
        VillagerProfession::Weaponsmith => "weaponsmith",
    }
}

fn profession_from(name: &str) -> VillagerProfession {
    match name {
        "armorer" => VillagerProfession::Armorer,
        "butcher" => VillagerProfession::Butcher,
        "cartographer" => VillagerProfession::Cartographer,
        "cleric" => VillagerProfession::Cleric,
        "farmer" => VillagerProfession::Farmer,
        "fisherman" => VillagerProfession::Fisherman,
        "fletcher" => VillagerProfession::Fletcher,
        "leatherworker" => VillagerProfession::Leatherworker,
        "librarian" => VillagerProfession::Librarian,
        "mason" => VillagerProfession::Mason,
        "nitwit" => VillagerProfession::Nitwit,
        "shepherd" => VillagerProfession::Shepherd,
        "toolsmith" => VillagerProfession::Toolsmith,
        "weaponsmith" => VillagerProfession::Weaponsmith,
        _ => VillagerProfession::None,
    }
}

fn direction_name(d: BlockDirection) -> &'static str {
    match d {
        BlockDirection::Down => "down",
        BlockDirection::Up => "up",
        BlockDirection::North => "north",
        BlockDirection::South => "south",
        BlockDirection::West => "west",
        BlockDirection::East => "east",
    }
}

fn direction_from(name: &str) -> BlockDirection {
    match name {
        "up" => BlockDirection::Up,
        "north" => BlockDirection::North,
        "south" => BlockDirection::South,
        "west" => BlockDirection::West,
        "east" => BlockDirection::East,
        _ => BlockDirection::Down,
    }
}

fn uuid_hex(id: Uuid) -> String {
    format!("{:016x}{:016x}", id.high, id.low)
}

fn uuid_from_hex(hex: &str) -> Option<Uuid> {
    if hex.len() != 32 {
        return None;
    }
    let high = u64::from_str_radix(hex.get(..16)?, 16).ok()?;
    let low = u64::from_str_radix(hex.get(16..)?, 16).ok()?;
    Some(Uuid { high, low })
}

fn specific_from(data: &MobData) -> MobSpecific {
    match data {
        MobData::Sheep(d) => MobSpecific::Sheep {
            color: dye_name(d.color).to_owned(),
            sheared: d.is_sheared,
        },
        MobData::Wolf(d) => MobSpecific::Wolf {
            tamed: d.is_tamed,
            owner: d.owner.map(uuid_hex),
            sitting: d.is_sitting,
            collar: dye_name(d.collar_color).to_owned(),
            angry: d.is_angry,
            begging: d.is_begging,
        },
        MobData::Cat(d) => MobSpecific::Cat {
            tamed: d.is_tamed,
            owner: d.owner.map(uuid_hex),
            sitting: d.is_sitting,
            collar: dye_name(d.collar_color).to_owned(),
        },
        MobData::Villager(d) => MobSpecific::Villager {
            profession: profession_name(d.profession).to_owned(),
            level: d.level,
            experience: d.experience,
        },
        MobData::Creeper(d) => MobSpecific::Creeper {
            powered: d.is_powered,
            fuse: d.fuse,
            ignited: d.is_ignited,
            radius: d.explosion_radius,
        },
        MobData::Slime(d) => MobSpecific::Slime { size: d.size },
        MobData::Enderman(d) => MobSpecific::Enderman {
            carried: d.carried_block_state,
            screaming: d.is_screaming,
            staring: d.is_staring,
        },
        MobData::IronGolem(d) => MobSpecific::IronGolem {
            player_created: d.is_player_created,
        },
        MobData::Fox(d) => MobSpecific::Fox {
            sitting: d.is_sitting,
            sleeping: d.is_sleeping,
            crouching: d.is_crouching,
        },
        MobData::Ageable(d) => MobSpecific::Ageable {
            baby: d.is_baby,
            age: d.age,
            in_love: d.in_love_ticks,
        },
        MobData::Zombie(d) => MobSpecific::Zombie {
            baby: d.is_baby,
            can_break_doors: d.can_break_doors,
        },
        MobData::Shulker(d) => MobSpecific::Shulker {
            face: direction_name(d.attached_face).to_owned(),
            peek: d.peek_amount,
            color: d.color.map(|c| dye_name(c).to_owned()),
        },
        MobData::Generic => MobSpecific::Generic,
    }
}

// UPSTREAM E2: no entity NBT read/write: API getters only (missing)
fn mob_data_from(specific: &MobSpecific) -> MobData {
    match specific {
        MobSpecific::Generic => MobData::Generic,
        MobSpecific::Sheep { color, sheared } => MobData::Sheep(SheepData {
            color: dye_from(color),
            is_sheared: *sheared,
        }),
        MobSpecific::Wolf { tamed, owner, sitting, collar, angry, begging } => MobData::Wolf(WolfData {
            is_tamed: *tamed,
            owner: owner.as_deref().and_then(uuid_from_hex),
            is_sitting: *sitting,
            collar_color: dye_from(collar),
            is_angry: *angry,
            is_begging: *begging,
        }),
        MobSpecific::Cat { tamed, owner, sitting, collar } => MobData::Cat(CatData {
            is_tamed: *tamed,
            owner: owner.as_deref().and_then(uuid_from_hex),
            is_sitting: *sitting,
            collar_color: dye_from(collar),
        }),
        MobSpecific::Villager { profession, level, experience } => MobData::Villager(VillagerData {
            profession: profession_from(profession),
            level: *level,
            experience: *experience,
        }),
        MobSpecific::Creeper { powered, fuse, ignited, radius } => MobData::Creeper(CreeperData {
            is_powered: *powered,
            fuse: *fuse,
            is_ignited: *ignited,
            explosion_radius: *radius,
        }),
        MobSpecific::Slime { size } => MobData::Slime(SlimeData { size: *size }),
        MobSpecific::Enderman { carried, screaming, staring } => MobData::Enderman(EndermanData {
            carried_block_state: *carried,
            is_screaming: *screaming,
            is_staring: *staring,
        }),
        MobSpecific::IronGolem { player_created } => MobData::IronGolem(IronGolemData {
            is_player_created: *player_created,
        }),
        MobSpecific::Fox { sitting, sleeping, crouching } => MobData::Fox(FoxData {
            is_sitting: *sitting,
            is_sleeping: *sleeping,
            is_crouching: *crouching,
        }),
        MobSpecific::Ageable { baby, age, in_love } => MobData::Ageable(AgeableData {
            is_baby: *baby,
            age: *age,
            in_love_ticks: *in_love,
        }),
        MobSpecific::Zombie { baby, can_break_doors } => MobData::Zombie(ZombieData {
            is_baby: *baby,
            can_break_doors: *can_break_doors,
        }),
        MobSpecific::Shulker { face, peek, color } => MobData::Shulker(ShulkerData {
            attached_face: direction_from(face),
            peek_amount: *peek,
            color: color.as_deref().map(dye_from),
        }),
    }
}

fn slot_of(name: &str) -> Option<EquipmentSlot> {
    Some(match name {
        "main_hand" => EquipmentSlot::MainHand,
        "off_hand" => EquipmentSlot::OffHand,
        "feet" => EquipmentSlot::Feet,
        "legs" => EquipmentSlot::Legs,
        "chest" => EquipmentSlot::Chest,
        "head" => EquipmentSlot::Head,
        "body" => EquipmentSlot::Body,
        "saddle" => EquipmentSlot::Saddle,
        _ => return None,
    })
}

// ---------------------------------------------------------------------------------------------
// Capture and re-creation
// ---------------------------------------------------------------------------------------------

/// Everything read from a mob, plus the live equipment handles (full-fidelity copies).
pub struct Captured {
    /// Registry key (`minecraft:cow`).
    pub type_key: String,
    /// Entity type.
    pub entity_type: EntityType,
    /// The pure properties (equipment excluded; see `equipment`).
    pub props: MobProps,
    /// Equipment stack copies by slot name.
    pub equipment: Vec<(String, pumpkin_plugin_api::ItemStack)>,
}

// UPSTREAM E1: non-player entities cannot change worlds: re-created from API state (missing)
/// Reads every property listed in the module docs from `entity` (a living entity, never a
/// player). `None` when the entity is not living.
///
/// UPSTREAM E1/E2: the host can neither move a mob between worlds nor expose its NBT, so the
/// copy is limited to what the getters below return. When upstream adds entity NBT access or a
/// cross-world `teleport` this whole function disappears.
#[must_use]
pub async fn capture(entity: &Entity) -> Option<Captured> {
    let living = entity.as_living()?;
    let entity_type = entity.get_type();
    let mob = living.as_mob();
    let mut props = MobProps {
        custom_name: entity.get_custom_name().map(|t| t.get_text()),
        name_visible: entity.is_custom_name_visible(),
        health: living.get_health(),
        max_health: living.get_max_health(),
        absorption: living.get_absorption(),
        age: living.get_age(),
        fire_ticks: entity.get_fire_ticks(),
        velocity: {
            let v = entity.get_velocity();
            [v.0, v.1, v.2]
        },
        silent: entity.is_silent(),
        glowing: entity.is_glowing(),
        gravity: entity.has_gravity(),
        invulnerable: entity.is_invulnerable(),
        invisible: entity.is_invisible(),
        ai_disabled: mob.as_ref().map(pumpkin_plugin_api::Mob::is_ai_disabled),
        specific: mob
            .as_ref()
            .map_or(MobSpecific::Generic, |m| specific_from(&m.get_mob_data())),
        equipment: Vec::new(),
    };
    for finite in [&mut props.health, &mut props.max_health, &mut props.absorption] {
        if !finite.is_finite() {
            *finite = 0.0;
        }
    }
    if !props.velocity.iter().all(|c| c.is_finite()) {
        props.velocity = [0.0; 3];
    }
    let mut equipment = Vec::new();
    for name in EQUIPMENT_SLOTS {
        let Some(slot) = slot_of(name) else {
            continue;
        };
        if let Some(stack) = living.get_equipment(slot)
            && !items::is_empty_stack(Some(&stack)).await
        {
            equipment.push((name.to_owned(), stack));
        }
    }
    Some(Captured {
        type_key: entity_type_key(entity_type),
        entity_type,
        props,
        equipment,
    })
}

/// Applies `props` (and `equipment`) to a freshly spawned `entity`.
pub async fn apply(
    entity: &Entity,
    props: &MobProps,
    equipment: Vec<(String, pumpkin_plugin_api::ItemStack)>,
    yaw: f32,
    pitch: f32,
) {
    if let Some(name) = &props.custom_name {
        entity.set_custom_name(TextComponent::text(name));
    }
    entity.set_custom_name_visible(props.name_visible);
    entity.set_rotation(yaw, pitch);
    entity.set_silent(props.silent);
    entity.set_glowing(props.glowing);
    entity.set_has_gravity(props.gravity);
    entity.set_invulnerable(props.invulnerable);
    entity.set_invisible(props.invisible);
    if props.fire_ticks > 0 {
        entity.set_fire_ticks(props.fire_ticks);
    }
    if let Some(living) = entity.as_living() {
        if props.max_health > 0.0 {
            living.set_max_health(props.max_health);
        }
        if props.health > 0.0 {
            living.set_health(props.health);
        }
        living.set_absorption(props.absorption);
        living.set_age(props.age);
        for (name, stack) in equipment {
            if let Some(slot) = slot_of(&name) {
                living.set_equipment(slot, Some(stack)).await;
            }
        }
        if let Some(mob) = living.as_mob() {
            if let Some(ai) = props.ai_disabled {
                mob.set_ai_disabled(ai);
            }
            if props.specific != MobSpecific::Generic && !mob.set_mob_data(mob_data_from(&props.specific)) {
                debug!("mob data {:?} rejected by the copy", props.specific);
            }
        }
    }
    entity.set_velocity((props.velocity[0], props.velocity[1], props.velocity[2]));
}

/// Spawns the copy of `cap` at `pos` in `world` and applies the captured properties.
pub async fn spawn_copy(world: &World, cap: Captured, pos: [f64; 3], yaw: f32, pitch: f32) -> Entity {
    let copy = world.spawn_entity(cap.entity_type, (pos[0], pos[1], pos[2])).await;
    apply(&copy, &cap.props, cap.equipment, yaw, pitch).await;
    copy
}

/// Turns a capture into the persisted blob (equipment handles become `ItemBlob`s).
#[must_use]
pub async fn to_blob(cap: Captured) -> EntityBlob {
    let Captured {
        type_key,
        mut props,
        equipment,
        ..
    } = cap;
    let mut blobs = Vec::with_capacity(equipment.len());
    for (name, stack) in &equipment {
        blobs.push((name.clone(), items::item_stack_to_blob(stack).await));
    }
    props.equipment = blobs;
    EntityBlob {
        type_key,
        data: mob_blob::encode(&props),
    }
}

/// Applies a persisted blob to a deferred `SpawnEntity`'s freshly spawned entity. The new entity
/// gets the 5-tick transfer cooldown (it arrives inside a door window, like a live transfer).
pub async fn apply_blob(entity: &Entity, yaw: f32, pitch: f32, blob: &EntityBlob) {
    mark_cooldown(entity.get_id(), state::current_tick());
    let Some(props) = mob_blob::decode(&blob.data) else {
        warn!("deferred mob blob of '{}' has an unsupported version; spawned bare", blob.type_key);
        entity.set_rotation(yaw, pitch);
        return;
    };
    let mut equipment = Vec::new();
    for (name, item) in &props.equipment {
        match deferred::build_item_stack(item, item.count).await {
            Ok(stack) => equipment.push((name.clone(), stack)),
            Err(why) => warn!("deferred mob equipment '{name}' dropped: {why}"),
        }
    }
    apply(entity, &props, equipment, yaw, pitch).await;
}

/// Entities of this plugin (preview mirrors and sleeping bodies, tagged with the entity custom
/// data `worldinajar:mirror`) must never transfer, never be mirrored and never be scanned.
#[must_use]
pub fn is_plugin_entity(entity: &Entity) -> bool {
    crate::preview::mirrors::is_mirror(entity)
}

// ---------------------------------------------------------------------------------------------
// Moving a mob (shared by the portal phase and `entities::relocate_cell`)
// ---------------------------------------------------------------------------------------------

/// Where a re-created mob goes.
#[derive(Clone, Debug)]
pub struct Dest {
    /// World name.
    pub world: String,
    /// Position.
    pub pos: [f64; 3],
    /// Yaw.
    pub yaw: f32,
    /// Pitch.
    pub pitch: f32,
}

fn floor_i32(v: f64) -> Option<i32> {
    if !v.is_finite() {
        return None;
    }
    let f = v.floor();
    if f < f64::from(i32::MIN) || f > f64::from(i32::MAX) {
        return None;
    }
    #[allow(clippy::cast_possible_truncation)]
    Some(f as i32)
}

/// Whether the entity `id` can still be found by the anchor's query.
fn still_exists(anchor: &Entity, half: [f64; 3], id: u32, stats: &mut PhaseStats) -> bool {
    stats.calls(1);
    anchor
        .get_nearby_entities(half[0], half[1], half[2])
        .iter()
        .any(|e| {
            stats.calls(1);
            e.get_id() == id
        })
}

/// The anchor player's entity and query box used to confirm that an original is gone.
pub struct Ctx<'a> {
    /// The server.
    pub server: &'a Server,
    /// The anchor player's entity (`get_nearby_entities` is relative to it).
    pub anchor: &'a Entity,
    /// Half extents of the query box that contains the mob.
    pub half: [f64; 3],
    /// Current tick.
    pub now: u64,
}

/// Re-creates `entity` at `dest` and removes the original; see the module docs for the order.
/// Returns `true` when the mob now exists at the destination (or is queued for it) and the
/// original is gone.
pub async fn recreate(ctx: &Ctx<'_>, entity: &Entity, cap: Captured, dest: &Dest, stats: &mut PhaseStats) -> bool {
    let Ctx { server, anchor, half, now } = *ctx;
    let old_id = entity.get_id();
    stats.calls(2);
    let Some(target_world) = crate::worlds::by_key(server, &dest.world) else {
        warn!("mob transfer: world '{}' is not loaded", dest.world);
        return false;
    };
    let (Some(bx), Some(bz)) = (floor_i32(dest.pos[0]), floor_i32(dest.pos[2])) else {
        return false;
    };
    stats.calls(1);
    let loaded = target_world.is_chunk_loaded(bx >> 4, bz >> 4);
    if loaded {
        // Spawn the copy first; the original is only removed once the copy exists.
        stats.calls(25);
        let copy = spawn_copy(&target_world, cap, dest.pos, dest.yaw, dest.pitch).await;
        stats.calls(1);
        entity.remove();
        if still_exists(anchor, half, old_id, stats) {
            // Two mobs would exist: undo the copy.
            warn!("mob {old_id} could not be removed; its copy is removed again");
            copy.remove();
            return false;
        }
        let new_id = copy.get_id();
        mark_cooldown(old_id, now);
        mark_cooldown(new_id, now);
        return true;
    }
    // Destination not loaded: persist first, remove the original only afterwards.
    stats.calls(20);
    let blob = to_blob(cap).await;
    let queued = deferred::push(
        &dest.world,
        Action::SpawnEntity {
            pos: dest.pos,
            yaw: dest.yaw,
            pitch: dest.pitch,
            entity: blob,
        },
    );
    storage::force_save_deferred();
    stats.calls(1);
    entity.remove();
    if still_exists(anchor, half, old_id, stats) {
        warn!("mob {old_id} could not be removed; its queued copy is cancelled");
        let _ = deferred::remove_by_id(queued);
        return false;
    }
    mark_cooldown(old_id, now);
    true
}

fn mark_cooldown(id: u32, now: u64) {
    state::with_entity_transfer(|s| s.cooldowns.mark(id, now));
}

// ---------------------------------------------------------------------------------------------
// Tick phase
// ---------------------------------------------------------------------------------------------

/// One anchor player and the doors it watches.
struct Watch {
    anchor: PlayerSnapshot,
    doors: Vec<Door>,
}

/// Tick phase: every 2 ticks, discovers mobs at the doors of portals that have a player near
/// and transfers those that go through.
pub async fn tick(server: &Server, _budget: &mut Budget) {
    let now = state::current_tick();
    if !now.is_multiple_of(SCAN_INTERVAL_TICKS) {
        return;
    }
    if !state::config().transfer.mobs {
        return;
    }
    let has_portals = state::with_repo(|r| r.has_placed_portals()).unwrap_or(false);
    let has_sessions = state::with_sessions(|s| !s.is_empty()).unwrap_or(false);
    if !has_portals && !has_sessions {
        state::with_entity_transfer(|s| {
            s.mob_prev.clear();
            s.last_mob_calls = 0;
        });
        return;
    }
    let players = tick::cached_players(server);
    let stats = run_phase(server, &players, now).await;
    state::with_entity_transfer(|s| {
        s.last_mob_tick = now;
        s.last_mob_calls = stats.host_calls;
    });
}

/// Runs the phase for `players` at tick `now`. Split from [`tick`] so the selftest can feed
/// synthetic snapshots and read the host-call count.
pub async fn run_phase(server: &Server, players: &[PlayerSnapshot], now: u64) -> PhaseStats {
    let mut stats = PhaseStats::default();
    if players.is_empty() {
        return stats;
    }
    let watches = build_watches(players);
    if watches.is_empty() {
        state::with_entity_transfer(|s| s.mob_prev.clear());
        return stats;
    }
    state::with_entity_transfer(|s| {
        s.cooldowns.purge(now);
        s.mob_prev
            .retain(|_, (_, _, t)| now.saturating_sub(*t) <= PREV_MAX_AGE_TICKS);
    });
    let mut budget_left = MAX_EVALUATED_PER_RUN;
    for watch in watches {
        if budget_left == 0 {
            break;
        }
        scan_watch(server, &watch, now, &mut budget_left, &mut stats).await;
    }
    stats
}

fn expanded(b: [f64; 6], m: f64) -> [f64; 6] {
    [b[0] - m, b[1] - m, b[2] - m, b[3] + m, b[4] + m, b[5] + m]
}

/// The coarse region (`[minX, minY, minZ, maxX, maxY, maxZ]`) in which a mob can be at a door.
fn region_of(door: &Door) -> [f64; 6] {
    let base = match door {
        Door::Exterior { door_block, .. } => {
            let b = [
                f64::from(door_block[0]),
                f64::from(door_block[1]),
                f64::from(door_block[2]),
            ];
            [b[0], b[1], b[2], b[0] + 1.0, b[1] + 1.0, b[2] + 1.0]
        }
        Door::Interior { bounds, .. } => *bounds,
    };
    expanded(base, REGION_MARGIN)
}

/// Assigns every watched door to one anchor player: exterior doors to the first player within
/// [`PLAYER_RADIUS`] of their scan box, interior doors to the players of that jar's session.
fn build_watches(players: &[PlayerSnapshot]) -> Vec<Watch> {
    let interior_name = world::world_name();
    let mut taken: HashSet<(JarId, bool)> = HashSet::new();
    let mut watches = Vec::new();
    for p in players {
        if !p.pos.iter().all(|c| c.is_finite()) {
            continue;
        }
        let mut doors: Vec<Door> = Vec::new();
        if p.world_name == interior_name {
            // A living entity standing in the interior world is only tested against interior
            // doors (spec03 Part D #34).
            if let Some(jar) = state::with_sessions(|s| s.get(p.id).map(|x| x.jar)).flatten()
                && !taken.contains(&(jar, true))
                && let Some(d) = state::with_repo(|r| r.by_id(jar).and_then(interior_door_of)).flatten()
                && let Some(bounds) = wiaj_core::transfer::interior_door_bounds(&d)
            {
                taken.insert((jar, true));
                doors.push(Door::Interior {
                    jar,
                    door: d,
                    bounds: expanded(bounds, wiaj_core::transfer::INTERIOR_SCAN_EXPAND),
                });
            }
        } else {
            for door in doors_near(&p.world_name, p.pos, PLAYER_RADIUS) {
                if let Door::Exterior { jar, .. } = &door
                    && taken.insert((*jar, false))
                {
                    doors.push(door);
                }
            }
        }
        if !doors.is_empty() {
            watches.push(Watch {
                anchor: p.clone(),
                doors,
            });
        }
    }
    watches
}

fn is_ignored_type(t: EntityType) -> bool {
    matches!(t, EntityType::Player | EntityType::Item | EntityType::ExperienceOrb)
}

async fn scan_watch(server: &Server, watch: &Watch, now: u64, budget_left: &mut u32, stats: &mut PhaseStats) {
    stats.calls(1);
    let Some(player) = server.get_player_by_uuid(state::uuid_from_player_id(watch.anchor.id)) else {
        return;
    };
    // Half extents that cover every watched region from the anchor.
    let mut half = [1.0f64; 3];
    for door in &watch.doors {
        let r = region_of(door);
        for axis in 0..3 {
            let (lo, hi) = (r.get(axis).copied().unwrap_or(0.0), r.get(axis + 3).copied().unwrap_or(0.0));
            let a = watch.anchor.pos.get(axis).copied().unwrap_or(0.0);
            let need = (a - lo).abs().max((hi - a).abs()) + 1.0;
            if let Some(h) = half.get_mut(axis) {
                *h = h.max(need.ceil());
            }
        }
    }
    stats.calls(2);
    let anchor = player.as_entity();
    stats.calls(1);
    let found = anchor.get_nearby_entities(half[0], half[1], half[2]);
    let cfg = state::config();
    for entity in &found {
        if *budget_left == 0 {
            break;
        }
        // The position first: most candidates are far from every door and cost one call only.
        stats.calls(1);
        let p = entity.get_position();
        let to = [p.0, p.1, p.2];
        let doors: Vec<&Door> = watch
            .doors
            .iter()
            .filter(|d| box_contains(region_of(d), to))
            .collect();
        if doors.is_empty() {
            continue;
        }
        stats.calls(3);
        if is_ignored_type(entity.get_type()) || !entity.is_living() || is_plugin_entity(entity) {
            continue;
        }
        stats.calls(1);
        let id = entity.get_id();
        let skip = state::with_entity_transfer(|s| s.cooldowns.on_cooldown(&id, now)).unwrap_or(false);
        let prev = state::with_entity_transfer(|s| {
            let old = s.mob_prev.get(&id).filter(|(w, _, _)| *w == watch.anchor.world_name).map(|(_, p, _)| *p);
            if s.mob_prev.len() < PREV_MAX_ENTRIES || s.mob_prev.contains_key(&id) {
                s.mob_prev.insert(id, (watch.anchor.world_name.clone(), to, now));
            }
            old
        })
        .flatten();
        if skip {
            continue;
        }
        *budget_left = budget_left.saturating_sub(1);
        stats.evaluated = stats.evaluated.saturating_add(1);
        stats.calls(3);
        let (width, height) = (f64::from(entity.get_width()), f64::from(entity.get_height()));
        let v = entity.get_velocity();
        let velocity = [v.0, v.1, v.2];
        if !velocity.iter().all(|c| c.is_finite()) || !width.is_finite() || !height.is_finite() {
            continue;
        }
        let from = prev.unwrap_or_else(|| synthetic_previous(to, velocity));
        for door in doors {
            let hit = match door {
                Door::Exterior { door, door_block, .. } => {
                    approaches_exterior_door(*door, *door_block, from, to, width, height, velocity)
                }
                Door::Interior { door, .. } => approaches_interior_door(door, from, to, width, height, velocity),
            };
            if !hit {
                continue;
            }
            debug!("mob {id} approaches a door: from {from:?} to {to:?} velocity {velocity:?} size {width:.2}x{height:.2}");
            let ctx = Ctx {
                server,
                anchor: &anchor,
                half,
                now,
            };
            if transfer_mob(&ctx, entity, door, width, &cfg.transfer, stats).await {
                stats.transfers = stats.transfers.saturating_add(1);
            }
            break;
        }
    }
}

/// Moves one mob through `door`.
async fn transfer_mob(
    ctx: &Ctx<'_>,
    entity: &Entity,
    door: &Door,
    width: f64,
    cfg: &wiaj_core::config::TransferConfig,
    stats: &mut PhaseStats,
) -> bool {
    let type_key = entity_type_key(entity.get_type());
    if mob_blob::is_blacklisted(&cfg.mob_blacklist, &type_key) {
        return false;
    }
    stats.calls(3);
    if entity.get_vehicle().is_some() || !entity.get_passengers().is_empty() {
        return false;
    }
    if entity.as_living().is_some_and(|l| l.is_dead()) {
        return false;
    }
    let Some(dest) = destination(ctx.server, entity, door, width, stats) else {
        return false;
    };
    let Some(mut cap) = capture(entity).await else {
        return false;
    };
    // The copy never leaves with a velocity that points back at the door it arrives through.
    // Plan 19 §2.6: the velocity is turned into the destination's frame first (in: R⁻¹, out: R)
    // and clamped against the destination door in that frame.
    let (jar_id, arriving_inside) = match door {
        Door::Exterior { jar, .. } => (*jar, true),
        Door::Interior { jar, .. } => (*jar, false),
    };
    let Some((rotation, interior_face, outside_face)) = state::with_repo(|r| {
        r.by_id(jar_id).map(|rec| (rec.rotation(), rec.interior_door_face(), rec.outside_door_face()))
    })
    .flatten() else {
        return false;
    };
    let (velocity, face) = if arriving_inside {
        (rotation.inverse().apply_vec3(cap.props.velocity), interior_face)
    } else {
        (rotation.apply_vec3(cap.props.velocity), outside_face)
    };
    cap.props.velocity = match face {
        Some(face) => wiaj_core::transfer::clamp_arrival_velocity(velocity, face, arriving_inside),
        None => velocity,
    };
    let ok = recreate(ctx, entity, cap, &dest, stats).await;
    if ok {
        debug!("mob {type_key} went through a portal to {} {:?}", dest.world, dest.pos);
    }
    ok
}

/// The body of a mob for the arrival check (plan 17): its own width and height.
fn mob_body(entity: &Entity, width: f64) -> wiaj_core::arrival::Body {
    let height = f64::from(entity.get_height());
    wiaj_core::arrival::Body {
        half_width: width / 2.0,
        height: if height.is_finite() && height > 0.0 { height } else { 1.0 },
        needs_support: true,
    }
}

/// The destination of a mob going through `door` (spec03 §B.7 / §B.8 living branches).
fn destination(server: &Server, entity: &Entity, door: &Door, width: f64, stats: &mut PhaseStats) -> Option<Dest> {
    let (yaw, pitch) = (entity.get_yaw(), entity.get_pitch());
    stats.calls(2);
    match door {
        Door::Exterior { jar, .. } => {
            if !world::ready() || hooks::is_reserved(*jar) {
                return None;
            }
            let rec = state::with_repo(|r| r.by_id(*jar).cloned()).flatten()?;
            let d = interior_door_of(&rec)?;
            let pos = inside_destination(&d, Some(width), true)?;
            // Plan 17: never into a block; a jar without room for the mob is not entered.
            stats.calls(2);
            let body = mob_body(entity, width);
            let pos = match crate::interior::arrival::in_jar(server, &rec, pos, &body) {
                Place::Keep => pos,
                Place::Move(p) => p,
                Place::Nowhere { .. } => return None,
            };
            Some(Dest {
                world: world::world_name(),
                pos,
                // Plan 19 §2.6: yaw into the interior frame.
                yaw: rec.rotation().inverse().apply_yaw(yaw),
                pitch,
            })
        }
        Door::Interior { jar, .. } => {
            let rec = state::with_repo(|r| r.by_id(*jar).cloned()).flatten()?;
            if rec.placed() {
                let (face, block): (Face, [i32; 3]) = (rec.outside_door_face()?, rec.outside_door_block()?);
                let pos = outside_destination(face, block, width, true)?;
                stats.calls(1);
                crate::worlds::by_key(server, rec.world())?;
                // Plan 17: the nearest free spot in front of the door; none: the mob stays.
                stats.calls(5);
                let pos = match crate::interior::arrival::outside_of_jar(server, &rec, pos, &mob_body(entity, width)) {
                    Place::Keep => pos,
                    Place::Move(p) => p,
                    Place::Nowhere { .. } => return None,
                };
                return Some(Dest {
                    world: rec.world().to_owned(),
                    pos,
                    // Plan 19 §2.6: yaw into the outside frame.
                    yaw: rec.rotation().apply_yaw(yaw),
                    pitch,
                });
            }
            stats.calls(3);
            let anchor = carrier::find_carrier(server, rec.id())
                .map(|c| c.location)
                .or_else(|| carrier::fallback_outside(server, &rec))?;
            Some(Dest {
                world: anchor.world,
                pos: [anchor.pos[0], anchor.pos[1] + CARRIED_EXIT_LIFT, anchor.pos[2]],
                yaw: anchor.yaw,
                pitch: anchor.pitch,
            })
        }
    }
}
