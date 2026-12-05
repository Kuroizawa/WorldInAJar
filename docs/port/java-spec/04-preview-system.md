# 04 — Preview system (behavioral specification of the Java implementation)

This document describes exactly what the Java (Paper 1.21.11) plugin does to show "previews":
client-only display entities and player/entity markers that make a jar look like a window between
the outside world and its interior cell. It is a description of existing behavior, not a design.

Source abbreviations used in citations:

| Abbrev. | File |
|---|---|
| `PS` | `src/main/java/worldInAJar/PreviewService.java` |
| `PO` | `src/main/java/worldInAJar/PreviewOcclusion.java` |
| `EPB` | `src/main/java/worldInAJar/EntityPreviewBackend.java` |
| `VEF` | `src/main/java/worldInAJar/VirtualEntityFactory.java` |
| `PPM` | `src/main/java/worldInAJar/ProtocolPreviewMath.java` |
| `PST` | `src/test/java/worldInAJar/PreviewServiceTest.java` |
| `NVF` | `adapters/v1_21_11/src/main/java/worldInAJar/adapter/v1_21_11/NmsVirtualEntityFactory.java` |
| `ARA` | `adapters/v1_21_11/src/main/java/worldInAJar/adapter/v1_21_11/AbstractRuntimeAdapter.java` |
| `NC` | `adapters/v1_21_11/src/main/java/worldInAJar/adapter/v1_21_11/NmsCamera.java` |
| `PEP` | `adapters/v1_21_11/src/main/java/worldInAJar/ProtocolEntityPreview.java` |
| `CFG` | `src/main/resources/config.yml` |
| `JL` | `src/main/java/worldInAJar/JarListener.java` (callers only) |
| `JR` | `src/main/java/worldInAJar/JarRecord.java` (helpers only) |
| `IS` | `src/main/java/worldInAJar/InteriorService.java` (helpers only) |

Statements marked **(NMS/vanilla, not in plugin source)** describe behavior that comes from the
Minecraft/Paper classes the plugin calls, not from plugin code; they are included because a port
has to reproduce them explicitly, and they should be re-verified against the target protocol.

---

## 1. Concepts and vocabulary

- **Jar**: a `JarRecord` with an outside-world origin block `(jar.x, jar.y, jar.z)` (the minimum
  corner of its assembly), an assembly of unit cells (`JarAssembly`, normalized so its bounding
  box starts at `0,0,0`), a `scale` (interior blocks per outside block), an optional door
  (`door` face + door cell `doorX/doorY/doorZ`), and a `placed` flag.
  - `outsideLocation()` = `(x, y, z)` in the jar's world, or `null` if that world is not loaded (`JR:74-77`).
  - `outsideCenter()` = `outsideLocation + (width/2, height/2, depth/2)` (`JR:115-118`).
  - `doorBlockLocation()` = `outsideLocation + (doorX, doorY, doorZ)` (`JR:120-123`).
  - `interiorSizeX/Y/Z` = `width*scale`, `height*scale`, `depth*scale` (`JR:111-113`).
  - `hasPortal()` = `door != null` (`JR:106`).
- **Cell** (`CellLayout.Cell(minX, minY, minZ)`): minimum corner of the jar's region in the
  interior world, from `interiors.cell(jar)` (`IS:77`).
- **Occupants**: online players whose session maps to this jar and whose location is inside one of
  the jar's assembly cells in the interior world (`IS:286-294`, `IS:435-444`).
- **EXTERIOR preview** ("miniature"): interior blocks drawn as scaled-down block displays inside
  the jar glass in the outside world, shown to nearby outside players ("exterior viewers").
- **INTERIOR preview** ("outside view"): outside-world blocks around the jar drawn as scaled-up
  block displays around the cell in the interior world, shown to occupants ("interior viewers").
- **Markers / avatars**: mannequin entities (plus a text-display nametag) representing real
  players across the boundary: occupants shown tiny inside the jar to exterior viewers; outside
  players shown giant to interior viewers.
- **Sealed scene**: the interior presentation of a jar that is *not placed* (carried/dropped/in a
  container) but still has occupants: black walls plus a portal face, no block previews.
- **Virtual entity**: an entity object that is never added to a world; it only exists as packets
  sent to specific viewers (`NVF:55-56`).
- **Entity backend**: `null` (built-in mannequin markers) or a `ProtocolEntityPreview`
  (ProtocolLib mirrors of all real entities). When a backend is present, built-in mannequin
  markers are disabled (`PS:1197-1200`, `PS:1218-1221`).

---

## 2. Configuration

All `PreviewService` settings are read in `loadSettings()` (`PS:1333-1350`), which runs only from
`start()` (`PS:117`). `/jar reload` calls `previews.stop(); previews.start(repository)`
(`WorldInAJar.java:82-83`), so **every key is read at start/reload; none is read live**.

| Config key | Code default | Shipped `config.yml` | Clamp | Stored field | Cite |
|---|---|---|---|---|---|
| `entity-preview` (fallback key `preview.entity-preview`) | `"manequeen"` | `manequeen` | trimmed, case-insensitive; `manequeen`/`mannequin` → built-in; `protocol` → ProtocolLib; anything else → warning, built-in | `entityBackend` | `PS:1360-1387`, `CFG:1-2` |
| `preview.update-ticks` | 5 | 5 | `max(1, v)` | `updatePeriodTicks` | `PS:1334`, `CFG:56` |
| `preview.block-update-ticks` | 1 | 1 | `max(1, v)` | `blockUpdateTicks` | `PS:1337`, `CFG:59` |
| `preview.block-refresh-ticks` | 100 | 100 | `max(1, v)` | `blockRefreshPeriodTicks` | `PS:1335-1336`, `CFG:62` |
| `preview.exterior.enabled` | true | true | — | `exteriorEnabled` | `PS:1338`, `CFG:65` |
| `preview.exterior.viewer-distance` | 6.0 | 6.0 | `max(0.5, v)` | `exteriorViewerDistance` | `PS:1341`, `PS:1329-1331`, `CFG:67` |
| `preview.exterior.max-blocks` | 2048 | 2048 | `[0, 4096]` | `exteriorMaximumBlocks` | `PS:1342`, `CFG:69` |
| `preview.exterior.max-player-markers` | 16 | 16 | `[0, 100]` | `exteriorMaximumPlayerMarkers` | `PS:1344`, `CFG:70` |
| `preview.exterior.max-entities` | 64 | 64 | `[0, 256]` | `PEP.exteriorMaximum` (protocol backend only) | `PEP:100`, `CFG:72` |
| `preview.interior.enabled` | true | true | — | `interiorEnabled` | `PS:1339`, `CFG:75` |
| `preview.interior.outside-radius` | **6** | **12** | `[1, 24]` | `outsideRadius` (also `PEP.outsideRadius`) | `PS:1346`, `PEP:102`, `CFG:77` |
| `preview.interior.max-blocks` | 4096 | 4096 | `[0, 16384]` | `interiorMaximumBlocks` | `PS:1343`, `CFG:80` |
| `preview.interior.max-player-markers` | 16 | 16 | `[0, 100]` | `interiorMaximumPlayerMarkers` | `PS:1345`, `CFG:81` |
| `preview.interior.max-entities` | 64 | 64 | `[0, 256]` | `PEP.interiorMaximum` (protocol backend only) | `PEP:101`, `CFG:83` |
| `preview.interior.show-players` | true | true | — | `interiorShowPlayers` | `PS:1340`, `CFG:85` |
| `preview.interior.occlusion.enabled` | true | true | — | `occlusionEnabled` | `PS:1347`, `CFG:91` |
| `preview.interior.occlusion.eye-spacing` | 15 | 15 | `[1, 64]` | `occlusionEyeSpacing` | `PS:1348`, `CFG:94` |
| `preview.interior.occlusion.max-eye-points` | 128 | 128 | `[1, 4096]` | `occlusionMaximumEyePoints` | `PS:1349`, `CFG:96` |

`bounded(path, fallback, min, max)` = `max(min, min(max, getInt(path, fallback)))` (`PS:1325-1327`).
The protocol backend reads its three keys in its constructor (`PEP:100-102`), i.e. also at
start/reload.

### Backend selection (`configureEntityBackend`, `PS:1360-1387`)

1. `mode = config "entity-preview"`, defaulting to `config "preview.entity-preview"`, defaulting to `"manequeen"`; trimmed.
2. `manequeen` or `mannequin` (any case) → `entityBackend` stays `null`.
3. Not `protocol` → warning `Unknown entity-preview mode '<mode>'; using manequeens.`; backend `null`.
4. `protocol` but plugin `ProtocolLib` missing or disabled → warning `entity-preview is protocol, but ProtocolLib is not enabled; using mannequins.`; backend `null`.
5. Otherwise `runtime.createProtocolPreview(plugin, interiors)`; the 1.21.11 adapter instantiates
   `worldInAJar.ProtocolEntityPreview` reflectively through the plugin class loader
   (`ARA:115-125`). `null` result → warning (`The selected runtime adapter does not provide
   ProtocolLib previews; using built-in mannequins.`); success → info `Using ProtocolLib entity
   previews.`; `LinkageError`/`RuntimeException` → backend `null` and warning `Could not start
   ProtocolLib entity previews; using mannequins: <message>`.

---

## 3. Constants

### PreviewService (`PS:38-50`)

| Constant | Value | Meaning |
|---|---|---|
| `FRONT_PORTAL_INWARD` | `0.2f` | Exterior portal plane is pushed 0.2 into the jar for viewers on the door side. |
| `BACK_PORTAL_INWARD` | `-0.1f` | For viewers not on the door side the plane is pushed 0.1 *outward* (negative inward). |
| `SEALED_BACKING_OUTWARD` | `0.55f` | In a sealed scene the black door-face backing is pushed 0.55 outward so the portal face (at 0) is in front of it. |
| `FLOOR_BLOCK_DROP` | `0.02f` | Interior floor displays sit 0.02 below "one block above the cell floor plane". |
| `FLOOR_GLASS_HEIGHT` | `0.1f` | Y scale of the interior DOWN (floor) glass surface. |
| `NON_FLOOR_SURFACE_THICKNESS` | `0.99f` | Thickness scale of wall/ceiling surfaces. |
| `PORTAL_SIDE_SWITCH_OFFSET` | `0.1` | A viewer must be more than 0.1 blocks in front of the door plane to count as "door side". |
| `EXTERIOR_BLOCKS` | `1` | Route mask bit: interior block change → exterior preview dirty. |
| `INTERIOR_BLOCKS` | `2` | Route mask bit: outside block change → interior preview dirty. |
| `CHUNK_SNAPSHOTS_PER_TICK` | `4` | Chunk snapshots requested per server tick per capture. |
| `CHUNK_TICKET_LOADS_PER_TICK` | `4` | Chunk-ticket loads started per tick. |
| `OCCLUSION_CACHE_ENTRIES` | `64` | LRU capacity of the occlusion cache. |
| `OCCLUSION_SLOW_MILLIS` | `250` | Occlusion trace duration that triggers a warning. |

Inline numeric literals in `PS`: exterior shrink `epsilon = 0.0005f` (`PS:986`); portal face
offset `0.501f` (`PS:1010`); outside-sleeper minimum view radius `32.0` (`PS:369`);
initial `ArrayList` capacity `min(maximum, 2048)` (`PS:790`); fingerprint sentinel
`Integer.MIN_VALUE` (`PS:509-517`, `PS:1551-1552`); sleeper pitch `90f` (`PS:261`, `PS:270`).

### PreviewOcclusion (`PO:22-24`)

