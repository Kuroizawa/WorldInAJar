# Raw packets and client-only ("virtual") entities

> **Written for plugin API v0.1 (Pumpkin 0.2.2+26.3).** The project now targets v0.2 (Pumpkin
> 0.3.0+26.4-26.70). Host *behaviour* described here still applies unless `../SKILL.md` section 0 or
> `docs/port/research/api-v0.2-migration.md` says otherwise. *Signatures* changed: async host calls
> need `.await` (all `item-stack` and `gui` methods, block writes, spawns, teleports, packet sends,
> permission checks), event handlers take `EventRef`, and callbacks are `async fn`.


> **When to read this.** Read it before you call `JavaPlayer::send_packet` or build client-only entities (block/text/item display, interaction, mannequin) for one player.
> Also read it before you write entity-metadata bytes, handle clicks on such entities, or register `PacketReceivedEvent`/`PacketSentEvent`.
> None of this can be tested here, because there is no Minecraft client. Everything that depends on client behaviour is UNVERIFIED, and wire formats come from the pinned source.
> Ids and indices are from `.reference/pumpkin/assets/*.json`, which generate `crates/pumpkin-data/src/generated/*.rs` (protocol 777, MC 26.3).
> Labels: [RUN] executed, [COMPILED] compiles, [SRC] source reading, UNVERIFIED not confirmed.

## 1. Sending packets

```rust,ignore
// pumpkin_plugin_api::player::{Player, JavaPlayer}; pumpkin_plugin_api::java_packets::{ClientboundPacket, CSpawnEntity, ...}
Player::as_java(&self) -> Option<JavaPlayer>          // None for Bedrock players -> skip them
JavaPlayer::send_packet(&self, packet: &ClientboundPacket)
```

`pumpkin_plugin_api::java_packets::ClientboundPacket` is what you send. Do not confuse it with `pumpkin_plugin_api::events::ClientboundPacket`, the variant type used inside packet events.

Host behaviour [SRC]:
- **Unsupported variants are dropped silently.** The packet is serialized by a generated `match`, and a variant without an arm is dropped with no error and no log.
- **Delivery is ordered.** Packets are framed in FIFO order on the player's connection, and the call waits until the writer task has framed the packet. Packets sent back-to-back in one handler normally leave in the same flush. There is **no bundle support**: `CBundleDelimiter` is dropped.
- **Cost.** Each call is one host call plus a serialization and a channel round trip. Batch your logic and send only the changes, once per tick.
- **Host panics.** Some arms `unwrap` conversions. For example `CEntityStatus.entity_status` is converted u8 → i8 with `unwrap`, so values above 127 panic in the host. Keep values in their documented ranges. A host panic can bring the server down (see SKILL.md).
- **Bedrock / stale handles.** Calling `send_packet` on a stale or non-Java handle traps with `Not a java player`. Always go through `as_java()` on a freshly fetched `Player`.

**SUPPORTED play variants** (83). These have a serializer arm in `crates/pumpkin-wasm-host-v0_1/src/generated_packets.rs`:
`CAcknowledgeBlockChange CActionBar CSetBlockDestroyStage CBlockEntityData CBlockEvent CBlockUpdate CCenterChunk CChangeDifficulty CChunkBatchEnd CClearTitle CCloseContainer CCombatDeath CCombatEnd CCustomChatCompletions CCustomPayload CDebugBlockValue CDebugEntityValue CDebugEvent CDebugSample CPlayDisconnect CDisplayObjective CEntityAnimation CSetEntityMetadata CEntityStatus CEntityVelocity CGameEvent CGameTestHighlightPos CHeadRot CHurtAnimation CInitializeWorldBorder CItemCooldown CKeepAlive CLevelEvent CMoveVehicle COpenBook COpenMountScreen COpenScreen COpenSignEditor CParticle CPlayPing CPingResponse CPlaceGhostRecipe CPlayerAbilities CRemovePlayerInfo CPlayerRotation CPlayerSpawnPosition CPostEffects CProjectilePower CRecipeBookAdd CRecipeBookRemove CRecipeBookSettings CRemoveEntities CRemoveMobEffect CSetBorderCenter CSetBorderLerpSize CSetBorderSize CSetBorderWarningDelay CSetBorderWarningDistance CSetCamera CSetChunkCacheRadius CSetContainerProperty CSetEntityLink CSetExperience CSetHealth CSetPassengers CSetSimulationDistance CTitleText CTitleAnimation CSpawnEntity CSubtitle CTabList CTagQueryResponse CTakeItemEntity CTickingState CTickingStep CTransfer CUnloadChunk CUpdateEntityPos CUpdateEntityPosRot CUpdateEntityRot CUpdateMobEffect CUpdateRecipes CWorldEvent`

