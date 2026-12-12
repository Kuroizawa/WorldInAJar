# Plan 16: move to plugin API v0.2 (Pumpkin 0.3.0, Minecraft 26.4)

## Why

Upstream removed plugin API v0.1 (`78a398a`, 2026-12-10), ported the server to Minecraft 26.4
(`206526e`) and released `0.3.0+26.4-26.70` (2026-12-12). The marketplace no longer accepts v0.1
plugins. The plugin as released (1.2.0) is compiled against tag `0.2.2+26.3-26.60` (v0.1) and will
not load on a current server. This plan supersedes the earlier decision to stay on v0.1.

Target: API crate `pumpkin-plugin-api` at tag `0.3.0+26.4-26.70`, server binary of that release.
Result: World in a Jar **1.3.0**, same features, same data, same commands.

## What is known before starting (verify each, do not trust)

- v0.1 is gone from the tree; `pumpkin-plugin-api-v0_2` was renamed `pumpkin-plugin-api`, the WIT
  lives in `crates/pumpkin-plugin-wit/v0.2/`.
- The API is **async**: `Plugin::on_load`, `on_unload`, `handle_ipc_message` are `async fn`, and so
  are the event, command, suggestion and task entry points (`wit-bindgen` with the `async` feature).
- `417e282` removed the WASI 0.2 host bindings. Find out what that means for the build target
  (`wasm32-wasip2` today), for `std::fs`, time and random inside the plugin.
- The server has a "native-wit" loader besides the Wasm one (`ada412f`). We stay a Wasm component.
- v0.2 has modules v0.1 did not have: `display`, `persistent_data`, `forms`, `inventory`,
  `java-dialogs`, `block-entity`, `boss-bar`, more events (protection events, `39f5c38`), entity
  body yaw (`87a544a`, after the tag).
- This plugin has about 16 000 lines of glue in `src/` and uses, by number of imports: `world`,
  `events`, `common`, `command(s)`, `player`, `data_components`, `block_entity`, `text`,
  `java_packets`, `uuid`, `item_stack`, `worldgen`, `scheduler`, `recipe`, `permission`, `gui`.
- The bot (`tools/wiaj-bot`) takes its packet codecs from the `pumpkin_protocol` crate of the
  pinned source, so it has to move to the 26.4 protocol with the same change.

## Rules

- `AGENTS.md` and both skills apply. Exception: work on a new branch `api-v0.2` and **commit after
  every phase** (message ends with `Co-Authored-By: Claude Fable 5.2 <noreply@anthropic.com>`).
  Never push.
- Never write under `/tmp`. Scratch: `~/.cache/wiaj-scratch/api-v0.2/` or `target/`.
- Always `--release`; never `cargo clean`.
- `playtest/` belongs to the owner's running server: do not touch it or its process. Use `run/`.
  Never kill a process by name. The `pumpkin` binary starts a server whatever flag it gets.
- No feature is dropped. If v0.2 cannot do something v0.1 could, find the workaround; "not
  possible" needs proof from the source (file and line) and goes into the report, not silently
  into the code.
- Prefer a native API call over `execute_command`.
- Nothing personal in committed files (no user names, no home paths: write `~`).
- The third-party integration plugins (voice chat, Distant Horizons support) are not ported by
  this plan. Their hooks must keep compiling and must stay soft (absent plugin = one INFO line,
  no error).

## Phase 0: references and inventory (no plugin code changes)

1. Add the new source as `.reference/pumpkin-0.3` (a checkout of tag `0.3.0+26.4-26.70`; the old
   two references stay, the docs cite them). Get the release server binary into `run/` next to
   the old one, without replacing `run/pumpkin` until phase 2 boots.
2. Write `docs/port/research/api-v0.2-migration.md`:
   - every host function, type, event and packet this plugin uses today (grep `src/`), each with
     its v0.2 counterpart: same / renamed / signature changed / async now / gone / replaced by
     something better. File and line in the new source for every row.
   - build facts: target triple, toolchain, `register_plugin!` form, how permissions are declared,
     how the data folder and filesystem are reached, what happens to blocking code in an async
     handler, whether handlers can run concurrently and what that means for the plugin's global
     state (`Mutex` use, re-entrancy: a host call inside a handler that fires another handler).
   - protocol 26.3 → 26.4 differences that touch what the plugin sends itself (`java_packets`:
     block displays and the miniature preview, entity metadata indexes, item components, the
     knowledge-book stand-in, particle and sound ids) and what the bot decodes.
   - data: do block state ids, item ids, entity type ids or the chunk format change between 26.3
     and 26.4? The plugin stores interiors (WJS2/WJM2) and a void world on disk. State exactly
     what an existing 1.2.0 installation needs so that no jar loses content.
   - the list of v0.1 workarounds in this plugin (search `docs/port/PARITY.md`, the plans and the
     code comments for "v0.1", "cannot", "workaround", "host does not"), each with: can v0.2 do it
     natively now, how much work, risk.
3. Update `.agents/skills/pumpkin-plugin-dev/SKILL.md` to v0.2 (it is the API reference every
   later task reads). Mark what was verified by compiling.

Commit: research + skill.

## Phase 1: compile on v0.2

- `Cargo.toml` to the new tag, toolchain and target as found. `crates/wiaj-core` stays free of
  Pumpkin types and should need no change; if it does, say why.
- Port `src/` module by module in dependency order (state and util first, then world/blocks,
  packets and preview, events, commands, GUI, recipes, scheduler/tick, integrations, selftest).
  Keep the structure; this is a port, not a rewrite. Where a signature turned async, decide per
  call path whether state locks may be held across an `.await` (they must not).