`SURFACE_INSET = 1e-4`, `CORNER_INSET = 0.05`; eye-point widening factor `1.5`, at most `32`
attempts (`PO:43-50`); ray-march step guard `3*(sizeX+sizeY+sizeZ)+8` (`PO:238`); FNV-1a 64-bit
offset `0xcbf29ce484222325`, prime `0x100000001b3` (`PO:242-252`).

### NmsVirtualEntityFactory

Display view range `128f` (`NVF:132`, `NVF:165`); shadow radius `0f` (`NVF:131`, `NVF:164`);
mannequin render-scale clamp `[0.0625, 16]` (`NVF:208`); nametag height offset
`bbHeight + 0.3 * renderScale` (`NVF:280`).

### ProtocolEntityPreview (`PEP:73-80`)

`IDS` start `1_900_000_000` (decrementing); `FORCED_POS_UPDATE_PERIOD = 60`;
`FORCED_TELEPORT_PERIOD = 400`; `POSITION_TOLERANCE = 7.6293945E-6`; scale-attribute clamp
`[0.0625, 16.0]` (`PEP:725`); short delta range `[-32768, 32767]` (`PEP:761-762`).

---

## 4. Data structures

### 4.1 PreviewService fields (`PS:51-104`)

| Field | Type | Meaning |
|---|---|---|
| `scenes` | `Map<UUID jarId, JarScene>` | One scene per jar that currently needs any preview. Server thread only. |
| `outsideSleepers` | `Map<UUID playerId, OutsideSleeper>` | Sleeping-body mannequins in the outside world (spectator feature). |
| `outsideOffsets` | `Map<OutsideArea, List<OutsideOffset>>` | Cache of distance-sorted sampling offsets per (radius, assembly dims). Never cleared, touched only by the block scan thread. |
| `activeChunkTickets` | `Set<PreviewChunk>` | Chunks on which a plugin chunk ticket is currently held. |
| `pendingChunkTickets` | `ConcurrentHashMap<PreviewChunk, Long generation>` | Ticket loads in flight. |
| `desiredChunkTickets` | `volatile Set<PreviewChunk>` | Immutable copy of chunks that should be ticketed. |
| `chunkTicketGeneration` | `volatile long` | Incremented in `stop()`; stale async completions compare against it. |
| `pendingBlocks` | concurrent `Set<BlockRequest>` | Block-change events awaiting routing. |
| `pendingPlayers` | concurrent `Set<UUID>` | Player events awaiting routing (no caller exists; see §16). |
| `routedBlocks` | `ConcurrentHashMap<UUID jarId, Integer mask>` | Routing result: which previews of which jars are dirty. |
| `routedPlayers` | concurrent `Set<UUID>` | Players whose session should be re-synced on the server thread. |
| `occlusionCache` | synchronized access-ordered `LinkedHashMap<OcclusionKey, OcclusionResult>` | LRU of 64 visibility bitsets (`PS:67-73`). Written on the scan thread, cleared in `stop()`. |
| `routeScheduled`, `applyScheduled` | `AtomicBoolean` | Coalescing guards for the router task and the apply task. |
| `routes` | `volatile List<JarRoute>` | Immutable snapshot of all placed jars' geometry for off-thread routing. |
| `running` | `volatile boolean` | Service state. |
| `router` | single-thread daemon executor `WorldInAJar-preview-router` | Routes block events to jars (`PS:120-124`). |
| `blockScanner` | single-thread daemon executor `WorldInAJar-block-preview` | Samples snapshots, traces occlusion, fingerprints (`PS:125-129`). |
| `entityBackend` | `EntityPreviewBackend` or `null` | Protocol backend. |
| `taskId`, `avatarTaskId`, `blockRefreshTaskId`, `chunkTicketTaskId` | `int`, `-1` = none | Scheduler task ids. |
| `blockRefreshElapsedTicks` | `long` | Accumulator toward the periodic full reconciliation. |
| `sessionReconcilePending` | `boolean`, initially `true` | Forces one `pruneSessions` on the first tick after start. |
| `displayKey` | `NamespacedKey(plugin, "preview_jar")` | PDC marker used only by `removeOrphans` (§16). |

### 4.2 Records (`PS:1478-1536`)

| Record | Fields | Meaning |
|---|---|---|
| `InteriorBox` | `x, y, z, sx, sy, sz, blockData` | One interior block to draw in the miniature. `x,y,z` are relative to the cell minimum corner (interior block units). `sx,sy,sz` are always `1` (`PS:809`). |
| `FloorSample` | `cellX, cellY, cellZ, blockData` | The outside block directly below a bottom-exposed assembly cell. |
| `OutsideSample` | `dx, dy, dz, blockData` | An outside block at offset from the jar origin block (outside block units). |
| `OutsideOffset` | `dx, dy, dz, distanceSquared` | A candidate sampling offset with its squared distance to the assembly bounding box. |
| `OutsideArea` | `radius, width, height, depth` | Cache key for offset lists. |
| `BlockScanRequest` | `jarId, jar, cell, interiorWorld, outsideWorld, outsideX, outsideY, outsideZ, scanExterior, scanInterior, exteriorMaximum, outsideMaximum, radius` | Immutable inputs for one asynchronous scan. |
| `BlockScanResult` | `request, interior: List<InteriorBox>, outside: List<OutsideSample>, floor: List<FloorSample>, exteriorFingerprint, interiorFingerprint` | Scan output; a fingerprint of `Integer.MIN_VALUE` means "not scanned / failed". |
| `SnapshotBlockScan` | `request, interior: SnapshotWorld, outside: SnapshotWorld` | Bundle handed to samplers. |
| `OcclusionKey` | `world, x, y, z, radius, scale, assembly` | Cache key (outside world UUID, jar origin, radius, scale, assembly geometry). |
| `OcclusionResult` | `fingerprint: long, visible: BitSet` | Cached visibility, valid only while the occluder-grid fingerprint matches. |
| `ChunkCoordinate` | `x, z` | Chunk coordinate without world. |
| `PreviewChunk` | `worldId, x, z` | Chunk coordinate with world UUID. |
| `SnapshotWorld` | `minHeight, maxHeight, chunks: Map<Long, ChunkSnapshot>` | Read-only block source. `type(x,y,z)`/`blockData(x,y,z)` return AIR when `y` is outside `[minHeight, maxHeight)` or the chunk is missing (`PS:1503-1514`). Chunk key = `((long) z << 32) | (x & 0xffffffffL)` (`PS:25-27`). |
| `BlockRequest` | `world, x, y, z` | A changed block (world UUID + block coords). |
| `JarRoute` | `jarId, outsideWorld, outsideX, outsideY, outsideZ, outsideRadius, interiorWorld, minX, minY, minZ, sizeX, sizeY, sizeZ, width, height, depth` | Pure-data geometry for routing; `route(block)` returns a bitmask (§8.1). |
| `Avatar` | `body: VirtualMannequin` | Wrapper for one marker. |
| `OutsideSleeper` | `body, location, viewers: Set<UUID>` | An outside sleeping body and who currently sees it. |

### 4.3 `JarScene` (`PS:1538-1610`)

| Field | Meaning |
|---|---|
| `jar` | The `JarRecord` this scene was built for. A scene is replaced whenever `!scene.jar.equals(jar)` (value equality over all record fields, `JR:158-166`). |
| `exteriorViewChunks` | Interior-world chunks the miniature needs (ticket set). Empty if the jar is not placed. |
| `interiorViewChunks` | Outside-world chunks the outside view needs, computed with the `outsideRadius` current at construction. Empty if not placed or the world is unloaded. |
| `exteriorBlocks` | Block displays of the miniature. |
| `exteriorPortal` | One block display for the portal face on the outside jar (or `null`). |
| `interiorBlocks` | All block displays shown inside: floor, glass surfaces, outside blocks (or sealed surfaces). |
| `occupants` | `playerId → Avatar` — markers of occupants, shown to exterior viewers. |
| `outsiders` | `playerId → Avatar` — markers of outside players, shown to interior viewers. |
| `sleepers` | `playerId → Avatar` — sleeping bodies inside the jar, shown to interior viewers. |
| `exteriorViewers`, `interiorViewers` | UUID sets of players currently sent each side. |
| `insetPortalViewers` | Subset of exterior viewers currently shown the portal in the "front/inset" position. |
| `exteriorFingerprint`, `interiorFingerprint` | Fingerprint of the last applied scan; initial `Integer.MIN_VALUE`. |
| `exteriorInvalid`, `interiorInvalid` | `volatile`, initially `true`: block data may have changed; a scan is needed. |
| `blockScanRunning` | A scan for this scene is in flight (at most one at a time). |
| `sealed` | Scene shows sealed surfaces. |

Methods: `exteriorEntities()` = `exteriorBlocks` + occupant bodies (portal **not** included)
(`PS:1572-1576`); `interiorEntities()` = `interiorBlocks` + outsider bodies + sleeper bodies
(`PS:1587-1592`); `spawnPortal(viewer)` (`PS:1578-1585`); `removeAvatar(id, map)` removes and
destroys for `exteriorViewers` if `map == occupants`, otherwise for `interiorViewers`
(`PS:1594-1597`); `removeAll()` destroys everything for the respective online viewers then clears
every collection and viewer set (`PS:1599-1609`).

### 4.4 Virtual entity interfaces (`VEF:10-31`)

- `createBlockDisplay(Location, BlockData, Matrix4f)` → `VirtualBlockDisplay`.
- `createMannequin(Player source, Location, float scale)` → `VirtualMannequin`.
- `VirtualEntity`: `spawn(Player viewer)`, `destroy(Player viewer)`.
- `VirtualBlockDisplay`: `spawn(viewer, Matrix4f)` (spawn with a viewer-specific transform),
  `transform(viewer, Matrix4f)` (re-send metadata with a new transform).
- `VirtualMannequin`: `update(Player source, Location, Collection<Player> viewers)`,
  `sleep(Location, Collection<Player> viewers)`.

### 4.5 `EntityPreviewBackend` (`EPB:6-12`)

`update(jar, exteriorViewers, interiorViewers)`, `remove(jarId)`, `removeSource(sourceId)`,
`forget(playerId)`, `stop()`.

---

## 5. Lifecycle

### 5.1 `start(repository)` (`PS:114-141`)

1. `stop()` (full teardown, below).
2. Store repository; `loadSettings()`; `configureEntityBackend()`; `running = true`.
3. Create the two single-thread daemon executors.
4. `rebuildRoutes()` (§8.1).
5. `removeOrphans()`: for every world, remove every real entity whose persistent data container
   has BYTE key `<plugin>:preview_jar` (`PS:1352-1358`). No current code writes this key.
6. `sessionReconcilePending = true`.
7. Schedule the main repeating task `tick` with initial delay **1 tick**, period
   **`updatePeriodTicks`** (`preview.update-ticks`) (`PS:133-134`).
8. If `entityBackend == null` **and** `updatePeriodTicks > 1`, schedule `tickAvatars` with delay 1,
   period **1 tick** (`PS:137-140`). (With `update-ticks: 1` the main tick already runs every
   tick; with a protocol backend the backend runs its own per-tick movement task.)

### 5.2 `stop()` (`PS:151-183`)

`running = false`; `chunkTicketGeneration++`; stop and null the backend; cancel all four tasks;
`shutdownNow()` both executors; clear `pendingBlocks`, `pendingPlayers`, `routedBlocks`,
`routedPlayers`; reset both atomics; `routes = []`; `desiredChunkTickets = {}`; clear
`pendingChunkTickets` and `occlusionCache`; `releaseChunkTickets()` (remove every held plugin
chunk ticket, `PS:772-778`); `removeAll()` on every scene and clear `scenes`; destroy every
outside sleeper body for its online viewers and clear the map; `updatePeriodTicks = 1`;
`blockRefreshElapsedTicks = 0`; `sessionReconcilePending = true`. `outsideOffsets` is not cleared.

