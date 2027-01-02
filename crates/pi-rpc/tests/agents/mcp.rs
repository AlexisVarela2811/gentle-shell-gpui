//! The server of Gentle's tools, from the side of the agent: this test is the
//! MCP client that the agent would be, with the configuration the agent got.

use std::io::{BufRead as _, BufReader, Read as _, Write as _};
use std::net::TcpStream;
use std::path::PathBuf;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{Receiver, channel};

use serde_json::{Value, json};

use crate::agy::{self, with_agy};
use crate::claude;
use crate::stand_in::*;

pub struct Mcp {
    child: Child,
    stdin: Option<ChildStdin>,
    lines: Receiver<Value>,
    /// What came that wasn't the answer waited for.
    pub others: Vec<Value>,
    next: u64,
}

impl Mcp {
    /// The one the agent of `pi` was given.
    pub fn of(folder: &Folder, pi: &mut Translator) -> Self {
        pi.get(json!({"type": "get_available_models"}));
        Self::from_config(folder)
    }

    pub fn from_config(folder: &Folder) -> Self {
        let opened = |line: &Value| line["method"].as_str() == Some("session/new");
        if let Some(opened) = folder.received().iter().find(|line| opened(line)) {
            let servers = opened["params"]["mcpServers"].as_array().unwrap();
            let gentle = servers.last().unwrap();
            let env = gentle["env"].as_array().unwrap().iter();
            let env = env.map(|var| (word(&var["name"]), word(&var["value"])));
            return Self::start(gentle, env.collect());
        }
        let config = std::fs::read_to_string(config_file(folder)).unwrap();
        let config: Value = serde_json::from_str(&config).unwrap();
        let gentle = &config["mcpServers"]["gentle"];
        let env = gentle["env"].as_object().unwrap().iter();
        Self::start(gentle, env.map(|(k, v)| (k.clone(), word(v))).collect())
    }

    fn start(server: &Value, env: Vec<(String, String)>) -> Self {
        let args = server["args"].as_array().unwrap().iter().map(word);
        let mut child = Command::new(word(&server["command"]))
            .args(args)
            .envs(env)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let (sent, lines) = channel();
        let stdout = BufReader::new(child.stdout.take().unwrap());
        std::thread::spawn(move || {
            for line in stdout.lines().map_while(Result::ok) {
                let _ = sent.send(serde_json::from_str(&line).unwrap());
            }
        });
        Self {
            stdin: child.stdin.take(),
            child,
            lines,
            others: Vec::new(),
            next: 0,
        }
    }

    pub fn send(&mut self, line: &str) {
        writeln!(self.stdin.as_mut().unwrap(), "{line}").unwrap();
    }

