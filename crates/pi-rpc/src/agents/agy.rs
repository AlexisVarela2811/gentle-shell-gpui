//! The user's own `agy` (Google Antigravity), driven over ACP (`agy acp`,
//! JSON-RPC in lines). Its login is its own: it is never read here, and when
//! there is none we say so (`login` signs in).

mod limits;
mod project;
mod tools;

use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context as _, anyhow, bail};
use gentle_core::profiles::THINKING_LEVELS;
use serde_json::{Map, Value, json};

use super::grants;
use super::guard::{self, Verdict};
use super::jobs;
use super::pi::{End, Pi, Usage};
use super::questions::{Given, Next, Questions};
use super::subagents::{Task, role};
use super::tools::{ENGRAM, RUN, text};
use super::{
    ALLOW, ALLOW_SESSION, Agent, Answer, DENY, Dialog, Link, Message, Model, NotSignedIn, Options,
    Reply, Spec, mcp, permission_title, roles, uuid,
};

pub(super) const SPEC: Spec = Spec {
    kind: "agy",
    name: "Antigravity",
    provider: crate::remote::relay::Agent::Antigravity.provider(),
    program: "agy",
    install: "install Antigravity first",
    has_project_settings: project::has_settings,
    leaves_settings_out: false,
    new: |options| Box::new(Agy::new(options)),
};

/// JSON-RPC's codes, and ACP's for a missing login.
const NO_SUCH_METHOD: i64 = -32601;
const INVALID_PARAMS: i64 = -32602;
const NOT_SIGNED_IN: i64 = -32000;

/// What a role without commands is told. agy 1.6.5 lists folders and searches
/// with commands, and a refused one ends its turn without a word.
const NO_COMMANDS: &str = "You can't run commands here: asking for one ends your work without an \
    answer. If you have no other tool to list a folder or to search, read the files you know of, \
    and say in your answer what you couldn't see.";

/// What we asked agy and it hasn't answered.
enum Asked {
    Initialize,
    /// The conversation, new or saved.
    Open,
    /// One of `Agy::setup`.
    Setup,
    /// A turn, for the message with this id, and whether it is `/usage`.
    Prompt(String, bool),
    Compact(Reply),
    /// The plan's limits, which nobody sees asked.
    Limits,
    Model(Reply),
    /// The effort the user had chosen, for the model just set with this.
    SameEffort(Reply),
    Effort {
        level: String,
        reply: Reply,
    },
    Mode {
        mode: String,
        /// Also for new sessions.
        persist: bool,
        reply: Reply,
    },
}

/// What agy asked and the user hasn't answered.
enum Waiting {
    Permission {
        /// The tool call it is for.
        call: String,
        /// What each answer is called in agy's options.
        options: Vec<(&'static str, Value)>,
        /// What allowing it for the session is to others.
        grant: Option<Value>,
    },
    Questions {
        form: Value,
        questions: Questions,
    },
}

struct Request {
    id: Value,
    waiting: Waiting,
}

/// A tool the model called: Pi's name for it, and agy's input.
struct Call {
    name: String,
    input: Value,
    /// Its arguments, when it is one of Gentle's.
    gentle: Option<Value>,
}

struct Agy {
    options: Options,
    cwd: PathBuf,
    /// The conversation's id.
    session: Value,
    asked: HashMap<u64, Asked>,
    next_ask: u64,
    /// By the id of the dialog that shows it.
    requests: HashMap<String, Request>,
    /// The names of the MCP servers agy was given.
    servers: Vec<String>,
    /// The one of ours, when it has it.
    gentle: Option<String>,
    /// Its model, effort and mode, with what each can be.
    config: Value,
    /// The models with their effort in the id, which tell the efforts of each.
    variants: Vec<String>,
    /// What this session had, to set before the first message.
    setup: VecDeque<(&'static str, String)>,
    is_set_up: bool,
    /// It told its commands, the last thing it does to open a conversation.
    has_commands: bool,
    compacts: bool,
    /// It has the command that tells the plan's limits, and it is time to ask.
    tells_limits: bool,
    limits_due: bool,
    /// The answers to `/usage` that came while they were asked: the last is of
    /// the one that ends next, ours or the user's.
    unclaimed: Vec<String>,
    /// The requests of the turn: its prompt and the messages sent since.
    turn: Vec<u64>,
    /// Those messages, once agy took them, until the model reads them.
    taken: Vec<String>,
    /// A message of the model is open, and whether the model finished it.
    writing: bool,
    finished: bool,
    /// What the turn used, until a message ends to tell it.
    usage: Usage,
    context: u64,
    calls: HashMap<String, Call>,
    /// The commands that run, with what each is called and when it began.
    commands: Vec<(String, String, u64)>,
    /// The calls of them that the user denied.
    denied: HashSet<String>,
    /// The subagent of each conversation that called a tool.
    children: HashMap<String, String>,
    /// The instructions of its role, until the first message takes them.
    role: Option<String>,
}

/// Where its sessions keep what is theirs, its login too where there is no
/// keychain.
pub(super) fn folders(options: &Options) -> impl Iterator<Item = (&'static str, &PathBuf)> {
    let gemini = options.gemini_dir.iter();
    let data = options.app_data_dir.iter();
    let gemini = gemini.map(|dir| ("--gemini-dir", dir));
    gemini.chain(data.map(|dir| ("--app-data-dir", dir)))
}

impl Agy {
    fn new(options: Options) -> Self {
        // A trusted project can have a server with any name, and we don't know
        // which of two would win: ours has one that nobody can guess.
        let ours = |_| format!("{}_{}", mcp::NAME, &uuid()[..8]);
        let gentle = options.gentle.as_ref().map(ours);
        Self {
            options,
            cwd: PathBuf::new(),
            session: Value::Null,
            asked: HashMap::new(),
            next_ask: 0,
            requests: HashMap::new(),
            servers: Vec::new(),
            gentle,
            config: Value::Null,
            variants: Vec::new(),
            setup: VecDeque::new(),
            is_set_up: false,
            has_commands: false,
            compacts: false,
            tells_limits: false,
            limits_due: true,
            unclaimed: Vec::new(),
            turn: Vec::new(),
            taken: Vec::new(),
            writing: false,
            finished: false,
            usage: Usage::default(),
            context: 0,
            calls: HashMap::new(),
            commands: Vec::new(),
            denied: HashSet::new(),
            children: HashMap::new(),
            role: None,
        }
    }

