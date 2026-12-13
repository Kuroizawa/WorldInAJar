# Upstream status of every Pumpkin workaround (tag 0.2.2+26.3-26.60 → master f8a6960)

Date: 2026-12-05. Old source: `.reference/pumpkin` at tag `0.2.2+26.3-26.60` (tag commit 2026-11-08).
New source: `FETCH_HEAD` = master `f8a6960` (2026-12-05, 234 commits after the tag, workspace
version `0.2.2+26.3-26.63`). Paths with `path:line` are on **master** unless marked "tag". Commit
hashes come from `git log -S` on a shallow history (it starts 2026-10-19); "pre-tag" means the commit
is an ancestor of the tag.

Labels: **[SRC]** read in the master source. **UNVERIFIED** inferred and not run. Nothing in this
report was executed against the master server.

## Read this first: five facts that decide everything else

1. **The v0.1 WIT has not changed.** `git diff 0.2.2+26.3-26.60 FETCH_HEAD -- crates/pumpkin-plugin-wit/v0.1`
   is empty, and `crates/pumpkin-plugin-api` (the v0.1 SDK) differs only in rustfmt changes to
   `mobs.rs`. **Every new API listed below is v0.2-only.** A v0.1 plugin gains only from *host or
   core behavior* fixes. Those are: typed sounds, the TAB-suggestion crash, `set-block-entity-nbt`
   on loaded block entities, styled item names and lore, a real `/forceload`, chunk-send events for
   Java players, and the item-merge event.
2. **v0.2 is opt-in on master.** `crates/pumpkin/Cargo.toml:40-41`: `plugin-v0_2 = ["pumpkin-wasm-host/v0_2"]`,
   with the comment "Off until the v0.2 ABI is finished" (also in AGENTS.md:101). Without the
   feature, a v0.2 plugin is rejected with "this server was built without the `plugin-v0_2`
   feature" (`crates/pumpkin-wasm-host/src/runtime.rs:343-351`).
   **The binary at `playtest/pumpkin` (dated Dec 5 11:24, version `0.2.2+26.3-26.63`) was built
   WITHOUT the feature.** It contains 44 `pumpkin:plugin/*@0.1.0` interface names, no
   `@0.2.0` names, and only the "built without" message. This was checked with
   `grep -a` on the binary. To use any v0.2 API, the server must be rebuilt with
   `cargo build --release --features plugin-v0_2`.
3. **v0.2 is a different programming model.** The SDK crate is `pumpkin-plugin-api-v0_2`, added in
   032332f (2026-11-26). It targets **`wasm32-wasip3`** with `wit-bindgen 0.63` and the `async`
   feature. Handlers, `on_load` and many host calls are `async fn`. Events are borrowed resources
   with `get()`/`set()`. The crate is marked "preview" and the ABI is "not finished".
4. **The runtime limits did not change.** Some of the limits below are not API gaps; they come from
   the runtime itself:
   - One global semaphore still admits one root guest call at a time across all plugins.
   - Blocking handlers still run on the tick thread.
   - Any trap still kills the plugin for good, with no restart.
   - Event priority is still ignored.
5. **No release contains these changes.** `git tag` lists only `0.2.2+26.3-26.60`. Everything here is
   master/nightly.

## Summary table

Status values:
- **v0.1 FIXED**: a host or core fix that already helps our current v0.1 plugin on a master server.
- **v0.2 ONLY**: the API exists only in WIT v0.2, so it needs the migration and a server built with
  `plugin-v0_2`.
- **STILL MISSING**: unchanged on master.
- **PARTIAL**: some of the gap is closed and some is not.

"Replace now?" answers: can we drop the workaround while staying on v0.1, with the server on master?

