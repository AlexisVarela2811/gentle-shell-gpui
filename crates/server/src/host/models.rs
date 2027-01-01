//! `get_available_models` of any session has the models of all: Gentle Shell's,
//! and those of each other agent this machine has. What runs the session says
//! its own; the rest is what this server last heard, and no answer waits for
//! it: a thread looks whether it is still so, and tells the clients when it
//! isn't. While it still asks, the answer says so. Of an agent this machine has
//! whose models it couldn't hear, the answer says why.

use std::process::Stdio;

use pi_rpc::agents::{Refused, offered, sign_in_changed};

use super::*;

/// How long one may take to say what it offers.
pub(super) const WAIT: Duration = Duration::from_secs(60);

/// How long after it failed it may be asked again: less than signing in takes,
/// so that whoever did and opens the list again gets the models.
const AGAIN: Duration = Duration::from_secs(10);

/// A program, and the version it says it has.
type Program = (PathBuf, String);

/// What an agent offers.
#[derive(Default)]
struct Offer {
    /// The one that was asked; `None` when the machine had none.
    program: Option<Program>,
    /// When somebody had last signed in to it, or installed it, from here or
    /// from the app of this computer.
    signed_in: Option<SystemTime>,
    models: Vec<Value>,
    failed: Option<Instant>,
    /// Why there are none, as the clients get it.
    missing: Option<Value>,
}

impl Offer {
    /// Whether `program`, there is now, has to be asked; somebody last signed
    /// in to it at `signed_in`.
    fn is_due(
        &self,
        program: &Option<Program>,
        signed_in: Option<SystemTime>,
        now: Instant,
    ) -> bool {
        self.program != *program
            || self.signed_in != signed_in
            || may_ask(self.failed.as_ref(), now)
    }
}

/// Whether one that `failed` then can be asked again.
fn may_ask(failed: Option<&Instant>, now: Instant) -> bool {
    failed.is_some_and(|at| now.duration_since(*at) >= AGAIN)
}

#[derive(Default)]
pub(super) struct Models {
    /// As [`Agent::ALL`].
    agents: [Offer; Agent::ALL.len()],
    /// As a session of it last said; `None` until one did.
    gentle_shell: Option<Vec<Value>>,
    /// When asking one just for this failed.
    failed: Option<Instant>,
    /// A thread is looking.
    looking: bool,
    /// Whoever had to be asked was: `false` before the first look, and while
    /// one asks somebody, not while it only checks that all is still so.
    heard: bool,
    /// A client was told that more can come, and has to hear when it ends.
    told_loading: bool,
}

impl Server {
    /// Put in `answer`, where what runs session `id` says its models, the
    /// others'.
    pub(super) fn add_models(self: &Arc<Self>, id: &str, answer: &mut Value) {
        let Some(own) = answer["data"]["models"].as_array().cloned() else {
            return;
        };
        let (agent, launch) = {
            let mut state = self.state.lock().unwrap();
            let Some(session) = state.session(id) else {
                return;
            };
            (session.agent, session.launch.clone())
        };
        let mut models = self.models.lock().unwrap();
        if agent.is_none() {
            models.gentle_shell = Some(own.clone());
        }
        let mut all = models.gentle_shell.clone().unwrap_or_default();
        // A plugin of its can name its provider as an agent's: chosen here, the
        // agent would get models it doesn't know.
        all.retain(|model| {
            let provider = model["provider"].as_str().unwrap_or_default();
            Agent::of_provider(provider).is_none()
        });
        let mut missing = Vec::new();
        for (which, offer) in Agent::ALL.into_iter().zip(&models.agents) {
            if agent == Some(which) {
                all.extend_from_slice(&own);
            } else {
                all.extend_from_slice(&offer.models);
                missing.extend(offer.missing.clone());
            }
        }
        answer["data"]["models"] = all.into();
        if !missing.is_empty() {
            answer["data"]["unavailable"] = missing.into();
        }
        if !models.heard {
            answer["data"]["loading"] = true.into();
            models.told_loading = true;
        }
        drop(models);
        self.look_again(launch);
    }

    /// Asks, on a thread, who has to be asked, and tells the clients when
    /// anything changed. `launch` as for [`Self::look_for_models`].
    pub(super) fn look_again(self: &Arc<Self>, launch: Option<Launch>) {
        if std::mem::replace(&mut self.models.lock().unwrap().looking, true) {
            return;
        }
        let server = self.clone();
        let started = std::thread::Builder::new()
            .name("models".into())
            .spawn(move || {
                let mut changed = server.look_for_models(launch.as_ref());
                while server.has_to_look_again() {
                    changed |= server.look_for_models(launch.as_ref());
                }
                changed |= std::mem::take(&mut server.models.lock().unwrap().told_loading);
                if changed {
                    server.tell_models_changed();
                }
            });
        if let Err(error) = started {
            eprintln!("could not look for models: {error}");
            self.models.lock().unwrap().looking = false;
        }
    }

    /// Stops looking, unless somebody signed in meanwhile, which what was heard
    /// can be from before of; whether to look again.
    fn has_to_look_again(&self) -> bool {
        let harness = self.paths.dir.join("harness");
        let models = &mut self.models.lock().unwrap();
        let mut known = Agent::ALL.into_iter().zip(&models.agents);
        let again = known
            .any(|(agent, offer)| offer.signed_in != sign_in_changed(&harness, agent.program()));
        models.looking = again;
        models.heard |= !again;
        again
    }

