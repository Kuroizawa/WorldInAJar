//! Live-world checks of a jar's cell for the bot scenarios: `/jar selftest shell|content|marker`
//! (an admin standing inside the jar; every result is a `SELFTEST OK|FAIL <name>` log line).
//!
//! They read the **live** blocks of the loaded chunks of the cell and compare them with what the
//! plugin says must be there (the barrier shell from the assembly geometry, the snapshot content),
//! so a cell that was never materialized — or one whose snapshot was erased by a scanner pass over
//! a void chunk — is caught.

use pumpkin_plugin_api::Server;
use pumpkin_plugin_api::world::BlockPos;
use tracing::{error, info};
use wiaj_core::interior_geo::CellGeo;
use wiaj_core::materialize;
use wiaj_core::record::JarRecord;

use crate::interior::{self, content, generator, materialize as mat_rt, palette};

/// Block reads above which the "no barrier where none belongs" half of the shell check samples
/// every third position instead of every one.
const FULL_COMPARE_READS: u64 = 3_000_000;

fn geo_of(jar: &JarRecord) -> CellGeo {
    let l = interior::active_layout();
    CellGeo::from_record_with_layout(jar, l.stride, l.gap, l.base_y)
}

fn fail(name: &str, why: &str) {
    error!("SELFTEST FAIL {name}: {why}");
}

/// `/jar selftest shell`: every loaded chunk of the cell the player is in holds exactly the
/// expected barrier shell.
pub fn run_shell(server: &Server, player: &pumpkin_plugin_api::Player) {
    let Some(jar) = interior::sync_player_now(server, player) else {
        fail("shell_live", "the player is not inside a jar");
        return;
    };
    let Some(world) = crate::worlds::by_key(server, &interior::world_name()) else {
        fail("shell_live", "interior world unavailable");
        return;
    };
    let Some(barrier) = generator::barrier_state_id() else {
        fail("shell_live", "barrier state unresolved");
        return;
    };
    let geo = geo_of(&jar);
    let min_y = world.get_min_y();
    let max_y = min_y.saturating_add(383);
    let (bmin, bmax) = geo.shell_bounds();
    let y0 = bmin[1].max(min_y);
    let y1 = bmax[1].min(max_y);

    let chunks = materialize::touching_chunks(&geo);
    let volume: u64 = chunks.len() as u64
        * 256
        * u64::try_from(i64::from(y1) - i64::from(y0) + 1).unwrap_or(0);
    let step: i32 = if volume > FULL_COMPARE_READS { 3 } else { 1 };

    let mut checked = 0u32;
    let mut unloaded = 0u32;
    let mut reads = 0u64;
    for &(cx, cz) in &chunks {
        if !world.is_chunk_loaded(cx, cz) {
            unloaded += 1;
            continue;
        }
        checked += 1;
        let x0 = (cx << 4).max(bmin[0]);
        let x1 = ((cx << 4) + 15).min(bmax[0]);
        let z0 = (cz << 4).max(bmin[2]);
        let z1 = ((cz << 4) + 15).min(bmax[2]);
        let mut x = x0;
        while x <= x1 {
            let mut z = z0;
            while z <= z1 {
                let mut y = y0;
                while y <= y1 {
                    let expected = materialize::is_shell_block_in_world(&geo, x, y, z, min_y, max_y);
                    // Positions off the shell are sampled when the volume is large.
                    let sampled = expected || step == 1 || (x + y + z).rem_euclid(step) == 0;
                    if sampled {
                        reads += 1;
                        let live = world.get_block_state_id(BlockPos { x, y, z });
                        if (live == barrier) != expected {
                            let found = palette::state_to_string(live)
                                .unwrap_or_else(|| format!("state {live}"));
                            fail(
                                "shell_live",
                                &format!(
                                    "jar={} cell={} chunk=({cx},{cz}) first mismatch at ({x},{y},{z}): expected {}, live {found}",
                                    jar.id(),
                                    jar.cell(),
                                    if expected { "minecraft:barrier" } else { "no barrier" },
                                ),
                            );
                            return;
                        }
                    }
                    y += 1;
                }
                z += 1;
            }
            x += 1;
        }
    }
    if checked == 0 {
        fail("shell_live", "no chunk of the cell is loaded");
        return;
    }
    info!(
        "SELFTEST OK shell_live cells={} chunks={checked} unloaded={unloaded} reads={reads} materialized={} legacy={} jar={} cell={}",
        jar.interior_assembly().cells().len(),
        mat_rt::cell_fully_materialized(jar.cell(), &geo),
        mat_rt::is_legacy(jar.cell()),
        jar.id(),
        jar.cell()
    );
}

