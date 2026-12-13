//! Plan 10 selftest checks (`interior_idle`, `mirrors_idle`, `pane_states_resolved`,
//! `mirror_registry_roundtrip`, `orphan_cleanup_flow`, `mannequin_profile_golden`, plus
//! `interior_scan_cost` and `sleeper_flow`). Called from [`crate::selftest`].

use std::sync::Arc;
use std::time::{Duration, Instant};

use pumpkin_plugin_api::Server;
use pumpkin_plugin_api::world::{self, BlockPos};
use tracing::info;
use wiaj_core::assembly::JarAssembly;
use wiaj_core::ids::PlayerId;
use wiaj_core::preview::interior::{InteriorJob, JobParams, OcclusionCache, READ_UNIT, Stage, occlusion_key, outside_offsets};
use wiaj_core::preview::wire::{ProfileSpec, mannequin_skin_metadata};

use crate::interior::palette;
use crate::preview::{self, interior, mirrors};
use crate::state;
use crate::tick::Budget;

fn budget() -> Budget {
    Budget::new(Instant::now() + Duration::from_millis(5), u32::MAX)
}

/// `interior_idle`: with no occupant the interior phases hold no scene and make zero host calls.
pub fn check_interior_idle(server: &Server) -> Result<(), String> {
    let busy = state::with_preview(|p| p.interior.scenes.values().any(|s| !s.viewers.is_empty())).unwrap_or(false);
    let occupied = state::with_sessions(|s| !s.is_empty()).unwrap_or(false);
    if busy || occupied {
        return Ok(()); // live occupants: the check only makes sense on an idle interior preview
    }
    let before = preview::stats();
    let mut b = budget();
    interior::tick_viewers(server, &mut b);
    interior::tick_sample(server, &mut b);
    let after = preview::stats();
    if after.host_calls != before.host_calls || after.interior_scenes != 0 {
        return Err(format!("host calls or scenes moved: {before:?} -> {after:?}"));
    }
    if interior::is_active() {
        return Err("block notifications are wanted although no scene exists".into());
    }
    Ok(())
}

/// `mirrors_idle`: with no viewer anywhere the mirror phase makes zero host calls and holds no
/// mirror.
pub async fn check_mirrors_idle(server: &Server) -> Result<(), String> {
    let (calls0, alive0, _, _) = mirrors::counters();
    let viewers = state::with_preview(|p| {
        p.scenes.values().any(|s| !s.viewers.is_empty()) || p.interior.scenes.values().any(|s| !s.viewers.is_empty())
    })
    .unwrap_or(false);
    if viewers || alive0 > 0 {
        return Ok(());
    }
    for _ in 0..3 {
        mirrors::tick(server, &mut budget()).await;
    }
    let (calls1, alive1, _, _) = mirrors::counters();
    if calls1 != calls0 || alive1 != 0 {
        return Err(format!("host calls {calls0} -> {calls1}, mirrors {alive1}"));
    }
    Ok(())
}

/// `pane_states_resolved`: the surface blocks resolve through the safe resolver with the exact
/// properties of §11.5 (panes connected east-west / north-south, portals on both axes).
pub fn check_pane_states() -> Result<(), String> {
    let s = interior::surface_states().ok_or("surface states did not resolve")?;
    let props = |id: u16| world::block_state_to_info(id).ok_or_else(|| format!("no info for state {id}"));
    let has = |info: &world::BlockStateInfo, k: &str, v: &str| info.properties.iter().any(|(pk, pv)| pk == k && pv == v);
    let x = props(s.pane_x)?;
    let z = props(s.pane_z)?;
    if !x.name.ends_with("glass_pane") || !has(&x, "east", "true") || !has(&x, "west", "true") || !has(&x, "north", "false") {
        return Err(format!("pane_x is {x:?}"));
    }
    if !z.name.ends_with("glass_pane") || !has(&z, "north", "true") || !has(&z, "south", "true") || !has(&z, "east", "false") {
        return Err(format!("pane_z is {z:?}"));
    }
    if s.pane_x == s.pane_z {
        return Err("both panes resolved to the same state".into());
    }
    let px = s.portal_x.ok_or("no portal (axis x)")?;
    let pz = s.portal_z.ok_or("no portal (axis z)")?;
    let (ix, iz) = (props(px)?, props(pz)?);
    if !ix.name.ends_with("nether_portal") || !has(&ix, "axis", "x") || !has(&iz, "axis", "z") || px == pz {
        return Err(format!("portals {ix:?} {iz:?}"));
    }
    let black = props(s.black)?;
    let glass = props(s.glass)?;
    if !black.name.ends_with("black_concrete") || !glass.name.ends_with("glass") || glass.name.ends_with("glass_pane") {
        return Err(format!("black {black:?} glass {glass:?}"));
    }
    Ok(())
}

