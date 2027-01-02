//! A session's profile says which model it runs on, and so what runs it
//! ([`Agent::of_provider`]): the profile of its folder when it is new, or the
//! one the user chooses in it. The agent of the session keeps the profile, in
//! the conversation; this only changes what runs it, as with a model
//! ([`Server::change_engine`]), and goes back when that can't start.

use super::*;

/// What Gentle Shell, and the translator after it, says of a model that isn't
/// its own, after `PROVIDER/ID`.
const NOT_THERE: &str = " is not in the model catalog; this session keeps its current model.";

/// The model that `note` says its agent doesn't have, as it is there.
fn missing(note: &str) -> Option<&str> {
    let (before, _) = note.split_once(NOT_THERE)?;
    before.split_whitespace().next_back()
}

/// The first of `answer`'s notes that names a model `agent` doesn't run, when
/// it applied a profile: where it is, and that model.
fn needs(agent: Option<Agent>, answer: &Value) -> Option<(usize, (String, String))> {
    if answer["ok"] != true || answer["data"]["status"] != "applied" {
        return None;
    }
    let notes = answer["data"]["notes"].as_array()?;
    notes.iter().enumerate().find_map(|(at, note)| {
        let (provider, id) = missing(note["text"].as_str()?)?.split_once('/')?;
        let other = Agent::of_provider(provider) != agent;
        other.then(|| (at, (provider.into(), id.into())))
    })
}

/// What Gentle Shell, and the translator after it, says of the model of a
/// profile that it takes.
const RUNS_ON: &str = "This session now runs on ";

fn name(agent: Option<Agent>) -> &'static str {
    match agent {
        None => "Gentle Shell",
        Some(Agent::Claude) => "Claude",
        Some(Agent::Antigravity) => "Antigravity",
    }
}

/// What the clients of a session read when it stays on `agent` and not on
/// `model`.
pub(super) fn stays(agent: Option<Agent>, model: &(String, String), why: &Why) -> Why {
    let (provider, id) = model;
    let agent = name(agent);
    let say = |why: &str| {
        format!("This session could not go on with {provider}/{id}, so it stays in {agent}: {why}")
    };
    Why {
        said: say(&why.said),
        stderr: why.stderr.as_deref().map(say),
    }
}

/// The model that `answer` says its agent runs on now, when it applied a
/// profile.
fn taken(answer: &Value) -> Option<(String, String)> {
    if answer["ok"] != true || answer["data"]["status"] != "applied" {
        return None;
    }
    let mut notes = answer["data"]["notes"].as_array()?.iter();
    notes.find_map(|note| {
        let (_, model) = note["text"].as_str()?.split_once(RUNS_ON)?;
        // `PROVIDER/ID.`, `PROVIDER/ID · LEVEL.` or `PROVIDER/ID, but…`
        let model = model.split_whitespace().next()?;
        let model = model.strip_suffix(['.', ',']).unwrap_or(model);
        let (provider, id) = model.split_once('/')?;
        Some((provider.into(), id.into()))
    })
}

/// What a client asked with a Desktop request, until the server hears the
/// answer.
pub(super) struct Unheard {
    /// The request, as its agent has it.
    pub(super) request: String,
    /// The id of the command it went in.
    pub(super) sent: String,
    /// [`Asked::order`].
    pub(super) order: u64,
    pub(super) since: Instant,
}

/// The Desktop request in `command` that the server has to hear the answer of
/// before its client does: a profile or a permission mode, which are the
/// session's.
pub(super) fn unheard_in(command: &Value) -> Option<String> {
    let message = command["message"].as_str()?;
    let payload = message.strip_prefix(pi_rpc::desktop_rpc::PROMPT_COMMAND)?;
    let payload: Value = serde_json::from_str(payload).ok()?;
    let is = ["apply_profile", "set_permission_mode"].contains(&payload["method"].as_str()?);
    payload["requestId"].as_str().filter(|_| is).map(Into::into)
}

/// A model that was chosen in a session.
#[derive(Clone)]
pub(super) struct Chosen {
    /// [`Asked::order`].
    pub(super) order: u64,
    /// Provider and id.
    pub(super) model: (String, String),
    pub(super) by_profile: bool,
}

