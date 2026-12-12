//! Plan 08 selftest checks (`item_tracking_idle`, `mob_scan_idle`, `entity_blob_roundtrip`,
//! `hopper_merge_plan`, `slot_gesture_helpers`). Called from [`crate::selftest`].
//!
//! Everything that needs a jar record in the **global** repository uses unplaced ("carried")
//! records with reserved negative cells, and removes them again. The tracking table is swapped
//! out for the duration of the checks so a real tracked item can never be touched.

use std::cell::RefCell;

use pumpkin_plugin_api::data_components::DataComponent;
use pumpkin_plugin_api::text::TextComponent;
use pumpkin_plugin_api::world::EquipmentSlot;
use pumpkin_plugin_api::{EntityType, ItemStack, Server};
use tracing::info;
use wiaj_core::assembly::JarAssembly;
use wiaj_core::container_merge::{SlotOp, SlotView, plan_insert};
use wiaj_core::face::Face;
use wiaj_core::ids::{JarId, PlayerId};
use wiaj_core::mob_blob::{self, MobSpecific};
use wiaj_core::sessions::Session;

use crate::interior::world;
use crate::selftest_transfer::{SCALE, record, snapshot};
use crate::transfer::{containers, items, mobs, slot};
use crate::{deferred, state};

const CELL_MOB: i32 = -60;
const ID_MOB: u128 = 0x5e1f_7e57_0000_0000_0000_0000_0000_0061;
const ID_CYCLE_A: u128 = 0x5e1f_7e57_0000_0000_0000_0000_0000_0062;
const PLAYER_FAR: u128 = 0x5e1f_7e57_0000_0000_0000_0000_0000_0063;
const PLAYER_OCCUPANT: u128 = 0x5e1f_7e57_0000_0000_0000_0000_0000_0064;
const ID_ITEM: u128 = 0x5e1f_7e57_0000_0000_0000_0000_0000_0065;

fn test_stack(key: &str, count: u8) -> ItemStack {
    ItemStack::new(key, count)
}

/// `item_tracking_idle` (plan 16 phase 4: every item entity at a watched door is examined): with
/// no player near a portal the item phase makes **zero** host calls; a player standing in a
/// (record-only) portal jar costs the world lookup and one box query.
pub async fn check_item_tracking_idle(server: &Server) -> Result<(), String> {
    let now = state::current_tick();
    let none = items::run_with(server, &[], now).await;
    let recorded = state::with_entity_transfer(|s| s.last_item_calls).unwrap_or(99);
    let far = items::run_with(
        server,
        &[
            snapshot(PlayerId::from_u128(PLAYER_FAR), "world|minecraft:overworld", [5_000_000.5, 70.0, 5_000_000.5]),
            snapshot(PlayerId::from_u128(PLAYER_FAR), world::world_name().as_str(), [9_000_000.5, 70.0, 5.5]),
        ],
        now,
    )
    .await;
    if none != 0 || recorded != 0 || far != 0 {
        return Err(format!("no portal near: no players = {none} host calls (recorded {recorded}), far players = {far}"));
    }

    let interior_world = world::world_name();
    let layout = world::active_layout();
    let jar = JarId::from_u128(ID_ITEM);
    let rec = record(jar, CELL_MOB, Some(Face::North), &JarAssembly::single(), false, "world|minecraft:overworld")?;
    let geo = wiaj_core::interior_geo::CellGeo::from_record_with_layout(&rec, layout.stride, layout.gap, layout.base_y);
    state::with_repo(|r| r.put(rec));
    let occupant = PlayerId::from_u128(PLAYER_OCCUPANT);
    state::with_sessions(|s| {
        s.insert(
            occupant,
            Session {
                jar,
                pos: [0.0; 3],
                yaw: 0.0,
                pitch: 0.0,
                pending_until: None,
            },
        )
    });
    let result: Result<(), String> = async {
        let min = geo.min;
        let s = f64::from(SCALE);
        let middle = [f64::from(min[0]) + s / 2.0, f64::from(min[1]) + 2.0, f64::from(min[2]) + s / 2.0];
        let inside = items::run_with(server, &[snapshot(occupant, &interior_world, middle)], now).await;
        info!(
            "SELFTEST INFO item_tracking_idle: no player = {none} host calls; far players = {far}; a player in a portal jar = {inside}"
        );
        // The world handle and one `get-entities-in-box` (the reserved cell holds no entity).
        if inside != 2 {
            return Err(format!("a player in a portal jar: {inside} host calls, want 2"));
        }
        Ok(())
    }
    .await;
    state::with_sessions(|s| s.remove(occupant));
    state::with_repo(|r| r.remove(jar));
    result
}

