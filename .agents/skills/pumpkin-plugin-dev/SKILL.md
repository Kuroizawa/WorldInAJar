---
name: pumpkin-plugin-dev
description: Must be read before writing or changing any Pumpkin plugin code in this repo (src/, Cargo.toml, scripts/dev.sh); it gives the exact Rust API paths, runtime rules and verified pitfalls of Pumpkin 0.3.0+26.4-26.70 (plugin API WIT v0.2, async, wasm32-wasip3).
---

# Writing a Pumpkin plugin (Pumpkin 0.3.0+26.4-26.70, Java protocol 778 / MC 26.4, plugin API WIT v0.2)

Labels used in this skill:
- **[RUN]**: executed against the release server `run/pumpkin` (`0.3.0+26.4-26.70`). Labels carried over
  from the v0.1 era say **[RUN v0.1]**: they were true on 26.60/26.63 and are kept where the host code
  did not change; re-check before relying on them for something new.
- **[COMPILED]**: the snippet compiles against the pinned `pumpkin-plugin-api` (tag `0.3.0+26.4-26.70`).
- **[SRC]**: read from the pinned source in `.reference/pumpkin-0.3` but not executed.
- **UNVERIFIED**: could not be confirmed. Treat it as a hypothesis and test it before relying on it.

Do not guess API names. If a function is not written in this skill or in its references, look it up:
- WIT: `.reference/pumpkin-0.3/crates/pumpkin-plugin-wit/v0.2/*.wit` (the only version left; v0.1 was deleted upstream).
- SDK: `.reference/pumpkin-0.3/crates/pumpkin-plugin-api/src/` (`lib.rs`, `events.rs`, `commands.rs`, `scheduler.rs`, `worldgen.rs`).
- Host behaviour: `.reference/pumpkin-0.3/crates/pumpkin-wasm-host/src/` and `crates/pumpkin-core/src/`.
- What changed from v0.1, per function, event, packet and workaround: `docs/port/research/api-v0.2-migration.md`.
- wit-bindgen naming: kebab-case functions become snake_case, types become PascalCase, and `r-type` becomes `r_type`. A WIT `string` parameter becomes `&str`. A record that contains strings or lists is passed as `&Record`. A record made only of scalars (`BlockPos`, `Uuid`) is passed by value. An owned resource parameter (`ItemStack`, `TextComponent`, `World`, `Gui`, `Entity`) is **moved and consumed**. `TextComponent`, `Command` and `CommandNode` methods that return nothing are chainable: they take `self` and return `Self`. **An `async func` in the WIT is an `async fn` in Rust: call it with `.await`.**

> **The references (`references/*.md`) were written for v0.1.** Their facts about host behaviour still
> hold unless section 0 below or the migration document says otherwise; their *signatures* do not:
> every function listed as async in section 0 needs `.await`, event handlers use `EventRef`, and
> command/task/generator callbacks are `async fn`.

> **Events fire BEFORE the host applies the change, and our tick can run in that gap** [RUN v0.1, bot]. `BlockBreakEvent` is
> fired on the network task and the block becomes air only after the handler returns; `PlayerDropItemEvent` fires before
> the hand is emptied and before the item entity exists. The plugin's tick task runs on another task and may start
> between the event and the change. Never conclude "the action was cancelled" from one look at the world on the next
> tick: re-check for a few ticks (see `wiaj_core::interaction::break_follow_up`, `item_track::drop_progress`), and do not
> read the world inside the event handler expecting the new state.

## 0. What v0.2 changed (read first)

