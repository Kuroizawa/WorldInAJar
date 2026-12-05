# Third-party integrations: Distant Horizons support and PumpkinVoice

Research date 2026-12-05. Sources read and builds/runs done in a scratch directory (never in the repo):

| Source | Revision |
| --- | --- |
| `filiphsps/pumpkin-plugins`, package `packages/distant-horizons-support-pumpkin` (TypeScript) | `02fc90ae5c` (2026-10-21), release `distant-horizons-support-pumpkin-v0.1.1` |
| `hmdnnrmn/PumpkinVoice` (Rust) | `b9c7d32` (2026-10-07), release `1.2.0` |
| `henkelmax/simple-voice-chat` (the client mod and reference server PumpkinVoice copies), branch `26.3` | `1661572` (2026-11-29) |
| `Pumpkin-MC/pumpkin-plugin-wit` (the WIT repo the DH plugin pins) | `4d7a501` (pin) .. `HEAD` |
| Our server host: `.reference/pumpkin-master` | `f8a6960` |

Paths below are given as `DH:` = `pumpkin-plugins/packages/distant-horizons-support-pumpkin/`,
`KIT:` = `pumpkin-plugins/tools/`, `PV:` = `PumpkinVoice/`, `SVC:` = `simple-voice-chat/`,
`HOST:` = `.reference/pumpkin-master/`. Anything I inferred without reading code or running it is
marked **UNVERIFIED**.

## Summary

| Integration | Verdict | Recommended mechanism | Needed upstream |
| --- | --- | --- | --- |
| **Distant Horizons** (`DistantHorizonsSupportPumpkin` 0.1.1) | No hook exists, and the plugin's config cannot express a per-world cap (only `height` and `sample_biomes_3d` per world; `render_distance` is global with a minimum of 4). Without action, the interior world gets full LOD service under its own level key `world_in_a_jar`. Running both that plugin and our own DH replies **conflicts**. | **(ii) defer to that plugin when it is present.** Detect it with an IPC probe and switch our own DH protocol code off. When it is absent, keep our own implementation, retargeted to **protocol 16** (DH 3.3.4). | A per-world LOD policy in their config: `[worlds."<world>"] lods = false` / `render_distance = 0` (about 15 lines). Optionally an IPC hook `cap-player` / `restore-player` (about 60 lines). Also a rebuild against the current v0.1 WIT: the 0.1.1 release **does not load** on our server. |
| **PumpkinVoice** (`pumpkin_voice` 1.2.0, Simple Voice Chat protocol 20) | No hook. It has no IPC handler, no events and no addon API. All routing is hard-coded: the same world plus a distance check on live positions. Nothing in the requirement list can ship with zero changes, because cross-world audio, overrides and volume all need code inside PumpkinVoice. Our plugin cannot reach the audio: it travels over PumpkinVoice's own UDP socket under per-player AES keys. | **Stage 2: a small upstream IPC hook** (zones, per-player body overrides, selector routes). Our plugin pushes topology changes only, never per-frame data. **Stage 3: muffling inside PumpkinVoice** with a pure-Rust Opus transcode. Measured cost: 0.15–0.29 ms per 20 ms frame in wasm. | IPC hook of about 400–550 lines plus tests (stage 2), and about 300 lines plus the `opus-pure` dependency (stage 3). The 1.2.0 release **does not load** on our server either. A plain rebuild fixes that (verified). |

The facts the decision rests on:

- **API version.** Both plugins use **WIT v0.1**, not v0.2:
  - DH: `pumpkin:plugin/*@0.1.0` imports in the release binary; pin `KIT:pumpkin-api/wit.lock.json` = `pumpkin-plugin-wit@4d7a501/v0.1`.
  - PV: `pumpkin-plugin-api` (the v0.1 SDK) from Pumpkin master `f1c0871`, `PV:Cargo.lock:438-440`.
  - Both are `wasm32-wasip2` components. DH is TypeScript compiled with Static Hermes, `DH:package.json:70-78`. PV is Rust, `PV:.cargo/config.toml`.
- **Neither released binary loads on our playtest/master build.** I booted a copy of `run/` on port 25650:
  `ERROR Failed to load plugin … Plugin was built against a different iteration of the API: type-checking export func 'handle-event'`.
  - Cause: the v0.1 `event.wit` gained fields after their pins, for example `2576829 fix(plugin): give block burn events a world and position`. Diff of `pumpkin-plugin-wit 4d7a501 → current`: `block-burn-event-data` gained `block-pos` and `target-world`, and `creature-spawn-event-data` gained `player`.
  - PumpkinVoice rebuilt with only `cargo update -p pumpkin-plugin-api` (now `0.2.2+26.3-26.63`, master `07eb55c`) **loads and binds UDP 24454** on our server (`Loaded pumpkin_voice (1.2.0)`).
  - DH needs its WIT pin bumped and a rebuild. I did not build it (pnpm workspace plus the Static Hermes toolchain), so its post-rebuild loading is **UNVERIFIED**.
- **Hooks.**
  - DH: `handleIpcMessage` exists, but it serves only the PumpkinPIE placeholder protocol and refuses every other sender (`KIT:apis/pumpkin-pie-api/src/expansion.ts:63-72`).
  - PV: no `handle_ipc_message`, so the SDK default answers `Err("This plugin cannot receive messages.")` (`HOST:crates/pumpkin-plugin-api/src/lib.rs:469-475`).
  - Neither plugin emits events or reads other plugins' state.
- **Runtime detection is possible with an IPC probe.** `send_ipc_message(name, bytes)` returns the outer `Err(())` when no loaded plugin has that metadata name (`HOST:crates/pumpkin-core/src/plugin/mod.rs:2327-2352`). If the plugin is loaded, it returns `Ok(handler result)`. The v0.1 API has no plugin listing (`HOST:crates/pumpkin-plugin-wit/v0.1/metadata.wit`, `ipc.wit`).
  - Probe `DistantHorizonsSupportPumpkin`: a present plugin answers `Ok(Ok(b'{"ok":false,"error":"Expansion callback refused"}'))` with no side effects and no log.
  - Probe `pumpkin_voice`: a present plugin answers `Ok(Err("This plugin cannot receive messages."))` today.

---

## Part 1 — Distant Horizons support (`DistantHorizonsSupportPumpkin`)

### 1a. What it is

- **It is a full LOD server, not just config.**
  - It answers DH requests from loaded chunks. It captures material, biome and light into 64×64-block sections and keeps memory and disk caches that survive restarts (`DH:README.md` "How it works"; `DH:src/session.ts:51-80`; `DH:src/lod/*`).
  - It cannot load or generate chunks. Unloaded terrain stays pending with backoff (`DH:src/info.ts:38-50`).
