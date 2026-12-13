//! `/jar selftest` subcommand (Plan I4).

use pumpkin_plugin_api::Server;
use pumpkin_plugin_api::command::{CommandError, CommandSender, ConsumedArgs};
use pumpkin_plugin_api::commands::CommandHandler;

use crate::permissions::{self, perm};
use crate::selftest;
use crate::state;
use crate::text::{self, msg};

pub struct SelftestHandler;

impl CommandHandler for SelftestHandler {
    async fn handle(
        &self,
        sender: CommandSender,
        server: Server,
        _args: ConsumedArgs,
    ) -> Result<i32, CommandError> {
        if !permissions::sender_has(&sender, perm::ADMIN).await {
            text::send_sender(&sender, msg::NO_PERMISSION);
            return Ok(1);
        }

        text::send_sender(&sender, msg::SELFTEST_STARTED);
        selftest::run(&server).await;
        Ok(1)
    }
}

/// `/jar selftest phases`: prints and resets the per-phase tick timing window
/// (`SELFTEST INFO phase_times: ...`), without running the checks.
pub struct PhasesHandler;

impl CommandHandler for PhasesHandler {
    async fn handle(
        &self,
        sender: CommandSender,
        _server: Server,
        _args: ConsumedArgs,
    ) -> Result<i32, CommandError> {
        if !permissions::sender_has(&sender, perm::ADMIN).await {
            text::send_sender(&sender, msg::NO_PERMISSION);
            return Ok(1);
        }
        crate::tick::log_phase_times();
        Ok(1)
    }
}

/// `/jar selftest mirror_demo`: a miniature cow for the bot scenario `mirrors_mobs`.
pub struct MirrorDemoHandler;

impl CommandHandler for MirrorDemoHandler {
    async fn handle(
        &self,
        sender: CommandSender,
        server: Server,
        _args: ConsumedArgs,
    ) -> Result<i32, CommandError> {
        if !permissions::sender_has(&sender, perm::ADMIN).await {
            text::send_sender(&sender, msg::NO_PERMISSION);
            return Ok(1);
        }
        match crate::preview::mirrors::start_demo(&server).await {
            Ok(()) => tracing::info!("SELFTEST INFO mirror_demo: started"),
            Err(why) => tracing::error!("SELFTEST FAIL mirror_demo: {why}"),
        }
        Ok(1)
    }
}

/// `/jar selftest outside_drop`: deletes the outside cache of every placed jar (bot scenario
/// `preview_interior_cold`: a jar that was never captured must not break anything).
pub struct OutsideDropHandler;

impl CommandHandler for OutsideDropHandler {
    async fn handle(
        &self,
        sender: CommandSender,
        _server: Server,
        _args: ConsumedArgs,
    ) -> Result<i32, CommandError> {
        if !permissions::sender_has(&sender, perm::ADMIN).await {
            text::send_sender(&sender, msg::NO_PERMISSION);
            return Ok(1);
        }
        let n = crate::preview::outside::drop_all_for_test();
        tracing::info!("SELFTEST INFO outside_drop: dropped the cache of {n} placed jar(s)");
        Ok(1)
    }
}

/// `/jar selftest content_roundtrip` (plan 18 phase 6): block entity contents through the host.
pub struct ContentRoundtripHandler;

impl CommandHandler for ContentRoundtripHandler {
    async fn handle(
        &self,
        sender: CommandSender,
        _server: Server,
        _args: ConsumedArgs,
    ) -> Result<i32, CommandError> {
        if !permissions::sender_has(&sender, perm::ADMIN).await {
            text::send_sender(&sender, msg::NO_PERMISSION);
            return Ok(1);
        }
        let Some(player) = sender.as_player() else {
            text::send_sender(&sender, msg::PLAYERS_ONLY);
            return Ok(1);
        };
        crate::selftest_content::run_content_roundtrip(&player).await;
        Ok(1)
    }
}

