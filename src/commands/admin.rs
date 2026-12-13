//! `/jar admin <info|enter|exit>` subcommands and target suggester (spec02 §4.3–4.4, Plan 03 D2).

use pumpkin_plugin_api::Server;
use pumpkin_plugin_api::command::{
    Arg, CommandError, CommandSender, CommandSuggestion, CommandSuggestions, ConsumedArgs,
    SuggestionRequest,
};
use pumpkin_plugin_api::commands::{CommandHandler, CommandSuggestionHandler};
use wiaj_core::ids::{JarId, PlayerId};
use wiaj_core::record::JarRecord;

use crate::interior::{self, policy};
use crate::permissions::{self, perm};
use crate::state;
use crate::text::{self, msg};

/// Maximum number of tab-completion suggestions returned for `/jar admin enter <jar>`.
const MAX_ENTER_SUGGESTIONS: usize = 50;

pub struct AdminUsageHandler;

impl CommandHandler for AdminUsageHandler {
    async fn handle(
        &self,
        sender: CommandSender,
        _server: Server,
        _args: ConsumedArgs,
    ) -> Result<i32, CommandError> {
        if !permissions::sender_has(&sender, perm::ADMIN).await {
            text::send_sender(&sender, msg::NO_PERMISSION);
            return Ok(1);
        }
        text::send_sender(&sender, msg::ADMIN_USAGE);
        Ok(1)
    }
}

pub struct AdminInfoHandler;

impl CommandHandler for AdminInfoHandler {
    async fn handle(
        &self,
        sender: CommandSender,
        server: Server,
        _args: ConsumedArgs,
    ) -> Result<i32, CommandError> {
        if !permissions::sender_has(&sender, perm::ADMIN).await {
            text::send_sender(&sender, msg::NO_PERMISSION);
            return Ok(1);
        }
        let Some(player) = sender.as_player() else {
            text::send_sender(&sender, msg::PLAYERS_ONLY);
            return Ok(1);
        };

        let Some(jar) = interior::sync_player_now(&server, &player) else {
            text::send_player(&player, msg::NOT_INSIDE_JAR);
            return Ok(1);
        };

        let owner_str = match jar.owner() {
            Some(uid) => resolve_player_label(&server, uid),
            None => "none".to_owned(),
        };
        let last_holder_str = match jar.last_holder() {
            Some(uid) => resolve_player_label(&server, uid),
            None => "none".to_owned(),
        };

        let mut occupant_names: Vec<String> = interior::occupants(&server, jar.id())
            .into_iter()
            .map(|(_, name)| name)
            .collect();
        occupant_names.sort();

        text::send_player(&player, &msg::admin_info_header(jar.name()));
        text::send_player(&player, &msg::admin_info_id(&jar.id().to_string()));
        text::send_player(&player, &msg::admin_info_owner(&owner_str));
        text::send_player(&player, &msg::admin_info_last_holder(&last_holder_str));
        text::send_player(
            &player,
            &msg::admin_info_state(jar.placed(), &wiaj_core::world_key::display_name(jar.world()), jar.x(), jar.y(), jar.z()),
        );
        text::send_player(
            &player,
            &msg::admin_info_size(jar.outside_assembly().width(), jar.outside_assembly().height(), jar.outside_assembly().depth(), jar.scale(), jar.cell()),
        );
        text::send_player(
            &player,
            if jar.respawn().is_some() {
                msg::ADMIN_INFO_RESPAWN_SET
            } else {
                msg::ADMIN_INFO_RESPAWN_NOT_SET
            },
        );
        text::send_player(&player, &msg::admin_info_occupants(&occupant_names));
        Ok(1)
    }
}

pub struct AdminEnterUsageHandler;