### 5.3 Public entry points and who calls them

| Method | Behavior | Called from |
|---|---|---|
| `invalidate(jar)` (`PS:185-191`) | If a scene exists, set both invalid flags. | `JL:146` (jar placed) |
| `transportBlock(location)` (`PS:194-199`) | If running and world non-null: add `BlockRequest` and `scheduleRoute()`. | Block place (`JL:91-97`, HIGHEST, ignoreCancelled; for multi-place events every replaced block state), block break (`JL:195-198`, MONITOR, ignoreCancelled), jar block mutations (`JL:831`, `JL:889`, `JarBackService.java:189`) |
| `transportPlayer(player)` (`PS:202-206`) | Add UUID to `pendingPlayers`, `scheduleRoute()`. | **No caller in the codebase.** |
| `refresh(jar)` (`PS:208-219`) | If `!isPlaced(jar)` → `remove(jar.id())`. Else get/create scene, replace if record differs, `refreshBlocks(scene, true, true)`, `rebuildRoutes()`. | `JL:147, 599, 620, 768, 840` |
| `remove(id)` (`PS:221-224`) | `removeScene(id)`; `rebuildRoutes()` if repository set. | `JL:591, 757, 764, 833` |
| `seal(jar)` (`PS:232-240`) | `removeScene`, `rebuildRoutes`; if the jar has occupants: new scene, `spawnSealedSurfaces`, `updateSealedViewers`. | `JL:187, 841`, `JarBackService.java:170` |
| `forget(player)` (`PS:242-253`) | Backend `forget`; remove the UUID from all three viewer sets of every scene **without sending destroy packets**; remove (and destroy for viewers) that player's occupant and outsider avatars; remove the UUID from every outside sleeper's viewer set. | Player quit (`JL:280`) |
| `sleepInside / sleepOutside / moveSleeper / wake` | §11.5 | `SpectatorService` |
| `preparePlayerTransition(player)` (`PS:306-308`) | Backend `removeSource(playerUuid)` (no-op without backend). | Respawn (`JL:323`), cross-world teleport (`JL:372`) |

`removeScene(id)` = backend `remove(id)` + remove scene from map + `scene.removeAll()` (`PS:226-230`).

`replaceScene(previous, jar)` (`PS:385-396`): copy `previous.sleepers`; destroy those sleeper
bodies for the previous interior viewers; clear `previous.sleepers`; `previous.removeAll()`;
create a new `JarScene(jar)`; carry the sleeper avatars over (they are not re-spawned here; they
re-appear when the new scene's interior viewer set is populated, because `interiorEntities()`
includes sleepers); store and return it.

---

## 6. The main tick (`tick()`, `PS:310-366`) — period `preview.update-ticks`

1. `blockRefreshElapsedTicks += updatePeriodTicks`; `reconcileBlocks = elapsed >= blockRefreshPeriodTicks`;
   if so `elapsed %= blockRefreshPeriodTicks`.
2. If `entityBackend == null` **or** `sessionReconcilePending` **or** `reconcileBlocks`:
   `interiors.pruneSessions(repository)` (drops offline sessions and re-syncs every online
   player's session, `IS:361-367`); clear the pending flag. (With the protocol backend the full
   session scan therefore runs only at start and on the block-refresh period.)
3. For every jar in `repository.all()` (collect ids into `valid`):
   - **Jar not placed** (`PS:323-338`): backend `remove(jar.id())`. If there are no occupants and
     (no scene or the scene has no sleepers) → `removeScene`. Otherwise get/create the scene
     (replace if record differs); if `!scene.sealed` → `spawnSealedSurfaces(scene)`; then
     `updateSealedViewers(scene)`.
   - **Jar placed** (`PS:339-361`):
     1. `replaceScene = scene == null || !scene.jar.equals(jar)`.
     2. If `(replaceScene || reconcileBlocks) && !isPlaced(jar)` → `removeScene`, next jar.
     3. If replacing: create (or `replaceScene`) and store the scene.
     4. `updateViewers(scene)` (§7).
     5. If new scene or `reconcileBlocks`: set both invalid flags.
     6. If `(exteriorInvalid && exteriorViewers non-empty) || (interiorInvalid && interiorViewers non-empty)` → `refreshBlocks(scene, false, false)` (§8.3).
     7. `updateOccupants(scene)`; `updateOutsidePlayers(scene)` (§11).
     8. If backend present: `entityBackend.update(jar, scene.exteriorViewers, scene.interiorViewers)`.
4. Remove every scene whose jar id is not in `valid`.
5. `updateOutsideSleepers()` (§11.5).
6. `updateChunkTickets()` (§9).

`tickAvatars()` (`PS:143-149`, every tick when scheduled): for each scene whose jar is placed and
which is not sealed: `updateOccupants(scene)`; `updateOutsidePlayers(scene)`.

### `isPlaced(jar)` (`PS:1299-1323`)

False if the jar's world is not loaded or `!jar.placed()`. False if
`jar.y + assembly.minY < world.minHeight` or `jar.y + assembly.maxY > world.maxHeight`. Then, for
the chunk range covering `[jar.x + minX, jar.x + maxX - 1] × [jar.z + minZ, jar.z + maxZ - 1]`:
**if any chunk is not loaded return `true`** (never loads chunks to validate). Otherwise every
assembly cell's block must be `Material.GLASS`, else false.

---

## 7. Viewer tracking

### 7.1 Who is a viewer

- **Exterior viewers** (`updateViewers`, `PS:398-411`): if `exteriorEnabled`, all players returned
  by `world.getNearbyEntities(center, r, r, r, isPlayer)` around `jar.outsideCenter()` with
  `r = exteriorViewerDistance` (box query, `PS:29-36`) that also satisfy
  `player.location.distanceSquared(center) <= r*r` (`PS:1267-1273`). The world check is implicit:
  only entities in the jar's outside world are returned. If disabled → empty set. No game-mode,
  vanish or line-of-sight filtering.
- **Interior viewers**: if `interiorEnabled`, every occupant of the jar (`PS:405-409`); else empty.
- **Sealed scenes** (`updateSealedViewers`, `PS:413-418`): exterior viewers forced to the empty
  set; interior viewers = all occupants **regardless of `interiorEnabled`**.
- **Outside sleepers** (`updateOutsideSleepers`, `PS:368-383`): players in the sleeper's world
  with `distanceSquared(sleeper.location) <= max(32.0, exteriorViewerDistance)^2`.

Viewer sets are recomputed only in the main tick (period `update-ticks`), not in `tickAvatars`.

### 7.2 Applying a viewer-set change

`applyVisibility(previous, current, entities)` (`PS:420-434`):
1. If `previous.equals(current)` → nothing.
2. For each id in `previous` not in `current`: if the player is online, `destroy` every entity.
3. For each id in `current` not in `previous`: if online, `spawn` every entity.
4. `previous := current` (ids of offline players are still recorded).

`applyExteriorVisibility(scene, current)` (`PS:436-455`) is the same for
`scene.exteriorEntities()` plus: on leave also destroy `exteriorPortal` and remove the id from
`insetPortalViewers`; on enter also `scene.spawnPortal(player)`. Players for whom
`Bukkit.getPlayer` is `null` are skipped in both loops.

Used for: exterior (blocks + occupant avatars + portal), interior
(`interiorEntities()` = blocks + outsiders + sleepers), outside sleepers (single body).

### 7.3 Per-viewer portal side (`updateExteriorPortalPositions`, `PS:457-468`)

Every main tick, for each exterior viewer that is online: `inset = onDoorSide(jar, viewer.location)`.
If that differs from membership in `insetPortalViewers`, call
`exteriorPortal.transform(player, portalTransformation(jar, inset ? 0.2 : -0.1))` and update the
set. `transform` re-sends the display's full metadata to that one viewer (§10.2).

### 7.4 Helpers

- `showTo(viewers, entities)`: spawn each entity for each online viewer (`PS:1275-1280`).
- `online(viewers)`: the online `Player`s for a UUID set (`PS:1282-1289`).
- `removeEntities(entities, viewers)`: destroy each entity for each online viewer (`PS:1295-1297`).
- `removeAbsent(scene, avatars, present)`: `scene.removeAvatar` for every key not in `present` (`PS:1291-1293`).

---

## 8. Block scenes: triggers, scanning, fingerprints, application

### 8.1 Event routing (off the server thread)

`rebuildRoutes()` (`PS:1389-1406`) builds one `JarRoute` per jar that is `placed()` and whose
outside world is loaded, capturing the jar origin block, `outsideRadius`, the interior world
UUID, the cell min corner, the interior size and the assembly dimensions. It is called from
`start`, `refresh`, `remove`, `seal` only (not from the periodic tick).

`JarRoute.route(block)` (`PS:1521-1533`) returns a mask:
- `EXTERIOR_BLOCKS (1)` if `block.world == interiorWorld` and
  `minX <= x < minX+sizeX`, `minY <= y < minY+sizeY`, `minZ <= z < minZ+sizeZ`
  (the whole bounding box of the interior, not per assembly cell).
- `INTERIOR_BLOCKS (2)` if `block.world == outsideWorld` and
  `outsideX - R <= x < outsideX + width + R` (same for y with `height`, z with `depth`), where
  `R = outsideRadius` (an axis-aligned box, not the spherical sampling region).

`scheduleRoute()` (`PS:1408-1430`): if running and `routeScheduled` CAS false→true, submit to the
router thread: take the current `routes` snapshot; for each pending block (removed from the set
as it is processed) OR the mask of every route into `routedBlocks[jarId]`; move every pending
player to `routedPlayers`. Finally reset `routeScheduled`, call `scheduleApply()`, and re-schedule
itself if new pending items arrived.

`scheduleApply()` (`PS:1432-1456`): if running and `applyScheduled` CAS false→true, run a server
task (next tick): for each routed entry (removed with a value-compare so concurrent merges are
not lost) with an existing scene, set `exteriorInvalid` / `interiorInvalid` according to the mask
and note `blocksChanged`; for each routed player that is online call
`interiors.syncSession(player, player.getLocation(), repository)`. Finally reset the guard, call
`scheduleBlockRefresh()` if blocks changed, and re-schedule itself if more arrived.

### 8.2 Coalescing delay

`scheduleBlockRefresh()` (`PS:1458-1468`): no-op if not running or a delayed refresh task is
already pending (`blockRefreshTaskId != -1`). If `blockUpdateTicks == 1` call
`refreshInvalidBlocks()` immediately (inside the apply task). Otherwise schedule a one-shot task
after `blockUpdateTicks - 1` ticks that resets the id and calls `refreshInvalidBlocks()`; all
events in between are coalesced into that one refresh.

`refreshInvalidBlocks()` (`PS:1470-1476`): for every scene that is not sealed and has an invalid
flag: `refreshBlocks(scene, scene.exteriorInvalid, scene.interiorInvalid)`.

### 8.3 Triggers for a block rescan (complete list)

1. Block place/break and jar block edits routed through `transportBlock` (§8.1).
2. New or replaced scene in the main tick (flags set, `PS:351-354`; flags also start `true`).
3. Periodic reconciliation every `block-refresh-ticks` (flags set on every placed scene, `PS:351-354`).
4. `invalidate(jar)` and `refresh(jar)` (the latter forces both sides).
5. All desired chunk tickets becoming active (`refreshAfterChunkLoads`, `PS:756-770`): every
   placed scene with exterior viewers gets `exteriorInvalid`, with interior viewers
   `interiorInvalid`, then `scheduleBlockRefresh()`.
