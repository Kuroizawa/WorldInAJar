# Pumpkin workarounds for "DROPPED" features (items, cursor, cross-world mobs, mannequin skins, Distant Horizons, spawn control)

Target: Pumpkin `0.2.2+26.3-26.60`, Java protocol 777, plugin API WIT v0.1. Date: 2026-12-05.

Labels:
- **[RUN]**: executed on a private copy of `run/pumpkin` (Java port 25588, Bedrock/NetherNet disabled, no WIAJ plugin). The probe plugin `WiajProbe` was driven through console stdin. Raw output is quoted.
- **[SRC]**: read from the pinned source in `.reference/pumpkin`.
- **UNVERIFIED**: needs a real client or a real player. There was none.

## Summary

| # | Feature | Verdict | Recommended mechanism |
|---|---|---|---|
| 1 | Create an item entity holding an arbitrary `ItemStack` at a position | **WORKS** [RUN] | **Death drop.** Spawn a bat, `set_equipment(MainHand, stack)`, run `data merge entity <bat> {drop_chances:{mainhand:2.0f}}`, then `living.damage(1e6, GenericKill)`. The stack object itself is dropped; nothing is serialized, so fidelity is 100%. It works in unloaded chunks and in custom worlds. Afterwards fix the position and velocity through `bat.get_nearby_entities(1,1,1)` → item `teleport` + `set_velocity`. Fallback: serialize the stack through a temporary barrel (`get_block_entity_nbt`), then summon it from SNBT. |
| 2 | Read the `ItemStack` of an existing item entity | **WORKS WITH LIMITS** [RUN] | **Mob pickup.** A plugin-spawned bat (or zombie) with `CanPickUpLoot:1b` and AI on picks up the whole stack into its main hand. Read it with `get_equipment(MainHand)`; it is a full handle. This needs a ticking chunk, the global `mobGriefing` rule and `PickupDelay:0s`. The alternative is a hopper plus the container API. For "is this item jar X?", use one `execute if data entity <uuid> Item{…}` predicate. **No path copies entity NBT into the plugin:** `data modify … from entity/block` is broken at this tag. |
| 3 | Take the item on the player's cursor | **IMPOSSIBLE** (cursor write) / **WORKS** (alternative gesture, source + design) | The host applies only `cancelled` from `InventoryClickEvent`. No API, packet or command writes the cursor. Use **hover the jar + number key 1–9, or F** (`ClickType::NumberKey`, `hotbar_button` = 0–8, or 40 for off-hand). Cancel the click, take the stack from that inventory slot with `get_inventory_item`/`set_inventory_item`, and insert it into the jar. No dupe is possible. |
| 4 | Move a non-player living entity to another world | **WORKS WITH LIMITS** [RUN] | Remove and re-create it: `target_world.spawn_entity(type, pos)`. Then copy everything the API can read: name, health/max health, absorption, all 8 equipment slots (full stacks), age, `MobData` (sheep color/sheared, wolf and cat tame/owner/sitting/collar, villager profession/level/xp, fox, creeper, slime, …), rotation, flags and custom data. Lost: villager trades, villager biome type, wolf/cat variants, effects, brain, UUID. A finite enum can be recovered by predicate probing, then applied with `data merge`. `tp` through `execute at` does **not** change worlds. |
| 5 | Skinned player-shaped NPC (mannequin) | **WORKS WITH LIMITS** (UNVERIFIED on client) | Pumpkin has no Mannequin class, so the `profile` NBT is ignored [RUN]. Send your own `CSetEntityMetadata` for the real mannequin's id, at index 17 with serializer 41 and the profile bytes, plus index 16 = `0x7F`. Re-send it to new viewers. A player head with a `Profile` component built through `set_component` works on the server [RUN] and can be worn by a mannequin or an armor stand. |
| 6 | Distant Horizons LOD cap in the interior world | **WORKS WITH LIMITS** (source + compiled, UNVERIFIED on client) | Act as DH Support yourself on channel `distant_horizons:msg`, protocol 15. Reply to type 3 (LevelInitRequest) with type 2 (LevelInit), using a **distinct `levelKey` for the interior world**. Reply to the client's type 4 (RemotePlayerConfig) with the capped type 4. `player-custom-payload-event` fires for play-phase payloads and `send_custom_payload` works [SRC]. |
| 7 | Control natural mob spawns per world | Event: **IMPOSSIBLE** [SRC]. Alternative: **WORKS** [SRC] | Natural spawns use `spawn_entity_non_save`, which fires **no** event. Instead, generate the interior world with biome `PluginBiome::TheVoid`: every spawn list is empty and there is no precipitation. `EntitySpawnEvent` fires only for API/summon/drop spawns [RUN]. |
| 8 | Other findings | — | `execute if data` works as a boolean NBT oracle. `data merge` works. `summon … {UUID:[I;…]}` is honoured. Entity custom data is the NBT key `data`. `ItemSpawnEvent` fires for death drops [RUN]. There is no chunk-load notification at all, and entities loaded from disk come in silently [SRC]. |

Corrections to `PARITY.md` that follow from this report:
- D7 is mostly lifted. Items can be dropped (§1) and read when the chunk is ticking (§2). The cursor still cannot be written (§3).
- The "Mob spawning toggle ADAPTED via entity-spawn event" row is wrong: the event never fires for natural spawns (§7). Use the void biome.
- "Distant Horizons DROPPED" can become ADAPTED (§6).

---

## 0. Cross-cutting facts discovered (read first)