/// `mob_scan_idle`: with no player near a portal the mob phase makes **zero** host calls; an
/// occupant of a portal jar costs only the anchor lookup.
pub async fn check_mob_scan_idle(server: &Server) -> Result<(), String> {
    let now = state::current_tick();
    let none = mobs::run_phase(server, &[], now).await;
    let far = mobs::run_phase(
        server,
        &[
            snapshot(PlayerId::from_u128(PLAYER_FAR), "world|minecraft:overworld", [5_000_000.5, 70.0, 5_000_000.5]),
            snapshot(PlayerId::from_u128(PLAYER_FAR), world::world_name().as_str(), [9_000_000.5, 70.0, 5.5]),
        ],
        now,
    )
    .await;
    if none.host_calls != 0 || far.host_calls != 0 || far.evaluated != 0 {
        return Err(format!("no portal near: no players {none:?}, far players {far:?}"));
    }

    // One occupant of a (record-only) portal jar: only the anchor lookup of the offline test
    // player is made.
    let interior_world = world::world_name();
    let layout = world::active_layout();
    let occupant = PlayerId::from_u128(PLAYER_OCCUPANT);
    let jar = JarId::from_u128(ID_MOB);
    let rec = record(jar, CELL_MOB, Some(Face::North), &JarAssembly::single(), false, "world|minecraft:overworld")?;
    let geo = wiaj_core::interior_geo::CellGeo::from_record_with_layout(&rec, layout.stride, layout.gap, layout.base_y);
    state::with_repo(|r| r.put(rec));
    state::with_sessions(|s| {
        s.insert(
            occupant,
            Session {
                jar,
                pos: [0.0; 3],
                yaw: 0.0,
                pitch: 0.0,
                pending_until: None,
            },
        )
    });
    let result : Result<(), String> = async {
        let min = geo.min;
        let s = f64::from(SCALE);
        let middle = [f64::from(min[0]) + s / 2.0, f64::from(min[1]) + 2.0, f64::from(min[2]) + s / 2.0];
        let watched = mobs::run_phase(server, &[snapshot(occupant, &interior_world, middle)], now).await;
        info!(
            "SELFTEST INFO mob_scan_idle: no player = {} host calls; far players = {}; occupant of a portal jar (offline test player) = {} host call(s)",
            none.host_calls, far.host_calls, watched.host_calls
        );
        if watched.host_calls > 1 || watched.transfers != 0 {
            return Err(format!("occupant watch: {watched:?}"));
        }
        Ok(())
    }
    .await;
    state::with_sessions(|s| s.remove(occupant));
    state::with_repo(|r| r.remove(jar));
    result
}

async fn spawn_test_sheep(server: &Server) -> Result<pumpkin_plugin_api::Entity, String> {
    let world = server
        .get_all_worlds()
        .into_iter()
        .next()
        .ok_or("the server has no world")?;
    let sheep = world.spawn_entity(EntityType::Sheep, (5_000_000.5, 80.0, 5_000_000.5)).await;
    Ok(sheep)
}

