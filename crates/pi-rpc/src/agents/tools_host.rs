//! gentle_ui, Gentle Design and the questions in a tab of claude or agy: the
//! extensions Gentle Shell itself runs, in a Node process of the session's
//! (`tools-host/main.mjs`, where its protocol is). With peer messaging it
//! listens even before the agent asks for tools. A session without the host
//! goes on with ours alone.
//!
//! A call can wait for the user far longer than a client waits for a call: then
//! it is answered with an id, and `wait_agent` gives its result, as it does for
//! an agent.

use std::collections::{HashMap, HashSet};
use std::io::{BufRead as _, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Stdio};
use std::sync::mpsc::{Sender, channel};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use anyhow::{Context as _, Result, anyhow, bail};
use gentle_core::genui::mode;
use serde_json::{Value, json};

use super::children::Waits;
use super::host::{self, Input};
use super::kept::Kept;
use super::log::Log;
use super::mcp::{Call, Server};
use super::pi::Pi;
use super::tools::text;
use super::{Image, Message, Reply, uuid};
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
pub(super) const EVENT: &str = "gentle-ui:event";
/// Gentle Design's command, known before its extension says it.
const DESIGN: &str = "gentle:design";
/// The ones that come with Gentle Shell.
const EXTENSIONS: [&str; 3] = [
    "gentle-design.ts",
    "ask-user-choice.ts",
    "ask-user-question.ts",
];
const PEERS: &str = "lib/native-orchestrator-peers.ts";
/// How often one that fell is started again in a session.
const AGAIN: u8 = 3;
const UNSURE: &str = "The tool's program ended before it answered: the agent may not know.";
const UNHEARD: &str = "The tool's program couldn't start: the agent doesn't know.";
const LEFT: &str = "The session was left.";
/// How long the agent waits for the tools. Later ones are announced. As it
/// resumes a conversation, agy leaves out a server that takes over 5 s.
const TO_LIST: Duration = Duration::from_secs(3);
/// Claude cuts a description after 2048 characters.
const DESCRIPTION: usize = 2000;
const MORE: &str = "The rest of how to use it comes with your first call's result.";

pub(super) enum Event {
    Peers {
        start: u32,
    },
    Open {
        start: u32,
        child: Child,
        stdin: Sender<Value>,
    },
    Line {
        start: u32,
        record: Value,
    },
    Ended {
        start: u32,
        why: String,
    },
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
    waiters: Vec<(Call, Instant)>,
    /// What it shows meanwhile, and whether its card has it.
    partial: Option<Value>,
    shown: bool,
    /// Its end, when nobody waited then.
    ended: Option<(Value, bool)>,
}

/// A call that ended while nobody waited, for the agent to hear of.
pub(super) struct Untold {
    pub id: String,
    pub tool: String,
    pub result: Value,
    pub is_error: bool,
}

/// A dialog of one of the extensions.
struct Dialog {
    /// Its id there.
    id: String,
    /// The call it is of; none when a command of the user's opened it.
    call: Option<String>,
}

pub(super) struct ToolsHost {
    cwd: PathBuf,
    /// Where the files it reads go.
    dir: PathBuf,
    input: Sender<Input>,
    waits: Waits,
    state: State,
    /// Counts the processes, to tell a line of one we left.
    start: u32,
    kept: Option<Kept>,
    child: Option<Child>,
    /// What it is told: a thread writes it, as it may not be reading.
    stdin: Option<Sender<Value>>,
    tools: Vec<Value>,
    pub commands: Vec<Value>,
    /// Whether the agent rests.
    idle: bool,
    /// What it is told once it is ready.
    early: Vec<Value>,
    /// Who waits for the end of each command, by its id.
    commanded: HashMap<String, Reply>,
    /// The agent's questions which tools there are, until when they wait.
    asked: Vec<Call>,
    list_by: Option<Instant>,
    /// Until when it can start.
    until: Option<Instant>,
    calls: Vec<Running>,
    /// The tool of each call that asked the user and was cancelled: they may
    /// have decided before the process knew.
    cancelled: HashMap<String, String>,
    untold: Vec<Untold>,
    /// Its dialogs, by the id they have here.
    dialogs: HashMap<String, Dialog>,
    /// The tools whose rest of the rules the model has.
    explained: HashSet<String>,
    /// How often it may still start again, and why it last fell.
    left: u8,
    fell: String,
    /// The user's Agent UI, once the app told it.
    mode: Option<mode::Mode>,
}