impl Work {
    /// `request`, until the server hears its answer.
    fn asked(&self, request: &str) -> Option<&Unheard> {
        self.unheard.iter().find(|asked| asked.request == request)
    }
}

impl Session {
    /// Hears in `request` which profile the user chose in it. Whether that
    /// changed.
    pub(super) fn note_profile(&mut self, request: &UiRequest) -> bool {
        let said = desktop_line(request).filter(|said| said["event"] == "profile_binding_changed");
        let Some(said) = said.filter(|_| self.bot_id.is_none()) else {
            return false;
        };
        let chosen = said["data"]["kind"] == "explicit";
        let profile = said["data"]["profile"].as_str().filter(|_| chosen);
        let profile = profile.map(String::from);
        std::mem::replace(&mut self.profile, profile.clone()) != profile
    }

    /// `chosen` counts among what was chosen in it. Whether it is the last.
    pub(super) fn chooses(&mut self, chosen: Chosen) -> bool {
        let order = chosen.order;
        if chosen.by_profile {
            // It has one profile.
            if (self.chosen.iter()).any(|other| other.by_profile && other.order > order) {
                return false;
            }
            self.chosen.retain(|other| !other.by_profile);
        }
        let at = self.chosen.partition_point(|other| other.order < order);
        self.chosen.insert(at, chosen);
        at + 1 == self.chosen.len()
    }

    /// The model chosen at `order` runs it now, or it failed: then it is as if
    /// it wasn't chosen.
    pub(super) fn settle_choice(&mut self, order: u64, took: bool) {
        (self.chosen).retain(|chosen| match took {
            true => chosen.order >= order,
            false => chosen.order != order,
        });
    }

    /// The profile's model, when it is what was chosen last, another agent runs
    /// it, and nothing changes that.
    pub(super) fn unfulfilled(&self) -> Option<Chosen> {
        let last = self.chosen.last().filter(|chosen| chosen.by_profile)?;
        let changes = self.change.as_ref().and_then(Change::listed).is_some();
        (!changes && Agent::of_provider(&last.model.0) != self.agent).then(|| last.clone())
    }

    /// Its agent took the model of a profile after the one that was chosen
    /// last, when that is one of its own: it is told that one again.
    fn tell_chosen(&mut self, id: &str) {
        let chosen = self.chosen.last().map(|chosen| &chosen.model);
        let chosen = chosen.filter(|(provider, _)| Agent::of_provider(provider) == self.agent);
        if let (Some((provider, model)), Some(process)) = (chosen, &self.process) {
            let again = json!({"type": "set_model", "provider": provider, "modelId": model});
            if let Err(error) = self.work.relay(process, again) {
                eprintln!("session {id}: could not tell its agent its model: {error:#}");
            }
        }
    }

    /// Its profile, when no file of its conversation says it: nothing was said
    /// in it yet.
    pub(super) fn untold_profile(&self) -> Option<String> {
        let file = self.session_file.as_deref();
        let has_file = file.is_some_and(|file| Path::new(file).is_file());
        self.profile.clone().filter(|_| !has_file)
    }
}

/// The document of `request`, a Desktop widget.
fn desktop_line(request: &UiRequest) -> Option<Value> {
    match &request.method {
        UiMethod::SetWidget {
            key,
            lines: Some(lines),
            ..
        } if key == pi_rpc::desktop_rpc::WIDGET_KEY => serde_json::from_str(lines.first()?).ok(),
        _ => None,
    }
}

/// "Use in this session" of `profile`, as an agent takes it.
pub(super) fn using(profile: &str) -> Value {
    json!({"profile": profile, "mode": "session"})
}

impl Server {
    /// Where a session in `cwd` that nobody said anything more of begins, and
    /// why it isn't where its profile says.
    pub(super) fn beginning(&self, cwd: &Path) -> (Option<(String, String)>, Option<Why>) {
        match pi_rpc::agents::starting_model(cwd, &self.paths.dir.join("agent-sessions")) {
            Ok(model) => (
                model.filter(|(provider, _)| Agent::of_provider(provider).is_some()),
                None,
            ),
            Err(why) => {
                let why = format!(
                    "The profile of this session can't be used, so it began in Gentle Shell: {why}"
                );
                (None, Some(why.into()))
            }
        }
    }

