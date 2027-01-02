//! What the tests of every agent share: a program that plays an agent by a
//! script, and the translator driven as the app drives it.

use std::collections::VecDeque;
use std::io::{BufRead as _, BufReader, Write as _};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{Receiver, channel};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

pub const WAIT: Duration = Duration::from_secs(60);

// ── The stand-in agent ───────────────────────────────────────────────────

/// Runs before this program's `main` when it is started under an agent's name:
/// the test runner would refuse the agent's own arguments. This way the
/// stand-in is a real program on every system, not a script of one of them.
#[used]
#[cfg_attr(
    target_os = "macos",
    unsafe(link_section = "__DATA,__mod_init_func,mod_init_funcs")
)]
#[cfg_attr(target_os = "linux", unsafe(link_section = ".init_array"))]
#[cfg_attr(windows, unsafe(link_section = ".CRT$XCU"))]
static BEFORE_MAIN: extern "C" fn() = before_main;

extern "C" fn before_main() {
    let Ok(program) = std::env::current_exe() else {
        return;
    };
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.first().is_some_and(|word| word == "agent-rpc") {
        // As the app and the server do. A real start ignores this signal
        // before `main`, which hasn't come.
        #[cfg(unix)]
        // SAFETY: it only says what the signal does.
        unsafe {
            libc::signal(libc::SIGPIPE, libc::SIG_IGN);
        }
        std::process::exit(pi_rpc::agents::run(args[1..].to_vec()));
    }
    let play = match program.file_stem().and_then(|name| name.to_str()) {
        Some("claude") => crate::claude::play,
        Some("agy") => crate::agy::play,
        Some("gentle-shell" | "node") => |dir: &Path| play(dir, |_| None),
        Some("git") => old_git(&args),
        _ => return,
    };
    if args == ["helper"] {
        let dir = program.parent().unwrap();
        while dir.exists() && !dir.join("go").exists() {
            std::thread::sleep(Duration::from_millis(5));
        }
        std::process::exit(0);
    }
    if args == ["held"] {
        crate::login::held(program.parent().unwrap());
    }
    if args == ["--version"] {
        println!("9.9.9");
        std::process::exit(0);
    }
    let dir = program.parent().unwrap();
    if args == ["auth", "status"] {
        let signed_in = !dir.join("signed-out").exists();
        println!("{}", json!({"loggedIn": signed_in}));
        std::process::exit(i32::from(!signed_in));
    }
    let save = |name: &str, lines: String| std::fs::write(dir.join(name), lines).unwrap();
    // Several can start at once: each takes a number of its own. The system
    // lets go of the file when this process ends, however it ends.
    let (start, running) = (1..)
        .find_map(|start| {
            let file = std::fs::File::create_new(running(dir, start));
            Some((start, file.ok()?))
        })
        .unwrap();
    running.lock().unwrap();
    START.store(start, std::sync::atomic::Ordering::Relaxed);
    let signs_in = args == ["auth", "login"] || args.iter().any(|arg| arg == "--login");
    let args: String = args.iter().map(|arg| format!("{arg}\n")).collect();
    save(&format!("args-{start}"), args.clone());
    save("args", args);
    let vars = std::env::vars_os();
    let vars = vars.map(|(name, value)| (name.into_string(), value.into_string()));
    let vars = vars.filter_map(|(name, value)| Some((name.ok()?, value.ok()?)));
    save(
        "env",
        vars.map(|(name, value)| format!("{name}={value}\n"))
            .collect(),
    );
    append(&dir.join("starts"), "start");
    if signs_in {
        crate::login::play(dir);
    }
    play(dir);
    std::process::exit(0);
}

/// What git answered to `rev-parse` before 2.31, in a folder of a clone.
fn old_git(args: &[String]) -> ! {
    let cwd = std::env::current_dir().unwrap();
    let up = cwd.ancestors().position(|dir| dir.join(".git").exists());
    let up = up.unwrap();
    for arg in args {
        match arg.as_str() {
            "--show-toplevel" => println!("{}", cwd.ancestors().nth(up).unwrap().display()),
            "--git-common-dir" => println!("{}.git", "../".repeat(up)),
            "--path-format=absolute" => println!("{arg}"),
            _ => {}
        }
    }
    std::process::exit(0);
}

/// Which start of the stand-in this process is.
static START: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

