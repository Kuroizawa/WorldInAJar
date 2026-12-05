# Plan 12 — jar recall: last-holder tracking and the `/jar back` menu

**Goal.** A player who kept a jar in their inventory for `jar.last-holder-minutes` becomes its
"last holder"; `/jar back` opens a chest menu of their remembered jars and clicking one recalls
the actual jar into their inventory (recovery, never duplication). Replace the `back` stub.

**Read first:** `AGENTS.md`; workflow skill (R1–R14, §5); `pumpkin-plugin-dev` skill (both
banners) + `items-gui-commands-permissions.md` (§3 GUIs: `Gui`, `Screen` variants, `open_gui`,
click detection **without GUI identity**, no close API and the close-container packet note;
§2 giving items) and `lifecycle-events.md` (inventory click/close events on master);
`docs/port/PARITY.md` (D7, D12), `docs/port/UPSTREAM.md` rows G2–G5, I2;
*spec02* = `docs/port/java-spec/02-interior-commands-recall.md` §4.2 (`back`), §5 (all of
5.1–5.8), §11 "Recall". Host behavior: `.reference/pumpkin-master`.
Existing code: `src/carrier.rs` (round-robin inventory scan, sightings index, `find_carrier`,
`real_world_anchor`), `src/commands/stubs.rs`, `src/items.rs`, `src/drop.rs`, `src/deferred.rs`,
`src/doomed.rs`, `src/hooks.rs`, `wiaj-core::repo` (`last_holder`, `set_last_holder`).

## Requirements

**A. Holder tracking** — spec02 §5.4 `scanHolders` semantics (continuous possession for
`jar.last-holder-minutes`, what resets the timer, persistence through
`repository.set_last_holder`). Do **not** add a second inventory scan: extend the existing
carrier scan (4 players per 20 ticks) to feed a pure state machine in `wiaj-core`
(`HolderTracker`: `observe(player, jar, now_tick)`, `missing(player, jar)`, `-> Option<promote>`)
with tests for: promotion exactly at the threshold, interruption resets, two jars, player offline
(timer state is memory-only as in Java — confirm in §5.4), config value changes on reload
(§11 notes Java never re-applies it; here re-read it live). Because the shared scan visits a
player every ~`ceil(players/4)·20` ticks, measure possession in **ticks between observations**
and treat a jar as continuously held when it was present at every visit.

**B. `/jar back` command** — spec02 §4.2: player-only and permission checks in the Java order
(`WorldInAJar:back`), messages verbatim (§5.8), then `open(player)`.