    fn ask(&mut self, link: &mut Link, method: &str, params: Value, asked: Asked) -> u64 {
        self.next_ask += 1;
        let id = self.next_ask;
        link.send(&json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}));
        self.asked.insert(id, asked);
        id
    }

    fn set(&mut self, link: &mut Link, option: &str, value: &str, asked: Asked) {
        let params = json!({"sessionId": self.session, "configId": option, "value": value});
        self.ask(link, "session/set_config_option", params, asked);
    }

    fn send(&mut self, link: &mut Link, message: &Message) {
        let images = message
            .images
            .iter()
            .map(|image| json!({"type": "image", "data": image.data, "mimeType": image.mime}));
        // It has no option for them.
        let role = self.role.take();
        let text = match role {
            Some(role) => format!("{role}\n\n# Your task\n\n{}", message.text),
            None => message.text.clone(),
        };
        let text = json!({"type": "text", "text": text});
        let prompt: Vec<_> = [text].into_iter().chain(images).collect();
        let params = json!({"sessionId": self.session, "prompt": prompt});
        let is_usage = message.text.split_whitespace().next() == Some("/usage");
        let asked = Asked::Prompt(message.id.clone(), is_usage);
        let id = self.ask(link, "session/prompt", params, asked);
        self.turn.push(id);
    }

    /// The command has the same folders, so that nothing is written in the
    /// user's own.
    fn not_signed_in(&self) -> NotSignedIn {
        let mut command = "agy acp --login".to_string();
        for (name, value) in folders(&self.options) {
            command += &format!(" {name} \"{}\"", value.display());
        }
        let name = SPEC.name;
        NotSignedIn { name, command }
    }

    /// The MCP servers of the harness's plugins, as ACP names them. agy finds
    /// them by itself too, but only waits for the ones it is given here: with
    /// any other the first message goes before their tools are there.
    fn mcp_servers(&self) -> Vec<Value> {
        let has_any = roles::has_mcp(&self.options.role_tools);
        let plugins = self.options.gemini_dir.iter().filter(|_| has_any);
        let plugins = plugins.map(|dir| dir.join("config").join("plugins"));
        let plugins = plugins.filter_map(|dir| std::fs::read_dir(dir).ok());
        let mut servers = Vec::new();
        for plugin in plugins.flatten().flatten() {
            let file = std::fs::read(plugin.path().join("mcp_config.json"));
            let file: Value = file
                .ok()
                .and_then(|file| serde_json::from_slice(&file).ok())
                .unwrap_or_default();
            for (name, server) in file["mcpServers"].as_object().into_iter().flatten() {
                let vars = server["env"].as_object().into_iter().flatten();
                let vars = vars.map(|(name, value)| json!({"name": name, "value": value}));
                let vars: Vec<_> = vars.collect();
                servers.push(json!({"name": name, "command": server["command"],
                    "args": server["args"], "env": vars}));
            }
        }
        if let (Some(gentle), Some(name)) = (&self.options.gentle, &self.gentle) {
            let vars = gentle.env.iter();
            let vars = vars.map(|(name, value)| json!({"name": name, "value": value}));
            let vars: Vec<_> = vars.collect();
            servers.push(json!({"name": name, "command": gentle.command,
                "args": mcp::Launch::ARGS, "env": vars}));
        }
        servers
    }

    // ── What agy answers ─────────────────────────────────────────────────