/// `mirror_registry_roundtrip`: a fake entry survives the real persistence and disappears again.
pub fn check_registry_roundtrip() -> Result<(), String> {
    mirrors::registry_roundtrip((0x5e1f_7e57_aaaa_0001, 0x5e1f_7e57_bbbb_0002))
}

/// `orphan_cleanup_flow`: a fake orphan of a previous run turns into one deferred `RemoveEntity`
/// and the registry is empty afterwards.
pub fn check_orphan_cleanup() -> Result<(), String> {
    let uuid = (0x5e1f_7e57_cccc_0003, 0x5e1f_7e57_dddd_0004);
    let before = crate::deferred::len();
    let (left, ids) = mirrors::simulate_orphan_cleanup("selftest_world", [100.5, 64.0, -200.5], uuid);
    let queued = crate::deferred::len().saturating_sub(before);
    let has = crate::deferred::has_pending("selftest_world", 100 >> 4, -201 >> 4);
    for id in &ids {
        let _ = crate::deferred::remove_by_id(*id);
    }
    crate::storage::force_save_deferred();
    if left != 0 || queued != 1 || ids.len() != 1 || !has {
        return Err(format!("registry left {left}, queued {queued}, ids {}, pending {has}", ids.len()));
    }
    if crate::deferred::len() != before {
        return Err("the queued action was not removed again".into());
    }
    Ok(())
}

/// `mannequin_profile_golden`: the plugin builds the skin packet bytes of the hand-computed golden
/// profile (index 17, serializer 41, partial profile with name, UUID and one `textures`
/// property, then the hidden description).
pub fn check_mannequin_golden() -> Result<(), String> {
    let spec = ProfileSpec::new("Notch", (0x0000_0001_0000_0002, 3), "eyJ0ZXh0dXJlcyI6e319", None)
        .ok_or("profile refused")?;
    let mut want: Vec<u8> = vec![0x11, 0x29, 0x00, 0x01, 0x05];
    want.extend_from_slice(b"Notch");
    want.push(0x01);
    want.extend_from_slice(&[0, 0, 0, 1, 0, 0, 0, 2, 0, 0, 0, 0, 0, 0, 0, 3]);
    want.extend_from_slice(&[0x01, 0x08]);
    want.extend_from_slice(b"textures");
    want.push(0x14);
    want.extend_from_slice(b"eyJ0ZXh0dXJlcyI6e319");
    want.extend_from_slice(&[0x00, 0x00, 0x00, 0x00, 0x00, 0x13, 0x06, 0x00, 0xFF]);
    let got = mannequin_skin_metadata(&spec);
    if got == want {
        Ok(())
    } else {
        Err(format!("{got:02x?} != {want:02x?}"))
    }
}

