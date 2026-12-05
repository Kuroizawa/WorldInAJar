# 03 — JarListener, PortalTransferService, SpectatorService (Java behavioral spec)

Scope: exact behavior of three Java classes of the Paper plugin, for re-implementation elsewhere.
This document describes what the Java does. It does not propose a port design.

Source root: `~/IdeaProjects/WorldInAJar/src/main/java/worldInAJar/`

| File | Lines | Role |
|---|---|---|
| `JarListener.java` | 912 | Every Bukkit event handler of the plugin except the `/jar back` menu (which lives in `JarBackService`) |
| `PortalTransferService.java` | 463 | Walk-through / throw-through portal transfer, cursor insertion, `realWorldAnchor` |
| `SpectatorService.java` | 439 | Two spectator modes (follow carrier, inspect jar) and their crash-safe recovery |
| `PortalTransferServiceTest.java` | 35 | Unit tests of three static math helpers |

Citations are `File.java:line`. Helper classes owned by other spec documents are cited only where a
call's semantics are needed to understand the flow.

---

## 0. Conventions and shared vocabulary

### 0.1 Wiring and lifecycle (`WorldInAJar.java`)

- Construction order: `TeleportPolicy`, `JarRepository` (+`load()`), `JarItems`, `InteriorService`
  (+`loadWorld()`), `DistantHorizonsIntegration`, `JarItemLoreService`, `PreviewService`,
  `PortalTransferService`, `SpectatorService`, `JarBackService` (`WorldInAJar.java:23-32`).
- `JarListener` is registered first, then `JarBackService` (`WorldInAJar.java:40-43`). Within one
  priority, `JarListener` handlers therefore run before `JarBackService` handlers.
- Start order: `previews.start(repository)`, `transfers.start()`, `spectators.start()`,
  `back.start()`, `distantHorizons.start()` (`WorldInAJar.java:48-52`).
- Stop order: `distantHorizons`, `back`, `spectators.stop()`, `transfers.stop()`, `previews`,
  `interiors`, `repository.close()`, `runtime.close()` (`WorldInAJar.java:57-64`).
- `/jar reload` (`reloadPlugin`, `WorldInAJar.java:80-84`) reloads the config and repository and
  restarts previews only. It does **not** restart `PortalTransferService` or `SpectatorService`,
  and does not clear `JarListener` state.

### 0.2 Block faces

`BlockFace` mod vectors used throughout: NORTH = (0,0,−1), SOUTH = (0,0,+1), WEST = (−1,0,0),
EAST = (+1,0,0), UP = (0,+1,0), DOWN = (0,−1,0). "Horizontal" means one of N/S/E/W
(`JarListener.java:900-903`). "Directional" means horizontal or UP or DOWN (`JarListener.java:905-907`).

### 0.3 Jar record fields used here (`JarRecord.java`)

- `id`, `owner`, `world` (name), `x,y,z` = world block coordinates of assembly cell (0,0,0) (the
  "origin"), `door` (portal face, `null` = no portal), `doorX,doorY,doorZ` = assembly cell holding
  the portal, `cell` (interior cell index), `scale` (interior blocks per exterior block), `parts`,
  `placed`.
- `hasPortal()` = `door != null` (`JarRecord.java:106`).
- `isAt(loc)` = `placed` AND world name equals AND assembly contains
  `(blockX−x, blockY−y, blockZ−z)` (`JarRecord.java:79-83`). A non-placed record is never "at" any block.
- `outsideLocation()` = `Location(world, x, y, z)` or `null` when the world is not loaded
  (`JarRecord.java:74-77`). The coordinates are retained after pickup (`pickedUp()` only flips
  `placed` to false, `JarRecord.java:91-94`), so this is the "last known placement" for carried jars.
- `outsideCenter()` = origin + (width/2.0, height/2.0, depth/2.0) (`JarRecord.java:115-118`).
- `doorBlockLocation()` = origin + (doorX, doorY, doorZ), or `null` when no world or no portal
  (`JarRecord.java:120-123`).
- `movedTo(location, ignoredFacing)` keeps the existing `door`/`doorX..Z`; the facing argument is
  ignored (`JarRecord.java:85-89`).
- `repository.at(location)` = first record with `isAt(location)` (`JarRepository.java:185`).
- `repository.withPortals()` = live view of records with `hasPortal()` (`JarRepository.java:187-193`).

### 0.4 Interior coordinates

- `interiors.cell(jar)` returns the interior-world minimum corner `(minX, minY, minZ)` of the jar's
  cell (`InteriorService.java:77`).
- The interior volume of assembly cell `(cx,cy,cz)` is the cube
  `[cell.min + c*scale, cell.min + (c+1)*scale)` on each axis.
- The outermost 1-block shell of the assembly's interior is boundary (`BARRIER` blocks;
  `InteriorBoundary.java`). So for the door cell with tile origin
  `T = cell.min + (doorX,doorY,doorZ)*scale`, the playable space spans `T+1 .. T+scale−1` on axes
  where a neighbor cell is absent.
- `interiors.contains(jar, loc)`: world is the interior world AND the block position falls in a
  cell of the assembly (`InteriorService.java:435-444`).
- `interiors.isReady(jar)` = cell is not currently being processed (`InteriorService.java:180-182`).
- `interiors.ensureBuilt(jar)` = `false` when processing; `true` when known ready; otherwise checks
  the marker blocks, and if not built kicks off an async build and returns `false`
  (`InteriorService.java:167-178`).

### 0.5 Message conventions

All player-facing strings use legacy section-sign codes: `§a` green, `§c` red, `§e` yellow. They are
sent with `Player.sendMessage(String)`. **No sound and no particle is played anywhere in these three
classes.** No action bars, titles or boss bars are used.

### 0.6 Config keys and permissions read by these three classes

| Key / node | Default | Where | Notes |
|---|---|---|---|
| `isolation.teleports` | `true` | `JarListener.java:336` | Read live on every teleport event |
| `isolation.respawns` | `true` | `JarListener.java:408`, `JarListener.java:425` | Read live on every respawn / bed click |
| `jar.max-combined-size` | `9` | `JarListener.java:674` | Clamped `max(1, value)`; read at each attach attempt |
| permission `worldinajar.enter` | everyone (`plugin.yml`) | `JarListener.java:245`, `JarListener.java:488` | Gates click-to-enter and shift-right-click inspect only |

`PortalTransferService` and `SpectatorService` read no config keys. `SpectatorService` owns the file
`<plugin data folder>/spectators.yml` (`SpectatorService.java:51`).

### 0.7 In-memory state

| Owner | Field | Type | Purpose |
|---|---|---|---|
| `JarListener` | `combinationsInProgress` | `Set<UUID>` jar ids | Reservation lock while an attach/detach is being planned or copied (`JarListener.java:60`) |
| `JarListener` | `deathJars` | `Map<UUID player, UUID jar>` | Jar a player died in, consumed by the next respawn (`JarListener.java:61`) |
| `PortalTransferService` | `previousItemLocations` | `Map<UUID entity, Location>` | Last-tick position of scanned item entities (`:38`) |
| `PortalTransferService` | `previousLivingLocations` | `Map<UUID entity, Location>` | Last-tick position of scanned living entities (`:39`) |
| `PortalTransferService` | `cooldowns` | `IdentityHashMap<Entity, Long>` | Tick number at which the entity may transfer again (`:40`) |
| `PortalTransferService` | `tick` | `long` | Own counter, +1 per task run (`:42`) |
| `SpectatorService` | `recoveries` | `Map<UUID player, SpectatorRecovery>` | Persisted return points (`:35`) |
| `SpectatorService` | `active` | `Set<UUID player>` | Players whose spectate session was started in this server run (`:36`) |
| `SpectatorService` | `validationAfter` | `Map<UUID player, Long tick>` | Grace window for inspect mode (`:37`) |
| `SpectatorService` | `tick` | `long` | Own counter (`:39`) |

---

# Part A — JarListener

## A.0 Handler index

31 `@EventHandler` methods. "ic" = `ignoreCancelled = true`. Priority NORMAL when not stated in code.

| # | Method | Event | Priority | ic | Lines |
|---|---|---|---|---|---|
| 1 | `onPrepareCraft` | `PrepareItemCraftEvent` | HIGHEST | no | 73-76 |
| 2 | `onCraft` | `CraftItemEvent` | HIGHEST | yes | 78-83 |
| 3 | `onPlace` | `BlockPlaceEvent` (incl. `BlockMultiPlaceEvent`) | HIGHEST | yes | 90-151 |
| 4 | `onBreak` | `BlockBreakEvent` | LOWEST | no (manual check) | 153-193 |
| 5 | `onBreakPreview` | `BlockBreakEvent` | MONITOR | yes | 195-198 |
| 6 | `onSneakInteract` | `PlayerInteractEvent` | LOWEST | no | 200-224 |
| 7 | `onInteract` | `PlayerInteractEvent` | HIGHEST | yes | 226-272 |
| 8 | `onQuit` | `PlayerQuitEvent` | NORMAL | no | 274-282 |
| 9 | `onJoin` | `PlayerJoinEvent` | NORMAL | no | 284-293 |
| 10 | `onToggleSneak` | `PlayerToggleSneakEvent` | HIGHEST | no | 295-300 |
| 11 | `onMove` | `PlayerMoveEvent` | MONITOR | yes | 302-319 |
| 12 | `onRespawn` | `PlayerRespawnEvent` | MONITOR | no | 321-325 |
| 13 | `onBoundaryTeleport` | `PlayerTeleportEvent` | HIGH | yes | 334-367 |
| 14 | `onTeleport` | `PlayerTeleportEvent` | MONITOR | yes | 369-375 |
| 15 | `onWorldChange` | `PlayerChangedWorldEvent` | NORMAL | no | 377-380 |
| 16 | `onGameModeChange` | `PlayerGameModeChangeEvent` | MONITOR | yes | 382-386 |
| 17 | `onDeath` | `PlayerDeathEvent` | MONITOR | no | 388-398 |
| 18 | `onRespawnInsideJar` | `PlayerRespawnEvent` | HIGH | no | 405-417 |
| 19 | `onBedInsideJar` | `PlayerInteractEvent` | LOW | no | 423-437 |
| 20 | `onInventoryOpen` | `InventoryOpenEvent` | HIGHEST | yes | 439-442 |
| 21 | `onPrepareAnvil` | `PrepareAnvilEvent` | HIGHEST | no | 445-448 |
| 22 | `onAnvilRename` | `InventoryClickEvent` | MONITOR | yes | 451-461 |
| 23 | `onInteriorWeather` | `WeatherChangeEvent` | HIGHEST | yes | 463-466 |
| 24 | `onInteriorThunder` | `ThunderChangeEvent` | HIGHEST | yes | 468-471 |
| 25 | `onItemMerge` | `ItemMergeEvent` | NORMAL | yes | 473-478 |
| 26 | `onInventoryClick` | `InventoryClickEvent` | HIGHEST | yes | 480-505 |
| 27 | `onPlayerDropItem` | `PlayerDropItemEvent` | MONITOR | yes | 507-511 |
| 28 | `onExplosion` | `BlockExplodeEvent` | HIGHEST | yes | 540-541 |
| 29 | `onEntityExplosion` | `EntityExplodeEvent` | HIGHEST | yes | 543-544 |
| 30 | `onPistonExtend` | `BlockPistonExtendEvent` | HIGHEST | yes | 546-547 |
| 31 | `onPistonRetract` | `BlockPistonRetractEvent` | HIGHEST | yes | 549-550 |

Per-event ordering inside `JarListener`:

- `PlayerInteractEvent`: `onSneakInteract` (LOWEST) → `onBedInsideJar` (LOW) → `onInteract` (HIGHEST,
  skipped if already cancelled).
- `BlockBreakEvent`: `onBreak` (LOWEST) → other plugins → `onBreakPreview` (MONITOR, skipped if cancelled).
- `PlayerTeleportEvent`: `onBoundaryTeleport` (HIGH) → `onTeleport` (MONITOR, skipped if cancelled).
- `PlayerRespawnEvent`: `onRespawnInsideJar` (HIGH) → `onRespawn` (MONITOR).
- `InventoryClickEvent`: `JarBackService.onMenuClick` (LOWEST, cancels all clicks in its menu) →
  `onInventoryClick` (HIGHEST, ic) → `onAnvilRename` (MONITOR, ic).

