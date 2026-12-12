# Worlds, chunks, blocks, entities, players

> **Written for plugin API v0.1 (Pumpkin 0.2.2+26.3).** The project now targets v0.2 (Pumpkin
> 0.3.0+26.4-26.70). Host *behaviour* described here still applies unless `../SKILL.md` section 0 or
> `docs/port/research/api-v0.2-migration.md` says otherwise. *Signatures* changed: async host calls
> need `.await` (all `item-stack` and `gui` methods, block writes, spawns, teleports, packet sends,
> permission checks), event handlers take `EventRef`, and callbacks are `async fn`.


> **When to read this.** Read it before you create or look up a world, write a `ChunkGenerator`, or read/write blocks or block entities.
> Also read it before you resolve block names to state ids, or spawn, move or tag entities.
> Read it before you call any `Player` method: teleport, gamemode, camera, titles, inventory slots, ray trace, abilities.
> The single most important fact: **chunks are only loaded near players, and nothing in the API can load one.**
> Labels: [RUN] executed on this server build, [COMPILED] compiles, [SRC] source reading, UNVERIFIED not confirmed.

Paths used below:
- `pumpkin_plugin_api::world::{World, Chunk, BlockFlags, BlockState, Block, ...}`. `World`, `BlockState` and `Block` are also re-exported at the crate root.
- `pumpkin_plugin_api::common::BlockPos { x: i32, y: i32, z: i32 }` is `Copy` and passed by value.
- `Position = (f64, f64, f64)`.
- `pumpkin_plugin_api::{Dimension, EntityType, Player, Server}`.

## 1. Worlds

### Identity
- `World::get_name()` and `World::get_id()` both return the world's **folder name** [RUN].
- The three default worlds all return `"world"`. They differ only by `get_dimension()`: `"minecraft:overworld"`, `"minecraft:the_nether"` or `"minecraft:the_end"` [RUN].
- A custom world returns the name you gave it, and the dimension type it was created with [RUN].
- The unique key is therefore **(name, dimension)**.
- `get_min_y()`: -64 for the overworld type, 0 for nether/end [RUN]. Overworld height is 384.

Lookups:
- `server.get_all_worlds() -> Vec<World>`
- `server.get_world_by_name(&str) -> Option<World>`. It matches the folder name **or** the dimension name, first hit wins. `"world"` gives the default overworld.
- `server.has_world(&str) -> bool`
- `player.get_world() -> World`
- `server.get_players_in_world(world: World) -> Vec<Player>`. This **consumes** the handle.

### Creating a custom world [RUN]

```rust
use pumpkin_plugin_api::{ChunkBuffer, ChunkGenerator, Dimension, GeneratorManager, Server, World};
use pumpkin_plugin_api::worldgen::PluginBiome;

struct VoidGen;                                   // all four methods have empty defaults
impl ChunkGenerator for VoidGen {
    fn generate_biomes(&self, chunk: &mut ChunkBuffer) { chunk.fill_biome(PluginBiome::Plains); }
}

/// Call on EVERY server start (custom worlds are not reloaded automatically).
fn ensure_interior(server: &Server) -> World {
    let gen_id: u32 = GeneratorManager::register(VoidGen);               // guest-side registry; returns id
    let world = server.create_world("wiaj_interior", Dimension::Overworld); // idempotent for same (name, dim)
    world.set_chunk_generator(gen_id);   // must happen before ANY chunk of this world is requested
    world
}
```

- `create_world(name: &str, dimension: Dimension) -> World`. `Dimension::{Overworld, Nether, End}`.
  - On disk it lives in `run/world/<name>/dimensions/minecraft/overworld/`, *inside* the default world folder.
  - It reopens existing data. It fires `WorldInitEvent` (blocking, re-entrant). It never fires `WorldLoadEvent`.
