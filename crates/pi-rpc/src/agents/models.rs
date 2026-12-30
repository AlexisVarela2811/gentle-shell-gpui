//! `agent-rpc claude|agy --models --harness ROOT`: prints what the user's own
//! program offers, `{"models":[...]}` as `get_available_models` gives them, and
//! ends. When the program can't say it or nobody is signed in, it prints
//! `{"error":"..."}` instead, the same on stderr, and exits with 1.
//!
//! The program starts as for a session, in an empty folder beside ROOT that
//! goes afterwards: no project's settings are there to read. Nothing is sent to
//! the model and no conversation stays.

use std::path::Path;
use std::sync::mpsc::channel;
use std::time::{Duration, Instant};

use anyhow::{Context as _, Result, bail};
use serde_json::{Value, json};

use super::host::{self, Input};
use super::kept::Kept;
use super::log::Log;
use super::pi::Pi;
use super::{Options, agy, claude};
use crate::harness;

const WAIT: Duration = Duration::from_secs(45);

pub(super) fn print(options: Options) -> Result<()> {
    let listed = list(options);
    let said = match &listed {
        Ok(models) => json!({"models": models}),
        Err(why) => json!({"error": format!("{why:#}")}),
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
        bail!("Claude isn't signed in: run `claude auth login` in a terminal");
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
