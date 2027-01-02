//! The Pi side of a session: what the agent does, told in Pi's records and
//! kept in the session file. An [`Agent`](super::Agent) calls these methods in
//! the order things happen; the order Pi's readers need is kept here.

use std::collections::{HashMap, HashSet, VecDeque};
use std::io::Write as _;
use std::path::Path;
use std::time::Instant;

use gentle_core::profiles::{clamp_level, thinking_levels};
use serde_json::{Value, json};

use super::desktop::JOBS_UPDATE;
use super::grants::Grants;
use super::jobs::Jobs;
use super::log::Log;
use super::mcp::{Card, Given};
use super::profile::Profile;
use super::subagents::Subagents;
use super::{Answer, Dialog, Message, Model, Reply, now_ms};
use crate::{desktop_rpc, permission_mode};

/// The mode new sessions begin in now: another one can have changed it.
fn default_mode() -> &'static str {
    permission_mode::default_mode().map_or("normal", |mode| mode.id())
}

/// What a model message used.
#[derive(Default)]
pub(super) struct Usage {
    pub input: u64,
    pub output: u64,
    pub cache_read: u64,
    pub cache_write: u64,
    /// The tokens in the context then, when they aren't the sum of these.
    pub context: Option<u64>,
}

/// How a model message ended.
pub(super) enum End {
    Stop,
    /// It ran out of room.
    Length,
    Aborted,
    Error(String),
}

enum Block {
    Text(String),
    Thinking(String),
    /// `args` once they are known; a call that never got them is dropped.
    Tool {
        id: String,
        name: String,
        args: Option<Value>,
    },
}

/// The model message being written.
struct Open {
    blocks: Vec<Block>,
    /// The last block still takes text.
    growing: bool,
    timestamp: i64,
}

struct Queued {
    message: Message,
    /// The agent has it, and says when it takes it in.
    sent: bool,
}

/// What waits for the end of the message being written.
enum Held {
    Dialog(Value),
    Custom(Value),
    ToolEnd {
        id: String,
        content: Value,
        details: Value,
        is_error: bool,
    },
}

/// A call without a result yet, by Pi's name.
struct Running {
    name: String,
    args: Value,
    start: Instant,
}

/// A `clear_queue` waiting for the agent to say what it gave back.
struct Clearing {
    reply: Reply,
    waiting: HashSet<String>,
    steering: Vec<String>,
    follow_up: Vec<String>,
}

pub(super) struct Pi {
    pub log: Log,
    pub provider: &'static str,
    /// The agent answered its first questions: what it offers is known.
    pub ready: bool,
    pub models: Vec<Model>,
    pub commands: Vec<Value>,
    /// The current model's id, once known.
    pub model: Option<String>,
    pub effort: Option<String>,
    pub window: Option<u64>,
    /// The permission mode, in Gentle Shell's names.
    pub mode: String,
    /// What the user allowed for the session.
    pub grants: Grants,
    pub running: bool,
    pub compacting: bool,
    /// How many times the agent could lose what it was told: a compaction, or a
    /// run that failed.
    pub losses: u32,
    pub subagents: Subagents,
    pub jobs: Jobs,
    /// The output is gone: nobody reads any more.
    pub broken: bool,
    /// Nobody reads records: the output is for something else.
    pub silent: bool,
    /// The effort to set now, for that one.
    pub then_effort: Option<(String, Reply)>,
    aborts: Vec<Reply>,
    /// The turn's message carries the note of what the agent missed, and the
    /// model hasn't said anything yet.
    handed: bool,
    turn: bool,
    open: Option<Open>,
    held: Vec<Held>,
    /// What the user ran while the agent works: it goes after its turn, as no
    /// provider takes it between a call and its result.
    ran: Vec<Value>,
    tools: HashMap<String, Running>,
    /// What we answered to calls of our tools, for their cards: the agent may
    /// not say it, or not all.
    pub given: Vec<Given>,
    /// The calls that go on after their first answer, by the id it gave: one
    /// that waits for it shows as the same call.
    pub again: HashMap<String, (String, Value)>,
    dialogs: HashSet<String>,
    steering: VecDeque<Queued>,
    follow_up: VecDeque<Message>,
    clearing: Option<Clearing>,
    retrying: bool,
    next_ui: u64,
    /// The Desktop RPC events sent.
    pub events: u64,
    /// The plan's limits as last told.
    limits: Option<Value>,
}

/// Writes a record, whole: any thread can.
pub(super) fn write(record: &Value) -> std::io::Result<()> {
    let mut out = std::io::stdout().lock();
    writeln!(out, "{record}").and_then(|()| out.flush())
}

impl Running {
    /// Whether `card` is of this call, which has the id `id`.
    fn is_of(&self, id: &str, card: &Card) -> bool {
        match &card.id {
            Some(known) => known == id,
            None => card.tool == self.name && card.args == self.args,
        }
    }
}

