//! The user's own `claude`, driven through its stream-json mode: what it
//! streams, its permission requests and questions, and its control requests
//! (`initialize`, `set_model`, `interrupt`, ...). Its login is its own: it is
//! never read here, and claude says itself when there is none.

mod peers;
mod project;
mod tools;

use std::collections::HashMap;
use std::fs::File;
use std::io::{BufRead as _, BufReader};
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::Duration;

use serde_json::{Value, json};

use super::grants::{self, Guard};
use super::guard::{self, Verdict};
use super::pi::{End, Pi, Usage};
use super::questions::{Next, Questions};
use super::subagents::{Task, role};
use super::tools::{ENGRAM, STOPPED, is_memory};
use super::{
    ALLOW, ALLOW_EDITS, ALLOW_SESSION, Agent, Answer, DENY, Dialog, Link, Message, Model,
    NotSignedIn, Options, Reply, SUPER_YOLO, Spec, now_ms, permission_title, roles, uuid,
};

pub(super) const SPEC: Spec = Spec {
    kind: "claude",
    name: "Claude",
    provider: crate::remote::relay::Agent::Claude.provider(),
    program: "claude",
    install: "install Claude Code first",
    has_project_settings: project::has_settings,
    leaves_settings_out: true,
    new: |options| Box::new(Claude::new(options)),
};

/// What we asked claude and it hasn't answered.
enum Asked {
    Initialize,
    Settings,
    Context,
    Model(Reply),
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
    Interrupt,
    /// The prompt an interrupt found still queued.
    CancelPrompt,
    Withdraw(String),
    StopTask {
        id: String,
        reply: Reply,
    },
}

/// What claude asked and the user hasn't answered.
enum Waiting {
    Permission {
        input: Value,
        always: Vec<Value>,
        /// What allowing it for the session is to others.
        grants: Vec<Value>,
    },
    Questions {
        input: Value,
        questions: Questions,
    },
}

struct Request {
    id: String,
    waiting: Waiting,
}

/// A tool the model called, as claude names it.
struct Call {
    tool: String,
    input: Value,
}

pub(super) struct Claude {
    options: Options,
    asked: HashMap<String, Asked>,
    next_ask: u64,
    /// By the id of the dialog that shows it.
    requests: HashMap<String, Request>,
    calls: HashMap<String, Call>,
    /// The subagent each `Agent` call started.
    tasks: HashMap<String, String>,
    /// The prompt sent last, and the message id being streamed.
    prompt: Option<String>,
    streaming: bool,
    stop_reason: Option<String>,
    usage: Usage,
    /// The turn already showed why it failed.
    failed: bool,
    compact: Option<Reply>,
    /// Tokens before and after, once claude compacted; its summary follows.
    compacted: Option<(u64, Option<u64>)>,
    compact_result: Option<Result<Value, String>>,
    last_error: Option<String>,
}

impl Claude {
    pub fn new(options: Options) -> Self {
        Self {
            options,
            asked: HashMap::new(),
            next_ask: 0,
            requests: HashMap::new(),
            calls: HashMap::new(),
            tasks: HashMap::new(),
            prompt: None,
            streaming: false,
            stop_reason: None,
            usage: Usage::default(),
            failed: false,
            compact: None,
            compacted: None,
            compact_result: None,
            last_error: None,
        }
    }

    /// Whether a role in `super-yolo` runs where claude asks, for us to answer:
    /// it would give it every tool of its MCP servers there.
    fn answers_itself(&self) -> bool {
        self.options.is_super_yolo_role() && roles::has_some_mcp(&self.options.role_tools)
    }

    /// Whether nothing is to be asked: a role of a `super-yolo` session, or a
    /// session in it that the user isn't leaving.
    fn is_super_yolo(&self, pi: &Pi) -> bool {
        let leaving = self
            .asked
            .values()
            .any(|asked| matches!(asked, Asked::Mode { mode, .. } if mode != SUPER_YOLO));
        self.options.is_super_yolo_role() || pi.mode == SUPER_YOLO && !leaving
    }

    fn ask(&mut self, link: &mut Link, request: Value, asked: Asked) {
        self.next_ask += 1;
        let id = format!("gs-{}", self.next_ask);
        link.send(&json!({"type": "control_request", "request_id": id, "request": request}));
        self.asked.insert(id, asked);
    }

    /// Reads the model, effort and room for context that apply now.
    fn refresh(&mut self, link: &mut Link) {
        self.ask(link, json!({"subtype": "get_settings"}), Asked::Settings);
        let context = json!({"subtype": "get_context_usage"});
        self.ask(link, context, Asked::Context);
    }

    // ── What claude answers ──────────────────────────────────────────────

