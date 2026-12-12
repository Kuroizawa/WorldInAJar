//! Non-player entity handling when a structural change abandons a cell (Plan 06 C3, Plan 08 B3).
//!
//! Java moved every entity inside the source cell together with the block copy (spec02 §3.8.4
//! entity phase). Here a structural change allocates a **new cell**; players are relocated by
//! `combine::relocate_occupants`, and [`relocate_cell`] re-creates the **mobs** of the abandoned
//! cell at the mapped position of the new cell with the same capture / respawn code as the portal
//! transfers ([`crate::transfer::mobs`]): copy first (or a persisted deferred spawn when the new
//! chunk is not loaded), then remove and confirm the original.
//!
//! Limits (documented in `docs/TESTING.md`): only a **loaded** old cell can be seen — it is
//! loaded exactly when someone stands inside, which is the situation the plugin can observe;
//! mobs in an unloaded old cell stay behind in the abandoned cell. Mobs on the
//! `transfer.mob-blacklist` and mobs with passengers stay behind as well; non-mob entities
//! (items, armor stands' contents, vehicles) are not moved.

use pumpkin_plugin_api::Server;
use tracing::{debug, warn};
use wiaj_core::ids::PlayerId;
use wiaj_core::relocate::relocate;

use crate::combine::OldCell;
use crate::interior;
use crate::state;
use crate::transfer::mobs::{self, Dest, PhaseStats};

/// Mobs re-created per call.
const MAX_MOBS: usize = 64;

/// Re-creates the non-player living entities standing inside the abandoned cell `old` at the
/// matching position of the destination cell(s) (`wiaj_core::relocate::relocate`, the same
/// mapping as the occupants).
pub async fn relocate_cell(server: &Server, old: &OldCell) {
    let cfg = state::config();
    if !cfg.transfer.mobs {
        return;
    }
    let interior_name = interior::world_name();
    // The cell is only visible while an occupant stands in it: that occupant is the anchor of
    // the entity query.
    let occupants: Vec<PlayerId> = state::with_sessions(|s| {
        s.iter()
            .filter(|(_, sess)| sess.jar == old.old_jar)
            .map(|(p, _)| p)
            .collect()
    })
    .unwrap_or_default();
    let mut anchor = None;
    for pid in occupants {
        let Some(p) = server.get_player_by_uuid(state::uuid_from_player_id(pid)) else {
            continue;
        };
        if crate::worlds::key_of(&p.get_world()) != interior_name {
            continue;
        }
        let pos = p.get_position();
        if old.old_geo.contains(pos.0, pos.1, pos.2) {
            anchor = Some((p, pos));
            break;
        }
    }
    let Some((player, apos)) = anchor else {
        debug!("cell {} abandoned with nobody inside: mobs in it stay behind", old.old_cell);
        return;
    };
    let (min, max) = old.old_geo.block_bounds();
    let mut half = [1.0f64; 3];
    for axis in 0..3 {
        let a = [apos.0, apos.1, apos.2].get(axis).copied().unwrap_or(0.0);
        let lo = f64::from(min.get(axis).copied().unwrap_or(0));
        let hi = f64::from(max.get(axis).copied().unwrap_or(0)) + 1.0;
        if let Some(h) = half.get_mut(axis) {
            *h = ((a - lo).abs().max((hi - a).abs()) + 1.0).ceil().min(512.0);
        }
    }
    let anchor_entity = player.as_entity();
    let found = anchor_entity.get_nearby_entities(half[0], half[1], half[2]);
    let mut stats = PhaseStats::default();
    let now = state::current_tick();
    let mut moved = 0usize;
    for entity in &found {
        if moved >= MAX_MOBS {
            warn!("cell {}: only {MAX_MOBS} mobs were re-created", old.old_cell);
            break;
        }
        if matches!(
            entity.get_type(),
            pumpkin_plugin_api::EntityType::Player
                | pumpkin_plugin_api::EntityType::Item
                | pumpkin_plugin_api::EntityType::ExperienceOrb
        ) || !entity.is_living()
            || mobs::is_plugin_entity(entity)
        {
            continue;
        }
        let p = entity.get_position();
        if !old.old_geo.contains(p.0, p.1, p.2) {
            continue;
        }
        let Some((jar, new_pos)) = relocate(&old.old_geo, [p.0, p.1, p.2], &old.targets) else {
            continue;
        };
        let type_key = mobs::entity_type_key(entity.get_type());
        if wiaj_core::mob_blob::is_blacklisted(&cfg.transfer.mob_blacklist, &type_key) {
            continue;
        }
        if entity.get_vehicle().is_some() || !entity.get_passengers().is_empty() {
            continue;
        }
        let Some(cap) = mobs::capture(entity).await else {
            continue;
        };
        let dest = Dest {
            world: interior_name.clone(),
            pos: new_pos,
            yaw: entity.get_yaw(),
            pitch: entity.get_pitch(),
        };
        let ctx = mobs::Ctx {
            server,
            anchor: &anchor_entity,
            half,
            now,
        };
        if mobs::recreate(&ctx, entity, cap, &dest, &mut stats).await {
            moved += 1;
            debug!("mob {type_key} of cell {} re-created in jar {jar} at {new_pos:?}", old.old_cell);
        }
    }
}
