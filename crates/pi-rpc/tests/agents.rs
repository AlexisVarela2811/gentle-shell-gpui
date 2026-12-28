//! The translator (`agent-rpc`) from the outside: Pi's RPC lines in, Pi's
//! records out, and the session file. This test program plays both processes:
//! [`role`] runs the translator, and a stand-in `claude` that follows a script.
#![cfg(unix)]

use std::collections::VecDeque;
use std::io::{BufRead as _, BufReader, Write as _};
use std::os::unix::fs::PermissionsExt as _;
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{Receiver, channel};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

const WAIT: Duration = Duration::from_secs(60);

/// Not a test: what this program does when a test starts it as a process.
#[test]
fn role() {
    match std::env::var("GS_ROLE").as_deref() {
        Ok("translator") => {
            let args = std::env::var("GS_ARGS").unwrap();
            std::process::exit(pi_rpc::agents::run(serde_json::from_str(&args).unwrap()));
        }
        Ok("claude") => stand_in(Path::new(&std::env::var("GS_DIR").unwrap())),
        _ => {}
    }
}

// ── The stand-in claude ───────────────────────────────────────────────────

/// Plays `script-N.json`, N counting the starts. A step is `{"want": part,
/// "as": name}` (wait for a line that has `part`), `{"say": record}` (with
/// `$name/pointer` filled in from what was wanted), or `{"exit": code}`. The
/// questions every start asks are answered by themselves unless the script
/// opens with `"by hand"`. Then it reads until its input ends.
fn stand_in(dir: &Path) {
    let starts = std::fs::read_to_string(dir.join("starts")).unwrap();
    let script = dir.join(format!("script-{}.json", starts.lines().count()));
    let script = std::fs::read_to_string(script).unwrap_or("[]".into());
    let mut steps: VecDeque<Value> = serde_json::from_str(&script).unwrap();
    let by_hand = steps.pop_front_if(|step| step == "by hand").is_some();
    let received = std::fs::File::options()
        .append(true)
        .create(true)
        .open(dir.join("received"));
    let mut received = received.unwrap();
    let mut lines = std::io::stdin().lock().lines();
    let mut model = json!("claude-big-9");
    let mut next = || -> Option<Value> {
        loop {
            let line = lines.next()?.ok()?;
            writeln!(received, "{line}").unwrap();
            let line: Value = serde_json::from_str(&line).unwrap();
            if line["request"]["subtype"] == "set_model" && line["request"]["model"] != "nope" {
                model = line["request"]["model"].clone();
            }
            match (!by_hand).then(|| usual_answer(&line, &model)).flatten() {
                Some(answer) => say(&answer),
                None => return Some(line),
            }
        }
    };
    let mut known = serde_json::Map::new();
    for step in steps {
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
        } else if let Some(code) = step["exit"].as_i64() {
            eprintln!("{}", step["stderr"].as_str().unwrap_or_default());
            std::process::exit(code as i32);
        }
    }
    while next().is_some() {}
}

fn say(record: &Value) {
    let mut out = std::io::stdout().lock();
    writeln!(out, "{record}").unwrap();
    out.flush().unwrap();
}

