//! `agent-rpc gentle-shell --mode rpc --sessions DIR [--harness ROOT]`: only
//! what runs other agents (`run_agent`, `wait_agent`, `cancel_agent`), for a
//! Gentle Shell session, whose extension starts it in the session's folder,
//! one for each session. DIR and ROOT are the ones the Claude and Antigravity
//! tabs of the same app or server get: beside DIR are the locks that let only
//! one agent write in a folder, whichever tab started it. It exits with 2 in
//! an agent that `run_agent` started (`GENTLE_PI_AGENTS_CHILD=1`).
//!
//! # Protocol
//!
//! One JSON object per line, both ways. stderr is only for people.
//!
//! **The tools** are MCP: JSON-RPC 2.0, with the caller's ids. `initialize` can
//! be left out.
//! - `{"jsonrpc":"2.0","id":ID,"method":"tools/list"}` gives
//!   `{"jsonrpc":"2.0","id":ID,"result":{"tools":[{name,description,inputSchema}]}}`.
//!   The descriptions name the roles and who runs each, so list them again when
//!   a role or a profile can have changed. They are only for the model: the
//!   names and descriptions in them are the files' own words. `run_agent` also
//!   has `"_meta":{"roles":{NAME:{"provider":P,"model":M}}}`, who runs each role
//!   that says it: P is `claude-code`, `antigravity` or one of Gentle Shell's
//!   providers, and M is left out when P has a model of its own. A role that
//!   takes the session's model, or can't start, isn't there.
//! - `{"jsonrpc":"2.0","id":ID,"method":"tools/call","params":{"name":NAME,
//!   "arguments":{...},"_meta":{"progressToken":TOKEN}}}` gives
//!   `{...,"id":ID,"result":{"content":[{"type":"text","text":...}],"isError":BOOL}}`,
//!   or an `error` when there is no such tool. An agent that takes long gives
//!   an answer that says to call `wait_agent`. With a TOKEN, each step comes as
//!   `{"jsonrpc":"2.0","method":"notifications/progress","params":{
//!   "progressToken":TOKEN,"progress":N,"message":"ROLE: TOOL"}}`.
//! - `{"jsonrpc":"2.0","method":"notifications/cancelled","params":{"requestId":ID}}`:
//!   nobody waits for that call, and it is never answered. Its agent goes on:
//!   only `cancel_agent`, `cancel_subagent` and `abort` stop one.
//!
//! **The reviews** that Claude does are asked in the same way.
//! - `{"jsonrpc":"2.0","id":ID,"method":"review/run","params":{"model":M,
//!   "effort":LEVEL,"system":TEXT,"prompt":TEXT,"_meta":{"progressToken":TOKEN}}}`:
//!   one `claude` with no tools, hooks, MCP servers, settings nor saved session
//!   answers `prompt`. M is without its provider, and the effort can be left
//!   out. It gives `{...,"id":ID,"result":{"text":TEXT,"usage":{"input":N,
//!   "output":N,"cacheRead":N,"cacheWrite":N},"cost":USD|null}}`, or an `error`
//!   whose `message` says why and whose `data` is claude's word for it
//!   (`authentication_failed`, `rate_limit`...) or null. Each piece of the
//!   answer comes before as progress, with its `"kind"`: `text` or `thinking`.
//!   `notifications/cancelled` ends it.
//! - `{"jsonrpc":"2.0","id":ID,"method":"review/models","params":{"profile":
//!   PROFILE|null}}` gives `{...,"id":ID,"result":{"models":["PROVIDER/ID"]}}`:
//!   those of Claude and Antigravity that a role, PROFILE (as in `set_profile`)
//!   or Gentle Shell's own files name, whoever has them there.
//!
//! **What the user sees** comes as Pi's own records, as in any `--mode rpc`.
//! - Tasks: `{"type":"extension_ui_request","id":...,"method":"setWidget",
//!   "widgetKey":"gentle-agents","widgetLines":[LINE]}` each time one changes.
//!   LINE has them all, those that ended too, as a `gentle-agents.activity/v1`
//!   document. The same list as Desktop RPC's `agents_update` event follows
//!   under the key `gentle-desktop-rpc`.
//! - Dialogs: `{"type":"extension_ui_request","id":DIALOG,"method":"select"|
//!   "confirm"|"input"|"editor","title":"ROLE: ...",...}` with Pi's fields for
//!   each (`options`; `message`; `placeholder`; `prefill`) and maybe a
//!   `timeout` in ms. Several can be open. Answer with
//!   `{"type":"extension_ui_response","id":DIALOG,"value":TEXT}`, or
//!   `"confirmed":BOOL` for a `confirm`, or `"cancelled":true`, which is a no.
//!   The last one, sent *by* the engine, closes a dialog that needs no answer
//!   any more.
//!
//! **What the session does** is told with commands; each is answered with
//! `{"type":"response","id":ID,"command":TYPE,"success":BOOL,"error":...}`.
//! - `{"type":"set_permission_mode","id":ID,"mode":"normal"|"auto"|"yolo"|
//!   "super-yolo"}`: at the start and at every change. It counts for the agents
//!   that start from then on. Until it is told, and for a mode it doesn't
//!   know, it is `normal`, which asks for everything.
//! - `{"type":"set_model","id":ID,"provider":P,"modelId":M}`: the session's, at
//!   the start and at every change. A role that has none takes it.
//! - `{"type":"set_profile","id":ID,"profile":{"name":NAME,"agents":{ROLE:
//!   "provider/model"|{"model":...,"thinking":...}}}|null}`: the profile this
//!   session has, at the start and at every change, with the entries as Gentle
//!   Shell keeps them (`modelProfiles`); NAME is only for the texts and can be
//!   left out. It counts in place of the one of the user's files, for the
//!   agents that start and the descriptions listed from then on: a role it
//!   doesn't name runs as its definition says, whatever the files say. A role
//!   whose entry can't be read doesn't start. `null`, as until it is told: the
//!   files'. Something else is refused, and the one before stays.
//! - `{"type":"abort","id":ID}`: the user stopped the turn. The agents that a
//!   call waits for stop, the rest go on, and every open dialog is a no.
//! - `{"type":"cancel_subagent","id":ID,"taskId":TASK}`: the user stops the
//!   agent that has that id in the tasks.
//! - The end of its input: the session ends, and every agent with it. The same
//!   when whoever started it dies. For another session, start another.