    /// The next message for claude, when the one before was taken back.
    fn control_response(
        &mut self,
        response: &Value,
        pi: &mut Pi,
        link: &mut Link,
    ) -> Option<Message> {
        let id = response["request_id"].as_str().unwrap_or_default();
        let asked = self.asked.remove(id)?;
        let data = &response["response"];
        let result = if response["subtype"] == "success" {
            Ok(data)
        } else {
            let error = response["error"].as_str();
            Err(error.unwrap_or("Claude refused it").to_string())
        };
        match asked {
            Asked::Initialize => initialized(data, pi),
            Asked::Settings => {
                let applied = &data["applied"];
                if let Some(model) = applied["model"].as_str() {
                    pi.model = Some(model.into());
                }
                if result.is_ok() {
                    pi.effort_is(applied["effort"].as_str());
                }
            }
            // The last of the first questions.
            Asked::Context => {
                pi.window = data["maxTokens"].as_u64().or(pi.window);
                pi.ready = true;
            }
            Asked::Model(reply) => match result {
                Ok(data) => {
                    if let Some(model) = data["model"].as_str() {
                        pi.model = Some(model.into());
                    }
                    let info = pi.model_info();
                    if info["reasoning"] != true {
                        pi.effort_is(None);
                    }
                    pi.model_chosen(reply);
                    self.refresh(link);
                }
                Err(error) => pi.reply(reply, Err(error)),
            },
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
            Asked::Interrupt => {
                // One that came before the prompt began leaves it queued, and
                // claude would go on to run it.
                let queued = data["still_queued"].as_array().into_iter().flatten();
                let prompt = self.prompt.as_deref();
                if let Some(prompt) = prompt.filter(|p| queued.clone().any(|id| id == *p)) {
                    let request =
                        json!({"subtype": "cancel_async_message", "message_uuid": prompt});
                    self.ask(link, request, Asked::CancelPrompt);
                }
            }
            Asked::CancelPrompt => {
                if data["cancelled"] == true {
                    return pi.turn_over(true);
                }
                // It began meanwhile.
                self.interrupt(link);
            }
            Asked::Withdraw(id) => pi.withdrawn(&id, data["cancelled"] == true),
            Asked::StopTask { id, reply } => {
                let result = result.map(|_| {
                    let task = pi.subagents.get(&id).map(|task| task.listed());
                    json!({"agent": task, "requested": true})
                });
                pi.reply(reply, result);
            }
        }
        None
    }

    // ── What claude asks ─────────────────────────────────────────────────

    fn control_request(&mut self, record: &Value, pi: &mut Pi, link: &mut Link) {
        let id = record["request_id"].as_str().unwrap_or_default();
        let request = &record["request"];
        if request["subtype"] != "can_use_tool" {
            let error = "Gentle Shell doesn't answer this";
            link.send(&json!({"type": "control_response",
                "response": {"subtype": "error", "request_id": id, "error": error}}));
            return;
        }
        let input = request["input"].clone();
        let tool = request["tool_name"].as_str().unwrap_or_default();
        if tool == "AskUserQuestion" {
            let mut questions = Questions::new(&input["questions"]);
            let next = questions.next();
            let waiting = Waiting::Questions { input, questions };
            self.go_through(id.into(), waiting, next, pi, link);
            return;
        }
        let name = tools::name(tool);
        if self.options.gentle.is_some() && tools::is_gentles(tool) {
            // What it does asks by itself, when it has to.
            allow(link, id, &input, &[]);
            return;
        }
        let memory = tool.strip_prefix("mcp__");
        let memory = memory.and_then(|tool| tool.strip_prefix(ENGRAM)?.strip_prefix("__"));
        if !self.options.allows(name, tool, memory.is_some()) {
            deny(link, id, "Your role doesn't have this tool.");
            return;
        }
        let args = tools::args(tool, &input);
        // Also where it runs without asking: a rule of the project's, what
        // claude guards or a policy can make it ask.
        if self.is_super_yolo(pi) {
            match guard::judge(name, &args, request) {
                Verdict::Allow => return allow(link, id, &input, &[]),
                Verdict::Deny(why) => return deny(link, id, &why),
                Verdict::Ask => {}
            }
        }
        // `--strict-mcp-config`: no other server can have that name.
        if self.options.mcp_config.is_some() && memory.is_some_and(|tool| is_memory(tool, &input)) {
            allow(link, id, &input, &[]);
            return;
        }
        let about = request["description"].as_str();
        let title = permission_title(name, &args, about);
        let suggested = &request["permission_suggestions"];
        let always = for_session(suggested);
        // A rule that comes with a folder isn't enough by itself.
        let is_all = suggested.as_array().map_or(0, Vec::len) == always.len();
        // Out of claude's sandbox it is another thing.
        let is_plain = input["dangerouslyDisableSandbox"] != true;
        let blocked = request["blocked_path"].as_str().map(String::from);
        let is_guarded = blocked.is_some() || request["decision_reason_type"] == "safetyCheck";
        let guards = is_guarded.then_some(Guard(blocked));
        if is_plain && !is_guarded && is_all && pi.grants.has(&always) {
            allow(link, id, &input, &always);
            return;
        }
        if is_plain && pi.grants.cover(name, &args, guards.as_ref()) {
            allow(link, id, &input, &[]);
            return;
        }
        let is_edits = always.iter().any(|update| update["mode"] == "acceptEdits");
        let mut grants = Vec::new();
        if is_plain {
            grants.push(json!({"claude": always}));
            grants.extend(grants::of_call(name, &args, guards.as_ref()));
            if is_edits {
                grants.extend(grants::of_folder(Path::new(&pi.log.cwd)));
            }
        }
        let mut options = vec![ALLOW.to_string(), DENY.to_string()];
        if !always.is_empty() {
            let name = if is_edits { ALLOW_EDITS } else { ALLOW_SESSION };
            options.insert(1, name.into());
        }
        let dialog = pi.ask(Dialog::Select { title, options });
        let waiting = Waiting::Permission {
            input,
            always,
            grants,
        };
        self.requests.insert(
            dialog,
            Request {
                id: id.into(),
                waiting,
            },
        );
    }

