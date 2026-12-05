# Plan 02 — plugin bootstrap: state, tick loop, config, persistence, text, permissions, items, recipes, commands

**Goal.** Turn the empty plugin into a running skeleton that every later plan plugs into: global
state, the single tick loop with budgets and a delayed-job queue, config and repository files,
the message/text layer, permissions, jar items and recipes, and the `/jar` command tree with the
subcommands that need no interior world (`create`, `give`, `list`, `reload`, `selftest`).

**Read first (in this order):** `AGENTS.md`; `.agents/skills/wiaj-port-workflow/SKILL.md`;
`.agents/skills/pumpkin-plugin-dev/SKILL.md` **and** its references `lifecycle-events.md` and
`items-gui-commands-permissions.md` (whole files); `docs/port/PARITY.md`; then the Java specs:
*spec01* = `docs/port/java-spec/01-core-geometry-and-data.md` §13, §14, §15;
*spec02* = `docs/port/java-spec/02-interior-commands-recall.md` §0, §1, §4.
The pure pieces already exist in `crates/wiaj-core` (plan 01) — use them, do not re-implement:
`Config`, `DEFAULT_CONFIG_TOML`, `JarRepository`, `JarRecord`, `JarId`, `PlayerId`,
`item_codec::*`, `lore::*`.

**Scope.** `src/**`, root `Cargo.toml` (dependencies only), `docs/TESTING.md` (create). You may add
small pure helpers + tests to `crates/wiaj-core` when a requirement says "pure".

## Requirements

### A. Crate setup
**A1.** `src/lib.rs` starts with the deny attributes from the workflow skill R1 (same list as
`wiaj-core`, plus `clippy::await_holding_lock` is irrelevant — skip it). Keep `PluginMetadata.name
= "WorldInAJar"` (permission namespace depends on it), version from `CARGO_PKG_VERSION`, authors
`["Kuroizawa"]`, permissions `["fs.read.data", "fs.write.data"]`, `dependencies: vec![]` (GourdPerms
must **not** be listed — a missing dependency aborts loading of all plugins).
**A2.** Module layout exactly as in the workflow skill §4: `state.rs`, `tick/mod.rs`,
`text.rs`, `storage.rs`, `items.rs`, `recipes.rs`, `permissions.rs`, `commands/{mod,create,give,
list,reload,selftest,stubs}.rs`, `selftest.rs`. `lib.rs` contains only the `Plugin` impl and the
ordered wiring in `on_load` / `on_unload`.

### B. Global state (`state.rs`)
**B1.** One `static STATE: OnceLock<State>`; `State` holds independent `Mutex`es (not one big
lock): `config: Mutex<Arc<Config>>` (handlers clone the `Arc` and drop the lock immediately),
`repo: Mutex<JarRepository>`, `tick: Mutex<TickState>`, `storage: Mutex<StorageState>`, plus
`AtomicU64 current_tick`, `data_folder: String` (set once in `on_load`). Later plans add fields.
**B2.** Accessors `with_repo(|r| ...)`, `with_tick(...)`, `config() -> Arc<Config>` etc. whose
closures are documented "must not call any host function" (workflow R2). Lock acquisition uses
`lock().unwrap_or_else(|e| e.into_inner())` — never `unwrap`.
**B3.** Lock order (to avoid deadlock when two are needed): `repo` → `storage` → `tick`. Document
it at the top of `state.rs`; never take two locks unless necessary.

### C. Tick loop (`tick/mod.rs`) — the only scheduler of the plugin
**C1.** In `on_load`, schedule exactly **one** repeating task with period 1 tick (delay 1) via
`pumpkin_plugin_api::scheduler` (see skill). Store its task id; cancel it in `on_unload`.
No other `schedule_*` call may exist anywhere in the crate (grep-checkable).
**C2.** Each run: increment `current_tick`; take the per-tick deadline `Instant::now() +
performance.max-millis-per-tick`; run **phases** in a fixed order, each phase receiving
`&Server` (valid only during this call — never store it) and a `&mut Budget`:
`1 delayed jobs → 2 storage flush → 3..n (registered by later plans)`. Implement phases as a
`const PHASES: &[fn(&Server, &mut Budget)]` array in `tick/mod.rs` so later plans append one line.
**C3.** `Budget { deadline: Instant, ops_left: u32 }` with `fn spend(&mut self, n: u32) -> bool`
(false when exhausted) and `fn time_left(&mut self) -> bool` which calls `Instant::now()` only
every 64th invocation (cache the result) so the check itself is cheap. A phase that cannot finish
keeps its own cursor in `TickState` and resumes next tick.
**C4.** Delayed jobs: `enum Job { ... }` (start with `ConvertMarkers(PlayerId)`,
`SelftestStep(u32)`) and `run_later(ticks: u64, job: Job)`; stored in a `BinaryHeap` keyed by
`(due_tick, sequence)`. At most 256 jobs execute per tick; the rest stay queued. Jobs are data,
not closures (no leak, state survives re-entrancy).
**C5.** Overrun accounting: keep an exponential moving average of the tick task's wall time and a
counter of ticks over budget; expose both in `/jar selftest` output and log one `warn!` at most
every 600 ticks when the average exceeds the budget.

