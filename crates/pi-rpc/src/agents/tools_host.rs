//! gentle_ui, Gentle Design and the questions in a tab of claude or agy: the
//! extensions Gentle Shell itself runs, in a Node process of the session's
//! (`tools-host/main.mjs`, where its protocol is). It starts when the agent
//! first asks which tools there are, and a session without it goes on with
//! ours alone.
//!
//! A call can wait for the user far longer than a client waits for a call: then
//! it is answered with an id, and `wait_agent` gives its result, as it does for
//! an agent.

use std::collections::{HashMap, HashSet};
use std::io::{BufRead as _, BufReader, Write as _};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Stdio};
use std::sync::mpsc::Sender;
use std::time::{Duration, Instant};

use anyhow::{Context as _, Result, anyhow, bail};
use serde_json::{Value, json};

use super::host::Input;
use super::kept::Kept;
use super::mcp::{Call, Server};
use super::pi::Pi;
use super::tools::text;
use super::{Image, Message, uuid};
use crate::StderrTail;
use crate::remote::write_private;

const FILES: [(&str, &str); 3] = [
    ("main.mjs", include_str!("../../tools-host/main.mjs")),
    ("hooks.mjs", include_str!("../../tools-host/hooks.mjs")),
    (
        UI,
        include_str!("../../../app/src/features/genui/gentle-ui.ts"),
    ),
];
const UI: &str = "gentle-ui.ts";
/// The command by which the app tells what the user did in a surface.
const EVENT: &str = "gentle-ui:event";
/// The ones that come with Gentle Shell.
const EXTENSIONS: [&str; 3] = [
    "gentle-design.ts",
    "ask-user-choice.ts",
    "ask-user-question.ts",
];
/// How long the agent waits for the tools: it takes about a second.
const TO_START: Duration = Duration::from_secs(10);
/// Claude cuts a description after 2048 characters.
const DESCRIPTION: usize = 2000;
const MORE: &str = "The rest of how to use it comes with your first call's result.";

pub(super) enum Event {
    Open { start: u32, stdin: ChildStdin },
    Line { start: u32, record: Value },
    Ended { start: u32, why: String },
}

/// Something an extension has for the agent.
pub(super) struct Prompt {
    pub message: Message,
    pub when: When,
}

#[derive(PartialEq)]
pub(super) enum When {
    /// In a turn of its own.
    Now,
    Steer,
    FollowUp,
    /// With whatever the user says next.
    NextTurn,
}

enum State {
    Off,
    Starting,
    Ready,
    Failed,
}

/// A call one of the extensions has.
struct Running {
    id: String,
    tool: String,
    args: Value,
    /// It has it: one that asks the user goes when the one before ended.
    sent: bool,
    /// Who waits for it, until when.
    waiter: Option<(Call, Instant)>,
    /// What it shows meanwhile, and whether its card has it.
    partial: Option<Value>,
    shown: bool,
    /// Its end, when nobody waited then.
    ended: Option<(Value, bool)>,
}

pub(super) struct ToolsHost {
    cwd: PathBuf,
    /// Where the files it reads go.
    dir: PathBuf,
    input: Sender<Input>,
    /// How long a call waits for its end.
    wait: Duration,
    state: State,
    /// Counts the processes, to tell a line of one we left.
    start: u32,
    kept: Option<Kept>,
    stdin: Option<ChildStdin>,
    tools: Vec<Value>,
    pub commands: Vec<Value>,
    /// Whether the agent rests.
    idle: bool,
    /// What it is told once it is ready.
    early: Vec<Value>,
    /// The agent's questions which tools there are, until when they wait.
    asked: Vec<Call>,
    until: Option<Instant>,
    calls: Vec<Running>,
    /// Its dialogs, by the id they have here.
    dialogs: HashMap<String, String>,
    /// The tools whose rest of the rules the model has.
    explained: HashSet<String>,
}