    /// Asks the next question, or gives claude the answers.
    fn go_through(
        &mut self,
        id: String,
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
                let (Waiting::Questions { mut input, .. } | Waiting::Permission { mut input, .. }) =
                    waiting;
                // Each question's text with its answer.
                let answers = answers.into_iter().map(|given| {
                    let said = given.chosen.into_iter().chain(given.own_words);
                    let said: Vec<_> = said.collect();
                    (given.question, json!(said.join(", ")))
                });
                input["answers"] = Value::Object(answers.collect());
                allow(link, &id, &input, &[]);
            }
            Next::Cancelled => deny(link, &id, "The user cancelled the questions."),
        }
    }

    // ── What claude does ─────────────────────────────────────────────────

    fn stream(&mut self, event: &Value, pi: &mut Pi, link: &mut Link) {
        match event["type"].as_str() {
            Some("message_start") => {
                self.close_unstreamed(pi);
                self.answers_as(&event["message"]["model"], pi, link);
                self.streaming = true;
                self.stop_reason = None;
                self.usage = Usage::default();
                pi.begin_message();
            }
            Some("content_block_start") => {
                pi.end_block();
                let block = &event["content_block"];
                if block["type"] == "tool_use"
                    && let (Some(id), Some(name)) = (block["id"].as_str(), block["name"].as_str())
                {
                    pi.tool_call(id, tools::name(name), None);
                }
            }
            Some("content_block_delta") => {
                let delta = &event["delta"];
                match delta["type"].as_str() {
                    Some("text_delta") => pi.text(delta["text"].as_str().unwrap_or_default()),
                    Some("thinking_delta") => {
                        pi.thinking(delta["thinking"].as_str().unwrap_or_default());
                    }
                    _ => {}
                }
            }
            Some("content_block_stop") => pi.end_block(),
            Some("message_delta") => {
                let stop = event["delta"]["stop_reason"].as_str();
                self.stop_reason = stop.map(Into::into);
                self.usage = usage(&event["usage"]);
            }
            Some("message_stop") => {
                self.streaming = false;
                let end = match self.stop_reason.take().as_deref() {
                    Some("max_tokens") => End::Length,
                    Some(_) => End::Stop,
                    // Claude ends a message it cut without a reason.
                    None => End::Aborted,
                };
                pi.end_message(end, &std::mem::take(&mut self.usage));
            }
            _ => {}
        }
    }

    /// Ends a message that came whole, without a stream to end it.
    fn close_unstreamed(&mut self, pi: &mut Pi) {
        if !self.streaming {
            pi.end_message(End::Stop, &std::mem::take(&mut self.usage));
        }
    }

    /// `model` answers: when it isn't the one we knew, everything that hangs
    /// from it is read again. The variant claude adds (`[1m]`) isn't in the
    /// messages.
    fn answers_as(&mut self, model: &Value, pi: &mut Pi, link: &mut Link) {
        let base = |id: &str| id.split('[').next().unwrap_or_default().to_string();
        let Some(model) = model.as_str().filter(|id| !id.starts_with('<')) else {
            return;
        };
        if pi.model.as_deref().map(base) != Some(base(model)) {
            pi.model = Some(model.into());
            self.refresh(link);
        }
    }

    /// One block of a model message. While it streams only a tool's input is
    /// new here; a message that never streamed is told from these.
    fn assistant(&mut self, record: &Value, pi: &mut Pi) {
        let blocks = record["message"]["content"].as_array();
        let blocks = blocks.map(Vec::as_slice).unwrap_or_default();
        if record["is_api_error_message"] == true || record["error"].is_string() {
            let error = blocks.iter().filter_map(|block| block["text"].as_str());
            self.fail(error.collect::<Vec<_>>().join("\n"), pi);
            return;
        }
        if record["local_command_run"]["command"] == "compact" && self.compact.is_some() {
            let said = blocks.iter().find_map(|block| block["text"].as_str());
            let said = said.unwrap_or_default().trim_start_matches("Error: ");
            self.compact_result = Some(Err(said.into()));
            return;
        }
        if !self.streaming {
            self.usage = usage(&record["message"]["usage"]);
        }
        for block in blocks {
            match block["type"].as_str() {
                Some("text") if !self.streaming => {
                    pi.end_block();
                    pi.text(block["text"].as_str().unwrap_or_default());
                }
                Some("thinking") if !self.streaming => {
                    pi.end_block();
                    pi.thinking(block["thinking"].as_str().unwrap_or_default());
                }
                Some("tool_use") => {
                    let (Some(id), Some(tool)) = (block["id"].as_str(), block["name"].as_str())
                    else {
                        continue;
                    };
                    let input = block["input"].clone();
                    pi.tool_call(id, tools::name(tool), Some(tools::args(tool, &input)));
                    let tool = tool.into();
                    self.calls.insert(id.into(), Call { tool, input });
                }
                _ => {}
            }
        }
    }

    /// The turn failed for `error`, shown once.
    fn fail(&mut self, mut error: String, pi: &mut Pi) {
        if std::mem::replace(&mut self.failed, true) {
            return;
        }
        if needs_login(&error) {
            error = not_signed_in().to_string();
        }
        pi.fail(error);
    }

    /// Results of tools, or a message claude takes in. Everything else in a
    /// `user` record is claude talking to the model.
    fn user(&mut self, record: &Value, pi: &mut Pi) {
        // Another session wrote it, not the user.
        if let Some(message) = peers::received(&record["origin"], now_ms()) {
            pi.custom(message);
            return;
        }
        if record["isReplay"] == true {
            if let Some(id) = record["uuid"].as_str() {
                pi.delivered(id);
            }
            return;
        }
        let blocks = record["message"]["content"].as_array();
        for block in blocks.into_iter().flatten() {
            if block["type"] != "tool_result" {
                continue;
            }
            let id = block["tool_use_id"].as_str().unwrap_or_default();
            let Some(call) = self.calls.remove(id) else {
                continue;
            };
            self.close_unstreamed(pi);
            let result = &record["tool_use_result"];
            let gentle = self.options.gentle.is_some() && tools::is_gentles(&call.tool);
            let is_error = block["is_error"] == true;
            let content = if gentle && is_error && pi.stopping() {
                // Claude's words then are for the model.
                crate::agents::tools::text(STOPPED)
            } else {
                tools::content(&call.tool, &block["content"], result)
            };
            let details = if gentle {
                let args = tools::args(&call.tool, &call.input);
                let task = pi.subagents.of_call(tools::name(&call.tool), &args);
                task.map_or(json!({}), |task| task.details())
            } else {
                let task = self.tasks.get(id).and_then(|task| pi.subagents.get(task));
                match task {
                    Some(task) => task.details(),
                    None => tools::details(&call.tool, &call.input, result),
                }
            };
            pi.tool_end(id, content, details, is_error);
        }
    }

    fn system(&mut self, record: &Value, pi: &mut Pi, link: &mut Link) {
        match record["subtype"].as_str() {
            Some("init") => self.answers_as(&record["model"], pi, link),
            Some("status") => {
                if let Some(mode) = record["permissionMode"].as_str() {
                    pi.mode_is(pi_mode(mode), "external");
                }
                if record["status"] == "compacting" {
                    pi.compaction_start("threshold");
                }
            }
            Some("compact_boundary") => {
                let data = &record["compact_metadata"];
                let before = data["pre_tokens"].as_u64().unwrap_or_default();
                self.compacted = Some((before, data["post_tokens"].as_u64()));
            }
            Some("api_retry") => {
                let number = |key: &str| record[key].as_u64().unwrap_or_default();
                let error = record["error"].as_str().unwrap_or("The provider failed");
                pi.retry(
                    number("attempt"),
                    number("max_retries"),
                    number("retry_delay_ms"),
                    error,
                );
            }
            Some("task_started" | "task_progress" | "task_notification") => {
                if record["subtype"] == "task_notification"
                    && let Some(id) = record["task_id"].as_str()
                    && let Some(status) = record["status"].as_str()
                    && pi.jobs.went(id, status)
                {
                    pi.publish_jobs();
                }
                self.subagent(record, pi);
            }
            // All that runs in the background now.
            Some("background_tasks_changed") => {
                let tasks = record["tasks"].as_array();
                if tasks.is_some_and(|tasks| pi.jobs.at_work(tasks)) {
                    pi.publish_jobs();
                }
            }
            _ => {}
        }
    }

    /// Claude's summary came after it compacted, or something else did.
    fn close_compaction(&mut self, record: &Value, pi: &mut Pi) {
        if let Some((before, after)) = self.compacted.take() {
            let summary = record["message"]["content"].as_str().unwrap_or_default();
            let result = pi.compacted(summary, before, after);
            self.compact_result = Some(Ok(result));
        }
    }

    fn subagent(&mut self, record: &Value, pi: &mut Pi) {
        let text = |key: &str| record[key].as_str();
        let Some(id) = text("task_id") else { return };
        if text("subtype") == Some("task_started") && text("task_type") == Some("local_agent") {
            let agent = role(text("subagent_type"), text("prompt"));
            pi.subagents
                .add(Task::new(id, agent, text("description"), text("prompt")));
            if let Some(call) = text("tool_use_id") {
                self.tasks.insert(call.into(), id.into());
            }
        }
        let Some(task) = pi.subagents.get(id) else {
            return;
        };
        if let Some(tokens) = record["usage"]["total_tokens"].as_u64() {
            task.tokens = tokens;
        }
        if text("subtype") == Some("task_notification") {
            task.end(match text("status") {
                Some("completed") => "completed",
                Some("stopped" | "killed") => "cancelled",
                _ => "failed",
            });
        }
        // The call's card links to it and says how it goes.
        let details = task.details();
        if let Some(call) = text("tool_use_id") {
            let step = text("description").unwrap_or_default();
            pi.tool_update(call, crate::agents::tools::text(step), details);
        }
        pi.publish_subagents();
    }

    /// What a subagent says and does, which goes to its own thread.
    fn subagent_says(&mut self, call: &str, record: &Value, pi: &mut Pi) {
        let task = self.tasks.get(call);
        let Some(task) = task.and_then(|task| pi.subagents.get(task)) else {
            return;
        };
        let blocks = record["message"]["content"].as_array();
        for block in blocks.into_iter().flatten() {
            let id = |key: &str| block[key].as_str().unwrap_or_default();
            match (record["type"].as_str(), block["type"].as_str()) {
                (Some("assistant"), Some("text")) => task.say("text", id("text")),
                (Some("assistant"), Some("thinking")) => task.say("thinking", id("thinking")),
                (Some("assistant"), Some("tool_use")) => {
                    let args = tools::args(id("name"), &block["input"]);
                    task.tool_start(id("id"), tools::name(id("name")), &args);
                }
                (Some("user"), Some("tool_result")) => {
                    let output = tools::content("", &block["content"], &Value::Null);
                    let is_error = block["is_error"] == true;
                    task.tool_end(id("tool_use_id"), &tools::plain(&output), is_error);
                }
                _ => {}
            }
        }
        if record["type"] == "assistant" {
            task.model = record["message"]["model"].as_str().map(Into::into);
        }
        pi.publish_subagents();
    }

    /// The end of a turn, or of a compaction.
    fn result(&mut self, record: &Value, pi: &mut Pi) -> Option<Message> {
        self.close_unstreamed(pi);
        self.streaming = false;
        if let Some(cost) = record["total_cost_usd"].as_f64().filter(|cost| *cost > 0.0) {
            pi.cost(cost);
        }
        let errors = record["errors"].as_array().into_iter().flatten();
        let errors: Vec<_> = errors.filter_map(Value::as_str).collect();
        let errors = errors.join("\n");
        let compacted = self.compact_result.take();
        if let Some(reply) = self.compact.take() {
            let nothing = || Err("Claude didn't compact the conversation".into());
            let result = compacted.unwrap_or_else(nothing);
            if let Err(error) = &result {
                pi.compaction_failed(error);
            }
            pi.reply(reply, result);
            return pi.idle();
        }
        // One of its own that didn't work out.
        pi.compaction_failed("Claude didn't compact the conversation");
        let aborted = pi.stopping()
            || (record["terminal_reason"].as_str()).is_some_and(|why| why.starts_with("aborted"));
        if record["is_error"] == true && !aborted {
            let error = match errors.is_empty() {
                false => &errors,
                true => record["result"].as_str().unwrap_or("Claude failed"),
            };
            self.last_error = Some(error.into());
            if pi.running {
                self.fail(error.into(), pi);
            }
        }
        self.failed = false;
        self.prompt = None;
        pi.turn_over(aborted)
    }
}

