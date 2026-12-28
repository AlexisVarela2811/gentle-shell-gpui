//! The part of Desktop RPC (`/gentle:desktop {...}`) these sessions answer.
//! What it can't is always answered with an error, never with silence.

use serde_json::{Value, json};

use super::host::Gentle;
use super::pi::Pi;
use super::{Agent, Link, Reply};
use crate::desktop_rpc::{PermissionMode, SCHEMA};

const METHODS: [&str; 6] = [
    "capabilities",
    "get_snapshot",
    "get_permission_mode",
    "set_permission_mode",
    "list_subagents",
    "cancel_subagent",
];
const EVENTS: [&str; 2] = ["agents_update", "permission_mode_changed"];

/// Answers the request in `payload`, now or when the agent, called `name`,
/// has.
pub(super) fn request(
    payload: &str,
    name: &str,
    agent: &mut dyn Agent,
    gentle: Option<&mut Gentle>,
    pi: &mut Pi,
    link: &mut Link,
) {
    let request: Value = serde_json::from_str(payload).unwrap_or_default();
    let params = &request["params"];
    let reply = |code| Reply::Desktop {
        id: request["requestId"].clone(),
        code,
    };
    let invalid = |message: &str| (reply("invalid_request"), Err(message.to_string()));
    let (reply, answer) = match request["method"].as_str() {
        Some("capabilities") => {
            let data = json!({"schema": SCHEMA, "methods": METHODS, "events": EVENTS});
            (reply(""), Ok(data))
        }
        Some("get_snapshot") => {
            let data = json!({"sequence": pi.events, "state": {}});
            (reply(""), Ok(data))
        }
        Some("get_permission_mode") => {
            let data = json!({"mode": pi.mode, "default_mode": pi.default_mode});
            (reply(""), Ok(data))
        }
        Some("set_permission_mode") => {
            let mode = params["mode"].as_str().unwrap_or_default();
            if mode.parse::<PermissionMode>().is_ok() {
                agent.set_mode(mode, reply("permission_unavailable"), pi, link);
                return;
            }
            invalid("There is no such permission mode")
        }
        Some("list_subagents") => (reply(""), Ok(pi.subagents.list())),
        Some("cancel_subagent") => {
            let id = params["id"].as_str().unwrap_or_default();
            if let Some(gentle) = gentle.filter(|_| pi.subagents.is_ours(id)) {
                gentle.children.stop(id, pi, &mut gentle.server);
                let task = pi.subagents.get(id).map(|task| task.listed());
                let data = json!({"agent": task, "requested": true});
                pi.reply(reply(""), Ok(data));
                return;
            }
            if pi.subagents.get(id).is_some() {
                agent.stop_subagent(id, reply("agents_unavailable"), pi, link);
                return;
            }
            invalid("There is no such subagent")
        }
        method => {
            let method = method.unwrap_or("This");
            let message = format!("{method} isn't available with {}", name);
            (reply("unsupported_method"), Err(message))
        }
    };
    pi.reply(reply, answer);
}
