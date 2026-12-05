# Plan 11 — spectating: follow the carrier, and inspect a jar from the inventory

**Goal.** (1) A player inside a **carried** jar who right-clicks the exit wall becomes a spectator
locked onto the player carrying the jar; sneaking returns them. (2) Shift-right-clicking a jar
item in one's own inventory lets the player fly around inside that jar as a spectator. In both
cases a sleeping stand-in marks the body, and the return point survives quits and crashes.

**Read first:** `AGENTS.md`; workflow skill (R1–R14, §5); `pumpkin-plugin-dev` skill (banner about
events firing before the host applies the change) + `lifecycle-events.md`,
`world-blocks-entities.md` (gamemode, camera, teleport), `items-gui-commands-permissions.md`
(inventory click fields); `docs/port/PARITY.md` (D3, D8); `docs/BOT_TESTING.md`;
*spec03* = `docs/port/java-spec/03-listener-portals-spectator.md` Part C (all of C.1–C.14), §A.7
step 8.3, §A.8–§A.10, §A.26, §A.27, Part D; *spec01* §12 (`SpectatorRecovery`, already ported in
`wiaj-core::spectator_recovery`). Host behavior: `.reference/pumpkin-master`.
Existing code: `src/hooks.rs` (`spectator::*` stubs: `try_start`, `placed`, `deleted`,
`carrier_dropped`, `prepare_attachment`… — replace them), `src/preview/mirrors.rs` (sleeper API:
`sleep_inside`, `sleep_outside`, `move_sleeper`, `wake`), `src/carrier.rs` (who holds a jar),
`src/interior/policy.rs`, `src/listener/**`, `src/commands/{exit,admin}.rs`.

## Requirements

**A. Persistence** — `spectators.json` (spec03 §C.12 semantics, JSON instead of YAML: pure codec
in `wiaj-core` with round-trip tests, invalid entries skipped with a warning as §C.12 says),
written through the storage layer **synchronously before any state change** when a recovery is
created (§C.3 step 5 / §C.4 step 5: on a failed save remove the entry, send
`§cYour spectator return point could not be saved.`, return `Unavailable`). Loaded in `on_load`.

**B. `try_start(player, jar)`** — §C.3 steps 1–12 exactly (carrier = online player other than the
spectator whose **main inventory** contains the jar, smallest UUID string; use
`carrier::find_carrier` data but apply this exact rule), with: game mode through
`player.set_gamemode` (check its result), teleport through `policy::teleport`, the camera latch one
tick later as a `run_later(1)` job (§C.3 step 10) using the camera API the skill documents
(`set_camera` on the carrier's entity; if the host call is unavailable or fails, fall back to the
tick-follow of D and say so in the report).

**C. `inspect(player, jar)`** — §C.4 all steps, including the 3-tick validation grace
(`validationAfter`). Trigger (§A.26 step 3): in the existing `InventoryClickEvent` handler, a
**shift + right click** on a jar item in the player's own inventory (click-type values per the
skill; the bot found `clicked_item` can be `None` — read the hovered slot from the inventory as
`src/transfer/slot.rs` does) → cancel the click and call `inspect`; requires
`WorldInAJar:enter` exactly where Java checks it (§A.26). Results map to the messages of §C.14.

**D. `tick()`** — §C.5 every server tick, as a tick phase that does nothing when no spectator is
active (one `is_empty` check): for `FOLLOW_CARRIER` keep the spectator at the carrier (`target`,
`lockCamera`, §C.5 with its exact conditions for ending: carrier offline, carrier no longer holds
the jar, camera target changed, world mismatch…), for `INSPECT_JAR` end when the spectator leaves
the assembly bounds (`CellGeo::contains`) after the validation grace. Per active spectator at
most 4 host calls per tick.

**E. `restore(player, recovery)`** — §C.13 exactly (order of: wake stand-in, game mode back,
teleport through `policy::teleport` to the remapped position inside the jar for `FOLLOW_CARRIER`
or to the saved body position for `INSPECT_JAR`, fallback location when the jar is gone, removal
of the recovery and save). Game mode is restored only if the player is still in spectator mode
because of us (if they are no longer in spectator, do not force the saved mode — check what Java
does in §C.13 and follow it).

**F. Events and hooks** — implement every call site: sneak to return (§A.10:
`PlayerToggleSneakEvent`, only `FOLLOW_CARRIER`; check on master whether cancel works for this
event and whether it fires — if it does not fire, poll the spectator's sneaking flag in D);
`/jar exit` and `/jar admin exit` restore first (§C.2 `restore(player)`); quit/join (§C.6, §C.7,
and §A.9: a player with a recovery skips the normal session restore); `carrier_dropped` (§C.8,
from the drop event and from the carrier index noticing the jar left the inventory); `placed`
(§C.9), `prepare_attachment` (§C.10, remaps recoveries when jars are combined — the pure `remap`
exists), `deleted` (§C.11). The teleport guard must allow our own moves and must treat an active
spectator per §A.13 (they are in spectator mode in a foreign world by design).
Lore: spectators are hidden from "Players inside" (§A.16 note) — make `lore`/`occupants` skip
players in spectator mode as Java does.

**G. Stand-ins** — call the plan-10 sleeper API at the points §C.1 "Visual stand-in" names.

**H. Bot scenarios** (`tools/wiaj-bot/scenarios/`): `spectate_inspect.scn` — create + place +
pick up a jar, shift-right-click it in the inventory → game mode becomes spectator (the bot must
observe the game-mode change packet; add that observation if missing), position is inside the
interior, `/jar exit` → back at the body position in the original game mode; again, then fly out
of the bounds (teleport the bot's reported position by walking steps beyond the wall — the bot
has no collision) → auto-restore; relog while inspecting → restored on join with the original
game mode; inspecting a placed jar's item is impossible (no item) — skip. `FOLLOW_CARRIER` needs
two players: if the harness still supports only one bot, put it in the manual script; if you can
extend `scripts/bot-test.sh` to run a second bot for one scenario with modest effort, do it and
add `spectate_follow.scn` (carrier holds the jar, occupant right-clicks the exit wall, becomes a
spectator at the carrier, sneak returns; carrier drops the jar → returned).

**I. Selftest**: `spectators_roundtrip`, `spectator_idle` (0 host calls with nobody spectating).

## Acceptance
`scripts/dev.sh test`, `cargo build --release` (zero warnings), smoke `jar selftest` twice,
`scripts/bot-test.sh` all scenarios twice (report flakes: `preview_interior` line 87 is known to
be timing-marginal). `docs/TESTING.md` "Plan 11" manual script for the two-player flow and for
crash recovery (kill the server while spectating → rejoin → restored). Report: per requirement
done/deviation; camera API facts from master with `file:line`; whether sneak detection is
event- or poll-based and why; bot results.