impl Pi {
    pub fn new(log: Log, provider: &'static str) -> Self {
        Self {
            log,
            provider,
            ready: false,
            models: Vec::new(),
            commands: Vec::new(),
            model: None,
            effort: None,
            window: None,
            mode: "normal".into(),
            grants: Grants::default(),
            running: false,
            compacting: false,
            losses: 0,
            subagents: Subagents::default(),
            jobs: Jobs::default(),
            broken: false,
            silent: false,
            then_effort: None,
            aborts: Vec::new(),
            handed: false,
            turn: false,
            open: None,
            held: Vec::new(),
            ran: Vec::new(),
            tools: HashMap::new(),
            given: Vec::new(),
            again: HashMap::new(),
            dialogs: HashSet::new(),
            steering: VecDeque::new(),
            follow_up: VecDeque::new(),
            clearing: None,
            retrying: false,
            next_ui: 0,
            events: 0,
            limits: None,
        }
    }

    /// Another conversation, with a new agent process behind it.
    pub fn replace_log(&mut self, log: Log) {
        // The tab stays attached. Report the grant ending while the outgoing
        // mode is still known, not the next agent's startup placeholder.
        self.clear_mode_grants();
        let old = std::mem::replace(self, Self::new(log, self.provider));
        // Ids and numbers go on: the app is the same.
        self.next_ui = old.next_ui;
        self.events = old.events;
        self.broken = old.broken;
        // The plan is the user's, not the conversation's.
        self.limits = old.limits;
    }

    // ── Writing ──────────────────────────────────────────────────────────

    pub fn emit(&mut self, record: &Value) {
        if !self.silent {
            self.broken |= write(record).is_err();
        }
    }

    pub fn reply(&mut self, reply: Reply, result: Result<Value, String>) {
        match reply {
            Reply::Rpc { id, command } => {
                let mut record = json!({"type": "response", "id": id, "command": command,
                    "success": result.is_ok()});
                match result {
                    Ok(Value::Null) => {}
                    Ok(data) => record["data"] = data,
                    Err(error) => record["error"] = json!(error),
                }
                self.emit(&record);
            }
            Reply::Desktop { id, code } => {
                let mut record = json!({"schema": desktop_rpc::SCHEMA, "kind": "response",
                    "requestId": id, "ok": result.is_ok()});
                match result {
                    Ok(data) => record["data"] = data,
                    Err(error) => record["error"] = json!({"code": code, "message": error}),
                }
                self.widget(desktop_rpc::WIDGET_KEY, &record);
            }
            Reply::Switch { id, session } => {
                let result = match result {
                    Ok(data) if data["cancelled"] == true => {
                        Ok(json!({"id": session, "changed": false, "cancelled": true}))
                    }
                    Ok(_) => Ok(json!({"id": session, "changed": true})),
                    // The reason names files of this machine.
                    Err(_) => Err("The conversation couldn't be opened".into()),
                };
                let code = "sessions_unavailable";
                self.reply(Reply::Desktop { id, code }, result);
            }
            Reply::Profile {
                id,
                name,
                label,
                effort,
                set,
            } => {
                let runs = format!("This session now runs on {label}");
                let note = match (result, effort, set) {
                    (Ok(_), Some(level), _) => {
                        let reply = Reply::Profile {
                            id,
                            name,
                            label,
                            effort: None,
                            set: Some(level.clone()),
                        };
                        self.then_effort = Some((level, reply));
                        return;
                    }
                    (Ok(_), None, Some(level)) => format!("{runs} · {level}."),
                    (Ok(_), None, None) => format!("{runs}."),
                    (Err(why), _, Some(level)) => format!(
                        "{runs}, but its thinking level could not be set to {level}: {why}."
                    ),
                    (Err(why), effort, None) => {
                        // The conversation says the profile's: it keeps these.
                        self.save_model();
                        if effort.is_some() {
                            self.save_effort();
                        }
                        format!("This session could not switch to {label}: {why}.")
                    }
                };
                self.profile_applied(id, &name, &format!("\n{note}"));
            }
        }
    }

    /// The answer to `apply_profile`, as Gentle Shell's: `name` is the
    /// session's now, and `note` says what became of its model.
    pub fn profile_applied(&mut self, id: Value, name: &str, note: &str) {
        let text = format!("This session now uses \"{name}\".{note}");
        let data = json!({"profile": name, "mode": "session", "status": "applied",
            "notes": [{"level": "info", "text": text}]});
        self.reply(Reply::Desktop { id, code: "" }, Ok(data));
        let data = json!({"profile": name, "mode": "session", "source": "desktop"});
        self.desktop_event("profile_applied", data);
    }

    fn ui_id(&mut self) -> String {
        self.next_ui += 1;
        format!("u{}", self.next_ui)
    }

    fn widget(&mut self, key: &str, line: &Value) {
        let id = self.ui_id();
        self.emit(
            &json!({"type": "extension_ui_request", "id": id, "method": "setWidget",
            "widgetKey": key, "widgetLines": [line.to_string()]}),
        );
    }

    /// A Desktop RPC event.
    pub fn desktop_event(&mut self, event: &str, data: Value) {
        self.events += 1;
        let record = json!({"schema": desktop_rpc::SCHEMA, "kind": "event", "seq": self.events,
            "event": event, "data": data});
        self.widget(desktop_rpc::WIDGET_KEY, &record);
    }

