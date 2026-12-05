//! Legacy `§`-coded text conversion and the central verbatim user-message catalogue.

use pumpkin_plugin_api::command::CommandSender;
use pumpkin_plugin_api::common::NamedColor;
use pumpkin_plugin_api::player::Player;
use pumpkin_plugin_api::text::TextComponent;
use wiaj_core::legacy::{LegacyRun, legacy_runs};

/// Verbatim user-facing messages (spec02 §4.5 and Plan 02).
///
/// No user-visible string literal may appear outside this module.
pub mod msg {
    pub const PLAYERS_ONLY: &str = "§cPlayers only.";
    pub const NO_PERMISSION: &str = "§cYou do not have permission.";
    pub const CREATED_BLANK_JAR: &str = "§aCreated a blank World Jar.";
    pub const USAGE_GIVE: &str = "§cUsage: /jar give <player>";
    pub const PLAYER_NOT_ONLINE: &str = "§cPlayer is not online.";
    pub const GAVE_JAR_PREFIX: &str = "§aGave a World Jar to ";
    pub const GAVE_JAR_SUFFIX: &str = ".";
    pub const RELOADED: &str = "§aWorldInAJar configuration and records reloaded.";
    pub const NOT_INSIDE_JAR: &str = "§cYou are not inside a jar.";
    pub const DOOR_CLOGGED: &str = "§cThe jar door is clogged. You cannot leave.";
    pub const USAGE: &str = "§6/jar create, /jar give <player>, /jar list, /jar reload, /jar exit, /jar back, /jar admin <info|enter|exit>";
    pub const JAR_UNNAMED: &str = "§6Jar (unnamed)";
    pub const JAR_NAMED_PREFIX: &str = "§6Jar \"";
    pub const JAR_NAMED_SUFFIX: &str = "\"";
    pub const ADMIN_INFO_ID_PREFIX: &str = "§7Id: §e";
    pub const ADMIN_INFO_OWNER_PREFIX: &str = "§7Owner: §e";
    pub const ADMIN_INFO_LAST_HOLDER_PREFIX: &str = "§7Last holder: §e";
    pub const ADMIN_INFO_STATE_PLACED_PREFIX: &str = "§7State: §eplaced at ";
    pub const ADMIN_INFO_STATE_CARRIED: &str = "§7State: §ecarried as an item";
    pub const ADMIN_INFO_SIZE_PREFIX: &str = "§7Size: §e";
    pub const ADMIN_INFO_SCALE_INFIX: &str = " §7scale: §e";
    pub const ADMIN_INFO_CELL_INFIX: &str = " §7cell: §e";
    pub const ADMIN_INFO_RESPAWN_NOT_SET: &str = "§7Respawn point: §enot set";
    pub const ADMIN_INFO_RESPAWN_SET: &str = "§7Respawn point: §eset";
    pub const USAGE_ADMIN_ENTER: &str = "§cUsage: /jar admin enter <jar id or name>";
    pub const NO_JAR_MATCHES: &str = "§cNo jar matches that id or name.";
    pub const JAR_NOT_READY: &str = "§cThat jar world is not ready yet. Please wait.";
    pub const ENTERED_JAR_PREFIX: &str = "§aEntered jar ";
    pub const ENTERED_JAR_SUFFIX: &str = ".";
    pub const COULD_NOT_TELEPORT_OUT: &str = "§cCould not teleport you out of the jar.";
    pub const FORCED_OUT: &str = "§aYou were forced out of the jar.";
    pub const ADMIN_USAGE: &str =
        "§6/jar admin info, /jar admin enter <jar id or name>, /jar admin exit";

    // Plan 02 additions
    pub const INVENTORY_FULL: &str = "§cYour inventory is full.";
    pub const STORAGE_UNAVAILABLE: &str =
        "§cJar storage is unavailable. Ask an administrator to check the server log.";
    pub const FEATURE_NOT_AVAILABLE: &str = "§cThis feature is not available in this build yet.";
    pub const SELFTEST_STARTED: &str = "§aRunning WorldInAJar selftest; see server log.";

