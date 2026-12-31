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

pub(super) fn start_limit() -> Duration {
    #[cfg(debug_assertions)]
    if let Some(seconds) = std::env::var("GENTLE_SHELL_SERVER_TEST_START_SECS")
        .ok()
        .and_then(|seconds| seconds.parse().ok())
    {
        return Duration::from_secs(seconds);
    }
    START
}

/// How long what a client asked may stay unanswered and still be taken for
/// done in a moment.
const MOMENT: Duration = Duration::from_secs(1);

/// How often what a change waits for is looked at.
const LOOK: Duration = Duration::from_millis(200);

const REPLACED: &str = "Another model was chosen instead";
/// The permission mode that asks.
const ASKS: &str = "normal";
pub(super) const AGAIN: &str = "the session was started again";
const NO_MODEL: &str = "set_model needs a provider and a modelId";

/// A session's change of what runs it, while a thread does it.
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
    /// What is started now takes the place of another one.
    starts: bool,
    /// What clients ask waits in `held`: the one there was is about to stop,
    /// or the new one hasn't taken the model.
    holding: bool,
    held: Vec<Asked>,
}

impl Change {
    pub(super) fn new(holding: bool) -> Self {
        Self {
            holding,
            ..Self::default()
        }
    }

    /// `model` is chosen, at `order`, though no client asked for it: the choice
    /// whose place it takes.
    pub(super) fn choose(&mut self, model: (String, String), order: u64) -> Option<Choice> {
        self.next.replace(Choice {
            model,
            order,
            by: None,
        })
    }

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

    pub(super) fn starts(&self) -> bool {
        self.starts
    }

    pub(super) fn holds(&self) -> bool {
        self.holding
    }

    pub(super) fn hold(&mut self, asked: Asked) {
        self.held.push(asked);
    }
}

/// The model a session goes on with.
#[derive(Clone)]
pub(super) struct Choice {
    /// Provider and id.
    model: (String, String),
    /// [`Asked::order`].
    order: u64,
    /// Whose `set_model` it is; nobody's when the session's profile says it.
    by: Option<Asker>,
}

#[derive(Clone)]
struct Asker {
    client: u64,
    attachment: u64,
    /// The client's id of the request.
    request: String,
}

/// Why something wasn't done.
pub(super) struct Why {
    pub(super) said: String,
    /// The same as the agent's stderr says it, for who may read that.
    pub(super) stderr: Option<String>,
}

impl From<String> for Why {
    fn from(said: String) -> Self {
        Self { said, stderr: None }
    }
}

impl From<&str> for Why {
    fn from(said: &str) -> Self {
        said.to_string().into()
    }
}

impl Why {
    /// It, for a client that came in through `via`.
    pub(super) fn to(&self, via: Option<Via>) -> &str {
        let stderr = self.stderr.as_ref();
        let stderr = stderr.filter(|_| via.is_some_and(Via::runs_programs));
        stderr.unwrap_or(&self.said)
    }
}

fn refusal(command: &str, why: &str) -> Value {
    json!({"type": "response", "command": command, "success": false, "error": why})
}

/// The answer to a `set_model` that another one took the place of.
pub(super) fn replaced() -> Value {
    refusal("set_model", REPLACED)
}

/// What a session runs on.
struct Engine {
    agent: Option<Agent>,
    /// `None` when it isn't known: its own of the conversation.
    model: Option<(String, String)>,
}

/// One started, which hasn't taken the model.
pub(super) struct Trial {
    pub(super) generation: u64,
    process: Arc<PiProcess>,
    /// The permission mode it was told, with the tag of that request, and all
    /// it says since.
    pub(super) told: Option<(String, u64)>,
    said: async_channel::Receiver<Value>,
}

impl Trial {
    /// `process`, about to be started as `generation` and told that mode.
    pub(super) fn new(
        generation: u64,
        process: &Arc<PiProcess>,
        told: Option<(String, u64)>,
    ) -> Self {
        let (sink, said) = async_channel::unbounded();
        process.tap(sink);
        Self {
            generation,
            process: process.clone(),
            told,
            said,
        }
    }

