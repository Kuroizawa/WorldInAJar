# Performance of World in a Jar 1.1.0

What the plugin costs per server tick, **measured** with its own per-phase timing under the
headless bot client (plan 13 F). Server: `run/pumpkin` nightly `0.2.2+26.3-26.63` (commit
`f8a6960`), view distance 6, 20 ticks/s, a developer machine (Linux, release builds).

## How it was measured

- The plugin runs **one** repeating task (`tick::on_tick`). Around every phase it reads the
  monotonic clock; `/jar selftest phases` prints and resets the window since the previous call:
  - `SELFTEST INFO phase_times: ticks=<n> total=<avg µs> <phase>=<avg µs> …`
  - `SELFTEST INFO phase_max_us: total=<max µs> <phase>=<max µs> …`
  - `SELFTEST INFO counters: ticks=<n> packets/tick=<x> host_calls/tick=<y>` (new in 1.0.0)
  - `SELFTEST INFO final_pass: count=… total_us=… max_us=…` (the designed exception below)
- `total` is the wall-clock time of the whole plugin tick (all phases, the timing included); it
  does **not** include event handlers (they run outside the task) or what the host does with
  the calls the plugin makes in other threads.
- The scenarios `perf_idle`, `perf_jar_inside`, `perf_ten_jars`, `perf_two_bots` (+ `.bot2`) and
  `perf_materialize` (`tools/wiaj-bot/scenarios/`) drive the cases; each prints one window per
  phase of the case and asserts that `exceeds budget` never appears in the log. The numbers
  below are from three full runs of 1.1.0 (`BOT_PORT=25620 scripts/bot-test.sh`, all 39 scenarios each, 38 played, `dh_real` skipped):
  the average columns give the range of the three runs' averages, the maximum columns the range
  of the three runs' single worst ticks. The *top phases* are from run 1.
- **Measured**: `total`, the per-phase averages and maxima, ticks, `packets/tick` (packets the
  preview layer queued for sending), `host_calls/tick`.
- **Derived / not measured**: `host_calls/tick` counts only the calls of the preview and mirror
  layers (the two that count them); the other phases' host calls are inside their phase times.
  A host call costs about 1 µs for reads (`get_position`, `get_block_state_id`: 0.1–1 µs) and
  10–50 µs for writes/teleports (earlier selftest measurements, `docs/TESTING.md` plans 04, 10);
  those unit costs are measurements of single calls made in earlier steps, not of this run.
- The bot never moves faster than a normal player and has no physics, so the walking windows are
  a lower bound for what real clients cause.

## The numbers

Targets: the average plugin tick below **1 ms**; a non-exceptional worst tick below the
configured budget (`performance.max-millis-per-tick` = 2 ms).

