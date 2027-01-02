//! The process: reads Pi's commands and the agent's lines, answers the
//! commands, and ends the agent when it ends.

use std::io::{BufRead as _, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Child, Stdio};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::time::{Duration, Instant};

use anyhow::{Context as _, Result, anyhow, bail};
use gentle_core::profiles::thinking_levels;
use gentle_core::sessions::manage::clean_name;
use serde_json::{Value, json};

use super::children::{self, Children};
use super::desktop::{self, ForHost};
use super::log::Log;
use super::mcp::{self, Request, Server};
use super::pi::Pi;
use super::profile::{self, Profile};
use super::sessions::{self, Place, Query};
use super::shell::Shell;
use super::tools::STOPPED;
use super::tools_host::{self, EVENT, Prompt, ToolsHost, Untold, When};
use super::trust::{self, Trust};
use super::{Agent, Answer, Image, Link, Message, Options, Reply, now_ms, uuid};
use crate::StderrTail;
use crate::desktop_rpc::SessionsScope;
use crate::harness::{self, Harness};

/// How long the agent has to end by itself. Whoever started us waits 3 s
/// before it kills everything.
pub(super) const GRACE: Duration = Duration::from_secs(2);
/// How much of it goes, at most, in writing what it hasn't read yet.
const LAST_LINES: Duration = Duration::from_millis(500);

pub(super) enum Input {
    /// A line from whoever started us.
    Command(Value),
    /// They closed our input.
    Closed,
    /// A signal asked us to end.
    #[cfg(unix)]
    Signal(i32),
    /// The harness to start the agent with.
    Harness(Result<Harness>),
    /// A line from the agent process started `start`th.
    Agent { start: u32, record: Value },
    /// That process ended, with what it wrote to stderr last.
    Ended { start: u32, stderr: String },
    /// The agent called one of Gentle's tools.
    Mcp(mcp::Event),
    /// An agent that `run_agent` started said or did something.
    Child(children::Event),
    /// The process of the other tools said something.
    Tools(tools_host::Event),
    /// The conversations `reply` waits for were read.
    Listed { reply: Reply, page: Value },
    /// The `number`th command of the user ended.
    Ran { number: u32 },
}

/// Gentle's own tools: their server, the agents one of them runs, and the
/// process that has the rest.
pub(super) struct Gentle {
    pub server: Server,
    pub children: Children,
    pub tools: ToolsHost,
}

const ANSWER_FIRST: &str = "Answer first whether you trust this folder";

