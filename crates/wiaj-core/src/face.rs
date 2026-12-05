//! Cardinal block faces (Bukkit `BlockFace` axis-aligned subset).

use serde::{Deserialize, Serialize};
use std::fmt;

/// Axis-aligned block face.
///
/// Java: `org.bukkit.block.BlockFace` (cardinal 6-face subset).
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum Face {
    /// Negative Z (`0, 0, -1`).
    North,
    /// Positive Z (`0, 0, +1`).
    South,
    /// Positive X (`+1, 0, 0`).
    East,
    /// Negative X (`-1, 0, 0`).
    West,
    /// Positive Y (`0, +1, 0`).
    Up,
    /// Negative Y (`0, -1, 0`).
    Down,
}

impl Face {
    /// All six axis-aligned faces in Bukkit declaration order (`NORTH`, `EAST`, `SOUTH`, `WEST`, `UP`, `DOWN`).
    ///
    /// Java: `org.bukkit.block.BlockFace` enum declaration order.
    pub const ALL: [Self; 6] = [
        Self::North,
        Self::East,
        Self::South,
        Self::West,
        Self::Up,
        Self::Down,
    ];

    /// The four horizontal faces in Bukkit declaration order (`NORTH`, `EAST`, `SOUTH`, `WEST`).
    ///
    /// Java: `org.bukkit.block.BlockFace` horizontal subset.
    pub const HORIZONTAL: [Self; 4] = [Self::North, Self::East, Self::South, Self::West];

    /// X component of the face unit vector.
    ///
    /// Java: `BlockFace.getModX`.
    #[must_use]
    pub const fn mod_x(self) -> i32 {
        match self {
            Self::East => 1,
            Self::West => -1,
            Self::North | Self::South | Self::Up | Self::Down => 0,
        }
    }

    /// Y component of the face unit vector.
    ///
    /// Java: `BlockFace.getModY`.
    #[must_use]
    pub const fn mod_y(self) -> i32 {
        match self {
            Self::Up => 1,
            Self::Down => -1,
            Self::North | Self::South | Self::East | Self::West => 0,
        }
    }

    /// Z component of the face unit vector.
    ///
    /// Java: `BlockFace.getModZ`.
    #[must_use]
    pub const fn mod_z(self) -> i32 {
        match self {
            Self::South => 1,
            Self::North => -1,
            Self::East | Self::West | Self::Up | Self::Down => 0,
        }
    }

    /// Opposite cardinal face.
    ///
    /// Java: `BlockFace.getOppositeFace`.
    #[must_use]
    pub const fn opposite(self) -> Self {
        match self {
            Self::North => Self::South,
            Self::South => Self::North,
            Self::East => Self::West,
            Self::West => Self::East,
            Self::Up => Self::Down,
            Self::Down => Self::Up,
        }
    }

    /// Whether this face is horizontal (`NORTH`, `SOUTH`, `EAST`, or `WEST`).
    ///
    /// Java: `JarRecord.horizontal` / `PortalAttachmentGeometry.horizontal`.
    #[must_use]
    pub const fn is_horizontal(self) -> bool {
        matches!(self, Self::North | Self::South | Self::East | Self::West)
    }

    /// Parses a face name case-insensitively (`"NORTH"`, `"south"`, etc.).
    ///
    /// Java: `BlockFace.valueOf` (case-insensitive extension).
    #[must_use]
    pub fn from_name(name: &str) -> Option<Self> {
        if name.eq_ignore_ascii_case("NORTH") {
            Some(Self::North)
        } else if name.eq_ignore_ascii_case("SOUTH") {
            Some(Self::South)
        } else if name.eq_ignore_ascii_case("EAST") {
            Some(Self::East)
        } else if name.eq_ignore_ascii_case("WEST") {
            Some(Self::West)
        } else if name.eq_ignore_ascii_case("UP") {
            Some(Self::Up)
        } else if name.eq_ignore_ascii_case("DOWN") {
            Some(Self::Down)
        } else {
            None
        }
    }

    /// Canonical uppercase Bukkit enum name (`"NORTH"`, `"SOUTH"`, `"EAST"`, `"WEST"`, `"UP"`, `"DOWN"`).
    ///
    /// Java: `BlockFace.name`.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::North => "NORTH",
            Self::South => "SOUTH",
            Self::East => "EAST",
            Self::West => "WEST",
            Self::Up => "UP",
            Self::Down => "DOWN",
        }
    }

    /// Horizontal facing direction from a Minecraft player yaw in degrees.
    ///
    /// Normalizes yaw to `[0, 360)` and rounds to the nearest 90-degree quadrant:
    /// `315..45 -> SOUTH`, `45..135 -> WEST`, `135..225 -> NORTH`, `225..315 -> EAST`
    /// (`((yaw / 90.0).round() as i32) & 3` where `0 = SOUTH`, `1 = WEST`, `2 = NORTH`, `3 = EAST`).
    ///
    /// Java: `Player.getFacing`.
    #[must_use]
    pub fn from_yaw(yaw: f32) -> Self {
        if !yaw.is_finite() {
            return Self::South;
        }
        let normalized = yaw.rem_euclid(360.0);
        // normalized is in [0.0, 360.0], so (normalized / 90.0).round() is in [0.0, 4.0].
        let quadrant = ((normalized / 90.0).round() as i32) & 3;
        match quadrant {
            1 => Self::West,
            2 => Self::North,
            3 => Self::East,
            _ => Self::South,
        }
    }
}

