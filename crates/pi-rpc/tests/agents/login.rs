//! `agent-rpc claude|agy --login` and `--install`: the agent's own sign-in and
//! its maker's installer, told in the sign-in helper's messages.

use std::io::{BufRead as _, BufReader, Read as _, Write as _};
use std::path::Path;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{Receiver, channel};
use std::time::Duration;

use serde_json::{Value, json};

use crate::harness::harness;
use crate::stand_in::*;

const PAGE: &str = "https://claude.ai/oauth/authorize?code=true&state=s-t";
const CODE: &str = "s3cretc0de#st4te-of-it";

// ── The stand-in ─────────────────────────────────────────────────────────

/// Writes `text` to stdout in one go: `print!` tells its last line apart, and a
/// code could be given between a page and the question for it.
fn write_at_once(text: &str) {
    let stdout = std::io::stdout();
    #[cfg(unix)]
    let stdout = std::os::fd::AsFd::as_fd(&stdout).try_clone_to_owned();
    #[cfg(windows)]
    let stdout = std::os::windows::io::AsHandle::as_handle(&stdout).try_clone_to_owned();
    let mut stdout = std::fs::File::from(stdout.unwrap());
    stdout.write_all(text.as_bytes()).unwrap();
}

/// Plays `login.json`: `{"print": text}` and `{"complain": text}` as they are,
/// with no newline; `{"read": file}` keeps the line it is given in `file`;
/// `"leave a helper"`; `{"file": name}` waits for it; `{"pause": ms}`;
/// `"keep asking"` repeats a prompt without reading; `"flood"` writes and
/// never stops; `{"exit": code}`. Then it waits to be
/// ended, whatever happens to its input.
pub fn play(dir: &Path) -> ! {
    let steps = std::fs::read(dir.join("login.json")).unwrap();
    let steps: Vec<Value> = serde_json::from_slice(&steps).unwrap();
    for step in steps {
        if let Some(text) = step["print"].as_str() {
            write_at_once(text);
        } else if let Some(text) = step["complain"].as_str() {
            eprint!("{text}");
        } else if let Some(file) = step["read"].as_str() {
            let mut line = String::new();
            std::io::stdin().read_line(&mut line).unwrap();
            std::fs::write(dir.join(file), line).unwrap();
        } else if let Some(name) = step["file"].as_str() {
            while !dir.join(name).exists() {
                wait(dir);
            }
        } else if step == "leave a helper" {
            let mut helper = Command::new(std::env::current_exe().unwrap());
            #[expect(clippy::zombie_processes, reason = "it is left on purpose")]
            helper.arg("held").stdin(Stdio::null()).spawn().unwrap();
            while !dir.join("held").exists() {
                wait(dir);
            }
        } else if let Some(ms) = step["pause"].as_u64() {
            std::thread::sleep(Duration::from_millis(ms));
        } else if step == "keep asking" {
            // An answer clears earlier output. Keep asking across that boundary,
            // leaving more than the helper's 200 ms quiet gap between questions.
            while dir.exists() {
                print!("\nPaste code here > ");
                std::io::stdout().flush().unwrap();
                std::thread::sleep(Duration::from_millis(300));
            }
        } else if step == "flood" {
            while dir.exists() {
                let _ = std::io::stdout().write_all(&[b'x'; 8192]);
            }
        } else if let Some(code) = step["exit"].as_i64() {
            std::process::exit(code as i32);
        }
    }
    loop {
        wait(dir);
    }
}

/// The helper: it holds `held` locked while it runs.
pub fn held(dir: &Path) -> ! {
    let file = std::fs::File::create(dir.join("holding")).unwrap();
    file.lock().unwrap();
    std::fs::rename(dir.join("holding"), dir.join("held")).unwrap();
    loop {
        wait(dir);
    }
}

fn wait(dir: &Path) {
    if !dir.exists() {
        std::process::exit(0);
    }
    std::thread::sleep(Duration::from_millis(5));
}

// ── The command ──────────────────────────────────────────────────────────

struct SignIn {
    child: Child,
    stdin: Option<ChildStdin>,
    lines: Receiver<Value>,
}