/// Adds a line, in one piece: other processes can be adding theirs.
fn append(file: &Path, line: &str) {
    let file = std::fs::File::options()
        .append(true)
        .create(true)
        .open(file);
    file.unwrap()
        .write_all(format!("{line}\n").as_bytes())
        .unwrap();
}

/// The file the stand-in's `start`th process holds locked while it runs.
fn running(dir: &Path, start: usize) -> PathBuf {
    dir.join(format!("running-{start}"))
}

/// Plays `script-N.json`, N counting the starts. A step is `{"want": part,
/// "as": name}` (wait for a line that has `part`), `{"say": record}` (with
/// `$name/pointer` filled in from what was wanted), `{"file": name}` (wait
/// until the test makes it), `{"then": name}` (go on with the steps the test
/// writes in it), `"leave a helper"`, on Unix also `"leave a helper apart"` (in
/// a process group of its own), or `{"exit": code}`. What
/// `usual_answer` answers is answered by itself unless the script opens with
/// `"by hand"`. Then it reads until its input ends.
pub fn play(dir: &Path, mut usual_answer: impl FnMut(&Value) -> Option<Vec<Value>>) {
    let start = START.load(std::sync::atomic::Ordering::Relaxed);
    let script = std::fs::read_to_string(dir.join(format!("script-{start}.json")));
    // The one of every start that has none of its own.
    let script = script.or_else(|_| std::fs::read_to_string(dir.join("script-0.json")));
    let script = script.unwrap_or("[]".into());
    let mut steps: VecDeque<Value> = serde_json::from_str(&script).unwrap();
    let by_hand = steps.pop_front_if(|step| step == "by hand").is_some();
    let received = dir.join("received");
    let mut lines = std::io::stdin().lock().lines();
    let mut next = || -> Option<Value> {
        loop {
            let line = lines.next()?.ok()?;
            append(&received, &line);
            let line: Value = serde_json::from_str(&line).unwrap();
            match (!by_hand).then(|| usual_answer(&line)).flatten() {
                Some(answer) => answer.iter().for_each(say),
                None => return Some(line),
            }
        }
    };
    let mut known = serde_json::Map::new();
    while let Some(step) = steps.pop_front() {
        if let Some(part) = step.get("want") {
            let line = loop {
                match next() {
                    Some(line) if has(&line, part) => break line,
                    Some(_) => {}
                    None => return,
                }
            };
            if let Some(name) = step["as"].as_str() {
                known.insert(name.into(), line);
            }
        } else if let Some(record) = step.get("say") {
            say(&filled(record, &Value::Object(known.clone())));
        } else if let Some(name) = step["file"].as_str() {
            while !dir.join(name).exists() {
                if !dir.exists() {
                    // The test failed, and won't make it.
                    return;
                }
                std::thread::sleep(Duration::from_millis(5));
            }
        } else if let Some(name) = step["then"].as_str() {
            let more = loop {
                let more = std::fs::read(dir.join(name)).unwrap_or_default();
                match serde_json::from_slice::<Vec<Value>>(&more) {
                    Ok(more) => break more,
                    // The test failed, and won't make it.
                    Err(_) if !dir.exists() => return,
                    Err(_) => std::thread::sleep(Duration::from_millis(5)),
                }
            };
            steps.extend(more);
        } else if step == "leave a helper" || step == "leave a helper apart" {
            // With our stdout and stderr, until the test makes `go`: on
            // Windows it has them whatever it is given.
            let program = std::env::current_exe().unwrap();
            let mut helper = Command::new(program);
            helper.arg("helper").stdin(Stdio::null());
            #[cfg(unix)]
            if step == "leave a helper apart" {
                std::os::unix::process::CommandExt::process_group(&mut helper, 0);
            }
            #[expect(clippy::zombie_processes, reason = "it is left on purpose")]
            helper.spawn().unwrap();
        } else if let Some(code) = step["exit"].as_i64() {
            eprintln!("{}", step["stderr"].as_str().unwrap_or_default());
            std::process::exit(code as i32);
        }
    }
    while next().is_some() {}
}

/// The name agy got for the server of Gentle's tools, which is another every
/// time: a script says it as `@gentle@`.
pub static GENTLE: std::sync::OnceLock<String> = std::sync::OnceLock::new();

