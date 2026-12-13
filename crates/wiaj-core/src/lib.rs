//! Pure logic of World in a Jar.
//!
//! This crate must never depend on `pumpkin-plugin-api` so that it compiles identically for
//! `wasm32-wasip2` and the native host target, and can be unit-tested natively via
//! `scripts/dev.sh test`.

#![forbid(unsafe_code)]
#![deny(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]
#![cfg_attr(
    test,
    allow(
        clippy::unwrap_used,
        clippy::expect_used,
        clippy::panic,
        clippy::indexing_slicing
    )
)]

pub mod arrival;
pub mod assembly;
pub mod back_menu;
pub mod boundary;
pub mod carrier_index;
pub mod config;
pub mod containment;
pub mod container_merge;
pub mod deferred;
pub mod dh_wire;
pub mod doomed;
pub mod doorway;
pub mod environment;
pub mod error;
pub mod face;
pub mod holder;
pub mod ids;
pub mod interaction;
pub mod interior_geo;
pub mod item_codec;
pub mod hot_sections;
pub mod item_track;
pub mod layout;
pub mod legacy;
pub mod legacy_shell;
pub mod list_format;
pub mod lore;
pub mod materialize;
pub mod mob_blob;
pub mod occlusion;
pub mod pending_ops;
pub mod phase_times;
pub mod planner;
pub mod portal_geometry;
pub mod preview;
pub mod preview_math;
pub mod record;
pub mod relocate;
pub mod repo;
pub mod rotation;
pub mod scan_budget;
pub mod sessions;
pub mod shell;
pub mod snapshot;
pub mod snapshot_codec;
pub mod spectator_codec;
pub mod spectator_logic;
pub mod spectator_recovery;
pub mod transfer;
pub mod trip;
pub mod voice_routes;
pub mod voice_wire;
pub mod workstation;
pub mod world_key;

#[cfg(test)]
mod send_sync_check {
    fn assert_send_sync<T: Send + Sync>() {}

    #[test]
    fn public_types_are_send_and_sync() {
        assert_send_sync::<crate::error::CoreError>();
        assert_send_sync::<crate::face::Face>();
        assert_send_sync::<crate::ids::JarId>();
        assert_send_sync::<crate::ids::PlayerId>();
        assert_send_sync::<crate::interaction::PortalInstallValidation>();
        assert_send_sync::<crate::interaction::HeldItemKind>();
        assert_send_sync::<crate::interaction::ClickContext>();
        assert_send_sync::<crate::interaction::ClickDecision>();
        assert_send_sync::<crate::layout::Cell>();
        assert_send_sync::<crate::interior_geo::DoorInfo>();
        assert_send_sync::<crate::interior_geo::CellGeo>();
        assert_send_sync::<crate::shell::Fill>();
        assert_send_sync::<crate::sessions::Session>();
        assert_send_sync::<crate::sessions::Sessions>();
        assert_send_sync::<crate::assembly::JarPart>();
        assert_send_sync::<crate::assembly::Cell>();
        assert_send_sync::<crate::assembly::JarAssembly>();
        assert_send_sync::<crate::record::RespawnPoint>();
        assert_send_sync::<crate::record::JarRecord>();
        assert_send_sync::<crate::repo::LayoutConfig>();
        assert_send_sync::<crate::repo::LoadOutcome>();
        assert_send_sync::<crate::repo::JarRepository>();
        assert_send_sync::<crate::planner::AttachmentCandidate>();
        assert_send_sync::<crate::planner::DetachmentPlan>();
        assert_send_sync::<crate::doorway::Aabb>();
        assert_send_sync::<crate::portal_geometry::BlockPosition>();
        assert_send_sync::<crate::occlusion::OccluderGrid>();
        assert_send_sync::<crate::occlusion::OcclusionJob>();
        assert_send_sync::<crate::spectator_recovery::GameMode>();
        assert_send_sync::<crate::spectator_recovery::Kind>();
        assert_send_sync::<crate::spectator_recovery::SpectatorRecovery>();
        assert_send_sync::<crate::config::Config>();
        assert_send_sync::<crate::legacy::LegacyRun>();
        assert_send_sync::<crate::workstation::WindowKind>();
        assert_send_sync::<crate::snapshot::BitVec>();
        assert_send_sync::<crate::snapshot::StateFacts>();
        assert_send_sync::<crate::snapshot::Section>();
        assert_send_sync::<crate::snapshot::Snapshot>();
        assert_send_sync::<crate::snapshot::OwnedComposePart>();
        assert_send_sync::<crate::snapshot::ComposeJob>();
        assert_send_sync::<crate::deferred::EntityBlob>();
        assert_send_sync::<crate::deferred::ItemBlob>();
        assert_send_sync::<crate::deferred::ItemFallback>();
        assert_send_sync::<crate::deferred::Action>();
        assert_send_sync::<crate::deferred::Entry>();
        assert_send_sync::<crate::deferred::StuckEntry>();
        assert_send_sync::<crate::deferred::Queue>();
        assert_send_sync::<crate::container_merge::MergePlan>();
        assert_send_sync::<crate::mob_blob::MobProps>();
        assert_send_sync::<crate::item_track::Table<u32>>();
        assert_send_sync::<crate::carrier_index::CarrierIndex>();
        assert_send_sync::<crate::carrier_index::Holder>();
        assert_send_sync::<crate::pending_ops::PendingOps>();
        assert_send_sync::<crate::pending_ops::PendingOpRecord>();
    }
}