/// `/jar selftest shell|content`: live-world checks of the cell the admin stands in (bot scenarios).
pub struct LiveCheckHandler {
    pub content: bool,
    /// `/jar selftest light_probe` instead of a shell/content check.
    pub light: bool,
    /// `/jar selftest materialize_states` (plan 18): the content check under its own name.
    pub states: bool,
}

impl CommandHandler for LiveCheckHandler {
    async fn handle(
        &self,
        sender: CommandSender,
        server: Server,
        _args: ConsumedArgs,
    ) -> Result<i32, CommandError> {
        if !permissions::sender_has(&sender, perm::ADMIN).await {
            text::send_sender(&sender, msg::NO_PERMISSION);
            return Ok(1);
        }
        let Some(player) = sender.as_player() else {
            text::send_sender(&sender, msg::PLAYERS_ONLY);
            return Ok(1);
        };
        if self.states {
            crate::selftest_shell::run_materialize_states(&server, &player);
        } else if self.light {
            crate::selftest_shell::run_light_probe(&server, &player);
        } else if self.content {
            crate::selftest_shell::run_content(&server, &player);
        } else {
            crate::selftest_shell::run_shell(&server, &player);
        }
        Ok(1)
    }
}

/// `/jar selftest marker <x> <y> <z> <block>`: the live block at an interior-world position.
pub struct MarkerHandler;

impl CommandHandler for MarkerHandler {
    async fn handle(
        &self,
        sender: CommandSender,
        server: Server,
        args: ConsumedArgs,
    ) -> Result<i32, CommandError> {
        if !permissions::sender_has(&sender, perm::ADMIN).await {
            text::send_sender(&sender, msg::NO_PERMISSION);
            return Ok(1);
        }
        let spec = match args.get_value("spec") {
            pumpkin_plugin_api::command::Arg::Simple(s) => s,
            _ => String::new(),
        };
        crate::selftest_shell::run_marker(&server, &spec);
        Ok(1)
    }
}

/// `/jar selftest legacy`: pretend the plugin was just upgraded (see `materialize::debug_make_legacy`).
pub struct LegacyHandler;

impl CommandHandler for LegacyHandler {
    async fn handle(
        &self,
        sender: CommandSender,
        _server: Server,
        _args: ConsumedArgs,
    ) -> Result<i32, CommandError> {
        if !permissions::sender_has(&sender, perm::ADMIN).await {
            text::send_sender(&sender, msg::NO_PERMISSION);
            return Ok(1);
        }
        let n = crate::interior::materialize::debug_make_legacy();
        tracing::info!("SELFTEST INFO legacy: {n} materialization map(s) forgotten; every existing cell is legacy now");
        Ok(1)
    }
}

/// `/jar selftest restore_giveup`: the restore of the player's session gave up (bot scenario
/// `session_restore_gone`): a session of a missing jar with the fallback 12 blocks east of the
/// player is created and the give-up path runs, which must move the player there with a message.
pub struct RestoreGiveUpHandler;

impl CommandHandler for RestoreGiveUpHandler {
    async fn handle(
        &self,
        sender: CommandSender,
        server: Server,
        _args: ConsumedArgs,
    ) -> Result<i32, CommandError> {
        if !permissions::sender_has(&sender, perm::ADMIN).await {
            text::send_sender(&sender, msg::NO_PERMISSION);
            return Ok(1);
        }
        let Some(player) = sender.as_player() else {
            tracing::info!("SELFTEST SKIP restore_giveup (needs a player)");
            return Ok(1);
        };
        let id = crate::state::player_id_from_uuid(player.get_id());
        let (x, y, z) = player.get_position();
        let world = crate::worlds::key_of(&player.get_world());
        crate::state::with_sessions(|s| {
            s.insert(
                id,
                wiaj_core::sessions::Session {
                    jar: wiaj_core::ids::JarId::from_u128(0x5e1f_7e57_0000_0000_0000_0000_0000_0f01),
                    pos: [x, y, z],
                    yaw: 0.0,
                    pitch: 0.0,
                    pending_until: None,
                },
            );
            s.set_fallback(id, wiaj_core::sessions::Fallback { world, pos: [x + 12.0, y, z] });
        });
        crate::interior::service::give_up_restore(&server, &player, id).await;
        let left = crate::state::with_sessions(|s| s.get(id).is_some()).unwrap_or(true);
        if left {
            tracing::error!("SELFTEST FAIL restore_giveup: the session was not removed");
        } else {
            tracing::info!("SELFTEST OK restore_giveup");
        }
        Ok(1)
    }
}

