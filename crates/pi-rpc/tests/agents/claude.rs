//! Claude, through a stand-in that speaks its stream-json.

use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde_json::{Value, json};

use crate::stand_in::{self, *};

/// Plays claude, with the answers every start needs.
pub fn play(dir: &Path) {
    let mut model = json!("claude-big-9");
    stand_in::play(dir, |line| {
        let request = &line["request"];
        if request["subtype"] == "set_model" && request["model"] != "nope" {
            model = request["model"].clone();
        }
        usual_answer(line, &model).map(|answer| vec![answer])
    });
}

pub fn with_claude() -> Folder {
    Folder::of("claude")
}

impl Folder {
    pub fn received_users(&self) -> Vec<Value> {
        let mut lines = self.received();
        lines.retain(|line| line["type"] == "user");
        lines.into_iter().map(|mut l| l["message"].take()).collect()
    }

    /// What claude was answered to its request `id`.
    pub fn answered(&self, id: &str) -> Value {
        let mut lines = self.received().into_iter();
        let answer = lines.find(|line| line["response"]["request_id"] == id);
        answer.unwrap()["response"]["response"].take()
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

/// The id claude has for the conversation in `file`.
fn native_of(file: &Path) -> Value {
    let mut entries = entries(file).into_iter();
    let own = entries.find(|entry| entry["customType"] == "gentle-agent.engine");
    own.unwrap()["data"]["session"].take()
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
pub fn message(id: &str, blocks: &[Value]) -> Vec<Value> {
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

pub fn tool(id: &str, name: &str, input: Value) -> Value {
    json!({"type": "tool_use", "id": id, "name": name, "input": input})
}

pub fn tool_result(id: &str, content: Value, structured: Value) -> Value {
    json!({"say": {"type": "user", "parent_tool_use_id": null, "tool_use_result": structured,
        "message": {"role": "user", "content": [
            {"type": "tool_result", "tool_use_id": id, "content": content}]}}})
}

pub fn can_use(request: &str, id: &str, name: &str, input: Value, suggestions: Value) -> Value {
    json!({"say": {"type": "control_request", "request_id": request, "request": {
        "subtype": "can_use_tool", "tool_name": name, "input": input, "tool_use_id": id,
        "permission_suggestions": suggestions}}})
}

pub fn done(cost: f64) -> Value {
    json!({"say": {"type": "result", "subtype": "success", "is_error": false,
        "terminal_reason": "completed", "total_cost_usd": cost}})
}

pub fn stopped() -> Value {
    json!({"say": {"type": "result", "subtype": "error_during_execution", "is_error": true,
        "terminal_reason": "aborted_streaming", "total_cost_usd": 0.0,
        "errors": ["[ede_diagnostic] result_type=user"]}})
}

pub fn want_user(name: &str) -> Value {
    json!({"want": {"type": "user"}, "as": name})
}

pub fn want_control(subtype: &str, name: &str) -> Value {
    json!({"want": {"type": "control_request", "request": {"subtype": subtype}}, "as": name})
}

pub fn say_ok(name: &str, answer: Value) -> Value {
    json!({"say": ok(&json!(format!("${name}/request_id")), answer)})
}

/// Claude takes in the message wanted as `name`.
pub fn replay(name: &str) -> Value {
    json!({"say": {"type": "user", "isReplay": true, "parent_tool_use_id": null,
        "uuid": format!("${name}/uuid"), "message": format!("${name}/message")}})
}

/// A turn that answers one prompt with `answer`.
pub fn answers(answer: &str) -> Vec<Value> {
    let mut steps = vec![want_user("p"), replay("p")];
    steps.extend(message("m", &[text(answer)]));
    steps.push(done(0.25));
    steps
}

// ── Starting and ending ───────────────────────────────────────────────────

#[test]
fn claude_starts_as_the_users_own_with_the_harness_it_is_given() {
    let folder = with_claude();
    let trusted = json!({folder.work.to_str().unwrap(): true});
    folder.gentle_shell("trust.json", &trusted.to_string());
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
    // A project's settings can't start it in a freer one.
    assert!(pair("--permission-mode", "default"));
    assert!(args.contains(&"--strict-mcp-config"));
    assert!(pair("--mcp-config", "/h/mcp.json"));
    assert!(pair("--settings", "/h/settings.json"));
    assert!(pair("--plugin-dir", "/h/plugin"));
    assert!(pair("--append-system-prompt-file", "/h/prompt.md"));
    assert!(!args.contains(&"--resume"));
    let env = folder.read("env");
    assert!(env.contains("CLAUDE_CODE_ENTRYPOINT=gentle-shell\n"));
    // Many models have no task list without it, and the app shows this kind.
    assert!(env.contains("CLAUDE_CODE_ENABLE_TODO_TOOLS=1\n"));
    assert!(env.contains("CLAUDE_CODE_ENABLE_TASKS=0\n"));
    assert!(!env.contains("CLAUDE_AGENT_SDK_VERSION"));
    // Its memories are Engram's.
    assert!(env.contains("CLAUDE_CODE_DISABLE_AUTO_MEMORY=1\n"));
}

/// As npm installs it on Windows: a script that runs the program.
#[cfg(windows)]
#[test]
fn claude_starts_through_its_cmd() {
    let folder = with_claude();
    folder.script(1, &answers("Hi"));
    let shim = folder.dir.join("shim").join("claude.cmd");
    std::fs::create_dir_all(shim.parent().unwrap()).unwrap();
    let script = "@ECHO off\r\n\"%~dp0..\\claude.exe\" %*\r\n";
    std::fs::write(&shim, script).unwrap();
    let settings = r"C:\My harness\a & b\settings.json";
    let shim = shim.display().to_string();
    let mut pi = folder.start_with(&["--program", &shim, "--settings", settings]);
    pi.prompt("hi");
    pi.settled();
    let args = folder.read("args");
    assert!(
        args.contains(&format!("--settings\n{settings}\n")),
        "{args}"
    );
    // The empty one gets through the script too.
    assert!(args.contains("--setting-sources\n\n--add-dir\n"), "{args}");
    assert_eq!(pi.finish().0, Some(0));
    assert!(folder.agent_ends(1));
}

#[test]
fn version_answers_and_ends() {
    let folder = with_claude();
    let claude = folder.dir.join("claude").display().to_string();
    let args = json!(["claude", "--program", claude, "--version"]).to_string();
    let mut pi = Translator::spawn(&folder, &args);
    let mut out = pi.child.stderr.take().unwrap();
    assert_eq!(pi.child.wait().unwrap().code(), Some(0));
    let mut stderr = String::new();
    std::io::Read::read_to_string(&mut out, &mut stderr).unwrap();
    assert_eq!(stderr, "");
    assert!(!folder.dir.join("starts").exists(), "no session started");
}

#[test]
fn arguments_it_does_not_know_are_refused() {
    for (args, reason) in [
        (json!([]), "agent-rpc: usage: agent-rpc claude|agy"),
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
        let folder = with_claude();
        let (code, stderr) = Translator::spawn(&folder, &args.to_string()).finish();
        assert_eq!(code, Some(2), "{args}");
        assert!(stderr.starts_with(reason), "{stderr}");
    }
}

#[test]
fn state_and_messages_do_not_wait_for_claude() {
    let folder = with_claude();
    folder.script(1, &[json!("by hand")]);
    let mut pi = folder.start();
    let state = pi.get(json!({"type": "get_state"}));
    assert!(state["sessionId"].is_string());
    assert_eq!(state["model"]["provider"], "claude-code");
    assert_eq!(state["isStreaming"], false);
    assert_eq!(state["isCompacting"], false);
    let name = state["sessionFile"].as_str().unwrap();
    assert!(name.starts_with(folder.dir.join("sessions").join("--").to_str().unwrap()));
    assert!(name.ends_with(&format!("_{}.jsonl", state["sessionId"].as_str().unwrap())));
    let messages = pi.get(json!({"type": "get_messages"}));
    assert_eq!(messages, json!({"messages": []}));
    assert!(!Path::new(name).exists(), "nothing said, nothing written");
}

#[test]
fn it_ends_with_its_input_and_claude_with_it() {
    let folder = with_claude();
    let mut pi = folder.start();
    pi.get(json!({"type": "get_available_models"}));
    assert_eq!(pi.finish().0, Some(0));
    assert!(folder.agent_ends(1));
}

/// On Windows, where there are no signals, being killed is the only other way
/// to be stopped.
#[test]
fn being_killed_ends_claude_too() {
    let folder = with_claude();
    folder.script(1, &[want_user("p"), json!({"want": {"never": 1}})]);
    let mut pi = folder.start();
    pi.prompt("work");
    pi.child.kill().unwrap();
    pi.exit();
    assert!(folder.agent_ends(1));
}

#[cfg(unix)]
#[test]
fn a_signal_ends_claude_too() {
    let folder = with_claude();
    folder.script(1, &[want_user("p"), json!({"want": {"never": 1}})]);
    let mut pi = folder.start();
    pi.prompt("work");
    let pid = pi.child.id().to_string();
    std::process::Command::new("kill")
        .args(["-TERM", &pid])
        .status()
        .unwrap();
    assert_eq!(pi.exit().0, Some(143));
    assert!(folder.agent_ends(1));
}

#[test]
fn when_claude_dies_it_fails_with_the_reason() {
    let folder = with_claude();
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
    let folder = with_claude();
    let args = json!(["claude", "--sessions", "/x", "--program", "/no/claude"]).to_string();
    let (code, stderr) = Translator::spawn(&folder, &args).finish();
    assert_eq!(code, Some(1));
    assert!(stderr.contains("Couldn't start /no/claude"), "{stderr}");
}

// ── What the app asks ─────────────────────────────────────────────────────

#[test]
fn models_levels_and_commands_are_claudes() {
    let folder = with_claude();
    let mut pi = folder.start();
    let data = pi.get(json!({"type": "get_available_models"}));
    let models = data["models"].as_array().unwrap();
    let ids: Vec<_> = models.iter().map(|m| m["id"].as_str().unwrap()).collect();
    assert_eq!(ids, ["claude-big-9", "claude-small-9"], "each model once");
    assert_eq!(models[0]["name"], "Big 9");
    assert_eq!(models[0]["provider"], "claude-code");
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
    let folder = with_claude();
    let mut pi = folder.start();
    for command in ["export_html", "fork", "made_up"] {
        let error = pi.refused(json!({"type": command}));
        assert_eq!(error, format!("{command} isn't available with Claude"));
    }
    // Pi's own commands never reach the model.
    let error = pi.refused(json!({"type": "prompt", "message": "/gentle:mode yolo"}));
    assert_eq!(error, "/gentle:mode isn't available with Claude");
    let taken = pi.prompt("/gentle-ui:event {\"op\":\"mode\",\"mode\":\"off\"}");
    assert_eq!(taken["disposition"], "handled");
    let error = pi.refused(json!({"type": "prompt", "message": "/clear"}));
    assert_eq!(error, "Start a new session instead of /clear");
    assert!(folder.received_users().is_empty());
}

#[test]
fn desktop_rpc_answers_every_method() {
    let folder = with_claude();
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
    let answer = pi.desktop("cancel_job", json!({}));
    assert_eq!(answer["ok"], false);
    assert_eq!(answer["error"]["code"], "unsupported_method");
}

// ── A turn ────────────────────────────────────────────────────────────────

#[test]
fn a_prompt_streams_and_is_saved() {
    let folder = with_claude();
    let mut steps = vec![want_user("p"), replay("p")];
    let thought = json!({"type": "thinking", "thinking": "Easy."});
    steps.extend(message("m", &[thought, text("Hello you")]));
    steps.push(done(0.25));
    folder.script(1, &steps);
    let mut pi = folder.start();
    let file = pi.file();
    pi.get(json!({"type": "get_available_models"}));
    assert_eq!(pi.prompt("hi"), json!({"disposition": "started"}));
    // Whoever started it as a role reads its cost here.
    assert_eq!(
        pi.settled(),
        json!({"type": "agent_settled", "aborted": false, "cost": 0.25})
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
    let work = folder.dir.join("work");
    assert_eq!(entries[0]["cwd"], work.to_str().unwrap());
    assert_eq!(entries[0]["gentleAgent"]["kind"], "claude");
    let args = folder.read("args");
    let own = entries
        .iter()
        .find(|entry| entry["customType"] == "gentle-agent.engine");
    let own = &own.unwrap()["data"];
    assert_eq!(own["kind"], "claude");
    let native = own["session"].as_str().unwrap();
    assert!(args.contains(&format!("--session-id\n{native}\n")));
    let text = std::fs::read_to_string(&file).unwrap();
    let read = gentle_core::sessions::branch::messages(&text).unwrap();
    assert_eq!(read, [user, said], "as Pi reads it");
    // On Windows the user's own folders already keep others out.
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let mode = std::fs::metadata(&file).unwrap().permissions().mode();
        assert_eq!(mode & 0o077, 0, "only its owner reads it");
    }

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
    let folder = with_claude();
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
    let folder = with_claude();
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
    let folder = with_claude();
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
    for error in [
        "Not logged in · Please run /login",
        "Failed to authenticate: OAuth session expired and could not be refreshed",
    ] {
        let folder = with_claude();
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
        let why = "Claude isn't signed in. Sign in, then send your message again.";
        assert_eq!(said[0]["errorMessage"], why);
    }
}

#[test]
fn a_turn_that_fails_says_why() {
    let folder = with_claude();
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
    let folder = with_claude();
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
    let folder = with_claude();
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
    // Gentle Shell reads this list when it goes on with the conversation.
    let kept = &end["result"]["details"]["gentleTodo"];
    assert_eq!(
        (&kept["tasks"][0]["id"], &kept["tasks"][1]["id"]),
        (&json!(1), &json!(2))
    );
    assert_eq!(kept["nextId"], 3);
}

/// A turn whose tool `t1` asks for permission as `r1`, before the message
/// that calls it has ended, as claude does.
pub fn asks_permission(name: &str, input: Value, suggestions: Value) -> Vec<Value> {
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
        let folder = with_claude();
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
    let folder = with_claude();
    folder.script(1, &asks_permission("Edit", input, json!([mode])));
    let mut pi = folder.start();
    pi.prompt("go");
    // It is every edit, not only of that file: its name says so.
    let edits = "Allow all edits for this session";
    let dialog = pi.dialog(json!({"value": edits}));
    assert_eq!(dialog["title"], "Allow Edit? /w/a.txt");
    assert_eq!(dialog["options"], json!(["Allow once", edits, "Deny"]));
    pi.settled();
    assert_eq!(folder.answered("r1")["updatedPermissions"], json!([mode]));

    let folder = with_claude();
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
    let folder = with_claude();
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
    let folder = with_claude();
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
    let folder = with_claude();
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

    let folder = with_claude();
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
    let folder = with_claude();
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
            want_control("apply_flag_settings", "f"),
            say_ok("f", json!({})),
        ],
    );
    let mut pi = folder.start();
    let set = |id: &str| json!({"type": "set_model", "provider": "claude-code", "modelId": id});
    let model = pi.get(set("claude-small-9"));
    assert_eq!(model["id"], "claude-small-9");
    assert_eq!(model["name"], "Small 9");
    let state = pi.get(json!({"type": "get_state"}));
    assert_eq!(state["model"]["id"], "claude-small-9");
    assert_eq!(state["thinkingLevel"], "off", "this one has no effort");
    let error = pi.refused(json!({"type": "set_thinking_level", "level": "high"}));
    assert_eq!(error, "Small 9 has no high effort");
    let levels = pi.get(json!({"type": "get_available_thinking_levels"}));
    assert_eq!(levels, json!({"levels": ["off"]}));
    // The one it offers is taken, with nothing to ask claude.
    pi.get(json!({"type": "set_thinking_level", "level": "off"}));
    assert_eq!(pi.refused(set("nope")), "Model 'nope' not found");
    pi.get(set("claude-big-9"));

    let level = |level: &str| json!({"type": "set_thinking_level", "level": level});
    // One it doesn't have is the nearest, as in Gentle Shell.
    pi.get(level("medium"));
    assert_eq!(
        pi.get(json!({"type": "get_state"}))["thinkingLevel"],
        "high"
    );
    pi.get(level("max"));
    assert_eq!(
        pi.all("thinking_level_changed").last().unwrap()["level"],
        "max"
    );
    assert_eq!(pi.get(json!({"type": "get_state"}))["thinkingLevel"], "max");
    let sent = folder.received();
    let sent = sent
        .iter()
        .rfind(|l| l["request"]["subtype"] == "apply_flag_settings");
    assert_eq!(
        sent.unwrap()["request"]["settings"],
        json!({"effortLevel": "max"})
    );
}

#[test]
fn the_permission_mode_changes_live() {
    let folder = with_claude();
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
        json!({"mode": "normal", "default_mode": "normal", "chosen_mode": null})
    );
    let answer = pi.desktop(
        "set_permission_mode",
        json!({"mode": "yolo", "persist": true}),
    );
    assert_eq!(
        answer["data"],
        json!({"mode": "yolo", "default_mode": "yolo", "persisted": true, "changed": true})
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
    let answer = pi.desktop("get_permission_mode", json!({}));
    assert_eq!(answer["data"]["mode"], "super-yolo");
    assert_eq!(answer["data"]["chosen_mode"], "yolo", "the user's");
}

#[test]
fn the_session_has_a_name() {
    let folder = with_claude();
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
    let folder = with_claude();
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

/// Claude, which works and reads nothing until the test makes `read`, and what
/// it does then. `BIG` is more than any system keeps for it.
fn busy_claude(then: &[Value], options: &[&str]) -> (Folder, Translator) {
    let folder = with_claude();
    let mut steps = vec![want_user("p"), replay("p")];
    steps.extend(message("m", &[text("Working")]));
    steps.push(json!({"file": "read"}));
    steps.extend_from_slice(then);
    folder.script(1, &steps);
    let mut pi = folder.start_with(options);
    pi.prompt("work");
    pi.until(json!({"type": "message_end", "message": {"role": "assistant"}}));
    let steer = json!({"type": "steer", "message": "x".repeat(BIG)});
    assert_eq!(pi.get(steer), json!({"disposition": "queued"}));
    (folder, pi)
}

const BIG: usize = 4 << 20;

#[test]
fn a_claude_that_does_not_read_can_be_stopped() {
    let steps = [
        want_user("s"),
        replay("s"),
        want_control("interrupt", "x"),
        say_ok("x", json!({"still_queued": []})),
        stopped(),
    ];
    let (folder, mut pi) = busy_claude(&steps, &[]);
    pi.send(json!({"id": "stop", "type": "abort"}));
    // It listens to the user all the time.
    assert_eq!(pi.get(json!({"type": "get_state"}))["isStreaming"], true);
    // One that only takes its time isn't ended.
    std::fs::write(folder.dir.join("read"), "").unwrap();
    pi.until(json!({"type": "response", "id": "stop", "success": true}));
    assert_eq!(pi.all("agent_settled")[0]["aborted"], true);
    // Whole, and in the order they were said.
    let users = folder.received_users();
    let steer = &users[1]["content"];
    assert_eq!(steer.as_str().unwrap().len(), BIG);
    let sent = folder.received();
    let at = |it: &dyn Fn(&Value) -> bool| sent.iter().position(it).unwrap();
    let steer = at(&|line| line["message"]["content"] == *steer);
    assert!(steer < at(&|line| line["request"]["subtype"] == "interrupt"));
    assert_eq!(pi.finish().0, Some(0));
}

#[test]
fn a_claude_that_does_not_read_does_not_hold_the_end() {
    let (folder, pi) = busy_claude(&[], &[]);
    assert_eq!(pi.finish().0, Some(0));
    assert!(folder.agent_ends(1));
}

#[test]
fn a_claude_that_never_stops_is_ended() {
    let (folder, mut pi) = busy_claude(&[], &["--wait-ms", "0,0,60000,500"]);
    pi.get(json!({"type": "abort"}));
    assert_eq!(pi.all("agent_settled")[0]["aborted"], true);
    let (code, stderr) = pi.exit();
    assert_eq!(code, Some(1));
    assert!(stderr.contains("Claude ended: it didn't stop"), "{stderr}");
    assert!(folder.agent_ends(1));
}

/// Claude ends a call that never reached us with words for the model. Those of
/// its own tools stay.
#[test]
fn a_stopped_card_of_ours_says_who_stopped_it() {
    let theirs = "The user doesn't want to proceed with this tool use.";
    for (name, shown) in [
        ("mcp__gentle__gentle_ui", "The user stopped the turn."),
        ("Bash", theirs),
    ] {
        let folder = with_claude();
        let mut steps = vec![want_user("p")];
        steps.extend(message("m", &[tool("t1", name, json!({}))]));
        steps.push(want_control("interrupt", "x"));
        steps.push(
            json!({"say": {"type": "user", "parent_tool_use_id": null, "message": {
            "role": "user", "content": [{"type": "tool_result", "tool_use_id": "t1",
                "content": theirs, "is_error": true}]}}}),
        );
        steps.push(say_ok("x", json!({"still_queued": []})));
        steps.push(stopped());
        folder.script(1, &steps);
        let mut pi = folder.start();
        pi.prompt("draw");
        pi.until(json!({"type": "tool_execution_start"}));
        pi.get(json!({"type": "abort"}));
        let end = pi.all("tool_execution_end")[0];
        assert_eq!(end["result"]["content"], json!([text(shown)]), "{name}");
        assert_eq!(end["isError"], true);
    }
}

/// Claude answers an interrupt that comes before the prompt started with the
/// prompt still queued, and would run it.
#[test]
fn stopping_before_claude_starts_takes_the_prompt_back() {
    let folder = with_claude();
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
    let folder = with_claude();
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

/// The turn goes on, so nothing else tells the app to take it away.
#[test]
fn a_request_claude_takes_back_closes_its_dialog() {
    let folder = with_claude();
    let input = json!({"command": "touch b"});
    let mut steps = vec![want_user("p")];
    steps.extend(message("m", &[tool("t1", "Bash", input.clone())]));
    steps.push(can_use("r1", "t1", "Bash", input, Value::Null));
    steps.push(json!({"file": "shown"}));
    steps.push(json!({"say": {"type": "control_cancel_request", "request_id": "r1"}}));
    steps.push(done(0.0));
    folder.script(1, &steps);
    let mut pi = folder.start();
    pi.prompt("go");
    let dialog = pi.until(json!({"method": "select"}));
    std::fs::write(folder.dir.join("shown"), "").unwrap();
    pi.settled();
    let closed = json!({"type": "extension_ui_response", "id": dialog["id"], "cancelled": true});
    assert_eq!(pi.all("extension_ui_response"), [&closed]);
}

#[test]
fn messages_sent_while_it_works_queue() {
    let folder = with_claude();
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
    let folder = with_claude();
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

/// Whoever asked waits: the server changes nothing in the session until then.
#[test]
fn what_waits_for_claude_is_answered_when_another_conversation_opens() {
    let folder = with_claude();
    let mut steps = answers("Hi");
    // Claude says nothing to the compaction.
    steps.push(want_user("c"));
    folder.script(1, &steps);
    // Nor to what takes a message back.
    folder.script(2, &[want_user("p"), replay("p")]);
    let mut pi = folder.start();
    pi.prompt("hi");
    pi.settled();
    let answer_to = |pi: &mut Translator, id: &str| {
        pi.send(json!({"type": "new_session", "id": "new"}));
        pi.until(json!({"type": "response", "id": id}))
    };
    pi.send(json!({"type": "compact", "id": "c"}));
    let answer = answer_to(&mut pi, "c");
    assert_eq!(answer["error"], "Another conversation was opened");
    pi.until(json!({"type": "response", "id": "new"}));
    assert_eq!(pi.get(json!({"type": "get_state"}))["isCompacting"], false);

    pi.prompt("go");
    pi.until(json!({"type": "agent_start"}));
    pi.get(json!({"type": "steer", "message": "more"}));
    pi.send(json!({"type": "clear_queue", "id": "q"}));
    let answer = answer_to(&mut pi, "q");
    let nothing = json!({"steering": [], "followUp": []});
    assert_eq!(answer["data"], nothing, "it may have it already");
}

#[test]
fn it_compacts() {
    let folder = with_claude();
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
    let folder = with_claude();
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
    pi.get(json!({"type": "set_model", "provider": "claude-code", "modelId": "claude-big-9"}));
    pi.get(json!({"type": "set_thinking_level", "level": "low"}));
    pi.get(json!({"type": "set_session_name", "name": "Plums"}));
    pi.prompt("remember PLUM");
    pi.settled();
    let id = pi.get(json!({"type": "get_state"}))["sessionId"].clone();
    let before = pi.get(json!({"type": "get_messages"}));
    assert_eq!(pi.finish().0, Some(0));
    let native = native_of(&file);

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

/// A turn for each of `costs`, which is what claude counts at its end.
fn turns<const N: usize>(costs: [f64; N]) -> Vec<Value> {
    let turn = |cost| {
        let mut steps = answers("Hi");
        steps.pop();
        steps.push(done(cost));
        steps
    };
    costs.map(turn).concat()
}

/// What the session costs after one more turn.
fn cost_of_a_turn(pi: &mut Translator) -> Value {
    pi.prompt("go");
    pi.settled();
    pi.get(json!({"type": "get_session_stats"}))["cost"].take()
}

/// A claude process that nothing was saved for counts from zero, also one that
/// resumes.
#[test]
fn what_a_conversation_cost_before_it_was_resumed_still_counts() {
    let folder = with_claude();
    folder.script(1, &turns([0.25, 0.5]));
    folder.script(3, &turns([0.125, 0.25]));
    let mut pi = folder.start();
    let file = pi.file();
    let mut costs = Vec::new();
    for resumes in [false, true] {
        if resumes {
            pi.get(json!({"type": "new_session"}));
            pi.get(json!({"type": "get_available_models"}));
            pi.get(json!({"type": "switch_session", "sessionPath": file}));
        }
        for _ in 0..2 {
            costs.push(cost_of_a_turn(&mut pi));
        }
    }
    assert_eq!(costs, [0.25, 0.5, 0.625, 0.75]);
}

/// The file where claude keeps its conversation `native`, in its folder
/// `config`.
fn transcript(config: &Path, native: &Value) -> PathBuf {
    let project = config.join("projects").join("-some-project");
    std::fs::create_dir_all(&project).unwrap();
    project.join(format!("{}.jsonl", native.as_str().unwrap()))
}

/// What claude adds to that file when it ends, unless it is killed.
fn cost_state(native: &Value, cost: Value) -> String {
    let state = json!({"type": "cost-state", "sessionId": native, "totalCostUSD": cost});
    format!("{state}\n")
}

fn add(file: &Path, text: &[u8]) {
    let file = std::fs::File::options()
        .append(true)
        .create(true)
        .open(file);
    file.unwrap().write_all(text).unwrap();
}

/// Claude goes on from the cost it saved when it ended, in the folder the user
/// gave it or in its usual one.
#[test]
fn a_cost_claude_goes_on_from_is_not_counted_twice() {
    for in_home in [true, false] {
        let mut folder = with_claude();
        let own = folder.dir.join("own");
        let config = if in_home {
            folder.home = Some(own.clone());
            own.join(".claude")
        } else {
            folder.vars.push(("CLAUDE_CONFIG_DIR", own.clone().into()));
            own
        };
        std::fs::create_dir_all(config.join("projects").join("-another")).unwrap();
        folder.script(1, &turns([0.125, 0.25]));
        // The first one adds nothing to what was saved.
        folder.script(2, &turns([0.25, 0.375]));
        // The third is the new session's.
        folder.script(4, &turns([0.5]));
        let mut pi = folder.start();
        let file = pi.file();
        assert_eq!(cost_of_a_turn(&mut pi), 0.125);
        assert_eq!(cost_of_a_turn(&mut pi), 0.25);
        assert_eq!(pi.finish().0, Some(0));
        let native = native_of(&file);
        let kept = transcript(&config, &native);

        add(&kept, cost_state(&native, json!(0.25)).as_bytes());
        let mut pi = folder.start_with(&["--session", file.to_str().unwrap()]);
        assert_eq!(cost_of_a_turn(&mut pi), 0.25);
        assert_eq!(cost_of_a_turn(&mut pi), 0.375);

        pi.get(json!({"type": "new_session"}));
        pi.get(json!({"type": "get_available_models"}));
        assert!(folder.agent_ends(2));
        add(&kept, cost_state(&native, json!(0.375)).as_bytes());
        pi.get(json!({"type": "switch_session", "sessionPath": file}));
        assert_eq!(cost_of_a_turn(&mut pi), 0.5);
        let mut saved = entries(&file);
        saved.retain(|entry| entry["customType"] == "gentle-agent.cost");
        let saved: Vec<_> = saved.iter().map(|entry| &entry["data"]).collect();
        let whole = [0.125, 0.25, 0.375, 0.5].map(|cost| json!({"total": cost, "own": cost}));
        assert_eq!(saved, whole.iter().collect::<Vec<_>>());
    }
}

/// A claude that is killed saves nothing: the next one goes on from what an
/// earlier one saved, as seen with 2.1.358.
#[test]
fn what_a_killed_claude_cost_still_counts() {
    let mut folder = with_claude();
    let config = folder.dir.join("own");
    folder
        .vars
        .push(("CLAUDE_CONFIG_DIR", config.clone().into()));
    let mut pi = folder.script(1, &turns([0.25, 0.5])).start();
    let file = pi.file();
    assert_eq!(cost_of_a_turn(&mut pi), 0.25);
    assert_eq!(cost_of_a_turn(&mut pi), 0.5);
    assert_eq!(pi.finish().0, Some(0));
    let native = native_of(&file);
    let kept = transcript(&config, &native);
    // What each process counts after its turn, what it saves, and the total.
    for (start, (counts, saves, total)) in [
        (0.25, Some(0.25), 0.75),
        (0.5, None, 1.0),
        (0.5, Some(0.5), 1.25),
        (0.75, None, 1.5),
    ]
    .into_iter()
    .enumerate()
    {
        folder.script(start + 2, &turns([counts]));
        let mut pi = folder.start_with(&["--session", file.to_str().unwrap()]);
        assert_eq!(cost_of_a_turn(&mut pi), total);
        assert_eq!(pi.finish().0, Some(0));
        if let Some(cost) = saves {
            add(&kept, cost_state(&native, json!(cost)).as_bytes());
        }
    }
}

#[test]
fn only_a_cost_claude_saved_for_the_conversation_is_gone_on_from() {
    let native = json!("NATIVE");
    let state = |cost: Value| cost_state(&native, cost);
    let said = |content: Value| {
        let message = json!({"role": "user", "content": content});
        format!(
            "{}\n",
            json!({"type": "user", "sessionId": native, "message": message})
        )
    };
    let quoted = said(json!(state(json!(0.125))));
    let nested = said(json!([{"type": "cost-state", "sessionId": native, "totalCostUSD": 0.125}]));
    let another = cost_state(&json!("another"), json!(0.125));
    let good = state(json!(0.25));
    let zero = [
        said(json!("Hi")),
        quoted.clone(),
        nested.clone(),
        another.clone(),
        state(json!(-0.25)),
        state(json!("0.25")),
    ];
    let zero = zero.map(|text| (text.into_bytes(), 0.75));
    // None of what follows it hides it.
    let mut noisy = [&*good, &quoted, &nested, &another].concat().into_bytes();
    noisy.extend(b"\xff\"cost-state\"\n{\"type\":\"cost-state\",\n");
    for (text, total) in zero.into_iter().chain([(noisy, 0.5)]) {
        let mut folder = with_claude();
        let config = folder.dir.join("own");
        folder
            .vars
            .push(("CLAUDE_CONFIG_DIR", config.clone().into()));
        folder.script(1, &turns([0.25]));
        folder.script(2, &turns([0.5]));
        let mut pi = folder.start();
        let file = pi.file();
        assert_eq!(cost_of_a_turn(&mut pi), 0.25);
        assert_eq!(pi.finish().0, Some(0));
        let native = native_of(&file);
        let id = native.as_str().unwrap().as_bytes();
        // Not as text: one line isn't.
        let mut kept = Vec::new();
        let mut rest = &*text;
        while let Some(at) = rest.windows(6).position(|part| part == b"NATIVE") {
            kept.extend([&rest[..at], id].concat());
            rest = &rest[at + 6..];
        }
        kept.extend(rest);
        add(&transcript(&config, &native), &kept);
        let mut pi = folder.start_with(&["--session", file.to_str().unwrap()]);
        let shown = String::from_utf8_lossy(&text);
        assert_eq!(cost_of_a_turn(&mut pi), total, "{shown}");
    }
}

/// As with a full disk: what was said meanwhile is lost, and nothing else.
#[test]
fn what_could_not_be_saved_hides_nothing_of_the_rest() {
    let folder = with_claude();
    let steps = ["One", "Two", "Three", "Four"].map(answers);
    folder.script(1, &steps.concat());
    let mut pi = folder.start();
    let file = pi.file();
    let mut say = |text: &str| {
        pi.prompt(text);
        pi.settled();
        pi.get(json!({"type": "get_state"}));
    };
    say("first");
    // A folder in its place takes no writing on any system.
    let aside = file.with_extension("aside");
    std::fs::rename(&file, &aside).unwrap();
    std::fs::create_dir(&file).unwrap();
    say("second");
    std::fs::remove_dir(&file).unwrap();
    // What a write cut short leaves.
    let mut whole = std::fs::read(&aside).unwrap();
    whole.extend(br#"{"type":"message","id":"ha"#);
    std::fs::write(&file, whole).unwrap();
    say("third");
    say("fourth");
    let warned = pi.all("extension_ui_request").into_iter();
    let warned = warned.filter(|it| it["notifyType"] == "warning");
    assert!(warned.count() > 0, "it says so");
    pi.finish();

    let mut pi = folder.start_with(&["--session", file.to_str().unwrap()]);
    let messages = pi.get(json!({"type": "get_messages"}));
    let messages = messages["messages"].as_array().unwrap().iter();
    let said: Vec<_> = messages
        .map(|message| match &message["content"] {
            Value::String(text) => text.clone(),
            blocks => blocks[0]["text"].as_str().unwrap().to_string(),
        })
        .collect();
    assert_eq!(said, ["first", "One", "third", "Three", "fourth", "Four"]);
}

/// What lists the sessions only reads the first line.
#[test]
fn a_new_file_cut_short_is_written_again_whole() {
    let folder = with_claude();
    let mut steps = answers("One");
    steps.insert(1, json!({"file": "go"}));
    folder.script(1, &steps);
    let mut pi = folder.start();
    let file = pi.file();
    std::fs::create_dir_all(&file).unwrap();
    // Cut short as its first message is saved.
    pi.prompt("first");
    pi.until(json!({"method": "notify", "notifyType": "warning"}));
    std::fs::remove_dir(&file).unwrap();
    std::fs::write(&file, r#"{"type":"session","ver"#).unwrap();
    std::fs::write(folder.dir.join("go"), "").unwrap();
    pi.settled();
    pi.finish();
    let entries = entries(&file);
    assert_eq!(entries[0]["type"], "session");
    let said = entries.iter().filter(|it| it["type"] == "message");
    let said: Vec<_> = said.map(|it| &it["message"]["role"]).collect();
    assert_eq!(said, ["user", "assistant"]);
}

#[test]
fn a_saved_session_keeps_the_permission_mode_the_user_chose() {
    let folder = with_claude();
    let mut steps = vec![
        want_control("set_permission_mode", "m"),
        say_ok("m", json!({"mode": "acceptEdits"})),
        want_user("p"),
        // One claude changes by itself is not the user's.
        json!({"say": {"type": "system", "subtype": "status", "status": null,
            "permissionMode": "bypassPermissions"}}),
    ];
    steps.extend(message("m", &[text("Hi")]));
    steps.push(done(0.0));
    folder.script(1, &steps);
    let mut pi = folder.start();
    let file = pi.file();
    pi.desktop("set_permission_mode", json!({"mode": "yolo"}));
    pi.prompt("hi");
    pi.settled();
    pi.finish();
    let mut pi = folder.start_with(&["--session", file.to_str().unwrap()]);
    pi.get(json!({"type": "get_available_models"}));
    let args = folder.read("args");
    assert!(args.contains("--permission-mode\nacceptEdits\n"), "{args}");
}

#[test]
fn what_is_not_a_conversation_of_today_is_refused_untouched() {
    let folder = with_claude();
    let pis = folder.dir.join("pi.jsonl");
    let pis = pis.to_str().unwrap();
    let reason = format!("{pis} isn't a conversation that can go on here");
    let header = json!({"type": "session", "version": 2, "id": "s", "cwd": "/"});
    let looping = json!({"type": "session", "version": 3, "id": "s", "cwd": "/"});
    let one = json!({"type": "custom", "id": "a", "parentId": "a"});
    // The last without the end of its line, which would be added.
    for text in [
        String::new(),
        "not one".into(),
        format!("{looping}\n{one}\n"),
        header.to_string(),
    ] {
        std::fs::write(pis, &text).unwrap();
        let (code, stderr) = folder.start_with(&["--session", pis]).finish();
        assert_eq!(code, Some(1));
        assert!(stderr.contains(&reason), "{stderr}");
        assert_eq!(std::fs::read_to_string(pis).unwrap(), text);
    }
    let mut pi = folder.start();
    let id = pi.get(json!({"type": "get_state"}))["sessionId"].clone();
    let error = pi.refused(json!({"type": "switch_session", "sessionPath": pis}));
    assert_eq!(error, reason);
    assert_eq!(pi.get(json!({"type": "get_state"}))["sessionId"], id);
    assert_eq!(std::fs::read_to_string(pis).unwrap(), header.to_string());
}

#[test]
fn it_starts_and_switches_sessions() {
    let folder = with_claude();
    folder.script(1, &answers("First"));
    folder.script(2, &answers("Second"));
    folder.script(3, &answers("First again"));
    let mut pi = folder.start();
    let first = pi.file();
    pi.prompt("one");
    pi.settled();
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
    let native = native_of(&first);
    let args = folder.read("args");
    assert!(args.contains(&format!("--resume\n{}\n", native.as_str().unwrap())));
    assert!(folder.agent_ends(1) && folder.agent_ends(2));
}

// ── The plan's limits ─────────────────────────────────────────────────────

/// As 2.1.354 tells them in its own stream, in the records Gentle Shell tells
/// them with.
#[test]
fn the_plan_limits_are_the_ones_claude_tells() {
    let folder = with_claude();
    let window = |used: f64, resets: u64| json!({"utilization": used, "resetsAt": resets});
    let tells = |status: &str, windows: Value| {
        json!({"say": {"type": "rate_limit_event", "rate_limit_info": {"status": status,
            "rateLimitType": "seven_day", "unifiedWindows": windows}}})
    };
    let another = window(0.75, 1_798_862_400);
    let all = json!({"five_hour": window(0.5, 1_798_800_000),
        "seven_day": window(0.25, 1_798_862_400), "another": another});
    folder.script(
        1,
        &[
            want_user("p"),
            replay("p"),
            tells("allowed", all),
            // None that is known: nothing is told instead of a guess.
            tells("allowed", json!({"another": another})),
            tells("rejected", json!({"five_hour": window(1.0, 1_798_800_000)})),
            done(0.0),
        ],
    );
    let mut pi = folder.start();
    let offered = pi.desktop("capabilities", json!({}));
    let events = offered["data"]["events"].as_array().unwrap();
    assert!(events.contains(&json!("rate_limit")), "{events:?}");
    pi.prompt("go");
    pi.settled();
    let widgets = pi.all("extension_ui_request").into_iter();
    let widgets = widgets.filter(|it| it["widgetKey"] == "gentle-desktop-rpc");
    let mut told: Vec<_> = widgets.map(desktop_payload).collect();
    told.retain(|said| said["event"] == "rate_limit");
    for said in &mut told {
        assert_eq!(said["data"]["source"], "response");
        let snapshot = said["data"]["snapshots"][0].as_object_mut().unwrap();
        assert!(snapshot.remove("fetchedAt").unwrap().is_u64());
    }
    let snapshot = |reached: bool, windows: Value| {
        json!([{"provider": "claude-code", "status": "ok",
            "limits": [{"name": "claude", "limitReached": reached, "windows": windows}]}])
    };
    let five = |used: f64| {
        json!({"label": "5h", "usedPercent": used, "windowSeconds": 18_000,
            "resetAt": 1_798_800_000_000u64})
    };
    let week = json!({"label": "7d", "usedPercent": 25.0, "windowSeconds": 604_800,
        "resetAt": 1_798_862_400_000u64});
    let told: Vec<_> = told.iter().map(|said| &said["data"]["snapshots"]).collect();
    assert_eq!(
        told,
        [
            &snapshot(false, json!([five(50.0), week])),
            &snapshot(true, json!([five(100.0)])),
        ]
    );
}

/// Claude tells its limits only when they change, and an app that opens again
/// a session that never stopped, or another conversation in it, wasn't there.
#[test]
fn who_opens_the_session_again_is_told_the_plan_limits() {
    let folder = with_claude();
    let windows = json!({"five_hour": {"utilization": 0.35, "resetsAt": 1_798_800_000}});
    let mut steps = vec![json!({"say": {"type": "rate_limit_event",
        "rate_limit_info": {"status": "allowed", "unifiedWindows": windows}}})];
    steps.extend(answers("Hi"));
    folder.script(1, &steps);
    let mut pi = folder.start();
    pi.prompt("go");
    pi.settled();
    let event = |pi: &mut Translator| {
        let part = json!({"method": "setWidget", "widgetKey": "gentle-desktop-rpc"});
        desktop_payload(&pi.until(part))
    };
    let told = pi.all("extension_ui_request").into_iter();
    let told = told.filter(|it| it["widgetKey"] == "gentle-desktop-rpc");
    let mut told = told.map(desktop_payload);
    let first = told.find(|said| said["event"] == "rate_limit").unwrap();
    for new in [false, true] {
        if new {
            pi.get(json!({"type": "new_session"}));
        }
        let sequence = pi.desktop("get_snapshot", json!({}))["data"]["sequence"].clone();
        let again = event(&mut pi);
        assert_eq!(again["event"], "rate_limit");
        // The next one, or the app would take it for a gap.
        assert_eq!(again["seq"], sequence.as_u64().unwrap() + 1);
        assert_eq!(again["data"], first["data"]);
    }
}

// ── Claude's own subagents ────────────────────────────────────────────────

#[test]
fn subagents_show_apart_and_can_be_stopped() {
    let folder = with_claude();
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
    assert_eq!(start["args"]["agent"], "gentle-ai-explore");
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
    assert_eq!(task.summary.agent, "gentle-ai-explore");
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
    // Claude doesn't tell what each of its own cost.
    assert_eq!(last["usage"], json!({"total": 77, "cost": null}));
    let answer = pi.desktop("list_subagents", json!({}));
    assert_eq!(answer["data"]["agents"][0]["status"], "cancelled");
    let end = pi.all("tool_execution_end")[0];
    assert_eq!(end["result"]["content"], json!([text("One line")]));
    assert_eq!(end["result"]["details"]["gentleAgents"]["taskId"], "a1");
    assert_eq!(
        end["result"]["details"]["gentleAgents"]["agent"],
        "gentle-ai-explore"
    );
    // None of it is the main agent's.
    assert_eq!(pi.messages("assistant").len(), 2);
    assert_eq!(pi.messages("user").len(), 1);
    assert_eq!(pi.all("tool_execution_start").len(), 1);
}

/// Real claude 2.1.358 says `completed` only when the command exits with 0,
/// and says it before it lists what is left; the other way is taken too.
#[test]
fn how_a_job_went_is_told_before_or_after_it_ends() {
    let folder = with_claude();
    let run = |ids: &[&str]| {
        let task = |id: &&str| json!({"task_id": id, "task_type": "local_bash", "description": id});
        let tasks: Vec<_> = ids.iter().map(task).collect();
        json!({"say": {"type": "system", "subtype": "background_tasks_changed", "tasks": tasks}})
    };
    let ended = |id: &str, status: &str| {
        json!({"say": {"type": "system", "subtype": "task_notification", "task_id": id,
            "status": status, "summary": "x"}})
    };
    let ways = [
        ("completed", "exited", Some(json!(0))),
        ("failed", "failed", None),
        ("stopped", "stopped", None),
    ];
    let mut steps = vec![want_user("p"), replay("p")];
    for (said, ..) in &ways {
        steps.extend([run(&[said]), ended(said, said), run(&[])]);
        let late = format!("late {said}");
        steps.extend([run(&[&late]), run(&[]), ended(&late, said)]);
    }
    steps.push(done(0.0));
    folder.script(1, &steps);
    let mut pi = folder.start();
    pi.prompt("go");
    pi.settled();
    let widgets = pi.seen.iter();
    let widgets = widgets.filter(|r| r["widgetKey"] == "gentle-desktop-rpc");
    let events = widgets.map(desktop_payload);
    let mut events = events.filter(|payload| payload["event"] == "jobs_update");
    let last = events.next_back().unwrap()["data"].clone();
    assert_eq!(last, pi.desktop("list_jobs", json!({}))["data"]);
    for (said, status, code) in ways {
        for id in [said.to_string(), format!("late {said}")] {
            let mut jobs = last["jobs"].as_array().unwrap().iter();
            let job = jobs.find(|job| job["id"] == *id).unwrap();
            assert_eq!(job["status"], status, "{id}");
            assert_eq!(job.get("exitCode"), code.as_ref(), "{id}");
        }
    }
}

/// One that took long goes after many that began later and ended before: how
/// it went is told all the same, and it is the oldest end that leaves. Only
/// its end says how it went, not its progress.
#[test]
fn the_last_jobs_that_ended_are_kept() {
    let folder = with_claude();
    let run = |ids: &[&str]| {
        let task = |id: &&str| json!({"task_id": id, "task_type": "local_bash", "description": id});
        let tasks: Vec<_> = ids.iter().map(task).collect();
        json!({"say": {"type": "system", "subtype": "background_tasks_changed", "tasks": tasks}})
    };
    let told = |subtype: &str, id: &str, status: &str| {
        json!({"say": {"type": "system", "subtype": subtype, "task_id": id,
            "status": status, "summary": "x"}})
    };
    let mut steps = vec![want_user("p"), replay("p"), run(&["long"])];
    let short: Vec<_> = (0..20).map(|n| format!("s{n}")).collect();
    for id in &short {
        steps.push(run(&["long", id]));
        steps.push(told("task_progress", id, "waiting"));
        steps.push(run(&["long"]));
    }
    steps.push(told("task_notification", "long", "failed"));
    steps.push(run(&[]));
    steps.push(done(0.0));
    folder.script(1, &steps);
    let mut pi = folder.start();
    pi.prompt("go");
    pi.settled();
    let list = pi.desktop("list_jobs", json!({}));
    let jobs = list["data"]["jobs"].as_array().unwrap().iter();
    let jobs: Vec<_> = jobs
        .map(|job| (job["id"].clone(), job["status"].clone()))
        .collect();
    let mut expected = vec![(json!("long"), json!("failed"))];
    expected.extend(short[1..].iter().map(|id| (json!(id), json!("exited"))));
    assert_eq!(jobs, expected);
}

/// Real claude 2.1.358: a command in the background and a `Monitor` are both
/// `local_bash`, and each change lists all that run, subagents too.
#[test]
fn what_it_leaves_running_is_listed_as_jobs() {
    let folder = with_claude();
    let task = |id: &str, kind: &str| {
        json!({"task_id": id, "task_type": kind, "description": format!("Run {id}"),
            "start_time": 5})
    };
    let run = |tasks: Value| json!({"say": {"type": "system", "subtype": "background_tasks_changed", "tasks": tasks}});
    let ended = |id: &str, status: &str| {
        json!({"say": {"type": "system", "subtype": "task_notification", "task_id": id,
            "status": status, "summary": "x"}})
    };
    let (one, two) = (task("b1", "local_bash"), task("b2", "local_bash"));
    let mut steps = vec![want_user("p"), replay("p")];
    steps.extend([
        run(json!([one])),
        run(json!([one, two, task("a1", "local_agent")])),
    ]);
    steps.extend(message("m", &[text("Waiting")]));
    steps.push(done(0.0));
    steps.push(want_user("p2"));
    steps.push(replay("p2"));
    steps.extend([
        ended("b1", "completed"),
        run(json!([two])),
        ended("b2", "stopped"),
        run(json!([])),
        // One that goes on again keeps its id.
        run(json!([two])),
    ]);
    steps.extend(message("m2", &[text("Done")]));
    steps.push(done(0.0));
    folder.script(1, &steps);
    let mut pi = folder.start();
    let offered = pi.desktop("capabilities", json!({}));
    let offers = |list: &str, name: &str| {
        let names = offered["data"][list].as_array().unwrap();
        names.contains(&json!(name))
    };
    assert!(offers("methods", "list_jobs") && offers("events", "jobs_update"));
    assert!(!offers("methods", "cancel_job"));
    assert_eq!(
        pi.desktop("list_jobs", json!({}))["data"],
        json!({"jobs": []})
    );
    pi.prompt("go");
    pi.settled();
    let states = |data: &Value| -> Vec<String> {
        let jobs = data["jobs"].as_array().unwrap().iter();
        jobs.map(|job| {
            let is_over = !job["endedAt"].is_null();
            format!("{} {} {is_over}", job["id"], job["status"]).replace('"', "")
        })
        .collect()
    };
    let list = pi.desktop("list_jobs", json!({}));
    assert_eq!(
        states(&list["data"]),
        ["b1 running false", "b2 running false"]
    );
    assert_eq!(list["data"]["jobs"][0]["label"], "Run b1");
    assert_eq!(list["data"]["jobs"][0]["startedAt"], 5);
    pi.prompt("and now");
    pi.settled();
    let told = |pi: &Translator| -> Vec<Vec<String>> {
        let widgets = pi.seen.iter();
        let widgets = widgets.filter(|r| r["widgetKey"] == "gentle-desktop-rpc");
        let events = widgets.map(desktop_payload);
        let events = events.filter(|payload| payload["event"] == "jobs_update");
        events.map(|payload| states(&payload["data"])).collect()
    };
    assert_eq!(
        told(&pi),
        [
            vec!["b1 running false"],
            vec!["b1 running false", "b2 running false"],
            vec!["b1 exited true", "b2 running false"],
            vec!["b1 exited true", "b2 stopped true"],
            vec!["b1 exited true", "b2 running false"],
        ]
    );
    // Another conversation has none of them.
    pi.get(json!({"type": "new_session"}));
    assert_eq!(told(&pi).last().unwrap(), &Vec::<String>::new());
    assert_eq!(
        pi.desktop("list_jobs", json!({}))["data"],
        json!({"jobs": []})
    );
}

// ── Through the app's own transport ───────────────────────────────────────

#[test]
fn the_apps_process_runs_it() {
    use pi_rpc::{Incoming, LaunchSpec, PiProcess, UiAnswer, UiMethod};
    let folder = with_claude();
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
        cwd: folder.work.clone(),
        env: [
            ("GS_ROLE".into(), "translator".into()),
            ("GS_ARGS".into(), folder.args(&[]).into()),
        ]
        .into_iter()
        .chain(
            folder
                .env()
                .map(|(name, value)| (name.into(), value.into())),
        )
        .collect(),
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
            // Asked with a signal, but on Windows by closing its input.
            assert_eq!(code, Some(if cfg!(windows) { 0 } else { 143 }));
            break;
        }
    }
    assert!(folder.agent_ends(1));
}

// ── Claude's sessions write to each other ─────────────────────────────────

/// As seen with 2.1.358: what one writes to another has its name and the same
/// id at both ends, and who it is among those that run is in claude's folder.
#[test]
fn what_claudes_sessions_write_to_each_other_is_told_as_between_pis() {
    let mut folder = with_claude();
    let config = folder.dir.join("own");
    std::fs::create_dir_all(config.join("sessions")).unwrap();
    for (file, id, name) in [
        ("1.json", "n1", "One"),
        ("2.json", "n2", "Two"),
        ("3.json", "n3", "Twins"),
        ("4.json", "n4", "Twins"),
    ] {
        let socket = format!("/tmp/{id}.sock");
        let peer = json!({"sessionId": id, "name": name, "messagingSocketPath": socket});
        std::fs::write(config.join("sessions").join(file), peer.to_string()).unwrap();
    }
    folder.vars.push(("CLAUDE_CONFIG_DIR", config.into()));
    let to = [
        ("t1", "One", json!("m1")),
        ("t2", "uds:/tmp/n2.sock", json!("m2")),
        ("t3", "One [6c8d01]", json!("m3")),
        ("t4", "Twins", json!("m4")),
        ("t5", "a-subagent", Value::Null),
    ];
    let mut steps = vec![want_user("p"), replay("p")];
    let calls = to
        .iter()
        .map(|(id, to, _)| tool(id, "SendMessage", json!({"to": to, "message": "Go on"})));
    steps.extend(message("m", &calls.collect::<Vec<_>>()));
    for (id, _, sent) in &to {
        let result = json!({"success": true, "message": "Sent", "msg_id": sent});
        steps.push(tool_result(id, json!("Sent"), result));
    }
    let heard = |from: &str, kind: &str| {
        json!({"say": {"type": "user", "isReplay": true, "isSynthetic": true, "uuid": "u",
            "message": {"role": "user", "content": "<cross-session-message>Done</cross-session-message>"},
            "origin": {"kind": kind, "from": from, "msg_id": "m9", "name": "Two", "body": "Done"}}})
    };
    steps.push(heard("uds:/tmp/n2.sock", "peer"));
    steps.push(heard("uds:/tmp/gone.sock", "peer"));
    steps.push(heard("uds:/tmp/n2.sock", "task"));
    steps.extend(message("n", &[text("Good")]));
    steps.push(done(0.25));
    let mut pi = folder.script(1, &steps).start();
    let file = pi.file();
    pi.prompt("Hi");
    pi.settled();

    let ends = pi.all("tool_execution_end").into_iter();
    let ends: Vec<_> = ends
        .map(|end| end["result"]["details"]["gentleAgents"].clone())
        .collect();
    let sent = |id: &str, to: &str, name: &str| json!({"messageId": id, "recipientSessionId": to, "recipientLabel": name});
    let want = [
        sent("m1", "n1", "One"),
        sent("m2", "n2", "Two"),
        sent("m3", "n1", "One"),
        sent("m4", "Twins", "Twins"),
        Value::Null,
    ];
    assert_eq!(ends, want);

    let heard: Vec<_> = pi.messages("custom").into_iter().cloned().collect();
    let about = |from: &str| {
        json!({"gentleAgents": {"agent": "Two", "senderLabel": "Two",
        "senderSessionId": from, "correlationId": "m9", "message": "Done"}})
    };
    let about = [about("n2"), about("uds:/tmp/gone.sock")];
    assert_eq!(heard.len(), 2);
    for (message, about) in heard.iter().zip(&about) {
        assert_eq!(message["customType"], "gentle-agents.orchestrator-message");
        assert_eq!(message["content"], "Done");
        assert_eq!(message["display"], true);
        assert_eq!(&message["details"], about);
    }
    let kept = entries(&file);
    let kept = kept.iter().filter(|one| one["type"] == "custom_message");
    assert_eq!(kept.count(), 2);

    // What the others know this one by.
    let state = pi.get(json!({"type": "get_state"}));
    assert_eq!(state["nativeSessionId"], native_of(&file));
}
