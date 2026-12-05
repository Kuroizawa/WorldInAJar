# Plan 05 — placing, breaking, entering, exiting, portal side, glass protection, item dropping, lore

**Goal.** The basic gameplay loop works: craft/`/jar create` → place the jar (glass footprint) →
right-click the portal face to enter → right-click the inside wall (or `/jar exit`) to leave →
break the glass to pick the jar up as an item that drops on the ground → place it elsewhere with
the same interior. Plus: Jar Portal Side install/remove, protection of jar glass and the interior
boundary, persistent anvil names, occupant lore. Combining/detaching is plan 06; this plan leaves
the hooks.

**Read first:** `AGENTS.md`; workflow skill; `pumpkin-plugin-dev` skill + `lifecycle-events.md`
(event table: exact fields, which events fire, whether cancel works), `world-blocks-entities.md`,
`items-gui-commands-permissions.md`; `docs/port/PARITY.md` (D7, D8, D12);
`docs/port/research/pumpkin-workarounds.md` §1 (dropping an arbitrary stack — the "death drop"
mechanism, with its tested code) and §8;
*spec03* = `docs/port/java-spec/03-listener-portals-spectator.md` §0, §A.0, §A.3–§A.7, §A.21,
§A.22, §A.28–§A.30, §A.35, §A.36 (message catalogue); *spec02* §3.4 (`isBoundary`, `isExitWall`),
§3.9; *spec01* §4 (record withers), §13–§14 (items, lore service).
Existing code: all of `src/`, especially `src/interior/service.rs`, `src/items.rs`, `src/text.rs`.

**Scope.** `src/listener/{mod,place,break_,interact,protect}.rs`, `src/drop.rs`, `src/lore.rs`,
`src/hooks.rs`, `src/items.rs`, `src/text.rs`, `src/tick`, `src/selftest.rs`, pure helpers in
`wiaj-core`, `docs/TESTING.md`.

## Requirements

### A. Hooks for later plans (`src/hooks.rs`) — create now, call from this plan's code
`preview::transport_block(world: &str, pos: [i32;3])`, `preview::invalidate(jar)`,
`preview::refresh(jar)`, `preview::remove(jar)`, `preview::seal(jar)`,
`spectator::placed(jar)`, `spectator::deleted(jar)`, and a reservation set
`reserve(first: JarId, second: Option<JarId>) -> bool`, `release(..)`, `is_reserved(JarId) -> bool`
(port of `reserveCombination`/`releaseCombination`, spec03 §A.31 end — the set itself is real;
`release` does not yet call `checkDeletedNextTick`, leave a `// plan 06` marker). All bodies except
the reservation set are empty functions with a doc comment naming the Java method and the plan
that fills them. Every place where the spec calls `previews.*` / `spectators.*` must call the hook,
in the same order as the Java code.

### B. Dropping an item stack at a position (`src/drop.rs`) — PARITY D7
**B1.** `drop_stack(server, world_name, pos: [f64;3], make: impl FnOnce() -> ItemStack,
natural: bool) -> DropResult { Dropped, Failed(reason) }` implementing the verified mechanism of
`pumpkin-workarounds.md` §1 exactly as tested there (helper mob type, equipment slot, the
`data merge` drop-chance command, kill, then locate the new item entity near the helper's
position and move it to `pos`; with `natural = true` give it the small random velocity that
Bukkit `dropItemNaturally` uses: offset each horizontal axis by a uniform value in ±0.25 and a
velocity like vanilla's (`(rand−0.5)·0.1` horizontally, `0.2` up) — use a tiny xorshift PRNG in
`STATE` seeded from the tick counter and a UUID; no `rand` crate). The helper must be invisible
and silent **before** it is killed, and must never survive: if any step fails, remove it.
Our own `EntitySpawnEvent`/death handlers (none yet) must ignore helpers: keep a
`HashSet<entity id>` of live helpers in `STATE`.
**B2. Preconditions and fallback.** The mechanism needs the global `doMobLoot` game rule. Read
the rule once per 200 ticks (cache); if it is off, or `drop_stack` returns `Failed`, callers use
`give_or_defer(player: Option<&Player>, world, pos, make)`: put the item into the player's
inventory when there is a player with room (`items::give`), otherwise push a D12
`InsertItem`-style deferred **drop** (`Action::SpawnEntity` is not suitable — add a new pure
action variant `DropItem { pos: [f64;3], item: ItemBlob }` to `wiaj-core::deferred` with codec
tests; its apply function calls `drop_stack` and retries while it fails). Convert a live
`ItemStack` to `ItemBlob` with `get_registry_key`, `get_count`, `get_components` (component name
↔ enum mapping already exists from plan 04). **An item is never discarded** (workflow R9).
**B3.** Selftest `drop_stack_creates_item`: drop a jar item at a far position of the default
world, verify exactly one new item entity exists within 2 blocks (entity type check through the
API), remove it, verify no helper is left (`get_entities` count returns to the initial value).
Log the elapsed time; the report states it.