    /// Every constant message in this module, verified by `/jar selftest`.
    pub const ALL_CONSTANTS: &[&str] = &[
        PLAYERS_ONLY,
        NO_PERMISSION,
        CREATED_BLANK_JAR,
        USAGE_GIVE,
        PLAYER_NOT_ONLINE,
        GAVE_JAR_PREFIX,
        GAVE_JAR_SUFFIX,
        RELOADED,
        NOT_INSIDE_JAR,
        DOOR_CLOGGED,
        USAGE,
        JAR_UNNAMED,
        JAR_NAMED_PREFIX,
        JAR_NAMED_SUFFIX,
        ADMIN_INFO_ID_PREFIX,
        ADMIN_INFO_OWNER_PREFIX,
        ADMIN_INFO_LAST_HOLDER_PREFIX,
        ADMIN_INFO_STATE_PLACED_PREFIX,
        ADMIN_INFO_STATE_CARRIED,
        ADMIN_INFO_SIZE_PREFIX,
        ADMIN_INFO_SCALE_INFIX,
        ADMIN_INFO_CELL_INFIX,
        ADMIN_INFO_RESPAWN_NOT_SET,
        ADMIN_INFO_RESPAWN_SET,
        USAGE_ADMIN_ENTER,
        NO_JAR_MATCHES,
        JAR_NOT_READY,
        ENTERED_JAR_PREFIX,
        ENTERED_JAR_SUFFIX,
        COULD_NOT_TELEPORT_OUT,
        FORCED_OUT,
        ADMIN_USAGE,
        INVENTORY_FULL,
        STORAGE_UNAVAILABLE,
        FEATURE_NOT_AVAILABLE,
        SELFTEST_STARTED,
    ];

    /// Formats `§aGave a World Jar to <name>.`.
    #[must_use]
    pub fn gave_jar(name: &str) -> String {
        format!("{GAVE_JAR_PREFIX}{name}{GAVE_JAR_SUFFIX}")
    }
}

fn color_from_code(code: char) -> Option<NamedColor> {
    match code {
        '0' => Some(NamedColor::Black),
        '1' => Some(NamedColor::DarkBlue),
        '2' => Some(NamedColor::DarkGreen),
        '3' => Some(NamedColor::DarkAqua),
        '4' => Some(NamedColor::DarkRed),
        '5' => Some(NamedColor::DarkPurple),
        '6' => Some(NamedColor::Gold),
        '7' => Some(NamedColor::Gray),
        '8' => Some(NamedColor::DarkGray),
        '9' => Some(NamedColor::Blue),
        'a' => Some(NamedColor::Green),
        'b' => Some(NamedColor::Aqua),
        'c' => Some(NamedColor::Red),
        'd' => Some(NamedColor::LightPurple),
        'e' => Some(NamedColor::Yellow),
        'f' => Some(NamedColor::White),
        _ => None,
    }
}

fn build_run(run: &LegacyRun) -> TextComponent {
    let mut component = TextComponent::text(&run.text);
    if let Some(color) = run.color.and_then(color_from_code) {
        component = component.color_named(color);
    }
    if run.bold {
        component = component.bold(true);
    }
    if run.italic {
        component = component.italic(true);
    }
    if run.underlined {
        component = component.underlined(true);
    }
    if run.strikethrough {
        component = component.strikethrough(true);
    }
    if run.obfuscated {
        component = component.obfuscated(true);
    }
    component
}

/// Converts a legacy `§`-coded string into a structured [`TextComponent`] tree.
///
/// Uses [`wiaj_core::legacy::legacy_runs`] to split style runs so clients receive genuine JSON
/// text components rather than literal `§` characters.
#[must_use]
pub fn legacy(input: &str) -> TextComponent {
    let runs = legacy_runs(input);
    let mut iter = runs.into_iter();
    let Some(first) = iter.next() else {
        return TextComponent::text("");
    };
    let Some(second) = iter.next() else {
        return build_run(&first);
    };
    // Wrap multi-run strings in an unstyled root so later runs do not inherit earlier styles.
    let mut root = TextComponent::text("")
        .add_child(build_run(&first))
        .add_child(build_run(&second));
    for run in iter {
        root = root.add_child(build_run(&run));
    }
    root
}

/// Sends a legacy-formatted message to a [`Player`] in chat (non-overlay).
pub fn send_player(player: &Player, text: &str) {
    player.send_system_message(legacy(text), false);
}

/// Sends a legacy-formatted message to a [`CommandSender`] (player, console, etc.).
pub fn send_sender(sender: &CommandSender, text: &str) {
    sender.send_message(legacy(text));
}
