# Lifecycle, events, scheduler

> **Written for plugin API v0.1 (Pumpkin 0.2.2+26.3).** The project now targets v0.2 (Pumpkin
> 0.3.0+26.4-26.70). Host *behaviour* described here still applies unless `../SKILL.md` section 0 or
> `docs/port/research/api-v0.2-migration.md` says otherwise. *Signatures* changed: async host calls
> need `.await` (all `item-stack` and `gui` methods, block writes, spawns, teleports, packet sends,
> permission checks), event handlers take `EventRef`, and callbacks are `async fn`.


> **When to read this.** Read it before you:
> - edit `impl Plugin` (`on_load`/`on_unload`/`metadata`)
> - register or modify any event handler, or rely on an event firing or being cancellable
> - schedule tasks or use tick events
> - persist plugin data to disk
>
> Labels: [RUN] executed on this server build, [COMPILED] compiles against the pinned crate, [SRC] read from source, UNVERIFIED not confirmed.

## 1. The `Plugin` trait and registration

Exact API (`pumpkin_plugin_api` crate root, `lib.rs`):

```rust,ignore
pub trait Plugin: Send + Sync {
    fn new() -> Self where Self: Sized;
    fn metadata(&self) -> PluginMetadata;
    fn on_load(&self, _context: Context) -> Result<()> { Ok(()) }    // Context BY VALUE (the crate's doc example `&Context` is wrong)
    fn on_unload(&self, _context: Context) -> Result<()> { Ok(()) }
    fn handle_ipc_message(&self, _sender: wit::PluginId, _message: wit::IpcMessage) -> Result<wit::IpcMessage, String>; // default Err
}
pub struct PluginMetadata { pub name: String, pub version: String, pub authors: Vec<String>,
    pub description: String, pub dependencies: Vec<String>, pub permissions: Vec<String> }
pub type Result<T, E = String> = core::result::Result<T, E>;          // pumpkin_plugin_api::Result
// macro: pumpkin_plugin_api::register_plugin!(MyPlugin);              // exactly once per crate
```

`Context` methods [COMPILED]:
- `register_event_handler::<E, H>(&self, handler: H, priority: EventPriority, blocking: bool) -> Result<u32>`
- `register_command(&self, command: Command, permission: &str)`
- `register_permission(&self, p: &Permission) -> Result<(), String>`
- `get_data_folder(&self) -> String`
- `get_server(&self) -> Server`

`Context` also implements `scheduler::SchedulerExt`. You only get a `Context` inside `on_load`/`on_unload`. Register everything there.

Complete skeleton [COMPILED] (it matches `src/lib.rs`):

```rust
use std::sync::atomic::{AtomicU32, Ordering};
use pumpkin_plugin_api::{Context, Plugin, PluginMetadata, Server};
use pumpkin_plugin_api::events::{EventData, EventHandler, EventPriority, PlayerJoinEvent};
use pumpkin_plugin_api::scheduler::{self, SchedulerExt};

static TICK_TASK: AtomicU32 = AtomicU32::new(u32::MAX);

struct OnJoin;
impl EventHandler<PlayerJoinEvent> for OnJoin {
    fn handle(&self, _server: Server, event: EventData<PlayerJoinEvent>) -> EventData<PlayerJoinEvent> {
        let id = event.player.get_id();          // Uuid { high: u64, low: u64 } (Copy)
        tracing::info!("join {}", id);           // Uuid implements Display
        event                                    // ALWAYS return the event you were given
    }
}

struct WorldInAJar;
impl Plugin for WorldInAJar {
    fn new() -> Self { WorldInAJar }
    fn metadata(&self) -> PluginMetadata {
        PluginMetadata {
            name: "WorldInAJar".into(),          // = data folder name = permission namespace
            version: env!("CARGO_PKG_VERSION").into(),
            authors: vec!["Kuroizawa".into()],
            description: env!("CARGO_PKG_DESCRIPTION").into(),
            dependencies: vec![],                // a missing dependency name stops ALL plugins from loading
            permissions: vec!["fs.read.data".into(), "fs.write.data".into()],
        }
    }
    fn on_load(&self, context: Context) -> pumpkin_plugin_api::Result<()> {
        context.register_event_handler(OnJoin, EventPriority::Normal, false)?;
        let id = context.schedule_repeating_task(1, 1, |server: Server| { let _ = server.get_tps(); });
        TICK_TASK.store(id, Ordering::Relaxed);
        Ok(())
    }
    fn on_unload(&self, _context: Context) -> pumpkin_plugin_api::Result<()> {
        scheduler::cancel_task(TICK_TASK.swap(u32::MAX, Ordering::Relaxed));
        // final save of plugin state goes here (called on server stop and on /plugin unload)
        Ok(())
    }
}
pumpkin_plugin_api::register_plugin!(WorldInAJar);
```

