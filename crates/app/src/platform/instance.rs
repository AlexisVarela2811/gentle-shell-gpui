//! One app per user. Every build shares the same saved workspaces, so a
//! second launch hands its folder/prompt to the running app and exits.
//!
//! The running app listens on a loopback TCP port recorded, with a random
//! token, in `<data dir>/gentle-shell-gpui/instance.json` (mode 0600). A
//! launch that cannot reach a live listener becomes the primary.
//!
//! The commands agents run (`gentle-browser`, `gentle-device`, `gentle-open`,
//! `workspace`) reach the app that started the agent through the record it
//! names in [`AGENT_ENV`], not through the data folder the agent's own
//! environment implies: an agent home may have its own (Windows'
//! `%APPDATA%`).

use std::ffi::OsString;
use std::io::{BufRead, BufReader, ErrorKind, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::time::Duration;

use gentle_core::workspace_commands::{Command as WorkspaceCommand, Reply as WorkspaceReply};
use pi_rpc::workspace_ipc::{
    Create, CreateOutcome, INSTANCE_FILE, InstanceRecord, Operation, Rename, RenameOutcome,
};
use serde::{Deserialize, Serialize};

/// What a second launch asks the running app to do.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct OpenRequest {
    pub folder: Option<PathBuf>,
    pub prompt: Option<String>,
    /// A page to show in the in-app browser (`gentle-open`).
    #[serde(default)]
    pub url: Option<String>,
    /// `gentle-device`'s arguments, for the device panel.
    #[serde(default)]
    pub device: Option<Vec<String>>,
    /// An agent asks, not the user.
    #[serde(default)]
    pub by_agent: bool,
}

#[derive(Serialize, Deserialize)]
#[serde(untagged)]
enum WorkspaceRequest {
    Cli(WorkspaceCommand),
    Guarded(Operation),
}

#[derive(Serialize, Deserialize)]
pub struct CursorEvent {
    pub agent: String,
    pub x: f64,
    pub y: f64,
    pub action: gentle_core::cursor::Action,
}

#[derive(Default, Serialize, Deserialize)]
struct Message {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    cursor: Option<CursorEvent>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    agent: Option<String>,
    token: String,
    #[serde(default)]
    request: OpenRequest,
    /// A `gentle-browser` operation; answered with one JSON line instead
    /// of "ok".
    #[serde(default, skip_serializing_if = "Option::is_none")]
    browser: Option<serde_json::Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    workspace: Option<WorkspaceRequest>,
}

/// What reaches the running app from a later launch or a command.
pub enum Incoming {
    Open(OpenRequest),
    Cursor(CursorEvent),
    Workspace {
        command: WorkspaceCommand,
        reply: std::sync::mpsc::Sender<WorkspaceReply>,
    },
    GuardedRename {
        request: Rename,
        reply: std::sync::mpsc::Sender<RenameOutcome>,
    },
    GuardedCreate {
        request: Create,
        reply: std::sync::mpsc::Sender<CreateOutcome>,
    },
    /// A `gentle-browser` operation and where its answer goes.
    Browser {
        agent: String,
        op: serde_json::Value,
        reply: std::sync::mpsc::Sender<serde_json::Value>,
    },
}

pub enum Role {
    /// This process owns the app; requests from later launches arrive here.
    Primary(async_channel::Receiver<Incoming>),
    /// Another instance took the request; exit.
    Forwarded,
}

/// Set in the environment of every agent this app starts, to this app's
/// record (`instance.json`).
pub const AGENT_ENV: &str = "GENTLE_SHELL_GPUI_INSTANCE";

/// Whether an agent this app started runs this command.
pub fn run_by_agent() -> bool {
    std::env::var_os(AGENT_ENV).is_some_and(|record| !record.is_empty())
}

/// This app's record: what its own launch claims, and what its agents get
/// in [`AGENT_ENV`].
pub fn record_path() -> Option<PathBuf> {
    crate::shared::data_dir::app().map(|dir| dir.join(INSTANCE_FILE))
}