impl ToolsHost {
    pub fn new(cwd: &Path, dir: PathBuf, wait: Duration, input: Sender<Input>) -> Self {
        Self {
            cwd: cwd.into(),
            dir,
            input,
            wait,
            state: State::Off,
            start: 0,
            kept: None,
            stdin: None,
            tools: Vec::new(),
            commands: Vec::new(),
            idle: true,
            early: Vec::new(),
            asked: Vec::new(),
            until: None,
            calls: Vec::new(),
            dialogs: HashMap::new(),
            explained: HashSet::new(),
        }
    }

    // ── The process ──────────────────────────────────────────────────────

    /// Starts it, when it isn't, with the surfaces of the conversation in
    /// `session`.
    fn begin(&mut self, session: &Path) {
        if !matches!(self.state, State::Off) {
            return;
        }
        self.state = State::Starting;
        self.start += 1;
        if !self.idle {
            self.early.push(json!({"op": "idle", "value": false}));
        }
        let (start, input, cwd) = (self.start, self.input.clone(), self.cwd.clone());
        // Pi would write in an empty one.
        let has_any = std::fs::metadata(session).is_ok_and(|file| file.len() > 0);
        let session = has_any.then(|| session.to_path_buf());
        let kept = Kept::new(&self.dir);
        let dir = match &kept {
            Ok(kept) => Ok(kept.dir().to_path_buf()),
            Err(error) => Err(anyhow!("Couldn't write in {}: {error}", self.dir.display())),
        };
        self.kept = kept.ok();
        // Finding Gentle Shell can take a moment.
        std::thread::spawn(move || {
            let run = || -> Result<String> {
                let mut child = spawn(&cwd, &dir?, session.as_deref())?;
                let pipe = || anyhow!("Node has no pipes");
                let stdin = child.stdin.take().ok_or_else(pipe)?;
                let stdout = child.stdout.take().ok_or_else(pipe)?;
                let stderr = child.stderr.take().ok_or_else(pipe)?;
                let errors = std::thread::spawn(move || {
                    let mut tail = StderrTail::new();
                    for line in BufReader::new(stderr).split(b'\n').map_while(Result::ok) {
                        let line = String::from_utf8_lossy(&line);
                        eprintln!("{line}");
                        tail.push(&line);
                    }
                    tail.lines().join("\n")
                });
                let _ = input.send(Input::Tools(Event::Open { start, stdin }));
                for line in BufReader::new(stdout).split(b'\n').map_while(Result::ok) {
                    let record = serde_json::from_slice(&line).unwrap_or_default();
                    let line = Event::Line { start, record };
                    if input.send(Input::Tools(line)).is_err() {
                        break;
                    }
                }
                let _ = child.wait();
                Ok(errors.join().unwrap_or_default())
            };
            let why = run().unwrap_or_else(|error| format!("{error:#}"));
            let _ = input.send(Input::Tools(Event::Ended { start, why }));
        });
    }

    /// The conversation is another from here on: it ends with its input, and
    /// starts again when it is needed.
    pub fn leave(&mut self, pi: &mut Pi, server: &mut Server) {
        self.stop("The session was left.", pi, server);
        let (cwd, dir) = (self.cwd.clone(), self.dir.clone());
        let mut new = Self::new(&cwd, dir, self.wait, self.input.clone());
        // What the one there still says isn't this one's.
        new.start = self.start + 1;
        *self = new;
    }

    fn send(&mut self, line: Value) {
        match (&self.state, &mut self.stdin) {
            // One that is gone says so itself.
            (State::Ready, Some(stdin)) => {
                let _ = writeln!(stdin, "{line}").and_then(|()| stdin.flush());
            }
            (State::Starting, _) => self.early.push(line),
            _ => {}
        }
    }

