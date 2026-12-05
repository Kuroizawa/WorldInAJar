# Pumpkin 0.2.2+26.3-26.60 — events and world/entity API reality check (WIT v0.1)

Scope: the pinned checkout at `.reference/pumpkin` (`git describe` = `0.2.2+26.3-26.60`).
All paths below are relative to that checkout root. Ground truth is the source; WIT doc comments
were not trusted. Everything is about the **v0.1** WIT package (`crates/pumpkin-plugin-wit/v0.1`)
and its host (`crates/pumpkin-wasm-host-v0_1`).

Method for "FIRED / NOT FIRED": every event struct in
`crates/pumpkin-core/src/plugin/api/events/**` was searched for outside that directory in
`pumpkin-core`, `pumpkin-world`, `pumpkin-inventory` and the `pumpkin` binary. An event counts as
FIRED only if it is constructed **and** passed to `plugin_manager.fire` / `fire_blocking` (or the
`send_cancellable!` / `send_cancellable_blocking!` macros) on a code path that has callers.
Several events are constructed inside tiny helper functions that nothing calls; those are listed
as NOT FIRED.

Things that were **not** verified are marked "not verified" explicitly. Bedrock-edition packet
handlers (`crates/pumpkin-core/src/net/bedrock/**`) were only skimmed; statements about packet
driven events describe the Java path unless said otherwise. Nothing here was tested at runtime.

---

## 0. Event dispatch model (priority, `blocking`, threads)

### 0.1 Registration

WIT (`crates/pumpkin-plugin-wit/v0.1/context.wit:40`):

```wit
register-event: func(handler-id: u32, event-type: event-type, event-priority: event-priority, blocking: bool);
```

`crates/pumpkin-plugin-wit/v0.1/event.wit:27-33`

```wit
enum event-priority {
    highest,
    high,
    normal,
    low,
    lowest,
}
```

Rust wrapper (`crates/pumpkin-plugin-api/src/events/mod.rs:93-96`, `:122-143`):

```rust
pub trait EventHandler<E: FromIntoEvent> {
    fn handle(&self, server: Server, event: E::Data) -> E::Data;
}

pub fn register_event_handler<
    E: FromIntoEvent + Send + Sync + 'static,
    H: EventHandler<E> + Send + Sync + 'static,
>(&self, handler: H, event_priority: EventPriority, blocking: bool) -> Result<u32>
```

Every event is a unit "marker" struct (e.g. `PlayerJoinEvent`) implementing `FromIntoEvent` with
`type Data = <the WIT record>`. All markers are glob re-exported from
`pumpkin_plugin_api::events` (`crates/pumpkin-plugin-api/src/events/mod.rs:44-55`), so
`use pumpkin_plugin_api::events::PlayerJoinEvent;` works for every one of them.

### 0.2 Priority is ignored

The host converts the WIT priority and stores it on the handler
(`crates/pumpkin-wasm-host-v0_1/src/context.rs:1417-1443`), but **nothing ever reads it**:
`get_priority()` (`crates/pumpkin-core/src/plugin/mod.rs:75`, `:162`) has no callers and handler
lists are never sorted. Handlers are appended in registration order
(`crates/pumpkin-core/src/plugin/api/context.rs:320-343`) and dispatched in that order:

`crates/pumpkin-core/src/plugin/mod.rs:1209-1247`

```rust
async fn fire_dyn(
    &self,
    server: &Arc<Server>,
    event_name: &'static str,
    event: &mut (dyn Payload + Send + Sync),
) {
    let handlers_map = self.handlers.load();
    if handlers_map.is_empty() {
        return;
    }

    let Some(handlers) = handlers_map.get(event_name) else {
        return;
    };

    if handlers.is_empty() {
        return;
    }

    // Process blocking handlers first
    for handler in handlers {
        if handler.is_blocking() {
            handler.handle_blocking_dyn(server, event).await;
        }
    }

    // Run non-blocking handlers concurrently
    let non_blocking: Vec<_> = handlers
        .iter()
        .filter(|h| !h.is_blocking())
        .map(|h| h.handle_dyn(server, event))
        .collect();

    if !non_blocking.is_empty() {
        futures::future::join_all(non_blocking).await;
    }
}

/// Fire an event to all registered handlers synchronously (blocking if handlers exist).
```

Consequences:

- Order = registration order (per event type, across all plugins in load order). `highest..lowest`
  has **no effect** at this tag. (The doc comment on the enum, "Events with lower priority values
  are executed first", `crates/pumpkin-core/src/plugin/api/events/mod.rs:128-131`, describes
  behaviour that is not implemented.)
- All `blocking = true` handlers run first, sequentially, each seeing the previous one's
  modifications. Then all `blocking = false` handlers run concurrently (`join_all`) on the final
  event.

### 0.3 What `blocking` means in the v0.1 host

`crates/pumpkin-wasm-host-v0_1/src/events/mod.rs:316-345`

```rust
impl<E: Payload + ToFromWasmEvent + Clone + 'static> EventHandler<E> for WasmPluginEventHandler {
    fn handle<'a>(&'a self, server: &'a Arc<Server>, event: &'a E) -> BoxFuture<'a, ()> {
        Box::pin(async {
            let pending = Box::new(NotifiedEvent(event.clone()));
            if let Err(error) = self.dispatch(server.clone(), pending).await {
                tracing::error!(handler_id = self.handler_id, %error, "Wasm event handler failed");
            }
        })
    }

    fn handle_blocking<'a>(
        &'a self,
        server: &'a Arc<Server>,
        event: &'a mut E,
    ) -> BoxFuture<'a, ()> {
        Box::pin(async {
            let pending = Box::new(BlockingEvent(event.clone()));
            match self.dispatch(server.clone(), pending).await {
                Ok(updated_event) => {
                    if let Ok(updated_event) = updated_event.downcast::<E>() {
                        *event = *updated_event;
                    }
                }
                Err(error) => {
                    tracing::error!(
                        handler_id = self.handler_id,
                        %error,
                        "Blocking Wasm event handler failed"
                    );
                }
```

- `blocking = true`: the event returned by the guest is converted back
  (`apply_wasm_event` → `from_wasm_event`, `crates/pumpkin-wasm-host-v0_1/src/events/mod.rs:252-269`)
  and **replaces** the server-side event. This is the only way to cancel or modify anything.
- `blocking = false`: the handler gets a clone; whatever it returns is discarded
  (`NotifiedEvent::from_wasm`, `events/mod.rs:235-250`, only cleans up resources). Setting
  `cancelled = true` in a non-blocking handler does nothing.
- **Both kinds are awaited by the firing site.** "Non-blocking" does not mean "fire and forget";
  `fire` awaits `join_all` of the non-blocking handlers before returning. So a slow non-blocking
  handler stalls the caller just as much as a blocking one.
- A blocking handler must return the same event variant, and resources in the record (`player`,
  `%world`, `text-component`) must be handed back: `from_wasm_event` `panic!`s on a different
  variant (`"unexpected event type"`) and `expect`s valid handles (`consume_player`,
  `consume_world`, `events/mod.rs:194-225`). The `pumpkin-plugin-api` wrapper does this for you as
  long as you return the `Data` you were given.

### 0.4 Thread / task model, and whether the tick is blocked

- Each v0.1 plugin has one wasmtime `Store` run in `StoreMode::Sequential`
  (`crates/pumpkin-wasm-host/src/runtime.rs:109`, `:223`). Guest calls are queued to a per-store
  driver task and admitted one root call chain at a time (`Semaphore::new(1)`,
  `crates/pumpkin-plugin-runtime/src/chain.rs:34-43`; `call_guest`,
  `crates/pumpkin-plugin-runtime/src/executor.rs:673-728`). So **handlers of one plugin never run
  in parallel**; concurrent events queue up behind each other.
- `fire_blocking` (used by the large majority of gameplay events) is a synchronous call that
  blocks the calling thread on the tokio runtime until all handlers have returned:

`crates/pumpkin-core/src/plugin/mod.rs:1257-1288`

```rust
fn fire_blocking_dyn(
    &self,
    server: &Arc<Server>,
    event_name: &'static str,
    event: &mut (dyn Payload + Send + Sync),
) {
    let handlers_map = self.handlers.load();
    if handlers_map.is_empty() {
        return;
    }

    let Some(handlers) = handlers_map.get(event_name) else {
        return;
    };

    if handlers.is_empty() {
        return;
    }

    if tokio::runtime::Handle::try_current().is_ok() {
        tokio::task::block_in_place(|| {
            server
                .runtime
                .block_on(self.fire_dyn(server, event_name, event));
        });
    } else {
        server
            .runtime
            .block_on(self.fire_dyn(server, event_name, event));
    }
}

```

- The callers are the tick thread and the rayon "Simulation" pool. The server tick runs
  `self.simulation_pool.install(...)` (`crates/pumpkin-core/src/server/mod.rs:1228-1242`); inbound
  play packets are processed inside the tick, per player, on that pool
  (`players.par_iter().for_each(|player| player.process_inbound_packets())`,
  `server/mod.rs:1259-1262`); worlds tick in parallel (`worlds.par_iter()`, `server/mod.rs:1286-1289`).
- Therefore: **yes, the tick is blocked while a handler runs** for every `fire_blocking` event
  (interact, block place/break, inventory click, move, block physics, fluid flow, hopper moves,
  entity damage, tick start/end, packet events, ...). A slow handler directly costs TPS. Events
  that use async `fire(...).await` (join, leave, change-world, respawn, chunk-send, world
  load/save/unload, server-load) run on tokio tasks and only delay that task.
- Host imports called from inside a handler that mutate the world (`world.set-block-state`,
  `spawn-entity`, `player.teleport`, `server.create-world`, ...) are executed with `pump_blocking`
  = one `tokio::spawn_blocking` hop per call while the store keeps servicing re-entrant events
  (`crates/pumpkin-plugin-runtime/src/executor.rs:864-896`). Events fired by such a call back
  into the same plugin are delivered re-entrantly (depth limit 64,
  `crates/pumpkin-plugin-runtime/src/chain.rs:12`).

### 0.5 The cancellable macros

`send_cancellable!` = `plugin_manager.fire(..).await` + branch on `event.cancelled()`;
`send_cancellable_blocking!` = `plugin_manager.fire_blocking(..)` + same branch
(`crates/pumpkin-macros/src/lib.rs:105-183`, `:187-262`). `'after` runs when not cancelled,
`'cancelled` when cancelled.

---

## PART 1 — Events

Format per event: (a) WIT record, (b) marker type, (c) fired?, (d) cancel / fields applied back,
(e) quirks. "Fields applied back" means: fields the server code reads from the event *after*
firing. Everything else in the record is informational even for blocking handlers.

### 1.1 Player lifecycle

#### player-join

(a) `crates/pumpkin-plugin-wit/v0.1/event.wit:35-39`

```wit
record player-join-event-data {
    player: player,
    join-message: text-component,
    cancelled: bool
}
```

(b) `pumpkin_plugin_api::events::PlayerJoinEvent` (re-exported from `events::player`; `crates/pumpkin-plugin-api/src/events/player/player_join.rs:9`)

(c) **FIRED.** Async `fire`, at the end of the spawn sequence, after the player is already in the
world and has been sent chunks/info: `crates/pumpkin-core/src/world/mod.rs:3993-4001`
(`spawn_java_player`) and `world/mod.rs:3431-3436` (the other, non-Java spawn path).

(d) Cancel **does not prevent the join**. It only suppresses the broadcast and the console log:

`crates/pumpkin-core/src/world/mod.rs:3993-4001`

```rust
let mut event = PlayerJoinEvent::new(player.clone(), msg_comp);

server.plugin_manager.fire(server, &mut event).await;

if !event.cancelled {
    self.broadcast_system_message(&event.join_message, false);
    // TODO: Switch to structured logging, e.g. info!(player = %name, "connected")
    info!("{}", event.join_message.to_pretty_console());
}
```

Applied back: `join-message` (blocking handler can replace it), `cancelled`.

(e) To reject a player use `player-login`. `get-world` on the player at this point is the world
chosen from the saved `Dimension` (see Part 2 §2.1: always a default world, never a custom one).

#### player-leave

(a) `crates/pumpkin-plugin-wit/v0.1/event.wit:41-45`

```wit
record player-leave-event-data {
    player: player,
    leave-message: text-component,
    cancelled: bool
}
```

(b) `pumpkin_plugin_api::events::PlayerLeaveEvent` (re-exported from `events::player`; `crates/pumpkin-plugin-api/src/events/player/player_leave.rs:9`)

(c) **FIRED** from `World::remove_player(player, fire_event = true)`
(`crates/pumpkin-core/src/world/mod.rs:5155-5173`), called with `true` only on disconnect
(`crates/pumpkin-core/src/entity/player.rs:1446`). World changes call it with `false`
(`entity/player.rs:4620`, `world/mod.rs:4353`), so leave does not fire on world switch.

(d) Not preventable. Cancel only suppresses the leave message. Applied back: `leave-message`.

(e) Fired after the player has already been removed from `world.players` and removal packets
were broadcast. The message is sent only to players of the world the player was in
(`for player in self.players.load().iter()`), not server-wide.

#### player-login

(a) `crates/pumpkin-plugin-wit/v0.1/event.wit:47-51`

```wit
record player-login-event-data {
    player: player,
    kick-message: text-component,
    cancelled: bool
}
```

(b) `pumpkin_plugin_api::events::PlayerLoginEvent` (re-exported from `events::player`; `crates/pumpkin-plugin-api/src/events/player/player_login.rs:9`)

(c) **FIRED** (`send_cancellable_blocking!`) in the server's add-player path,
`crates/pumpkin-core/src/server/mod.rs:750-793`, after the `Player` object has been built and the
target world chosen, before the player is admitted/spawned.

(d) **Cancel works**: `'cancelled: { player.kick(DisconnectReason::Kicked, &event.kick_message); None }`
(`server/mod.rs:789-792`). Applied back: `kick-message`.

(e) Default kick message is the literal `"You have been kicked from the server"`.

#### player-move

(a) `crates/pumpkin-plugin-wit/v0.1/event.wit:73-78`

```wit
record player-move-event-data {
    player: player,
    from-position: position,
    to-position: position,
    cancelled: bool
}
```

(b) `pumpkin_plugin_api::events::PlayerMoveEvent` (re-exported from `events::player`; `crates/pumpkin-plugin-api/src/events/player/player_move.rs:9`)

(c) **FIRED** (`send_cancellable_blocking!`) for client movement packets when the position
changed: `crates/pumpkin-core/src/entity/player/client_move.rs:245-265` (`if let Some(pos) = target && pos != last_pos`).

(d) **Cancel works**: `self.reject_client_move()` (snap back) and `ClientMoveOutcome::Rejected`.
Applied back: `to-position` (`target = Some(event.to)`), so a blocking handler can redirect the move.

(e) Does **not** fire for rotation-only packets, for passengers (`entity.has_vehicle()` returns
early), or (per the surrounding code) while the move is otherwise ignored/rejected earlier in
the function. No yaw/pitch in the record. It fires for every position packet (up to 20/s per
player) on the tick path — keep the handler trivial, or do not register it at all and poll
positions from a scheduled task instead.

#### player-teleport

(a) `crates/pumpkin-plugin-wit/v0.1/event.wit:80-85`

```wit
record player-teleport-event-data {
    player: player,
    from-position: position,
    to-position: position,
    cancelled: bool
}
```

(b) `pumpkin_plugin_api::events::PlayerTeleportEvent` (re-exported from `events::player`; `crates/pumpkin-plugin-api/src/events/player/player_teleport.rs:9`)

(c) **FIRED** (`fire_blocking`) inside `Player::request_teleport`,
`crates/pumpkin-core/src/entity/player.rs:4730-4748`. That function is the single choke point for
server-initiated position sets: same-world `teleport` (`entity/player.rs:7656-7661`), the end of
`teleport_world` (`entity/player.rs:4714`), respawn (`world/mod.rs:4494`), initial spawn
(`world/mod.rs:3607`), spectate / teleport-to-entity packets.

(d) **Cancel works** (`if event.cancelled { return; }`) — but see quirks. **`to-position` is not
applied back**: the code continues with the original `position` argument, not `event.to`.

(e) Quirks:
- No world in the record; `from` is the entity's current position, which after a world change is
  already the *new* position (`teleport_world` does `set_pos(position)` before calling
  `request_teleport`), so cross-world teleports show `from == to`.
- Cancelling the teleport at the end of a world change or respawn leaves the client without the
  position packet it is waiting for. Do not cancel those; cancel `player-change-world` instead.
- Also fires for the very first spawn on join.

#### player-change-world (pre, cancellable) / player-changed-world (post)

(a) `crates/pumpkin-plugin-wit/v0.1/event.wit:87-95`

```wit
record player-change-world-event-data {
    player: player,
    previous-world: %world,
    new-world: %world,
    position: position,
    yaw: f32,
    pitch: f32,
    cancelled: bool
}
```

`crates/pumpkin-plugin-wit/v0.1/event.wit:1001-1006`

```wit
record player-changed-world-event-data {
    player: player,
    from-world: %world,
    to-world: %world,
    cancelled: bool
}
```