### A.0.1 Things the task brief asked about that are NOT present in the Java

The following have **no handler anywhere in the plugin** (verified by searching every
`@EventHandler` in the source tree; the only other listener is `JarBackService` with
`InventoryClickEvent`/`InventoryDragEvent` for its own menu):

- No `ItemDespawnEvent` handler. Dropped jar items despawn on the vanilla 5-minute timer. The jar
  record and its interior are **not** deleted when that happens (see A.33, `checkDeletedNextTick`
  is only reached from a failed combination).
- No fire/lava/cactus/void/explosion protection for dropped jar item entities (no
  `EntityDamageEvent`/`EntityCombustEvent` handler). A burned jar item is simply gone; the record stays.
- No pickup handler (`EntityPickupItemEvent`/`InventoryPickupItemEvent`). Pickup is vanilla.
- No hopper/container movement handler (`InventoryMoveItemEvent`). Hoppers move jar items like any item.
- No `InventoryDragEvent` handling for jar items.
- No fluid (`BlockFromToEvent`), physics (`BlockPhysicsEvent`), fade, burn, grow, or entity-change-block
  protection for jar glass or the interior boundary. Jar glass is set with physics updates disabled
  (`setType(material, false)`), but nothing stops later vanilla mechanics other than explosions and pistons.
- No chunk load/unload handlers.
- No stack-size enforcement event. Unstackability comes only from the item meta
  (`meta.setMaxStackSize(1)`, `JarItems.java:66`) plus the item-entity merge cancel (A.25).
- No smelting/stonecutter/smithing/grindstone/loom/trading restriction. Only crafting-grid use
  (A.1, A.2) and the anvil second slot (A.21) are blocked.
- No ownership check anywhere: any player may break, enter, combine, detach, or re-portal any jar.
- Explosions and pistons are **not** blocked for the interior boundary by this class; the boundary
  is `BARRIER` (vanilla-immune to both). Only `BlockBreakEvent` is guarded for the boundary (A.4 step 2).

---

## A.1 `onPrepareCraft` — block jars as crafting ingredients (preview)

`PrepareItemCraftEvent`, HIGHEST, not ic. `JarListener.java:73-76`.

1. Take `event.getInventory().getMatrix()`.
2. If any matrix stack satisfies `items.isJar(stack)` (PDC byte key `jar` present,
   `JarItems.java:119-123`), set the result slot to `null`.

Reason: jar items are `Material.GLASS` (`JarItems.java:57`), so they would otherwise match any
recipe that takes glass, including the jar recipe itself.

## A.2 `onCraft` — block jars as crafting ingredients (commit)

`CraftItemEvent`, HIGHEST, ic. `JarListener.java:78-83`.

1. If the matrix contains no jar item → return.
2. `event.setCancelled(true)`.
3. `event.setCurrentItem(null)`.

`containsJar` (`JarListener.java:85-88`): linear scan with `items.isJar`.

## A.3 `onPlace` — placing a jar item

`BlockPlaceEvent`, HIGHEST, ic. `JarListener.java:90-151`.

1. **Preview notification for every block placement** (jar or not): if the event is a
   `BlockMultiPlaceEvent`, call `previews.transportBlock(state.getLocation())` for each replaced
   block state; otherwise `previews.transportBlock(event.getBlockPlaced().getLocation())`
   (`:92-98`).
2. If `!items.isJar(event.getItemInHand())` → return (`:99-101`).
3. `assembly = items.assembly(itemInHand)`. If `null` → cancel the event, send
   `§cThis jar has invalid assembly data.`, return (`:102-107`).
4. `scale = items.scale(itemInHand)` (item PDC `jar_scale`, clamped 16..256, falling back to config
   `jar.scale` default 32; `JarItems.java:185-191`) (`:108`).
5. `storedId = items.id(itemInHand)`; `jar = storedId == null ? null : repository.byId(storedId)`
   (may be `null` when the item carries an id unknown to the repository) (`:109-110`).
6. If `jar != null` and `combinationsInProgress` contains `jar.id()` → cancel, send
   `§cThat jar is still being changed.`, return (`:111-115`).
7. If `jar != null`: override `assembly = jar.assembly()` and `scale = jar.scale()` — the record
   wins over the item's PDC (`:116-119`).
8. **Placement cell**: the assembly cell minimal by `(y, then z, then x)` (`:120-123`).
   `origin = blockPlaced − placementCell` (`:124-125`). I.e. the block the player placed becomes the
   lowest / most-north / most-west cell.
9. `canPlaceFootprint(origin.getBlock(), assembly, blockPlaced)` (`:871-881`). For every assembly cell:
   1. `blockY = origin.y + cell.y`; if `blockY < world.getMinHeight()` or `>= world.getMaxHeight()` → false.
   2. `block = origin + cell`; if it is not the just-placed block and `!block.isEmpty()` (not air) → false.
   3. If `repository.at(block)` finds any placed jar record occupying that block → false. (This also
      applies to the just-placed block.)

   On false: cancel, send
   `§cThere is not enough empty space for this <W>x<H>x<D> jar assembly.` where W/H/D are
   `assembly.width()`, `height()`, `depth()` (`:126-131`), return.
10. `door = horizontalOpposite(player.getFacing())` (`:132`, `:893-898`): for N/S/E/W the opposite
    face (so the portal faces the player); any other value → NORTH.
11. Stale sweep (`:133-136`): for a snapshot of all records, if `stale.isAt(blockPlaced)` and it is
    not `jar` itself → `deleteJar(stale.id())` (A.34). In practice unreachable because step 9.3
    already rejects when any record occupies the placed block.
12. Record update (`:137-142`):
    - If `jar == null` **or `jar.placed()`** → `jar = repository.create(player UUID, origin, door,
      scale, assembly)`: new random id, new cell index, `placed = true`, portal face = `door`,
      portal cell = `JarRecord.defaultPortalCell(assembly, door)` (`JarRepository.java:148-156`).
      The `jar.placed()` branch happens when the item carries the id of a jar that is already placed
      (e.g. creative-mode placement does not consume the item): a brand-new blank jar is created
      with the same shape/scale rather than moving the existing one.
    - Else (existing carried jar) → `jar = jar.movedTo(origin, door)`; `repository.put(jar)`. Portal
      face and cell are **unchanged** (door argument ignored); a jar with no portal stays without one.
13. `placeFootprint(jar, Material.GLASS)` (`:143`, `:883-891`): for each assembly cell set the block
    at origin + cell to `GLASS` with `applyPhysics = false`, then `previews.transportBlock(block)`.
14. `interiors.ensureBuiltAsync(jar, callback)` (`:145-149`). Callback when the interior is ready:
    `previews.invalidate(jar)`, `previews.refresh(jar)`, `spectators.placed(jar)` (restores anyone
    spectating from/into this jar; C.9). While the build runs, `interiors.isReady(jar)` is false, so
    clicks/breaks get the "not ready" message.
15. Send `§aJar placed. Right-click the side facing you to enter.` (`:150`) — sent unconditionally,
    even for a re-placed jar whose portal is elsewhere or absent.

The event is **not** cancelled on success: vanilla places the glass block and consumes the item
(in survival).

## A.4 `onBreak` — breaking jar glass (pickup / sneak-detach) and boundary protection

`BlockBreakEvent`, LOWEST, not ic but returns immediately if already cancelled. `JarListener.java:153-193`.

1. If `event.isCancelled()` → return.
2. `jar = repository.at(block location)`. If `null` (`:157-164`):
   1. If **any** record `j` satisfies `interiors.isBoundary(j, block location)` (interior world, inside
      j's assembly, and a barrier-shell position; `InteriorService.java:461-473`) → cancel, send
      `§cThe glass boundary of a jar cannot be broken.`, return.
   2. Otherwise return (not a jar block).
3. If `combinationsInProgress.contains(jar.id())` or `!interiors.isReady(jar)` → cancel, send
   `§cThat jar world is not ready yet. Please wait.`, return (`:165-169`).
4. `detach = player.isSneaking()` (`:170`).
5. If `detach && jar.parts().size() > 1 && !interiors.ensureBuilt(jar)` → cancel, send
   `§cThat jar world is not ready yet. Please wait.`, return (`:171-175`).
6. `event.setDropItems(false)` (`:176`). The event is **not** cancelled: vanilla removes the one
   clicked glass block.
7. Schedule a next-tick task (`runTask`, `:177-192`):
   1. If `event.isCancelled()` (a later-priority plugin cancelled it) → return.
   2. `current = repository.byId(jar.id())`; if `null`, or `!current.placed()`, or
      `!current.isAt(block location)` → return.
   3. If `detach && current.parts().size() > 1` → `detachPart(player, current, block)` (A.32), return.
      Detach granularity is a **part** (a cuboid `JarPart`, i.e. one originally attached jar), not a
      single glass cell. Sneak-breaking a single-part jar is a normal pickup.
   4. Whole pickup:
      1. `carried = current.pickedUp()`; `repository.put(carried)`.
      2. `previews.seal(carried)`.
      3. `placeFootprint(current, Material.AIR)` — every assembly cell → `AIR` without physics, each
         with `previews.transportBlock`.
      4. `world.dropItemNaturally(block.getLocation(), items.create(current.id(), current.assembly(),
         current.scale(), itemLore.playerNames(current), repository.name(current.id())))`. The drop
         point is the broken block's integer corner location (vanilla `dropItemNaturally` adds its
         own random offset). The item carries the jar id, shape, scale, the occupant-name lore, and
         the persisted custom name.

No permission, ownership, game-mode, or tool check. Players inside the jar stay inside.

## A.5 `onBreakPreview`

`BlockBreakEvent`, MONITOR, ic. `JarListener.java:195-198`.

1. `previews.transportBlock(event.getBlock().getLocation())` for every successful block break anywhere.

## A.6 `onSneakInteract` — sneak-right-click: remove portal side / attach held jar

`PlayerInteractEvent`, LOWEST, not ic. `JarListener.java:200-224`.

1. Require `action == RIGHT_CLICK_BLOCK` and `hand == EquipmentSlot.HAND`; else return.
2. Require `player.isSneaking()`; else return.
3. `block = event.getClickedBlock()`; if `null` return.
4. `jar = repository.at(block)`; if `null` return.
5. If `combinationsInProgress.contains(jar.id())` or `!interiors.isReady(jar)` → cancel, send
   `§cThat jar world is not ready yet. Please wait.`, return.
6. `clickedPortal = jar.hasPortal() && event.getBlockFace() == jar.door() &&
   block.equals(jar.doorBlockLocation().getBlock())`.
7. If `clickedPortal` and the held item is empty (`null` or air, `:909-911`) → cancel,
   `removePortal(player, jar, block)` (A.30), return.
8. If `directional(face)` and `items.isJar(event.getItem())` → cancel,
   `attach(player, jar, block, face, event.getItem())` (A.31).
9. Otherwise do nothing (event left untouched, so `onInteract` still runs — e.g. sneaking with a
   portal-side item still installs it, sneaking with any other item on the portal face still enters).

## A.7 `onInteract` — install portal side / enter through portal face / exit through interior wall

`PlayerInteractEvent`, HIGHEST, ic. `JarListener.java:226-272`.

1. Require `action == RIGHT_CLICK_BLOCK` and `hand == HAND`; else return.
2. `block = clicked block`; if `null` return.
3. `jar = repository.at(block)` (may be `null`).
4. If `jar != null` and (`combinationsInProgress.contains(jar.id())` or `!interiors.isReady(jar)`) →
   cancel, send `§cThat jar world is not ready yet. Please wait.`, return.
5. `clickedPortal = jar != null && jar.hasPortal() && face == jar.door() &&
   block.equals(jar.doorBlockLocation().getBlock())`.
