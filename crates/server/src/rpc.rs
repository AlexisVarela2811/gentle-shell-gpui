//! `gentle-shell-server rpc <session>`: one of this machine's sessions in
//! Pi's own RPC protocol (the JSONL of `gentle-shell --mode rpc`) on stdin
//! and stdout, for a terminal or a script, over SSH too
//! (`ssh HOST gentle-shell-server rpc <session>`). It is one more
//! attachment of the session, like a Desktop tab: it never starts an agent
//! and never opens the session's file.
//!
//! - In: each line is a Pi command, sent as the relay's `request`; its
//!   response comes back with the command's own `id` (none when it had
//!   none). An `extension_ui_response` is the relay's `answer`. A line that
//!   isn't a JSON object gets Pi's parse error, and the bridge goes on.
//! - Out: the agent's records as it writes them. The questions open when
//!   it attaches come first, as `extension_ui_request` records, and so do
//!   those of the agent that wakes a hibernated session; the conversation
//!   doesn't (a client asks with `get_messages`). A question another client
//!   answered is not announced: Pi has no record for it.
//! - Its input ending detaches once the commands sent have their
//!   responses; SIGINT or SIGTERM detach at once. Either way it exits with
//!   0 and the agent runs on. A session that ends (closed, its agent
//!   stopped, the server stopped) ends it with a message on stderr, and
//!   attaching to one whose last turn a server's stop cut says so there.

use std::collections::HashMap;
use std::io::{BufRead as _, Write as _};
use std::sync::mpsc;

use anyhow::{Context as _, Result, anyhow, bail};
use pi_rpc::remote::{Connection, relay};
use serde_json::{Value, json};

use crate::bridge;
use crate::paths::Paths;
use crate::service;

/// What the bridge acts on, in order.
enum Input {
    /// One line of stdin, its LF included.
    Line(Vec<u8>),
    /// Stdin ended.
    Eof,
    /// SIGINT or SIGTERM came (Unix): detach at once.
    #[cfg_attr(not(unix), allow(dead_code))]
    Stop,
    /// A message from the server.
    Relay(Value),
    /// The connection to the server closed.
    Closed,
}

pub fn rpc(paths: &Paths, session: &str) -> Result<()> {
    let connection = service::join(bridge::reach(paths)?)?;
    connection.send(&relay::attach(session))?;
    let incoming = connection.incoming();
    let questions = loop {
        let message = incoming
            .recv_blocking()
            .map_err(|_| anyhow!("the server closed the connection"))?;
        match message["type"].as_str() {
            Some("snapshot") if message["session"] == session => {
                // Pi has no record for it, so not on stdout.
                if message["interrupted"] == true {
                    eprintln!(
                        "gentle-shell-server: this session's last turn was interrupted: its \
                         server stopped. Nothing of it runs again until you ask."
                    );
                }
                break open_questions(&message);
            }
            Some("error") if message["session"] == session => bail!(
                "session {session}: {}",
                message["message"].as_str().unwrap_or("refused")
            ),
            _ => {}
        }
    };

    let (sent, inputs) = mpsc::channel();
    on_interrupt(sent.clone())?;
    let to_main = sent.clone();
    std::thread::spawn(move || {
        let mut stdin = std::io::stdin().lock();
        loop {
            let mut line = Vec::new();
            match stdin.read_until(b'\n', &mut line) {
                Ok(0) | Err(_) => break,
                Ok(_) => {
                    if to_main.send(Input::Line(line)).is_err() {
                        return;
                    }
                }
            }
        }
        let _ = to_main.send(Input::Eof);
    });
    std::thread::spawn(move || {
        while let Ok(message) = incoming.recv_blocking() {
            if sent.send(Input::Relay(message)).is_err() {
                return;
            }
        }
        let _ = sent.send(Input::Closed);
    });

    let mut bridge = Bridge {
        session: session.to_string(),
        connection,
        pending: HashMap::new(),
        numbered: 0,
        out: std::io::stdout().lock(),
    };
    let mut ending = false;
    let mut detaching = false;
    let mut stop = false;
    for question in &questions {
        stop |= !bridge.emit(question);
    }
    for input in inputs {
        match input {
            Input::Line(_) if ending => {}
            Input::Line(line) => {
                if let Some(reply) = bridge.command(&line)? {
                    stop |= !bridge.emit(&reply);
                }
            }
            Input::Eof => ending = true,
            Input::Stop => stop = true,
            // The session hibernated and woke: its new agent's questions.
            Input::Relay(message)
                if message["type"] == "snapshot" && message["session"] == session =>
            {
                for question in &open_questions(&message) {
                    stop |= !bridge.emit(question);
                }
            }
            Input::Relay(message) => match bridge.relay(&message) {
                Relayed::Line(record) => stop |= !bridge.emit(&record),
                Relayed::Nothing => {}
                Relayed::Detached(_) if detaching => return Ok(()),
                Relayed::Detached(reason) => bail!("session {session} ended: {reason}"),
            },
            Input::Closed if detaching => return Ok(()),
            Input::Closed => bail!("the server closed the connection"),
        }
        if stop {
            // Responses still to come have no one to go to.
            ending = true;
            bridge.pending.clear();
        }
        if ending && bridge.pending.is_empty() && !detaching {
            detaching = true;
            bridge.send(&relay::detach(session))?;
        }
    }
    Ok(())
}