/// `entity_blob_roundtrip`: a real mob is captured, serialized into the deferred blob, decoded,
/// applied to a second mob and captured again; the copied properties must match. Also checks the
/// entity type keys against the deferred spawn parser.
pub async fn check_entity_blob_roundtrip(server: &Server) -> Result<(), String> {
    for t in [
        EntityType::Cow,
        EntityType::ZombifiedPiglin,
        EntityType::IronGolem,
        EntityType::SnowGolem,
        EntityType::Sheep,
        EntityType::WanderingTrader,
    ] {
        let key = mobs::entity_type_key(t);
        let back = deferred::parse_entity_type(&key).ok_or_else(|| format!("type key '{key}' does not parse"))?;
        if format!("{back:?}") != format!("{t:?}") {
            return Err(format!("type key '{key}' parsed to {back:?}, expected {t:?}"));
        }
    }

    let original = spawn_test_sheep(server).await?;
    let copy = spawn_test_sheep(server).await?;
    let direct = spawn_test_sheep(server).await?;
    let result: Result<(), String> = async {
        original.set_custom_name(TextComponent::text("Dolly"));
        original.set_custom_name_visible(true);
        original.set_glowing(true);
        original.set_silent(true);
        let living = original.as_living().ok_or("sheep is not living")?;
        living.set_max_health(12.0);
        living.set_health(7.0);
        living.set_absorption(2.0);
        let helmet = ItemStack::new("minecraft:diamond_helmet", 1);
        helmet.set_custom_name(Some(TextComponent::text("Crown"))).await;
        living.set_equipment(EquipmentSlot::Head, Some(helmet)).await;
        let mob = original.as_mob().ok_or("sheep is not a mob")?;
        if !mob.set_mob_data(pumpkin_plugin_api::MobData::Sheep(pumpkin_plugin_api::SheepData {
            color: pumpkin_plugin_api::DyeColor::Pink,
            is_sheared: true,
        })) {
            return Err("sheep data rejected".to_owned());
        }

        let cap = mobs::capture(&original).await.ok_or("capture failed")?;
        if cap.type_key != "minecraft:sheep"
            || cap.props.custom_name.as_deref() != Some("Dolly")
            || !cap.props.name_visible
            || !cap.props.glowing
            || !cap.props.silent
            || (cap.props.health - 7.0).abs() > 0.01
            || (cap.props.max_health - 12.0).abs() > 0.01
            || cap.equipment.iter().all(|(slot, _)| slot != "head")
        {
            return Err(format!("capture lost something: {:?}", cap.props));
        }
        match &cap.props.specific {
            MobSpecific::Sheep { color, sheared } if color == "pink" && *sheared => {}
            other => return Err(format!("mob data not captured: {other:?}")),
        }
        let captured_props = cap.props.clone();

        // Live path: apply the capture to a fresh mob.
        let world = original.get_world();
        let live = mobs::spawn_copy(&world, cap, [5_000_000.5, 80.0, 5_000_002.5], 0.0, 0.0).await;
        let live_cap = mobs::capture(&live).await.ok_or("capture of the live copy failed")?;
        compare("live copy", &captured_props, &live_cap.props)?;
        if live_cap.equipment.iter().all(|(slot, _)| slot != "head") {
            return Err("live copy lost its helmet".to_owned());
        }
        live.remove();

        // Persisted path: capture -> blob -> JSON-able key/values -> decode -> apply to a bare mob.
        let cap2 = mobs::capture(&original).await.ok_or("second capture failed")?;
        let blob = mobs::to_blob(cap2).await;
        let decoded = mob_blob::decode(&blob.data).ok_or("blob did not decode")?;
        if decoded.equipment.iter().all(|(slot, item)| slot != "head" || item.key.is_empty()) {
            return Err("blob lost the helmet".to_owned());
        }
        mobs::apply_blob(&copy, 0.0, 0.0, &blob).await;
        let copy_cap = mobs::capture(&copy).await.ok_or("capture of the blob copy failed")?;
        compare("blob copy", &captured_props, &copy_cap.props)?;
        if copy_cap.equipment.iter().all(|(slot, _)| slot != "head") {
            return Err("blob copy lost its helmet".to_owned());
        }
        info!("SELFTEST INFO entity_blob_roundtrip: {} blob keys, helmet and name survived both paths", blob.data.len());
        Ok(())
    }
    .await;
    original.remove();
    copy.remove();
    direct.remove();
    result
}

