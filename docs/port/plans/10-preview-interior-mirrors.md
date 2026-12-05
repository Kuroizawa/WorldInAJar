# Plan 10 — interior preview (the outside world seen from inside) and entity/player mirrors

**Goal.** A player inside a jar sees the surrounding outside world as giant blocks beyond glass
walls, with the portal on the door face; players and mobs on one side are visible on the other
side as scaled copies ("mirrors") that follow their source every tick. This is the single preview
backend of the port (PARITY D5): blocks are client-side displays (plan 09's virtual layer),
entities and players are **real scaled NPC entities**.

**Read first:** `AGENTS.md`; workflow skill (§5: bot scenarios mandatory); `pumpkin-plugin-dev`
skill + `packets-virtual-entities.md`, `world-blocks-entities.md`; `docs/port/PARITY.md` (D2, D4,
D5, D12); `docs/port/UPSTREAM.md` rows E3, E6, P1, P2 (mannequin on master; no per-player
visibility; attribute packets are dropped but attributes set through the API reach clients);
`docs/port/research/pumpkin-workarounds.md` §5 (mannequin profile: metadata index/serializer and
what was verified);
*spec04* = `docs/port/java-spec/04-preview-system.md` §2 (config), §6, §7, §8.3–§8.8 (interior
sampling, `outsideOffsets`, floor, occlusion, triggers), §9 (skip: chunk tickets), §10.3–§10.4
(what a marker shows), §11.3–§11.8, §12, §13 (which entities the Java protocol backend mirrors
and its caps — you reproduce the *result* with real NPCs), §15, §16.
Existing code: `src/preview/**` (plan 09: virtual layer, outbox, viewer state, exterior scenes),
`src/hooks.rs`, `src/transfer/mobs.rs` (capture/apply of mob properties — reuse it),
`wiaj-core::occlusion` (`OcclusionJob`), `wiaj-core::preview`.

## Requirements

### A. Pure additions to `wiaj-core::preview` (unit-tested)
**A1.** `outside_offsets(radius, w, h, d) -> Arc<[[i32;3]]>` (spec04 §8.6, same distance rule and
stable sort order; memoized by the caller), `sample_floor`, `sample_outside` (skip rules for the
jar's own cells and support blocks, cap = farthest dropped), the transforms of §11.3
(`interior_block_transform`), §11.4 (floor), §11.5 (all six faces, `T = 0.99`, pane/portal/black
variants, `doorOutward`), and the marker mappings of §11.6 / §11.7 (note the `+1` on y in §11.7)
— each with numeric tests. `renderable(.., includeGlass = true)` fact.
**A2.** An interior scene description `InteriorScene { blocks, floor, surfaces }` + `diff` reuse
so updates are incremental like the exterior.
**A3.** `clamp_render_scale(s) -> f64` (1/16 ..= 16, the client's limit, spec04 §11.6/§11.7).

### B. Interior block scene (`src/preview/interior.rs`)
**B1. Viewers** = the jar's occupants (confirmed sessions, Java clients), §7.1; scene exists only
while the jar has interior viewers. Entity position of every display = the cell centre (§11.3).
**B2. Source = the live outside world around the jar's real-world anchor**, which may be
unloaded (workflow R3): sample only when **all** chunks covering the `outside-radius` box are
loaded; otherwise keep the last scene (kept in memory per jar; scenes of jars with no viewers are
dropped after 6000 ticks) and retry every `preview.block-refresh-ticks`. A carried jar (not
placed) gets the **sealed** scene of §11.5 (black surfaces + portal slab) exactly as Java.
**B3. Sampling is host-bound here** (unlike plan 09): reading the offset list costs one
`get_block_state_id` per offset (≈ 9 000 for the default radius 12). Run it as a resumable job
under the tick `Budget` (units of 512 reads, same pattern as the scanner), filling an
occluder/renderable grid first, then `OcclusionJob` (pure, also sliced) when
`preview.interior.occlusion.enabled`, then `diff` → outbox. Cache the occlusion result keyed as in
§8.6 step 2 (grid fingerprint), LRU 64.
**B4. Triggers** (§8.3 adapted): `preview::transport_block(world, pos)` (already called by the
place/break handlers) marks every placed jar whose radius box contains `pos` dirty — use the
plan-09 chunk index with radius `outside-radius + size`; coalesce to one resample per jar per
`block-update-ticks`; plus the periodic `block-refresh-ticks` rescan (needed here: pistons,
growth, fluids fire no usable events). The rescan compares a cheap rolling hash of the read
states with the previous one and stops early when equal (no occlusion, no diff, no packets).
**B5. Surfaces and floor** per §11.4/§11.5 (glass floor/ceiling, pane walls with the right
connection properties via the safe resolver, nether portal on the door face).
**B6.** Hooks `preview::invalidate/refresh/seal/remove` extended to the interior scene with the
Java semantics (§5.3); `preview.interior.enabled = false` → no interior scenes.

### C. Mirrors (`src/preview/mirrors.rs`) — real scaled NPCs
**C1. What is mirrored** (spec04 §12.1, §12.2, §13.2 caps and selection):
- occupants of a placed jar → shown in the outside world at §11.6, scale `1/S`
  (`preview.exterior.max-player-markers`);
- outside players within `outside-radius` of the jar centre → shown inside at §11.7, scale `S`
  (`preview.interior.show-players`, `max-player-markers`);
- non-player living entities and other non-item entities inside the jar → outside miniature, and
  outside ones within the radius → inside giant (`max-entities` per direction, nearest first;
  the Java protocol backend's exclusions of §13.2 apply: no dropped items, no item frames).
A direction is active only while it has at least one viewer (exterior viewers for the
miniatures — reuse plan 09's viewer sets; occupants for the giants). No viewers → its mirrors are
removed.
**C2. Entity kind.** Players → `mannequin` entity; other sources → the same entity type. Each
mirror: scale attribute through the API (`clamp_render_scale`), AI disabled, no gravity,
invulnerable, silent, custom-data tag `worldinajar:mirror = <source uuid>` (and add the tag check
to `is_plugin_entity`, so transfers (plan 08), mirror collection (never mirror a mirror), the
scanner and integrity code ignore them). Properties copied at creation and refreshed every 20
ticks: everything `transfer::mobs` can capture (equipment, colour, age, name…); for players:
name as custom name (visible), equipment, sneaking/gliding/swimming/invisible/glowing flags.
**C3. Player skins.** Master has a real Mannequin with a profile. Set the skin natively: per
viewer, send a *Set Entity Data* packet for the mirror's **real** entity id carrying the profile
(metadata index and serializer per `pumpkin-workarounds.md` §5 — re-verify against
`.reference/pumpkin-master` tracked data for mannequin; profile bytes from `player.get_skin()`),
re-sent when a new player comes within tracking range. Pure byte builder + golden test in
`wiaj-core::preview::wire`. New config key `preview.markers.skins = true`; if the profile format
cannot be established with certainty, ship it disabled by default and say so (a wrong byte
disconnects clients).
**C4. Movement** every tick for mirrors of active directions: read the source's position, yaw,
pitch (one batch of reads per source); if changed since the last tick (exact comparison, §12.4),
`teleport` the mirror within its world to the mapped position and set its rotation. Budget:
max 128 mirror updates per tick, round-robin, sources nearest to a viewer first; a mirror whose
source is gone (offline, dead, left the area) is removed.
**C5. Never leave orphans.** Mirrors are saved with their chunk by the server, so: keep a
persisted registry `mirrors.json` (uuid, world, last position; atomic + debounced) of every live
mirror; on `on_load` every registered mirror is an orphan from the previous run → queue a D12
deferred action `RemoveEntity { pos, uuid }` (add this pure action variant with codec tests; its
apply removes any entity at/near `pos` carrying our mirror tag with that uuid) and clear the
registry; `on_unload` removes all live mirrors whose chunks are loaded and leaves the rest in the
registry. Also a slow sweep (every 200 ticks, only around players): entities carrying the mirror
tag that are not in the live table are removed.
**C6. Sleepers** (spec04 §12.5, used by plan 11): `sleep_inside`, `sleep_outside`,
`move_sleeper`, `wake` — a mannequin mirror at scale 1 with pitch 90 that is never updated.
Implement the API now with real behavior; plan 11 calls it.

### D. Cost requirements (state numbers in the report)
- Empty jars and jars without viewers: zero host calls from all interior-preview and mirror
  phases beyond the shared player cache.
- One occupant, static surroundings: after the initial scene, 0 packets per tick and at most one
  early-exit rescan (reads only) per `block-refresh-ticks`.
- One occupant + one outside player walking: ≤ 8 host calls per tick for that mirror.
- Initial interior scene for radius 12 (cap 4096 blocks): reads spread over ticks within the
  budget; state how many ticks at the default 2 ms budget.

### E. Bot harness and scenarios
Extend the bot as needed (real entity spawns by type, the scale attribute packet the server
sends for an entity, entity position updates, mannequin metadata presence). Scenarios:
`preview_interior.scn` — place a jar on flat ground next to a known block pattern (`/setblock` a
few blocks around), enter: within 5 s the bot has block displays with scale ≈ `S` centred on the
cell, glass-pane surfaces on 4 walls, a portal display on the door wall, and a display for one of
the placed outside blocks at the expected translation; an outside block fully hidden behind
others is not shown (occlusion); change an outside block from inside with
`/execute in minecraft:overworld run setblock …` → the scene updates without a full respawn;
pick-up cannot be tested alone (sealed scene) → manual.
`mirrors_mobs.scn` — a cow walked into the jar (reuse plan 08's steps): from outside the bot sees
a second, real cow entity within 1 block of the jar with scale attribute ≈ `clamp(1/S)`; from
inside the bot sees a giant mirror of an outside mob spawned near the jar; removing the source
(`/kill`) removes the mirror; after picking the jar up no mirror entity remains near the jar;
relog → no duplicate mirrors. Player mirrors need two players → manual script.

### F. Selftest additions
`interior_idle`, `mirrors_idle` (0 host calls with no viewers), `pane_states_resolved`,
`mirror_registry_roundtrip`, `orphan_cleanup_flow` (register a fake orphan → deferred action
queued → registry empty), `mannequin_profile_golden` (if C3 enabled).

## Acceptance
1. `scripts/dev.sh test`, `cargo build --release` (zero warnings), smoke with `jar selftest`
   green twice, `scripts/bot-test.sh` all scenarios green twice (report flakes separately).
2. `docs/TESTING.md` "Plan 10" manual script (two players): what you see from inside (terrain
   around the jar, alignment at the walls, no z-fighting on the floor), a friend outside appears
   as a giant with the right skin, moves smoothly, sneaks, holds an item; from outside your
   friend inside is a miniature; mobs both ways; carried jar shows the sealed black room; server
   restart leaves no stray NPCs; performance feel with radius 12.
3. Report: per requirement done/deviation; the mannequin metadata facts with master `file:line`;
   numbers for D; bot results for both runs; anything unverifiable without two real clients.