- `scripts/dev.sh test` (553 unit tests) and `scripts/dev.sh build` pass, no new warnings.

Commit.

## Phase 2: boot, selftest, old data

- `scripts/dev.sh` and `scripts/playtest.sh` point at the new target path and binary name.
- `SMOKE_COMMANDS=$'jar selftest' scripts/dev.sh smoke` : 85/85 as before. A selftest that cannot
  pass for an API reason is a finding to solve, not to delete.
- Old data: copy the jars of a 1.2.0 data folder (take a copy of `playtest/plugins/data/WorldInAJar`
  and its interior world from the backup at `~/.cache/wiaj-scratch/playtest-backup-pre-showcase-1207-2017`
  or copy, never move, from `playtest/`) into `run/`, boot, and check that every jar loads, the
  interiors are intact block for block (compare a sample with the stored structure data) and the
  miniature of a jar is built from the same blocks.

Commit.

## Phase 3: the bot and the scenarios

- `tools/wiaj-bot` to the 26.4 protocol (its `pumpkin_protocol` dependency moves with the tag;
  fix what breaks, check the login/configuration sequence and every packet the scenarios assert).
- `scripts/bot-test.sh`: all scenarios. Scenarios that need the third-party plugins (`# plugins:`
  with a path that no longer loads on the new server) are skipped by the existing rule; list them.
- Flaky is not passed: a scenario that fails once is run three times and explained.

Commit.

## Phase 4: replace every workaround v0.2 can do natively

Not optional polish (owner decision, 2026-12-12). Wherever v0.2 offers the native way to do what the
plugin does through a workaround, the workaround is replaced.

- The phase 0 list is made complete first: `UPSTREAM` markers and other code comments,
  `docs/port/PARITY.md`, the earlier plans, every `execute_command` use, polling in place of events,
  stand-in items, and packet tricks in place of host calls.
- A workaround stays only when the new source (file and line) shows v0.2 still cannot do it, or
  when the native route fails a scenario that was run. "It works as it is" is not a reason to keep
  one.
- Every replacement gets its edge-case matrix (written before the code), its scenario, and its own
  commit, so one can be reverted alone.
- No feature dropped, no behaviour or data lost. A replacement that cannot be proven with the bot is
  reported as "needs a real client" instead of being shipped blind.
- Expected candidates (verify): the knowledge-book stand-in for the crafting result, position
  polling instead of move events, window handling, the barrel-scatter item drop, the deferred queue
  in place of chunk loading, anything that used `execute_command`.

## Phase 5: docs and version

- Version 1.3.0 in `Cargo.toml` files; `README.md` requirements (Pumpkin 0.3.0 or later, Minecraft
  26.4), `CHANGELOG`/release notes text in the report, `docs/port/PARITY.md` decisions,
  `docs/BOT_TESTING.md`, `AGENTS.md` (reference paths, commands).
- State the upgrade path for server owners in the README: which Pumpkin version, what happens to
  existing jars, whether a 1.2.0 → 1.3.0 step needs anything.

Commit.

## Phase 4 edge-case matrices (written before each replacement)

### I1 / D7: drop an item stack (`src/drop.rs`)

Old route: a temporary barrel in a free loaded air block, the stack moved into it, the barrel
replaced so the host scatters it; exact drops then search and teleport the new entities.
Native route: `world.drop-item` (exact, zero velocity) and `world.drop-item-naturally` (random
offset 0.25..0.75 inside the block) (`world.wit:1117-1120`, host `pumpkin-wasm-host/src/world.rs:2032-2089`),
which are Java's `dropItem` / `dropItemNaturally`.

| Case | Decision |
|---|---|
| World not loaded | `Failed`, stack not built; callers fall back (give or deferred `DropItem`), as before. |
| Chunk not loaded | `Failed` before the stack is built (`world.is-chunk-loaded`, C2), as before: the host would spawn into an unloaded chunk. |
| Non-finite or out-of-range position | `Failed`, as before. |
| Empty / air stack | `Failed("empty stack")`, no host call (a barrel refused it before). |
| Another plugin cancels the `EntitySpawnEvent` | The host returns the entity anyway. A copy (`item-stack.clone`) is taken first; when `world.get-entity-by-id` does not find the entity the drop is `Failed` and the copy goes to the fallback: never lost (the barrel lost it silently). |
| Stack over 10 items | One entity (the scatter split it into several). Java does the same as the new route. |
| Exact drop with velocity (portal transfer) | `drop-item` then `entity.set-velocity`, the same call 1.2.0 made after its teleport. |
| Natural drop position | The callers keep passing what 1.2.0 passed (the jar block or the portal-side block). The plugin hands the host the corner of the block that contains the point (`floor`), and the host adds Java's 0.25..0.75 offset, so the item lands inside that block as in 1.2.0. Java's portal-side drop starts at the block centre, half a block further; 1.2.0 already used the block, so nothing changes for players. |
| Copy for tracking (Plan 08 A4) | `entity.get-item-stack` of the new entity (one entity, always). |
| Jar location index (Plan 07 C1) | note the entity's uuid as before. |
| Re-entry | `drop-item` fires `EntitySpawnEvent`; the plugin has no handler for it and holds no lock across the await. |
| Barrel bookkeeping (`barrel_state`, relocation radius) | Removed with the barrel. `in_flight` stays: the selftest's scratch barrel (`selftest_back.rs`) still uses it so that the listeners skip its block events. |

