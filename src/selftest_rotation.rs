//! Selftest checks of plan 19 (jar rotation) that need the plugin's own code paths:
//! `rotation_legacy` (matrix rows 4 and 5) and `rotation_outside_cache` (row 15). Called from
//! [`crate::selftest`]. The geometry itself is unit-tested in `wiaj_core`.

use wiaj_core::assembly::{JarAssembly, JarPart};
use wiaj_core::face::Face;
use wiaj_core::ids::JarId;
use wiaj_core::preview::interior::{OutsideTurn, occupant_marker_pos, outside_marker_pos};
use wiaj_core::preview::outside_cache::PutOutcome;
use wiaj_core::preview::transform::MiniatureTurn;
use wiaj_core::record::JarRecord;
use wiaj_core::repo::JarRepository;
use wiaj_core::rotation::{JarFrame, Rotation};

use crate::listener::place::placement_rotation_for;
use crate::preview::outside;
use crate::{state, storage};

/// A `jars.json` as 1.3.0 writes it: an L-shaped jar, carried, never turned, no front.
const FIXTURE_1_3_0: &str = r#"{
  "version": 1,
  "next_cell": 1,
  "jars": [
    {
      "id": "00000000-0000-0000-0000-00000000a130",
      "world": "minecraft:overworld",
      "x": 100, "y": 70, "z": 100,
      "door": "SOUTH", "door_x": 1, "door_y": 0, "door_z": 0,
      "cell": 0, "scale": 16,
      "parts": [[0, 0, 0, 2, 1, 1], [0, 0, 1, 1, 1, 1]],
      "placed": false
    }
  ]
}"#;

/// `rotation_legacy`: a 1.3.0 record loads unturned; carried and placed (from every side) it
/// stays unturned (row 4); placed and never touched, every preview transform is the 1.3.0 one bit
/// for bit (row 5).
pub fn check_legacy() -> Result<(), String> {
    let repo = JarRepository::from_json(FIXTURE_1_3_0).map_err(|e| e.to_string())?.repo;
    let id = JarId::parse("00000000-0000-0000-0000-00000000a130").ok_or("fixture id")?;
    let carried = repo.by_id(id).cloned().ok_or("fixture jar missing")?;
    if carried.rotation() != Rotation::IDENTITY || carried.front().is_some() {
        return Err(format!("1.3.0 record loaded as {:?} front {:?}", carried.rotation(), carried.front()));
    }
    for facing in [Face::North, Face::East, Face::South, Face::West] {
        // The same decision place.rs makes.
        let q = placement_rotation_for(Some(&carried), facing);
        if q != Rotation::IDENTITY {
            return Err(format!("a 1.3.0 jar placed facing {facing:?} was turned by {q:?}"));
        }
        let placed = carried.moved_to("minecraft:overworld", 200, 64, 200, q).map_err(|e| e.to_string())?;
        legacy_geometry(&placed)?;
    }
    Ok(())
}

fn legacy_geometry(rec: &JarRecord) -> Result<(), String> {
    if rec.outside_assembly() != rec.interior_assembly() {
        return Err("outside and interior assemblies differ for q = 0".into());
    }
    if rec.outside_door_face() != rec.interior_door_face() || rec.outside_door_cell() != rec.interior_door_cell() {
        return Err("outside and interior portals differ for q = 0".into());
    }
    // Miniature: the identity turn returns every translation bit for bit.
    let mini = MiniatureTurn::of_record(rec);
    for t in [[-0.4995_f32, 0.0005, -0.4995], [1.234_567, 0.75, 0.0625]] {
        let (p, r) = mini.display(t, [0.0, 0.0, 0.0, 1.0]);
        if p.map(f32::to_bits) != t.map(f32::to_bits) || r != [0.0, 0.0, 0.0, 1.0] {
            return Err(format!("miniature transform changed at q = 0: {t:?} -> {p:?} {r:?}"));
        }
    }
    // Outside view: the identity turn (the scene takes its 1.3.0 code path).
    if !OutsideTurn::of_record(rec).is_identity() {
        return Err("outside view is turned at q = 0".into());
    }
    // Mirrors: the frame is the 1.3.0 marker mapping, bit for bit.
    let cell_min = [3200, 64, 0];
    let frame = JarFrame::of_record(rec, cell_min);
    for p in [[3201.25, 65.5, 7.75], [3216.0, 64.0, 16.0], [3199.9, 80.1, -0.3]] {
        let old = occupant_marker_pos(p, cell_min, rec.outside_origin(), rec.scale());
        if frame.to_outside(p).map(f64::to_bits) != old.map(f64::to_bits) {
            return Err(format!("occupant marker moved at q = 0: {p:?}"));
        }
        let o = [200.3, 64.9, 201.1];
        let old_in = outside_marker_pos(o, rec.outside_origin(), cell_min, rec.scale());
        if frame.to_interior(o).map(f64::to_bits) != old_in.map(f64::to_bits) {
            return Err(format!("outside marker moved at q = 0: {o:?}"));
        }
    }
    if frame.yaw_to_outside(-137.5).to_bits() != (-137.5_f32).to_bits() {
        return Err("yaw turned at q = 0".into());
    }
    Ok(())
}

