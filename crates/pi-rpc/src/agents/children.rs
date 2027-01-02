//! The agents a session's agent starts with `run_agent`, on any provider:
//! each a process that speaks Pi's RPC, a translator of the user's own claude
//! or agy or Gentle Shell itself. They show as the agent's own subagents do.
//!
//! At most [`AT_ONCE`] work at the same time, and only one that writes in a
//! folder, whichever session started it: the others wait for their turn. All
//! of them end with the session: they read their orders from us, so they also
//! end when we are killed.

use std::collections::HashMap;
use std::fs::File;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::mpsc::{Receiver, Sender};
use std::time::{Duration, Instant};

use anyhow::{Context as _, Result};
use ring::digest::{SHA256, digest};
use serde_json::{Map, Value, json};

use super::host::{GRACE, Input};
use super::kept::Kept;
use super::mcp::{Call, Request, Server};
use super::pi::Pi;
use super::profile::{self, Profile};
use super::roles::{self, Choice, Places, Role, Runner};
use super::subagents::Task;
use super::tools::{CANCEL_AGENT, RUN_AGENT, WAIT_AGENT, text};
use super::workflow::Workflow;
use super::{Options, agy, claude, engine, trust, uuid};
use crate::remote::write_private;
use crate::{Incoming, LaunchSpec, PiProcess, StderrTail, UiAnswer, UiMethod, UiRequest};

const AT_ONCE: usize = 4;
/// The extension that asks the user in a Gentle Shell.
const ASKS: &str = include_str!("asks.mjs");
/// Goes before every task: one that starts with `/` or `!` would be a command
/// of the agent, which runs without asking.
const TASK: &str = "Your task:\n\n";
/// How long the last words of an agent that ended have to come: something it
/// left running can keep its stderr open.
const LAST_WORDS: Duration = Duration::from_millis(500);
/// How long an agent has to end once told to: longer than it gives its own.
const TO_END: Duration = Duration::from_secs(3);

/// The `run` that no test gave: [`Children::new`] says what it is.
const USUAL: Duration = Duration::MAX;
/// How long `run_agent` waits in Gentle Shell, which hears of no agent by
/// itself; claude makes one such call at a time.
const GENTLE_SHELL_RUN: Duration = Duration::from_secs(20);

/// How long a call waits before it says that the agent is still at work. Both
/// are under what every client allows: agy gives up on a call after 3 minutes,
/// and claude still waited for one of 150 s, the longest that was tried.
#[derive(Clone, Copy)]
pub(super) struct Waits {
    /// Of `run_agent`: none in a session, which is told of its agents.
    pub run: Duration,
    /// Of `wait_agent`.
    pub wait: Duration,
    /// How long the program of the other tools has to be ready.
    pub start: Duration,
    /// How long the agent has to stop its turn when the user says so.
    pub stop: Duration,
}

impl Default for Waits {
    fn default() -> Self {
        Self {
            run: USUAL,
            wait: Duration::from_secs(150),
            // It takes about a second, but over 10 were seen on a busy computer.
            start: Duration::from_secs(60),
            // Long, as one that is only slow must not cost the session.
            stop: Duration::from_secs(120),
        }
    }
}

pub(super) enum Event {
    Said {
        id: String,
        said: Incoming,
    },
    /// It didn't take its task.
    Refused {
        id: String,
        error: String,
    },
    /// All it said was read.
    Closed {
        id: String,
    },
    /// It is the only one that writes in the folder, while the file is held.
    Folder {
        id: String,
        lock: Result<File>,
    },
}

/// The turn to write in the folder. The system gives it to the next one when
/// we end: when we are killed, that is up to a moment before our agent, which
/// notices by itself, so for about a second there can be two that write.
enum Turn {
    None,
    Asked,
    Held(#[expect(dead_code, reason = "the system frees it when it is dropped")] File),
}

enum Outcome {
    Finished,
    Failed(String),
    /// By whom.
    Cancelled(&'static str),
}

struct Waiter {
    call: Call,
    until: Instant,
    /// The same while the user has a question of the agent to answer.
    most: Instant,
}

struct Child {
    id: String,
    role: Role,
    task: String,
    turn: Turn,
    /// From its start until it has ended.
    process: Option<Arc<PiProcess>>,
    /// Once it has ended, until when its last words can come. It never starts
    /// again: what it did can't be done twice.
    ended: Option<Instant>,
    outcome: Option<Outcome>,
    waiters: Vec<Waiter>,
    /// The session's agent knows how it ended.
    told: bool,
    /// The conversation that started it was left: no other one hears of it.
    left: bool,
    /// The questions it waits for: the dialog here, and the one there with
    /// what it asks.
    dialogs: HashMap<String, (String, String)>,
    /// The last thing it said, whether it was cut for lack of room, and why
    /// its last message failed.
    said: String,
    cut: bool,
    error: Option<String>,
    /// Whether its last message was an answer, and not a step cut short.
    answered: bool,
    /// Its last tool, when that one failed, and what it said.
    refused: Option<String>,
    stderr: StderrTail,
}

impl Waiter {
    /// When it has waited enough; `asks`: its agent waits for the user.
    fn ends(&self, asks: bool) -> Instant {
        if asks { self.most } else { self.until }
    }
}

impl Child {
    fn until(&self, waiter: &Waiter) -> Instant {
        waiter.ends(!self.dialogs.is_empty())
    }

    /// What it is started with: its role's instructions, and what asks the
    /// user in a Gentle Shell.
    fn files(&self) -> [(String, &str); 2] {
        let id = &self.id;
        [
            (format!("{id}.md"), &self.role.prompt),
            (format!("{id}.mjs"), ASKS),
        ]
    }