### D. Files (`storage.rs`)
**D1.** Paths under `data_folder`: `config.toml`, `jars.json`. Helpers
`read_text(name) -> io::Result<Option<String>>` (None when missing),
`write_atomic(name, &str) -> io::Result<()>` (write `name.tmp`, `File::sync_all` if it works,
`fs::rename` over the target; if rename fails with the target existing, remove target then
rename; on any error leave the old file intact and return the error),
`quarantine(name) -> io::Result<String>` (rename to `name.corrupt-<unix seconds>`).
**D2. Config load** (`on_load` and `/jar reload`): missing file → write
`DEFAULT_CONFIG_TOML` and use defaults; present → `Config::from_toml`; each warning is logged
with `warn!("config: {w}")`; TOML syntax error → log `error!`, keep the previously loaded config
(or defaults at startup) and **do not overwrite the file**.
**D3. Repository load:** missing file → empty repository; parse error → `quarantine`, log
`error!("jars.json is corrupt and was moved to {new}; jar creation is disabled until an admin
restores or deletes it")`, use an empty repository with `set_poisoned(true)` (plan 01 API) —
every code path that would allocate a cell must check `is_poisoned()` and refuse with
`§cJar storage is unavailable. Ask an administrator to check the server log.`; `skipped` entries →
one `warn!` each.
**D4. Saving:** phase 2 of the tick loop: if `repo.take_dirty()` and at least 20 ticks passed
since the last save → serialize under the lock, release the lock, `write_atomic`. On error: log
`error!` (rate-limited to once per 200 ticks), set dirty again. `on_unload` forces a final save
regardless of the debounce. Serialization of a large repository is the only allowed long
operation here; note its duration in debug logs.

### E. Text (`text.rs`)
**E1.** `legacy(&str) -> TextComponent`: converts `§`-coded strings (colors `0-9a-f`, formats
`k l m n o`, reset `r`) into a component tree using the TextComponent API from the skill
(find out from the skill/source whether raw `§` codes render; if they render correctly a
one-node component is acceptable **only if** the skill marks that as verified [RUN]; otherwise
build children per color run). The run-splitting itself is a **pure** function in `wiaj-core`
(`legacy_runs(&str) -> Vec<Run { text, color: Option<char>, bold, italic, underlined,
strikethrough, obfuscated }>`) with unit tests (empty string, leading code, consecutive codes,
`§r`, trailing `§`, unknown code kept literally).
**E2.** `mod msg`: every user-visible string of spec02 §4.5 as `pub const` with the exact text
(including `§` codes and punctuation), named after its meaning. `fn send(player_or_sender, &str)`
helpers for `Player` and `CommandSender`. No string literal shown to users may appear outside
`msg` (later plans extend it).

### F. Permissions (`permissions.rs`)
**F1.** Register in `on_load` (before commands): nodes `WorldInAJar:enter`, `:exit`, `:back`,
`:create` (default `Allow`), `:give`, `:list`, `:reload` (default `Op(PermissionLevel::Two)`),
`:admin` (default `Op(PermissionLevel::Two)`, children give/list/reload = true), and
`WorldInAJar:command` (default `Allow`, used only as the node of the root command).
Descriptions verbatim from spec02 §0.1. Constants `perm::ENTER` etc.
**F2.** `fn has(player: &Player, node: &str) -> bool` and
`fn sender_has(sender: &CommandSender, server: &Server, node: &str) -> bool` (console/rcon →
true). `admin` implies `give`, `list`, `reload` explicitly in these helpers as well (do not rely on
children resolution alone). GourdPerms needs nothing else: it grants nodes with
`player.set_permission`, which `has_permission` already honors.

