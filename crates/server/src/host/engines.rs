//! A session goes on in what runs its model: Claude's and Antigravity's in
//! their own programs, any other in Gentle Shell ([`Agent::of_provider`]). A
//! `set_model` for another one than it has is the server's to do: once the
//! session is at rest, it ends the one it has and starts the other on the same
//! conversation. The clients stay attached, as when it sleeps and wakes.
//!
//! One thread for each session does it ([`Server::change_engine`]). What runs
//! a session only changes under its wake lock.

use super::*;

/// How long the new one may take to answer, when it asks the user nothing. It
/// may have to install its harness first.
const START: Duration = Duration::from_secs(120);

/// How often what a change waits for is looked at.
const LOOK: Duration = Duration::from_millis(200);

const REPLACED: &str = "Another model was chosen instead";

/// A session's change of what runs it, while there is one.
#[derive(Default)]
pub(super) struct Change {
    /// What was chosen last, which waits.
    next: Option<Choice>,
    /// What it was started with, until it takes the model.
    trying: Option<Choice>,
    /// What ran it before that.
    from: Option<Agent>,
    /// The one started ended already.
    pub(super) died: bool,
    /// What clients asked while it hasn't taken the model: written to it then,
    /// so nothing it accepted is lost when it is stopped instead.
    held: Vec<Asked>,
}

impl Change {
    /// The model it goes on with, for the list.
    pub(super) fn listed(&self) -> Option<String> {
        let choice = self.next.as_ref().or(self.trying.as_ref())?;
        Some(format!("{}/{}", choice.model.0, choice.model.1))
    }

    /// While the new one hasn't taken the model, the one from before.
    pub(super) fn from(&self) -> Option<Option<Agent>> {
        self.trying.as_ref().map(|_| self.from)
    }

    pub(super) fn is_trying(&self) -> bool {
        self.trying.is_some()
    }

    pub(super) fn hold(&mut self, asked: Asked) {
        self.held.push(asked);
    }

    /// The session was started again as it is.
    pub(super) fn cut(&mut self) {
        self.trying = None;
    }
}

/// A client's `set_model`.
#[derive(Clone)]
struct Choice {
    /// Provider and id.
    model: (String, String),
    client: u64,
    attachment: u64,
    /// The client's id of the request.
    request: String,
}

impl Choice {
    fn refusal(why: &str) -> Value {
        refusal("set_model", why)
    }
}

fn refusal(command: &str, why: &str) -> Value {
    json!({"type": "response", "command": command, "success": false, "error": why})
}

/// What a session runs on.
struct Engine {
    agent: Option<Agent>,
    /// `None` when it isn't known: its own of the conversation.
    model: Option<(String, String)>,
    /// The permission mode.
    mode: String,
}

/// One started, which hasn't taken the model.
struct Trial {
    generation: u64,
    process: Arc<PiProcess>,
}

enum Rest {
    Ready,
    Working,
    /// There is nothing to change.
    Over,
}

enum Outcome {
    Took,
    /// Another model was chosen meanwhile.
    Left(Choice),
    Failed(String),
    /// The session was closed, or started again.
    Gone,
}

impl State {
    /// Answer `choice`, made in session `id`, if its client is still on it.
    fn answer_choice(&mut self, id: &str, choice: &Choice, record: Value) {
        self.answer_request(
            id,
            choice.client,
            choice.attachment,
            &choice.request,
            record,
        );
    }

    fn answer_request(&mut self, id: &str, client: u64, on: u64, request: &str, record: Value) {
        if let Some(client) = self.client(client)
            && client.attached.iter().any(|a| a.number == on)
        {
            let response = wire::response(id, request, record);
            let _ = client.connection.send(&response);
        }
    }

    /// Refuse with `why` what clients asked of session `id` meanwhile.
    fn refuse_held(&mut self, id: &str, why: &str) {
        let change = self.session(id).and_then(|found| found.change.as_mut());
        let held = change.map(|change| std::mem::take(&mut change.held));
        for asked in held.unwrap_or_default() {
            let command = asked.command["type"].as_str().unwrap_or_default();
            let record = refusal(command, why);
            self.answer_request(id, asked.client, asked.attachment, &asked.id, record);
        }
    }