6. A scan that failed re-arms the flag(s) (`PS:537-542`); the next main tick retries.
7. A flag set while a scan was in flight triggers an immediate follow-up scan when the scan is applied (`PS:579-581`).
8. A side whose viewer set was empty keeps its invalid flag; the main tick starts the scan on the
   first tick the side has viewers (`PS:355-358`).

A rescan does not imply a rebuild: displays are respawned only when the fingerprint differs (§8.7).

### 8.4 `refreshBlocks(scene, forceExterior, forceInterior)` (`PS:470-530`)

1. OR the force flags into the invalid flags.
2. Return if `scene.blockScanRunning`, not running, no scanner, or `jar.outsideLocation() == null`.
3. `scanExterior = exteriorInvalid && exteriorViewers non-empty`;
   `scanInterior = interiorInvalid && interiorViewers non-empty`. Return if neither.
4. Clear the invalid flag of each side being scanned; `blockScanRunning = true`.
5. `exteriorMaximum = scanExterior && exteriorEnabled ? exteriorMaximumBlocks : 0`;
   `outsideMaximum = scanInterior && interiorEnabled ? interiorMaximumBlocks : 0`.
6. Build the `BlockScanRequest` (jar, cell, both worlds, outside origin block, flags, caps, radius).
7. Capture chunk snapshots (§8.5): interior-world chunks if `scanExterior`, outside-world chunks
   if `scanInterior`; the other side gets an empty `SnapshotWorld`.
8. When both captures complete, submit to the block scan thread:
   - `interior = scanExterior ? sampleInterior(snapshot, exteriorMaximum) : []`
   - `outsideBlocks = scanInterior ? sampleOutside(snapshot, radius, outsideMaximum) : []`
   - `floor = scanInterior ? sampleFloor(snapshot) : []`
   - fingerprints (or `Integer.MIN_VALUE` for a side not scanned)
   - On `RuntimeException`: log `Could not sample jar preview blocks asynchronously: <msg>` and
     produce an all-empty result with both fingerprints `Integer.MIN_VALUE`.
   - If still running with the same scanner, schedule `applyBlockScan(result)` on the server thread.
   - If the executor rejects the task: `blockScanRunning = false` and re-arm the flags.

### 8.5 Chunk snapshots (`PS:584-661`, `ARA:84-95`)

- Interior chunk set (`interiorChunks`, `PS:628-639`): for every assembly cell, the chunks covering
  x `[cell.minX + ax*scale - 1, cell.minX + (ax+1)*scale]` and z likewise (one block of margin on
  both sides so neighbor lookups resolve), `chunk = coord >> 4`.
- Outside chunk set (`outsideChunks`, `PS:645-653`): chunks covering x
  `[outsideX - radius - 1, outsideX + assembly.width + radius]`, z likewise with `depth`.
- `captureChunkBatch` (`PS:591-622`): aborts (cancels the result future) if the service stopped,
  the scanner changed or the result is done. Processes `CHUNK_SNAPSHOTS_PER_TICK = 4` coordinates:
  for each, `runtime.loadChunk(world, x, z, false)`; then `chunk.getChunkSnapshot(false, false, false)`
  (no height map, no biomes); a `null` chunk or any exception yields `null`. When the batch
  completes, non-null snapshots are stored under `chunkKey(snapshot.x, snapshot.z)`. If all
  coordinates are done, complete with `SnapshotWorld(world.minHeight, world.maxHeight, copy)`;
  otherwise (if running) schedule the next batch as a server task (next tick).
- `loadChunk` in the 1.21.11 adapter schedules a server task and calls
  `world.getChunkAt(x, z, generate)` there (`ARA:84-95`). So **chunk access and snapshot creation
  happen on the server thread, 4 chunks per tick; only sampling, occlusion and fingerprinting run
  on the scan thread.**
- Chunks missing from the snapshot read as AIR.

### 8.6 Sampling (block scan thread)

#### `renderable(material, includeGlass)` (`PS:977-980`)
`material.isBlock() && !material.isAir() && (includeGlass || material != GLASS) && material != BARRIER && material != STRUCTURE_VOID`.

#### `exposed(world, x, y, z)` (`PS:971-975`)
True if at least one of the six face neighbors is **not** `Material.isOccluding()`. Neighbors
outside the snapshot/height range are AIR and so count as exposing.

#### Exterior source: `sampleInterior(snapshot, maximum)` (`PS:782-815`)

- `maximum == 0` → empty.
- Assembly cells are visited sorted by `(y, x, z)` ascending.
- For each assembly cell `(ax, ay, az)`, in interior-relative block coordinates:
  - `x ∈ [max(1, ax*scale), min(sizeX-1, (ax+1)*scale))`
  - `y ∈ [max(0, ay*scale), min(sizeY-1, (ay+1)*scale))`
  - `z ∈ [max(1, az*scale), min(sizeZ-1, (az+1)*scale))`
  - loop order: `y` outer, then `x`, then `z`.
  - This skips the outermost layer at x=0, x=sizeX-1, z=0, z=sizeZ-1 and the top layer
    y=sizeY-1 of the *whole* interior bounding box (the boundary walls/ceiling). Layer y=0 is
    included. Interfaces between adjacent assembly cells are not skipped.
- World position = `cell.min + (x, y, z)`. A block is emitted if
  `renderable(type, includeGlass=false)` **and** `exposed(...)`. Emitted as
  `InteriorBox(x, y, z, 1, 1, 1, blockData)`.
- Stop and return as soon as `result.size() >= maximum`. **Dropped when over cap:** everything
  later in iteration order — higher assembly cells, then higher `y`, then higher `x`, `z`.
- No merging of neighboring blocks (comment `PS:780-781`: scaled displays stretch textures).

#### Interior floor: `sampleFloor(snapshot)` (`PS:817-836`)

For every assembly cell with no cell directly below it, sorted by `(y, z, x)`:
`floorY = outsideY + cell.y - 1`; block data = AIR if `floorY` is outside the world height range,
else the outside block at `(outsideX + cell.x, floorY, outsideZ + cell.z)`. Always one
`FloorSample` per such cell (AIR included, so it participates in the fingerprint). Not capped.

#### Interior source: `sampleOutside(snapshot, radius, maximum)` (`PS:838-867`)

- `maximum == 0` → empty.
- `offsets = outsideOffsets(radius, assembly)` (below), nearest first.
- `visible = occlusionEnabled ? occlusionVisibility(request, world, offsets) : null`.
- For each offset in order:
  - Skip if `(dx, dy, dz)` is an assembly cell (the jar's own glass) **or** `(dx, dy+1, dz)` is an
    assembly cell (the support block under a cell; shown via the floor sample instead).
  - `(x, y, z) = (outsideX + dx, outsideY + dy, outsideZ + dz)`; skip if `y` is outside the height range.
  - `shown = visible != null ? visible.get(index) : renderable(type, includeGlass=true) && exposed(...)`.
  - If shown: add `OutsideSample(dx, dy, dz, blockData)`; stop when `result.size() >= maximum`.
- **Dropped when over cap:** the farthest blocks (largest `distanceSquared`; ties in the cached
  iteration order `dy`, `dx`, `dz` ascending, since the sort is stable).

#### `outsideOffsets(radius, assembly)` (`PS:926-947`)

Cached per `OutsideArea(radius, width, height, depth)`. Enumerate
`dy ∈ [-R, height+R)`, `dx ∈ [-R, width+R)`, `dz ∈ [-R, depth+R)`. Per-axis distance to the
assembly bounding box: `d < 0 → -d`; `d >= size → d - size + 1`; else `0`. Keep the offset if
`distX² + distY² + distZ² <= R²`. Sort ascending by `distanceSquared`; store an immutable list.
The region is therefore the bounding box inflated by a rounded (Euclidean) radius `R`; offsets
inside the bounding box have distance 0 and come first.

#### Occlusion (`occlusionVisibility`, `PS:874-902`; `occluderGrid`, `PS:906-923`; `PO`)

1. Build an `OccluderGrid` with min `(-R, -R, -R)` and size
   `(width+2R, height+2R, depth+2R)` in jar-offset space. For every offset in that box whose
   world `y` is within the height range: set **occluding** if `material.isOccluding()`; set
   **renderable** if `renderable(material, includeGlass=true)`. This uses the raw snapshot (not
   the capped sample), so buried or over-budget blocks still occlude.
2. `key = OcclusionKey(outsideWorldUUID, outsideX, outsideY, outsideZ, radius, scale, assembly)`;
   `fingerprint = grid.fingerprint()` (FNV-1a-style mix over min, size, and every word of both
   bitsets, `PO:241-252`). If the cache holds the key with the same fingerprint, reuse its `BitSet`.
3. Otherwise `eyes = PreviewOcclusion.eyePoints(assembly, scale, occlusionEyeSpacing, occlusionMaximumEyePoints)`;
   for each offset index: skip (leave bit clear) if `!grid.renderable(offset)`; set the bit if
   `PreviewOcclusion.visible(grid, eyes, dx, dy, dz)`.
4. If tracing took `>= 250 ms`, warn: `Occlusion culling for jar <id> took <ms>ms (<n> eye points,
   <m> offsets); lower preview.interior.outside-radius or preview.interior.occlusion.max-eye-points.`
5. Store in the cache (LRU, 64 entries) and return.

`PreviewOcclusion.eyePoints` (`PO:37-88`): `margin = 0.5 / max(1, scale)`,
`step = max(1, spacing) / max(1, scale)` (outside-block units). Per axis,
`axisPoints(min + margin, max - margin, step)` yields
`count = max(2, floor((max - min) / step) + 1)` evenly spaced values including both ends. Keep
grid points that are on the shell (any index at 0 or last) or the single centre point
(`index == length/2` on all axes), and whose containing unit cell
(`floor` of each coordinate) is part of the assembly. If the count exceeds `maximumPoints` and not
all axes are already at 2 points, multiply `step` by 1.5 and retry (max 32 attempts). Result is a
flat `x,y,z` array.

`PreviewOcclusion.visible(grid, eyes, x, y, z)` (`PO:95-116`): false immediately if all six
neighbors are occluding. For each eye and each axis: `step = +1` if the eye coordinate is
`> min + 1`, `-1` if `< min`, else skip the axis (face not turned toward the eye); skip if the
neighbor in that direction is occluding; otherwise test `faceVisible`. True on the first hit.

`faceVisible` (`PO:118-137`): target plane coordinate on the axis =
`blockCoord + (step > 0 ? 1 - 1e-4 : 1e-4)`. Test the face centre (`+0.5, +0.5` on the two other
axes), then the four corners inset by `0.05` / `0.95`. Any `reaches` → visible.

`reaches` (`PO:149-179`): Amanatides–Woo voxel march from the eye to the target point,
parameterized so the target is at `t = 1`. Returns true when the current voxel equals the target
block; returns false when a voxel *other than the starting voxel* is occluding; returns true if
the next boundary is beyond `t = 1` (overshoot tolerance) or the step guard runs out. Voxels
outside the grid are non-occluding (`PO:260-270`).

### 8.7 Fingerprints (`PS:949-969`)

- Exterior: `fp = 1; for each InteriorBox: fp = 31*fp + Objects.hash(x, y, z, blockData.getAsString())`.
- Interior: `fp = Objects.hash(radius)`; then for each `FloorSample`
  `fp = 31*fp + Objects.hash(cellX, cellY, cellZ, blockDataString)`; then for each `OutsideSample`
  `fp = 31*fp + Objects.hash(dx, dy, dz, blockDataString)`.
- 32-bit wrapping arithmetic. `Objects.hash(a, b, c, d)` is Java's `Arrays.hashCode` (seed 1,
  multiplier 31, `Integer.hashCode`, `String.hashCode`). A port only needs *a* deterministic
  order-sensitive hash over the same tuple sequence; the exact values never leave the process.
