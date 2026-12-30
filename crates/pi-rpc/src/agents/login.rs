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
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::time::{Duration, Instant, SystemTime};

use anyhow::{Context as _, Result, anyhow, bail};
use gentle_core::agent_help;
use serde_json::{Value, json};

use super::pi::write as say;
use super::{Options, Spec, agy, claude};
use crate::harness;

/// Quiet for this long, what it wrote is whole.
const QUIET: Duration = Duration::from_millis(200);

/// How long one that was just cancelled can take to let go.
const LETS_GO: Duration = Duration::from_secs(2);

enum Heard {
    /// Of its stdout or its stderr, by its place in `said`.
    Program(usize, Vec<u8>),
    Asked(Value),
    /// Whoever started us left.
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
        // The app opens the page, on the person's computer. Windows' programs
        // don't look at this.
        #[cfg(unix)]
        command.env("BROWSER", "true");
        command
    };
    Running::start(command, &root, spec, options.install)?.follow()?;
    // For a server that asked before: see `changed`.
    let _ = turn.set_modified(SystemTime::now());
    Ok(())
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
    heard: Receiver<Heard>,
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
        let (tell, heard) = channel();
        if let Some(stdout) = child.stdout.take() {
            read(0, stdout, tell.clone());
        }
        if let Some(stderr) = child.stderr.take() {
            read(1, stderr, tell.clone());
        }
        std::thread::spawn(move || {
            for line in std::io::stdin().lock().split(b'\n').map_while(Result::ok) {
                let asked = serde_json::from_slice(&line).unwrap_or_default();
                let _ = tell.send(Heard::Asked(asked));
            }
            let _ = tell.send(Heard::Left);
        });
        Ok(Self {
            child,
            heard,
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
        followed
    }

    fn listen(&mut self) -> Result<()> {
        loop {
            match self.heard.recv_timeout(QUIET) {
                Ok(Heard::Program(at, bytes)) => {
                    self.said[at] += &String::from_utf8_lossy(&bytes);
                    self.wrote(false)?;
                }
                Ok(Heard::Asked(message)) => match message["type"].as_str() {
                    Some("response") if message["id"].as_u64() == self.prompt => {
                        self.answer(message["value"].as_str().unwrap_or_default());
                    }
                    Some("cancel" | "cancel_prompt") => bail!("It was cancelled"),
                    _ => {}
                },
                Ok(Heard::Left) => bail!("It was cancelled"),
                Err(RecvTimeoutError::Timeout | RecvTimeoutError::Disconnected) => {
                    self.wrote(true)?;
                    if let Some(status) = self.child.try_wait()? {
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

    /// It wrote something, and is `quiet` since.
    fn wrote(&mut self, quiet: bool) -> Result<()> {
        if self.install {
            return self.progress(quiet);
        }
        if !self.has_page {
            let pages = self.said.iter();
            let mut pages =
                pages.filter_map(|said| agent_help::sign_in_page(self.spec.program, said, quiet));
            let Some(page) = pages.next() else {
                return Ok(());
            };
            self.has_page = true;
            say(&json!({"type": "event", "event": {"type": "auth_url", "url": page}}))?;
            // Not each says when it reads one.
            return self.ask();
        }
        // It took no code yet when it asks again, on a line it leaves open.
        let asks = |said: &String| !agent_help::plain(said).ends_with(['\n', '\r']);
        let is_open = |said: &String| !said.trim().is_empty() && asks(said);
        if quiet && self.prompt.is_none() && self.said.iter().any(is_open) {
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

    fn answer(&mut self, code: &str) {
        self.prompt = None;
        // From here on only what it says to this.
        self.said = Default::default();
        let code: String = code.trim().chars().filter(|c| !c.is_control()).collect();
        if let Some(stdin) = &mut self.child.stdin {
            // One that ended meanwhile says why itself.
            let _ = writeln!(stdin, "{code}");
        }
        self.codes.push(code);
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
                if let Some(line) = agent_help::last_line(line, &[]) {
                    say(&json!({"type": "event", "event": {"type": "progress", "message": line}}))?;
                    self.last = Some(line);
                }
            }
        }
        Ok(())
    }

    /// Why it failed, in its own last words.
    fn failure(&self, code: Option<i32>) -> anyhow::Error {
        let [stdout, stderr] = &self.said;
        let last = |said| agent_help::last_line(said, &self.codes);
        let why = self.last.clone().or_else(|| last(stderr));
        let why = why.or_else(|| last(stdout)).unwrap_or_else(|| match code {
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

fn read(at: usize, mut pipe: impl Read + Send + 'static, tell: Sender<Heard>) {
    std::thread::spawn(move || {
        let mut bytes = [0; 8192];
        while let Ok(n @ 1..) = pipe.read(&mut bytes) {
            if tell.send(Heard::Program(at, bytes[..n].to_vec())).is_err() {
                return;
            }
        }
    });
}
