# Plan 15 — the barrier shell becomes a margin (outside the room)

Owner request: "the barrier blocks are inside the area we target; think of them as CSS margin, not
padding". Today the one-block barrier shell lies inside every cell box (local layers `0` / `S-1`),
so a jar of scale `S` has an `(S-2)^3` room. After this plan the **room is the whole cell box**
(`S^3`, for joined cells the whole union) and the shell lies **outside** it (local `-1` / `S`).

**Normative reference:** `docs/port/research/shell-margin-inventory.md` ("inv"). It lists every
place that assumes the padding model with `file:line`, the target formula for each, the migration
design, the layout numbers, the edge-case matrix and the affected tests. Read it completely
first. Where this plan and inv differ, the plan wins. Line numbers in inv refer to commit
`26ba11f`; two commits touched `preview/interior.rs` area since (none that change the listed
functions' meaning).

## Decisions (final)
- **Z1 Shell rule (inv §0.1):** a block is shell iff it is in no cell box and one of its 6 face
  neighbours is in a cell box. Equivalently one `S x S` slab per exposed cell face at local
  `-1` / `S`. Edges and corners are not shell. Slabs may overlap on a line at concave joints.
  One implementation (`is_margin_shell` + `shell_fills`) in core; every other module calls it.
- **Z2 Entry and door clearances stay** (inv §1.1): entry `1.5` from the wall and `0.1` above the
  floor; walk-through arrival distances unchanged; only the planes move.
- **Z3 Lookups (inv §1.3, "biggest trap"):** `CellLayout::cells_near` for every position→jar
  lookup that can see a shell block (generator, `cells_of_chunk`, `discover`, `boundary_jar_at`,
  `exit_wall_jar_at`), because the `-1` slabs lie in the previous pitch square.
- **Z4 Limits:** `maximum_interior_height = world_max - base_y - 1`; config validation
  `cell-gap >= 2`, `base-y >= world_min + 1` (warn + clamp, never for a layout already stored
  with jars — stored layouts keep working; see Z7 for the exception).
- **Z5 Interior view:** `FLOOR_LAYER` and the `+1` of `outside_marker_pos` disappear; `inner_faces`
  = one rectangle per exposed cell face at the room boundary planes `c*S` / `(c+1)*S` (still one
  glass per wall **per cell**, never merged across cells; the door face of the door cell is the
  portal); `floor_transform` drops the `+1`; the exterior miniature samples the full box.
- **Z6 Migration = M1, in place (inv §2):** existing jars keep every block and entity at the same
  world coordinates; the old barrier layers become air; the room grows by one block on every
  side. `WJS2` snapshots with strip-on-load of `WJS1`, `WJM2` maps, `cells/margin_from`, per-chunk
  Migrate / Full / Mark jobs, gating of scanner and deferred actions, exactly as inv §2.2–§2.3.
  `jars.json` version is not bumped.
- **Z7 Top cap (inv §3):** a stored jar (or stored layout) that leaves no room for the margin
  ceiling (or floor) keeps its padding layer there as its shell; the strip keeps that layer. New
  jars cannot reach that size (Z4).
- **Z8 Texts:** config comment, README, CHANGELOG (new section 1.2.0, "Changed": room is `S^3`;
  "Migration": what happens to existing jars incl. the one-block gap under old builds), TESTING.
  Version 1.2.0 in both `Cargo.toml`s.

## Stage A — geometry (new jars on a fresh server are fully margin)
Inv §6 steps 2, 3, 4 in that order:
- A1 core single source of truth: `shell_bounds`, `shell_chunk_range`, `is_margin_shell`, margin
  `shell_fills`, `cells_near`; the padding functions move to a `legacy_shell` module (needed by
  stage B). Property tests named in inv §6.2.
- A2 core consumers, each with its unit tests rewritten (inv §5.1 lists them all): `interior_geo`
  (entry, exit wall, boundary), `transfer` door math, `portal_geometry`, compose copy plan,
  `materialize` (content, touching chunks split into content chunks vs shell chunks), preview
  (Z5), planner/config limits (Z4).
- A3 plugin: lookups (Z3), `heal_boxes` includes the shell slabs, `content` writes the full box,
  listeners, selftests of inv §1.4 that do not concern formats.
- A4 scenarios: recalibrate `preview_interior.scn` / `preview_interior_cold.scn` offsets and the
  comments listed in inv §5.2; `jar_scale8.scn` asserts an 8-block room (walk/placement that
  would be inside the old wall layer now works); add `shell_margin.scn`: a creative bot inside a
  jar gets `barrier` for the blocks at local `-1` / `S` on all six sides (use
  `/jar selftest shell` + `expect_block` after a `console setblock … air` attempt is refused or
  the selftest reports the live shell complete), can place a block at local `0` and at local
  `S-1`, and right-clicking a north-facing and a west-facing exit wall leaves the jar (these two
  directions are the `cells_near` cases; place the jar so that its door faces north / west).
- A acceptance: `scripts/dev.sh test`, clippy clean, `SMOKE_COMMANDS=$'jar selftest' scripts/dev.sh smoke 15`,
  full bot suite on a fresh server (`BOT_PORT=25614 scripts/bot-test.sh`), with the exceptions
  named in the task.

## Stage B — formats and migration of existing jars
Inv §6 steps 5, 6, 7 (Z6, Z7): WJS2 + strip-on-load, WJM2, `cells/margin_from`, migrate jobs,
gating, guard; selftests `materialize_map_file`, `snapshot_file_roundtrip` (+ WJS1 strip case,
+ top cap), `combine_records_flow`; a fixture scenario built from a padding-era server (the
fixture is produced by checking out commit `26ba11f` into a scratch worktree, running the bot to
create and furnish jars, and copying `jars.json`, `cells/` and the interior world's region files
under `tools/wiaj-bot/scenarios/fixtures/padding-era/`); texts (Z8).

## Edge cases
The matrix of inv §4 is part of this plan (each row is a requirement; each needs a unit test or
a scenario step, named in the final report).
