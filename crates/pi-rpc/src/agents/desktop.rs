//! The part of Desktop RPC (`/gentle:desktop {...}`) these sessions answer.
//! What it can't is always answered with an error, never with silence.

use serde_json::{Value, json};

use super::host::Gentle;
use super::pi::Pi;
use super::sessions::{self, Query};
use super::{Agent, Link, Reply};
use crate::desktop_rpc::{PermissionMode, SCHEMA, SessionsScope};

const METHODS: [&str; 8] = [
    "capabilities",
    "get_snapshot",
    "get_permission_mode",
    "set_permission_mode",
    "list_subagents",
    "cancel_subagent",
    "list_sessions",
    "switch_session",
];
const EVENTS: [&str; 2] = ["agents_update", "permission_mode_changed"];

/// What only the host of the session can do.
pub(super) enum ForHost {
    List {
        query: Query,
        reply: Reply,
    },
    Switch {
        request: Value,
        id: String,
        scope: SessionsScope,
    },
}

/// Answers the request in `payload`, now or when the agent, called `name`,
/// has; or gives it back for the host.
pub(super) fn request(
    payload: &str,
    name: &str,
    agent: &mut dyn Agent,
    gentle: Option<&mut Gentle>,
    pi: &mut Pi,
    link: &mut Link,
) -> Option<ForHost> {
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
                return None;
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
                return None;
            }
            if pi.subagents.get(id).is_some() {
                agent.stop_subagent(id, reply("agents_unavailable"), pi, link);
                return None;
            }
            invalid("There is no such subagent")
        }
        Some("list_sessions") => {
            if let Some(query) = sessions::query(params) {
                let reply = reply("sessions_unavailable");
                return Some(ForHost::List { query, reply });
            }
            invalid("Invalid sessions parameters")
        }
        Some("switch_session") => {
            if let Some((id, scope)) = sessions::wanted(params) {
                let request = request["requestId"].clone();
                return Some(ForHost::Switch { request, id, scope });
            }
            invalid("Invalid sessions parameters")
        }
        method => {
            let method = method.unwrap_or("This");
            let message = format!("{method} isn't available with {}", name);
            (reply("unsupported_method"), Err(message))
        }
    };
    pi.reply(reply, answer);
    None
}