### G. Items (`items.rs`) — spec01 §13
**G1.** Factories (each call builds a fresh stack; stacks cannot be cloned):
`make_jar(id: Option<JarId>, assembly: &JarAssembly, scale: i32, occupants: &[String], name:
Option<&str>) -> ItemStack` and `make_portal_side() -> ItemStack`. Base items, display names,
lore lines exactly per spec01 §13.2/§13.6 (lore through `wiaj_core::lore::lore`), names through
`text::legacy`. Custom data namespace `"worldinajar"`, keys = the constants of
`wiaj_core::item_codec` (id as string, scale as int, parts as int array, parts version int,
portal marker bool). `DataComponent::MaxStackSize = [0x01]` on jars (and on the portal side only
if Java sets it — check §13.6).
**G2.** Readers: `jar_id(&ItemStack) -> Option<JarId>`, `is_jar(&ItemStack) -> bool` (one host
call: `has_custom_data` on the parts key), `jar_scale`, `jar_assembly` (decode; `None` + debug
log on invalid data — never panic), `is_portal_side`, `custom_name_plain(&ItemStack) ->
Option<String>`. Recognition is by custom data only, never by item type (spec01 §17).
**G3.** `give(player: &Player, make: impl Fn() -> ItemStack) -> bool` — first empty slot in
`0..36` (hotbar first), returns false when full (workflow R9; skill "Giving items"). Callers send
`msg::INVENTORY_FULL = "§cYour inventory is full."` and abort their action when it returns false.
(Deliberate deviation from Java, which silently loses the item — list it in `docs/TESTING.md`.)
**G4.** Slot scan helper `for_each_inventory_item(player, |slot, &ItemStack| ...)` over slots
`0..36` + offhand, used by the sweep and later plans; it performs exactly one host call per slot
and nothing else unless the callback asks.

### H. Recipes and marker conversion (`recipes.rs`) — PARITY D6
**H1.** Register two shaped recipes in `on_load` (ids `worldinajar:jar`, `worldinajar:portal_side`,
patterns and ingredients from `item_codec`), outputs `minecraft:knowledge_book` ×1 (jar) and
`minecraft:debug_stick` ×1 (portal side). These two vanilla items are the **markers**: both are
unobtainable in survival, unstackable and not placeable.
**H2.** Conversion: `convert_markers(player) -> u32` scans the inventory with G4 and replaces
every stack whose item is a marker **and has no custom data at all and no custom name** with
`make_jar(None, single-cell assembly, clamped config jar.scale, &[], None)` or
`make_portal_side()`. (A marker carrying any custom data/name belongs to someone else — leave it.)
**H3.** Triggers (cheap, no polling of all players): (a) `CraftItemEvent` whose clicked item key
is a marker → `run_later(1, ConvertMarkers(p))` and `run_later(3, ConvertMarkers(p))`;
(b) `InventoryClickEvent` whose `clicked_item` **or** cursor item is a marker → same;
(c) `PlayerJoinEvent` → `run_later(20, ConvertMarkers(p))`. Handlers do nothing else and return
the event unchanged; they must be registered `blocking = false`? — **no**: check the skill for
which registration mode is cheaper and whether non-blocking handlers still get the data; choose
the cheapest mode that works and say which in the report.
**H4.** Jar and portal-side items must never be consumed as crafting ingredients (spec
`docs/port/java-spec/03-listener-portals-spectator.md` §A.1, §A.2, §A.21): in the
`InventoryClickEvent` handler, cancel the click when the clicked or cursor item `is_jar` /
`is_portal_side` and the click targets a crafting input slot or an anvil/grindstone/smithing/
stonecutter/loom/cartography input slot (slot ranges per the skill §5 and the `Screen` enum),
including shift-clicks while such a window is open. Keep the predicate **pure** in `wiaj-core`
(`fn click_feeds_workstation(window: WindowKind, slot: i32, shift: bool) -> bool`) with tests for
each window kind; the plugin maps `Screen` → `WindowKind`.