struct Host {
    options: Options,
    agent: Box<dyn Agent>,
    pi: Pi,
    /// The agent's process, once it runs.
    child: Option<Child>,
    link: Link,
    /// Counts the processes, to tell a line of one we already left.
    start: u32,
    cwd: PathBuf,
    /// Where new sessions go.
    sessions: PathBuf,
    input: Sender<Input>,
    /// Commands that wait for the agent's first answers.
    early: Vec<Value>,
    /// A tools/list during initialization can start the peer listener already.
    early_prompts: Vec<Prompt>,
    /// The question whether to trust the folder, while it waits.
    asking: Option<Asking>,
    /// None in an agent that `run_agent` started.
    gentle: Option<Gentle>,
    /// What the agent has to know with the next message.
    later: Vec<Message>,
    /// The rules of the user's profile that the agent was told since it started,
    /// and after how many of [`Pi::losses`].
    told: (Option<&'static str>, u32),
    /// The commands of the user that run, and how many there were.
    shells: Vec<(Shell, Reply)>,
    ran: u32,
    /// Until when the agent can take to stop its turn.
    stop_by: Option<Instant>,
}

struct Asking {
    dialog: String,
    then: Then,
}

/// What waits for the answer.
enum Then {
    /// The start of the agent.
    Start,
    /// The change to another session: the one in `path`, or a new one.
    Change { path: Option<PathBuf>, reply: Reply },
    /// A command that gives the agent something to do.
    Command { command: Value, reply: Reply },
    /// The messages in the queue.
    Queue,
}

/// Runs a session until its input or its agent ends; the exit code.
pub(super) fn run(mut options: Options) -> Result<i32> {
    let cwd = std::env::current_dir().context("Couldn't tell the working folder")?;
    let beside = || options.session.as_ref()?.parent().map(Path::to_path_buf);
    let sessions = options.sessions.clone().or_else(beside);
    let sessions = sessions.ok_or_else(|| anyhow!("There is nowhere to keep sessions"))?;
    let spec = options.spec;
    let mut log = match &options.session {
        Some(file) => Log::open(file, spec, &cwd)?,
        None => new_log(&sessions, &options, &cwd),
    };
    for (chosen, given) in [
        (&mut log.chosen_model, &options.model),
        (&mut log.chosen_effort, &options.effort),
        (&mut log.chosen_mode, &options.mode),
    ] {
        if given.is_some() {
            chosen.clone_from(given);
        }
    }
    let (input, inputs) = channel();
    #[cfg(unix)]
    on_signal(input.clone())?;
    let mut pi = Pi::new(log, spec.provider);
    let mut gentle = None;
    if options.role_prompt.is_none() {
        let mcp = input.clone();
        let started = Server::start(&sessions.with_file_name("mcp"), move |event| {
            mcp.send(Input::Mcp(event)).is_ok()
        });
        match started {
            Ok(server) => {
                options.gentle = server.launch.clone();
                let children = Children::new(options.clone(), &cwd, &sessions, input.clone());
                let dir = sessions.with_file_name("tools-host");
                let tools = ToolsHost::new(&cwd, dir, options.waits, input.clone());
                gentle = Some(Gentle {
                    server,
                    children,
                    tools,
                });
            }
            // The rest of the session works without them.
            Err(error) => pi.warn(&format!("Gentle's tools aren't available: {error:#}")),
        }
    }
    let mut host = Host {
        agent: (spec.new)(options.clone()),
        options,
        pi,
        child: None,
        link: Link::none(),
        start: 0,
        cwd,
        sessions,
        input,
        early: Vec::new(),
        early_prompts: Vec::new(),
        asking: None,
        gentle,
        later: Vec::new(),
        told: (None, 0),
        shells: Vec::new(),
        ran: 0,
        stop_by: None,
    };
    match host.options.harness.clone() {
        // It can take seconds, and the session has to show meanwhile.
        Some(root) => {
            let (input, cwd) = (host.input.clone(), host.cwd.clone());
            let thread = std::thread::Builder::new().name("agent-harness".into());
            thread.spawn(move || {
                let _ = input.send(Input::Harness(harness::ready(&root, &cwd)));
            })?;
        }
        None => host.open()?,
    }
    read_commands(host.input.clone())?;
    let ended = host.serve(&inputs);
    // All at the same time: whoever started us doesn't wait long.
    let deadline = Instant::now() + GRACE + Duration::from_millis(600);
    let mut tools = None;
    host.end_shells();
    host.pi.save_ran();
    if let Some(gentle) = &mut host.gentle {
        gentle.children.end();
        tools = gentle.tools.end(&mut host.pi);
    }
    if let Some(child) = host.child {
        stop(child, host.link);
    }
    if let Some(gentle) = &mut host.gentle {
        gentle.children.wait_ended(&inputs, deadline);
    }
    if let Some(tools) = tools {
        let _ = tools.join();
    }
    ended
}

/// A new conversation, in the permission mode that the user's Gentle Shell
/// begins its own with. One there was keeps its mode, and a role has its
/// session's.
fn new_log(sessions: &Path, options: &Options, cwd: &Path) -> Log {
    let mut log = Log::create(sessions, options.spec, cwd);
    if options.role_prompt.is_none()
        && let Some(mode) = crate::permission_mode::default_mode()
    {
        // It waits for the first message: nothing is written yet, or fails.
        let _ = log.mode(mode.id());
    }
    log
}

/// Starts the agent on the conversation of `pi.log`.
pub(super) fn start(
    agent: &mut dyn Agent,
    pi: &mut Pi,
    cwd: &Path,
    start: u32,
    input: &Sender<Input>,
) -> Result<(Child, Link)> {
    let mut command = agent.command(cwd, pi)?;
    let program = Path::new(command.get_program()).display().to_string();
    // It stays in our process group, which is what gets killed if we don't
    // end in time.
    let mut child = command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .with_context(|| format!("Couldn't start {program}"))?;
    crate::contain(&child);
    let pipe = || anyhow!("{program} has no pipes");
    let stdin = child.stdin.take().ok_or_else(pipe)?;
    let link = Link::new(stdin, start, input.clone())?;
    let stdout = child.stdout.take().ok_or_else(pipe)?;
    let stderr = child.stderr.take().ok_or_else(pipe)?;
    let errors = std::thread::Builder::new()
        .name("agent-stderr".into())
        .spawn(move || {
            let mut tail = StderrTail::new();
            for line in BufReader::new(stderr).split(b'\n').map_while(Result::ok) {
                let line = String::from_utf8_lossy(&line);
                eprintln!("{line}");
                tail.push(&line);
            }
            tail.lines().join("\n")
        })?;
    let input = input.clone();
    std::thread::Builder::new()
        .name("agent-stdout".into())
        .spawn(move || {
            for line in BufReader::new(stdout).split(b'\n').map_while(Result::ok) {
                match serde_json::from_slice(&line) {
                    Ok(record) => {
                        if input.send(Input::Agent { start, record }).is_err() {
                            return;
                        }
                    }
                    Err(_) => eprintln!("{}", String::from_utf8_lossy(&line)),
                }
            }
            let stderr = errors.join().unwrap_or_default();
            let _ = input.send(Input::Ended { start, stderr });
        })?;
    Ok((child, link))
}

/// Ends the agent: asked first, so that it stops what it runs, then killed.
#[cfg_attr(not(unix), allow(unused_mut))]
pub(super) fn stop(mut child: Child, link: Link) {
    let deadline = Instant::now() + GRACE;
    // What it was told goes first, as the signal can end it at once.
    let writer = link.close();
    while let Some(writer) = &writer
        && !writer.is_finished()
        && deadline.saturating_duration_since(Instant::now()) > GRACE - LAST_LINES
    {
        std::thread::sleep(Duration::from_millis(5));
    }
    #[cfg(unix)]
    if matches!(child.try_wait(), Ok(None))
        && let Some(mut term) = crate::signal("-TERM", &child.id().to_string())
    {
        let _ = term.wait();
    }
    end_by(child, deadline);
}

/// Waits for `child`, which has to end by itself, and kills it if it doesn't.
pub(super) fn end(child: Child) {
    end_by(child, Instant::now() + GRACE);
}

fn end_by(mut child: Child, deadline: Instant) {
    while Instant::now() < deadline && matches!(child.try_wait(), Ok(None)) {
        std::thread::sleep(Duration::from_millis(20));
    }
    if matches!(child.try_wait(), Ok(None)) {
        crate::kill_tree(&mut child);
    }
}

pub(super) fn read_commands(input: Sender<Input>) -> std::io::Result<()> {
    let read = move || {
        for line in std::io::stdin().lock().split(b'\n').map_while(Result::ok) {
            if line.iter().all(u8::is_ascii_whitespace) {
                continue;
            }
            // One that isn't JSON gets the answer of a command without a type.
            let command = serde_json::from_slice(&line).unwrap_or_default();
            if input.send(Input::Command(command)).is_err() {
                return;
            }
        }
        let _ = input.send(Input::Closed);
    };
    let thread = std::thread::Builder::new().name("agent-commands".into());
    thread.spawn(read).map(|_| ())
}

/// SIGTERM, SIGINT and SIGHUP end the session in order. A handler may only
/// do what is safe in a signal, so it writes the signal's number to a socket
/// that a thread reads. The agent doesn't inherit it.
#[cfg(unix)]
pub(super) fn on_signal(input: Sender<Input>) -> Result<()> {
    use std::io::Read as _;
    use std::os::fd::IntoRawFd as _;
    use std::sync::atomic::{AtomicI32, Ordering};

    static WAKE: AtomicI32 = AtomicI32::new(-1);
    extern "C" fn wake(signal: libc::c_int) {
        let byte = signal as u8;
        // SAFETY: `write` is async-signal-safe, and the socket stays open for
        // as long as the process runs.
        unsafe {
            libc::write(WAKE.load(Ordering::Relaxed), (&raw const byte).cast(), 1);
        }
    }

    let (mut woken, waker) = std::os::unix::net::UnixStream::pair()?;
    WAKE.store(waker.into_raw_fd(), Ordering::Relaxed);
    for signal in [libc::SIGTERM, libc::SIGINT, libc::SIGHUP] {
        // SAFETY: `wake` only writes one byte, see above.
        unsafe {
            libc::signal(
                signal,
                wake as extern "C" fn(libc::c_int) as libc::sighandler_t,
            );
        }
    }
    let thread = std::thread::Builder::new().name("agent-signals".into());
    thread.spawn(move || {
        let mut byte = [0u8];
        while woken.read_exact(&mut byte).is_ok() {
            if input.send(Input::Signal(byte[0].into())).is_err() {
                return;
            }
        }
    })?;
    Ok(())
}

impl Gentle {
    fn requested(&mut self, request: Request, pi: &mut Pi) {
        let Self {
            server,
            children,
            tools,
        } = self;
        match request {
            Request::Tools(call) => return tools.list(call, &pi.log),
            Request::Call { call, tool, args } if tools.takes(&tool, &args) => {
                return tools.call(call, &tool, args, pi, server);
            }
            Request::Cancelled { conn, ref id } => {
                tools.forget(|call| call.is(conn, id), pi, server)
            }
            Request::Gone { conn } => tools.forget(|call| call.came_from(conn), pi, server),
            Request::Call { .. } => {}
        }
        children.requested(request, pi, server);
    }
}

/// The agents and the calls that ended while nobody waited: their cards, and
/// what the session's agent is told.
fn untold(children: &mut Children, tools: &mut ToolsHost, pi: &mut Pi) -> Option<Message> {
    let mut told = Vec::new();
    for (id, said) in children.untold() {
        let details = pi.subagents.get(&id).map(|task| task.details());
        pi.custom(
            json!({"role": "custom", "customType": "gentle-agents.result",
            "content": said, "display": true, "details": details, "timestamp": now_ms()}),
        );
        told.push(said);
    }
    for Untold {
        id,
        tool,
        result,
        is_error,
    } in tools.untold()
    {
        let blocks = result["content"].as_array().into_iter().flatten();
        let words: Vec<_> = blocks.filter_map(|block| block["text"].as_str()).collect();
        let how = if is_error { "failed" } else { "ended" };
        let said = format!("{tool} {how} ({id}):\n\n{}", words.join("\n"));
        // A surface comes back from the session as this one left it.
        let kind = match &*tool {
            "gentle_ui" => "gentle-ui.event",
            tool => tool,
        };
        pi.custom(
            json!({"role": "custom", "customType": kind, "content": said,
            "display": true, "details": result["details"], "timestamp": now_ms()}),
        );
        told.push(said);
    }
    (!told.is_empty()).then(|| Message {
        id: uuid(),
        text: told.join("\n\n"),
        images: Vec::new(),
        hidden: true,
    })
}

impl Host {
    fn serve(&mut self, inputs: &Receiver<Input>) -> Result<i32> {
        loop {
            let calls = self.gentle.iter();
            let calls = calls
                .flat_map(|gentle| [gentle.children.deadline(), gentle.tools.deadline()])
                .flatten();
            let input = match calls.chain(self.stop_by).min() {
                Some(at) => inputs.recv_timeout(at.saturating_duration_since(Instant::now())),
                None => inputs.recv().map_err(|_| RecvTimeoutError::Disconnected),
            };
            let input = match input {
                Ok(input) => input,
                Err(RecvTimeoutError::Timeout) => {
                    if let Some(gentle) = &mut self.gentle {
                        let (now, pi, server) = (Instant::now(), &mut self.pi, &mut gentle.server);
                        gentle.children.answer_waiting(now, pi, server);
                        gentle.tools.answer_waiting(now, pi, server);
                    }
                    self.still_stopping()?;
                    self.tend();
                    continue;
                }
                Err(RecvTimeoutError::Disconnected) => return Ok(0),
            };
            match input {
                Input::Mcp(event) => {
                    if let Some(gentle) = &mut self.gentle
                        && let Some(request) = gentle.server.received(event)
                    {
                        gentle.requested(request, &mut self.pi);
                    }
                }
                Input::Tools(event) => {
                    if let Some(Gentle { server, tools, .. }) = &mut self.gentle
                        && let Some(prompt) = tools.received(event, &mut self.pi, server)
                    {
                        self.prompted(prompt);
                    }
                }
                Input::Child(event) => {
                    if let Some(gentle) = &mut self.gentle {
                        let Gentle {
                            server, children, ..
                        } = gentle;
                        children.received(event, &mut self.pi, server);
                    }
                }
                Input::Listed { reply, page } => self.pi.reply(reply, Ok(page)),
                Input::Ran { number } => {
                    let at = self.shells.iter().position(|it| it.0.number == number);
                    if let Some((shell, reply)) = at.map(|at| self.shells.remove(at)) {
                        self.ran(shell, reply);
                    }
                }
                Input::Command(command) => self.command(command)?,
                Input::Closed => return Ok(0),
                #[cfg(unix)]
                Input::Signal(signal) => return Ok(128 + signal),
                Input::Harness(harness) => {
                    let mut harness = harness?;
                    if let Some(error) = harness.update_error.take() {
                        self.pi.warn(&format!(
                            "The harness couldn't be updated, so this session uses the version \
                             from before: {error}"
                        ));
                    }
                    self.options.fill(harness);
                    self.open()?;
                }
                Input::Agent { start, record } if start == self.start => {
                    self.agent_says(&record)?;
                }
                Input::Ended { start, .. }
                    if start == self.start && !self.pi.ready && self.pi.log.forget() =>
                {
                    // It couldn't open its conversation, which it may have
                    // lost: a new one hears what was said.
                    if let Some(child) = self.child.take() {
                        end(child);
                    }
                    self.start_agent(self.options.project_settings, None)?;
                }
                Input::Ended { start, stderr } if start == self.start => {
                    let said = self.agent.last_error().unwrap_or("no reason given");
                    let why = if stderr.is_empty() { said } else { &stderr };
                    self.pi.cut(false);
                    bail!("{} ended: {why}", self.options.spec.name);
                }
                Input::Agent { .. } | Input::Ended { .. } => {}
            }
            self.still_stopping()?;
            let pi = &self.pi;
            let closed = self.asking.take_if(|asking| !pi.asks(&asking.dialog));
            if let Some(asking) = closed {
                self.trust_answered(asking, &Answer::Cancelled)?;
            }
            if let Some(gentle) = &mut self.gentle {
                gentle.children.close_dialogs(&mut self.pi);
                gentle.tools.close_dialogs(&self.pi);
            }
            self.tend();
            if self.pi.broken {
                // Nobody reads us.
                return Ok(0);
            }
        }
    }