1. **`/data modify … from entity|block …` is broken at this tag** [RUN + SRC]. In `command/commands/data.rs:938-960` the loop over source kinds calls `mod_node.then(literal("from")…)` three times. `.then()` *replaces* a child with the same name (the comment at `:857-859` says so), so only `from storage` survives. `string entity|block` has the same problem.
   ```
   > data modify entity 00000001-0000-0002-0000-000300000005 data.a set from entity 00000001-0000-0002-0000-000300000005 Pos
   Incorrect argument for command
   ... set from entity 00000001-0000-0002-0000-000300000005 Pos<--[HERE]
   > data modify entity 00000001-0000-0002-0000-000300000005 data.a set from block 0 0 0 Items
   Incorrect argument for command
   > data modify entity 00000001-0000-0002-0000-000300000005 data.b set from storage wiaj:t x
   Modified entity data of Armor Stand
   ```
   Consequence: entity NBT cannot be copied anywhere the plugin can read it.
   - Entity custom data is stored under the top-level NBT key `data` (`entity/mod.rs:5971-5977`, `:6079-6087`), so in principle `data modify entity <marker> data.ns.k set from entity <x> …` followed by `marker.get_custom_data("ns","k")` would read any entity's NBT.
   - That path would work the day this registration bug is fixed. Re-test on newer tags.
2. `/execute` has **no `store`** subcommand [SRC `execute.rs:1132-1680`; RUN: `execute store …` gives "Incorrect argument"]. It does have `if/unless data entity|block|storage <path>`, `if loaded`, `summon`, `at`, `positioned` and `as`.
3. `/item` only supports `replace block|entity <target> <slot> with <item> [count]`. There is no `from` and no `contents` slot. For entities it only maps player slots and mob equipment slots (`item.rs`).
4. `data merge entity <uuid> {…}` and `data get` work [RUN]. A merge re-reads the whole entity NBT (`EntityDataAccessor::set_data` → `read_nbt_non_mut`).
5. `summon <type> x y z {…}` honours `UUID:[I;a,b,c,d]` (`type.rs:373`). It reads all NBT, then forces the command position (`summon.rs:68-75`). Integer coordinates are centred (`10` → `10.5`); pass decimals.
6. Text components inside item SNBT: compound lore or name entries are **dropped or make the whole item air** [RUN]:
   ```
   summon … {"minecraft:lore":["line1",{"text":"line2","color":"red"}]} → lore: ["line1"]
   summon … {"minecraft:custom_name":{text:"Named",color:"gold"},"minecraft:lore":[{text:"a"},…]} → Item: {count: 1, id: "minecraft:air"}
   ```
   Pumpkin's own writer emits names and lore as plain strings (styling flattened, as the skill already notes for persistence), so NBT produced by Pumpkin round-trips.
7. Console output of plugin-issued commands goes to the server log ("Summoned new Item", "Modified entity data of …"). Expect one log line per helper command.

---

## 1. Create an item entity with an arbitrary `ItemStack`

### 1a. Death drop (recommended) [RUN]

Mechanism [SRC]: `LivingEntity::on_death` → `drop_loot` (bat: no loot table) → `drop_equipment` (`living.rs:2620-2678`).
- A slot whose drop chance is above 1.0 is a guaranteed, undamaged drop.
- `world.drop_stack(block_pos, item)` (`world/mod.rs:6052-6084`) spawns an `ItemEntity` that **owns the same `ItemStack`**: nothing is serialized.
- Conditions: `should_drop_loot` = not a baby and game rule `doMobLoot`/`mob_drops` (global) is true (`living.rs:267-276`). No XP, because the killer is not a player.

Probe code (excerpt, `drop2`):
```rust
let mob = world.spawn_entity(EntityType::Bat, pos);              // any world, loaded or not
mob.set_invisible(true); mob.set_silent(true);
let u = uuid_str(mob.get_uuid());
let l = mob.as_living()?;
l.set_equipment(EquipmentSlot::MainHand, Some(stack));          // consumes the stack
server.execute_command(&format!("data merge entity {u} {{drop_chances:{{mainhand:2.0f}},NoAI:1b}}"), CommandSender::Console);
l.damage(1.0e6, DamageType::GenericKill);                        // synchronous death + drop
for e in mob.get_nearby_entities(1.0, 1.0, 1.0) {                // the dropped item, as a handle
    if matches!(e.get_type(), EntityType::Item) {
        e.teleport(pos, e.get_world());                          // exact position (same world)
        e.set_velocity((0.0, 0.0, 0.0));                         // or the Java inward velocity
    }
}
mob.remove();
```

Raw output: default world and custom world, both in **unloaded** chunks (no player online):
```
PROBE EVENT EntitySpawn id=1 type=10 pos=(50.25, 90.0, 50.75) world=world
PROBE EVENT ItemSpawn id=2 item=diamond_sword pos=(50.33748007894347, 90.42862287573062, 50.5818385918095)
PROBE EVENT EntitySpawn id=2 type=72 pos=(50.33748007894347, 90.42862287573062, 50.5818385918095) world=world
PROBE drop2 nearby after death: ["EntityType::Item"]
PROBE drop2 item 45a21ba7-5d2a-4dd4-a819-a9d1e198d7b7 now at (50.25, 90.0, 50.75) in world after 12.063053ms
Item has the following entity data: [0d, 0d, 0d]                 (Motion)
PROBE EVENT EntitySpawn id=3 type=10 pos=(60.25, 90.0, 60.75) world=probe_w
PROBE drop2 item c0c592eb-6cd3-48a4-b6f9-cdae9fc14448 now at (60.25, 90.0, 60.75) in probe_w after 2.79942ms
```

