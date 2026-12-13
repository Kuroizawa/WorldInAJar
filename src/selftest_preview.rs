//! Plan 09 selftest checks (`preview_wire_golden`, `preview_idle`, `portal_state_resolved`,
//! `sample_job_budget`, `viewer_index`). Called from [`crate::selftest`].

use std::time::Instant;

use pumpkin_plugin_api::Server;
use pumpkin_plugin_api::java_packets::ClientboundPacket;
use pumpkin_plugin_api::world;
use tracing::info;
use wiaj_core::assembly::JarAssembly;
use wiaj_core::face::Face;
use wiaj_core::ids::{JarId, PlayerId};
use wiaj_core::preview::{Out, Sample, SampleJob, unknown_states};
use wiaj_core::record::JarRecord;
use wiaj_core::snapshot::Snapshot;

use crate::interior::palette;
use crate::preview::{self, EntityData, EntityKind, exterior, virtual_};
use crate::state::PlayerSnapshot;
use crate::tick::Budget;
use crate::state;

/// `preview_wire_golden`: the packets the plugin path builds for one block display carry the
/// hand-computed golden bytes (stone, translation `0.25 0.5 0.75`, scale `0.5`) and the protocol
/// entity type id of `block_display`.
pub fn check_wire_golden() -> Result<(), String> {
    let data = EntityData {
        kind: EntityKind::Block,
        pos: [10.5, 64.0, 20.5],
        state: 1,
        translation: [0.25, 0.5, 0.75],
        inset_translation: [0.25, 0.5, 0.75],
        scale: [0.5, 0.5, 0.5],
        light: None,
        rotation: crate::preview::virtual_::NO_ROTATION,
        argb: 0,
        payload: None,
    };
    let id = 2_000_000_007;
    let [spawn, meta] = virtual_::spawn_packets(id, &data, 0);
    let ClientboundPacket::CSpawnEntity(s) = spawn else {
        return Err("first packet is not CSpawnEntity".into());
    };
    if s.entity_id != id || s.r_type != 15 || s.position != (10.5, 64.0, 20.5) || s.velocity != "[0.0,0.0,0.0]" {
        return Err(format!("spawn fields {s:?}"));
    }
    let ClientboundPacket::CSetEntityMetadata(m) = meta else {
        return Err("second packet is not CSetEntityMetadata".into());
    };
    let want: Vec<u8> = vec![
        0x05, 0x08, 0x01, //
        0x0B, 0x27, 0x3E, 0x80, 0x00, 0x00, 0x3F, 0x00, 0x00, 0x00, 0x3F, 0x40, 0x00, 0x00, //
        0x0C, 0x27, 0x3F, 0x00, 0x00, 0x00, 0x3F, 0x00, 0x00, 0x00, 0x3F, 0x00, 0x00, 0x00, //
        0x11, 0x03, 0x43, 0x00, 0x00, 0x00, //
        0x17, 0x0E, 0x01, //
        0xFF,
    ];
    if m.entity_id != id || m.metadata != want {
        return Err(format!("metadata {:02x?} != golden {want:02x?}", m.metadata));
    }
    // Plan 17: with a brightness override, `10 01 <VarInt>` sits between scale and view range,
    // and an in-place change carries it before the block state.
    let lit = EntityData {
        light: Some(wiaj_core::preview::wire::Light::new(4, 0)),
        ..data.clone()
    };
    let [_, lit_meta] = virtual_::spawn_packets(id, &lit, 0);
    let ClientboundPacket::CSetEntityMetadata(lm) = lit_meta else {
        return Err("lit: second packet is not CSetEntityMetadata".into());
    };
    let mut want_lit = want.clone();
    want_lit.splice(31..31, [0x10, 0x01, 0x40]);
    if lm.metadata != want_lit {
        return Err(format!("lit metadata {:02x?} != {want_lit:02x?}", lm.metadata));
    }
    let ClientboundPacket::CSetEntityMetadata(change) = virtual_::meta_packet(id, &lit, 0) else {
        return Err("lit: meta packet is not CSetEntityMetadata".into());
    };
    if change.metadata != [0x10, 0x01, 0x40, 0x17, 0x0E, 0x01, 0xFF] {
        return Err(format!("lit change metadata {:02x?}", change.metadata));
    }
    // The portal face: variant 0 vs 1 only differ in the translation entry.
    let portal = EntityData {
        kind: EntityKind::Portal,
        pos: [10.0, 64.0, 20.0],
        state: 1,
        translation: [0.0, 0.0, 0.601],
        inset_translation: [0.0, 0.0, 0.301],
        scale: [1.0; 3],
        light: None,
        rotation: crate::preview::virtual_::NO_ROTATION,
        argb: 0,
        payload: None,
    };
    let ClientboundPacket::CSetEntityMetadata(back) = virtual_::meta_packet(id, &portal, 0) else {
        return Err("meta packet is not CSetEntityMetadata".into());
    };
    let ClientboundPacket::CSetEntityMetadata(front) = virtual_::meta_packet(id, &portal, 1) else {
        return Err("meta packet is not CSetEntityMetadata".into());
    };
    if back.metadata == front.metadata || back.metadata.first() != Some(&0x0B) || back.metadata.last() != Some(&0xFF) {
        return Err("portal variants must differ in the translation only".into());
    }
    Ok(())
}

