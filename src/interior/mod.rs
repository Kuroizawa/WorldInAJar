//! Shared void interior world, chunk generator, snapshots, live scanner, teleport policy,
//! sessions, and enter/exit service (Plan 03 B–C, Plan 04 B–D).

pub mod content;
pub mod generator;
pub mod palette;
pub mod policy;
pub mod scanner;
pub mod service;
pub mod world;

/// Hook points invoked when a scanned interior section changes (Plan 04 D6; Plan 07 binds preview
/// updates here).
pub mod preview_hooks {
    use wiaj_core::ids::JarId;

    /// Called after a section of `jar` changes during live scanning.
    #[inline]
    pub fn section_changed(_jar: JarId, _section_key: [i16; 3]) {}
}

#[allow(unused_imports)]
pub use service::{
    ExitResult, destroy, destroy_cell, enter, exit, force_enter, forget, is_clogged, is_inside, occupants, player_busy,
    register_events, restore_session, session_jar, sync_player_now, sync_sessions_tick,
};
pub use world::{active_layout, apply_reload, generator_id, init, ready, tick_ensure_world, world_name};
