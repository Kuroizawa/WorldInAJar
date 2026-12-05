# 01 — Core geometry and data (Java behavioral specification)

Source of truth: `~/IdeaProjects/WorldInAJar` at commit `5a11930` ("Release 1.2.1").
Package: `worldInAJar`. All citations are `File.java:line` relative to
`src/main/java/worldInAJar/` (tests: `src/test/java/worldInAJar/`).

This document describes exactly what the Java does. It does not propose a port design.

Classes covered, in order:

1. [Shared conventions](#0-shared-conventions-used-by-every-class)
2. [`CellLayout`](#1-celllayout)
3. [`JarPart`](#2-jarpart)
4. [`JarAssembly`](#3-jarassembly)
5. [`JarRecord`](#4-jarrecord)
6. [`JarRepository`](#5-jarrepository)
7. [`CombinationPlanner`](#6-combinationplanner)
8. [`InteriorBoundary`](#7-interiorboundary)
9. [`DoorwayCollision`](#8-doorwaycollision)
10. [`PortalAttachmentGeometry`](#9-portalattachmentgeometry)
11. [`PreviewOcclusion`](#10-previewocclusion)
12. [`ProtocolPreviewMath`](#11-protocolpreviewmath)
13. [`SpectatorRecovery`](#12-spectatorrecovery)
14. [`JarItems`](#13-jaritems)
15. [`JarItemLoreService`](#14-jaritemloreservice)
16. [Config and plugin.yml keys referenced](#15-configyml--pluginyml-keys-referenced-by-these-classes)
17. [Thread-safety summary](#16-thread-safety-summary)
18. [Subtle behaviors](#17-subtle-behaviors--easy-to-miss-details)

---

## 0. Shared conventions used by every class

### 0.1 Number semantics

- `int` is a 32-bit signed two's-complement integer. Unless a method is stated to use
  "exact" arithmetic (`Math.addExact` / `Math.multiplyExact`, which throw
  `ArithmeticException` on overflow), `+ - *` **wrap silently** on overflow.
- Integer division `/` truncates toward zero (`7 / 2 == 3`, `-7 / 2 == -3`).
- `double` is IEEE-754 binary64, `float` is binary32, `long` is 64-bit signed.
- `(int) someDouble` truncates toward zero, saturates at `Integer.MIN_VALUE`/`MAX_VALUE`,
  and maps `NaN` to `0`.

### 0.2 `BlockFace` direction vectors (Bukkit `org.bukkit.block.BlockFace`)

`getModX()/getModY()/getModZ()` for the faces that matter:

| Face  | modX | modY | modZ |
|-------|------|------|------|
| NORTH | 0    | 0    | -1   |
| SOUTH | 0    | 0    | +1   |
| EAST  | +1   | 0    | 0    |
| WEST  | -1   | 0    | 0    |
| UP    | 0    | +1   | 0    |
| DOWN  | 0    | -1   | 0    |

The enum also contains `SELF` (0,0,0) and diagonal faces (`NORTH_EAST` = (1,0,-1), etc.).
"Horizontal" in this codebase means exactly one of `NORTH`, `SOUTH`, `EAST`, `WEST`
(`JarRecord.java:152-155`, `PortalAttachmentGeometry.java:52-55`). The enum constant names
(`"NORTH"`, ...) are what is persisted in `jars.yml`.

### 0.3 Coordinate spaces

| Name | Meaning |
|------|---------|
| *assembly cell* / *local cell* | Integer `(x, y, z)` in units of whole outside glass blocks, relative to the jar record's origin `(JarRecord.x, y, z)`. One cell = one outside glass block = a `scale`×`scale`×`scale` cube of interior blocks. |
| *outside/world block* | Absolute block coordinates in the outside world. `world = record origin + cell`. |
| *interior local* | `(localX, localY, localZ)` each in `0 .. scale-1`, position of an interior block within one cell. |
| *interior world* | Absolute block coordinates in the interior world: `cellOrigin + cell * scale + local`. `cellOrigin` comes from `CellLayout`. |
| *outside-block offset space* (occlusion) | Real-valued coordinates in units of outside blocks, relative to the jar record origin; cell `(cx,cy,cz)` occupies `[cx,cx+1)×[cy,cy+1)×[cz,cz+1)`. |

---

## 1. `CellLayout`

File: `CellLayout.java` (27 lines). `public final class`, private constructor
(`CellLayout.java:4`), static-only, no state.

**Purpose.** Maps a jar's persistent, never-reused *cell index* (allocated by `JarRepository`)
to the minimum corner of that jar's region in the single shared interior world. Indices are laid
out on an expanding square "shell" pattern in the +X/+Z quadrant so earlier indices never move as
more are allocated.

### 1.1 `static Cell cell(int index, int scale, int gap, int baseY)` — `CellLayout.java:6-21`

Algorithm (exactly):

1. `side = max(1, (int) ceil(sqrt(index + 1.0)))` — computed in `double`
   (`CellLayout.java:7`).
2. `rowStart = (side - 1) * (side - 1)` (`:8`).
3. `offset = index - rowStart` (`:9`).
4. If `offset < side`: `x = side - 1; z = offset` (`:12-14`).
   Else: `x = offset - side; z = side - 1` (`:15-18`).
5. `stride = scale + gap` (`:19`).
6. Return `Cell(x * stride, baseY, z * stride)` (`:20`).

Resulting grid coordinates `(x, z)` for the first indices:

| index | side | rowStart | offset | (x, z) |
|-------|------|----------|--------|--------|
| 0 | 1 | 0 | 0 | (0, 0) |
| 1 | 2 | 1 | 0 | (1, 0) |
| 2 | 2 | 1 | 1 | (1, 1) |
| 3 | 2 | 1 | 2 | (0, 1) |
| 4 | 3 | 4 | 0 | (2, 0) |
| 5 | 3 | 4 | 1 | (2, 1) |
| 6 | 3 | 4 | 2 | (2, 2) |
| 7 | 3 | 4 | 3 | (0, 2) |
| 8 | 3 | 4 | 4 | (1, 2) |
| 9 | 4 | 9 | 0 | (3, 0) |

So ring `side` (containing indices `(side-1)^2 .. side^2 - 1`) first walks the column
`x = side-1` with `z = 0 .. side-1` (the corner `(side-1, side-1)` belongs to this column
walk), then the row `z = side-1` with `x = 0 .. side-2`. Note the row is walked from `x = 0`
upward, **not** back from the corner — it is not a true spiral despite the test name.

No validation. Negative `index`: `sqrt` of a negative is `NaN`, `ceil(NaN)` is `NaN`,
`(int) NaN == 0`, so `side = 1`, `rowStart = 0`, `offset = index < 1`, giving `x = 0`,
`z = index` (negative). Not reachable in practice because indices start at 0.

**Parameter naming trap.** The parameter is called `scale` but the only production caller passes
the configured *allocation stride*, not the jar's scale:
`InteriorService.cell(jar) = CellLayout.cell(jar.cell(), stride, gap, baseY)`
(`InteriorService.java:77`) where (`InteriorService.java:56-58`):

- `gap    = config.getInt("interior.cell-gap", 8)` (shipped `config.yml` value: `24`)
- `baseY  = config.getInt("interior.base-y", 64)`
- `stride = config.getInt("interior.allocation-stride", 320)`

So with the shipped config the spacing between cell origins is `320 + 24 = 344` blocks, and it
is independent of `jar.scale`. These values are read once in the `InteriorService` constructor.

### 1.2 `record Cell(int minX, int minY, int minZ)` — `CellLayout.java:23-26`

Value type with structural equality (used by tests via `assertEquals`).

- `int centerX(int scale) = minX + scale / 2` (integer division) (`:24`).
- `int centerZ(int scale) = minZ + scale / 2` (`:25`).

### 1.3 Unit tests — `CellLayoutTest.java`

| # | Test (`file:line`) | Given | When | Then |
|---|---|---|---|---|
| 1 | `allocationIsStableAndUnique` (`CellLayoutTest.java:11-18`) | `scale=320, gap=8, baseY=64` | `cell(index, 320, 8, 64)` for every `index` in `0..499` | Every result has `minY == 64`; the pair `(minX, minZ)` is unique across all 500 indices. |
| 2 | `startsInExpectedSquareSpiralRings` (`CellLayoutTest.java:20-25`) | `scale=320, gap=8, baseY=64` (stride 328) | indices 0,1,2,3 | `cell(0) == Cell(0, 64, 0)`; `cell(1) == Cell(328, 64, 0)`; `cell(2) == Cell(328, 64, 328)`; `cell(3) == Cell(0, 64, 328)`. |

---

## 2. `JarPart`

File: `JarPart.java` (23 lines). `public record JarPart(int x, int y, int z, int width, int height, int depth)`.

**Purpose.** One axis-aligned cuboid of assembly cells. Occupies cells
`x .. x+width-1`, `y .. y+height-1`, `z .. z+depth-1`. An assembly is a list of
non-overlapping parts; a part corresponds to "one jar that was attached" and is the unit that
can be detached again.

### 2.1 Fields

| Field | Type | Meaning |
|---|---|---|
| `x`, `y`, `z` | int | Minimum corner in assembly-cell coordinates. May be negative. |
| `width` | int | Extent along X, `>= 1`. |
| `height` | int | Extent along Y, `>= 1`. |
| `depth` | int | Extent along Z, `>= 1`. |

Equality/hash are structural over all six fields (record semantics). `toString` is the record
default: `JarPart[x=0, y=0, z=0, width=1, height=1, depth=1]`.

### 2.2 Constructors

- Canonical (compact) constructor (`JarPart.java:8-12`): if
  `width < 1 || height < 1 || depth < 1` throw
  `IllegalArgumentException("Jar part dimensions must be positive")`.
- Legacy flat constructor `JarPart(int x, int z, int width, int depth)`
  (`JarPart.java:4-6`): delegates to `(x, 0, z, width, 1, depth)`. **Argument order is
  `x, z, width, depth`** — the second argument is Z, not Y.

### 2.3 Methods

- `boolean contains(int cellX, int cellY, int cellZ)` (`JarPart.java:14-18`):
  `cellX >= x && cellX < x + width && cellY >= y && cellY < y + height && cellZ >= z && cellZ < z + depth`
  (non-exact addition).
- `JarPart translated(int dx, int dy, int dz)` (`JarPart.java:20-22`): new part
  `(x+dx, y+dy, z+dz, width, height, depth)` (non-exact addition; always allocates a new
  value, even for a zero delta).

No dedicated test file; exercised through `JarAssemblyTest`.

---

## 3. `JarAssembly`

File: `JarAssembly.java` (130 lines). `public final class`, immutable.
Javadoc: "Immutable, validated shape of a jar assembly." (`JarAssembly.java:9`).

**Purpose.** A validated set of non-overlapping `JarPart`s with a cached occupied-cell index and
bounding box.

### 3.1 Fields (`JarAssembly.java:11-18`)

| Field | Type | Meaning |
|---|---|---|
| `parts` | immutable `List<JarPart>` | Defensive copy of the constructor argument, **order preserved**. |
| `cells` | unmodifiable insertion-ordered set of `Cell` | Every occupied cell. Iteration order is defined (see 3.2). |
| `minX, minY, minZ` | int | Minimum of each part's `x/y/z` (inclusive bound). |
| `maxX, maxY, maxZ` | int | Maximum of each part's `x+width`, `y+height`, `z+depth` (**exclusive** bound). |

Nested `public record Cell(int x, int y, int z)` (`JarAssembly.java:129`): value type with
structural equality/hash; used as a set/map key throughout the plugin.

### 3.2 Constructor `JarAssembly(List<JarPart> parts)` — `JarAssembly.java:20-62`

1. If `parts == null` or empty → `IllegalArgumentException("A jar assembly needs at least one part")` (`:21-23`).
2. `this.parts = List.copyOf(parts)` (`:24`) — immutable copy; a `null` element throws
   `NullPointerException`.
3. Pass 1 over the parts in order (`:29-38`), using **exact** arithmetic:
   - `minimumX = min(minimumX, part.x)` (same for Y, Z), seeded with `Integer.MAX_VALUE`.
   - `maximumX = max(maximumX, addExact(part.x, part.width))` (same for Y/height, Z/depth),
     seeded with `Integer.MIN_VALUE`.
   - `cellCount = addExact(cellCount, multiplyExact(multiplyExact(width, height), depth))`.
   - Any overflow throws `ArithmeticException` (not `IllegalArgumentException`).
4. Create an insertion-ordered hash set pre-sized for `cellCount` (`:40`; sizing helper
   `hashCapacity` at `:124-127` is a pure performance detail: `expected < 3 → expected + 1`;
   `expected < 2^30 → ceil(expected / 0.75)`; else `Integer.MAX_VALUE`).
5. Pass 2 over the parts in order (`:41-54`): for `x` from `part.x` to `part.x+width-1`
   (outer), `y` from `part.y` to `part.y+height-1` (middle), `z` from `part.z` to
   `part.z+depth-1` (inner): insert `Cell(x, y, z)`. If the cell was already present →
   `IllegalArgumentException("Jar parts cannot overlap")`.
6. Store the set as unmodifiable and the six bounds (`:55-61`).

**Cell iteration order** (observable through `cells()`): parts in list order; within a part X
outermost ascending, then Y, then Z innermost ascending.

There is **no connectivity check**: parts may be disjoint, touch only at edges/corners, or
enclose holes. There is no requirement that the minimum corner is the origin (see
`normalized()`).

### 3.3 Static factories (`JarAssembly.java:64-70`)

- `single()` → one part `JarPart(0, 0, 1, 1)` i.e. `(x=0,y=0,z=0,w=1,h=1,d=1)`. Returns a
  **new** instance on every call (no singleton).
- `rectangle(int width, int depth)` → one part `(0, 0, 0, width, 1, depth)`.
- `cuboid(int width, int height, int depth)` → one part `(0, 0, 0, width, height, depth)`.

Invalid dimensions surface as the `JarPart` exception.

### 3.4 Accessors

- `parts()` → the immutable list (same instance every call) (`:72`).
- `minX() minY() minZ() maxX() maxY() maxZ()` (`:73-78`).
- `width() = maxX - minX`, `height() = maxY - minY`, `depth() = maxZ - minZ` (`:79-81`) —
  bounding-box extents, not cell counts.
- `cells()` → the cached unmodifiable set, **same instance every call** (tested with
  `assertSame`) (`:93`).

### 3.5 `normalized()` — `JarAssembly.java:83-85`

If `minX == 0 && minY == 0 && minZ == 0` return `this` (same instance); else return
`translated(-minX, -minY, -minZ)`. Part order is preserved.

### 3.6 `translated(int dx, int dy, int dz)` — `JarAssembly.java:87-90`

If all three deltas are zero return `this`. Otherwise construct a new `JarAssembly` from each
part's `translated(dx, dy, dz)`, in the same order (full re-validation runs again).

### 3.7 `contains(int cellX, int cellY, int cellZ)` — `JarAssembly.java:95-99`

Return `false` if outside the bounding box (`cellX < minX || cellX >= maxX || ...` for all three
axes); otherwise return whether `Cell(cellX, cellY, cellZ)` is in the cell set.

### 3.8 `partAt(int cellX, int cellY, int cellZ)` — `JarAssembly.java:101-105`

If `!contains(...)` return `null`. Otherwise return the **first** part in list order whose
`contains` is true (exactly one can match because parts cannot overlap).

### 3.9 `without(JarPart removed)` — `JarAssembly.java:107-111`

1. Copy `parts` into a mutable list.
2. Remove the **first** element equal (structurally) to `removed`.
3. If nothing was removed, or the list is now empty, return `null`.
4. Return `new JarAssembly(remaining).normalized()`.

### 3.10 Equality, hash, string (`JarAssembly.java:113-122`)

- `equals`: same instance, or other is a `JarAssembly` whose `parts` list is equal — i.e.
  **same parts in the same order**. Two assemblies covering identical cells with a different
  part decomposition or order are *not* equal.
- `hashCode` = `parts.hashCode()`.
- `toString` = `"JarAssembly[parts=" + parts + ']'`, e.g.
  `JarAssembly[parts=[JarPart[x=0, y=0, z=0, width=1, height=1, depth=1]]]`.

### 3.11 Unit tests — `JarAssemblyTest.java`

Reminder: 4-argument `JarPart(a, b, c, d)` means `(x=a, y=0, z=b, width=c, height=1, depth=d)`.

| # | Test (`file:line`) | Given | When | Then |
|---|---|---|---|---|
| 1 | `supportsNonRectangularPartsAndHoles` (`:12-24`) | Assembly of parts `(x0,z0,w2,d1)`, `(x0,z1,w1,d2)`, `(x2,z2,w1,d1)` — cells `(0,0,0) (1,0,0) (0,0,1) (0,0,2) (2,0,2)`; note `(2,0,2)` is not face-adjacent to anything | read properties | `width() == 3`; `depth() == 3`; `cells().size() == 5`; `contains(1,0,1) == false`; `contains(2,0,2) == true`. |
| 2 | `rejectsOverlappingParts` (`:26-30`) | parts `(x0,z0,w2,d2)` and `(x1,z1,w1,d1)` | construct | throws `IllegalArgumentException`. |
| 3 | `normalizationPreservesRelativeLayout` (`:32-41`) | parts `(x-2,z4,w1,d1)` and `(x1,z6,w2,d1)` | `.normalized()` | `parts[0] == JarPart(0,0,0,1,1,1)`; `parts[1] == JarPart(3,0,2,2,1,1)`; `width() == 5`; `depth() == 3`. |
| 4 | `removingPartReturnsNormalizedRemainingAssembly` (`:43-53`) | `removed = (x0,z0,w1,d1)`; assembly `[removed, (x2,z1,w1,d2), (x3,z2,w1,d1)]` | `assembly.without(removed)` | non-null; `parts == [JarPart(0,0,0,1,1,2), JarPart(1,0,1,1,1,1)]`. |
| 5 | `defaultPortalTileIsExposedOnRequestedFace` (`:55-64`) | assembly `[(x0,z0,w2,d1), (x0,z1,w1,d2)]` (an L) | `east = JarRecord.defaultPortalCell(assembly, EAST)` | `assembly.contains(east)` is true; `assembly.contains(east.x+1, east.y, east.z)` is false. (Actual value by the algorithm in 4.6: `(1,0,0)`.) |
| 6 | `portalCannotBeStoredOnInternalFace` (`:66-72`) | — | `new JarRecord(randomUUID, randomUUID, "world", 0, 64, 0, EAST, doorX=0, doorY=0, doorZ=0, cell=0, scale=32, parts=[(x0,z0,w2,d1)], placed=true)` | throws `IllegalArgumentException` (cell `(1,0,0)` east of the door cell is part of the assembly). |
| 7 | `supportsVerticalPartsAndOpenSharedFaces` (`:74-85`) | parts `(0,0,0,1,1,1)` and `(0,1,0,1,1,1)` | read | `height() == 2`; `cells().size() == 2`; `contains(0,0,0)`; `contains(0,1,0)`; `!contains(0,2,0)`. |
| 8 | `normalizationPreservesVerticalOffsets` (`:87-96`) | parts `(0,-2,0,1,1,1)` and `(1,1,0,1,2,1)` | `.normalized()` | `parts[0] == JarPart(0,0,0,1,1,1)`; `parts[1] == JarPart(1,3,0,1,2,1)`; `height() == 5`. |
| 9 | `reusesCachedGeometry` (`:98-112`) | assembly `[(0,0,0,2,2,1), (2,1,0,1,1,1)]`; `jar = new JarRecord(randomUUID, randomUUID, "world", 0, 64, 0, WEST, 0, 0, 0, cell=0, scale=32, assembly.parts(), placed=true)` | call accessors twice | `assembly.cells()` returns the identical instance both times; `jar.assembly()` identical both times; `jar.assembly().cells()` identical both times; `jar.width() == 3`; `jar.height() == 2`. |

---

## 4. `JarRecord`

File: `JarRecord.java` (182 lines). `public final class`, immutable.
Javadoc: "Immutable persisted state for one jar, with its validated geometry cached once."
(`JarRecord.java:11`).

### 4.1 Fields (`JarRecord.java:13-30`)

| Field | Type | Persisted | Meaning |
|---|---|---|---|
| `id` | UUID, non-null | yes (YAML key) | Jar identity. Stable across moves, combinations of the target, and cell re-allocation. |
| `owner` | UUID, non-null | yes | Creating player. |
| `world` | String, non-null | yes | **Name** of the outside world where the jar is / was last placed. |
| `x, y, z` | int | yes | Outside-world block coordinates of assembly cell `(0,0,0)` (the record origin). Meaningful as a live position only while `placed`; otherwise it is the last known position. |
| `door` | `BlockFace` or `null` | yes (`portal-face`) | Outward-facing horizontal face of the portal; `null` means the jar has no portal. |
| `doorX, doorY, doorZ` | int | yes (`portal-x/y/z`) | Assembly cell that carries the portal. Stored verbatim even when `door == null`. |
| `cell` | int | yes | Interior cell index (input to `CellLayout`). |
| `scale` | int | yes | Interior blocks per outside block edge. Not validated or clamped here. |
| `parts` | immutable `List<JarPart>` | yes | Geometry; copied with `List.copyOf`. |
| `placed` | boolean | yes | `true` when the jar exists as glass blocks in the outside world, `false` when carried as an item. |
| `assembly` | `JarAssembly` | derived | `new JarAssembly(parts)`, built once in the constructor. |
| `width, height, depth` | int | derived | Cached `assembly.width()/height()/depth()`. |

### 4.2 Constructor — `JarRecord.java:32-57`

`JarRecord(UUID id, UUID owner, String world, int x, int y, int z, BlockFace door, int doorX, int doorY, int doorZ, int cell, int scale, List<JarPart> parts, boolean placed)`

Order of effects:

1. `id`, `owner`, `world` null-checked in that order → `NullPointerException` with message
   `"id"`, `"owner"`, or `"world"` (`:35-37`).
2. Plain field assignment for the ints, `door`, `placed`.
3. `parts = List.copyOf(parts)` (NPE if `parts` is null or has a null element) (`:47`).
4. `assembly = new JarAssembly(this.parts)` — propagates
   `IllegalArgumentException("A jar assembly needs at least one part")`,
   `IllegalArgumentException("Jar parts cannot overlap")`, or `ArithmeticException` (`:49`).
5. Cache `width/height/depth` (`:50-52`).
6. Portal validation (`:53-56`): if `door != null` and any of
   - `door` is not one of NORTH/SOUTH/EAST/WEST, or
   - `!assembly.contains(doorX, doorY, doorZ)`, or
   - `assembly.contains(doorX + door.modX, doorY, doorZ + door.modZ)`

   → `IllegalArgumentException("Portal side must be on an exposed horizontal jar face")`.

The parts are **not** normalized by the constructor and there is no check that `scale`, `cell`,
or coordinates are in any range.

### 4.3 Simple accessors (`JarRecord.java:59-72`, `:106-113`)

`id() owner() world() x() y() z() door() doorX() doorY() doorZ() cell() scale() parts() placed()`,
`hasPortal() = (door != null)`, `assembly()` (same instance every call), `width() height() depth()`,
`interiorSizeX() = width * scale`, `interiorSizeY() = height * scale`,
`interiorSizeZ() = depth * scale` (non-exact int multiply).

### 4.4 Location helpers (need live server state; server thread)

- `outsideLocation()` (`:74-77`): look up the loaded world by name `world`; if not loaded return
  `null`; else a location at exactly `(x, y, z)` as doubles (block corner, yaw/pitch 0).
- `isAt(Location location)` (`:79-83`):
  `placed && location.world.name.equals(world) && assembly.contains(location.blockX - x, location.blockY - y, location.blockZ - z)`.
  `blockX/Y/Z` are the floor of the location's coordinates. Short-circuits on `!placed` before
  touching the location. Throws NPE if `placed` and the location has no world.
- `outsideCenter()` (`:115-118`): `outsideLocation()` or `null`; otherwise that location plus
  `(width / 2.0, height / 2.0, depth / 2.0)` — assumes normalized parts (bounding-box min at
  the origin).
- `doorBlockLocation()` (`:120-123`): `null` if the world is not loaded or `door == null`;
  otherwise origin plus `(doorX, doorY, doorZ)` (the outside block that carries the portal).

### 4.5 Derivation ("wither") methods — each returns a **new** record, re-running full validation

| Method | `file:line` | Result = this, except |
|---|---|---|
| `movedTo(Location location, BlockFace ignoredFacing)` | `:85-89` | `world = location.world.name`, `x/y/z = location.blockX/Y/Z`, `placed = true`. The second parameter is **ignored**; the portal face and cell are unchanged. |
| `pickedUp()` | `:91-94` | `placed = false`. World/coordinates are retained as "last known". |
| `withPortal(int cellX, int cellY, int cellZ, BlockFace face)` | `:96-99` | `door = face`, `doorX/Y/Z = cellX/Y/Z`. Throws the portal `IllegalArgumentException` if invalid. Passing `face == null` yields a no-portal record with the given coordinates kept. |
| `withoutPortal()` | `:101-104` | `door = null`, `doorX = doorY = doorZ = 0`. |

### 4.6 `static JarAssembly.Cell defaultPortalCell(JarAssembly assembly, BlockFace face)` — `JarRecord.java:125-142`

Chooses the cell that carries the portal for a face when none is specified.

1. `centerX = assembly.width() / 2.0`, `centerY = assembly.height() / 2.0`,
   `centerZ = assembly.depth() / 2.0` (doubles; **does not add `minX/minY/minZ`**, so it is only a
   true center for a normalized assembly) (`:127-128`).
2. `selected = null`. For each `cell` in `assembly.cells()` iteration order (`:129`):
   1. If `assembly.contains(cell.x + face.modX, cell.y, cell.z + face.modZ)` skip (face not
      exposed) (`:130`). Note `modY` is not applied.
   2. `score = doorScore(cell)`; `selectedScore = -infinity` if `selected == null`, else
      `doorScore(selected)` (`:131-133`).
   3. Replace `selected` with `cell` if (`:134-138`):
      - `selected == null`, or
      - `score > selectedScore`, or
      - `score == selectedScore` **and** (`cell.y < selected.y`, or `cell.y == selected.y` and
        (`cell.z < selected.z`, or `cell.z == selected.z` and `cell.x < selected.x`)).
3. If `selected == null` → `IllegalArgumentException("Jar assembly has no exposed portal face")`.
4. Return `selected`.

`doorScore(cell, face, centerX, centerY, centerZ)` (`:144-150`), all in `double`:

```
outward = cell.x * face.modX + cell.z * face.modZ
lateral = (face.modX == 0) ? abs(cell.x + 0.5 - centerX)
                           : abs(cell.z + 0.5 - centerZ)
score   = outward * 1000 - lateral - abs(cell.y + 0.5 - centerY)
```

Effect: prefer the cell furthest out in the face's direction (weight 1000 per cell), then the
one closest to the lateral center, then closest to the vertical center; exact ties broken by
lowest `y`, then lowest `z`, then lowest `x`. Because the tie-break is a total order the result
does not depend on iteration order.

Edge cases: `face == null` → `NullPointerException`. `UP`/`DOWN`/`SELF` have
`modX == modZ == 0`, so every cell "contains its own neighbor" and the method throws
"Jar assembly has no exposed portal face". Diagonal faces are accepted by this method (but
rejected by the `JarRecord` constructor).

### 4.7 Equality / hash / string (`JarRecord.java:157-181`)

- `equals`: all 14 persisted fields equal (`x y z doorX doorY doorZ cell scale placed id owner world door parts`).
  `door` compared by identity (enum). Derived fields are not compared. Used by `JarListener` to
  detect that a record changed between an async plan and its application
  (`JarListener.java:700-702`).
- `hashCode`: `Objects.hash(id, owner, world, x, y, z, door, doorX, doorY, doorZ, cell, scale, parts, placed)`.
- `toString`:
  `"JarRecord[id=" + id + ", owner=" + owner + ", world=" + world + ", x=" + x + ", y=" + y + ", z=" + z + ", door=" + door + ", doorX=" + doorX + ", doorY=" + doorY + ", doorZ=" + doorZ + ", cell=" + cell + ", scale=" + scale + ", parts=" + parts + ", placed=" + placed + ']'`.

Tests for `JarRecord` live in `JarAssemblyTest` (cases 5, 6, 9 above) and `CombinationPlannerTest`.

---

## 5. `JarRepository`

File: `JarRepository.java` (296 lines). `public final class`. One instance, constructed in
`WorldInAJar.onEnable` and loaded immediately (`WorldInAJar.java:24`).

**Purpose.** In-memory store of all `JarRecord`s plus per-jar metadata (custom name, last holder,
respawn point), persisted to `jars.yml`; allocates interior cell indices.

### 5.1 Fields (`JarRepository.java:18-27`)

| Field | Type | Meaning |
|---|---|---|
| `plugin` | plugin handle | For the data folder, logger, and world lookup. |
| `file` | path | `<plugin data folder>/jars.yml` (i.e. `plugins/WorldInAJar/jars.yml`) (`:31`). |
| `records` | `HashMap<UUID, JarRecord>` | All jars by id. Unordered. |
| `portalRecords` | `HashMap<UUID, JarRecord>` | Subset index: jars with `hasPortal()`. Kept in sync by `store`/`remove`. |
| `metadata` | `HashMap<UUID, JarMeta>` | Optional per-jar metadata. |
| `recordsView` | unmodifiable **live** view of `records.values()` | Returned by `all()`. |
| `portalRecordsView` | unmodifiable **live** view of `portalRecords.values()` | Returned by `withPortals()`. |
| `saver` | single-thread executor | One daemon platform thread named `world-in-a-jar-save`; unbounded FIFO queue (`:25-26`). |
| `nextCell` | int, default 0 | Next interior cell index to hand out. |

Private value types (`:291-295`):

- `JarMeta(String name, UUID lastHolder, RespawnPoint respawn)` — any component may be null.
- `RespawnPoint(double x, double y, double z, float yaw)`.
- `RepositorySnapshot(int nextCell, List<JarRecord> records, Map<UUID, JarMeta> metadata)` —
  immutable copies handed to the saver thread.

### 5.2 On-disk schema of `jars.yml`

YAML, UTF-8, written with Bukkit's `YamlConfiguration` (block style, 2-space indent, path
separator `.`). Top level:

| Key | Type | Written | Read default | Meaning |
|---|---|---|---|---|
| `next-cell` | int | always | `0` | Next cell index to allocate. |
| `jars` | mapping `<jar uuid string>` → jar section | only if at least one record exists | absent → no records | Key is `UUID.toString()` (lowercase, hyphenated). |

Jar section keys, **in the order written** (`JarRepository.java:116-141`):

| Key | Type written | Read behavior (`load`) |
|---|---|---|
| `owner` | string (UUID) | Required; missing/invalid → record skipped. |
| `world` | string | Required (non-null); missing → record skipped. |
| `x`, `y`, `z` | int | Default `0` when missing/non-numeric. |
| `portal-face` | string: `"NONE"` or a `BlockFace` name (`"NORTH"`, `"SOUTH"`, `"EAST"`, `"WEST"`) | See 5.3 step 7. |
| `portal-x`, `portal-y`, `portal-z` | int | See 5.3 step 8. Always written, including `0,0,0` for a jar with no portal (or whatever the record holds). |
| `cell` | int | Default `0`. |
| `scale` | int | Default **`60`** when missing (legacy default; differs from config default 32). No clamping. |
| `parts` | list of mappings with keys, in order, `x`, `y`, `z`, `width`, `height`, `depth` (ints) | See 5.4. |
| `placed` | boolean | If the key is absent, inferred from the world (5.3 step 4). |
| `name` | string | Only present when metadata exists and the name is non-null. |
| `last-holder` | string (UUID) | Only present when non-null. Invalid value → treated as null, silently. |
| `respawn.x`, `respawn.y`, `respawn.z` | double | Only present when a respawn point exists. Presence of `respawn.x` decides whether a respawn point is loaded. |
| `respawn.yaw` | float (written as a YAML float) | Read as double, narrowed to float; default `0.0`. |

Legacy keys that are **read but never written**:

| Key | Used when | Meaning |
|---|---|---|
| `door` | `portal-face` absent | Face name; default `"NORTH"` if `door` is also absent. |
| `width`, `depth` | `parts` absent or contains no mappings | Size of a single flat rectangular part; each default `1`, clamped to `>= 1`. |

Example file (representative; exact whitespace/quoting is whatever SnakeYAML block style
emits, and jar order is unspecified):

```yaml
next-cell: 3
jars:
  5b0c2d0e-6a51-4f0b-9c3e-2f6a1d7e8b90:
    owner: 0f8fad5b-d9cb-469f-a165-70867728950e
    world: world
    x: 104
    y: 71
    z: -238
    portal-face: EAST
    portal-x: 1
    portal-y: 0
    portal-z: 0
    cell: 0
    scale: 32
    parts:
    - x: 0
      y: 0
      z: 0
      width: 1
      height: 1
      depth: 1
    - x: 1
      y: 0
      z: 0
      width: 1
      height: 2
      depth: 1
    placed: true
    name: Base
    last-holder: 0f8fad5b-d9cb-469f-a165-70867728950e
    respawn:
      x: 12.5
      y: 65.0
      z: 40.5
      yaw: 90.0
  9a1e7c44-3d2b-4c7e-8f10-b6d5a4c3e2f1:
    owner: 0f8fad5b-d9cb-469f-a165-70867728950e
    world: world_nether
    x: 0
    y: 64
    z: 0
    portal-face: NONE
    portal-x: 0
    portal-y: 0
    portal-z: 0
    cell: 2
    scale: 32
    parts:
    - x: 0
      y: 0
      z: 0
      width: 1
      height: 1
      depth: 1
    placed: false
```

A legacy (pre-`parts`, pre-`portal-face`) section that must still load:

```yaml
jars:
  5b0c2d0e-6a51-4f0b-9c3e-2f6a1d7e8b90:
    owner: 0f8fad5b-d9cb-469f-a165-70867728950e
    world: world
    x: 10
    y: 64
    z: 10
    door: SOUTH        # optional, default NORTH
    width: 2           # optional, default 1
    depth: 1           # optional, default 1
    cell: 0
    # no scale  -> 60
    # no placed -> true iff world loaded and block (10,64,10) is GLASS
```

### 5.3 `load()` — `JarRepository.java:34-74`

Called on enable and on `/jar reload` (`WorldInAJar.java:24`, `:81`). Server thread.

1. `flushAsyncSaves()` (`:35`, see 5.6): block until every queued async save has been written,
   so the file read reflects memory.
2. Clear `records`, `portalRecords`, `metadata` (`:36-38`).
3. Parse the file with `YamlConfiguration.loadConfiguration(file)` (`:39`). Bukkit semantics:
   a **missing file yields an empty document**; an unreadable or syntactically invalid file is
   **logged by Bukkit (severe, "Cannot load ...") and also yields an empty document** — no
   exception reaches the plugin and the file is not backed up.
4. `nextCell = yaml.getInt("next-cell", 0)` (`:40`).
5. `jars = section "jars"`; if absent (or not a mapping) **return** — leaving an empty
   repository (`:41-42`).
6. For each direct child key of `jars` in file order (`:43`), inside a `try` that catches any
   `RuntimeException` (`:44`, `:70-72`). With `path = "jars." + key + "."`:
   1. `id = UUID.fromString(key)` (invalid → `IllegalArgumentException`) (`:46`).
   2. `world = requireNonNull(getString(path + "world"))` (missing → NPE with null message) (`:47`).
   3. `x, y, z = getInt(...)` (default 0) (`:48`).
   4. `placed` (`:49-50`): if the document has a non-null value at `path + "placed"` →
      `getBoolean` (a non-boolean value reads as `false`); **otherwise** legacy inference
      `isPhysicalJar(world, x, y, z)` (`:195-198`): the named world is loaded **and** the block
      at `(x, y, z)` is `Material.GLASS` (this touches the world on the server thread and may
      load a chunk).
   5. `parts = loadParts(yaml, path)` (5.4) (`:51`).
   6. `assembly = new JarAssembly(parts)` (`:52`).
   7. Portal face (`:53-56`): `storedFace = getString(path + "portal-face")`.
      - `storedFace == null` → `BlockFace.valueOf(getString(path + "door", "NORTH"))` (legacy;
        an unknown name throws `IllegalArgumentException`).
      - `storedFace.equals("NONE")` (exact, case-sensitive) → `null` (no portal).
      - otherwise `BlockFace.valueOf(storedFace)` (exact enum-name match; unknown →
        `IllegalArgumentException`).
   8. Portal cell (`:57-61`):
      - face is `null` → `Cell(0, 0, 0)` (stored `portal-x/y/z` are ignored).
      - else if the document has a non-null `portal-x` →
        `Cell(getInt("portal-x"), getInt("portal-y", 0), getInt("portal-z"))` (each default 0).
      - else → `JarRecord.defaultPortalCell(assembly, portalFace)` (4.6).
   9. Construct the record (`:62-66`):
      `new JarRecord(id, UUID.fromString(getString(path + "owner")), world, x, y, z, portalFace, portalCell.x, portalCell.y, portalCell.z, getInt(path + "cell"), getInt(path + "scale", 60), parts, placed)`.
      A missing owner → NPE; an invalid portal → the `JarRecord` exception.
   10. `store(record)` (5.8) (`:67`).
   11. `metadata.put(id, loadMeta(yaml, path))` (`:68`) — a `JarMeta` is **always** inserted for
       a loaded record, even when all three components are null.
   12. `nextCell = max(nextCell, record.cell + 1)` (`:69`).
   - On any `RuntimeException` in steps 1–12: log at WARNING level
     `"Skipping invalid jar record " + key + ": " + exception.getMessage()` and continue with
     the next key (`:71`). The message part is the literal text `null` for
     message-less exceptions (e.g. missing `world`/`owner`). A skipped record is not kept in
     memory, so **the next save rewrites the file without it**. A skipped record does not
     contribute its `cell` to `nextCell`.

`loadMeta(yaml, path)` (`:279-289`):

1. `holderValue = getString(path + "last-holder")`; `holder = null` if absent, else
   `UUID.fromString` — an invalid string is swallowed and leaves `holder = null`.
2. `respawn`: if the document has a non-null `path + "respawn.x"` →
   `RespawnPoint(getDouble("respawn.x"), getDouble("respawn.y"), getDouble("respawn.z"), (float) getDouble("respawn.yaw"))`
   (missing/non-numeric components default to `0.0`); else `null`.
3. Return `JarMeta(getString(path + "name"), holder, respawn)` — the name is not trimmed and a
   blank stored name is kept as-is.

Bukkit getter coercion that the above relies on: `getInt` returns the default unless the stored
value is a number (then it is converted with truncation); `getString` returns the stored
value's string form for any non-null scalar; `getBoolean` returns `false` unless the stored
value is a boolean; `getDouble` returns `0.0` unless the value is a number.

No duplicate detection: two records with the same `cell` both load. Scale is not validated.

### 5.4 `loadParts(yaml, path)` — `JarRepository.java:200-214`

1. `stored = yaml.getMapList(path + "parts")` — the list elements that are mappings; a missing
   key, a non-list value, or a list with no mapping elements gives an empty list (non-mapping
   elements are silently dropped).
2. If `stored` is empty → return the single legacy part
   `JarPart(0, 0, 0, max(1, getInt(path + "width", 1)), 1, max(1, getInt(path + "depth", 1)))`
   (`:202-206`).
3. Otherwise, for each mapping in order build
   `JarPart(number(x), optionalNumber(y, 0), number(z), number(width), optionalNumber(height, 1), number(depth))`
   (`:208-212`), where
   - `number(value)` (`:216-219`): if the value is a number return its int conversion
     (truncating); otherwise throw
     `IllegalArgumentException("Invalid jar part number: " + value)` (for a missing key the
     text ends in `null`).
   - `optionalNumber(value, fallback)` (`:221-223`): `fallback` when the key is missing/null,
     else `number(value)`.
   - Non-positive dimensions throw `"Jar part dimensions must be positive"`.
4. Return `new JarAssembly(parts).normalized().parts()` (`:213`) — the loaded parts are
   **normalized** (translated so the bounding-box minimum is the origin), which also validates
   non-overlap.

Any exception here is caught by the per-record handler in `load()`.

Note the asymmetry: only the multi-part path normalizes, and neither the record origin
`x/y/z` nor a stored `portal-x/y/z` is shifted to compensate. Files written by this plugin
always contain already-normalized parts, so the shift is zero in practice.

### 5.5 `write(snapshot)` — `JarRepository.java:111-146`

Builds a fresh YAML document and overwrites the file:

1. `next-cell` = `snapshot.nextCell`.
2. For each record in `snapshot.records` (order = iteration order of the hash map at snapshot
   time, i.e. **unspecified**), with `path = "jars." + record.id + "."`, set in this order:
   `owner` (string), `world`, `x`, `y`, `z`,
   `portal-face` (`"NONE"` if `door == null`, else the enum name),
   `portal-x`, `portal-y`, `portal-z` (the record's `doorX/Y/Z` verbatim),
   `cell`, `scale`,
   `parts` (list of ordered maps `x, y, z, width, height, depth`), `placed`.
3. If the snapshot has a `JarMeta` for the id: set `name` (a null name writes nothing),
   `last-holder` (null writes nothing; else UUID string), and, if a respawn point exists,
   `respawn.x`, `respawn.y`, `respawn.z`, `respawn.yaw`.
4. `yaml.save(file)`: creates missing parent directories and writes the whole document
   directly to `jars.yml` (not via a temp file + rename; **not atomic**).
5. On `IOException`: log at SEVERE level `"Could not save jars.yml: " + exception.getMessage()`
   and carry on (no retry, no exception propagated).

### 5.6 Saving: threading model (`JarRepository.java:76-109`)

- `snapshot()` (`:107-109`): `RepositorySnapshot(nextCell, immutable copy of records.values(), immutable copy of metadata)`.
  Taken on the calling (server) thread. Safe to hand to another thread because records and
  metadata values are immutable.
- `saveAsync()` (private, `:91-94`): take a snapshot now, enqueue `write(snapshot)` on `saver`.
  **There is no debounce, coalescing, or dirty flag**: every mutating call enqueues one full
  rewrite of the file. Writes execute strictly in submission order on the single
  `world-in-a-jar-save` thread, so the file always converges to the latest snapshot.
- `save()` (public, `:76-78`): `write(snapshot())` **synchronously on the caller's thread**.
- `flushAsyncSaves()` (private, `:96-105`): submit an empty task to `saver` and block on it.
  - Interrupted while waiting → re-set the interrupt flag and throw
    `IllegalStateException("Interrupted while waiting for jar data to save", cause)`.
  - The task failed → `IllegalStateException("Could not finish saving jar data", cause)`.
  - If the executor has already been shut down (after `close()`), submission is rejected with
    an unchecked exception that is not handled here; `load()` must not be called after
    `close()`.
- `close()` (`:80-89`), called from `onDisable` (`WorldInAJar.java:63`):
  1. Stop accepting new tasks (`shutdown`).
  2. Wait up to **5 seconds** for queued writes to finish; on timeout cancel the rest
     (`shutdownNow`). If interrupted while waiting: cancel the rest and re-set the interrupt
     flag.
  3. Perform one final synchronous `save()` on the calling thread.

  After `close()`, any method that calls `saveAsync()` would fail with a rejected-execution
  error.

### 5.7 Cell index allocation

- `nextCell` starts at 0; after `load()` it is
  `max(file "next-cell", max over loaded records of (cell + 1))`.
- Each of `create`, `createCarried`, `replaceInNewCell` consumes `nextCell++` (post-increment:
  the record gets the old value).
- Indices are **monotonic and never reused**: `remove` does not free an index, and
  `replaceInNewCell` abandons the previous record's index.
- `nextCell` is persisted as `next-cell` on every write, so abandoned indices at the top of the
  range stay reserved across restarts.
- The increment happens while evaluating constructor arguments. In `createCarried` and
  `replaceInNewCell`, if the `JarRecord` constructor then throws (e.g. invalid portal), the
  index has already been consumed and nothing is stored or saved. In `create`,
  `defaultPortalCell` runs first, so a failure there does not consume an index.

### 5.8 Mutators and queries

`store(record)` (private, `:189-193`): `records[id] = record`; if `record.hasPortal()` then
`portalRecords[id] = record`, else remove `id` from `portalRecords`.

| Method | `file:line` | Behavior |
|---|---|---|
| `create(UUID owner, Location location, BlockFace door, int scale, JarAssembly assembly)` | `:148-156` | `assembly = assembly.normalized()`; `portal = JarRecord.defaultPortalCell(assembly, door)` (so `door` must be a non-null face with an exposed side; throws otherwise); new record with `id = UUID.randomUUID()`, `world = location.world.name`, `x/y/z = location.blockX/Y/Z`, `door`, `doorX/Y/Z = portal`, `cell = nextCell++`, `scale`, normalized parts, `placed = true`. `store`, `saveAsync`, return it. |
| `createCarried(UUID owner, String world, int x, int y, int z, BlockFace door, int doorX, int doorY, int doorZ, int scale, JarAssembly assembly)` | `:158-165` | New record with random id, the given fields verbatim (door may be null), `cell = nextCell++`, parts = `assembly.normalized().parts()`, `placed = false`. `store`, `saveAsync`, return. The caller-supplied door coordinates are **not** re-based for the normalization. |
| `replaceInNewCell(JarRecord previous, String world, int x, int y, int z, BlockFace door, int doorX, int doorY, int doorZ, JarAssembly assembly, boolean placed)` | `:167-174` | New record reusing `previous.id`, `previous.owner`, `previous.scale`; other fields from arguments; `cell = nextCell++`; parts = `assembly.normalized().parts()`. `store` (overwrites the same id), `saveAsync`, return. Metadata for the id is untouched. |
| `put(JarRecord record)` | `:176` | `store` + `saveAsync`. Insert-or-replace by id. Does not touch metadata or `nextCell`. |
| `remove(UUID id)` | `:177-183` | Remove from `records`, `portalRecords`, `metadata`. `saveAsync` **only if** a record was actually removed. Returns the removed record or empty. |
| `byId(UUID id)` | `:184` | Lookup or empty. |
| `at(Location location)` | `:185` | First record (in unspecified map order) with `record.isAt(location)`; linear scan over all records. |
| `all()` | `:186` | Live unmodifiable view of all records. |
| `withPortals()` | `:187` | Live unmodifiable view of records that have a portal. |
| `name(UUID id)` | `:225-228` | Metadata name or `null`. |
| `rename(UUID id, String name)` | `:230-236` | No-op if no record with `id`. `stored = null` if `name` is null or blank (empty / whitespace only), else `name` verbatim (no trimming). Metadata: if none → `JarMeta(stored, null, null)`; else replace the name, keeping `lastHolder` and `respawn`. Always `saveAsync` (even if unchanged). No uniqueness check. |
| `byName(String name)` | `:238-245` | Iterate metadata in unspecified order; first entry whose name is non-null and equals `name` **ignoring case** → `byId(thatId)` (which may be empty); else empty. |
| `names()` | `:247-249` | All non-null metadata names, unspecified order, duplicates kept, as an immutable list. |
| `lastHolder(UUID id)` | `:251-254` | Metadata last holder or `null`. |
| `setLastHolder(UUID id, UUID player)` | `:256-261` | No-op if no record. Metadata: none → `JarMeta(null, player, null)`; else replace `lastHolder` keeping `name`/`respawn`. `player` may be null (clears). Always `saveAsync`. |
| `respawn(UUID id, World interiorWorld)` | `:263-268` | `null` if no metadata, no respawn point, or `interiorWorld == null`; else a location in `interiorWorld` at the stored `(x, y, z)` with `yaw = stored yaw` and **`pitch = 0`**. |
| `setRespawn(UUID id, Location location)` | `:270-277` | No-op if no record. `point = RespawnPoint(location.x, location.y, location.z, location.yaw)` (exact doubles; the location's world and pitch are discarded). Metadata: none → `JarMeta(null, null, point)`; else replace `respawn` keeping `name`/`lastHolder`. Always `saveAsync`. |

There is no API to clear a respawn point other than removing the jar.

### 5.9 Tests

There is no `JarRepositoryTest`. `JarRecord` behavior is covered through `JarAssemblyTest` and
`CombinationPlannerTest` only.

---

## 6. `CombinationPlanner`

File: `CombinationPlanner.java` (114 lines). Package-private `final class`, static-only.
Javadoc: "Pure combination geometry. This class is safe to run away from the server thread."
(`CombinationPlanner.java:11`). Both methods are called from Bukkit's **async scheduler**
(`JarListener.java:679-692`, `:797-808`); the result is applied back on the server thread after
re-checking that the records are unchanged.

### 6.1 `attachmentCandidates(...)` — `CombinationPlanner.java:15-59`

```
static List<AttachmentCandidate> attachmentCandidates(
    JarRecord target,
    int clickedX, int clickedY, int clickedZ,   // outside-world block of the target that was clicked
    BlockFace face,                             // clicked face (may be UP/DOWN)
    JarAssembly sourceAssembly,                 // assembly of the jar item being attached (normalized by callers)
    int maximumCombinedSize,                    // max cells per axis
    int maximumInteriorSize,                    // max interior blocks along X and Z
    int maximumInteriorHeight)                  // max interior blocks along Y
```

Caller-supplied limits (`JarListener.java:674-676`, `InteriorService.java:78-79`):
`maximumCombinedSize = max(1, config "jar.max-combined-size" default 9)`;
`maximumInteriorSize = max(1, allocation stride)`;
`maximumInteriorHeight = max(1, interiorWorld.maxHeight - baseY)`.

Algorithm:

1. **Contact cells** (`:19-24`): all cells `c` of `sourceAssembly` for which
   `sourceAssembly.contains(c.x - face.modX, c.y - face.modY, c.z - face.modZ)` is false —
   i.e. the source cells with nothing behind them on the side that will touch the target.
   Sort ascending by `y`, then `z`, then `x`.
2. For each contact cell, in that order (`:26-57`):
   1. `sourceOrigin = (clicked + face.mod) - contact` per axis (`:27-29`) — places the source so
      that this contact cell lands in the block adjacent to the clicked block on the clicked
      face.
   2. Build `globalParts` (`:31-36`): every target part translated by
      `(target.x, target.y, target.z)` (now in outside-world block coordinates), **followed by**
      every source part translated by `sourceOrigin`. Order: target parts first in their order,
      then source parts in their order.
   3. `global = new JarAssembly(globalParts)` (`:37`). If this throws
      `IllegalArgumentException` (overlap) or `ArithmeticException` (overflow), the candidate
      is **silently skipped** (`:54-56`).
   4. Portal obstruction (`:38-44`): if `target.hasPortal()`, let
      `portal = (target.x + doorX, target.y + doorY, target.z + doorZ)`; if
      `global.contains(portal.x + door.modX, portal.y, portal.z + door.modZ)` skip this
      candidate (the source would cover the target's portal face).
   5. Size limits (`:45-51`): `combined = global.normalized()`. Skip if any of
      - `combined.width  > maximumCombinedSize`
      - `combined.height > maximumCombinedSize`
      - `combined.depth  > maximumCombinedSize`
      - `combined.width  * target.scale > maximumInteriorSize`
      - `combined.height * target.scale > maximumInteriorHeight`
      - `combined.depth  * target.scale > maximumInteriorSize`

      (strict `>`; non-exact int multiply).
   6. Otherwise append `AttachmentCandidate(sourceOriginX, sourceOriginY, sourceOriginZ, global)`
      (`:52-53`). Note it carries the **un-normalized, world-coordinate** `global` assembly.
3. Return an immutable copy of the list (possibly empty), preserving order (`:58`).

Not checked here: connectivity beyond the single contact cell, whether the world blocks at the
source position are free (done on the server thread by `JarListener.attachmentSpaceClear`,
which then takes the **first** candidate that passes, `JarListener.java:706-708`), scale
equality of the two jars (checked by the caller), and any portal on the source jar.

`record AttachmentCandidate(int sourceOriginX, int sourceOriginY, int sourceOriginZ, JarAssembly global)`
(`:103-104`): `sourceOrigin*` is the outside-world block where source cell `(0,0,0)` lands.

### 6.2 `detach(JarRecord oldJar, int cellX, int cellY, int cellZ)` — `CombinationPlanner.java:61-101`

`cell*` is the clicked block relative to the record origin (`JarListener.java:791-792`).

1. `detachedPart = oldJar.assembly().partAt(cellX, cellY, cellZ)`. If `null` (cell not in the
   jar) or `oldJar.parts().size() <= 1` → return `null` (`:62-63`).
2. `remainingParts` = copy of `oldJar.parts()` with the first element equal to `detachedPart`
   removed; if removal failed or the list is empty → `null` (`:65-66`).
3. `remainingRaw = new JarAssembly(remainingParts)`;
   `shift = (remainingRaw.minX, minY, minZ)`; `remaining = remainingRaw.normalized()` (`:67-71`).
4. `detached = JarAssembly.cuboid(detachedPart.width, detachedPart.height, detachedPart.depth)`
   (a single part at the origin) (`:72-73`).
5. `detachedCells` = every cell of `detachedPart` in the **old** jar's local coordinates
   (`:75-82`).
6. `remainingCells` = `oldJar.assembly().cells()` minus `detachedCells`, also in the **old**
   local coordinates (not shifted) (`:83-84`).
7. `portalDetached = oldJar.hasPortal() && detachedCells.contains(Cell(doorX, doorY, doorZ))`
   (`:86-88`).
8. `remainingPortal = (oldJar.hasPortal() && !portalDetached) ? oldJar.door : null` (`:89`).
   `detachedPortal = portalDetached ? oldJar.door : null` (`:90`).
9. Return (`:91-100`):

```
DetachmentPlan(
  detachedPart,
  shiftX, shiftY, shiftZ,
  remaining, detached,
  immutable copy of detachedCells, immutable copy of remainingCells,   // unordered sets
  remainingPortal,
  remainingPortal == null ? 0 : doorX - shiftX,
  remainingPortal == null ? 0 : doorY - shiftY,
  remainingPortal == null ? 0 : doorZ - shiftZ,
  detachedPortal,
  detachedPortal == null ? 0 : doorX - detachedPart.x,
  detachedPortal == null ? 0 : doorY - detachedPart.y,
  detachedPortal == null ? 0 : doorZ - detachedPart.z)
```

`record DetachmentPlan` fields (`:106-113`):

| Field | Meaning |
|---|---|
| `detachedPart` | The removed part, in old local coordinates. |
| `shiftX/Y/Z` | Old-local coordinates of the remaining assembly's new origin (how far the remaining jar's record origin moves). |
| `remaining` | Normalized assembly of what is left (part order preserved). |
| `detached` | Normalized single-cuboid assembly of the removed part. |
| `detachedCells`, `remainingCells` | Cell sets in old local coordinates. |
| `remainingPortal`, `remainingPortalX/Y/Z` | Portal face and cell in the **remaining** assembly's new local coordinates, or `null`/0,0,0. |
| `detachedPortal`, `detachedPortalX/Y/Z` | Portal face and cell in the **detached** assembly's local coordinates, or `null`/0,0,0. |

No check that the remaining assembly is still connected. Exceptions (`RuntimeException`) from
either method are caught by the async caller, logged as
`"Could not calculate jar attachment: " + message` / `"Could not calculate jar detachment: " + message`
(WARNING), and treated as "no candidates" / `null`.

### 6.3 Unit tests — `CombinationPlannerTest.java`

Helper `jar(parts)` (`:57-60`):
`new JarRecord(randomUUID, randomUUID, "world", x=10, y=64, z=10, door=null, 0, 0, 0, cell=0, scale=32, parts, placed=true)`.

| # | Test (`file:line`) | Given | When | Then |
|---|---|---|---|---|
| 1 | `calculatesAttachmentWithoutWorldAccess` (`:12-26`) | `target = jar([JarPart(0,0,0,1,1,1)])` | `attachmentCandidates(target, 10, 64, 10, EAST, JarAssembly.single(), 9, 320, 256)` | exactly 1 candidate; `sourceOriginX == 11`, `sourceOriginY == 64`, `sourceOriginZ == 10`; `global.width() == 2`. |
| 2 | `rejectsAttachmentBeyondConfiguredInteriorLimit` (`:28-37`) | same target | same call but limits `9, 32, 256` | empty list (combined width 2 × scale 32 = 64 > 32). |
| 3 | `calculatesDetachmentAndPortalOwnership` (`:39-55`) | `new JarRecord(randomUUID, randomUUID, "world", 10, 64, 10, EAST, doorX=1, doorY=0, doorZ=0, cell=0, scale=32, [JarPart(0,0,0,1,1,1), JarPart(1,0,0,1,1,1)], placed=true)` | `detach(jar, 1, 0, 0)` | plan non-null; `detachedPortal == EAST`; `remainingPortal == null`; `detachedCells.size() == 1`; `remainingCells.size() == 1`; `remaining` equals `JarAssembly.single()`; `detached` equals `JarAssembly.single()`. |

---

## 7. `InteriorBoundary`

File: `InteriorBoundary.java` (16 lines). Package-private `final class`, static-only, pure.
Javadoc: "Pure block-level boundary geometry for a scaled jar assembly." (`:3`).

### 7.1 `static boolean isBarrier(JarAssembly assembly, JarAssembly.Cell cell, int scale, int localX, int localY, int localZ)` — `InteriorBoundary.java:7-15`

Decides whether the interior block at `local` (each `0..scale-1`) inside assembly cell `cell`
is part of the jar's wall (barrier) or open playable space. Returns the logical OR of six
tests:

```
   (localX == 0         && !assembly.contains(cell.x - 1, cell.y,     cell.z    ))
|| (localX == scale - 1 && !assembly.contains(cell.x + 1, cell.y,     cell.z    ))
|| (localY == 0         && !assembly.contains(cell.x,     cell.y - 1, cell.z    ))
|| (localY == scale - 1 && !assembly.contains(cell.x,     cell.y + 1, cell.z    ))
|| (localZ == 0         && !assembly.contains(cell.x,     cell.y,     cell.z - 1))
|| (localZ == scale - 1 && !assembly.contains(cell.x,     cell.y,     cell.z + 1))
```

In words: a block on the outermost layer of a cell is a barrier iff the neighboring cell across
**that** face is absent. Walls are exactly one block thick and lie inside the cell
(`local == 0` and `local == scale - 1`). Faces shared between two assembly cells are fully open.
Each face is judged independently, so an edge/corner block is a barrier if *any* of the faces it
lies on is exposed. Only the six face neighbors are consulted (never diagonal cells). No
validation of `local` ranges or that `cell` belongs to the assembly.

Callers: `InteriorService.java:471`, `:732`, `:811`; `PortalAttachmentGeometry.java:42`.

### 7.2 Unit tests — `InteriorBoundaryTest.java` (`SCALE = 5`, `:11`)

| # | Test (`file:line`) | Given | When | Then |
|---|---|---|---|---|
| 1 | `sealsExposedSideAtOpenFloorOfSteppedAssembly` (`:13-22`) | parts `(0,0,0,2,1,1)` + `(1,1,0,1,1,1)`; `upper = Cell(1,1,0)` | `isBarrier(assembly, upper, 5, 0, 0, 2)` / `isBarrier(assembly, upper, 5, 1, 0, 2)` | `true` (west face exposed: no cell `(0,1,0)`) / `false` (floor is shared with `(1,0,0)`). |
| 2 | `sealsExposedDepthSideAtOpenFloorOfSteppedAssembly` (`:24-33`) | parts `(0,0,0,1,1,2)` + `(0,1,1,1,1,1)`; `upper = Cell(0,1,1)` | `isBarrier(assembly, upper, 5, 2, 0, 0)` / `isBarrier(assembly, upper, 5, 2, 0, 1)` | `true` (north face exposed: no cell `(0,1,0)`) / `false`. |
| 3 | `sealsExposedSideWhenAnotherSideAtTheSameCornerIsShared` (`:35-43`) | parts `(0,0,0,1,1,1)` + `(0,0,-1,1,1,1)`; `cell = Cell(0,0,0)` | `isBarrier(assembly, cell, 5, 0, 2, 0)` | `true` (the z = 0 face is shared, but the x = 0 face is exposed). |
| 4 | `keepsInteriorOfSharedFacesOpen` (`:45-55`) | parts `(0,0,0,2,1,1)` + `(1,1,0,1,1,1)` | `isBarrier(assembly, Cell(1,0,0), 5, 0, 2, 2)` / `isBarrier(assembly, Cell(1,1,0), 5, 2, 0, 2)` | `false` / `false`. |

---

## 8. `DoorwayCollision`

File: `DoorwayCollision.java` (26 lines). Package-private `final class`, static-only.

**Purpose.** Decides whether the outside block directly in front of a jar's portal "clogs"
(seals) the portal, from that block's collision boxes.

### 8.1 Constants (`DoorwayCollision.java:9-10`)

- `STEP_HEIGHT = 0.5`
- `FACE_DEPTH = 1.0 / 16.0` (= `0.0625`)

### 8.2 `static boolean blocksPortal(Collection<BoundingBox> collisionBoxes, BlockFace outwardFace)` — `DoorwayCollision.java:14-25`

`collisionBoxes` are the collision boxes of the block **outside** the portal (the block adjacent
to the door cell in direction `outwardFace`), in that block's local `0..1` coordinates.
`outwardFace` is the portal's outward face.

1. Build the "opening" box — a thin slab on the face of the outside block that touches the jar,
   only above step height. `(minX, minY, minZ, maxX, maxY, maxZ)`:

   | `outwardFace` | opening box |
   |---|---|
   | NORTH | `(0, 0.5, 0.9375, 1, 1, 1)` |
   | SOUTH | `(0, 0.5, 0, 1, 1, 0.0625)` |
   | WEST  | `(0.9375, 0.5, 0, 1, 1, 1)` |
   | EAST  | `(0, 0.5, 0, 0.0625, 1, 1)` |
   | anything else | throw `IllegalArgumentException("Portal face must be horizontal: " + outwardFace)` (face rendered by its enum name, e.g. `UP`) |

2. Return `true` iff **any** collision box overlaps the opening, where overlap is the Bukkit
   `BoundingBox.overlaps` rule with **strict** inequalities on every axis:
   `a.minX < b.maxX && a.maxX > b.minX && a.minY < b.maxY && a.maxY > b.minY && a.minZ < b.maxZ && a.maxZ > b.minZ`.
   Boxes that merely touch do not overlap. An empty collection → `false`.

Consequences: anything whose collision reaches no higher than y = 0.5 (carpet, slabs, 8 layers
of snow or fewer) never clogs; anything not within 1/16 of the shared face (e.g. a door or
trapdoor standing against the far side) never clogs.

Caller (`InteriorService.isClogged`, `InteriorService.java:277-284`): a jar is clogged if it is
not placed, has no door-block location, or the door block is not `GLASS`; otherwise
`blocksPortal(collision boxes of doorBlock.getRelative(door), door)`. Server thread.

### 8.3 Unit tests — `DoorwayCollisionTest.java`

`box(a,b,c,d,e,f)` = box with min `(a,b,c)` and max `(d,e,f)`.

| # | Test (`file:line`) | Given (collision boxes) | When (face) | Then |
|---|---|---|---|---|
| 1 | `fullBlocksClogEveryPortalFace` (`:13-21`) | `[box(0,0,0,1,1,1)]` | NORTH, SOUTH, WEST, EAST | `true` for all four. |
| 2a | `floorCoveringsAndShallowSnowDoNotClog` (`:23-31`) | `[box(0,0,0,1,1/16,1)]` | EAST | `false`. |
| 2b | | `[box(0,0,0,1,0.5,1)]` | EAST | `false` (touches y = 0.5, strict). |
| 2c | | `[box(0,0,0,1,9/16,1)]` | EAST | `true`. |
| 3a | `doorOnlyClogsWhenItsCurrentShapeReachesPortalSide` (`:33-44`) | `[box(0,0,0,3/16,1,1)]` | EAST | `true`. |
| 3b | | `[box(13/16,0,0,1,1,1)]` | EAST | `false`. |
| 3c | | `[box(0,0,0,1,1,3/16)]` | SOUTH | `true`. |
| 3d | | `[box(0,0,13/16,1,1,1)]` | SOUTH | `false`. |
| 4a | `trapdoorUsesOpenOrientationAndClosedHalf` (`:46-56`) | `[box(0,0,0,3/16,1,1)]` | EAST | `true`. |
| 4b | | `[box(13/16,0,0,1,1,1)]` | EAST | `false`. |
| 4c | | `[box(0,0,0,1,3/16,1)]` | EAST | `false`. |
| 4d | | `[box(0,13/16,0,1,1,1)]` | EAST | `true`. |

---

## 9. `PortalAttachmentGeometry`

File: `PortalAttachmentGeometry.java` (58 lines). Package-private `final class`, static-only,
pure. Javadoc: "Pure geometry for blocks touching the playable side of an interior portal
surface." (`:8`).

**Purpose.** Lists the interior-world block positions that sit directly against the inside of
the portal wall — the places where a container (hopper etc.) "touching the portal" can be.
Used by `PortalTransferService.java:295`.

### 9.1 `static List<BlockPosition> touchingInteriorFace(JarAssembly assembly, JarAssembly.Cell doorCell, int originX, int originY, int originZ, int scale, BlockFace portalFace)` — `PortalAttachmentGeometry.java:20-50`

`origin*` is the interior-world block of local `(0,0,0)` of assembly cell `(0,0,0)`.

1. If `portalFace` is not NORTH/SOUTH/WEST/EAST → throw
   `IllegalArgumentException("Portal face must be horizontal: " + portalFace)` (`:23-25`).
   This check happens **before** the scale check.
2. If `scale <= 2` → return an empty immutable list (no playable interior) (`:26`).
3. `normalX = portalFace.modX`, `normalZ = portalFace.modZ`, `alongX = (normalZ != 0)` — true
   for NORTH/SOUTH, meaning the wall extends along X (`:27-29`).
4. For each `cell` in `assembly.cells()` iteration order (`:31`):
   1. Same wall plane only: if `alongX` require `cell.z == doorCell.z`, else require
      `cell.x == doorCell.x`; otherwise skip (`:32`). **`doorCell.y` is not consulted** — cells
      at every height in that plane are included.
   2. Skip if `assembly.contains(cell.x + normalX, cell.y, cell.z + normalZ)` (that cell is not
      on the outer wall in the portal's direction) (`:33`).
   3. `base = origin + cell * scale` per axis (`:34-36`).
   4. `depthLocal = (normalX < 0 || normalZ < 0) ? 1 : scale - 2` — the first playable layer
      behind the one-block wall: `1` for NORTH/WEST, `scale - 2` for SOUTH/EAST (`:37`).
   5. For `vertical` in `0 .. scale-1` (outer), for `lateral` in `0 .. scale-1` (inner)
      (`:38-39`):
      - `localX = alongX ? lateral : depthLocal`; `localZ = alongX ? depthLocal : lateral`.
      - If `InteriorBoundary.isBarrier(assembly, cell, scale, localX, vertical, localZ)` skip.
      - Else append `BlockPosition(baseX + localX, baseY + vertical, baseZ + localZ)`.
5. Return the list (order as generated; mutable in Java, callers only read it).

Because barrier-ness is evaluated per face, lateral/vertical edge positions of a cell are
included whenever the adjoining assembly cell on that side exists (open shared face). The
positions are not restricted to the door cell.

`record BlockPosition(int x, int y, int z)` (`:57`): value type with structural equality.

### 9.2 Unit tests — `PortalAttachmentGeometryTest.java`

`ORIGIN_CELL = Cell(0,0,0)` (`:13`). Results are compared as **sets** (order-insensitive).

| # | Test (`file:line`) | Given | When | Then |
|---|---|---|---|---|
| 1a | `findsEveryBlockTouchingTheOpenInteriorFace` (`:15-33`) | `JarAssembly.single()`, door cell `(0,0,0)`, origin `(10, 20, 30)`, `scale = 4` | face NORTH | set equals `{(11,21,31), (12,21,31), (11,22,31), (12,22,31)}`. |
| 1b | | same | face SOUTH | `{(11,21,32), (12,21,32), (11,22,32), (12,22,32)}`. |
| 1c | | same | face WEST | `{(11,21,31), (11,21,32), (11,22,31), (11,22,32)}`. |
| 1d | | same | face EAST | `{(12,21,31), (12,21,32), (12,22,31), (12,22,32)}`. |
| 2 | `facesWithoutAnInteriorOpeningHaveNoAttachmentBlocks` (`:35-39`) | single, origin `(10,20,30)`, `scale = 2` | face NORTH | empty set. |
| 3 | `rejectsVerticalPortalFaces` (`:41-46`) | single, origin `(10,20,30)`, `scale = 4` | face UP | throws `IllegalArgumentException`. |
| 4 | `includesCornersOfTheRoomAgainstTheSideWalls` (`:48-57`) | single, origin `(0,0,0)`, `scale = 5` | face NORTH | result contains `(1,1,1)` and `(3,3,1)`. |
| 5 | `includesHoppersAcrossAdjoiningCellsOfACombinedWall` (`:59-73`) | `JarAssembly.rectangle(2, 1)`, door cell `(0,0,0)`, origin `(0,0,0)`, `scale = 5` | face NORTH | result contains `(5, 1, 1)` (first column of the second cell, on the open shared boundary) and `(8, 3, 1)` (= `(2*scale - 2, 3, 1)`, far corner of the second cell). |

---

## 10. `PreviewOcclusion`

File: `PreviewOcclusion.java` (272 lines). Package-private `final class`, static-only, plus the
nested `OccluderGrid`. Class Javadoc (`:6-19`) states it is "Pure geometry with no Bukkit state,
so it is unit-testable and safe off the server thread." It runs on the preview **block scan
thread** (`PreviewService.java:870-903`).

**Purpose.** View-independent occlusion culling: of the outside blocks around a jar that would
be shown to occupants as block displays, keep only those visible from *some* eye point spread
through the jar's own volume. Everything is in outside-block offset space (0.3).

### 10.1 Constants (`PreviewOcclusion.java:22-24`)

- `SURFACE_INSET = 1e-4` — a face target is this far *inside* its block.
- `CORNER_INSET = 0.05` — corner targets are pulled in this far from the face edges.

### 10.2 `static double[] eyePoints(JarAssembly assembly, int scale, int spacing, int maximumPoints)` — `PreviewOcclusion.java:37-57`

Returns flattened `x, y, z` triples.

1. `margin = 0.5 / max(1, scale)`; `step = max(1, spacing) / (double) max(1, scale)` (`:38-39`).
2. `points = []`. Repeat for `attempt = 0 .. 31` (at most 32 attempts) (`:43-51`):
   1. `xs = axisPoints(minX + margin, maxX - margin, step)`; same for `ys` (Y bounds) and `zs`
      (Z bounds), using the assembly's bounding box.
   2. `points = shellPoints(assembly, xs, ys, zs)`.
   3. If `points.size() <= maximumPoints` **or** `(xs.length == 2 && ys.length == 2 && zs.length == 2)`
      → stop.
   4. Else `step *= 1.5` and retry.

   If all 32 attempts are exhausted, the last `points` is used even if it exceeds the cap.
3. Flatten in list order.

`axisPoints(minimum, maximum, step)` (`:81-88`):

```
count = max(2, (int) floor((maximum - minimum) / step) + 1)
values[i] = minimum + (maximum - minimum) * i / (count - 1)     for i in 0 .. count-1
```

(evaluation order: `((maximum - minimum) * i) / (count - 1)`, then add `minimum`). Always
includes both endpoints; evenly re-spaced, so the actual gap is `<= step` except when clamped to
2 points.

`shellPoints(assembly, xs, ys, zs)` (`:59-79`): iterate `i` over `xs` (outer), `j` over `ys`,
`k` over `zs` (inner):

1. `shell = i == 0 || i == xs.length-1 || j == 0 || j == ys.length-1 || k == 0 || k == zs.length-1`.
2. `centre = i == xs.length/2 && j == ys.length/2 && k == zs.length/2` (integer division).
3. Skip unless `shell || centre`.
4. Skip unless
   `assembly.contains((int) floor(xs[i]), (int) floor(ys[j]), (int) floor(zs[k]))`.
5. Append `(xs[i], ys[j], zs[k])`.

Production arguments (`PreviewService.java:884-885`, `:1348-1349`): `scale = jar.scale`,
`spacing = config "preview.interior.occlusion.eye-spacing"` (default 15, bounded to 1..64),
`maximumPoints = config "preview.interior.occlusion.max-eye-points"` (default 128, bounded to
1..4096).

Worked values (verified numerically):

- `eyePoints(single, 32, 5, 128)`: margin `0.015625`, step `0.15625` → 7×7×7 grid → 219 points
  (218 shell + centre) > 128 → step `0.234375` → 5×5×5 grid → **99** points (98 shell + 1
  centre). Coordinates range `0.015625 .. 0.984375`.
- `eyePoints(single, 32, 1, 1)`: grid sizes per attempt 32, 21, 14, 10, 7, 5, 3, 2 (point counts
  5769, 2403, 1017, 489, 219, 99, 27, 8) → stops at the 2×2×2 grid with **8** points.
- L-shape `[(0,0,0,2,1,1), (0,0,1,1,1,1)]`, `(32, 5, 4096)`: first attempt, 13×7×13 grid, 415
  points after dropping those in the missing `(1,0,1)` cell.

### 10.3 `static boolean visible(OccluderGrid grid, double[] eyes, int x, int y, int z)` — `PreviewOcclusion.java:95-116`

Reports whether the block at integer offset `(x, y, z)` can be seen from any eye point.

1. Early reject: if all six face neighbors `(x±1,y,z)`, `(x,y±1,z)`, `(x,y,z±1)` are
   `grid.occluding` → `false` (`:98-100`).
2. For each eye triple (loop `eye = 0; eye + 2 < eyes.length; eye += 3`; a trailing partial
   triple is ignored) (`:101-102`), for `axis = 0, 1, 2` in order (`:103`):
   1. `eyeOnAxis` = the eye's coordinate on that axis; `minimum` = the block's integer
      coordinate on that axis.
   2. `step = eyeOnAxis > minimum + 1 ? +1 : eyeOnAxis < minimum ? -1 : 0` (`:108`). If `0`
      (the eye is within the block's slab on this axis, bounds inclusive) skip this axis.
   3. If the neighbor block one `step` along this axis is `grid.occluding` skip (that face is
      covered) (`:110-111`).
   4. If `faceVisible(grid, eye, x, y, z, axis, step)` → return `true` (`:112`).
3. Return `false`.

With an empty `eyes` array the result is always `false`. The target block itself need not be
occluding or renderable. The caller only asks about offsets that are `grid.renderable`
(`PreviewService.java:890`).

`faceVisible(grid, eyeX, eyeY, eyeZ, x, y, z, axis, step)` (`:118-137`):

1. `onAxis = blockCoord(axis) + (step > 0 ? 1 - SURFACE_INSET : SURFACE_INSET)`.
2. The two in-plane axes: `first = (axis == 0) ? 1 : 0`; `second = (axis == 2) ? 1 : 2`.
   So axis 0 → (1, 2); axis 1 → (0, 2); axis 2 → (0, 1). `firstMinimum`/`secondMinimum` = the
   block's integer coordinate on those axes.
3. Centre ray: target with `point[axis] = onAxis`, `point[first] = firstMinimum + 0.5`,
   `point[second] = secondMinimum + 0.5`. If `reaches(...)` → `true`.
4. Corner rays, `corner = 0, 1, 2, 3` in order:
   `firstOffset = (corner & 1) == 0 ? CORNER_INSET : 1 - CORNER_INSET`;
   `secondOffset = (corner & 2) == 0 ? CORNER_INSET : 1 - CORNER_INSET`;
   target `(onAxis, firstMinimum + firstOffset, secondMinimum + secondOffset)`; if
   `reaches(...)` → `true`.
5. `false`.

`reaches(grid, eyeX, eyeY, eyeZ, target[3], blockX, blockY, blockZ)` (`:149-179`) — voxel
traversal (Amanatides & Woo) with the ray parameter normalized so `t = 1` is the target point:

```
x, y, z   = floor(eyeX), floor(eyeY), floor(eyeZ)
delta*    = target* - eye*
step*     = sign(delta*)                           // +1, -1, or 0
next*     = (step* == 0) ? +inf
          : ((step* > 0) ? (voxel* + 1 - eye*) : (eye* - voxel*)) / abs(delta*)
span*     = (delta* == 0) ? +inf : 1 / abs(delta*)

start = true
for guard = grid.maximumSteps() down to 1:
    if (x, y, z) == (blockX, blockY, blockZ): return true
    if !start && grid.occluding(x, y, z):     return false
    start = false
    next = min(nextX, min(nextY, nextZ))
    if next > 1: return true          // passed the target point without entering the block
    if next == nextX:      x += stepX; nextX += spanX
    else if next == nextY: y += stepY; nextY += spanY
    else:                  z += stepZ; nextZ += spanZ
return true                            // guard exhausted
```

Notes: the voxel containing the eye is never tested for occlusion (`start`); the target-block
test comes before the occlusion test, so an occluding target is still "reached"; on ties the
axis priority is X, then Y, then Z, and only one axis advances per iteration; both "overshoot"
and "guard exhausted" resolve to **visible** (never hide on a numerical doubt).

`floor(double value)` (`:194-197`): `truncated = (int) value; return value < truncated ? truncated - 1 : truncated`.
Elsewhere (`shellPoints`) the standard `Math.floor` then `(int)` cast is used; both agree for
in-range finite values.

### 10.4 `OccluderGrid` — `PreviewOcclusion.java:204-271`

Dense two-channel bit grid over an axis-aligned box of outside-block offsets. Mutable while
being filled (single thread), then read-only.

Fields (`:205-212`): `minX, minY, minZ` (int, inclusive origin), `sizeX, sizeY, sizeZ` (int),
`occluding` and `renderable` (arrays of 64-bit words, all zero initially).

- Constructor `OccluderGrid(minX, minY, minZ, sizeX, sizeY, sizeZ)` (`:214-227`): if any size
  `<= 0` → `IllegalArgumentException("An occluder grid needs a positive size")`.
  `words = (sizeX * sizeY * sizeZ + 63) >>> 6` (32-bit int arithmetic); both arrays have
  `words` elements.
- `index(x, y, z)` (private, `:265-270`): `local = (x - minX, y - minY, z - minZ)`; if any
  component is outside `0 .. size-1` → `-1`; else `(localY * sizeX + localX) * sizeZ + localZ`.
- `set` (private, `:254-258`): `index < 0` → no-op; else
  `bits[index >>> 6] |= 1L << (index & 63)`.
- `get` (private, `:260-263`): `index >= 0 && (bits[index >>> 6] & (1L << (index & 63))) != 0`.
- `setOccluding(x,y,z)`, `setRenderable(x,y,z)`, `occluding(x,y,z)`, `renderable(x,y,z)`
  (`:229-235`): the two channels are independent. **Out-of-grid reads are `false`** ("unknown
  surroundings must never hide a block"); out-of-grid writes are ignored.
- `maximumSteps()` (`:238`): `3 * (sizeX + sizeY + sizeZ) + 8`.
- `fingerprint()` (`:241-248`): 64-bit FNV-1a-style hash over 64-bit values, wrapping
  arithmetic:

  ```
  hash = 0xcbf29ce484222325
  mix(hash, v) = (hash XOR v) * 0x100000001b3        // wrapping 64-bit multiply
  hash = mix(hash, minX); mix minY; mix minZ; mix sizeX; mix sizeY; mix sizeZ
         // each int is SIGN-EXTENDED to 64 bits before the XOR
  for each word of occluding (index order):  hash = mix(hash, word)
  for each word of renderable (index order): hash = mix(hash, word)
  ```

  Whole 64-bit values are mixed in one step (not byte-by-byte). The fingerprint is only used
  in-process as a cache key check (`PreviewService.java:880-882`), never persisted.

Production grid (`PreviewService.java:906-910`): origin `(-radius, -radius, -radius)`, size
`(assembly.width + 2*radius, assembly.height + 2*radius, assembly.depth + 2*radius)`.

### 10.5 Unit tests — `PreviewOcclusionTest.java`

Helpers (`:127-146`): `RADIUS = 8`; `grid()` = `OccluderGrid(-8, -8, -8, 17, 17, 17)`;
`centre()` = `[0.5, 0.5, 0.5]`; `solid(grid, x, y, z)` sets both occluding and renderable;
`wall(grid, x)` = `solid` for every `y` in `-8..8` and `z` in `-8..8` at that `x`.

| # | Test (`file:line`) | Given | When | Then |
|---|---|---|---|---|
| 1 | `blockFacingOpenAirIsVisible` (`:15-21`) | empty grid; `solid(4,0,0)` | `visible(grid, centre(), 4, 0, 0)` | `true`. |
| 2 | `blockBehindAWallIsCulled` (`:23-30`) | `wall(2)`; `solid(4,0,0)` | `visible(grid, centre(), 4, 0, 0)` | `false`. |
| 3 | `wallItselfStaysVisible` (`:32-38`) | `wall(2)` | `visible(grid, centre(), 2, 0, 0)` | `true`. |
| 4 | `buriedBlockIsCulled` (`:40-48`) | `solid` for all `x` in 3..5, `y` in -1..1, `z` in -1..1 | `visible(grid, centre(), 4, 0, 0)` | `false`. |
| 5 | `blockHiddenFromOneEyePointIsKeptWhenAnotherSeesIt` (`:50-60`) | `solid(1, y, z)` for `y` in -8..8, `z` in -8..1; `solid(4,0,2)` | (a) `visible(grid, centre(), 4, 0, 2)`; (b) `visible(grid, [0.5,0.5,0.5, 0.5,0.5,2.5], 4, 0, 2)` | (a) `false`; (b) `true`. |
| 6 | `blockJustPastAnEdgeIsKeptByTheCornerRays` (`:62-70`) | `solid(2,0,0)`; `solid(3,0,0)` (target itself not set) | `visible(grid, centre(), 3, 0, 1)` | `true`. |
| 7 | `blockOutsideTheGridIsTreatedAsVisible` (`:72-77`) | empty grid | `visible(grid, centre(), 12, 0, 0)` (`RADIUS + 4`) | `true`. |
| 8 | `fingerprintTracksTheBlockLayout` (`:79-88`) | `empty = grid()`; `occupied = grid()`; `before = occupied.fingerprint()`; then `solid(occupied, 4, 0, 0)` | compare fingerprints | `before != occupied.fingerprint()`; `empty.fingerprint() != occupied.fingerprint()`. |
| 9 | `eyePointsCoverTheJarAndRespectTheBudget` (`:90-104`) | — | `eyes = eyePoints(JarAssembly.single(), 32, 5, 128)` | `eyes.length > 0` and divisible by 3; `eyes.length / 3 <= 128`; every coordinate strictly between 0 and 1; minimum coordinate `< 0.05` and maximum `> 0.95`. (Actual: 99 points, range 0.015625..0.984375.) |
| 10 | `eyePointsSkipCellsTheAssemblyDoesNotHave` (`:106-118`) | L-shape `[JarPart(0,0,0,2,1,1), JarPart(0,0,1,1,1,1)]` | `eyes = eyePoints(assembly, 32, 5, 4096)` | for every triple, `assembly.contains(floor(x), floor(y), floor(z))`. |
| 11 | `tightBudgetFallsBackToTheCornersOfTheJar` (`:120-125`) | — | `eyes = eyePoints(JarAssembly.single(), 32, 1, 1)` | `eyes.length / 3 == 8`. |

---

## 11. `ProtocolPreviewMath`

File: `ProtocolPreviewMath.java` (9 lines). Package-private `final class`, static-only, pure.

### 11.1 `static double mapCoordinate(double value, double sourceOrigin, double targetOrigin, double scale)` — `ProtocolPreviewMath.java:6-8`

`return targetOrigin + (value - sourceOrigin) * scale;` — one coordinate of an affine map that
sends `sourceOrigin` to `targetOrigin` and scales distances by `scale`. No validation. It has
no caller under `src/main/java`; its production callers are the per-version adapter modules
(`adapters/v1_21_11/src/main/java/worldInAJar/ProtocolEntityPreview.java:846-851`
and the sibling `adapters/v26_*` modules), where the `protocol` entity-preview backend maps each
axis of a packet position: `value` = the packet point, `sourceOrigin` = the real entity's
location, `targetOrigin` = that entity's mapped preview location, `scale` = the world scale
between the two sides.

### 11.2 Unit tests — `ProtocolPreviewMathTest.java`

Exact `double` equality (no tolerance).

| # | Test (`file:line`) | When | Then |
|---|---|---|---|
| 1a | `scalesAWorldPointAroundMappedEntityOrigins` (`:8-11`) | `mapCoordinate(42.0, 10.0, 100.0, 1.0 / 32.0)` | `101.0` |
| 1b | | `mapCoordinate(42.0, 10.0, 100.0, 32.0)` | `1124.0` |
| 2 | `preservesTranslationWhenScaleIsOne` (`:13-15`) | `mapCoordinate(6.5, 20.0, 10.0, 1.0)` | `-3.5` |

---

## 12. `SpectatorRecovery`

File: `SpectatorRecovery.java` (45 lines). Package-private immutable record. Constructed and
transformed by `SpectatorService` (`SpectatorService.java:79`, `:123`, `:227`, `:244`, `:393`).

**Purpose.** Everything needed to put a player back after a plugin-driven spectator session:
either the player was shrunk into a carried jar and follows its carrier (`FOLLOW_CARRIER`), or
the player is temporarily inspecting a jar while their body position is remembered
(`INSPECT_JAR`).

### 12.1 Components (`SpectatorRecovery.java:7-10`)

| Component | Type | Meaning |
|---|---|---|
| `kind` | `Kind` enum: `FOLLOW_CARRIER`, `INSPECT_JAR` (`:39`) | Mode; non-null. |
| `jarId` | UUID or null | Jar the player belongs to; null once the jar is gone. |
| `carrierId` | UUID or null | Player carrying the jar; **required when `jarId` is non-null**. |
| `gameMode` | `GameMode` | Game mode to restore; non-null and never `SPECTATOR`. |
| `relativeX/Y/Z` | double | Position relative to the jar's interior origin (interior blocks). |
| `yaw`, `pitch` | float | View rotation to restore. |
| `fallbackWorld` | String, non-null | World name of the fallback location. |
| `fallbackX/Y/Z` | double | Fallback location. |

Structural equality (record).

### 12.2 Validation (compact constructor, `SpectatorRecovery.java:11-17`)

Throw `IllegalArgumentException("Invalid spectator recovery data")` if **any** of:

- `kind == null`
- `gameMode == null`
- `gameMode == SPECTATOR`
- `fallbackWorld == null`
- `jarId != null && carrierId == null`
- any of `relativeX, relativeY, relativeZ, yaw, pitch, fallbackX, fallbackY, fallbackZ` is NaN
  or ±infinity (`finite` helper, `:41-44`; floats are widened to double).

`jarId == null` is valid (with or without a carrier).

### 12.3 `remap(UUID targetJarId, int offsetX, int offsetY, int offsetZ, int scale, String world, double x, double y, double z)` — `SpectatorRecovery.java:19-29`

Used when the jar the player is in gets merged into / re-homed as another jar. Returns a new
record (validated again):

| Component | `FOLLOW_CARRIER` | `INSPECT_JAR` |
|---|---|---|
| `kind`, `carrierId`, `gameMode`, `yaw`, `pitch` | unchanged | unchanged |
| `jarId` | `targetJarId` | `targetJarId` |
| `relativeX` | `relativeX + offsetX * scale` | unchanged |
| `relativeY` | `relativeY + offsetY * scale` | unchanged |
| `relativeZ` | `relativeZ + offsetZ * scale` | unchanged |
| `fallbackWorld` | `world` | unchanged |
| `fallbackX/Y/Z` | `x, y, z` | unchanged |

`offset * scale` is a 32-bit int multiply (wrapping) whose result is then added to the double.
If `targetJarId != null` while `carrierId == null`, or `world == null` for `FOLLOW_CARRIER`,
the constructor throws.

### 12.4 `fallback(String world, double x, double y, double z)` — `SpectatorRecovery.java:31-37`

Used when the jar is deleted. Returns a new record with:
`kind` unchanged; `jarId = null`; `carrierId = null`; `gameMode` unchanged;
`relativeX = relativeY = relativeZ = 0`; `yaw`, `pitch` unchanged; and the fallback location
replaced by `(world, x, y, z)` **only for `FOLLOW_CARRIER`** — for `INSPECT_JAR` the existing
fallback (the player's outside body position) is kept.

### 12.5 Unit tests — `SpectatorRecoveryTest.java`

Helper `recovery(jarId)` (`:73-77`):
`new SpectatorRecovery(FOLLOW_CARRIER, jarId, randomUUID, GameMode.ADVENTURE, 12.25, 20.5, 6.75, yaw=40, pitch=-10, "outside", 0.5, 65, 0.5)`.

| # | Test (`file:line`) | Given | When | Then |
|---|---|---|---|---|
| 1 | `remapPreservesPositionWithinAnAttachedJar` (`:13-26`) | `recovery(source)`, a different UUID `target` | `remap(target, 2, 1, -3, 32, "world", 10.5, 65, 10.5)` | `jarId == target`; `relativeX == 76.25`; `relativeY == 52.5`; `relativeZ == -89.25`; `gameMode == ADVENTURE`. |
| 2 | `deletionConvertsRecoveryToAnExteriorFallback` (`:28-38`) | `recovery(randomUUID)` | `fallback("outside", 4.5, 70, -8.5)` | `jarId == null`; `carrierId == null`; `fallbackWorld == "outside"`; `fallbackX == 4.5`; `fallbackY == 70`; `fallbackZ == -8.5`. |
| 3 | `nonFiniteLocationsAreRejected` (`:40-45`) | — | `new SpectatorRecovery(FOLLOW_CARRIER, randomUUID, randomUUID, SURVIVAL, NaN, 1, 1, 0, 0, "world", 0, 64, 0)` | throws `IllegalArgumentException`. |
| 4a | `jarRecoveryRequiresANonSpectatorModeAndCarrier` (`:47-56`) | — | `new SpectatorRecovery(FOLLOW_CARRIER, randomUUID, carrierId=null, SURVIVAL, 1, 1, 1, 0, 0, "world", 0, 64, 0)` | throws `IllegalArgumentException`. |
| 4b | | — | `new SpectatorRecovery(FOLLOW_CARRIER, randomUUID, randomUUID, SPECTATOR, 1, 1, 1, 0, 0, "world", 0, 64, 0)` | throws `IllegalArgumentException`. |
| 5 | `inspectionKeepsItsOutsideBodyWhenJarChangesOrIsDeleted` (`:58-71`) | `new SpectatorRecovery(INSPECT_JAR, randomUUID, randomUUID, CREATIVE, 0, 0, 0, yaw=25, pitch=5, "body-world", 4.5, 70, -8.5)` | `remapped = recovery.remap(randomUUID, 2, 1, -3, 32, "jar-world", 100, 80, 100)`; `deleted = remapped.fallback("jar-world", 101, 81, 101)` | `deleted.fallbackWorld == "body-world"`; `fallbackX == 4.5`; `fallbackY == 70`; `fallbackZ == -8.5`. |

---

## 13. `JarItems`

File: `JarItems.java` (211 lines). `public final class`; one instance built in `onEnable`
(`WorldInAJar.java:25`). Needs server item APIs (server thread), except the static `lore`
function which is pure.

**Purpose.** Creates and recognizes the two custom items (the jar and the portal side), encodes
jar geometry in item persistent data, and builds the crafting recipes.

### 13.1 Persistent-data keys (`JarItems.java:19-38`)

Namespace = the plugin's name lower-cased = **`worldinajar`** (`plugin.yml:1`).

| Field | Full key | Data type | Written value | Meaning |
|---|---|---|---|---|
| `itemKey` | `worldinajar:jar` | BYTE | `1` | Marker: "this item is a jar". Only presence (with BYTE type) is tested. |
| `idKey` | `worldinajar:jar_id` | STRING | `UUID.toString()` | Bound jar id; absent on a blank (never-placed) jar. |
| `widthKey` | `worldinajar:jar_width` | INTEGER | bounding-box width | Legacy/fallback geometry. |
| `depthKey` | `worldinajar:jar_depth` | INTEGER | bounding-box depth | Legacy/fallback geometry. (There is **no** height key.) |
| `scaleKey` | `worldinajar:jar_scale` | INTEGER | scale as passed | Interior scale. |
| `partsKey` | `worldinajar:jar_parts` | INTEGER_ARRAY | 6 ints per part: `x, y, z, width, height, depth` | Geometry (format version 2). |
| `partsVersionKey` | `worldinajar:jar_parts_version` | INTEGER | `2` | Encoding version of `jar_parts`. |
| `portalSideKey` | `worldinajar:portal_side` | BYTE | `1` | Marker: "this item is a portal side". |

Recipe keys: `worldinajar:world_jar` (`:194`) and `worldinajar:portal_side` (`:207-209`).
Legacy recipe keys removed on enable/disable (never registered by this version):
`worldinajar:combine_jars_2` … `worldinajar:combine_jars_9` (`WorldInAJar.java:74-78`).

### 13.2 Jar item creation

Overloads (`JarItems.java:40-51`):

- `create(UUID id)` → `create(id, JarAssembly.single(), scale)` with
  `scale = clamp(config.getInt("jar.scale", 32), 16, 256)` (`max(16, min(256, value))`), read
  from the live config at call time.
- `create(id, assembly, scale)` → `create(id, assembly, scale, [])`.
- `create(id, assembly, scale, occupantNames)` → `create(id, assembly, scale, occupantNames, null)`.

`create(UUID id, JarAssembly assembly, int scale, Collection<String> occupantNames, String customName)`
(`:53-84`):

1. `assembly = assembly.normalized()`.
2. New item stack: material **`GLASS`**, amount 1.
3. If item meta is available (always, for glass):
   1. `dimensions = width + "x" + height + "x" + depth` (bounding box, lowercase `x`, no spaces).
   2. Display name (`:62-64`):
      - `customName` if it is non-null and not blank — used verbatim;
      - else `"World in a Jar"` if the assembly has exactly 1 cell;
      - else `"Combined World Jar (" + dimensions + ")"`, e.g. `Combined World Jar (2x1x1)`.
   3. Lore = `lore(id, assembly, occupantNames)` (13.3).
   4. Max stack size = **1**.
   5. Persistent data: `jar` = BYTE 1; `jar_width` = width; `jar_depth` = depth;
      `jar_scale` = `scale` exactly as passed (**not clamped on write**);
      `jar_parts` = int array of length `6 * parts.size()`, part `i` at indices `6i .. 6i+5` in
      the order `x, y, z, width, height, depth`, parts in assembly order;
      `jar_parts_version` = 2; and, only if `id != null`, `jar_id` = `id.toString()`.
4. Return the stack.

All names and lore lines are set through the legacy plain-string item-meta API with **no color
or formatting codes**; the client's default styling for custom names/lore applies.

### 13.3 `static List<String> lore(UUID id, JarAssembly assembly, Collection<String> occupantNames)` — `JarItems.java:98-117`

Pure; returns an immutable list.

1. Line 1: `"Place to create a miniature world"` if `id == null`, else
   `"Contains a persistent miniature world"`.
2. Line 2: `"Footprint: " + width + "x" + height + "x" + depth + ", parts: " + parts.size()`,
   e.g. `Footprint: 1x1x1, parts: 1`. (Uses the assembly as given; callers pass normalized.)
3. If `id == null` → return these two lines (`occupantNames` is not read and may be null).
4. `visibleNames` = `occupantNames` with null and blank entries removed, exact duplicates removed
   (case-sensitive, first occurrence kept), then sorted **case-insensitively**, ties (names equal
   ignoring case) broken by natural (case-sensitive, code-unit) order.
5. If `visibleNames` is empty: add `"Players inside: None"`.
   Else add `"Players inside (" + count + "):"` followed by one line `"- " + name` per name.

### 13.4 `updateOccupants(ItemStack item, Collection<String> occupantNames)` — `JarItems.java:86-96`

1. `id = id(item)`, `assembly = assembly(item)`; if either is null → `false`.
2. `updated = lore(id, assembly, occupantNames)`.
3. If the item has no meta, or `updated` equals the item's current lore → `false` (no write).
4. Set the lore on the item (mutates the passed stack) → `true`.

Only the lore changes; display name and persistent data are untouched. Callers must write the
stack back to its slot/entity when `true` is returned.

### 13.5 Recognition and decoding

- `isJar(item)` (`:119-123`): item non-null, has meta, and persistent data has `jar` as BYTE.
  **The material is not checked.**
- `isPortalSide(item)` (`:137-141`): same, for `portal_side` BYTE. Material not checked.
- `id(item)` (`:143-149`): `null` unless the item is a jar; then read `jar_id`; `null` if absent
  or not a valid UUID string (parse failure swallowed).
- `scale(item)` (`:185-191`): let `fallback = clamp(config.getInt("jar.scale", 32), 16, 256)`.
  Not a jar → `fallback`. Else `jar_scale` absent → `fallback`; present →
  `clamp(value, 16, 256)`.
- `assembly(item)` (`:151-183`):
  1. Not a jar → `null`.
  2. `encoded = jar_parts` (int array or null); `version = jar_parts_version` (int or null).
  3. **Version 2 path**: if `version != null && version >= 2 && encoded != null && encoded.length > 0 && encoded.length % 6 == 0`:
     build parts from consecutive 6-tuples `(x, y, z, width, height, depth)` and return
     `new JarAssembly(parts).normalized()`. On `IllegalArgumentException` (non-positive
     dimension, overlap) → return `null`. (An `ArithmeticException` from overflow is **not**
     caught and propagates.)
  4. **Legacy path**: else if `(version == null || version < 2) && encoded != null && encoded.length > 0 && encoded.length % 4 == 0`:
     build parts from consecutive 4-tuples `(x, z, width, depth)` (flat: `y = 0`, `height = 1`),
     return the normalized assembly; `IllegalArgumentException` → `null`.
  5. **Fallback**: otherwise (no parts array, empty array, or a length that does not fit the
     version) → `JarAssembly.rectangle(w, d)` with `w = jar_width` absent → 1 else
     `max(1, value)`, and likewise `d` from `jar_depth`.

### 13.6 Portal side item — `createPortalSide()` (`JarItems.java:125-135`)

Material **`PURPLE_STAINED_GLASS_PANE`**, amount 1; display name `"Jar Portal Side"`; lore
exactly one line `"Right-click an exposed jar side to install"`; persistent data
`portal_side` = BYTE 1. Max stack size is **not** overridden (stacks normally).

### 13.7 Recipes

| Method | Key | Result | Shape (rows top→bottom) | Ingredients |
|---|---|---|---|---|
| `recipe(JavaPlugin plugin)` (`:193-198`) | `worldinajar:world_jar` | `create(null)` — a blank jar (no `jar_id`, single cell, lore lines 1–2 only, scale from config at call time), amount 1 | `"G G"`, `"G G"`, `"GGG"` | `G` = `GLASS`; the two spaces are empty slots (7 glass total) |
| `portalSideRecipe()` (`:200-205`) | `worldinajar:portal_side` | `createPortalSide()`, amount 1 | `"PP"`, `"PP"` | `P` = `GLASS_PANE` (4 panes) |

`portalSideRecipeKey()` (`:207-209`) returns `worldinajar:portal_side`.

Registration (`WorldInAJar.java:33-39`, `:65-67`): on enable, remove `world_jar`,
`portal_side`, and `combine_jars_2..9`, then add both recipes; on disable remove them all
again. Shaped recipes: the jar pattern is 3×3 so it is not mirror-sensitive (it is symmetric);
the pane pattern is 2×2 and matches anywhere in the grid per vanilla shaped-recipe rules.

### 13.8 Unit tests — `JarItemsTest.java`

| # | Test (`file:line`) | Given | When | Then |
|---|---|---|---|---|
| 1 | `persistentJarLoreListsPlayersInStableOrder` (`:11-19`) | random id, `JarAssembly.single()`, names `["zoe", "Alex"]` | `lore(...)` | `lore[2] == "Players inside (2):"`; `lore[3] == "- Alex"`; `lore[4] == "- zoe"`. |
| 2 | `persistentJarLoreShowsWhenNoLivePlayersAreInside` (`:21-26`) | random id, single, names `[]` | `lore(...)` | `lore[2] == "Players inside: None"`. |
| 3 | `unboundRecipeJarDoesNotHaveAnOccupantSection` (`:28-33`) | `id = null`, single, names `["Alex"]` | `lore(...)` | `lore.size() == 2`. |

---

## 14. `JarItemLoreService`

File: `JarItemLoreService.java` (100 lines). Package-private `final class`; one instance built in
`onEnable` (`WorldInAJar.java:28`). All instance methods touch live inventories/entities and run
on the **server thread**.

**Purpose.** Keeps the "Players inside" lore of jar item stacks in sync with who is actually
inside each jar, wherever those stacks currently are.

### 14.1 Fields (`JarItemLoreService.java:15-18`)

`plugin` (main plugin), `repository` (`JarRepository`), `items` (`JarItems`),
`interiors` (`InteriorService`). Set once in the constructor (`:20-26`); no other state.

### 14.2 Methods

- `static boolean isVisible(GameMode gameMode, boolean dead)` (`:36-38`):
  `gameMode != SPECTATOR && !dead`. Pure.

- `List<String> playerNames(JarRecord jar)` (`:28-34`): take `interiors.occupants(jar)` — the
  players whose tracked session maps to this jar's id and who are online and currently located
  inside the jar's interior region (`InteriorService.java:286-294`); keep those with
  `isVisible(player.gameMode, player.isDead)`; map to the player name; sort
  case-insensitively; return an immutable list. (`JarItems.lore` then re-sorts with its own
  tie-break and de-duplicates.)

- `void refresh(UUID jarId)` (`:40-62`):
  1. `jarId == null` → return. No record with that id → return.
  2. `names = playerNames(jar)` (computed once).
  3. For **every online player**, in this order: their main inventory (all slots of
     `getInventory()`, which includes armor and off-hand), their ender chest, and the **top**
     inventory of whatever inventory view they have open — for each slot `0 .. size-1`: if
     `jarId.equals(items.id(stack))` and `items.updateOccupants(stack, names)` returns true,
     write the stack back to that slot (private helper, `:92-99`). Then the item on the
     player's cursor: same test, written back with `setItemOnCursor`.
  4. For **every loaded world**, for every dropped-item entity: same test on its stack, written
     back with `setItemStack`.

  Not covered: jar items inside closed containers/block inventories nobody has open, item
  frames, other entities' inventories, bundles/shulker contents.

- `void refresh(Collection<UUID> jarIds)` (`:64-66`): drop nulls, de-duplicate (first
  occurrence order), call `refresh(id)` for each.

- `void refreshPlayer(Player player)` (`:68-78`): `refreshInventory` on the player's inventory,
  ender chest, and open top inventory; then, for the cursor item: `cursorId = items.id(cursor)`;
  if non-null and a record exists and `items.updateOccupants(cursor, playerNames(record))` →
  `setItemOnCursor(cursor)`.

- `void refreshInventory(Inventory inventory)` (`:80-90`): for each slot `0 .. size-1`:
  `jarId = items.id(stack)`; skip if null; look up the record; if it exists and
  `items.updateOccupants(stack, playerNames(jar))` → write the stack back to the slot. (Names
  are recomputed per stack here, unlike `refresh(UUID)`.) Stacks whose id has no record are left
  untouched.

### 14.3 Unit tests — `JarItemLoreServiceTest.java`

| # | Test (`file:line`) | When | Then |
|---|---|---|---|
| 1 | `onlyLiveNonSpectatorPlayersAreVisible` (`:10-17`) | `isVisible(SURVIVAL, false)` | `true` |
| | | `isVisible(CREATIVE, false)` | `true` |
| | | `isVisible(ADVENTURE, false)` | `true` |
| | | `isVisible(SPECTATOR, false)` | `false` |
| | | `isVisible(SURVIVAL, true)` | `false` |

---

## 15. `config.yml` / `plugin.yml` keys referenced by these classes

Directly read by the classes in this document:

| Key | `config.yml` value | Code default | Read by | Notes |
|---|---|---|---|---|
| `jar.scale` | `32` (`config.yml:19`) | `32` | `JarItems.java:41`, `:186`, `:188` | Clamped to `16..256` at every read. Existing jars keep their stored scale. |

Read by callers and passed into the classes in this document:

| Key | `config.yml` value | Code default | Where read | Feeds |
|---|---|---|---|---|
| `interior.cell-gap` | `24` (`config.yml:43`) | **`8`** | `InteriorService.java:56` | `CellLayout.cell` `gap` |
| `interior.base-y` | `64` (`config.yml:42`) | `64` | `InteriorService.java:57` | `CellLayout.cell` `baseY`; max interior height |
| `interior.allocation-stride` | `320` (`config.yml:46`) | `320` | `InteriorService.java:58` | `CellLayout.cell` `scale` argument; `maximumInteriorSize = max(1, stride)` |
| `jar.max-combined-size` | `9` (`config.yml:23`) | `9` | `JarListener.java:674` | `CombinationPlanner` `maximumCombinedSize = max(1, value)` |
| `preview.interior.occlusion.eye-spacing` | `15` (`config.yml:94`) | `15`, bounded `1..64` | `PreviewService.java:1348` | `PreviewOcclusion.eyePoints` `spacing` |
| `preview.interior.occlusion.max-eye-points` | `128` (`config.yml:96`) | `128`, bounded `1..4096` | `PreviewService.java:1349` | `PreviewOcclusion.eyePoints` `maximumPoints` |

`plugin.yml`: `name: WorldInAJar` (`plugin.yml:1`) determines the `worldinajar` key namespace and
the data folder `plugins/WorldInAJar/`. No permissions or commands are checked by the classes in
this document.

Persistence file: `plugins/WorldInAJar/jars.yml` (schema in 5.2).

---

## 16. Thread-safety summary

| Class | Thread usage |
|---|---|
| `CellLayout`, `JarPart`, `JarAssembly`, `InteriorBoundary`, `PortalAttachmentGeometry`, `ProtocolPreviewMath`, `SpectatorRecovery`, `JarItems.lore`, `JarItemLoreService.isVisible` | Pure functions / immutable values; safe on any thread. |
| `JarAssembly`, `JarRecord` instances | Immutable after construction; freely shared with async tasks and the saver thread. `JarRecord.outsideLocation / isAt / outsideCenter / doorBlockLocation / movedTo` use live world objects → server thread. |
| `CombinationPlanner` | Explicitly documented as safe off the server thread (`CombinationPlanner.java:11`) and **is** run on the async scheduler (`JarListener.java:679`, `:797`). Inputs are immutable records/assemblies captured on the server thread; results are applied on the server thread after an equality re-check of the records. |
| `PreviewOcclusion` | Documented as safe off the server thread (`PreviewOcclusion.java:18`); runs on the preview block-scan thread. An `OccluderGrid` is built and read by a single thread (no synchronization). |
| `DoorwayCollision` | Pure, but its only caller reads live block collision shapes on the server thread. |
| `JarRepository` | All public methods are intended for the **server thread**: the maps are plain unsynchronized hash maps and `all()`/`withPortals()` are live views. The only concurrency is the saver: immutable snapshots are taken on the calling thread and written on the single `world-in-a-jar-save` daemon thread in FIFO order. `load()` blocks the caller until pending writes finish. `close()` blocks up to 5 s then writes synchronously. `save()` writes synchronously on the caller thread. |
| `JarItems` (instance methods), `JarItemLoreService` (instance methods) | Server thread (item meta, inventories, entities, live config). |

---

## 17. Subtle behaviors / easy-to-miss details

1. **`CellLayout.cell`'s `scale` parameter is really the allocation stride.** Production passes
   `interior.allocation-stride` (320), not the jar's scale; spacing is `stride + gap`
   (`InteriorService.java:77`). The unit tests happen to pass `320, 8`.
2. **`interior.cell-gap` default mismatch.** Code default is `8`; the shipped `config.yml`
   value is `24`. A config without the key behaves differently from the shipped file.
3. **The cell layout is not a spiral.** Each ring walks the new column bottom-to-top
   (`z = 0..side-1`), then the new row from `x = 0` to `side-2`.
4. **Legacy `scale` default on load is `60`** (`JarRepository.java:65`), not the config default
   32, and the loaded scale is never clamped (items clamp to 16..256, records do not).
5. **The 4-argument `JarPart` constructor is `(x, z, width, depth)`**, not `(x, y, ...)`.
6. **`maxX/maxY/maxZ` are exclusive.** `width = maxX - minX`.
7. **`JarAssembly` equality is part-list equality (order-sensitive)**, not cell-set equality.
8. **No connectivity validation anywhere.** Assemblies may be disjoint (test 1 of
   `JarAssemblyTest` relies on it); `detach` can leave a disconnected remainder.
9. **`cells()` has a defined iteration order** (parts in order; X outer, Y, Z inner) and returns
   the same cached instance. `touchingInteriorFace` output order depends on it;
   `defaultPortalCell` and `attachmentCandidates` do not (explicit tie-break / sort).
10. **Overflow surfaces as `ArithmeticException`, not `IllegalArgumentException`,** from the
    `JarAssembly` constructor. `CombinationPlanner` catches both; `JarItems.assembly` catches
    only `IllegalArgumentException`; `JarRepository.load` catches all runtime exceptions.
11. **`normalized()`/`translated(0,0,0)` return the same instance** when no shift is needed.
12. **`JarRecord` does not normalize its parts**, but `outsideCenter()` and
    `defaultPortalCell()` assume a normalized assembly (they use `width/2.0` without `minX`).
13. **`defaultPortalCell` ignores `modY`** and throws "no exposed portal face" for
    `UP`/`DOWN`/`SELF`; `null` face is a null-pointer failure. `JarRepository.create` therefore
    requires a non-null horizontal `door`.
14. **`doorX/Y/Z` are kept verbatim when `door == null`** and participate in `equals`; only
    `withoutPortal()` zeroes them. On load, a `NONE` face forces `(0,0,0)` regardless of the
    stored `portal-x/y/z`.
15. **`movedTo` ignores its `BlockFace` argument**; moving a jar never rotates its portal.
16. **`pickedUp()` keeps the last world/coordinates.** `isAt` returns false for an unplaced jar
    regardless of coordinates.
17. **`placed` inference for legacy files touches the world** (is the block at the origin
    `GLASS`, and only if the world is loaded) — at load time, on the server thread.
18. **Corrupt or unreadable `jars.yml` silently loads as empty** (Bukkit logs, the plugin does
    not abort), `nextCell` resets to 0, and the next mutation **overwrites the file** — losing
    all jars and allowing cell indices to be reused over existing interior builds.
19. **Invalid individual records are dropped from the file on the next save**, and do not
    reserve their cell index (only the stored `next-cell` protects it).
20. **No save debounce.** Every mutator enqueues a full-file rewrite; `rename`,
    `setLastHolder`, `setRespawn` enqueue even when nothing changed; `remove` only when a
    record existed. Writes are not atomic (no temp-file rename).
21. **Record order in `jars.yml` is unspecified** (hash-map order) and can change between saves.
22. **Cell indices are never reused**, and `createCarried`/`replaceInNewCell` consume an index
    even if record construction then fails.
23. **`replaceInNewCell` keeps the id, owner, scale, and metadata** but moves the jar to a brand
    new interior cell; the old cell's contents are the caller's responsibility.
24. **A `JarMeta` entry exists for every loaded record** (possibly all-null) but only appears
    for newly created records once a name/holder/respawn is set. Null name/holder write no key.
25. **`byName` is case-insensitive, first match in unspecified order; names are not unique** and
    are not trimmed. Blank names are stored as null by `rename` but a blank name already in the
    file is loaded as-is.
26. **Respawn points store yaw but not pitch or world**; `respawn()` returns pitch 0 in the
    interior world passed by the caller.
27. **`loadParts` normalizes multi-part lists without adjusting the origin or portal cell**
    (harmless for files written by the plugin, which are already normalized).
28. **`attachmentCandidates` returns the un-normalized world-coordinate assembly** (target parts
    first, then source parts) and only checks obstruction of the **target's** portal face.
    Contact cells are those with no source cell at `cell - face` and are tried in `y, z, x`
    ascending order; the caller picks the first whose world space is clear.
29. **`DetachmentPlan.detachedCells`/`remainingCells` are in the old jar's coordinates**, while
    `remaining`/`detached` assemblies and both portal coordinates are in the new, re-based
    coordinates. Portal coordinates are `0,0,0` when the corresponding face is null.
30. **`isBarrier` evaluates each face independently**; an edge block is a barrier if any one of
    its faces is exposed, and diagonal neighbors are never consulted. Walls are 1 block thick,
    inside the cell.
31. **`DoorwayCollision` uses strict overlap**: a collision box ending exactly at y = 0.5 or
    exactly 1/16 from the face does not clog. The opening slab is on the side of the outside
    block that faces the jar (opposite to the outward face).
32. **`touchingInteriorFace` validates the face before the `scale <= 2` early return**, ignores
    `doorCell.y` (spans every level of the wall plane), and covers all outer-wall cells in that
    plane, not just the door cell.
33. **Occlusion errs toward visible**: out-of-grid cells are non-occluding, ray overshoot
    (`next > 1`) and step-guard exhaustion both return visible, the eye's own voxel never
    occludes, and the target block need not be solid. An empty eye list makes everything
    invisible.
34. **`eyePoints` may exceed `maximumPoints`**: the 2×2×2 corner grid (up to 8 points) is always
    accepted, and after 32 widening attempts the last result is used regardless.
35. **`OccluderGrid.fingerprint` sign-extends the int fields** and mixes whole 64-bit words with
    wrapping multiplication; index layout is `(localY * sizeX + localX) * sizeZ + localZ`.
36. **`visible`'s step test is inclusive of the block's slab**: an eye coordinate exactly equal
    to `minimum` or `minimum + 1` yields step 0 for that axis.
37. **`SpectatorRecovery.fallback`/`remap` only replace the fallback location for
    `FOLLOW_CARRIER`**; `INSPECT_JAR` always keeps the original body position, and `remap`
    leaves its relative position untouched. `remap` keeps `carrierId`.
38. **Jar items are recognized purely by persistent-data markers**, never by material; a jar is
    `GLASS` with max stack size 1, a portal side is a normally stackable
    `PURPLE_STAINED_GLASS_PANE`.
39. **Item scale is clamped on read (16..256) but written unclamped**; there is no height key —
    `jar_width`/`jar_depth` are only a fallback when `jar_parts` is unusable.
40. **`jar_parts` decoding depends on `jar_parts_version`**: `>= 2` → 6 ints per part; missing or
    `< 2` → 4 ints per part `(x, z, width, depth)`; a length that does not fit the version falls
    through to the width/depth rectangle rather than failing. Invalid geometry yields `null`
    (which makes `updateOccupants` a no-op).
41. **The crafted jar's scale is baked in when the recipe is built** (`create(null)` at enable
    time); changing `jar.scale` and running `/jar reload` does not re-register the recipe.
42. **Lore sorting is case-insensitive with a case-sensitive tie-break, and de-duplication is
    case-sensitive** (`"alex"` and `"Alex"` both appear). A blank jar (`id == null`) never has
    an occupant section. A custom name replaces the display name only when non-blank.
43. **`updateOccupants` reports `false` when the lore is already identical**, so callers skip
    the slot write-back; it never changes the display name.
44. **`JarItemLoreService.refresh(UUID)` only reaches online players' inventories, ender chests,
    open top inventories, cursors, and dropped item entities in loaded worlds** — jar items in
    closed containers keep stale lore until refreshed some other way.
45. **`ProtocolPreviewMath.mapCoordinate` is only called from the `adapters/*` modules**
    (`ProtocolEntityPreview`), not from anything under `src/main/java`.
