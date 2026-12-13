//! Combining jars: sneak-right-click a placed jar with another jar in the main hand
//! (spec03 §A.31 `attach` / `applyAttachment` / `attachmentSpaceClear`, Plan 06 A).
//!
//! Java planned asynchronously and re-validated after the hop; planning is pure and tiny here
//! (`wiaj_core::planner`), so validation, planning and application run in one call. No block is
//! copied between cells: the combined jar gets a record in a NEW cell and
//! [`content::compose_into`] composes the old snapshots into that cell's snapshot; the chunk
//! generator materializes it later. The completion (`ComposeDone`) lives in [`crate::combine`].

use std::collections::HashMap;

use pumpkin_plugin_api::common::Hand;
use pumpkin_plugin_api::world::BlockPos;
use pumpkin_plugin_api::{ItemStack, Player, Server, World};
use tracing::{debug, warn};
use wiaj_core::assembly::JarAssembly;
use wiaj_core::face::Face;
use wiaj_core::ids::JarId;
use wiaj_core::planner::{self, AttachmentCandidate, CombinationPlanner};
use wiaj_core::record::JarRecord;
use wiaj_core::relocate::RelocTarget;

use wiaj_core::pending_ops::{OpData, PendingOpRecord};

use crate::combine::{self, OldCell, OpKind, PendingOp};
use crate::interior::content::{self, ComposeSource};
use crate::interior::{palette, scanner};
use crate::listener::no_physics_flags;
use crate::text::{self, msg};
use crate::{drop, hooks, interior, items, lore, state};

/// `ensureBuilt(id)` (spec03 §A.31): the interior world is ready and the jar is not reserved.
/// (A jar's cell is generator-built, so "built" needs no per-jar state.)
fn ensure_built(id: JarId) -> bool {
    interior::ready() && !hooks::is_reserved(id)
}

/// `attach(player, target, clicked, face, held)` (spec03 §A.31, validation steps 1-10 in order).
pub async fn attach(
    server: &Server,
    player: &Player,
    target: &JarRecord,
    clicked: [i32; 3],
    face: Face,
    held: &ItemStack,
) {
    // 1
    if !ensure_built(target.id()) {
        text::send_player(player, msg::TARGET_NOT_READY);
        return;
    }
    // 2
    let origin = target.outside_origin();
    let cell = [
        clicked[0].wrapping_sub(origin[0]),
        clicked[1].wrapping_sub(origin[1]),
        clicked[2].wrapping_sub(origin[2]),
    ];
    // Plan 19: the clicked block and face are in the outside frame: outside assembly and portal.
    if target.outside_assembly().contains(
        cell[0].wrapping_add(face.mod_x()),
        cell[1].wrapping_add(face.mod_y()),
        cell[2].wrapping_add(face.mod_z()),
    ) {
        text::send_player(player, msg::SIDE_ALREADY_JOINED);
        return;
    }
    // 3
    let outside_door = target.outside_door_cell();
    if target.outside_door_face() == Some(face) && [outside_door.x, outside_door.y, outside_door.z] == cell {
        text::send_player(player, msg::REMOVE_PORTAL_BEFORE_ATTACH);
        return;
    }
    // 4
    let source_id = items::jar_id(held).await;
    let source: Option<JarRecord> =
        source_id.and_then(|id| state::with_repo(|r| r.by_id(id).cloned()).flatten());
    if source_id.is_some()
        && source
            .as_ref()
            .is_none_or(|s| s.placed() || s.id() == target.id())
    {
        text::send_player(player, msg::CANNOT_ATTACH);
        return;
    }
    // 5: a blank (id-less) jar item contributes only its assembly.
    let blank_assembly: Option<JarAssembly> = if source.is_none() {
        items::jar_assembly(held).await
    } else {
        None
    };
    let source_interior: JarAssembly = match (source.as_ref(), blank_assembly.as_ref()) {
        (Some(s), _) => s.interior_assembly().clone(),
        (None, Some(a)) => a.clone(),
        (None, None) => return, // silent
    };
    // Plan 19 §2.7: the held jar takes the placed jar's rotation; the planner works with the
    // assembly as it will stand outside (normalised).
    let source_assembly = match planner::turned_source_assembly(target, &source_interior) {
        Ok(a) => a,
        Err(err) => {
            warn!("Could not turn the held jar's assembly: {err}");
            return;
        }
    };
    // 6
    if let Some(s) = source.as_ref()
        && s.scale() != target.scale()
    {
        text::send_player(player, msg::DIFFERENT_SCALES);
        return;
    }
    // 7
    if let Some(s) = source.as_ref()
        && !ensure_built(s.id())
    {
        text::send_player(player, msg::HELD_NOT_READY);
        return;
    }
    // 8
    if !hooks::reserve(target.id(), source_id) {
        text::send_player(player, msg::ONE_BEING_CHANGED);
        return;
    }

    // 9 + 10: limits (live config / active layout) and the pure planner.
    let layout = interior::active_layout();
    let maximum = state::config().maximum_combined_size();
    let maximum_interior_size = layout.maximum_interior_size();
    // UPSTREAM C7 (replaced, plan 16 phase 4): the interior world's own height; the generator's
    // observed value while the world is not loaded.
    let interior_max_y = crate::worlds::by_key(server, &interior::world_name())
        .map_or_else(interior::generator::interior_max_y, |w| w.get_max_y());
    let maximum_interior_height = layout.maximum_interior_height(interior_max_y);
    let candidates: Vec<AttachmentCandidate> = match source_assembly.normalized() {
        Ok(normalized) => CombinationPlanner::attachment_candidates(
            target,
            clicked[0],
            clicked[1],
            clicked[2],
            face,
            &normalized,
            maximum,
            maximum_interior_size,
            maximum_interior_height,
        ),
        Err(err) => {
            warn!("Could not calculate jar attachment: {err}");
            Vec::new()
        }
    };
    debug!(
        "attach target={} source={source_id:?} face={} clicked={clicked:?}: {} candidate(s)",
        target.id(),
        face.name(),
        candidates.len()
    );

    // 11: apply (same call; no thread hop).
    let input = AttachInput {
        server,
        player,
        target,
        source,
        source_id,
        blank_assembly,
        source_assembly,
        source_interior,
        clicked,
        candidates,
    };
    apply_attachment(&input).await;
}

