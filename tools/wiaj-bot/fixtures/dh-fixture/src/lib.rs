//! Fixture for `DistantHorizonsSupportPumpkin` (see Cargo.toml): the documented replies of the
//! world policy API, kept in memory per sender. `/dhfixture reset` forgets every policy (a
//! restarted Distant Horizons Support: the next `renew` reports 0). Every message is logged as
//! `DHFIXTURE <- <sender>: <message>`.

use std::collections::BTreeMap;
use std::sync::Mutex;

use pumpkin_plugin_api::command::{Command, CommandError, CommandNode, CommandSender, ConsumedArgs};
use pumpkin_plugin_api::commands::CommandHandler;
use pumpkin_plugin_api::{Context, Plugin, PluginMetadata, Server};
use serde_json::{Value, json};
use tracing::info;

/// `(sender, world)` -> render distance.
static POLICIES: Mutex<BTreeMap<(String, String), i64>> = Mutex::new(BTreeMap::new());

struct Fixture;

fn reply_error(code: &str, message: &str) -> Value {
    json!({"v": 1, "ok": false, "error": {"code": code, "message": message}})
}

fn handle(sender: &str, request: &Value) -> Value {
    let Some(op) = request.get("op").and_then(Value::as_str) else {
        return reply_error("invalid_message", "no op");
    };
    if op == "hello" {
        return json!({
            "v": 1, "ok": true, "plugin": "DistantHorizonsSupportPumpkin", "version": "0.2.0-fixture",
            "protocols": [1], "dh": {"protocol": 16, "version": "3.3.4"},
            "api": {"enabled": true, "allowed": true, "max_entries": 64,
                    "ttl_seconds": {"min": 5, "max": 3600, "default": 60}}
        });
    }
    if request.get("v").and_then(Value::as_i64) != Some(1) {
        return json!({"v": 1, "ok": false, "error": {"code": "unsupported_version", "message": "v", "supported": [1]}});
    }
    let mut policies = POLICIES.lock().unwrap_or_else(|e| e.into_inner());
    match op {
        "set_world_policy" => {
            let Some(world) = request.get("world").and_then(Value::as_str) else {
                return reply_error("invalid_argument", "world is missing");
            };
            let Some(distance) = request
                .get("policy")
                .and_then(|p| p.get("render_distance"))
                .and_then(Value::as_i64)
                .filter(|d| (0..=4096).contains(d))
            else {
                return reply_error("invalid_argument", "policy.render_distance");
            };
            let ttl = request.get("ttl_seconds").and_then(Value::as_i64).unwrap_or(60);
            if !(5..=3600).contains(&ttl) {
                return reply_error("invalid_argument", "ttl_seconds");
            }
            policies.insert((sender.to_owned(), world.to_owned()), distance);
            json!({"v": 1, "ok": true, "expires_in_seconds": ttl})
        }
        "clear_world_policy" => {
            let world = request.get("world").and_then(Value::as_str).unwrap_or("*");
            let removed = policies.remove(&(sender.to_owned(), world.to_owned())).is_some();
            json!({"v": 1, "ok": true, "removed": removed})
        }
        "renew" => {
            let n = policies.keys().filter(|(s, _)| s == sender).count();
            json!({"v": 1, "ok": true, "renewed": n})
        }
        "list" => {
            let worlds: Vec<Value> = policies
                .iter()
                .filter(|((s, _), _)| s == sender)
                .map(|((_, w), d)| json!({"world": w, "policy": {"render_distance": d}, "expires_in_seconds": 60}))
                .collect();
            json!({"v": 1, "ok": true, "worlds": worlds, "players": []})
        }
        "clear_all" => {
            let before = policies.len();
            policies.retain(|(s, _), _| s != sender);
            json!({"v": 1, "ok": true, "removed": before - policies.len()})
        }
        _ => reply_error("unknown_op", op),
    }
}

struct Reset;

impl CommandHandler for Reset {
    fn handle(&self, _sender: CommandSender, _server: Server, _args: ConsumedArgs) -> Result<i32, CommandError> {
        POLICIES.lock().unwrap_or_else(|e| e.into_inner()).clear();
        info!("DHFIXTURE reset: every policy forgotten");
        Ok(1)
    }
}

impl Plugin for Fixture {
    fn new() -> Self {
        Self
    }

    fn metadata(&self) -> PluginMetadata {
        PluginMetadata {
            name: "DistantHorizonsSupportPumpkin".into(),
            version: "0.2.0-fixture".into(),
            authors: vec!["wiaj-bot fixture".into()],
            description: "Fixture: documented replies of the world policy API".into(),
            dependencies: vec![],
            permissions: vec![],
        }
    }

    fn on_load(&self, context: Context) -> pumpkin_plugin_api::Result<()> {
        let root = Command::new(&["dhfixture".to_owned()], "DH fixture")
            .then(CommandNode::literal("reset").execute(Reset));
        context.register_command(root, "dhfixture:use");
        Ok(())
    }

    fn handle_ipc_message(&self, sender: String, message: Vec<u8>) -> Result<Vec<u8>, String> {
        info!("DHFIXTURE <- {sender}: {}", String::from_utf8_lossy(&message));
        let reply = match serde_json::from_slice::<Value>(&message) {
            Ok(request @ Value::Object(_)) => handle(&sender, &request),
            _ => reply_error("invalid_message", "not a JSON object"),
        };
        let text = reply.to_string();
        info!("DHFIXTURE -> {sender}: {text}");
        Ok(text.into_bytes())
    }
}

pumpkin_plugin_api::register_plugin!(Fixture);
