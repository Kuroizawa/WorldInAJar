//! Connection, login/configuration handshake, the background packet reader that keeps the
//! session alive (keep-alive, teleport confirmations, chunk-batch acks, pings) and records
//! everything a scenario may assert on, and the player actions a scenario can perform.

use std::collections::{BTreeMap, HashMap};
use std::io::Write as _;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use bytes::Bytes;
use pumpkin_data::Block;
use pumpkin_data::BlockStateId;
use pumpkin_data::data_component_impl::{CustomDataImpl, CustomNameImpl, LoreImpl};
use pumpkin_data::entity::EntityType;
use pumpkin_data::item_stack::ItemStack;
use pumpkin_data::packet::CURRENT_MC_VERSION;
use pumpkin_data::packet::clientbound;
use pumpkin_data::packet::serverbound;
use pumpkin_protocol::codec::item_stack_seralizer::OptionalItemStackHash;
use pumpkin_protocol::codec::var_int::VarInt;
use pumpkin_protocol::java::client::config::{CFinishConfig, CKnownPacks};
use pumpkin_protocol::java::client::login::{CLoginSuccess, CSetCompression};
use pumpkin_protocol::java::client::play::{
    CBlockUpdate, CSetEntityMetadata, CChunkBatchEnd, CCombatDeath, CKeepAlive, CLogin, CMultiBlockUpdate,
    CPlayDisconnect, CPlayPing, CPlayerPosition, CRemoveEntities, CRespawn, CSetContainerContent,
    CSetContainerSlot, CCloseContainer, COpenScreen, CSetHealth, CSetPlayerInventory, CSetSelectedSlot, CSpawnEntity,
    CStartConfiguration, CSystemChatMessage, CTakeItemEntity, CActionBar, CTitleText,
    CEntityPositionSync, CGameEvent, CSetCamera, CUpdateAttributes, CUpdateEntityPos, CUpdateEntityPosRot,
    CUpdateTime,
};
use pumpkin_protocol::java::packet_decoder::TCPNetworkDecoder;
use pumpkin_protocol::java::packet_encoder::TCPNetworkEncoder;
use pumpkin_protocol::java::server::config::{
    SAcknowledgeFinishConfig, SClientInformationConfig, SKnownPacks,
};
use pumpkin_protocol::java::server::handshake::SHandShake;
use pumpkin_protocol::java::server::login::{SLoginAcknowledged, SLoginStart};
use pumpkin_protocol::java::server::play::{
    SChatCommand, SChunkBatch, SClickSlot, SCloseContainer, SClientCommand, SConfirmTeleport, SKeepAlive,
    SPlayPong, SPlayerAction, SPlayerInput, SPlayerLoaded, SPlayerPositionRotation,
    SPlayerRotation, SSetHeldItem, SUpdateSign, SUseItem, SUseItemOn, SlotActionType, Status,
};
use pumpkin_protocol::packet::MultiVersionJavaPacket;
use pumpkin_protocol::ser::{NetworkReadExt, NetworkReadSliceExt, NetworkWriteExt};
use pumpkin_protocol::{ClientPacket, ConnectionState, PositionFlag, RawPacket, ServerPacket};
use pumpkin_util::math::position::BlockPos;
use crate::entities::{self, TrackedEntity};
use pumpkin_util::math::vector3::Vector3;
use tokio::io::{BufReader, BufWriter};
use tokio::net::TcpStream;
use tokio::net::tcp::{OwnedReadHalf, OwnedWriteHalf};

pub const STANDING_EYE: f64 = 1.62;
pub const SNEAKING_EYE: f64 = 1.27;

type Writer = TCPNetworkEncoder<BufWriter<OwnedWriteHalf>>;
type Reader = TCPNetworkDecoder<BufReader<OwnedReadHalf>>;

/// Human readable, time-stamped log of everything the bot saw and did.
pub struct Transcript {
    start: Instant,
    file: Mutex<Option<std::fs::File>>,
    echo: bool,
}

impl Transcript {
    pub fn new(path: Option<&str>, echo: bool) -> Self {
        let file = path.and_then(|p| std::fs::File::create(p).ok());
        Self { start: Instant::now(), file: Mutex::new(file), echo }
    }

    pub fn log(&self, line: &str) {
        let ms = self.start.elapsed().as_millis();
        let text = format!("[{:>4}.{:03}] {line}", ms / 1000, ms % 1000);
        if self.echo {
            eprintln!("{text}");
        }
        let mut guard = self.file.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(f) = guard.as_mut() {
            let _ = writeln!(f, "{text}");
        }
    }
}

#[derive(Clone, Debug)]
pub struct ItemInfo {
    pub key: String,
    pub count: u8,
    pub name: Option<String>,
    pub lore: Vec<String>,
    pub custom_data: Option<String>,
    /// Debug text of the first style color found in the custom name / the lore (plan 13 D6: does
    /// styling survive in the item components the server sends?).
    pub name_color: Option<String>,
    pub lore_color: Option<String>,
}

/// The first style color of a text component or of its children, as debug text.
fn first_color(c: &pumpkin_util::text::TextComponent) -> Option<String> {
    fn walk(b: &pumpkin_util::text::TextComponentBase) -> Option<String> {
        if let Some(color) = &b.style.color {
            return Some(format!("{color:?}"));
        }
        b.extra.iter().find_map(walk)
    }
    walk(&c.0)
}

impl ItemInfo {
    fn from_stack(stack: &ItemStack) -> Option<Self> {
        if stack.is_empty() {
            return None;
        }
        let name = stack
            .get_data_component::<CustomNameImpl>()
            .map(|c| c.name.clone().get_text());
        let lore = stack
            .get_data_component::<LoreImpl>()
            .map(|l| l.lines.iter().map(|t| t.clone().get_text()).collect())
            .unwrap_or_default();
        let name_color = stack.get_data_component::<CustomNameImpl>().and_then(|c| first_color(&c.name));
        let lore_color = stack
            .get_data_component::<LoreImpl>()
            .and_then(|l| l.lines.iter().find_map(first_color));
        let custom_data = stack
            .get_data_component::<CustomDataImpl>()
            .map(|c| format!("{:?}", c.data));
        Some(Self {
            key: stack.item.registry_key.to_string(),
            count: stack.item_count,
            name,
            lore,
            custom_data,
            name_color,
            lore_color,
        })
    }

    /// One line used for substring assertions and the transcript.
    pub fn describe(&self) -> String {
        let mut s = format!("{} x{}", self.key, self.count);
        if let Some(n) = &self.name {
            s.push_str(&format!(" name=\"{n}\""));
        }
        if !self.lore.is_empty() {
            s.push_str(&format!(" lore=[{}]", self.lore.join(" | ")));
        }
        if let Some(c) = &self.name_color {
            s.push_str(&format!(" name_color={c}"));
        }
        if let Some(c) = &self.lore_color {
            s.push_str(&format!(" lore_color={c}"));
        }
        if let Some(d) = &self.custom_data {
            s.push_str(&format!(" data={d}"));
        }
        s
    }
}

#[derive(Clone, Debug)]
pub struct Message {
    pub kind: &'static str,
    pub text: String,
}

#[derive(Clone, Debug)]
pub struct ItemEntity {
    pub id: i32,
    pub pos: Vector3<f64>,
    pub removed: bool,
}

#[derive(Clone, Debug)]
pub struct Pickup {
    pub entity_id: i32,
    pub collector: i32,
    pub amount: i32,
}

