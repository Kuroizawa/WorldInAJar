//! Cross-plan hooks and combination reservation set (Plan 05 A, Plan 06 D1).
//!
//! The `preview::*` and `spectator::*` hooks forward to the services. The combination
//! reservation set (`reserve` / `release` / `is_reserved`) is live and guards in-progress
//! attach/detach operations against concurrent place, break, interact, enter, exit and
//! integrity-sweep actions.

use wiaj_core::ids::JarId;

use crate::state;
use crate::tick::{self, Job};

/// Preview-service hooks (bodies in `crate::preview`, Plan 09).
pub mod preview {
    use wiaj_core::ids::JarId;

    /// Whether the preview service wants block-change notifications.
    ///
    /// Handlers on the hot place/break paths only resolve the world name for
    /// [`transport_block`] when this is `true`, so unrelated blocks cost no host call. The
    /// exterior preview is driven by the interior scanner (`section_changed`) instead; the
    /// interior view of plan 10 (the outside world seen from inside) wants notifications while
    /// any of its scenes exists.
    #[inline]
    #[must_use]
    pub fn active() -> bool {
        crate::preview::interior_active()
    }

    /// Java: `PreviewService.transportBlock`: an outside-world edit marks every interior scene
    /// whose sampling box contains it dirty (Plan 10 B4).
    #[inline]
    pub fn transport_block(world: &str, pos: [i32; 3]) {
        crate::preview::transport_block(world, pos);
    }

    /// Somebody is about to enter the placed jar `jar` (called right after its session is
    /// inserted and before the teleport): the outside blocks are read now, while the chunks the
    /// player leaves are still loaded (Plan 10 B2).
    #[inline]
    pub fn entering(server: &pumpkin_plugin_api::Server, jar: &wiaj_core::record::JarRecord) {
        crate::preview::interior::prepare_entry(server, jar);
    }

    /// Java: `PreviewService.invalidate`.
    #[inline]
    pub fn invalidate(jar: JarId) {
        crate::preview::invalidate(jar);
    }

    /// Java: `PreviewService.refresh`.
    #[inline]
    pub fn refresh(jar: JarId) {
        crate::preview::refresh(jar);
    }

    /// Java: `PreviewService.remove`.
    #[inline]
    pub fn remove(jar: JarId) {
        crate::preview::remove(jar);
    }

    /// Java: `PreviewService.seal`.
    #[inline]
    pub fn seal(jar: JarId) {
        crate::preview::seal(jar);
    }

    /// Java: `PreviewService.forget(player)` (spec03 §A.8 step 5, Plan 07 D6): called when a
    /// player quits so per-viewer preview state is dropped.
    #[inline]
    pub fn forget(player: wiaj_core::ids::PlayerId) {
        crate::preview::forget(player);
    }

    /// Java: `PreviewService.preparePlayerTransition(player)` (spec03 §A.12 / §A.14): called
    /// before a respawn or a cross-world teleport so the viewer's scene is rebuilt.
    #[inline]
    pub fn prepare_player_transition(player: wiaj_core::ids::PlayerId) {
        crate::preview::prepare_player_transition(player);
    }
}

/// Spectator-service hooks (Plan 11): thin forwards to [`crate::spectator`], kept so the call
/// sites of the earlier plans read like the Java hook points.
pub mod spectator {
    use pumpkin_plugin_api::{Player, Server};
    use wiaj_core::ids::{JarId, PlayerId};
    use wiaj_core::record::JarRecord;

    pub use crate::spectator::SpectatorStart;

    /// Java: `SpectatorService.placed` (spec03 §C.9).
    #[inline]
    pub async fn placed(server: &Server, jar: JarId) {
        crate::spectator::placed(server, jar).await;
    }

    /// Java: `SpectatorService.deleted` (spec03 §C.11).
    #[inline]
    pub async fn deleted(server: &Server, jar: &JarRecord) {
        crate::spectator::deleted(server, jar).await;
    }

    /// Java: `SpectatorService.onQuit(player)` (spec03 §A.8 step 3 / §C.7).
    #[inline]
    pub async fn on_quit(server: &Server, player: PlayerId) {
        crate::spectator::on_quit(server, player).await;
    }