Fidelity. The source stack had nested custom data (string with quotes and `ü`, int array, list of compounds, long, double), name, 2-line lore (the second line red and bold), Sharpness 3, `max_stack_size=1` and a glint override. The dropped item:
```
Item: {components: {minecraft:custom_data: {wiajprobe: {jar: {blob: [{x: -9000000000L}, {y: 0.1d}], id: "jar-\"quoted\"-ü",
 parts: [I; 1, -2, 3]}}}, minecraft:custom_name: "Jar of Tests", minecraft:enchantment_glint_override: 1b,
 minecraft:enchantments: {minecraft:sharpness: 3}, minecraft:lore: ["plain line", "styled line"], minecraft:max_stack_size: 1},
 count: 1, id: "minecraft:diamond_sword"}
```
- Lore prints plain because `data get` goes through the NBT writer.
- The in-memory stack is the original object, so lore styling survives until the next save. That is the same as any item on Pumpkin.

Limits and costs:
- **Side effects.** It fires `EntitySpawnEvent` (bat), `EntityDamage*`, `EntityDeathEvent`, `ItemSpawnEvent` and `EntitySpawnEvent` (item) into every plugin. Nearby clients get death status packets for an invisible bat. Two console log lines are written (data merge).
- **Mob choice.** Do not use mobs with loot tables: a zombie also dropped `rotten_flesh` [RUN]. Use a bat.
- **`/kill <uuid>`** also works, but it prints "Killed Zombie".
- **Game rule.** It needs `doMobLoot` = true (global). Check it once, and otherwise fall back to 1b.
- **Timing.** About 1-12 ms per drop, measured end to end including four host round trips and one command.
- **Unloaded chunks.** The item is created live. At shutdown or save, entities in chunks that never went live are merged into the chunk's saved entity data (`world/mod.rs:657-700`, `merge_entity_records`) [SRC], so it should persist. A restart test could not confirm this: entities saved on disk only go live when a *player* watches the chunk (`world/mod.rs:4583-4620`). For drops into a jar whose chunks are unloaded, keep using the D12 deferred queue if you want certainty.

### 1b. Serialize through a temporary barrel, then summon from SNBT [RUN]

Use this when `doMobLoot` is off, or when exact `Age`/`PickupDelay`/`Motion`/`UUID` must be set in one step.
1. In **any loaded chunk** (any world), swap a block to `minecraft:barrel` with `BlockFlags::empty()`. No client packet and no neighbour updates are sent.
2. Run `container.set_stack(0, stack)`, then `world.get_block_entity_nbt(pos)`. It returns network NBT: tag id + unnamed compound (`world.rs:997-1014`).
3. Parse it in the guest (about 60 lines, see `parse_network_nbt` in the probe), take `Items[0]` and drop `Slot`.
4. Print it as SNBT with all keys quoted.
5. Clear the container, restore the old state and old block-entity NBT.
6. Run `summon minecraft:item x y z {Item:<snbt>,PickupDelay:40s,UUID:[I;…]}`. For custom worlds, prefix it with `execute at <anchor-uuid> run`.
```
PROBE cont: chunk loaded=true
PROBE cont: swap+read took 388.5µs, restored state=0 (was 0)
PROBE cont barrel nbt = {"x":200,"z":200,"id":"minecraft:barrel","y":100,"Items":[{"components":{"minecraft:max_stack_size":1,
 "minecraft:custom_name":"Jar of Tests","minecraft:enchantments":{"minecraft:sharpness":3},"minecraft:enchantment_glint_override":1b,
 "minecraft:lore":["plain line","styled line"],"minecraft:custom_data":{"wiajprobe":{"jar":{"blob":[{"x":-9000000000L},{"y":0.1d}],
 "id":"jar-\"quoted\"-ü","parts":[I;1,-2,3]}}}},"count":1,"Slot":0b,"id":"minecraft:diamond_sword"}]}
Summoned new Item
Item has the following entity data: {components: {minecraft:custom_data: {…same…}, minecraft:custom_name: "Jar of Tests", …}, count: 1, id: "minecraft:diamond_sword"}
```
Limits:
- It needs a loaded chunk somewhere. In the experiment the chunk was loaded with the `/test run` lease from `pumpkin-chunk-loading.md`; in production use the chunk of an online player, for example y = `min_y` under the player.
- Text styling is flattened.
- The SNBT parser limits from §0.6 apply.
- The swap must stay inside one guest call: never across ticks.

### 1c. Rejected candidates
- `world.spawn_entity(EntityType::Item)` + `data merge entity <uuid> {Item:…}`: the merge works. But `ItemEntity::read_custom_nbt` (`entity/item.rs:856-868`) never calls `init_data_tracker`, so **clients keep the old (air) item** [SRC]. Avoid it.
- `data modify entity <item> Item set from entity <stand> equipment.mainhand`: broken (§0.1) [RUN].
- `/item replace … from`: does not exist.
- `/loot`, `/give` overflow, droppers, and breaking a container (armor stands do not drop equipment: `armor_stand.rs:228` TODO): all strictly worse.

---

## 2. Read the `ItemStack` of an existing item entity

There is **no host function that returns entity NBT** [SRC: no `write_nbt` in `pumpkin-wasm-host-v0_1/src`]. The NBT command bridges are broken (§0.1, §0.2). What works:

### 2a. Mob pickup (recommended for generic items) [RUN]

`living.rs:1732-1734` calls `pick_up_nearby_items` every living tick. It needs:
- `CanPickUpLoot`, alive, and game rule `mobGriefing` (global)
- an item with `PickupDelay == 0` inside the bounding box + `(1,0,1)`
- `wants_to_pick_up`, which is true for any item for the default `Mob` (`mob/mod.rs:1258-1287`, `:1901-1915`).