**Silently DROPPED** (55): the variant exists, but nothing is sent:
`CAddResourcePack CAwardStats CBossEvent CBundleDelimiter CChunkBatchStart CChunksBiomes CPlayClearDialog CCombatEnter CCommandSuggestions CCommands CPlayCookieRequest CPlayCustomReportDetails CDamageEvent CDebugChunkValue CDeleteChat CDisguisedChatMessage CEntitySoundEffect CExplosion CGameRuleValues CLightUpdate CLogin CLowDiskSpaceWarning CMapItemData CMerchantOffers CMoveMinecartAlongTrack CMultiBlockUpdate CPlayerChatMessage CPlayerInfoUpdate CPlayerLookAt CPlayerPosition CRemoveResourcePack CResetScore CRespawn CSelectAdvancementsTab CServerData CPlayServerLinks CSetContainerContent CSetContainerSlot CSetCursorItem CSetEquipment CSetPlayerInventory CSetPlayerTeam CUpdateTime CPlayShowDialog CSoundEffect CStartConfiguration CStopSound CStoreCookie CTeleportEntity CTestInstanceBlockStatus CUpdateAdvancements CUpdateAttributes CUpdateObjectives CUpdateScore CWaypoint`

Not variants at all (cannot be built): `c-entity-position-sync`, `c-swing-arm`, `c-system-chat-message`.

What these gaps mean:
- **No absolute positioning.** `CTeleportEntity` is dropped, so a fake entity cannot be moved to an absolute position.
- **No equipment, attributes or scale.** `CSetEquipment` and `CUpdateAttributes` are dropped, so there is no equipment on fakes and no `scale` attribute.
- **No fake players.** `CPlayerInfoUpdate` is dropped, so there are no tab-list profiles.
- **No multi-block updates.** `CMultiBlockUpdate` is dropped: send one `CBlockUpdate` per block, or use `player.send_block_change(pos, state_id)`.

## 2. Packet records you will use [COMPILED]

Field names are exact. `Uuid` is `pumpkin_plugin_api::uuid::Uuid { high: u64, low: u64 }`.

```rust,ignore
CSpawnEntity { entity_id: i32, entity_uuid: Uuid, r_type: i32, position: (f64, f64, f64), velocity: String,
               pitch: u8, yaw: u8, head_yaw: u8, data: i32 }
CSetEntityMetadata { entity_id: i32, metadata: Vec<u8> }        // raw bytes, YOU append 0xFF
CRemoveEntities { entity_ids: Vec<i32> }
CUpdateEntityPos { entity_id: i32, delta: (f64, f64, f64), on_ground: bool }
CUpdateEntityPosRot { entity_id: i32, delta: (f64, f64, f64), yaw: u8, pitch: u8, on_ground: bool }
CUpdateEntityRot { entity_id: i32, yaw: u8, pitch: u8, on_ground: bool }
CHeadRot { entity_id: i32, head_yaw: u8 }
CEntityVelocity { entity_id: i32, velocity: String }
CSetPassengers { entity_id: i32, passengers: Vec<i32> }
CSetCamera { camera_id: i32 }
CBlockUpdate { location: (i32, i32, i32), state_id: i32 }
CEntityAnimation { entity_id: i32, animation: u8 }
CEntityStatus { entity_id: i32, entity_status: u8 }             // must be <= 127 (host unwrap)
CCloseContainer { sync_id: i32 }
```