    fn response(
        &mut self,
        record: &Value,
        pi: &mut Pi,
        link: &mut Link,
    ) -> anyhow::Result<Option<Message>> {
        let id = record["id"].as_u64().unwrap_or_default();
        let Some(asked) = self.asked.remove(&id) else {
            return Ok(None);
        };
        let error = &record["error"];
        let result = if error.is_null() {
            Ok(&record["result"])
        } else if error["code"] == NOT_SIGNED_IN {
            Err(self.not_signed_in().to_string())
        } else {
            let why = error["message"].as_str();
            Err(why.unwrap_or("Antigravity refused it").to_string())
        };
        match asked {
            Asked::Initialize => {
                result.map_err(|error| anyhow!("Antigravity didn't start: {error}"))?;
                self.open(pi, link);
            }
            // It lost the conversation: another one hears what was said.
            Asked::Open if result.is_err() && error["code"] != NOT_SIGNED_IN && pi.log.forget() => {
                self.open(pi, link);
            }
            Asked::Open => {
                let opened = result.map_err(|why| match error["code"] == NOT_SIGNED_IN {
                    true => self.not_signed_in().into(),
                    false => anyhow!("Antigravity couldn't open the conversation: {why}"),
                })?;
                self.opened(opened, pi)?;
                self.set_up(pi, link);
            }
            Asked::Setup => {
                match result {
                    Ok(result) => self.configured(&result["configOptions"], pi),
                    Err(error) => pi.warn(&error),
                }
                self.set_up(pi, link);
            }
            Asked::Prompt(message, is_usage) => {
                let result = result.cloned();
                // Nobody waits for the answer of one that was stopped.
                let is_stopped =
                    matches!(&result, Ok(result) if result["stopReason"] == "cancelled");
                if is_usage
                    && !is_stopped
                    && let Some(said) = self.unclaimed.pop()
                {
                    self.says(&json!({"content": {"text": said}}), pi);
                }
                self.forget_unclaimed();
                return Ok(self.answered_prompt(id, message, result, pi));
            }
            Asked::Compact(reply) => {
                match result {
                    Ok(result) if result["stopReason"] == "end_turn" && !pi.stopping() => {
                        let before = pi.log.totals.context.unwrap_or_default();
                        // Neither is told.
                        let summary = "Antigravity made a summary of the conversation, which it \
                            doesn't show.";
                        let result = pi.compacted_unseen(summary, before);
                        pi.reply(reply, Ok(result));
                    }
                    result => {
                        let error = result.err();
                        let error = error.unwrap_or("The conversation wasn't compacted".into());
                        pi.compaction_failed(&error);
                        pi.reply(reply, Err(error));
                    }
                }
                return Ok(pi.idle());
            }
            Asked::Limits => {
                // Another one there is the user's, still to end. Which is whose
                // isn't told, and both say the same.
                let answer = result.ok().and_then(|_| self.unclaimed.pop());
                self.forget_unclaimed();
                let limits = answer.map(|answer| limits::read(&answer));
                let limits = limits.unwrap_or_default();
                if !limits.is_empty() {
                    pi.plan_limits(json!(limits));
                }
            }
            Asked::Model(reply) => match result {
                Ok(result) => {
                    self.configured(&result["configOptions"], pi);
                    // agy goes back to the one each model begins with.
                    let asked = self.asked.iter().filter_map(|(id, asked)| match asked {
                        Asked::Effort { level, .. } => Some((id, level.as_str())),
                        _ => None,
                    });
                    // One chosen since is still to be answered.
                    let newer = asked.max().map(|(_, level)| level);
                    let level = newer.or(pi.log.chosen_effort.as_deref());
                    let level = level.and_then(|level| pi.nearest_effort(level));
                    match level.filter(|level| self.current("thought_level") != Some(level)) {
                        Some(level) => {
                            self.set(link, "thought_level", &level, Asked::SameEffort(reply));
                        }
                        None => pi.model_chosen(reply),
                    }
                }
                Err(error) => pi.reply(reply, Err(error)),
            },
            Asked::SameEffort(reply) => {
                match result {
                    Ok(result) => self.configured(&result["configOptions"], pi),
                    Err(error) => pi.warn(&error),
                }
                pi.model_chosen(reply);
            }
            Asked::Effort { level, reply } => match result {
                Ok(_) => pi.effort_chosen(&level, reply),
                Err(error) => pi.reply(reply, Err(error)),
            },
            Asked::Mode {
                mode,
                persist,
                reply,
            } => match result {
                Ok(_) => pi.mode_chosen(&mode, persist, reply),
                Err(error) => pi.reply(reply, Err(error)),
            },
        }
        Ok(None)
    }

    /// Asks for the plan's limits when it is time and nothing goes on. agy
    /// answers beside what it does, without the model, and keeps neither the
    /// question nor the answer in the conversation.
    fn ask_limits(&mut self, pi: &Pi, link: &mut Link) {
        let is_time = self.limits_due && self.tells_limits && pi.ready && !pi.busy();
        if is_time && !self.asks_limits() {
            self.limits_due = false;
            let prompt = json!([{"type": "text", "text": "/usage"}]);
            let params = json!({"sessionId": self.session, "prompt": prompt});
            self.ask(link, "session/prompt", params, Asked::Limits);
        }
    }

    /// Lets go of the answers nobody waits for any more.
    fn forget_unclaimed(&mut self) {
        let mut asked = self.asked.values();
        if !asked.any(|asked| matches!(asked, Asked::Limits | Asked::Prompt(_, true))) {
            self.unclaimed.clear();
        }
    }

    fn asks_limits(&self) -> bool {
        let mut asked = self.asked.values();
        asked.any(|asked| matches!(asked, Asked::Limits))
    }

    // ── Opening the conversation ─────────────────────────────────────────

    fn open(&mut self, pi: &Pi, link: &mut Link) {
        let servers = self.mcp_servers();
        let names = servers.iter().filter_map(|server| server["name"].as_str());
        self.servers = names.map(String::from).collect();
        if self.servers.iter().any(|name| name == ENGRAM) {
            self.servers.push(tools::PLUGINS_ENGRAM.into());
        }
        let mut params = json!({"cwd": self.cwd, "mcpServers": servers});
        let method = match &pi.log.native {
            Some(native) => {
                params["sessionId"] = json!(native);
                // `session/load` would tell the whole history again.
                "session/resume"
            }
            None => "session/new",
        };
        self.ask(link, method, params, Asked::Open);
    }

    fn opened(&mut self, result: &Value, pi: &mut Pi) -> anyhow::Result<()> {
        let native = result["sessionId"].as_str().map(String::from);
        let Some(native) = native.or(pi.log.native.take()) else {
            bail!("Antigravity opened a conversation without an id");
        };
        self.session = json!(native);
        pi.log.native = Some(native);
        let variants = result["models"]["availableModels"].as_array();
        let variants = variants.into_iter().flatten();
        let variants = variants.filter_map(|model| model["modelId"].as_str());
        self.variants = variants.map(String::from).collect();
        self.configured(&result["configOptions"], pi);
        let log = &pi.log;
        let mode = agy_mode(pi.starting_mode());
        let chosen = [
            ("model", log.chosen_model.clone()),
            ("thought_level", log.chosen_effort.clone()),
            // Always one, so that no setting starts it in a freer one.
            ("mode", Some(mode.into())),
        ];
        let chosen = chosen.into_iter();
        self.setup = chosen
            .filter_map(|(id, value)| Some((id, value?)))
            .collect();
        Ok(())
    }