    /// Whether it took the permission mode, once it said so.
    pub(super) fn took_mode(&self) -> Option<Result<(), String>> {
        let Some((mode, tag)) = &self.told else {
            return Some(Ok(()));
        };
        while let Ok(record) = self.said.try_recv() {
            let Some(answer) = crate::intercom::desktop_answer(record, *tag) else {
                continue;
            };
            if answer["ok"] == true && answer["data"]["mode"] == **mode {
                return Some(Ok(()));
            }
            let error = &answer["error"];
            let why = error["message"].as_str().or(error["code"].as_str());
            let why = why.unwrap_or("it did not say why");
            return Some(Err(format!("it refused the permission mode {mode}: {why}")));
        }
        None
    }
}

enum Rest {
    Ready,
    Working,
    /// Nothing is chosen any more.
    Dropped,
    /// There is nothing to change.
    Over,
}

/// Whether a session can be stopped.
enum Settled {
    Yes,
    /// In a moment, if nothing else happens.
    Soon,
    No,
}

enum Outcome {
    /// It took the model; whether another one was chosen meanwhile.
    Took(bool),
    /// Another model was chosen meanwhile.
    Left(Choice),
    Failed(Why),
    /// The session was closed, or started again.
    Gone,
}

/// Where the refusal of a choice waits while the one from before starts: no
/// agent gives such an id.
const REFUSAL: &str = "refusal";

impl State {
    /// Whether session `id` can be stopped now: the rule that lets it sleep.
    fn settled(&mut self, launching: &HashMap<String, String>, id: &str) -> Settled {
        if self.may_hibernate(launching, id, false).is_ok() {
            return Settled::Yes;
        }
        let owed = self.clients.iter().flat_map(|client| &client.attached);
        let owed = owed.filter(|attached| attached.session == id);
        let owed = owed.filter_map(|attached| {
            let pending = attached.pending.lock().unwrap();
            pending.values().map(|request| request.since).min()
        });
        let owed = owed.min();
        let Some(session) = self.session(id) else {
            return Settled::No;
        };
        if session.waking.is_some() {
            return Settled::Soon;
        }
        let sent = session.work.pending.values().copied().min();
        let old = |since: Option<Instant>| since.is_some_and(|since| since.elapsed() > MOMENT);
        if launching.values().any(|session| session == id)
            || session.hibernate_refusal().is_some()
            || old(owed)
            || old(sent)
        {
            return Settled::No;
        }
        Settled::Soon
    }

    /// The agent of session `id` does what it was asked in `sent`, and only has
    /// to say that it ended.
    pub(super) fn is_answered(&mut self, id: &str, sent: &str) {
        let now = Instant::now();
        let attached = self.clients.iter().flat_map(|client| &client.attached);
        for attached in attached.filter(|attached| attached.session == id) {
            if let Some(request) = attached.pending.lock().unwrap().get_mut(sent) {
                request.since = now;
            }
        }
        let session = self.session(id);
        if let Some(since) = session.and_then(|found| found.work.pending.get_mut(sent)) {
            *since = now;
        }
    }

    /// Whether session `id` can be stopped now or in a moment.
    pub(super) fn rests_soon(&mut self, launching: &HashMap<String, String>, id: &str) -> bool {
        !matches!(self.settled(launching, id), Settled::No)
    }

    /// Answer `choice`, made in session `id`, if its client is still on it.
    pub(super) fn answer_choice(&mut self, id: &str, choice: &Choice, record: Value) {
        if let Some(by) = &choice.by {
            self.answer_request(id, by.client, by.attachment, &by.request, record);
        }
    }

    fn answer_request(&mut self, id: &str, client: u64, on: u64, request: &str, record: Value) {
        if let Some(client) = self.client(client)
            && client.attached.iter().any(|a| a.number == on)
        {
            let response = wire::response(id, request, record);
            let _ = client.connection.send(&response);
        }
    }

    /// The refusal of a `set_model` of client `number` with `why`.
    fn refusal_for(&mut self, number: u64, why: &Why) -> Value {
        let via = self.client(number).map(|client| client.via);
        refusal("set_model", why.to(via))
    }

    /// Refuse with `why` the requests `held` in session `id`.
    fn refuse(&mut self, id: &str, held: Vec<Asked>, why: &Why) {
        for asked in held {
            let via = self.client(asked.client).map(|client| client.via);
            let command = asked.command["type"].as_str().unwrap_or_default();
            let record = refusal(command, why.to(via));
            self.answer_request(id, asked.client, asked.attachment, &asked.id, record);
        }
    }

