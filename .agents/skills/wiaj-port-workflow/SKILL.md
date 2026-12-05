---
name: wiaj-port-workflow
description: Mandatory working rules for porting World in a Jar from Java (Paper) to a Pumpkin WASM plugin in this repository — read before starting any task here.
---

# World in a Jar port — workflow and rules

## 1. What you are given
- A plan file `docs/port/plans/NN-*.md`. It is the specification. Implement **every** numbered
  requirement; a requirement you skip is a bug. If a requirement is impossible, do not silently
  drop it: implement the closest safe behavior and list it under "Deviations" in your final report.
- Java behavioral specs `docs/port/java-spec/*.md`. Plans cite sections like `spec01 §6.1`
  (= `docs/port/java-spec/01-core-geometry-and-data.md`, heading 6.1). **Read the cited sections
  in full before coding**; they contain the exact algorithms, constants and message strings.
  When the spec is unclear, open the Java file it cites under
  `~/IdeaProjects/WorldInAJar/src/main/java/worldInAJar/`. Java is the
  tie-breaker for behavior; the plan is the tie-breaker for anything Pumpkin-specific.
- `docs/port/PARITY.md` decisions D1–D11. They override the Java design where they conflict.

## 2. Order of work for every task
1. Read: this file, `pumpkin-plugin-dev` skill (+ the reference files it tells you to read for
   your topic), `PARITY.md`, the plan, the cited spec sections.
2. Check signatures you are about to use in `.reference/pumpkin/crates/pumpkin-plugin-api/src`
   and `.reference/pumpkin/crates/pumpkin-plugin-wit/v0.1/*.wit` (**v0.1 only**). Never invent a
   function. If the compiler says a method does not exist, find the real one in the WIT file.
3. Put logic that does not need a host call into `crates/wiaj-core` with unit tests.
4. Implement the plugin glue in `src/`.
5. `scripts/dev.sh test` → `cargo build --release` (zero warnings) → `scripts/dev.sh smoke`
   with the selftest commands the plan lists → `scripts/bot-test.sh` (all scenarios). Fix until
   all are green.
6. Do **not** run `git commit`, `git push`, `git stash` or `git checkout`: leave your changes in
   the working tree; the project owner commits after review.
7. Final report: what was implemented (per requirement number), deviations, anything that could
   not be verified without a real Minecraft client (there is none available to you).

## 3. Hard rules (violations make the server unstable)
- **R1 No panics.** A panic or wasm trap kills the plugin until restart. Forbidden in non-test
  code: `unwrap`, `expect`, `panic!`, `unreachable!`, `todo!`, slice/array indexing with `[]` on
  non-constant indices, `as` casts that can truncate without a prior bounds check, integer
  overflow in arithmetic on untrusted values (use `checked_*`/`saturating_*`/`i64`). Use
  `Result`/`Option` and log + skip. The crate roots carry
  `#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::indexing_slicing)]`
  — keep it, do not `allow` around it except inside `#[cfg(test)]`.
- **R2 Host calls can fail and can re-enter.** Never hold a `Mutex`/`RwLock` guard across a
  host call (anything on `Server`, `World`, `Player`, `Entity`, `ItemStack`, `Gui`, `Context`,
  `send_packet`, scheduling…). Pattern: lock → copy what you need out → unlock → host calls →
  lock → write results back. Global state lives in one `static STATE: OnceLock<Plugin State>`
  with fine-grained `Mutex`es; handlers may be re-entered while a host call is in flight, so
  every handler must tolerate state having changed after each host call.
- **R3 Never touch unloaded chunks.** Before reading/writing blocks of a region, check
  `world.get_chunk(cx, cz).is_some()` for its chunks (cache the answer for the current tick
  only). Reads of unloaded chunks return air and writes vanish — both are silent data corruption.
  Never store a chunk handle across ticks.
- **R4 Budget everything.** No handler or task may do unbounded work. Any loop over blocks,
  players × jars, packets or files larger than a small constant goes through the tick scheduler
  (`src/tick/`), sliced by an operation count **and** a time check (`Instant::now()` every N
  operations) with the limits from config. Target: the plugin's whole tick stays under 2 ms on
  an idle server and under the configured budget under load.
- **R5 Minimize host calls.** Each call crosses the WASM boundary. Cache block-state ids
  (`resolve_block_state`) and per-state facts (is air, is full opaque cube, has block entity) in
  plain `Vec`s indexed by state id; read with `get_block_state_id` (cheap), never
  `get_block_state` in loops; fetch `get_all_players` at most once per tick and pass the list
  down; never call the host from inside a sort/comparison/closure hot path.
- **R6 Do not register expensive events.** `player-move-event`, `packet-sent-event`,
  `packet-received-event`, `server-tick-*` events are forbidden unless a plan explicitly says so.
  Use the single repeating tick task for polling.
