//! Pure decisions of the spectator service (spec03 Part C): carrier choice, relative positions,
//! the per-tick gate (§C.5), camera classification, the retry cadence and the return message
//! (§C.13). The plugin glue (`src/spectator.rs`) only performs the host calls these decide.
//!
//! Java: `SpectatorService` (`SpectatorService.java`).

use crate::ids::PlayerId;
use crate::spectator_recovery::Kind;

/// Ticks of the validation grace of an `INSPECT_JAR` session (`validationAfter = tick + 3`,
/// spec03 §C.4 step 6): no bounds check while the entry teleport settles.
pub const INSPECT_GRACE_TICKS: u64 = 3;

/// A failed restore is retried every tick this many times, then every [`RETRY_SLOW_TICKS`]
/// (Java retried every tick forever; the cadence keeps a persistent failure cheap).
pub const RETRY_FAST_ATTEMPTS: u32 = 10;
/// Retry period after the fast attempts.
pub const RETRY_SLOW_TICKS: u64 = 20;

/// `findCarrier(jarId, spectatorId)` (spec03 §C.3 step 2): among the online players **other than
/// the spectator** that hold the jar, the one with the lexicographically smallest UUID string.
#[must_use]
pub fn pick_carrier(
    spectator: PlayerId,
    holders: impl IntoIterator<Item = PlayerId>,
) -> Option<PlayerId> {
    holders
        .into_iter()
        .filter(|p| *p != spectator)
        .min_by(|a, b| a.cmp_by_string(b))
}

/// Body position minus the cell's min corner (the `relativeX/Y/Z` of a `FOLLOW_CARRIER`
/// recovery, spec03 §C.1).
#[must_use]
pub fn relative_to_cell(pos: [f64; 3], cell_min: [i32; 3]) -> [f64; 3] {
    [
        pos[0] - f64::from(cell_min[0]),
        pos[1] - f64::from(cell_min[1]),
        pos[2] - f64::from(cell_min[2]),
    ]
}

/// Inverse of [`relative_to_cell`] (`cell.min + relative`, spec03 §C.13 step 2).
#[must_use]
pub fn cell_to_absolute(relative: [f64; 3], cell_min: [i32; 3]) -> [f64; 3] {
    [
        f64::from(cell_min[0]) + relative[0],
        f64::from(cell_min[1]) + relative[1],
        f64::from(cell_min[2]) + relative[2],
    ]
}

/// What the tick does with one active spectator (spec03 §C.5 steps 3-5).
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum TickGate {
    /// The jar is gone or placed: restore (step 3).
    Restore,
    /// `INSPECT_JAR` inside the grace window: only force spectator mode (step 4).
    InspectGrace,
    /// `INSPECT_JAR` after the grace window: restore when outside the assembly bounds (step 5).
    InspectBounds,
    /// `FOLLOW_CARRIER`: carrier checks and camera (steps 6-10).
    Follow,
}

/// The gate of one active spectator at `tick`. `jar_usable` = the jar record exists and is not
/// placed; `validation_after` = the stored grace limit of an inspect session.
#[must_use]
pub fn tick_gate(kind: Kind, jar_usable: bool, tick: u64, validation_after: Option<u64>) -> TickGate {
    if !jar_usable {
        return TickGate::Restore;
    }
    match kind {
        Kind::InspectJar if tick < validation_after.unwrap_or(0) => TickGate::InspectGrace,
        Kind::InspectJar => TickGate::InspectBounds,
        Kind::FollowCarrier => TickGate::Follow,
    }
}

/// Where a `FOLLOW_CARRIER` spectator's camera points.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum CameraState {
    /// Not attached to anything (the host reset it, or it was never latched): `current == null`.
    Own,
    /// Attached to the followed carrier.
    Carrier,
    /// Attached to another entity (the spectator clicked someone else).
    Foreign,
}

/// Classifies the camera entity id of a spectator (spec03 §C.5 steps 8-9).
#[must_use]
pub fn classify_camera(camera_id: u32, own_id: u32, carrier_id: u32) -> CameraState {
    if camera_id == carrier_id {
        CameraState::Carrier
    } else if camera_id == own_id {
        CameraState::Own
    } else {
        CameraState::Foreign
    }
}

/// Whether a pending restore that already failed `attempts` times is due at `now` (it was last
/// tried at `last`).
#[must_use]
pub fn retry_due(attempts: u32, last: u64, now: u64) -> bool {
    if attempts < RETRY_FAST_ATTEMPTS {
        now > last
    } else {
        now.saturating_sub(last) >= RETRY_SLOW_TICKS
    }
}

/// The chat line after a successful restore (spec03 §C.13 step 9).
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum ReturnMessage {
    /// `§cThat jar no longer exists. You were moved to a safe location.`
    JarGone,
    /// `§aYou returned inside the jar.`
    ReturnedInside,
    /// `§aYou returned to your body.`
    ReturnedToBody,
}