Scenarios: `jar_lifecycle` (break drops the jar), `jar_combine` (detach drops a part),
`jar_portal` (portal side drop), `items_portal` (exact drop with velocity through a portal),
selftests `drop_stack_creates_item` / `drop_into_unloaded`.

### C7: the build height of a world (`src/listener/mod.rs`)

Old route: `world_max_y(name)` assumed 320 for every world, 256 for the nether and the end, and the
height the interior generator saw in its `ChunkBuffer` for the interior world.
Native route: `world.get-max-y` (`world.wit:1087`; host `world.rs:1139-1142`: `min_y +
dimension.height`, exclusive, the same convention as before).

| Case | Decision |
|---|---|
| Vanilla overworld, nether, end | Same values as the assumption (320, 256, 256): no change. |
| A world with another height (custom dimension, a plugin's world) | Now the real height; the assumption refused or allowed placements wrongly there. |
| Placement / attachment / drop checks (`place.rs`, `attach.rs`, `drop.rs`) | They hold the `World` already: `world.get-max-y()`. |
| Combined-jar height limit (`attach.rs`, interior world) | The interior `World` when it is loaded; else the generator's observed value, as before (the interior world exists whenever a jar is placed). |
| Interior content generation (`content.rs`, generator context, no `World` handle) | Keeps the value read from its `ChunkBuffer`: that is a native read already, not an assumption. |
| Lower bound | Unchanged (`get-min-y`). |

Scenarios: `place_refused` (placement at the build limit), `jar_combine` / `jar_combine_shell`
(combination height), `selftest` (85 checks).

### C2: "is this chunk loaded" (37 sites)

Old route: `world.get-chunk(x, z).is-some()`, which creates and drops a chunk resource per probe.
Native route: `world.is-chunk-loaded(x, z)` (`world.wit:939`, host `world.rs:739-748` →
`level.rs:1042` `loaded_chunks.contains_key`). `get-chunk` reads the same map
(`world.rs:824-844`), so the answers are the same at the same moment.

| Case | Decision |
|---|---|
| Probe only (`is_some` / `is_none`) | `is_chunk_loaded` / `!is_chunk_loaded`; no resource is created. |
| The chunk handle is used afterwards (`materialize.rs` fast shell writes) | Keeps `get-chunk`: it needs the handle. |
| `carrier.rs` probe with `?` | `if !is_chunk_loaded { return None }`. |
| A chunk unloading between the probe and the use | Same race as before: every later call already tolerates a missing chunk. |

Scenarios: the full suite (the probe sits on the deferred queue, previews, transfers, scanner).

### G4: closing the `/jar back` menu (`src/back.rs`)

Old route (1.2.0): the plugin could not close a menu, so after a recall it opened the menu again
(the recalled jar now `Loose as an item`), and an emptied list showed an info item
("Close this menu"). Java closes the menu on a jar click and then recalls (spec02 §5.6 step 6).
Native route: `player.close-inventory` / `has-open-inventory` (`player.wit:1046-1050`; host
`player.rs:3737-3746` → `close_handled_screen`, which sends the close packet and fires
`InventoryCloseEvent`, `player.rs:7164-7221`).

| Case | Decision |
|---|---|
| Jar entry clicked | The queued job (one tick later, as before) closes the menu, then recalls: Java's order. The menu is not opened again. **Deviation from 1.2.0, back to Java.** |
| Recall refused (gone, not last holder, not ready, inventory full) | The menu is closed as well and the refusal is sent (Java closes before validating). |
| The player closed the menu between click and job, or another window replaced it | Our close handler has already forgotten the menu: nothing is closed (another plugin's window stays), the recall still runs, as in 1.2.0. |
| The close fires `InventoryCloseEvent` inside our call | Our handler runs nested and only takes the state lock synchronously; no lock is held across the `await`. The entry is also removed after the call, in case the host skipped the event. |
| Page buttons | Unchanged: the other page is opened. |
| Every jar recalled elsewhere while the menu was open, then a page click | Close and `No jars remember you as their last holder.` (what `/jar back` says with nothing to show), instead of the 1.2.0 info item. |
| Esc | Unchanged. |

Scenarios: `jar_back` (recall of a placed jar closes the menu; reopen with `/jar back` for the second
recall), `jar_back_pages` (recall from page 3 closes the menu; the full-inventory refusal closes it
too).

### V4: the world of a block break (`src/listener/break_.rs`)

Old route: the event had no world. A player's break used the player's world; a break without a
player (`/setblock … destroy`, `/fill … destroy`, buckets, ravagers, sheep eating grass) was
cancelled whenever **any** world had a jar block at those coordinates.
Native route: `block-break-event.target-world` (`event.wit:251`; set from `World::break_block`'s
own world, `world/mod.rs:6715`).

| Case | Decision |
|---|---|
| Player break | The event's world. For a player it is the player's world, as before. |
| Non-player break of a jar block in that world | Cancelled and the jar's integrity job queued, as before. |
| Non-player break at a jar's coordinates in another world | No longer cancelled (1.2.0 cancelled it: a wrong refusal in an unrelated world). |
| Non-player break of an interior barrier shell block | Unchanged (not cancelled by us; the barrier itself is unbreakable). |
| Preview notification | Still sent for player breaks only, as before. A non-player change reaches the miniature through the block refresh. |
| `/setblock … destroy` places its block even when the break is cancelled (`setblock.rs:52-68`) | Same as 1.2.0: the integrity job puts the glass back. |

Scenario `break_world`: a jar in the nether. In the overworld at the same coordinates,
`/setblock … destroy` breaks normally (no "non-player break of jar block"). In the nether the same
command on the jar's glass is cancelled, and the glass returns.

### V1 / V10: the clicked face and hand of an interact event (`src/listener/interact.rs`)

Old route: the event had neither face nor hand. The plugin ray-traced from the eyes to find the
face (falling back to the eye direction) and handled every event of a tick once (1-4 events per
click).
Native route: `player-interact-event.clicked-face` and `hand` (`event.wit:190-198`). The face
comes from the client's packet (`use_item_on.rs:30-50`), or from the host's own ray trace for
`use_item` (`use_item.rs:40-70`).

| Case | Decision |
|---|---|
| Face | `clicked-face`: what the client clicked, Java's `getBlockFace`. The ray trace and eye fallback are removed. |
| Hand | Only a main-hand event decides (Java: `hand == HAND`, spec03 §A.6, §A.7, §A.19). |
| Off-hand event in the same tick as a main-hand decision | Repeats that decision (cancels when it cancelled), as 1.2.0 did. Otherwise the off-hand item could be used on a jar click that was already handled. Java leaves the off-hand event alone. Kept for safety; it changes nothing a player sees. |
| Off-hand event without a main-hand decision in that tick | Left alone (Java). |
| A second main-hand event in the same tick (`use_item_on` then `use_item`) | The per-tick dedupe stays: `use_item` fires again with the host's ray-traced face. |
| `clicked-face` missing on a right-click-block event | Not produced by any fire site (`use_item_on.rs`, `use_item.rs`); the event is left alone. |
| Bed inside a jar (§A.19) | Main hand only, like the rest. |

Scenarios: every click scenario (`jar_lifecycle`, `jar_portal`, `jar_combine*`, `place_refused`,
`build_limit`, `slot_insert`, `spectate_*`, `items_*`), plus a check that an off-hand click does not
decide.

### I4: occupant lore of jar items on the ground (`src/lore.rs`)

Old route: none. The plugin could not read or write an item entity's stack, so the lore of a jar
lying on the ground kept the occupants it had when it was dropped, until someone picked it up.
Java rewrites every dropped jar item in every loaded world on each refresh (spec01 §14.2 step 4).
Native route: `entity.get-item-stack` / `set-item-stack` (`world.wit:561-563`; the host replaces the
stack and re-sends the entity data, `entity.rs:960`), `world.get-entity-by-uuid` and
`get-entities-in-box` (`world.wit:1135-1138`).

| Case | Decision |
|---|---|
| Which item entities | A jar item exists once (older copies are stale and purged), so its ground copy is the item entity of its last sighting in the location index (`Holder::ItemEntity`). Every live jar is covered, as in Java, without walking every entity of every world. |
| Entity uuid known (plugin drops, portal transfers) | `get-entity-by-uuid`. |
| Uuid unknown (a player threw it with Q: item events carry no entity, I3) | The item entities in a box of ±4 blocks around the last position; the first whose stack is this (fresh) jar. |
| Moved further, picked up, merged, despawned | Not found: nothing is written. A pickup rebuilds the lore, as before. |
| Chunk unloaded / world missing | Skipped (no load). |
| Stale copy on the ground | `classify` is not `Fresh(id)`: not written (stale copies are purged elsewhere). |
| Cost | Once per refresh batch (at most one per jar every 20 ticks), one lookup per jar of the batch whose last sighting is the ground. |
| Lore unchanged | `update_occupants` returns false: no write. |

Scenario `ground_lore` (two bots): B inside, A breaks and drops the jar. On the ground its lore says
`Players inside (1)`; B quits and the ground item says `Players inside: None`.

### I5: giving a jar (`src/items.rs` `give`, `src/drop.rs` `give_or_defer`)

Old route: read slots `0..36` one by one, put the item into the first empty one, "inventory full"
when none. Native route: `player-inventory.give-item(item, drop-leftover = false)`
(`inventory.wit:102-106`, host `inventory.rs:966-1031`), which returns what did not fit.

| Case | Decision |
|---|---|
| Slot order | The host merges into equal stacks only for stack sizes above 1 (`max_per_slot > 1`), then fills the first empty slot of `0..36`. A jar has a stack size of 1, so it lands where the old scan put it: the first empty slot, hotbar first, not the selected slot. |
| Inventory full | The stack comes back: `/jar create` and `/jar give` answer "Your inventory is full." (Java R9) and nothing changes; `give_or_defer` drops or queues the returned stack. |
| Sync | The host syncs each changed slot (`sync_hand_slot`), as `set-inventory-item` did. |
| Armor, off hand | Not storage, never filled (as before). |
| Built item when full | `/jar create` and `/jar give` build a blank jar (no id, no state), so building one that does not fit is harmless; `give_or_defer` keeps using the returned stack. |
| Drop leftover | Not used: Java refuses instead of dropping. |

Scenario `give_full`: first empty slot with another slot selected; an occupied hotbar slot is
skipped; 36 full stacks refuse both commands; one free main slot takes the jar.

### I11: which jars a player holds (`src/carrier.rs` `scan_player`): kept

`count-matching` / `contains-at-least` / `first-matching` need the exact stack, components
included (`inventory.wit:80-91`, host `inventory.rs:687-706`): they answer "how many of this
jar", but the scan has to find out *which* jars a player holds. `all-slots-by-id` filters by item
id only (`inventory.rs:314-329`): narrowing the scan to glass slots would miss jar data on another
item (reachable with commands) that the scan sees and purges today. No feature may be lost, so the
scan keeps reading every slot. Kept with proof.

### I2: item entities through portals, and recalling a dropped jar (`src/transfer/items.rs`, `src/recall.rs`)

Old route: the plugin could not read an item entity's stack, so it moved only items whose stack it
knew for certain (player drops it watched, its own drops) and gave up on any pickup, merge, hopper
or age above 600 ticks. Java moves **every** item entity (`tickItems`, spec03 §B.5). Native route:
`entity.get-item-stack` (`entity.wit`, host `entity.rs:849-863`) and `world.get-entities-in-box`
(`world.wit:1138`, host `world.rs:1280-1306`). The move stays a re-creation: `entity.teleport`
refuses non-players across worlds (host `entity.rs:905-909`, E1 kept).

| Case | Decision |
|---|---|
| Which items | Every item entity in Java's scan box of a watched door (exterior: `exterior_scan_box`; interior: the door box expanded by 0.75): thrown, dispensed, mob and block drops, summoned. |
| Which doors | Exterior doors within 128 blocks of an online player in that world; the interior door of the jar a player stands in. Items only move in chunks players keep loaded. With no player near a portal: zero host calls. |
| Approach test | Java's `approachesExteriorDoor` / `approachesInteriorDoor`, previous position of the last tick or `position − velocity` (as before). Every tick, as Java. |
| Exact count | Remove the entity, confirm `is-dead`, **then** read the stack. Pickups (`item.rs:826-835`), merges (`:330-361`) and hoppers (`:189-197`) all check the removed flag under the stack lock, so the stack read after the removal is final: never a duplicate, never a loss. Emptied meanwhile: nothing is delivered. |
| Removal does not take | `is-dead` false: transfer aborted, nothing delivered (as before). |
| Jar items, cycles | The stack is peeked first; a jar may not enter itself or a jar it contains (unchanged), the refused item gets the 5-tick cooldown so it is not re-examined every tick. |
| Hoppers at the door | Attached hoppers take what they can first (B.9, unchanged). A hopper or hopper minecart near an item no longer blocks the transfer (that rule only protected the old count). |
| Arrival | The new entity gets the 5-tick cooldown (`markTransferred`), velocity clamped so it does not point back (unchanged). |
| Arrival in an unloaded chunk | Persisted `DropItem`, now with the exact position and the arrival velocity (a new optional field; an entry without it, also every entry written by 1.2.0, drops naturally as before). Dropped naturally, the stack could drift back through the door it came through, which the scan of every item would now notice; `items_portal` caught exactly that. The entity gets the cooldown when it appears. |
| Pickup delay, age, thrower | Not carried (a new entity), as before. |
| Recall of a dropped jar whose entity is unknown | A Q-drop records only the position (item events carry no entity, I3). The recall now searches ±4 blocks around it for item entities whose stack is a copy of the jar and removes them. Chunk not loaded: the epoch bump makes the copy stale, deleted on sight (as before). |

Scenarios: `items_any` (summoned items: a resting one stays, a moving one enters with exactly 5, one
moving out of the jar leaves with exactly 7; the old code moved none), `recall_dropped` (a Q-dropped
jar is removed from the ground by the recall). `items_portal`, `items_named`, `items_hopper`,
`items_carried`, `items_styled`, `jar_back` must stay green.

### E7 / E8: an entity by id or uuid, the entities in a box (`src/carrier.rs`, `src/recall.rs`, `src/preview/mirrors.rs`)

Old route: no lookup by id or uuid and no box query: walk `world.get-entities()` (every entity
of the world, two host calls per entity), or `get-nearby-entities` around the player nearest to
the box (none near: nothing, or the whole world list). Native route: `world.get-entity-by-id`,
`get-entity-by-uuid` (`world.wit:1132-1135`, host `world.rs:1248-1278`), `get-entities-in-box`
(`world.wit:1138`, host `world.rs:1280-1306`).

| Case | Decision |
|---|---|
| Dropped jar position (carrier), recall of a dropped jar with a known uuid | `get-entity-by-uuid`; the item type is still checked before a removal. |
| A uuid that is a player | The host answers players first (`world.rs:1268`): the item type check refuses it. |
| Mirror handles (move, props, removal, sleepers, startup cleanup) | `get-entity-by-id` per mirror: exact, independent of where players stand. The whole-world fallback for "the anchored query missed a fresh spawn" is gone: the id lookup does not lag. |
| Entity id range | Ids are `i32` in the host; an id that does not fit is "not found". |
| Mirror sources (`entity_sources`) and deferred mirror removal | One `get-entities-in-box` over the region: the outside of a jar is searched even when no player stands near it (before: nothing), only loaded chunks hold entities. The callers keep their own position filter (the host tests bounding boxes). |
| Orphan sweep around players | Kept (`get-nearby-entities` around each player is what it means: tagged entities near players). |
| Selftest cleanup | Kept: it removes every tagged test entity of the world. |
| Cost | Fewer calls: one per looked-up entity instead of two per entity of the world. |

Scenarios: `mirrors_mobs`, `mobs_portal`, `mobs_gear`, `preview_*`, `jar_back`, `recall_dropped`,
`items_carried`, and the mirror selftests must stay green.

### G1: the cursor (`src/transfer/slot.rs`, `src/lore.rs`)

Old route: the cursor could not be written, so a carried jar took a stack through a gesture of
its own: hover the jar, press a hotbar number key or `F`. Java (spec03 §A.26 step 4, §B.4): a
click on a carried jar with a stack on the cursor sends the whole cursor stack into the jar, and
the lore refresh rewrites a jar on the cursor (spec01 §14.2 step 3). Native route:
`player-inventory.get-cursor-item` / `set-cursor-item` (`inventory.wit:108-112`, host
`inventory.rs:753-790`, `1033-1047`).

| Case | Decision |
|---|---|
| Which clicks | Every click type but the number keys, in any window (own inventory, chest, ...), on a known carried jar with a portal, while the cursor holds a stack (Java: "regardless of click type"). Shift-right in the own inventory stays the inspect gesture (Java checks it first). |
| Cursor read | From the host (`get-cursor-item`), not the event copy. |
| Order (R9) | Insert into the jar (hoppers, drop inside, or the persisted queue) first, then clear the cursor, inside the same blocking handler; the cancel then runs `sync_state` (`screen_handler.rs:822-824`, `469-504`), which resends the window from the host's state, now with the empty cursor. No snapshot is restored. |
| Same jar or a jar it contains | Refused, vanilla click (unchanged rule). |
| Interior not ready | Vanilla click (Java: `ensureBuilt` fails, the click proceeds). |
| The clicked stack | The event's copy; own inventory without one ("window out of sync" path): the slot itself. |
| Other handlers before this one | Found by `cursor_insert`: a blocking handler that writes the event back clears `clicked-item` and `cursor` for every later handler. The host's `from_wasm_event` sets both to `None` (`events/player.rs:247-258`), and blocking handlers run in registration order (`plugin/mod.rs:2287-2296`). The plugin's three blocking click handlers (back menu, workstation guard, this one) now write back only when they newly cancel, the only field they change. 1.2.0 always wrote back, so the click-tracking hints (container sightings for the recall) never saw a jar either. Another plugin's blocking handler can still clear them: then the cursor gesture falls back to the slot read in the own inventory and to a vanilla click elsewhere. |
| Drag | The client never adds an occupied slot of another item to a drag, so a drag does not reach a jar slot. |
| Number key / `F` (1.2.0 gesture) | Kept: players learned it, and no feature may be lost. Java would swap there. |
| Lore of a jar on the cursor | Rewritten by the refresh batch, as in Java. A stale copy on the cursor is left alone (the slot scans purge it once it is put down). |
| Lore of the open container's top inventory | Still not covered: v0.2 has no handle on the open window's inventory (no such function in `player.wit`). |

Scenario `cursor_insert`: cobblestone on the cursor, left click on the jar in the own inventory;
stone on the cursor, right click on the jar in a chest window; the cursor is empty on the server
afterwards (a click on an empty slot puts nothing down); both stacks arrive inside exactly once.
`slot_insert` (number keys) must stay green. The lore of a jar on the cursor cannot be read back by
the bot (it does not keep the cursor): needs a real client.

### V5: explosions and pistons (`src/listener/protect.rs`)

Old route: the events had neither a block list nor a world. A piston was tested along its push
line (13 blocks) against the jar blocks of every world and cancelled on a hit; an explosion
scheduled a repair of the jars within 16 blocks, so the glass broke and was set back a tick later.
Java (spec03 §A.35): remove the jar blocks from the explosion's block list (the explosion goes
on), cancel a piston whose moved blocks include a jar block. Native route:
`entity-explode-event` / `block-explode-event` `affected-blocks` + `target-world`, and
`block-piston-extend-event` / `-retract-event` `blocks` + `target-world` (`event.wit:581-588`,
`1445-1474`). The host destroys exactly the list the plugins leave
(`pumpkin-core/src/world/explosion.rs:909-964`) and fills the piston list with the moved and the
broken blocks of its preview (`piston.rs`).

| Case | Decision |
|---|---|
| Explosion with a source (TNT entity, creeper) / without (bed, respawn anchor) | `EntityExplodeEvent` / `BlockExplodeEvent`: both handled (Java registers both); 1.2.0 only saw the first. |
| Jar block in the list | Removed (blocking handler, `Highest`). Other blocks stay; the explosion is not cancelled. |
| Same coordinates in another world | Not a jar block there: stays in the list (world from `target-world`). |
| Piston moves or breaks a jar block (push, pull, sticky, slime chains) | Cancelled; the host's list includes chained and broken blocks, which the 13-block line missed and over-reached (other worlds, blocks the piston could not move). |
| No placed jar at all | No lookup (one check). |
| Repair after an explosion | No longer needed and gone (`Job::IntegrityNear`); the periodic integrity sweep stays for every other way glass can change. |

Scenario `protect_blast`: a piston that would push the jar is cancelled, the same piston without a jar
pushes; a TNT explosion next to the jar destroys a plain glass block beside it but not the jar, and
nothing is repaired afterwards.

### C1 / C4: deferred actions in unloaded chunks (`src/deferred.rs`)

Old route (D12): an action for an unloaded chunk waited in `deferred.json` until the chunk was
seen loaded within a player's view distance. Java loads the chunk on demand (Bukkit `getChunkAt`)
and acts at once. Native route: `world.set-chunk-force-loaded` (`world.wit:932`, host
`world.rs:761-789`, the `/forceload` ticket at FULL level, `chunk_loading.rs:179-192`), and
`world.is-chunk-generated` (`world.wit:915`, host `world.rs:1863-1876`). Not used: `load-chunk` /
`get-chunk-at-async`. They put the chunk into `loaded_chunks` without a ticket and return a weak
handle (`world.rs:1878-1905`, `level.rs:762-777`); the force ticket loads the chunk through the
chunk system, which publishes it to the same map (`schedule.rs:101`) and unloads it after the
ticket is gone.

What a force ticket does **not** load: the chunk's saved entities. They become live only for a
player's view (`world/mod.rs:5330-5338` `spawn_world_entity_chunks`, player-driven). A spawned
entity is merged into the saved records on unload, keeping the others (`world/mod.rs:919-962`,
`merge_entity_records` `:9415-9427`). Entity chunks without a watcher or ticket are written and
dropped by the 100-tick cleanup (`world/mod.rs:2583-2594`, `6330-6356`).

| Case | Decision |
|---|---|
| Chunk loaded (player near, or loaded for any reason) | Applied as before. Without a player near: only the actions a ticket can serve (below), without taking one. |
| World loaded, chunk generated, not loaded, no player near | Force ticket. One probe (10 ticks) after the chunk is first seen loaded, the actions run: the world tick moves its block entities in only after the load (`world/mod.rs:659-668`). Then the ticket is removed at once. The engine saves and unloads the chunk later as usual. |
| Actions applied through a ticket | `SetBlock`, `SetBlockEntity`, `ClearBlocksIf`, `InsertItem`, `DropItem`, `RemoveItemWithJarId` (blocks and block entities load with the chunk). So a recalled jar's old copy in a far container is removed at once, and a dropped stack lands at once. |
| Kept waiting for a player (proof) | `RemoveEntity`, `RemoveItemEntity`: they look for a saved entity, which a ticket does not load (`world/mod.rs:5330-5338`). Applied through a ticket, they would give up after 3 tries and leave the entity behind. `SpawnEntity`: a non-persistent mob more than its despawn distance (128 blocks for monsters) from every player in that world is removed on its first tick (`entity/mob/mod.rs:1389-1433`), and the API cannot mark a mob persistent (no such function in `v0.2/*.wit`). 1.2.0 spawned it only with a player in view; that stays. A chunk with only such actions is never force-loaded. |
| Order inside a chunk | Push order kept. Actions kept waiting go back to the queue in their order; the rest run. |
| Chunk not generated | No ticket (it would generate terrain nobody visited). Waits for a player as before; retried after 60 s. |
| Jar cell chunk not materialized yet | Waits as before (`blocks_deferred`). |
| World absent (not loaded) | Waits in the queue as before. |
| Chunk already force-loaded by someone else (`/forceload`) | Their ticket is not touched: no ticket of ours, the chunk loads anyway. |
| An admin force-loads a chunk while we hold a ticket on it | Releasing ours clears the forced flag. The host keeps one flag per chunk, not one per owner (`world.rs:761-789`). Rare; documented. |
| Ticket never loads the chunk | Released after 200 ticks (10 s); retried after 60 s. |
| Retry outcome (container full, drop failed) | Requeued, ticket released, the chunk retried after 5 s. `InsertItem` still goes to the stuck list after 600 tries. |
| Many chunks | At most 8 tickets at once; each probe still applies at most 256 actions. |
| Server stops, or the plugin unloads, while a ticket is held | Released in `on_unload`. Forced chunks are saved in `forced_chunks.dat` on world save (`world/mod.rs:8839-8855`), so a crash between an autosave and the release could leave one. The plugin records its tickets in `deferred.json` (`forced`) and releases any leftover on the next start, when its world is loaded. |
| No player online at all | Ticket route works (1.2.0 waited for one). |
| Idle queue (only absent worlds, not generated, entity actions) | No ticket and no per-tick host calls beyond the old probe. Generation is checked once per minute per chunk. |

Scenario `deferred_forceload` (800 blocks from the spawn):
- A: a stack leaves a jar while the bot is inside and the outside is unloaded. It is dropped
  outside while the bot is still inside (ticket taken and released), and is found once, 7 of 7.
- B: a bound jar lies in a chest; the bot goes 800 blocks further and recalls it. The old copy
  is removed from the chest through a ticket, and the chest is empty when the bot comes back. So a
  write through a ticket persists over the unload.

Which actions wait for a player is a core unit test
(`ticket_work_skips_entity_actions_and_forced_chunks_roundtrip`), with the persisted ticket list.

### I6: the stack size limit of a stack (`src/transfer/containers.rs`)

Old route: the host's `get-max-count` gave the item's default maximum, so the plugin parsed the
stack's `max_stack_size` component itself (`parse_max_stack_component`). Native route: v0.2
`get-max-count` = `ItemStack::get_max_stack_size`. It reads the patch first, then the item's
defaults (host `item_stack.rs:175-182`, `pumpkin-data/src/item_stack/mod.rs:149-164, 336-339`).

| Case | Decision |
|---|---|
| Jar item (`max_stack_size` 1) | 1: never merged into an equal stack (selftest `container_insert`, plus a direct check of the host value). |
| Plain item | The item's maximum (glass 64). |
| A component removed from the patch (`!max_stack_size`) | The host answers 1 (`patch` holds `None` -> `map_or(1, ..)`), as vanilla's `getOrDefault(MAX_STACK_SIZE, 1)`. 1.2.0 fell back to the item maximum. The plugin never makes such stacks. |
| Value outside 1..=99 | Clamped as before (`effective_max`). |

Covered by the selftest `container_insert` (smoke) and the container scenarios (`items_hopper`,
`items_portal`).

### Checked and kept (no native route in 0.3.0, or nothing to replace)

Each was checked against `.reference/pumpkin-0.3`; the proof is in the UPSTREAM row and in the
source marker.

| Id | Workaround | Why it stays |
|---|---|---|
| I7 | `§`-styled names and lore | Not a workaround any more: `items_styled` passes on 0.3.0. |
| I8 | Stack factories | No site copies a live stack: factories build lazily, and persisted stacks are rebuilt from blobs. |
| I11 | Slot scan for held jars | See its section above. |
| E1 | Re-create mobs across worlds | `entity.teleport` refuses a cross-world teleport of a non-player (host `entity.rs:905-909`). |
| E3 | Own mannequin metadata packet | No profile setter in `v0.2/entity.wit`. |
| E5 | (entity-spawn type id) | Not used by the plugin. |
| V2 | Registration order instead of priority | `get_priority` is never read (`plugin/mod.rs:2248-2296`). |
| V8 | Spawn-location event + next-tick correction | Respawn world chosen by dimension (`world/mod.rs:5108`); respawn event is a notification (`:5180`); `set-respawn-location-full` would also overwrite the bed point. |
| W3 | (dimension key) | `create-world` takes only the vanilla `dimension` (`server.wit:222-226`). |
| W5 | Time offset kept in 0..24000 | Unchecked add still there (`entity/player.rs:4686`, `:4721`). |
| K3 | Safe argument types only | `uuid` still unimplemented (host `commands/mod.rs:549`). |
| P1 | Typed packets only in the preview | No feature waits on it; raw bytes go out untranslated (`net/java/mod.rs:609-620`). |
| G5 | Sightings index for containers | Item entities are now searched natively (I2, I4); block entities still cannot be enumerated. |
| C3, C11 | (chunk events, stale handles) | C1 tickets replace the waiting; the plugin keeps no handles. |
| S1 | One repeating task | The leak is fixed in the v0.2 SDK; the single budgeted task stays the design. |
| S2 | Tasks pause in `/tick freeze` | Tasks run in `tick_worlds`, skipped while frozen (`server/mod.rs:1535-1541`, `1582-1597`); unchanged from 1.2.0. |
| I3 | Inventory re-scan after item events | The item events still carry no stack (`event.wit:596`, `:1059`, `:1903`). |
| I9 | Knowledge-book / debug-stick stand-in for crafted jars | A plugin recipe's result is still id + count (host `recipe.rs:51-53, 86-88, 120-122`). |
| I10 | Recipes re-registered on load | No unregister in `recipe.wit` (`:79-85`). |
| G2 | Own slot writes after a cancelled click | The host write-back still nulls `clicked-item` and `cursor` (`events/player.rs:247-258`). Since G1 the click handlers write back only a new cancel. |
| G3 | Per-player open-menu map | The click event names only the `window-type` (`event.wit:225-235`). |
| G6 | Anvil rename polled | `prepare-anvil-event` has only `rename-text`, `repair-cost` (`event.wit:1910-1914`). |
| G7 | Marker sweep after crafting | `recipe-id` is the clicked item's key (`entity/player.rs:7759-7763`). |
| C6 | Per-block scans | No bulk block access outside the generator buffer (`world.wit:750-758`, `:965-971`, `:1239-1244`). |
| V3 | Held item read for a place | The place event has no hand or item (`event.wit:295-302`). |
| V7 | Redirect into a jar by cancel + teleport next tick | The teleport event's `to` is not applied (`entity/player.rs:5351`). The change-world event applies a rewritten world and position (`:5205-5208`), but the redirect target (the jar's anchor) is usually the player's current world, which the host would treat as leaving and re-entering it (`:5212-5225`). Plain cancels were already applied before the move in 1.2.0. |
| V9 | Per-tick position polling for portals | The move event is a blocking call per movement packet (`entity/player/client_move.rs:255-271`) behind the plugin's single guest permit (S3); items and mobs have no move event and are polled in the same pass. |
| E2, E4, E6, P2, V6, W1, W2, W4, K2 | (see UPSTREAM) | The proof is in each UPSTREAM row (no entity NBT, no natural-spawn event, players-only visibility, no typed metadata, events without fire sites, no world persistence, shared `level_info`, `require-with-handler-id` stub). |
| D2 | Interior snapshots for the previews | Not replaced in this plan. A ticket could keep an interior loaded while it is previewed, but the previews read snapshots by design (budgeted per tick, D2/D4), not only because chunks could not be loaded; replacing them is an architecture change for its own plan. |

