//! Plan 12 selftest checks: `holder_tracker_idle`, `epoch_classify` and `back_menu_layout`.
//! Called from [`crate::selftest`].

use std::time::{Duration, Instant};

use pumpkin_plugin_api::world::{BlockFlags, BlockPos};
use pumpkin_plugin_api::{ItemStack, Server};
use wiaj_core::assembly::JarAssembly;
use wiaj_core::back_menu::{self, MenuClick};
use wiaj_core::holder;
use wiaj_core::ids::{JarId, PlayerId};
use wiaj_core::item_codec::{self, JarClass};

use crate::text::msg;
use crate::interior::palette;
use crate::recall::{self, DeferredRemoval};
use crate::{carrier, deferred, items, state};

/// A player id no real player can have (version nibble 0).
fn fake_player(n: u128) -> PlayerId {
    PlayerId::from_u128(0xdead_0000_0000_0000_0000_0000_0000_0000 | n)
}

fn fake_jar(n: u128) -> JarId {
    JarId::from_u128(0x5e1f_7e57_0000_0000_0000_0000_0000_0000 | n)
}

/// `holder_tracker_idle`: the last-holder tracking rides on the carrier scan and costs nothing
/// when nobody holds a jar. The state machine has no host access at all (its entry point
/// `carrier::observe_holders` takes no `Server`); this checks that an idle visit leaves no
/// state behind and allocates nothing, that a promotion needs exactly the threshold, and that the
/// configured threshold is the live one.
pub fn check_holder_tracker_idle() -> Result<(), String> {
    let p = fake_player(0x61);
    let jar = fake_jar(0x61);
    let threshold = 60;

    // Idle: a visit of a player without jars does nothing, however often it happens.
    let started = Instant::now();
    for tick in 0..1000u64 {
        if !carrier::observe_holders(p, &[], tick, threshold).is_empty() {
            return Err("an idle visit promoted a holder".to_owned());
        }
    }
    if started.elapsed() > Duration::from_millis(100) {
        return Err(format!("1000 idle visits took {:?}", started.elapsed()));
    }
    if state::with_carrier(|c| c.holders.holder_of(jar).is_some()).unwrap_or(true) {
        return Err("an idle visit left a timer behind".to_owned());
    }

    // A promotion needs the whole threshold (observation at 100 starts it, 159 is too early).
    let result = (|| {
        for (tick, expect) in [(100u64, false), (130, false), (159, false), (160, true), (200, true)] {
            let promoted = carrier::observe_holders(p, &[jar], tick, threshold);
            if promoted.is_empty() == expect {
                return Err(format!("tick {tick}: promoted={} (expected {expect})", !promoted.is_empty()));
            }
        }
        // The jar left the inventory: the timer ends.
        let _ = carrier::observe_holders(p, &[], 220, threshold);
        if state::with_carrier(|c| c.holders.holder_of(jar).is_some()).unwrap_or(true) {
            return Err("the timer survived the jar leaving the inventory".to_owned());
        }
        Ok(())
    })();
    carrier::forget_player(p);
    result?;

    // The threshold comes from the live config.
    let minutes = state::config().jar.last_holder_minutes;
    if carrier::holder_threshold_ticks() != holder::hold_threshold_ticks(minutes) {
        return Err("holder_threshold_ticks does not follow the config".to_owned());
    }
    if holder::hold_threshold_ticks(5.0) != 6000 {
        return Err("the Java default of 5 minutes is not 6000 ticks".to_owned());
    }
    Ok(())
}

