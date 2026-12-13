//! Sneak-breaking one part of a multi-part jar detaches it as its own jar item
//! (spec03 §A.32 `detachPart` / `applyDetachment`, Plan 06 B).
//!
//! Called from `Job::AfterBreak` (the clicked glass block has already been removed by vanilla).
//! Like attach, nothing is copied between cells: the remaining jar (same id) and the detached
//! jar (new id) get records in NEW cells and one compose job each composes the old snapshot into
//! them. Both jobs share a countdown (`pendingCopies = 2`); the completion lives in
//! [`crate::combine`].
//!
//! Fixes the Java hole of spec03 Part D #26: when planning fails (or the record changed) the
//! vanilla-broken glass block is **restored** before anything else happens.

use pumpkin_plugin_api::{Player, Server};
use tracing::{debug, warn};
use wiaj_core::face::Face;
use wiaj_core::planner::{self, CombinationPlanner, DetachmentPlan};
use wiaj_core::record::JarRecord;
use wiaj_core::relocate::RelocTarget;

use wiaj_core::pending_ops::{OpData, PendingOpRecord};

use crate::combine::{self, OldCell, OpKind, PendingOp};
use crate::interior::content::{self, ComposeSource};
use crate::interior::scanner;
use crate::listener::break_::{clear_glass_positions, restore_glass};
use crate::text::{self, msg};
use crate::{drop, hooks, items, lore, state};

