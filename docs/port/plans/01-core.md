# Plan 01 — `wiaj-core`: all pure logic, natively unit-tested

**Goal.** Port every server-independent class of the Java plugin into `crates/wiaj-core`, with all
Java unit tests ported 1:1, plus the pure data model (records, repository, config) that later
plans build on. After this task no file under `src/` changes except nothing — this task touches
only `crates/wiaj-core/**` (and `Cargo.lock`).

**Read first:** `.agents/skills/wiaj-port-workflow/SKILL.md`, `docs/port/PARITY.md`, then the whole
of `docs/port/java-spec/01-core-geometry-and-data.md` (called *spec01* below). You do not need the
Pumpkin skill for this task: **`wiaj-core` must not depend on `pumpkin-plugin-api`**.

**Allowed dependencies** (add to `crates/wiaj-core/Cargo.toml`): `serde = { version = "1",
features = ["derive"] }`, `serde_json = "1"`, `toml = "0.8"` (or the current 1.x if 0.8 fails to
resolve). Nothing else. No `uuid`, no `rand`, no `std::time`, no `std::fs`, no threads — the
crate must compile unchanged for `wasm32-wasip2` and for the host target. Verify both:
`scripts/dev.sh test` and `cargo build --release` (workspace root; builds the wasm plugin that
depends on this crate).

Crate root attributes (top of `lib.rs`):
```rust
#![forbid(unsafe_code)]
#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::indexing_slicing)]
#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::indexing_slicing))]
```
All fallible operations return `Result<T, CoreError>` where `CoreError` is one enum
(`#[derive(Debug, Clone, PartialEq, Eq)]`, implements `Display` and `std::error::Error`) with a
variant per failure class and a `String` message that reproduces the Java exception message
verbatim where spec01 gives one. Java `IllegalArgumentException` → `CoreError::InvalidArgument`,
`ArithmeticException` (overflow) → `CoreError::Overflow`, `IllegalStateException` →
`CoreError::InvalidState`.

## Module map (one Rust module per Java class)

| Module | Java class | spec01 § | Notes |
|---|---|---|---|
| `face.rs` | Bukkit `BlockFace` subset | 0.2 | see R1 |
| `ids.rs` | `java.util.UUID` | — | see R2 |
| `layout.rs` | `CellLayout` | 1 | |
| `assembly.rs` | `JarPart`, `JarAssembly` | 2, 3 | |
| `record.rs` | `JarRecord` | 4 | see R5 |
| `repo.rs` | `JarRepository` | 5 | see R6 (schema changes!) |
| `planner.rs` | `CombinationPlanner` | 6 | |
| `boundary.rs` | `InteriorBoundary` | 7 | |
| `doorway.rs` | `DoorwayCollision` | 8 | |
| `portal_geometry.rs` | `PortalAttachmentGeometry` | 9 | |
| `occlusion.rs` | `PreviewOcclusion` (+`OccluderGrid`) | 10 | see R9 |
| `preview_math.rs` | `ProtocolPreviewMath` | 11 | |
| `spectator_recovery.rs` | `SpectatorRecovery` | 12 | |
| `item_codec.rs` | pure part of `JarItems` | 13 | see R7 |
| `lore.rs` | pure part of `JarItems.lore`, `JarItemLoreService` | 13.3, 14 | see R8 |
| `config.rs` | config keys | 15 + below | see R10 |
| `error.rs` | — | — | `CoreError` |

## Requirements

**R1 `Face`.** `enum Face { North, South, East, West, Up, Down }` (derive `Copy, Clone, Debug,
PartialEq, Eq, Hash, Serialize, Deserialize` with `#[serde(rename_all = "SCREAMING_SNAKE_CASE")]`
so JSON uses `"NORTH"` like Bukkit names). Methods: `mod_x()/mod_y()/mod_z() -> i32` with exactly
the vectors of spec01 §0.2, `opposite()`, `is_horizontal()`, `ALL: [Face; 6]`,
`HORIZONTAL: [Face; 4]` in Bukkit declaration order (NORTH, EAST, SOUTH, WEST — check §0.2),
`from_name(&str) -> Option<Face>` (case-insensitive), `name() -> &'static str`,
`from_yaw(f32) -> Face` implementing Bukkit `Player.getFacing()` rounding for horizontal faces
(yaw normalised to [0,360): 315..45 → SOUTH, 45..135 → WEST, 135..225 → NORTH, 225..315 → EAST;
boundaries: `((yaw / 90.0).round() as i32) & 3` → 0 SOUTH, 1 WEST, 2 NORTH, 3 EAST). Unit-test
all four quadrants, negative yaws and yaw = 360.