impl ToolsHost {
    pub fn new(cwd: &Path, dir: PathBuf, waits: Waits, input: Sender<Input>) -> Self {
        Self {
            cwd: cwd.into(),
            dir,
            input,
            waits,
            state: State::Off,
            start: 0,
            kept: None,
            child: None,
            stdin: None,
            tools: Vec::new(),
            commands: Vec::new(),
            idle: true,
            early: Vec::new(),
            commanded: HashMap::new(),
            asked: Vec::new(),
            list_by: None,
            until: None,
            calls: Vec::new(),
            cancelled: HashMap::new(),
            untold: Vec::new(),
            dialogs: HashMap::new(),
            explained: HashSet::new(),
            left: AGAIN,
            fell: String::new(),
            mode: None,
        }
    }

    // ── The process ──────────────────────────────────────────────────────

    /// Older installations stay lazy. Look off the RPC thread, as on a tools/list.
    pub fn listen(&self) {
        if !matches!(self.state, State::Off) {
            return;
        }
        let (start, input, cwd) = (self.start, self.input.clone(), self.cwd.clone());
        std::thread::spawn(move || {
            if let Ok(spec) = crate::resolve_backend(&cwd)
                && let Some(package) = crate::gentle_pi_root(&spec)
                && package.join(PEERS).is_file()
            {
                let _ = input.send(Input::Tools(Event::Peers { start }));
            }
        });
    }

    /// Starts it, when it isn't, with the surfaces of the conversation in `log`.
    fn begin(&mut self, log: &Log) {
        if !matches!(self.state, State::Off) {
            return;
        }
        self.state = State::Starting;
        let now = Instant::now();
        self.list_by = Some(now + TO_LIST);
        self.until = Some(now + self.waits.start);
        self.start += 1;
        if !self.idle {
            self.early.push(json!({"op": "idle", "value": false}));
        }
        let (start, input, cwd) = (self.start, self.input.clone(), self.cwd.clone());
        let mode = self.mode;
        // Pi would write in an empty one.
        let has_any = std::fs::metadata(&log.path).is_ok_and(|file| file.len() > 0);
        let session = has_any.then(|| log.path.clone());
        let session_id = log.id.clone();
        let kept = Kept::new(&self.dir);
        let dir = match &kept {
            Ok(kept) => Ok(kept.dir().to_path_buf()),
            Err(error) => Err(anyhow!("Couldn't write in {}: {error}", self.dir.display())),
        };
        self.kept = kept.ok();
        // Finding Gentle Shell can take a moment.
        std::thread::spawn(move || {
            let run = || -> Result<String> {
                let mut child = spawn(&cwd, &dir?, session.as_deref(), &session_id, mode)?;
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
                let _ = input.send(Input::Tools(Event::Open {
                    start,
                    child,
                    stdin: writer(stdin),
                }));
                for line in BufReader::new(stdout).split(b'\n').map_while(Result::ok) {
                    let record = serde_json::from_slice(&line).unwrap_or_default();
                    let line = Event::Line { start, record };
                    if input.send(Input::Tools(line)).is_err() {
                        break;
                    }
                }
                Ok(errors.join().unwrap_or_default())
            };
            let why = run().unwrap_or_else(|error| format!("{error:#}"));
            let _ = input.send(Input::Tools(Event::Ended { start, why }));
        });
    }

    /// Lets one that fell start again.
    fn again(&mut self) -> bool {
        let again = matches!(self.state, State::Failed) && self.left > 0;
        if again {
            self.left -= 1;
            self.state = State::Off;
        }
        again
    }

    /// The process is gone, or as good as gone.
    fn failed(&mut self, why: &str, pi: &mut Pi, server: &mut Server) {
        self.state = State::Failed;
        // What it may still say isn't heard.
        self.start += 1;
        self.stdin = None;
        end(self.child.take());
        self.kept = None;
        (self.list_by, self.until) = (None, None);
        // What the user did and it never heard is for the next one. The rest
        // it may have done or not.
        let (early, commanded) = (&mut self.early, &mut self.commanded);
        early.retain(|line| commanded.keys().any(|id| line["id"] == *id));
        for (_, reply) in commanded.extract_if(|id, _| early.iter().all(|line| line["id"] != *id)) {
            pi.reply(reply, Err(UNSURE.into()));
        }
        self.commands.clear();
        self.cancelled.clear();
        if self.fell != why {
            pi.warn(&format!(
                "gentle_ui, Gentle Design and Gentle Shell's questions aren't available in \
                 this session; the rest works. {why}"
            ));
            self.fell = why.into();
        }
        self.stop("The tool's program ended.", pi, server);
        self.withdraw_dialogs(|_| true, pi);
        if !std::mem::take(&mut self.tools).is_empty() {
            server.tools_changed();
        }
    }