The whole stack goes to the main hand (`equipment::pick_up_item_as_equipment`). **`NoAI:1b` disables it** (first attempt, nothing picked up).
```
summon minecraft:item 193.5 121 205.5 {Item:{id:"minecraft:diamond_sword",count:1,components:{"minecraft:custom_data":{wiajprobe:{jar:{id:"via-zombie"}}},"minecraft:custom_name":"Zed"}},PickupDelay:0s,UUID:[I;1,2,3,21]}
summon minecraft:zombie 193.5 121 205.5 {UUID:[I;1,2,3,25],CanPickUpLoot:1b,Invulnerable:1b,PersistenceRequired:1b}
summon minecraft:item 195.5 121 205.5 {Item:{id:"minecraft:cobblestone",count:37},PickupDelay:0s,UUID:[I;1,2,3,22]}
summon minecraft:bat 195.5 121 205.5 {UUID:[I;1,2,3,26],CanPickUpLoot:1b,Invulnerable:1b,PersistenceRequired:1b}
(3 s later)
data get entity …15 Item  -> No entity was found          (item entity consumed)
Zombie has the following entity data: {mainhand: {components: {minecraft:custom_data: {wiajprobe: {jar: {id: "via-zombie"}}}, minecraft:custom_name: "Zed"}, count: 1, id: "minecraft:diamond_sword"}}
Bat has the following entity data: {mainhand: {components: {}, count: 37, id: "minecraft:cobblestone"}}
PROBE pickread mainhand: key=diamond_sword count=1 name={"text":"Zed"} custom_data[wiajprobe.jar]=Some("{\"id\":\"via-zombie\"}") components=["DataComponent::CustomName(6B)", "DataComponent::CustomData(39B)"]
```
Recommended protocol for an item `I` (handle from `marker.get_nearby_entities` at a portal):
1. Run `data merge entity <I> {PickupDelay:0s}`.
2. Move `I` with `I.teleport(private_spot, world)`, where the private spot is the same x/z at the top of the world, so no other item is in reach. Then `I.set_has_gravity(false)`.
3. Spawn an invisible, silent, invulnerable bat there with `CanPickUpLoot:1b`.
4. On the next tick(s): `bat.as_living().get_equipment(MainHand)` gives the full `ItemStack` handle. Remove the bat; removal does not drop.
5. If the item vanished (a player picked it up), abort. Nothing is duplicated.

For a **cross-world item move** (items through jar portals), combine 2a with 1a: the bat in the source world picks the item up, then a bat in the target world is given that stack and killed. Fidelity is 100%.

Limits:
- It needs a **ticking** chunk; the portal area normally is one.
- It needs `mobGriefing=true`.
- It takes 1+ tick of latency.
- Fire- or explosion-immune items behave normally while held.
- A mob with a full main hand may swap items: use one fresh mob per item.

### 2b. Hopper + container API [RUN]
```
setblock 202 100 200 minecraft:hopper
summon minecraft:item 202.5 101.2 200.5 {Item:{… "via-hopper" …,"minecraft:custom_name":"Hopped","minecraft:container":[]}},UUID:[I;1,2,3,20]}
(3 s later)
PROBE readc slot 0: key=diamond_sword count=1 name={"text":"Hopped"} custom_data[wiajprobe.jar]=Some("{\"id\":\"via-hopper\"}") components=["DataComponent::CustomName(9B)", "DataComponent::Container(1B)", "DataComponent::CustomData(39B)"]
data get entity …14 Item -> No entity was found
```
This is the same fidelity as 2a, but it needs a real hopper block in a ticking chunk. A server-only block swap leaves a collision mismatch for clients for at least one tick. Use it only where a hopper can live permanently, for example a service hopper in a plugin-owned area. It also fires `InventoryPickupItemEvent { block_pos, item_entity_id, item_id }`.

### 2c. Boolean NBT oracle (cheap; good for "which jar is this?") [RUN]
```rust
server.execute_command(&format!("execute if data entity {item} Item{{components:{{\"minecraft:custom_data\":{{worldinajar:{{jar_id:\"{id}\"}}}}}}}} run data modify entity {marker} data.wiaj.h1 set value 1b"), Console);
let hit = marker.get_custom_data("wiaj", "h1").is_some();
```
```
PROBE ask[0] Item{id:"minecraft:diamond_sword"} -> hit=true
PROBE ask[1] Item{components:{"minecraft:custom_data":{wiajprobe:{jar:{id:"jar-q"}}}}} -> hit=true
PROBE ask[2] Item{components:{"minecraft:custom_data":{wiajprobe:{jar:{id:"nope"}}}}} -> hit=false
PROBE ask[3] Item{count:1} -> hit=true
PROBE ask[4] Item.components."minecraft:custom_data".wiajprobe.jar.id -> hit=true
```
- Equality only. There is no `execute store`, so numbers and strings cannot be extracted, only tested against candidates.
- Cost: one command per question. It works in unloaded chunks too (UUID selectors search all worlds).
- Do not combine it with `data remove entity <marker> data`: a remove followed by a merge in the same call gave inconsistent results. Use a fresh key per question instead.

### 2d. Events [SRC + RUN]

None carries the stack of an item entity:

| Event | Fired for | Payload |
|---|---|---|
| `ItemSpawnEvent` | `world.drop_stack` paths: death drops [RUN], block loot | `entity_id, position, item_name` (registry key) |
| `EntitySpawnEvent` | every `World::spawn_entity`, incl. summon and drops [RUN] | numeric type id string, position, world |
| `EntityDropItemEvent` | chicken eggs, cat gifts, dolphins | `item_name, count` |
| `PlayerDropItemEvent` | Q key | `item_name, count` |
| `EntityPickupItemEvent` | living pickups (`living.rs:773`) | `item_name, count` |
| `InventoryPickupItemEvent` | hopper pickup (`hopper.rs:288`) | `block_pos, item_entity_id, item_id` |
| `BlockDropItemEvent` | block loot (`block/mod.rs:484`) | **`items: list<item-stack>`** (full handles), only `cancelled` applied |

