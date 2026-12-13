# Changelog

## 1.4.0

Requires the same server as 1.3.0 (Pumpkin 0.3.0, Minecraft 26.4). Replace the wasm; existing
`config.toml` files load unchanged and get the new keys with their defaults. Once a jar has been
turned (see *Jars turn to face you*), `jars.json` is written as version 2, which 1.3.0 refuses to
load: keep a copy if you may go back.

### Fixed

- **Previews are never black any more.** A client lights a whole block display from the light at
  one point (the display's position: the jar block for the miniature, the cell centre for the
  outside view). A block placed on that point, or a dark spot there, turned the whole preview
  black. Every preview block now carries its own light (the brightness override of the display):
  the miniature gets the light its real block has inside the jar (computed from the jar's
  contents: the open room has sky light, a torch inside glows), the outside view gets the real
  light of the outside world (also kept in the outside cache, so a view drawn while the outside is
  not loaded is lit the same way). New `[preview.lighting]`: `mode = "real"` (default), `"fixed"`
  (one level) or `"client"` (the old behaviour); `min-block-light = 4` keeps dark places readable.
  Scenario `preview_lighting`.
- **No gaps in the miniature.** Every miniature cube was shrunk on each side (as in the Paper
  plugin), which drew thin dark lines between the cubes. The grid is now shrunk as a whole:
  neighbouring cubes share their faces, the small inset stays only at the glass.
- **Nobody arrives inside a block.** Entering a jar whose entry spot was built over, leaving
  through a door with a block at head height in front, coming back after a relog, a respawn, the
  end of watching: the arrival point is checked against the blocks' collision shapes (slabs,
  fences, carpets, snow layers count by their shape), and when the body does not fit, or would
  stand in lava, fire, a cactus or the like, or in the air, the nearest free spot is used
  (searched outwards from the intended point, inside the same jar only). A jar with no free spot
  at all refuses the entry with `There is no free place to stand in this jar.` (an admin entry
  still goes in); a door with no free spot in front counts as clogged. Mobs and items going
  through a portal get the same check with their own size. No block is ever changed. Scenario
  `safe_arrival`.
- **A recalled jar no longer leaves a copy on the ground.** Recalling (`/jar back`) a jar that a
  player had thrown removed the item on the ground only when it had come to rest within 4 blocks
  of where it was thrown; one that rolled further, or fell from a ledge, stayed there as a dead
  copy (it could not be used and vanished when picked up). The plugin now finds the thrown jar's
  item entity right after the throw and removes that entity on recall, wherever it went. Scenario
  `recall_dropped`.

### Added

- **Jars turn to face you.** A jar remembers which of its sides faced the player who broke it;
  placing it again turns it by quarter turns so that this side faces the placing player (a new
  jar still gets its portal on the side facing you). Everything that relates the outside to the
  interior turns with it: the glass footprint of a combined jar (a 3x1x1 jar can become 1x1x3,
  and "not enough space" is judged by the turned shape), the portal, the miniature, the outside
  seen from inside, the mirrors, and players, items, mobs and hoppers going through the portal
  (their direction of travel and facing turn too). The interior itself never moves. Attaching a
  jar to a turned jar gives it the same turn; a detached part keeps it and remembers the side
  that faced the detaching player. `/jar list` shows the portal side as seen outside, the turn
  (`rotation=0..3`) and the remembered side (`front=`, interior frame). `jar.rotate-on-place`
  (`true`, live) switches the turning off (the Java behavior). The sky inside a turned jar is not
  turned. Scenarios `jar_rotation`, `jar_rotation_shape`, `jar_rotation_off`,
  `jar_rotation_occupied`.
- **The outside sun and weather inside a jar.** A player inside a jar sees the time of day and the
  weather of the world the jar stands in (per player; the interior world keeps its own clock and
  stays clear). Everything is restored on every way out of a jar. `[interior.environment]
  sync-time` and `sync-weather` (both `true`). Scenario `environment_sync`.
- **Mirrors show more of a player:** crouching, swimming and crawling, elytra flight and sleeping
  (the pose), burning, invisibility, a swinging arm, a newly held item at once. A player in
  spectator mode is never mirrored. Scenarios `mirrors_players`, `mirrors_names`.