- `set_chunk_generator` only affects chunks generated *after* the call. Chunks already on disk are loaded as they are. Nothing is persisted, so re-register on every start. An empty `ChunkGenerator` gives a void world [RUN].
- **`ChunkGenerator` callbacks.**
  - Signatures: `generate_biomes`, `generate_noise`, `generate_surface`, `generate_features`, each `(&self, chunk: &mut ChunkBuffer)` [SRC].
  - They run on generation threads and take the global guest permit. **A trap inside a generator panics the generation thread.**
  - They must answer from plugin memory only: no world access, no locks shared with handlers that make host calls.
  - The `ChunkBuffer` wrapper: `x()`, `z()`, `min_y()`, `height()`, `set_block(x: u8, y: i32, z: u8, state: u16)`, `get_block(x, y, z) -> u16`, `fill_layer(y, state)`, `fill_range(x, min_y, max_y, z, state)`, `fill_cuboid(min_x: u8, min_y: i32, min_z: u8, max_x: u8, max_y: i32, max_z: u8, state)`, `set_biome(x, y, z, PluginBiome)`, `fill_biome(PluginBiome)`.
  - Coordinates: chunk-local `x`/`z` in 0..=15, absolute `y`.
  - No block entities. Neighbour chunks are generated to proto stages too: about 121 generator calls for the first chunk [RUN, earlier probe].
- `server.unload_world(name: &str) -> Result<(), String>`: saves and removes the world. It refuses the default world and worlds that contain players [RUN: `Ok(())` for an empty custom world].

### Custom-world limitations [SRC unless marked]
- **Rejoin**: a player who logs out in a custom world rejoins in the *default* world of the same dimension. Persist `uuid -> (world name, pos)` yourself and move the player on `PlayerJoinEvent`.
- **Respawn**: the world is chosen by dimension. Dying in an overworld-type custom world respawns the player in *that* world, at the main world's spawn x/z. Set the coordinates in `PlayerSpawnLocationEvent`, or teleport after `PlayerRespawnEvent`.
- **Game rules and spawn point are server-global.**
  - `world.set_game_rule(..)` / `set_game_rule_bool(GameRule, bool)` / `set_game_rule_int(GameRule, i32)` change the rule for every world.
  - Per-world state: time (`get_time_of_day`/`set_time_of_day(u64)`), weather (`set_raining`/`set_thundering`), world border (`get_world_border()`) and world custom data.
  - Difficulty cannot be set.
- **Commands**: a console command acts on the default overworld. To target a custom world, spawn an anchor entity there and run `server.execute_command(&format!("execute at {uuid} run <cmd>"), pumpkin_plugin_api::server::CommandSender::Console)`. Remove the anchor afterwards [RUN, earlier probe]. `execute in <dim>` cannot reach it, because the dimension key is the same as the default world's.
- **To the client**, a custom world is just the overworld/nether/end type it was created with.

## 2. Chunk-loading reality and the patterns that follow [RUN]

Facts:
- **Chunks load only around players.** With no player near, nothing is loaded:
  - `world.set_block_state` silently does nothing.
  - `world.get_block_state_id` returns 0 (air).
  - `world.get_chunk` returns `None`.
  - `get_top_block_y`/`get_biome`/ray traces return defaults.
  - `set_block_entity_nbt` returns `Ok(())` and drops the data.
- **No host function loads or keeps a chunk.** `/forceload` only marks chunks and does not load them. Spawning an entity does not load its chunk.
- **The chunk events never fire.** `world.get_chunk(cx, cz).is_some()` is the only test for "loaded". Chunk coords: `cx = x >> 4`, `cz = z >> 4` (arithmetic shift, correct for negatives).
- **Writes are saved.** A write made while the chunk is loaded is persisted. Unloading happens about 1 to 22 ticks after the last player ticket goes away.
- **No block ticking without a player.** Entities and blocks in unloaded chunks never change, so the plugin can trust its own record of what an unloaded area contains.