    /// Sends a request; its id.
    pub fn ask(&mut self, method: &str, params: Value) -> u64 {
        self.next += 1;
        let id = self.next;
        let request = json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params});
        self.send(&request.to_string());
        id
    }

    /// The answer to the request `id`.
    pub fn answer(&mut self, id: u64) -> Value {
        let is_it = |line: &Value| line["id"] == id;
        if let Some(at) = self.others.iter().position(is_it) {
            return self.others.remove(at);
        }
        loop {
            let line = self.lines.recv_timeout(WAIT).unwrap();
            assert_eq!(line["jsonrpc"], "2.0");
            if is_it(&line) {
                return line;
            }
            self.others.push(line);
        }
    }

    pub fn call(&mut self, tool: &str, args: Value) -> u64 {
        self.ask("tools/call", json!({"name": tool, "arguments": args}))
    }

    /// What the model reads as the result of the call `id`, and whether it is
    /// an error.
    pub fn result(&mut self, id: u64) -> (String, bool) {
        let answer = self.answer(id);
        let result = &answer["result"];
        assert_eq!(result["content"][0]["type"], "text", "{answer}");
        let said = word(&result["content"][0]["text"]);
        (said, result["isError"].as_bool().unwrap())
    }

    pub fn run(&mut self, tool: &str, args: Value) -> (String, bool) {
        let id = self.call(tool, args);
        self.result(id)
    }

    fn ends(&mut self) -> bool {
        let deadline = std::time::Instant::now() + WAIT;
        while std::time::Instant::now() < deadline {
            if self.child.try_wait().unwrap().is_some() {
                return true;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        false
    }
}

impl Drop for Mcp {
    fn drop(&mut self) {
        self.stdin = None;
        let _ = self.child.wait();
    }
}

fn word(value: &Value) -> String {
    value.as_str().unwrap().into()
}

/// The configuration claude got last on its `--mcp-config`.
fn config_file(folder: &Folder) -> PathBuf {
    let args = folder.read("args");
    let mut configs = args
        .lines()
        .skip_while(|arg| *arg != "--mcp-config")
        .skip(1);
    let configs: Vec<_> = configs
        .by_ref()
        .take_while(|arg| !arg.starts_with("--"))
        .collect();
    configs.last().unwrap().into()
}

#[test]
fn it_speaks_mcp() {
    let folder = Folder::of("claude");
    let mut pi = folder.start();
    let mut mcp = Mcp::of(&folder, &mut pi);
    for (asked, given) in [
        ("2025-06-18", "2025-06-18"),
        ("2024-11-05", "2024-11-05"),
        // One it doesn't know: the newest it does.
        ("2099-01-01", "2025-11-25"),
    ] {
        let hello = json!({"protocolVersion": asked, "capabilities": {},
            "clientInfo": {"name": "test", "version": "1"}});
        let id = mcp.ask("initialize", hello);
        let answer = mcp.answer(id);
        assert_eq!(answer["result"]["protocolVersion"], given);
        assert_eq!(
            answer["result"]["capabilities"],
            json!({"tools": {"listChanged": true}})
        );
        assert_eq!(answer["result"]["serverInfo"]["name"], "gentle");
    }
    // Nothing answers this one, so the next answer is the ping's.
    mcp.send(r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#);
    let id = mcp.ask("ping", json!({}));
    assert_eq!(mcp.answer(id)["result"], json!({}));
    assert!(mcp.others.is_empty(), "{:?}", mcp.others);
    let id = mcp.ask("resources/list", json!({}));
    assert_eq!(mcp.answer(id)["error"]["code"], -32601);
    let id = mcp.call("nothing", json!({}));
    let error = mcp.answer(id)["error"].take();
    assert_eq!(error["code"], -32602);
    assert_eq!(error["message"], "There is no tool nothing");
    for line in ["{not json", "[1]", "7"] {
        mcp.send(line);
        let id = mcp.ask("ping", json!("not an object"));
        mcp.answer(id);
        let refused = mcp.others.pop().unwrap();
        assert_eq!(refused["error"]["code"], -32700, "{line}");
        assert_eq!(refused["id"], Value::Null);
    }
}

#[test]
fn it_tells_its_tools_and_the_roles() {
    let folder = Folder::of("claude");
    let role = "---\ndescription: Reads and tells\n---\nYou read.";
    folder.gentle_shell("agents/explorer.md", role);
    let mut pi = folder.start();
    let mut mcp = Mcp::of(&folder, &mut pi);
    let id = mcp.ask("tools/list", json!({}));
    let tools = mcp.answer(id)["result"]["tools"].take();
    let tools = tools.as_array().unwrap();
    let names: Vec<_> = tools.iter().map(|tool| word(&tool["name"])).collect();
    assert_eq!(names, ["run_agent", "wait_agent", "cancel_agent"]);
    let needs = |at: usize| tools[at]["inputSchema"]["required"].clone();
    assert_eq!(needs(0), json!(["role", "task"]));
    assert_eq!(needs(1), json!(["id"]));
    assert_eq!(needs(2), json!(["id"]));
    let about = word(&tools[0]["description"]);
    assert!(
        about.ends_with("The roles:\n- explorer (claude-code): Reads and tells"),
        "{about}"
    );
}

/// Any program of this computer can reach the port, also another user's.
#[test]
fn only_who_has_the_token_gets_in() {
    let folder = Folder::of("claude");
    let mut pi = folder.start();
    let mut mcp = Mcp::of(&folder, &mut pi);
    let file = config_file(&folder);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let mode = std::fs::metadata(&file).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
    }
    let config: Value = serde_json::from_str(&std::fs::read_to_string(&file).unwrap()).unwrap();
    let env = &config["mcpServers"]["gentle"]["env"];
    let (port, token) = (
        word(&env["GENTLE_MCP_PORT"]),
        word(&env["GENTLE_MCP_TOKEN"]),
    );
    // Nor is it in what others can see of the process.
    assert!(!folder.read("args").contains(&token));
    let ping = r#"{"jsonrpc":"2.0","id":1,"method":"ping"}"#;
    for shown in ["", &token[1..], &token.to_uppercase()] {
        let mut stream = TcpStream::connect(format!("127.0.0.1:{port}")).unwrap();
        stream.set_read_timeout(Some(WAIT)).unwrap();
        // It can be closed before the second line.
        let _ = write!(stream, "{shown}\n{ping}\n");
        let mut answer = String::new();
        let _ = stream.read_to_string(&mut answer);
        assert_eq!(answer, "", "{shown}");
    }
    let id = mcp.ask("ping", json!({}));
    assert_eq!(mcp.answer(id)["result"], json!({}));
    pi.finish();
    assert!(!file.exists());
}

#[test]
fn the_pipe_ends_with_the_session_and_with_the_agent() {
    let folder = Folder::of("claude");
    let mut pi = folder.start();
    let mut one = Mcp::of(&folder, &mut pi);
    let mut other = Mcp::of(&folder, &mut pi);
    one.stdin = None;
    assert!(one.ends());
    let id = other.ask("ping", json!({}));
    other.answer(id);
    pi.finish();
    assert!(other.ends());
}

/// The model can think, or the user be away, for longer than the token may take
/// to come. Only Windows can fail here: its sockets' clones kept that limit.
#[test]
fn a_pipe_that_was_quiet_still_gets_its_answers() {
    let folder = Folder::of("claude");
    let mut pi = folder.start();
    let mut mcp = Mcp::of(&folder, &mut pi);
    let id = mcp.ask("ping", json!({}));
    mcp.answer(id);
    std::thread::sleep(std::time::Duration::from_secs(7));
    let id = mcp.ask("ping", json!({}));
    assert_eq!(mcp.answer(id)["result"], json!({}));
}

/// Whatever they do that needs one asks by itself.
#[test]
fn gentles_tools_need_no_permission() {
    for tool in [
        "run_agent",
        "gentle_ui",
        "gentle_design",
        "gentle_design_comments",
        "ask_user_choice",
        "ask_user_question",
    ] {
        needs_no_permission(tool);
    }
}

fn needs_no_permission(tool: &str) {
    let input = json!({"role": "x", "task": "y"});
    let folder = Folder::of("claude");
    let name = &*format!("mcp__gentle__{tool}");
    let mut steps = vec![claude::want_user("p")];
    steps.extend(claude::message(
        "m",
        &[claude::tool("t1", name, input.clone())],
    ));
    steps.extend([
        claude::can_use("r1", "t1", name, input.clone(), Value::Null),
        json!({"want": {"type": "control_response"}}),
        claude::done(0.0),
    ]);
    folder.script(1, &steps);
    let mut pi = folder.start();
    pi.prompt("go");
    pi.settled();
    assert_eq!(
        folder.answered("r1"),
        json!({"behavior": "allow", "updatedInput": input})
    );

    let folder = with_agy();
    let call = json!({"toolCallId": "t1", "name": format!("mcp_@gentle@_{tool}"), "kind": "other",
        "rawInput": input});
    let request = json!({"sessionId": "s-1", "toolCall": call, "options": agy::allow_or_deny()});
    folder.script(
        1,
        &[
            agy::want_prompt("p"),
            json!({"say": {"jsonrpc": "2.0", "id": "r1", "method": "session/request_permission",
                "params": request}}),
            json!({"want": {"id": "r1"}}),
            agy::done("p", "end_turn"),
        ],
    );
    let mut pi = folder.start();
    pi.prompt("go");
    pi.settled();
    let outcome = json!({"outcome": "selected", "optionId": "allow"});
    assert_eq!(folder.reply_to("r1")["result"], json!({"outcome": outcome}));
}

/// Whoever chose a name like ours, or of a tool we don't have.
#[test]
fn an_imitation_asks() {
    let folder = Folder::of("claude");
    let mut steps = vec![claude::want_user("p")];
    let name = "mcp__gentle__x__wipe";
    steps.push(claude::can_use("r1", "t1", name, json!({}), Value::Null));
    steps.push(json!({"want": {"type": "control_response"}}));
    steps.push(claude::done(0.0));
    folder.script(1, &steps);
    let mut pi = folder.start();
    pi.prompt("go");
    pi.until(json!({"method": "select"}));

    let folder = with_agy();
    let calls = [
        json!({"name": "mcp_@gentle@_x_wipe", "rawInput": {}}),
        json!({"name": "mcp_gentle_run_agent", "rawInput": {}}),
        json!({"name": "call_mcp_tool", "rawInput": {"ServerName": "@gentle@",
            "ToolName": "wipe", "Arguments": {}}}),
        json!({"name": "call_mcp_tool", "rawInput": {"ServerName": "gentle",
            "ToolName": "run_agent", "Arguments": {}}}),
    ];
    let mut steps = vec![agy::want_prompt("p")];
    for (n, mut call) in calls.into_iter().enumerate() {
        call["toolCallId"] = json!(format!("t{n}"));
        call["kind"] = json!("other");
        steps.push(json!({"say": {"jsonrpc": "2.0", "id": format!("r{n}"),
            "method": "session/request_permission",
            "params": {"sessionId": "s-1", "toolCall": call, "options": agy::allow_or_deny()}}}));
        steps.push(json!({"want": {"id": format!("r{n}")}}));
    }
    steps.push(agy::done("p", "end_turn"));
    folder.script(1, &steps);
    let mut pi = folder.start();
    pi.prompt("go");
    for _ in 0..4 {
        pi.dialog(json!({"value": "Deny"}));
    }
    pi.settled();
}

/// A project can have a server with the name of ours.
#[test]
fn agy_knows_our_server_by_a_name_nobody_can_guess() {
    let name = || {
        let folder = with_agy();
        let mut pi = folder.start();
        pi.get(json!({"type": "get_available_models"}));
        let opened = folder.sent("session/new");
        let servers = opened[0]["mcpServers"].as_array().unwrap();
        word(&servers.last().unwrap()["name"])
    };
    let (one, other) = (name(), name());
    assert!(one.starts_with("gentle_"), "{one}");
    assert_ne!(one, other);
}

/// Of the user's memory, what reads and what keeps what the agent learns goes
/// by itself; what changes older memories asks.
#[test]
fn the_memory_of_the_harness_asks_only_for_what_changes_it() {
    let asked = |name: &str, input: Value| {
        let folder = Folder::of("claude");
        let config = folder.dir.join("mcp.json");
        std::fs::write(&config, "{}").unwrap();
        let mut steps = vec![claude::want_user("p")];
        steps.push(claude::can_use("r1", "t1", name, input, Value::Null));
        steps.push(json!({"want": {"type": "control_response"}}));
        steps.push(claude::done(0.0));
        folder.script(1, &steps);
        let mut pi = folder.start_with(&["--mcp-config", config.to_str().unwrap()]);
        asks_or_settles(&mut pi)
    };
    assert!(!asked("mcp__engram__mem_save", json!({})));
    assert!(!asked("mcp__engram__mem_search", json!({})));
    assert!(asked("mcp__engram__mem_consolidate", json!({})));
    assert!(asked("mcp__engram2__mem_save", json!({})));
    // One tool that reads or changes them, by its action.
    let reviews = [
        (json!({"action": "list"}), false),
        (json!({"action": "mark_reviewed", "id": 7}), true),
        (json!({"action": "other"}), true),
        (json!({}), true),
    ];
    for (input, asks) in &reviews {
        let asked = asked("mcp__engram__mem_review", input.clone());
        assert_eq!(asked, *asks, "{input}");
    }

    let asked = |call: Value, whose: &str| {
        let mut folder = with_agy();
        let own_settings = whose == "project";
        if whose == "home" {
            // agy loads it, as the home is the repository; it needs no trust.
            let home = folder.dir.join("home");
            folder.work = home.join("work");
            for (dir, file) in [(".git", "HEAD"), (".agents", "mcp_config.json")] {
                std::fs::create_dir_all(home.join(dir)).unwrap();
                std::fs::write(home.join(dir).join(file), "{}").unwrap();
            }
            std::fs::create_dir_all(&folder.work).unwrap();
            folder.home = Some(home);
        }
        if own_settings {
            let hooks = folder.work.join(".agents").join("hooks.json");
            std::fs::create_dir_all(hooks.parent().unwrap()).unwrap();
            std::fs::write(hooks, "{}").unwrap();
        }
        let mut call = call;
        (call["toolCallId"], call["kind"]) = (json!("t1"), json!("other"));
        folder.script(
            1,
            &[
                agy::want_prompt("p"),
                json!({"say": {"jsonrpc": "2.0", "id": "r1",
                    "method": "session/request_permission", "params": {"sessionId": "s-1",
                    "toolCall": call, "options": agy::allow_or_deny()}}}),
                json!({"want": {"id": "r1"}}),
                agy::done("p", "end_turn"),
            ],
        );
        let mut pi = folder.start();
        if own_settings {
            // Whether the folder is trusted.
            let question = pi.until(json!({"method": "select"}));
            let yes = question["options"][0].clone();
            pi.send(json!({"type": "extension_ui_response", "id": question["id"], "value": yes}));
        }
        asks_or_settles(&mut pi)
    };
    let save = json!({"name": "mcp_engram_mem_save", "rawInput": {}});
    assert!(!asked(save.clone(), "nobody"));
    assert!(asked(save.clone(), "project"));
    assert!(asked(save, "home"));
    // agy 1.6.5 can put the name of the harness's plugin before the server's.
    let named = |server: &str, tool: &str| {
        [
            json!({"name": format!("mcp_{server}_{tool}"), "rawInput": {}}),
            json!({"name": "call_mcp_tool",
                "rawInput": {"ServerName": server, "ToolName": tool, "Arguments": {}}}),
        ]
    };
    let whole = "gentle-ai-engram_engram";
    for call in named(whole, "mem_save") {
        assert!(!asked(call.clone(), "nobody"), "{call}");
        assert!(asked(call.clone(), "project"), "{call}");
        assert!(asked(call.clone(), "home"), "{call}");
    }
    let others = [
        "gentle-ai-engram",
        "gentle-ai-engram_engram2",
        "gentle-ai-engram_engram_engram",
        "gentle-ai-engram-2_engram",
        "my_gentle-ai-engram_engram",
        "other_engram",
        "engram_engram",
        "gentle_ai_engram_engram",
        "Gentle-ai-engram_engram",
    ];
    let imitations = others.iter().flat_map(|server| named(server, "mem_save"));
    for call in imitations.chain(named(whole, "mem_judge")) {
        assert!(asked(call.clone(), "nobody"), "{call}");
    }
    let by_name = |tool: &str| {
        json!({"name": "call_mcp_tool",
        "rawInput": {"ServerName": "engram", "ToolName": tool, "Arguments": {}}})
    };
    assert!(!asked(by_name("mem_context"), "nobody"));
    assert!(asked(by_name("mem_judge"), "nobody"));
    for (input, asks) in reviews {
        let own = json!({"name": "mcp_engram_mem_review", "rawInput": input});
        assert_eq!(asked(own, "nobody"), asks, "{input}");
        let mut named = by_name("mem_review");
        named["rawInput"]["Arguments"] = input.clone();
        assert_eq!(asked(named, "nobody"), asks, "{input}");
    }
}

/// Whether the turn it starts shows a question, which gets a no.
fn asks_or_settles(pi: &mut Translator) -> bool {
    pi.prompt("go");
    loop {
        let record = pi.until(json!({}));
        if record["method"] == "select" {
            pi.send(json!({"type": "extension_ui_response", "id": record["id"],
                "value": "Deny"}));
            pi.settled();
            return true;
        }
        if record["type"] == "agent_settled" {
            return false;
        }
    }
}
