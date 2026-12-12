# Migration to plugin API v0.2 (Pumpkin 0.3.0+26.4-26.70, Minecraft 26.4)

Date: 2026-12-12. Phase 0 of `docs/port/plans/16-plugin-api-v0.2.md`.

Sources:
- **old**: `.reference/pumpkin` = tag `0.2.2+26.3-26.60` (WIT `v0.1`, the API the plugin 1.2.0 compiles against).
- **run-old**: `.reference/pumpkin-master` = commit `f8a6960` (the nightly server 1.2.0 was tested on, protocol 777, MC 26.3).
- **new**: `.reference/pumpkin-0.3` = tag `0.3.0+26.4-26.70` (commit `6f6321a`, WIT `v0.2`, protocol 778, MC 26.4).
  Paths without a prefix below are in **new** (`crates/...`).
- Server binary: GitHub release asset `pumpkin-X64-Linux` of `0.3.0+26.4-26.70`, sha256
  `2faa9a85fe88d8d11769e2d9fd470ca16a649e9d96ca4efbc4be7f8ca9751739` (matches `checksums.sha256` of
  the release), kept as `run/pumpkin-0.3.0`.

Labels: **[SRC]** read in the new source. **[BIN]** checked in the release binary with `grep -a`.
**[BUILD]** checked by compiling. **[RUN]** executed on the release server. Everything not labelled
[RUN] here was not executed in phase 0; phases 1-3 re-label what they verify.

## 1. The five facts that decide the port

1. **v0.1 is gone.** The WIT folder has only `crates/pumpkin-plugin-wit/v0.2/` [SRC]; the release binary
   contains 47 `pumpkin:plugin/*@0.2.0` interface names and no `@0.1.0` [BIN]. The SDK crate is
   `crates/pumpkin-plugin-api` (package `pumpkin:plugin@0.2.0`, `plugin.wit:5`).
2. **Target `wasm32-wasip3`.** `417e282` removed `wasmtime_wasi::p2::add_to_linker_async` and the
   p2 HTTP linker (`crates/pumpkin-wasm-host/src/runtime.rs:372-376` only adds `p3`); the binary has
   `wasi:filesystem/types@0.3` and no `@0.2` [BIN]. A `wasm32-wasip2` component imports
   `wasi:*@0.2.x` through `std` and cannot be linked any more. Upstream CI installs
   `wasm32-wasip3` for the SDK fixture (`.github/workflows/rust.yml:164`,
   `crates/pumpkin-plugin-api/tests/component.rs:3-4`). Rust ships the target prebuilt from **1.100**
   (stable 1.99.1 on this machine has no `rust-std` for it; `rustup target add` fails) [BUILD].
   A probe crate built with 1.100.1 for `wasm32-wasip3` imports only `wasi:*@0.3.0`
   (`filesystem/types`, `filesystem/preopens`, `clocks/monotonic-clock`, `clocks/system-clock`, `cli/*`)
   for `std::fs::write`, `std::fs::rename`, `SystemTime::now` and `Instant::now` [BUILD]. So `std::fs`,
   `Instant` and `SystemTime` keep working through WASI 0.3; the plugin needs no code change for them.
   The repository pins the toolchain in `rust-toolchain.toml` (`1.100.1`, target `wasm32-wasip3`).
3. **The API is async.** Every export callback is `async func` (`plugin.wit:94-145`): `on-load`,
   `on-unload`, `handle-event`, `handle-command`, `handle-command-suggestion`, `handle-task`,
   `handle-ipc-message`, the AI goal callbacks and `handle-generate-phase`. 241 host functions are
   `async func`. Which ones the plugin uses is listed in section 4. The rule of thumb in the WIT:
   **reads are synchronous, anything that changes the world, an item stack, an inventory, a GUI or
   a player (or may fire an event) is async.** Exceptions that matter here: **every `item-stack`
   method is async, getters included** (`item-stack.wit:39-163`, only the constructor and
   `from-nbt` are sync), and every `gui` method is async (`gui.wit:11-34`).
4. **The concurrency model is the old one, now visible.** One `LegacySyncReentry` policy is created
   per loader and shared by every Wasm plugin store (`crates/pumpkin-wasm-host/src/lib.rs:127`,
   `runtime.rs:160-164`). A root guest call takes a 1-permit semaphore (`crates/pumpkin-plugin-runtime/src/chain.rs:31-81`)
   and holds it until the call has finished, awaits included (`executor.rs:286-305`: `drop(root_admission)`
   after `call(...).await`). Calls on the same causal chain (a host import that fires one of our
   handlers) inherit the admission and run nested, up to depth 64 (`chain.rs:12`, `executor.rs:705-716`).
   So: **two roots never overlap** (an event on the network task and our tick task are still
   serialized), and **re-entry happens exactly where v0.1 had it, now at an `.await` of an async
   import** instead of inside a synchronous call. The SDK warns "a suspended callback may overlap
   another invocation in the same component. Do not hold locks or mutable borrows across `.await`"
   (`crates/pumpkin-plugin-api/src/lib.rs:11-13`), which is rule R2 unchanged.
5. **The data stays readable.** Block states are stored by name (WJS1/WJS2), no block or item name was
   removed in 26.4, metadata indexes of the displays and the mannequin are unchanged, the data folder
   is the same (`plugins/data/WorldInAJar`, `crates/pumpkin-core/src/plugin/api/context.rs:123-129`),
   and 26.3 chunks are within the supported data-version range. Details in section 7.

## 2. Build facts

