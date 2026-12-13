//! Selftest checks of the persisted outside cache (`outside_cache_roundtrip`,
//! `outside_cache_idle`). Called from [`crate::selftest`].

use std::path::Path;
use std::time::{Duration, Instant};

use pumpkin_plugin_api::Server;
use tracing::info;
use wiaj_core::assembly::JarAssembly;
use wiaj_core::ids::JarId;
use wiaj_core::preview::interior::outside_offsets;
use wiaj_core::preview::outside_cache::{Layout, PutOutcome};

use crate::interior::palette;
use crate::preview::outside;
use crate::tick::Budget;
use crate::{state, storage};

fn budget() -> Budget {
    Budget::new(Instant::now() + Duration::from_millis(5), u32::MAX)
}

/// Removes the quarantined copies `outside/<jar>.wjo.corrupt-*` a check provoked.
fn remove_quarantined(jar: JarId) {
    let dir = Path::new(state::data_folder()).join(outside::DIR);
    let prefix = format!("{jar}.wjo.corrupt-");
    if let Ok(read) = std::fs::read_dir(dir) {
        for entry in read.flatten() {
            if entry.file_name().to_string_lossy().starts_with(&prefix) {
                let _ = std::fs::remove_file(entry.path());
            }
        }
    }
}

/// `outside_cache_roundtrip`: states written through the real persistence (palette strings, atomic
/// file) come back identical from the file; another placement, a corrupt file and `forget` are
/// handled; the numeric ids never reach the disk.
pub fn check_roundtrip() -> Result<(), String> {
    let jar = JarId::from_u128(0x5e1f_7e57_0a0a_0a0a_0b0b_0b0b_0c0c_0c0c);
    let result = roundtrip(jar);
    outside::drop_memory_for_test(jar);
    let _ = storage::remove_file(&outside::file_name(jar));
    remove_quarantined(jar);
    result
}

fn roundtrip(jar: JarId) -> Result<(), String> {
    let assembly = JarAssembly::single();
    let radius = 12;
    let origin = [1000, 64, 1000];
    let offsets = outside_offsets(radius, 1, 1, 1);
    let layout = Layout::new("selftest_world", origin, radius, 32, &assembly, offsets.len());
    let names = [
        "minecraft:air",
        "minecraft:stone",
        "minecraft:oak_stairs[facing=east,half=bottom]",
        "minecraft:glass",
        "minecraft:gold_block",
    ];
    let ids: Vec<u16> = names.iter().filter_map(|n| palette::string_to_state(n)).collect();
    if ids.len() != names.len() {
        return Err(format!("could not resolve {names:?}: {ids:?}"));
    }
    // Terrain-like: long runs, a few different blocks.
    let states: Vec<u16> = (0..layout.entries)
        .map(|i| ids.get((i / 7 + i / 331) % ids.len()).copied().unwrap_or(0))
        .collect();
    outside::drop_memory_for_test(jar);
    let _ = storage::remove_file(&outside::file_name(jar));

    // 1. store + write.
    if outside::store_for_test(jar, layout.clone(), states.clone()) != PutOutcome::Stored {
        return Err("the first store was not a change".into());
    }
    if !outside::file_exists(jar) {
        return Err("no file was written".into());
    }
    let bytes = storage::read_bytes(&outside::file_name(jar))
        .map_err(|e| e.to_string())?
        .ok_or("the file vanished")?;
    let text = String::from_utf8_lossy(&bytes);
    if !bytes.starts_with(b"WJO3") || !text.contains("minecraft:gold_block") || !text.contains("minecraft:oak_stairs[") {
        return Err("the file does not hold block state strings".into());
    }
    info!(
        "SELFTEST INFO outside cache file for radius {radius}: {} bytes for {} entries",
        bytes.len(),
        layout.entries
    );

    // 2. from the file.
    outside::drop_memory_for_test(jar);
    let t = Instant::now();
    let (back, _) = outside::lookup(jar, &layout, &offsets).ok_or("the file was not loaded")?;
    info!("SELFTEST INFO outside cache load {} us", t.elapsed().as_micros());
    if *back != states {
        return Err("states from the file differ from the stored ones".into());
    }

    // 3. same data again is no change (nothing to write).
    if outside::store_for_test(jar, layout.clone(), states.clone()) != PutOutcome::Unchanged {
        return Err("equal states were stored as a change".into());
    }

    // 4. another placement: ignored, and the stale file is deleted.
    outside::drop_memory_for_test(jar);
    let moved = Layout::new("selftest_world", [1001, 64, 1000], radius, 32, &assembly, offsets.len());
    if outside::lookup(jar, &moved, &offsets).is_some() {
        return Err("a cache of another origin was used".into());
    }
    if outside::file_exists(jar) {
        return Err("the stale file was not deleted".into());
    }

    // 5. a corrupt file is quarantined and ignored.
    outside::store_for_test(jar, layout.clone(), states.clone());
    outside::drop_memory_for_test(jar);
    storage::write_atomic_bytes(&outside::file_name(jar), b"WJO3\x00garbage").map_err(|e| e.to_string())?;
    outside::expect_corrupt_for_test(true);
    let used = outside::lookup(jar, &layout, &offsets).is_some();
    outside::expect_corrupt_for_test(false);
    if used {
        return Err("a corrupt file was used".into());
    }
    if outside::file_exists(jar) {
        return Err("the corrupt file was not moved aside".into());
    }

    // 6. forget deletes the file.
    outside::store_for_test(jar, layout.clone(), states);
    outside::forget(jar);
    if outside::file_exists(jar) {
        return Err("forget left the file".into());
    }
    if outside::lookup(jar, &layout, &offsets).is_some() {
        return Err("forget left the memory entry".into());
    }
    Ok(())
}

/// `outside_cache_idle`: with no exterior viewer, nothing wanted, dirty or unsaved, the capture
/// phase makes zero host calls and holds nothing; block changes away from every jar mark nothing.
pub fn check_idle(server: &Server) -> Result<(), String> {
    let viewers = state::with_preview(|p| p.scenes.values().any(|s| !s.viewers.is_empty())).unwrap_or(false);
    let busy = !outside::is_idle();
    if viewers || busy {
        return Ok(()); // live viewers or work: the check only makes sense on an idle cache
    }
    let before = outside::stats();
    let calls_before = crate::preview::stats().host_calls;
    outside::transport_block("selftest_nowhere", [0, 0, 0]);
    outside::transport_block("world|minecraft:overworld", [i32::MAX / 2, 64, i32::MAX / 2]);
    for _ in 0..5 {
        outside::tick(server, &mut budget());
    }
    let after = outside::stats();
    let calls_after = crate::preview::stats().host_calls;
    if after != before || calls_after != calls_before {
        return Err(format!("the idle phase did work: {before:?} -> {after:?}, preview host calls {calls_before} -> {calls_after}"));
    }
    if !outside::is_idle() {
        return Err("a block change far from every jar left work behind".into());
    }
    let placed = state::with_repo(|r| r.has_placed_jars()).unwrap_or(false);
    if outside::wants_events() != placed {
        return Err(format!("block notifications wanted = {}, placed jars = {placed}", outside::wants_events()));
    }
    Ok(())
}
