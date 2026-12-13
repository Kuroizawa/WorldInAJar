# World in a Jar — Java → Pumpkin parity list and build order

Source of truth for Java behavior: `~/IdeaProjects/WorldInAJar` (v1.2.1) and the
behavioral specs in `docs/port/java-spec/`. Target server: Pumpkin master / nightly (`0.2.2+26.3-26.63`,
commit `f8a6960`, since 2026-12-05); the plugin is still compiled against `pumpkin-plugin-api` at tag
`0.2.2+26.3-26.60` (WIT v0.1), which that server loads. `docs/port/UPSTREAM.md` tracks which workarounds
below have official replacements upstream. Platform facts are in `docs/port/research/`
and distilled in `.agents/skills/pumpkin-plugin-dev/`.

Status legend: **1:1** same behavior · **ADAPTED** same user-visible feature, different mechanism ·
**PARTIAL** reduced behavior (reason given) · **DROPPED** not possible / not meaningful on Pumpkin.

**Verified with** (plan 13, 2026-12-05): server `run/pumpkin` nightly `0.2.2+26.3-26.63` (commit `f8a6960`), plugin 1.0.0
compiled against API tag `0.2.2+26.3-26.60`; `scripts/dev.sh test` 480 unit tests green; `/jar selftest` 81 OK / 0 FAIL (smoke, twice);
`scripts/bot-test.sh` 30 scenarios (about 820 assertions per run), three full runs: 30/30, 29/30 (one flake of
`mirrors_mobs`: the bot picked up a stray sapling instead of the jar; hardened), 30/30. The Status column names what proves
each row: a bot scenario (`tools/wiaj-bot/scenarios/`), a selftest (`jar selftest`), a unit test, or **manual** (a step of
`docs/TESTING.md`, needs a real client). Nothing was verified with a real Minecraft client.
World identity (plan 13 B): events that carry no world stay world-blind and are matched against jars of every
dimension. Since 1.3.0 (plan 16 V4, V5) pistons, explosions and block breaks carry their world and are matched in it. Distant Horizons is not part of 1.0.0.

## 1. Architecture decisions forced by Pumpkin (read before any plan)

