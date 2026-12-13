//! Pure model of the exterior preview (Plan 09): the miniature of a jar's interior drawn as
//! client-only block displays inside the glass.
//!
//! Everything here is host independent and unit-tested natively:
//!
//! * [`sample`]    - which interior blocks are drawn (spec04 §8.6 `sampleInterior`), as an
//!   incremental job over the jar's **snapshot** (never live blocks);
//! * [`transform`] - the display transforms and the portal-face geometry (spec04 §11.1, §11.2);
//! * [`diff`]      - incremental update of the drawn set (replaces Java's "fingerprint changed ->
//!   respawn everything");
//! * [`wire`]      - the raw entity-metadata and spawn-packet bytes (golden-byte tested);
//! * [`ids`]       - the virtual entity id allocator;
//! * [`interior`]  - the interior view of the outside world: offsets, transforms, the resumable
//!   sampling job, the occlusion cache (Plan 10);
//! * [`scene`]     - the interior scene as keyed displays and its incremental diff (Plan 10);
//! * [`mirror`]    - the mirror registry, source selection, round-robin movement (Plan 10);
//! * [`outbox`]    - the per-tick packet budget with fairness across viewers;
//! * [`outside_cache`] - the persisted copy of the outside around a placed jar (`WJO1`), so the
//!   interior view can be drawn while the outside chunks are unloaded;
//! * [`viewer`]    - viewer geometry (spec04 §7.1);
//! * [`form`]      - how a state is drawn: pairs, fluids, block-entity contents (plan 18);
//! * [`fluid_mesh`] - fluids as merged translucent quads (plan 18).

pub mod content;
pub mod content_display;
pub mod diff;
pub mod fluid_mesh;
pub mod form;
pub mod ids;
pub mod interior;
pub mod item_ids;
pub mod item_wire;
pub mod layer;
pub mod light;
pub mod mirror;
pub mod outbox;
pub mod outside_cache;
pub mod sample;
pub mod scene;
pub mod transform;
pub mod viewer;
pub mod wire;

pub use diff::{Diff, diff};
pub use ids::{IdAllocator, VIRTUAL_ID_BASE, is_virtual};
pub use layer::{Layer, Out};
pub use outbox::{Outbox, Packet};
pub use sample::{LightMode, LightPolicy, Sample, SampleJob, dimension_has_sky, sample_interior, unknown_states};
pub use transform::{
    BACK_PORTAL_INWARD, EXTERIOR_EPSILON, FRONT_PORTAL_INWARD, exterior_block_transform,
    exterior_origin, on_portal_side, portal_axis, portal_origin, portal_transform,
};
pub use viewer::is_exterior_viewer;
pub use wire::{BlockDisplaySpec, MetaWriter};
