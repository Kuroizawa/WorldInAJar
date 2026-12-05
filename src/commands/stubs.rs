//! Stub handlers for subcommands implemented in later plans (`/jar back`)
//! (Plan 02 I3, spec02 §4.2).

use pumpkin_plugin_api::Server;
use pumpkin_plugin_api::command::{CommandError, CommandSender, ConsumedArgs};
use pumpkin_plugin_api::commands::CommandHandler;

use crate::permissions::{self, perm};
use crate::text::{self, msg};

pub struct BackStubHandler;

impl CommandHandler for BackStubHandler {
    fn handle(
        &self,
        sender: CommandSender,
        _server: Server,
        _args: ConsumedArgs,
    ) -> Result<i32, CommandError> {
        let Some(player) = sender.as_player() else {
            text::send_sender(&sender, msg::PLAYERS_ONLY);
            return Ok(1);
        };
        if !permissions::has(&player, perm::BACK) {
            text::send_player(&player, msg::NO_PERMISSION);
            return Ok(1);
        }
        text::send_player(&player, msg::FEATURE_NOT_AVAILABLE);
        Ok(1)
    }
}
