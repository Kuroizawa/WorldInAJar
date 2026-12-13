# Plan 19 — jar rotation: the side you broke it from faces you again

**Goal.** A jar remembers which of its sides faced the player who broke it. When it is placed
again, the jar is turned (in quarter turns around the vertical axis) so that this side faces the
placing player. Everything that relates the outside of a jar to its interior turns with it: the
glass footprint of a combined jar, the portal, the miniature in the glass, the outside world seen
from inside, the mirrors, and everything that passes through the portal.

Part of 1.4.0 (not released yet; the version number does not change).

**Read first:** `AGENTS.md`, the workflow skill, the `pumpkin-plugin-dev` skill, plan 17
(§ on gaps between miniature cubes, brightness), plan 18 (forms, fluids, contents),
`docs/port/PARITY.md`. Java never rotates a jar (`JarRecord.movedTo` ignores its face,
spec01 note 15), so this is a deliberate addition; record it in PARITY as such.

## 1. Model

### 1.1 Two frames
- **Interior frame.** The frame of the interior world. A jar's cell, its blocks, its assembly
  shape as built inside and the wall its portal is on are fixed in this frame for the jar's whole
  life. Nothing in the interior world is ever moved or rewritten because of a rotation.
- **Outside frame.** The frame of the world the jar stands in.
- **Rotation `q`** ∈ {0, 1, 2, 3}: quarter turns clockwise seen from above (north → east → south
  → west) that take the interior frame to the outside frame. `q = 0` is exactly today's behaviour.

### 1.2 New record fields (persisted)
- `rotation: Rotation` — `q` of the last placement. Kept while the jar is carried.
- `front: Option<Face>` — horizontal face **in the interior frame** that faced the last player who
  broke the jar. `None` = never recorded.

Records written by 1.3.0 and earlier load as `rotation = 0`, `front = None`. A unit test loads a
1.3.0 fixture. Decide and document what an older plugin does with the new data (it must not
corrupt it silently; if the storage has a format version, use it).

### 1.3 One type for all frame maths: `wiaj_core::rotation`
`Rotation` (quarter turns) with, at least: `apply_face`, `inverse`, `compose`, `between(from: Face,
to: Face)`, rotation of an integer horizontal vector, of an `f64` vector (velocity), of a yaw
(`yaw + 90°·q`, wrapped as the rest of the code wraps yaws), of a cell inside an assembly
(with re-normalisation to a minimum of 0), of a whole `JarAssembly`, and the display quaternion
for `q`. **Quarter turns are done by swapping and negating components, never with sin/cos**, so
that coordinates that are exact today stay exact (plan 17: miniature cubes share faces exactly).
The quaternion is the only place with √½.

`JarFrame` (built from a record + cell layout): the single continuous map between the frames.
With `O` = minimum corner and `Dw` = size of the outside bounding box of the footprint, `M` =
minimum corner and `Di` = size of the interior region, `s` = scale:

    interior = (M + Di/2) + s · R⁻¹(outside − (O + Dw/2))
    outside  = (O + Dw/2) + R(interior − (M + Di/2)) / s

plus the matching maps for vectors (no translation), yaws and block-display orientation.
**Every** conversion between the frames goes through `Rotation`/`JarFrame`. No call site
rotates by hand.

Unit tests (property style over all four `q` and non-square, non-convex assemblies, e.g. an L
shape and a 3×1×2): `R⁴ = id`, `R·R⁻¹ = id`, an assembly rotated four times is itself, rotating
an assembly keeps `contains`/cell count, a valid portal (face + cell, neighbour across the face
outside the assembly) stays valid, `to_interior(to_outside(p)) = p` exactly for grid points,
`q = 0` reproduces today's numbers bit for bit.

### 1.4 Frame-explicit accessors (this is how the audit is enforced)
`JarRecord` today exposes `assembly()`, `parts()`, `door()`, `door_x/y/z()`, `width()`,
`height()`, `depth()`, `door_block()`, `outside_origin()`, `outside_center()`,
`default_portal_cell`, … and every user assumes both frames are the same. Replace the ambiguous
ones by explicit pairs (`interior_assembly()` / `outside_assembly()`, `interior_door()` /
`outside_door()` …, names at your discretion, cached where it matters) and **leave no
unprefixed geometry accessor behind**, so the compiler lists every call site and each one is a
conscious choice. Same for `DoorInfo`, `InteriorDoor`, `CellGeo` constructors and the preview
`Layout`/params structs that carry an origin, a size or an assembly: each field says which frame
it is in. Append to this plan a table "call site → frame chosen → why" (one line per file is
enough where a file is uniform).