fn compare(what: &str, want: &wiaj_core::mob_blob::MobProps, got: &wiaj_core::mob_blob::MobProps) -> Result<(), String> {
    let same = want.custom_name == got.custom_name
        && want.name_visible == got.name_visible
        && (want.health - got.health).abs() < 0.01
        && (want.max_health - got.max_health).abs() < 0.01
        && (want.absorption - got.absorption).abs() < 0.01
        && want.glowing == got.glowing
        && want.silent == got.silent
        && want.invulnerable == got.invulnerable
        && want.specific == got.specific;
    if same {
        Ok(())
    } else {
        Err(format!("{what} differs: wanted {want:?}, got {got:?}"))
    }
}

/// An in-memory container of `(item key, count)` slots whose reads return fresh stacks.
struct Fake {
    slots: RefCell<Vec<Option<(String, u8)>>>,
}

impl Fake {
    fn new(slots: &[Option<(&str, u8)>]) -> Self {
        Self {
            slots: RefCell::new(slots.iter().map(|s| s.map(|(k, c)| (k.to_owned(), c))).collect()),
        }
    }
}

impl containers::SlotStore for Fake {
    fn get(&self, slot: u32) -> Option<ItemStack> {
        let slots = self.slots.borrow();
        let (key, count) = slots.get(usize::try_from(slot).ok()?)?.as_ref()?;
        Some(ItemStack::new(key, *count))
    }
    async fn set(&self, slot: u32, stack: Option<ItemStack>) {
        let value = match stack {
            Some(s) => Some((s.get_registry_key().await, s.get_count().await)),
            None => None,
        };
        if let Some(cell) = usize::try_from(slot).ok().and_then(|i| self.slots.borrow_mut().get_mut(i).map(|c| std::mem::replace(c, value.clone()))) {
            let _ = cell;
        }
    }
}

impl Fake {
    fn dump(&self) -> Vec<Option<(String, u8)>> {
        self.slots
            .borrow()
            .iter()
            .map(|s| s.as_ref().map(|(k, c)| (k.trim_start_matches("minecraft:").to_owned(), *c)))
            .collect()
    }
}

/// `hopper_merge_plan`: the pure merge planner and the container insertion built on it
/// (merge into equal stacks respecting the size limit, then empty slots, remainder returned).
pub async fn check_hopper_merge_plan() -> Result<(), String> {
    // Pure plan.
    let plan = plan_insert(&[SlotView::equal(60), SlotView::empty(), SlotView::other(5)], 10, 64);
    if plan.ops != vec![SlotOp::TopUp { slot: 0, new_count: 64 }, SlotOp::Place { slot: 1, count: 6 }] || plan.remainder != 0 {
        return Err(format!("plan: {plan:?}"));
    }

    // Insertion through the same code the hoppers use.
    let c = Fake::new(&[Some(("stone", 60)), None, Some(("dirt", 10)), None, None]);
    let rest = containers::insert_stack(5, &c, test_stack("minecraft:stone", 10)).await;
    let got = c.dump();
    let want: Vec<Option<(String, u8)>> = vec![
        Some(("stone".into(), 64)),
        Some(("stone".into(), 6)),
        Some(("dirt".into(), 10)),
        None,
        None,
    ];
    if rest.is_some() || got != want {
        return Err(format!("merge: remainder {}, container {got:?}", rest.is_some()));
    }

    // A full container returns the whole stack, untouched.
    let full = Fake::new(&[Some(("dirt", 64)), Some(("dirt", 64))]);
    let rest = containers::insert_stack(2, &full, test_stack("minecraft:stone", 5)).await;
    match rest {
        Some(r) if r.get_count().await == 5 && full.dump() == vec![Some(("dirt".into(), 64)), Some(("dirt".into(), 64))] => {}
        _ => return Err("full container changed or lost the stack".to_owned()),
    }

    // A partial fit returns exactly what did not fit.
    let part = Fake::new(&[Some(("stone", 62)), Some(("dirt", 1))]);
    let rest = containers::insert_stack(2, &part, test_stack("minecraft:stone", 5)).await;
    match rest {
        Some(r) if r.get_count().await == 3 && part.dump().first() == Some(&Some(("stone".into(), 64))) => {}
        _ => return Err(format!("partial fit: {:?}", part.dump())),
    }

    // `max_stack_size = 1` (jar items) never stacks, even with an equal stack present.
    let jar_like = async || {
        let s = ItemStack::new("minecraft:glass", 1);
        s.set_component(DataComponent::MaxStackSize, vec![1]).await;
        s
    };
    // I6 (plan 16): the host's own maximum honours the component (1.2.0 parsed it itself).
    let probe = jar_like().await;
    let (limit, plain) = (containers::stack_limit(&probe).await, ItemStack::new("minecraft:glass", 1).get_max_count().await);
    if limit != 1 || plain != 64 {
        return Err(format!("max count: with max_stack_size=1 -> {limit}, plain glass -> {plain}"));
    }
    let one = Fake::new(&[Some(("glass", 1)), None]);
    let rest = containers::insert_stack(2, &one, jar_like().await).await;
    if rest.is_some() || one.dump() != vec![Some(("glass".into(), 1)), Some(("glass".into(), 1))] {
        return Err(format!("unstackable: {:?}", one.dump()));
    }
    Ok(())
}

