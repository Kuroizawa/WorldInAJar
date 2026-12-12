//! Permission registration and evaluation helpers (Plan F1–F2).

use std::sync::Mutex;

use pumpkin_plugin_api::command::CommandSender;
use pumpkin_plugin_api::command_wit::CommandSenderType;
use pumpkin_plugin_api::permission::{
    Permission, PermissionChild, PermissionDefault, PermissionLevel,
};
use pumpkin_plugin_api::player::Player;
use pumpkin_plugin_api::Context;

/// All WorldInAJar permission node names (`"WorldInAJar:<name>"`).
pub mod perm {
    pub const ENTER: &str = "WorldInAJar:enter";
    pub const EXIT: &str = "WorldInAJar:exit";
    pub const BACK: &str = "WorldInAJar:back";
    pub const CREATE: &str = "WorldInAJar:create";
    pub const GIVE: &str = "WorldInAJar:give";
    pub const LIST: &str = "WorldInAJar:list";
    pub const RELOAD: &str = "WorldInAJar:reload";
    pub const ADMIN: &str = "WorldInAJar:admin";
    pub const COMMAND: &str = "WorldInAJar:command";

    /// Every permission node registered by WorldInAJar.
    pub const ALL: &[&str] = &[
        ENTER, EXIT, BACK, CREATE, GIVE, LIST, RELOAD, ADMIN, COMMAND,
    ];
}

static REGISTERED_NODES: Mutex<Vec<&'static str>> = Mutex::new(Vec::new());

struct PermDef {
    node: &'static str,
    description: &'static str,
    default: PermissionDefault,
    children: &'static [(&'static str, bool)],
}

/// Registers every plugin permission node in `on_load` (must run before command registration).
pub fn register_all(context: &Context) -> Result<(), String> {
    let defs: &[PermDef] = &[
        PermDef {
            node: perm::ENTER,
            description: "Enter placed jars",
            default: PermissionDefault::Allow,
            children: &[],
        },
        PermDef {
            node: perm::EXIT,
            description: "Exit a jar with the command",
            default: PermissionDefault::Allow,
            children: &[],
        },
        PermDef {
            node: perm::BACK,
            description: "Retrieve jars you were the last holder of with /jar back",
            default: PermissionDefault::Allow,
            children: &[],
        },
        PermDef {
            node: perm::CREATE,
            description: "Create a blank jar item",
            default: PermissionDefault::Allow,
            children: &[],
        },
        PermDef {
            node: perm::GIVE,
            description: "Give blank jar items to players",
            default: PermissionDefault::Op(PermissionLevel::Two),
            children: &[],
        },
        PermDef {
            node: perm::LIST,
            description: "List persistent jars",
            default: PermissionDefault::Op(PermissionLevel::Two),
            children: &[],
        },
        PermDef {
            node: perm::RELOAD,
            description: "Reload configuration and persistence",
            default: PermissionDefault::Op(PermissionLevel::Two),
            children: &[],
        },
        PermDef {
            node: perm::ADMIN,
            description: "Administrative jar commands (/jar admin info|enter|exit) and unrestricted pickup",
            default: PermissionDefault::Op(PermissionLevel::Two),
            children: &[
                (perm::GIVE, true),
                (perm::LIST, true),
                (perm::RELOAD, true),
            ],
        },
        PermDef {
            node: perm::COMMAND,
            description: "Use the /jar command",
            default: PermissionDefault::Allow,
            children: &[],
        },
    ];

    for def in defs {
        let permission = Permission {
            node: def.node.to_owned(),
            description: def.description.to_owned(),
            default: def.default,
            children: def
                .children
                .iter()
                .map(|&(child, value)| PermissionChild {
                    node: child.to_owned(),
                    value,
                })
                .collect(),
        };
        context
            .register_permission(&permission)
            .map_err(|err| format!("Failed to register permission '{}': {err}", def.node))?;

        let mut registered = REGISTERED_NODES.lock().unwrap_or_else(|e| e.into_inner());
        if !registered.contains(&def.node) {
            registered.push(def.node);
        }
    }

    Ok(())
}

/// Returns whether `node` was recorded as registered during `on_load` (used by selftest).
#[must_use]
pub fn is_registered(node: &str) -> bool {
    let registered = REGISTERED_NODES.lock().unwrap_or_else(|e| e.into_inner());
    registered.contains(&node)
}

fn implied_by_admin(node: &str) -> bool {
    matches!(node, perm::GIVE | perm::LIST | perm::RELOAD)
}

/// Checks whether a [`Player`] has `node` (explicitly honoring `admin` -> `give`/`list`/`reload`).
#[must_use]
pub async fn has(player: &Player, node: &str) -> bool {
    if player.has_permission(node.to_owned()).await {
        return true;
    }
    if implied_by_admin(node) {
        return player.has_permission(perm::ADMIN.to_owned()).await;
    }
    false
}

/// Checks whether a [`CommandSender`] has `node`.
///
/// Console and RCON always return `true`; `admin` explicitly implies `give`, `list`, and `reload`.
#[must_use]
pub async fn sender_has(sender: &CommandSender, node: &str) -> bool {
    if matches!(
        sender.get_command_sender_type(),
        CommandSenderType::Console | CommandSenderType::Rcon
    ) {
        return true;
    }
    if sender.has_permission(node.to_owned()).await {
        return true;
    }
    if implied_by_admin(node) {
        return sender.has_permission(perm::ADMIN.to_owned()).await;
    }
    false
}