- **Teleport allowed worlds** (`isolation.teleport-allowed-worlds`, default
  `["pumpkinskins_limbo"]`): some plugins park a player in a world of their own for a moment (for
  example to refresh a skin). A player inside a jar may now be moved to a listed world and back
  without being refused or thrown out: the stay counts as a trip, the player remains an occupant,
  may only come back into the same jar, and is brought back after 10 seconds. Moves to other
  places from there are refused as usual. Scenario `teleport_allowed`.

- **Block states drawn whole in both previews.** A double chest is one chest, a door, a bed, a
  tall plant and an extended piston are whole: a half hidden by occlusion inside a jar is drawn
  when its partner is visible, a half whose partner is cut (block cap, radius, world height) is
  drawn as its single form (a single chest, a retracted piston). States are derived from the
  block's properties, no block list. A door opened by hand, a chest placed beside another, an
  edited sign: the previews follow within a second (the clicked block is looked at again two
  ticks later; Pumpkin has no event for these). `[preview.blocks] keep-pairs` (`true`).
  Scenarios `preview_states`, `preview_states_cap`, `preview_states_interior`,
  `preview_states_live`.
- **Water and lava are visible in the previews.** A client draws fluids only from its own chunks,
  so a display of water showed nothing. The previews now draw the visible faces of every fluid
  body as flat translucent surfaces at the vanilla height, in the fluid's colour, with side faces
  shaded like the client's; lava glows. `[preview.fluids] mode = "quads"` (default), `"blocks"`
  (a stand-in block per surface block, squashed to the fluid height) or `"off"`; colours and
  stand-in blocks are configurable. Blocks whose model draws nothing are no longer sent at all.
  Scenarios `preview_fluids`, `preview_fluids_blocks`, `preview_fluids_off`.
- **Contents of blocks in the previews:** sign text (standing, wall and hanging signs, both
  sides, dyed and glowing colours), banner patterns, player head skins, decorated pot sherds,
  campfire items and the book on a lectern, placed where the vanilla client draws them. The
  miniature reads them from the jar's snapshot, the outside view in a short read cycle (and keeps
  them in the outside cache, now `WJO3`; older cache files still load). Sign text in the miniature
  goes only to players within `preview.content.text-range` (8) blocks of the jar. Each kind has its
  switch under `[preview.content]`; `max-entities` (128, nearest first) and `max-text-bytes` bound
  the cost. Scenarios `preview_signs`, `preview_signs_cold`, `preview_signs_off`,
  `preview_items`, `preview_items_off`, `preview_content_cap`. See *What the previews can and
  cannot show* in the README (stated limits, privacy rules).

### Changed

- **No text over mirrors** by default: the player's name over a player mirror, a mob's name over
  its mirror and the "Mannequin" label under them are gone (`preview.markers.names = true` brings
  the names back; the label stays hidden). An invisible player's mirror never shows a name.
- `tools/preview-audit/`: the scripts that regenerate the item id table and list the blocks a
  display cannot draw, for the next Minecraft version.

## 1.3.0

Requires **Pumpkin 0.3.0 (Minecraft 26.4)** and its plugin API v0.2 (the plugin is built for
`wasm32-wasip3`). The worlds of a 1.2.0 server must be converted once (README, *Upgrading from
1.2.0*); the plugin's own data loads unchanged.

### Changed

- **Plugin API v0.2.** The plugin compiles against the v0.2 API of Pumpkin 0.3.0, and every
  workaround of the old API was checked against it: where v0.2 has a native call it replaced the
  workaround, the rest are kept with the reason (`docs/port/UPSTREAM.md`).
- **Every item goes through a portal**, as in the Paper plugin: summoned items, dispenser output
  and stacks from any source, not only those the plugin or a player dropped (the item entity's
  stack is read natively). A thrown jar is found by its stack when recalled.
- **Stacks are dropped natively** (`world.drop-item`) instead of through a temporary barrel.
- **Jar items on the ground** get the occupant lore refresh too (before: only when picked up).
- **Giving a jar** (`/jar create`, `/jar give`) uses the server's own give: no slot scan.
- **Cursor insertion:** a click on a carried jar with a stack on the cursor sends the stack inside,
  as in the Paper plugin; the 1.2.0 number-key / F gesture still works.
