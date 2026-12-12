# Items, GUIs, recipes, commands, permissions, text, sounds

> **Written for plugin API v0.1 (Pumpkin 0.2.2+26.3).** The project now targets v0.2 (Pumpkin
> 0.3.0+26.4-26.70). Host *behaviour* described here still applies unless `../SKILL.md` section 0 or
> `docs/port/research/api-v0.2-migration.md` says otherwise. *Signatures* changed: async host calls
> need `.await` (all `item-stack` and `gui` methods, block writes, spawns, teleports, packet sends,
> permission checks), event handlers take `EventRef`, and callbacks are `async fn`.


> **When to read this.** Read it before you:
> - create, tag, compare or give an `ItemStack`
> - open a chest-style GUI or handle inventory clicks
> - register a recipe, a command (with arguments or suggestions) or a permission
> - format chat, titles or `§` codes, or play a sound or particle
>
> Labels: [RUN] executed on this server build, [COMPILED] compiles against the pinned crate, [SRC] source reading, UNVERIFIED not confirmed.

## 1. `ItemStack`

Paths:
- `pumpkin_plugin_api::{ItemStack, Item, ItemStackExt, IntoItemKey}`
- `pumpkin_plugin_api::data_components::DataComponent`
- `pumpkin_plugin_api::persistent_data::{PersistentDataHolder, string_tree, int_tree, bool_tree, ...}`
- `pumpkin_plugin_api::common::{NbtTree, NbtTag, NbtEntry}`

```rust,ignore
ItemStack::new(registry_key: &str, count: u8) -> ItemStack           // "minecraft:diamond" or "diamond"
<ItemStack as ItemStackExt>::of(item: impl IntoItemKey, count: u8)   // ItemStack::of(Item::GlassBottle, 1)
get_registry_key(&self) -> String      get_count(&self) -> u8      set_count(&self, u8)      get_max_count(&self) -> u8
get_custom_name(&self) -> Option<TextComponent>      set_custom_name(&self, Option<TextComponent>)
get_lore(&self) -> Vec<TextComponent>  set_lore(&self, Vec<TextComponent>)  add_lore(&self, TextComponent)
set_custom_data(&self, ns: &str, key: &str, value: &NbtTree)  get_custom_data(..) -> Option<NbtTree>
has_custom_data(&self, ns: &str, key: &str) -> bool           remove_custom_data(&self, ns: &str, key: &str)
get_components(&self) -> Vec<DataComponentValue { component: DataComponent, value: Vec<u8> }>
set_component(&self, component: DataComponent, value: &[u8])  remove_component(&self, DataComponent)
// ItemStackExt: get_item() -> Option<Item>, is_item(Item) -> bool, matches_item(impl IntoItemKey) -> bool (prefix-insensitive)
```

Semantics:
- **A handle is a private copy.** `player.get_inventory_item(slot)`, `container.get_stack(..)` and `event.clicked_item` are snapshots. Mutating one changes nothing until you write it back with a setter.
- **Every setter that takes an `ItemStack` consumes it** (`set_inventory_item`, `set_item_in_hand`, `Gui::set_item`, `Inventory::set_item`, recipe outputs). There is **no `clone`**: write a `fn make_x() -> ItemStack` factory and call it once per placement.
- `ItemStack::new("custom:foo", 1).get_registry_key()` is `"air"` [RUN]. Unknown or non-`minecraft` keys silently become air.
- `get_registry_key()` returns the bare key `"diamond"`, not `"minecraft:diamond"` [RUN]. Compare with `matches_item(..)` or `is_item(Item::X)`.
- `get_max_count()` ignores a per-stack `max_stack_size` override: it still reports 64 after setting 1 [RUN]. The server's stacking logic honours the override [SRC].

### Custom data (the way to mark "my item") [RUN round-trip]

Data is stored inside the vanilla `minecraft:custom_data` component as `{ <ns>: { <key>: value } }`. It survives inventories, item entities, containers, hoppers and disk [SRC]. It does **not** survive crafting (see §5).