    fn remove_files(&self, dir: &Path) {
        for (name, _) in self.files() {
            let _ = std::fs::remove_file(dir.join(name));
        }
    }
}

pub(super) struct Children {
    options: Options,
    pub cwd: PathBuf,
    /// The folder of the session's conversations; ours go beside it, where
    /// they aren't listed as the user's, with the same answers on trust.
    sessions: PathBuf,
    /// Who serves the session's own model, when that is known.
    pub provider: Option<String>,
    /// The session's own profile, or why it can't be read, in place of the one
    /// of the user's files, which is read each time.
    pub profile: Option<Result<Profile, String>>,
    input: Sender<Input>,
    list: Vec<Child>,
    /// Their files, from the first one's.
    kept: Option<Kept>,
}

impl Children {
    pub fn new(mut options: Options, cwd: &Path, sessions: &Path, input: Sender<Input>) -> Self {
        if options.waits.run == USUAL {
            options.waits.run = match options.spec.kind == engine::SPEC.kind {
                true => GENTLE_SHELL_RUN,
                false => Duration::ZERO,
            };
        }
        let provider = options.spec.provider;
        Self {
            provider: (!provider.is_empty()).then(|| provider.into()),
            profile: None,
            options,
            cwd: cwd.into(),
            sessions: sessions.into(),
            input,
            list: Vec::new(),
            kept: None,
        }
    }

    /// Whether the session's agent hears by itself of one that ends, in a
    /// message once it is idle ([`Children::untold`]). Gentle Shell doesn't.
    fn tells(&self) -> bool {
        self.options.spec.kind != engine::SPEC.kind
    }

    // ── What the agent asks ──────────────────────────────────────────────

    pub fn requested(&mut self, request: Request, pi: &mut Pi, server: &mut Server) {
        match request {
            Request::Tools(call) => server.tools(&call, self.tools()),
            Request::Call { call, tool, args } => {
                let now = Instant::now();
                match &*tool {
                    RUN_AGENT => self.run(call, &args, now, pi, server),
                    WAIT_AGENT => self.wait_for(call, &args, now, server),
                    CANCEL_AGENT => self.cancel_asked(&call, &args, pi, server),
                    _ => server.no_such_tool(&call, &tool),
                }
            }
            // The agent it asked for goes on: it is still in sight, and the
            // client can also be the one that got tired of waiting.
            Request::Cancelled { conn, id } => self.forget(|call| call.is(conn, &id)),
            Request::Gone { conn } => self.forget(|call| call.came_from(conn)),
        }
    }

    pub fn tools(&self) -> Value {
        let places = self.places();
        let profile = self.profile(&places);
        let about = match &profile {
            Ok(Some(profile)) => {
                let whose = match &profile.name {
                    Some(name) => format!("user's profile {name:?}"),
                    None => "session's profile".into(),
                };
                format!("The {whose} says who runs some of them. ")
            }
            Ok(None) => String::new(),
            Err(why) => format!("The user's profile can't be used: {why}. "),
        };
        let mut who_runs = Map::new();
        let mut runs = |name: &str| {
            let session = Choice {
                provider: self.provider.clone(),
                model: None,
            };
            let role = roles::resolve(name, Choice::default(), session, &profile, &places).ok()?;
            let (provider, model) = match (role.runner, &role.model) {
                (Runner::Agent(spec), model) => (spec.provider, model.as_deref()),
                (Runner::GentleShell, model) => {
                    let (provider, model) = model.as_ref()?.split_once('/')?;
                    (provider, Some(model))
                }
            };
            let who = match model {
                Some(model) => format!("{provider}/{model}"),
                None => provider.into(),
            };
            let mut data = json!({"provider": provider});
            if let Some(model) = model {
                data["model"] = json!(model);
            }
            who_runs.insert(name.into(), data);
            let effort = role.effort.map(|effort| format!(", {effort}"));
            Some(format!(" ({who}{})", effort.unwrap_or_default()))
        };
        let roles = match roles::list(&places) {
            Ok(roles) => {
                let roles = roles.into_iter().map(|(name, about)| {
                    let runs = runs(&name).unwrap_or_default();
                    format!("\n- {name}{runs}: {about}")
                });
                format!("The roles:{}", roles.collect::<String>())
            }
            Err(why) => why,
        };
        let own = match self.options.spec.provider {
            "" => String::new(),
            own => format!("One that {own} runs can also be a subagent of your own. "),
        };
        let id = json!({"type": "object", "properties": {"id": {"type": "string",
            "description": "The id run_agent gave."}}, "required": ["id"]});
        let (result, wait) = match self.tells() {
            true => (
                "Answers at once with its id. Its result arrives by itself, in a message, when it \
                 ends: go on with independent work or end your turn, and call wait_agent only when \
                 your next step can't go on without it. Meanwhile you can run others.",
                "Waits for an agent of run_agent, or for another call that gave an id, and gives \
                 its result. Only for when your next step can't go on without it: else it arrives \
                 by itself. When it takes long it says so.",
            ),
            false => (
                "Answers with its result when it is quick, or else with its id for wait_agent; \
                 meanwhile you can run others.",
                "Waits for an agent of run_agent, or for another call that gave an id, and gives \
                 its result. When it takes long it says so: call it again to go on waiting.",
            ),
        };
        let mut tools = json!([
            {"name": RUN_AGENT,
                "description": format!("Gives a task to another agent, which can be of another \
                    provider, and works in this same folder. It knows nothing of this \
                    conversation: the task must say everything it needs. {result} Only one that \
                    writes works at a time. {own}{about}{roles}"),
                "inputSchema": {"type": "object", "properties": {
                    "role": {"type": "string", "description": "Which agent."},
                    "task": {"type": "string", "description": "What it has to do."},
                    "provider": {"type": "string", "description": "Who runs it: claude-code (the \
                        user's Claude), antigravity (the user's Antigravity) or one of Gentle \
                        Shell's providers. The role's own when not given."},
                    "model": {"type": "string", "description": "The provider's id of the model."}},
                    "required": ["role", "task"]}},
            {"name": WAIT_AGENT,
                "description": wait,
                "annotations": {"readOnlyHint": true},
                "inputSchema": id},
            {"name": CANCEL_AGENT,
                "description": "Stops an agent of run_agent.",
                "inputSchema": id},
        ]);
        if self.options.spec.kind == engine::SPEC.kind {
            tools[0]["_meta"] = json!({"roles": who_runs});
        }
        tools
    }