/// The record of the app a command talks to: the data folder the user chose
/// (`GENTLE_SHELL_GPUI_DATA_DIR`), else the app that started the agent
/// running it, else this system's.
fn running_record() -> Option<PathBuf> {
    reached_record(
        crate::shared::data_dir::overridden(),
        std::env::var_os(AGENT_ENV),
        record_path(),
    )
}

fn reached_record(
    overridden: bool,
    inherited: Option<OsString>,
    own: Option<PathBuf>,
) -> Option<PathBuf> {
    match inherited {
        Some(path) if !overridden && !path.is_empty() => Some(PathBuf::from(path)),
        _ => own,
    }
}

/// Hand `request` to a running instance, or become the primary.
pub fn claim(request: &OpenRequest) -> Role {
    let Some(path) = record_path() else {
        return Role::Primary(async_channel::unbounded().1);
    };
    if forward(&path, request) {
        return Role::Forwarded;
    }
    match listen(&path) {
        Ok(rx) => Role::Primary(rx),
        // Never block the user from opening the app over the guard itself.
        Err(_) => Role::Primary(async_channel::unbounded().1),
    }
}

/// Hand `request` to the running app; false when none answers. Commands
/// (`gentle-device`, `gentle-open`) use it: they never become the app
/// themselves.
pub fn send(request: &OpenRequest) -> bool {
    running_record().is_some_and(|path| forward(&path, request))
}

/// The running app's address and token, or why they can't be read: a
/// missing record is told apart from one nothing answers at, since it
/// usually means the command looks in another data folder than the app.
fn read_record(path: &Path) -> Result<InstanceRecord, String> {
    let unreadable = |error: &dyn std::fmt::Display| {
        format!(
            "can't read the Gentle Shell app's record {}: {error}",
            path.display()
        )
    };
    let raw = std::fs::read_to_string(path).map_err(|error| match error.kind() {
        ErrorKind::NotFound => format!(
            "no Gentle Shell app is recorded at {}: it isn't running, or it keeps its data \
             in another folder (set GENTLE_SHELL_GPUI_DATA_DIR to that folder)",
            path.display()
        ),
        _ => unreadable(&error),
    })?;
    serde_json::from_str(&raw).map_err(|error| unreadable(&error))
}

/// The running app's address and token, if one is recorded.
fn record(path: &Path) -> Option<InstanceRecord> {
    read_record(path).ok()
}

fn cursor_agent() -> String {
    std::env::var("GENTLE_CURSOR_AGENT").unwrap_or_else(|_| "default".into())
}

/// A successful input must not depend on a listening Desktop or its reply.
pub fn cursor(x: f64, y: f64, action: gentle_core::cursor::Action) {
    if let Some(record) = running_record().and_then(|path| record(&path)) {
        cursor_at(
            record,
            CursorEvent {
                agent: cursor_agent(),
                x,
                y,
                action,
            },
        );
    }
}

fn cursor_at(record: InstanceRecord, event: CursorEvent) {
    if !record.cursors {
        return;
    }
    let addr = SocketAddr::from(([127, 0, 0, 1], record.port));
    let timeout = Duration::from_millis(40);
    let Ok(mut stream) = TcpStream::connect_timeout(&addr, timeout) else {
        return;
    };
    let _ = stream.set_write_timeout(Some(timeout));
    let message = Message {
        token: record.token,
        cursor: Some(event),
        ..Message::default()
    };
    if let Ok(mut line) = serde_json::to_vec(&message) {
        line.push(b'\n');
        let _ = stream.write_all(&line);
    }
}