`entity.get_name()` on an item entity returns `{"translate":"entity.minecraft.item"}` [RUN], which is useless.

---

## 3. Cursor item

- **Host** [SRC]: `InventoryClickEvent::from_wasm_event` sets `clicked_item: None, cursor: None // We don't change … from WASM` (`pumpkin-wasm-host-v0_1/src/events/player.rs:200-214`). The core uses only `cancelled`. A cancel calls `ScreenHandler::cancel()` → `sync_state()` (`pumpkin-inventory/src/screen_handler.rs:787-789`), which resyncs the slots and the cursor; the cursor item stays.
- **No other writer**:
  - The `inventory`/`player-inventory` WIT has no cursor function.
  - `CSetCursorItem`, `CSetContainerSlot` and `CSetPlayerInventory` are dropped by `send_packet`.
  - `/clear` touches only main inventory and equipment (`clear.rs:42-74`).
  - `/item` has no cursor slot.
  - There is no close-screen API.
  - `open_gui` while the player's own inventory is open does **not** close the `PlayerScreenHandler` (`player.rs:6639-6649`), so the cursor stays server-side in limbo. That is not usable.
- **Verdict: writing or clearing the cursor is IMPOSSIBLE.**

**Closest fully safe gesture: "hover the jar, press 1–9 or F".**
- A number key or F press sends a `Swap` click. Pumpkin reports it as `ClickType::NumberKey` with `hotbar_button = packet.button`: 0–8 for hotbar keys, **40 for the off-hand key F** (`player.rs:6734-6738`) [SRC; the button value 40 is vanilla client behaviour, UNVERIFIED here].
- Handler (blocking):
  1. Check `clicked_item` is a carried jar with a portal.
  2. `src = player.get_inventory_item(if hotbar_button == 40 { 40 } else { hotbar_button })` (player slot numbering from the skill). Skip if it is `None` or is the jar itself.
  3. Insert `src` into the jar (death-drop in the interior world, §1a, or the D12 queue).
  4. `player.set_inventory_item(slot, None)`.
  5. Set `event.cancelled = true`. The cancel resync then sends the server truth to the client.
- **No dupe.** The plugin removes exactly the stack it inserts, inside one guest call, from server-side state. The client's prediction is overwritten by the resync.
- Optionally, keep the Java gesture as a hint: when a click on a jar carries a non-empty `cursor`, cancel it and send "Hover the jar and press the hotbar key of the item (or F for the off-hand)".
- Two-step alternative, with more UX friction:
  1. Arm on the cursor click.
  2. Let the next uncancelled "place cursor into empty slot `s`" click happen.
  3. Next tick, if slot `s` holds a stack equal to the armed copy (same key, count and custom data), move it into the jar.
  4. Otherwise, disarm.

UNVERIFIED (no client): the UX.

---

## 4. Moving a non-player living entity between worlds

- `Entity::teleport` ignores the world for non-players (`entity/mod.rs:4687-4727`). Only `Player` overrides `teleport`. Portals use the same call (`mod.rs:3546-3566`), and `set_world` is only called for players and in tests.
- `/tp` through `execute at <anchor-in-target-world>` passes the anchor's world but still moves the mob only inside its own world [RUN]:
  ```
  Teleported Sheep to 1.5, 80, 1.5
  PROBE tpx 00000001-0000-0002-0000-000300000028: now in world=world pos=(1.5, 80.0, 1.5)
  ```
- **Full-NBT copy is impossible**: entity NBT cannot be read (§0.1/§0.2), so `summon <type> … <full nbt>` cannot be fed. `summon` itself would accept full NBT, including `UUID`, `Passengers`, `Offers` and `VillagerData` [RUN for the console-typed form].

**Working mechanism: re-create from API state** (probe `mv`):
```rust
let dst = target_world.spawn_entity(src.get_type(), pos);         // any world, chunk may be unloaded
copy name/visible, rotation, silent, glowing, invisible, invulnerable, fire ticks, ticks lived;
living: max_health, health, absorption, age, all 8 EquipmentSlots (get_equipment → set_equipment, full stacks);
mob: dm.set_mob_data(sm.get_mob_data()); dm.set_ai_disabled(sm.is_ai_disabled());
plus entity custom data (get/set_custom_data), attribute bases (get/set_attribute_base), passengers (get_passengers/add_passenger)
src.remove();
```
Results [RUN] (`data get entity` before → after):

| Entity | Preserved | Lost |
|---|---|---|
| Sheep `{Color:5b,CustomName:"Shaun",Health:5f,Age:-1000,Sheared:1b}` | Color 5, Sheared, CustomName, Health 5, Age -1000 | UUID |
| Villager `{VillagerData:{farmer,3,desert},Offers:{1 recipe},Xp:20,equipment.head:carved_pumpkin}` | profession farmer, level 3, Xp 20, head equipment | **`type` desert → plains**, **Offers gone**, `VillagerDataFinalized`, UUID; `CanPickUpLoot` became 1b (default of a fresh villager) |
| Wolf `{Owner,Sitting,CollarColor:3b,Health:12f,variant:ashen}` | Owner, Sitting, CollarColor, Health | **variant ashen → pale (random)**, UUID |