    /// The limits of the user's plan are these now, as Gentle Shell tells them.
    pub fn plan_limits(&mut self, limits: Value) {
        let snapshot = json!({"provider": self.provider, "status": "ok", "fetchedAt": now_ms(),
            "limits": limits});
        self.limits = Some(json!({"source": "response", "snapshots": [snapshot]}));
        self.tell_limits();
    }

    /// Tells the last known limits, when there are any.
    pub fn tell_limits(&mut self) {
        if let Some(limits) = self.limits.clone() {
            self.desktop_event("rate_limit", limits);
        }
    }

    /// Something the user should know that is no part of the talk.
    pub fn warn(&mut self, message: &str) {
        self.notify(message, "warning");
    }

    /// The same, when nothing is wrong.
    pub fn inform(&mut self, message: &str) {
        self.notify(message, "info");
    }

    fn notify(&mut self, message: &str, kind: &str) {
        let id = self.ui_id();
        self.emit(
            &json!({"type": "extension_ui_request", "id": id, "method": "notify",
            "message": message, "notifyType": kind}),
        );
    }

    /// Adds to the session file. The talk goes on when that fails, and says so.
    pub fn save(&mut self, kind: &str, fields: Value) {
        let saved = self.log.append(kind, fields);
        self.saved(saved);
    }

    pub fn cost(&mut self, total: f64) {
        let saved = self.log.cost(total);
        self.saved(saved);
    }

    /// How many tokens the context has, for an agent whose messages don't tell.
    pub fn context(&mut self, tokens: u64) {
        let saved = self.log.context(tokens);
        self.saved(saved);
    }

    fn saved(&mut self, saved: anyhow::Result<()>) {
        if let Err(error) = saved {
            self.warn(&format!("{error:#}"));
        }
    }

    // ── What the agent offers ────────────────────────────────────────────

    /// The current model as Pi describes one. Before the agent names it, the
    /// one the user chose, the one that answered last here, or a stand-in the
    /// first message replaces.
    pub fn model_info(&self) -> Value {
        let known = self.model.as_deref();
        let before = self.log.chosen_model.as_ref();
        let before = before.or(self.log.last_model.as_ref());
        let id = known.or(before.map(String::as_str));
        let model = self.models.iter().find(|m| Some(&*m.id) == id);
        let mut info = match (model, id) {
            (Some(model), _) => model.info(self.provider),
            (None, id) => Model::unlisted(id.unwrap_or("default")).info(self.provider),
        };
        info["contextWindow"] = json!(self.window.unwrap_or_default());
        info
    }

    pub fn thinking_level(&self) -> &str {
        let chosen = self.log.chosen_effort.as_deref();
        self.effort.as_deref().or(chosen).unwrap_or("off")
    }

    /// The effort of the current model for `level`: that one, or the nearest it
    /// has. None when it has no efforts.
    pub fn nearest_effort(&self, level: &str) -> Option<String> {
        let levels = thinking_levels(&self.model_info());
        (levels != ["off"]).then(|| clamp_level(level, &levels))
    }

    /// The effort changed.
    pub fn effort_is(&mut self, effort: Option<&str>) {
        let before = self.thinking_level().to_string();
        self.effort = Some(effort.unwrap_or("off").into());
        if self.thinking_level() != before {
            let level = self.effort.clone();
            self.emit(&json!({"type": "thinking_level_changed", "level": level}));
        }
    }

    /// The permission mode is now `mode`; `source` as Desktop RPC names it.
    pub fn mode_is(&mut self, mode: &str, source: &str) {
        if mode == self.mode {
            return;
        }
        let previous = std::mem::replace(&mut self.mode, mode.into());
        self.tell_permissions(Some(&previous), source, false);
    }

    pub fn permission_state(&self) -> Value {
        let mut data = json!({"mode": self.mode, "default_mode": default_mode()});
        if self.grants.folder_edits() {
            data["folder_edits"] = json!(true);
        }
        data
    }

    fn tell_permissions(&mut self, previous: Option<&str>, source: &str, persisted: bool) {
        let mut data = self.permission_state();
        data["previous_mode"] = json!(previous.unwrap_or(&self.mode));
        data["persisted"] = json!(persisted);
        data["source"] = json!(source);
        self.desktop_event("permission_mode_changed", data);
    }

    /// The model is now the one the user chose with `reply`.
    pub fn model_chosen(&mut self, reply: Reply) {
        self.save_model();
        let info = self.model_info();
        self.reply(reply, Ok(info));
    }

    fn save_model(&mut self) {
        let change = json!({"provider": self.provider, "modelId": self.model_info()["id"]});
        self.save("model_change", change);
    }

    fn save_effort(&mut self) {
        let change = json!({"provider": self.provider, "thinkingLevel": self.thinking_level()});
        self.save("thinking_level_change", change);
    }

    /// The effort is now the one the user chose with `reply`.
    pub fn effort_chosen(&mut self, level: &str, reply: Reply) {
        self.effort_is(Some(level));
        self.save_effort();
        self.reply(reply, Ok(Value::Null));
    }