    pub fn received(&mut self, event: Event, pi: &mut Pi, server: &mut Server) -> Option<Prompt> {
        match event {
            Event::Open { start, stdin } if start == self.start => self.stdin = Some(stdin),
            Event::Line { start, record } if start == self.start => {
                return self.says(&record, pi, server);
            }
            Event::Ended { start, why } if start == self.start => {
                self.state = State::Failed;
                self.stdin = None;
                self.kept = None;
                self.early.clear();
                self.commands.clear();
                let why = if why.is_empty() {
                    "no reason given"
                } else {
                    &why
                };
                pi.warn(&format!(
                    "gentle_ui, Gentle Design and Gentle Shell's questions aren't available in \
                     this session; the rest works. {why}"
                ));
                self.stop("The tool's program ended.", pi, server);
                if !std::mem::take(&mut self.tools).is_empty() {
                    server.tools_changed();
                }
            }
            _ => {}
        }
        None
    }

    fn says(&mut self, record: &Value, pi: &mut Pi, server: &mut Server) -> Option<Prompt> {
        match record["op"].as_str()? {
            "ready" => {
                let list = |key: &str| record[key].as_array().cloned().unwrap_or_default();
                self.tools = list("tools");
                self.commands = list("commands");
                let first = matches!(self.state, State::Starting);
                self.state = State::Ready;
                if !first {
                    server.tools_changed();
                    return None;
                }
                if self.asked.is_empty() {
                    // Answered without them.
                    server.tools_changed();
                }
                for left in list("failed") {
                    let word = |key: &str| left[key].as_str().unwrap_or_default().to_string();
                    pi.warn(&format!(
                        "{} isn't available in this session: {}",
                        word("path"),
                        word("error")
                    ));
                }
                for line in std::mem::take(&mut self.early) {
                    self.send(line);
                }
            }
            "update" => {
                let call = self.calls.iter_mut().find(|call| record["id"] == call.id)?;
                (call.partial, call.shown) = (Some(record["result"].clone()), false);
            }
            "result" => {
                let is_error = record["isError"] == true;
                self.ended(
                    record["id"].as_str()?,
                    record["result"].clone(),
                    is_error,
                    server,
                );
            }
            "record" => self.show(&record["record"], pi),
            "prompt" => return Some(prompt(record)),
            _ => {}
        }
        None
    }

    fn show(&mut self, record: &Value, pi: &mut Pi) {
        let method = record["method"].as_str().unwrap_or_default();
        if ["select", "confirm", "input", "editor"].contains(&method) {
            let mut dialog = record.clone();
            if let Some(dialog) = dialog.as_object_mut() {
                dialog.retain(|key, _| key != "type" && key != "id");
            }
            let theirs = record["id"].as_str().unwrap_or_default();
            self.dialogs.insert(pi.show(dialog), theirs.into());
        } else if record["type"] == "message_end" {
            pi.custom(record["message"].clone());
        } else {
            pi.emit(record);
        }
    }

    // ── What the agent asks ──────────────────────────────────────────────

    /// Takes `call`, which asks for the tools, until there is an answer for it
    /// in [`Self::listed`].
    pub fn list(&mut self, call: Call, session: &Path) {
        self.begin(session);
        self.asked.push(call);
        self.until.get_or_insert(Instant::now() + TO_START);
    }

    /// Those calls, once the tools are known or won't come soon.
    pub fn listed(&mut self) -> Vec<Call> {
        let late = self.until.is_some_and(|until| until <= Instant::now());
        if matches!(self.state, State::Starting) && !late {
            return Vec::new();
        }
        self.until = None;
        std::mem::take(&mut self.asked)
    }

    /// Its tools as MCP describes each, with the rules Gentle Shell gives the
    /// model for it.
    pub fn tools(&self) -> Vec<Value> {
        let tools = self.tools.iter();
        let described = tools.map(|tool| {
            json!({"name": tool["name"], "description": about(tool).0,
                "inputSchema": tool["inputSchema"]})
        });
        described.collect()
    }

