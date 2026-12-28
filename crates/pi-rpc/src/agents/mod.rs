//! The translator: `agent-rpc AGENT --mode rpc`, a process that looks like
//! `gentle-shell --mode rpc` to whoever starts it and drives the user's own,
//! unmodified agent program. The app's and the server's binaries both run it.
//!
//! `pi` tells what happens in Pi's records and `log` keeps it in Pi's session
//! format; `host` runs the process and answers Pi's commands. What differs
//! between agents is behind [`Agent`].

mod claude;
mod desktop;
mod host;
mod log;
mod pi;
mod questions;
mod subagents;
mod tools;

use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::{ChildStdin, Command};

use gentle_core::profiles::THINKING_LEVELS;
use serde_json::{Map, Value, json};

use pi::Pi;

const USAGE: &str = "usage: agent-rpc claude --mode rpc (--sessions DIR | --session FILE) \
[--program FILE] [--mcp-config FILE] [--settings FILE] [--plugin-dir DIR] \
[--append-system-prompt-file FILE], or agent-rpc claude --version";

/// What the launcher asked for.
#[derive(Default, Clone)]
struct Options {
    /// The agent's program; found on the PATH when not given.
    program: Option<PathBuf>,
    /// Where new sessions are kept.
    sessions: Option<PathBuf>,
    /// The session to go on with.
    session: Option<PathBuf>,
    // The contained harness.
    mcp_config: Option<PathBuf>,
    settings: Option<PathBuf>,
    plugin_dir: Option<PathBuf>,
    system_prompt: Option<PathBuf>,
    version: bool,
}

/// Runs `agent-rpc` with the arguments after that word; the exit code.
/// 2: it was started wrong. 1: the agent couldn't start or died, with the
/// reason on stderr. 0: whoever started it closed its input.
pub fn run(args: Vec<String>) -> i32 {
    let options = match parse(args) {
        Ok(options) => options,
        Err(error) => {
            eprintln!("agent-rpc: {error}");
            return 2;
        }
    };
    let ended = if options.version {
        version(&options).map(|()| 0)
    } else {
        host::run(options)
    };
    ended.unwrap_or_else(|error| {
        eprintln!("agent-rpc: {error:#}");
        1
    })
}

fn parse(args: Vec<String>) -> Result<Options, String> {
    let mut args = args.into_iter();
    match args.next().as_deref() {
        Some("claude") => {}
        Some(other) => return Err(format!("unknown agent {other:?}; {USAGE}")),
        None => return Err(USAGE.into()),
    }
    let mut options = Options::default();
    while let Some(name) = args.next() {
        let slot = match name.as_str() {
            "--version" => {
                options.version = true;
                continue;
            }
            "--mode" => {
                if args.next().as_deref() != Some("rpc") {
                    return Err("--mode takes rpc".into());
                }
                continue;
            }
            "--program" => &mut options.program,
            "--sessions" => &mut options.sessions,
            "--session" => &mut options.session,
            "--mcp-config" => &mut options.mcp_config,
            "--settings" => &mut options.settings,
            "--plugin-dir" => &mut options.plugin_dir,
            "--append-system-prompt-file" => &mut options.system_prompt,
            _ => return Err(format!("unknown option {name}")),
        };
        let value = args.next().ok_or(format!("{name} needs a value"))?;
        *slot = Some(value.into());
    }
    if options.version || options.sessions.is_some() || options.session.is_some() {
        Ok(options)
    } else {
        Err("--sessions DIR or --session FILE is needed".into())
    }
}

/// Prints the version of the agent's program.
fn version(options: &Options) -> anyhow::Result<()> {
    let program = claude::program(options)?;
    let mut command = crate::command(&program);
    command.arg("--version").stdin(std::process::Stdio::null());
    match crate::output_within(&mut command, std::time::Duration::from_secs(20)) {
        Some((true, version)) => {
            print!("{version}");
            Ok(())
        }
        _ => anyhow::bail!("{} doesn't say its version", program.display()),
    }
}

// ── What both sides speak ─────────────────────────────────────────────────

/// An agent program that talks in JSON lines on its stdin and stdout. It is
/// told what the user wants, and tells [`Pi`] what happens.
///
/// A call with a [`Reply`] is answered once, now or when the program has.
trait Agent {
    /// Its name, for the user.
    fn name(&self) -> &'static str;

    /// How to start it in `cwd` with the conversation of `pi.log`: a new one,
    /// or the one its `native` id names.
    fn command(&mut self, cwd: &Path, pi: &mut Pi) -> anyhow::Result<Command>;

