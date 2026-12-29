//! The user's profiles in a session that runs on Claude or Antigravity, which
//! don't read them: a Gentle Shell started only for that, in the session's
//! folder ([`Server::spawn_to_ask`]), answers its clients in its place. It gets
//! nothing but those requests, has no conversation, and ends a while after the
//! last one. The session's own agent has no part in it, so it can sleep on.

use super::*;

/// How long it stays for another request: a screen makes several.
const LINGERS: Duration = Duration::from_secs(30);

/// What is added to the methods of such a session. `apply_profile` is there:
/// only making a profile the default is done here.
const METHODS: [&str; 4] = [
    "get_config",
    "set_config",
    "list_agent_definitions",
    "save_profile",
];

/// The config stores a screen of profiles writes: the user's profiles with
/// their fallbacks, and which one the clone and the repository use.
const WRITTEN: [&str; 3] = ["profiles", "profile_fallbacks", "pins"];

/// The ones it shows.
const SHOWN: [&str; 6] = [
    "profiles",
    "profile_fallbacks",
    "pins",
    "models",
    "subagents",
    "managed_assets",
];

/// Whether `asked`, a Desktop request, reads or saves the user's profiles, and
/// does nothing in the session. Every write of a store is taken: the ones of
/// the others are refused.
fn is_of_profiles(asked: &Value) -> bool {
    let params = &asked["params"];
    match asked["method"].as_str() {
        Some("get_config") => SHOWN.iter().any(|store| params["store"] == **store),
        Some("apply_profile") => params["mode"] == "default",
        Some(method) => METHODS.contains(&method),
        None => false,
    }
}

/// `record`, for the clients of a session on `agent`: its `capabilities` have
/// what is answered here too.
pub(super) fn offered(agent: Option<Agent>, mut record: Value) -> Value {
    if agent.is_none() || record["widgetKey"] != pi_rpc::desktop_rpc::WIDGET_KEY {
        return record;
    }
    let line = record["widgetLines"][0].as_str().unwrap_or_default();
    let mut said: Value = serde_json::from_str(line).unwrap_or_default();
    let Some(methods) = said["data"]["methods"].as_array_mut() else {
        return record;
    };
    methods.extend(METHODS.map(Value::from));
    record["widgetLines"] = json!([said.to_string()]);
    record
}

/// One Gentle Shell for each session, and folder it was in.
#[derive(Default)]
pub(super) struct Library(HashMap<Place, Reader>);

type Place = (String, PathBuf);

struct Reader {
    asks: mpsc::Sender<Ask>,
    thread: std::thread::JoinHandle<()>,
}

impl Library {
    /// End them all, and wait. Their requests are let go.
    pub(super) fn end(self) {
        let threads: Vec<_> = self.0.into_values().map(|reader| reader.thread).collect();
        for thread in threads {
            let _ = thread.join();
        }
    }
}

/// A client's request.
struct Ask {
    client: u64,
    attachment: u64,
    session: String,
    id: String,
    /// The `requestId` its client gave it.
    request: Value,
    command: Value,
}

