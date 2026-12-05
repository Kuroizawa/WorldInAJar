# Plan 14 — soft integrations: PumpkinVoice (jar voice routing) and Distant Horizons support; containment-loop fixes

**Goal.** With the forked PumpkinVoice (addon API) installed, voice crosses jar glass by the rules
below; with the forked Distant Horizons support plugin installed, LODs are capped in the interior
world. Both are **soft**: with either plugin absent or too old, World in a Jar behaves exactly as
today (one info log line, zero work per tick). Also fix the containment-loop hazards found by the
research and two open issues from step 13.

**Read first:** `AGENTS.md`; workflow skill (R1–R16, §5 — note R15: never write to `/tmp`, use
`~/.cache/wiaj-scratch/step14/` or `target/`; R16: never run the `pumpkin` binary by
hand in `run/`/`playtest/`); `pumpkin-plugin-dev` skill (banners; IPC: `send_ipc_message` and its
error semantics — look up the exact Rust signature in `.reference/pumpkin` WIT `ipc.wit` and the
API crate; a missing recipient returns an error; IPC to another plugin re-enters the tick
serialization: never hold a lock across it);
`docs/port/research/third-party-integrations.md` **§2f in full** (the model, the 13-case table,
the nested-chain algorithm, compounding, loop test cases, the hazards list) and Part 1e;
the PumpkinVoice fork at `~/Documents/Github/PumpkinVoice` (branch `feat/addon-api`):
`docs/ADDON_API.md` (the wire protocol and semantics — authoritative), the client crate
`pumpkin-voice-api`, and the agent's "how World in a Jar would use it" sequences (repeated below);
the DH fork at `~/Documents/Github/pumpkin-plugins` (branch `feat/dh-world-policy-api`):
`tools/apis/distant-horizons-support-api/docs/index.md` and
`packages/distant-horizons-support-pumpkin/docs/world-policies.md`.
Existing code: `src/spectator*.rs`, `src/carrier.rs`, `src/interior/service.rs`,
`src/transfer/{items,players}.rs`, `src/listener/isolation.rs`, `src/preview/**`, `src/tick/mod.rs`,
`wiaj-core` (`item_track.rs` `would_cycle`, `interior_geo.rs`, `spectator_recovery.rs`).

## Owner decisions (binding)
1. Inside→holder: quiet and muffled ("as if under water"). Holder→inside: louder, from the
   ceiling, **no distance falloff** — the whole interior hears it equally.
2. Spectators speak and hear **from their body**, never from the camera: `FOLLOW_CARRIER` counts
   as inside the jar, `INSPECT_JAR` counts as outside (§2f case 7).
3. Nested jars **chain hop by hop**; muffle and quieting **compound per hop**; when a containment
   **loop** is detected, relaying is cut at the loop point (§2f algorithm; max depth 8; gain floor).
4. Everything else follows the §2f table as recommended there (placed jars relay within normal
   voice range of the glass; bystanders near a carrier off by default behind a config radius;
   ender chest / dropped / container / unknown = no relay; groups and whisper unchanged; sibling
   jars never cross-talk; exactly once per listener).

## Requirements

