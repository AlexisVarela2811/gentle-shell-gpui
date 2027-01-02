//! The translator: `agent-rpc AGENT --mode rpc`, a process that looks like
//! `gentle-shell --mode rpc` to whoever starts it and drives the user's own,
//! unmodified agent program. The app's and the server's binaries both run it.
//!
//! `pi` tells what happens in Pi's records and `log` keeps it in Pi's session
//! format; `host` runs the process and answers Pi's commands. What differs
//! between agents is behind [`Agent`].
//!
//! Gentle's own tools reach the agent through `mcp`, whose other end the agent
//! starts as `agent-rpc mcp`. One of them runs other agents (`children`), each
//! with one of Pi's definitions (`roles`); gentle_ui, Gentle Design and the
//! questions run in a Node process (`tools_host`). `models` only says what an
//! agent offers, and `login` signs in to it and installs it. A Gentle Shell session, which has no
//! translator, gets the same from `engine`, and the reviews that Claude does
//! for it from `reviewer`.

mod agy;
mod children;
mod claude;
mod desktop;
mod engine;
pub mod grants;
mod guard;
mod handover;
mod host;
mod jobs;
mod kept;
mod link;
mod log;
mod login;
mod mcp;
mod models;
mod pi;
mod profile;
mod questions;
mod reviewer;
mod roles;
mod sessions;
mod shell;
mod subagents;
mod tools;
mod tools_host;
mod trust;
mod workflow;

pub use log::last_agent;
pub use login::changed as sign_in_changed;
pub use models::{Refused, offered, translator};
pub use profile::starting_model;
pub(crate) use shell::bash;

use std::path::{Path, PathBuf};
use std::process::Command;

use gentle_core::profiles::THINKING_LEVELS;
use gentle_core::tools::summarize;
use serde_json::{Map, Value, json};

use crate::desktop_rpc::PermissionMode;
use crate::harness::Harness;
use children::Waits;
use link::Link;
use pi::Pi;
use roles::Tools;

const USAGE: &str = "usage: agent-rpc claude|agy --mode rpc (--sessions DIR | --session FILE) \
[--harness ROOT] [--program FILE], or agent-rpc claude|agy --version, or agent-rpc claude|agy --models|--login|--install --harness ROOT; in place of the harness's: \
claude [--mcp-config FILE] [--settings FILE] [--plugin-dir DIR] [--append-system-prompt-file FILE], \
agy [--gemini-dir DIR] [--app-data-dir DIR]; for one that run_agent starts: --role-prompt FILE \
[--role-tools NAME,...] [--model ID] [--effort LEVEL] [--permission-mode MODE]; for the agents \
of a Gentle Shell session: agent-rpc gentle-shell --mode rpc --sessions DIR [--harness ROOT]";

/// The agents there are.
const AGENTS: [&Spec; 2] = [&claude::SPEC, &agy::SPEC];

/// What is known of an agent before it runs.
struct Spec {
    /// Its word in `agent-rpc` and in the session files.
    kind: &'static str,
    /// Its name, for the user.
    name: &'static str,
    /// Who its models come through, as the user's profiles and the session
    /// files name it: never a provider of Gentle Shell's, which would go on
    /// with the user's API key.
    provider: &'static str,
    /// Its program, and what to do when there is none.
    program: &'static str,
    install: &'static str,
    /// Whether a folder has settings of its own that this agent would load.
    has_project_settings: fn(&Path) -> bool,
    /// It can start without them. One that can't doesn't start in a folder
    /// that has them and isn't trusted.
    leaves_settings_out: bool,
    new: fn(Options) -> Box<dyn Agent>,
}

/// What the launcher asked for.
#[derive(Clone)]
struct Options {
    spec: &'static Spec,
    /// The agent's program; found on the PATH when not given.
    program: Option<PathBuf>,
    /// Where new sessions are kept.
    sessions: Option<PathBuf>,
    /// The session to go on with.
    session: Option<PathBuf>,
    /// The folder of the contained harness, which gives the paths below that
    /// aren't here.
    harness: Option<PathBuf>,
    /// The project's own settings load: the user trusts its folder.
    project_settings: bool,
    /// The instructions of its role, which make it an agent that `run_agent`
    /// started: it has none of Gentle's tools, so it starts no other.
    role_prompt: Option<PathBuf>,
    /// The tools of the role; any other is refused.
    role_tools: Tools,
    /// What a new session starts with.
    model: Option<String>,
    effort: Option<String>,
    mode: Option<String>,
    waits: Waits,
    /// How the agent starts the server of Gentle's tools, when it has them.
    gentle: Option<mcp::Launch>,
    // For claude.
    mcp_config: Option<PathBuf>,
    settings: Option<PathBuf>,
    plugin_dir: Option<PathBuf>,
    /// Engram's plugin and the Engram it runs. A role has none: it isn't who
    /// talks with the user.
    engram_plugin: Option<PathBuf>,
    engram: Option<PathBuf>,
    system_prompt: Option<PathBuf>,
    // For agy.
    gemini_dir: Option<PathBuf>,
    /// Relative to `gemini_dir`.
    app_data_dir: Option<PathBuf>,
    version: bool,
    /// Only say which models there are.
    models: bool,
    /// Only sign in to it, or get its program.
    login: bool,
    install: bool,
}