| Fact | v0.1 (1.2.0) | v0.2 (1.3.0) | Source |
|---|---|---|---|
| Target | `wasm32-wasip2` | **`wasm32-wasip3`** | fact 2 above |
| Toolchain | stable (1.99) | **1.100.1** pinned (`rust-toolchain.toml`) | [BUILD] |
| Dependency | `pumpkin-plugin-api` git tag `0.2.2+26.3-26.60` | git tag `0.3.0+26.4-26.70`, same crate name | `crates/pumpkin-plugin-api/Cargo.toml` |
| `wit-bindgen` | sync | `0.64.1`, feature `async` | `Cargo.toml:351`, `crates/pumpkin-plugin-api/Cargo.toml` |
| Output path | `target/wasm32-wasip2/release/world_in_a_jar.wasm` | `target/wasm32-wasip3/release/world_in_a_jar.wasm` | |
| `register_plugin!(T)` | same form | same form; `T: Plugin + Send + Sync + 'static`, `new`/`metadata` sync, `on_load`/`on_unload`/`handle_ipc_message` `async fn` | `crates/pumpkin-plugin-api/src/lib.rs:177-247, 456-645` |
| `PluginMetadata` | SDK struct | the WIT record (same six fields) | `lib.rs:173`, `metadata.wit` |
| Permissions | `"fs.read.data"`, `"fs.write.data"` | same strings (`permissions::FS_READ_DATA`, `FS_WRITE_DATA`) | `crates/pumpkin-plugin-api/src/permissions.rs`; preopen `runtime.rs:499-511` |
| Data folder | `context.get_data_folder()` = `"data"` preopen of `plugins/data/WorldInAJar` | unchanged | `context.wit:67`, `crates/pumpkin-wasm-host/src/context.rs:723-727`, `runtime.rs:503-508` |
| Permission nodes | `WorldInAJar:<node>`, `register-permission` sync | unchanged (`context.wit:55`) | |
| Event registration | `register_event_handler(..) -> Result<u32, String>` | returns `u32`, no `Result` | `crates/pumpkin-plugin-api/src/events.rs:217-232` |
| Command registration | `context.register_command(cmd, perm)` sync | **async** (`context.wit:49`) | |
| Scheduler | `SchedulerExt` on `Context` | free functions `scheduler::schedule_repeating_task(delay, period, \|server\| async {..})`, `schedule_delayed_task`, `cancel_task` | `crates/pumpkin-plugin-api/src/scheduler.rs` |
| Delayed-task closure leak (S1) | leaked forever | **fixed**: a delayed handler is taken out of the table when it runs (`scheduler.rs` `dispatch`) | [SRC] |
| `std::fs`, `Instant`, `SystemTime` | WASI 0.2 | WASI 0.3, same `std` API | [BUILD] probe |
| Threads | `spawn` returns `Err` | unchanged (no threads in the target); futures are not `Send` | |

**Blocking code in an async handler.** A guest future that does not await (file I/O through `std`,
a long loop) simply runs to completion while it holds the root admission, exactly like a v0.1
handler: it stalls every Wasm plugin and, for handlers fired from the tick, the tick. `std::fs` on
`wasm32-wasip3` lowers the WASI 0.3 async filesystem calls synchronously (the guest blocks inside
the call), so the debounce/atomic-write rules (R8) stay as they are. Nothing in the plugin needs
an executor of its own: `wit-bindgen`'s async support drives the export futures.

**Concurrency and global state.** See fact 4. Consequences for this plugin:
- `static STATE` with `std::sync::Mutex` stays. A second lock attempt on the same mutex while a
  guard is alive is still a trap (no threads: the `std` mutex on this target cannot wait). Every
  `with_state(|s| ..)` closure must stay free of `.await` (it cannot contain one: the closures are
  synchronous) and no guard may live across an `.await`.
- Re-entry points move from "inside a host call" to "at an `.await` of an async host call". Every
  function that awaits a host call must re-read state after it, like after a host call in v0.1.
- The repeating tick task cannot overlap itself through the host (two roots never overlap), but a
  tick run that awaits a call that fires one of our handlers can be re-entered by that handler,
  which may itself want tick state. The tick keeps its `RUNNING` guard.
- `std::cell::RefCell` borrows must not live across `.await` either.

## 3. SDK-level changes (Rust types, not WIT)

| Old (v0.1 SDK) | New (v0.2 SDK) | Source |
|---|---|---|
| `EventHandler<E>::handle(&self, Server, EventData<E>) -> EventData<E>` | `async fn handle(&self, server: Server, event: EventRef<'_, E>)`; read with `event.get()`, write with `event.set(data)` or `event.update(\|e\| ..)`; `set` fails (`EventAccessError`) in a non-blocking handler | `crates/pumpkin-plugin-api/src/events.rs:84-181` |
| Event record type `PlayerJoinEventData` (`EventData<..>`) | record `PlayerJoinEvent` itself is the kind (`impl EventKind`) | `events.rs:244-283`, `events/kinds.rs` |
| `events::InteractAction` | `host::event::InteractAction` (no longer re-exported from `events`) | `event.wit` |
| `CommandHandler::handle(&self, sender, server, args) -> Result<i32, CommandError>` | `async fn handle(..)` | `crates/pumpkin-plugin-api/src/commands.rs` |
| `CommandSuggestionHandler::suggest` | `async fn suggest(..)` | `commands.rs` |
| `sender.has_permission(&server, node)` | `sender.has_permission(node).await` (no server argument) | `command.wit:134` |
| `context.schedule_repeating_task(..)` (`SchedulerExt`) | `scheduler::schedule_repeating_task(delay, period, f)` | `scheduler.rs` |
| `ChunkGenerator::generate_*(&self, &mut ChunkBuffer)` | `async fn generate_*(&self, chunk: ChunkBuffer)` (owned; `ChunkBuffer::set_block(&self, ..)`) | `crates/pumpkin-plugin-api/src/worldgen.rs:49-58, 132-140` |
| `RegistrableRecipe::register(..) -> Result` | `async` | `recipe.rs` |
| `PersistentDataHolder` getters/setters | `async fn` | `persistent_data.rs:118-136` |
| `Plugin::on_load(&self, Context)` sync | `async fn on_load(&self, context: Context)` | `lib.rs:205-218` |

## 4. Host functions the plugin uses

