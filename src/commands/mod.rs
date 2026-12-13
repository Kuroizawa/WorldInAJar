//! `/jar` command tree registration (Plan I1).

pub mod admin;
pub mod create;
pub mod exit;
pub mod give;
pub mod list;
pub mod reload;
pub mod selftest;

use pumpkin_plugin_api::command::{
    ArgumentType, Command, CommandError, CommandNode, CommandSender, ConsumedArgs, StringType,
};
use pumpkin_plugin_api::commands::CommandHandler;
use pumpkin_plugin_api::{Context, Server};

use crate::permissions::perm;
use crate::text::{self, msg};

// UPSTREAM K3 (kept, plan 16 phase 4): only safe ArgumentTypes (`uuid` and others still trap,
// host `commands/mod.rs:549`)
struct UsageHandler;

impl CommandHandler for UsageHandler {
    async fn handle(
        &self,
        sender: CommandSender,
        _server: Server,
        _args: ConsumedArgs,
    ) -> Result<i32, CommandError> {
        text::send_sender(&sender, msg::USAGE);
        Ok(1)
    }
}

// UPSTREAM K2: CommandNode::require traps: permission checks inside handlers (missing)
/// Registers `/jar` (aliases `worldinajar`, `wiaj`) and its full subcommand tree.
///
/// Permissions are checked inside every handler (not via `CommandNode::require*`, which traps).
pub async fn register_all(context: &Context) -> Result<(), String> {
    let root = Command::new(
        &[
            "jar".to_owned(),
            "worldinajar".to_owned(),
            "wiaj".to_owned(),
        ],
        "Manage World in a Jar",
    )
    .execute(UsageHandler)
    .then(CommandNode::literal("create").execute(create::CreateHandler))
    .then(
        CommandNode::literal("give")
            .execute(give::GiveUsageHandler)
            .then(
                CommandNode::argument("player", &ArgumentType::String(StringType::SingleWord))
                    .suggest(give::PlayerNameSuggester)
                    .execute(give::GiveHandler),
            ),
    )
    .then(CommandNode::literal("list").execute(list::ListHandler))
    .then(CommandNode::literal("reload").execute(reload::ReloadHandler))
    .then(CommandNode::literal("exit").execute(exit::ExitHandler))
    .then(CommandNode::literal("back").execute(crate::back::BackHandler))
    .then(
        CommandNode::literal("admin")
            .execute(admin::AdminUsageHandler)
            .then(CommandNode::literal("info").execute(admin::AdminInfoHandler))
            .then(
                CommandNode::literal("enter")
                    .execute(admin::AdminEnterUsageHandler)
                    .then(
                        CommandNode::argument("jar", &ArgumentType::String(StringType::Greedy))
                            .suggest(admin::JarTargetSuggester)
                            .execute(admin::AdminEnterHandler),
                    ),
            )
            .then(CommandNode::literal("exit").execute(admin::AdminExitHandler))
            .then(
                CommandNode::argument("unknown", &ArgumentType::String(StringType::Greedy))
                    .execute(admin::AdminUsageHandler),
            ),
    )
    .then(
        CommandNode::literal("selftest")
            .execute(selftest::SelftestHandler)
            .then(CommandNode::literal("phases").execute(selftest::PhasesHandler))
            .then(CommandNode::literal("voice").execute(selftest::VoiceHandler))
            .then(CommandNode::literal("dh").execute(selftest::DhHandler))
            .then(CommandNode::literal("mirror_demo").execute(selftest::MirrorDemoHandler))
            .then(CommandNode::literal("outside_drop").execute(selftest::OutsideDropHandler))
            .then(
                CommandNode::literal("shell")
                    .execute(selftest::LiveCheckHandler { content: false, light: false, states: false }),
            )
            .then(
                CommandNode::literal("content")
                    .execute(selftest::LiveCheckHandler { content: true, light: false, states: false }),
            )
            .then(
                CommandNode::literal("materialize_states")
                    .execute(selftest::LiveCheckHandler { content: true, light: false, states: true }),
            )
            .then(CommandNode::literal("content_roundtrip").execute(selftest::ContentRoundtripHandler))
            .then(
                CommandNode::literal("light_probe")
                    .execute(selftest::LiveCheckHandler { content: false, light: true, states: false }),
            )
            .then(CommandNode::literal("ptime").execute(selftest::PlayerTimeHandler { set: true }))
            .then(CommandNode::literal("ptime_log").execute(selftest::PlayerTimeHandler { set: false }))
            .then(CommandNode::literal("park").execute(selftest::ParkHandler { mode: selftest::ParkMode::Back }))
            .then(CommandNode::literal("park_elsewhere").execute(selftest::ParkHandler { mode: selftest::ParkMode::Elsewhere }))
            .then(CommandNode::literal("park_never").execute(selftest::ParkHandler { mode: selftest::ParkMode::Never }))
            .then(CommandNode::literal("park_unlisted").execute(selftest::ParkHandler { mode: selftest::ParkMode::Unlisted }))
            .then(CommandNode::literal("legacy").execute(selftest::LegacyHandler))
            .then(CommandNode::literal("styled_item").execute(selftest::StyledItemHandler))
            .then(CommandNode::literal("restore_giveup").execute(selftest::RestoreGiveUpHandler))
            .then(
                CommandNode::literal("marker").then(
                    CommandNode::argument("spec", &ArgumentType::String(StringType::Greedy))
                        .execute(selftest::MarkerHandler),
                ),
            ),
    )
    .then(
        CommandNode::argument("unknown", &ArgumentType::String(StringType::Greedy))
            .execute(UsageHandler),
    );

    context.register_command(root, perm::COMMAND.to_owned()).await;
    Ok(())
}