/// Nobody is signed in to the agent.
#[derive(Debug)]
struct NotSignedIn {
    name: &'static str,
    /// What signs in from a terminal, for the apps that only know that.
    command: String,
}

impl std::fmt::Display for NotSignedIn {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let name = self.name;
        write!(
            f,
            "{name} isn't signed in. Sign in, then send your message again."
        )
    }
}

impl std::error::Error for NotSignedIn {}

impl Options {
    fn new(spec: &'static Spec) -> Self {
        Self {
            spec,
            program: None,
            sessions: None,
            session: None,
            harness: None,
            project_settings: false,
            role_prompt: None,
            role_tools: None,
            model: None,
            effort: None,
            mode: None,
            waits: Waits::default(),
            gentle: None,
            mcp_config: None,
            settings: None,
            plugin_dir: None,
            engram_plugin: None,
            engram: None,
            system_prompt: None,
            gemini_dir: None,
            app_data_dir: None,
            version: false,
            models: false,
            login: false,
            install: false,
        }
    }

    /// Whether its role may use the tool that Pi names `name` and the agent
    /// `raw`; `is_engrams`: it is of the user's memory, by its server.
    fn allows(&self, name: &str, raw: &str, is_engrams: bool) -> bool {
        let Some(tools) = &self.role_tools else {
            // An agent that `run_agent` started starts no other.
            return self.role_prompt.is_none() || name != tools::RUN;
        };
        // A server's can have the name of one of the agent's own.
        let of_server = raw.starts_with("mcp_") || raw == "call_mcp_tool";
        tools.iter().any(|tool| match tool.as_str() {
            "mcp" => raw.contains("mcp"),
            // One of a server, or all of its.
            given if given.starts_with("mcp__") => {
                let rest = raw.strip_prefix(given);
                rest.is_some_and(|rest| rest.is_empty() || rest.starts_with("__"))
            }
            tool if tool.starts_with("mem_") => tool == name && is_engrams,
            tool => tool == name && !of_server,
        })
    }

    /// Whether it is a role of a `super-yolo` session, by the mode it was
    /// started with: where the agent can't be left without asking, we answer
    /// for the user.
    fn is_super_yolo_role(&self) -> bool {
        self.role_prompt.is_some() && self.mode.as_deref() == Some(SUPER_YOLO)
    }

    /// Sets one of the options that aren't a path.
    fn set(&mut self, name: &str, value: String) -> Result<(), String> {
        match name {
            "--role-tools" => {
                let names = value.split(',').filter(|name| !name.is_empty());
                self.role_tools = Some(names.map(String::from).collect());
            }
            "--model" => self.model = Some(value),
            "--effort" => self.effort = Some(value),
            "--permission-mode" => {
                let mode = value.parse::<PermissionMode>();
                mode.map_err(|_| format!("there is no permission mode {value:?}"))?;
                self.mode = Some(value);
            }
            // `RUN,WAIT[,START[,STOP]]`, for the tests, which can't wait as
            // long.
            _ => {
                let ms = |text: &str| text.parse().ok().map(std::time::Duration::from_millis);
                let given: Option<Vec<_>> = value.split(',').map(ms).collect();
                let usual = Waits::default();
                self.waits = match given.as_deref() {
                    Some(&[run, wait, ref rest @ ..]) if rest.len() <= 2 => Waits {
                        run,
                        wait,
                        start: rest.first().copied().unwrap_or(usual.start),
                        stop: rest.get(1).copied().unwrap_or(usual.stop),
                    },
                    _ => return Err("--wait-ms takes RUN,WAIT[,START[,STOP]]".into()),
                };
            }
        }
        Ok(())
    }

