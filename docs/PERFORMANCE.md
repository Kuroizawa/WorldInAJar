# Performance of World in a Jar 1.0.0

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
  below are from three full runs (`BOT_PORT=25620 scripts/bot-test.sh`, all 30 scenarios each):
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
| perf_idle | connected idle player, no jars, setup | 85 | 19–30 | sync_sessions 11, ensure_world 4, mirrors 2 | 0.1–0.3 | sync_sessions 212, scanner 35 | 0 | 0 |
| perf_idle | idle 20 s | 401 | 17–23 | sync_sessions 7, ensure_world 3, mirrors 1 | 0.1–0.2 | sync_sessions 161, interior_sample 31 | 0 | 0 |
| perf_jar_inside | enter, build 9×9×5 + 3×3×3, settle | 135 | 398–491 | scanner 259, materialize 78, interior_sample 76 | 4.0–10.7 | materialize 9958, interior_sample 1498 | 6.4 | 59–60 |
| perf_jar_inside | one player inside a built jar, standing 20 s | 401 | 233–265 | scanner 158, walkthrough 35, mirrors 13 | 0.9–1.2 | content_flush 889, scanner 844 | 0 | 0 |
| perf_jar_inside | the same, walking | 203 | 250–282 | scanner 191, walkthrough 18, integrity 9 | 0.7–0.9 | scanner 844, interior_sample 176 | 0 | 0 |
| perf_ten_jars | placing 10 jars, 3 with builds (enter, build, leave) | 350 | 455–571 | scanner 154, outside_capture 115, materialize 106 | 4.7–16.3 | materialize 16167, preview_sample 1892 | 7.2 | 480–488 |
| perf_ten_jars | player next to 10 jars (3 built), standing 20 s | 401 | 62–74 | walkthrough 28, integrity 17, mobs 14 | 0.1–0.4 | walkthrough 247, integrity 127 | 0 | 0 |
| perf_ten_jars | walking along the row | 604 | 67–76 | walkthrough 28, integrity 18, mobs 14 | 0.2–0.4 | walkthrough 182, integrity 160 | 0 | 0 |
| perf_two_bots | second player enters, builds, a cow is mirrored | 185 | 539–671 | scanner 198, mirrors 162, preview_sample 44 | 9.9–11.0 | mirrors 9818, materialize 4129 | 6.8 | 133–134 |
| perf_two_bots | one inside + one outside, mirrors, standing 20 s | 400 | 334–373 | scanner 128, mirrors 105, interior_sample 44 | 1.3–9.6 | interior_sample 1890, outside_capture 1452 | 0.01 | 82–95 |
| perf_two_bots | both walking (mirrors move every tick) | 205 | 717–797 | mirrors 388, scanner 130, walkthrough 60 | 5.5–11.2 | mirrors 5348, outside_capture 1941 | 0 | 118–129 |
| perf_materialize | placing and attaching 8 jars (3×3×1), combining in the background | 759 | 139–149 | outside_capture 35, jobs 33, walkthrough 24 | 3.5–5.0 | jobs 3351, outside_capture 1601 | 0.03 | 101 |
| perf_materialize | **first entry** into the 3×3×1 jar, 15 s | 304 | 640–719 | scanner 441, interior_sample 59, materialize 37 | 4.1–10.1 | materialize 9857, content_flush 2111 | 4.3 | 33–34 |
| perf_materialize | the same jar, steady 10 s | 202 | 530–546 | scanner 430, walkthrough 30, content_flush 15 | 3.5–3.6 | content_flush 2942, scanner 614 | 0 | 0 |

Result: **every average is below 1 ms** (largest: 0.80 ms with two players walking next to and
inside one jar with mirrors; 0.72 ms for the first entry into a 9-cell jar). An idle server with
a connected player costs about 20 µs per tick, ten jars next to a player about 70 µs.

## Worst ticks: designed exceptions and what remains

Single ticks above the 2 ms budget exist; all of them are in windows where something is created
or loaded, none in a steady state with nothing changing:

| Worst tick | Where | Why / status |
|---|---|---|
| `materialize` 4–16 ms | a player arrives in a cell whose chunks are not written yet (first entry, attach, `perf_ten_jars` building) | **Designed**: the arriving player is frozen until their chunks are done, so the phase gets a 6 ms priority slice (`PRIORITY_SLICE`) instead of the shared budget; the 16 ms outlier (building ten jars in a row) overran the slice and was not analysed further. Spread over ticks otherwise. |
| `final_pass` 6–9 ms (3 per 10-jar build) | the last occupant leaves a jar: the snapshot is finalized in one go because the chunks are gone one tick later | **Designed** (`final_pass:` lines; excluded from the overrun accounting). |
| `mirrors` 5–10 ms | creation of a mirror (spawn + about a dozen property calls) and the entity query of a reconcile tick while both players walk | **Remains.** Creation is limited to one mirror per tick in this release (it keeps several creations from piling into one tick; the first creation itself still costs about 10 ms: the host's entity spawn plus the property calls). The 5 ms moves-tick (two players + a cow, walking) is a reconcile + 3 teleports and was not profiled further. Averages stay below 0.4 ms. |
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

## Reading the numbers in your own server

Run `/jar selftest phases` as an admin (or from the console) twice, some minutes apart: the
second call prints the window in between. `Tick loop EMA (…) exceeds budget` is logged by the
plugin itself when its smoothed tick time stays above `performance.max-millis-per-tick`.
Lower `preview.exterior.max-blocks`, `preview.interior.max-blocks` or
`performance.snapshot-reads-per-tick` to trade preview detail for tick time.