/// `preview_idle`: with nobody near a jar the preview phases make zero host calls and hold no
/// scene (skipped while real viewers are being shown something).
pub async fn check_idle(server: &Server) -> Result<(), String> {
    if !state::with_preview(|p| p.is_idle()).unwrap_or(false) {
        return Ok(()); // live viewers: the check only makes sense on an idle preview
    }
    let before = preview::stats();
    let now = state::current_tick();
    let far = [
        PlayerSnapshot {
            id: PlayerId::from_u128(0x5e1f_7e57_0000_0000_0000_0000_0000_0091),
            name: "far".to_owned(),
            world_name: "world|minecraft:overworld".to_owned(),
            pos: [5_000_000.5, 70.0, 5_000_000.5],
            yaw: 0.0,
            pitch: 0.0,
        },
        PlayerSnapshot {
            id: PlayerId::from_u128(0x5e1f_7e57_0000_0000_0000_0000_0000_0092),
            name: "far2".to_owned(),
            world_name: "world|minecraft:overworld".to_owned(),
            pos: [-5_000_000.5, 70.0, 12.5],
            yaw: 0.0,
            pitch: 0.0,
        },
    ];
    let pass = exterior::viewer_pass(server, &far, now, state::config().preview.exterior.viewer_distance);
    let mut budget = Budget::new(std::time::Instant::now() + std::time::Duration::from_millis(5), u32::MAX);
    preview::tick_sample(server, &mut budget);
    preview::tick_send(server, &mut budget).await;
    let after = preview::stats();
    if pass.host_calls != 0 || pass.candidates != 0 {
        return Err(format!("far players: {pass:?}"));
    }
    if after.host_calls != before.host_calls || after.packets_sent != before.packets_sent {
        return Err(format!("host calls or packets moved: {before:?} -> {after:?}"));
    }
    if after.scenes != 0 || after.entities != 0 || after.viewers != 0 || after.queued {
        return Err(format!("preview not idle: {after:?}"));
    }
    if !state::with_preview(|p| p.is_idle()).unwrap_or(false) {
        return Err("preview state left non-idle".into());
    }
    Ok(())
}

/// `portal_state_resolved`: the nether portal states of both axes resolve through the safe
/// resolver to distinct states with the right `axis` property.
pub fn check_portal_state() -> Result<(), String> {
    let x = palette::string_to_state("minecraft:nether_portal[axis=x]").ok_or("axis=x did not resolve")?;
    let z = palette::string_to_state("minecraft:nether_portal[axis=z]").ok_or("axis=z did not resolve")?;
    if x == z {
        return Err(format!("both axes resolved to state {x}"));
    }
    for (id, axis) in [(x, "x"), (z, "z")] {
        let info = world::block_state_to_info(id).ok_or("no info")?;
        let has_axis = info.properties.iter().any(|(k, v)| k == "axis" && v == axis);
        if info.name != "minecraft:nether_portal" || !has_axis {
            return Err(format!("state {id} is {} {:?}, wanted axis={axis}", info.name, info.properties));
        }
    }
    Ok(())
}

