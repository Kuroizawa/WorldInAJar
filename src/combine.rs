//! Shared machinery of structural changes — combining jars and detaching parts (Plan 06).
//!
//! No block is ever copied between interior cells in the world. A structural change creates new
//! record(s) in NEW cell(s); [`content::compose_into`] composes the old snapshots into the new
//! cells' snapshots and the chunk generator materializes them later (PARITY D1/D2). Old cells are
//! abandoned, never wiped or reused.
//!
//! An operation ([`PendingOp`]) is registered right after its compose job(s) started. When the
//! last `Job::ComposeDone` arrives ([`on_compose_done`]) the occupants of the old cells are
//! relocated to the matching position in the new cell (Plan 06 C1), the old cells are forgotten,
//! the source record of a combination is removed and the reservation is released (spec03 §A.31
//! step 11, §A.32 step 6).
//!
//! # Occupants in the window (Plan 06 C2)
//!
//! Between "records switched" and "compose done" the occupants of the old cells are still
//! physically there while the repository already points at the new cells. Those old cells are in
//! `CombineState::relocating`; [`is_relocating_position`] makes the session sync skip such
//! players so their sessions survive. The guard ends [`RELOCATION_GUARD_TICKS`] after the
//! relocation teleports were issued ([`end_relocation`]), which also rescues stragglers.

use pumpkin_plugin_api::Server;
use tracing::{debug, info, warn};
use wiaj_core::ids::{JarId, PlayerId};
use wiaj_core::interior_geo::{CellGeo, DoorInfo};
use wiaj_core::layout;
use wiaj_core::record::JarRecord;
use wiaj_core::relocate::{RelocTarget, relocate};
use wiaj_core::sessions::Session;

use crate::interior::{content, policy};
use crate::tick::{self, Job};
use crate::{entities, hooks, interior, lore, state};

/// Ticks the "relocating" guard of an abandoned cell outlives the relocation teleports.
const RELOCATION_GUARD_TICKS: u64 = 100;
/// Pending window of a relocated session (entry-teleport in flight).
const RELOCATED_PENDING_TICKS: u64 = 100;

/// One abandoned cell and where its parts went.
#[derive(Clone, Debug)]
pub struct OldCell {
    /// Jar id that owns the sessions living in this cell.
    pub old_jar: JarId,
    /// Index of the abandoned cell.
    pub old_cell: i32,
    /// Geometry of the abandoned cell.
    pub old_geo: CellGeo,
    /// Destination(s) of the cell's assembly cells.
    pub targets: Vec<RelocTarget>,
}

/// What an operation changes (selects the completion steps).
#[derive(Clone, Debug)]
pub enum OpKind {
    /// Combination: `target` (old record) and optional `source` merged into `combined`.
    Attach {
        target: JarRecord,
        combined: JarRecord,
        source: Option<JarRecord>,
    },
    /// Detachment: `old` split into `remaining` (same id) and `detached` (new id).
    Detach {
        old: JarRecord,
        remaining: JarRecord,
        detached: JarRecord,
    },
}

/// A combination / detachment waiting for its compose job(s).
#[derive(Clone, Debug)]
pub struct PendingOp {
    /// What is being changed.
    pub kind: OpKind,
    /// Abandoned cells whose occupants must be relocated.
    pub old_cells: Vec<OldCell>,
    /// Compose jobs still running (`pendingCopies`).
    pub tokens_left: usize,
    /// Jar whose entry location is used when an occupant's position maps into no target.
    pub fallback: JarId,
}

/// Geometry of `rec`'s interior cell under the active layout.
#[must_use]
pub fn geo_of(rec: &JarRecord) -> CellGeo {
    let l = interior::active_layout();
    CellGeo::from_record_with_layout(rec, l.stride, l.gap, l.base_y)
}

/// Registers `op` and marks its old cells as relocating. Returns the operation id.
///
/// Call right after the records were switched and **before** the first compose job starts, so
/// that [`register_token`] / [`abort`] can refer to the id.
pub fn begin(mut op: PendingOp) -> Option<u64> {
    op.tokens_left = 0;
    state::with_combine(|c| {
        c.next_op = c.next_op.wrapping_add(1).max(1);
        let id = c.next_op;
        for old in &op.old_cells {
            c.relocating.insert(old.old_cell, id);
        }
        c.ops.insert(id, op);
        id
    })
}

/// Registers a started compose job `token` for operation `op_id` (`pendingCopies++`).
pub fn register_token(op_id: u64, token: u64) {
    state::with_combine(|c| {
        if let Some(op) = c.ops.get_mut(&op_id) {
            op.tokens_left = op.tokens_left.saturating_add(1);
            c.token_to_op.insert(token, op_id);
        } else {
            c.aborted_tokens.insert(token);
        }
    });
}