```
PROBE mv mob data = MobData::Villager(VillagerData { profession: VillagerProfession::Farmer, level: 3, experience: 20 })
PROBE mv set_mob_data ok=true
PROBE mv new uuid 6ca0361f-ac76-448f-8cbf-5c47ba48ce34 in probe_w
Villager … VillagerData: {level: 3, profession: "minecraft:farmer", type: "minecraft:plains"} … (no Offers key)
```

Recovering more:
- **Finite enums** (villager `type` with 7 values, wolf/cat/frog/axolotl variants, horse colour, …): probe with `execute if data entity <src> {variant:"minecraft:ashen"}` (§2c), one command per candidate, then `data merge entity <dst> {variant:"…"}`.
- **UUID**: summon with `UUID:[I;…]` through `execute at <anchor> run summon <type> x y z {UUID:[I;…], …known keys…}`, then get the handle via `anchor.get_nearby_entities(…)`. Remove the source first.
- **Unrecoverable**: trades/Offers, gossip, brain memories, active effects (no reader in the API), inventories of chested mobs (llama/donkey chests are not equipment), leash holder (no API), and any NBT key the API does not expose.

Cost: about 20-40 host calls per entity, plus one `world.get_entities()` scan if no handle is at hand. Normally the handle comes from `get_nearby_entities` at the portal.

---

## 5. Mannequin skin

- **No Mannequin implementation** [SRC]. `from_type` has no arm for `MANNEQUIN`, so it falls back to `LivingEntity::new` because the type has attributes (`entity/type.rs:354-361`). `profile`, `description`, `hide_description` and `immovable` are never read or stored:
  ```
  summon minecraft:mannequin 10 100 10 {UUID:[I;1,2,3,30],profile:{name:"Notch",properties:[{name:"textures",value:"eyJ0ZXh0dXJlcyI6e319"}]},hide_description:1b,immovable:1b,description:"Hi"}
  Mannequin has the following entity data: {AbsorptionAmount: 0f, Air: 300s, … UUID: [I; 1, 2, 3, 30], attributes: […], … id: "minecraft:mannequin"}   (no profile/description/immovable)
  ```
- `fetchprofile` only prints a suggested `summon … {profile:…}` command (`fetchprofile.rs:127`). That command then loses the profile.
- **What a client receives** [SRC]: `CSpawnEntity` with type 84, plus the generic living metadata the server tracks (indices 0-14). Nothing is sent for index 15 (main hand), 16 (model customisation), 17 (`DATA_PROFILE`, `resolvable_profile`, serializer 41), 18 (immovable) or 19 (description). The client therefore uses its defaults: an empty profile, which means the default skin, and probably no outer skin layers. UNVERIFIED.

**Workaround** (UNVERIFIED on client, encodings [SRC] + [RUN]): after spawning a real mannequin, send each viewer:
```
CSetEntityMetadata { entity_id: mannequin.get_id() as i32,
  metadata: [16, 0x00, 0x7F,              // index 16, byte, all skin layers
             17, 41, <profile bytes>,     // index 17, resolvable_profile
             0xFF] }
```
- `<profile bytes>` is the same encoding as the `minecraft:profile` data component, because vanilla uses `ResolvableProfile.STREAM_CODEC` for both. Pumpkin's codec is at `pumpkin-protocol/src/codec/data_component.rs:2758-2880`:
  - Partial profile: `0x00, (0x01, VarInt len, name | 0x00), (0x01, 16-byte UUID | 0x00), VarInt n_props, n × (String name, String value, (0x01, String sig | 0x00)), texture?, cape?, elytra?, model?` (each optional is `0x00` when absent).
- The plugin can build this itself, or round-trip it: `ItemStack::new("minecraft:player_head",1).set_component(DataComponent::Profile, &bytes)` and read it back with `get_components()` [RUN]:
  ```
  PROBE q5 component DataComponent::Profile bytes=[0, 1, 5, 78, 111, 116, 99, 104, 0, 1, 8, 116, 101, 120, 116, 117, 114, 101, 115, 20, 101, 121, …, 57, 0, 0, 0, 0, 0]
  ```
- Re-send after every (re)spawn on the client: on tracking-range entry, world change, respawn and join. There is no event for tracking; re-send when the plugin's own viewer set changes (D5 already tracks viewers) and every ~2 s as a safety net.
- The server never touches index 17, so it is not overwritten.
- Scale still works through the API attribute (D5).

**Skinned head only** [RUN]: a player head with a profile, worn by an armor stand (summon) or by a plugin-spawned mannequin through `set_equipment(Head, head)`:
```
Armor Stand … {head: {components: {minecraft:profile: {name: "Notch", properties: [{name: "textures", value: "eyJ0ZXh0dXJlcyI6e319"}]}}, count: 1, id: "minecraft:player_head"}}
Mannequin … equipment: {head: {components: {minecraft:profile: {…}}, count: 1, id: "minecraft:player_head"}}
```
The server broadcasts equipment through its own path, which is not the plugin's dropped `CSetEquipment`. Use this as the fallback: default body plus the correct head.

The vanilla client needs a `textures` property value (base64 JSON with a skin URL). An unsigned value is accepted for heads and mannequins in vanilla 1.21.9+ (UNVERIFIED here). A real `player` entity is impossible: `CPlayerInfoUpdate` is dropped, and `/summon` only accepts `summonable` types (`pumpkin-command/src/argument_types/resource.rs:355-366`; `player` is not summonable in vanilla data) [SRC].

---

## 6. Distant Horizons

Protocol as implemented by DH Support. Paths are relative to `~/IdeaProjects/distant-horizons-server-plugin/src/main/java/no/jckf/dhsupport/`.