- **Protocol.**
  - DH **3.3.4**, network protocol **16** (`DH:src/protocol/constants.ts:1-4`), channel `distant_horizons:msg` (`DH:src/protocol/messages.ts:14-15`).
  - Client → server messages: 3 init `{dimension}`; 4 config; 7 LOD request `{tracker, level, section, [timestamp]}`; 5 cancel; 1 close (`messages.ts:66-123`).
  - Server → client messages: 2 levelInit `{dimension, serverKey, level, time}`; 4 config; 6 reject; 1 close; 8/10 transfer (`messages.ts:125-183`).
  - The type-4 layout in protocol 16 is: `byte generationPlan` (3 = generation disabled, `DH:src/session/protocol.ts:66,70`), `int generationDistance`, three ignored ints, `int generationRate`, `bool realTimeUpdates`, `int realTimeDistance`, `bool syncEnabled`, `int syncDistance`, `int syncRate`, `int bandwidthKbps` (`messages.ts:73-109, 134-149`).
  - **Our research recipe (`pumpkin-workarounds.md` §6) uses protocol 15 and a different type-4 body.** A DH 3.3.4 client would not accept it. Plan 13 A must be retargeted to protocol 16 if we keep our own implementation.
  - The plugin sends `closeSession` to clients using another protocol (`protocol.ts:27-47`).
- **Metadata.**
  - Name `DistantHorizonsSupportPumpkin` (`DH:src/name.ts:2`), version `0.1.1` (`DH:package.json:3`, `DH:CHANGELOG.md`).
  - `dependencies: []` (`KIT:docs/src/info.ts:109-118`).
  - Permissions: `fs.read.data`, `fs.write.data` (`DH:src/info.ts:24-27`), plus `http.outbound` for the Market update check (`DH:README.md` Permissions).
- **API, target and loadability.** WIT v0.1 (see the Summary), `wasm32-wasip2` component, engine `static-hermes`. Their test harness targets Pumpkin release `0.2.0+26.3-26.51` (`KIT:test-harness/src/pumpkin-version.ts:6`). The released 0.1.1 binary **fails to load** on our master build with the `handle-event` type-check error. A rebuild against the current v0.1 WIT is needed.
- **Configuration.**
  - File: `plugins/data/DistantHorizonsSupportPumpkin/config.toml`, TOML, generated from a schema (`DH:src/config/schema.ts`, `DH:src/config/load.ts`). The README says "Changes apply after a server restart". There is no reload command (`DH:README.md` Commands).
  - Global `[support]` section: `render_distance` (default 128, **min 4**, max 4096, `schema.ts:28-33`), request rates, budgets and caches.
  - Per world, keyed by world **name**: only `height` and `sample_biomes_3d` (`schema.ts:110-128`).
  - There is **no per-world render distance or enable flag.**

### 1b. Hooks for other plugins

- **IPC.** `handleIpcMessage(sender, message)` forwards to the PumpkinPIE placeholder router (`DH:src/plugin.ts:142-148`, `DH:src/placeholders/service.ts:46-48`).
  - The router refuses any sender other than the PumpkinPIE provider (`KIT:apis/pumpkin-pie-api/src/expansion.ts:63-72`).
  - There is no message to cap or disable LODs for a player or a world.
- **Events, API, public state.** None. The plugin only consumes Pumpkin events: custom payload, leave, tick, block place/break/grow/spread (`DH:src/plugin.ts:71-120`).
- **Our plugin cannot tell it "player P is in a world capped to N" today.**

### 1c. Can its configuration alone achieve the effect?

**No.** The reasons:

- **How it identifies worlds.**
  - The **level key** is the world **name** (`world.getName()`, `DH:src/platform/peers.ts:39-40`). The **dimension** (`world.getDimension()`) is used only for the init check (`protocol.ts:53-56`) and for the default height (`peers.ts:46-52`).
  - Our interior world `world_in_a_jar` has dimension `minecraft:overworld`. It therefore gets height 384 and a valid level key, and the client gets its **own LOD level `world_in_a_jar`**. This avoids the "interior LODs mixed into the overworld cache" problem our research worried about.
  - On a world change the tick re-announces: `if (peer.level !== client.level …) announce` (`DH:src/session.ts:57-60`). Announcing sends `closeSession("World changed…")`, then levelInit and config (`protocol.ts:133-168`).
- **Consequence for us.** In the interior world the client is served at the **global** `render_distance` (default 128 chunks = 2048 blocks; minimum 4 = 64 blocks).
  - Interior cells are `allocation-stride + cell-gap` apart: 848 blocks by default (`crates/wiaj-core/src/config.rs:55-65`).
  - So LODs of **other jars' interiors** that were ever loaded can show up, and they stay in the plugin's persistent disk cache. That is a visual privacy leak, and it is exactly what the Java version prevented by editing DH Support's per-world config (java-spec 02 §6).
- **Lowering the global distance** to 4 would also cripple the main world.
- **A hack I do not recommend: an invalid world name.** World names that fail `^(?=.{1,150}$)([a-zA-Z0-9_-]+@)?[a-zA-Z0-9_-]+(:[a-zA-Z0-9_-]+)?$` make `openPlayerTerrain` throw (`peers.ts:43-44`). The session is then ended and a warning is logged (`plugin.ts:73-79`, `state.ts:111-119`), and "the client gets no LODs" (`DH:src/info.ts:35`). Renaming the interior world to something like `world.in.a.jar` would disable DH there, but:
  - It breaks world identity for existing servers (plan 13 B).
  - It logs warnings whenever a client speaks.
  - The client receives no `closeSession` on that path. What the DH client then shows is **UNVERIFIED**.

### 1d. Conflict analysis and detection

**If both are active, it is a real conflict.** Both plugins receive every `PlayerCustomPayloadEvent` on `distant_horizons:msg` and both reply:

1. On the client's init, the client gets two levelInits: theirs with level `world_in_a_jar`, ours with our key, for example `wiaj:minecraft:overworld`. It also gets two configs. Which one wins depends on event-handler order and on later re-sends. That is nondeterministic and **UNVERIFIED** client behavior.
2. If our level key wins, every LOD request carries our level. Their `validate` rejects it as `'Wrong world'` (`protocol.ts:231`). If theirs wins, our cap is ignored.
3. Their tick re-announces on every level change (`session.ts:59`). That overrides any one-shot capped config we sent.
4. Our recipe is protocol 15. Against a 3.3.4 client our replies would be malformed or out of date anyway.

**Detection.**

- There is no v0.1 API to list plugins.
- Use the IPC probe: `send_ipc_message("DistantHorizonsSupportPumpkin", b"wiaj-probe")`.
  - `Err(())` means it is not loaded.
  - `Ok(_)` means it is loaded. The router answers the refusal JSON harmlessly (`expansion.ts:69-71`).
- Probe lazily: on the first `distant_horizons:msg` payload, and again every few minutes. Do not probe in `on_load`, because plugin load order is not guaranteed. A probe is one guest call into their plugin, which costs very little.

### 1e. Recommendation

