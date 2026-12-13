# Plan 17: preview lighting that cannot go dark, and the outside sun inside the jar

Owner report (real client, 1.3.0 on Pumpkin 0.3.0): "the lighting is not stable; when a block is
placed where the light comes from, the inside turns pitch black. Make it solid and guaranteed, and
if possible simulate the sun of the outside world."

## 1. Cause (read from the code, confirm it first)

No display ever gets a brightness override (`crates/wiaj-core/src/preview/wire.rs`
`block_display_metadata`: brightness stays `-1`; Java did the same, spec04 §11.8). The client then
lights every display with the light value **at the display entity's own position**:

- every miniature block of a jar (the interior shown inside the jar block): one point,
  `(jx+0.5, jy, jz+0.5)` (`preview/transform.rs`);
- every display of the interior preview (the outside world seen from inside): one point, the cell
  centre (`preview/interior.rs` `interior_center`).

One block placed on that point (or anything that takes its light away: a roof over the jar, night,
a cave) makes the whole preview black at once. This is a behaviour inherited from Java. It is a
defect, not a parity target: the owner asked for it to be fixed.

## 2. Goal

1. A preview is never black because of what stands at one point. Its brightness is decided by the
   server, per display, with the brightness override of the display entity
   (`tracked_data.rs` `DATA_BRIGHTNESS_OVERRIDE`, int `block << 4 | sky << 20`; check the encoding
   against vanilla 26.4 and `pumpkin-protocol` at the tag, do not trust this line).
2. The light follows the real world where that is knowable:
   - **Miniature in the jar (exterior preview):** each miniature block gets the block light and sky
     light the real interior block has (exposed face: the brightest of its non-occluding
     neighbours, as the client does for a block face), so a torch inside the jar glows in the
     miniature and a roofed room is darker than a courtyard.
   - **Outside world seen from inside (interior preview):** each outside block display gets the
     light of that outside block, sampled the same way in the outside world.
3. **The outside sun inside the jar:** a player inside a jar sees the time of day and the weather of
   the world their jar stands in. The interior world is shared by jars standing in different
   worlds, so this is per player: `player.set-player-time` / `reset-player-time` and
   `set-player-weather` / `reset-player-weather` (`player.wit:1270-1283`), not the interior world's
   own clock. With the sky component of the override, the client then darkens the previewed outside
   blocks at night by itself.
4. The interior itself: decide and document what sky light the inside of a jar has (the shell and
   the barrier cap; spec02 says the plugin places no light). If the inside is dark by construction
   although the jar stands under the open sky, propose the fix in the report (for example sky light
   through the cap) with its cost; do not ship a change to how interiors are built without the
   owner's word, only the preview lighting and the time/weather sync are in scope.

## 3. Rules

- Read `AGENTS.md` and both skills first. API names come from `.reference/pumpkin-0.3`, never from
  memory. Prefer the native API over raw packets; a raw packet only with proof that no call exists.
- **Never write to `/tmp`.** Scratch goes to `~/.cache/wiaj-scratch/plan17/` or `target/`.
- Always `--release`, never `cargo clean`. Never end a process by name.
- Work on branch `preview-lighting` (from `pumpkin-port`), commit after every phase with the git
  identity already configured in the repo, do not push. No personal names or home paths in commits,
  docs or fixtures.
- Pure logic in `wiaj-core` with unit tests; the plugin stays thin glue.
- Do not touch `playtest/` (the owner is playing there) and do not start a server on 25565.

## 4. Edge cases to decide and write into this file (extend the table, then implement)

| Case | Decision to reach |
|---|---|
| Light source placed/removed inside the jar | The miniature updates through the existing diff path; light changes of blocks whose state did not change (neighbour of a new torch) must be sent too. Bound the cost: a light change touches up to a 15-block radius. |
| Block placed at the old anchor point (the reported bug) | No effect on brightness. Add a scenario that proves the metadata still carries the override. |
| Night / thunder outside | Sky component is the stored sky level (0-15); the client applies the time. Do not bake the time into the value. |
| Jar in the Nether / End (no sky light) | Sky 0 from the world; choose a floor so the miniature is still readable (config, see below). |
| Jar under a roof / in a cave | Dark but not black: a configurable minimum block-light level. |
| Light data not ready (chunk not lit yet, `get-sky-light`/`get-block-light` returns 0 for an unlit chunk) | Tell "unlit" from "dark" if the API allows; otherwise fall back to the configured default, never to 0. |
| Interior chunk unloaded (nobody inside) | Miniature is built from the snapshot: where does light come from then? Options: light stored with the snapshot, computed by a small flood fill in `wiaj-core` from the snapshot's emitters and the open sky, or sampled once while loaded. Pick with proof of cost; the result must not flicker between load states. |
| Combined jars, scale changes | Light is sampled per real block, independent of scale. |
| Many jars / large previews | Sampling is budgeted by the shared tick budget (`performance.max-millis-per-tick`); no host call per display per tick. Cache per scene, invalidate on block change events near it. |
| Player enters / leaves / is recalled / spectates / dies inside / disconnects inside / server stops | Player time and weather are set on entry and **always** reset on every way out, including `/jar back`, portal walk, recall, death, kick, and a crash recovery on next join. List every exit path from the code and cover each. |
| Outside world time changes (`/time set`, sleep) and weather changes | Occupants follow within a bounded delay; say which event or poll does it. |
| Jar moved to another world while occupied (carried, relocated) | Occupants switch to the new world's time and weather. |
| Another plugin set the player's time/weather | Restore what the player had before entry, not a blind reset, when the API lets us read it (`get-player-time`, `get-player-weather`). |
| Clients not on 26.4 (admitted by a version plugin) | Brightness override exists in every supported display protocol; confirm, else skip it for them. |
| Bedrock players | No display entities there; say what they get and make sure nothing breaks. |

Config (new keys, defaults chosen so an upgraded server looks better without editing anything;
existing files keep their values and get the new keys):

