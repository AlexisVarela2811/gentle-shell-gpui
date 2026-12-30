//! Gentle's tools for an agent that isn't Pi: an MCP server, which is this
//! translator. The agent starts `agent-rpc mcp` as a server on stdio, and that
//! is only a pipe to the translator, over this computer's loopback (the same
//! on every system) with a token that only the agent's private configuration
//! has. A command that the user allowed the agent can read that token, and so
//! call these tools: the token keeps out other programs, not the agent's own
//! commands. What the tools do is not here: [`Server::received`] gives each call,
//! and whoever runs it answers when it wants.

use std::collections::HashMap;
use std::io::{BufRead as _, BufReader, Read, Write};
use std::net::{Ipv4Addr, Shutdown, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context as _, Result};
use serde_json::{Value, json};
use subtle::ConstantTimeEq as _;

use super::kept::Kept;
use super::tools::{gentle, gentle_args};
use super::uuid;
use crate::remote::write_private;

/// The server's name, which the agents put before its tools'.
pub(super) const NAME: &str = "gentle";
const PORT: &str = "GENTLE_MCP_PORT";
const TOKEN: &str = "GENTLE_MCP_TOKEN";
/// The protocol's versions this speaks: the tools are the same in all.
const VERSIONS: [&str; 4] = ["2025-11-25", "2025-06-18", "2025-03-26", "2024-11-05"];
/// How long claude may wait for a tool: a review by the user takes up to 30
/// minutes.
const TOOL_TIMEOUT: Duration = Duration::from_secs(31 * 60);

const PARSE_ERROR: i64 = -32700;
const NO_SUCH_METHOD: i64 = -32601;
const INVALID_PARAMS: i64 = -32602;

