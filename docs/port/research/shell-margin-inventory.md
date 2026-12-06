# Shell "margin" model: inventory, migration and plan

Status: research only (2026-12-06, branch `pumpkin-port` at `26ba11f`). Nothing here is implemented.
All `file:line` refer to that commit. "Core" = `crates/wiaj-core/src/`, "plugin" = `src/`.

## 0. Terms and the two models

Let a jar have scale `S`, cell origin `M = geo.min` (`CellLayout::cell`, `layout.rs:81-93`) and
assembly cells `c`. The **cell box** of `c` is `B(c) = [M + c*S, M + (c+1)*S)` per axis.

| | Padding (today, Java) | Margin (wanted) |
|---|---|---|
| Room (open volume) | `B(c)` minus local layers `0` / `S-1` on every face without a neighbour cell (`boundary.rs:21-36`) | the whole union of `B(c)` |
| Shell | inside the box: local `0` / `S-1` of exposed faces, full slab incl. edges | outside the union: local `-1` / `S` of exposed faces |
| Single-cell room | `(S-2)^3` (default S=8: 6^3) | `S^3` (8^3) |
| Floor surface / feet | local `y = 1` (`interior_geo.rs:262,273` `+1.1`) | local `y = 0` (`+0.1`) |
| Box `contains()` | room + shell | exactly the room |

Key simplification: **`CellGeo::contains`, `contains_block`, `block_bounds`, `chunk_range`
(`interior_geo.rs:91-223`) keep their exact code**; only their meaning changes from "room + shell"
to "room". Everything that needs the shell must use a new "shell bounds" (= box bounds grown by 1).

### 0.1 Shell definition decided here (edges, corners, concave joints)

**Margin shell = every block position `p` that is not in any cell box and has at least one of its 6
face neighbours inside a cell box.** Equivalently: for every cell `c` and face `f` with
`c+f ∉ assembly`, the S×S slab at local `-1`/`S` along `f`, spanning `[0,S)` on the two other axes.

* **Edges and corners are NOT part of the shell** (positions outside in 2 or 3 axes, e.g. local
  `(-1,-1,z)`). Reason: such a position lies in the box of the diagonal cell `c+f1+f2`, which may
  belong to the assembly (assemblies may touch diagonally; `planner.rs` test
  `quirk_assembly_and_detach_allow_disconnected_parts` `:521`, `boundary.rs:116-128`). With face-only
  slabs a shell position provably never lies inside a cell of the same assembly (the slab of `(c,f)`
  lies in `B(c+f)` and is emitted only when `c+f ∉ assembly`). Containment is unaffected: an edge
  position touches the room only along a line; entities (AABB), fluids (face flow), pistons (face
  push) and the drop helper (`drop.rs:307-330`, face neighbours only) cannot reach it.
* **Concave joints** (L-shapes, stepped assemblies): slabs of two cells meet or overlap on a line of
  `S` blocks lying in the box of the missing cell (example: cells `(0,0,0)`,`(1,0,0)`,`(1,1,0)`:
  `(0,0,0)`'s top slab `y=S, x∈[0,S)` and `(1,1,0)`'s west slab `x=S-1, y∈[S,2S)` share `(S-1,S)`).
  Both write barrier: overlap is harmless; `shell_fills` must either dedupe or accept bounded overlap
  (its property test already tolerates overlap: `shell.rs:324` "bounded_overlap").
* **"Outside" of one cell inside another cell**: impossible by construction (see above). A slab
  position can coincide with another slab of the same jar (joint) but never with a room block.
* O(1) membership test: `is_margin_shell(p) = !contains_block(p) && any(contains_block(p±e_i))` (7
  O(1) lookups, no allocation) — replaces `InteriorBoundary::is_barrier` everywhere.

## 1. Inventory of padding assumptions

Format: **what** — exact assumption — margin target.

### 1.1 Core geometry

