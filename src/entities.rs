//! Non-player entity handling hooks (Plan 06 C3).
//!
//! Java moved every entity inside the source cell together with the block copy (spec02 §3.8.4
//! entity phase). Plan 06 only relocates **players** when a structural change abandons a cell.
//! Plan 07 adds entity capture/respawn and fills in [`relocate_cell`].

use wiaj_core::relocate::RelocTarget;

/// EXTENSION POINT (Plan 07): moves the non-player entities standing inside the abandoned
/// `old_cell` to the matching position inside the destination cells described by `targets`
/// (the same mapping players use, `wiaj_core::relocate::relocate`).
///
/// Deliberately empty in Plan 06: entities in an abandoned cell are not moved.
#[inline]
pub fn relocate_cell(_old_cell: i32, _targets: &[RelocTarget]) {}