    /// An agent that doesn't stop would show as working for ever: it ends.
    fn still_stopping(&mut self) -> Result<()> {
        if !self.pi.stopping() {
            self.stop_by = None;
        }
        if self.stop_by.is_some_and(|by| by <= Instant::now()) {
            self.pi.cut(true);
            let (name, waited) = (self.options.spec.name, self.options.waits.stop);
            bail!("{name} ended: it didn't stop in {} s", waited.as_secs());
        }
        Ok(())
    }

    /// What goes on by itself after anything that happens.
    fn tend(&mut self) {
        let Some(gentle) = &mut self.gentle else {
            return;
        };
        let Gentle {
            server,
            children,
            tools,
        } = gentle;
        let pi = &mut self.pi;
        for call in tools.listed() {
            let mut all = children.tools();
            if let Some(all) = all.as_array_mut() {
                all.extend(tools.tools());
            }
            server.tools(&call, all);
        }
        tools.go_on(pi);
        tools.show_partials(pi);
        tools.idle(!pi.running, pi, server);
        pi.given.append(&mut server.given);
        if pi.ready && !pi.busy() && self.asking.is_none() {
            // As Gentle Shell: it goes on when an agent it left at work ends.
            if let Some(message) = untold(children, tools, pi) {
                self.go_on(message);
            }
        }
    }