/// What a claude that resumes its conversation `native` counts its cost from:
/// the last count in its own file of it, where each one saves its own when it
/// ends unless it is killed. Without any, it counts from zero. That file has
/// all that was said too: nothing else of it is to be told.
fn saved_cost(native: &str) -> f64 {
    let saved = || {
        let own = peers::config_dir()?;
        let name = format!("{native}.jsonl");
        let mut projects = std::fs::read_dir(own.join("projects")).ok()?.flatten();
        let file = projects.find_map(|project| File::open(project.path().join(&name)).ok())?;
        let mut last = None;
        for line in BufReader::new(file).split(b'\n') {
            let line = line.ok()?;
            // It can be long: only what may be a count is parsed.
            let line = str::from_utf8(&line).ok();
            let Some(line) = line.filter(|line| line.contains("\"cost-state\"")) else {
                continue;
            };
            let state: Value = serde_json::from_str(line).unwrap_or_default();
            if state["type"] == "cost-state" && state["sessionId"] == native {
                let cost = state["totalCostUSD"].as_f64().filter(|cost| *cost >= 0.0);
                last = cost.or(last);
            }
        }
        last
    };
    saved().unwrap_or_default()
}

impl Agent for Claude {
    fn command(&mut self, cwd: &Path, pi: &mut Pi) -> anyhow::Result<Command> {
        let mut command = crate::command(self.options.program()?);
        command.current_dir(cwd);
        command.args(["-p", "--verbose"]);
        command.args(["--input-format", "stream-json"]);
        command.args(["--output-format", "stream-json"]);
        command.arg("--include-partial-messages");
        // Tells when it takes in a message sent while it worked.
        command.arg("--replay-user-messages");
        command.arg("--forward-subagent-text");
        command.args(["--thinking-display", "summarized"]);
        command.args(["--permission-prompt-tool", "stdio"]);
        // Only makes the mode available: the user picks it, or not.
        command.arg("--allow-dangerously-skip-permissions");
        // Always told: a project's settings could start it in a freer one.
        let mode = match self.answers_itself() {
            true => "normal",
            false => pi.starting_mode(),
        };
        command.args(["--permission-mode", claude_mode(mode)]);
        // `-p` asks nobody whether to trust the project: we did.
        if self.options.project_settings {
            command.args(["--setting-sources", "project,local"]);
        } else {
            command.args(["--setting-sources", ""]);
            // That leaves out its CLAUDE.md too, which is only text for the
            // model. This brings it back, and nothing that runs.
            command.arg("--add-dir").arg(cwd);
            command.env("CLAUDE_CODE_ADDITIONAL_DIRECTORIES_CLAUDE_MD", "1");
        }
        command.arg("--strict-mcp-config");
        let options = &self.options;
        let gentle = options.gentle.as_ref().map(|gentle| &gentle.config);
        let own = options.mcp_config.as_ref();
        let own = own.filter(|_| roles::has_mcp(&options.role_tools));
        let servers: Vec<_> = own.into_iter().chain(gentle).collect();
        if !servers.is_empty() {
            command.arg("--mcp-config").args(servers);
        }
        // A role's instructions go instead of the session's, which are for who
        // gives the tasks.
        let prompt = options.role_prompt.as_ref();
        let prompt = prompt.or(options.system_prompt.as_ref()).cloned();
        for (name, value) in [
            ("--settings", &options.settings),
            ("--plugin-dir", &options.plugin_dir),
            ("--append-system-prompt-file", &prompt),
        ] {
            if let Some(value) = value {
                command.arg(name).arg(value);
            }
        }
        if let Some(plugin) = &options.engram_plugin {
            command.arg("--plugin-dir").arg(plugin);
            // Its scripts run Engram by its name, and without one it refuses
            // to save anything.
            if let Some(folder) = options.engram.as_ref().and_then(|engram| engram.parent())
                && which::which("engram").is_err()
            {
                let path = std::env::var_os("PATH").unwrap_or_default();
                let folders = std::env::split_paths(&path).chain([folder.to_owned()]);
                command.env("PATH", std::env::join_paths(folders)?);
            }
        }
        if options.role_prompt.is_some() {
            // It starts no other agent.
            command.args(["--disallowedTools", "Agent,Task,Workflow"]);
        }
        if let Some(tools) = &options.role_tools {
            command.args(["--tools", &tools::built_in(tools)]);
        }
        if let Some(native) = &pi.log.native {
            command.args(["--resume", native]);
            pi.log.own_cost = saved_cost(native);
        } else {
            let native = uuid();
            command.args(["--session-id", &native]);
            pi.log.native = Some(native);
        }
        if let Some(model) = &pi.log.chosen_model {
            command.args(["--model", model]);
        }
        if let Some(level) = &pi.log.chosen_effort {
            command.args(["--effort", effort(level)]);
        }
        if options.models {
            command.arg("--no-session-persistence");
        } else if options.role_prompt.is_none() {
            // Many models have no task list without it, and Momentum starts
            // from one.
            command.env("CLAUDE_CODE_ENABLE_TODO_TOOLS", "1");
            // `TodoWrite`, which the app shows as the session's list, and not
            // the `Task*` tools.
            command.env("CLAUDE_CODE_ENABLE_TASKS", "0");
        }
        started_by_us(&mut command);
        Ok(command)
    }