/// A container window the server opened for the bot (anything but the player's own inventory):
/// Open Screen, then Set Container Content / Set Slot for its window id (plan 12).
#[derive(Clone, Debug, Default)]
pub struct Window {
    /// Window (sync) id of the Open Screen packet.
    pub id: i32,
    /// Protocol window type id (`2` = generic 9x3, `5` = generic 9x6).
    pub kind: i32,
    /// Plain text of the title.
    pub title: String,
    /// Slots of the whole window (container part first, then the player's inventory).
    pub slots: BTreeMap<i16, ItemInfo>,
    /// Whether a content packet for this window arrived.
    pub content_seen: bool,
}

#[derive(Default)]
pub struct State {
    pub entity_id: i32,
    pub pos: Vector3<f64>,
    pub yaw: f32,
    pub pitch: f32,
    pub on_ground: bool,
    pub sneaking: bool,
    pub input_flags: i8,
    pub dimension: String,
    pub gamemode: u8,
    /// Game-mode change events received (`CGameEvent` event 3), and every value in order.
    pub gamemode_log: Vec<u8>,
    /// Day time of the last clock update (`CUpdateTime` with a clock entry): total ticks, rate
    /// and when it arrived (the client keeps advancing it at that rate).
    pub day_clock: Option<(i64, f32, std::time::Instant)>,
    /// Clock updates received (packets with a clock entry).
    pub time_packets: u32,
    /// Rain level, thunder level and raining flag as the vanilla client keeps them from the
    /// weather game events (begin-raining: raining, level 0; end-raining: not raining, level 1;
    /// rain/thunder level change: the level). Reset by a respawn / world change (a new level).
    pub rain: f32,
    pub thunder: f32,
    pub raining: bool,
    /// Weather game events received.
    pub weather_events: u32,
    /// Entity id of the last `CSetCamera` packet (`None` = none yet; the bot's own id = reset).
    pub camera: Option<i32>,
    /// `CSetCamera` packets received.
    pub camera_packets: u32,
    pub world_changes: u32,
    pub teleports: u32,
    pub health: f32,
    pub food: i32,
    pub dead: bool,
    pub deaths: u32,
    pub selected_slot: i16,
    /// Player inventory in window-0 slot numbering (36..=44 hotbar, 45 off hand).
    pub inventory: BTreeMap<i16, ItemInfo>,
    pub inv_state_id: i32,
    /// The open container window (`None` = only the own inventory is open).
    pub window: Option<Window>,
    /// State id of the last content / slot packet of the open window (the click revision).
    pub window_state_id: i32,
    /// Open Screen packets received.
    pub windows_opened: u32,
    /// Close Container packets received.
    pub windows_closed: u32,
    pub messages: Vec<Message>,
    pub item_entities: Vec<ItemEntity>,
    pub pickups: Vec<Pickup>,
    pub blocks: HashMap<(i32, i32, i32), String>,
    /// Every entity the server spawned for this client (and has not removed), by id. Cleared on
    /// a respawn / world-change packet: plan 09 B4 models the client forgetting virtual entities.
    pub entities: HashMap<i32, TrackedEntity>,
    /// Every entity spawn packet in arrival order: `(entity id, protocol type id)`.
    pub spawn_log: Vec<(i32, i32)>,
    /// Every `minecraft:scale` base value of an Update Attributes packet in arrival order:
    /// `(entity id, value)` (entities that were removed again included).
    pub scale_log: Vec<(i32, f64)>,
    /// Number of remove-entities packets and removed ids in arrival order.
    pub remove_log: Vec<i32>,
    /// Spawns of an id the client already had live (a duplicate).
    pub duplicate_spawns: Vec<i32>,
    /// Malformed block-display packets (strict metadata decoding, spawn layout).
    pub packet_errors: Vec<String>,
    pub disconnected: Option<String>,
    needs_loaded: bool,
}

impl State {
    pub fn eye(&self) -> Vector3<f64> {
        let h = if self.sneaking { SNEAKING_EYE } else { STANDING_EYE };
        Vector3::new(self.pos.x, self.pos.y + h, self.pos.z)
    }

    pub fn held(&self) -> Option<&ItemInfo> {
        self.inventory.get(&(36 + self.selected_slot))
    }
}

pub struct Bot {
    pub name: String,
    pub state: Arc<Mutex<State>>,
    writer: Arc<tokio::sync::Mutex<Option<Writer>>>,
    pub transcript: Arc<Transcript>,
    sequence: Mutex<i32>,
    reader_task: Mutex<Option<tokio::task::JoinHandle<()>>>,
}

async fn send<P: ClientPacket + MultiVersionJavaPacket>(
    writer: &tokio::sync::Mutex<Option<Writer>>,
    packet: &P,
) -> Result<(), String> {
    let id = P::to_id(CURRENT_MC_VERSION);
    let mut buf = Vec::new();
    buf.write_var_int(&VarInt(id)).map_err(|e| format!("{e:?}"))?;
    packet
        .write_packet_data(&mut buf, &CURRENT_MC_VERSION)
        .map_err(|e| format!("serialize packet {id}: {e:?}"))?;
    send_raw(writer, buf).await
}

async fn send_raw(writer: &tokio::sync::Mutex<Option<Writer>>, buf: Vec<u8>) -> Result<(), String> {
    let mut g = writer.lock().await;
    let w = g.as_mut().ok_or_else(|| "write: not connected".to_string())?;
    w.write_packet(Bytes::from(buf)).await.map_err(|e| format!("write: {e}"))?;
    w.flush().await.map_err(|e| format!("flush: {e}"))
}

fn raw_with_id(id: i32, body: &[u8]) -> Vec<u8> {
    let mut buf = Vec::new();
    let _ = buf.write_var_int(&VarInt(id));
    buf.extend_from_slice(body);
    buf
}

async fn next(reader: &mut Reader, timeout: Duration) -> Result<RawPacket, String> {
    match tokio::time::timeout(timeout, reader.get_raw_packet()).await {
        Ok(Ok(p)) => Ok(p),
        Ok(Err(e)) => Err(format!("packet decode error: {e}")),
        Err(_) => Err("timed out waiting for a packet".into()),
    }
}

fn id_of<P: MultiVersionJavaPacket>() -> i32 {
    P::to_id(CURRENT_MC_VERSION)
}

