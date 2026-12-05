//! Shared void interior world, chunk generator, teleport policy, sessions, and enter/exit service
//! (Plan 03 B–C).

pub mod content;
pub mod generator;
pub mod policy;
pub mod service;
pub mod world;

#[allow(unused_imports)]
pub use service::{
    ExitResult, destroy, enter, exit, force_enter, forget, is_clogged, is_inside, occupants,
    register_events, restore_session, session_jar, sync_player_now, sync_sessions_tick,
};
pub use world::{active_layout, apply_reload, generator_id, init, ready, tick_ensure_world, world_name};
