# Pumpkin chunk loading for a WASM plugin with no player present

Research date: 2026-12-05. Pumpkin tag `0.2.2+26.3-26.60` (checkout at `.reference/pumpkin`). WIT `v0.1`, host `crates/pumpkin-wasm-host-v0_1`.
All `path:line` citations are relative to `.reference/pumpkin/crates/`.
Experiments ran against `run/pumpkin` (same tag, see the `Starting Pumpkin 0.2.2+26.3-26.60` log line) with a throwaway plugin `WiajProbe2` (source in the scratchpad `probe2/`, excerpts below). The probe wasm and the test world folder `run/world/wiaj_probe2/` were removed afterwards.

## TL;DR

1. **No v0.1 host function loads a chunk.** Every block, light, biome, heightmap, block-entity and ray-trace call in `world.rs` reads only chunks already in `loaded_chunks`. `spawn_entity` and `entity.teleport` do not load chunks either. The only host call that does (`player.teleport-world`) needs a real player.
2. **`/forceload` does not load chunks in this Pumpkin version.** It only adds the chunk to `World.forced_chunks`, which marks a chunk as *active* (ticking) **if it is already loaded**. No ticket is created. Measured: after `forceload add`, the chunk was still not loaded 120 ticks later. Forced chunks are not saved to disk either.
3. **A custom world *can* be targeted by commands.** Use `execute at <entity-uuid> run …` with an entity that lives in that world. UUID selectors search every world, and `execute at` copies the entity's world into the command source (verified). `execute in <dimension>` cannot be used, because the custom world has the same dimension key as the default overworld.
4. **No command except `/test run` loads chunks.** `/setblock`, `/fill`, `/clone` and `/place` work only on loaded chunks, and `/clone` has no cross-dimension form. `/test run` (GameTest) does load chunks: it calls `get_or_fetch_chunk` with a force ticket. Driven through `execute at <uuid> positioned …` it loads a chosen chunk of the custom world within one tick, and writes made in that window are saved to disk (verified across restarts). It is a **destructive debug-feature hack**, though. It places a `test_instance_block` (and sometimes leaves a barrier cube) in the target column at "heightmap + 1". In one test that block landed **inside an enclosed space** of my test structure. Only one `/test run` can be in flight at a time server-wide, and it sends chat messages to players in that world.
5. **Recommended design:** never edit unloaded chunks. "Prepare room" and "copy room" become *allocate a never-generated slot* whose blocks the plugin's `ChunkGenerator` writes at generation time, from a template or from a snapshot the plugin took while the source room was loaded. Unloaded chunks never change, so a snapshot taken while the room is loaded (when the last player leaves, plus periodically) is always current. Changes that must hit an already-generated slot are kept in a plugin journal and applied when the slot's chunks are next loaded by a player (poll `world.get-chunk`). Details in [section 6](#6-recommendation).

---

## 1. Every v0.1 path that could load a chunk or keep it loaded

### 1.1 How chunk loading works internally

- Chunks become loaded only through **tickets** in `Level.chunk_loading` (`pumpkin-world/src/chunk_system/chunk_loading.rs:176-260`). The generation scheduler publishes a chunk into `Level.loaded_chunks` once it reaches the Full stage (`pumpkin-world/src/chunk_system/schedule.rs:92-108`, `:646-657`). It unpublishes the chunk, and saves it if dirty, once its ticket level drops (`schedule.rs:635-644`, `:905-981`).
- Only these places create tickets:
  - player view and simulation tickets: `pumpkin-core/src/world/chunker.rs:110-134`, `entity/player.rs:1508-1521`
  - the temporary force ticket in `Level::fetch_chunk`: `pumpkin-world/src/level.rs:692-718`
  - GameTest leases: `pumpkin-core/src/server/server_test_manager.rs:363-427`
  - the Allay note-block ticket: `pumpkin-core/src/entity/passive/allay/chunk_loading.rs:15-43`
- `Level::get_or_fetch_chunk` (`level.rs:671-686`) returns a loaded chunk, or otherwise adds a force ticket, awaits the chunk, inserts it into `loaded_chunks` and removes the ticket. The ticket lives only while the chunk loads; the chunk then unloads on the next unload pass (see §4).
- Callers of `get_or_fetch_chunk` and the `*_async` getters (full list from grep):
  - `World::get_block_state_id_async` / `get_block_state_async` (`world/mod.rs:329-348`) and `get_heightmap_height_async` (`:350-366`)
  - spawn and respawn paths (`world/mod.rs:2977`, `:3562`, `:3587`, `:4272`, `:5072` `send_center_chunk`)
  - `Player::calculate_respawn_point` (`entity/player.rs:2171-2204`)
  - portals (`world/portal/mod.rs:99`, `:208`, `world/portal/nether.rs:533`)
  - `block/entities/conduit.rs:52`
  - GameTest (`server/server_test_manager.rs:296-313`, `:431`, `:625`)

  **None of them is reachable from a v0.1 host function without a player.** `grep` for `_async|get_or_fetch|chunk_loading|add_ticket|forced_chunks` in `pumpkin-wasm-host-v0_1/src/` finds only `entity.teleport` and `player.teleport_world`, covered below.

### 1.2 Host functions checked (`pumpkin-wasm-host-v0_1/src/…`)

| Host function | Implementation | Loads chunk? |
|---|---|---|
| `world.get-chunk` | `world.rs:611-632`: `loaded_chunks.get(...)`, returns `None` otherwise; the resource holds a **Weak** ref | No |
| `world.get-block-state-id/-state/-block/-block-id` | `world.rs:634-672` → `World::get_block_state_id` (`world/mod.rs:6441-6444`) → AIR when unloaded | No |
| `world.set-block*` | `world.rs:1251-1305` → `set_block_state_with_store` `:147-167` → `World::set_block_state` (`world/mod.rs:5490-5503`) → `write_block_state_if` (`:5524-5546`, `read_chunk_sync`) → silently ignored | No |
| `world.get-top-block-y` | `world.rs:691-695` → `World::get_top_block` (`world/mod.rs:2897-2932`, `read_chunk_sync`, falls back to `min_y`) | No (measured: -64) |
| `world.get-motion-blocking-height` | `world.rs:697-706` → `get_heightmap_height` (sync version, `world/mod.rs:2934-2945`), not the `_async` one | No (measured: -64) |
| `world.get-sky-light/get-block-light/set-*-light` | `world.rs:821-859` → light engine on loaded data | No (measured: 0) |
| `world.get-biome` | `world.rs:861-871` → `World::get_biome` (`world/mod.rs:5995-6006`, `loaded_chunks.get`, falls back to PLAINS) | No (measured: Plains) |
| `world.ray-trace-*` | `world.rs:893-983` → `raycast` / `ray_trace_block` with sync `get_block_state` | No (measured: None) |
| `world.get-block-entity(-nbt)` | `world.rs:985-1014` → `World::get_block_entity` (`world/mod.rs:6676-6700`, `read_chunk_sync`) | No |
| `world.set-block-entity-nbt` | `world.rs:1016-1043` → `add_block_entity_nbt` (`world/mod.rs:6814-6829`: only if `read_chunk_sync` is `Some`, otherwise silently dropped) | No |
| `world.create-explosion` | `world.rs:1178-1199` → `World::explode`, sync block access | No (measured) |
| `world.spawn-entity` | `world.rs:1201-1223` → `World::spawn_entity` (`world/mod.rs:5266-5284`) → `add_entity_silent`: adds to the entity list only | No (measured) |
| `world.save` | `world.rs:1239-1249` → `World::save` (`world/mod.rs:7427-7472`): saves entities and custom data and sets `should_save` (dirty **loaded** chunks are written) | No |
| `entity.teleport(pos, world)` | `entity.rs:755-772` → `EntityBase::teleport` (`entity/mod.rs:397-405`) → `Entity::teleport` (`entity/mod.rs:4687-4730`): sets the position and broadcasts; **the `world` argument is ignored** for non-player entities (no world change, no loading) | No |
| `player.teleport-world` | `player.rs:3035-3057` → `Player::teleport_world` (`entity/player.rs:4585-…`) → `change_world_chunks` (`:4630`) adds view tickets | **Yes, but needs a real player** |
| `player.respawn`, `set-respawn-location` | `calculate_respawn_point` uses `server.get_world_from_dimension` (`entity/player.rs:2185`), which picks the first world with that dimension key and so can never pick a custom overworld | Player only, and not the custom world |
| `display.rs`, `block_entity.rs` | No world or chunk access beyond the custom-data maps (`display.rs:175-236`) | No |
| `server.execute-command` | `server.rs:683-718` → dispatcher; see §2 and §5(d) | Only through `/test run` |
| `world.set-chunk-generator` | `world.rs:1045-1073` → `Level::set_world_gen` | Generation only happens on load |

### 1.3 Events

`chunk-load-event`, `chunk-save-event` and `chunk-send-event` exist in WIT (`pumpkin-plugin-wit/v0.1/event.wit:384-401`, `:2208-2210`) and are registered by the host (`context.rs:925-934`). **Core never fires them:** no constructor or `fire` call exists outside the event definitions. `World::populate_chunk` and `World::unload_chunk` (`world/mod.rs:7594-7612`) are never called. **Polling `world.get_chunk(x,z).is_some()` is the only way to detect a load.**

### 1.4 Do non-player entities keep chunks loaded or ticking?

No.
- Active (ticking) chunks are built only from player simulation areas plus `forced_chunks` (`world/mod.rs:450-548`, `world/active_chunks.rs:117-139`).
- An entity ticks only if its chunk is both active and loaded (`world/mod.rs:1648-1659`).
- Entities never create tickets. The one exception is the Allay's transient note-block ticket (`allay/chunk_loading.rs`), which only applies while a ticking Allay is tracking a note block, so it is useless here.

Measured: an armor stand spawned in the custom world stayed in `world.get_entities()` for 120+ ticks without loading anything. It was written to `wiaj_probe2/…/entities/r.0.0.pump` at shutdown, so spawned helper entities persist unless removed.

---

## 2. `/forceload` through `server.execute_command`

- **Console sender world:** `CommandSender::Console.into_source` → `get_world_and_spawn_point` → `server.get_world_from_dimension(&Dimension::OVERWORLD)` (`command/mod.rs:336-349`, `:405-414`, `server/mod.rs:489-500`). That is the first world in `server.worlds` whose dimension is `minecraft:overworld`, i.e. the **default** overworld.
- **Player sender world:** `player.world()` (`command/mod.rs:350-358`), the world the player is in.
- **Targeting a custom world:**
  - `execute in <dim>`: `ResourceKeyArgument(DIMENSION_REGISTRY)` accepts any identifier. `execute_in_modifier` then picks the **first** world whose `dimension.minecraft_name` matches (`commands/execute.rs:111-131`). A world created with `Dimension::Overworld` has the key `minecraft:overworld` (it stores the passed `Dimension` struct: `server/mod.rs:502-535`, `world.get-dimension` returned `minecraft:overworld`). So `execute in` always resolves to the default world. With `allow_nether`/`allow_end` disabled, a custom *Nether* or *End* world would be first for its key. That does not apply here: `run/pumpkin.toml` has both enabled.
  - **`execute at <uuid>` works.** `execute_at_modifier` sets `source.world = entity.world` (`commands/execute.rs:97-108`), and UUID selectors search all worlds (`command/argument_types/entity_selector/mod.rs:112-113`). Verified: `execute at <armor-stand-uuid> run forceload query 8 8` reports `[0, 0]` as forced, while a plain `forceload query 8 8` (default world) reports it as not forced (raw output in §7.1). The anchor entity can be spawned just before the command and removed right after; the command resolves the world synchronously.
  - No other command takes a world name. Every command uses `context.source.world`.
- **Does forceload load the chunk? No.** `ForceloadAddExecutor` (`commands/forceload.rs:36-114`) inserts into `World.forced_chunks` and calls `update_active_chunks()`. That function only adds the positions to the *active* set and migrates block entities for chunks that are *already loaded* (`world/mod.rs:500-535`, `active_chunks.rs:117-139`). There is no ticket, no fetch and no generation. Measured on the default world (`forceload add 20000 20000`): chunk (1250,1250) stayed unloaded and a read stayed 0 at t+1, 5, 20, 60 and 120 ticks.
- **Persistence:** forced chunks are **not** persisted. `forced_chunks` starts empty in `World::load` (`world/mod.rs:440`), and nothing writes it (no `chunks.dat` equivalent; grep for `forced_chunks` finds only these uses plus GameTest).
- **256 limit:** checked per command invocation (`forceload.rs:67-72` for add, `:150-155` for remove). There is no global cap.
- **Timing:** not applicable; the chunk never becomes loaded through forceload. For the general "how do I know it is loaded" question, there is no event (§1.3), so poll `get_chunk(x,z).is_some()`.

## 3. `server.create_world`: dimension key, storage, persistence, generator

- Host: `server.rs:570-603` maps `Dimension::{Overworld,Nether,End}` to `Dimension::OVERWORLD/THE_NETHER/THE_END` and calls `Server::create_world` (`server/mod.rs:502-536`). There is **no way to supply a custom dimension key.** The WIT signature is only `create-world(name, dimension)` (`pumpkin-plugin-wit/v0.1/server.wit:194-196`).
- `create_world` returns an already-registered world with the same name **and** dimension (`server/mod.rs:503-512`). Otherwise it builds a `Level` at `<basic.world path>/<name>` (`:514`), shares the server's `level_info` Arc (time, game rules, spawn, seed: `:516`, `:521`), pushes the world into `server.worlds` and fires only `WorldInitEvent`, not `WorldLoadEvent` (`:527-535`).
- **On-disk location:** `Level::from_root_folder` (`pumpkin-world/src/level.rs:144-200`) uses `root/dimensions/<ns>/<name>`. Here that is `run/world/<name>/dimensions/minecraft/overworld/{region,entities,poi}`, created eagerly by `create_dir_all` (`level.rs:181-183`). It sits **inside** the default world folder. Region files appear only once a chunk is saved. (The earlier "no folder appeared" observation: the folders exist, e.g. `run/world/wiaj_probe/dimensions/minecraft/overworld/`, but contain no region file because nothing was ever loaded.) There is no per-world `level.dat`. `pumpkin_custom_data.nbt` (world custom data) is written to `run/world/<name>/` by `World::save` (`world/mod.rs:7445-7458`).
- **Saving:** chunks are written when a dirty chunk unloads (`schedule.rs:946-956`), on autosave (`world/mod.rs:2071-2076`, `autosave_ticks = 6000` in `run/pumpkin.toml`), on `world.save()` (sets `should_save`) and at shutdown. The log shows `Saving level (world/wiaj_probe2)...` and `Saving chunks before shutdown...` for the custom world.
- **Startup:** custom worlds are **not** reloaded automatically. Server init builds only `server.dimensions` (overworld plus optional nether and end, `server/mod.rs:267-276`, `:428-462`). The plugin must call `create_world(name, dim)` on every start. It then reopens the existing folder: run 3 read a block written in run 2 without invoking the generator.
- **Dimension implications** (`pumpkin-data/src/generated/dimension.rs`):
  - Overworld: `min_y -64`, `height 384`, skylight, no ceiling.
  - Nether: `min_y 0`, `height 256`, `logical_height 128`, no skylight, ceiling (plus nether client rendering and behaviours).
  - End: `min_y 0`, `height 256`, skylight flag true, end sky.
  - Build limits use `dimension.min_y/height` (`world/mod.rs:6285-6295`).
- **Generator:**
  - A fresh custom Level gets the vanilla noise generator. `read_world_gen_settings` finds nothing in the custom root (`level.rs:202-229`).
  - `set_chunk_generator` (`world.rs:1045-1073`) swaps `Level.world_gen` in memory only. **It is not persisted**, so it must be set on every startup **before any chunk of that world is requested**. Any chunk generated before that call gets vanilla terrain.
  - The generator runs only for chunks that do not exist on disk. Run 3 loaded chunk (0,0) from disk with **0** `generate_noise` calls; run 2 (first load) made 121 calls (11x11 area, because neighbours are generated to proto stages).
  - Partially generated proto chunks are saved too (`schedule.rs:957-962`) and are later resumed with whatever generator is current.
  - Phases dispatched to plugins: Biomes, Noise and Surface (`world.rs:2190-2207`). Carvers are skipped. The `ChunkBuffer` API has no block-entity support.
  - Calls run on generation threads and `block_on` the plugin store (`world.rs:2111-2180`). A trap in the callback panics the generation thread (`:2165-2167`).

## 4. Writes into transiently loaded chunks: are they saved, and when do chunks unload?

- `World::write_block_state_if` marks the chunk dirty while holding the `loaded_chunks` shard read guard (`world/mod.rs:5524-5546`). `add_block_entity_nbt` also marks it dirty (`:6814-6829`). Chunk-resource writes mark it dirty too (`world.rs:1406-1433`).
- On unload, `process_unload_queue` unpublishes the chunk and then queues it for the IO writer **if dirty** (`schedule.rs:905-981`). **Writes made while the chunk is loaded are persisted.** Verified: run 2 wrote `gold_block` into a chunk loaded only through a GameTest lease, and run 3 (after restart) read 3830 = `gold_block`. A 4096-block A→B copy also survived two restarts (runs 6, 7, 9: `ok=4096 bad=0`).
- **Unload timing:**
  1. After the last ticket is removed, `resort_work` moves the chunk into `unload_chunks` (`schedule.rs:635-644`).
  2. `process_unload_queue` runs at most once per second on the scheduler thread (`schedule.rs:1346-1355`), and also when `should_unload` is set every 100 ticks (`world/mod.rs:2049-2050`, `schedule.rs:1325-1328`).

  Measured: chunks disappeared from `loaded_chunks` **between 1 and ~22 ticks** after the lease ended, depending on where the 1 s boundary fell (run 2/3: loaded at tick 1, gone at tick 23; run 5: gaps of 2-3 ticks even while re-leasing every 2 ticks).
- **Race to be aware of:**
  - `world.set_block_state` / `world.get_block_state_id` are atomic with respect to unpublish (the shard guard). A write after unpublish is silently dropped and a read returns AIR, so "write, then verify through `world.get_block_state_id`" detects a lost write.
  - The `world.get-chunk` **resource holds a `Weak`** (`world.rs:611-632`). If the chunk is unpublished while the IO writer still holds it, `chunk.set_block_state` writes into a detached copy that may already have been serialized (lost silently). Once the Arc is gone it returns a host error, which in v0.1 is a **trap**. Never keep chunk resources across ticks; verify through world-level getters.
- Measured speeds in a loaded chunk (one 16x16x16 region = 4096 blocks; run 9):
  - `world.set_block_state`: 58-70 ms, about **15 µs/block**, for any flags. 330 ms (about 76 µs/block) on the first write into fresh air with lighting.
  - `chunk.set_block_state`: 0.73 ms (0.2 µs/block). It does **not** do neighbour/shape updates, block-entity handling or light updates. It does update the heightmap via `set_block_absolute_y` and sends client block changes.
  - `world.get_block_state_id`: 0.53 ms. `chunk.get_block_state_id`: 0.42 ms.

  For a 32³ room: about 0.5-2.5 s via `world.set_block_state` (spread it over ticks), about 7 ms via chunk resources, about 4 ms to read.

## 5. Fallback designs

**(a) Rooms far out in the default overworld (e.g. x≈20,000,000).** Not better. Console `/forceload` targets the default world but does **not load** chunks (§2), so the same problem remains. Other drawbacks:
- The default world has vanilla terrain, and there is no per-region generator API. Making an area void needs loaded chunks, which needs a player.
- Coordinate limits: blocks are valid for x,z in [-30,000,000, 30,000,000) (`world/mod.rs:6274-6278`), and the default world border diameter is 59,999,968 (`world/mod.rs:404-411`).
- Upside: none over a custom world, since `execute at <uuid>` already solves command targeting.

**(b) Edit lazily while a player is present.** Feasible and supported.
- `player.teleport_world` fires `PlayerChangeWorldEvent` *before* the old world's tickets are dropped (`entity/player.rs:4600-4630`). It then adds view-distance tickets in the new world via `change_world_chunks`. Loading is async; poll `get_chunk` each tick.
- Chunks within view distance (16 here) around the player load, so a destination room plus its neighbours are available.
- Leaving: tickets drop on the next chunker update and chunks unload within ≤1 s. The change-world and quit handlers can snapshot the room while it is still loaded. This ordering was not verified with a real client; there was no client available.
- Limit: a copy whose source room is not near any player cannot read the source, unless the plugin has a snapshot (see §6).

**(c) Write room contents in the custom `ChunkGenerator`.** Feasible and the cleanest.
- Runs exactly once per never-generated chunk, at no cost to the main thread, and yields correctly lit chunks (lighting runs after generation).
- Limits:
  - It cannot change already-generated chunks.
  - No block entities (chest contents, signs and similar must be applied after load via `set-block-entity-nbt`).
  - The generator must be re-registered on every startup before any load.
  - The callback must answer from plugin memory or files (no world access) for every chunk, including neighbour chunks generated only to proto stages.

**(d) Other options found.**
- `/setblock`, `/fill`, `/place`: operate only on loaded chunks (`commands/setblock.rs:45`, `commands/fill.rs:104`, `commands/place.rs:153-170`).
- `/clone`: same-world only (no `from <dimension>` syntax in `commands/clone.rs:255-310`), and it rejects unloaded chunks (`NOT_LOADED_ERROR`, `clone.rs:143-160`).
- Command executors are synchronous (`CommandExecutor::execute` returns `CommandExecutorResult`). Apart from `/test`, no command spawns an async chunk load. Greps for `spawn_task|block_on|.await` in `command/commands/*.rs` find only network, plugin and save-all commands.
- **`/test run minecraft:always_pass` through `execute at <anchor-uuid> positioned <x> 0 <z-3> run …`** is the only plugin-reachable no-player loader. How it works:
  - The GameTest runner is drained on the tick thread with `block_on` (`server/ticker.rs:97-115`).
  - `ServerGameTestWorld::ensure_chunk_loaded` takes a lease (`forced_chunks` + force ticket) and awaits `get_or_fetch_chunk` (`server/server_test_manager.rs:296-313`, `:363-394`). The lease is released when the test world is dropped (`:344-357`, `:396-427`).

  Measured: the target chunk is in `loaded_chunks` in the **same/next tick**, writes are saved, and the A→B copy persists. Why it is not robust:
  - **Single flight:** every `/test run` first calls `stop_game_tests()` (`commands/test.rs:140`). Only the last `/test run` issued in a tick survives, so at most about one chunk per tick, and leases of different chunks cannot overlap reliably.
  - **World side effects** (placement in `pumpkin-gametest/src/structure/placement.rs:147-195`):
    - The test computes `test_y = WorldSurface heightmap + 1`, clears entities and an area box above it, and places a `test_instance_block` there.
    - Measured: in a void chunk the block went to y=-64. In a chunk with a 16-high block pattern and a gold roof at y=40 (all written with `world.set_block_state`), the heightmap reported 15. The test block was placed at **(72,16,72), inside the gap between the pattern and the roof**. The heightmap was stale for an unknown reason (not determined).
    - Tests cancelled by the next `/test run` left a 3x3x3 **barrier** shell behind (26 barriers at `(647..649, -64..-62, 648..650)`).
  - **Chat messages to players** in that world ("… passed!", "Game Test complete!"), via `GameTestWorldReporter` (`server_test_manager.rs:104-114`). There is also console spam.
  - **Unload window not controllable:** 1-22 ticks after the lease. Writes must be done in the same tick and verified (§4).
  - It depends on a debugging feature that may change between Pumpkin versions, and it interferes with any real `/test` usage.

  Verdict: usable only as an emergency tool for chunks that hold no room content (e.g. dedicated, otherwise-empty "service" chunks). Not suitable for editing rooms.
- Nothing in v0.1 creates fake players or NPCs that could carry view tickets (no constructor in `player.wit` or `server.wit`).
- A data folder exists for plugin-side storage: `context.get-data-folder()` returns `"data"`, preopened only if the plugin declares `fs.read.data`/`fs.write.data` (`pumpkin-wasm-host/src/runtime.rs:462-473`). `WorldInAJar` already does (log: `uses the following permissions: ["fs.read.data", "fs.write.data"]`). World custom data (`world.set-custom-data`) is another persistent store, saved by `World::save` to `<world>/pumpkin_custom_data.nbt`.

## 6. Recommendation

**Do not try to load the interior world without a player. Treat each room slot as written once (by the generator) and keep the authoritative room state in the plugin.** A chunk that is not loaded never changes (no ticking, no entities, no block updates; §1.4), so the plugin can always know what an unloaded room contains.

Design:

1. **Startup** (every start; in `on_load`, or before any player can reach the world):
   - `let w = server.create_world("wiaj_interior", Dimension::Overworld);`
   - Then `w.set_chunk_generator(GEN_ID)` immediately, before anything can request a chunk.
   - Load the plugin's slot table (room id → slot origin, state) from `data/` or `w.get_custom_data(...)`.
2. **Slot layout:** rooms on a grid of never-reused slots, e.g. 32x32x32 rooms at 64-block spacing (4x4 chunks per slot, 1-chunk gutter), at y 0..31 or wherever fits the overworld `min_y=-64..320`. Do not use the -64..-60 band if the `/test` emergency tool might ever be used.
3. **Prepare room** (no player needed): allocate a **fresh** slot and record `slot → TemplateId` in the slot table *before* any player can come near it. When the slot's chunks first generate, the generator's Noise phase fills the room via `ChunkBuffer::set_block`/`fill_cuboid`, looking up "which slot covers chunk (x,z)" in memory. Cost: nothing at preparation time; generation happens when the first player arrives.
4. **Snapshots:** whenever a room's chunks are loaded (a player is there), the plugin may read it. Read with `world.get_chunk(cx,cz)` + `chunk.get_block_state_id` (about 4 ms per 32³), plus `world.get_block_entity_nbt` for block-entity positions. Then confirm `get_chunk(...)` is still `Some` and spot-check with `world.get_block_state_id`. Take snapshots:
   - in the handler for `player-change-world-event` / `player-teleport-event` / `player-leave-event` when the last player leaves the room (chunks stay loaded for at least the rest of that handler)
   - periodically (e.g. every 30-60 s) while occupied, to bound loss on a crash

   Store snapshots in `data/rooms/<id>.bin` (palette + 32768 indices; about 64 KB raw, much less with RLE).
5. **Copy room A → B** (no player needed): allocate a fresh slot for B and record `slot → Snapshot(A@version)`. The generator pastes the snapshot at generation time. Block entities are queued in a per-slot "post-load journal".
6. **Edits to an already-generated slot** (rare: resets, block-entity data from step 5): append to the slot's journal. When a player enters, `player.teleport_world(interior, pos)` (or the player is already there). Then a repeating task (every tick) checks `w.get_chunk(cx,cz).is_some()` for all of the slot's chunks. Once all are loaded, apply the journal:
   - block entities: `world.set_block_entity_nbt`
   - blocks: `world.set_block_state`, at most about 2000-4000 per tick (about 15 µs each)
   - verify with `world.get_block_state_id`, then clear the journal

   Expected latency: chunk load after teleport is a few ticks (generation of fresh void chunks is fast; in the `/test` measurements a fresh chunk was ready in the same tick). A full 32³ rewrite takes about 8-16 ticks if spread.

Limitations:
- A room copied or "prepared" without a player is only realised when a player first approaches it. Until then, `world.get_*` for that slot returns AIR, so all queries must go through the plugin's slot table or snapshots.
- Slots are never reused for different content; old slots stay on disk. That is roughly one small region file per 32x32-chunk area, so disk grows with history.
- The generator cannot place block entities. Those must be applied after load, so the first frames after arrival may lack chest contents etc.
- Snapshot freshness depends on capturing it before unload. A server crash between a modification and the next periodic snapshot loses the change for *copies*, not for the room itself.
- Correct lighting is guaranteed only for generator-written blocks and `world.set_block_state`. `chunk.set_block_state` skips light and neighbour updates; whether lighting is visibly wrong was not tested (no client).
- Requires `create_world` + `set_chunk_generator` on every startup before any chunk request. If a player logs in while standing in the interior world before the plugin has recreated it, Pumpkin will pick a world by dimension key. Not investigated further.
- All of this is specific to Pumpkin `0.2.2+26.3-26.60` / WIT v0.1. A real fix would be a host API like `world.load-chunk(x,z)` / chunk tickets, which v0.1 does not have.

---

## 7. Experiments

Probe plugin `WiajProbe2` (copied from `probe/`, plugin name and command changed). Run with
`( sleep 5; echo <cmd>; sleep N; echo stop; sleep 5 ) | timeout -s INT 60 ./pumpkin` from `run/`. Log suffixes `plugin.target=…` are stripped below.

### 7.1 Experiment A: forceload, `execute at <uuid>`, host getters (`wiajp2`)

Code (abridged):

```rust
const DW_POS: BlockPos = BlockPos { x: 20000, y: 64, z: 20000 }; // default world, chunk (1250,1250)
const CW_POS: BlockPos = BlockPos { x: 8, y: 80, z: 8 };          // custom world, chunk (0,0)
fn status(tag: &str, w: &World, p: BlockPos) -> bool {
    let (cx, cz) = (p.x >> 4, p.z >> 4);
    let loaded = w.get_chunk(cx, cz).is_some();
    info!("P2 [{tag}] world={} chunk=({cx},{cz}) loaded={loaded} block@{:?}={}", w.get_name(), (p.x,p.y,p.z), w.get_block_state_id(p));
    loaded
}
fn phase0(server: &Server) {
    let dw = server.get_all_worlds().into_iter().next().unwrap();
    status("t0 before", &dw, DW_POS);
    cmd(server, "forceload add 20000 20000");
    cmd(server, "forceload query 20000 20000");
    status("t0 after forceload", &dw, DW_POS);
    let cw = server.create_world("wiaj_probe2", Dimension::Overworld);
    cw.set_chunk_generator(GEN.load(Ordering::Relaxed));
    let p2 = BlockPos { x: 88, y: 80, z: 88 };
    info!("P2 top_block_y={} motion_blocking={} sky={} biome={:?} be={}", cw.get_top_block_y(p2.x, p2.z),
        cw.get_motion_blocking_height(p2.x, p2.z), cw.get_sky_light(p2), cw.get_biome(p2), cw.get_block_entity(p2).is_some());
    info!("P2 ray_trace_blocks={:?}", cw.ray_trace_blocks((80.0,100.0,80.0), (96.0,60.0,96.0)));
    cw.create_explosion((88.5, 80.0, 88.5), 0.5, false, world::ExplosionInteraction::None);
    status("t0 cw after getters (chunk 5,5)", &cw, p2);
    let e = cw.spawn_entity(EntityType::ArmorStand, (8.5, 80.0, 8.5));
    let uuid = pumpkin_plugin_api::uuid::to_string(e.get_uuid());
    cmd(server, &format!("execute at {uuid} run forceload add 8 8"));
    cmd(server, &format!("execute at {uuid} run forceload query 8 8"));
    cmd(server, "forceload query 8 8");
    cmd(server, &format!("execute at {uuid} run setblock 8 81 8 minecraft:stone"));
    cmd(server, "execute in minecraft:overworld run forceload query 8 8");
    for delay in [1u64, 5, 20, 60, 120] { schedule_delayed_task(delay, move |server| { /* status() on both, write+read if loaded */ }); }
}
```

Raw output:

```
P2 world name=world dim=minecraft:overworld min_y=-64
P2 world name=world dim=minecraft:the_nether min_y=0
P2 world name=world dim=minecraft:the_end min_y=0
P2 [t0 before] world=world chunk=(1250,1250) loaded=false block@(20000, 64, 20000)=0
P2 exec `forceload add 20000 20000`
Marked chunk [1250, 1250] in minecraft:overworld to be force loaded
P2 exec `forceload query 20000 20000`
Chunk at [1250, 1250] in minecraft:overworld is marked for force loading
A force loaded chunk was found in minecraft:overworld at: [1250, 1250]
P2 [t0 after forceload] world=world chunk=(1250,1250) loaded=false block@(20000, 64, 20000)=0
P2 custom world name=wiaj_probe2 dim=minecraft:overworld min_y=-64
P2 [t0 cw before] world=wiaj_probe2 chunk=(0,0) loaded=false block@(8, 80, 8)=0
P2 top_block_y=-64 motion_blocking=-64 sky=0 biome=Biome::Plains be=false
P2 ray_trace_blocks=None
P2 [t0 cw after getters (chunk 5,5)] world=wiaj_probe2 chunk=(5,5) loaded=false block@(88, 80, 88)=0
P2 spawned armor stand 6eaae0e9-3808-4402-b5de-32ace0184c11 entities_in_cw=1
P2 [t0 cw after spawn_entity] world=wiaj_probe2 chunk=(0,0) loaded=false block@(8, 80, 8)=0
P2 exec `execute at 6eaae0e9-3808-4402-b5de-32ace0184c11 run forceload add 8 8`
Marked chunk [0, 0] in minecraft:overworld to be force loaded
P2 exec `execute at 6eaae0e9-3808-4402-b5de-32ace0184c11 run forceload query 8 8`
Chunk at [0, 0] in minecraft:overworld is marked for force loading
A force loaded chunk was found in minecraft:overworld at: [0, 0]
P2 exec `forceload query 8 8`
Chunk at [0, 0] in minecraft:overworld is not marked for force loading
A force loaded chunk was found in minecraft:overworld at: [1250, 1250]
P2 exec `execute at 6eaae0e9-3808-4402-b5de-32ace0184c11 run setblock 8 81 8 minecraft:stone`
P2 [t0 cw after execute-at forceload] world=wiaj_probe2 chunk=(0,0) loaded=false block@(8, 80, 8)=0
P2 exec `execute in minecraft:overworld run forceload query 8 8`
Chunk at [0, 0] in minecraft:overworld is not marked for force loading
A force loaded chunk was found in minecraft:overworld at: [1250, 1250]
P2 [t+1 dw] world=world chunk=(1250,1250) loaded=false block@(20000, 64, 20000)=0
P2 [t+1 cw] world=wiaj_probe2 chunk=(0,0) loaded=false block@(8, 80, 8)=0
...
P2 [t+120 dw] world=world chunk=(1250,1250) loaded=false block@(20000, 64, 20000)=0
P2 [t+120 cw] world=wiaj_probe2 chunk=(0,0) loaded=false block@(8, 80, 8)=0
P2 [t+120 cw(5,5)] world=wiaj_probe2 chunk=(5,5) loaded=false block@(88, 80, 88)=0
P2 [t+120] armor stand present in cw.get_entities()=true
```

Takeaways:
- Forceload marks but never loads.
- `execute at <uuid>` targets the custom world. The message says `minecraft:overworld` because it prints `dimension.minecraft_name`; the query results show which world's set was changed.
- No host getter loaded a chunk, and the generator was never called.
- After shutdown the custom world had only `entities/r.0.0.pump` (the armor stand) and no region file.

### 7.2 Experiment B: `/test run` lease + write + persistence across restart (`wiajp2w`, then `wiajp2r` after restart)

```rust
const MARK: BlockPos = BlockPos { x: 3, y: 100, z: 3 }; // chunk (0,0)
let e = cw.spawn_entity(EntityType::ArmorStand, (8.5, 100.0, 8.5));
cmd(&server, &format!("execute at {uuid} run test run minecraft:always_pass"));
schedule_repeating_task(1, 1, move |server| {
    // log the set of loaded chunks in -3..=3 whenever it changes;
    // first tick where chunk (0,0) is loaded: read MARK, (write run) set gold_block, read back
});
```

Run 2 (write):

```
P2 [B t0] world=wiaj_probe2 chunk=(0,0) loaded=false block@(3, 100, 3)=0
P2 exec `execute at b808192a-8f7f-4e11-88ab-b0fc45a34496 run test run minecraft:always_pass`
Running 1 test(s)...
INFO Queued GameTest request test=minecraft:always_pass test_x=8 test_z=11 number_of_times=1 until_failed=true rotation_steps=0
INFO Starting queued GameTest test=minecraft:always_pass
P2B tick 1: loaded chunks in cw = [(0, 0)]
P2B tick 1: marker read before = 0
P2B tick 1: wrote gold_block(3830); read back = 3830
minecraft:always_pass passed! (0ms / 0gameticks)
Game Test complete! 1 test(s) were run
All required tests passed :)
P2B tick 23: loaded chunks in cw = []
(121 "P2 GEN noise chunk=(x,z)" lines for an 11x11 area around (0,0))
```

Run 3 (after restart, read only):

```
P2 [B t0] world=wiaj_probe2 chunk=(0,0) loaded=false block@(3, 100, 3)=0
P2 exec `execute at 843155bd-3249-4e67-9433-c7d0bd882d57 run test run minecraft:always_pass`
Running 1 test(s)...
INFO Starting queued GameTest test=minecraft:always_pass
P2B tick 1: loaded chunks in cw = [(0, 0)]
P2B tick 1: marker read before = 3830
minecraft:always_pass passed! (0ms / 0gameticks)
P2B tick 23: loaded chunks in cw = []
(0 generator calls: the chunk came from disk)
```

### 7.3 Experiment C/D: two distant chunks, copy A→B, keep-alive, side effects, speed (`wiajp2c`, then `wiajp2d` after restarts)

`lease()` spawns a `marker` entity in the custom world and runs
`execute at <uuid> positioned <cx*16+8> 0 <cz*16+8-3> run test run minecraft:always_pass`, then removes the marker.
The first attempt (run 4) issued both leases in the same tick: **only B ever loaded**, because each `/test run` stops the previous one. Later runs alternate A (4,4) and B (40,40) every tick for 100 ticks. When both are loaded, the write run (C) writes a 16³ stone/glass pattern into A (y 0..15) plus a gold roof at y=40 with `world.set_block_state`, then copies A→B with chunk resources. The verify run (D) re-checks B and measures write and read speeds.

Run 5 (write; loaded-state changes and results):

```
P2C tick 1: loaded A=true B=false
P2C tick 2: loaded A=true B=true
P2C tick 2: wrote 4096+256 blocks in A via world.set_block_state in 330.62418ms; copied 4096 blocks A->B via chunk resources in 1.322338ms
P2C tick 2: verify B pattern ok=4096 bad=0; A roof sample=3830
P2C tick 2 A low: chunk (4,4) non-air count=1 first=[(72, -64, 72, 25099)]
P2C tick 2 B low: chunk (40,40) non-air count=26 first=[(647, -64, 648, 14381), ... (648, -64, 648, 25099), ...]
P2C tick 20: loaded A=false B=true
P2C tick 22: loaded A=true B=true
P2C tick 42: loaded A=true B=false
P2C tick 45: loaded A=true B=true
P2C tick 63: loaded A=false B=true
P2C tick 66: loaded A=true B=true
P2C tick 84: loaded A=true B=false
P2C tick 87: loaded A=true B=true
P2C tick 123: loaded A=false B=false
```

Run 9 (verify after restarts; block names resolved):

```
P2C tick 2: verify B pattern ok=4096 bad=0; A roof sample=3830
P2C timing world.set_block_state[empty] x4096: 61.88407ms
P2C timing world.set_block_state[notify_listeners] x4096: 69.964589ms
P2C timing world.set_block_state[notify_all] x4096: 58.352526ms
P2C timing chunk.set_block_state x4096: 729.955µs
P2C timing world.get_block_state_id x4096: 527.452µs ok=4096
P2C timing chunk.get_block_state_id x4096: 419.919µs
P2C tick 2: A column (72,72): top_block_y=15 motion_blocking=15
P2C tick 2 A low: non stone/glass/gold blocks: [(72, -64, 72, 25099)]
P2C tick 2 A mid: distinct states ["1=stone", "25099=test_instance_block", "3830=gold_block", "661=glass"]
P2C tick 2 A mid: non stone/glass/gold blocks: [(72, 16, 72, 25099)]
P2C tick 2 A above-roof: non stone/glass/gold blocks: []
P2C tick 2 B low: distinct states ["14381=barrier", "25099=test_instance_block"]
```

Takeaways:
- The copy persisted across 3 restarts.
- Even re-leasing every 2 ticks leaves short unloaded gaps around the 1-second unload pass.
- `/test` leaves `test_instance_block`s and barrier shells. It placed a test block inside the enclosed space at (72,16,72) because the WorldSurface heightmap reported 15 although a roof exists at y=40.
- `world.set_block_state` costs about 15 µs per block; chunk-resource access is about 70x faster.

## 8. Open points / not determined

- Why the WorldSurface heightmap of chunk A did not include the y=40 roof (written with `world.set_block_state`, chunk saved and reloaded). Observed, not root-caused.
- Behaviour with a real client (load latency after `teleport_world`, whether leave/change-world handlers run before unload, lighting after chunk-resource writes). No client was available.
- Whether `create_world` + `set_chunk_generator` can be called safely from `on_load` (before the server finishes starting). The probes called them from a command and a scheduled task.
- Cleanup note: the experiments rewrote `run/world/level.dat` (any server run does) and added compiled-module cache entries under `run/plugins/cache/`. `run/world/wiaj_probe2/` and `run/plugins/wiaj_probe2.wasm` were deleted.