/// `rotation_outside_cache`: a jar re-placed at the same spot with another rotation never gets
/// samples of the old orientation from the outside cache, in memory or from the file after a
/// "restart" (memory dropped); a turn that keeps the shape keeps the (outside-frame, still
/// correct) samples.
pub fn check_outside_cache() -> Result<(), String> {
    let jar = JarId::from_u128(0x5e1f_7e57_0019_0019_0019_0019_0019_0019);
    let result = outside_cache(jar);
    outside::drop_memory_for_test(jar);
    let _ = storage::remove_file(&outside::file_name(jar));
    result
}

fn bar_record(jar: JarId, parts: Vec<JarPart>, q: Rotation) -> Result<JarRecord, String> {
    JarRecord::new(jar, None, "selftest_world", 5000, 64, 5000, None, 0, 0, 0, 0, 16, parts, true)
        .and_then(|r| r.with_rotation(q, Some(Face::South)))
        .map_err(|e| e.to_string())
}

fn outside_cache(jar: JarId) -> Result<(), String> {
    let cfg = state::config();
    let bar = vec![JarPart::new(0, 0, 0, 3, 1, 1).map_err(|e| e.to_string())?];
    let square = JarAssembly::cuboid(2, 1, 2).map_err(|e| e.to_string())?.parts().to_vec();
    let min_y = -64;
    for restart in [false, true] {
        // A 3x1x1 jar at q = 0 has a cache; re-placed at the same origin turned by a quarter
        // (1x1x3) it must not use it.
        let q0 = bar_record(jar, bar.clone(), Rotation::IDENTITY)?;
        let (layout0, offsets0) = outside::layout_of_record(&cfg, &q0, min_y);
        let states: Vec<u16> = (0..layout0.entries).map(|i| (i % 5) as u16).collect();
        outside::drop_memory_for_test(jar);
        if outside::store_for_test(jar, layout0.clone(), states.clone()) != PutOutcome::Stored {
            return Err("the q = 0 cache was not stored".into());
        }
        if outside::lookup(jar, &layout0, &offsets0).is_none() {
            return Err("the q = 0 cache is not found for q = 0".into());
        }
        if restart {
            outside::drop_memory_for_test(jar);
        }
        let q1 = bar_record(jar, bar.clone(), Rotation::from_quarter_turns(1))?;
        if q1.outside_assembly().depth() != 3 || q1.outside_assembly().width() != 1 {
            return Err("the turned bar is not 1x1x3".into());
        }
        let (layout1, offsets1) = outside::layout_of_record(&cfg, &q1, min_y);
        if layout1.key == layout0.key {
            return Err("a turned non-square jar has the cache key of the unturned one".into());
        }
        if outside::lookup(jar, &layout1, &offsets1).is_some() {
            return Err(format!("the old orientation was used (restart = {restart})"));
        }
    }
    // A square jar turned by two quarters stands on the same blocks: the outside-frame samples
    // stay valid and are used, also after a restart.
    let sq0 = bar_record(jar, square.clone(), Rotation::IDENTITY)?;
    let (layout0, _) = outside::layout_of_record(&cfg, &sq0, min_y);
    let states: Vec<u16> = (0..layout0.entries).map(|i| (i % 7) as u16).collect();
    outside::drop_memory_for_test(jar);
    let _ = outside::store_for_test(jar, layout0, states.clone());
    outside::drop_memory_for_test(jar);
    let sq2 = bar_record(jar, square, Rotation::from_quarter_turns(2))?;
    let (layout2, offsets2) = outside::layout_of_record(&cfg, &sq2, min_y);
    let (back, _) = outside::lookup(jar, &layout2, &offsets2).ok_or("a same-shape turn lost the cache")?;
    if *back != states {
        return Err("a same-shape turn got other samples".into());
    }
    Ok(())
}
