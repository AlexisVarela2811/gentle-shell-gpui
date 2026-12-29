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

impl Session {
    /// The model of the profile that its agent, in `request`, says was applied
    /// and needs another one, after the request that it answers.
    pub(super) fn needs_another(&self, request: &UiRequest) -> Option<(String, (String, String))> {
        let said = desktop_line(request)?;
        if self.bot_id.is_some() || crate::intercom::is_ours(&said) {
            return None;
        }
        let (_, model) = needs(self.agent, &said)?;
        Some((said["requestId"].as_str()?.into(), model))
    }

    /// Whether the profile that its agent, in `request`, says was applied has a
    /// model, which it took; None when it says something else.
    pub(super) fn took_profile(&self, request: &UiRequest) -> Option<bool> {
        let said = desktop_line(request)?;
        let is = said["ok"] == true && said["data"]["status"] == "applied";
        if !is || self.bot_id.is_some() || crate::intercom::is_ours(&said) {
            return None;
        }
        let mut notes = said["data"]["notes"].as_array().into_iter().flatten();
        let took = |note: &Value| note["text"].as_str().is_some_and(|it| it.contains(RUNS_ON));
        Some(notes.any(took))
    }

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

    /// Session `id`, which nobody asked to change, goes on with `model`: its
    /// profile does. `begun` is let go of once nobody can wake it as it was.
    pub(super) fn go_on_with_model(
        self: &Arc<Self>,
        id: &str,
        model: (String, String),
        begun: Option<mpsc::Sender<()>>,
    ) {
        let launching = self.assignment_writes.lock().unwrap();
        let mut state = self.state.lock().unwrap();
        let holding = state.rests_soon(&launching, id);
        drop(launching);
        let Some(session) = state.session(id).filter(|session| !session.closing) else {
            return;
        };
        let is_new = session.change.is_none();
        let change = session.change.get_or_insert_with(|| Change::new(holding));
        let before = change.choose(model);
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
    /// Wait until the server has what `request`, a client's, asked for: what
    /// that client sends once it reads the answer is for the new agent.
    fn wait_for_the_change(&self, server: &Arc<Server>, request: &str) {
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
                let Some(session) = session.filter(same) else {
                    return;
                };
                if session.noted.remove(&request) || session.ended.is_some() {
                    return;
                }
            }
            std::thread::sleep(WAIT_STEP);
        }
    }

    /// `record`, for its client: where its agent says that the session stays
    /// on its model, the session goes on with the profile's.
    pub(super) fn says_what_goes_on(&self, mut record: Value) -> Value {
        if record["widgetKey"] != pi_rpc::desktop_rpc::WIDGET_KEY {
            return record;
        }
        let line = record["widgetLines"][0].as_str();
        let mut said: Value = line
            .and_then(|line| serde_json::from_str(line).ok())
            .unwrap_or_default();
        let Some((at, (provider, id))) = needs(self.agent, &said) else {
            return record;
        };
        let Some(server) = self.server.upgrade() else {
            return record;
        };
        let is_bot = {
            let mut state = server.state.lock().unwrap();
            let session = state.session(&self.session);
            session.is_none_or(|session| session.bot_id.is_some())
        };
        if is_bot {
            return record;
        }
        self.wait_for_the_change(&server, said["requestId"].as_str().unwrap_or_default());
        let note = said["data"]["notes"][at]["text"].as_str().unwrap();
        let note = note.replacen(
            &format!("{provider}/{id}{NOT_THERE}"),
            &format!("This session goes on with {provider}/{id} once its work ends."),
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
