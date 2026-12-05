//! Viewer geometry of the exterior preview (spec04 §7.1).

/// Inclusive chunk range `(cx0, cz0, cx1, cz1)` overlapped by the viewer box `center +- r`
/// (the key set of the viewer index in `repo.rs`).
#[must_use]
pub fn viewer_chunk_range(center: [f64; 3], r: f64) -> (i32, i32, i32, i32) {
    (
        chunk_of(center[0] - r),
        chunk_of(center[2] - r),
        chunk_of(center[0] + r),
        chunk_of(center[2] + r),
    )
}

/// Chunk coordinate of a block-space coordinate (floor division by 16, saturating).
#[must_use]
pub fn chunk_of(v: f64) -> i32 {
    let f = (v / 16.0).floor();
    if !f.is_finite() {
        return 0;
    }
    f.clamp(f64::from(i32::MIN), f64::from(i32::MAX)) as i32
}

/// Whether a player at `player_pos` (feet) is an exterior viewer of a jar whose outside centre is
/// `center`: inside the `center +- r` box first, then `distance^2 <= r^2` (Java:
/// `getNearbyEntities(center, r, r, r)` followed by `distanceSquared(center) <= r*r`).
#[must_use]
pub fn is_exterior_viewer(player_pos: [f64; 3], center: [f64; 3], r: f64) -> bool {
    let d = [
        player_pos[0] - center[0],
        player_pos[1] - center[1],
        player_pos[2] - center[2],
    ];
    if !(d[0].abs() <= r && d[1].abs() <= r && d[2].abs() <= r) {
        return false;
    }
    d[0] * d[0] + d[1] * d[1] + d[2] * d[2] <= r * r
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn box_then_sphere() {
        let c = [10.5, 64.5, 20.5];
        assert!(is_exterior_viewer(c, c, 6.0));
        assert!(is_exterior_viewer([16.5, 64.5, 20.5], c, 6.0)); // exactly on the radius
        assert!(!is_exterior_viewer([16.6, 64.5, 20.5], c, 6.0));
        // inside the box but outside the sphere (corner)
        assert!(!is_exterior_viewer([15.5, 69.5, 25.5], c, 6.0));
        assert!(is_exterior_viewer([13.5, 66.5, 23.5], c, 6.0));
        assert!(!is_exterior_viewer([f64::NAN, 64.5, 20.5], c, 6.0));
    }
}