| Location | What / assumption | Margin |
|---|---|---|
| `boundary.rs:21-36` `InteriorBoundary::is_barrier` | barrier iff local `0` / `S-1` on an exposed face (box-internal) | keep only as `legacy::is_padding_shell` for migration/stripping; new `is_margin_shell` (§0.1) takes `(geo, world pos)` since the position is outside every cell |
| `interior_geo.rs:140-172` `is_boundary_block` | rejects `rel<0` (`:147`), requires `assembly.contains` (`:158`), then `is_barrier` | `!contains_block(p) && neighbour contains`; must accept `rel = -1` (do not reject negative) |
| `interior_geo.rs:91-133` `contains`/`contains_block` | box = room+shell | unchanged code, box = room |
| `interior_geo.rs:195-214` `block_bounds`, `:220-223` `chunk_range` | bounds of the boxes (shell included today) | unchanged for content; add `shell_bounds()` = `min-1 .. max+1` and `shell_chunk_range()` for everything that writes/reads/protects the shell |
| `interior_geo.rs:179-191` `contains_assembly_bounds` | AABB of boxes | unchanged |
| `interior_geo.rs:236-284` `entry_location` | y = `cell_min_y + 1.1` (`:262`, `:273`) = 0.1 above floor at local 1; door branch `margin = 2.0` (`:275`), entry `2.5` from the cell edge = 1.5 clear of the inner wall face at local 1 (Java comment: spec02 `:868` "1.5 blocks clear of the barrier, 0.1 above the top of the barrier floor") | y `+0.1`; door offset `1.5` from the cell edge (keeps "1.5 clear of the wall", keeps every bot offset relative to the entry point valid, §5) |
| `interior_geo.rs:326-355` `is_exit_wall` | requires `contains_block` (`:330`); wall = local `0` / `S-1` of the door cell (`:341-351`) | wall = slab at local `-1` (N/W) / `S` (S/E), lateral and vertical `[0,S)` of the door cell; must NOT require `contains_block` |
| `interior_geo.rs:293-320` `exit_location`, `real_world_anchor_placed` | outside world | unchanged |
| `shell.rs:28-189` `shell_fills` | slabs at `y0`/`y1`/`x0`/`x1`/`z0`/`z1` = cell box faces (`:90-185`), trimming of edges so the box-internal slabs do not overlap (`:117-158`); bbox reject on `block_bounds` (`:47-56`); "pairwise-disjoint" doc (`:21-25`) | per exposed face one slab at `x0-1` / `x1+1` etc., lateral `[x0..x1]`, no trimming; bbox reject on `shell_bounds`; doc: overlap only at concave joints |
| `layout.rs:81-93` `CellLayout::cell`, `:110-128` `index_at` | position → cell via its pitch square `[min, min+pitch)` | a shell block at `min-1` (x or z) lies in the **previous** pitch square (or `x<0` → `None` for cell column 0). Add `cells_near(x, z, pitch)` = `{index_at(x,z), index_at(x+1,z), index_at(x,z+1)}` (deduped). Correct iff `gap ≥ 2` (§3) |
| `materialize.rs:70-101` `is_shell_block` | duplicate of padding shell test; rejects `rel<0` | `is_margin_shell` |
| `materialize.rs:108-122` `chunk_touches`, `:125-137` `touching_chunks` | columns holding a cell box | must also count columns holding only shell (`min-1` is always a new column when the cell origin is chunk-aligned, see §3; `min+W*S` is a new column when `W*S % 16 == 0`, e.g. S=8,W=2). Separate "content chunks" (scanner) from "shell chunks" (materialize) |
| `materialize.rs:155-182` `MaterialMap::for_geo` / `fits` | range = `chunk_range()` | range = `shell_chunk_range()`; old WJM1 maps no longer `fit` (§2) |
| `materialize.rs:311-358` `shell_sample` | samples `shell_fills` | unchanged code, new fills |
| `materialize.rs:395-480` `ChunkJob` | shell (always) then content (if air) | add a `Clear` write kind for migration (§2.3); order shell → clear → content |
| `materialize.rs:489-556` `content_blocks` | skips `is_shell_block` (`:548`) | skip nothing inside the box; additionally never emit `minecraft:barrier` coming from an unstripped WJS1 snapshot (defensive) |
| `snapshot.rs:1003-1130` `build_cell_copy_plan` | copy box per cell excludes source **or** target barrier layers (`bx_lo = 1` / `s-2`, `:1097-1102`), `debug_assert`s on `is_barrier` (`:1116-1131`) | copy the full `[0,S)^3` of every cell (`lo=0`, `hi=S-1`); delete the asserts. Combining/detaching no longer loses the blocks on former wall layers |
| `snapshot.rs:1192` block-wise fallback, `:1276-1282` `compose` doc | "clipped to the non-barrier interior box", "excluding blocks on either shell" | full box |
| `snapshot.rs:45-57` `local_to_section` | rejects negative local coords | fine: the shell is never stored in a snapshot |
| `snapshot.rs:888-940` `section_keys_in_bounds` / `section_keys_for_geo` | sections over `block_bounds` | unchanged (snapshot region = room) |
| `snapshot_codec.rs:15,175` | `WJS1` = magic + scale varint, **no version field**; stores whatever the scanner read, **including the barrier states at the padding shell** (scanner reads every `contains_block` position, `scanner.rs:690-701`) | new magic `WJS2` = "margin snapshot"; decoding a `WJS1` file strips barrier states at padding-shell positions (§2.2) |
| `item_codec.rs:23-60` | items store id, width/depth, scale, parts, epoch — no snapshot, no positions | unchanged |
| `portal_geometry.rs:45-108` `touching_interior_face` | `depth_local = 1` or `S-2` (`:64-68`) = first room layer behind the wall; filters `is_barrier` (`:94-98`) so floor/ceiling/side walls are excluded; `scale <= 2` → empty (`:59`) | `depth_local = 0` / `S-1`; no filter (all `S×S` positions of each outer cell face in the door plane are room); scale guard `<1` |
| `transfer.rs:186-200` `InteriorDoor::tile_min` | door tile = cell box min | unchanged |
| `transfer.rs:203-216` `overlaps_interior_opening` | lateral and vertical `[min+1, min+S-1]` | `[min, min+S]` |
| `transfer.rs:221-240` `within_interior_window` | door plane `min+1` (W/N) / `min+S-1` (E/S) | `min` / `min+S` |
| `transfer.rs:263-283` `inside_destination` | arrival `tile+1+offset` / `tile+S-1-offset`; height `tile_y + 1.05` / `+1.4` (`:36-39`) = 0.05 / 0.4 above the floor at local 1 | `tile+offset` / `tile+S-offset`; heights `+0.05` / `+0.4` (introduce `FLOOR_SURFACE` constant instead of baking `+1` into the height constants) |
| `transfer.rs:308-331` `interior_door_bounds` | thin box at `min+1` / `min+S-1`, extent `[min+1, min+S-1]` | at `min` / `min+S`, extent `[min, min+S]` |
| `transfer.rs:794-806` test helper `inner_point` | same `+1` arithmetic | same change |
| `doorway.rs` | outside-world collision boxes only | unchanged |
| `relocate.rs:35-75` | `new = old_local + offset*S + new_min` — model-agnostic | unchanged |
| `planner.rs:186-190` | `width*S ≤ maximum_interior_size`, `height*S ≤ maximum_interior_height` | height limit must leave one block for the ceiling shell: `height*S ≤ world_max - base_y - 1`; width/depth fine if `gap ≥ 2` (§3) |
| `config.rs:651-664` `maximum_interior_size` / `maximum_interior_height` | `stride`, `world_max - base_y` | `maximum_interior_height = world_max - base_y - 1`; size: `stride` if `gap ≥ 2` else `stride - (2 - gap)` |
| `config.rs:831-838` | `base-y`, `cell-gap`, `allocation-stride` parsed without range checks | validate `cell-gap ≥ 2`, `base-y ≥ world_min + 1` (warn + clamp) |
| `config.rs:51`, `CHANGELOG.md:50`, `README.md:146`, `docs/TESTING.md:162,339,358`, `tools/wiaj-bot/scenarios/jar_scale8.scn:1` | "6 x 6 x 6 room", "(scale-2)^3", "barrier floor", "inner wall … barrier wall behind your" | "8 x 8 x 8 room", shell outside |
| `occlusion.rs:31-60` `eye_points` | eyes at `0.5/S` inside the assembly AABB (inside the padding barrier layer today) | unchanged (now inside the room: more correct) |
| `containment.rs`, `voice_routes.rs`, `voice_wire.rs`, `dh_wire.rs`, `spectator_logic.rs:36-50`, `sessions.rs`, `deferred.rs`, `mob_blob.rs`, `pending_ops.rs` | no shell geometry (relative-to-`cell_min` or absolute positions; DH caps the whole world) | unchanged |
| `legacy.rs` | **not** a Paper-data importer: it splits legacy `§` text (`legacy.rs:1-5`); there is no Paper import anywhere (`grep jars.yml/PublicBukkitValues` → none) | nothing to do |