    /// The model of each role that says one, as `provider/id`.
    pub fn roles(&self) -> Vec<String> {
        let tools = self.tools();
        let roles = tools[0]["_meta"]["roles"].as_object().into_iter().flatten();
        let models = roles.filter_map(|(_, by)| {
            let (provider, model) = (by["provider"].as_str()?, by["model"].as_str()?);
            Some(format!("{provider}/{model}"))
        });
        models.collect()
    }

    /// The project's own definitions count only when the user trusts it.
    pub fn places(&self) -> Places {
        let homes = crate::resolve_homes();
        let trusted = trust::is_trusted(&self.cwd, &self.sessions);
        Places {
            agent: homes.agent,
            config: homes.config,
            project: trusted.then(|| self.cwd.clone()),
        }
    }

    /// How the session's profile has the work done.
    pub fn workflow(&self) -> Workflow {
        let places = self.places();
        let profile = self.profile(&places).ok().flatten();
        let name = profile.and_then(|profile| profile.name);
        Workflow::of(name.as_deref(), &places.config)
    }

    fn profile(&self, places: &Places) -> Result<Option<Profile>, String> {
        match &self.profile {
            Some(profile) => profile.clone().map(Some),
            None => profile::active(&self.cwd, &places.config, places.project.is_some()),
        }
    }

    /// `run_agent`. The agent takes the session's permission mode as it starts,
    /// and keeps it: lowering the session's later doesn't lower that of the
    /// ones at work, only of those that wait for their turn or come after.
    fn run(&mut self, call: Call, args: &Value, now: Instant, pi: &mut Pi, server: &mut Server) {
        let given = |key: &str| {
            let value = args[key].as_str().map(str::trim);
            value.filter(|value| !value.is_empty()).map(String::from)
        };
        let (Some(role), Some(task)) = (given("role"), given("task")) else {
            return server.answer(&call, text("run_agent needs a role and a task."), true);
        };
        let asked = Choice {
            provider: given("provider"),
            model: given("model"),
        };
        let session = Choice {
            provider: self.provider.clone(),
            model: pi.model.clone(),
        };
        let places = self.places();
        let profile = self.profile(&places);
        let mut role = match roles::resolve(&role, asked, session, &profile, &places) {
            Ok(role) => role,
            Err(error) => return server.answer(&call, text(&error), true),
        };
        let workflow = self.workflow();
        if let Some(why) = workflow.refuses(&role.name, &task) {
            return server.answer(&call, text(why), true);
        }
        if let Some(rules) = workflow.role(&role.name) {
            role.prompt += &format!("\n\n{rules}");
        }
        let id = format!("agent-{}", &uuid()[..8]);
        let mut shown = Task::new(&id, &role.name, None, Some(&task));
        shown.is_ours();
        pi.subagents.add(shown);
        self.list.push(Child {
            id,
            role,
            task,
            turn: Turn::None,
            process: None,
            ended: None,
            outcome: None,
            waiters: Vec::new(),
            told: false,
            left: false,
            dialogs: HashMap::new(),
            said: String::new(),
            cut: false,
            error: None,
            answered: false,
            refused: None,
            stderr: StderrTail::new(),
        });
        pi.publish_subagents();
        let at = self.list.len() - 1;
        let (run, most) = (self.options.waits.run, self.options.waits.wait);
        if !run.is_zero() {
            let until = now + run;
            let most = now + most;
            self.list[at].waiters.push(Waiter { call, until, most });
            return self.start_next(pi, server);
        }
        self.start_next(pi, server);
        // One that couldn't start says so here, and not again.
        if self.list[at].outcome.is_some() {
            self.list[at].told = true;
        }
        let (said, failed) = self.tell(at);
        server.answer(&call, text(&said), failed);
    }

    fn wait_for(&mut self, call: Call, args: &Value, now: Instant, server: &mut Server) {
        let Some(at) = self.asked_for(&call, args, server) else {
            return;
        };
        if self.list[at].outcome.is_some() {
            self.list[at].told = true;
            let (said, failed) = self.tell(at);
            return server.answer(&call, text(&said), failed);
        }
        let until = now + self.options.waits.wait;
        let most = until;
        self.list[at].waiters.push(Waiter { call, until, most });
    }

    fn cancel_asked(&mut self, call: &Call, args: &Value, pi: &mut Pi, server: &mut Server) {
        if let Some(at) = self.asked_for(call, args, server) {
            self.finish(at, Outcome::Cancelled("you asked for it"), pi, server);
            // This answer tells it.
            self.list[at].told = true;
            let (said, failed) = self.tell(at);
            server.answer(call, text(&said), failed);
            self.start_next(pi, server);
        }
    }

    /// The agent whose id is in `args`; without one, says which there are.
    fn asked_for(&self, call: &Call, args: &Value, server: &mut Server) -> Option<usize> {
        let id = args["id"].as_str().unwrap_or_default();
        let at = self.at(id).filter(|&at| !self.list[at].left);
        if at.is_none() {
            let known = self
                .list
                .iter()
                .filter(|c| !c.left)
                .map(|c| format!(" {} ({}).", c.id, c.role.name));
            let known: String = known.collect();
            let known = match known.is_empty() {
                true => " None was started.",
                false => &format!(" There are:{known}"),
            };
            let error = format!("There is no agent with the id {id:?}.{known}");
            server.answer(call, text(&error), true);
        }
        at
    }

