//! Plan 11 selftest checks: `spectators_roundtrip` and `spectator_idle`. Called from
//! [`crate::selftest`].

use std::time::{Duration, Instant};

use pumpkin_plugin_api::Server;
use wiaj_core::ids::{JarId, PlayerId};
use wiaj_core::spectator_codec::{self, Recoveries};
use wiaj_core::spectator_recovery::{GameMode, Kind, SpectatorRecovery};

use crate::tick::Budget;
use crate::{spectator, state, storage};

/// A player id no real player can have (version nibble 0).
fn fake_player(n: u128) -> PlayerId {
    PlayerId::from_u128(0xdead_0000_0000_0000_0000_0000_0000_0000 | n)
}

fn follow_recovery() -> Result<SpectatorRecovery, String> {
    SpectatorRecovery::new(
        Kind::FollowCarrier,
        Some(JarId::from_u128(0xabc)),
        Some(fake_player(9)),
        GameMode::Adventure,
        12.25,
        20.5,
        6.75,
        40.0,
        -10.0,
        "world|minecraft:overworld",
        0.5,
        65.0,
        0.5,
    )
    .map_err(|e| e.to_string())
}

fn inspect_recovery() -> Result<SpectatorRecovery, String> {
    SpectatorRecovery::new(
        Kind::InspectJar,
        Some(JarId::from_u128(0xdef)),
        Some(fake_player(2)),
        GameMode::Creative,
        0.0,
        0.0,
        0.0,
        -90.5,
        12.25,
        "world|minecraft:overworld",
        -3.5,
        70.0,
        101.25,
    )
    .map_err(|e| e.to_string())
}

/// `spectators_roundtrip`: the codec through a real file, the real `spectators.json` save / load
/// path (when no recovery is live), and the idempotence of a restore whose player is offline.
pub fn check_roundtrip() -> Result<(), String> {
    // 1. Codec + the storage layer's atomic write, on a scratch file.
    let mut map = Recoveries::new();
    map.insert(fake_player(1), follow_recovery()?);
    map.insert(fake_player(2), inspect_recovery()?);
    let scratch = "spectators_selftest.json";
    storage::write_atomic(scratch, &spectator_codec::encode(&map)).map_err(|e| format!("write: {e}"))?;
    let text = storage::read_text(scratch)
        .map_err(|e| format!("read: {e}"))?
        .ok_or("the scratch file vanished")?;
    let _ = storage::remove_file(scratch);
    let decoded = spectator_codec::decode(&text, "world|minecraft:overworld").map_err(|e| e.to_string())?;
    if decoded.recoveries != map || !decoded.warnings.is_empty() {
        return Err(format!("round trip changed the recoveries: {:?}", decoded.warnings));
    }

    // 2. The real file, through the real save / load, only while no live recovery exists.
    let live = state::with_spectators(|s| !s.recoveries.is_empty() || !s.active.is_empty() || !s.restoring.is_empty())
        .unwrap_or(true);
    if live {
        tracing::info!("SELFTEST INFO spectators_roundtrip: live spectators exist, the real-file part is skipped");
        return Ok(());
    }
    let (p1, p2) = (fake_player(1), fake_player(2));
    let (r1, r2) = (follow_recovery()?, inspect_recovery()?);
    state::with_spectators(|s| {
        s.recoveries.insert(p1, r1.clone());
        s.recoveries.insert(p2, r2.clone());
    });
    let outcome = real_file_roundtrip(p1, p2, &r1, &r2);
    // Whatever happened: leave no trace in memory or on disk.
    state::with_spectators(|s| {
        s.recoveries.clear();
        s.active.clear();
        s.restoring.clear();
    });
    storage::save_spectators().map_err(|e| format!("cleanup save: {e}"))?;
    outcome
}

fn real_file_roundtrip(
    p1: PlayerId,
    p2: PlayerId,
    r1: &SpectatorRecovery,
    r2: &SpectatorRecovery,
) -> Result<(), String> {
    storage::save_spectators().map_err(|e| format!("save: {e}"))?;
    state::with_spectators(|s| s.recoveries.clear());
    storage::load_spectators("world|minecraft:overworld");
    let (g1, g2) = state::with_spectators(|s| (s.recoveries.get(&p1).cloned(), s.recoveries.get(&p2).cloned()))
        .ok_or("state is not initialized")?;
    if g1.as_ref() != Some(r1) || g2.as_ref() != Some(r2) {
        return Err("save + load did not bring the recoveries back".into());
    }
    if state::with_spectators(|s| !s.active.is_empty()).unwrap_or(true) {
        return Err("a loaded recovery must not be active".into());
    }
    if !spectator::has_recovery(p1) || !spectator::shift_returns(p1) || spectator::shift_returns(p2) {
        return Err("has_recovery / shift_returns disagree with the recoveries".into());
    }
    Ok(())
}