/// `epoch_classify`: `classify` is the one helper that recognizes jar items; an item older than
/// the record's epoch is `Stale`, everything else keeps its previous meaning.
pub async fn check_epoch_classify() -> Result<(), String> {
    let id = fake_jar(0x62);
    let single = JarAssembly::single();
    let make = |epoch: u32| items::make_jar_with_epoch(Some(id), &single, 32, &[], None, epoch);

    // The item stores the epoch it was made with (absent for epoch 0).
    if items::item_epoch(&make(0).await).await != 0 || items::item_epoch(&make(7).await).await != 7 {
        return Err("item_epoch does not read back the stored epoch".to_owned());
    }
    // Record epoch 3: epoch 2 is stale, 3 and 4 are fresh.
    let record = |_: JarId| Some(3);
    for (epoch, expect) in [
        (0, JarClass::Stale(id)),
        (2, JarClass::Stale(id)),
        (3, JarClass::Fresh(id)),
        (4, JarClass::Fresh(id)),
    ] {
        let got = items::classify_with(&make(epoch).await, record).await;
        if got != expect {
            return Err(format!("item epoch {epoch} vs record 3: {got:?}, expected {expect:?}"));
        }
    }
    // A record that was never recalled, and an unknown jar: everything is fresh.
    if items::classify_with(&make(0).await, |_| Some(0)).await != JarClass::Fresh(id)
        || items::classify_with(&make(0).await, |_| None).await != JarClass::Fresh(id)
    {
        return Err("an item of a never-recalled or unknown jar is not fresh".to_owned());
    }
    // A stale item has no jar id for the callers that only want valid items.
    if items::classify_with(&make(1).await, record).await.fresh_id().is_some() {
        return Err("a stale item still yields a jar id".to_owned());
    }
    // Not a jar: a blank jar (no id), a plain glass block.
    let blank = items::make_blank_jar().await;
    if !items::is_jar(&blank).await || items::classify_with(&blank, record).await != JarClass::NotJar {
        return Err("a blank jar must be a jar item without a jar id".to_owned());
    }
    let plain = pumpkin_plugin_api::ItemStack::new(item_codec::JAR_MATERIAL, 1);
    if items::classify_with(&plain, record).await != JarClass::NotJar {
        return Err("plain glass classified as a jar".to_owned());
    }
    // The placement refusal: stale items are refused with the plan-12 message, nothing else is.
    let stale = items::classify_with(&make(1).await, record).await;
    if items::placement_refusal(stale) != Some(msg::JAR_RECALLED_STALE)
        || items::placement_refusal(JarClass::Fresh(id)).is_some()
        || items::placement_refusal(JarClass::NotJar).is_some()
    {
        return Err("placement_refusal does not refuse exactly the stale items".to_owned());
    }
    if msg::JAR_RECALLED_STALE != "§cThis jar was recalled by its owner." {
        return Err("the stale-placement message changed".to_owned());
    }
    Ok(())
}

/// `back_menu_layout`: pages and slots for 0, 1, 45, 46 and 100 jars.
pub fn check_back_menu_layout() -> Result<(), String> {
    // (jars, page sizes)
    let cases: [(usize, &[usize]); 5] = [(0, &[0]), (1, &[1]), (45, &[45]), (46, &[45, 1]), (100, &[45, 45, 10])];
    for (total, sizes) in cases {
        let pages = back_menu::layout(total, 0).pages;
        if pages != sizes.len() {
            return Err(format!("{total} jars: {pages} pages, expected {}", sizes.len()));
        }
        let mut next_index = 0usize;
        for (page, &size) in sizes.iter().enumerate() {
            let l = back_menu::layout(total, page);
            if l.count != size || l.first != next_index {
                return Err(format!("{total} jars, page {page}: first={} count={}", l.first, l.count));
            }
            // Slots 0..count are the jars of the page, in order; nothing else is a jar slot.
            for slot in 0..back_menu::MENU_SIZE {
                let click = back_menu::click_at(&l, i32::try_from(slot).unwrap_or(-1));
                let expect = if slot < size {
                    MenuClick::Jar(next_index + slot)
                } else if slot == back_menu::PREV_SLOT && l.has_prev() {
                    MenuClick::Prev
                } else if slot == back_menu::NEXT_SLOT && l.has_next() {
                    MenuClick::Next
                } else {
                    MenuClick::None
                };
                if click != expect {
                    return Err(format!("{total} jars, page {page}, slot {slot}: {click:?}, expected {expect:?}"));
                }
            }
            next_index += size;
        }
        if next_index != total {
            return Err(format!("{total} jars: the pages show {next_index}"));
        }
        // The arrows exist exactly when there is more than one page.
        let first = back_menu::layout(total, 0);
        if first.paginated() != (sizes.len() > 1) {
            return Err(format!("{total} jars: paginated={}", first.paginated()));
        }
    }
    if msg::back_page(0, 3) != "§7Page 1 of 3" {
        return Err(format!("page indicator: {}", msg::back_page(0, 3)));
    }
    if msg::back_footprint(2, 1, 3) != "Footprint: 2x1x3"
        || msg::back_placed("world", 1, -2, 3) != "Placed in world at 1, -2, 3"
        || msg::back_retrieved(Some("Base")) != "§aRetrieved Base into your inventory."
        || msg::back_retrieved(None) != "§aRetrieved a world jar into your inventory."
    {
        return Err("a back-menu message differs from spec02 §5.8".to_owned());
    }
    Ok(())
}