(b) `pumpkin_plugin_api::events::PlayerChangeWorldEvent` (re-exported from `events::player`; `crates/pumpkin-plugin-api/src/events/player/player_change_world.rs:9`) and `pumpkin_plugin_api::events::PlayerChangedWorldEvent` (re-exported from `events::player`; `crates/pumpkin-plugin-api/src/events/player/player_changed_world.rs:6`)

(c) `player-change-world`: **FIRED** in two places.
1. `Player::teleport_world` (`send_cancellable!`, async) — `crates/pumpkin-core/src/entity/player.rs:4600-4610`.
   Reached from `player.teleport-world`, from `player.teleport` with a different world, and from
   portals.
2. Cross-dimension respawn — `crates/pumpkin-core/src/world/mod.rs:4321-4372`.

`player-changed-world`: **FIRED** only at the end of `teleport_world`
(`entity/player.rs:4716-4722`), *not* after a cross-dimension respawn.

(d) `player-change-world`: **cancel works** (the whole `'after` block is skipped; for respawn the
player then respawns in the current world). Applied back: `new-world`, `position`, `yaw`, `pitch`
(all four are re-read from the event in both sites), so a blocking handler can redirect the
destination. `player-changed-world`: `cancelled` is ignored (nothing reads it).

(e) `teleport_world` has no same-world shortcut: if called with the player's current world it
still removes/re-adds the player and sends a `CRespawn` packet.

#### player-respawn

(a) `crates/pumpkin-plugin-wit/v0.1/event.wit:97-105`

```wit
record player-respawn-event-data {
    player: player,
    previous-world: %world,
    respawned-world: %world,
    position: position,
    yaw: f32,
    pitch: f32,
    alive: bool
}
```

(b) `pumpkin_plugin_api::events::PlayerRespawnEvent` (re-exported from `events::player`; `crates/pumpkin-plugin-api/src/events/player/player_respawn.rs:10`)

(c) **FIRED** (async `fire`) in `World::respawn_player`, `crates/pumpkin-core/src/world/mod.rs:4388-4405`,
just before the `CRespawn` packet. `alive` is `false` for a death respawn (`Player::respawn` →
`respawn_player(self, false)`, `entity/player.rs:5314-5315`).

(d) Not cancellable (no `cancelled` field) and **nothing is applied back** — the event is a
temporary (`&mut PlayerRespawnEvent::new(..)`) whose fields are never read afterwards. To change
where the player respawns use `player-spawn-location` (position) and, for cross-dimension
respawns only, `player-change-world` (world).

(e) See Part 2 §2.5 for how the respawn world is chosen (by *dimension*, not by world).

#### player-spawn-location

(a) `crates/pumpkin-plugin-wit/v0.1/event.wit:1240-1244`

```wit
record player-spawn-location-event-data {
    player: player,
    spawn-pos: position,
    cancelled: bool
}
```

(b) `pumpkin_plugin_api::events::PlayerSpawnLocationEvent` (re-exported from `events::player`; `crates/pumpkin-plugin-api/src/events/player/player_spawn_location.rs:6`)

(c) **FIRED** (async `fire`) — but **only during respawn** (`World::respawn_player`,
`crates/pumpkin-core/src/world/mod.rs:4293-4300`), not on the initial join spawn.

(d) Applied back: `spawn-pos` (`let position = spawn_loc_event.spawn_pos;`). `cancelled` is ignored.

(e) This is the only working hook to choose the respawn coordinates from a plugin
(`player.set-respawn-location` is a dead store, see Part 2 §2.8).

#### player-spawn-change

(a) `crates/pumpkin-plugin-wit/v0.1/event.wit:1140-1145`

```wit
record player-spawn-change-event-data {
    player: player,
    new-spawn: option<block-pos>,
    forced: bool,
    cancelled: bool
}
```

(b) `pumpkin_plugin_api::events::PlayerSpawnChangeEvent` (re-exported from `events::player`; `crates/pumpkin-plugin-api/src/events/player/player_spawn_change.rs:6`)

(c) **FIRED** (`fire_blocking`) when the player's respawn point is set (the function that stores
`respawn_point`; used by beds/anchors/`/spawnpoint` — callers not enumerated):
`crates/pumpkin-core/src/entity/player.rs:2104-2121`.

(d) **Cancel works** (`return false`). Applied back: `new-spawn` (if `Some`).

(e) No dimension/world in the record; `forced` is informational.

#### player-death

(a) `crates/pumpkin-plugin-wit/v0.1/event.wit:417-423`

```wit
record player-death-event-data {
    player: player,
    death-message: text-component,
    dropped-exp: s32,
    keep-inventory: bool,
    cancelled: bool
}
```

(b) `pumpkin_plugin_api::events::PlayerDeathEvent` (re-exported from `events::entity`; `crates/pumpkin-plugin-api/src/events/entity/entity_death.rs:26`) (note: lives in `events::entity`, file `entity/entity_death.rs`)

(c) **FIRED** (`fire_blocking`) in the death-message path,
`crates/pumpkin-core/src/entity/living.rs:2695-2705`.

(d) Applied back: `death-message` only. `cancelled = true` makes the function `return` before
`player.handle_killed(..)` and before the death broadcast — it does **not** undo the death (health
is already ≤ 0 when this runs, see `living.rs:3944-3955`). `dropped-exp` is always passed as `0`
and never read; `keep-inventory` is never read (inventory keeping is decided by the global
`keep_inventory` game rule, `entity/player.rs:5493`).

(e) Treat as "observe + rewrite message". Cancelling leaves the player dead without the normal
death handling; consequences not verified.

#### player-toggle-sneak

(a) `crates/pumpkin-plugin-wit/v0.1/event.wit:188-192`

```wit
record player-toggle-sneak-event-data {
    player: player,
    is-sneaking: bool,
    cancelled: bool
}
```

(b) `pumpkin_plugin_api::events::PlayerToggleSneakEvent` (re-exported from `events::player`; `crates/pumpkin-plugin-api/src/events/player/player_toggle_sneak.rs:6`)

(c) **FIRED** (`send_cancellable_blocking!`) from the player-input packet when the sneak bit
differs from the entity state: `crates/pumpkin-core/src/entity/player/client_move.rs:84-95`.

(d) **Cancel works** server-side (state not changed). Applied back: `is-sneaking`.

(e) A `player-input` event fires first (`client_move.rs:64-70`); cancelling that also prevents
sneak processing. The client's own pose prediction is not corrected on cancel. Note the
`SInteract` handler also sets the sneaking flag directly from the packet without an event
(`net/java/play/interact.rs:20-22`).

#### player-gamemode-change

(a) `crates/pumpkin-plugin-wit/v0.1/event.wit:124-129`

```wit
record player-gamemode-change-event-data {
    player: player,
    previous-gamemode: game-mode,
    new-gamemode: game-mode,
    cancelled: bool
}
```

(b) `pumpkin_plugin_api::events::PlayerGamemodeChangeEvent` (re-exported from `events::player`; `crates/pumpkin-plugin-api/src/events/player/player_gamemode_change.rs:9`)

(c) **FIRED** (`fire_blocking`) in `Player::set_gamemode`,
`crates/pumpkin-core/src/entity/player.rs:5544-5555`; the plugin API (`player.set-gamemode`)
goes through it (other callers not enumerated).

(d) **Cancel works** (`return false`). Applied back: `new-gamemode`.

(e) Does not fire when the new mode equals the current one (early return above the event).

### 1.2 Player interaction

#### player-interact

(a) `crates/pumpkin-plugin-wit/v0.1/event.wit:173-178`

```wit
enum interact-action {
    left-click-block,
    left-click-air,
    right-click-air,
    right-click-block,
}
```

`crates/pumpkin-plugin-wit/v0.1/event.wit:180-186`

```wit
record player-interact-event-data {
    player: player,
    action: interact-action,
    clicked-pos: option<block-pos>,
    block: string,
    cancelled: bool
}
```

(b) `pumpkin_plugin_api::events::PlayerInteractEvent` (re-exported from `events::player`; `crates/pumpkin-plugin-api/src/events/player/player_interact.rs:6`); the action enum is re-exported as
`pumpkin_plugin_api::events::InteractAction`.

(c) **FIRED** (`fire_blocking`) from four Java packet handlers:

| Packet | Site | `action` | `clicked-pos` / `block` |
|---|---|---|---|
| `SUseItemOn` (right-click on a block) | `crates/pumpkin-core/src/net/java/play/use_item_on.rs:87-105` (spectator variant `:43-61`) | `right-click-block` | the clicked block's position and block |
| `SUseItem` (use item, any target) | `crates/pumpkin-core/src/net/java/play/use_item.rs:52-82` | `right-click-air` if a 4.5-block server ray-trace misses, else `right-click-block` | ray-traced block (not from the packet) |
| `SSwingArm` | `crates/pumpkin-core/src/net/java/play/swing_arm.rs:39-52` | `left-click-air` only when the ray-trace misses | `none` / `air` |
| `SPlayerAction::StartedDigging` | `crates/pumpkin-core/src/net/java/play/player_action.rs:33-50` | `left-click-block` | the dug block |

(d) **Cancel works**:
- `right-click-block` via `SUseItemOn`: block use, item use-on and block placement are all
  skipped and the block is resent to the client (`use_item_on.rs:97-104`).
- `SUseItem`: the item's `on_use` is skipped (`use_item.rs:75-82`).
- `left-click-block`: digging is not started and the block is resent (`player_action.rs:40-49`);
  `block-damage` is not fired.
- `left-click-air`: only the swing animation broadcast is skipped.

Applied back: only `cancelled`. Changing `action`/`clicked-pos`/`block` has no effect.

(e) Quirks — important for porting `PlayerInteractEvent` logic:
- **No hand, no clicked face, no item, no cursor position** in the record. The hand and face
  exist in the packet (`use_item_on.rs:29-35`) but are not copied into the event. Read the item
  with `player.get-inventory().get-item-in-hand(..)`, but you cannot tell which hand triggered
  the event.
- `block` is the bare registry name **without** `minecraft:` (`block: self.block.name.to_string()`,
  `crates/pumpkin-wasm-host-v0_1/src/events/player.rs:770`), unlike `block-break`/`block-place`
  which use `minecraft:<name>`. For air clicks it is `"air"`.
- **Fires more than once per physical click.** The server fires once per packet and the vanilla
  client sends one `SUseItemOn` per hand (main, then off-hand if the main-hand use did not
  consume) and additionally `SUseItem` for a non-empty hand when the block interaction passed.
  The `SUseItem` handler ray-traces and reports `right-click-block` again. Expect 1–4 events per
  right-click on a block; de-duplicate per player per tick. (The client-side packet sequence is
  vanilla protocol behaviour, not something in this repository.)
- **Empty hand:** right-click on a block still fires (the `SUseItemOn` path does not look at the
  held item before firing). Right-click in the air with an empty hand does not fire, because the
  client sends no packet (vanilla behaviour); `right-click-air` therefore needs an item in hand.
- `left-click-block` fires once at dig start only, not on finish/abort. In creative that is also
  the break.
- A `player-item-consume` event is fired first in the `SUseItem` path for **every** item use,
  not only food (`use_item.rs:27-36`); cancelling it also prevents the interact event.
- `left-click-air` relies on a server ray-trace; swinging while looking at a block within
  4.5 blocks produces no interact event from `SSwingArm`.

#### player-interact-entity

(a) `crates/pumpkin-plugin-wit/v0.1/event.wit:167-171`

```wit
enum entity-interaction-action {
    interact,
    attack,
    interact-at,
}
```

`crates/pumpkin-plugin-wit/v0.1/event.wit:376-382`

```wit
record player-interact-entity-event-data {
    player: player,
    entity-id: s32,
    action: entity-interaction-action,
    sneaking: bool,
    cancelled: bool
}
```

(b) `pumpkin_plugin_api::events::PlayerInteractEntityEvent` (re-exported from `events::player`; `crates/pumpkin-plugin-api/src/events/player/player_interact_entity.rs:6`)

(c) **FIRED** (`send_cancellable_blocking!`) from `SInteract` when the target entity exists:
`crates/pumpkin-core/src/net/java/play/interact.rs:45-52`. Covers attack, interact and
interact-at. Not fired for spectators (camera attach returns first, `interact.rs:40-44`) or when
out of reach.

(d) **Cancel works** (attack and interaction are both inside `'after`). Applied back: `action`
(the code matches on `event.action`) and the target (re-resolved from `entity-id`,
`crates/pumpkin-wasm-host-v0_1/src/events/player.rs:903-918`).

(e) No hand and no hit position in the record (`target_position` is dropped to `None` when a
blocking handler returns). The vanilla client sends both `interact-at` and `interact` for one
right-click, so expect two events (client behaviour, not from this repo). If the entity id is
unknown, `player-interact-unknown-entity` fires instead (`interact.rs:168-183`). This is the
event to use for `interaction` entities and display-entity based UI.

#### player-drop-item

(a) `crates/pumpkin-plugin-wit/v0.1/event.wit:928-933`

```wit
record player-drop-item-event-data {
    player: player,
    item-name: string,
    count: u8,
    cancelled: bool
}
```

(b) `pumpkin_plugin_api::events::PlayerDropItemEvent` (re-exported from `events::player`; `crates/pumpkin-plugin-api/src/events/player/player_drop_item.rs:5`)

(c) **FIRED** (`fire_blocking`) in `Player::drop_held_item`,
`crates/pumpkin-core/src/entity/player.rs:5788-5803`, i.e. only for the **Q / Ctrl+Q key on the
held hotbar item** (`SPlayerAction` drop, `net/java/play/player_action.rs:259`, `:262`).

(d) **Cancel works** (`return` before the stack is decremented). Applied back: only `cancelled`.

(e) Does **not** fire for drops made from an inventory screen (click outside the window, Q over a
slot); those are `inventory-click` with `click-type = drop / control-drop` or `slot = -999`
(the screen handler calls `player.drop_item` directly,
`crates/pumpkin-inventory/src/screen_handler.rs:958`, `:965`). The item is identified only by
name + count (no components/NBT). On cancel no inventory resync is sent from this function
(client desync not verified).

#### player-item-held

(a) `crates/pumpkin-plugin-wit/v0.1/event.wit:112-117`

```wit
record player-item-held-event-data {
    player: player,
    previous-slot: u8,
    new-slot: u8,
    cancelled: bool
}
```

(b) `pumpkin_plugin_api::events::PlayerItemHeldEvent` (re-exported from `events::player`; `crates/pumpkin-plugin-api/src/events/player/item_held.rs:9`)

(c) **FIRED** (`fire_blocking`) on the hotbar-select packet:
`crates/pumpkin-core/src/net/java/play/set_held_item.rs:17-22`.