    /// The same once the client has the snapshot of `process`, just started
    /// there: it shows what the snapshot says, and then the answer.
    fn answer_after(&mut self, id: &str, process: &PiProcess, choice: &Choice, record: Value) {
        let attached = self.attachment(choice.client, id);
        let attached = attached.filter(|attached| attached.number == choice.attachment);
        let Some(pending) = attached.map(|attached| attached.pending.clone()) else {
            return;
        };
        if let Ok(ours) = process.relay(json!({"type": "get_state"})) {
            let request = PendingRequest {
                id: choice.request.clone(),
                history: None,
                answer: Some(record),
            };
            pending.lock().unwrap().insert(ours, request);
        }
    }
}

impl Server {
    /// Client `number`'s `set_model` in `session`: its agent's to do, unless
    /// another one runs that model.
    pub(super) fn set_model(
        self: &Arc<Self>,
        number: u64,
        session: &str,
        request: String,
        command: Value,
    ) -> Result<Option<Value>, String> {
        let text = |key: &str| command[key].as_str().unwrap_or_default().to_string();
        let model = (text("provider"), text("modelId"));
        let agent = Agent::of_provider(&model.0);
        let gate = self.wake_gate(session)?;
        let writing = gate.lock().unwrap();
        let first = {
            let mut state = self.state.lock().unwrap();
            let attached = state.attachment(number, session).ok_or(NOT_ATTACHED)?;
            let attachment = attached.number;
            let found = state.session(session).ok_or(NO_SESSION)?;
            let same = found.agent == agent;
            if !same && found.bot_id.is_some() {
                return Err(BOT_AGENT.into());
            }
            let first = found.change.is_none();
            let change = found.change.get_or_insert_default();
            let replaced = change.next.take();
            if !same {
                change.next = Some(Choice {
                    model,
                    client: number,
                    attachment,
                    request: request.clone(),
                });
            } else if first {
                found.change = None;
            }
            if let Some(replaced) = replaced {
                state.answer_choice(session, &replaced, Choice::refusal(REPLACED));
            }
            state.touched(session);
            if same {
                drop(state);
                return self.request_locked(number, session, request, false, |_| Ok(command));
            }
            first
        };
        drop(writing);
        if !first {
            return Ok(None);
        }
        let (server, id) = (self.clone(), session.to_string());
        let (ready, held) = mpsc::channel();
        let started = std::thread::Builder::new()
            .name("engine".into())
            .spawn(move || server.change_engine(&id, ready));
        if let Err(error) = started {
            if let Some(found) = self.state.lock().unwrap().session(session) {
                found.change = None;
            }
            self.state.lock().unwrap().touched(session);
            return Err(format!("could not change its model: {error}"));
        }
        // Until it has the wake lock: what this client writes next is for the
        // new model when the session is at rest.
        let _ = held.recv();
        Ok(None)
    }