**R2 `JarId`.** `struct JarId(u128)` — a UUID. `parse(&str) -> Option<JarId>` (canonical
8-4-4-4-12 hex, case-insensitive), `Display` (lower-case canonical), `from_random_bytes([u8;16])`
(sets version 4 / variant bits exactly like `UUID.randomUUID`), `as_u128`, `to_be_bytes`,
`from_most_least(i64, i64)` + `most_sig_bits()/least_sig_bits()` (needed for item NBT int arrays
later). Serde as canonical string. Derive `Copy, Eq, Ord, Hash`. `type PlayerId = JarId` alias is
**not** allowed — make a second newtype `PlayerId(u128)` with the same API (share the code via a
private macro) so jar ids and player ids cannot be mixed up. `Ord` for `JarId` must sort like
Java `UUID.toString()` string order where spec02 says "sorted by UUID string" (i.e. compare the
canonical strings; provide `cmp_by_string`).

**R3 Geometry classes.** Port `CellLayout`, `JarPart`, `JarAssembly`, `InteriorBoundary`,
`DoorwayCollision`, `PortalAttachmentGeometry`, `CombinationPlanner`, `ProtocolPreviewMath`,
`SpectatorRecovery` exactly as specified: same validation order, same failure conditions and
messages, same iteration and sort orders, same integer semantics (spec01 §0.1 — Java `int` is
`i32` with the stated overflow behavior; use `checked_*` where Java uses `Math.*Exact`, wrapping
where Java silently wraps, `i64` where Java uses `long`; floor division/modulo via
`div_euclid`/`rem_euclid` **only** where the spec says `Math.floorDiv/floorMod`, otherwise Rust
`/` and `%` already match Java truncation). `JarAssembly` equality stays order-sensitive (§3.10).
Bounding boxes for `DoorwayCollision` are `struct Aabb { min: [f64;3], max: [f64;3] }`.
Keep every Java quirk listed in spec01 §17 ("Subtle behaviors") unless a requirement below says
otherwise; for each quirk add a unit test named `quirk_<short_name>` that pins the behavior.

**R4 Tests.** Port every test case listed in spec01 §1.3, §3.11, §6.3, §7.2, §8.3, §9.2, §10.5,
§11.2, §12.5, §13.8, §14.3 as an individual `#[test]` with the same name in snake_case and the
same concrete numbers. Do not merge cases. Add the extra tests requested in R1, R2, R3, R6–R10.

**R5 `JarRecord`.** Immutable struct, private fields, accessor methods, "wither" methods of
§4.5 returning `Result<JarRecord, CoreError>` and re-running full validation (§4.2). Field types:
`id: JarId`, `owner: Option<PlayerId>`, `world: String` (outside world **name**), origin
`x,y,z: i32`, `door: Option<Face>`, `door_x/door_y/door_z: i32`, `cell: i32`, `scale: i32`,
`assembly: JarAssembly`, `placed: bool`, `name: Option<String>`, `last_holder:
Option<PlayerId>`, respawn point (`Option<[f64;3]>` + yaw/pitch as in §4.1) — follow §4.1 for the
complete list; do not omit any field. The "location helper" methods of §4.4 that need a live
server are replaced by pure equivalents returning plain numbers (`outside_center() -> [f64;3]`,
`door_block() -> Option<[i32;3]>`, …); document on each which Java method it corresponds to.
`default_portal_cell` (§4.6): return `Err(InvalidArgument)` instead of throwing for UP/DOWN/None.
`moved_to` keeps ignoring its face argument (quirk) — keep the parameter, name it `_face`.

