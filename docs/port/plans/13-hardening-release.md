# Plan 13 — Distant Horizons, world identity, GourdPerms verification, hardening, release 1.0.0

**Goal.** Close the remaining gaps found during the port, verify the soft GourdPerms integration
for real, audit performance and robustness, and produce a releasable 1.0.0.

**Read first:** `AGENTS.md`; workflow skill (R1–R14, §5); `pumpkin-plugin-dev` skill (banners +
all references); `docs/port/PARITY.md` (whole file — you will update its status column at the
end), `docs/port/UPSTREAM.md` (checklist "staying on v0.1 against a master server"),
`docs/port/research/pumpkin-workarounds.md` §6 (Distant Horizons protocol recipe),
`docs/BOT_TESTING.md`, `docs/TESTING.md`; *spec02* §6 (DistantHorizonsIntegration), §11;
*spec03* §A.20, Part D. Host behavior: `.reference/pumpkin-master`.

## Requirements

### A. Distant Horizons integration (PARITY: ADAPTED) — `src/dh.rs`
Implement the recipe of `pumpkin-workarounds.md` §6: speak the DH server protocol on the
`distant_horizons:msg` plugin channel with `send_custom_payload` and
`PlayerCustomPayloadEvent` (verify on master that it fires in the play phase and what it
carries): answer the client's level-init / config messages so that while a player is in the
interior world the client's LOD render distance is capped at
`distant-horizons.interior-render-distance` (default 0) and restored on leaving (give the
interior world its own level key). Config section `distant-horizons` (`enabled`, default true;
`interior-render-distance`) becomes real (remove the "ignored" warning). The byte codec is pure
(`wiaj-core::dh_proto`) with golden tests taken from the research recipe; unknown protocol
versions or malformed payloads are ignored silently (never trap, never kick). Players without
the mod never receive anything (only reply after the client spoke first). Bot: add a scenario
where the bot sends the DH client hello on the channel and asserts the capped reply inside a jar
and the restore reply outside (add custom-payload send/observe steps to the bot).

### B. World identity
`get_name()` is `world` for the overworld, nether **and** end. Records, sightings, sessions
fallback, outside caches and every index key that stores a world name must store a **world key**
= `name` for custom worlds and `name + "|" + dimension` (from `get_dimension()`) for worlds whose
name is shared — implement one helper `world_key(&World) -> String` / `world_by_key(server, key)`
(iterate `get_all_worlds()` once, cached per tick) and migrate: a stored bare `world` name means
the overworld (`minecraft:overworld`). Pure parsing/formatting + tests in `wiaj-core`. Audit
every `get_world_by_name` / `get_name` call site and list them in the report. Events that carry
no world (piston, non-player break) stay world-blind — document in PARITY.
Bot: a scenario placing a jar in the nether (`/execute in minecraft:the_nether run tp`), entering,
exiting to the nether (not the overworld), and breaking it there.

### C. GourdPerms soft dependency — verified, not assumed
Build GourdPerms from `.reference/gourd-perms` for `wasm32-wasip2` in a scratch target dir
(its own Cargo project; if it does not build against this toolchain/server, report the exact
error and fall back to exercising the same code path with `player.set_permission` through a
selftest hook) and add a bot scenario run with GourdPerms loaded next to our plugin
(`scripts/bot-test.sh` gains an optional `# plugins: <path>` scenario header or env var to copy
extra `.wasm` files): a **non-op** bot is denied `/jar give` and `/jar list` (messages verbatim),
then the console grants `WorldInAJar:give` with `/gp user <bot> permission set WorldInAJar:give
true` and the bot can use `/jar give`; `WorldInAJar:admin` implies give/list/reload; revoking
`WorldInAJar:enter` (set false) blocks entering by right-click with the Java message. Also run
one normal scenario with GourdPerms **absent** to show nothing depends on it. Document in the
README how to grant each node with GourdPerms.

### D. Remaining behavior gaps
1. `onInventoryOpen` lore refresh (spec03 §A.20) if an inventory-open event with usable data
   fires on master; otherwise document.
