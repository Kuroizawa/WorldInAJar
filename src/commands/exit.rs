//! `/jar exit` subcommand (spec02 §4.2, Plan 03 D1).

use pumpkin_plugin_api::Server;
use pumpkin_plugin_api::command::{CommandError, CommandSender, ConsumedArgs};
use pumpkin_plugin_api::commands::CommandHandler;

use crate::interior::{self, ExitResult};
use crate::permissions::{self, perm};
use crate::text::{self, msg};

pub struct ExitHandler;

impl CommandHandler for ExitHandler {
    fn handle(
        &self,
        sender: CommandSender,
        server: Server,
        _args: ConsumedArgs,
    ) -> Result<i32, CommandError> {
        let Some(player) = sender.as_player() else {
            text::send_sender(&sender, msg::PLAYERS_ONLY);
            return Ok(1);
        };
        if !permissions::has(&player, perm::EXIT) {
            text::send_player(&player, msg::NO_PERMISSION);
            return Ok(1);
        }

        // Spectator recovery restore will be hooked in before normal exit in a later plan.
        match interior::exit(&server, &player) {
            ExitResult::NotInside => text::send_player(&player, msg::NOT_INSIDE_JAR),
            ExitResult::Clogged => text::send_player(&player, msg::DOOR_CLOGGED),
            ExitResult::NotReady => text::send_player(&player, msg::JAR_NOT_READY),
            ExitResult::Exited => {}
        }
        Ok(1)
    }
}