    fn at(&self, id: &str) -> Option<usize> {
        self.list.iter().position(|child| child.id == id)
    }

    fn forget(&mut self, is_it: impl Fn(&Call) -> bool) {
        for child in &mut self.list {
            child.waiters.retain(|waiter| !is_it(&waiter.call));
        }
    }

    /// What the model reads about an agent, and whether it is an error.
    fn tell(&self, at: usize) -> (String, bool) {
        let child = &self.list[at];
        let who = format!("Agent {} ({})", child.id, child.role.name);
        let last = match child.said.is_empty() {
            true => String::new(),
            false => format!(" The last thing it said:\n\n{}", child.said),
        };
        match &child.outcome {
            Some(Outcome::Finished) if child.said.is_empty() => {
                (format!("{who} finished. It said nothing."), false)
            }
            Some(Outcome::Finished) => {
                let cut = match child.cut {
                    true => "\n\n(It ran out of room: this last message is cut.)",
                    false => "",
                };
                (format!("{who} finished.\n\n{}{cut}", child.said), false)
            }
            Some(Outcome::Failed(why)) => (format!("{who} failed: {why}{last}"), true),
            Some(Outcome::Cancelled(by)) => {
                let said = format!("{who} was cancelled: {by}. It didn't finish.{last}");
                (said, false)
            }
            None => {
                if let Some((_, asked)) = child.dialogs.values().next() {
                    let id = &child.id;
                    let next = match self.tells() {
                        true => format!(
                            "Don't ask the user to tell you: its result arrives by itself once \
                             they answer. Go on with independent work or end your turn. Call \
                             wait_agent with the id {id} only if your next step can't go on \
                             without it."
                        ),
                        false => format!(
                            "Don't end your turn and don't ask the user to tell you: call \
                             wait_agent with the id {id} now, which goes on waiting."
                        ),
                    };
                    let said = format!(
                        "{who} hasn't finished: the user already sees its question {asked:?} and \
                         hasn't answered yet. {next}"
                    );
                    return (said, false);
                }
                let doing = if child.process.is_some() || child.ended.is_some() {
                    "is still running".into()
                } else if self.at_work() >= AT_ONCE {
                    format!("hasn't started: {AT_ONCE} agents work already, and it waits its turn")
                } else {
                    "hasn't started: another agent is writing in this folder, and it waits its turn"
                        .into()
                };
                let id = &child.id;
                let next = match self.tells() {
                    true => format!(
                        "This is not its result: it arrives by itself, in a message, when it \
                         ends. Go on with independent work or end your turn. Call wait_agent with \
                         the id {id} only if your next step can't go on without it, or \
                         cancel_agent to stop it."
                    ),
                    false => format!(
                        "This is not its result: call wait_agent with the id {id} to get it, or \
                         cancel_agent to stop it."
                    ),
                };
                (format!("{who} {doing}. {next}"), false)
            }
        }
    }

    // ── Their turn ───────────────────────────────────────────────────────

    fn at_work(&self) -> usize {
        self.list.iter().filter(|c| c.process.is_some()).count()
    }

    /// Starts those whose turn has come, in the order they were asked for.
    fn start_next(&mut self, pi: &mut Pi, server: &mut Server) {
        for at in 0..self.list.len() {
            let room = self.at_work() < AT_ONCE;
            let child = &self.list[at];
            if child.process.is_some() || child.ended.is_some() || child.outcome.is_some() {
                continue;
            }
            match child.turn {
                Turn::Asked => {}
                // One that can't use the folder leaves it to other sessions,
                // and asks for it again when it can.
                _ if !room => self.list[at].turn = Turn::None,
                Turn::None if child.role.writes() => {
                    // Asked for one at a time, so that ours keep their order.
                    let taken = |child: &Child| !matches!(child.turn, Turn::None);
                    if self.list.iter().any(taken) {
                        continue;
                    }
                    // A free one at once: while it is asked for, one that came
                    // later would take the place.
                    if let Some(lock) = self.free_folder() {
                        self.list[at].turn = Turn::Held(lock);
                        self.start(at, pi, server);
                    } else {
                        self.ask_folder(at, pi, server);
                    }
                }
                Turn::None | Turn::Held(_) => self.start(at, pi, server),
            }
        }
    }

    /// The folder, when nobody writes in it now.
    fn free_folder(&self) -> Option<File> {
        let file = folder_lock(&self.cwd, &self.writers()).ok()?;
        file.try_lock().is_ok().then_some(file)
    }

    fn writers(&self) -> PathBuf {
        self.sessions.with_file_name("writers")
    }

    /// Waits for the folder in another thread: the one that writes in it can
    /// be of another session.
    fn ask_folder(&mut self, at: usize, pi: &mut Pi, server: &mut Server) {
        let (cwd, dir) = (self.cwd.clone(), self.writers());
        let (id, input) = (self.list[at].id.clone(), self.input.clone());
        let thread = std::thread::Builder::new().name("agent-folder".into());
        let asked = thread.spawn(move || {
            let lock = folder_lock(&cwd, &dir).and_then(|file| {
                file.lock().context("Couldn't wait for the folder")?;
                Ok(file)
            });
            let _ = input.send(Input::Child(Event::Folder { id, lock }));
        });
        match asked {
            Ok(_) => self.list[at].turn = Turn::Asked,
            Err(error) => {
                let why = format!("it couldn't start: {error}");
                self.finish(at, Outcome::Failed(why), pi, server);
            }
        }
    }

    fn start(&mut self, at: usize, pi: &mut Pi, server: &mut Server) {
        if let Err(error) = self.spawn(at, pi) {
            let why = format!("it couldn't start: {error:#}");
            self.finish(at, Outcome::Failed(why), pi, server);
        }
    }

