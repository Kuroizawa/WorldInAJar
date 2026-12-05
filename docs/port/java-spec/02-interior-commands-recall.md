# Java behavioral spec 02 — plugin bootstrap, interior world, commands, recall

Scope: `WorldInAJar`, `InteriorService`, `TeleportPolicy`, `JarCommand`, `JarBackService`,
`DistantHorizonsIntegration`, `ServerPlatform`, `RuntimeAdapter`, `RuntimeAdapterLoader`,
`config.yml`, `plugin.yml`.

Source root: `~/IdeaProjects/WorldInAJar`. Unless a path is given, a citation
`File.java:N` refers to `src/main/java/worldInAJar/File.java`. Adapter
implementations live in a separate Gradle module and are cited with the prefix `adapters/…`
(full path `adapters/v1_21_11/src/main/java/worldInAJar/adapter/v1_21_11/…`).

This document describes what the Java does. It does not propose a port design. Where the Java
does *not* do something a reader might expect (for example: there is no floor, no light, no
saved return location), that absence is stated explicitly because it is part of the behavior.

Conventions used below:

- "Tick" = one server tick (nominally 50 ms). All scheduler calls are Bukkit scheduler calls on
  the server (main) thread unless marked async.
- `§x` sequences are legacy Minecraft formatting codes and are part of the literal strings:
  `§a` green, `§c` red, `§6` gold, `§e` yellow, `§7` gray, `§f` white.
- "Assembly cell" = one unit cube of a jar's exterior shape (`JarAssembly.Cell(x,y,z)`), each of
  which corresponds to one `scale × scale × scale` cube of blocks in the interior world.
- "Layout cell" / "cell origin" = `CellLayout.Cell(minX,minY,minZ)`, the interior-world block
  coordinates at which a jar's assembly cell `(0,0,0)` starts.

---

## 0. Resources

### 0.1 `plugin.yml` (`src/main/resources/plugin.yml`)

| Key | Value | Line |
|---|---|---|
| `name` | `WorldInAJar` | 1 |
| `version` | `'${version}'` (expanded from Gradle `version` at build time) | 2 |
| `main` | `worldInAJar.WorldInAJar` | 3 |
| `api-version` | `'1.21.11'` | 4 |
| `load` | `POSTWORLD` (plugin enables after the default worlds are loaded) | 5 |
| `description` | `Persistent, enterable miniature worlds inside craftable glass jars.` | 6 |
| `softdepend` | `[ProtocolLib, DHSupport]` | 7 |

Command (plugin.yml:8-12):

- name `jar`
- description `Manage World in a Jar`
- usage `/jar <create|give|list|reload|exit|back|admin>` (never actually shown, because the
  executor always returns `true`; see §4)
- aliases `worldinajar`, `wiaj`

Permissions (plugin.yml:13-41):

| Node | Description (verbatim) | Default |
|---|---|---|
| `worldinajar.enter` | `Enter placed jars` | `true` (everyone) |
| `worldinajar.exit` | `Exit a jar with the command` | `true` |
| `worldinajar.back` | `Retrieve jars you were the last holder of with /jar back` | `true` |
| `worldinajar.create` | `Create a blank jar item` | `true` |
| `worldinajar.give` | `Give blank jar items to players` | `op` |
| `worldinajar.list` | `List persistent jars` | `op` |
| `worldinajar.reload` | `Reload configuration and persistence` | `op` |
| `worldinajar.admin` | `Administrative jar commands (/jar admin info\|enter\|exit) and unrestricted pickup` | `op`; children `worldinajar.give: true`, `worldinajar.list: true`, `worldinajar.reload: true` |

`worldinajar.enter` is not checked by any class in this document (it is checked in
`JarListener`).

### 0.2 `config.yml` (`src/main/resources/config.yml`)

Full shipped file, keys and shipped values. The "Read by / when" column covers the classes in
this document; keys read only by other classes are marked "other spec".

| Key | Shipped value | Code default if key missing | Read by / when |
|---|---|---|---|
| `entity-preview` | `manequeen` | — | other spec (config.yml:2) |
| `distant-horizons.enabled` | `true` | `true` | `DistantHorizonsIntegration.start()`, once at enable (DistantHorizonsIntegration.java:32) |
| `distant-horizons.interior-render-distance` | `0` | `0`, clamped `max(0, v)` | `DistantHorizonsIntegration.start()`, once at enable (DistantHorizonsIntegration.java:42) |
| `jar.scale` | `32` | `32`, clamped to `[16, 256]` | `JarItems.create(UUID)`, **live on every call** (JarItems.java:41); used by `/jar create` and `/jar give` |
| `jar.max-combined-size` | `9` | — | other spec |
| `jar.last-holder-minutes` | `5` | `5`, clamped `max(1, v)` | `JarBackService` constructor only (JarBackService.java:54) |
| `isolation.teleports` | `true` | — | other spec (`JarListener`, live) |
| `isolation.respawns` | `true` | `true` | `JarListener.onRespawnInsideJar`, live (JarListener.java:407) |
| `interior.world` | `world_in_a_jar` | `"world_in_a_jar"` | `InteriorService` constructor only (InteriorService.java:55) |
| `interior.base-y` | `64` | `64` | `InteriorService` constructor only (InteriorService.java:57) |
| `interior.cell-gap` | `24` | **`8`** (differs from shipped value) | `InteriorService` constructor only (InteriorService.java:56) |
| `interior.allocation-stride` | `320` | `320` | `InteriorService` constructor only (InteriorService.java:58) |
| `interior.mob-spawning` | `true` | `true` | `InteriorService.loadWorld()`, once at enable (InteriorService.java:71-72) |
| `interior.combination-blocks-per-tick` | `2048` | `2048`, clamped `max(128, v)` | `InteriorService` constructor only (InteriorService.java:59-60) |
| `interior.combination-max-millis-per-tick` | `2.0` | `2.0`, clamped `max(0.25, v)` | `InteriorService` constructor only (InteriorService.java:61-63) |
| `preview.*` (all keys, config.yml:53-96) | see file | — | other spec (`PreviewService`), re-read on `/jar reload` because previews are restarted |

Consequence: `/jar reload` re-reads the config file from disk, but none of the `interior.*`,
`jar.last-holder-minutes` or `distant-horizons.*` values are re-applied, because the objects
that captured them are not reconstructed (see §1.4). They require a full plugin disable/enable.

---

## 1. `WorldInAJar` (plugin main) — `WorldInAJar.java`

### 1.1 Purpose

`JavaPlugin` subclass. The only place where services are constructed and wired; holds one
instance of each as a private field and exposes package-private accessors.

### 1.2 Fields (WorldInAJar.java:8-18)

| Field | Type | Notes |
|---|---|---|
| `runtime` | `RuntimeAdapter` | version/platform adapter |
| `repository` | `JarRepository` | |
| `items` | `JarItems` | |
| `interiors` | `InteriorService` | |
| `itemLore` | `JarItemLoreService` | |
| `previews` | `PreviewService` | |
| `transfers` | `PortalTransferService` | |
| `spectators` | `SpectatorService` | |
| `policy` | `TeleportPolicy` | |
| `back` | `JarBackService` | |
| `distantHorizons` | `DistantHorizonsIntegration` | |

All are `null` until `onEnable` assigns them; `onDisable` null-checks each because `onEnable`
may have thrown part-way.

### 1.3 `onEnable()` (WorldInAJar.java:20-54) — exact order

1. `saveDefaultConfig()` — writes the bundled `config.yml` to the data folder if absent (:21).
2. `runtime = RuntimeAdapterLoader.load(this)` (:22). May throw `IllegalStateException`
   (unsupported version / adapter cannot be instantiated), which aborts enabling.
3. `policy = new TeleportPolicy()` (:23).
4. `repository = new JarRepository(this)`, then `repository.load()` (:24).
5. `items = new JarItems(this)` (:25).
6. `interiors = new InteriorService(this, policy, runtime)`, then `interiors.loadWorld()` (:26).
   The interior world is created/loaded synchronously here. May throw `IllegalStateException`.
7. `distantHorizons = new DistantHorizonsIntegration(this)` (:27) — constructed only, not started.
8. `itemLore = new JarItemLoreService(this, repository, items, interiors)` (:28).
9. `previews = new PreviewService(this, interiors, runtime)` (:29).
10. `transfers = new PortalTransferService(this, repository, items, interiors, policy)` (:30).
11. `spectators = new SpectatorService(this, repository, items, interiors, previews, policy, runtime)` (:31).
12. `back = new JarBackService(this, repository, items, interiors, previews, itemLore)` (:32).
13. Recipe idempotency (:35-37): remove recipe key `<plugin>:world_jar` (:35, key built by
    `recipeKey()` :70-72), remove `items.portalSideRecipeKey()` (:36), then
    `removeLegacyCombinationRecipes()` (:37) which removes keys `<plugin>:combine_jars_2`
    through `<plugin>:combine_jars_9` inclusive (:74-78; loop `count = 2 .. 9`).
14. Register recipes: `addRecipe(items.recipe(this))` (:38), `addRecipe(items.portalSideRecipe())` (:39).
15. Register listeners: a new `JarListener(this, repository, items, itemLore, interiors,
    previews, transfers, spectators, policy)` (:40-42), then `back` (the `JarBackService`
    instance is itself a `Listener`) (:43).
16. Command: `executor = new JarCommand(this)`; `getCommand("jar")`; if `null` throw
    `IllegalStateException("jar command missing from plugin.yml")`; set `executor` as both the
    command executor and tab completer (:44-47).
17. Start services, in this order: `previews.start(repository)` (:48), `transfers.start()`
    (:49), `spectators.start()` (:50), `back.start()` (:51), `distantHorizons.start()` (:52).
18. Log at INFO: `"Loaded " + repository.all().size() + " persistent world jar(s)."` (:53).

Tasks started directly by classes in this document during enable: `JarBackService` holder scan
(§5.4). `InteriorService` starts no task at enable; its world-job timer is created lazily (§3.9).

### 1.4 `onDisable()` (WorldInAJar.java:56-68) — exact order

Each step is guarded by a `!= null` check on the field unless noted.

1. `distantHorizons.stop()` (:57)
2. `back.stop()` (:58)
3. `spectators.stop()` (:59)
4. `transfers.stop()` (:60)
5. `previews.stop()` (:61)
6. `interiors.stop()` (:62)
7. `repository.close()` (:63) — shuts down the async saver (waits up to 5 s) and does a final
   synchronous save (JarRepository.java:80-89).
8. `runtime.close()` (:64) — default no-op (RuntimeAdapter.java:38-39).
9. Remove recipe `world_jar` (:65, unguarded), remove `items.portalSideRecipeKey()` if `items
   != null` (:66), `removeLegacyCombinationRecipes()` (:67, unguarded).

Players who are inside jar interiors at disable are **not** teleported out; only their
per-player weather/time overrides are reset by `interiors.stop()` (§3.8.9).

### 1.5 `reloadPlugin()` (WorldInAJar.java:80-84) — invoked by `/jar reload`

1. `reloadConfig()` — re-reads `config.yml` from disk into the plugin's config object.
2. `repository.load()` — flushes pending async saves, clears all in-memory records/metadata,
   and re-reads `jars.yml` (JarRepository.java:34-76).
3. `previews.stop()`.
4. `previews.start(repository)`.

Not touched by reload: `InteriorService` (its captured config values, `sessions`,
`readyCells`, `processingCells`, queued operations, retained chunks), `JarBackService`
(`holdMillis`, `holdings`, scan task), `SpectatorService`, `PortalTransferService`,
`DistantHorizonsIntegration`, the interior world's game rules, recipes, listeners, and the
`JarListener` instance. Keys that are read live elsewhere (`isolation.*`, `jar.scale`,
`preview.*` via the restarted `PreviewService`) take effect.

### 1.6 Accessors (WorldInAJar.java:86-92)

Package-private: `repository()`, `items()`, `interiors()`, `spectators()`, `transfers()`,
`policy()`, `back()`. There is no accessor for `runtime`, `itemLore`, `previews`, or
`distantHorizons`.

---

## 2. `TeleportPolicy` — `TeleportPolicy.java`

### 2.1 Purpose

Marks teleports issued by this plugin so the boundary guard in `JarListener.onBoundaryTeleport`
(which calls `policy.isPermitted(player)`, JarListener.java:340) can let them through while
blocking/redirecting every other teleport that crosses between the interior world and any other
world.

### 2.2 Field

- `permitted: Set<UUID>` (`HashSet`) — player UUIDs with a plugin teleport currently in
  progress (TeleportPolicy.java:16). Not thread-safe; server thread only.

### 2.3 Methods

`boolean teleport(Player player, Location destination)` (TeleportPolicy.java:18-25)