    /// Whether `tool` with `args` is for it.
    pub fn takes(&self, tool: &str, args: &Value) -> bool {
        self.tools.iter().any(|known| known["name"] == tool) || self.at(&args["id"]).is_some()
    }

    fn at(&self, id: &Value) -> Option<usize> {
        self.calls.iter().position(|call| *id == call.id)
    }

    pub fn call(
        &mut self,
        mut call: Call,
        tool: &str,
        args: Value,
        pi: &mut Pi,
        server: &mut Server,
    ) {
        let until = Instant::now() + self.wait;
        if self.tools.iter().any(|known| known["name"] == tool) {
            self.calls.push(Running {
                id: format!("call-{}", &uuid()[..8]),
                tool: tool.into(),
                args,
                sent: false,
                waiter: Some((call, until)),
                partial: None,
                shown: true,
                ended: None,
            });
            return self.send_next();
        }
        // One of ours, about a call of these.
        let Some(at) = self.at(&args["id"]) else {
            return;
        };
        if tool == super::tools::CANCEL_AGENT {
            let of_it = |running: &Running| args["id"] == running.id;
            self.drop_calls(of_it, "You cancelled it.", pi, server);
            return server.answer(&call, text("It was cancelled."), false);
        }
        let running = &mut self.calls[at];
        if let Some(card) = &mut call.card {
            // Its card is one more of that call's, with its end.
            (card.tool, card.args) = (running.tool.clone(), running.args.clone());
        }
        running.waiter = Some((call, until));
        running.shown = running.partial.is_none();
        if let Some((result, is_error)) = running.ended.take() {
            let id = running.id.clone();
            self.ended(&id, result, is_error, server);
        }
    }

    /// Gives it the calls whose turn has come.
    fn send_next(&mut self) {
        let mut asking = self
            .calls
            .iter()
            .any(|call| call.sent && call.asks_the_user());
        let mut lines = Vec::new();
        for call in self.calls.iter_mut().filter(|call| !call.sent) {
            if call.asks_the_user() && std::mem::replace(&mut asking, true) {
                continue;
            }
            call.sent = true;
            lines.push(json!({"id": call.id, "op": "call", "tool": call.tool, "args": call.args}));
        }
        for line in lines {
            self.send(line);
        }
    }

    /// The call `id` ended with `result`.
    fn ended(&mut self, id: &str, result: Value, is_error: bool, server: &mut Server) {
        let Some(at) = self.calls.iter().position(|call| call.id == id) else {
            return;
        };
        let running = &mut self.calls[at];
        let Some((call, _)) = running.waiter.take() else {
            running.ended = Some((result, is_error));
            return;
        };
        let running = self.calls.remove(at);
        let mut note = None;
        if self.explained.insert(running.tool.clone())
            && let Some(tool) = self.tools.iter().find(|tool| tool["name"] == running.tool)
        {
            let (_, rest) = about(tool);
            note = rest.map(|rest| format!("How to use {}:\n{rest}", running.tool));
        }
        let (content, details) = (result["content"].clone(), result["details"].clone());
        server.answer_with(&call, content, Some(details), note, is_error);
        self.send_next();
    }

    // ── Time, and the end of a call ──────────────────────────────────────

    pub fn deadline(&self) -> Option<Instant> {
        let waiters = self.calls.iter().filter_map(|call| call.waiter.as_ref());
        waiters.map(|(_, until)| *until).chain(self.until).min()
    }

