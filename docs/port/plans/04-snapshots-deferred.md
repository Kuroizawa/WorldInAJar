# Plan 04 — interior snapshots, generator content, and the persistent deferred-action queue

**Goal.** Give the plugin an always-available copy of every jar interior (PARITY D2) and a way to
do work in chunks that are not loaded yet (PARITY D12). After this plan: (1) while a jar is
occupied its interior is scanned incrementally into a *snapshot*; (2) the chunk generator writes a
cell's snapshot content when a chunk of that cell is generated for the first time, so a snapshot
written for a **new** cell acts as that cell's blueprint; (3) snapshots can be composed (the copy
operation combine/detach need); (4) actions targeting unloaded chunks are queued on disk and run
when the chunk is first seen loaded. No user-visible feature is added here; plans 05–08 consume it.

**Read first:** `AGENTS.md`; workflow skill; `pumpkin-plugin-dev` skill + `world-blocks-entities.md`
(block read/write costs, chunk handles, block entities/containers, `resolve_block_state` crash
hazard); `docs/port/PARITY.md` D1, D2, D4, D12; `docs/port/research/pumpkin-chunk-loading.md`;
*spec02* (`docs/port/java-spec/02-interior-commands-recall.md`) §3.8.4–§3.8.6 (what the Java copy
does — you port its *result*, not its mechanism); existing code `src/interior/**`, `src/tick`,
`src/storage.rs`, `crates/wiaj-core/src/{interior_geo,shell,boundary,assembly,layout,repo}.rs`.

**Core idea (keep it exactly this simple):** a cell's snapshot is *both* the record of what the
plugin last saw there *and* the blueprint for the parts of the cell that have never been generated.
The scanner only ever overwrites snapshot data for chunks it actually read while loaded; data for
chunks that were never loaded stays as written by `compose`. Therefore the generator can always
materialize "whatever the snapshot says" for a chunk generated for the first time.

**Scope.** `crates/wiaj-core/src/{snapshot.rs,snapshot_codec.rs,deferred.rs}` (+tests),
`src/interior/{content.rs,scanner.rs,palette.rs}`, `src/deferred.rs`, `src/tick`, `src/storage.rs`,
`src/selftest.rs`, `docs/TESTING.md`. Config keys are added to `wiaj-core::Config`.

## Requirements

### A. Snapshot model — pure, in `wiaj-core`
**A1. Coordinates.** Snapshot-local block coordinates are relative to the jar cell origin
(`CellGeo.min`): local `(lx, ly, lz) = world − min`, covering `[0, cells_x·S) × …` of the
assembly's bounding box (`S = scale`). Sections are 16³ cubes in **local** space, key
`(lx>>4, ly>>4, lz>>4)` as `[i16;3]`.
**A2. Types.**
```rust
pub struct Snapshot { scale: i32, sections: HashMap<[i16;3], Section>, version: u64, dirty: bool }
pub enum Section { Uniform(u16), Paletted { palette: Vec<u16>, bits: u8, data: Vec<u64> } }
```
An absent section means "all air" (state id 0 is air — assert this assumption against the host in
selftest, see F). `Section` API: `get(i: u16) -> u16`, `set(i, state) -> bool /*changed*/`
(palette grows; `bits` re-packs at 1,2,4,8,16; a section that becomes single-valued collapses to
`Uniform`; all-air sections are removed from the map), `hash() -> u64` (FNV-1a over the logical
4096 values, independent of representation), `non_air_count()`. Index order `i = (y<<8)|(z<<4)|x`.
`Snapshot` API: `get(l: [i32;3]) -> u16`, `set(l, state)`, `replace_section(key, &[u16;4096]) ->
bool /*changed*/` (the scanner's entry point; bumps `version` and sets `dirty` only when the hash
differs), `section_keys_in_bounds(bounds)`, `memory_bytes()`.
No indexing panics: every accessor bounds-checks and returns air / false out of range.
**A3. Composition.** `fn compose(target: &CellGeo, parts: &[ComposePart]) -> Snapshot` where
`ComposePart { source: &Snapshot, source_geo: &CellGeo /*assembly+scale of the source*/,
offset_cells: [i32;3], cells: &[Cell] /*source assembly cells to copy*/ }`. For every listed
source cell, every block of that cell is copied to
`target_local = source_local + offset_cells·S`, **except**: a source block that is on the source's
barrier shell (`InteriorBoundary::is_barrier` for the *source* assembly) is not copied, and a
target position that is on the *target's* barrier shell is left untouched (the generator builds
the shell). All parts must have the same scale as the target, else `Err` (Java spec02 §11 item 12
notes the Java code mixes scales — do not reproduce that; fail instead). Implement section-wise
fast paths: whole-section copy when the translation is a multiple of 16 on all axes and the
section touches no shell face; otherwise block-wise. Tests: single cell → identical interior;
two 1-cell jars attached along X (offset `[1,0,0]`): the joined face has no barrier remnants from
either source and blocks from both appear at the right places; detach (subset of cells with
negative offset); scale 16 and scale 20 (non-multiple-of-16 path) give identical results to a
brute-force reference implementation over the whole volume.
**A4. Codec.** `snapshot_codec`: `encode(&Snapshot, &dyn Fn(u16) -> Option<String>) -> Vec<u8>` and
`decode(&[u8], &dyn Fn(&str) -> Option<u16>) -> Result<(Snapshot, Vec<String> /*unknown states*/),
CoreError>`. Format: magic `WJS1`, varint scale, file-level palette of **block state strings**
(`minecraft:oak_stairs[facing=east,half=bottom]`, properties sorted by key — numeric state ids
are not stable across server versions and must never be written to disk), then sections: key,
kind, and for paletted sections run-length-encoded palette indices (varint run, varint index).
A state string unknown to the resolver decodes as air and is reported in the second tuple element
(never an error — a server update must not make jars unreadable). Truncated/garbage input →
`Err`, never a panic (fuzz test: 2 000 random byte strings and 500 random truncations/bit flips of
valid files must return `Ok`/`Err` without panicking). Round-trip property test with random
snapshots (uniform, 2-value, 200-value sections).
**A5. `StateFacts` (pure container).** `struct StateFacts { air: BitVec, has_block_entity:
BitVec, .. }` indexed by state id, filled by the plugin (B1); used by scanner and, later, preview.