/// Which message follows a restore of `kind` whose jar `jar_present`.
#[must_use]
pub fn return_message(kind: Kind, jar_present: bool) -> ReturnMessage {
    match (kind, jar_present) {
        (Kind::FollowCarrier, false) => ReturnMessage::JarGone,
        (Kind::FollowCarrier, true) => ReturnMessage::ReturnedInside,
        (Kind::InspectJar, _) => ReturnMessage::ReturnedToBody,
    }
}

/// Whether the restore destination is inside the jar (`jar != null` and `FOLLOW_CARRIER`,
/// spec03 §C.13 step 2); otherwise it is the saved fallback / body position.
#[must_use]
pub fn restores_inside_jar(kind: Kind, jar_present: bool) -> bool {
    jar_present && kind == Kind::FollowCarrier
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pid(n: u128) -> PlayerId {
        PlayerId::from_u128(n)
    }

    #[test]
    fn carrier_is_the_smallest_uuid_string_other_than_the_spectator() {
        let spectator = pid(1);
        let picked = pick_carrier(spectator, [pid(30), spectator, pid(20), pid(25)]);
        assert_eq!(picked, Some(pid(20)));
        // The string order equals the numeric order of the canonical lower-case hex.
        let a = PlayerId::parse("00000000-0000-0000-0000-00000000000a").unwrap();
        let b = PlayerId::parse("ffffffff-0000-0000-0000-000000000000").unwrap();
        assert_eq!(pick_carrier(pid(99), [b, a]), Some(a));
    }

    #[test]
    fn carrier_needs_a_player_besides_the_spectator() {
        let spectator = pid(1);
        assert_eq!(pick_carrier(spectator, [spectator]), None);
        assert_eq!(pick_carrier(spectator, std::iter::empty()), None);
    }

    #[test]
    fn relative_positions_round_trip() {
        let cell = [-1000, 64, 2048];
        let pos = [-990.5, 70.25, 2050.0];
        let rel = relative_to_cell(pos, cell);
        assert_eq!(rel, [9.5, 6.25, 2.0]);
        assert_eq!(cell_to_absolute(rel, cell), pos);
    }

    #[test]
    fn gate_follows_the_java_step_order() {
        // Step 3 first: a missing or placed jar restores every kind, even inside the grace window.
        assert_eq!(tick_gate(Kind::InspectJar, false, 5, Some(100)), TickGate::Restore);
        assert_eq!(tick_gate(Kind::FollowCarrier, false, 5, None), TickGate::Restore);
        // Step 4: grace window `tick < validationAfter`.
        assert_eq!(tick_gate(Kind::InspectJar, true, 9, Some(10)), TickGate::InspectGrace);
        assert_eq!(tick_gate(Kind::InspectJar, true, 10, Some(10)), TickGate::InspectBounds);
        // A missing validation entry means no grace (`getOrDefault(.., 0L)`).
        assert_eq!(tick_gate(Kind::InspectJar, true, 0, None), TickGate::InspectBounds);
        assert_eq!(tick_gate(Kind::FollowCarrier, true, 0, Some(1000)), TickGate::Follow);
    }

    #[test]
    fn camera_classification() {
        assert_eq!(classify_camera(7, 3, 7), CameraState::Carrier);
        assert_eq!(classify_camera(3, 3, 7), CameraState::Own);
        assert_eq!(classify_camera(11, 3, 7), CameraState::Foreign);
    }

    #[test]
    fn retry_cadence_is_fast_then_slow() {
        assert!(!retry_due(0, 10, 10));
        assert!(retry_due(0, 10, 11));
        assert!(retry_due(RETRY_FAST_ATTEMPTS - 1, 10, 11));
        assert!(!retry_due(RETRY_FAST_ATTEMPTS, 10, 11));
        assert!(!retry_due(RETRY_FAST_ATTEMPTS, 10, 10 + RETRY_SLOW_TICKS - 1));
        assert!(retry_due(RETRY_FAST_ATTEMPTS, 10, 10 + RETRY_SLOW_TICKS));
    }

    #[test]
    fn return_messages_follow_spec_c13() {
        assert_eq!(return_message(Kind::FollowCarrier, false), ReturnMessage::JarGone);
        assert_eq!(return_message(Kind::FollowCarrier, true), ReturnMessage::ReturnedInside);
        assert_eq!(return_message(Kind::InspectJar, true), ReturnMessage::ReturnedToBody);
        assert_eq!(return_message(Kind::InspectJar, false), ReturnMessage::ReturnedToBody);
        assert!(restores_inside_jar(Kind::FollowCarrier, true));
        assert!(!restores_inside_jar(Kind::FollowCarrier, false));
        assert!(!restores_inside_jar(Kind::InspectJar, true));
    }
}