    fn started(&mut self, _: &mut Pi, link: &mut Link) {
        self.ask(link, json!({"subtype": "initialize"}), Asked::Initialize);
        self.refresh(link);
    }

    fn received(
        &mut self,
        record: &Value,
        pi: &mut Pi,
        link: &mut Link,
    ) -> anyhow::Result<Option<Message>> {
        self.close_compaction(record, pi);
        if let Some(call) = record["parent_tool_use_id"].as_str() {
            self.subagent_says(call, record, pi);
            return Ok(None);
        }
        match record["type"].as_str() {
            Some("control_response") => {
                return Ok(self.control_response(&record["response"], pi, link));
            }
            Some("control_request") => {
                self.close_unstreamed(pi);
                self.control_request(record, pi, link);
            }
            Some("control_cancel_request") => {
                let id = record["request_id"].as_str().unwrap_or_default();
                let dialog = self.requests.iter().find(|(_, request)| request.id == id);
                if let Some(dialog) = dialog.map(|(dialog, _)| dialog.clone()) {
                    self.requests.remove(&dialog);
                    pi.withdraw_dialog(&dialog);
                }
            }
            Some("stream_event") => self.stream(&record["event"], pi, link),
            Some("assistant") => self.assistant(record, pi),
            Some("user") => self.user(record, pi),
            Some("system") => self.system(record, pi, link),
            Some("result") => return Ok(self.result(record, pi)),
            Some("rate_limit_event") => plan_limits(&record["rate_limit_info"], pi),
            _ => {}
        }
        Ok(None)
    }

