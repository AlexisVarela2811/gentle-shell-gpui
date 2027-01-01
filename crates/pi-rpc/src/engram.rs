//! Whose Engram answers on this computer's port. Every user's Engram listens
//! on the same loopback port by default, so on a computer with several users
//! the one that answers may be another user's, with their memories.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::Mutex;
use std::time::Duration;

use serde_json::Value;

/// How long `engram instance-id` may take.
const TIMEOUT: Duration = Duration::from_secs(5);

/// Whether the Engram on this computer's port is known to be another user's:
/// the `instance_id` of its `/health`, whose JSON `health` asks for, isn't
/// this user's. Not when either can't be known, nor with `ENGRAM_URL` set:
/// the user chose that server. Blocks: `health`, and `engram instance-id`
/// until it answers once.
pub fn is_another_users<E>(health: impl FnOnce() -> Result<Option<Value>, E>) -> Result<bool, E> {
    if std::env::var("ENGRAM_URL").is_ok_and(|url| !url.trim().is_empty()) {
        return Ok(false);
    }
    let Some(own) = own_id() else {
        return Ok(false);
    };
    let health = health()?.unwrap_or_default();
    let answering = health["instance_id"].as_str().filter(|id| !id.is_empty());
    Ok(answering.is_some_and(|id| id != own))
}

/// What `engram instance-id` prints, asked until it answers and then kept:
/// reads made meanwhile wait for it.
fn own_id() -> Option<String> {
    static KNOWN: Mutex<BTreeMap<PathBuf, String>> = Mutex::new(BTreeMap::new());
    let program = std::env::var_os("ENGRAM_BIN")
        .filter(|program| !program.is_empty())
        .map(PathBuf::from)
        .or_else(|| crate::find_program("engram"))?;
    let mut known = KNOWN.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(id) = known.get(&program) {
        return Some(id.clone());
    }
    let mut command = crate::command(&program);
    command
        .arg("instance-id")
        .env("PATH", crate::child_path())
        .stdin(Stdio::null())
        .stderr(Stdio::null());
    let id = crate::output_within(&mut command, TIMEOUT)
        .filter(|(ok, _)| *ok)
        .map(|(_, id)| id.trim().to_string())
        .filter(|id| !id.is_empty())?;
    known.insert(program, id.clone());
    Some(id)
}