(d) **Cancel works**; the client is sent `CSetSelectedSlot(previous_slot)`. `new-slot` is not
applied back (the packet's slot is used).

(e) Slots are 0–8.

#### player-swap-hands

(a) `crates/pumpkin-plugin-wit/v0.1/event.wit:1154-1157`

```wit
record player-swap-hands-event-data {
    player: player,
    cancelled: bool
}
```

(b) `pumpkin_plugin_api::events::PlayerSwapHandsEvent` (re-exported from `events::player`; `crates/pumpkin-plugin-api/src/events/player/player_swap_hands.rs:6`) (core struct is `PlayerSwapHandItemsEvent`)

(c) **FIRED** (`fire_blocking`) in `Player::swap_item`,
`crates/pumpkin-core/src/entity/player.rs:5826-5835` (F key, `player_action.rs:278`).

(d) **Cancel works** server-side (`return` before the swap). No resync is sent on cancel.

(e) No item info in the record.

#### player-bed-enter / player-bed-leave

(a) `crates/pumpkin-plugin-wit/v0.1/event.wit:935-939`

```wit
record player-bed-enter-event-data {
    player: player,
    bed-pos: block-pos,
    cancelled: bool
}
```

`crates/pumpkin-plugin-wit/v0.1/event.wit:941-944`

```wit
record player-bed-leave-event-data {
    player: player,
    bed-pos: block-pos
}
```

(b) `pumpkin_plugin_api::events::PlayerBedEnterEvent` (re-exported from `events::player`; `crates/pumpkin-plugin-api/src/events/player/player_bed.rs:7`), `pumpkin_plugin_api::events::PlayerBedLeaveEvent` (re-exported from `events::player`; `crates/pumpkin-plugin-api/src/events/player/player_bed.rs:25`)

(c) Enter: **FIRED** (`fire_blocking`) after the bed's own checks, right before
`player.sleep(..)`: `crates/pumpkin-core/src/block/blocks/bed.rs:357-367` (and
`block/blocks/straw_bed.rs:334`). Leave: **FIRED** in `Player::wake_up`,
`crates/pumpkin-core/src/entity/player.rs:2599-2608`.

(d) Enter: **cancel works** (returns `SuccessServer` without sleeping). Leave: not cancellable.

(e) Whether the respawn point is set before or after the enter event was not verified.

### 1.3 Blocks

#### block-place (and block-can-build)

(a) `crates/pumpkin-plugin-wit/v0.1/event.wit:274-281`

```wit
record block-place-event-data {
    player: player,
    block-placed: string,
    block-placed-against: string,
    block-pos: block-pos,
    can-build: bool,
    cancelled: bool
}
```

`crates/pumpkin-plugin-wit/v0.1/event.wit:256-262`

```wit
record block-can-build-event-data {
    block-to-build: string,
    buildable: bool,
    player: player,
    block: string,
    cancelled: bool
}
```

(b) `pumpkin_plugin_api::events::BlockPlaceEvent` (re-exported from `events::block`; `crates/pumpkin-plugin-api/src/events/block/block_place.rs:10`), `pumpkin_plugin_api::events::BlockCanBuildEvent` (re-exported from `events::block`; `crates/pumpkin-plugin-api/src/events/block/block_can_build.rs:10`)

(c) **FIRED** (`fire_blocking`) in `BlockRegistry::place_block`:
`block-can-build` first, then `block-place` — `crates/pumpkin-core/src/block/registry.rs:840-862`.
Only reached from player block placement (`net/java/play/use_item_on.rs:340`, Bedrock
`net/bedrock/play/inventory_action.rs:264`).

(d) **Cancel works** for both: `return Ok(None)` before `world.set_block_state(..)`; the item is
not consumed (`use_item_on.rs:199-205`). `block-can-build`: `buildable = false` also blocks.
Applied back from `block-place`: nothing but `cancelled` (the position/state used are the local
variables). No explicit block resend on cancel in this function.

(e) What the record gives you:
- `block-placed`: `minecraft:<name>` of the block being placed (block, not state — no
  orientation/properties).
- `block-placed-against`: `minecraft:<name>` of the clicked block.
- `block-pos`: the **final placed position** (after replace-clicked / offset-by-face resolution).
- `can-build`: always `true`.
- **Not available:** the against-block position, the clicked face, the hand, the item stack.
  (The item can be read from the player's hands; the hand is unknown.)
- Fires only for the block set by `place_block` itself. Anything a block's own placed-callback
  sets (e.g. the other half of beds/doors — not traced), bucket placement, pistons, fluids,
  falling blocks, and plugin/command `set_block_state` do not fire `block-place`;
  `block-multi-place` is never fired.
- `player-interact (right-click-block)` fires earlier for the same packet.

#### block-break

(a) `crates/pumpkin-plugin-wit/v0.1/event.wit:239-246`

```wit
record block-break-event-data {
    player: option<player>,
    block: string,
    block-pos: block-pos,
    exp: u32,
    should-drop: bool,
    cancelled: bool
}
```

(b) `pumpkin_plugin_api::events::BlockBreakEvent` (re-exported from `events::block`; `crates/pumpkin-plugin-api/src/events/block/block_break.rs:10`)

(c) **FIRED** (`fire_blocking`) in `World::break_block`,
`crates/pumpkin-core/src/world/mod.rs:5733-5744`. That function is used for player mining
(`net/java/play/player_action.rs:93`, `:125`, `:227`) **and** for roughly 70 non-player call
sites (fluids washing blocks away, pistons, unsupported plants/rails/redstone, `/setblock` and
`/fill` destroy modes, bed/door other halves, mobs eating grass, ...).

(d) **Cancel works** (`return None`, nothing changes). Applied back: `should-drop` —

`crates/pumpkin-core/src/world/mod.rs:5745-5751`

```rust
}

if event.drop {
    flags.remove(BlockFlags::SKIP_DROPS);
} else {
    flags.insert(BlockFlags::SKIP_DROPS);
}
```

so a blocking handler can force or suppress loot drops. `exp` is always `0` and never read;
`block`/`block-pos` are not applied back.

(e) Quirks:
- `player` is `none` for all non-player breaks — you can and must filter on it.
- `block` is `minecraft:<name>` (no state). Read the state with `world.get-block-state-id` in the
  handler; the block is still there when the event fires.
- No world in the record. With a player use `player.get-world()`; for `player = none` the world
  is **unknown**.
- Explosions do **not** go through `break_block` (see block-explode), nor does anything that
  calls `set_block_state(.., AIR, ..)` directly (enderman pickup, plugin API, most commands).
- You cannot replace the drop list; only on/off. Individual drops surface as `item-spawn`
  (`World::drop_stack`), which is cancellable.
- In creative the break happens at `StartedDigging`; `player-interact(left-click-block)` and
  `block-damage` fire first.
- After a cancelled player break the creative path resyncs the block to the client
  (`player_action.rs:103`); other paths not verified.

#### block-multi-place

(a) `crates/pumpkin-plugin-wit/v0.1/event.wit:1454-1459`

```wit
record block-multi-place-event-data {
    player: player,
    target-world: %world,
    placed-blocks: list<tuple<block-pos, u16>>,
    cancelled: bool
}
```

(b) `pumpkin_plugin_api::events::BlockMultiPlaceEvent` (re-exported from `events::block`; `crates/pumpkin-plugin-api/src/events/block/block_multi_place.rs:6`)

(c) **NOT FIRED.** `BlockMultiPlaceEvent` has no reference outside its definition and the host
converter.

#### block-damage

(a) `crates/pumpkin-plugin-wit/v0.1/event.wit:1273-1278`

```wit
record block-damage-event-data {
    player: player,
    block-pos: block-pos,
    insta-break: bool,
    cancelled: bool
}
```

(b) `pumpkin_plugin_api::events::BlockDamageEvent` (re-exported from `events::block`; `crates/pumpkin-plugin-api/src/events/block/block_damage.rs:5`)

(c) **FIRED** (`fire_blocking`) at dig start, after `player-interact(left-click-block)`:
`crates/pumpkin-core/src/net/java/play/player_action.rs:51-64`.

(d) **Cancel works** (digging does not start). No block resend on this branch.

(e) `insta-break` is always `false`. No block name/item in the record. Fires once per dig start,
not per damage tick.

#### block-explode / entity-explode

(a) `crates/pumpkin-plugin-wit/v0.1/event.wit:1307-1311`

```wit
record block-explode-event-data {
    block-pos: block-pos,
    yield-rate: f32,
    cancelled: bool
}
```

`crates/pumpkin-plugin-wit/v0.1/event.wit:478-483`

```wit
record entity-explode-event-data {
    entity-id: s32,
    position: position,
    yield-rate: f32,
    cancelled: bool
}
```

(b) `pumpkin_plugin_api::events::BlockExplodeEvent` (re-exported from `events::block`; `crates/pumpkin-plugin-api/src/events/block/block_explode.rs:5`), `pumpkin_plugin_api::events::EntityExplodeEvent` (re-exported from `events::entity`; `crates/pumpkin-plugin-api/src/events/entity/entity_explode.rs:6`)

(c) Both **FIRED** (`fire_blocking`), once per explosion:
- `entity-explode` first, in `World::run_explosion`, `crates/pumpkin-core/src/world/mod.rs:4138-4147`
  — for **every** explosion regardless of source.
- `block-explode` inside `Explosion::explode` when the interaction destroys blocks,
  `crates/pumpkin-core/src/world/explosion.rs:531-546`.

(d) **Cancel works**: `entity-explode` cancels the whole explosion (no damage, no blocks, no
packet); `block-explode` cancels block destruction only (`return 0`). Nothing else is applied back.

(e) Both are nearly information-free:
- `entity-explode.entity-id` is hard-coded `0`; no source entity, no world.
- `block-explode.block-pos` is the floored explosion centre; `yield-rate` is `1/power`.
- **No block list** in either event; you cannot remove individual blocks from the explosion or
  learn which blocks will be destroyed. No world in either record.
- To protect a region you can only cancel explosions by centre position (and cannot tell which
  world it is in).

#### block-piston-extend / block-piston-retract

(a) `crates/pumpkin-plugin-wit/v0.1/event.wit:1319-1323`

```wit
record block-piston-extend-event-data {
    block-pos: block-pos,
    direction: string,
    cancelled: bool
}
```

`crates/pumpkin-plugin-wit/v0.1/event.wit:1325-1329`

```wit
record block-piston-retract-event-data {
    block-pos: block-pos,
    direction: string,
    cancelled: bool
}
```

(b) `pumpkin_plugin_api::events::BlockPistonExtendEvent` (re-exported from `events::block`; `crates/pumpkin-plugin-api/src/events/block/block_piston.rs:7`), `pumpkin_plugin_api::events::BlockPistonRetractEvent` (re-exported from `events::block`; `crates/pumpkin-plugin-api/src/events/block/block_piston.rs:25`)

(c) **FIRED** (`fire_blocking`): `crates/pumpkin-core/src/block/blocks/piston/piston.rs:138-148`
(extend), `:176-186` (retract).

(d) **Cancel works** (`return false` before `move_piston`).

(e) `direction` is the Rust `Debug` string of the facing (`format!("{dir:?}")`). No list of
moved blocks, no sticky flag, no world.

#### block-from-to (fluid flow)

(a) `crates/pumpkin-plugin-wit/v0.1/event.wit:1285-1289`

```wit
record block-from-to-event-data {
    from-pos: block-pos,
    to-pos: block-pos,
    cancelled: bool
}
```

(b) `pumpkin_plugin_api::events::BlockFromToEvent` (re-exported from `events::block`; `crates/pumpkin-plugin-api/src/events/block/block_from_to.rs:5`)

(c) **FIRED** (`fire_blocking`) when a flowing fluid is about to be written into a position:
`crates/pumpkin-core/src/block/fluid/flowing_trait.rs:343-353`.

(d) **Cancel works** for the fluid write (`return` before `set_block_state`) — but a non-fluid
block at the destination has **already been broken** by `world.break_block(..)` a few lines
earlier (`flowing_trait.rs:336-340`), so cancelling does not save washed-away torches etc. (cancel
`block-break` with `player = none` for that).

(e) **`from-pos == to-pos`** — both are the destination (`BlockFromToEvent::new(*pos, *pos, &Block::WATER)`);
the source position is not available. The core event's block is hard-coded to water even for
lava (not exposed in WIT anyway). No world. Very hot path.

#### block-physics

(a) `crates/pumpkin-plugin-wit/v0.1/event.wit:1313-1317`

```wit
record block-physics-event-data {
    block-pos: block-pos,
    changed-pos: block-pos,
    cancelled: bool
}
```

(b) `pumpkin_plugin_api::events::BlockPhysicsEvent` (re-exported from `events::block`; `crates/pumpkin-plugin-api/src/events/block/block_physics.rs:5`)

(c) **FIRED** (`fire_blocking`) for **every neighbour update**:
`crates/pumpkin-core/src/world/mod.rs:6505-6514` (`execute_neighbor_update`).

(d) **Cancel works** (the block's and fluid's `on_neighbor_update` are skipped).

(e) Extremely hot. `block-pos` = block being updated, `changed-pos` = source. No world, no block
names. Registering a handler makes every neighbour update synchronously round-trip into WASM —
avoid unless strictly required.

#### block-burn

(a) `crates/pumpkin-plugin-wit/v0.1/event.wit:248-254`

```wit
record block-burn-event-data {
    igniting-block: string,
    block: string,
    block-pos: block-pos,
    target-world: %world,
    cancelled: bool
}
```

(b) `pumpkin_plugin_api::events::BlockBurnEvent` (re-exported from `events::block`; `crates/pumpkin-plugin-api/src/events/block/block_burn.rs:9`)

(c) **FIRED** (`fire_blocking`) when fire consumes a block:
`crates/pumpkin-core/src/block/blocks/fire/fire.rs:151-162`.

(d) **Cancel works** (`return`). `igniting-block` is always fire.

(e) Has a world (`target-world`).

#### block-fade

(a) `crates/pumpkin-plugin-wit/v0.1/event.wit:1296-1299`

```wit
record block-fade-event-data {
    block-pos: block-pos,
    cancelled: bool
}
```

(b) `pumpkin_plugin_api::events::BlockFadeEvent` (re-exported from `events::block`; `crates/pumpkin-plugin-api/src/events/block/block_fade.rs:5`)

(c) **NOT FIRED** (no reference outside definition/host converter).

#### block-form

(a) `crates/pumpkin-plugin-wit/v0.1/event.wit:1291-1294`

```wit
record block-form-event-data {
    block-pos: block-pos,
    cancelled: bool
}
```

(b) `pumpkin_plugin_api::events::BlockFormEvent` (re-exported from `events::block`; `crates/pumpkin-plugin-api/src/events/block/block_form.rs:5`)

(c) **FIRED only for basalt formation** (lava next to blue ice over soul soil):
`crates/pumpkin-core/src/block/fluid/lava.rs:127-137` — the single reference. The
obsidian/cobblestone branch just above it (`lava.rs:113-124`) calls `set_block_state` directly
with no event.

(d) Cancel works for that one case.

(e) Not usable as a cobblestone-generator hook.

#### block-grow

(a) `crates/pumpkin-plugin-wit/v0.1/event.wit:264-272`

```wit
record block-grow-event-data {
    target-world: %world,
    old-block: string,
    old-state-id: u16,
    new-block: string,
    new-state-id: u16,
    block-pos: block-pos,
    cancelled: bool
}
```

(b) `pumpkin_plugin_api::events::BlockGrowEvent` (re-exported from `events::block`; `crates/pumpkin-plugin-api/src/events/block/block_grow.rs:9`)

(c) **FIRED only for crop random-tick growth** (the shared crop trait):
`crates/pumpkin-core/src/block/blocks/plant/crop/mod.rs:133-146`. Single reference; other plants
are not covered (`block-fertilize` and `structure-grow` are separate events, not analysed here).

(d) **Cancel works**; applied back: `new-state-id` (`set_block_state(pos, event.new_state_id, ..)`).

(e) Has world + old/new block names and state ids — one of the better-populated events.

#### block-spread

(a) `crates/pumpkin-plugin-wit/v0.1/event.wit:1477-1483`

```wit
record block-spread-event-data {
    source-pos: block-pos,
    target-pos: block-pos,
    target-world: %world,
    new-state-id: u16,
    cancelled: bool
}
```

(b) `pumpkin_plugin_api::events::BlockSpreadEvent` (re-exported from `events::block`; `crates/pumpkin-plugin-api/src/events/block/block_spread.rs:6`)

(c) **FIRED only for fire spread**: `crates/pumpkin-core/src/block/blocks/fire/fire.rs:443-454`
(single reference).

(d) **Cancel works** (`continue`). `new-state-id` not applied back.

#### entity-change-block

(a) `crates/pumpkin-plugin-wit/v0.1/event.wit:571-576`

```wit
record entity-change-block-event-data {
    entity-id: s32,
    block-pos: block-pos,
    new-block: string,
    cancelled: bool
}
```

(b) `pumpkin_plugin_api::events::EntityChangeBlockEvent` (re-exported from `events::entity`; `crates/pumpkin-plugin-api/src/events/entity/entity_change_block.rs:6`)

(c) **FIRED only for endermen picking up a block**:
`crates/pumpkin-core/src/entity/ai/goal/pick_up_block.rs:83-94` (single reference).

(d) Cancel works for that case. `new-block` is the literal `"minecraft:air"`.

#### leaves-decay

(a) `crates/pumpkin-plugin-wit/v0.1/event.wit:1538-1542`

```wit
record leaves-decay-event-data {
    block-pos: block-pos,
    target-world: %world,
    cancelled: bool
}
```

(b) `pumpkin_plugin_api::events::LeavesDecayEvent` (re-exported from `events::block`; `crates/pumpkin-plugin-api/src/events/block/leaves_decay.rs:6`)

(c) **FIRED** (`fire_blocking`) on random tick of a decaying leaf block:
`crates/pumpkin-core/src/block/blocks/leaves.rs:105-115`.

(d) **Cancel works** (`return` before loot/removal). Has world.

### 1.4 Inventory

#### inventory-click

(a) `crates/pumpkin-plugin-wit/v0.1/event.wit:213-223`

```wit
record inventory-click-event-data {
    player: player,
    window-type: option<screen>,
    click-type: click-type,
    slot: s16,
    raw-slot: s16,
    clicked-item: option<item-stack>,
    cursor: option<item-stack>,
    hotbar-button: s32,
    cancelled: bool
}
```

`crates/pumpkin-plugin-wit/v0.1/common.wit:95-106`

```wit
enum click-type {
    left,
    right,
    shift-left,
    shift-right,
    middle,
    drop,
    control-drop,
    double-click,
    number-key,
    unknown,
}
```

(b) `pumpkin_plugin_api::events::InventoryClickEvent` (re-exported from `events::player`; `crates/pumpkin-plugin-api/src/events/player/inventory_click.rs:6`) (note: module `events::player`, file `player/inventory_click.rs`)

(c) **FIRED** (`send_cancellable_blocking!`) for `SClickSlot` packets in the player's slot-click
handler: main site `crates/pumpkin-core/src/entity/player.rs:6836-6853`; a second site
(`:6777-6792`) fires it for clicks whose sync id does not match the open screen, and ignores the
result.

(d) **Cancel works**: `cancel_screen(); return;` — the current screen handler's `cancel()` is
called and the click is not processed. Applied back: only `cancelled`
(`clicked_item: None // We don't change clicked_item from WASM`,
`crates/pumpkin-wasm-host-v0_1/src/events/player.rs:209-210`).

(e) Details:
- **Fires for the player's own inventory with no container open.** The event is fired on
  whatever `current_screen_handler` is, which is the player screen handler when nothing else is
  open (`close_handled_screen` resets it to `player_screen_handler`,
  `entity/player.rs:6396-6400`). Nothing on the path requires a container. `window-type` is an
  `option`; which value the plain player inventory reports was not verified (expected `none`).
- **Slot numbering = raw window slot index from the packet** (`let slot = packet.slot; let raw_slot = slot; // For now raw_slot == slot ...`,
  `entity/player.rs:6732-6733`). `slot` and `raw-slot` are always identical. For the player
  inventory screen (`crates/pumpkin-inventory/src/player/player_screen_handler.rs:11-19`):
  `0` crafting result, `1-4` crafting grid, `5-8` armor, `9-35` main inventory, `36-44` hotbar,
  `45` offhand. Special values (`crates/pumpkin-inventory/src/screen_handler.rs:22-26`): `-1`
  cursor, `-999` outside the window. For container screens the layout is defined by each screen
  handler (vanilla convention: container slots first, then player slots — not verified per
  handler). There is no "which inventory was clicked" field; derive it from the slot index and
  the window type.
- `clicked-item` is a copy of the stack in the clicked slot *before* the click (`none` if the
  slot is out of range, e.g. `-999`); `cursor` is a copy of the carried stack.
- `hotbar-button` is the packet button for number-key swaps, else `-1`
  (`entity/player.rs:6734-6738`). `click-type = number-key` loses the key — use `hotbar-button`.
- Drag (quick-craft) packets map to `left`/`right`/`middle` and additionally fire
  `inventory-drag`.
- Spectators, `!can_use`, and invalid slots return before the main fire site.
- Further events are fired after it for the same click, each `fire_blocking`:
  `inventory-interact` (cancellable), `craft-item` + `prepare-item-craft`, `smith-item`,
  `furnace-extract`, `prepare-grindstone`, `prepare-inventory-result`, `inventory-drag`
  (`entity/player.rs:6855-6992`).

#### inventory-drag

(a) `crates/pumpkin-plugin-wit/v0.1/event.wit:1669-1672`

```wit
record inventory-drag-event-data {
    player: player,
    cancelled: bool
}
```

(b) `pumpkin_plugin_api::events::InventoryDragEvent` (re-exported from `events::inventory`; `crates/pumpkin-plugin-api/src/events/inventory/inventory_drag.rs:5`)

(c) **FIRED** for every `SClickSlot` with mode `QuickCraft`:
`crates/pumpkin-core/src/entity/player.rs:6976-6990`.

(d) **Cancel works** (`cancel_screen(); return;`).

(e) No slots, no items — just the player. Use the preceding `inventory-click` for data.

#### inventory-open

(a) `crates/pumpkin-plugin-wit/v0.1/event.wit:1664-1667`

```wit
record inventory-open-event-data {
    player: player,
    cancelled: bool
}
```

(b) `pumpkin_plugin_api::events::InventoryOpenEvent` (re-exported from `events::inventory`; `crates/pumpkin-plugin-api/src/events/inventory/inventory_open.rs:5`)

(c) **FIRED** (`fire_blocking`) in `Player::open_handled_screen`
(`crates/pumpkin-core/src/entity/player.rs:6468-6478`) and the mount-screen opener (`:6590-6600`).

(d) **Cancel works** (`return None` / `return false`, nothing is opened).

(e) **No window type, no block position, no inventory** in the record — you cannot tell *what*
is being opened from the event alone. Correlate with the immediately preceding
`player-interact(right-click-block)` for the same player. Opening the player's own inventory
(E key) is client-side and fires nothing.

#### inventory-close

(a) `crates/pumpkin-plugin-wit/v0.1/event.wit:225-228`

```wit
record inventory-close-event-data {
    player: player,
    window-type: option<screen>
}
```

(b) `pumpkin_plugin_api::events::InventoryCloseEvent` (re-exported from `events::player`; `crates/pumpkin-plugin-api/src/events/player/inventory_close.rs:6`) (module `events::player`)

(c) **FIRED** (`fire_blocking`) in `Player::close_handled_screen`,
`crates/pumpkin-core/src/entity/player.rs:6377-6384`, after `handler.on_closed(self)`.

(d) Not cancellable (no field).

(e) Also fired when a new screen replaces an open one (`open_handled_screen` closes first).

#### inventory-move-item (hoppers)

(a) `crates/pumpkin-plugin-wit/v0.1/event.wit:1740-1746`

```wit
record inventory-move-item-event-data {
    source-pos: block-pos,
    target-pos: block-pos,
    item-id: string,
    item-amount: u32,
    cancelled: bool
}
```

(b) `pumpkin_plugin_api::events::InventoryMoveItemEvent` (re-exported from `events::inventory`; `crates/pumpkin-plugin-api/src/events/inventory/inventory_move_item.rs:5`)

(c) **FIRED** (`fire_blocking`) only for a **hopper pushing into the container it faces**:
`crates/pumpkin-core/src/block/entities/hopper.rs:406-418`. This is the single reference; hopper
*pulling* from a container, droppers, dispensers, crafters and hopper minecarts do not fire it.

(d) **Cancel works** for that item (`continue` — the loop then tries the next slot).

(e) `item-amount` is always `1`; the item is a registry key only. Positions but no world.

#### inventory-pickup-item (hopper sucking item entities)

(a) `crates/pumpkin-plugin-wit/v0.1/event.wit:1748-1753`

```wit
record inventory-pickup-item-event-data {
    block-pos: block-pos,
    item-entity-id: s32,
    item-id: string,
    cancelled: bool
}
```

(b) `pumpkin_plugin_api::events::InventoryPickupItemEvent` (re-exported from `events::inventory`; `crates/pumpkin-plugin-api/src/events/inventory/inventory_pickup_item.rs:5`)

(c) **FIRED** (`fire_blocking`): `crates/pumpkin-core/src/block/entities/hopper.rs:287-299`.

(d) **Cancel works** (`continue`).

#### entity-pickup-item

(a) `crates/pumpkin-plugin-wit/v0.1/event.wit:491-496`

```wit
record entity-pickup-item-event-data {
    entity-id: s32,
    item-name: string,
    count: u8,
    cancelled: bool
}
```

(b) `pumpkin_plugin_api::events::EntityPickupItemEvent` (re-exported from `events::entity`; `crates/pumpkin-plugin-api/src/events/entity/entity_pickup_item.rs:6`)

(c) **FIRED** (`fire_blocking`) in `LivingEntity::pickup`,
`crates/pumpkin-core/src/entity/living.rs:771-785`, called for players picking up items
(`entity/item.rs:796-798`), XP orbs, arrows/tridents, and item-collecting mobs.

(d) **Cancel does NOT prevent a player from picking up an item.** In the item entity the stack
is inserted into the inventory *before* `pickup()` is called, and the return value is ignored:

`crates/pumpkin-core/src/entity/item.rs:753-758`

```rust
let mut local_stack = self
    .item_stack
    .lock()
    .unwrap_or_else(std::sync::PoisonError::into_inner)
    .clone();
let inserted = player.inventory.insert_stack_anywhere(&mut local_stack);
```

`crates/pumpkin-core/src/entity/item.rs:796-798`

```rust
player
    .living_entity
    .pickup(&self.entity, amount_picked_up.into());
```

Cancelling only suppresses the "take item" animation packet. For mobs
(`entity/mob/equipment.rs:1086`, allay, dolphin, villager, sulfur cube) the return value *is*
checked, so cancel works there.

(e) `item-name` is **not an item name**: it is `item.entity_type.id.to_string()` — the numeric
entity-type id of the picked-up entity (item / xp orb / arrow) as a string (`living.rs:775`).
There is no working event to stop players from picking items up.

#### prepare-anvil

(a) `crates/pumpkin-plugin-wit/v0.1/event.wit:1755-1759`

```wit
record prepare-anvil-event-data {
    player: player,
    rename-text: string,
    repair-cost: u32
}
```

(b) `pumpkin_plugin_api::events::PrepareAnvilEvent` (re-exported from `events::inventory`; `crates/pumpkin-plugin-api/src/events/inventory/prepare_anvil.rs:5`)

(c) **FIRED** only on the anvil *rename* packet: `crates/pumpkin-core/src/entity/player.rs:6420-6431`.

(d) Not cancellable; nothing applied back (the handler continues with `packet.item_name`).
`repair-cost` is the constant `1`.

(e) Does not fire when items are placed in the anvil slots; no result item access.

#### prepare-item-craft / craft-item

(a) `crates/pumpkin-plugin-wit/v0.1/event.wit:1771-1775`

```wit
record prepare-item-craft-event-data {
    player: player,
    recipe-id: string,
    cancelled: bool
}
```

`crates/pumpkin-plugin-wit/v0.1/event.wit:1674-1678`

```wit
record craft-item-event-data {
    player: player,
    recipe-id: string,
    cancelled: bool
}
```

(b) `pumpkin_plugin_api::events::PrepareItemCraftEvent` (re-exported from `events::inventory`; `crates/pumpkin-plugin-api/src/events/inventory/prepare_item_craft.rs:5`), `pumpkin_plugin_api::events::CraftItemEvent` (re-exported from `events::inventory`; `crates/pumpkin-plugin-api/src/events/inventory/craft_item.rs:5`)

(c) Both **FIRED** (`fire_blocking`, craft first, then prepare) from the click handler:

`crates/pumpkin-core/src/entity/player.rs:6866-6893`

```rust
    return;
}

if slot == 0
    && let Some(ref stack) = clicked_item
    && !stack.is_empty()
{
    let mut craft_event =
        crate::plugin::api::events::inventory::craft_item::CraftItemEvent::new(
            self.clone(),
            stack.item.registry_key.to_string(),
        );
    let mut prep_craft =
        crate::plugin::api::events::inventory::prepare_item_craft::PrepareItemCraftEvent::new(
            self.clone(),
            stack.item.registry_key.to_string(),
        );
    if let Some(server) = self.world().server.upgrade() {
        server
            .plugin_manager
            .fire_blocking(&server, &mut craft_event);
        server
            .plugin_manager
            .fire_blocking(&server, &mut prep_craft);
    }
    if craft_event.cancelled || prep_craft.cancelled {
        cancel_screen();
        return;
```

(d) **Cancel works** for either (`cancel_screen(); return;`).

(e) Quirks:
- The condition is only "clicked slot index 0 holds a non-empty stack" — it is **not checked
  that the window is a crafting screen**. Clicking slot 0 of any window with an item in it also
  fires both events.
- `recipe-id` is the **item** registry key of the stack in slot 0, not a recipe id.
- `prepare-item-craft` is not fired when the grid changes (Bukkit semantics); it fires on the
  result click only, so it cannot be used to rewrite the result preview.

### 1.5 Items and entities

#### item-spawn

(a) `crates/pumpkin-plugin-wit/v0.1/event.wit:695-700`

```wit
record item-spawn-event-data {
    entity-id: s32,
    position: position,
    item-name: string,
    cancelled: bool
}
```

(b) `pumpkin_plugin_api::events::ItemSpawnEvent` (re-exported from `events::entity`; `crates/pumpkin-plugin-api/src/events/entity/item_spawn.rs:6`)

(c) **FIRED** (`fire_blocking`) in `World::drop_stack` (`crates/pumpkin-core/src/world/mod.rs:6068-6079`)
and the directional drop function after it (`world/mod.rs:6152-6163`).

(d) **Cancel works** (`return` before the entity is created/spawned).

(e) **Not fired for items thrown by players** (`Player::drop_item`,
`entity/player.rs:5743-5778`, calls `world.spawn_entity` directly). Which loot paths go through
`drop_stack` was not enumerated. `entity-id` is the id of a not-yet-spawned entity. Name only,
no count/components, no world. `entity-spawn` fires afterwards for the same entity (with a world).

#### item-despawn

(a) `crates/pumpkin-plugin-wit/v0.1/event.wit:684-687`

```wit
record item-despawn-event-data {
    entity-id: s32,
    cancelled: bool
}
```

(b) `pumpkin_plugin_api::events::ItemDespawnEvent` (re-exported from `events::entity`; `crates/pumpkin-plugin-api/src/events/entity/item_despawn.rs:6`)

(c) **FIRED** (`fire_blocking`) when an item entity reaches its lifetime:
`crates/pumpkin-core/src/entity/item.rs:527-543`.

(d) Cancel prevents removal — but the age is not reset, so the event **fires again every tick**
for that item for as long as it is cancelled.

#### item-merge

(a) `crates/pumpkin-plugin-wit/v0.1/event.wit:689-693`

```wit
record item-merge-event-data {
    entity-id: s32,
    target-id: s32,
    cancelled: bool
}
```

(b) `pumpkin_plugin_api::events::ItemMergeEvent` (re-exported from `events::entity`; `crates/pumpkin-plugin-api/src/events/entity/item_merge.rs:6`)

(c) **FIRED** (`fire_blocking`): `crates/pumpkin-core/src/entity/item.rs:294-308`.

(d) **Cancel works** (`return`).

#### entity-spawn

(a) `crates/pumpkin-plugin-wit/v0.1/event.wit:425-431`

```wit
record entity-spawn-event-data {
    entity-id: s32,
    entity-type: string,
    position: position,
    target-world: %world,
    cancelled: bool
}
```

(b) `pumpkin_plugin_api::events::EntitySpawnEvent` (re-exported from `events::entity`; `crates/pumpkin-plugin-api/src/events/entity/entity_spawn.rs:6`)

(c) **FIRED** (`fire_blocking`) in `World::spawn_entity`,
`crates/pumpkin-core/src/world/mod.rs:5266-5277` — the general spawn path (item entities,
plugin `world.spawn-entity`, `spawn_creature`, and everything else that calls it). Entities
added via `add_entity_silent` do not fire it.

(d) **Cancel works** (`return false`, entity not added).

(e) `entity-type` is the **numeric entity type id as a string**
(`entity.get_entity().entity_type.id.to_string()`, `world/mod.rs:5269`), not `minecraft:zombie`.
(`creature-spawn` uses the resource name instead.) Has a world. The entity is not yet in the
world when the handler runs and there is no entity handle in the event.

#### creature-spawn

(a) `crates/pumpkin-plugin-wit/v0.1/event.wit:548-556`

```wit
record creature-spawn-event-data {
    entity-id: s32,
    entity-type: string,
    position: position,
    target-world: %world,
    spawn-reason: string,
    player: option<player>,
    cancelled: bool
}
```

(b) `pumpkin_plugin_api::events::CreatureSpawnEvent` (re-exported from `events::entity`; `crates/pumpkin-plugin-api/src/events/entity/creature_spawn.rs:6`)

(c) **FIRED** (`fire_blocking`) in `World::spawn_creature`,
`crates/pumpkin-core/src/world/mod.rs:5289-5309`, which is called **only** from spawn eggs
(`item/items/spawn_egg.rs:281`, `:366`, `:400`), mob buckets (`item/items/bucket.rs:595`) and
dispensed eggs (`block/blocks/redstone/dispenser.rs:613`). **Natural spawning, spawners,
breeding, and commands do not go through it.**

(d) **Cancel works**; otherwise `entity-spawn` fires next (and can also cancel).

(e) To block natural mob spawning use `entity-spawn` (and decode the numeric type id) or the
global `spawn-mobs` / `spawn-monsters` game rules.

#### entity-remove

(a) `crates/pumpkin-plugin-wit/v0.1/event.wit:835-839`

```wit
record entity-remove-event-data {
    entity-id: s32,
    cause: string,
    cancelled: bool
}
```

(b) `pumpkin_plugin_api::events::EntityRemoveEvent` (re-exported from `events::entity`; `crates/pumpkin-plugin-api/src/events/entity/entity_remove.rs:6`)

(c) **NOT FIRED** (no reference outside definition/host converter).

#### entity-death

(a) `crates/pumpkin-plugin-wit/v0.1/event.wit:412-415`

```wit
record entity-death-event-data {
    entity-id: s32,
    dropped-exp: s32
}
```

(b) `pumpkin_plugin_api::events::EntityDeathEvent` (re-exported from `events::entity`; `crates/pumpkin-plugin-api/src/events/entity/entity_death.rs:8`)

(c) **FIRED** (`fire_blocking`) when a living entity's health reaches 0 in the damage path:
`crates/pumpkin-core/src/entity/living.rs:3944-3955`. Fires for players too (followed by
`player-death`).

(d) Not cancellable; `dropped-exp` is passed as `0` and never read.

(e) No world, no killer, no drops. There is no `world.get-entity-by-id` in v0.1 — only
`world.get-entities()` scanning.

#### entity-damage

(a) `crates/pumpkin-plugin-wit/v0.1/event.wit:405-410`

```wit
record entity-damage-event-data {
    entity-id: s32,
    damage: f32,
    damage-type: damage-type,
    cancelled: bool
}
```

(b) `pumpkin_plugin_api::events::EntityDamageEvent` (re-exported from `events::entity`; `crates/pumpkin-plugin-api/src/events/entity/entity_damage.rs:6`)

(c) **FIRED** (`fire_blocking`) in the living-entity damage path
(`crates/pumpkin-core/src/entity/living.rs:3512-3525`), and for item entities
(`entity/item.rs:700`) and XP orbs (`entity/experience_orb.rs:343`).

(d) **Cancel works** (`return false`). Applied back: `damage` (`amount = damage_event.damage`).

(e) Followed by `entity-damage-by-entity` or `entity-damage-by-block` (both cancellable, both
can change the amount, `living.rs:3527-3580`). No world in the record.

#### entity-combust

(a) `crates/pumpkin-plugin-wit/v0.1/event.wit:433-437`

```wit
record entity-combust-event-data {
    entity-id: s32,
    duration-secs: f32,
    cancelled: bool
}
```

(b) `pumpkin_plugin_api::events::EntityCombustEvent` (re-exported from `events::entity`; `crates/pumpkin-plugin-api/src/events/entity/entity_combust.rs:6`)

(c) **FIRED** (`fire_blocking`) in `set_on_fire_for_ticks`,
`crates/pumpkin-core/src/entity/mod.rs:897-908`. `entity-combust-by-block` / `-by-entity` are
never fired.

(d) **Cancel works** (`return`). `duration-secs` not applied back.

#### entity-teleport

(a) `crates/pumpkin-plugin-wit/v0.1/event.wit:528-533`

```wit
record entity-teleport-event-data {
    entity-id: s32,
    from-position: position,
    to-position: position,
    cancelled: bool
}
```

(b) `pumpkin_plugin_api::events::EntityTeleportEvent` (re-exported from `events::entity`; `crates/pumpkin-plugin-api/src/events/entity/entity_teleport.rs:6`)

(c) **FIRED only in the vanilla "random teleport" helper** (single reference):
`crates/pumpkin-core/src/entity/living.rs:4612-4623`. It is **not** fired by
`entity.teleport(..)` from the plugin API.

(d) Cancel works for that case; `to-position` not applied back.

#### entity-portal

(a) `crates/pumpkin-plugin-wit/v0.1/event.wit:498-502`

```wit
record entity-portal-event-data {
    entity-id: s32,
    portal-pos: block-pos,
    cancelled: bool
}
```

(b) `pumpkin_plugin_api::events::EntityPortalEvent` (re-exported from `events::entity`; `crates/pumpkin-plugin-api/src/events/entity/entity_portal.rs:6`)

(c) **FIRED** (`fire_blocking`) at the top of `Entity::try_use_portal`,
`crates/pumpkin-core/src/entity/mod.rs:3625-3637` — before the cooldown/vehicle checks, so
potentially repeatedly while an entity is in a portal.

(d) **Cancel works** (`return`). `entity-portal-enter` / `-exit` and `player-portal` are never fired.

### 1.6 Chunks, worlds, server

#### chunk-load / chunk-save / chunk-unload

(a) `crates/pumpkin-plugin-wit/v0.1/event.wit:384-389`

```wit
record chunk-load-event-data {
    target-world: %world,
    chunk-x: s32,
    chunk-z: s32,
    cancelled: bool
}
```

`crates/pumpkin-plugin-wit/v0.1/event.wit:391-396`

```wit
record chunk-save-event-data {
    target-world: %world,
    chunk-x: s32,
    chunk-z: s32,
    cancelled: bool
}
```

`crates/pumpkin-plugin-wit/v0.1/event.wit:1606-1610`

```wit
record chunk-unload-event-data {
    chunk-x: s32,
    chunk-z: s32,
    cancelled: bool
}
```

(b) `pumpkin_plugin_api::events::ChunkLoadEvent` (re-exported from `events::world`; `crates/pumpkin-plugin-api/src/events/world/chunk_load.rs:6`), `pumpkin_plugin_api::events::ChunkSaveEvent` (re-exported from `events::world`; `crates/pumpkin-plugin-api/src/events/world/chunk_save.rs:6`), `pumpkin_plugin_api::events::ChunkUnloadEvent` (re-exported from `events::world`; `crates/pumpkin-plugin-api/src/events/world/chunk_unload.rs:5`)

(c) **All NOT FIRED.**
- `ChunkLoad` / `ChunkSave` (core structs without the `Event` suffix) have no reference outside
  their definition and the host converter.
- `ChunkUnloadEvent` is constructed in `World::unload_chunk`
  (`crates/pumpkin-core/src/world/mod.rs:7604-7613`), but that function has **no callers** (the
  only `.unload_chunk(` in the tree is an unrelated chunk-sender method,
  `world/chunker.rs:144`). Same for `chunk-populate` (`World::populate_chunk`),
  `entities-load`, `entities-unload`.

A plugin cannot observe chunk load/unload at this tag.

#### chunk-send

(a) `crates/pumpkin-plugin-wit/v0.1/event.wit:398-403`

```wit
record chunk-send-event-data {
    target-world: %world,
    chunk-x: s32,
    chunk-z: s32,
    cancelled: bool
}
```

(b) `pumpkin_plugin_api::events::ChunkSendEvent` (re-exported from `events::world`; `crates/pumpkin-plugin-api/src/events/world/chunk_send.rs:6`)

(c) **FIRED** (async `fire`) once per chunk per player just before serialization:
`crates/pumpkin-core/src/net/java/mod.rs:345-351`, the centre chunk in
`crates/pumpkin-core/src/world/mod.rs:3589-3596`, and the Bedrock equivalent
(`net/bedrock/mod.rs:407-408`).

(d) **Cancel works** (chunk is dropped from the batch).

(e) **No player in the record**, only world + chunk coordinates. It is the closest thing to a
"this chunk is in memory now" signal, but it is per-viewer and high-volume.

#### world-init / world-load / world-unload / world-save

(a) `crates/pumpkin-plugin-wit/v0.1/event.wit:1577-1579`

```wit
record world-load-event-data {
    target-world: %world
}
```

`crates/pumpkin-plugin-wit/v0.1/event.wit:1655-1657`

```wit
record world-init-event-data {
    target-world: %world
}
```

`crates/pumpkin-plugin-wit/v0.1/event.wit:1581-1584`

```wit
record world-unload-event-data {
    target-world: %world,
    cancelled: bool
}
```

`crates/pumpkin-plugin-wit/v0.1/event.wit:1659-1662`

```wit
record world-save-event-data {
    world-name: string,
    cancelled: bool
}
```

(b) `pumpkin_plugin_api::events::WorldLoadEvent` (re-exported from `events::world`; `crates/pumpkin-plugin-api/src/events/world/world_load.rs:7`), `pumpkin_plugin_api::events::WorldInitEvent` (re-exported from `events::world`; `crates/pumpkin-plugin-api/src/events/world/world_init.rs:5`), `pumpkin_plugin_api::events::WorldUnloadEvent` (re-exported from `events::world`; `crates/pumpkin-plugin-api/src/events/world/world_load.rs:25`), `pumpkin_plugin_api::events::WorldSaveEvent` (re-exported from `events::world`; `crates/pumpkin-plugin-api/src/events/world/world_save.rs:5`)

(c)
- `world-load`: fired only inside `Server::new` for the default dimensions
  (`crates/pumpkin-core/src/server/mod.rs:446-459`). Plugins are loaded later
  (`PumpkinServer::init_plugins`, `crates/pumpkin-core/src/lib.rs:487-493`, called after
  `PumpkinServer::new` in `pumpkin/src/main.rs:169-182`), so **no plugin handler can see it**.
  It is **not** fired by `create_world`. Effectively NOT FIRED for plugins.
- `world-init`: same startup site (unobservable) **plus** `Server::create_world`
  (`server/mod.rs:533-535`, `fire_blocking`) — so it does fire for plugin-created worlds.
- `world-unload`: **FIRED** in `World::unload` (`crates/pumpkin-core/src/world/mod.rs:7419-7425`),
  called from `Server::unload_world` after `shutdown()`. `cancelled` is ignored.
- `world-save`: **FIRED** at the end of `World::save` (`world/mod.rs:7466-7471`); `cancelled` is
  ignored (the save already happened).

(e) `world-save.world-name` is `format!("{:?}", self.dimension)` — the `Debug` dump of the
`Dimension` struct, not the world name.

#### server-tick-start / server-tick-end

(a) `crates/pumpkin-plugin-wit/v0.1/event.wit:351-353`

```wit
record server-tick-start-event-data {
    tick: s32
}
```

`crates/pumpkin-plugin-wit/v0.1/event.wit:355-358`

```wit
record server-tick-end-event-data {
    tick: s32,
    duration-nanos: s64
}
```

(b) `pumpkin_plugin_api::events::ServerTickStartEvent` (re-exported from `events::server`; `crates/pumpkin-plugin-api/src/events/server/server_tick_start.rs:10`), `pumpkin_plugin_api::events::ServerTickEndEvent` (re-exported from `events::server`; `crates/pumpkin-plugin-api/src/events/server/server_tick_end.rs:13`)

(c) **FIRED** (`fire_blocking`, guarded by `has_handlers`) on the dedicated tick thread:
`crates/pumpkin-core/src/server/ticker.rs:91-95` and `:121-126`.

(d) Not cancellable.

(e) The handler runs synchronously inside the tick loop and delays it by its own duration
(tick-end runs after `tick_duration_nanos` is measured, so it is not part of that tick's reported
duration but still delays the next one). Fired every loop iteration, including while the game
is frozen. This is the natural place for a per-tick work queue with a strict time budget.

#### server-load

(a) `crates/pumpkin-plugin-wit/v0.1/event.wit:326-329`

```wit
enum server-load-type {
    startup,
    reload,
}
```

`crates/pumpkin-plugin-wit/v0.1/event.wit:331-333`

```wit
record server-load-event-data {
    load-type: server-load-type
}
```

(b) `pumpkin_plugin_api::events::ServerLoadEvent` (re-exported from `events::server`; `crates/pumpkin-plugin-api/src/events/server/server_load.rs:9`)

(c) **FIRED** once (async `fire`) at the top of `PumpkinServer::start`, after plugins are loaded:
`crates/pumpkin-core/src/lib.rs:543-546`, always with `LoadType::Startup`. No other site
constructs it.

(d) Not cancellable.

#### packet-received / packet-sent

(a) `crates/pumpkin-plugin-wit/v0.1/event.wit:360-366`

```wit
record packet-received-event-data {
    player: player,
    packet: serverbound-packet,
    packet-id: s32,
    raw-payload: list<u8>,
    cancelled: bool
}
```

`crates/pumpkin-plugin-wit/v0.1/event.wit:368-374`

```wit
record packet-sent-event-data {
    player: player,
    packet: clientbound-packet,
    packet-id: s32,
    raw-payload: list<u8>,
    cancelled: bool
}
```

`crates/pumpkin-plugin-wit/v0.1/event.wit:15-19`

```wit
variant serverbound-packet {
    java(java-serverbound-packet),
    bedrock(bedrock-serverbound-packet),
    unknown,
}
```

(b) `pumpkin_plugin_api::events::PacketReceivedEvent` (re-exported from `events::packet`; `crates/pumpkin-plugin-api/src/events/packet.rs:7`), `pumpkin_plugin_api::events::PacketSentEvent` (re-exported from `events::packet`; `crates/pumpkin-plugin-api/src/events/packet.rs:26`) (module `events::packet`); the typed
packet enums are re-exported as `events::{ServerboundPacket, ClientboundPacket, JavaServerboundPacket, ...}`.

(c) Both **FIRED**, guarded by `has_handlers` so they cost nothing unless some plugin registers:
- received (Java): every play-state packet, before dispatch —
  `crates/pumpkin-core/src/net/java/mod.rs:758-770` (`fire_blocking`). Bedrock:
  `crates/pumpkin-core/src/entity/player.rs:3036-3048`.
- sent (Java): outgoing play-state packets when queued —
  `crates/pumpkin-core/src/net/java/mod.rs:441-476` (`translate_outgoing`, `fire_blocking`), plus
  explicit async helpers (`entity/player.rs:3670-3702`).

(d)
- received: **cancel works** (`return Ok(())`, packet dropped). `packet-id` and `raw-payload`
  **are applied back** and the server then decodes the modified bytes
  (`(event.packet_id, &event_payload[..])`, `net/java/mod.rs:771-772`).
- sent: **cancel works** (`return None`). `packet-id`/`raw-payload` modifications are applied
  **only for clients on an older protocol version**; for current-version clients the original
  bytes are sent (`if current_version { return Some(packet_data); }`, `net/java/mod.rs:467-469`).
- The typed `packet` variant is read-only: the host applies only `packet-id`, `raw-payload`,
  `cancelled` (`crates/pumpkin-wasm-host-v0_1/src/events/server.rs:57-64`, `:106-113`).

(e) Data and cost:
- `packet` is a decoded typed variant (`java(...)`/`bedrock(...)`) when the host can decode it,
  else `unknown`. On the raw-bytes sent path the event is built with `PacketSentEvent::new_raw`
  (no typed object), so expect `unknown` there (not verified packet by packet).
- **Cost:** every packet for every player is decoded into the WIT variant, the raw payload is
  copied into a `list<u8>`, lowered into the guest, handled, lifted back and copied again — all
  synchronously on the tick/simulation thread (`fire_blocking`), serialized through the
  plugin's single store. Inbound movement alone is up to 20 packets/s per player; outbound is far
  more and includes chunk data. Registering `packet-sent` is very expensive; `packet-received`
  is tolerable only with a trivial handler. Use them only when no semantic event exists (e.g. to
  recover the hand/face of `SUseItemOn`).

### 1.7 Summary table

"Cancel works?" = setting `cancelled = true` in a **blocking** handler actually prevents the
action. "n/a" = no `cancelled` field.

| Event | Fired? | Cancel works? | Notes |
|---|---|---|---|
| player-join | yes | no (message only) | `join-message` applied back; use player-login to reject |
| player-leave | yes | no (message only) | disconnect only, not on world change |
| player-login | yes | **yes** (kick) | `kick-message` applied back |
| player-move | yes | **yes** (snap back) | `to-position` applied back; position changes only; hot |
| player-teleport | yes | yes | `to-position` NOT applied; no world; also fires on spawn/respawn/world change |
| player-change-world | yes | **yes** | `new-world`/`position`/`yaw`/`pitch` applied back |
| player-changed-world | yes | no (ignored) | only after `teleport_world`, not after respawn |
| player-respawn | yes | n/a | nothing applied back |
| player-spawn-location | yes (respawn only) | no (ignored) | `spawn-pos` applied back — the respawn-position hook |
| player-spawn-change | yes | **yes** | `new-spawn` applied back |
| player-death | yes | partial | only `death-message` applied; cancel skips death handling, does not revive |
| player-interact | yes | **yes** | no hand/face/item; fires 1–4× per right-click; `block` has no namespace |
| player-interact-entity | yes | **yes** | no hand/position; interact + interact-at both fire |
| player-toggle-sneak | yes | yes (server state) | `is-sneaking` applied back |
| player-gamemode-change | yes | **yes** | `new-gamemode` applied back |
| player-drop-item | yes | **yes** | Q key on hotbar only; not inventory-screen drops |
| player-bed-enter | yes | **yes** | |
| player-bed-leave | yes | n/a | |
| player-item-held | yes | **yes** | client resynced |
| player-swap-hands | yes | yes | no resync on cancel |
| block-place | yes | **yes** | player placements only; final pos + block names; no hand/face/against-pos |
| block-can-build | yes | **yes** | fires before block-place |
| block-break | yes | **yes** | `should-drop` applied back; `player = none` for many non-player paths; no world |
| block-multi-place | **no** | – | |
| block-damage | yes | yes | dig start only; `insta-break` always false |
| block-explode | yes | **yes** (all blocks) | centre pos only, no block list, no world |
| entity-explode | yes | **yes** (whole explosion) | `entity-id` always 0; fires for every explosion |
| block-piston-extend / -retract | yes | **yes** | direction = Debug string; no moved-block list |
| block-from-to | yes | yes (fluid only) | `from == to` (destination); target block already broken; hot |
| block-physics | yes | yes | every neighbour update; extremely hot |
| block-burn | yes | **yes** | |
| block-fade | **no** | – | |
| block-form | basalt only | yes | not cobble/obsidian |
| block-grow | crops only | **yes** | `new-state-id` applied back |
| block-spread | fire only | **yes** | |
| entity-change-block | enderman pickup only | yes | |
| leaves-decay | yes | **yes** | |
| inventory-click | yes | **yes** | fires for own inventory; raw window slot index; items read-only |
| inventory-drag | yes | **yes** | no data |
| inventory-open | yes | **yes** | no window type / position |
| inventory-close | yes | n/a | |
| inventory-move-item | hopper push only | **yes** | amount always 1 |
| inventory-pickup-item | yes (hopper) | **yes** | |
| entity-pickup-item | yes | **no for players** / yes for mobs | `item-name` is a numeric entity-type id |
| item-spawn | yes (`drop_stack` paths) | **yes** | not for player-thrown items |
| item-despawn | yes | yes | re-fires every tick while cancelled |
| item-merge | yes | **yes** | |
| entity-spawn | yes | **yes** | `entity-type` is a numeric id string |
| creature-spawn | eggs/buckets/dispenser only | **yes** | not natural spawns |
| entity-remove | **no** | – | |
| entity-death | yes | n/a | no data beyond id |
| entity-damage | yes | **yes** | `damage` applied back |
| entity-combust | yes | **yes** | by-block / by-entity variants never fired |
| entity-teleport | random teleport only | yes | not for API teleports |
| entity-portal | yes | **yes** | can fire repeatedly while in portal |
| prepare-anvil | rename packet only | n/a | nothing applied back |
| prepare-item-craft | yes (on slot-0 click) | **yes** | not a real "prepare"; any window's slot 0 |
| craft-item | yes (on slot-0 click) | **yes** | `recipe-id` = item key; any window's slot 0 |
| chunk-load | **no** | – | |
| chunk-unload | **no** | – | helper has no callers |
| chunk-save | **no** | – | |
| chunk-send | yes | **yes** | no player in record |
| world-load | no (startup, before plugins) | n/a | never for created worlds |
| world-init | yes for `create-world` | n/a | |
| world-unload | yes | no (ignored) | |
| world-save | yes | no (ignored) | `world-name` is a Debug dump |
| server-tick-start / -end | yes | n/a | synchronous on the tick thread |
| server-load | yes (startup once) | n/a | |
| packet-received | yes | **yes** | raw id/payload modifiable; expensive |
| packet-sent | yes | **yes** | payload edits ignored for current-version clients; very expensive |

---

## PART 2 — World / entity API reality check

Host implementation style: read-only accessors are plain synchronous host functions
(`impl ...::HostWorld for PluginHostState`, `crates/pumpkin-wasm-host-v0_1/src/world.rs:578-1151`);
mutating ones are `async` "with store" functions that hop to tokio's blocking pool via
`pump_blocking` (`impl HostWorldWithStore`, `world.rs:1153-1304`).

### 2.1 `server.create-world`, generators, unload, save

WIT:

`crates/pumpkin-plugin-wit/v0.1/server.wit:194-203`

```wit
/// Creates or loads a world by its name and dimension.
/// If a world with the given name already exists, it will be returned.
create-world: func(name: string, dimension: dimension) -> %world;

/// Unloads and saves a world by its name or dimension.
/// Returns an error if the world cannot be found, is the primary/default world, or still has players inside.
unload-world: func(name: string) -> result<_, string>;

/// Saves all players, player advancements, and loaded worlds to disk.
save-all: func() -> result<_, string>;
```

`crates/pumpkin-plugin-wit/v0.1/server.wit:134-138`

```wit
enum dimension {
    overworld,
    nether,
    end,
}
```

**What it does** (host `crates/pumpkin-wasm-host-v0_1/src/server.rs:570-603` → core):

`crates/pumpkin-core/src/server/mod.rs:502-537`

```rust
pub fn create_world(self: &Arc<Self>, name: String, dimension: Dimension) -> Arc<World> {
    {
        let worlds = self.worlds.load();
        let world = worlds
            .iter()
            .find(|w| w.get_world_name() == name && w.dimension == dimension)
            .cloned();
        if let Some(world) = world {
            return world;
        }
    }

    let world_path = self.basic_config.get_world_path().join(name);
    let registry = self.block_registry.clone();
    let l_info = self.level_info.clone();
    let weak = Arc::downgrade(self);
    let config = Arc::new(self.advanced_config.world.clone());
    let seed = self.level_info.load().world_gen_settings.seed;

    let level =
        pumpkin_world::dimension::into_level(dimension.clone(), &config, world_path, seed);
    let world: World = World::load(level.clone(), l_info, dimension, registry, weak);
    let world = Arc::new(world);
    let portal: Arc<dyn WorldPortalExt> = Arc::new(WorldPortal(world.clone()));
    level.world_portal.store(Arc::new(Some(portal)));
    self.worlds.rcu(|worlds| {
        let mut new_worlds = (**worlds).clone();
        new_worlds.push(world.clone());
        new_worlds
    });
    let mut event =
        crate::plugin::api::events::world::world_init::WorldInitEvent::new(world.clone());
    self.plugin_manager.fire_blocking(self, &mut event);
    world
}

```

- **Idempotent:** returns the existing world if one with the same folder name **and** dimension
  is loaded.
- **On-disk folder:** `<default_level_name>/<name>/` — i.e. *inside* the main world folder
  (`get_world_path()` is `PathBuf::from(&self.default_level_name)`,
  `crates/pumpkin-config/src/lib.rs:261-263`). Chunk data goes to
  `<default_level_name>/<name>/dimensions/minecraft/<overworld|the_nether|the_end>/{region,entities,poi}`
  (`Level::from_root_folder`, `crates/pumpkin-world/src/level.rs:143-183`; legacy layouts are
  used if they already exist). `name` is joined into the path unsanitised.
- **Existing data is loaded**: the level is opened on that folder; chunks already saved there
  are read, missing ones generated.
- **Dimension type → height:** only the three vanilla dimension types exist
  (`overworld`/`nether`/`end`). Build limits come from the `Dimension` constant
  (`get_bottom_y() = dimension.min_y`, `get_top_y() = min_y + height - 1`,
  `crates/pumpkin-core/src/world/mod.rs:6290-6298`). The exact numbers were not extracted from
  `pumpkin-data`; query `world.get-min-y()` / `chunk-buffer.get-height()` at runtime. There is no
  custom dimension type, so no custom height.
- **Seed** = the main level's seed. **Generator** = whatever `world_gen_settings.dat` *inside the
  new world's own folder* says (`<name>/data/minecraft/world_gen_settings.dat` or
  `<name>/dimensions/minecraft/overworld/data/minecraft/world_gen_settings.dat`,
  `crates/pumpkin-world/src/world_info/data_files.rs:241-261`); if absent → vanilla noise
  generator for that dimension (`crates/pumpkin-world/src/level.rs:195-242`,
  `crates/pumpkin-world/src/generation/mod.rs:62-87`).
- **`level_info` is shared with the main world** (`let l_info = self.level_info.clone();` — an
  `Arc<ArcSwap<LevelData>>`). Spawn point, game rules and everything else in `LevelData` are
  therefore **server-global**, not per world (see §2.7).
- The world is pushed into `server.worlds`, so it is ticked (`worlds.par_iter()`) and included in
  `get-all-worlds`. Fires `world-init` (blocking), not `world-load`.

**Reloaded at next start? No.** At startup the world list is built solely from
`server.dimensions` (overworld + optional nether/end, `server/mod.rs:267-275`, `:423-444`). There
is no registry of plugin-created worlds. The folder persists, but the plugin must call
`create-world(name, dimension)` again on every start.

**Callable inside `on_load`? Yes, structurally.** `on_load` runs as a guest call with
`state.server` already set (`crates/pumpkin-wasm-host/src/runtime.rs:487-522`) after `Server::new`
has finished, and `context.get-server()` exists (`context.wit:55`). `pump_blocking` needs an
active guest call chain, which `on_load` provides. Not tested at runtime.

**Players and custom worlds across relogs:** a joining player's world is chosen from the
`Dimension` string in their saved data via `get_world_from_dimension`
(`server/mod.rs:690-707`, `:489-500`), which returns the **first** world with that dimension —
a default world. A player who logs out in a custom world rejoins in the default world of the
same dimension (position handling on load not traced). The plugin must persist "player was in
world X" itself and move the player on `player-join`.

#### `world.set-chunk-generator` + `handle-generate-phase`

WIT: `set-chunk-generator: func(generator-id: u32);` (`world.wit:938`),
`export handle-generate-phase: func(generator-id: u32, phase: generation-phase, chunk: chunk-buffer);`
(`plugin.wit:120`).

`crates/pumpkin-plugin-wit/v0.1/world.wit:956-961`

```wit
enum generation-phase {
    biomes,
    noise,
    surface,
    features,
}
```

`crates/pumpkin-plugin-wit/v0.1/world.wit:964-990`

```wit
resource chunk-buffer {
    /// Returns the chunk X coordinate.
    get-x: func() -> s32;
    /// Returns the chunk Z coordinate.
    get-z: func() -> s32;
    /// Returns the minimum Y coordinate for this world.
    get-min-y: func() -> s32;
    /// Returns the height of the chunk in blocks.
    get-height: func() -> u32;

    /// Sets the block state ID at local coordinates (0..16, y, 0..16).
    set-block-state-id: func(x: u8, y: s32, z: u8, state-id: u16);
    /// Gets the block state ID at local coordinates (0..16, y, 0..16).
    get-block-state-id: func(x: u8, y: s32, z: u8) -> u16;

    /// Fills an entire horizontal 16x16 layer at the given Y level with a block state ID.
    fill-layer: func(y: s32, state-id: u16);
    /// Fills a vertical column from min-y to max-y at local (x, z) with a block state ID.
    fill-range: func(x: u8, min-y: s32, max-y: s32, z: u8, state-id: u16);
    /// Fills a 3D cuboid with a block state ID.
    fill-cuboid: func(min-x: u8, min-y: s32, min-z: u8, max-x: u8, max-y: s32, max-z: u8, state-id: u16);

    /// Sets the biome at local coordinates (0..16, y, 0..16).
    set-biome: func(x: u8, y: s32, z: u8, biome: biome);
    /// Fills the entire chunk with the given biome.
    fill-biome: func(biome: biome);
}
```

Plugin side: implement `pumpkin_plugin_api::worldgen::ChunkGenerator` (four optional methods
`generate_biomes/noise/surface/features`, `crates/pumpkin-plugin-api/src/worldgen.rs:93-107`),
get an id from `GeneratorManager::register(gen)` (`worldgen.rs:119`), then
`world.set_chunk_generator(id)`.

Host:

`crates/pumpkin-wasm-host-v0_1/src/world.rs:1045-1073`

```rust
fn set_chunk_generator(
    &mut self,
    world: Resource<World>,
    generator_id: u32,
) -> wasmtime::Result<()> {
    let world_ref = self.get(&world)?.clone();
    let Some(plugin_weak) = self.plugin.as_ref() else {
        return Ok(());
    };
    let Some(plugin) = plugin_weak.upgrade() else {
        return Ok(());
    };
    let Some(server) = self.server.clone() else {
        return Ok(());
    };

    let wasm_gen = Arc::new(WasmChunkGenerator {
        generator_id,
        plugin,
        dimension: world_ref.dimension.clone(),
        seed: world_ref.level.seed.0,
        server,
    });

    world_ref.level.set_world_gen(Arc::new(
        pumpkin_world::generation::generator::WorldGenerator::Custom(wasm_gen),
    ));
    Ok(())
}
```

- It simply **swaps the level's generator** (`Level::set_world_gen` is an `ArcSwap::store`,
  `crates/pumpkin-world/src/level.rs:341-343`). Generation code reads `level.world_gen.load()`
  per use (`crates/pumpkin-world/src/chunk_system/worker_logic.rs:59`, `:166`, `:290`), so it
  applies to **chunks generated after the call** and to none generated before. Chunks already
  on disk are loaded, not regenerated.
