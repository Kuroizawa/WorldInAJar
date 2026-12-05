# Changelog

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

### Planned

- Distant Horizons: integration with a DH support plugin (the `[distant-horizons]` config section
  is accepted and ignored until then).