- **Clicks** use the face and hand the client sent (no ray trace by the plugin); off-hand clicks
  repeat the main-hand decision.
- **Explosions and pistons** never break the glass (the jar's blocks are taken out of the
  explosion's block list; a piston is stopped only when it would move a jar block of its own
  world). 1.2.0 let the glass break and repaired it a tick later.
- **Block breaks** are judged in their own world (a break without a player in another world no
  longer counts).
- **A recall closes the `/jar back` menu** natively.
- **Work queued for an unloaded chunk** (block writes, container cleanup, dropped stacks) loads the
  chunk for a moment with a force ticket instead of waiting for a player; mobs and entity
  removals still wait for a player (Pumpkin loads saved entities only for players).
- Chunk-loaded checks, the build height, the stack size limit and entity lookups by id, uuid or
  box come from the server.

## 1.2.0

### Changed

- **The room inside a jar is the whole cell: `S x S x S`, not `(S - 2)^3`.** The one-block barrier
  shell no longer takes a layer of the room on every side: it lies just *outside* the cell, one
  block below the floor, one above the ceiling and one beyond each wall (like a CSS margin instead
  of padding). With the default `jar.scale = 8` the room is 8 x 8 x 8 instead of 6 x 6 x 6; a
  combined jar's room is the whole union of its cells. Only the faces of the jar that face the
  outside have a shell; the joints between the jars of a combined jar stay open as before.
  The glass seen from inside, the miniature seen from outside, the portal and exit walls, hoppers
  on the door wall and the walk-through arrival all follow the new plane. Players still arrive
  1.5 blocks in front of the door wall.
- Settings that keep the shell safe: `interior.cell-gap` is at least 2 and `interior.base-y` at
  least one above the lowest world layer (a lower value is raised with a warning on a fresh
  layout); a jar can be 1 block shorter than the build height allows so that its ceiling shell
  fits. A server that already stores jars keeps its layout, and a jar whose room reaches the top
  (or bottom) of the world keeps its old outermost layer as shell there.

### Migration (existing servers)

Jars made with 1.1.x keep every block and every entity at the same coordinates. Nothing has to be
done by hand and nothing is lost:

- The snapshot files (`cells/<n>.wjs`) are rewritten in a new format (`WJS2`) the first time a jar
  is read. Their old barrier layer (local layer `0` and `S - 1` of the faces that faced the
  outside) is dropped; every other block, barriers you placed inside the room included, is kept.
  Combining and detaching jars therefore no longer lose the blocks that stood on the old wall
  layer.
- A jar's interior is converted the next time somebody comes near it (the player is frozen for a
  moment, as for any chunk the plugin prepares): the new shell is written outside the room and the
  old barrier layers are turned into air, without block updates. Nothing else in the live world is
  touched. Jars nobody visits stay as they are until they are visited. The old
  `cells/<n>.wjm` files are replaced by `cells/<n>.wjm2`, and `cells/margin_from` records which
  jars are older than this version. Do not downgrade after the first start of 1.2.0.
- **What you will notice.** The old floor layer (one barrier layer, the floor the builds stand
  on) becomes an empty layer: **everything built on the old floor now hangs one block above the
  new floor**, and so do players, mobs and items standing on it (they drop one block, no damage).
  The same layer is air along the old walls and ceiling: a window you built into the wall now
  stands one block inside the room, and the room is 2 blocks wider on every axis. Hoppers on the
  old door-wall layer no longer touch the portal: move them one block towards it. Beds and
  respawn points keep their coordinates. Blocks that need a support (torches, buttons, ladders)
  cannot have been attached to the barrier walls, so none of them is affected.

## 1.1.1

### Fixed

- **A refused placement no longer makes the jar look lost.** When a jar could not be placed (not
  enough room for the assembly, jar still being changed, storage unavailable, invalid item), the
  server kept the item but the client had already taken it off its own stack, so it stayed
  invisible until the slot was touched or the player relogged. Both hands are now sent again after
  every refused placement. Scenario `place_refused`.

- **`/jar exit` inside a carried jar** now watches the outside through the carrier (the same
  follow mode as a right-click on the exit wall) instead of only answering that the door is
  clogged. Without an online carrier the clogged answer stays. `/jar admin exit` is unchanged: it
  is the forced way out. Scenario `spectate_follow` round 3.