    /// Do what is chosen in session `id`, until nothing more is. `ready` is
    /// let go of with the session's wake lock held.
    fn change_engine(self: &Arc<Self>, id: &str, ready: mpsc::Sender<()>) {
        let mut ready = Some(ready);
        while let Ok(gate) = self.wake_gate(id) {
            let held = gate.lock().unwrap();
            ready.take();
            match self.at_rest(id) {
                Rest::Ready => {}
                Rest::Working => {
                    drop(held);
                    std::thread::sleep(LOOK);
                    continue;
                }
                Rest::Over => return,
            }
            let back = match self.engine_of(id) {
                Ok(back) => back,
                Err(why) => {
                    self.give_up(id, &why);
                    continue;
                }
            };
            let Some((mut choice, old)) = self.end_for_choice(id) else {
                continue;
            };
            stop_and_wait(old);
            let mut held = Some(held);
            loop {
                eprintln!("session {id}: goes on with {}", choice.model.0);
                let engine = Engine {
                    agent: Agent::of_provider(&choice.model.0),
                    model: Some(choice.model.clone()),
                    mode: back.mode.clone(),
                };
                let started = self.start_engine(id, &engine, Some(&choice));
                let (outcome, generation) = match started {
                    Ok(trial) => {
                        let model = json!({"type": "set_model", "provider": choice.model.0,
                            "modelId": choice.model.1});
                        let answer = trial.process.ask(model);
                        // Its question reaches the clients, and their answer it.
                        held.take();
                        let outcome = match answer {
                            Ok(answer) => self.outcome(id, &trial, &choice, &answer),
                            // It ended already.
                            Err(_) => Outcome::Failed(self.why_not(id, &trial, &choice, None)),
                        };
                        (outcome, Some(trial.generation))
                    }
                    Err(why) => (Outcome::Failed(why), None),
                };
                if matches!(outcome, Outcome::Took | Outcome::Gone) {
                    break;
                }
                if held.is_none() {
                    held = Some(gate.lock().unwrap());
                }
                let (why, next) = match outcome {
                    Outcome::Failed(why) => (why, None),
                    Outcome::Left(next) => (REPLACED.into(), Some(next)),
                    Outcome::Took | Outcome::Gone => break,
                };
                if !self.end_trial(id, generation) {
                    break;
                }
                match next {
                    Some(next) => {
                        let mut state = self.state.lock().unwrap();
                        state.answer_choice(id, &choice, Choice::refusal(REPLACED));
                        choice = next;
                    }
                    None => {
                        eprintln!("session {id}: it did not start, so it goes back: {why}");
                        self.go_back(id, &back, &choice, &why);
                        break;
                    }
                }
            }
        }
    }

    /// Whether session `id` can change now: the rule that lets it sleep. The
    /// caller holds its wake lock, so what only has to be quiet for a moment
    /// is waited for here.
    fn at_rest(&self, id: &str) -> Rest {
        let until = Instant::now() + QUIET * 2;
        loop {
            {
                let launching = self.assignment_writes.lock().unwrap();
                let mut state = self.state.lock().unwrap();
                let Some(session) = state.session(id) else {
                    return Rest::Over;
                };
                let chosen = session.change.as_ref().and_then(|c| c.next.as_ref());
                if chosen.is_none() {
                    state.refuse_held(id, "the session was started again");
                    if let Some(session) = state.session(id) {
                        session.change = None;
                    }
                    state.touched(id);
                    return Rest::Over;
                }
                if let Some(why) = session.ended.clone() {
                    drop((state, launching));
                    self.give_up(id, &format!("that session's agent stopped: {why}"));
                    return Rest::Working;
                }
                let working = session.hibernate_refusal().is_some();
                if state.may_hibernate(&launching, id, false).is_ok() {
                    return Rest::Ready;
                }
                if working || Instant::now() > until {
                    return Rest::Working;
                }
            }
            std::thread::sleep(WAIT_STEP);
        }
    }

    /// Refuse what is chosen in session `id`, which stays as it is.
    fn give_up(&self, id: &str, why: &str) {
        let mut state = self.state.lock().unwrap();
        let change = state.session(id).and_then(|found| found.change.as_mut());
        if let Some(choice) = change.and_then(|change| change.next.take()) {
            state.answer_choice(id, &choice, Choice::refusal(why));
        }
    }

    /// What session `id` runs on. One asleep isn't woken to ask it, and one
    /// that doesn't say its permission mode goes on in the one that asks.
    fn engine_of(&self, id: &str) -> Result<Engine, String> {
        let (agent, process) = {
            let mut state = self.state.lock().unwrap();
            let session = state.session(id).ok_or(NO_SESSION)?;
            (session.agent, session.process.clone())
        };
        let mut engine = Engine {
            agent,
            model: None,
            mode: "normal".into(),
        };
        let Some(process) = process else {
            return Ok(engine);
        };
        let AgentState {
            file, name, data, ..
        } = self
            .read_agent_state(id)
            .ok_or("could not read the session's conversation; its model was not changed")?;
        let model = |key: &str| data["model"][key].as_str().map(String::from);
        engine.model = model("provider").zip(model("id"));
        let mode = crate::intercom::ask_desktop(
            &process,
            self.next(),
            "get_permission_mode",
            json!({}),
            FILE_DEADLINE,
        );
        if let Some(mode) = mode.ok().as_ref().and_then(|data| data["mode"].as_str()) {
            engine.mode = mode.into();
        }
        let mut state = self.state.lock().unwrap();
        let session = state.session(id).ok_or(NO_SESSION)?;
        if let Some(name) = name {
            session.rename(&name);
        }
        if file.is_some() {
            session.session_file = file;
        }
        Ok(engine)
    }

