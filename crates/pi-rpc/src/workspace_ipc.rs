//! The phone host's narrow request to its running Desktop over loopback.

use std::io::{BufRead, BufReader, Read as _, Write as _};
use std::net::{SocketAddr, TcpStream};
use std::path::Path;
use std::time::Duration;

use serde::{Deserialize, Serialize};

pub const INSTANCE_FILE: &str = "instance.json";

#[derive(Serialize, Deserialize)]
pub struct InstanceRecord {
    pub port: u16,
    pub token: String,
    pub pid: u32,
    /// Older desktops treat unknown messages as requests to activate.
    #[serde(default)]
    pub cursors: bool,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Rename {
    pub name: String,
    /// An exact expected value from the catalog, never a path to open.
    pub root: String,
    pub new_name: String,
}

#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged, deny_unknown_fields)]
pub enum Create {
    Named { name: String },
    Folder { root: String },
}

#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SelectedWorkspace {
    pub name: String,
    pub root: String,
}

#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CreateOutcome {
    Selected(SelectedWorkspace),
    Invalid,
    Conflict,
    Unavailable,
    Unknown,
}

#[derive(Serialize, Deserialize)]
#[serde(tag = "command", rename_all = "snake_case")]
pub enum Operation {
    RenameGuarded(Rename),
    CreateGuarded(Create),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RenameOutcome {
    Renamed,
    Invalid,
    Conflict,
    Unavailable,
    Unknown,
}

pub fn rename(desktop_dir: &Path, request: Rename) -> RenameOutcome {
    send(desktop_dir, Operation::RenameGuarded(request), 64).unwrap_or_else(|error| match error {
        TransportError::Unavailable => RenameOutcome::Unavailable,
        TransportError::Unknown => RenameOutcome::Unknown,
    })
}

pub fn create(desktop_dir: &Path, request: Create) -> CreateOutcome {
    // Unlike rename, a successful reply can contain a name as large as the
    // HTTP request plus the workspace's path.
    send(
        desktop_dir,
        Operation::CreateGuarded(request),
        2 * 1024 * 1024,
    )
    .unwrap_or_else(|error| match error {
        TransportError::Unavailable => CreateOutcome::Unavailable,
        TransportError::Unknown => CreateOutcome::Unknown,
    })
}

enum TransportError {
    Unavailable,
    Unknown,
}

/// Try once, using only the Desktop data directory chosen by the host. No
/// connection or setup failure can have sent a request; once writing starts,
/// only an explicit typed reply can establish the outcome.
fn send<T: serde::de::DeserializeOwned>(
    desktop_dir: &Path,
    workspace: Operation,
    reply_limit: u64,
) -> Result<T, TransportError> {
    use TransportError::{Unavailable, Unknown};

    #[derive(Serialize)]
    struct Message {
        token: String,
        // Use the existing typed workspace field. Older listeners reject an
        // unknown command rather than mistaking it for a launch request.
        workspace: Operation,
    }

    let raw = std::fs::read(desktop_dir.join(INSTANCE_FILE)).map_err(|_| Unavailable)?;
    let record = serde_json::from_slice::<InstanceRecord>(&raw).map_err(|_| Unavailable)?;
    let address = SocketAddr::from(([127, 0, 0, 1], record.port));
    let mut stream = TcpStream::connect_timeout(&address, Duration::from_millis(400))
        .map_err(|_| Unavailable)?;
    stream
        .set_read_timeout(Some(Duration::from_secs(30)))
        .map_err(|_| Unavailable)?;
    stream
        .set_write_timeout(Some(Duration::from_secs(2)))
        .map_err(|_| Unavailable)?;
    let mut line = serde_json::to_vec(&Message {
        token: record.token,
        workspace,
    })
    .map_err(|_| Unavailable)?;
    line.push(b'\n');
    stream.write_all(&line).map_err(|_| Unknown)?;
    let mut reply = Vec::new();
    BufReader::new(stream)
        .take(reply_limit)
        .read_until(b'\n', &mut reply)
        .map_err(|_| Unknown)?;
    if !reply.ends_with(b"\n") {
        return Err(Unknown);
    }
    serde_json::from_slice(&reply).map_err(|_| Unknown)
}