fn say(record: &Value) {
    let record = record.to_string();
    let record = record.replace("@gentle@", GENTLE.get().map_or("gentle", |name| name));
    let mut out = std::io::stdout().lock();
    writeln!(out, "{record}").unwrap();
    out.flush().unwrap();
}

/// Whether `value` has everything `part` says.
pub fn has(value: &Value, part: &Value) -> bool {
    match part {
        Value::Object(part) => part.iter().all(|(key, part)| has(&value[key], part)),
        _ => value == part,
    }
}

fn filled(record: &Value, known: &Value) -> Value {
    match record {
        Value::String(text) => match text.strip_prefix('$') {
            Some(pointer) => known.pointer(&format!("/{pointer}")).unwrap().clone(),
            None => record.clone(),
        },
        Value::Array(items) => items.iter().map(|item| filled(item, known)).collect(),
        Value::Object(fields) => {
            let fields = fields.iter();
            Value::Object(fields.map(|(k, v)| (k.clone(), filled(v, known))).collect())
        }
        _ => record.clone(),
    }
}

/// A block of text.
pub fn text(text: &str) -> Value {
    json!({"type": "text", "text": text})
}

// ── The translator under test ─────────────────────────────────────────────

/// A temporary folder with a stand-in for an agent's program, which says what
/// it was started with (`args`, `env`), when (`starts`) and sent (`received`).
pub struct Folder {
    pub dir: PathBuf,
    agent: &'static str,
    /// The options every start gets.
    pub base: Vec<String>,
    /// The folder of the project, where it starts.
    pub work: PathBuf,
    /// The user's home, when it isn't the real one.
    pub home: Option<PathBuf>,
    /// More of the environment, over [`Folder::env`].
    pub vars: Vec<(&'static str, std::ffi::OsString)>,
}

impl Folder {
    /// `agent` is its word for `agent-rpc`, and the name of its stand-in. The
    /// folder has a space, as the users' have.
    pub fn of(agent: &'static str) -> Self {
        static NEXT: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
        let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("gs agents-{}-{n}", std::process::id()));
        std::fs::create_dir_all(dir.join("work")).unwrap();
        let dir = dunce::canonicalize(dir).unwrap();
        let folder = Self {
            work: dir.join("work"),
            dir,
            agent,
            base: Vec::new(),
            home: None,
            vars: Vec::new(),
        };
        let stand_in = folder.program();
        let program = std::env::current_exe().unwrap();
        // Windows may not delete another name of a program that runs, as this
        // one does.
        let linked = !cfg!(windows) && std::fs::hard_link(&program, &stand_in).is_ok();
        if !linked {
            std::fs::copy(&program, &stand_in).unwrap();
        }
        folder
    }

    pub fn program(&self) -> PathBuf {
        let name = format!("{}{}", self.agent, std::env::consts::EXE_SUFFIX);
        self.dir.join(name)
    }