    /// Take from session `id` the agent it has, to stop it, and what was
    /// chosen; nothing when it works again.
    fn end_for_choice(&self, id: &str) -> Option<(Choice, Option<Arc<PiProcess>>)> {
        let launching = self.assignment_writes.lock().unwrap();
        let mut state = self.state.lock().unwrap();
        state.may_hibernate(&launching, id, false).ok()?;
        let session = state.session(id)?;
        let agent = session.agent;
        let change = session.change.as_mut()?;
        let choice = change.next.take()?;
        change.trying = Some(choice.clone());
        change.from = agent;
        Some((choice, state.take_agent(id)))
    }

    /// Start `engine` on session `id`'s conversation, `trying` a choice or
    /// going back. Without a file of it, nothing was said yet, and the name
    /// has to be told too.
    fn start_engine(
        self: &Arc<Self>,
        id: &str,
        engine: &Engine,
        trying: Option<&Choice>,
    ) -> Result<Trial, String> {
        let (cwd, launch, file, name) = {
            let mut state = self.state.lock().unwrap();
            let session = state.session(id).ok_or(NO_SESSION)?;
            if let Some(change) = &mut session.change {
                change.trying = trying.cloned();
                change.died = false;
            }
            let name = session.named.then(|| session.title.clone());
            let file = session.session_file.clone();
            (session.cwd.clone(), session.launch.clone(), file, name)
        };
        let resume = file.filter(|file| Path::new(file).is_file());
        let mut first = Vec::new();
        if let Some(name) = name.filter(|_| resume.is_none()) {
            first.push(json!({"type": "set_session_name", "name": name}));
        }
        let mode = json!({"mode": engine.mode});
        let mode = crate::intercom::desktop(self.next(), "set_permission_mode", mode)?;
        first.push(mode);
        let (process, incoming) = self.spawn_agent(
            &cwd,
            launch.as_ref(),
            engine.agent,
            resume.as_deref(),
            engine.model.as_ref(),
        )?;
        let generation = self.go_on_with(id, &process, incoming, resume, engine.agent, first)?;
        Ok(Trial {
            generation,
            process,
        })
    }

    /// How `trial` took `choice`, whose `answer` this waits for: as long as it
    /// needs while it asks the user something.
    fn outcome(
        &self,
        id: &str,
        trial: &Trial,
        choice: &Choice,
        answer: &mpsc::Receiver<anyhow::Result<pi_rpc::Response>>,
    ) -> Outcome {
        let mut since = Instant::now();
        loop {
            let answered = answer.recv_timeout(LOOK);
            let mut state = self.state.lock().unwrap();
            let Some(session) = state.live(id, trial.generation) else {
                return Outcome::Gone;
            };
            if session.closing {
                return Outcome::Gone;
            }
            let asks = !session.questions.is_empty();
            let Some(change) = &mut session.change else {
                return Outcome::Gone;
            };
            match answered {
                Ok(Ok(response)) if !change.died => {
                    change.trying = None;
                    let record = json!({"type": "response", "command": "set_model",
                        "success": true, "data": response.data});
                    let held = std::mem::take(&mut change.held);
                    let more = change.next.is_some();
                    session.told.note(&record);
                    if !more {
                        session.change = None;
                    }
                    state.persist(&self.saved_path());
                    state.refresh(id);
                    state.announce();
                    state.answer_after(id, &trial.process, choice, record);
                    for asked in held {
                        let (client, on) = (asked.client, asked.attachment);
                        let request = asked.id.clone();
                        let command = asked.command["type"].as_str().unwrap_or_default();
                        let command = command.to_string();
                        if let Err(why) = self.write_asked(&mut state, id, asked) {
                            let record = refusal(&command, &why);
                            state.answer_request(id, client, on, &request, record);
                        }
                    }
                    return Outcome::Took;
                }
                Ok(answered) => {
                    drop(state);
                    return Outcome::Failed(self.why_not(id, trial, choice, answered.err()));
                }
                Err(_) => {}
            }
            if let Some(next) = change.next.take() {
                return Outcome::Left(next);
            }
            if asks {
                since = Instant::now();
            } else if since.elapsed() > START {
                return Outcome::Failed("it did not answer in time".into());
            }
        }
    }

