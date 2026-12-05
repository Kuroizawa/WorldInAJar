//! Stub handlers for subcommands implemented in later plans (`/jar exit`, `/jar back`, `/jar admin *`)
//! (Plan I3, spec02 §4.2–4.4).

use pumpkin_plugin_api::Server;
use pumpkin_plugin_api::command::{
    CommandError, CommandSender, CommandSuggestion, CommandSuggestions, ConsumedArgs,
    SuggestionRequest,
};
use pumpkin_plugin_api::commands::{CommandHandler, CommandSuggestionHandler};

use crate::permissions::{self, perm};
use crate::state;
use crate::text::{self, msg};

pub struct ExitStubHandler;

impl CommandHandler for ExitStubHandler {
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
        if !permissions::has(&player, perm::EXIT) {
            text::send_player(&player, msg::NO_PERMISSION);
            return Ok(1);
        }
        text::send_player(&player, msg::FEATURE_NOT_AVAILABLE);
        Ok(1)
    }
}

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

pub struct AdminUsageHandler;

impl CommandHandler for AdminUsageHandler {
    fn handle(
        &self,
        sender: CommandSender,
        server: Server,
        _args: ConsumedArgs,
    ) -> Result<i32, CommandError> {
        if !permissions::sender_has(&sender, &server, perm::ADMIN) {
            text::send_sender(&sender, msg::NO_PERMISSION);
            return Ok(1);
        }
        text::send_sender(&sender, msg::ADMIN_USAGE);
        Ok(1)
    }
}

pub struct AdminInfoStubHandler;

impl CommandHandler for AdminInfoStubHandler {
    fn handle(
        &self,
        sender: CommandSender,
        server: Server,
        _args: ConsumedArgs,
    ) -> Result<i32, CommandError> {
        if !permissions::sender_has(&sender, &server, perm::ADMIN) {
            text::send_sender(&sender, msg::NO_PERMISSION);
            return Ok(1);
        }
        let Some(player) = sender.as_player() else {
            text::send_sender(&sender, msg::PLAYERS_ONLY);
            return Ok(1);
        };
        text::send_player(&player, msg::FEATURE_NOT_AVAILABLE);
        Ok(1)
    }
}

pub struct AdminEnterUsageHandler;

impl CommandHandler for AdminEnterUsageHandler {
    fn handle(
        &self,
        sender: CommandSender,
        server: Server,
        _args: ConsumedArgs,
    ) -> Result<i32, CommandError> {
        if !permissions::sender_has(&sender, &server, perm::ADMIN) {
            text::send_sender(&sender, msg::NO_PERMISSION);
            return Ok(1);
        }
        if sender.as_player().is_none() {
            text::send_sender(&sender, msg::PLAYERS_ONLY);
            return Ok(1);
        }
        text::send_sender(&sender, msg::USAGE_ADMIN_ENTER);
        Ok(1)
    }
}

pub struct AdminEnterStubHandler;

impl CommandHandler for AdminEnterStubHandler {
    fn handle(
        &self,
        sender: CommandSender,
        server: Server,
        _args: ConsumedArgs,
    ) -> Result<i32, CommandError> {
        if !permissions::sender_has(&sender, &server, perm::ADMIN) {
            text::send_sender(&sender, msg::NO_PERMISSION);
            return Ok(1);
        }
        let Some(player) = sender.as_player() else {
            text::send_sender(&sender, msg::PLAYERS_ONLY);
            return Ok(1);
        };
        text::send_player(&player, msg::FEATURE_NOT_AVAILABLE);
        Ok(1)
    }
}

pub struct AdminExitStubHandler;

impl CommandHandler for AdminExitStubHandler {
    fn handle(
        &self,
        sender: CommandSender,
        server: Server,
        _args: ConsumedArgs,
    ) -> Result<i32, CommandError> {
        if !permissions::sender_has(&sender, &server, perm::ADMIN) {
            text::send_sender(&sender, msg::NO_PERMISSION);
            return Ok(1);
        }
        let Some(player) = sender.as_player() else {
            text::send_sender(&sender, msg::PLAYERS_ONLY);
            return Ok(1);
        };
        text::send_player(&player, msg::FEATURE_NOT_AVAILABLE);
        Ok(1)
    }
}

pub struct JarTargetSuggester;

impl CommandSuggestionHandler for JarTargetSuggester {
    fn suggest(
        &self,
        sender: CommandSender,
        server: Server,
        request: SuggestionRequest,
    ) -> CommandSuggestions {
        if !permissions::sender_has(&sender, &server, perm::ADMIN) {
            return CommandSuggestions {
                start: request.start,
                length: request.remaining.len() as u32,
                values: Vec::new(),
            };
        }

        let prefix = request.remaining.to_ascii_lowercase();
        let candidates = state::with_repo(|repo| {
            let mut out: Vec<String> = repo.names().into_iter().map(str::to_owned).collect();
            out.extend(repo.all().map(|record| record.id().to_string()));
            out
        })
        .unwrap_or_default();

        let values = candidates
            .into_iter()
            .filter(|candidate| candidate.to_ascii_lowercase().starts_with(&prefix))
            .map(|value| CommandSuggestion {
                value,
                tooltip: None,
            })
            .collect();

        CommandSuggestions {
            start: request.start,
            length: request.remaining.len() as u32,
            values,
        }
    }
}