Patterns:
1. **Write at generation time.** To fill a fresh area without a player, record "slot -> template" in plugin state *before* any player can come near. Let your `ChunkGenerator` write the blocks when the chunk first generates (`ChunkBuffer::fill_cuboid`/`set_block`). Slots are written once and never reused.
2. **Snapshot while loaded.** While a player is there, read the area (chunk fast path, §4) and store it under `data/`. Do this when the last player leaves (in `PlayerChangeWorldEvent`/`PlayerLeaveEvent`, where the chunks are still loaded) and periodically.
3. **Journal, then apply on load.** Queue edits for an already-generated area. A repeating task polls `get_chunk(..).is_some()` for all its chunks, applies at most N blocks per tick, then verifies with `get_block_state_id`.
4. **After a teleport into an area**, poll each tick until its chunks are loaded before you touch blocks.

## 3. Block read/write API and costs

```rust,ignore
// World methods ([COMPILED] signatures)
fn get_block_state_id(&self, pos: BlockPos) -> u16;              // 0.12 µs unloaded; ~0.13 µs loaded; 32^3 ≈ 4 ms [RUN]
fn get_block_state(&self, pos: BlockPos) -> BlockState;          // ~0.6 µs [RUN]: big record incl. block_name, properties, shapes
fn get_block_id(&self, pos: BlockPos) -> u16;                    // block (type) id, not state id
fn get_block(&self, pos: BlockPos) -> Block;                     // big record incl. state_ids list
fn set_block_state(&self, pos: BlockPos, state: u16, update_flags: BlockFlags); // ≈15 µs [RUN]; re-entrant
fn set_block(&self, pos: BlockPos, block: &Block, update_flags: BlockFlags);    // default state of block
fn set_block_by_id(&self, pos: BlockPos, block_id: u16, update_flags: BlockFlags);
fn set_block_by_name(&self, pos: BlockPos, name: &str, update_flags: BlockFlags) -> bool; // default state; false = unknown name
fn get_chunk(&self, x: i32, z: i32) -> Option<Chunk>;            // chunk coords; None = not loaded
fn get_top_block_y(&self, x: i32, z: i32) -> i32;  fn get_motion_blocking_height(&self, x: i32, z: i32) -> i32;
fn get_sky_light(&self, pos: BlockPos) -> u8;  fn get_block_light(&self, pos: BlockPos) -> u8;
```

Rules:
- An invalid state id (`>= Block::total_state_count()`, which is 35723 here [RUN]) passed to `world.set_block_state` is a **trap**: `Invalid BlockStateId` [SRC]. An invalid id in `set_block_by_id` traps too.
- Every `set_block*` hops to a blocking thread. It runs placement callbacks, neighbour and shape updates, POI and lighting. It can fire events back into you: `BlockPhysicsEvent` if you registered it. There is **no bulk set API** for live worlds.
- **Budget**: about 15 µs per write, so 2000 to 4000 writes per tick at most. Spread big edits over ticks.

`BlockFlags` constants (`world::BlockFlags`, combine them with `|`, `BlockFlags::empty()`):

| Flag | Effect [SRC] |
|---|---|
| `NOTIFY_NEIGHBORS` | old block's `on_state_replaced`, neighbour updates (fires `BlockPhysicsEvent`), comparators |
| `NOTIFY_LISTENERS` | **sends the change to clients** (batched once per tick). Without it, players do not see the change until the chunk is resent. |
| `FORCE_STATE` | write even if the state is unchanged (default: no-op when equal) |
| `SKIP_DROPS` | only meaningful for breaking; ignored by `set_block_state` |
| `MOVED` | treated as a piston move: skips shape updates |
| `SKIP_REDSTONE_WIRE_STATE_REPLACEMENT` | passed through to shape updates |
| `SKIP_BLOCK_ENTITY_REPLACED_CALLBACK` | the old block entity is still removed, but its replace callback (e.g. dropping contents) does not run |
| `SKIP_BLOCK_ADDED_CALLBACK` | skips the new block's placed callback |