Method names were collected from `src/` (a method call `.name(` or `::name(` whose name exists in
the old WIT) and looked up in both WITs. A name can belong to several resources (the column lists
all owners with that name); the compiler in phase 1 is the authority on which one is called.
No function the plugin calls was removed. Only `has-permission` (command sender: the `server`
argument is gone) and `player.transfer` (a name match with our own `transfer` module; the plugin
never calls the player's server transfer) changed signature.

Status: *same* = unchanged; **async now** = `async func` in v0.2 (call sites need `.await`, callers
become `async fn`).

| Function (snake_case in Rust) | Owners in WIT (resource or interface) | v0.2 status | v0.2 location | call sites |
|---|---|---|---|---|
| `add_child` | text-component | same | `text.wit:28` | 3 |
| `argument` | command-node | same | `command.wit:19` | 5 |
| `as_entity` | living-entity, mob, player | same | `player.wit:843`, `world.wit:573`, `world.wit:652` | 24 |
| `as_inventory` | player-inventory | same | `inventory.wit:100` | 2 |
| `as_java` | player | same | `player.wit:1372` | 5 |
| `as_living` | entity, mob | same | `world.wit:549`, `world.wit:655` | 9 |
| `as_mob` | entity, living-entity | same | `world.wit:552`, `world.wit:576` | 7 |
| `as_player` | command-sender | same | `command.wit:130` | 10 |
| `block_state_to_info` | world | same | `world.wit:1268` | 6 |
| `bold` | text-component | same | `text.wit:41` | 1 |
| `cancel_task` | scheduler | same | `scheduler.wit:23` | 1 |
| `clear` | container-block-entity, inventory | **async now**/same | `block-entity.wit:32`, `inventory.wit:25` | 32 |
| `clear_dirty` | block-entity | same | `block-entity.wit:11` | 3 |
| `color_named` | text-component | same | `text.wit:36` | 1 |
| `command` | command-block-entity | same | `block-entity.wit:40` | 12 |
| `contains` | world-border | same | `world.wit:858` | 92 |
| `contains_item` | inventory | same | `inventory.wit:43` | 3 |
| `create_world` | server | **async now** | `server.wit:222` | 1 |
| `encode` | text-component | same | `text.wit:31` | 8 |
| `fill_biome` | chunk-buffer | same | `world.wit:1253` | 1 |
| `fill_cuboid` | chunk-buffer | same | `world.wit:1248` | 2 |
| `from_json` | text-component | same | `text.wit:24` | 10 |
| `generate` | uuid | same | `uuid.wit:9` | 2 |
| `get_absorption` | living-entity, player | same | `player.wit:1219`, `world.wit:599` | 1 |
| `get_age` | end-gateway-block-entity, living-entity | same | `block-entity.wit:249`, `world.wit:644` | 1 |
| `get_all_players` | server | same | `server.wit:201` | 11 |
| `get_all_worlds` | server | same | `server.wit:210` | 9 |
| `get_attribute_base` | living-entity | same | `world.wit:604` | 1 |
| `get_block_entity` | banner-block-entity, barrel-block-entity, beacon-block-entity, bed-block-entity, beehive-block-entity, bell-block-ent... | same | 54 definitions, e.g. `block-entity.wit:103` | 10 |
| `get_block_entity_nbt` | world | same | `world.wit:1159` | 2 |
| `get_block_state` | chunk, world | same | `world.wit:754`, `world.wit:968` | 3 |
| `get_block_state_by_id` | world | same | `world.wit:1313` | 2 |
| `get_block_state_id` | block-display-entity, chunk, chunk-buffer, world | same | `display.wit:106`, `world.wit:1241`, `world.wit:750`, `world.wit:965` | 37 |
| `get_camera_entity_id` | player | same | `player.wit:941` | 1 |
| `get_chunk` | world | same | `world.wit:930` | 39 |
| `get_command_sender_type` | command-sender | same | `command.wit:122` | 1 |
| `get_components` | item-stack | **async now** | `item-stack.wit:147` | 7 |
| `get_container` | barrel-block-entity, beacon-block-entity, blasting-furnace-block-entity, brewing-stand-block-entity, campfire-block-e... | same | 18 definitions, e.g. `block-entity.wit:126` | 21 |
| `get_count` | item-stack | **async now** | `item-stack.wit:42` | 19 |
| `get_custom_name` | banner-block-entity, entity, item-stack | **async now**/same | `block-entity.wit:132`, `item-stack.wit:133`, `world.wit:432` | 4 |
| `get_data_folder` | context | same | `context.wit:67` | 1 |
| `get_dimension` | world | same | `world.wit:1018` | 11 |
| `get_ender_chest` | player | same | `player.wit:1152` | 4 |
| `get_ender_chest_item` | player | same | `player.wit:1188` | 4 |
| `get_entities` | world | same | `world.wit:1129` | 11 |
| `get_equipment` | living-entity | same | `world.wit:613` | 1 |
| `get_eye_position` | entity | same | `world.wit:485` | 3 |
| `get_fire_ticks` | entity | same | `world.wit:439` | 1 |
| `get_gamemode` | player | same | `player.wit:860` | 13 |
| `get_health` | boss-bar, living-entity, player | **async now**/same | `boss-bar.wit:48`, `player.wit:1199`, `world.wit:582` | 2 |
| `get_height` | chunk-buffer, entity, interaction-entity | same | `display.wit:162`, `world.wit:1236`, `world.wit:467` | 1 |
| `get_id` | block-entity, entity, player, world | same | `block-entity.wit:9`, `player.wit:845`, `world.wit:407`, `world.wit:915` | 64 |
| `get_inventory` | container-block-entity, gui, player | **async now**/same | `block-entity.wit:26`, `gui.wit:11`, `player.wit:1150` | 2 |
| `get_inventory_item` | player | same | `player.wit:1159` | 25 |
| `get_item` | gui, inventory, item-display-entity | **async now**/same | `display.wit:116`, `gui.wit:13`, `inventory.wit:16` | 2 |
| `get_item_in_hand` | player, player-inventory | same | `inventory.wit:130`, `player.wit:1157` | 10 |
| `get_lore` | item-stack | **async now** | `item-stack.wit:126` | 2 |
| `get_max_count` | item-stack | **async now** | `item-stack.wit:47` | 2 |
| `get_max_health` | living-entity, player | same | `player.wit:1203`, `world.wit:584` | 1 |
| `get_min_y` | chunk-buffer, world | same | `world.wit:1084`, `world.wit:1234` | 17 |
| `get_mob_data` | mob | same | `world.wit:680` | 1 |
| `get_name` | command-sender, entity, jigsaw-block-entity, player, structure-block-block-entity, world | same | 6 definitions, e.g. `block-entity.wit:280` | 31 |
| `get_nearby_entities` | entity | same | `world.wit:487` | 11 |
| `get_passengers` | entity | same | `world.wit:491` | 2 |
| `get_pitch` | entity, player | same | `player.wit:856`, `world.wit:415` | 19 |
| `get_player_by_name` | server | same | `server.wit:204` | 1 |
| `get_player_by_uuid` | server | same | `server.wit:207` | 48 |
| `get_position` | block-entity, entity, player | same | `block-entity.wit:8`, `player.wit:852`, `world.wit:411` | 41 |
| `get_recipe_manager` | server | same | `server.wit:293` | 1 |
| `get_registry_key` | item-stack | **async now** | `item-stack.wit:39` | 14 |
| `get_selected_slot` | player, player-inventory | same | `inventory.wit:140`, `player.wit:1155` | 1 |
| `get_server` | context | same | `context.wit:70` | 4 |
| `get_size` | container-block-entity, gui, inventory, world-border | **async now**/same | `block-entity.wit:27`, `gui.wit:22`, `inventory.wit:10`, `world.wit:820` | 7 |
| `get_skin` | player | same | `player.wit:1256` | 1 |
| `get_spawn_location` | world | same | `world.wit:1021` | 1 |
| `get_stack` | container-block-entity | same | `block-entity.wit:29` | 8 |
| `get_text` | text-component, text-display-entity | same | `display.wit:129`, `text.wit:30` | 4 |
| `get_time_of_day` | world | same | `world.wit:1009` | 2 |
| `get_type` | entity, gui | **async now**/same | `gui.wit:16`, `world.wit:409` | 15 |
| `get_uuid` | entity | same | `world.wit:408` | 10 |
| `get_value` | consumed-args | same | `command.wit:236` | 3 |
| `get_vehicle` | entity | same | `world.wit:489` | 2 |
| `get_velocity` | entity | same | `world.wit:425` | 6 |
| `get_view_distance` | server | same | `server.wit:275` | 3 |
| `get_width` | entity, interaction-entity | same | `display.wit:159`, `world.wit:466` | 1 |
| `get_world` | entity, player | same | `player.wit:858`, `world.wit:412` | 42 |
| `get_world_by_name` | server | same | `server.wit:213` | 3 |
| `get_yaw` | entity, player | same | `player.wit:854`, `world.wit:414` | 23 |
| `has_custom_data` | block-entity, chunk, entity, item-stack, world | **async now**/same | 5 definitions, e.g. `block-entity.wit:20` | 2 |
| `has_gravity` | entity | same | `world.wit:463` | 3 |
| `has_permission` | command-sender, player | **async now**/**async now, signature changed** | `command.wit:134`, `player.wit:881` | 4 |
| `is_ai_disabled` | mob | same | `world.wit:662` | 1 |
| `is_custom_name_visible` | entity | same | `world.wit:434` | 1 |
| `is_dead` | living-entity | same | `world.wit:588` | 1 |
| `is_dirty` | block-entity | same | `block-entity.wit:10` | 5 |
| `is_empty` | container-block-entity, inventory | same | `block-entity.wit:28`, `inventory.wit:13` | 191 |
| `is_fall_flying` | entity | same | `world.wit:458` | 1 |
| `is_glowing` | entity | same | `world.wit:456` | 2 |
| `is_invisible` | entity | same | `world.wit:454` | 2 |
| `is_invulnerable` | entity | same | `world.wit:436` | 3 |
| `is_living` | entity | same | `world.wit:555` | 3 |
| `is_silent` | entity | same | `world.wit:461` | 3 |
| `is_sneaking` | entity | same | `world.wit:448` | 3 |
| `is_sprinting` | entity | same | `world.wit:450` | 1 |
| `is_swimming` | entity | same | `world.wit:452` | 1 |
| `italic` | text-component | same | `text.wit:42` | 1 |
| `literal` | command-node | same | `command.wit:18` | 22 |
| `obfuscated` | text-component | same | `text.wit:45` | 1 |
| `open_gui` | player | **async now** | `player.wit:1046` | 1 |
| `parse` | uuid | same | `uuid.wit:12` | 5 |
| `position` | command-sender | same | `command.wit:135` | 4 |
| `ray_trace_block` | entity, player, world | same | `player.wit:1319`, `world.wit:1147`, `world.wit:531` | 3 |
| `register_command` | context | **async now** | `context.wit:49` | 1 |
| `register_permission` | context | same | `context.wit:55` | 1 |
| `remove` | entity | same | `world.wit:525` | 193 |
| `reset_camera` | player | same | `player.wit:943` | 2 |
| `reset_player_time` | player | same | `player.wit:1272` | 2 |
| `reset_player_weather` | player | same | `player.wit:1281` | 1 |
| `resolve_block_state` | world | same | `world.wit:1258` | 7 |
| `respawn` | player | **async now** | `player.wit:1043` | 2 |
| `schedule_repeating_task` | scheduler | same | `scheduler.wit:18` | 1 |
| `send_ipc_message` | ipc | **async now** | `ipc.wit:9` | 2 |
| `send_message` | command-sender | same | `command.wit:124` | 1 |
| `send_packet` | bedrock-player, java-player | **async now** | `player.wit:1494`, `player.wit:1568` | 3 |
| `send_system_message` | command-sender, living-entity, player | same | `command.wit:125`, `player.wit:906`, `world.wit:646` | 1 |
| `set_absorption` | living-entity, player | same | `player.wit:1221`, `world.wit:600` | 2 |
| `set_age` | living-entity | same | `world.wit:645` | 1 |
| `set_ai_disabled` | mob | same | `world.wit:661` | 4 |
| `set_allow_grab_items` | gui | **async now** | `gui.wit:28` | 1 |
| `set_allow_put_items` | gui | **async now** | `gui.wit:34` | 1 |
| `set_attribute_base` | living-entity | same | `world.wit:605` | 1 |
| `set_block` | chunk, world | **async now**/same | `world.wit:766`, `world.wit:999` | 1 |
| `set_block_entity_nbt` | world | same | `world.wit:1163` | 1 |
| `set_block_state` | chunk, world | **async now**/same | `world.wit:758`, `world.wit:971` | 17 |
| `set_camera_entity_id` | player | same | `player.wit:938` | 4 |
| `set_chunk_generator` | world | same | `world.wit:1172` | 1 |
| `set_component` | item-stack | **async now** | `item-stack.wit:149` | 3 |
| `set_count` | item-stack | **async now** | `item-stack.wit:44` | 7 |
| `set_custom_name` | entity, item-stack | **async now**/same | `item-stack.wit:135`, `world.wit:430` | 13 |
| `set_custom_name_visible` | entity | same | `world.wit:433` | 7 |
| `set_ender_chest_item` | player | **async now** | `player.wit:1190` | 3 |
| `set_equipment` | living-entity | **async now** | `world.wit:614` | 3 |
| `set_fall_flying` | entity | same | `world.wit:459` | 1 |
| `set_fire_ticks` | entity | same | `world.wit:440` | 1 |
| `set_gamemode` | player | **async now** | `player.wit:862` | 3 |
| `set_glowing` | entity | same | `world.wit:457` | 3 |
| `set_has_gravity` | entity | same | `world.wit:464` | 4 |
| `set_health` | boss-bar, living-entity, player | **async now**/same | `boss-bar.wit:51`, `player.wit:1201`, `world.wit:583` | 2 |
| `set_inventory_item` | player | **async now** | `player.wit:1164` | 11 |
| `set_invisible` | entity | same | `world.wit:455` | 2 |
| `set_invulnerable` | entity, player | same | `player.wit:1145`, `world.wit:437` | 4 |
| `set_item` | gui, inventory, item-display-entity | **async now** | `display.wit:117`, `gui.wit:12`, `inventory.wit:19` | 7 |
| `set_item_in_hand` | player, player-inventory | **async now** | `inventory.wit:132`, `player.wit:1162` | 5 |
| `set_lore` | item-stack | **async now** | `item-stack.wit:128` | 5 |
| `set_max_health` | living-entity, player | same | `player.wit:1205`, `world.wit:585` | 2 |
| `set_mob_data` | mob | same | `world.wit:684` | 2 |
| `set_movement_locked` | player | same | `player.wit:1024` | 7 |
| `set_player_time` | player | same | `player.wit:1270` | 1 |
| `set_player_weather` | player | same | `player.wit:1279` | 1 |
| `set_raining` | world | **async now** | `world.wit:1036` | 1 |
| `set_rotation` | entity | same | `world.wit:469` | 6 |
| `set_silent` | entity | same | `world.wit:462` | 5 |
| `set_sneaking` | entity | same | `world.wit:449` | 1 |
| `set_sprinting` | entity | same | `world.wit:451` | 1 |
| `set_stack` | container-block-entity | **async now** | `block-entity.wit:30` | 12 |
| `set_swimming` | entity | **async now** | `world.wit:453` | 1 |
| `set_thundering` | world | **async now** | `world.wit:1042` | 1 |
| `set_velocity` | entity, player | same | `player.wit:996`, `world.wit:424` | 7 |
| `spawn_entity` | world | **async now** | `world.wit:1114` | 5 |
| `strikethrough` | text-component | same | `text.wit:44` | 1 |
| `teleport` | entity, player | **async now** | `player.wit:1039`, `world.wit:422` | 24 |
| `text` | text-component | same | `text.wit:6` | 36 |
| `then` | command, command-node | same | `command.wit:20`, `command.wit:242` | 38 |
| `to_json` | text-component | same | `text.wit:26` | 23 |
| `to_string` | uuid | same | `uuid.wit:15` | 65 |
| `transfer` | player | **async now, signature changed** | `player.wit:1064` | 22 |
| `underlined` | text-component | same | `text.wit:43` | 1 |
| `viewer_count` | barrel-block-entity, chest-block-entity, ender-chest-block-entity, shulker-box-block-entity, trapped-chest-block-entity | same | 5 definitions, e.g. `block-entity.wit:127` | 1 |
| `world` | command-sender | same | `command.wit:136` | 90 |

Whole resources that turned async (every method the plugin calls on them needs `.await`):
- `item-stack`: all methods except the constructor and `from-nbt` (`item-stack.wit:39-163`).
  This includes the getters `get-count`, `get-registry-key`, `has-custom-data`, `get-custom-data`,
  `get-components`, `get-lore`, `get-custom-name`, `get-max-count`.
- `gui`: all eleven methods (`gui.wit:11-34`).
- `inventory`: the writers and the matchers (`inventory.wit:19-133`); `get-item`, `get-size`,
  `get-cursor-item`, `get-max-stack-size` stay sync.
- `world`: the block writers (`set-block-state` `world.wit:971`, `set-block` `:999`, `break-block*`),
  `spawn-entity` `:1114`, `drop-*`, `set-raining`/`set-thundering`, chunk loading (`:942-949`);
  **all block and entity reads stay sync** (`get-block-state-id`, `get-chunk`, `get-entities*`).
- `entity`/`living-entity`: `teleport` (`world.wit:422`), `set-swimming`, `set-equipment`, `set-item-stack`, damage/heal.
- `player`: `teleport`/`teleport-world` (`player.wit:1039-1041`), `set-gamemode` `:862`,
  `has-permission` `:881`, `open-gui` `:1046`, `respawn` `:1043`, `set-item-in-hand`,
  `set-inventory-item` `:1164`, `set-ender-chest-item` `:1190`; `java-player.send-packet` `:1494`.
  `send-raw-packet` (`:1497`) is sync.
- `block-entity`: only `container-block-entity.set-stack` (`block-entity.wit:30`).
- `display`: only `item-display-entity.set-item` (`display.wit:117`).
- `server`: `create-world` (`server.wit:222`), `execute-command`, `unload-world`, `save-all`.
- `context`: `register-command` (`context.wit:49`).
- `ipc`: `send-ipc-message` (`ipc.wit:9`).
- `recipe`: `register-shaped`/`-shapeless`/`-cooking`.
- unchanged and sync: `scheduler`, `text`, `uuid`, `permission`, `java-packets` records, `command`
  (except `command-sender.has-permission`), `block-entity` reads, `world` reads.

## 5. Events the plugin registers

Every record kept its name minus the `-data` suffix (`player-join-event-data` → `player-join-event`)
and the SDK calls it by the record (`PlayerJoinEvent`). Fire sites were counted in
`pumpkin-core`/`pumpkin` for run-old and new: every event below still has its fire site.

| Event | Fields v0.2 (`event.wit`) | Change | Fire site (new) |
|---|---|---|---|
| `inventory-click` | `:225` | same | `crates/pumpkin-core/src/entity/player.rs:7666` |
| `player-join` / `player-leave` | `:35` / `:41` | same | `world/mod.rs:4272` / `:6082` |
| `block-place` | `:295` | same (still no hand, no item, no against-position) | `block/registry.rs:855` |
| `player-drop-item` | `:1059` | same (still no stack) | `entity/player.rs:6580` |
| `block-break` | `:251` | **+ `target-world`** | `world/mod.rs:6715` |
| `entity-pickup-item` | `:596` | same | `entity/item.rs:817` |
| `player-toggle-sneak` | `:200` | same | `entity/player/client_move.rs:85` |
| `player-respawn` | `:107` | same | `world/mod.rs:5186` |
| `inventory-close` | `:237` | same | `entity/player.rs:7221` |
| `craft-item` | `:1828` | same (`recipe-id` still the clicked item key) | `entity/player.rs:7759` |
| `player-teleport` | `:90` | same | |
| `player-spawn-location` | `:1375` | same | `world/mod.rs:5086` |
| `player-interact` | `:190` | **+ `clicked-face: option<block-direction>`, + `hand: hand`** | 5 sites, e.g. `net/bedrock/play/inventory_action.rs:334` |
| `player-gamemode-change` | `:134` | same | |
| `player-change-world` / `player-changed-world` | `:97` / `:1134` | same | |
| `item-merge` | `:819` | same | `entity/item.rs:336` |
| `inventory-pickup-item` | `:1903` | same | `block/entities/hopper.rs:505` |
| `entity-explode` | `:581` | **+ `target-world`, + `affected-blocks: list<block-pos>`** | `world/explosion.rs:929` |
| `block-explode` | `:1445` | **+ `target-world`, + `affected-blocks`** | `world/explosion.rs:956` |
| `block-piston-extend` / `-retract` | `:1460` / `:1468` | **+ `target-world`, + `blocks: list<block-pos>`** | `block/blocks/piston/piston.rs:147` / `:235` |
| `player-death` | `:519` | same | `entity/living.rs:3238` |

Dispatch (`crates/pumpkin-core/src/plugin/mod.rs:2280-2318`): blocking handlers run one after the
other and may edit the event; then all non-blocking handlers run (`join_all`) on a read-only view;
the firing code awaits both. A non-blocking handler is therefore still awaited by the firing
site, as in v0.1.

## 6. Packets and protocol 26.3 (777) → 26.4 (778)

| What | 26.3 (run-old) | 26.4 (new) | Effect on the plugin |
|---|---|---|---|
| `CSpawnEntity` record | `java-packets.wit:2019` (old) | `:2146`, same fields | none |
| `CSetEntityMetadata` record | same | `:1327`, same fields | none |
| `CRemoveEntities` record | same | `:1984`, same | none |
| `CBlockUpdate` record | same | `:819`, same | none |
| `block_display` entity type id | 15 | 15 (`pumpkin-data/src/generated/entity_type.rs:1401-1402`) | none |
| `mannequin` entity type id | 84 | **86** (`entity_type.rs:7252-7253`) | `wiaj_core::preview::wire::R_MANNEQUIN` must become 86 (it documents the id; the mirror itself is spawned by `EntityType::Mannequin`, which follows the enum) |
| `item` entity type id | 72 | 74 | not used as a number by the plugin |
| Metadata serializer ids (byte 0, float 3, boolean 8, block_state 14, vector3 39, optional component 6, resolvable profile 41) | | identical (`meta_data_type.rs`) | none |
| Tracked-data indexes of `block_display` and `mannequin` | | identical (all 3 532 entries of 26.3 are unchanged in 26.4; 63 new entries belong to the new `frostbite` mob and a new drowned field) | none |
| Block state ids | | **shifted for 958 of 1 286 blocks** (25 new blocks: calcite, packed ice and snow brick families, `icicle`, `brittle_ice`, ...) | the plugin resolves ids at run time from names (`resolve_block_state`, `src/interior/palette.rs`) and sends `CBlockUpdate`/block-display ids from those, so nothing is hard-coded. The goldens in `wire.rs` tests use literal ids only as bytes |
| `jukebox` | `has_record` | `has_record`, **+ `playlist_mode`** | a stored `minecraft:jukebox[has_record=true]` resolves with `playlist_mode` at its default |
| Particle / sound ids | | `particles.json` changed by 5 bytes | the plugin sends sounds with `play_custom_sound("minecraft:...")` (by name) and particles by name; to re-check in phase 2 selftest |

The bot (`tools/wiaj-bot`) decodes with `pumpkin_protocol`/`pumpkin_data` at run-old (`f8a6960`); it
moves to the tag `0.3.0+26.4-26.70` (protocol 778) in phase 3.

## 7. Data of an existing 1.2.0 installation

| Data | Stored as | 26.4 risk | Verdict |
|---|---|---|---|
| Interiors (`cells/*.wjs`, WJS1/WJS2) | palette of canonical block state **strings** (`crates/wiaj-core/src/snapshot_codec.rs:6-8`) and raw block-entity NBT | no block name removed (registry diff: 1 286 → 1 311 names, 0 removed); one property added (`jukebox.playlist_mode`) | loads unchanged; ids are resolved on load |
| Materialization maps (WJM2) | chunk bitmap, no ids | none | unchanged |
| `jars.json`, sessions, deferred queue, pending ops, spectators | JSON with names, UUIDs, world keys, item blobs | item blobs hold item names and components | unchanged (no item removed) |
| Interior world chunks (`world/<interior>/region`) | Anvil, palettes by name, `DataVersion` of 26.3 | Pumpkin accepts data versions 4435..`WORLD_VERSION` (`crates/pumpkin-world/src/world_info/mod.rs:15-16`); 26.3 is inside; Pumpkin has no data fixer and reads palettes by name | loads; to verify in phase 2 against a 1.2.0 copy |
| Jar items in player inventories and containers | item components in the player/chunk NBT, written by the server | `data_component.json` changed (new components appended); custom data and lore unchanged | survive (to verify in phase 2/3) |
| Players inside a jar | their position in the interior world plus our `sessions` file | interior world is re-created on load (`create_world`) as before | unchanged; rejoin path re-tested by the bot |

An upgrade from 1.2.0 needs nothing: replace the server binary (0.3.0 or later) and the plugin file.

## 8. The v0.1 workarounds and what v0.2 offers

IDs from `docs/port/UPSTREAM.md` (written for master `f8a6960`). Status re-checked on the tag.
"Work" is the size of a replacement, "risk" what it could break.

| ID | Workaround | v0.2 at `0.3.0` | Native now? | Work | Risk |
|---|---|---|---|---|---|
| I1 | drop a stack at a position: bat death-drop + deferred | `world.drop-item` / `drop-item-naturally` / `drop-stack` (`world.wit:1117-1123`) | **yes** | medium (`src/drop.rs`, deferred action kept for unloaded chunks) | low; item entity behaviour (motion, pickup delay) to compare |
| I2 | read an item entity's stack: helper pickup / oracle | `entity.get-item-stack` (`world.wit:561`) | **yes** | medium-large (`src/carrier.rs`, `src/transfer/items.rs`) | medium |
| I3 | item events carry no stack | still none (`event.wit:1059`, `:596`, `:1903`) | no | — | — |
| I4 | lore of jar items on the ground | `entity.set-item-stack` (`world.wit:563`) | **yes** | small | low |
| I5 | give with overflow | `player-inventory.give-item(item, drop-leftover)` (`inventory.wit:106`), `add-item(s)` (`:50-53`) | **yes** | small | Java behaviour says "inventory full" refusal (R9): only usable with `drop-leftover = false` |
| I6 | `get-max-count` ignores `max_stack_size` | `inventory.get-max-stack-size` (`inventory.wit:46`) is the inventory's, not the item's | partial | — | keep |
| I8 | no `ItemStack` clone | `item-stack.clone` (`item-stack.wit:50`) | **yes** | small, optional | none |
| I9 | recipe output loses components (knowledge-book stand-in) | result still reduced to id + count (`crates/pumpkin-wasm-host/src/recipe.rs:51-53, 86-88, 120-122`) | **no** | — | keep |
| I10 | recipes not unregistrable | no unregister in `recipe.wit` | no | — | keep |
| I11 | `count_item` id-only | `count-matching`, `first-matching`, `contains-at-least` (`inventory.wit:82-91`) | **yes** | small | component equality semantics to check |
| G1 | cursor item not writable (hotbar-key gesture) | `get-cursor-item` / `set-cursor-item` (`inventory.wit:109-112`) | **yes** | medium | the gesture is player-facing behaviour; adding a cursor path is an addition, not a replacement |
| G2 | click event applies only `cancelled` | unchanged | no | — | keep |
| G3 | no GUI identity in clicks | unchanged (`window-type` only) | no | — | keep |
| G4 | no API to close a GUI | `player.close-inventory`, `has-open-inventory` (`player.wit:1048-1050`) | **yes** | small (`src/back.rs`) | low |
| G5 | containers/item entities not enumerable | `chunk.get-entities` (`world.wit:740`), `world.get-entities-in-box` (`:1138`); no block-entity enumeration | partial | large | keep for now |
| G6 | anvil rename polled | `prepare-anvil-event` still `rename-text`, `repair-cost` (`event.wit:1910-1914`) | no | — | keep |
| G7 | `craft-item.recipe-id` is the item key | unchanged | no | — | keep |
| C1 | no force-load | `set-chunk-force-loaded` (`world.wit:959`), `chunk.set-force-loaded` (`:737`) | **yes** | large (D1/D12 design) | high; architecture decision, not a drop-in |
| C2 | "is the chunk loaded" probe | `is-chunk-loaded` (`world.wit:939`) | yes | trivial | none |
| C4 | no async chunk load | `load-chunk`, `get-chunk-at-async`, `is-chunk-generated` (`world.wit:942-949`) | **yes** | large (deferred queue design) | high |
| C6 | no bulk block access | still none | no | — | keep |
| C7 | max height assumed 320 | `world.get-max-y` (`world.wit:1087`) | **yes** | trivial | none |
| C9/C10/C11 | host traps/crashes on bad input | unchanged | no | — | keep the guards |
| E1 | entities cannot change worlds | `entity.teleport(pos, world)` (`world.wit:422`): to check whether the host now honours the world | to verify | — | keep until verified |
| E3 | mannequin skin by own packet | no profile setter in `world.wit`/`display.wit` | no | — | keep (fix `R_MANNEQUIN`) |
| P1 | no raw packets | `java-player.send-raw-packet(id, bytes)` (`player.wit:1497`) | yes | not needed (the supported packets suffice) | — |
| V1 | interact event: no face/hand, 1-4 per click | **`clicked-face` and `hand` added** (`event.wit:190`) | partial | medium (`src/listener/interact.rs` ray trace + dedupe) | medium; the duplicate events remain to be measured |
| V3 | block-place without hand/item | unchanged | no | — | keep |
| V4 | block-break without world | **`target-world` added** (`event.wit:251`) | yes | small (`src/listener/break_.rs`) | low |
| V5 | explosion/piston without blocks or world | **`affected-blocks`, `blocks`, `target-world` added** (`event.wit:581, 1445, 1460, 1468`) | yes | medium (`src/listener/protect.rs` integrity sweep) | medium: keep the sweep as a safety net |
| V7 | teleport-event `to` not applied | not re-checked | — | — | keep |
| V9 | no cheap move event (position polling) | `player-move-event` still fires per movement packet; handlers now async and still awaited on the network task | no | — | keep polling (R6) |
| W1 | custom worlds not remembered | `create-world-with-seed` added (`server.wit:226`), no persistence of plugin generators | no | — | keep |
| K2 | `require-with-handler-id` traps | still `Err("require_with_handler_id not implemented")` (`crates/pumpkin-wasm-host/src/commands/mod.rs:623-629`) | no | — | keep |
| S1 | scheduling leaks closures | delayed tasks are freed after running (`crates/pumpkin-plugin-api/src/scheduler.rs`) | yes | — | keep one repeating task anyway (R7) |

### 8.1 The rest of the list (owner's phase 4 rule: complete inventory)

Every `// UPSTREAM <id>` marker in `src/` (47 markers, 46 ids), every PARITY decision and every
polling loop, stand-in item and packet trick, not only the ones a v0.2 function obviously replaces.
Source references are to the 0.3.0 tag (`.reference/pumpkin-0.3`).

| ID | Workaround | v0.2 at `0.3.0` | Native now? |
|---|---|---|---|
| I7 | plain custom names, `§` lore (styling was flattened) | fixed in core before v0.2 (UPSTREAM.md); text components unchanged in `text.wit` | phase 4: verify, then use styled names |
| C3 | chunk load/unload/save polled (D12) | `ChunkLoadEvent`/`ChunkSaveEvent`: no fire site; `ChunkUnloadEvent` only in `World::unload_chunk` (`world/mod.rs:9058-9063`), which has no caller (`chunker.rs:149` calls the packet sender's `unload_chunk`) | no: keep polling |
| C5 | never touch unloaded chunks | by design; avoidable only through C1/C4 | with C1/C4 |
| C8 | block-entity NBT validated before `set-block-entity-nbt` | invalid NBT still traps | no: keep the validation |
| C10/C11 | validated state ids, no kept `Chunk` handles | unchanged; `chunk.is-loaded`, `entity.is-valid` exist as extra pre-checks | keep (guards) |
| E2 | entity state through API getters, no NBT | `world.wit` has no entity NBT read/write | no |
| E4 | void biome so no natural spawns | `CreatureSpawnEvent` fires only from `World::spawn_creature` (`world/mod.rs:6212`), called by spawn eggs, buckets and dispensers, not by natural spawning | no: keep the void biome |
| E5 | `entity-spawn.entity_type` id mapping | not re-checked | phase 4: verify |
| E6 | client-only entities for per-viewer previews | `player.hide-player` / `can-see` (`player.wit:1300-1306`) cover players only; no entity visibility | no |
| P2 | hand-written metadata bytes | no typed metadata API | no |
| P3 | per-tick packet budget | sends are non-blocking, 64 MB pending disconnects (host behaviour, not a missing API) | keep |
| V2 | registration order instead of priority | dispatch runs blocking handlers in order (`plugin/mod.rs:2280-2318`) | phase 4: verify priority |
| V6 | sweeps for entity-remove, block-fade, multi-place, world-load of created worlds | `EntityRemoveEvent`, `BlockFadeEvent`, `BlockMultiPlaceEvent`: no fire site; `WorldLoadEvent` only for the worlds loaded at startup (`server/mod.rs:518-521`) | no |
| V8 | spawn-location event + tick re-check for respawn | not re-checked | phase 4: verify |
| V10 | bed hand told apart by name suffix | interact event has `hand` (`event.wit:190`) | **yes**, with V1 |
| V11 | world-save name not used | — | nothing to replace |
| W2 | persisted sessions + rejoin teleport | players still rejoin in the default world (no plugin world persistence, see W1) | no |
| W3 | DH level key | not re-checked | phase 4: verify |
| W4 / D9 | per-player weather/time; interior mob-spawning PARTIAL | `create_world` hands every new world the server's `level_info` (`server/mod.rs:591, 640`); `world.set-game-rule` (`world.wit:1186`) writes that shared copy | no |
| W5 | player-time offset kept in 0..24000 | not re-checked | phase 4: verify |
| K3 | safe argument types only | not re-checked | phase 4: verify |
| K5 | no `/data … from entity`, no `execute store` | the plugin no longer uses commands for this | nothing to replace |
| Q1 / D10 | `WorldInAJar:<node>` names | by design (`context.rs`) | — |
| S2 | tasks pause during `/tick freeze` | not re-checked | phase 4: verify |
| S3 / D4 | budgeted queues, one repeating task | one shared root permit still (`wasm-host/src/lib.rs:127`, `executor.rs:286-305`) | no |
| S4 | panic-free code | a trap still kills the store | no |
| D2 | interior snapshots | needed while interiors unload (C1 decides) | with C1 |
| D3 | `create_world` + generator on every load | W1 still missing | no |
| D5 | real-entity mirrors + supported packets only | see P1, P2, E3, E6 | no (P1 raw packets not needed) |
| D6 | marker items for recipe outputs | see I9 | no |
| D7 | barrel/bat drop, helper pickup, hotbar gesture | see I1, I2, G1 | **yes** |
| D8 | ray trace + dedupe | see V1, V10 | partial |
| D12 | persistent deferred queue | see C1, C4: force-load and async chunk load exist | **yes**, to design |
| E7 | an entity found by id or uuid by walking `world.get-entities()` (`carrier.rs` item position, `recall.rs` item removal, `preview/mirrors.rs` removal by id) | `world.get-entity-by-id` / `get-entity-by-uuid` (`world.wit:1132-1135`, host `world.rs:1249-1278`) | **yes** |
| E8 | entities in a box by walking `get-entities()` and filtering by position (`preview/mirrors.rs` nearby scan) | `world.get-entities-in-box` (`world.wit:1138`, host `world.rs:1280+`) | **yes** (verify the box test matches: the host uses the bounding box, the plugin the position) |


`execute_command`: the plugin has no call to it (`grep -rn execute_command src` is empty), so there
is nothing to replace there.

Phase 4 candidates in order of value/risk: I1 (drop-item), C7 (max y), V4 (break world), G4
(close inventory), I4 (ground lore), V1/V10 (interact face/hand), I11, I5, I2 (item entity stack),
G1 (cursor), V5 (explosion/piston block lists), C2 (`is-chunk-loaded`), then C1/C4 (force-load and
async chunk load in place of the deferred queue). By the owner's rule (plan 16 phase 4) every "yes"
row is replaced unless a scenario shows the native route failing; C1/C4 change D1/D12 and need their
own edge-case matrix before any code.

## 9. Edge cases (plan table, extended)

| Case | Answer |
|---|---|
| Handler concurrency | Two root calls never run at once (shared 1-permit admission, `chain.rs:31-81`, held to the end of the call, `executor.rs:286-305`). The tick task is serialized with events as before. |
| Re-entrancy | A host import that fires one of our handlers runs it nested on the same chain (`executor.rs:705-716`); the outer call is suspended at its `.await`. Same as v0.1. Our state mutex is never held across an `.await`, so no self-deadlock; the `BUSY` flags of v0.1 keep working. |
| Await while locked | `with_state` closures are synchronous, so they cannot await. The port must not introduce `let g = STATE.lock(); ... .await`. Checked by grep in phase 1 (`lock()` spans). |
| Unload during work | `on_unload` is a root call: it waits for the running tick to finish (admission). It flushes previews, interiors and storage as before; `cancel_task` stops later runs (`scheduler.rs` `cancel_task`). |
| Old world on new server | **Correction (phase 3):** only Anvil worlds store palettes by name. Pumpkin's default chunk format `pump` stores raw block-state ids (`pumpkin-world/src/chunk/palette.rs:1077-1102`, read back without a DataVersion check, `chunk/format/mod.rs:1068`), and 26.4 shifted the ids, so a pump world written by the 26.3 server shows wrong blocks on 0.3.0 (a 1.2.0 test world: the old padding barriers came back as other blocks, `cleared=0`, about 5 800 foreign blocks per jar; the bot fixture: a barrier came back as `dark_oak_stairs`). Upgrade path, verified with a 1.2.0 copy (14 interiors `missing=0`, 6 miniatures shown, padding migrated `cleared=1442`): run the **old** server once with `--convert-world anvil` (it exits after converting; `converter.rs:336-368` covers `world/`, `DIM-1`, `DIM1`, `dimensions/*/*` but not `world/world_in_a_jar`, so run it a second time with `default_level_name = "world/world_in_a_jar"`), then start 0.3.0, which converts Anvil back to the configured format on load (`level.rs:267-285`). Plugin data (JSON, `WJS2` snapshots) is by name and loads unchanged. |
| Stored block states | By name (section 7); no remap table needed. |
| Players inside a jar during the upgrade | Sessions file and interior world unchanged; first join re-creates the world and returns/keeps the player as on 1.2.0. |
| Carried jar items | Item components unchanged for custom data/lore/name; to check by bot scenario (inventory survives a restart). |
| Miniature packets | Same packet records, same metadata indexes, block_display id 15; `R_MANNEQUIN` 84 → 86. |
| Integrations absent | Voice and DH plugins are v0.1 components and will not load; `send_ipc_message` to a plugin that is not loaded returns an error → link state `absent`, one INFO line (to verify by smoke). |
| Permissions | Same declaration strings, same `WorldInAJar:` namespace (`context.wit:55`). `has-permission` is async and no longer takes the server. |
| A future dropped un-awaited | Calling an async import without `.await` does **nothing** and compiles with only a `must_use` warning: the plugin crate denies `unused_must_use` so a forgotten `.await` is a build error. |
| Async recursion | A recursive `async fn` needs boxing; the port keeps recursion out of async paths. |
| `ItemStack` getters async | Item checks inside sort/filter closures (`iter().filter(\|s\| s.has_custom_data(..))`) have to become loops. |
| Sync generator callbacks | `ChunkGenerator` methods are async; our generator does no host calls, so it simply becomes `async fn`. |
| Third-party plugins in bot scenarios | They are v0.1/wasip2 builds; the server refuses them. Scenarios that need them are skipped by the existing `# plugins:` rule. |

## 10. Integrations

`src/voice.rs` and `src/dh.rs` talk to the other plugins only through `ipc::send_ipc_message`,
which is async now (`ipc.wit:9`) and still returns `result<result<ipc-message, string>>`. The
plugins themselves (pumpkin-voice fork, DH fixture) are built for `wasm32-wasip2` against v0.1 and
are not ported by this plan: on 0.3.0 they do not load, the hooks see "no such plugin" and must
stay `absent` without errors.