2. Legacy 4-int `jar_parts` decoding (spec01 §13.5) behind `jar_parts_version`, with tests.
3. `/jar reload` re-applies every live-safe key (audit all `config()` readers that cache values).
4. A player whose jar was destroyed while they were offline gets the "no longer exists" message
   on rejoin and is moved to the jar's last anchor (plan 03 C7 / fix notes).
5. Session restore giving up after its retries must not strand the player at interior
   coordinates in the main world: move them to the fallback location with a message.
6. Replace-now items of `UPSTREAM.md` that are safe on master: re-test styled item names/lore
   (I7) with the bot's item reading and use real colors if they now survive; typed sounds are
   not needed. Leave `// UPSTREAM <id>` markers at every remaining workaround (grep-able).

### E. Robustness audit
1. Panic audit: `cargo clippy --release` clean with the deny list of the crate roots on both
   crates (fix the known pre-existing warnings); grep for arithmetic on untrusted values
   (coordinates from items/records/config) without checked/saturating ops and fix.
2. Lock audit: for every `with_*` accessor closure, verify no host call can occur inside (write
   a short table in the report: accessor → callers checked).
3. Trap audit against master: every host call listed in the skill as "traps" — confirm none is
   reachable; every use of entity/world/player handles is within the callback that obtained it.
4. Corrupt-file drill for each persisted file (`jars.json`, `sessions.json`, `deferred.json`,
   `spectators.json`, `pending_ops.json`, `mirrors.json`, a cell `.wjs`, an outside `.wjo`,
   materialization data): garbage content → quarantined, logged once, plugin keeps running,
   nothing overwritten; add as a selftest matrix.
5. Disk-full / write-failure path: `write_atomic` failure keeps the old file and re-arms dirty
   (unit-test with an injected failing writer in `wiaj-core` if the storage layer allows a
   trait seam; otherwise a selftest using an unwritable path).

### F. Performance audit (numbers go into `docs/PERFORMANCE.md`)
Using the per-phase timing (`/jar selftest phases`) under bot load: idle server; one player in a
jar; one player next to 10 placed jars with builds; two bots (inside + outside) with mirrors;
a 3×3×1 combined jar entered for the first time (materialization). For each: avg and max of the
whole tick and of the three most expensive phases, packets per tick, host calls per tick where
counted. Fix anything where the plugin's average tick exceeds 1 ms or a non-exceptional max
exceeds the configured budget; list designed exceptions (final snapshot pass, entry-time read).
Make `scripts/bot-test.sh` fail loudly when the bot or plugin build fails (it currently hides
it behind `tail`) and always rebuild when sources changed (remove the stale-fingerprint trap).

### G. Release
`README.md` (what it is, requirements: Pumpkin build ≥ commit `baf84cb` i.e. current
master/nightly, install, quick start, commands, permissions with the `WorldInAJar:` nodes and
GourdPerms examples, configuration reference for every key, differences from the Paper plugin —
generate that section from PARITY.md's ADAPTED/PARTIAL rows in user language —, known limits,
building from source, testing), `LICENSE` (same license as the Java project — check its repo;
if none is declared, do not invent one: leave it out and say so), `CHANGELOG.md`, version
`1.0.0` in both crates, `scripts/dev.sh release` producing
`release/world_in_a_jar-1.0.0.wasm` (git-ignored) plus a `release/pumpkin/` folder with the
description and notes mirroring the Java project's `release/` layout. Update `docs/port/PARITY.md`:
replace each status with the verified state and a pointer to the scenario/selftest that proves it
(or "manual"), and add a short "Verified with" header (server commit, date, test counts).

## Acceptance
`scripts/dev.sh test`, `cargo build --release` + `cargo clippy --release` (zero warnings),
smoke `jar selftest` twice, `BOT_PORT=25620 scripts/bot-test.sh` all scenarios three times with
a flake table (scenario × run). Report: per requirement done/deviation; audits' tables; the
performance numbers; what remains unverifiable without real clients.