    /// Session `id`'s agent, started as `generation`, may answer in `request`
    /// what the server has to hear ([`Unheard`]). What was chosen after a
    /// profile stays, however late this comes.
    pub(super) fn hear_answer(self: &Arc<Self>, id: &str, generation: u64, request: &UiRequest) {
        let Some(said) = desktop_line(request) else {
            return;
        };
        let answers = said["requestId"].as_str().unwrap_or_default();
        let mut state = self.state.lock().unwrap();
        let Some(session) = state.live(id, generation) else {
            return;
        };
        let Some(asked) = session.work.asked(answers) else {
            return;
        };
        let (order, sent) = (asked.order, asked.sent.clone());
        // It is answered now: however long that took, no work goes on.
        state.is_answered(id, &sent);
        let Some(session) = state.live(id, generation) else {
            return;
        };
        let last = session.chosen.last();
        let is_last = last.is_none_or(|chosen| chosen.order < order);
        // A default for new sessions says nothing of this one without a model.
        let is_applied = said["ok"] == true && said["data"]["status"] == "applied";
        let is_own = is_applied && said["data"]["mode"] == "session";
        if let Some((_, model)) = needs(session.agent, &said) {
            drop(state);
            self.go_on_with_model(id, model, order, None);
            state = self.state.lock().unwrap();
        } else if let Some(model) = taken(&said) {
            let by_profile = true;
            let chosen = Chosen {
                order,
                model,
                by_profile,
            };
            if session.chooses(chosen) {
                session.settle_choice(order, true);
                state.drop_choice(id, true);
            } else {
                session.tell_chosen(id);
            }
        } else if is_own {
            session.chosen.retain(|chosen| !chosen.by_profile);
            if is_last {
                state.drop_choice(id, false);
            }
        }
        if let Some(session) = state.live(id, generation) {
            let asked = &mut session.work.unheard;
            if let Some(at) = asked.iter().position(|asked| asked.request == answers) {
                asked.remove(at);
            }
            // Its client reads the answer before the agent can be stopped.
            session.note_activity();
        }
    }

    /// Session `id`, which nobody asked to change, goes on with `model`: its
    /// profile does, asked for at `order`, unless another one was chosen since.
    /// `begun` is let go of once nobody can wake it as it was.
    pub(super) fn go_on_with_model(
        self: &Arc<Self>,
        id: &str,
        model: (String, String),
        order: u64,
        begun: Option<mpsc::Sender<()>>,
    ) {
        let launching = self.assignment_writes.lock().unwrap();
        let mut state = self.state.lock().unwrap();
        let holding = state.rests_soon(&launching, id);
        drop(launching);
        let Some(session) = state.session(id).filter(|session| !session.closing) else {
            return;
        };
        let chosen = Chosen {
            order,
            model: model.clone(),
            by_profile: true,
        };
        if !session.chooses(chosen) {
            return;
        }
        let is_new = session.change.is_none();
        let change = session.change.get_or_insert_with(|| Change::new(holding));
        let before = change.choose(model, order);
        if let Some(before) = before {
            state.answer_choice(id, &before, engines::replaced());
        }
        state.touched(id);
        drop(state);
        if is_new && let Err(why) = self.start_change(id, begun) {
            eprintln!("session {id}: {why}");
        }
    }

    /// Tell `process`, a Gentle Shell just started, the profile of its
    /// session, and wait: it takes the profile's model with it, and the one
    /// that was chosen comes after.
    pub(super) fn tell_profile(
        &self,
        id: &str,
        process: &PiProcess,
        profile: &str,
        wait: Duration,
    ) {
        let (tag, params) = (self.next(), using(profile));
        let told = crate::intercom::ask_desktop(process, tag, "apply_profile", params, wait);
        if let Err(why) = told {
            eprintln!("session {id}: could not tell its agent its profile: {why}");
        }
    }
}

