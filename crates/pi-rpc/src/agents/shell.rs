//! The commands the user runs with `!`, as Gentle Shell runs them (Pi's
//! `bash`): in the session's folder, with the user's shell. Pi decides what is
//! kept of the output (`core/bash-executor.js`).

use std::io::{Read as _, Write as _};
use std::path::{Path, PathBuf};
use std::process::{Child, Stdio};
use std::sync::mpsc::{Receiver, RecvTimeoutError, SyncSender, sync_channel};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use anyhow::Context as _;
use serde_json::{Value, json};

use super::{pi, uuid};

/// The most that is kept of an output: its end.
const MAX_BYTES: usize = 50 * 1024;
const MAX_LINES: usize = 2000;
/// How long the output can be quiet once the command ended: what it left
/// running can hold it open.
const QUIET: Duration = Duration::from_millis(100);

/// A command that runs.
pub(super) struct Shell {
    pub number: u32,
    pub command: String,
    /// The agent isn't told of it.
    pub hidden: bool,
    said: SyncSender<Said>,
    thread: JoinHandle<Value>,
}

enum Said {
    Bytes(Vec<u8>),
    /// Nobody can write to the output any more.
    End,
    Stop,
}

impl Shell {
    /// Runs the command in `request`, which has the id `id`; `ended` is called when it has.
    pub fn start(
        request: &Value,
        id: Value,
        cwd: &Path,
        number: u32,
        ended: impl FnOnce() + Send + 'static,
    ) -> anyhow::Result<Self> {
        let command = request["command"].as_str().unwrap_or_default().to_string();
        // One pipe for both, so that what it says keeps its order.
        let (mut output, writer) = std::io::pipe()?;
        let mut shell = shell_command(&command);
        shell
            .current_dir(cwd)
            .stdin(Stdio::null())
            .stdout(writer.try_clone()?)
            .stderr(writer);
        #[cfg(unix)]
        std::os::unix::process::CommandExt::process_group(&mut shell, 0);
        let child = shell.spawn().context("Couldn't start your shell")?;
        crate::contain(&child);
        // It has our ends of the pipe.
        drop(shell);
        let (said, inputs) = sync_channel(16);
        let sender = said.clone();
        std::thread::spawn(move || {
            let mut buffer = [0; 8192];
            while let Ok(count @ 1..) = output.read(&mut buffer) {
                if sender.send(Said::Bytes(buffer[..count].into())).is_err() {
                    return;
                }
            }
            let _ = sender.send(Said::End);
        });
        let thread = std::thread::spawn(move || {
            let result = follow(child, &inputs, &id);
            ended();
            result
        });
        Ok(Self {
            number,
            command,
            hidden: request["excludeFromContext"] == true,
            said,
            thread,
        })
    }

    pub fn stop(&self) {
        // One that ended doesn't listen.
        let _ = self.said.send(Said::Stop);
    }

    /// Waits for its end: Pi's result.
    pub fn result(self) -> Value {
        self.thread.join().unwrap_or_default()
    }
}

/// Where the user's shell takes `command` as if they had written it.
fn shell_command(command: &str) -> std::process::Command {
    let program = crate::user_shell();
    let mut shell = crate::command(&program);
    #[cfg(windows)]
    if Path::new(&program)
        .file_stem()
        .is_some_and(|name| name.eq_ignore_ascii_case("cmd"))
    {
        // Its own quoting isn't the one of other programs.
        let line = format!("/D /S /C \"{command}\"");
        std::os::windows::process::CommandExt::raw_arg(&mut shell, line);
        return shell;
    }
    shell.args([if cfg!(windows) { "-Command" } else { "-c" }, command]);
    shell
}

/// Tells what the command `id` says until it ends or is stopped.
fn follow(mut child: Child, inputs: &Receiver<Said>, id: &Value) -> Value {
    let mut output = Output::default();
    let mut cancelled = false;
    let mut open = true;
    // Since when it can be over.
    let mut quiet: Option<Instant> = None;
    loop {
        if quiet.is_none() && !matches!(child.try_wait(), Ok(None)) {
            quiet = Some(Instant::now());
        }
        if quiet.is_some_and(|since| !open || since.elapsed() >= QUIET) {
            break;
        }
        match inputs.recv_timeout(Duration::from_millis(20)) {
            Ok(Said::Bytes(bytes)) => {
                let text = output.take(&bytes);
                if !text.is_empty() {
                    let record = json!({"type": "bash_execution_update", "id": id, "delta": text});
                    // The host sees it when nobody reads.
                    let _ = pi::write(&record);
                }
                // What a stopped one left can talk for ever.
                quiet = quiet.map(|since| if cancelled { since } else { Instant::now() });
            }
            Ok(Said::End) => open = false,
            Ok(Said::Stop) => {
                cancelled = true;
                crate::kill_tree(&mut child);
            }
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => {
                open = false;
                crate::kill_tree(&mut child);
            }
        }
    }
    let code = child.wait().ok().and_then(|status| status.code());
    output.result(code.filter(|_| !cancelled), cancelled)
}