`record.x/y/z` stay the minimum corner of the **outside** footprint.

## 2. Behaviour

### 2.1 "The side that faces the player"
`Face::from_yaw(player yaw).opposite()` in the outside frame — the rule `place.rs` step 10
already uses. Pitch is ignored (looking straight down still has a yaw). The same rule is used on
break and on place.

### 2.2 Break
A player breaking a jar (pick up, any game mode) sets `front = R⁻¹(facing face)`.
`rotation` is kept.

### 2.3 Place
| Jar | Result |
|---|---|
| Known, carried, `front = Some(f)` | `rotation = Rotation::between(f, facing face)` |
| Known, carried, `front = None` (old data) | `rotation` unchanged (0 for old data) |
| Blank item, unknown id, creative copy of a placed jar (new record) | `rotation = 0`, `front = Some(door face)`; the portal faces the placer as today |
| `jar.rotate-on-place = false` | `rotation` unchanged; `front` is still recorded on break |

The footprint test, the "not enough space" message and the placement origin use the **outside**
assembly of the new rotation (a 3×1×1 jar can become 1×1×3). The placed block stays the minimal
`(y, z, x)` cell of the outside assembly. The rotation is decided before the footprint test and
only stored when the placement succeeds; a cancelled placement leaves the record untouched.

### 2.4 Pick-ups without a breaking player
Recall (`/jar back`), deferred or administrative pick-ups, anything that takes a placed jar away
without a player break: `front` and `rotation` unchanged. Placing afterwards turns the previous
front to the placer.

### 2.5 Portal
The portal wall is stored in the interior frame and never changes because of a rotation. Outside
it is on `R(door)`, at the rotated cell. Affected: right-click to enter, the exit position and
exit yaw, installing a portal side on a clicked outside face (convert to the interior frame
before storing), removing it, the doorway collision test, the portal surface of the miniature,
`on_portal_side`, `/jar list` (prints the outside face for a placed jar).

### 2.6 Through the portal
Players, items, mobs, container/hopper transfers: positions go through `JarFrame`, **velocities
and yaws are rotated** (in: `R⁻¹`, out: `R`). Checks that are purely on one side stay in that
side's frame (interior door window in the interior frame, exterior window in the outside frame).
Right-click enter/exit keep computing their target from the door of the side they arrive on.
Respawn points, safe arrival (spiral) and session return locations need no change (each lives in
one frame) — verify and say so in the table.

### 2.7 Combine and detach
- **Attach.** The held jar takes the placed jar's rotation; its contents are never rotated. The
  planner keeps working in the outside frame with outside assemblies; its result (combined
  assembly, part offsets, portal) is converted to the interior frame with `R⁻¹` before the record
  and the compose parts are built. The new record has the target's `rotation` and `front`; the
  held jar's remembered front is dropped. Pure conversion function in `wiaj-core` with tests for
  all four `q`, attach on each of the six faces, target portal kept / source portal adopted /
  not adopted.
- **Detach.** The remaining jar keeps `rotation` and `front`. The detached part gets the same
  `rotation` and `front = R⁻¹(face facing the detaching player)`. Compose offsets in the interior
  frame.

### 2.8 Previews
- **Miniature (outside looking in).** The whole miniature turns by `R` around the centre of the
  footprint: block displays get `translation = centre + R(p − c)` and left rotation = quaternion
  of `R` (never rotate block states — the display is rotated instead, so stairs, signs and pairs
  need no state table). Fluid quads, content text/item displays and the portal surface compose
  their own rotation with `R`. The glass-side epsilon of plan 17 stays on the faces that touch
  the glass **after** rotation. If displays carry a culling width/height, it must still cover the
  rotated shape. Brightness and the miniature flood fill are interior-frame data and do not
  change.