Encodings that the types do not show [SRC]:
- **`velocity: String`** is parsed as JSON `[f64; 3]`, for example `"[0.0,0.0,0.0]"`. If the JSON is malformed, the whole packet is **dropped**.
- **`delta`** is cast with `as i16`. You pass the protocol fixed-point value `(new - old) * 4096`, not blocks. The cast **saturates**, so the range is ±32767, which is just under **8 blocks per packet**. For larger moves, split them into several packets, or remove and respawn.
- **Angles** are `u8` = `deg * 256 / 360`.

## 3. Entity metadata bytes

The format is entries of `u8 index`, `VarInt serializer_type_id`, `value`, repeated, then a **terminating `0xFF`** [SRC: `crates/pumpkin-protocol/src/java/client/play/entity_metadata.rs`]. The host copies your bytes verbatim after the entity id. A malformed buffer goes to the client as it is: the client probably disconnects (UNVERIFIED).

Serializer type ids (`assets/meta_data_type.json`, `crates/pumpkin-data/src/generated/meta_data_type.rs`):

| Type | Id | Value encoding |
|---|---|---|
| byte | 0 | 1 byte |
| int | 1 | VarInt |
| long | 2 | VarLong |
| float | 3 | f32 big-endian |
| string | 4 | VarInt length + UTF-8 |
| component | 5 | network NBT of the text component = `TextComponent::encode()` [RUN: `text("Hi").encode() == [8, 0, 2, 72, 105]`] |
| optional_component | 6 | `0x00`, or `0x01` + component |
| item_stack | 7 | network item codec. **No guest encoder exists**: UNVERIFIED, avoid. |
| boolean | 8 | 1 byte 0/1 |
| block_state | 14 | VarInt global block-state id |
| pose | 20 | VarInt ordinal |
| vector3 | 39 | 3 × f32 BE (x, y, z) |
| quaternion | 40 | 4 × f32 BE (x, y, z, w) |
| resolvable_profile | 41 | **UNVERIFIED**: no serializer in the checkout. Do not send. |
| humanoid_arm | 42 | **UNVERIFIED** (probably VarInt 0 = left, 1 = right). Do not send. |

Others: rotations 9, block_pos 10, optional_block_pos 11, direction 12, particles 17, optional_unsigned_int 19.

Ready-to-copy writer [COMPILED]:

```rust
use pumpkin_plugin_api::text::TextComponent;

/// Builder for CSetEntityMetadata.metadata. Indices/types: see the tables below.
pub struct MetaWriter(Vec<u8>);

impl MetaWriter {
    pub fn new() -> Self { Self(Vec::with_capacity(64)) }

    fn varint(&mut self, v: i32) {
        let mut v = v as u32;                       // two's complement, like the protocol
        loop {
            if v & !0x7F == 0 { self.0.push(v as u8); return; }
            self.0.push(((v & 0x7F) | 0x80) as u8);
            v >>= 7;
        }
    }
    fn head(&mut self, index: u8, type_id: i32) { self.0.push(index); self.varint(type_id); }

    pub fn byte(mut self, index: u8, v: u8) -> Self { self.head(index, 0); self.0.push(v); self }
    pub fn int(mut self, index: u8, v: i32) -> Self { self.head(index, 1); self.varint(v); self }
    pub fn float(mut self, index: u8, v: f32) -> Self { self.head(index, 3); self.0.extend_from_slice(&v.to_be_bytes()); self }
    pub fn boolean(mut self, index: u8, v: bool) -> Self { self.head(index, 8); self.0.push(u8::from(v)); self }
    pub fn component(mut self, index: u8, text: &TextComponent) -> Self {
        self.head(index, 5); self.0.extend_from_slice(&text.encode()); self
    }
    pub fn opt_component(mut self, index: u8, text: Option<&TextComponent>) -> Self {
        self.head(index, 6);
        match text { Some(t) => { self.0.push(1); self.0.extend_from_slice(&t.encode()); } None => self.0.push(0) }
        self
    }
    pub fn block_state(mut self, index: u8, state_id: u16) -> Self { self.head(index, 14); self.varint(i32::from(state_id)); self }
    pub fn pose(mut self, index: u8, pose: i32) -> Self { self.head(index, 20); self.varint(pose); self }
    pub fn vector3(mut self, index: u8, v: [f32; 3]) -> Self {
        self.head(index, 39); for c in v { self.0.extend_from_slice(&c.to_be_bytes()); } self
    }
    pub fn quaternion(mut self, index: u8, q: [f32; 4]) -> Self {   // x, y, z, w
        self.head(index, 40); for c in q { self.0.extend_from_slice(&c.to_be_bytes()); } self
    }
    pub fn finish(mut self) -> Vec<u8> { self.0.push(0xFF); self.0 }
}
```