/// `spectator_hooks`: `prepare_attachment` remaps the recovery of a source jar onto the combined
/// jar (relative position + offset x scale), `deleted` turns it into a plain fallback with no
/// jar and no carrier, and neither touches an offline player. Only runs while no live recovery
/// exists (it persists through the real file, which the check leaves empty).
pub async fn check_hooks(server: &Server) -> Result<(), String> {
    use wiaj_core::assembly::JarAssembly;
    let live = state::with_spectators(|s| !s.recoveries.is_empty() || !s.active.is_empty() || !s.restoring.is_empty())
        .unwrap_or(true);
    if live {
        tracing::info!("SELFTEST INFO spectator_hooks: live spectators exist, the check is skipped");
        return Ok(());
    }
    let world = server
        .get_all_worlds()
        .into_iter()
        .next()
        .map(|w| crate::worlds::key_of(&w))
        .ok_or("the server has no world")?;
    let asm = JarAssembly::single();
    let source = crate::selftest_transfer::record(JarId::from_u128(0x5e1f_7e57_0000_0000_0000_0000_0000_0b01), 7001, None, &asm, false, &world)?;
    let combined = crate::selftest_transfer::record(JarId::from_u128(0x5e1f_7e57_0000_0000_0000_0000_0000_0b02), 7002, None, &asm, true, &world)?;
    let ghost = fake_player(11);
    let recovery = SpectatorRecovery::new(
        Kind::FollowCarrier,
        Some(source.id()),
        Some(fake_player(12)),
        GameMode::Survival,
        1.5,
        2.5,
        3.5,
        10.0,
        20.0,
        "world|minecraft:overworld",
        0.0,
        64.0,
        0.0,
    )
    .map_err(|e| e.to_string())?;
    state::with_spectators(|s| {
        s.recoveries.insert(ghost, recovery);
    });
    let outcome : Result<(), String> = async {
        spectator::prepare_attachment(server, &source, &combined, [2, 0, -1]).await;
        let remapped = state::with_spectators(|s| s.recoveries.get(&ghost).cloned())
            .flatten()
            .ok_or("the recovery vanished")?;
        let scale = f64::from(source.scale());
        if remapped.jar_id() != Some(combined.id())
            || remapped.carrier_id() != Some(fake_player(12))
            || remapped.relative_x() != 1.5 + 2.0 * scale
            || remapped.relative_y() != 2.5
            || remapped.relative_z() != 3.5 - scale
        {
            return Err(format!("remap is wrong: {remapped:?}"));
        }
        spectator::deleted(server, &combined).await;
        let fallback = state::with_spectators(|s| s.recoveries.get(&ghost).cloned())
            .flatten()
            .ok_or("the recovery vanished after delete")?;
        if fallback.jar_id().is_some() || fallback.carrier_id().is_some() {
            return Err(format!("delete left a jar or a carrier: {fallback:?}"));
        }
        // The player is offline: the recovery is applied when they join, never lost.
        if spectator::restore_player(server, ghost).await || !spectator::has_recovery(ghost) {
            return Err("an offline player's recovery was consumed".into());
        }
        Ok(())
    }
    .await;
    state::with_spectators(|s| {
        s.recoveries.clear();
    });
    storage::save_spectators().map_err(|e| format!("cleanup save: {e}"))?;
    outcome
}

/// `spectator_idle`: with nobody spectating the tick phase makes zero host calls (it returns after
/// one `is_empty` check), and a restore of a player that is not online changes nothing (the
/// recovery stays, so it can be applied when the player joins; the restore is idempotent).
pub async fn check_idle(server: &Server) -> Result<(), String> {
    let busy = state::with_spectators(|s| !s.recoveries.is_empty() || !s.active.is_empty() || !s.restoring.is_empty())
        .unwrap_or(true);
    if busy {
        tracing::info!("SELFTEST INFO spectator_idle: live spectators exist, the idle assertion is skipped");
        return Ok(());
    }
    let calls_before = state::with_spectators(|s| s.host_calls).unwrap_or(0);
    let started = Instant::now();
    const ROUNDS: u32 = 200;
    for _ in 0..ROUNDS {
        let mut budget = Budget::new(Instant::now() + Duration::from_millis(5), u32::MAX);
        spectator::tick(server, &mut budget).await;
    }
    let per_call_ns = started.elapsed().as_nanos() / u128::from(ROUNDS);
    let calls_after = state::with_spectators(|s| s.host_calls).unwrap_or(0);
    if calls_after != calls_before {
        return Err(format!("the idle tick counted host calls: {calls_before} -> {calls_after}"));
    }
    if per_call_ns > 50_000 {
        return Err(format!("the idle tick took {per_call_ns} ns per call"));
    }

    // A recovery whose player is offline: restore is a no-op and idempotent.
    let ghost = fake_player(7);
    let recovery = follow_recovery()?;
    state::with_spectators(|s| {
        s.recoveries.insert(ghost, recovery);
    });
    let first = spectator::restore_player(server, ghost).await;
    let second = spectator::restore_player(server, ghost).await;
    let kept = spectator::has_recovery(ghost);
    state::with_spectators(|s| {
        s.recoveries.remove(&ghost);
    });
    if first || second || !kept {
        return Err(format!("restore of an offline player: {first} {second} kept={kept}"));
    }
    tracing::info!("SELFTEST INFO spectator_idle: {per_call_ns} ns per idle tick, no host call");
    Ok(())
}
