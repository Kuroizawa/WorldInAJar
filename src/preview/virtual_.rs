//! The virtual display layer on the Pumpkin side (Plan 09 B): entity payloads, the packets built
//! from them, and the per-tick send phase.
//!
//! Virtual entities exist only on the client: they are sent per viewer as raw packets through
//! `JavaPlayer::send_packet` and never spawned in a world. The bookkeeping lives in
//! [`wiaj_core::preview::Layer`] (natively tested); this module turns its output into packets.
//! Only packet variants the host really serializes are used (`CSpawnEntity`,
//! `CSetEntityMetadata`, `CRemoveEntities`).

use std::collections::HashMap;
use std::collections::hash_map::Entry;
use std::sync::Arc;

use pumpkin_plugin_api::Server;
use pumpkin_plugin_api::java_packets::{CRemoveEntities, CSetEntityMetadata, CSpawnEntity, ClientboundPacket};
use pumpkin_plugin_api::player::JavaPlayer;
use pumpkin_plugin_api::uuid::Uuid;
use tracing::debug;
use wiaj_core::ids::{JarId, PlayerId};
use wiaj_core::preview::Out;
use wiaj_core::preview::content_display::SIGN_LINE_WIDTH;
use wiaj_core::preview::wire::{
    self, BlockDisplaySpec, ItemSpec, Light, QUAD_TEXT, QuadSpec, R_ITEM_DISPLAY, R_TEXT_DISPLAY, TextSpec,
    block_change_metadata, block_display_metadata, block_display_spawn, display_spawn, item_change_metadata,
    item_metadata, quad_change_metadata, quad_metadata, text_change_metadata, text_metadata, translation_metadata,
};

use crate::state::{self, PreviewState};
use crate::tick::{self, Budget};

/// Units one viewer may use per round-robin turn of the send phase (16 spawns).
const SEND_QUANTUM: u32 = 32;

/// Which scene of a jar a virtual entity belongs to (a player can be an exterior viewer of one
/// jar and an interior viewer of another at the same time: a jar inside a jar).
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
pub enum SceneId {
    /// The miniature of the jar's interior (plan 09).
    Exterior(JarId),
    /// The outside world seen from inside the jar (plan 10).
    Interior(JarId),
}

/// What a virtual entity is.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum EntityKind {
    /// One block of the miniature.
    Block,
    /// The portal face; its translation depends on the side the viewer stands on.
    Portal,
    /// A fluid quad (plan 18 §3.3): a text display showing only its background rectangle.
    Quad,
    /// A content's text (plan 18 §3.6.2, sign text): a text display showing `payload`.
    Text,
    /// A content's item (plan 18 §3.6.2: head, banner, pot, campfire item, lectern book): an
    /// item display of the item stack `payload` in display context `state`.
    Item,
}

/// Payload of one virtual block display.
#[derive(Clone, Debug)]
pub struct EntityData {
    /// Block or portal face.
    pub kind: EntityKind,
    /// Entity position.
    pub pos: [f64; 3],
    /// Runtime block state id; the display context of an [`EntityKind::Item`].
    pub state: u16,
    /// Translation (variant 0 for a portal: the viewer is behind the door plane).
    pub translation: [f32; 3],
    /// Translation of the portal for viewers on the door side (variant 1).
    pub inset_translation: [f32; 3],
    /// Scale.
    pub scale: [f32; 3],
    /// Brightness override (Plan 17); `None` = the client's light at `pos`.
    pub light: Option<Light>,
    /// Left rotation `(x, y, z, w)` (a quad's facing; identity for blocks).
    pub rotation: [f32; 4],
    /// Background colour of a quad (ARGB); unused for blocks.
    pub argb: u32,
    /// The text component of a [`EntityKind::Text`] display (network NBT), the item stack of an
    /// [`EntityKind::Item`].
    pub payload: Option<Arc<Vec<u8>>>,
}

/// An empty item stack (count 0): what an item display without a payload shows.
const EMPTY_STACK: [u8; 1] = [0];

/// The identity rotation.
pub const NO_ROTATION: [f32; 4] = [0.0, 0.0, 0.0, 1.0];

impl EntityData {
    /// Wire spec for `variant` (only the portal has two).
    #[must_use]
    pub fn spec(&self, variant: u8) -> BlockDisplaySpec {
        let translation = if self.kind == EntityKind::Portal && variant == 1 {
            self.inset_translation
        } else {
            self.translation
        };
        BlockDisplaySpec {
            pos: self.pos,
            state: self.state,
            translation,
            scale: self.scale,
            brightness: self.light,
            rotation: self.rotation,
        }
    }