    fn spawn(&mut self, at: usize, pi: &mut Pi) -> Result<()> {
        if self.kept.is_none() {
            let roles = self.folder().join("roles");
            let kept = Kept::new(&roles);
            let kept = kept.with_context(|| format!("Couldn't write in {}", roles.display()))?;
            self.kept = Some(kept);
        }
        let child = &self.list[at];
        let kept = self
            .kept
            .as_ref()
            .context("There is nowhere for its files")?;
        let dir = kept.dir();
        for (name, text) in child.files() {
            write_private(dir, &name, text.as_bytes())
                .with_context(|| format!("Couldn't write {}", dir.join(&name).display()))?;
        }
        let [prompt, asks] = child.files().map(|(name, _)| dir.join(name));
        let mut spec = self.spec(&child.role, &prompt, &asks, &pi.mode)?;
        // CLI shims run without the desktop tool extensions, but still need
        // the same identity across all actions of this child.
        spec.env.push((
            "GENTLE_CURSOR_AGENT".into(),
            format!("child-{}", child.id).into(),
        ));
        let (process, said) = PiProcess::spawn(&spec)?;
        let (id, input) = (child.id.clone(), self.input.clone());
        std::thread::spawn(move || {
            while let Ok(said) = said.recv_blocking() {
                let id = id.clone();
                if input.send(Input::Child(Event::Said { id, said })).is_err() {
                    return;
                }
            }
            let _ = input.send(Input::Child(Event::Closed { id }));
        });
        let (id, input) = (child.id.clone(), self.input.clone());
        let task = json!({"type": "prompt", "message": format!("{TASK}{}", child.task)});
        let asked = process.clone();
        std::thread::spawn(move || {
            // It can wait for the user to trust the folder, without a limit.
            let answer = asked.request_blocking(task, Duration::from_secs(u32::MAX.into()));
            // One that ended says why itself.
            if let Err(error) = answer
                && !asked.ended()
                && error.downcast_ref::<std::io::Error>().is_none()
            {
                let error = format!("{error:#}");
                let _ = input.send(Input::Child(Event::Refused { id, error }));
            }
        });
        self.list[at].process = Some(process);
        if let Some(task) = pi.subagents.get(&self.list[at].id) {
            task.start();
        }
        pi.publish_subagents();
        Ok(())
    }

    fn folder(&self) -> PathBuf {
        self.sessions.with_file_name("child-sessions")
    }

    /// How to start `role` when the session's permission mode is `mode`.
    /// `prompt` and `asks` are its files.
    fn spec(&self, role: &Role, prompt: &Path, asks: &Path, mode: &str) -> Result<LaunchSpec> {
        let mode = starting_mode(role, mode);
        let path = |path: &Path| path.to_string_lossy().into_owned();
        let sessions = path(&self.folder());
        let prompt = path(prompt);
        let Runner::Agent(agent) = role.runner else {
            let mut spec = crate::resolve_backend(&self.cwd)?;
            spec.args.extend(["--session-dir".into(), sessions]);
            spec.args.extend(["--append-system-prompt".into(), prompt]);
            spec.args.extend(gentle_shell_args(role));
            if mode != "super-yolo" {
                // Gentle Shell ends when an extension given to it doesn't load.
                spec.args.extend(["--extension".into(), path(asks)]);
            }
            let yes = |yes: bool| if yes { "1" } else { "0" };
            for (name, value) in [
                // Its own agents and dialogs of its own are for a session of
                // the user's.
                ("GENTLE_PI_AGENTS_CHILD", "1"),
                ("GENTLE_SHELL_INTERACTIVE_HOST", "0"),
                // Its questions reach the user, through us.
                ("GENTLE_PI_PATH_CONSENT_PARENT_ASKS", "1"),
                ("GENTLE_SHELL_CHILD_MODE", mode),
                // The only mode it takes from who starts it.
                ("GENTLE_PI_PARENT_SUPER_YOLO", yes(mode == "super-yolo")),
            ] {
                spec.env.retain(|(known, _)| known != name);
                spec.env.push((name.into(), value.into()));
            }
            return Ok(spec);
        };
        let mut args: Vec<String> = ["agent-rpc", agent.kind, "--mode", "rpc", "--sessions"]
            .map(String::from)
            .into();
        args.push(sessions);
        args.extend(["--role-prompt".into(), prompt]);
        args.extend(["--permission-mode".into(), mode.into()]);
        let tools = role.tools.as_ref().map(|tools| tools.join(","));
        for (name, value) in [
            ("--model", role.model.as_deref()),
            ("--effort", role.effort.as_deref()),
            ("--role-tools", tools.as_deref()),
        ] {
            if let Some(value) = value {
                args.extend([name.into(), value.into()]);
            }
        }
        let options = &self.options;
        let same = agent.kind == options.spec.kind;
        for (name, value, goes) in [
            ("--harness", &options.harness, true),
            ("--mcp-config", &options.mcp_config, same),
            ("--settings", &options.settings, same),
            ("--plugin-dir", &options.plugin_dir, same),
            ("--gemini-dir", &options.gemini_dir, same),
            ("--app-data-dir", &options.app_data_dir, same),
        ] {
            if let Some(value) = value.as_ref().filter(|_| goes) {
                args.extend([name.into(), path(value)]);
            }
        }
        let program = std::env::current_exe().context("Couldn't tell our own program")?;
        Ok(LaunchSpec {
            launcher: program.clone(),
            program,
            args,
            cwd: self.cwd.clone(),
            env: Vec::new(),
            bundled: None,
        })
    }

    // ── What they do ─────────────────────────────────────────────────────