## Edge cases to decide and write down (extend this list in phase 0)

| Case | Question |
|---|---|
| Handler concurrency | Can two events of this plugin run at once now? Is the tick task still serialised with events? |
| Re-entrancy | A host call inside a handler that synchronously fires another of our handlers (place block → block event). Deadlock on our own state lock? |
| Await while locked | Any state lock held across a host call that is now async. |
| Unload during work | `on_unload` while tasks or awaits are pending: are interiors flushed, players returned? |
| Old world on new server | 26.3 chunks of the interior world opened by 26.4: upgraded, refused, or silently emptied? |
| Stored block states | WJS2/WJM2 store states by name or by id? If by id, a remap table is needed. |
| Players inside a jar during the upgrade | Their saved position is in the interior world; first join on 1.3.0. |
| Carried jar items | Item component layout of 26.4: do jar items held in inventories and chests survive? |
| Miniature packets | Entity ids, metadata indexes and display entity fields on 26.4. |
| Integrations absent | Voice and DH plugins will not load on the new server until they are ported: link state must be `absent`, no error, no retry storm. |
| Permissions | Declaration format and the host permission names in v0.2. |

## Report

What was verified by running (with the numbers), what only by reading source, every deviation
from 1.2.0 behaviour, the workarounds replaced and kept, the scenarios skipped and why, the commit
list, and what a real client still has to confirm.

The report has a workaround table with one row per workaround of the phase 0 list:
workaround | native route found (source reference) | replaced / kept with proof / needs a real client.