    /// Wire spec of a quad.
    #[must_use]
    pub const fn quad_spec(&self) -> QuadSpec {
        QuadSpec {
            pos: self.pos,
            translation: self.translation,
            rotation: self.rotation,
            scale: self.scale,
            argb: self.argb,
            brightness: self.light,
        }
    }

    /// Wire spec of a content text display.
    #[must_use]
    pub fn text_spec(&self) -> TextSpec<'_> {
        TextSpec {
            translation: self.translation,
            rotation: self.rotation,
            scale: self.scale,
            brightness: self.light,
            component: self.payload.as_deref().map_or(&QUAD_TEXT[..], Vec::as_slice),
            line_width: SIGN_LINE_WIDTH,
        }
    }

    /// Wire spec of a content item display.
    #[must_use]
    pub fn item_spec(&self) -> ItemSpec<'_> {
        ItemSpec {
            translation: self.translation,
            rotation: self.rotation,
            scale: self.scale,
            brightness: self.light,
            stack: self.payload.as_deref().map_or(&EMPTY_STACK[..], Vec::as_slice),
            context: u8::try_from(self.state).unwrap_or(0),
        }
    }

    /// World-space centre of the drawn box (distance sorting only).
    #[must_use]
    pub fn center(&self) -> [f64; 3] {
        // The half extent of a block display, turned with its left rotation (plan 19: a turned
        // jar's displays carry a quarter-turn rotation; identity leaves it exactly as before).
        let half = |i: usize| -> f64 {
            if matches!(self.kind, EntityKind::Quad | EntityKind::Text | EntityKind::Item) {
                0.0
            } else {
                f64::from(self.scale.get(i).copied().unwrap_or(1.0)) * 0.5
            }
        };
        let h = wiaj_core::preview::transform::rotate_by_quaternion(self.rotation, [half(0), half(1), half(2)]);
        let c = |i: usize| -> f64 {
            let p = self.pos.get(i).copied().unwrap_or(0.0);
            let t = self.translation.get(i).copied().unwrap_or(0.0);
            p + f64::from(t) + h.get(i).copied().unwrap_or(0.0)
        };
        [c(0), c(1), c(2)]
    }
}

fn uuid_of(id: i32) -> Uuid {
    let (high, low) = wire::entity_uuid(id);
    Uuid { high, low }
}

// UPSTREAM E6: no per-player entity visibility: client-only packets (missing)
/// The *Add Entity* + *Set Entity Data* packets of entity `id` (used by the send phase and the
/// `preview_wire_golden` selftest).
#[must_use]
pub fn spawn_packets(id: i32, data: &EntityData, variant: u8) -> [ClientboundPacket; 2] {
    let spec = data.spec(variant);
    let (f, metadata) = match data.kind {
        EntityKind::Quad => (display_spawn(id, R_TEXT_DISPLAY, spec.pos), quad_metadata(&data.quad_spec())),
        EntityKind::Text => (display_spawn(id, R_TEXT_DISPLAY, spec.pos), text_metadata(&data.text_spec())),
        EntityKind::Item => (display_spawn(id, R_ITEM_DISPLAY, spec.pos), item_metadata(&data.item_spec())),
        EntityKind::Block | EntityKind::Portal => (block_display_spawn(id, spec.pos), block_display_metadata(&spec)),
    };
    [
        ClientboundPacket::CSpawnEntity(CSpawnEntity {
            entity_id: f.entity_id,
            entity_uuid: uuid_of(id),
            r_type: f.r_type,
            position: (f.position[0], f.position[1], f.position[2]),
            velocity: f.velocity.to_owned(),
            pitch: f.pitch,
            yaw: f.yaw,
            head_yaw: f.head_yaw,
            data: f.data,
        }),
        ClientboundPacket::CSetEntityMetadata(CSetEntityMetadata { entity_id: id, metadata }),
    ]
}

// UPSTREAM P2: entity metadata as hand-written bytes (missing)
/// The *Set Entity Data* packet of an in-place update.
#[must_use]
pub fn meta_packet(id: i32, data: &EntityData, variant: u8) -> ClientboundPacket {
    let metadata = match data.kind {
        EntityKind::Block => block_change_metadata(data.state, data.light),
        EntityKind::Portal => translation_metadata(data.spec(variant).translation),
        EntityKind::Quad => quad_change_metadata(data.argb, data.light),
        EntityKind::Text => text_change_metadata(data.payload.as_deref().map_or(&QUAD_TEXT[..], Vec::as_slice), data.light),
        EntityKind::Item => item_change_metadata(data.payload.as_deref().map_or(&EMPTY_STACK[..], Vec::as_slice), data.light),
    };
    ClientboundPacket::CSetEntityMetadata(CSetEntityMetadata {
        entity_id: id,
        metadata,
    })
}