| # | Pumpkin fact | Decision |
|---|---|---|
| D1 | Chunks load only around players; block writes to unloaded chunks vanish, reads return air; no force-load API; no chunk events. | The plugin never edits unloaded interior chunks. Every structural change (create, combine, detach) allocates a **fresh cell index** (Java already does this) and the cell is **materialized by the plugin's `ChunkGenerator`** from a *cell blueprint* the first time its chunks are generated. **1.3.0 (plan 16 C1):** API v0.2 has force tickets (`world.set-chunk-force-loaded`); D12 uses them for work outside the interiors. Cells are still materialized by the generator. |
| D2 | Interior chunks are unloaded whenever nobody is inside. | Each jar has a **snapshot** of its interior (palette + RLE block states + block-entity NBT) kept by the plugin (`data/cells/<cell>.bin`, LRU in memory). It is refreshed incrementally while the jar is occupied and finalized when the last occupant leaves. Snapshots are the input for blueprints (combine/detach copies) **and** for the exterior preview. Bedrock markers are not needed: readiness = "record exists"; the generator is authoritative. |
| D3 | Custom worlds are not reloaded on restart; generator choice not remembered; a player who quits inside a custom world rejoins in the default overworld at the same coordinates; respawn world is chosen by dimension. | `on_load` always calls `create_world` + `set_chunk_generator` first. Sessions (`player → jar, position, yaw, pitch`) are **persisted**; on join / respawn the plugin teleports the player back into the jar (or to the jar door if the jar is gone). |
| D4 | Handlers stall the server tick; one guest call at a time; no threads; no timeouts; a panic or host error kills the plugin. | No `player-move-event`, no packet events. One repeating 1-tick task drives everything through budgeted work queues (block reads/writes, packets, occlusion tracing are all sliced by count **and** by elapsed time). All code is panic-free (`Result`/`Option`, checked arithmetic, no indexing without bounds checks). "Async" Java work becomes incremental state machines. |
| D5 | `send_packet` supports spawn-entity, entity-metadata (raw bytes), remove-entities, relative moves; **drops** teleport-entity, update-attributes (scale), player-info, equipment, bundles. Packet interception exists but is untyped, cancel-only and per-packet expensive. Real entities spawned through the API are living, accept the scale attribute (verified on the server: zombie, villager, pig, armor stand, mannequin; 0.03125 and 16 both accepted), can have AI disabled, be teleported and removed. | One preview backend, no `entity-preview` switch. **Blocks**: per-viewer client-side block displays via raw packets (scaled through display metadata). **Entities and players**: real NPC entities spawned by the plugin as mirrors — same entity type as the source (players → `mannequin`), scale attribute set through the API, AI off, no gravity, invulnerable, silent, moved every tick. Mirrors are tagged with entity custom data and swept on load and periodically so a crash never leaves orphans. No packet interception. Bedrock clients get no block previews. |
| D6 | Recipe outputs keep only item id + count. | Recipes output marker items (`minecraft:structure_void` → World Jar, `minecraft:debug_stick` → Jar Portal Side) that are converted into the real custom items by an inventory sweep right after crafting. |
| D7 | No direct API to drop an item stack, read an item entity's stack, or write the cursor item. Verified workarounds (`docs/port/research/pumpkin-workarounds.md`): **drop** = spawn a helper mob holding the stack and kill it with a guaranteed drop chance (the real stack is dropped, nothing re-serialized; works in unloaded chunks and custom worlds); **read** = a helper mob with pick-up enabled collects the item entity and the plugin reads its hand (needs a ticking chunk and the global `mobGriefing` rule), or one `execute if data entity` test to recognize a jar item; **cursor** cannot be written at all. | Items are real again: jars and other stacks can be dropped at a position, item entities reaching a portal are captured and re-dropped (or put into a hopper) on the other side, deliveries into unloaded places go through D12. The cursor gesture is replaced by "hover the jar and press a hotbar key (1–9) or F". Nothing is ever duplicated or lost: the source is removed only after the destination write succeeded. **1.3.0 (plan 16 I1, I2, G1):** all three exist in API v0.2 and replace the workarounds: `world.drop-stack` drops a stack, `entity.get-item-stack` / `set-item-stack` read and rewrite item entities (every item entity crosses a portal, ground lore is refreshed in place), `get-cursor-item` / `set-cursor-item` give the Java cursor insertion. The hotbar gesture stays as an addition. |
| D8 | `player-interact-event` has no face/hand/item and can fire 1–4 times per click; event priority is ignored. | Clicks are resolved with `player.ray_trace_block` and de-duplicated per player per tick. **1.3.0 (plan 16 V1/V10):** the event carries `clicked-face` and `hand`; the ray trace is gone, only the main hand decides, the per-tick dedupe stays. |
| D9 | Game rules, weather and spawn are shared by all worlds (`level_info` is global). | `interior.mob-spawning` and interior weather isolation cannot be per-world → PARTIAL. |
| D10 | Permission nodes must be `"<plugin name>:<node>"`. GourdPerms only calls `player.set_permission`. | Nodes are `WorldInAJar:enter` etc., registered with defaults via the built-in API. That is the whole (soft) GourdPerms integration: no dependency entry, works with or without it. |
| D12 | Anything the plugin wants to do in a chunk that is not loaded cannot be done now (D1). | **Persistent deferred-action queue** (`deferred.json`), indexed by `(world, chunk)`: spawn entity (type + every property the API can read back: name, health, age/variant data, equipment, scale), set block / block-entity NBT, remove blocks, insert item into container. Actions run, budgeted, the first time their chunk is observed loaded. Only chunks that have pending actions **and** a player within view distance are probed, so an idle queue costs nothing per tick. Used by every feature marked *deferred* below; nothing is silently skipped because a chunk was unloaded. **1.3.0 (plan 16 C1/C4):** chunks with pending work are no longer only waited for: the probe takes a force ticket (up to 8 at a time, generated chunks only, never someone else's), applies the actions and releases the ticket at once. Mob spawns and entity removals still wait for a player (a ticket does not load saved entities, and a mob far from every player despawns). |
| D11 | Config convention on Pumpkin is TOML in `plugins/data/<Plugin>/`. | `config.toml` with the same key structure as Java `config.yml`; data in `jars.json`, `sessions.json`, `spectators.json` (atomic write, debounced). |
| D13 | A client lights a block display from the light at **one point** (the entity's position); the Java plugin relied on that (its displays sat at the jar block / the cell centre, plus a light point it kept free). Pumpkin 0.3.0 sends each display's brightness override (metadata 16) natively. | **Per-display brightness override from real light** (1.4.0, plan 17) replaces the point-light behaviour: the miniature gets the light of each real block inside the jar (a flood fill of the room's contents in `wiaj-core`), the outside view the real light of the outside world (read with the block states, kept in the outside cache `WJO2`), with a floor (`preview.lighting.min-block-light`). `preview.lighting.mode = "client"` restores the Java behaviour. Scenario `preview_lighting`. |

## 2. Parity table

### Items and crafting
| Java feature | Status | Notes |
|---|---|---|
| World Jar item (glass, name, lore with footprint + occupants, unstackable, PDC id/scale/parts) | 1:1 — `jar_lifecycle`, unit tests `item_codec` | custom data via `set_custom_data`; `max_stack_size=1` component |
| Legacy 4-int `jar_parts` decoding | 1:1 — unit test `item_assembly_follows_the_java_decision_order` | kept for completeness |
| Jar Portal Side item | 1:1 — `jar_portal` (remove/install) | |
| Crafting recipes (7 glass U-shape; 2×2 panes) | ADAPTED — selftest `recipes_registered`; crafting windows: manual (TESTING Plan 02 §1) | D6 marker conversion |
| Jars rejected as crafting/anvil ingredients | ADAPTED — manual (TESTING Plan 05 §6) | recipes match item type only → sweep restores/refuses; see plan 02 |
| Anvil rename persists jar name | ADAPTED — manual (TESTING Plan 05 §6) | name read from the item whenever the plugin sees it (place, sweep) |
| Lore occupant refresh (`JarItemLoreService`) | PARTIAL — `jar_lifecycle` (carried jars), `ground_lore` (item entities, 1.3.0), `cursor_insert` (cursor, 1.3.0); jars inside a chest refresh when they enter an inventory: Pumpkin's `InventoryOpenEvent` carries only `player` and containers cannot be enumerated, so `onInventoryOpen` cannot be ported | throttled |
| Jar item entities never merge | ADAPTED — `ItemMergeEvent` handler + unstackable item; manual | guaranteed by `max_stack_size=1` (unstackable items never merge) |

### Commands and permissions
| Java feature | Status | Notes |
|---|---|---|
| `/jar create, give, list, reload, exit, back, admin info/enter/exit`, aliases `worldinajar`, `wiaj` | 1:1 — `jar_lifecycle`, `gourd_perms`, `jar_nether`, `jar_back` | per-subcommand permission checked in handler; all messages verbatim |
| Tab completion | 1:1 — manual (needs a client) | literals by tree; player/jar-name suggestions |
| Permissions enter/exit/back/create/give/list/reload/admin (+children) | ADAPTED — `gourd_perms` (non-op bot, real GourdPerms), selftest `permissions_registered` | D10 naming |
| `/jar reload` | 1:1 — `gourd_perms`, selftest `reload_applies_config` | plus: actually re-applies all live-safe keys |

### Interior world
| Java feature | Status | Notes |
|---|---|---|
| Shared void interior world, spiral cell layout, stride/gap/base-y | 1:1 — `jar_lifecycle`, `jar_combine_shell` | D1/D3 |
| Barrier shell per assembly (`InteriorBoundary`) | ADAPTED — `jar_combine_shell` | built by generator from blueprint |
| Built/boundary bedrock markers, repair job | ADAPTED — `jar_combine_shell`, `jar_combine_legacy` | purpose (know a cell is built and current) is served by the generator, which is always authoritative |
| Budgeted world job queue | ADAPTED — selftest `scanner_idle`, `perf_*` scenarios | used for snapshot scans and live-cell edits only |
| Region copy on combine/detach (blocks) | ADAPTED — `jar_combine`, selftest `combine_records_flow` | snapshot → blueprint → generator |
| Region copy of block entities (chest contents…) | ADAPTED — selftest `compose_job_runs`, `combine_completion_flow` | NBT captured in snapshot, applied after first load of the new cell |
| Region copy moves non-player entities | ADAPTED — selftest (`mobs_*`), `jar_combine` | entities are part of the interior snapshot (captured while the jar is occupied); the new cell gets them as deferred spawns (D12) |
| Destroy old cell (wipe) | ADAPTED | old cell index is abandoned (never reused); snapshot file deleted |
| Sessions, entry/exit locations, occupants | 1:1 — `jar_portal`, `session_restore_gone`, `session_restore_nofallback` | persisted (D3) |
| Mob spawning toggle | ADAPTED — selftest `reload_applies_config`; natural spawns: manual | natural spawns fire no cancellable event → when `interior.mob-spawning=false` the interior world is generated with the void biome (empty spawn lists, no rain); applies to cells generated after the change |
| Interior weather lock | ADAPTED (1.4.0) — `environment_sync`; look: manual (TESTING 1.4.0) | the interior world stays clear (D9); each occupant is sent the time of day and the weather of the world the jar stands in, restored on every way out (plan 17 §8.5). Java locked the interior to clear weather for everybody. |
| Arrival points (entry, exit, restore, respawn, spectator return) | NEW (1.4.0) — `safe_arrival`, unit `arrival::*` | Java teleports to the fixed points; the port checks them against the blocks' collision shapes and moves to the nearest free spot (plan 17 §8.9). A completely built-full jar refuses a portal entry. |
| Teleports out of a jar into another plugin's parking world | NEW (1.4.0) — `teleport_allowed`, unit `trip::*` | `isolation.teleport-allowed-worlds`: a stay there is a trip, not an exit; Java refused every teleport out (plan 17 §8.7). |
| Chunk tickets | ADAPTED — `jar_combine_shell`, `deferred_forceload` (1.3.0) | interiors: snapshots + generator (D2); work outside: deferred queue served by short force tickets (D12, 1.3.0) |

### Placing, breaking, portals, combining
| Java feature | Status | Notes |
|---|---|---|
| Place jar item → glass footprint, portal faces player | 1:1 — `jar_lifecycle`, `jar_nether` | |
| (no Java equivalent) Jar turns on placement so the side that faced its breaker faces the placer | DEVIATION (1.4.0, plan 19) — `jar_rotation`, `jar_rotation_shape`, `jar_rotation_off`, `jar_rotation_occupied`, selftests `rotation_legacy`, `rotation_outside_cache` | Java never rotates a jar (`JarRecord.movedTo` ignores the face, spec01 note 15). The port stores `rotation` (quarter turns) and `front` (interior frame) per jar and maps everything between the outside and the interior through one frame (`wiaj_core::rotation::JarFrame`): footprint, portal, miniature, outside view, mirrors, transfers, combine/detach. `jar.rotate-on-place = false` gives the Java behavior. The interior never moves; the sky inside is not turned. `jars.json` is version 2 once a jar is turned. |
| Break glass → whole jar picked up; sneak-break → detach part | 1:1 — `jar_lifecycle`, `jar_combine`, `jar_nether` | the jar item drops at the block like in Java (D7 drop) |
| Interior boundary unbreakable | 1:1 — manual (TESTING Plan 05 §4.4) | |
| Right-click portal face → enter; right-click interior wall → exit | 1:1 — `jar_lifecycle`, `jar_portal` | D8 ray trace |
| Doorway clogged check (`DoorwayCollision`) | 1:1 | collision shapes from `get_block_state` |
| Install/remove Jar Portal Side | 1:1 — `jar_portal` | |
| Combine jars (all validations, candidates, portal adoption) | 1:1 — `jar_combine`, `perf_materialize` (3x3x1) | planning is synchronous but tiny; copy via D2 |
| Detach part | 1:1 | |
| Explosion / piston protection of jar glass | DONE (1.3.0) — `protect_blast` | jar blocks are removed from the explosion's block list and a piston that moves one is cancelled, per world (`target-world`), as in Java; no repair |
| Jar deletion after failed combination when item vanished | ADAPTED — selftest `doomed_flow` | searched in every inventory/container the API can read now; locations in unloaded chunks are re-checked as deferred actions before the jar is deleted |

### Transfers
| Java feature | Status | Notes |
|---|---|---|
| Players walking through the portal (both directions), cooldowns | ADAPTED — `jar_portal` | tick-polled positions instead of move events |
| Carried jar: exit ejects to carrier / starts spectating | 1:1 — `spectate_follow`, `items_carried` | |
| Living entities walking through portals | ADAPTED — `mobs_portal`, `mobs_gear`, `mirrors_mobs` | host cannot move non-players across worlds → re-created on the other side with everything the API exposes (name, health, equipment, age, colour, owner, profession…); villager trades, wolf variant, effects and the UUID are lost; unloaded destination → D12 |
| Item entities through portals, hopper delivery | ADAPTED — `items_portal`, `items_named`, `items_hopper`, `items_any` (1.3.0) | every item entity is read (`get-item-stack`, 1.3.0), removed and dropped again on the other side (a non-player entity cannot change worlds, E1); hopper touching the inside of the portal receives first (container API); unloaded destination → D12 |
| Cursor item → carried jar insertion | DONE (1.3.0) — `cursor_insert`, `slot_insert` | as in Java (click the carried jar with a stack on the cursor); the 1.2.0 gesture (hover + 1–9 / F) is kept as well |
| `realWorldAnchor` (placed / carried / container / dropped) | ADAPTED — selftest `carrier_index_roundtrip`, `items_carried` | dropped-item anchor = last known position, refreshed whenever the item is seen again |

### Isolation
| Java feature | Status | Notes |
|---|---|---|
| Teleport boundary guard (redirect in, cancel out) | ADAPTED — `jar_portal` | cancel + corrective teleport next tick |
| Respawn inside jar, bed sets per-jar respawn | ADAPTED — `jar_portal` (death inside) | corrective teleport after respawn (D3) |
| Death / world-change / gamemode bookkeeping | 1:1 | |

### Previews
| Java feature | Status | Notes |
|---|---|---|
| Exterior miniature of the interior (block displays inside the glass) | ADAPTED — `preview_exterior` | source = snapshot (D2); per-viewer packets (D5); incremental diff instead of full respawn |
| Exterior portal face marker | 1:1 — `preview_exterior` | |
| Exterior miniature cube size (`PS:986`, epsilon 0.0005) | ADAPTED (1.4.0, plan 17) — `preview_exterior`, unit `neighbouring_cubes_share_faces_for_every_scale_and_size` | Java shrank every cube by `e` on each side, leaving a `2e` gap between neighbours that a real client draws as dark lines across the miniature. The port shrinks the grid as a whole: cube edge `(1 - 2e)/scale`, neighbours share faces exactly (both ends from one expression in `f32`), the inset `e` stays only at the glass; each further part of a combined jar adds `2e` (at most 0.0085 block at the far end of a 9-part jar). Coincident faces point in opposite directions, so back-face culling draws one: no z-fighting. |
| Interior view of outside blocks, floor, wall surfaces | ADAPTED — `preview_interior`, `preview_interior_cold` | best effort when outside chunks are loaded; last scene cached |
| Occlusion culling (`PreviewOcclusion`) | 1:1 — `preview_interior`, unit tests `occlusion` | traced incrementally under a time budget |
| Occupant / outside-player markers | ADAPTED — `mirrors_mobs`, `perf_two_bots`; skins: manual (needs a client) | D5: real scaled `mannequin` NPCs; the skin is sent per viewer as a metadata packet carrying the player's profile (to be verified in game; default skin otherwise) |
| Sleeping bodies for spectators | PARTIAL — `spectate_follow` | marker only |
| Names over occupant / outside-player markers | ADAPTED (1.4.0) — `mirrors_players`, `mirrors_names` | Java showed the player's name; the port shows **no text** by default (`preview.markers.names = false`) and always hides the mannequin's description label; pose, fire, invisibility and arm swing are copied (plan 17 §8.6). |
| `entity-preview: protocol` (mirror of real mobs/entities into the other view) | ADAPTED — `mirrors_mobs`, `perf_two_bots` | D5: real scaled NPC mirrors polled each tick instead of packet interception; this is the only backend, the `entity-preview` key is ignored |
| Block states of pairs (double chests, doors, beds, tall plants, extended pistons) | ADAPTED (1.4.0, plan 18) — `preview_states`, `preview_states_cap`, `preview_states_interior`; units `form`, `pairs`, `preview::interior` | Java sampled states as the world has them and drew a pair cut by the cap, the radius or occlusion as a lone half (a half chest, a floating door half). The port derives each state's pair link from its properties (`wiaj-core` `preview::form`, no block list) and never draws a cut half: a half hidden by occlusion is drawn when its partner is visible, a half whose partner is cut becomes its stand-alone state (`chest[type=single]`, `piston[extended=false]`). `preview.blocks.keep-pairs = false` restores the Java behaviour. |
| Water and lava in the previews | ADAPTED (1.4.0, plan 18) — `preview_fluids`, `preview_fluids_blocks`, `preview_fluids_off`; unit `fluid_mesh` | Java spawned block displays of water and lava, which a client draws as nothing (fluids have no block model; the client draws them only from chunk meshing). The port draws the visible faces of each fluid body as translucent text-display quads at the vanilla height (`preview.fluids.mode = "quads"`), or stand-in blocks (`"blocks"`), or nothing (`"off"`). No texture, animation or slope; not seen from below (stated limit). |
| Blocks whose model draws nothing (`light`, `moving_piston`, fluid-only states) | ADAPTED (1.4.0, plan 18) — `preview_states`; selftest `preview_forms_registry` | Java spawned displays that showed nothing; the port does not spawn them (one entity less each). `tools/preview-audit/find_undrawable_blocks.py` re-checks the list for a new Minecraft version. |
| Contents of block entities: sign text, banner patterns, head skins, pot sherds, campfire items, lectern books | ADDED (1.4.0, plan 18) — `preview_signs`, `preview_signs_cold`, `preview_signs_off`, `preview_items`, `preview_items_off`, `preview_content_cap`; units `content`, `content_display`, `item_wire` | Java drew none (a block display shows a sign without text, a white banner, a default head, a plain pot). The port reads the block entity data (the miniature from the snapshot, the outside view in a read cycle of at most 16 per tick, kept in the outside cache `WJO3`) and adds text displays for signs and item displays for the rest, placed by the vanilla renderer chains; banners, heads and pots replace their block display. Privacy rules: only drawn blocks, miniature sign text only within `preview.content.text-range`, filtered text for everybody (README, *What the previews can and cannot show*). No glowing-text outline (stated limit). |
| Block event routing to the previews (spec 04 §8.1-8.3) | ADAPTED (1.4.0, plan 18) — `preview_states_live`, `preview_signs`; unit `hot_sections` | Java routed every block place / break event to the scenes whose boxes contain it. Pumpkin fires the place event before the write and has no event for a state change by interaction (a door opened by hand) or for a neighbour's shape update, so the port queues the section of the event plus the section across a border, looks again two ticks later, and probes a right-clicked block (and an edited sign, `sign-change-event`) two ticks later, comparing its state and content. |
| Viewer distance, caps, update/refresh tick settings | 1:1 — `preview_exterior`, selftest `reload_applies_config` | |
| Distant Horizons integration | ADAPTED — `dh_policy`, `dh_disabled`, selftest `dh_absent_idle`; real plugin: `dh_real` (skipped while the server cannot load it) | not an own protocol: the `DistantHorizonsSupportPumpkin` plugin's world policy API (fork PR filiphsps/pumpkin-plugins#224) caps the interior world (`distant-horizons.interior-render-distance`, 0 = no LODs), renewed every 20 s, re-set after a restart of the support plugin, cleared on unload; soft (absent / old release / disabled = nothing); verified against a fixture plugin, the client side needs a human (`docs/TESTING.md` plan 14) |
| Voice chat through the glass (new, no Java equivalent) | ADDED — `voice_routes`, `voice_spectator`, `voice_nested`, `containment_ring`, `voice_absent`, `voice_disabled`, selftest `voice_table_synthetic`, `voice_absent_idle`, `containment_ring_safe`; units `containment`, `voice_routes`, `voice_wire` | PumpkinVoice addon API (fork PR hmdnnrmn/PumpkinVoice#6): declarative table (zones, player overrides, routes) sent on topology change, leased 15 s; carried/placed/nested/spectator rules of plan 14 §2f; soft; verified with the real forked PumpkinVoice, audio needs a human with the Simple Voice Chat mod |

### Spectating and recall
| Java feature | Status | Notes |
|---|---|---|
| Shift-right-click jar in inventory → inspect interior in spectator mode | ADAPTED — `spectate_inspect` | detection via inventory-click event; restore on exit/quit/join, persisted recovery |
| Follow-carrier spectating from inside a carried jar, sneak to leave | 1:1 — `spectate_follow` | `set_camera` availability decides lock mode |
| `/jar back` menu, last-holder tracking, recall | ADAPTED — `jar_back`, `jar_back_pages` | chest GUI without GUI identity → per-player open-menu state; adds pagination; glass of a placed jar in an unloaded chunk is removed as a deferred action (fixes the Java orphan-glass case) |

## 3. Build order (one Neon task per plan file in `docs/port/plans/`)

| Step | Plan | Depends on | Delivers |
|---|---|---|---|
| 00 | (done) scaffold | — | workspace, `wiaj-core`, `scripts/dev.sh`, smoke run |
| 01 | `01-core.md` | 00 | all pure logic + ported unit tests in `wiaj-core` |
| 02 | `02-bootstrap-config-items-commands.md` | 01 | config, repository persistence, permissions, items, recipes, `/jar create/give/list/reload`, console selftest |
| 03 | `03-interior-world.md` | 02 | world + generator + blueprints + snapshots + sessions, `/jar exit`, `/jar admin *` |
| 04 | `04-place-break-enter-exit.md` | 03 | place/pickup, enter/exit by click, portal side, integrity repair |
| 05 | `05-combine-detach.md` | 04 | combine and detach |
| 06 | `06-transfers-isolation.md` | 04 | walk-through portals, carried jars, teleport/respawn isolation |
| 07 | `07-preview-exterior.md` | 03 | virtual entity layer, exterior miniature, viewer tracking |
| 08 | `08-preview-interior-markers.md` | 07 | outside view, occlusion, markers |
| 09 | `09-spectator.md` | 06, 08 | inspect / follow-carrier |
| 10 | `10-recall-back.md` | 04 | holder tracking, `/jar back` |
| 11 | `11-hardening-release.md` | all | perf audit, panic audit, README/docs, version 1.0.0 |

Every step must end with: `scripts/dev.sh test` green, `scripts/dev.sh smoke` green (with the
step's selftest commands) and no warnings from `cargo build --release`.