    /// Sets the next thing that isn't as this session had it. One at a time:
    /// the efforts there are depend on the model.
    fn set_up(&mut self, pi: &mut Pi, link: &mut Link) {
        while let Some((option, mut value)) = self.setup.pop_front() {
            if option == "thought_level" {
                // The model may have others, or none.
                let Some(nearest) = pi.nearest_effort(&value) else {
                    if value != "off" {
                        let model = pi.model_info();
                        let name = model["name"].as_str().unwrap_or_default();
                        pi.warn(&format!("{name} has no {value} effort"));
                    }
                    continue;
                };
                value = nearest;
            }
            if self.current(option) != Some(&value) {
                self.set(link, option, &value, Asked::Setup);
                return;
            }
        }
        let current = self.current("mode").unwrap_or_default();
        let mode = match agy_mode(pi.starting_mode()) == current {
            true if pi.starting_mode() == "super-yolo" => "super-yolo",
            _ => pi_mode(current),
        };
        pi.started_in(mode);
        self.is_set_up = true;
        pi.ready = self.has_commands;
    }

    fn option(&self, id: &str) -> Option<&Value> {
        self.config.as_array()?.iter().find(|o| o["id"] == id)
    }

    fn current(&self, option: &str) -> Option<&str> {
        self.option(option)?["currentValue"].as_str()
    }

    /// Its model, effort and mode are now `options`.
    fn configured(&mut self, options: &Value, pi: &mut Pi) {
        if !options.is_array() {
            return;
        }
        self.config = options.clone();
        let models = self.option("model").map(|model| &model["options"]);
        let models = models.and_then(Value::as_array).into_iter().flatten();
        pi.models = models
            .filter_map(|model| {
                let id = model["value"].as_str()?;
                let has = |level: &&&str| self.variants.contains(&format!("{id}-{level}"));
                let efforts = THINKING_LEVELS.iter().filter(has);
                Some(Model {
                    id: id.into(),
                    name: model["name"].as_str().unwrap_or(id).into(),
                    efforts: efforts.map(|level| level.to_string()).collect(),
                })
            })
            .collect();
        pi.model = self.current("model").map(String::from);
        pi.effort_is(self.current("thought_level"));
        if self.is_set_up
            && let Some(mode) = self.current("mode")
        {
            pi.mode_is(told(pi, mode), "external");
        }
    }

    /// Whether nothing is to be asked: a role of a `super-yolo` session, or a
    /// session in it that the user isn't leaving.
    fn is_super_yolo(&self, pi: &Pi) -> bool {
        let leaving = self
            .asked
            .values()
            .any(|asked| matches!(asked, Asked::Mode { mode, .. } if mode != "super-yolo"));
        self.options.is_super_yolo_role() || pi.mode == "super-yolo" && !leaving
    }

    // ── A turn ───────────────────────────────────────────────────────────

    /// agy is done with the request `id`, which sent `message`. A message sent
    /// while it works takes the turn over: agy ends the request before at once
    /// and goes on under the new one.
    fn answered_prompt(
        &mut self,
        id: u64,
        message: String,
        result: Result<Value, String>,
        pi: &mut Pi,
    ) -> Option<Message> {
        let at = self.turn.iter().position(|sent| *sent == id)?;
        self.turn.remove(at);
        if at > 0 {
            // The turn goes on without it.
            pi.returned(&message);
            return None;
        }
        if let Ok(result) = &result {
            let used = |key: &str| result["usage"][key].as_u64().unwrap_or_default();
            self.usage.input += used("inputTokens");
            self.usage.output += used("outputTokens");
            self.usage.cache_read += used("cachedReadTokens");
            self.usage.cache_write += used("cachedWriteTokens");
        }
        if let Some(next) = self.turn.first() {
            if let Some(Asked::Prompt(message, _)) = self.asked.get(next) {
                self.taken.push(message.clone());
            }
            return None;
        }
        let reason = result.as_ref().map(|r| r["stopReason"].as_str());
        let aborted = pi.stopping() || matches!(reason, Ok(Some("cancelled")));
        self.end_message(
            match reason {
                _ if aborted => End::Aborted,
                Ok(Some("max_tokens")) => End::Length,
                _ => End::Stop,
            },
            pi,
        );
        self.deliver(pi);
        if !aborted {
            match result {
                Err(error) => pi.fail(error),
                Ok(result) => match result["stopReason"].as_str() {
                    Some("end_turn" | "max_tokens") | None => {}
                    Some(reason) => pi.fail(format!("Antigravity stopped: {reason}")),
                },
            }
        }
        // It waits for its subagents before it ends a turn.
        let running = pi.subagents.running();
        for id in &running {
            if let Some(task) = pi.subagents.get(id) {
                task.end(if aborted { "cancelled" } else { "completed" });
            }
        }
        if !running.is_empty() {
            pi.publish_subagents();
        }
        self.in_background(pi);
        self.calls.clear();
        self.denied.clear();
        self.requests.clear();
        self.limits_due = true;
        pi.turn_over(aborted)
    }

    fn end_message(&mut self, end: End, pi: &mut Pi) {
        if std::mem::take(&mut self.writing) {
            self.usage.context = (self.context > 0).then_some(self.context);
            pi.end_message(end, &std::mem::take(&mut self.usage));
            // What the turn used isn't what the context has.
            self.tell_context(pi);
        }
        self.finished = false;
    }

    fn tell_context(&self, pi: &mut Pi) {
        if self.context > 0 {
            pi.context(self.context);
        }
    }

    /// Shows the messages agy took while it worked.
    fn deliver(&mut self, pi: &mut Pi) {
        for message in std::mem::take(&mut self.taken) {
            pi.delivered(&message);
        }
    }