```rust
use pumpkin_plugin_api::{Item, ItemStack, ItemStackExt, data_components::DataComponent, text::TextComponent};
use pumpkin_plugin_api::common::{NamedColor, NbtEntry, NbtTag, NbtTree};
use pumpkin_plugin_api::persistent_data::{self, PersistentDataHolder};

const NS: &str = "worldinajar";      // never "pumpkin:enchantments" (used by the host)

pub fn make_jar(jar_id: &str) -> ItemStack {
    let s = ItemStack::of(Item::GlassBottle, 1);
    s.set_string(NS, "jar_id", jar_id);                 // PersistentDataHolder (trait must be imported)
    s.set_int(NS, "schema", 1);
    s.set_bool(NS, "sealed", true);                     // stored as Byte(1) [RUN]
    s.set_component(DataComponent::MaxStackSize, &[0x01]);              // VarInt(1) [RUN: get_components() == [(MaxStackSize, [1])]]
    s.set_component(DataComponent::EnchantmentGlintOverride, &[0x01]);  // bool 1 byte [SRC]
    s.set_custom_name(Some(TextComponent::text("World in a Jar")));     // style is flattened (see §7)
    s.set_lore(vec![TextComponent::text("Right-click to enter").color_named(NamedColor::Gray)]);
    s
}

pub fn read_jar(s: &ItemStack) -> Option<(String, i32, bool)> {
    Some((s.get_string(NS, "jar_id")?, s.get_int(NS, "schema").unwrap_or(0), s.get_bool(NS, "sealed").unwrap_or(false)))
}

pub fn is_jar(s: &ItemStack) -> bool { s.has_custom_data(NS, "jar_id") }   // cheapest check: 1 host call

pub fn raw_tree_example(s: &ItemStack) {
    s.set_custom_data(NS, "v", &persistent_data::int_tree(7));            // helper: string_tree, int_tree, bool_tree, long_tree, ...
    // Compound: a flat arena, children are INDICES into `tags`, `root` is the root index.
    let tree = NbtTree { root: 0, tags: vec![
        NbtTag::Compound(vec![NbtEntry { key: "owner".into(), value: 1 }, NbtEntry { key: "size".into(), value: 2 }]),
        NbtTag::StringTag("6f1c-...".into()),
        NbtTag::Int(16),
    ]};
    s.set_custom_data(NS, "meta", &tree);     // a bad index or a cycle TRAPS [SRC]: build carefully
}
```

- `PersistentDataHolder` is implemented for `ItemStack`, `Entity`, `BlockEntity`, `Chunk`, `World` and `Player`.
- Typed helpers: `set_/get_` + `string`, `int`, `long`, `short`, `byte`, `bool`, `float`, `double`, `byte_array`, `int_array`, `long_array`.
- `NbtTag` variants: `Byte(i8)`, `Short(i16)`, `Int(i32)`, `Long(i64)`, `Float(f32)`, `Double(f64)`, `ByteArray(Vec<i8>)`, `StringTag(String)`, `ListTag(Vec<u32>)`, `Compound(Vec<NbtEntry>)`, `IntArray(Vec<i32>)`, `LongArray(Vec<i64>)`.

### `set_component` byte encoding [SRC]

The bytes are the **Java network encoding of that one component's value**: no component-id prefix, and not NBT unless the wire format is NBT.
- An undecodable payload is **silently ignored**. Check it with `get_components()`.

| Component | Bytes |
|---|---|
| `MaxStackSize` | VarInt, must fit `u8`. `1` is `[0x01]` [RUN] |
| `EnchantmentGlintOverride` | `[0x01]` / `[0x00]` |
| `ItemModel` | VarInt(byte length) + UTF-8, e.g. `"worldinajar:jar"` → `[15, b'w', ...]` |
| `CustomModelData` | VarInt n + n×f32 BE, VarInt n + n×bool, VarInt n + n×(VarInt len + UTF-8), VarInt n + n×i32 BE |
| `CustomData` | network NBT. Use `set_custom_data` instead. |

## 2. Giving items: there is no give or cursor API; drop through a container scatter

- There is no `add_item`/`give`/`offer` function and no cursor read or write outside the click event.
- There is no "drop stack at position" function either, and `world.spawn_entity(EntityType::Item, ..)` creates an item entity holding **air** [RUN, id only] whose stack cannot be set.
- **Do not use `server.execute_command` for gameplay mechanics** (give, data merge, summon, ...). Ops see the command feedback in chat ("Modified entity data of Bat", "Gave 1 ..."), and the result depends on game rules and on the command parser. Use the native API only.

**Dropping an `ItemStack` on the ground: native container scatter [SRC, crate `src/drop.rs`].**
When a block that has a container block entity is replaced by another block **without** `SKIP_BLOCK_ENTITY_REPLACED_CALLBACK`, Pumpkin calls `on_block_replaced`, whose default is `world.scatter_inventory(pos, &inventory)`. That spawns real item entities (random offset inside the block, velocity like a broken chest). So:
1. The block must be in a **loaded chunk** and currently air (try the block containing the position, then its 6 neighbours; never overwrite a non-air block).
2. `world.set_block_state(pos, barrel_state, BlockFlags::empty())`. The barrel state id is resolved once with `resolve_block_state("minecraft:barrel", &[])` (empty property list). **Do not** pass `SKIP_BLOCK_ADDED_CALLBACK`: the block entity is created by the placed callback. No `NOTIFY_LISTENERS` means clients never see the barrel.
3. `world.get_block_entity(pos)` → `BlockEntityType::BarrelBlockEntity(b)` → `b.get_container().set_stack(0, Some(stack))`. The real stack with all components is moved; nothing is re-serialized. Build the stack only after the container is ready, so a failure loses nothing.
4. `world.set_block_state(pos, original_air_state, BlockFlags::NOTIFY_LISTENERS)` (no skip flag) → the stack is scattered. Verify afterwards that the position is not a barrel any more; on an abort path (container unavailable) restore with `SKIP_BLOCK_ENTITY_REPLACED_CALLBACK` while the barrel is still empty. A stray barrel must never stay in the world.
5. Writes that your own handlers could see (block place/break handlers, integrity sweeps, scanners) need an "in flight" position set that is set before the first write and cleared after the last (never hold a lock across the host calls).
If the chunk is not loaded, fail and fall back to giving the item to the player or to a persisted deferred drop that retries when the chunk is loaded. Items are never discarded.

