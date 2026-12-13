# Manual Testing Guide — World in a Jar (Pumpkin Port)

This document holds the interactive Minecraft-client verification scripts for each completed port
milestone. Automated unit tests (`scripts/dev.sh test`) and headless server smoke runs
(`scripts/dev.sh smoke`) cover pure logic, persistence, and console-drivable APIs; the checklists
below cover client-visible gameplay that cannot be verified without a connected client.

---

## Plan 02 — Bootstrap, Config, Persistence, Items, Recipes, Commands

### Deliberate Deviations from Java (Plan 02)

- **Full-inventory handling on `/jar create` and `/jar give`:** Java calls `addItem` and silently
  discards leftovers when a player's inventory is full. On Pumpkin, `items::give` scans slots
  `0..36` (hotbar first), aborts without creating the item when no slot is empty, and replies
  `§cYour inventory is full.`.
- **Recipe marker conversion (PARITY D6):** Pumpkin recipes output vanilla items without custom
  NBT (`minecraft:knowledge_book` for jars, `minecraft:debug_stick` for portal sides). The plugin
  converts unmodified markers into real jar / portal-side items 1–3 ticks after crafting, clicking,
  or joining.
- **Tab completion prefix filtering on `/jar give`:** Pumpkin's `/jar give <player>` filters online
  player name suggestions by the typed prefix (Java returned all online names unfiltered).

### Prerequisites

1. Build and start the server (`./scripts/dev.sh run`) and join with at least one Minecraft client
   (ideally two accounts: one opped, one non-op).
2. Verify `run/plugins/data/WorldInAJar/config.toml` and `jars.json` were created on startup.

### 1. Crafting Both Recipes & Marker Conversion

1. **Blank World Jar (`worldinajar:jar`):**
   - Open a 3×3 crafting table and arrange 7 glass blocks in a U shape (`"G G"`, `"G G"`, `"GGG"`).
   - Verify the preview shows a Knowledge Book (marker).
   - **Normal click:** take the result and place it in your inventory. Within a brief moment (1–3
     ticks), verify it transforms into a single `Glass` block named `World in a Jar` with lore:
     - `Place to create a miniature world`
     - `Footprint: 1x1x1, parts: 1`
   - Verify it does not stack with a second crafted jar (`MaxStackSize = 1`).
   - **Shift-click:** craft again using shift-click on the output slot. Verify the crafted marker
     still transforms into a real `World in a Jar` item in your inventory.
2. **Jar Portal Side (`worldinajar:portal_side`):**
   - In either the 2×2 inventory grid or a 3×3 crafting table, arrange 4 glass panes in a 2×2 square
     (`"PP"`, `"PP"`).
   - Verify the preview shows a Debug Stick (marker).
   - Test both **normal click** and **shift-click** on the output slot.
   - Within 1–3 ticks, verify each marker transforms into a `Purple Stained Glass Pane` named
     `Jar Portal Side` with the single lore line `Right-click an exposed jar side to install`.
   - Verify multiple `Jar Portal Side` items stack normally.
3. **Custom marker preservation:**
   - Give yourself a renamed or custom-data `minecraft:knowledge_book` or `minecraft:debug_stick`
     (if testing via admin tools) and confirm it is **not** converted by WorldInAJar.

### 2. `/jar create` (Free and Full Inventory)

1. With at least one empty slot in your hotbar or main inventory, run `/jar create`.
   - Expected chat message: green `Created a blank World Jar.`.
   - Expected item: blank `World in a Jar` placed in the first empty slot (hotbar `0..8` before
     main inventory `9..35`).
2. Fill all 36 storage slots (`0..35`) completely (offhand may be empty) and run `/jar create`.
   - Expected chat message: red `Your inventory is full.`.
   - Expected result: no item lost or overwritten; no blank jar added.

### 3. `/jar give`

1. Run `/jar give` with no player argument (as op or console).
   - Expected reply: red `Usage: /jar give <player>`.
2. Run `/jar give nobody`.
   - Expected reply: red `Player is not online.`.
3. Run `/jar give <online_player>` when `<online_player>` has an empty inventory slot.
   - Expected reply to sender: green `Gave a World Jar to <online_player>.`.
   - Expected result on target: receives a blank `World in a Jar` (no message sent to target).
4. Fill `<online_player>`'s 36 storage slots and run `/jar give <online_player>`.
   - Expected reply to sender: red `Your inventory is full.`.

### 4. Permissions (With and Without Op)

Test with a **non-op** player (default permissions):
1. `/jar` and `/jar unknown` → gold usage line:
   `/jar create, /jar give <player>, /jar list, /jar reload, /jar exit, /jar back, /jar admin <info|enter|exit>`.
2. `/jar create` → succeeds (`WorldInAJar:create` defaults to allow).
3. `/jar exit` and `/jar back` → red `This feature is not available in this build yet.` (allowed
   by default; stubbed until later plans).
4. `/jar give <name>`, `/jar list`, `/jar reload`, `/jar admin`, `/jar admin info`,
   `/jar admin enter foo`, `/jar admin exit`, `/jar selftest` → red `You do not have permission.`.

Test with an **op (level >= 2)** player:
1. `/jar list` → gold `World jars (<n>):` followed by one formatted line per stored jar.
2. `/jar reload` → green `WorldInAJar configuration and records reloaded.` (verify editing
   `jar.scale` in `config.toml` and reloading takes effect on the next `/jar create`).
3. `/jar give <name>` → succeeds.
4. `/jar admin` and `/jar admin bogus` → gold
   `/jar admin info, /jar admin enter <jar id or name>, /jar admin exit`.
5. `/jar admin enter` (no arg) → red `Usage: /jar admin enter <jar id or name>`.
6. `/jar admin info`, `/jar admin enter foo`, `/jar admin exit` → red
   `This feature is not available in this build yet.`.
7. `/jar selftest` → triggers selftest; server log prints `SELFTEST DONE ok=12 fail=0`.

### 5. Workstation Ingredient Protection (Crafting Grid, Anvil, Other Workstations)

1. **Player 2×2 crafting grid:** open your inventory and try clicking or placing a `World in a Jar`
   or `Jar Portal Side` into any of the four crafting input slots (also try hotbar number-key
   swaps). Expected: click is cancelled; item cannot enter the crafting grid.
2. **3×3 Crafting Table:** open a crafting table and try both direct clicks, hotbar number-key
   swaps, and shift-clicking a jar or portal side from your inventory. Expected: all cancelled so
   jars cannot be consumed by glass recipes (including the jar recipe itself).
3. **Anvil:**
   - Place a `World in a Jar` into **slot 0** (left rename slot) by clicking directly → **allowed**
     so jars can be renamed.
   - Try placing a `World in a Jar` or `Jar Portal Side` into **slot 1** (right material slot), or
     shift-clicking one from your inventory while the anvil is open → **cancelled**.
4. **Other workstations (sanity check):** verify jars / portal sides are also blocked from input
   slots (direct and shift-click) in Crafter, Grindstone, Smithing Table, Stonecutter, Loom, and
   Cartography Table, while still freely movable inside normal chests / barrels.

### 6. Tab Completion of Every Subcommand

1. Type `/jar ` (and aliases `/worldinajar `, `/wiaj `) and press Tab:
   - Verify suggestions include `create`, `give`, `list`, `reload`, `exit`, `back`, `admin`,
     `selftest`.