    /// The model says or thinks something: in the message it was writing, or
    /// in one that has read what the user sent meanwhile.
    fn says(&mut self, update: &Value, pi: &mut Pi) {
        self.in_background(pi);
        if self.finished {
            self.end_message(End::Stop, pi);
        }
        if !self.writing {
            self.deliver(pi);
        }
        self.writing = true;
        let text = update["content"]["text"].as_str().unwrap_or_default();
        if update["sessionUpdate"] == "agent_thought_chunk" {
            pi.thinking(text);
        } else {
            pi.text(text);
        }
    }

    /// The commands that run go on without the model waiting for them: it took
    /// another step, or ended its turn. agy doesn't say so, and tells the end of
    /// each as of any other.
    fn in_background(&mut self, pi: &mut Pi) {
        let mut changed = false;
        for (id, label, started) in self.commands.drain(..) {
            changed |= pi.jobs.goes_on(&id, &label, started);
        }
        if changed {
            pi.publish_jobs();
        }
    }

    /// What `update` tells of a command of the main agent's.
    fn command_runs(&mut self, update: &Value, pi: &mut Pi) {
        let id = update["toolCallId"].as_str().unwrap_or_default();
        if update["status"] == "completed" || update["status"] == "failed" {
            self.commands.retain(|(known, ..)| known != id);
            // agy gives -1 to one that was stopped.
            let code = update["rawOutput"]["exit_code"].as_i64();
            let code = code.and_then(|code| i32::try_from(code).ok());
            if pi.jobs.ends(id, code.filter(|code| *code != -1)) {
                pi.publish_jobs();
            }
        } else if !self.turn.is_empty()
            && update["sessionUpdate"] == "tool_call"
            && update["name"] == "run_command"
            && !id.contains(':')
        {
            let input = &update["rawInput"];
            let label = input["toolSummary"].as_str();
            let label = label.or(input["CommandLine"].as_str()).unwrap_or_default();
            self.commands.push((id.into(), label.into(), jobs::now()));
        }
    }

    /// A tool call, told again each time its status changes.
    fn tool(&mut self, update: &Value, pi: &mut Pi) {
        let id = update["toolCallId"].as_str().unwrap_or_default();
        if !self.calls.contains_key(id) {
            let (name, args) = tools::call(update, &self.servers, self.gentle.as_deref());
            let gentle = tools::is_gentles(update, self.gentle.as_deref());
            let call = Call {
                name: name.into(),
                input: update["rawInput"].clone(),
                gentle: gentle.then(|| args.clone()),
            };
            self.calls.insert(id.into(), call);
            // `conversation:call` is a subagent's.
            match id.split_once(':') {
                Some((child, _)) => self.child_calls(child, id, name, &args, pi),
                None => self.calls(id, name, args, gentle, pi),
            }
        }
        if update["status"] != "completed" && update["status"] != "failed" {
            return;
        }
        let failed = tools::failed(update);
        let content = match failed && self.denied.contains(id) {
            // agy's own words are for the model.
            true => text("The user denied this."),
            false => tools::content(update),
        };
        if let Some((child, _)) = id.split_once(':') {
            let task = self.children.get(child);
            if let Some(task) = task.and_then(|task| pi.subagents.get(task)) {
                let output = content[0]["text"].as_str().unwrap_or_default();
                task.tool_end(id, output, failed);
                pi.publish_subagents();
            }
            return;
        }
        if self.finished {
            // Of one still running from a message before.
            self.end_message(End::Stop, pi);
        }
        let call = &self.calls[id];
        let details = if let Some(args) = &call.gentle {
            let task = pi.subagents.of_call(&call.name, args);
            task.map_or(json!({}), |task| task.details())
        } else if let Some(task) = pi.subagents.get(id) {
            if failed {
                task.end("failed");
            }
            task.details()
        } else {
            tools::details(&call.name, &call.input, update)
        };
        let is_agent = call.name == RUN && call.gentle.is_none();
        pi.tool_end(id, content, details, failed);
        if is_agent && failed {
            pi.publish_subagents();
        }
    }

    /// The model calls a tool. Its message ends there: agy tells the call
    /// after everything else in it, and runs it at once. `gentle`: it is one
    /// of Gentle's, which shows its own agents.
    fn calls(&mut self, id: &str, name: &str, args: Value, gentle: bool, pi: &mut Pi) {
        if !self.writing {
            self.deliver(pi);
        }
        self.writing = true;
        let agent = (name == RUN && !gentle).then(|| {
            let text = |key: &str| args[key].as_str();
            let agent = text("agent").unwrap_or_else(|| role(None, text("prompt")));
            Task::new(id, agent, text("label"), text("prompt"))
        });
        pi.tool_call(id, name, Some(args));
        self.end_message(End::Stop, pi);
        if let Some(agent) = agent {
            pi.subagents.add(agent);
            pi.publish_subagents();
        }
    }

    /// A subagent calls a tool, which agy only tells when it needs permission.
    /// It names the subagent's conversation and not the call that started it:
    /// when more than one could be, its tools aren't shown.
    fn child_calls(&mut self, child: &str, id: &str, name: &str, args: &Value, pi: &mut Pi) {
        if !self.children.contains_key(child) {
            let mut free = pi.subagents.running();
            free.retain(|task| !self.children.values().any(|known| known == task));
            let [task] = &*free else { return };
            self.children.insert(child.into(), task.clone());
        }
        if let Some(task) = pi.subagents.get(&self.children[child]) {
            task.tool_start(id, name, args);
            pi.publish_subagents();
        }
    }

