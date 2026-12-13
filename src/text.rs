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

    // Plan 03 additions
    pub const JAR_WORLD_NOT_READY: &str = "§cThe jar world is not ready yet. Please wait.";
    pub const JAR_NO_LONGER_EXISTS: &str = "§cThe jar you were in no longer exists.";
    /// The restore of a persisted session gave up (port-only, plan 13 D5).
    pub const RESTORE_FAILED: &str = "§cYour jar could not be loaded. You were moved to a safe location.";
    pub const ADMIN_INFO_OCCUPANTS_PREFIX: &str = "§7Occupants: §e";

    // Plan 05 additions (spec03 §A.36 verbatim)
    pub const INVALID_ASSEMBLY: &str = "§cThis jar has invalid assembly data.";
    pub const JAR_STILL_BEING_CHANGED: &str = "§cThat jar is still being changed.";
    pub const NOT_ENOUGH_SPACE_PREFIX: &str = "§cThere is not enough empty space for this ";
    pub const NOT_ENOUGH_SPACE_SUFFIX: &str = " jar assembly.";
    pub const JAR_PLACED: &str = "§aJar placed. Right-click the side facing you to enter.";
    pub const BOUNDARY_CANNOT_BE_BROKEN: &str = "§cThe glass boundary of a jar cannot be broken.";
    pub const NO_ENTER_PERMISSION: &str = "§cYou do not have permission to enter jars.";
    pub const DOOR_CLOGGED_ENTER: &str = "§cThe jar door is clogged.";
    /// Plan 17: every place to stand in the jar is built over.
    pub const NO_ROOM_INSIDE: &str = "§cThere is no free place to stand in this jar.";
    pub const SPECTATOR_NOT_AVAILABLE: &str = "§cSpectator mode is not available right now.";
    pub const PORTAL_REMOVED: &str = "§aPortal side removed.";
    pub const ALREADY_HAS_PORTAL: &str = "§cThis jar already has a portal side. Remove it first.";
    pub const PORTAL_NEEDS_EXPOSED_FACE: &str =
        "§cA portal side can only be installed on an exposed face.";
    pub const PORTAL_INSTALLED: &str = "§aPortal side installed.";

    // Plan 06 additions (spec03 §A.36 verbatim)
    pub const TARGET_NOT_READY: &str = "§cThe target jar world is not ready yet. Please wait.";
    pub const SIDE_ALREADY_JOINED: &str = "§cThat side is already joined to this jar.";
    pub const REMOVE_PORTAL_BEFORE_ATTACH: &str =
        "§cRemove the portal side before attaching a jar there.";
    pub const CANNOT_ATTACH: &str = "§cThat jar cannot be attached.";
    pub const DIFFERENT_SCALES: &str =
        "§cJars created with different interior scales cannot be attached.";
    pub const HELD_NOT_READY: &str =
        "§cThe held jar world is not ready yet. Please wait before combining it.";
    pub const ONE_BEING_CHANGED: &str = "§cOne of those jars is already being changed.";
    pub const DOES_NOT_FIT: &str =
        "§cThe held jar does not fit on that side or exceeds the size limit.";
    pub const JAR_ATTACHED: &str =
        "§aJar attached. Its interior is being prepared in the background.";
    pub const JAR_ALREADY_BEING_CHANGED: &str = "§cThat jar is already being changed.";
    pub const JAR_PART_DETACHED: &str =
        "§aJar part detached. Its interior is being prepared in the background.";

    // Plan 07: isolation guard (spec03 §A.13, §A.19) and the one new message (plan 07 E).
    pub const TELEPORT_BETWEEN_JARS: &str = "§cYou cannot teleport from one jar into another.";
    pub const TELEPORT_OUT_OF_JAR: &str = "§cYou cannot teleport out of a jar.";
    pub const TELEPORT_INTO_JAR: &str = "§cYou cannot teleport into a jar from outside.";
    pub const TELEPORT_REDIRECTED: &str =
        "§eThat destination is inside a jar. You were brought to the jar itself.";
    pub const RESPAWN_POINT_SET: &str = "§aRespawn point set for this jar.";
    /// New in the port (plan 07 E): a player found in the interior world outside every jar.
    pub const OUTSIDE_ANY_JAR: &str = "§cYou were outside any jar and were returned to the world.";

    // Plan 11: spectating (spec03 §C.14 and §A.26 step 3).
    pub const SPECTATOR_RETURN_NOT_SAVED: &str = "§cYour spectator return point could not be saved.";
    pub const SPECTATOR_FOLLOW_STARTED: &str =
        "§aYou are now inside the player carrying this jar. Sneak to return.";
    pub const SPECTATOR_INSPECT_STARTED: &str =
        "§aYou are spectating the miniature world. Fly outside its boundary to return.";
    pub const SPECTATOR_JAR_GONE: &str =
        "§cThat jar no longer exists. You were moved to a safe location.";
    pub const SPECTATOR_RETURNED_INSIDE: &str = "§aYou returned inside the jar.";
    pub const SPECTATOR_RETURNED_TO_BODY: &str = "§aYou returned to your body.";
    pub const NO_SPECTATE_PERMISSION: &str = "§cYou do not have permission to spectate jars.";
    pub const SPECTATE_NOT_READY: &str = "§cThat miniature world is not ready to spectate.";

    // Plan 12: `/jar back` (spec02 §5.8 verbatim) and the strings the port adds (pagination, the
    // stale-item refusal).
    pub const BACK_TITLE: &str = "Retrieve Your Jars";
    pub const BACK_NONE: &str = "§cNo jars remember you as their last holder.";
    pub const BACK_JAR_GONE: &str = "§cThat jar no longer exists.";
    pub const BACK_NOT_HOLDER: &str = "§cThat jar no longer remembers you as its last holder.";
    pub const BACK_RETRIEVED_PREFIX: &str = "§aRetrieved ";
    pub const BACK_RETRIEVED_SUFFIX: &str = " into your inventory.";
    pub const BACK_RETRIEVED_UNNAMED: &str = "§aRetrieved a world jar into your inventory.";
    pub const BACK_LORE_FOOTPRINT_PREFIX: &str = "Footprint: ";
    pub const BACK_LORE_PLACED_PREFIX: &str = "Placed in ";
    pub const BACK_LORE_PLACED_INFIX: &str = " at ";
    pub const BACK_LORE_LOOSE: &str = "Loose as an item";
    pub const BACK_LORE_CLICK: &str = "Click to retrieve into your inventory";
    /// New in the port: the pagination row (Java has none).
    pub const BACK_PREV_PAGE: &str = "§aPrevious page";
    pub const BACK_NEXT_PAGE: &str = "§aNext page";
    pub const BACK_PAGE_PREFIX: &str = "§7Page ";
    pub const BACK_PAGE_INFIX: &str = " of ";
    /// New in the port: shown in the refreshed menu when the last remembered jar was just
    /// recalled (there is no way to close the menu from the plugin).
    /// New in the port (plan 12 D): a jar item made before the jar was recalled.
    pub const JAR_RECALLED_STALE: &str = "§cThis jar was recalled by its owner.";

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
        JAR_WORLD_NOT_READY,
        JAR_NO_LONGER_EXISTS,
        RESTORE_FAILED,
        ADMIN_INFO_OCCUPANTS_PREFIX,
        INVALID_ASSEMBLY,
        JAR_STILL_BEING_CHANGED,
        NOT_ENOUGH_SPACE_PREFIX,
        NOT_ENOUGH_SPACE_SUFFIX,
        JAR_PLACED,
        BOUNDARY_CANNOT_BE_BROKEN,
        NO_ENTER_PERMISSION,
        DOOR_CLOGGED_ENTER,
        NO_ROOM_INSIDE,
        SPECTATOR_NOT_AVAILABLE,
        PORTAL_REMOVED,
        ALREADY_HAS_PORTAL,
        PORTAL_NEEDS_EXPOSED_FACE,
        PORTAL_INSTALLED,
        TARGET_NOT_READY,
        SIDE_ALREADY_JOINED,
        REMOVE_PORTAL_BEFORE_ATTACH,
        CANNOT_ATTACH,
        DIFFERENT_SCALES,
        HELD_NOT_READY,
        ONE_BEING_CHANGED,
        DOES_NOT_FIT,
        JAR_ATTACHED,
        JAR_ALREADY_BEING_CHANGED,
        JAR_PART_DETACHED,
        TELEPORT_BETWEEN_JARS,
        TELEPORT_OUT_OF_JAR,
        TELEPORT_INTO_JAR,
        TELEPORT_REDIRECTED,
        RESPAWN_POINT_SET,
        OUTSIDE_ANY_JAR,
        SPECTATOR_RETURN_NOT_SAVED,
        SPECTATOR_FOLLOW_STARTED,
        SPECTATOR_INSPECT_STARTED,
        SPECTATOR_JAR_GONE,
        SPECTATOR_RETURNED_INSIDE,
        SPECTATOR_RETURNED_TO_BODY,
        NO_SPECTATE_PERMISSION,
        SPECTATE_NOT_READY,
        BACK_TITLE,
        BACK_NONE,
        BACK_JAR_GONE,
        BACK_NOT_HOLDER,
        BACK_RETRIEVED_PREFIX,
        BACK_RETRIEVED_SUFFIX,
        BACK_RETRIEVED_UNNAMED,
        BACK_LORE_FOOTPRINT_PREFIX,
        BACK_LORE_PLACED_PREFIX,
        BACK_LORE_PLACED_INFIX,
        BACK_LORE_LOOSE,
        BACK_LORE_CLICK,
        BACK_PREV_PAGE,
        BACK_NEXT_PAGE,
        BACK_PAGE_PREFIX,
        BACK_PAGE_INFIX,
        JAR_RECALLED_STALE,
    ];

    /// Formats `§cThere is not enough empty space for this <W>x<H>x<D> jar assembly.`.
    #[must_use]
    pub fn not_enough_space(w: i32, h: i32, d: i32) -> String {
        format!("{NOT_ENOUGH_SPACE_PREFIX}{w}x{h}x{d}{NOT_ENOUGH_SPACE_SUFFIX}")
    }

    /// Formats `§aGave a World Jar to <name>.`.
    #[must_use]
    pub fn gave_jar(name: &str) -> String {
        format!("{GAVE_JAR_PREFIX}{name}{GAVE_JAR_SUFFIX}")
    }

    /// Formats `§aEntered jar <description>.`.
    #[must_use]
    pub fn entered_jar(description: &str) -> String {
        format!("{ENTERED_JAR_PREFIX}{description}{ENTERED_JAR_SUFFIX}")
    }

    /// Formats `§6Jar (unnamed)` or `§6Jar "<name>"`.
    #[must_use]
    pub fn admin_info_header(name: Option<&str>) -> String {
        match name {
            Some(n) => format!("{JAR_NAMED_PREFIX}{n}{JAR_NAMED_SUFFIX}"),
            None => JAR_UNNAMED.to_owned(),
        }
    }

    /// Formats `§7Id: §e<id>`.
    #[must_use]
    pub fn admin_info_id(id: &str) -> String {
        format!("{ADMIN_INFO_ID_PREFIX}{id}")
    }

    /// Formats `§7Owner: §e<owner>`.
    #[must_use]
    pub fn admin_info_owner(owner: &str) -> String {
        format!("{ADMIN_INFO_OWNER_PREFIX}{owner}")
    }

    /// Formats `§7Last holder: §e<holder>`.
    #[must_use]
    pub fn admin_info_last_holder(holder: &str) -> String {
        format!("{ADMIN_INFO_LAST_HOLDER_PREFIX}{holder}")
    }

    /// Formats `§7State: §eplaced at <world> <x>,<y>,<z>` or `§7State: §ecarried as an item`.
    #[must_use]
    pub fn admin_info_state(placed: bool, world: &str, x: i32, y: i32, z: i32) -> String {
        if placed {
            format!("{ADMIN_INFO_STATE_PLACED_PREFIX}{world} {x},{y},{z}")
        } else {
            ADMIN_INFO_STATE_CARRIED.to_owned()
        }
    }

    /// Formats `§7Size: §e<w>x<h>x<d> §7scale: §e<scale> §7cell: §e<cell>`.
    #[must_use]
    pub fn admin_info_size(w: i32, h: i32, d: i32, scale: i32, cell: i32) -> String {
        format!(
            "{ADMIN_INFO_SIZE_PREFIX}{w}x{h}x{d}{ADMIN_INFO_SCALE_INFIX}{scale}{ADMIN_INFO_CELL_INFIX}{cell}"
        )
    }

    /// Formats `§aRetrieved <name> into your inventory.` (`§aRetrieved a world jar into your
    /// inventory.` for an unnamed jar), spec02 §5.7.
    #[must_use]
    pub fn back_retrieved(name: Option<&str>) -> String {
        match name {
            Some(n) => format!("{BACK_RETRIEVED_PREFIX}{n}{BACK_RETRIEVED_SUFFIX}"),
            None => BACK_RETRIEVED_UNNAMED.to_owned(),
        }
    }

    /// Formats the menu lore line `Footprint: <w>x<h>x<d>`.
    #[must_use]
    pub fn back_footprint(w: i32, h: i32, d: i32) -> String {
        format!("{BACK_LORE_FOOTPRINT_PREFIX}{w}x{h}x{d}")
    }

    /// Formats the menu lore line `Placed in <world> at <x>, <y>, <z>`.
    #[must_use]
    pub fn back_placed(world: &str, x: i32, y: i32, z: i32) -> String {
        format!("{BACK_LORE_PLACED_PREFIX}{world}{BACK_LORE_PLACED_INFIX}{x}, {y}, {z}")
    }

    /// Formats the page indicator `§7Page <n> of <total>` (1-based).
    #[must_use]
    pub fn back_page(page: usize, pages: usize) -> String {
        format!("{BACK_PAGE_PREFIX}{}{BACK_PAGE_INFIX}{pages}", page.saturating_add(1))
    }

    /// Formats `§7Occupants: §e<names or none>`.
    #[must_use]
    pub fn admin_info_occupants(names: &[String]) -> String {
        if names.is_empty() {
            format!("{ADMIN_INFO_OCCUPANTS_PREFIX}none")
        } else {
            format!("{ADMIN_INFO_OCCUPANTS_PREFIX}{}", names.join(", "))
        }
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