impl SignIn {
    fn start(folder: &Folder, agent: &str, what: &str) -> Self {
        let mut command = Command::new(std::env::current_exe().unwrap());
        command
            .args(["agent-rpc", agent, what, "--harness"])
            .arg(folder.dir.join("harness"))
            .arg("--program")
            .arg(folder.program())
            .current_dir(&folder.work)
            .envs(folder.env())
            .envs(folder.vars.iter().map(|(name, value)| (name, value)))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let mut child = command.spawn().unwrap();
        let stdout = BufReader::new(child.stdout.take().unwrap());
        let (said, lines) = channel();
        std::thread::spawn(move || {
            for line in stdout.lines().map_while(Result::ok) {
                let _ = said.send(serde_json::from_str(&line).expect(&line));
            }
        });
        Self {
            stdin: child.stdin.take(),
            child,
            lines,
        }
    }

    fn next(&self) -> Value {
        self.lines.recv_timeout(WAIT).expect("it says more")
    }

    fn send(&mut self, message: Value) {
        writeln!(self.stdin.as_mut().unwrap(), "{message}").unwrap();
    }

    /// The page and the question for the code, which come together; its id.
    fn asked(&self, page: &str) -> Value {
        let mut event = json!({"type": "auth_url", "url": page});
        // Windows' programs can't be kept from opening it.
        if cfg!(windows) {
            event["opened"] = json!(true);
        }
        assert_eq!(self.next(), json!({"type": "event", "event": event}));
        self.asked_code()
    }

    fn asked_code(&self) -> Value {
        let prompt = self.next();
        assert_eq!(prompt["type"], "prompt", "{prompt}");
        assert_eq!(prompt["prompt"]["type"], "manual_code");
        prompt["id"].clone()
    }

    /// What else it says until it ends, its code and its stderr.
    fn end(mut self) -> (Vec<Value>, Option<i32>, String) {
        assert!(soon(|| self.child.try_wait().unwrap().is_some()), "it ends");
        let mut stderr = String::new();
        let mut pipe = self.child.stderr.take().unwrap();
        pipe.read_to_string(&mut stderr).unwrap();
        let code = self.child.wait().unwrap().code();
        (self.lines.iter().collect(), code, stderr)
    }
}

impl Folder {
    fn signs_in(&self, steps: &[Value]) -> &Self {
        std::fs::write(self.dir.join("login.json"), json!(steps).to_string()).unwrap();
        self
    }

    /// Nothing it started runs: neither the program nor its helper.
    fn nothing_runs(&self) {
        assert!(self.agent_ends(1), "the program runs");
        if let Ok(held) = std::fs::File::open(self.dir.join("held")) {
            assert!(soon(|| held.try_lock().is_ok()), "its helper runs");
        }
    }
}

fn done(agent: &str) -> Value {
    json!({"type": "done", "provider": agent})
}

fn dismissed(id: &Value) -> Value {
    json!({"type": "prompt_dismissed", "id": id})
}

/// S21: the page comes from a link of the terminal and the question for the
/// code has no newline after it, as `claude` writes them; no Gentle Shell.
#[test]
fn claude_signs_in_with_the_code_of_its_page() {
    let folder = Folder::of("claude");
    folder.signs_in(&[
        json!({"print": format!("Opening the browser\nvisit: \x1b]8;;{PAGE}\x07{PAGE}\x1b]8;;\x07\nPaste code here if prompted > ")}),
        json!({"read": "code"}),
        json!({"print": "Login successful.\n"}),
        json!({"exit": 0}),
    ]);
    let mut login = SignIn::start(&folder, "claude", "--login");
    let id = login.asked(PAGE);
    login.send(json!({"type": "response", "id": id, "value": format!(" {CODE}\n")}));
    assert_eq!(login.end(), (vec![done("claude-code")], Some(0), "".into()));
    assert_eq!(folder.read("code").trim_end(), CODE);
    assert_eq!(folder.read("args"), "auth\nlogin\n");
    // Only the app opens the page.
    let opens_nothing = folder.read("env").lines().any(|it| it == "BROWSER=true");
    assert_eq!(opens_nothing, cfg!(unix));
}

/// A desktop's `xdg-open` that doesn't look at BROWSER opened the page again.
#[cfg(unix)]
#[test]
fn the_program_finds_an_xdg_open_that_opens_nothing() {
    let folder = Folder::of("claude");
    folder.signs_in(&[json!({"exit": 0})]);
    let login = SignIn::start(&folder, "claude", "--login");
    assert_eq!(login.end(), (vec![done("claude-code")], Some(0), "".into()));
    let env = folder.read("env");
    let path = env.lines().find_map(|it| it.strip_prefix("PATH=")).unwrap();
    let (first, rest) = path.split_once(':').unwrap();
    assert!(std::env::var("PATH").unwrap().ends_with(rest));
    let opener = std::path::Path::new(first).join("xdg-open");
    let ran = std::process::Command::new(opener)
        .arg(PAGE)
        .output()
        .unwrap();
    assert!(ran.status.success() && ran.stdout.is_empty() && ran.stderr.is_empty());
}