- **Outside seen from inside.** Sampling of the outside world (offsets around the jar, radius,
  caps, outside light, pairs, fluids, contents) stays in the outside frame with the outside
  assembly; the emission into the interior world goes through `JarFrame` and every display gets
  the quaternion of `R⁻¹` composed with its own. The wall/"surface" logic that decides which
  interior wall shows which outside direction must use the rotated relation. The outside cache
  must never show samples of another rotation: either it stores outside-frame data only (then it
  survives a re-placement at the same spot with another rotation) or its key includes `q`. Test
  both a rotation change at the same position and a restart in between.
- **Mirrors and virtual entities** (players, mobs, items shown across the boundary, both
  directions): position through `JarFrame`, yaw/head yaw rotated, velocity rotated.
  `mirror_look` too.
- **Occupants while the jar is re-placed with another rotation:** they do not move; their outside
  view, mirrors and the miniature are rebuilt (the place path already invalidates and refreshes;
  make sure nothing keeps geometry of the old rotation — interior preview state compares
  `outside_origin` and assembly today and must compare `q` too).
- **Carried jar:** `rotation` is the one of the last placement; the view through the carrier uses
  it unchanged. No special case.

### 2.9 Everything else that knows where a jar is outside
Glass footprint (place, clear, restore), protection listener, `IntegrityJar`, pending/deferred
operations, `is_at`, part lookup from a clicked block, exterior scan boxes and chunks, recall,
carrier/drop logic, spectator, topology, voice routes, the DH integration: outside assembly and
`JarFrame`. Voice and DH cannot be bot-tested (their plugins are API v0.1 and do not load on
Pumpkin 0.3.0): cover their maths by unit tests and state this in the report.

### 2.10 Known limits (document, do not work around)
- The sky inside a jar is the client's own: sun, moon and stars are **not** turned with the jar.
  Inside a jar turned by a quarter, the outside view is turned but the sun still rises in the
  interior world's east.
- Quarter turns only; no free angle, no tipping the jar on its side.

## 3. Edge-case matrix (each row needs a test: U = unit, S = selftest, B = bot scenario)

| # | Case | Expected | Test |
|---|---|---|---|
| 1 | New jar placed facing each of N/E/S/W | `q = 0`, portal faces placer (as 1.3.0) | U, B |
| 2 | Broken from side X, placed looking in any direction | old side X faces placer; all 16 combinations | U (all), B (≥ 4) |
| 3 | Broken and placed looking straight down/up | yaw rule applies, no panic | U |
| 4 | 1.3.0 record, carried, placed | `q = 0`, no change in behaviour | U, S |
| 5 | 1.3.0 record, placed, server upgraded, never touched | previews identical to 1.3.0 | S |
| 6 | Non-square jar (3×1×1) rotated a quarter | footprint 1×1×3, glass exactly there, fits/doesn't fit by the rotated shape | U, B |
| 7 | L-shaped jar, all four `q` | footprint, part lookup, portal cell correct | U |
| 8 | Portal after rotation | enter by right-click on the outside face `R(door)`; exit in front of it; other faces do nothing | B |
| 9 | Install / remove portal side on a rotated jar | stored in interior frame; appears on the clicked outside face | U, B |
| 10 | Walk / throw an item through the portal of a rotated jar, both directions | arrives in front of the other side's door, velocity turned | U, B (item) |
| 11 | Attach to a rotated jar (each `q`) | interior of both preserved, combined shape right | U, B (one `q ≠ 0`) |
| 12 | Detach from a rotated combined jar | both jars intact, detached front = breaker side | U, B |
| 13 | Recall then place | previous front faces placer | U |
| 14 | Occupant inside during break + re-place with other `q` | stays put, outside view rebuilt, no stale geometry | S or B |
| 15 | Outside cache across a rotation change, with and without restart | never the old orientation | U, S |
| 16 | Miniature block display maths for each `q` | cube corners coincide exactly with the neighbours' (no gap), inside the glass | U |
| 17 | Fluid quads / sign text / item contents for each `q` | composed rotation correct (compare to rotating the `q = 0` result) | U |
| 18 | Mirror yaw and position both directions, each `q` | as `JarFrame` | U |
| 19 | `jar.rotate-on-place = false` | rotation never changes | U, B |
| 20 | Placement cancelled (no space) after a rotation was computed | record unchanged | U or B |
| 21 | Jar broken by player A, placed by player B | front faces B | U |
| 22 | `q = 0` everywhere | byte-identical preview output to before this plan (existing tests untouched and green) | existing suite |