**R6 Repository (`repo.rs`) — pure state + JSON codec; file I/O is NOT in this crate.**
```rust
pub struct JarRepository { /* BTreeMap<JarId, JarRecord>, next_cell: i32, dirty: bool, poisoned: bool */ }
impl JarRepository {
    pub fn empty() -> Self;
    pub fn from_json(text: &str) -> Result<LoadOutcome, CoreError>;   // LoadOutcome { repo, skipped: Vec<String> }
    pub fn to_json(&self) -> String;                                  // deterministic: sorted by id string, pretty, trailing \n
    pub fn take_dirty(&mut self) -> bool;                             // true once after any mutation
    ...all queries and mutators of spec01 §5.7–5.8 (same names in snake_case)...
}
```
Differences from Java, all intentional:
1. Format is JSON (`jars.json`), not YAML. Schema:
   `{"version":1,"next_cell":N,"jars":[{...one object per record, every JarRecord field, parts as
   [[x,y,z,w,h,d],...] }]}`. Unknown fields are ignored; missing optional fields get the §4
   defaults; a missing/invalid **required** field (id, world, cell, scale, parts) makes that record
   invalid.
2. A document that is not valid JSON, has no `version`, or `version > 1` → `Err` (the plugin will
   quarantine the file; never return an empty repository for corrupt input — fixes the Java data
   loss described in spec01 §17).
3. Invalid individual records are **kept as raw JSON values** in a private `quarantined:
   Vec<serde_json::Value>` and written back verbatim by `to_json` under `"quarantined"`, and their
   `cell` numbers (if readable) still count toward `next_cell`. `skipped` describes each.
4. `next_cell` on load = `max(stored next_cell, 1 + max cell of all records incl. quarantined)`.
   Cell indices are never reused. `allocate_cell()` uses `checked_add`; on failure of a
   constructor after allocation the index stays consumed (same as Java).
5. No legacy default scale 60: `scale` is required.
6. Mutators that change nothing (`rename` to the same name, `set_last_holder` to the same
   holder, `set_respawn` to the same value) do **not** set `dirty` (fixes the spurious saves).
7. Add `jars_in_world(&str) -> impl Iterator`, `placed_at(world, x, y, z) -> Option<&JarRecord>`
   backed by a `HashMap<(world_id: u32, x, y, z), JarId>` footprint index maintained by every
   mutator (world names interned to `u32`), so block lookups are O(1) instead of the Java linear
   scan. Unit-test that the index stays consistent across place / move / combine / detach / remove
   (compare against a brute-force scan after each of 500 pseudo-random mutations generated with a
   fixed-seed xorshift in the test).
Tests: round-trip of a repository with single-cell, multi-part, portal-less, named, carried and
placed jars; corrupt input cases (2), (3), (4); dirty-flag behavior (6).

**R7 `item_codec.rs`.** Pure helpers for the jar item's persistent data (the plugin maps them to
Pumpkin custom data in plan 02): key name constants exactly as spec01 §13.1 (same strings),
`encode_parts(&JarAssembly) -> Vec<i32>` (6 ints per part, order of §13.x), `decode_parts(&[i32])
-> Result<JarAssembly, CoreError>` (6-int tuples only; a length not divisible by 6 is an error —
the legacy 4-int format is dropped), `clamp_item_scale(i32) -> i32` (16..=256), constants
`ITEM_NAME`, `PORTAL_SIDE_NAME` and every other literal of §13.2/§13.6. Recipe shapes of §13.7 as
constants (`JAR_RECIPE_PATTERN: [&str;3]`, `PORTAL_RECIPE_PATTERN: [&str;2]`, ingredient ids
`"minecraft:glass"`, `"minecraft:glass_pane"`).

**R8 `lore.rs`.** `lore(id: JarId, assembly: &JarAssembly, occupants: &[String]) -> Vec<String>`
producing exactly the lines of §13.3 (verbatim text, same ordering/truncation rules), and the
pure decision logic of `JarItemLoreService` (§14.2: what the occupant list for a jar is, when an
item needs rewriting) as functions taking plain data. Port §13.8/§14.3 tests.