### Entity type ids for `CSpawnEntity.r_type`

Source: `assets/entities.json` → `crates/pumpkin-data/src/generated/entity_type.rs`, e.g. `BLOCK_DISPLAY` `id: 15` at line 1369.

| Entity | `r_type` |
|---|---|
| `armor_stand` | 5 |
| `block_display` | 15 |
| `interaction` | 70 |
| `item_display` | 73 |
| `mannequin` | 84 |
| `marker` | 85 |
| `text_display` | 135 |
| `player` | 159 |

**Never use `EntityType::X as i32`.** The WIT enum is alphabetical and differs from the protocol id: for example `TextDisplay` is index 137 but its protocol id is 135. There is no API that returns the protocol id, so hard-code this table.

### Metadata indices

Source: `assets/tracked_data.json`, which generates `crates/pumpkin-data/src/generated/tracked_data.rs`.

Entity base (every entity):

| Idx | Field | Type (id) |
|---|---|---|
| 0 | shared flags | byte (0) |
| 1 | air supply | int (1) |
| 2 | custom name | optional_component (6) |
| 3 | custom name visible | boolean (8) |
| 4 | silent | boolean (8) |
| 5 | no gravity | boolean (8) |
| 6 | pose | pose (20) |
| 7 | ticks frozen | int (1) |

Shared-flag bits [SRC `entity/mod.rs` `enum Flag`]: 0x01 on fire, 0x02 sneaking, 0x08 sprinting, 0x10 swimming, 0x20 invisible, 0x40 glowing, 0x80 fall-flying.

Pose ordinals (`assets/entity_pose.json`): 0 STANDING, 1 FALL_FLYING, 2 SLEEPING, 3 SWIMMING, 4 SPIN_ATTACK, 5 CROUCHING, 6 LONG_JUMPING, 7 DYING, 8 CROAKING, 9 USING_TONGUE, 10 SITTING, 11 ROARING, 12 SNIFFING, 13 EMERGING, 14 DIGGING, 15 SLIDING, 16 SHOOTING, 17 INHALING.

Display: shared by `block_display`, `item_display` and `text_display`, on top of the base:

| Idx | Field | Type (id) | Notes |
|---|---|---|---|
| 8 | interpolation start delta ticks | int (1) | |
| 9 | transformation interpolation duration | int (1) | ticks; smooths changes to 11-14 |
| 10 | pos/rot interpolation ("teleport") duration | int (1) | smooths relative moves |
| 11 | translation | vector3 (39) | |
| 12 | scale | vector3 (39) | |
| 13 | left rotation | quaternion (40) | |
| 14 | right rotation | quaternion (40) | |
| 15 | billboard | byte (0) | 0 fixed, 1 vertical, 2 horizontal, 3 center [SRC NBT loader] |
| 16 | brightness override | int (1) | -1 = none. Vanilla packs it as `block << 4 \| sky << 20` (full bright `0x00F0_00F0`): UNVERIFIED. Pumpkin's own NBT loader packs `(sky << 4) \| block`, which disagrees with vanilla. |
| 17 | view range | float (3) | |
| 18 | shadow radius | float (3) | |
| 19 | shadow strength | float (3) | |
| 20 | width | float (3) | |
| 21 | height | float (3) | |
| 22 | glow color override | int (1) | used with flag 0x40 |

