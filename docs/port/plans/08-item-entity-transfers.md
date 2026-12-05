# Plan 08 — items and non-player entities through portals, hopper delivery, sending a slot into a carried jar

**Goal.** Items thrown at a portal and mobs walking into it arrive on the other side; a hopper
touching the inside of the portal wall receives items first; items leaving a carried jar go into
the inventory that holds the jar; a player can send an inventory stack into a carried jar.
Everything is done with the **native plugin API only — no `server.execute_command`** (project
rule; ops would see command feedback).

**Read first:** `AGENTS.md`; workflow skill; `pumpkin-plugin-dev` skill + all four references;
`docs/port/PARITY.md` (D7, D12); `docs/port/UPSTREAM.md` rows I1–I5, G1, E1, E2 (what the API
cannot do today and what will replace our workarounds later);
*spec03* = `docs/port/java-spec/03-listener-portals-spectator.md` Part B (all), §A.25–§A.27,
Part D; `docs/port/research/pumpkin-workarounds.md` §4 (re-creating a mob: which properties the
API can copy — use that list). Host behavior must be checked in `.reference/pumpkin-master` (the
server we run), signatures in `.reference/pumpkin` (the API crate we compile against).
Existing code: `src/transfer/players.rs`, `src/carrier.rs`, `src/drop.rs` (native drop),
`src/deferred.rs`, `src/combine.rs` (`entities::relocate_cell` extension point), `wiaj-core`
`transfer.rs`, `portal_geometry.rs`.

## The hard limit and how this plan stays safe
WIT v0.1 cannot read the stack of an item entity (UPSTREAM I2) and item events carry no stack
(I3). Therefore the plugin can only transfer an item entity **whose content it already knows for
certain**. Rule R9 (never duplicate, never lose) is absolute: *whenever the plugin is not certain
that a tracked item entity still holds exactly the stack it recorded, it stops tracking it and
the item simply does not transfer* (it stays an ordinary item on the ground). A missed transfer
is acceptable; a duplicated or lost item is not.

## Requirements

### A. Tracked item entities (`src/transfer/items.rs`)
**A1. Sources of certainty.** An item entity is tracked only when the plugin saw its stack at
creation:
(a) `PlayerDropItemEvent` — per `.reference/pumpkin-master`, find exactly what fires, what the
event carries and whether the stack is still in the hand/slot when the handler runs (plan 07's
report says it fires before the item leaves the hand). Record a **copy handle** of the stack
(`get_item_in_hand` / the event's own stack handle — an `ItemStack` handle is a private full copy;
keep the handle itself in the tracking table, do not re-serialize) and the hand count; next tick
resolve (i) how many items actually left (hand count before − after; if the slot content changed
in any other way → do not track) and set the copy's count to that, and (ii) the new item entity:
exactly one item entity that did not exist the tick before within 2.5 blocks of the player's eye
position (take entity-id snapshots only for players who just dropped; if zero or more than one
candidate → do not track).
(b) Items the plugin itself dropped with `drop_stack` (jar pickup etc.) — it knows the stack; to
learn the entity use the before/after id comparison of `drop.rs` when the drop happened within
8 blocks of a portal (otherwise do not bother tracking).
**A2. Untracking (certainty lost).** Stop tracking immediately when: the entity no longer exists;
any pickup event names it or names a player within 2 blocks of it (per master source: which
pickup events fire and what ids they carry); an item-merge event involves it (if that event fires
on master — check; if it does **not** fire, add the rule "another item entity of the same item
type is within 1.5 blocks → untrack"); the block at or below its position is a hopper, or a
hopper minecart is within 3 blocks (partial pick-ups); it has existed for more than 600 ticks; its
world changed; the server restarted (the table is memory-only by design).
**A3. Capacity and cost.** At most 256 tracked entities (oldest evicted = untracked). Per tick
only tracked entities that are inside a portal scan box (exterior, via the plan-07 spatial index)
or inside an interior door box are polled (position + velocity: 2–3 host calls each, max 64
entities per tick, round-robin). With zero tracked items the phase does nothing.
**A4. Transfer.** For a polled entity apply §B.5–§B.8 item branches with the pure geometry of
`wiaj-core::transfer` (same constants; `from` = position of the previous poll, first sighting =
`to − velocity`):
1. Decide the destination and, for transfer **inside**, first offer the stack to the hoppers of
   §B.9 (C1) — whatever they accept is deducted.
2. Remove the original entity (`entity.remove()`), confirm it is gone (lookup fails), and only
   then deliver the remainder: `drop_stack(dest world, dest pos, stack handle, natural = false)`
   followed by setting the item's velocity (§B.7 keeps the velocity; `insertFromCursor` uses the
   fixed inward velocity). If the destination chunk is not loaded or the drop fails, the stack
   goes to the persisted deferred queue (`Action::DropItem`, D12) — the item is in exactly one
   place at every moment: entity → (memory, within one handler, no host call that can fail in
   between except the drop itself) → destination or deferred file.
   If removing the original fails or cannot be confirmed → abort, keep nothing, untrack.
3. Cooldown 5 ticks keyed by the new entity (if tracked again) — §B.10.
4. Leaving a **carried** jar: §B.8 `transferFromCarriedJar` item branch — add to the carrier's
   inventory through `carrier::find_carrier` (player inventory / ender chest / container block
   via the container API), overflow dropped at the carrier location, no carrier → `fallback_outside`.