/// `slot_gesture_helpers`: window / key slot mapping of the "send slot into carried jar" gesture,
/// the inward launch velocity and the jar-in-itself rule.
pub fn check_slot_gesture_helpers() -> Result<(), String> {
    let map = [(9, Some(9u8)), (35, Some(35)), (36, Some(0)), (44, Some(8)), (45, Some(40)), (5, None), (0, None), (46, None), (-999, None)];
    for (raw, want) in map {
        if slot::window_to_player_slot(raw) != want {
            return Err(format!("window slot {raw}: {:?} (want {want:?})", slot::window_to_player_slot(raw)));
        }
    }
    for (button, want) in [(0, Some(0u8)), (8, Some(8)), (9, None), (40, Some(40)), (-1, None)] {
        if slot::source_slot(button) != want {
            return Err(format!("button {button}: {:?} (want {want:?})", slot::source_slot(button)));
        }
    }
    let v = items::inward_velocity(Face::North);
    if (v[0]).abs() > 1e-9 || (v[1] - 0.05).abs() > 1e-9 || (v[2] - 0.18).abs() > 1e-9 {
        return Err(format!("inward velocity of a north door: {v:?}"));
    }
    let e = items::inward_velocity(Face::East);
    if (e[0] + 0.18).abs() > 1e-9 || e[2].abs() > 1e-9 {
        return Err(format!("inward velocity of an east door: {e:?}"));
    }
    let a = JarId::from_u128(ID_CYCLE_A);
    if crate::topology::may_enter(a, a) {
        return Err("a jar may enter itself".to_owned());
    }
    if !crate::topology::may_enter(a, JarId::from_u128(ID_MOB)) {
        return Err("unrelated jars must be allowed".to_owned());
    }
    Ok(())
}