    /// Answers the calls that waited enough.
    pub fn answer_waiting(&mut self, now: Instant, pi: &mut Pi, server: &mut Server) {
        for running in &mut self.calls {
            let due = running.waiter.take_if(|(_, until)| *until <= now);
            let Some((call, _)) = due else { continue };
            let id = &running.id;
            let what = match running.sent {
                true => "The user already sees it and hasn't answered yet",
                false => "It waits for the user to answer the one before",
            };
            let said = format!(
                "{what}. This is not its result. Don't end your turn and don't ask the user to \
                 tell you: call wait_agent with the id {id} now, which gives it."
            );
            let again = (running.tool.clone(), running.args.clone());
            pi.again.insert(id.clone(), again);
            let details = running.partial.as_ref().map(|it| it["details"].clone());
            server.answer_with(&call, text(&said), details, None, false);
        }
    }

    /// Puts in each card what its call shows meanwhile.
    pub fn show_partials(&mut self, pi: &mut Pi) {
        for running in self.calls.iter_mut().filter(|call| !call.shown) {
            let card = running
                .waiter
                .as_ref()
                .and_then(|(call, _)| call.card.as_ref());
            if let (Some(card), Some(partial)) = (card, &running.partial)
                && let Some(id) = pi.card(card)
            {
                pi.tool_update(&id, partial["content"].clone(), partial["details"].clone());
                running.shown = true;
            }
        }
    }

    /// The agent doesn't wait any more for the calls that `are`.
    pub fn forget(&mut self, are: impl Fn(&Call) -> bool, pi: &mut Pi, server: &mut Server) {
        let waited = |running: &Running| running.waiter.as_ref().is_some_and(|(call, _)| are(call));
        for running in self.calls.iter_mut().filter(|running| waited(running)) {
            running.waiter = None;
            running.ended = Some((Value::Null, true));
        }
        let given_up = |running: &Running| matches!(running.ended, Some((Value::Null, _)));
        self.drop_calls(given_up, "", pi, server);
    }

    /// Nobody will ask for what is still open. A review stays on screen, and
    /// what the user decides then comes as a message.
    pub fn stop(&mut self, why: &str, pi: &mut Pi, server: &mut Server) {
        self.drop_calls(|_| true, why, pi, server);
    }

    fn drop_calls(
        &mut self,
        which: impl Fn(&Running) -> bool,
        why: &str,
        pi: &mut Pi,
        server: &mut Server,
    ) {
        let (dropped, left) = std::mem::take(&mut self.calls).into_iter().partition(which);
        self.calls = left;
        let dropped: Vec<Running> = dropped;
        for running in &dropped {
            if running.sent {
                self.send(json!({"id": running.id, "op": "cancel"}));
            }
            if running.asks_the_user() && running.sent {
                for (dialog, _) in self.dialogs.drain() {
                    pi.withdraw_dialog(&dialog);
                    // A turn that goes on closes none by itself.
                    pi.emit(&json!({"type": "extension_ui_response", "id": dialog,
                        "cancelled": true}));
                }
            }
            if let Some((call, _)) = &running.waiter {
                server.answer(call, text(why), true);
            }
        }
        if !dropped.is_empty() {
            self.send_next();
        }
    }

    // ── What the user does ───────────────────────────────────────────────

    /// Runs `/name args`, one of its commands.
    pub fn command(&mut self, name: &str, args: &str, session: &Path) -> Result<(), String> {
        self.begin(session);
        if matches!(self.state, State::Failed) {
            return Err(format!("/{name} isn't available in this session"));
        }
        self.send(json!({"op": "command", "name": name, "args": args}));
        Ok(())
    }

    /// Whether the agent rests now.
    pub fn idle(&mut self, idle: bool, pi: &mut Pi, server: &mut Server) {
        if std::mem::replace(&mut self.idle, idle) == idle {
            return;
        }
        if idle {
            self.stop("The turn ended.", pi, server);
        }
        self.send(json!({"op": "idle", "value": idle}));
    }

    /// Whether `/name` is one of its commands.
    pub fn has(&self, name: &str) -> bool {
        name == EVENT || self.commands.iter().any(|command| command["name"] == name)
    }