| ID | Workaround / limit | Our mechanism / file | Upstream status on master | Replace now? |
|---|---|---|---|---|
| **Items** |||||
| I1 | Drop an arbitrary `ItemStack` at a position (D7) | bat death-drop + `doMobLoot` check + deferred `drop_item`: `src/drop.rs`, `crates/wiaj-core/src/deferred.rs` | v0.2 ONLY: `world.drop-item`, `drop-item-naturally`, `drop-stack`, `player.drop-item` | **replaced** in plan 16 phase 4 (1.3.0): `world.drop-item` / `drop-item-naturally` |
| I2 | Read the stack of an item entity (D7) | helper-mob pickup / `execute if data` oracle: `src/carrier.rs`, `src/transfer/` | v0.2 ONLY: `entity.get-item-stack` | **replaced** in plan 16 phase 4 (1.3.0): every item entity at a door is examined and re-created from its stack (read after the removal), as in Java; the recall finds a dropped jar by its stack |
| I3 | Item events carry no stack (item-spawn, player-drop-item, entity-pickup-item, inventory-pickup-item) | event + inventory re-scan: `src/listener/mod.rs`, `src/carrier.rs` | STILL MISSING (v0.1 and v0.2) | kept (plan 16 phase 4): the item events still carry no stack (`event.wit:596`, `:1059`, `:1903`) |
| I4 | Lore of jar items on the ground cannot be refreshed | rebuilt on pickup: `src/lore.rs` | v0.2 ONLY: `entity.set-item-stack` (syncs to clients) | **replaced** in plan 16 phase 4 (1.3.0): the refresh rewrites the ground copy at the jar's last sighting (`get-entity-by-uuid`, else `get-entities-in-box`) |
| I5 | Give with overflow (we scan slots 0..36, "inventory full") | `src/items.rs` (`give`), `src/commands/give.rs`, `src/commands/create.rs` | v0.2 ONLY: `player-inventory.give-item(item, drop-leftover)`, `inventory.add-item(s)` | **replaced** in plan 16 phase 4 (1.3.0): `give-item(item, false)`, the leftover means "inventory full" |
| I6 | `get_max_count` ignores a per-stack `max_stack_size` | pass the max ourselves: `src/items.rs` | v0.1 STILL MISSING (host unchanged); v0.2 uses `get_max_stack_size()` (component-aware, UNVERIFIED at run time) | **replaced** in plan 16 phase 4 (1.3.0): `get-max-count` reads the stack's own component (`pumpkin-data/src/item_stack/mod.rs:149-164, 336-339`); the plugin's own parsing is gone. |
| I7 | Custom-name styling flattened; lore styling lost on save | plain names, `§` codes: `src/items.rs`, `src/lore.rs`, `src/text.rs` | v0.1 FIXED in core (968a7f6, 2705f7e) | re-tested in plan 16 phase 4: `items_styled` passes on 0.3.0; names and lore stay `§`-styled text components (the plugin's own format), nothing to replace |
| I8 | `ItemStack` cannot be cloned (fresh-stack factories) | `src/items.rs` factories | v0.2 ONLY: `item-stack.clone` | checked in plan 16 phase 4, nothing to replace: no site copies a live stack. The factories are lazy builders (a failed drop builds nothing, selftest `drop_stack_unloaded`), and a persisted stack must be rebuilt from its blob |
| I9 | Recipe output loses components (D6) | marker items + conversion sweep: `src/recipes.rs`, `crates/wiaj-core/src/workstation.rs` | STILL MISSING (both) | kept (plan 16 phase 4): a plugin recipe's result is still reduced to id + count (host `recipe.rs:51-53, 86-88, 120-122`) |
| I10 | Plugin recipes cannot be unregistered; `/reload` wipes them | re-register on load: `src/recipes.rs` | STILL MISSING (both) | kept (plan 16 phase 4): `recipe.wit` has only `register-*` (`recipe.wit:79-85`), no unregister |
| I11 | `count_item` / `contains_item` match the id only | own slot scans with custom-data checks: `src/carrier.rs`, `src/doomed.rs` | v0.2 ONLY: `count-matching`, `first-matching`, `contains-at-least` (component-aware) | **kept** (plan 16 phase 4): those need the exact stack and cannot tell which jars a player holds; `all-slots-by-id` filters by item id only and would miss jar data on another item (`inventory.wit:80-91`, host `inventory.rs:314-329`, `687-706`) |
| I12 | No item name → protocol id lookup (entity metadata carries item stacks by numeric id) | generated table `crates/wiaj-core/src/preview/item_ids.rs` (`tools/preview-audit/gen_item_ids.py` from the pinned server's `assets/items.json`; the bot test `item_ids_match_pumpkin_data` compares it with pumpkin-data) | STILL MISSING at 0.3.0: `item-stack` gives the registry key only (`item-stack.wit:39`) | kept (plan 18, 1.4.0): an item the table does not know is not drawn and is logged once |
| **Inventories / GUI** |||||
| G1 | Cursor item cannot be written (D7, carried-jar insertion) | "hover + hotbar key / F" gesture: `src/transfer/slot.rs` | v0.2 ONLY: `player-inventory.get-cursor-item` / `set-cursor-item` | **replaced** in plan 16 phase 4 (1.3.0): Java's cursor insertion and the cursor lore refresh; the number-key gesture stays |
| G2 | `inventory-click-event` applies only `cancelled` | cancel + own slot writes | STILL MISSING (both; the v0.2 host also discards `clicked-item`/`cursor`) | kept (plan 16 phase 4): the host write-back still nulls `clicked-item` and `cursor` (`events/player.rs:247-258`, `events/mod.rs:76-100`); the click handlers now write back only a new cancel, the slot writes stay ours |
| G3 | No GUI identity in click events | per-player open-menu map (`/jar back`, future plan) | STILL MISSING (only `window-type`) | kept (plan 16 phase 4): `inventory-click-event` still names only the `window-type` (`event.wit:225-235`) |
| G4 | No API to close a GUI | wait for Esc / open another GUI | v0.2 ONLY: `player.close-inventory`, `has-open-inventory` | **replaced** in plan 16 phase 4 (1.3.0): `player.close-inventory` |
| G5 | Containers and item entities cannot be enumerated ("does the jar item still exist?") | sightings index + doomed list: `src/carrier.rs`, `src/doomed.rs`, `crates/wiaj-core/src/carrier_index.rs` | PARTIAL: v0.2 adds `chunk.get-entities`, `world.get-entities-in-box`, `get-loaded-chunks` (+ I2 to read stacks). **No block-entity enumeration** in either version | partly used in plan 16 phase 4: item entities are searched natively (I2, I4). Containers still cannot be enumerated (no block-entity enumeration), so the sightings index and the doomed list stay |
| G6 | Anvil rename detected by polling | 20-tick hand poll: `src/lore.rs`, `src/carrier.rs` | STILL MISSING: `prepare-anvil-event` still has only `rename-text`, `repair-cost` | kept (plan 16 phase 4): `prepare-anvil-event` still has only `rename-text`, `repair-cost` (`event.wit:1910-1914`) |
| G7 | `CraftItemEvent.recipe_id` is the clicked item key | marker sweep | STILL MISSING | kept (plan 16 phase 4): `recipe-id` is still the clicked item's registry key (`entity/player.rs:7759-7763`) |
| **Blocks / chunks** |||||
| C1 | No force-load / chunk tickets (D1, D2, D12) | generator-materialized cells + snapshots + deferred queue: `src/interior/generator.rs`, `src/interior/scanner.rs`, `src/deferred.rs`, `crates/wiaj-core/src/deferred.rs` | v0.1: the console **`/forceload` is now real** (9b4c00e), reachable through `server.execute_command` (custom worlds UNVERIFIED). v0.2 ONLY: `set-chunk-force-loaded`, `chunk.set-force-loaded` | **replaced** in plan 16 phase 4 (1.3.0) for the actions that touch blocks, block entities or drop a stack: `world.set-chunk-force-loaded`, served one probe after the load, released at once. Kept, with proof: mob spawns and entity removals wait for a player (a ticket does not load saved entities, `world/mod.rs:5330-5338`; a mob far from every player despawns on its first tick, `entity/mob/mod.rs:1389-1433`). The generator, snapshots and the queue itself stay (absent worlds, chunks not generated, cells not materialized). |
| C2 | Is a chunk loaded? | `world.get_chunk(..).is_some()` probe: `src/deferred.rs` | v0.1 unchanged (probe still works); v0.2: `is-chunk-loaded`, `chunk.is-loaded`, `get-loaded-chunks` | **replaced** in plan 16 phase 4 (1.3.0): `world.is-chunk-loaded` |
| C3 | Chunk load/unload/save/send events never fire | polling in D12 | PARTIAL: **chunk-send now fires for Java players** (07bc317, also for v0.1); load/unload/save still not | not needed (plan 16 phase 4): the C1 tickets replace the waiting; chunk load/unload events still never fire |
| C4 | No async chunk load / block access on unloaded chunks | deferred queue (D12) | v0.2 ONLY: `load-chunk`, `get-chunk-at-async`, `is-chunk-generated` | **partly used** in plan 16 phase 4 (1.3.0): `is-chunk-generated` (no ticket for a chunk that would be generated). `load-chunk` / `get-chunk-at-async` are not used: no ticket, a weak handle (`world.rs:1878-1905`, `level.rs:762-777`); the C1 ticket does the loading. |
| C5 | Writes to unloaded chunks vanish, reads return air | never touch unloaded chunks | STILL (by design); avoidable with C1/C4 | — |
| C6 | Bulk block read/write | per-block `get_block_state_id` scans: `src/interior/scanner.rs` | STILL MISSING (no region get/set, no section access). v0.2 chunk-buffer gained `fill-range`/`fill-cuboid` for generators only | kept (plan 16 phase 4): blocks are still read and written one at a time (`world.wit:750-758`, `:965-971`); the bulk calls exist only on the generator's chunk buffer (`:1239-1244`) |
| C7 | World max height not readable (320 assumed) | `DEFAULT_WORLD_MAX_Y = 320`: `src/listener/mod.rs:21` | v0.1 STILL MISSING (only `get-min-y`); v0.2 ONLY: `get-max-y`, `get-height`, `get-logical-height` | **replaced** in plan 16 phase 4 (1.3.0): `world.get-max-y` |
| C8 | `set_block_entity_nbt` on a loaded block entity was not applied; we patch x/y/z | `src/deferred.rs`, `crates/wiaj-core/src/deferred.rs` | v0.1 FIXED (5cba962): now swaps in a new block entity. Invalid NBT **still traps** | keep validation; re-test restores |
| C9 | `resolve_block_state` with a wrong property key crashes the server | property whitelist: `src/interior/palette.rs` | STILL (both) | no |
| C10 | Invalid state id in `set_block_state` traps | validated ids | STILL (both) | no |
| C11 | Stale `Chunk` handle traps ("Chunk unloaded") | never keep handles | STILL; v0.2 adds `chunk.is-loaded` and `entity.is-valid` pre-checks | no change (plan 16 phase 4): the plugin keeps no handles; `chunk.is-loaded` / `entity.is-valid` would add calls, not remove a workaround |
| **Entities** |||||
| E1 | Non-player entities cannot change worlds | re-create from API state: `src/transfer/`, `src/combine.rs` | STILL MISSING (v0.2: `entity.teleport` refuses a cross-world teleport of a non-player, host `entity.rs:905-909`) | no (kept, plan 16 phase 4) |
| E2 | Full entity NBT read/write | API getters + `MobData`; losses documented | STILL MISSING (both), and `/data modify … from entity` is still broken | kept (plan 16 phase 4): `world.wit` has no entity NBT read or write |
| E3 | Mannequin skin (D5) | own index-17 metadata packet (planned, preview plan) | PARTIAL: core now has a real Mannequin entity with a synced `profile` (65251f7); there is no WIT profile setter, but `/summon` or `data merge … {profile:…}` should now work from v0.1 (UNVERIFIED) | kept (plan 16 phase 4): v0.2 has no profile setter for a mannequin (no such function in `v0.2/entity.wit`); the own metadata packet stays |
| E4 | Natural spawns fire no event | void biome: `src/interior/generator.rs:116` | STILL MISSING | kept (plan 16 phase 4): `CreatureSpawnEvent` fires only from `World::spawn_creature` (`world/mod.rs:6212`: spawn eggs, buckets, dispensers), not for natural spawns |
| E5 | `entity-spawn.entity_type` is a numeric id string | id mapping | STILL | not used by the plugin (no entity-spawn handler); still numeric at 0.3.0 (`world/mod.rs:6195`) |
| E6 | No per-player entity visibility; `hide/show_player` dead | client-only packets | STILL MISSING (both) | kept (plan 16 phase 4): `hide-player` / `can-see` cover players only (`player.wit:1300-1306`) |
| E7 | An entity by id or uuid only by walking `world.get-entities()` | own scans: `src/carrier.rs`, `src/recall.rs`, `src/preview/mirrors.rs` | v0.2 ONLY: `world.get-entity-by-id`, `get-entity-by-uuid` (`world.wit:1132-1135`) | **replaced** in plan 16 phase 4 (1.3.0) |
| E8 | Entities in a box only around a player (`get-nearby-entities`) or by walking the world's list | anchor player / full list: `src/preview/mirrors.rs` | v0.2 ONLY: `world.get-entities-in-box` (`world.wit:1138`) | **replaced** in plan 16 phase 4 (1.3.0): mirrors; the item phase and the recall use it too |
| E9 | No getters for hanging entities (the item in an item frame, a painting's variant) and no entity NBT (E2) | not drawn in the previews (the wall behind them is) | STILL MISSING at 0.3.0: `entity-types.wit` names `item-frame`, `painting`, but no resource reads them | kept (plan 18, 1.4.0): stated limit in the README |
| **Packets** |||||
| P1 | No raw packets; teleport-entity, attributes, player-info, equipment, bundle, multi-block silently dropped (D5) | real NPC mirrors + supported packets only (preview plans 07/08) | v0.2 ONLY: `java-player.send-raw-packet(id, bytes)` (cc64f12). The serializer arms are **STILL missing** in both hosts | kept (plan 16 phase 4): no feature waits on it (displays move by metadata translation, mirrors are real entities). `send-raw-packet` frames the bytes untranslated (`net/java/mod.rs:609-620`), which would tie the preview to one protocol version |
| P2 | Entity metadata only as hand-written bytes | own encoder | STILL MISSING (no typed metadata API) | kept (plan 16 phase 4): no typed metadata API in v0.2 |
| P4 | Item stacks, text components and banner patterns inside display metadata | own encoders: `crates/wiaj-core/src/preview/item_wire.rs` (item stack, `profile`, `pot_decorations`, banner pattern layers), `preview/wire.rs` (text component as network NBT) | STILL MISSING: no typed metadata API (P2); the client's banner-pattern registry ids are not exposed, so a pattern is sent as a direct holder (asset id and translation key inline) | kept (plan 18, 1.4.0): golden-byte unit tests; the bot decodes every component it asserts |
| P3 | Packet sends were awaited (backpressure) | budgeted packet queues | CHANGED for v0.1 too (0dceae3): sends are non-blocking; more than 64 MB pending **disconnects** the client | keep budgets |
| **Events** |||||
| V1 | `player-interact-event`: no face/hand/item, 1–4 events per click (D8) | ray trace + per-tick dedupe: `src/listener/interact.rs` | STILL (both) | **replaced** in plan 16 phase 4 (1.3.0): `clicked-face`, `hand`; the per-tick dedupe stays (`use_item` repeats the event) |
| V2 | Event priority ignored | registration order | STILL | kept (plan 16 phase 4): handlers are pushed in registration order (`plugin/mod.rs:2248-2266`) and run in that order (`:2287-2296`); `get_priority` is never read |
| V3 | `block-place-event`: no hand/item/against-position | read held item ourselves: `src/listener/place.rs` | STILL | kept (plan 16 phase 4): `block-place-event` still has no hand or item (`event.wit:295-302`) |
| V4 | `block-break-event`: no world; non-player breaks world-blind; explosions don't fire it | `src/listener/break_.rs`, `src/listener/protect.rs` | STILL | **replaced** in plan 16 phase 4 (1.3.0): `block-break-event.target-world` |
| V5 | Explosion/piston events: no block list, no world | integrity repair sweep + push-line check: `src/listener/protect.rs` | STILL; `entity-explode.entity_id` is now filled in for sourced explosions (c331e9a) | **replaced** in plan 16 phase 4 (1.3.0): `affected-blocks` / `blocks` and `target-world`, as in Java |
| V6 | Not fired: entity-remove, block-multi-place, block-fade, world-load for `create_world`, chunk load/unload | polling / sweeps | STILL | kept (plan 16 phase 4): `EntityRemoveEvent`, `BlockFadeEvent`, `BlockMultiPlaceEvent` have no fire site; `WorldLoadEvent` fires only for the worlds loaded at startup (`server/mod.rs:518-521`) |
| V7 | `player-teleport-event`: `to` not applied, no world | cancel + corrective teleport next tick: `src/listener/isolation.rs` | STILL | kept (plan 16 phase 4): the teleport event fires before the move and a cancel is honoured (`entity/player.rs:5336-5346`), as the guard already used; its `to` is not applied (the move uses the original position, `:5351`) and it has no world. The change-world event applies a rewritten `new-world`/`position` (`:5205-5208`), but the redirect target is the jar's anchor, usually in the player's current world, which the host would treat as leaving and re-entering it (`:5212-5225`): cancel + teleport next tick stays |
| V8 | `set-respawn-location` dead; spawn-location event fires on respawn only | `PlayerSpawnLocationEvent` + tick re-check: `src/listener/isolation.rs` | STILL | kept (plan 16 phase 4): the respawn event is a non-cancellable notification (`world/mod.rs:5180`); the spawn-location event carries only a position (`:5093`); the respawn world is chosen by dimension (`:5108`), which the interior shares with the overworld (W3), so `set-respawn-location-full` (host `player.rs:3145-3168`, it also overwrites the player's bed point) cannot aim into a jar |
| V9 | No cheap move event | per-tick polling: `src/transfer/players.rs` | STILL (`player-move-event` fires per packet on the tick) | kept (plan 16 phase 4): `player-move-event` fires per movement packet as a blocking call (`entity/player/client_move.rs:255-271`) behind the plugin's single guest permit (S3); items and mobs have no move event and are polled anyway, so the one per-tick position poll stays |
| V10 | Bed hand cannot be told apart | name suffix `_bed` | STILL (= V1) | **replaced** in plan 16 phase 4 (1.3.0): `hand` |
| V11 | `world-save` `world_name` is a Debug dump | not used | STILL | — |
| **Worlds** |||||
| W1 | Custom worlds not reloaded on restart; generator not remembered (D3) | `create_world` + `set_chunk_generator` on every load: `src/interior/world.rs` | STILL MISSING | kept (plan 16 phase 4): `create-world-with-seed` (`server.wit:226`) still does not remember a plugin world or its generator |
| W2 | Players rejoin in the default world; respawn picks the world by dimension (D3) | persisted sessions + rejoin teleport: `src/state.rs`, `src/storage.rs`, `src/listener/isolation.rs` | STILL MISSING | kept (plan 16 phase 4): players still rejoin in the default world (W1) |
| W3 | Dimension key not unique (client sees `minecraft:overworld`) | DH level key (planned) | STILL (UNVERIFIED on the wire) | kept (plan 16 phase 4): `create-world` takes only the vanilla `dimension` enum (`server.wit:222-226`) |
| W4 | Game rules / spawn shared by all worlds (D9) | void biome, per-player weather: `src/interior/world.rs:162`, `src/interior/service.rs` | STILL: `level_info` is shared. The v0.2 per-world `get/set-game-rule` and `set-spawn-location` write the shared copy. Weather is a per-world field (also at the tag; see W4 notes) | kept (plan 16 phase 4): `create_world` still hands every new world the server's `level_info` (`server/mod.rs:591, 640`) |
| W5 | `set_player_time` overflow hazard | offset kept in 0..24000: `src/interior/service.rs:586` | STILL (unchecked `u64` add at `crates/pumpkin-core/src/entity/player.rs:4664`) | kept (plan 16 phase 4): still an unchecked add (`entity/player.rs:4686`, `:4721`); **gone** in plan 17 phase 4 (1.4.0): the plugin now sets an absolute time (`relative = false`), sent as `custom_time as i64` (`entity/player.rs:4721`), no add |
| W6 | No time and no weather sent on a world change (only on join) | after an exit the plugin repeats the time restore and sends the destination's weather once the player stands there: `src/interior/environment.rs` (`finish_exits`) | 0.3.0: the weather events are sent in `spawn_java_player` (`world/mod.rs:4747`), not in `send_world_info` (`:4844`) | open (generic: any per-world weather or clock is wrong after `/tp` between worlds) |
| W7 | `set-player-weather` only stores a value, nothing reaches the client | weather game events through `java-player.send-game-event`: `src/interior/environment.rs` | 0.3.0: `set_player_weather` stores `per_player_weather` (`entity/player.rs:4746`); nothing reads it for packets | open |
| **Commands** |||||
| K1 | TAB on a plugin suggestion handler crashed the server | no suggestion handlers (c6e6ee1) | v0.1 FIXED (baf84cb) | yes |
| K2 | `CommandNode::require_with_handler_id` traps | permission checks inside handlers: `src/commands/mod.rs:37` | STILL (stub returns an error, both) | kept (plan 16 phase 4): still `Err("require_with_handler_id not implemented")` (host `commands/mod.rs:623-629`) |
| K3 | `ArgumentType::Uuid` (and others) trap; Item/BlockState arguments empty | safe argument types only: `src/commands/` | STILL; GameProfile values now delivered (ccece3b) | kept (plan 16 phase 4): `uuid` still falls to "Unimplemented argument type" (host `commands/mod.rs:549`) |
| K4 | Typed `play_sound` traps | `play_custom_sound` | v0.1 FIXED (6cabc01) | optional |
| K5 | `/data modify … from entity|block` broken; no `execute store` | boolean `execute if data` oracle | STILL MISSING | no |
| **Permissions** |||||
| Q1 | Node names must be `"WorldInAJar:<node>"` (D10) | `src/permissions.rs` | unchanged (`crates/pumpkin-core/src/plugin/api/context.rs:368`); by design | — |
| Q2 | Unregistered node is false even for ops | register all with defaults | not re-checked (UNVERIFIED unchanged) | — |
| **Scheduler / runtime** |||||
| S1 | Every `schedule_*` leaks its closure | one repeating task: `src/tick/mod.rs` | v0.1 STILL (SDK byte-identical); v0.2 SDK FIXED (032332f) | no change (plan 16 phase 4): the leak is gone with the v0.2 SDK; one budgeted repeating task stays the design (S3) |
| S2 | Tasks don't run during `/tick freeze`; per-tick callback | repeating task; tick events available | STILL (tick events fire while frozen, tasks don't) | kept (plan 16 phase 4): plugin tasks run inside `tick_worlds` (`server/mod.rs:1582-1597`), skipped while frozen (`:1535-1541`), as in 1.2.0. The tick events already existed at the v0.1 tag (no v0.2 change) |
| S3 | Handlers stall the tick; one global guest permit; no threads (D4) | budgeted work queues everywhere | STILL | no |
| S4 | A trap kills the plugin until reload | panic-free code | STILL; no auto-restart | no |
| S5 | Missing hard dependency stopped ALL plugins; no soft dependencies | no dependency entries (GourdPerms soft via API) | FIXED (bc4690a): only the dependent plugin fails. Soft dependencies STILL MISSING | no change needed |
| S6 | No automated player tests (no client) | console `selftest` + manual `docs/TESTING.md` | `gametest.wit` (v0.2) exists but **143 of 148 host functions are stubs** ("not implemented"). Usable alternatives: core SimulatedPlayer (Rust only), `tools/pumpkin-headless-client-bot` | no (see S6) |

## Item details

Each entry gives:
- (a) the status
- (b) the API and the host implementation
- (c) the commit
- (d) what it replaces in our plugin, with a migration note
- (e) caveats

The v0.2 WIT is `crates/pumpkin-plugin-wit/v0.2/`, the v0.2 host is
`crates/pumpkin-wasm-host-v0_2/src/`, and the v0.2 SDK is `crates/pumpkin-plugin-api-v0_2/src/`. In
the v0.2 SDK the generated imports are reachable as `pumpkin_plugin_api_v0_2::host::<interface>`, and
the common types are re-exported at the crate root (`World`, `Entity`, `ItemStack`, `Inventory`,
`PlayerInventory`, …).

### Items

**I1 Drop an arbitrary stack**
- (a) v0.2 ONLY.
- (b) `world.wit:1090` `drop-item: async func(pos: position, item: item-stack) -> entity;`. Also:
  - `:1093` `drop-item-naturally` (random ±0.25 offset)
  - `:1096` `drop-stack: async func(pos: block-pos, item: item-stack);` (vanilla scatter)
  - `player.wit:1053` `drop-item: async func(item: item-stack)` (from the eye position)
  - `player.wit:1051` `drop-held-item`
  - Host: real. `world.rs:1839-1911` builds an `ItemEntity` from the stack, or calls `World::drop_stack`, and spawns it. `player.rs:3507` calls `Player::drop_item`.
  - Rust: `world.drop_item(pos, stack).await` on `pumpkin_plugin_api_v0_2::World`.
- (c) WIT and host from 1ec04f6 (2026-10-26, pre-tag). The guest SDK that makes them callable is from 032332f (2026-11-26).
- (d) Replaces the whole bat death-drop in `src/drop.rs`: the helper bat, `drop_chances`, the
  `doMobLoot` cache, and the `nearby` fix-up. The deferred `drop_item` kind stays for unloaded
  destinations unless C1/C4 is used too. Migration: one call; then set velocity on the returned
  entity if the Java inward velocity is wanted.
- (e) `drop-item` uses `DEFAULT_PICKUP_DELAY` and zero velocity. Whether it fires `ItemSpawnEvent`
  is UNVERIFIED. The item still goes into a chunk that may be unloaded, with the same persistence
  question as before.

**I2 Read an item entity's stack**
- (a) v0.2 ONLY.
- (b) `world.wit:554` `get-item-stack: func() -> option<item-stack>`, `:558` `get-pickup-delay`, `:560`
  `set-pickup-delay: func(ticks: u8) -> bool`. Host: real, `entity.rs:815, 831, 838`.
- (c) 1ec04f6 (pre-tag WIT).
- (d) Replaces the helper-mob pickup and the `execute if data` oracle in portal item capture
  (`src/transfer/`, `src/carrier.rs` item sightings). Migration: get the handle from
  `get-entities-in-box`, call `get_item_stack()`, `drop_item` it on the other side, then `remove()`
  the source.
- (e) Returns a copy. To avoid a dupe, remove the source in the same guest call.

**I3 Item events with the full stack**
- (a) STILL MISSING in v0.1 and v0.2.
- (b) The core events are unchanged and carry names and counts only. In v0.2:
  - `item-spawn` (`event.wit:782`)
  - `player-drop-item` (`:1016`)
  - `entity-pickup-item` (`:556`)
  - `inventory-pickup-item` (`:1838`)
  - `item-spawn` now fires from more paths (`world/mod.rs:6855` `fire_item_spawn_event`; 9e0a612, 18d022d).
- (d) The carrier index (`src/carrier.rs`) still has to re-scan inventories after these events. In
  v0.2, `item-spawn` gives `entity_id`, so the stack can be read through I2 via
  `world.get-entity-by-id` (UNVERIFIED that the entity is already registered when the event fires).

**I4 Refresh the lore of ground items**
- (a) v0.2 ONLY.
- (b) `world.wit:556` `set-item-stack: async func(item: item-stack) -> bool`. Host `entity.rs:960`
  replaces the stack and calls `init_data_tracker`, so clients see it.
- (d) `src/lore.rs` could also refresh item entities near players.

**I5 Give with overflow**
- (a) v0.2 ONLY.
- (b) `inventory.wit:106` `give-item: async func(item: item-stack, drop-leftover: bool) -> option<item-stack>;`.
  The host (`inventory.rs:966`) merges into equal stacks (selected slot and off-hand first), fills
  empty slots 0..36, then drops or returns the leftover. Also on `inventory`:
  - `add-item` / `add-items` (`:50`, `:53`)
  - `has-space-for` (`:94`)
  - `first-empty` (`:75`)
- (d) Replaces the slot loop in `src/items.rs` (`give`). Java parity would be
  `give_item(stack, false)` with the leftover discarded. Our stricter "inventory full" message can
  stay: check with `has-space-for` first.

**I6 `get_max_count` and `max_stack_size`**
- (a) v0.1 unchanged (`crates/pumpkin-wasm-host-v0_1/src/item_stack.rs:119` reads the item's
  default components only). v0.2 `item_stack.rs:162` uses `ItemStack::get_max_stack_size()`, which
  reads the stack's own data component (`crates/pumpkin-data/src/item_stack/mod.rs:336`). Probably
  fixed in v0.2 (UNVERIFIED at run time).
- (d) Keep passing the max ourselves until we migrate.

**I7 Styled custom names and lore**
- (a) v0.1 FIXED in core.
- (b) `crates/pumpkin-data/src/data_component_impl/basic.rs:125-128` now writes the full text
  component (`to_nbt_tag_for_version`) instead of `get_text()`. The protocol codec was changed too.
- (c) 968a7f6 (2026-12-01, "custom itemstack names", #4687) and 2705f7e (2026-11-28, "keep lore line
  styling in saved item data", #4688).
- (d) `src/items.rs` / `src/text.rs` can use real styled `TextComponent`s for the jar name, matching
  Java colors. Re-test on the client.
- (e) Stacks saved by the old server have flattened names already. The skill note in
  `references/items-gui-commands-permissions.md:481-482` must be updated.

**I8 Clone a stack**
- (a) v0.2 ONLY: `item-stack.wit:50` `clone: async func() -> item-stack`, from 1ec04f6. v0.1 has none.
- (d) The factories in `src/items.rs` can stay; this is only a convenience.

**I9 / I10 Recipes**
- (a) STILL MISSING in both versions.
- (b)
  - The `output: item-stack` field exists, but both hosts keep only the id and count (v0.2
    `recipe.rs:50-53`, v0.1 `recipe.rs:42-44`).
  - `OwnedRecipeResult` carries `// TODO: Add components` (`crates/pumpkin-protocol/src/codec/recipe.rs:31-35`).
  - There is no unregister function.
  - `/reload` still replaces the dynamic recipe list (`data/datapack/mod.rs:346`).
  - v0.2 recipe registration is async (`RecipeManager`, `ShapedRecipeBuilder::register_to_context(..).await`).
- (d) The marker conversion in `src/recipes.rs` and `crates/wiaj-core/src/workstation.rs` stays.

**I11 Component-aware inventory search**
- (a) v0.2 ONLY.
- (b) `inventory.wit:57-94`:
  - `remove-item-stack`, `remove-matching`
  - `first-matching(item, check-amount)`
  - `contains-at-least`, `count-matching`
- (d) The "matches including components" functions need a template stack. A jar is identified by
  its custom data, so matching a template only works if the whole component set is equal. Our own
  custom-data scan is more robust. Low value.

### Inventories / GUI

**G1 Cursor item**
- (a) v0.2 ONLY.
- (b) `inventory.wit:109` `get-cursor-item: func() -> option<item-stack>`, `:112` `set-cursor-item: async func(item: option<item-stack>)`.
  Host: real. `inventory.rs:753` reads `current_screen_handler`'s `cursor_stack`; `:1033` updates it
  and sends `CSetCursorItem`.
- (c) 1ec04f6 (pre-tag WIT, host only).
- (d) Allows the real Java gesture: click the carried jar while holding the stack on the cursor. In
  the blocking `InventoryClickEvent` handler: read the cursor, cancel, insert into the jar, then
  `set_cursor_item(None)`. The fallback gesture in `src/listener/attach.rs` and `src/listener/mod.rs`
  can stay.
- (e) The cancel path calls `ScreenHandler::cancel()` → `sync_state()`, which may resync the old
  cursor after our write. The order of cancel-resync and `set-cursor-item` must be tested
  (UNVERIFIED). Writing the cursor *later* (next tick) is safer.

**G2 Click fields applied**
- (a) STILL MISSING in both versions. Core reads only `cancelled` (`entity/player.rs:7562-7645`), and
  the v0.2 host sets `clicked_item: None, cursor: None` (`events/player.rs:254-255`).
- (e) Side effect (found in plan 16 phase 4): that write-back *replaces* the core event, so every
  handler after a blocking one that called `set` sees no `clicked-item` and no `cursor`, whatever
  plugin it belongs to (`events/mod.rs:76-100` `set_event_inner` -> `apply_wasm_event`; blocking
  handlers in registration order, `plugin/mod.rs:2287-2296`). Our click handlers call `set` only
  when they newly cancel. Upstream fix: keep the two fields in `from_wasm_event` (or apply
  `cancelled` only).

**G3 GUI identity**
- (a) STILL MISSING. Only `window-type: option<screen>` (v0.2 `event.wit:223-233`).

**G4 Close GUI**
- (a) v0.2 ONLY.
- (b) `player.wit:1046` `close-inventory: async func()`, `:1048` `has-open-inventory: func() -> bool`.
  Host `player.rs:3484` calls `Player::close_handled_screen()`.
- (d) The `/jar back` menu and the spectator inspect flow can close the menu after a choice.

**G5 Enumerate containers and item entities**
- (a) PARTIAL.
  - Entities: v0.1 already had `world.get-entities()` (all loaded entities of a world). v0.2 adds:
    - `chunk.get-entities` (`world.wit:733`)
    - `world.get-entities-in-box(min, max)` (`:1111`)
    - `get-entity-by-uuid` (`:1108`)
    - `get-loaded-chunks` (`:906`)
  - Block entities: still nothing that lists them per chunk. The only lookup is
    `get-block-entity(pos)` by position.
- (d) With I2, the sightings index (`src/carrier.rs`, `crates/wiaj-core/src/carrier_index.rs`) can
  verify dropped jars directly. Containers stay in the index and the doomed list
  (`src/doomed.rs`).

**G6 Anvil rename**
- (a) STILL MISSING. `prepare-anvil-event { player, rename-text, repair-cost }` (`event.wit:1845`);
  same core event as at the tag. It has no result item or slot.
- (d) The poll stays. The event could still trigger an early re-read (it fires on the rename
  packet).

**G7 Craft event**
- (a) STILL. `recipe_id` is still the clicked item's key (core unchanged).

### Blocks / chunks

**C1 Force-load chunks**
- (a) For v0.1, **`/forceload` is now real**: `crates/pumpkin-core/src/command/commands/forceload.rs:74-93`
  adds `chunk_loading.add_force_ticket(pos)` at FULL level, and forced chunks persist in
  `forced_chunks.dat`, re-applied by `World::load` (`world/mod.rs:482-495`). For v0.2 there is a real
  API.
- (b) v0.2:
  - `world.wit:932` `set-chunk-force-loaded: func(x: s32, z: s32, forced: bool);`
  - `:929` `is-chunk-force-loaded`
  - `:935` `get-force-loaded-chunks`
  - `chunk.set-force-loaded` (`:730`)
  - Host: real, `world.rs:761-789` and `:1963`, the same ticket path as `/forceload`.
  - Rust: `world.set_chunk_force_loaded(x, z, true)`.
- (c) `/forceload` fix: 9b4c00e (2026-11-26, "upgrade in-game testing system", #4480). v0.2 API:
  5b2025e (2026-11-12, "add Bukkit parity methods to v0.2 WIT and host").
- (d) Could shrink D12. Instead of waiting for a player to come near:
  1. force-load the target chunk
  2. poll `get_chunk().is_some()`
  3. apply the action
  4. un-force

  It could also let combine/detach write live cells instead of composing snapshots. Snapshots
  stay needed for the exterior preview.
  - **v0.1 path now:** `server.execute_command("execute at <anchor-uuid> run forceload add <x> <z>", Console)`.
    The world comes from `context.source.world`. `execute at` with an anchor entity in the interior
    world should select it, as it did for `summon` in `pumpkin-workarounds.md` §1b (UNVERIFIED).
    The console alone has no world (`command/mod.rs:266-273`).
- **Plan 16 phase 4 (1.3.0):** done this way in `src/deferred.rs`, for the actions a ticket can
  serve. The plan's C1 / C4 section has the edge-case matrix; the scenario is `deferred_forceload`.
  The plugin records its tickets in `deferred.json` (`forced`) and releases leftovers on the next
  start. The chunk's saved entities are not loaded by a ticket (`world/mod.rs:5330-5338`), so mob
  spawns and entity removals keep waiting for a player. A write through a ticket persists over the
  unload (scenario B).
- (e) Loading is asynchronous: tickets are processed by the chunk system, so poll for the result.
  Other caveats:
  - Forced chunks of a plugin world persist in that world's `forced_chunks.dat`. Always remove the
    tickets, or they keep cells loaded after a crash.
  - It is UNVERIFIED that `World::load` runs for `create_world` worlds.
  - Whether FULL-level tickets also tick entities (hoppers, item pickup) is UNVERIFIED.
  - Each command prints a log line.

**C2 Is a chunk loaded?**
- v0.2 adds `is-chunk-loaded` (`world.wit:912`, host `world.rs:739`), `chunk.is-loaded` and
  `get-loaded-chunk-count`. The v0.1 `get_chunk(..).is_some()` probe keeps working. No change needed.

**C3 Chunk events**
- (a) PARTIAL.
  - **chunk-send now fires for Java players** in the per-tick chunk path:
    `entity/player.rs:3586-3591` → `ChunkSend::retain_blocking`
    (`plugin/api/events/world/chunk_send.rs:51`). A cancel delays the chunk by about a second.
    Commit 07bc317 (2026-11-12). The v0.1 host registers it (`context.rs:962`), so it works for us
    now.
  - chunk-load, chunk-unload, chunk-save, chunk-populate, entities-load and entities-unload are
    still never fired. The helpers exist (`world/mod.rs:8563-8597`) but nothing calls them.
- (d) A **non-blocking** chunk-send handler could mark D12 chunks as "probe now" instead of probing
  every chunk near players. It is also a signal that a viewer received a chunk (useful for preview
  resends).
- (e) It fires per chunk per player on the tick thread. Never register it as blocking, and keep the
  handler O(1). "Sent to a player" implies "loaded".

**C4 Async load / getters**
- (a) v0.2 ONLY.
- (b)
  - `world.wit:915` `is-chunk-generated: async func(x, z) -> bool`
  - `:919` `load-chunk: async func(x: s32, z: s32, generate: bool) -> option<chunk>`
  - `:922` `get-chunk-at-async: async func(x, z) -> chunk`
  - `:926` `delete-chunk`
  - Host `world.rs:1685-1720` awaits `level.get_or_fetch_chunk`.
- (e) The returned `chunk` holds a weak reference. Without a force ticket the chunk can unload again
  right after, and then every call on the handle traps. Use it together with C1. Whether writes
  through such a handle persist is UNVERIFIED.

**C6 Bulk block access**
- STILL MISSING. There is no region read or write and no section access in either version.
- The v0.2 `chunk-buffer` (generator only) gained `fill-range` and `fill-cuboid` (`world.wit:1189-1191`).
  v0.1 has `fill-layer` only. `src/interior/generator.rs` could use `fill-cuboid` for shells after
  migrating.

**C7 World height**
- v0.2 adds `world.wit:1057-1066`: `get-min-y`, `get-max-y`, `get-height`, `get-logical-height`
  (5b2025e). v0.1 has only `world.get-min-y` (`v0.1/world.wit:883`).
- Replaces `DEFAULT_WORLD_MAX_Y = 320` in `src/listener/mod.rs:21` after migration.

**C8 `set-block-entity-nbt`**
- (a) v0.1 FIXED (5cba962, 2026-11-28, #4161).
- (b) `crates/pumpkin-wasm-host-v0_1/src/world.rs:1014-1063`. When a block entity is already loaded,
  the host now builds a new one from the NBT, checks that the id matches, closes open screens, and
  replaces it (like `/clone`). At the tag the pending NBT was ignored for loaded block entities.
- (d) Deferred `SetBlockEntityNbt` and `InsertItem` (`src/deferred.rs`) now really apply to loaded
  containers. Re-run the plan-04 restore tests. A wrong id is now a **soft `Err`**. Malformed NBT
  still **traps** (`map_err(..)?` at `:1027-1029`), so keep the validation in
  `crates/wiaj-core/src/deferred.rs`.

**C9–C11 Traps and crashes**
- **C9 `resolve_block_state` server crash: STILL.** The code is identical at the tag and on master
  (v0.1 `world.rs:410`, v0.2 `world.rs:416`). A block with no properties plus any key reaches
  `Block::from_properties` → `panic!("Invalid props")` (`pumpkin-data/src/generated/block.rs:589931`).
  The panic hook (`crates/pumpkin/src/main.rs:89,137`) then stops the server (hook read, not run).
- **C10 invalid state id: STILL a trap** (v0.1 `world.rs:154`, v0.2 `:162`).
- **C11 stale chunk handle: STILL a trap.** v0.2 adds non-trapping pre-checks: `chunk.is-loaded`
  (`world.wit:724`) and `entity.is-valid` (`:496`), both from 5b2025e.

### Entities

**E1 Cross-world entity move**
- STILL MISSING.
  - `Entity::teleport` (`crates/pumpkin-core/src/entity/mod.rs:4882`) sets the position and never
    changes the entity's `world`.
  - Both hosts forward the world argument without using it: v0.1 `entity.rs:755`, v0.2
    `entity.rs:852-866` (v0.2 `teleport: async func(pos, world-ref)`).
- The re-create path in `src/transfer/` and `src/combine.rs` stays.

**E2 Entity NBT**
- STILL MISSING. Neither version has an entity NBT getter or setter; only namespaced custom data
  exists. The command bridge is still broken (K5).

**E3 Mannequin with skin and scale**
- (a) PARTIAL.
  - Core now implements Mannequin: `crates/pumpkin-core/src/entity/decoration/mannequin.rs`,
    wired up in `entity/type.rs:259`, commit 65251f7 (2026-11-15).
  - It stores `profile` and syncs it as tracked data index 17 (`RESOLVABLE_PROFILE`). It also stores
    description, hide_description, immovable, layers and main hand.
  - It reads and writes all of these from NBT (lines 215–287).
  - Neither WIT has a profile setter for entities. `player.get-skin`/`set-skin` exist, but only
    replace the player's own textures, with no resync.
- (d) The planned D5 workaround was hand-written `CSetEntityMetadata` with index 17 and serializer 41.
  It can probably become:
  1. `world.spawn_entity(Mannequin)`
  2. `server.execute_command("data merge entity <uuid> {profile:{name:…,properties:[{name:\"textures\",value:…}]}}")`

  or a `summon` with the profile. The server then sends the skin to every viewer by itself,
  including new viewers. UNVERIFIED: needs a client.
- (e) If we keep sending our own index-17 metadata, the server now also tracks index 17. Its value,
  an empty profile, may be re-sent on tracking start and overwrite ours (UNVERIFIED). Prefer the
  NBT route. Scale through attributes is unchanged.

**E4 Natural spawns**
- STILL. They use `spawn_entity_non_save` (`natural_spawner.rs:664,863`, `world/mod.rs:5779`) and
  fire no event. The void biome stays.

**E5** `entity_type` is still the numeric id (`world/mod.rs:5874`).

**E6 Visibility**
- STILL MISSING. `hide-player`/`show-player` only edit a set (`entity/player.rs:4913-4937`).
  `PlayerHideEntityEvent`/`PlayerShowEntityEvent` are never constructed, and there is no
  hide-entity API.

Other entity changes on master that affect v0.1:
- `get-nearby-entities` now includes players (v0.1 host `entity.rs`). We don't call it.
- Fall distance is stored on the base entity.
- New `item-merge` event (a58c63f).

### Packets

**P1 Raw packets and missing serializers**
- (a) Raw sending is v0.2 ONLY. Typed variants are STILL dropped in both versions.
- (b) `player.wit:1456` `send-raw-packet: func(packet-id: s32, payload: list<u8>);` on
  `java-player`. Host `player.rs:3759` calls `try_enqueue_raw_packet_direct`
  (`crates/pumpkin-core/src/net/java/mod.rs:607`): it frames the packet and queues it, and does
  nothing silently if the connection is closed. Bedrock has its own variant at `:1527`.
- `serialize_java_packet` still has the same 95 arms and ends in `_ => None`
  (`generated_packets.rs:1080`, both hosts). There are still no arms for `CUpdateAttributes`,
  `CTeleportEntity`, `CPlayerInfoUpdate`, `CSetEquipment`, `CBundleDelimiter`, `CMultiBlockUpdate`,
  `CSetCursorItem`, `CSetContainerSlot` or `CSoundEffect`.
- (c) cc64f12 (2026-11-14, "multiversion packet translation hooks").
- (d) After migration the preview layer could hand-encode:
  - teleport-entity (absolute moves)
  - update-attributes (scale for packet-only fakes)
  - equipment
  - bundle delimiters (atomic frames)
  - multi-block updates
  - player-info (true fake players)

  That would allow packet-only mirrors instead of real NPC entities (D5).
- (e) Packet ids and payloads must match the client's protocol version. Pumpkin now translates
  between versions, and raw packets bypass that translation (the "client-version payload" doc
  comment at `mod.rs:605`).

**P2 Typed metadata**
- STILL MISSING. `c-set-entity-metadata { entity-id, metadata: list<u8> }` is still raw bytes.
  Server-side display entities have typed setters (`display.wit`, SDK `display.rs`), but they are
  real entities visible to everyone, not per viewer.

**P3 Send semantics changed (affects v0.1)**
- 0dceae3 (2026-11-12, #4553): `send_packet`, `send_packet_now_data` and others became non-blocking
  (`try_send_packet` / `try_enqueue_packet_data`, `net/java/mod.rs:578, 790`).
- More than `MAX_PENDING_BYTES` = 64 MB queued (`net/mod.rs:126`) **closes the connection**
  (`mod.rs:494-511`).
- Our per-tick packet budgets must stay. A burst can no longer stall the tick, but it can now kick
  the viewer. The non-blocking path probably also removes the "send to a disconnected player"
  trap (UNVERIFIED).

### Events

All entries below are STILL on master. The core firing sites and record fields are unchanged;
details are in the summary table.

- **V1** Interact. Firing sites: `net/java/play/use_item_on.rs:43,87`, `use_item.rs:51-60`,
  `swing_arm.rs:41`, `player_action.rs:37`. Record: v0.2 `event.wit:190-196`.
- **V2** Priority. `register_dyn_if` pushes handlers in order (`crates/pumpkin-core/src/plugin/mod.rs:2207-2224`).
  The v0.2 host converts the priority (`context.rs:621-629`) and then ignores it.
- **V3** Place: `block/registry.rs:853`; v0.2 `event.wit:284-291`.
- **V4** Break: `world/mod.rs:6381`; explosions write air directly (`world/explosion.rs:970`); v0.2
  `event.wit:249-256`.
- **V5** Pistons: `piston.rs:139,177`. Block-explode: centre only (`explosion.rs:930`).
  entity-explode now carries the source entity id (`world/mod.rs:4708-4713`, c331e9a 2026-11-14).
- **V6** Not fired. v0.2 has records for all of them (for example `block-multi-place` with
  `placed-blocks` at `event.wit:1544`, `entity-remove` at `:923`), but **a record does not mean the
  event fires**. Nothing in core constructs them.
- **V7** `request_teleport` (`entity/player.rs:5277-5287`) ignores the edited `to`.
  `player-change-world` still applies `new_world`/position/yaw/pitch (`:5138`).
- **V8** `set_respawn_location` only stores a value (`player.rs:4905`). `player-spawn-location`
  fires only in `respawn_player` (`world/mod.rs:4862-4868`).
- **V9** No cheap move event. Polling stays.
- **v0.1 change we don't use:** `player-command-send-event` is now routed to core
  `PlayerCommandPreprocessEvent` with the same fields (7784c3e, 2026-11-24). In v0.2,
  `player-command-send` is the command-*list* event.
- **v0.2 event model:** events are resources with `get()`/`set()` (2b573c1, 2026-11-26). Writes are
  applied only from blocking handlers (UNVERIFIED in detail, `events/mod.rs:91-92,1550-1555`).

### Worlds

Everything in this section is STILL MISSING. The core function `Server::create_world`
(`crates/pumpkin-core/src/server/mod.rs:561`) is nearly unchanged.

**W1 Reload and generator**
- Startup loops only over the vanilla dimensions (`server/mod.rs:479-512`).
- `set-chunk-generator` is in memory only (v0.1 `world.rs:1070`, v0.2 `world.rs:1432`).

**W2 Rejoin and respawn**
- Player data stores only `"Dimension"` (`entity/player.rs:8635`). `load_player_world`
  (`server/mod.rs:740-756`) picks the first world of that dimension.
- Respawn uses the default overworld's `level_info` spawn (`world/mod.rs:4785-4801`), or the
  current world when the dimension matches (`:4872`).

**W3 Dimension key**
- The world keeps the vanilla `Dimension`, so the client sees `minecraft:overworld`
  (UNVERIFIED on the wire).

**W4 Per-world settings**
- `create_world` passes the same `Arc<ArcSwap<LevelData>>`. `World::get/set_game_rule`
  (`world/mod.rs:1113-1122`) and the v0.2 `set-spawn-location` (host `world.rs:722-737`) write that
  shared copy. So the v0.2 per-world signatures `world.get-game-rule`/`set-game-rule`
  (`world.wit:1157-1159`) and `set-spawn-location` (`:997`) are **not** per world.
- **Correction to D9:** weather was already a per-`World` field at the tag (`weather: Mutex<Weather>`,
  tag `world/mod.rs:260`, master `:313`), and v0.1 has `world.set-raining`/`set-thundering`
  (`v0.1/world.wit:853,859`). Interior weather may therefore be isolatable per world today. Re-test
  whether the weather *cycle* or the clients' weather packets leak between worlds (UNVERIFIED).

**W5 `set_player_time`**
- `(time_of_day as u64 + custom_time)` is still an unchecked add (`entity/player.rs:4664`). Keep the
  0..24000 offset.

### Commands

**K1 Suggestion crash**
- (a) FIXED, and it helps v0.1.
- (b) Commit baf84cb (2026-11-28, Michael Frischbutter, "fix(plugin): run wasm command suggestions
  on the server runtime (#4149)"). In both hosts' `commands/executor.rs` (v0.1 `:148`, v0.2 `:145`)
  `tokio::runtime::Handle::current().block_on(...)` became `self.server.runtime.block_on(...)`.
  The console asks for suggestions from its own non-Tokio thread, and there `Handle::current()`
  panicked with "there is no reactor running" and took the server down.
- (d) We can bring back the handlers removed in c6e6ee1: `/jar give <player>` names and jar names.
- (e) Suggestions still use only `values`; `start`/`length` are ignored (unchanged, UNVERIFIED).

**K2 `require`**
- STILL a stub that returns an error, which traps (v0.1 `commands/mod.rs:636-644`, v0.2 `:623-629`).

**K3 Argument types**
- Implemented in both hosts (v0.1 `mod.rs:482-560`): Bool, Float, Double, Integer, Long, String,
  Entities, Entity, Players, GameProfile, BlockPos, Position3d, Position2d, BlockState,
  BlockPredicate, Item, ItemPredicate, Component, Rotation, ResourceLocation/Resource, EntityAnchor,
  Gamemode, Difficulty, Time.
- Still "Unimplemented argument type" (trap): Uuid, ColumnPos, Color, Message, Nbt*, Objective,
  Particle, Team, Dimension, ranges, resource keys and tags, Swizzle.
- Item and BlockState values are still never filled (`pumpkin-wasm-host-common/src/args.rs:71-121`).
  GameProfile values were added in ccece3b (2026-11-28).

**K4 Typed `play_sound`**
- FIXED in both hosts by 6cabc01 (2026-11-28, #4160). The new `from_wit_sound` indexes
  `Sound::slice()` (v0.1 `world.rs:2246`). It traps only on an out-of-range index.
- `play_custom_sound` can stay; the typed enum is now safe.

**K5 Vanilla commands**
- `/data modify … from entity|block` is STILL broken: `data.rs:936-958` is identical to the tag,
  because `then` replaces a child with the same name (`pumpkin-command/src/argument_builder.rs:254`).
  Inferred, not run.
- `execute store` is STILL missing.
- `/forceload` is fixed (see C1).

### Permissions

- **Q1** The namespace check is unchanged (`crates/pumpkin-core/src/plugin/api/context.rs:368`).
  This is by design, not a bug.
- **Q2** Not re-checked (UNVERIFIED unchanged).

### Scheduler / runtime / metadata

**S1 Closure leak**
- The v0.1 SDK `crates/pumpkin-plugin-api/src/scheduler.rs` is byte-identical to the tag, so it still
  leaks.
- The v0.2 SDK fixes it (`crates/pumpkin-plugin-api-v0_2/src/scheduler.rs:67-90, 155-163`,
  032332f): delayed handlers are removed when they run, and `cancel_task` removes the handler.
  Signatures:
  - `schedule_delayed_task(delay, FnOnce(Server) -> Fut)`
  - `schedule_repeating_task(delay, period, Fn(Server) -> Fut)`
- Repeating runs may overlap.

**S2 Freeze and per-tick callbacks**
- Tasks still don't run during `/tick freeze` (`server/mod.rs:1468-1473,1515`).
- `server-tick-start`/`server-tick-end` fire every tick, including while frozen
  (`server/ticker.rs:85-121`). They already existed at the tag.

**S3 Global permit**
- STILL there: `LegacySyncReentry` wraps `Semaphore::new(1)` (`crates/pumpkin-plugin-runtime/src/chain.rs:40`,
  `crates/pumpkin-wasm-host/src/lib.rs:81`).
- v0.2 runs in concurrent store mode, so re-entrant callbacks of the same chain can interleave
  across `.await`, but new root calls still wait for the permit (UNVERIFIED).
- Handlers still run on the tick thread (`plugin/mod.rs:2298-2323`).

**S4 Trap kills the plugin**
- STILL. `guest_call_failure` is set once (`executor.rs:678-682`); there is no restart.

**S5 Dependencies**
- bc4690a (2026-11-29, #3979): a missing dependency now fails only the plugin that needs it.
- `plugin-metadata` is unchanged in v0.1 and v0.2 (`dependencies: list<string>`), so there are no
  soft dependencies. Load order is a topological sort.
- IPC: v0.2 `handle-ipc-message` and `send-ipc-message` are async. The semantics are the same as v0.1.

**S6 Automated player tests**
- **What `gametest.wit` (v0.2 only) declares.** It is a port of Bedrock's `@minecraft/server-gametest`:
  - `register(...)` / `register-async(...)` with a `registration-builder`: batch, max-ticks,
    structure-name, setup-ticks, and so on.
  - A `test` resource with about 60 helpers:
    - asserts: `assert-block-present`, `assert-container-contains`, `assert-entity-present`,
      `assert-item-entity-count-is`, …
    - control: `succeed-when`, `run-after-delay`, `idle`, `until`
    - world actions: `spawn`, `spawn-item`, `set-block-type`, `press-button`, `pull-lever`
  - `spawn-simulated-player(block, name, gamemode) -> simulated-player`. A `simulated-player` can:
    - `move-to-location`, `navigate-to-*`, `look-at-*`, `jump`
    - `interact-with-block`, `use-item-in-slot-on-block`, `interact-with-entity`
    - `break-block`, `attack`
    - `give-item`, `set-item`, `drop-selected-item`
    - `chat`, `disconnect`, `respawn`
    - `as-player` (a normal `player` handle)
  - Plugin callbacks: the `gametest-callbacks` export (`invoke-test`, `invoke-async-test`,
    predicates).
  - **It has no inventory-click / container-slot simulation.**
- **Implementation status: almost entirely stubs.** `crates/pumpkin-wasm-host-v0_2/src/gametest.rs`
  has 148 functions, and 143 return `Err("gametest.… not implemented")`; the rest are resource
  drops. Example: `spawn-simulated-player` at `:1300`. So today it **cannot** simulate joins, moves
  or clicks from a plugin. Re-check on later masters.
- **What exists outside the plugin API:**
  - **Core simulated players.** `Server::spawn_simulated_player(world, name, pos, gamemode)` and a
    persistent variant (`crates/pumpkin-core/src/server/mod.rs:877-900`). They go through the
    normal join path (they appear in the tab list) and are used by built-in Rust test functions
    (`server/builtin_test_functions/simulated_player.rs`, `world_interaction.rs`). There is no
    console command to spawn one, so they are reachable only from Rust inside the server.
  - **`tools/pumpkin-headless-client-bot`** (9b4c00e). A ~400-line headless Java client:
    - `Bot::connect_and_join(addr, name)`, `move_to(pos, on_ground)`, `send_packet<P>` for any
      `pumpkin-protocol` serverbound packet, `next_packet`.
    - It runs its own in-process server, but `connect_and_join` takes any `SocketAddr`.
    - **This is the most practical route to automated player tests for us.** A small bot crate
      (native, not WASM) could join `playtest/` in offline mode, walk into a portal, send
      `SUseItemOn` or `SClickContainer`, and read the server log or our `selftest` output.
      Feasibility UNVERIFIED: it depends on `pumpkin-protocol` as a git dependency at the master
      commit.

### New on master that could simplify our design

All of these are v0.2 only unless marked otherwise.
- **Display-entity helpers.**
  - Resources: `display.wit:58-169` (`block-display-entity`, `item-display-entity`,
    `text-display-entity`, `interaction-entity`).
  - SDK: `TransformationBuilder`, `EntityDisplayExt::as_display`, `DisplayEntityExt::set_scale`
    (`pumpkin-plugin-api-v0_2/src/display.rs`, `src/ext/display.rs`; 032332f).
  - They are real server-side entities with full transformation, interpolation and billboard
    support. A server-side display entity is seen by everyone, so this is **not** a per-viewer
    preview. It would suit the exterior miniature only if we accept server entities instead of
    per-viewer packets.
  - The display WIT is the same in v0.1, so this works in v0.1 today, apart from `set-item` now
    being async.
- **Persistent data holders.** `PersistentDataHolder` (SDK `persistent_data.rs:116`) wraps custom
  data on ItemStack, Entity, BlockEntity, Chunk, World and Player.
  - **Chunk and world custom data already exist in v0.1** (`v0.1/world.wit:691-697`, `:943`). Chunk
    data is saved in the chunk NBT (`pumpkin-world/src/chunk/format/mod.rs:500,732`).
  - Possible use: store a per-chunk "pending deferred actions" flag or a jar footprint marker next to
    the blocks, so it survives without `deferred.json` lookups. Consider this for D12 and the
    integrity sweep.
  - There is no holder for plain blocks without a block entity.
- **Block helpers:** `break-block-naturally`, `get-block-drops`, `set-block-by-name` (`world.wit:947-979`).
- **Tags:** `is-block-in-tag` and `is-item-in-tag` (bed detection could use `minecraft:beds`).
- **Entity:** `entity.raycast` / `ray-trace-block` and `get-target-entity`.
- **Player:** `get-skin`, `set-skin`.
- **`is-valid`** on entities (`world.wit:496`).
- **Tick:** `server-tick-*` events can replace the scheduler-driven tick if desired (both versions).

## A. Does master still load our v0.1 plugin?

**Yes, by reading of the source (UNVERIFIED by running).**
- Version detection is `inspect_plugin` (`crates/pumpkin-wasm-host/src/runtime.rs:272-295`):
  - `0.1.*` → the V0_1 engine, with WASI p2 only (p3 imports are rejected)
  - `0.2.*` → V0_2, only when built with the feature
  - anything else → unsupported
  - There is no deprecation warning.
- The tag's `pumpkin-plugin-api` is built for `wasm32-wasip2` and imports `pumpkin:plugin/*@0.1.0`.
  The `playtest/pumpkin` binary contains exactly those 44 interfaces.

**v0.1 WIT diff tag → master: empty.** No function, record field, enum case or type was added,
changed or removed in `crates/pumpkin-plugin-wit/v0.1/*.wit`. The v0.1 SDK differs only by rustfmt
changes in `crates/pumpkin-plugin-api/src/mobs.rs`.

**Behavior changes for v0.1 plugins** (host `crates/pumpkin-wasm-host-v0_1` and core):

| Change | Commit | Effect on us |
|---|---|---|
| Typed sounds map by index instead of by name | 6cabc01 (2026-11-28) | `play_sound` no longer traps |
| Suggestions run on the server runtime | baf84cb (2026-11-28) | TAB no longer crashes the server |
| `set-block-entity-nbt` replaces a loaded block entity, with an id check (soft `Err`) | 5cba962 (2026-11-28) | deferred NBT restores now work on loaded containers; a wrong id is an `Err`, not silence |
| Packet sends are non-blocking; >64 MB pending disconnects the client | 0dceae3 (2026-11-12) | no tick stall from sends; floods kick |
| `get-nearby-entities` also returns players | — | not used by us |
| Fall distance stored on the base entity (non-living entities too) | — | none |
| Enchantment level 0 removes the enchantment; levels are clamped | — | none |
| `transfer` goes through core `Player::transfer` | — | none |
| Attribute-modifier ids no longer leaked (`Box::leak` removed) | — | none |
| Scoreboard fixed number format consumes its text component | — | none |
| `player-command-send-event` registered on core `PlayerCommandPreprocessEvent` | 7784c3e (2026-11-24) | same fields; not used |
| Packet-received decoding assumes the Play state; bad fields decode as none | — | not used |
| Blocking vs non-blocking registration split (`register_event_blocking`/`_nonblocking`) | — | same semantics |
| chunk-send fires for Java players on the tick path | 07bc317 (2026-11-12) | new usable signal (C3) |
| item-merge fires | a58c63f (2026-11-18) | not needed |
| entity-explode carries the source entity id | c331e9a (2026-11-14) | can tell TNT from creeper |
| Styled custom names; lore styling kept on save | 968a7f6, 2705f7e | real styled jar names |
| `/forceload` really force-loads (tickets, persisted) | 9b4c00e (2026-11-26) | C1 via command |
| A missing dependency fails only the dependent plugin | bc4690a (2026-11-29) | none |
| Mannequin entity implemented (profile from NBT) | 65251f7 (2026-11-15) | E3 via command |

Nothing here can break us, provided the plugin validates NBT and avoids the remaining traps it
already avoids. The one semantic change to watch is P3 (a viewer can now be disconnected by a
packet flood). The new `/forceload`, chunk-send and Mannequin behavior should be re-tested.

## B. What migrating to v0.2 involves

**Toolchain and build:**
- Dependency: `pumpkin-plugin-api-v0_2 = { git = "https://github.com/Pumpkin-MC/Pumpkin", rev = "<master sha>" }`.
  The crate is not on crates.io.
- `.cargo/config.toml` target: `wasm32-wasip3` (`rustup target add wasm32-wasip3`). The
  workspace uses stable Rust; `wasm32-wasip3` is a tier-3 or newer target, so its availability on
  stable for the chosen toolchain is UNVERIFIED (CI does `rustup target add wasm32-wasip3` on the
  stable toolchain).
- The server must be built with `--features plugin-v0_2`. The current `playtest/pumpkin` is not.
- The ABI is declared unfinished, so expect breaking changes between master commits (the event
  model already changed on 2026-11-26).

**Programming model changes:**
- `Plugin::on_load`/`on_unload`/`handle_ipc_message` are `async fn`. `new()` and `metadata()` stay
  synchronous.
- `EventHandler<E>::handle(&self, server, event: EventRef<'_, E>)` is async. Read with
  `event.get()`, write with `event.set(..)`. Nothing is returned.
- `CommandHandler::handle`, the `ChunkGenerator` phases (`generate_biomes/noise/surface/features`)
  and scheduler closures are async.
- Many host calls are `async func` and need `.await`, for example:
  - `world.set-block-state`, `teleport`, `spawn-entity`, `drop-item`
  - item-stack setters (`set-custom-data` on item-stack is async)
  - `inventory.set-item`, `give-item`, `open-gui`, `has-permission`
- The rule changes: from "never hold a lock across a host call" to **"never hold a lock or borrow
  across `.await`"**, because a suspended callback can overlap a re-entrant one. Our `with_state`
  pattern already fits.
- Re-entrancy and the global permit are as before. Traps still kill the plugin.

**Effort, by module.** Every file that touches `pumpkin_plugin_api` changes. That is about 40 of the
~16 k lines in `src/`. `wiaj-core` is unaffected.

| Module | Change |
|---|---|
| `src/lib.rs`, `src/state.rs`, `src/tick/mod.rs` | trait signatures, async `on_load`, scheduler / tick-event driver (mechanical) |
| `src/listener/*` (8 files), `src/carrier.rs`, `src/transfer/*` | every handler becomes async with `EventRef` get/set; awaits on host calls (mechanical, large) |
| `src/commands/*` (9 files) | async handlers; suggestion handlers can return (moderate) |
| `src/interior/{generator,scanner,service,world,content,palette}.rs` | async generator phases, awaited block writes and teleports (moderate) |
| `src/drop.rs` | **rewrite, much smaller** (I1) |
| `src/items.rs`, `src/lore.rs`, `src/recipes.rs` | async item setters; `give-item` (I5); ground-item lore (I4); recipes unchanged (I9) |
| `src/deferred.rs` | optionally force-load + `load-chunk` instead of waiting (C1/C4) |
| `src/listener/attach.rs` | optional cursor gesture (G1) |
| `src/selftest*.rs` | adapt everything (large, mechanical) |
| `src/permissions.rs`, `src/text.rs`, `src/storage.rs` | small |

A realistic estimate:
- Mechanical port to compile and pass the existing selftests: **3–5 focused days.**
- Then replacing workarounds: I1/I2/I5/G1/G4/C7 about 1–2 days, C1-based simplification of D12 about
  2–3 days.
- Recommendation: **do not migrate yet.** v0.2 is off by default and declared unfinished. The
  biggest wins (I1, I2, G1) are convenience only, because our workarounds already work. Revisit when
  `plugin-v0_2` becomes a default feature or a release ships it.

## C. Is there a release?

No.
- `git tag` in the reference repository lists only `0.2.2+26.3-26.60`. Master's workspace version is
  `0.2.2+26.3-26.63` (`Cargo.toml:123`).
- All changes above exist only on master (nightly builds), and v0.2 additionally needs a non-default
  build feature.
- Not checked: GitHub releases or nightly artifacts outside the git tags. No network lookup was made.

## Prioritized checklist: when we move the server to master

While we stay on v0.1 (server on master, no plugin migration):
1. [ ] **K1** Re-add the command suggestion handlers removed in c6e6ee1, and test TAB from a client
   and from the console. Update the SKILL.md warning.
2. [ ] **C8** Re-run the plan-04 deferred NBT and InsertItem restore tests on loaded containers.
   Handle the new soft `Err` (block entity id mismatch) by logging, not retrying forever. Keep the
   NBT validation (malformed NBT still traps).
3. [ ] **P3** Check that preview packet budgets keep every viewer far below 64 MB pending. Add a
   per-viewer cap if needed.
4. [ ] **I7** Switch the jar name and lore to styled components and verify on a client. Update the
   skill (`items-gui-commands-permissions.md:481-482`).
5. [ ] **E3** Probe `data merge entity <mannequin> {profile:{…}}` on a plugin-spawned mannequin. If
   the client shows the skin, drop the planned index-17 packet path.
6. [ ] **C1** Probe `execute at <anchor> run forceload add/remove` in the interior world: does it load
   the chunk, and do writes persist? If yes, use it to shorten D12 waits for jars nobody is near.
   Always remove the tickets.
7. [ ] **C3** Optionally register a **non-blocking** `ChunkSendEvent` to drive D12 probing and preview
   resends.
8. [ ] **W4** Re-test per-world weather with `world.set_raining(false)` on the interior world only
   (D9 may be partly wrong).
9. [ ] **K4** Optional: typed sounds are now safe.
10. [ ] Update `.agents/skills/pumpkin-plugin-dev` facts that changed:
    - the suggestion crash
    - `play_sound`
    - `set_block_entity_nbt`
    - `/forceload` no longer a no-op
    - chunk-send now fires
    - styled names
    - item-merge
    - entity-explode id
    - non-blocking sends
    - dependency failure is no longer global
11. [ ] Consider an external test bot based on `tools/pumpkin-headless-client-bot` (S6) for join,
    walk-through and click scenarios.

After migrating to v0.2 (only once `plugin-v0_2` is default or released):

12. [ ] **I1** Replace the bat death-drop with `world.drop_item` / `drop_stack`.
13. [ ] **I2 + G5** Read item entities directly (`get-item-stack`, `get-entities-in-box`) for portal
    item transfer and jar sightings. Remove the helper-mob pickup and the oracle.
14. [ ] **G1** Restore the Java cursor gesture with `set-cursor-item` (test the cancel/resync order).
15. [ ] **I5** Use `give-item` for `/jar give` and `/jar create`.
16. [ ] **C1/C4** Force-load plus `load-chunk` for deferred actions and live combine/detach edits.
17. [ ] **C7** Read the world height (`get-max-y`) instead of assuming 320.
18. [ ] **G4** Close the `/jar back` menu programmatically.
19. [ ] **P1** Evaluate packet-only mirrors with `send-raw-packet` (teleport, attributes, equipment,
    bundles) instead of real NPC entities.
20. [ ] **I4** Refresh lore of jar item entities.
21. [ ] **S1** Drop the "one repeating task only" rule (no closure leak in the v0.2 SDK); keep the
    budgets.
22. [ ] **S6** Re-check `gametest.wit`; it becomes valuable once the host stubs are implemented.

Still blocked upstream:
- I3 item events with stacks
- I9/I10 recipe components, unregister and `/reload`
- G2/G3 click write-back and GUI identity
- G6 anvil
- C6 bulk blocks
- C9–C11 traps
- E1 cross-world entity move
- E2 entity NBT
- E4 natural spawn events
- E6 visibility
- P1 serializer arms
- P2 typed metadata
- V1–V9 event data and firing
- W1–W5 custom worlds and `level_info`
- K2/K3/K5 `require`, argument types, `/data` and `execute store`
- S2–S4 runtime model