Per display type:
- **`block_display`**: 23 = block state, block_state (14).
- **`text_display`**:
  - 23 text, component (5)
  - 24 line width, int (1), default 200
  - 25 background ARGB, int (1), default `0x4000_0000`
  - 26 text opacity, byte (0), default `0xFF` (-1)
  - 27 style flags, byte (0): 1 shadow, 2 see-through, 4 default background, 8 align left, 16 align right [SRC]
- **`item_display`**:
  - 23 item, item_stack (7): **no guest encoder**, UNVERIFIED, do not send
  - 24 display mode, byte (0)

**`interaction`**: 8 width, float (3). 9 height, float (3). 10 response, boolean (8).

**`mannequin`** (indices 8-14 are the living-entity fields):

| Idx | Field | Type (id) |
|---|---|---|
| 8 | living flags | byte (0) |
| 9 | health | float (3) |
| 10 | effect particles | particles (17) |
| 11 | effect ambience | boolean (8) |
| 12 | arrow count | int (1) |
| 13 | stinger count | int (1) |
| 14 | sleeping pos | optional_block_pos (11) |
| 15 | main hand | humanoid_arm (42), UNVERIFIED encoding |
| 16 | skin customisation | byte (0) |
| 17 | profile | resolvable_profile (41), UNVERIFIED encoding |
| 18 | immovable | boolean (8) |
| 19 | description | optional_component (6) |

Without index 17 the client presumably shows a default skin (UNVERIFIED). `mannequin` is the only player-shaped option, because fake `player` entities need the dropped `CPlayerInfoUpdate`.

## 4. Full lifecycle of one per-player fake entity [COMPILED]

```rust
// Same module as `MetaWriter` from §3 (this block compiles when appended to that one).
use pumpkin_plugin_api::Player;
use pumpkin_plugin_api::java_packets::{ClientboundPacket, CHeadRot, CRemoveEntities, CSetEntityMetadata,
    CSpawnEntity, CUpdateEntityPos};

pub const R_BLOCK_DISPLAY: i32 = 15;
pub const R_TEXT_DISPLAY: i32 = 135;

pub fn angle(deg: f32) -> u8 { (deg.rem_euclid(360.0) * 256.0 / 360.0) as u8 }

fn send(player: &Player, packet: &ClientboundPacket) {
    if let Some(java) = player.as_java() { java.send_packet(packet); }   // Bedrock: silently skipped
}

pub fn spawn_block_display(player: &Player, eid: i32, pos: (f64, f64, f64), state: u16, scale: f32) {
    send(player, &ClientboundPacket::CSpawnEntity(CSpawnEntity {
        entity_id: eid,
        entity_uuid: pumpkin_plugin_api::uuid::generate(),
        r_type: R_BLOCK_DISPLAY,
        position: pos,
        velocity: "[0.0,0.0,0.0]".to_string(),
        pitch: 0, yaw: 0, head_yaw: 0, data: 0,
    }));
    let meta = MetaWriter::new()
        .int(9, 2)                                   // transformation interpolation (ticks)
        .int(10, 2)                                  // position interpolation for relative moves
        .vector3(12, [scale, scale, scale])
        .quaternion(13, [0.0, 0.0, 0.0, 1.0])
        .float(17, 1.0)                              // view range multiplier
        .block_state(23, state)
        .finish();
    send(player, &ClientboundPacket::CSetEntityMetadata(CSetEntityMetadata { entity_id: eid, metadata: meta }));
}

pub fn spawn_text(player: &Player, eid: i32, pos: (f64, f64, f64), text: &TextComponent) {
    send(player, &ClientboundPacket::CSpawnEntity(CSpawnEntity {
        entity_id: eid, entity_uuid: pumpkin_plugin_api::uuid::generate(), r_type: R_TEXT_DISPLAY,
        position: pos, velocity: "[0.0,0.0,0.0]".to_string(), pitch: 0, yaw: 0, head_yaw: 0, data: 0,
    }));
    let meta = MetaWriter::new().byte(15, 3).component(23, text).int(25, 0x4000_0000).byte(27, 1).finish();
    send(player, &ClientboundPacket::CSetEntityMetadata(CSetEntityMetadata { entity_id: eid, metadata: meta }));
}

/// Relative move in blocks; returns false (nothing sent) if any axis exceeds the ~8 block packet limit.
pub fn move_by(player: &Player, eid: i32, d: (f64, f64, f64)) -> bool {
    let fx = |v: f64| (v * 4096.0).round();
    let (x, y, z) = (fx(d.0), fx(d.1), fx(d.2));
    let lim = f64::from(i16::MAX);
    if x.abs() > lim || y.abs() > lim || z.abs() > lim { return false; }
    send(player, &ClientboundPacket::CUpdateEntityPos(CUpdateEntityPos { entity_id: eid, delta: (x, y, z), on_ground: false }));
    true
}

pub fn face(player: &Player, eid: i32, yaw_deg: f32) {
    send(player, &ClientboundPacket::CHeadRot(CHeadRot { entity_id: eid, head_yaw: angle(yaw_deg) }));
}

pub fn despawn(player: &Player, ids: Vec<i32>) {
    send(player, &ClientboundPacket::CRemoveEntities(CRemoveEntities { entity_ids: ids }));
}
```

