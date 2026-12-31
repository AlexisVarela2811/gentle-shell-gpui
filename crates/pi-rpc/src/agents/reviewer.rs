//! The reviews of a Gentle Shell session whose model is of the user's own
//! Claude, which `engine` runs for the session's extension. gentle-pi gives
//! the whole prompt and takes the text: each review is one `claude` that can do
//! nothing but answer, started as gentle-ai starts its own reviewer
//! ([`claude::reviewer`]), in an empty folder that goes afterwards.

use std::collections::BTreeSet;
use std::io::{BufRead as _, BufReader, Write as _};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use anyhow::{Context as _, Result};
use serde_json::{Value, json};

use super::host::GRACE;
use super::kept::Kept;
use super::{AGENTS, Options, claude, pi};
use crate::StderrTail;

const FAILED: i64 = -32000;

/// How long it says nothing until we look whether it is still there.
const QUIET: Duration = Duration::from_millis(500);

/// The ones at work.
pub(super) struct Reviews {
    /// Where each has its folder.
    dir: PathBuf,
    running: Vec<Review>,
}

struct Review {
    /// Of the request that waits for it.
    id: Value,
    said: Sender<Said>,
    thread: JoinHandle<()>,
}

enum Said {
    /// A line of claude's.
    Line(Vec<u8>),
    /// It says nothing more.
    End,
    /// Nobody waits for it.
    Stop,
}

/// Why there is no review: for the user, and claude's word for it.
struct Failure {
    why: String,
    reason: Option<String>,
}

impl Reviews {
    pub fn new(sessions: &Path) -> Self {
        Self {
            dir: sessions.with_file_name("reviews"),
            running: Vec::new(),
        }
    }

    /// Starts the review that `request` asks for, which answers by itself.
    pub fn start(&mut self, request: &Value) {
        self.running.retain(|review| !review.thread.is_finished());
        let (said, inputs) = channel();
        let (id, params) = (request["id"].clone(), request["params"].clone());
        let (dir, sender) = (self.dir.clone(), said.clone());
        let thread = std::thread::spawn({
            let id = id.clone();
            move || {
                let answer = match review(&params, &dir, sender, &inputs) {
                    Ok(None) => return,
                    Ok(Some(Ok(result))) => json!({"result": result}),
                    Ok(Some(Err(Failure { why, reason }))) => {
                        json!({"error": {"code": FAILED, "message": why, "data": reason}})
                    }
                    Err(error) => {
                        json!({"error": {"code": FAILED, "message": format!("{error:#}")}})
                    }
                };
                let mut record = json!({"jsonrpc": "2.0", "id": id});
                for (key, value) in answer.as_object().into_iter().flatten() {
                    record[key] = value.clone();
                }
                // The engine sees it when nobody reads.
                let _ = pi::write(&record);
            }
        });
        self.running.push(Review { id, said, thread });
    }

    /// Nobody waits for the request `id`, if it is of a review.
    pub fn stop(&self, id: &Value) {
        for review in self.running.iter().filter(|review| review.id == *id) {
            // One that ended doesn't listen.
            let _ = review.said.send(Said::Stop);
        }
    }

    /// Ends them all, with what they started.
    pub fn end(self) {
        for review in &self.running {
            let _ = review.said.send(Said::Stop);
        }
        for review in self.running {
            let _ = review.thread.join();
        }
    }
}