    /// What clients asked of session `id` meanwhile. What they ask from now on
    /// goes to its agent.
    fn let_go(&mut self, id: &str) -> Vec<Asked> {
        let change = self.session(id).and_then(|found| found.change.as_mut());
        let held = change.map(|change| {
            change.holding = false;
            std::mem::take(&mut change.held)
        });
        held.unwrap_or_default()
    }

    /// Session `id` took another profile, asked for after all that is chosen
    /// in it, with a model of what runs it or none: the change that waits for
    /// the profile before isn't wanted any more, nor, when it `has_model`, the
    /// one the user chose.
    pub(super) fn drop_choice(&mut self, id: &str, has_model: bool) {
        let change = self.session(id).and_then(|found| found.change.as_mut());
        let dropped = |choice: &mut Choice| has_model || choice.by.is_none();
        if let Some(choice) = change.and_then(|change| change.next.take_if(dropped)) {
            self.answer_choice(id, &choice, replaced());
            self.touched(id);
        }
    }

    /// Session `id` starts again as it is: what was chosen in it, and what
    /// waited for that, is refused.
    pub(super) fn cancel_change(&mut self, id: &str) {
        let held = self.let_go(id);
        self.refuse(id, held, &AGAIN.into());
        let change = self.session(id).and_then(|found| found.change.as_mut());
        let choices = change.map(|change| [change.next.take(), change.trying.take()]);
        if let Some(session) = self.session(id) {
            session.chosen.clear();
        }
        for choice in choices.into_iter().flatten().flatten() {
            self.answer_choice(id, &choice, refusal("set_model", AGAIN));
        }
    }