Manual placement [COMPILED]:

```rust
use pumpkin_plugin_api::{ItemStack, Player};

/// Puts `make()` into the first empty slot (hotbar first). Returns false if the inventory is full.
/// For stackable items, first top up existing equal stacks: get_inventory_item(slot) -> compare custom data
/// -> set_count on the COPY -> set_inventory_item(slot, Some(copy)). Pass `max` yourself (get_max_count lies).
pub fn give_unstackable(player: &Player, make: impl Fn() -> ItemStack) -> bool {
    for slot in 0u8..36 {
        if player.get_inventory_item(slot).is_none() {        // one host call per probed slot
            player.set_inventory_item(slot, Some(make()));     // consumes; client is synced by the host
            return true;
        }
    }
    false   // full: drop it through the container scatter (see above), or queue it and retry later.
}
```

Do not use `/give` through `server.execute_command` as a fallback: ops would see the command feedback. When the inventory is full, drop the item through the container scatter above, or queue it.

## 3. GUIs (chest-style menus)

```rust,ignore
// pumpkin_plugin_api::gui::Gui, pumpkin_plugin_api::{Screen, Inventory}
Gui::new(type_: Screen, title: TextComponent) -> Gui
gui.set_item(slot: u32, item: ItemStack)   gui.get_item(slot: u32) -> Option<ItemStack>   gui.get_size() -> u32
gui.get_inventory() -> Inventory           gui.clear_items()
gui.set_allow_grab_items(bool)             gui.set_allow_put_items(bool)       // both default true [RUN]
player.open_gui(gui_ref: Gui)              // CONSUMES the Gui; re-entrant
```

`Screen` variants and the number of plugin slots [SRC; `Generic9x3` = 27 is RUN]:

| Screen | Slots | Screen | Slots |
|---|---|---|---|
| `Generic9x1` | 9 | `Generic9x2` | 18 |
| `Generic9x3` | 27 | `Generic9x4` | 36 |
| `Generic9x5` | 45 | `Generic9x6` | 54 |
| `Generic3x3` | 9 | `ShulkerBox` | 27 |
| `Hopper` | 5 | `Crafting` | 10 |
| `Furnace` / `Smoker` / `BlastFurnace` | 3 | `Anvil` | 3 |
| `Lectern` | 1 (no player slots) | others | — |

The other screens exist too: `Crafter3x3`, `Beacon`, `BrewingStand`, `Enchantment`, `Grindstone`, `Loom`, `Merchant`, `Smithing`, `CartographyTable`, `Stonecutter`.
- A plugin GUI is plain storage: **no crafting, anvil or furnace logic runs**, whatever the layout.

Rules [SRC]:
- **Set both allow-flags *before* `open_gui`.** The flags are copied at open time. With both set to `false` the menu is tamper-proof, even against shift-click, drag and double-click, and click events still fire.
- **Keep `gui.get_inventory()` before you call `open_gui`.** That `Inventory` is the live content of the open window: `inv.set_item(slot, Some(stack))` updates it, and the client sees the change on the next tick.
- **One `Gui` per viewer.** A `Gui` cannot be opened twice.
- `InventoryOpenEvent` is **not** fired for plugin GUIs.
- **Opening a GUI while another screen is open** first closes the old one. That fires `InventoryCloseEvent` **synchronously inside `open_gui`**, so do not hold your lock across `open_gui`.
- **Items left in the GUI are not returned on close.** Read them out in your close handler.

Click detection (the event carries no GUI identity). `InventoryClickEventData` fields:
- `player: Player`
- `window_type: Option<Screen>`: `None` = the player's own inventory
- `click_type: ClickType`: `common::ClickType::{Left, Right, ShiftLeft, ShiftRight, Middle, Drop, ControlDrop, DoubleClick, NumberKey, Unknown}`
- `slot: i16` and `raw_slot: i16`: always equal
- `clicked_item: Option<ItemStack>`, `cursor: Option<ItemStack>`: read-only copies
- `hotbar_button: i32`: 0-8 for `NumberKey`, else -1
- `cancelled: bool`

Window slot mapping for a plugin GUI with `N` slots [SRC]:

| Window slot | Meaning |
|---|---|
| `0..N` | your GUI slots |
| `N..N+27` | player main inventory, index `slot - N + 9` |
| `N+27..N+36` | hotbar, index `slot - N - 27` |
| `-999` | click outside the window |

Own inventory (`window_type == None`): 0 = craft result, 1-4 = craft grid, 5-8 = armor, 9-35 = main, 36-44 = hotbar, 45 = off-hand.
- Drag packets are reported as `Left`/`Right`/`Middle`. Only `cancelled` is applied back.