- **Normal edit**: `BlockFlags::NOTIFY_NEIGHBORS | BlockFlags::NOTIFY_LISTENERS`.
- **Cheapest visible write**: `BlockFlags::NOTIFY_LISTENERS | BlockFlags::SKIP_BLOCK_ADDED_CALLBACK`.
- **Lighting** is recomputed whenever light properties change, regardless of flags.

## 4. Resolving block names to and from state ids

Free functions in `pumpkin_plugin_api::world` [COMPILED]:
- `resolve_block_state(name: &str, properties: &[(String, String)]) -> Option<u16>`
- `block_state_to_info(state_id: u16) -> Option<BlockStateInfo { name: String, properties: Vec<(String, String)> }>`
- `get_block_by_name(&str) -> Option<Block>`
- `get_state_ids_for_block_id(u16) -> Vec<u16>`
- `get_block_properties(state_id: u16) -> Vec<(String, String)>`

Convenience methods (crate `ext/block.rs`):
- `Block::from_name(&str)`, `Block::from_id(u16)`, `Block::from_state_id(u16)`, `Block::total_state_count()`
- `BlockState::from_id(u16) -> Option<BlockState>`
- `BlockTypeExt::of(BlockType::Stone)`, using the typed enum `pumpkin_plugin_api::BlockType::{Stone, OakStairs, ...}`

Verified behaviour [RUN]:
- `resolve_block_state("minecraft:stone", &[]) == Some(1)`, `"minecraft:glass" -> Some(661)`. `"oak_stairs"` without a namespace works. An unknown block gives `None`.
- `block_state_to_info(5534)` gives `("minecraft:oak_stairs", [facing=east, half=bottom, shape=straight, waterlogged=false])`. `block_state_to_info(0)` gives `"minecraft:air"`.
- **An unknown property key, or a bad value, silently returns the DEFAULT state.** Examples: `oak_stairs` with `facing=sideways`, `facing=up` or `nope=x` all give 5474.
- **A real property key that the block does not have panics the host and SHUTS DOWN THE SERVER**: `stone` + `facing=east`.
- `block_state_to_info(65000)` returns `Some("minecraft:air")`, not `None`. `BlockState::from_id(65000)` and `Block::from_state_id(65000)` return `None`.

Safe resolver: validate keys, then verify values [COMPILED].

```rust
use pumpkin_plugin_api::world;

/// Some(state) only if `name` exists and every (key, value) is really present in the result.
pub fn resolve_state(name: &str, props: &[(&str, &str)]) -> Option<u16> {
    let default = world::resolve_block_state(name, &[])?;
    if props.is_empty() {
        return Some(default);
    }
    let defaults = world::block_state_to_info(default)?.properties;
    // Passing a key the block does not have can crash the server: check first.
    if !props.iter().all(|(k, _)| defaults.iter().any(|(dk, _)| dk == k)) {
        return None;
    }
    let owned: Vec<(String, String)> = props.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect();
    let id = world::resolve_block_state(name, &owned)?;
    // Bad values silently give the default state: verify.
    let got = world::block_state_to_info(id)?.properties;
    props.iter().all(|(k, v)| got.iter().any(|(gk, gv)| gk == k && gv == v)).then_some(id)
}
```

State ids never change for this server build. **Resolve once (in `on_load`) and cache them in guest memory.** Never resolve per block in a hot loop. For whole-block tables, enumerate `world::get_state_ids_for_block_id(block.id)` together with `block_state_to_info`. That path cannot panic.

## 5. Chunk handle fast path (and its trap)

```rust,ignore
// Chunk methods (pos = chunk-relative x/z 0..=15, ABSOLUTE y)
fn get_x(&self) -> i32; fn get_z(&self) -> i32;
fn get_block_state_id(&self, pos: BlockPos) -> u16;   // ~0.1 µs [RUN]
fn set_block_state(&self, pos: BlockPos, state: u16); // ~0.2 µs [RUN], ~70x cheaper than world.set_block_state
fn get_block_entity(&self, pos: BlockPos) -> Option<BlockEntityType>;
```