### B. Palette and state facts (`src/interior/palette.rs`)
**B1.** Lazy caches, each state resolved at most once per server run: `state_to_string(u16) ->
Option<String>` via `world::block_state_to_info` (note the skill: unknown ids return air — treat
`"minecraft:air"` for a non-zero id as unknown), `string_to_state(&str) -> Option<u16>` via
`world::resolve_block_state` — **only with property keys that the block actually has**: first
fetch the block's valid property keys (see the skill's "safe resolver"; a wrong key crashes the
whole server) and drop unknown keys; `has_block_entity(u16)`. Caches live in `STATE` behind a
`Mutex`; the lock is never held across the host lookup (compute outside, insert after).

### C. Storage of snapshots (`src/interior/content.rs`)
**C1.** Files `cells/<cell index>.wjs` under the data folder (create the directory), written with
`storage::write_atomic` (extend it to bytes). In-memory cache `HashMap<i32 /*cell*/, CacheEntry
{ snapshot: Arc<Mutex<Snapshot>>… }>` — simpler: `HashMap<i32, Snapshot>` behind one `Mutex` in
`STATE`, LRU-evicted by `memory_bytes()` against new config key
`performance.snapshot-cache-mb = 64` (clamp 8..=1024); snapshots of currently occupied jars are
never evicted; a dirty snapshot is saved before eviction.
**C2.** API (no host calls while the cache lock is held; file I/O happens outside the lock with a
"loading" marker to avoid double loads):
`with_snapshot(cell, |Option<&Snapshot>| ..)`, `with_snapshot_mut(cell, create_scale, |&mut ..|)`,
`put(cell, Snapshot)`, `forget(jar)` (called by `interior::destroy`: drop cache entry and delete
the file), `flush_dirty(force: bool)` (tick phase: a dirty snapshot is written when ≥ 200 ticks
passed since its last write, or immediately when `force`; `on_unload` forces all).
A corrupt file → quarantine + treat as empty + `error!` (the live chunks, if generated, still
hold the real blocks; the next scan rebuilds the snapshot).
**C3. Generator content.** Implement `content::generate(geo, jar_id, cx, cz, buffer)` (hook from
plan 03): for the cell's snapshot, for every section intersecting this chunk column: `Uniform`
non-air → `fill_cuboid` clipped to the chunk and to non-shell space; paletted → `set_block` per
non-air block. Never write a position for which `InteriorBoundary::is_barrier` is true. The
snapshot must be in memory or loadable synchronously here (file read inside the generator is
acceptable; it happens once per cell thanks to the cache). This function runs re-entrantly inside
host calls: it may take the snapshot-cache lock briefly, copy the needed section data out, release
it, then write to the buffer.
**C4. Generated-chunk bookkeeping is NOT needed** — do not track which chunks were generated.