/// How an agent starts the pipe.
#[derive(Clone)]
pub(super) struct Launch {
    pub command: PathBuf,
    pub env: [(&'static str, String); 2],
    /// The same, as claude's `--mcp-config` takes it.
    pub config: PathBuf,
}

impl Launch {
    pub const ARGS: [&str; 2] = ["agent-rpc", "mcp"];
}

/// What comes from the pipes.
pub(super) enum Event {
    Open { conn: u64, stream: Arc<TcpStream> },
    Line { conn: u64, record: Value },
    Closed { conn: u64 },
}

/// The card of a call, by what it shows; claude also tells its id.
#[derive(Clone)]
pub(super) struct Card {
    pub id: Option<String>,
    pub tool: String,
    pub args: Value,
}

/// How we answered the call of `card`.
pub(super) struct Given {
    pub card: Card,
    pub content: Value,
    pub details: Option<Value>,
    pub is_error: bool,
}

/// A request that waits for its answer.
pub(super) struct Call {
    conn: u64,
    id: Value,
    /// Of a call of one of our tools.
    pub card: Option<Card>,
    /// What its progress goes under, when the agent wants it, and how much
    /// was told.
    progress: Value,
    told: u64,
}

impl Call {
    pub fn is(&self, conn: u64, id: &Value) -> bool {
        self.conn == conn && self.id == *id
    }

    pub fn came_from(&self, conn: u64) -> bool {
        self.conn == conn
    }
}

/// What the server can't answer by itself.
pub(super) enum Request {
    /// The tools there are.
    Tools(Call),
    Call {
        call: Call,
        tool: String,
        args: Value,
    },
    /// The agent doesn't wait for this call any more.
    Cancelled { conn: u64, id: Value },
    /// Nor for any of this pipe's.
    Gone { conn: u64 },
}

pub(super) struct Server {
    /// None when it answers on our own stdout.
    pub launch: Option<Launch>,
    /// The answers whose cards don't have them yet.
    pub given: Vec<Given>,
    _kept: Option<Kept>,
    clients: HashMap<u64, Client>,
}

enum Client {
    Pipe(Arc<TcpStream>),
    Stdout,
}

impl Client {
    /// Writes `line` in one piece: that is what the other side reads.
    fn write(&mut self, line: &str) -> std::io::Result<()> {
        match self {
            Self::Pipe(stream) => (&**stream).write_all(line.as_bytes()),
            Self::Stdout => {
                let mut out = std::io::stdout().lock();
                out.write_all(line.as_bytes())?;
                out.flush()
            }
        }
    }
}

impl Server {
    /// Listens, and gives what comes to `input` until that says no. The
    /// configuration goes in `dir`.
    pub fn start(
        dir: &Path,
        input: impl Fn(Event) -> bool + Clone + Send + 'static,
    ) -> Result<Self> {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
            .context("Couldn't listen on this computer")?;
        let port = listener.local_addr()?.port().to_string();
        let token = uuid();
        let command = std::env::current_exe().context("Couldn't tell our own program")?;
        let env = [(PORT, port), (TOKEN, token.clone())];
        let vars: serde_json::Map<_, _> = env
            .iter()
            .map(|(name, value)| (name.to_string(), json!(value)))
            .collect();
        let config = json!({"mcpServers": {NAME: {"type": "stdio", "command": command,
            "args": Launch::ARGS, "env": vars, "timeout": TOOL_TIMEOUT.as_millis() as u64}}});
        let name = "mcp.json";
        let unwritten = || format!("Couldn't write in {}", dir.display());
        let kept = Kept::new(dir).with_context(unwritten)?;
        write_private(kept.dir(), name, config.to_string().as_bytes()).with_context(unwritten)?;
        let launch = Launch {
            command,
            env,
            config: kept.dir().join(name),
        };
        let server = Self {
            launch: Some(launch),
            given: Vec::new(),
            _kept: Some(kept),
            clients: HashMap::new(),
        };
        let thread = std::thread::Builder::new().name("agent-mcp".into());
        thread.spawn(move || {
            for (conn, stream) in (0..).zip(listener.incoming()) {
                let Ok(stream) = stream else {
                    // Too many files open, or a client that left already.
                    std::thread::sleep(Duration::from_millis(50));
                    continue;
                };
                #[cfg(windows)]
                keep(&stream);
                let (token, input) = (token.clone(), input.clone());
                std::thread::spawn(move || read(conn, stream, &token, &input));
            }
        })?;
        Ok(server)
    }

    /// For whoever started us, whose lines come to our stdin: they are the
    /// connection 0.
    pub fn on_stdout() -> Self {
        Self {
            launch: None,
            given: Vec::new(),
            _kept: None,
            clients: HashMap::from([(0, Client::Stdout)]),
        }
    }

    /// Takes in `event`, and answers what the protocol itself asks.
    pub fn received(&mut self, event: Event) -> Option<Request> {
        let (conn, record) = match event {
            Event::Open { conn, stream } => {
                self.clients.insert(conn, Client::Pipe(stream));
                return None;
            }
            Event::Closed { conn } => {
                self.clients.remove(&conn);
                return Some(Request::Gone { conn });
            }
            Event::Line { conn, record } => (conn, record),
        };
        let params = &record["params"];
        let mut call = Call {
            conn,
            id: record["id"].clone(),
            card: None,
            progress: params["_meta"]["progressToken"].clone(),
            told: 0,
        };
        let method = record["method"].as_str();
        if method == Some("notifications/cancelled") {
            let id = params["requestId"].clone();
            return Some(Request::Cancelled { conn, id });
        }
        if call.id.is_null() {
            if !record.is_object() {
                self.refuse(&call, PARSE_ERROR, "This isn't a JSON object");
            }
            // Any other notification asks for nothing.
            return None;
        }
        match method {
            Some("initialize") => {
                let asked = params["protocolVersion"].as_str();
                let version = VERSIONS.into_iter().find(|known| Some(*known) == asked);
                let result = json!({"protocolVersion": version.unwrap_or(VERSIONS[0]),
                    "capabilities": {"tools": {"listChanged": true}},
                    "serverInfo": {"name": NAME, "version": env!("CARGO_PKG_VERSION")}});
                self.result(&call, result);
            }
            Some("ping") => self.result(&call, json!({})),
            Some("tools/list") => return Some(Request::Tools(call)),
            Some("tools/call") => {
                let tool = params["name"].as_str().unwrap_or_default();
                let args = params["arguments"].clone();
                let id = params["_meta"]["claudecode/toolUseId"].as_str();
                call.card = gentle(tool).map(|shown| Card {
                    id: id.map(Into::into),
                    tool: shown.into(),
                    args: gentle_args(tool, &args),
                });
                let tool = tool.into();
                return Some(Request::Call { call, tool, args });
            }
            Some(method) => {
                let error = format!("There is no {method} here");
                self.refuse(&call, NO_SUCH_METHOD, &error);
            }
            // An answer: we ask nothing.
            None => {}
        }
        None
    }

    /// The tools, as MCP describes each.
    pub fn tools(&mut self, call: &Call, tools: Value) {
        self.result(call, json!({"tools": tools}));
    }

    /// The end of a tool call, with MCP's blocks: text, images.
    pub fn answer(&mut self, call: &Call, content: Value, is_error: bool) {
        self.answer_with(call, content, None, None, is_error);
    }

    /// The same, with the `details` only its card has, and a `note` only the
    /// model reads.
    pub fn answer_with(
        &mut self,
        call: &Call,
        content: Value,
        details: Option<Value>,
        note: Option<String>,
        is_error: bool,
    ) {
        let mut said = content.clone();
        if let (Some(said), Some(note)) = (said.as_array_mut(), note) {
            said.push(json!({"type": "text", "text": note}));
        }
        self.result(call, json!({"content": said, "isError": is_error}));
        // Without a launch nobody here has the cards.
        if let Some(card) = call.card.clone().filter(|_| self.launch.is_some()) {
            self.given.push(Given {
                card,
                content,
                details,
                is_error,
            });
        }
    }

    /// The agent has to ask for the tools again.
    pub fn tools_changed(&mut self) {
        let record = json!({"jsonrpc": "2.0", "method": "notifications/tools/list_changed"});
        let clients: Vec<_> = self.clients.keys().copied().collect();
        for conn in clients {
            self.send(conn, &record);
        }
    }

    pub fn no_such_tool(&mut self, call: &Call, tool: &str) {
        self.refuse(call, INVALID_PARAMS, &format!("There is no tool {tool}"));
    }

    /// How a call goes, when the agent wants to know: it also tells it that
    /// the call is alive.
    pub fn progress(&mut self, call: &mut Call, message: &str) {
        if call.progress.is_null() {
            return;
        }
        call.told += 1;
        let params = json!({"progressToken": call.progress, "progress": call.told,
            "message": message});
        let record = json!({"jsonrpc": "2.0", "method": "notifications/progress",
            "params": params});
        self.send(call.conn, &record);
    }

    fn result(&mut self, call: &Call, result: Value) {
        let record = json!({"jsonrpc": "2.0", "id": call.id, "result": result});
        self.send(call.conn, &record);
    }

    fn refuse(&mut self, call: &Call, code: i64, message: &str) {
        let error = json!({"code": code, "message": message});
        let record = json!({"jsonrpc": "2.0", "id": call.id, "error": error});
        self.send(call.conn, &record);
    }

    fn send(&mut self, conn: u64, record: &Value) {
        let Some(client) = self.clients.get_mut(&conn) else {
            return;
        };
        if client.write(&format!("{record}\n")).is_err() {
            if let Client::Pipe(stream) = client {
                let _ = stream.shutdown(Shutdown::Both);
            }
            self.clients.remove(&conn);
        }
    }
}

/// On Windows a process we start can get our sockets, and the pipe doesn't hear
/// that we closed one until the last process that has it ends. Rust promises
/// nothing of the sockets it accepts. This is the only handle of each: that of
/// a clone was seen to be given too, though Rust asks for the opposite.
#[cfg(windows)]
fn keep(stream: &TcpStream) {
    use std::os::windows::io::AsRawSocket as _;
    use windows::Win32::Foundation::{
        HANDLE, HANDLE_FLAG_INHERIT, HANDLE_FLAGS, SetHandleInformation,
    };
    let socket = HANDLE(stream.as_raw_socket() as *mut _);
    // SAFETY: the socket is open while `stream` is borrowed.
    let _ = unsafe { SetHandleInformation(socket, HANDLE_FLAG_INHERIT.0, HANDLE_FLAGS(0)) };
}

/// Reads one pipe, once it has shown the token.
fn read(conn: u64, stream: TcpStream, token: &str, input: &impl Fn(Event) -> bool) {
    // Both ways through the same handle: on Windows a clone has timeouts of its
    // own.
    let stream = Arc::new(stream);
    let mut lines = BufReader::new(&*stream);
    let mut open = || -> std::io::Result<_> {
        stream.set_nodelay(true)?;
        stream.set_read_timeout(Some(Duration::from_secs(5)))?;
        // The translator does nothing else while it writes.
        stream.set_write_timeout(Some(Duration::from_secs(5)))?;
        let mut shown = Vec::new();
        let most = token.len() as u64 + 1;
        lines.by_ref().take(most).read_until(b'\n', &mut shown)?;
        stream.set_read_timeout(None)?;
        Ok(shown)
    };
    let Ok(shown) = open() else {
        return;
    };
    let shown = shown.strip_suffix(b"\n").unwrap_or_default();
    if !bool::from(shown.ct_eq(token.as_bytes())) {
        return;
    }
    let opened = Event::Open {
        conn,
        stream: stream.clone(),
    };
    if !input(opened) {
        return;
    }
    for line in lines.split(b'\n').map_while(Result::ok) {
        if line.iter().all(u8::is_ascii_whitespace) {
            continue;
        }
        let record = serde_json::from_slice(&line).unwrap_or_default();
        if !input(Event::Line { conn, record }) {
            return;
        }
    }
    input(Event::Closed { conn });
}

/// `agent-rpc mcp`: passes lines both ways until either side ends.
pub(super) fn pipe() -> Result<()> {
    let var = |name| std::env::var(name).with_context(|| format!("{name} isn't set"));
    let port: u16 = var(PORT)?.parse().context("GENTLE_MCP_PORT isn't a port")?;
    let mut stream = TcpStream::connect((Ipv4Addr::LOCALHOST, port))
        .context("The session these tools are of has ended")?;
    stream.set_nodelay(true)?;
    writeln!(stream, "{}", var(TOKEN)?)?;
    let mut up = stream.try_clone()?;
    std::thread::spawn(move || {
        let _ = pass(&mut std::io::stdin().lock(), &mut up);
        let _ = up.shutdown(Shutdown::Both);
        // On Windows that doesn't wake who reads it below, until the session
        // closes its end: and the session may be waiting for the agent, which
        // waits for us.
        std::process::exit(0);
    });
    // However it ends, there is nothing left to pass.
    let _ = pass(&mut stream, &mut std::io::stdout().lock());
    Ok(())
}

/// Each piece goes on as it comes.
fn pass(from: &mut impl Read, to: &mut impl Write) -> std::io::Result<()> {
    let mut piece = [0; 16 * 1024];
    loop {
        let read = match from.read(&mut piece) {
            Ok(0) => return Ok(()),
            Ok(read) => read,
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(error) => return Err(error),
        };
        to.write_all(&piece[..read])?;
        to.flush()?;
    }
}