/// `interior_incremental`: a scene of 106 displays reaches a viewer as 212 packets; applying the
/// same scene again sends nothing; one changed + one removed + one added block is 4 packets in
/// one tick; dropping the scene removes everything and leaves the layer idle.
pub fn check_interior_incremental() -> Result<(), String> {
    use wiaj_core::face::Face;
    use wiaj_core::ids::JarId;
    use wiaj_core::preview::Out;
    use wiaj_core::preview::interior::OutsideSample;
    use wiaj_core::preview::scene::{InteriorScene, build_surfaces};
    use wiaj_core::record::JarRecord;
    if !state::with_preview(|p| p.is_idle()).unwrap_or(false) {
        return Ok(());
    }
    let states = interior::surface_states().ok_or("surface states did not resolve")?;
    let stone = palette::string_to_state("minecraft:stone").ok_or("stone did not resolve")?;
    let gold = palette::string_to_state("minecraft:gold_block").ok_or("gold did not resolve")?;
    palette::ensure_preview_facts(&[stone, gold]);
    let jar = JarId::from_u128(0x5e1f_7e57_0000_0000_0000_0000_0000_00b1);
    let viewer = PlayerId::from_u128(0x5e1f_7e57_0000_0000_0000_0000_0000_00b2);
    let assembly = JarAssembly::single();
    let rec = wiaj_core::record::JarRecord::new(
        jar,
        None,
        "world|minecraft:overworld",
        10,
        64,
        20,
        Some(Face::South),
        0,
        0,
        0,
        -60,
        32,
        assembly.parts().to_vec(),
        true,
    )
    .map_err(|e| format!("record: {e}"))?;
    let _: &JarRecord = &rec;
    let size = [32, 32, 32];
    let surfaces = build_surfaces(&assembly, 32, size, None, &states, false);
    let blocks = |n: i32, state: u16| -> Vec<OutsideSample> {
        (0..n).map(|i| OutsideSample::new([i + 1, 0, 0], state)).collect()
    };
    let items_of = |b: Vec<OutsideSample>| {
        state::with_palette(|pl| {
            InteriorScene {
                blocks: b,
                floor: Vec::new(),
                light: wiaj_core::preview::interior::OutsideLight::default(),
                ..InteriorScene::default()
            }
            .items(32, size, &surfaces, &pl.facts, &wiaj_core::preview::LightPolicy::default(), &wiaj_core::preview::interior::OutsideTurn::identity(&assembly))
        })
        .unwrap_or_default()
    };
    let budget = u32::try_from(state::config().performance.packets_per_tick.max(1)).unwrap_or(512);
    let drain = || -> Result<(u32, u32, Vec<Out<crate::preview::EntityData>>), String> {
        let (mut ticks, mut units, mut all) = (0u32, 0u32, Vec::new());
        loop {
            let mut out = Vec::new();
            let used = state::with_preview(|p| p.layer.drain(budget, 64, &mut out)).ok_or("no preview state")?;
            if used == 0 {
                return Ok((ticks, units, all));
            }
            ticks += 1;
            units += used;
            all.extend(out.into_iter().map(|(_, o)| o));
            if ticks > 100 {
                return Err("still draining after 100 ticks".into());
            }
        }
    };
    let result = (|| {
        let first = items_of(blocks(100, stone));
        state::with_preview(|p| {
            interior::create_scene(p, &rec, [1000, 40, 1000], &states, 0, wiaj_core::preview::LightPolicy::default());
            interior::enter_viewer(p, jar, viewer, [1016.0, 41.0, 1016.0], "world_in_a_jar", 0);
            interior::apply_items(p, jar, first.clone(), "world_in_a_jar", [1016.0, 41.0, 1016.0]);
        });
        let (_, units, _) = drain()?;
        // 6 surfaces + 100 blocks, one spawn group (2 packets) each.
        if units != 106 * 2 {
            return Err(format!("initial scene: {units} packets, wanted {}", 106 * 2));
        }
        state::with_preview(|p| interior::apply_items(p, jar, first.clone(), "world_in_a_jar", [0.0; 3]));
        let (_, units, _) = drain()?;
        if units != 0 {
            return Err(format!("an unchanged scene queued {units} packets"));
        }
        // one changed (block 1 -> gold), one removed (block 100), one added (block 101)
        let mut second = blocks(99, stone);
        if let Some(b) = second.first_mut() {
            b.state = gold;
        }
        second.push(OutsideSample::new([101, 0, 0], stone));
        let new_items = items_of(second);
        state::with_preview(|p| interior::apply_items(p, jar, new_items, "world_in_a_jar", [0.0; 3]));
        let (ticks, units, out) = drain()?;
        let (removes, spawns, metas) = out.iter().fold((0, 0, 0), |(r, s, m), o| match o {
            Out::Remove(_) => (r + 1, s, m),
            Out::Spawn { .. } => (r, s + 1, m),
            Out::Meta { .. } => (r, s, m + 1),
        });
        if ticks != 1 || (removes, spawns, metas) != (1, 1, 1) || units != 4 {
            return Err(format!("delta: {units} packets in {ticks} ticks ({removes} removes, {spawns} spawns, {metas} metas)"));
        }
        info!("SELFTEST INFO interior_incremental: 106 displays = {} packets in {} ticks at packets-per-tick {budget}; one changed + one removed + one added block = 4 packets in 1 tick", 106 * 2, (106u32 * 2).div_ceil(budget));
        Ok(())
    })();
    state::with_preview(|p| {
        interior::drop_scene(p, jar);
        p.layer.forget(viewer);
    });
    let _ = drain();
    if !state::with_preview(|p| p.is_idle() && p.layer.is_consistent()).unwrap_or(false) {
        return Err(result.err().unwrap_or_else(|| "the interior scene left state behind".into()));
    }
    result
}