What `chunk.set_block_state` does and skips [SRC + RUN]:
- It writes, marks the chunk dirty, updates the heightmap, and sends the change to clients (batched per tick).
- It does **no** neighbour or shape updates, no block-entity creation or removal, no placement callbacks and **no lighting**. Lighting may look wrong (UNVERIFIED, no client).
- Use it for bulk copies of simple blocks. Use `world.set_block_state` for light sources and blocks that need block entities. Apply block-entity NBT separately.

**Trap hazard.** The `Chunk` holds a weak reference. Once the chunk unloads, *every* method returns the host error `Chunk unloaded`, which kills the plugin. A write into a chunk that is being unloaded can also be lost silently. Safe use [COMPILED]:

```rust
use pumpkin_plugin_api::{World, common::BlockPos};

/// Copy one 16x16x16 section out of a loaded chunk. Returns None if the chunk is not loaded.
pub fn read_section(world: &World, cx: i32, cz: i32, y0: i32) -> Option<Vec<u16>> {
    let chunk = world.get_chunk(cx, cz)?;               // fetch NOW; never store a Chunk in a static or across ticks
    let mut out = Vec::with_capacity(4096);
    for y in y0..y0.saturating_add(16) {
        for z in 0..16 {
            for x in 0..16 {
                out.push(chunk.get_block_state_id(BlockPos { x, y, z })); // x, z MUST stay 0..=15
            }
        }
    }
    Some(out)
}   // `chunk` dropped here
```

- Use the handle only inside the same guest call that fetched it, with no host call that could unload chunks in between.
- After a bulk write, spot-check with `world.get_block_state_id`. It returns 0 if the chunk vanished.
- Keep `y` inside `[world.get_min_y(), world.get_min_y() + 384)` for the overworld type. Out-of-range x/z behaviour is UNVERIFIED (assume it is unsafe).

## 6. Block entities and containers [COMPILED]

```rust
use pumpkin_plugin_api::{World, ItemStack, common::BlockPos, block_entity::BlockEntityType};

pub fn first_item_in_container(world: &World, pos: BlockPos) -> Option<String> {
    let container = match world.get_block_entity(pos)? {    // None if no block entity or chunk unloaded
        BlockEntityType::ChestBlockEntity(c) => c.get_container(),
        BlockEntityType::BarrelBlockEntity(b) => b.get_container(),
        BlockEntityType::HopperBlockEntity(h) => h.get_container(),
        _ => return None,
    };
    let size = container.get_size();                           // u32
    let mut found = None;
    for slot in 0..size {
        if let Some(stack) = container.get_stack(slot) {       // a COPY
            found = Some(stack.get_registry_key());
            break;
        }
    }
    container.set_stack(0, Some(ItemStack::new("minecraft:diamond", 1))); // writes the live block entity; consumes the stack
    found
}
```

- `ContainerBlockEntity`: `get_inventory() -> Inventory`, `get_size() -> u32`, `is_empty()`, `get_stack(u32) -> Option<ItemStack>`, `set_stack(u32, Option<ItemStack>)`, `remove_stack(u32) -> Option<ItemStack>`, `clear()`.
- `Inventory::count_item(&str)`/`contains_item(&str)` match by item id only.
- Other variants include `TrappedChestBlockEntity`, `ShulkerBoxBlockEntity`, `FurnaceBlockEntity`, `DispenserBlockEntity`, `DropperBlockEntity`, `SignBlockEntity` (`get_front_text() -> SignText { messages: Vec<String>, color: DyeColor, has_glowing_text: bool }`, `set_front_text(&SignText)`), and others. Each `XBlockEntity` has `get_block_entity() -> BlockEntity`.
- `BlockEntity` and `Chunk` implement `PersistentDataHolder` (custom NBT).
- Raw NBT:
  - `world.get_block_entity_nbt(pos) -> Option<Vec<u8>>`.
  - `world.set_block_entity_nbt(pos, &[u8]) -> Result<(), String>`.
  - Malformed NBT is a **trap**, not `Err` [SRC]. On an unloaded chunk it returns `Ok(())` and writes nothing [RUN].