struct AttachInput<'a> {
    server: &'a Server,
    player: &'a Player,
    target: &'a JarRecord,
    source: Option<JarRecord>,
    source_id: Option<JarId>,
    blank_assembly: Option<JarAssembly>,
    /// The source as it will stand outside (turned by the target's rotation, normalised).
    source_assembly: JarAssembly,
    /// The source's own (interior-frame) assembly.
    source_interior: JarAssembly,
    clicked: [i32; 3],
    candidates: Vec<AttachmentCandidate>,
}

/// `applyAttachment` (spec03 §A.31 steps 1-13). Every failure path releases the reservation and
/// leaves records, snapshots, blocks and the held item exactly as they were.
async fn apply_attachment(input: &AttachInput<'_>) {
    let server = input.server;
    let player = input.player;
    let target = input.target;
    let source = &input.source;
    let source_id = input.source_id;
    let release = || hooks::release(target.id(), source_id);

    // Step 1: the held item still is that jar (the only re-validation that matters here).
    if !held_unchanged(player, source_id, input.blank_assembly.as_ref()).await {
        debug!("attach aborted: held item changed");
        release();
        return;
    }

    let world_name = target.world().to_owned();
    let Some(world) = crate::worlds::by_key(server, &world_name) else {
        release();
        return;
    };

    // Step 2: first candidate whose destination cells are free air in loaded chunks (R3). The
    // chunk and air tests are cached across candidates: neighbouring candidates overlap heavily.
    let mut space_cache = SpaceCache::default();
    let plan = input.candidates.iter().find(|c| {
        attachment_space_clear(
            &world,
            &input.source_assembly,
            [c.source_origin_x(), c.source_origin_y(), c.source_origin_z()],
            &mut space_cache,
        )
    });
    let Some(plan) = plan else {
        release();
        text::send_player(player, msg::DOES_NOT_FIT);
        return;
    };

    // Refuse everything with STORAGE_UNAVAILABLE before any mutation when the repository is
    // poisoned (cell allocation is disabled).
    if state::with_repo(|r| r.is_poisoned()).unwrap_or(true) {
        release();
        text::send_player(player, msg::STORAGE_UNAVAILABLE);
        return;
    }

    // Step 3: geometry (pure).
    // Plan 19 §2.7: planned in the outside frame, stored in the interior frame of the combined
    // jar (which keeps the target's rotation and front).
    let geometry = match planner::interior_attachment(target, source.as_ref(), &input.source_interior, plan) {
        Ok(g) => g,
        Err(err) => {
            warn!("Could not convert the attachment into the interior frame: {err}");
            release();
            text::send_player(player, msg::DOES_NOT_FIT);
            return;
        }
    };
    let (portal_face, portal_cell, adopted) = (geometry.portal, geometry.portal_cell, geometry.adopted);
    let offsets = &geometry;

    // An occupied target is brought up to date BEFORE its record points at the new cell (the
    // final pass resolves the cell through the repository).
    if scanner::is_occupied(target.id()) {
        scanner::final_pass_for_jar(server, target.id());
    }

    // Step 4: same id and owner, NEW cell, target's scale.
    let created = state::with_repo(|r| {
        r.replace_in_new_cell(
            target,
            target.world(),
            geometry.outside_min[0],
            geometry.outside_min[1],
            geometry.outside_min[2],
            portal_face,
            portal_cell[0],
            portal_cell[1],
            portal_cell[2],
            &geometry.assembly,
            true,
        )
    });
    let combined = match created {
        Some(Ok(rec)) => rec,
        Some(Err(err)) => {
            warn!("Could not create the combined jar record: {err}");
            release();
            text::send_player(player, msg::STORAGE_UNAVAILABLE);
            return;
        }
        None => {
            release();
            return;
        }
    };

    // Steps 5/11: compose the old snapshots into the new cell's snapshot.
    let target_cells: Vec<_> = target.interior_assembly().cells().to_vec();
    let mut sources = vec![ComposeSource {
        cell: target.cell(),
        // The final pass for the target already ran (above); its record now points elsewhere.
        jar_id: None,
        source_geo: combine::geo_of(target),
        offset_cells: offsets.target_offset,
        cells: target_cells.clone(),
    }];
    let mut old_cells = vec![OldCell {
        old_jar: target.id(),
        old_cell: target.cell(),
        old_geo: combine::geo_of(target),
        targets: vec![RelocTarget {
            jar: combined.id(),
            new_geo: combine::geo_of(&combined),
            offset_cells: offsets.target_offset,
            cells: target_cells.into_iter().collect(),
        }],
    }];
    if let Some(src) = source.as_ref() {
        let src_cells: Vec<_> = src.interior_assembly().cells().to_vec();
        sources.push(ComposeSource {
            cell: src.cell(),
            jar_id: Some(src.id()), // occupied sources get their final scan pass in compose_into
            source_geo: combine::geo_of(src),
            offset_cells: offsets.source_offset,
            cells: src_cells.clone(),
        });
        old_cells.push(OldCell {
            old_jar: src.id(),
            old_cell: src.cell(),
            old_geo: combine::geo_of(src),
            targets: vec![RelocTarget {
                jar: combined.id(),
                new_geo: combine::geo_of(&combined),
                offset_cells: offsets.source_offset,
                cells: src_cells.into_iter().collect(),
            }],
        });
    }

    let rollback = |reason: &str| {
        warn!("jar attachment of {} rolled back: {reason}", target.id());
        let _ = state::with_repo(|r| r.put(target.clone()));
        content::forget_cell(combined.cell());
        release();
        text::send_player(player, msg::STORAGE_UNAVAILABLE);
    };

    let Some(op_id) = combine::begin(PendingOp {
        kind: OpKind::Attach {
            target: target.clone(),
            combined: combined.clone(),
            source: source.clone(),
        },
        old_cells,
        tokens_left: 0,
        fallback: combined.id(),
        record: Some(PendingOpRecord {
            op: 0,
            data: OpData::Attach {
                target: target.clone(),
                combined: combined.clone(),
                source: source.clone(),
                target_offset: offsets.target_offset,
                source_offset: offsets.source_offset,
            },
        }),
    }) else {
        rollback("plugin state unavailable");
        return;
    };
    let token = match content::compose_into(server, combined.cell(), combine::geo_of(&combined), &sources)
    {
        Ok(token) => token,
        Err(err) => {
            let _ = combine::abort(op_id);
            rollback(&format!("compose job failed: {err}"));
            return;
        }
    };
    combine::register_token(op_id, token);

    // Step 8: the held jar is consumed only now that the record and the compose job exist (R9).
    if !held_unchanged(player, source_id, input.blank_assembly.as_ref()).await {
        let _ = combine::abort(op_id);
        rollback("held item changed before it could be consumed");
        return;
    }
    player.set_item_in_hand(Hand::Right, None).await;
    if !items::is_empty_stack(player.get_item_in_hand(Hand::Right).as_ref()).await {
        let _ = combine::abort(op_id);
        rollback("the held jar could not be consumed");
        return;
    }

    // Step 7 + 9.
    if let Some(src) = source.as_ref() {
        hooks::spectator::prepare_attachment(server, src, &combined, offsets.source_offset).await;
    }
    hooks::preview::remove(target.id());

    // Step 6: source footprint -> glass (no physics). Chunks were verified loaded in step 2.
    let source_origin = [plan.source_origin_x(), plan.source_origin_y(), plan.source_origin_z()];
    if let Some(glass) = palette::glass_state_id() {
        for c in input.source_assembly.cells() {
            let pos = [
                source_origin[0].wrapping_add(c.x),
                source_origin[1].wrapping_add(c.y),
                source_origin[2].wrapping_add(c.z),
            ];
            world.set_block_state(
                BlockPos {
                    x: pos[0],
                    y: pos[1],
                    z: pos[2],
                },
                glass,
                no_physics_flags(),
            ).await;
            hooks::preview::transport_block(&world_name, pos);
        }
    }

    // Step 10 + 12: the unused portal side of the source is returned at the clicked block.
    let return_portal_side = source.as_ref().is_some_and(JarRecord::has_portal) && !adopted;
    if return_portal_side {
        let drop_pos = [
            f64::from(input.clicked[0]) + 0.5,
            f64::from(input.clicked[1]) + 0.5,
            f64::from(input.clicked[2]) + 0.5,
        ];
        drop::drop_or_fallback(
            server,
            Some(player),
            &world_name,
            drop_pos,
            true,
            items::make_portal_side,
        ).await;
    }
    lore::request_refresh(combined.id());
    // Step 13.
    text::send_player(player, msg::JAR_ATTACHED);
    debug!(
        "jar {} attach started: new cell {} (old target cell {}), source {:?}, portal adopted={adopted}, portal side returned={return_portal_side}",
        combined.id(),
        combined.cell(),
        target.cell(),
        source_id
    );
}