Complete menu pattern [COMPILED]:

```rust
use std::collections::HashMap;
use std::sync::{LazyLock, Mutex};
use pumpkin_plugin_api::events::{EventData, EventHandler, EventPriority, InventoryClickEvent, InventoryCloseEvent};
use pumpkin_plugin_api::{Context, Inventory, Item, ItemStack, ItemStackExt, Player, Screen, Server, gui::Gui, text::TextComponent};

struct OpenMenu { inv: Inventory, screen: Screen, size: i16 }
static MENUS: LazyLock<Mutex<HashMap<(u64, u64), OpenMenu>>> = LazyLock::new(|| Mutex::new(HashMap::new()));

pub fn open_menu(player: &Player) {
    let gui = Gui::new(Screen::Generic9x3, TextComponent::text("Jars"));
    gui.set_allow_grab_items(false);                       // BEFORE open_gui
    gui.set_allow_put_items(false);
    gui.set_item(13, ItemStack::of(Item::GlassBottle, 1));  // consumes the stack
    let inv = gui.get_inventory();                         // live handle, keep it
    let size = i16::try_from(gui.get_size()).unwrap_or(0);
    let id = player.get_id();
    MENUS.lock().unwrap_or_else(|e| e.into_inner())
        .insert((id.high, id.low), OpenMenu { inv, screen: Screen::Generic9x3, size }); // lock released here
    player.open_gui(gui);                                  // no lock held: may fire InventoryCloseEvent inside
}

struct Click;
impl EventHandler<InventoryClickEvent> for Click {
    fn handle(&self, _server: Server, mut ev: EventData<InventoryClickEvent>) -> EventData<InventoryClickEvent> {
        let id = ev.player.get_id();
        let hit = MENUS.lock().unwrap_or_else(|e| e.into_inner())
            .get(&(id.high, id.low)).map(|m| (m.screen, m.size));
        let Some((screen, size)) = hit else { return ev };   // not one of our menus
        if ev.window_type != Some(screen) { return ev; }
        ev.cancelled = true;                                 // belt and braces (blocking handler!)
        if (0..size).contains(&ev.slot) {
            // button `ev.slot` pressed: queue the action; update the menu through the stored Inventory
        }
        ev
    }
}

struct Close;
impl EventHandler<InventoryCloseEvent> for Close {
    fn handle(&self, _server: Server, ev: EventData<InventoryCloseEvent>) -> EventData<InventoryCloseEvent> {
        let id = ev.player.get_id();
        MENUS.lock().unwrap_or_else(|e| e.into_inner()).remove(&(id.high, id.low));
        ev
    }
}

pub fn register(context: &Context) -> pumpkin_plugin_api::Result<()> {
    context.register_event_handler(Click, EventPriority::Normal, true)?;   // blocking: needed to cancel
    context.register_event_handler(Close, EventPriority::Normal, false)?;
    Ok(())
}
```

Also remove the entry in `PlayerLeaveEvent`.

**Closing a GUI: there is no API** (`Player::close_handled_screen` is not exported) [SRC]. Options:
- **(a) Let the player close it** with Esc. This is the only clean path.
- **(b) Open another `Gui`.** The server closes the old one first.
- **(c) Client-side close, UNVERIFIED.** Send `java_packets::ClientboundPacket::CCloseContainer(CCloseContainer { sync_id })` through `JavaPlayer::send_packet`. It is a supported variant.
  - The window's `sync_id` is not exposed: it is a per-player counter `n % 100 + 1`, bumped on every screen open.
  - Whether the vanilla client ignores a wrong id is UNVERIFIED.
  - The server keeps the GUI as its "current screen" until the client next sends a close packet, for example when the player opens and then closes their own inventory. Until then, clicks in the player's own inventory carry window id 0, do not match, and are **dropped** [SRC].

## 4. Inventories of players and containers

See `world-blocks-entities.md` §8 for player slot numbers and §6 for containers.
- `Inventory` methods: `get_size() -> u32`, `is_empty()`, `get_item(u32) -> Option<ItemStack>`, `set_item(u32, Option<ItemStack>)`, `remove_item(u32)`, `clear()`, `get_all_items() -> Vec<Option<ItemStack>>` (one handle per slot: costly), `set_all_items(Vec<Option<ItemStack>>)`, `count_item(&str) -> u32`, `contains_item(&str) -> bool`.
- `count_item`/`contains_item` match the **item id only**, so they cannot find a custom item.

## 5. Recipes [SRC]

Builders at the crate root: `ShapedRecipeBuilder`, `ShapelessRecipeBuilder`, `CookingRecipeBuilder`, `Ingredient`, `RecipeCategory` [COMPILED]:

