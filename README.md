# World in a Jar for Pumpkin MC

*A whole persistent world, small enough to carry.*

World in a Jar lets players craft glass jars that contain real, persistent, enterable miniature
worlds. Place a jar and its interior appears inside the glass as a live miniature scene. Step
through its portal to build, store items and share the space at full size, then pick the jar up
without losing anything inside. This is the Rust/WebAssembly port of the Paper plugin of the same
name for [Pumpkin MC](https://github.com/Pumpkin-MC/Pumpkin).

Version **1.4.0**.

## Requirements

- Pumpkin **0.3.0** (`0.3.0+26.4-26.70`) or a newer build that still loads plugin API v0.2.
  The plugin is compiled against the plugin API of that tag (WIT `pumpkin:plugin@0.2.0`,
  `wasm32-wasip3`). Pumpkin 0.3.0 no longer loads v0.1 plugins such as 1.2.0; 1.3.0 and 1.4.0
  are built and tested against 0.3.0 only, so keep 1.2.0 on an older server.
- Minecraft Java Edition 26.4 clients (protocol 778). Bedrock players can play, but see no
  previews (the previews are Java packets).
- No other plugin is required. [GourdPerms](https://codeberg.org/stormyyy/GourdPerms) is
  optional (see *Permissions*), and so are PumpkinVoice and the Distant Horizons support plugin
  (see *Optional integrations*).

## Install

1. Stop the server.
2. Copy `world_in_a_jar-1.4.0.wasm` into the server's `plugins/` folder.
3. Start the server. The plugin approves its two file permissions (`fs.read.data`,
   `fs.write.data`) when `ask_permission_confirmation = false` in `pumpkin.toml` (the default
   setup), or asks once. On the first start it creates `plugins/data/WorldInAJar/config.toml`,
   `jars.json` and the interior world `world_in_a_jar`.

**Back up `plugins/data/WorldInAJar/` and the interior world (`world/world_in_a_jar/`) together**
while the server is stopped. The cell numbers in `jars.json` say where each jar's interior lives,
so never keep only one of the two. Do not edit `jars.json` while the server runs.

## Upgrading from 1.3.0

Replace `world_in_a_jar-1.3.0.wasm` with `world_in_a_jar-1.4.0.wasm` and restart. Nothing else:
an existing `config.toml` loads as it is (the new keys below take their defaults; add them to the
file to change them). `jars.json` gains two optional fields per jar (`rotation`, `front`); as soon
as one jar is turned the file is written as version 2, which 1.3.0 refuses to load (it keeps the
file aside as corrupt instead of silently dropping the rotation), so keep a copy of `jars.json` if
you may go back. The outside cache files are rewritten
in a new format (`WJO3`, with the contents of signs and the like) as they are refreshed; older
ones still load.

For whoever builds the plugin for a new Minecraft version: `tools/preview-audit/` holds the two
scripts the previews depend on. `gen_item_ids.py` regenerates the item id table
(`crates/wiaj-core/src/preview/item_ids.rs`; the bot's `item_ids_match_pumpkin_data` test fails
when it is stale), `find_undrawable_blocks.py` lists the blocks whose model draws nothing (see the
script's header).

## Upgrading from 1.2.0

1.2.0 ran on Pumpkin 0.2.2 (Minecraft 26.3), 1.3.0 and later need Pumpkin 0.3.0 (Minecraft 26.4). The
plugin's own data (`plugins/data/WorldInAJar/`: `jars.json`, the interior snapshots, the queues)
is stored by name and loads unchanged. The **worlds** need one step: Pumpkin's default chunk
format `pump` stores raw block-state ids, and Minecraft 26.4 changed them, so a `pump` world saved
by the old server shows wrong blocks on 0.3.0. Convert the worlds to Anvil (stored by name) with
the old server first:

1. Stop the old server and back up the whole server folder.
2. With the **old** Pumpkin binary, in the server folder: `./pumpkin --convert-world anvil`. It
   converts `world/` and its dimensions, then exits.
3. The interior world is not part of that: set `default_level_name = "world/world_in_a_jar"` in
   `pumpkin.toml`, run `./pumpkin --convert-world anvil` once more, and set it back to `"world"`.
4. Install Pumpkin 0.3.0 and replace `world_in_a_jar-1.2.0.wasm` with
   `world_in_a_jar-1.4.0.wasm` in `plugins/`.
5. Start the server. Pumpkin 0.3.0 converts the Anvil worlds back to its configured format as it
   loads them.

A server whose `[world.chunk] type` is already `"anvil"` can skip steps 2 and 3. Jars, carried jar
items, players inside jars and queued work survive the upgrade; nothing in the plugin's
configuration changes.

## Quick start

1. **Craft** a jar: seven glass blocks (`G G / G G / GGG`). The crafting result first shows a
   stand-in item (a knowledge book) and turns into the real *World in a Jar* within a few ticks.
   Operators and everybody with `WorldInAJar:create` can also use `/jar create`.
2. **Place** it like a block. A new jar's portal is the side that faces you. A jar remembers the
   side that faced you when you broke it, and placing it again turns the jar so that this side
   faces you (`jar.rotate-on-place`); everything inside stays as it was.
3. **Right-click the portal side** to enter; **right-click the matching wall inside** (or use
   `/jar exit`) to leave. Walking through the portal is off by default; it works once the server
   owner sets `transfer.players = true` in the config.
4. **Build** inside. The edges are an unbreakable glass-like boundary.
5. **Break any glass block** of the jar to pick the whole jar up. The item keeps everything you
   built; its lore lists who is inside.

More things to do:

| Action | Result |
|---|---|
| Sneak + right-click a placed jar with another jar | attach it on the clicked face (combine) |
| Sneak + break one glass cell of a combined jar | detach that part as its own jar |
| 2×2 glass panes | a *Jar Portal Side*; right-click an exposed side to install a portal there, sneak + right-click an installed portal with an empty hand to remove it |
| Shift + right-click a jar item in your inventory | inspect its interior in spectator mode (fly out of the bounds to return) |
| Press 1–9 or F while hovering a carried jar in an inventory | send that slot's items into the jar |
| Rename a jar in an anvil | the name appears in `/jar list`, `/jar admin enter` and `/jar back` |
| `/jar back` | menu of the jars you held for `jar.last-holder-minutes`; click one to recall it |

Items and mobs that pass through a portal arrive on the other side, and so do players when
`transfer.players` is on; a hopper touching the inside of a portal receives items first.

## What you see

- **Light.** Every block of a preview (the miniature in the glass, the outside world seen from
  inside) carries its own light: the miniature is lit like the real room inside (open to the sky,
  a torch inside glows), the outside view like the real outside. A block placed somewhere can no
  longer turn a whole preview black. Dark places keep a minimum level (`preview.lighting`).
- **Time and weather.** Inside a jar you see the time of day and the weather of the world the jar
  stands in (it rains in the jar when it rains around it); leaving restores your own.
- **Mirrors.** Players and mobs near a jar appear in it as small figures (and as giants in the
  outside view): they crouch, swim, glide, sleep, burn, swing and hold what the real one does.
  No names float over them unless `preview.markers.names` is on.
- **Turned jars.** A jar placed turned shows its miniature turned the same way, and from inside
  you see the outside turned with it (the portal wall inside always looks out through the portal).
  The sky is the client's own and is not turned: inside a turned jar the sun still rises in the
  east of the interior world.
- **Arrival.** Wherever the plugin puts you (entering, leaving, coming back after a relog, a
  respawn, the end of watching), it checks that you fit; when the spot was built over you arrive
  at the nearest free spot instead. A jar that is completely built full cannot be entered through
  its portal (`There is no free place to stand in this jar.`).

## Commands

`/jar`, aliases `/worldinajar` and `/wiaj`.

| Command | Permission | |
|---|---|---|
| `/jar create` | `WorldInAJar:create` | give yourself a blank World Jar |
| `/jar give <player>` | `WorldInAJar:give` | give a blank jar to an online player |
| `/jar list` | `WorldInAJar:list` | list every jar (owner, state, world and position, cell, scale, size, portal) |
| `/jar reload` | `WorldInAJar:reload` | reload `config.toml` and `jars.json` |
| `/jar exit` | `WorldInAJar:exit` | leave the jar you are in, or end an inspection |
| `/jar back` | `WorldInAJar:back` | the recall menu |
| `/jar admin info` | `WorldInAJar:admin` | details of the jar you are inside |
| `/jar admin enter <id or name>` | `WorldInAJar:admin` | force-enter a jar by UUID or anvil name |
| `/jar admin exit` | `WorldInAJar:admin` | force-leave the interior world |
| `/jar selftest` | `WorldInAJar:admin` | built-in self test (console output `SELFTEST OK/FAIL ...`) |

## Permissions

All nodes live in the plugin's namespace `WorldInAJar:` and are registered with these defaults:

| Node | Default | Grants |
|---|---|---|
| `WorldInAJar:command` | everyone | use `/jar` at all |
| `WorldInAJar:enter` | everyone | enter placed jars, inspect carried jars |
| `WorldInAJar:exit` | everyone | `/jar exit` |
| `WorldInAJar:back` | everyone | `/jar back` |
| `WorldInAJar:create` | everyone | `/jar create` |
| `WorldInAJar:give` | operators (level 2) | `/jar give` |
| `WorldInAJar:list` | operators | `/jar list` |
| `WorldInAJar:reload` | operators | `/jar reload` |
| `WorldInAJar:admin` | operators | `/jar admin …`, `/jar selftest`, and also `give`, `list`, `reload` |

The console may do everything. The plugin does not depend on any permission plugin; Pumpkin's
own permission store is used.

### With GourdPerms

[GourdPerms](https://codeberg.org/stormyyy/GourdPerms) only forwards its settings to Pumpkin, so
it works without the plugin knowing about it (verified by the `gourd_perms` bot scenario, which
runs a non-op player against a real GourdPerms 1.4.1 on Pumpkin 0.2.2; GourdPerms 1.4.1 is built for
the old plugin API and is refused by Pumpkin 0.3.0, so on 0.3.0 this needs a GourdPerms build for API v0.2). GourdPerms' command takes the node as a
*quotable* argument, so **put the node in double quotes** (a colon is not allowed in a bare word):

```
/gp user Steve permission set "WorldInAJar:give" true       # may use /jar give
/gp user Steve permission set "WorldInAJar:list" true       # may use /jar list
/gp user Steve permission set "WorldInAJar:reload" true     # may use /jar reload
/gp user Steve permission set "WorldInAJar:admin" true      # admin commands, and give/list/reload
/gp user Steve permission set "WorldInAJar:enter" false     # may not enter jars (shows "You do not have permission to enter jars.")
/gp user Steve permission unset "WorldInAJar:enter"         # back to the default (allowed)
/gp group builders permission set "WorldInAJar:create" false
```

Install GourdPerms by dropping its `.wasm` next to this plugin. On the very first start of a
server GourdPerms logs one `No such file or directory` error while it reads its not yet written
`config.toml`; that is GourdPerms itself and harmless. A permission set through GourdPerms is
applied when the player's data is loaded; a node set while the player is online applies at once.

## What the previews can and cannot show

Both previews (the miniature in the glass, the outside world seen from inside) draw every block
as the world has it: double chests as one chest, doors, beds, tall plants and pistons whole,
fences, walls, panes, stairs and redstone wire connected. They also show:

- **Water and lava** as flat translucent surfaces at the right height (`preview.fluids`). A real
  client draws fluids only from its own chunks, so these are an imitation: one colour, no
  texture, no waves or flow animation, no slope between two levels, not visible from below or
  from inside the water.
- **Sign text** on standing, wall and hanging signs, both sides, in the sign's colour; glowing
  text is bright but has no outline.
- **Banner patterns, player head skins, decorated pot sherds** (the block is drawn as its item,
  exactly where the block is; a wall banner shows a short pole stub under its cloth), **campfire
  items** and **the book on a lectern** (not its pages).
- Not shown: the contents of chests and other containers, item frames and paintings (entities),
  book pages, animated block entities (a chest lid opening, a bell swinging).

**Privacy.** A vanilla server sends every sign's text to every player in view distance. The
previews send less: only contents of blocks a preview actually draws (hidden and capped blocks
send nothing), and in the miniature sign text only to players within `preview.content.text-range`
blocks of the jar (removed again when they walk away). Where a sign side has a filtered version,
that one is sent to everyone. Container contents, book pages and raw block data never leave the
server; only the drawn content is kept in the outside cache file. Every kind can be switched off
under `[preview.content]`, and `preview.content.max-entities`, `max-text-bytes` and the packet
budget bound what a wall of signs can cost.

## Configuration

`plugins/data/WorldInAJar/config.toml` (TOML; the key structure of the Java `config.yml`).
Unknown keys and invalid values are reported in the log and replaced by the default; a file that
cannot be parsed at all is left untouched and the previous configuration stays. **`/jar reload`**
re-reads the file; everything marked *live* applies at once, *new* applies to jars/cells created
afterwards, *restart* needs a server restart.

| Key | Default | Applies | Meaning |
|---|---|---|---|
| `entity-preview` | `"manequeen"` | – | Accepted and ignored: there is one preview backend (`"mannequin"` and `"protocol"` are accepted with a warning). |
| `jar.scale` | `8` | new | Edge length of a new jar's interior in blocks (the item clamps 8–256; the Paper plugin's default was 32). Existing jars keep theirs. Previewed *entities* are limited by the game's scale attribute to 1/16–16. |
| `jar.max-combined-size` | `9` | live | Largest width/height/depth, in glass blocks, of a combined jar. |
| `jar.rotate-on-place` | `true` | live | Placing a jar turns it (quarter turns) so that the side that faced the player who broke it faces the placing player. Off: jars are never turned; the side is still remembered. |
| `jar.last-holder-minutes` | `5` | live | Minutes a player must continuously hold a jar to become its recall holder (`/jar back`). |
| `isolation.teleports` | `true` | live | Block teleports that cross the jar boundary (commands, pearls, other plugins); outside→inside is redirected to the real jar, inside→outside is cancelled. |
| `isolation.respawns` | `true` | live | Deaths inside a jar respawn inside it; a bed inside sets a per-jar respawn point. |
| `isolation.teleport-allowed-worlds` | `["pumpkinskins_limbo"]` | live | Worlds to which any plugin that parks players in another world for a moment may move a player who is inside a jar: the player stays an occupant, may only come back into the same jar, and is brought back after 10 seconds. Names are world names, or `name\|dimension` for the three vanilla worlds that share a name (`world\|minecraft:the_end`). The interior world is ignored with a warning; the world the jar stands in never counts. |
| `transfer.players` | `false` | live | Players enter and leave a jar by walking into its portal. Off: only a right-click on the portal does. Inside a carried jar, walking into the portal watches the outside through the carrier; nobody is thrown out. |
| `transfer.mobs` | `true` | live | Mobs that walk through a portal are re-created on the other side. |
| `transfer.mob-blacklist` | villager, wandering trader, ender dragon, wither | live | Mob types that never go through. |
| `interior.world` | `"world_in_a_jar"` | restart | Name of the shared interior world. |
| `interior.base-y` | `64` | fixed | Base height of cells. |
| `interior.cell-gap` | `528` | fixed | Spacing between cell squares (see the comment in the file). |
| `interior.allocation-stride` | `320` | fixed | Fixed space reserved per cell; keep it ≥ `jar.scale × jar.max-combined-size`. |
| `interior.mob-spawning` | `true` | new | `false` generates *new* interior chunks with the void biome (no natural spawns). |
| `interior.environment.sync-time` / `sync-weather` | `true` / `true` | live | Occupants see the time of day / the rain and thunder of the world their jar stands in (per player). |
| `interior.combination-blocks-per-tick`, `interior.combination-max-millis-per-tick` | `2048`, `2.0` | – | Accepted and ignored (combination work uses `performance.max-millis-per-tick`). |
| `preview.update-ticks` | `5` | live | Interval of viewer visibility and entity reconciliation (movement is synced every tick). |
| `preview.block-update-ticks` | `1` | live | Minimum ticks between two resamples of a miniature. |
| `preview.block-refresh-ticks` | `100` | – | Accepted and ignored. |
| `preview.exterior.enabled` | `true` | live | Show a jar's interior to players outside. |
| `preview.exterior.viewer-distance` | `6.0` | live | Range at which outside players get the miniature. |
| `preview.exterior.max-blocks` / `max-player-markers` / `max-entities` | `2048` / `16` / `64` | live | Caps of the miniature per jar. |
| `preview.interior.enabled` | `true` | live | Show the outside world to occupants. |
| `preview.interior.outside-radius` | `12` | live | 3-D radius of outside blocks drawn. |
| `preview.interior.max-blocks` / `max-player-markers` / `max-entities` | `4096` / `16` / `64` | live | Caps of the scene seen from inside. |
| `preview.interior.show-players` | `true` | live | Show nearby outside players as giant figures. |
| `preview.interior.occlusion.enabled` / `eye-spacing` / `max-eye-points` | `true` / `15` / `128` | live | Hide outside blocks nobody can see from inside the jar. |
| `preview.markers.heads` | `true` | – | Accepted and ignored. |
| `preview.markers.skins` | `true` | live | Send viewers the real skin of marked players. |
| `preview.markers.names` | `false` | live | Names over player and mob mirrors (never over an invisible player). Off: no text over mirrors. |
| `preview.lighting.mode` | `"real"` | live | `real`: every preview block carries the light of the block it shows; `fixed`: one level for all; `client`: no override (the client lights a whole preview from one point, the behaviour before 1.4.0). |
| `preview.lighting.min-block-light` | `4` | live | Lowest block light of a preview block in `real` mode (0–15). |
| `preview.lighting.fixed-block-light` / `fixed-sky-light` | `15` / `15` | live | Levels of `fixed` mode (0–15). |
| `preview.blocks.keep-pairs` | `true` | live | Never draw half of a pair (double chest, door, bed, tall plant, extended piston): a half hidden by occlusion is drawn after all, a half whose partner is cut (block cap, radius, world height) is drawn as its single form. `false`: the behaviour before 1.4.0. |
| `preview.fluids.mode` | `"quads"` | live | Water and lava: `quads` (flat translucent rectangles in the fluid's colour at its height), `blocks` (a stand-in block per surface block, squashed to the fluid height), `off`. |
| `preview.fluids.water-color` / `lava-color` | `"B42C529E"` / `"FFD45A12"` | live | `AARRGGBB` colours of the quads; side faces are darkened like the client darkens block sides. |
| `preview.fluids.water-block` / `lava-block` | `"minecraft:blue_stained_glass"` / `"minecraft:magma_block"` | live | Stand-in blocks of mode `blocks`; `""` hides that fluid. |
| `preview.content.signs` / `banners` / `heads` / `pots` / `campfires` / `lecterns` | all `true` | live | Draw sign text, banner patterns, head skins, pot sherds, campfire items, the lectern's book. Off: that block is drawn as before 1.4.0. |
| `preview.content.max-entities` | `128` | live | Extra displays per preview (sign text, campfire items, lectern books), nearest first; banners, heads and pots replace their block and cost nothing. Blocks are never dropped for contents. |
| `preview.content.text-range` | `8` | live | Miniature only: sign text is sent to players within this many blocks of the jar; `0` = never. |
| `preview.content.max-text-bytes` | `1024` | live | A sign side whose text component is larger is sent as plain text (4 lines of 64 characters). |
| `performance.max-millis-per-tick` | `2.0` | live | Wall-clock budget per server tick for all background work of the plugin. |
| `performance.packets-per-tick` | `512` | live | Preview packets per tick across all viewers. |
| `performance.snapshot-reads-per-tick` | `16384` | live | Upper cap of interior block reads per tick. |
| `performance.snapshot-cache-mb` | `64` | live | Memory of the interior snapshot cache (LRU). |
| `performance.outside-cache-mb` | `32` | live | Memory of the cache of the outside world around placed jars. |
| `performance.viewer-scan-ticks` | `5` | – | Accepted and ignored. |
| `voice.enabled` | `true` | live | Route voice through the glass of jars with PumpkinVoice (see *Optional integrations*). |
| `voice.out-gain` | `0.4` | live | Loudness of the people inside for the holder, per wall (0.05–1). Walls compound (0.4, 0.16, …). |
| `voice.in-gain` | `1.0` | live | Loudness of the holder for the people inside (0.1–1). |
| `voice.in-boost` | `1.3` | live | Extra loudness of the holder inside (1–2). |
| `voice.muffle` | `true` | live | Muffle what passes through a wall (the PumpkinVoice effect, one more step per wall). |
| `voice.carried-bystander-radius` | `0` | live | Players within this many blocks of a carrier also hear a carried jar and are heard inside; `0` = off (private to the carrier), max 16. |
| `voice.placed-range` | `0` | live | Range around a placed jar in which players hear and are heard through the glass; `0` = the voice plugin's own distance (max 1024). |
| `voice.relay-whisper` | `false` | live | Relay whispers through the glass too. |
| `voice.max-depth` | `8` | live | Deepest nesting of jars (in each other) the voice follows (1–8). |
| `distant-horizons.enabled` | `true` | live | Ask the Distant Horizons support plugin to cap the interior world (see *Optional integrations*). |
| `distant-horizons.interior-render-distance` | `0` | live | Render distance in chunks for the interior world, `0` = no LODs there (max 4096). |

## Optional integrations

Both integrations are **soft**: with the other plugin missing, too old, or disabled in the config,
World in a Jar behaves exactly as without them. Neither is a declared dependency (the plugin loads
in any order); the plugin asks for them over Pumpkin's plugin-to-plugin messages, at most every ten
seconds while nobody answers, logs one info line when the state changes (for example
`PumpkinVoice 1.2.0 found: jar voice routing is on`, `PumpkinVoice is not loaded: …`,
`… has no addon API (an older release): …`), and does no work per tick while the other side is not
connected.

On Pumpkin 0.3.0 the other plugin must be a build for plugin API v0.2. The server refuses a build
for the old API (such as the PumpkinVoice 1.2.0 fork below), and World in a Jar then runs without
it, as if it were not installed.

### PumpkinVoice (Simple Voice Chat)

Voice crosses the glass of a jar: the people inside a carried jar are heard by the carrier, quiet
and muffled, and the carrier is heard inside, clearly, from the ceiling. A placed jar relays within
voice range of its glass. Nested jars chain hop by hop (quieter and more muffled each time, loops
cut, at most 8 deep). A spectator speaks and hears from their body: following a carrier from inside
a jar they are *inside* the jar, inspecting a jar from outside they are outside. Jars in an ender
chest, dropped, in a container or in an unknown place relay nothing; two jars never hear each other.
The plugin only sends the *topology* (who is in which jar, who holds which jar) when it changes;
nothing happens per audio frame.

This needs a PumpkinVoice with the addon API, which upstream releases do not have yet:
[hmdnnrmn/PumpkinVoice#6](https://github.com/hmdnnrmn/PumpkinVoice/pull/6). An upstream release
without the API is detected and ignored (log: `PumpkinVoice has no addon API (an older release)`). The tunables are
`voice.*` above. A table that PumpkinVoice has lost (it restarted, or a lease of 15 s ran out
without a renewal) is sent again within seconds.

### Distant Horizons

The interior world holds the interiors of every jar side by side; a client with Distant Horizons
must not receive LODs of other people's jars. With the Distant Horizons support plugin
(`DistantHorizonsSupportPumpkin`) in a release that has the world policy API
([filiphsps/pumpkin-plugins#224](https://github.com/filiphsps/pumpkin-plugins/pull/224)) World in a
Jar sets a render-distance policy for the interior world (`distant-horizons.interior-render-distance`,
`0` = no LODs), renews it every 20 seconds, sets it again when the support plugin restarted, and
clears it when it is unloaded or the integration is disabled. An upstream release without the API
answers without a version and is ignored (`DistantHorizonsSupportPumpkin has no world policy API (an older release)`).

The support plugin only accepts policies from plugins it allows: add `WorldInAJar` to the
`api.allowed` list of the support plugin's configuration, or the log says `DistantHorizonsSupportPumpkin does not allow WorldInAJar to set world policies`.

Verification state: the exchange is tested against the real PumpkinVoice 1.2.0 fork build and, for
Distant Horizons, against a fixture plugin that answers the documented messages (the real support
plugin could not be loaded by the server build used for tests: it was built for another iteration of
the plugin API; `scripts/bot-test.sh` skips `dh_real` loudly then). Whether a Distant Horizons client
really shows no LODs, and how the voice sounds, needs a human with the real client: see
`docs/TESTING.md`, plan 14.

## Differences from the Paper plugin

What a player or admin will notice (details and the reasons are in
[`docs/port/PARITY.md`](docs/port/PARITY.md); everything not listed behaves like the Java plugin):

- **Permission names**: `WorldInAJar:enter` instead of `worldinajar.enter`, and so on.
- **Crafting** shows a stand-in item (knowledge book / debug stick) for a moment before it turns
  into the jar / portal side: Pumpkin recipes cannot output custom items.
- **Carried-jar insertion**: as in Java, a click on a carried jar with a stack on the cursor sends
  the stack inside. Hovering the jar and pressing 1–9 or F (the 1.2.0 gesture) also still works.
- **Mobs through portals** are re-created on the other side with everything the API exposes
  (name, health, equipment, age, colours, owner, profession); villager trades, wolf/cat variants,
  potion effects and the UUID are lost. Players and items cross unchanged.
- **Previews**: the miniature and the outside view are drawn from the plugin's own snapshots
  instead of the live world; occupants and mobs are shown as scaled mannequins/mobs (real
  entities that the plugin manages and sweeps), not packet-only copies. Sleeping bodies of
  spectators are only marked. The outside view of an unloaded area is the last cached picture.
  Every preview block carries its own light instead of the light at one point, the miniature's
  cubes touch (no gaps between them), and mirrors carry no names by default. Pairs are never
  drawn cut in half (the Java plugin drew the cut halves), water and lava are drawn as
  translucent surfaces (the Java plugin's fluid displays showed nothing), and sign text, banner
  patterns, head skins, pot sherds, campfire items and lectern books are shown (the Java plugin
  drew none).
- **Turning jars** is new: the Java plugin always kept the portal on the stored side. The port
  turns a placed jar so that the side that faced the player who broke it faces the placer
  (`jar.rotate-on-place = false` restores the Java behavior).
- **Interior weather and mob spawning**: Pumpkin shares game rules, spawn point and weather rules
  between worlds, so the interior world itself stays clear; occupants see the time and weather of
  the world their jar stands in, per player. `interior.mob-spawning = false` applies to chunks
  generated afterwards.
- **Arrival points** are checked: a player (or a mob, or an item) never arrives inside a block;
  the nearest free spot is used. A completely built-full jar refuses entry through its portal.
- **Teleport allowed worlds**: a short stay in a listed world (another plugin's parking world) is
  not an exit from the jar.
- **Teleport / respawn isolation** works by undoing a teleport on the next tick (and a corrective
  teleport after a respawn) instead of cancelling it before it happens.
- **Walking through portals** is detected by polling positions once per tick (no move events).
- **`/jar back`** has pagination (more than 54 jars) and also removes the glass of a placed jar
  that sits in an unloaded chunk.
- **Anvil renames** are picked up within a second of the item being seen, not instantly.
- **Worlds**: the overworld, nether and end of the default level share one folder name in
  Pumpkin; jars are stored with a *world key* (`world|minecraft:overworld`, …). Jars from before
  1.0 (stored as plain `world`) are the overworld's. Jars work in all three dimensions.
- **Interior content** is kept as snapshots that are refreshed while somebody is inside; changes
  the world makes by itself (fluids, pistons, falling blocks) reach the snapshot within about two
  seconds, edits by players at once.
- **Config**: `entity-preview`, `block-refresh-ticks`, `heads`, `viewer-scan-ticks` and the two
  `combination-*` keys are accepted and ignored.

## Known limits

- Things that need a real client were checked with a headless test client only: the look of the
  miniature and its light, the fluid surfaces, sign text, items in place of banners, heads and
  pots, the lectern book, the sky and rain inside a jar, the poses and the arm swing of mirrors,
  the skins of mannequins, the camera lock of spectating, and every Distant Horizons interaction.
  See `docs/TESTING.md` for the manual checklists.
- Jars turn in quarter turns around the vertical axis only; the sky inside a jar is not turned
  with it.
- The arrival check outside a jar reads the outside world only where it is loaded, else the jar's
  outside cache; a spot with neither is used as it is.
- The lore of jar items lying in a chest is refreshed when the item enters an inventory (Pumpkin
  cannot list the containers of a world). Jar items on the ground are refreshed where they lie.
- Work on a jar nobody is near (placing or clearing blocks, cleaning a chest, dropping a stack)
  loads the chunk for a moment and is done at once. Mobs that come out of a jar and entities to be
  removed wait until a player comes near: Pumpkin loads a chunk's saved entities only for players.
  Queued work survives restarts.
- A trapped plugin (a bug) is unloaded by Pumpkin until the next restart; the plugin is written
  without panics to avoid this.
- No `/reload` support for plugin recipes (Pumpkin wipes them); restart instead.
- Distant Horizons and PumpkinVoice need the forks linked under *Optional integrations* (until
  those are merged); the audio and the LOD behavior were not heard or seen with a real client.

## Building from source

```
scripts/dev.sh test       # unit tests of the pure crate (crates/wiaj-core)
scripts/dev.sh build      # release wasm: target/wasm32-wasip3/release/world_in_a_jar.wasm
scripts/dev.sh release    # tests + build + release/world_in_a_jar-<version>.wasm
```

Needs Rust ≥ 1.100 with the `wasm32-wasip3` target. The plugin crate pins the Pumpkin plugin API
(git tag `0.3.0+26.4-26.70`); `.cargo/config.toml` sets the target. Always build with `--release`
(the scripts do).

## Testing

- `scripts/dev.sh test` – 699 unit tests of the pure logic.
- `SMOKE_COMMANDS=$'jar selftest' scripts/dev.sh smoke 25` – boots `run/pumpkin` headless, runs the
  console selftest (87 checks of host calls that need no player) and fails on any plugin error.
- `scripts/bot-test.sh` – plays 76 in-game scenarios with a headless bot client against a
  throwaway server (join, place, enter, combine, break, walk through portals, spectate, recall,
  relog, GourdPerms…); see [`docs/BOT_TESTING.md`](docs/BOT_TESTING.md).
  On Pumpkin 0.3.0, 66 run (1 834 checks); the 10 that need PumpkinVoice, the Distant Horizons
  plugins or GourdPerms are skipped loudly until those have builds for plugin API v0.2.
- `docs/TESTING.md` – the manual checklists for what the bot cannot see.
- `docs/PERFORMANCE.md` – measured per-tick cost of the plugin.

## License

No license file is shipped: the Java plugin this is ported from declares none, and this port does
not invent one. All rights remain with the author until a license is chosen.