1. Add `player.getUniqueId()` to `permitted`.
2. Call `player.teleport(destination)` (synchronous Bukkit teleport; fires
   `PlayerTeleportEvent` synchronously inside this call, during which `isPermitted` is true).
3. In a `finally` block, remove the UUID from `permitted` (also on exception).
4. Return the boolean result of `player.teleport`.

`void permitted(Player player, Runnable action)` (TeleportPolicy.java:27-34)

1. Add UUID; 2. run `action`; 3. `finally` remove UUID. Used for actions that teleport
indirectly (e.g. `setSpectatorTarget`, SpectatorService.java:337).

`boolean isPermitted(Player player)` (TeleportPolicy.java:36-38, package-private) — returns
`permitted.contains(uuid)`.

Notes: the marker is a set, not a counter. A nested permitted teleport for the same player
would clear the mark when the inner call returns, leaving the remainder of the outer call
unmarked. The mark only exists for the duration of the synchronous call; it would not cover an
asynchronous teleport (`RuntimeAdapter.teleport`, which is async on Paper) — `InteriorService`
and `JarCommand` always use the synchronous `policy.teleport`.

---

## 3. `InteriorService` — `InteriorService.java`

### 3.1 Purpose

Owns the single interior world. Maps jar records to their interior cell, builds/repairs the
barrier shell of a cell, copies cell contents when jars are combined/detached, erases cells,
serializes all of that work through a one-at-a-time operation queue executed by a per-tick
budgeted job runner, holds chunk tickets for the duration of each operation, and tracks which
player is "inside" which jar (sessions) together with the per-player weather/time override.

### 3.2 Fields (InteriorService.java:30-49)

| Field | Type | Meaning |
|---|---|---|
| `plugin` | `JavaPlugin` | |
| `policy` | `TeleportPolicy` | |
| `runtime` | `RuntimeAdapter` | |
| `worldName` | `String` | `interior.world`, default `"world_in_a_jar"` (:55) |
| `gap` | `int` | `interior.cell-gap`, code default `8` (:56); shipped config `24` |
| `baseY` | `int` | `interior.base-y`, default `64` (:57) |
| `stride` | `int` | `interior.allocation-stride`, default `320` (:58) |
| `worldOperationsPerTick` | `int` | `max(128, interior.combination-blocks-per-tick [default 2048])` (:59-60) |
| `worldWorkNanosPerTick` | `long` | `(long)(max(0.25, interior.combination-max-millis-per-tick [default 2.0]) * 1_000_000)` (:61-63) |
| `sessions` | `Map<UUID playerId, UUID jarId>` (`HashMap`) | which jar each player is inside (:39) |
| `worldJobs` | `Deque<WorldJob>` | jobs executed by the tick runner, FIFO (:40) |
| `pendingOperations` | `Deque<PendingOperation>` | operations waiting to start (:41) |
| `processingCells` | `Set<Integer>` | layout-cell indices currently being built/copied into (:42) |
| `readyCells` | `Set<Integer>` | cell indices known built + boundary-current (in-memory cache) (:43) |
| `readinessWaiters` | `Map<Integer, List<Runnable>>` | callbacks to run when a processing cell finishes (:44) |
| `retainedChunkCounts` | `Map<Long, Integer>` | refcount per chunk key (:45) |
| `retainedChunks` | `Map<Long, Chunk>` | chunk object per retained key (:46) |
| `world` | `World` | the interior world, set by `loadWorld()` (:47) |
| `worldJobTask` | `BukkitTask` | the repeating runner, or `null` when idle (:48) |
| `operationActive` | `boolean` | true while one operation is between start and finish (:49) |

All constructor-read config values are captured once in the constructor
(InteriorService.java:51-64) and never re-read.

`chunkKey(x, z)` (static, :26-28) = `((long) z << 32) | (x & 0xffffffffL)`.

### 3.3 Interior world creation — `loadWorld()` (InteriorService.java:66-74)

1. `world = Bukkit.getWorld(worldName)` — reuse if already loaded.
2. If `null`: `world = runtime.createInteriorWorld(worldName, new EmptyGenerator())`.
3. If still `null`: throw `IllegalStateException("Paper could not create the jar interior world")`.
4. `world.setAutoSave(true)`.
5. `runtime.configureInteriorWorld(world, config.getBoolean("interior.mob-spawning", true))`.
6. `clearWeather()`.

`EmptyGenerator` (InteriorService.java:923-930) is a Bukkit `ChunkGenerator` whose
`shouldGenerateNoise`, `shouldGenerateSurface`, `shouldGenerateCaves`,
`shouldGenerateDecorations`, `shouldGenerateMobs`, `shouldGenerateStructures` all return
`false`, and which overrides nothing else. Result: every chunk is entirely air (a void world);
no bedrock layer, no flat layers, no structures, no generation-time mobs. No custom biome
provider and no fixed spawn location are supplied.

`runtime.createInteriorWorld` for 1.21.11 (adapters/…/AbstractRuntimeAdapter.java:46-56):
`new WorldCreator(worldName).environment(World.Environment.NORMAL).generator(generator)
.generateStructures(false)`, plus `.type(WorldType.FLAT)` when `flatPreset` is true (it is true
for every 1.21.11 platform), then `createWorld()`. The only other adapter source present in
the tree, the 26.1.1 Paper adapter, passes `flatPreset = false` with the comment "Paper 26.1.1
rejects an empty FLAT preset" (adapters/v26_1_1/…/paper/PaperRuntimeAdapter.java:19-24).

`runtime.configureInteriorWorld(world, mobSpawning)` (adapters/…/AbstractRuntimeAdapter.java:58-62):

1. Set boolean game rule looked up reflectively as `GameRule.SPAWN_MOBS`, falling back to
   `GameRule.DO_MOB_SPAWNING` (i.e. `doMobSpawning`), to `mobSpawning`.
2. Set boolean game rule `GameRule.ADVANCE_WEATHER`, falling back to
   `GameRule.DO_WEATHER_CYCLE` (i.e. `doWeatherCycle`), to `false`.
3. If neither field exists for a rule, log WARNING
   `"No game rule found for " + currentField + "/" + legacyField + "."` and skip
   (AbstractRuntimeAdapter.java:65-73).

Game rules are applied on every enable (also to a pre-existing world), not only at creation.

Things the plugin does **not** set on the interior world: difficulty, PVP, daylight cycle, time,
keep-spawn-loaded, world border, spawn location, hardcore, seed, view distance. They are left at
server defaults. Dimension type is the normal overworld (`Environment.NORMAL`), so the default
build height applies (`world.getMaxHeight()` is 320 on vanilla).

`clearWeather()` (public, InteriorService.java:369-375): `setStorm(false)`,
`setThundering(false)`, `setWeatherDuration(0)`, `setThunderDuration(0)`,
`setClearWeatherDuration(Integer.MAX_VALUE)`. Called only from `loadWorld()` within the classes
of this document. Separately, `JarListener` cancels any `WeatherChangeEvent` to raining and any
`ThunderChangeEvent` to thundering in the interior world at priority HIGHEST
(JarListener.java:463-471).

### 3.4 Cell geometry helpers

`CellLayout.Cell cell(JarRecord jar)` (InteriorService.java:77) =
`CellLayout.cell(jar.cell(), stride, gap, baseY)`. Note the `scale` parameter of
`CellLayout.cell` receives the **allocation stride**, not the jar's scale. `CellLayout.cell`
(CellLayout.java:6-21):

1. `side = max(1, (int) ceil(sqrt(index + 1.0)))`
2. `rowStart = (side - 1)²`; `offset = index - rowStart`
3. If `offset < side`: `gx = side - 1`, `gz = offset`; else `gx = offset - side`, `gz = side - 1`
4. `pitch = stride + gap` (defaults: `320 + 24 = 344` with the shipped config; `328` if
   `cell-gap` is absent from the file)
5. Result `Cell(minX = gx * pitch, minY = baseY, minZ = gz * pitch)`

So all cells have non-negative X/Z origin and the same `minY = baseY` (64).

`int maximumInteriorSize()` (:78) = `max(1, stride)`.
`int maximumInteriorHeight()` (:79) = `max(1, world.getMaxHeight() - baseY)` (256 by default).
`World world()` (:76).

For a jar with scale `S` and layout cell `c`, assembly cell `(ax, ay, az)` occupies interior
blocks `x ∈ [c.minX + ax*S, c.minX + ax*S + S - 1]`, same for y from `c.minY` and z from
`c.minZ`.

`boolean contains(JarRecord jar, Location location)` (InteriorService.java:435-444):

1. If `location.getWorld() != world` (reference comparison) → `false`.
2. `rel = location.getBlock{X,Y,Z}() - c.min{X,Y,Z}`.
3. If any `rel < 0` → `false`.
4. Return `jar.assembly().contains(relX / S, relY / S, relZ / S)` (integer division).

`boolean containsAssemblyBounds(JarRecord jar, Location location)` (:446-459): world check as
above; then with doubles, `min = c.min + assembly.min{X,Y,Z}() * S`,
`max = c.min + assembly.max{X,Y,Z}() * S`; returns `min ≤ coord < max` on all three axes using
the location's exact (non-floored) coordinates. This is the bounding box of the assembly, not
the exact shape.

`boolean isBoundary(JarRecord jar, Location location)` (:461-473): `false` unless
`contains(jar, location)`; otherwise compute `cell = rel / S`, `local = rel % S` per axis and
return `InteriorBoundary.isBarrier(assembly, Cell(cellX,cellY,cellZ), S, localX, localY, localZ)`.

`InteriorBoundary.isBarrier` (InteriorBoundary.java:7-15) is true when the block is on a face
of its assembly cell and the neighbouring assembly cell across that face is not part of the
assembly: `localX == 0 && !contains(x-1,y,z)` or `localX == S-1 && !contains(x+1,y,z)` or
`localY == 0 && !contains(x,y-1,z)` or `localY == S-1 && !contains(x,y+1,z)` or
`localZ == 0 && !contains(x,y,z-1)` or `localZ == S-1 && !contains(x,y,z+1)`.

`boolean isExitWall(Player player, Location block, JarRepository repository)` (:411-433):

