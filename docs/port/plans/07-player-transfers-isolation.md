# Plan 07 — players walking through portals, carried jars, jar location tracking, isolation

**Goal.** Players pass through the portal by walking (both directions), a jar that is carried or
stored somewhere remains a real place with a known real-world anchor, and the interior is isolated
from foreign teleports, deaths and beds. Items and non-player entities through portals are plan 08.

**Read first:** `AGENTS.md`; workflow skill; `pumpkin-plugin-dev` skill + `lifecycle-events.md`
(event table: which of teleport / change-world / respawn / death / drop-item / pickup /
inventory-click / gamemode events fire, their fields, whether cancel and write-back really work),
`world-blocks-entities.md`, `items-gui-commands-permissions.md`; `docs/port/PARITY.md` (D3, D4, D8,
D9, D12); `docs/port/research/pumpkin-workarounds.md` §7 (void biome) and §8;
*spec03* = `docs/port/java-spec/03-listener-portals-spectator.md` §A.8–§A.20, §A.23–§A.28, Part B
(all), Part D; *spec02* §2 (`TeleportPolicy`), §3.9.
Existing code: `src/interior/{service,policy}.rs`, `src/listener/**`, `src/tick/mod.rs`,
`src/lore.rs`, `src/hooks.rs`, `wiaj-core` (`interior_geo`, `doorway`, `portal_geometry`).

## Requirements

### A. Pure transfer geometry in `wiaj-core::transfer` (port of the static parts of
`PortalTransferService`, spec03 §B.1, §B.5 `interiorDoorBounds`, §B.6–§B.8)
`outward_distance`, `outward_progress`, `outward_velocity`, `overlaps`, `approaches_exterior_door`,
`approaches_interior_door` (taking plain numbers: entity position, width, height, velocity, `from`,
`to`, jar origin/door/scale/cell min), `inside_destination`, `outside_destination`,
`interior_door_bounds`, `exterior_scan_box`, all constants of §B.1 as named `const`s. Port
`PortalTransferServiceTest` 1:1 and add tests for each door face of both approach functions
(inside/outside the distance window, moving toward/away, lateral miss, vertical miss) and both
destination functions with concrete numbers.

### B. Player walk-through (`src/transfer/players.rs`) — spec03 §B.3, §B.5, §B.7, §B.8, §B.10
**B1. No move event** (workflow R6). A tick phase runs every tick but only for *candidates*:
- interior side: players with a confirmed session (from the session map) — test
  `approaches_interior_door` for their jar only;
- exterior side: players within the `exterior_scan_box` of a **placed, portal-bearing** jar. To
  avoid a players × jars product, maintain a spatial hash of placed portal jars
  (`HashMap<(world_id, x>>4, z>>4), Vec<JarId>>`, key = chunks overlapped by the scan box; kept in
  `wiaj-core::repo` next to the footprint index, with tests) and look up only the player's chunk.
Positions come from the shared per-tick player cache; `from` is the cached position of the
previous tick (keep `prev: HashMap<PlayerId, (world_id, [f64;3])>`; first sighting uses
`to − velocity`, spec §B.5 `previousLocation`); velocity through one `get_velocity` host call
**only** after the cheap position tests passed.
**B2.** `move_player` = §B.3 with §B.7 `transferInside` / §B.8 `transferOutside` /
`transferFromCarriedJar` (living-entity branches), through `policy::teleport`, velocity re-applied
after the teleport, cooldown of 5 ticks keyed by player id (§B.10). As in Java, walk-through does
not check the enter permission or clogging (spec03 Part D notes this; keep it, and list it in
`docs/TESTING.md` as a known Java behavior).
**B3.** Session bookkeeping after a transfer: call the existing `sync_player_now` so the session,
scanner occupancy and lore refresh (§A.11 steps 3–5 / §A.28 `refreshAfterTransition`) update in
the same tick.

