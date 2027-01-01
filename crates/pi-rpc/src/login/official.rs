//! The user's own Claude and Antigravity among the providers: their two rows
//! in the list, and signing in to them or installing them, which another
//! process of ours does (`agent-rpc claude|agy --login|--install`). They need
//! neither Node nor, but for the folders of Antigravity's sessions, Gentle
//! Shell.

use std::io::Write as _;
use std::path::PathBuf;
use std::process::{Child, ChildStdin, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::{Context as _, Result, bail};
use serde_json::{Value, json};

use super::{LoginRequest, parse_message, read_lines};
use crate::agents;
use crate::remote::relay::{self, Agent};

/// How long one that was stopped has to end what it started.
const GRACE: Duration = Duration::from_secs(5);

#[derive(Clone, Copy, PartialEq)]
enum State {
    Missing,
    /// Its program is there; whether somebody is signed in, on its way.
    Checking,
    SignedOut,
    SignedIn,
}

pub(super) struct Official {
    tx: async_channel::Sender<Value>,
    /// The folder of the contained harness its sessions run with.
    harness: PathBuf,
    known: Mutex<Known>,
}

struct Known {
    /// As [`Agent::ALL`].
    states: [State; Agent::ALL.len()],
    /// The other providers, as last listed; `None` until somebody asked.
    others: Option<Vec<Value>>,
    running: Option<Running>,
}

struct Running {
    stdin: ChildStdin,
    child: Arc<Mutex<Child>>,
    /// Nobody waits for what it says any more.
    stopped: Arc<AtomicBool>,
}

impl Official {
    pub fn new(tx: async_channel::Sender<Value>, harness: PathBuf) -> Arc<Self> {
        let official = Arc::new(Self {
            tx,
            harness,
            known: Mutex::new(Known {
                states: [State::Missing; Agent::ALL.len()],
                others: None,
                running: None,
            }),
        });
        for agent in Agent::ALL {
            official.look(agent);
        }
        official
    }

    /// Finds the program of `agent`, and asks it on a thread of its own
    /// whether somebody is signed in, as the list of models does. Whether it
    /// is there.
    fn look(self: &Arc<Self>, agent: Agent) -> bool {
        let program = crate::find_program(agent.program());
        let found = program.is_some();
        self.known.lock().unwrap().states[agent as usize] = match found {
            true => State::Checking,
            false => State::Missing,
        };
        if let Some(program) = program {
            let this = self.clone();
            std::thread::spawn(move || {
                let state = match agents::offered(agent, &program, &this.harness) {
                    Ok(_) => State::SignedIn,
                    Err(_) => State::SignedOut,
                };
                let known = &mut this.known.lock().unwrap();
                // Unless somebody signed in meanwhile.
                if known.states[agent as usize] == State::Checking {
                    known.states[agent as usize] = state;
                    this.tell(known);
                }
            });
        }
        found
    }

    /// The other providers are `others`: says them all.
    pub fn list(&self, others: Vec<Value>) {
        let known = &mut self.known.lock().unwrap();
        known.others = Some(others);
        self.tell(known);
    }

    fn tell(&self, known: &Known) {
        let Some(mut all) = known.others.clone() else {
            return;
        };
        for (agent, state) in Agent::ALL.into_iter().zip(known.states) {
            let (name, label) = match agent {
                Agent::Claude => ("Anthropic · subscription", "Claude Code"),
                Agent::Antigravity => ("Gemini · subscription", "Antigravity"),
            };
            let can = matches!(state, State::SignedIn | State::SignedOut);
            let oauth = can.then(|| json!({"label": label, "subscription": true}));
            all.push(json!({"id": agent.provider(), "name": name,
                "configured": state == State::SignedIn, "oauth": oauth,
                "install": state == State::Missing, "checking": state == State::Checking}));
        }
        let list = json!({"type": "providers", "providers": all});
        let _ = self.tx.try_send(list);
    }

    /// Does `request` when it is about one of these; whether it was.
    pub fn request(self: &Arc<Self>, request: &LoginRequest) -> Result<bool> {
        match request {
            LoginRequest::Login { provider, .. } => match Agent::of_provider(provider) {
                Some(agent) => self.start(agent, "--login")?,
                None => return Ok(false),
            },
            LoginRequest::Install { provider } => match Agent::of_provider(provider) {
                Some(agent) => self.start(agent, "--install")?,
                None => bail!("only Claude and Antigravity can be installed"),
            },
            LoginRequest::Logout { provider } => {
                if Agent::of_provider(provider).is_some() {
                    bail!("Sign out of it in its own program.");
                }
                return Ok(false);
            }
            LoginRequest::Cancel => return Ok(self.stop()),
            LoginRequest::Answer { .. } | LoginRequest::CancelPrompt { .. } => {
                let known = &mut self.known.lock().unwrap();
                let Some(running) = &mut known.running else {
                    return Ok(false);
                };
                writeln!(running.stdin, "{}", request.to_json())?;
            }
            LoginRequest::List => return Ok(false),
        }
        Ok(true)
    }

    fn start(self: &Arc<Self>, agent: Agent, what: &str) -> Result<()> {
        let known = &mut self.known.lock().unwrap();
        if known.running.is_some() {
            bail!("Finish or cancel the sign-in that is open first.");
        }
        let mut command = crate::command(agents::translator()?);
        command
            .args(["agent-rpc", agent.program(), what, "--harness"])
            .arg(&self.harness)
            .env("PATH", crate::child_path())
            .current_dir(std::env::temp_dir())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        #[cfg(unix)]
        std::os::unix::process::CommandExt::process_group(&mut command, 0);
        let mut child = command.spawn().context("failed to start the sign-in")?;
        crate::job::contain(&child);
        let stdin = child.stdin.take().context("sign-in stdin")?;
        let stdout = child.stdout.take().context("sign-in stdout")?;
        let child = Arc::new(Mutex::new(child));
        let stopped = Arc::new(AtomicBool::new(false));
        known.running = Some(Running {
            stdin,
            child: child.clone(),
            stopped: stopped.clone(),
        });
        let (this, install) = (self.clone(), what == "--install");
        std::thread::spawn(move || {
            let mut ended = false;
            read_lines(stdout, relay::LOGIN_LINE_LIMIT, |line| {
                let message = serde_json::from_slice::<Value>(line).unwrap_or_default();
                if stopped.load(Ordering::SeqCst) {
                    return false;
                }
                if parse_message(&message).is_some() {
                    ended = message["type"] == "done" || message["type"] == "error";
                    this.say(agent, install, &stopped, message);
                }
                !ended
            });
            if stopped.load(Ordering::SeqCst) {
                // Whoever stopped it waits for it.
                return;
            }
            if !ended {
                let why = json!({"type": "error", "message": "the sign-in stopped"});
                this.say(agent, install, &stopped, why);
            }
            let _ = child.lock().unwrap().wait();
        });
        Ok(())
    }

    /// Passes on what the one running says, with what its end changes, unless
    /// it was `stopped`.
    fn say(
        self: &Arc<Self>,
        agent: Agent,
        install: bool,
        stopped: &AtomicBool,
        mut message: Value,
    ) {
        let is_done = message["type"] == "done";
        let mut why = None;
        if is_done && install {
            // The installer may have added a folder to the PATH.
            crate::forget_cached();
            if !self.look(agent) {
                let program = agent.program();
                why = Some(format!(
                    "{program} was installed, but it isn't on your PATH."
                ));
            }
        } else if is_done {
            // A program can end well with nobody signed in.
            why = self.not_signed_in(agent);
        }
        let known = &mut self.known.lock().unwrap();
        if stopped.load(Ordering::SeqCst) {
            return;
        }
        if is_done && !install {
            known.states[agent as usize] = match why {
                Some(_) => State::SignedOut,
                None => State::SignedIn,
            };
        }
        if is_done || message["type"] == "error" {
            known.running = None;
        }
        if let Some(why) = why {
            message = json!({"type": "error", "message": why});
        }
        let _ = self.tx.try_send(message);
    }

    /// Why a sign-in to `agent` that ended well didn't sign in, when it didn't.
    fn not_signed_in(&self, agent: Agent) -> Option<String> {
        let name = match agent {
            Agent::Claude => "Claude",
            Agent::Antigravity => "Antigravity",
        };
        let program = crate::find_program(agent.program())?;
        let refused = agents::offered(agent, &program, &self.harness).err()?;
        Some(match refused.sign_in {
            true => {
                format!("{name}'s sign-in ended, but nobody is signed in yet. Try again.")
            }
            false => format!(
                "{name}'s sign-in ended, but it couldn't be checked: {}",
                refused.why
            ),
        })
    }

    /// Ends the one running, with all it started; whether there was one.
    pub fn stop(&self) -> bool {
        let Some(running) = self.known.lock().unwrap().running.take() else {
            return false;
        };
        running.stopped.store(true, Ordering::SeqCst);
        // It ends what it started when its input does.
        drop(running.stdin);
        std::thread::spawn(move || {
            let deadline = Instant::now() + GRACE;
            while matches!(running.child.lock().unwrap().try_wait(), Ok(None)) {
                if Instant::now() > deadline {
                    return crate::kill_tree(&mut running.child.lock().unwrap());
                }
                std::thread::sleep(Duration::from_millis(20));
            }
        });
        true
    }
}
