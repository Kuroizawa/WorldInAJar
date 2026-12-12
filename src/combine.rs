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
use wiaj_core::pending_ops::{OpData, PendingOpRecord};
use wiaj_core::record::JarRecord;
use wiaj_core::relocate::{RelocTarget, relocate};
use wiaj_core::sessions::Session;

use crate::interior::content::{self, ComposeSource};
use crate::interior::policy;
use crate::tick::{self, Job};
use crate::{entities, hooks, interior, lore, state, storage};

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
    /// Journal entry (Plan 07 F): written to `pending_ops.json` by [`begin`] **before** the
    /// records can reach disk, removed when the operation completes or is rolled back. `None`
    /// for operations that need no crash recovery (selftest flows).
    pub record: Option<PendingOpRecord>,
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
    let (id, journaled) = state::with_combine(|c| {
        c.next_op = c.next_op.wrapping_add(1).max(1);
        let id = c.next_op;
        for old in &op.old_cells {
            c.relocating.insert(old.old_cell, id);
        }
        let journaled = if let Some(rec) = op.record.as_mut() {
            rec.op = id;
            c.journal.add(rec.clone());
            true
        } else {
            false
        };
        c.ops.insert(id, op);
        (id, journaled)
    })?;
    // Plan 07 F: durable before the (debounced) `jars.json` write can contain the new cells.
    if journaled {
        persist_journal();
    }
    Some(id)
}

/// Writes the journal (`pending_ops.json`) atomically; logs and carries on when that fails.
pub fn persist_journal() {
    let Some(json) = state::with_combine(|c| c.journal.to_json()) else {
        return;
    };
    if let Err(err) = storage::write_atomic(storage::PENDING_OPS_FILE, &json) {
        warn!("Could not write {}: {err}", storage::PENDING_OPS_FILE);
    }
}

/// Removes operation `op_id` from the journal and persists the change.
fn forget_journal_entry(op_id: u64) {
    let removed = state::with_combine(|c| c.journal.remove(op_id)).unwrap_or(false);
    if removed {
        persist_journal();
    }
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
    let aborted = abort_keep_journal(op_id);
    if aborted.is_some() {
        forget_journal_entry(op_id);
    }
    aborted
}

/// [`abort`] without touching the journal: a failed **recovery** keeps its entry so the next
/// start retries it.
fn abort_keep_journal(op_id: u64) -> Option<PendingOp> {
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
pub async fn on_compose_done(server: &Server, target_cell: i32, token: u64) -> bool {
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
            finish(server, &op).await;
            true
        }
    }
}

/// Completion of an operation (all compose jobs done).
async fn finish(server: &Server, op: &PendingOp) {
    // C1: occupants first; the old cells are only forgotten afterwards.
    relocate_occupants(server, op).await;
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
                hooks::spectator::placed(server, combined.id()).await;
                let _ = state::with_repo(|r| r.remove(src.id()));
                hooks::preview::remove(src.id());
                interior::destroy(server, src).await;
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
    // Plan 07 F: the operation is complete; its journal entry goes last.
    if let Some(rec) = &op.record {
        forget_journal_entry(rec.op);
    }
}