## 4. Config, commands, docs
- `jar.rotate-on-place` (default `true`, live). Documented in the config template, README table.
- `/jar list` shows the outside portal face; add the rotation where useful for testing (a debug
  or selftest hook is fine; the bot needs a way to read `q` and `front`).
- README quick start ("Its portal is the side that faces you" → the new rule in one or two
  sentences), "What you see" (the sky limit), CHANGELOG 1.4.0 *Added*, PARITY (deviation from
  Java), `docs/BOT_TESTING.md` for the new scenarios.

## 5. Phases (commit after each, all tests green at each commit)
1. `rotation` module, record fields, persistence and migration, frame-explicit accessors; every
   call site compiles and behaves as before with `q = 0`.
2. Break/place, footprint, protection, integrity, pending ops, portal (enter, exit, install,
   remove), transfers.
3. Miniature: blocks, fluids, contents, portal surface, mirrors of occupants, virtual entities.
4. Outside seen from inside, mirrors of outside players, outside cache.
5. Combine, detach, recall, spectator, voice, DH.
6. Config key, selftests, bot scenarios, docs, call-site table appended here.

## 6. What only a real client can show (report as not verified)
Shading of rotated block displays, whether rotated chests/signs/heads/banners look right,
fluid quad sorting after rotation, and any flicker at the glass.

## 7. Call sites: frame chosen and why (implementation record)

`JarRecord` has no unprefixed geometry accessor any more: `interior_assembly()` /
`outside_assembly()` (cached), `interior_parts()`, `interior_door_face()` / `outside_door_face()`,
`interior_door_x/y/z()`, `interior_door_cell()` / `outside_door_cell()`, `outside_door_block()`,
`interior_size_*`; `width/height/depth`, `door()`, `parts()`, `assembly()` and `door_block()` are
gone. `record.x/y/z` (= `outside_origin()`) is the minimum corner of the outside footprint;
`outside_center()` uses the outside assembly. `DoorInfo::interior(rec)` / `DoorInfo::outside(rec)`
replace `DoorInfo::from_record`.

