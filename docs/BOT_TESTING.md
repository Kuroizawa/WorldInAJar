# In-game tests with a headless bot player

`scripts/bot-test.sh` runs scripted scenarios with a real (headless) Minecraft Java client against
a throwaway Pumpkin server that has the plugin loaded. It covers the player-driven code paths that
`/jar selftest` and the unit tests cannot reach: placing, clicking faces, walking through portals,
breaking jars, item pickups, deaths, relogs, combining and detaching.

```
scripts/bot-test.sh                       # build plugin + bot, run every scenario
scripts/bot-test.sh jar_portal            # one scenario (name or path of a .scn file)
scripts/bot-test.sh --no-build -v jar_combine   # reuse the last build, echo the transcript live
```

The script **fails loudly when a build fails** (exit status 2, `BUILD FAILED: <what>`, the tail of the
cargo output and the full log in `target/bot-plugin-build.log` / `target/bot-bot-build.log`) and always
rebuilds when a source changed: the working tree is synced to `target/bot-src` by content (`rsync -c`, no
modification times), so cargo's fingerprint sees every edit, including a revert to an older file.

Exit code 0 means every assertion passed **and** the server log has no `ERROR`, panic, wasm trap or
`store failed` line. Output: one `PASS`/`FAIL` line per assertion, a `SUMMARY` per scenario, then
the server-log check.

| File | Content |
|---|---|
| `target/bot-server/results/<scenario>.report` | the PASS/FAIL lines |
| `target/bot-server/results/<scenario>.transcript` | everything the bot did and received (chat, teleports, world changes, inventory, item entities, pickups, nearby block updates), time-stamped |
| `target/bot-server/results/<scenario>.server.log` | the full server log, plugin `DEBUG` lines included |
| `target/bot-server/results/<scenario>.errors` | the offending log lines when the server-log check failed |
| `target/bot-server/server.log` | the server log of the last scenario |

## How it works

- **Server.** For every scenario the script recreates `target/bot-server/` from `run/pumpkin` and
  `run/pumpkin.toml` (only read). The toml is rewritten: Java on `127.0.0.1:${BOT_PORT:-25600}`,
  `online_mode = false`, `encryption = false`, authentication, Bedrock, query, management and LAN
  broadcast off, `allow_flight = true` (the bot has no gravity, see Limitations),
  `spawn_protection = 0`, `use_tty = false`, no log file. The world and `plugins/data` start empty.
  `RUST_LOG=info,pumpkin_wasm_host::logging=debug` makes the plugin's `debug!` lines visible (the
  host re-emits plugin logs under that module since Pumpkin 0.3.0; `pumpkin_wasm_host_common` before)
  (override with `BOT_RUST_LOG`). Console commands go through a FIFO (`target/bot-server/console`).
  The script refuses to start when the port is taken, and a `trap` stops the server and the bot on
  any exit (also Ctrl-C). It never touches `run/` (beyond reading two files), `playtest/` or ports
  25565/25570, so it can run beside the playtest server and a smoke run.
- **Plugin build.** The working tree (tracked + untracked, not ignored) is copied to
  `target/bot-src/` and built there with `CARGO_TARGET_DIR=target/bot-plugin`; the main checkout's
  `target/` dirs are not used, so a build in progress elsewhere is not disturbed.
- **Bot.** `tools/wiaj-bot/` is a small Rust client (own workspace, host target, built into
  `target/bot-build/`). It depends on `pumpkin-protocol`, `pumpkin-data`, `pumpkin-util` and
  `pumpkin-nbt` from git at tag `0.3.0+26.4-26.70` — the same source as `.reference/pumpkin-0.3`
  and the `run/pumpkin` 0.3.0 server (1.3.0; 1.2.0 used commit `f8a6960`) — so packet ids and
  layouts always match the server (protocol 778). The first build downloads the vanilla 26.4
  server jar once (pumpkin-data's build script, into the
  cargo git checkout) and takes about a minute; later builds take seconds.

### What Pumpkin's own `tools/pumpkin-headless-client-bot` provides (f8a6960), and what was added

The upstream tool is a test runner, not a reusable client: it starts an **in-process** `Server`
(temporary world, no plugins, compression/encryption off, keep-alive 600 s) and drives it with
`server.tick()`. Its `HeadlessBot` can only:

| Capability | Upstream bot | wiaj-bot |
|---|---|---|
| Handshake/login/configuration (offline, protocol 777) | yes | yes (+ config keep-alive, ping, code of conduct) |
| Compression (`SetCompression`) | no (server must disable it) | yes |
| Keep-alive replies | no (kicked after `keep_alive_time` on a real server) | yes |
| Teleport confirmation | first one only | every one (relative flags handled), then a move packet, `player_loaded` after each world change |
| Chunk-batch acknowledgement, play ping/pong | no | yes |
| Move | `move_to` (position only) | `move`, `walk` (interpolated, stops on a server teleport), `look`, `look_at` |
| Chat commands, reading chat/system/action-bar/title text | no | yes |
| Sneak / sprint / jump input, hotbar slot | no | yes |
| Use item on block face (aims at the face first), use item, break block (survival dig), drop (Q / Ctrl-Q), swap hands, click container slots, respawn | no | yes |
| Own position, world changes, health, deaths, inventory (with item name, lore, custom data), item entities (spawn, movement, removal), pickups, block updates | no | yes |
| Every entity the server spawns for it, by type (spawn / remove log, duplicate-spawn detection), and the **strict** decoding of `block_display` metadata (index, serializer id, value: block state, translation, scale, ...) | no | yes (plan 09) |
| Every non-display entity the server spawns, removes, moves (relative moves, position syncs) and its `minecraft:scale` attribute (Update Attributes); the profile entry (index 17, serializer 41) of a mannequin's metadata | no | yes (plan 10) |
| The game mode (login packet, respawn packet, every game-event "change game mode") and the last `CSetCamera` entity id with the packet count | no | yes (plan 11) |
| Two bots in one run (companion scenario, see "Two bots") | no | yes (plan 11) |
| Disconnect / reconnect as the same player (offline UUID) | no | yes |

Nothing of `pumpkin-headless-client-bot` itself is used; wiaj-bot reuses its approach and the
protocol crates.

## Writing a scenario

Scenarios live in `tools/wiaj-bot/scenarios/*.scn`; every file there is run by default. One step
per line, `#` starts a comment, arguments are whitespace separated, `"double quotes"` group words.
Steps run in order; the first failing assertion stops the scenario unless the step is prefixed with
`soft` (then it is counted as a failure and the scenario continues).

**Coordinates** (`<pos>`): `x y z` where each value is absolute (`-533`) or relative to the
**anchor** block (`~`, `~-2`, `~0.5`), or one token `$name` / `$name:dx,dy,dz` for a position saved
with `save_pos` (plus an offset). `anchor` sets the anchor to the block that contains the bot's feet
(at the start: the spawn block). Block arguments are floored. Placeholders: `{bot}` (bot name),
`{ax} {ay} {az}` (anchor), `{var}` from `capture_chat`.

**Durations**: `20t` (ticks, 50 ms), `500ms`, `2s` or a plain number of seconds.

Actions:

| Step | Meaning |
|---|---|
| `console <command…>` | run a server console command (e.g. `console op {bot}`) |
| `cmd <command…>` | run a chat command as the bot (no leading slash needed) |
| `wait <dur>` | sleep |
| `anchor` / `save_pos <name>` | set the anchor / remember the current position |
| `move <pos>` | set the position in one packet (no collision checks) |
| `walk <pos> [blocks per tick=0.2]` | walk in a straight line, one move per tick, facing the direction; stops early when the server teleports the bot |
| `look <yaw> <pitch>` / `look_at <block>` | turn |
| `sneak on\|off`, `sprint on\|off`, `jump on\|off` | input flags |
| `hotbar <0-8>` | select a hotbar slot |
| `hotbar_find <text> [3s]` | select the hotbar slot whose item description contains `<text>` (FAIL when none): the server auto-collects stray drops, e.g. decaying leaves of the random-seed world, into the first free slot, so a returned item does not always land in slot 0 |
| `use_on <block> <face> [cursor=x,y,z] [hand=off]` | right-click a face (`down up north south west east`): looks at the face centre (or `cursor`, 0..1 in the block) first, as a client does; the face sent is `<face>` (the plugin uses the face of the event since 1.3.0, no ray trace); `hand=off` clicks with the off hand |
| `use_item` | right-click the air |
| `break <block> [face=up] [ticks=12]` | survival digging: start, wait, finish (glass by hand needs ~7 ticks) |
| `drop [stack]` | Q / Ctrl-Q with the held item (the bot predicts the removal locally, like the vanilla client) |
| `swap_hands` | F |
| `click <window> <slot> [button=0] [mode=0]` | container click (window 0 = own inventory: 36–44 hotbar, 9–35 main, 45 off hand; modes 0 pickup, 1 shift, 2 swap, 4 throw, 6 pickup-all) |
| `click_item <text> [button=0] [mode=0]` | a click in the own inventory (window 0) on the first slot whose item description contains `<text>` |
| `click_window <slot> [button=0] [mode=0]` | a click in the **open container window** (the last Open Screen packet; FAIL when none is open), same modes as `click` (plan 12) |
| `close_window` | Esc on the open container window: sends Close Container and forgets the window (plan 12) |
| `truncate <var> <len>` | keeps the first `<len>` characters of `{var}` (a UUID captured from a longer chat line: 36) |
| `respawn` | the respawn button after a death |
| `disconnect` / `reconnect [delay=1s]` | quit / quit and join again as the same player |
| `pickup [radius=6] [timeout=5s]` | walk onto the nearest item entity that appeared since the last `mark`, following it, until the server reports this bot picked something up (PASS/FAIL) |
| `mark [label]` | move every "seen since" cursor (chat, item entities, pickups, world changes, deaths, server log) to now; with a label also remember the entity spawn/remove position for `expect_entity_spawns_between` |
| `print_state`, `echo <text>` | write the bot state / a note to the report |

Assertions (all poll until they hold or the timeout, default in brackets, runs out):