/// Runs one until it answers; none when it was stopped.
fn review(
    params: &Value,
    dir: &Path,
    said: Sender<Said>,
    inputs: &Receiver<Said>,
) -> Result<Option<Result<Value, Failure>>> {
    let text = |key: &str| params[key].as_str();
    let needs = |key: &'static str| text(key).with_context(|| format!("A review needs its {key}"));
    let (model, system) = (needs("model")?, needs("system")?);
    let prompt = needs("prompt")?.to_string();
    let program = Options::new(&claude::SPEC).program()?;
    let folder = Kept::new(dir)?;
    let work = folder.dir().join("work");
    std::fs::create_dir(&work)?;
    let mut command = claude::reviewer(&program, &work, system, model, text("effort"));
    command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    // What it starts ends with it.
    #[cfg(unix)]
    std::os::unix::process::CommandExt::process_group(&mut command, 0);
    let mut child = command
        .spawn()
        .with_context(|| format!("Couldn't start {}", program.display()))?;
    crate::contain(&child);
    #[cfg(windows)]
    let job = crate::whole_job(&child).ok();
    let (stdin, stdout, stderr) = (child.stdin.take(), child.stdout.take(), child.stderr.take());
    // Nobody waits for these three: what claude left in a group of its own can
    // keep its output open for as long as it lives.
    std::thread::spawn(move || {
        // One that ended says why itself.
        let _ = stdin.map(|mut stdin| stdin.write_all(prompt.as_bytes()));
    });
    std::thread::spawn(move || {
        let lines = stdout.map(|out| BufReader::new(out).split(b'\n'));
        for line in lines.into_iter().flatten().map_while(Result::ok) {
            if said.send(Said::Line(line)).is_err() {
                return;
            }
        }
        let _ = said.send(Said::End);
    });
    let (complained, errors) = channel();
    std::thread::spawn(move || {
        let mut tail = StderrTail::new();
        let lines = stderr.map(|errors| BufReader::new(errors).split(b'\n'));
        for line in lines.into_iter().flatten().map_while(Result::ok) {
            tail.push(&String::from_utf8_lossy(&line));
        }
        let _ = complained.send(tail.lines().join("\n"));
    });

    let mut told = 0;
    let mut reason = None;
    let mut stopped = false;
    let result = loop {
        let line = match inputs.recv_timeout(QUIET) {
            Ok(Said::Line(line)) => line,
            // It may be gone without closing its output.
            Err(RecvTimeoutError::Timeout) if matches!(child.try_wait(), Ok(None)) => continue,
            Ok(Said::End) | Err(_) => break None,
            Ok(Said::Stop) => {
                stopped = true;
                break None;
            }
        };
        let record: Value = serde_json::from_slice(&line).unwrap_or_default();
        match record["type"].as_str() {
            Some("stream_event") => {
                let delta = &record["event"]["delta"];
                for kind in ["text", "thinking"] {
                    if let Some(piece) = delta[kind].as_str() {
                        told += 1;
                        progress(&params["_meta"]["progressToken"], told, kind, piece);
                    }
                }
            }
            Some("assistant") => {
                if let Some(error) = record["error"].as_str() {
                    reason = Some(error.to_string());
                }
            }
            Some("result") => break Some(record),
            _ => {}
        }
    };
    if stopped {
        crate::stop_tree(&mut child, GRACE);
    } else {
        // It may still write its login.
        let deadline = Instant::now() + GRACE;
        while Instant::now() < deadline && matches!(child.try_wait(), Ok(None)) {
            std::thread::sleep(Duration::from_millis(20));
        }
        crate::kill_tree(&mut child);
    }
    #[cfg(windows)]
    drop(job);
    if stopped {
        return Ok(None);
    }
    Ok(Some(match result {
        Some(result) => outcome(&result, reason),
        None => {
            let stderr = errors.recv_timeout(GRACE).unwrap_or_default();
            let why = Some(&*stderr).filter(|why| !why.is_empty());
            let why = format!("Claude ended: {}", why.unwrap_or("no reason given"));
            Err(Failure { why, reason })
        }
    }))
}

/// What `result`, claude's last word, says.
fn outcome(result: &Value, reason: Option<String>) -> Result<Value, Failure> {
    let text = result["result"].as_str();
    if let Some(text) = text.filter(|_| result["is_error"] == false) {
        let used = claude::usage(&result["usage"]);
        return Ok(
            json!({"text": text, "cost": result["total_cost_usd"], "usage": {
            "input": used.input, "output": used.output,
            "cacheRead": used.cache_read, "cacheWrite": used.cache_write}}),
        );
    }
    let errors = result["errors"].as_array().into_iter().flatten();
    let errors: Vec<_> = errors.filter_map(Value::as_str).collect();
    let mut why = match text {
        Some(text) if errors.is_empty() => text.to_string(),
        _ => errors.join("\n"),
    };
    if why.is_empty() {
        why = "Claude failed".into();
    }
    if claude::needs_login(&why) {
        why = "Claude isn't signed in. The user has to sign in to it in the app.".into();
    }
    Err(Failure { why, reason })
}

/// Tells a `piece` of what it says or thinks.
fn progress(token: &Value, told: u64, kind: &str, piece: &str) {
    let params = json!({"progressToken": token, "progress": told, "kind": kind, "message": piece});
    let _ = pi::write(
        &json!({"jsonrpc": "2.0", "method": "notifications/progress",
        "params": params}),
    );
}

/// Every model of Claude and Antigravity, as `provider/id`, in `given` and in
/// Gentle Shell's own files in `config` from which it takes the model of a
/// review: profiles, the routing of all sessions and what to try next.
pub(super) fn models(given: &Value, config: &Path) -> BTreeSet<String> {
    let mut found = BTreeSet::new();
    named(given, &mut found);
    for file in ["profiles.json", "models.json", "profile-fallbacks.json"] {
        let read = std::fs::read(config.join(file)).unwrap_or_default();
        named(
            &serde_json::from_slice(&read).unwrap_or_default(),
            &mut found,
        );
    }
    found
}

fn named(value: &Value, found: &mut BTreeSet<String>) {
    match value {
        Value::String(text) => {
            let model = text.split_once('/').filter(|(_, id)| !id.is_empty());
            let is_theirs = |provider| AGENTS.iter().any(|spec| spec.provider == provider);
            if model.is_some_and(|(provider, _)| is_theirs(provider)) {
                found.insert(text.clone());
            }
        }
        Value::Array(items) => items.iter().for_each(|item| named(item, found)),
        Value::Object(fields) => fields.values().for_each(|field| named(field, found)),
        _ => {}
    }
}