### 1.2 Core preview

| Location | Assumption | Margin |
|---|---|---|
| `preview/interior.rs:145-148` `FLOOR_LAYER = 1` | walking surface one block above the cell floor plane | `0` (delete the constant or set it to 0) |
| `preview/interior.rs:158-166` `interior_block_transform` | `t(1) + FLOOR_LAYER` (outside blocks raised by 1 interior block) | no lift: outside block `d` occupies exactly `cell_min + d*S .. +S`; the ground under the jar (`dy=-1`) tops out at the room floor |
| `preview/interior.rs:173-186` `floor_transform` | `(cellY-1)*S + 1 - FLOOR_BLOCK_DROP` | `(cellY-1)*S - FLOOR_BLOCK_DROP` |
| `preview/interior.rs:287-400` `inner_faces` | each cell cut into 3×3×3 boxes at `1` and `S-1` (`bound`, `:310-318`); barrier boxes from local layers (`is_barrier`, `:320-325`); special handling of joint "short faces" | one `S×S` rectangle per exposed cell face at plane `c*S` / `(c+1)*S`, `a,b = [c*S,(c+1)*S)`; no short faces at concave joints (the two rectangles meet on the joint edge); `s < 3` guard (`:299`) obsolete |
| `preview/interior.rs:416-445` `face_transform` | display lies on the inner face, pushed `outward` into the barrier | unchanged (plane values change via `inner_faces`) |
| `preview/interior.rs:449-458` `occupant_marker_pos` | inverse of `/S`; feet at local 1 map to `origin + 1/S` (raised) | unchanged formula; feet now map to the glass bottom exactly |
| `preview/interior.rs:462-469` `outside_marker_pos` | `+1.0` on y ("feet on top of the one-block floor layer") | drop the `+1.0` |
| `preview/interior.rs:137-143` `interior_center`, `:130` `half_size` | centre of the box | unchanged |
| `preview/sample.rs:31-46` `Range::of` | exterior miniature skips `x=0`, `z=0`, `x=size-1`, `z=size-1`, `y=size-1` of the **whole** box (padding walls/ceiling) | `[c*S, (c+1)*S)` on all axes, no skip |
| `preview/transform.rs:11-13,43-55` `EXTERIOR_EPSILON`, `exterior_block_transform` | miniature content started at `1/S` from the glass faces | formula unchanged; content now touches the glass faces (the 0.0005 shrink already exists for "the glass" z-fighting) |
| `preview/scene.rs:89-130,153-185` | builds surfaces from `inner_faces`, floor/outside transforms | unchanged code; test `:327-330` assumes the portal on `z = S-1` |
| `preview/outside_cache.rs` | outside-world block cache keyed by origin/radius/scale/assembly | unchanged (format and meaning) |

### 1.3 Plugin