Lifecycle facts:
- **Startup** [SRC]: all plugin files are instantiated, then sorted by `dependencies`. `on_load` is awaited for each plugin in turn. Returning `Err` from `on_load` means the plugin is not loaded. The log line `Loaded WorldInAJar (x.y.z)` means success [RUN].
- **World availability** [SRC]: the default worlds already exist when `on_load` runs. `ServerLoadEvent` fires once afterwards.
- **`on_unload`**: runs on `stop` [RUN: "All plugins unloaded successfully"] and on `/plugin unload`. When it starts, the plugin's queued tasks are already removed.
- **Commands and recipes on reload**: commands are deactivated on unload and re-activated by re-registering. Recipes, permissions and generator registrations are **not** removed on unload.
- **Reloading a dead plugin**: `/plugin unload WorldInAJar`, then `/plugin load <file>`, or restart the server.
- **`create_world` in `on_load`**: calling `server.create_world` inside `on_load` (through `context.get_server()`) is structurally allowed [SRC]. It was runtime-tested from a command [RUN], but **not** from `on_load` (UNVERIFIED). If it misbehaves, do it in a delayed task (`schedule_delayed_task(1, ..)`).
- **Keeping the `Server`**: `context.get_server()` from `on_load` returns an owned `Server`. One stored in a static was still usable from a later command [RUN]. Even so, prefer the `Server` that each callback receives.

## 2. Persisting data (WASI filesystem)

`context.get_data_folder()` returns `"data"` [RUN]. It maps to `run/plugins/data/WorldInAJar/` and needs the `fs.*.data` permissions. Everything outside that folder is invisible. There is no other storage API, apart from per-world/entity/item custom NBT. [COMPILED]:

```rust
fn save_atomic(name: &str, bytes: &[u8]) -> std::io::Result<()> {
    std::fs::create_dir_all("data")?;
    let tmp = format!("data/{name}.tmp");
    std::fs::write(&tmp, bytes)?;
    std::fs::rename(&tmp, format!("data/{name}"))   // atomic replace (wasmtime maps to renameat; not runtime-tested here)
}
fn load(name: &str) -> Option<Vec<u8>> { std::fs::read(format!("data/{name}")).ok() }
```

File I/O runs synchronously while the global guest permit is held. Save incrementally from a low-frequency task, and do a final save in `on_unload`.

## 3. Events: registration and semantics

Imports: every event marker type is re-exported flat from `pumpkin_plugin_api::events` (for example `events::PlayerJoinEvent`, `events::BlockBreakEvent`, `events::PlayerDeathEvent`, `events::InventoryClickEvent`). The data record type is `events::EventData<Marker>`, which is the same type as `pumpkin_plugin_api::events_wit::<Name>EventData` (for example `events_wit::BlockBreakEventData`).

```rust,ignore
pub trait EventHandler<E: FromIntoEvent> {
    fn handle(&self, server: Server, event: E::Data) -> E::Data;
}
// Context::register_event_handler<E, H>(&self, handler: H, event_priority: EventPriority, blocking: bool) -> Result<u32>
// EventPriority::{Highest, High, Normal, Low, Lowest}   -- IGNORED by the server
```