/// `/jar selftest content`: every non-air block of the cell's snapshot that lies in a loaded chunk
/// is present in the live world.
pub fn run_content(server: &Server, player: &pumpkin_plugin_api::Player) {
    run_content_named(server, player, "content_live");
}

/// `/jar selftest materialize_states` (plan 18 phase 1): the same state-for-state comparison of the
/// live blocks with the snapshot, reported under its own name. Run inside a jar whose cell was
/// just materialized from a snapshot (a combined jar's new cell), it proves that writing a cell
/// (`NOTIFY_LISTENERS | SKIP_BLOCK_ADDED_CALLBACK`, neighbour shape updates included) keeps every
/// neighbour-dependent state (double chests, fences, stairs, doors, beds).
pub fn run_materialize_states(server: &Server, player: &pumpkin_plugin_api::Player) {
    run_content_named(server, player, "materialize_states");
}

fn run_content_named(server: &Server, player: &pumpkin_plugin_api::Player, name: &str) {
    let Some(jar) = interior::sync_player_now(server, player) else {
        fail(name, "the player is not inside a jar");
        return;
    };
    let Some(world) = crate::worlds::by_key(server, &interior::world_name()) else {
        fail(name, "interior world unavailable");
        return;
    };
    let geo = geo_of(&jar);
    let min_y = world.get_min_y();
    let max_y = min_y.saturating_add(383);
    let Some(snapshot) = content::with_snapshot(jar.cell(), |s| s.cloned()) else {
        info!(
            "SELFTEST OK {name} blocks=0 chunks=0 missing=0 (the cell has no snapshot) jar={} cell={}",
            jar.id(),
            jar.cell()
        );
        return;
    };
    let mut blocks = 0u64;
    let mut checked = 0u32;
    let mut first_missing: Option<String> = None;
    let mut missing = 0u64;
    for (cx, cz) in materialize::content_chunks(&geo) {
        if !world.is_chunk_loaded(cx, cz) {
            continue;
        }
        checked += 1;
        for (pos, state) in materialize::content_blocks(&geo, &snapshot, cx, cz, min_y, max_y) {
            blocks += 1;
            let live = world.get_block_state_id(BlockPos {
                x: pos[0],
                y: pos[1],
                z: pos[2],
            });
            if live != state {
                missing += 1;
                if first_missing.is_none() {
                    first_missing = Some(format!(
                        "({},{},{}) snapshot {} live {}",
                        pos[0],
                        pos[1],
                        pos[2],
                        palette::state_to_string(state).unwrap_or_else(|| format!("state {state}")),
                        palette::state_to_string(live).unwrap_or_else(|| format!("state {live}")),
                    ));
                }
            }
        }
    }
    match first_missing {
        Some(first) => fail(
            name,
            &format!(
                "jar={} cell={} blocks={blocks} chunks={checked} missing={missing}; first at {first}",
                jar.id(),
                jar.cell()
            ),
        ),
        None => info!(
            "SELFTEST OK {name} blocks={blocks} chunks={checked} missing=0 jar={} cell={}",
            jar.id(),
            jar.cell()
        ),
    }
}

/// `/jar selftest marker <x> <y> <z> <block>`: the live block at the absolute interior-world
/// position is `<block>` (a registry name such as `gold_block`).
pub fn run_marker(server: &Server, spec: &str) {
    let parts: Vec<&str> = spec.split_whitespace().collect();
    let (Some(xs), Some(ys), Some(zs), Some(name)) =
        (parts.first(), parts.get(1), parts.get(2), parts.get(3))
    else {
        fail("marker", "usage: /jar selftest marker <x> <y> <z> <block>");
        return;
    };
    let (Ok(x), Ok(y), Ok(z)) = (xs.parse::<i32>(), ys.parse::<i32>(), zs.parse::<i32>()) else {
        fail("marker", "x y z must be integers");
        return;
    };
    let Some(world) = crate::worlds::by_key(server, &interior::world_name()) else {
        fail("marker", "interior world unavailable");
        return;
    };
    if !world.is_chunk_loaded(x >> 4, z >> 4) {
        fail("marker", &format!("the chunk of ({x},{y},{z}) is not loaded"));
        return;
    }
    let live = world.get_block_state_id(BlockPos { x, y, z });
    let found = palette::state_to_string(live).unwrap_or_else(|| format!("state {live}"));
    let want = name.strip_prefix("minecraft:").unwrap_or(name);
    let have = found.strip_prefix("minecraft:").unwrap_or(&found);
    if have == want || have.starts_with(&format!("{want}[")) {
        info!("SELFTEST OK marker ({x},{y},{z}) = {found}");
    } else {
        fail("marker", &format!("({x},{y},{z}) holds {found}, expected {name}"));
    }
}

