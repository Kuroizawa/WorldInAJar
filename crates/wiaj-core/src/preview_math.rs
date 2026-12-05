//! Affine coordinate mapping for protocol entity previews.
//!
//! Java: `ProtocolPreviewMath`.

/// Pure coordinate-mapping math for scaled entity previews.
///
/// Java: `ProtocolPreviewMath`.
pub struct ProtocolPreviewMath;

impl ProtocolPreviewMath {
    /// Maps a single coordinate from source space to target space around their respective origins.
    ///
    /// Java: `ProtocolPreviewMath.mapCoordinate`.
    #[must_use]
    pub fn map_coordinate(
        value: f64,
        source_origin: f64,
        target_origin: f64,
        scale: f64,
    ) -> f64 {
        target_origin + (value - source_origin) * scale
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // Ported from ProtocolPreviewMathTest.java:8-11
    #[test]
    fn scales_a_world_point_around_mapped_entity_origins() {
        assert_eq!(
            ProtocolPreviewMath::map_coordinate(42.0, 10.0, 100.0, 1.0 / 32.0),
            101.0
        );
        assert_eq!(
            ProtocolPreviewMath::map_coordinate(42.0, 10.0, 100.0, 32.0),
            1124.0
        );
    }

    // Ported from ProtocolPreviewMathTest.java:13-15
    #[test]
    fn preserves_translation_when_scale_is_one() {
        assert_eq!(
            ProtocolPreviewMath::map_coordinate(6.5, 20.0, 10.0, 1.0),
            -3.5
        );
    }
}