If one struct implements `EventHandler` for several events, call it with a turbofish: `context.register_event_handler::<InventoryClickEvent, _>(h, EventPriority::Normal, true)?`.

Semantics [SRC unless noted]:
- **`blocking: true`.** The record you return **replaces** the server's event. This is the only way to cancel (`event.cancelled = true`) or to modify the fields marked "applied" below. Blocking handlers run first, one after another, in registration order.
- **`blocking: false`.** You get a copy. Whatever you return is discarded, and `cancelled = true` does nothing. These handlers are still awaited, so the server waits for them anyway.
- **Priority is ignored.** Order = registration order across plugins (in load order), blocking handlers first.
- **Return the same record.** Always return the `E::Data` you received, with its embedded handles (`player`, `target_world`, `ItemStack`...). Do not `drop` or `take` them. The host deletes them after the handler returns, so copy the ids out if you need them later.
- **Re-entrancy.** A host call made inside a handler can deliver another event to you, nested [RUN]. See SKILL.md §1.7.
- **Cost.** Every registration costs a WASM round trip per occurrence, even when your handler returns at once. Do not register hot events (`PlayerMoveEvent`, `BlockPhysicsEvent`, `BlockFromToEvent`, packet events, tick events) unless you need them.
- **Common field types.**
  - `Position = (f64, f64, f64)`
  - `BlockPos { x: i32, y: i32, z: i32 }` (`pumpkin_plugin_api::common::BlockPos`)
  - `GameMode`, `Hand`, `ClickType` in `pumpkin_plugin_api::common`
  - `Screen` at the crate root
  - `World`/`Player` resources

Cancel example [COMPILED]:

```rust
use pumpkin_plugin_api::events::{BlockBreakEvent, EventHandler, EventPriority};
use pumpkin_plugin_api::events_wit::BlockBreakEventData;
use pumpkin_plugin_api::{Context, Server};

struct ProtectInterior;
impl EventHandler<BlockBreakEvent> for ProtectInterior {
    fn handle(&self, _server: Server, mut event: BlockBreakEventData) -> BlockBreakEventData {
        let Some(player) = event.player.as_ref() else { return event };   // None = fluid/piston/command break
        if player.get_world().get_name() == "wiaj_interior" && event.block_pos.y < 0 {
            event.cancelled = true;                                         // works because blocking = true
        }
        event
    }
}
fn register(context: &Context) -> pumpkin_plugin_api::Result<()> {
    context.register_event_handler(ProtectInterior, EventPriority::Normal, true)?;
    Ok(())
}
```

## 4. Gameplay event table

Column guide:
- **Fired?** whether the server constructs and fires the event at this tag.
- **Cancel?** whether `cancelled = true` in a *blocking* handler really prevents the action.
- **Applied** lists fields that a blocking handler may change and that the server reads back. Every other field is read-only information.

All marker types are `pumpkin_plugin_api::events::<Name>`. Fields are verbatim from the generated bindings.

### Players

