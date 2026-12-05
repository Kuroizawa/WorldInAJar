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