    /// The permission mode is now the one the user chose with `reply`, and with
    /// `persist` the one new sessions begin in. One that can't be saved is this
    /// session's all the same.
    pub fn mode_chosen(&mut self, mode: &str, persist: bool, reply: Reply) {
        let before = default_mode();
        if self.log.chosen_mode.as_deref() != Some(mode) {
            let saved = self.log.mode(mode);
            self.saved(saved);
        }
        let chosen = permission_mode::known(mode).filter(|_| persist);
        let kept = chosen
            .map(|mode| permission_mode::save_default_mode(&crate::resolve_homes().config, mode));
        let persisted = matches!(kept, Some(Ok(())));
        let now = default_mode();
        let changed = self.mode != mode || now != before;
        let mut data = json!({"mode": mode, "default_mode": now, "persisted": persisted,
            "changed": changed});
        if let Some(Err(error)) = kept {
            let message = format!("Default permission mode unchanged: {error}");
            data["persist_error"] = json!({"code": "default_unchanged", "message": message});
        }
        self.reply(reply, Ok(data));
        if changed {
            let previous = std::mem::replace(&mut self.mode, mode.into());
            self.tell_permissions(Some(&previous), "desktop", persisted);
        }
    }

    /// Whether the agent has rules of the profile from now on.
    pub fn has_rules(&mut self, hold: bool) {
        let saved = self.log.rules(hold);
        self.saved(saved);
    }

    /// The session's profile is `profile`, from now on.
    pub fn profile_is(&mut self, profile: &Profile) {
        let saved = self.log.profile_is(profile);
        self.saved(saved);
    }

    // A grant can change what runs without asking even when the mode stays put.
    pub fn add_grants(&mut self, grants: Vec<Value>) -> Vec<Value> {
        let before = self.grants.folder_edits();
        let added = self.grants.add(grants);
        if !before && self.grants.folder_edits() {
            self.tell_permissions(None, "external", false);
        }
        added
    }

    pub fn clear_mode_grants(&mut self) {
        let before = self.grants.folder_edits();
        self.grants.mode_chosen();
        if before {
            self.tell_permissions(None, "external", false);
        }
    }

    /// The user allowed `grants` for the session. Whoever starts us keeps them,
    /// for the agent that goes on with it.
    pub fn allowed(&mut self, grants: Vec<Value>) {
        let grants = self.add_grants(grants);
        if !grants.is_empty() {
            self.desktop_event("allowed_for_session", json!({"grants": grants}));
        }
    }

    /// The permission mode to start with: the one chosen in this session, else
    /// the one that asks.
    pub fn starting_mode(&self) -> &str {
        self.log.chosen_mode.as_deref().unwrap_or("normal")
    }

    /// The permission mode it started with.
    pub fn started_in(&mut self, mode: &str) {
        self.mode = mode.into();
    }

    /// Tells what the subagents do.
    pub fn publish_subagents(&mut self) {
        let activity = self.subagents.activity();
        self.widget("gentle-agents", &activity);
        let list = self.subagents.list();
        self.desktop_event("agents_update", list);
    }

    pub fn publish_jobs(&mut self) {
        let list = self.jobs.list();
        self.desktop_event(JOBS_UPDATE, list);
    }

    // ── A run ────────────────────────────────────────────────────────────

    fn begin_run(&mut self) {
        if !self.running {
            self.running = true;
            // Of calls that never showed.
            self.given.clear();
            self.emit(&json!({"type": "agent_start"}));
        }
        self.begin_turn();
    }

    fn begin_turn(&mut self) {
        if !self.turn {
            self.turn = true;
            self.emit(&json!({"type": "turn_start"}));
        }
    }

    fn end_turn(&mut self) {
        if self.turn && self.open.is_none() && self.tools.is_empty() {
            self.turn = false;
            self.emit(&json!({"type": "turn_end", "message": {}, "toolResults": []}));
        }
    }

    /// Before a message goes to the agent: the note of what it missed, to go
    /// with it. A command can't take one, and leaves it for the next.
    pub fn handover(&mut self, is_command: bool, cwd: &Path) -> Option<String> {
        self.handed = false;
        self.save_ran();
        if is_command && !self.log.caught_up {
            return None;
        }
        let note = match self.log.handover(cwd) {
            Ok(Some(note)) => note,
            Ok(None) => {
                let saved = self.log.catch_up();
                self.saved(saved);
                return None;
            }
            Err(error) => {
                self.warn(&format!("{error:#}"));
                return None;
            }
        };
        self.handed = true;
        Some(note)
    }

    /// The user said `message`, which starts a run or joins the one going.
    pub fn user(&mut self, message: &Message) {
        self.begin_run();
        if message.hidden {
            return;
        }
        let content = if message.images.is_empty() {
            json!(message.text)
        } else {
            let text = json!({"type": "text", "text": message.text});
            let images = message
                .images
                .iter()
                .map(|image| json!({"type": "image", "data": image.data, "mimeType": image.mime}));
            std::iter::once(text).chain(images).collect()
        };
        let message = json!({"role": "user", "content": content, "timestamp": now_ms()});
        self.whole_message(message);
    }

    /// The user ran a command, which `message` tells. Who asked for it shows it.
    pub fn ran(&mut self, message: Value) {
        self.ran.push(message);
        if !self.busy() {
            self.save_ran();
        }
    }

    /// Keeps the commands that waited.
    pub fn save_ran(&mut self) {
        for message in std::mem::take(&mut self.ran) {
            self.save("message", json!({"message": message}));
        }
    }