    fn prompt(&mut self, message: &Message, link: &mut Link) {
        self.prompt = Some(message.id.clone());
        send(message, link);
    }

    fn steer(&mut self, message: &Message, link: &mut Link) -> bool {
        send(message, link);
        true
    }

    fn withdraw(&mut self, id: &str, _: &mut Pi, link: &mut Link) {
        let request = json!({"subtype": "cancel_async_message", "message_uuid": id});
        self.ask(link, request, Asked::Withdraw(id.into()));
    }

    fn interrupt(&mut self, link: &mut Link) {
        self.ask(link, json!({"subtype": "interrupt"}), Asked::Interrupt);
    }

    fn compact(&mut self, instructions: &str, reply: Reply, _: &mut Pi, link: &mut Link) {
        let text = format!("/compact {instructions}");
        let content = text.trim_end();
        link.send(&json!({"type": "user", "uuid": uuid(),
            "message": {"role": "user", "content": content}}));
        self.compact = Some(reply);
    }

    fn set_model(&mut self, id: &str, reply: Reply, link: &mut Link) {
        let request = json!({"subtype": "set_model", "model": id});
        self.ask(link, request, Asked::Model(reply));
    }

    fn set_effort(&mut self, level: &str, reply: Reply, link: &mut Link) {
        let settings = json!({"effortLevel": level});
        let level = level.into();
        let request = json!({"subtype": "apply_flag_settings", "settings": settings});
        self.ask(link, request, Asked::Effort { level, reply });
    }