/// `detachPart(player, oldJar, clicked)` (spec03 §A.32 steps 1-4) followed by
/// `applyDetachment`.
pub async fn detach_part(server: &Server, player: Option<&Player>, jar: &JarRecord, pos: [i32; 3]) {
    let Some(world) = crate::worlds::by_key(server, jar.world()) else {
        return;
    };
    let fail = async |message: Option<&str>| {
        // Put the vanilla-broken glass block back (Plan 06 B1).
        restore_glass(&world, pos).await;
        if let (Some(p), Some(m)) = (player, message) {
            text::send_player(p, m);
        }
    };

    // 1 (plan 19: the broken block is an outside block; the plan works on interior cells)
    let Some(clicked_cell) = planner::interior_cell_at(jar, pos) else {
        fail(None).await;
        return;
    };
    let cell = [clicked_cell.x, clicked_cell.y, clicked_cell.z];
    // 2
    if !hooks::reserve(jar.id(), None) {
        fail(Some(msg::JAR_ALREADY_BEING_CHANGED)).await;
        return;
    }
    // 3
    let plan: Option<DetachmentPlan> =
        match CombinationPlanner::detach(jar, cell[0], cell[1], cell[2]) {
            Ok(plan) => plan,
            Err(err) => {
                warn!("Could not calculate jar detachment: {err}");
                None
            }
        };
    // 4 / applyDetachment step 1: no plan or the record changed -> silent release (+ restore).
    let unchanged = state::with_repo(|r| r.by_id(jar.id()) == Some(jar)).unwrap_or(false);
    let Some(plan) = plan.filter(|_| unchanged) else {
        debug!("detach of jar {} at {pos:?}: no plan or record changed", jar.id());
        hooks::release(jar.id(), None);
        fail(None).await;
        return;
    };
    if state::with_repo(|r| r.is_poisoned()).unwrap_or(true) {
        hooks::release(jar.id(), None);
        fail(Some(msg::STORAGE_UNAVAILABLE)).await;
        return;
    }

    // An occupied jar is brought up to date before its record points at the new cell.
    if scanner::is_occupied(jar.id()) {
        scanner::final_pass_for_jar(server, jar.id());
    }

    // Step 2: the remaining jar keeps the id in a new cell; step 3: the detached part becomes a
    // carried jar with a new id and a new cell, owned by the old jar's owner.
    let part = plan.detached_part;
    let detached_id = state::random_jar_id(); // host call: never inside the repository lock
    // Plan 19 §2.7: both jars keep the rotation, so each footprint is where its cells stand now.
    let (Some(remaining_origin), Some(detached_origin)) = (
        planner::outside_min_of_cells(jar, &plan.remaining_cells),
        planner::outside_min_of_cells(jar, &plan.detached_cells),
    ) else {
        hooks::release(jar.id(), None);
        fail(None).await;
        return;
    };
    // The detached part's front faces the detaching player (interior frame).
    let detached_front = match player {
        Some(p) => Some(jar.rotation().inverse().apply_face(Face::from_yaw(p.get_yaw()).opposite())),
        None => jar.front(),
    };
    let created = state::with_repo(|r| {
        let remaining = r.replace_in_new_cell(
            jar,
            jar.world(),
            remaining_origin[0],
            remaining_origin[1],
            remaining_origin[2],
            plan.remaining_portal,
            plan.remaining_portal_x,
            plan.remaining_portal_y,
            plan.remaining_portal_z,
            &plan.remaining,
            true,
        )?;
        let detached = r
            .create_carried(
                detached_id,
                jar.owner(),
                jar.world(),
                detached_origin[0],
                detached_origin[1],
                detached_origin[2],
                plan.detached_portal,
                plan.detached_portal_x,
                plan.detached_portal_y,
                plan.detached_portal_z,
                jar.scale(),
                &plan.detached,
            )
            .and_then(|d| d.with_rotation(jar.rotation(), detached_front))
            .map(|d| {
                r.put(d.clone());
                d
            });
        match detached {
            Ok(d) => Ok((remaining, d)),
            Err(e) => {
                r.put(jar.clone()); // restore the old record (the consumed cell index stays burnt)
                Err(e)
            }
        }
    });
    let (remaining, detached) = match created {
        Some(Ok(pair)) => pair,
        Some(Err(err)) => {
            warn!("Could not create the detached jar records: {err}");
            hooks::release(jar.id(), None);
            fail(Some(msg::STORAGE_UNAVAILABLE)).await;
            return;
        }
        None => {
            hooks::release(jar.id(), None);
            fail(None).await;
            return;
        }
    };
    // The detached jar must not be placed/entered before its snapshot is composed.
    let _ = hooks::reserve_extra(detached.id());

    let old_geo = combine::geo_of(jar);
    let remaining_cells: Vec<_> = plan.remaining_cells.iter().copied().collect();
    let detached_cells: Vec<_> = plan.detached_cells.iter().copied().collect();
    let remaining_offset = [
        plan.shift_x.wrapping_neg(),
        plan.shift_y.wrapping_neg(),
        plan.shift_z.wrapping_neg(),
    ];
    let detached_offset = [
        part.x().wrapping_neg(),
        part.y().wrapping_neg(),
        part.z().wrapping_neg(),
    ];
    let remaining_geo = combine::geo_of(&remaining);
    let detached_geo = combine::geo_of(&detached);

    let rollback = async |reason: &str| {
        warn!("jar detachment of {} rolled back: {reason}", jar.id());
        let _ = state::with_repo(|r| {
            r.remove(detached.id());
            r.put(jar.clone());
        });
        content::forget_cell(remaining.cell());
        content::forget_cell(detached.cell());
        hooks::release_all(&[jar.id(), detached.id()]);
        fail(Some(msg::STORAGE_UNAVAILABLE)).await;
    };

    let Some(op_id) = combine::begin(PendingOp {
        kind: OpKind::Detach {
            old: jar.clone(),
            remaining: remaining.clone(),
            detached: detached.clone(),
        },
        old_cells: vec![OldCell {
            old_jar: jar.id(),
            old_cell: jar.cell(),
            old_geo: old_geo.clone(),
            targets: vec![
                RelocTarget {
                    jar: remaining.id(),
                    new_geo: remaining_geo.clone(),
                    offset_cells: remaining_offset,
                    cells: plan.remaining_cells.clone(),
                },
                RelocTarget {
                    jar: detached.id(),
                    new_geo: detached_geo.clone(),
                    offset_cells: detached_offset,
                    cells: plan.detached_cells.clone(),
                },
            ],
        }],
        tokens_left: 0,
        // An occupant that maps into no part ends up in the remaining jar.
        fallback: remaining.id(),
        record: Some(PendingOpRecord {
            op: 0,
            data: OpData::Detach {
                old: jar.clone(),
                remaining: remaining.clone(),
                detached: detached.clone(),
                remaining_offset,
                detached_offset,
            },
        }),
    }) else {
        rollback("plugin state unavailable").await;
        return;
    };

    // Two compose jobs share a countdown (`pendingCopies = 2`).
    for (cell_id, geo, offset, cells) in [
        (detached.cell(), detached_geo, detached_offset, detached_cells),
        (remaining.cell(), remaining_geo, remaining_offset, remaining_cells),
    ] {
        let sources = [ComposeSource {
            cell: jar.cell(),
            jar_id: None, // the final pass already ran above
            source_geo: old_geo.clone(),
            offset_cells: offset,
            cells,
        }];
        match content::compose_into(server, cell_id, geo, &sources) {
            Ok(token) => combine::register_token(op_id, token),
            Err(err) => {
                let _ = combine::abort(op_id);
                rollback(&format!("compose job failed: {err}")).await;
                return;
            }
        }
    }

    // Step 4: every detached cell becomes air (no physics).
    clear_glass_positions(
        &world,
        jar.world(),
        plan.detached_cells.iter().map(|&c| planner::outside_block_of_cell(jar, c)),
    ).await;
    // Step 5.
    hooks::preview::remove(jar.id());

    // Step 7: the detached jar item (no occupant names, no custom name) drops at the clicked
    // block, centred like the whole-jar pickup (the Java spec drops at the block corner).
    let drop_pos = [
        f64::from(pos[0]) + 0.5,
        f64::from(pos[1]) + 0.5,
        f64::from(pos[2]) + 0.5,
    ];
    let item_id = detached.id();
    let item_assembly = detached.interior_assembly().clone();
    let item_scale = detached.scale();
    drop::drop_or_fallback(server, player, jar.world(), drop_pos, true, async move || {
        items::make_jar(Some(item_id), &item_assembly, item_scale, &[], None).await
    }).await;
    lore::request_refresh(remaining.id());
    // Step 8.
    if let Some(p) = player {
        text::send_player(p, msg::JAR_PART_DETACHED);
    }
    debug!(
        "jar {} detach started: remaining -> cell {}, detached {} -> cell {}",
        jar.id(),
        remaining.cell(),
        detached.id(),
        detached.cell()
    );
}