- **Channel.** `distant_horizons:msg`, used in both directions (`core/handler/PluginMessageHandler.java:39`).
- **Framing.** Big-endian `Encoder.java`/`Decoder.java`: `i16 protocolVersion = 15`, `i16 messageTypeId`, `[i32 tracker only for Trackable* messages]`, then the body. Strings: `ShortString` = i16 length + UTF-8; `String` = i32 length + UTF-8. The length is Java `String.length()`, so keep keys ASCII.
- **Types.** 1 CloseReason, 2 LevelInit, 3 LevelInitRequest, 4 RemotePlayerConfig, 5 Cancel, 6 Exception, 7-10 LOD data.
- **Handshake.** The server never sends first.
  1. Client → type 3 `{ShortString worldKey}`. Server → type 2 `{ShortString namespacedKey, ShortString serverKey, ShortString levelKey, i64 timeMillis}` (`PlayerConfigHandler.java:54-92`, `LevelInitMessage.java:75-81`).
  2. Client → type 4 with its own config. Server → type 4 with `min(server, client)` for ints and `&&` for bools (`PlayerConfigHandler.java:94-167`).
  3. A wrong version gets CloseReason "Server is outdated." or "Client is outdated." (`PluginMessageHandler.java:114-121`).
- **Type 4 body** (39 bytes, `RemotePlayerConfigMessage.java:188-229`), in order:
  1. `bool distantGenerationEnabled`
  2. `i32 renderDistance` (chunks)
  3. `i32 borderCenterX`
  4. `i32 borderCenterZ`
  5. `i32 borderRadius` (-1 = none)
  6. `i32 fullDataRequestConcurrencyLimit`
  7. `bool realTimeUpdatesEnabled`
  8. `i32 realTimeUpdateRadius`
  9. `bool loginDataSyncEnabled`
  10. `i32 loginDataSyncRadius`
  11. `i32 loginDataSyncRcLimit`
  12. `i32 maxDataTransferSpeed`
- **Java WIAJ.** It never speaks the protocol. It writes DH Support's per-world config (`render_distance = interior-render-distance` default 0, generation/real-time/login-sync false) and runs `dhs reload` (java-spec 02 §6).

Example: type 4, render distance 32, generation off, no border, other DH Support defaults (43 bytes, computed):
```
000f 0004 00 00000020 ffffffff ffffffff ffffffff 00000014 00 00000080 00 00000080 00000032 00000000
```
Example: type 2 for world key `minecraft:overworld`, empty server key, level key `wiaj:minecraft:overworld` (61 bytes):
```
000f 0002 0013 6d696e6563726166743a6f766572776f726c64 0000 0018 7769616a3a6d696e6563726166743a6f766572776f726c64 0000019aed866800
```

Pumpkin side [SRC]:
- `SCustomPayload` in the **play** phase fires `PlayerCustomPayloadEvent { player, channel, data }` (`net/java/mod.rs:1096-1104`).
- `minecraft:register`/`unregister` payloads are additionally split on `\0` and fire `PlayerRegisterChannelEvent` (+ `PlayerChannelEvent`) and `PlayerUnregisterChannelEvent` per channel (`:1106-1137`). The register event applies `cancelled` and `channel`.
- **Configuration-phase** plugin messages are ignored except `minecraft:brand` (`net/java/pending.rs:612-621`). Channel registrations made during configuration are invisible.
- The host registers both events (`context.rs:100-101`, `:384-386`).
- `JavaPlayer::send_custom_payload(channel, data)` sends `CCustomPayload` = `String channel` + raw bytes (`player.rs:3500-3516`, `custom_payload.rs:26-37`).

Implementation: compiled into the probe, not runnable without a DH client.
```rust
// on PlayerCustomPayloadEvent (non-blocking is fine), channel == "distant_horizons:msg":
match (i16 ver, i16 type) {
  (15, 3) => send_custom_payload(CH, level_init(world_key, "", level_key_for(player_world, world_key), now_ms)),
  (15, 4) => { let mut c = parse(data)?; if in_interior { c.render_distance = c.render_distance.min(cap);
               c.distant_generation = false; c.real_time_updates = false; c.login_data_sync = false; }
               send_custom_payload(CH, encode(&c)) }
  _ => {}   // type 7 (LOD requests) should not arrive when distant_generation=false; reply type 6 Exception if they do
}
// optionally on join: send_custom_payload("minecraft:register", b"distant_horizons:msg")
```
Notes and limits:
- **A distinct `levelKey` for the interior world matters even without a cap.** To the client every custom world looks like `minecraft:overworld`. DH's local LOD cache is keyed by server + level, so without LevelInit the interior world's LODs would mix with the real overworld's. UNVERIFIED.
- Answering type 3/4 makes the client treat Pumpkin as a DH server. Keep `distant_generation=false` everywhere, or implement type 6 Exception replies, so the client does not wait on LOD requests the plugin cannot serve.
- Whether the client re-sends type 3/4 after a Pumpkin world change (`CRespawn` with the same dimension key) decides whether the cap follows a player into a jar. UNVERIFIED. Without that, the cap applies from the next re-handshake (rejoin).
- Must the server announce the channel via `minecraft:register` before the client sends? UNVERIFIED. Sending it costs nothing.

Verdict: **WORKS WITH LIMITS**. Protocol and Pumpkin hooks are complete; client behaviour is UNVERIFIED.

---

## 7. Natural mob spawn control per world