/// `sample_job_budget`: the preview facts of real block states are right, and a synthetic full
/// snapshot is sampled over several steps without exceeding the per-step block cap.
pub fn check_sample_job_budget() -> Result<(), String> {
    let id = |s: &str| palette::string_to_state(s).ok_or_else(|| format!("{s} did not resolve"));
    let stone = id("minecraft:stone")?;
    let glass = id("minecraft:glass")?;
    let barrier = id("minecraft:barrier")?;
    let leaves = id("minecraft:oak_leaves")?;
    let stained = id("minecraft:white_stained_glass")?;
    let stairs = id("minecraft:oak_stairs")?;
    palette::ensure_preview_facts(&[stone, glass, barrier, leaves, stained, stairs]);
    let expect = |name: &str, state: u16, occluding: bool, renderable: bool| -> Result<(), String> {
        match palette::preview_facts_of(state) {
            Some(got) if got == (occluding, renderable) => Ok(()),
            got => Err(format!("{name}: facts {got:?}, wanted ({occluding}, {renderable})")),
        }
    };
    expect("stone", stone, true, true)?;
    expect("glass", glass, false, false)?;
    expect("barrier", barrier, false, false)?;
    expect("oak_leaves", leaves, false, true)?;
    expect("white_stained_glass", stained, false, true)?;
    expect("oak_stairs", stairs, false, true)?;

    // A 2x2x2-cell jar at scale 16: a 32^3 interior of alternating stone.
    let assembly = JarAssembly::cuboid(2, 2, 2).map_err(|e| format!("assembly: {e}"))?;
    let mut snap = Snapshot::new(16);
    for x in 0..32 {
        for y in 0..32 {
            for z in 0..32 {
                if (x + y + z) % 2 == 0 {
                    snap.set([x, y, z], stone);
                }
            }
        }
    }
    let unknown = state::with_palette(|p| unknown_states(&snap, &p.facts)).unwrap_or_default();
    if !unknown.is_empty() {
        return Err(format!("unknown states after ensure_preview_facts: {unknown:?}"));
    }
    let cap = 512u32;
    let started = Instant::now();
    let mut job = SampleJob::new(&assembly, 16, 2048, snap.version());
    let mut steps = 0u32;
    loop {
        let done = state::with_palette(|p| job.step(&snap, &p.facts, cap)).ok_or("palette state missing")?;
        if job.last_work() > cap {
            return Err(format!("step used {} units, cap {cap}", job.last_work()));
        }
        steps += 1;
        if done {
            break;
        }
        if steps > 100_000 {
            return Err("job did not finish".into());
        }
    }
    if steps < 4 || job.samples().len() != 2048 || job.missing_facts() {
        return Err(format!("{steps} steps, {} samples, missing {}", job.samples().len(), job.missing_facts()));
    }
    info!(
        "SELFTEST INFO sample_job_budget: 32^3 interior, cap 2048 samples sampled in {steps} steps of at most {cap} units, {} us in total",
        started.elapsed().as_micros()
    );
    Ok(())
}

/// `viewer_index`: the live repository's viewer index matches a brute-force recomputation.
pub fn check_viewer_index() -> Result<(), String> {
    let ok = state::with_repo(|r| r.viewer_index_is_consistent()).unwrap_or(false);
    if ok {
        Ok(())
    } else {
        Err("viewer index differs from the records".into())
    }
}

