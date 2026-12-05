//! Extension hooks for Plan 04 jar-content generation (snapshots / blueprints).
//!
//! # Contract
//!
//! - [`generate`] runs inside the chunk generator **after** the barrier shell has already been
//!   written for `geo` in chunk `(chunk_x, chunk_z)`.
//! - Implementations **must NOT overwrite barrier shell blocks** (any block where
//!   [`wiaj_core::boundary::InteriorBoundary::is_barrier`] is `true`).
//! - Implementations **must NOT acquire locks other than brief, non-host-calling reads** and
//!   must never panic or perform unchecked indexing.
//! - [`forget`] is called when a jar is destroyed so Plan 04 can release cached blueprint/snapshot
//!   data for that `jar_id`.

use pumpkin_plugin_api::ChunkBuffer;
use wiaj_core::ids::JarId;
use wiaj_core::interior_geo::CellGeo;

/// Populates interior content for `jar_id` inside chunk `(chunk_x, chunk_z)` after the barrier
/// shell has been written. No-op until Plan 04.
pub fn generate(
    _geo: &CellGeo,
    _jar_id: JarId,
    _chunk_x: i32,
    _chunk_z: i32,
    _buffer: &mut ChunkBuffer,
) {
}

/// Drops any cached interior content associated with `jar_id` when the jar is destroyed.
/// No-op until Plan 04.
pub fn forget(_jar_id: JarId) {}