    /// Why `trial` failed: what it answered, or what it said as it ended, to a
    /// client that may read it ([`stop_details`]).
    fn why_not(
        &self,
        id: &str,
        trial: &Trial,
        choice: &Choice,
        error: Option<anyhow::Error>,
    ) -> String {
        if let Some(error) = error.filter(|_| !trial.process.ended()) {
            return format!("{error:#}");
        }
        // The follower may still be reading its last words.
        let until = Instant::now() + Duration::from_secs(2);
        loop {
            let mut state = self.state.lock().unwrap();
            let via = state.client(choice.client).map(|client| client.via);
            let Some(session) = state.live(id, trial.generation) else {
                return String::new();
            };
            if session.change.as_ref().is_some_and(|change| change.died) || Instant::now() > until {
                let (code, lines) = stop_details(via, &session.stderr_tail, session.exit_code);
                let ended = || ended_by(Some(code), false);
                return last_words(&lines)
                    .or_else(ended)
                    .unwrap_or_else(|| "the agent exited".into());
            }
            drop(state);
            std::thread::sleep(WAIT_STEP);
        }
    }

    /// Stop the one started as `generation`, if it was. False when the session
    /// is no longer the same.
    fn end_trial(&self, id: &str, generation: Option<u64>) -> bool {
        let Some(generation) = generation else {
            return self.state.lock().unwrap().session(id).is_some();
        };
        let old = {
            let mut state = self.state.lock().unwrap();
            let Some(session) = state.live(id, generation).filter(|s| !s.closing) else {
                return false;
            };
            session.questions.clear();
            session.running = false;
            session.background.clear();
            session.cancels.clear();
            state.take_agent(id)
        };
        stop_and_wait(old);
        true
    }

    /// Start session `id` again on what it had, `back`, and refuse `choice`
    /// with `why`. When that one doesn't start either, the session says so.
    fn go_back(self: &Arc<Self>, id: &str, back: &Engine, choice: &Choice, why: &str) {
        let started = self.start_engine(id, back, None);
        let mut state = self.state.lock().unwrap();
        state.refuse_held(id, why);
        match started {
            Ok(trial) => state.answer_after(id, &trial.process, choice, Choice::refusal(why)),
            Err(error) => {
                state.answer_choice(id, choice, Choice::refusal(why));
                let Some(session) = state.session(id).filter(|s| !s.closing) else {
                    return;
                };
                let error = format!("could not start the agent again: {error}");
                session.agent = back.agent;
                session.ended = Some(error.clone());
                let mut told = wire::detached(id, "the session's agent stopped");
                told["error"] = json!(error);
                for client in &mut state.clients {
                    let before = client.attached.len();
                    client.attached.retain(|attached| attached.session != id);
                    if client.attached.len() < before {
                        let _ = client.connection.send(&told);
                    }
                }
            }
        }
        state.refresh(id);
        state.persist(&self.saved_path());
        state.announce();
    }
}

/// Why an agent ended, from its last `lines`: ours says it after its own name.
fn last_words(lines: &[String]) -> Option<String> {
    const OURS: &str = "agent-rpc: ";
    if let Some(at) = lines.iter().rposition(|line| line.starts_with(OURS)) {
        return Some(lines[at..].join("\n")[OURS.len()..].to_string());
    }
    let mut lines = lines.iter().rev().map(|line| line.trim());
    lines.find(|line| !line.is_empty()).map(String::from)
}

/// Stop the agent a session had, and wait: the next one writes the same
/// conversation.
pub(super) fn stop_and_wait(process: Option<Arc<PiProcess>>) {
    let Some(process) = process else { return };
    process.shutdown(STOP_GRACE);
    for _ in 0..(STOP_GRACE.as_millis() / 50 + 20) {
        if process.ended() {
            break;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}