    /// Does what an extension wants said to the agent.
    fn prompted(&mut self, prompt: Prompt) {
        // Next-turn context must be available when the first waiting command starts.
        if !self.pi.ready && prompt.when != When::NextTurn {
            self.early_prompts.push(prompt);
            return;
        }
        let Prompt { message, when } = prompt;
        match when {
            When::NextTurn => self.later.push(message),
            _ if !self.pi.busy() => self.go_on(message),
            when => {
                self.send(message, when != When::FollowUp);
            }
        }
    }

    /// Starts the agent, now or once the user says whether they trust the
    /// folder: never first with settings that nobody trusted.
    fn open(&mut self) -> Result<()> {
        match trust::decide(self.options.spec, &self.cwd, &self.sessions) {
            Trust::Load => self.start_agent(true, None),
            Trust::LeaveOut(notice) => self.start_agent(false, notice),
            Trust::Ask => {
                self.ask_trust(Then::Start);
                Ok(())
            }
        }
    }

    /// Whether the folder has settings now that nobody trusts, and the agent
    /// would load them with the next message: it can't leave them out, and
    /// started when there were none.
    fn needs_trust(&self) -> bool {
        let Options {
            spec,
            project_settings,
            ..
        } = self.options;
        !project_settings
            && !spec.leaves_settings_out
            && matches!(trust::decide(spec, &self.cwd, &self.sessions), Trust::Ask)
    }

    /// Asks before `command` reaches the agent. A no refuses it, which gives
    /// its text back.
    fn hold(&mut self, command: &Value, reply: Reply) -> Option<(Reply, Result<Value, String>)> {
        if self.asking.is_some() {
            return Some((reply, Err(ANSWER_FIRST.into())));
        }
        let command = command.clone();
        self.ask_trust(Then::Command { command, reply });
        None
    }

    fn ask_trust(&mut self, then: Then) {
        let question = trust::question(self.options.spec, &self.cwd);
        let dialog = self.pi.ask(question);
        self.asking = Some(Asking { dialog, then });
    }

    fn trust_answered(&mut self, asking: Asking, answer: &Answer) -> Result<()> {
        let spec = self.options.spec;
        let trusted = trust::answer(answer);
        if let Some(trusted) = trusted.filter(|yes| *yes || spec.leaves_settings_out)
            && let Err(error) = trust::remember(&self.cwd, &self.sessions, trusted)
        {
            self.pi.warn(&format!(
                "Your answer couldn't be saved, so you will be asked again: {error:#}"
            ));
        }
        let load = trusted == Some(true);
        let answer = match asking.then {
            Then::Start if load || spec.leaves_settings_out => {
                let notice = (!load).then(|| trust::left_out(spec));
                return self.start_agent(load, notice);
            }
            Then::Start => bail!(trust::not_opened(spec)),
            // Read again: the talk may have gone on while it asked.
            Then::Change { path, reply } if load => match self.log_of(path.as_deref()) {
                Ok(log) => self.go_to(log, reply, true, None),
                Err(error) => Some((reply, Err(error))),
            },
            Then::Change { reply, .. } => Some((reply, Ok(json!({"cancelled": true})))),
            Then::Command { command, reply } if load => {
                self.options.project_settings = true;
                let kind = command["type"].as_str().unwrap_or_default();
                self.run(kind, &command, reply)
            }
            Then::Command { reply, .. } => Some((reply, Err(trust::not_sent(spec)))),
            Then::Queue if load => {
                self.options.project_settings = true;
                if let Some(message) = self.pi.take_queued() {
                    self.begin(&message);
                }
                None
            }
            // They stay in the queue, from which the user can take them back.
            Then::Queue => {
                self.pi.inform(&trust::not_sent(spec));
                None
            }
        };
        if let Some((reply, result)) = answer {
            self.pi.reply(reply, result);
        }
        Ok(())
    }

