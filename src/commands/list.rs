//! `/jar list` subcommand (spec02 §4.2, Plan I2).

use pumpkin_plugin_api::Server;
use pumpkin_plugin_api::command::{CommandError, CommandSender, ConsumedArgs};
use pumpkin_plugin_api::commands::CommandHandler;
use wiaj_core::list_format::{format_list_entry, format_list_header};

use crate::permissions::{self, perm};
use crate::state;
use crate::text::{self, msg};

pub struct ListHandler;

impl CommandHandler for ListHandler {
    async fn handle(
        &self,
        sender: CommandSender,
        _server: Server,
        _args: ConsumedArgs,
    ) -> Result<i32, CommandError> {
        if !permissions::sender_has(&sender, perm::LIST).await {
            text::send_sender(&sender, msg::NO_PERMISSION);
            return Ok(1);
        }

        // Format all lines while holding the repo lock, then release it before host calls.
        let (header, lines) = state::with_repo(|repo| {
            let header = format_list_header(repo.len());
            let lines: Vec<String> = repo.all().map(format_list_entry).collect();
            (header, lines)
        })
        .unwrap_or_else(|| (format_list_header(0), Vec::new()));

        text::send_sender(&sender, &header);
        for line in lines {
            text::send_sender(&sender, &line);
        }
        Ok(1)
    }
}