    /// Answer `choice` with `record` once its client has the snapshot of
    /// `process`, just started there: it shows what the snapshot says, and
    /// then the answer.
    fn answer_after(&mut self, id: &str, process: &PiProcess, choice: &Choice, record: Value) {
        let Some(by) = &choice.by else { return };
        let attached = self.attachment(by.client, id);
        let attached = attached.filter(|attached| attached.number == by.attachment);
        let Some(pending) = attached.map(|attached| attached.pending.clone()) else {
            return;
        };
        match process.relay(json!({"type": "get_state"})) {
            Ok(ours) => {
                let request = PendingRequest::answered(&by.request, record);
                pending.lock().unwrap().insert(ours, request);
            }
            // It ended already: there is no snapshot.
            Err(_) => self.answer_choice(id, choice, record),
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
        let text = |key: &str| {
            let text = command[key].as_str().filter(|text| !text.is_empty());
            text.map(String::from)
        };
        let Some(model) = text("provider").zip(text("modelId")) else {
            let refusal = refusal("set_model", NO_MODEL);
            return Ok(Some(wire::response(session, &request, refusal)));
        };
        let agent = Agent::of_provider(&model.0);
        let launching = self.assignment_writes.lock().unwrap();
        let mut state = self.state.lock().unwrap();
        let attached = state.attachment(number, session).ok_or(NOT_ATTACHED)?;
        let attachment = attached.number;
        let rests_soon = state.rests_soon(&launching, session);
        drop(launching);
        let found = state.session(session).ok_or(NO_SESSION)?;
        let trying = found.change.as_ref().is_some_and(Change::is_trying);
        // One that is only being tried has no model yet to change.
        let same = found.agent == agent && !trying;
        if !same && found.bot_id.is_some() {
            return Err(BOT_AGENT.into());
        }
        if !same && found.closing {
            return Err("that session is closing".into());
        }
        let is_new = found.change.is_none();
        let order = self.next();
        found.chooses(Chosen {
            order,
            model: model.clone(),
            by_profile: false,
        });
        if is_new && same {
            drop(state);
            return self.request(number, session, request, order, false, |_| Ok(command));
        }
        // What is sent from now on is for the new one, unless it has to wait.
        let change = found.change.get_or_insert_with(|| Change::new(rests_soon));
        let before = change.next.take();
        let holding = change.holding;
        let mut models = Vec::new();
        if !same {
            // Those of the one it has had now.
            let is_model = |asked: &mut Asked| asked.command["type"] == "set_model";
            models.extend(change.held.extract_if(.., is_model));
            change.next = Some(Choice {
                model,
                order,
                by: Some(Asker {
                    client: number,
                    attachment,
                    request: request.clone(),
                }),
            });
        } else if holding {
            change.held.push(Asked {
                client: number,
                attachment,
                id: request.clone(),
                order,
                pure_read: false,
                command: command.clone(),
            });
        }
        if let Some(before) = before {
            state.answer_choice(session, &before, replaced());
        }
        state.refuse(session, models, &REPLACED.into());
        state.touched(session);
        drop(state);
        if same && !holding {
            return self.request(number, session, request, order, false, |_| Ok(command));
        }
        if is_new {
            self.start_change(session, None)?;
        }
        Ok(None)
    }

    /// Do what is chosen in `session`, on a thread. `begun` is let go of once
    /// that has its wake lock.
    pub(super) fn start_change(
        self: &Arc<Self>,
        session: &str,
        begun: Option<mpsc::Sender<()>>,
    ) -> Result<(), String> {
        let (server, id) = (self.clone(), session.to_string());
        let started = std::thread::Builder::new()
            .name("engine".into())
            .spawn(move || server.change_engine(&id, begun));
        if let Err(error) = started {
            let why = format!("could not change its model: {error}");
            let mut state = self.state.lock().unwrap();
            let held = state.let_go(session);
            state.refuse(session, held, &why.clone().into());
            if let Some(found) = state.session(session) {
                found.change = None;
            }
            state.touched(session);
            return Err(why);
        }
        Ok(())
    }

    /// Do what is chosen in session `id`, until nothing more is.
    fn change_engine(self: &Arc<Self>, id: &str, mut begun: Option<mpsc::Sender<()>>) {
        while let Ok(gate) = self.wake_gate(id) {
            let held = gate.lock().unwrap();
            // Only a new session has one: no agent ran it yet.
            let begins = begun.take().is_some();
            match self.at_rest(id) {
                Rest::Ready => {}
                Rest::Working => {
                    drop(held);
                    std::thread::sleep(LOOK);
                    continue;
                }
                Rest::Dropped if self.is_over(id) => return,
                Rest::Dropped => continue,
                Rest::Over => return,
            }
            let back = match self.engine_of(id) {
                Ok(Some(back)) => back,
                Ok(None) => {
                    self.write_held(&mut self.state.lock().unwrap(), id);
                    drop(held);
                    std::thread::sleep(LOOK);
                    continue;
                }
                Err(why) => {
                    self.give_up(id, why);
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
                };
                let started = self.start_engine(id, &engine, Some(&choice), begins);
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
                            Err(_) => Outcome::Failed(self.why_not(id, &trial, None)),
                        };
                        (outcome, Some(trial.generation))
                    }
                    Err(why) => (Outcome::Failed(why.into()), None),
                };
                let (why, next) = match outcome {
                    Outcome::Took(true) | Outcome::Gone => break,
                    Outcome::Took(false) => return,
                    Outcome::Failed(why) => (why, None),
                    Outcome::Left(next) => (REPLACED.into(), Some(next)),
                };
                if held.is_none() {
                    held = Some(gate.lock().unwrap());
                }
                if !self.end_trial(id, generation) {
                    break;
                }
                match next {
                    Some(next) => {
                        let mut state = self.state.lock().unwrap();
                        state.answer_choice(id, &choice, replaced());
                        choice = next;
                    }
                    None => {
                        let shown = why.to(Some(Via::Local));
                        eprintln!("session {id}: it did not start, so it goes back: {shown}");
                        self.go_back(id, &back, &choice, &why);
                        break;
                    }
                }
            }
        }
    }

    /// Whether session `id` can change now. The caller holds its wake lock,
    /// so what only has to be quiet for a moment is waited for here. What
    /// clients ask meanwhile is held, or written to the agent it has when
    /// that takes longer.
    fn at_rest(&self, id: &str) -> Rest {
        let until = Instant::now() + QUIET * 2;
        loop {
            {
                let launching = self.assignment_writes.lock().unwrap();
                let mut state = self.state.lock().unwrap();
                let settled = state.settled(&launching, id);
                drop(launching);
                if state.ending {
                    return Rest::Over;
                }
                let Some(session) = state.session(id) else {
                    return Rest::Over;
                };
                let ended = session.ended.clone();
                let Some(change) = &mut session.change else {
                    return Rest::Over;
                };
                if change.next.is_none() {
                    return Rest::Dropped;
                }
                if let Some(why) = ended {
                    drop(state);
                    self.give_up(id, format!("that session's agent stopped: {why}"));
                    return Rest::Dropped;
                }
                match settled {
                    Settled::Yes => {
                        change.holding = true;
                        return Rest::Ready;
                    }
                    Settled::Soon if Instant::now() < until => change.holding = true,
                    Settled::Soon | Settled::No => {
                        self.write_held(&mut state, id);
                        return Rest::Working;
                    }
                }
            }
            std::thread::sleep(WAIT_STEP);
        }
    }

    /// Write what was held in session `id` to the agent it has.
    fn write_held(&self, state: &mut State, id: &str) {
        for asked in state.let_go(id) {
            let (client, on) = (asked.client, asked.attachment);
            let request = asked.id.clone();
            let command = asked.command["type"].as_str().unwrap_or_default();
            let command = command.to_string();
            if let Err(why) = self.write_asked(state, id, asked, true) {
                let record = refusal(&command, &why);
                state.answer_request(id, client, on, &request, record);
            }
        }
    }

    /// Nothing is chosen in session `id` any more: it goes on as it is, and
    /// wakes for what was held. False when something was chosen meanwhile. The
    /// caller holds its wake lock.
    fn is_over(self: &Arc<Self>, id: &str) -> bool {
        let waker = {
            let mut state = self.state.lock().unwrap();
            let session = state.session(id).filter(|session| session.asleep_now());
            let change = session.and_then(|session| session.change.as_ref());
            change.and_then(|change| Some(change.held.first()?.client))
        };
        if let Some(client) = waker
            && let Err(refusal) = self.wake_locked(client, id, None)
        {
            let mut state = self.state.lock().unwrap();
            let held = state.let_go(id);
            state.refuse(id, held, &refusal.reason.into());
        }
        let mut state = self.state.lock().unwrap();
        self.write_held(&mut state, id);
        let Some(session) = state.session(id) else {
            return true;
        };
        if session.change.as_ref().is_some_and(|c| c.next.is_some()) {
            return false;
        }
        session.change = None;
        state.touched(id);
        true
    }

    /// Refuse what is chosen in session `id`, which stays as it is.
    fn give_up(&self, id: &str, why: String) {
        let mut state = self.state.lock().unwrap();
        let change = state.session(id).and_then(|found| found.change.as_mut());
        if let Some(choice) = change.and_then(|change| change.next.take()) {
            state.answer_choice(id, &choice, refusal("set_model", &why));
            if let Some(session) = state.session(id) {
                session.settle_choice(choice.order, false);
            }
        }
    }

    /// What session `id` runs on; nothing when its agent says it is busy. One
    /// asleep isn't woken to ask it.
    fn engine_of(&self, id: &str) -> Result<Option<Engine>, String> {
        let (agent, process) = {
            let mut state = self.state.lock().unwrap();
            let session = state.session(id).ok_or(NO_SESSION)?;
            (session.agent, session.process.clone())
        };
        let mut engine = Engine { agent, model: None };
        let Some(process) = process else {
            return Ok(Some(engine));
        };
        let now = self
            .read_agent_state(id)
            .ok_or("could not read the session's conversation; its model was not changed")?;
        if now.refusal().is_some() {
            return Ok(None);
        }
        let AgentState {
            file, name, data, ..
        } = now;
        // What Gentle Shell says when it has no provider at all.
        let known = |word: &&str| *word != "unknown";
        let model = |key: &str| data["model"][key].as_str().filter(known).map(String::from);
        engine.model = model("provider").zip(model("id"));
        let mode = crate::intercom::ask_desktop(
            &process,
            self.next(),
            "get_permission_mode",
            json!({}),
            FILE_DEADLINE,
        );
        let mode = mode.ok();
        let mode = mode.as_ref().and_then(|data| match agent {
            // The session's is known, or it is what claude or agy say it is.
            Some(_) => permissions::known_mode(&data["chosen_mode"]),
            None => permissions::known_mode(&data["mode"]),
        });
        let mut state = self.state.lock().unwrap();
        let session = state.session(id).ok_or(NO_SESSION)?;
        // First: in another conversation nothing is allowed yet.
        if let Some(file) = file {
            session.goes_on_in(file);
        }
        let known = session.permissions.mode.is_some();
        if let Some(mode) = mode.filter(|_| agent.is_none() || !known) {
            session.permissions.mode = Some(mode);
        }
        if let Some(name) = name {
            session.rename(&name);
        }
        Ok(Some(engine))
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
    /// has to be told too. One that `begins` does so in the user's default mode,
    /// which its agent knows.
    fn start_engine(
        self: &Arc<Self>,
        id: &str,
        engine: &Engine,
        trying: Option<&Choice>,
        begins: bool,
    ) -> Result<Trial, String> {
        let (cwd, launch, file, name, mut permissions, profile) = {
            let mut state = self.state.lock().unwrap();
            let ending = state.ending;
            let session = state.session(id).filter(|_| !ending).ok_or(NO_SESSION)?;
            if let Some(change) = &mut session.change {
                change.trying = trying.cloned();
                change.died = false;
            }
            let name = session.named.then(|| session.title.clone());
            let file = session.session_file.clone();
            let permissions = session.permissions.clone();
            (
                session.cwd.clone(),
                session.launch.clone(),
                file,
                name,
                permissions,
                session.untold_profile(),
            )
        };
        let resume = file.filter(|file| Path::new(file).is_file());
        let mut first = Vec::new();
        if let Some(name) = name.filter(|_| resume.is_none()) {
            first.push(json!({"type": "set_session_name", "name": name}));
        }
        if trying.is_some() && !begins {
            // The one that asks, when it isn't known.
            permissions.mode.get_or_insert_with(|| ASKS.into());
        }
        let told = self.told_of(&permissions, engine.agent)?;
        first.extend(told.commands);
        if let Some(profile) = profile.as_ref().filter(|_| engine.agent.is_some()) {
            let using = profiles::using(profile);
            first.push(crate::intercom::desktop(
                self.next(),
                "apply_profile",
                using,
            )?);
        }
        let (process, incoming) = self.spawn_agent(
            &cwd,
            launch.as_ref(),
            engine.agent,
            resume.as_deref(),
            engine.model.as_ref(),
        )?;
        // It isn't known which start it is yet.
        let mut trial = Trial::new(0, &process, told.mode);
        self.takes_the_place(id, true);
        let started = self.go_on_with(id, &process, incoming, resume, engine.agent, first);
        self.takes_the_place(id, false);
        trial.generation = started?;
        if let Some(profile) = profile.filter(|_| engine.agent.is_none()) {
            self.tell_profile(id, &process, &profile, start_limit());
        }
        Ok(trial)
    }

    /// Whether what session `id` starts now takes the place of another one.
    fn takes_the_place(&self, id: &str, starts: bool) {
        let mut state = self.state.lock().unwrap();
        if let Some(change) = state.session(id).and_then(|found| found.change.as_mut()) {
            change.starts = starts;
        }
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
        // Its answer to the model, while it hasn't taken the mode.
        let mut took = None;
        loop {
            let answered = if took.is_none() {
                answer.recv_timeout(LOOK).ok()
            } else {
                std::thread::sleep(WAIT_STEP);
                None
            };
            let refused = match answered {
                Some(Ok(response)) => {
                    took = Some(response);
                    None
                }
                Some(Err(error)) => Some(Some(error)),
                None => None,
            };
            let mode = took.as_ref().and_then(|_| trial.took_mode());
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
            if let Some(error) = refused.or((took.is_some() && change.died).then_some(None)) {
                drop(state);
                return Outcome::Failed(self.why_not(id, trial, error));
            }
            if let Some(Err(why)) = mode {
                return Outcome::Failed(why.into());
            }
            if let Some(response) = took.take_if(|_| mode.is_some()) {
                change.trying = None;
                session.notice = None;
                if trial.told.is_some() {
                    session.permissions.mode.get_or_insert_with(|| ASKS.into());
                }
                let more = change.next.is_some();
                let record = json!({"type": "response", "command": "set_model",
                    "success": true, "data": response.data});
                session.told.note(&record);
                session.settle_choice(choice.order, true);
                state.answer_after(id, &trial.process, choice, record);
                self.write_held(&mut state, id);
                if !more && let Some(session) = state.session(id) {
                    session.change = None;
                }
                state.persist(&self.saved_path());
                state.refresh(id);
                state.announce();
                return Outcome::Took(more);
            }
            if let Some(next) = change.next.take() {
                return Outcome::Left(next);
            }
            if asks {
                since = Instant::now();
            } else if since.elapsed() > start_limit() {
                return Outcome::Failed("it did not answer in time".into());
            }
        }
    }

    /// Why `trial` failed: what it answered, or what it said as it ended.
    fn why_not(&self, id: &str, trial: &Trial, error: Option<anyhow::Error>) -> Why {
        if let Some(error) = error.filter(|_| !trial.process.ended()) {
            return format!("{error:#}").into();
        }
        // The follower may still be reading its last words.
        let until = Instant::now() + Duration::from_secs(2);
        loop {
            let mut state = self.state.lock().unwrap();
            let Some(session) = state.live(id, trial.generation) else {
                return AGAIN.into();
            };
            if session.change.as_ref().is_some_and(|change| change.died) || Instant::now() > until {
                let said = ended_by(Some(session.exit_code), false);
                return Why {
                    said: said.unwrap_or_else(|| "the agent exited".into()),
                    stderr: last_words(&session.stderr_tail.lines()),
                };
            }
            drop(state);
            std::thread::sleep(WAIT_STEP);
        }
    }

    /// Stop the one started as `generation`, if it was. False when the session
    /// is no longer the same.
    pub(super) fn end_trial(&self, id: &str, generation: Option<u64>) -> bool {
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
    /// with `why`. When that one doesn't start either, the session says so,
    /// and the choice still fails with `why`.
    fn go_back(self: &Arc<Self>, id: &str, back: &Engine, choice: &Choice, why: &Why) {
        let pending = {
            let mut state = self.state.lock().unwrap();
            if let Some(session) = state.session(id) {
                // A choice made from now on is next to this one.
                session.agent = back.agent;
                session.settle_choice(choice.order, false);
                if choice.by.is_none() {
                    // Nobody waits for an answer: all are told.
                    session.notice = Some(profiles::stays(back.agent, &choice.model, why));
                }
            }
            choice.by.as_ref().and_then(|by| {
                let record = state.refusal_for(by.client, why);
                let attached = state.attachment(by.client, id);
                let attached = attached.filter(|attached| attached.number == by.attachment)?;
                let request = PendingRequest::answered(&by.request, record);
                let mut pending = attached.pending.lock().unwrap();
                pending.insert(REFUSAL.into(), request);
                Some(attached.pending.clone())
            })
        };
        let started = self.start_engine(id, back, None, false);
        let mut back_again = None;
        let mut state = self.state.lock().unwrap();
        // Told already when it ended as it started.
        let waits = pending.and_then(|pending| pending.lock().unwrap().remove(REFUSAL));
        let record = waits.and_then(|request| request.answer);
        // Those were chosen for this one, or whatever runs the session.
        let is_choice = |asked: &Asked| {
            asked.command["type"] == "set_model" || profiles::unheard_in(&asked.command).is_some()
        };
        let held = state.let_go(id);
        let (choices, rest): (Vec<_>, Vec<_>) = held.into_iter().partition(is_choice);
        state.refuse(id, rest, why);
        match started {
            Ok(trial) => {
                if let Some(record) = record {
                    state.answer_after(id, &trial.process, choice, record);
                }
                if let Some(change) = state.session(id).and_then(|s| s.change.as_mut()) {
                    change.held = choices;
                }
                self.wait_for_the_mode(&mut state, id, &trial);
                self.write_held(&mut state, id);
                // The profile that was chosen before this one counts again.
                if let Some(session) = state.session(id)
                    && let Some(before) = session.unfulfilled()
                    && let Some(change) = &mut session.change
                {
                    change.choose(before.model, before.order);
                }
                back_again = Some(trial);
            }
            Err(error) => {
                if let Some(record) = record {
                    state.answer_choice(id, choice, record);
                }
                state.refuse(id, choices, why);
                let Some(session) = state.session(id).filter(|s| !s.closing) else {
                    return;
                };
                let error = format!("could not start the agent again: {error}");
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
        drop(state);
        if let Some(trial) = back_again {
            self.watch(id, trial);
        }
    }
}

/// Why an agent ended, from its last `lines`: ours says it after its own name.
pub(super) fn last_words(lines: &[String]) -> Option<String> {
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
        if process.exited() {
            break;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}
