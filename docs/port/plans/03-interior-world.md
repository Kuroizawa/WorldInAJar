# Plan 03 — interior world: creation, generator-built cells, sessions, enter/exit, admin commands

**Goal.** The shared void interior world exists on every start, each jar's cell is materialized by
the plugin's chunk generator the first time its chunks are generated, players can be moved in and
out through an internal API, sessions survive restarts, and `/jar exit`, `/jar admin info|enter|
exit` work. Snapshots/blueprint *content* come in plan 04 — this plan builds only the barrier
shell, but with the extension point plan 04 needs.

**Read first:** `AGENTS.md`; workflow skill; `pumpkin-plugin-dev` skill + references
`lifecycle-events.md`, `world-blocks-entities.md` (whole files); `docs/port/PARITY.md` (D1–D4, D9,
D11); *spec02* = `docs/port/java-spec/02-interior-commands-recall.md` §2, §3 (all), §4.2 (`exit`),
§4.3 (`admin`), §11; *spec01* §1 (`CellLayout`), §7 (`InteriorBoundary`); research note
`docs/port/research/pumpkin-chunk-loading.md` (sections "Recommended approach" and "Limitations").

**Why this differs from Java (do not "fix" it back):** on Pumpkin chunks are loaded only around
players; writes to unloaded chunks vanish and reads return air; nothing can force-load a chunk.
So there is no build job, no bedrock readiness marker, no repair job, no chunk tickets, no
operation queue (spec02 §3.5–§3.8 are **not** ported except where listed below). A cell is "ready"
as soon as its record exists, because the generator produces it on demand.

**Scope.** `src/interior/**`, `src/commands/{exit,admin}.rs` (replace stubs), `src/tick` (append
phases), `src/state.rs`, `src/text.rs` (`msg`), `crates/wiaj-core` (pure helpers + tests),
`docs/TESTING.md`.

## Requirements

### A. Pure helpers in `wiaj-core` (with unit tests)
**A1. Inverse layout.** `layout::index_at(x: i32, z: i32, pitch: i32) -> Option<i32>`: the cell
index whose pitch-sized square (`[minX, minX+pitch) × [minZ, minZ+pitch)`, origin from
`CellLayout::cell(index, stride, gap, base_y)` — remember `pitch = stride + gap`, spec01 §1.1)
contains the block column, or `None` for coordinates the layout never uses (negative ones, if
the layout is non-negative). Derive it from the ring walk of §1.1 in closed form (O(1), no
loop over indices). Test: for every index in `0..5000` and for the 4 corners + centre of its
square, `index_at` returns that index; for 10 000 fixed-seed pseudo-random columns,
`index_at(x,z) = Some(i)` implies the column lies in cell `i`'s square.
**A2. Interior geometry.** `interior_geo.rs`: `struct CellGeo { min: [i32;3], scale: i32,
assembly: JarAssembly }` built from a `JarRecord` + `Config`; methods
`contains(x,y,z: f64) -> bool` (spec02 §3.4 `contains`, same inclusive/exclusive bounds),
`block_bounds() -> ([i32;3],[i32;3])`, `chunk_range() -> (cx0, cz0, cx1, cz1)` (spec02 §3.7
`interiorChunks`), `entry_location(door info, player_yaw, player_pitch) -> [f64;5]` (spec02
§3.9.3, both branches, exact constants `1.1`, `margin = 2`, `0.5`), `exit_location(...)` (spec02
§3.9.4 step 3, constants `0.5, 0.2, 0.5`, `1.5`; yaw 0, pitch 0), `is_exit_wall(...)` if spec02
§3.4 defines it there. Tests with concrete numbers for a 1-cell jar on each of the 4 door faces
and for a 2×1×2 assembly with the door on a non-origin cell.
**A3. Shell fill plan.** `shell.rs`: `fn shell_fills(geo: &CellGeo, chunk_x: i32, chunk_z: i32,
min_y: i32, max_y: i32) -> Vec<Fill>` where `Fill { min: [i32;3], max: [i32;3] }` are inclusive
**world-block** cuboids clipped to the chunk column and to `[min_y, max_y]`, whose union is exactly
the set of blocks in that chunk for which `InteriorBoundary::is_barrier` is true (spec01 §7.1).
Strategy: one slab per exposed cell face (neighbor cell absent in `assembly`), plus per-block
checks only on the frame (outermost ring) of *joined* faces to catch concave corners; merge
adjacent single blocks into runs. Empty vec when the chunk does not touch the jar.
Test (property): for 200 fixed-seed random assemblies (1–6 parts, coordinates 0..3, scale 5 and
16) and every chunk touching them, rasterizing the fills equals brute-force `is_barrier` over the
bounding box; additionally fills never overlap more than 4× the brute-force count (sanity bound
on wasted host calls) and a single-cell jar at scale 32 fully inside one chunk group yields ≤ 6
fills per chunk.
**A4. Session model.** `sessions.rs`: `struct Sessions` = `HashMap<PlayerId, Session { jar:
JarId, pos: [f64;3], yaw: f32, pitch: f32, pending_until: Option<u64> }>` with JSON codec
(`{"version":1,"sessions":[...]}`), `take_dirty`, `occupants_of(jar) -> impl Iterator`, and a
reverse index `jar → Vec<PlayerId>` kept in sync (tests: codec round-trip, index consistency
after insert/move/remove).