    /// Java: `SpectatorService.hasRecovery(player)` (spec03 §A.9 step 2): a joining player with a
    /// pending spectator recovery skips the session sync.
    #[inline]
    #[must_use]
    pub fn has_recovery(player: PlayerId) -> bool {
        crate::spectator::has_recovery(player)
    }

    /// Java: `SpectatorService.onJoin(player)` (spec03 §C.6).
    #[inline]
    pub fn on_join(player: PlayerId) {
        crate::spectator::on_join(player);
    }

    /// Java: `SpectatorService.carrierDropped(carrier, jarId)` (spec03 §A.27 / C.8): anyone
    /// spectating through `carrier` for this jar is returned at once.
    #[inline]
    pub async fn carrier_dropped(server: &Server, carrier: PlayerId, jar: JarId) {
        crate::spectator::carrier_dropped(server, carrier, jar).await;
    }

    /// Java: `SpectatorService.prepareAttachment(source, target, offsetX, offsetY, offsetZ)`
    /// (spec03 §C.10): called before the source record is removed by a combination.
    #[inline]
    pub async fn prepare_attachment(server: &Server, source: &JarRecord, combined: &JarRecord, offset_cells: [i32; 3]) {
        crate::spectator::prepare_attachment(server, source, combined, offset_cells).await;
    }

    /// Java: `SpectatorService.tryStart` (spec03 §C.3).
    #[inline]
    #[must_use]
    pub async fn try_start(server: &Server, player: &Player, jar: &JarRecord) -> SpectatorStart {
        crate::spectator::try_start(server, player, jar).await
    }
}

/// Atomically reserves `first` (and optionally `second`) for an in-progress combination or
/// detachment operation (spec03 §A.31 `reserveCombination`).
///
/// Returns `false` without mutating the set if either id is already reserved.
#[must_use]
pub fn reserve(first: JarId, second: Option<JarId>) -> bool {
    state::with_hooks(|h| {
        if h.reserved.contains(&first) {
            return false;
        }
        if let Some(other) = second
            && other != first
            && h.reserved.contains(&other)
        {
            return false;
        }
        h.reserved.insert(first);
        if let Some(other) = second {
            h.reserved.insert(other);
        }
        true
    })
    .unwrap_or(false)
}

/// Reserves one additional id (the detached jar of a detachment) without Java's
/// `checkDeletedNextTick` semantics on release. Returns `false` if it was already reserved.
#[must_use]
pub fn reserve_extra(id: JarId) -> bool {
    state::with_hooks(|h| h.reserved.insert(id)).unwrap_or(false)
}

/// Releases `first` (and optionally `second`) from the combination reservation set
/// (spec03 §A.31 `releaseCombination`).
///
/// When `second` still has a record that is not placed (a combination attempt that reserved a
/// held source jar and **failed**), `checkDeletedNextTick(second)` is scheduled (spec03 §A.33,
/// Plan 06 D1): next tick [`Job::CheckDeleted`] decides whether the jar item still exists.
pub fn release(first: JarId, second: Option<JarId>) {
    state::with_hooks(|h| {
        h.reserved.remove(&first);
        if let Some(other) = second {
            h.reserved.remove(&other);
        }
    });
    if let Some(other) = second {
        let unplaced = state::with_repo(|r| r.by_id(other).is_some_and(|rec| !rec.placed()))
            .unwrap_or(false);
        if unplaced {
            tick::run_later(1, Job::CheckDeleted(other));
        }
    }
}

/// Releases every id in `ids` without any deletion check (used by detachment, which never has a
/// "held source" whose item could have vanished).
pub fn release_all(ids: &[JarId]) {
    state::with_hooks(|h| {
        for id in ids {
            h.reserved.remove(id);
        }
    });
}

/// Returns whether `jar` is currently reserved by an in-progress attach/detach operation.
#[must_use]
pub fn is_reserved(jar: JarId) -> bool {
    state::with_hooks(|h| h.reserved.contains(&jar)).unwrap_or(false)
}
