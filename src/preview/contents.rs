//! Extra displays of block entity contents in both previews (plan 18 §3.6): which ones a scene
//! holds and the diff that brings the layer in line with a new list. Pure bookkeeping over the
//! layer (no host call); the previews decide what the list is.

use std::collections::{BTreeSet, HashMap};
use std::sync::Mutex;

use tracing::warn;
use wiaj_core::ids::PlayerId;
use wiaj_core::preview::Layer;
use wiaj_core::preview::content::Content;
use wiaj_core::preview::content_display::{ContentDisplay, Payload, unknown_item_names};
use wiaj_core::preview::form::ContentForm;

use crate::preview::virtual_::{EntityData, EntityKind, SceneId};

/// Item names already logged as unknown (plan 18 §5: once per name and server run).
static LOGGED_ITEMS: Mutex<BTreeSet<String>> = Mutex::new(BTreeSet::new());

/// Logs, once per name, the items of a drawn content that the id table does not know: they are
/// not drawn (the block keeps its own display).
pub fn note_unknown_items(form: &ContentForm, content: &Content) {
    let names = unknown_item_names(form, content);
    if names.is_empty() {
        return;
    }
    let fresh: Vec<String> = match LOGGED_ITEMS.lock() {
        Ok(mut seen) => names.into_iter().filter(|n| seen.insert(n.clone())).collect(),
        Err(_) => Vec::new(),
    };
    for name in fresh {
        warn!("Preview: item '{name}' is not in the item table of this build; that content is not drawn.");
    }
}

/// A content display: the block (scene-local position or offset) and the part of it.
pub type ContentKey = ([i32; 3], u8);

/// The content displays of one scene.
#[derive(Debug, Default)]
pub struct ContentEntities {
    map: HashMap<ContentKey, (i32, EntityData)>,
}

/// Whether two displays have the same placement (else the entity is replaced).
fn same_place(a: &EntityData, b: &EntityData) -> bool {
    a.kind == b.kind && a.pos == b.pos && a.translation == b.translation && a.rotation == b.rotation && a.scale == b.scale
}

impl ContentEntities {
    /// Whether there are none.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.map.is_empty()
    }

    /// Entity ids with their data (distance sorting of a viewer's spawns).
    pub fn entries(&self) -> impl Iterator<Item = (i32, &EntityData)> {
        self.map.values().map(|(id, d)| (*id, d))
    }

    /// Ids of the text displays.
    #[must_use]
    pub fn text_ids(&self) -> Vec<i32> {
        self.map.values().filter(|(_, d)| d.kind == EntityKind::Text).map(|(id, _)| *id).collect()
    }

    /// Ids of the displays that are not text.
    #[must_use]
    pub fn other_ids(&self) -> Vec<i32> {
        self.map.values().filter(|(_, d)| d.kind != EntityKind::Text).map(|(id, _)| *id).collect()
    }

    /// Brings the layer in line with `new`: gone keys are removed, new ones spawned (text to
    /// `text_viewers`, a subset of `viewers`, the rest to `viewers`), a changed text or light is
    /// one metadata packet, a moved display is replaced.
    pub fn apply(
        &mut self,
        layer: &mut Layer<PlayerId, SceneId, EntityData>,
        scene: SceneId,
        world: &str,
        new: Vec<(ContentKey, EntityData)>,
        viewers: &[PlayerId],
        text_viewers: &[PlayerId],
    ) {
        let mut wanted: HashMap<ContentKey, EntityData> = new.into_iter().collect();
        let mut removed: Vec<i32> = Vec::new();
        let mut changed: Vec<i32> = Vec::new();
        self.map.retain(|key, (id, data)| match wanted.get(key) {
            Some(want) if same_place(data, want) => {
                if data.payload != want.payload || data.light != want.light {
                    data.payload = want.payload.clone();
                    data.light = want.light;
                    if let Some(d) = layer.data_mut(*id) {
                        d.payload = want.payload.clone();
                        d.light = want.light;
                    }
                    changed.push(*id);
                }
                wanted.remove(key);
                true
            }
            _ => {
                removed.push(*id);
                false
            }
        });
        if !removed.is_empty() {
            for v in viewers {
                layer.hide(*v, scene, &removed);
            }
            for id in removed {
                layer.retire(id);
            }
        }
        for id in changed {
            for v in viewers {
                layer.meta(*v, scene, id, 0);
            }
        }
        let mut added: Vec<(i32, bool)> = Vec::new();
        let mut keys: Vec<ContentKey> = wanted.keys().copied().collect();
        keys.sort_unstable();
        for key in keys {
            let Some(data) = wanted.remove(&key) else { continue };
            let text = data.kind == EntityKind::Text;
            let Some(id) = layer.alloc(data.clone()) else {
                tracing::warn!("preview: ran out of virtual entity ids");
                break;
            };
            self.map.insert(key, (id, data));
            added.push((id, text));
        }
        if added.is_empty() {
            return;
        }
        let others: Vec<(i32, u8)> = added.iter().filter(|(_, t)| !t).map(|(id, _)| (*id, 0)).collect();
        let texts: Vec<(i32, u8)> = added.iter().filter(|(_, t)| *t).map(|(id, _)| (*id, 0)).collect();
        for v in viewers {
            layer.show(*v, world, scene, others.iter().copied());
        }
        for v in text_viewers {
            layer.show(*v, world, scene, texts.iter().copied());
        }
    }

    /// Shows the text displays to `viewer` (it came into the text range).
    pub fn show_texts(&self, layer: &mut Layer<PlayerId, SceneId, EntityData>, scene: SceneId, world: &str, viewer: PlayerId) {
        let ids = self.text_ids();
        if !ids.is_empty() {
            layer.show(viewer, world, scene, ids.into_iter().map(|id| (id, 0u8)));
        }
    }

    /// Hides the text displays from `viewer` (it left the text range).
    pub fn hide_texts(&self, layer: &mut Layer<PlayerId, SceneId, EntityData>, scene: SceneId, viewer: PlayerId) {
        let ids = self.text_ids();
        if !ids.is_empty() {
            layer.hide(viewer, scene, &ids);
        }
    }

    /// Every entity id (a dropped scene retires them).
    #[must_use]
    pub fn ids(&self) -> Vec<i32> {
        self.map.values().map(|(id, _)| *id).collect()
    }
}

/// The entity of a content display whose block-local placement maps through `map` (block-local
/// point to translation) and whose scale is multiplied by `u`.
#[must_use]
/// `turn` (plan 19) is composed with the display's own left rotation (`map` already turns the
/// position).
pub fn entity(
    pos: [f64; 3],
    d: &ContentDisplay,
    map: &dyn Fn([f64; 3]) -> [f32; 3],
    u: f64,
    turn: wiaj_core::rotation::Rotation,
) -> EntityData {
    let translation = map(d.point);
    let scale = [(d.scale[0] * u) as f32, (d.scale[1] * u) as f32, (d.scale[2] * u) as f32];
    let (kind, payload, state) = match &d.payload {
        Payload::Text(c) => (EntityKind::Text, Some(c.clone()), 0),
        Payload::Item { stack, context } => (EntityKind::Item, Some(stack.clone()), u16::from(*context)),
    };
    EntityData {
        kind,
        pos,
        state,
        translation,
        inset_translation: translation,
        scale,
        light: d.light,
        rotation: turn.compose_quaternion(d.rotation),
        argb: 0,
        payload,
    }
}