1. `id = sessions.get(player uuid)`; `jar = id == null ? null : repository.byId(id)`.
2. If `jar == null`, or `!jar.hasPortal()`, or `!contains(jar, block)` → `false`.
3. `doorBlock = jar.doorBlockLocation()`; `tileX = doorBlock.blockX - jar.x()`,
   `tileY = doorBlock.blockY - jar.y()`, `tileZ = doorBlock.blockZ - jar.z()` (these equal the
   record's `doorX/doorY/doorZ`).
4. `minX = c.minX + tileX*S`, `minY = c.minY + tileY*S`, `minZ = c.minZ + tileZ*S`.
5. If `block.blockY < minY` or `block.blockY >= minY + S` → `false`.
6. By `jar.door()`:
   - `NORTH`: `block.blockZ == minZ` and `minX ≤ block.blockX < minX + S`
   - `SOUTH`: `block.blockZ == minZ + S - 1` and `minX ≤ block.blockX < minX + S`
   - `WEST`: `block.blockX == minX` and `minZ ≤ block.blockZ < minZ + S`
   - `EAST`: `block.blockX == minX + S - 1` and `minZ ≤ block.blockZ < minZ + S`
   - anything else → `false`

   i.e. the whole `S × S` inner face of the portal's assembly cell on the door side.
   `doorBlockLocation()` is `null` when the jar's outside world is not loaded
   (JarRecord.java:120-123), which would cause a `NullPointerException` at step 3.

### 3.5 What a prepared cell consists of

There is exactly one kind of structure: a hollow shell of `BARRIER` blocks one block thick on
the *inside* faces of the assembly's outer surface, plus two `BEDROCK` marker blocks below the
cell origin. Specifically:

- For every assembly cell and every block on any of its six faces (local coordinate `0` or
  `S-1` on some axis): `BARRIER` if `InteriorBoundary.isBarrier` is true for it, otherwise `AIR`
  (when built from scratch by `BoundaryJob`).
- Marker "built": `BEDROCK` at `(c.minX, c.minY - 2, c.minZ)`.
- Marker "boundary current": `BEDROCK` at `(c.minX, c.minY - 3, c.minZ)`.

There is **no** floor material other than the barrier layer at local `y = 0`, no glass, no
light sources, no light blocks, no decoration, no spawn platform. The inside of the shell is
whatever the void world contains (air). The usable interior volume of a single-cell jar is
therefore `(S-2)³` blocks; the player stands on the barrier floor at `c.minY + 1`. All block
writes use `setType(material, false)` (no physics / neighbour updates).

Readiness predicates:

- `isBuilt(jar)` (InteriorService.java:206-209): block at `(c.minX, c.minY - 2, c.minZ)` is `BEDROCK`.
- `isBoundaryCurrent(jar)` (:211-214): block at `(c.minX, c.minY - 3, c.minZ)` is `BEDROCK`.

Both use `world.getBlockAt`, which synchronously loads/generates the chunk if it is not loaded.
The second marker is a version stamp for the barrier layout: cells created by an older plugin
version have only the first marker and get a non-destructive repair pass.

`addBoundaryPreparation(stages, jar)` (:201-204): if `!isBuilt(jar)` append `BoundaryJob(jar)`;
else if `!isBoundaryCurrent(jar)` append `BoundaryRepairJob(jar)`; else append nothing.

### 3.6 Cell readiness state machine

Per layout-cell index (an `int`, `jar.cell()`), in memory only:

| State | Representation |
|---|---|
| Unknown / not verified | in neither set |
| Processing | in `processingCells` (never simultaneously in `readyCells`) |
| Ready | in `readyCells` |

`boolean isReady(JarRecord jar)` (:180-182) = `!processingCells.contains(jar.cell())`. Note
this is "not currently being processed", **not** "known built".

`beginProcessing(jar)` (private, :184-189): remove the cell from `readyCells`; add to
`processingCells`; if it was already present throw
`IllegalStateException("Interior cell is already being processed: " + jar.cell())`.

`finishProcessing(jar, completion)` (private, :191-199):

1. Remove cell from `processingCells`.
2. Add cell to `readyCells`.
3. Run `completion`.
4. In a `finally` (runs even if `completion` throws): remove the waiter list for this cell from
   `readinessWaiters`, and if non-null run every waiter in insertion order.

`boolean ensureBuilt(JarRecord jar)` (public, synchronous probe, :167-178):

1. If `!isReady(jar)` → return `false`.
2. If `readyCells.contains(jar.cell())` → return `true`.
3. If `world.isChunkLoaded(c.minX >> 4, c.minZ >> 4)` **and** `isBuilt(jar)` **and**
   `isBoundaryCurrent(jar)` → add to `readyCells`, return `true`. (The chunk-loaded check comes
   first so the marker probe never forces a synchronous chunk load.)
4. Otherwise call `ensureBuiltAsync(jar, () -> {})` and return `false`. The caller is expected
   to tell the user to wait and try again.

`void ensureBuiltAsync(JarRecord jar, Runnable completion)` (public, :112-119):

1. If the cell is in `processingCells`: append `completion` to
   `readinessWaiters[jar.cell()]` and return. (It will run after the in-flight processing
   finishes; no second build is queued.)
2. Else `beginProcessing(jar)`, then `scheduleEnsureBuilt(jar, completion, attempt = 0)`.

`scheduleEnsureBuilt(jar, completion, attempt)` (private, :121-141):

1. Define `retry = () -> retryLater(() -> scheduleEnsureBuilt(jar, completion, attempt + 1), jar, attempt)`.
2. `enqueueOperation(starter, failure = retry)` where `starter` is:
   `withLoadedChunks([jar], action, chunkFailure)` with
   - `action(chunks)`:
     1. `stages = []`; `addBoundaryPreparation(stages, jar)`.
     2. If `stages` is empty (already built and current): `releaseChunks(chunks)`;
        `finishProcessing(jar, completion)`; `finishOperation()`; return.
     3. Else `submit(new SequenceJob(stages, completion = () -> finishProcessing(jar, completion),
        failure = retry, cleanup = () -> { releaseChunks(chunks); finishOperation(); }))`.
   - `chunkFailure`: `retry.run(); finishOperation();`.

`retryLater(retry, jar, attempt)` (private, :143-150):

1. `delay = min(100, 1 << min(attempt, 6))` ticks → attempt 0: 1, 1: 2, 2: 4, 3: 8, 4: 16,
   5: 32, 6 and above: 64 (the `100` cap is never reached).
2. If `attempt == 0` or `attempt % 5 == 4`: log WARNING
   `"Retrying interior cell " + jar.cell() + " after a background processing failure (attempt " + (attempt + 2) + ")."`
3. `runTaskLater(plugin, retry, delay)` (sync).

Retries are unbounded. The cell stays in `processingCells` during the whole retry chain (so
`isReady` is false and `ensureBuilt` returns false).

### 3.7 Operation queue and chunk retention

Two levels exist: (a) *operations*, of which at most one is active at a time
(`operationActive`), and (b) *world jobs* inside the active operation, stepped by the tick
runner. Every public mutating entry point (`ensureBuiltAsync`, `copyRegionsAsync`,
`destroyCell`) creates one operation.

`record PendingOperation(Runnable starter, Runnable failure)` (:625).

`enqueueOperation(starter)` (:475-477) = `enqueueOperation(starter, () -> {})`.

`enqueueOperation(starter, failure)` (:479-482): append to `pendingOperations`; call
`startNextOperation()`.

`startNextOperation()` (:484-496):

1. If `operationActive` or the queue is empty → return.
2. `operationActive = true`; pop the first pending operation.
3. Run `operation.starter()`.
4. If it throws a `RuntimeException`: `operationActive = false`; log SEVERE
   `"Could not start interior operation: " + exception.getMessage()`; run `operation.failure()`;
   call `startNextOperation()` again.

`finishOperation()` (:498-501): `operationActive = false`; `startNextOperation()`.

`withLoadedChunks(jars, action, failure)` (:503-535):

1. `coordinates` = union of `interiorChunks(jar)` over all given jars.
2. For each coordinate call `runtime.loadChunk(world, x, z, generate = true)`; attach
   `.exceptionally(e -> { log WARNING "Could not load an interior chunk: " + e.getMessage(); return null; })`.
   - Paper: `world.getChunkAtAsync(x, z, true)` (adapters/…/paper/PaperRuntimeAdapter.java:18-21) — truly asynchronous load.
   - Bukkit/Spigot: a `runTask` on the next tick that calls `world.getChunkAt(x, z, generate)`
     synchronously and completes the future (adapters/…/AbstractRuntimeAdapter.java:84-95).
3. When **all** futures complete (`CompletableFuture.allOf(...).thenRun`):
   1. `loaded` = the non-null results.
   2. Define `completion`:
      1. If `loaded.size() != coordinates.size()` → `failure.run()`; return.
      2. `retainChunks(loaded)`.
      3. `action.accept(loaded)`; if it throws `RuntimeException`: `releaseChunks(loaded)`,
         log WARNING `"Could not prepare an interior operation: " + exception.getMessage()`,
         `failure.run()`.
   3. If currently on the primary thread run `completion` immediately; else if
      `plugin.isEnabled()` schedule it with `runTask` (next tick, sync); else drop it silently.

`interiorChunks(jar)` (:537-553): for each assembly cell, `minX = c.minX + ax*S`,
`minZ = c.minZ + az*S`, `maxX = minX + S - 1`, `maxZ = minZ + S - 1`; add every chunk
`(cx, cz)` with `minX >> 4 ≤ cx ≤ maxX >> 4`, `minZ >> 4 ≤ cz ≤ maxZ >> 4`. (Y is ignored;
chunks are full columns.) Note this covers the chunks of the assembly cells only — the marker
column `(c.minX, c.minZ)` is in this set only if the assembly has a cell with `ax == 0 && az == 0`
at some height.

`retainChunks(chunks)` (:555-563): per chunk, increment its refcount in `retainedChunkCounts`;
if the new count is `1`, call `chunk.addPluginChunkTicket(plugin)` and store the chunk in
`retainedChunks`.

`releaseChunks(chunks)` (:565-578): per chunk, look up the count; if absent skip; if `> 1`
decrement; else remove from both maps and `chunk.removePluginChunkTicket(plugin)`.

Chunk tickets are thus held from the moment the chunks of an operation finish loading until the
operation's cleanup, and at no other time. `InteriorService` does not keep occupied cells
loaded on its own.

### 3.8 The per-tick world-job runner

`submit(WorldJob job)` (:580-586): append to `worldJobs`; if `worldJobTask == null`, create it
with `runTaskTimer(plugin, this::runWorldJobs, 1L, 1L)` (sync; first run 1 tick later, then
every tick).

`runWorldJobs()` (:588-616), once per tick while the task exists:

1. `deadline = System.nanoTime() + worldWorkNanosPerTick`; `operations = 0`.
2. While `worldJobs` is non-empty **and** `operations < worldOperationsPerTick` **and**
   `System.nanoTime() < deadline`:
   1. `job = worldJobs.getFirst()` (peek; always the head — no round-robin).
   2. `quantum = min(128, worldOperationsPerTick - operations)`.
   3. For `index` in `0 .. quantum-1` while `System.nanoTime() < deadline`:
      `operations++`; if `job.step()` returns `true` → mark complete and break.
   4. If `step()` threw a `RuntimeException`: mark complete; log SEVERE
      `"Interior world job failed: " + exception.getMessage()`; print the stack trace;
      call `job.fail()`.
   5. If complete, remove the head job.
3. If `worldJobs` is empty and the task exists: cancel it and set `worldJobTask = null`.

Budget semantics: one `step()` call = one "operation" regardless of whether it changed a block
(a copy step that inspects an air block, or an entity step, costs the same 1). At most
`worldOperationsPerTick` steps run per tick, and the wall-clock deadline is checked before
every single step, so the runner stops at whichever limit is hit first. The time limit is
checked *before* a step, so one step may overrun the deadline.

`interface WorldJob` (:618-622): `boolean step()` — "performs at most one bounded world
operation and returns true when complete"; `default void fail() {}`.

#### 3.8.1 `SequenceJob` (:627-663)

Fields: `stages: Deque<WorldJob>`, `completion`, `failure`, `cleanup` (all `Runnable`).
Constructors: `(stages, completion)` → failure and cleanup no-ops; `(stages, completion,
cleanup)` → failure no-op; `(stages, completion, failure, cleanup)`.

`step()`:

1. While `stages` is non-empty: call `stages.getFirst().step()`; if it returns `false` return
   `false`; otherwise remove that stage and continue the loop **within the same call** (so the
   final step of one stage and the first step of the next are executed in a single counted
   operation).
2. When no stages remain: run `completion`; in `finally` run `cleanup`; return `true`.

`fail()`: run `failure`; in `finally` run `cleanup`.

If `completion` itself throws a `RuntimeException`, `cleanup` runs (from the `finally`), the
exception propagates to `runWorldJobs`, which then calls `fail()` → `failure` runs and
`cleanup` runs a **second** time.

#### 3.8.2 `BoundaryJob` — build a cell from scratch (:665-748)

Constructor state: `destination = cell(jar)`, `cells = List.copyOf(jar.assembly().cells())`,
`scale = S`, `floorArea = S*S`, `wallArea = max(0, S-2) * S`,
`operationsPerCell = floorArea*2 + wallArea*4`, `cellIndex = 0`, `operationIndex = 0`,
`marked = false`.

`step()`:

1. If `isBuilt(jar)` → return `true` (idempotent; also how the job ends on the step after the
   markers were written, although step 2 already returns `true`).
2. If `cellIndex >= cells.size()`: if not `marked`, set `BEDROCK` at
   `(minX, minY-2, minZ)` and at `(minX, minY-3, minZ)` (both `setType(…, false)`), set
   `marked = true`; return `true`.
3. `assemblyCell = cells[cellIndex]`; `local = operationIndex`; derive the local position, in
   this exact order of faces:
   1. `local < floorArea` → **bottom face**: `localX = local % S`, `localY = 0`, `localZ = local / S`.
   2. else `local -= floorArea`; if `< floorArea` → **top face**: `localX = local % S`,
      `localY = S-1`, `localZ = local / S`.
   3. else `local -= floorArea`; if `< wallArea` → **west wall (x = 0)**: `localX = 0`,
      `localY = local / S + 1`, `localZ = local % S`.
   4. else `local -= wallArea`; if `< wallArea` → **east wall (x = S-1)**: `localX = S-1`,
      `localY = local / S + 1`, `localZ = local % S`.
   5. else `local -= wallArea`; if `< wallArea` → **north wall (z = 0)**: `localX = local % S`,
      `localY = local / S + 1`, `localZ = 0`.
   6. else `local -= wallArea` → **south wall (z = S-1)**: `localX = local % S`,
      `localY = local / S + 1`, `localZ = S-1`.

   Walls cover `localY ∈ [1, S-2]` (the floor/ceiling rows are handled by the first two
   faces). The vertical edges are visited twice (once by an x-wall, once by a z-wall).
4. `material = isBarrier(assembly, assemblyCell, S, localX, localY, localZ) ? BARRIER : AIR`.
5. Set block at `(minX + ax*S + localX, minY + ay*S + localY, minZ + az*S + localZ)` to
   `material` with `setType(material, false)`.
6. `operationIndex++`; if `operationIndex >= operationsPerCell` → `operationIndex = 0`, `cellIndex++`.
7. Return `false`.

One block is written per step. For `S = 32` a single assembly cell costs
`2*1024 + 4*30*32 = 5888` steps plus one marker step. Note this job writes `AIR` onto face
blocks that are shared between two assembly cells (interior partitions), i.e. it clears
whatever was there.

#### 3.8.3 `BoundaryRepairJob` — add missing barriers only (:750-827)

Same constructor state as `BoundaryJob` (no `marked`). `step()`:

1. If `isBoundaryCurrent(jar)` → return `true`.
2. If `cellIndex >= cells.size()`: set `BEDROCK` at `(minX, minY-3, minZ)` (`setType(…, false)`); return `true`.
3. Compute `(localX, localY, localZ)` from `operationIndex` exactly as in `BoundaryJob` step 3.
4. Only if `isBarrier(...)` is true: set that block to `BARRIER` (`setType(…, false)`). Blocks
   that are not barrier positions are left untouched (never set to air).
5. Advance indices as in `BoundaryJob` step 6; return `false`.

Javadoc: "Adds only newly required barriers so upgrading cannot erase blocks at shared faces."

#### 3.8.4 `RegionCopyJob` — copy blocks then move entities (:829-919)

Input: `record InteriorCopy(JarRecord source, int offsetX, int offsetY, int offsetZ,
Set<JarAssembly.Cell> cells)` (:152-165). Compact constructor: if `cells == null` it becomes
the source assembly's full cell set; otherwise it becomes an immutable copy of
`cells ∩ source.assembly().cells()`. `includes(cell)` = `cells.contains(cell)`. Offsets are in
**assembly-cell units** (how far the source's assembly origin sits from the target's assembly
origin inside the target assembly).

Constructor state: `source = copy.source()`, `sourceCell = cell(source)`, `destinationCell`
(= `cell(target)`, passed in), `sizeX/Y/Z = source.interiorSize{X,Y,Z}()` (= width/height/depth
× source scale), `scale = source.scale()`, `cellVolume = scale³` (`Math.multiplyExact`, throws
`ArithmeticException` on overflow), `includedCells = List.copyOf(copy.cells())` (iteration
order of an immutable set — unspecified), `volume = includedCells.size() * cellVolume`
(`multiplyExact`), `offsetX/Y/Z = copy.offset{X,Y,Z}() * target.scale()` (block units, using
the **target's** scale), `index = 0`, `entities = null`, `entityIndex = 0`, `skippedBlocks = 0`.

`step()` — block phase, while `index < volume`:

1. `assemblyCell = includedCells[index / cellVolume]`; `local = index % cellVolume`.
2. `x = ax*scale + local % scale`; `z = az*scale + (local / scale) % scale`;
   `y = ay*scale + local / (scale*scale)`. (Iteration is x fastest, then z, then y: layer by
   layer from the bottom.)
3. `index++`.
4. `block` = source block at `(sourceCell.minX + x, sourceCell.minY + y, sourceCell.minZ + z)`.
5. If `block.getType().isAir()` (AIR, CAVE_AIR, VOID_AIR) or the type is `BARRIER` → return
   `false` (nothing copied; air never overwrites the destination, and source shell barriers
   are never copied).
6. `destination = (destinationCell.minX + offsetX + x, destinationCell.minY + offsetY + y,
   destinationCell.minZ + offsetZ + z)`.
7. If the destination block's type is **not** `BARRIER`: do
   `block.getState().copy(destination).update(true, false)` — a full block-state copy
   (block data plus tile-entity data such as container contents, sign text, etc.), forced,
   without physics. If that throws a `RuntimeException`: `skippedBlocks++`, and only when this
   is the first skip log WARNING
   `"Skipping an interior block that could not be copied at " + block.getX() + "," + block.getY() + "," + block.getZ() + ": " + exception.getMessage()`.
   If the destination **is** a barrier (the target's shell, already built by the preceding
   boundary stage), the source block is silently dropped.
8. Return `false`.

The source blocks are not modified by the copy (the caller erases the source cell afterwards
with `destroyCell`).

`step()` — entity phase, once `index >= volume`:

1. If `entities == null`: `entities = new ArrayList(world.getNearbyEntities(BoundingBox(
   sourceCell.min, sourceCell.min + (sizeX, sizeY, sizeZ))))` — every entity (including
   players) intersecting the source assembly's full bounding box. This snapshot is taken once.
   Processing continues in the same step.
2. If `entityIndex >= entities.size()` → return `true` (job complete).
3. `entity = entities[entityIndex++]`.
4. `tile{X,Y,Z} = floorDiv(entity.blockX/Y/Z - sourceCell.min{X,Y,Z}, source.scale())`.
5. If `!copy.includes(Cell(tileX, tileY, tileZ))` → return `false` (entity stays).
6. `moved = entity.getLocation().clone().add(destinationCell.minX + offsetX - sourceCell.minX,
   destinationCell.minY + offsetY - sourceCell.minY, destinationCell.minZ + offsetZ - sourceCell.minZ)`
   (yaw/pitch preserved).
7. If the entity is a `Player`: `success = policy.teleport(player, moved)`; otherwise
   `success = entity.teleport(moved)` (synchronous in both cases).
8. If `success` and it is a player: `sessions.put(player uuid, target.id())` and
   `applyEnvironment(player, target)`.
9. Return `false`.

One entity per step.

#### 3.8.5 `CellCleanup` — erase a cell (:932-964)

Constructor state: `cell = cell(jar)`, `assemblyCells = List.copyOf(jar.assembly().cells())`,
`scale`, `cellVolume = scale³` (`multiplyExact`), `volume = assemblyCells.size() * cellVolume`,
`index = 0`.

`step()`:

1. If `index >= volume`: set `AIR` at `(minX, minY-2, minZ)` and `(minX, minY-3, minZ)`
   (`setType(AIR, false)`); return `true`.
2. Else compute `(x, y, z)` exactly as `RegionCopyJob` step 1-2 and set the block at
   `(cell.minX + x, cell.minY + y, cell.minZ + z)` to `AIR` with `setType(AIR, false)`;
   `index++`; return `false`.

Every block of every assembly cell (shell and contents) is written to air, one per step —
`scale³` steps per assembly cell (32 768 for scale 32). Container contents are not dropped.

#### 3.8.6 `copyRegionsAsync(target, copies, completion)` (public, :81-85)

Used by `JarListener` for combination (copies: the old target record into its new position and
optionally the attached source jar; JarListener.java:741-768) and detachment (two calls, each
copying a subset of the old jar's cells into a fresh cell; JarListener.java:843-848).

1. `beginProcessing(target)` — throws if the target cell is already processing. Only the
   target is marked; sources are not.
2. `copySnapshot = List.copyOf(copies)`.
3. `scheduleCopy(target, copySnapshot, completion, attempt = 0)`.

`scheduleCopy(target, copies, completion, attempt)` (private, :87-110):

1. `required = [target] + every copy.source()`.
2. `retry = () -> retryLater(() -> scheduleCopy(target, copies, completion, attempt + 1), target, attempt)`.
3. `enqueueOperation(starter, failure = retry)` with `starter` =
   `withLoadedChunks(required, action, chunkFailure)`:
   - `action(chunks)`:
     1. `stages = []`; `addBoundaryPreparation(stages, target)`.
     2. `destinationCell = cell(target)`.
     3. For each copy, in list order: `addBoundaryPreparation(stages, copy.source())`, then
        append `new RegionCopyJob(copy, target, destinationCell)`.
     4. `submit(new SequenceJob(stages, completion = () -> finishProcessing(target, completion),
        failure = retry, cleanup = () -> { releaseChunks(chunks); finishOperation(); }))`.
   - `chunkFailure`: `retry.run(); finishOperation();`.

On retry the whole stage list is rebuilt and the copy restarts from index 0 (blocks already
copied are simply copied again; entities already moved are no longer inside the source bounds).

#### 3.8.7 `destroyCell(jar)` (public, :345-359)

1. `enqueueOperation(starter)` (failure no-op) with `starter` =
   `withLoadedChunks([jar], action, failure = this::finishOperation)`:
   - `action(chunks)`:
     1. `bounds = BoundingBox(c.min, c.min + (interiorSizeX, interiorSizeY, interiorSizeZ))`.
     2. Immediately (not budgeted) remove every non-player entity in `bounds`:
        `world.getNearbyEntities(bounds, e -> !(e instanceof Player)).forEach(Entity::remove)`.
     3. `submit(new SequenceJob([new CellCleanup(jar)], completion = () ->
        readyCells.remove(jar.cell()), cleanup = () -> { releaseChunks(chunks); finishOperation(); }))`.

No retry on chunk-load failure: the operation just ends and the cell is left as is.
`destroyCell` does not touch `processingCells` and does not move players.

#### 3.8.8 `destroy(jar)` (public, :328-343) — eject occupants, then erase

1. For each player id in a snapshot of `sessions.keySet()` whose session value equals `jar.id()`:
   1. Remove the session entry.
   2. `player = Bukkit.getPlayer(id)`; if `null` continue.
   3. `doorBlock = jar.doorBlockLocation()`.
   4. `destination` = if `doorBlock == null` (no portal, or outside world not loaded):
      `Bukkit.getWorlds().getFirst().getSpawnLocation()`; else
      `doorBlock.clone().add(0.5, 0.2, 0.5).add(door.modX * 1.5, 0, door.modZ * 1.5)`.
   5. `policy.teleport(player, destination)` (result ignored).
   6. `resetEnvironment(player)`.
2. `destroyCell(jar)`.

Only players with a *session* for the jar are ejected (not players merely located in the cell
without a session entry).

#### 3.8.9 `stop()` (public, :377-394)

In order: cancel `worldJobTask` if any and null it; clear `worldJobs`; clear
`pendingOperations`; `operationActive = false`; remove the plugin chunk ticket from every chunk
in `retainedChunks`; clear `retainedChunks` and `retainedChunkCounts`; clear `processingCells`,
`readyCells`, `readinessWaiters`; for every session key, if the player is online
`resetEnvironment(player)`; clear `sessions`. In-flight work is abandoned without running any
completion, failure, or waiter callbacks; a half-built cell has no marker and will be rebuilt
from scratch next time (a half-finished copy is not resumed).

### 3.9 Player sessions and environment

State: `sessions: playerId → jarId`. In-memory only; never persisted. It is reconstructed from
player positions by `syncSession`. **No return location, inventory, game mode, or any other
player state is saved on entry or restored on exit.** The exit destination is always derived
from the jar's current outside position/door (§3.9.4).

`applyEnvironment(player, jar)` (private, :396-404):

1. `player.setPlayerWeather(WeatherType.CLEAR)`.
2. `outside = jar.outsideLocation()` (`null` if the jar's recorded outside world is not loaded).
3. If `null`: `player.resetPlayerTime()`; return.
4. Else `player.setPlayerTime(outside.getWorld().getFullTime() - world.getFullTime(), true)`
   — a *relative* per-player time offset so the occupant sees the outside world's time of day.

`resetEnvironment(player)` (private, :406-409): `player.resetPlayerWeather()`;
`player.resetPlayerTime()`.

#### 3.9.1 `enter(player, jar)` (public, :216-225)

1. If `!jar.hasPortal()` → return (silently).
2. If `!ensureBuilt(jar)` → return (silently; a build may have been queued).
3. `sessions.put(player uuid, jar.id())` — **before** the teleport, so teleport/move event
   handlers already see the session.
4. If `policy.teleport(player, entryLocation(jar, player))` succeeds → `applyEnvironment(player, jar)`.
5. Else `sessions.remove(player uuid)`.

Permission (`worldinajar.enter`), clog checks and user messages are the caller's
responsibility (`JarListener`, JarListener.java:248-256).

#### 3.9.2 `forceEnter(player, jar)` (public, :228-237)

Admin entry "that works without a portal side and regardless of clogging".

1. If `!ensureBuilt(jar)` → return `false`.
2. `sessions.put(...)`.
3. If `policy.teleport(player, entryLocation(jar, player))` → `applyEnvironment`; return `true`.
4. Else remove the session; return `false`.

#### 3.9.3 `entryLocation(jar, player)` (public, :239-264)

Let `c = cell(jar)`, `S = jar.scale()`. Yaw and pitch of the result are always the player's
current yaw and pitch.

Without a portal (`!jar.hasPortal()`):

1. `first` = the assembly cell minimal by `y`, then `z`, then `x`.
2. Result = `(c.minX + first.x*S + S/2.0, c.minY + first.y*S + 1.1, c.minZ + first.z*S + S/2.0)`.

With a portal:

1. `doorBlock = jar.doorBlockLocation()` (outside origin + `(doorX, doorY, doorZ)`; `null` →
   `NullPointerException` if the outside world is not loaded).
2. `tileX = doorBlock.blockX - jar.x()`, `tileZ = doorBlock.blockZ - jar.z()`.
3. `x = c.minX + tileX*S + S/2.0`; `y = c.minY + jar.doorY()*S + 1.1`; `z = c.minZ + tileZ*S + S/2.0`.
4. `margin = 2`. By door face:
   - `NORTH`: `z = c.minZ + tileZ*S + margin + 0.5`
   - `SOUTH`: `z = c.minZ + (tileZ + 1)*S - margin - 0.5`
   - `WEST`: `x = c.minX + tileX*S + margin + 0.5`
   - `EAST`: `x = c.minX + (tileX + 1)*S - margin - 0.5`
5. Result `(x, y, z)`.

So the player arrives centred on the portal cell's door wall, 2.5 blocks in from the cell
edge (1.5 blocks clear of the barrier), 0.1 above the top of the barrier floor.

#### 3.9.4 `exit(player, repository)` (public, :266-276) → `ExitResult`

`enum ExitResult { EXITED, NOT_INSIDE, CLOGGED }` (:921).

1. `jar = syncSession(player, player.getLocation(), repository)`; if `null` → `NOT_INSIDE`.
2. If `isClogged(jar)` → `CLOGGED`.
3. `destination = jar.doorBlockLocation().add(0.5, 0.2, 0.5).add(door.modX * 1.5, 0, door.modZ * 1.5)`
   — the centre of the door glass block, 0.2 up, pushed 1.5 blocks outward along the door
   face. The location carries yaw 0 / pitch 0 (it is derived from a fresh `Location`), so the
   player's view direction is reset on exit.
4. If `!policy.teleport(player, destination)` → `NOT_INSIDE` (session is left in place).
5. `sessions.remove(player uuid)`; `resetEnvironment(player)`; return `EXITED`.

`isClogged(jar)` (public, :278-284):

1. `doorBlock = jar.doorBlockLocation()`.
2. If `!jar.placed()` or `doorBlock == null` or the block at `doorBlock` is not `GLASS` → `true`.
   (So a jar carried as an item, a jar without a portal, and a jar whose outside world is
   unloaded are all "clogged". `getBlock()` loads the outside chunk synchronously.)
3. `outside` = the block adjacent to the door block in direction `jar.door()`.
4. Return `DoorwayCollision.blocksPortal(outside.getCollisionShape().getBoundingBoxes(), jar.door())`.

#### 3.9.5 `syncSession(player, location, repository)` (public, :304-326) → `JarRecord` or `null`

The single source of truth for "which jar is this location in"; updates the session map and
the environment as a side effect.

1. If `location.getWorld() != world`: if a session existed, remove it and `resetEnvironment`;
   return `null`.
2. `currentId = sessions.get(player)`; `current` = its record or `null`.
3. If `current != null` and `contains(current, location)`: `applyEnvironment(player, current)`;
   return `current`.
4. Otherwise iterate `repository.all()` in its iteration order; for the first jar with
   `contains(jar, location)`: `sessions.put(player, jar.id())`, `applyEnvironment(player, jar)`,
   return it.
5. No jar matches: if a session existed remove it and `resetEnvironment`; return `null`.

`applyEnvironment` is re-run on every call that resolves to a jar, which re-synchronises the
time offset.

#### 3.9.6 Other session methods

- `List<Player> occupants(jar)` (:286-294): for each session entry whose value equals
  `jar.id()`, take `Bukkit.getPlayer(id)`; include it if non-null, online, and
  `contains(jar, player.getLocation())`.
- `UUID sessionId(player)` (:296-298): raw map lookup (may be stale relative to position).
- `void forget(player)` (:300-302): if a session entry was removed, `resetEnvironment(player)`.
- `void pruneSessions(repository)` (:361-367): remove entries whose player is `null` or
  offline; then for every online player call `syncSession(player, player.getLocation(),
  repository)`. Called from `PreviewService.tick` (PreviewService.java:316-319): every preview
  tick when the mannequin backend is used, otherwise only when a reconcile is pending or on
  the slower block-refresh cadence.

#### 3.9.7 Event-driven call sites (in `JarListener`, documented in detail elsewhere)

| Event | What is done with `InteriorService` | Cite |
|---|---|---|
| `PlayerQuitEvent` | read `sessionId` (for lore refresh), then `interiors.forget(player)` (removes session, resets weather/time) | JarListener.java:274-282 |
| `PlayerJoinEvent` | unless the player has a spectator recovery pending, `syncSession(player, player.getLocation())` — a player who logs in inside the interior world gets their session re-derived purely from position | JarListener.java:284-293 |
| `PlayerMoveEvent` (MONITOR, ignoreCancelled) | only when the block position or world changed: `sessionId` before, `syncSession(player, to)` after; lore refresh for both jars if the id changed | JarListener.java:302-319 |
| `PlayerChangedWorldEvent` | `syncSession(player, player.getLocation())` | JarListener.java:377-380 |
| `PlayerDeathEvent` (MONITOR) | `sessionId` used to remember which jar the player died in | JarListener.java:388-398 |
| `PlayerRespawnEvent` (HIGH) | if `isolation.respawns` (default true, read live): `ensureBuilt(jar)`; respawn at the jar's saved respawn point if it is still `contains`-inside, else at `entryLocation(jar, player)` | JarListener.java:405-418 |
| Weather/Thunder change | cancelled in the interior world when turning on | JarListener.java:463-471 |

---

## 4. `JarCommand` — `JarCommand.java`

### 4.1 Purpose

Executor and tab completer for `/jar` (aliases `/worldinajar`, `/wiaj`). Single field
`plugin: WorldInAJar` (JarCommand.java:17). All messages are sent with
`sender.sendMessage(String)` using legacy `§` codes.

Helpers:

- `error(sender, message)` (:163): sends `"§c" + message`, returns `true`.
- `denied(sender)` (:162): `error(sender, "You do not have permission.")` →
  `§cYou do not have permission.`
- `currentJar(player)` (:140-142): `interiors.syncSession(player, player.getLocation(), repository)`.
- `resolveJar(query)` (:144-150): try `UUID.fromString(query)` → `repository.byId(uuid)` or
  `null` (no name fallback when the string parses as a UUID but no such jar exists); on
  `IllegalArgumentException` → `repository.byName(query)` (case-insensitive exact match on the
  jar's custom name, first match in metadata iteration order; JarRepository.java:238-245) or `null`.
- `describe(jar)` (:152-155): the jar's name wrapped in double quotes (`"name"`) if it has one,
  else the UUID string.
- `lastHolderName(uuid)` (:157-160): `Bukkit.getOfflinePlayer(uuid).getName()`, or the UUID
  string if the name is `null`.

`onCommand` always returns `true` (:81 and every early return), so Bukkit never prints the
`usage` string from plugin.yml.

### 4.2 Dispatch (JarCommand.java:21-82)

`sub = args.length == 0 ? "help" : args[0].toLowerCase()`. Extra trailing arguments are ignored
by every subcommand except `admin enter`. Checks happen in exactly the order listed.

#### `/jar create` (:24-29)

1. Sender not a `Player` → `§cPlayers only.`
2. No `worldinajar.create` → `§cYou do not have permission.`
3. `player.getInventory().addItem(plugin.items().create(null))` — a blank jar item (no id;
   scale = `jar.scale` config clamped to `[16, 256]`, default 32, read at this moment;
   JarItems.java:40-43). The leftover map is ignored: with a full inventory the item is
   silently lost.
4. Send `§aCreated a blank World Jar.`

Note the player-only check precedes the permission check here.

#### `/jar give <player>` (:30-37)

1. No `worldinajar.give` → `§cYou do not have permission.`
2. `args.length < 2` → `§cUsage: /jar give <player>`
3. `target = Bukkit.getPlayer(args[1])`; `null` → `§cPlayer is not online.`
4. `target.getInventory().addItem(plugin.items().create(null))` (leftovers ignored).
5. Send to the sender `§aGave a World Jar to <target.getName()>.` — nothing is sent to the target.

Usable from console.

#### `/jar list` (:38-53)

1. No `worldinajar.list` → denied.
2. Send `§6World jars (<count>):` where count = `repository.all().size()`.
3. For each jar `j` in `repository.all()` order, with `name = repository.name(j.id())`, send
   one line built as:

   ```
   "§e" + j.id()
   + (name == null ? "" : " §f\"" + name + "\"")
   + " §7owner=" + j.owner()
   + " state=" + (j.placed() ? "placed" : "item")
   + " outside=" + j.world() + ":" + j.x() + "," + j.y() + "," + j.z()
   + " cell=" + j.cell() + " scale=" + j.scale()
   + " size=" + j.width() + "x" + j.height() + "x" + j.depth()
   + " parts=" + j.parts().size()
   + " portal=" + (j.hasPortal() ? j.doorX() + "," + j.doorY() + "," + j.doorZ() + "," + j.door() : "none")
   ```

   Example: `§e<uuid> §f"My Jar" §7owner=<owner-uuid> state=placed outside=world:10,64,-3 cell=0 scale=32 size=1x1x1 parts=1 portal=0,0,0,NORTH`.
   `owner` is the raw UUID; `door` is the `BlockFace` enum name. No pagination.

#### `/jar reload` (:54-57)

1. No `worldinajar.reload` → denied.
2. `plugin.reloadPlugin()` (§1.5).
3. Send `§aWorldInAJar configuration and records reloaded.`

#### `/jar exit` (:58-68)

1. Not a player → `§cPlayers only.`
2. No `worldinajar.exit` → denied.
3. If `plugin.spectators().hasRecovery(player)`: call `plugin.spectators().restore(player)` and
   return (no message from this class).
4. `result = plugin.interiors().exit(player, plugin.repository())` (§3.9.4).
5. `NOT_INSIDE` → `§cYou are not inside a jar.`
6. `CLOGGED` → `§cThe jar door is clogged. You cannot leave.`
7. `EXITED` → no message.

#### `/jar back` (:69-73)

1. Not a player → `§cPlayers only.`
2. No `worldinajar.back` → denied.
3. `plugin.back().open(player)` (§5.5).

#### `/jar admin …` (:74-77)

1. No `worldinajar.admin` → denied.
2. Delegate to `admin(sender, args)` (§4.3).

#### anything else, including no arguments and `help` (:78-79)

Send (one message, concatenated from two literals):

```
§6/jar create, /jar give <player>, /jar list, /jar reload, /jar exit, /jar back, /jar admin <info|enter|exit>
```

No permission check; shown to everyone, including for unknown subcommands.

### 4.3 `admin(sender, args)` (JarCommand.java:84-138)

`sub = args.length < 2 ? "" : args[1].toLowerCase()`. The `worldinajar.admin` check has
already passed.

#### `/jar admin info` (:87-105)

1. Not a player → `§cPlayers only.`
2. `jar = currentJar(player)`; `null` → `§cYou are not inside a jar.`
3. `name = repository.name(jar.id())`; `lastHolder = repository.lastHolder(jar.id())`;
   `owner = Bukkit.getOfflinePlayer(jar.owner())`.
4. Send seven messages, in order:
   1. `§6Jar ` + (`name == null` ? `(unnamed)` : `"` + name + `"`)
   2. `§7Id: §e` + jar id
   3. `§7Owner: §e` + (owner name, or the owner UUID if the name is null)
   4. `§7Last holder: §e` + (`none` if null, else `lastHolderName(lastHolder)`)
   5. `§7State: §e` + (placed ? `placed at <world> <x>,<y>,<z>` : `carried as an item`)
      — note the single space between world and coordinates and no spaces after commas
   6. `§7Size: §e<width>x<height>x<depth> §7scale: §e<scale> §7cell: §e<cell>`
   7. `§7Respawn point: §e` + (`repository.respawn(jar.id(), interiors.world()) == null` ? `not set` : `set`)

#### `/jar admin enter <jar id or name>` (:106-115)

1. Not a player → `§cPlayers only.`
2. `args.length < 3` → `§cUsage: /jar admin enter <jar id or name>`
3. `query` = `args[2..]` joined with single spaces; `jar = resolveJar(query)`; `null` →
   `§cNo jar matches that id or name.`
4. `plugin.interiors().forceEnter(player, jar)`; `false` (cell not ready / being processed, or
   the teleport failed) → `§cThat jar world is not ready yet. Please wait.`
5. Send `§aEntered jar <describe(jar)>.` (e.g. `§aEntered jar "My Jar".` or `§aEntered jar <uuid>.`)

Works for jars without a portal, for carried (non-placed) jars, and regardless of clogging.

#### `/jar admin exit` (:116-134)

1. Not a player → `§cPlayers only.`
2. If `spectators.hasRecovery(player)`: `spectators.restore(player)`; return (no message here).
3. If `player.getWorld() != interiors.world()` → `§cYou are not inside a jar.`
4. `jar = currentJar(player)` (may be `null`: in the interior world but not inside any cell).
5. `destination` = `jar == null` ? `Bukkit.getWorlds().getFirst().getSpawnLocation()` :
   `plugin.transfers().realWorldAnchor(jar)` (PortalTransferService.java:378-386: for a placed
   jar the top-centre of its footprint `origin + (width/2, height, depth/2)`; for a carried
   jar the location of whatever currently carries the item; fallbacks documented elsewhere).
6. `plugin.policy().teleport(player, destination)`; `false` →
   `§cCould not teleport you out of the jar.`
7. `plugin.interiors().forget(player)`.
8. Send `§aYou were forced out of the jar.`

Ignores clogging entirely.

#### `/jar admin` with any other/no second argument (:135)

Send `§6/jar admin info, /jar admin enter <jar id or name>, /jar admin exit`.

### 4.4 Tab completion — `onTabComplete` (JarCommand.java:165-185)

1. `args.length == 1`: candidates `create, give, list, reload, exit, back` in that order, plus
   `admin` appended only if the sender has `worldinajar.admin`. Return those that
   `startsWith(args[0].toLowerCase())`. The other subcommands are **not** filtered by
   permission.
2. `args.length == 2` and `args[0]` equals `give` ignoring case: return the names of all
   online players, **unfiltered** by the typed prefix and without a permission check.
3. If `args[0]` equals `admin` ignoring case and the sender has `worldinajar.admin`:
   - `args.length == 2`: `info, enter, exit` filtered by `startsWith(args[1].toLowerCase())`.
   - `args.length == 3` and `args[1]` equals `enter` ignoring case: all jar custom names
     (`repository.names()`, non-null names in metadata order) followed by every jar UUID
     string (`repository.all()` order), filtered by
     `candidate.toLowerCase().startsWith(args[2].toLowerCase())`. Names containing spaces are
     offered as-is (only the third argument is matched; the fourth and later are not completed).
4. Otherwise return an empty list (which suppresses Bukkit's default player-name completion).

### 4.5 All `JarCommand` strings (verbatim)

```
§cPlayers only.
§cYou do not have permission.
§aCreated a blank World Jar.
§cUsage: /jar give <player>
§cPlayer is not online.
§aGave a World Jar to <name>.
§6World jars (<n>):
§e<id>[ §f"<name>"] §7owner=<uuid> state=<placed|item> outside=<world>:<x>,<y>,<z> cell=<n> scale=<n> size=<w>x<h>x<d> parts=<n> portal=<x>,<y>,<z>,<FACE>|none
§aWorldInAJar configuration and records reloaded.
§cYou are not inside a jar.
§cThe jar door is clogged. You cannot leave.
§6/jar create, /jar give <player>, /jar list, /jar reload, /jar exit, /jar back, /jar admin <info|enter|exit>
§6Jar (unnamed)            |  §6Jar "<name>"
§7Id: §e<id>
§7Owner: §e<name or uuid>
§7Last holder: §e<none | name or uuid>
§7State: §eplaced at <world> <x>,<y>,<z>   |  §7State: §ecarried as an item
§7Size: §e<w>x<h>x<d> §7scale: §e<scale> §7cell: §e<cell>
§7Respawn point: §e<not set|set>
§cUsage: /jar admin enter <jar id or name>
§cNo jar matches that id or name.
§cThat jar world is not ready yet. Please wait.
§aEntered jar <"name" or uuid>.
§cCould not teleport you out of the jar.
§aYou were forced out of the jar.
§6/jar admin info, /jar admin enter <jar id or name>, /jar admin exit
```

---

## 5. `JarBackService` — `JarBackService.java`

### 5.1 Purpose

(a) Periodically scans online players' inventories to determine who has continuously held each
jar item long enough to be recorded as the jar's persistent "last holder"; (b) serves the
`/jar back` chest menu listing the jars whose last holder is the viewer, and recalls a clicked
jar into the viewer's inventory. It is registered as a Bukkit `Listener` (WorldInAJar.java:43).

### 5.2 Constants and fields

| Name | Value / type | Cite |
|---|---|---|
| `SCAN_INTERVAL_TICKS` | `100L` (5 s) | JarBackService.java:34 |
| `plugin`, `repository`, `items`, `interiors`, `previews`, `itemLore` | injected services | :36-41 |
| `holdings` | `Map<UUID jarId, Holding>` (`HashMap`), in-memory only | :42 |
| `holdMillis` | `max(1, config.getInt("jar.last-holder-minutes", 5)) * 60_000L`; computed once in the constructor | :43, :54-55 |
| `task` | `BukkitTask` scan task or `null` | :44 |

`record Holding(UUID playerId, long since)` (:232) — `since` is `System.currentTimeMillis()` of
the scan in which this player was first seen holding the jar.

`class Menu implements InventoryHolder` (:234-241) — fields `jarIds: List<UUID>` (index = slot)
and `inventory`; `getInventory()` returns it. Menu inventories are recognised by
`inventory.getHolder() instanceof Menu`.

### 5.3 `start()` / `stop()`

`start()` (:58-62): cancel an existing task if any; schedule
`runTaskTimer(plugin, this::scanHolders, 100, 100)` — sync, first run 100 ticks after enable,
then every 100 ticks.

`stop()` (:64-68): cancel the task, null it, clear `holdings` (all in-progress hold timers are
lost; persisted last holders are unaffected).

### 5.4 Holder tracking — `scanHolders()` (:70-93)

1. `seen: Map<jarId, playerId>` = empty.
2. For each online player, in `Bukkit.getOnlinePlayers()` order:
   1. For each stack in `player.getInventory().getContents()` (main storage, hotbar, armor
      slots and off hand): `jarId = items.id(stack)`; if non-null, `seen.putIfAbsent(jarId, player)`.
   2. `cursorId = items.id(player.getItemOnCursor())`; if non-null `seen.putIfAbsent(cursorId, player)`.

   `items.id` returns the UUID stored in the item's persistent data only for items marked as
   jar items with a parsable id (JarItems.java:143-149); blank jars (no id yet) yield `null`.
   If the same jar id appears with two players, the first player iterated wins. Ender chests,
   open containers, bundles/shulker contents are **not** scanned.
3. `now = System.currentTimeMillis()`.
4. For each `(jarId, playerId)` in `seen`:
   1. `holding = holdings.get(jarId)`. If `null` or held by a different player: store
      `Holding(playerId, now)` and continue (timer starts/restarts).
   2. Else if `now - holding.since() >= holdMillis` **and** `holding.playerId()` differs from
      `repository.lastHolder(jarId)`: `repository.setLastHolder(jarId, holding.playerId())`.
5. `holdings.keySet().retainAll(seen.keySet())` — any jar not seen in this scan loses its timer.

Persistence: `repository.setLastHolder` (JarRepository.java:256-261) does nothing if no record
with that id exists; otherwise it replaces the `lastHolder` in the jar's metadata (keeping name
and respawn) and triggers an async save. It is stored in `jars.yml` as
`jars.<id>.last-holder: <uuid string>` (JarRepository.java:135) and read back on load, ignoring
unparsable values (JarRepository.java:279-282).

Timing consequences:

- "Continuously" is sampled at 5 s granularity using wall-clock time. A player becomes last
  holder on the first scan at least `holdMillis` after the scan that first saw them with the
  jar, i.e. after between `minutes` and `minutes + ~5 s` (plus up to 5 s before the first sighting).
- Dropping and re-picking the item between two scans is not detected. Being absent from one
  scan (item dropped, placed, put in a container or ender chest, player offline, or the
  holder changes) resets the timer.
- Placing the jar removes the item, so the timer resets; the already persisted last holder
  remains.
- Once recorded, the last holder stays until a different player completes a full hold period.
  It is never cleared (not on placement, pickup, or recall).
- Wall-clock based: server lag does not extend the period; a system clock jump would affect it.
- The hold timer does not survive plugin disable/enable or server restart.

### 5.5 Menu — `open(player)` (:95-115)

1. `jars` = all records in `repository.all()` whose `repository.lastHolder(id)` equals the
   player's UUID, sorted ascending by `jar.id().toString()` (lexicographic UUID string order).
   Both placed and carried jars are included.
2. If empty: send `§cNo jars remember you as their last holder.` and return (no inventory).
3. `size = min(54, (jars.size() + 8) / 9 * 9)` — the smallest multiple of 9 that fits, from 9
   up to 54 (1-6 rows).
4. Create `Menu(slots = [])` and `Bukkit.createInventory(menu, size, "Retrieve Your Jars")`
   (chest-type inventory; title literal `Retrieve Your Jars`, no formatting codes); store the
   inventory on the menu.
5. For each jar in order: stop if `slots.size() >= size`; `inventory.setItem(slots.size(),
   displayItem(jar))`; append `jar.id()` to `slots`. Jars fill slots `0, 1, 2, …` contiguously,
   left to right, top to bottom.
6. `player.openInventory(inventory)`.

There is **no pagination**, no filler items, no navigation buttons: with more than 54 matching
jars only the first 54 (by UUID string order) are reachable. The menu is a snapshot; it is not
refreshed while open.

`displayItem(jar)` (:118-134) — "A display-only stack without jar PDC keys, so menu copies can
never leak or duplicate":

- Material `GLASS`, amount 1, no persistent data.
- Display name (legacy string, no formatting codes): the jar's custom name if it has one, else
  `World in a Jar`.
- Lore, three lines (legacy strings, no formatting codes), in order:
  1. `Footprint: <width>x<height>x<depth>`
  2. placed: `Placed in <world> at <x>, <y>, <z>` (comma + space separators); not placed:
     `Loose as an item`
  3. `Click to retrieve into your inventory`

  Because no colour codes are given, the client renders them with default custom-name / lore
  styling (italic; lore dark purple).

### 5.6 Click handling

`onMenuClick(InventoryClickEvent)` — `@EventHandler(priority = LOWEST)`, not
`ignoreCancelled` (:136-146):

1. If the view's **top** inventory holder is not a `Menu` → return.
2. `event.setCancelled(true)` — every click while the menu is open is cancelled, including
   clicks in the player's own (bottom) inventory, outside the window, shift-clicks, number
   keys, drops, etc.
3. If the clicker is not a `Player` → return.
4. `slot = event.getRawSlot()`; if `slot < 0` or `slot >= menu.jarIds.size()` → return (empty
   menu slots, the bottom inventory, and outside clicks do nothing).
5. `jarId = menu.jarIds.get(slot)`.
6. `player.closeInventory()` (immediately, inside the event handler).
7. `retrieve(player, jarId)`.

Any click type on a jar slot triggers the recall.

`onMenuDrag(InventoryDragEvent)` — `@EventHandler(priority = LOWEST)` (:148-151): if the top
inventory holder is a `Menu`, cancel the drag.

### 5.7 Recall — `retrieve(player, jarId)` (:153-180)

Validation, in order (each failure sends the message and stops):

1. `jar = repository.byId(jarId)`; missing → `§cThat jar no longer exists.`
2. `repository.lastHolder(jarId)` is not the player → `§cThat jar no longer remembers you as its last holder.`
3. `!interiors.isReady(jar)` (cell currently being built/copied) → `§cThat jar world is not ready yet. Please wait.`

There is no distance, world, permission (beyond the `/jar back` command permission),
ownership, cooldown, or inventory-space check, and no check of `JarListener`'s
combination-in-progress set other than through `isReady`.

Then by state:

**A. Placed jar (`jar.placed()`)** (:167-172)

1. `carried = jar.pickedUp()` — same record with `placed = false`; world/x/y/z keep the old
   placement (JarRecord.java:91-94).
2. `repository.put(carried)`.
3. `previews.seal(carried)` — removes the jar's preview scene; if there are occupants inside,
   creates the "sealed" scene for them (PreviewService.java:232-240).
4. `clearFootprint(jar)` (:182-191), using the *old* (placed) record:
   1. `origin = jar.outsideLocation()`; if `null` (the outside world is not loaded) → return
      without removing anything.
   2. For each assembly cell: `block = origin.getBlock().getRelative(cell.x, cell.y, cell.z)`
      (accessing the block loads its chunk synchronously if needed); if its type is not
      `GLASS` skip it; else `block.setType(AIR, false)` (no physics, no drops, no
      break event) and `previews.transportBlock(block.getLocation())`.
5. `give(player, carried)`.

This mirrors the normal break/pickup path (JarListener.java:185-191) except that the item goes
to the recalling player's inventory instead of being dropped at the block. Players inside the
jar stay inside (the jar simply becomes a carried jar).

**B. Not placed (`!jar.placed()`)** — covers dropped item, item in any container, item in any
player's inventory, and item whose whereabouts are unknown/unloaded (:173-176)

1. `removeItemInstances(jarId)` (:202-224) — "Removes every existing item stack carrying this
   jar id, wherever it currently sits":
   1. For every online player (including the recalling player):
      - `removeFrom(player.getInventory(), jarId)` (all slots incl. armor/off hand);
      - `removeFrom(player.getEnderChest(), jarId)`;
      - if the cursor item carries this id → `setItemOnCursor(null)`;
      - `top = player.getOpenInventory().getTopInventory()`; unless its holder is a `Menu`,
        `removeFrom(top, jarId)`.
   2. For every loaded world:
      - for every entity: if it is a dropped `Item` whose stack carries the id →
        `item.remove()`; **else** if it is an `InventoryHolder` (chest/hopper minecarts,
        donkeys/llamas, villagers, players again, …) → `removeFrom(holder.getInventory(), jarId)`;
      - for every loaded chunk, for every tile entity that is an `InventoryHolder` (chests,
        barrels, hoppers, shulker boxes, furnaces, …) → `removeFrom(holder.getInventory(), jarId)`.
   3. `removeFrom(inventory, jarId)` (:226-230): for each slot index `0 .. size-1`, if
      `items.id(inventory.getItem(slot))` equals the id, `setItem(slot, null)`.
2. `give(player, jar)`.

Per situation:

| Where the jar item is | Result |
|---|---|
| Dropped item entity in a loaded chunk | entity removed; new item given |
| In a container block in a loaded chunk | slot cleared; new item given |
| In a container entity (minecart chest, donkey…) that is loaded | slot cleared; new item given |
| In another online player's inventory, ender chest, cursor, or the container they have open | removed from them with no notification; new item given |
| In the recalling player's own inventory/cursor | removed and re-given (net effect: fresh item) |
| In an unloaded chunk (dropped or in a container), in an offline player's inventory/ender chest, inside a shulker-box/bundle item, in an item frame, on an armor stand, or held by a mob | **not found and not removed**; a new item is still given, so two items with the same jar id then exist |
| Destroyed/none exists | new item given |

The search is fully synchronous and unbudgeted (all entities and all tile entities of all
loaded chunks in all worlds).

**Finally (both branches)** (:177-179): `name = repository.name(jarId)`; send
`§aRetrieved <name> into your inventory.` if the jar has a name, otherwise
`§aRetrieved a world jar into your inventory.`

`give(player, jar)` (:193-199):

1. `stack = items.create(jar.id(), jar.assembly(), jar.scale(), itemLore.playerNames(jar),
   repository.name(jar.id()))` — a real jar item carrying the id, with the occupant-name lore
   and custom name.
2. `player.getInventory().addItem(stack)`; every leftover stack (inventory full) is dropped
   with `player.getWorld().dropItemNaturally(player.getLocation(), leftover)`. The success
   message says "into your inventory" either way.

Recall does not change the last holder, does not start a hold timer by itself (the next scan
will see the item and start one), and sends nothing to any other player.

### 5.8 All `JarBackService` strings (verbatim)

```
Retrieve Your Jars                                   (inventory title)
World in a Jar                                       (display name fallback)
Footprint: <w>x<h>x<d>                               (lore 1)
Placed in <world> at <x>, <y>, <z>                   (lore 2, placed)
Loose as an item                                     (lore 2, not placed)
Click to retrieve into your inventory                (lore 3)
§cNo jars remember you as their last holder.
§cThat jar no longer exists.
§cThat jar no longer remembers you as its last holder.
§cThat jar world is not ready yet. Please wait.
§aRetrieved <name> into your inventory.
§aRetrieved a world jar into your inventory.
```

---

## 6. `DistantHorizonsIntegration` — `DistantHorizonsIntegration.java`

Likely to be dropped in a port; documented for completeness.

Purpose: if the third-party plugin `DHSupport` (constant `DH_SUPPORT_PLUGIN = "DHSupport"`,
:20) is installed and enabled, rewrite its per-world configuration for the interior world so
Distant Horizons clients render no distant LODs there (which would otherwise show behind the
block-display previews), and restore the previous values on disable. It only edits the other
plugin's Bukkit config and runs its reload command; no packets or DH APIs are used.

Fields (:22-25): `plugin`; `previousValues: LinkedHashMap<String path, PreviousValue>`;
`dhSupport: Plugin`; `applied: boolean`. `record PreviousValue(boolean present, Object value)` (:80).

`start()` (:31-52):

1. If `config.getBoolean("distant-horizons.enabled", true)` is false → return.
2. `dhSupport = pluginManager.getPlugin("DHSupport")`; if `null` or not enabled: log at FINE
   `DH Support is not installed; skipping Distant Horizons integration.` and return.
3. `worldName = plugin.interiors().world().getName()`; `prefix = "worlds." + worldName + "."`.
4. `renderDistance = max(0, config.getInt("distant-horizons.interior-render-distance", 0))`.
5. Via `rememberAndSet` (remember the prior presence/value once with `putIfAbsent`, then set),
   in DH Support's config:
   - `worlds.<world>.render_distance` = `renderDistance`
   - `worlds.<world>.distant_generation_enabled` = `false`
   - `worlds.<world>.real_time_updates_enabled` = `false`
   - `worlds.<world>.login_data_sync_enabled` = `false`
6. `dhSupport.saveConfig()`; `reloadDhSupport()`; `applied = true`.
7. Log INFO `Configured DH Support to hide distant LODs in interior world '<worldName>'.`

`stop()` (:54-64): return unless `applied` and DH Support is still enabled; for each remembered
path set it back to the previous value, or to `null` (remove) if it was not present; save
config; `reloadDhSupport()`; clear `previousValues`; `applied = false`.

`reloadDhSupport()` (:71-78): dispatch the console command `dhs reload`; if dispatch returns
false log WARNING
`Could not reload DH Support; restart it or run /dhs reload to apply the jar-world LOD policy.`

Not re-applied on `/jar reload`.

---

## 7. `ServerPlatform` — `ServerPlatform.java`

Enum with three constants in this order: `BUKKIT`, `SPIGOT`, `PAPER` (ServerPlatform.java:3-7).
Used as the key (by `name()`) to choose an adapter class and returned by
`RuntimeAdapter.platform()`.

---

## 8. `RuntimeAdapter` — `RuntimeAdapter.java`

Interface: "The only boundary through which core code may use server-implementation or
Minecraft-version-specific behavior." (RuntimeAdapter.java:13-16)

| Method | Contract / 1.21.11 implementation |
|---|---|
| `String minecraftVersion()` (:18) | `"1.21.11"` (adapters/…/AbstractRuntimeAdapter.java:31-34) |
| `ServerPlatform platform()` (:20) | the platform passed at construction |
| `VirtualEntityFactory virtualEntities()` (:22) | NMS-backed factory for client-side-only entities (other spec) |
| `World createInteriorWorld(String worldName, ChunkGenerator generator)` (:24) | see §3.3 |
| `void configureInteriorWorld(World world, boolean mobSpawning)` (:26) | see §3.3 |
| `CompletableFuture<Chunk> loadChunk(World world, int x, int z, boolean generate)` (:28) | Paper: `world.getChunkAtAsync(x, z, generate)`; Bukkit/Spigot: next-tick sync `world.getChunkAt(x, z, generate)`, exceptions complete the future exceptionally (AbstractRuntimeAdapter.java:84-95; paper/PaperRuntimeAdapter.java:18-21) |
| `CompletableFuture<Boolean> teleport(Entity entity, Location destination)` (:30) | Paper: `entity.teleportAsync(destination)`; Bukkit/Spigot: next-tick `entity.teleport(destination)` (AbstractRuntimeAdapter.java:97-108; paper/PaperRuntimeAdapter.java:23-26). Not used by the classes in this document. |
| `void setCamera(Player viewer, Entity target)` (:32) | NMS camera packet (other spec) |
| `default EntityPreviewBackend createProtocolPreview(JavaPlugin, InteriorService)` (:34-36) | default returns `null`; 1.21.11 adapter reflectively instantiates `worldInAJar.ProtocolEntityPreview(JavaPlugin, InteriorService)` and throws `IllegalStateException("Cannot initialize ProtocolLib preview backend", cause)` on reflective failure (AbstractRuntimeAdapter.java:115-125) |
| `default void close()` (:38-39) | no-op; called last-but-recipes in `onDisable` |

`BukkitRuntimeAdapter` and `SpigotRuntimeAdapter` add nothing to the abstract base beyond the
platform constant; `PaperRuntimeAdapter` overrides only `loadChunk` and `teleport`.

---

## 9. `RuntimeAdapterLoader` — `RuntimeAdapterLoader.java`

### 9.1 Purpose

Chooses and reflectively instantiates the `RuntimeAdapter` implementation matching the running
Minecraft version and server platform.

### 9.2 Constants (RuntimeAdapterLoader.java:11-15, built by `adapters(versionPackage)` :75-82)

Five maps `V1_21_11`, `V26_1`, `V26_1_1`, `V26_1_2`, `V26_2`, each mapping
`"BUKKIT"` → `worldInAJar.adapter.<pkg>.bukkit.BukkitRuntimeAdapter`,
`"SPIGOT"` → `…<pkg>.spigot.SpigotRuntimeAdapter`,
`"PAPER"` → `…<pkg>.paper.PaperRuntimeAdapter`, with `<pkg>` = `v1_21_11`, `v26_1`, `v26_1_1`,
`v26_1_2`, `v26_2` respectively.

### 9.3 `load(JavaPlugin plugin)` (:20-39)

1. `minecraft = Bukkit.getBukkitVersion().split("-", 2)[0]` (e.g. `1.21.11-R0.1-SNAPSHOT` → `1.21.11`).
2. `platform = detectPlatform(plugin.getServer().getName())`.
3. `selection = select(minecraft)` (may throw).
4. If `!selection.exact()`: log WARNING
   `"Minecraft " + minecraft + " has no exact adapter; using nearest " + selection.adapterVersion() + " adapter from the same 26.1 family."`
5. `implementation = selection.candidates().get(platform.name())`.
6. Load the class with the plugin's class loader, get the public constructor taking
   `JavaPlugin`, instantiate, cast to `RuntimeAdapter`.
7. Log INFO `"Selected " + implementation + " for " + minecraft + " " + platform + "."`; return.
8. On `ReflectiveOperationException` or `LinkageError`: throw
   `IllegalStateException("Cannot initialize runtime adapter " + implementation, error)`.

### 9.4 `select(String reportedVersion)` (:41-64) → `Selection(adapterVersion, candidates, exact)`

1. `minecraft = stripPaperBuildSuffix(reportedVersion)` — removes a trailing
   `.build.<digits>` (regex `\.build\.\d+$`) (:66-68).
2. Exact matches: `1.21.11`, `26.1`, `26.1.1`, `26.1.2`, `26.2` → the matching map, `exact = true`.
3. Else if it starts with `26.1.`: parse the remainder as an int (`NumberFormatException` →
   unsupported). `≤ 0` → `("26.1", V26_1, false)`; `== 1` → `("26.1.1", V26_1_1, false)`
   (unreachable in practice, exact match catches it); otherwise → `("26.1.2", V26_1_2, false)`.
4. Else throw `IllegalStateException("Unsupported Minecraft version " + minecraft + "; supported families: 1.21.11, 26.1.x, 26.2")` (:70-73).

### 9.5 `detectPlatform(String serverName)` (:84-95)

1. If class `io.papermc.paper.configuration.Configuration` is loadable (without
   initialization) **or** the lower-cased (`Locale.ROOT`) server name contains `paper` → `PAPER`.
2. Else if class `org.spigotmc.SpigotConfig` is loadable or the name contains `spigot` → `SPIGOT`.
3. Else `BUKKIT`.

`present(name, loader)` (:97-104) returns false on `ClassNotFoundException` or `LinkageError`.

---

## 10. Numeric constants (summary)

| Constant | Value | Where |
|---|---|---|
| Legacy combination recipe keys removed | `combine_jars_2` … `combine_jars_9` | WorldInAJar.java:75-76 |
| Min ops per tick clamp | 128 | InteriorService.java:59 |
| Default ops per tick | 2048 | InteriorService.java:60 |
| Min millis per tick clamp | 0.25 | InteriorService.java:61 |
| Default millis per tick | 2.0 | InteriorService.java:62 |
| Job runner timer | delay 1 tick, period 1 tick | InteriorService.java:583-584 |
| Quantum (steps between outer-loop checks) | `min(128, remaining)` | InteriorService.java:595 |
| Retry delay | `min(100, 1 << min(attempt, 6))` ticks | InteriorService.java:144 |
| Retry warning cadence | `attempt == 0` or `attempt % 5 == 4`; reported number `attempt + 2` | InteriorService.java:145-147 |
| "Built" marker | BEDROCK at `(minX, minY-2, minZ)` | InteriorService.java:208, 691-692 |
| "Boundary current" marker | BEDROCK at `(minX, minY-3, minZ)` | InteriorService.java:213, 693-694, 775-776 |
| Entry height above cell floor base | `+1.1` | InteriorService.java:248, 255 |
| Entry margin from door wall | `2` (+ `0.5`) | InteriorService.java:257-261 |
| Exit offset | `(+0.5, +0.2, +0.5)` then `door.mod * 1.5` horizontally | InteriorService.java:270-271, 336-337 |
| Clear-weather duration | `Integer.MAX_VALUE` ticks | InteriorService.java:374 |
| Default `cell-gap` in code | 8 (config ships 24) | InteriorService.java:56 |
| Default `base-y` | 64 | InteriorService.java:57 |
| Default `allocation-stride` | 320 | InteriorService.java:58 |
| Holder scan interval | 100 ticks (delay and period) | JarBackService.java:34, 60-61 |
| Hold duration | `max(1, minutes) * 60_000` ms, default 5 min | JarBackService.java:54-55 |
| Menu size | `min(54, (n + 8) / 9 * 9)` | JarBackService.java:104 |
| Blank jar scale clamp | `[16, 256]`, default 32 | JarItems.java:41 |
| DH render distance | `max(0, value)`, default 0 | DistantHorizonsIntegration.java:42 |

---

## 11. Subtle behaviors / easy-to-miss details

### Bootstrap and reload

1. Construction order matters: `TeleportPolicy` and `JarRepository` (loaded) exist before
   `InteriorService`; the interior world is loaded synchronously before any service that needs
   `interiors.world()` is built; `DistantHorizonsIntegration` is constructed early but started
   last because it needs the interior world name (WorldInAJar.java:22-52).
2. Recipes are removed before being added and again on disable, including eight legacy keys,
   so enable is idempotent across hot reloads (WorldInAJar.java:33-39, 65-67).
3. `onDisable` null-checks every service because `onEnable` can throw midway; the recipe
   removals for `world_jar` and the legacy keys are unguarded.
4. Stop order is the reverse of start order, then interiors, then the repository (final
   synchronous save), then the runtime adapter (WorldInAJar.java:57-64).
5. `/jar reload` reloads `config.yml` and `jars.yml` and restarts previews only.
   `interior.*`, `jar.last-holder-minutes`, and `distant-horizons.*` are captured at
   construction/start and are not re-applied. `InteriorService.readyCells`/`sessions` keep
   referring to cell indices/jar ids from before the reload.
6. The code default for `interior.cell-gap` (8) differs from the shipped config (24). Cell
   positions depend on `allocation-stride + cell-gap`, so a missing key silently relocates
   every cell (344 vs 328 block pitch).
7. Nothing teleports players out of the interior world on disable; on the next enable/join
   their session is re-derived purely from position (`syncSession`).

### Interior world and cells

8. The interior is a void world. A cell is *only* a barrier shell plus two bedrock markers —
   no floor block other than barrier, no light, no glass. The lowest and highest block layers
   and the outermost ring of every exposed face are barriers, so the usable volume of a
   single cell is `(S-2)³`.
9. Markers sit **below** the cell at `minY-2` and `minY-3` at the cell origin column
   `(minX, minZ)`, outside every assembly cell, and are the persisted readiness state (stored
   in the world itself, not in `jars.yml`). `readyCells` is merely an in-memory cache of them.
10. The two-marker scheme is a migration mechanism: `-2` only → run the non-destructive
    `BoundaryRepairJob`; neither → full `BoundaryJob`; both → nothing.
11. `BoundaryJob` writes `AIR` on faces shared by two assembly cells (it clears interior
    partitions); `BoundaryRepairJob` never writes air. During combination the target's shell is
    built *before* blocks are copied in, and the copy refuses to overwrite a destination
    barrier, so the new shell always wins; conversely source barriers and source air are never
    copied, which is how old partition walls disappear and existing destination blocks are not
    erased by air.
12. `RegionCopyJob` offsets are multiplied by the **target's** scale while iteration uses the
    **source's** scale. Callers only combine jars of equal scale; nothing in this class checks it.
13. Block copies use full block-state copy with tile-entity data and no physics; a failing
    block is skipped and only the first failure per job is logged.
14. Entities are snapshotted once at the start of the entity phase using the source assembly's
    bounding box, then filtered per entity by which assembly cell they are in (`floorDiv`).
    Players are moved with `policy.teleport` and have their session re-pointed to the target
    jar; non-players use a plain synchronous teleport.
15. `CellCleanup` erases only the assembly's cells (plus the two markers); non-player entities
    in the cell's bounding box are removed immediately and synchronously when the destroy
    operation starts, before the budgeted block erase.
16. `destroyCell` has no retry and no failure handling beyond releasing the operation slot; a
    chunk-load failure leaves the old cell in place. Because cell indices are never reused
    (the repository only increments `next-cell`), this is a leak rather than a corruption.
17. `ensureBuilt` checks `isChunkLoaded` on the origin chunk before probing markers so it never
    triggers a synchronous chunk load on the hot path; `isBuilt`/`isBoundaryCurrent` themselves
    (used inside operations, after the chunks were loaded) would load synchronously. The marker
    column is only covered by the operation's chunk set if the assembly has a cell at
    `x == 0, z == 0`.
18. `isReady` means "not being processed", not "built". `ensureBuilt` returning `false` has the
    side effect of queuing a build; callers show a "not ready, please wait" message and the
    user retries.
19. `ensureBuiltAsync` on a cell already processing only registers a waiter; waiters run after
    the primary completion, in a `finally`, even if that completion throws.
20. `copyRegionsAsync` throws `IllegalStateException` if the target cell is already processing;
    only the target (never a source) is marked processing. `JarListener` guards sources with
    its own combination-in-progress set.
21. Operations are strictly serialized (`operationActive`): a second build/copy/destroy does
    not even begin loading chunks until the previous one's cleanup ran. Order of submission is
    preserved (FIFO). `JarListener` relies on this: the two detachment copies and the
    following `destroyCell` of the old jar run one after another.
22. Chunk futures can complete off the main thread (Paper); the continuation is bounced to the
    main thread with `runTask`, and dropped entirely if the plugin has been disabled meanwhile.
23. Chunk tickets are refcounted per chunk and exist only for the lifetime of an operation.
    `releaseChunks` tolerates double release (missing count → skip), which matters because of
    item 25.
24. The tick budget counts `step()` calls, not block changes; steps that skip (air source
    block, entity outside the selection) consume budget. The deadline is tested before every
    step. When a `SequenceJob` stage finishes, the next stage's first step runs within the same
    counted operation.
25. If a `SequenceJob`'s completion callback throws, `cleanup` runs twice (once from `step`'s
    `finally`, once from `fail`) and `failure` (the retry) is also invoked even though
    `finishProcessing` already marked the cell ready; `finishOperation` is thus called twice.
26. Any `RuntimeException` in a job step aborts that job (logged SEVERE with stack trace) and,
    for build/copy operations, schedules a retry with exponential backoff (1, 2, 4, …, 64
    ticks), unbounded, restarting the stage list from scratch. The cell stays "processing"
    throughout.
27. `stop()` abandons queued and in-flight work without invoking completions or waiters.

### Sessions, entry and exit

28. No return location or player state is ever saved. Exit always goes to the jar's *current*
    door: door glass block centre `+0.2` high, pushed 1.5 blocks out along the door face, with
    yaw/pitch 0/0 (the player's look direction is reset). Entry keeps the player's yaw/pitch.
29. `sessions.put` happens before the entry teleport and is rolled back if the teleport fails,
    so handlers that run during the teleport (boundary guard, move/teleport listeners) see the
    correct session.
30. `exit` returns `NOT_INSIDE` both when the player is not in a jar and when the teleport was
    refused (e.g. cancelled by another plugin); in the latter case the session is kept.
31. `isClogged` is true for non-placed jars, jars without a portal, jars whose outside world is
    unloaded, and jars whose door block is no longer `GLASS` — so `/jar exit` from a carried
    jar reports "clogged". `/jar admin exit` bypasses this and uses the jar's real-world anchor.
32. `entryLocation` and `isExitWall` dereference `doorBlockLocation()` without a null check for
    jars that have a portal; an unloaded outside world would throw.
33. `syncSession` prefers the current session's jar if the location is still inside it, and
    otherwise linearly scans all jars; it also re-applies the per-player time offset on every
    call. Leaving the interior world or being in the gap between cells clears the session and
    resets weather/time.
34. Occupants see forced clear weather and the **outside** world's time via a relative
    per-player time offset (`outside.fullTime − interior.fullTime`); if the jar's outside world
    is not loaded the time override is reset instead.
35. `occupants(jar)` requires both a session entry and that the player is physically inside the
    jar's cells right now; `sessionId` is the raw, possibly stale map entry.
36. `destroy` ejects only players with a session for that jar. With no door or unloaded outside
    world they go to the spawn of the first loaded world. For a carried (non-placed) jar with a
    portal the door location is the stale last placement position.
37. `world` comparisons use reference equality (`!=`), not names or UUIDs.
38. `TeleportPolicy` is a set, not a counter (not re-entrant for the same player), and only
    covers synchronous teleports.

### Commands

39. `onCommand` always returns `true`; the plugin.yml `usage` text is never displayed.
40. `/jar create` checks player-only before permission; all other subcommands check permission
    first (or have no permission of their own inside `admin`).
41. `/jar create` and `/jar give` ignore `addItem` leftovers: a full inventory silently loses
    the item while still reporting success. `/jar give` does not notify the recipient and
    resolves the target with `Bukkit.getPlayer` (online only).
42. The help line is shown for no args, `help`, and any unknown subcommand, without permission
    filtering. First-argument tab completion likewise shows all non-admin subcommands to
    everyone; `admin` appears only with permission.
43. `/jar give` tab completion returns all online names without prefix filtering.
44. `/jar admin enter` joins all remaining args with spaces, tries UUID first, and does not
    fall back to name lookup when the text parses as a UUID. The single failure message "not
    ready yet" also covers a failed teleport.
45. `/jar exit` and `/jar admin exit` first defer to `SpectatorService.restore` if the player
    has a spectator recovery, and then send nothing themselves. `/jar exit` is silent on success.
46. `args[0].toLowerCase()` / `args[1].toLowerCase()` use the JVM default locale.

### Recall (`/jar back`)

47. Last-holder tracking samples every 100 ticks using wall-clock milliseconds; timers live
    only in memory and reset when the jar is not seen in a scan (including when the player logs
    out or stores the jar in an ender chest/container). Only inventory contents and the cursor
    count as "holding".
48. A recorded last holder is never cleared, only replaced; it persists across placement,
    pickup, recall and restarts (`jars.<id>.last-holder`).
49. The menu shows plain `GLASS` display items with no persistent data, so a menu item can
    never act as a jar even if it leaked. Every click and drag while the menu is open is
    cancelled at `LOWEST` priority, including clicks in the player's own inventory.
50. The menu is unpaginated and capped at 54 entries sorted by UUID string; extra jars are
    unreachable. It is not refreshed while open; `retrieve` re-validates existence, last-holder
    status and readiness at click time.
51. `removeItemInstances` skips top inventories whose holder is a `Menu` (the recall menus
    themselves), and scans only loaded chunks, loaded entities and online players. Jar items in
    unloaded chunks, offline players' inventories, nested containers (shulker/bundle items),
    item frames, or mob/armor-stand equipment are not removed, yet a new item is given — the
    recall can therefore create a second item with the same jar id.
52. Recalling a placed jar removes the `GLASS` footprint blocks without physics, drops, or
    events and skips non-glass blocks; if the outside world is not loaded the record is still
    flipped to "not placed" and the item given, leaving the glass blocks orphaned. Chunks of
    the footprint are loaded synchronously by the block access.
53. Recall has no proximity/world restriction and silently takes the item from other players.
    The success message always says "into your inventory" even when the item overflowed and
    was dropped at the player's feet.
54. Recall does not check `worldinajar.back` again at click time (only the command does), and
    does not consult `JarListener`'s combination-in-progress set — only `interiors.isReady`.

### Platform layer

55. On non-Paper platforms `loadChunk` is a next-tick synchronous load, so every interior
    operation has at least a one-tick latency and loads chunks on the main thread.
56. Game rules are resolved reflectively by field name with a modern/legacy fallback
    (`SPAWN_MOBS`/`DO_MOB_SPAWNING`, `ADVANCE_WEATHER`/`DO_WEATHER_CYCLE`) and re-applied on
    every enable. Weather is additionally suppressed by event cancellation and by
    `clearWeather()` at load.
57. The loader maps unknown `26.1.N` patch versions to the nearest known adapter with a
    warning, and strips a trailing `.build.<n>` from the reported version before matching.