**C. Menu** — spec02 §5.5: title, size (54 slots), item per remembered jar (appearance, name,
lore lines verbatim, sorted by UUID string). Java caps at 54 with no pagination (§11): add
pagination — 45 jar slots + bottom row with previous/next arrows and a page indicator (new
strings; put them in `text::msg`; arrows only when needed). `Gui` with grabbing and putting
disabled (`set_allow_grab_items(false)`, `set_allow_put_items(false)`).
Because click events carry no GUI identity (UPSTREAM G3): keep `open_menus: HashMap<PlayerId,
MenuState { page, slot → JarId, opened_tick }>`; set when `open_gui` is called, cleared on
`InventoryCloseEvent` (check it fires on master and for which closes), on quit, and when a click
arrives with a window type that is not the generic 9×6 screen; every click by a player with an
open menu is **cancelled** regardless of slot (top and bottom inventory) and handled by raw
slot < 54 (§5.6). After a successful recall or a page change, refresh by opening a new `Gui`
for the new page (there is no close API; if the close-container packet is in the supported
`send_packet` set — verify in master's `generated_packets.rs` — send it after a recall so the
menu closes like Java's `closeInventory`; otherwise leave the refreshed menu open and say so).

**D. Recall** — spec02 §5.7 `retrieve(player, jarId)` step by step, including every refusal and
message, adapted to what the API can reach:
1. Preconditions: jar exists, the player is its last holder, not reserved (`hooks::is_reserved`),
   interior ready, repository not poisoned; inventory must have a free slot **before** anything is
   removed (new message `§cYour inventory is full.` already exists).
2. Remove the existing physical copies, per jar state:
   - **placed** → the Java branch (record → carried, footprint glass → air); footprint chunks not
     loaded → the glass is removed by a D12 `ClearBlocksIf { only_if: glass }` deferred action
     (fixes the Java orphan-glass case of §11); occupants stay inside (as in Java);
   - **in an online player's inventory / ender chest** (other than the requester's own
     inventory — then it is simply "already there": follow §5.7 for that case) → remove that
     stack;
   - **in a container block** known to the sightings index and loaded → remove through the
     container API; not loaded → deferred removal: add a pure action
     `RemoveItemWithJarId { pos, jar }` (codec tests) that deletes the stack when the chunk
     loads;
   - **item entity** known to the sightings index: its stack cannot be read (UPSTREAM I2), but
     the plugin recorded the entity uuid when it saw the drop — remove that entity if it is
     loaded and still tracked/tagged as that jar's item; otherwise queue a deferred
     `RemoveEntity` at the last position **only if** the entity uuid is known;
   - **unknown / stale location** → nothing to remove now. To keep "recovery, not duplication"
     true, mark the jar's **item epoch**: store a small integer `epoch` in the record and in the
     item's custom data; recall increments the record's epoch and gives the new item with the new
     epoch. Any jar item the plugin later sees (place, scan, click, transfer, lore sweep) whose
     epoch is lower than the record's is a stale copy: it is deleted on sight (replace the slot
     with air / cancel the placement with `§cThis jar was recalled by its owner.`). Add `epoch`
     to `wiaj-core` record + item codec + repo JSON (default 0, backward compatible) with tests,
     and add the stale check to the single place where items are recognized
     (`items::jar_id`-level helper `classify(&ItemStack) -> Fresh(JarId) | Stale(JarId) | NotJar`)
     so every existing call site benefits; audit all call sites of `jar_id` and list them in the
     report.
3. Give the jar item (`make_jar` with occupants, stored name, new epoch) into the free slot found
   in step 1, update the sightings index, `hooks::preview::seal`/`refresh` and
   `hooks::spectator::placed`-style hooks exactly where §5.7 calls them, messages verbatim.
Order everything so that at no point two valid (same-epoch) items of one jar exist, and a
failure after removal but before giving cannot lose the jar (the epoch bump + give happen in the
same handler with no fallible host call in between; if `give` fails anyway → deferred
`DropItem` at the player's position).

**E. Bot scenario** `jar_back.scn`: requires a short threshold — the harness prepares the server
config; add a way for a scenario to set config keys before start (e.g. a `# config:
jar.last-holder-minutes=0.05` header honored by `scripts/bot-test.sh`, written into the plugin's
`config.toml` before the server starts; accept fractional minutes in the config type if it is an
integer today, keeping the Java default 5) → hold a jar past the threshold (assert the debug log
line of the promotion), place the jar, `/jar back` → menu opens (the bot must observe the
open-screen packet and slot contents; add that if missing) with one entry whose name/lore match;
click it → the placed glass is gone, the jar is in the inventory, the menu closed or refreshed;
recall again from the inventory state; put the jar in a chest? (needs chest windows — if the bot
cannot, manual); a second jar never held long enough is not listed; a stale copy: after recall,
a copy made beforehand with creative middle-click cannot be produced by the bot — instead use
the selftest to build an item with an old epoch and assert `classify` → `Stale` and the
placement refusal path.

**F. Selftest**: `holder_tracker_idle` (no extra host calls beyond the carrier scan),
`epoch_classify`, `back_menu_layout` (pure layout of 0, 1, 45, 46, 100 jars → pages/slots).

## Acceptance
`scripts/dev.sh test`, `cargo build --release` (zero warnings), smoke `jar selftest` twice,
`BOT_PORT=25620 scripts/bot-test.sh` all scenarios twice (known timing-marginal:
`preview_interior` line 87). `docs/TESTING.md` "Plan 12" manual script: recall from each
location (placed, friend's inventory, chest, dropped on the ground, unloaded area), menu with
more than 45 jars, a stale copy in a chest disappearing when touched. Report: per requirement
done/deviation; the call-site audit for `classify`; whether the menu can be closed
programmatically on master (cite `generated_packets.rs`); bot results.