**(ii) Defer entirely to that plugin when it is present.** Our own protocol code stays in place but is disabled whenever the probe finds `DistantHorizonsSupportPumpkin`. Log once at INFO:
`DistantHorizonsSupportPumpkin detected; WorldInAJar's own DH replies are disabled. To hide LODs in the interior world, set [worlds."world_in_a_jar"] … (needs DistantHorizonsSupportPumpkin ≥ <version with per-world policy>)`.

When the plugin is absent, keep our own implementation (plan 13 A), **updated to protocol 16** (layout in §1a):

- Answer init with a distinct level key.
- In the interior world, answer config with `generationPlan = 3`, all distances 0 and `syncEnabled = false`.
- Elsewhere, answer config with the client's own values. Or better, do not answer outside the interior at all, so the client stays in its client-only mode there. Whether a DH 3.3.4 client re-handshakes after an unanswered init is **UNVERIFIED** and needs a client test.

Until upstream adds a per-world policy, document the residual issue: with their plugin installed, the interior world has LODs at the global distance.

**Upstream proposal** (text in §A below). The smallest change that fully covers us is a per-world policy in their schema: `worlds."<world>".lods = false` and/or `worlds."<world>".render_distance` with min 0. `serverConfiguration` would then read the peer's level (`protocol.ts:188-200`). This is the exact equivalent of what the Java version wrote into DH Support's config. It is config-only for the server owner, and our plugin does nothing at runtime. An IPC hook (`cap`/`restore` per player) is optional; it only helps if per-player dynamic caps are ever wanted.

---

## Part 2 — PumpkinVoice (`pumpkin_voice`)

### 2a. What it is

- **Protocol.** A server-side implementation of **Simple Voice Chat** (the `voicechat` mod), compatibility version **20** (`PV:src/net/custom_payloads.rs:21`).
  - TCP side: plugin channels `voicechat:*` for secret, states, groups and categories (`custom_payloads.rs:8-20`).
  - Audio side: its **own UDP socket**, `std::net::UdpSocket` bound non-blocking on port 24454 (`PV:src/net/udp/server.rs:29-31`, `PV:src/lib.rs:150-178`). Each packet is AES-128-GCM encrypted with a per-player secret (`PV:src/net/udp/crypto.rs`).
- **Metadata.** Name `pumpkin_voice`, version `1.2.0`, no dependencies (`PV:src/lib.rs:37-57`). Permissions: `network.udp.bind`, `network.udp.connect`, `network.udp.outgoingdatagram`, `network.outbound`, `fs.read.data`, `fs.write.data` (`lib.rs:49-56`). These are all known to our host (`HOST:crates/pumpkin-wasm-host/src/runtime.rs:66`).
- **API, target and loadability.** WIT v0.1 through the `pumpkin-plugin-api` SDK; target `wasm32-wasip2`. The 1.2.0 release fails to load on our build (`handle-event` type check). A rebuild with an updated SDK lock loads, which I verified on a copy of `run/` on port 25650.
- **Audio flow.**
  - A scheduler task runs **every tick** and drains up to 256 datagrams (`lib.rs:175-178`, `server.rs:25, 67-95`). All voice routing therefore runs inside a guest call on the tick.
  - Mic packet (type 1): Opus bytes, sequence number and whisper flag (`PV:src/net/voice_packets.rs:102-126`). Opus is **passed through undecoded**; there is no codec in the plugin.
- **Who hears whom** (`server.rs:218-445`).
  1. The speaker needs `pumpkin_voice:speak` (`:255`).
  2. **Group audio:** every receiver in the same group gets a `GroupSoundPacket` (static, no position, no falloff) (`:279-310`).
  3. **Proximity** happens only if the speaker has no group or an OPEN group (`:312`, `:587-589`).
     - Distance = whisper ? `whisper_distance` (24) : `max_voice_distance` (48). Range = `broadcast_range`, or `max_voice_distance + 1` when negative (`:351-365`).
     - For each target: skip the same group and ISOLATED groups (`:399-407`, `:591-601`); require the **same world id** (`:395`, `:412`); require **live position** squared distance ≤ range² (`:413-419`); require `pumpkin_voice:listen` (`:420`).
     - Targets exclude the sender and disabled, disconnected or incompatible players (`PV:src/state/manager.rs:201-230`).
- **Packet types** (`voice_packets.rs:128-222`):
  - `PlayerSound` (entity sound): channel, sender, opus, seq, **distance f32**, whisper flag, optional category.
  - `GroupSound` (static): channel, sender, opus, seq, optional category.
  - `LocationSound`: channel, sender, **location f64×3**, opus, seq, **distance f32**, optional category.
  - **There is no volume field and no effect flag in any packet.** PV always sends `category: None` (`server.rs:377, 389, 583`).
- **Categories.** Configurable `[[categories]]` (id, name, description) are announced to clients (`PV:README.md` Categories). Volume per category is a **client-side slider**, and there is no server default volume.
- **How the client plays it** (read from SVC client, `SVC:common-client/src/main/java/de/maxhenkel/voicechat/voice/client/AudioChannel.java`):
  - **Channel volume** (`:196-210`): if the channel UUID is a known player, the client's per-player volume is used; else the category volume; else "other". Then it is multiplied by the master voice volume.
  - **GroupSound** (`:212-216`): static at that volume.
  - **PlayerSound** (`:217-273`): played at the sender entity's eye position **as the listener's client sees it**. **If the sender entity is not in the listener's client world, the packet is dropped** (`:218-231`). It is also dropped beyond `distance + 1` (`:251-253`). If the sender is the camera entity, it plays static (`:232-238`).
  - **LocationSound** (`:275-282`): played at the given location; dropped beyond `distance + 1`.
  - **Attenuation is linear:** gain = `1 − d / distance` (`SVC:…/PositionalAudioUtils.java:76-80`; OpenAL `AL_LINEAR_DISTANCE` with reference distance 0 and max distance = distance, `SVC:…/speaker/ALSpeakerBase.java:69-73, 155-161`).
  - The listener position is the **camera** position (`ALSpeakerBase.java:165-170`).
  - Packets on one channel with `seq ≤ lastSeq` are discarded (`AudioChannel.java:117-119`).
- **Spectators today.**
  - PV does **not mute** spectators. Its test is literally named `spectator_setting_selects_packet_type_instead_of_muting_sender` (`server.rs:674-679`). That matches upstream SVC (`SVC:common/…/voice/server/Server.java:461-502`).
  - With `spectator_interaction = true`, a spectator's voice becomes a `LocationSound` at their eye position (`server.rs:366-379`).
  - With `spectator_player_possession = true`, a spectator whose camera is another player is sent **only to that player as a clear `GroupSound`** (`server.rs:313-349`).
  - Both default to false (`PV:README.md` config table).
  - Speaking and hearing both use the player's **live** world and position (`server.rs:351, 395, 412-413`), meaning the camera position for our spectators.
  - Listener-side spectators get no special treatment.

### 2b. Hooks and extension points

There are none:

- No `handle_ipc_message` (`grep -rn ipc PV:src` is empty). The SDK default refuses (`HOST:crates/pumpkin-plugin-api/src/lib.rs:469-475`).
- No events emitted.
- No addon API. The README lists the whole upstream `VoicechatServerApi` as not implemented: "audio channels (`Static` / `Locational` / `Entity`), `AudioPlayer`, Opus encoder/decoder … runtime volume-category registration".
- Config only covers distances, spectator flags and categories (`PV:src/config/mod.rs`).

So there is no way to register custom routing, override positions or inject audio. Our plugin also cannot do it alone:

- Mic audio arrives on PV's UDP socket.
- Outgoing packets need each client's AES secret, which PV sends to the client on `voicechat:secret`. Our plugin cannot read server→client payloads.
- There is no API to inject client→server payloads, so we cannot drive groups either.

### 2c. Feasibility per requirement

"Hook" means the stage-2 proposal in §B; "codec" means stage 3.

| # | Requirement | Without changing PV | With the minimal hook (no codec) | With the hook plus codec (stage 3) |
| --- | --- | --- | --- | --- |
| 1 | Cross-world delivery (interior ↔ outside) | **Impossible**: same-world filter (`server.rs:412`) | **Yes.** Route by selector. Must use `LocationSound`, because `PlayerSound` is dropped when the sender entity is not in the listener's world (`AudioChannel.java:218-231`) | yes |
| 2 | No falloff, "from the ceiling" | Impossible | **Yes.** For each listener, send a `LocationSound` at `(listener.x, ceilingY, listener.z)`. Set the packet distance `D = r / (1 − g)`, where `r` is the vertical distance to the ceiling, so the client's linear gain is exactly `g`. Direction: above. Every occupant hears the same gain. (A `GroupSound` would also give no falloff, but with no direction.) | yes |
| 3a | Quieter for inside→carrier | Impossible | **Yes, any gain ≤ 1, with no codec.** Place a virtual source along the true direction at `d' = D·(1 − g)` from the listener (`D` = packet distance). Gain = `1 − d'/D = g` (`PositionalAudioUtils.java:76-80`). | yes |
| 3b | Louder than normal for outside→inside | Impossible | **Partly.** The protocol cannot exceed client gain 1.0. "Louder" means "full gain with no falloff", compared with normal speech, which at 10 blocks with distance 48 is about 0.79. | **Yes.** PCM gain (for example ×1.3) plus a soft clip before re-encoding |
| 4 | Muffled / "underwater" | Impossible | **No.** The protocol has no client effect flag. A category does not change the sound, and a client-side SVC addon is out of scope. | **Yes.** Decode, low-pass biquad (~800–1200 Hz), gain, re-encode. A cheaper variant is re-encoding with `max_bandwidth = Narrowband` (4 kHz audio band): that sounds "telephone", not underwater. Measured costs below. |
| 5 | Who hears whom (sessions, carriers, placed jars) | No way to tell PV anything | **Yes.** Our plugin pushes zones, overrides and routes on topology change (§B). PV evaluates live positions per packet as it already does. | yes |
| 6 | Spectator body semantics (FOLLOW_CARRIER / INSPECT_JAR) | **Impossible.** PV uses camera position and world. FOLLOW spectators would be heard clearly at the carrier, and not at all inside the jar. With `spectator_player_possession = true`, a FOLLOW spectator is heard **only by the carrier, unmuffled** (`server.rs:313-349`). | **Yes.** Per-player `speak_as` and `listen_as` body overrides, plus an exemption from both spectator branches. Hearing by body: translate each source by `camera − body` into a `LocationSound` (details in case 7) | yes, plus muffle |

**Codec measurements.** These come from an experiment in the scratch directory: crate `opus-pure` 0.2.6, pure Rust with no dependencies. It compiles for `wasm32-wasip2` unchanged and ran in wasmtime 36. Each figure is the per-20 ms-frame cost of decode + 1 kHz biquad + gain + re-encode, 48 kHz mono, voice-like signal, 500 frames.

| Encoder setting | Native | Wasm (wasmtime 36) | Packet size |
| --- | --- | --- | --- |
| Fullband, complexity 5 | 149 µs | **292 µs** | 132 B |
| Narrowband, complexity 5 | 126 µs | **237 µs** | 110 B |
| Narrowband, complexity 1 | 78 µs | **145 µs** | 108 B |
| Decode alone | 22 µs | **38–43 µs** | |

- One muffled talking speaker costs 50 frames/s × 0.15–0.29 ms = **7–15 ms of CPU per second, about 0.4–0.7 ms per tick**, on the tick, because PV routes inside its tick task.
- The transcode is done **once per (speaker, treatment)**, not per listener: all listeners of one route share the output packet.
- Five people talking at once inside carried jars cost about 2–4 ms per tick. That is acceptable. A cap is advisable: stop muffling, or fall back to the plain quiet route, above N concurrent transcodes or when MSPT is high.
- Server MSPT impact under real load is **UNVERIFIED**. The figures are microbenchmarks, and the Pumpkin host's wasmtime config may differ from the CLI's.
- **Recommended parameters:** Narrowband at complexity 1–3 plus a low-pass biquad. The biquad is what makes it "underwater"; narrowband alone gives a telephone sound. State per stream: one Opus decoder per speaker and one encoder per (speaker, treatment), each a few tens of KB, created lazily and dropped after 30 s of silence. Keep the speaker's sequence numbers. The original `libopus` through the `opus` crate would need a C toolchain targeting wasip2 and is not needed.

**What our plugin must supply, and how often** (detail in §B):

- **On change only:** each player's zone (which jar the body is in), each jar's ceiling Y, body overrides for spectators, and the route list (which jars are carried by whom or placed where).
- **Never per packet.** PV already reads live positions per packet (`server.rs:351, 413`). The selectors "near point" and "everyone in zone" let it resolve listeners itself.
- **Rate:** a handful of IPC calls per second at most, plus a heartbeat every ~5 s (TTL).
- **Nothing at all while no jar is occupied:** we send one empty table, and PV takes its existing code path.

### 2d. Where the audio processing would live

- **Inside PumpkinVoice (recommended).** PV already has the decrypted Opus frame, the receivers and the sockets.
  - Routing costs the same as today's proximity loop: one host call for each of position, world and permission per receiver (`server.rs:408-423`).
  - The transcode adds the costs measured above.
  - Our plugin does O(topology changes) work.
- **Inside our plugin, frames over IPC: rejected.**
  - Every frame would be `PV → send_ipc_message → our handle_ipc_message → reply`, nested inside PV's tick task. Every guest call is serialized server-wide (`.agents/skills/pumpkin-plugin-dev/SKILL.md:41`), and the reply path goes through `pump_reentry` (`HOST:crates/pumpkin-wasm-host-v0_1/src/ipc.rs:34-37`).
  - Volume: 50 frames/s per speaker = 2.5 calls per tick per speaker. Ten talkers = 25 extra guest round trips per tick.
  - Each round trip copies ~100–1300 bytes and re-enters a second instance. Even at an optimistic 10–20 µs (**UNVERIFIED**), the transcode would then also run in our plugin, under the same global serialization.
  - It also couples voice latency to our tick work (deferred queue, previews) and doubles failure modes. There is no benefit over doing it in PV.