/// Whether `value` has everything `part` says.
fn has(value: &Value, part: &Value) -> bool {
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

fn usual_answer(line: &Value, model: &Value) -> Option<Value> {
    let answer = match line["request"]["subtype"].as_str()? {
        "initialize" => json!({
            "current_permission_mode": "default",
            "commands": [
                {"name": "review", "description": "Review the diff"},
                {"name": "clear", "description": "Start over"},
            ],
            "models": [
                {"value": "default", "resolvedModel": "claude-big-9", "displayName": "Default"},
                {"value": "big", "resolvedModel": "claude-big-9", "displayName": "Big 9",
                 "supportsEffort": true, "supportedEffortLevels": ["low", "high", "max"]},
                {"value": "small", "resolvedModel": "claude-small-9", "displayName": "Small 9"},
            ],
        }),
        "get_settings" => {
            let effort = (model == "claude-big-9").then_some("high");
            json!({"applied": {"model": model, "effort": effort}})
        }
        "get_context_usage" => json!({"totalTokens": 100, "maxTokens": 2000}),
        _ => return None,
    };
    Some(ok(&line["request_id"], answer))
}

/// Claude's successful answer to a control request.
fn ok(id: &Value, answer: Value) -> Value {
    json!({"type": "control_response",
        "response": {"subtype": "success", "request_id": id, "response": answer}})
}

// ── What claude says, as recorded from 2.1.354, cut to what matters ───────

fn event(event: Value) -> Value {
    json!({"say": {"type": "stream_event", "event": event, "parent_tool_use_id": null}})
}

/// One whole message of the model, streamed: text, thinking and tool uses.
fn message(id: &str, blocks: &[Value]) -> Vec<Value> {
    let model = "claude-big-9";
    let mut steps = vec![event(json!({"type": "message_start",
        "message": {"id": id, "model": model, "role": "assistant", "content": []}}))];
    for (index, block) in blocks.iter().enumerate() {
        let (empty, deltas) = match block["type"].as_str().unwrap() {
            "text" => {
                let text = block["text"].as_str().unwrap();
                let (a, b) = text.split_at(text.len() / 2);
                let delta = |text| json!({"type": "text_delta", "text": text});
                (
                    json!({"type": "text", "text": ""}),
                    vec![delta(a), delta(b)],
                )
            }
            "thinking" => (
                json!({"type": "thinking", "thinking": ""}),
                vec![json!({"type": "thinking_delta", "thinking": block["thinking"]})],
            ),
            _ => (
                json!({"type": "tool_use", "id": block["id"], "name": block["name"], "input": {}}),
                vec![json!({"type": "input_json_delta", "partial_json": "{"})],
            ),
        };
        steps.push(event(
            json!({"type": "content_block_start", "index": index, "content_block": empty}),
        ));
        for delta in deltas {
            steps.push(event(
                json!({"type": "content_block_delta", "index": index, "delta": delta}),
            ));
        }
        steps.push(
            json!({"say": {"type": "assistant", "parent_tool_use_id": null,
            "message": {"id": id, "model": model, "role": "assistant", "content": [block]}}}),
        );
        steps.push(event(json!({"type": "content_block_stop", "index": index})));
    }
    let tools = blocks.iter().any(|block| block["type"] == "tool_use");
    let stop = if tools { "tool_use" } else { "end_turn" };
    steps.push(event(
        json!({"type": "message_delta", "delta": {"stop_reason": stop},
        "usage": {"input_tokens": 10, "output_tokens": 5,
            "cache_read_input_tokens": 70, "cache_creation_input_tokens": 15}}),
    ));
    steps.push(event(json!({"type": "message_stop"})));
    steps
}

fn text(text: &str) -> Value {
    json!({"type": "text", "text": text})
}

fn tool(id: &str, name: &str, input: Value) -> Value {
    json!({"type": "tool_use", "id": id, "name": name, "input": input})
}

fn tool_result(id: &str, content: Value, structured: Value) -> Value {
    json!({"say": {"type": "user", "parent_tool_use_id": null, "tool_use_result": structured,
        "message": {"role": "user", "content": [
            {"type": "tool_result", "tool_use_id": id, "content": content}]}}})
}

fn can_use(request: &str, id: &str, name: &str, input: Value, suggestions: Value) -> Value {
    json!({"say": {"type": "control_request", "request_id": request, "request": {
        "subtype": "can_use_tool", "tool_name": name, "input": input, "tool_use_id": id,
        "permission_suggestions": suggestions}}})
}

fn done(cost: f64) -> Value {
    json!({"say": {"type": "result", "subtype": "success", "is_error": false,
        "terminal_reason": "completed", "total_cost_usd": cost}})
}

fn stopped() -> Value {
    json!({"say": {"type": "result", "subtype": "error_during_execution", "is_error": true,
        "terminal_reason": "aborted_streaming", "total_cost_usd": 0.0,
        "errors": ["[ede_diagnostic] result_type=user"]}})
}

fn want_user(name: &str) -> Value {
    json!({"want": {"type": "user"}, "as": name})
}

fn want_control(subtype: &str, name: &str) -> Value {
    json!({"want": {"type": "control_request", "request": {"subtype": subtype}}, "as": name})
}

fn say_ok(name: &str, answer: Value) -> Value {
    json!({"say": ok(&json!(format!("${name}/request_id")), answer)})
}

/// Claude takes in the message wanted as `name`.
fn replay(name: &str) -> Value {
    json!({"say": {"type": "user", "isReplay": true, "parent_tool_use_id": null,
        "uuid": format!("${name}/uuid"), "message": format!("${name}/message")}})
}

/// A turn that answers one prompt with `answer`.
fn answers(answer: &str) -> Vec<Value> {
    let mut steps = vec![want_user("p"), replay("p")];
    steps.extend(message("m", &[text(answer)]));
    steps.push(done(0.25));
    steps
}

// ── The translator under test ─────────────────────────────────────────────

struct Folder(PathBuf);

impl Folder {
    fn new() -> Self {
        static NEXT: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
        let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("gs-agents-{}-{n}", std::process::id()));
        std::fs::create_dir_all(dir.join("work")).unwrap();
        let folder = Self(dunce::canonicalize(dir).unwrap());
        // The stand-in needs its role and to say what it was started with.
        let claude = folder.0.join("claude");
        let program = std::env::current_exe().unwrap();
        let script = format!(
            "#!/bin/sh\ncd '{dir}'\nif [ \"$1\" = --version ]; then echo '9.9.9 (Claude Code)'; exit; fi\n\
             echo $$ >> starts\nprintf '%s\\n' \"$@\" > args\nenv > env\n\
             GS_ROLE=claude GS_DIR='{dir}' exec '{program}' role --exact --nocapture -q\n",
            dir = folder.0.display(),
            program = program.display(),
        );
        std::fs::write(&claude, script).unwrap();
        std::fs::set_permissions(&claude, std::fs::Permissions::from_mode(0o755)).unwrap();
        folder
    }

    /// What the stand-in does on its `start`th start.
    fn script(&self, start: usize, steps: &[Value]) -> &Self {
        let path = self.0.join(format!("script-{start}.json"));
        std::fs::write(path, Value::from(steps).to_string()).unwrap();
        self
    }

    fn args(&self, more: &[&str]) -> String {
        let sessions = self.0.join("sessions").display().to_string();
        let claude = self.0.join("claude").display().to_string();
        let mut args = vec!["claude", "--mode", "rpc", "--sessions", &sessions];
        args.extend(["--program", &claude]);
        args.extend(more);
        json!(args).to_string()
    }

    fn start(&self) -> Translator {
        self.start_with(&[])
    }

    fn start_with(&self, more: &[&str]) -> Translator {
        Translator::spawn(self, &self.args(more))
    }

    /// The lines claude was sent, in all its starts.
    fn received(&self) -> Vec<Value> {
        let lines = std::fs::read_to_string(self.0.join("received")).unwrap_or_default();
        let lines = lines.lines();
        lines.map(|l| serde_json::from_str(l).unwrap()).collect()
    }

    fn received_users(&self) -> Vec<Value> {
        let mut lines = self.received();
        lines.retain(|line| line["type"] == "user");
        lines.into_iter().map(|mut l| l["message"].take()).collect()
    }

    /// What claude was answered to its request `id`.
    fn answered(&self, id: &str) -> Value {
        let mut lines = self.received().into_iter();
        let answer = lines.find(|line| line["response"]["request_id"] == id);
        answer.unwrap()["response"]["response"].take()
    }

    fn read(&self, name: &str) -> String {
        std::fs::read_to_string(self.0.join(name)).unwrap()
    }

    fn claude_pid(&self) -> String {
        self.read("starts").lines().last().unwrap().to_string()
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

struct Translator {
    child: Child,
    stdin: Option<ChildStdin>,
    lines: Receiver<Value>,
    /// Every record so far, but the responses.
    seen: Vec<Value>,
    next: u32,
}

impl Translator {
    fn spawn(folder: &Folder, args: &str) -> Self {
        let mut child = Command::new(std::env::current_exe().unwrap())
            .args(["role", "--exact", "--nocapture", "-q"])
            .env("GS_ROLE", "translator")
            .env("GS_ARGS", args)
            .env("CLAUDE_AGENT_SDK_VERSION", "1.0")
            .current_dir(folder.0.join("work"))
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

    fn send(&mut self, record: Value) {
        writeln!(self.stdin.as_mut().unwrap(), "{record}").unwrap();
    }

    /// Reads up to the record that has `part`, and gives it.
    fn until(&mut self, part: Value) -> Value {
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
    fn ask(&mut self, mut command: Value) -> Value {
        self.next += 1;
        let id = format!("gs-{}", self.next);
        command["id"] = json!(id);
        self.send(command.clone());
        let answer = self.until(json!({"type": "response", "id": id}));
        assert_eq!(answer["command"], command["type"]);
        answer
    }

    /// The `data` of a `command` that must work.
    fn get(&mut self, command: Value) -> Value {
        let mut answer = self.ask(command);
        assert_eq!(answer["success"], true, "{answer}");
        answer["data"].take()
    }

    fn refused(&mut self, command: Value) -> String {
        let answer = self.ask(command);
        assert_eq!(answer["success"], false, "{answer}");
        answer["error"].as_str().unwrap().to_string()
    }

    fn prompt(&mut self, text: &str) -> Value {
        self.get(json!({"type": "prompt", "message": text}))
    }

    fn settled(&mut self) -> Value {
        self.until(json!({"type": "agent_settled"}))
    }

    /// Sends a Desktop RPC request and gives its answer.
    fn desktop(&mut self, method: &str, params: Value) -> Value {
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
    fn dialog(&mut self, answer: Value) -> Value {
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
    fn all(&self, kind: &str) -> Vec<&Value> {
        self.seen.iter().filter(|r| r["type"] == kind).collect()
    }

    /// The messages of the `role` that ended so far.
    fn messages(&self, role: &str) -> Vec<&Value> {
        let ended = self.all("message_end").into_iter();
        let ended = ended.map(|record| &record["message"]);
        ended.filter(|message| message["role"] == role).collect()
    }

    fn file(&mut self) -> PathBuf {
        let state = self.get(json!({"type": "get_state"}));
        state["sessionFile"].as_str().unwrap().into()
    }

    /// Ends its input; the exit code and what it wrote to stderr.
    fn finish(mut self) -> (Option<i32>, String) {
        self.stdin = None;
        self.exit()
    }

    fn exit(&mut self) -> (Option<i32>, String) {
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

fn desktop_payload(widget: &Value) -> Value {
    let line = widget["widgetLines"][0].as_str().unwrap();
    serde_json::from_str(line).unwrap()
}

fn types(records: &[Value]) -> Vec<&str> {
    let kind = |r: &Value| r["type"] != "extension_ui_request";
    let records = records.iter().filter(|r| kind(r));
    records.map(|r| r["type"].as_str().unwrap()).collect()
}

fn entries(file: &Path) -> Vec<Value> {
    let text = std::fs::read_to_string(file).unwrap();
    let lines = text.lines();
    lines.map(|l| serde_json::from_str(l).unwrap()).collect()
}

fn alive(pid: &str) -> bool {
    let kill = Command::new("kill")
        .args(["-0", pid])
        .stderr(Stdio::null())
        .status();
    kill.unwrap().success()
}

// ── Starting and ending ───────────────────────────────────────────────────

#[test]
fn claude_starts_as_the_users_own_with_the_harness_it_is_given() {
    let folder = Folder::new();
    let mut pi = folder.start_with(&[
        "--mcp-config",
        "/h/mcp.json",
        "--settings",
        "/h/settings.json",
        "--plugin-dir",
        "/h/plugin",
        "--append-system-prompt-file",
        "/h/prompt.md",
    ]);
    pi.get(json!({"type": "get_available_models"}));
    let args = folder.read("args");
    let args: Vec<&str> = args.lines().collect();
    let pair = |name: &str, value: &str| args.windows(2).any(|pair| pair == [name, value]);
    assert!(pair("--input-format", "stream-json"));
    assert!(pair("--output-format", "stream-json"));
    assert!(pair("--permission-prompt-tool", "stdio"));
    assert!(pair("--setting-sources", "project,local"));
    assert!(args.contains(&"--strict-mcp-config"));
    assert!(pair("--mcp-config", "/h/mcp.json"));
    assert!(pair("--settings", "/h/settings.json"));
    assert!(pair("--plugin-dir", "/h/plugin"));
    assert!(pair("--append-system-prompt-file", "/h/prompt.md"));
    assert!(!args.contains(&"--resume"));
    let env = folder.read("env");
    assert!(env.contains("CLAUDE_CODE_ENTRYPOINT=gentle-shell\n"));
    assert!(!env.contains("CLAUDE_AGENT_SDK_VERSION"));
}

#[test]
fn version_answers_and_ends() {
    let folder = Folder::new();
    let claude = folder.0.join("claude").display().to_string();
    let args = json!(["claude", "--program", claude, "--version"]).to_string();
    let mut pi = Translator::spawn(&folder, &args);
    let mut out = pi.child.stderr.take().unwrap();
    assert_eq!(pi.child.wait().unwrap().code(), Some(0));
    let mut stderr = String::new();
    std::io::Read::read_to_string(&mut out, &mut stderr).unwrap();
    assert_eq!(stderr, "");
    assert!(!folder.0.join("starts").exists(), "no session started");
}

#[test]
fn arguments_it_does_not_know_are_refused() {
    for (args, reason) in [
        (json!([]), "agent-rpc: usage: agent-rpc claude"),
        (json!(["other"]), "agent-rpc: unknown agent \"other\""),
        (
            json!(["claude", "--mode", "text", "--sessions", "/x"]),
            "agent-rpc: --mode takes rpc",
        ),
        (
            json!(["claude", "--what"]),
            "agent-rpc: unknown option --what",
        ),
        (
            json!(["claude", "--mode", "rpc"]),
            "agent-rpc: --sessions DIR or --session FILE is needed",
        ),
    ] {
        let folder = Folder::new();
        let (code, stderr) = Translator::spawn(&folder, &args.to_string()).finish();
        assert_eq!(code, Some(2), "{args}");
        assert!(stderr.starts_with(reason), "{stderr}");
    }
}

#[test]
fn state_and_messages_do_not_wait_for_claude() {
    let folder = Folder::new();
    folder.script(1, &[json!("by hand")]);
    let mut pi = folder.start();
    let state = pi.get(json!({"type": "get_state"}));
    assert!(state["sessionId"].is_string());
    assert_eq!(state["model"]["provider"], "anthropic");
    assert_eq!(state["isStreaming"], false);
    assert_eq!(state["isCompacting"], false);
    let name = state["sessionFile"].as_str().unwrap();
    assert!(name.starts_with(folder.0.join("sessions").join("--").to_str().unwrap()));
    assert!(name.ends_with(&format!("_{}.jsonl", state["sessionId"].as_str().unwrap())));
    let messages = pi.get(json!({"type": "get_messages"}));
    assert_eq!(messages, json!({"messages": []}));
    assert!(!Path::new(name).exists(), "nothing said, nothing written");
}

#[test]
fn it_ends_with_its_input_and_claude_with_it() {
    let folder = Folder::new();
    let mut pi = folder.start();
    pi.get(json!({"type": "get_available_models"}));
    assert_eq!(pi.finish().0, Some(0));
    assert!(!alive(&folder.claude_pid()));
}

#[test]
fn a_signal_ends_claude_too() {
    let folder = Folder::new();
    folder.script(1, &[want_user("p"), json!({"want": {"never": 1}})]);
    let mut pi = folder.start();
    pi.prompt("work");
    let pid = pi.child.id().to_string();
    Command::new("kill").args(["-TERM", &pid]).status().unwrap();
    assert_eq!(pi.exit().0, Some(143));
    assert!(!alive(&folder.claude_pid()));
}

#[test]
fn when_claude_dies_it_fails_with_the_reason() {
    let folder = Folder::new();
    folder.script(
        1,
        &[
            want_user("p"),
            json!({"exit": 3, "stderr": "out of memory"}),
        ],
    );
    let mut pi = folder.start();
    pi.prompt("hello");
    assert_eq!(pi.settled()["aborted"], false);
    let (code, stderr) = pi.exit();
    assert_eq!(code, Some(1));
    assert!(stderr.contains("Claude ended: out of memory"), "{stderr}");
}

#[test]
fn a_missing_claude_is_said() {
    let folder = Folder::new();
    let args = json!(["claude", "--sessions", "/x", "--program", "/no/claude"]).to_string();
    let (code, stderr) = Translator::spawn(&folder, &args).finish();
    assert_eq!(code, Some(1));
    assert!(stderr.contains("Couldn't start /no/claude"), "{stderr}");
}

// ── What the app asks ─────────────────────────────────────────────────────

#[test]
fn models_levels_and_commands_are_claudes() {
    let folder = Folder::new();
    let mut pi = folder.start();
    let data = pi.get(json!({"type": "get_available_models"}));
    let models = data["models"].as_array().unwrap();
    let ids: Vec<_> = models.iter().map(|m| m["id"].as_str().unwrap()).collect();
    assert_eq!(ids, ["claude-big-9", "claude-small-9"], "each model once");
    assert_eq!(models[0]["name"], "Big 9");
    assert_eq!(models[0]["provider"], "anthropic");
    assert_eq!(models[0]["input"], json!(["text", "image"]));
    let levels = gentle_core::profiles::thinking_levels(&models[0]);
    assert_eq!(levels, ["low", "high", "max"]);
    let data = pi.get(json!({"type": "get_available_thinking_levels"}));
    assert_eq!(data, json!({"levels": ["low", "high", "max"]}));
    let data = pi.get(json!({"type": "get_commands"}));
    let commands = data["commands"].as_array().unwrap();
    let names: Vec<_> = commands
        .iter()
        .map(|c| c["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, ["review", "gentle:desktop"]);
    let state = pi.get(json!({"type": "get_state"}));
    assert_eq!(state["model"]["id"], "claude-big-9");
    assert_eq!(state["model"]["contextWindow"], 2000);
    assert_eq!(state["thinkingLevel"], "high");
}

#[test]
fn a_command_it_does_not_know_is_refused() {
    let folder = Folder::new();
    let mut pi = folder.start();
    for command in ["export_html", "fork", "bash", "made_up"] {
        let error = pi.refused(json!({"type": command}));
        assert_eq!(error, format!("{command} isn't available with Claude"));
    }
    // Pi's own commands never reach the model.
    let error = pi.refused(json!({"type": "prompt", "message": "/gentle:mode yolo"}));
    assert_eq!(error, "/gentle:mode isn't available with Claude");
    let taken = pi.prompt("/gentle-ui:event {\"op\":\"mode\",\"mode\":\"auto\"}");
    assert_eq!(taken["disposition"], "handled");
    let error = pi.refused(json!({"type": "prompt", "message": "/clear"}));
    assert_eq!(error, "Start a new session instead of /clear");
    assert!(folder.received_users().is_empty());
}

#[test]
fn desktop_rpc_answers_every_method() {
    let folder = Folder::new();
    let mut pi = folder.start();
    let answer = pi.desktop("capabilities", json!({}));
    assert_eq!(answer["schema"], "gentle-shell.desktop-rpc/v1");
    assert_eq!(answer["kind"], "response");
    assert_eq!(answer["ok"], true);
    let methods = answer["data"]["methods"].as_array().unwrap();
    for method in [
        "capabilities",
        "get_snapshot",
        "get_permission_mode",
        "set_permission_mode",
        "list_subagents",
        "cancel_subagent",
    ] {
        assert!(methods.contains(&json!(method)), "{method}");
    }
    let answer = pi.desktop("get_snapshot", json!({}));
    assert_eq!(answer["data"], json!({"sequence": 0, "state": {}}));
    let answer = pi.desktop("list_subagents", json!({}));
    assert_eq!(answer["data"], json!({"agents": []}));
    let answer = pi.desktop("list_jobs", json!({}));
    assert_eq!(answer["ok"], false);
    assert_eq!(answer["error"]["code"], "unsupported_method");
}

// ── A turn ────────────────────────────────────────────────────────────────

#[test]
fn a_prompt_streams_and_is_saved() {
    let folder = Folder::new();
    let mut steps = vec![want_user("p"), replay("p")];
    let thought = json!({"type": "thinking", "thinking": "Easy."});
    steps.extend(message("m", &[thought, text("Hello you")]));
    steps.push(done(0.25));
    folder.script(1, &steps);
    let mut pi = folder.start();
    let file = pi.file();
    pi.get(json!({"type": "get_available_models"}));
    assert_eq!(pi.prompt("hi"), json!({"disposition": "started"}));
    assert_eq!(
        pi.settled(),
        json!({"type": "agent_settled", "aborted": false})
    );
    // Before the run, the effort claude has.
    assert_eq!(
        pi.seen[0],
        json!({"type": "thinking_level_changed", "level": "high"})
    );
    assert_eq!(
        types(&pi.seen[1..]),
        [
            "agent_start",
            "turn_start",
            "message_start",
            "message_end",
            "message_start",
            "message_update",
            "message_update",
            "message_update",
            "message_update",
            "message_update",
            "message_update",
            "message_update",
            "message_end",
            "turn_end",
            "agent_end",
            "agent_settled",
        ]
    );
    let updates = pi.all("message_update").into_iter();
    let updates: Vec<_> = updates
        .map(|u| u["assistantMessageEvent"].clone())
        .collect();
    assert_eq!(
        updates,
        [
            json!({"type": "thinking_start", "contentIndex": 0}),
            json!({"type": "thinking_delta", "contentIndex": 0, "delta": "Easy."}),
            json!({"type": "thinking_end", "contentIndex": 0, "content": "Easy."}),
            json!({"type": "text_start", "contentIndex": 1}),
            json!({"type": "text_delta", "contentIndex": 1, "delta": "Hell"}),
            json!({"type": "text_delta", "contentIndex": 1, "delta": "o you"}),
            json!({"type": "text_end", "contentIndex": 1, "content": "Hello you"}),
        ]
    );
    let user = pi.messages("user")[0].clone();
    assert_eq!(user["content"], "hi");
    let said = pi.messages("assistant")[0].clone();
    assert_eq!(
        said["content"],
        json!([{"type": "thinking", "thinking": "Easy."}, {"type": "text", "text": "Hello you"}])
    );
    assert_eq!(said["stopReason"], "stop");
    assert_eq!(said["usage"]["totalTokens"], 100);
    let state = pi.get(json!({"type": "get_state"}));
    assert_eq!(said["model"], state["model"]["id"]);
    assert_eq!(said["provider"], state["model"]["provider"]);

    let data = pi.get(json!({"type": "get_messages"}));
    assert_eq!(data["messages"], json!([user, said]));
    let entries = entries(&file);
    assert_eq!(entries[0]["type"], "session");
    assert_eq!(entries[0]["version"], 3);
    assert_eq!(entries[0]["id"], state["sessionId"]);
    let work = folder.0.join("work");
    assert_eq!(entries[0]["cwd"], work.to_str().unwrap());
    assert_eq!(entries[0]["gentleAgent"]["kind"], "claude");
    let args = folder.read("args");
    let native = entries[0]["gentleAgent"]["session"].as_str().unwrap();
    assert!(args.contains(&format!("--session-id\n{native}\n")));
    let text = std::fs::read_to_string(&file).unwrap();
    let read = gentle_core::sessions::branch::messages(&text).unwrap();
    assert_eq!(read, [user, said], "as Pi reads it");
    let mode = std::fs::metadata(&file).unwrap().permissions().mode();
    assert_eq!(mode & 0o077, 0, "only its owner reads it");

    let data = pi.get(json!({"type": "get_last_assistant_text"}));
    assert_eq!(data, json!({"text": "Hello you"}));
    let stats = pi.get(json!({"type": "get_session_stats"}));
    assert_eq!(stats["cost"], 0.25);
    assert_eq!(stats["userMessages"], 1);
    assert_eq!(stats["assistantMessages"], 1);
    assert_eq!(stats["totalMessages"], 2);
    assert_eq!(
        stats["tokens"],
        json!({"input": 10, "output": 5, "cacheRead": 70, "cacheWrite": 15, "total": 100})
    );
    assert_eq!(
        stats["contextUsage"],
        json!({"tokens": 100, "contextWindow": 2000, "percent": 5.0})
    );
}

#[test]
fn images_go_to_claude_and_show() {
    let folder = Folder::new();
    folder.script(1, &answers("A cat"));
    let mut pi = folder.start();
    pi.get(json!({"type": "prompt", "message": "what is it",
        "images": [{"type": "image", "data": "QUJD", "mimeType": "image/png"}]}));
    pi.settled();
    assert_eq!(
        folder.received_users(),
        [json!({"role": "user", "content": [
            {"type": "image", "source":
                {"type": "base64", "media_type": "image/png", "data": "QUJD"}},
            {"type": "text", "text": "what is it"}]})]
    );
    assert_eq!(
        pi.messages("user")[0]["content"],
        json!([{"type": "text", "text": "what is it"},
            {"type": "image", "data": "QUJD", "mimeType": "image/png"}])
    );
}

#[test]
fn what_claude_says_to_itself_is_not_the_user() {
    let folder = Folder::new();
    let command = |content: &str| {
        json!({"say": {"type": "user", "isReplay": true, "uuid": "other",
            "message": {"role": "user", "content": content}}})
    };
    let output = json!({"say": {"type": "assistant", "parent_tool_use_id": null,
        "local_command_run": {"command": "context"},
        "message": {"id": "l", "model": "<synthetic>", "content": [text("## Context Usage")]}}});
    folder.script(
        1,
        &[
            want_user("p"),
            command("<local-command-stdout>Set model</local-command-stdout>"),
            output,
            replay("p"),
            done(0.0),
        ],
    );
    let mut pi = folder.start();
    pi.get(json!({"type": "get_available_models"}));
    pi.prompt("/context");
    pi.settled();
    assert_eq!(pi.messages("user").len(), 1);
    assert_eq!(pi.messages("user")[0]["content"], "/context");
    // A local command's answer still shows, under the session's model.
    let said = pi.messages("assistant");
    assert_eq!(said.len(), 1);
    assert_eq!(said[0]["content"], json!([text("## Context Usage")]));
    assert_eq!(said[0]["model"], "claude-big-9");
}

#[test]
fn a_turn_claude_starts_by_itself_shows() {
    let folder = Folder::new();
    let mut steps = answers("Started.");
    steps.extend(message("m2", &[text("It finished.")]));
    steps.push(done(0.5));
    folder.script(1, &steps);
    let mut pi = folder.start();
    pi.prompt("start it");
    pi.settled();
    pi.settled();
    assert_eq!(pi.all("agent_start").len(), 2);
    assert_eq!(pi.messages("assistant").len(), 2);
}

#[test]
fn not_being_logged_in_says_what_to_run() {
    let folder = Folder::new();
    let error = "Not logged in · Please run /login";
    folder.script(
        1,
        &[
            want_user("p"),
            json!({"say": {"type": "assistant", "parent_tool_use_id": null,
                "error": "authentication_failed", "is_api_error_message": true,
                "message": {"id": "e", "model": "<synthetic>", "content": [text(error)]}}}),
            json!({"say": {"type": "result", "subtype": "success", "is_error": true,
                "terminal_reason": "api_error", "result": error, "total_cost_usd": 0}}),
        ],
    );
    let mut pi = folder.start();
    pi.prompt("hi");
    assert_eq!(pi.settled()["aborted"], false);
    let said = pi.messages("assistant");
    assert_eq!(said.len(), 1);
    assert_eq!(said[0]["stopReason"], "error");
    assert_eq!(
        said[0]["errorMessage"],
        format!("{error}\nRun `claude auth login` in a terminal, then send your message again.")
    );
}

#[test]
fn a_turn_that_fails_says_why() {
    let folder = Folder::new();
    folder.script(
        1,
        &[
            want_user("p"),
            json!({"say": {"type": "system", "subtype": "api_retry", "attempt": 1,
                "max_retries": 10, "retry_delay_ms": 500, "error": "overloaded"}}),
            json!({"say": {"type": "result", "subtype": "error_max_turns", "is_error": true,
                "errors": ["Reached the most turns"], "total_cost_usd": 0}}),
        ],
    );
    let mut pi = folder.start();
    pi.prompt("hi");
    pi.settled();
    let retry = pi.all("auto_retry_start")[0];
    assert_eq!(retry["attempt"], 1);
    assert_eq!(retry["maxAttempts"], 10);
    assert_eq!(retry["errorMessage"], "overloaded");
    let end = pi.all("auto_retry_end")[0];
    assert_eq!(end["success"], false);
    assert_eq!(end["finalError"], "Reached the most turns");
    assert_eq!(
        pi.messages("assistant")[0]["errorMessage"],
        "Reached the most turns"
    );
}

// ── Tools, permissions and questions ──────────────────────────────────────

#[test]
fn tools_show_as_pis_cards() {
    let folder = Folder::new();
    let path = "/w/a.txt";
    let mut steps = vec![want_user("p"), replay("p")];
    steps.extend(message(
        "m",
        &[
            tool(
                "t1",
                "Bash",
                json!({"command": "ls", "description": "List"}),
            ),
            tool("t2", "Read", json!({"file_path": path})),
        ],
    ));
    steps.extend([
        tool_result("t1", json!("a.txt"), json!({"stdout": "a.txt"})),
        tool_result(
            "t2",
            json!("1\thola\n2\t"),
            json!({"type": "text", "file": {"content": "hola\n"}}),
        ),
    ]);
    steps.extend(message(
        "m2",
        &[
            tool(
                "t3",
                "Edit",
                json!({"file_path": path, "old_string": "hola", "new_string": "chau"}),
            ),
            tool("t4", "mcp__engram__mem_save", json!({"title": "x"})),
        ],
    ));
    steps.extend([
        tool_result(
            "t3",
            json!("The file has been updated"),
            json!({"structuredPatch": [{"oldStart": 9, "oldLines": 3, "newStart": 9, "newLines": 3,
                "lines": [" uno", "-hola", "+chau", " dos"]}]}),
        ),
        json!({"say": {"type": "user", "parent_tool_use_id": null, "message": {"role": "user",
            "content": [{"type": "tool_result", "tool_use_id": "t4", "is_error": true,
                "content": [text("no"), {"type": "image", "source":
                    {"type": "base64", "media_type": "image/png", "data": "QUJD"}}]}]}}}),
    ]);
    steps.extend(message("m3", &[text("Done")]));
    steps.push(done(0.1));
    folder.script(1, &steps);
    let mut pi = folder.start();
    pi.prompt("go");
    pi.settled();

    let starts = pi.all("tool_execution_start").into_iter();
    let starts: Vec<_> = starts
        .map(|r| {
            (
                r["toolCallId"].clone(),
                r["toolName"].clone(),
                r["args"].clone(),
            )
        })
        .collect();
    let edits = json!([{"oldText": "hola", "newText": "chau"}]);
    assert_eq!(
        starts,
        [
            (
                json!("t1"),
                json!("bash"),
                json!({"command": "ls", "description": "List"})
            ),
            (json!("t2"), json!("read"), json!({"path": path})),
            (
                json!("t3"),
                json!("edit"),
                json!({"path": path, "edits": edits})
            ),
            (json!("t4"), json!("mem_save"), json!({"title": "x"})),
        ]
    );
    let ends = pi.all("tool_execution_end");
    assert_eq!(
        ends[0]["result"],
        json!({"content": [text("a.txt")], "details": {}})
    );
    assert_eq!(ends[0]["isError"], false);
    assert!(ends[0]["durationMs"].is_u64());
    assert_eq!(ends[1]["result"]["content"], json!([text("hola\n")]));
    let diff = "  9 uno\n-10 hola\n+10 chau\n 11 dos";
    assert_eq!(ends[2]["result"]["details"], json!({"diff": diff}));
    assert_eq!(ends[3]["isError"], true);
    let image = json!({"type": "image", "data": "QUJD", "mimeType": "image/png"});
    assert_eq!(ends[3]["result"]["content"], json!([text("no"), image]));

    // The message that calls a tool ends before the tool starts.
    let order = types(&pi.seen);
    let first = order.iter().position(|t| *t == "tool_execution_start");
    assert_eq!(order[first.unwrap() - 1], "message_end");
    let call = &pi.messages("assistant")[0];
    assert_eq!(call["stopReason"], "toolUse");
    assert_eq!(
        call["content"][0],
        json!({"type": "toolCall", "id": "t1", "name": "bash",
            "arguments": {"command": "ls", "description": "List"}})
    );
    let results = pi.messages("toolResult");
    assert_eq!(results.len(), 4);
    assert_eq!(results[2]["toolCallId"], "t3");
    assert_eq!(results[2]["toolName"], "edit");
    assert_eq!(results[2]["details"]["diff"], diff);
    let (seen, starts) = (pi.all("turn_start").len(), pi.all("turn_end").len());
    assert_eq!((seen, starts), (3, 3));
    let saved = pi.get(json!({"type": "get_messages"}));
    assert_eq!(saved["messages"][5]["details"]["diff"], diff);
    let stats = pi.get(json!({"type": "get_session_stats"}));
    assert_eq!(stats["toolCalls"], 4);
    assert_eq!(stats["toolResults"], 4);
}

#[test]
fn a_todo_list_is_pis_todo() {
    let folder = Folder::new();
    let todos = json!({"todos": [
        {"content": "One", "status": "completed", "activeForm": "Doing one"},
        {"content": "Two", "status": "in_progress", "activeForm": "Doing two"}]});
    let mut steps = vec![want_user("p")];
    steps.extend(message("m", &[tool("t1", "TodoWrite", todos)]));
    steps.push(tool_result("t1", json!("ok"), json!({})));
    steps.push(done(0.0));
    folder.script(1, &steps);
    let mut pi = folder.start();
    pi.prompt("go");
    pi.settled();
    let end = pi.all("tool_execution_end")[0];
    assert_eq!(end["toolName"], "todo");
    let tasks = gentle_core::tools::todo_tasks(&end["result"]["details"]).unwrap();
    let tasks: Vec<_> = tasks.iter().map(|t| (&*t.title, &*t.status)).collect();
    assert_eq!(tasks, [("One", "done"), ("Two", "in_progress")]);
}

/// A turn whose tool `t1` asks for permission as `r1`, before the message
/// that calls it has ended, as claude does.
fn asks_permission(name: &str, input: Value, suggestions: Value) -> Vec<Value> {
    let mut steps = vec![want_user("p"), replay("p")];
    let mut said = message("m", &[tool("t1", name, input.clone())]);
    let end = said.split_off(said.len() - 3);
    steps.extend(said);
    steps.push(can_use("r1", "t1", name, input, suggestions));
    steps.extend(end);
    steps.push(json!({"want": {"type": "control_response"}}));
    steps.push(tool_result("t1", json!("ran"), json!({})));
    steps.push(done(0.0));
    steps
}

#[test]
fn a_permission_is_a_dialog() {
    let input = json!({"command": "touch b.txt"});
    let rule = |destination: &str| {
        json!({"type": "addRules", "behavior": "allow", "destination": destination,
            "rules": [{"toolName": "Bash", "ruleContent": "touch b.txt"}]})
    };
    let mode = json!({"type": "setMode", "mode": "acceptEdits", "destination": "session"});
    let suggestions = json!([rule("localSettings"), mode]);
    for (answer, response) in [
        (
            json!({"value": "Allow once"}),
            json!({"behavior": "allow", "updatedInput": input}),
        ),
        (
            json!({"value": "Allow for this session"}),
            // Only the rule, and never written in the project's settings.
            json!({"behavior": "allow", "updatedInput": input,
                "updatedPermissions": [rule("session")]}),
        ),
        (
            json!({"value": "Deny"}),
            json!({"behavior": "deny", "message": "The user denied this."}),
        ),
        (
            json!({"cancelled": true}),
            json!({"behavior": "deny", "message": "The user denied this."}),
        ),
    ] {
        let folder = Folder::new();
        folder.script(
            1,
            &asks_permission("Bash", input.clone(), suggestions.clone()),
        );
        let mut pi = folder.start();
        pi.prompt("go");
        let dialog = pi.dialog(answer);
        assert_eq!(dialog["method"], "select");
        assert_eq!(dialog["title"], "Allow Bash? touch b.txt");
        assert_eq!(
            dialog["options"],
            json!(["Allow once", "Allow for this session", "Deny"])
        );
        assert_eq!(
            pi.all("tool_execution_start").len(),
            1,
            "its card came first"
        );
        pi.settled();
        assert_eq!(folder.answered("r1"), response);
    }
}

#[test]
fn a_permission_without_rules_offers_what_claude_suggests() {
    let input = json!({"file_path": "/w/a.txt", "old_string": "a", "new_string": "b"});
    let mode = json!({"type": "setMode", "mode": "acceptEdits", "destination": "session"});
    let folder = Folder::new();
    folder.script(1, &asks_permission("Edit", input, json!([mode])));
    let mut pi = folder.start();
    pi.prompt("go");
    let dialog = pi.dialog(json!({"value": "Allow for this session"}));
    assert_eq!(dialog["title"], "Allow Edit? /w/a.txt");
    pi.settled();
    assert_eq!(folder.answered("r1")["updatedPermissions"], json!([mode]));

    let folder = Folder::new();
    folder.script(
        1,
        &asks_permission("Skill", json!({"skill": "x"}), Value::Null),
    );
    let mut pi = folder.start();
    pi.prompt("go");
    let dialog = pi.dialog(json!({"value": "Allow once"}));
    assert_eq!(dialog["options"], json!(["Allow once", "Deny"]));
    pi.settled();
}

#[test]
fn a_request_it_does_not_know_is_refused_to_claude() {
    let folder = Folder::new();
    let mut steps = vec![
        want_user("p"),
        json!({"say": {"type": "control_request", "request_id": "r9",
            "request": {"subtype": "something_new"}}}),
        json!({"want": {"type": "control_response"}}),
    ];
    steps.extend(message("m", &[text("Fine")]));
    steps.push(done(0.0));
    folder.script(1, &steps);
    let mut pi = folder.start();
    pi.prompt("go");
    pi.settled();
    let lines = folder.received();
    let answer = lines.iter().find(|l| l["type"] == "control_response");
    let answer = &answer.unwrap()["response"];
    assert_eq!(answer["subtype"], "error");
    assert_eq!(answer["request_id"], "r9");
}

fn questions() -> Value {
    let option = |label: &str| json!({"label": label, "description": "d"});
    json!({"questions": [
        {"question": "Tea or coffee?", "header": "Drink", "multiSelect": false,
            "options": [option("Tea"), option("Coffee")]},
        {"question": "With what?", "header": "Extras", "multiSelect": true,
            "options": [option("Milk"), option("Sugar"), option("Honey")]},
        {"question": "What name?", "header": "Name", "multiSelect": false,
            "options": [option("Ana"), option("Leo")]}]})
}

#[test]
fn questions_are_pis_dialogs() {
    let folder = Folder::new();
    folder.script(
        1,
        &asks_permission("AskUserQuestion", questions(), Value::Null),
    );
    let mut pi = folder.start();
    pi.prompt("go");
    let first = pi.dialog(json!({"value": "Coffee"}));
    assert_eq!(first["title"], "Drink: Tea or coffee?");
    assert_eq!(
        first["options"],
        json!(["Tea", "Coffee", "Type something."])
    );
    let start = pi.all("tool_execution_start")[0];
    assert_eq!(start["toolName"], "ask_user_question");
    assert_eq!(
        start["args"],
        questions(),
        "the server finds the question by them"
    );

    let extras = |a, b, c| {
        json!([
            format!("[{a}] Milk"),
            format!("[{b}] Sugar"),
            format!("[{c}] Honey"),
            "Done",
            "Type something."
        ])
    };
    let round = pi.dialog(json!({"value": "[ ] Milk"}));
    assert_eq!(round["title"], "Extras: With what?");
    assert_eq!(round["options"], extras(" ", " ", " "));
    assert_eq!(
        pi.dialog(json!({"value": "[ ] Honey"}))["options"],
        extras("x", " ", " ")
    );
    assert_eq!(
        pi.dialog(json!({"value": "[x] Milk"}))["options"],
        extras("x", " ", "x")
    );
    pi.dialog(json!({"value": "[ ] Sugar"}));
    assert_eq!(
        pi.dialog(json!({"value": "Done"}))["options"],
        extras(" ", "x", "x")
    );

    pi.dialog(json!({"value": "Type something."}));
    let own = pi.dialog(json!({"value": "Marta"}));
    assert_eq!(own["method"], "input");
    assert_eq!(own["title"], "Name: What name?");
    assert_eq!(own["placeholder"], "Type your answer");
    pi.settled();
    let mut answered = questions();
    answered["answers"] = json!({"Tea or coffee?": "Coffee", "With what?": "Sugar, Honey",
        "What name?": "Marta"});
    assert_eq!(
        folder.answered("r1"),
        json!({"behavior": "allow", "updatedInput": answered})
    );
}

#[test]
fn own_words_keep_what_was_chosen_and_a_cancel_answers_nothing() {
    let folder = Folder::new();
    let mut input = questions();
    input["questions"].as_array_mut().unwrap().remove(0);
    input["questions"].as_array_mut().unwrap().pop();
    folder.script(1, &asks_permission("AskUserQuestion", input, Value::Null));
    let mut pi = folder.start();
    pi.prompt("go");
    pi.dialog(json!({"value": "[ ] Milk"}));
    pi.dialog(json!({"value": "Type something."}));
    pi.dialog(json!({"value": "and ice"}));
    pi.settled();
    let answer = folder.answered("r1");
    assert_eq!(
        answer["updatedInput"]["answers"],
        json!({"With what?": "Milk, and ice"})
    );

    let folder = Folder::new();
    folder.script(
        1,
        &asks_permission("AskUserQuestion", questions(), Value::Null),
    );
    let mut pi = folder.start();
    pi.prompt("go");
    pi.dialog(json!({"value": "Tea"}));
    pi.dialog(json!({"cancelled": true}));
    pi.settled();
    assert_eq!(
        folder.answered("r1"),
        json!({"behavior": "deny", "message": "The user cancelled the questions."})
    );
}

// ── Changing things live ──────────────────────────────────────────────────

#[test]
fn the_model_and_effort_change_live() {
    let folder = Folder::new();
    folder.script(
        1,
        &[
            want_control("set_model", "m"),
            say_ok("m", json!({"model": "claude-small-9"})),
            want_control("set_model", "bad"),
            json!({"say": {"type": "control_response", "response": {"subtype": "error",
                "request_id": "$bad/request_id", "error": "Model 'nope' not found"}}}),
            want_control("set_model", "m"),
            say_ok("m", json!({"model": "claude-big-9"})),
            want_control("apply_flag_settings", "e"),
            say_ok("e", json!({})),
        ],
    );
    let mut pi = folder.start();
    let set = |id: &str| json!({"type": "set_model", "provider": "anthropic", "modelId": id});
    let model = pi.get(set("claude-small-9"));
    assert_eq!(model["id"], "claude-small-9");
    assert_eq!(model["name"], "Small 9");
    let state = pi.get(json!({"type": "get_state"}));
    assert_eq!(state["model"]["id"], "claude-small-9");
    assert_eq!(state["thinkingLevel"], "off", "this one has no effort");
    let levels = pi.get(json!({"type": "get_available_thinking_levels"}));
    assert_eq!(levels, json!({"levels": ["off"]}));
    assert_eq!(pi.refused(set("nope")), "Model 'nope' not found");
    pi.get(set("claude-big-9"));

    let level = |level: &str| json!({"type": "set_thinking_level", "level": level});
    assert_eq!(pi.refused(level("medium")), "Big 9 has no medium effort");
    pi.get(level("max"));
    assert_eq!(
        pi.all("thinking_level_changed").last().unwrap()["level"],
        "max"
    );
    assert_eq!(pi.get(json!({"type": "get_state"}))["thinkingLevel"], "max");
    let sent = folder.received();
    let sent = sent
        .iter()
        .find(|l| l["request"]["subtype"] == "apply_flag_settings");
    assert_eq!(
        sent.unwrap()["request"]["settings"],
        json!({"effortLevel": "max"})
    );
}

#[test]
fn the_permission_mode_changes_live() {
    let folder = Folder::new();
    let status = json!({"say": {"type": "system", "subtype": "status", "status": null,
        "permissionMode": "bypassPermissions"}});
    folder.script(
        1,
        &[
            want_control("set_permission_mode", "m"),
            say_ok("m", json!({"mode": "acceptEdits"})),
            want_control("set_permission_mode", "m2"),
            json!({"say": {"type": "control_response", "response": {"subtype": "error",
                "request_id": "$m2/request_id", "error": "Not allowed here"}}}),
            want_user("p"),
            status,
            done(0.0),
        ],
    );
    let mut pi = folder.start();
    let answer = pi.desktop("get_permission_mode", json!({}));
    assert_eq!(
        answer["data"],
        json!({"mode": "normal", "default_mode": "normal"})
    );
    let answer = pi.desktop(
        "set_permission_mode",
        json!({"mode": "yolo", "persist": true}),
    );
    assert_eq!(
        answer["data"],
        json!({"mode": "yolo", "default_mode": "normal", "persisted": false, "changed": true})
    );
    let part = json!({"method": "setWidget", "widgetKey": "gentle-desktop-rpc"});
    let changed = desktop_payload(&pi.until(part.clone()));
    assert_eq!(changed["kind"], "event");
    assert_eq!(changed["event"], "permission_mode_changed");
    assert_eq!(changed["seq"], 1);
    assert_eq!(changed["data"]["mode"], "yolo");
    assert_eq!(changed["data"]["previous_mode"], "normal");
    assert_eq!(changed["data"]["source"], "desktop");
    let answer = pi.desktop("set_permission_mode", json!({"mode": "auto"}));
    assert_eq!(answer["error"]["code"], "permission_unavailable");
    assert_eq!(answer["error"]["message"], "Not allowed here");
    let answer = pi.desktop("set_permission_mode", json!({"mode": "none"}));
    assert_eq!(answer["error"]["code"], "invalid_request");
    let sent = folder.received().into_iter();
    let sent = sent.filter(|l| l["request"]["subtype"] == "set_permission_mode");
    let sent: Vec<_> = sent.map(|l| l["request"]["mode"].clone()).collect();
    assert_eq!(sent, ["acceptEdits", "auto"]);
    // One claude changed.
    pi.prompt("go");
    let changed = desktop_payload(&pi.until(part));
    assert_eq!(changed["data"]["mode"], "super-yolo");
    assert_eq!(changed["data"]["source"], "external");
    assert_eq!(changed["seq"], 2);
}

#[test]
fn the_session_has_a_name() {
    let folder = Folder::new();
    folder.script(1, &answers("Hi"));
    let mut pi = folder.start();
    pi.get(json!({"type": "set_session_name", "name": " Tea time "}));
    assert_eq!(pi.all("session_info_changed")[0]["name"], "Tea time");
    assert_eq!(
        pi.get(json!({"type": "get_state"}))["sessionName"],
        "Tea time"
    );
    assert_eq!(
        pi.refused(json!({"type": "set_session_name", "name": " "})),
        "A session name can't be empty"
    );
    pi.prompt("hi");
    pi.settled();
    let file = pi.file();
    let entries = entries(&file);
    let info = entries.iter().find(|e| e["type"] == "session_info");
    assert_eq!(info.unwrap()["name"], "Tea time");
    // Each entry hangs from the one before.
    for pair in entries[1..].windows(2) {
        assert_eq!(pair[1]["parentId"], pair[0]["id"]);
    }
}

// ── Stopping and the queue ────────────────────────────────────────────────

#[test]
fn stopping_settles_before_it_answers() {
    let folder = Folder::new();
    let mut said = message("m", &[text("One, two")]);
    said.truncate(3);
    let mut steps = vec![want_user("p"), replay("p")];
    steps.extend(said);
    steps.push(want_control("interrupt", "x"));
    steps.push(say_ok("x", json!({"still_queued": []})));
    steps.push(stopped());
    steps.extend(answers("Still here"));
    folder.script(1, &steps);
    let mut pi = folder.start();
    pi.prompt("count");
    pi.until(json!({"type": "message_update", "assistantMessageEvent": {"type": "text_delta"}}));
    assert_eq!(pi.get(json!({"type": "get_state"}))["isStreaming"], true);
    pi.get(json!({"type": "abort"}));
    let last = pi.seen.last().unwrap();
    assert_eq!(last, &json!({"type": "agent_settled", "aborted": true}));
    assert_eq!(pi.messages("assistant")[0]["stopReason"], "aborted");
    assert_eq!(
        pi.messages("assistant")[0]["content"],
        json!([text("One,")])
    );
    assert_eq!(pi.get(json!({"type": "get_state"}))["isStreaming"], false);
    // The talk goes on.
    pi.prompt("there?");
    assert_eq!(pi.settled()["aborted"], false);
    // Nothing to stop: answered, and nothing settles.
    pi.get(json!({"type": "abort"}));
    assert_eq!(pi.all("agent_settled").len(), 2);
}

/// Claude answers an interrupt that comes before the prompt started with the
/// prompt still queued, and would run it.
#[test]
fn stopping_before_claude_starts_takes_the_prompt_back() {
    let folder = Folder::new();
    folder.script(
        1,
        &[
            want_user("p"),
            want_control("interrupt", "x"),
            say_ok("x", json!({"still_queued": ["$p/uuid"]})),
            json!({"want": {"request": {"subtype": "cancel_async_message"}}, "as": "c"}),
            say_ok("c", json!({"cancelled": true})),
        ],
    );
    let mut pi = folder.start();
    pi.prompt("count");
    pi.get(json!({"type": "abort"}));
    assert_eq!(pi.all("agent_settled")[0]["aborted"], true);
    let sent = folder.received();
    let user = sent.iter().find(|l| l["type"] == "user").unwrap();
    let cancel = sent
        .iter()
        .find(|l| l["request"]["subtype"] == "cancel_async_message");
    assert_eq!(cancel.unwrap()["request"]["message_uuid"], user["uuid"]);
}

#[test]
fn a_stop_closes_the_open_dialog() {
    let folder = Folder::new();
    let input = json!({"command": "touch b"});
    let mut steps = vec![want_user("p")];
    steps.extend(message("m", &[tool("t1", "Bash", input.clone())]));
    steps.push(can_use("r1", "t1", "Bash", input, Value::Null));
    steps.push(want_control("interrupt", "x"));
    steps.push(json!({"say": {"type": "control_cancel_request", "request_id": "r1"}}));
    steps.push(say_ok("x", json!({"still_queued": []})));
    steps.push(stopped());
    folder.script(1, &steps);
    let mut pi = folder.start();
    pi.prompt("go");
    let dialog = pi.until(json!({"method": "select"}));
    pi.get(json!({"type": "abort"}));
    // An answer that comes late goes nowhere.
    pi.send(json!({"type": "extension_ui_response", "id": dialog["id"], "value": "Allow once"}));
    pi.get(json!({"type": "get_state"}));
    let lines = folder.received();
    assert!(lines.iter().all(|l| l["type"] != "control_response"));
}

#[test]
fn messages_sent_while_it_works_queue() {
    let folder = Folder::new();
    let mut steps = vec![want_user("p"), replay("p")];
    steps.extend(message(
        "m",
        &[tool("t1", "Bash", json!({"command": "ls"}))],
    ));
    steps.push(want_user("s"));
    steps.push(tool_result("t1", json!("ok"), json!({})));
    steps.push(replay("s"));
    steps.extend(message("m2", &[text("Noted")]));
    steps.push(done(0.1));
    steps.extend(answers("And that"));
    folder.script(1, &steps);
    let mut pi = folder.start();
    pi.prompt("go");
    pi.until(json!({"type": "tool_execution_start"}));
    let error = pi.refused(json!({"type": "prompt", "message": "bare"}));
    assert!(error.contains("streamingBehavior"), "{error}");
    let follow = json!({"type": "follow_up", "message": "then this"});
    assert_eq!(pi.get(follow), json!({"disposition": "queued"}));
    let steer =
        json!({"type": "prompt", "message": "the word is PLUM", "streamingBehavior": "steer"});
    assert_eq!(pi.get(steer), json!({"disposition": "queued"}));
    pi.settled();
    let queues = pi.all("queue_update").into_iter();
    let queues: Vec<_> = queues
        .map(|q| (q["steering"].clone(), q["followUp"].clone()))
        .collect();
    let (plum, then) = (json!(["the word is PLUM"]), json!(["then this"]));
    assert_eq!(
        queues,
        [
            (json!([]), then.clone()),
            (plum, then.clone()),
            (json!([]), then),
            (json!([]), json!([])),
        ]
    );
    let said = pi.messages("user").into_iter();
    let said: Vec<_> = said.map(|m| m["content"].as_str().unwrap()).collect();
    assert_eq!(said, ["go", "the word is PLUM", "then this"]);
    // The steer came in between the tool and what claude said next.
    let roles = pi.all("message_end").into_iter();
    let roles: Vec<_> = roles
        .map(|r| r["message"]["role"].as_str().unwrap())
        .collect();
    let order = [
        "user",
        "assistant",
        "toolResult",
        "user",
        "assistant",
        "user",
        "assistant",
    ];
    assert_eq!(roles, order);
    assert_eq!(pi.all("agent_start").len(), 1, "one run");
    assert_eq!(pi.all("agent_settled").len(), 1);
}

#[test]
fn the_queue_can_be_taken_back() {
    let folder = Folder::new();
    let cancel = json!({"want": {"request": {"subtype": "cancel_async_message"}}, "as": "c"});
    let mut steps = vec![want_user("p"), replay("p")];
    steps.extend(message(
        "m",
        &[tool("t1", "Bash", json!({"command": "ls"}))],
    ));
    steps.extend([want_user("s"), want_user("s2")]);
    // The first was already on its way.
    steps.extend([cancel.clone(), say_ok("c", json!({"cancelled": false}))]);
    steps.extend([cancel, say_ok("c", json!({"cancelled": true}))]);
    steps.push(replay("s"));
    steps.extend(message("m2", &[text("Fine")]));
    steps.push(done(0.0));
    folder.script(1, &steps);
    let mut pi = folder.start();
    pi.prompt("go");
    pi.until(json!({"type": "tool_execution_start"}));
    pi.get(json!({"type": "steer", "message": "first"}));
    pi.get(json!({"type": "steer", "message": "second"}));
    pi.get(json!({"type": "follow_up", "message": "third"}));
    let taken = pi.get(json!({"type": "clear_queue"}));
    assert_eq!(
        taken,
        json!({"steering": ["second"], "followUp": ["third"]})
    );
    pi.settled();
    let last = pi.all("queue_update").into_iter().next_back().unwrap();
    assert_eq!(
        (&last["steering"], &last["followUp"]),
        (&json!([]), &json!([]))
    );
    assert_eq!(pi.messages("user").len(), 2);
    let taken = pi.get(json!({"type": "clear_queue"}));
    assert_eq!(taken, json!({"steering": [], "followUp": []}));
}

#[test]
fn it_compacts() {
    let folder = Folder::new();
    let status = |status: Value| {
        json!({"say": {"type": "system", "subtype": "status",
        "status": status}})
    };
    let mut steps = answers("Hi");
    steps.extend([
        want_user("c"),
        status(json!("compacting")),
        json!({"say": {"type": "system", "subtype": "compact_boundary", "compact_metadata":
            {"trigger": "manual", "pre_tokens": 900, "post_tokens": 40}}}),
        json!({"say": {"type": "user", "message": {"role": "user", "content": "They said hi."}}}),
        done(0.3),
        want_user("c"),
        json!({"say": {"type": "assistant", "parent_tool_use_id": null,
            "local_command_run": {"command": "compact"}, "message": {"id": "l",
                "model": "<synthetic>", "content": [text("Error: No messages to compact")]}}}),
        done(0.3),
    ]);
    folder.script(1, &steps);
    let mut pi = folder.start();
    pi.prompt("hi");
    pi.settled();
    let command = json!({"type": "compact", "customInstructions": "short"});
    let result = pi.get(command);
    assert_eq!(result["tokensBefore"], 900);
    assert_eq!(result["estimatedTokensAfter"], 40);
    assert_eq!(folder.received_users()[1]["content"], "/compact short");
    assert_eq!(pi.all("compaction_start")[0]["reason"], "manual");
    let end = pi.all("compaction_end")[0];
    assert_eq!(end["aborted"], false);
    assert_eq!(end["result"], result);
    let messages = pi.get(json!({"type": "get_messages"}));
    assert_eq!(messages["messages"][0]["role"], "compactionSummary");
    assert_eq!(messages["messages"][0]["summary"], "They said hi.");
    let stats = pi.get(json!({"type": "get_session_stats"}));
    assert_eq!(stats["contextUsage"]["tokens"], 40);
    let error = pi.refused(json!({"type": "compact"}));
    assert_eq!(error, "No messages to compact");
    let end = pi.all("compaction_end")[1];
    assert_eq!(end["errorMessage"], "No messages to compact");
    assert_eq!(pi.get(json!({"type": "get_state"}))["isCompacting"], false);
    assert_eq!(pi.messages("assistant").len(), 1);
}

// ── Sessions ──────────────────────────────────────────────────────────────

#[test]
fn a_saved_session_goes_on_where_it_was() {
    let folder = Folder::new();
    folder.script(1, &{
        let mut steps = vec![
            want_control("set_model", "m"),
            say_ok("m", json!({"model": "claude-big-9"})),
            want_control("apply_flag_settings", "e"),
            say_ok("e", json!({})),
        ];
        steps.extend(answers("I will"));
        steps
    });
    folder.script(2, &answers("PLUM"));
    let mut pi = folder.start();
    let file = pi.file();
    pi.get(json!({"type": "set_model", "provider": "anthropic", "modelId": "claude-big-9"}));
    pi.get(json!({"type": "set_thinking_level", "level": "low"}));
    pi.get(json!({"type": "set_session_name", "name": "Plums"}));
    pi.prompt("remember PLUM");
    pi.settled();
    let id = pi.get(json!({"type": "get_state"}))["sessionId"].clone();
    let before = pi.get(json!({"type": "get_messages"}));
    assert_eq!(pi.finish().0, Some(0));
    let native = entries(&file)[0]["gentleAgent"]["session"].clone();

    let mut pi = folder.start_with(&["--session", file.to_str().unwrap()]);
    let state = pi.get(json!({"type": "get_state"}));
    assert_eq!(state["sessionId"], id);
    assert_eq!(state["sessionFile"], file.to_str().unwrap());
    assert_eq!(state["sessionName"], "Plums");
    assert_eq!(state["model"]["id"], "claude-big-9");
    assert_eq!(pi.get(json!({"type": "get_messages"})), before);
    let stats = pi.get(json!({"type": "get_session_stats"}));
    assert_eq!(stats["cost"], 0.25);
    assert_eq!(stats["userMessages"], 1);
    assert_eq!(stats["contextUsage"]["tokens"], 100);
    let args = folder.read("args");
    assert!(args.contains(&format!("--resume\n{}\n", native.as_str().unwrap())));
    assert!(!args.contains("--session-id"));
    assert!(args.contains("--model\nclaude-big-9\n"));
    assert!(args.contains("--effort\nlow\n"));
    pi.prompt("which word?");
    pi.settled();
    // The history isn't sent again.
    assert_eq!(folder.received_users().len(), 2);
    assert_eq!(folder.received_users()[1]["content"], "which word?");
    let messages = pi.get(json!({"type": "get_messages"}));
    assert_eq!(messages["messages"].as_array().unwrap().len(), 4);
}

#[test]
fn another_agents_session_is_refused() {
    let folder = Folder::new();
    let pis = folder.0.join("pi.jsonl");
    let header = json!({"type": "session", "version": 3, "id": "s", "cwd": "/"});
    std::fs::write(&pis, format!("{header}\n")).unwrap();
    let pis = pis.to_str().unwrap();
    let (code, stderr) = folder.start_with(&["--session", pis]).finish();
    assert_eq!(code, Some(1));
    let reason = format!("{pis} isn't a Claude conversation");
    assert!(stderr.contains(&reason), "{stderr}");
    let mut pi = folder.start();
    let id = pi.get(json!({"type": "get_state"}))["sessionId"].clone();
    let error = pi.refused(json!({"type": "switch_session", "sessionPath": pis}));
    assert_eq!(error, reason);
    assert_eq!(pi.get(json!({"type": "get_state"}))["sessionId"], id);
    assert_eq!(std::fs::read_to_string(pis).unwrap(), format!("{header}\n"));
}

#[test]
fn it_starts_and_switches_sessions() {
    let folder = Folder::new();
    folder.script(1, &answers("First"));
    folder.script(2, &answers("Second"));
    folder.script(3, &answers("First again"));
    let mut pi = folder.start();
    let first = pi.file();
    pi.prompt("one");
    pi.settled();
    let old = folder.claude_pid();
    let done = pi.get(json!({"type": "new_session"}));
    assert_eq!(done, json!({"cancelled": false}));
    let second = pi.file();
    assert_ne!(first, second);
    assert_eq!(
        pi.get(json!({"type": "get_messages"})),
        json!({"messages": []})
    );
    let stats = pi.get(json!({"type": "get_session_stats"}));
    assert_eq!(stats["cost"], 0.0);
    pi.prompt("two");
    pi.settled();
    pi.get(json!({"type": "switch_session", "sessionPath": first}));
    assert_eq!(pi.file(), first);
    let messages = pi.get(json!({"type": "get_messages"}));
    assert_eq!(messages["messages"][0]["content"], "one");
    pi.prompt("three");
    pi.settled();
    let native = entries(&first)[0]["gentleAgent"]["session"].clone();
    let args = folder.read("args");
    assert!(args.contains(&format!("--resume\n{}\n", native.as_str().unwrap())));
    let deadline = Instant::now() + WAIT;
    while alive(&old) {
        assert!(Instant::now() < deadline, "the first claude goes on");
        std::thread::sleep(Duration::from_millis(20));
    }
}

// ── Claude's own subagents ────────────────────────────────────────────────

#[test]
fn subagents_show_apart_and_can_be_stopped() {
    let folder = Folder::new();
    let child = |kind: &str, content: Value| {
        json!({"say": {"type": kind, "parent_tool_use_id": "t1", "agent_id": "a1",
            "message": {"id": "c", "role": kind, "model": "claude-small-9", "content": content}}})
    };
    let system = |record: Value| {
        let mut step = json!({"say": {"type": "system", "task_id": "a1", "tool_use_id": "t1"}});
        for (key, value) in record.as_object().unwrap() {
            step["say"][key] = value.clone();
        }
        step
    };
    let input = json!({"subagent_type": "Explore", "description": "Read a", "prompt": "Read it"});
    let mut steps = vec![want_user("p"), replay("p")];
    steps.extend(message("m", &[tool("t1", "Agent", input)]));
    steps.extend([
        system(
            json!({"subtype": "task_started", "task_type": "local_agent",
            "description": "Read a", "subagent_type": "Explore", "prompt": "Read it"}),
        ),
        child("user", json!([text("Read it")])),
        child("assistant", json!([text("Reading")])),
        child(
            "assistant",
            json!([tool("t9", "Read", json!({"file_path": "/a"}))]),
        ),
        child(
            "user",
            json!([{"type": "tool_result", "tool_use_id": "t9", "content": "1\tx"}]),
        ),
        system(json!({"subtype": "task_progress", "last_tool_name": "Read",
            "usage": {"total_tokens": 77, "tool_uses": 1}})),
        want_control("stop_task", "s"),
        system(json!({"subtype": "task_notification", "status": "stopped", "summary": "x"})),
        say_ok("s", json!({})),
        tool_result(
            "t1",
            json!([text("[Subagent hand-back] framed")]),
            json!({"agentId": "a1",
            "status": "completed", "content": [text("One line")]}),
        ),
    ]);
    steps.extend(message("m2", &[text("Done")]));
    steps.push(done(0.0));
    folder.script(1, &steps);
    let mut pi = folder.start();
    pi.prompt("go");
    let start = pi.until(json!({"type": "tool_execution_start"}));
    assert_eq!(start["toolName"], "subagent_run");
    assert_eq!(start["args"]["agent"], "Explore");
    assert_eq!(start["args"]["prompt"], "Read it");
    let activity = loop {
        let part = json!({"method": "setWidget", "widgetKey": "gentle-agents"});
        let line = pi.until(part)["widgetLines"][0]
            .as_str()
            .unwrap()
            .to_string();
        let activity = gentle_core::activity::parse(&[line]).unwrap();
        if activity.tasks[0].thread.items.len() == 2 && activity.tasks[0].summary.tool_calls == 1 {
            break activity;
        }
    };
    let task = &activity.tasks[0];
    assert_eq!(activity.summary.running, 1);
    assert_eq!(task.summary.id, "a1");
    assert_eq!(task.summary.agent, "Explore");
    assert_eq!(task.summary.label.as_deref(), Some("Read a"));
    assert_eq!(task.summary.prompt.as_deref(), Some("Read it"));
    assert_eq!(task.summary.status, "running");
    use gentle_core::activity::ThreadItem;
    assert_eq!(
        task.thread.items[0],
        ThreadItem::Text {
            text: "Reading".into()
        }
    );
    let ThreadItem::Tool { name, args, .. } = &task.thread.items[1] else {
        panic!("{:?}", task.thread.items[1]);
    };
    assert_eq!((&**name, &**args), ("read", r#"{"path":"/a"}"#));

    let answer = pi.desktop("cancel_subagent", json!({"id": "nobody"}));
    assert_eq!(answer["error"]["code"], "invalid_request");
    let answer = pi.desktop("cancel_subagent", json!({"id": "a1"}));
    assert_eq!(answer["data"]["agent"]["id"], "a1");
    assert_eq!(answer["data"]["agent"]["status"], "cancelled");
    pi.settled();
    // What the app decodes, as the app decodes it.
    let widgets = pi
        .seen
        .iter()
        .filter(|r| r["widgetKey"] == "gentle-desktop-rpc");
    let lists: Vec<_> = widgets
        .map(desktop_payload)
        .filter(|payload| payload["event"] == "agents_update")
        .collect();
    let last = &lists.last().unwrap()["data"]["agents"][0];
    assert_eq!(last["lastStep"], "cancelled");
    assert_eq!(last["usage"], json!({"total": 77, "cost": 0}));
    let answer = pi.desktop("list_subagents", json!({}));
    assert_eq!(answer["data"]["agents"][0]["status"], "cancelled");
    let end = pi.all("tool_execution_end")[0];
    assert_eq!(end["result"]["content"], json!([text("One line")]));
    assert_eq!(end["result"]["details"]["gentleAgents"]["taskId"], "a1");
    assert_eq!(end["result"]["details"]["gentleAgents"]["agent"], "Explore");
    // None of it is the main agent's.
    assert_eq!(pi.messages("assistant").len(), 2);
    assert_eq!(pi.messages("user").len(), 1);
    assert_eq!(pi.all("tool_execution_start").len(), 1);
}

// ── Through the app's own transport ───────────────────────────────────────

#[test]
fn the_apps_process_runs_it() {
    use pi_rpc::{Incoming, LaunchSpec, PiProcess, UiAnswer, UiMethod};
    let folder = Folder::new();
    folder.script(
        1,
        &asks_permission("Bash", json!({"command": "ls"}), Value::Null),
    );
    let program = std::env::current_exe().unwrap();
    let args = ["role", "--exact", "--nocapture", "-q"].map(String::from);
    let spec = LaunchSpec {
        launcher: program.clone(),
        program,
        args: args.into(),
        cwd: folder.0.join("work"),
        env: vec![
            ("GS_ROLE".into(), "translator".into()),
            ("GS_ARGS".into(), folder.args(&[]).into()),
        ],
        bundled: None,
    };
    let (process, incoming) = PiProcess::spawn(&spec).unwrap();
    let ask = |command: Value| process.request_blocking(command, WAIT).unwrap().data;
    assert_eq!(ask(json!({"type": "get_state"}))["isStreaming"], false);
    let started = ask(json!({"type": "prompt", "message": "go"}));
    assert_eq!(started["disposition"], "started");
    loop {
        match pollster::block_on(incoming.recv()).unwrap() {
            Incoming::Ui(request) if request.method.is_dialog() => {
                let answer = UiAnswer::Value("Allow once".into());
                assert!(matches!(request.method, UiMethod::Select { .. }));
                assert!(request.method.accepts(&answer));
                process.respond_ui(&request.id, answer).unwrap();
            }
            Incoming::Event(event) if event["type"] == "agent_settled" => break,
            Incoming::Exited(code) => panic!("ended with {code:?}"),
            _ => {}
        }
    }
    assert_eq!(folder.answered("r1")["behavior"], "allow");
    process.shutdown(Duration::from_secs(10));
    loop {
        if let Incoming::Exited(code) = pollster::block_on(incoming.recv()).unwrap() {
            assert_eq!(code, Some(143));
            break;
        }
    }
    assert!(!alive(&folder.claude_pid()));
}