    /// Ask who has to be asked; whether anything changed. `launch` is how the
    /// session that wanted them was started.
    fn look_for_models(&self, launch: Option<&Launch>) -> bool {
        let mut changed = false;
        for (at, agent) in Agent::ALL.into_iter().enumerate() {
            let harness = self.paths.dir.join("harness");
            let signed_in = sign_in_changed(&harness, agent.program());
            let had = self.models.lock().unwrap().agents[at].signed_in;
            let program = pi_rpc::find_program(agent.program());
            let program = program.or_else(|| {
                // Installed since, its folder may be new on the PATH.
                (had != signed_in).then(pi_rpc::forget_cached)?;
                pi_rpc::find_program(agent.program())
            });
            let program = program.map(|program| {
                let version = version(&program);
                (program, version)
            });
            let now = Instant::now();
            {
                let mut models = self.models.lock().unwrap();
                if !models.agents[at].is_due(&program, signed_in, now) {
                    continue;
                }
                models.heard = false;
            }
            let said = program
                .as_ref()
                .map(|(file, _)| offered(agent, file, &harness));
            let said = said.unwrap_or_else(|| Ok(Vec::new()));
            if let Err(refused) = &said {
                eprintln!("no models of {}: {}", agent.as_str(), refused.why);
            }
            let offer = Offer {
                program,
                signed_in,
                failed: said.is_err().then(Instant::now),
                missing: said.as_ref().err().map(|why| missing(agent, why)),
                models: said.unwrap_or_default(),
            };
            let known = &mut self.models.lock().unwrap().agents[at];
            changed |= known.models != offer.models || known.missing != offer.missing;
            *known = offer;
        }
        let ask = {
            let mut models = self.models.lock().unwrap();
            let failed = models.failed.as_ref();
            let may = failed.is_none() || may_ask(failed, Instant::now());
            let ask = models.gentle_shell.is_none() && may;
            models.heard &= !ask;
            ask
        };
        if ask {
            let said = self.ask_gentle_shell(launch);
            let mut models = self.models.lock().unwrap();
            match said {
                Ok(said) => {
                    // A session may have said them meanwhile.
                    models.gentle_shell.get_or_insert(said);
                    changed = true;
                }
                Err(why) => {
                    eprintln!("no models of gentle-shell: {why}");
                    models.failed = Some(Instant::now());
                }
            }
        }
        changed
    }

    /// The models of a Gentle Shell started only to say them, in no project.
    fn ask_gentle_shell(&self, launch: Option<&Launch>) -> Result<Vec<Value>, String> {
        let (process, _incoming) = self.spawn_to_ask(&self.paths.dir, launch)?;
        let ask = json!({"type": "get_available_models"});
        let said = process.request_blocking(ask, WAIT);
        engines::stop_and_wait(Some(process));
        let said = said.map_err(|error| format!("{error:#}"))?;
        let models = said.data["models"].as_array().cloned();
        models.ok_or_else(|| "it said something else".into())
    }

    /// Whoever has a list asks for it again.
    fn tell_models_changed(&self) {
        let state = self.state.lock().unwrap();
        for client in &state.clients {
            for attached in &client.attached {
                let changed = json!({"type": "available_models_changed"});
                let _ = client
                    .connection
                    .send(&wire::event(&attached.session, changed));
            }
        }
    }
}

/// What the clients get of `agent`, whose models couldn't be heard: why, and
/// whether signing in is what it lacks. Those from before know that by the
/// `command`, which they show.
fn missing(agent: Agent, refused: &Refused) -> Value {
    let mut missing = json!({"provider": agent.provider(), "why": refused.why});
    if refused.sign_in {
        missing["signIn"] = true.into();
        missing["command"] = json!(refused.command);
    }
    missing
}

/// What `program` says its version is; nothing when it doesn't.
fn version(program: &Path) -> String {
    let mut command = pi_rpc::command(program);
    command
        .arg("--version")
        .envs([("PATH", pi_rpc::child_path())])
        .stdin(Stdio::null());
    let said = pi_rpc::output_within(&mut command, Duration::from_secs(20));
    said.map(|(_, said)| said).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_that_failed_is_asked_again_a_minute_later_or_when_it_changes() {
        let now = Instant::now();
        let program = |version: &str| Some((PathBuf::from("claude"), version.to_string()));
        let failed = Offer {
            program: program("1"),
            failed: Some(now),
            ..Offer::default()
        };
        assert!(!failed.is_due(&program("1"), None, now + AGAIN / 2));
        assert!(failed.is_due(&program("1"), None, now + AGAIN));
        assert!(failed.is_due(&program("2"), None, now));
        assert!(failed.is_due(&program("1"), Some(SystemTime::now()), now));
        let said = Offer {
            failed: None,
            ..failed
        };
        assert!(!said.is_due(&program("1"), None, now + AGAIN * 1000));
        assert!(said.is_due(&None, None, now));
        assert!(!Offer::default().is_due(&None, None, now));
    }
}