/// The main hand still holds the same jar item (by id, or by assembly for a blank jar).
async fn held_unchanged(
    player: &Player,
    source_id: Option<JarId>,
    blank_assembly: Option<&JarAssembly>,
) -> bool {
    let Some(now) = player.get_item_in_hand(Hand::Right) else {
        return false;
    };
    if !items::is_jar(&now).await || items::jar_id(&now).await != source_id {
        return false;
    }
    match (source_id, blank_assembly) {
        (Some(_), _) => true,
        (None, Some(expected)) => items::jar_assembly(&now).await.as_ref() == Some(expected),
        (None, None) => false,
    }
}

/// Per-call caches for [`attachment_space_clear`] (R3: never kept across ticks).
#[derive(Default)]
struct SpaceCache {
    chunks: HashMap<(i32, i32), bool>,
    air: HashMap<[i32; 3], bool>,
}

/// `attachmentSpaceClear` (spec03 §A.31 step 2): every source cell's destination lies inside the
/// build height, in a loaded chunk (R3) and is air.
fn attachment_space_clear(
    world: &World,
    assembly: &JarAssembly,
    origin: [i32; 3],
    cache: &mut SpaceCache,
) -> bool {
    let min_y = world.get_min_y();
    let max_y = world.get_max_y();
    for c in assembly.cells() {
        let pos = [
            origin[0].wrapping_add(c.x),
            origin[1].wrapping_add(c.y),
            origin[2].wrapping_add(c.z),
        ];
        if pos[1] < min_y || pos[1] >= max_y {
            return false;
        }
        let is_air = match cache.air.get(&pos) {
            Some(&known) => known,
            None => {
                let chunk = (pos[0] >> 4, pos[2] >> 4);
                let loaded = *cache
                    .chunks
                    .entry(chunk)
                    .or_insert_with(|| world.is_chunk_loaded(chunk.0, chunk.1));
                let air = loaded
                    && palette::is_air(world.get_block_state_id(BlockPos {
                        x: pos[0],
                        y: pos[1],
                        z: pos[2],
                    }));
                cache.air.insert(pos, air);
                air
            }
        };
        if !is_air {
            return false;
        }
    }
    true
}
