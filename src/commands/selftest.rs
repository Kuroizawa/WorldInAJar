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