- **When to set it:** immediately after `create-world`, before anything requests a chunk in
  that world (before teleporting anyone there). Chunks generated in between use the default
  generator and are saved that way.
- **Not remembered across restarts.** Nothing is persisted; re-register the generator and call
  `set-chunk-generator` after `create-world` on every start.
- **Phases called:** `biomes`, `noise`, `surface`, `features` — one guest call each per chunk
  (`world.rs:2190-2220`). The carver step never calls the plugin (`step_to_carvers`,
  `world.rs:2205-2207`). In `features` only the centre chunk of the generation cache is passed.
  The custom generator's steps call only the plugin — no vanilla terrain, structures, or
  features are added.
- **Threading:** each phase blocks the generating thread on the plugin's single store
  (`self.server.runtime.block_on(run)`, `world.rs:2170-2177`). Generation is therefore
  serialized through the plugin and competes with event handlers. A guest error **panics**
  (`panic!("Wasm chunk generation phase failed ...")`, `world.rs:2164-2166`).
- Coordinates in `chunk-buffer` are chunk-local `x,z`, absolute `y`.
  `fill-layer/fill-range/fill-cuboid/fill-biome` are real bulk operations (one host call each).

#### Void or flat world

- **Void:** register a `ChunkGenerator` that does nothing (optionally `fill_biome` in
  `generate_biomes`) and set it right after `create-world`. Every phase is then a no-op and the
  proto-chunk stays as created. That a fresh proto-chunk is all air was not verified by reading
  `ProtoChunk::new`, but nothing else writes blocks for `WorldGenerator::Custom`.