```rust
use pumpkin_plugin_api::{Context, Ingredient, Item, ItemStack, ItemStackExt, RecipeCategory, ShapedRecipeBuilder};

pub fn register_recipes(context: &Context) -> Result<(), String> {
    ShapedRecipeBuilder::new("worldinajar:jar", ItemStack::of(Item::GlassBottle, 1))  // output: id + count ONLY survive
        .pattern(["GGG", "GEG", "GGG"])
        .key('G', "minecraft:glass")                     // &str -> Ingredient::Item (adds "minecraft:" if missing)
        .key('E', Ingredient::item("ender_pearl"))
        .category(RecipeCategory::Misc)
        .register_to_context(context)
        .map_err(|e| e.to_string())
}
```

Limits:
- **The output loses every component.** Name, lore, custom data and `max_stack_size` are dropped, and the crafted item is a plain vanilla item.
  - To get a custom item, convert plain results afterwards: for example, on interaction, check `!is_jar(&held)`, then `set_item_in_hand(Hand::Right, Some(make_jar(..)))`.
  - Or build crafting as a plugin GUI.
- **Ingredients match by item or tag only.** A recipe cannot require "my custom item". Your custom item is accepted in *every* recipe that uses its base item, so pick a base item that is not an ingredient of any vanilla recipe you care about.
- **Vanilla recipes win.** They are matched first.
- **No unregister and no duplicate check.** Re-registering on reload duplicates the entry: harmless for matching.
- **`/reload` and `/datapack` wipe all plugin recipes.**
- **Online players** do not see a new recipe in their recipe book until they rejoin, but crafting it works.
- **Craft events are not useful here.** `CraftItemEvent`/`PrepareItemCraftEvent` carry only the clicked item's key, for any window's slot 0. To keep a custom item out of crafting grids, cancel `InventoryClickEvent`:
  - crafting table: `window_type == Some(Screen::Crafting)`, slots 1..=9
  - own inventory: `None`, slots 1..=4
  - shift-clicks while a crafting table is open move items into the grid

## 6. Commands

Paths:
- `pumpkin_plugin_api::command::{Arg, ArgumentType, Command, CommandError, CommandNode, CommandSender, CommandSuggestion, CommandSuggestions, ConsumedArgs, StringType, SuggestionRequest}`
- `pumpkin_plugin_api::command_wit::{Number, PermissionLevel as CmdPermissionLevel}`
- `pumpkin_plugin_api::commands::{CommandHandler, CommandSuggestionHandler}`

```rust,ignore
Command::new(names: &[String], description: &str) -> Command   // names[0] primary, rest aliases
Command::then(self, node: CommandNode) -> Self                  Command::execute<H: CommandHandler>(self, h: H) -> Self
CommandNode::literal(name: &str) -> CommandNode                 CommandNode::argument(name: &str, type_: &ArgumentType) -> CommandNode
CommandNode::then(self, node) -> Self   CommandNode::execute(self, h) -> Self   CommandNode::suggest<H: CommandSuggestionHandler>(self, h) -> Self
context.register_command(command: Command, permission: &str)    // root gate; no ':' => "<PluginName>:" is prepended
trait CommandHandler { fn handle(&self, sender: CommandSender, server: Server, args: ConsumedArgs) -> Result<i32, CommandError>; }
trait CommandSuggestionHandler { fn suggest(&self, sender: CommandSender, server: Server, request: SuggestionRequest) -> CommandSuggestions; }
ConsumedArgs::get_value(&self, key: &str) -> Arg                // missing key => Arg::Simple(String::new()), never an error
CommandSender: get_name() -> String, send_message(TextComponent), send_error(TextComponent) (= red message), is_player(), is_console(),
               as_player() -> Option<Player>, has_permission(&self, server: &Server, node: &str) -> bool, position() -> Option<Position>,
               world() -> Option<World>, permission_level() -> command_wit::PermissionLevel
```

**Safe `ArgumentType`s, and what `get_value` returns** [SRC; `Uuid` and `require_with_handler_id` traps are RUN]:

| Declared | `args.get_value(name)` |
|---|---|
| `Bool` | `Arg::Bool(bool)` |
| `Integer((Option<i32>, Option<i32>))` (min, max), `Time(Option<i32>)` | `Arg::Num(Ok(Number::Int32(i32)))` |
| `Long((..))` | `Arg::Num(Ok(Number::Int64(i64)))` |
| `Float((..))` / `Double((..))` | `Arg::Num(Ok(Number::Float32(f32)))` / `Number::Float64(f64)` |
| `String(StringType::SingleWord \| Quotable \| Greedy)`, `Difficulty` | `Arg::Simple(String)` |
| `Players`, `Entity`, `Entities` | `Arg::Players(Vec<Player>)`. It can be **empty** (offline name), and it can hold more than 1 (`@a`). Non-player selections give `Arg::Simple("")`. |
| `BlockPos` | `Arg::BlockPos(BlockPos)` |
| `Position3d` / `Position2d` | `Arg::Pos3d((f64, f64, f64))` / `Arg::Pos2d((f64, f64))` |
| `Rotation` | `Arg::Rotation((f32, bool, f32, bool))` |
| `Gamemode` | `Arg::Gamemode(GameMode)` |
| `Component` | `Arg::TextComponent(TextComponent)` |
| `EntityAnchor` | `Arg::EntityAnchor(..)` |
| `GameProfile`, `BlockState`, `BlockPredicate`, `Item`, `ItemPredicate`, `ResourceLocation`, `Resource(_)` | parse, but the value is **not exposed** (`Arg::Simple("")`). Use `String(SingleWord)` and parse it yourself. |
| anything else (`ColumnPos`, `Color`, `Message`, `Nbt*`, `Uuid`, `Dimension`, `Particle`, `Team`, `IntRange`, ...) | **traps** with `Unimplemented argument type` |

