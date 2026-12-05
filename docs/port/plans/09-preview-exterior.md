# Plan 09 — exterior preview: the miniature of a jar's interior shown inside its glass

**Goal.** Players standing near a placed jar see its interior as tiny blocks inside the glass, plus
the portal face marker; the miniature follows changes made inside within a moment. This plan also
builds the reusable *virtual display layer* (client-side-only display entities sent per viewer as
raw packets) that plan 10 uses for the interior view. Occupant/outside-player/mob mirrors are
plan 10.

**Read first:** `AGENTS.md`; workflow skill (incl. §5 Testing — bot scenarios are mandatory);
`pumpkin-plugin-dev` skill + `packets-virtual-entities.md` (whole file: supported packets, the raw
metadata format and `MetaWriter`, entity type ids, metadata indices for Display/BlockDisplay,
entity-id guidance, Bedrock players) and `world-blocks-entities.md`; `docs/port/PARITY.md` (D2,
D4, D5); `docs/port/UPSTREAM.md` rows P1–P3 (packet sends are now non-blocking on master; more
than 64 MB queued for one player disconnects them — keep budgets);
*spec04* = `docs/port/java-spec/04-preview-system.md` §1–§3, §4 (data structures), §5–§7, §8
(8.1–8.4, 8.6 `renderable`/`exposed`/`sampleInterior`, 8.7, 8.8), §10.1–§10.2, §11.1, §11.2,
§11.8, §15, §16. Host behavior: `.reference/pumpkin-master`; signatures: `.reference/pumpkin`.
Existing code: `src/hooks.rs` (the `preview::*` stubs you now implement), `src/interior/{content,
scanner}.rs` (snapshots; `preview_hooks::section_changed`), `src/tick/mod.rs`, `wiaj-core`
`snapshot.rs`, `interior_geo.rs`, `repo.rs` (spatial indexes).

**Key difference from Java (PARITY D2):** the interior chunks are not loaded when nobody is
inside, so the miniature is built from the jar's **snapshot**, never from live interior blocks.
That makes sampling a pure computation with **zero host calls**, and lets us update the miniature
incrementally instead of Java's "fingerprint changed → respawn everything".

## Requirements

### A. Pure scene model in `wiaj-core::preview` (unit-tested)
**A1. Facts.** Extend `StateFacts` with `occluding` (the equivalent of Bukkit
`Material.isOccluding`: an opaque full cube) and `renderable_exterior` (not air, not glass, not
barrier, not structure void — spec04 §8.6 `renderable(.., includeGlass = false)`); the plugin
fills them lazily per state id from `get_block_state_by_id`-style calls (one host lookup per
distinct state, cached; see the skill for the record fields — decide `occluding` from
full-cube + opacity and say which fields you used).
**A2. Sampling.** `sample_interior(snapshot, geo, facts, maximum) -> Vec<Sample { local:
[i32;3], state: u16 }>` reproducing spec04 §8.6 `sampleInterior` exactly: cell order `(y, x, z)`,
the per-cell coordinate ranges (which boundary layers are skipped), loop order `y, x, z`,
`renderable && exposed` (six-neighbor test against `occluding`, neighbors outside the volume count
as exposing), stop at `maximum` (what is dropped when over the cap follows from the order).
Provide it as an **incremental job** (`SampleJob::step(max_blocks) -> bool`) so a big jar is
sampled across ticks; fast paths: skip absent (all-air) sections wholesale and uniform sections
whose state is not renderable. Tests: the ordering/cap rules on a hand-built snapshot; an
enclosed block (all six neighbors occluding) is not emitted; equality of stepped vs one-shot
results; a 2-cell assembly emits the interface blocks.
**A3. Transforms.** `exterior_block_transform(sample, scale) -> (translation: [f32;3], scale:
[f32;3])` and `exterior_origin(jar) -> [f64;3]` per spec04 §11.1 (`ε = 0.0005`, origin
`(jx+0.5, jy, jz+0.5)`), `portal_transform(door, door_cell, inward) -> translation` and
`on_portal_side(viewer_xz, …) -> bool` per §11.2 (constants `0.501`, `0.2`, `−0.1`, `0.1`); port
`PreviewServiceTest` 1:1 and add numeric tests for each door face.
**A4. Diff.** `diff(old: &[Sample], new: &[Sample]) -> Diff { remove: Vec<[i32;3]>, add:
Vec<Sample>, change: Vec<Sample> }` keyed by local position (both lists are in sampling order; do
it in O(n) with a hash map). Tests incl. cap effects (a block entering the capped set evicts the
last one).
**A5. Viewer geometry.** `is_exterior_viewer(player_pos, center, r) -> bool` (§7.1: box then
`distance² ≤ r²`), and a chunk-keyed index of placed jars for a radius query (generalize the
plan-07 portal index: key = chunks overlapped by the box `center ± r`; keep it in `repo.rs`,
tested) so viewer discovery is a lookup by the player's chunk, never players × jars.