- **Flat via custom generator:** `fill_layer(y, state_id)` in `generate_noise`.
- **Flat via the built-in flat generator:** only by having a `world_gen_settings.dat` with
  `generator.type = "minecraft:flat"` in the new world's folder *before* `create-world` is called
  (see above). There is no API parameter for it; whether a plugin can write that file (WASI
  filesystem access) was not investigated.
- Cost note: even a no-op generator costs 4 guest calls per generated chunk.

#### `unload-world`

Host `server.rs:605-628` → `Server::unload_world` (`crates/pumpkin-core/src/server/mod.rs:538-568`):
matches by folder name **or** dimension name (first hit), refuses the first/default world and
any world with players, then `world.shutdown().await` (saves entities and block entities,
`world/mod.rs:627-640`; the rest of `shutdown`, including chunk flushing, was not read), fires
`world-unload`, and removes it from `server.worlds`. Behaviour of `%world` handles still held by
the plugin afterwards was not analysed. Always pass the folder name, not a dimension name.

#### `world.save`

`save: func() -> result<_, string>;` (`world.wit:935`). Host `world.rs:1239-1249` awaits
`World::save()` and **always returns `Ok(Ok(()))`**. `World::save` (`world/mod.rs:7427-7471`)
saves entities, block entities, portal POI, world custom data (`pumpkin_custom_data.nbt` in the
world folder), sets `level.should_save` and notifies the level channel (chunk writes happen
asynchronously afterwards), then fires `world-save`.