| Event | Fired? | Cancel? / Applied | Fields | Quirks |
|---|---|---|---|---|
| `PlayerLoginEvent` | yes, before spawn | **yes**: kicks with `kick_message` | `player: Player, kick_message: TextComponent, cancelled: bool` | The way to reject a player. |
| `PlayerJoinEvent` | yes, after the player is in the world | no: only hides the join message. Applied: `join_message` | `player: Player, join_message: TextComponent, cancelled: bool` | The player is in the **default** world of their saved dimension, never a custom world. Move them yourself. |
| `PlayerLeaveEvent` | disconnect only (not world change) | no: only hides the message | `player: Player, leave_message: TextComponent, cancelled: bool` | The player is already removed from the world. Purge per-player state here. |
| `PlayerMoveEvent` | position packets that change position | **yes** (snap back). Applied: `to_position` | `player: Player, from_position: Position, to_position: Position, cancelled: bool` | Very hot (up to 20/s per player). No rotation. Not for passengers. Prefer polling `get_position()` in your tick task. |
| `PlayerTeleportEvent` | every server-side position set: API teleport, join spawn, respawn, end of a world change | yes, but **do not cancel** during a world change or respawn (the client hangs) | `player: Player, from_position: Position, to_position: Position, cancelled: bool` | `to_position` is NOT applied. No world in the record. Cross-world: `from == to`. |
| `PlayerChangeWorldEvent` | `teleport_world`, cross-world `teleport`, portals, cross-dimension respawn | **yes**. Applied: `new_world`, `position`, `yaw`, `pitch` | `player: Player, previous_world: World, new_world: World, position: Position, yaw: f32, pitch: f32, cancelled: bool` | Fires before the old world is left, so the source chunks are still loaded. |
| `PlayerChangedWorldEvent` | after `teleport_world` completes (not after respawn) | ignored | `player: Player, from_world: World, to_world: World, cancelled: bool` | |
| `PlayerRespawnEvent` | yes | none: nothing is applied | `player: Player, previous_world: World, respawned_world: World, position: Position, yaw: f32, pitch: f32, alive: bool` | Respawn picks a world by **dimension**. A player who dies in a custom overworld-type world respawns *in that custom world* at the main spawn x/z. Teleport after this event if needed. |
| `PlayerSpawnLocationEvent` | **respawn only** (not join) | Applied: `spawn_pos`. `cancelled` ignored | `player: Player, spawn_pos: Position, cancelled: bool` | The only working respawn-position hook. `player.set_respawn_location` is a dead store. |
| `PlayerSpawnChangeEvent` | bed, anchor, `/spawnpoint` | **yes**. Applied: `new_spawn` | `player: Player, new_spawn: Option<BlockPos>, forced: bool, cancelled: bool` | |
| `PlayerDeathEvent` | yes | partial: cancel skips death handling but does **not** revive. Applied: `death_message` | `player: Player, death_message: TextComponent, dropped_exp: i32, keep_inventory: bool, cancelled: bool` | `dropped_exp`/`keep_inventory` are ignored (game rule decides). |
| `PlayerGamemodeChangeEvent` | yes (also from `player.set_gamemode`) | **yes**. Applied: `new_gamemode` | `player: Player, previous_gamemode: GameMode, new_gamemode: GameMode, cancelled: bool` | Not fired when the mode is unchanged. |
| `PlayerInteractEvent` | right-click block, use item, left-click block (dig start), left-click air | **yes**: blocks use, placement, digging | `player: Player, action: InteractAction, clicked_pos: Option<BlockPos>, block: String, cancelled: bool` | `InteractAction::{LeftClickBlock, LeftClickAir, RightClickAir, RightClickBlock}`. 1 to 4 events per physical click: deduplicate per player per tick. No hand, face or item. `block` is `"stone"` **without** `minecraft:`. Empty-hand right-click on air: no event. |
| `PlayerInteractEntityEvent` | right/left click on a **server-known** entity | **yes**. Applied: `action` | `player: Player, entity_id: i32, action: EntityInteractionAction, sneaking: bool, cancelled: bool` | One right-click sends both `Interact` and `InteractAt`, so expect 2 events. |
| `PlayerInteractUnknownEntityEvent` | right-click on an id the server does not know (fake entities) | yes | `player: Player, entity_id: i32, action: EntityInteractionAction, cancelled: bool` | See `packets-virtual-entities.md`. A left-click on an unknown id **kicks** the player with no event. |
| `PlayerToggleSneakEvent` | sneak state changes | yes (server state only). Applied: `is_sneaking` | `player: Player, is_sneaking: bool, cancelled: bool` | The client's own pose is not corrected. |
| `PlayerToggleSprintEvent` / `PlayerToggleFlightEvent` | yes [SRC] | UNVERIFIED | `player: Player, is_sprinting: bool, cancelled: bool` / `player: Player, is_flying: bool, cancelled: bool` | |
| `PlayerItemHeldEvent` | hotbar selection | **yes** (client resynced) | `player: Player, previous_slot: u8, new_slot: u8, cancelled: bool` | `new_slot` is not applied. |
| `PlayerSwapHandsEvent` | F key | yes (no client resync) | `player: Player, cancelled: bool` | |
| `PlayerDropItemEvent` | **Q key on the held item only** | **yes** | `player: Player, item_name: String, count: u8, cancelled: bool` | Drops from an inventory screen come as `InventoryClickEvent` (`ClickType::Drop`/`ControlDrop`, or `slot == -999`). No components. |
| `PlayerChatEvent` | yes | **yes**. Applied: `message` | `player: Player, message: String, recipients: Vec<Player>, signature: Option<Vec<u8>>, cancelled: bool` | `AsyncPlayerChatEvent` is never fired. |
| `PlayerCommandSendEvent` | every `/command` typed by a player | **yes**. Applied: `command` (can rewrite) | `player: Player, command: String, cancelled: bool` | This is the pre-process hook. `PlayerCommandPreprocessEvent` is never fired. |
| `PlayerBedEnterEvent` | yes | **yes** | `player: Player, bed_pos: BlockPos, cancelled: bool` | |