### C. Where is each jar? (`src/carrier.rs`) — spec03 §B.12
The Java code searches the whole server on demand (`findCarrier`). That is neither possible
(containers/item entities cannot be enumerated) nor cheap here. Instead maintain a **location
index** updated by what the plugin observes:
```rust
pub enum Holder { Player(PlayerId), EnderChest(PlayerId), ItemEntity { world: String, pos: [f64;3], entity: Option<u128> },
                  Container { world: String, pos: [i32;3] }, Unknown }
pub struct Sighting { holder: Holder, tick_epoch: u64 }           // per JarId, persisted in jars.json ("sightings")
```
**C1. Updates** (each is one cheap write): plugin gives/drops a jar item (creation, pickup drop of
plan 05/06 → `ItemEntity` with the entity uuid we just created); place event (entry removed);
`PlayerDropItemEvent` when the dropped stack is a jar (fields per the skill; → `ItemEntity` at the
player's eye position, and call `hooks::spectator::carrier_dropped`, §A.27); pickup events (per
the skill: the player pickup event fires after the item is already in the inventory → schedule
`Job::ScanPlayer(p)` next tick); `InventoryClickEvent` whose clicked or cursor item is a jar →
`Job::ScanPlayer(p)` 1 tick later (if the jar is then neither in the inventory nor the ender chest
and the click happened with a container window open, record `Container` at the block the player
is looking at via `ray_trace_block(6.0)`, else `Unknown` at the player's position);
`PlayerJoinEvent` → scan; and a background round-robin scan of **4 players per 20 ticks**
(inventory 0..36 + offhand + armor, ender chest only every 5th visit) which also clears the
`doomed` list entries of plan 06 for every jar id it sees and feeds the lore/rename sync (merge
the plan-05 rename poll into this single scan so each player's inventory is read once).
**C2. `real_world_anchor(jar)`** per §B.12 using the index: placed → top-centre formula; `Player`/
`EnderChest` (player online) → the player's position; `ItemEntity` → last known position (if the
entity uuid is known and its chunk is loaded, refresh the position — only when asked, not per
tick); `Container` → block + (0.5, 1, 0.5); otherwise `fallback_outside` (last placed origin +
(0.5, 1, 0.5), else the first world's spawn). Never returns a position in the interior world
unless the holder really is inside another jar (callers handle that case as Java does).
**C3. `find_carrier(jar) -> Option<Carrier { inventory: CarrierInv, location }>`** for §B.8
`transferFromCarriedJar` and plan 08: `CarrierInv::{Player(PlayerId), EnderChest(PlayerId),
Container{world,pos}, None}`.
**C4.** The pure index (struct, JSON codec, merge rules "newer sighting wins; `Unknown` never
replaces a concrete holder younger than 200 ticks") lives in `wiaj-core` with tests.

### D. Isolation (`src/listener/isolation.rs`)
**D1. Teleport guard** — §A.13 with all three branches and messages. Use the event(s) the skill
says fire for teleports and world changes; cross-world teleports may be a different event than
same-world ones — handle both so every route into or out of the interior world is covered. The
skill states `to-position` is not applied back, so the redirect of step 7.3 is "cancel + next tick
`policy::teleport` to the anchor (yaw/pitch of the original destination)". `policy::is_permitted`
(the in-flight set of plan 03) exempts plugin teleports. Config `isolation.teleports` read live.
If a cancel does not actually stop a cross-world move (verify in the host source and say so), the
guard's fallback is corrective: when the session sync sees a player in the interior world without
a permitted arrival and outside any jar they are allowed in, or sees a session player suddenly
outside without a permitted exit, apply the same rule after the fact (teleport back / to the
anchor) and send the same message.
**D2. Respawn and death** — §A.17, §A.18 (`deathJars`, `isolation.respawns` read live): Pumpkin
chooses the respawn world by dimension, so after the respawn event fires schedule
`run_later(1, Job::RespawnInsideJar{player, jar})` → `policy::teleport` to the saved respawn point
if still inside the jar (`CellGeo::contains`), else `entry_location`. Also §A.12/§A.14–§A.16
bookkeeping through the hooks and `refresh_after_transition`.
**D3. Bed** — §A.19 inside the existing interact handler (before the enter/exit logic, as the Java
priority order LOW < HIGHEST implies): bed blocks by block name suffix `_bed`; cancel; store
`RespawnPoint`; message verbatim.
**D4. Weather** — §A.23/§A.24 cannot be per-world (PARITY D9): occupants already get per-player
clear weather from plan 03; additionally nothing. Document.
**D5. Mob spawning** — when `interior.mob-spawning = false`, the generator fills each generated
chunk with the void biome (`pumpkin-workarounds.md` §7; biome fill in the `generate_biomes` phase).
Chunks generated earlier keep their biome; log this once when the setting is false and jars exist.
**D6. Quit/join** — §A.8/§A.9 ordering with the existing handlers (`deathJars.remove`, spectator
hooks, `preview::forget(player)` hook, lore refresh).

### E. Players inside the interior world but in no jar (left open by plan 03)
A player found by the session sync in the interior world outside every jar's assembly bounds for
more than 40 consecutive ticks (e.g. an abandoned old cell after a crash) and not in a permitted
teleport: move them to the default world's spawn with
`§cYou were outside any jar and were returned to the world.` (new message). Creative/spectator
players with `WorldInAJar:admin` are exempt.

### F. Crash safety for structural changes (hardening found in plan 06)
A crash between "record switched to the new cell" and "compose finished" leaves the new cell
without a snapshot while the old snapshot files still exist. Persist every pending operation in
`pending_ops.json` (`{"version":1,"ops":[{token, kind, target_cell, sources:[{cell, offset,
cells}], old_cells:[..], jar ids…}]}` — pure model + codec + tests in `wiaj-core`), written
atomically **before** the records are switched and removed after completion. In `on_load`, every
persisted op whose target snapshot is missing/incomplete is re-run (compose again from the old
snapshots, then the normal completion: relocation of persisted sessions, forgetting old cells).
Selftest `pending_op_recovery`: persist a fake op for test cells, call the recovery routine,
verify the composed snapshot and that the op file is empty afterwards.

### G. Selftest additions
`transfer_geometry` (spot checks through the plugin path), `portal_spatial_index` (consistency
after repo mutations on a scratch repository), `carrier_index_roundtrip`, `anchor_fallback`
(placed jar → top-centre; unknown → fallback), `pending_op_recovery`, `walkthrough_idle`
(0 host calls beyond the shared player cache when no player is near a portal or inside a jar).

## Acceptance
1. `scripts/dev.sh test` green; `cargo build --release` zero warnings; smoke with `jar selftest`
   green twice.
2. `docs/TESTING.md` "Plan 07" manual script: walk into the portal face (enter) and into the inner
   door wall (exit), sprint/jump through, 5-tick cooldown (no ping-pong); friend carries your jar:
   walking into the wall ejects you at the carrier; jar in a chest / dropped on the ground →
   `/jar admin exit` brings you to it; `/tp` into a jar's interior coordinates from outside
   (redirected to the jar, message), `/tp` out from inside (cancelled, message), jar→jar teleport
   (message), ender pearl inside a jar; die inside a jar → respawn inside; bed inside sets the
   respawn point; `isolation.*` toggles after `/jar reload`; `interior.mob-spawning=false` → no
   natural spawns in a newly created jar; kill the server during a combination and restart →
   combined interior complete.
3. Report: per requirement done/deviation; which events were used for D1/D2 and whether cancel
   works for cross-world teleports (quote host source); the per-tick host-call count of the
   walk-through phase for (a) nobody near a portal, (b) one occupant; skill gaps.