/// Its own answer from the browser is enough, and a page it didn't end the
/// line of is one.
#[test]
fn it_can_end_by_itself_without_a_code() {
    let folder = Folder::of("claude");
    folder.signs_in(&[
        json!({"complain": format!("visit: {PAGE}")}),
        json!({"file": "came back"}),
        json!({"exit": 0}),
    ]);
    let login = SignIn::start(&folder, "claude", "--login");
    let id = login.asked(PAGE);
    std::fs::write(folder.dir.join("came back"), "").unwrap();
    let rest = vec![dismissed(&id), done("claude-code")];
    assert_eq!(login.end(), (rest, Some(0), "".into()));
}

/// A code that isn't good is asked again while the program does, and why it
/// failed has no code in it, anywhere.
#[test]
fn a_bad_code_says_why_without_the_code() {
    let folder = Folder::of("claude");
    folder.signs_in(&[
        json!({"print": format!("visit: {PAGE}\nPaste code here if prompted > ")}),
        json!({"read": "code"}),
        json!({"print": "Not a code. Paste code here > "}),
        json!({"read": "code"}),
        json!({"complain": format!("Login failed: {CODE} (s3cretc0de) at {PAGE}\n")}),
        json!({"exit": 1}),
    ]);
    let mut login = SignIn::start(&folder, "claude", "--login");
    let id = login.asked(PAGE);
    login.send(json!({"type": "response", "id": id, "value": CODE}));
    let again = login.asked_code();
    assert_ne!(again, id);
    login.send(json!({"type": "response", "id": again, "value": CODE}));
    let (rest, code, stderr) = login.end();
    let why = "Claude couldn't sign in with that code";
    assert_eq!(rest, [json!({"type": "error", "message": why})]);
    assert_eq!((code, &*stderr), (Some(1), &*format!("agent-rpc: {why}\n")));
}

#[test]
fn one_that_ends_before_its_page_says_why() {
    for (steps, why) in [
        (
            vec![
                json!({"complain": "\x1b[31mNo network\x1b[0m\n"}),
                json!({"exit": 3}),
            ],
            "Claude couldn't sign in: No network",
        ),
        (
            vec![json!({"exit": 3})],
            "Claude couldn't sign in: it ended with code 3",
        ),
    ] {
        let folder = Folder::of("claude");
        folder.signs_in(&steps);
        let login = SignIn::start(&folder, "claude", "--login");
        let (rest, code, _) = login.end();
        assert_eq!(rest, [json!({"type": "error", "message": why})]);
        assert_eq!(code, Some(1));
    }
}

#[test]
fn a_page_of_anybody_else_is_never_given() {
    for page in [
        "https://claude.ai.evil.test/oauth",
        "http://claude.ai/oauth",
        // Who opens it may read another site in it than who checks it.
        "https://claude.ai\\@example.com/x",
    ] {
        let folder = Folder::of("claude");
        folder.signs_in(&[
            json!({"print": format!("visit: {page}\n")}),
            json!({"exit": 1}),
        ]);
        let (rest, _, _) = SignIn::start(&folder, "claude", "--login").end();
        let why = "Claude couldn't sign in: visit:";
        assert_eq!(rest, [json!({"type": "error", "message": why})]);
    }
}

/// S21: cancelled, or left, nothing it started stays.
#[test]
fn cancelling_ends_everything_it_started() {
    for cancel in [Some(json!({"type": "cancel"})), None] {
        let folder = Folder::of("claude");
        folder.signs_in(&[
            json!("leave a helper"),
            json!({"print": format!("visit: {PAGE}\n")}),
        ]);
        let mut login = SignIn::start(&folder, "claude", "--login");
        login.asked(PAGE);
        match cancel {
            Some(cancel) => login.send(cancel),
            None => login.stdin = None,
        }
        assert_eq!(login.end().1, Some(1));
        folder.nothing_runs();
    }
}

/// Killed itself, with no time to say goodbye, it leaves nothing either.
#[test]
fn killing_it_ends_everything_it_started() {
    let folder = Folder::of("claude");
    folder.signs_in(&[
        json!("leave a helper"),
        json!({"print": format!("visit: {PAGE}\n")}),
    ]);
    let mut login = SignIn::start(&folder, "claude", "--login");
    login.asked(PAGE);
    login.child.kill().unwrap();
    login.child.wait().unwrap();
    folder.nothing_runs();
}