| Location | Assumption | Margin |
|---|---|---|
| `interior/generator.rs:186-208` | chunk → cells via `index_at` of the 4 chunk corners | a chunk west/north of a cell's pitch square (holding only its `-1` slab) maps to the previous square / `None` → **shell never generated**. Use `cells_near` on `{min, max, max+1}` per axis (≤ 9 O(1) lookups) |
| `interior/generator.rs:233-279` | `shell_fills` + `content::generate` per matching geo; marks the chunk materialized | same, with margin fills; mark in the new map (§2.3) |
| `interior/content.rs:416-433` `generate` | `index_at(geo.min)` to find the snapshot cell (fine) | unchanged |
| `interior/content.rs:560-563,629`, `:645-680` `cell_non_barrier_world_box` | content written only off the padding shell (`+neg_x`, `s-1-pos_x` etc.) | write the full cell box (and never a `minecraft:barrier` read from an unstripped WJS1 snapshot) |
| `interior/scanner.rs:175-188` (block-change hook), `:373,567` (`section_keys_for_geo`), `:690` (`contains_block`) | scan region = box (stores the padding barriers in the snapshot today) | unchanged region (= room). Gate: never scan a chunk that is not yet migrated (`chunk_ready`) |
| `interior/materialize.rs:361-379` `chunk_ready`, `:399-414` `blocks_deferred`, `:417-421` `cell_fully_materialized` | readiness = WJM1 bit (or no jar block in the column) | readiness = WJM2 bit (margin materialized/migrated) |
| `interior/materialize.rs:441-458` `cells_of_chunk` | `index_at` of 4 corners | `cells_near` (as generator) |
| `interior/materialize.rs:474-510` `ensure_map` | loads `<cell>.wjm`, `fits` vs `chunk_range`; todo = `touching_chunks` | load/create WJM2 over `shell_chunk_range`; derive per-chunk job kind from the old WJM1 (§2.3) |
| `interior/materialize.rs:869-900` `heal_boxes` | re-sends blocks of `[cell box]` to a frozen player | include the shell slabs (`-1`/`S`): the floor the player stands on is now outside the box (the "fell through blocks the client did not have" case of the void rescue) |
| `interior/materialize.rs:1051-1070` `discover` | windows clamped to `x,z ≥ 0` (`:1058-1059`) | shell of cell column 0 is at `x=-1`/`z=-1`: do not clamp to 0 (clamp to `-1`), use `cells_near` |
| `interior/materialize.rs:1288-1352` `start_next`, `inspect_fully_shelled` | legacy (pre-`tracked_from`) chunks inspected by sampling the expected **padding** shell | sample the padding shell to classify "padding-materialized" (→ migrate job), the margin shell to classify "margin-materialized" (→ mark only) |
| `interior/materialize.rs:1386-1490` `run_writes`, `verify_shell` | shell writes via chunk handle (barrier, no neighbour update) | add clear writes with `no_physics`/`cheap_flags` (`:1230`) |
| `listener/mod.rs:61-87` `boundary_jar_at`, `exit_wall_jar_at` | `index_at(pos)` then `is_boundary_block` / `is_exit_wall` | `cells_near(pos)`; without it **the west/north shell and every N/W exit wall are unprotected / unclickable** |
| `listener/break_.rs:54-101` | boundary protection via `boundary_jar_at` (creative break of a barrier) | follows `boundary_jar_at` |
| `listener/interact.rs:93,180-202` | exit by right-click on the exit wall | follows `exit_wall_jar_at`; the ray trace from inside hits the barrier at local `S`/`-1` |
| `listener/protect.rs` | piston/explosion guards for jar glass only; barrier is immovable and blast-proof by itself | unchanged |
| `listener/isolation.rs:339-352` `respawn_target` | bed point must be `geo.contains`; else `entry_location` | unchanged (entry changes via core) |
| `listener/attach.rs:116-121` | `maximum_interior_height = world_max_y - base_y` | `- 1` (§3) |
| `interior/service.rs:97`, `:927`, `:1141` | `entry_location` | via core |
| `interior/service.rs:1116-1145` `void_rescue_target` | "below the floor" = `pos.y < geo.min[1]` (`:1131`) | still correct (feet below `min` means below the room; a player inside the floor slab `[min-1,min)` is impossible); doc comment "the shell cannot be left downwards" holds |
| `interior/service.rs:1089-1105` `jar_id_at_block`, `:1147-1172` `resolve_jar_at_position`, `:376-440` stray detection | `index_at` + `contains` = room | unchanged (room positions are always in their own pitch square) |
| `combine.rs:421,462` `is_relocating_position` | `index_at` of the player position | unchanged |
| `entities.rs:32-110` relocate mobs | `contains`/`block_bounds` of the old cell | unchanged |
| `transfer/containers.rs:150-175` | hoppers touching the inside of the portal via `touching_interior_face` | via core (layer `S-1` / `0`) |
| `transfer/players.rs:206,345-351`, `transfer/items.rs:153-217,919,1203`, `transfer/mobs.rs:743-811,941` | all door math through core `transfer.rs` | via core |
| `preview/interior.rs:209,263-280` | scene from `inner_faces` + transforms | via core |
| `preview/mirrors.rs:445-490` | `Dir::Out` `occupant_marker_pos`, `Dir::In` `outside_marker_pos` | via core (drop the `+1`) |
| `preview/mirrors.rs:645-656` | entity query region = box | unchanged (box = room) |
| `spectator.rs:351,509-510,624-629,875,1209` | relative-to-`cell_min` storage, `contains_assembly_bounds`, `entry_location` | unchanged / via core |
| `topology.rs:72-78` `zone_info` | voice `ceiling_y = max+1` = top of the padding ceiling barrier | now = underside of the ceiling shell (same number, 1 block lower relative to the shell); harmless |
| `drop.rs:307-330` `pick_block` | 6 face neighbours that are air | never reaches an edge gap; never a shell block (barrier ≠ air) |
| `voice.rs`, `dh.rs`, `recall.rs`, `carrier.rs`, `back.rs` | no interior geometry | unchanged |

### 1.4 Selftests (`/jar selftest`)

| Selftest | Location | Padding assumption | Change |
|---|---|---|---|
| `shell_live` | `selftest_shell.rs:40-95` | compares live barriers with `is_shell_block` over `block_bounds` and `touching_chunks` | iterate `shell_bounds` / shell chunks |
| `content_live` | `selftest_shell.rs:~175` | content off the shell | full box |
| `shell_plan_single_cell` | `selftest.rs:1037-1083` | iterates `chunk_range()` | `shell_chunk_range()`; for cell 0 the range includes chunk `-1` |
| `index_at_matches_layout` | `selftest.rs:1009-1035` | inverse of the layout | add a `cells_near` check at `min-1` |
| `combine_records_flow` | `selftest.rs:1589-1592,1648-1656` | puts barriers on the joined faces and expects them gone ("no barrier remnant") | in a margin snapshot a barrier is ordinary content: rewrite (expect copied) or only for WJS1 sources (stripping) |
| `compose_job_runs` | `selftest.rs:~1320-1390` | positions `[2,2,2]`,`[10,5,10]` (inside either model) | likely unchanged; recheck expected samples |
| `walkthrough_idle` | `selftest_transfer.rs:334-341` | `y = min+2`, door point `z = min + 1.5` ("north wall at min+1") | `z = min + 0.5` |
| `check_transfer_geometry` | `selftest_transfer.rs:81-110` | invariants (destination inside, inside window) | unchanged, re-proves the new math |
| `mob_scan_idle` | `selftest_entities.rs:190` | `min+2` | fine |
| `hopper_live`, `drop_live` | run by `items_hopper.scn` | hopper at the door wall layer | via core |
| `materialize_map_file` | `selftest.rs:234` | WJM1 codec | WJM2 |
| `snapshot_file_roundtrip` | `selftest.rs:250` | WJS1 | WJS2 (+ a WJS1 strip case) |

