//! The commands the user runs with `!`, as Gentle Shell runs them (Pi's
//! `bash`): in the session's folder, with the same shell. Pi decides what is
//! kept of the output (`core/bash-executor.js`).

use std::io::{Read as _, Write as _};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{Receiver, RecvTimeoutError, SyncSender, sync_channel};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use anyhow::Context as _;
use serde_json::{Value, json};

use super::{pi, trust, uuid};

/// The most that is kept of an output: its end.
const MAX_BYTES: usize = 50 * 1024;
const MAX_LINES: usize = 2000;
/// How long the output can be quiet once the command ended: what it left
/// running can hold it open.
const QUIET: Duration = Duration::from_millis(100);

/// Bash for Windows gets the command in this variable, and runs it without it.
const COMMAND: &str = "PI_BASH_COMMAND";
const RUN_COMMAND: &str = r#": "${PI_BASH_COMMAND?pi: the command was not passed in PI_BASH_COMMAND}"; eval -- "unset PI_BASH_COMMAND; $PI_BASH_COMMAND""#;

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
        let (mut shell, input) = shell_command(&command)?;
        shell
            .current_dir(cwd)
            .stdin(if input.is_some() {
                Stdio::piped()
            } else {
                Stdio::null()
            })
            .stdout(writer.try_clone()?)
            .stderr(writer);
        #[cfg(unix)]
        std::os::unix::process::CommandExt::process_group(&mut shell, 0);
        let mut child = shell.spawn().context("Couldn't start your shell")?;
        crate::contain(&child);
        // Stays open when the command ends by itself: what it left running
        // goes on until we end.
        #[cfg(windows)]
        let mut job = std::mem::ManuallyDrop::new(crate::whole_job(&child).ok());
        let kill = move |child: &mut Child| {
            crate::kill_tree(child);
            // It doesn't find what Git Bash started.
            #[cfg(windows)]
            drop(job.take());
        };
        // It has our ends of the pipe.
        drop(shell);
        if let Some((input, mut stdin)) = input.zip(child.stdin.take()) {
            std::thread::spawn(move || stdin.write_all(input.as_bytes()));
        }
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
            let result = follow(child, kill, &inputs, &id);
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

/// The shell that runs `command`, chosen and told as Pi does
/// (`utils/shell.js`), and what it reads from its input, if anything.
fn shell_command(command: &str) -> anyhow::Result<(Command, Option<String>)> {
    let agent = crate::resolve_homes().agent;
    // The user's own: a project's could run something else.
    let settings = trust::settings(&agent).unwrap_or_default();
    let set = |key: &str| settings[key].as_str().filter(|value| !value.is_empty());
    let command = match set("shellCommandPrefix") {
        Some(prefix) => format!("{prefix}\n{command}"),
        None => command.into(),
    };
    let bash = match set("shellPath") {
        Some(path) => chosen(path)?,
        None => bash()?,
    };
    let mut shell = crate::command(&bash);
    // Gentle Shell's own programs.
    let bin = agent.join("bin");
    let path = std::env::var_os("PATH").unwrap_or_default();
    let mut dirs: Vec<_> = std::env::split_paths(&path)
        .filter(|dir| !dir.as_os_str().is_empty())
        .collect();
    if !dirs.contains(&bin) {
        dirs.insert(0, bin);
        shell.env("PATH", std::env::join_paths(dirs)?);
    }
    if cfg!(windows) {
        let place = bash.to_string_lossy().to_lowercase().replace('/', "\\");
        let root = std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".into());
        let root = root.to_lowercase();
        if ["system32", "sysnative"]
            .map(|dir| format!(r"{root}\{dir}\bash.exe"))
            .contains(&place)
        {
            // The one that starts WSL, which gets no variables of ours.
            shell.arg("-s");
            return Ok((shell, Some(command)));
        }
        let mut names = place.rsplit('\\');
        if matches!(names.next(), Some("bash" | "bash.exe")) && names.all(|it| it != "windowsapps")
        {
            // It would cut a long command in its arguments, without a word.
            shell.env(COMMAND, command).args(["-c", RUN_COMMAND]);
            return Ok((shell, None));
        }
    }
    shell.args(["-c", &command]);
    Ok((shell, None))
}

/// The `shellPath` of the user's settings.
fn chosen(path: &str) -> anyhow::Result<PathBuf> {
    let home = path.strip_prefix('~').filter(|rest| {
        rest.is_empty() || rest.starts_with('/') || cfg!(windows) && rest.starts_with('\\')
    });
    let shell = match home {
        Some(rest) => crate::home::home_dir().join(rest.trim_start_matches(['/', '\\'])),
        None => path.into(),
    };
    anyhow::ensure!(
        shell.exists(),
        "Custom shell path not found: {}",
        shell.display()
    );
    Ok(shell)
}

pub(crate) fn bash() -> anyhow::Result<PathBuf> {
    if !cfg!(windows) {
        let usual = PathBuf::from("/bin/bash");
        let found = Some(usual).filter(|bash| bash.exists());
        return Ok(found
            .or_else(|| which::which("bash").ok())
            .unwrap_or_else(|| "sh".into()));
    }
    let folders = ["ProgramFiles", "ProgramFiles(x86)"]
        .into_iter()
        .filter_map(std::env::var_os);
    let usual: Vec<_> = folders
        .map(|dir| Path::new(&dir).join(r"Git\bin\bash.exe"))
        .collect();
    let found = usual.iter().find(|bash| bash.exists()).cloned();
    // The last can be the one that starts WSL.
    let found = found
        .or_else(bash_of_git)
        .or_else(|| which::which("bash.exe").ok());
    let looked = || {
        let usual: String = usual
            .iter()
            .map(|bash| format!("  {}\n", bash.display()))
            .collect();
        anyhow::anyhow!(
            "No bash shell found. Options:\n  \
             1. Install Git for Windows: https://git-scm.com/download/win\n  \
             2. Add your bash to PATH (Cygwin, MSYS2, etc.)\n  \
             3. Set shellPath in settings.json\n\n\
             Searched Git Bash in:\n{usual}  \
             the Git for Windows installation of git.exe on PATH"
        )
    };
    found.ok_or_else(looked)
}

/// Git Bash of the git on the PATH, which says where it is: its launcher, as
/// the shell itself doesn't find `ls`.
fn bash_of_git() -> Option<PathBuf> {
    let mut git = crate::command(which::which("git.exe").ok()?);
    git.args(["var", "GIT_SHELL_PATH"]);
    let (_, said) = crate::output_within(&mut git, Duration::from_secs(5)).filter(|(ok, _)| *ok)?;
    let shell = Path::new(said.trim());
    let root = shell.ancestors().nth(3);
    let bash = root.filter(|_| shell.ends_with("usr/bin/sh.exe"))?;
    Some(bash.join(r"bin\bash.exe")).filter(|bash| bash.exists())
}

/// Tells what the command `id` says until it ends or is stopped with `kill`.
fn follow(
    mut child: Child,
    mut kill: impl FnMut(&mut Child),
    inputs: &Receiver<Said>,
    id: &Value,
) -> Value {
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
                kill(&mut child);
            }
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => {
                open = false;
                kill(&mut child);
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