    /// Answers with `why` the commands that have no answer yet.
    fn refuse(&mut self, why: &str, pi: &mut Pi) {
        for (_, reply) in self.commanded.drain() {
            pi.reply(reply, Err(why.into()));
        }
    }

    /// The session ended, and so does the process; the thread that sees to it.
    pub fn end(&mut self, pi: &mut Pi) -> Option<JoinHandle<()>> {
        self.refuse("The session ended.", pi);
        self.stdin = None;
        end(self.child.take())
    }

    /// Starts the next one for what the user did and none has heard.
    pub fn go_on(&mut self, pi: &mut Pi) {
        if !matches!(self.state, State::Failed) || self.early.is_empty() {
            return;
        }
        if self.again() {
            return self.begin(&pi.log);
        }
        self.early.clear();
        self.refuse(UNHEARD, pi);
    }

    /// The conversation is another from here on: it ends with its input, and
    /// starts again when it is needed.
    pub fn leave(&mut self, pi: &mut Pi, server: &mut Server) {
        self.refuse(LEFT, pi);
        self.stop(LEFT, pi, server);
        self.withdraw_dialogs(|_| true, pi);
        let (cwd, dir) = (self.cwd.clone(), self.dir.clone());
        let mut new = Self::new(&cwd, dir, self.waits, self.input.clone());
        // What the one there still says isn't this one's.
        new.start = self.start + 1;
        new.mode = self.mode;
        end(self.child.take());
        *self = new;
    }

    fn send(&mut self, line: Value) {
        match (&self.state, &mut self.stdin) {
            (State::Ready, Some(stdin)) => {
                let _ = stdin.send(line);
            }
            (State::Starting, _) => self.early.push(line),
            _ => {}
        }
    }