/// C1: moves every session (online or persisted) of the old cells to the new cell(s):
/// `new = old_local + offset_cells * scale + new_cell_min`.
async fn relocate_occupants(server: &Server, op: &PendingOp) {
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
        entities::relocate_cell(server, old).await;
        let rows: Vec<(PlayerId, Session)> = state::with_sessions(|s| {
            s.iter()
                .filter(|(_, sess)| sess.jar == old.old_jar)
                .map(|(p, sess)| (p, sess.clone()))
                .collect()
        })
        .unwrap_or_default();

        for (player_id, sess) in rows {
            // Recovery after a crash during completion: a session that already lies inside the
            // destination geometry of its own jar was relocated before the crash.
            let already_there = old.targets.iter().any(|t| {
                t.jar == sess.jar && t.new_geo.contains(sess.pos[0], sess.pos[1], sess.pos[2])
            });
            if already_there {
                continue;
            }
            let player = server.get_player_by_uuid(state::uuid_from_player_id(player_id));
            let (pos, yaw, pitch) = match player.as_ref() {
                Some(p) if crate::worlds::key_of(&p.get_world()) == interior_world => {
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
            if let Some(p) = player.as_ref() {
                if policy::teleport(server, p, &interior_world, new_pos, new_yaw, new_pitch).await {
                    // The new cell was written while nobody was near it and its chunks reach the
                    // client only now: the occupant stays frozen until the blocks around them
                    // were sent again, so they cannot fall through a floor their client lacks.
                    interior::materialize::note_forced_arrival(player_id, new_pos);
                } else {
                    warn!("relocation teleport of {player_id} to {new_pos:?} failed (world missing)");
                }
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
pub async fn end_relocation(server: &Server, cell: i32, op: u64) {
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
                if policy::teleport(server, &player, &interior_world, sess.pos, sess.yaw, sess.pitch).await {
                    interior::materialize::note_forced_arrival(snap.id, sess.pos);
                }
            }
            None => {
                if let Some((world, p, yaw, pitch)) = interior::service::default_world_spawn(server) {
                    let _ = policy::teleport(server, &player, &world, p, yaw, pitch).await;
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

// ---------------------------------------------------------------------------------------------
// Plan 07 F: crash recovery
// ---------------------------------------------------------------------------------------------

/// Outcome of [`recover`] for the log line and the selftest.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct RecoverySummary {
    /// Journaled operations found.
    pub found: usize,
    /// Operations whose records never reached disk (discarded).
    pub discarded: usize,
    /// Operations whose compose job had to be re-run.
    pub recomposed: usize,
    /// Operations that only needed their completion steps.
    pub completed: usize,
    /// Operations that could not be recovered now (kept for the next start).
    pub failed: usize,
    /// Id of the last operation registered by the recovery (selftest polling).
    pub last_op: Option<u64>,
}

/// Re-runs every journaled operation whose target snapshot is missing and completes the rest
/// (Plan 07 F). Call once in `on_load`, after the repository, sessions, cells directory and the
/// interior world are ready and the tick scheduler exists.
///
/// * An operation whose new records are **not** in the repository never took effect (the crash
///   happened before `jars.json` was written): the entry is dropped.
/// * Otherwise each target cell without a loadable snapshot is composed again from the old
///   snapshots (still on disk: they are only forgotten at completion); when every target has a
///   snapshot only the completion steps run (relocation of persisted sessions, forgetting the
///   old cells, removing the source record).
/// * A poisoned repository skips recovery entirely (the journal is kept).
pub async fn recover(server: &Server) -> RecoverySummary {
    let journal = state::with_combine(|c| c.journal.clone()).unwrap_or_default();
    recover_ops(server, journal.ops()).await
}

/// [`recover`] for an explicit list of journaled operations (the selftest must not touch
/// operations that are genuinely in flight).
pub async fn recover_ops(server: &Server, ops: &[PendingOpRecord]) -> RecoverySummary {
    let mut summary = RecoverySummary {
        found: ops.len(),
        ..RecoverySummary::default()
    };
    if ops.is_empty() {
        return summary;
    }
    if state::with_repo(|r| r.is_poisoned()).unwrap_or(true) {
        warn!(
            "{} operation(s) are journaled in {} but the jar repository is unavailable; recovery postponed",
            ops.len(),
            storage::PENDING_OPS_FILE
        );
        summary.failed = summary.found;
        return summary;
    }
    state::with_combine(|c| {
        let max = ops.iter().map(|o| o.op).max().unwrap_or(0);
        c.next_op = c.next_op.max(max);
    });
    for rec in ops {
        recover_one(server, rec, &mut summary).await;
    }
    info!(
        "pending operation recovery: {} found, {} discarded, {} recomposed, {} completed, {} failed",
        summary.found, summary.discarded, summary.recomposed, summary.completed, summary.failed
    );
    summary
}

async fn recover_one(server: &Server, rec: &PendingOpRecord, summary: &mut RecoverySummary) {
    // Did the new records reach `jars.json`?
    let switched: Vec<(JarId, i32)> = state::with_repo(|r| {
        rec.new_records()
            .into_iter()
            .filter(|(id, cell)| r.by_id(*id).is_some_and(|x| x.cell() == *cell))
            .collect()
    })
    .unwrap_or_default();
    if switched.is_empty() {
        info!("operation {} never took effect (records were not persisted); dropping it", rec.op);
        forget_journal_entry(rec.op);
        summary.discarded += 1;
        return;
    }

    let layout = interior::active_layout();
    let plans = rec.compose_plans(layout.stride, layout.gap, layout.base_y);
    let missing: Vec<_> = plans
        .iter()
        .filter(|p| switched.iter().any(|(id, _)| *id == p.target_jar))
        .filter(|p| !content::with_snapshot(p.target_cell, |s| s.is_some()))
        .collect();

    // Reserve the jars while the operation runs (no place / break / enter).
    for id in rec.reserved_ids() {
        let _ = hooks::reserve_extra(id);
    }
    // `begin` journals the operation under a fresh id and rewrites the file in one go: drop the
    // old entry from memory first so the file never lists the operation twice.
    state::with_combine(|c| c.journal.remove(rec.op));
    let Some(op_id) = begin(pending_op_from_record(rec, layout)) else {
        summary.failed += 1;
        return;
    };
    summary.last_op = Some(op_id);
    if missing.is_empty() {
        let done = state::with_combine(|c| c.ops.remove(&op_id)).flatten();
        if let Some(op) = done {
            finish(server, &op).await;
            summary.completed += 1;
        }
        return;
    }
    for plan in missing {
        let sources: Vec<ComposeSource> = plan
            .sources
            .iter()
            .map(|s| ComposeSource {
                cell: s.cell,
                jar_id: None,
                source_geo: s.geo.clone(),
                offset_cells: s.offset_cells,
                cells: s.cells.clone(),
            })
            .collect();
        match content::compose_into(server, plan.target_cell, plan.target_geo.clone(), &sources) {
            Ok(token) => register_token(op_id, token),
            Err(err) => {
                warn!("recovery of operation {} could not compose cell {}: {err}", rec.op, plan.target_cell);
                let _ = abort_keep_journal(op_id);
                hooks::release_all(&rec.reserved_ids());
                summary.failed += 1;
                return;
            }
        }
    }
    summary.recomposed += 1;
}

/// Rebuilds the in-memory [`PendingOp`] of a journaled operation.
#[must_use]
pub fn pending_op_from_record(rec: &PendingOpRecord, layout: wiaj_core::repo::LayoutConfig) -> PendingOp {
    let kind = match &rec.data {
        OpData::Attach {
            target,
            combined,
            source,
            ..
        } => OpKind::Attach {
            target: target.clone(),
            combined: combined.clone(),
            source: source.clone(),
        },
        OpData::Detach {
            old,
            remaining,
            detached,
            ..
        } => OpKind::Detach {
            old: old.clone(),
            remaining: remaining.clone(),
            detached: detached.clone(),
        },
    };
    let old_cells = rec
        .old_cell_plans(layout.stride, layout.gap, layout.base_y)
        .into_iter()
        .map(|p| OldCell {
            old_jar: p.old_jar,
            old_cell: p.old_cell,
            old_geo: p.old_geo,
            targets: p.targets,
        })
        .collect();
    PendingOp {
        kind,
        old_cells,
        tokens_left: 0,
        fallback: rec.fallback(),
        record: Some(rec.clone()),
    }
}