- **Risk.**
  - All voice work is on the tick, inside PV's task. A budget (max transcodes per tick, drop to the unmuffled route when exceeded) keeps the worst case bounded.
  - A trap inside PV's new code would stop voice. PV already wraps host calls carefully (`server.rs:136-137, 57`).
  - The hook keeps state only from validated IPC, with a TTL, so a crashed or unloaded WorldInAJar cannot leave stale routes for more than ~5 s.

### 2e. Recommendation and staged plan

**Stage 0/1 — now, zero changes to PumpkinVoice.**

- **No jar routing feature can ship** (the matrix above says why).
- Ship this:
  - Our plugin probes `pumpkin_voice` with IPC and logs once: "voice routing for jars needs PumpkinVoice with the WorldInAJar hook".
  - Document for server owners that interior occupants hear each other normally and are isolated from the outside world. PV's same-world filter (`server.rs:412`) and the ≥ 344-block cell spacing at the default range of 49 already guarantee that.
  - Advise keeping `spectator_player_possession = false` (the default). Otherwise FOLLOW_CARRIER spectators are heard clearly by the carrier only.
  - Document that PV 1.2.0 must be rebuilt for current Pumpkin builds (or wait for its next release).
- **Today's behavior:** carriers do not hear occupants and occupants do not hear carriers. FOLLOW spectators are heard as if standing at the carrier, and INSPECT spectators as if flying inside the jar.

**Stage 2 — small upstream hook** (proposal text in §B).

- Zones (hard isolation per jar), `speak_as` / `listen_as` body overrides with spectator exemption, and selector routes using `LocationSound` geometry for gain and direction. No codec yet.
- This covers cross-world delivery, no falloff from the ceiling, quieter inside→carrier, full-gain outside→inside, all spectator semantics, nesting, and every edge case in §2f.
- Our side:
  - A pure `wiaj-core::voice_routes` module (graph, loop cut, compounding, golden tests).
  - A `src/voice.rs` that diffs the computed table and sends `set` when it changed and on a heartbeat.

**Stage 3 — muffle and boost.** In PV: `opus-pure` transcode per (speaker, treatment) with a low-pass and gain, under a per-tick budget. The protocol already carries `muffle` and `gain > 1` from stage 2, so nothing changes on our side.

**Impossible in every design:**

- A muffled effect without server re-encoding. The protocol has no effect flag, and a client-side addon mod is out of scope.
- Gain above 1.0 without re-encoding.
- Anything at all without PV code changes, as explained in §2b.

### 2f. Routing rules and edge cases

**Model**

- Every player `X` has an effective **body** `B(X) = (world, pos, zone)`. The zone is the jar whose cell contains the body, or `outside`.
  - Normal players: the live position.
  - `FOLLOW_CARRIER`: the recorded body inside jar J. Our recovery record keeps `jar_id` plus the relative position (`crates/wiaj-core/src/spectator_recovery.rs:41-55`). Note that the follower's session is dropped (`src/spectator.rs:407`), so `session_jar` is not the source.
  - `INSPECT_JAR`: the stand-in position outside. Note that the inspector gets a *pending session in the inspected jar* (`src/spectator.rs:514`), so again `session_jar` must **not** be used as the body. The voice body must come from the recovery record.
- Every jar `J` has a holder:

  | Holder | Relay? |
  | --- | --- |
  | Placed at block X (in world W; if W is the interior world, X lies in some zone K) | Yes |
  | Carried by player P in their inventory | Yes |
  | In P's ender chest | **No** (not physically with P) |
  | Dropped item | No |
  | In a container | No |
  | Unknown | No |

  We already keep this as `carrier::Holder` in the sighting index (`src/carrier.rs:463-516`). `transfer::items::enclosing_jar` (`src/transfer/items.rs:237-253`) is the "parent jar" function to reuse, after fixing its body source as noted below.
- **Treatments.**
  - `PROX`: normal positional (`PlayerSound`, unchanged PV behavior, same zone only).
  - `OUT`: inside→outside. Quiet and muffled, positioned at the holder: at the carrier's hip, or at the jar block for a placed jar.
  - `IN`: outside→inside. Gain 1 (×1.3 in stage 3), no falloff, positioned at the ceiling straight above each listener.
  - `NONE`: not heard.