    fn set_mode(&mut self, mode: &str, persist: bool, reply: Reply, _: &mut Pi, link: &mut Link) {
        let request = json!({"subtype": "set_permission_mode", "mode": claude_mode(mode)});
        let mode = mode.into();
        let asked = Asked::Mode {
            mode,
            persist,
            reply,
        };
        self.ask(link, request, asked);
    }

    fn stop_subagent(&mut self, id: &str, reply: Reply, _: &mut Pi, link: &mut Link) {
        let request = json!({"subtype": "stop_task", "task_id": id});
        let id = id.into();
        self.ask(link, request, Asked::StopTask { id, reply });
    }

    fn has_jobs(&self) -> bool {
        true
    }

    fn left(&mut self, pi: &mut Pi) {
        if pi.jobs.clear() {
            pi.publish_jobs();
        }
        if let Some(reply) = self.compact.take() {
            pi.reply(reply, Err("Another conversation was opened".into()));
        }
        for (_, asked) in self.asked.drain() {
            if let Asked::Model(reply)
            | Asked::Effort { reply, .. }
            | Asked::Mode { reply, .. }
            | Asked::StopTask { reply, .. } = asked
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
                input,
                always,
                grants,
            } => match answer {
                Answer::Value(value) if value == ALLOW => allow(link, &id, &input, &[]),
                Answer::Value(value) if value == ALLOW_SESSION || value == ALLOW_EDITS => {
                    allow(link, &id, &input, &always);
                    pi.allowed(grants);
                }
                _ => deny(link, &id, "The user denied this."),
            },
            Waiting::Questions {
                input,
                mut questions,
            } => {
                let next = questions.answer(answer);
                let waiting = Waiting::Questions { input, questions };
                self.go_through(id, waiting, next, pi, link);
            }
        }
    }

    fn last_error(&self) -> Option<&str> {
        self.last_error.as_deref()
    }
}

fn started_by_us(command: &mut Command) {
    // We say who we are, not Anthropic's own client nor its SDK.
    command.env("CLAUDE_CODE_ENTRYPOINT", "gentle-shell");
    command.env_remove("CLAUDE_AGENT_SDK_VERSION");
    // Set when Gentle Shell itself was started from claude, which then
    // takes this one for a nested session.
    command.env_remove("CLAUDECODE");
    // Its own memory: Engram is the one it uses here.
    command.env("CLAUDE_CODE_DISABLE_AUTO_MEMORY", "1");
}

/// How to start `program` in the empty folder `cwd` for one review, whose text
/// goes to its input: with no tools, MCP servers, settings of anybody (their
/// hooks and plugins among them) nor saved session, as gentle-ai's own
/// reviewer. It streams, so that whoever waits knows it is alive.
pub(super) fn reviewer(
    program: &Path,
    cwd: &Path,
    system: &str,
    model: &str,
    level: Option<&str>,
) -> Command {
    let mut command = crate::command(program);
    command.current_dir(cwd);
    command.args(["-p", "--verbose", "--output-format", "stream-json"]);
    command.arg("--include-partial-messages");
    command.args(["--thinking-display", "summarized"]);
    command.args(["--tools", "", "--permission-mode", "dontAsk"]);
    command.arg("--no-session-persistence");
    command.args(["--setting-sources", "", "--strict-mcp-config"]);
    command.args(["--system-prompt", system, "--model", model]);
    if let Some(level) = level.map(effort) {
        command.args(["--effort", level]);
    }
    started_by_us(&mut command);
    // `@path` in the change under review stays text: no file is read.
    command.env("CLAUDE_CODE_DISABLE_ATTACHMENTS", "1");
    command
}

/// Claude's effort for one of Gentle Shell's: it has neither of the lowest, and
/// takes one that its model doesn't have for the nearest below.
fn effort(level: &str) -> &str {
    match level {
        "off" | "minimal" => "low",
        level => level,
    }
}

/// Whether `error` is that nobody is signed in: its own words are for its own
/// screen, or don't say what to do.
pub(super) fn needs_login(error: &str) -> bool {
    error.contains("/login") || error.contains("OAuth session expired")
}

/// Its arguments to sign in.
pub(super) const LOGIN: [&str; 2] = ["auth", "login"];

pub(super) fn not_signed_in() -> NotSignedIn {
    let command = format!("claude {}", LOGIN.join(" "));
    let name = SPEC.name;
    NotSignedIn { name, command }
}