| Step | Passes when |
|---|---|
| `expect_chat <text> [5s]` | a chat/system/action-bar/title message containing `<text>` arrived after the chat cursor; the cursor moves past it, so consecutive `expect_chat` must follow the arrival order |
| `capture_chat <var> <prefix> [5s]` | like `expect_chat`; the text after `<prefix>` becomes `{var}` |
| `expect_no_chat <text> [2s]` | no such message arrives during the duration |
| `expect_inv <text> [5s]` / `expect_no_inv <text> [5s]` | an inventory item's description (`key xN name="…" lore=[…] data={…}`) contains / no item contains `<text>` |
| `expect_slot <slot> <text\|empty> [3s]` | window-0 slot content |
| `expect_window <title text> [5s]` | a container window whose title contains the text is open and its content packet arrived (plan 12) |
| `expect_window_slot <slot> <text\|empty> [3s]` | slot of the open container window (the container part first, then the player's inventory: slot 54+ in a 9x6 window) |
| `expect_no_window [3s]` | no container window is open (the bot sent Close Container, or the server did) |
| `expect_window_opens <n> [3s]` | at least `n` Open Screen packets arrived since the last `mark` |
| `expect_held <text> [3s]` / `expect_held_empty [3s]` | the selected hotbar slot |
| `expect_gamemode <survival\|creative\|adventure\|spectator> [5s]` | the bot's game mode (login packet, respawn packet or a game-event "change game mode") is that mode; the failure lists every change seen |
| `expect_camera <self\|other> [5s]` | the last `CSetCamera` of the server names another entity (`other`: a spectator locked onto someone) / the bot itself or nothing (`self`) |
| `expect_dimension <minecraft:overworld\|minecraft:the_nether\|minecraft:the_end> [5s]` | the dimension type named by the last respawn / world-change packet (the interior world is an overworld-type world, so leaving a nether jar must show `the_nether`) (plan 13) |
| `expect_world_change [5s]` / `expect_no_world_change [2s]` | a respawn/world-change packet arrived / did not arrive since the last one consumed |
| `expect_near <pos> <radius> [5s]` / `expect_far <pos> <distance> [5s]` | distance of the bot's position |
| `expect_item_entity <pos> [radius=4] [5s]` | a new item entity spawned within the radius |
| `expect_pickup [5s]` | the server reported this bot collecting an item entity |
| `expect_block <block> <name> [3s]` | the last block update received for that block names `<name>` (only changes after the chunk was sent are seen) |
| `expect_log <text> [5s]` / `expect_no_log <text>` | a server-log line after the log cursor contains / no line contains `<text>` |
| `expect_dead [5s]`, `expect_health <min>`, `expect_connected [wait]` | death, health, still connected |
| `expect_entities <type> <cmp> <n> [within <radius> of <pos>] [timeout]` | the number of live entities of `<type>` (`block_display`, `item`, ...; `<cmp>` is `== != >= <= > <`) that the server spawned for the bot and did not remove holds, optionally only those within a radius (block displays are located by the minimum corner of their drawn box). Fails at once when a malformed block-display packet or a duplicate block-display spawn was seen |
| `expect_entity_spawns_between <label_a> <label_b> <type> <cmp> <n>` | the number of spawn packets of `<type>` that arrived between the `mark <label_a>` and `mark <label_b>` points |
| `expect_display_scale ≈ <v> [tol=0.0005] [count=<n>]` | live block displays whose scale is `<v>` on all three axes (default scale 1): exactly `n` of them with `count=`, else at least one (`~=` works instead of `≈`) |
| `expect_display_block <block> <cmp> <n> [timeout]` | the number of block displays whose decoded block state is `<block>` (`stone`, `minecraft:gold_block`) |
| `expect_display_pos <block> <pos> [tol=0.002]` | the single display of `<block>` has its box minimum corner (spawn position + decoded translation) at `<pos>` |
| `expect_display_offset <blockA> <blockB> <dx> <dy> <dz> [tol=0.001]` | the minimum corner of the single display of B minus that of A |
| `expect_entity_scale <type> <v> [tol=0.001] [count=<n>] [within <radius> of <pos>] [timeout]` | live entities of `<type>` whose `minecraft:scale` attribute (Update Attributes) is `<v>`: exactly n with `count=`, else at least one |
| `expect_scale_seen <type> <v> [tol=0.001] [timeout]` | the server has sent scale `<v>` for some entity of `<type>` (also one that was removed again) |
| `expect_entity_moves <type> <cmp> <n> [timeout]` | the live entity of `<type>` with the most position updates after its spawn has `n` of them |
| `expect_display_light <block\|*> <unset\|set\|block<op>K\|sky<op>K> <cmp> <n> [timeout]` | the number of live block displays of `<block>` (any with `*`) whose brightness override (metadata 16) matches: no override, any, or a block / sky level compared with `>= <= == > < !=` (plan 17) |
| `expect_daytime <ticks> [tolerance=200] [timeout]` | the day time the client shows (the last Set Time, advanced since it arrived, mod 24000) is within the tolerance of `<ticks>` (plan 17) |
| `expect_weather <rain\|thunder> <cmp> <level> [timeout]` | the client's rain / thunder level from the game events (0–1; `==`/`!=` with a 0.05 tolerance) (plan 17) |
| `expect_entity_meta <type> <field> <value> [all\|count=<n>] [timeout]` | live entities of `<type>` whose metadata says `<value>` for `<field>`: `name`, `name_visible`, `description` (`true`/`false`; never sent counts as false), `pose` (`standing crouching swimming fall_flying sleeping`), `flag:burning`, `flag:sneaking`, `flag:sprinting`, `flag:swimming`, `flag:invisible`, `flag:glowing`, `flag:gliding`; at least one, `all` of them, or exactly `n` (plan 17) |
| `expect_entity_profile <type> [count=<n>] [timeout]` | mannequins whose metadata carried a resolvable profile (the server's own default profile counts: the bot cannot tell it from the plugin's skin packet) |
| `expect_display_state <block[key=value,...]> <cmp> <n> [timeout]` | the number of live block displays whose decoded state is that block with at least the given properties (decoded with the server's own block tables) (plan 18) |
| `expect_display_box <block> <sx> <sy> <sz> [tol=0.001] [timeout]` | every live block display of `<block>` (at least one) has this scale (plan 18) |
| `expect_quad <water\|lava\|AARRGGBB\|*> <cmp> <n> [light:<cond>] [timeout]` | the number of live fluid quads (text displays showing `" "` with a background) of that colour; `water` / `lava` are the default colours with the client's face shading (plan 18) |
| `expect_quad_box <pos\|@block:dx,dy,dz> <a> <b> <up\|north\|south\|west\|east> [tol=0.002] [timeout]` | a live fluid quad faces `<face>`, is `a` wide and `b` high, its lower-left corner (seen from the side it faces) at `<pos>`; `@block:` is relative to the minimum corner of the single display of that block (plan 18) |
| `edit_sign <x y z> <front\|back> "<l1\|l2\|l3\|l4>"` | right-clicks the sign with an empty hand (Pumpkin accepts a sign update only from the player it opened the editor for), then sends the sign update for that side (plan 18) |
| `expect_text <cmp> <n> "<l1\|l2..>\|*" [light:<cond>] [timeout]` | the number of live text displays (not fluid quads) whose plain text, as trimmed lines without the trailing empty ones, is the given one (plan 18) |
| `expect_text_color "<#RRGGBB>" <cmp> <n> [text=<l1\|..>] [timeout]` | the number of text displays whose root colour is that one (quote it: a token starting with `#` is a comment) (plan 18) |
| `expect_display_rotation <qx> <qy> <qz> <qw> [tol] [text=<l1\|..>] [timeout]` | a live display has this left rotation (`q` and `-q` are the same turn); with `text=`, a text display with that text (plan 18) |
| `expect_text_at "<l1\|..>" @<block> <px> <py> <pz> <sx> <sy> [tol=0.002] [timeout]` | a text display with that text is anchored at the block-local point `p` of the single display of `<block>` (its minimum corner plus `p` times its box size) with the scale `(sx, sy)` times that size (plan 18) |
| `expect_item_display <item\|*> <cmp> <n> [timeout]` | the number of live item displays showing `<item>` (plan 18) |
| `expect_item_component <item> <profile\|banner_patterns\|pot_decorations\|context> "<text>" [timeout]` | a live item display of `<item>` whose component reads as `<text>`: the profile's name; `pattern/dye,...`; `back,left,right,front` with `-` for none; the display context ordinal (plan 18) |
| `expect_item_at <item> @<block> <px> <py> <pz> <qx> <qy> <qz> <qw> <s> [tol=0.002] [timeout]` | an item display of `<item>` anchored at the block-local point `p` of the single display of `<block>`, left rotation `q` (or `-q`) and scale `s` times the box size (plan 18) |

**Scenario headers** (read by `scripts/bot-test.sh` before the server starts, comments for the bot):

| Header | Effect |
|---|---|
| `# config: jar.last-holder-minutes=0.05` | the dotted key and TOML value are written to the throwaway server's `plugins/data/WorldInAJar/config.toml` (strings need their quotes: `# config: interior.world="x"`); every key not named keeps its default. One line per key. |
| `# file: jars.json=fixtures/back_pages_jars.json` | copies a fixture (path relative to the scenario's directory) to `plugins/data/WorldInAJar/<name>` before the server starts, e.g. a pre-seeded repository. The fixtures of plan 12 name the default bot (`BOT_NAME=WiajBot`). |

| `# tree: plugins/data/WorldInAJar/cells=fixtures/padding-era/cells` | copies a whole fixture directory (path relative to the scenario's directory) to a path relative to the throwaway server's directory, recursively; used for the region files of a saved interior world (`# tree: world/world_in_a_jar=fixtures/padding-era/world_in_a_jar`) and the `cells/` folder. |
| `# wild-mobs: on` | keeps mob spawning and the animals of the spawn area. Without it the script runs `gamerule spawn_mobs false` and `kill @e[type=!player]` on the console before the bot joins: Pumpkin 0.3.0 spawns animals with new chunks and over time (`natural_spawner.rs:630`), and one standing on a block the scenario uses blocks a placement or is picked by an `@e[type=...]` selector. |
| `# plugins: gourdperms` / `# plugins: path/a.wasm path/b.wasm` | extra plugins copied next to ours (`$BOT_PLUGINS` does the same for every scenario). `gourdperms` builds GourdPerms from a copy of `.reference/gourd-perms` into `target/gourd-perms/` (own Cargo project, `[workspace]` appended to the copy, never inside `.reference/`) and reuses it while the sources are unchanged. A relative path is relative to the repository root; a missing file fails the run. (plan 13) |

Example (from `tools/wiaj-bot/scenarios/jar_lifecycle.scn`):

```
wait 1s                                   # let the spawn chunks arrive
console op {bot}
expect_chat "Made {bot} a server operator"
cmd gamemode survival
anchor
cmd fill ~-5 ~-1 ~-5 ~5 ~-1 ~5 minecraft:stone   # a flat, clear work area
wait 5t                                   # commands of one player may run out of order
cmd fill ~-5 ~ ~-5 ~5 ~4 ~5 minecraft:air
wait 10t
move ~0.5 ~ ~0.5
save_pos outside
cmd jar create
expect_chat "Created a blank World Jar."
use_on ~0 ~-1 ~-2 up                      # place the jar 2 blocks north (portal faces south)
expect_chat "Jar placed. Right-click the side facing you to enter."
mark
use_on ~0 ~ ~-2 south                     # right-click the portal face
expect_world_change
expect_far $outside 64
cmd jar admin info
expect_chat "Occupants: {bot}"
cmd jar exit
expect_world_change
expect_near ~0.5 ~ ~-0.5 2.5
mark
break ~0 ~ ~-2 south 12
expect_item_entity ~0.5 ~0.5 ~-1.5 4
pickup 6 5s
expect_inv "World in a Jar"
```

Tips: build a platform with `/fill` (spawn height differs between runs although the seed is fixed);
place jars relative to the anchor; save positions before teleports and compare with
`expect_near`/`expect_far` (interior cells are hundreds of blocks from spawn); use `capture_chat` to
get a jar id (`cmd jar admin info` then `capture_chat jar_id "Id: "`).

### Existing scenarios

| Scenario | Covers |
|---|---|
| `jar_lifecycle` | create, place, right-click enter, `/jar admin info`, `/jar exit`, break, item drop + pickup with lore, inventory clicks, Q-drop and pickup |
| `jar_portal` | per-phase tick timings (`jar selftest phases`), non-portal face ignored, walk-through enter and exit, right-click enter and inner-wall exit, teleport guard (`/tp` inside the interior world, `execute in … tp` out of it), death inside a jar → respawn inside, relog inside a jar, portal side remove / pick up / install on another face |
| `jar_combine` | two jars, sneak-attach on a face, enter the 2x1x1 jar, break → one combined item, re-place, sneak-break the part without the portal → detached jar item |
| `preview_interior` | the outside world seen from inside (plan 10): glass floor/ceiling, three panes and the portal, giant blocks (scale 32) at the exact offsets from the cell, a block behind a wall is culled, an unchanged scene sends nothing, the periodic rescan keeps the last scene while the outside chunks are unloaded, re-entering with nothing changed stops after the reads (`unchanged true`), re-entering after an outside block changed corrects the scene by a diff |
| `preview_interior_cold` | the persisted outside cache: a jar far from the spawn; the placement is captured and written (`outside capture of jar`, `outside cache of jar ... saved`); inside, the scene is lost (`jar reload`) while the outside chunks are unloaded and is **built from the cache** (`built from outside cache`: all marker blocks, the occlusion cull, scale 32, the exact translations of a live sample); a relog inside shows it again; a block changed outside while the bot stands next to the jar is captured (`tick(s), Stored`) and shows after the next scene loss; `jar selftest outside_drop` + `jar reload` = a jar that was never captured: surfaces only, `no outside cache` in the log, no chat, no error; out and in again recaptures |
| `mirrors_mobs` | mirrors (plan 10): `jar selftest mirror_demo` spawns a real cow whose scale attribute is 1/16, which moves 10+ times and is removed again; a cow through the portal, going in and out, picking the jar up and relogging leave no mirror entity behind |
| `preview_exterior` | the exterior miniature (plan 09): blank jar = portal face only; build inside (gold, emerald, glass, barrier, a 3x3x3 stone cube with an enclosed centre) → exit → exactly the visible blocks as scaled block displays with decoded block state, scale and translation; one spawn per display; static jar = no packets; portal face flips with metadata only; walk away → removed, back → shown once; break one block → 28; pick up → removed; re-place; relog → shown again without duplicates |
| `jar_combine_shell` | cell materialization (fix "attached cells of a combined jar have no barrier shell"): markers in two jars, the future combined cell's east edge generated as void (a `move` to its edge from inside a jar), attach, enter: the player is frozen then released (`frozen at chunk` / `released` in the log), `/jar selftest shell` finds the whole shell in all 8 chunks, `/jar selftest marker` finds both source markers at the mapped positions, `/jar selftest content` has nothing missing, and after leaving and re-entering everything is still there (the scanner did not erase the snapshot) |
| `jar_combine_legacy` | the same for a legacy cell (`/jar selftest legacy` right after the attach): void chunks get shell and content (`legacy=true shell_blocks=` in the log), a second "upgrade" after a player removed a block inspects the chunks, finds them fully shelled, writes nothing and does not resurrect the removed block |
| `spectate_inspect` | plan 11, one bot: shift-right-click (`click 0 36 1 1`) a jar item -> spectator mode (the game-mode event is observed), inside the interior, `/jar exit` -> body position and survival again, inspect again and fly out of the bounds (`walk` beyond the wall) -> automatic return, quit while inspecting in creative mode and rejoin -> restored on join with creative, once more after the clean-up; plan 14 E1: after every transition `expect_entities block_display >= 0` (fails at once on a duplicate block-display spawn) |
| `spectate_follow` (+ `spectate_follow.bot2`) | plan 11, two bots: A carries a jar that B is inside; B right-clicks the interior door wall -> spectator at A (`CSetCamera` on another entity, re-sent every tick), sneak -> back inside; A drops the jar -> B returned at once; B quits while following and rejoins -> restored on join; `/jar exit` while following; A places the jar -> B returned inside the placed jar; A quits while carrying -> B returned; no sleeping stand-in is left behind (`expect_entities mannequin == 0`); the follower costs at most 4 host calls per tick (`jar selftest phases`) |
| `jar_back` | plan 12, one bot, `# config: jar.last-holder-minutes=0.05`: `/jar back` before any jar is remembered; hold a jar -> the promotion log line after ~3 s (not before); the menu (name, three lore lines, a never-held jar is not listed); every click is cancelled (Ctrl-Q from the bottom inventory keeps the stack); recall of a placed jar (glass gone, item given, `Retrieved a world jar...`, the menu closes first, as in Java (plan 16 G4); opened again it shows `Loose as an item`); recall again from the inventory state (`/clear` finds exactly one, epoch 2); Esc, then normal inventory clicks; a stale copy given with `/give` (custom data without the epoch) is deleted by the carrier scan; the console `jar selftest` with a player online (`recall_container_strip`) |
| `jar_back_pages` | plan 12, one bot, `# file: jars.json=...` with 100 pre-seeded carried jars "Jar 001".."Jar 100": three pages, previous/next arrows and the `Page n of 3` indicator, clicks on the indicator / empty slots / the inventory do nothing, navigation back and forth, recall of a jar whose location is unknown (epoch 1, then 2: the item is replaced in place), `Your inventory is full.` for another jar with 2240 stones in the inventory while the held jar can still be recalled; every recall, refused or not, closes the menu (plan 16 G4) and the menu is opened again with `/jar back` |

### Plan 13 scenarios

| Scenario | Covers |
|---|---|
| `jar_nether` | world identity: a jar in the nether and one in the overworld at the same coordinates are two jars (`/jar list` shows `outside=world:…` and `outside=world_nether:…`); `/jar admin info` says `placed at world_nether`; entering shows the overworld-type interior, `/jar exit` returns to the nether (`expect_dimension`) or the overworld; breaking the nether jar leaves the overworld jar placed |
| `gourd_perms` | `# plugins: gourdperms`, a **non-op** bot: `/jar give`, `/jar list`, `/jar reload` denied (verbatim message) → `gp user <bot> permission set "WorldInAJar:give" true` → give works, list still denied → `"WorldInAJar:admin"` → list and reload work → `unset` → `"WorldInAJar:enter"` false blocks right-click entering (`You do not have permission to enter jars.`) → `unset` enters again. The node must be quoted for GourdPerms' quotable argument: in a scenario `"\"WorldInAJar:give\""` |
| `session_restore_gone` | `# file: sessions.json=…`: a session of a jar that does not exist, with a stored fallback in the nether: on join the player is moved to the fallback with `The jar you were in no longer exists.`; no restore on the next join; the give-up path of a restore (`jar selftest restore_giveup`) moves the player to its fallback with `Your jar could not be loaded. You were moved to a safe location.` |
| `session_restore_nofallback` | the same for an old session without a fallback: the player is moved to the world spawn |
| `items_styled` | `jar selftest styled_item`: a stick named `§aStyled Name` with lore `§cStyled Lore`; the bot reports the style color of name and lore (`name_color=Named(Green) lore_color=Named(Red)`): styling survives on master (UPSTREAM I7); the jar item stays plain like Java |
| `perf_idle`, `perf_jar_inside`, `perf_ten_jars`, `perf_two_bots` (+ `.bot2`), `perf_materialize` | the load cases of `docs/PERFORMANCE.md`: each prints `jar selftest phases` windows (`SELFTEST INFO phase_times / phase_max_us / counters`) and asserts `exceeds budget` never appears. Read the numbers from `target/bot-server/results/<scenario>.server.log` |

New selftest hooks used by scenarios: `jar selftest phases` (now also `counters: ticks=… packets/tick=… host_calls/tick=…`),
`restore_giveup`, `styled_item`. The bot's item description now ends with `name_color=` / `lore_color=` when a style
color is present.

### Plan 14 scenarios (voice, Distant Horizons, containment loops)

Headers: `# plugins: voiceplugin` builds the PumpkinVoice fork (`$PV_FORK`, branch `feat/addon-api`) into `target/voice-plugin/`;
`# plugins: dhplugin` builds the Distant Horizons support fork (`$DH_FORK`, branch `feat/dh-world-policy-api`, pnpm) into
`target/dh-plugin/`; `# plugins: dhfixture` builds `tools/wiaj-bot/fixtures/dh-fixture` (a tiny plugin named
`DistantHorizonsSupportPumpkin` that answers the documented messages, command `dhfixture reset` makes it forget its state)
into `target/dh-fixture/`. When a toolchain is missing, or the server refuses the plugin because it was built for another
iteration of the plugin API, the scenario is **SKIPPED, loudly** (a `SKIP` line, not a pass).

| Scenario | Covers |
|---|---|
| `voice_routes` (+`.bot2`) | the real PumpkinVoice loaded: a jar placed with B inside → routes at the glass; carried → routes follow the carrier by player selector; dropped → no routes; placed again; each step compares the table we computed with PumpkinVoice's `get_state` (`remote: … MATCH`); the IPC lines in the server log |
| `voice_spectator` (+`.bot2`) | follow-carrier and inspect: the spectator's player override carries the body (`speak_from`/`listen_at`, `spectator_exempt`), the zone of the body (inside for follow, outside for inspect), nothing taken from `session_jar` |
| `voice_nested` | a nest of jars: hop-2 routes with compounded gain/muffle |
| `containment_ring` | a ring of one (a jar carried by its own occupant): entry refused, every exit path leaves through the ring-safe fallback, no routes (loop cut), `containment_ring_safe` selftest |
| `voice_absent` / `voice_disabled` | no PumpkinVoice / `voice.enabled=false`: `messages=probes` (at most one probe per 10 s), `builds=0`, no table |
| `integrations_old_release` | both integration plugins loaded but without the APIs (builds from before them): `link=too-old` for voice and DH, one probe each, no errors, jar enter/exit works; skipped while `target/no-api-builds/` is empty |
| `dh_policy` | the fixture: found, policy set (render distance 0), renewal reports 1, after `dhfixture reset` the next renewal reports 0 and the policy is set again |
| `dh_real` | the real support plugin: link ready, one renewed policy. Needs a build of the fork whose plugin API matches the server (the WIT pin of its branch `fix/pumpkin-0.2.2-pins` merged in), copied to `target/dh-plugin/`; a build the server refuses makes the scenario **SKIPPED**, loudly |
| `place_refused` | a 2x1x1 jar placed where its second block is occupied: the refusal message twice, the item still held, then a normal placement once the obstacle is gone (the client-side re-sync of the hand needs a real client) |
| `build_limit` | plan 16 C7: the build height is the world's (`world.get-max-y`, 320 in the overworld): a jar is placed in the top block (y 319), a part attached on top of it (y 320) is refused with "does not fit" and stays in the hand, the same attachment one block lower (onto a jar at y 318) succeeds |
| `break_world` | plan 16 V4: the break event names its world (`target-world`): with a jar in the nether, `/setblock ... destroy` at the same coordinates in the overworld is a normal break (no "non-player break of jar block"; 1.2.0 cancelled it), the same command on the jar's own glass in the nether is cancelled and the glass returns |
| `click_hands` | plan 16 V1/V10: the interact event's `clicked-face` and `hand`: an off-hand click on the portal decides nothing, a click sent as `east` while looking at the east face does not enter, the same look sent as `south` (the portal) enters (1.2.0 entered on the off-hand click and ray-traced the east face for the last one; both checks fail on the old handler) |
| `ground_lore` (+`.bot2`) | plan 16 I4: B is inside a jar, A breaks it and throws the item on the ground: its lore says `Players inside (1)`; B quits and the item on the ground says `Players inside: None` (`entity.set-item-stack`; 1.2.0 kept the old lore until a pickup) |
| `give_full` | plan 16 I5: `/jar create` and `/jar give` through `player-inventory.give-item`: the first empty slot (hotbar first), not the selected one; 36 full stacks refuse both commands with "Your inventory is full."; one free main slot takes the jar |
| `items_any` | plan 16 I2: summoned items (the plugin never saw them created) at the portal: a resting one stays, a moving one enters with exactly 5, one moving out of the jar leaves with exactly 7 (1.2.0 moved only player and plugin drops) |
| `recall_dropped` | plan 16 I2: a jar thrown with Q lies on the ground; the plugin finds its item entity in the ticks after the throw (by its stack, the event carries no entity) and the `/jar back` recall removes that entity: one jar, in the inventory (1.2.0 left the stale copy on the ground). 1.4.0: a second throw from a 4-block pillar lands about 5 blocks below the throw position (1.3.0 searched only 4 blocks around it at recall time and left the copy); the work area is 30 blocks up in open air (clearing it in the spawn forest made leaves decay and drop items next to it) |
| `cursor_insert` | plan 16 G1: a stack on the cursor goes into a carried jar on a click (own inventory: left click; chest window: right click), the server's cursor is empty afterwards, both stacks arrive inside exactly once (1.2.0: a vanilla swap; the number-key gesture is `slot_insert`) |
| `protect_blast` | plan 16 V5: a piston that would push the jar's glass is cancelled (another one pushes), a TNT explosion beside the jar destroys a plain glass block but not the jar's glass, and nothing is repaired afterwards (1.2.0 let the glass break and set it back) |
| `deferred_forceload` | plan 16 C1/C4, 800 blocks from the spawn: a stack leaving a jar while the outside is unloaded is dropped through a force ticket while the bot is still inside (7 of 7 found later); a bound jar in a far chest is recalled and its old copy leaves the chest through a ticket, and the chest is empty when the bot comes back (1.2.0: both waited for a player to come near) |
| `portal_touch_off` | default config (`transfer.players = false`): walking into the portal face and into the inner door wall moves nobody, the right-click still enters and leaves (`jar_portal` runs the touch behaviour with the key on) |
| `preview_replace_occupied` | two bots: a jar is broken and placed again while the other bot is inside; the miniature (a gold block + the portal face) is drawn again for the bot outside, also after walking away and back |
| `combine_occupied` | two bots: a jar is grown (attach) and shrunk (detach) while the other bot is inside; the occupant is frozen, gets the blocks around them again (floor + own build), stays an occupant; dropping below the floor puts them back |
| `jar_scale8` | the lifecycle of `jar_lifecycle` with the real default `jar.scale = 8` (every other scenario runs on the harness base `jar.scale = 32`, which `scripts/bot-test.sh` writes unless the scenario names its own) |
| `dh_disabled` | `distant-horizons.enabled=false`: no message at all |
| `shell_margin` | plan 15 stage A: the barrier shell is outside the room: all six slabs of a jar at local `-1` / `S`, none on the edges, creative breaks refused (also on the west and north walls, outside the cell's pitch square), blocks placeable on the outermost room layers, the north and west exit walls leave the jar |
| `shell_migration` | plan 15 stage B: a server saved by the padding-era plugin (fixture `scenarios/fixtures/padding-era`: commit `26ba11f`, scale 8, made by `fixtures/padding-era/make_padding_fixture.scn`; its region files were moved to Minecraft 26.4 block ids for Pumpkin 0.3.0 by the upgrade path of the README: `--convert-world anvil` on the old server, then `--convert-world pump` on 0.3.0) is started with the margin version. A visited jar is migrated in place (frozen, `kind=Migrate` for the column with the old barriers, `kind=FullWithClear` for the void columns next to it, the old `.wjm` file deleted), the old floor/wall/ceiling layers are air, the margin shell stands, every build is unchanged, nothing comes back after leaving and entering again, a barrier placed into the room survives the next load (a `WJS2` snapshot is never stripped); a combined jar that nobody ever visited is generated from its stripped snapshot |

Selftest commands used: `jar selftest voice`, `jar selftest dh` (the `SELFTEST VOICE …` / `SELFTEST DH …` lines), `jar selftest containment_ring_safe`.

### Plan 17 scenarios (1.4.0)

| Scenario | Covers |
|---|---|
| `preview_lighting` | every miniature block carries the light of its real block inside the jar (sky through the open room, a torch inside); every block of the outside view carries the real outside light (a torch beside the jar); a block on the cell centre (the old light point) changes nothing; `jar selftest light_probe` logs the light inside a jar |
| `environment_sync` | inside a jar the client gets the outside world's time and weather (rain, thunder), per player; each way out restores the player's own; the interior world stays clear |
| `mirrors_players` (+`.bot2`) | a player's mirror crouches, burns, turns invisible, has no name or description label; a viewer coming back sees the current pose at once; a player in spectator mode is not mirrored; no duplicate mirror after its chunk was unloaded |
| `mirrors_names` (+`.bot2`) | `preview.markers.names = true`: the name over a player mirror (never over an invisible player), a named cow's name over its mirror, never the description label |
| `teleport_allowed` | `isolation.teleport-allowed-worlds`: a round trip through a listed world (no refusal, back on the same spot, the outside time kept, `/jar exit` works after), two trips in a row, an unlisted world refused, a move elsewhere from the listed world bounced back, a trip that never returns brought back after 10 s, a non-occupant unaffected (selftest `jar selftest park`, `park_elsewhere`, `park_never`, `park_unlisted`) |
| `safe_arrival` | free entry and exit points are kept exactly; an entry point built over → the nearest free spot, no damage; a block at head height in front of the door → `/jar exit` to the nearest free spot (the outside read from the outside cache: its chunks are not loaded while the bot is inside); a room filled completely → the portal refuses with a message, the admin entry lands on the entry point |

### Plan 18 scenarios (1.4.0): block states, fluids and contents in the previews

The expected numbers are the vanilla 26.4 renderer chains (unit tests in `wiaj-core`
`preview::content_display`, `preview::fluid_mesh`), given in block units from a reference block's
display, so the same assertion works in the miniature (`1/S`) and the outside view (`S`).

| Scenario | Covers |
|---|---|
| `preview_states` | every state of double chests (4 facings, trapped, copper), a fence run, corner stairs, a door, a bed, a wall sign, a head arrives on the wire as the world has it; water and lava are quads, not block displays |
| `preview_states_cap` | `preview.exterior.max-blocks = 1`: the cut double chest is drawn as `type=single` |
| `preview_states_interior` | the outside view: an open pair, a walled-in door half promoted (a walled-in gold block stays culled), a pair at the radius edge and under the jar drawn stand-alone |
| `preview_states_live` (+`.bot2`) | a door opened by a click and a chest half placed and broken while a second player watches: both previews follow within a second |
| `preview_fluids`, `preview_fluids_blocks`, `preview_fluids_off` | a pond as one quad at 8/9 height against a gold block (outside view and miniature), lava at block light 15, a waterlogged slab keeps its display; mode `blocks` (stand-in blocks squashed to the fluid height); mode `off` |
| `preview_signs` (+`.bot2`) | sign text in both previews at the vanilla place, rotation, scale and colour (dyed, glowing, back side); an edit appears within a second; the miniature's text only within `text-range` |
| `preview_signs_cold`, `preview_signs_off` | one player only (the outside view drawn from the cache, with its text); `preview.content.signs = false` |
| `preview_items`, `preview_items_off` | a head with a profile, a standing and a wall banner with patterns, a pot with sherds (each in place of its block display), a campfire with two items, a lectern with a book: item, component and transform in both previews; then every kind switched off |
| `preview_content_cap` | `preview.content.max-entities = 5` with 20 signs: 5 texts (the 5 nearest to the jar in the outside view) and all 20 sign blocks in both previews |

### Plan 19 scenarios (1.4.0): jar rotation

The bot reads a jar's turn from `/jar list`: a placed jar prints its portal as seen outside
(`portal=<cell>,<face>`, turned), then `rotation=<0..3> front=<face>` (`front` in the interior
frame); a carried jar prints its interior portal. Each `expect_chat` consumes the line it matched,
so every check of a list line is one contiguous substring (or a new `mark` + `cmd jar list`).
`cmd setblock ~ …` is relative to the bot, not to the scenario anchor.

| Scenario | Covers (plan 19 §3 rows) |
|---|---|
| `jar_rotation` | row 1 (a new jar: `rotation=0`, portal toward the placer), row 2 (four break/place combinations east→south, north→east, west→north, south→west, each `rotation`/`front`/outside portal as computed), row 8 (the turned portal face enters, the old one does nothing, the inner door wall exits in front of the turned door), row 10 (a stack thrown at the turned portal arrives inside, thrown back out lands in front of the turned door), row 9 (portal side removed from the turned face and installed on another), the miniature's gold block carries the quarter-turn quaternion of each `q` |
| `jar_rotation_shape` | rows 6 and 20 (a 3x1x1 jar given as a blank item, broken from the east, refused from the south with `1x1x3` where only the turned shape is blocked, record unchanged; then placed as 1x1x3 with glass on the turned footprint), row 11 (a blank jar attached to the turned jar: `size=2x1x3`, still `rotation=1`, entered through the turned portal, the first interior's gold block still drawn once and turned), row 12 (sneak-break of the attached part: the remaining jar unchanged, the detached one `rotation=1 front=NORTH` for a detaching player on the east side) |
| `jar_rotation_off` | row 19, `# config: jar.rotate-on-place=false`: two break/place combinations, the rotation stays 0, the front is still recorded, the portal stays south |
| `jar_rotation_occupied` (+`.bot2`) | row 14: the occupant sees a gold block outside unturned; the jar is broken with the occupant inside and placed again turned (`rotation=1`); the occupant has not moved and sees exactly one gold block, drawn with the inverse quarter turn |

### Selftest commands for scenarios (cell materialization)

| Command | Log line |
|---|---|
| `jar selftest shell` | `SELFTEST OK shell_live cells=<n> chunks=<m> ...` / `SELFTEST FAIL shell_live: ... first mismatch at (x,y,z)`: every loaded chunk of the cell the admin is in holds exactly the margin shell (`is_margin_shell`, with the top/bottom caps of a jar at the world limit) |
| `jar selftest content` | `SELFTEST OK content_live blocks=<n> ... missing=0`: every snapshot block of a loaded chunk is live |
| `jar selftest marker <x> <y> <z> <block>` | `SELFTEST OK marker (x,y,z) = minecraft:<block>` (absolute interior-world position, so the scenario must know the cell origin: `CellLayout::cell(index, 320, 528, 64)` with the default layout) |
| `jar selftest legacy` | `SELFTEST INFO legacy: ...` forgets the materialization bitmaps and makes every existing cell legacy (memory only) |

**Pre-generating a neighbouring cell.** A bot's client view distance is 4 chunks, far too small to reach the next
cell (848 blocks away). The scenarios instead `move` the bot (inside the interior world, outside any jar, for
under the 40-tick stray grace) to the east edge of the cell the combined jar will get: the server generates chunks
up to ~15 chunks around that position (measured with server view distance 6), exactly what a player's view does to
a neighbouring cell. The first `move` of a scenario into another jar's area is also what real players do by
flying/walking near the edge of a big jar.

### Two bots (plan 11)

`scripts/bot-test.sh` starts a second bot `${BOT_NAME}2` when `scenarios/<name>.bot2` exists next to
`<name>.scn` (the `.bot2` suffix keeps it out of the default `*.scn` run). Both scenarios run at the
same time against the same server; the run fails when either fails; the second bot's report is
printed with a `[bot2]` prefix and written to `results/<name>.bot2.{report,transcript,out}`.

They synchronize through **chat**: one runs `console tellraw @a "TOKEN"`, the other `expect_chat
TOKEN 40s` (`console say` is not a system message, and the console's `say` does not reach the log
either). `expect_chat` consumes messages in arrival order, so **wait for a token only after the
messages that arrived before it were checked** (a restore message that the other bot's action
causes arrives *before* that bot's next token: check it first, as `spectate_follow.bot2` does for
the drop). Both bots stand at the same spawn point, so `anchor` and relative coordinates agree.

### Plan 10: what one bot can and cannot see

* **The outside chunks are unloaded as soon as the only player is inside a jar** ("That position is
  not loaded" for `execute in minecraft:overworld run setblock`): the interior view is therefore
  read **before** the player leaves (`hooks::preview::entering`), and `preview_interior` checks the
  periodic rescan's "keeping the last scene" and changes made **while the bot stands outside**
  (leave, change a block, enter again). A block changing while the bot watches from inside, and
  every mirror of a real player or mob (the miniature of an occupant needs an outside viewer, the
  giant of an outside player or mob needs a player outside), need two clients.
* **The outside cache** (`preview_interior_cold`): the jar is placed 800 blocks from the spawn
  (`cmd tp ~800 ~ ~800`, then `anchor`) so that its chunks are certainly unloaded while the bot is
  inside. The scene is lost with `console jar reload` (it drops every scene and flushes the cache
  file, which is what a restart or the 5 minute expiry of an abandoned scene does to the scene
  state; a plain `reconnect` keeps the scene in memory and shows it again) and must come back from
  the cache: `expect_log "built from outside cache"`. `console jar selftest outside_drop` deletes the
  cache of every placed jar, i.e. makes a jar that was never captured. The harness cannot restart
  the server itself.
* Two bots **can** be run by hand against one server (two `wiaj-bot` processes with different
  `--name` and scenarios that wait for each other; `scripts/bot-test.sh` starts only one). That
  was done for plan 10 with `InnerBot` (inside) and `OuterBot` (outside): the outside bot saw one
  mannequin of scale 0.0625 with a profile entry inside the glass and 21 position updates; the
  inside bot saw one mannequin of scale 16 that followed the other bot. The harness extensions
  (position updates of every entity, scale attribute, profile scan, the steps above) are what
  made that possible.
* A giant (scale up to 16, positions multiplied by the jar scale) is only sent to a client within
  `min(client tracking range, client view distance)` of it: the bot reports view distance 4
  (64 blocks), so it loses a giant that stands more than 64 blocks away; real clients have more.

## Timing guidance

- After `console op`, wait for the "Made … a server operator" message before op-only commands.
- Commands sent back-to-back by the same player can execute out of order (seen with two `/fill`):
  put `wait 5t` between commands that depend on each other.
- After a teleport or world change, wait **10 ticks** before acting in the new place: chunks are
  still arriving and the bot sends `player_loaded` only after confirming the teleport; until the
  server has it (or 60 ticks pass), clicks and moves are ignored.
- The plugin's walk-through has a **5-tick cooldown** after every transfer: wait ≥ 5 ticks before
  walking back through a door.
- Right after `use_on`/`break` the bot waits 60 ms between turning and clicking so the rotation is
  applied before the ray trace.
- Item entities thrown with Q cannot be picked up for 2 s; items scattered by the plugin's drop can
  be picked up after ~0.5 s. Use `pickup` (it follows the item) rather than walking to a fixed spot.
- Default timeouts (5 s) are generous; a typical scenario runs in 10–25 s plus ~3 s of server start.

## Limitations and known flakiness

- **No physics.** The bot does not fall, collide or get pushed: the server only sees the positions
  the scenario sends. `allow_flight = true` stops the server from kicking it for "flying". Walks must
  stop where a real client would collide (0.3 blocks in front of a wall) — walking *into* a barrier
  wall gives suffocation damage and an unrealistically deep position. Falling after a teleport,
  landing positions and "the player falls through the floor" cannot be observed.
- **No world name.** The interior world and the overworld share the dimension type
  `minecraft:overworld`, and the bot cannot read the world name. World changes are counted from
  respawn packets; `expect_dimension` (plan 13) tells the nether and the end from the overworld,
  but *which* overworld-type world the bot is in must be inferred from coordinates, from plugin
  replies (`/jar admin info`) or from what a click does. A `move` to overworld coordinates while the
  bot is (still) in the interior world "succeeds" without error.
- **No chunk parsing.** Blocks are known only from block-update packets (changes after the chunk
  was sent). To check existing blocks, use commands with feedback or the plugin's replies.
- **One player per scenario, two with a companion.** A second bot can play a `.bot2` scenario
  (plan 11, "Two bots"); there is no step that addresses the other bot directly, no per-bot step
  prefix, and the bots cannot observe each other's server-side state except through chat, the
  server log and what the server sends them. Three bots are not supported.
- **A spectator's position is not observable.** While the camera is attached the server moves the
  spectator every tick without sending the bot a teleport; only the `CSetCamera` packets
  (`expect_camera`) and the plugin's log lines show the follow. What the vanilla client does with
  them (hiding its own controls, detaching on sneak) needs a real client.
- **Client-side entities are modelled.** The bot clears its entity table when a respawn / world-change
  packet arrives (plan 09 B4: "the client forgets virtual entities"). Whether a real client does so
  when both worlds share a dimension type is UNVERIFIED; the plugin follows the plan (its shown state
  is dropped without removes). A block that changes while the *same* bot watches from outside cannot
  be tested: the only way to change the interior is to be inside, and every trip is a world change.
  The incremental update is covered by the `preview_incremental` selftest instead.
- **Few GUI semantics.** Since plan 12 the bot stores the open container window (title, type, all slots
  of the last content / slot packets) and can click in it and close it (`expect_window*`,
  `click_window`, `close_window`). It does not model a cursor stack, drags, anvil rename, crafting results
  or chest windows of real blocks (a chest window would work with the same steps, the bot just has no
  scenario for it).
- **Config before the start only.** A scenario can set config keys and seed data files through its headers
  (see above), but cannot edit them or restart/kill the server mid-scenario.
- Assertions are only as good as the cursors: `expect_chat` consumes messages in arrival order;
  `mark` before an action whose effects you check.
- Observed flakiness while building the harness: a fixed walk to the spawn point of a scattered
  item missed it once (hence `pickup`, which follows the item); otherwise repeated runs gave the
  same results.

## Manual steps of `docs/TESTING.md` (plans 05–07) vs the harness

"Automated" = covered by an existing scenario. "Automatable now" = possible with the current steps,
not written yet. Otherwise the missing bot/harness feature is named.

| Manual step | Status |
|---|---|
| 05 §1.1 place a jar, message, item consumed, portal faces you | **Automated** (`jar_lifecycle`) |
| 05 §1.2 not enough space (combined jar into an occupied block) | Automatable now (place a 2x1x1 item next to a block) |
| 05 §1.3 creative: placing a bound jar twice creates a new blank jar | Automatable now (`cmd gamemode creative`, `use_on` twice, `/jar list`) |
| 05 §2.1 right-click portal face enters | **Automated** |
| 05 §2.2 other face does nothing | **Automated** (`jar_portal`, east face) |
| 05 §2.3 no `WorldInAJar:enter` permission | Needs a way to remove a plugin permission (no vanilla command; GourdPerms on the bot server) |
| 05 §2.4 clogged door on enter | Automatable now with a partial block in front and `use_on … cursor=` (a full block hides the face from a real client too) |
| 05 §2.5 sneak-click with another item still enters | Automatable now (`cmd give`, `sneak on`) |
| 05 §3.1 right-click inner door wall exits | **Automated** |
| 05 §3.2 `/jar exit` | **Automated** |
| 05 §3.3 clogged exit messages | Automatable now (`console setblock` in front of the portal while inside) |
| 05 §4.1 break: jar item drops with name/lore, pickup | **Automated** |
| 05 §4.2 re-placed jar keeps its interior | Needs a block check inside (chunk parsing, or command feedback such as `execute if block` — not verified on Pumpkin) |
| 05 §4.3 friend stays inside while the jar is broken | Needs multi-bot |
| 05 §4.4 barrier cannot be broken (creative) | Automatable now |
| 05 §4.5 sneak-break of a single-part jar | Automatable now |
| 05 §5.1–5.2 portal side remove, pick up, install, "already has a portal side" | **Automated** (remove/install); the refusal is automatable now |
| 05 §5.3 portal side on the top face does nothing | Automatable now |
| 05 §6 anvil rename persists | Needs bot feature: anvil window + rename-item packet |
| 05 §7.1 TNT next to a jar is repaired | Automatable now (`console setblock`/`summon tnt`, `expect_block … glass` after a delay) |
| 05 §7.2 pistons are blocked | Automatable now (piston + redstone block via `setblock`, `expect_block`) |
| 05 §7.3 `/setblock air` on jar glass is repaired | Automatable now |
| 05 §8.1–8.2 drops with a full inventory, `doMobLoot false` | Automatable now (`cmd give` 36 stacks, `expect_item_entity`, `expect_no_chat "Modified entity data"`) |
| 05 §8.3 portal-side drop lands at the jar | **Automated** (portal side removal) |
| 05 §8.4 no ERROR after drops | **Automated** (every run checks the log) |
| 05 §9 lore of carried jars lists the friend inside | Needs multi-bot |
| 05 §10 selftest with a player online | Automatable now (`console jar selftest`, `expect_log "SELFTEST DONE"`, `expect_no_log "SELFTEST FAIL"`) |
| 06 §1 attach on each of the 6 faces | **Automated** for the east face; the other faces are automatable now |
| 06 §2 attach a prepared jar with builds and a chest | Building is automatable now (`cmd give`, `use_on`); verifying blocks/chest contents needs chunk parsing or container reading |
| 06 §3.1, 3.2, 3.5, 3.6 refusal messages | Automatable now |
| 06 §3.3, 3.4 different scale / size limit | Needs harness feature: config overrides + `/jar reload` |
| 06 §3.7, 3.8, §8.2, §11 races and "not ready" windows | Needs multi-bot and tight timing (likely flaky) |
| 06 §4 portal adoption / portal-side drop on attach | Automatable now |
| 06 §5, §7 friends inside during combine/detach | Needs multi-bot |
| 06 §6 detach a part | **Automated** (part without portal); the part with the portal is automatable now |
| 06 §9 restart mid-combination | Needs harness feature: kill/restart the server inside a scenario |
| 06 §10 performance | Partly: `expect_no_log "exceeds budget"` (see the observation below) |
| 06 §12–13 doomed list, selftest | Selftest via console: automatable now |
| 07 §1 walk into the portal face | **Automated** (walking); sprint/jump/sneak variants automatable now; no physics (see Limitations) |
| 07 §1.3 `/jar admin info` lists you | **Automated** |
| 07 §2.1 walk into the inner door wall | **Automated** (stopping 0.3 before the wall like a real client) |
| 07 §2.2 5-tick cooldown, no ping-pong | Automatable now |
| 07 §3 walk-through ignores permission/clog | Needs permission removal (clog part automatable now) |
| 07 §4, §5 friend carries the jar / jar in a chest / dropped | Needs multi-bot |
| 07 §6.1 teleport into a jar is redirected | Automatable now if `execute in <interior world>` resolves the plugin world (unverified) |
| 07 §6.2 teleport out of a jar refused | **Automated** (`execute in minecraft:overworld run tp`) |
| 07 §6.3 jar → other jar refused | Automatable now (two jars); a plain `/tp` inside the interior world already yields this message |
| 07 §6.4 ender pearl inside a jar | Automatable now in principle (`cmd give`, `use_item`); pearls are server-simulated |
| 07 §6.5 jar inside a jar | Automatable now (place a jar inside an interior) |
| 07 §6.6 `isolation.teleports: false` | Needs config overrides |
| 07 §7.1 death inside → respawn inside | **Automated** |
| 07 §7.2–7.3 bed sets the jar respawn point | Automatable now (`cmd give` a bed, place it inside, `use_on`, `/kill`) |
| 07 §7.4 `isolation.respawns: false` | Needs config overrides |
| 07 §8.1 relog inside a jar | **Automated** (`jar_portal`, including a double relog inside the restore window) |
| 07 §8.2 relog after the jar was picked up | Needs multi-bot |
| 07 §9 strayed in the interior world | Needs config overrides (or a working `execute in` into the plugin world) |
| 07 §10 mob spawning | Not practical (minutes of night time); automatable but slow |
| 07 §11 spectator/creative lore bookkeeping | Needs multi-bot (someone must carry the jar) |
| 07 §12 idle cost | Automatable now (`expect_no_log "Tick loop EMA"`) |
| 07 §13 kill -9 during a combination | Needs harness feature: server kill/restart |
| 07 §14 selftest | Automatable now |

## Plugin problems found with the bot (2026-12-05) and their status

Reproduced with a clean build of commit `e963f16` and with the working tree of that day (which had
uncommitted changes of another task); both behaved the same in all three scenarios.

1. **Relog inside a jar lost the session (07 §8.1 / 03 §3) — fixed.** Pumpkin adds a joining
   player to the world (in the default world, at the saved coordinates) *before* it fires
   `PlayerJoinEvent`. The 5-tick session poll (`sync_sessions_tick`) ran in that gap, saw an
   online player outside the interior world whose session had no pending window yet, and removed
   it (`sessions.json` rewritten empty, `You are not inside a jar.`, no restore). Sessions of
   offline / not-yet-joined players are now held by an `offline` mark in `Sessions` (set at quit
   and for everything loaded from disk, cleared by the join handler), see
   `Sessions::outside_verdict`. `jar_portal` now also relogs twice in a row (second quit inside
   the pending restore window) and checks the restore teleport (a world change after the join),
   the occupant list, `/jar exit` and the absence of the guard's corrective teleports.
2. **Exit messages (docs only) — fixed in `docs/TESTING.md`.** A successful `/jar exit` sends no
   message (spec02 §4.2), the admin exit says `You were forced out of the jar.` (spec02 §4.3), the
   clogged text is `The jar door is clogged. You cannot leave.`; the plugin was right.
3. **`/jar create` jars have no id until placed (docs only) — fixed in `docs/TESTING.md`** (spec01
   `idKey`: absent on a blank, never-placed jar).
4. **Tick budget warning with one player and one jar — fixed.** Per-phase timing is now measured:
   `console jar selftest phases` (any time; the scenario calls it) prints
   `SELFTEST INFO phase_times: ticks=<n> total=<avg µs> <phase>=<avg µs> …`, the maxima as
   `phase_max_us:` and the final snapshot passes as `final_pass:`. In `jar_portal` the
   walk-in/walk-out window averaged 1.4–1.6 ms per tick before (scanner 1.0–1.1 ms, max 5–12 ms;
   `Tick loop EMA (2.1 ms) exceeds budget`), and 0.35 ms after (scanner 0.15 ms, max 0.6 ms); the
   synchronous final snapshot pass of the last occupant (8–15 ms) is a designed exception and is
   excluded from the overrun accounting. The scenario asserts `expect_no_log "exceeds budget"`.
5. Pumpkin (not the plugin) prints `Teleported WiajBot to …` for a `/tp` that the plugin's guard
   cancelled.
