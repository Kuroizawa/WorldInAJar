//! Persisted spectator-mode recovery state for carried-jar following and jar inspection.
//!
//! Java: `SpectatorRecovery`, `org.bukkit.GameMode`.

use crate::error::CoreError;
use crate::ids::{JarId, PlayerId};
use serde::{Deserialize, Serialize};

/// Minecraft player game mode.
///
/// Java: `org.bukkit.GameMode`.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum GameMode {
    /// Survival mode.
    Survival,
    /// Creative mode.
    Creative,
    /// Adventure mode.
    Adventure,
    /// Spectator mode.
    Spectator,
}

/// Kind of plugin-driven spectator session.
///
/// Java: `SpectatorRecovery.Kind`.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum Kind {
    /// Player was shrunk into a carried jar and follows its carrier.
    FollowCarrier,
    /// Player is temporarily inspecting a jar from an outside body position.
    InspectJar,
}

/// Validated state needed to restore a player after a plugin-driven spectator session.
///
/// Java: `SpectatorRecovery`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SpectatorRecovery {
    kind: Kind,
    jar_id: Option<JarId>,
    carrier_id: Option<PlayerId>,
    game_mode: GameMode,
    relative_x: f64,
    relative_y: f64,
    relative_z: f64,
    yaw: f32,
    pitch: f32,
    fallback_world: String,
    fallback_x: f64,
    fallback_y: f64,
    fallback_z: f64,
}