### C. Placing a jar (`listener/place.rs`) — spec03 §A.3
**C1.** `BlockPlaceEvent`, registered blocking. Implement steps 1–15 of §A.3 in order, with these
adaptations (read the firing site of the event in `.reference/pumpkin/crates/pumpkin-core` to
answer the open questions and quote the lines in your report):
- The event has no "item in hand". Determine in the source whether the item is still in the
  player's hand when the handler runs; read main hand first, then off hand, and accept the hand
  whose stack `is_jar` **and** whose block type equals the placed block. If the item is already
  consumed when the handler runs, keep a per-player 2-tick memory of the last jar item seen in
  each hand (updated by the hotbar/hand polling of F2) and use that. State which case applies.
- Every non-jar placement only calls `preview::transport_block` (step 1) and returns — this path
  must cost no more than one hand read; do the cheap test first (placed block is glass? else
  return before touching the player).
- `canPlaceFootprint` (step 9): world height from `world.get_min_y()` and the world's maximum (see
  the skill for how to obtain it; if not obtainable use the chunk-buffer-reported height cached by
  the generator for the interior world and `320` for others, and say so); "block is empty" =
  state id is air via `get_block_state_id`; R3: if any footprint chunk is not loaded → treat as
  no space.
- `door` (step 10) = `Face::from_yaw(player yaw).opposite()`.
- Step 12 uses the `wiaj-core` repository mutators (`create` / `moved_to` + `put`); refuse with
  `msg::STORAGE_UNAVAILABLE` and cancel when the repository is poisoned.
- Step 13 `placeFootprint`: `set_block_state` with the no-physics flag set from the skill, glass
  state id resolved once and cached; skip the block the player just placed (vanilla places it —
  verify it really ends up as glass next tick with a `run_later(1)` integrity check of this jar).
- Step 14: there is no async build — call the hooks immediately in the spec's callback order.
- Anvil name (§A.22 adaptation): if the item has a custom name different from the stored name →
  `repository.rename`.
**C2.** Pure helper in `wiaj-core`: `placement_origin(assembly, placed: [i32;3]) -> [i32;3]`
(step 8) and `footprint_cells(origin, assembly) -> impl Iterator<[i32;3]>` with tests.

### D. Breaking (`listener/break_.rs`) — spec03 §A.4, §A.5
**D1.** `BlockBreakEvent`, blocking. Steps 1–7 of §A.4: boundary protection in the interior world
uses the O(1) path (`index_at` → `by_cell` → `InteriorBoundary::is_barrier`), not a scan of all
records; "not ready" = `hooks::is_reserved(jar)`; `setDropItems(false)` = the event's drop flag
(see skill: `should_drop` is applied back); sneaking via the player's entity; the next-tick part
is `run_later(1, Job::AfterBreak { jar, pos, player, detach })`.
`player = none` (non-player break, e.g. the ~70 host call sites the skill mentions): if the block
belongs to a placed jar, **cancel** the break (a jar can only be picked up by a player) and
schedule an integrity check for that jar.
**D2.** `Job::AfterBreak` → §A.4 step 7: whole pickup = `picked_up()` + `put`, hooks, footprint →
air (`ClearBlocksIf`-style direct writes when loaded; R3: unloaded footprint blocks become a D12
`ClearBlocksIf { only_if: "minecraft:glass" }`), then
`drop_stack(world, block corner + 0.5, make_jar(id, assembly, scale, occupants, name), natural =
true)` with the B2 fallback (player = the breaker). `detach && parts > 1` →
`listener::detach::detach_part(...)` — a stub in this plan that sends
`msg::NOT_AVAILABLE_YET` and restores the broken glass block (plan 06 replaces it).
**D3.** §A.5: `preview::transport_block` for every successful break (cheap: no host call).

