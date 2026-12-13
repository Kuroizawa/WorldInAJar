//! Exterior preview (Plan 09): the miniature of a jar's interior as client-only block displays
//! inside its glass, and the reusable virtual display layer plan 10 builds on.
//!
//! * [`virtual_`]: virtual entity payloads, packet construction, the send phase;
//! * [`exterior`]: scenes, viewer discovery, sampling, diffs, the hook entry points below;
//! * [`interior`] (plan 10): the outside world seen from inside, sampled live under the budget;
//! * [`mirrors`] (plan 10): real scaled NPC copies of players and mobs on the other side.
//!
//! The pure bookkeeping (entity ids, per-viewer shown state, packet outbox, sampling, wire bytes)
//! lives in `wiaj_core::preview`.
//!
//! `preview.block-refresh-ticks` is accepted and unused: Java rescans periodically as a safety
//! net, here the interior scanner is the single source of block changes (`section_changed`).

pub mod contents;
pub mod exterior;
pub mod interior;
pub mod mirrors;
pub mod outside;
pub mod virtual_;

use wiaj_core::ids::{JarId, PlayerId};

use crate::state;

pub use exterior::Scene;
pub use exterior::{tick_sample, tick_viewers};
pub use interior::InteriorPreview;
pub use mirrors::MirrorState;
pub use outside::OutsideCacheState;
pub use virtual_::{EntityData, EntityKind, SceneId, flush_all, tick_send};

/// `PreviewService.refresh` (spec04 §5.3).
pub fn refresh(jar: JarId) {
    exterior::refresh(jar);
    interior::refresh(jar);
    outside::on_refresh(jar);
}

/// `PreviewService.invalidate`: the scene is resampled.
pub fn invalidate(jar: JarId) {
    exterior::mark_dirty(jar);
    interior::mark_dirty(jar);
}

/// `PreviewService.remove`: the jar's scenes go away.
pub fn remove(jar: JarId) {
    exterior::remove(jar);
    interior::remove(jar);
    outside::forget(jar);
}

/// `PreviewService.seal`: a carried jar has no exterior viewers; its interior scene is rebuilt
/// as the sealed room (black walls and the portal slab) by the next viewer pass.
pub fn seal(jar: JarId) {
    exterior::remove(jar);
    interior::remove(jar);
    outside::forget(jar);
}

/// Whether the preview wants block-change notifications (see `hooks::preview::active`): the
/// interior view of an occupied jar, or any placed jar whose outside cache stays current.
#[must_use]
pub fn interior_active() -> bool {
    interior::is_active() || outside::wants_events()
}

/// Whether an interior scene samples the outside block `pos` (plan 18 3.4 rule 3).
#[must_use]
pub fn interior_samples_block(world: &str, pos: [i32; 3]) -> bool {
    interior::samples_block(world, pos)
}

/// Whether a scene that samples `pos` last saw another state there (plan 18 3.4 rule 3).
#[must_use]
pub fn interior_probe_changed(world: &str, pos: [i32; 3], state_id: u16) -> bool {
    interior::probe_changed(world, pos, state_id)
}

/// Whether a scene holds another content for the outside block `pos` (plan 18 §3.6.4).
#[must_use]
pub fn interior_probe_content_changed(world: &str, pos: [i32; 3], now: Option<&wiaj_core::preview::content::Content>) -> bool {
    interior::probe_content_changed(world, pos, now)
}

/// `PreviewService.transportBlock`: an outside block changed.
pub fn transport_block(world: &str, pos: [i32; 3]) {
    interior::transport_block(world, pos);
    outside::transport_block(world, pos);
}

/// Scanner hook: a section of `jar`'s snapshot changed.
pub fn section_changed(jar: JarId, _section_key: [i16; 3]) {
    exterior::mark_dirty(jar);
}

/// Drops all preview state of `player`. `quit` additionally forgets the Java-check memo.
///
/// No remove packets are sent: the client forgot its virtual entities (or is gone).
pub fn forget_player(player: PlayerId, quit: bool) {
    mirrors::forget_viewer(player);
    state::with_preview(|p| {
        p.layer.forget(player);
        exterior::detach_viewer(p, player);
        interior::detach_viewer(p, player);
        p.candidates.remove(&player);
        p.interior_candidates.remove(&player);
        if quit {
            p.java.remove(&player);
            p.quiet_until.remove(&player);
        }
    });
}

/// `PreviewService.forget(player)` (spec03 §A.8 step 5): the player quit.
pub fn forget(player: PlayerId) {
    forget_player(player, true);
}

/// `PreviewService.preparePlayerTransition` (spec03 §A.12 / §A.14): before/after a respawn or a
/// world change the client's virtual entities are gone; clear its shown state and keep it from
/// being shown anything for a few ticks. Whatever was already sent is removed again (see
/// `Layer::forget_for_transition`: the event arrives after the client's own reset, so entities sent
/// in between would otherwise be spawned a second time).
pub fn prepare_player_transition(player: PlayerId) {
    let now = state::current_tick();
    mirrors::forget_viewer(player);
    state::with_preview(|p| {
        p.layer.forget_for_transition(player);
        exterior::detach_viewer(p, player);
        interior::detach_viewer(p, player);
        p.candidates.remove(&player);
        p.interior_candidates.remove(&player);
        p.quiet_until
            .insert(player, now.saturating_add(exterior::TRANSITION_QUIET_TICKS));
    });
}

/// Applies the preview settings that live outside the preview state (the viewer index radius).
pub fn apply_config() {
    let radius = state::config().preview.exterior.viewer_distance;
    state::with_repo(|r| r.set_viewer_radius(radius));
}

/// `/jar reload`: settings are read at reload, so every scene is rebuilt (disabled previews
/// disappear, new caps apply).
pub fn on_reload() {
    apply_config();
    state::with_preview(|p| {
        exterior::drop_all_scenes(p);
        interior::drop_all(p);
        p.candidates.clear();
        p.interior_candidates.clear();
    });
    mirrors::on_reload();
    outside::on_reload();
}

/// Counters of the preview (selftest / diagnostics).
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct Stats {
    /// Live exterior scenes.
    pub scenes: usize,
    /// Live interior scenes.
    pub interior_scenes: usize,
    /// Live virtual entities.
    pub entities: usize,
    /// Viewers with shown state.
    pub viewers: usize,
    /// Whether packets are queued.
    pub queued: bool,
    /// Host calls made by the preview phases since start.
    pub host_calls: u64,
    /// Packets sent since start.
    pub packets_sent: u64,
}

/// Current [`Stats`].
#[must_use]
pub fn stats() -> Stats {
    state::with_preview(|p| Stats {
        scenes: p.scenes.len(),
        interior_scenes: p.interior.scenes.len(),
        entities: p.layer.entity_count(),
        viewers: p.layer.viewer_count(),
        queued: p.layer.has_queued(),
        host_calls: p.host_calls,
        packets_sent: p.packets_sent,
    })
    .unwrap_or_default()
}