| # | Case | Rule (who hears whom, how) | Reasoning | Hook must support | Stage |
| --- | --- | --- | --- | --- | --- |
| 1 | Jar J carried by P | Occupants of J → P: `OUT` (default gain 0.4, muffle 1). P → occupants of J: `IN`. **Bystanders near P: `NONE` by default.** Config `voice.carried-bystander-radius` (default 0 = off) gives bystanders within that radius `OUT` at gain ×0.5, and lets occupants hear them as `IN` at gain ×0.6. | A jar in a pocket is "ear to the pocket"; the default keeps the private-room feel and needs the fewest routes. The bystander option is symmetric and cheap, because it is a `near` selector around P. | Routes with `from`/`to` selectors `player`, `zone`, `near(player, r)`; `OUT`/`IN` modes; gain | 2 (muffle: 3) |
| 2 | P carries several occupied jars A, B | P hears A and B `OUT`. P's voice reaches every occupant of A and B `IN`. **A's occupants never hear B's**. | Relays are monotone: a path that went outward never turns inward (see the algorithm). A and B are separate rooms that happen to share a pocket. | One route per jar; no transitive closure in PV | 2 |
| 3 | Nested jars | **Chains hop by hop** (owner decision), with loop cut and max depth 8. See the algorithm below. | Containment is physical; each glass wall applies its rule again. | Precomputed multi-hop routes carrying `hop`, compounded `gain` and `muffle`; PV dedupes per listener | 2 (+3) |
| 4 | Jar J placed at block X | Players within the normal voice range of X (the speaker's distance, 48 or whisper 24) → occupants: `IN`. Occupants → those players: `OUT`, with the virtual source at X and gain `g_out × (1 − d/R)` by the per-listener distance trick. Beyond range: `NONE`. | It is the same glass as when carried, only stationary. | `near(point, r)` selector evaluated live by PV | 2 |
| 5 | J dropped, in a container or ender chest, or unknown | Occupants hear only each other (`PROX`). Nobody outside. | No one is physically there to listen. | — (the route is absent) | 1 (already today) |
| 6 | Holder changes: handover, drop, place, pickup, carrier logout or death, `/jar back` recall, combine/detach | We recompute on every holder or session event. `carrier.rs` already hooks drop, pickup, click, join, death and a 20-tick round-robin scan (`src/carrier.rs:1-16`), and sessions sync every 5 ticks. We send `set` with `gen+1` within 1–2 ticks. Undetected cases (container moves) converge within the scan period (≤ 20 ticks per player plus the round-robin). In-flight audio: a frame in the current poll uses the old table; at most one tick (≤ 3 frames, 60 ms) of stale routing. Logout: PV skips offline listeners, and the next table drops them. Combine/detach: zone ids change with the session update, and the old zone simply has no members. | Push on change and keep PV stateless per frame. A TTL of 100 ticks protects against our plugin dying mid-state. | `set` replaces the whole table atomically; `gen`; `ttl_ticks` | 2 |
| 7 | Spectating | **FOLLOW_CARRIER** (body inside J, camera on carrier P): speaks as the body. Occupants of J hear `PROX` at the body position, sent as `LocationSound` at the body's eye, because the spectator entity is not in their client world (`AudioChannel.java:218-231`). P hears `OUT` exactly once. **P does not also hear them by proximity**, because the spectator's zone is J and P's is outside (zone mismatch), and the spectator exemption disables `server.rs:313-349` (possession) and `:366-379`. The spectator listens as the body: J's occupants `PROX` and P `IN`. **INSPECT_JAR** (body outside at the stand-in, camera flying in J, J in their own inventory): speaks as the body. Players near the body hear `PROX` at the body. J's occupants hear `IN` exactly once, since the inspector *is* J's holder. Nobody inside hears them at the camera. Listens as the body: nearby outside players `PROX`, J's occupants `OUT` (as their carrier). **Listening by body is possible**: for each source, PV computes the position relative to the body and sends a `LocationSound` at `camera + (source − body)` with the same distance. Direction and gain are then right in the camera's frame (the client spatializes around the camera, `ALSpeakerBase.java:165-170`). `IN` and `OUT` work the same way with the body substituted for the live position. | Owner's rule: "the body is still back there". | Per-player `speak_as` and `listen_as` `{world, pos, zone}`, `exempt_spectator: true`; translate-by-offset for listeners with `listen_as` | 2 |
| 8 | Vanilla spectators and creative players | Unchanged PV behavior; no override. | — | — | — |
| 8 | Invisible / vanished players | Unchanged. PV syncs states by `can_see` but does not mute (`PV:README.md` Visibility). Routes follow the same policy. | Keep PV's semantics. | — | — |
| 8 | Bedrock players and players without the mod | Skipped automatically: not in `get_audio_targets_sync`, which needs the compatibility version and a socket (`manager.rs:208-227`). | — | — | — |
| 8 | Muted / deafened, per-player client volume | Mute: the client sends nothing. Deafened/disabled: filtered (`manager.rs:210-211`). **Per-player volume still applies if routed packets use `channel_id = speaker UUID`** (`AudioChannel.java:201-202`). That also makes a stray duplicate harmless (sequence dedupe, `:117-119`). | — | Routed packets keep `channel_id = sender` | 2 |
| 8 | Voice groups, whisper | Groups keep working unchanged. **Routes apply only in the proximity branch** (`server.rs:312`): a speaker in a NORMAL or ISOLATED group is never relayed. Receivers in the speaker's group, or in an ISOLATED group, are skipped as today (`:591-601`). **Whisper is not relayed** (config `voice.relay-whisper`, default false). | Group calls are explicit private channels. Whisper means "only the person next to me". | Route evaluation placed after the group check; whisper flag honored | 2 |
| 9 | Occupants of the same jar, including across cells of a combined jar | `PROX` in the interior world, unchanged. One zone per jar assembly, so combined cells share a zone. Different jars are already isolated by distance with default settings: spacing ≥ 344 blocks versus range 49. **But the hook should hard-isolate by zone anyway.** Legacy or custom layouts can be much tighter; our own `run/` layout logs "cells only 56 blocks apart (cell-gap 24 …)", which is barely above 49, and an admin may raise `max_voice_distance`. | Isolation should not depend on two independent configs. | Zone check in the proximity loop: `zone(speaker) == zone(listener)` | 2 |
| 10 | Carrier P standing inside jar A while carrying jar B | B's occupants hear P `IN`. A's occupants hear P `PROX`. B's occupants → P `OUT`, then chain: P's zone is A, so A's holder Q gets it at hop 2. **B's occupants are not relayed to A's occupants** (P is a holder node, not a speaker; bystanders off by default). | It follows from the monotone holder chain. | covered by 1 and 3 | 2 |
| 11 | P and an occupant talking at once | No echo: PV never sends to the sender (`manager.rs:209`), routes with `to == from` are rejected, and each (speaker, listener) pair is delivered **at most once per frame**: proximity first, else the route with the smallest hop. | Exactly-once rule. | Per-frame per-listener dedupe | 2 |
| 12 | Performance | No occupied jar: we send an empty table once, and PV's fast path `routes.is_empty() && overrides.is_empty()` costs zero extra. Caps: ≤ 64 resolved listeners per speaker per frame, ≤ 256 routes per table, max depth 8. 20+ occupants in one jar cost the same as 20 proximity receivers today (one encrypt and send each). The transcode is per speaker, not per listener. | Bounded and proportional to actual use. | Caps and fast path | 2 |
| 13 | Privacy and abuse | Occupants hear only the holder (plus optional small-radius bystanders); never far players. A carrier cannot hear a private group inside (groups are never relayed). Whisper is not relayed. A placed jar relays only within normal voice range of the glass. | Never more than physical presence would allow. | covered by 1, 4 and 8 | 2 |

**Nested-chain algorithm** (case 3, owner decision: chain hop by hop and cut at loops). This is computed in our plugin, in pure `wiaj-core` code.

*Graph.* The nodes are jars and player bodies. Edges point from a contained node to its container:

- `P → J`: the body of P is in zone J.
- `J → P`: jar J is in P's inventory (not the ender chest).
- `J → K`: jar J is placed at block X, and X lies in zone K of the interior world.
- `J → ⊥`: J is placed outside, or has no holder.

Every node has at most one parent, so the containment structure is a functional graph and a cycle can only be a ring.

*Outward walk*, for a speaker S whose body is in zone `J0`:

```
visited = {S, J0}; cur = J0; hop = 0; gain = 1; muffle = 0
loop while hop < 8:
    h = holder(cur)                         # player P, block X (world W), or none
    if h is none (dropped/container/ender/unknown): stop
    hop += 1; gain *= g_out (0.4); muffle += 1 (cap 3)
    if gain < 0.05: stop                    # floor: inaudible anyway
    if h is player P:
        if P in visited: stop               # loop cut (e.g. P is S, or already reached)
        emit route S → P  (OUT, hop, gain, muffle, source at P's hip)
        visited += P
        next = zone(B(P))                   # the jar P's body is in, or outside
    if h is block X in world W:
        emit route S → near(X, R)  (OUT, positioned at X, gain via per-listener distance)
        next = zone containing X if W is the interior world, else outside
    if next is outside: stop
    if next in visited: stop                # loop cut at re-entry
    visited += next; cur = next
```

*Inward walk*, for the same speaker S (BFS, so the smallest hop wins):

```
frontier = jars carried by S (inventory only) ∪ jars placed within R of B(S) in S's world/zone
seen = {J0}  (S's own zone is reached by PROX, never IN); hop = 1
while frontier non-empty and hop ≤ 8:
    next = []
    for J in frontier:
        if J in seen: continue               # loop cut
        seen += J
        emit route S → zone(J)  (IN, hop, gain_in(hop), muffle_in(hop), ceiling of J)
        next += jars carried by occupants of J ∪ jars placed anywhere in J's interior
                 (the sound fills J with no falloff, so every placed jar in J hears it)
    frontier = next; hop += 1
```

Paths are **monotone**: the outward walk never turns inward and the inward walk never turns outward. That is what keeps sibling jars (case 2) and the case-10 neighbours apart.

*Compounding.*

- Outward: `gain_k = g_out^k` (0.4, 0.16, 0.064, stop below 0.05). `muffle_k = min(k, 3)`; in stage 3, cutoffs of about 1200, 700 and 400 Hz.
- Inward, "loud, no falloff" per hop: hop 1 gets gain 1.0 (boost 1.3 in stage 3) and muffle 0. Each further hop multiplies the gain by 0.7 and adds muffle `k − 1`, because the sound has passed through more than one wall.
- All gains are applied by geometry in stage 2 and by PCM gain in stage 3.

*Exactly once.* We flatten both walks into a route list ordered by hop. PV resolves listeners per frame: proximity (same zone) first, then the first route that matches the listener. A listener reached twice (for example via outward hop 1 and inward hop 2 in a ring) gets only the first.

*Loop test cases* for `wiaj-core`:

1. A placed inside B, B placed inside A. A speaker in A reaches B's glass bystanders at hop 1, then the cut when the next zone is A.
2. A jar J carried by P, with P standing inside J. A speaker in J reaches P at hop 1 (`OUT`), but P also hears `PROX` (same zone), so the exactly-once rule keeps `PROX`. Next zone is J, which is visited, so the walk cuts. P's own voice: J's occupants get `PROX`, and the inward walk skips J because `seen` starts with `J0`.
3. A three-jar ring A → B → C → A, by placement. Outward from A reaches B and C, then cuts. Inward from A: C at hop 1 if placed near S, then B at hop 2, then the cut.
4. Depth guard: a chain of 10 nested jars stops at hop 8, and also at the gain floor.
5. Two jars carried by the same player do not cross-talk.
6. A FOLLOW spectator's body inside J while they are camera-locked on J's carrier: the carrier hears them `OUT` once and never by proximity.
7. An INSPECT spectator who carries J is heard by J's occupants `IN` once.
8. An ender-chest jar gets no route.

*Data our plugin keeps to answer this cheaply:*

- Sessions player → jar. Correct them for spectators from `spectators.json`.
- The sighting index jar → holder (`carrier.rs`).
- Placed jars by world/position (the repository).
- Zone bounds and ceiling Y per jar assembly (`CellGeo`).
- An inverse index player → carried jars (built from the sighting index).

Recompute only on a session, holder or placement change, plus a TTL heartbeat. The `near` selectors keep walking players out of the update path.

**Containment-loop hazards already present in our plugin outside voice.** These are observations only; nothing was changed.

1. `src/transfer/items.rs:237-253` `enclosing_jar`: `Holder::Player(pid) → session_jar(pid)`.
   - During INSPECT_JAR the inspector holds J *and* has a pending session in J (`src/spectator.rs:514`). So `enclosing_jar(J) == J`, a self-loop. `would_cycle` (`crates/wiaj-core/src/item_track.rs:665-686`) handles it safely with its seen set and 64-step bound, but it then **refuses every jar-into-J transfer while J is inspected**. That fails closed and is probably unintended.
   - Conversely, a FOLLOW_CARRIER spectator has no session (`src/spectator.rs:407`). If they still carry a jar K, `enclosing_jar(K)` is `None` although their body is inside J. The cycle check would miss a real J-contains-K-contains-J ring. Whether a FOLLOW spectator keeps jar items in their inventory: **UNVERIFIED**.
2. `src/carrier.rs:440-461` `real_world_anchor` and `src/transfer/players.rs:428-441` `transfer_from_carried_jar_destination` are single-hop and do not recurse. But if the carrier stands inside the jar he carries, the "outside" anchor is inside the same jar, so exiting or redirecting from J lands the player back in J.
   - `src/listener/isolation.rs:188-191` classifies this as `InsideInterior` and refuses the redirect (`:247-252`). `correct_foreign_arrival` sends the player to the default spawn (`:270-279`), which is safe.
   - The normal exit path through `transfer_from_carried_jar_destination` has no such check, so the exit returns the player into J. **UNVERIFIED** at run time.
3. `src/preview/*`: the outside view of a carried jar whose carrier stands inside that jar would show the jar's own interior. That is visual self-reference only. I did not read the code path in detail: **UNVERIFIED**.
4. `find_carrier` (`src/carrier.rs:463-516`) and `would_cycle` are bounded, so no infinite recursion is possible in what I read.

---

## Upstream proposal texts

### A. Issue for `filiphsps/pumpkin-plugins` (distant-horizons-support-pumpkin)

> **Title:** Per-world LOD policy (disable or cap LODs in a specific world) + current-WIT rebuild
>
> Hi! I maintain *World in a Jar* for Pumpkin: placeable jars whose interiors live in a shared custom world (`world_in_a_jar`, dimension `minecraft:overworld`). Interior cells are hundreds of blocks apart and must not be visible from each other, so on Paper we configure DH Support per world (`worlds.<world>.render_distance = 0`, `distant_generation_enabled = false`, `real_time_updates_enabled = false`, `login_data_sync_enabled = false`).
>
> In DistantHorizonsSupportPumpkin, `[worlds."<world>"]` only has `height` and `sample_biomes_3d`, and `support.render_distance` is global with a minimum of 4. So the interior world is served at the global distance, and LODs of other jars' interiors get cached.
>
> **Proposal (config only, no API):** add to the per-world table
> ```toml
> [worlds."world_in_a_jar"]
> lods = false            # default true; false = no LOD service in this world
> render_distance = 0     # optional per-world override of support.render_distance; 0 allowed here
> ```
> Behavior: in `serverConfiguration()` (`src/session/protocol.ts:188`), take the peer's level into account. For a world with `lods = false` or `render_distance = 0`, announce the level as today (the distinct level key is useful), then send a config with `generationPlan = 3`, `generationDistance = 0`, `syncEnabled = false`, `syncDistance = 0`, and reject any request for that level in `validate()` with kind 2. Otherwise use `min(global, per-world)`. Roughly 15–25 lines plus a schema entry and a test in `session.test.ts`. Since you already re-announce on level change (`session.ts:59`), the cap follows players automatically.
>
> **Optional (only if you prefer a runtime hook):** an IPC message on `handleIpcMessage` for senders other than the PumpkinPIE provider, e.g. JSON `{"op":"cap","player":"<name>","distance":0}` / `{"op":"restore","player":"<name>"}` → `{"ok":true}`. Store the cap per player, apply it in `serverConfiguration`/`negotiateConfiguration`, and re-send the config immediately (about 60 lines).
>
> **Also:** the 0.1.1 release fails to load on current Pumpkin master (`Plugin was built against a different iteration of the API: type-checking export func handle-event`). The v0.1 `event.wit` gained fields after your pin `4d7a501` (`block-burn-event-data.block-pos/target-world`, `creature-spawn-event-data.player`), so a WIT-pin bump and rebuild is needed.
>
> Thanks for the plugin!

### B. Issue/PR for `hmdnnrmn/PumpkinVoice`: "IPC routing hook for other plugins"

> **Title:** IPC hook: zones, per-player body overrides and extra routes (for World in a Jar and similar plugins)
>
> Hi! *World in a Jar* (Pumpkin plugin) lets players carry or place jars whose interiors live in a separate world. We'd like voice to cross the glass: people inside a jar quietly heard by whoever carries it, and the carrier heard by everyone inside "from the ceiling" with no falloff. Spectating players should speak and hear from where their body was left. PumpkinVoice already does everything else perfectly; it just needs a small, opt-in extension point. Without any message from another plugin, behavior stays exactly as today.
>
> **Transport:** implement `Plugin::handle_ipc_message` (v0.1 SDK). JSON via the existing `serde_json`. Reject unknown `v`.
>
> **Messages**
> ```jsonc
> // probe / capability check
> {"v":1,"op":"hello"}                     -> {"v":1,"ok":true,"features":["zones","overrides","routes","transcode"]}
>
> // atomically replace everything this sender owns (state is namespaced by the IPC sender id)
> {"v":1,"op":"set","gen":42,"ttl_ticks":100,
>  "zones":   {"jar:6f1e…":{"world":"world_in_a_jar","ceiling_y":118.0}},
>  "players": {"<uuid>":{"zone":"jar:6f1e…",                  // omitted = default zone "" (outside)
>                        "speak_as": {"world":"world_in_a_jar","pos":[x,y,z]},   // optional body override
>                        "listen_as":{"world":"world_in_a_jar","pos":[x,y,z]},   // optional
>                        "exempt_spectator":true}},             // ignore spectator_* settings for this player
>  "routes":[ // evaluated only for proximity audio (after the group check), never for group audio
>    {"from":{"zone":"jar:6f1e…"}, "to":{"player":"<uuid>"},
>     "mode":"near", "anchor":{"player":"<uuid>","offset":[0,-0.6,0]}, "gain":0.4, "muffle":1, "hop":1},
>    {"from":{"player":"<uuid>"}, "to":{"zone":"jar:6f1e…"},
>     "mode":"ceiling", "gain":1.0, "muffle":0, "hop":1},
>    {"from":{"zone":"jar:aa…"}, "to":{"near":{"world":"world","pos":[x,y,z],"radius":48}},
>     "mode":"near", "anchor":{"point":[x,y,z]}, "gain":0.4, "muffle":1, "hop":1}
>  ],
>  "relay_whisper":false}
> -> {"v":1,"ok":true,"gen":42}
>
> {"v":1,"op":"clear"}                     // e.g. on the other plugin's unload
> {"v":1,"op":"heartbeat","gen":42}         // refreshes ttl without resending
> ```
>
> **Behavior** (all in `src/net/udp/server.rs::handle_packet`, mic branch):
> 1. **Effective body.** Where the code reads the sender's world/position (`:351`, `:395`, `:368`), use `speak_as` if set. Where it reads a receiver's (`:412-413`), use `listen_as` if set. If `exempt_spectator`, skip the possession branch (`:313-349`) and the `LocationSound` spectator branch (`:366-379`).
> 2. **Zones.** Normal proximity additionally requires `zone(sender) == zone(receiver)` (default zone `""`, so zero change for everyone else). For a sender with `speak_as`, or a receiver with `listen_as`, send proximity as a `LocationSound`. Its location is the body's eye, translated by `(receiver_camera − receiver_body)` when the receiver has `listen_as`, because clients drop a `PlayerSound` whose entity they don't have.
> 3. **Routes.** After proximity, for each route whose `from` matches the sender (player / zone), resolve `to` (player / zone members / players within `radius` of a point, using live or overridden bodies). For each receiver not yet served this frame (**exactly once per receiver per frame**, proximity wins, then the lowest `hop`), never the sender itself, and passing the existing listen-permission, group and isolated checks:
>    - `mode:"ceiling"`: `LocationSound` at `(rx, ceiling_y, rz)` of the receiver's (effective) position with `distance = r / (1 − gain)` (r = ceiling height above the ear), so the client's linear attenuation yields exactly `gain` from straight above with no falloff.
>    - `mode:"near"`: `LocationSound` on the line from the receiver toward the anchor, at `d' = D·(1 − g)` with `D` = the normal distance and `g = gain·(1 − d/D)` (d = the real distance to the anchor). Direction stays true and the gain is exact.
>    - Keep `channel_id = sender` and the sender's sequence number (client per-player volume keeps working, and a stray duplicate is discarded client-side).
>    - Whispering senders are not routed unless `relay_whisper`.
> 4. **TTL.** Drop the sender plugin's state if no `set`/`heartbeat` arrives within `ttl_ticks`. A fast path is taken when no state exists (no extra host calls).
> 5. **Optional `transcode` feature** (can come later): when `muffle > 0` or `gain > 1`, decode the Opus frame once per sender, apply a biquad low-pass (cutoff ~1200/700/400 Hz for muffle 1/2/3) and gain with a soft clip, then re-encode once per (sender, muffle, gain). Send that frame to all receivers of those routes. `opus-pure` 0.2.6 (pure Rust, no deps) builds for `wasm32-wasip2`. In our wasmtime measurement, decode + filter + encode costs 0.15–0.29 ms per 20 ms frame (narrowband/complexity 1: 0.145 ms). Add a per-tick budget, beyond which routes fall back to un-transcoded audio.
>
> **Size estimate:** IPC handler + state (`src/state/routes.rs`, ~150 lines); body/zone/route application in `handle_packet` and a small resolver (~200 lines); TTL in `send_keep_alives` (~20); tests (~150). The transcoder is a separate ~300 lines + dependency.
>
> **Also:** release 1.2.0 doesn't load on current Pumpkin master (`type-checking export func handle-event`; the v0.1 WIT event records gained fields). `cargo update -p pumpkin-plugin-api` and a rebuild fixes it; I verified that it loads and binds UDP.
>
> Happy to send the PR myself if you agree with the shape.