    /// An extension's `message`, which shows as its card.
    pub fn custom(&mut self, message: Value) {
        if self.open.is_some() {
            self.held.push(Held::Custom(message));
            return;
        }
        self.emit(&json!({"type": "message_start", "message": message}));
        self.emit(&json!({"type": "message_end", "message": message}));
        let mut entry = json!({});
        for key in ["customType", "content", "display", "details"] {
            if !message[key].is_null() {
                entry[key] = message[key].clone();
            }
        }
        self.save("custom_message", entry);
    }

    /// A message that isn't streamed.
    fn whole_message(&mut self, message: Value) {
        self.emit(&json!({"type": "message_start", "message": message}));
        self.emit(&json!({"type": "message_end", "message": message}));
        self.save("message", json!({"message": message}));
    }

    /// A model message begins, when none is open.
    pub fn begin_message(&mut self) {
        if self.open.is_some() {
            return;
        }
        self.begin_run();
        if std::mem::take(&mut self.handed) {
            // The model answers: it has read the note.
            let saved = self.log.catch_up();
            self.saved(saved);
        }
        self.end_retry(None);
        let timestamp = now_ms();
        let message = self.assistant(json!([]), &Usage::default(), "pending", timestamp);
        self.emit(&json!({"type": "message_start", "message": message}));
        self.open = Some(Open {
            blocks: Vec::new(),
            growing: false,
            timestamp,
        });
    }

    fn assistant(&self, content: Value, usage: &Usage, stop: &str, timestamp: i64) -> Value {
        let total = usage.input + usage.output + usage.cache_read + usage.cache_write;
        // Pi takes it for the size of the context.
        let total = usage.context.unwrap_or(total);
        let model = self.model_info();
        json!({"role": "assistant", "content": content, "provider": self.provider,
            "model": model["id"], "usage": {"input": usage.input, "output": usage.output,
                "cacheRead": usage.cache_read, "cacheWrite": usage.cache_write,
                "totalTokens": total,
                "cost": {"input": 0, "output": 0, "cacheRead": 0, "cacheWrite": 0, "total": 0}},
            "stopReason": stop, "timestamp": timestamp})
    }

    fn update(&mut self, event: Value) {
        self.emit(&json!({"type": "message_update", "assistantMessageEvent": event}));
    }

    pub fn text(&mut self, delta: &str) {
        self.grow(delta, "text", Block::Text(String::new()));
    }

    pub fn thinking(&mut self, delta: &str) {
        self.grow(delta, "thinking", Block::Thinking(String::new()));
    }

    /// Adds `delta` to the last block, or to `empty` as a new one when that
    /// is of another `kind`.
    fn grow(&mut self, delta: &str, kind: &str, empty: Block) {
        if delta.is_empty() {
            return;
        }
        self.begin_message();
        let same = self.open.as_ref().is_some_and(|open| {
            let last = open.blocks.last().map(std::mem::discriminant);
            open.growing && last == Some(std::mem::discriminant(&empty))
        });
        if !same {
            self.end_block();
        }
        let Some(open) = &mut self.open else { return };
        if !same {
            open.blocks.push(empty);
            open.growing = true;
        }
        if let Some(Block::Text(text) | Block::Thinking(text)) = open.blocks.last_mut() {
            text.push_str(delta);
        }
        let index = open.blocks.len() - 1;
        if !same {
            self.update(json!({"type": format!("{kind}_start"), "contentIndex": index}));
        }
        self.update(
            json!({"type": format!("{kind}_delta"), "contentIndex": index, "delta": delta}),
        );
    }

    /// What comes next is another block.
    pub fn end_block(&mut self) {
        let Some(open) = self.open.as_mut().filter(|open| open.growing) else {
            return;
        };
        open.growing = false;
        let (kind, text) = match open.blocks.last() {
            Some(Block::Text(text)) => ("text_end", text.clone()),
            Some(Block::Thinking(text)) => ("thinking_end", text.clone()),
            _ => return,
        };
        let index = open.blocks.len() - 1;
        self.update(json!({"type": kind, "contentIndex": index, "content": text}));
    }

    /// The message calls the tool `name` (Pi's name). A second time for the
    /// same call only brings its arguments.
    pub fn tool_call(&mut self, id: &str, name: &str, args: Option<Value>) {
        self.begin_message();
        self.end_block();
        let task = args.as_ref().and_then(|args| args["task_id"].as_str());
        let (name, args) = match task.and_then(|task| self.again.get(task)) {
            Some((name, args)) => (name.clone(), Some(args.clone())),
            None => (name.to_string(), args),
        };
        let Some(open) = &mut self.open else { return };
        let known = open.blocks.iter_mut().find_map(|block| match block {
            Block::Tool {
                id: known,
                name,
                args,
            } if known == id => Some((name, args)),
            _ => None,
        });
        if let Some(known) = known {
            (*known.0, *known.1) = (name, args);
            return;
        }
        let index = open.blocks.len();
        open.blocks.push(Block::Tool {
            id: id.into(),
            name: name.clone(),
            args,
        });
        self.update(
            json!({"type": "toolcall_start", "contentIndex": index, "id": id, "toolName": name}),
        );
    }