/// What a message from the server makes.
enum Relayed {
    /// A record for stdout.
    Line(Value),
    Nothing,
    /// The session let go of this attachment, and why.
    Detached(String),
}

struct Bridge {
    session: String,
    connection: Connection,
    /// The relay id of each command sent and not yet answered: the
    /// client's own `id` (none when it gave none) and the command's type.
    pending: HashMap<String, (Option<Value>, String)>,
    /// The relay ids handed out so far.
    numbered: u64,
    out: std::io::StdoutLock<'static>,
}

impl Bridge {
    /// Act on one line of stdin: a command or an answer goes to the server;
    /// what to write back at once, for a line that isn't a command.
    fn command(&mut self, line: &[u8]) -> Result<Option<Value>> {
        let line = line.strip_suffix(b"\n").unwrap_or(line);
        let line = line.strip_suffix(b"\r").unwrap_or(line);
        if line.iter().all(u8::is_ascii_whitespace) {
            return Ok(None);
        }
        let command = match serde_json::from_slice::<Value>(line) {
            Ok(command) if command.is_object() => command,
            Ok(_) => return Ok(Some(parse_error("a command is a JSON object"))),
            Err(error) => return Ok(Some(parse_error(&error.to_string()))),
        };
        if command["type"] == "extension_ui_response" {
            // The relay takes one of the three; the others are null.
            self.send(&json!({
                "type": "answer",
                "session": self.session,
                "id": command["id"],
                "value": command["value"],
                "confirmed": command["confirmed"],
                "cancelled": command["cancelled"],
            }))?;
            return Ok(None);
        }
        self.numbered += 1;
        let ours = format!("rpc-{}", self.numbered);
        let kind = command["type"].as_str().unwrap_or_default().to_string();
        self.pending
            .insert(ours.clone(), (command.get("id").cloned(), kind));
        self.send(&relay::request(&self.session, &ours, command))?;
        Ok(None)
    }

