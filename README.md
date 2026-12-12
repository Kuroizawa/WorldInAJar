# World in a Jar for Pumpkin MC

*A whole persistent world, small enough to carry.*

World in a Jar lets players craft glass jars that contain real, persistent, enterable miniature
worlds. Place a jar and its interior appears inside the glass as a live miniature scene. Step
through its portal to build, store items and share the space at full size, then pick the jar up
without losing anything inside. This is the Rust/WebAssembly port of the Paper plugin of the same
name for [Pumpkin MC](https://github.com/Pumpkin-MC/Pumpkin).

Version **1.2.0**.

## Requirements

- A Pumpkin server built from **commit `baf84cb` or newer** (current `master` / nightly builds;
  the version string reads `0.2.2+26.3-26.63` or later). The plugin is compiled against the
  plugin API of tag `0.2.2+26.3-26.60` (WIT v0.1, `wasm32-wasip2`), which such a server loads.
  Older builds crash the server when a client presses TAB on a plugin command, and lack the item
  and chunk fixes the plugin relies on.
- Minecraft Java Edition 26.3 clients (protocol 777). Bedrock players can play, but see no
  previews (the previews are Java packets).
- No other plugin is required. [GourdPerms](https://codeberg.org/stormyyy/GourdPerms) is
  optional (see *Permissions*), and so are PumpkinVoice and the Distant Horizons support plugin
  (see *Optional integrations*).

## Install

1. Stop the server.
2. Copy `world_in_a_jar-1.2.0.wasm` into the server's `plugins/` folder.
3. Start the server. The plugin approves its two file permissions (`fs.read.data`,
   `fs.write.data`) when `ask_permission_confirmation = false` in `pumpkin.toml` (the default
   setup), or asks once. On the first start it creates `plugins/data/WorldInAJar/config.toml`,
   `jars.json` and the interior world `world_in_a_jar`.

**Back up `plugins/data/WorldInAJar/` and the interior world (`world/world_in_a_jar/`) together**
while the server is stopped. The cell numbers in `jars.json` say where each jar's interior lives,
so never keep only one of the two. Do not edit `jars.json` while the server runs.

## Quick start

1. **Craft** a jar: seven glass blocks (`G G / G G / GGG`). The crafting result first shows a
   stand-in item (a knowledge book) and turns into the real *World in a Jar* within a few ticks.
   Operators and everybody with `WorldInAJar:create` can also use `/jar create`.
2. **Place** it like a block. Its portal is the side that faces you.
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
runs a non-op player against a real GourdPerms 1.4.1). GourdPerms' command takes the node as a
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
| `jar.last-holder-minutes` | `5` | live | Minutes a player must continuously hold a jar to become its recall holder (`/jar back`). |
| `isolation.teleports` | `true` | live | Block teleports that cross the jar boundary (commands, pearls, other plugins); outside→inside is redirected to the real jar, inside→outside is cancelled. |
| `isolation.respawns` | `true` | live | Deaths inside a jar respawn inside it; a bed inside sets a per-jar respawn point. |
| `transfer.players` | `false` | live | Players enter and leave a jar by walking into its portal. Off: only a right-click on the portal does. Inside a carried jar, walking into the portal watches the outside through the carrier; nobody is thrown out. |
| `transfer.mobs` | `true` | live | Mobs that walk through a portal are re-created on the other side. |
| `transfer.mob-blacklist` | villager, wandering trader, ender dragon, wither | live | Mob types that never go through. |
| `interior.world` | `"world_in_a_jar"` | restart | Name of the shared interior world. |
| `interior.base-y` | `64` | fixed | Base height of cells. |
| `interior.cell-gap` | `528` | fixed | Spacing between cell squares (see the comment in the file). |
| `interior.allocation-stride` | `320` | fixed | Fixed space reserved per cell; keep it ≥ `jar.scale × jar.max-combined-size`. |
| `interior.mob-spawning` | `true` | new | `false` generates *new* interior chunks with the void biome (no natural spawns). |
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
- **Carried-jar insertion with the cursor** is replaced by hovering the jar and pressing 1–9 or F.
- **Mobs through portals** are re-created on the other side with everything the API exposes
  (name, health, equipment, age, colours, owner, profession); villager trades, wolf/cat variants,
  potion effects and the UUID are lost. Players and items cross unchanged.
- **Previews**: the miniature and the outside view are drawn from the plugin's own snapshots
  instead of the live world; occupants and mobs are shown as scaled mannequins/mobs (real
  entities that the plugin manages and sweeps), not packet-only copies. Sleeping bodies of
  spectators are only marked. The outside view of an unloaded area is the last cached picture.
- **Interior weather and mob spawning**: Pumpkin shares game rules, spawn point and weather rules
  between worlds, so the interior has per-player clear weather instead of a world rule, and
  `interior.mob-spawning = false` applies to chunks generated afterwards.
- **Explosions and pistons** do not tell the plugin which blocks they touch: jar glass is
  repaired by a periodic integrity sweep instead of being protected up front.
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
  miniature, the skins of mannequins, the camera lock of spectating, and every Distant Horizons
  interaction. See `docs/TESTING.md` for the manual checklists.
- The lore of jar items lying in a chest or on the ground is refreshed when the item is picked
  up or enters an inventory (Pumpkin's inventory-open event does not say which inventory opens).
- Pumpkin cannot load chunks for a plugin: work on a jar nobody is near waits until its chunks are
  loaded (it is queued and survives restarts).
- A trapped plugin (a bug) is unloaded by Pumpkin until the next restart; the plugin is written
  without panics to avoid this.
- No `/reload` support for plugin recipes (Pumpkin wipes them); restart instead.
- Distant Horizons and PumpkinVoice need the forks linked under *Optional integrations* (until
  those are merged); the audio and the LOD behavior were not heard or seen with a real client.

## Building from source

```
scripts/dev.sh test       # unit tests of the pure crate (crates/wiaj-core)
scripts/dev.sh build      # release wasm: target/wasm32-wasip2/release/world_in_a_jar.wasm
scripts/dev.sh release    # tests + build + release/world_in_a_jar-<version>.wasm
```

Needs Rust ≥ 1.99 with the `wasm32-wasip2` target. The plugin crate pins the Pumpkin plugin API
(git tag `0.2.2+26.3-26.60`); `.cargo/config.toml` sets the target. Always build with `--release`
(the scripts do).

## Testing

- `scripts/dev.sh test` – 531 unit tests of the pure logic.
- `SMOKE_COMMANDS=$'jar selftest' scripts/dev.sh smoke 15` – boots `run/pumpkin` headless, runs the
  console selftest (host calls that need no player) and fails on any plugin error.
- `scripts/bot-test.sh` – plays 39 in-game scenarios (38 with the default tools; `dh_real` is skipped without the real support plugin) with a headless bot client against a
  throwaway server (join, place, enter, combine, break, walk through portals, spectate, recall,
  relog, GourdPerms…); see [`docs/BOT_TESTING.md`](docs/BOT_TESTING.md).
- `docs/TESTING.md` – the manual checklists for what the bot cannot see.
- `docs/PERFORMANCE.md` – measured per-tick cost of the plugin.

## License

No license file is shipped: the Java plugin this is ported from declares none, and this port does
not invent one. All rights remain with the author until a license is chosen.