### 2.2 Block access

WIT:

`crates/pumpkin-plugin-wit/v0.1/world.wit:800-826`

```wit
/// Gets the chunk at the specified chunk coordinates.
get-chunk: func(x: s32, z: s32) -> option<chunk>;

/// Gets the block state ID at the specified position.
get-block-state-id: func(pos: block-pos) -> u16;

/// Gets detailed block state information at the specified position.
get-block-state: func(pos: block-pos) -> block-state;

/// Sets the block state at the specified position.
set-block-state: func(pos: block-pos, state: u16, update-flags: block-flags);

/// Gets the block type at the specified position.
get-block: func(pos: block-pos) -> block;

/// Gets the numerical block ID at the specified position.
get-block-id: func(pos: block-pos) -> u16;

/// Sets the block at the specified position using its default state.
set-block: func(pos: block-pos, block: block, update-flags: block-flags);

/// Sets the block at the specified position by numerical block ID using its default state.
set-block-by-id: func(pos: block-pos, block-id: u16, update-flags: block-flags);

/// Sets the block at the specified position by namespaced name using its default state.
/// Returns true if the block was recognized and set.
set-block-by-name: func(pos: block-pos, name: string, update-flags: block-flags) -> bool;
```

`crates/pumpkin-plugin-wit/v0.1/world.wit:242-259`

```wit
flags block-flags {
    /// Notifies neighbor blocks of the change.
    notify-neighbors,
    /// Notifies client listeners of the change.
    notify-listeners,
    /// Forces the block state even if it's the same.
    force-state,
    /// Skips dropping items when the block is removed.
    skip-drops,
    /// Indicates the block was moved (e.g., by a piston).
    moved,
    /// Skips state replacement for redstone wires.
    skip-redstone-wire-state-replacement,
    /// Skips the callback when a block entity is replaced.
    skip-block-entity-replaced-callback,
    /// Skips the callback when a block is added.
    skip-block-added-callback,
}
```

#### Unloaded chunks

Reads **never load or generate**; they look the chunk up in the in-memory map and fall back to
air:

`crates/pumpkin-core/src/world/mod.rs:6305-6316`

```rust
pub fn get_block_state_id_if_loaded(&self, position: &BlockPos) -> Option<BlockStateId> {
    if !self.is_in_build_limit(*position) {
        return None;
    }

    let (chunk_coordinate, relative) = position.chunk_and_chunk_relative_position();
    self.level.read_chunk_sync(&chunk_coordinate, |chunk| {
        chunk
            .section
            .get_block_absolute_y(relative.x as usize, relative.y, relative.z as usize)
    })?
}
```

`crates/pumpkin-core/src/world/mod.rs:6441-6444`

```rust
pub fn get_block_state_id(&self, position: &BlockPos) -> BlockStateId {
    self.get_block_state_id_if_loaded(position)
        .unwrap_or(Block::AIR.default_state.id)
}
```

(`read_chunk_sync` is `self.loaded_chunks.get(coordinates).map(..)`,
`crates/pumpkin-world/src/level.rs:913-919`.)

- `get-block-state-id` / `get-block-state` / `get-block` / `get-block-id` on an unloaded chunk
  (or outside the build limit) → **air, indistinguishable from real air**. No blocking, no I/O.
- `set-block-*` on an unloaded chunk → **silently lost**. `write_block_state_if` returns `None`,
  the "replaced" state is assumed air, and `on_block_state_set` still runs with that assumption
  (`world/mod.rs:5490-5503`): if the new state is not air, the placed-callback and a lighting
  update may run for a block that was never written, and no client notification happens (the
  `get_block_state_id(position) == block_state_id` check fails). No error reaches the plugin.