| Scenario | Window | Ticks | Avg tick (µs) | Top phases (avg µs) | Worst tick (ms) | Top phases (worst µs) | Packets/tick | Counted host calls/tick |
|---|---|---|---|---|---|---|---|---|
| perf_idle | connected idle player, no jars, setup | 85 | 20–26 | sync_sessions 8, ensure_world 3, voice 1 | 0.1 | sync_sessions 89, voice 60 | 0 | 0 |
| perf_idle | idle 20 s | 400 | 16–22 | sync_sessions 7, ensure_world 3, voice 1 | 0.1 | sync_sessions 83, voice 60 | 0 | 0 |
| perf_jar_inside | enter, build 9×9×5 + 3×3×3, settle | 134 | 386–409 | scanner 288, interior_sample 28, materialize 5 | 2.3–2.4 | scanner 1528, interior_sample 1420 | 6.4 | 59–60 |
| perf_jar_inside | one player inside a built jar, standing 20 s | 401 | 226–251 | scanner 168, walkthrough 26, mirrors 13 | 0.9–1.5 | content_flush 792, scanner 584 | 0 | 0 |
| perf_jar_inside | the same, walking | 203 | 181–244 | scanner 163, walkthrough 26, integrity 9 | 0.6–1.0 | scanner 631 | 0 | 0 |
| perf_ten_jars | placing 10 jars, 3 with builds (enter, build, leave) | 350 | 444–501 | scanner 156, outside_capture 107, materialize ~100 | 3.0–5.2 | preview_sample 1906, interior_sample 1703 (materialize ≤ 0.45) | 7.2 | 480–488 |
| perf_ten_jars | player next to 10 jars (3 built), standing 20 s | 400 | 67–78 | walkthrough 24, integrity 16, mobs 14 | 0.2–0.4 | integrity 107 | 0 | 0 |
| perf_ten_jars | walking along the row | 604 | 66–78 | walkthrough 30, integrity 18, mobs 14 | 0.2 | walkthrough 134 | 0 | 0 |
| perf_two_bots | second player enters, builds, a cow is mirrored | 185 | 600–659 | scanner 185, mirrors 251 | 9.9–13.6 | mirrors 9952, interior_sample 1472 | 6.8 | 133–134 |
| perf_two_bots | one inside + one outside, mirrors, standing 20 s | 400 | 350–376 | scanner 134, mirrors 99 | 2.0–9.9 | interior_sample 1883, outside_capture 1596 (one run: a mirror teleport, 9.9) | 0.01 | 82–95 |
| perf_two_bots | both walking (mirrors move every tick) | 205 | 755–831 | mirrors 596, scanner 120 | 10.0–10.2 | mirrors 9957, interior_sample 1756 | 0 | 118–129 |
| perf_materialize | placing and attaching 8 jars (3×3×1), combining in the background | 758 | 136–146 | jobs 36, outside_capture 32 | 4.4–9.6 | jobs 4017–9251 (not analysed, see below), outside_capture 1638 | 0.03 | 101 |
| perf_materialize | **first entry** into the 3×3×1 jar, 15 s | 305 | 594–639 | scanner 447, interior_sample 88, materialize ~10 | 2.8–3.4 | interior_sample 2513, content_flush 2228 (materialize ≤ 0.35) | 4.3 | 33–34 |
| perf_materialize | the same jar, steady 10 s | 202 | 530–533 | scanner 427, walkthrough 32 | 3.4–4.1 | content_flush 2918, scanner 1332 | 0 | 0 |

Result: **every average is below 1 ms** (largest: 0.83 ms with two players walking next to and
inside one jar with mirrors; 0.66 ms for the first entry into a 9-cell jar). An idle server with
a connected player costs about 20 µs per tick, ten jars next to a player about 70 µs.

## Worst ticks: designed exceptions and what remains

Single ticks above the 2 ms budget exist; all of them are in windows where something is created
or loaded, none in a steady state with nothing changing:

| Worst tick | Where | Why / status |
|---|---|---|
| `materialize` 4–16 ms → **≤ 0.45 ms** | (before plan 14) a player arrives in a cell whose chunks are not written yet, `perf_ten_jars` building | **Explained and fixed (plan 14 E2).** The 10–16 ms were not the chunk writes (those stay inside the 6 ms priority slice, `PRIORITY_SLICE`) but the debounced save of the materialization maps (`flush`), which still called `fsync` on the game thread (the step-13 fix had covered the snapshot and outside caches, not this file): timing every sub-step of the phase showed `flush` at 9.96–10.1 ms on three ticks 63 ticks apart (the debounce), everything else under 1.5 ms. The debounced save is now `write_atomic_bytes_unsynced` (still atomic: `.tmp` + rename); forced flushes (shutdown, reload) still fsync. Worst `materialize` tick afterwards: 0.44 ms (`perf_ten_jars`), 0.34 ms (`perf_materialize`, `perf_two_bots`). |
| `final_pass` 6–9 ms (3 per 10-jar build) | the last occupant leaves a jar: the snapshot is finalized in one go because the chunks are gone one tick later | **Designed** (`final_pass:` lines; excluded from the overrun accounting). |
| `mirrors` 5–10 ms (two players walking) | the `teleport` of a moving mirror | **Explained; the cause is the host, not the plugin (plan 14 E2).** Timing around every call of a walking mirror: a trivial host call (`get_id`) costs 0.6 µs on average (max 13 µs) right next to the `teleport`, which costs 319 µs on average over 475 moves, with 33 of them above 1 ms and a worst of 6.1 ms (the host runs it through its blocking pump and broadcasts the position packet to the chunk synchronously). The entity query and the property calls stay below 1 ms each. A moving mirror costs **7 counted host calls** per tick (anchored query 3 + handle lookup 1 + world 1 + teleport 2, one more `set_rotation` when the heading changes: 8 at most), within the limit of 8; one teleport per moving mirror per tick is the minimum for smooth movement. Per tick the worst `mirrors` phase of `perf_two_bots` is about 10 ms with 2–3 teleports in one tick; the average stays at 0.23–0.53 ms. Creation of a mirror (spawn plus about a dozen property calls) remains limited to one per tick. |
| `jobs` 4–9 ms (`perf_materialize` setup) | the background combine/attach jobs of eight jars | **Not analysed in plan 14**: 3.4 ms in the 1.0.0 measurement, 4.0–9.3 ms in the three runs of this release (single ticks, never in a steady state; the phase commits structural operations). Open item. |
| `outside_capture` 1.5–2 ms, `interior_sample` 1.5–1.9 ms, `content_flush` 0.9–2.9 ms, `preview_sample` 1.9 ms | one unit of work of the scene/capture/sample/flush phase right after a change | Each phase takes at most one unit per tick (`snapshot_reads`, one file write); a unit is 1–3 ms when a whole 32³ interior changed at once (the bot builds with `/fill`). Within 1.5× the budget. |

## What was changed because of these measurements

Measured before the change (one full run on the previous commit plus the new scenarios):

| Case | Before | After |
|---|---|---|
| one player inside a jar, steady | avg 515–535 µs (scanner 295–452) | avg 233–265 µs (scanner 158) |
| two players, jar + mirrors, steady | avg 1125–1525 µs (> 1 ms) | avg 334–373 µs standing, 717–797 µs walking |
| worst tick of the debounced saves | `storage_flush` 3.8–9.8 ms, `content_flush` 4.3–11.4 ms, `outside_capture` 10 ms | `storage_flush` ≤ 0.5 ms, `content_flush` ≤ 2.9 ms, `outside_capture` ≤ 2.0 ms |

1. **Interior scanner backoff** (`interior/scanner.rs`): the round-robin re-read of an occupied
   interior now waits 10, 20, 30, then at most 40 ticks (2 s) between complete passes that found
   no change. Edits by players (`BlockPlace`/`BlockBreak` → hot sections) and a pass in progress
   are never delayed and reset the backoff; only changes the world makes by itself (fluids,
   pistons, falling blocks) can take up to 2 s to reach the snapshot.
2. **No fsync on the game thread for debounced saves** (`jars.json`, `deferred.json`, cell
   snapshots, outside caches): the write is still atomic (`.tmp` + rename), so a crash of the
   server process cannot damage a file; only a power loss right after a write can lose it. Forced
   flushes (shutdown, `/jar reload`, recall, structural operations) still fsync.
3. **One mirror creation per tick** (`preview/mirrors.rs`); the next one follows on the next tick. This did not lower the worst tick of a single creation.
4. **No fsync for the debounced save of the materialization maps** (`interior/materialize.rs`, plan 14 E2): the 10–16 ms materialization outlier. Same rule as item 2.
5. **Plan 14 integrations** cost nothing while the other plugin is absent: the `voice` and `dh` phases average about 1 µs per tick (a probe every 200 ticks, worst 50–60 µs for that tick); with PumpkinVoice connected, `voice` builds a table only on a topology change (never per audio frame).

## Reading the numbers in your own server

Run `/jar selftest phases` as an admin (or from the console) twice, some minutes apart: the
second call prints the window in between. `Tick loop EMA (…) exceeds budget` is logged by the
plugin itself when its smoothed tick time stays above `performance.max-millis-per-tick`.
Lower `preview.exterior.max-blocks`, `preview.interior.max-blocks` or
`performance.snapshot-reads-per-tick` to trade preview detail for tick time.