use std::path::Path;
use std::sync::mpsc::{RecvTimeoutError, channel};
use std::time::{Duration, Instant};

use anyhow::{Context as _, Result};
use serde_json::{Value, json};

use super::children::Children;
#[cfg(unix)]
use super::host::on_signal;
use super::host::{GRACE, Input, read_commands};
use super::log::Log;
use super::mcp::{self, Server};
use super::pi::{self, Pi};
use super::profile::Profile;
use super::reviewer::{self, Reviews};
use super::{Options, Reply, Spec};
use crate::desktop_rpc::PermissionMode;

/// Set to 1 in the Gentle Shells that `run_agent` starts.
pub(super) const CHILD: &str = "GENTLE_PI_AGENTS_CHILD";
pub(super) const OPTIONS: [&str; 4] = ["--mode", "--sessions", "--harness", "--wait-ms"];

/// Gentle Shell, which nobody drives here.
pub(super) const SPEC: Spec = Spec {
    kind: "gentle-shell",
    name: "Gentle Shell",
    // Its models have their own.
    provider: "",
    program: "gentle-shell",
    install: "install Gentle Shell first",
    has_project_settings: |_: &Path| false,
    leaves_settings_out: true,
    new: |_| unreachable!("the engine drives no agent"),
};

struct Engine {
    /// It has no conversation: only its dialogs and tasks are used.
    pi: Pi,
    server: Server,
    children: Children,
    reviews: Reviews,
}