`CommandNode::require_with_handler_id` **traps** [RUN]. **Check sub-permissions inside the handler.** Players still see those subcommands in tab completion.

`Err(CommandError::CommandFailed(text))` shows `text`. `PermissionDenied` shows "Permission denied". `Ok(n)` is the result value. Suggestions: only `values` are used, and the returned `start`/`length` are ignored. `suggest` on a literal node does nothing.

Complete example [COMPILED]: `/jar` (alias `/wiaj`), `/jar give <target> [amount]`, `/jar admin enter <name>` with suggestions.

```rust
use pumpkin_plugin_api::command::{Arg, ArgumentType, Command, CommandError, CommandNode, CommandSender,
    CommandSuggestion, CommandSuggestions, ConsumedArgs, StringType, SuggestionRequest};
use pumpkin_plugin_api::command_wit::Number;
use pumpkin_plugin_api::commands::{CommandHandler, CommandSuggestionHandler};
use pumpkin_plugin_api::common::NamedColor;
use pumpkin_plugin_api::permission::{Permission, PermissionDefault, PermissionLevel};
use pumpkin_plugin_api::{Context, Server, text::TextComponent};

pub const P_ROOT: &str = "WorldInAJar:command.jar";
pub const P_GIVE: &str = "WorldInAJar:command.jar.give";
pub const P_ADMIN: &str = "WorldInAJar:command.jar.admin";

fn fail(msg: &str) -> CommandError {
    CommandError::CommandFailed(TextComponent::text(msg).color_named(NamedColor::Red))
}

struct Help;
impl CommandHandler for Help {
    fn handle(&self, sender: CommandSender, _server: Server, _args: ConsumedArgs) -> Result<i32, CommandError> {
        sender.send_message(TextComponent::text("/jar give <player> [amount] | /jar admin enter <name>"));
        Ok(1)
    }
}

struct GiveCmd;   // registered on both the <target> and the <amount> node
impl CommandHandler for GiveCmd {
    fn handle(&self, sender: CommandSender, server: Server, args: ConsumedArgs) -> Result<i32, CommandError> {
        if !sender.has_permission(&server, P_GIVE) { return Err(fail("You do not have permission.")); }
        let Arg::Players(players) = args.get_value("target") else { return Err(fail("Invalid target.")) };
        let amount = match args.get_value("amount") {
            Arg::Num(Ok(Number::Int32(n))) => n,
            _ => 1,                                  // optional arg absent => Arg::Simple("")
        };
        let [target] = players.as_slice() else { return Err(fail("Expected exactly one online player.")) };
        sender.send_message(TextComponent::text(&format!("Giving {amount} jar(s) to {}", target.get_name())));
        Ok(1)
    }
}

struct EnterCmd;
impl CommandHandler for EnterCmd {
    fn handle(&self, sender: CommandSender, server: Server, args: ConsumedArgs) -> Result<i32, CommandError> {
        if !sender.has_permission(&server, P_ADMIN) { return Err(fail("You do not have permission.")); }
        let Arg::Simple(name) = args.get_value("name") else { return Err(fail("Invalid name.")) };
        let Some(player) = sender.as_player() else { return Err(fail("Players only.")) };  // console => None
        player.send_system_message(TextComponent::text(&format!("entering {name}")), false);
        Ok(1)
    }
}

struct JarNames;
impl CommandSuggestionHandler for JarNames {
    fn suggest(&self, _s: CommandSender, _srv: Server, req: SuggestionRequest) -> CommandSuggestions {
        let values = ["alpha", "beta"].into_iter()
            .filter(|v| v.starts_with(req.remaining.as_str()))
            .map(|v| CommandSuggestion { value: v.to_string(), tooltip: None })   // tooltip: Option<TextComponent>
            .collect();
        CommandSuggestions { start: req.start, length: req.remaining.len() as u32, values }
    }
}

pub fn register(context: &Context) {
    for (node, default) in [
        (P_ROOT, PermissionDefault::Allow),
        (P_GIVE, PermissionDefault::Op(PermissionLevel::Two)),
        (P_ADMIN, PermissionDefault::Op(PermissionLevel::Four)),
    ] {
        // Err on a non-namespaced node or on re-registration after reload: do not `?` it.
        let _ = context.register_permission(&Permission { node: node.to_string(), description: String::new(), default, children: Vec::new() });
    }
    let give = CommandNode::literal("give").then(
        CommandNode::argument("target", &ArgumentType::Players)
            .execute(GiveCmd)
            .then(CommandNode::argument("amount", &ArgumentType::Integer((Some(1), Some(64)))).execute(GiveCmd)),
    );
    let admin = CommandNode::literal("admin").then(CommandNode::literal("enter").then(
        CommandNode::argument("name", &ArgumentType::String(StringType::SingleWord)).suggest(JarNames).execute(EnterCmd),
    ));
    let cmd = Command::new(&["jar".to_string(), "wiaj".to_string()], "World in a Jar")
        .execute(Help)
        .then(give)
        .then(admin);
    context.register_command(cmd, P_ROOT);   // players lacking P_ROOT get "unknown command", not "permission denied"
}
```

