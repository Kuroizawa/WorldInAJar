//! `/jar reload` subcommand (spec02 §4.2, Plan I2).

use pumpkin_plugin_api::Server;
use pumpkin_plugin_api::command::{CommandError, CommandSender, ConsumedArgs};
use pumpkin_plugin_api::commands::CommandHandler;

use crate::interior;
use crate::permissions::{self, perm};
use crate::storage;
use crate::text::{self, msg};

/// Extension hook called at the end of `/jar reload` (Plan 03 D3, Plan 09: previews restart).
pub async fn reload_hooks(server: &Server) {
    interior::apply_reload(server).await;
    crate::preview::on_reload();
    crate::voice::mark_dirty();
}

pub struct ReloadHandler;

impl CommandHandler for ReloadHandler {
    async fn handle(
        &self,
        sender: CommandSender,
        server: Server,
        _args: ConsumedArgs,
    ) -> Result<i32, CommandError> {
        if !permissions::sender_has(&sender, perm::RELOAD).await {
            text::send_sender(&sender, msg::NO_PERMISSION);
            return Ok(1);
        }

        // Flush unsaved mutations before reloading jars.json from disk.
        storage::force_save();
        storage::load_config();
        storage::load_repo();
        reload_hooks(&server).await;

        text::send_sender(&sender, msg::RELOADED);
        Ok(1)
    }
}