    fn start_agent(&mut self, project_settings: bool, notice: Option<String>) -> Result<()> {
        if let Some(notice) = notice {
            self.pi.inform(&notice);
        }
        self.options.project_settings = project_settings;
        let own = self.own_profile();
        if let Some(gentle) = &mut self.gentle {
            gentle.children.profile = own;
        }
        self.agent = (self.options.spec.new)(self.options.clone());
        self.start += 1;
        self.told.0 = None;
        let agent = &mut *self.agent;
        let (child, link) = start(agent, &mut self.pi, &self.cwd, self.start, &self.input)?;
        (self.child, self.link) = (Some(child), link);
        agent.started(&mut self.pi, &mut self.link);
        Ok(())
    }

    /// The session's profile: what its conversation says, or the one that
    /// counts in the folder now. A new conversation keeps that one, and begins
    /// with its model unless it was given another. None when the files can't
    /// be read: they are, again, when a role needs them.
    fn own_profile(&mut self) -> Option<Result<Profile, String>> {
        let places = self.gentle.as_ref()?.children.places();
        match self.pi.log.profile.as_ref().map(profile::recorded) {
            Some(Ok(Some(own))) => return Some(Ok(own)),
            Some(Err(why)) => return Some(Err(why)),
            Some(Ok(None)) | None => {}
        }
        let now = profile::active(&self.cwd, &places.config, places.project.is_some());
        let own = now.ok()?.unwrap_or_else(Profile::none);
        if self.pi.log.is_new() {
            let log = &mut self.pi.log;
            let model = log.chosen_model.take();
            let effort = log.chosen_effort.take();
            self.pi.profile_is(&own);
            let log = &mut self.pi.log;
            if model.is_some() && log.chosen_model != model {
                (log.chosen_model, log.chosen_effort) = (model, effort);
            } else if effort.is_some() {
                log.chosen_effort = effort;
            }
        }
        Some(Ok(own))
    }

    fn agent_says(&mut self, record: &Value) -> Result<()> {
        let was_ready = self.pi.ready;
        let next = self.agent.received(record, &mut self.pi, &mut self.link)?;
        if let Some(message) = next {
            self.go_on(message);
        }
        if let Some((level, reply)) = self.pi.then_effort.take()
            && let Some((reply, error)) = self.set_effort(&level, reply)
        {
            self.pi.reply(reply, error);
        }
        if self.pi.ready && !was_ready {
            if let Some(gentle) = &self.gentle {
                gentle.tools.listen();
            }
            // A peer follow-up must not make the agent busy before a waiting user prompt.
            for command in std::mem::take(&mut self.early) {
                self.command(command)?;
            }
            for prompt in std::mem::take(&mut self.early_prompts) {
                self.prompted(prompt);
            }
        }
        Ok(())
    }

    /// Goes on with `message`, which nobody sends now: when the user has to
    /// trust the folder first, it waits in the queue.
    fn go_on(&mut self, message: Message) {
        if !self.needs_trust() {
            return self.begin(&message);
        }
        self.pi.keep_queued(message);
        if self.asking.is_none() {
            self.ask_trust(Then::Queue);
        } else {
            // The question open is about another session.
            self.pi.inform(&trust::not_sent(self.options.spec));
        }
    }

    /// Shows `message` and gives it to the agent, with what it missed and what
    /// waited for it.
    fn begin(&mut self, message: &Message) {
        // A command would take them for its arguments.
        let is_command = message.text.starts_with('/');
        let note = self.pi.handover(is_command, &self.cwd);
        self.pi.user(message);
        let mut message = message.clone();
        if let Some(note) = note {
            message.text += &format!("\n\n{note}");
        }
        if !is_command {
            for later in std::mem::take(&mut self.later) {
                message.text += &format!("\n\n{}", later.text);
                message.images.extend(later.images);
            }
            if let Some(rules) = self.new_rules() {
                message.text += &format!("\n\n{rules}");
            }
        }
        self.agent.prompt(&message, &mut self.link);
    }

    /// How the user's profile has the work done, when the agent doesn't know.
    fn new_rules(&mut self) -> Option<String> {
        let rules = self.gentle.as_ref()?.children.workflow().orchestrator();
        let (told, losses) = self.told;
        let forgot = !rules.is_empty() && losses != self.pi.losses;
        self.told = (Some(rules), self.pi.losses);
        let had = self.pi.log.has_rules;
        let knows = match told {
            Some(told) => told == rules && !forgot,
            // A conversation that goes on can still have some.
            None => rules.is_empty() && !had,
        };
        if knows {
            return None;
        }
        if had == rules.is_empty() {
            self.pi.has_rules(!had);
        }
        Some(match rules {
            "" => "The rules given before from the user's profile no longer hold.".into(),
            rules => format!(
                "From the user's profile, and instead of any other given before from it, until \
                told otherwise:\n\n{rules}"
            ),
        })
    }