### I. Commands (`commands/`) — spec02 §4
**I1.** Root command names `["jar", "worldinajar", "wiaj"]`, description from spec02 §0.1,
registered with node `WorldInAJar:command`. Subcommand literals: `create`, `give <player>`,
`list`, `reload`, `exit`, `back`, `admin info`, `admin enter <jar…>` (greedy string),
`admin exit`, `selftest`. Root without arguments and unknown input → the usage message of
spec02 §4.2. Because `require` traps (skill), **every handler checks its permission itself**, in
the order Java does (spec02 §4.2/§4.3 — note `create` checks player-only before permission).
**I2.** `create`, `give`, `list`, `reload`: implement exactly per spec02 §4.2 (messages verbatim
via `msg`), with these adaptations: items delivered through G3; `give` argument uses the safest
player argument type the skill documents (fall back to a single-word string + online name lookup
if the selector type is unsafe) with suggestions of online names **prefix-filtered**; `list`
prints one line per record in the Java format (state, location, cell, scale, size, parts, portal)
— the lines are produced by a **pure** formatter in `wiaj-core` with tests; `reload` re-reads
config (D2) and `jars.json` (D3; if the in-memory repository is dirty, save it first), then calls
`reload_hooks()` — an empty function later plans extend.
**I3.** `exit`, `back`, `admin *`: registered now, handled in `commands/stubs.rs` replying
`§cThis feature is not available in this build yet.` after the correct permission/player-only
checks. Later plans replace the handlers, not the tree.
**I4.** `selftest` (node `WorldInAJar:admin`; console allowed): runs `selftest::run(server)`.

### J. Selftest (`selftest.rs`)
**J1.** Framework: `fn check(name: &str, result: Result<(), String>)` logging
`SELFTEST OK <name>` / `SELFTEST FAIL <name>: <reason>` with `info!` / `error!`, a final
`SELFTEST DONE ok=<n> fail=<m>`, and support for multi-tick checks via `Job::SelftestStep`.
**J2.** Checks added by this plan: `config_default_parses`; `config_file_roundtrip` (write a temp
file with `write_atomic`, read back, delete); `atomic_rename_overwrites` (write twice, second
content wins, no `.tmp` left); `repo_roundtrip` (build a repository with 3 jars in memory →
`to_json` → `from_json` → equal; no file written to the real `jars.json`); `item_jar_roundtrip`
(`make_jar` with a 2-part assembly → all readers return the inputs; `get_components` contains
`MaxStackSize`); `item_portal_side`; `legacy_text` (builds without error for every `msg` constant);
`uuid_random_distinct`; `permissions_registered` (every `perm::*` constant appears in the
registered set kept by `permissions.rs`); `recipes_registered` (no error returned at load — record
the result at registration time); `tick_advances` (schedules `SelftestStep` 5 ticks later and
verifies `current_tick` grew by ≥ 5); `budget_stats` (prints the EMA, never fails).

### K. Lifecycle order in `on_load`
1 init `STATE` (data folder) → 2 config → 3 repository → 4 permissions → 5 recipes → 6 events →
7 commands → 8 tick task → `info!("WorldInAJar {version} enabled: {n} jars loaded")`.
`on_unload`: cancel the tick task → final save → `info!`. Any failing step logs `error!` and
returns `Err(String)` from `on_load` (never panics).

## Acceptance
1. `scripts/dev.sh test` green (new pure helpers have tests).
2. `cargo build --release` zero warnings.
3. `SMOKE_COMMANDS=$'jar selftest\njar list\njar reload\njar create\njar give nobody\njar exit\njar' scripts/dev.sh smoke 12`
   is green; `run/smoke.log` shows `SELFTEST DONE ok=<n> fail=0`, the console replies for each
   command (console running a player-only command gets the Java message, not an error), and
   `run/plugins/data/WorldInAJar/config.toml` + `jars.json` exist afterwards.
4. Run the smoke command a **second** time (existing files) — still green, files unchanged except
   for nothing (compare checksums before/after and report).
5. Corruption drill: put `{ not json` into `run/plugins/data/WorldInAJar/jars.json`, run smoke
   with `jar selftest` — the file is quarantined, the error is logged, the plugin still loads;
   note that `scripts/dev.sh smoke` fails on ` ERROR ` lines by design, so for this drill inspect
   `run/smoke.log` manually and state the result; then delete the quarantined file and the bad
   state so the next run is clean.
6. `grep -rn "schedule_delayed_task\|schedule_repeating_task" src | wc -l` → exactly 1.
7. `docs/TESTING.md` created with a "Plan 02" manual script: crafting both recipes (marker turns
   into the real item within a moment, also with shift-click), `/jar create` with free and full
   inventory, `/jar give`, permissions with and without op, trying to put a jar into a crafting
   grid and an anvil, tab completion of every subcommand.

Report: per requirement (A1…K) done/deviation; which event registration mode you chose in H3 and
why; smoke log excerpts for acceptance 3–5; every API you had to look up in the WIT/source that
the skill did not cover (so the skill can be improved).
