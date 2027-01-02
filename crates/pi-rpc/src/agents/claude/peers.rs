//! What claude's sessions write to each other with its `SendMessage`, as Gentle
//! Shell tells its own messages between sessions.

use std::path::PathBuf;

use serde_json::{Value, json};

/// The card of a message between sessions, and what the map goes by.
const KIND: &str = "gentle-agents.orchestrator-message";

/// Claude's own folder.
pub(super) fn config_dir() -> Option<PathBuf> {
    let own = std::env::var_os("CLAUDE_CONFIG_DIR").filter(|dir| !dir.is_empty());
    own.map(PathBuf::from)
        .or_else(|| Some(std::env::home_dir()?.join(".claude")))
}

/// What another session wrote, by the `origin` of claude's `user` record. None
/// when somebody else wrote it.
pub(super) fn received(origin: &Value, now: i64) -> Option<Value> {
    if origin["kind"] != "peer" {
        return None;
    }
    let (said, from) = (origin["body"].as_str()?, origin["from"].as_str()?);
    let name = origin["name"].as_str();
    let peer = session(|peer| peer["messagingSocketPath"] == at(from));
    let id = peer.as_ref().and_then(|peer| peer["sessionId"].as_str());
    let about = json!({"agent": name, "senderLabel": name, "message": said,
        "senderSessionId": id.unwrap_or(from), "correlationId": origin["msg_id"]});
    Some(
        json!({"role": "custom", "customType": KIND, "content": said, "display": true,
        "details": {"gentleAgents": about}, "timestamp": now}),
    )
}

/// The details of a `SendMessage` that another session got: claude gives those
/// an id. None for one to a subagent, or that nobody got.
pub(super) fn sent(input: &Value, result: &Value) -> Option<Value> {
    let id = result["msg_id"].as_str()?;
    let to = input["to"].as_str()?;
    let name = without_ref(to);
    let peer = session(|peer| {
        peer["messagingSocketPath"] == at(to) || peer["name"] == name || peer["name"] == to
    });
    let of = |key: &str| peer.as_ref().and_then(|peer| peer[key].as_str());
    let about = json!({"messageId": id, "recipientLabel": of("name").unwrap_or(name),
        "recipientSessionId": of("sessionId").unwrap_or(to)});
    Some(json!({"gentleAgents": about}))
}

/// The socket of an address that says it.
fn at(address: &str) -> &str {
    address.strip_prefix("uds:").unwrap_or(address)
}

/// `to` without the ` [ref]` that tells apart two of the same name.
fn without_ref(to: &str) -> &str {
    to.strip_suffix(']')
        .and_then(|to| to.rsplit_once(" ["))
        .map_or(to, |(name, _)| name)
}

/// The session that `is` the one, as each one that runs says in `sessions` of
/// claude's folder. None unless it is exactly one.
fn session(is: impl Fn(&Value) -> bool) -> Option<Value> {
    let files = std::fs::read_dir(config_dir()?.join("sessions")).ok()?;
    let files = files.flatten().map(|file| file.path());
    let mut found = files
        .filter(|path| path.extension().is_some_and(|kind| kind == "json"))
        .filter_map(|path| serde_json::from_slice::<Value>(&std::fs::read(path).ok()?).ok())
        .filter(is);
    found.next().filter(|_| found.next().is_none())
}