### Blocks

| Event | Fired? | Cancel? / Applied | Fields | Quirks |
|---|---|---|---|---|
| `BlockCanBuildEvent` | player placement, before `BlockPlaceEvent` | **yes** (or `buildable = false`) | `block_to_build: String, buildable: bool, player: Player, block: String, cancelled: bool` | |
| `BlockPlaceEvent` | **player placements only** | **yes** (item not consumed) | `player: Player, block_placed: String, block_placed_against: String, block_pos: BlockPos, can_build: bool, cancelled: bool` | Names are `"minecraft:x"` (block, not state). `block_pos` = final position. No face, hand or against-position. Plugin `set_block_state`, buckets, pistons and fluids do not fire it. |
| `BlockBreakEvent` | player mining **and** ~70 non-player paths (fluids, pistons, unsupported blocks, `/fill destroy`) | **yes**. Applied: `should_drop` | `player: Option<Player>, block: String, block_pos: BlockPos, exp: u32, should_drop: bool, cancelled: bool` | **No world**: use `player.get_world()`. With `player == None` the world is unknown. The block is still present during the handler. Explosions and plugin writes do not fire it. |
| `BlockDamageEvent` | dig start | yes | `player: Player, block_pos: BlockPos, insta_break: bool, cancelled: bool` | `insta_break` is always false. |
| `EntityExplodeEvent` | every explosion | **yes**: whole explosion | `entity_id: i32, position: Position, yield_rate: f32, cancelled: bool` | `entity_id` is always 0. No world. |
| `BlockExplodeEvent` | explosions that break blocks | **yes**: all blocks | `block_pos: BlockPos, yield_rate: f32, cancelled: bool` | Centre only. No block list, no world. |
| `BlockPistonExtendEvent` / `BlockPistonRetractEvent` | yes | **yes** | `block_pos: BlockPos, direction: String, cancelled: bool` | No moved-block list. |
| `BlockFromToEvent` | fluid flow | fluid write only | `from_pos: BlockPos, to_pos: BlockPos, cancelled: bool` | `from_pos == to_pos` (destination). A replaced block is already broken. Hot. |
| `BlockPhysicsEvent` | **every neighbour update** | yes | `block_pos: BlockPos, changed_pos: BlockPos, cancelled: bool` | Extremely hot. Your own `set_block_state` re-enters it. Avoid. |
| `BlockBurnEvent` | fire consumes a block | **yes** | `igniting_block: String, block: String, block_pos: BlockPos, target_world: World, cancelled: bool` | Has a world. |
| `BlockGrowEvent` | crops only | **yes**. Applied: `new_state_id` | `target_world: World, old_block: String, old_state_id: u16, new_block: String, new_state_id: u16, block_pos: BlockPos, cancelled: bool` | |
| `BlockSpreadEvent` | fire spread only | **yes** | `source_pos: BlockPos, target_pos: BlockPos, target_world: World, new_state_id: u16, cancelled: bool` | |
| `LeavesDecayEvent` | yes | **yes** | `block_pos: BlockPos, target_world: World, cancelled: bool` | |