6. **Install portal side** (checked before entering): if `jar != null && horizontal(face) &&
   items.isPortalSide(event.getItem())` → cancel, `installPortal(player, jar, block, face)` (A.29), return.
7. **Enter**: if `clickedPortal`:
   1. If `!player.hasPermission("worldinajar.enter")` → send
      `§cYou do not have permission to enter jars.` and return. **The event is not cancelled** in
      this branch.
   2. If `!interiors.ensureBuilt(jar)` → cancel, send `§cThat jar world is not ready yet. Please wait.`, return.
   3. If `interiors.isClogged(jar)` → cancel, send `§cThe jar door is clogged.`, return.
      (`isClogged`: not placed, or door block is not `GLASS`, or the block in front of the door has
      a collision box overlapping the shared face above half-block height;
      `InteriorService.java:278-284`, `DoorwayCollision.java`.)
   4. Cancel; `interiors.enter(player, jar)` (records the session, `policy.teleport` to
      `entryLocation`, applies per-player weather/time; `InteriorService.java:216-225`). Return.
      No message is sent on entering.
8. **Exit**: else if `interiors.isExitWall(player, block.getLocation(), repository)` (the player has a
   session in a jar with a portal, the block is in that jar, in the door cell's Y range, and lies on
   the outermost block layer of the door cell on the door side; `InteriorService.java:411-433`):
   1. Cancel.
   2. `inside = interiors.syncSession(player, player.getLocation(), repository)`.
   3. If `inside != null && !inside.placed()` (the jar is being carried):
      `result = spectators.tryStart(player, inside)` (C.3).
      - `STARTED` → return.
      - `UNAVAILABLE` → send `§cSpectator mode is not available right now.`, return.
      - `NO_CARRIER` → fall through to step 4.
   4. If `interiors.exit(player, repository) == CLOGGED` → send
      `§cThe jar door is clogged. You cannot leave.` (`exit` teleports to door block + (.5,.2,.5) +
      door·1.5 on success; returns `CLOGGED` for any non-placed jar; `InteriorService.java:266-276`.)
      `EXITED` and `NOT_INSIDE` produce no message.

## A.8 `onQuit`

`PlayerQuitEvent`, NORMAL. `JarListener.java:274-282`. In order:

1. `deathJars.remove(playerId)`.
2. `previous = interiors.sessionId(player)`.
3. `spectators.onQuit(player)` (C.7).
4. `interiors.forget(player)`.
5. `previews.forget(player)`.
6. `itemLore.refresh(previous)` (null-safe; updates the occupant lore on that jar's items).

## A.9 `onJoin`

`PlayerJoinEvent`, NORMAL. `JarListener.java:284-293`.

1. `itemLore.refreshPlayer(player)`.
2. If `spectators.hasRecovery(player)` → `spectators.onJoin(player)` (C.6), return (no session sync).
3. `inside = interiors.syncSession(player, player.getLocation(), repository)`.
4. If `inside != null` → `itemLore.refresh(inside.id())`.

## A.10 `onToggleSneak` — sneak to leave follow-carrier spectating

`PlayerToggleSneakEvent`, HIGHEST, not ic. `JarListener.java:295-300`.

1. If `!event.isSneaking()` (releasing sneak) or `!spectators.shiftReturns(player)` (C.2) → return.
2. `event.setCancelled(true)`.
3. `spectators.restore(player)`.

Only the `FOLLOW_CARRIER` kind returns on sneak; `INSPECT_JAR` does not.

## A.11 `onMove`

`PlayerMoveEvent`, MONITOR, ic. `JarListener.java:302-319`.

1. `transfers.move(player, from, to)` on **every** move event, including head rotation only (B.3).
   This may teleport the player from inside the move handler.
2. If `from` and `to` are in the same world and the same block (`getBlockX/Y/Z` equal) → return.
3. `previous = interiors.sessionId(player)`.
4. `current = interiors.syncSession(player, to, repository)`; `currentId` = its id or `null`.
5. If `previous != currentId` → `itemLore.refresh({previous, currentId} minus nulls)`.

## A.12 `onRespawn`

`PlayerRespawnEvent`, MONITOR. `JarListener.java:321-325`.

1. `previews.preparePlayerTransition(player)`.
2. `refreshAfterTransition(player, player.getLocation() /* death position */, event.getRespawnLocation())` (A.28).

## A.13 `onBoundaryTeleport` — teleport isolation guard

`PlayerTeleportEvent`, HIGH, ic. `JarListener.java:334-367`.

1. If config `isolation.teleports` (default `true`) is false → return.
2. `fromInside = from.getWorld() == interiors.world()`; `toInside = to.getWorld() == interiors.world()`
   (object identity).
3. If neither → return.
4. If `policy.isPermitted(player)` (the teleport is being issued inside `TeleportPolicy.teleport` /
   `permitted`, `TeleportPolicy.java:18-38`) → return.
5. Both inside (`:341-350`):
   1. `fromJar = jarAt(from)`, `toJar = jarAt(to)` (A.28).
   2. If ids are equal (including both `null`) → return (allowed; same jar, or free space to free space).
   3. Else cancel, send `§cYou cannot teleport from one jar into another.`, return.
6. `fromInside` only → cancel, send `§cYou cannot teleport out of a jar.`, return.
7. `toInside` only (`:356-366`):
   1. `jar = jarAt(to)`; `anchor = jar == null ? null : transfers.realWorldAnchor(jar)` (B.12).
   2. If `anchor == null` or `anchor.getWorld() == interiors.world()` → cancel, send
      `§cYou cannot teleport into a jar from outside.`, return. (The second condition is hit when the
      jar is itself placed/carried inside another jar's interior.)
   3. Else `anchor.setYaw(to.getYaw())`, `anchor.setPitch(to.getPitch())`, `event.setTo(anchor)`, send
      `§eThat destination is inside a jar. You were brought to the jar itself.`

Applies to every `PlayerTeleportEvent` cause (commands, other plugins, ender pearls, chorus fruit,
spectator-camera teleports). The only exemption is the `TeleportPolicy` marker.

## A.14 `onTeleport`

`PlayerTeleportEvent`, MONITOR, ic. `JarListener.java:369-375`.

1. If `from.getWorld() != to.getWorld()` → `previews.preparePlayerTransition(player)`.
2. `refreshAfterTransition(player, from, to)` (A.28).

## A.15 `onWorldChange`

`PlayerChangedWorldEvent`, NORMAL. `JarListener.java:377-380`.

1. `interiors.syncSession(player, player.getLocation(), repository)`.

## A.16 `onGameModeChange`

`PlayerGameModeChangeEvent`, MONITOR, ic. `JarListener.java:382-386`.

1. `jarId = interiors.sessionId(player)` captured now.
2. Next tick: `itemLore.refresh(jarId)` (spectators are hidden from the "Players inside" lore, so the
   lore must be recomputed after the mode actually changes).

## A.17 `onDeath`

`PlayerDeathEvent`, MONITOR, not ic. `JarListener.java:388-398`.

1. `jarId = interiors.sessionId(player)`.
2. If `null` → `jar = jarAt(player.getLocation())`; `jarId = jar?.id()`.
3. If `jarId != null` → `deathJars.put(playerId, jarId)`.
4. Next tick: `itemLore.refresh(jarId)` (null-safe).

## A.18 `onRespawnInsideJar` — respawn isolation

`PlayerRespawnEvent`, HIGH, not ic. `JarListener.java:405-417`.

1. `jarId = deathJars.remove(playerId)` — always consumed, even when the feature is disabled.
2. If `jarId == null` or config `isolation.respawns` (default `true`) is false → return.
3. `jar = repository.byId(jarId)`; if absent → return (vanilla respawn).
4. `interiors.ensureBuilt(jar)` (return value ignored).
5. `respawn = repository.respawn(jarId, interiors.world())` — the saved bed point as
   `Location(interiorWorld, x, y, z, yaw, pitch 0)` or `null` (`JarRepository.java:263-268`).
6. If `respawn == null` or `!interiors.contains(jar, respawn)` → `respawn =
   interiors.entryLocation(jar, player)`.
7. `event.setRespawnLocation(respawn)`.

The saved point is only validated for "still inside this jar's assembly"; the bed block itself is
not re-checked.

## A.19 `onBedInsideJar` — per-jar respawn point

`PlayerInteractEvent`, LOW, not ic. `JarListener.java:423-437`.

1. If config `isolation.respawns` is false → return.
2. Require `action == RIGHT_CLICK_BLOCK` and `hand == HAND`.
3. `block` non-null, `block.getWorld() == interiors.world()`, and `Tag.BEDS.isTagged(block.getType())`;
   else return.
4. `jar = jarAt(block.getLocation())`; if `null` return.
5. `event.setCancelled(true)` (prevents sleeping, vanilla spawn setting, and bed explosion).
6. `respawn = block.getLocation() + (0.5, 0.5625, 0.5)`; `respawn.setYaw(player yaw)`.
7. `repository.setRespawn(jar.id(), respawn)` (stores x, y, z, yaw; `JarRepository.java:270-277`).
8. Send `§aRespawn point set for this jar.`

One respawn point per jar, shared by all players; works at any time of day.

## A.20 `onInventoryOpen`

`InventoryOpenEvent`, HIGHEST, ic. `JarListener.java:439-442`.

1. `itemLore.refreshInventory(event.getInventory())` — refreshes occupant lore of jar items in the
   opened (top) inventory.

## A.21 `onPrepareAnvil` — jars may not be anvil material

`PrepareAnvilEvent`, HIGHEST, not ic. `JarListener.java:445-448`.

1. If the item in anvil slot index 1 (second input) is a jar → `event.setResult(null)`.

A jar in slot 0 (rename) is allowed.

## A.22 `onAnvilRename` — persist an anvil rename

`InventoryClickEvent`, MONITOR, ic. `JarListener.java:451-461`.

1. Require the view's top inventory type to be `ANVIL` and `event.getRawSlot() == 2` (result slot).
2. `result = event.getCurrentItem()`; `id = items.id(result)`.
3. If `id == null` or the repository has no such record → return.
4. `name = meta != null && meta.hasDisplayName() ? meta.getDisplayName() : null` (legacy string).
5. `repository.rename(id, name)` — blank/null clears the stored name; otherwise stored and saved
   asynchronously (`JarRepository.java:230-236`).

It does not verify that the click actually took the item (levels, full cursor); any uncancelled click
on the result slot holding a jar persists that result's display name.

## A.23 `onInteriorWeather`

`WeatherChangeEvent`, HIGHEST, ic. `JarListener.java:463-466`.

1. If `event.getWorld() == interiors.world()` and `event.toWeatherState()` (turning rain on) → cancel.

## A.24 `onInteriorThunder`

`ThunderChangeEvent`, HIGHEST, ic. `JarListener.java:468-471`.

1. If `event.getWorld() == interiors.world()` and `event.toThunderState()` → cancel.

## A.25 `onItemMerge` — jar item entities never merge

`ItemMergeEvent`, NORMAL, ic. `JarListener.java:473-478`.

1. If the merging entity's stack or the target's stack is a jar (`items.isJar`) → cancel.

## A.26 `onInventoryClick` — shift-right-click inspect / item-on-jar insertion

`InventoryClickEvent`, HIGHEST, ic. `JarListener.java:480-505`.

1. `id = items.id(event.getCurrentItem())` (the clicked slot's item). If `null` → return. Blank jar
   items without an id are ignored here.
2. `jar = repository.byId(id)` (may be `null`).
3. **Inspect**: if `event.getClick() == ClickType.SHIFT_RIGHT` and the clicker is a `Player` and
   `event.getClickedInventory() == player.getInventory()` (the click is in the player's own inventory):
   1. Cancel.
   2. If `!player.hasPermission("worldinajar.enter")` → send
      `§cYou do not have permission to spectate jars.`, return.
   3. Next tick: if the player is still online, `current = repository.byId(id)`,
      `result = spectators.inspect(player, current)` (C.4). If `result != STARTED` → send
      `§cThat miniature world is not ready to spectate.` (covers `NO_CARRIER` and `UNAVAILABLE`,
      including unknown jar, placed jar, already spectating, or interior not built).
   4. Return.
4. **Insert cursor item into the jar**: `transfers.insertFromCursor(event.getCursor(), jar)` (B.4).
   If it returns `false` → return (vanilla click proceeds, e.g. a swap).
5. Else cancel and `event.getView().setCursor(null)` — the whole cursor stack was moved into the jar.

Step 4 applies to any click type and any inventory (player inventory, chest, etc.) as long as the
clicked item is a known, carried jar with a portal and the cursor is non-empty.

## A.27 `onPlayerDropItem`

`PlayerDropItemEvent`, MONITOR, ic. `JarListener.java:507-511`.

1. `id = items.id(dropped stack)`; if non-null → `spectators.carrierDropped(player, id)` (C.8), which
   immediately returns anyone spectating through this player for that jar.

## A.28 Private helpers used by several handlers

### `refreshAfterTransition(player, from, to)` — `JarListener.java:513-530`

1. `affected` = ids of `jarAt(from)`, `jarAt(to)`, and `interiors.sessionId(player)` (non-null ones).
2. Next tick:
   - If the player is offline → `itemLore.refresh(affected)`.
   - Else `current = interiors.syncSession(player, player.getLocation(), repository)`; add its id;
     `itemLore.refresh(affected)`.

### `jarAt(location)` — `JarListener.java:532-538`

Returns `null` if the location's world is not the interior world; otherwise the first record (in
repository iteration order) with `interiors.contains(jar, location)`, or `null`.

## A.29 `installPortal(player, jar, block, face)` — `JarListener.java:606-622`

Called from A.7 step 6 (`face` is horizontal).

1. If `jar.hasPortal()` → send `§cThis jar already has a portal side. Remove it first.`, return.
2. `cell = block − jar origin`.
3. If `jar.assembly().contains(cellX + face.modX, cellY, cellZ + face.modZ)` (the face touches
   another cell of the same assembly) → send
   `§cA portal side can only be installed on an exposed face.`, return.
4. `updated = jar.withPortal(cellX, cellY, cellZ, face)`; `repository.put(updated)`.
5. `consumeMainHand(player)` (`:624-631`): amount ≤ 1 → main hand set to `null`; else amount − 1.
   Consumed in every game mode.
6. `previews.refresh(updated)`.
7. Send `§aPortal side installed.`

## A.30 `removePortal(player, jar, block)` — `JarListener.java:596-604`

Called from A.6 step 7.

1. `updated = jar.withoutPortal()` (door `null`, door cell 0,0,0); `repository.put(updated)`.
2. `previews.refresh(updated)`.
3. Drop location = `block.getLocation() + (0.5 + door.modX·0.6, 0.5, 0.5 + door.modZ·0.6)` using the
   **old** door face (0.1 block outside the face center).
4. `world.dropItemNaturally(drop, items.createPortalSide())` — `PURPLE_STAINED_GLASS_PANE` named
   `Jar Portal Side`, lore `Right-click an exposed jar side to install`, PDC byte `portal_side`
   (`JarItems.java:125-135`).
5. Send `§aPortal side removed.`

No check for players inside (they lose the exit wall until a portal is reinstalled; `/jar exit`
would then hit a null door).

## A.31 Combining jars — `attach` / `applyAttachment` / `attachmentSpaceClear`

### `attach(player, target, clicked, face, held)` — `JarListener.java:633-693`

Called from A.6 step 8 (player sneaking, right-clicked a placed, ready jar block on any of 6 faces
while holding a jar item in the main hand). Validation in order; each failure sends the message and
returns without changing anything:

1. `!interiors.ensureBuilt(target)` → `§cThe target jar world is not ready yet. Please wait.`
2. `targetCell = clicked − target origin`. If the target assembly already contains
   `targetCell + face` → `§cThat side is already joined to this jar.`
3. If the target has a portal exactly on that cell and that face
   (`doorX/Y/Z == targetCell && door == face`) → `§cRemove the portal side before attaching a jar there.`
4. `sourceId = items.id(held)`; `source = sourceId == null ? null : repository.byId(sourceId)`.
   If `sourceId != null` and (`source == null` or `source.placed()` or `source.id == target.id`) →
   `§cThat jar cannot be attached.`
5. `sourceAssembly = source == null ? items.assembly(held) : source.assembly()`. If `null` →
   **silent** return.
6. If `source != null && source.scale() != target.scale()` →
   `§cJars created with different interior scales cannot be attached.` (A blank, id-less jar item
   has no record, so its scale is never compared; it adopts the target's scale.)
7. If `source != null && !interiors.ensureBuilt(source)` →
   `§cThe held jar world is not ready yet. Please wait before combining it.`
8. `!reserveCombination(target.id(), sourceId)` → `§cOne of those jars is already being changed.`
   (`:854-860`: fails if either id is already reserved; otherwise adds both.)
9. Capture on the server thread: `heldSnapshot = held.clone()`;
   `maximum = max(1, config jar.max-combined-size (default 9))`;
   `maximumInteriorSize = interiors.maximumInteriorSize()` (= `max(1, allocation-stride)`);
   `maximumInteriorHeight = interiors.maximumInteriorHeight()` (= `max(1, worldMaxHeight − base-y)`);
   clicked block x/y/z.
10. Run **asynchronously**: `CombinationPlanner.attachmentCandidates(target, clickedX, clickedY,
    clickedZ, face, sourceAssembly, maximum, maximumInteriorSize, maximumInteriorHeight)`
    (`CombinationPlanner.java:15-59`). Summary of what it returns: for each source cell that has no
    source neighbor on the side facing the target ("contact" cells), sorted by (y, z, x), a candidate
    placing that contact cell at `clicked + face`; candidates are dropped when parts overlap, when
    the target's existing portal face would be covered, or when the normalized combined
    width/height/depth exceeds `maximum` or `dimension × target.scale` exceeds the interior
    size/height limits. On any `RuntimeException`: log warning
    `Could not calculate jar attachment: <message>` and use an empty list.
11. Back on the server thread (`runTask`): `applyAttachment(player, target, source, sourceId,
    sourceAssembly, clicked, heldSnapshot, candidates)`.

### `applyAttachment(...)` — `JarListener.java:695-775`

1. Re-validation. If any of the following, `releaseCombination(target.id(), sourceId)` and return
   **silently**:
   - player offline;
   - `target` no longer `equals` the repository's current record for that id (full field equality);
   - `sourceId != null` and `source` no longer equals the current record;
   - `!heldSnapshot.isSimilar(player main-hand item)` (the player switched or changed the item).
2. `plan` = first candidate for which `attachmentSpaceClear(clicked, sourceAssembly, candidate)`
   (`:777-788`): every source cell's destination `sourceOrigin + cell` has
   `minHeight <= y < maxHeight` and the block `isEmpty()` (air).
   If none → `releaseCombination`, send
   `§cThe held jar does not fit on that side or exceeds the size limit.`, return.
3. Geometry (`:715-737`):
   - `global = plan.global()` (target parts + source parts in world block coordinates);
     `combined = global.normalized()`.
   - Default portal: `portalFace = target.door()` (may be `null`);
     `portal = target.hasPortal() ? target origin + target door cell − global.min : (0,0,0)`.
   - Source-portal adoption: if the target has **no** portal and `source != null` has one, compute
     the source portal's global cell `sourceOrigin + source.door cell`; if the cell in front of it
     (`+ source.door` mod X/Z, same Y) is **not** in `global`, adopt it: `portalFace = source.door()`,
     `portal = globalPortal − global.min`, `sourcePortalAdopted = true`.
4. `combinedRecord = repository.replaceInNewCell(target, target.world(), global.minX, global.minY,
   global.minZ, portalFace, portalX, portalY, portalZ, combined, placed = true)` — **same id and
   owner as the target**, a **new interior cell index**, target's scale (`JarRepository.java:167-174`).
5. Build copy list: `InteriorCopy(target, target origin − global.min, all cells)` and, if
   `source != null`, `InteriorCopy(source, sourceOrigin − global.min, all cells)` (offsets in
   assembly cells).
6. For every source assembly cell, set the world block at `sourceOrigin + cell` to `GLASS` with
   physics off (`:750-753`). (No `previews.transportBlock` call here.)
7. If `source != null` → `spectators.prepareAttachment(source, combinedRecord, sourceOffsetX/Y/Z)` (C.10).
8. `player.getInventory().setItemInMainHand(null)` — the held jar item is consumed.
9. `previews.remove(target.id())`.
10. `returnPortalSide = source != null && source.hasPortal() && !sourcePortalAdopted`.
11. `interiors.copyRegionsAsync(combinedRecord, copies, completion)` (budgeted, multi-tick). Completion:
    1. `interiors.destroyCell(target)` (the target's **old** cell).
    2. If `source != null`: `spectators.placed(combinedRecord)`; `repository.remove(source.id())`;
       `previews.remove(source.id())`; `interiors.destroy(source)`.
    3. `releaseCombination(target.id(), sourceId)`.
    4. `previews.refresh(combinedRecord)`.
12. If `returnPortalSide` → `dropItemNaturally(clicked block center (+.5,+.5,+.5), items.createPortalSide())`.
13. Send `§aJar attached. Its interior is being prepared in the background.`

Steps 12-13 run immediately (same tick as step 11's scheduling), not on completion.

### `reserveCombination` / `releaseCombination` — `JarListener.java:854-869`

- Reserve: returns `false` if `first` (or non-null `second`) is already in `combinationsInProgress`;
  otherwise adds them and returns `true`.
- Release: removes `first`; if `second != null`, removes it and, if a record for `second` still
  exists and is not placed, calls `checkDeletedNextTick(second)` (A.33).

While reserved: placing the jar item is refused (A.3 step 6), breaking and clicking the jar give the
"not ready" message (A.4 step 3, A.6 step 5, A.7 step 4).

## A.32 Detaching a part — `detachPart` / `applyDetachment`

### `detachPart(player, oldJar, clicked)` — `JarListener.java:790-809`

Called from the deferred task of A.4 (the clicked glass block has already been removed by vanilla).

1. `cell = clicked − oldJar origin`.
2. `!reserveCombination(oldJar.id(), null)` → send `§cThat jar is already being changed.`, return.
3. Asynchronously: `plan = CombinationPlanner.detach(oldJar, cellX, cellY, cellZ)`
   (`CombinationPlanner.java:61-101`): finds the `JarPart` containing the cell; returns `null` if
   none or the jar has ≤ 1 part; `remaining` = other parts normalized with `shift` = their min
   corner; `detached` = a fresh cuboid of the part's size; the portal follows whichever side contains
   the door cell (re-expressed in that side's new local coordinates), the other side gets no portal.
   On `RuntimeException`: log warning `Could not calculate jar detachment: <message>`, `plan = null`.
4. Server thread: `applyDetachment(player, oldJar, clicked, plan)`.

### `applyDetachment(...)` — `JarListener.java:811-852`

1. If `plan == null` or `oldJar` no longer equals the current record → `releaseCombination(oldJar.id(),
   null)`, return **silently** (the vanilla-broken glass block is not restored).
2. `remainingRecord = repository.replaceInNewCell(oldJar, oldJar.world(), oldJar origin + shift,
   plan.remainingPortal(), remainingPortalX/Y/Z, plan.remaining(), placed = true)` — keeps the old
   id, new interior cell.
3. `detachedRecord = repository.createCarried(oldJar.owner(), oldJar.world(), oldJar origin +
   detachedPart origin, plan.detachedPortal(), detachedPortalX/Y/Z, oldJar.scale(), plan.detached())`
   — new random id, new interior cell, `placed = false`, owner copied from the old jar, last-known
   location = where the part stood.
4. For every detached cell: world block at `oldJar origin + cell` → `AIR` (physics off) and
   `previews.transportBlock`.
5. `previews.remove(oldJar.id())`.
6. Two async copies share a countdown (`pendingCopies = 2`); when **both** finish:
   `interiors.destroyCell(oldJar)` (old cell), `releaseCombination(oldJar.id(), null)`,
   `previews.refresh(remainingRecord)`, `previews.seal(detachedRecord)`.
   - `copyRegionsAsync(detachedRecord, [InteriorCopy(oldJar, −detachedPart.x, −detachedPart.y,
     −detachedPart.z, plan.detachedCells())], copied)`
   - `copyRegionsAsync(remainingRecord, [InteriorCopy(oldJar, −shiftX, −shiftY, −shiftZ,
     plan.remainingCells())], copied)`
7. `dropItemNaturally(clicked.getLocation(), items.create(detachedRecord.id(),
   detachedRecord.assembly(), detachedRecord.scale()))` — no occupant names, no custom name.
8. Send `§aJar part detached. Its interior is being prepared in the background.`

`JarAssembly` does not validate connectivity, so detaching a middle part can leave the remaining jar
as one record with disconnected glass groups.

## A.33 `checkDeletedNextTick(id)` / `itemExists(id)` — `JarListener.java:552-584`

Only caller: `releaseCombination` when `second != null` and that record exists and is not placed —
i.e. after a combination attempt that reserved a source jar and then **failed** (in the success path
the source record is removed before release).

`checkDeletedNextTick`: next tick, if the id is not reserved again, and the record exists, is not
placed, and `!itemExists(id)` → `deleteJar(id)`.

`itemExists(id)` returns true at the first hit, searching in this order:

1. For each online player: main inventory `getContents()`; ender chest contents; item on cursor;
   contents of the top inventory of the open view.
2. For each loaded world: every entity — `Item` entity whose stack has that id, or any
   `InventoryHolder` entity whose inventory contains it; then every block entity of every loaded
   chunk that is an `InventoryHolder` whose inventory contains it.

Not searched: offline players, unloaded chunks, nested containers (shulker-box items, bundles), item
frames, mob equipment.

## A.34 `deleteJar(id)` — `JarListener.java:586-594`

1. Record lookup; absent → return.
2. `spectators.deleted(jar)` (C.11).
3. `repository.remove(id)`.
4. `previews.remove(id)`.
5. `interiors.destroy(jar)` (evicts occupants to the door-front position or first world's spawn, then
   wipes the cell; `InteriorService.java:328-343`).
6. Log (info): `Deleted jar world <id>.`

## A.35 Explosions and pistons

- `onExplosion` (`BlockExplodeEvent`, HIGHEST, ic, `:540-541`) and `onEntityExplosion`
  (`EntityExplodeEvent`, HIGHEST, ic, `:543-544`): remove from `event.blockList()` every block for
  which `repository.at(block)` is present. The explosion itself is not cancelled.
- `onPistonExtend` (`:546-547`) and `onPistonRetract` (`:549-550`), both HIGHEST, ic: cancel the
  event if any block in `event.getBlocks()` is a placed jar block.

## A.36 Verbatim message catalogue (JarListener)

| Message | Line |
|---|---|
| `§cThis jar has invalid assembly data.` | 105 |
| `§cThat jar is still being changed.` | 113 |
| `§cThere is not enough empty space for this <W>x<H>x<D> jar assembly.` | 128-129 |
| `§aJar placed. Right-click the side facing you to enter.` | 150 |
| `§cThe glass boundary of a jar cannot be broken.` | 160 |
| `§cThat jar world is not ready yet. Please wait.` | 167, 173, 210, 234, 250 |
| `§cYou do not have permission to enter jars.` | 246 |
| `§cThe jar door is clogged.` | 254 |
| `§cSpectator mode is not available right now.` | 265 |
| `§cThe jar door is clogged. You cannot leave.` | 270 |
| `§cYou cannot teleport from one jar into another.` | 348 |
| `§cYou cannot teleport out of a jar.` | 353 |
| `§cYou cannot teleport into a jar from outside.` | 360 |
| `§eThat destination is inside a jar. You were brought to the jar itself.` | 366 |
| `§aRespawn point set for this jar.` | 436 |
| `§cYou do not have permission to spectate jars.` | 489 |
| `§cThat miniature world is not ready to spectate.` | 497 |
| `§aPortal side removed.` | 603 |
| `§cThis jar already has a portal side. Remove it first.` | 608 |
| `§cA portal side can only be installed on an exposed face.` | 614 |
| `§aPortal side installed.` | 621 |
| `§cThe target jar world is not ready yet. Please wait.` | 635 |
| `§cThat side is already joined to this jar.` | 643 |
| `§cRemove the portal side before attaching a jar there.` | 649 |
| `§cThat jar cannot be attached.` | 656 |
| `§cJars created with different interior scales cannot be attached.` | 662 |
| `§cThe held jar world is not ready yet. Please wait before combining it.` | 666 |
| `§cOne of those jars is already being changed.` | 670 |
| `§cThe held jar does not fit on that side or exceeds the size limit.` | 711 |
| `§aJar attached. Its interior is being prepared in the background.` | 774 |
| `§cThat jar is already being changed.` | 794 |
| `§aJar part detached. Its interior is being prepared in the background.` | 851 |

Console log lines: `Deleted jar world <id>.` (info, 593); `Could not calculate jar attachment:
<msg>` (warning, 686); `Could not calculate jar detachment: <msg>` (warning, 802).

---

# Part B — PortalTransferService

## B.1 Constants — `PortalTransferService.java:30-31` and inline

| Constant | Value | Meaning |
|---|---|---|
| `APPROACH_EPSILON` | `0.002` | Minimum per-tick progress or velocity component toward the portal |
| `TRANSFER_COOLDOWN_TICKS` | `5` | Cooldown after a successful transfer |
| Task delay / period | `1` / `1` tick | `:55` |
| Approach window near side | `−0.1` | Entity may be up to 0.1 past the plane (`:196`, `:216`) |
| Approach window far side | `max(0.85, width/2 + 0.45)` | `:195`, `:215` |
| Exterior scan half-extents | `width/2 + 1.5`, `height/2 + 1.75`, `depth/2 + 1.5` (in jar blocks) | `:117-118`, `:150-152` |
| Interior scan expansion | `0.75` on every side of the thin door box | `:129`, `:162` |
| Interior door box thickness | `0.01` | `:255-262` |
| Inside arrival depth | `entity.width/2 + 0.25` from the inner wall face; `0.35` when no entity | `:340` |
| Inside arrival height | door tile floor `+1.05` (living) / `+1.4` (non-living or no entity) | `:348-349` |
| Outside arrival distance | `0.5 + entity.width/2 + 0.2` from the door block center | `:357` |
| Outside arrival height | door block Y `+0.05` (living) / `+0.5` (non-living) | `:359` |
| Carried-jar exit lift | `+0.2` Y above the carrier location | `:331` |
| Cursor-insert velocity | `0.18` inward, `0.05` up | `:92`, `:454-456` |
| Container top offset | `(+0.5, +1, +0.5)` from the container block | `:408`, `:423`, `:428` |

There is **no scale factor** applied to positions or velocities. Transfers always arrive at a fixed
point laterally centered on the door; where the entity crossed the opening is not preserved.

## B.2 `start()` / `stop()` — `:53-64`

- `start()`: cancel any existing task; schedule `tickItems` as a repeating server-thread task with
  delay 1, period 1.
- `stop()`: cancel the task, null it, clear `previousItemLocations`, `previousLivingLocations`,
  `cooldowns`. (`tick` is not reset.)

## B.3 `move(LivingEntity entity, Location from, Location to)` — `:66-83`

Callers: `JarListener.onMove` for players on every move event (A.11), and the per-tick living scans (B.5).

1. If `onCooldown(entity)` → return.
2. If `to.getWorld() == interiors.world()`:
   1. `jar = containingJar(from, to)` (`:179-184`): first portal-bearing record for which
      `interiors.contains(jar, to)` **or** `interiors.contains(jar, from)`.
   2. If `jar != null && approachesInteriorDoor(entity, jar, from, to)` → `transferOutside(entity, jar)`.
   3. Return (the exterior branch is never evaluated for an entity standing in the interior world).
3. Else: `world = to.getWorld()`; `null` → return. For each record in `repository.withPortals()`:
   skip unless `jar.placed()` and `jar.world()` equals the world name; if
   `approachesExteriorDoor(entity, jar, from, to)` → `transferInside(entity, jar)` and return (first match wins).

No permission check, no clog check, and no session bookkeeping happen here; session sync follows from
the resulting `PlayerTeleportEvent` (A.14).

## B.4 `insertFromCursor(ItemStack cursor, JarRecord jar)` → boolean — `:85-95`

Caller: A.26 step 4.

1. Return `false` if `cursor` is null or air, `jar` is null, `jar.placed()`, or `!jar.hasPortal()`.
2. Return `false` if the cursor item is the same jar (`jar.id().equals(items.id(cursor))`).
3. Return `false` if `!interiors.ensureBuilt(jar)`.
4. `remainder = insertIntoAttachedHoppers(jar, cursor)` (B.9).
5. If `remainder != null`: spawn it with `interiors.world().dropItem(insideDestination(jar, null),
   remainder)` and set velocity `inwardVelocity(jar.door(), 0.18)` =
   `(−door.modX·0.18, 0.05, −door.modZ·0.18)`.
6. Return `true` (the caller cancels the click and clears the cursor).

The whole cursor stack is transferred regardless of click type.

## B.5 The tick task `tickItems()` — `:97-112`

Every server tick:

1. `tick++`.
2. Fresh sets `seen` (items) and `seenLiving`.
3. For each record in `repository.withPortals()`:
   - if `jar.placed()`: `scanExteriorItems(jar, seen)`, then `scanExteriorLiving(jar, seenLiving)`;
   - always: `scanInteriorItems(jar, seen)`, then `scanInteriorLiving(jar, seenLiving)`.
4. `previousItemLocations.keySet().retainAll(seen)`; `previousLivingLocations.keySet().retainAll(seenLiving)`.
5. Remove cooldown entries whose value `<= tick`.

### Scans

- `scanExteriorItems` (`:147-159`): `center = jar.outsideCenter()`; `null` (world unloaded) → return.
  Box = `BoundingBox.of(center, width/2.0 + 1.5, height/2.0 + 1.75, depth/2.0 + 1.5)`. For each `Item`
  entity in the box: `to = item.getLocation()`, `from = previousLocation(item, to, seen)`; if
  `!onCooldown(item) && approachesExteriorDoor(item, jar, from, to)` → `transferInside(item, jar)`.
- `scanExteriorLiving` (`:114-126`): same box; for each `LivingEntity` (players included):
  `from = previousLivingLocation(...)`; `move(entity, from, to)` (B.3 — which re-derives the jar itself).
- `scanInteriorItems` (`:161-169`): box = `interiorDoorBounds(jar).expand(0.75)` in the interior world.
  For each `Item`: if `!onCooldown && approachesInteriorDoor(item, jar, from, to)` →
  `transferOutside(item, jar)`.
- `scanInteriorLiving` (`:128-137`): same box; each `LivingEntity` → `move(entity, from, to)`.

`getNearbyEntities` only sees entities in loaded chunks; the service does not load chunks.

### `previousLocation` / `previousLivingLocation` — `:171-177`, `:139-145`

1. Add the entity UUID to the `seen` set.
2. `previous = map.put(uuid, current.clone())` (the position is recorded even while on cooldown).
3. If `previous != null` and it is in the same world as `current` → return `previous`.
4. Else return `current − entity.getVelocity()` (synthetic previous position for first sighting).

### `interiorDoorBounds(jar)` — `:248-265`

With `min = cell.min + (doorX, doorY, doorZ)·scale` and `size = scale`:

| Door | Box (min corner → max corner) |
|---|---|
| NORTH | `(minX+1, minY+1, minZ+1)` → `(minX+size−1, minY+size−1, minZ+1.01)` |
| SOUTH | `(minX+1, minY+1, minZ+size−1)` → `(minX+size−1, minY+size−1, minZ+size−0.99)` |
| WEST | `(minX+1, minY+1, minZ+1)` → `(minX+1.01, minY+size−1, minZ+size−1)` |
| EAST | `(minX+size−1, minY+1, minZ+1)` → `(minX+size−0.99, minY+size−1, minZ+size−1)` |

Any other door value throws `IllegalStateException("Jar door must be horizontal")`.

## B.6 Approach tests

Static helpers (`:441-460`, covered by `PortalTransferServiceTest`):

- `outwardDistance(loc, planeX, planeZ, door) = (loc.x − planeX)·door.modX + (loc.z − planeZ)·door.modZ`
  — signed distance from the plane along the door's outward normal.
- `outwardProgress(from, to, door) = (to.x − from.x)·door.modX + (to.z − from.z)·door.modZ`.
- `outwardVelocity(entity, door) = vel.x·door.modX + vel.z·door.modZ`.
- `overlaps(aMin, aMax, bMin, bMax) = aMax > bMin && aMin < bMax` (strict; touching intervals do not overlap).

Tests assert: distance is `1.0` one block outside the plane for each of the four faces; progress is
`−1.0` moving toward a NORTH door from outside and `+1.0` moving away; `overlaps(0,1,.5,1.5)` true,
`overlaps(0,1,1,2)` false, `overlaps(0,1,2,3)` false (`PortalTransferServiceTest.java:12-30`).

### `approachesExteriorDoor(entity, jar, from, to)` — `:186-200`

1. `!jar.hasPortal()` → false.
2. Door block `D = jar origin + door cell` (integers).
3. Plane on the door block's outer face: `planeX = D.x + (EAST ? 1.0 : WEST ? 0.0 : 0.5)`,
   `planeZ = D.z + (SOUTH ? 1.0 : NORTH ? 0.0 : 0.5)`.
4. `distance = outwardDistance(to, planeX, planeZ, door)` (how far outside the face the entity is).
5. `maximum = max(0.85, entity.getWidth()/2.0 + 0.45)`.
6. False if `distance < −0.1` or `distance > maximum` or `!overlapsExteriorOpening(...)`.
7. True iff `outwardProgress(from, to, door) < −0.002` **or** `outwardVelocity(entity, door) < −0.002`
   (moving inward by position delta or by velocity).

`overlapsExteriorOpening` (`:221-231`), `hw = width/2`: lateral — for N/S doors
`overlaps(x−hw, x+hw, D.x, D.x+1)`, for E/W doors `overlaps(z−hw, z+hw, D.z, D.z+1)`; AND vertical
`overlaps(y, y+height, D.y, D.y+1)`. The opening is the full 1×1 face of the door block.

### `approachesInteriorDoor(entity, jar, from, to)` — `:202-219`

1. `!jar.hasPortal()` → false. `to` not in the interior world → false.
2. `!overlapsInteriorOpening(entity, jar, cell, to)` → false.
3. `tileX = cell.minX + doorX·scale`, `tileZ = cell.minZ + doorZ·scale`.
4. Plane on the inner face of the boundary wall: `planeX = WEST ? tileX + 1.0 : EAST ? tileX + scale −
   1.0 : to.x`; `planeZ = NORTH ? tileZ + 1.0 : SOUTH ? tileZ + scale − 1.0 : to.z` (the non-normal
   axis contributes zero).
5. `distance = −outwardDistance(to, planeX, planeZ, door)` (how far inside the wall face the entity is).
6. False if `distance < −0.1` or `distance > max(0.85, width/2 + 0.45)`.
7. True iff `outwardProgress(from, to, door) > 0.002` **or** `outwardVelocity(entity, door) > 0.002`.

`overlapsInteriorOpening` (`:233-246`), `min = cell.min + door cell·scale`: lateral — N/S doors
`overlaps(x−hw, x+hw, min.x+1, min.x+scale−1)`, E/W doors the same on Z; AND vertical
`overlaps(y, y+height, min.y+1, min.y+scale−1)`. The opening is the door cell's entire inner wall
face minus the 1-block shell.

## B.7 `transferInside(entity, jar)` — `:267-282`

1. `!interiors.ensureBuilt(jar)` → return silently.
2. If the entity is an `Item`:
   1. `remainder = insertIntoAttachedHoppers(jar, item.getItemStack())` (B.9).
   2. `null` (hoppers took everything) → `item.remove()`, drop its `previousItemLocations` entry, return.
   3. Else `item.setItemStack(remainder)` and continue with the reduced stack.
3. `velocity = entity.getVelocity().clone()`.
4. `teleport(entity, insideDestination(jar, entity))`; on `false` return.
5. `markTransferred(entity)`.
6. `entity.setVelocity(velocity)` — velocity is preserved unscaled; yaw/pitch are carried in the destination.

`teleport` (`:284-287`): players go through `policy.teleport(player, destination)` (marks the
teleport as plugin-issued so A.13 lets it through); all other entities use plain `entity.teleport`.

### `insideDestination(jar, entity)` — `:336-353`

- `x = cell.minX + doorX·scale + scale/2.0`; `z = cell.minZ + doorZ·scale + scale/2.0` (cell center).
- `offset = entity == null ? 0.35 : entity.getWidth()/2.0 + 0.25`.
- Override the normal axis:
  - NORTH: `z = cell.minZ + doorZ·scale + 1.0 + offset`
  - SOUTH: `z = cell.minZ + (doorZ+1)·scale − 1.0 − offset`
  - WEST: `x = cell.minX + doorX·scale + 1.0 + offset`
  - EAST: `x = cell.minX + (doorX+1)·scale − 1.0 − offset`
  - other → `IllegalStateException("Jar door must be horizontal")`
- `y = cell.minY + doorY·scale + (entity is LivingEntity ? 1.05 : 1.4)`.
- World = interior world; yaw/pitch = the entity's current yaw/pitch, or 0/0 when `entity == null`.

## B.8 `transferOutside(entity, jar)` — `:307-316`

1. If `!jar.placed()` → `transferFromCarriedJar(entity, jar)` (below), return.
2. `velocity` clone; `teleport(entity, outsideDestination(jar, entity))`; on `false` return.
3. `markTransferred(entity)`; `entity.setVelocity(velocity)`.

### `outsideDestination(jar, entity)` — `:355-365`

- `offset = 0.5 + entity.getWidth()/2.0 + 0.2`.
- `doorBlock = jar.doorBlockLocation()`.
- `x = doorBlock.x + 0.5 + door.modX·offset`; `z = doorBlock.z + 0.5 + door.modZ·offset`.
- `y = doorBlock.y + (LivingEntity ? 0.05 : 0.5)`.
- World = `entityWorld(jar)` = `jar.outsideLocation().getWorld()`; throws
  `IllegalStateException("The jar's outside world is not loaded")` when unloaded (`:367-371`).
- Yaw/pitch preserved.

### `transferFromCarriedJar(entity, jar)` — `:318-334`

1. `carrier = findCarrier(jar.id())` (B.12); `outside = carrier == null ? fallbackOutside(jar) :
   carrier.location()`.
2. If the entity is an `Item`:
   1. `payload = stack.clone()`.
   2. `overflow = (carrier == null || carrier.inventory() == null) ? {0: payload} :
      carrier.inventory().addItem(payload)`.
   3. Every overflow stack is dropped with `outside.getWorld().dropItem(outside, remainder)`.
   4. `item.remove()`; forget its previous location; return. (No cooldown — the entity is gone.)
3. Otherwise (any living entity, players included): `velocity` clone;
   `teleport(entity, outside + (0, 0.2, 0))`; on success `markTransferred` and re-apply velocity.

So an item leaving a carried jar lands **in the inventory that holds the jar** (player inventory,
ender chest, open container, container block, container entity), spilling at the carrier location
only on overflow; with a dropped-item carrier it is dropped at that item's location.

## B.9 Hopper delivery rule — `insertIntoAttachedHoppers(jar, payload)` — `:289-305`

Returns the part that did not fit, or `null` when everything was accepted.

1. `remainder = payload.clone()`.
2. Iterate positions from `PortalAttachmentGeometry.touchingInteriorFace(jar.assembly(), doorCell,
   cell.minX, cell.minY, cell.minZ, jar.scale(), jar.door())` (`PortalAttachmentGeometry.java:20-50`):
   - empty when `scale <= 2`;
   - for each assembly cell (assembly insertion order) that lies in the **same wall plane as the door
     cell** (same cell Z for N/S doors, same cell X for E/W doors) and has no assembly neighbor on the
     door's outward side;
   - the single block layer directly behind that wall: local depth `1` for NORTH/WEST doors,
     `scale − 2` for SOUTH/EAST doors;
   - `vertical` 0..scale−1 (outer loop), `lateral` 0..scale−1 (inner loop), skipping positions that
     are themselves boundary blocks.
3. For each position: if the interior-world block state is not a `Hopper` → continue. Otherwise
   `overflow = hopper.getInventory().addItem(remainder)`; if empty → return `null`; else
   `remainder = first overflow value` and continue to the next hopper.
4. Return `remainder`.

Any hopper block touching the inside of the portal wall qualifies, regardless of its facing, lock
state, or which cell of the wall plane it is in. Used by both thrown items (B.7) and cursor insertion (B.4).

## B.10 Cooldowns — `:432-439`

- `onCooldown(entity) = cooldowns.getOrDefault(entity, 0) > tick`.
- `markTransferred(entity)`: `cooldowns.put(entity, tick + 5)` and
  `previousItemLocations.remove(entity.getUniqueId())` (only the item map; the living map is not touched).
- Keyed by **entity object identity** (`IdentityHashMap`), not UUID.
- A transfer at service tick `T` blocks further transfers through tick `T+4`; eligible again at `T+5`.
  Entries are purged at the end of each task run when `value <= tick`.
- Applies to players, mobs, and item entities; in both directions; shared across all jars.

## B.11 Who can go where (summary of B.3-B.8)

| Mover | Outside → inside | Inside → outside (placed jar) | Inside → outside (carried jar) |
|---|---|---|---|
| Player | Walk into the exterior portal face (move event or tick scan) or right-click it (A.7) | Walk into the interior door wall, or right-click it (A.7) | Walk into the wall → teleported to the carrier location +0.2 Y. Right-click → follow-carrier spectating (C.3) |
| Other living entity | Tick scan | Tick scan | Teleported to carrier location +0.2 Y |
| Item entity | Tick scan; hoppers first, rest dropped inside | Tick scan; arrives outside the door at +0.5 Y | Added to the carrying inventory; overflow dropped at carrier |
| Cursor item | — | — | Into a carried jar via inventory click (B.4) |
| Other entities (arrows, minecarts, boats, XP…) | Not transferred (only `Item` and `LivingEntity` are scanned) | Not transferred | Not transferred |

## B.12 `realWorldAnchor(jar)` and carrier resolution

### `realWorldAnchor(jar)` — `:378-386`

Callers: A.13 (teleport redirect) and `/jar admin exit` (`JarCommand.java:126-128`).

1. If `jar.placed()`:
   1. `origin = jar.outsideLocation()`.
   2. If non-null → return `origin + (width/2.0, height, depth/2.0)` — top-center of the assembly's
      bounding box, yaw/pitch 0.
   3. Else → `fallbackOutside(jar)`.
2. Else: `carrier = findCarrier(jar.id())`; return `carrier == null ? fallbackOutside(jar) :
   carrier.location().clone()`.

### `findCarrier(jarId)` → `Carrier(inventory, location)` or null — `:388-414`

First match wins, in this exact order:

1. For each online player (server iteration order):
   1. main inventory `getContents()` contains the jar → `Carrier(player inventory, player location)`;
   2. ender chest contains it → `Carrier(ender chest, player location)`;
   3. item on cursor is the jar → `Carrier(player inventory, player location)`;
   4. top inventory of the player's open view contains it →
      `Carrier(top inventory, inventoryLocation(top, player location))` where `inventoryLocation` =
      the inventory's block location `+ (0.5, 1, 0.5)`, or the player location if it has none (`:421-424`).
2. For each loaded world (server order):
   1. every entity: an `Item` entity holding the jar → `Carrier(null, item location)`; an
      `InventoryHolder` entity whose inventory contains it → `Carrier(that inventory, entity location)`;
   2. then every block entity of every loaded chunk that is an `InventoryHolder` containing it →
      `Carrier(that inventory, block location + (0.5, 1, 0.5))`.
3. `null`.

`contains(inventory, jarId)` (`:416-419`) is a flat scan of `getContents()`; nested containers are not opened.

### `fallbackOutside(jar)` — `:426-430`

`jar.outsideLocation()` (last placed origin) `+ (0.5, 1, 0.5)` when that world is loaded; otherwise the
first world's spawn location.

### Anchor per jar state

| Jar state | Anchor |
|---|---|
| Placed, world loaded | origin + (width/2, height, depth/2) |
| Placed, world unloaded | first world's spawn |
| In an online player's inventory / ender chest / cursor | that player's location |
| In a container a player has open | container block + (0.5, 1, 0.5), or the player's location for virtual inventories |
| Dropped item entity | the item entity's location |
| In a container entity (chest minecart, etc.) | that entity's location |
| In a container block in a loaded chunk | block + (0.5, 1, 0.5) |
| Not found (offline holder, unloaded chunk, nested container) | last placed origin + (0.5, 1, 0.5), else first world's spawn |

---

# Part C — SpectatorService

## C.1 Model

Two spectate kinds (`SpectatorRecovery.Kind`, `SpectatorRecovery.java:39`):

| Kind | Started by | What the player sees | How it ends |
|---|---|---|---|
| `FOLLOW_CARRIER` | Right-clicking the exit wall inside a **carried** jar (A.7 step 8.3) | Camera locked onto the player carrying the jar | Sneak, `/jar exit`, carrier drops/loses the jar or quits, jar placed/deleted, foreign spectator target |
| `INSPECT_JAR` | Shift-right-clicking a jar item in own inventory (A.26 step 3) | Free-flying spectator inside the jar's interior | Flying outside the assembly bounds, `/jar exit`, jar placed/deleted |

`StartResult` enum: `STARTED`, `NO_CARRIER`, `UNAVAILABLE` (`SpectatorService.java:25`).

### What is saved (the `SpectatorRecovery` record, `SpectatorRecovery.java:7-17`)

| Field | `FOLLOW_CARRIER` | `INSPECT_JAR` |
|---|---|---|
| `kind` | `FOLLOW_CARRIER` | `INSPECT_JAR` |
| `jarId` | the jar the player's body is in | the inspected jar |
| `carrierId` | the followed player | the player's own UUID |
| `gameMode` | game mode before spectating | game mode before spectating |
| `relativeX/Y/Z` | body position minus the jar's interior cell min corner | 0, 0, 0 |
| `yaw`, `pitch` | body yaw/pitch | body yaw/pitch |
| `fallbackWorld`, `fallbackX/Y/Z` | jar's last outside origin + (0.5, 1, 0.5), or first world's spawn | the body's real-world position |

Constructor validation throws `IllegalArgumentException("Invalid spectator recovery data")` when
`kind`, `gameMode` or `fallbackWorld` is null, `gameMode == SPECTATOR`, `jarId != null && carrierId ==
null`, or any number is non-finite.

Only game mode, position and view angles are saved and restored. Flight state, inventory, health,
potion effects, velocity etc. are not touched by the plugin.

### Visual stand-in

While spectating, a sleeping mannequin of the player is shown at the body position:
`previews.sleepInside(player, jar, location)` for `FOLLOW_CARRIER` (visible to that jar's interior
viewers) and `previews.sleepOutside(player, body)` for `INSPECT_JAR`. `previews.wake(playerId)`
removes it. (Details belong to the PreviewService spec.)

## C.2 Lifecycle and simple queries

- `start()` (`:54-58`): `load()` (C.12), cancel any task, schedule `tick()` with delay 1, period 1.
- `stop()` (`:60-66`): cancel the task, `save()`, clear `active` and `validationAfter`. `recoveries`
  stay in memory and on disk. **Spectators are not restored at shutdown**; they are restored the next
  time they are online with the service running.
- `hasRecovery(player)` (`:152-154`): a recovery entry exists.
- `shiftReturns(player)` (`:156-159`): recovery exists and its kind is `FOLLOW_CARRIER`.
- `allowsTarget(player, target)` (`:161-164`): true when there is no recovery, or the target's UUID
  equals `recovery.carrierId()`. **No caller exists in the code base.**
- `leaveOnForeignTarget(player)` (`:170-176`): if the player has a `FOLLOW_CARRIER` recovery, schedule
  `restore(player, recovery)` next tick (if online). **No caller exists in the code base.** (The tick
  loop performs the equivalent check; C.5.)
- `restore(player)` (`:178-182`): `false` if no recovery, else `restore(player, recovery)` (C.13).
  Called by sneak (A.10), `/jar exit` and `/jar admin exit` (`JarCommand.java:61-63`, `:118-120`).

## C.3 `tryStart(player, jar)` — follow the carrier — `:68-112`

1. Return `UNAVAILABLE` if `jar == null`, `jar.placed()`, the player is already in `SPECTATOR`, or a
   recovery already exists for the player.
2. `carrier = findCarrier(jar.id(), player UUID)` (`:356-360`): among online players **other than the
   spectator** whose main inventory `getContents()` contains the jar (`contains`, `:362-367`; ender
   chest and cursor do not count), the one with the lexicographically smallest UUID string.
   `null` → return `NO_CARRIER` (the listener then falls through to a normal exit attempt).
3. `location = player.getLocation()`; `cell = interiors.cell(jar)`; `fallback = fallback(jar)`
   (`:369-373`: last outside origin + (0.5, 1, 0.5), or first world's spawn).
4. Build the recovery (table in C.1). `IllegalArgumentException` → return `UNAVAILABLE`.
5. `recoveries.put`; `save()`. If the save fails: remove the entry, send
   `§cYour spectator return point could not be saved.`, return `UNAVAILABLE`. (The return point is
   persisted **before** any state change.)
6. `active.add(player)`.
7. `previews.sleepInside(player, jar, location)`.
8. `player.setGameMode(SPECTATOR)`.
9. `policy.teleport(player, carrier.getLocation())`; on failure → `restore(player)` and return `UNAVAILABLE`.
10. Schedule next tick: if the player is still `active` and online, and the carrier is online, and
    `target(player, carrier)` succeeds → `lockCamera(player, carrier)`. (Latching in the same tick
    as the game-mode change is dropped by the client; `:101-109`.)
11. Send `§aYou are now inside the player carrying this jar. Sneak to return.`
12. Return `STARTED`.

## C.4 `inspect(player, jar)` — inspect own jar item — `:114-150`

1. Return `UNAVAILABLE` under the same four conditions as C.3 step 1.
2. If the player's own main inventory does not contain the jar → `NO_CARRIER`.
3. `!interiors.ensureBuilt(jar)` → `UNAVAILABLE`.
4. `body = player.getLocation()`; build the recovery (C.1). `IllegalArgumentException` → `UNAVAILABLE`.
5. `recoveries.put`; `save()`; on failure remove, send
   `§cYour spectator return point could not be saved.`, return `UNAVAILABLE`.
6. `active.add(playerId)`; `validationAfter.put(playerId, tick + 3)`.
7. `previews.sleepOutside(player, body)`.
8. `player.setGameMode(SPECTATOR)`.
9. `entry = interiors.entryLocation(jar, player)` (2 blocks inside the door, 1.1 above the door
   cell floor; or the center of the first cell when the jar has no portal;
   `InteriorService.java:239-264`). If `!interiors.containsAssemblyBounds(jar, entry)` or
   `!policy.teleport(player, entry)` → `restore(player)`, return `UNAVAILABLE`.
10. `player.setSpectatorTarget(null)`.
11. Send `§aYou are spectating the miniature world. Fly outside its boundary to return.`
12. Return `STARTED`.

No portal is required to inspect.

## C.5 `tick()` — every server tick — `:254-292`

`tick++`. For each entry of a snapshot copy of `recoveries`:

1. Player not online → skip (entry kept for their next join).
2. Player not in `active` (entry loaded from disk, or the player re-joined) → `restore(player,
   recovery)`; continue. Retried every tick until it succeeds.
3. `jar` = repository record for `recovery.jarId()` (null id → null). If `jar == null` or
   `jar.placed()` → `restore`; continue.
4. `INSPECT_JAR` and `tick < validationAfter[player]` (the first 2 ticks after starting): force
   `SPECTATOR` if the game mode differs; continue (no bounds check yet, to let the teleport settle).
5. `INSPECT_JAR` otherwise: if `!interiors.containsAssemblyBounds(jar, player.getLocation())`
   (continuous-coordinate bounding box of the whole assembly, `InteriorService.java:446-459`) →
   `restore`. Continue. (Game mode is not re-forced after the grace window, and holding the jar is
   not re-checked.)
6. `FOLLOW_CARRIER`: `carrier = Bukkit.getPlayer(recovery.carrierId())`. If null, offline, or the
   carrier's main inventory no longer contains the jar → `restore`; continue.
7. Force `SPECTATOR` if the game mode differs.
8. `current = player.getSpectatorTarget()`. If non-null and not the carrier → `restore`; continue.
9. If `current == null` → `target(player, carrier)`.
10. `lockCamera(player, carrier)` — every tick.

### `target(spectator, carrier)` — `:334-344`

Returns `false` if they are the same player or the spectator is not in `SPECTATOR`. Otherwise runs
`spectator.setSpectatorTarget(carrier)` inside `policy.permitted(spectator, …)` (the API call fires a
teleport event that must pass A.13) and returns `true`. On `IllegalStateException`: log warning
`Could not set spectator target for <name>: <message>`, return `false`.

### `lockCamera(spectator, carrier)` — `:351-354`

No-op unless the spectator is in `SPECTATOR` and is not the carrier. Calls
`runtime.setCamera(spectator, carrier)`, which sends a raw clientbound **set-camera** packet for the
carrier entity to the spectator (`NmsCamera.java:13-16`). Re-sent every tick because the vanilla
client detaches its camera on movement input without telling the server.

## C.6 `onJoin(player)` — `:184-190`

Called from A.9 when a recovery exists.

1. `active.remove(playerId)`.
2. Next tick: if online → `restore(player)`.

(The tick loop's step 2 also retries each tick if this first attempt fails.)

## C.7 `onQuit(player)` — `:192-203`

1. `active.remove(playerId)`; `validationAfter.remove(playerId)`. The quitting player's own recovery
   **stays** (in memory and on disk) and is applied when they next join.
2. For every other `active` spectator whose `recovery.carrierId()` is the quitting player: if that
   spectator is online → `restore(spectator, recovery)` immediately.
3. `save()`.

## C.8 `carrierDropped(carrier, jarId)` — `:205-214`

For every `active` spectator whose recovery has `jarId` equal and `carrierId == carrier` → `restore`
(if online). Triggered by A.27 (Q-drop). Other ways of losing the jar are caught by C.5 step 6 on the
next tick.

## C.9 `placed(jar)` — `:216-221`

For every recovery whose `jarId` is this jar (`forJar`, `:375-379`): if the player is online →
`restore(player, recovery)`. Called when a jar finishes being placed (A.3 step 14) and when a
combination completes (A.31 step 11.2).

## C.10 `prepareAttachment(source, target, offsetX, offsetY, offsetZ)` — `:223-239`

Called in A.31 step 7, before the source jar's record disappears. Offsets are in assembly cells.

1. `fallback = fallback(target)`.
2. For every recovery pointing at `source.id()`:
   1. `remapped = recovery.remap(target.id(), offsets, source.scale(), fallback world/x/y/z)`
      (`SpectatorRecovery.java:19-29`): `jarId` becomes the target's id; for `FOLLOW_CARRIER` the
      relative position gains `offset × scale` per axis and the fallback is replaced with the target's;
      for `INSPECT_JAR` relative position and fallback are unchanged.
   2. Store it.
   3. If `FOLLOW_CARRIER`: `previews.moveSleeper(playerId, source, target, Location(interior world,
      targetCell.min + remapped.relative, yaw = remapped.yaw, pitch = 90))`.
3. `save()`.

## C.11 `deleted(jar)` — `:241-252`

Called from `deleteJar` (A.34) before the record is removed.

1. `fallback = fallback(jar)`.
2. For every recovery pointing at this jar:
   1. `updated = recovery.fallback(...)` (`SpectatorRecovery.java:31-37`): `jarId = null`,
      `carrierId = null`, relative = 0; fallback replaced only for `FOLLOW_CARRIER`.
   2. Store it; `previews.wake(playerId)`.
   3. If online → `restore(player, updated)`.
3. `save()`.

## C.12 Persistence — `spectators.yml`

File: `<data folder>/spectators.yml`. Written **synchronously on the server thread** by `save()`
(`:412-438`) from: successful start (before any state change), every successful restore, `onQuit`,
`prepareAttachment`, `deleted`, `stop()`. Returns `false` and logs severe
`Could not save spectators.yml: <message>` on `IOException`.

Layout (one section per player UUID):

```yaml
players:
  <player-uuid>:
    kind: FOLLOW_CARRIER | INSPECT_JAR
    jar: <uuid>            # omitted when null
    carrier: <uuid>        # omitted when null
    game-mode: SURVIVAL | CREATIVE | ADVENTURE
    relative: { x: <double>, y: <double>, z: <double> }
    yaw: <float>
    pitch: <float>
    fallback: { world: <name>, x: <double>, y: <double>, z: <double> }
```

`load()` (`:381-410`): clears `recoveries` and `active`; reads each key under `players`. Defaults:
`kind` → `FOLLOW_CARRIER`, `game-mode` → `SURVIVAL`, `fallback.world` → the first world's name,
missing numbers → 0, missing `jar`/`carrier` → null. Any `RuntimeException` for an entry (bad UUID,
bad enum, constructor validation) logs warning `Skipping invalid spectator recovery <key>: <message>`
and skips it.

Crash/restart recovery: because the file is saved before the player is switched to spectator, after
any restart the entry exists while the player is not in `active`; C.5 step 2 restores them as soon as
they are online.

## C.13 `restore(player, recovery)` → boolean — `:294-332`

1. `jar` = repository record for `recovery.jarId()` or null.
2. Destination:
   - `jar != null` and kind `FOLLOW_CARRIER`: if `!interiors.ensureBuilt(jar)` → return `false`
     (retried by the tick loop). Destination = `Location(interior world, cell.min + relative, yaw,
     pitch)`; if `!interiors.contains(jar, destination)` → `interiors.entryLocation(jar, player)`.
   - Otherwise (`INSPECT_JAR`, or the jar is gone): `world = Bukkit.getWorld(fallbackWorld)`;
     destination = first world's spawn if that world is not loaded, else
     `Location(world, fallbackX/Y/Z, yaw, pitch)`.
3. If the player is in `SPECTATOR` → `player.setSpectatorTarget(null)`.
4. `policy.teleport(player, destination)`. On failure: if the player is `active` and the carrier is
   online → re-`target(player, carrier)`; return `false` (nothing else changes; the entry stays).
5. `player.setGameMode(recovery.gameMode())`.
6. `previews.wake(playerId)`.
7. Remove the player from `active`, `validationAfter`, `recoveries`; `save()`.
8. `interiors.syncSession(player, player.getLocation(), repository)`.
9. Message:
   - jar gone and kind `FOLLOW_CARRIER` → `§cThat jar no longer exists. You were moved to a safe location.`
   - kind `FOLLOW_CARRIER` → `§aYou returned inside the jar.`
   - otherwise → `§aYou returned to your body.`
10. Return `true`.

## C.14 Verbatim message catalogue (SpectatorService)

| Message | Line |
|---|---|
| `§cYour spectator return point could not be saved.` | 90, 133 |
| `§aYou are now inside the player carrying this jar. Sneak to return.` | 110 |
| `§aYou are spectating the miniature world. Fly outside its boundary to return.` | 148 |
| `§cThat jar no longer exists. You were moved to a safe location.` | 327 |
| `§aYou returned inside the jar.` | 329 |
| `§aYou returned to your body.` | 330 |

Console: `Could not set spectator target for <name>: <msg>` (warning, 340-341);
`Skipping invalid spectator recovery <key>: <msg>` (warning, 406-407);
`Could not save spectators.yml: <msg>` (severe, 435).

---

# Part D — Subtle behaviors / easy-to-miss details

## Ordering constraints

1. `onBreak` decides at LOWEST but acts one tick later, re-checking `event.isCancelled()` so that
   protection plugins cancelling at later priorities are honored. `setDropItems(false)` is applied
   immediately regardless (`JarListener.java:176-178`).
2. The pickup task re-reads the record and requires it to still be placed and still occupy the broken
   block, so two breaks of the same jar in one tick yield one item (`JarListener.java:179-180`).
3. For `PlayerInteractEvent`, the sneak handler (LOWEST) cancels before the bed handler (LOW) and the
   main handler (HIGHEST, ic). Portal-side installation is tested before portal entry, so clicking the
   portal face with a portal-side item reports "already has a portal side" instead of entering.
4. Sneaking does not block entering: only an empty hand (remove portal) or a held jar (attach) are
   intercepted by the sneak handler.
5. The enter permission failure does not cancel the interact event (`JarListener.java:245-247`); the
   other enter failures do.
6. `onRespawnInsideJar` (HIGH) sets the respawn location before `onRespawn` (MONITOR) reads it.
   `deathJars` is consumed even when `isolation.respawns` is off.
7. Spectator state is persisted before the game mode or position changes, and removed only after a
   successful return teleport (`SpectatorService.java:87-92`, `:312-324`).
8. The camera lock for follow mode is applied one tick after the game-mode switch and then re-sent
   every tick (`SpectatorService.java:101-109`, `:290`).
9. `spectators.prepareAttachment` must run before the source record is removed, and the source item
   is taken from the hand before the multi-tick copy starts (`JarListener.java:754-756`).
10. On combination, the "attached" message and the returned portal-side drop happen immediately; the
    old cells are destroyed and the source record removed only when the copy completes.
11. `onQuit` reads the session id before `interiors.forget`, and calls `spectators.onQuit` before
    forgetting the session.
12. In the tick scan, exterior scans run before interior scans for each jar; an entity moved inside is
    already on cooldown when the interior scan runs in the same tick.

## Re-entrancy and guards

13. `TeleportPolicy` marks a player only for the duration of the synchronous teleport call; the
    boundary guard checks that marker. `setSpectatorTarget` is wrapped the same way because it fires a
    teleport event (`SpectatorService.java:337`).
14. `combinationsInProgress` covers the async planning phase and the whole interior copy; during it
    the jar cannot be placed, broken, clicked, or combined again. Independently,
    `interiors.isReady` blocks interaction while a cell is being built or copied.
15. Attach re-validates after the async hop with full record equality for both jars and
    `heldSnapshot.isSimilar(main hand)`; any difference aborts silently.
16. Players are processed by both `onMove` and the per-tick living scan; the 5-tick cooldown is what
    prevents a double transfer. `transfers.move` teleports from inside a MONITOR move handler.
17. Arrival points lie inside the opposite side's approach window (distance `width/2 + 0.2` outside,
    `width/2 + 0.25` inside, both below the `max(0.85, width/2 + 0.45)` limit). Bounce-back is
    prevented by the cooldown, by preserving velocity (which points away from the portal just used),
    and by the direction test.
18. The cooldown map is keyed by entity object identity and the velocity is re-applied to the same
    object after a cross-world teleport; the Java relies on the entity handle surviving that teleport.
19. `previousLivingLocations` is not cleared on transfer; the same-world check
    (`PortalTransferService.java:143`) discards a stale previous position after a cross-world move.

## Duplication and loss protections (and their gaps)

20. Jar items are `GLASS` with max stack size 1; crafting with a jar in the grid is blocked twice
    (prepare and commit); item entities never merge; jars cannot be the anvil's second input.
21. Placing an item whose id belongs to an already-placed jar creates a **new** blank jar with the
    same shape and scale instead of moving or duplicating the existing one (`JarListener.java:137-138`).
    The item keeps its old id (relevant when the item is not consumed, e.g. creative mode).
22. `canPlaceFootprint` refuses any footprint block claimed by a placed record, including the block
    just placed, which makes the stale-record sweep (`JarListener.java:133-136`) unreachable.
23. Cursor insertion refuses inserting a jar into itself by id; any other jar can be inserted into a
    jar (nested jars are possible). The cursor is cleared only when the service reports success.
24. Jar deletion is reachable only through `checkDeletedNextTick`, i.e. after a **failed** combination
    that had reserved a held (source) jar, when no loaded copy of its item can be found. One such
    failure cause is the player going offline during planning; their inventory is then not searched,
    so the jar world is deleted (`JarListener.java:700-704`, `:862-868`, `:552-558`).
25. Nothing deletes a jar whose item despawned, burned, or was voided; the record and interior remain
    and can be recovered with `/jar back` or `/jar admin enter`.
26. If detachment planning fails or the record changed, the already-broken glass block is not put
    back and the record still claims that position (`JarListener.java:813-816`).
27. Attaching a blank (id-less) jar performs no scale check and creates no source interior copy; the
    new cells take the target's scale.
28. A portal side is returned on combination only when the source had one and it was not adopted.
    Adoption happens only when the target has no portal and the source's portal face stays exposed.

## Geometry and semantics

29. A newly created jar gets its portal on the face toward the placing player
    (`defaultPortalCell`); a re-placed jar keeps its stored portal cell and face in assembly
    coordinates regardless of how the player is facing. The placement message is the same in both cases.
30. The clicked/placed block becomes the assembly cell minimal by (y, z, x), not cell (0,0,0) in general.
31. Sneak-break detaches a whole **part** (cuboid), and only when the jar has more than one part.
32. `realWorldAnchor` for a placed jar is the top-center of the bounding box, even if the assembly is
    not a full cuboid.
33. Walk-through transfers never check `isClogged`, the `worldinajar.enter` permission, or (for
    exits) whether the jar is placed; only the right-click paths do. A carried jar's interior door
    wall ejects walkers to the carrier's position, while right-clicking the same wall starts
    follow-carrier spectating.
34. Living entities standing in the interior world are only tested against interior doors
    (`PortalTransferService.java:68-72`), so they cannot walk into the exterior portal of a jar that is
    itself placed inside another jar. Item entities can, because the item scan calls the exterior test
    directly.
35. Hopper delivery considers the inner layer of the whole portal wall plane across all cells of the
    assembly in that plane, not just the door cell, and any hopper orientation.
36. Items leaving a carried jar go into the inventory that holds the jar; that can be a player's
    ender chest, in which case overflow drops at the player.
37. While a player inspects their own jar, they are in spectator mode inside the interior with the jar
    still in their inventory, so `findCarrier` reports the jar's location as inside itself: the
    boundary guard then refuses redirects (anchor in the interior world) and entities leaving through
    the door are moved to the spectator's position.
38. The boundary guard allows interior-to-interior teleports when both ends are in the same jar or
    both are outside every jar's cells.
39. Inspect mode does not end on sneak; only follow mode does (`shiftReturns`). The in-game message
    for inspect says to fly outside the boundary. `release/spigot/docs.txt:44` says "Sneak to return"
    for inspect, which the code does not implement.
40. After `deleted()` the stored `carrierId` is null; `restore`'s failure branch calls
    `Bukkit.getPlayer(recovery.carrierId())` for active players (`SpectatorService.java:313-315`).
41. `FOLLOW_CARRIER` picks the carrier with the smallest UUID string when several players hold copies
    of the item, and only looks at main inventories (not ender chests or cursors), unlike
    `PortalTransferService.findCarrier`.
42. The bed respawn point is per jar (not per player), stores no pitch, and is validated only by
    "still inside this jar".
43. The anvil rename handler stores the result item's display name on any uncancelled click of the
    result slot and clears the name when the result has none or it is blank.
44. `/jar reload` does not reset `combinationsInProgress`, `deathJars`, portal cooldowns, or spectator
    state; the two `isolation.*` flags and `jar.max-combined-size` are read live at each use.
45. `allowsTarget` and `leaveOnForeignTarget` exist on `SpectatorService` but are never called.
