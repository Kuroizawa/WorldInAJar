# Plan 06 — combining jars and detaching parts

**Goal.** Sneak-right-clicking a placed jar with another jar attaches it (multi-cell exterior, one
connected interior, existing interiors preserved); sneak-breaking a part of a combined jar detaches
it as its own jar item. Replace the two stubs left by plan 05 (`listener::attach::attach`,
`listener::detach::detach_part`).

**Read first:** `AGENTS.md`; workflow skill; `pumpkin-plugin-dev` skill (+ `world-blocks-entities.md`,
`items-gui-commands-permissions.md`); `docs/port/PARITY.md` (D1, D2, D7, D12);
*spec03* = `docs/port/java-spec/03-listener-portals-spectator.md` §A.31–§A.34, §A.36, Part D
("Duplication and loss protections", "Ordering constraints"); *spec01* §6 (`CombinationPlanner`,
already ported as `wiaj_core::planner`), §5.8 (`replace_in_new_cell`, `create_carried`);
*spec02* §3.8.4–§3.8.8 (what the Java copy and `destroyCell` achieve).
Existing code: `src/listener/**`, `src/interior/{content,scanner,service}.rs`, `src/deferred.rs`,
`src/drop.rs`, `src/hooks.rs`, `src/tick/mod.rs` (`Job::Compose`, `ComposeDone`).

**How the Java async flow maps here.** Java: validate → async plan → re-validate → new record in a
new cell → budgeted block copy between cells → destroy old cells → release. Port: validate → plan
(synchronous; it is pure and small) → new record in a new cell → `content::compose_into` (snapshot
composition job; the generator later materializes the new cell from the composed snapshot, PARITY
D1/D2) → on `ComposeDone`: forget old cells, relocate occupants, release. No block is ever copied
between cells in the world. Old cells are abandoned (indices are never reused).

## Requirements

### A. Attach — spec03 §A.31
**A1. `attach(player, target, clicked, face, held)`**: steps 1–8 exactly (order, messages).
`ensureBuilt(x)` → `interior::ready() && !is_reserved(x)`; reservation through `hooks::reserve`.
Step 9–10: compute `attachment_candidates` synchronously with the limits from `Config`
(`maximum_combined_size`, `maximum_interior_size`, `maximum_interior_height` — world height as
decided in plan 05). A planner `Err` → `warn!("Could not calculate jar attachment: {e}")` and an
empty candidate list.
**A2. `apply_attachment`** (same call, no hop): re-validation of step 1 is unnecessary in the
synchronous flow **except** "held item still is that jar" (re-read main hand, compare jar id /
blank-ness) — keep that check. Steps 2–13 exactly, with:
- `attachmentSpaceClear` (step 2): air test via `get_block_state_id`, R3 (an unloaded destination
  chunk → not clear).
- Step 4 `replace_in_new_cell`; refuse everything with `msg::STORAGE_UNAVAILABLE` when poisoned
  (checked before any mutation).
- Step 5/11: `content::compose_into(new cell, new geo, parts)` with `ComposePart`s for the target
  (offset = target origin − global.min) and, when the held jar has a record, the source. A blank
  jar item (no record) contributes no part — its space is simply empty.
- Step 6: source footprint → glass (no physics); step 8: consume the held item by
  `set_item_in_hand(.., None)` **after** the record and compose job were created successfully
  (workflow R9; if consuming fails the whole operation is rolled back: restore both records,
  remove the glass, release).
- Step 12: the unused portal side is returned with `drop::drop_stack` at the clicked block centre
  (+0.5 each) with the B2 fallback.
- Completion (`ComposeDone` token → pending-combination table in `STATE`): §A.31 step 11.1–11.4 in
  order: `interior::destroy_cell(old target cell)` and for a recorded source
  `repository.remove(source)`, `interior::destroy(source)` — **after C1 relocated the occupants** —
  hooks in the spec's order, `release`.
**A3. Source-portal adoption and the default-portal math** (step 3) are pure: implement
`planner::combined_portal(target, source, plan) -> (Option<Face>, [i32;3], bool /*adopted*/)` in
`wiaj-core` with tests: target has portal; only source has portal and its front cell is free →
adopted; only source has portal but front cell is covered → not adopted (portal side returned);
neither has a portal.

### B. Detach — spec03 §A.32
**B1. `detach_part(player, old_jar, clicked)`** steps 1–4 and `apply_detachment` steps 1–8, with:
a failed plan now **restores the vanilla-broken glass block** (fixes the Java hole noted in
spec03 Part D) and sends nothing extra; two compose jobs (detached, remaining) share a countdown
exactly like Java's `pendingCopies = 2`; step 7 drops the detached jar item with `drop_stack` at
the clicked block (B2 fallback, player = the breaker); the completion runs §A.32 step 6.
**B2.** Detach granularity stays "part" (spec03 §A.4 step 7.3). Connectivity is not validated
(Java quirk kept; covered by a `quirk_` test in plan 01).