    pub fn received(&mut self, event: Event, pi: &mut Pi, server: &mut Server) {
        let (Event::Said { id, .. }
        | Event::Refused { id, .. }
        | Event::Closed { id }
        | Event::Folder { id, .. }) = &event;
        let Some(at) = self.at(id) else { return };
        match event {
            Event::Said { said, .. } => self.said(at, said, pi, server),
            Event::Refused { error, .. } => {
                self.finish(at, Outcome::Failed(error), pi, server);
            }
            Event::Closed { .. } => self.died(at, pi, server),
            // One that is over leaves the folder here.
            Event::Folder { .. } if self.list[at].outcome.is_some() => {}
            Event::Folder { lock: Ok(lock), .. } => self.list[at].turn = Turn::Held(lock),
            Event::Folder {
                lock: Err(error), ..
            } => {
                let why = format!("it couldn't start: {error:#}");
                self.finish(at, Outcome::Failed(why), pi, server);
            }
        }
        self.start_next(pi, server);
    }

    /// It ended, and what it said last is why.
    fn died(&mut self, at: usize, pi: &mut Pi, server: &mut Server) {
        let child = &self.list[at];
        let lines = child.stderr.lines();
        let why = match (&child.refused, lines.is_empty()) {
            (_, false) => lines.join("\n"),
            // agy says nothing after a no.
            (Some(tool), true) => format!("it ended without an answer after its tool {tool}"),
            (None, true) => "it ended without an answer, and didn't say why".into(),
        };
        self.finish(at, Outcome::Failed(why), pi, server);
    }

    fn said(&mut self, at: usize, said: Incoming, pi: &mut Pi, server: &mut Server) {
        let child = &mut self.list[at];
        match said {
            Incoming::Stderr(line) => child.stderr.push(&line),
            Incoming::Exited(_) => {
                child.process = None;
                child.ended = Some(Instant::now() + LAST_WORDS);
                child.turn = Turn::None;
                if let Some(kept) = &self.kept {
                    self.list[at].remove_files(kept.dir());
                }
            }
            _ if child.outcome.is_some() => {}
            Incoming::Ui(request) => self.asks(at, request, pi),
            Incoming::Event(record) => self.does(at, &record, pi, server),
        }
    }

    /// Shows the agent's dialog as one of the session's, with the role's name.
    fn asks(&mut self, at: usize, request: UiRequest, pi: &mut Pi) {
        let child = &mut self.list[at];
        let titled = |title: &str| format!("{}: {title}", child.role.name);
        let (asked, mut record) = match request.method {
            UiMethod::Select { title, options } => {
                let record = json!({"method": "select", "title": titled(&title),
                    "options": options});
                (title, record)
            }
            UiMethod::Confirm { title, message } => {
                let record = json!({"method": "confirm", "title": titled(&title),
                    "message": message});
                (title, record)
            }
            UiMethod::Input { title, placeholder } => {
                let record = json!({"method": "input", "title": titled(&title),
                    "placeholder": placeholder});
                (title, record)
            }
            UiMethod::Editor { title, prefill } => {
                let record = json!({"method": "editor", "title": titled(&title),
                    "prefill": prefill});
                (title, record)
            }
            UiMethod::Notify { message, .. } => {
                if let Some(task) = pi.subagents.get(&child.id) {
                    task.say("note", &message);
                }
                return pi.publish_subagents();
            }
            _ => return,
        };
        if let Some(timeout) = request.timeout {
            record["timeout"] = json!(timeout);
        }
        let dialog = pi.show(record);
        child.dialogs.insert(dialog, (request.id, asked));
        self.show_waiting(at, pi);
    }

    /// Whether it waits for the user.
    fn show_waiting(&self, at: usize, pi: &mut Pi) {
        let child = &self.list[at];
        if let Some(task) = pi.subagents.get(&child.id) {
            let waits = !child.dialogs.is_empty();
            task.status = if waits { "waiting" } else { "running" };
        }
        pi.publish_subagents();
    }

    fn does(&mut self, at: usize, record: &Value, pi: &mut Pi, server: &mut Server) {
        let child = &mut self.list[at];
        let Some(task) = pi.subagents.get(&child.id) else {
            return;
        };
        let word = |value: &Value| value.as_str().unwrap_or_default().to_string();
        match record["type"].as_str() {
            Some("message_end") if record["message"]["role"] == "assistant" => {
                let message = &record["message"];
                let mut said = Vec::new();
                for block in message["content"].as_array().into_iter().flatten() {
                    match block["type"].as_str() {
                        Some("text") => {
                            task.say("text", &word(&block["text"]));
                            said.push(word(&block["text"]));
                        }
                        Some("thinking") => task.say("thinking", &word(&block["thinking"])),
                        _ => {}
                    }
                }
                let said = said.join("\n");
                if !said.trim().is_empty() {
                    child.said = said;
                }
                child.cut = message["stopReason"] == "length";
                child.answered = child.cut || message["stopReason"] == "stop";
                child.error = (message["stopReason"] == "error").then(|| {
                    let error = message["errorMessage"].as_str();
                    error.unwrap_or("the model gave an error").into()
                });
                task.tokens += message["usage"]["totalTokens"].as_u64().unwrap_or_default();
                // The messages of the others always say 0: they don't know it.
                if let Runner::GentleShell = child.role.runner
                    && let Some(cost) = message["usage"]["cost"]["total"].as_f64()
                {
                    task.cost = Some(task.cost.unwrap_or_default() + cost);
                }
                task.model = message["model"].as_str().map(Into::into);
            }
            Some("tool_execution_start") => {
                let name = word(&record["toolName"]);
                task.tool_start(&word(&record["toolCallId"]), &name, &record["args"]);
                for waiter in &mut child.waiters {
                    server.progress(&mut waiter.call, &format!("{}: {name}", child.role.name));
                }
            }
            Some("tool_execution_end") => {
                let output = record["result"]["content"].as_array();
                let output = output.into_iter().flatten();
                let output: Vec<_> = output.filter_map(|block| block["text"].as_str()).collect();
                let output = output.join("\n");
                let is_error = record["isError"] == true;
                let name = word(&record["toolName"]);
                child.refused = is_error.then(|| format!("{name} failed: {output}"));
                task.tool_end(&word(&record["toolCallId"]), &output, is_error);
            }
            Some("agent_settled") => {
                // Claude's, of all it did.
                if let Some(cost) = record["cost"].as_f64() {
                    task.cost = Some(cost);
                }
                let outcome = match child.error.take() {
                    _ if record["aborted"] == true => {
                        Outcome::Failed("it was stopped before it finished".into())
                    }
                    Some(error) => Outcome::Failed(error),
                    None if child.answered => Outcome::Finished,
                    // Its program died, most likely: it says why as it ends.
                    None => {
                        if let Some(process) = &child.process {
                            process.shutdown(TO_END);
                        }
                        return;
                    }
                };
                return self.finish(at, outcome, pi, server);
            }
            _ => return,
        }
        pi.publish_subagents();
    }