fn forward(path: &Path, request: &OpenRequest) -> bool {
    let Some(record) = record(path) else {
        return false;
    };
    let addr = SocketAddr::from(([127, 0, 0, 1], record.port));
    let Ok(mut stream) = TcpStream::connect_timeout(&addr, Duration::from_millis(400)) else {
        return false;
    };
    let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
    let message = Message {
        token: record.token,
        request: request.clone(),
        ..Message::default()
    };
    let Ok(mut line) = serde_json::to_vec(&message) else {
        return false;
    };
    line.push(b'\n');
    if stream.write_all(&line).is_err() {
        return false;
    }
    // The primary acknowledges with "ok" once it accepted the token.
    let mut reply = String::new();
    BufReader::new(stream).read_line(&mut reply).is_ok() && reply.trim() == "ok"
}

/// Hand a `gentle-browser` operation to the running app and wait up to
/// `timeout` for its answer.
pub fn browser(op: &serde_json::Value, timeout: Duration) -> Result<serde_json::Value, String> {
    let path = running_record().ok_or_else(|| {
        "this system has no data folder to find the Gentle Shell app in; \
         set GENTLE_SHELL_GPUI_DATA_DIR to the app's data folder"
            .to_string()
    })?;
    browser_at(&path, op, timeout)
}

fn browser_at(
    path: &Path,
    op: &serde_json::Value,
    timeout: Duration,
) -> Result<serde_json::Value, String> {
    let record = read_record(path)?;
    let addr = SocketAddr::from(([127, 0, 0, 1], record.port));
    let mut stream = TcpStream::connect_timeout(&addr, Duration::from_millis(400))
        .map_err(|_| "the Gentle Shell app isn't running".to_string())?;
    let _ = stream.set_read_timeout(Some(timeout));
    let message = Message {
        token: record.token,
        browser: Some(op.clone()),
        agent: Some(cursor_agent()),
        ..Message::default()
    };
    let mut line = serde_json::to_vec(&message).map_err(|e| e.to_string())?;
    line.push(b'\n');
    stream.write_all(&line).map_err(|e| e.to_string())?;
    let mut reply = String::new();
    BufReader::new(stream)
        .read_line(&mut reply)
        .map_err(|_| "the app didn't answer in time".to_string())?;
    serde_json::from_str(reply.trim()).map_err(|_| "the app didn't answer".to_string())
}

/// None means no connection was made; an error after connecting must not be retried.
pub fn workspace(command: &WorkspaceCommand) -> Result<Option<WorkspaceReply>, String> {
    let Some(path) = running_record() else {
        return Ok(None);
    };
    workspace_at(&path, command)
}

fn workspace_at(path: &Path, command: &WorkspaceCommand) -> Result<Option<WorkspaceReply>, String> {
    let Some(record) = record(path) else {
        return Ok(None);
    };
    let addr = SocketAddr::from(([127, 0, 0, 1], record.port));
    let mut stream = match TcpStream::connect_timeout(&addr, Duration::from_millis(400)) {
        Ok(stream) => stream,
        Err(error) => {
            // A closed app leaves its instance record behind. On Windows
            // connecting to that port may time out instead of being refused.
            // Never start a second app if the recorded owner is still alive.
            if unavailable_endpoint(error.kind()) && !owner_is_running(record.pid) {
                return Ok(None);
            }
            return Err(format!("Could not reach Desktop: {error}"));
        }
    };
    stream
        .set_read_timeout(Some(Duration::from_secs(30)))
        .map_err(|e| e.to_string())?;
    stream
        .set_write_timeout(Some(Duration::from_secs(2)))
        .map_err(|e| e.to_string())?;
    let message = Message {
        token: record.token,
        workspace: Some(WorkspaceRequest::Cli(command.clone())),
        ..Message::default()
    };
    let mut line = serde_json::to_vec(&message).map_err(|e| e.to_string())?;
    line.push(b'\n');
    stream
        .write_all(&line)
        .map_err(|e| format!("Request outcome unknown: {e}"))?;
    let mut reply = String::new();
    BufReader::new(stream)
        .read_line(&mut reply)
        .map_err(|e| format!("Request outcome unknown: {e}"))?;
    serde_json::from_str(&reply).map(Some).map_err(|_| {
        "Desktop did not return a workspace reply; check its state and version before retrying."
            .into()
    })
}