    fn command(&mut self, mut command: Value) -> Result<()> {
        let kind = command["type"].as_str().unwrap_or_default().to_string();
        if kind == "extension_ui_response" {
            if let Some((dialog, answer)) = self.pi.answered(&command) {
                if let Some(asking) = self.asking.take_if(|asking| asking.dialog == dialog) {
                    return self.trust_answered(asking, &answer);
                }
                if let Some(gentle) = &mut self.gentle
                    && (gentle.children.answered(&dialog, &command, &mut self.pi)
                        || gentle.tools.answered(&dialog, &command))
                {
                    return Ok(());
                }
                let link = &mut self.link;
                self.agent.answered(&dialog, answer, &mut self.pi, link);
            }
            return Ok(());
        }
        // What can be told without the agent is told at once: a tab and the
        // server wait for these to show the session.
        let at_once = ["get_state", "get_messages"].contains(&&*kind);
        if !self.pi.ready && !at_once {
            self.early.push(command);
            return Ok(());
        }
        let reply = Reply::Rpc {
            id: command["id"].take(),
            command: kind.clone(),
        };
        if let Some((reply, result)) = self.run(&kind, &command, reply) {
            self.pi.reply(reply, result);
        }
        Ok(())
    }

    /// Runs a command. Its answer, unless it was given or comes later.
    fn run(
        &mut self,
        kind: &str,
        command: &Value,
        reply: Reply,
    ) -> Option<(Reply, Result<Value, String>)> {
        let link = &mut self.link;
        let text = |key: &str| command[key].as_str().unwrap_or_default();
        let result = match kind {
            "get_state" => Ok(self.state()),
            "get_messages" => {
                let messages = self.pi.log.messages();
                let messages = messages.map(|messages| json!({"messages": messages}));
                messages.map_err(|error| format!("{error:#}"))
            }
            "get_session_stats" => Ok(self.stats()),
            "get_last_assistant_text" => self.last_text(),
            "get_available_models" => {
                let models = self.pi.models.iter();
                let models: Vec<_> = models.map(|m| m.info(self.pi.provider)).collect();
                Ok(json!({"models": models}))
            }
            "get_available_thinking_levels" => {
                Ok(json!({"levels": thinking_levels(&self.pi.model_info())}))
            }
            "get_commands" => {
                let desktop = json!({"name": "gentle:desktop", "source": "extension",
                    "description": "Desktop records"});
                let theirs = self.gentle.iter().flat_map(|gentle| &gentle.tools.commands);
                let theirs = theirs.map(|command| {
                    json!({"name": command["name"], "description": command["description"],
                        "source": "extension"})
                });
                let commands = self.pi.commands.iter().cloned().chain([desktop]);
                Ok(json!({"commands": commands.chain(theirs).collect::<Vec<_>>()}))
            }
            "prompt" => return self.prompt(command, reply),
            "steer" | "follow_up" => {
                if !self.pi.busy() && self.needs_trust() {
                    return self.hold(command, reply);
                }
                let message = message(command);
                return Some((reply, Ok(self.send(message, kind == "steer"))));
            }
            "clear_queue" => {
                for id in self.pi.clear_queue(reply) {
                    self.agent.withdraw(&id, &mut self.pi, link);
                }
                return None;
            }
            "abort" => {
                if self.pi.busy() {
                    self.pi.stop(reply);
                    let by = Instant::now() + self.options.waits.stop;
                    self.stop_by.get_or_insert(by);
                    self.agent.interrupt(link);
                    if let Some(gentle) = &mut self.gentle {
                        let (pi, server) = (&mut self.pi, &mut gentle.server);
                        gentle.children.stop_turn(pi, server);
                        gentle.tools.stop(STOPPED, pi, server);
                        // The user wants quiet: it hears the rest next time.
                        let Gentle {
                            children, tools, ..
                        } = gentle;
                        self.later.extend(untold(children, tools, pi));
                    }
                    return None;
                }
                Ok(Value::Null)
            }
            "compact" => {
                if self.pi.busy() {
                    Err("Stop the current turn before compacting".into())
                } else if self.needs_trust() {
                    return self.hold(command, reply);
                } else {
                    self.pi.compaction_start("manual");
                    let instructions = text("customInstructions");
                    let link = &mut self.link;
                    self.agent.compact(instructions, reply, &mut self.pi, link);
                    return None;
                }
            }
            "set_model" => {
                self.agent.set_model(text("modelId"), reply, link);
                return None;
            }
            "set_thinking_level" => {
                return self.set_effort(text("level"), reply);
            }
            "set_session_name" => match clean_name(text("name")) {
                Some(name) => {
                    self.pi.save("session_info", json!({"name": name}));
                    let changed = json!({"type": "session_info_changed", "name": name});
                    self.pi.emit(&changed);
                    Ok(Value::Null)
                }
                None => Err("A session name can't be empty".into()),
            },
            // Only the user's: a role does what its agent asks for.
            "bash" if self.options.role_prompt.is_none() => {
                self.ran += 1;
                let (number, input) = (self.ran, self.input.clone());
                let ended = move || {
                    let _ = input.send(Input::Ran { number });
                };
                let id = match &reply {
                    Reply::Rpc { id, .. } => id.clone(),
                    _ => Value::Null,
                };
                match Shell::start(command, id, &self.cwd, number, ended) {
                    Ok(shell) => {
                        self.shells.push((shell, reply));
                        return None;
                    }
                    Err(error) => Err(format!("{error:#}")),
                }
            }
            "abort_bash" if self.options.role_prompt.is_none() => {
                self.shells.iter().for_each(|(shell, _)| shell.stop());
                Ok(Value::Null)
            }
            "new_session" => return self.change_session(None, reply),
            "switch_session" => {
                let path = text("sessionPath").into();
                return self.change_session(Some(path), reply);
            }
            _ => Err(format!(
                "{kind} isn't available with {}",
                self.options.spec.name
            )),
        };
        Some((reply, result))
    }

    /// Keeps what `shell` said, and tells it.
    fn ran(&mut self, shell: Shell, reply: Reply) {
        let mut message = json!({"role": "bashExecution", "command": shell.command});
        if shell.hidden {
            message["excludeFromContext"] = json!(true);
        }
        let result = shell.result();
        for (key, value) in result.as_object().into_iter().flatten() {
            message[key] = value.clone();
        }
        message["timestamp"] = json!(now_ms());
        self.pi.ran(message);
        self.pi.reply(reply, Ok(result));
    }