    /// The agent is over: whoever waits for it hears it, and its process ends.
    /// Its folder is free once it has.
    fn finish(&mut self, at: usize, outcome: Outcome, pi: &mut Pi, server: &mut Server) {
        let child = &mut self.list[at];
        if child.outcome.is_some() {
            return;
        }
        let (status, why) = match &outcome {
            Outcome::Finished => ("completed", None),
            Outcome::Failed(why) => ("failed", Some(why.clone())),
            Outcome::Cancelled(_) => ("cancelled", None),
        };
        child.outcome = Some(outcome);
        for (dialog, _) in child.dialogs.drain() {
            pi.withdraw_dialog(&dialog);
        }
        match &child.process {
            Some(process) => process.shutdown(TO_END),
            None => child.turn = Turn::None,
        }
        let waiters = std::mem::take(&mut child.waiters);
        // Else the session's agent hears of it once it is idle.
        child.told = !waiters.is_empty();
        if let Some(task) = pi.subagents.get(&child.id) {
            task.error = why;
            task.end(status);
        }
        pi.publish_subagents();
        let (said, failed) = self.tell(at);
        for waiter in waiters {
            server.answer(&waiter.call, text(&said), failed);
        }
    }

    // ── Time ─────────────────────────────────────────────────────────────

    /// When the next call, or an agent that ended, has waited enough.
    pub fn deadline(&self) -> Option<Instant> {
        let open = self.list.iter().filter(|child| child.outcome.is_none());
        let waits = open.flat_map(|child| {
            let waiters = child.waiters.iter().map(|waiter| child.until(waiter));
            waiters.chain(child.ended)
        });
        waits.min()
    }

    /// Answers the calls that waited enough that their agent isn't done.
    pub fn answer_waiting(&mut self, now: Instant, pi: &mut Pi, server: &mut Server) {
        for at in 0..self.list.len() {
            if self.list[at].ended.is_some_and(|until| until <= now) {
                self.died(at, pi, server);
            }
            let (said, failed) = self.tell(at);
            let asks = !self.list[at].dialogs.is_empty();
            let due = |waiter: &mut Waiter| waiter.ends(asks) <= now;
            for waiter in self.list[at].waiters.extract_if(.., due) {
                server.answer(&waiter.call, text(&said), failed);
            }
        }
    }

    /// The agents that ended and nobody waited for: what the session's agent
    /// has to know of each, with the id of its task.
    pub fn untold(&mut self) -> Vec<(String, String)> {
        let mut said = Vec::new();
        for at in 0..self.list.len() {
            let child = &mut self.list[at];
            if child.outcome.is_some() && !std::mem::replace(&mut child.told, true) {
                let id = child.id.clone();
                said.push((id, self.tell(at).0));
            }
        }
        said
    }

    // ── What the user does ───────────────────────────────────────────────

    /// Gives the agent the answer `response` to the dialog `dialog`, when it
    /// is one of theirs.
    pub fn answered(&mut self, dialog: &str, response: &Value, pi: &mut Pi) -> bool {
        let asked = |child: &Child| child.dialogs.contains_key(dialog);
        let Some(at) = self.list.iter().position(asked) else {
            return false;
        };
        let answer = if let Some(value) = response["value"].as_str() {
            UiAnswer::Value(value.into())
        } else if let Some(confirmed) = response["confirmed"].as_bool() {
            UiAnswer::Confirmed(confirmed)
        } else {
            UiAnswer::Cancelled
        };
        self.respond(at, dialog, answer);
        // It works again, and can be quick.
        let until = Instant::now() + self.options.waits.run;
        for waiter in &mut self.list[at].waiters {
            waiter.until = waiter.until.max(until).min(waiter.most);
        }
        self.show_waiting(at, pi);
        true
    }

    fn respond(&mut self, at: usize, dialog: &str, answer: UiAnswer) {
        let child = &mut self.list[at];
        if let (Some((theirs, _)), Some(process)) = (child.dialogs.remove(dialog), &child.process) {
            // One that is gone says so itself.
            let _ = process.respond_ui(&theirs, answer);
        }
    }

    /// The dialogs that closed without an answer, as a stop does, are a no.
    pub fn close_dialogs(&mut self, pi: &mut Pi) {
        for at in 0..self.list.len() {
            let dialogs = self.list[at].dialogs.keys();
            let closed: Vec<_> = dialogs.filter(|id| !pi.asks(id)).cloned().collect();
            for dialog in &closed {
                self.respond(at, dialog, UiAnswer::Cancelled);
            }
            if !closed.is_empty() {
                self.show_waiting(at, pi);
            }
        }
    }