| Call site | Frame | Why |
|---|---|---|
| `wiaj-core/rotation.rs` | both | `Rotation`, `JarFrame`: the only place that converts; q = 0 fast path = the 1.3.0 formulas |
| `wiaj-core/record.rs` `is_at`, `outside_center`, `outside_door_block`, `moved_to(.., rotation)` | outside | where the jar stands; `moved_to` keeps `front`, stores the new rotation |
| `wiaj-core/repo.rs` footprint index, `placed_near_any_world`, `portal_chunk_range`, persistence | outside (indexes) / interior (stored fields) | indexes answer "which jar is at this block"; stored geometry is interior, `rotation` + `front` beside it |
| `wiaj-core/interior_geo.rs` `CellGeo`, `entry_location`, `DoorInfo::interior` | interior | the cell, the room and the inner door never turn |
| `wiaj-core/interior_geo.rs` `exit_location`, `real_world_anchor_placed`, `DoorInfo::outside` | outside | the exit stands in front of the turned door; the anchor is the outside top centre. The exit **yaw** stays the Java constant 0 (not turned: Java's value, not derived from the door) |
| `wiaj-core/planner.rs` `attachment_candidates`, `combined_portal` | outside | §2.7: planning with outside assemblies; the source is turned by the target's rotation (`turned_source_assembly`) |
| `wiaj-core/planner.rs` `interior_attachment` | outside → interior | converts the plan with R⁻¹; refuses if an offset is not a pure translation (it always is for quarter turns, tested) |
| `wiaj-core/planner.rs` `detach`, `outside_block_of_cell`, `interior_cell_at`, `outside_min_of_cells` | interior (plan) / outside (blocks) | detach plans the parts inside; blocks and origins of the parts come from the turned cells |
| `wiaj-core/pending_ops.rs` | interior | compose cells are interior cells; journal version 2 when a record is turned |
| `wiaj-core/list_format.rs` | outside (placed) / interior (carried) | `/jar list` shows what a player sees; a carried jar has no outside |
| `wiaj-core/interaction.rs` `placement_rotation`, `broken_front` | outside facing → interior front | §2.2, §2.3 |
| `wiaj-core/preview/transform.rs` `MiniatureTurn` | interior → outside | the miniature is sampled from the interior snapshot and turned about the footprint centre |
| `wiaj-core/preview/interior.rs` `OutsideTurn`, `wiaj-core/preview/scene.rs` `items`, `surface_light` | outside → interior | the outside is sampled in the outside frame and drawn inside through R⁻¹; surface keys are interior cells (their light is looked up at the turned cell), floor keys outside cells |
| `wiaj-core/preview/wire.rs` | – | `LEFT_ROTATION` written only when not identity: q = 0 bytes unchanged |
| `wiaj-core/preview/outside_cache.rs` (key via `occlusion_key`) | outside | stores outside-frame samples keyed by the outside assembly: a re-placement with the same turned shape keeps a still-correct cache, another shape changes the key (selftest `rotation_outside_cache`) |
| `wiaj-core/voice_routes.rs`, `src/voice.rs` | outside (anchors only) | routes use the holder anchor (`real_world_anchor_placed`, outside assembly) and gains, no orientation: nothing to turn. Covered by the existing unit tests; voice cannot be bot-tested (§2.9) |
| `wiaj-core/dh_wire.rs`, `src/dh.rs` | – | only a per-world LOD policy, no jar geometry: rotation-independent |
| `src/listener/place.rs` | outside (footprint, origin, message) / interior (item assembly, record) | §2.3; rotation decided before the footprint (`placement_rotation_for`), stored only on success |
| `src/listener/break_.rs` | outside (glass, detach check by clicked block) / interior (item) | `front = R⁻¹(facing)` only for a breaking player |
| `src/listener/protect.rs`, `IntegrityJar`, `src/recall.rs`, `src/back.rs`, `src/commands/admin.rs` | outside | glass footprint / sizes as they stand; recall keeps `front`, `rotation` (§2.4) |
| `src/listener/interact.rs` portal click, install, remove | outside (validation, click) → interior (stored) | §2.5 |
| `src/listener/attach.rs` | outside (click, planning) → interior (record, compose) | §2.7 via `interior_attachment` |
| `src/listener/detach.rs` | outside (click, glass) / interior (plan, item) | detached part keeps `rotation`, `front = R⁻¹(facing)` |
| `src/interior/service.rs` enter / exit / clogged | interior entry, outside exit; entry yaw turned with R⁻¹ | §2.5 |
| `src/interior/arrival.rs` | one frame each | the safe-arrival search runs in the frame of the destination (outside cache = outside frame); no conversion needed |
| `src/transfer/items.rs`, `mobs.rs`, `players.rs` | interior window inside, `exterior_door_of` outside; velocity and yaw R⁻¹ in, R out | §2.6 |
| `src/transfer/containers.rs` | interior | the hopper touches the inner door |
| `src/preview/exterior.rs`, `contents.rs` | interior samples → `MiniatureTurn`; portal surface and viewer box outside | §2.8 |
| `src/preview/interior.rs`, `outside.rs` | outside sampling / interior emission (`OutsideTurn`) | §2.8; `matches` compares the rotation, so an occupant's scene is rebuilt after a turn |
| `src/preview/mirrors.rs` `map_pose` | `JarFrame` both ways, yaw turned | §2.8; at q = 0 bit-identical to `occupant_marker_pos` / `outside_marker_pos` (selftest `rotation_legacy`) |
| `src/preview/virtual_.rs` `center`, `src/preview/interior.rs` `box_center` | display frame | half extents turned with the display's left rotation (distance sorting only) |
| `src/listener/mirror_look.rs` | – | only marks players for the mirror tick; no geometry |
| `src/spectator.rs` entry and restore | interior; the outside yaw turned with R⁻¹ | the watcher looks the same way it looked outside |
| `src/carrier.rs`, `src/topology.rs`, `src/combine.rs` | outside (anchors) / interior (cells) | anchors are where the jar stands; relocation works on interior cells |
| `src/selftest*.rs` | as the code they test | `transfer_geometry` loops over all four q |
| Respawn points, session return locations | one frame each | each lives in one world; nothing crosses the boundary |