impl Bot {
    pub async fn connect(
        host: &str,
        port: u16,
        name: &str,
        transcript: Arc<Transcript>,
    ) -> Result<Self, String> {
        let stream = TcpStream::connect((host, port))
            .await
            .map_err(|e| format!("connect {host}:{port}: {e}"))?;
        let _ = stream.set_nodelay(true);
        let (r, w) = stream.into_split();
        let mut reader: Reader = TCPNetworkDecoder::new(BufReader::new(r));
        let writer = Arc::new(tokio::sync::Mutex::new(Some(TCPNetworkEncoder::new(BufWriter::new(w)))));
        let t = Duration::from_secs(30);

        send(&writer, &SHandShake {
            protocol_version: VarInt(CURRENT_MC_VERSION.protocol_version()),
            server_address: host.into(),
            server_port: port,
            next_state: ConnectionState::Login,
        })
        .await?;
        // Offline-mode UUID (vanilla: v3 of "OfflinePlayer:<name>"), so a reconnect is the same player.
        let uuid = uuid::Uuid::new_v3(&uuid::Uuid::NAMESPACE_URL, b"unused");
        let uuid = offline_uuid(name).unwrap_or(uuid);
        send(&writer, &SLoginStart { name: name.into(), uuid }).await?;
        transcript.log(&format!("connecting as {name} (protocol {})", CURRENT_MC_VERSION.protocol_version()));

        // Login state. Since 26.4 (protocol 778) the server announces compression with
        // `CSetCompression` but keeps both directions uncompressed until our
        // `SLoginAcknowledged` (server `login_acknowledged.rs:19-21`, `encryption_response.rs:226-236`).
        let mut pending_threshold: Option<usize> = None;
        loop {
            let pkt = next(&mut reader, t).await?;
            if pkt.id == id_of::<CSetCompression>() {
                let mut s = &pkt.payload[..];
                let c = CSetCompression::read(&mut s, &CURRENT_MC_VERSION)
                    .map_err(|e| format!("set compression: {e}"))?;
                let threshold = usize::try_from(c.threshold.0).unwrap_or(0);
                pending_threshold = Some(threshold);
                transcript.log(&format!("compression threshold {threshold} (on after login acknowledged)"));
            } else if pkt.id == id_of::<CLoginSuccess>() {
                break;
            } else if pkt.id == clientbound::login::LOGIN_DISCONNECT.to_id(CURRENT_MC_VERSION) {
                let mut s = &pkt.payload[..];
                let reason = s.get_str().map(|b| b.to_string()).unwrap_or_default();
                return Err(format!("login refused: {reason}"));
            } else if pkt.id == clientbound::login::KEY.to_id(CURRENT_MC_VERSION) {
                return Err("server requested encryption (online mode); set online_mode = false and encryption = false".into());
            }
        }
        send(&writer, &SLoginAcknowledged).await?;
        if let Some(threshold) = pending_threshold {
            reader.set_compression(threshold);
            if let Some(w) = writer.lock().await.as_mut() {
                w.set_compression((threshold, 4));
            }
        }

        // Configuration state.
        send(&writer, &SClientInformationConfig {
            locale: "en_us",
            view_distance: 4,
            chat_mode: VarInt(0),
            chat_colors: true,
            skin_parts: 0x7F,
            main_hand: VarInt(1),
            text_filtering: false,
            server_listing: true,
        })
        .await?;
        let cfg_keep_alive = clientbound::config::KEEP_ALIVE.to_id(CURRENT_MC_VERSION);
        let cfg_ping = clientbound::config::PING.to_id(CURRENT_MC_VERSION);
        let cfg_coc = clientbound::config::CODE_OF_CONDUCT.to_id(CURRENT_MC_VERSION);
        loop {
            let pkt = next(&mut reader, t).await?;
            if pkt.id == id_of::<CKnownPacks>() {
                send(&writer, &SKnownPacks { known_packs: Vec::new() }).await?;
            } else if pkt.id == id_of::<CFinishConfig>() {
                send(&writer, &SAcknowledgeFinishConfig).await?;
                break;
            } else if pkt.id == cfg_keep_alive {
                let id = serverbound::config::KEEP_ALIVE.to_id(CURRENT_MC_VERSION);
                send_raw(&writer, raw_with_id(id, &pkt.payload)).await?;
            } else if pkt.id == cfg_ping {
                let id = serverbound::config::PONG.to_id(CURRENT_MC_VERSION);
                send_raw(&writer, raw_with_id(id, &pkt.payload)).await?;
            } else if pkt.id == cfg_coc {
                let id = serverbound::config::ACCEPT_CODE_OF_CONDUCT.to_id(CURRENT_MC_VERSION);
                send_raw(&writer, raw_with_id(id, &[])).await?;
            }
        }

        let state = Arc::new(Mutex::new(State { health: 20.0, ..State::default() }));
        let bot = Self {
            name: name.to_string(),
            state: state.clone(),
            writer: writer.clone(),
            transcript: transcript.clone(),
            sequence: Mutex::new(1),
            reader_task: Mutex::new(None),
        };

        // Play state: everything else is handled by the background reader.
        let w2 = writer.clone();
        let t2 = transcript.clone();
        let handle = tokio::spawn(async move {
            let reason = reader_loop(reader, w2, state.clone(), t2.clone()).await;
            t2.log(&format!("CONNECTION ENDED: {reason}"));
            lock(&state).disconnected.get_or_insert(reason);
        });
        *bot.reader_task.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = Some(handle);

        // Wait for the initial position (the reader confirms it and sends player-loaded).
        let deadline = Instant::now() + Duration::from_secs(60);
        loop {
            {
                let s = lock(&bot.state);
                if let Some(r) = &s.disconnected {
                    return Err(format!("disconnected during join: {r}"));
                }
                if s.teleports > 0 {
                    break;
                }
            }
            if Instant::now() > deadline {
                return Err("no initial position from the server within 60 s".into());
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        Ok(bot)
    }

    fn next_seq(&self) -> i32 {
        let mut g = self.sequence.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        *g += 1;
        *g
    }

    pub async fn command(&self, cmd: &str) -> Result<(), String> {
        self.transcript.log(&format!(">> /{cmd}"));
        send(&self.writer, &SChatCommand { command: cmd }).await
    }

    pub async fn move_to(&self, pos: Vector3<f64>, on_ground: bool) -> Result<(), String> {
        let (yaw, pitch) = {
            let mut s = lock(&self.state);
            s.pos = pos;
            s.on_ground = on_ground;
            (s.yaw, s.pitch)
        };
        send(&self.writer, &SPlayerPositionRotation {
            position: pos,
            yaw,
            pitch,
            collision: u8::from(on_ground),
        })
        .await
    }

    /// Sends a movement only if no server teleport arrived since `teleports` was read. The
    /// writer lock is taken first: the reader needs it to confirm a teleport, so a teleport
    /// is either seen here (and the step dropped) or confirmed after this step was sent (and
    /// the server ignores the step while it awaits the confirmation).
    pub async fn move_unless_teleported(&self, pos: Vector3<f64>, teleports: u32) -> Result<bool, String> {
        let mut g = self.writer.lock().await;
        let (yaw, pitch) = {
            let mut s = lock(&self.state);
            if s.teleports != teleports {
                return Ok(false);
            }
            s.pos = pos;
            s.on_ground = true;
            (s.yaw, s.pitch)
        };
        let w = g.as_mut().ok_or_else(|| "write: not connected".to_string())?;
        let packet = SPlayerPositionRotation { position: pos, yaw, pitch, collision: 1 };
        let mut buf = Vec::new();
        buf.write_var_int(&VarInt(id_of::<SPlayerPositionRotation>())).map_err(|e| format!("{e:?}"))?;
        packet.write_packet_data(&mut buf, &CURRENT_MC_VERSION).map_err(|e| format!("{e:?}"))?;
        w.write_packet(Bytes::from(buf)).await.map_err(|e| format!("write: {e}"))?;
        w.flush().await.map_err(|e| format!("flush: {e}"))?;
        Ok(true)
    }

    pub async fn look(&self, yaw: f32, pitch: f32) -> Result<(), String> {
        let on_ground = {
            let mut s = lock(&self.state);
            s.yaw = yaw;
            s.pitch = pitch;
            s.on_ground
        };
        send(&self.writer, &SPlayerRotation { yaw, pitch, ground: on_ground, horizontal_collision: false })
            .await
    }

    /// Turns to look at a world point from the current eye position.
    pub async fn look_at(&self, target: Vector3<f64>) -> Result<(f32, f32), String> {
        let eye = lock(&self.state).eye();
        let (dx, dy, dz) = (target.x - eye.x, target.y - eye.y, target.z - eye.z);
        let horiz = (dx * dx + dz * dz).sqrt();
        let yaw = (-dx).atan2(dz).to_degrees() as f32;
        let pitch = (-(dy.atan2(horiz))).to_degrees() as f32;
        self.look(yaw, pitch).await?;
        Ok((yaw, pitch))
    }

    pub async fn set_input(&self, flag: i8, on: bool) -> Result<(), String> {
        let flags = {
            let mut s = lock(&self.state);
            if on {
                s.input_flags |= flag;
            } else {
                s.input_flags &= !flag;
            }
            if flag == SPlayerInput::SNEAK {
                s.sneaking = on;
            }
            s.input_flags
        };
        send(&self.writer, &SPlayerInput { input: flags }).await
    }

    pub async fn hotbar(&self, slot: i16) -> Result<(), String> {
        lock(&self.state).selected_slot = slot;
        send(&self.writer, &SSetHeldItem { slot }).await
    }

    /// Right-click a block face, as a client does: look at the face centre, then use-item-on.
    /// `cursor` overrides the clicked point inside the block (0..1 per axis; default: the
    /// face centre).
    pub async fn use_on(&self, block: BlockPos, face: u8, cursor: Option<Vector3<f32>>, off_hand: bool) -> Result<(), String> {
        let (_, default_cursor) = face_geometry(face);
        let cursor = cursor.unwrap_or(default_cursor);
        let centre = Vector3::new(
            f64::from(block.0.x) + f64::from(cursor.x),
            f64::from(block.0.y) + f64::from(cursor.y),
            f64::from(block.0.z) + f64::from(cursor.z),
        );
        let (yaw, pitch) = self.look_at(centre).await?;
        tokio::time::sleep(Duration::from_millis(60)).await;
        let seq = self.next_seq();
        self.transcript.log(&format!(
            ">> use_on {} {} {} face={face}{} (yaw {yaw:.1} pitch {pitch:.1}) seq={seq}",
            block.0.x, block.0.y, block.0.z, if off_hand { " hand=off" } else { "" }
        ));
        send(&self.writer, &SUseItemOn {
            hand: VarInt(i32::from(off_hand)),
            position: block,
            face: VarInt(i32::from(face)),
            cursor_pos: cursor,
            inside_block: false,
            is_against_world_border: false,
            sequence: VarInt(seq),
        })
        .await
    }

    /// Sends the sign update packet (the text a client's sign editor submits) for one side.
    pub async fn update_sign(&self, block: BlockPos, front: bool, lines: [&str; 4]) -> Result<(), String> {
        self.transcript.log(&format!(
            ">> update_sign {} {} {} {} {:?}",
            block.0.x, block.0.y, block.0.z, if front { "front" } else { "back" }, lines
        ));
        send(&self.writer, &SUpdateSign {
            location: block,
            is_front_text: front,
            line_1: lines[0],
            line_2: lines[1],
            line_3: lines[2],
            line_4: lines[3],
        })
        .await
    }

    pub async fn use_item(&self) -> Result<(), String> {
        let (yaw, pitch) = {
            let s = lock(&self.state);
            (s.yaw, s.pitch)
        };
        let seq = self.next_seq();
        send(&self.writer, &SUseItem { hand: VarInt(0), sequence: VarInt(seq), yaw, pitch }).await
    }

    pub async fn player_action(&self, status: Status, pos: BlockPos, face: u8) -> Result<(), String> {
        let seq = self.next_seq();
        send(&self.writer, &SPlayerAction {
            status: VarInt(status as i32),
            position: pos,
            face,
            sequence: VarInt(seq),
        })
        .await
    }

    /// Survival mining: look at the face, start digging, wait, finish digging.
    pub async fn break_block(&self, block: BlockPos, face: u8, ticks: u64) -> Result<(), String> {
        let (n, _) = face_geometry(face);
        let centre = Vector3::new(
            f64::from(block.0.x) + 0.5 + n.x * 0.5,
            f64::from(block.0.y) + 0.5 + n.y * 0.5,
            f64::from(block.0.z) + 0.5 + n.z * 0.5,
        );
        self.look_at(centre).await?;
        tokio::time::sleep(Duration::from_millis(60)).await;
        self.transcript.log(&format!(
            ">> break {} {} {} face={face} ({ticks} ticks)",
            block.0.x, block.0.y, block.0.z
        ));
        self.player_action(Status::StartedDigging, block, face).await?;
        tokio::time::sleep(Duration::from_millis(50 * ticks)).await;
        self.player_action(Status::FinishedDigging, block, face).await
    }

    pub async fn drop_held(&self, whole_stack: bool) -> Result<(), String> {
        let status = if whole_stack { Status::DropItemStack } else { Status::DropItem };
        self.transcript.log(&format!(">> drop (stack={whole_stack})"));
        // Client-side prediction, as the vanilla client does: the server removes the item
        // without sending a slot update to the dropping player.
        {
            let mut s = lock(&self.state);
            let slot = 36 + s.selected_slot;
            let remove = match s.inventory.get_mut(&slot) {
                Some(i) if !whole_stack && i.count > 1 => {
                    i.count -= 1;
                    false
                }
                Some(_) => true,
                None => false,
            };
            if remove {
                s.inventory.remove(&slot);
            }
        }
        self.player_action(status, BlockPos::new(0, 0, 0), 0).await
    }

    pub async fn swap_hands(&self) -> Result<(), String> {
        self.player_action(Status::SwapItem, BlockPos::new(0, 0, 0), 0).await
    }

    /// Clicks a slot of a container window (window 0 = own inventory). The changed-slot list
    /// is left empty: the server is authoritative and re-syncs the client afterwards.
    pub async fn click(&self, window: i32, slot: i16, button: i8, mode: i32) -> Result<(), String> {
        let revision = {
            let st = lock(&self.state);
            // A click in the open container window carries that window's state id.
            if window != 0 && st.window.as_ref().is_some_and(|w| w.id == window) {
                st.window_state_id
            } else {
                st.inv_state_id
            }
        };
        let mode = match mode {
            1 => SlotActionType::QuickMove,
            2 => SlotActionType::Swap,
            3 => SlotActionType::Clone,
            4 => SlotActionType::Throw,
            5 => SlotActionType::QuickCraft,
            6 => SlotActionType::PickupAll,
            _ => SlotActionType::Pickup,
        };
        self.transcript.log(&format!(">> click window={window} slot={slot} button={button} mode={mode:?}"));
        send(&self.writer, &SClickSlot {
            sync_id: VarInt(window),
            revision: VarInt(revision),
            slot,
            button,
            mode,
            length_of_array: VarInt(0),
            array_of_changed_slots: Vec::new(),
            carried_item: OptionalItemStackHash(None),
        })
        .await
    }

    /// Closes the open container window like the client does on Esc: sends Close Container with
    /// the window id and forgets the window (plan 12). Fails when no window is open.
    pub async fn close_window(&self) -> Result<(), String> {
        let id = lock(&self.state).window.as_ref().map(|w| w.id).ok_or("no container window is open")?;
        self.transcript.log(&format!(">> close window {id}"));
        send(&self.writer, &SCloseContainer { window_id: VarInt(id) }).await?;
        lock(&self.state).window = None;
        Ok(())
    }

    /// Closes the connection (like quitting the game).
    pub async fn disconnect(&self) {
        self.transcript.log(">> disconnect");
        let mut w = self.writer.lock().await;
        if let Some(inner) = w.as_mut() {
            let _ = inner.flush().await;
        }
        // Dropping the encoder (write half) and aborting the reader (read half) closes the socket.
        *w = None;
        drop(w);
        lock(&self.state).disconnected = Some("closed by the scenario".into());
        if let Some(h) = self.reader_task.lock().unwrap_or_else(std::sync::PoisonError::into_inner).take() {
            h.abort();
        }
    }

    pub async fn respawn(&self) -> Result<(), String> {
        self.transcript.log(">> respawn");
        send(&self.writer, &SClientCommand::new(VarInt(SClientCommand::PERFORM_RESPAWN))).await
    }
}

/// Vanilla offline UUID: MD5("OfflinePlayer:" + name) with version 3 / IETF variant bits.
fn offline_uuid(name: &str) -> Option<uuid::Uuid> {
    let digest = md5(format!("OfflinePlayer:{name}").as_bytes());
    let mut b = digest;
    b[6] = (b[6] & 0x0f) | 0x30;
    b[8] = (b[8] & 0x3f) | 0x80;
    Some(uuid::Uuid::from_bytes(b))
}

/// Minimal MD5 (RFC 1321) so the bot needs no extra crate.
fn md5(input: &[u8]) -> [u8; 16] {
    const S: [u32; 64] = [
        7, 12, 17, 22, 7, 12, 17, 22, 7, 12, 17, 22, 7, 12, 17, 22, 5, 9, 14, 20, 5, 9, 14, 20, 5, 9,
        14, 20, 5, 9, 14, 20, 4, 11, 16, 23, 4, 11, 16, 23, 4, 11, 16, 23, 4, 11, 16, 23, 6, 10, 15,
        21, 6, 10, 15, 21, 6, 10, 15, 21, 6, 10, 15, 21,
    ];
    let k: Vec<u32> = (0..64).map(|i| ((i as f64 + 1.0).sin().abs() * 4_294_967_296.0) as u32).collect();
    let (mut a0, mut b0, mut c0, mut d0) = (0x67452301u32, 0xefcdab89u32, 0x98badcfeu32, 0x10325476u32);
    let mut msg = input.to_vec();
    let bit_len = (input.len() as u64).wrapping_mul(8);
    msg.push(0x80);
    while msg.len() % 64 != 56 {
        msg.push(0);
    }
    msg.extend_from_slice(&bit_len.to_le_bytes());
    for chunk in msg.chunks(64) {
        let m: Vec<u32> = chunk.chunks(4).map(|w| u32::from_le_bytes([w[0], w[1], w[2], w[3]])).collect();
        let (mut a, mut b, mut c, mut d) = (a0, b0, c0, d0);
        for i in 0..64 {
            let (f, g) = match i / 16 {
                0 => ((b & c) | (!b & d), i),
                1 => ((d & b) | (!d & c), (5 * i + 1) % 16),
                2 => (b ^ c ^ d, (3 * i + 5) % 16),
                _ => (c ^ (b | !d), (7 * i) % 16),
            };
            let f2 = f.wrapping_add(a).wrapping_add(k[i]).wrapping_add(m[g]);
            a = d;
            d = c;
            c = b;
            b = b.wrapping_add(f2.rotate_left(S[i]));
        }
        a0 = a0.wrapping_add(a);
        b0 = b0.wrapping_add(b);
        c0 = c0.wrapping_add(c);
        d0 = d0.wrapping_add(d);
    }
    let mut out = [0u8; 16];
    out[..4].copy_from_slice(&a0.to_le_bytes());
    out[4..8].copy_from_slice(&b0.to_le_bytes());
    out[8..12].copy_from_slice(&c0.to_le_bytes());
    out[12..].copy_from_slice(&d0.to_le_bytes());
    out
}

pub fn lock(m: &Mutex<State>) -> MutexGuard<'_, State> {
    m.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// Face id (0 down, 1 up, 2 north, 3 south, 4 west, 5 east) → (outward normal, cursor in block).
pub fn face_geometry(face: u8) -> (Vector3<f64>, Vector3<f32>) {
    match face {
        0 => (Vector3::new(0.0, -1.0, 0.0), Vector3::new(0.5, 0.0, 0.5)),
        1 => (Vector3::new(0.0, 1.0, 0.0), Vector3::new(0.5, 1.0, 0.5)),
        2 => (Vector3::new(0.0, 0.0, -1.0), Vector3::new(0.5, 0.5, 0.0)),
        3 => (Vector3::new(0.0, 0.0, 1.0), Vector3::new(0.5, 0.5, 1.0)),
        4 => (Vector3::new(-1.0, 0.0, 0.0), Vector3::new(0.0, 0.5, 0.5)),
        _ => (Vector3::new(1.0, 0.0, 0.0), Vector3::new(1.0, 0.5, 0.5)),
    }
}

fn inv_index_to_window_slot(i: i32) -> i16 {
    match i {
        0..=8 => (36 + i) as i16,
        9..=35 => i as i16,
        36..=39 => (8 - (i - 36)) as i16,
        40 => 45,
        _ => -1,
    }
}

/// Block updates are only written to the transcript within 12 blocks of the bot (the world
/// produces many unrelated ones: kelp growth, fluids...). All are recorded for `expect_block`.
fn near(st: &State, pos: BlockPos) -> bool {
    (f64::from(pos.0.x) - st.pos.x).abs() < 12.0
        && (f64::from(pos.0.y) - st.pos.y).abs() < 12.0
        && (f64::from(pos.0.z) - st.pos.z).abs() < 12.0
}

fn block_name(state: u16) -> String {
    match BlockStateId::new(state) {
        Some(id) => Block::from_state_id(id).name.to_string(),
        None => format!("state#{state}"),
    }
}

async fn reader_loop(
    mut reader: Reader,
    writer: Arc<tokio::sync::Mutex<Option<Writer>>>,
    state: Arc<Mutex<State>>,
    tr: Arc<Transcript>,
) -> String {
    let v = &CURRENT_MC_VERSION;
    let id_keep_alive = id_of::<CKeepAlive>();
    let id_ping = id_of::<CPlayPing>();
    let id_position = id_of::<CPlayerPosition>();
    let id_login = id_of::<CLogin>();
    let id_respawn = id_of::<CRespawn>();
    let id_batch_end = id_of::<CChunkBatchEnd>();
    let id_system_chat = id_of::<CSystemChatMessage>();
    let id_action_bar = id_of::<CActionBar>();
    let id_title = id_of::<CTitleText>();
    let id_health = id_of::<CSetHealth>();
    let id_container_content = id_of::<CSetContainerContent>();
    let id_container_slot = id_of::<CSetContainerSlot>();
    let id_open_screen = id_of::<COpenScreen>();
    let id_close_container = id_of::<CCloseContainer>();
    let id_player_inventory = id_of::<CSetPlayerInventory>();
    let id_selected_slot = id_of::<CSetSelectedSlot>();
    let id_spawn_entity = id_of::<CSpawnEntity>();
    let id_remove_entities = id_of::<CRemoveEntities>();
    let id_take_item = id_of::<CTakeItemEntity>();
    let id_block_update = id_of::<CBlockUpdate>();
    let id_multi_block = id_of::<CMultiBlockUpdate>();
    let id_disconnect = id_of::<CPlayDisconnect>();
    let id_death = id_of::<CCombatDeath>();
    let id_start_config = id_of::<CStartConfiguration>();
    let id_game_event = id_of::<CGameEvent>();
    let id_set_camera = id_of::<CSetCamera>();
    let id_update_time = id_of::<CUpdateTime>();
    let item_type = i32::from(EntityType::ITEM.id);
    let block_display_type = entities::block_display_type();
    let id_entity_metadata = id_of::<CSetEntityMetadata>();
    let id_entity_pos = id_of::<CUpdateEntityPos>();
    let id_entity_pos_rot = id_of::<CUpdateEntityPosRot>();
    let id_entity_sync = id_of::<CEntityPositionSync>();
    let id_attributes = id_of::<CUpdateAttributes>();
    let mannequin_type = i32::from(EntityType::MANNEQUIN.id);

    loop {
        let pkt = match reader.get_raw_packet().await {
            Ok(p) => p,
            Err(e) => return format!("read error: {e}"),
        };
        let mut s: &[u8] = &pkt.payload[..];
        let id = pkt.id;
        let result: Result<(), String> = async {
            if id == id_keep_alive {
                let k = s.get_i64_be().map_err(|e| e.to_string())?;
                send(&writer, &SKeepAlive { keep_alive_id: k }).await?;
            } else if id == id_ping {
                let pid = s.get_i32_be().map_err(|e| e.to_string())?;
                send(&writer, &SPlayPong { id: pid }).await?;
            } else if id == id_batch_end {
                send(&writer, &SChunkBatch { chunks_per_tick: 64.0 }).await?;
            } else if id == id_position {
                let p = CPlayerPosition::read(&mut s, v).map_err(|e| e.to_string())?;
                let (pos, yaw, pitch, needs_loaded) = {
                    let mut st = lock(&state);
                    let rel = |f: PositionFlag| p.relatives.contains(&f);
                    let x = if rel(PositionFlag::X) { st.pos.x + p.position.x } else { p.position.x };
                    let y = if rel(PositionFlag::Y) { st.pos.y + p.position.y } else { p.position.y };
                    let z = if rel(PositionFlag::Z) { st.pos.z + p.position.z } else { p.position.z };
                    let yaw = if rel(PositionFlag::YRot) { st.yaw + p.yaw } else { p.yaw };
                    let pitch = if rel(PositionFlag::XRot) { st.pitch + p.pitch } else { p.pitch };
                    let from = st.pos;
                    st.pos = Vector3::new(x, y, z);
                    st.yaw = yaw;
                    st.pitch = pitch;
                    st.teleports += 1;
                    let nl = st.needs_loaded || st.teleports == 1;
                    st.needs_loaded = false;
                    tr.log(&format!(
                        "<< teleport #{} to {x:.2} {y:.2} {z:.2} yaw {yaw:.1} pitch {pitch:.1} (from {:.2} {:.2} {:.2})",
                        st.teleports, from.x, from.y, from.z
                    ));
                    (st.pos, yaw, pitch, nl)
                };
                send(&writer, &SConfirmTeleport { teleport_id: p.teleport_id, position: pos, yaw, pitch }).await?;
                send(&writer, &SPlayerPositionRotation { position: pos, yaw, pitch, collision: 1 }).await?;
                if needs_loaded {
                    send(&writer, &SPlayerLoaded).await?;
                }
            } else if id == id_login {
                let eid = s.get_i32_be().map_err(|e| e.to_string())?;
                lock(&state).entity_id = eid;
                tr.log(&format!("<< login: entity id {eid}"));
                // The initial game mode (a rejoining spectator is logged in as one): protocol
                // 26.x layout, hardcore, dimension names, three VarInts, three flags, dimension
                // type, dimension name, hashed seed, then the game mode.
                let mode = (|| -> Result<u8, String> {
                    let mut r: &[u8] = s;
                    let _hardcore = r.get_bool().map_err(|e| e.to_string())?;
                    let names = r.get_var_int().map_err(|e| e.to_string())?.0;
                    for _ in 0..names.clamp(0, 16) {
                        let _ = r.get_str().map_err(|e| e.to_string())?;
                    }
                    for _ in 0..3 {
                        let _ = r.get_var_int().map_err(|e| e.to_string())?;
                    }
                    for _ in 0..3 {
                        let _ = r.get_bool().map_err(|e| e.to_string())?;
                    }
                    let _dim = r.get_var_int().map_err(|e| e.to_string())?;
                    let _name = r.get_str().map_err(|e| e.to_string())?;
                    let _seed = r.get_i64_be().map_err(|e| e.to_string())?;
                    r.get_u8().map_err(|e| e.to_string())
                })();
                match mode {
                    Ok(m) if m <= 3 => {
                        lock(&state).gamemode = m;
                        tr.log(&format!("<< login: game mode {m}"));
                    }
                    other => tr.log(&format!("<< login: game mode not decoded ({other:?})")),
                }
            } else if id == id_respawn {
                let r = CRespawn::read(&mut s, v).map_err(|e| e.to_string())?;
                let mut st = lock(&state);
                st.world_changes += 1;
                st.dimension = r.player_spawn_info.dimension.minecraft_name.to_string();
                st.gamemode = r.player_spawn_info.game_mode;
                st.needs_loaded = true;
                st.dead = false;
                // A new client level starts without weather.
                st.rain = 0.0;
                st.thunder = 0.0;
                st.raining = false;
                // Plan 09 B4: the client forgets virtual entities on a world change / respawn.
                let forgotten = st.entities.len();
                st.entities.clear();
                if forgotten > 0 {
                    tr.log(&format!("<< client forgot {forgotten} entities (respawn/world change)"));
                }
                tr.log(&format!(
                    "<< respawn/world change #{}: dimension {} gamemode {}",
                    st.world_changes, st.dimension, st.gamemode
                ));
            } else if id == id_game_event {
                // Game event 3 = change game mode (the value is the new mode).
                let event = s.get_u8().map_err(|e| e.to_string())?;
                let value = s.get_f32_be().map_err(|e| e.to_string())?;
                if event == 3 {
                    let mut st = lock(&state);
                    st.gamemode = value as u8;
                    st.gamemode_log.push(value as u8);
                    tr.log(&format!("<< game mode change #{} -> {}", st.gamemode_log.len(), value as u8));
                } else if matches!(event, 1 | 2 | 7 | 8) {
                    let mut st = lock(&state);
                    match event {
                        1 => {
                            st.raining = true;
                            st.rain = 0.0;
                        }
                        2 => {
                            st.raining = false;
                            st.rain = 1.0;
                        }
                        7 => st.rain = value.clamp(0.0, 1.0),
                        _ => st.thunder = value.clamp(0.0, 1.0),
                    }
                    st.weather_events += 1;
                    tr.log(&format!(
                        "<< weather event {event} ({value:.2}): rain {:.2} thunder {:.2} raining {}",
                        st.rain, st.thunder, st.raining
                    ));
                }
            } else if id == id_update_time {
                // Game time, then (26.1+) the clock updates: id, total ticks, partial tick, rate.
                let _game_time = s.get_i64_be().map_err(|e| e.to_string())?;
                let n = s.get_var_int().map_err(|e| e.to_string())?.0;
                let mut first: Option<(i64, f32)> = None;
                for _ in 0..n.clamp(0, 16) {
                    let _clock = s.get_var_int().map_err(|e| e.to_string())?.0;
                    let total = s.get_var_long().map_err(|e| e.to_string())?.0;
                    let _partial = s.get_f32_be().map_err(|e| e.to_string())?;
                    let rate = s.get_f32_be().map_err(|e| e.to_string())?;
                    first.get_or_insert((total, rate));
                }
                if let Some((total, rate)) = first {
                    let mut st = lock(&state);
                    st.day_clock = Some((total, rate, std::time::Instant::now()));
                    st.time_packets += 1;
                    tr.log(&format!("<< time #{}: day time {total} ({}), rate {rate}", st.time_packets, total.rem_euclid(24_000)));
                }
            } else if id == id_set_camera {
                let eid = s.get_var_int().map_err(|e| e.to_string())?.0;
                let mut st = lock(&state);
                st.camera = Some(eid);
                st.camera_packets += 1;
                tr.log(&format!("<< set camera #{} -> entity {eid} (own id {})", st.camera_packets, st.entity_id));
            } else if id == id_system_chat || id == id_action_bar || id == id_title {
                let comp = s.get_component(v).map_err(|e| e.to_string())?;
                let overlay = id == id_system_chat && s.get_bool().unwrap_or(false);
                let kind = if id == id_title {
                    "title"
                } else if id == id_action_bar || overlay {
                    "actionbar"
                } else {
                    "chat"
                };
                let text = comp.get_text();
                tr.log(&format!("<< {kind}: {text}"));
                lock(&state).messages.push(Message { kind, text });
            } else if id == id_health {
                let h = CSetHealth::read(&mut s, v).map_err(|e| e.to_string())?;
                let mut st = lock(&state);
                if h.health <= 0.0 && !st.dead {
                    st.dead = true;
                    st.deaths += 1;
                }
                if (h.health - st.health).abs() > f32::EPSILON {
                    tr.log(&format!("<< health {:.1} food {}", h.health, h.food.0));
                }
                st.health = h.health;
                st.food = h.food.0;
            } else if id == id_death {
                let mut st = lock(&state);
                if !st.dead {
                    st.dead = true;
                    st.deaths += 1;
                }
                tr.log("<< combat death");
            } else if id == id_container_content {
                let c = CSetContainerContent::read(&mut s, v).map_err(|e| e.to_string())?;
                if c.window_id.0 == 0 {
                    let mut st = lock(&state);
                    st.inv_state_id = c.state_id.0;
                    st.inventory.clear();
                    for (i, item) in c.slot_data.iter().enumerate() {
                        if let Some(info) = ItemInfo::from_stack(&item.0) {
                            st.inventory.insert(i as i16, info);
                        }
                    }
                    let desc: Vec<String> =
                        st.inventory.iter().map(|(k, i)| format!("{k}:{}", i.describe())).collect();
                    tr.log(&format!("<< inventory content: [{}]", desc.join(", ")));
                } else {
                    let mut st = lock(&state);
                    let mut kept = false;
                    if let Some(w) = st.window.as_mut().filter(|w| w.id == c.window_id.0) {
                        w.slots.clear();
                        for (i, item) in c.slot_data.iter().enumerate() {
                            if let Some(info) = ItemInfo::from_stack(&item.0) {
                                w.slots.insert(i as i16, info);
                            }
                        }
                        w.content_seen = true;
                        kept = true;
                    }
                    if kept {
                        st.window_state_id = c.state_id.0;
                    }
                    let desc: Vec<String> = st
                        .window
                        .as_ref()
                        .filter(|w| w.id == c.window_id.0)
                        .map(|w| w.slots.iter().take(54).map(|(k, i)| format!("{k}:{}", i.describe())).collect())
                        .unwrap_or_default();
                    tr.log(&format!(
                        "<< container {} content ({} slots) [{}]",
                        c.window_id.0,
                        c.slot_data.len(),
                        desc.join(", ")
                    ));
                }
            } else if id == id_open_screen {
                let sync_id = s.get_var_int().map_err(|e| e.to_string())?.0;
                let kind = s.get_var_int().map_err(|e| e.to_string())?.0;
                let title = s.get_component(v).map(|c| c.get_text()).map_err(|e| e.to_string())?;
                tr.log(&format!("<< open screen id={sync_id} type={kind} title=\"{title}\""));
                let mut st = lock(&state);
                st.windows_opened += 1;
                st.window = Some(Window { id: sync_id, kind, title, ..Window::default() });
            } else if id == id_close_container {
                let c = CCloseContainer::read(&mut s, v).map_err(|e| e.to_string())?;
                tr.log(&format!("<< close container {}", c.sync_id.0));
                let mut st = lock(&state);
                st.windows_closed += 1;
                if st.window.as_ref().is_some_and(|w| w.id == c.sync_id.0) {
                    st.window = None;
                }
            } else if id == id_container_slot {
                let c = CSetContainerSlot::read(&mut s, v).map_err(|e| e.to_string())?;
                let info = ItemInfo::from_stack(&c.slot_data.0);
                tr.log(&format!(
                    "<< container {} slot {} = {}",
                    c.window_id,
                    c.slot,
                    info.as_ref().map_or("empty".into(), ItemInfo::describe)
                ));
                if c.window_id == 0 {
                    let mut st = lock(&state);
                    st.inv_state_id = c.state_id.0;
                    match info {
                        Some(i) => st.inventory.insert(c.slot, i),
                        None => st.inventory.remove(&c.slot),
                    };
                } else {
                    let mut st = lock(&state);
                    let mut kept = false;
                    if let Some(w) = st.window.as_mut().filter(|w| w.id == i32::from(c.window_id)) {
                        match info {
                            Some(i) => w.slots.insert(c.slot, i),
                            None => w.slots.remove(&c.slot),
                        };
                        kept = true;
                    }
                    if kept {
                        st.window_state_id = c.state_id.0;
                    }
                }
            } else if id == id_player_inventory {
                let idx = s.get_var_int().map_err(|e| e.to_string())?.0;
                let item = pumpkin_protocol::codec::item_stack_seralizer::ItemStackSerializer::read_with_version(&mut s, v)
                    .map_err(|e| e.to_string())?;
                let info = ItemInfo::from_stack(&item.0);
                let slot = inv_index_to_window_slot(idx);
                tr.log(&format!(
                    "<< inventory slot {idx} (window slot {slot}) = {}",
                    info.as_ref().map_or("empty".into(), ItemInfo::describe)
                ));
                let mut st = lock(&state);
                match info {
                    Some(i) => st.inventory.insert(slot, i),
                    None => st.inventory.remove(&slot),
                };
            } else if id == id_selected_slot {
                let slot = s.get_var_int().map_err(|e| e.to_string())?.0;
                lock(&state).selected_slot = slot as i16;
                tr.log(&format!("<< selected hotbar slot {slot}"));
            } else if id == id_spawn_entity {
                let eid = s.get_var_int().map_err(|e| e.to_string())?.0;
                let _uuid = s.get_uuid().map_err(|e| e.to_string())?;
                let ty = s.get_var_int().map_err(|e| e.to_string())?.0;
                let x = s.get_f64_be().map_err(|e| e.to_string())?;
                let y = s.get_f64_be().map_err(|e| e.to_string())?;
                let z = s.get_f64_be().map_err(|e| e.to_string())?;
                if ty == item_type {
                    tr.log(&format!("<< item entity {eid} spawned at {x:.2} {y:.2} {z:.2}"));
                    lock(&state).item_entities.push(ItemEntity { id: eid, pos: Vector3::new(x, y, z), removed: false });
                }
                if entities::display_kind(ty).is_none() && ty != item_type {
                    tr.log(&format!("<< entity {eid} (type {ty}) spawned at {x:.1} {y:.1} {z:.1}"));
                }
                {
                    let mut st = lock(&state);
                    st.spawn_log.push((eid, ty));
                    if st.entities.insert(eid, TrackedEntity::new(eid, ty, Vector3::new(x, y, z))).is_some()
                        && ty == block_display_type
                    {
                        st.duplicate_spawns.push(eid);
                        tr.log(&format!("!! duplicate spawn of block display {eid}"));
                    }
                    if entities::display_kind(ty).is_some() {
                        // velocity (zero vector = 1 byte), pitch, yaw, head yaw, data (VarInt)
                        let rest = s.len();
                        if rest != 5 {
                            st.packet_errors.push(format!("display {eid} (type {ty}): spawn packet has {rest} trailing byte(s), expected 5"));
                        }
                    }
                }
            } else if id == id_entity_pos || id == id_entity_pos_rot {
                // Only item entities are tracked (for `pickup`).
                let (eid, d) = if id == id_entity_pos {
                    let p = CUpdateEntityPos::read(&mut s, v).map_err(|e| e.to_string())?;
                    (p.entity_id.0, p.delta)
                } else {
                    let p = CUpdateEntityPosRot::read(&mut s, v).map_err(|e| e.to_string())?;
                    (p.entity_id.0, p.delta)
                };
                let mut st = lock(&state);
                for e in st.item_entities.iter_mut().filter(|e| e.id == eid) {
                    e.pos = Vector3::new(
                        e.pos.x + f64::from(d.x) / 4096.0,
                        e.pos.y + f64::from(d.y) / 4096.0,
                        e.pos.z + f64::from(d.z) / 4096.0,
                    );
                }
                if let Some(e) = st.entities.get_mut(&eid) {
                    e.pos = Vector3::new(
                        e.pos.x + f64::from(d.x) / 4096.0,
                        e.pos.y + f64::from(d.y) / 4096.0,
                        e.pos.z + f64::from(d.z) / 4096.0,
                    );
                    e.moves += 1;
                }
            } else if id == id_entity_sync {
                let eid = s.get_var_int().map_err(|e| e.to_string())?.0;
                let _path = s.get_var_int().map_err(|e| e.to_string())?;
                let x = s.get_f64_be().map_err(|e| e.to_string())?;
                let y = s.get_f64_be().map_err(|e| e.to_string())?;
                let z = s.get_f64_be().map_err(|e| e.to_string())?;
                let mut st = lock(&state);
                for e in st.item_entities.iter_mut().filter(|e| e.id == eid) {
                    e.pos = Vector3::new(x, y, z);
                }
                if let Some(e) = st.entities.get_mut(&eid) {
                    e.pos = Vector3::new(x, y, z);
                    e.moves += 1;
                }
            } else if id == id_attributes {
                // Update Attributes: entity id, then (attribute id, base value, modifiers)*.
                let eid = s.get_var_int().map_err(|e| e.to_string())?.0;
                let n = s.get_var_int().map_err(|e| e.to_string())?.0;
                let scale_id = i32::try_from(pumpkin_data::attributes::Attributes::SCALE.id).unwrap_or(-1);
                for _ in 0..n.clamp(0, 64) {
                    let attr = s.get_var_int().map_err(|e| e.to_string())?.0;
                    let base = s.get_f64_be().map_err(|e| e.to_string())?;
                    let mods = s.get_var_int().map_err(|e| e.to_string())?.0;
                    for _ in 0..mods.clamp(0, 64) {
                        let _id = s.get_str().map_err(|e| e.to_string())?;
                        let _amount = s.get_f64_be().map_err(|e| e.to_string())?;
                        let _op = s.get_i8().map_err(|e| e.to_string())?;
                    }
                    if attr == scale_id {
                        let mut st = lock(&state);
                        st.scale_log.push((eid, base));
                        if let Some(e) = st.entities.get_mut(&eid) {
                            e.scale_attr = Some(base);
                        }
                    }
                }
            } else if id == id_remove_entities {
                let n = s.get_var_int().map_err(|e| e.to_string())?.0;
                let mut st = lock(&state);
                for _ in 0..n.clamp(0, 4096) {
                    let eid = s.get_var_int().map_err(|e| e.to_string())?.0;
                    for e in st.item_entities.iter_mut().filter(|e| e.id == eid) {
                        e.removed = true;
                        tr.log(&format!("<< item entity {eid} removed"));
                    }
                    st.remove_log.push(eid);
                    if let Some(e) = st.entities.remove(&eid)
                        && entities::display_kind(e.ty).is_none()
                        && e.ty != item_type
                    {
                        tr.log(&format!("<< entity {eid} (type {}) removed at {:.1} {:.1} {:.1}", e.ty, e.pos.x, e.pos.y, e.pos.z));
                    }
                }
            } else if id == id_entity_metadata {
                let eid = s.get_var_int().map_err(|e| e.to_string())?.0;
                let mut st = lock(&state);
                // Every entity but block displays: name, label, pose and flags (plan 17 phase 5).
                if st.entities.get(&eid).is_some_and(|e| entities::display_kind(e.ty).is_none()) {
                    // (stops at the first serializer the bot does not know: item stacks, ...)
                    let (seen, _) = entities::scan_meta(s);
                    if let Some(e) = st.entities.get_mut(&eid) {
                        e.seen.merge(&seen);
                    }
                }
                // Mannequins: remember whether (and with which bytes) the profile arrived.
                if st.entities.get(&eid).is_some_and(|e| e.ty == mannequin_type) {
                    match entities::scan_mannequin_profile(s) {
                        entities::ProfileScan::Found(bytes) => {
                            if let Some(e) = st.entities.get_mut(&eid) {
                                e.profile = Some(bytes);
                                e.meta_updates += 1;
                            }
                        }
                        entities::ProfileScan::Absent => {}
                        entities::ProfileScan::Unknown(why) => {
                            tr.log(&format!("<< mannequin {eid}: metadata not fully understood by the bot ({why})"));
                        }
                    }
                }
                // Only the displays the plugin sends are decoded (strictly); everything else is the
                // server's own.
                if let Some(kind) = st.entities.get(&eid).and_then(|e| entities::display_kind(e.ty)) {
                    match entities::decode_display(s, kind) {
                        Ok(meta) => {
                            if let Some(e) = st.entities.get_mut(&eid) {
                                entities::apply(e, &meta);
                            }
                        }
                        Err(err) => {
                            let msg = format!("{kind:?} display {eid}: malformed metadata: {err} (bytes {s:02x?})");
                            tr.log(&format!("!! {msg}"));
                            st.packet_errors.push(msg);
                        }
                    }
                }
            } else if id == id_take_item {
                let t = CTakeItemEntity::read(&mut s, v).map_err(|e| e.to_string())?;
                tr.log(&format!(
                    "<< pickup: entity {} collected by {} (amount {})",
                    t.entity_id.0, t.collector_entity_id.0, t.stack_amount.0
                ));
                lock(&state).pickups.push(Pickup {
                    entity_id: t.entity_id.0,
                    collector: t.collector_entity_id.0,
                    amount: t.stack_amount.0,
                });
            } else if id == id_block_update {
                let pos = s.get_block_pos(v).map_err(|e| e.to_string())?;
                let sid = s.get_var_int().map_err(|e| e.to_string())?.0;
                let name = block_name(u16::try_from(sid).unwrap_or(0));
                let mut st = lock(&state);
                if near(&st, pos) {
                    tr.log(&format!("<< block {} {} {} = {name}", pos.0.x, pos.0.y, pos.0.z));
                }
                st.blocks.insert((pos.0.x, pos.0.y, pos.0.z), name);
            } else if id == id_multi_block {
                let m = CMultiBlockUpdate::read(&mut s, v).map_err(|e| e.to_string())?;
                let mut st = lock(&state);
                for (pos, sid) in &m.updates {
                    let name = block_name(sid.as_u16());
                    if near(&st, *pos) {
                        tr.log(&format!("<< block {} {} {} = {name} (multi)", pos.0.x, pos.0.y, pos.0.z));
                    }
                    st.blocks.insert((pos.0.x, pos.0.y, pos.0.z), name);
                }
            } else if id == id_disconnect {
                let reason = s.get_component(v).map(|c| c.get_text()).unwrap_or_default();
                return Err(format!("kicked: {reason}"));
            } else if id == id_start_config {
                return Err("server switched the connection back to configuration (not supported by wiaj-bot)".into());
            }
            Ok(())
        }
        .await;
        if let Err(e) = result {
            if e.starts_with("kicked") || e.starts_with("server switched") {
                return e;
            }
            tr.log(&format!("!! packet 0x{id:02x} handling error: {e}"));
            if e.starts_with("write") || e.starts_with("flush") {
                return e;
            }
        }
    }
}

impl State {
    /// The day time (0..24000) the client shows now: the last clock update advanced by the time
    /// since at its rate (20 ticks per second).
    #[must_use]
    pub fn day_time(&self) -> Option<i64> {
        let (total, rate, at) = self.day_clock?;
        #[allow(clippy::cast_possible_truncation)]
        let advanced = (at.elapsed().as_secs_f64() * 20.0 * f64::from(rate)) as i64;
        Some(total.saturating_add(advanced).rem_euclid(24_000))
    }
}