/// `hopper_live`: when a jar with a portal has a **loaded** interior with a hopper touching the
/// inside of its door wall (a player standing in that jar, hopper placed by hand), a test stack
/// is inserted through the real [`containers::insert_into_attached_hoppers`] and taken out again.
/// Skipped (not failed) when there is no such hopper: chunks are only loaded around players.
pub async fn check_hopper_live(server: &Server) -> Result<bool, String> {
    use pumpkin_plugin_api::block_entity::BlockEntityType;
    use pumpkin_plugin_api::world::BlockPos;

    if !world::ready() {
        return Ok(false);
    }
    let jars: Vec<wiaj_core::record::JarRecord> = state::with_repo(|r| r.all().filter(|j| j.has_portal()).cloned().collect())
        .unwrap_or_default();
    let Some(interior) = crate::worlds::by_key(server, &world::world_name()) else {
        return Ok(false);
    };
    for rec in jars {
        let probe = test_stack("minecraft:cobblestone", 3);
        let (remainder, used) = containers::insert_into_attached_hoppers(server, &rec, probe).await;
        let Some(pos) = used else {
            continue;
        };
        // Something took items: it must have been all 3 (an empty hopper) or part of them.
        let left = match remainder.as_ref() {
        Some(s) => s.get_count().await,
        None => 0,
    };
        let took = 3u8.saturating_sub(left);
        let Some(BlockEntityType::HopperBlockEntity(hopper)) = interior.get_block_entity(BlockPos {
            x: pos[0],
            y: pos[1],
            z: pos[2],
        }) else {
            return Err(format!("the hopper at {pos:?} vanished"));
        };
        let container = hopper.get_container();
        // Take the test items out again.
        let mut to_remove = took;
        for slot in 0..container.get_size() {
            if to_remove == 0 {
                break;
            }
            let Some(stack) = container.get_stack(slot) else {
                continue;
            };
            if stack.get_registry_key().await.trim_start_matches("minecraft:") != "cobblestone" {
                continue;
            }
            let have = stack.get_count().await;
            let take = have.min(to_remove);
            if take == have {
                container.set_stack(slot, None).await;
            } else {
                stack.set_count(have - take).await;
                container.set_stack(slot, Some(stack)).await;
            }
            to_remove -= take;
        }
        info!(
            "SELFTEST INFO hopper_live: jar {} hopper at {pos:?} took {took} of 3 cobblestone ({} left over); items removed again",
            rec.id(),
            left
        );
        if to_remove != 0 {
            return Err(format!("the hopper at {pos:?} did not contain the {took} inserted items"));
        }
        if took == 0 {
            return Err("a hopper was used but took nothing".to_owned());
        }
        return Ok(true);
    }
    Ok(false)
}

/// `drop_live`: when a player stands in the interior world (chunks around them are loaded), a
/// stack is delivered through [`items::deliver_drop`] next to them: it must become exactly one
/// item entity at the requested spot with the requested velocity, get the transfer cooldown, and
/// be removed again by the check. Skipped without such a player.
pub async fn check_drop_live(server: &Server) -> Result<bool, String> {
    let interior_name = world::world_name();
    let Some(player) = server
        .get_all_players()
        .into_iter()
        .find(|p| crate::worlds::key_of(&p.get_world()) == interior_name)
    else {
        return Ok(false);
    };
    let me = player.as_entity();
    let before: Vec<u32> = me
        .get_nearby_entities(8.0, 8.0, 8.0)
        .iter()
        .filter(|e| matches!(e.get_type(), EntityType::Item))
        .map(pumpkin_plugin_api::Entity::get_id)
        .collect();
    let p = player.get_position();
    let target = [p.0 + 2.5, p.1 + 0.2, p.2 + 0.5];
    let now = state::current_tick();
    let dropped = items::deliver_drop(
        server,
        &interior_name,
        target,
        test_stack("minecraft:cobblestone", 3),
        Some([0.0, 0.0, 0.1]),
        None,
        now,
    );
    if !dropped.await {
        return Err("deliver_drop did not drop next to a player in the interior world".to_owned());
    }
    let after = me.get_nearby_entities(8.0, 8.0, 8.0);
    let fresh: Vec<&pumpkin_plugin_api::Entity> = after
        .iter()
        .filter(|e| matches!(e.get_type(), EntityType::Item) && !before.contains(&e.get_id()))
        .collect();
    let result = (|| {
        let [entity] = fresh.as_slice() else {
            return Err(format!("expected exactly one new item entity, found {}", fresh.len()));
        };
        let pos = entity.get_position();
        let v = entity.get_velocity();
        if (pos.0 - target[0]).abs() > 0.6 || (pos.2 - target[2]).abs() > 0.6 || (pos.1 - target[1]).abs() > 1.0 {
            return Err(format!("the item is at {pos:?}, wanted about {target:?}"));
        }
        if (v.2 - 0.1).abs() > 0.05 {
            return Err(format!("the item velocity is {v:?}, wanted z = 0.1"));
        }
        let cooling = state::with_entity_transfer(|s| s.cooldowns.on_cooldown(&entity.get_id(), now)).unwrap_or(false);
        if !cooling {
            return Err("the delivered item has no transfer cooldown".to_owned());
        }
        info!("SELFTEST INFO drop_live: 3 cobblestone dropped at {pos:?} with velocity {v:?}; on transfer cooldown");
        Ok(true)
    })();
    for e in &fresh {
        e.remove();
    }
    result
}