- There is no "list block entities in an area" API. You must know the positions.

## 7. Entities

```rust,ignore
fn spawn_entity(&self, entity_type: EntityType, pos: Position) -> Entity;   // World; re-entrant (fires EntitySpawnEvent)
fn get_entities(&self) -> Vec<Entity>;                                     // World; ALL players+entities, one handle each: never per tick
// Entity: get_id() -> u32, get_uuid() -> Uuid, get_type() -> EntityType, get_position() -> Position, get_world() -> World,
// teleport(pos: Position, world_ref: World), set_velocity(Position), set_rotation(yaw, pitch), remove(),
// set_custom_name(TextComponent), set_custom_name_visible(bool), set_glowing(bool), set_invisible(bool), set_silent(bool),
// set_has_gravity(bool), set_invulnerable(bool), get_nearby_entities(x, y, z) -> Vec<Entity>, as_living() -> Option<LivingEntity>,
// set_custom_data/get_custom_data/has_custom_data/remove_custom_data(namespace: &str, key: &str, ...)
```

[RUN]:
- `spawn_entity(EntityType::TextDisplay, pos)` returns a live entity (id 1 on a fresh server). `as_text_display()` works, and custom data round-trips.
- If an `EntitySpawnEvent` handler cancels, you **still get a handle** to an entity that is not in the world.
- `EntityType::Item` spawns an item entity holding **air**. There is no API to set its stack.

Other facts:
- **Display types.** `EntityType::{BlockDisplay, ItemDisplay, TextDisplay, Interaction, ArmorStand, Marker, Mannequin, ...}` are all accepted. The enum is alphabetical: do **not** cast it to a protocol id.
- **Display configuration** uses `pumpkin_plugin_api::EntityDisplayExt` on `Entity`:
  - Casts: `as_display()`, `as_block_display()`, `as_item_display()`, `as_text_display()`, `as_interaction()`.
  - `DisplayEntity`: `set_transformation(DisplayTransformation)`, `set_interpolation_duration(i32)`, `set_teleport_duration(i32)`, `set_billboard(BillboardMode)`, `set_brightness(i32)`, `set_view_range(f32)`, `set_glow_color_override(i32)`.
  - `BlockDisplayEntity::set_block_state_id(u16)`.
  - `TextDisplayEntity`: `set_text(TextComponent)`, `set_background(i32)`, `set_line_width(i32)`, `set_see_through(bool)`.
  - `TransformationBuilder::new().translation(x, y, z).uniform_scale(s).build()`.
- **Persistence and cleanup.**
  - Spawned entities are **saved to disk** with their chunk and come back after a restart. There is no "transient" flag.
  - Entity custom data persists too.
  - Tag every spawned entity with `PersistentDataHolder::set_string(NS, "kind", ..)`, remove it in `on_unload`, and sweep tagged leftovers on startup or when the area loads.
- **Teleport.** `entity.teleport(pos, world)` **consumes** `world`. For non-player entities the world argument is ignored: the position changes in the *current* world. To change worlds, remove the entity and spawn a new one. `EntityTeleportEvent` does not fire.
- **Nearby.** `get_nearby_entities(dx, dy, dz)` never returns players.
- **Lookups.** There is no get-entity-by-id or by-uuid on `World`. Keep your own map.

[COMPILED]:

```rust
use pumpkin_plugin_api::persistent_data::PersistentDataHolder;
use pumpkin_plugin_api::{BillboardMode, EntityDisplayExt, EntityType, TransformationBuilder, World, text::TextComponent};

const NS: &str = "worldinajar";

pub fn spawn_label(world: &World, pos: (f64, f64, f64), text: &str) -> Option<u32> {
    let e = world.spawn_entity(EntityType::TextDisplay, pos);
    e.set_string(NS, "kind", "label");                          // persistent tag for cleanup sweeps
    let t = e.as_text_display()?;
    t.set_text(TextComponent::text(text));
    t.set_background(0x4000_0000);
    let d = t.get_display();
    d.set_billboard(BillboardMode::Center);
    d.set_transformation(TransformationBuilder::new().uniform_scale(1.5).build());
    Some(e.get_id())
}

pub fn sweep_labels(world: &World) {   // expensive: do it rarely, never per tick
    for e in world.get_entities() {
        if e.get_string(NS, "kind").is_some() { e.remove(); }
    }
}
```

## 8. Player API by topic

Get players:
- From events.
- `server.get_player_by_uuid(Uuid) -> Option<Player>`, `server.get_player_by_name(&str) -> Option<Player>`, `server.get_all_players() -> Vec<Player>` (expensive). Track online UUIDs yourself.

Identity:
- `get_id() -> Uuid`, `get_name() -> String`, `get_position() -> Position`, `get_yaw()`, `get_pitch()`, `get_world()`, `as_entity() -> Entity`.
- `as_java() -> Option<JavaPlayer>` (`None` for Bedrock).

Teleport [SRC]:
- `teleport(position: Position, yaw: Option<f32>, pitch: Option<f32>, world: World)`.
  - **Same world**: synchronous. Fires `PlayerTeleportEvent`.
  - **Different world**: it starts a **detached** world change and returns at once. The player is *not yet* moved when the call returns.
- `teleport_world(world_ref: World, position: Position, yaw: Option<f32>, pitch: Option<f32>)` runs the world change to completion.
  - Event order: `PlayerChangeWorldEvent` (can cancel or redirect), the move, `PlayerTeleportEvent`, then `PlayerChangedWorldEvent`.
  - It has no same-world fast path: it always does a full respawn.
  - **Hazard (UNVERIFIED, source reading):** it awaits the destination centre chunk. If that chunk must be generated by *your* `ChunkGenerator`, generation needs the global guest permit, which your calling handler holds. That is a probable deadlock. For moves into plugin-generated worlds, use `teleport(.., world)` (detached).
- Both functions consume the `World`.
- `respawn()` runs the full respawn sequence.
- `set_respawn_location(Position)` is a **dead store**: it has no effect on respawn. Use `PlayerSpawnLocationEvent`.

Game mode:
- `set_gamemode(GameMode) -> bool`: false if unchanged or cancelled by `PlayerGamemodeChangeEvent`. Re-entrant.
- `get_gamemode() -> GameMode`. `pumpkin_plugin_api::common::GameMode::{Survival, Creative, Adventure, Spectator}`.

Camera:
- `set_camera(Option<Entity>)` consumes the entity.
- `set_camera_entity_id(u32)` sends `CSetCamera` with that id (a fake client-only entity id works on the wire; the client following it is UNVERIFIED).
- `get_camera_entity_id() -> u32`, `reset_camera()`.

Messages:
- `send_system_message(text: TextComponent, overlay: bool)`: `true` puts it on the action bar.
- `show_actionbar(TextComponent)`, `show_title(TextComponent)`, `show_subtitle(TextComponent)`.
- `send_title_animation(fade_in: i32, stay: i32, fade_out: i32)` (ticks): call it before `show_title`.
- `set_tab_list_header_footer(header, footer)`.
- `world.broadcast_system_message(TextComponent, overlay: bool)` reaches everyone in one world. `server.broadcast(&str)` is plain text only.
- Each `TextComponent` is consumed, so build one per recipient. See `items-gui-commands-permissions.md`.

Inventory slots for `get_inventory_item(slot: u8)` / `set_inventory_item(slot: u8, Option<ItemStack>)` [SRC]:

| Slots | Meaning |
|---|---|
| 0-8 | hotbar |
| 9-35 | main |
| 36 | boots |
| 37 | leggings |
| 38 | chestplate |
| 39 | helmet |
| 40 | off-hand |

- `get_selected_slot() -> u8` (0-8).
- `get_item_in_hand(Hand)` / `set_item_in_hand(Hand, Option<ItemStack>)`, where `common::Hand::Right` = **main hand** and `Hand::Left` = off-hand [SRC].
- `set_inventory_item` syncs the client itself.
- `get_inventory() -> PlayerInventory`: `as_inventory()` (slots 0-35 only), `get_helmet()`/`set_helmet(..)`, `get_off_hand()`, `clear_all()`, and so on. `PlayerInventory::set_selected_slot` changes the server value only: no packet is sent, so the client may disagree.
- These slot numbers are **not** the window slot numbers of click events (see the GUI section in `items-gui-commands-permissions.md`).

Ray tracing:
- `ray_trace_block(max_distance: f64, include_fluids: bool) -> Option<RayTraceBlockResult { pos: BlockPos, face: BlockDirection, hit_pos: Position }>`
- `ray_trace_entity(max_distance: f64) -> Option<RayTraceEntityResult { entity, hit_pos, distance }>`
- `get_target_block(max_distance: u32) -> Option<Position>`
- `world.ray_trace_block(start, end, include_fluids)`
- Ray traces see loaded chunks only, and they **cannot see client-only fake entities**.

Abilities:
- `get_abilities() -> PlayerAbilities { invulnerable, flying, allow_flying, creative, allow_modify_world, fly_speed: f32, walk_speed: f32 }`, then `set_abilities(PlayerAbilities)`. It sends the abilities packet [SRC].
- `set_allow_flight(bool)`, `set_flying(bool)`, `set_fly_speed(f32)`, `set_walk_speed(f32)`, `set_invulnerable(bool)`.
- `set_movement_locked(bool)`: the server rejects the client's moves [SRC].

Dead or misleading APIs:
- `hide_player`/`show_player`/`can_see*` only keep a set: nothing is hidden.
- `set_respawn_location` is dead (see above).
- `send_block_change(pos, block_id: u16)` takes a **state id** despite the name. It is client-only and lost on chunk resend. `reset_block_change(pos)` undoes it.
- Typed `play_sound` traps.
- `world.save()` always returns `Ok`.
- `world.create_explosion(.., create_fire, ..)` ignores `create_fire`.
- `entity.get_max_air()` is a constant.

## Common mistakes

- Writing to, or reading from, a world area with no player near, and trusting the result: writes vanish and reads give 0.
- Calling `/forceload` or spawning an entity "to load the chunk". Neither loads anything [RUN].
- Storing a `Chunk` handle and using it later: `Chunk unloaded` kills the plugin.
- Passing an unchecked property to `resolve_block_state`. It can crash the server, or silently give the default state.
- Resolving block names per block in loops instead of caching ids. Using `get_block_state` (a large record) where `get_block_state_id` suffices.
- Using `world.set_block_state` with `BlockFlags::empty()` and wondering why players see nothing: `NOTIFY_LISTENERS` is missing.
- Forgetting `set_chunk_generator` after `create_world` on restart: new chunks get vanilla terrain.
- Assuming `get_name()` distinguishes the default overworld from the nether (both are `"world"`).
- Re-using a `World` after passing it to `teleport`/`teleport_world`/`entity.teleport`/`get_players_in_world`: it was consumed. Call `player.get_world()` or `server.get_world_by_name(..)` again.
- Using `teleport_world` from a handler for a move into a world with a plugin generator (possible deadlock). Using `entity.teleport` to move a non-player entity across worlds.
- Leaving spawned display entities behind. They persist to disk and multiply across restarts.
- Taking `Hand::Left` as the main hand: `Hand::Right` is the main hand.