## 2. Persisted data and migration

### 2.1 What encodes geometry

| Persisted thing | Content | Meaning change? |
|---|---|---|
| `jars.json` records (`repo.rs:1513-1580`) | cell index, scale, parts, outside x/y/z, door, `respawn` (absolute interior pos, `:1429-1500`), epoch | no (cell box is the same); respawn points stay valid (a bed on the old floor floats 1 block after M1) |
| `jars.json` `layout` (`repo.rs:82-110,222-243,319-325`) + `version` (`:20`, must equal 1, else the file is rejected for quarantine: `repo.rs:187-208`) | stride, gap, base_y; refused to change while jars exist (`storage.rs:343-360,410-420`) | no; do **not** bump `version` (an older plugin would quarantine the file) |
| `sessions.json` | absolute player position/yaw/pitch | no; players stored at feet `min+1` will fall 1 block after M1 |
| `spectators.json` (`spectator_codec.rs`, `spectator_logic.rs:36-50`) | positions relative to `cell_min` | no |
| `cells/<cell>.wjs` (WJS1) | full box incl. **barrier states at the padding shell** | yes: they are content in the margin model → strip |
| `cells/<cell>.wjm` (WJM1, `materialize.rs:247-305`) | bitmap over `chunk_range` = "padding shell + content written" | yes: range and meaning differ |
| `cells/tracked_from` (`src/interior/materialize.rs:59,247-277`) | first cell tracked from creation | no |
| `deferred.json` | absolute positions (spawn, set block, block-entity NBT, container insert) | no |
| `pending_ops.json` (`pending_ops.rs:3-13,353-455`) | old/new records + offsets; compose plans derived at runtime | no (derivations use the new compose) |
| outside cache | outside world blocks | no |
| jar item custom data (`item_codec.rs`) | id, size, scale, parts, epoch | no |
| interior world region files | padding shell barriers at local 0 / S-1 of every materialized chunk | yes → live migration |
| Paper/Java data | no importer exists (§1.1 `legacy.rs`) | n/a |

### 2.2 Snapshots (no live world needed; carried and unloaded jars covered)

* New magic `WJS2` (same body as WJS1). Writer always writes WJS2.
* Decoder on `WJS1`: for every cell `c` of the record's assembly (the cell index never changes
  shape: structural changes allocate a new cell, PARITY D1), set to air every position where
  `legacy::is_padding_shell(assembly, c, S, local)` **and** the state is `minecraft:barrier`;
  `mark_dirty` + `mark_immediate_save` (`content.rs:214`). Idempotent: the file stays WJS1 until the
  WJS2 write succeeds (atomic rename), and stripping twice is a no-op.
* Must happen inside `content::ensure_loaded` (`content.rs:46`) so that the generator
  (`content::generate`), the preview sampler, compose (`OwnedComposePart` clones) and the item lore
  all only ever see stripped data.
* Exception "top cap" (§3): a jar whose top touches the world height keeps its padding ceiling (do
  not strip the topmost layer of its topmost cells).
* WJS2 files are never stripped again: a barrier a creative player places at local 0 later is
  ordinary content.

### 2.3 Live interior world (must never touch unloaded chunks; budgeted per tick)

The existing materialization machinery (`src/interior/materialize.rs`, PARITY D1 note) already does
exactly what is needed: per-cell chunk bitmaps, writes only in loaded chunks near players, entry
freeze (`Guard`, `:29-31,608-640,724-866`), time-sliced jobs (`:1122-1186,1241-1500`). Extend it:

* **New map `<cell>.wjm2`** (magic `WJM2`, range = `shell_chunk_range`). Bit = "this column holds
  the margin shell, no padding barrier, and its content". The old `<cell>.wjm` is read once (never
  written again) to classify columns; delete it after the WJM2 map is complete.
* **Format marker for cells**: new file `cells/margin_from` (same pattern as `tracked_from`), written
  atomically at the first start of the margin version **before** anything else allocates a cell:
  value = `next_cell` from `jars.json` (0 on a fresh install). Cells `< margin_from` are
  "padding-born" and may contain padding barriers in the live world; cells `≥ margin_from` never do.
  (Alternative: a `"shell": "margin"` key in the `layout` object of `jars.json`; rejected as the
  primary marker because unknown keys are dropped on rewrite by an older plugin and it cannot express
  per-cell state. The per-file magics WJS2/WJM2 carry the per-cell/per-chunk progress, so the
  marker only restricts which cells may need clearing.)
* **Per chunk column of a padding-born cell without a WJM2 bit** pick the job:

| Old state of the column | Job (writes in order) |
|---|---|
| WJM1 bit set, or legacy inspect finds the padding shell (`inspect_fully_shelled` with padding sample) | **Migrate**: margin shell (barrier, always) → clear: at padding-shell positions in this column where the live block is `minecraft:barrier`, set air with no neighbour updates/physics (`cheap_flags`, `materialize.rs:1230`) → mark WJM2. No content writes (the live world is authoritative; the snapshot may be older). |
| no bit, inspect finds nothing (void, or never generated) | **Full**: margin shell → clear (as above, cheap, protects a crashed half-generated padding chunk) → content-if-air from the stripped snapshot → block-entity NBT via deferred → mark WJM2 |
| inspect finds the margin shell (generated by the new generator, mark lost in a crash) | mark only |

  Margin-born cells use today's logic unchanged (full job without clears).
* **Gating**: `chunk_ready` / `section_ready` / `blocks_deferred` use the WJM2 bit, so the scanner
  never reads an unmigrated column back into the snapshot (it would reintroduce the barriers) and
  deferred actions wait for it.
* **Never-visited jars**: nothing happens until a player comes near (D1). Their snapshot is already
  stripped (§2.2), so previews and compose are correct meanwhile; their old region chunks keep the
  padding barriers harmlessly. Chunks generated for the first time are produced directly in margin
  form by the generator (with the `cells_near` fix) and marked.
* **Crash safety**: every write is idempotent (shell = set barrier, clear = barrier→air only where
  barrier at a padding-shell position, content = only into air). The WJM2 bit is persisted (debounced,
  atomic, `:555-606`) only after the job finished; a crash re-runs the job. `margin_from` is written
  before any cell allocation of the new version.
* **Cost**: per single cell the clears touch `≤ 6·S²` positions (S=8: 384 reads, ≤ 384 writes; S=32:
  6 144), the new shell the same number of writes; comparable to a normal materialization.

### 2.4 Migration options (owner's idea evaluated)