- `blockData.getAsString()` is the full block-state string (id + all properties), so any
  property change (e.g. door open, crop age) changes the fingerprint.
- `Integer.MIN_VALUE` is reserved as "no fingerprint / failed".

### 8.8 `applyBlockScan(result)` (server thread, `PS:532-582`)

1. Drop the result if not running, the scene is gone, or `scene.jar != request.jar`
   (**reference identity**: a replaced scene ignores scans made for its predecessor).
2. `blockScanRunning = false`. A scanned side with fingerprint `MIN_VALUE` is "failed": re-arm its
   invalid flag.
3. **Exterior** (if scanned, not failed, and fingerprint differs from `scene.exteriorFingerprint`):
   - If `result.interior.size() >= exteriorMaximum && exteriorMaximum > 0`, warn: `Jar <id> has
     more visible blocks than preview.exterior.max-blocks (<max>); the miniature is truncated.`
   - Remember the old displays and old portal; clear the lists.
   - `spawnExteriorBlocks(scene, result.interior)` (creates displays and a new portal entity).
   - `showTo(exteriorViewers, exteriorBlocks)`; `scene.spawnPortal(viewer)` for each online viewer.
   - Destroy the old displays, then the old portal, for the online exterior viewers.
   - Store the new fingerprint.
4. **Interior** (same conditions with `interiorFingerprint`):
   - Remember old `interiorBlocks`; clear.
   - `spawnInteriorFloor(scene, result.floor)`, then `spawnInteriorGlassSurfaces(scene)`, then
     `spawnInteriorBlocks(scene, result.outside)` (this is the order within `interiorBlocks`).
   - `showTo(interiorViewers, interiorBlocks)`; destroy the old ones; store the fingerprint.
5. If nothing failed and either invalid flag is set again → `refreshBlocks(scene, false, false)`.

**Diffing model:** there is no per-block incremental update. On any fingerprint change the whole
side is rebuilt: all new entities are spawned first, then all old ones are removed (new-before-old
to avoid a visible gap). Unchanged fingerprint → no packets at all.

---

## 9. Chunk tickets (`PS:663-778`)

Purpose: keep the chunks a visible preview samples loaded so snapshots have data.

- `updateChunkTickets()` (end of every main tick): `desired` = union, over placed scenes, of
  `exteriorViewChunks` if the scene has exterior viewers and `interiorViewChunks` if it has
  interior viewers. Publish as `desiredChunkTickets`. Remove the plugin chunk ticket for every
  active chunk no longer desired (`world.removePluginChunkTicket`). Then `scheduleChunkTicketLoads()`.
- `scheduleChunkTicketLoads()`: if running, no load task pending, and some desired chunk is
  neither active nor pending (and its world is loaded): schedule a 1-tick delayed task that runs
  `loadChunkTicketBatch()` and re-schedules itself.
- `loadChunkTicketBatch()`: start at most `CHUNK_TICKET_LOADS_PER_TICK = 4` loads per run. For each
  desired chunk not active and not already pending: record it in `pendingChunkTickets` with the
  current generation; `runtime.loadChunk(world, x, z, true)` (generate = true) and on completion
  `completeChunkTicketLoad`.
- `completeChunkTicketLoad` (hops to the server thread if needed): remove the pending entry
  (generation-matched). If no error, chunk non-null, running, generation unchanged and the chunk
  is still desired: `chunk.addPluginChunkTicket(plugin)`, add to active, and if **all** desired
  tickets are now active → `refreshAfterChunkLoads()` (§8.3 item 5). Then try scheduling more loads.
- `stop()` removes all tickets and bumps the generation.

---

## 10. Virtual entity mechanism (built-in backend)

### 10.1 Common (`NmsVirtualEntity`, `NVF:55-117`)

- An NMS entity object is constructed but never added to a world. Block displays are constructed
  with a `null` level (`NVF:123`); text displays and mannequins with the real server level of the
  location (`NVF:153-154`, `NVF:200-201`).
- **Entity id / UUID allocation (NMS/vanilla, not in plugin source):** constructing an NMS
  `Entity` draws the next id from the server's global entity-id counter and assigns a random
  UUID. Virtual entities therefore share the id space of real entities and cannot collide with
  them. The mannequin's UUID is random; it is **not** the mirrored player's UUID.
- `moveHandle(location)`: set position, yaw, pitch, and head yaw = yaw (`NVF:107-112`).
- **`spawn(viewer)`** sends, in order (`NVF:68-73`):
  1. *Add Entity*: `id`, `uuid`, `x, y, z`, `pitch (xRot)`, `yaw (yRot)`, entity type,
     `data = 0`, `velocity = (0,0,0)`, `headYaw`.
  2. *Set Entity Data*: `packAll()` — **every** synched data field including defaults, not only
     non-default/dirty ones (Paper API).
- **`destroy(viewer)`**: *Remove Entities* with the single id (`NVF:75-77`).
- **`positionSync(viewers, location, headYaw, movement, onGround)`** (`NVF:79-92`): update the
  handle (position, rotation, head yaw, delta movement, on-ground) then send each viewer:
  1. *Entity Position Sync* (`id`, position, delta movement, yaw, pitch, onGround),
  2. *Rotate Head* (`id`, head yaw packed to a byte: `floor(deg * 256 / 360)`).
- `metadata(viewers)`: *Set Entity Data* with `packAll()` (`NVF:94-98`).
- `dirtyMetadata(viewers)`: *Set Entity Data* with only dirty values (`packDirty()`, which also
  clears the dirty flags); nothing if empty (`NVF:100-105`).
- Packets are written directly to each viewer's connection (`NVF:114-116`). **No bundle packets,
  no player-info packets, no team packets** are used by the built-in backend.
- The entity object is shared between all viewers; viewer-specific state (the portal transform)
  is achieved by mutating the shared object right before sending to one viewer.

### 10.2 Block display (`NmsVirtualBlockDisplay`, `NVF:119-146`)

Fields set at construction:

| Field | Value |
|---|---|
| Position | The `Location` passed in; yaw/pitch 0 (all callers pass plain locations). |
| Block state | The sampled `BlockData`'s state (`NVF:129`). |
| Transformation | `new Transformation(matrix)`: the 4×4 affine matrix is decomposed into translation, left rotation, scale, right rotation (`NVF:130`). All matrices built by the plugin are translation × axis-aligned scale, so: translation = matrix translation, scale = matrix scale, both rotations identity. |
| Shadow radius | `0` (`NVF:131`). |
| View range | `128` (`NVF:132`). (Vanilla: render distance = `viewRange * 64 * entityDistanceScaling` blocks.) |
| No gravity | `true` (`NVF:133`). |
| Invulnerable | `true` (`NVF:134`, server-side flag, not synched). |