/// Whether somebody is, as `program` says it. It lists models either way.
pub(super) fn signed_in(program: &Path) -> bool {
    let mut command = crate::command(program);
    command.args(["auth", "status"]).stdin(Stdio::null());
    let said = crate::output_within(&mut command, Duration::from_secs(20));
    let status = said.and_then(|(_, said)| serde_json::from_str::<Value>(&said).ok());
    // One that can't say it may be.
    status.is_none_or(|status| status["loggedIn"] != false)
}

/// Claude's first answer: what it offers.
fn initialized(data: &Value, pi: &mut Pi) {
    let text = |value: &Value| value.as_str().unwrap_or_default().to_string();
    let models = data["models"].as_array().into_iter().flatten();
    for model in models {
        // Its default is one of the others.
        let id = text(&model["resolvedModel"]);
        if id.is_empty() || model["value"] == "default" || pi.models.iter().any(|m| m.id == id) {
            continue;
        }
        let efforts = model["supportedEffortLevels"].as_array().into_iter();
        pi.models.push(Model {
            id,
            name: text(&model["displayName"]),
            efforts: efforts.flatten().map(text).collect(),
        });
    }
    let commands = data["commands"].as_array().into_iter().flatten();
    pi.commands = commands
        // The app has its own for these.
        .filter(|command| command["name"] != "clear" && command["name"] != "compact")
        .map(|command| {
            json!({"name": command["name"], "description": command["description"],
                "source": "prompt"})
        })
        .collect();
    if let Some(mode) = data["current_permission_mode"].as_str() {
        pi.started_in(pi_mode(mode));
    }
}

/// What claude tells of the plan's limits, as Gentle Shell tells them.
/// Nothing when it has none of the two windows the app shows.
fn plan_limits(told: &Value, pi: &mut Pi) {
    let windows: Vec<_> = [
        ("five_hour", "5h", 5 * 3_600),
        ("seven_day", "7d", 7 * 86_400),
    ]
    .into_iter()
    .filter_map(|(name, label, seconds)| {
        let window = &told["unifiedWindows"][name];
        let resets = window["resetsAt"].as_u64().map(|seconds| seconds * 1_000);
        Some(
            json!({"label": label, "usedPercent": window["utilization"].as_f64()? * 100.0,
            "windowSeconds": seconds, "resetAt": resets}),
        )
    })
    .collect();
    if windows.is_empty() {
        return;
    }
    pi.plan_limits(
        json!([{"name": "claude", "limitReached": told["status"] == "rejected",
        "windows": windows}]),
    );
}

/// Claude's permission mode for one of Gentle Shell's.
fn claude_mode(mode: &str) -> &'static str {
    match mode {
        "auto" => "auto",
        // Edits go by themselves and the rest still asks: the nearest it has
        // to ordinary work running freely.
        "yolo" => "acceptEdits",
        SUPER_YOLO => "bypassPermissions",
        _ => "default",
    }
}

/// Claude's permission mode in Gentle Shell's names; the stricter one for
/// those it doesn't have (`plan`, `dontAsk`).
fn pi_mode(mode: &str) -> &'static str {
    match mode {
        "auto" => "auto",
        "acceptEdits" => "yolo",
        "bypassPermissions" => SUPER_YOLO,
        _ => "normal",
    }
}

fn send(message: &Message, link: &mut Link) {
    let content = if message.images.is_empty() {
        json!(message.text)
    } else {
        let images = message.images.iter().map(|image| {
            json!({"type": "image", "source":
                {"type": "base64", "media_type": image.mime, "data": image.data}})
        });
        let text = json!({"type": "text", "text": message.text});
        images.chain([text]).collect()
    };
    link.send(&json!({"type": "user", "uuid": message.id,
        "message": {"role": "user", "content": content}}));
}

/// What claude suggests to stop asking, for this session only: it would save
/// some in the project's settings. Its rules when there are any, as they are
/// the narrowest; a mode or a folder otherwise.
fn for_session(suggestions: &Value) -> Vec<Value> {
    let mut all = suggestions.as_array().cloned().unwrap_or_default();
    if all.iter().any(|update| update["type"] == "addRules") {
        all.retain(|update| update["type"] == "addRules");
    }
    for update in &mut all {
        update["destination"] = json!("session");
    }
    all
}

fn allow(link: &mut Link, id: &str, input: &Value, updates: &[Value]) {
    let mut answer = json!({"behavior": "allow", "updatedInput": input});
    if !updates.is_empty() {
        answer["updatedPermissions"] = json!(updates);
    }
    respond(link, id, answer);
}

fn deny(link: &mut Link, id: &str, message: &str) {
    respond(link, id, json!({"behavior": "deny", "message": message}));
}

fn respond(link: &mut Link, id: &str, answer: Value) {
    link.send(&json!({"type": "control_response",
        "response": {"subtype": "success", "request_id": id, "response": answer}}));
}

pub(super) fn usage(usage: &Value) -> Usage {
    let count = |key: &str| usage[key].as_u64().unwrap_or_default();
    Usage {
        input: count("input_tokens"),
        output: count("output_tokens"),
        cache_read: count("cache_read_input_tokens"),
        cache_write: count("cache_creation_input_tokens"),
        context: None,
    }
}