Keep the real position of every fake entity in plugin state, because relative moves accumulate. Re-sync by removing and respawning.

The client forgets fake entities when it changes world or respawns, and probably when the chunk they stand in is unloaded client-side (UNVERIFIED). Re-send them after `PlayerChangedWorldEvent`, `PlayerRespawnEvent` and `PlayerJoinEvent`, and after long teleports.

## 5. Entity id allocation

- **The server's counter.** It is one global `AtomicI32` that starts at 1 and only increases [SRC]. It is shared by all worlds, and a fresh server gave id 1 to the first spawned entity [RUN].
- **There is no API** to reserve ids or to query this counter.
- **Use a private range far above it**, for example `const FAKE_BASE: i32 = 2_000_000_000;` with a per-plugin `AtomicI32` counter that you increment, and reuse freed ids. Negative ids would also never collide, but whether the client accepts them is UNVERIFIED, and the same is true of very large ids. Pick one range and test it with a real client as soon as you can.
- **Guards.** Every guard and handler must recognize your range with `fn is_fake(id: i32) -> bool`.
- **Width.** `entity.get_id()` returns `u32` (`entity_id as u32`). Fake ids are `i32` on the wire.

## 6. Clicks on fake entities, packet events, and their hazards

- **Right-click** an id the server does not know: this fires `PlayerInteractUnknownEntityEvent { player, entity_id: i32, action: EntityInteractionAction, cancelled }` [SRC].
  - It carries no hand and no hit position, and the client may send one per hand. Deduplicate per player per tick.
  - It is skipped until the client reports that it has loaded.
- **Left-click (attack)** on an unknown id: **the server KICKS the player** ("invalid entity attacked"), and no event fires [SRC `net/java/play/attack.rs`]. The kick does not happen when `[pvp] enabled = false` in the server config.
  - Display entities have no hitbox and cannot be attacked.
  - **`interaction`, `mannequin` and `armor_stand` fakes can be attacked.**
  - The only protection is a *blocking* `PacketReceivedEvent` handler that cancels the attack packet [COMPILED]:

```rust
use pumpkin_plugin_api::Server;
use pumpkin_plugin_api::events::{EventData, EventHandler, JavaServerboundPacket, PacketReceivedEvent, ServerboundPacket};

fn is_fake(id: i32) -> bool { id >= 2_000_000_000 }

pub struct AttackGuard;
impl EventHandler<PacketReceivedEvent> for AttackGuard {
    fn handle(&self, _server: Server, mut event: EventData<PacketReceivedEvent>) -> EventData<PacketReceivedEvent> {
        // Runs for EVERY packet of EVERY player on the tick path: keep it this small.
        if let ServerboundPacket::Java(JavaServerboundPacket::SAttack(a)) = &event.packet {
            if is_fake(a.entity_id) { event.cancelled = true; }   // optionally queue a "left-click" action
        }
        event
    }
}
// context.register_event_handler(AttackGuard, EventPriority::Normal, true)?;   // MUST be blocking
```

`PacketReceivedEventData { player: Player, packet: ServerboundPacket, packet_id: i32, raw_payload: Vec<u8>, cancelled: bool }`.
- **What can be applied.** A blocking handler can cancel the packet or rewrite `packet_id`/`raw_payload`. Edits to the typed `packet` are ignored.
- **Cost.** Every packet is decoded, copied into the guest and copied back, synchronously.
- **`SInteract` is not typed.** It arrives as `Unknown` with id 26.
- **Avoid it where you can.** Use fakes that cannot be attacked (displays). Only register the guard while hittable fakes exist, and keep the handler O(1).

`PacketSentEvent` [SRC]:
- **Never register it.** It fires for every outbound packet, including chunk data. Its `packet` is always `Unknown`, and payload edits are ignored for current-version clients (it can only cancel). Having a handler also disables a server tick optimisation.
- **Deadlock risk.** Your own `send_packet` fires `PacketSentEvent` synchronously into your own busy Store, which by reading of the source **self-deadlocks** (UNVERIFIED at runtime). Never combine `send_packet` with a `PacketSentEvent` handler.

## 7. Why not use real display entities (`world.spawn_entity(EntityType::BlockDisplay, ..)`)?

They work [RUN: a spawned text display accepted `set_text` and custom data], but they do not fit per-player visuals:
- **No per-player visibility.** A real entity is sent to every player in range, and `hide_player`/`show_player` do nothing for non-player entities.
- **Persistence.** They are **saved to disk** with the chunk and come back after a restart or crash. Every spawned entity needs tagging and sweeping.
- **Cost.** Every setter is a separate host call plus a broadcast. A fake needs one `CSetEntityMetadata` per change.
- **Only in loaded chunks.** They exist only where chunks are loaded, and spawning fires `EntitySpawnEvent` into every plugin.
- **No cross-world moves.** `entity.teleport` cannot change their world.

Use real entities only for shared, static decorations that must survive restarts. Tag them with `PersistentDataHolder::set_string("worldinajar", "kind", ..)` and remove them in `on_unload`.

## Common mistakes

- Sending a DROPPED variant (`CTeleportEntity`, `CSetEquipment`, `CUpdateAttributes`, `CPlayerInfoUpdate`, `CMultiBlockUpdate`, `CBundleDelimiter`, `CSoundEffect`, ...) and debugging why nothing happens: there is no error.
- Passing block distances as `delta` instead of `*4096`, or moving more than about 8 blocks in one relative packet (the value saturates).
- Using `EntityType::X as i32` as `r_type`.
- Forgetting the trailing `0xFF` in metadata, or using the wrong serializer id. Sending item_stack, resolvable_profile or humanoid_arm values, whose encodings are UNVERIFIED.
- Malformed velocity JSON, which drops the whole spawn packet.
- `entity_status > 127` in `CEntityStatus` (host panic).
- Calling `send_packet` on Bedrock players, or on a `Player`/`JavaPlayer` handle kept from an earlier call.
- Spawning hittable fakes (interaction/mannequin) without an attack guard: players get kicked on left-click.
- Registering `PacketSentEvent`, or a heavy `PacketReceivedEvent` handler.
- Not re-sending fakes after a world change, respawn or rejoin. Not removing them (`CRemoveEntities`) when the player should stop seeing them.
- Fake ids that collide with real ones (small positive numbers).