/// Runs until its input ends; the exit code.
pub(super) fn run(options: Options) -> Result<i32> {
    let cwd = std::env::current_dir().context("Couldn't tell the working folder")?;
    let sessions = options.sessions.clone();
    let sessions = sessions.context("There is nowhere to keep sessions")?;
    let (input, inputs) = channel();
    #[cfg(unix)]
    on_signal(input.clone())?;
    // Nothing is ever written in this one.
    let log = Log::create(&sessions, &SPEC, &cwd);
    let mut engine = Engine {
        pi: Pi::new(log, SPEC.provider),
        server: Server::on_stdout(),
        children: Children::new(options, &cwd, &sessions, input.clone()),
        reviews: Reviews::new(&sessions),
    };
    read_commands(input)?;
    let code = loop {
        let next = match engine.children.deadline() {
            Some(at) => inputs.recv_timeout(at.saturating_duration_since(Instant::now())),
            None => inputs.recv().map_err(|_| RecvTimeoutError::Disconnected),
        };
        let Engine {
            pi,
            server,
            children,
            reviews,
        } = &mut engine;
        match next {
            Ok(Input::Command(line)) if line["type"].is_string() => {
                engine.command(line);
            }
            Ok(Input::Command(record)) if record["method"] == "review/run" => {
                reviews.start(&record);
            }
            Ok(Input::Command(record)) if record["method"] == "review/models" => {
                let given = json!([record["params"], children.roles()]);
                let models = reviewer::models(&given, &children.places().config);
                let _ = pi::write(&json!({"jsonrpc": "2.0", "id": record["id"],
                    "result": {"models": models}}));
            }
            Ok(Input::Command(record)) => {
                if record["method"] == "notifications/cancelled" {
                    reviews.stop(&record["params"]["requestId"]);
                }
                if let Some(request) = server.received(mcp::Event::Line { conn: 0, record }) {
                    children.requested(request, pi, server);
                }
            }
            Ok(Input::Child(event)) => children.received(event, pi, server),
            Err(RecvTimeoutError::Timeout) => {
                children.answer_waiting(Instant::now(), pi, server);
            }
            #[cfg(unix)]
            Ok(Input::Signal(signal)) => break 128 + signal,
            Ok(Input::Closed) | Err(RecvTimeoutError::Disconnected) => break 0,
            // Only an agent it drove would send these.
            Ok(_) => {}
        }
        if engine.pi.broken {
            // Nobody reads us.
            break 0;
        }
    };
    let deadline = Instant::now() + GRACE + Duration::from_millis(600);
    engine.children.end();
    engine.reviews.end();
    engine.children.wait_ended(&inputs, deadline);
    Ok(code)
}

impl Engine {
    /// Does what `command` says.
    fn command(&mut self, mut command: Value) {
        let kind = command["type"].as_str().unwrap_or_default().to_string();
        if kind == "extension_ui_response" {
            if let Some((dialog, _)) = self.pi.answered(&command) {
                self.children.answered(&dialog, &command, &mut self.pi);
            }
            return;
        }
        let text = |key: &str| command[key].as_str().unwrap_or_default();
        let result = match &*kind {
            "set_permission_mode" => {
                let mode = text("mode");
                let known = mode.parse::<PermissionMode>().is_ok();
                // Never freer than the tab, also than one we don't know.
                self.pi.mode = if known { mode } else { "normal" }.into();
                known.then_some(Value::Null).ok_or(format!(
                    "There is no permission mode {mode:?}: new agents ask for everything"
                ))
            }
            "set_model" => {
                let given = |key| Some(text(key)).filter(|v| !v.is_empty()).map(String::from);
                self.children.provider = given("provider");
                self.pi.model = given("modelId");
                Ok(Value::Null)
            }
            "set_profile" => {
                let own = match command.get("profile") {
                    Some(Value::Null) => Ok(None),
                    given => given.and_then(Profile::of_session).map(Some).ok_or(()),
                };
                let own = own.map(|own| self.children.profile = own.map(Ok));
                own.map(|()| Value::Null)
                    .map_err(|()| "This isn't a profile: the one before stays".into())
            }
            "abort" => {
                self.children.stop_turn(&mut self.pi, &mut self.server);
                for dialog in self.pi.dialogs().clone() {
                    self.pi.withdraw_dialog(&dialog);
                }
                self.children.close_dialogs(&mut self.pi);
                Ok(Value::Null)
            }
            "cancel_subagent" if self.pi.subagents.is_ours(text("taskId")) => {
                let id = text("taskId");
                self.children.stop(id, &mut self.pi, &mut self.server);
                Ok(Value::Null)
            }
            "cancel_subagent" => Err("There is no such agent".into()),
            _ => Err(format!("There is no command {kind:?} here")),
        };
        let id = command["id"].take();
        self.pi.reply(Reply::Rpc { id, command: kind }, result);
    }
}