- **R7 Exactly one repeating task.** Scheduling closures leak guest memory; delayed work is a
  queue inside the tick loop (`run_later(ticks, Job)`), not `schedule_delayed_task`.
- **R8 Persistence is atomic and debounced.** Write `file.tmp`, then rename over the target;
  coalesce saves to at most one per file per second, plus a forced flush in `on_unload`.
  A file that fails to parse must **never** be overwritten: rename it to `*.corrupt-<unix time>`
  and refuse to allocate new cells until an admin intervenes (log an error every load).
- **R9 No item is ever duplicated or lost.** Remove the source item only after the destination
  write succeeded; when a destination has no room, refuse the whole action with a message.
- **R10 User-visible strings are verbatim** from the specs' message catalogues, including `§`
  color codes (convert through the project's `text::legacy(&str) -> TextComponent` helper).
- **R11 Players may be Bedrock or gone.** `player.as_java()` can be `None` → skip packet
  features. Handles to players/worlds/entities are fetched fresh each tick by UUID/name; never
  cached across ticks.
- **R12 Stay inside your task.** Do not refactor unrelated modules, do not change public
  signatures used by other modules unless the plan says so, do not edit `docs/port/**`,
  `.agents/**`, `.reference/**`, `scripts/dev.sh` or `run/pumpkin.toml`.

## 4. Code layout (create modules as plans introduce them)
```
crates/wiaj-core/src/   geometry.rs layout.rs assembly.rs boundary.rs doorway.rs planner.rs
                        occlusion.rs record.rs repo.rs snapshot.rs config.rs lore.rs ...
src/lib.rs              Plugin impl, on_load wiring only
src/state.rs            global STATE and accessors
src/tick/               the single tick task, budgets, delayed-job queue
src/text.rs             legacy § → TextComponent, message catalogue (`msg::…` constants)
src/items.rs  src/commands/  src/interior/  src/listener/  src/preview/  src/spectator.rs ...
```
Naming: Rust module per Java service, same method names in snake_case where practical, so a
reviewer can diff behavior against the spec.

- **R13 Always the release profile.** Every cargo invocation uses `--release` (`scripts/dev.sh`
  already does): tests, clippy, builds. Never build the debug profile and never run `cargo clean`.

- **R14 Never kill processes by name.** `pkill`, `killall`, `pkill -f pumpkin` and the like are
  forbidden: other servers (the owner's playtest server, other agents' test servers) run on this
  machine. Stop only processes whose PID you started yourself (the scripts do this for you).

- **R15 Never write to `/tmp`.** `/tmp` is a RAM disk on this machine; build output, clones and
  server copies there exhaust memory (it has crashed the owner's machine). This includes any
  session "scratchpad" directory under `/tmp` that your harness offers — do not use it for
  anything larger than a few kilobytes of notes. Put every scratch file, clone, extra
  `CARGO_TARGET_DIR`, server copy and download under `~/.cache/wiaj-scratch/<your-task>/`
  (on disk) or under the repository's git-ignored `target/` directory, and delete what you no
  longer need when you finish.

- **R16 The server binary has no `--version`/`--help`.** `./pumpkin <any flag>` STARTS the
  server in the current directory. Never run the binary inside `run/` or `playtest/` to inspect
  it; read the version from an existing log, and start servers only through the scripts or in
  your own copy.

## 5. Testing
There is no human at a Minecraft client during your task, but there **is** a headless bot client:
- `scripts/bot-test.sh [scenario…]` builds the plugin from the working tree, starts a throwaway
  server (port 25600, fresh world, offline mode) and plays the `.scn` scenarios in
  `tools/wiaj-bot/scenarios/` as a real player (join, commands, walking, looking, sneaking,
  right-clicking block faces, digging, dropping, inventory clicks, respawn, relog), with
  PASS/FAIL assertions on chat, position, inventory, item entities and block changes. Read
  `docs/BOT_TESTING.md` for the scenario language, timing guidance and limits (one player per
  scenario, no physics, no anvil/chest windows). Only one bot run can be active at a time.
- **Every task that adds or changes player-facing behavior must add or extend a scenario for it
  and leave all existing scenarios passing.** A scenario that cannot express a step (see the
  limits) is listed in your report instead of being skipped silently.
- Everything testable as pure logic must still be in `wiaj-core` with unit tests (port the Java
  tests 1:1), and host-facing paths that need no player go into the console command
  `/jar selftest` (`SELFTEST OK|FAIL <name>` lines; smoke fails on any `SELFTEST FAIL`).
- Add a short "Manual test script" section to `docs/TESTING.md` for each task: numbered in-game
  steps a human will execute, with the expected result of each step — for what the bot cannot do.

## 6. Definition of done
All plan requirements implemented · unit tests ported and green · release build has zero
warnings · smoke green · no rule R1–R12 violated (grep your diff for `unwrap(`, `expect(`,
`[` indexing, `lock()` spans containing host calls) · manual test script written · working tree left uncommitted.
