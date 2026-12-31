//! `agent-rpc claude|agy --login --harness ROOT`: signs in to the user's own
//! program with its own sign-in, and `--install` gets that program with its
//! maker's command. Both speak as the sign-in helper does (`login-helper.mjs`):
//! JSON lines of [`crate::LoginMessage`] out, and `response`, `cancel_prompt`
//! and `cancel` in. They exit with 1 when it couldn't be done.
//!
//! The program keeps its own login, which is never read here. It only gets
//! pipes, so what is known of it is what it writes: the page to sign in, and
//! that it exits with 0 once somebody did. The code it may need goes to its
//! stdin and nowhere else.

use std::fs::{File, TryLockError};
use std::io::{BufRead as _, Read, Write as _};
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, Sender, SyncSender, channel, sync_channel};
use std::time::{Duration, Instant, SystemTime};

use anyhow::{Context as _, Result, anyhow, bail};
use gentle_core::agent_help;
use serde_json::{Value, json};

use super::pi::write as say;
use super::{Options, Spec, agy, claude};
use crate::harness;

/// Quiet for this long, it waits for something.
const QUIET: Duration = Duration::from_millis(200);

/// Quiet for this long, an address nothing follows is whole.
const WHOLE: Duration = Duration::from_secs(1);

/// The longest code it is given, and how much of what it said is kept.
const LONGEST_CODE: usize = 8 * 1024;
const KEPT: usize = 64 * 1024;

/// How long one that was just cancelled can take to let go.
const LETS_GO: Duration = Duration::from_secs(2);

enum Heard {
    /// Of its stdout or its stderr, by its place in `said`.
    Program(usize, Vec<u8>),
    Asked(Value),
    /// To look at `Running::left`.
    Left,
}

pub(super) fn run(options: Options) -> Result<()> {
    let provider = options.spec.provider;
    let ended = sign_in_or_install(options);
    say(&match &ended {
        Ok(()) => json!({"type": "done", "provider": provider}),
        Err(why) => json!({"type": "error", "message": format!("{why:#}")}),
    })?;
    ended
}

fn sign_in_or_install(mut options: Options) -> Result<()> {
    let spec = options.spec;
    let root = options.harness.clone();
    let root = root.context("There is nowhere to do it from")?;
    let turn = turn(&root, spec)?;
    let command = if options.install {
        installer(spec)?
    } else {
        let mut command = crate::command(options.program()?);
        if spec.kind == agy::SPEC.kind {
            options.fill(harness::ready(&root, &root)?);
            command.args(["acp", "--login"]);
            for (name, value) in agy::folders(&options) {
                command.arg(name).arg(value);
            }
        } else {
            command.args(claude::LOGIN);
        }
        // The app opens the page, on the person's computer. Nothing stops
        // Windows' programs: there they say that they `opened` it.
        #[cfg(unix)]
        command
            .env("BROWSER", "true")
            .env("PATH", opens_nothing(&root)?);
        command
    };
    Running::start(command, &root, spec, options.install)?.follow()?;
    // For a server that asked before: see `changed`.
    let _ = turn.set_modified(SystemTime::now());
    Ok(())
}

/// The PATH with an `xdg-open` that does nothing ahead of the desktop's, which
/// may not look at BROWSER (Omarchy's opened the page a second time).
#[cfg(unix)]
fn opens_nothing(root: &Path) -> Result<std::ffi::OsString> {
    use std::os::unix::fs::OpenOptionsExt as _;
    let dir = root.join("opens-nothing");
    let opener = dir.join("xdg-open");
    let wrote = std::fs::create_dir_all(&dir).and_then(|()| {
        let mut file = File::options();
        let file = file.create(true).truncate(true).write(true).mode(0o755);
        file.open(&opener)?.write_all(b"#!/bin/sh\n")
    });
    wrote.with_context(|| format!("Couldn't write {}", opener.display()))?;
    let path = std::env::var_os("PATH").unwrap_or_default();
    let folders = std::iter::once(dir).chain(std::env::split_paths(&path));
    Ok(std::env::join_paths(folders)?)
}

/// When somebody last signed in to `program`, or installed it, from here:
/// what was heard of it before isn't so any more.
pub fn changed(root: &Path, program: &str) -> Option<SystemTime> {
    let file = std::fs::metadata(root.join(format!("login-{program}")));
    file.ok()?.modified().ok()
}