/// Aborts an operation (rollback): its compose tokens are remembered so their `ComposeDone` only
/// frees the orphaned snapshot, and the relocating guard is removed at once.
pub fn abort(op_id: u64) -> Option<PendingOp> {
    state::with_combine(|c| {
        let op = c.ops.remove(&op_id)?;
        let tokens: Vec<u64> = c
            .token_to_op
            .iter()
            .filter(|&(_, &o)| o == op_id)
            .map(|(&t, _)| t)
            .collect();
        for t in tokens {
            c.token_to_op.remove(&t);
            c.aborted_tokens.insert(t);
        }
        for old in &op.old_cells {
            if c.relocating.get(&old.old_cell) == Some(&op_id) {
                c.relocating.remove(&old.old_cell);
            }
        }
        Some(op)
    })
    .flatten()
}

/// Handles `Job::ComposeDone`. Returns `true` when `token` belonged to a combination /
/// detachment (completed or aborted), `false` when it is somebody else's (selftest).
pub fn on_compose_done(server: &Server, target_cell: i32, token: u64) -> bool {
    enum Step {
        Foreign,
        Aborted,
        Waiting,
        Done(Box<PendingOp>),
    }
    let step = state::with_combine(|c| {
        if c.aborted_tokens.remove(&token) {
            return Step::Aborted;
        }
        let Some(op_id) = c.token_to_op.remove(&token) else {
            return Step::Foreign;
        };
        let Some(op) = c.ops.get_mut(&op_id) else {
            return Step::Foreign;
        };
        op.tokens_left = op.tokens_left.saturating_sub(1);
        if op.tokens_left > 0 {
            return Step::Waiting;
        }
        match c.ops.remove(&op_id) {
            Some(done) => Step::Done(Box::new(done)),
            None => Step::Foreign,
        }
    })
    .unwrap_or(Step::Foreign);

    match step {
        Step::Foreign => false,
        Step::Aborted => {
            content::forget_cell(target_cell);
            true
        }
        Step::Waiting => true,
        Step::Done(op) => {
            finish(server, &op);
            true
        }
    }
}

/// Completion of an operation (all compose jobs done).
fn finish(server: &Server, op: &PendingOp) {
    // C1: occupants first; the old cells are only forgotten afterwards.
    relocate_occupants(server, op);
    match &op.kind {
        OpKind::Attach {
            target,
            combined,
            source,
        } => {
            // §A.31 step 11.1: the old target cell.
            interior::destroy_cell(target.cell());
            // 11.2: spectators, repository, previews, source interior.
            if let Some(src) = source {
                hooks::spectator::placed(combined.id());
                let _ = state::with_repo(|r| r.remove(src.id()));
                hooks::preview::remove(src.id());
                interior::destroy(server, src);
            }
            // 11.3
            hooks::release(target.id(), source.as_ref().map(JarRecord::id));
            // 11.4
            hooks::preview::refresh(combined.id());
            lore::request_refresh(combined.id());
            info!(
                "jar {} combined into cell {} ({} source)",
                combined.id(),
                combined.cell(),
                if source.is_some() { "with" } else { "blank" }
            );
        }
        OpKind::Detach {
            old,
            remaining,
            detached,
        } => {
            // §A.32 step 6: destroyCell(old), release, previews.
            interior::destroy_cell(old.cell());
            hooks::release_all(&[old.id(), detached.id()]);
            hooks::preview::refresh(remaining.id());
            hooks::preview::seal(detached.id());
            lore::request_refresh(remaining.id());
            lore::request_refresh(detached.id());
            info!(
                "jar {} detached part {} into cell {}; remaining jar in cell {}",
                old.id(),
                detached.id(),
                detached.cell(),
                remaining.cell()
            );
        }
    }
    for old in &op.old_cells {
        // The guard outlives the relocation teleports (C2); `end_relocation` rescues stragglers.
        let op_id = state::with_combine(|c| c.relocating.get(&old.old_cell).copied()).flatten();
        if let Some(id) = op_id {
            tick::run_later(
                RELOCATION_GUARD_TICKS,
                Job::EndRelocation {
                    cell: old.old_cell,
                    op: id,
                },
            );
        }
    }
}