Testing commands without a client: `SMOKE_COMMANDS=$'jar give Steve\njar admin enter alpha' scripts/dev.sh smoke`. The console has every permission, and `as_player()` is `None`.
- `@a`-style selectors need `minecraft:command.selector`. Plain names always parse.
- Command names are lower-cased.
- `:` cannot appear in an unquoted string argument: use `StringType::Quotable` and quotes.

## 7. Permissions and GourdPerms

- Paths: `pumpkin_plugin_api::permission::{Permission, PermissionChild, PermissionDefault, PermissionLevel}`.
  - `Permission { node: String, description: String, default: PermissionDefault, children: Vec<PermissionChild> }`.
  - `PermissionDefault::{Deny, Allow, Op(PermissionLevel)}`, `PermissionLevel::{Zero, One, Two, Three, Four}`.
  - `PermissionChild { node: String, value: bool }`.
  - Do not confuse this `PermissionLevel` with `command_wit::PermissionLevel`: it is a different type.
- `context.register_permission(&Permission) -> Result<(), String>`. The node **must** start with `"WorldInAJar:"` [RUN].
  - Use `.`-separated segments after the colon so that wildcards work: `WorldInAJar:command.jar.give`.
- Checks:
  - `player.has_permission(&str) -> bool`
  - `sender.has_permission(&server, &str) -> bool` (always `true` for the console)
  - `player.has_permission_set(&str) -> Option<bool>`, `set_permission(&str, bool)`, `unset_permission(&str)`
  - `has_permission` is re-entrant and fires `PlayerPermissionCheckEvent`. Check once per command, not per tick.
- Resolution order [SRC], first match wins:
  1. An explicit grant on the exact node.
  2. An explicit `WorldInAJar:*`.
  3. Explicit ancestors: `WorldInAJar:command`, `WorldInAJar:command.*`, `WorldInAJar:command.jar`, ...
  4. Children of an **explicitly** set registered parent.
  5. The registered default: `Allow`, `Deny`, or `Op(level)` compared with the player's op level.
  6. Not registered: **false, even for level-4 ops**.

  The result then passes through `PlayerPermissionCheckEvent`. Explicit grants are in-memory only and are not persisted by Pumpkin.
- **GourdPerms interplay** [SRC, `.reference/gourd-perms`]:
  - GourdPerms only calls `player.set_permission(node, value)`: on join (groups by weight, then user entries) and from `/gp user <p> permission set "<node>" <bool>`.
  - So the built-in API is the whole integration. Register your nodes with sensible defaults and check them with `has_permission`. It works with or without GourdPerms installed.
  - **Do not** add GourdPerms to `dependencies`: a missing dependency aborts loading of every plugin.
  - Grants are applied inside GourdPerms' own `PlayerJoinEvent` handler. A permission check in *your* join handler may run before that and see only defaults (handler order across plugins = load order).

## 8. Text (`pumpkin_plugin_api::text::TextComponent`)

```rust,ignore
// constructors
TextComponent::text(&str)  ::translate(key: &str, with: Vec<TextComponent>)  ::keybind(&str)
TextComponent::from_legacy_string(&str)  ::from_legacy_string_with_code(&str, char)  ::from_json(&str) -> Result<TextComponent, String>
// chainable (self -> Self)
add_child(TextComponent) add_text(&str) color_named(NamedColor) color_rgb(RgbColor { r, g, b }) gradient_named(&[NamedColor])
gradient(&[RgbColor]) rainbow() bold(bool) italic(bool) underlined(bool) strikethrough(bool) obfuscated(bool) insertion(&str)
font(&str) shadow_color(ArgbColor { a, r, g, b }) click_open_url(&str) click_run_command(&str) click_suggest_command(&str)
click_copy_to_clipboard(&str) hover_show_text(TextComponent) hover_show_item(&str) hover_show_entity(&str, &str, Option<TextComponent>)
// &self
to_json() -> String   get_text() -> String   encode() -> Vec<u8> (network NBT)   to_pretty_console() -> String
```