- **Natural spawns fire no event** [SRC].
  - The tick path `World::tick_spawning_chunk` → `spawn_for_chunk` → `self.spawn_entity_non_save(entity)` (`world/mod.rs:2643-2652`, `:5180-5192`), and chunk-generation spawns (`natural_spawner.rs:712`), all bypass `World::spawn_entity`. That is the only place `EntitySpawnEvent` is fired (`world/mod.rs:5266-5283`).
  - `CreatureSpawnEvent` (`spawn_creature`) is used only by spawn eggs, buckets and dispensers.
  - Wandering traders use their own spawner (`world/mod.rs:2251`).
  - Entities loaded from disk are added silently (`add_entity_silent`, `:4617`).
- `EntitySpawnEvent` **does** fire for API/summon/drop spawns, with world and position [RUN]:
  ```
  PROBE EVENT EntitySpawn id=7 type=114 pos=(70.5, 90.0, 70.5) world=world        (summon sheep)
  PROBE EVENT EntitySpawn id=3 type=10 pos=(60.25, 90.0, 60.75) world=probe_w     (plugin bat in custom world)
  ```
  Cancelling it prevents `add_entity_silent`, but the handle is still returned (skill). No `CreatureSpawnEvent` appeared in any run.
- **Cheaper alternative** (recommended) [SRC]: in the interior `ChunkGenerator`, call `chunk.fill_biome(PluginBiome::TheVoid)`.
  - `THE_VOID` has empty `monster`, `creature`, `ambient`, `axolotls`, `misc` and water spawn lists (`pumpkin-data/src/generated/biome.rs:8229-8260`).
  - `get_random_spawn_mob_at` picks from the biome lists (`natural_spawner.rs:1010-1035`), so nothing ever spawns.
  - The biome also has `has_precipitation = false` (`Weather::new(false, …)`), so the client renders no rain or snow there: interior weather isolation for free.
  - Caveats: grass and foliage tint uses temperature/downfall 0.5/0.5, which differs slightly from plains. The biome is fixed per generated chunk, so `interior.mob-spawning=true` needs a spawning biome chosen at generation time, and a later config change only affects new cells.
  - With a plugin generator the world is `WorldGenerator::Custom` (`world.rs:1061-1071`), so the vanilla void start platform feature should not be placed. UNVERIFIED; a stray stone platform would show at chunks (-1..1, -1..1).
- Other spawners not covered by biome lists: phantom/patrol/raid. Grep finds no phantom or patrol spawner in `pumpkin-core`. Raids need a player with Bad Omen inside the jar.

Verdict: event-based control **IMPOSSIBLE**; void-biome control **WORKS** (source only; natural spawning needs real players to observe).

---

## 8. Other useful findings
- **Drop an item at a position**: §1a (death drop), §1b (barrel + SNBT summon), or hand-written SNBT `summon minecraft:item` for simple items [RUN]:
  ```
  Item: {components: {minecraft:custom_data: {worldinajar: {jar_id: "abc"}}, minecraft:custom_name: "Jarry", minecraft:enchantments: {minecraft:sharpness: 3}, minecraft:lore: ["line1"], minecraft:max_stack_size: 1}, count: 1, id: "minecraft:diamond_sword"}
  ```
  Container contents round-trip in SNBT [RUN]: `{minecraft:container: [{item: {components: {minecraft:custom_name: "inner"}, count: 3, id: "minecraft:diamond"}, slot: 0}]}`.
- **Read entity NBT**:
  - Only as booleans through `execute if data entity <uuid> <path|{filter}>` (§2c).
  - Numbers and strings through the API getters (`MobData`, health, equipment, attributes, custom data).
  - `data modify … from entity` would be the real bridge into `entity.get_custom_data` once the dispatcher bug (§0.1) is fixed upstream. It is worth an issue or PR upstream.
- **Chunk-load notification**: none.
  - Chunk events are not fired (skill).
  - Entities loaded with a chunk come in through `add_entity_silent`, with no event (`world/mod.rs:4596-4617`).
  - `execute if loaded <pos>` only duplicates `world.get_chunk(..).is_some()`.
  - Polling remains the only way, as in D12.
- **`/test run` lease** (from `pumpkin-chunk-loading.md`) kept a chunk loaded and *ticking* (hopper and mob AI ran) while re-issued every tick [RUN]. It prints one log line per tick ("always_pass") and clears entities near the test block. Use it for experiments only.

---

## Appendix: how this was run (reproducible)
- **Server copy**: `cp -r run <scratch>/srv`. Then:
  - remove `plugins/world_in_a_jar.wasm` and an unrelated `skprobe.wasm`
  - in `pumpkin.toml`: `[networking.java] address = "127.0.0.1:25588"`, query `127.0.0.1:25587`, management `127.0.0.1:25586`, `[networking.bedrock] enabled = false`, `[networking.bedrock.nethernet] enabled = false, address = "127.0.0.1:19188"`
- **Runner**: `( sleep 6; <commands, 0.7 s apart>; sleep 2; echo stop; sleep 6 ) | timeout -s INT 60 ./pumpkin`, with ANSI codes stripped.
- **Probe plugin**: crate `wiaj-probe`, `cdylib`, `wasm32-wasip2`, `pumpkin-plugin-api` at tag `0.2.2+26.3-26.60`, metadata name `WiajProbe`, permission `WiajProbe:probe`, console command `probe <sub> …`. Subcommands:
  - `drop`/`drop2`: §1a
  - `cont`: §1b
  - `ask`: §2c
  - `pick`/`pickread`: §2a
  - `readc`: §2b
  - `mv`: §4
  - `tpx`: §4
  - `q5`: §5
  - `lease`/`loaded`: chunk lease
  
  It also contains the DH encoder/decoder and handler (§6, compiled only), a binary-NBT → `NbtTree` parser, and a `NbtTree` → SNBT printer.
- **Source**: `<scratch>/probe/src/lib.rs`. It is scratch space and may be cleared. The server copy was deleted after the runs.