    fn update(&mut self, update: &Value, pi: &mut Pi) {
        let kind = update["sessionUpdate"].as_str();
        if let Some("tool_call" | "tool_call_update") = kind {
            self.command_runs(update, pi);
            // The card of one that outlived its turn was left there.
            let id = update["toolCallId"].as_str().unwrap_or_default();
            if pi.jobs.knows(id) && !self.calls.contains_key(id) {
                return;
            }
        }
        match kind {
            Some("available_commands_update") => {
                let commands = update["availableCommands"].as_array();
                let commands = commands.into_iter().flatten();
                // A role has nobody to show them to.
                self.tells_limits = self.options.role_prompt.is_none()
                    && commands.clone().any(|command| command["name"] == "usage");
                let (compact, commands): (Vec<_>, Vec<_>) =
                    commands.partition(|command| command["name"] == "compact");
                self.compacts = !compact.is_empty();
                let commands = commands.into_iter().map(|command| {
                    json!({"name": command["name"], "description": command["description"],
                        "source": "prompt"})
                });
                pi.commands = commands.collect();
                self.has_commands = true;
                pi.ready = self.is_set_up;
            }
            Some("config_option_update") => self.configured(&update["configOptions"], pi),
            Some("current_mode_update") => {
                if let Some(mode) = update["currentModeId"].as_str() {
                    pi.mode_is(told(pi, mode), "external");
                }
            }
            Some("usage_update") => {
                // It comes when the model ends a step, before the calls of it.
                self.in_background(pi);
                pi.window = update["size"].as_u64().or(pi.window);
                self.finished = self.writing;
                self.context = update["used"].as_u64().unwrap_or_default();
                if !pi.compacting {
                    self.tell_context(pi);
                }
            }
            Some("agent_message_chunk") if self.asks_limits() && limits::is_answer(update) => {
                let text = update["content"]["text"].as_str().unwrap_or_default();
                self.unclaimed.push(text.into());
            }
            // The rest is a turn's. After it ends, which a stop does at once,
            // nothing would end what these start.
            _ if self.turn.is_empty() => {}
            Some("agent_message_chunk" | "agent_thought_chunk") => self.says(update, pi),
            Some("tool_call" | "tool_call_update") => self.tool(update, pi),
            _ => {}
        }
    }

    // ── What agy asks ────────────────────────────────────────────────────

    fn request(&mut self, record: &Value, pi: &mut Pi, link: &mut Link) {
        let (id, params) = (record["id"].clone(), &record["params"]);
        match record["method"].as_str() {
            Some("session/request_permission") => {
                let call = &params["toolCall"];
                let (name, args) = tools::call(call, &self.servers, self.gentle.as_deref());
                let of_kind = |kind: &str| {
                    let offered = params["options"].as_array().into_iter().flatten();
                    let mut offered = offered.filter(|option| option["kind"] == kind);
                    Some(offered.next()?["optionId"].clone())
                };
                let choose =
                    |option: Value| json!({"outcome": {"outcome": "selected", "optionId": option}});
                // What Gentle's do asks by itself, when it has to.
                if tools::is_gentles(call, self.gentle.as_deref())
                    && let Some(yes) = of_kind("allow_once")
                {
                    return respond(link, &id, choose(yes));
                }
                let raw = call["name"].as_str().unwrap_or_default();
                let is_engrams = tools::of_engram(call).is_some();
                if !self.options.allows(name, raw, is_engrams) {
                    let no = of_kind("reject_once").map(choose);
                    let cancelled = json!({"outcome": {"outcome": "cancelled"}});
                    return respond(link, &id, no.unwrap_or(cancelled));
                }
                // Settings of the project, or the user's own that agy loads as
                // such, could have a server of the same name.
                let is_known = !tools::is_of_a_server(call) || !project::loads_settings(&self.cwd);
                if self.is_super_yolo(pi) {
                    match guard::judge(name, &args, call) {
                        Verdict::Allow if is_known => {
                            if let Some(yes) = of_kind("allow_once") {
                                return respond(link, &id, choose(yes));
                            }
                        }
                        Verdict::Deny(why) => {
                            // It has no room for the reason: the user reads it.
                            pi.warn(&why);
                            let no = of_kind("reject_once").map(choose);
                            let cancelled = json!({"outcome": {"outcome": "cancelled"}});
                            return respond(link, &id, no.unwrap_or(cancelled));
                        }
                        Verdict::Allow | Verdict::Ask => {}
                    }
                }
                if tools::is_memory(call)
                    && is_known
                    && let Some(yes) = of_kind("allow_once")
                {
                    return respond(link, &id, choose(yes));
                }
                // Elsewhere the same command is another one, and a server's tool
                // can have the name of one of agy's.
                let cwd = &call["rawInput"]["Cwd"];
                let is_ours =
                    (cwd.is_null() || *cwd == json!(self.cwd)) && !tools::is_of_a_server(call);
                if is_ours
                    && pi.grants.cover(name, &args, None)
                    && let Some(yes) = of_kind("allow_once")
                {
                    return respond(link, &id, choose(yes));
                }
                let grant = grants::of_call(name, &args, None).filter(|_| is_ours);
                let title = permission_title(name, &args, call["rawInput"]["toolSummary"].as_str());
                let offered = params["options"].as_array().into_iter().flatten();
                let options: Vec<_> = offered
                    .filter_map(|option| {
                        let label = match option["kind"].as_str()? {
                            "allow_once" => ALLOW,
                            "allow_always" => ALLOW_SESSION,
                            "reject_once" => DENY,
                            _ => return None,
                        };
                        Some((label, option["optionId"].clone()))
                    })
                    .collect();
                let labels = options.iter().map(|(label, _)| label.to_string());
                let options_shown = labels.collect();
                let dialog = pi.ask(Dialog::Select {
                    title,
                    options: options_shown,
                });
                let waiting = Waiting::Permission {
                    call: call["toolCallId"].as_str().unwrap_or_default().into(),
                    options,
                    grant,
                };
                self.requests.insert(dialog, Request { id, waiting });
            }
            Some("elicitation/create") => {
                let form = params["requestedSchema"]["properties"].clone();
                let asked = asked_in(&form);
                if asked.is_empty() {
                    refuse(link, &id, INVALID_PARAMS, "Gentle Shell can't show this");
                    return;
                }
                let mut questions = Questions::new(&json!(asked));
                let next = questions.next();
                let waiting = Waiting::Questions { form, questions };
                self.go_through(id, waiting, next, pi, link);
            }
            _ => refuse(link, &id, NO_SUCH_METHOD, "Gentle Shell doesn't do this"),
        }
    }