**A5. Jar items are items too**: a tracked jar item passing a portal updates the plan-07 sighting
index; a jar may not be transferred into itself (compare ids) nor into a jar that is inside it
(follow the sighting chain; cycle → no transfer).

### B. Non-player living entities (`src/transfer/mobs.rs`) — §B.3–§B.8 living branches
**B1. Discovery without scanning the world:** only around portals that have an **online player
within 48 blocks** (exterior) or an occupied jar (interior door box): every 2 ticks
`get_nearby_entities` from a cheap anchor (see the skill for which entity/world call gives
entities in a box; if only "nearby of an entity" exists, anchor on the nearest player and filter
by the scan box). Max 16 mobs evaluated per tick. Skip players (plan 07), item entities (A),
the plugin's own NPCs/markers (later plans tag them — add the `is_plugin_entity` check now,
returning false) and anything on cooldown.
**B2. Transfer = re-create** (UPSTREAM E1: the host cannot move non-players between worlds):
capture every property listed in `pumpkin-workarounds.md` §4 that the API exposes (type, custom
name + visibility, health, absorption, all equipment slots as stack handles, age/baby, mob data
variant, fire ticks, velocity, yaw/pitch, silent/glowing/gravity/invulnerable flags, AI disabled,
passengers are **not** carried — a mob with a passenger or vehicle is not transferred), spawn the
copy at `inside_destination` / `outside_destination`, apply the properties, **then** remove the
original and confirm; if the copy cannot be spawned or the destination chunk is not loaded,
queue `Action::SpawnEntity` with the captured data (define the `EntityBlob.data` keys in
`wiaj-core::deferred` with codec tests; equipment as `ItemBlob`s) and remove the original only
after the action is persisted. Document in `docs/TESTING.md` what is lost (villager trades, wolf
variant, effects, UUID, leashes) and leave a `// UPSTREAM E1/E2` marker at the capture function.
Config: new key `transfer.mobs = true`; new key `transfer.mob-blacklist = ["minecraft:villager",
"minecraft:wandering_trader", "minecraft:ender_dragon", "minecraft:wither"]` (defaults protect
entities whose important state cannot be copied) — add both to `wiaj-core::Config` with tests.
**B3. Combine/detach:** implement `entities::relocate_cell` with the same capture/respawn code:
when a structural change completes and the old cell is loaded (it was occupied), mobs inside the
old cell are re-created at the relocated position in the new cell (same mapping as occupants).
Mobs in an unloaded old cell cannot be seen and stay behind (state this in TESTING.md).

### C. Hoppers and sending a slot into a carried jar
**C1. `insert_into_attached_hoppers`** — §B.9 with `PortalAttachmentGeometry::touching_interior_face`
(already ported): for each position (same order) whose block is a hopper **and whose chunk is
loaded**, insert through the container API (merge into equal stacks respecting max stack size —
pure merge planner in `wiaj-core` with tests — then empty slots); returns the remainder. Interior
not loaded → the whole stack is the remainder (it will be dropped inside via the deferred queue).
**C2. Slot → carried jar** (replaces Java cursor insertion §A.26 step 4 / §B.4; UPSTREAM G1): in
the `InventoryClickEvent` handler, when the click type is a number-key or swap-offhand click
(see the skill/WIT for the click-type values and `hotbar_button`) **on a slot holding a jar item
in the player's own inventory**, and the jar is carried (not placed) and has a portal: cancel the
click; take the stack from the hotbar slot / off hand named by the button (must not be the jar
itself, must not be empty); run §B.4 steps 1–5 with that stack (hoppers first, remainder dropped
inside with the inward velocity `0.18`/`0.05`, deferred when the interior is unloaded); clear the
source slot only after the stack was handed over (to hopper inventory, drop, or the persisted
queue). Messages: none on success (Java sends none). If the jar is reserved / not ready →
`§cThat jar world is not ready yet. Please wait.` Document the gesture in TESTING.md and in the
jar item's lore? — **no lore change** (parity); document only.

### D. Selftest and tests
Pure tests: merge planner, `EntityBlob` codec, tracking-table state machine (track → each untrack
reason → eligibility), jar-in-itself cycle check. Selftest: `item_tracking_idle` (0 host calls
with nothing tracked), `mob_scan_idle` (0 host calls with no player near a portal),
`entity_blob_roundtrip`, `hopper_merge_plan`.

## Acceptance
1. `scripts/dev.sh test`, `cargo build --release` (zero warnings), smoke with `jar selftest`
   green twice; `grep -rn execute_command src` → nothing.
2. `docs/TESTING.md` "Plan 08" manual script: throw a stack at the portal (arrives inside with
   name/enchantments intact), into a jar with a hopper behind the door (hopper fills first),
   throw from inside out, throw a jar into a jar, an item that sat next to a hopper (does **not**
   transfer — expected), two stacks of the same item thrown together, lead a cow/zombie through
   both ways, mob with armor and name tag, blacklisted villager stays, press 1–9 / F over a
   carried jar in the inventory, same with a full hopper, item leaving a carried jar lands in the
   carrier's inventory.
3. Report: per requirement done/deviation; for A1/A2 quote the master source lines that show what
   the drop, pickup and merge events carry and when they fire; the exact list of mob properties
   copied; per-tick host-call counts for (a) nothing tracked, (b) one item in flight near a
   portal; skill gaps.