### D. Scanner (`src/interior/scanner.rs`) — tick phase
**D1. What is scanned.** Only jars with ≥ 1 confirmed occupant (from `interior::occupants`
bookkeeping; keep a `HashSet<JarId>` of occupied jars updated by session sync). For each, a
cursor walks the section keys of the cell's bounding box round-robin.
**D2. Budget.** Per tick at most `performance.snapshot-reads-per-tick` block reads in total
across all jars, and the shared tick `Budget` time check every section. One section = one unit of
work: check its chunk column is loaded (`world.get_chunk(cx, cz).is_some()`, result cached per
tick in a small `HashMap`; R3) **and** that the deferred queue (E) has no pending action for that
chunk; read the 4096 states with `world.get_block_state_id` into a stack buffer (positions outside
the assembly's cells or outside the build height are air without a host call); call
`replace_section`. Skipped sections (unloaded/pending) keep their old data and are retried on the
next lap.
**D3. Hot sections.** `BlockPlaceEvent` / `BlockBreakEvent` in the interior world (use whichever
position fields the skill documents; these two events are cheap and already needed later) push the
affected section key to a per-jar "hot" queue (deduplicated, capped at 256) that the scanner
drains **before** continuing its lap, so player edits reach the snapshot within 1–2 ticks.
**D4. Block entities.** When a scanned section contains states with `has_block_entity`, read
`world.get_block_entity_nbt(pos)` for those positions (cap: 64 NBT reads per tick, cursor resumes)
and store the bytes in `Snapshot.block_entities: BTreeMap<[i32;3], Vec<u8>>` (add this field to
A2/A4 codec with tests); remove entries whose position no longer holds a block-entity state.
**D5. Final pass.** When a jar's last occupant leaves (session sync detects 1 → 0) or quits
(`PlayerLeaveEvent`): scan all hot sections plus as many remaining sections as fit in **25 ms**
synchronously, then mark the snapshot for immediate save. Log at `debug` how many sections were
not reached (they keep their previous data, at most one lap old).
**D6. Change notifications.** `replace_section` returning true calls
`preview_hooks::section_changed(jar, key)` — an empty function in `src/interior/mod.rs` for plan 07.
**D7. Cost when idle.** With no occupied jar the scanner phase performs zero host calls and
returns after one `HashSet::is_empty` check.

### E. Deferred-action queue (PARITY D12) — `wiaj-core::deferred` (model + codec) and `src/deferred.rs`
**E1. Model (pure).**
```rust
pub enum Action {
    SetBlock        { pos: [i32;3], state: String },                 // block state string, see A4
    SetBlockEntity  { pos: [i32;3], nbt: Vec<u8> },
    ClearBlocksIf   { positions: Vec<[i32;3]>, only_if: String },    // e.g. remove jar glass later
    SpawnEntity     { pos: [f64;3], yaw: f32, pitch: f32, entity: EntityBlob },
    InsertItem      { pos: [i32;3], item: ItemBlob, fallback: ItemFallback },
}
pub struct EntityBlob { pub type_key: String, pub data: Vec<(String, String)> } // opaque for now; plan 06 defines keys
pub struct ItemBlob   { pub key: String, pub count: u8, pub components: Vec<(String, Vec<u8>)> }
pub enum ItemFallback { Keep, DropAt([f64;3]) }                                   // plan 06 implements DropAt
pub struct Queue { /* BTreeMap<(world_id, cx, cz), Vec<Entry { id: u64, created_tick_epoch: u64, action }>> + interned world names */ }
```
`Queue` API: `push(world, action) -> u64` (chunk derived from the action's position),
`pending_chunks(world) -> impl Iterator<(i32,i32)>`, `has_pending(world, cx, cz) -> bool` (O(log n)),
`take_chunk(world, cx, cz) -> Vec<Entry>`, `requeue(entries)`, `len()`, JSON codec
(`deferred.json`, version 1, byte arrays as base64 — implement base64 locally, ~30 lines, with
tests; no new dependency), `take_dirty`. Tests: codec round-trip for every action variant, chunk
derivation for negative coordinates (`floor(x/16)`), `has_pending` consistency after
push/take/requeue.
**E2. Probe phase (plugin), every 10 ticks.** If `Queue::len() == 0` → return immediately (zero
host calls). Otherwise, using the shared per-tick player cache: for each world that has pending
chunks **and** at least one player, for each pending chunk whose Chebyshev chunk distance to some
player of that world is ≤ `server.get_view_distance()` (cache the value for 200 ticks): probe
`world.get_chunk` (max 64 probes per run, rotating start so no chunk starves). A loaded chunk's
entries are taken and applied under the tick `Budget` (max 256 actions per tick); entries not
reached are `requeue`d.
**E3. Apply semantics** (each returns `Applied`, `Retry` (requeue) or `Drop(reason)` (logged at
`warn`), never panics):
- `SetBlock`: resolve through B1; unknown state → `Drop`. Write with `world.set_block_state`
  using the cheapest flag set that still notifies clients (see skill), no physics.
- `SetBlockEntity`: `world.set_block_entity_nbt`. Read the host implementation
  (`.reference/pumpkin/crates/pumpkin-wasm-host-v0_1/src/world.rs`, search
  `set_block_entity_nbt`) to learn whether the NBT's own `x/y/z` fields are used: if they are,
  the bytes must be patched to the target position — implement a minimal NBT
  int-tag patcher in `wiaj-core` (find the three top-level `TAG_Int` named `x`, `y`, `z` in an
  uncompressed NBT compound and overwrite their 4 payload bytes; return `Err` on malformed input)
  with tests on hand-built NBT. State in the report which case applies and quote the host lines.
- `ClearBlocksIf`: set air where the current block's name equals `only_if`.
- `SpawnEntity`, `InsertItem`: `Retry` forever is wrong — implement `SpawnEntity` for the
  minimal blob (`type_key` → `EntityType`, spawn at pos, set rotation) so plan 06 only adds data
  keys; `InsertItem` builds the stack from the blob (`ItemStack::new` + `set_component` per entry)
  and inserts it into the container at `pos` through the container API (first slot with room;
  unstackable → first empty). If there is no container or no room: `Keep` → `Retry` with a retry
  counter (give up after 600 attempts ≈ 100 minutes of loaded time, then `warn!` and keep the
  entry in the file under a `"stuck"` list so an admin can recover the item — **never delete an
  item**); `DropAt` → for now behave like `Keep` (plan 06 replaces it).
**E4. Ordering guarantee.** For one chunk, actions apply in push order.
**E5. Persistence.** `deferred.json` through the storage layer (atomic, debounced 20 ticks, forced
on unload; corrupt → quarantine + `error!` + start empty).
**E6. Compose integration.** `content::compose_into(target_cell, target_geo, parts) -> Result<(),
String>`: runs A3 on snapshots from the cache (a source that is currently occupied is first
brought up to date with a D5-style final pass), `put`s the result as the target cell's snapshot
(saved immediately), and pushes one `SetBlockEntity` action per source block entity at its
translated **world** position in the interior world. It must be callable from a command/event
handler: if the estimated work exceeds 8 ms (rule of thumb: > 64 non-uniform sections) it instead
enqueues a `Job::Compose` state machine that advances under the tick budget and reports
completion through `Job::ComposeDone { target_cell, token: u64 }` handled by a callback table
(`fn on_compose_done(token)` — empty for now; plan 05 uses it). Always go through the job path
(simpler: one code path), with the synchronous case just finishing in its first step.

### F. Selftest additions
`air_is_state_zero` (resolve `minecraft:air` → 0, else FAIL: the snapshot format's "absent = air"
assumption would be wrong — in that case also log how to fix: make air id a runtime value);
`palette_roundtrip` (20 common block states incl. ones with properties, through B1 both ways);
`snapshot_file_roundtrip` (build a snapshot with a uniform, a 2-value and a 100-value section,
save under cell index `-1`, reload, compare, delete the file); `compose_job_runs` (compose two
in-memory test snapshots into cell `-2` via the job path, wait for `ComposeDone`, verify 3 sample
blocks, clean up); `deferred_roundtrip` (push each action variant for a far-away chunk of the
interior world, save, reload from disk into a fresh `Queue`, compare, then remove them);
`deferred_idle_cost` (with an empty queue the probe phase reports 0 probes); `scanner_idle`
(0 reads with no occupants).

### G. Performance requirements (state the measured/derived numbers in the report)
- Scanner: default budget 16 384 reads/tick ≈ 4 sections ≈ 2 ms worst case measured cost model
  (0.12 µs/read measured on unloaded chunks; loaded chunks may cost more — measure in selftest by
  timing 4096 `get_block_state_id` calls on the interior world and print it).
- Snapshot memory: a single-cell scale-32 jar with a typical build must stay under 100 KB
  (paletted bit-packing); assert in a unit test that 8 sections with 16 distinct states use
  < 40 KB.
- Generator content for an empty (all-air) snapshot performs zero buffer writes.
- No per-tick allocation in scanner/probe phases when idle.

## Acceptance
1. `scripts/dev.sh test` green (new tests: A2–A4, E1, NBT patcher, base64).
2. `cargo build --release` zero warnings; `scripts/dev.sh smoke` with `jar selftest` green twice.
3. After smoke: `run/plugins/data/WorldInAJar/cells/` exists and contains no leftover test files;
   `deferred.json` is valid and empty of test actions.
4. `docs/TESTING.md` "Plan 04" manual script: enter a jar (`/jar admin enter`), build a few
   blocks and place a chest with items, leave; confirm (debug log line
   `snapshot saved cell=<n> sections=<k> block_entities=<m>`) that the file was written; restart
   the server, enter again — the build is intact (this checks the real chunks);
   `/jar selftest` still green while a player is inside (scanner active) and the tick EMA printed
   by `budget_stats` stays under the configured budget.

Report: per requirement done/deviation; the `set_block_entity_nbt` coordinate finding (E3) with
the quoted host lines; numbers for G; skill gaps.
