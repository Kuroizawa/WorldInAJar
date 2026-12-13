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