### C. Occupants during a structural change (not in Java as such — Java moves entities with the
block copy; here the cell itself changes)
**C1.** When a compose job completes, every online player with a session in an **old** cell is
teleported (`policy::teleport`) to the same relative position in the new cell:
`new = old_local + offset_cells·S + new_cell_min`, and their session is rewritten to the new jar
id / position; offline occupants' persisted sessions are rewritten the same way. For a detach, an
occupant standing in the detached part goes to the detached jar's cell, others to the remaining
jar's cell. Pure mapping function in `wiaj-core` (`relocate(old_geo, pos, &[RelocTarget]) ->
Option<(JarId, [f64;3])>`) with tests; a position that maps into no target falls back to the new
jar's `entry_location`.
**C2.** Between "records switched" and "compose done", occupants are still physically in the old
cell while the repository already points at the new cell. During that window the session sync
must not drop them: keep a `relocating: HashMap<old cell, token>` and make
`sync_sessions_tick` skip players whose position lies in a relocating old cell (they keep their
session). Compose jobs for occupied sources first run the scanner's final pass (already in
`compose_into`).
**C3. Non-player entities**: not moved in this plan (plan 07 adds entity capture/respawn and
calls into the same relocation mapping). Leave a clearly marked extension point
`entities::relocate_cell(old_cell, &[RelocTarget])` (empty).

### D. Deletion after a failed combination — spec03 §A.33, §A.34
**D1.** `release(first, Some(second))` now implements `checkDeletedNextTick(second)`:
`run_later(1, Job::CheckDeleted(id))` → if not reserved, record exists, not placed and
`!item_exists(id)` → `delete_jar(id)`.
**D2. `item_exists(id)`** searches what the API can reach, in the Java order where applicable:
every online player's inventory (slots 0..36 + offhand + armor) and ender chest. Item entities
and containers in loaded chunks cannot be enumerated cheaply by the API — instead of deleting on
a negative answer immediately, **defer the verdict**: the jar is put on a `doomed` list with a
grace period of 6000 ticks (5 min); any time the plugin *sees* an item with that id (place event,
lore sweep, inventory scans of later plans, `/jar back`) the jar is taken off the list; when the
grace period ends and nobody saw it, `delete_jar`. Persist the list in `jars.json` (`"doomed":
[{id, since_tick_epoch}]`, codec + tests in `wiaj-core`; ticks survive restarts as "remaining
ticks"). This is deliberately more conservative than Java: a jar is never deleted while its item
may still exist somewhere the plugin cannot look yet.
**D3. `delete_jar(id)`** §A.34 steps 1–6 in order (hooks, `repository.remove`,
`interior::destroy`, log line verbatim).

### E. Selftest and tests
Pure tests: A3, C1, doomed-list codec. Selftest (no player needed): `combine_records_flow` —
create two carried test jars in memory-only fashion is not possible with the real repository, so
run the **record-level** flow against a scratch `JarRepository` instance (not the global one):
`replace_in_new_cell` + compose two tiny test snapshots (cells −10/−11 → −12) through the real
`compose_into` job path, wait for `ComposeDone`, verify the composed snapshot contains blocks from
both sources at the planned offsets and that the joined face has no barrier, clean up the test
snapshots. `detach_records_flow` likewise (−12 → −13/−14).

### F. Performance / safety notes to honor
- Candidate planning for the maximum assembly (9×9×9 cells) must finish in well under 1 ms of
  pure code; add a unit benchmark-style test asserting it completes for the worst case (no timing
  assertion, just that it terminates and returns ≤ 729 candidates).
- `compose_into` already budgets itself; the handler that starts it performs O(parts) work.
- While reserved, every entry point (place, break, click, enter, exit wall, admin enter) already
  answers "not ready" — verify each one checks `is_reserved` and list them in the report.

## Acceptance
1. `scripts/dev.sh test` green; `cargo build --release` zero warnings; smoke with `jar selftest`
   green twice.
2. `docs/TESTING.md` "Plan 06" manual script with expected results: attach a blank jar to a
   placed jar on each of the 6 faces; attach a jar that has builds and a chest with items inside
   (both interiors appear side by side, wall between them gone, chest contents intact); every
   refusal message (already joined side, portal on that face, different scale, size limit, no
   space, jar being changed); both-have-portal case returns a portal side item; attach while a
   friend is inside each jar (both end up in the combined interior at the matching spot); detach a
   part (item drops, interior split correctly, portal follows the right side); detach while
   someone stands in the detached part; break the server mid-combination (kill the process) and
   restart — no jar lost, no item duplicated.
3. Report: per requirement done/deviation; the list for F (entry points checking `is_reserved`);
   skill gaps.