```toml
[preview.lighting]
# real: light sampled per block (default). fixed: one level for the whole preview. client: the old
# behaviour (light at one point), kept only as an escape hatch.
mode = "real"
min-block-light = 4      # floor so a preview is never black
fixed-block-light = 15
fixed-sky-light = 15

[interior.environment]
sync-time = true         # occupants see the time of the world the jar stands in
sync-weather = true
```

Names and defaults are a proposal; change them when the code suggests better ones and say why.

## 5. Phases

1. **Proof of cause and of the fix on the wire.** A bot scenario that places a block at the anchor
   and shows the displays carry no brightness today; then the encoder for the override with unit
   tests against `pumpkin-protocol`.
2. **Exterior miniature lighting** (sampling, cache, diff of light-only changes, config).
3. **Interior preview lighting** (outside blocks).
4. **Time and weather of the outside world for occupants** (every entry and exit path).
5. **Docs**: README (config table, one paragraph on lighting), CHANGELOG (1.4.0), PARITY (a new
   decision: brightness override replaces the Java point-light behaviour, with the reason),
   `docs/TESTING.md` items for what only a real client can show. Version 1.4.0.

## 6. Verification (run all, report the numbers and what was not checked)

- `scripts/dev.sh test`
- `SMOKE_COMMANDS=$'jar selftest' scripts/dev.sh smoke 25`
- `scripts/bot-test.sh` (all scenarios, plus the new ones: anchor block does not darken; torch
  inside changes the miniature's light; time and weather follow on entry and are restored on each
  exit path)
- State plainly what a bot cannot prove (how it looks) and list it for the real-client check.

## 7. Report

What changed per phase with commit ids, test numbers, every edge case of the table with its
decision, anything not done and why, and the open question of §2.4.

## 8. Decisions (written during the implementation)

"Run" = shown by a unit test, the smoke selftest or a bot scenario; "code" = concluded from reading
the code (ours or `.reference/pumpkin-0.3`).

### 8.1 Wire

| Question | Decision | Proof |
|---|---|---|
| Encoding of the override | Metadata index 16, serializer 1 (VarInt), value `block << 4 \| sky << 20`, `-1` = none. Vanilla `LightCoordsUtil.pack(II)` (26.x server jar, read with `javap`) is exactly that; Pumpkin `DisplayEntity::set_brightness` writes the same VarInt at `DATA_BRIGHTNESS_OVERRIDE`. | run: `wire.rs` golden-byte tests, `jar selftest` wire golden, bot decodes index 16 |
| A block change of a display that keeps its spawn | One metadata packet with the brightness and the block state (`block_change_metadata`), so a light-only change costs no respawn. | run: `diff.rs` `a_light_only_change_is_a_change`, selftest golden |
| Clients not on 26.4 | The override has had index 16 since the display entity layout of 1.20.2 (teleport duration inserted before it), the same layout every other display index we send assumes; Pumpkin's `TrackedId::get` does not remap display indices per protocol. A client the version plugin admits gets the same table as the scale and block state we already send. | code |
| Bedrock players | Never viewers of either preview (`as_java()` filter in both viewer passes): they get no displays and no override; nothing changes for them. | code |

### 8.2 Miniature in the jar (exterior preview)

