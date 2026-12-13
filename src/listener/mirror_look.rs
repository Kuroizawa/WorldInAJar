//! What other players see of a mirrored player changes (plan 17 phase 5): sneak, sprint, glide,
//! swim, arm swing and held item. Every handler is non-blocking and makes no host call beyond
//! reading the player's id: it only marks the player for the mirror tick
//! (`preview::mirrors::note_*`), which reads the player again within its budget. Nothing happens
//! for a player without a mirror.
//!
//! The pose itself (`entity-pose-change`) is not listened to: it fires blocking for every pose
//! change of every entity on the server. The player's pose follows the events above (sneak →
//! crouch, swim, glide); a pose without an event (crawling under a slab, sleeping) is caught by
//! the periodic property refresh.

use pumpkin_plugin_api::common::Hand;
use pumpkin_plugin_api::events::{
    EntityToggleGlideEvent, EntityToggleSwimEvent, EventHandler, EventPriority, PlayerAnimationEvent,
    PlayerItemHeldEvent, PlayerToggleSneakEvent, PlayerToggleSprintEvent,
};
use pumpkin_plugin_api::{Context, Server};

use crate::preview::mirrors;
use crate::state;

/// Registers the handlers (all non-blocking).
pub fn register_events(context: &Context) -> Result<(), String> {
    context.register_event_handler::<PlayerToggleSneakEvent, _>(LookHandler, EventPriority::Lowest, false);
    context.register_event_handler::<PlayerToggleSprintEvent, _>(LookHandler, EventPriority::Lowest, false);
    context.register_event_handler::<EntityToggleGlideEvent, _>(LookHandler, EventPriority::Lowest, false);
    context.register_event_handler::<EntityToggleSwimEvent, _>(LookHandler, EventPriority::Lowest, false);
    context.register_event_handler::<PlayerAnimationEvent, _>(LookHandler, EventPriority::Lowest, false);
    context.register_event_handler::<PlayerItemHeldEvent, _>(LookHandler, EventPriority::Lowest, false);
    Ok(())
}

struct LookHandler;

impl EventHandler<PlayerToggleSneakEvent> for LookHandler {
    async fn handle(&self, _server: Server, ev: pumpkin_plugin_api::events::EventRef<'_, PlayerToggleSneakEvent>) {
        if let Ok(e) = ev.get() {
            mirrors::note_look_event(state::player_id_from_uuid(e.player.get_id()));
        }
    }
}

impl EventHandler<PlayerToggleSprintEvent> for LookHandler {
    async fn handle(&self, _server: Server, ev: pumpkin_plugin_api::events::EventRef<'_, PlayerToggleSprintEvent>) {
        if let Ok(e) = ev.get() {
            mirrors::note_look_event(state::player_id_from_uuid(e.player.get_id()));
        }
    }
}

impl EventHandler<EntityToggleGlideEvent> for LookHandler {
    async fn handle(&self, _server: Server, ev: pumpkin_plugin_api::events::EventRef<'_, EntityToggleGlideEvent>) {
        if let Ok(e) = ev.get() {
            mirrors::note_entity_look_event(e.entity_id);
        }
    }
}

impl EventHandler<EntityToggleSwimEvent> for LookHandler {
    async fn handle(&self, _server: Server, ev: pumpkin_plugin_api::events::EventRef<'_, EntityToggleSwimEvent>) {
        if let Ok(e) = ev.get() {
            mirrors::note_entity_look_event(e.entity_id);
        }
    }
}

impl EventHandler<PlayerAnimationEvent> for LookHandler {
    async fn handle(&self, _server: Server, ev: pumpkin_plugin_api::events::EventRef<'_, PlayerAnimationEvent>) {
        if let Ok(e) = ev.get() {
            let hand = if e.animation_type == "ArmSwingOff" { Hand::Left } else { Hand::Right };
            mirrors::note_swing(state::player_id_from_uuid(e.player.get_id()), hand);
        }
    }
}

impl EventHandler<PlayerItemHeldEvent> for LookHandler {
    async fn handle(&self, _server: Server, ev: pumpkin_plugin_api::events::EventRef<'_, PlayerItemHeldEvent>) {
        if let Ok(e) = ev.get() {
            mirrors::note_held_item(state::player_id_from_uuid(e.player.get_id()));
        }
    }
}