    /// The user's commands end with the conversation they were run in.
    fn end_shells(&mut self) {
        self.shells.iter().for_each(|(shell, _)| shell.stop());
        for (shell, reply) in std::mem::take(&mut self.shells) {
            self.ran(shell, reply);
        }
    }

    /// Sets the effort nearest to `level` that the model there is has. The
    /// answer, when it has none.
    fn set_effort(
        &mut self,
        level: &str,
        mut reply: Reply,
    ) -> Option<(Reply, Result<Value, String>)> {
        if let Some(nearest) = self.pi.nearest_effort(level) {
            if let Reply::Profile { set, .. } = &mut reply {
                // The one it will say.
                *set = Some(nearest.clone());
            }
            self.agent.set_effort(&nearest, reply, &mut self.link);
            return None;
        }
        if level == "off" {
            // The only one it offers: it has it already.
            self.pi.effort_chosen(level, reply);
            return None;
        }
        let model = self.pi.model_info();
        let name = model["name"].as_str().unwrap_or_default();
        Some((reply, Err(format!("{name} has no {level} effort"))))
    }

    fn prompt(&mut self, command: &Value, reply: Reply) -> Option<(Reply, Result<Value, String>)> {
        let message = message(command);
        let (word, rest) = match message.text.split_once(char::is_whitespace) {
            Some((word, rest)) => (word, rest),
            None => (&*message.text, ""),
        };
        if let Some(gentle) = &mut self.gentle
            && let Some(name) = word.strip_prefix('/')
            && gentle.tools.has(name)
        {
            gentle.tools.command(name, rest, reply, &mut self.pi);
            return None;
        }
        // Gentle Shell's own commands: none is for the model.
        match word {
            "/gentle:desktop" => {
                self.pi.reply(reply, Ok(json!({"disposition": "handled"})));
                let name = self.options.spec.name;
                let (agent, gentle) = (&mut *self.agent, self.gentle.as_mut());
                let (pi, link) = (&mut self.pi, &mut self.link);
                let for_host = desktop::request(rest, name, agent, gentle, pi, link)?;
                return match for_host {
                    ForHost::Apply { request, name } => {
                        let (agent, gentle) = (&mut *self.agent, self.gentle.as_mut());
                        let (pi, link) = (&mut self.pi, &mut self.link);
                        desktop::apply(request, &name, agent, gentle, pi, link);
                        None
                    }
                    ForHost::List { query, reply } => self.list_sessions(query, reply),
                    ForHost::Switch { request, id, scope } => self.switch_to(request, id, scope),
                };
            }
            // It would leave this conversation under another id.
            "/clear" => {
                let error = "Start a new session instead of /clear";
                return Some((reply, Err(error.into())));
            }
            // The second comes here when our server couldn't start.
            _ if word.starts_with("/gentle:") || word.strip_prefix('/') == Some(EVENT) => {
                let error = format!("{word} isn't available with {}", self.options.spec.name);
                return Some((reply, Err(error)));
            }
            _ => {}
        }
        let steer = match command["streamingBehavior"].as_str() {
            Some("steer") => true,
            Some("followUp") => false,
            _ if self.pi.busy() => {
                let error = "The agent is working. Set streamingBehavior to 'steer' or 'followUp' \
                    to queue the message.";
                return Some((reply, Err(error.into())));
            }
            _ => false,
        };
        if self.pi.busy() {
            return Some((reply, Ok(self.send(message, steer))));
        }
        if self.needs_trust() {
            return self.hold(command, reply);
        }
        // The answer goes before what the prompt starts.
        self.pi.reply(reply, Ok(json!({"disposition": "started"})));
        self.begin(&message);
        None
    }

    /// Queues `message` when the agent works, else starts a turn with it.
    fn send(&mut self, message: Message, steer: bool) -> Value {
        if !self.pi.busy() {
            self.begin(&message);
            return json!({"disposition": "started"});
        }
        if steer {
            // Not while it compacts: there is no turn to steer. One that needs
            // the user's trust waits for the end of the turn, which asks.
            let sent = self.pi.running
                && !self.needs_trust()
                && self.agent.steer(&message, &mut self.link);
            self.pi.queue_steering(message, sent);
        } else {
            self.pi.queue_follow_up(message);
        }
        json!({"disposition": "queued"})
    }

    fn place(&self) -> Place {
        Place {
            sessions: self.sessions.clone(),
            cwd: self.cwd.clone(),
            kind: self.options.spec.kind,
        }
    }

    /// Reads them in another thread: they can be many, and the agent goes on.
    fn list_sessions(
        &mut self,
        query: Query,
        reply: Reply,
    ) -> Option<(Reply, Result<Value, String>)> {
        let (place, current) = (self.place(), self.pi.log.id.clone());
        let input = self.input.clone();
        std::thread::spawn(move || {
            let page = sessions::page(&place, &query, &current);
            let _ = input.send(Input::Listed { reply, page });
        });
        None
    }

    /// `switch_session` by the id that `list_sessions` gave.
    fn switch_to(
        &mut self,
        request: Value,
        id: String,
        scope: SessionsScope,
    ) -> Option<(Reply, Result<Value, String>)> {
        let refuse = |id, code, why: &str| Some((Reply::Desktop { id, code }, Err(why.into())));
        if id == self.pi.log.id {
            let reply = Reply::Desktop {
                id: request,
                code: "",
            };
            return Some((reply, Ok(json!({"id": id, "changed": false}))));
        }
        if self.asking.is_some() {
            return refuse(request, "sessions_unavailable", ANSWER_FIRST);
        }
        match sessions::find(&self.place(), &id, scope) {
            Some((path, cwd)) if cwd == self.cwd => {
                let reply = Reply::Switch {
                    id: request,
                    session: id,
                };
                self.change_session(Some(path), reply)
            }
            // The agent keeps it with its folder, and wouldn't find it here.
            Some(_) => {
                let why = "This conversation is about another folder: open it there";
                refuse(request, "sessions_unavailable", why)
            }
            None => refuse(request, "not_found", "There is no such conversation here"),
        }
    }