impl SpectatorRecovery {
    /// Constructs and validates a spectator recovery record.
    ///
    /// Java: `new SpectatorRecovery(...)`.
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        kind: Kind,
        jar_id: Option<JarId>,
        carrier_id: Option<PlayerId>,
        game_mode: GameMode,
        relative_x: f64,
        relative_y: f64,
        relative_z: f64,
        yaw: f32,
        pitch: f32,
        fallback_world: impl Into<String>,
        fallback_x: f64,
        fallback_y: f64,
        fallback_z: f64,
    ) -> Result<Self, CoreError> {
        let finite = relative_x.is_finite()
            && relative_y.is_finite()
            && relative_z.is_finite()
            && f64::from(yaw).is_finite()
            && f64::from(pitch).is_finite()
            && fallback_x.is_finite()
            && fallback_y.is_finite()
            && fallback_z.is_finite();
        if game_mode == GameMode::Spectator || (jar_id.is_some() && carrier_id.is_none()) || !finite
        {
            return Err(CoreError::InvalidArgument(
                "Invalid spectator recovery data".to_owned(),
            ));
        }
        Ok(Self {
            kind,
            jar_id,
            carrier_id,
            game_mode,
            relative_x,
            relative_y,
            relative_z,
            yaw,
            pitch,
            fallback_world: fallback_world.into(),
            fallback_x,
            fallback_y,
            fallback_z,
        })
    }

    /// Spectator session kind.
    ///
    /// Java: `SpectatorRecovery.kind`.
    #[must_use]
    pub const fn kind(&self) -> Kind {
        self.kind
    }

    /// Associated jar id, or `None` once the jar is gone.
    ///
    /// Java: `SpectatorRecovery.jarId`.
    #[must_use]
    pub const fn jar_id(&self) -> Option<JarId> {
        self.jar_id
    }

    /// Carrier player id (required whenever `jar_id` is `Some`).
    ///
    /// Java: `SpectatorRecovery.carrierId`.
    #[must_use]
    pub const fn carrier_id(&self) -> Option<PlayerId> {
        self.carrier_id
    }

    /// Game mode to restore (never [`GameMode::Spectator`]).
    ///
    /// Java: `SpectatorRecovery.gameMode`.
    #[must_use]
    pub const fn game_mode(&self) -> GameMode {
        self.game_mode
    }

    /// X position relative to the jar's interior origin.
    ///
    /// Java: `SpectatorRecovery.relativeX`.
    #[must_use]
    pub const fn relative_x(&self) -> f64 {
        self.relative_x
    }

    /// Y position relative to the jar's interior origin.
    ///
    /// Java: `SpectatorRecovery.relativeY`.
    #[must_use]
    pub const fn relative_y(&self) -> f64 {
        self.relative_y
    }

    /// Z position relative to the jar's interior origin.
    ///
    /// Java: `SpectatorRecovery.relativeZ`.
    #[must_use]
    pub const fn relative_z(&self) -> f64 {
        self.relative_z
    }

    /// Saved view yaw in degrees.
    ///
    /// Java: `SpectatorRecovery.yaw`.
    #[must_use]
    pub const fn yaw(&self) -> f32 {
        self.yaw
    }

    /// Saved view pitch in degrees.
    ///
    /// Java: `SpectatorRecovery.pitch`.
    #[must_use]
    pub const fn pitch(&self) -> f32 {
        self.pitch
    }

    /// World name of the fallback location.
    ///
    /// Java: `SpectatorRecovery.fallbackWorld`.
    #[must_use]
    pub fn fallback_world(&self) -> &str {
        &self.fallback_world
    }

    /// Fallback X coordinate.
    ///
    /// Java: `SpectatorRecovery.fallbackX`.
    #[must_use]
    pub const fn fallback_x(&self) -> f64 {
        self.fallback_x
    }

    /// Fallback Y coordinate.
    ///
    /// Java: `SpectatorRecovery.fallbackY`.
    #[must_use]
    pub const fn fallback_y(&self) -> f64 {
        self.fallback_y
    }

    /// Fallback Z coordinate.
    ///
    /// Java: `SpectatorRecovery.fallbackZ`.
    #[must_use]
    pub const fn fallback_z(&self) -> f64 {
        self.fallback_z
    }

    /// Remaps the recovery record when its jar is merged into or re-homed as `target_jar_id`.
    ///
    /// Only [`Kind::FollowCarrier`] updates relative coordinates and fallback location;
    /// [`Kind::InspectJar`] keeps its original relative and outside body coordinates.
    ///
    /// Java: `SpectatorRecovery.remap`.
    #[allow(clippy::too_many_arguments)]
    pub fn remap(
        &self,
        target_jar_id: Option<JarId>,
        offset_x: i32,
        offset_y: i32,
        offset_z: i32,
        scale: i32,
        world: impl Into<String>,
        x: f64,
        y: f64,
        z: f64,
    ) -> Result<Self, CoreError> {
        let is_follow = self.kind == Kind::FollowCarrier;
        Self::new(
            self.kind,
            target_jar_id,
            self.carrier_id,
            self.game_mode,
            if is_follow {
                self.relative_x + f64::from(offset_x.wrapping_mul(scale))
            } else {
                self.relative_x
            },
            if is_follow {
                self.relative_y + f64::from(offset_y.wrapping_mul(scale))
            } else {
                self.relative_y
            },
            if is_follow {
                self.relative_z + f64::from(offset_z.wrapping_mul(scale))
            } else {
                self.relative_z
            },
            self.yaw,
            self.pitch,
            if is_follow {
                world.into()
            } else {
                self.fallback_world.clone()
            },
            if is_follow { x } else { self.fallback_x },
            if is_follow { y } else { self.fallback_y },
            if is_follow { z } else { self.fallback_z },
        )
    }

    /// Converts the recovery record to a fallback-only state when its jar is deleted.
    ///
    /// Replaces the fallback location only for [`Kind::FollowCarrier`]; [`Kind::InspectJar`]
    /// retains the player's outside body position.
    ///
    /// Java: `SpectatorRecovery.fallback`.
    pub fn fallback(
        &self,
        world: impl Into<String>,
        x: f64,
        y: f64,
        z: f64,
    ) -> Result<Self, CoreError> {
        let is_follow = self.kind == Kind::FollowCarrier;
        Self::new(
            self.kind,
            None,
            None,
            self.game_mode,
            0.0,
            0.0,
            0.0,
            self.yaw,
            self.pitch,
            if is_follow {
                world.into()
            } else {
                self.fallback_world.clone()
            },
            if is_follow { x } else { self.fallback_x },
            if is_follow { y } else { self.fallback_y },
            if is_follow { z } else { self.fallback_z },
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn jid(n: u128) -> JarId {
        JarId::from_u128(n)
    }

    fn pid(n: u128) -> PlayerId {
        PlayerId::from_u128(n)
    }

    fn recovery(jar_id: JarId) -> SpectatorRecovery {
        SpectatorRecovery::new(
            Kind::FollowCarrier,
            Some(jar_id),
            Some(pid(100)),
            GameMode::Adventure,
            12.25,
            20.5,
            6.75,
            40.0,
            -10.0,
            "outside",
            0.5,
            65.0,
            0.5,
        )
        .unwrap()
    }

    // Ported from SpectatorRecoveryTest.java:13-26
    #[test]
    fn remap_preserves_position_within_an_attached_jar() {
        let source = jid(1);
        let target = jid(2);
        let rec = recovery(source);

        let remapped = rec
            .remap(Some(target), 2, 1, -3, 32, "world", 10.5, 65.0, 10.5)
            .unwrap();

        assert_eq!(remapped.jar_id(), Some(target));
        assert_eq!(remapped.relative_x(), 76.25);
        assert_eq!(remapped.relative_y(), 52.5);
        assert_eq!(remapped.relative_z(), -89.25);
        assert_eq!(remapped.game_mode(), GameMode::Adventure);
    }

    // Ported from SpectatorRecoveryTest.java:28-38
    #[test]
    fn deletion_converts_recovery_to_an_exterior_fallback() {
        let fb = recovery(jid(1))
            .fallback("outside", 4.5, 70.0, -8.5)
            .unwrap();

        assert_eq!(fb.jar_id(), None);
        assert_eq!(fb.carrier_id(), None);
        assert_eq!(fb.fallback_world(), "outside");
        assert_eq!(fb.fallback_x(), 4.5);
        assert_eq!(fb.fallback_y(), 70.0);
        assert_eq!(fb.fallback_z(), -8.5);
    }

    // Ported from SpectatorRecoveryTest.java:40-45
    #[test]
    fn non_finite_locations_are_rejected() {
        let err = SpectatorRecovery::new(
            Kind::FollowCarrier,
            Some(jid(1)),
            Some(pid(1)),
            GameMode::Survival,
            f64::NAN,
            1.0,
            1.0,
            0.0,
            0.0,
            "world",
            0.0,
            64.0,
            0.0,
        )
        .unwrap_err();
        assert_eq!(
            err,
            CoreError::InvalidArgument("Invalid spectator recovery data".to_owned())
        );
    }

    // Ported from SpectatorRecoveryTest.java:47-56
    #[test]
    fn jar_recovery_requires_a_non_spectator_mode_and_carrier() {
        let err1 = SpectatorRecovery::new(
            Kind::FollowCarrier,
            Some(jid(1)),
            None,
            GameMode::Survival,
            1.0,
            1.0,
            1.0,
            0.0,
            0.0,
            "world",
            0.0,
            64.0,
            0.0,
        )
        .unwrap_err();
        assert_eq!(
            err1,
            CoreError::InvalidArgument("Invalid spectator recovery data".to_owned())
        );

        let err2 = SpectatorRecovery::new(
            Kind::FollowCarrier,
            Some(jid(1)),
            Some(pid(1)),
            GameMode::Spectator,
            1.0,
            1.0,
            1.0,
            0.0,
            0.0,
            "world",
            0.0,
            64.0,
            0.0,
        )
        .unwrap_err();
        assert_eq!(
            err2,
            CoreError::InvalidArgument("Invalid spectator recovery data".to_owned())
        );
    }

    // Ported from SpectatorRecoveryTest.java:58-71
    #[test]
    fn inspection_keeps_its_outside_body_when_jar_changes_or_is_deleted() {
        let rec = SpectatorRecovery::new(
            Kind::InspectJar,
            Some(jid(1)),
            Some(pid(1)),
            GameMode::Creative,
            0.0,
            0.0,
            0.0,
            25.0,
            5.0,
            "body-world",
            4.5,
            70.0,
            -8.5,
        )
        .unwrap();

        let remapped = rec
            .remap(Some(jid(2)), 2, 1, -3, 32, "jar-world", 100.0, 80.0, 100.0)
            .unwrap();
        let deleted = remapped.fallback("jar-world", 101.0, 81.0, 101.0).unwrap();

        assert_eq!(deleted.fallback_world(), "body-world");
        assert_eq!(deleted.fallback_x(), 4.5);
        assert_eq!(deleted.fallback_y(), 70.0);
        assert_eq!(deleted.fallback_z(), -8.5);
    }

    // Spec §17 #37: InspectJar remap leaves relative position and fallback untouched and keeps carrierId
    #[test]
    fn quirk_spectator_recovery_inspect_jar_keeps_body_and_relative() {
        let carrier = pid(42);
        let rec = SpectatorRecovery::new(
            Kind::InspectJar,
            Some(jid(1)),
            Some(carrier),
            GameMode::Survival,
            3.5,
            4.5,
            5.5,
            10.0,
            -5.0,
            "body-world",
            1.0,
            64.0,
            2.0,
        )
        .unwrap();
        let remapped = rec
            .remap(Some(jid(9)), 5, 5, 5, 32, "other", 99.0, 99.0, 99.0)
            .unwrap();
        assert_eq!(remapped.jar_id(), Some(jid(9)));
        assert_eq!(remapped.carrier_id(), Some(carrier));
        assert_eq!(
            (
                remapped.relative_x(),
                remapped.relative_y(),
                remapped.relative_z()
            ),
            (3.5, 4.5, 5.5)
        );
        assert_eq!(remapped.fallback_world(), "body-world");
    }
}