    /// Gives it the answer `response` to `dialog`, when it is one of its own.
    pub fn answered(&mut self, dialog: &str, response: &Value) -> bool {
        let Some(theirs) = self.dialogs.remove(dialog) else {
            return false;
        };
        let mut line = json!({"op": "ui_response", "id": theirs});
        for key in ["value", "confirmed", "cancelled"] {
            if !response[key].is_null() {
                line[key] = response[key].clone();
            }
        }
        self.send(line);
        true
    }

    /// The dialogs a stop closed have no answer.
    pub fn close_dialogs(&mut self, pi: &Pi) {
        let closed: Vec<_> = self.dialogs.extract_if(|ours, _| !pi.asks(ours)).collect();
        for (_, theirs) in closed {
            self.send(json!({"op": "ui_response", "id": theirs, "cancelled": true}));
        }
    }
}

impl Running {
    /// These go one at a time, as in Gentle Shell.
    fn asks_the_user(&self) -> bool {
        self.tool == "gentle_ui" || self.tool.starts_with("ask_user_")
    }
}

/// Node with the extensions of the user's own Gentle Shell.
fn spawn(cwd: &Path, dir: &Path, session: Option<&Path>) -> Result<Child> {
    let spec = crate::resolve_backend(cwd)?;
    let package = crate::gentle_pi_root(&spec);
    let package = package.context("Couldn't find the gentle-pi package of your Gentle Shell")?;
    let node = match &spec.bundled {
        Some(bundled) => bundled.node.clone(),
        None => crate::resolve_node(cwd)?,
    };
    let theirs = EXTENSIONS.map(|name| package.join("extensions").join(name));
    if !theirs.iter().any(|file| file.is_file()) {
        bail!("Your Gentle Shell doesn't have them: update it");
    }
    for (name, source) in FILES {
        write_private(dir, name, source.as_bytes())
            .with_context(|| format!("Couldn't write in {}", dir.display()))?;
    }
    let mut command = crate::command(&node);
    command.arg(dir.join(FILES[0].0));
    command.arg("--gentle-pi").arg(&package);
    if let Some(session) = session {
        command.arg("--session").arg(session);
    }
    command.arg(dir.join(UI)).args(theirs);
    command.envs(spec.env).current_dir(cwd);
    let child = command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .with_context(|| format!("Couldn't start {}", node.display()))?;
    crate::contain(&child);
    Ok(child)
}

/// What the model reads of `tool` before it calls it: its description and as
/// many of its rules as fit; and the rest of them.
fn about(tool: &Value) -> (String, Option<String>) {
    let mut about = tool["description"].as_str().unwrap_or_default().to_string();
    let rules = tool["guidelines"].as_array().into_iter().flatten();
    let rules = rules.filter_map(|rule| Some(format!("\n- {}", rule.as_str()?)));
    let mut rest = String::new();
    let room = DESCRIPTION - MORE.len() - 1;
    for rule in rules {
        let fits = about.chars().count() + rule.chars().count() <= room;
        if rest.is_empty() && fits {
            about += &rule;
        } else {
            rest += &rule;
        }
    }
    if rest.is_empty() {
        return (about, None);
    }
    (format!("{about}\n{MORE}"), Some(rest.trim_start().into()))
}

fn prompt(record: &Value) -> Prompt {
    let word = |value: &Value| value.as_str().unwrap_or_default().to_string();
    let images = record["images"].as_array().into_iter().flatten();
    Prompt {
        message: Message {
            id: uuid(),
            text: word(&record["text"]),
            images: images
                .map(|image| Image {
                    data: word(&image["data"]),
                    mime: word(&image["mimeType"]),
                })
                .collect(),
            // Its card went out already.
            hidden: record["customType"].is_string(),
        },
        when: match record["deliverAs"].as_str() {
            Some("steer") => When::Steer,
            Some("followUp") => When::FollowUp,
            Some("nextTurn") => When::NextTurn,
            _ => When::Now,
        },
    }
}