/// `/jar selftest styled_item`: gives the player a stick whose name and lore carry real colors
/// (`§a` / `§c` through `text::legacy`), for the bot scenario that checks whether styling survives
/// in the item components the server sends (plan 13 D6, UPSTREAM I7).
pub struct StyledItemHandler;

impl CommandHandler for StyledItemHandler {
    async fn handle(
        &self,
        sender: CommandSender,
        _server: Server,
        _args: ConsumedArgs,
    ) -> Result<i32, CommandError> {
        if !permissions::sender_has(&sender, perm::ADMIN).await {
            text::send_sender(&sender, msg::NO_PERMISSION);
            return Ok(1);
        }
        let Some(player) = sender.as_player() else {
            tracing::info!("SELFTEST SKIP styled_item (needs a player)");
            return Ok(1);
        };
        let stack = pumpkin_plugin_api::ItemStack::new("minecraft:stick", 1);
        stack.set_custom_name(Some(text::legacy("§aStyled Name"))).await;
        stack.set_lore(vec![text::legacy("§cStyled Lore")]).await;
        let mut placed = false;
        for slot in 0u8..36 {
            if player.get_inventory_item(slot).is_none() {
                player.set_inventory_item(slot, Some(stack)).await;
                placed = true;
                break;
            }
        }
        tracing::info!("SELFTEST INFO styled_item: placed={placed}");
        Ok(1)
    }
}

/// `/jar selftest voice`: prints the voice routing state (`SELFTEST VOICE ...` lines).
pub struct VoiceHandler;

impl CommandHandler for VoiceHandler {
    async fn handle(
        &self,
        sender: CommandSender,
        server: Server,
        _args: ConsumedArgs,
    ) -> Result<i32, CommandError> {
        if !permissions::sender_has(&sender, perm::ADMIN).await {
            text::send_sender(&sender, msg::NO_PERMISSION);
            return Ok(1);
        }
        crate::voice::report(&server).await;
        Ok(1)
    }
}

/// `/jar selftest dh`: prints the Distant Horizons policy state (`SELFTEST DH ...` lines).
pub struct DhHandler;

impl CommandHandler for DhHandler {
    async fn handle(
        &self,
        sender: CommandSender,
        _server: Server,
        _args: ConsumedArgs,
    ) -> Result<i32, CommandError> {
        if !permissions::sender_has(&sender, perm::ADMIN).await {
            text::send_sender(&sender, msg::NO_PERMISSION);
            return Ok(1);
        }
        crate::dh::report().await;
        Ok(1)
    }
}

/// `/jar selftest ptime` (sets the sender's own time to the absolute day time 18000, as another
/// plugin might) and `/jar selftest ptime_log` (logs the sender's own time): plan 17 proves that
/// a jar puts back what the player had before entry.
pub struct PlayerTimeHandler {
    /// Set the time (`ptime`) instead of logging it (`ptime_log`).
    pub set: bool,
}

/// What `/jar selftest park*` does (plan 17, teleport allowed worlds): moves the sender to a
/// world like a parking plugin does, with the host's plain teleport (not plugin-authorized, so
/// the isolation guard judges it), and two ticks later back where it stood (`Back`), to the
/// overworld spawn (`Elsewhere`) or not at all (`Never`). `Unlisted` goes to the nether, which the
/// scenario does not list.
#[derive(Copy, Clone, Debug)]
pub enum ParkMode {
    /// There and back.
    Back,
    /// There, then into the overworld.
    Elsewhere,
    /// There, no way back.
    Never,
    /// To a world that is not listed.
    Unlisted,
}

/// `/jar selftest park`, `park_elsewhere`, `park_never`, `park_unlisted`.
pub struct ParkHandler {
    /// What to do.
    pub mode: ParkMode,
}