### B. World and generator (`src/interior/world.rs`, `generator.rs`)
**B1. Startup.** In `on_load` after the repository is loaded and **before** events/commands:
`create_world(config.interior.world, Dimension::Overworld)`, register the generator
(`GeneratorManager::register`), `world.set_chunk_generator(id)`. The skill marks calling these
inside `on_load` as UNVERIFIED: if either call fails or the world cannot be fetched afterwards
with `server.get_world_by_name`, retry in the tick loop every 20 ticks (phase "ensure interior
world"), logging one `warn!` per attempt; until it succeeds `interior::ready()` is false and every
entry path answers `§cThe jar world is not ready yet. Please wait.` (reuse the Java message of
spec `03` §A.31 step 1). Store only the world **name**; fetch the handle per use.
**B2. World settings.** Apply what spec02 §3.3 applies and Pumpkin allows: weather cleared
(`set_raining(false)`, `set_thundering(false)`). Game rules are global on Pumpkin (PARITY D9):
do **not** change mob-spawning or weather-cycle rules; if `interior.mob-spawning` is `false` log
once: `interior.mob-spawning=false cannot be applied per world on Pumpkin; ignoring.`
**B3. Generator.** `impl ChunkGenerator`: only `generate_noise` does work; the other phases are
empty. Steps for a chunk `(cx, cz)`:
1. Read the world's vertical range from the buffer (`min_y()`, `height()`); never assume 320.
2. Compute the ≤ 4 layout cell indices the chunk's 4 corner columns map to (`index_at`),
   deduplicated.
3. Under the `repo` lock: for each index, find the jar using it (add an index `cell → JarId` to
   `JarRepository` in `wiaj-core`, maintained by all mutators, tested) and build its `CellGeo`
   (clone what is needed; release the lock **before** touching the buffer).
4. For each geo: `shell_fills(...)` → `buffer.fill_cuboid(local coords, barrier_state)`.
   Convert to chunk-local `u8` x/z with checked conversions; skip a fill on any conversion
   failure (log `debug!`), never panic.
5. Call the extension hook `content::generate(&geo, jar_id, cx, cz, &mut buffer)` — an empty
   function in `src/interior/content.rs` for now (plan 04 fills it). It runs **after** the shell
   and must not overwrite shell blocks (document the contract).
The barrier state id is resolved once (`resolve_block_state("minecraft:barrier", &[])` — pass an
**empty** property list; the skill documents a server crash with unknown properties) and cached
in an `AtomicU32`; if resolution fails the generator logs `error!` once and generates nothing.
The generator may run **re-entrantly inside one of our own host calls** (a teleport that triggers
generation): it takes only the `repo` lock, briefly, and nothing else in the plugin may hold
`repo` across a host call (workflow R2). State this in a comment at the top of `generator.rs`.
**B4. No marker blocks.** Do not place the bedrock markers of spec02 §3.5.

### C. Sessions and movement (`src/interior/sessions.rs`, `service.rs`)
**C1. Teleports.** All plugin teleports go through `interior::policy::teleport(player, world_name,
[x,y,z], yaw, pitch) -> bool`, the port of `TeleportPolicy` (spec02 §2): it marks the player in a
`HashSet<PlayerId>` "plugin teleport in flight" (cleared by the tick loop 40 ticks later or when
the arrival is observed) so the isolation guard of a later plan can let it pass, and performs the
move with the **detached** `player.teleport(pos, yaw, pitch, world)` — never `teleport_world`
(possible deadlock with our own generator, see skill). Returns false if the target world handle
cannot be fetched.
**C2. `enter(player, jar) / force_enter(player, jar)`** per spec02 §3.9.1/§3.9.2 with
`ensureBuilt` replaced by `interior::ready() && !repo.is_poisoned()`. The session is inserted
**before** the teleport with `pending_until = now + 100 ticks`; `apply_environment` (C5) runs when
the arrival is confirmed (C4), not immediately.
**C3. `exit(player) -> ExitResult { Exited, NotInside, Clogged }`** per spec02 §3.9.4, including
`is_clogged` (spec02 §3.9.4): door block must be glass and the block in front must not block the
portal per `DoorwayCollision::blocks_portal` using the collision shapes from `get_block_state`
(one call, allowed here — not a loop). R3 applies: if the outside chunk of the door is not loaded
(`get_chunk` is `None`) treat the door as **not** clogged-by-collision but still require
`jar.placed()`; document this deviation (Java force-loads the chunk).
**C4. Session sync phase** (tick phase, every **5** ticks, budgeted): the port of `syncSession` /
`pruneSessions` (spec02 §3.9.5–§3.9.6) driven by polling instead of move events.
`get_all_players` is fetched once per run (shared with later phases through `TickState.players`
cache: `Vec<(PlayerId, name, world_name, [f64;3], yaw, pitch)>` refreshed at most once per tick
by whichever phase needs it first). For every player currently in the interior world: resolve the
jar by `index_at(x,z)` → repo → `CellGeo::contains` (O(1); not the Java linear scan), update the
session and its stored position; players in the interior world belonging to **no** jar keep no
session (plan 06 decides what to do with them). For session entries whose player is online but
not in the interior world: if `pending_until` is in the future keep, else remove + `reset_environment`.
Offline players keep their session (that is the persisted rejoin data).
**C5. Environment** per spec02 §3.9 `applyEnvironment` / `resetEnvironment` using the per-player
weather/time APIs of the skill; re-applied at most once per 100 ticks per player (the Java code
re-applies on every sync; the offset drifts negligibly — keep it cheap).
**C6. Persistence.** `sessions.json` via the storage layer of plan 02 (same atomic + debounce
rules; corrupt file → quarantine and start empty — sessions are recoverable from positions).
**C7. Rejoin.** On `PlayerJoinEvent`: if the player has a session → `run_later(10,
Job::RestoreSession(player))`. The job: jar still exists and `interior::ready()` → `policy::teleport`
to the saved position (pending window as in C2) when `CellGeo::contains(saved pos)`, else to
`entry_location`; jar gone → teleport to nowhere, just remove the session and send
`§cThe jar you were in no longer exists.` (new message; add to `msg`). If not ready yet, retry
every 20 ticks up to 10 times.
On `PlayerLeaveEvent`: store the latest polled position into the session (do not remove it).
**C8. Queries for other modules:** `occupants(jar) -> Vec<(PlayerId, String)>` (online players
with a confirmed session in that jar), `session_jar(player) -> Option<JarId>`, `is_inside(player)`.
**C9. `destroy(jar)`** (spec02 §3.8.7/§3.8.8 semantics, adapted): evict every online occupant to
the door-front position when the jar is placed and the outside world exists, else to the default
world's spawn (`get_spawn_location` of the first world), send them the Java message if the spec
defines one; remove sessions of offline occupants; call `content::forget(jar)` (empty hook for
plan 04). The cell index is never reused; no blocks are wiped.

### D. Commands
**D1.** `/jar exit` per spec02 §4.2 (all three results and messages verbatim).
**D2.** `/jar admin info | enter <jar id or name> | exit` per spec02 §4.3, including lookup by
UUID then by persistent name, suggestions for `enter` (jar names + ids, prefix-filtered, capped at
50), messages verbatim. `admin exit` = Java "force-exit the interior world" behavior.
**D3.** Extend `reload_hooks()`: re-read `interior.*` keys that are safe live (`base-y`,
`cell-gap`, `allocation-stride` are **not** safe — changing them relocates every cell; if they
differ from the values the world was started with, keep the old values, and log
`error!("interior.{key} cannot be changed while jars exist; restart with the old value or delete
all jars")`). Persist the three values the world was first created with in `jars.json`'s
top-level object (`"layout": {"stride":..,"gap":..,"base_y":..}` — add to the `wiaj-core` codec
with tests; on load, a mismatch with config when at least one jar exists → the stored values win
and the same `error!` is logged). This closes the Java data-loss trap described in spec02 §11.

### E. Selftest additions
`interior_world_exists` (world fetchable by name; dimension string logged), `generator_registered`,
`barrier_state_resolved`, `index_at_matches_layout` (spot check through the real config values),
`shell_plan_single_cell` (fills for a scale-32 jar at cell 0 are non-empty and inside the build
height reported by the world: `get_min_y`), `sessions_roundtrip` (in-memory codec),
`policy_teleport_without_player` is **not** possible — instead log
`SELFTEST SKIP player_paths (needs a client)` once.
Multi-tick check `interior_ready_within_60_ticks`.

### F. Performance requirements (verify by reasoning and state in the report)
- Session sync with 0 interior players costs exactly one `get_all_players` per 5 ticks plus one
  world-name read per player; no per-jar work.
- The generator performs at most `6 × cells-in-chunk + frame runs` `fill_cuboid` calls per chunk
  and zero allocation proportional to `scale³`.
- No code path iterates all jars per tick.

## Acceptance
1. `scripts/dev.sh test` green; `cargo build --release` zero warnings.
2. `SMOKE_COMMANDS=$'jar selftest\njar admin info\njar admin enter nothing\njar exit' scripts/dev.sh smoke 15`
   green, `SELFTEST DONE … fail=0`; run it twice (second run exercises world re-creation with an
   existing folder).
3. `ls run/world/` shows the interior world folder after the run (name = `interior.world`).
4. `docs/TESTING.md` "Plan 03" manual script: `/jar create` → (plan 04/05 will add placing; for
   now) `/jar admin enter <id>` lands on a barrier floor inside a closed barrier box of
   `(scale-2)³` free space, F3 shows the interior world, walking against each wall is blocked,
   `/jar admin exit` returns; quitting inside and rejoining puts the player back at the same spot;
   restarting the server while inside and rejoining also does; entering with a second account
   shows both as occupants in `/jar admin info`.

Report: per requirement done/deviation; whether `create_world`/`set_chunk_generator` succeeded
directly in `on_load` or needed the tick retry (quote the log); the reasoning for F; skill gaps.