    /// The model message ends, its tools start, and what waited for it goes.
    pub fn end_message(&mut self, end: End, usage: &Usage) {
        self.end_block();
        let Some(open) = self.open.take() else { return };
        let mut content = Vec::new();
        let mut calls = Vec::new();
        for block in open.blocks {
            content.push(match block {
                Block::Text(text) => json!({"type": "text", "text": text}),
                Block::Thinking(text) => json!({"type": "thinking", "thinking": text}),
                Block::Tool { args: None, .. } => continue,
                Block::Tool {
                    id,
                    name,
                    args: Some(args),
                } => {
                    let call =
                        json!({"type": "toolCall", "id": id, "name": name, "arguments": args});
                    calls.push((id, name, args));
                    call
                }
            });
        }
        let stop = match &end {
            End::Stop if !calls.is_empty() => "toolUse",
            End::Stop => "stop",
            End::Length => "length",
            End::Aborted => "aborted",
            End::Error(_) => "error",
        };
        let mut message = self.assistant(json!(content), usage, stop, open.timestamp);
        if let End::Error(error) = end {
            message["errorMessage"] = json!(error);
        }
        self.emit(&json!({"type": "message_end", "message": message}));
        self.save("message", json!({"message": message}));
        for (id, name, args) in calls {
            self.emit(
                &json!({"type": "tool_execution_start", "toolCallId": id, "toolName": name,
                "args": args}),
            );
            let start = Instant::now();
            self.tools.insert(id, Running { name, args, start });
        }
        for held in std::mem::take(&mut self.held) {
            match held {
                Held::Dialog(record) => self.emit(&record),
                Held::Custom(message) => self.custom(message),
                Held::ToolEnd {
                    id,
                    content,
                    details,
                    is_error,
                } => self.tool_end(&id, content, details, is_error),
            }
        }
        self.end_turn();
    }

    /// The running call that `card` is of.
    pub fn card(&self, card: &Card) -> Option<String> {
        let mut tools = self.tools.iter();
        let found = tools.find(|(id, tool)| tool.is_of(id, card));
        found.map(|(id, _)| id.clone())
    }

    /// Everything a running tool has given so far.
    pub fn tool_update(&mut self, id: &str, content: Value, details: Value) {
        if let Some(Running { name, .. }) = self.tools.get(id) {
            let record = json!({"type": "tool_execution_update", "toolCallId": id,
                "toolName": name, "args": {},
                "partialResult": {"content": content, "details": details}});
            self.emit(&record);
        }
    }

    /// A tool ended with `content`, Pi's blocks.
    pub fn tool_end(&mut self, id: &str, content: Value, details: Value, is_error: bool) {
        if self.open.is_some() {
            // Its message is still being written: tools run meanwhile.
            self.held.push(Held::ToolEnd {
                id: id.into(),
                content,
                details,
                is_error,
            });
            return;
        }
        let Some(tool) = self.tools.remove(id) else {
            return;
        };
        let mut ours = self.given.iter();
        let ours = ours.position(|given| tool.is_of(id, &given.card));
        let ours = ours.map(|at| self.given.remove(at));
        let (content, details, is_error) = match ours {
            Some(ours) => (ours.content, ours.details.unwrap_or(details), ours.is_error),
            None => (content, details, is_error),
        };
        let Running { name, start, .. } = tool;
        self.emit(
            &json!({"type": "tool_execution_end", "toolCallId": id, "toolName": name,
            "result": {"content": content, "details": details}, "isError": is_error,
            "durationMs": start.elapsed().as_millis() as u64}),
        );
        self.whole_message(
            json!({"role": "toolResult", "toolCallId": id, "toolName": name,
            "content": content, "details": details, "isError": is_error, "timestamp": now_ms()}),
        );
        self.end_turn();
    }

    /// The provider failed and the agent tries again.
    pub fn retry(&mut self, attempt: u64, most: u64, delay_ms: u64, error: &str) {
        self.retrying = true;
        self.emit(
            &json!({"type": "auto_retry_start", "attempt": attempt, "maxAttempts": most,
            "delayMs": delay_ms, "errorMessage": error}),
        );
    }

    fn end_retry(&mut self, failed: Option<&str>) {
        if std::mem::take(&mut self.retrying) {
            let mut record = json!({"type": "auto_retry_end", "success": failed.is_none()});
            if let Some(error) = failed {
                record["finalError"] = json!(error);
            }
            self.emit(&record);
        }
    }

    /// The run failed for `error`, which the talk shows.
    pub fn fail(&mut self, error: String) {
        self.losses += 1;
        self.end_retry(Some(&error));
        self.handed = false;
        self.begin_message();
        self.end_message(End::Error(error), &Usage::default());
    }

    // ── Stopping, settling and the queue ─────────────────────────────────

    pub fn busy(&self) -> bool {
        self.running || self.compacting
    }

    /// A stop was asked for and is on its way.
    pub fn stopping(&self) -> bool {
        !self.aborts.is_empty()
    }

    /// Answers `reply` when what goes on has stopped.
    pub fn stop(&mut self, reply: Reply) {
        self.aborts.push(reply);
    }

