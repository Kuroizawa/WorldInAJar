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
