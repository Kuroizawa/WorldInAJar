//! `/jar create` subcommand (spec02 §4.2, Plan I2).

use pumpkin_plugin_api::Server;
use pumpkin_plugin_api::command::{CommandError, CommandSender, ConsumedArgs};
use pumpkin_plugin_api::commands::CommandHandler;

use crate::items;
use crate::permissions::{self, perm};
use crate::text::{self, msg};

pub struct CreateHandler;

impl CommandHandler for CreateHandler {
    async fn handle(
        &self,
        sender: CommandSender,
        _server: Server,
        _args: ConsumedArgs,
    ) -> Result<i32, CommandError> {
        // Spec02 §4.2: player-only check precedes permission check on /jar create.
        let Some(player) = sender.as_player() else {
            text::send_sender(&sender, msg::PLAYERS_ONLY);
            return Ok(1);
        };
        if !permissions::has(&player, perm::CREATE).await {
            text::send_player(&player, msg::NO_PERMISSION);
            return Ok(1);
        }
        if !items::give(&player, items::make_blank_jar).await {
            text::send_player(&player, msg::INVENTORY_FULL);
            return Ok(1);
        }
        text::send_player(&player, msg::CREATED_BLANK_JAR);
        Ok(1)
    }
}