fn unavailable_endpoint(kind: std::io::ErrorKind) -> bool {
    matches!(
        kind,
        std::io::ErrorKind::ConnectionRefused | std::io::ErrorKind::TimedOut
    )
}

fn owner_is_running(pid: u32) -> bool {
    use sysinfo::{Pid, ProcessRefreshKind, ProcessesToUpdate, System};

    let pid = Pid::from_u32(pid);
    let mut system = System::new();
    system.refresh_processes_specifics(ProcessesToUpdate::Some(&[pid]), ProcessRefreshKind::new());
    system.process(pid).is_some()
}

fn listen(path: &Path) -> std::io::Result<async_channel::Receiver<Incoming>> {
    let listener = TcpListener::bind(("127.0.0.1", 0))?;
    let port = listener.local_addr()?.port();
    let token = new_token();
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let body = serde_json::to_string(&InstanceRecord {
        port,
        token: token.clone(),
        pid: std::process::id(),
        cursors: true,
    })?;
    let temp = path.with_extension(format!("json.{}.tmp", std::process::id()));
    std::fs::write(&temp, body)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(&temp, std::fs::Permissions::from_mode(0o600))?;
    }
    std::fs::rename(&temp, path)?;

    let (tx, rx) = async_channel::unbounded();
    std::thread::Builder::new()
        .name("single-instance".into())
        .spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else { continue };
                let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
                let mut line = String::new();
                if BufReader::new(&stream).read_line(&mut line).is_err() {
                    continue;
                }
                let Ok(message) = serde_json::from_str::<Message>(&line) else {
                    continue;
                };
                if message.token != token {
                    continue;
                }
                if let Some(event) = message.cursor {
                    let _ = tx.send_blocking(Incoming::Cursor(event));
                    continue;
                }
                if let Some(request) = message.workspace {
                    let tx = tx.clone();
                    let _ = std::thread::Builder::new()
                        .name("workspace-op".into())
                        .spawn(move || match request {
                            WorkspaceRequest::Cli(command) => {
                                answer_workspace(stream, command, &tx);
                            }
                            WorkspaceRequest::Guarded(Operation::RenameGuarded(request)) => {
                                answer_guarded(
                                    stream,
                                    &tx,
                                    |reply| Incoming::GuardedRename { request, reply },
                                    RenameOutcome::Unavailable,
                                    RenameOutcome::Unknown,
                                );
                            }
                            WorkspaceRequest::Guarded(Operation::CreateGuarded(request)) => {
                                answer_guarded(
                                    stream,
                                    &tx,
                                    |reply| Incoming::GuardedCreate { request, reply },
                                    CreateOutcome::Unavailable,
                                    CreateOutcome::Unknown,
                                );
                            }
                        });
                    continue;
                }
                if let Some(op) = message.browser {
                    // An operation may wait (for the page, or for the user to
                    // pick an element): answered on a thread of its own.
                    let tx = tx.clone();
                    let _ =
                        std::thread::Builder::new()
                            .name("browser-op".into())
                            .spawn(move || {
                                answer_browser(
                                    stream,
                                    op,
                                    message.agent.unwrap_or_else(|| "default".into()),
                                    &tx,
                                )
                            });
                    continue;
                }
                let _ = stream.write_all(b"ok\n");
                if tx.send_blocking(Incoming::Open(message.request)).is_err() {
                    return;
                }
            }
        })?;
    Ok(rx)
}

fn answer_workspace(
    mut stream: TcpStream,
    command: WorkspaceCommand,
    tx: &async_channel::Sender<Incoming>,
) {
    let (reply, answer) = std::sync::mpsc::channel();
    let result = if tx
        .send_blocking(Incoming::Workspace { command, reply })
        .is_err()
    {
        Err("The app is closing".into())
    } else {
        answer
            .recv_timeout(Duration::from_secs(25))
            .unwrap_or_else(|_| {
                Err("Request outcome unknown; check the workspace before retrying".into())
            })
    };
    if let Ok(mut line) = serde_json::to_vec(&result) {
        line.push(b'\n');
        let _ = stream.write_all(&line);
    }
}