    /// The agent is done with a turn. The message to send it next, if one
    /// waits; otherwise the run settles, unless the agent still has one.
    pub fn turn_over(&mut self, aborted: bool) -> Option<Message> {
        if !self.running {
            return None;
        }
        let aborted = aborted || self.stopping();
        self.end_message(End::Aborted, &Usage::default());
        if !aborted {
            if self.agent_has_queued() {
                return None;
            }
            if let Some(message) = self.take_queued() {
                return Some(message);
            }
        }
        self.settle(aborted);
        // A stop that left messages queued goes on with them, as Pi's does.
        self.take_queued()
    }

    fn settle(&mut self, aborted: bool) {
        self.tools.clear();
        self.end_turn();
        self.running = false;
        self.save_ran();
        self.end_retry(None);
        if aborted {
            self.dialogs.clear();
        }
        self.emit(&json!({"type": "agent_end", "messages": [], "willRetry": false}));
        let mut settled = json!({"type": "agent_settled", "aborted": aborted});
        // For who started it as a role: its messages don't tell.
        let cost = self.log.totals.cost;
        if cost > 0.0 {
            settled["cost"] = json!(cost);
        }
        self.emit(&settled);
        self.answer_aborts();
    }

    fn answer_aborts(&mut self) {
        for reply in std::mem::take(&mut self.aborts) {
            self.reply(reply, Ok(Value::Null));
        }
    }

    /// The agent is gone, or about to be: whatever ran ends here.
    pub fn cut(&mut self, aborted: bool) {
        self.end_message(End::Aborted, &Usage::default());
        if self.running {
            self.settle(aborted);
        }
        self.save_ran();
        self.answer_aborts();
        // It says no more which ones it hadn't taken.
        if let Some(clearing) = &mut self.clearing {
            clearing.waiting.clear();
        }
        self.cleared();
    }

    /// The agent has messages it goes on with by itself.
    fn agent_has_queued(&self) -> bool {
        self.steering.iter().any(|queued| queued.sent)
    }

    /// Puts back `message`, the one taken from the queue last, as it can't go
    /// yet. The run it would have gone on with ends.
    pub fn keep_queued(&mut self, message: Message) {
        self.steering.push_front(Queued {
            message,
            sent: false,
        });
        if self.running {
            self.settle(false);
        }
        // Last: a run that ends clears the queue shown.
        self.queue_changed();
    }

    /// The message that goes next, out of the queue.
    pub fn take_queued(&mut self) -> Option<Message> {
        if self.agent_has_queued() {
            return None;
        }
        let steering = self.steering.pop_front();
        let message = steering
            .map(|queued| queued.message)
            .or_else(|| self.follow_up.pop_front())?;
        self.queue_changed();
        Some(message)
    }

    fn queue_changed(&mut self) {
        let steering = self.steering.iter().map(|queued| &queued.message);
        let [steering, follow_up] = [steering.collect(), self.follow_up.iter().collect()].map(
            |messages: Vec<&Message>| -> Vec<_> {
                let shown = messages.into_iter().filter(|message| !message.hidden);
                shown.map(|message| message.text.clone()).collect()
            },
        );
        let record = json!({"type": "queue_update", "steering": steering, "followUp": follow_up});
        self.emit(&record);
    }

    /// Queues `message` for the running turn; `sent` when the agent has it.
    pub fn queue_steering(&mut self, message: Message, sent: bool) {
        self.steering.push_back(Queued { message, sent });
        self.queue_changed();
    }

    pub fn queue_follow_up(&mut self, message: Message) {
        self.follow_up.push_back(message);
        self.queue_changed();
    }

    /// The agent took in the steering message `id`.
    pub fn delivered(&mut self, id: &str) {
        let Some(at) = self.steering.iter().position(|q| q.message.id == id) else {
            return;
        };
        if let Some(queued) = self.steering.remove(at) {
            self.queue_changed();
            self.user(&queued.message);
        }
    }

    /// The agent wouldn't take the steering message `id`: it waits for the end
    /// of the turn.
    pub fn returned(&mut self, id: &str) {
        let queued = self.steering.iter_mut().find(|q| q.message.id == id);
        if let Some(queued) = queued {
            queued.sent = false;
        }
    }

    /// Empties the queue for `reply`. The ids the agent has to give back,
    /// each to be answered with [`Self::withdrawn`].
    pub fn clear_queue(&mut self, reply: Reply) -> Vec<String> {
        if self.clearing.is_some() {
            self.reply(reply, Err("The queue is already being cleared".into()));
            return Vec::new();
        }
        // What the user didn't write isn't theirs to take back.
        let (stay, follow_up): (VecDeque<_>, VecDeque<_>) =
            self.follow_up.drain(..).partition(|message| message.hidden);
        self.follow_up = stay;
        let follow_up = follow_up.into_iter().map(|m| m.text).collect();
        let (stay, held): (VecDeque<_>, VecDeque<_>) = self
            .steering
            .drain(..)
            .partition(|queued| queued.sent || queued.message.hidden);
        self.steering = stay;
        let ids = self.steering.iter().map(|queued| &queued.message);
        let ids = ids.filter(|message| !message.hidden);
        let ids: Vec<_> = ids.map(|message| message.id.clone()).collect();
        self.clearing = Some(Clearing {
            reply,
            waiting: ids.iter().cloned().collect(),
            steering: held.into_iter().map(|q| q.message.text).collect(),
            follow_up,
        });
        self.cleared();
        ids
    }