### B. Virtual display layer (`src/preview/virtual_.rs`)
**B1. Ids.** Entity ids for virtual entities come from one plugin-wide allocator in a range that
can never collide with real entities (see the skill's guidance; state the range and why) and are
recycled only after every viewer was sent the remove. UUIDs: deterministic from the id.
**B2. Encoding.** `BlockDisplaySpec { pos: [f64;3], state: u16, translation: [f32;3], scale:
[f32;3] }` → the two packets of §10.1 (*Add Entity*, then *Set Entity Data*) using the skill's
verified packet construction and `MetaWriter`. Send **only non-default metadata**: block state,
translation, scale, shadow radius `0`, view range `128`... — compare §10.2's table with vanilla
defaults and send exactly the fields that differ (Java's `packAll` sends everything; the visible
result is identical and it is ~4× fewer bytes). Metadata indices and serializer type ids for
protocol 777 must come from the skill's table **and be re-verified against
`.reference/pumpkin-master`** (cite file:line in the report); a wrong byte disconnects the client.
The byte builders are pure functions in `wiaj-core::preview::wire` with golden-byte unit tests
(hand-computed expected bytes for one block display with a known state id and transform).
**B3. Outbox.** All sends go through a per-tick packet budget (`performance.packets-per-tick`,
shared by all preview code): a queue of `(viewer, Op::{Spawn(id), Remove(ids…), Meta(id)})` with
round-robin fairness across viewers, removes first (batch all removes for a viewer into one
*Remove Entities* packet), spawns nearest-to-viewer first. A viewer who went offline or changed
world has their queued ops dropped. Java players only (`as_java()`; Bedrock viewers are skipped
entirely and never added to viewer sets). Never hold a lock while calling `send_packet`.
**B4. Per-viewer state.** `ViewerState { world: String, shown: HashMap<SceneKey, BitSet/ids> }`
so the layer always knows what each client currently has. On world change, respawn, or rejoin the
client has forgotten every virtual entity: clear that viewer's state **without** sending removes
(`preview::prepare_player_transition`, `preview::forget(player)` — implement these hooks and call
sites named in spec03 §A.8, §A.12, §A.14).

### C. Exterior scenes (`src/preview/exterior.rs`) — spec04 §5–§8, §11.1–§11.2
**C1. Scene lifecycle.** A scene exists per **placed** jar that has at least one exterior viewer
(lazy: no viewers → no scene, no memory). `preview::refresh/invalidate/remove/seal` hooks per
§5.3 semantics (sealed = carried jar: no exterior viewers).
**C2. Viewer tick** (every `preview.update-ticks`, default 5): from the shared per-tick player
cache, for each Java player look up nearby placed jars through the A5 index
(`preview.exterior.viewer-distance`, default 6.0) and apply `applyExteriorVisibility` (§7.2):
entering viewers get the whole current scene queued (spawns), leaving viewers get removes; the
portal display's inset per viewer per §7.3 (re-send metadata only when the side flips).
**C3. Scene content.** When a scene is created or marked dirty: start a `SampleJob` over the
jar's snapshot (load through the snapshot cache; a jar with no snapshot yet = empty scene) with
`preview.exterior.max-blocks`; run it under the tick `Budget` (it is pure CPU: budget by time,
check every 256 blocks); when finished, `diff` against the current sample list and queue
remove/spawn/meta ops for every current viewer. Dirty triggers: `section_changed(jar, key)` from
the scanner (coalesce: at most one resample per jar per `preview.block-update-ticks`), jar record
changed (combine/detach/move → `invalidate` = drop the scene and rebuild), config reload. The
periodic `block-refresh-ticks` rescan of Java is unnecessary (the scanner is the change source) —
do not implement it; keep the config key accepted and unused, documented.
**C4. Portal face** display per §11.2 (nether portal block state with the right axis property —
resolve through the safe resolver; only if the jar has a portal).
**C5. `enabled` switches** `preview.exterior.enabled` etc. read at reload; disabling removes all
scenes (viewers get removes).

### D. Costs to prove (state numbers in the report)
- No viewers anywhere: the preview phases make zero host calls beyond the shared player cache and
  allocate nothing.
- One viewer, static jar: zero packets per tick after the initial spawn.
- A single block changed inside an occupied jar that has an outside viewer: exactly the diff
  (≤ a handful of packets), not a respawn.
- Initial spawn of a 2 048-block scene completes within `ceil(4096 / packets-per-tick)` ticks.

### E. Bot harness extensions and scenarios (edit `tools/wiaj-bot/**`, `docs/BOT_TESTING.md`)
Add to the bot: tracking of entities spawned/removed for it by type (at least `block_display`),
decoding of block-display metadata enough to read block state id, translation and scale, and
scenario assertions `expect_entities <type> <cmp> <n> [within <radius> of <pos>]`,
`expect_entity_spawns_between <label_a> <label_b> <type> <cmp> <n>` (count of spawn packets
between two marked points) and `expect_display_scale ≈ <v>`. New scenario `preview_exterior.scn`:
place a jar; enter; place a few blocks (`/setblock` relative to the bot is fine) and one fully
enclosed block; exit → within 3 s the bot has exactly the expected number of block displays
(enclosed block not shown, glass/barrier not shown) plus one portal display, all within 1 block
of the jar, with scale ≈ `1/scale − 0.001`; walk 10 blocks away → all removed; come back → all
shown again; enter, break one block, exit → the count dropped by one and the number of spawn
packets since the mark is ≤ 2 (incremental update, not a respawn); pick the jar up → all
removed; relog near the jar → shown again without duplicates.

### F. Selftest additions
`preview_wire_golden` (the golden bytes through the plugin path), `preview_idle` (0 host calls,
no scenes with no viewers), `portal_state_resolved`, `sample_job_budget` (a synthetic full
snapshot is sampled over several steps without exceeding the per-step block cap).

## Acceptance
1. `scripts/dev.sh test`, `cargo build --release` (zero warnings), smoke with `jar selftest`
   green twice, `scripts/bot-test.sh` — **all** scenarios green (run it twice; report flakes).
2. `docs/TESTING.md` "Plan 09" manual script for what the bot cannot judge: the miniature looks
   right (blocks aligned with the glass, not stretched, textures/orientation of stairs/logs
   correct), lighting acceptable, portal face on the correct side and flipping when walking
   around, performance feel with several jars next to each other, a 3×1×1 combined jar.
3. Report: per requirement done/deviation; the metadata index/type table you used with master
   `file:line` citations; the entity-id range; the numbers for D; bot results; skill gaps.