/// `recall_container_strip`: the container sweep behind both the immediate removal and the
/// deferred `RemoveItemWithJarId` action. A scratch barrel is placed in a loaded, free air block
/// next to the first online player (so the check is skipped while nobody is online), filled with
/// a stale and a fresh copy of the jar, a copy of another jar and a plain item; the deferred
/// action must remove exactly the stale copy, the immediate sweep every copy of the jar. The
/// barrel is removed again (it is emptied first, so nothing scatters).
pub async fn check_recall_container_strip(server: &Server) -> Result<bool, String> {
    let Some(player) = server.get_all_players().into_iter().next() else {
        return Ok(false);
    };
    let world = player.get_world();
    let world_name = crate::worlds::key_of(&world);
    let pp = player.get_position();
    let bp = BlockPos {
        x: pp.0.floor() as i32,
        y: pp.1.floor() as i32 + 4,
        z: pp.2.floor() as i32,
    };
    if world.get_chunk(bp.x >> 4, bp.z >> 4).is_none() || !palette::is_air(world.get_block_state_id(bp)) {
        return Ok(false);
    }
    let Some(barrel) = pumpkin_plugin_api::world::resolve_block_state("minecraft:barrel", &[]) else {
        return Err("minecraft:barrel could not be resolved".to_owned());
    };
    let original = world.get_block_state_id(bp);
    let pos = [bp.x, bp.y, bp.z];
    state::with_drop(|d| d.in_flight.insert((world_name.clone(), pos)));
    world.set_block_state(bp, barrel, BlockFlags::empty()).await;
    let container = world.get_block_entity(bp).and_then(deferred::extract_container);
    let result: Result<bool, String> = async {
        let Some(container) = container.as_ref() else {
            return Err("the scratch barrel has no container".to_owned());
        };
        if world.get_block_state_id(bp) != barrel {
            return Err("the scratch barrel was not placed".to_owned());
        }
        let jar = fake_jar(0x63);
        let other = fake_jar(0x64);
        let single = JarAssembly::single();
        let make = |id: JarId, epoch: u32| items::make_jar_with_epoch(Some(id), &single, 32, &[], None, epoch);
        container.set_stack(0, Some(make(jar, 0).await)).await;
        container.set_stack(1, Some(make(jar, 2).await)).await;
        container.set_stack(2, Some(make(other, 0).await)).await;
        container.set_stack(3, Some(ItemStack::new("minecraft:stone", 1))).await;
        // The deferred action of a recall that raised the epoch to 2: only the older copy goes.
        match recall::apply_remove_item(&world, pos, jar, 2, 0).await {
            DeferredRemoval::Done => {}
            _ => return Err("apply_remove_item did not complete on a loaded container".to_owned()),
        }
        let present = async |slot: u32| match container.get_stack(slot) {
            Some(s) => !items::is_empty_stack(Some(&s)).await,
            None => false,
        };
        let held = [present(0).await, present(1).await, present(2).await, present(3).await];
        if held[0] || !held[1] || !held[2] || !held[3] {
            return Err(format!(
                "after the deferred removal slots 0..3 hold {} {} {} {} (expected stale gone, the rest kept)",
                held[0], held[1], held[2], held[3]
            ));
        }
        // The immediate sweep (the container the location index names, loaded): every copy.
        if recall::strip_container(container, jar, None).await != 1
            || present(1).await
            || !present(2).await
            || !present(3).await
        {
            return Err("the immediate sweep did not remove exactly the remaining copy of the jar".to_owned());
        }
        // No container at the target: retried a few times, then given up (the block is gone).
        let missing = [pos[0], pos[1] + 2, pos[2]];
        if palette::is_air(world.get_block_state_id(BlockPos { x: missing[0], y: missing[1], z: missing[2] })) {
            match (
                recall::apply_remove_item(&world, missing, jar, 2, 0).await,
                recall::apply_remove_item(&world, missing, jar, 2, 9).await,
            ) {
                (DeferredRemoval::Retry, DeferredRemoval::GiveUp(_)) => {}
                _ => return Err("a missing container must retry first and give up later".to_owned()),
            }
        }
        Ok(true)
    }
    .await;
    // Always: empty the barrel, then take it down without scattering anything.
    if let Some(c) = container.as_ref() {
        c.clear();
    }
    world.set_block_state(
        bp,
        original,
        BlockFlags::NOTIFY_LISTENERS | BlockFlags::SKIP_BLOCK_ENTITY_REPLACED_CALLBACK,
    ).await;
    state::with_drop(|d| d.in_flight.remove(&(world_name.clone(), pos)));
    if world.get_block_state_id(bp) == barrel {
        return Err("the scratch barrel could not be removed".to_owned());
    }
    result
}