    /// It just started: the first things to tell and ask it. Once it has
    /// answered them, `pi.ready` is set; nothing below is called before.
    fn started(&mut self, pi: &mut Pi, link: &mut Link);

    /// A line it wrote. The next message for it, when a turn ended and one
    /// was queued.
    fn received(&mut self, record: &Value, pi: &mut Pi, link: &mut Link) -> Option<Message>;

    /// Starts a turn. `pi` has shown the message already.
    fn prompt(&mut self, message: &Message, link: &mut Link);

    /// Gives it a message while it works, to take in when it can: then it
    /// calls `pi.delivered`. False when it can't, and the message waits for
    /// the end of the turn.
    fn steer(&mut self, message: &Message, link: &mut Link) -> bool;

    /// Asks for the steering message `id` back; ends in `pi.withdrawn`.
    fn withdraw(&mut self, id: &str, link: &mut Link);

    /// Stops what it does; ends in `pi.turn_over` or the compaction's end.
    fn interrupt(&mut self, link: &mut Link);

    fn compact(&mut self, instructions: &str, reply: Reply, link: &mut Link);

    fn set_model(&mut self, id: &str, reply: Reply, link: &mut Link);

    fn set_effort(&mut self, level: &str, reply: Reply, link: &mut Link);

    /// `mode` in Gentle Shell's names (`normal`, `auto`, `yolo`, `super-yolo`).
    fn set_mode(&mut self, mode: &str, reply: Reply, link: &mut Link);

    fn stop_subagent(&mut self, id: &str, reply: Reply, link: &mut Link);

    /// The user answered the dialog `pi.ask` gave the id `dialog`.
    fn answered(&mut self, dialog: &str, answer: Answer, pi: &mut Pi, link: &mut Link);

    /// Why it died, when it said so on stdout.
    fn last_error(&self) -> Option<&str>;
}

/// The way to the agent's stdin.
struct Link(ChildStdin);

impl Link {
    /// Writes one line. A failure is left alone: the program is gone then,
    /// and the end of its output says so.
    fn send(&mut self, record: &Value) {
        let _ = writeln!(self.0, "{record}").and_then(|()| self.0.flush());
    }
}

/// Something the user says to the agent.
struct Message {
    /// A UUID, by which the agent names it back.
    id: String,
    text: String,
    images: Vec<Image>,
}

/// An image, its bytes in base64.
struct Image {
    data: String,
    mime: String,
}

/// Who waits for an answer.
enum Reply {
    /// One of Pi's commands.
    Rpc { id: Value, command: String },
    /// A Desktop RPC request; `code` is its error's.
    Desktop { id: Value, code: &'static str },
}

enum Dialog {
    Select {
        title: String,
        options: Vec<String>,
    },
    Input {
        title: String,
        placeholder: &'static str,
    },
}

enum Answer {
    Value(String),
    Cancelled,
}

/// A model the agent offers.
struct Model {
    id: String,
    name: String,
    /// The efforts it takes, as Pi names them; none for a model without.
    efforts: Vec<String>,
}

impl Model {
    /// One the agent uses without listing it.
    fn unlisted(id: &str) -> Self {
        Self {
            id: id.into(),
            name: id.into(),
            efforts: Vec::new(),
        }
    }

    fn info(&self, provider: &str) -> Value {
        let efforts: Map<String, Value> = THINKING_LEVELS
            .iter()
            .map(|level| {
                let takes = self.efforts.iter().any(|effort| effort == level);
                (
                    level.to_string(),
                    if takes { json!(level) } else { Value::Null },
                )
            })
            .collect();
        json!({"id": self.id, "provider": provider, "name": self.name,
            "reasoning": !self.efforts.is_empty(), "thinkingLevelMap": efforts,
            "input": ["text", "image"]})
    }
}

fn now_ms() -> i64 {
    let since = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH);
    since.unwrap_or_default().as_millis() as i64
}

/// A random UUID (version 4).
fn uuid() -> String {
    let mut bytes = [0u8; 16];
    ring::rand::SecureRandom::fill(&ring::rand::SystemRandom::new(), &mut bytes)
        .expect("the system gives random numbers");
    bytes[6] = bytes[6] & 0x0f | 0x40;
    bytes[8] = bytes[8] & 0x3f | 0x80;
    let hex: String = bytes.iter().map(|byte| format!("{byte:02x}")).collect();
    let parts = [
        &hex[..8],
        &hex[8..12],
        &hex[12..16],
        &hex[16..20],
        &hex[20..],
    ];
    parts.join("-")
}