    pub fn received(&mut self, event: Event, pi: &mut Pi, server: &mut Server) -> Option<Prompt> {
        match event {
            Event::Peers { start } if start == self.start => self.begin(&pi.log),
            Event::Open {
                start,
                child,
                stdin,
            } => {
                if start == self.start {
                    (self.child, self.stdin) = (Some(child), Some(stdin));
                } else {
                    end(Some(child));
                }
            }
            Event::Line { start, record } if start == self.start => {
                return self.says(&record, pi, server);
            }
            Event::Ended { start, why } if start == self.start => {
                let why = if why.is_empty() {
                    "no reason given"
                } else {
                    &why
                };
                self.failed(why, pi, server);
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
                (self.list_by, self.until) = (None, None);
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
            "ran" => {
                let reply = self.commanded.remove(record["id"].as_str()?)?;
                pi.reply(
                    reply,
                    match record["error"].as_str() {
                        Some(error) => Err(error.into()),
                        None => handled(),
                    },
                );
            }
            "result" => {
                let is_error = record["isError"] == true;
                let (id, result) = (record["id"].as_str()?, record["result"].clone());
                if let Some(tool) = self.cancelled.remove(id) {
                    if record["cancelled"] != true && !is_error {
                        self.untold.push(Untold {
                            id: id.into(),
                            tool,
                            result,
                            is_error,
                        });
                    }
                    return None;
                }
                self.ended(id, result, is_error, server);
            }
            // The dialog of a call cancelled meanwhile: it knows by now.
            "record" if record["call"].is_string() && self.at(&record["call"]).is_none() => {}
            "record" => self.show(&record["record"], record["call"].as_str(), pi),
            "prompt" => return Some(prompt(record)),
            _ => {}
        }
        None
    }

    fn show(&mut self, record: &Value, call: Option<&str>, pi: &mut Pi) {
        let method = record["method"].as_str().unwrap_or_default();
        if ["select", "confirm", "input", "editor"].contains(&method) {
            let mut dialog = record.clone();
            if let Some(dialog) = dialog.as_object_mut() {
                dialog.retain(|key, _| key != "type" && key != "id");
            }
            let theirs = Dialog {
                id: record["id"].as_str().unwrap_or_default().into(),
                call: call.map(String::from),
            };
            self.dialogs.insert(pi.show(dialog), theirs);
        } else if record["type"] == "message_end" {
            pi.custom(record["message"].clone());
        } else {
            pi.emit(record);
        }
    }

    // ── What the agent asks ──────────────────────────────────────────────

    /// Takes `call`, which asks for the tools, until there is an answer for it
    /// in [`Self::listed`].
    pub fn list(&mut self, call: Call, log: &Log) {
        self.begin(log);
        self.asked.push(call);
    }

    /// Those calls, once the tools are known or won't come.
    pub fn listed(&mut self) -> Vec<Call> {
        if matches!(self.state, State::Starting) && self.list_by.is_some() {
            return Vec::new();
        }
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
        let until = Instant::now() + self.waits.wait;
        if self.tools.iter().any(|known| known["name"] == tool) {
            self.calls.push(Running {
                id: format!("call-{}", &uuid()[..8]),
                tool: tool.into(),
                args,
                sent: false,
                waiters: vec![(call, until)],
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
        if tool == super::tools::CANCEL_AGENT && self.calls[at].ended.is_none() {
            let of_it = |running: &Running| args["id"] == running.id;
            self.drop_calls(of_it, "You cancelled it.", pi, server);
            return server.answer(&call, text("It was cancelled."), false);
        }
        let running = &mut self.calls[at];
        if let Some(card) = &mut call.card {
            // Its card is one more of that call's, with its end.
            (card.tool, card.args) = (running.tool.clone(), running.args.clone());
        }
        running.waiters.push((call, until));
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
            .any(|call| call.sent && call.ended.is_none() && call.asks_the_user());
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
        if running.waiters.is_empty() {
            running.ended = Some((result, is_error));
            // The next one that asks the user has its turn, as this one had.
            return self.send_next();
        }
        let running = self.calls.remove(at);
        let mut note = None;
        if self.explained.insert(running.tool.clone())
            && let Some(tool) = self.tools.iter().find(|tool| tool["name"] == running.tool)
        {
            let (_, rest) = about(tool);
            note = rest.map(|rest| format!("How to use {}:\n{rest}", running.tool));
        }
        let (content, details) = (result["content"].clone(), result["details"].clone());
        for (call, _) in &running.waiters {
            let (content, details) = (content.clone(), Some(details.clone()));
            server.answer_with(call, content, details, note.take(), is_error);
        }
        self.send_next();
    }

    // ── Time, and the end of a call ──────────────────────────────────────

    pub fn deadline(&self) -> Option<Instant> {
        let waiters = self.calls.iter().flat_map(|call| &call.waiters);
        let ours = self.list_by.into_iter().chain(self.until);
        waiters.map(|(_, until)| *until).chain(ours).min()
    }

    /// Answers the calls that waited enough, and gives up on a process that
    /// says nothing.
    pub fn answer_waiting(&mut self, now: Instant, pi: &mut Pi, server: &mut Server) {
        if self.list_by.is_some_and(|until| until <= now) {
            self.list_by = None;
        }
        if self.until.is_some_and(|until| until <= now) {
            let why = format!("It didn't start in {} s.", self.waits.start.as_secs());
            self.failed(&why, pi, server);
        }
        for running in &mut self.calls {
            let due: Vec<_> = running
                .waiters
                .extract_if(.., |(_, until)| *until <= now)
                .collect();
            if due.is_empty() {
                continue;
            }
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
            for (call, _) in &due {
                server.answer_with(call, text(&said), details.clone(), None, false);
            }
        }
    }

    /// The calls that ended and nobody waited for: what the user decided is
    /// for the agent all the same.
    pub fn untold(&mut self) -> Vec<Untold> {
        let mut untold = std::mem::take(&mut self.untold);
        for running in self.calls.extract_if(.., |call| call.ended.is_some()) {
            let (result, is_error) = running.ended.unwrap_or_default();
            untold.push(Untold {
                id: running.id,
                tool: running.tool,
                result,
                is_error,
            });
        }
        untold
    }

    /// Puts in each card what its call shows meanwhile.
    pub fn show_partials(&mut self, pi: &mut Pi) {
        for running in self.calls.iter_mut().filter(|call| !call.shown) {
            let card = running
                .waiters
                .last()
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
        let mut given_up = HashSet::new();
        for running in &mut self.calls {
            let gone = running.waiters.extract_if(.., |(call, _)| are(call));
            if gone.count() > 0 && running.waiters.is_empty() {
                given_up.insert(running.id.clone());
            }
        }
        self.drop_calls(|running| given_up.contains(&running.id), "", pi, server);
    }

    /// Nobody will ask for what is still open. A review stays on screen, and
    /// what the user decides then comes as a message. What ended is still to
    /// be told.
    pub fn stop(&mut self, why: &str, pi: &mut Pi, server: &mut Server) {
        self.drop_calls(|running| running.ended.is_none(), why, pi, server);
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
            if running.asks_the_user() && running.sent && matches!(self.state, State::Ready) {
                let tool = running.tool.clone();
                self.cancelled.insert(running.id.clone(), tool);
            }
            self.withdraw_dialogs(|dialog| dialog.call.as_ref() == Some(&running.id), pi);
            for (call, _) in &running.waiters {
                server.answer(call, text(why), true);
            }
        }
        if !dropped.is_empty() {
            self.send_next();
        }
    }

    /// Nobody needs the answer to the dialogs `which` says.
    fn withdraw_dialogs(&mut self, which: impl Fn(&Dialog) -> bool, pi: &mut Pi) {
        for (ours, _) in self.dialogs.extract_if(|_, dialog| which(dialog)) {
            pi.withdraw_dialog(&ours);
        }
    }

    // ── What the user does ───────────────────────────────────────────────

    /// Runs `/name args`, one of its commands. As in Gentle Shell, `reply` has
    /// its answer when it ended.
    pub fn command(&mut self, name: &str, args: &str, reply: Reply, pi: &mut Pi) {
        let id = format!("command-{}", &uuid()[..8]);
        let line = json!({"id": id, "op": "command", "name": name, "args": args});
        if name == EVENT
            && let Some(mode) = mode_in(args)
        {
            // Ours to keep: the next one starts with it.
            self.mode = Some(mode);
            self.send(line);
            return pi.reply(reply, handled());
        }
        self.again();
        self.begin(&pi.log);
        if matches!(self.state, State::Failed) {
            let error = format!("/{name} isn't available in this session");
            return pi.reply(reply, Err(error));
        }
        self.commanded.insert(id, reply);
        self.send(line);
    }

    /// Whether the agent rests now.
    pub fn idle(&mut self, idle: bool, pi: &mut Pi, server: &mut Server) {
        if std::mem::replace(&mut self.idle, idle) == idle {
            return;
        }
        if idle {
            self.stop("The turn ended.", pi, server);
        } else if self.again() {
            // It hears of the turn as it starts.
            return self.begin(&pi.log);
        }
        self.send(json!({"op": "idle", "value": idle}));
    }

    /// Whether `/name` is one of its commands.
    pub fn has(&self, name: &str) -> bool {
        [EVENT, DESIGN].contains(&name)
            || self.commands.iter().any(|command| command["name"] == name)
    }

    /// Gives it the answer `response` to `dialog`, when it is one of its own.
    pub fn answered(&mut self, dialog: &str, response: &Value) -> bool {
        let Some(theirs) = self.dialogs.remove(dialog) else {
            return false;
        };
        let mut line = json!({"op": "ui_response", "id": theirs.id});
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
            self.send(json!({"op": "ui_response", "id": theirs.id, "cancelled": true}));
        }
    }
}

impl Running {
    /// These go one at a time, as in Gentle Shell.
    fn asks_the_user(&self) -> bool {
        self.tool == "gentle_ui" || self.tool.starts_with("ask_user_")
    }
}

/// Sees that `child`, whose input ended, ends too.
fn end(child: Option<Child>) -> Option<JoinHandle<()>> {
    child.map(|child| std::thread::spawn(move || host::end(child)))
}

/// Writes in `stdin` each line it is given, until there are no more to come.
fn writer(mut stdin: impl Write + Send + 'static) -> Sender<Value> {
    let (lines, given) = channel::<Value>();
    std::thread::spawn(move || {
        for line in given {
            // One that is gone says so itself.
            if stdin.write_all(format!("{line}\n").as_bytes()).is_err() {
                break;
            }
        }
    });
    lines
}

fn handled() -> Result<Value, String> {
    Ok(json!({"disposition": "handled"}))
}

/// The Agent UI mode that the event `args` sets.
fn mode_in(args: &str) -> Option<mode::Mode> {
    let event: Value = serde_json::from_str(args).ok()?;
    let mode = event["mode"].as_str().filter(|_| event["op"] == "mode")?;
    mode::Mode::parse(mode)
}

/// Node with the extensions of the user's own Gentle Shell.
fn spawn(
    cwd: &Path,
    dir: &Path,
    session: Option<&Path>,
    session_id: &str,
    mode: Option<mode::Mode>,
) -> Result<Child> {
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
    let peers = package.join(PEERS);
    if peers.is_file() {
        command.arg("--session-id").arg(session_id).arg(peers);
        // Node skips the launcher, which sets both keys to the selected home.
        // A managed install's environment below still takes precedence.
        let agent = crate::this_computer_homes().agent;
        command.env("GENTLE_PI_AGENT_HOME", &agent);
        command.env("PI_CODING_AGENT_DIR", &agent);
    }
    command.arg(dir.join(UI)).args(theirs);
    command.envs(spec.env).current_dir(cwd);
    // Without one it has the mode this session was started with.
    command.envs(mode.map(|mode| (mode::ENV, mode.id())));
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