    /// What a translator is started with, so that nothing of the user's own
    /// Gentle Shell is read: neither its programs nor what it trusts.
    pub fn env(&self) -> [(&'static str, PathBuf); 5] {
        [
            // No Gentle Shell to generate a harness with: each test has its own.
            ("GENTLE_SHELL_BIN", self.dir.join("none")),
            ("GENTLE_SHELL_CONFIG", self.dir.join("none.json")),
            ("GENTLE_SHELL_ARGS", PathBuf::new()),
            ("GENTLE_SHELL_HOME", self.dir.join("gentle-shell")),
            ("GENTLE_PI_CONFIG_HOME", self.dir.join("gentle-ai")),
        ]
    }

    /// Writes the `name` file of Gentle Shell's agent folder.
    pub fn gentle_shell(&self, name: &str, text: &str) -> PathBuf {
        let file = self.dir.join("gentle-shell").join(name);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(&file, text).unwrap();
        file
    }

    /// What the stand-in does on its `start`th start; 0 for any without its
    /// own.
    pub fn script(&self, start: usize, steps: &[Value]) -> &Self {
        let path = self.dir.join(format!("script-{start}.json"));
        std::fs::write(path, Value::from(steps).to_string()).unwrap();
        self
    }

    pub fn args(&self, more: &[&str]) -> String {
        let sessions = self.dir.join("sessions").display().to_string();
        let program = self.program().display().to_string();
        let mut args = vec![self.agent, "--mode", "rpc", "--sessions", &sessions];
        args.extend(["--program", &program]);
        args.extend(self.base.iter().map(|arg| &**arg));
        args.extend(more);
        json!(args).to_string()
    }

    pub fn start(&self) -> Translator {
        self.start_with(&[])
    }

    pub fn start_with(&self, more: &[&str]) -> Translator {
        Translator::spawn(self, &self.args(more))
    }

    /// The lines the agent was sent, in all its starts.
    pub fn received(&self) -> Vec<Value> {
        let lines = std::fs::read_to_string(self.dir.join("received")).unwrap_or_default();
        let lines = lines.lines();
        lines.map(|l| serde_json::from_str(l).unwrap()).collect()
    }

    pub fn read(&self, name: &str) -> String {
        std::fs::read_to_string(self.dir.join(name)).unwrap()
    }

    /// Whether the agent's `start`th process ends, now or in a moment: Windows
    /// can take one to say so.
    pub fn agent_ends(&self, start: usize) -> bool {
        let running = std::fs::File::open(running(&self.dir, start)).unwrap();
        soon(|| running.try_lock().is_ok())
    }

    /// How many times the agent was started.
    pub fn starts(&self) -> usize {
        let starts = std::fs::read_to_string(self.dir.join("starts"));
        starts.unwrap_or_default().lines().count()
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

/// Whether `it` is so, now or in a moment.
pub fn soon(mut it: impl FnMut() -> bool) -> bool {
    let deadline = Instant::now() + Duration::from_secs(10);
    while !it() {
        if Instant::now() > deadline {
            return false;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    true
}

pub struct Translator {
    pub child: Child,
    stdin: Option<ChildStdin>,
    lines: Receiver<Value>,
    /// Every record so far, but the responses.
    pub seen: Vec<Value>,
    next: u32,
}

impl Translator {
    pub fn spawn(folder: &Folder, args: &str) -> Self {
        let mut child = Command::new(std::env::current_exe().unwrap())
            .args(["role", "--exact", "--nocapture", "-q"])
            .env("GS_ROLE", "translator")
            .env("GS_ARGS", args)
            .env("CLAUDE_AGENT_SDK_VERSION", "1.0")
            .envs(folder.env())
            // Claude's own files are never the real ones: they are in the
            // `.claude` of `home`, or else in a folder that has none.
            .env_remove("CLAUDE_CONFIG_DIR")
            // A run from inside a Gentle Shell session on Claude inherits it.
            .env_remove("CLAUDE_CODE_ENABLE_TODO_TOOLS")
            .envs(
                (folder.home.is_none())
                    .then(|| ("CLAUDE_CONFIG_DIR", folder.dir.join("claude-config"))),
            )
            .envs(folder.vars.iter().map(|(name, value)| (name, value)))
            .envs(folder.home.iter().map(|home| ("HOME", home)))
            .envs(folder.home.iter().map(|home| ("USERPROFILE", home)))
            .current_dir(&folder.work)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let (sent, lines) = channel();
        let stdout = BufReader::new(child.stdout.take().unwrap());
        std::thread::spawn(move || {
            // What isn't JSON is the test runner's own heading.
            for line in stdout.lines().map_while(Result::ok) {
                if let Ok(record) = serde_json::from_str::<Value>(&line)
                    && sent.send(record).is_err()
                {
                    return;
                }
            }
        });
        Self {
            stdin: child.stdin.take(),
            child,
            lines,
            seen: Vec::new(),
            next: 0,
        }
    }

    pub fn send(&mut self, record: Value) {
        writeln!(self.stdin.as_mut().unwrap(), "{record}").unwrap();
    }

    /// Reads up to the record that has `part`, and gives it.
    pub fn until(&mut self, part: Value) -> Value {
        let deadline = Instant::now() + WAIT;
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            let Ok(record) = self.lines.recv_timeout(left) else {
                panic!("no {part} after {:#?}", self.seen);
            };
            if record["type"] != "response" {
                self.seen.push(record.clone());
            }
            if has(&record, &part) {
                return record;
            }
        }
    }

    /// The whole answer to `command`, which gets an id like the app's.
    pub fn ask(&mut self, mut command: Value) -> Value {
        self.next += 1;
        let id = format!("gs-{}", self.next);
        command["id"] = json!(id);
        self.send(command.clone());
        let answer = self.until(json!({"type": "response", "id": id}));
        assert_eq!(answer["command"], command["type"]);
        answer
    }

    /// The `data` of a `command` that must work.
    pub fn get(&mut self, command: Value) -> Value {
        let mut answer = self.ask(command);
        assert_eq!(answer["success"], true, "{answer}");
        answer["data"].take()
    }

    pub fn refused(&mut self, command: Value) -> String {
        let answer = self.ask(command);
        assert_eq!(answer["success"], false, "{answer}");
        answer["error"].as_str().unwrap().to_string()
    }

    pub fn prompt(&mut self, text: &str) -> Value {
        self.get(json!({"type": "prompt", "message": text}))
    }

    pub fn settled(&mut self) -> Value {
        self.until(json!({"type": "agent_settled"}))
    }

    /// Sends a Desktop RPC request and gives its answer.
    pub fn desktop(&mut self, method: &str, params: Value) -> Value {
        let request = json!({"schema": "gentle-shell.desktop-rpc/v1", "requestId": method,
            "method": method, "params": params});
        let taken = self.prompt(&format!("/gentle:desktop {request}"));
        assert_eq!(taken, json!({"disposition": "handled"}));
        loop {
            let part = json!({"method": "setWidget", "widgetKey": "gentle-desktop-rpc"});
            let answer = desktop_payload(&self.until(part));
            if answer["requestId"] == method {
                return answer;
            }
        }
    }

    /// The dialog shown next, answered with `answer`.
    pub fn dialog(&mut self, answer: Value) -> Value {
        let dialog = loop {
            let record = self.until(json!({"type": "extension_ui_request"}));
            if record["method"] != "setWidget" {
                break record;
            }
        };
        let mut response = json!({"type": "extension_ui_response", "id": dialog["id"]});
        for (key, value) in answer.as_object().unwrap() {
            response[key] = value.clone();
        }
        self.send(response);
        dialog
    }

    /// The records of `kind` so far.
    pub fn all(&self, kind: &str) -> Vec<&Value> {
        self.seen.iter().filter(|r| r["type"] == kind).collect()
    }

    /// The messages of the `role` that ended so far.
    pub fn messages(&self, role: &str) -> Vec<&Value> {
        let ended = self.all("message_end").into_iter();
        let ended = ended.map(|record| &record["message"]);
        ended.filter(|message| message["role"] == role).collect()
    }

    pub fn file(&mut self) -> PathBuf {
        let state = self.get(json!({"type": "get_state"}));
        state["sessionFile"].as_str().unwrap().into()
    }

    /// Ends its input.
    pub fn close(&mut self) {
        self.stdin = None;
    }

    /// Ends its input; the exit code and what it wrote to stderr.
    pub fn finish(mut self) -> (Option<i32>, String) {
        self.close();
        self.exit()
    }

    pub fn exit(&mut self) -> (Option<i32>, String) {
        let deadline = Instant::now() + WAIT;
        while self.child.try_wait().unwrap().is_none() {
            assert!(Instant::now() < deadline, "the translator doesn't end");
            std::thread::sleep(Duration::from_millis(20));
        }
        let mut stderr = String::new();
        let mut pipe = self.child.stderr.take().unwrap();
        std::io::Read::read_to_string(&mut pipe, &mut stderr).unwrap();
        (self.child.wait().unwrap().code(), stderr)
    }
}

impl Drop for Translator {
    fn drop(&mut self) {
        self.stdin = None;
        if std::thread::panicking() {
            let _ = self.child.kill();
        }
        let _ = self.child.wait();
    }
}

pub fn desktop_payload(widget: &Value) -> Value {
    let line = widget["widgetLines"][0].as_str().unwrap();
    serde_json::from_str(line).unwrap()
}

pub fn types(records: &[Value]) -> Vec<&str> {
    let kind = |r: &Value| r["type"] != "extension_ui_request";
    let records = records.iter().filter(|r| kind(r));
    records.map(|r| r["type"].as_str().unwrap()).collect()
}

pub fn entries(file: &Path) -> Vec<Value> {
    let text = std::fs::read_to_string(file).unwrap();
    let lines = text.lines();
    lines.map(|l| serde_json::from_str(l).unwrap()).collect()
}