/// `mirror_cycle`: a mirror of a mob is created, read back, moved and removed through the real code.
pub async fn check_mirror_cycle(server: &Server) -> Result<(), String> {
    let (move_calls, remove_calls) = mirrors::selftest_cycle(server).await?;
    info!(
        "SELFTEST INFO mirror_cycle: move = {move_calls} counted host calls (world scan path, no anchor player), removal = {remove_calls}"
    );
    Ok(())
}

/// `sleeper_flow`: a sleeping body is created, registered, replaced by a move and removed by a
/// wake; nothing stays registered.
pub async fn check_sleeper_flow(server: &Server) -> Result<(), String> {
    if crate::worlds::by_key(server, "world|minecraft:overworld").is_none() {
        return Ok(());
    }
    let who = PlayerId::from_u128(0x5e1f_7e57_0000_0000_0000_0000_0000_00a1);
    let pos = [4096.5, 200.0, 4096.5];
    if !mirrors::sleep_outside(server, who, "SleepyBot", "world|minecraft:overworld", pos, 90.0).await {
        return Err("sleep_outside failed".into());
    }
    if mirrors::sleeper_count() != 1 {
        return Err(format!("{} sleepers after sleep_outside", mirrors::sleeper_count()));
    }
    if !mirrors::move_sleeper(server, who, "SleepyBot", "world|minecraft:overworld", [4100.5, 200.0, 4096.5], 0.0).await || mirrors::sleeper_count() != 1 {
        return Err("move_sleeper did not replace the body".into());
    }
    mirrors::wake(server, who);
    if mirrors::sleeper_count() != 0 {
        return Err("wake left a sleeper".into());
    }
    // The interior flavour: a body in the interior world, then woken again.
    let jar = wiaj_core::ids::JarId::from_u128(0x5e1f_7e57_0000_0000_0000_0000_0000_00a2);
    if !mirrors::sleep_inside(server, who, "SleepyBot", jar, [5000.5, 40.0, 5000.5], 0.0).await || mirrors::sleeper_count() != 1 {
        return Err("sleep_inside failed".into());
    }
    mirrors::wake(server, who);
    let left = state::with_mirrors(|m| m.registry_len()).unwrap_or(0);
    if left != 0 {
        return Err(format!("{left} registry entries left after wake"));
    }
    Ok(())
}

/// `interior_scan_cost`: reads and computes the outside view of a jar at the default radius 12
/// through the real job, with the real host read, and reports the cost (the numbers of plan 10 D).
pub fn check_scan_cost(server: &Server) -> Result<(), String> {
    let world = crate::worlds::by_key(server, "world|minecraft:overworld").ok_or("no overworld")?;
    let assembly = JarAssembly::single();
    let radius = 12;
    let offsets = outside_offsets(radius, 1, 1, 1);
    let params = JobParams {
        key: occlusion_key("world|minecraft:overworld", [0, 120, 0], radius, 4, &assembly),
        assembly,
        scale: 4,
        radius,
        origin: [0, 120, 0],
        min_y: world.get_min_y(),
        max_y: world.get_min_y() + 384,
        max_blocks: 4096,
        occlusion: Some((15, 128)),
        offsets: Arc::clone(&offsets),
        light: false,
        keep_pairs: true,
        index: None,
        fluids: wiaj_core::preview::fluid_mesh::FluidStyle::default(),
    };
    let mut job = InteriorJob::new(params, None);
    let started = Instant::now();
    let mut units = 0u32;
    while job.stage() == Stage::Read {
        job.read(READ_UNIT, &mut |p| {
            world.get_block_state_id(BlockPos {
                x: p[0],
                y: p[1],
                z: p[2],
            })
        });
        units += 1;
        if units > 10_000 {
            return Err("read stage did not finish".into());
        }
    }
    let read_us = started.elapsed().as_micros();
    let mut cache = OcclusionCache::default();
    let t1 = Instant::now();
    let mut slices = 0u32;
    while !state::with_palette(|p| job.compute(&p.facts, &mut cache, 1)).unwrap_or(true) {
        slices += 1;
        if slices > 1_000_000 {
            return Err("compute stage did not finish".into());
        }
    }
    let out = job.finish();
    info!(
        "SELFTEST INFO interior_scan_cost: radius {radius}: {} offsets, {} reads in {units} units = {read_us} us ({:.0} ns/read); pure stages {} slices, {} us; {} blocks drawn",
        offsets.len(),
        out.reads,
        read_us as f64 * 1000.0 / out.reads.max(1) as f64,
        slices,
        t1.elapsed().as_micros(),
        out.blocks.len()
    );
    if out.reads == 0 {
        return Err("no block was read".into());
    }
    let _ = palette::glass_state_id();
    Ok(())
}
