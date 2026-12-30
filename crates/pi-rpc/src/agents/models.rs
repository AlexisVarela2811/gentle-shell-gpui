//! `agent-rpc claude|agy --models --harness ROOT`: prints what the user's own
//! program offers, `{"models":[...]}` as `get_available_models` gives them, and
//! ends. When the program can't say it or nobody is signed in, it prints
//! `{"error":"..."}` instead, the same on stderr, and exits with 1. With nobody
//! signed in it also has `"signIn":true`, and the `command` that does it from a
//! terminal, which the apps from before could only show.
//!
//! The program starts as for a session, in an empty folder beside ROOT that
//! goes afterwards: no project's settings are there to read. Nothing is sent to
//! the model and no conversation stays.

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::mpsc::channel;
use std::time::{Duration, Instant};

use anyhow::{Context as _, Result, bail};
use serde_json::{Value, json};

use super::host::{self, Input};
use super::kept::Kept;
use super::log::Log;
use super::pi::Pi;
use super::{NotSignedIn, Options, agy, claude};
use crate::harness;
use crate::remote::relay::Agent;

const WAIT: Duration = Duration::from_secs(45);
/// How long [`offered`] gives it: more, as it starts another process.
const OFFERED_WAIT: Duration = Duration::from_secs(60);

pub(super) fn print(options: Options) -> Result<()> {
    let listed = list(options);
    let said = match &listed {
        Ok(models) => json!({"models": models}),
        Err(why) => {
            let mut refused = json!({"error": format!("{why:#}")});
            if let Some(why) = why.downcast_ref::<NotSignedIn>() {
                refused["signIn"] = true.into();
                refused["command"] = why.command.clone().into();
            }
            refused
        }
    };
    println!("{said}");
    listed.map(|_| ())
}

fn list(mut options: Options) -> Result<Vec<Value>> {
    let root = options.harness.clone();
    let root = root.context("There is nowhere to ask from")?;
    let folder = Kept::new(&root.with_file_name("models"))?;
    let is_agy = options.spec.kind == agy::SPEC.kind;
    if is_agy {
        // Where there is no keychain its login is a file in these folders.
        options.fill(harness::ready(&root, folder.dir())?);
    } else if !claude::signed_in(&options.program()?) {
        bail!(claude::not_signed_in());
    }
    // No tools, so it starts no MCP server for this.
    options.role_tools = Some(Vec::new());
    let work = folder.dir().join("work");
    std::fs::create_dir(&work)?;
    let (models, native) = ask(&options, &work)?;
    if is_agy && let Some(native) = native {
        agy::forget(&options, &native);
    }
    models
}

/// Why the models of an agent couldn't be heard.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Refused {
    pub why: String,
    /// Because nobody is signed in to it.
    pub sign_in: bool,
    pub command: Option<String>,
}

impl From<&str> for Refused {
    fn from(why: &str) -> Self {
        Self {
            why: why.into(),
            ..Self::default()
        }
    }
}

/// Asks `program`, which is `agent`, what it offers, through another process of
/// ours: only that one then holds the harness in `root`. Blocks until it says.
pub fn offered(agent: Agent, program: &Path, root: &Path) -> Result<Vec<Value>, Refused> {
    let translator = translator().map_err(|error| Refused::from(&*format!("{error:#}")))?;
    let mut command = crate::command(translator);
    command
        .args(["agent-rpc", agent.program(), "--models", "--harness"])
        .arg(root)
        .arg("--program")
        .arg(program)
        .current_dir(root.parent().unwrap_or(root))
        .envs([("PATH", crate::child_path())])
        .stdin(Stdio::null());
    let said = crate::output_within(&mut command, OFFERED_WAIT);
    let (_, said) = said.ok_or("it took too long")?;
    let said: Value = serde_json::from_str(&said).map_err(|_| "it did not say them")?;
    if let Some(why) = said["error"].as_str() {
        return Err(Refused {
            why: why.into(),
            sign_in: said["signIn"] == true,
            command: said["command"].as_str().map(String::from),
        });
    }
    let models = said["models"].as_array().cloned();
    models.ok_or_else(|| "it said something else".into())
}

/// The program whose `agent-rpc` this is: the app or the server that runs.
pub fn translator() -> Result<PathBuf> {
    #[cfg(debug_assertions)]
    if let Some(program) = std::env::var_os("GENTLE_SHELL_SERVER_TEST_TRANSLATOR") {
        return Ok(program.into());
    }
    let program = std::env::current_exe().context("could not find this server's own program")?;
    // Once an update replaced it, Linux says `<path> (deleted)`: the new one
    // is in that path.
    #[cfg(target_os = "linux")]
    if !program.exists() {
        use std::os::unix::ffi::{OsStrExt as _, OsStringExt as _};
        if let Some(path) = program.as_os_str().as_bytes().strip_suffix(b" (deleted)") {
            return Ok(std::ffi::OsString::from_vec(path.to_vec()).into());
        }
    }
    Ok(program)
}

/// What it offers, and its id of the conversation it opened to say it.
fn ask(options: &Options, work: &Path) -> Result<(Result<Vec<Value>>, Option<String>)> {
    let spec = options.spec;
    // Nothing is ever written in this one.
    let mut pi = Pi::new(Log::create(work, spec, work), spec.provider);
    pi.silent = true;
    let mut agent = (spec.new)(options.clone());
    let (input, inputs) = channel();
    let (child, mut link) = host::start(&mut *agent, &mut pi, work, 0, &input)?;
    agent.started(&mut pi, &mut link);
    let deadline = Instant::now() + WAIT;
    let mut listen = || {
        while pi.models.is_empty() {
            let left = deadline.saturating_duration_since(Instant::now());
            match inputs.recv_timeout(left) {
                Ok(Input::Agent { record, .. }) => {
                    agent.received(&record, &mut pi, &mut link)?;
                }
                Ok(Input::Ended { stderr, .. }) => bail!("{} ended: {stderr}", spec.name),
                Ok(_) => {}
                Err(_) => bail!("{} didn't say its models in time", spec.name),
            }
        }
        Ok(())
    };
    let listened = listen();
    host::stop(child, link);
    let models = pi.models.iter().map(|model| model.info(spec.provider));
    Ok((listened.map(|()| models.collect()), pi.log.native))
}