impl Forwarder {
    /// Wait until the server heard the answer to `request`, a client's, when it
    /// has to: what that client sends once it reads it counts on it. The model
    /// that was chosen last, and whether that waits for the session's work.
    fn wait_until_heard(&self, server: &Arc<Server>, request: &str) -> Option<(Chosen, bool)> {
        let request = format!("{}{}-{request}", wire::RELAYED_REQUEST, self.tag);
        loop {
            {
                let mut state = server.state.lock().unwrap();
                let session = state.session(&self.session);
                let process = self.process.upgrade();
                let same = |session: &&mut Session| {
                    let now = session.process.as_ref().zip(process.as_ref());
                    now.is_some_and(|(now, ours)| Arc::ptr_eq(now, ours))
                };
                // Another agent there: it changed already.
                let session = session.filter(|session| session.bot_id.is_none())?;
                let same = same(&session);
                if !same || session.work.asked(&request).is_none() {
                    let change = session.change.as_ref().filter(|_| same);
                    let waits = change.is_some_and(|change| !change.holds());
                    return Some((session.chosen.last()?.clone(), waits));
                }
            }
            std::thread::sleep(WAIT_STEP);
        }
    }

    /// `record`, for its client, once the server knows what it says. Where its
    /// agent says that the session stays on its model, the session goes on with
    /// the one that was chosen last.
    pub(super) fn says_what_goes_on(&self, mut record: Value) -> Value {
        if record["widgetKey"] != pi_rpc::desktop_rpc::WIDGET_KEY {
            return record;
        }
        let line = record["widgetLines"][0].as_str();
        let mut said: Value = line
            .and_then(|line| serde_json::from_str(line).ok())
            .unwrap_or_default();
        let (Some(request), Some(server)) = (said["requestId"].as_str(), self.server.upgrade())
        else {
            return record;
        };
        let last = self.wait_until_heard(&server, request);
        let needs = needs(self.agent, &said);
        let (Some((at, (provider, id))), Some((last, waits))) = (needs, last) else {
            return record;
        };
        let when = if waits { " once its work ends" } else { "" };
        let note = said["data"]["notes"][at]["text"].as_str().unwrap();
        let note = note.replacen(
            &format!("{provider}/{id}{NOT_THERE}"),
            &format!(
                "This session goes on with {}/{}{when}.",
                last.model.0, last.model.1
            ),
            1,
        );
        said["data"]["notes"][at]["text"] = json!(note);
        record["widgetLines"] = json!([said.to_string()]);
        record
    }

    /// Why the session isn't where its profile says, until it works again.
    pub(super) fn notice(&self) -> Option<Value> {
        let server = self.server.upgrade()?;
        let mut state = server.state.lock().unwrap();
        let mut clients = state.clients.iter();
        let ours = |client: &&Client| client.attached.iter().any(|a| a.number == self.tag);
        let via = clients.find(ours).map(|client| client.via);
        let why = state.session(&self.session)?.notice.as_ref()?;
        Some(
            json!({"type": "extension_ui_request", "id": "profile", "method": "notify",
            "message": why.to(via), "notifyType": "warning"}),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_model_of_another_agent_is_known_by_what_it_says() {
        let answer = |status: &str, note: &str| {
            json!({"ok": true, "data": {"status": status, "notes": [
                {"level": "info", "text": "x"}, {"level": "info", "text": note}]}})
        };
        // Gentle Shell's own words (gentle-pi `switchLiveOrchestrator`).
        let note = "bound.\nclaude-code/opus is not in the model catalog; \
                    this session keeps its current model.";
        let opus = || Some((1, ("claude-code".to_string(), "opus".to_string())));
        assert_eq!(needs(None, &answer("applied", note)), opus());
        let agy = Some(Agent::Antigravity);
        assert_eq!(needs(agy, &answer("applied", note)), opus());
        assert_eq!(needs(Some(Agent::Claude), &answer("applied", note)), None);
        assert_eq!(needs(None, &answer("not_applied", note)), None);
        let own = "This session now runs on openai/gpt-9 · high.";
        assert_eq!(needs(None, &answer("applied", own)), None);
    }
}