### A. Pure containment graph and route computation — `wiaj-core::containment`, `wiaj-core::voice_routes`
**A1. One containment model for the whole plugin.** `Containment` built from plain data:
bodies (`player → (world key, pos, zone jar | outside)`, corrected for spectators from the
recovery records — §2f "Model": never from `session_jar` for spectators), holders
(`jar → Player(inventory) | Placed{world, pos, zone of that block | outside} | None` — ender
chest, dropped, container, unknown all map to `None`), and jar geometry (zone bounds, ceiling Y).
API: `parent_of(node)`, `enclosing_jar(jar)`, `outward_chain(from) -> impl Iterator` with the
visited-set loop cut and depth 8, `would_cycle(inner, outer)`, `carried_by(player)`,
`placed_in(zone)`. Unit tests: all eight loop cases of §2f, functional-graph property (every
node has ≤ 1 parent), bounded iteration on a random graph with rings (fixed-seed fuzz, 2 000
graphs: every walk terminates in ≤ 8 steps and never yields a node twice).
**A2. Route table.** `voice_routes::compute(&Containment, &VoiceConfig) -> VoiceTable` =
zones, player entries (zone, `speak_from`/`listen_at` body overrides and `spectator_exempt` for
spectators), effects, and routes with stable ids per edge, hop, compounded gain and muffle level
exactly as the §2f algorithm and "Compounding" paragraph specify (outward `g_out^k`, muffle
`min(k,3)`; inward hop 1 gain 1.0 / muffle 0, each further hop ×0.7 and one more muffle level;
floor 0.05; depth 8). Deterministic ordering (sorted ids) so equal inputs give byte-equal tables.
`diff(old, new) -> Patch` producing upserts/removes by id. Tests: one test per row of the §2f
table that implies routes (cases 1, 2, 3, 4, 5, 7 both modes, 9, 10, 11), the two-level nest of
the PumpkinVoice report (expected five routes with the stated gains/effects), handover = upsert
under the same ids, empty table when no jar is occupied, table size caps (≤ 256 routes: when
exceeded keep the lowest hops first and log once).
**A3. Config** (`wiaj-core::Config`, with defaults, clamps, tests and commented entries in the
default file): `voice.enabled = true`, `voice.out-gain = 0.4` (0.05..=1), `voice.in-gain = 1.0`
(0.1..=1), `voice.in-boost = 1.3` (1..=2, used only where the voice plugin supports effects),
`voice.muffle = true`, `voice.carried-bystander-radius = 0.0` (0 = off, ≤ 16),
`voice.placed-range = 0.0` (0 = use the voice plugin's own distance), `voice.relay-whisper =
false`, `voice.max-depth = 8` (1..=8); `distant-horizons.enabled`,
`distant-horizons.interior-render-distance = 0` (now real; remove the "ignored" warning).

### B. PumpkinVoice client — `src/voice.rs`
**B1. Dependency.** Use the fork's client crate for the wire types:
`pumpkin-voice-api = { git = "https://github.com/Kuroizawa/PumpkinVoice", rev = "<the head commit
of feat/addon-api>" }` (read the rev from the local clone; it has no Pumpkin dependency). If the
crate cannot be used from our wasm build for any reason, mirror the minimal serde types in
`wiaj-core` with golden JSON tests taken from the fork's own golden files and say so.
**B2. Lifecycle** exactly as the API doc prescribes: on load (and every 200 ticks while not
connected) send `hello` to `pumpkin_voice`; an IPC error = not installed, an error reply = too
old → stay disabled, log once per state change, do nothing else. When connected and
`voice.enabled`: one full `set` with the computed table and a TTL, `heartbeat` on the interval
the doc recommends, `patch` with the generation counter on changes, full `set` again after
`no_state` / `gen_mismatch` / reconnect, `clear` on `on_unload` and when disabled by `/jar
reload`. Check `hello` capabilities: without the effects capability send routes without effects
and without boost (gain-only), as the doc describes.
**B3. Triggers** (recompute is pure and cheap, but only do it on change): mark the table dirty
from session changes, spectator start/stop/restore, holder changes in the sightings index
(pickup, drop, place, break, handover, death, quit/join, recall, combine/detach completion,
relocation) — find the existing single points where these are recorded and add one
`voice::mark_dirty()` call each; at most one recompute + send per tick (coalesce), in a tick
phase that does nothing when not connected or not dirty. Positions of *moving* things must not
require updates: use the API's follow/near selectors for carriers and bystanders; fixed positions
only for placed jars and spectator bodies.
**B4. No audio ever passes through this plugin**, no per-frame work, no new events registered.

### C. Distant Horizons client — `src/dh.rs`
Probe `DistantHorizonsSupportPumpkin` with `hello` (same connected/absent/old logic and retry
cadence as B2). When connected and enabled: `set_world_policy` for the interior world name with
`render_distance = distant-horizons.interior-render-distance` (and the fields the API doc says
make "0" fully effective) with a TTL, `renew` on the recommended interval, re-send when the reply
shows the DH plugin restarted, `clear_world_policy` on unload / disable. Pure message builders +
golden JSON tests (strings copied from the fork's docs/tests). Do **not** implement the DH
network protocol ourselves (the earlier plan-13 idea is cancelled): when the DH plugin is absent
there is simply no LOD capping, documented in README/PARITY.

### D. Containment-loop fixes in existing code (use A1 everywhere)
**D1.** Replace `transfer::items::enclosing_jar` and its callers with the `Containment` model so
that (a) inspecting jar J no longer blocks every jar-into-J transfer, (b) a `FOLLOW_CARRIER`
spectator's carried jars are attributed to the body's jar, (c) real rings are still refused.
**D2. Exiting a jar whose carrier stands inside that same jar** (and any longer ring): the exit
destination is computed through the outward chain; when the chain returns to the jar being left,
the player is not moved back into it — choose and document one safe behavior consistent with
the isolation guard (e.g. the exit is refused with the "door is clogged" message, as Java does
for carried jars without a carrier), covering right-click exit, walk-through, `/jar exit`,
`/jar admin exit`, eviction and session-restore fallbacks. Bot scenario for the self-carried case.
**D3.** `real_world_anchor` and the interior preview/mirrors for self-containing or ring
configurations: bounded, no self-mirroring (a jar's interior scene never renders itself as its
own outside; show the sealed scene instead), covered by a selftest on a synthetic ring.

### E. Open issues from step 13
**E1.** `spectate_inspect.scn` failed once in five runs with "block display … was spawned twice
(7 duplicate spawns)": the preview layer sent spawns for displays the client already had after an
inspect transition. Find the path (viewer state not cleared/duplicated across the spectator
world change + restore, or two scenes claiming the same viewer) and fix the root cause; add an
assertion to the scenario that no duplicate spawn occurs across enter/inspect/exit sequences.
**E2.** Performance outliers recorded in `docs/PERFORMANCE.md`: the unexplained 16 ms
materialization tick and the ~5 ms `mirrors` phase with two walking players. Instrument, explain,
and fix if the cause is ours (mirror movement should be ≤ 8 host calls per moving mirror); update
the document with new numbers.

### F. Tests
- Unit tests as listed in A; golden JSON for every message we send to either plugin.
- Selftests: `voice_absent_idle` and `dh_absent_idle` (not connected → zero IPC after the probe
  interval, zero per-tick work), `voice_table_synthetic` (builds a synthetic containment with a
  nest and a ring through the plugin path and prints the table), `containment_ring_safe`.
- Bot scenarios with the **forked plugins really loaded** (build them into `target/voice-plugin`
  and `target/dh-plugin` from the local clones; extend the `# plugins:` header mechanism of
  `scripts/bot-test.sh`; if the DH plugin's toolchain is not available in this environment,
  keep the DH scenario behind a clearly logged skip and test the client against a tiny fixture
  plugin of our own that implements the documented replies):
  `voice_routes.scn` — two bots: one carries a jar, the other enters it → the server log shows
  `hello` ok and a `set`/`patch` accepted by PumpkinVoice with the expected route count (add a
  debug command `/jar selftest voice` that prints the current table and the voice plugin's reply
  to a state query); handover/drop/place the jar → routes change accordingly; start
  `FOLLOW_CARRIER` → the spectator's player entry carries body overrides; unload order safety
  (scenario without the voice plugin produces no errors).
  If the fork's fake voice clients (kept at `~/.cache/wiaj-scratch/pumpkinvoice/`, if
  still present) can be reused with modest effort, add one end-to-end audio check: the carrier
  receives a location-type packet for the occupant's speech with the expected gain; otherwise
  say that audio delivery is verified only by PumpkinVoice's own tests.
- All existing scenarios stay green (three full runs; flake table).

### G. Docs
README (optional integrations: what each does, the forks/PR links —
https://github.com/hmdnnrmn/PumpkinVoice/pull/6 and
https://github.com/filiphsps/pumpkin-plugins/pull/224 — and that upstream releases without these
APIs are detected and ignored), the `voice.*` and `distant-horizons.*` config reference,
`docs/port/PARITY.md` rows (Distant Horizons → ADAPTED via the DH support plugin's API; new row
for voice), `docs/TESTING.md` manual script with the real Simple Voice Chat mod for every row of
the §2f table (who should hear whom, how it should sound), CHANGELOG, version 1.1.0.

## Acceptance
`scripts/dev.sh test`, `cargo build --release` + `cargo clippy --release` (zero warnings), smoke
`jar selftest` twice, `BOT_PORT=25620 scripts/bot-test.sh` all scenarios three times with a flake
table, `grep -rn "/tmp" scripts src tools` shows no new use of `/tmp`. Report: per requirement
done/deviation; the exact messages sent in each voice scenario (from the log); what was verified
with the real forked plugins loaded vs with fixtures; what needs a human with the voice mod / a
DH client; the chosen behavior for D2 and why.
