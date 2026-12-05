//! `/jar give <player>` subcommand and online-player suggestion handler (spec02 §4.2, Plan I2).

use pumpkin_plugin_api::Server;
use pumpkin_plugin_api::command::{
    Arg, CommandError, CommandSender, ConsumedArgs,
};
use pumpkin_plugin_api::commands::CommandHandler;

use crate::items;
use crate::permissions::{self, perm};
use crate::text::{self, msg};

pub struct GiveUsageHandler;

impl CommandHandler for GiveUsageHandler {
    fn handle(
        &self,
        sender: CommandSender,
        server: Server,
        _args: ConsumedArgs,
    ) -> Result<i32, CommandError> {
        if !permissions::sender_has(&sender, &server, perm::GIVE) {
            text::send_sender(&sender, msg::NO_PERMISSION);
            return Ok(1);
        }
        text::send_sender(&sender, msg::USAGE_GIVE);
        Ok(1)
    }
}

pub struct GiveHandler;

impl CommandHandler for GiveHandler {
    fn handle(
        &self,
        sender: CommandSender,
        server: Server,
        args: ConsumedArgs,
    ) -> Result<i32, CommandError> {
        if !permissions::sender_has(&sender, &server, perm::GIVE) {
            text::send_sender(&sender, msg::NO_PERMISSION);
            return Ok(1);
        }
        let target_name = match args.get_value("player") {
            Arg::Simple(name) if !name.is_empty() => name,
            _ => {
                text::send_sender(&sender, msg::USAGE_GIVE);
                return Ok(1);
            }
        };
        let Some(target) = server.get_player_by_name(&target_name) else {
            text::send_sender(&sender, msg::PLAYER_NOT_ONLINE);
            return Ok(1);
        };
        if !items::give(&target, items::make_blank_jar) {
            text::send_sender(&sender, msg::INVENTORY_FULL);
            return Ok(1);
        }
        let given_name = target.get_name();
        text::send_sender(&sender, &msg::gave_jar(&given_name));
        Ok(1)
    }
}