impl CommandHandler for AdminEnterUsageHandler {
    async fn handle(
        &self,
        sender: CommandSender,
        _server: Server,
        _args: ConsumedArgs,
    ) -> Result<i32, CommandError> {
        if !permissions::sender_has(&sender, perm::ADMIN).await {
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

pub struct AdminEnterHandler;

impl CommandHandler for AdminEnterHandler {
    async fn handle(
        &self,
        sender: CommandSender,
        server: Server,
        args: ConsumedArgs,
    ) -> Result<i32, CommandError> {
        if !permissions::sender_has(&sender, perm::ADMIN).await {
            text::send_sender(&sender, msg::NO_PERMISSION);
            return Ok(1);
        }
        let Some(player) = sender.as_player() else {
            text::send_sender(&sender, msg::PLAYERS_ONLY);
            return Ok(1);
        };

        let query = match args.get_value("jar") {
            Arg::Simple(s) if !s.trim().is_empty() => s,
            _ => {
                text::send_player(&player, msg::USAGE_ADMIN_ENTER);
                return Ok(1);
            }
        };

        let Some(jar) = resolve_jar(query.trim()) else {
            text::send_player(&player, msg::NO_JAR_MATCHES);
            return Ok(1);
        };

        if !interior::ready() {
            text::send_player(&player, msg::JAR_WORLD_NOT_READY);
            return Ok(1);
        }

        if !interior::force_enter(&server, &player, &jar).await {
            text::send_player(&player, msg::JAR_NOT_READY);
            return Ok(1);
        }

        text::send_player(&player, &msg::entered_jar(&describe_jar(&jar)));
        Ok(1)
    }
}

pub struct AdminExitHandler;

impl CommandHandler for AdminExitHandler {
    async fn handle(
        &self,
        sender: CommandSender,
        server: Server,
        _args: ConsumedArgs,
    ) -> Result<i32, CommandError> {
        if !permissions::sender_has(&sender, perm::ADMIN).await {
            text::send_sender(&sender, msg::NO_PERMISSION);
            return Ok(1);
        }
        let Some(player) = sender.as_player() else {
            text::send_sender(&sender, msg::PLAYERS_ONLY);
            return Ok(1);
        };

        // §C.2 / JarCommand: a spectator return point is restored before anything else.
        let pid = state::player_id_from_uuid(player.get_id());
        if crate::spectator::has_recovery(pid) {
            crate::spectator::restore_player(&server, pid).await;
            return Ok(1);
        }
        if crate::worlds::key_of(&player.get_world()) != interior::world_name() {
            text::send_player(&player, msg::NOT_INSIDE_JAR);
            return Ok(1);
        }

        // Plan 06 F: refuse while the jar is being combined / detached.
        if interior::player_busy(&player) {
            text::send_player(&player, msg::JAR_NOT_READY);
            return Ok(1);
        }

        let current_jar = interior::sync_player_now(&server, &player);
        // Java `realWorldAnchor(jar)`: top centre of a placed jar, the holder of a carried one
        // (Plan 07 C2), else the first world's spawn.
        let destination = match current_jar {
            Some(ref jar) => crate::carrier::real_world_anchor(&server, jar)
                .map(|a| (a.world, a.pos, a.yaw, a.pitch)),
            None => None,
        }
        .or_else(|| interior::service::default_world_spawn(&server));

        let Some((dest_world, dest_pos, dest_yaw, dest_pitch)) = destination else {
            text::send_player(&player, msg::COULD_NOT_TELEPORT_OUT);
            return Ok(1);
        };

        if !policy::teleport(&server, &player, &dest_world, dest_pos, dest_yaw, dest_pitch).await {
            text::send_player(&player, msg::COULD_NOT_TELEPORT_OUT);
            return Ok(1);
        }

        interior::forget(&player);
        if let Some(ref jar) = current_jar {
            interior::service::maybe_finalize_if_empty(&server, jar.id(), jar.cell());
        }
        text::send_player(&player, msg::FORCED_OUT);
        Ok(1)
    }
}

pub struct JarTargetSuggester;

impl CommandSuggestionHandler for JarTargetSuggester {
    async fn suggest(
        &self,
        sender: CommandSender,
        _server: Server,
        request: SuggestionRequest,
    ) -> CommandSuggestions {
        if !permissions::sender_has(&sender, perm::ADMIN).await {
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
            .take(MAX_ENTER_SUGGESTIONS)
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

/// Resolves a jar query per spec02 §4.1: parse as UUID first (no name fallback if valid UUID is
/// absent), otherwise case-insensitive exact match on persistent custom name.
fn resolve_jar(query: &str) -> Option<JarRecord> {
    state::with_repo(|repo| {
        if let Some(id) = JarId::parse(query) {
            repo.by_id(id).cloned()
        } else {
            repo.by_name(query).cloned()
        }
    })
    .flatten()
}

fn describe_jar(jar: &JarRecord) -> String {
    match jar.name() {
        Some(name) => format!("\"{name}\""),
        None => jar.id().to_string(),
    }
}

fn resolve_player_label(server: &Server, id: PlayerId) -> String {
    server
        .get_player_by_uuid(state::uuid_from_player_id(id))
        .map_or_else(|| id.to_string(), |p| p.get_name())
}