    /// The user stopped the turn: the agents it waited for stop with it, as
    /// Gentle Shell's do. The rest go on, those of a session's `run_agent` among
    /// them, as nothing waits for them.
    pub fn stop_turn(&mut self, pi: &mut Pi, server: &mut Server) {
        let waited = |child: &Child| !child.waiters.is_empty();
        self.cancel_all(
            waited,
            "the user stopped the turn that waited for it",
            pi,
            server,
        );
    }

    /// The conversation they work for is left: what they did is its own, and
    /// the next one neither hears of it nor can ask.
    pub fn stop_all(&mut self, pi: &mut Pi, server: &mut Server) {
        self.cancel_all(|_| true, "its session was left", pi, server);
        for child in &mut self.list {
            (child.told, child.left) = (true, true);
        }
    }

    /// The user stops the agent `id`.
    pub fn stop(&mut self, id: &str, pi: &mut Pi, server: &mut Server) {
        self.cancel_all(|child| child.id == id, "the user stopped it", pi, server);
    }

    fn cancel_all(
        &mut self,
        which: impl Fn(&Child) -> bool,
        by: &'static str,
        pi: &mut Pi,
        server: &mut Server,
    ) {
        for at in 0..self.list.len() {
            if which(&self.list[at]) {
                self.finish(at, Outcome::Cancelled(by), pi, server);
            }
        }
        self.start_next(pi, server);
    }

    // ── The end of the session ───────────────────────────────────────────

    /// Tells all of them to end.
    pub fn end(&self) {
        for process in self.list.iter().filter_map(|child| child.process.as_ref()) {
            process.shutdown(GRACE + Duration::from_millis(200));
        }
    }

    /// Waits until they have, or until `deadline`.
    pub fn wait_ended(&mut self, inputs: &Receiver<Input>, deadline: Instant) {
        while self.at_work() > 0 {
            let left = deadline.saturating_duration_since(Instant::now());
            match inputs.recv_timeout(left) {
                Ok(Input::Child(Event::Said {
                    id,
                    said: Incoming::Exited(_),
                })) => {
                    if let Some(at) = self.at(&id) {
                        self.list[at].process = None;
                    }
                }
                Ok(_) => {}
                Err(_) => return,
            }
        }
    }
}

/// The permission mode `role` starts in when its session is in `mode`: the
/// same, whether it writes or not, unless its program would then use tools the
/// role doesn't have without asking us, who refuse them: the nearest that asks.
/// In `super-yolo` the translators answer by themselves where that can happen
/// ([`Options::is_super_yolo_role`]).
fn starting_mode<'a>(role: &Role, mode: &'a str) -> &'a str {
    let runs_in = |kind| matches!(role.runner, Runner::Agent(spec) if spec.kind == kind);
    let (is_claude, is_agy) = (runs_in(claude::SPEC.kind), runs_in(agy::SPEC.kind));
    match mode {
        // Its control doesn't work in one that another program started, so the
        // extension asks for all but the changes in the folder.
        "auto" if matches!(role.runner, Runner::GentleShell) => "yolo",
        // It can't be kept from either of its tools that change files, which
        // wouldn't ask.
        "auto" | "yolo" if is_agy && !role.edits_and_writes() => "normal",
        // Nor from any other, those of the servers it finds by itself too.
        "auto" if is_agy && role.tools.is_some() => "yolo",
        // Nor from the other tools of the MCP servers it has.
        "auto" if is_claude && roles::has_some_mcp(&role.tools) => "yolo",
        mode => mode,
    }
}

/// The model, effort and tools of `role` as Gentle Shell's arguments.
fn gentle_shell_args(role: &Role) -> Vec<String> {
    let mut args: Vec<String> = Vec::new();
    match (&role.model, &role.effort) {
        (Some(model), Some(effort)) => args.extend(["--model".into(), format!("{model}:{effort}")]),
        (Some(model), None) => args.extend(["--model".into(), model.clone()]),
        (None, Some(effort)) => args.extend(["--thinking".into(), effort.clone()]),
        (None, None) => {}
    }
    let Some(tools) = &role.tools else {
        return args;
    };
    if tools.is_empty() {
        args.push("--no-tools".into());
        return args;
    }
    let mut names = tools.clone();
    if tools
        .iter()
        .any(|name| name == "mcp" || name.starts_with("mcp__"))
    {
        // Pi takes a server's tools by a pattern, and gives no other then.
        let servers = tools.iter().filter(|name| {
            let server = name.strip_prefix("mcp__");
            server.is_some_and(|server| !server.contains("__"))
        });
        names.extend(servers.map(|server| format!("{server}__*")));
        // What Pi reaches MCP's tools with.
        names.retain(|name| name != "mcp");
        for name in ["codemode", "tool_search"].map(String::from) {
            if !names.contains(&name) {
                names.push(name);
            }
        }
    } else {
        // Codemode reaches them otherwise.
        let mcp = "mcp__*,list_mcp_resources,list_mcp_resource_templates,read_mcp_resource";
        args.extend(["--exclude-tools".into(), mcp.into()]);
    }
    args.extend(["--tools".into(), names.join(",")]);
    args
}

/// The file whose lock is the turn to write in `cwd`, by whatever name others
/// know it.
fn folder_lock(cwd: &Path, dir: &Path) -> Result<File> {
    let folder =
        dunce::canonicalize(cwd).with_context(|| format!("Couldn't open {}", cwd.display()))?;
    let name = digest(&SHA256, folder.as_os_str().as_encoded_bytes());
    let name: String = name.as_ref()[..16]
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    let open = || {
        std::fs::create_dir_all(dir)?;
        let mut file = File::options();
        let file = file.create(true).truncate(false).write(true);
        file.open(dir.join(name))
    };
    open().with_context(|| format!("Couldn't write in {}", dir.display()))
}