| Topic | v0.2 rule | Source |
|---|---|---|
| Target | `wasm32-wasip3`, Rust **1.100.1** pinned in `rust-toolchain.toml` (stable 1.99 has no prebuilt std for it). The host links only WASI 0.3. | `crates/pumpkin-wasm-host/src/runtime.rs:372-376` [SRC], [BUILD] |
| `std::fs`, `Instant`, `SystemTime` | work as before, through WASI 0.3 | probe build [BUILD] |
| Plugin trait | `fn new()`, `fn metadata()` sync; `async fn on_load(&self, Context)`, `async fn on_unload`, `async fn handle_ipc_message` | `pumpkin-plugin-api/src/lib.rs:177-247` [SRC], [COMPILED] |
| Events | `impl EventHandler<PlayerJoinEvent> for H { async fn handle(&self, server: Server, event: EventRef<'_, PlayerJoinEvent>) }`; read `event.get()` (builds the record, call once), write `event.set(rec)` (only in a `blocking = true` handler; a notification gets `Err(EventAccessError)`). `context.register_event_handler::<E, _>(h, prio, blocking)` returns `u32` (no `Result`). Records lost the `-data` suffix. | `events.rs` [SRC], [COMPILED] |
| Commands | `CommandHandler::handle` and `CommandSuggestionHandler::suggest` are `async fn`. `context.register_command(cmd, perm).await`. `sender.has_permission(node).await` (no server argument). | `commands.rs`, `command.wit:134`, `context.wit:49` [SRC], [COMPILED] |
| Scheduler | `pumpkin_plugin_api::scheduler::schedule_repeating_task(delay, period, \|server\| async move { .. })` (free function, `SchedulerExt` is gone), `schedule_delayed_task`, `cancel_task(task_id)`. Delayed closures are freed after they run. | `scheduler.rs` [SRC], [COMPILED] |
| Generators | `ChunkGenerator::generate_*(&self, chunk: ChunkBuffer)` are `async fn`, the buffer is owned and `set_block(&self, ..)` | `worldgen.rs:49-58` [SRC], [COMPILED] |
| Async host calls | **reads are sync; writes, item stacks, GUIs, inventories, teleports, spawns, permission checks, packet sends and anything that can fire an event are `async`.** All `item-stack` methods except the constructor are async, getters included. All `gui` methods are async. Full list: migration document section 4. | WIT [SRC], [COMPILED] |
| Forgotten `.await` | an un-awaited host call **does nothing** and only warns. The crate root has `#![deny(unused_must_use)]`: keep it. It does **not** catch `let _ = host_call();` (clippy's `let_underscore_future` does: run clippy and keep it at zero warnings) nor a future hidden in an `Option`/`Result` (`opt.map(\|p\| p.send(..))`): write a `match`/`if let` and await inside. | [SRC], [COMPILED] |
| Concurrency | still one root guest call at a time across all Wasm plugins (shared 1-permit admission held until the call returns, awaits included). Re-entry happens at an `.await` of a host call that fires one of our handlers (same chain, nested, depth ≤ 64). | `pumpkin-plugin-runtime/src/chain.rs:31-81`, `executor.rs:286-305, 705-716` [SRC] |
| Locks | never hold a `Mutex`/`RwLock` guard or a `RefCell` borrow across an `.await`. The `std` mutex still traps on a second lock attempt (no threads). | R2, [SRC] |
| Closures | an `async` host call cannot be made from a sync closure (`iter().filter(..)`, `sort_by`, `with_state(\|s\| ..)`): turn the closure into a loop, or collect first and await after. A closure the plugin calls itself becomes an async closure: `async move \|\| make_jar(..).await`, taken as `impl AsyncFnOnce() -> ItemStack` (`impl AsyncFn` when called twice). An immediately called `(\|\| { .. })()` becomes `let r: Result<_, String> = async { .. }.await;`. | [SRC], [COMPILED] |
| Recursion | a recursive `async fn` needs `Box::pin`; avoid recursion on async paths. | [SRC] |

## 1. Mental model (read this even if you read nothing else)

1. **A plugin is a WASM component.** It is built for `wasm32-wasip3` (WASI 0.3; `wasip2` components no longer link). It is a `cdylib` that calls `pumpkin_plugin_api::register_plugin!(T)`, and it is dropped into `run/plugins/`. There is exactly one instance per plugin and one wasmtime Store (a concurrent store: async exports, `call_concurrent`).
2. **Every root guest call is serialized, server-wide.** One semaphore admits a single root guest call at a time across *all* WASM plugins and is held until the call returns, *including its awaits* [SRC]. Your code never runs in parallel with itself or with another WASM plugin; the only interleaving is re-entry from a host call you are awaiting (item 7).
3. **Handlers stall the server.** Event and command handlers are awaited by the thread that fired them, and for player actions that thread is the tick. A `blocking = false` handler is awaited too: "non-blocking" only means the returned event is ignored. Scheduled tasks are not awaited by the tick, but they hold the global permit while they run. Keep every handler O(small) and spread large work over ticks.
4. **No threads.** `std::thread::Builder::new().spawn(..)` returns `Err` [RUN v0.1]. The export futures are driven by `wit-bindgen`'s async support; do not bring an executor. `std::time::Instant`/`SystemTime` work [BUILD]. `pumpkin_plugin_api::uuid::generate()` gives random UUIDs.
5. **A trap kills the plugin until it is reloaded.** A guest panic, or *any* host function that returns an error, permanently fails the Store. Every later call into the plugin fails with `Wasm plugin store failed during a guest call` [RUN]. Things verified to kill the plugin [RUN]:
   - an index out of bounds
   - re-locking a `std::sync::Mutex` (`cannot recursively acquire mutex`)
   - typed `World::play_sound`/`Player::play_sound` (`Unknown sound`)
   - `CommandNode::require_with_handler_id`
   - `CommandNode::argument(_, &ArgumentType::Uuid)`
   - using a scheduled task's `Server` handle after that task returned (`resource not present`)

   From the source [SRC]: a stale `Chunk` handle (`Chunk unloaded`), `JavaPlayer` calls on a disconnected player (`Not a java player`), and an invalid block-state id passed to `world.set_block_state`. **Never `unwrap`/`expect`/index/divide by zero. Use checked or saturating arithmetic** (the release profile wraps on overflow, debug builds panic).
   Recovery: `/plugin unload <Name>` + `/plugin load <file>`, or a server restart.
6. **Some host bugs crash the whole server.** Example [RUN]: `world::resolve_block_state("minecraft:stone", &[("facing".into(), "east".into())])` hits a host panic. Pumpkin then writes a crash report and **shuts down**. Only pass properties that the block really has (see `references/world-blocks-entities.md`).
7. **Re-entrancy is real.** Many host calls (in v0.2: the `async` ones) run your *own* event handlers nested, while you are suspended at the `.await`.
   - Verified [RUN]: `world.spawn_entity` fires `EntitySpawnEvent` into your own handler.
   - From the source [SRC], about 60 imports re-enter. Among them: `world.set_block*`, `player.teleport*`, `open_gui`, `has_permission`, `set_gamemode`, `server.execute_command`, `server.create_world` and `send_ipc_message`.
   - The nesting limit is 64 levels.
   **Rule: never hold a lock guard, or a `RefCell` borrow, across ANY host call or `.await`.** [RUN] A command held a `Mutex` while it called `spawn_entity`. The nested `EntitySpawnEvent` handler then locked the same `Mutex`, panicked, and killed the plugin.

Correct global-state pattern [COMPILED]: lock, copy out or plan, unlock, then make host calls.

```rust
use std::collections::HashMap;
use std::sync::{LazyLock, Mutex};
use pumpkin_plugin_api::{Server, text::TextComponent, uuid::Uuid};

#[derive(Default)]
struct State { online: HashMap<(u64, u64), String>, outbox: Vec<((u64, u64), String)> }
static STATE: LazyLock<Mutex<State>> = LazyLock::new(|| Mutex::new(State::default()));

/// The ONLY way to touch STATE. The closure must not call any host function.
fn with_state<R>(f: impl FnOnce(&mut State) -> R) -> R {
    let mut g = STATE.lock().unwrap_or_else(|e| e.into_inner()); // never .unwrap(): a poisoned lock would trap
    f(&mut g)
} // guard dropped here, before any host call

fn flush_outbox(server: &Server) {
    let work = with_state(|s| std::mem::take(&mut s.outbox));   // 1. plan under the lock
    for ((high, low), msg) in work {                            // 2. host calls with no lock held
        if let Some(p) = server.get_player_by_uuid(Uuid { high, low }) {
            p.send_system_message(TextComponent::text(&msg), false);
        }
    }
}
```

If your own host call must not be handled by your own handler (for example your `set_block_state` would trigger your physics handler), set a flag first: a `static BUSY: AtomicBool` or a field in `State`. Do the write. Clear the flag. The handler checks the flag and returns early.

**Handles:**
- Store *ids* (`Uuid {high, low}`, world names, entity ids), never resource handles you got from events or tasks. Re-fetch each time with `server.get_player_by_uuid(id)`, `server.get_world_by_name(name)` and similar.
- Event-embedded handles (`event.player`, `event.target_world`, ...) are deleted by the host after the handler returns.
- A task's `Server` is deleted after the task returns. Keeping it trapped [RUN].
- Handles you create (`ItemStack::new`, `Gui::new`, `world.spawn_entity` result, `Inventory` from `gui.get_inventory()`) stay valid until you drop them.

## 2. Project and build facts (this repo)

- Workspace: `Cargo.toml` (crate `world-in-a-jar`, `crate-type = ["cdylib"]`, release `panic = "abort"`, `lto`). `.cargo/config.toml` sets `target = "wasm32-wasip3"`; `rust-toolchain.toml` pins Rust `1.100.1` with that target. Dependency: `pumpkin-plugin-api = { git = "https://github.com/Pumpkin-MC/Pumpkin", tag = "0.3.0+26.4-26.70" }` plus `tracing = "0.1"`. Do not switch to crates.io versions of the crate: they are not this API. The output is `target/wasm32-wasip3/release/world_in_a_jar.wasm`.
- `crates/wiaj-core`: pure logic with **no** Pumpkin dependency. It is unit-tested natively (`scripts/dev.sh test`). Put geometry, planning, serialization and state machines there. The plugin crate (`src/`) is a thin layer that makes host calls.
- `scripts/dev.sh`:
  - `test`: native tests of wiaj-core.
  - `build`: release wasm.
  - `deploy`: build, then copy to `run/plugins/world_in_a_jar.wasm`.
  - `smoke [secs]`: boots the server headless, pipes `$SMOKE_COMMANDS` (newline separated) to console stdin, and fails on `panicked|wasm trap|wasm backtrace|ERROR` in `run/smoke.log`.
  - `run`: interactive.
- **No Minecraft client is available.** Anything that needs a real player cannot be tested automatically: joins, clicks, GUIs, packets to players, teleports. Test logic in `wiaj-core`. Test host calls that need no player through a console command plus `smoke`. A console sender is `CommandSender` with `is_console() == true`, `as_player() == None`, and it has every permission.
- Metadata: `PluginMetadata.name = "WorldInAJar"`. It is the data-folder name, the permission namespace, and the IPC id. Keep it exactly.
- Data folder:
  - `context.get_data_folder()` returns `"data"` [RUN v0.1, SRC unchanged: `pumpkin-wasm-host/src/context.rs:723-727`]. That is a WASI preopen of `run/plugins/data/WorldInAJar/` (`runtime.rs:499-511`).
  - It requires `permissions: vec!["fs.read.data".into(), "fs.write.data".into()]` (constants `pumpkin_plugin_api::permissions::{FS_READ_DATA, FS_WRITE_DATA}`).
  - `run/pumpkin.toml` has `[plugins] ask_permission_confirmation = false`, so these are approved automatically.
  - Use `std::fs` on paths like `"data/jars.json"`. Write to a `.tmp` file then `std::fs::rename` for atomic saves. Do large I/O off the hot path, because it holds the global permit.
- Permission nodes must be `"WorldInAJar:<rest>"`. `context.register_permission` returns `Err("Permission foo.bar must use the plugin's namespace (WorldInAJar)")` otherwise [RUN]. Registering the same node twice returns `Err("... is already registered")` [RUN]. On re-registration use `let _ =` (or log), not `?`.
- Logging: `tracing::{info!, warn!, error!}` work out of the box. Every log call is serialized to the host, so keep them out of per-tick hot loops.
- Pumpkin does **not** reload plugin-created worlds on restart. In `on_load` (or before players can reach it), call `server.create_world(name, Dimension::Overworld).await` and then `world.set_chunk_generator(id)` again. See `references/world-blocks-entities.md`.

## 3. Reference files: read the one you need *before* coding that area

| File | Read it when you... |
|---|---|
| `references/lifecycle-events.md` | touch `Plugin`/`on_load`/`on_unload`, register any event, need to know whether an event fires or whether cancel works, use the scheduler or tick events, or persist data |
| `references/world-blocks-entities.md` | create or look up worlds, write a `ChunkGenerator`, read or write blocks, map block names to state ids, use chunk handles, containers or block-entity NBT, spawn or teleport entities, or use any `Player` API (teleport, gamemode, camera, titles, inventory slots, ray tracing, abilities) |
| `references/items-gui-commands-permissions.md` | build or inspect `ItemStack`s (custom data, components, name/lore), give items, open a chest GUI and handle clicks, register recipes, commands or permissions, format text (`TextComponent`, `§` codes), or play sounds/particles |
| `references/packets-virtual-entities.md` | send raw packets (`JavaPlayer::send_packet`), make client-only fake entities (block/text/item display, interaction, mannequin), write entity metadata bytes, handle clicks on fake entities, or register packet events |

## 4. Pitfall checklist (check every item before you finish a change)

1. [ ] No `unwrap()`, `expect()`, `[i]` indexing, `as` casts that can overflow into a wrong value, or unchecked `+ - *` in plugin code. Use `.get(i)`, `checked_*`/`saturating_*`, and `let ... else { return }`.
2. [ ] No lock guard or `RefCell` borrow is alive across any host call. All state goes through one `with_state` closure that makes no host calls.
3. [ ] Locks use `.lock().unwrap_or_else(|e| e.into_inner())`.
4. [ ] Every handler and task does bounded work. Big jobs are queued and processed in budgeted slices by **one** repeating task. Do not schedule a fresh task per job: every `schedule_*` call leaks its closure forever [SRC].
5. [ ] Only ids are stored long-term (UUID, names). No `Player`, `World`, `Server` or `Chunk` handles in statics. A `Chunk` handle is never kept beyond the current call.
6. [ ] Any cancel or modification is done in a handler registered with `blocking = true`. A non-blocking handler's return value is discarded.
7. [ ] You do not rely on `EventPriority`. It is ignored, and handlers run in registration order [SRC].
8. [ ] You do not rely on the events in the NOT FIRED list in `lifecycle-events.md`: chunk load/unload/save/send, world-load, entity-remove, block-multi-place, block-fade, and others.
9. [ ] Block reads and writes only target loaded chunks. Check with `world.is_chunk_loaded(x >> 4, z >> 4)` (v0.2; it reads the same map as `get_chunk` without creating a chunk resource). On an unloaded chunk, writes are silently dropped and reads return 0 (air) [RUN]. No API loads a chunk, and `/forceload` does not load either [RUN].
10. [ ] `world::resolve_block_state` only gets property keys that the block has. Otherwise the server may crash [RUN]. An unknown key, or a bad value for a key the block has, silently yields the **default** state [RUN].
11. [ ] Custom worlds: `create_world` and `set_chunk_generator` run on every start, before any chunk of that world is requested.
12. [ ] Cross-world moves into a world with a plugin `ChunkGenerator` use `player.teleport(pos, yaw, pitch, world)`, which is detached. Do not use `teleport_world` from inside your own handler. `teleport_world` awaits the destination chunk, and generating that chunk needs the global guest permit that your handler holds. This may deadlock: UNVERIFIED, from reading the source.
13. [ ] A world handle passed to `teleport`, `teleport_world`, `entity.teleport` or `get_players_in_world` is **consumed**. Re-fetch it for the next use.
14. [ ] Sounds use `play_custom_sound("minecraft:...")`, never the typed `play_sound` (it traps [RUN]).
15. [ ] `ItemStack`s are copies, and setters consume them. After editing a stack from `get_inventory_item`, write it back. Build a fresh stack for each placement: there is no `clone`.
16. [ ] Items are identified by `has_custom_data("worldinajar", key)`, not by name or registry key. `get_registry_key()` returns a bare `"diamond"` [RUN]. An unknown key such as `"custom:foo"` silently gives `"air"` [RUN].
17. [ ] Crafting recipes cannot output custom items: the components are stripped. Plugin recipes are never unregistered, and `/reload` wipes them [SRC].
18. [ ] Command sub-permissions are checked inside the handler with `sender.has_permission(&server, "WorldInAJar:...")`. There is no `require` (it traps). Only use `ArgumentType`s from the safe list in the items/commands reference.
19. [ ] Every permission node is registered with a default before it is checked. An unregistered node is `false` even for ops [SRC].
20. [ ] GUI: `Gui::set_allow_grab_items(false)`/`set_allow_put_items(false)` are set *before* `player.open_gui(gui)`, which consumes the `Gui`. Click ownership is tracked in your own map, because the event has no GUI identity. There is no close API.
21. [ ] Raw packets: `if let Some(java) = player.as_java()`, so Bedrock players are skipped. Only variants on the SUPPORTED list are used: others are silently dropped. Fake entity ids come from a reserved range. Left-clicks on fake *hittable* entities are guarded (or the client kicks the player).
22. [ ] Never register `PacketSentEvent`. Register `PacketReceivedEvent` only with a trivial handler: it runs for every packet of every player on the tick.
23. [ ] `PlayerInteractEvent` fires 1 to 4 times per click and carries no hand, face or item. Deduplicate per player per tick, and read the held item yourself (`Hand::Right` = main hand).
24. [ ] Player state that must survive a relog (which custom world the player was in) is persisted by you and restored on `PlayerJoinEvent`. Players rejoin in the default world of the same dimension.
25. [ ] Never use `server.execute_command` for gameplay mechanics: ops see the command feedback in chat. Items are dropped through the native container scatter (temporary barrel, see `references/items-gui-commands-permissions.md` section 2), not through a helper mob or `/give`.
26. [ ] Anything new that needs a real client is labelled UNVERIFIED in comments or docs, and its failure mode is harmless (no trap, no server crash).
27. [ ] (v0.2) Every async host call is awaited (`#![deny(unused_must_use)]` at the crate root catches a forgotten one).
28. [ ] (v0.2) No lock guard, `RefCell` borrow or `with_state` closure spans an `.await`; state read before an `.await` is re-read after it if it could have changed.
29. [ ] (v0.2) Event writes go through `event.set(..)` in a handler registered with `blocking = true`; read the record once with `event.get()`.