- Only way to tell: `world.get-chunk(cx, cz)` returns `none` for an unloaded chunk
  (`crates/pumpkin-wasm-host-v0_1/src/world.rs:611-632`).

#### Cost of one call

- **Read (`world.get-block-state-id`)**: synchronous host import, no async hop. One concurrent
  map lookup of the chunk + section read. `get-block-state` and `get-block` additionally build a
  sizeable WIT record (`block-state` / `block`) per call — prefer the `-id` variants and cache
  `block-state-to-info` / `get-block-by-id` results in the guest.
- **Write (`world.set-block-state` and the three `set-block*` variants)**: each call is
  `pump_blocking` → one `tokio::spawn_blocking` task + oneshot round trip
  (`world.rs:147-167`), then `World::set_block_state`: chunk write, mark dirty, then
  `on_block_state_set` (below): block-entity replace/removal, `on_state_replaced`,
  `on_block_placed` (+ fluid placed), queueing the client update, neighbour updates, shape
  updates (`block_registry.prepare` / `update_neighbors`), POI update (takes the `portal_poi`
  mutex), and a light update when light properties differ. Any events these trigger
  (`block-physics`, `block-from-to`, ...) re-enter your plugin if you registered them.

#### What each flag does (`on_block_state_set`)

`crates/pumpkin-core/src/world/mod.rs:5573-5667`

```rust

fn on_block_state_set(
    self: &Arc<Self>,
    position: &BlockPos,
    replaced_block_state_id: BlockStateId,
    block_state_id: BlockStateId,
    flags: BlockFlags,
) -> BlockStateId {
    if !flags.contains(BlockFlags::FORCE_STATE) && replaced_block_state_id == block_state_id {
        return block_state_id;
    }

    let old_block = Block::from_state_id(replaced_block_state_id);
    let new_block = Block::from_state_id(block_state_id);
    let is_new_block = old_block != new_block;
    let block_moved = flags.contains(BlockFlags::MOVED);

    if is_new_block
        && old_block.default_state.block_entity_type != u16::MAX
        && old_block.default_state.block_entity_type
            != new_block.default_state.block_entity_type
        && let Some(entity) = self.get_block_entity(position)
    {
        if !flags.contains(BlockFlags::SKIP_BLOCK_ENTITY_REPLACED_CALLBACK) {
            entity.on_block_replaced(self, position);
        }
        self.remove_block_entity(position);
    }

    if is_new_block && (flags.contains(BlockFlags::NOTIFY_NEIGHBORS) || block_moved) {
        self.block_registry.on_state_replaced(
            self,
            old_block,
            position,
            replaced_block_state_id,
            block_moved,
        );
    }

    if !flags.contains(BlockFlags::SKIP_BLOCK_ADDED_CALLBACK) && is_new_block {
        self.on_block_placed(
            position,
            new_block,
            block_state_id,
            replaced_block_state_id,
            block_moved,
        );
    }

    // Level.java setBlock
    if self.get_block_state_id(position) == block_state_id {
        if flags.contains(BlockFlags::NOTIFY_LISTENERS) {
            self.send_block_updated(position, replaced_block_state_id, block_state_id);
        }

        if flags.contains(BlockFlags::NOTIFY_NEIGHBORS) {
            self.update_neighbors_at(position, old_block, None);
            if block_state_id.has_analog_output_signal() {
                self.update_neighbour_for_output_signal(position, new_block);
            }
        }

        if !flags.intersects(BlockFlags::MOVED | BlockFlags::UPDATE_KNOWN_SHAPE) {
            let mut neighbour_update_flags = flags;
            neighbour_update_flags.remove(BlockFlags::NOTIFY_NEIGHBORS);
            neighbour_update_flags.remove(BlockFlags::SKIP_DROPS);
            self.block_registry.prepare(
                self,
                position,
                old_block,
                replaced_block_state_id,
                neighbour_update_flags,
            );
            self.block_registry
                .update_neighbors(self, position, neighbour_update_flags);
            self.block_registry.prepare(
                self,
                position,
                new_block,
                block_state_id,
                neighbour_update_flags,
            );
        }

        self.update_poi(position, replaced_block_state_id, block_state_id);
    }

    let old_state = replaced_block_state_id.to_state();
    let new_state = block_state_id.to_state();
    if pumpkin_world::lighting::LightEngine::has_different_light_properties(
        old_state, new_state,
    ) {
        self.level
            .light_engine
            .update_lighting_at(&self.level, *position);
```

| Flag | Effect in this code |
|---|---|
| `notify-neighbors` | `on_state_replaced` for the old block (when the block type changed), `update_neighbors_at` (→ `block-physics` per neighbour update), comparator output updates |
| `notify-listeners` | `send_block_updated` → queues the change for clients (`register_block_change`) |
| `force-state` | do not early-return when old == new |
| `skip-drops` | not read by `set_block_state` itself (only stripped before shape updates); meaningful for `break_block` |
| `moved` | treated as a piston move: `on_state_replaced(.., moved = true)`, `on_placed(.., moved)`, and **skips the shape-update block** |
| `skip-redstone-wire-state-replacement` | passed through to the shape-update calls |
| `skip-block-entity-replaced-callback` | skips `entity.on_block_replaced` — the block entity is still removed |
| `skip-block-added-callback` | skips `on_block_placed` (block + fluid placed callbacks) |

Core also has `UPDATE_KNOWN_SHAPE` (`crates/pumpkin-world/src/world.rs:40-43`), which skips shape
updates without the `moved` semantics, but it is **not exposed** in the WIT flags
(`from_wit_block_flags`, `world.rs:102-129`).

Empty flags = write + block-entity handling + `on_block_placed` + shape updates + POI +
lighting, **no client update**.

**Client updates:** yes, with `notify-listeners` — but not one packet per call. Changes are
collected in `unsent_block_changes` and flushed once per tick, grouped by chunk section
(`flush_block_updates`, `crates/pumpkin-core/src/world/mod.rs:1880`, called from `Server::tick`,
`server/mod.rs:1240`, `:1245-1249`). A single change in a section goes out as `CBlockUpdate`
(+ block-entity data); the multi-change branch was not read in full.

**Lighting:** recomputed per write when `LightEngine::has_different_light_properties(old, new)`
(`world/mod.rs:5656-5664`), independent of flags. How light changes reach clients was not traced.

**Cheapest `world.set-block-state` combination that still updates clients:**
`notify-listeners | skip-block-added-callback` (add `skip-block-entity-replaced-callback` when
overwriting block entities whose replace-callback you do not want). This still performs shape
updates for neighbours (cannot be disabled from WIT without `moved`), POI and lighting, and
still costs one blocking-pool hop per block. Blocks that rely on their placed-callback will not
get it.

#### Bulk / batch APIs

**There is no fill, region, snapshot, or batched get/set API for live worlds.** The only bulk
operations in v0.1 are the `chunk-buffer` fills, which exist only during custom generation.

The **`chunk` resource** is the practical bulk path:

`crates/pumpkin-plugin-wit/v0.1/world.wit:642-660`

```wit
resource chunk {
    /// Gets the chunk's X coordinate.
    get-x: func() -> s32;

    /// Gets the chunk's Z coordinate.
    get-z: func() -> s32;

    /// Gets the block state ID at the specified position relative to the chunk.
    /// X and Z must be in the range [0, 15].
    get-block-state-id: func(pos: block-pos) -> u16;

    /// Gets detailed block state information at the specified position relative to the chunk.
    /// X and Z must be in the range [0, 15].
    get-block-state: func(pos: block-pos) -> block-state;

    /// Sets the block state at the specified position relative to the chunk.
    /// X and Z must be in the range [0, 15].
    set-block-state: func(pos: block-pos, state: u16);

```

- `world.get-chunk(x, z)` returns `none` for unloaded chunks (it never loads). The resource
  holds a `Weak` to the chunk; methods **trap the guest call** with
  `wasmtime::Error::msg("Chunk unloaded")` if the chunk has been dropped since
  (`world.rs:1332-1334`, `:1413-1415`) — a trap fails the whole handler/task, it is not a
  recoverable `result`. Re-fetch the chunk each time instead of caching the handle.
- Positions are **chunk-relative x/z (0..15) with absolute y**.
- `chunk.get-block-state-id` avoids the chunk-map lookup and build-limit check of the world
  variant; still one host call per block.
- `chunk.set-block-state` is **much cheaper** than `world.set-block-state`:

`crates/pumpkin-wasm-host-v0_1/src/world.rs:1406-1433`

```rust
fn set_block_state(
    &mut self,
    chunk: Resource<WitChunk>,
    pos: WitBlockPos,
    state: u16,
) -> wasmtime::Result<()> {
    let chunk_res = self.get(&chunk)?;
    let (world, chunk_data) = &chunk_res;
    let Some(chunk_data) = chunk_data.upgrade() else {
        return Err(wasmtime::Error::msg("Chunk unloaded"));
    };

    let Some(state) = BlockStateId::new(state) else {
        return Err(wasmtime::Error::msg("Invalid BlockStateId"));
    };

    let replaced =
        chunk_data.set_block_absolute_y(pos.x as usize, pos.y, pos.z as usize, state);

    if replaced != state {
        chunk_data.mark_dirty(true);
        let absolute_pos =
            BlockPos::new(chunk_data.x * 16 + pos.x, pos.y, chunk_data.z * 16 + pos.z);
        world.register_block_change(absolute_pos, state);
    }

    Ok(())
}
```

  It is a plain synchronous host call (no `spawn_blocking`), writes the chunk directly, marks it
  dirty and queues the client update. It performs **no** callbacks, neighbour/shape updates,
  block-entity creation/removal, POI update or **lighting update**. Clients are still updated
  (same per-tick flush). For large edits of simple blocks this is the path to use; handle block
  entities with `world.set-block-entity-nbt` and expect stale lighting (severity not verified).
- Throughput is bounded by one WASM↔host call per block either way. Spread large edits over
  ticks with a per-tick budget.

Block entities in bulk: `world.get-block-entity-nbt(pos) -> option<list<u8>>` and
`world.set-block-entity-nbt(pos, nbt-data) -> result<_, string>` (`world.wit:925-929`, host
`world.rs:997-1043`) round-trip a block entity as raw unnamed NBT, overriding x/y/z with the
given position. Malformed NBT **traps** (`map_err(|e| wasmtime::Error::msg(..))?`) instead of
returning `err`.

### 2.3 Chunk loading control

**None.** There is no host function to load, force-load, ticket, or keep a chunk loaded in
`world.wit`, `server.wit`, `player.wit` or `context.wit` (the only chunk functions are
`world.get-chunk` and `set-chunk-generator`). No code in `crates/pumpkin-wasm-host-v0_1` calls
`get_or_fetch_chunk` or touches tickets.

- "Is it loaded?" → `world.get-chunk(x, z)` is `some`.
- Chunks get into `loaded_chunks` through player view distance (the chunker) and through
  internal `Level::get_or_fetch_chunk` calls (`crates/pumpkin-world/src/level.rs:671-686`) made by
  core for player spawn/respawn/teleport-world centre chunks, respawn-point validation and
  portal search (`world/mod.rs:3587`, `:4270`, `entity/player.rs:2200`, `world/portal/*`). None is
  reachable as "load chunk X" from a plugin without moving a player there.
- `/forceload` exists as a command (`crates/pumpkin-core/src/command/commands/forceload.rs`) and
  could be run through `server.execute-command`, but as read here it only inserts into
  `world.forced_chunks`, which feeds the *active (ticking) chunk* tracker and is only counted for
  chunks that are already loaded (`world/mod.rs:450-510`, `world/active_chunks.rs:117-138`). It
  does not appear to add a load ticket, so it should not be relied on to load or keep chunk data
  in memory (not tested). It acts on the command source's world; the console source uses the
  default world, so targeting a custom world needs a player sender in it.
- Consequence: block reads/writes and block-entity access only work in chunks that happen to be
  loaded, in practice near a player.

### 2.4 Entities

`spawn-entity: func(entity-type: entity-type, pos: position) -> entity;` (`world.wit:901`), host
`world.rs:1201-1223`: builds the entity with `pumpkin_core::entity::r#type::from_type` and calls
`World::spawn_entity` (fires `entity-spawn`; **if a handler cancels it the function still
returns an entity handle** for an entity that was never added — the `bool` result is discarded).

**Supported types:** every variant of the WIT `entity-type` enum is accepted (index lookup into
`EntityType::ALL`, `crates/pumpkin-wasm-host-v0_1/src/entity.rs:908-916`). Present in
`entity-types.wit`: `armor-stand` (:10), `block-display` (:20), `falling-block` (:57),
`interaction` (:76), `item` (:78), `item-display` (:79), `mannequin` (:91), `marker` (:92),
`text-display` (:142). Dedicated server-side constructors exist for armor stand, the three
displays, interaction, marker, item, falling block
(`crates/pumpkin-core/src/entity/type.rs:246-250`, `:273-281`, `:317-318`). Types without a
dedicated arm fall back to a bare `Entity` or generic `LivingEntity` (`type.rs:355-361`);
`mannequin` appears to be one of those (no `MANNEQUIN` arm was found in that match) — behaviour
not verified.

Display/interaction configuration (`crates/pumpkin-plugin-wit/v0.1/display.wit`, host
`display.rs`, no stub markers found): `display-entity::from-entity(entity)`,
`block-display-entity.set-block-state-id`, `item-display-entity.set-item(option<item-stack>)` +
`set-item-display-mode`, `text-display-entity.set-text` etc.,
`interaction-entity.set-width/height/response`, `get-last-attacker/get-last-interaction`. The
`from-entity` functions return `none` when the entity is not of that kind.

**Item entities with a specific stack: not possible through the API.**
- `spawn-entity(item, pos)` creates `ItemEntity::new_empty` — a stack of **air**
  (`type.rs:281`, `crates/pumpkin-core/src/entity/item.rs:149-161`).
- There is no item-entity resource, no stack getter/setter, no `drop-item` / `spawn-item` /
  `drop-stack` function in the v0.1 WIT (searched `world.wit`, `player.wit`, `inventory.wit`,
  `item-stack.wit`, `display.wit`, `block-entity.wit`, `server.wit`; the host has no reference
  to `ItemEntity` outside generated packet code).
- Consequently a plugin also **cannot read the stack of an existing item entity**.
- Untested workaround: `server.execute-command("summon minecraft:item <x> <y> <z> {Item:{...}}", sender)`
  — `/summon` accepts an NBT argument (`crates/pumpkin-core/src/command/commands/summon.rs:122-136`).
  Commands act in the source's world, so for a custom world the sender must be a player in that
  world (console → default world). Whether item NBT loading works was not verified.
- Alternative for visuals only: `item-display` entities via `set-item`.

`get-entities: func() -> list<entity>;` (`world.wit:904`, host `world.rs:873-891`): returns
**all players plus all non-player entities of the world**, inserting one resource-table entry
per entity per call. O(n) handles the guest must drop; do not call per tick in a populated
world. There is no get-by-id/uuid lookup on the world.

`entity.get-nearby-entities(x, y, z)` (`world.wit:479`, host `entity.rs:378-405`): box of
half-extents x/y/z around the entity, answered from the world's spatial index
(`get_entities_at_box`, `crates/pumpkin-core/src/world/mod.rs:4701-4706`). The query runs over
`world.entities`, so **players are not included**; the entity itself is excluded.

`entity.teleport(pos, world-ref)` (`world.wit:417`, host `entity.rs:755-772`) calls
`EntityBase::teleport(pos, None, None, world)`. For **non-player entities the world argument
does not move the entity between worlds**: the default implementation
(`crates/pumpkin-core/src/entity/mod.rs:397-405`) calls `Entity::teleport`, which sets the
position and broadcasts `CEntityPositionSync` to the *given* world's chunk viewers
(`entity/mod.rs:4687-4727`); the entity stays in its original world's entity list. Cross-world
movement of non-player entities is not available — remove and respawn in the target world. No
`entity-teleport` event. The `%world` argument is an owned handle and is consumed by the call
(`state.take(world)`). For players the same function uses the player implementation (§2.5).

`entity.remove()` (`world.wit:493`, host `entity.rs:574-578`) → `World::remove_entity`
(`world/mod.rs:5343`): marks removed, detaches vehicle/passengers, untracks and removes from the
entity list. Synchronous; no event (`entity-remove` is never fired). Calling it on a player was
not analysed.

**Entity custom data** (`set/get/remove/has-custom-data`, `world.wit:508-514`): stored in
`Entity.custom_data` and written into the entity's NBT under `"data"` when non-empty
(`crates/pumpkin-core/src/entity/mod.rs:5971-5977`), so it is saved with the entity. The
read-back side on load was not verified.

### 2.5 Players

```wit
teleport: func (position: position, yaw: option<f32>, pitch: option<f32>, %world: %world);          // player.wit:988
teleport-world: func (world-ref: %world, position: position, yaw: option<f32>, pitch: option<f32>); // player.wit:990
respawn: func ();                                                                                   // player.wit:992
get-world: func () -> %world;                                                                       // player.wit:854
set-gamemode: func (mode: game-mode) -> bool;                                                       // player.wit:858
set-camera: func (entity: option<entity>);                                                          // player.wit:919
reset-camera: func ();                                                                              // player.wit:927
send-block-change: func(pos: block-pos, block-id: u16);                                             // player.wit:951
set-respawn-location: func(pos: position);                                                          // player.wit:1194
hide-player: func(other: player);                                                                   // player.wit:1199
show-player: func(other: player);                                                                   // player.wit:1201
get-world-players: func(world-ref: %world) -> list<player>;                                         // player.wit:1432 (free function)
```