/// Selftest `materialize_map_file`: a materialization map survives the real storage layer
/// (atomic write, read, decode) and a corrupt file is rejected.
pub fn check_materialize_map_file() -> Result<(), String> {
    use wiaj_core::assembly::JarAssembly;
    use wiaj_core::materialize::MaterialMap;

    const TEST_CELL: i32 = -30;
    let geo = CellGeo {
        min: [0, 64, 0],
        scale: 32,
        assembly: JarAssembly::single(),
    };
    let mut map = MaterialMap::for_geo(&geo);
    let chunks = materialize::touching_chunks(&geo);
    for &(cx, cz) in chunks.iter().take(2) {
        map.mark(cx, cz);
    }
    let rel = format!("{}/{TEST_CELL}.wjm2", crate::storage::CELLS_DIR);
    crate::storage::write_atomic_bytes(&rel, &map.encode()).map_err(|e| format!("write: {e}"))?;
    let bytes = crate::storage::read_bytes(&rel)
        .map_err(|e| format!("read: {e}"))?
        .ok_or_else(|| "the map file vanished".to_owned())?;
    let back = MaterialMap::decode(&bytes).map_err(|e| format!("decode: {e}"))?;
    let _ = crate::storage::remove_file(&rel);
    if !back.fits(&geo) || back.done_count() != 2 {
        return Err(format!("reloaded map differs (done={})", back.done_count()));
    }
    if MaterialMap::decode(bytes.get(..bytes.len().saturating_sub(1)).unwrap_or(&[])).is_ok() {
        return Err("a truncated map file was accepted".to_owned());
    }
    if bytes.get(..4) != Some(b"WJM2".as_slice()) {
        return Err("the map was not written as WJM2".to_owned());
    }
    // The padding-era format is still readable (to classify columns) but never as a WJM2 map.
    let mut old = MaterialMap::for_geo_legacy(&geo);
    for &(cx, cz) in materialize::content_chunks(&geo).iter().take(2) {
        old.mark(cx, cz);
    }
    let old_bytes = old.encode_v1();
    let back_old = MaterialMap::decode_v1(&old_bytes).map_err(|e| format!("decode WJM1: {e}"))?;
    if !back_old.fits_legacy(&geo) || back_old.done_count() != 2 {
        return Err("the WJM1 map did not read back".to_owned());
    }
    if MaterialMap::decode(&old_bytes).is_ok() || MaterialMap::decode_v1(&bytes).is_ok() {
        return Err("a map of the wrong generation was accepted".to_owned());
    }
    Ok(())
}

/// Selftest `materialize_idle`: with nobody near the interior the phase has nothing queued,
/// active or guarded (zero host calls per tick).
pub fn check_materialize_idle() -> Result<(), String> {
    if mat_rt::is_idle() {
        Ok(())
    } else {
        Err("the materialization phase has queued work although the check runs from the console".to_owned())
    }
}

/// `/jar selftest light_probe`: logs the server's sky and block light inside the cell the player
/// is in (feet, cell centre, just under the cap, the top of the room and just above the shell),
/// so a scenario can tell what light the interior world gives a jar's room (plan 17 §2.4). Every
/// value is a `SELFTEST INFO light_probe <where>=<block>/<sky>` log line.
pub fn run_light_probe(server: &Server, player: &pumpkin_plugin_api::Player) {
    let Some(jar) = interior::sync_player_now(server, player) else {
        fail("light_probe", "the player is not inside a jar");
        return;
    };
    let Some(world) = crate::worlds::by_key(server, &interior::world_name()) else {
        fail("light_probe", "interior world unavailable");
        return;
    };
    let geo = geo_of(&jar);
    let (bmin, bmax) = geo.block_bounds();
    let p = player.get_position();
    #[allow(clippy::cast_possible_truncation)]
    let feet = [p.0.floor() as i32, p.1.floor() as i32, p.2.floor() as i32];
    let mid = |a: i32, b: i32| a + (b - a) / 2;
    let centre = [mid(bmin[0], bmax[0]), mid(bmin[1], bmax[1]), mid(bmin[2], bmax[2])];
    let points = [
        ("feet", feet),
        ("centre", centre),
        ("top", [centre[0], bmax[1], centre[2]]),
        ("floor", [centre[0], bmin[1], centre[2]]),
        ("above_shell", [centre[0], bmax[1].saturating_add(2), centre[2]]),
        ("below_shell", [centre[0], bmin[1].saturating_sub(2), centre[2]]),
    ];
    for (name, [x, y, z]) in points {
        let pos = BlockPos { x, y, z };
        let block = world.get_block_light(pos);
        let sky = world.get_sky_light(pos);
        info!("SELFTEST INFO light_probe {name}={block}/{sky} at {x} {y} {z}");
    }
}