fn answer_guarded<T: Serialize>(
    mut stream: TcpStream,
    tx: &async_channel::Sender<Incoming>,
    incoming: impl FnOnce(std::sync::mpsc::Sender<T>) -> Incoming,
    unavailable: T,
    unknown: T,
) {
    let (reply, answer) = std::sync::mpsc::channel();
    let result = if tx.send_blocking(incoming(reply)).is_err() {
        unavailable
    } else {
        answer
            .recv_timeout(Duration::from_secs(25))
            .unwrap_or(unknown)
    };
    if let Ok(mut line) = serde_json::to_vec(&result) {
        line.push(b'\n');
        let _ = stream.write_all(&line);
    }
}

/// Hand `op` to the app and write its answer back as one JSON line.
fn answer_browser(
    mut stream: TcpStream,
    op: serde_json::Value,
    agent: String,
    tx: &async_channel::Sender<Incoming>,
) {
    let (reply, answer) = std::sync::mpsc::channel();
    let wait = gentle_core::browser::answer_within(&op);
    let answer = if tx
        .send_blocking(Incoming::Browser { op, agent, reply })
        .is_err()
    {
        gentle_core::browser::error("closed", "the app is closing")
    } else {
        answer.recv_timeout(wait).unwrap_or_else(|_| {
            gentle_core::browser::error("timeout", "the app didn't answer in time")
        })
    };
    let mut line = answer.to_string();
    line.push('\n');
    let _ = stream.write_all(line.as_bytes());
}