/// `preview_incremental`: a 2048-block scene is delivered to one viewer within
/// `ceil(units / packets-per-tick)` ticks, a static scene queues nothing, and one changed block
/// costs exactly the diff (a remove, a metadata update and a spawn: 4 packets), not a respawn.
/// Uses a fake viewer and a record-only jar; nothing is sent (skipped while real viewers exist).
pub fn check_incremental() -> Result<(), String> {
    if !state::with_preview(|p| p.is_idle()).unwrap_or(false) {
        return Ok(());
    }
    let stone = palette::string_to_state("minecraft:stone").ok_or("stone did not resolve")?;
    let portal = palette::string_to_state("minecraft:nether_portal[axis=x]").ok_or("portal did not resolve")?;
    let dirt = palette::string_to_state("minecraft:dirt").ok_or("dirt did not resolve")?;
    let assembly = JarAssembly::single();
    let jar = JarId::from_u128(0x5e1f_7e57_0000_0000_0000_0000_0000_0095);
    let viewer = PlayerId::from_u128(0x5e1f_7e57_0000_0000_0000_0000_0000_0096);
    let rec = JarRecord::new(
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
        -50,
        32,
        assembly.parts().to_vec(),
        true,
    )
    .map_err(|e| format!("record: {e}"))?;
    let samples: Vec<Sample> = (0..2048)
        .map(|i| Sample::new([1 + i % 16, i / 256, 1 + (i / 16) % 16], stone))
        .collect();
    let budget = u32::try_from(state::config().performance.packets_per_tick.max(1)).unwrap_or(512);

    let drain_ticks = |limit: u32| -> Result<(u32, u32, Vec<Out<EntityData>>), String> {
        let mut ticks = 0u32;
        let mut units = 0u32;
        let mut all = Vec::new();
        loop {
            let mut out = Vec::new();
            let used = state::with_preview(|p| p.layer.drain(budget, 64, &mut out)).ok_or("no preview state")?;
            if used == 0 {
                return Ok((ticks, units, all));
            }
            ticks += 1;
            units += used;
            all.extend(out.into_iter().map(|(_, o)| o));
            if ticks > limit {
                return Err(format!("still draining after {limit} ticks"));
            }
        }
    };

    let result = (|| {
        state::with_preview(|p| {
            exterior::create_scene(p, &rec, Some(portal), true);
            exterior::enter_viewer(p, jar, viewer, [11.0, 64.0, 24.0]);
            exterior::apply_samples(p, jar, samples.clone());
        });
        let (ticks, units, _) = drain_ticks(100)?;
        let want_units: u32 = 2048 * 2 + 2; // the blocks plus the portal face
        let max_ticks = want_units.div_ceil(budget);
        if units != want_units || ticks > max_ticks {
            return Err(format!("initial spawn: {units} packets in {ticks} ticks, wanted {want_units} within {max_ticks}"));
        }
        info!(
            "SELFTEST INFO preview_incremental: initial spawn of 2048 blocks + portal = {units} packets in {ticks} ticks at packets-per-tick {budget} (blocks alone: ceil(4096/{budget}) = {})",
            4096u32.div_ceil(budget)
        );

        // Static scene: the same sample list again changes nothing.
        state::with_preview(|p| exterior::apply_samples(p, jar, samples.clone()));
        let (_, units, _) = drain_ticks(10)?;
        if units != 0 {
            return Err(format!("static scene queued {units} packets"));
        }

        // One block removed, one changed, one added: exactly the diff.
        let mut next = samples.clone();
        next.remove(0);
        if let Some(s) = next.get_mut(1) {
            s.state = dirt;
        }
        next.push(Sample::new([20, 20, 20], stone));
        state::with_preview(|p| exterior::apply_samples(p, jar, next));
        let (ticks, units, outs) = drain_ticks(10)?;
        let removes = outs.iter().filter(|o| matches!(o, Out::Remove(ids) if ids.len() == 1)).count();
        let metas = outs.iter().filter(|o| matches!(o, Out::Meta { .. })).count();
        let spawns = outs.iter().filter(|o| matches!(o, Out::Spawn { .. })).count();
        if (removes, metas, spawns) != (1, 1, 1) || units != 4 || ticks != 1 {
            return Err(format!("diff: {removes} remove, {metas} meta, {spawns} spawn, {units} packets in {ticks} ticks"));
        }
        info!("SELFTEST INFO preview_incremental: one removed + one changed + one added block = {units} packets in {ticks} tick");
        if !state::with_preview(|p| p.layer.is_consistent()).unwrap_or(false) {
            return Err("layer bookkeeping inconsistent".into());
        }
        Ok(())
    })();

    // Clean up whatever happened: the scene, the viewer, every queued packet.
    state::with_preview(|p| {
        exterior::drop_scene(p, jar);
        p.layer.forget(viewer);
    });
    let _ = drain_ticks(100);
    state::with_preview(|p| {
        p.layer.forget(viewer);
        exterior::drop_all_scenes(p);
    });
    let leftover = state::with_preview(|p| p.is_idle()).unwrap_or(false);
    result?;
    if leftover {
        Ok(())
    } else {
        Err("preview state not idle after the check".into())
    }
}