/// Neither codes nobody reads nor a program that never stops writing keep a
/// cancel from being heard; and what is too long is no code.
#[test]
fn it_can_always_be_cancelled() {
    let cancel = json!({"type": "cancel"});
    let folder = Folder::of("claude");
    folder.signs_in(&[
        json!({"print": format!("visit: {PAGE}\n")}),
        json!({"file": "ask"}),
        json!("keep asking"),
    ]);
    let mut login = SignIn::start(&folder, "claude", "--login");
    eprintln!("Waiting for the initial prompt with unread input");
    let mut id = login.asked(PAGE);
    let answer = |id: &Value, length: usize| {
        let code = "c".repeat(length);
        json!({"type": "response", "id": id, "value": code})
    };
    login.send(answer(&id, 8 * 1024 + 1));
    eprintln!("Waiting for the prompt after an oversized answer");
    id = login.asked_code();
    // Only the helper itself can re-prompt for the oversized answer above.
    std::fs::write(folder.dir.join("ask"), "").unwrap();
    for n in 0..20 {
        login.send(answer(&id, 8 * 1024));
        eprintln!("Waiting for prompt ask-{n} with unread input");
        id = login.asked_code();
    }
    login.send(cancel.clone());
    let (rest, code, _) = login.end();
    let cancelled = json!({"type": "error", "message": "It was cancelled"});
    assert_eq!((rest, code), (vec![cancelled.clone()], Some(1)));
    folder.nothing_runs();

    let folder = Folder::of("claude");
    folder.signs_in(&[json!({"print": format!("visit: {PAGE}\n")}), json!("flood")]);
    let mut login = SignIn::start(&folder, "claude", "--login");
    eprintln!("Waiting for the initial prompt during the output flood");
    login.asked(PAGE);
    std::thread::sleep(Duration::from_secs(1));
    login.send(cancel);
    let (rest, code, _) = login.end();
    assert_eq!((rest, code), (vec![cancelled], Some(1)));
    folder.nothing_runs();
}

/// The page can come in two pieces, and after more than is kept.
#[test]
fn a_page_that_comes_slowly_is_given_whole() {
    let folder = Folder::of("claude");
    let (start, rest) = PAGE.split_at(30);
    folder.signs_in(&[
        json!({"print": "é".repeat(70 * 1024)}),
        json!({"print": format!("visit: {start}")}),
        json!({"pause": 500}),
        json!({"print": format!("{rest}\n")}),
        json!({"exit": 0}),
    ]);
    SignIn::start(&folder, "claude", "--login").asked(PAGE);
}

/// Words it leaves open while it works ask for nothing.
#[test]
fn only_a_question_asks_for_the_code_again() {
    let folder = Folder::of("claude");
    folder.signs_in(&[
        json!({"print": format!("visit: {PAGE}\nPaste code here if prompted > ")}),
        json!({"read": "code"}),
        json!({"print": "Verifying..."}),
        json!({"pause": 600}),
        json!({"print": "\nChecking the code…"}),
        json!({"pause": 600}),
        json!({"exit": 0}),
    ]);
    let mut login = SignIn::start(&folder, "claude", "--login");
    let id = login.asked(PAGE);
    login.send(json!({"type": "response", "id": id, "value": CODE}));
    assert_eq!(login.end().0, [done("claude-code")]);
}

/// No part of a code is told, however the program says it; what has none is.
#[test]
fn an_error_has_no_part_of_the_code() {
    let hidden = "Claude couldn't sign in with that code";
    for (said, why) in [
        ("Bad code s3cret…", hidden),
        ("Bad code S3CRETC0DE", hidden),
        ("Bad code: 'c0de#st4te-'", hidden),
        ("No network", "Claude couldn't sign in: No network"),
    ] {
        let folder = Folder::of("claude");
        folder.signs_in(&[
            json!({"print": format!("visit: {PAGE}\n")}),
            json!({"read": "code"}),
            json!({"complain": format!("{said}\n")}),
            json!({"exit": 1}),
        ]);
        let mut login = SignIn::start(&folder, "claude", "--login");
        let id = login.asked(PAGE);
        login.send(json!({"type": "response", "id": id, "value": CODE}));
        let (rest, _, stderr) = login.end();
        assert_eq!(rest, [json!({"type": "error", "message": why})], "{said}");
        assert_eq!(stderr, format!("agent-rpc: {why}\n"));
    }
}