    /// The session in `path`, or a new one.
    fn log_of(&self, path: Option<&Path>) -> Result<Log, String> {
        let spec = self.options.spec;
        match path {
            Some(path) => Log::open(path, spec, &self.cwd).map_err(|error| format!("{error:#}")),
            None => Ok(new_log(&self.sessions, &self.options, &self.cwd)),
        }
    }

    /// Goes on with the session in `path`, or a new one, which follows the
    /// same rule for the project's settings.
    fn change_session(
        &mut self,
        path: Option<PathBuf>,
        reply: Reply,
    ) -> Option<(Reply, Result<Value, String>)> {
        if self.asking.is_some() {
            return Some((reply, Err(ANSWER_FIRST.into())));
        }
        let log = match self.log_of(path.as_deref()) {
            Ok(log) => log,
            Err(error) => return Some((reply, Err(error))),
        };
        match trust::decide(self.options.spec, &self.cwd, &self.sessions) {
            Trust::Load => self.go_to(log, reply, true, None),
            Trust::LeaveOut(notice) => self.go_to(log, reply, false, notice),
            Trust::Ask if self.options.spec.leaves_settings_out => {
                // Any answer starts it: it shows at once, and waits.
                self.leave(log);
                self.pi.reply(reply, Ok(json!({"cancelled": false})));
                self.ask_trust(Then::Start);
                None
            }
            Trust::Ask => {
                // A no must leave the session there is as it was.
                self.ask_trust(Then::Change { path, reply });
                None
            }
        }
    }

    /// Goes on with the conversation of `log`, in an agent of its own.
    fn go_to(
        &mut self,
        log: Log,
        reply: Reply,
        project_settings: bool,
        notice: Option<String>,
    ) -> Option<(Reply, Result<Value, String>)> {
        self.options.project_settings = project_settings;
        let mut pi_log = std::mem::replace(&mut self.pi.log, log);
        let next = self.start + 1;
        let input = self.input.clone();
        let own = self.own_profile();
        let mut agent = (self.options.spec.new)(self.options.clone());
        let started = start(&mut *agent, &mut self.pi, &self.cwd, next, &input);
        std::mem::swap(&mut self.pi.log, &mut pi_log);
        let (child, link) = match started {
            Ok(started) => started,
            Err(error) => return Some((reply, Err(format!("{error:#}")))),
        };
        self.leave(pi_log);
        if let Some(gentle) = &mut self.gentle {
            gentle.children.profile = own;
        }
        (self.child, self.link) = (Some(child), link);
        self.agent = agent;
        self.told.0 = None;
        self.agent.started(&mut self.pi, &mut self.link);
        self.pi.reply(reply, Ok(json!({"cancelled": false})));
        if let Some(notice) = notice {
            self.pi.inform(&notice);
        }
        None
    }

    /// Shows the conversation of `log` instead. From here on the agent there
    /// was only ends, away from the user's sight.
    fn leave(&mut self, log: Log) {
        if let Some(gentle) = &mut self.gentle {
            let (pi, server) = (&mut self.pi, &mut gentle.server);
            gentle.children.stop_all(pi, server);
            gentle.tools.leave(pi, server);
        }
        self.agent.left(&mut self.pi);
        self.early_prompts.clear();
        self.later.clear();
        self.end_shells();
        self.pi.cut(true);
        self.start += 1;
        self.pi.replace_log(log);
        let link = std::mem::replace(&mut self.link, Link::none());
        if let Some(child) = self.child.take() {
            std::thread::spawn(move || stop(child, link));
        }
    }

    fn state(&self) -> Value {
        let pi = &self.pi;
        json!({"sessionId": pi.log.id, "sessionFile": pi.log.path, "sessionName": pi.log.name,
            // By which the agent's other sessions know it.
            "nativeSessionId": pi.log.native, "model": pi.model_info(), "thinkingLevel": pi.thinking_level(),
            "isStreaming": pi.running, "isCompacting": pi.compacting,
            "messageCount": pi.log.totals.messages})
    }

    fn stats(&self) -> Value {
        let totals = &self.pi.log.totals;
        let window = self.pi.window.filter(|window| *window > 0);
        let percent = totals.context.zip(window);
        let percent = percent.map(|(tokens, window)| tokens as f64 * 100.0 / window as f64);
        json!({"sessionId": self.pi.log.id, "sessionFile": self.pi.log.path,
            "userMessages": totals.user, "assistantMessages": totals.assistant,
            "toolCalls": totals.tool_calls, "toolResults": totals.tool_results,
            "totalMessages": totals.messages,
            "tokens": {"input": totals.input, "output": totals.output,
                "cacheRead": totals.cache_read, "cacheWrite": totals.cache_write,
                "total": totals.input + totals.output + totals.cache_read + totals.cache_write},
            "cost": totals.cost,
            "contextUsage": {"tokens": totals.context, "contextWindow": window,
                "percent": percent}})
    }

    fn last_text(&self) -> Result<Value, String> {
        let messages = self
            .pi
            .log
            .messages()
            .map_err(|error| format!("{error:#}"))?;
        let mut said = messages.iter().rev().filter(|m| m["role"] == "assistant");
        let text = said.find_map(|message| {
            let blocks = message["content"].as_array()?.iter();
            let text: Vec<_> = blocks.filter_map(|block| block["text"].as_str()).collect();
            (!text.is_empty()).then(|| text.join(""))
        });
        Ok(json!({"text": text}))
    }
}

/// The message in a `prompt`, `steer` or `follow_up`.
fn message(command: &Value) -> Message {
    let images = command["images"].as_array().into_iter().flatten();
    let text = |value: &Value| value.as_str().unwrap_or_default().to_string();
    Message {
        id: uuid(),
        text: text(&command["message"]),
        images: images
            .map(|image| Image {
                data: text(&image["data"]),
                mime: text(&image["mimeType"]),
            })
            .collect(),
        hidden: false,
    }
}