/// C1: moves every session (online or persisted) of the old cells to the new cell(s):
/// `new = old_local + offset_cells * scale + new_cell_min`.
fn relocate_occupants(server: &Server, op: &PendingOp) {
    let interior_world = interior::world_name();
    let now = state::current_tick();
    let mut refresh: Vec<Option<JarId>> = Vec::new();
    let layout = interior::active_layout();
    let fallback_geo = state::with_repo(|r| {
        r.by_id(op.fallback).map(|rec| {
            (
                CellGeo::from_record_with_layout(rec, layout.stride, layout.gap, layout.base_y),
                DoorInfo::from_record(rec),
            )
        })
    })
    .flatten();

    for old in &op.old_cells {
        entities::relocate_cell(old.old_cell, &old.targets);
        let rows: Vec<(PlayerId, Session)> = state::with_sessions(|s| {
            s.iter()
                .filter(|(_, sess)| sess.jar == old.old_jar)
                .map(|(p, sess)| (p, sess.clone()))
                .collect()
        })
        .unwrap_or_default();

        for (player_id, sess) in rows {
            let player = server.get_player_by_uuid(state::uuid_from_player_id(player_id));
            let (pos, yaw, pitch) = match player.as_ref() {
                Some(p) if p.get_world().get_name() == interior_world => {
                    let pp = p.get_position();
                    ([pp.0, pp.1, pp.2], p.get_yaw(), p.get_pitch())
                }
                _ => (sess.pos, sess.yaw, sess.pitch),
            };
            let (new_jar, new_pos, new_yaw, new_pitch) =
                match relocate(&old.old_geo, pos, &old.targets) {
                    Some((jar, p)) => (jar, p, yaw, pitch),
                    None => match fallback_geo.as_ref() {
                        Some((geo, door)) => {
                            let e = geo.entry_location(*door, yaw, pitch);
                            (op.fallback, [e[0], e[1], e[2]], e[3] as f32, e[4] as f32)
                        }
                        None => {
                            warn!(
                                "occupant {player_id} of jar {} could not be relocated: no fallback jar",
                                old.old_jar
                            );
                            continue;
                        }
                    },
                };
            let online = player.is_some();
            state::with_sessions(|s| {
                s.insert(
                    player_id,
                    Session {
                        jar: new_jar,
                        pos: new_pos,
                        yaw: new_yaw,
                        pitch: new_pitch,
                        pending_until: online.then(|| now.saturating_add(RELOCATED_PENDING_TICKS)),
                    },
                );
            });
            if let Some(p) = player.as_ref()
                && !policy::teleport(server, p, &interior_world, new_pos, new_yaw, new_pitch)
            {
                warn!("relocation teleport of {player_id} to {new_pos:?} failed (world missing)");
            }
            debug!(
                "occupant {player_id} relocated {:?} -> jar {new_jar} {new_pos:?} (online={online})",
                pos
            );
            refresh.push(Some(new_jar));
            refresh.push(Some(old.old_jar));
        }
    }
    if !refresh.is_empty() {
        lore::request_refresh_many(&refresh);
    }
}

/// `Job::EndRelocation`: drops the relocating guard of `cell` (if still owned by `op`) after
/// teleporting any player still standing in the abandoned cell to their session position.
pub fn end_relocation(server: &Server, cell: i32, op: u64) {
    let owned = state::with_combine(|c| c.relocating.get(&cell) == Some(&op)).unwrap_or(false);
    if !owned {
        return;
    }
    let interior_world = interior::world_name();
    let pitch = interior::active_layout().pitch();
    for snap in tick::cached_players(server) {
        if snap.world_name != interior_world {
            continue;
        }
        let Some(bx) = floor_to_i32(snap.pos[0]) else {
            continue;
        };
        let Some(bz) = floor_to_i32(snap.pos[2]) else {
            continue;
        };
        if layout::index_at(bx, bz, pitch) != Some(cell) {
            continue;
        }
        // Still in the abandoned cell: bring them to the position their session now holds.
        let session = state::with_sessions(|s| s.get(snap.id).cloned()).flatten();
        let Some(player) = server.get_player_by_uuid(state::uuid_from_player_id(snap.id)) else {
            continue;
        };
        match session {
            Some(sess) => {
                warn!("player {} was still in abandoned cell {cell}; teleporting again", snap.id);
                let _ = policy::teleport(server, &player, &interior_world, sess.pos, sess.yaw, sess.pitch);
            }
            None => {
                if let Some((world, p, yaw, pitch)) = interior::service::default_world_spawn(server) {
                    let _ = policy::teleport(server, &player, &world, p, yaw, pitch);
                }
            }
        }
    }
    state::with_combine(|c| {
        if c.relocating.get(&cell) == Some(&op) {
            c.relocating.remove(&cell);
        }
    });
}

/// Whether the exact interior-world position `pos` lies in an abandoned cell whose occupants are
/// being relocated (Plan 06 C2). One `HashMap::is_empty` test when nothing is relocating.
#[must_use]
pub fn is_relocating_position(pos: [f64; 3]) -> bool {
    let any = state::with_combine(|c| !c.relocating.is_empty()).unwrap_or(false);
    if !any {
        return false;
    }
    let (Some(bx), Some(bz)) = (floor_to_i32(pos[0]), floor_to_i32(pos[2])) else {
        return false;
    };
    let pitch = interior::active_layout().pitch();
    let Some(cell) = layout::index_at(bx, bz, pitch) else {
        return false;
    };
    state::with_combine(|c| c.relocating.contains_key(&cell)).unwrap_or(false)
}

/// Whether operation `op_id` has not completed (or been aborted) yet.
#[must_use]
pub fn is_pending(op_id: u64) -> bool {
    state::with_combine(|c| c.ops.contains_key(&op_id)).unwrap_or(false)
}

/// Number of operations currently pending (selftest / diagnostics).
#[must_use]
pub fn pending_count() -> usize {
    state::with_combine(|c| c.ops.len()).unwrap_or(0)
}

fn floor_to_i32(v: f64) -> Option<i32> {
    if !v.is_finite() {
        return None;
    }
    let f = v.floor();
    if f < f64::from(i32::MIN) || f > f64::from(i32::MAX) {
        return None;
    }
    #[allow(clippy::cast_possible_truncation)]
    Some(f as i32)
}