/// One at a time for each program of a computer, whoever starts it.
#[test]
fn a_second_sign_in_at_once_is_refused() {
    let folder = Folder::of("claude");
    folder.signs_in(&[json!({"print": format!("visit: {PAGE}\n")})]);
    let mut login = SignIn::start(&folder, "claude", "--login");
    login.asked(PAGE);
    let (rest, code, _) = SignIn::start(&folder, "claude", "--login").end();
    let why = "Somebody is already signing in to Claude on this computer, or installing it. \
        Finish that first, or cancel it.";
    assert_eq!(rest, [json!({"type": "error", "message": why})]);
    assert_eq!((code, folder.starts()), (Some(1), 1));
    login.stdin = None;
    login.end();
    // It is free again.
    folder.signs_in(&[json!({"exit": 0})]);
    let again = SignIn::start(&folder, "claude", "--login").end();
    assert_eq!(again.0, [done("claude-code")]);
}

/// In the folders of its sessions, or they wouldn't be signed in; and what it
/// takes is the code or the address the browser ended on.
#[test]
fn antigravity_signs_in_where_its_sessions_look() {
    let page = "https://accounts.google.com/o/oauth2/auth?client_id=x&state=y";
    let address = "http://localhost:4/?code=4%2F0AbCdEf&state=y";
    let folder = Folder::of("agy");
    let (_, out) = harness(&folder);
    folder.signs_in(&[
        json!({"print": format!("Go to:\n\n  {page}\n\nThen enter the code or the URL: ")}),
        json!({"read": "code"}),
        json!({"exit": 0}),
    ]);
    let mut login = SignIn::start(&folder, "agy", "--login");
    let id = login.asked(page);
    login.send(json!({"type": "response", "id": id, "value": address}));
    let (rest, code, _) = login.end();
    assert_eq!((rest, code), (vec![done("antigravity")], Some(0)));
    assert_eq!(folder.read("code").trim_end(), address);
    let gemini = out.join("gemini").display().to_string();
    let args = folder.read("args");
    let args: Vec<_> = args.lines().collect();
    let app_data = "../../../../antigravity";
    let folders = [
        "acp",
        "--login",
        "--gemini-dir",
        &gemini,
        "--app-data-dir",
        app_data,
    ];
    assert_eq!(args, folders);
}

/// The maker's own installer, whose words show as it works; one whose script
/// can't be fetched failed, though the shell that would run it did not.
#[cfg(unix)]
#[test]
fn installing_runs_the_makers_command() {
    use std::os::unix::fs::PermissionsExt as _;
    let mut folder = Folder::of("claude");
    let curl = folder.dir.join("curl");
    let path = format!("{}:/usr/bin:/bin", folder.dir.display());
    folder.vars = vec![("PATH", path.into())];
    let run = |script: &str| {
        std::fs::write(&curl, format!("#!/bin/sh\n{script}\n")).unwrap();
        std::fs::set_permissions(&curl, std::fs::Permissions::from_mode(0o755)).unwrap();
        SignIn::start(&folder, "claude", "--install").end()
    };
    let (rest, code, _) = run(
        "echo \"$*\" > \"${0%/*}/asked\"; echo 'printf \"10%%\\r\\033[32mInstalled\\033[0m\\n\"'",
    );
    let says =
        |text: &str| json!({"type": "event", "event": {"type": "progress", "message": text}});
    assert_eq!(rest, [says("Installed"), done("claude-code")]);
    assert_eq!(folder.read("asked"), "-fsSL https://claude.ai/install.sh\n");
    assert_eq!(code, Some(0));
    let (rest, code, _) = run("echo 'curl: (6) Could not resolve host' >&2; exit 6");
    let why = "Claude couldn't be installed: curl: (6) Could not resolve host";
    assert_eq!(rest.last(), Some(&json!({"type": "error", "message": why})));
    assert_eq!(code, Some(1));
    // Advice for a terminal isn't shown, unless it is why it failed.
    let advice = "Please restart your active terminal session, or add it manually if needed.";
    let (rest, _, _) = run(&format!(
        "echo 'echo \"? Installation complete!\"; echo \"{advice}\"'"
    ));
    assert_eq!(rest, [says("Installation complete!"), done("claude-code")]);
    let (rest, code, _) = run(&format!("echo '{advice}' >&2; exit 6"));
    let why = format!("Claude couldn't be installed: {advice}");
    assert_eq!(rest, [json!({"type": "error", "message": why})]);
    assert_eq!(code, Some(1));
}