/// What a command said, as text.
#[derive(Default)]
struct Output {
    /// A letter that isn't whole yet.
    partial: Vec<u8>,
    escape: Escape,
    /// The end of it: more than what is shown.
    kept: String,
    /// All of it, once it is too long to show.
    file: Option<Result<(PathBuf, std::fs::File), String>>,
}

/// Where in an escape sequence of a terminal it is.
#[derive(Default)]
enum Escape {
    #[default]
    None,
    Start,
    Control,
    /// Up to the end of the line, at most.
    Text,
}

impl Output {
    /// Adds `bytes`; the text in them, without what is only for a terminal.
    fn take(&mut self, bytes: &[u8]) -> String {
        self.partial.extend(bytes);
        let whole = self.partial.len() - unfinished(&self.partial);
        let rest = self.partial.split_off(whole);
        let whole = std::mem::replace(&mut self.partial, rest);
        let mut text = String::new();
        for c in String::from_utf8_lossy(&whole).chars() {
            self.escape = match (&self.escape, c) {
                (Escape::None | Escape::Text, '\x1b') => Escape::Start,
                (Escape::None | Escape::Text, '\n') => {
                    text.push(c);
                    Escape::None
                }
                (Escape::None, _) => {
                    if c == '\t' || !c.is_control() {
                        text.push(c);
                    }
                    Escape::None
                }
                (Escape::Start, '[') => Escape::Control,
                (Escape::Start, ']' | 'P' | 'X' | '^' | '_') => Escape::Text,
                (Escape::Start, ' '..='/') => Escape::Start,
                (Escape::Control, ' '..='?') => Escape::Control,
                (Escape::Text, '\x07') | (Escape::Start | Escape::Control, _) => Escape::None,
                (Escape::Text, _) => Escape::Text,
            };
        }
        self.keep(&text);
        text
    }

    fn keep(&mut self, text: &str) {
        self.kept += text;
        if self.file.is_some() {
            self.save(text);
        } else if self.kept.len() > MAX_BYTES {
            self.save_all();
        }
        if self.kept.len() > 4 * MAX_BYTES {
            let from = letter_at(&self.kept, self.kept.len() - 2 * MAX_BYTES);
            self.kept.drain(..from);
        }
    }

    /// Opens the file, with what there is.
    fn save_all(&mut self) {
        let path = std::env::temp_dir().join(format!("pi-bash-{}.log", uuid()));
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
        let file = options.open(&path).map_err(|error| error.to_string());
        self.file = Some(file.map(|file| (path, file)));
        let kept = std::mem::take(&mut self.kept);
        self.save(&kept);
        self.kept = kept;
    }

    fn save(&mut self, text: &str) {
        if let Some(Ok((_, file))) = &mut self.file
            && let Err(error) = file.write_all(text.as_bytes())
        {
            self.file = Some(Err(error.to_string()));
        }
    }

    fn result(mut self, code: Option<i32>, cancelled: bool) -> Value {
        let shown = last(&self.kept);
        let truncated = shown.is_some();
        let output = shown.unwrap_or(&self.kept).to_string();
        if truncated && self.file.is_none() {
            self.save_all();
        }
        let mut result = json!({"output": output, "cancelled": cancelled, "truncated": truncated});
        if let Some(code) = code {
            result["exitCode"] = json!(code);
        }
        match self.file {
            Some(Ok((path, _))) => result["fullOutputPath"] = json!(path),
            Some(Err(error)) => result["fullOutputError"] = json!(error),
            None => {}
        }
        result
    }
}

/// How many bytes at the end of `bytes` begin a letter and don't end it.
fn unfinished(bytes: &[u8]) -> usize {
    let last = bytes.iter().rev().take(3).enumerate();
    for (at, byte) in last {
        let length = match byte {
            0x80..=0xbf => continue,
            0xc0..=0xdf => 2,
            0xe0..=0xef => 3,
            0xf0..=0xf7 => 4,
            _ => 1,
        };
        return if at + 1 < length { at + 1 } else { 0 };
    }
    0
}

/// The first place in `text` from `at` on where a letter begins.
fn letter_at(text: &str, at: usize) -> usize {
    let mut places = at..=text.len();
    places
        .find(|at| text.is_char_boundary(*at))
        .unwrap_or(text.len())
}

/// The last lines of `text` that Pi shows, when it is too long: whole ones,
/// or the end of one that is too long by itself.
fn last(text: &str) -> Option<&str> {
    let body = text.strip_suffix('\n').unwrap_or(text);
    if text.len() <= MAX_BYTES && body.split('\n').count() <= MAX_LINES {
        return None;
    }
    let mut from = body.len();
    let mut end = body.len();
    for line in body.rsplit('\n').take(MAX_LINES) {
        let start = end - line.len();
        if body.len() - start > MAX_BYTES {
            if body[from..].trim().is_empty() {
                from = letter_at(body, body.len() - MAX_BYTES);
            }
            break;
        }
        from = start;
        end = start.saturating_sub(1);
    }
    Some(&body[from..])
}