| Case | Decision | Proof |
|---|---|---|
| Where the light comes from | A flood fill in `wiaj-core` (`preview/light.rs`) over the snapshot of the room, with vanilla rules: emitters (state luminance), light opacity per state (both recorded from the host `block-state` record into the snapshot's state facts), sky 15 entering every open column from the top and every wall and floor cell (the barrier shell lets sky through, see 8.4), straight-down sky stays 15 through opacity-0 blocks. A miniature block gets the face light the client would use: the brightest of its own position (if not opaque) and its non-opaque neighbours, per component. Zero host calls. | run: 8 tests in `light.rs`, `samples_carry_the_light_of_their_room` |
| Interior chunk unloaded (nobody inside) | The fill runs on the snapshot, the same input whether the cell is loaded or not, so the result is identical in both load states and cannot flicker. Light stored in the snapshot was rejected (format change, stale after every edit); sampling the live world was rejected (unloaded = 0, unknown vs dark not distinguishable, `get-block-light` maps "no light" to 0). | code; run: bot `preview_lighting` (miniature lit after exit, cell unloaded or not) |
| Light source placed/removed inside | A snapshot change reruns the sample job of the scene; the job now ends with the fill, and the diff compares (state, light), so blocks whose state stayed but whose light changed get one metadata packet. Cost: the fill covers the whole room, not a 15-block radius: `scale³` cells per jar block (32 768 at scale 32), resumable in steps of the existing preview sample budget. | run: `preview_lighting` (torch next to emerald: block 14; torch removed: 4) |
| Very large rooms | Above `MAX_LIGHT_VOLUME` = 2²¹ cells (combined jars at scale 64 and up) no fill is made: every block gets the open-sky value (block 0, sky 15), then the floor. Bounded memory: 2 bytes per cell at most (4 MiB). | run: `too_large_rooms_are_not_flood_filled` |
| Block placed at the old anchor point / roof over the jar | The overrides do not depend on anything around the jar block: they come from the interior. A roof of two blocks over the jar block changes no value. | run: `preview_lighting` |
| Night / thunder | The sky component stays the stored sky level; the client applies its own time of day to sky light. Not baked in. | code |
| Jar in the Nether / End | Sky 0 (`dimension_has_sky`: `minecraft:the_nether`, `minecraft:the_end`; an unknown dimension counts as having sky). Block light keeps the floor. | run: `samples_carry_the_light_of_their_room` (nether case) |
| Jar room under a roof / in a cave | Block light never below `min-block-light` (default 4); sky as computed. | run: unit tests and `preview_lighting` (diamond far from the torch: 4) |
| Portal face | (11, 15): a nether portal's own luminance with open sky, then the policy (fixed/client/floor) like every block. | code |
| Combined jars, scale changes | The fill works in real interior blocks over the whole assembly; scale only changes the transform. | run: `combined_jars_are_one_room` |
| Many jars / large previews | No host call at all for light; the fill is part of the sample job, which runs under the existing per-tick preview budget; results are cached in the scene's samples. | code |
| `mode = "fixed"` / `"client"` | Fixed: every display gets (fixed-block-light, fixed-sky-light) without a fill. Client: no override at all (the old behaviour, an escape hatch). | run: `samples_carry_the_light_of_their_room`, `policy_from_config_and_dimensions` |

### 8.3 The outside seen from inside (interior preview)

| Case | Decision | Proof |
|---|---|---|
| Where the light comes from | The real light of the outside world, read with `get-block-light` / `get-sky-light` (two host calls per position) in a new **light stage** of the sampling job, after the occluder grid. Only the positions a drawn face can look into are read (the *light plan*): every non-occluding offset that is renderable itself or has a renderable face neighbour, plus every cell of the jar (its glass block in the real world). A drawn outside block gets the brightest of its own position (when not occluding) and its known neighbours, per component; the floor block and the walls, floor and ceiling of the jar get the light of their cell. | run: `the_light_plan_reads_only_where_a_drawn_face_can_look`, `scene_items_carry_the_light_of_the_outside`; bot `preview_lighting` (gold next to a torch: 14, jar walls 13) |
| Cost | For flat ground and the default radius 12 the plan is the air layer on the ground: under a quarter of the block reads (asserted in the unit test), counted against the same read budget (`may_start_unit`, two calls per position). | run (unit test bound); code |
| Entry | The synchronous entry read (while the chunks the player leaves are still loaded) also records the facts, builds the grid and reads the light, within its own 2 ms limit after the 3 ms block-read limit. The rest continues under the tick budget while the chunks stay loaded. | code; run: `preview_lighting` (lit on entry) |
| Interior chunk unloaded / outside chunks unloaded (cold path) | The outside cache stores the light with the states: format `WJO2` (one light byte per entry, run-length coded in the same canonical order). A scene drawn from the cache is lit exactly like the live one. An old `WJO1` file still loads (states only); such a scene gets the fallback light until the next capture, and a capture does not take the early exit while the cached copy has no light. | run: `light_is_captured_stored_and_read_back`, `an_old_wjo1_file_still_loads_without_light`, `light_comes_from_the_cache_or_is_skipped_without_reads`; bot `preview_interior_cold` |
| Light data not ready / chunks go away during the light stage | Reads only happen while every chunk of the box is loaded (the same R3 check as the block reads). If the chunks go away between the block reads and the light reads, the light stage is skipped: the scene gets the fallback (block = `min-block-light`, sky 15; sky 0 without sky), never 0. A loaded but unlit chunk cannot be told apart from a dark one (the API returns a plain level and maps "no light" to 0): it gets the block floor. | run: `light_comes_from_the_cache_or_is_skipped_without_reads`; code |
| Light changes without a block change in the box | The host's light engine drains its queue once per tick (`World::tick`, "lighting can lag a few ticks behind the blocks"), so a read right after a change can see the old light. Every scan that finds the area changed schedules one **forced** re-read `LIGHT_SETTLE_TICKS` = 20 ticks later (a full scan without the early exit on equal states); a block event up to 15 blocks outside the box (light reach) schedules one too. At most one forced re-read per 20 ticks per scene; a forced re-read does not schedule another. | code |
| Block placed at the old anchor point (the cell centre) | No effect: every display keeps its override. | run: `preview_lighting` (stone on the centre: no display without override, values unchanged) |
| Torch outside removed while away | The kept scene is corrected on entry: the light-only change is an in-place metadata update. | run: `preview_lighting` (gold 14 → 4, walls 13 → 4); `a_light_only_change_is_an_in_place_change` |
| Jar in the Nether / End | Sky 0 from the policy (`world_has_sky`), block light as read with the floor. | code |
| Sealed scene (carried jar) | No outside: the black walls and the portal slab get the fallback light. | code |

### 8.4 Open question §2.4: the sky light inside a jar

Measured with `/jar selftest light_probe` in `preview_lighting` (scale 32, empty room, jar under
the open sky): block/sky = 0/15 at the player's feet, the cell centre, the top and the floor of the
room, and also 2 blocks above and below the shell. Pumpkin's interior world gives the whole room
full sky light: the barrier cap and shell let sky light through (barrier light opacity 0), and the
interior world is a void world with nothing above the cells. The inside of a jar is **not** dark by
construction; nothing to fix in how interiors are built. (Run.)

### 8.5 Time and weather of the outside world for occupants

Pure logic in `wiaj-core/src/environment.rs` (clock jump detection, the restore decision, the
weather fade); glue in `src/interior/environment.rs`. Config `[interior.environment]`
`sync-time = true`, `sync-weather = true` (names as proposed; an old config without the table gets
both on).

| Case | Decision | Proof |
|---|---|---|
| How the time is set | `set-player-time(outside time of day, relative = false)`. In Pumpkin 0.3.0 an absolute player time is sent as the clock's total and the client advances it at the world's rate, so the occupant's sky moves with the outside without further packets. (The overflow of 0.2.2, W5, is gone.) | run: bot `environment_sync` (`expect_daytime`) |
| How the weather is set | `set-player-weather` in 0.3.0 only stores a value and sends nothing, so the plugin sends the vanilla weather game events itself through the native `java-player.send-game-event` (begin/end raining, rain level, thunder level). No raw packet. Changes fade at the vanilla speed (0.01 per tick), one step per check. Thunder only together with rain, as vanilla shows it. | run: `weather_*` unit tests; bot `environment_sync` (`expect_weather` rain/thunder/clear) |
| Which world's time | The world the jar really stands in: its placement world; a carried jar's holder's world; a jar placed inside another jar's interior is followed out up to 8 levels (a ring gives up: nothing applied). | code; run: `environment_sync` (placed jar) |
| Outside `/time set`, sleeping skips the night | A check every 10 ticks reads each watched world's time of day and age (one read per world, not per player). A jump (time moved differently from the age, or the age went back) re-applies the time to that world's occupants. Bounded delay: 10 ticks. | run: `clock_jump_*` unit tests; bot (console `time set 13000` followed) |
| `/time set` inside the interior world (or its sleep skip) | Pumpkin's world clock broadcast overwrites every occupant's own time. The interior world's clock is watched too; its jump re-applies everybody's time within 10 ticks. | run: bot (`cmd time set 18000` in the interior: re-applied, back to outside 6000) |
| Outside weather changes | Read every 10 ticks per watched world, faded as vanilla does. | run: bot |
| Weather of the interior world itself | Kept clear: the interior world gets the longest clear-weather duration when it is set up; rain or thunder started there anyway (`/weather` from the console acts on the first world only, but another plugin could) is stopped, and 40 ticks later (the world's own fade-out broadcasts end) every occupant's weather is sent again. This replaces Java's locked interior weather with the outside weather per player. | code |
| Jar carried, moved, combined while occupied | The world is resolved again on every re-apply (every 100 ticks per occupant and after every respawn or world change); a different world gives that world's time and weather at once (no fade). | code |
| Another plugin set the player's time | Saved once on entry with `get-player-time` / `is-player-time-relative` and put back on exit (`Set`); no own time before → `reset-player-time` (follow the world clock). A plugin that sets the time while the player is inside is overruled until exit (documented). Weather: the host has no per-player weather that reaches the client (see above), so the client is given the weather of the world the player stands in after exit. | run: `time_restore_*` unit test; bot (own time 18000 restored after each exit; none → follows the overworld) |
| Host sends no time and no weather on a world change | Pumpkin sends a world's weather and its clock on join only (`spawn_java_player`), not on a world change (`send_world_info`): after an exit the client would keep the interior clock and clear weather. A player who leaves while still in the interior world is watched for 100 ticks; once they stand in another world the time restore is repeated there and that world's weather sent. Upstream gap, noted in `UPSTREAM.md`. | run: bot (rain and time correct after every exit path) |
| Bedrock players | Time is set (the host's call covers them); weather events exist only for Java clients, so Bedrock occupants keep clear weather. Nothing breaks: `as-java` is `None`, no call. | code |
| Both flags off | Nothing is applied, nothing restored, the tick returns after one check. | code |
| Cost | Nobody inside: one lock per tick, no host call. Otherwise per 10 ticks: ~5 calls per watched world + 3 for the interior world, and per occupant only when something changed (a jump or a fade step). Counted in the host-call budget. | code |

**Every way out of a jar** (read from the code) and what resets the time and weather:

| Exit path | Where | Reset by |
|---|---|---|
| `/jar exit` (door) | `service::exit` → `forget` | `reset` (+ landing follow-up) |
| Right-click on the exit wall | `listener/interact.rs` → `service::exit` | same |
| Portal walk-out (players transfer) | `transfer/players.rs` → `interior::forget` | same |
| `/jar admin exit` / admin moves | `commands/admin.rs` → `interior::forget` | same |
| Teleport out by anything else (`/tp`, another plugin) | world change → `sync_player_now`: outside verdict `Drop` | same |
| Stray position inside the interior world (left the cell) | `sync_player_now` / session sync `env_reset` | same |
| Death, respawn inside the jar | respawn → `run_after_transition` → `invalidate` → re-apply on the next sync (the client starts a new level, clear) | `apply` again |
| Death, respawn outside (respawns off, jar gone) | `run_respawn_inside_jar` → `interior::forget` + spawn | `reset` |
| Session cannot be restored (jar gone, world gone) | `strand_to_fallback` / give-up path | `reset` |
| Jar destroyed / deleted with players inside | `service::destroy` evicts each occupant | `reset` |
| Spectator view (carried jar) starts / ends | `spectator.rs` → `interior::forget`; the return re-enters through the normal session sync | `reset`, then `apply` |
| Combine / relocation of an occupied cell | position stays in a session (`is_relocating_position`), re-applied by the sync | `apply` |
| Quit / kick inside | `InteriorLeaveHandler` → `drop_player` (the host drops the player's own time with the player object; nothing to send) | host |
| Rejoin inside (session restore) | the session sync re-applies on arrival | `apply` |
| Plugin unload / reload | `on_unload` → `reset_all` | `reset` |
| Server stop | players are disconnected (quit path); nothing persisted | host |
| Crash, next join | the host does not keep a player's own time across a restart; the session restore re-applies if the player is put back inside, otherwise the player follows their world's clock | host / `apply` |
| Entry teleport failed | no session is confirmed, nothing applied | — |

### 8.6 Mirrors: what they show of a player, and no text over them (added phase)

**What the code did before this phase** (read from `src/preview/mirrors.rs` at `82ab5b8`): every 20
ticks (8 mirrors per tick) a player mirror got the custom name = the player's name, always visible;
the entity flags sneak, elytra, swim, invisible, glowing (sprint only for the giant inside); the six
equipment slots when their signature changed. No pose (the sneak *flag* only dims the name tag, the
client crouches a model by its *pose*), no fire, no arm swing, no hurt flash. The mannequin's
description label ("Mannequin", the host's default) was removed only by the per-viewer skin packet,
i.e. only with skins on and only for viewers of the jar. A player in spectator mode was mirrored
(others could see it). A mob mirror copied the mob's custom name and its visibility.

**Now** (pure parts in `wiaj-core/src/preview/mirror.rs`: `Look`, `look_change`, `name_shown`,
`RecheckQueue`; glue in `src/preview/mirrors.rs`, events in `src/listener/mirror_look.rs`):

| Item | Decision | Proof |
|---|---|---|
| Crouch, swim/crawl, elytra, sleeping | The host's own pose of the player (`get-pose`) mapped to the poses a mannequin can show (standing, crouching, swimming, fall flying, sleeping; anything else → standing), set with the native `set-pose`; the flags as before. A forced crouch under a slab counts (it is the host's pose). | run: bot `mirrors_players` (pose crouching / standing on the wire); unit `a_miniature_never_sprints_and_the_change_lists_only_what_differs` |
| Sprint | Copied to the giant inside only, as before: a sprinting entity gets full-size sprint particles at its feet, which would bury a miniature at scale 1/S. | code |
| On fire | `set-fire-ticks(40)` on the mirror while the source burns (the host recomputes the burning flag from the fire ticks every tick, so the visual-fire flag alone would be cleared), renewed on every refresh, 0 when the source stops burning. Mirrors are invulnerable: the fire does no harm. | run: `mirrors_players` (burning true, then false) |
| Invisibility | Copied; an invisible player's mirror never shows a name, even with names on (an invisible entity with a visible name is how holograms are made: it would give the player away). Armour and held item stay visible, as on the real invisible player. | run: `mirrors_players`, `mirrors_names` |
| Held item, armour | As before, the six slots when their signature changed; a held-item change (`player-item-held` event) refreshes on the next tick instead of within 20 ticks. | run (equipment path unchanged): regressions |
| Arm swing | `player-animation` event → `living-entity.swing-hand` on each mirror of the player, at most 16 per tick. | code (no bot decoding of the animation packet; real-client item in `docs/TESTING.md`) |
| Hurt flash | Not done: no native call broadcasts an entity's hurt animation (`entity-statuses.wit` has no hurt status; `send-hurt-animation` is the player's own screen shake), it would need a raw packet per viewer plus the damage event; at 1/S scale it is barely visible. Listed for later. | code |
| Mob poses (sitting wolf or cat, sleeping or sitting fox) | Already copied by `transfer::mobs::capture/apply` on every 20-tick refresh. | code |
| Budget: no host call per mirror per tick when nothing changed | Events (`player-toggle-sneak`, `player-toggle-sprint`, `entity-toggle-glide`, `entity-toggle-swim`, `player-animation`, `player-item-held`; all registered **non-blocking**, no host call but the player id) mark the player; the mirror tick reads the player's look one and four ticks later (the host changes the pose in the player's tick after the event), at most 16 players per tick, and calls only the setters that changed. Nothing marked: one lock. `entity-pose-change` is not used: it fires **blocking** for every pose change of every entity on the server. A pose without an event (crawl, sleep) is caught by the 20-tick refresh. | run: unit `recheck_queue_reads_twice_after_an_event_and_respects_the_cap`; bot `perf_two_bots`, `perf_jar_inside` budgets |
| State changes while nobody watches | A mirror exists only while its direction has a viewer; a new mirror is created from the current state. | run: `mirrors_players` (late viewer) |
| Late viewer gets the current state at once | The mirror is a real entity: the server's spawn metadata carries its current pose and flags. Only the label packet follows the per-viewer schedule (2 ticks after the viewer appears). | run: `mirrors_players` (A comes back: crouching on the first metadata, within 1 s) |
| Spectator-mode player | Never mirrored: the game mode is read once before a mirror is created (a spectator is remembered and not tried again), the `player-gamemode-change` event adds or removes the player, quit forgets it. | run: `mirrors_players` (no mannequin in spectator mode, back in survival) |
| Sleeping player | Pose sleeping (a valid mannequin pose); no bed position is sent, the client lays the body along its yaw. The spectator's sleeping stand-in (plan 11) is unchanged. | code |
| **Texts a 26.4 client can show over a mannequin** | (1) the custom name (index 2) when it is always visible (index 3) or looked at; (2) the description label under the name (index 19, optional component, host default `entity.minecraft.mannequin.label`); (3) the profile name is not drawn for a mannequin. Mob mirrors: (1) only. | code (`tracked_data.rs` mannequin entries, `decoration/mannequin.rs`) |
| No text over mirrors | New key `preview.markers.names` (default **false**): no custom name and not visible on player mirrors (`clear-custom-name`), mob mirrors drop the name `transfer::mobs` copied. The description cannot be hidden natively (no setter; the host reads `hide_description` only from NBT at load or `/data merge`, which re-reads the whole entity and posts command feedback), so the per-viewer metadata packet now always removes it: with the skin when skins are on, alone otherwise (`mannequin_label_metadata`), to the viewers **and every other player of the world within 64 blocks** (the client's name-tag range; a mirror is a real entity everybody in range sees), sleeping stand-ins included. Mirrors are recognised by their custom-data tag, never by name. | run: `mirrors_players` (name false, name visible false, description false: it was true from the spawn metadata and turns false within 0.1 s), `mirrors_names`; unit `mirror_names_are_off_by_default_and_old_files_still_load`, wire golden bytes |
| Names on, skins off | The name shows, the label is still removed by the label-only packet. | code (same path as skins on) |
| Existing configs | A file without `names` loads without a warning and gets `false`; the comment of `heads` no longer says the custom name is the player's name. | run: unit test |
| A mirror whose chunk was unloaded when its viewer left | Found while testing: the removal could not find it, the chunk saved it, and when the viewer came back the saved mirror reappeared next to the new one (with the host's label) until the 200-tick sweep. Such mirrors are now remembered and looked for at their last position every 5 ticks while a player is within 128 blocks (one box query each, 8 per call, 120 looks at most), and removed as soon as their chunk is back. | run: `mirrors_players` failed once on the duplicate before the fix (two mannequins after "away and back") and passes after it; code |

### 8.7 Teleport allowed worlds (added phase)

Some plugins park a player in another world for a moment and bring them back (a skin plugin
reloading the player's skin is the case that started this: it moves the player to its own world and
back to the same spot). Before this phase the isolation guard refused that hop for an occupant
("You cannot teleport out of a jar."), so the other plugin failed. Now a hop from a jar into a
**teleport allowed world** is a *trip*: the session is suspended, not ended, and the only way the
trip may end is back into the jar (cell) it started from.

Pure parts in `wiaj-core/src/trip.rs` (`Trips`, `world_allowed`, `leave`, `trip_move`, `validate`),
glue in `src/interior/trip.rs`, the guard in `src/listener/isolation.rs` (`trip_verdict`).

**Config.** `[isolation] teleport-allowed-worlds = ["pumpkinskins_limbo"]`. A file without the key
loads without a warning and gets the default.

**The form the guard sees.** The key of `crate::worlds::key_of(world)`: the bare world name when it
is unique on the server (a plugin's own world such as `pumpkinskins_limbo`), `name|dimension` when
several worlds share a name (the vanilla three: `world|minecraft:overworld`,
`world|minecraft:the_nether`, `world|minecraft:the_end`). A bare shared name in the list means the
overworld of that name (`world_key::canonical`). The guard logs the key at debug level on every trip
start and refusal, so an admin can copy it from the log.

**Default.** `["pumpkinskins_limbo"]`: the one plugin known to do this. The entry is inert where no
such world exists, and even where it exists a trip can only end in the jar it left, so the default
opens no way out.

| Question | Decision | Proof |
|---|---|---|
| Other destinations from the allowed world | **Refused, not a complete exit.** A teleport from the allowed world to anywhere but the trip's jar (another cell, the main world, the jar's outside) is cancelled and the player is brought back to the session's spot on the next tick with "You cannot teleport out of a jar." An exit there would make every listed world a door out of every jar (items and the player out, isolation bypassed). A hop to another allowed world is a hop of the same trip. | run: bot `teleport_allowed` (park_elsewhere: refused, back in the jar, message once); unit `a_trip_only_ends_in_the_jar_it_started_from` |
| An unlisted world | The old guard: refused with the denial message, no trip. | run: `teleport_allowed` (park_unlisted) |
| The jar's own outside world listed | Not known at config load (each jar stands somewhere else), so refused at runtime: a hop from a jar into the world it stands in is no trip, the old guard refuses it. | unit `only_an_occupant_going_to_a_listed_world_other_than_its_jars_starts_a_trip`; code |
| The interior world listed | Dropped at config load with a warning (a "trip" into the interior world would be a hop between jars). Blank entries likewise; duplicates collapse. | unit `teleport_allowed_worlds_default_override_and_rejections`, `the_interior_world_and_blanks_are_rejected` |
| The return never comes | Each trip has a deadline of 200 ticks (10 s, `TRIP_TIMEOUT_TICKS`). A player still in an allowed world then is brought back to the session's spot with a warning in the log; if that teleport fails, the player is stranded like a session that cannot be restored (fallback position, "could not restore" message). | run: `teleport_allowed` (park_never: back after 10.1 s, log line) |
| The other plugin fails or errors | Same as "never comes". | code (same path) |
| Disconnect on a trip | The trip ends at quit; the session is kept (as for any occupant who quits) and the rejoin restore puts the player back into the jar, wherever the server put them on join. | code (`restore_session`, the same path `session_restore_*` scenarios run) |
| Death in the allowed world | Counts as a death inside the jar (the session is still there: the respawn guard puts the player back into the jar as for any death inside); the trip ends. | code |
| Server stop, crash | Trips are not persisted; the session is, and the rejoin restore brings the player back into the jar on the next join. | code |
| Two trips in a row | Each is a trip of its own; a second start while one is running keeps the first spot. | run: `teleport_allowed` (two round trips); unit `trips_keep_the_first_spot_and_expire` |
| The jar destroyed meanwhile | Destroy ends the session and moves the player out with its own permitted teleport; the trip has no session any more and is forgotten (`suspended_jar` needs the session). A later return of the other plugin into the old cell is a teleport of a non-occupant into the interior world and refused by the old guard. | code |
| The jar picked up, placed elsewhere, recalled | The cell does not move: the return lands in the same cell. | code |
| The jar combined meanwhile | The combination rewrites the session (new cell, new position). The other plugin returns the player to the old coordinates, which are no longer the jar's cell → refused, and the player is brought back to the session's (new) position. | code (`trip_move` Return only when the destination is the trip's jar; tick uses the session's position) |
| Spectator (watching from inside) at trip start | A spectator recovery is not a session: no trip, the old guard (the spectate code ends the watching first). Vanilla spectator *game mode* inside a jar: an ordinary occupant, the trip works. | code |
| Carried jar | Works the same: the cell is in the interior world wherever the item is. | code |
| A non-occupant goes there and tries to enter a jar | No trip, nothing changes: the normal guard (no teleport into the interior world), entering only through a portal. | run: `teleport_allowed` (non-occupant: no trip line, no message) |
| Items or oneself out | Nothing leaves: the trip only ends in the jar, and items the player carries come back with them. An item dropped in the allowed world stays there, as anywhere the player may drop items; the allowed world is the admin's choice. | run (player); code (items) |
| A deferred action pending (entry pending window, delayed restore) | The trip is allowed; the session code sees the player as inside during the trip, so the pending window and the restore behave as if the player had not left. | code |
| Transfer and portal logic on the hop | Transfer remembers previous positions per world, so a hop between worlds is never a portal crossing; portals are not touched. | code; run: no transfer line in `teleport_allowed` |
| No denial message, no join/leave side effects | The allowed hop is let through before the denial; the leaving code (`sync_player_now`, the session loop) keeps the session while `suspended_jar` holds. No exit message, no time/weather reset, no lore change, no "left jar" log. | run: `teleport_allowed` (`expect_no_chat` of the denial, own time kept, `/jar exit` works after) |
| `isolation.teleports = false` | No guard at all: a trip still starts (so the session survives the round trip), and a move elsewhere simply ends the trip there; the session code then handles the player as one who left. | code |

**Each piece of session state on a trip.**

| State | On a trip |
|---|---|
| Session record (jar, position, fallback, pending) | Kept unchanged; the session loop skips the player while suspended (no position update, so the position stays the spot left). |
| Fallback position | Kept (used only if the return fails). |
| Occupied mark of the jar | Kept (`currently_occupied` is filled from the trip), so the jar is not "empty" for combine, pick-up rules, mirrors and the lore. |
| Lore of the jar item | Unchanged (it depends on the occupied mark). |
| Time and weather of the outside (§8.5) | Not reset on the way out (the player is still an occupant). The client's own level change clears its weather; Pumpkin sends no time or weather on a world change (UPSTREAM W6). On the return `run_after_transition` invalidates the player's environment cache, so the jar's outside time and weather are sent again at once. |
| Interior preview (the outside seen from inside) | Detached by the world change (its viewers must stand in the interior world) and sent again after the return. |
| The occupant's miniature in the jar (Dir::Out mirror) | Kept at the spot the trip started (`trip::position`), not removed and re-created. |
| Giant mirrors the player saw inside | Removed for the player by the world change, re-sent on return. |
| Isolation bookkeeping (permits, last good positions) | Untouched. |
| Game mode | Untouched. |
| Spectator recovery | n/a (not a session; see the table). |
| Voice routing | The zone of a player comes from the session (`topology::body_of`), so during the trip the player stays in the jar's voice zone; at most 10 s, and the alternative (dropping and re-adding the routes) would cost two route updates per hop. |
| Distant Horizons | A world policy of the interior world, nothing per player: unaffected. |
| Transfer previous positions | Per world: no false crossing. |
| Deferred jobs of the player | Run as for an occupant (the player is one). |

### 8.8 The miniature without gaps (added phase)

Java (`PS:986`) shrank each cube by `e = 0.0005` on each side: `translation = -0.5 + x/S + e`,
`edge = 1/S - 2e`, so two neighbours are `2e` apart and a real client shows a dark grid. Now
(`wiaj-core/src/preview/transform.rs`, `exterior_block_transform`): grid line `i` at `e + i·(1-2e)/S`,
cube `x` from line `x` to line `x+1`.

| Question | Decision | Proof |
|---|---|---|
| Exact sharing or a tiny overlap | Exact sharing. Both ends of a cube come from the same function (`edge = line(x+1) - line(x)` in `f32`), so the client's `t + edge` differs from the neighbour's `t` by at most one ulp (~6e-8 block, far below a pixel). An overlap would put a neighbour's face inside the cube: invisible for opaque cubes, but visible through translucent ones and a source of z-fighting between two same-facing faces once rounding makes them coplanar; it buys nothing. | unit `neighbouring_cubes_share_faces_for_every_scale_and_size` (scales 1–32, 9·S cubes, |gap| < 1e-6) |
| Coincident inner faces (block displays do not cull neighbours) | The two faces on a shared plane point in opposite directions; back-face culling draws only the one facing the viewer, so there is nothing to z-fight. Glass, stained glass, leaves (cutout) show their inner faces exactly as with the gap; fluids are not drawn by a block display. | code (render types cull back faces); real-client item in `docs/TESTING.md` |
| The glass | The outermost cubes stay `e` inside the jar block, as in Java: no z-fighting with the glass. | unit `exterior_grid_is_shrunk_as_a_whole` |
| Combined jars | The step is per jar block, so each further part adds `2e` of drift; the far end of the largest jar (9 parts) ends `17e` = 0.0085 block inside its glass. A step computed from the whole jar's size would remove the drift but make the cube size depend on the jar's size (a combine would resize every cube); not worth it at 0.14 texels. | unit (far inset between `e` and `17e`) |
| Portal face display | Unchanged (its own transform, 0.2–0.6 from the door plane, scale 1). | run: `preview_exterior` (portal positions) |
| Non-cubic scales | The scale is one integer per jar; all three axes use the same function. | code |
| Proof on the wire | Edge `(1 - 0.001)/32` = 0.0312188 for all 28 cubes (tolerance 2e-5, Java's 0.03025 fails it), gold and emerald two cubes apart = exactly two edges (0.0624375, tolerance 3e-5; Java 0.0625). | run: `preview_exterior` 51/51 |

### 8.9 Nobody arrives inside a block (added phase)

Pure search in `wiaj-core/src/arrival.rs` (`find` over an abstract `Blocks` source), glue in
`src/interior/arrival.rs` (snapshot source, live source, outside-cache source), used by
`policy::teleport` (every plugin teleport of a player not in spectator mode), by the entries
(`service::entry_point`), the exits (`service::exit_point`), the session restore, the spectator
return, the respawn target, mobs (`transfer::mobs::destination`) and items
(`transfer::items::deliver_drop`).

**Every way something is placed in or out of a jar** (read from the code at `d16d8ae`):

| Way | Point used before | Could land in a block | Now |
|---|---|---|---|
| Portal right-click entry (`interior::enter`) | `entry_location`: on the door column's centre line, 1.5 inside the door wall, feet 0.1 above the floor | yes (a build by the door) | search from that point; nothing free: refused with "There is no free place to stand in this jar." |
| Walk-in (`transfer.players`) | `inside_destination`: 0.55 inside the door wall, floor + 0.05 | yes | the same `entry_point`; nothing free: not entered, the message at most once per transfer cooldown |
| `/jar admin enter` (`force_enter`) | `entry_location` | yes | search; nothing free: the entry point as before, with a warning (the admin may have come to clear the jar) |
| Rejoin restore (relog, crash, server stop) | session position if inside the cell, else `entry_location` | yes (built over meanwhile) | search from it; nothing free: as before, with a warning |
| Return from a teleport allowed world, isolation bounce, void rescue, combine relocation | session position / same spot in the new cell | yes | through `policy::teleport` |
| Respawn inside a jar (spawn-location event and the corrective teleport) | bed point inside the jar, else `entry_location` | yes | search in `respawn_target`, so both computations agree |
| Spectator start (inspect, follow, carrier follow) | camera positions | no: the player is in spectator mode (no collision) | unchanged (`policy::teleport` skips spectator-mode players) |
| Spectator end (`restore_with`) | the saved spot inside the jar, else the fallback outside | yes | searched explicitly (the player is still in spectator mode during that teleport, the mode is restored after it) |
| `/jar exit`, right-click on the exit wall | `exit_location`: 1.5 out of the door block's centre, feet + 0.2 (the clogged check reads only the feet block) | yes (a block at head height, a slab, lava) | `exit_point`: search around it; nothing free: "The jar door is clogged." |
| Walk-out | `outside_destination` | yes | `exit_point`; nothing free: stays inside |
| `/jar admin exit`, teleport redirect, foreign arrival | `real_world_anchor`: top centre of the jar, or the carrier | yes (a block on the jar) | through `policy::teleport` |
| Destroyed jar eviction, stranding at the fallback | `exit_location` / fallback | yes | through `policy::teleport` |
| Stray return, default spawn | world spawn | rarely | through `policy::teleport` |
| Recall, `/jar back` | move the jar item, never a player | n/a | n/a |
| Mobs through a portal | `inside_destination` / `outside_destination` with the mob's width | yes (suffocation) | search with the mob's own width and height; nothing free: the mob does not go through |
| Items through a portal (`deliver_drop`) | door + 0.4 inside / the outside destination | yes | search with a 0.25 box and no floor needed; nothing free: as before |
| Selftest park (raw `player.teleport`) | test tool | n/a | unchanged |

| Question | Decision | Proof |
|---|---|---|
| Suitable | The body's box (player 0.6 x 1.8; a mob's own size; an item 0.25) overlaps no collision box of any block (the server's collision shapes per state: slabs, carpets, snow layers, open trapdoors, fences 1.5 high, doors, all by shape, no name list); every block it touches is inside the jar's room (`CellGeo::contains_block`: never the barrier, never another cell) or, outside, within 3 blocks of the point; no touched block (box grown by 0.01, for a cactus) and no block stood on is a hazard; with a floor (players, mobs) a collision top at most 1 block under the feet (the barrier floor is the room's floor). | unit tests `a_free_intended_point_is_kept`, `a_slab_floor_is_stood_on` (slab, fence, carpet), `hazards_are_avoided_and_the_list_is_small`, `unknown_blocks_and_the_room_bounds_are_respected` |
| Hazards | The server gives no "hurts" property; the list is small and tested: lava (and lava cauldron), fire, soul fire, lit campfires, magma, cactus, sweet berry bush, powder snow, wither rose, nether and end portals, end gateway. Water (and waterlogged blocks) is fine: a flooded room is entered in water, as before. | unit |
| A one-block crawl space, a room full of water | Refused / accepted. | unit `a_one_block_crawl_space_is_refused`, `a_room_full_of_water_is_entered_in_water` |
| Search order | The intended point if suitable (a free room changes nothing: every scenario keeps its positions). Else column centres in Chebyshev rings around the start column (a square spiral from the centre), every collision surface of a column as a candidate (feet 0.01 above it). Metric `dx² + dz² + dy²` (column offset in blocks, feet height difference); the search stops when a ring cannot beat the best (`r² > best`). Ties: higher feet (on a build rather than under it), then `dx² + dz²`, then the angle from +x. Deterministic. | unit `the_search_is_deterministic_and_nearest_first`, `only_a_single_free_column`, `a_free_spot_only_above_or_only_below` |
| Start point per way | The point each way used before (table above): for the portal it is just inside the door facing inward, so the spiral finds the free spot nearest the door, not the centre; for the admin entry and a restore it is the entry point / the remembered spot. | code; run `safe_arrival` |
| Cost | Inside: the jar's snapshot (plugin memory), no host call per block; block shapes from `get-block-state-by-id` once per state id for the life of the plugin; at most 20 000 lookups per search (a free spot is usually found in the first ring: a few dozen). Outside: live `get-block-state` (the shapes come with it), at most 96 per search; with the chunk not loaded, the jar's outside cache (plugin memory, the 20 000 bound). | unit `the_budget_bounds_a_fully_solid_large_room` (a fully solid 144 x 16 x 144 room stops at the budget with `exhausted`, reads ≤ 20 000) |
| Budget ends | The best candidate found so far; none: like "nothing free" (with "within the search budget" in the log). A spot beyond ~16 blocks from the door of a fully built-over giant jar is not looked for. | unit |
| Nothing free at all | Ordinary entries are refused with a message (the player stays outside, nothing is lost); the admin entry and every move that cannot be refused (restore, return, respawn, rescue, relocation, eviction) use the intended point as before, with a warning; an exit counts as a clogged door. No block is ever changed. | run `safe_arrival` (portal refused, admin entry on the entry point) |
| Snapshot stale | Where a chunk of the room is loaded **and** materialized (somebody is inside), the blocks the chosen body touches are read live once; a difference (a block placed since the last scan) goes back into the search (at most 4 rounds). Unloaded chunks: the snapshot is what they will be built from. | code |
| Outside chunk not loaded | The player is usually inside the jar, so the outside chunks are unloaded and live reads return air: the jar's outside cache (the copy the view of the outside is drawn from, refreshed by every entry and block change while loaded) is read instead; no cache: unchecked, as before. | run `safe_arrival` step 3 (log "checking against the outside cache") |
| A block placed between the check and the teleport | The teleport is detached and runs within the tick; the remaining window is accepted. | code |
| Several players in the same tick | They may share a spot (players do not collide). | code |
| Riding / with passengers | The player's own box; mobs with a vehicle or passengers never go through a portal (unchanged rule). | code |
| View direction | The intended yaw and pitch are kept. | run (positions only) |
| Guards | Inside, candidates are only in the same jar's room, so the isolation guard resolves the same jar; the box never crosses the door plane (the walk-through transfer needs a crossing). Outside, within 3 blocks of the door point, never in the interior world. | run `safe_arrival`, regressions |
| Combined jars | The room is the jar's own assembly; the joints are open, other cells are walls. | code (`contains_block`) |
| A jar standing in the air | The exit first looks for a spot with a floor; with no floor within reach it accepts a fall (as before) rather than locking the player in. | code |