**R9 `occlusion.rs`.** Port `eye_points`, `visible`, `OccluderGrid` (§10) with identical results
(including the fingerprint of §10.4 — reproduce the word mixing and sign extension exactly; test
against at least three hand-computed values derived from the spec's algorithm). Represent the
grid as a flat `Vec<u64>` bitset. In addition provide an **incremental driver** used later by the
preview (the Java version runs on a worker thread; WASM has no threads):
```rust
pub struct OcclusionJob { /* candidates, cursor, grid, eyes, out: Vec<bool> */ }
impl OcclusionJob {
    pub fn new(grid: OccluderGrid, eyes: Vec<f64>, candidates: Vec<[i32;3]>) -> Self;
    /// Processes up to `max_blocks` candidates; returns true when finished.
    pub fn step(&mut self, max_blocks: usize) -> bool;
    pub fn into_result(self) -> Vec<bool>;
}
```
Test: stepping with `max_blocks = 1, 7, usize::MAX` yields the same result as calling `visible`
for every candidate. No allocation inside `step` (pre-size everything in `new`).

**R10 `config.rs`.** `struct Config` (nested structs mirroring the Java YAML sections) with
`Config::default()` and `Config::from_toml(&str) -> Result<(Config, Vec<String> /*warnings*/),
CoreError>`; unknown keys produce a warning string, wrong types produce a warning and fall back to
the default for that key (never fail the whole file except on TOML syntax errors). Keys, defaults
and clamps: every key of the Java `config.yml` as listed in spec01 §15, spec02 §0.2
(`docs/port/java-spec/02-interior-commands-recall.md`) and spec04 §2
(`docs/port/java-spec/04-preview-system.md`) — same names, same nesting, kebab-case, with these
deliberate changes:
- defaults are the values **shipped in the Java `config.yml`** (so `interior.cell-gap = 24`,
  `preview.interior.outside-radius = 12`), not the divergent code fallbacks;
- `entity-preview`: accepted values `"manequeen"`, `"mannequin"` (alias), `"protocol"`; default
  `"manequeen"`. `protocol` parses fine and yields the warning
  `entity-preview 'protocol' is not available on Pumpkin; using the built-in backend.`;
- the `distant-horizons` section is accepted and ignored with one warning;
- new section `performance` (port-only): `max-millis-per-tick = 2.0` (clamp 0.25..=20.0),
  `packets-per-tick = 512` (clamp 16..=8192), `snapshot-reads-per-tick = 16384`
  (clamp 1024..=1048576), `viewer-scan-ticks = 5` (clamp 1..=40);
- new key `preview.markers.heads = true` (bool).
Also `pub const DEFAULT_CONFIG_TOML: &str` — the full commented default file (translate the
Java comments, add comments for the new keys) — and a test that
`Config::from_toml(DEFAULT_CONFIG_TOML)` equals `Config::default()` with zero warnings.
Derived helpers that the Java computes inline go here as methods so they are tested once:
`cell_pitch()` (= allocation-stride + cell-gap), `maximum_interior_size()`,
`maximum_interior_height(world_max_height: i32)` (spec02 §3.4 /
`docs/port/java-spec/03-listener-portals-spectator.md` §A.31 step 9), each with clamps as in Java.

**R11 Public API hygiene.** `lib.rs` re-exports the modules; every public item has a one-line doc
comment naming the Java origin (e.g. `/// Java: CombinationPlanner.attachmentCandidates`).
No `println!`. No global state. Everything `Send + Sync` (plain data).

**R12 Performance notes (apply now, they are cheap).** `JarAssembly` precomputes on construction:
bounds, a cell-membership bitset over its bounding box (so `contains` is O(1)), and the cell list
in the spec's iteration order. `InteriorBoundary::is_barrier` must not allocate. `planner`
functions may allocate freely (called once per user action).

## Acceptance
1. `scripts/dev.sh test` passes; test count ≥ the number of Java test cases in spec01 (state both
   numbers in your report).
2. `cargo build --release` at the workspace root succeeds with zero warnings; `cargo clippy --release -p
   wiaj-core --target "$(rustc -vV | sed -n 's/^host: //p')" -- -D warnings` passes (install
   nothing; if clippy is unavailable say so).
3. `grep -rn "unwrap()\|expect(\|panic!\|unreachable!\|todo!" crates/wiaj-core/src` shows hits
   only inside `#[cfg(test)]` modules.
4. Leave the changes uncommitted in the working tree.

Report: per requirement R1–R12 one line (done / deviation), the two test counts, and every place
where spec01 was ambiguous and which reading you chose (cite the Java line you checked).