/// Where a parked player is put: high up, the scenario gives slow falling.
const PARK_POS: [f64; 3] = [0.5, 120.0, 0.5];

impl CommandHandler for ParkHandler {
    async fn handle(
        &self,
        sender: CommandSender,
        server: Server,
        _args: ConsumedArgs,
    ) -> Result<i32, CommandError> {
        if !permissions::sender_has(&sender, perm::ADMIN).await {
            text::send_sender(&sender, msg::NO_PERMISSION);
            return Ok(1);
        }
        let Some(player) = sender.as_player() else {
            text::send_sender(&sender, msg::PLAYERS_ONLY);
            return Ok(1);
        };
        let target = match self.mode {
            ParkMode::Unlisted => "world|minecraft:the_nether".to_owned(),
            _ => match state::config().isolation.teleport_allowed_worlds.first() {
                Some(w) => w.clone(),
                None => {
                    tracing::info!("SELFTEST FAIL park: no teleport allowed world is configured");
                    return Ok(1);
                }
            },
        };
        let Some(world) = crate::worlds::by_key(&server, &target) else {
            tracing::info!("SELFTEST FAIL park: world '{target}' does not exist");
            return Ok(1);
        };
        let from = crate::worlds::key_of(&player.get_world());
        let p = player.get_position();
        let (yaw, pitch) = (player.get_yaw(), player.get_pitch());
        let pid = state::player_id_from_uuid(player.get_id());
        tracing::info!("SELFTEST INFO park: {:?} from '{from}' at {:.2} {:.2} {:.2} to '{target}'", self.mode, p.0, p.1, p.2);
        player.teleport((PARK_POS[0], PARK_POS[1], PARK_POS[2]), Some(yaw), Some(pitch), world).await;
        let back = match self.mode {
            ParkMode::Back => Some((from, [p.0, p.1, p.2])),
            ParkMode::Elsewhere => Some(("world|minecraft:overworld".to_owned(), [0.5, 100.0, 0.5])),
            ParkMode::Never | ParkMode::Unlisted => None,
        };
        if let Some((world, pos)) = back {
            crate::tick::run_later(
                2,
                crate::tick::Job::SelftestParkBack {
                    player: pid,
                    world,
                    pos: pos.map(f64::to_bits),
                    rot: [yaw.to_bits(), pitch.to_bits()],
                },
            );
        }
        Ok(1)
    }
}

/// The second half of a parking round trip (see [`ParkHandler`]).
pub async fn park_back(server: &Server, pid: wiaj_core::ids::PlayerId, world: &str, pos: [f64; 3], yaw: f32, pitch: f32) {
    let Some(player) = server.get_player_by_uuid(state::uuid_from_player_id(pid)) else {
        return;
    };
    let Some(w) = crate::worlds::by_key(server, world) else {
        return;
    };
    tracing::info!("SELFTEST INFO park: back to '{world}' at {:.2} {:.2} {:.2}", pos[0], pos[1], pos[2]);
    player.teleport((pos[0], pos[1], pos[2]), Some(yaw), Some(pitch), w).await;
}

/// The time `ptime` sets.
pub const PTIME_TICKS: u64 = 18_000;

impl CommandHandler for PlayerTimeHandler {
    async fn handle(
        &self,
        sender: CommandSender,
        _server: Server,
        _args: ConsumedArgs,
    ) -> Result<i32, CommandError> {
        if !permissions::sender_has(&sender, perm::ADMIN).await {
            text::send_sender(&sender, msg::NO_PERMISSION);
            return Ok(1);
        }
        let Some(player) = sender.as_player() else {
            text::send_sender(&sender, msg::PLAYERS_ONLY);
            return Ok(1);
        };
        if self.set {
            player.set_player_time(PTIME_TICKS, false);
        }
        tracing::info!(
            "SELFTEST INFO ptime: own time {:?} relative {}",
            player.get_player_time(),
            player.is_player_time_relative()
        );
        Ok(1)
    }
}