impl Server {
    /// Whether `asked`, a Desktop request of client `number` in `session`, is
    /// answered here and not by the session's agent.
    pub(super) fn ask_library(
        self: &Arc<Self>,
        number: u64,
        session: &str,
        id: &str,
        payload: &str,
        asked: &Value,
    ) -> Result<bool, String> {
        if !is_of_profiles(asked) {
            return Ok(false);
        }
        // Before the session is looked at: a server that stops takes the
        // sessions first, and then these.
        let mut library = self.library.lock().unwrap();
        let (cwd, launch, attachment) = {
            let mut state = self.state.lock().unwrap();
            let attached = state.attachment(number, session).ok_or(NOT_ATTACHED)?;
            let attachment = attached.number;
            let found = state.session(session).ok_or(NO_SESSION)?;
            if found.agent.is_none() {
                return Ok(false);
            }
            (found.cwd.clone(), found.launch.clone(), attachment)
        };
        let ask = Ask {
            client: number,
            attachment,
            session: session.into(),
            id: id.into(),
            request: asked["requestId"].clone(),
            command: wire::desktop_command(payload, attachment)?,
        };
        let is_written = || WRITTEN.iter().any(|it| asked["params"]["store"] == **it);
        if asked["method"] == "set_config" && !is_written() {
            self.refuse_store(&ask);
            return Ok(true);
        }
        let place = (session.to_string(), cwd);
        if let Some(reader) = library.0.get(&place) {
            // It takes itself out under this lock before it stops listening.
            let sent = reader.asks.send(ask);
            return sent.map(|()| true).map_err(|error| error.to_string());
        }
        let (asks, asked) = mpsc::channel();
        let _ = asks.send(ask);
        let (server, at) = (self.clone(), place.clone());
        let thread = std::thread::Builder::new()
            .name("library".into())
            .spawn(move || server.run_library(&at, launch.as_ref(), &asked))
            .map_err(|error| format!("could not start Gentle Shell: {error}"))?;
        library.0.insert(place, Reader { asks, thread });
        Ok(true)
    }

    /// Answer what comes in `asks` with a Gentle Shell, until nobody asks any
    /// more, it fails or the server stops.
    fn run_library(&self, place: &Place, launch: Option<&Launch>, asks: &mpsc::Receiver<Ask>) {
        let (process, incoming) = match self.spawn_to_ask(&place.1, launch) {
            Ok(started) => started,
            Err(why) => return self.close_library(place, asks, None, &why.into()),
        };
        loop {
            let ask = match asks.recv_timeout(LINGERS) {
                Ok(ask) => ask,
                Err(mpsc::RecvTimeoutError::Disconnected) => break,
                Err(mpsc::RecvTimeoutError::Timeout) => {
                    let mut library = self.library.lock().unwrap();
                    // One that came at the last moment.
                    let Ok(ask) = asks.try_recv() else {
                        library.0.remove(place);
                        break;
                    };
                    ask
                }
            };
            match self.answer_in(&process, &ask) {
                Ok(true) => {}
                Ok(false) => break,
                Err(why) => {
                    engines::stop_and_wait(Some(process));
                    let why = why.unwrap_or_else(|| last_said(&incoming));
                    return self.close_library(place, asks, Some(ask), &why);
                }
            }
        }
        engines::stop_and_wait(Some(process));
    }

    /// It failed: `ask`, and the ones that wait, get `why`. The next one
    /// starts another.
    fn close_library(
        &self,
        place: &Place,
        asks: &mpsc::Receiver<Ask>,
        ask: Option<Ask>,
        why: &Why,
    ) {
        let shown = why.to(Some(Via::Local));
        eprintln!("session {}: no profiles: {shown}", place.0);
        let mut library = self.library.lock().unwrap();
        library.0.remove(place);
        for ask in ask.into_iter().chain(asks.try_iter()) {
            let via = {
                let mut state = self.state.lock().unwrap();
                state.client(ask.client).map(|client| client.via)
            };
            let why = format!("Gentle Shell could not answer: {}", why.to(via));
            let message = json!({"session": ask.session, "id": ask.id});
            self.tell_asker(&ask, wire::error(&message, &why));
        }
    }