| | M1: in place (owner's idea) | M3: re-cell (fresh cell, existing combine pipeline) |
|---|---|---|
| World coordinates | **kept** | change (new cell index); remapped by `relocate` like a combine |
| Local coordinates | kept | kept (M3') or `y-1` shift (M3) |
| Live-world edits in old chunks | yes (migrate jobs, §2.3) | none (old cell abandoned like after a combine; new cell built by the generator from the snapshot) |
| Floor result | content built on the old floor floats 1 block above the new floor (air layer at local 0); players/mobs/items standing on the old floor fall 1 block (no damage) | M3 (y-1): builds sit on the new floor; side walls still 1-block gap, ceiling 2 |
| Wall-attached blocks (torches, ladders, signs, buttons, vines, banners, rails/carpets/redstone/plates on the floor) | stay while no neighbour update reaches them (clears without updates); pop and drop later on any update | no live edit; copied as blocks; same support problem at first block update in the new cell |
| Hanging entities (item frames, paintings) on old walls | Pumpkin has no survival check for item frames (`.reference/pumpkin-master/crates/pumpkin-core/src/entity/decoration/item_frame.rs`, no support test found) → they float | moved as mobs? hanging entities are not captured by `entities::relocate_cell` (living only) → lost/left behind; must be handled |
| Hoppers at the old door-wall layer (`S-2`) | no longer touch the portal (they are 1 block from it) → stop receiving portal items | same |
| Deferred actions aimed at the old cell | still valid | must be remapped; combine does not remap them today (no remap in `combine.rs`/`entities.rs`) — existing gap |
| Absolute-coordinate builds (command blocks, notes) | valid | broken |
| Complexity / risk | moderate; isolated in materialize + codec | high (one structural op per old jar, journal, relocation of players/mobs/respawn/spectators) |

**Recommendation: M1** (meets the stated goal, no new structural-op kind, works incrementally under
D1). Optional later: an admin command to "settle" a migrated jar with M3 (`y-1`) for owners who want
floors flush. Document the 1-block gap in the CHANGELOG.

## 3. Layout feasibility (numbers)

Defaults (`config.rs:374-378`): stride 320, gap 528, pitch 848, base_y 64; interior world is an
overworld (`interior/world.rs:131`), y ∈ [-64, 320) (`listener/mod.rs:20-23,35-49`).

* Cell origins `(gx*848, 64, gz*848)`; 848 = 53·16 → origins are chunk-aligned, so the `-1` slab is
  always in its own chunk column (x or z) west/north of the cell — and in the **previous pitch
  square** (`index_at` → other cell, or `None` at `gx=0`/`gz=0`).
* Horizontal extent `W*S ≤ stride = 320` (`planner.rs:188-190`, `attach.rs:118`). Shell x ∈
  `[min-1, min+W*S] ⊆ [min-1, min+320]`. Next square starts at `min+848`; its `-1` slab at `min+847`.
  Clear distance between two jars' shells ≥ `848 - 322 = 526` blocks (≥ `gap - 2`). Combine always
  allocates a fresh cell and is bounded by the same check → **growth never collides**.
* Requirement: `gap ≥ 2` (the own `S`-slab at `min+stride` and the next cell's `-1` slab at
  `min+pitch-1` must differ, and `cells_near`'s `x+1` probe must stay in the own square). `gap` is not
  validated today (`config.rs:833-835`); `gap ≤ 1` (or negative) must be refused/compensated.
  Layouts stored from the Java default (gap 24, pitch 344, not chunk-aligned) are fine (≥ 22 apart).
* Vertical: floor slab at `base_y - 1 = 63` (≥ -64 ✓). Requires `base_y ≥ world_min + 1`; not
  validated today (`config.rs:830-832`).
* **Top**: `maximum_interior_height = 320 - 64 = 256` (`config.rs:659-664`, `attach.rs:119-121`).
  A jar with `height*S = 256` (possible: S=32×8, S=128×2, S=256×1; `max-combined-size` 9) has its top
  at y=319 and its margin ceiling at y=320 = outside the world → no ceiling. New jars: limit to
  `255`. **Existing** such jars ("top cap"): keep the padding ceiling layer (local `S-1` of the
  topmost cells) as their shell — `is_margin_shell` must then include that layer for those jars, the
  snapshot strip must keep it, and the room is `S-1` tall up there. Same rule for `base_y ≤ world_min`
  stored layouts (keep the padding floor). Rare (only pre-1.1.1 scale-32 jars of height 8) but must
  not leave a hole.
* `view_reach_warning` (`materialize.rs:44-67`), `MAX_MAP_SIDE` (`:29`): ±1 block irrelevant.

## 4. Edge-case matrix (margin model)

| Case | Today (padding) | Margin decision |
|---|---|---|
| Single cell | room `(S-2)^3`, shell = 6 full layers incl. edges | room `S^3`; 6 slabs of `S×S`, no edges/corners |
| 2×1 | joint face open; outer layers barrier | room `2S×S×S`; 2+2+2 slabs of `S×S` per long side, 2 ends; `inner_faces` keeps one rectangle per cell and wall (as today) |
| Stacked (vertical) | floor of upper / ceiling of lower open | same; floor slab only under bottom cells, ceiling only over top cells |
| L-shape / concave joint | padding layers of both cells meet inside | slabs meet/overlap on the joint line inside the missing cell's box; dedupe or allow overlap |
| Stepped (`boundary.rs:48-72`) | upper cell's exposed side sealed down to its floor | upper cell's side slab and lower cell's top slab overlap on one line |
| Diagonal-only cells | each cell sealed separately | slabs of both cells lie in the shared empty box; rooms touch along an edge line only → no passage |
| Shell position inside another cell | n/a | impossible (face-only rule, §0.1) |
| Door/portal wall | exit wall = local `0`/`S-1` of the door cell (inside the box, `interior_geo.rs:326-355`); inner face of the wall is room-local `1`/`S-1` | exit wall = slab at `-1`/`S` (outside the box); right-click from inside ray-traces to that barrier; lookup needs `cells_near` for N/W doors |
| Entry position | `door wall + 2.5` from the cell edge, `y+1.1` | `+1.5`, `y+0.1` (same clearances) |
| Walk-through plane | `min+1` / `min+S-1`, opening `[min+1, min+S-1]` | `min` / `min+S`, opening `[min, min+S]` |
| Hoppers at the portal | layer `1`/`S-2` minus floor/ceiling/side-wall layers | layer `0`/`S-1`, full `S×S` per outer cell face in the plane |
| Item frames / wall-attached blocks on the shell | attached to the padding barrier (inside the box) | attached to the margin barrier; migrated jars: old attachments lose support (M1 row) |
| Mobs spawned at the old barrier layer | cannot be inside barrier; spawn on top of the floor at local 1 | migration: fall 1 block (M1) |
| Players at the old barrier layer during migration | stand on it (feet `min+1`) | the entry `Guard` freezes them while the 3×3 columns migrate; afterwards they fall 1 block. Sessions saved at `min+1` restore at `min+1` and fall. No damage (< 3 blocks) |
| Spectators (noclip) | may be inside walls | harmless |
| Snapshot taken before, restored after | WJS1 with barriers | stripped on load (§2.2); exterior miniature unchanged (barriers never drawn, `snapshot.rs:148-153`); content still inset 1/S for old jars |
| Detach/attach old ↔ new | compose drops joint layers | sources stripped first; compose copies full cells; old parts show the 1-block air layers of their former shell inside the combined room |
| Pending op at upgrade time | recomposed on load | recomposed with the margin compose from stripped sources; target cell `< margin_from` → treated as padding-born (clears are harmless) |
| Top-of-world jar | ceiling inside | "top cap" exception (§3) |
| Paper import | — | none exists |

## 5. Tests and scenarios affected

### 5.1 `wiaj-core` unit tests hard-coding padding

* `boundary.rs:48-128` — all 5 (`seals_exposed_*`, `keeps_interior_of_shared_faces_open`,
  `quirk_interior_boundary_independent_faces_no_diagonals`): move to `legacy` and add margin
  equivalents.
* `shell.rs:284` `single_cell_scale_32_uses_at_most_6_fills_per_chunk` (chunk range `(0,0,1,1)` →
  includes `-1`), `:324` property test vs `is_barrier` brute force (`:241-281`, `:384` `3*scale-2`).
* `interior_geo.rs:405-453` (entries `2.5`/`29.5`, `65.1`), `:456-490` (`405.5`, `65.1`, exit wall
  `x==407` → `408`), `:512-533` `boundary_block_is_the_one_block_shell_of_the_assembly` (whole test).
* `materialize.rs:748,769,787,812,823,852,865-952,968` — `touching_chunks` (shell columns),
  `is_shell_block` agreement, samples, job counts, the materialize property test.
* `snapshot.rs:1652` `compose_single_cell_strips_barriers_and_preserves_interior`, `:1689`
  `compose_two_attached_along_x_no_barrier_remnants`, `:1746` brute-force compose (uses `is_barrier`,
  `:1480-1495`).
* `portal_geometry.rs:129-330` — all 6 (expected sets are padding layers: e.g. `(11,21,31)`).
* `transfer.rs:794-990` — `inner_point`, `interior_*`, `inside_destination_*`,
  `destinations_lie_inside_the_opposite_approach_window`, `interior_door_bounds_per_face`.
* `preview/interior.rs:1218` (lift `FLOOR_LAYER`, `:1229`), `:1247`, `:1255` (6×6 display, `:1265-1268`),
  `:1282` (room 14×6×6), `:1297` (L-shape vs padding barrier `:1306-1330`), `:1340`
  `marker_mappings_use_the_plus_one_only_for_outside_players`.
* `preview/sample.rs:349` `order_is_y_then_x_then_z_and_boundary_layers_are_skipped`, `:428`
  interface blocks, possibly `:374,416,473` (sample counts).
* `preview/scene.rs:261,287,309` (portal at `z = S-1`, `:327-330`), `:353`.
* `planner.rs:467` `rejects_attachment_beyond_configured_interior_limit` (if the height limit moves).
* `config.rs` tests only if gap/base-y validation is added.

### 5.2 Bot scenarios (`tools/wiaj-bot/scenarios/`; harness forces `jar.scale=32`, `scripts/bot-test.sh:136-139`)

| Scenario:line | Dependency | With the recommended entry/arrival (same clearances) |
|---|---|---|
| `preview_interior.scn:61`, `preview_interior_cold.scn:75` | `expect_display_offset nether_portal gold_block -65 0 -30.985` (portal face starts at local 1, plane `S-1`; gold lifted by `FLOOR_LAYER`) | becomes `-64 0 -31.985` (face from 0, plane `S`, no lift); `:62-63`/`:76-77` unchanged; comment `preview_interior_cold.scn:74` "one block up (floor layer)" |
| `portal_touch_off.scn:44-52`, `containment_ring.scn:65`, `jar_portal.scn:59-61,84` | `walk $inside:0,0,1.2` "0.3 before the inner door wall", door plane "0.55 behind the arrival", `use_on $click_in:0,1,1.5 north` | unchanged if entry stays 1.5 and walk-in arrival stays `0.55` from the plane |
| `items_hopper.scn:28-29` | `use_on $in:1,-1,0.5 up` places the hopper on the floor in the door-wall layer; comment "local z = 30" | offset unchanged; comment → 31 |
| `preview_exterior.scn:57-81` | builds relative to the entry; counts and `0.0625` | unchanged |
| `jar_combine_shell.scn`, `jar_combine_legacy.scn` | absolute markers `5/70/5`, `868/75/10`, `853/70/853`, `900/75/858`, `857/70/857`; `selftest shell` | coordinates unchanged (inside the room in both models); the `shell_live`/legacy-inspect semantics change; legacy scenario must also cover "padding-born" migration |
| `jar_scale8.scn:1` | "6 x 6 x 6 open" | text |
| `spectate_inspect.scn:82`, `perf_*`, `combine_occupied.bot2`, `voice_*` | relative walks far inside or out of the box | unchanged |
| new | — | a migration scenario needs a **fixture** of a padding-era server (jars.json + `cells/*.wjs` WJS1 + `*.wjm` + interior region files) under `tools/wiaj-bot/scenarios/fixtures/`, then: enter, assert no barrier at local 0/S-1, barrier at -1/S, content unchanged, `shell_live` OK |

## 6. Recommended implementation order

1. **Decisions** (owner): face-only shell (§0.1), M1 vs M3, entry clearances (1.5 / +0.1),
   "top cap" rule, `gap ≥ 2` / `base_y` validation. Write the edge matrix (§4) into the plan.
2. **Core geometry, one source of truth**: `shell_bounds`, `shell_chunk_range`, `is_margin_shell`,
   margin `shell_fills`, `CellLayout::cells_near`; move padding functions to `legacy`. Property tests:
   `shell_fills` ≡ brute-force `is_margin_shell` over `shell_bounds` for random assemblies; no shell
   position inside a box; every room block's 6 neighbours are room or shell.
3. **Core consumers** (each its own commit with its tests): `interior_geo` (entry, exit wall,
   boundary), `transfer` door math + `portal_geometry`, compose copy plan, `materialize` content/
   touching chunks, preview (`FLOOR_LAYER`, `floor_transform`, `inner_faces`, markers,
   `sample::Range`), planner/config limits.
4. **Plugin lookups**: `cells_near` in generator, `cells_of_chunk`, `discover`, `boundary_jar_at`,
   `exit_wall_jar_at`; `heal_boxes`; `content::generate` full box. At this point new jars on a fresh
   server are fully margin (bot suite with recalibrated `preview_interior*`).
5. **Formats**: WJS2 + strip-on-load (unit-test the strip incl. top-cap), WJM2 map, `cells/margin_from`.
6. **Live migration job** (Migrate/Full/Mark classification, clear writes, gating, guard) + selftests.
7. **Fixture scenario** for an upgraded padding-era server; docs/CHANGELOG/README/config text.

**Riskiest parts**

* The `-1` slab lives in another pitch square: every position→jar lookup that may see a shell block
  must use `cells_near`; a missed one silently leaves the W/N shell ungenerated, unprotected
  (creative break) or the N/W exit wall unclickable.
* Live migration on real builds: support-dependent blocks and hanging entities on the old
  floor/walls, the 1-block gap, players falling; never clear a barrier that is not at a padding-shell
  position of a padding-born cell.
* Scanner/migration race: an unmigrated column scanned back into the snapshot reintroduces barriers
  (gate with the WJM2 bit).
* Jars at the world top (no room for the ceiling) and unvalidated `gap`/`base-y`.
* Keeping three copies of the shell rule consistent (core `shell.rs`, `materialize.rs`,
  `content.rs`, `preview/interior.rs` each re-derive it today): centralize first.

## 7. Not determined

* Whether Pumpkin's natural spawner / hanging entities / attached blocks re-check support after a
  no-update block change (only item frames were looked at: no survival check found).
* Whether `ray_trace_block` from inside reliably reports the margin barrier when the room-side block
  at local `S-1` is air (it does today for the padding wall; same block type, expected yes).
* Whether any record in the wild has a non-normalized assembly (negative cell coordinates); every
  formula here (and today's `contains_block`, `interior_geo.rs:121`) assumes `min = 0`.