### Inventory, items, entities, worlds, server

| Event | Fired? | Cancel? / Applied | Fields | Quirks |
|---|---|---|---|---|
| `InventoryClickEvent` | every click packet, including the player's own inventory | **yes** (window resynced). Only `cancelled` is applied | `player: Player, window_type: Option<Screen>, click_type: ClickType, slot: i16, raw_slot: i16, clicked_item: Option<ItemStack>, cursor: Option<ItemStack>, hotbar_button: i32, cancelled: bool` | See `items-gui-commands-permissions.md` §GUI. |
| `InventoryCloseEvent` | client close, server close, replacement by a new screen, disconnect | n/a | `player: Player, window_type: Option<Screen>` | Also fired synchronously *inside* `player.open_gui(..)` when a screen was already open. |
| `InventoryOpenEvent` | block/entity screens. **Not plugin GUIs.** | **yes** | `player: Player, cancelled: bool` | Does not tell you what is being opened. |
| `InventoryDragEvent` | drag packets | **yes** | `player: Player, cancelled: bool` | |
| `CraftItemEvent` / `PrepareItemCraftEvent` | any click on slot 0 holding an item, **in any window** | **yes** | `player: Player, recipe_id: String, cancelled: bool` | `recipe_id` is the clicked item's key, not a recipe id. |
| `InventoryMoveItemEvent` | hopper **push** only | **yes** | `source_pos: BlockPos, target_pos: BlockPos, item_id: String, item_amount: u32, cancelled: bool` | Amount is always 1. No components. |
| `EntitySpawnEvent` | every `World::spawn_entity`, **including your own `world.spawn_entity`** [RUN] | **yes**, but `spawn_entity` still returns a handle to the never-added entity [RUN] | `entity_id: i32, entity_type: String, position: Position, target_world: World, cancelled: bool` | `entity_type` is the **numeric protocol id as a string** (marker → `"85"` [RUN]). |
| `CreatureSpawnEvent` | spawn eggs, mob buckets, dispensers **only** | **yes** | `entity_id: i32, entity_type: String, position: Position, target_world: World, spawn_reason: String, player: Option<Player>, cancelled: bool` | Not natural spawns. |
| `EntityDamageEvent` | yes | **yes**. Applied: `damage` | `entity_id: i32, damage: f32, damage_type: DamageType, cancelled: bool` | Followed by `EntityDamageByEntityEvent { entity_id, damager_id: i32, damage, cause: String, cancelled }`. |
| `EntityDeathEvent` | yes (players too) | n/a | `entity_id: i32, dropped_exp: i32` | |
| `EntityPickupItemEvent` | yes | **no for players** (item already inserted), yes for mobs | `entity_id: i32, item_name: String, count: u8, cancelled: bool` | `item_name` is a numeric entity-type id string. |
| `ItemSpawnEvent` | `drop_stack` paths (loot); **not** player throws | **yes** | `entity_id: i32, position: Position, item_name: String, cancelled: bool` | |
| `ItemDespawnEvent` | yes | yes, but it re-fires every tick while cancelled | `entity_id: i32, cancelled: bool` | |
| `WorldInitEvent` | `server.create_world` (blocking, inside your call) | n/a | `target_world: World` | Re-enters your plugin during `create_world`. |
| `WorldUnloadEvent` / `WorldSaveEvent` | yes | ignored | `target_world: World, cancelled` / `world_name: String, cancelled` | `world_name` is a `Debug` dump, not a name. |
| `ServerLoadEvent` | once at startup, after plugins load | n/a | `load_type: ServerLoadType` | |
| `ServerTickStartEvent` / `ServerTickEndEvent` | every tick loop, **even while `/tick freeze`** | n/a | `tick: i32` / `tick: i32, duration_nanos: i64` | Synchronous on the tick thread: your time is added to the tick. |
| `PacketReceivedEvent` / `PacketSentEvent` | yes | yes | see `packets-virtual-entities.md` | Very expensive. |