    /// Asks the next question, or gives agy the answers.
    fn go_through(
        &mut self,
        id: Value,
        waiting: Waiting,
        next: Next,
        pi: &mut Pi,
        link: &mut Link,
    ) {
        match next {
            Next::Ask(dialog) => {
                let dialog = pi.ask(dialog);
                self.requests.insert(dialog, Request { id, waiting });
            }
            Next::Answered(answers) => {
                let content = match &waiting {
                    Waiting::Questions { form, .. } => filled_in(form, answers),
                    Waiting::Permission { .. } => json!({}),
                };
                respond(link, &id, json!({"action": "accept", "content": content}));
            }
            Next::Cancelled => cancel(link, &Request { id, waiting }),
        }
    }
}

impl Agent for Agy {
    fn command(&mut self, cwd: &Path, _: &mut Pi) -> anyhow::Result<Command> {
        self.cwd = cwd.into();
        if let Some(file) = &self.options.role_prompt {
            let role = std::fs::read_to_string(file);
            let mut role = role.with_context(|| format!("Couldn't read {}", file.display()))?;
            if !self.options.allows("bash", "run_command", false) {
                role += &format!("\n\n{NO_COMMANDS}");
            }
            self.role = Some(role);
        }
        let mut command = crate::command(self.options.program()?);
        command.current_dir(cwd);
        command.arg("acp");
        for (name, value) in folders(&self.options) {
            command.arg(name).arg(value);
        }
        Ok(command)
    }

    fn started(&mut self, _: &mut Pi, link: &mut Link) {
        let params = json!({"protocolVersion": 1,
            "clientInfo": {"name": "gentle-shell", "version": env!("CARGO_PKG_VERSION")},
            // Its questions come as forms; without this it writes them down.
            "clientCapabilities": {"elicitation": {"form": {}}}});
        self.ask(link, "initialize", params, Asked::Initialize);
    }

    fn received(
        &mut self,
        record: &Value,
        pi: &mut Pi,
        link: &mut Link,
    ) -> anyhow::Result<Option<Message>> {
        if record["method"] == "session/update" {
            self.update(&record["params"]["update"], pi);
        } else if record["method"].is_string() {
            if !record["id"].is_null() {
                self.request(record, pi, link);
            }
        } else if let Some(next) = self.response(record, pi, link)? {
            return Ok(Some(next));
        }
        self.ask_limits(pi, link);
        Ok(None)
    }

    fn prompt(&mut self, message: &Message, link: &mut Link) {
        self.send(link, message);
    }

    fn steer(&mut self, message: &Message, link: &mut Link) -> bool {
        // It refuses them while it waits for an answer.
        let takes = self.requests.is_empty();
        if takes {
            self.send(link, message);
        }
        takes
    }

    fn withdraw(&mut self, id: &str, pi: &mut Pi, _: &mut Link) {
        // The model may be reading it already.
        pi.withdrawn(id, false);
    }

    fn interrupt(&mut self, link: &mut Link) {
        let params = json!({"sessionId": self.session});
        link.send(&json!({"jsonrpc": "2.0", "method": "session/cancel", "params": params}));
        for (_, request) in self.requests.drain() {
            cancel(link, &request);
        }
    }

    fn compact(&mut self, instructions: &str, reply: Reply, pi: &mut Pi, link: &mut Link) {
        let refused = if !self.compacts {
            Some("Antigravity can't compact this conversation")
        } else if !pi.log.resumes {
            // Nothing in its own conversation: it would be an ordinary message
            // for the model. What was said with another agent, it reads with
            // the next one.
            let said = pi.log.messages().is_ok_and(|said| !said.is_empty());
            Some(if said {
                "Antigravity hasn't read this conversation yet: send a message, then compact"
            } else {
                "There is nothing to compact yet"
            })
        } else if !instructions.trim().is_empty() {
            Some("Antigravity takes no instructions to compact")
        } else {
            None
        };
        if let Some(error) = refused {
            pi.compaction_failed(error);
            pi.reply(reply, Err(error.into()));
            return;
        }
        let prompt = json!([{"type": "text", "text": "/compact"}]);
        let params = json!({"sessionId": self.session, "prompt": prompt});
        self.ask(link, "session/prompt", params, Asked::Compact(reply));
    }

    fn set_model(&mut self, id: &str, reply: Reply, link: &mut Link) {
        self.set(link, "model", id, Asked::Model(reply));
    }

    fn set_effort(&mut self, level: &str, reply: Reply, link: &mut Link) {
        let asked = Asked::Effort {
            level: level.into(),
            reply,
        };
        self.set(link, "thought_level", level, asked);
    }

    fn set_mode(&mut self, mode: &str, persist: bool, reply: Reply, _: &mut Pi, link: &mut Link) {
        let theirs = agy_mode(mode);
        let mode = mode.into();
        let asked = Asked::Mode {
            mode,
            persist,
            reply,
        };
        self.set(link, "mode", theirs, asked);
    }

    fn stop_subagent(&mut self, _: &str, reply: Reply, pi: &mut Pi, _: &mut Link) {
        let error = "Antigravity can't stop one subagent: stop the whole turn";
        pi.reply(reply, Err(error.into()));
    }

