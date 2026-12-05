//! `/jar selftest` subcommand (Plan I4).

use pumpkin_plugin_api::Server;
use pumpkin_plugin_api::command::{CommandError, CommandSender, ConsumedArgs};
use pumpkin_plugin_api::commands::CommandHandler;

use crate::permissions::{self, perm};
use crate::selftest;
use crate::text::{self, msg};

pub struct SelftestHandler;

impl CommandHandler for SelftestHandler {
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

        text::send_sender(&sender, msg::SELFTEST_STARTED);
        selftest::run(&server);
        Ok(1)
    }
}

/// `/jar selftest phases`: prints and resets the per-phase tick timing window
/// (`SELFTEST INFO phase_times: ...`), without running the checks.
pub struct PhasesHandler;

impl CommandHandler for PhasesHandler {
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
        crate::tick::log_phase_times();
        Ok(1)
    }
}

/// `/jar selftest mirror_demo`: a miniature cow for the bot scenario `mirrors_mobs`.
pub struct MirrorDemoHandler;

impl CommandHandler for MirrorDemoHandler {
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
        match crate::preview::mirrors::start_demo(&server) {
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
        let n = crate::preview::outside::drop_all_for_test();
        tracing::info!("SELFTEST INFO outside_drop: dropped the cache of {n} placed jar(s)");
        Ok(1)
    }
}

/// `/jar selftest shell|content`: live-world checks of the cell the admin stands in (bot scenarios).
pub struct LiveCheckHandler {
    pub content: bool,
}

impl CommandHandler for LiveCheckHandler {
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
        if self.content {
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
    fn handle(
        &self,
        sender: CommandSender,
        server: Server,
        args: ConsumedArgs,
    ) -> Result<i32, CommandError> {
        if !permissions::sender_has(&sender, &server, perm::ADMIN) {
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
        let n = crate::interior::materialize::debug_make_legacy();
        tracing::info!("SELFTEST INFO legacy: {n} materialization map(s) forgotten; every existing cell is legacy now");
        Ok(1)
    }
}