    /// Takes the paths that weren't given from `harness`.
    fn fill(&mut self, harness: Harness) {
        self.mcp_config.get_or_insert(harness.claude_mcp);
        self.settings.get_or_insert(match self.role_prompt {
            Some(_) => harness.claude_role_settings,
            None => harness.claude_settings,
        });
        self.plugin_dir.get_or_insert(harness.claude_plugin);
        if self.role_prompt.is_none() {
            self.engram_plugin = harness.claude_engram;
            self.engram = harness.engram;
        }
        self.system_prompt.get_or_insert(harness.claude_prompt);
        // Its data folder is relative to its own `gemini`, no other.
        if self.gemini_dir.is_none() {
            self.gemini_dir = Some(harness.gemini);
            let data = harness.gemini_app_data.into();
            self.app_data_dir.get_or_insert(data);
        }
    }

    /// The user's own program, or the one given.
    fn program(&self) -> anyhow::Result<PathBuf> {
        if let Some(program) = &self.program {
            return Ok(program.clone());
        }
        let Spec {
            program, install, ..
        } = self.spec;
        // Our own PATH is the one the launcher made for its agents.
        which::which(program)
            .ok()
            .or_else(|| crate::find_program(program))
            .ok_or_else(|| anyhow::anyhow!("{program} was not found on your PATH: {install}"))
    }
}