/// One at a time for each program of this computer: held until it is dropped,
/// or the process ends.
fn turn(root: &Path, spec: &Spec) -> Result<File> {
    std::fs::create_dir_all(root).with_context(|| format!("Couldn't create {}", root.display()))?;
    let path = root.join(format!("login-{}", spec.program));
    let mut file = File::options();
    let file = file.create(true).truncate(false).write(true).open(&path);
    let file = file.with_context(|| format!("Couldn't open {}", path.display()))?;
    let deadline = Instant::now() + LETS_GO;
    // Where files can't be locked nobody is taken for busy.
    while let Err(TryLockError::WouldBlock) = file.try_lock() {
        if Instant::now() > deadline {
            bail!(
                "Somebody is already signing in to {} on this computer, or installing it. \
                 Finish that first, or cancel it.",
                spec.name
            );
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    Ok(file)
}

fn installer(spec: &Spec) -> Result<Command> {
    let line = agent_help::install_command(spec.program, std::env::consts::OS);
    let line = line.with_context(|| format!("{} has no installer for this system", spec.name))?;
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt as _;
        let mut command = crate::command("cmd");
        command.arg("/C").raw_arg(line);
        Ok(command)
    }
    #[cfg(not(windows))]
    {
        let mut command = crate::command("bash");
        // Or a script that couldn't be fetched would be one that does nothing.
        command.args(["-c", &format!("set -o pipefail; {line}")]);
        Ok(command)
    }
}

struct Running {
    child: Child,
    /// Ends it if we are killed: on Windows its job does.
    #[cfg(unix)]
    guard: Child,
    /// To its stdin, which it may not be reading.
    codes_in: Sender<String>,
    heard: Receiver<Heard>,
    /// It was cancelled, or whoever started us left: known at once, whatever
    /// there is to hear before.
    left: Arc<AtomicBool>,
    /// When it last wrote.
    wrote_at: Instant,
    spec: &'static Spec,
    install: bool,
    /// What it wrote to its stdout and to its stderr. An installer's only
    /// from the line that shows next.
    said: [String; 2],
    /// Its last line, of an installer.
    last: Option<String>,
    has_page: bool,
    /// The question for the code that is open, and the last one there was.
    prompt: Option<u64>,
    prompts: u64,
    codes: Vec<String>,
}

impl Running {
    fn start(mut command: Command, cwd: &Path, spec: &'static Spec, install: bool) -> Result<Self> {
        command
            // No project's: its settings could change how it signs in.
            .current_dir(cwd)
            .stdin(if install {
                Stdio::null()
            } else {
                Stdio::piped()
            })
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        // Its own group, to end all it starts.
        #[cfg(unix)]
        std::os::unix::process::CommandExt::process_group(&mut command, 0);
        let mut child = command
            .spawn()
            .with_context(|| format!("Couldn't start {}", command.get_program().display()))?;
        crate::contain(&child);
        #[cfg(unix)]
        let guard = match guard(&child) {
            Ok(guard) => guard,
            Err(error) => {
                crate::kill_tree(&mut child);
                return Err(error).context("Couldn't start sh");
            }
        };
        let (codes_in, codes) = channel::<String>();
        if let Some(mut stdin) = child.stdin.take() {
            std::thread::spawn(move || {
                for code in codes {
                    // One that ended meanwhile says why itself.
                    let _ = writeln!(stdin, "{code}");
                }
            });
        }
        // Few wait: one that writes faster than it is read has to wait too.
        let (tell, heard) = sync_channel(16);
        if let Some(stdout) = child.stdout.take() {
            read(0, stdout, tell.clone());
        }
        if let Some(stderr) = child.stderr.take() {
            read(1, stderr, tell.clone());
        }
        let left = Arc::new(AtomicBool::new(false));
        let leaves = left.clone();
        std::thread::spawn(move || {
            for line in std::io::stdin().lock().split(b'\n').map_while(Result::ok) {
                let asked: Value = serde_json::from_slice(&line).unwrap_or_default();
                if matches!(asked["type"].as_str(), Some("cancel" | "cancel_prompt")) {
                    break;
                }
                let _ = tell.send(Heard::Asked(asked));
            }
            leaves.store(true, Ordering::SeqCst);
            let _ = tell.send(Heard::Left);
        });
        Ok(Self {
            child,
            #[cfg(unix)]
            guard,
            codes_in,
            heard,
            left,
            wrote_at: Instant::now(),
            spec,
            install,
            said: Default::default(),
            last: None,
            has_page: false,
            prompt: None,
            prompts: 0,
            codes: Vec::new(),
        })
    }

    /// Until it ends, or is told to.
    fn follow(mut self) -> Result<()> {
        let followed = self.listen();
        if followed.is_err() {
            crate::kill_tree(&mut self.child);
        }
        #[cfg(unix)]
        crate::kill_tree(&mut self.guard);
        followed
    }

    fn listen(&mut self) -> Result<()> {
        loop {
            let heard = self.heard.recv_timeout(QUIET);
            if self.left.load(Ordering::SeqCst) {
                bail!("It was cancelled");
            }
            match heard {
                Ok(Heard::Program(at, bytes)) => {
                    self.wrote_at = Instant::now();
                    self.said[at] += &String::from_utf8_lossy(&bytes);
                    self.wrote(false, false)?;
                    let said = &mut self.said[at];
                    let old = said.ceil_char_boundary(said.len().saturating_sub(KEPT));
                    said.drain(..old);
                }
                Ok(Heard::Asked(message)) => {
                    if message["type"] == "response" && message["id"].as_u64() == self.prompt {
                        self.answer(message["value"].as_str().unwrap_or_default())?;
                    }
                }
                Ok(Heard::Left) => {}
                Err(_) => {
                    let ended = self.child.try_wait()?;
                    let whole = ended.is_some() || self.wrote_at.elapsed() >= WHOLE;
                    self.wrote(true, whole)?;
                    if let Some(status) = ended {
                        if let Some(id) = self.prompt.take() {
                            say(&json!({"type": "prompt_dismissed", "id": id}))?;
                        }
                        return match status.success() {
                            true => Ok(()),
                            false => Err(self.failure(status.code())),
                        };
                    }
                }
            }
        }
    }

    /// It wrote something, and is `quiet` since, or long enough for that to be
    /// `whole`.
    fn wrote(&mut self, quiet: bool, whole: bool) -> Result<()> {
        if self.install {
            return self.progress(quiet);
        }
        if !self.has_page {
            let pages = self.said.iter();
            let mut pages =
                pages.filter_map(|said| agent_help::sign_in_page(self.spec.program, said, whole));
            let Some(page) = pages.next() else {
                return Ok(());
            };
            self.has_page = true;
            let mut event = json!({"type": "auth_url", "url": page});
            if cfg!(windows) {
                event["opened"] = json!(true);
            }
            say(&json!({"type": "event", "event": event}))?;
            // Not each says when it reads one.
            return self.ask();
        }
        // It took no code yet when it asks again.
        let mut said = self.said.iter();
        if quiet && self.prompt.is_none() && said.any(|said| agent_help::asks_for_code(said)) {
            return self.ask();
        }
        Ok(())
    }

    fn ask(&mut self) -> Result<()> {
        self.prompts += 1;
        self.prompt = Some(self.prompts);
        let prompt = json!({"type": "manual_code",
            "message": "Paste the code of the page, or the address your browser ended on."});
        say(&json!({"type": "prompt", "id": self.prompts, "prompt": prompt}))?;
        Ok(())
    }

    fn answer(&mut self, code: &str) -> Result<()> {
        self.prompt = None;
        let code: String = code.trim().chars().filter(|c| !c.is_control()).collect();
        if code.len() > LONGEST_CODE {
            return self.ask();
        }
        // From here on only what it says to this.
        self.said = Default::default();
        let _ = self.codes_in.send(code.clone());
        self.codes.push(code);
        Ok(())
    }

    /// Tells the lines an installer finished; the last one too when it is
    /// `quiet`.
    fn progress(&mut self, quiet: bool) -> Result<()> {
        for said in &mut self.said {
            let end = if quiet {
                said.len()
            } else {
                said.rfind('\n').map_or(0, |at| at + 1)
            };
            let whole: String = said.drain(..end).collect();
            for line in whole.lines() {
                // A line drawn again and again shows as it ended.
                if let Some(line) = agent_help::last_line(line) {
                    if let Some(line) = agent_help::installer_line(&line) {
                        let event = json!({"type": "progress", "message": line});
                        say(&json!({"type": "event", "event": event}))?;
                    }
                    // Whatever it is, it can be why it fails.
                    self.last = Some(line);
                }
            }
        }
        Ok(())
    }

    /// Why it failed, in its own last words.
    fn failure(&self, code: Option<i32>) -> anyhow::Error {
        let [stdout, stderr] = &self.said;
        let why = self.last.clone();
        let why = why.or_else(|| agent_help::last_line(stderr));
        let why = why.or_else(|| agent_help::last_line(stdout));
        let mut codes = self.codes.iter();
        if codes.any(|code| (why.iter()).any(|why| agent_help::has_code(why, code))) {
            return anyhow!("{} couldn't sign in with that code", self.spec.name);
        }
        let why = why.unwrap_or_else(|| match code {
            Some(code) => format!("it ended with code {code}"),
            None => "it was stopped".into(),
        });
        let what = if self.install {
            "couldn't be installed"
        } else {
            "couldn't sign in"
        };
        anyhow!("{} {what}: {why}", self.spec.name)
    }
}

/// Ends the group of `child` when we do, however that is: its input ends then.
/// Out of our group and of that one, to be there for it.
#[cfg(unix)]
fn guard(child: &Child) -> std::io::Result<Child> {
    let mut guard = crate::command("sh");
    guard
        .args(["-c", r#"read -r _; kill -KILL "-$0""#])
        .arg(child.id().to_string())
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    std::os::unix::process::CommandExt::process_group(&mut guard, 0);
    guard.spawn()
}

fn read(at: usize, mut pipe: impl Read + Send + 'static, tell: SyncSender<Heard>) {
    std::thread::spawn(move || {
        let mut bytes = [0; 8192];
        while let Ok(n @ 1..) = pipe.read(&mut bytes) {
            if tell.send(Heard::Program(at, bytes[..n].to_vec())).is_err() {
                return;
            }
        }
    });
}