    /// Whether the agent gave back the steering message `id`; one it didn't
    /// is about to be delivered.
    pub fn withdrawn(&mut self, id: &str, back: bool) {
        let at = self.steering.iter().position(|q| q.message.id == id);
        let taken = at.filter(|_| back).and_then(|at| self.steering.remove(at));
        if let Some(clearing) = &mut self.clearing {
            clearing.waiting.remove(id);
            clearing.steering.extend(taken.map(|q| q.message.text));
        }
        self.cleared();
    }

    fn cleared(&mut self) {
        if let Some(done) = self
            .clearing
            .take_if(|clearing| clearing.waiting.is_empty())
        {
            if !done.steering.is_empty() || !done.follow_up.is_empty() {
                self.queue_changed();
            }
            let taken = json!({"steering": done.steering, "followUp": done.follow_up});
            self.reply(done.reply, Ok(taken));
        }
    }

    // ── Compaction ───────────────────────────────────────────────────────

    pub fn compaction_start(&mut self, reason: &str) {
        if !self.compacting {
            self.compacting = true;
            self.emit(&json!({"type": "compaction_start", "reason": reason}));
        }
    }

    /// The context became `summary`, from `before` tokens to `after`. The
    /// result, as Pi gives it.
    pub fn compacted(&mut self, summary: &str, before: u64, after: Option<u64>) -> Value {
        self.save(
            "compaction",
            json!({"summary": summary, "tokensBefore": before, "tokensAfter": after}),
        );
        self.compaction_end(summary, before, after)
    }

    /// The agent compacted its context into something it doesn't show. The
    /// file keeps every message, for another agent that goes on.
    pub fn compacted_unseen(&mut self, about: &str, before: u64) -> Value {
        let saved = self.log.context_unknown();
        self.saved(saved);
        self.compaction_end(about, before, None)
    }

    fn compaction_end(&mut self, summary: &str, before: u64, after: Option<u64>) -> Value {
        self.compacting = false;
        self.losses += 1;
        let result = json!({"summary": summary, "tokensBefore": before,
            "estimatedTokensAfter": after});
        self.emit(&json!({"type": "compaction_end", "result": result, "aborted": false}));
        result
    }

    pub fn compaction_failed(&mut self, error: &str) {
        if std::mem::take(&mut self.compacting) {
            let aborted = self.stopping();
            let mut record = json!({"type": "compaction_end", "aborted": aborted});
            if !aborted {
                record["errorMessage"] = json!(error);
            }
            self.emit(&record);
        }
    }

    /// Nothing runs after a compaction: a stop has its answer, and the next
    /// message queued meanwhile goes.
    pub fn idle(&mut self) -> Option<Message> {
        self.save_ran();
        self.answer_aborts();
        self.take_queued()
    }

    // ── Dialogs ──────────────────────────────────────────────────────────

    /// Shows `dialog`; its answer comes back with the id given here.
    pub fn ask(&mut self, dialog: Dialog) -> String {
        self.show(match dialog {
            Dialog::Select { title, options } => {
                json!({"method": "select", "title": title, "options": options})
            }
            Dialog::Input { title, placeholder } => {
                json!({"method": "input", "title": title, "placeholder": placeholder})
            }
        })
    }

    /// The same for any of Pi's dialogs, with the fields of `dialog`.
    pub fn show(&mut self, dialog: Value) -> String {
        let id = self.ui_id();
        let mut record = json!({"type": "extension_ui_request", "id": id});
        for (key, value) in dialog.as_object().into_iter().flatten() {
            record[key] = value.clone();
        }
        self.dialogs.insert(id.clone());
        if self.open.is_some() {
            self.held.push(Held::Dialog(record));
        } else {
            self.emit(&record);
        }
        id
    }

    /// What the app answered to a dialog still open.
    pub fn answered(&mut self, response: &Value) -> Option<(String, Answer)> {
        let id = response["id"].as_str()?;
        let answer = match response["value"].as_str() {
            Some(value) => Answer::Value(value.into()),
            None => Answer::Cancelled,
        };
        self.dialogs.remove(id).then(|| (id.into(), answer))
    }

    /// The dialog `id` still waits for its answer: a stop closes them all.
    pub fn asks(&self, id: &str) -> bool {
        self.dialogs.contains(id)
    }

    /// Every dialog that waits for its answer.
    pub fn dialogs(&self) -> &HashSet<String> {
        &self.dialogs
    }

    /// The dialog `id` needs no answer any more: whoever shows it takes it
    /// away. Nothing for one that was answered, closed or never shown.
    pub fn withdraw_dialog(&mut self, id: &str) {
        let held = self.held.len();
        self.held
            .retain(|held| !matches!(held, Held::Dialog(record) if record["id"] == id));
        if self.dialogs.remove(id) && self.held.len() == held {
            self.emit(&json!({"type": "extension_ui_response", "id": id, "cancelled": true}));
        }
    }
}