    /// What `message` from the server makes for stdout.
    fn relay(&mut self, message: &Value) -> Relayed {
        let ours = message["session"] == self.session.as_str();
        match message["type"].as_str() {
            Some("event") if ours => Relayed::Line(message["record"].clone()),
            Some("response") if ours => {
                let id = message["id"].as_str().unwrap_or_default();
                match self.pending.remove(id) {
                    Some((client, _)) => Relayed::Line(with_id(message["record"].clone(), client)),
                    None => Relayed::Nothing,
                }
            }
            Some("detached") if ours => Relayed::Detached(
                message["reason"]
                    .as_str()
                    .unwrap_or("the server let go of it")
                    .to_string(),
            ),
            Some("error") => {
                let reason = message["message"].as_str().unwrap_or("refused");
                let id = message["id"].as_str().unwrap_or_default();
                match self.pending.remove(id) {
                    Some((client, kind)) => Relayed::Line(with_id(
                        json!({"type": "response", "command": kind, "success": false,
                            "error": reason}),
                        client,
                    )),
                    None => {
                        // An answer refused, or a detach after the session
                        // let go: no Pi record says so.
                        eprintln!("gentle-shell-server: {reason}");
                        Relayed::Nothing
                    }
                }
            }
            _ => Relayed::Nothing,
        }
    }

    fn send(&self, message: &Value) -> Result<()> {
        self.connection
            .send(message)
            .context("the server closed the connection")
    }

    /// Write `record` as one line of stdout; `false` once stdout is closed.
    fn emit(&mut self, record: &Value) -> bool {
        writeln!(self.out, "{record}")
            .and_then(|()| self.out.flush())
            .is_ok()
    }
}

/// The open questions a `snapshot` carries.
fn open_questions(snapshot: &Value) -> Vec<Value> {
    snapshot["questions"]
        .as_array()
        .cloned()
        .unwrap_or_default()
}

/// Pi's answer to a line that isn't a command.
fn parse_error(why: &str) -> Value {
    json!({"type": "response", "command": "parse", "success": false,
        "error": format!("Failed to parse command: {why}")})
}

/// `record` with the client's `id`, or with none when it gave none.
fn with_id(mut record: Value, id: Option<Value>) -> Value {
    match id {
        Some(id) => record["id"] = id,
        None => {
            if let Some(record) = record.as_object_mut() {
                record.remove("id");
            }
        }
    }
    record
}

/// SIGINT and SIGTERM stop the bridge ([`Input::Stop`]); a second one ends
/// it at once. A handler may only do what is safe in a signal, so it writes
/// one byte to a socket a thread waits on.
#[cfg(unix)]
fn on_interrupt(sent: mpsc::Sender<Input>) -> Result<()> {
    use std::ffi::c_int;
    use std::io::Read as _;
    use std::os::fd::IntoRawFd as _;
    use std::sync::atomic::{AtomicI32, Ordering};

    const SIGINT: c_int = 2;
    const SIGTERM: c_int = 15;
    static WAKE: AtomicI32 = AtomicI32::new(-1);
    unsafe extern "C" {
        fn signal(signum: c_int, handler: usize) -> usize;
        fn write(fd: c_int, buf: *const std::ffi::c_void, count: usize) -> isize;
    }
    extern "C" fn wake(_: c_int) {
        let byte = 1u8;
        // SAFETY: `write` is async-signal-safe, and the socket stays open
        // for as long as the process runs.
        unsafe {
            write(WAKE.load(Ordering::Relaxed), (&raw const byte).cast(), 1);
        }
    }

    let (mut woken, waker) = std::os::unix::net::UnixStream::pair()?;
    WAKE.store(waker.into_raw_fd(), Ordering::Relaxed);
    for signum in [SIGINT, SIGTERM] {
        // SAFETY: `wake` only writes one byte, see above.
        unsafe {
            signal(signum, wake as extern "C" fn(c_int) as usize);
        }
    }
    std::thread::spawn(move || {
        let mut byte = [0u8];
        if woken.read_exact(&mut byte).is_ok() {
            let _ = sent.send(Input::Stop);
        }
        if woken.read_exact(&mut byte).is_ok() {
            std::process::exit(1);
        }
    });
    Ok(())
}

/// On Windows Ctrl+C ends the process; the server sees its connection
/// close and lets go of the session, which runs on.
#[cfg(not(unix))]
fn on_interrupt(_sent: mpsc::Sender<Input>) -> Result<()> {
    Ok(())
}