    /// Have `process` answer `ask`; false when the server stops first. Why
    /// not, when it isn't that it ended.
    fn answer_in(&self, process: &PiProcess, ask: &Ask) -> Result<bool, Option<Why>> {
        let (sink, records) = async_channel::unbounded();
        process.tap(sink);
        let sent = process.relay(ask.command.clone()).map_err(|_| None)?;
        let until = Instant::now() + models::WAIT;
        let (mut taken, mut answer) = (None, None);
        // Both, or neither: half an answer would be waited for.
        while taken.is_none() || answer.is_none() {
            match records.try_recv() {
                Ok(record) if record["type"] == "response" && record["id"] == *sent => {
                    if record["success"] == false {
                        self.tell_asker(ask, wire::response(&ask.session, &ask.id, record));
                        return Ok(true);
                    }
                    taken = Some(record);
                }
                Ok(record) => answer = answer.or_else(|| ask.answer(record)),
                Err(error) if error.is_closed() => return Err(None),
                Err(_) if Instant::now() > until => {
                    return Err(Some("it did not answer in time".into()));
                }
                Err(_) if self.stopping() => return Ok(false),
                Err(_) => std::thread::sleep(WAIT_STEP),
            }
        }
        let (taken, answer) = (taken.unwrap_or_default(), answer.unwrap_or_default());
        self.tell_asker(ask, wire::event(&ask.session, answer));
        self.tell_asker(ask, wire::response(&ask.session, &ask.id, taken));
        Ok(true)
    }

    /// Refuse `ask`, which saves a store that isn't in [`WRITTEN`], as Gentle
    /// Shell refuses one that is only read.
    fn refuse_store(&self, ask: &Ask) {
        let why = "A session on Claude or Antigravity saves only what its Profiles screen does";
        let said = json!({"schema": pi_rpc::desktop_rpc::SCHEMA, "kind": "response",
            "requestId": ask.request, "ok": false,
            "error": {"code": "read_only", "message": why}});
        let answer = json!({"type": "extension_ui_request", "id": "library",
            "method": "setWidget", "widgetKey": pi_rpc::desktop_rpc::WIDGET_KEY,
            "widgetLines": [said.to_string()]});
        let taken = json!({"type": "response", "command": "prompt", "success": true,
            "data": {"disposition": "handled"}});
        self.tell_asker(ask, wire::event(&ask.session, answer));
        self.tell_asker(ask, wire::response(&ask.session, &ask.id, taken));
    }

    /// Send `message` to who made `ask`, if it is still on the session.
    fn tell_asker(&self, ask: &Ask, message: Value) {
        let mut state = self.state.lock().unwrap();
        if let Some(client) = state.client(ask.client)
            && client.attached.iter().any(|a| a.number == ask.attachment)
        {
            let message = wire::bounded_session_message(message, false);
            let _ = client.connection.send(&message);
        }
    }
}

impl Ask {
    /// The answer to it in `record`, with its client's own `requestId`.
    fn answer(&self, record: Value) -> Option<Value> {
        if record["widgetKey"] != pi_rpc::desktop_rpc::WIDGET_KEY {
            return None;
        }
        let record = wire::desktop_record(record, self.attachment)?;
        let said: Value = serde_json::from_str(record["widgetLines"][0].as_str()?).ok()?;
        (said["requestId"] == self.request).then_some(record)
    }
}

/// Why one that ended by itself did, from the last it said in `incoming`.
fn last_said(incoming: &async_channel::Receiver<Incoming>) -> Why {
    let until = Instant::now() + Duration::from_secs(2);
    let mut lines = Vec::new();
    let mut code = None;
    while code.is_none() && Instant::now() < until {
        match incoming.try_recv() {
            Ok(Incoming::Stderr(line)) => lines.push(line),
            Ok(Incoming::Exited(exit)) => code = Some(exit),
            Ok(_) => {}
            Err(error) if error.is_closed() => break,
            Err(_) => std::thread::sleep(WAIT_STEP),
        }
    }
    // Its stderr can come after its exit.
    let soon = Instant::now() + Duration::from_millis(50);
    let step = || std::thread::sleep(Duration::from_millis(1));
    drain_stderr(incoming, soon, step, |line| lines.push(line));
    Why {
        said: ended_by(code, false).unwrap_or_else(|| "the agent exited".into()),
        stderr: engines::last_words(&lines),
    }
}