/// 128 random bits from the OS clock, pid and address-space layout; enough
/// to keep other local programs from steering the app by guessing.
fn new_token() -> String {
    use std::collections::hash_map::RandomState;
    use std::hash::{BuildHasher as _, Hasher as _};
    let mut out = String::new();
    for salt in 0..2u64 {
        let mut hasher = RandomState::new().build_hasher();
        hasher.write_u64(salt);
        hasher.write_u128(
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos(),
        );
        hasher.write_u32(std::process::id());
        out.push_str(&format!("{:016x}", hasher.finish()));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::{Incoming, OpenRequest, forward, listen};

    #[test]
    fn cursor_does_not_contact_an_older_app_that_would_treat_it_as_open() {
        let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
        listener.set_nonblocking(true).unwrap();
        let old = serde_json::from_value(serde_json::json!({
            "port":listener.local_addr().unwrap().port(), "pid":1, "token":"test"
        }))
        .unwrap();
        super::cursor_at(
            old,
            super::CursorEvent {
                agent: "a".into(),
                x: 0.,
                y: 0.,
                action: gentle_core::cursor::Action::Click,
            },
        );
        assert_eq!(
            listener.accept().unwrap_err().kind(),
            std::io::ErrorKind::WouldBlock
        );
    }

    #[test]
    fn cursor_requires_the_instance_token_and_never_opens_a_window() {
        use std::io::{Read as _, Write as _};

        let scratch = crate::TestDir::new();
        let path = scratch.0.join(super::INSTANCE_FILE);
        let rx = listen(&path).unwrap();
        let record = super::record(&path).unwrap();
        let event = super::CursorEvent {
            agent: "session-a".into(),
            x: -18.5,
            y: 30.,
            action: gentle_core::cursor::Action::Click,
        };
        let mut socket = std::net::TcpStream::connect(("127.0.0.1", record.port)).unwrap();
        writeln!(
            socket,
            "{}",
            serde_json::json!({"token":"wrong", "cursor":event})
        )
        .unwrap();
        let mut reply = String::new();
        socket.read_to_string(&mut reply).unwrap();
        assert!(reply.is_empty());
        assert!(rx.is_empty());

        super::cursor_at(record, event);
        // A subsequent acknowledged request fences the one-way event.
        assert!(forward(&path, &OpenRequest::default()));
        let Incoming::Cursor(event) = rx.try_recv().unwrap() else {
            panic!("expected cursor")
        };
        assert_eq!(event.agent, "session-a");
        assert_eq!((event.x, event.y), (-18.5, 30.));
        assert!(matches!(event.action, gentle_core::cursor::Action::Click));
        assert!(matches!(rx.recv_blocking(), Ok(Incoming::Open(_))));
        assert!(rx.is_empty());
    }

    #[test]
    fn stale_workspace_endpoint_can_be_refused_or_time_out() {
        use std::io::ErrorKind;

        assert!(super::unavailable_endpoint(ErrorKind::ConnectionRefused));
        assert!(super::unavailable_endpoint(ErrorKind::TimedOut));
        assert!(!super::unavailable_endpoint(ErrorKind::PermissionDenied));
        assert!(super::owner_is_running(std::process::id()));
    }

    #[test]
    fn guarded_workspace_rename_requires_the_instance_token() {
        use std::io::{Read as _, Write as _};

        use pi_rpc::workspace_ipc::{self, Rename, RenameOutcome};
        use serde_json::json;

        let scratch = crate::TestDir::new();
        let path = scratch.0.join(workspace_ipc::INSTANCE_FILE);
        let rx = listen(&path).unwrap();
        let port = super::record(&path).unwrap().port;
        let mut socket = std::net::TcpStream::connect(("127.0.0.1", port)).unwrap();
        socket
            .set_read_timeout(Some(std::time::Duration::from_secs(5)))
            .unwrap();
        writeln!(
            socket,
            "{}",
            json!({
                "token":"invalid-fixture-token",
                "workspace":{
                    "command":"rename_guarded", "name":"Before",
                    "root":"/synthetic/private", "newName":"After"
                }
            })
        )
        .unwrap();
        let mut reply = String::new();
        socket.read_to_string(&mut reply).unwrap();
        assert!(reply.is_empty());
        assert!(rx.is_empty());

        // With the correct token the listener accepts the operation, even
        // when the closed UI cannot act on it. No launch request is sent.
        drop(rx);
        assert_eq!(
            workspace_ipc::rename(
                &scratch.0,
                Rename {
                    name: "Before".into(),
                    root: "/synthetic/private".into(),
                    new_name: "After".into(),
                },
            ),
            RenameOutcome::Unavailable
        );
    }

    #[test]
    fn guarded_workspace_create_requires_the_token_and_waits_for_the_typed_selection() {
        use std::io::{Read as _, Write as _};

        use pi_rpc::workspace_ipc::{self, Create, CreateOutcome, SelectedWorkspace};
        use serde_json::json;

        let scratch = crate::TestDir::new();
        let path = scratch.0.join(workspace_ipc::INSTANCE_FILE);
        let rx = listen(&path).unwrap();
        let record = super::record(&path).unwrap();
        for (token, workspace) in [
            (
                "wrong-token",
                json!({"command":"create_guarded", "name":"New"}),
            ),
            (
                record.token.as_str(),
                json!({"command":"create_guarded", "name":"New", "root":"/wrong"}),
            ),
        ] {
            let mut socket = std::net::TcpStream::connect(("127.0.0.1", record.port)).unwrap();
            socket
                .set_read_timeout(Some(std::time::Duration::from_secs(5)))
                .unwrap();
            writeln!(socket, "{}", json!({"token":token,"workspace":workspace})).unwrap();
            let mut reply = String::new();
            socket.read_to_string(&mut reply).unwrap();
            assert!(reply.is_empty());
            assert!(rx.is_empty());
        }

        let root = "/synthetic/requested";
        let client = std::thread::spawn(move || {
            workspace_ipc::create(&scratch.0, Create::Folder { root: root.into() })
        });
        let selected = || {
            CreateOutcome::Selected(SelectedWorkspace {
                name: "Existing alias".into(),
                root: "/synthetic/actual".into(),
            })
        };
        match rx.recv_blocking().unwrap() {
            Incoming::GuardedCreate { request, reply } => {
                assert_eq!(request, Create::Folder { root: root.into() });
                reply.send(selected()).unwrap();
            }
            _ => panic!("expected guarded create, not CLI workspace or open"),
        }
        assert_eq!(client.join().unwrap(), selected());
        assert!(rx.is_empty());
    }

    #[test]
    fn workspace_request_waits_for_real_reply() {
        use gentle_core::workspace_commands::{Command, Output};
        let path = std::env::temp_dir()
            .join(format!("gs-workspace-ipc-test-{}", std::process::id()))
            .join("instance.json");
        let rx = listen(&path).unwrap();
        let client_path = path.clone();
        let client = std::thread::spawn(move || super::workspace_at(&client_path, &Command::List));
        match rx.recv_blocking().unwrap() {
            Incoming::Workspace { command, reply } => {
                assert_eq!(command, Command::List);
                reply.send(Ok(Output::Workspaces(Vec::new()))).unwrap();
            }
            _ => panic!("expected workspace request"),
        }
        assert_eq!(
            client.join().unwrap().unwrap(),
            Some(Ok(Output::Workspaces(Vec::new())))
        );
        std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }

    #[test]
    fn second_launch_is_forwarded_to_the_primary() {
        let path = std::env::temp_dir()
            .join(format!("gs-instance-test-{}", std::process::id()))
            .join("instance.json");
        let rx = listen(&path).expect("primary listens");
        let request = OpenRequest {
            folder: Some("/tmp".into()),
            prompt: Some("hola".into()),
            by_agent: true,
            ..Default::default()
        };
        assert!(forward(&path, &request), "a live primary accepts");
        match rx.recv_blocking().unwrap() {
            Incoming::Open(received) => assert_eq!(received, request),
            _ => panic!("an open request arrives as Open"),
        }

        // A record pointing at a dead listener means "become primary".
        std::fs::write(&path, r#"{"port":1,"token":"x","pid":1}"#).unwrap();
        assert!(!forward(&path, &request));
        std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }

    #[test]
    fn browser_tells_a_missing_record_from_an_app_that_does_not_answer() {
        let dir =
            std::env::temp_dir().join(format!("gs-browser-record-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("instance.json");
        let op = serde_json::json!({ "op": "tabs" });
        let wait = std::time::Duration::from_secs(1);

        let missing = super::browser_at(&path, &op, wait).unwrap_err();
        assert!(
            missing.contains("no Gentle Shell app is recorded at"),
            "{missing}"
        );
        assert!(missing.contains("GENTLE_SHELL_GPUI_DATA_DIR"), "{missing}");

        std::fs::write(&path, "not json").unwrap();
        let unreadable = super::browser_at(&path, &op, wait).unwrap_err();
        assert!(
            unreadable.starts_with("can't read the Gentle Shell app's record"),
            "{unreadable}"
        );

        std::fs::write(&path, r#"{"port":1,"token":"x","pid":1}"#).unwrap();
        let silent = super::browser_at(&path, &op, wait).unwrap_err();
        assert_eq!(silent, "the Gentle Shell app isn't running");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn commands_reach_the_app_that_started_their_agent_unless_told_otherwise() {
        use super::reached_record;
        let own = Some(std::path::PathBuf::from("own/instance.json"));
        let app = Some("app/instance.json".into());
        assert_eq!(
            reached_record(false, app.clone(), own.clone()),
            Some("app/instance.json".into())
        );
        // A data folder the user set for the command wins.
        assert_eq!(reached_record(true, app, own.clone()), own);
        assert_eq!(reached_record(false, Some("".into()), own.clone()), own);
        assert_eq!(reached_record(false, None, own.clone()), own);
    }
}