    fn has_jobs(&self) -> bool {
        true
    }

    fn left(&mut self, pi: &mut Pi) {
        self.commands.clear();
        if pi.jobs.clear() {
            pi.publish_jobs();
        }
        for (_, asked) in self.asked.drain() {
            if let Asked::Model(reply)
            | Asked::SameEffort(reply)
            | Asked::Effort { reply, .. }
            | Asked::Mode { reply, .. }
            | Asked::Compact(reply) = asked
            {
                pi.reply(reply, Err("Another conversation was opened".into()));
            }
        }
    }

    fn answered(&mut self, dialog: &str, answer: Answer, pi: &mut Pi, link: &mut Link) {
        let Some(Request { id, waiting }) = self.requests.remove(dialog) else {
            return;
        };
        match waiting {
            Waiting::Permission {
                call,
                options,
                grant,
            } => {
                let label = match &answer {
                    Answer::Value(value) => value,
                    Answer::Cancelled => DENY,
                };
                let chosen = options.iter().find(|(known, _)| *known == label);
                let Some((label, option)) = chosen else {
                    let waiting = Waiting::Permission {
                        call,
                        options,
                        grant,
                    };
                    return cancel(link, &Request { id, waiting });
                };
                let outcome = json!({"outcome": "selected", "optionId": option});
                respond(link, &id, json!({"outcome": outcome}));
                if *label == DENY {
                    self.denied.insert(call);
                } else if *label == ALLOW_SESSION {
                    pi.allowed(grant.into_iter().collect());
                }
            }
            Waiting::Questions {
                form,
                mut questions,
            } => {
                let next = questions.answer(answer);
                let waiting = Waiting::Questions { form, questions };
                self.go_through(id, waiting, next, pi, link);
            }
        }
    }
}

/// Deletes what agy keeps of its conversation `id`, which nobody spoke in.
pub(super) fn forget(options: &Options, id: &str) {
    let (Some(gemini), Some(data)) = (&options.gemini_dir, &options.app_data_dir) else {
        return;
    };
    // It is part of the paths deleted.
    if id.is_empty() || !id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-') {
        return;
    }
    let data = gemini.join(data);
    let _ = std::fs::remove_dir_all(data.join("brain").join(id));
    for file in ["db", "db-wal", "db-shm"] {
        let _ = std::fs::remove_file(data.join("conversations").join(format!("{id}.{file}")));
    }
}

/// agy's permission mode for one of Gentle Shell's. It has none that never
/// asks: `super-yolo` runs where it asks the most, and we answer, so that what
/// stays blocked in it is.
fn agy_mode(mode: &str) -> &'static str {
    match mode {
        "auto" => "auto",
        // Edits go by themselves and the rest still asks, as with claude.
        "yolo" => "accept-edits",
        _ => "default",
    }
}

/// The mode the session is in, now that agy says it is in `theirs`.
fn told(pi: &Pi, theirs: &str) -> &'static str {
    match pi.mode == "super-yolo" && theirs == agy_mode("super-yolo") {
        true => "super-yolo",
        false => pi_mode(theirs),
    }
}

/// agy's permission mode in Gentle Shell's names; the stricter one for those
/// it doesn't have (`plan`).
fn pi_mode(mode: &str) -> &'static str {
    match mode {
        "auto" => "auto",
        "accept-edits" => "yolo",
        _ => "normal",
    }
}

/// The options of a question in agy's form: each with its value and title.
fn choices(field: &Value) -> Option<&Vec<Value>> {
    let one = field["oneOf"].as_array();
    one.or_else(|| field["items"]["anyOf"].as_array())
}

/// The questions in agy's form. Beside each there is a field for the user's
/// own words, `<name>_other`.
fn asked_in(form: &Value) -> Vec<Value> {
    let fields = form.as_object().into_iter().flatten();
    fields
        .filter_map(|(_, field)| {
            let options = choices(field)?.iter();
            let options: Vec<_> = options.map(|o| json!({"label": o["title"]})).collect();
            Some(json!({"question": field["title"], "options": options,
                "multiSelect": field["type"] == "array"}))
        })
        .collect()
}

/// agy's form with the answers, which are in the order of [`asked_in`].
fn filled_in(form: &Value, answers: Vec<Given>) -> Value {
    let fields = form.as_object().into_iter().flatten();
    let fields = fields.filter_map(|(name, field)| Some((name, field, choices(field)?)));
    let mut content = Map::new();
    for ((name, field, choices), given) in fields.zip(answers) {
        let of = |label: &String| {
            let choice = choices.iter().find(|choice| choice["title"] == **label);
            choice.map(|choice| choice["const"].clone())
        };
        let mut chosen: Vec<_> = given.chosen.iter().filter_map(of).collect();
        if field["type"] == "array" {
            content.insert(name.clone(), json!(chosen));
        } else if let Some(chosen) = chosen.pop() {
            content.insert(name.clone(), chosen);
        }
        if let Some(own_words) = given.own_words {
            content.insert(format!("{name}_other"), json!(own_words));
        }
    }
    Value::Object(content)
}

/// Tells agy the user won't answer `request`.
fn cancel(link: &mut Link, request: &Request) {
    let answer = match request.waiting {
        Waiting::Permission { .. } => json!({"outcome": {"outcome": "cancelled"}}),
        Waiting::Questions { .. } => json!({"action": "cancel"}),
    };
    respond(link, &request.id, answer);
}

fn respond(link: &mut Link, id: &Value, result: Value) {
    link.send(&json!({"jsonrpc": "2.0", "id": id, "result": result}));
}

fn refuse(link: &mut Link, id: &Value, code: i64, message: &str) {
    let error = json!({"code": code, "message": message});
    link.send(&json!({"jsonrpc": "2.0", "id": id, "error": error}));
}