### NOT FIRED: do not rely on these

Their handlers register without error but are never called.
- **Chunks** [RUN]: `ChunkLoadEvent`, `ChunkUnloadEvent`, `ChunkSaveEvent`, `ChunkSendEvent`. Use polling instead: `world.get_chunk(cx, cz).is_some()`.
- **From reading the source** [SRC]:
  - `ChunkPopulateEvent`, `EntitiesLoadEvent`, `EntitiesUnloadEvent`
  - `WorldLoadEvent` (it fires before plugins load, and never for `create_world`)
  - `EntityRemoveEvent`, `BlockMultiPlaceEvent`, `BlockFadeEvent`
  - `EntityCombustByBlockEvent`, `EntityCombustByEntityEvent`
  - `EntityPortalEnterEvent`, `EntityPortalExitEvent`, `PlayerPortalEvent`
  - `PlayerPreLoginEvent`, `PlayerCommandPreprocessEvent`, `AsyncPlayerChatEvent`
  - `PlayerHideEntityEvent`, `PlayerShowEntityEvent`, `PlayerArmorStandManipulateEvent`, `PlayerNameEntityEvent`, `PlayerTakeLecternBookEvent`
  - `HangingBreakEvent`, `HangingBreakByEntityEvent`, `HangingPlaceEvent`
  - `FluidLevelChangeEvent`, `EntityBlockFormEvent`, `EntityTargetLivingEntityEvent`, `EntityTargetBlockEvent`
  - `DialogShowEvent`, `DialogClearEvent`
  - `SheepDyeWoolEvent`, `SheepRegrowWoolEvent`, `SlimeSplitEvent`, `VillagerAcquireTradeEvent`, `VillagerCareerChangeEvent`, `VillagerReplenishTradeEvent`, `VillagerReputationChangeEvent`, `CreeperPowerEvent`, `PigZapEvent`, `ExpBottleEvent`, `MapInitializeEvent`, `BellResonateEvent`, `SculkBloomEvent`, `WardenAngerChangeEvent`
- **Narrow only** (fires for one case): `BlockFormEvent` (basalt), `BlockGrowEvent` (crops), `BlockSpreadEvent` (fire), `EntityChangeBlockEvent` (enderman pickup), `EntityTeleportEvent` (random teleport; not API teleports), `CreatureSpawnEvent` (eggs/buckets/dispensers), `InventoryMoveItemEvent` (hopper push), `PlayerSpawnLocationEvent` (respawn), `PrepareAnvilEvent` (rename packet).

## 5. Scheduler and tick events

API (`pumpkin_plugin_api::scheduler`) [COMPILED]:

```rust,ignore
pub trait SchedulerExt {   // implemented for Context and Server
    fn schedule_delayed_task<F: Fn(Server) + Send + Sync + 'static>(&self, delay_ticks: u64, handler: F) -> u32;
    fn schedule_repeating_task<F: Fn(Server) + Send + Sync + 'static>(&self, delay_ticks: u64, period_ticks: u64, handler: F) -> u32;
}
pub fn schedule_delayed_task<F>(delay_ticks: u64, handler: F) -> u32;                     // free fn, no Context needed
pub fn schedule_repeating_task<F>(delay_ticks: u64, period_ticks: u64, handler: F) -> u32;
pub fn cancel_task(task_id: u32);
```