**`teleport` vs `teleport-world`**

- `teleport(pos, yaw, pitch, world)` (host `player.rs:3009-3033`) → the player's `teleport`
  (`crates/pumpkin-core/src/entity/player.rs:7650-7681`):
  - same world (`Arc::ptr_eq`): `request_teleport` (fires **player-teleport**, cancellable) +
    position sync to other viewers. Synchronous.
  - different world: **spawns a detached task** running `teleport_world` and returns
    immediately — the player is *not yet* in the new world when the host call returns.
- `teleport-world(world, pos, yaw, pitch)` (host `player.rs:3035-3060`) runs
  `Player::teleport_world` to completion (`runtime.block_on` on the blocking pool) before
  returning. It fires **player-change-world** (cancellable, can redirect), then moves the player
  (remove from old world without a leave event, add to new, `CRespawn` with the new dimension,
  abilities/held-slot/health resync, world info, centre chunk), then `request_teleport` (fires
  **player-teleport**), then **player-changed-world** (`entity/player.rs:4585-4725`).
- Prefer `teleport-world` for cross-world moves (deterministic completion) and `teleport` for
  same-world moves (`teleport-world` has no same-world fast path).
- The client is told the **dimension type** of the target world (`new_world.dimension`); a custom
  world looks to the client like the overworld/nether/end it was created as. Moving between two
  worlds of the same dimension type sends a `CRespawn` for the same dimension (client behaviour
  not tested).
- Both consume the `%world` handle passed in.

**`set-gamemode`** (host `player.rs:2866-2880`) → `Player::set_gamemode`; returns `false` when
unchanged or cancelled by `player-gamemode-change`.

**`set-camera(option<entity>)` / `reset-camera`** (host `player.rs:1476-1510`) →
`set_camera_entity_id` / `reset_camera` (sends `CSetCamera`,
`crates/pumpkin-core/src/entity/player.rs:3710-3716`). The `entity` handle is consumed.

**`set-respawn-location(pos)`**: **dead store.** It writes `Player.respawn_location`
(`crates/pumpkin-core/src/entity/player.rs:4369-4375`), a field that is read only by the matching
getter; the respawn logic uses a different field, `respawn_point` (`calculate_respawn_point`,
`entity/player.rs:2171`). It has no dimension/world parameter and no effect on where the player
respawns. Use the `player-spawn-location` event.

**How respawn picks the world** (`World::respawn_player`, `crates/pumpkin-core/src/world/mod.rs:4206-4386`):
by **dimension**, not by world. With no valid respawn point the target dimension is the default
overworld's. If the player's current world has that same dimension (e.g. a custom
overworld-type world) no world change happens: the player **respawns in the current custom
world, at the main world's spawn x/z** (Y computed from the *default* world's top block). If the
dimension differs, the target is the first world with that dimension (a default world) and
`player-change-world` fires, letting a blocking handler substitute `new-world`/`position`. So for
death handling in custom worlds: set coordinates via `player-spawn-location`; to send the player
to a different world of the same dimension type, call `teleport-world` after `player-respawn`.

**`respawn()`** (host `player.rs:3062-3075`) → `Player::respawn` → `respawn_player(self, false)`:
runs the full respawn sequence above.

**`hide-player` / `show-player`**: **no visible effect.** They only insert/remove a UUID in
`Player.hidden_players` (`entity/player.rs:4377-4389`); the only readers are `can-see` /
`can-see-player`. A search of `pumpkin-core` for `hidden_players` / `.can_see(` finds only these
accessors — nothing in tracking or packet code consults the set. The `other` handle is consumed.

**`send-block-change(pos, block-id)`** (host `player.rs:1657-1671`): sends one block-update
packet to that player only. Despite the parameter name the value is used as a **block state id**
(`Player::send_block_change(location, state_id)`, `entity/player.rs:2805-2814`).
`reset-block-change(pos)` resends the real state. One packet per call, no batching.

**Which world is a player in?** `player.get-world()` (host `player.rs:1312-1320`) returns a fresh
handle to `player.world()`. To identify it:

- `world.get-id()` and `world.get-name()` are **the same thing**: the world's root folder name
  (`world.rs:579-581`, `:1075`; `get_world_name`, `crates/pumpkin-core/src/world/mod.rs:584-591`).
- **All default worlds share one name.** Overworld, nether and end are created with the same
  root folder (`into_level(dim.clone(), &config, world_path.clone(), seed)`,
  `server/mod.rs:433-434`), so all three return `<default_level_name>` (e.g. `"world"`). The WIT
  comment's `"world_nether"` example does not match this code.
- `world.get-dimension()` returns `dimension.minecraft_name` (`world.rs:687-689`), e.g.
  `"minecraft:overworld"` (the core code compares against `"minecraft:the_nether"` /
  `"minecraft:the_end"` for the other two, `entity/player.rs:2124-2125`). A custom world returns
  the dimension type it was created with.
- So: default worlds are distinguished by dimension only; custom worlds by name. The unique key
  is the pair **(name, dimension)** — that is also what `create_world` matches on. There is no
  stable world id in the API (core has a random per-run `World.uuid`, not exposed).
- `server.get-world-by-name(name)` matches folder name **or** dimension name and returns the
  first hit (`server.rs:184-203`).
- `get-world-players(world)` / `server.get-players-in-world(world)` list the world's players.

### 2.6 Block entities / containers

Yes — containers at a position can be read and modified, as long as the block entity is loaded.

```wit
// world.wit:922
get-block-entity: func(pos: block-pos) -> option<block-entity-type>;
```

`block-entity-type` is a variant with one case per block-entity kind
(`crates/pumpkin-plugin-wit/v0.1/block-entity.wit:369-423`); the host downcasts the live block
entity and returns the matching resource (`crates/pumpkin-wasm-host-v0_1/src/world.rs:332-407`).
Chest, barrel and hopper resources expose `get-container` (other container-like kinds were not
checked one by one):

`crates/pumpkin-plugin-wit/v0.1/block-entity.wit:23-33`

```wit
resource container-block-entity {
    get-block-entity: func() -> block-entity;
    /// Returns the generic inventory handle for this container.
    get-inventory: func() -> inventory;
    get-size: func() -> u32;
    is-empty: func() -> bool;
    get-stack: func(slot: u32) -> option<item-stack>;
    set-stack: func(slot: u32, stack: option<item-stack>);
    remove-stack: func(slot: u32) -> option<item-stack>;
    clear: func();
}
```

`crates/pumpkin-plugin-wit/v0.1/block-entity.wit:89-93`

```wit
resource chest-block-entity {
    get-block-entity: func() -> block-entity;
    get-container: func() -> container-block-entity;
    viewer-count: func() -> u32;
}
```

`crates/pumpkin-plugin-wit/v0.1/block-entity.wit:135-139`

```wit
resource barrel-block-entity {
    get-block-entity: func() -> block-entity;
    get-container: func() -> container-block-entity;
    viewer-count: func() -> u32;
}
```

`crates/pumpkin-plugin-wit/v0.1/block-entity.wit:272-276`

```wit
resource hopper-block-entity {
    get-block-entity: func() -> block-entity;
    get-container: func() -> container-block-entity;
    get-cooldown: func() -> s32;
}
```

and the generic inventory:

`crates/pumpkin-plugin-wit/v0.1/inventory.wit:8-38`

```wit
resource inventory {
    /// Returns the number of slots in this inventory.
    get-size: func() -> u32;

    /// Returns true if all slots in this inventory are empty.
    is-empty: func() -> bool;

    /// Returns the item in the specified slot index, or none if empty.
    get-item: func(slot: u32) -> option<item-stack>;

    /// Sets the item in the specified slot index.
    set-item: func(slot: u32, item: option<item-stack>);

    /// Removes and returns the item in the specified slot index.
    remove-item: func(slot: u32) -> option<item-stack>;

    /// Clears all items from this inventory.
    clear: func();

    /// Returns all items in this inventory as a list of slots.
    get-all-items: func() -> list<option<item-stack>>;

    /// Sets all items in this inventory from a list.
    set-all-items: func(items: list<option<item-stack>>);

    /// Counts the total number of items with the given ID in this inventory.
    count-item: func(item-id: string) -> u32;

    /// Checks if the inventory contains at least one item with the given ID.
    contains-item: func(item-id: string) -> bool;
}
```

Exact call chain for "the chest at pos":
`world.get-block-entity(pos)` → match `block-entity-type::chest-block-entity(c)` (or `barrel-…`,
`hopper-…`) → `c.get-container()` → either `get-stack/set-stack/remove-stack/clear` directly
or `.get-inventory()` → `count-item(id)` / `contains-item(id)` / `get-all-items()`.

- The inventory handle wraps the live inventory (`InventoryProvider::Generic(inventory)`,
  `crates/pumpkin-wasm-host-v0_1/src/block_entity.rs:274-282`). No stub markers were found in
  `block_entity.rs` / `inventory.rs` (no `todo!`, `unimplemented!`, "not supported"); the
  individual inventory method bodies were not all read.
- **Searching containers for an item:** per container yes (`contains-item` / `count-item`, by
  item id string). **Across a region: no API.** There is no "list block entities in
  chunk/world"; you must already know the positions or probe coordinates with
  `get-block-entity`.
- Double chests: how the two halves are exposed was not verified.
- Per-block-entity custom data exists (`block-entity.wit:13-20`).
- Raw NBT alternative: `world.get-block-entity-nbt` / `set-block-entity-nbt` (§2.2).

### 2.7 Game rules and world settings

```wit
// world.wit:949-952
get-game-rule: func(rule: game-rule) -> game-rule-value;
set-game-rule: func(rule: game-rule, value: game-rule-value);
```

`crates/pumpkin-plugin-wit/v0.1/game-rules.wit:65-68`

```wit
variant game-rule-value {
  int(s32),
  %bool(bool),
}
```

Rules available (`crates/pumpkin-plugin-wit/v0.1/game-rules.wit:4-63`) include `advance-time`
(daylight cycle), `advance-weather`, `spawn-mobs`, `spawn-monsters`, `spawn-patrols`,
`spawn-phantoms`, `spawn-wandering-traders`, `spawn-wardens`, `spawner-blocks-work`,
`mob-griefing`, `keep-inventory`, `immediate-respawn`, `random-tick-speed`, `fall-damage`,
`fire-damage`, `drowning-damage`, `freeze-damage`, `pvp`, `tnt-explodes`, `block-drops`,
`entity-drops`, `mob-drops`, `natural-health-regeneration`, `respawn-radius`, ...

**They are not per world.** `set-game-rule` clones the world's `level_info`, changes the rule
and stores it back (`crates/pumpkin-core/src/world/mod.rs:936-948`) — and `level_info` is the one
`Arc<ArcSwap<LevelData>>` shared by every world, including plugin-created ones (§2.1). Setting
`spawn-mobs = false` or `advance-time = false` through a custom world's handle changes it for
the whole server. A type mismatch (int for a bool rule) is silently ignored. Which rules the
server actually honours was not audited.

Per-world state that *is* separate (fields on `World`, `world/mod.rs:407-430`):

- **Time:** `get-time-of-day` / `set-time-of-day(time)` / `get-world-age` (`world.wit:829-835`;
  `level_time` is a per-world field, `set_time_of_day` at `world/mod.rs:2812-2822`). Whether time
  advances is the global `advance-time` rule.
- **Weather:** `is-raining` / `set-raining` / `is-thundering` / `set-thundering`
  (`world.wit:850-859`); per-world `weather` field. `set_raining` fires `weather-change` with
  `get_world_from_dimension(&self.dimension)` as its world, i.e. the *default* world of that
  dimension even when called on a custom world (`world/mod.rs:2845-2856`).
- **World border:** `get-world-border()` resource (`world.wit:704-761`); per-world field.
- **Scoreboard:** `get-scoreboard()`; per-world field.
- **World custom data:** `set/get/remove/has-custom-data` (written to
  `pumpkin_custom_data.nbt` in the world folder on `save`).

Not settable from v0.1: **difficulty** (only `server.get-difficulty`, `server.wit:161`), spawn
location (only `world.get-spawn-location`, and it reads the shared `level_info`), seed,
per-world game rules.

### 2.8 Stubs, no-ops and misleading implementations

A search for `todo!`, `unimplemented!`, "not implemented", "unsupported", "not supported" over
`world.rs`, `server.rs`, `entity.rs`, `block_entity.rs`, `living_entity.rs`, `display.rs`,
`inventory.rs`, `item_stack.rs`, `context.rs`, `scheduler.rs` in
`crates/pumpkin-wasm-host-v0_1/src` found **no** `todo!`/`unimplemented!`. The functional gaps
found by reading the code are:

| API | Reality |
|---|---|
| `player.set-respawn-location` / `get-respawn-location` | Dead field; never used for respawning (`crates/pumpkin-core/src/entity/player.rs:4369-4375`) |
| `player.hide-player` / `show-player` (and `can-see`, `can-see-player`) | Only maintain a set; no packets, no tracker effect (`entity/player.rs:4377-4401`) |
| `world.get-id` | Identical to `get-name` (folder name); not unique among default worlds (`world.rs:579-581`) |
| `world.save` | Always returns `ok` (`world.rs:1239-1249`) |
| `world.create-explosion(.., create-fire, ..)` | `create-fire` is ignored (`_create_fire`, `world.rs:1183`) |
| `world.spawn-entity` | Returns a handle even if `entity-spawn` was cancelled; `item` spawns an air stack |
| `world.set-block-*` on unloaded chunk | Silently lost; reads return air |
| `chunk.*` after the chunk was unloaded | Traps the guest call (`"Chunk unloaded"`) |
| `world.set-block-entity-nbt` with bad NBT | Traps instead of returning `err` (`world.rs:1030-1032`) |
| `entity.teleport(pos, world)` for non-players | Position only; the world argument does not transfer the entity |
| `entity.get-max-air` | Constant `MAX_AIR`, ignores the entity (`entity.rs:570-572`) |
| `entity.get-nearby-entities` | Never returns players |
| `player.send-block-change(pos, block-id)` | Value is a block **state** id |
| `world.set-game-rule` | Server-global, not per world |
| `server.unload-world` / `get-world-by-name` | Match folder name **or** dimension name, first hit wins |
| Event priority | Stored, never used |
| Packet events | Typed `packet` is read-only; only raw id/payload/cancel are applied (`events/server.rs:57-75`, `:106-120`) |
| `inventory-click` | `clicked-item` / `cursor` changes are dropped (`events/player.rs:209-210`); `number-key` loses its key (`events/mod.rs:186`, use `hotbar-button`) |
| Events never fired (from the requested list) | `block-multi-place`, `block-fade`, `entity-remove`, `chunk-load`, `chunk-save`, `chunk-unload`, `world-load` (for plugins). Others with zero references outside their definitions include `entity-combust-by-block/-entity`, `entity-portal-enter/-exit`, `player-portal`, `player-pre-login`, `player-command-preprocess`, `player-hide-entity/show-entity`, `hanging-*`, `fluid-level-change`, `entity-block-form`; `chunk-populate` and `entities-load/unload` sit in uncalled helpers |
| Events fired only for a narrow case | `block-form` (basalt), `block-grow` (crops), `block-spread` (fire), `entity-change-block` (enderman pickup), `entity-teleport` (random teleport), `creature-spawn` (eggs/buckets/dispensers), `inventory-move-item` (hopper push), `player-spawn-location` (respawn), `prepare-anvil` (rename) |

---

## 3. Porting implications (short)

1. **Protection logic** has to combine `player-interact`, `block-place`, `block-break`
   (`player` set / unset), `block-explode` + `entity-explode` (all-or-nothing, by centre),
   `block-piston-*`, `block-from-to`, `block-burn`/`block-spread`, `entity-damage`. Many of these
   carry **no world**, so position-only checks are ambiguous once more than one world uses the
   same coordinates. Where a player is present use `player.get-world()`; for player-less events
   the world cannot be determined from the event.
2. **Bulk block edits**: use `world.get-chunk` + `chunk.set-block-state` inside a per-tick budget,
   and handle block entities and lighting separately. Never assume a chunk is loaded.
3. **Multi-world**: re-create every custom world and re-attach its generator in `on_load`; keep
   your own player→world mapping and restore it on `player-join`; handle respawn with
   `player-spawn-location` / `player-respawn` + `teleport-world`; treat game rules and the spawn
   point as global.
4. **Items on the ground**: cannot be created with a chosen stack or inspected. Design around
   inventories (`player.get-inventory`, container inventories) or item displays, or accept the
   untested `/summon` route.
5. **Handlers are synchronous on the tick path and serialized per plugin**: keep every blocking
   handler O(1), avoid registering hot events (`block-physics`, `block-from-to`, `player-move`,
   packet events) unless needed, and never rely on priority.