### E. Interacting (`listener/interact.rs`) — spec03 §A.6, §A.7, §A.29, §A.30
**E1. Click resolution (PARITY D8).** `PlayerInteractEvent`, blocking. The event lacks face/hand/
item and may fire several times per click. On a right-click-block action: de-duplicate per
`(player, tick)` (a `HashMap<PlayerId, u64>` of the last handled tick; second and later events in
the same tick are returned unchanged **but with the same cancel decision as the first**, remembered
alongside the tick). Resolve block + face with `player.ray_trace_block(reach, false)` where reach
= 5.0 (6.0 would be creative reach; use the player's game mode: 4.5 survival / 5.0 creative as in
vanilla 26.x — check `pumpkin-core` for the constant and cite it). If the ray trace disagrees with
the event's block position, trust the event's position and take the face from the ray trace only
when positions match; otherwise derive the face from the player's eye position relative to the
block (pure helper `face_from_eye(eye: [f64;3], block: [i32;3]) -> Face` in `wiaj-core`, tested).
Early exit before any ray trace: the clicked block is neither a placed-jar block (footprint index,
O(1)) nor (player in the interior world and the block is on a barrier shell).
**E2.** Then run §A.6 (sneak) and, if it did not consume the click, §A.7, exactly in the spec's
order, including: the enter-permission failure does **not** cancel; `isClogged` from plan 03;
exit wall via `CellGeo::is_exit_wall`; carried-jar exit calls
`hooks::spectator::try_start(player, jar) -> {Started, Unavailable, NoCarrier}` (returns
`NoCarrier` for now); attach → `listener::attach::attach(...)` stub sending
`msg::NOT_AVAILABLE_YET`.
**E3. Portal side** §A.29 `installPortal` / §A.30 `removePortal` in full (validations, record
withers, consuming one portal-side item from the hand, returning the removed portal side with
`drop_stack` at the spec's location + B2 fallback, messages verbatim). Pure validation helpers go
to `wiaj-core` if the spec's checks are pure (exposed face etc.), with tests.
**E4.** Held item: main hand only (`get_item_in_hand`), read lazily — only after E1 decided the
click concerns a jar.

### F. Protection and integrity (`listener/protect.rs`)
**F1. Pistons** (§A.35): the Pumpkin events carry no block list. Pure helper
`piston_may_touch(piston: [i32;3], dir: Face, footprint_lookup) -> bool` = any placed-jar block on
the line `piston + dir·k`, `k = 1..=13` (12 pushed blocks + head); cancel extend/retract when
true. If the events do not expose position/direction (check the skill table and the WIT), fall
back to F3 only and report it.
**F2. Hand memory / name sync** — a low-rate poll: every 20 ticks for each online player (from the
shared player cache) read the selected slot's item and off hand **only if** the player changed
selected slot or it is their turn in a round-robin of 8 players per run; used for C1's fallback
and to pick up anvil renames (§A.22: custom name ≠ stored name → `rename`). If C1 found that the
hand is readable during the place event, skip the hand memory entirely and keep only the rename
sync (state which).
**F3. Integrity sweep** (replaces the explosion block-list filtering of §A.35, and guards every
other way glass can disappear): a tick phase visiting **4 placed jars per tick** round-robin; for a
jar whose footprint chunks are all loaded (R3), any footprint block that is not glass and whose
jar is not reserved is set back to glass (and `preview::transport_block`). Explosion events (if
they fire and expose a position) additionally schedule `run_later(1, Job::IntegrityNear{world,
pos})` for jars with a footprint block within 16 blocks (use the footprint index over a 33³…
no: iterate placed jars of that world only if ≤ 64, else rely on the sweep). Glass broken by an
explosion drops nothing, so restoring it duplicates nothing.
**F4. Interior boundary**: besides D1, the same integrity idea for barrier shells is **not**
needed (barriers are unbreakable in survival; creative breaks are cancelled by D1).

### G. Occupant lore (`src/lore.rs`) — spec01 §14
Port `JarItemLoreService` as specified (which items are rewritten, when, de-duplication of refresh
requests), driven by `request_refresh(jar)` calls from session changes (plan 03 sync: occupant set
of a jar changed) and executed in a tick phase at most once per jar per 20 ticks. Item lookup is
limited to what §14.2 says the Java service updates (if it scans online players' inventories, use
`for_each_inventory_item` with `is_jar` + id match, visiting at most 4 players per tick).

### H. Messages
Add every string of spec03 §A.36 used by this plan to `text::msg` verbatim. No literal elsewhere.

### I. Selftest additions
`glass_state_resolved`; `drop_stack_creates_item` (B3); `piston_line_helper`; `face_from_eye`
(through the plugin path); `interact_dedupe` (simulate two calls of the internal resolver for the
same player/tick with a fake context — structure the code so the decision logic is a pure function
`decide_click(ClickContext) -> ClickDecision` in `wiaj-core`, fully unit-tested there with one test
per branch of §A.6/§A.7: remove portal, attach, install portal, enter without permission, enter
not ready, enter clogged, enter ok, exit wall carried/placed/clogged, unrelated block);
`integrity_sweep_idle` (0 host calls with 0 placed jars).

## Acceptance
1. `scripts/dev.sh test` green; `cargo build --release` zero warnings;
   `SMOKE_COMMANDS=$'jar selftest' scripts/dev.sh smoke 15` green twice.
2. `docs/TESTING.md` "Plan 05" manual script covering, with expected results: place a crafted jar
   (portal faces the player, message), place where space is missing (message with W×H×D), enter by
   right-clicking the portal face, wrong face does nothing, exit by right-clicking the inner door
   wall and by `/jar exit`, clogged door (put a block in front) both directions, break → jar item
   drops on the ground with name/lore/id and can be placed elsewhere with the same interior,
   break while a friend is inside (friend stays; lore shows the occupant), creative-mode placement
   (item not consumed → second jar is a new blank jar), portal side remove (sneak + empty hand) and
   install on another face, anvil rename persists across pick-up/place, TNT next to a jar (glass
   restored within a second), piston pushing a jar (blocked), a non-player break (e.g. `/setblock`
   to air — glass restored), full inventory + `doMobLoot false` pickup (item deferred, appears
   when possible, never lost).
3. Report: per requirement done/deviation; answers (with quoted host lines) to the open questions
   in C1 (hand state during the place event), E1 (reach constant), F1 (piston event fields),
   F3 (explosion event fields); `drop_stack` timing; skill gaps.