Facts [SRC]:
- **Closures leak.** Every `schedule_*` call stores its closure in a guest map that is **never pruned**, even after it has run or been cancelled. Scheduling one task per job leaks memory without bound.
- **Detached from the tick.** A due task is *spawned*. It may start in the middle of a tick, concurrently with world simulation. There is no overrun protection: if a run takes longer than its period, runs pile up and execute back to back.
- **Freeze.** Tasks do not run during `/tick freeze`.
- **`cancel_task`** only marks the id. A run that was already spawned still executes. Ids are global across plugins.
- **The task's `Server`** is deleted after the task returns. Storing it traps on the next use [RUN].

**Pattern: one repeating task with your own work queue and a time budget** [COMPILED]:

```rust
use std::collections::VecDeque;
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, Instant};
use pumpkin_plugin_api::{Context, Server, scheduler::SchedulerExt};

pub enum Job { Message { high: u64, low: u64, text: String } }
static QUEUE: LazyLock<Mutex<VecDeque<Job>>> = LazyLock::new(|| Mutex::new(VecDeque::new()));

pub fn enqueue(job: Job) {
    QUEUE.lock().unwrap_or_else(|e| e.into_inner()).push_back(job);
}

pub fn start(context: &Context) -> u32 {
    context.schedule_repeating_task(1, 1, |server: Server| {
        let budget = Duration::from_millis(5);
        let start = Instant::now();
        while start.elapsed() < budget {
            // pop under the lock, release it, THEN do host calls
            let next = QUEUE.lock().unwrap_or_else(|e| e.into_inner()).pop_front();
            let Some(job) = next else { break };
            run(&server, job);
        }
    })
}

fn run(server: &Server, job: Job) {
    match job {
        Job::Message { high, low, text } => {
            if let Some(p) = server.get_player_by_uuid(pumpkin_plugin_api::uuid::Uuid { high, low }) {
                p.send_system_message(pumpkin_plugin_api::text::TextComponent::text(&text), false);
            }
        }
    }
}
```

**Tick events** are the alternative: `ServerTickStartEvent { tick: i32 }` and `ServerTickEndEvent { tick: i32, duration_nanos: i64 }`, registered like any event.
- They are synchronous on the tick thread, so they cannot pile up, but every microsecond you spend lengthens the tick.
- They also fire while frozen.
- Use them when work must line up with tick boundaries, for example per-tick packet updates of fake entities. Otherwise use the repeating task.

## 6. IPC (rarely needed)

- **Send**: `pumpkin_plugin_api::ipc::send_ipc_message(recipient: &str, message: &[u8]) -> Result<Result<Vec<u8>, String>, ()>`.
- **Outer `Err(())`**: the recipient is not loaded.
- **Receive**: override `Plugin::handle_ipc_message`.
- **Re-entrancy**: the call is re-entrant, so do not hold locks across it.
- **Optional plugins**: never list an optional plugin (GourdPerms) in `dependencies`.

## Common mistakes

- Writing `fn on_load(&self, context: &Context)`. It is `context: Context` (by value).
- Cancelling in a handler registered with `blocking = false`, or expecting `EventPriority::Highest` to run first.
- Holding a `Mutex` guard while calling `player.*`/`world.*` inside a handler. The nested event panics with `cannot recursively acquire mutex` [RUN].
- Returning a newly built record, or `take()`-ing `event.player`, instead of returning the received record.
- Storing `event.player` (or the task's `Server`) in a static for later. Store `player.get_id()`.
- Using `ChunkLoadEvent`/`ChunkSendEvent` to detect loaded chunks. They never fire.
- Expecting `PlayerJoinEvent.cancelled = true` to reject a join (use `PlayerLoginEvent`), or `PlayerTeleportEvent.to_position` to redirect (use `PlayerChangeWorldEvent` for cross-world moves).
- Scheduling a new delayed task per job or per tick (leak), or doing unbounded work in one task run.
- Propagating `register_permission(..)?` errors on reload: `already registered` makes `on_load` fail.
- Assuming `BlockBreakEvent` means a player broke the block (`player` is often `None`), or that it carries the world.