Colours: `pumpkin_plugin_api::common::{NamedColor::{Black, DarkBlue, DarkGreen, DarkAqua, DarkRed, DarkPurple, Gold, Gray, DarkGray, Blue, Green, Aqua, Red, LightPurple, Yellow, White}, RgbColor, ArgbColor}`.
- Every component you pass as an argument is **consumed**. Build one per recipient or per use.
- Every builder call is one host call. For hot paths prefer a single `from_legacy_string`/`from_json` call.

**`§` codes** [RUN for the server side]:
- **`TextComponent::text("§cRed")` sends the `§` literally** as `{"text":"§cRed"}`. Whether the vanilla client then renders it red is client behaviour and **UNVERIFIED**.
- **Do not rely on it.** Use `TextComponent::from_legacy_string("§cRed §lBold")`. It parses on the server into styled children: `{"text":"","extra":[{"text":"Red ","color":"red"},{"text":"Bold","color":"red","bold":true}]}` [RUN]. Use `from_legacy_string_with_code("&cRed", '&')` for `&` codes. Or use the chainable colour APIs.
- **Item custom names lose all styling** on the wire and on disk: they are flattened with `get_text()` [SRC]. A styled custom name shows as plain text. Only a literal `§` inside the text survives, and the client rendering it is UNVERIFIED.
- **Lore keeps its styling on the wire** but becomes plain after a save and reload [SRC].

Sending: `player.send_system_message(text, false)` (chat), `(text, true)` (action bar), `show_title`/`show_subtitle`/`show_actionbar`, `send_title_animation(10, 70, 20)`, `sender.send_message(text)`, `world.broadcast_system_message(text, false)`, `server.broadcast(&str)` (plain).

## 9. Sounds and particles

- **Typed `player.play_sound(..)`, `player.play_sound_at(..)` and `world.play_sound(..)` TRAP** for every sound: `Unknown sound: sound::entityexperienceorbpickup` [RUN].
- `stop_sound(Some(sound), ..)` silently stops everything in the category instead.
- **Always use the string versions** [COMPILED]:

```rust
use pumpkin_plugin_api::{Player, particles::Particle, player::SoundCategory};

pub fn feedback(player: &Player) {
    let pos = player.get_position();
    player.play_custom_sound("minecraft:entity.experience_orb.pickup", SoundCategory::Players, 1.0, 1.0); // only this player
    player.play_custom_sound_at(pos, "minecraft:block.note_block.pling", SoundCategory::Master, 1.0, 2.0);
    player.spawn_particles(Particle::EndRod, pos, 10, (0.2, 0.5, 0.2), 0.01);   // (particle, pos, count: u32, offset, speed)
    let world = player.get_world();
    world.play_custom_sound("minecraft:block.glass.break", SoundCategory::Blocks, pos, 1.0, 1.0);         // everyone in world
    world.spawn_particle(Particle::HappyVillager, pos, (0.5, 0.5, 0.5), 0.0, 10); // NOTE order: (.., offset, speed, count: i32)
}
```

- `SoundCategory::{Master, Music, Records, Weather, Blocks, Hostile, Neutral, Players, Ambient, Voice, Ui}`. It is also reachable as `pumpkin_plugin_api::world::SoundCategory`. Do not confuse it with `command_wit::SoundCategory`.
- Particles that need data (`Dust`, `Block`, `Item`, ...) cannot be given parameters. Use data-less particles.
- Whether an id without `minecraft:` works is UNVERIFIED.

## Common mistakes

- Using `server.execute_command` for gameplay mechanics (`give`, `data merge`, killing a helper mob for a "death drop", ...). Ops see the command feedback in chat, and it depends on game rules such as `doMobLoot`. Drop items with the native container scatter (section 2) instead.
- Placing the temporary drop barrel with `SKIP_BLOCK_ADDED_CALLBACK` (no block entity is created) or removing it with `SKIP_BLOCK_ENTITY_REPLACED_CALLBACK` (the items are not scattered but lost).
- Treating an `ItemStack` from an event or `get_inventory_item` as live, or reusing a stack after passing it to a setter: it was moved. There is no `clone`.
- Identifying custom items by display name or by `get_registry_key() == "minecraft:..."`. Use `has_custom_data`.
- Expecting `get_max_count()` to reflect `max_stack_size`, or a colored custom name to stay colored.
- Giving a recipe a custom-data output and expecting crafted items to carry it.
- Calling `open_gui` while holding the menu-map lock. Setting the allow-flags after `open_gui`. Looking for a `close` method.
- Writing to `ev.clicked_item`/`ev.cursor` in a click handler: it is ignored. Cancelling in a non-blocking click handler.
- Using `require_with_handler_id`, `ArgumentType::Uuid` and the other unimplemented types (trap), or reading an `Item`/`BlockState` argument (always empty).
- Forgetting that `Arg::Players` can be empty or have several players.
- Registering commands under an unregistered permission node, so nobody can run them, not even ops. Using a node without the `WorldInAJar:` prefix.
- Building a `TextComponent` once and sending it to many players: it is consumed by the first send.
- Using typed `play_sound` (plugin dies) instead of `play_custom_sound("minecraft:...")`.