Everything else stays at entity defaults and is still transmitted by `packAll()`: interpolation
start delta `0`, **transformation interpolation duration `0`**, **position/rotation (teleport)
interpolation duration `0`**, billboard `FIXED`, **brightness override `-1` (none → the client
lights the display from the light at the entity's own position)**, shadow strength `1.0`,
display width/height `0` (no culling box), glow color override `-1`, shared flags `0` (**not
glowing**, not invisible), no custom name.

- `spawn(viewer, matrix)`: set the transformation on the shared entity, then the common spawn (`NVF:137-140`).
- `transform(viewer, matrix)`: set the transformation, then full `metadata` to that viewer (`NVF:142-145`). Because interpolation duration is 0 the change is instant.

### 10.3 Nametag (`NmsVirtualNametag`, `NVF:148-182`)

A text display:

| Field | Value |
|---|---|
| Text | Literal component of the player's name (`NVF:161`). |
| Transformation | Uniform `scale(renderScale)`, no translation (`NVF:162`). |
| Billboard | `CENTER` (`NVF:163`). |
| Shadow radius | `0`; view range `128`; no gravity; invulnerable (`NVF:164-167`). |
| Other text-display fields | Defaults (line width 200, default background color, text opacity −1, style flags 0, i.e. no shadow / not see-through / centered). |

`update(location, viewers)` = `positionSync(viewers, location, headYaw=0, velocity=0, onGround=false)`
(`NVF:170-172`). The `update(location, scale, viewers)` overload (re-scales and re-sends metadata)
exists but is never called (`NVF:174-181`).

### 10.4 Mannequin (`NmsVirtualMannequin`, `NVF:184-355`)

Construction (`NVF:204-217`):

- `movementScale = scale` (unclamped); `renderScale = clamp(scale, 0.0625, 16)`.
- **Skin/identity**: `mannequin.setProfile(ResolvableProfile.createResolved(player.gameProfile))`
  — the player's resolved game profile (name, id, texture properties) is embedded in the
  mannequin's own synched data, so the client renders the skin without any player-info packet.
- `immovable = true`, `noGravity = true`, `invulnerable = true`.
- Attribute `scale` base value = `renderScale`.
- `updateState(player)` (below).
- Create the nametag at `nametagLocation(location)` with the player's name and `renderScale`.
- Not set by the plugin: custom name, the mannequin "description" text and its hide flag
  (vanilla defaults apply).

`nametagLocation(feet)` = `feet + (0, mannequin.getBbHeight() + 0.3 * renderScale, 0)`
(`NVF:279-281`); `getBbHeight()` reflects the mannequin's current pose and scale attribute.

**`spawn(viewer)`** order (`NVF:264-271`):
1. *Add Entity* (type mannequin, `data 0`, zero velocity) + *Set Entity Data* (`packAll`).
2. *Update Attributes* with all syncable attributes of the mannequin (includes `scale`), if non-empty.
3. *Set Equipment* with the six slots `MAINHAND, OFFHAND, FEET, LEGS, CHEST, HEAD` (always sent, empty stacks included).
4. Nametag spawn: *Add Entity* (text display) + *Set Entity Data*.

**`destroy(viewer)`**: *Remove Entities*(mannequin id), then *Remove Entities*(nametag id) (`NVF:273-277`).

**`updateState(source)`** — copies from the real player to the mannequin object (`NVF:287-328`):

| Mannequin state | Source |
|---|---|
| Pose | Player's pose if in `Mannequin.VALID_POSES`, else `STANDING`. |
| Main arm | Player's main arm. |
| Skin-part customisation byte | Player's value. |
| Shared flag: on fire | `isOnFire()` |
| Shared flag: shift/crouch | `isShiftKeyDown()` |
| Shared flag: sprinting | `movementScale >= 1 && isSprinting()` — miniatures never sprint (suppresses full-size sprint particles on the jar). |
| Shared flag: swimming | `isSwimming()` |
| Shared flag: invisible | `isInvisible()` |
| Shared flag: glowing | `hasGlowingTag()` |
| Shared flag 7 (elytra fall-flying) | copied |
| Living flag 1 (using item) | `isUsingItem()` |
| Living flag 2 (off-hand active) | using item with off hand |
| Living flag 4 (riptide spin) | `isAutoSpinAttack()` |
| Air supply, ticks frozen, health, arrow count, stinger count | copied |
| "Shared metadata" | All of the player's synched data values whose id is between `LivingEntity.DATA_HEALTH_ID` and `Avatar.DATA_PLAYER_MODE_CUSTOMISATION` inclusive (health, potion-effect particles, ambient flag, arrow count, stinger count, sleeping position, main hand, skin customisation) are assigned verbatim onto the mannequin; the list is remembered and only re-assigned when it changes (`NVF:330-339`). |
| Equipment (6 slots) | Copies of the player's items; fingerprint `fp = 1; fp = 31*fp + hashItemAndComponents(item)` per slot. |
| `swinging`, `swingTime`, `hurtTime` | Recorded for edge detection. |

**`update(source, location, viewers)`** (`NVF:219-255`), called every tick per marker:
1. Remember old equipment fingerprint, swing flag, swing time, hurt time, shared metadata; run `updateState`.
2. Overwrite `location.yaw = source.yBodyRot` (**body** yaw, replacing the look yaw the caller set) and `location.pitch = source.xRot`.
3. Build `MovementSnapshot(x, y, z, yaw, pitch, headYaw = source.yHeadRot, velocity = source.deltaMovement * movementScale, onGround)`.
   If it differs from the last one (exact equality on all fields): `positionSync(viewers, location, headYaw, velocity, onGround)` then `nametag.update(nametagLocation(location), viewers)`.
   Idle markers send nothing.
4. If the shared metadata list changed: *Set Entity Data* with that list.
5. `dirtyMetadata(viewers)`: *Set Entity Data* with dirty values (pose, flags, etc.).
6. If the equipment fingerprint changed: *Set Equipment* (6 slots).
7. If `swinging && (!oldSwinging || swingTime < oldSwingTime)`: *Animate* with action swing-main-hand (0) or swing-off-hand (3) depending on the player's swinging arm.
8. If `hurtTime > oldHurtTime`: *Hurt Animation* (`id`, player's hurt direction yaw).

**`sleep(location, viewers)`** (`NVF:257-262`): clone the location, pitch = 90,
`positionSync(viewers, loc, headYaw = loc.yaw, velocity 0, onGround true)`, then move the nametag.
It does not change the pose.

### 10.5 Camera (`NC:13-16`, `ARA:110-113`)

`setCamera(viewer, target)` sends a *Set Camera* packet for a real entity. Not used by
`PreviewService`; it belongs to the spectator feature and is listed only because it lives in the
same adapter.

---

## 11. Transformation math

Notation: `S = jar.scale()` (int), `unit = 1f / S`, `(jx, jy, jz)` = jar origin block,
`(cx, cy, cz)` = cell min corner, `sizeX/Y/Z = interiorSizeX/Y/Z`,
`halfX = sizeX / 2f` etc. A display's rendered box is
`entityPosition + translation + scale ∘ [0,1]³` (block models occupy the unit cube from the
entity origin; there is no centering).

### 11.1 EXTERIOR miniature blocks (`spawnExteriorBlocks`, `PS:982-994`)

- Entity position (all blocks of the jar, every assembly part): `origin = (jx + 0.5, jy, jz + 0.5)` in the outside world.
- `ε = 0.0005f`.
- For `InteriorBox(x, y, z, sx=1, sy=1, sz=1)`:
  - `translation = (-0.5 + x*unit + ε, y*unit + ε, -0.5 + z*unit + ε)`
  - `scale = (sx*unit - 2ε, sy*unit - 2ε, sz*unit - 2ε)`
- Resulting world min corner: `(jx + x/S + ε, jy + y/S + ε, jz + z/S + ε)`; edge length `1/S − 0.001`.
- Multi-cell assemblies: no per-part entity origin. `x, y, z` span the whole interior bounding
  box (`0 .. width*S` etc.), so blocks belonging to assembly cell `(ax, ay, az)` simply get
  translations in `[ax, ax+1)`, `[ay, ay+1)`, `[az, az+1)` (minus the 0.5 x/z origin shift).
- After the blocks, `spawnExteriorPortal(scene)` creates the portal display.

### 11.2 EXTERIOR portal face (`PS:996-1030`, `PS:1189-1194`)

- Only if `jar.hasPortal()`.
- Block data: `NETHER_PORTAL` with `axis = X` if the door faces NORTH/SOUTH, else `axis = Z`.
- Entity position: `(jx, jy, jz)` (jar origin, **no** 0.5 shift).
- `portalTransformation(jar, inward)`:
  `tile = doorBlock − jarOrigin = (doorX, doorY, doorZ)`; `offset = 0.501 − inward`;
  matrix = `translate(tileX, tileY, tileZ)` then
  NORTH `translate(0, 0, −offset)`, SOUTH `translate(0, 0, +offset)`, WEST `translate(−offset, 0, 0)`, EAST `translate(+offset, 0, 0)`.
  Scale is 1 (full-block portal model moved along the door normal).
- The entity is created with `inward = 0` but is only ever sent with a viewer-specific value:
  `inward = 0.2` (`FRONT_PORTAL_INWARD`) for viewers on the door side → offset `0.301`;
  `inward = −0.1` (`BACK_PORTAL_INWARD`) otherwise → offset `0.601`.
- `onPortalSide(viewer, portalX, portalZ, face)` with `portalX = jx + doorX`, `portalZ = jz + doorZ`:
  `planeX = portalX + (EAST ? 1.0 : WEST ? 0.0 : 0.5)`,
  `planeZ = portalZ + (SOUTH ? 1.0 : NORTH ? 0.0 : 0.5)`;
  result = `(viewer.x − planeX) * face.modX + (viewer.z − planeZ) * face.modZ > 0.1`.
  Y is ignored. Tests (`PST:11-25`): viewer `(11.2, 5.5)` is on the door side of an EAST portal
  at block x=10 but not of one at x=12; viewer `(9.8, 5.5)` is on the door side of a WEST portal
  at x=10 but not of an EAST one.

### 11.3 INTERIOR outside-world blocks (`spawnInteriorBlocks`, `PS:1032-1051`)

- Entity position (every interior display of the jar): the cell center
  `center = (cx + halfX, cy + halfY, cz + halfZ)` in the interior world. All displays live there
  because that position is kept loaded by the occupants; far blocks are reached purely by
  translation.
- For `OutsideSample(dx, dy, dz)`:
  - `translation = (dx*S − halfX, dy*S − halfY, dz*S − halfZ)`
  - `scale = (S, S, S)`
- Resulting world min corner: `(cx + dx*S, cy + dy*S, cz + dz*S)`, edge `S`. No epsilon/inset.

### 11.4 INTERIOR floor (`spawnInteriorFloor`, `PS:1053-1070`)

For each `FloorSample(cellX, cellY, cellZ, data)` with `renderable(material, includeGlass=true)`:
- `translation = (cellX*S − halfX, (cellY − 1)*S + 1 − 0.02 − halfY, cellZ*S − halfZ)`
- `scale = (S, S, S)`
- World box: x `[cx + cellX*S, +S]`, z likewise, y from `cy + (cellY−1)*S + 0.98` to
  `cy + cellY*S + 0.98` — i.e. the support block rendered as a cell-sized cube whose top face is
  0.02 below "one block above the cell's floor plane" (just under the walking surface on top of
  the barrier floor).

### 11.5 INTERIOR wall surfaces (`spawnAssemblySurfaces` / `cellSurfaceTransformation`, `PS:1090-1183`)

For every assembly cell and each face in the order `WEST, EAST, DOWN, UP, NORTH, SOUTH` whose
neighboring cell is **not** part of the assembly (internal faces are skipped), one display at
`center`:

Block data selection (`PS:1108-1110`):
- `door` = this cell is the door cell and this face is the door face.
- If `portalAtDoor && door` → nether portal oriented for that face.
- Else if `paneSides` and the face is horizontal → `GLASS_PANE` with connections: NORTH/SOUTH
  wall → `east=true, west=true`; WEST/EAST wall → `north=true, south=true` (`PS:1117-1126`).
- Else the supplied block data.

Transformation, with `T = 0.99`, `ext = 1 − T = 0.01`, `h = ext/2 = 0.005`, `E = S + ext`,
`o` = outward (only non-zero for the door face when a `doorOutward` is supplied):

Base `(x, y, z) = (cellX*S − halfX, cellY*S − halfY, cellZ*S − halfZ)`.

| Face | Translation | Scale |
|---|---|---|
| WEST | `(x + 0.01 − o, y − h, z − h)` | `(T, E, E)` |
| EAST | `(x + S − 1 + o, y − h, z − h)` | `(T, E, E)` |
| NORTH | `(x − h, y − h, z + 0.01 − o)` | `(E, E, T)` |
| SOUTH | `(x − h, y − h, z + S − 1 + o)` | `(E, E, T)` |
| UP | `(x − h, y + S − 1 + o, z − h)` | `(E, T, E)` |
| DOWN | `(x, y − o + 1 − 0.02, z)` | `(S, 0.1, S)` |

So each wall/ceiling is a ~1-block-thick slab occupying the outermost interior block layer of
that cell face, extended by 0.005 on each side in its plane; the floor is a 0.1-thick slab whose
bottom is at `y = 0.98` above the cell floor plane.

- **Normal interior scene** (`spawnInteriorGlassSurfaces`, `PS:1072-1074`):
  `spawnAssemblySurfaces(GLASS, paneSides=true, portalAtDoor=true, doorOutward=0)` — glass block
  floor/ceiling, glass-pane walls, nether portal on the door face.
- **Sealed scene** (`spawnSealedSurfaces`, `PS:1076-1088`): destroy-after-spawn replacement of
  `interiorBlocks` with `spawnAssemblySurfaces(BLACK_CONCRETE, paneSides=false, portalAtDoor=false,
  doorOutward=0.55)` (black on all exposed faces; the door face's black slab pushed 0.55 outward)
  plus, if the jar has a portal, `spawnDoorSurface(portalData(door), outward=0)` — a portal slab on
  the door face using the same face transformation. Then `sealed = true` and both invalid flags
  are cleared.

### 11.6 Markers: occupants shown outside (`updateOccupants`, `PS:1196-1215`)

For an occupant at interior position `p`:
- `mapped = (jx + (p.x − cx)/S, jy + (p.y − cy)/S, jz + (p.z − cz)/S)` in the outside world
  (written in code as `outsideLocation + (0.5 + ((p.x − cx)/S − 0.5), (p.y − cy)/S, 0.5 + ((p.z − cz)/S − 0.5))`).
- Mannequin scale argument = `1f / S` (render scale clamps at 0.0625, i.e. `S > 16` shows a
  1/16-size model at positions still mapped with the true `1/S`).
- Viewers: `scene.exteriorViewers`.

### 11.7 Markers: outside players shown inside (`updateOutsidePlayers`, `mapOutsideLocation`, `PS:1217-1249`)

For an outside player at `p`:
- `d = p − (jx, jy, jz)` (jar origin block corner);
- `mapped = (cx + d.x*S, cy + 1 + d.y*S, cz + d.z*S)` in the interior world. Note the constant
  **`+1` on y** (feet stand on top of the 1-block floor layer); the block displays of §11.3 have
  no such offset.
- Mannequin scale argument = `S` (render scale clamps at 16).
- Viewers: `scene.interiorViewers`.

### 11.8 Lighting, interpolation, culling summary

- Brightness is never overridden. Every miniature block is lit by the client's light value at
  `(jx+0.5, jy, jz+0.5)`; every interior display by the light at the cell center.
- No interpolation or teleport duration is set anywhere (all 0): transforms and positions snap.
- No glow, no shadow (radius 0), billboard fixed for blocks and `CENTER` for nametags.
- View range 128 on all displays; display culling width/height 0 (never frustum-culled).

---

## 12. Marker (avatar) management, built-in backend

Runs in the main tick and, when `update-ticks > 1`, also in `tickAvatars` every tick. If a
protocol backend is active both functions only remove all existing avatars
(`PS:1197-1200`, `PS:1218-1221`).

### 12.1 Occupant markers (`PS:1196-1215`)

Iterate `interiors.occupants(jar)` (order of the session map). Stop when
`present.size() >= exteriorMaximumPlayerMarkers` **or** `!exteriorEnabled`. For each: record as
present, compute the mapped location (§11.6), `updateAvatar(...)`. Afterwards remove avatars not
present. **Over cap:** occupants later in iteration order get no marker (and an existing marker
is destroyed).

### 12.2 Outside-player markers (`PS:1217-1239`)

If `!interiorShowPlayers` → remove all. Otherwise iterate players from a box query of half-extent
`outsideRadius` around `jar.outsideCenter()`; stop when `present.size() >= interiorMaximumPlayerMarkers`;
skip players with `distanceSquared(center) > radius²`; map (§11.7) and `updateAvatar`. Remove
absent ones. No game-mode/invisibility/vanish filtering (invisibility is mirrored as the
invisible flag on the mannequin). Markers are maintained even when the jar has no interior
viewers (packets then go to nobody).

### 12.3 `updateAvatar` (`PS:1253-1265`)

If no avatar exists for the target: `createMannequin(target, location, scale)`, store, and spawn
it for all current viewers. Then set the location's yaw/pitch from the target and call
`body.update(target, location, online(viewers))` (§10.4), which is what produces per-tick
movement packets.

### 12.4 Movement sync summary (per tick, per marker)

Read: target position (mapped), body yaw, pitch, head yaw, velocity × scale, on-ground, pose,
flags, shared metadata, six equipment slots, swing and hurt timers. Threshold: exact inequality
of the movement snapshot (no epsilon). Packets when changed: *Entity Position Sync* + *Rotate
Head* for the mannequin, *Entity Position Sync* + *Rotate Head* for the nametag; plus the
conditional metadata/equipment/animation packets of §10.4.

### 12.5 Sleeping bodies (spectator support)

- `sleepInside(player, jar, location)` (`PS:255-266`): `wake(player)`; get/create (or replace) the
  scene; drop any previous sleeper avatar for the player; clone the location with pitch 90;
  `createMannequin(player, sleeping, 1f)`; `body.sleep(sleeping, [])` (moves the handle, sends
  nothing); store in `scene.sleepers`; spawn for `scene.interiorViewers`.
- `sleepOutside(player, location)` (`PS:268-277`): same construction, stored in `outsideSleepers`
  with an empty viewer set, then `updateOutsideSleepers()`.
- `moveSleeper(playerId, source, target, location)` (`PS:279-296`): remove the sleeper avatar from
  the source scene and destroy it for that scene's interior viewers; if there was none, fall back
  to `sleepInside` for the online player and return. Otherwise get/create/replace the target
  scene, drop an existing sleeper there, `body.sleep(location, [])`, store, spawn for the target's
  interior viewers.
- `wake(playerId)` (`PS:298-304`): remove the sleeper avatar from every scene (destroying for
  interior viewers) and remove/destroy any outside sleeper.
- Sleeper mannequins are never `update()`d: they keep the pose, equipment and flags the player
  had at creation time, with scale 1 and pitch 90.

---

## 13. ProtocolEntityPreview (optional backend)

Functional description. Requires ProtocolLib and server internals (tracked-entity access).

### 13.1 Data model

- `Side { EXTERIOR, INTERIOR }` (`PEP:943`): EXTERIOR = interior entities mirrored to outside
  viewers at scale `1/S`; INTERIOR = outside entities mirrored to occupants at scale `S`
  (`PEP:273-275`).
- `MirrorKey(jarId, side, sourceUuid)` → `Mirror` (`PEP:84`, `PEP:958`). One mirror per source
  entity per jar per side, shared by all viewers.
- `mirroredSources: (worldId, entityId) → refcount` and `mirroredEntityIds: entityId → refcount`
  (concurrent; the latter is a cheap world-agnostic prefilter for the packet listener) (`PEP:85-86`, `PEP:314-323`).
- `forwardedHandles`: identity set of packet objects already relayed this tick (`PEP:87`, `PEP:945-955`).
- Single-thread daemon executor `WorldInAJar-protocol-preview` on which all packets are sent (`PEP:103-107`).
- `Mirror` fields (`PEP:533-558`): `id` (from the static counter starting at 1,900,000,000 and
  **decrementing**; never reset across reloads), `uuid` (= the real UUID when the source is a
  player, otherwise random), `sourceUuid`, `playerName`, `hiddenNameTeam`, `viewers`,
  per-viewer `relationships`, coalescing slots `pendingState` / `pendingMovement`, `jar`,
  `worldScale`, `sourceEntityId`, `sourceWorldId`, `lastMovement`, and delta-encoding state
  (`positionCodec`, `lastSentYRot`, `lastSentXRot`, `wasOnGround`, `positionSynced`,
  `syncTickCount`, `teleportDelay`).
- Other records: `SourceEntityKey`, `PacketIdentity`, `MirrorUpdate`, `RelationshipState(passengers, leashHolderId)`,
  relay target records, `CoordinateMapping(scale, offsetX, offsetY, offsetZ)` with
  `x(s) = s*scale + offsetX` etc., `SpawnState`, `MovementState`, `MovementSnapshot`,
  `EntityState`, `StateDelivery`, `MovementDelivery` (`PEP:944-985`).

### 13.2 Source selection and caps (`PEP:171-240`)

Called once per jar from the main tick (`update-ticks` period) with the scene's viewer sets.

- If exterior viewers exist: sources = entities in the interior world within the bounding box
  `[cell.min, cell.min + interiorSize]` that are `eligible` and inside one of the jar's assembly
  cells (`interiors.contains`); take the first `preview.exterior.max-entities` in query order.
- If interior viewers exist: sources = eligible entities from a box query of half-extent
  `outsideRadius` around `jar.outsideCenter()` with `distanceSquared <= radius²`; first
  `preview.interior.max-entities` in query order.
- `eligible(entity)` = valid and **not** a Display, Mannequin, Item (dropped item) or ItemFrame.
  Players, mobs, projectiles, vehicles, XP orbs etc. are included.
- A cap of 0 disables that side. **Over cap:** entities later in the server's query order are not mirrored.
- Mirrors of this jar whose key was not produced this round are removed (destroyed for all viewers).

### 13.3 Coordinate mapping (`PEP:242-275`)

With `o` = jar origin block corner (outside), `c` = cell min corner:
- EXTERIOR: `scale = 1/S`; `target = o + (source − c) / S`
  (`offset = o − c*scale`).
- INTERIOR: `scale = S`; `target = (c.x, c.y + 1, c.z) + (source − o) * S`
  (`offset = (c.x − o.x*S, c.y + 1 − o.y*S, c.z − o.z*S)`).
- Yaw/pitch are unchanged. `ProtocolPreviewMath.mapCoordinate(value, sourceOrigin, targetOrigin, scale) = targetOrigin + (value − sourceOrigin) * scale` (`PPM:6-8`) is used to map arbitrary points (damage source position) relative to the source entity's current and mapped positions (`PEP:841-852`).

### 13.4 Per-update sequence (`sync`, `PEP:184-200`)

1. Create missing mirrors; sort updates so non-projectiles (priority 0) come before projectiles (1).
2. `prepare` each: store jar and world scale; re-register the source index if the source's entity
   id or world changed; destroy the mirror for viewers no longer desired.
3. `spawnFor` each: spawn for desired viewers not yet in `viewers`.
4. `syncFor` each: for every active viewer sync relationships, then queue one full state delivery.

### 13.5 Spawn (`PEP:613-654`)

- Requires the source's server-side tracker entry; builds the server's native add-entity packet to
  read its `data` field. If unavailable or not an add-entity packet → not spawned this round
  (retried on the next update).
- `data`: non-projectile → the native value. Projectile → the mirror id of its owner if the owner
  is mirrored on the same jar/side and visible to this viewer; otherwise `0`; except a fishing
  hook without a mirrored owner, which is **not spawned at all**.
- Packets (sent together, in order, on the packet thread):
  1. For player sources only: *Set Player Team* (create) for a private team named
     `"wiaj" + base36(unsigned id)` with name-tag visibility `NEVER` containing the player's name
     (hides the vanilla name tag of the mirror) (`PEP:897-903`).
  2. *Add Entity*: mirror `id`, mirror `uuid`, mapped position, source pitch, yaw, **the source's
     real entity type** (players are spawned as real player entities using the real UUID, relying
     on the viewer already having that player's tab-list entry), `data`, velocity × world scale,
     head yaw.
- Resets the delta-encoding state to the spawn position/rotation.

### 13.6 State sync (every update, `PEP:675-733`)

A snapshot is taken on the server thread and delivered on the packet thread; only the latest
pending snapshot per mirror is sent (older ones are overwritten). Packets, in order:
1. *Set Entity Data*: **all** of the source's synched data, rewritten by `hiddenNametagMetadata`
   (`PEP:415-449`): the lowest-id boolean field (custom-name-visible) forced `false`; the
   lowest-id optional-component field (custom name) forced empty; on the EXTERIOR side the
   sprinting bit `0x08` of the shared-flags byte (id 0) is cleared.
2. For living sources: *Update Attributes* with all the source's syncable attributes (mirror id).
3. For living sources: *Update Attributes* with `scale = clamp(source.getScale() * worldScale, 0.0625, 16)`.
4. For living sources: *Set Equipment* with `MAINHAND, OFFHAND, FEET, LEGS, CHEST, HEAD`.

Position/rotation are deliberately excluded here. Non-living entities receive no scale (they
render at native size at the mapped position).

### 13.7 Movement (every server tick, `PEP:165-168`, `PEP:741-839`)

A dedicated repeating task (delay 1, period 1). Per mirror with viewers and a valid source:
read `(x, y, z, yaw, pitch, headYaw, onGround)`; if identical to the previous tick do nothing.
Otherwise queue a movement delivery (latest wins) which emits, mimicking vanilla entity tracking:

- Target = mapped position; velocity = source velocity × world scale; yaw/pitch packed to bytes.
- Deltas are encoded as `round(coord * 4096)` differences against the last sent base position.
- If any delta is outside the signed 16-bit range, **or** more than 400 movement updates have
  passed since the last full sync, **or** the on-ground flag changed → *Entity Position Sync*
  (position, velocity, yaw, pitch, onGround) and reset the base.
- Else: `moved` = squared distance from base `>= 7.6293945e-6`; `sendPos = moved || updateCount % 60 == 0`;
  `rotationChanged` = packed yaw or pitch differs by ≥ 1. Send *Move Entity Pos+Rot*, *Pos*, or
  *Rot* accordingly (or nothing).
- Always: *Rotate Head* (mirror id, packed head yaw).
- Non-living sources only: *Set Entity Motion* with the scaled velocity.
- The counters advance per movement update (ticks in which the source changed), not per server
  tick. The delta-encoding state is one per mirror, shared by all its viewers.

### 13.8 Intercepted outgoing packets (`PEP:111-159`, `PEP:325-413`)

A ProtocolLib listener observes these server→client packet types. Movement packets are
deliberately *not* intercepted. The original packet is never cancelled or modified.

Common handling: read the first integer field (entity id); ignore if not in `mirroredEntityIds`;
ignore if this exact packet object was already handled this tick (the server sends one object to
many viewers; the mark is cleared by a task on the next tick); deep-clone the packet (except
relationship packets); hop to the server thread; resolve the receiving player's world as the
source world and require `(world, id)` in `mirroredSources`; then:

| Packet type | Rewrite / relay |
|---|---|
| `ANIMATION`, `ENTITY_STATUS`, `HURT_ANIMATION`, `ENTITY_EFFECT`, `REMOVE_ENTITY_EFFECT`, `ENTITY_EQUIPMENT`, `ENTITY_HEAD_ROTATION`, `ENTITY_SOUND` | Generic `relay`: for every mirror whose stored source matches, clone and replace the first integer with the mirror id; send to the mirror's online viewers. No coordinate or volume changes. |
| `ENTITY_METADATA` | Rebuilt as *Set Entity Data* for the mirror id with the same filter as §13.6 item 1 (hide name tag, strip sprint bit on EXTERIOR). |
| `PROJECTILE_POWER` | New packet with the mirror id and `accelerationPower * worldScale`. |
| `DAMAGE_EVENT` | New packet with the mirror id; cause and direct-attacker entity ids remapped to their mirrors on the same jar/side (or `-1` = none); optional source position mapped with §13.3; damage type unchanged. |
| `COLLECT` | The first int is the collected entity. New packet (collected mirror id, collector mirror id, amount) sent only to viewers who see both mirrors; dropped if the collector has no mirror. |
| `ATTACH_ENTITY`, `MOUNT` | Not relayed verbatim: triggers `syncRelationships` for the matching mirrors. |

Relationship sync (`PEP:854-895`), per viewer: passengers = mirror ids of the source's passengers
that this viewer sees; if changed (and either list non-empty) send *Set Passengers* (vehicle =
mirror id). Leash: for living sources the holder's mirror id (or 0 = none); if changed (and
non-zero, or previously > 0) send *Set Entity Link*.

All sends use ProtocolLib with packet filters disabled, so relayed packets are not re-intercepted (`PEP:498`).

### 13.9 Removal

- Mirror destroy for a viewer (`PEP:928-940`): *Remove Entities*(id); for player sources also
  *Set Player Team* (remove the private team) and, if the real player is online and belongs to a
  real scoreboard team, a *Set Player Team* "add player" packet restoring that membership.
- `remove(jarId)`, `removeSource(sourceUuid)` (called before respawn/cross-world teleport so the
  viewer never has a mirror with the same UUID as a real player about to be tracked),
  `forget(playerId)` (drop a quitting viewer without packets), `stop()` (cancel task, remove
  listener, destroy all mirrors, clear indexes, let the executor drain) (`PEP:277-304`).

---

## 14. Threading summary

| Work | Thread |
|---|---|
| Event capture (`transportBlock`) | Whatever thread fires the event (server thread in practice); only inserts into concurrent sets. |
| Routing block events to jars | `WorldInAJar-preview-router`. |
| Marking scenes invalid, session sync | Server thread (task). |
| Chunk loading and `getChunkSnapshot` | Server thread, 4 chunks per tick. |
| Sampling, exposure tests, occlusion ray tracing, fingerprinting | `WorldInAJar-block-preview`. |
| Creating display entities, spawning/destroying, viewer tracking, markers | Server thread. |
| Protocol backend packet construction and sending | `WorldInAJar-protocol-preview`; snapshots taken on the server thread. |

---

## 15. Performance design (every optimization applied)

1. **Fingerprint gating** — block scenes are respawned only when the sampled data hash changes;
   periodic rescans normally cost zero packets (`PS:545`, `PS:568`).
2. **Dirty flags + viewer gating** — a side is scanned only if it is invalid *and* has at least
   one viewer; flags persist until a viewer appears (`PS:478-480`, `PS:355-358`).
3. **Event-driven invalidation with coalescing** — block events are deduplicated in a set,
   routed off-thread, merged per jar as a bitmask, applied in one server task, and optionally
   delayed by `block-update-ticks` so bursts cause one scan (`PS:1408-1468`).
4. **Off-thread routing against immutable route snapshots** — the event handler retains no
   server objects and does no geometry on the server thread (`PS:193-199`, `PS:1389-1406`).
5. **One scan at a time per scene**, with automatic follow-up if invalidated mid-scan (`PS:473`, `PS:579-581`).
6. **Chunk snapshots + off-thread sampling** — the server thread only copies chunks; all
   per-block iteration, hashing and ray tracing is on a worker (`PS:496-523`).
7. **Per-tick budgets** — 4 chunk snapshots per tick per capture and 4 chunk-ticket loads per
   tick, spread over ticks through re-scheduled tasks (`PS:598`, `PS:713`).
8. **Slow fallback reconciliation** — full rescan/placement validation only every
   `block-refresh-ticks`; `isPlaced` never loads chunks (`PS:311-313`, `PS:1307-1316`).
9. **Exposure culling** — blocks whose six neighbors are all occluding are never sent (`PS:971-975`).
10. **View-independent occlusion culling** for the interior view, traced from eye points on the
    jar shell, so the result is shared by all occupants and stable under movement (`PO:6-19`).
    Includes a cheap six-neighbor early-out, back-face rejection, covered-face rejection, and a
    bounded voxel march.
11. **Occlusion cache** — LRU of 64 results keyed by jar placement/geometry and validated by a
    64-bit fingerprint of the occluder grid; rays are retraced only when nearby blocks change (`PS:65-73`, `PS:878-882`).
12. **Bit-packed occluder grid** (`long[]` bitsets) for cache-friendly lookups and hashing (`PO:211-227`).
13. **Culling before the cap** — visibility is decided before the `max-blocks` budget is spent,
    so the budget buys only visible blocks (`PS:846-847`).
14. **Nearest-first sampling** with cached, pre-sorted offset lists per (radius, dimensions) (`PS:926-947`).
15. **Hard caps** on blocks, markers and mirrored entities with clamped upper bounds (§2).
16. **Small viewer radius** for the miniature (default 6 blocks) and packets sent only to tracked viewers.
17. **Viewer-set diffing** — spawn/destroy only on set changes; equal sets are a no-op (`PS:421`).
18. **Idle-marker deduplication** — mannequins compare a movement snapshot and send nothing when
    unchanged; metadata uses dirty-only packets; equipment uses a hash fingerprint; shared
    metadata is compared before re-assigning (`NVF:230-246`, `NVF:336`).
19. **Split cadence** — visibility/blocks at `update-ticks`, marker movement every tick (`PS:135-140`).
20. **Session reconciliation throttled** under the protocol backend (`PS:314-319`).
21. **Chunk tickets only while a side has viewers**, released as soon as it has none (`PS:663-684`).
22. **Single entity anchor per side** (jar origin / cell center) so previews never depend on
    far chunks being loaded on the client (`PS:1033-1036`).
23. **New-before-old replacement** to avoid flicker without needing diffs (`PS:556-562`, `PS:574-575`).
24. **Sub-pixel shrink (ε = 0.0005)** to avoid z-fighting between touching miniature cubes and the glass (`PS:985-986`).
25. **Protocol backend**: packet work on a dedicated thread; latest-wins coalescing of state and
    movement deliveries; vanilla-style delta movement instead of teleports; per-tick movement
    change detection; concurrent prefilter by entity id before any server-thread work; packet
    object de-duplication (`PEP:702-712`, `PEP:741-798`, `PEP:121-128`).

---

## 16. Subtle behaviors / easy-to-miss details

1. `preview.interior.outside-radius` falls back to **6** in code but ships as **12** in
   `config.yml` (`PS:1346`, `PEP:102`, `CFG:77`).
2. The config comment says protocol previews include "items", but dropped items and item frames
   are explicitly excluded (`CFG:71`, `PEP:234-240`).
3. `transportPlayer` and its router/apply path have no callers; `removeOrphans` cleans a PDC key
   nothing writes; `NmsVirtualNametag.update(location, scale, viewers)` is unused; `InteriorBox`
   sizes are always 1.
4. The portal display is created inside `spawnExteriorBlocks`, so it only exists after the first
   successful exterior scan, and is recreated on every exterior rebuild (`PS:993`, `PS:552-562`).
5. The portal entity is shared but its transform is viewer-specific: it is mutated immediately
   before each per-viewer send; `exteriorEntities()` deliberately excludes it.
6. Portal side uses only X/Z and a 0.1 dead zone; it is re-evaluated only on the main tick.
7. Exterior displays anchor at `origin + (0.5, 0, 0.5)` and compensate with `−0.5` in the
   translation; the portal anchors at the raw origin.
8. Interior sampling skips x/z boundary layers and the top layer but **not** y = 0; barriers,
   structure voids, air and (for the miniature only) plain `GLASS` are never rendered. Stained
   glass and glass panes are rendered.
9. Outside sampling skips the jar's own cells and the block directly under any cell (drawn as the
   floor instead). A floor sample exists only for cells with no cell beneath.
10. Outside players are mapped with `y + 1`, outside blocks are not; the floor display sits at
    `+0.98`. These offsets are intentional and differ.
11. Marker scale is clamped to `[1/16, 16]` while positions and velocities use the true scale, so
    for `scale > 16` markers are too large (outside) / too small (inside) relative to the blocks.
12. Mannequin yaw sent to clients is the player's **body** yaw; head yaw goes separately.
13. Miniature mannequins never show sprinting; giant ones do.
14. The mannequin UUID is random and no player-info/tab-list packets are used; the skin travels
    in the mannequin's profile data. The name is a separate text display, not a custom name.
15. Spawn sends *all* metadata fields (including defaults), not just non-default ones.
16. Sleeper bodies are created at scale 1 with pitch 90 and whatever pose the player had; `sleep`
    does not set a sleeping pose and they are never updated afterwards.
17. `forget(player)` removes viewer ids without destroy packets and does not touch that player's
    own sleeper avatars.
18. `seal(jar)` destroys the scene's sleepers (via `removeScene`), whereas `replaceScene` carries
    them over.
19. Sealed scenes show to occupants even when `preview.interior.enabled` is false; they have no
    chunk tickets and are skipped by `tickAvatars` and `refreshInvalidBlocks`.
20. Scene replacement is by value inequality of the record, but scan results are matched by
    reference identity of the record.
21. `isPlaced` returns **true** when any footprint chunk is unloaded.
22. Routes are rebuilt only in `start/refresh/remove/seal`; a jar that first appears through the
    periodic tick has no route until one of those runs.
23. `interiorViewChunks` and each `JarRoute` capture `outsideRadius` at creation.
24. The interior route test is a box; the sampled region is a rounded-box (Euclidean) volume.
25. A real fingerprint equal to `Integer.MIN_VALUE` would be treated as a failure and rescanned forever.
26. On scan failure the flags are re-armed but no immediate retry happens; the next main tick retries.
27. If the service stops mid-capture, the capture future may never complete; this is harmless
    because scenes are discarded.
28. Missing chunks and out-of-range Y read as AIR, which makes neighbors "exposed" and never occluding.
29. Occlusion ignores the starting voxel of each ray and treats overshoot/guard exhaustion as visible (errs toward showing).
30. Over-cap warnings are logged only when the exterior fingerprint changes, and trigger at
    `size >= max` (also when exactly at the cap).
31. Viewer sets may contain UUIDs of players for whom no spawn was sent (offline at the time);
    they are not retried until they leave and re-enter the set.
32. Outside markers are maintained even with zero interior viewers, and occupant markers even
    with zero exterior viewers.
33. `updateViewers` dereferences `jar.outsideCenter()` without a null check; an unloaded outside
    world is only caught on scene creation or on the reconciliation tick.
34. Protocol mirror ids start at 1.9 billion and count down; the counter is static.
35. Protocol player mirrors reuse the real player's UUID and entity type and need the private
    hidden-name team; destroying one restores the real team membership.
36. Protocol movement uses one delta-encoding state per mirror for all viewers, and its "60/400"
    periods count movement updates, not ticks.
37. Protocol state (metadata, attributes, equipment) is re-sent in full to all active viewers on
    every `update-ticks` cycle; there is no diffing.
38. Fishing hooks are mirrored only when their owner is mirrored and visible to that viewer.
39. With the protocol backend active, the built-in avatar maps are emptied every tick and the
    per-tick avatar task is not scheduled.
40. `stop()` resets `updatePeriodTicks` to 1 and does not clear the `outsideOffsets` cache.