impl fmt::Display for Face {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.name())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vectors_and_opposites_match_bukkit() {
        assert_eq!((Face::North.mod_x(), Face::North.mod_y(), Face::North.mod_z()), (0, 0, -1));
        assert_eq!((Face::South.mod_x(), Face::South.mod_y(), Face::South.mod_z()), (0, 0, 1));
        assert_eq!((Face::East.mod_x(), Face::East.mod_y(), Face::East.mod_z()), (1, 0, 0));
        assert_eq!((Face::West.mod_x(), Face::West.mod_y(), Face::West.mod_z()), (-1, 0, 0));
        assert_eq!((Face::Up.mod_x(), Face::Up.mod_y(), Face::Up.mod_z()), (0, 1, 0));
        assert_eq!((Face::Down.mod_x(), Face::Down.mod_y(), Face::Down.mod_z()), (0, -1, 0));

        for face in Face::ALL {
            assert_eq!(face.opposite().opposite(), face);
            assert_eq!(face.mod_x() + face.opposite().mod_x(), 0);
            assert_eq!(face.mod_y() + face.opposite().mod_y(), 0);
            assert_eq!(face.mod_z() + face.opposite().mod_z(), 0);
        }
        assert_eq!(Face::HORIZONTAL, [Face::North, Face::East, Face::South, Face::West]);
        assert!(Face::North.is_horizontal());
        assert!(Face::South.is_horizontal());
        assert!(Face::East.is_horizontal());
        assert!(Face::West.is_horizontal());
        assert!(!Face::Up.is_horizontal());
        assert!(!Face::Down.is_horizontal());
    }

    #[test]
    fn from_name_and_serde_round_trip() {
        for face in Face::ALL {
            assert_eq!(Face::from_name(face.name()), Some(face));
            assert_eq!(Face::from_name(&face.name().to_lowercase()), Some(face));
            let json = serde_json::to_string(&face).unwrap();
            assert_eq!(json, format!("\"{}\"", face.name()));
            let parsed: Face = serde_json::from_str(&json).unwrap();
            assert_eq!(parsed, face);
        }
        assert_eq!(Face::from_name("SELF"), None);
        assert_eq!(Face::from_name("NORTH_EAST"), None);
    }

    #[test]
    fn from_yaw_covers_quadrants_boundaries_negatives_and_360() {
        // Cardinal centers
        assert_eq!(Face::from_yaw(0.0), Face::South);
        assert_eq!(Face::from_yaw(90.0), Face::West);
        assert_eq!(Face::from_yaw(180.0), Face::North);
        assert_eq!(Face::from_yaw(270.0), Face::East);
        assert_eq!(Face::from_yaw(360.0), Face::South);

        // Interior of each quadrant
        assert_eq!(Face::from_yaw(20.0), Face::South);
        assert_eq!(Face::from_yaw(340.0), Face::South);
        assert_eq!(Face::from_yaw(60.0), Face::West);
        assert_eq!(Face::from_yaw(120.0), Face::West);
        assert_eq!(Face::from_yaw(150.0), Face::North);
        assert_eq!(Face::from_yaw(210.0), Face::North);
        assert_eq!(Face::from_yaw(240.0), Face::East);
        assert_eq!(Face::from_yaw(300.0), Face::East);

        // Exact boundaries: ((yaw / 90.0).round() as i32) & 3
        assert_eq!(Face::from_yaw(45.0), Face::West);
        assert_eq!(Face::from_yaw(135.0), Face::North);
        assert_eq!(Face::from_yaw(225.0), Face::East);
        assert_eq!(Face::from_yaw(315.0), Face::South);

        // Negative yaws and multi-turn yaws
        assert_eq!(Face::from_yaw(-45.0), Face::South);
        assert_eq!(Face::from_yaw(-90.0), Face::East);
        assert_eq!(Face::from_yaw(-180.0), Face::North);
        assert_eq!(Face::from_yaw(-270.0), Face::West);
        assert_eq!(Face::from_yaw(-360.0), Face::South);
        assert_eq!(Face::from_yaw(720.0 + 90.0), Face::West);
        assert_eq!(Face::from_yaw(-720.0 - 90.0), Face::East);

        // Non-finite fallback
        assert_eq!(Face::from_yaw(f32::NAN), Face::South);
        assert_eq!(Face::from_yaw(f32::INFINITY), Face::South);
    }
}