/// Runs `agent-rpc` with the arguments after that word; the exit code.
/// 2: it was started wrong. 1: the agent couldn't start or died, with the
/// reason on stderr. 0: whoever started it closed its input.
pub fn run(args: Vec<String>) -> i32 {
    if args == ["mcp"] {
        return match mcp::pipe() {
            Ok(()) => 0,
            Err(error) => {
                eprintln!("agent-rpc: {error:#}");
                1
            }
        };
    }
    let options = match parse(args) {
        Ok(options) => options,
        Err(error) => {
            eprintln!("agent-rpc: {error}");
            return 2;
        }
    };
    let ended = if options.version {
        version(&options).map(|()| 0)
    } else if options.models {
        models::print(options).map(|()| 0)
    } else if options.login || options.install {
        login::run(options).map(|()| 0)
    } else if options.spec.kind == engine::SPEC.kind {
        engine::run(options)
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
    let kind = args.next().ok_or(USAGE)?;
    let mut specs = AGENTS.into_iter().chain([&engine::SPEC]);
    let spec = specs.find(|spec| spec.kind == kind);
    let spec = spec.ok_or(format!("unknown agent {kind:?}; {USAGE}"))?;
    let engine = kind == engine::SPEC.kind;
    if engine && std::env::var_os(engine::CHILD).is_some_and(|child| child == "1") {
        return Err("an agent that run_agent started can't start others".into());
    }
    let claude = kind == claude::SPEC.kind;
    let mut options = Options::new(spec);
    while let Some(name) = args.next() {
        if engine && !engine::OPTIONS.contains(&&*name) {
            return Err(format!("unknown option {name}"));
        }
        let slot = match name.as_str() {
            "--version" => {
                options.version = true;
                continue;
            }
            "--models" => {
                options.models = true;
                continue;
            }
            "--login" => {
                options.login = true;
                continue;
            }
            "--install" => {
                options.install = true;
                continue;
            }
            "--mode" => {
                if args.next().as_deref() != Some("rpc") {
                    return Err("--mode takes rpc".into());
                }
                continue;
            }
            "--role-tools" | "--model" | "--effort" | "--permission-mode" | "--wait-ms" => {
                let value = args.next().ok_or(format!("{name} needs a value"))?;
                options.set(&name, value)?;
                continue;
            }
            "--role-prompt" => &mut options.role_prompt,
            "--program" => &mut options.program,
            "--sessions" => &mut options.sessions,
            "--session" => &mut options.session,
            "--harness" => &mut options.harness,
            "--mcp-config" if claude => &mut options.mcp_config,
            "--settings" if claude => &mut options.settings,
            "--plugin-dir" if claude => &mut options.plugin_dir,
            "--append-system-prompt-file" if claude => &mut options.system_prompt,
            "--gemini-dir" if !claude => &mut options.gemini_dir,
            "--app-data-dir" if !claude => &mut options.app_data_dir,
            _ => return Err(format!("unknown option {name}")),
        };
        let value = args.next().ok_or(format!("{name} needs a value"))?;
        *slot = Some(value.into());
    }
    if options.version {
        return Ok(options);
    }
    if options.models || options.login || options.install {
        let has_harness = options.harness.is_some();
        return has_harness
            .then_some(options)
            .ok_or("--harness ROOT is needed".into());
    }
    if options.sessions.is_none() && options.session.is_none() {
        return Err("--sessions DIR or --session FILE is needed".into());
    }
    if kind == agy::SPEC.kind && options.harness.is_none() && options.gemini_dir.is_none() {
        // agy would read and write the user's own ~/.gemini.
        return Err("--harness ROOT or --gemini-dir DIR is needed".into());
    }
    Ok(options)
}

/// Prints the version of the agent's program.
fn version(options: &Options) -> anyhow::Result<()> {
    let program = options.program()?;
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
    /// How to start it in `cwd` with the conversation of `pi.log`: a new one,
    /// or the one its `native` id names.
    fn command(&mut self, cwd: &Path, pi: &mut Pi) -> anyhow::Result<Command>;

    /// It just started: the first things to tell and ask it. Once it has
    /// answered them, `pi.ready` is set; nothing below is called before.
    fn started(&mut self, pi: &mut Pi, link: &mut Link);

    /// A line it wrote. The next message for it, when a turn ended and one
    /// was queued. An error ends the session: the agent can't have it.
    fn received(
        &mut self,
        record: &Value,
        pi: &mut Pi,
        link: &mut Link,
    ) -> anyhow::Result<Option<Message>>;

    /// Starts a turn. `pi` has shown the message already.
    fn prompt(&mut self, message: &Message, link: &mut Link);

    /// Gives it a message while it works, to take in when it can: then it
    /// calls `pi.delivered`, or `pi.returned` when it wouldn't. False when it
    /// can't, and the message waits for the end of the turn.
    fn steer(&mut self, message: &Message, link: &mut Link) -> bool;

    /// Asks for the steering message `id` back; ends in `pi.withdrawn`.
    fn withdraw(&mut self, id: &str, pi: &mut Pi, link: &mut Link);

    /// Stops what it does; ends in `pi.turn_over` or the compaction's end.
    fn interrupt(&mut self, link: &mut Link);

    /// `pi.compaction_start` was called already.
    fn compact(&mut self, instructions: &str, reply: Reply, pi: &mut Pi, link: &mut Link);

    fn set_model(&mut self, id: &str, reply: Reply, link: &mut Link);

    fn set_effort(&mut self, level: &str, reply: Reply, link: &mut Link);

    /// `mode` in Gentle Shell's names (`normal`, `auto`, `yolo`, `super-yolo`);
    /// with `persist`, also for new sessions.
    fn set_mode(&mut self, mode: &str, persist: bool, reply: Reply, pi: &mut Pi, link: &mut Link);

    fn stop_subagent(&mut self, id: &str, reply: Reply, pi: &mut Pi, link: &mut Link);

    /// Whether it says what it leaves running in the background (`pi.jobs`).
    fn has_jobs(&self) -> bool {
        false
    }

    /// The user answered the dialog `pi.ask` gave the id `dialog`.
    fn answered(&mut self, dialog: &str, answer: Answer, pi: &mut Pi, link: &mut Link);

    /// It is left for another conversation: what it was asked is refused, as
    /// its answers are read no more.
    fn left(&mut self, pi: &mut Pi);

    /// Why it died, when it said so on stdout.
    fn last_error(&self) -> Option<&str> {
        None
    }
}

/// Something the user says to the agent, or that it is told for them.
#[derive(Clone)]
struct Message {
    /// A UUID, by which the agent names it back.
    id: String,
    text: String,
    images: Vec<Image>,
    /// It isn't the user's own words, and doesn't show as such.
    hidden: bool,
}

/// An image, its bytes in base64.
#[derive(Clone)]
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
    /// The one that changes to the conversation `session`.
    Switch { id: Value, session: String },
    /// The one that applies the profile `name`: the model `label` is being
    /// set, and then `effort`, which goes to `set` meanwhile.
    Profile {
        id: Value,
        name: String,
        label: String,
        effort: Option<String>,
        set: Option<String>,
    },
}

/// The permission mode where nothing asks.
const SUPER_YOLO: &str = "super-yolo";

/// What the user can answer to a tool that asks for permission.
const ALLOW: &str = "Allow once";
const ALLOW_SESSION: &str = "Allow for this session";
/// What Claude offers of an edit is of every edit.
const ALLOW_EDITS: &str = "Allow all edits for this session";
const DENY: &str = "Deny";

/// The title of that dialog, for a tool under Pi's name and arguments;
/// `about` says what it does when they don't.
fn permission_title(name: &str, args: &Value, about: Option<&str>) -> String {
    let shown = summarize(name, args, &Value::Null);
    let subject = match about {
        Some(about) if shown.subject.is_empty() => about,
        _ => &shown.subject,
    };
    let title = format!("Allow {}? {subject}", shown.title);
    title.trim_end().into()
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