2. Type `/jar give ` and press Tab (and type a partial prefix of an online player's name):
   - Verify online player names are suggested and filtered by prefix.
3. Type `/jar admin ` and press Tab:
   - Verify suggestions include `info`, `enter`, `exit`.
4. Type `/jar admin enter ` and press Tab (as op, when jars exist in `jars.json`):
   - Verify jar custom names and UUIDs are suggested and filtered by prefix (empty for non-op).

---

## Plan 03 — Interior World, Generator-Built Shells, Sessions, Enter/Exit, Admin Commands

### Deliberate Deviations from Java (Plan 03)

- **Generator-built shells instead of block-edit build/repair jobs:** On Pumpkin, chunks load only
  around players, writes to unloaded chunks vanish, and nothing can force-load a chunk. The barrier
  shell of each jar cell is therefore generated on demand by the custom `InteriorGenerator` when
  chunks are first generated rather than written by a build/repair queue; there are no bedrock
  readiness markers.
- **Unloaded outside chunk during `/jar exit` clog check:** Java force-loads the door's outside
  chunk to inspect the door and front block. On Pumpkin, if the outside chunk is unloaded
  (`get_chunk` returns `None`), `/jar exit` still requires the jar to be placed and treats the door
  as not clogged-by-collision.
- **Per-world `mob-spawning` game rule (PARITY D9):** Game rules are global on Pumpkin, so
  `interior.mob-spawning = false` is logged once and not applied globally.
- **`/jar admin info` occupants line:** In addition to the 7 Java info lines, `/jar admin info`
  appends an `Occupants:` line listing online players with confirmed sessions in the inspected jar
  (or `none`).

### Prerequisites

1. Build and start the server (`./scripts/dev.sh run`) and join with two Minecraft clients (one op
   account for `/jar admin`, plus a second account for multi-occupant testing).
2. Create or seed at least one jar record in `run/plugins/data/WorldInAJar/jars.json` (plans 04/05
   will add placing a crafted `/jar create` jar block; for Plan 03 testing, create a jar record or
   use `/jar list` to obtain an existing jar's UUID or name).

### 1. Admin Entry, Barrier Box Geometry, and F3 Verification

1. Run `/jar admin enter <jar id or name>` as an op player.
   - Expected chat message: green `Entered jar <name or id>.`.
   - Expected position: lands on the floor of a room of `scale³` free blocks (default `scale = 8`
     → `8 × 8 × 8`) that is closed by a one-block barrier shell **outside** the room (one layer
     below the floor, above the ceiling and beyond each wall).
   - Open F3 and confirm your current dimension/world is the interior world (`world_in_a_jar`).
2. Walk against all four interior walls, jump against the ceiling (or fly in creative), and check
   the floor:
   - Expected: every face is solid `minecraft:barrier` and blocks walking out.
3. Run `/jar admin info` while inside the jar:
   - Expected: prints the jar's id, owner, scale, footprint, world/anchor/portal, interior cell
     index & origin, and `Occupants: <your name>`.

### 2. `/jar admin exit` and `/jar exit`

1. While inside the jar, run `/jar admin exit`:
   - Expected: returns you to the jar's outside location (or default world spawn if unplaced) with
     green `You were forced out of the jar.` (spec02 §4.3 step 8).
   - Running `/jar admin exit` again while outside prints red `You are not inside a jar.`.
2. Re-enter the jar with `/jar admin enter <jar id or name>`, then test `/jar exit`:
   - If the jar is placed with an unobstructed glass door and non-blocking front block, `/jar exit`
     teleports you outside the door **without any message** (spec02 §4.2: `EXITED` sends none).
   - If the jar is unplaced or the outside door/front block is obstructed, `/jar exit` replies red
     `The jar door is clogged. You cannot leave.` and leaves you inside.

### 3. Session Persistence Across Disconnect and Server Restart

1. Enter a jar with `/jar admin enter <id>`, walk to a distinct corner inside the barrier box, and
   note your exact `(x, y, z)` coordinates.
2. Disconnect from the server and rejoin:
   - Expected: within ~0.5 seconds (10 ticks), you are restored back inside the same jar at the
     same coordinates.
3. While still inside the jar, stop the server cleanly (`/stop`), restart it (`./scripts/dev.sh run`),
   and rejoin:
   - Expected: `sessions.json` persisted your session across the restart, and you are restored back
     inside the jar at the same coordinates.
4. Pumpkin puts a player who quit inside a plugin world back into the **default** world, at the
   same coordinates, *before* the plugin's join handler runs; the plugin keeps the session for an
   offline (or just re-added) player and teleports them back about 0.5 s after the join. Check:
   - While you are **offline** (after step 2's disconnect, before rejoining), open
     `run/plugins/data/WorldInAJar/sessions.json` (it is rewritten about a second after the quit):
     expected one entry with your player UUID, the jar id and your last position — never an empty
     `"sessions": []`.
   - Disconnect and rejoin **twice in a row** within a second (the second quit happens before the
     restore teleport of the first join): expected you end up inside the jar again.
   - Stop the server while you are still inside, start it, **wait a minute before joining**, then
     join: expected restored inside the jar (the session survives a restart with the player offline;
     `/jar admin info` lists you).
   - Rejoin when the jar record was deleted in `jars.json` meanwhile (stop the server, edit the
     file, start, join): expected red `The jar you were in no longer exists.`, since plan 13 you are moved to the jar's
     last anchor in front of its door (the world spawn for an old session without a stored anchor), and
     `/jar admin info` says `You are not inside a jar.`
   - While the restore is pending you stand in the main world at the interior coordinates. If a
     placed jar's portal happens to be at those coordinates you must **not** be sent through it.

### 4. Multi-Occupant Tracking

1. Have both accounts enter the same jar (e.g., op uses `/jar admin enter <id>`, and second op
   account also runs `/jar admin enter <id>`).
2. Run `/jar admin info` while inside the jar:
   - Expected: the `Occupants:` line lists both online player names.
3. Have one account run `/jar admin exit` and re-run `/jar admin info`:
   - Expected: only the remaining account is listed under `Occupants:`.

---

## Plan 04 — Cell Snapshots, Live Scanner, Generator Content, Deferred-Action Queue

### Deliberate Deviations from Java (Plan 04)

- **Snapshot-backed persistence and generator blueprints instead of live region copy (PARITY D1, D2, D4):**
  Pumpkin cannot force-load chunks synchronously and writes to unloaded chunks vanish. Instead of
  reading/writing unloaded interior cells directly during combine/detach, WorldInAJar maintains a
  paletted per-cell snapshot (`cells/<cell>.wjs`, storing portable block state strings rather than
  numerical state IDs) updated while a player occupies the jar and consumed by `InteriorGenerator`
  when fresh chunks are generated.
- **Persistent deferred-action queue (PARITY D12):** Edits targeting unloaded chunks (block edits,
  block entity NBT restoration, conditional clears, entity spawns, container item insertions) are
  stored in `deferred.json` and applied once a player comes within view distance and loads the
  chunk. Unresolvable or repeatedly failing `InsertItem` entries are never deleted; after 600
  loaded-chunk attempts they are moved to the `"stuck"` recovery list in `deferred.json` with a
  warning log.
- **`set_block_entity_nbt` coordinate override:** Pumpkin's host (`pumpkin-wasm-host-v0_1`)
  overrides `x`/`y`/`z` from the target `BlockPos` itself, while WorldInAJar also validates and
  patches top-level `x`/`y`/`z` `TAG_Int` fields beforehand so malformed NBT is dropped cleanly
  instead of trapping the WASM guest.

### Prerequisites

1. Build and start the server (`./scripts/dev.sh run`) with debug logging enabled for `WorldInAJar`
   (or check the server log) and join with an op Minecraft client.
2. Ensure at least one jar record exists in `run/plugins/data/WorldInAJar/jars.json` (obtain its
   UUID or custom name via `/jar list`).

### 1. Live Scanning, Block Entities, and Snapshot Persistence on Leave

1. Enter the jar with `/jar admin enter <jar id or name>`.
2. Inside the jar, build a small recognizable structure (e.g., stone, oak stairs, redstone lamp)
   and place a **chest** containing several items (e.g., diamonds and named/enchanted items).
3. While still inside the jar, run `/jar selftest` (or from the server console):
   - Expected: `SELFTEST DONE ok=<N> fail=0` (all checks green while the scanner is active).
   - Check the `SELFTEST INFO budget_stats: ema=<X>ms overruns=<Y>` line in the server log and
     confirm the tick EMA stays under the configured `performance.max-millis-per-tick` budget
     (default `4.0 ms`).
4. Leave the jar using `/jar admin exit` (or `/jar exit` / disconnecting).
5. Check the server log and data folder:
   - Expected debug log line:
     `snapshot saved cell=<n> sections=<k> block_entities=<m>` with `k >= 1` and `m >= 1`.
   - Expected file on disk: `run/plugins/data/WorldInAJar/cells/<n>.wjs` exists and is non-empty.

### 2. Server Restart Integrity Check

1. Stop the server cleanly (`/stop`) and restart it (`./scripts/dev.sh run`).
2. Rejoin and enter the same jar again (`/jar admin enter <jar id or name>`).
   - Expected: every block you built and the chest with all of its items are intact.
3. Verify `run/plugins/data/WorldInAJar/deferred.json` is valid JSON with no unexpected `"stuck"`
   entries.



## Plan 05 — Placing, Breaking, Entering, Exiting, Portal Side, Glass Protection, Item Drops, Lore

### Deliberate Deviations from Java (Plan 05)

- **No async interior build.** The interior is generator-built, so "Jar placed" is immediately
  followed by a usable jar; the Java "not ready" window after placing does not exist (clicks and
  breaks only get the "not ready" message while a combination/detach reserves the jar — plan 06).
- **Explosions and pistons** cannot filter block lists (Pumpkin events carry none). TNT-broken glass
  is restored by an integrity repair (within about one second at worst) instead of never breaking;
  pistons are blocked when a jar block lies on the push line (up to 13 blocks ahead).
- **Lore refresh** covers online players' inventories and ender chests (up to 4 players per tick,
  at most once per jar per 20 ticks). Jar items lying on the ground, in the cursor or in open
  containers cannot be rewritten by the API; their lore is rebuilt whenever the jar is picked up.
- **Anvil renames** are detected by a 20-tick poll of the hands of 8 players per run, and when a
  jar is placed. A jar item with the default name never clears a stored name.
- **Item drops** use Pumpkin's native container scatter (PARITY D7): a temporary barrel is placed in
  a free air block of a loaded chunk, the exact item stack is moved into it and the barrel is
  replaced by air, which scatters the stack as item entities (no command is run, so ops see no
  command feedback; no mob and no game rule is involved). When the chunk is not loaded or no free
  block is found, the item goes into the player's inventory, otherwise into the persistent deferred
  queue (`deferred.json`, kind `drop_item`) and is dropped as soon as the chunk is loaded. Nothing
  is ever discarded.

### Prerequisites

1. Build and start the server (`./scripts/dev.sh run`), join with an op Minecraft client in
   survival mode on a flat area with a few loaded chunks around you.
2. `/jar create` gives a blank jar (or craft one with 7 glass in a U shape). Have a second player
   (or a second client) available for steps 9 and 13. Keep `debug` logging on for `WorldInAJar`:
   every click decision is logged as `interact <pos> face=… -> <Decision>`.

### 1. Placing a Jar

1. Stand facing north (look at -Z) and right-click the ground with the blank jar.
   - Expected: a glass block appears, the message `Jar placed. Right-click the side facing you to
     enter.` is shown, the jar item is consumed. The portal (door) side is the side facing **you**
     (south side when you look north).
2. Missing space (`There is not enough empty space for this WxHxD jar assembly.`) cannot occur for
   a 1x1x1 jar, because vanilla only lets you place into an empty block. Test it once plan 06
   (combined jars) exists: place a 2x1x1 jar so that its second cell would overlap a block.
   Until then the message builder and the footprint math are covered by unit tests
   (`placement_origin_and_footprint_single_and_l_shape`) and the text catalogue selftest.
3. Creative mode: place a jar bound to an existing placed jar (`/jar give`, creative, place the
   same item twice).
   - Expected: the item is **not** consumed; the second placement creates a **new blank jar** (a
     different interior) with the same shape.

### 2. Entering

1. Right-click the **portal face** (the face you were looking at when you placed it) with an empty
   hand: you are teleported inside the jar (no message).
2. Right-click any other face: nothing happens (no teleport, no message).
3. Remove the `WorldInAJar:enter` permission (`/gp`/op settings) and click the portal face:
   - Expected: `You do not have permission to enter jars.` and the click is not cancelled.
4. Put a full block (stone) in front of the portal face and click the portal face:
   - Expected: `The jar door is clogged.`; remove the block and entering works again.
5. Sneak-click the portal face with a non-jar, non-empty item: you still enter (Java parity).

### 3. Exiting

1. Inside the jar, right-click the **wall on the door side** (the barrier layer just behind your
   arrival point, outside the room): you are teleported out in front of the portal.
2. Re-enter and use `/jar exit`: same result.
3. Re-enter, then place a stone block in front of the portal from outside using a second player
   (or break out via `/jar admin exit`), then try both exits from inside:
   - Expected for the wall click and for `/jar exit`: `The jar door is clogged. You cannot leave.`

### 4. Breaking / Picking Up

1. Break the glass of the placed jar (survival, any tool or bare hand).
   - Expected: **all** glass of the jar disappears and a **jar item** drops on the ground (a few
     blocks of scatter are normal). Pick it up: it has the jar name, lore (`Contains a persistent
     miniature world`, `Footprint: …`, `Players inside: None`) and keeps the same interior.
2. Place the item elsewhere: the jar's interior (blocks you built, a chest) is the same, and the
   portal is on the side facing you only for a *new* jar — a moved jar keeps its original portal face.
3. While a friend stands inside, break the jar:
   - Expected: the friend stays inside the interior world; the dropped item's lore lists
     `Players inside (1):` and `- <friend>`. Place it again: the friend can walk out through the
     inner wall into the new location.
4. Inside the interior, try to break the barrier wall in creative mode:
   - Expected: `The glass boundary of a jar cannot be broken.` and the barrier stays.
5. Sneak-break a **single-part** jar: normal pickup. (Combined jars: the part is detached — see
   Plan 06 below.)

### 5. Portal Side

1. Sneak + empty hand + right-click the portal face of a placed jar:
   - Expected: `Portal side removed.`, a `Jar Portal Side` item drops next to the face, the portal
     no longer works (right-click does nothing).
2. Pick the portal side up, hold it and right-click a **side** face (not top/bottom):
   - Expected: `Portal side installed.`, one item consumed (also in creative); that face is now the
     portal. Right-click the same face again with another portal side: `This jar already has a
     portal side. Remove it first.`
3. Hold a portal side and right-click the top face: nothing happens.

### 6. Persistent Anvil Name

1. Rename a jar item in an anvil (`Garden`). Hold it for a second (≤ 20 ticks), then place it.
2. `/jar list` shows `Jar "Garden"`; break the jar: the dropped item is still called `Garden`;
   place it again: the name persists.

### 7. Protection and Repair

1. TNT next to a placed jar and ignite it from a distance:
   - Expected: the glass may break briefly, but is restored within about a second; no glass item
     drops.
2. Place a piston (sticky or not) so that it pushes toward the jar glass and power it:
   - Expected: the piston does not move (extend and retract are cancelled when a jar block is on
     its push line, up to 13 blocks away).
3. As an op, run `/setblock <x> <y> <z> air` on a glass block of a placed jar:
   - Expected: the glass is restored (immediately if the command fires a break event, otherwise
     within the sweep, 4 jars per tick).

### 8. Item Drops (Native Container Scatter)

1. Fill your inventory completely (36 slots), stand next to a placed jar and break it:
   - Expected: the jar item appears on the ground next to the jar (scattered, a short pop). No chat
     message such as "Modified entity data" appears, no bat is visible, and no barrel flashes.
2. Do the same with `/gamerule doMobLoot false`:
   - Expected: identical to step 1 (the game rule is irrelevant).
3. Detach a part or remove a portal side so the portal-side item is dropped:
   - Expected: it lands on the ground at the jar, exactly like step 1.
4. Look at the console after the drops:
   - Expected: no `ERROR` line; with debug logging, a `drop_stack ok ... in <time>` line (a few ms).
5. The unloaded-chunk fallback (`Failed` → persisted `drop_item` entry in `deferred.json`) cannot be
   triggered by hand reliably; it is covered by `drop_stack_failure_defers` in `/jar selftest` (see 10).

### 9. Lore of Carried Jars

1. Place a jar, enter it with a friend (or as op: `/jar admin enter <name>`), then have the friend
   stay inside while you break the jar from outside and pick the item up.
   - Expected: the lore of the item in your inventory lists `Players inside (1):` / `- <friend>`.
2. As op, run `/jar admin exit` as the friend (or let the friend log out).
   - Expected: within about a second the lore of the item in your inventory changes to
     `Players inside: None`.

### 10. Selftest

1. Run `/jar selftest` from the console or in game.
   - Expected: `SELFTEST DONE ok=<N> fail=0` including `glass_state_resolved`, `face_from_eye`,
     `piston_line_helper`, `interact_dedupe`, `integrity_sweep_idle`, `lore_idle` and
     `drop_stack_failure_defers`. `drop_stack_creates_item` needs a loaded chunk: in the headless smoke
     run (no player online) it prints `SELFTEST SKIP drop_stack_creates_item (needs a loaded chunk)`; with
     a player online it runs the real scatter and its INFO line reports the `drop_stack` time.

## Plan 06 — Combining Jars and Detaching Parts

### Deliberate Deviations from Java (Plan 06)

- **No block is copied between interior cells.** A combination or detachment creates records in
  NEW cells and composes the old snapshots into them; the chunk generator builds the new interior
  the first time somebody enters. Old cells are abandoned (never wiped, never reused); their
  snapshot files are deleted when the operation completes.
- **Planning is synchronous** (it is pure and tiny); the "async plan, re-validate on the server
  thread" hop of Java does not exist. Only the held item is re-checked.
- **Occupants are teleported.** Java moved entities with the block copy. Here every online player
  inside an old cell is teleported to the matching position of the new cell when the compose job
  completes (a second or less), and persisted sessions of offline players are rewritten. Non-player
  entities in the old cells are **not** moved yet (plan 07).
- **A failed detach plan restores the glass block** that vanilla already removed (the Java plugin
  left a hole).
- **Jar deletion after a failed combination is deferred.** Java deleted at once when it could not
  find the item; here the jar is only put on a "doomed" list (`jars.json` key `doomed`) for 5
  minutes and deleted only if nobody sees its item meanwhile (and a last inventory search at the
  end finds nothing). You will practically never see this; to test it see step 12.
- The detached jar item drops at the centre of the broken block (Java: at its corner).

### Prerequisites

1. Server running, two op clients (call them A and B) in survival mode on a flat area with all
   chunks around loaded (stay within a few chunks). `debug` logging on for `WorldInAJar`.
2. A has several blank jars (`/jar create`, run it repeatedly). One of the jars is *prepared*:
   place it, enter it (right-click the portal face), build something recognizable (a stone
   column, a **chest with a few items**, a torch), leave, break the jar and keep the item. Call it
   `PREPARED`.
3. Place a **target** jar (blank, `/jar create`) in the middle of the flat area with free space of
   at least 3×3×3 blocks around it. It faces you (the portal is on the side facing you).

### 1. Attach a blank jar on each of the 6 faces

For each face (north, south, east, west, top, bottom): place a fresh target, then **sneak** +
right-click that face of the target glass with a blank jar in the main hand.
- Expected: `Jar attached. Its interior is being prepared in the background.`; the held jar is
  consumed; a second glass block appears **adjacent to the clicked face** (the new part); the
  jar is now a 2-cell jar (hover: no change; enter and check: one connected 2-cell interior with
  no wall between the two cells).
- Breaking the combined jar (without sneaking) gives the whole jar back as one item; its lore says
  `Footprint: 2x1x1` / `1x2x1` / `1x1x2`.
- The bottom face needs one free block below the target; the top face one above.

### 2. Attach a jar that has builds (`PREPARED`) — interiors side by side

1. Place a target jar; sneak + right-click its east face with `PREPARED`.
   - Expected: success message; the `PREPARED` jar is consumed and its glass now stands east of the
     target (the contact cell lands on the block next to the clicked block).
2. Right-click the portal face of the combined jar and enter.
   - Expected: the target's (empty) interior and the `PREPARED` interior are **side by side with
     no wall between them**; the stone column, the torch and the **chest with all its items**
     are intact. The outer shell (barrier) surrounds both.
3. `/jar list`: the target jar's name and id are unchanged; `PREPARED`'s id is gone from the list.
4. Restart the server (`stop`, start again) and enter again: everything is still there.

### 3. Every refusal message

Perform each and check the exact message, and that nothing changes (item not consumed):
1. **Already joined side**: on a combined jar, sneak-click a face that already touches another
   cell of the same jar with a jar → `That side is already joined to this jar.`
2. **Portal on that face**: sneak-click the exact portal face (the door cell and face) with a jar →
   `Remove the portal side before attaching a jar there.`
3. **Different scale**: set `jar.scale` to a different value in `config.toml`, `/jar reload`, create
   a new jar with the other scale, and attach it to an old-scale jar →
   `Jars created with different interior scales cannot be attached.` (a *blank, id-less* item
   adopts the target's scale instead; a jar from `/jar create` or the recipe is such a blank item:
   its custom data has **no `jar_id` until it is placed**, spec01 `idKey`; only a jar that was
   placed once, picked up again or `/give`-copied has an id, so use one of those for this step.)
4. **Size limit**: set `jar.max-combined-size: 2`, `/jar reload`, attach a third cell to a
   2-cell jar → `The held jar does not fit on that side or exceeds the size limit.`
5. **No space**: put a block where the new part would stand (or stand next to a wall) →
   `The held jar does not fit on that side or exceeds the size limit.` (same message; also when the
   chunk is not loaded).
6. **Cannot be attached**: hold a jar that is currently *placed* (`/give`-copy in creative: place a
   jar, then hold a creative copy of its item) or the target's own item → `That jar cannot be
   attached.`
7. **Jar being changed**: start a combination of a **big** prepared jar and immediately
   (within about a second) sneak-click the target again, or try to break/enter it →
   `That jar world is not ready yet. Please wait.` / `One of those jars is already being
   changed.` (the exact message depends on which check fires first; none of them may change
   anything).
8. Not ready: `The target jar world is not ready yet. Please wait.` and `The held jar world is not
   ready yet. Please wait before combining it.` appear only while the interior world is not ready
   (start of the server).

### 4. Both jars have a portal / only the source has one

1. Both target and source have their portal (the default): attach.
   - Expected: the combined jar keeps the **target's** portal; a **Jar Portal Side** item drops at
     the clicked block (the source's unused portal).
2. Remove the target's portal (sneak + empty hand on the portal face), attach a jar that has its
   portal: the **source's** portal is adopted when its front is free (no portal side item
   drops, the combined jar can be entered through the source's door); when the front cell of the
   source's portal is covered by the target, the portal is lost and a Portal Side item drops.

### 5. A friend inside each jar

1. A holds `PREPARED` with B inside it (B was inside when A broke the jar: B stays in the interior).
   A sneak-clicks the target (with C standing inside the target, `/jar admin enter <id>`).
2. Expected: within about a second both B and C are teleported to the **matching spot** inside the
   combined interior (same position relative to their old cell; C in the target part, B in the
   source part). Neither is dropped out of the jar by the sync. Their lore entries (`Players
   inside`) on carried items update.
3. B and C can walk out through the inner wall (`/jar exit`) afterwards.
4. During the second of the change `/jar exit` gives `That jar world is not ready yet. Please
   wait.`

### 6. Detach a part

1. Build a 2-cell jar (step 1). **Sneak**-break the glass of the cell **without** the portal.
   - Expected: `Jar part detached. Its interior is being prepared in the background.`; that glass
     disappears; a **jar item** drops (its lore: `Footprint: 1x1x1`, `Players inside: None`);
     the other glass stays.
2. Enter the remaining jar: a single-cell interior, intact (anything built in that half is still
   there). Place the dropped item elsewhere and enter it: it contains what was built in the
   detached half.
3. Repeat with the cell **with** the portal: the **portal follows the detached part** (the dropped
   jar has a portal; the remaining jar has none).
4. Normal (non-sneak) break of a combined jar still picks the whole jar up.

### 7. Detach while somebody stands in the detached part

1. B enters a 2-cell jar and stands in the cell that will be detached. A sneak-breaks that cell.
   - Expected: B is teleported to the matching spot inside the **detached** jar's interior (the
     item A picked up); A's item lore lists B. B still can `/jar exit` (a carried jar:
     follow-carrier spectating or ejection to the carrier, plan 09).
2. B in the **other** cell: B ends up in the remaining (still placed) jar.

### 8. Failed plan restores the glass

1. Sneak-break the glass of a jar that has **one** part and is a single-cell: normal pickup, not
   a detach.
2. Break a part of a combined jar while another operation reserved it (use the two-client race of
   step 3.7): the broken glass block is **put back** and `That jar is already being changed.`
   appears.

### 9. Restart in the middle of a combination

1. Combine a large prepared jar into a target, and **kill the server process** (`kill -9`)
   immediately after the success message.
2. Start the server again.
   - Expected: no jar is lost (`/jar list` shows the target; the old snapshot files in
     `plugins/data/WorldInAJar/cells/` still exist and nothing was deleted), and **no item is
     duplicated** (the consumed item stays consumed). Since Plan 07 F the interrupted combination
     is also **finished on start** (journal `pending_ops.json`): see Plan 07 step 13.

### 10. Performance

1. Combine two 5-cell jars along an axis (limit 9) and watch the console: no
   `Tick loop EMA … exceeds budget` warning; `jar.max-combined-size: 9` with a 9×9×9 target and
   attaching a jar must answer `The held jar does not fit on that side or exceeds the size limit.`
   immediately.

### 11. Entry points that answer "not ready" while a jar is reserved

While a combination is running (first second after attach) each of these must refuse for the
involved jars: place the item, break the glass, right-click the portal face, right-click the
inner exit wall, `/jar exit`, `/jar admin enter <id>`, `/jar admin exit` (and a relog of an
occupant is retried after a moment). Nothing may crash, and the integrity sweep must not repair
glass of a reserved jar.

### 12. Deferred deletion of a lost source jar (optional, needs two minutes)

Cannot be provoked normally. To see the mechanism: with debug logging, attach a jar and check the
log for `jar … combined into cell …`; nothing is doomed. (The doomed list is covered by
`doomed_flow` in the selftest and by unit tests.)

### 13. Selftest

1. Run `/jar selftest` from the console.
   - Expected: `SELFTEST OK combine_reservation`, `doomed_flow`, `combine_records_flow`,
     `detach_records_flow`, `combine_completion_flow` and `SELFTEST DONE ok=<N> fail=0`.

## Plan 07 — Walking through portals, carried jars, jar locations, isolation

### Deliberate Deviations from Java (Plan 07)

- **Walk-through is polled once per tick** (no move event on Pumpkin), only for players that stand
  inside a jar or next to a placed jar with a portal. Fast flight (more than about one block per
  tick) can skip over the 0.95-block-deep approach window.
- **Walk-through never checks the enter permission, door clogging or whether a placed jar is ready**
  — exactly like Java (spec03 Part D #33). A player without `WorldInAJar:enter` can still walk
  through a portal. This is *known Java behavior*, not a bug of the port.
- **Where a carried jar is** comes from an index (`sightings` in `jars.json`) updated by events and a
  slow scan (4 players per second), not from a search of the whole server. A jar in a chest nobody
  opened since the last restart, or in an unloaded chunk, is "unknown": `/jar admin exit` then
  falls back to the last placed position (+0.5, +1, +0.5), or the spawn of the first world.
- **Teleports out of / into a jar** are cancelled by the guard (verified in the host: cancelling a
  cross-world move skips it completely). The redirect "into a jar" is *cancel, then teleport to
  the jar one tick later*.
- **Respawn inside a jar** is applied through `PlayerSpawnLocationEvent` (the respawn position is
  honoured by the host) and double-checked one tick after `PlayerRespawnEvent`.
- **Weather inside a jar** cannot be per world on Pumpkin (PARITY D9): occupants get per-player
  clear weather (plan 03); nothing more is done.
- **`interior.mob-spawning: false`** is applied through the void biome of **newly generated**
  chunks only. Cells generated before the change keep their biome.
- **Beds** are recognised by the block name ending in `_bed`; the main/off hand cannot be told
  apart (the interact event has no hand).
- New message (not in Java): `You were outside any jar and were returned to the world.`

### Prerequisites

- Server with the plugin, two players ideally (A and B), a flat area, a jar with a portal side
  (place a jar: the portal faces you). `isolation.teleports` and `isolation.respawns` are `true`
  (default). Operator for `/tp`, `/kill`, `/gamemode`.
- Watch the console; set the log level to `debug` to see the `walk-through:`, `guard(...)` and
  `respawn of ...` decision lines.

### 1. Walk into the portal face (enter)

1. Stand 3 blocks in front of the jar's portal face and walk straight into the glass face.
   - Expected: you are teleported into the jar, **1–2 blocks in front of the inner wall** (centred
     on the door), looking the way you looked; your running speed is kept. No message.
2. Repeat sprinting, then jumping while sprinting, then sneaking slowly.
   - Expected: every variant enters. Walking *past* the face (parallel to it) or standing still
     next to it does **not** enter.
3. `/jar admin info` (or the lore of a carried jar of the same id) lists you as an occupant.

### 2. Walk into the inner door wall (exit)

1. Inside, walk into the wall that holds the door (the portal is at the placed jar's door).
   - Expected: you appear outside the jar, **about 1 block in front of the portal face** (not
     inside the glass), facing the way you faced; velocity kept.
2. Immediately walk back into the face (within 5 ticks, 0.25 s).
   - Expected: nothing happens for 5 ticks (cooldown); after that the walk-through works again.
     No ping-pong: after an enter or exit you do not bounce back by yourself.

### 3. Known Java behavior: no permission / clog checks

1. Remove the `WorldInAJar:enter` permission from B (or use a non-op) and block the outside of the
   portal with a stone.
   - Expected: right-clicking the face says `You do not have permission to enter jars.` / `The jar
     door is clogged.`, but **walking into the face still enters** (as in Java).

### 4. A friend carries your jar

1. Enter your jar. Have the other player take the jar item (`/jar back` is plan 10; use creative
   mode to pick it up, or break the jar with a friend).
2. While you are inside the carried jar, walk into the door wall.
   - Expected: you are ejected **at the carrier's position** (0.2 blocks above it), facing the way
     the carrier faces.
3. Right-clicking the same wall (plan 09) will start spectating; not part of this plan.

### 5. Jar in a chest / dropped on the ground

1. Enter a jar, let a friend pick the jar up and **put it into a chest**, close the chest.
2. Wait about 2 seconds, then `/jar admin exit` (needs `WorldInAJar:admin`).
   - Expected: you arrive on top of that chest (block + 0.5, +1, +0.5).
3. Repeat with the friend **dropping** the jar (Q): you arrive at the dropped item.
4. Repeat with the jar in the friend's **ender chest**: you arrive at the friend.
   - If the jar was moved out of sight (unknown holder), `/jar admin exit` brings you to the last
     placed spot (+0.5, +1, +0.5) of the jar.

### 6. Teleport guard

Each step needs `isolation.teleports: true`.

1. From outside, as an operator: teleport yourself into the interior coordinates of a jar (use a
   command or plugin that switches to the interior world; `/jar admin info` shows the cell).
   - Expected: you do **not** end up in the interior; you are brought to the jar
     (`That destination is inside a jar. You were brought to the jar itself.`).
2. Inside a jar, leave the interior world (`/spawn`, or `/execute in minecraft:overworld run tp @s
   <x> <y> <z>`).
   - Expected: cancelled, `You cannot teleport out of a jar.` (A.13 step 6: only when the
     destination is in another world.)
   - A plain `/tp @s <x> <y> <z>` stays in the interior world, so it is a "both inside" move
     (A.13 step 5): to a point outside every cell it is cancelled with `You cannot teleport from
     one jar into another.` (jar → free space of the interior world counts as another jar); inside
     the same jar it is allowed.
3. Inside jar A, teleport (command / plugin) to inside jar B.
   - Expected: cancelled, `You cannot teleport from one jar into another.`
4. Inside a jar, throw an **ender pearl** inside the same jar.
   - Expected: it works (same jar). Throwing it so it would land in another jar or outside is
     blocked by the glass boundary.
5. A jar placed **inside another jar's interior**: teleport into it from outside the whole system.
   - Expected: `You cannot teleport into a jar from outside.` (its anchor is in the interior world).
6. Set `isolation.teleports: false`, `/jar reload`: steps 2–3 now work (the teleport is allowed);
   a player who ends up in the interior world outside every jar is returned after about 2 seconds
   (step 9).

### 7. Death inside a jar and the bed

1. Enter a jar and `/kill`. Respawn.
   - Expected: you respawn **inside the same jar**, at its entry spot (not in the main world).
2. Place a bed inside the jar and right-click it (day or night).
   - Expected: `Respawn point set for this jar.`, you do **not** sleep. `/jar admin info` shows
     `Respawn point: set`. `/kill`: you respawn at the bed.
3. Break the bed, `/kill`: the saved point is still inside the jar, so you respawn there (Java
   does not re-check the block).
4. Set `isolation.respawns: false`, `/jar reload`, `/kill` inside the jar: you respawn in the main
   world (no stranding in the interior). Beds then behave like vanilla beds (they can be slept in
   but no jar respawn point is set).

### 8. Disconnect inside a jar at the moment of a teleport

1. Enter a jar and log out; log in again: you are put back inside the jar (plan 03).
2. Log out in a jar that is then broken/picked up: you return outside (plan 03).

### 9. Strayed in the interior world

1. As an operator in survival mode, get into the interior world outside every jar (for example
   with `isolation.teleports: false`).
   - Expected: after about 2 seconds `You were outside any jar and were returned to the world.` and
     you stand at the spawn of the main world.
2. Creative or spectator mode **with `WorldInAJar:admin`**: you are left alone.

### 10. Mob spawning

1. Set `interior.mob-spawning: false`, `/jar reload` (the console logs a warning that only newly
   generated chunks are affected), create and enter a **new** jar, wait 3 minutes at night.
   - Expected: no natural mob spawns inside the jar. A jar created before the change may still
     spawn mobs.

### 11. Spectator / lore bookkeeping

1. Switch to creative / spectator while inside a jar: the occupant list in the lore of the jar
   item updates within a second or two (spectators are hidden).
2. Quit and rejoin: the lore of carried jars is refreshed; nothing breaks.

### 12. Idle cost

1. With no player near a portal and nobody inside a jar, the plugin's tick time must not grow
   (`Tick loop EMA` warnings must stay absent). `/jar selftest` prints
   `SELFTEST INFO walkthrough_idle: ... 0 host calls`.
2. Per-phase tick timing: `/jar selftest phases` prints (and resets) the window since the last
   call as `SELFTEST INFO phase_times: ticks=<n> total=<avg µs> <phase>=<avg µs> ...`, the maxima
   as `phase_max_us:` and `final_pass: count=… total_us=… max_us=…`. Idle (one jar placed, nobody
   inside) the whole tick averages well under 0.1 ms. With a player inside a jar the `scanner` phase
   stays at a fraction of the 2 ms budget (it takes at most a quarter of it, in small resumable
   units) and `Tick loop EMA … exceeds budget` never appears. The synchronous final snapshot pass
   when the last occupant leaves (a few ms, up to 25 ms) shows up in `walkthrough`/`jobs`/
   `sync_sessions` maxima and in `final_pass:` — it is a designed exception (the interior chunks
   are released one tick after the player left, so it cannot be spread over ticks) and is not
   counted as an overrun.

### 13. Kill the server during a combination (crash recovery)

1. Combine a large, built-up jar into a target (plan 06) and `kill -9` the server **immediately**
   after the success message.
2. Start the server.
   - Expected: the log says `pending operation recovery: 1 found, … recomposed|completed …`, the
     combined jar's interior is **complete** (all builds of both jars), nobody is stranded, and
     `plugins/data/WorldInAJar/pending_ops.json` lists no operation afterwards.
3. Same with a **detach** (sneak-break a part).

### 14. Selftest

1. Run `/jar selftest` from the console.
   - Expected: `SELFTEST OK transfer_geometry`, `portal_spatial_index`, `carrier_index_roundtrip`,
     `anchor_fallback`, `guard_in_flight_marker`, `walkthrough_idle`, `pending_op_discard`,
     `pending_op_recovery` and `SELFTEST DONE ok=<N> fail=0`.


---

## Plan 08 — Items and mobs through portals, hopper delivery, sending a slot into a carried jar

### Deliberate Deviations from Java (Plan 08)

- **Item entities are only moved while the plugin is certain what they hold.** Pumpkin cannot read
  the stack of an item entity (UPSTREAM I2), so the plugin remembers the stack it saw being
  created and moves the item only while nothing could have changed it. An item the plugin did not
  see being created simply **does not transfer** (it stays an ordinary item). A missed transfer is
  expected behaviour; a duplicated or lost item is a bug.
  - **Tracked** (can transfer): items thrown with the drop key `Q` (also `Ctrl+Q`) within about
    12 blocks of a portal, and items the plugin itself dropped within 8 blocks of a portal (a
    picked-up jar, items it delivered through a portal).
  - **Not tracked** (never transfer): items dropped by clicking outside an inventory screen or by
    the drop key over a slot in a screen, mob and block drops, items from dispensers, hoppers,
    water or other plugins, anything that existed before a server restart (the table is memory
    only), and any stack of more than 10 items that was split into several entities.
  - **Untracked the moment certainty is lost**: any pickup of that item type near a player (or by
    a mob anywhere), any merge with another stack, a hopper below it or a hopper minecart within
    3 blocks, 600 ticks of age, a world change, or the entity not being found.
- **The cursor cannot be written**, so Java's "click a carried jar with an item on the cursor"
  becomes **hover the carried jar in your own inventory and press a hotbar key `1`–`9` or `F`**
  (see test 10). There is no lore hint (parity).
- **Mobs are copied, not moved** (the host cannot move a non-player entity to another world). The
  copy keeps: type, custom name (plain text) and visibility, health / max health / absorption,
  age (baby or adult), all eight equipment slots with their exact stacks, fire ticks, velocity,
  yaw / pitch, the silent / glowing / gravity / invulnerable / invisible flags, AI on/off, and the
  type-specific data of sheep (colour, sheared), wolves and cats (tamed, owner, sitting, collar
  colour, anger), villagers (profession, level, xp), creepers (powered, fuse, ignited, radius),
  slimes (size), endermen (carried block, screaming, staring), iron golems (player-made), foxes
  (sitting, sleeping, crouching), ageable animals (baby, age, love ticks), zombies (baby, door
  breaking) and shulkers (face, peek, colour).
  **Lost on the way**: the UUID, villager trades and villager biome type, wolf / cat / frog /
  axolotl variants, active potion effects, memories and targets, leashes, the chest / saddle
  inventories of horses and llamas, name styling (colours), data other plugins stored on the mob,
  and passengers (a mob that is riding or carrying something never transfers).
- **Never transferred**: players (plan 07), non-living entities (arrows, boats, minecarts, XP orbs,
  displays), and every type on `transfer.mob-blacklist` (default: villager, wandering trader, ender
  dragon, wither). `transfer.mobs = false` switches mob transfers (and relocation) off.
- **A mob entering a jar nobody is in** (interior chunks unloaded) is persisted and appears the
  next time somebody is close enough to load that chunk (`deferred.json`, `SpawnEntity`).
- **Combine / detach** re-creates the mobs standing in the abandoned cell at the matching position
  of the new cell (as it does for occupants). Only a cell somebody is standing in can be seen:
  **mobs in an unloaded old cell stay behind in the abandoned cell**, and so do blacklisted types
  and mobs with passengers. Non-mob entities (items on the floor, minecarts) are not moved.
- **Hoppers** touching the inside of the portal wall receive thrown items first (any orientation,
  any hopper in the wall plane, as in Java). A wall hopper in an **unloaded** chunk is skipped.
- Item entities polled near a portal are looked up through the nearest player (within 24 blocks):
  an item with nobody close enough is not polled (no player means unloaded or frozen chunks anyway).

### Prerequisites

- Server with the plugin; one or two players; a flat area; a placed jar **with a portal side**
  (the portal faces you when you place it). Operator for `/give`, `/summon`, `/gamemode`.
- Useful: a hopper inside the jar touching the inner wall of the portal side (test 2), a cow and a
  zombie (`/summon`), a name tag, armor, a villager.
- Set the log level to `debug` to see `player drop ... pending resolution`, `tracking item entity`,
  `item entity N entered jar ...`, `pickup of ... untracked ...`, `mob ... went through a portal`
  and `slot N ... sent into carried jar ...` lines.

### 1. Throw a stack at the portal

1. Take a stack of 20 renamed items (rename cobblestone on an anvil; name and lore are what you
   check) and, separately, one **enchanted, renamed sword**. Stand 4 blocks from the portal face
   and throw the stack with `Ctrl+Q` straight at the face; then throw the sword with `Q`.
   - Expected: the item flies into the glass face and **appears inside the jar**, 1–2 blocks in
     front of the inner wall, at the same height as the door tile (+1.4), still moving inward.
     Name, enchantments, lore and count are exactly the same. Nothing remains outside.
2. Throw **one** item with `Q` the same way. Expected: the same.
3. Check the server log (debug): `player drop of ...`, `tracking item entity ...`,
   `item entity ... entered jar ...`.

### 2. A hopper behind the door

1. Inside the jar, place a **hopper** against the inner wall right behind the portal door (the
   layer touching the wall; any facing) with a chest below it. Leave the jar.
2. Throw a stack of 16 cobblestone at the portal.
   - Expected: the hopper receives it first (it holds up to 5 stacks). Throw a stack larger than
     what the hopper can still take: the **rest** appears inside the jar in front of the wall.
3. Fill all 5 hopper slots with a different item and throw again: the whole stack appears inside.
4. Throw an item that **stacks onto** an existing hopper stack (same item, same name): it merges
   up to the stack limit and the remainder is dropped inside.

### 3. Throw from inside out

1. Enter the jar, stand 4 blocks from the inner door wall, throw a stack with `Ctrl+Q` into the wall.
   - Expected: it appears **outside in front of the portal face** (about 0.5 blocks above the
     door block's floor), moving away from the jar, identical in every way.
2. Repeat with the jar **carried** by a friend (see test 9).

### 4. A jar thrown into a jar

1. With two jars A (placed, with a portal) and B (in your hand, any jar), throw B at A's portal.
   - Expected: B arrives inside A as an item; picking it up gives the same jar (same name/lore).
2. Refusal: in creative mode pick-block A's glass to get a second item of A (same jar id) and
   throw it at A's own portal.
   - Expected: it does **not** enter A (a jar never goes into itself); it bounces off the glass.
3. Put A (as an item) inside B's interior, then throw **B's item** at A's portal while A is inside B:
   it does **not** enter (B would end up inside a jar that is inside B).

### 5. Items that must NOT transfer (expected)

1. Put a hopper on the floor in front of the portal (below the item path), throw an item so it
   comes to rest on it: **it does not transfer** (hopper below).
2. Let an item lie next to the hopper (dropped), pick up a stack of the **same** item while the
   other still flies: the flying one is untracked as soon as you pick the other up.
3. Drop an item in a chest-less place, wait 40 seconds, then push it into the portal with water:
   not tracked after 600 ticks (30 s) — expected not to transfer.
4. **Restart the server**, then walk a dropped item into the portal: not tracked.
5. Drop with the cursor (click outside an inventory screen) and throw it into the portal:
   not tracked, does not transfer (documented limit).

### 6. Two stacks of the same item thrown together

1. Throw two stacks of the same item, with the **same name**, at the same moment so they overlap
   and try to merge (very close to each other at the portal).
   - Expected: either both transfer separately (they did not merge) **or** neither transfers (they
     merged: the plugin gave up). The total number of items inside + outside must equal what you
     threw. **Never** more, never fewer.

### 7. Lead a cow / zombie through

1. `/summon cow` next to the portal, lead it with a lead (or let it be pushed / use a lure) into
   the portal face.
   - Expected: the cow **appears inside** in front of the inner wall; the original is gone. Debug
     log: `mob minecraft:cow went through a portal`. A named cow keeps its name tag; a baby stays a
     baby; a hurt cow keeps its health.
2. Inside, walk the cow into the door wall: it appears **outside** in front of the portal face.
3. Repeat with a **zombie** (use `/gamemode creative` so it does not attack; or a husk in daylight
   wearing a helmet).
4. A mob does not ping-pong: after crossing it stays on the other side for at least 5 ticks.

### 8. Armor, name tag, enchantments, colour

1. `/summon zombie ~ ~ ~ {CustomName:'"Bob"',CustomNameVisible:1b}` (or use a name tag), give it a
   diamond helmet and a **named, enchanted** sword in the main hand (dispenser or `/item replace
   entity @e[type=zombie,limit=1] armor.head with minecraft:diamond_helmet`).
2. Push it through the portal (creative-mode lure / lead / boat-less push).
   - Expected: on the other side the same name, helmet, sword **with its name and enchantments**,
     health, baby/adult state. Sheep keep their colour and sheared state; wolves their owner and
     collar colour.

### 9. Blacklisted and unsupported

1. Lead a **villager** to the portal.
   - Expected: it does **not** transfer (default blacklist) and just stands there.
2. Remove `minecraft:villager` from `transfer.mob-blacklist` in `config.toml`, `/jar reload`, lead
   it again: it transfers but loses its trades (documented).
3. A mob that is **riding** (e.g. a skeleton in a boat) or **carrying a passenger**: never transfers.
4. `transfer.mobs = false` + `/jar reload`: nothing transfers.
5. A mob walking into a portal of a jar **nobody is inside**: it disappears and appears inside when
   you next enter the jar (queued in `deferred.json`).

### 10. Press 1–9 / F over a carried jar (slot → jar)

1. Carry a jar **with a portal** in your inventory and a stack of 10 named cobblestone in hotbar
   slot 3. Open your inventory (`E`), hover the jar and press the **`3` key**.
   - Expected: nothing swaps; hotbar slot 3 becomes empty and the stack is inside the jar (enter it
     and look in front of the inner door wall: the stack is lying there / in a wall hopper).
2. Put a stack in the **off hand**, hover the jar, press **`F`**: the off-hand stack goes in.
3. Press a number key whose hotbar slot is **empty**: vanilla behaviour (the jar swaps there).
4. Press the key of the slot the jar itself is in: vanilla behaviour (no insertion).
5. With a **hopper** behind the door that is full: the stack is dropped inside instead. With the jar
   **placed** (not carried): the click is not touched.
6. Hover jar A and press the key of the slot holding jar A's **own item** or a jar that contains A:
   vanilla swap, nothing inserted (jar-in-itself rule).
7. Try the same while the jar is being combined (right after combining): you get
   `That jar world is not ready yet. Please wait.` and nothing happens.

### 11. An item leaving a carried jar lands in the carrier's inventory

1. Carry a jar with a portal, enter it (through a placed jar? Use `/jar admin enter <jar>`), throw
   an item at the **door wall** from inside.
   - Expected: it appears in the **carrier's inventory** (the player holding the jar), not on the
     ground. A full inventory: the rest drops at the carrier's feet.
2. Let the carrier put the jar into a **chest** and repeat: the item goes into the chest (first
   free slots); a full chest drops it on top of the chest.
3. Drop the jar on the ground and repeat: the item drops at the jar item's position.

### 12. Combine / detach moves the mobs

1. Put a cow inside jar A, stay inside, and combine A with another jar (plan 05/06 test).
   - Expected: you are relocated into the new cell, and the cow stands at the matching position
     there shortly afterwards (or appears when you walk to that part).
2. A villager inside stays in the abandoned cell (blacklisted).

### 13. Cost

- With nothing tracked and no player near a portal the plugin's tick does not call the host for
  items or mobs: check `/jar selftest` lines `item_tracking_idle` and `mob_scan_idle`.
- Throwing an item makes one `get_nearby_entities` call per tick while it is tracked near a portal.

### Selftest lines added by this plan

`item_tracking_idle`, `mob_scan_idle`, `entity_blob_roundtrip`, `hopper_merge_plan`,
`slot_gesture_helpers` (console: `jar selftest`). They need no player.

Two more run **only when the situation exists** and are otherwise logged as `SELFTEST SKIP`:
`hopper_live` (a player is inside a jar that has a hopper touching the inside of its door wall:
a test stack goes through the real hopper insertion and is taken out again) and `drop_live` (a
player is inside the interior world: a stack is delivered next to them and must become exactly
one tracked item entity at the requested position and velocity). To run them: enter a jar, place
a hopper on the floor against the door wall (one block beside the arrival point), and type
`/jar selftest` as an operator; read the `SELFTEST OK hopper_live` / `drop_live` lines in the log.

### Debug log lines (set the log level to `debug`)

`player drop of N x item near a portal: pending resolution`, `player drop of ...: no portal door
within 12 blocks` (and the other reasons a drop is not tracked), `tracking item entity N`,
`pickup of item by entity N: untracked [...]`, `item merge A + B: untracked [...]`, `hopper
pickup of item entity N: untracked`, `item entity N entered jar J: hoppers took X of Y, Z dropped
inside`, `item entity N left jar J` / `left carried jar J`, `mob N approaches a door: from ... to
... velocity ... size ...`, `mob minecraft:cow went through a portal to <world> <pos>`,
`swap click on jar J: ...` (why a number-key click was left to vanilla), `slot N of <player>
sent into carried jar J`, and a `WARN` `could not drop a transferred stack at ... queued for
later` whenever the destination chunk was not loaded and the stack went to `deferred.json`.
That warning is **normal** for the first throw into a jar nobody is in.

### Observed with the headless bot (`scripts/bot-test.sh`)

These flows were run end to end against the nightly server (scenarios kept outside the
repository): a stack of 20 (and a renamed stack with `max_stack_size` 16) thrown into the portal
arrives inside exactly once and, thrown back, outside exactly once; a named, coloured, sheared
sheep wearing a diamond helmet keeps all of it through the portal; a villager stays; a named
cow arrives and does not bounce back; `1`–`9` / `F` over a carried jar send the stack into the
jar (and an empty source slot is left to vanilla); an item thrown at the inner wall of a carried
jar lands in the carrier's inventory; a hopper at the door wall accepts the stack.
Not reachable with one bot: a throw that meets a **loaded** destination chunk on the first try
(the interior is unloaded while nobody is inside), which is why `drop_live` exists.

## Plan 09 — Exterior preview: the miniature of a jar's interior inside its glass

What exists now: players within `preview.exterior.viewer-distance` (6 blocks) of a **placed** jar
see its interior as tiny block displays inside the glass, plus the portal face; the miniature
follows changes made inside within a moment. Everything is drawn from the jar's **snapshot**
(chunks of an empty jar are unloaded), as client-only entities sent as raw packets to each viewer
(never real entities: nothing is saved to disk, nothing is left behind). Java players only.
The headless bot covers the packet level (entity counts, block states, scale, translation,
removals, no duplicates, no churn: `scenarios/preview_exterior.scn`); this script is for what
only eyes can judge. **Everything below that depends on the real client is UNVERIFIED** (no real
client was available while writing the plan): the first run is the verification.

### Manual test script

Setup: operator, survival, a flat area. `/jar create`, place the jar so the portal faces you.

1. **Blank jar.** Right after placing, stand 2 blocks in front. Expect: only the purple portal
   face (a thin plane) just inside the front glass, no blocks.
2. **Build inside.** Enter (right-click the portal), build: a 3x3x3 stone cube, a grass block, a
   stair and a log (pointing in different directions), a glass block, a torch, a chest; leave a
   fully enclosed block in the middle of the cube. Leave with `/jar exit`.
   Expect, within a second: a tiny copy of what you built inside the glass.
   * **Alignment:** every tiny block sits on the interior's block grid, flush with the glass, and
     the whole copy fills exactly the jar's cube (not shifted half a block, not floating above or
     below the glass). Look from all four sides and from above.
   * **Not stretched:** tiny blocks are cubes (a log is as tall as wide), textures are not smeared.
   * **Orientation:** stairs face the same way as inside, logs lie along the same axis, a chest
     looks like a chest (not a missing-texture cube), the grass block has its green top.
   * **Hidden things:** the glass block you placed is **not** drawn (plain glass and barrier never
     are); the enclosed centre block is not drawn (you cannot see it); the torch and the stair are.
   * **Lighting:** the tiny blocks are lit like the surroundings of the jar; at night they are not
     glowing, in daylight not dark. (Java does not override the brightness either.) Note any block
     that looks wrong; tell the maintainer which.
   * **No z-fighting:** no flickering between the tiny blocks and the glass or between touching
     tiny blocks.
3. **Portal face side.** Stand in front of the portal side, then walk around the jar to the
   opposite side. Expect: in front the purple plane is just inside the glass (0.3 blocks behind
   the front face); behind the jar it stays at the portal tile but pushed the other way so it is
   visible and not cut by the glass. Crossing the line in front of the portal (0.1 block dead
   zone) flips it within a quarter second, without any other block flickering.
4. **Walk away / come back.** Walk 10 blocks away: the miniature disappears (at about 6 blocks
   from the jar's centre); walk back: it reappears (nearest blocks first), once, not doubled.
5. **Changes follow.** Have a friend inside break and place a few blocks while you watch from
   outside: each change shows up within a moment, only that block flickers (nothing else is
   redrawn). Placing a block next to an enclosed one makes the enclosed block appear if it became
   visible.
6. **Leaving and re-entering.** Enter and leave the jar several times, each time changing something
   inside. After every exit the miniature matches the interior; **no stray tiny blocks hang in the
   air or beside the jar and none are doubled** (the plugin assumes the client forgets its
   client-side entities on a world change/respawn; if stray blocks remain after leaving, report it:
   the fix is to send removes in `preview::prepare_player_transition`).
   Die inside a jar next to a second jar and respawn: same expectation.
7. **A 3x1x1 combined jar.** Combine three jars in a row (Plan 06). Expect: one continuous
   miniature across all three parts, no seam or missing column at the interfaces between parts,
   the portal face on the right part. The miniature of a part you detach disappears from the
   old jar and the detached jar (when placed) shows only its own part.
8. **Several jars side by side.** Place 6 jars in a row, each with a different build, and walk
   along them. Expect: smooth frame rate; each jar shows its own build; nothing from a
   neighbouring jar bleeds in. Run `/jar selftest` and look for `Tick loop EMA` warnings in the
   log (there should be none while walking).
9. **Big jar.** A jar with more than `preview.exterior.max-blocks` (2048) visible blocks shows the
   first 2048 in scan order (lowest layers first) and the server log says once: `Jar ... has more
   visible blocks than preview.exterior.max-blocks (2048); the miniature is truncated.`
10. **Pick up / re-place / relog.** Pick the jar up (all tiny blocks disappear at once); place it
    again (the miniature of the kept interior comes back); log out and in next to it (shown once,
    no doubles).
11. **Switches.** `preview.exterior.enabled = false` + `/jar reload`: all miniatures disappear and
    never come back; `true` + reload: they return. A smaller `preview.exterior.max-blocks` or
    `viewer-distance` applies after `/jar reload`. `preview.block-refresh-ticks` is accepted and
    ignored (documented in the config: the scanner is the only change source).
12. **Bedrock** (if you have one): a Bedrock player sees no miniature and nothing breaks.

### Cost (what to expect in the log at `debug`)

* No placed jar, or nobody within 6 blocks: the preview phases make **zero host calls** and hold
  no memory (`/jar selftest`: `preview_idle`).
* One viewer, static jar: zero packets per tick after the initial spawn (bot: `still_a`..`still_b`).
* One changed block: remove + metadata update + spawn = 4 packets, never a respawn
  (`preview_incremental`).
* The first spawn of a full 2048-block miniature is spread over `ceil(4098 / packets-per-tick)`
  ticks (9 ticks at the default 512) so a viewer never receives a burst (the server disconnects a
  client with more than 64 MB queued).

### Selftest lines added by this plan

`preview_wire_golden` (the exact metadata bytes of one block display), `preview_idle`,
`portal_state_resolved`, `sample_job_budget` (also logs the sampling time of a 2048-sample scene),
`viewer_index` and `preview_incremental` (logs the packet counts of the initial spawn and of one
changed block). They need no player; `preview_idle` and `preview_incremental` skip themselves while
real viewers are being shown a miniature.

### Observed with the headless bot

`scenarios/preview_exterior.scn` (50 assertions): the blank jar shows exactly the portal face, with
the plane at the documented offset; after building inside, exactly 29 displays are drawn (26 stone
of the 3x3x3 cube without its enclosed centre, gold, emerald, the portal), none for the glass or
the barrier, every miniature block is 1/32 - 0.001 wide, two interior blocks two apart are 2/32
apart outside; one spawn per display; the portal flips between z+0.301 and z+0.601 with metadata
only; walking 10 blocks away removes everything, coming back spawns everything once; removing one
block inside gives 28; picking the jar up removes everything; relog shows 28 again; no duplicate
spawn, no malformed metadata, nothing sent while the jar is static.
Not reachable with one bot: a block changing while the same player watches from outside (every trip
through the interior is a world change, after which the client has to be sent everything again);
the incremental update is covered by the `preview_incremental` selftest and the diff unit tests.

## Plan 10 — Interior preview (the outside world seen from inside) and entity / player mirrors

What it is: inside a jar the surroundings of the jar are drawn as giant block displays beyond glass
walls; players and mobs on one side are shown on the other side as **real scaled NPC entities**
(`mannequin` for players, the source's own type for mobs). Two players are needed for most of it
(a friend outside while you are inside, and the other way round). Defaults: radius 12, jar scale 32.

### Manual test script (two players, A inside, B outside)

1. **Terrain around the jar.** Put a jar on flat ground with a few distinct blocks around it (gold,
   a stone wall, a tree), enter it (A). Within about a second the surroundings appear as giant
   blocks behind glass walls: glass floor and ceiling, glass panes on three walls and the nether
   portal on the door wall. Expected: the blocks line up with the walls (no gap, no overlap), the
   ground you stood on is under the glass floor, and there is **no z-fighting flicker** on the floor.
2. **Hidden blocks.** A block that is completely behind a wall of other blocks is not drawn
   (turn `preview.interior.occlusion.enabled` off + `/jar reload`: more blocks appear; on again).
3. **Live changes.** While B stands outside near the jar, B breaks / places a block: within about
   a second (`preview.block-update-ticks`) A sees the change, nothing around it flickers. When
   **nobody** is outside near the jar the outside chunks are unloaded: A keeps seeing the last
   scene (this is expected; the log says `outside chunks ... are not loaded; keeping the last
   scene` at `debug`).
4. **Giant friend.** A sees B standing outside (within 12 blocks of the jar) as a giant player
   (scale up to 16) with B's **skin**, name above the head, held item, armour. B walks: the giant
   moves smoothly every tick; B sneaks, swims, glides, turns invisible: the giant does the same.
   Far-away giants (more than about 10 chunks from A) are not shown.
5. **Miniature friend.** B sees A as a tiny player (1/16) inside the glass with A's skin, name
   tag, following A's moves. A sneaks, holds an item: visible on the miniature.
6. **Mobs both ways.** A cow inside the jar is a tiny cow in the glass for B (a second real
   cow entity at 1/16 size); a mob outside within 12 blocks is a giant for A. `/kill` the source:
   the copy disappears. The copies never transfer through the portal, never get hurt, never make
   sounds, and are not touched by other plugin features.
7. **Carried jar.** B picks the jar up (sneak-break or break) while A is inside: A is shown the
   **sealed room**: black walls and the portal slab, no outside blocks. B puts it down again: the
   normal scene comes back.
8. **Leaving.** A leaves the jar: B's miniature of A is gone at once (no stray NPC). B walks away
   from the jar (more than `preview.exterior.viewer-distance`): nothing stays behind.
9. **Restart.** Stop the server (and once: `kill -9` it) while A and B are watching each other.
   After the start no mannequin or mirror mob is left anywhere near the jar (`mirrors.json` is
   empty; the log says `N preview mirror(s) of the previous run are queued for removal` after a
   crash and the NPCs disappear when their chunks load).
10. **Switches.** `preview.interior.enabled = false` + `/jar reload`: no outside view (a carried
    jar still shows the sealed room); `preview.interior.show-players = false`: no giants of
    players; `preview.markers.skins = false`: the default skin on every mannequin;
    `max-player-markers` / `max-entities` cap the number of copies (nearest first).
11. **Performance feel** at radius 12 (and `outside-radius = 24`): entering a jar does not stall
    the server (see "Cost"); `/jar selftest phases` shows `interior_sample` and `mirrors` well
    below the 2 ms budget.

### Cost (numbers measured on this server, `/jar selftest` log lines)

* Nobody inside any jar and nobody near a jar: the interior and mirror phases make **zero host
  calls** (`interior_idle`, `mirrors_idle`).
* Initial scene, radius 12, jar 1x1x1: the sampling list has 7153 offsets (+1 floor cell); reading
  them costs 7154 `get_block_state_id` calls, **0.8-1.6 ms in total** (117-236 ns per read, see
  `interior_scan_cost`). The first read is done **synchronously when the player walks into the
  portal** (`entering` hook: the outside chunks are unloaded a tick after the player left, so they
  have to be read before), a designed exception to the 2 ms budget (excluded from the overrun
  accounting like the snapshot final pass). Grid, occlusion tracing and block selection then run
  in slices under the shared budget: **2-7 ticks** to the finished scene at the default 2 ms budget
  (bot log: `7154 reads, 640 blocks, 5 ticks`), and about 4096 + 212 displays are sent
  at `performance.packets-per-tick` (512: nearest first).
* Static surroundings, one occupant: **0 packets per tick**; a rescan every
  `preview.block-refresh-ticks` (100) that reads 7154 states and stops there
  (`unchanged true`; no grid, no occlusion, no diff, no packets).
* One walking friend mirrored (anchored query path): **7-9 counted host calls per tick** for the
  mirror (anchor player handle, entity handle, nearby query, one id read per listed entity,
  world handle, teleport, rotation only when it changed); measured by `/jar selftest mirror_demo`
  (`one moving mirror cost at most N counted host calls per tick`).
* One changed outside block: remove + metadata + spawn = 4 packets (`interior_incremental`).

### Selftest lines added by this plan

`pane_states_resolved`, `interior_idle`, `interior_incremental`, `mirrors_idle`,
`mirror_registry_roundtrip`, `orphan_cleanup_flow`, `mannequin_profile_golden`, `mirror_cycle`
(a real mob mirror is created, read back - tag, scale 1/16, no gravity, invulnerable, silent, AI
off, copied name, mapped position, registry entry - moved and removed), `sleeper_flow`,
`interior_scan_cost`. `/jar selftest mirror_demo` spawns a moving miniature cow next to the first
player for the bot scenario.

### What the bot covers and what it cannot

`scenarios/preview_interior.scn` (36 assertions) and `scenarios/mirrors_mobs.scn` (26): see
`docs/BOT_TESTING.md`. **Not reachable with one bot:** everything that needs a second client
(giant / miniature players, their skins, a mob mirrored in either direction, the sealed room of
a carried jar): while the only player is inside a jar the outside chunks are unloaded, so there
is nothing outside to mirror or to resample. This was checked with two bots run by hand
(`InnerBot` inside, `OuterBot` outside): the miniature (scale 1/16, profile entry, 21 position
updates) and the giant (scale 16, moving with the friend) appeared as described above.

## Plan 11 — Spectating: follow the carrier, inspect a jar from the inventory

Two ways into spectator mode, both with a persisted return point (`plugins/data/WorldInAJar/spectators.json`,
written **before** the game mode or the position change):

* **Follow the carrier** (`FOLLOW_CARRIER`): a player inside a jar that somebody **carries** right-clicks the
  interior door wall (the wall that exits a placed jar). Instead of being ejected they become a spectator whose
  camera is locked onto the carrier. Sneaking returns them inside the jar.
* **Inspect** (`INSPECT_JAR`): **shift-right-click** a jar item in your own inventory (needs
  `WorldInAJar:enter`): you fly around inside the jar as a spectator. Flying out of the jar's bounds, or
  `/jar exit`, returns you to your body.

A sleeping mannequin marks the body (inside the jar for a follower, outside for an inspector). Spectators are
not listed under "Players inside" and get no mirror of their own.

### Deliberate deviations from Java (Plan 11)

* **The carrier check is not per tick.** Java looked into the carrier's inventory every tick. A tick costs at
  most 4 host calls per spectator here, so the check is driven by the carrier scan: every click / drop / pickup
  of the carrier that involves a jar, `PlayerDropItemEvent`, the carrier's death and quit return the follower at
  once; anything else (a command that clears the item, ...) is noticed within 20-40 ticks (the tick requests a
  scan of every followed carrier every 20 ticks).
* **Camera lock.** `Player::set_camera_entity_id` is re-sent every tick (Java `lockCamera`); the host itself moves
  the spectator to the camera target every tick while both are in the same world. When the carrier changes
  world the host drops the camera and the plugin teleports the spectator after the carrier (at most every 5 ticks)
  and latches again.
* **Detached teleports.** The entry teleport of an inspection is not instantaneous; the bounds check ignores the
  player while they are not yet in the interior world (up to 100 ticks, then the entry counts as failed).
* **Mirrors, walk-through and the isolation follow-ups ignore players with a spectator return point** (Java
  had no such check; the walk-through would otherwise race the restore).
* The saved game mode is restored **unconditionally** (Java parity), even if the player changed it themselves.

### Manual test script (two players; A carries, B is inside)

1. **A:** `/jar create`, place the jar, tell **B** to right-click the portal face to enter.
   **B:** you are inside. Expected: no message.
2. **A:** break the jar (it becomes an item in your inventory) and keep it in the inventory (not in a chest).
   **B:** still inside the (now carried) jar.
3. **B:** right-click the wall that contains the door (the wall you came through, from inside). Expected:
   `You are now inside the player carrying this jar. Sneak to return.`; you are a spectator, your view is **A's
   view**; a sleeping copy of you lies inside the jar (visible to anybody inside it).
4. **A:** walk, jump, turn. **B:** the view follows A; moving the mouse / WASD does not detach you.
5. **B:** sneak. Expected: `You returned inside the jar.`; survival (or the mode you had) again, standing where
   you stood when you clicked the wall; the sleeping copy is gone.
6. Repeat 3, then **A** presses Q on the jar (or puts it into a chest, or dies, or quits): **B** gets
   `You returned inside the jar.` at once.
7. Repeat 3, then **B** types `/jar exit` (or an admin types `/jar admin exit`): same message.
8. Repeat 3, then **A** places the jar (anywhere): **B** returns inside the (now placed) jar.
9. Repeat 3, then **A** attaches the held jar to another jar (combine): **B** is returned into the combined
   interior at the same relative spot.
10. **A** loses the jar to a plain `/clear A`: **B** is returned within about 1-2 seconds.
11. Three players: with **C** also carrying a copy of the item (creative `/give`), B follows the one whose UUID
    string is smaller.
12. **A** stands in a second jar's interior and **B** follows: B arrives in that interior (a foreign jar is
    fine), sneaking returns B to the first jar. **A** walks out of that jar: B keeps following into the
    overworld (the camera is re-latched after a moment).

### Inspect (one player)

13. Put a jar item in the inventory (not placed). Shift-right-click it. Expected: `You are spectating the
    miniature world. Fly outside its boundary to return.`; spectator mode inside the interior; your body (a
    sleeping copy) lies where you stood.
14. Without `WorldInAJar:enter`: `You do not have permission to spectate jars.` and nothing else happens.
15. A placed jar has no item. A jar item whose jar is being combined / detached or whose interior is not ready:
    `That miniature world is not ready to spectate.`
16. Fly out of the jar (through any wall): `You returned to your body.` and your original game mode.
17. `/jar exit` while inspecting: same message. Sneaking does **not** end an inspection.
18. Inspect while in creative / adventure: the mode comes back after the return. Inspect while already in
    spectator mode: `That miniature world is not ready to spectate.`
19. The "Players inside" lore of the item does not list the inspector.

### Crash and restart recovery

20. Start an inspection or a follow, then **kill the server process** (`kill -9`). Start it again and join: you are
    returned (`You returned to your body.` / `You returned inside the jar.`) with your old game mode within a
    second of joining. The log says `1 spectator return point(s) loaded`.
21. Quit while spectating and rejoin: same result, also when the carrier is offline then.
22. Delete the jar's record while a follower is away (`/jar admin` has no delete: stop the server, remove the
    entry from `jars.json`): on join the player gets `That jar no longer exists. You were moved to a safe
    location.` and stands where the jar was placed last (first world's spawn when it was never placed).
23. A corrupt `spectators.json` is moved to `spectators.json.corrupt-<time>` with an error line and nobody is
    stuck: players spectating at that moment keep their game mode until they use `/gamemode`.

### Selftest lines added by this plan

`spectators_roundtrip` (codec through a real file, the real save / load path, an offline restore changes
nothing), `spectator_idle` (the tick phase makes zero host calls and costs well under 1 microsecond with nobody
spectating). `/jar selftest phases` prints `SELFTEST INFO spectator_calls: ... at most 4 per spectator per steady
tick`; a larger value is a `SELFTEST FAIL`.

### What the bot covers and what it cannot

`scenarios/spectate_inspect.scn` (one bot, 42 assertions: inspect, `/jar exit`, `/jar admin exit`, fly out, quit
and rejoin while inspecting) and `scenarios/spectate_follow.scn` + `spectate_follow.bot2` (two bots, 27 + 51
assertions: follow, sneak, drop, quit and rejoin while following, `/jar exit`, the carrier places the jar, the
carrier quits; the camera packets are observed and the 4-calls-per-tick bound is asserted). See `docs/BOT_TESTING.md`. **Not verifiable without a real
client:** that the vanilla client really renders the carrier's view and ignores WASD while the camera is attached
(only the `CSetCamera` packets are observed), the look of the sleeping stand-in and its skin, and that sneaking
detaches the client's camera first. **Not reachable by the bot:** killing the server mid-session (steps 20 and 22
are manual; the file round trip and the join restore are covered by `spectators_roundtrip` and the rejoin step of
`spectate_inspect`).

## Plan 12 — Jar recall: last-holder tracking and the `/jar back` menu

A player who keeps a jar item in their inventory for `jar.last-holder-minutes` becomes the jar's **last
holder** (saved in `jars.json`, never cleared, only replaced). `/jar back` opens a chest menu "Retrieve Your
Jars" with every jar that remembers the player; clicking one **recalls** it: the jar item goes into the
player's inventory and the old copies the plugin can reach are removed.

### How it works, and where it differs from Java

* **Tracking rides on the carrier scan** (4 players per 20 ticks, no second scan). Possession is measured in
  ticks between observations: a jar counts as held when it was in the inventory at every visit. Interrupting
  (drop, container, ender chest, quit, death) resets the timer; the timers are memory-only like in Java. The
  cursor item cannot be read, so a jar carried on the cursor between two visits counts as absent. The
  threshold is read **live** (`/jar reload` applies it), and fractional minutes are accepted
  (`last-holder-minutes = 0.05` = 3 s; a non-positive value is Java's floor of 1).
* **Recall is recovery, never duplication.** Before anything changes the plugin checks the jar, the last
  holder, readiness and that there is a free inventory slot (or a copy of the jar to replace in place). Then
  it removes the copies it can reach (the requester's and every other online player's inventory and ender
  chest, the container block or the item entity the location index names) and **raises the jar's item
  epoch**: every item made before that is a *stale copy* and is deleted wherever the plugin meets it (the
  carrier scan, the lore sweeps, a click on it, placing it). A stale copy can never be placed
  (`This jar was recalled by its owner.`), combined or used as a blank jar. A copy the plugin could not reach
  (unloaded chunk, offline player's inventory, shulker box, item frame...) therefore cannot become a second
  working jar. Containers and item entities in **unloaded** chunks are cleaned by deferred actions
  (`RemoveItemWithJarId`, `RemoveItemEntity`) when their chunk loads.
* **Placed jars**: the record becomes "carried", the glass comes down (glass in an unloaded chunk through a
  deferred action: Java left it behind), occupants stay inside.
* **Pagination** (Java: the first 54 jars only): 45 jars per page, bottom row with `Previous page` /
  `Next page` arrows and `Page n of m` (only when there is more than one page).
* **A recall closes the menu**, as in Java (`player.close-inventory`, plugin API v0.2, since 1.3.0; up to
  1.2.0 the plugin could not close it and showed the list again after a recall). Page buttons open the
  other page. If every jar was recalled elsewhere while the menu was open, a page click closes it with
  `No jars remember you as their last holder.` Esc closes it.
* A click never acts inside the click event: it is queued and runs one tick later.

### Manual test script

Use `jar.last-holder-minutes = 0.1` (6 s) in `config.toml`, or wait 5 minutes where it says "hold".

1. `/jar back` without any jar: `No jars remember you as their last holder.`
2. `/jar create`, place it, break it, pick it up, **hold it** for the threshold. `/jar admin info` inside the
   jar shows `Last holder: <you>`. Without holding long enough (drop and pick up again every few seconds), it
   never becomes your jar.
3. Place the jar. `/jar back`: one entry with the jar's name (or `World in a Jar`) and the lore
   `Footprint: 1x1x1`, `Placed in <world> at x, y, z`, `Click to retrieve into your inventory`. Every click
   in the menu does nothing to your own items (try shift-click, number keys, drag, throw, the bottom
   inventory), you cannot take the entries.
4. **Recall a placed jar**: click the entry. The glass is gone, the jar item is in your inventory,
   `Retrieved a world jar into your inventory.` (`Retrieved <name> into your inventory.` for a named jar),
   and the menu shows the list again with `Loose as an item`. A friend inside the jar is still inside.
5. **Recall from each place** (a friend `F` is the last holder's second player; you are the holder, then
   hand the jar over):
   1. *Your own inventory*: click the entry: still exactly one jar item (`/clear <you> glass 0` counts 1), also
      with a full inventory.
   2. *A friend's inventory*: give the jar to `F`, click the entry: `F`'s jar vanishes without a message, you
      get the jar. `/clear F glass 0` finds none.
   3. *A chest in a loaded chunk*: put the jar into a chest, walk a few blocks away (so the chest keeps being
      known: open the chest once with the jar in it), recall: the chest no longer holds the jar.
   4. *Dropped on the ground* (drop it with Q): the item entity is removed (the plugin knows it for drops it
      made itself; for a thrown drop the entity id is unknown and the old item is **stale** instead): either
      way picking the old item up gives nothing usable (`/jar admin info` and placing show the stale
      behaviour in step 7).
   5. *In an unloaded area*: put the jar in a chest, go 200+ blocks away so the chunk unloads, recall from
      there (the menu has no distance limit). The log says `1 queued`. Walk back: when the chunk loads the
      stale copy in the chest is removed (`stale copy ... removed from the container` lines, or when you open
      the chest the jar is gone / disappears when you touch it).
6. **Full inventory**: fill all 36 slots without the jar and recall another jar: `Your inventory is full.`,
   nothing changed. With the jar already in the inventory the recall still works (it replaces the item).
7. **A stale copy** (made before the last recall; creative middle-click, or a jar left in an unreachable
   place): in the inventory it disappears within ~1 s (log `stale copy of jar ... removed`); in a chest it
   cannot be taken (the click is cancelled) and the chest is swept the next tick; placing it:
   `This jar was recalled by its owner.` and the item is deleted; right-clicking another jar with it while
   sneaking does not combine.
8. **More than 45 jars**: have 46+ jars remember you (e.g. a prepared `jars.json`, see
   `tools/wiaj-bot/scenarios/fixtures/back_pages_jars.json`). Page 1 shows 45 entries and a `Next page`
   arrow in the last slot, the indicator in the middle; page 2 the rest with `Previous page`. Recalling from
   page 2 keeps you on page 2.
9. **Permission**: without `WorldInAJar:back`: `You do not have permission.`; the console: `Players only.`
10. **Close/quit**: press Esc in the menu, then use your inventory normally (clicks work). Quit with the menu
    open and rejoin: no menu, no errors in the log. Open the menu, click a recall and press Esc at once:
    the recall still happens, no menu reopens.
11. **Restart**: recall, kill the server (`kill -9`) right away, start it: the old copies are still stale (the
    epoch is written before the recall returns).

### Selftest lines added by this plan

`holder_tracker_idle` (an idle visit leaves no state and costs microseconds; promotion needs exactly the
threshold; the threshold follows the config), `epoch_classify` (stale / fresh / not a jar, the placement
refusal), `back_menu_layout` (0, 1, 45, 46 and 100 jars), and, when a player is online in a loaded chunk,
`recall_container_strip` (a scratch barrel: the deferred removal deletes exactly the stale copy; the immediate
sweep every copy).

### What the bot covers and what it cannot

`scenarios/jar_back.scn` (one bot, 54 assertions, threshold 0.05 minutes through the `# config:` header):
promotion after about 3 s (`held for 65 ticks`), the menu contents (name, lore, a second jar that was never
held is not listed), every click cancelled (a Ctrl-Q from the bottom inventory does nothing), recall of a
placed jar (glass gone, item given, menu closed), recall from the inventory (still one item), Esc, a stale
copy given with `/give` deleted by the scan, and the console selftest with a player online.
`scenarios/jar_back_pages.scn` (100 pre-seeded jars through the `# file:` header: three pages, arrows, the
indicator, navigation back and forth, recall from page 3 of a jar whose location is unknown, the full-inventory
refusal and in-place replacement). **Not reachable by the bot:** another player's inventory, chests, dropped
items and unloaded chunks as the place of the old copy (steps 5.2–5.5 are manual; the container sweep is
covered by `recall_container_strip`), the stale-copy click in a chest (needs a chest window), and what a
vanilla client shows (titles, lore colours, the menu closing on a recall).

## Fix — the outside cache: the interior view while the outside chunks are not loaded

**What was wrong.** The outside seen from inside a jar was sampled only while the outside chunks
were loaded, and the last scene lived in memory only (dropped after 6000 ticks). After a relog or a
server restart with the player inside a jar, or whenever the area was never sampled while loaded,
there was nothing to draw: void behind the glass. A plugin cannot read region files (the WASI
sandbox only exposes its own data folder), cannot load chunks and must not run commands, so the
chunk cannot be "read cold" from the world. **What was built:** the plugin keeps its **own copy of
the surroundings of every placed jar** (`plugins/data/WorldInAJar/outside/<jar id>.wjo`: the block
states the interior view samples, stored as block state strings) and draws the scene from it when
the area is not loaded.

When the copy is taken (always only while **every** chunk of the area is loaded):
placement; a player entering the jar (the synchronous entry read); every rescan of an occupied jar;
a block placed / broken inside the sampling box (about 1 s later, at most every second);
at most once per `preview.block-refresh-ticks` while a player stands within
`preview.exterior.viewer-distance` of the jar. Memory is bounded by `performance.outside-cache-mb`
(default 32, 4..512). The file is deleted when the jar is picked up, deleted, combined or detached,
and ignored (and deleted) when the jar moved, grew or the radius changed.

### Manual test script

1. **Capture on placement.** Place a jar on terrain with a few distinct blocks next to it. Within
   about two seconds `plugins/data/WorldInAJar/outside/<jar id>.wjo` exists (a few hundred bytes up
   to a few kilobytes) and, with the log at `debug`, `outside capture of jar <id>: 7154 reads ...
   Stored` and `outside cache of jar <id> saved (N bytes ...)` appear.
2. **Restart while inside.** Enter the jar, wait until the surroundings are drawn, then stop the server
   (`stop`) while you are still inside and start it again. Rejoin: you are brought back into the
   jar and, within about a second, the outside is drawn again (the same giant blocks as before). Log:
   `outside chunks [...] are not loaded ... drawing from the outside cache` and
   `interior scene for jar <id> built from outside cache (N blocks)`. Before the fix the glass showed
   only void.
3. **The area stays unloaded.** With a friend inside the jar, walk far away from it (further than the
   server's view distance). The friend still sees the outside, unchanged.
4. **Changes reach a friend inside.** While your friend is inside and you stand next to the jar, place or
   break a block within 12 blocks of it: after about a second the friend's view changes (the jar's
   outside chunks are loaded by you, so this is a live rescan; `outside capture of jar <id> ...
   Stored` shows the copy was refreshed too). Walk away: the friend keeps the new state.
5. **Staleness (expected).** Change a block near the jar, then leave without anybody inside or near.
   Everything changed while nobody was within the viewer distance and no block event fired (a
   piston, growth, fluids, `/setblock` from the console, another plugin) is unknown to the copy until
   someone comes near again (the next refresh, at most 100 ticks after you arrive, or the entry
   read when somebody walks into the jar).
6. **Lifecycle.** Pick the jar up: the `.wjo` file is gone. Place it elsewhere: a new file appears.
   Combine two jars: the combined jar gets a new file, the absorbed jar's file is gone. `/jar admin
   delete` removes it as well.
7. **A jar with no copy.** Stop the server, delete `outside/*.wjo`, start it and rejoin while inside a
   jar: the surfaces (glass, panes, portal) are drawn and the outside is empty; nothing is shown in
   chat, the log has one debug line `... there is no outside cache; showing the surfaces only`. Walk out
   and in again: the copy is made at the entry and from then on a relog shows the outside.
8. **A damaged file.** Overwrite a `.wjo` with garbage and restart: the server log has one `ERROR
   Outside cache ... is corrupt and was moved to ....corrupt-<time>`; the next entry or refresh builds
   a new one. No jar data is touched.
9. **Cost.** `/jar selftest phases` prints `phase_times` with `outside_capture` (about 0.2 us idle) and
   `SELFTEST INFO outside_cache: last capture N reads in X us ...`.

### Cost (measured with the defaults: radius 12, jar scale 32, 1x1x1 jar, 2 ms tick budget)

* **Capture**: 7154 block reads (the sampling offsets; one `get_block_state_id` each) take about 1.1 to
  1.5 ms of read time, spread over 3 to 4 ticks by the shared tick budget (units of 512 reads, a
  quarter of the budget). A capture that finds nothing changed writes nothing.
* **File** (`outside/<jar id>.wjo`): 615 bytes for a flat platform, about 2.1 KB for the bot's small
  mixed terrain, 11.8 KB for the worst synthetic pattern (a different block every 7 entries); the
  encode takes 0.5 to 1 ms and happens at most once per second per jar, outside the capture. Memory:
  14.3 KB per cached jar for the default radius (7154 entries x 2 bytes + overhead), so the default
  32 MB hold about 2 000 jars.
* **Scene from the cache**: 0.3 to 0.4 ms when the copy is in memory, 1.2 to 1.3 ms in one tick when
  it is also read and decoded from the file first (about 0.7 ms of that is the file). The same
  pipeline as a live sample then runs (grid, occlusion with its own LRU, selection, diff): the result is
  identical, which `scene_from_cache_equals_scene_sampled_live` asserts.
* **Idle** (no player near a jar, nothing changed): the phase `outside_capture` returns after two
  checks: zero host calls, no allocation (`outside_cache_idle`). With a player near a jar it looks
  every tenth tick and runs one capture per jar per `preview.block-refresh-ticks` (100).
* **Block events**: while any jar is placed, the place / break handlers resolve the world name of a
  block event (two host calls) so that a change inside a jar's box can mark the copy dirty; before,
  they did so only while somebody was inside a jar.

### Selftest lines added by this fix

`outside_cache_roundtrip` (the real palette strings and file round trip, a cache of another
placement, a corrupt file and `forget` — the corrupt file is logged as a warning in this check),
`outside_cache_idle` (the capture phase makes zero host calls and holds nothing while no jar is
viewed, wanted or dirty). `/jar selftest outside_drop` deletes the cache of every placed jar (used by
the bot scenario to observe a jar that was never captured).

### What the bot covers and what it cannot

`scenarios/preview_interior_cold.scn` (56 assertions, see `docs/BOT_TESTING.md`). **Not reachable by
the bot:** a real server restart (the harness cannot stop the server mid-scenario; the scenario uses
`/jar reload`, which drops every scene and flushes the cache, and a relog, which together are what the
expiry of a kept scene and a restart do to the scene state), two players for the "friend inside while
somebody changes the outside" case (step 4 above), and the look of the result on a real client.
## Fix — cell materialization (attached cells of a combined jar had no barrier shell)

**Root cause.** A freshly allocated layout cell was assumed never to have been generated, so the plugin's
`ChunkGenerator` would build the barrier shell and write the composed snapshot when its chunks were first
generated. But a player inside one jar loads — and *generates, as void*, because no jar is assigned there yet —
every chunk within the view distance, and chunk generation reaches about **9 chunks beyond** it (measured on the
nightly server: with server view distance 6 chunks were generated up to 15 chunks from the player). Every
combine / detach allocates a new cell, usually next to cells players have been in. When a jar is assigned to a
cell whose chunks were generated earlier the generator never runs for them: no shell, no content — and the
scanner then read the empty chunks back into the snapshot, erasing the composed interior.

**What the plugin does now.**

* Per cell a bitmap of *materialized* chunk columns (`plugins/data/WorldInAJar/cells/<cell>.wjm`). The generator
  marks a chunk it wrote while the jar existed and its content was final; the tick loop (phase `materialize`)
  writes every other loaded chunk it sees near a player: the shell always, the snapshot content only where the
  live block is air, then the block-entity NBT through the deferred queue, then it marks the chunk (once).
* The scanner never reads, and the deferred queue never applies to, a chunk that is not materialized.
* A player sent into the interior is **frozen** (`set_movement_locked`) while unmaterialized chunks within one
  chunk of them are written, then released (debug log `frozen at chunk ...` / `released ...`; capped at 20 s).
* Cells created before the fix are *legacy* (`cells/tracked_from` holds the first newer cell index): each chunk is
  inspected once — a bounded sample of its shell positions all holding a barrier means it was generated correctly
  and is marked **without writing**; otherwise it is materialized.
* New installs get `interior.cell-gap = 528` (`32 * 16 + 16`); existing servers keep the layout stored in
  `jars.json`. At start-up one warning explains when the view distance can reach a neighbouring cell.

### Manual test script

1. Fresh server, view distance 16, two admins/accounts not needed. `/jar create` twice, place both jars apart,
   enter jar A (right-click the portal face), place a gold block and an emerald block, `/jar exit`.
2. Break jar B's glass (it comes back as an item carrying its interior), then **inside jar A again** walk to the
   far east wall of A and look around for a few seconds (this generates void chunks of neighbouring cells).
3. Leave, then sneak-right-click A's east face with B (`Jar attached. ...`), wait a few seconds.
4. Enter the combined jar. **Expected:** the floor under your feet is there at once (you may be held in place for
   up to ~1 s at the very first moment, the log shows `frozen at chunk` / `released`); walk to every wall of
   **both** halves: all closed, nothing to fall through; the gold block and the emerald block are where they were
   (shifted by the cell offset). `/jar selftest shell` prints `SELFTEST OK shell_live ...`, `/jar selftest
   content` prints `SELFTEST OK content_live ... missing=0`.
5. `/jar exit`, enter again after a minute: everything is still there (the scanner did not overwrite the snapshot
   with the empty chunks).
6. Stop the server, start it again, enter again: nothing changes, nothing is re-written (`/jar selftest phases`
   shows `materialize: chunks=0 ...`: the bitmap was loaded from `cells/<cell>.wjm`).
7. **Existing world** (upgrade): start the new build on a world made with the old one. The log prints
   `cell materialization: cells >= N are tracked from creation, N older cell(s) are inspected once`. Enter an old
   combined jar: chunks that already hold their shell are marked silently (`marked materialized without
   writing`), chunks that were pre-generated empty get their shell and the content the snapshot still has
   (`materialized cell=... legacy=true ...`). A block you removed before the upgrade stays removed in chunks that
   were generated correctly. **Content that the old scanner already erased from the snapshot cannot be
   recovered** — only the shell comes back for such a jar.
8. Admin: `/jar selftest shell`, `/jar selftest content`, `/jar selftest marker <x> <y> <z> <block>`,
   `/jar selftest legacy` (pretend an upgrade: forget the bitmaps, every cell legacy; memory only),
   `/jar selftest phases` (adds a `materialize:` line with chunks, writes, µs per write, slowest chunk, freezes).

### Selftest lines added by this fix

`materialize_map_file` (the bitmap through the real storage layer, truncated file rejected), `materialize_idle`
(nothing queued, active or frozen when nobody is inside).

### What the bot covers and what it cannot

`scenarios/jar_combine_shell.scn` reproduces the bug (a void-generated east edge of the future cell, via a `move`
to the edge from inside a jar) and checks shell, both markers, the snapshot content, the freeze/release log lines
and the same again after leaving and re-entering. `scenarios/jar_combine_legacy.scn` repeats it for a legacy cell
(`/jar selftest legacy`), including "a removed block is not resurrected" and the no-write inspection. **Not
verifiable without a real client:** how the 0.2-1 s freeze feels, and that the client shows the new walls without a
chunk resend (the plugin writes with `NOTIFY_LISTENERS` / the chunk handle, both documented to notify clients).
Not reachable by the bot: a server restart in the middle of a scenario (step 6).

---

## Plan 13 — World identity, GourdPerms, hardening, release 1.0.0

What the bot covers (`jar_nether`, `gourd_perms`, `session_restore_gone`, `session_restore_nofallback`,
`items_styled`, `perf_*`) is listed in `docs/BOT_TESTING.md`. Manual steps for what it cannot see:

### Manual test script

1. **Nether and end with a real client.** `/execute in minecraft:the_nether run tp @s 0 100 0`, build a platform, `/jar create`,
   place the jar, `/jar admin info`: expected `State: placed at world_nether x,y,z`. Enter, then `/jar exit`: expected
   you are back in the nether (not the overworld). Repeat in the end (`world_the_end`). `/jar list` shows
   `outside=world_nether:…`.
2. **Same coordinates, two dimensions.** Place a second jar at the same x/y/z in the overworld; both are listed, each
   opens its own interior, breaking one leaves the other.
3. **Upgrade from a pre-1.0 data folder.** Put a `jars.json` written by an older build (jars with `"world": "world"`)
   into the data folder and start: the jars are placed in the overworld, and after the first save the file reads
   `"world": "world|minecraft:overworld"`. The log has no error.
4. **GourdPerms with a real client** (second, non-op account): `/jar give <name>` and `/jar list` → `You do not have
   permission.`; as admin `/gp user <name> permission set "WorldInAJar:give" true` (quotes!) → `/jar give` works; set
   `"WorldInAJar:admin"` → `/jar list` and `/jar reload` work; `permission set "WorldInAJar:enter" false` → right-clicking
   a portal shows `You do not have permission to enter jars.`; `permission unset` restores it. Without GourdPerms
   installed, ops keep `give/list/reload/admin` and everybody else has `create/enter/exit/back`.
5. **Rejoin after the jar is gone.** Stand inside a jar, quit, stop the server, delete that jar's entry from `jars.json`
   (keep `sessions.json`), start, join: red `The jar you were in no longer exists.` and you stand in front of where the
   jar was (not at the interior coordinates in the main world).
6. **A corrupt data file.** Stop the server, overwrite `sessions.json` (or `deferred.json`, `spectators.json`,
   `pending_ops.json`, `mirrors.json`) with text that is not JSON, start: one `ERROR` line `… is corrupt and was moved to
   … .corrupt-<time>`, the plugin runs, the garbage file is kept as `*.corrupt-<time>`. For `jars.json` the plugin also says
   that jar creation is disabled until the file is restored or deleted (`/jar create` and placing a new jar refuse).
7. **Full disk.** Fill the disk (or make `plugins/data/WorldInAJar` read-only) while jars change: the log shows
   `Failed to save jars.json …` about every ten seconds, the old file stays as it was, and the next successful write after
   freeing space contains everything.
8. **Config reload.** Edit `config.toml` (`isolation.teleports = false`, `preview.exterior.viewer-distance = 20.0`,
   `jar.last-holder-minutes = 1`), `/jar reload` (no restart): teleports across the boundary are allowed, the
   miniature appears from 20 blocks, a jar held for one minute is recallable.
9. **Styled names.** `/jar selftest styled_item` gives a stick with a green name and red lore: the colors are visible in
   the inventory. Jar items themselves are plain text like in Java.
10. **Release build.** `scripts/dev.sh release` prints `RELEASE OK: release/world_in_a_jar-1.0.0.wasm …`; copy it to a clean
    server's `plugins/` and start: `Loaded WorldInAJar (1.0.0)`.

### Selftest lines added by this plan

`world_identity` (every world has a unique key and `by_key(key_of(w))` is `w`), `corrupt_files` (every file kind: garbage
is quarantined with its bytes intact, reported once, never overwritten), `write_failures` (an injected failing write keeps
the old file and re-arms the dirty flag of `jars.json`, `sessions.json`, `deferred.json`), `reload_applies_config`.
The drills log their problems as `WARN (drill) …` lines, not errors. Console commands used by scenarios:
`jar selftest restore_giveup`, `jar selftest styled_item`.

### Not verifiable without a real client

The look of everything in the previews, mannequin skins, the spectator camera, that vanilla clients accept the
nether/end jars' interiors without a chunk resend, and Distant Horizons (planned, not part of 1.0.0).


## Plan 14 — PumpkinVoice and Distant Horizons integrations, containment-loop fixes

What the headless bot and the unit tests already cover: the *messages* (which routes, zones and player overrides are
sent to PumpkinVoice, compared with what the real forked PumpkinVoice reports back from `get_state`), the idle rule
(nothing but one probe every 10 s while the other plugin is absent), the Distant Horizons policy exchange against a
fixture plugin, and every ring case. What only a human can judge is **what it sounds like** (muffling, loudness,
direction) and what a Distant Horizons client renders.

### Deliberate deviations (Plan 14)

- Both integrations are soft: with the other plugin missing, too old or disabled, nothing changes and nothing is logged
  except one info line per state change. Neither is in the plugin's declared dependencies.
- Entering a jar that is part of a ring (a jar that is, through carriers and placements, inside itself) is still refused
  (the Java behavior); *leaving* such a jar takes the "carried jar without a carrier" exit (last outside anchor, or world
  spawn) instead of putting the player back into the jar they are leaving.

### Prerequisites

- A Pumpkin server (nightly, see the README) with the plugin, PumpkinVoice **built from the fork branch
  `feat/addon-api`** (upstream releases do not have the API yet), and Simple Voice Chat installed in two or three
  Minecraft clients (the mod version PumpkinVoice documents). Use headphones: direction matters.
- `plugins/data/WorldInAJar/config.toml` with the defaults; `/jar selftest voice` prints the link state.
- Players: **A** (carrier / outside), **B** (inside the jar), **C** (a bystander, outside, ≥ 5 blocks away from A unless a
  step says otherwise). Keep all three within 48 blocks of each other where "outside" is mentioned (voice range).
- On the server console, `jar selftest voice` after every step shows `link=ready`, the held routes and
  `remote: … MATCH` (the table PumpkinVoice holds equals the one we computed). A `MISMATCH` is a bug.

### 0. The link and its states (no audio needed)

1. Start the server **without** PumpkinVoice: the log has `PumpkinVoice is not loaded: jar voice routing stays off`
   once; `jar selftest voice` says `link=absent`, `builds=0`, `messages=probes`. Play normally: nothing changes.
2. Load an upstream PumpkinVoice release (no addon API): `…has no addon API (an older release)…` once, `link=too-old`, no table ever built.
3. Load the fork: `PumpkinVoice <version> found: jar voice routing is on` within ~10 s; `link=ready`.
4. `voice.enabled = false` + `/jar reload`: the table is cleared (`voice ipc -> {"op":"clear"…}` in the log), `link=disabled`;
   `true` again + reload: set again.
5. Stop PumpkinVoice while the server runs: `PumpkinVoice was unloaded` (or similar), `link=absent`, no errors; start it
   again (or restart the server): found again, the table is sent again.

### 1. Row 1 — a jar carried by A (B inside)

B enters A's jar (A places it, B right-clicks the portal, A picks it up again; or B enters it in A's inventory via
`/jar admin`). A and B talk.

- **A hears B**: quiet (about 40 % loudness) and *muffled*, as if from a pocket, coming from the body/hip of A (not from
  a direction in the world).
- **B hears A**: clearly, **not** quieter with distance, from *above* (the ceiling of the room), slightly louder than normal
  (boost 1.3).
- **C (bystander) hears nobody in the jar and is not heard by B** (default `voice.carried-bystander-radius = 0`).
  Set it to `8`, `/jar reload`: C within 8 blocks of A now hears B, very quiet and muffled (half of A's level), and B
  hears C quietly from above. Back to `0`: private again.
- C and A hear each other normally (outside the jar nothing changed).
- Whisper (the mod's whisper key) from B: **A does not hear it** (default `voice.relay-whisper = false`); with `true` A does.

### 2. Row 2 — A carries two occupied jars (B in J1, D in J2)

A hears B and D, both muffled. B and D each hear A from above. **B and D do not hear each other** (two separate rooms in
one pocket). `jar selftest voice` shows two zones, no route between them.

### 3. Row 3 — nested jars (chain, hop by hop)

A carries jar J2 and D stands inside J2; D carries jar J1 and B stands inside J1 (J1 ⊂ J2 ⊂ A):

1. A takes J2; D enters J2 (D has J1 in the inventory); B enters J1 (D must carry it, B enters it from D's inventory with
   `/jar admin`, or D places J1 inside J2 and B enters, then D picks it up).
2. B speaks: D hears B (one wall: quiet, muffled). **A hears B much quieter and more muffled** (two walls: 0.4 × 0.4 = 0.16,
   muffle 2). C (outside) hears nothing.
3. A speaks: D hears A from the ceiling; B hears A from the ceiling too, **quieter** than D does (the second wall still
   applies, quieting compounds per hop) — and, at depth 8 or when the gain falls under the floor (0.05), not at all.
   Nobody hears anybody twice (no echo, no doubled voice).
4. Put the nest **in a loop** (the ring case of step 11): the voice just ends at the loop point, nobody is heard
   twice, nothing hangs.
5. `voice.max-depth = 1` + `/jar reload`: only the first wall applies.

### 4. Row 4 — a jar placed at a block

A places the jar, B stays inside. C, D and A are around it.

- Anyone within the voice range (48 blocks, whisper 24; or `voice.placed-range` when set) of the glass hears B: quiet and
  muffled, coming from **the jar block's position** (walk around the jar: the direction follows; walk away: it fades
  with distance and ends at the range).
- B hears those players from above, clearly, **without** falloff while they are within range; beyond the range, nothing.
- Players beyond the range hear nothing.

### 5. Row 5 — no holder: dropped, ender chest, container, unknown

With B inside:

1. A drops the jar (`Q`): within about a second B and A can no longer hear each other (B hears nobody but jar-mates).
2. A puts the jar in a chest, then picks it up and puts it in the **ender chest**: nobody hears B, B hears nobody.
3. A picks the jar up again: routing is back within ~1 s.
4. B's jar-mate E (a second player in the same jar) hears B normally throughout (proximity inside the jar is untouched).

### 6. Row 6 — the holder changes

Each of these must change who hears whom *within about a second*, with no leftover routing (check with
`jar selftest voice`, `remote: … MATCH`):

handover (A gives the jar to C: now C hears B, A does not); drop and pickup; place and pick up; A logs out (B hears nobody
outside, the table has no route for A); A dies (the jar drops: row 5); `/jar back` recall; combining two jars with
occupants (the occupants of both halves hear each other and the carrier); detaching a part with B inside it.

### 7. Row 7 — spectators (the *body* is what speaks and hears)

1. **Follow carrier**: B is inside A's jar, right-clicks the interior door wall (B spectates from A). B talks: A hears B
   **once**, muffled and quiet, from A's hip (not doubled by proximity, not from the camera); jar-mates hear B from where B's
   *body* is inside the room. B hears A from the ceiling (IN) and the jar-mates from where they are relative to B's body.
2. **Inspect**: A holds a jar with B inside; A shift-right-clicks the jar in the inventory (inspect, flying inside). A talks:
   players near A's *body* (outside) hear A normally from the body; **B inside hears A once, from the ceiling**, not from
   the flying camera. A hears nearby outside players normally, and B muffled (as A's carrier-relayed jar).
3. Vanilla spectators and creative players: unchanged mod behavior; plain `/gamemode spectator` has no override.
4. Whichever way a spectator comes back (sneak, `/jar exit`, quit, relog): the routing returns to normal within a second.

### 8. Row 8 — everything the mod already does

Unchanged: players who are muted or deafened; per-player volume sliders (the volume applies to relayed voice too); players
without the mod or on Bedrock (nobody hears them, they do not break anything); **voice groups**: a speaker in a group is
never relayed through the glass, and a receiver in the speaker's group is not doubled.

### 9. Rows 9–11 — same jar, sibling jars, no echo

- Two jars standing close together in the interior world (create 3 jars, put a player in each, spacing as configured, also
  with `interior.cell-gap` set low like 24): the occupants of different jars **never** hear each other, whatever the distance.
- Occupants of one (combined) jar hear each other normally across all its cells.
- A is in jar J1 and carries jar J2 with B in it: B hears A from the ceiling; J1's other occupants hear A normally; B's
  voice reaches A (muffled) and **not** J1's other occupants (A is a holder, not a speaker there).
- At no point does anybody hear the same voice twice or hear their own voice back.

### 10. Rows 12–13 — cost and privacy

- With no occupied jar: `jar selftest voice` `routes=0 zones=0`; `jar selftest phases` shows the `voice` phase at ~0.
- Many occupants (10 players in one jar): voice stays smooth; the plugin only logs table changes
  (`voice ipc -> …`), nothing per second except the 5 s heartbeat (debug level).
- Privacy: nobody outside the voice range of a jar hears it; a private group call inside the jar is not relayed; whispers
  not relayed by default.

### 11. Containment loops (also without voice)

1. A carries jar J1. B enters J1 and takes jar J2 from their inventory… (anything the Java plugin allows); then try to put J1 inside
   J2 (insert with the hotbar key, or place it from inside): **refused** with the usual message (cycle).
2. Make the ring by other means (admin commands / a stale record, or A inside J1 carrying J1: `jar selftest containment_ring_safe`
   builds rings synthetically). In a real ring of one: A is in J1 and J1 is in A's inventory (possible after a combination or
   an admin move): **A leaves** through right-click the door wall, walking out, `/jar exit`: A stands at the jar's last outside
   anchor / the world spawn, not inside the jar again, no loop, no error. `/jar admin exit <name>` the same; an evicted
   player (admin eviction) the same; relog inside the ring jar: session restore falls back the same way.
3. A *placed* jar that stands inside a ring: its exterior miniature and its interior view show the sealed room (no outside
   world scene, no jar rendered as its own surroundings); no crash, no endless chain.

### 12. Distant Horizons (needs a real client with Distant Horizons)

With the real `DistantHorizonsSupportPumpkin` built from the fork branch `feat/dh-world-policy-api`, and `WorldInAJar` in
`api.allowed` of its config:

1. Log (first ~10 s): `DistantHorizonsSupportPumpkin <version> found: the interior world's LODs are capped`;
   `jar selftest dh` shows `link=ready` and `held=…`. Without the allow-list entry the log says `…does not allow
   WorldInAJar to set world policies…` and the interior world is *not* capped.
2. Enter a jar and look around from far above or fly in spectator mode over the interior world: **no LODs of other jars'
   interiors** are drawn at the horizon (render distance 0). Set `distant-horizons.interior-render-distance = 8`,
   `/jar reload`: LODs reach 8 chunks. Back to 0.
3. The overworld, nether and end keep their full LODs.
4. Restart the support plugin only (unload/load): within ~20 s the policy is set again (`jar selftest dh renewed=0` → set).
5. `distant-horizons.enabled = false` + `/jar reload`: the policy is cleared (the interior world gets LODs again), no more
   messages; with an upstream support plugin without the API: `…no world policy API (an older release)…`, nothing else.

### Selftest lines added by this plan

`voice_absent_idle`, `dh_absent_idle`, `voice_table_synthetic`, `containment_ring_safe`. Console: `jar selftest voice`
(link, generation, zones, players, routes, messages, probes, builds; held/computed table; `remote: … MATCH|MISMATCH`),
`jar selftest dh` (`link`, `held`, `renewed`). Bot scenarios: `voice_routes` (+`.bot2`), `voice_spectator` (+`.bot2`),
`voice_nested`, `containment_ring`, `voice_absent`, `voice_disabled`, `dh_policy`, `dh_real`, `dh_disabled`
(`docs/BOT_TESTING.md`).

### Not verifiable without a real client

How the routed voice *sounds* (loudness, muffle, direction from the hip/block/ceiling), the per-player volume sliders
applying to relayed voice, and that a Distant Horizons client stops drawing LODs for the interior world.

## 1.1.1 — refused placement keeps the jar visible (manual, real client, survival)

1. Combine two jars, break the combined jar and pick the item up. Put a block where its second
   part would go and right-click to place it. Expected: `There is not enough empty space for this
   2x1x1 jar assembly.`, no glass appears, and **the jar is still visible in your hand** (before
   1.1.1 it vanished from the hotbar until the slot was clicked).
2. Repeat the click five times quickly. Expected: still exactly one jar in the hand.
3. Remove the obstacle and place it. Expected: `Jar placed.` and the hand is empty.

## 1.1.1 — touch transfer is optional (manual, real client)

1. Default config. Walk into the portal of a placed jar. Expected: you bump into the glass, nothing
   happens. Right-click it: you are inside. Walk into the inner door wall: nothing. Right-click it:
   you are outside.
2. `transfer.players = true` in `config.toml`, `/jar reload`. Expected: walking into the portal
   enters, walking into the inner door wall leaves.
3. Still on: a friend picks the jar up while you are inside; walk into the inner door wall.
   Expected: `You are now inside the player carrying this jar. Sneak to return.` and you see through
   your friend; you are **not** thrown out next to them. Sneak: back inside.

## 1.2.0 — the barrier shell is outside the room (manual, real client, creative)

1. Fresh server (or a new jar): enter a jar of the default scale 8. Walk from wall to wall, along
   the floor and under the ceiling. Expected: the room is 8 blocks wide, long and high; you cannot
   leave it; the walls, floor and ceiling you bump into are invisible barriers directly behind
   the outermost blocks. Place a block in each corner of the room, on the floor and against the
   ceiling: all work (before 1.2.0 the outermost layer was a wall of barriers).
2. Hold a barrier item: the shell is one block thick, one layer outside the room on every outside
   face, without the edges between faces. Try to break it in creative: `The glass boundary of a
   jar cannot be broken.` Do this on the north and the west wall too.
3. Right-click the wall behind your arrival point: you leave the jar. The same for a jar whose
   door faces north and one whose door faces west.
4. Look out through the glass: the floor glass is flush with the floor, the ground next to the jar
   is level with it, and the outside world is not raised any more. From outside, the miniature
   fills the whole glass up to its faces.
5. A combined jar (2x1x1): the room is 16 x 8 x 8; the joint between the two cells is open; each
   cell has its own glass per wall.
6. **Upgrade from 1.1.x** (copy a 1.1.x server with jars that contain builds on the floor, against
   the walls and in the corners): start it with 1.2.0. Enter a jar that was built before.
   Expected: you are held for a moment, then released. The old floor layer is air (you stand 1
   block below your builds), the old wall and ceiling layers are air, the blocks of your builds
   are where they were, windows you built in the old walls are still there, containers keep their
   contents, and the new shell stands outside the room (`/jar selftest shell` reports OK). Leave
   and enter again: nothing came back, nothing disappeared. Enter a jar that nobody has visited
   since the upgrade (and a combined jar that was never entered): the same result.
7. Put a barrier block into the room (creative), leave, restart the server, enter: it is still
   there (the old barrier layer is dropped only once, when a 1.1.x file is converted).

Bot scenarios: `shell_margin` (new jar, all six sides, north and west exit walls) and
`shell_migration` (a padding-era server fixture under `tools/wiaj-bot/scenarios/fixtures/padding-era`).

## 1.4.0 — plan 17: preview lighting, outside time and weather, mirrors, teleport allowed worlds, safe arrival (manual, real client)

1. **Miniature without gaps.** Build a checkerboard of two colours of concrete (and a wall of
   stone) in a jar of scale 8 and one of scale 32, leave and look at the jar from 1 to 3 blocks
   away, in daylight and at night, from straight on and at a grazing angle. Expected: the
   miniature is a solid surface, no dark lines between the cubes (1.3.0 and Java show a thin dark
   grid), no flicker where two cubes meet, and no flicker between the miniature and the glass.
   Put a stained-glass block and a glass pane next to stone: the coloured glass looks as in 1.3.0
   (its inner faces show through it), no flicker. A combined 3x1x1 jar: the miniature is
   continuous across the joints between the parts.
2. **Light of the miniature.** A jar of scale 8 with a build inside (a room with a roof, an open
   courtyard, a torch in a dark corner), placed outdoors and then in a cave. Look at it at noon, at
   night and in the rain. Expected: the open parts of the miniature are bright by day and dim at
   night with the sky, the roofed parts are darker, the torch's surroundings glow; the cave does
   not make the miniature black. Place a block directly on the jar's top and around it: nothing
   changes in the miniature (before 1.4.0 it went black). `preview.lighting.mode = "fixed"` and
   `/jar reload`: every block full bright; `"client"`: the old look (one light for all).
3. **Light of the outside view.** Inside a jar placed next to a lit torch and a dark overhang:
   the blocks by the torch are bright, the overhang dark, the open ground follows the sky. Build a
   pillar on the cell centre inside the jar (where the old light point was): the outside view stays
   lit. Leave, let the outside chunks unload (walk 200 blocks away, come back via `/jar admin
   enter`): the view drawn from the cache is lit the same way.
4. **Sun and weather inside.** Enter a jar at noon, `/time set night` outside (from the console):
   the sky inside goes dark within a second. `/weather rain` and `/weather thunder`: it rains and
   thunders inside (the interior world itself stays clear, see `/jar admin info` of a second
   player). Leave by every way (portal, `/jar exit`, `/jar admin exit`, death inside, relog):
   your own time and weather are back each time (`/time set day` while out: daylight).
5. **Mirrors.** A second player near a jar: crouches, swims, crawls under a slab, flies with an
   elytra, sleeps in a bed, sets themself on fire, drinks invisibility, swings a sword and
   switches the held item. Expected: the small figure in the jar (and the giant one in the
   outside view of an occupant) does the same at once; no name and no "Mannequin" text over any
   figure; an invisible player's figure shows only armour and held item. Spectator mode: no
   figure. `preview.markers.names = true`: the names come back (never over an invisible player),
   the "Mannequin" text never.
6. **A plugin that parks players.** With a plugin that moves players to its own world for a
   moment (for example a skin plugin refreshing a skin): use it while inside a jar. Expected: no
   "You cannot teleport out of a jar." message, you are back on the same spot inside the jar,
   the jar's lore still lists you, the outside view and the sky are back within a second.
7. **No arrival inside a block.** Build a 2-block-high wall over the spot behind a jar's door
   (inside) and leave; enter again: you arrive next to it, no suffocation overlay or damage. Put a
   block at head height in front of a jar's door and `/jar exit`: you arrive beside it on the
   ground. Fill a small jar completely: the portal says `There is no free place to stand in this
   jar.`; `/jar admin enter` still takes an admin in (into the stone; creative recommended).

## 1.4.0 — plan 18: block states, fluids and block contents in the previews (manual, real client)

The headless bot proves the bytes of every item below (states, quad rectangles and colours, text,
item components, transforms against the vanilla numbers: `scripts/bot-test.sh preview_states*
preview_fluids* preview_signs* preview_items* preview_content_cap`). What needs eyes is the look,
once on a vanilla 26.4 client and once with Sodium, Iris (with and without a shader pack),
EntityCulling and MoreCulling. Build inside a jar at the default scale and look at the miniature
from outside, then build the same next to the jar and look from inside.

1. **Pairs.** A double chest in each of the 4 facings, a trapped one, a copper one: one chest,
   latch in the middle, no open side. Place the second half while a second player watches the
   miniature: it joins within a second; break one half: the other becomes a single chest.
2. **Two-block and connected blocks.** A door (both halves; open and close it with a click while
   watched), a bed, a sunflower, an extended piston; a fence corner, a wall post, a pane cross,
   corner stairs, powered redstone wire, vines on two faces: drawn as in the world.
3. **Caps and culling.** `preview.exterior.max-blocks` set low: no half chest at the cut. Inside a
   jar beside a house: a double chest whose half is hidden behind a wall is drawn whole.
4. **Fluids, the deciding item.** A pond, an aquarium with glass walls, a waterfall, a lava pool,
   a waterlogged stair: the quads are visible from every side and from above, the water reads as
   water, nothing flickers against the aquarium glass, stained glass behind the water, or the
   jar itself. If a face is missing everywhere, the front side of a quad is the other one (one
   constant); if quads flicker or vanish with the mods, `preview.fluids.mode = "blocks"` is the
   fallback (report it).
5. **Sign text.** Standing, wall and hanging signs, front and back, in both previews: the text
   sits on the board, centred. A dyed sign has its colour; a glowing sign is bright in a dark
   room but has **no outline** (stated limit); a plain sign in a dark room is dark. Walk away
   from a jar with signs inside: the text vanishes beyond `preview.content.text-range` (8 blocks)
   and comes back when you return.
6. **Heads, banners, pots.** A player head with a skin (the first sight may show the default
   skin until the client loaded the texture), a standing banner and a wall banner with patterns
   (the wall banner shows a short pole stub, about 1/6 block, under its cloth: accepted), a pot
   with sherds: each exactly where the plain block was, facing the same way.
7. **Campfire and lectern.** A campfire with four items: they lie flat on the logs in the four
   corners, in both previews. A lectern with a book: the book lies on the slope and reads as a
   book (the orientation is derived from the vanilla renderer, not seen yet: if it is wrong, set
   `preview.content.lecterns = false` and report it).

## 1.4.0 — plan 19: jar rotation (manual, real client)

The bot proves the numbers (`scripts/bot-test.sh jar_rotation jar_rotation_shape jar_rotation_off
jar_rotation_occupied`: list values, glass, portals, transfers, the quarter-turn quaternions on the
wire) and the unit tests prove the geometry for all four turns. What needs eyes:

1. **Turn a furnished jar.** Inside a jar build something with a clear front: stairs, a chest, a
   wall sign, a player head, a standing banner, a bed, a door, a fence corner, some water. Break
   the jar standing east of it, place it standing south of it. From outside: the miniature is the
   room turned a quarter (what faced east now faces you), the stairs, chest, sign, head, banner,
   bed and door look right (not mirrored, not lying on their side), the sign text sits on the
   board, the water surface is level and visible from every side, and there is no flicker and
   no gap at the glass or between the cubes. Repeat for the other three sides.
2. **Look out of a turned jar.** Next to the jar build a marker (a gold block east of it, a tower
   north of it). Enter: the outside view is turned with the jar (the gold block appears in the
   direction the turned jar's interior side faces), the portal wall still looks out through the
   portal, water and signs outside are turned too. The sun and moon are **not** turned (stated
   limit). Mirrors of players walking outside move in the turned directions.
3. **Through the portal.** Walk, throw an item, lead a mob through the turned portal in both
   directions: everything comes out in front of the door and moves away from it (the direction of
   travel is turned), the player faces away from the door.
4. **A combined, turned jar.** A 3x1x1 jar placed turned (1x1x3): the glass, the miniature and the
   outside view line up with each other; attach and detach a part.
5. **Occupant during the turn.** A second player inside while the jar is broken and placed again
   turned: the occupant does not move, the outside view changes orientation once, no old blocks
   stay behind.
