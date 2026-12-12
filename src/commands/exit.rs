//! `/jar exit` subcommand (spec02 §4.2, Plan 03 D1).

use pumpkin_plugin_api::Server;
use pumpkin_plugin_api::command::{CommandError, CommandSender, ConsumedArgs};
use pumpkin_plugin_api::commands::CommandHandler;

use crate::interior::{self, ExitResult};
use crate::permissions::{self, perm};
use crate::text::{self, msg};
use crate::{spectator, state};

pub struct ExitHandler;

impl CommandHandler for ExitHandler {
    async fn handle(
        &self,
        sender: CommandSender,
        server: Server,
        _args: ConsumedArgs,
    ) -> Result<i32, CommandError> {
        let Some(player) = sender.as_player() else {
            text::send_sender(&sender, msg::PLAYERS_ONLY);
            return Ok(1);
        };
        if !permissions::has(&player, perm::EXIT).await {
            text::send_player(&player, msg::NO_PERMISSION);
            return Ok(1);
        }

        // §C.2 / JarCommand: a spectator return point is restored before anything else; the
        // result is not reported (Java returns `true` either way).
        let pid = state::player_id_from_uuid(player.get_id());
        if spectator::has_recovery(pid) {
            spectator::restore_player(&server, pid).await;
            return Ok(1);
        }
        // A carried jar has no door to leave through: an exit attempt watches the outside through
        // the carrier instead, exactly as a right-click on the exit wall does (spec03 §A.7 step
        // 8.3). Java's command only answered "clogged" here; the owner asked for every exit
        // attempt from a carried jar to behave the same way. Without an online carrier the
        // clogged answer stays.
        if let Some(inside) = interior::sync_player_now(&server, &player)
            && !inside.placed()
        {
            match crate::hooks::spectator::try_start(&server, &player, &inside).await {
                spectator::SpectatorStart::Started => return Ok(1),
                spectator::SpectatorStart::Unavailable => {
                    text::send_player(&player, msg::SPECTATOR_NOT_AVAILABLE);
                    return Ok(1);
                }
                spectator::SpectatorStart::NoCarrier => {}
            }
        }
        match interior::exit(&server, &player).await {
            ExitResult::NotInside => text::send_player(&player, msg::NOT_INSIDE_JAR),
            ExitResult::Clogged => text::send_player(&player, msg::DOOR_CLOGGED),
            ExitResult::NotReady => text::send_player(&player, msg::JAR_NOT_READY),
            ExitResult::Exited => {}
        }
        Ok(1)
    }
}