// UPSTREAM P1 (kept, plan 16 phase 4): teleport/attributes/equipment packets are dropped by the host;
// `send-raw-packet` sends untranslated bytes (`net/java/mod.rs:609-620`): typed packets only
async fn send(java: &JavaPlayer, packet: ClientboundPacket) {
    java.send_packet(packet).await;
}

/// Records `n` host calls made by a preview phase.
pub fn note_host_calls(n: u64) {
    state::with_preview(|p| p.host_calls = p.host_calls.saturating_add(n));
}

/// Tick phase: sends queued preview packets within `performance.packets-per-tick`.
pub async fn tick_send(server: &Server, _budget: &mut Budget) {
    let packets = u32::try_from(state::config().performance.packets_per_tick.max(1)).unwrap_or(512);
    send_pass(server, packets).await;
}

/// `on_unload`: removes every scene and delivers the removes at once, so viewers are not left
/// with orphaned displays.
pub async fn flush_all(server: &Server) {
    state::with_preview(|p| {
        super::exterior::drop_all_scenes(p);
        super::interior::drop_all(p);
    });
    send_pass(server, u32::MAX).await;
}

// UPSTREAM P3: packet sends are non-blocking, >64 MB pending disconnects: per-tick packet budget
/// Sends at most `packets` queued packets (see [`tick_send`]).
async fn send_pass(server: &Server, packets: u32) {
    if !state::with_preview(|p| p.layer.has_queued()).unwrap_or(false) {
        return;
    }
    let mut out: Vec<(PlayerId, Out<EntityData>)> = Vec::new();
    // Plan first, host calls later: the lock is released before the first `send_packet`.
    state::with_preview(|p| p.layer.drain(packets, SEND_QUANTUM, &mut out));
    if out.is_empty() {
        return;
    }
    let players = tick::cached_players(server);

    let mut handles: HashMap<PlayerId, Option<JavaPlayer>> = HashMap::new();
    let mut gone: Vec<PlayerId> = Vec::new();
    let mut sent: u32 = 0;
    let mut calls: u64 = 0;
    for (viewer, op) in out {
        if gone.contains(&viewer) {
            continue;
        }
        if let Entry::Vacant(slot) = handles.entry(viewer) {
            // World change is detected from the shared cache: the client forgot everything.
            let world_ok = {
                let viewer_world = state::with_preview(|p| p.layer.viewer_world(viewer).map(str::to_owned)).flatten();
                match (viewer_world, players.iter().find(|s| s.id == viewer)) {
                    (_, None) => false,
                    (Some(w), Some(s)) => w == s.world_name,
                    (None, Some(_)) => true,
                }
            };
            let handle = if world_ok {
                calls += 2;
                server
                    .get_player_by_uuid(state::uuid_from_player_id(viewer))
                    .and_then(|pl| pl.as_java())
            } else {
                None
            };
            if handle.is_none() {
                gone.push(viewer);
            }
            slot.insert(handle);
        }
        let Some(Some(java)) = handles.get(&viewer) else {
            continue;
        };
        match op {
            Out::Remove(ids) => {
                send(
                    java,
                    ClientboundPacket::CRemoveEntities(CRemoveEntities { entity_ids: ids }),
                )
                .await;
                sent = sent.saturating_add(1);
            }
            Out::Spawn { id, variant, data } => {
                for packet in spawn_packets(id, &data, variant) {
                    send(java, packet).await;
                }
                sent = sent.saturating_add(2);
            }
            Out::Meta { id, variant, data } => {
                send(java, meta_packet(id, &data, variant)).await;
                sent = sent.saturating_add(1);
            }
        }
    }
    calls += u64::from(sent);
    drop(handles);
    for viewer in gone {
        debug!("preview: viewer {viewer} left or changed world; dropping its preview state");
        super::forget_player(viewer, false);
    }
    state::with_preview(|p: &mut PreviewState| {
        p.host_calls = p.host_calls.saturating_add(calls);
        p.packets_sent = p.packets_sent.saturating_add(u64::from(sent));
        p.last_send_packets = sent;
    });
}
