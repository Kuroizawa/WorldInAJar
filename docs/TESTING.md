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
   - Expected position: lands on a barrier floor inside a closed barrier shell with `(scale - 2)³`
     free interior space (default `scale = 32` → `30 × 30 × 30` open interior).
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
     `Force-exited the jar world.`.
   - Running `/jar admin exit` again while outside prints red `You are not inside a jar.`.
2. Re-enter the jar with `/jar admin enter <jar id or name>`, then test `/jar exit`:
   - If the jar is placed with an unobstructed glass door and non-blocking front block, `/jar exit`
     teleports you outside the door with green `Exited the jar.`.
   - If the jar is unplaced or the outside door/front block is obstructed, `/jar exit` replies red
     `The jar entrance is clogged or missing.` and leaves you inside.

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

1. Inside the jar, right-click the **inner wall on the door side** (the barrier wall behind your
   arrival point): you are teleported out in front of the portal.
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
   adopts the target's scale instead; `/jar create` always gives a bound item with an id.)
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
2. Inside a jar, `/tp` or `/spawn` out of the interior world.
   - Expected: cancelled, `You cannot teleport out of a jar.`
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