- **The miniature inside a jar came back for nobody while somebody was inside any jar.** The
  exterior and the interior view shared one "seen since" table and each pass erased the other's
  entries: a player outside who was not already looking at a miniature (after the jar was broken
  and placed again, after walking away and back, after joining) was never shown one. Each view
  has its own table now. Scenario `preview_replace_occupied`.

- **Growing or shrinking a jar could drop the player inside into the void.** The occupant is
  moved into a freshly written cell whose chunks reach their client only then; block changes that
  arrive before the chunk are dropped by the client, so it could stand in a cell without a floor
  and fall as soon as it was released (after three ticks). Occupants moved by a combine or a
  detach are now frozen at once, sent every block of the cell around them again once the chunks
  have arrived, and only then released. The same re-send runs after every arrival that needed a
  freeze. As a second line of defence, an occupant found below the floor of their own jar is put
  back inside (their last position, or the jar's entrance if it happens twice within 10 seconds)
  instead of losing their place. Scenario `combine_occupied`.

- **The glass seen from inside a jar is now exactly the inner faces of the barrier shell.** Walls
  were scaled glass panes standing in the middle of the barrier block and reaching past the
  corners, where they crossed each other; the floor glass stood 0.08 above the floor. Each wall,
  the floor and the ceiling is now one flat glass face covering only the inner faces of the
  barrier blocks (1 to S - 1), so the faces meet at their edges and nothing overlaps in a corner.
  Every jar of a combined jar keeps its own glass per wall (nothing is stretched over several
  jars); the joints of L-shaped jars are covered. The portal is a
  flat face on the door wall.

- **The jar no longer looks raised when looking out.** Outside blocks were drawn one interior
  block lower than the floor the occupant stands on (and lower than the feet of the outside
  players' markers): an eighth of a block at scale 8. The outside world is drawn one block
  higher, so the ground next to the jar is level with the jar's floor.

### Changed

- **New jars are 8 blocks wide inside instead of 32** (`jar.scale` default `8`, a 6 x 6 x 6 room
  per glass block; minimum lowered from 16 to 8). Existing jars and existing `config.toml` files
  keep their value: set `scale = 8` under `[jar]` to get the new default on an existing server.

- **Walking into a portal no longer moves players by default.** New key `transfer.players`
  (default `false`, live with `/jar reload`): only a right-click on the portal enters or leaves a
  jar. Set it to `true` for the old touch behaviour. Mobs and items are not affected.
- **Nobody is thrown out of a carried jar by touch.** With `transfer.players = true`, walking
  into the portal of a jar that someone carries starts watching the outside through the carrier
  (the follow mode of the right-click); without an online carrier nothing happens. The Paper
  plugin put the occupant next to the carrier here.

### Verified

- The real `DistantHorizonsSupportPumpkin` plugin (fork build with the plugin API pinned to the
  server's WIT) loads next to this plugin and accepts the policy: scenario `dh_real` passes instead
  of being skipped.

## 1.1.0

Two optional, soft integrations and the containment-loop fixes. Neither integration is a declared
dependency: with the other plugin missing, too old or disabled, the plugin behaves exactly as 1.0.0
(one info line per state change, one cheap probe every 10 s, nothing per tick).

### New

- **PumpkinVoice** (Simple Voice Chat server): voice crosses the glass. Occupants are heard by the
  carrier of a jar (or by players near a placed one) quiet and muffled; the carrier is heard inside
  from the ceiling. Nested jars chain hop by hop (muffle and quieting compound, loops are cut, max
  depth 8); spectators speak and hear from their body; ender chest / dropped / container / unknown
  holders relay nothing; sibling jars never cross-talk; each listener hears a speaker once. Needs a
  PumpkinVoice with the addon API ([hmdnnrmn/PumpkinVoice#6](https://github.com/hmdnnrmn/PumpkinVoice/pull/6));
  releases without it are detected and ignored. Config: `[voice]`.
- **Distant Horizons**: asks the `DistantHorizonsSupportPumpkin` plugin to cap the interior world's
  render distance (default 0 = no LODs), renewed every 20 s, set again after a restart of the
  support plugin, cleared on unload ([filiphsps/pumpkin-plugins#224](https://github.com/filiphsps/pumpkin-plugins/pull/224);
  add `WorldInAJar` to the support plugin's `api.allowed`). Config: `[distant-horizons]`
  (it was accepted and ignored in 1.0.0).
- `jar selftest voice` / `jar selftest dh` print the state, the held and the computed table and
  (voice) what PumpkinVoice reports for it.

### Fixed

- **Containment loops**: the "does this jar contain that one" check follows the carrier's *body*
  (an inspecting spectator is outside), a jar carried by someone standing in it (a ring, even of one)
  is recognised, and every exit path (right-click, walking through, `/jar exit`, `/jar admin exit`,
  eviction, session-restore fallbacks) leaves a ring the way a jar without a carrier is left (the
  jar's last outside anchor, or the world spawn) instead of putting the player back into the jar.
  Previews and anchors of a placed ring jar are bounded: it shows the sealed room, never itself.
- **Duplicate preview spawns at a world change** (`spectate_inspect` failed one run in five with "block
  display … was spawned twice"): the world-change event is handled up to a tick *after* the client got its
  dimension packet, so entities sent in between survived on the client while the plugin forgot them
  and spawned the same ids again. The layer now removes what it had already sent when it forgets a viewer
  at a world change (`Layer::forget_for_transition`); the scenario asserts after every transition that no
  display was spawned twice.
- **10–16 ms materialization tick**: the debounced save of the materialization maps still called `fsync` on
  the game thread; it is atomic but unsynced now (forced flushes still fsync). Worst `materialize` tick:
  0.45 ms. The ~5–10 ms `mirrors` ticks with two walking players are the host's `teleport` (319 µs average,
  6 ms worst; a trivial host call costs 1 µs); a moving mirror costs 7 counted host calls per tick.
  Numbers: `docs/PERFORMANCE.md`.

### Tests

- 530 unit tests of the pure crate; 4 new selftest checks; 9 new bot scenarios, two of them with
  the forked PumpkinVoice really loaded, one against a fixture of the DH support plugin.

## 1.0.0

First release of the Pumpkin MC port of World in a Jar (the Paper plugin 1.2.1 is the reference).
Requires a Pumpkin build from commit `baf84cb` or newer (current master / nightly).

### Features (everything of the Paper plugin, see `docs/port/PARITY.md` for the differences)

- Craftable, persistent, enterable jars; interior world with a barrier shell per jar; enter and
  leave by right-click or by walking through the portal; items, mobs and players cross portals.
- Place, pick up (the whole jar), combine jars, detach a part, portal sides.
- Live miniature of the interior inside the glass, live view of the outside world from inside,
  mannequin/mob mirrors, occlusion culling, a persisted cache of the outside world.
- Carried jars: spectate the carrier from inside, inspect a jar from the inventory, send items
  into a carried jar, `/jar back` recall menu with last-holder tracking.
- Teleport and respawn isolation, per-jar bed respawn, commands, tab completion, permissions.

### New in this release

- **World identity**: jars, sessions, caches and queues store a world *key*
  (`world|minecraft:the_nether`) because the overworld, nether and end share one folder name;
  jars work in all three dimensions. Data written before 1.0 (bare `world`) is read as the
  overworld and rewritten in the new form by the next save.
- **GourdPerms** soft integration verified with a real GourdPerms build and a non-op player.
- Legacy 4-int `jar_parts` item data decoding (Java `JarItems.assembly` order).
- A player whose jar no longer exists when they rejoin is moved to the jar's last anchor (or the
  world spawn) with a message; a session restore that gives up does the same instead of leaving
  the player at interior coordinates in the main world.
- Corrupt data files are quarantined (`*.corrupt-<time>`), never overwritten; failed writes keep
  the old file and are retried; covered by a selftest matrix.
- The interior scanner backs off while nothing changes (about 0.15 ms per tick instead of 0.45 ms
  with one occupied jar), mirrors are created one per tick, debounced snapshot and cache saves
  no longer fsync on the game thread. Numbers: `docs/PERFORMANCE.md`.
- `scripts/bot-test.sh` fails loudly on build errors, always rebuilds changed sources and can load
  extra plugins (`# plugins:`); `scripts/dev.sh release` builds `release/world_in_a_jar-<v>.wasm`.

