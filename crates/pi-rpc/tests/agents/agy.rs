//! Antigravity, through a stand-in that speaks ACP as `agy acp` 1.5.17 does.

use std::path::Path;
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use crate::stand_in::{self, *};

pub const SESSION: &str = "s-1";

// ── What agy says, as recorded from 1.5.17, cut to what matters ───────────

/// Plays agy, with the answers every start needs.
pub fn play(dir: &Path) {
    let (mut model, mut level, mut mode) = (json!("gemini-big"), json!("high"), json!("default"));
    let has_limits = dir.join("has-limits").exists();
    stand_in::play(dir, |line| {
        let params = &line["params"];
        let mut more = None;
        let result = match line["method"].as_str()? {
            "initialize" => json!({"protocolVersion": 1, "agentInfo": {"version": "1.5.17"}}),
            "session/new" | "session/resume" => {
                let mut told = commands();
                if has_limits {
                    let all = &mut told["params"]["update"]["availableCommands"];
                    let usage = json!({"name": "usage", "description": "Show the quota"});
                    all.as_array_mut().unwrap().push(usage);
                }
                more = Some(told);
                let servers = params["mcpServers"].as_array();
                if let Some(name) = servers.and_then(|all| all.last()?["name"].as_str()) {
                    let _ = stand_in::GENTLE.set(name.into());
                }
                let variants = ["gemini-big-low", "gemini-big-high", "gemini-big-xhigh"];
                let variants = variants.into_iter().chain(["claude-small-low", "solo"]);
                let variants: Vec<_> = variants.map(|id| json!({"modelId": id})).collect();
                json!({"sessionId": SESSION, "models": {"availableModels": variants},
                    "configOptions": options(&model, &level, &mode)})
            }
            "session/set_config_option" if params["value"] != "nope" => {
                match params["configId"].as_str().unwrap() {
                    "model" => {
                        model = params["value"].clone();
                        let small = model == "claude-small";
                        level = json!(if small { "low" } else { "high" });
                    }
                    "thought_level" => level = params["value"].clone(),
                    _ => mode = params["value"].clone(),
                }
                json!({"configOptions": options(&model, &level, &mode)})
            }
            _ => return None,
        };
        let answer = json!({"jsonrpc": "2.0", "id": line["id"], "result": result});
        Some([answer].into_iter().chain(more).collect())
    });
}

fn commands() -> Value {
    json!({"jsonrpc": "2.0", "method": "session/update", "params": {"sessionId": SESSION,
        "update": {"sessionUpdate": "available_commands_update", "availableCommands": [
            {"name": "goal", "description": "Run until done."},
            {"name": "compact", "description": "Compact the conversation now."}]}}})
}

fn options(model: &Value, level: &Value, mode: &Value) -> Value {
    let named = |ids: &[&str]| -> Value {
        ids.iter()
            .map(|id| json!({"value": id, "name": format!("The {id}")}))
            .collect()
    };
    let mut options = vec![
        json!({"id": "model", "currentValue": model,
            "options": named(&["gemini-big", "claude-small", "solo"])}),
        json!({"id": "mode", "currentValue": mode,
            "options": named(&["default", "accept-edits", "auto", "plan"])}),
    ];
    if model != "solo" {
        options.push(json!({"id": "thought_level", "currentValue": level,
            "options": named(&["low", "high"])}));
    }
    json!(options)
}

fn update(update: Value) -> Value {
    json!({"say": {"jsonrpc": "2.0", "method": "session/update",
        "params": {"sessionId": SESSION, "update": update}}})
}

pub fn said(text: &str) -> Value {
    update(json!({"sessionUpdate": "agent_message_chunk",
        "content": {"type": "text", "text": text}}))
}

fn thought(text: &str) -> Value {
    update(json!({"sessionUpdate": "agent_thought_chunk",
        "content": {"type": "text", "text": text}}))
}

/// The model finished a message, with `used` tokens in the context.
pub fn used(used: u64) -> Value {
    update(json!({"sessionUpdate": "usage_update", "used": used, "size": 1000}))
}

pub fn want_prompt(name: &str) -> Value {
    json!({"want": {"method": "session/prompt"}, "as": name})
}

/// Ends the turn of the prompt wanted as `name`.
pub fn done(name: &str, reason: &str) -> Value {
    json!({"say": {"jsonrpc": "2.0", "id": format!("${name}/id"),
        "result": {"stopReason": reason, "usage": {"inputTokens": 10, "outputTokens": 5,
            "cachedReadTokens": 70, "cachedWriteTokens": 0, "totalTokens": 85}}}})
}

fn refuse(name: &str, code: i64, message: &str) -> Value {
    json!({"say": {"jsonrpc": "2.0", "id": format!("${name}/id"),
        "error": {"code": code, "message": message}}})
}

/// `value` with the fields of `more` over its own.
fn with(mut value: Value, more: &Value) -> Value {
    for (key, field) in more.as_object().unwrap() {
        value[key] = field.clone();
    }
    value
}

/// A tool call as agy tells it, with `more` fields.
fn call(id: &str, name: &str, input: &Value, more: &Value) -> Value {
    let call = json!({"toolCallId": id, "name": name, "status": "in_progress",
        "kind": "other", "title": format!("Run {name}"), "rawInput": input});
    with(call, more)
}

pub fn tool(id: &str, name: &str, input: &Value, more: &Value) -> Value {
    let start = json!({"sessionUpdate": "tool_call"});
    update(with(start, &call(id, name, input, more)))
}

pub fn tool_ends(id: &str, more: &Value) -> Value {
    let end = json!({"sessionUpdate": "tool_call_update", "toolCallId": id,
        "status": "completed"});
    update(with(end, more))
}

fn output(text: &str) -> Value {
    json!([{"type": "content", "content": {"type": "text", "text": text}}])
}

/// Asks as `r1` for permission to run `input`, the call `t1`.
pub fn may_i(input: &Value, options: Value) -> Value {
    let call = call("t1", "run_command", input, &json!({}));
    json!({"say": {"jsonrpc": "2.0", "id": "r1", "method": "session/request_permission",
        "params": {"sessionId": SESSION, "toolCall": call, "options": options}}})
}

pub fn allow_or_deny() -> Value {
    json!([{"optionId": "allow", "name": "Allow", "kind": "allow_once"},
        {"optionId": "deny", "name": "Deny", "kind": "reject_once"}])
}

/// A turn that answers one prompt with `answer`.
pub fn answers(answer: &str) -> Vec<Value> {
    vec![
        want_prompt("p"),
        said(answer),
        used(200),
        done("p", "end_turn"),
    ]
}

/// A stand-in agy with a harness's gemini folder.
pub fn with_agy() -> Folder {
    let mut folder = Folder::of("agy");
    let gemini = folder.dir.join("gemini");
    let plugin = gemini.join("config").join("plugins").join("engram-plugin");
    std::fs::create_dir_all(&plugin).unwrap();
    let servers = json!({"mcpServers": {"engram": {"command": "/opt/engram",
        "args": ["mcp"], "env": {"A": "b"}}}});
    std::fs::write(plugin.join("mcp_config.json"), servers.to_string()).unwrap();
    let gemini = gemini.display().to_string();
    let base = ["--gemini-dir", &gemini, "--app-data-dir", "../data"];
    folder.base = base.map(String::from).into();
    folder
}

impl Folder {
    /// The params of each `method` agy was sent.
    pub fn sent(&self, method: &str) -> Vec<Value> {
        let lines = self.received().into_iter();
        let mut lines: Vec<_> = lines.filter(|line| line["method"] == method).collect();
        lines.iter_mut().map(|line| line["params"].take()).collect()
    }

    /// The text of each prompt agy was sent.
    pub fn prompts(&self) -> Vec<String> {
        let prompts = self.sent("session/prompt").into_iter();
        let text = |p: Value| p["prompt"][0]["text"].as_str().unwrap().to_string();
        prompts.map(text).collect()
    }

    /// What agy was answered to its request `id`, whole.
    pub fn reply_to(&self, id: &str) -> Value {
        let mut lines = self.received().into_iter();
        lines.find(|line| line["id"] == id).unwrap()
    }
}

/// Who said what, in order; nothing for a message that only calls tools.
fn talk(pi: &Translator) -> Vec<(&str, &str)> {
    let ended = pi.all("message_end").into_iter();
    let ended = ended.map(|record| &record["message"]);
    ended
        .map(|message| {
            let content = &message["content"];
            let said = content.as_str().or(content[0]["text"].as_str());
            (message["role"].as_str().unwrap(), said.unwrap_or_default())
        })
        .collect()
}

// ── Starting ──────────────────────────────────────────────────────────────

#[test]
fn agy_starts_contained_and_hears_who_we_are() {
    let folder = with_agy();
    let mut pi = folder.start();
    pi.get(json!({"type": "get_available_models"}));
    let gemini = folder.dir.join("gemini").display().to_string();
    assert_eq!(
        folder.read("args").lines().collect::<Vec<_>>(),
        ["acp", "--gemini-dir", &gemini, "--app-data-dir", "../data"]
    );
    let hello = &folder.sent("initialize")[0];
    assert_eq!(hello["protocolVersion"], 1);
    assert_eq!(hello["clientInfo"]["name"], "gentle-shell");
    assert_eq!(
        hello["clientCapabilities"],
        json!({"elicitation": {"form": {}}})
    );
    // Named here, agy answers once they are ready.
    let work = folder.dir.join("work");
    let mut opened = folder.sent("session/new");
    let servers = opened[0]["mcpServers"].as_array_mut().unwrap();
    let gentle = servers.pop().unwrap();
    assert_eq!(
        opened,
        [
            json!({"cwd": work, "mcpServers": [{"name": "engram", "command": "/opt/engram",
            "args": ["mcp"], "env": [{"name": "A", "value": "b"}]}]})
        ]
    );
    assert_eq!(gentle["args"], json!(["agent-rpc", "mcp"]));
    assert!(folder.sent("session/set_config_option").is_empty());
}

#[test]
fn agy_never_starts_on_the_users_own_gemini() {
    for (more, reason) in [
        (vec![], "--harness ROOT or --gemini-dir DIR is needed"),
        (vec!["--settings", "/x"], "unknown option --settings"),
    ] {
        let folder = Folder::of("agy");
        let (code, stderr) = folder.start_with(&more).finish();
        assert_eq!(code, Some(2));
        assert_eq!(stderr.trim(), format!("agent-rpc: {reason}"));
        assert!(!folder.dir.join("starts").exists());
    }
}

#[test]
fn state_and_messages_do_not_wait_for_agy() {
    let folder = with_agy();
    folder.script(1, &[json!("by hand")]);
    let mut pi = folder.start();
    let state = pi.get(json!({"type": "get_state"}));
    assert_eq!(state["model"]["provider"], "antigravity");
    let messages = pi.get(json!({"type": "get_messages"}));
    assert_eq!(messages, json!({"messages": []}));
}

/// A start where agy refuses to open the conversation with `method`.
fn refuses_to_open(method: &str, code: i64, message: &str) -> [Value; 5] {
    [
        json!("by hand"),
        json!({"want": {"method": "initialize"}, "as": "i"}),
        json!({"say": {"id": "$i/id", "result": {}}}),
        json!({"want": {"method": method}, "as": "o"}),
        refuse("o", code, message),
    ]
}

/// The rest of it, where agy takes a new conversation.
fn takes_new() -> [Value; 3] {
    let (model, level, mode) = (json!("solo"), json!("high"), json!("default"));
    let result = json!({"sessionId": "s-2", "configOptions": options(&model, &level, &mode)});
    [
        json!({"want": {"method": "session/new"}, "as": "n"}),
        json!({"say": {"id": "$n/id", "result": result}}),
        json!({"say": commands()}),
    ]
}

#[test]
fn not_being_signed_in_ends_with_it_said() {
    let folder = with_agy();
    let steps = refuses_to_open("session/new", -32000, "Authentication required");
    folder.script(1, &steps);
    let (code, stderr) = folder.start().exit();
    assert_eq!(code, Some(1));
    let reason = "Antigravity isn't signed in. Sign in, then send your message again.";
    assert_eq!(stderr.trim(), format!("agent-rpc: {reason}"));
}

// ── What the app asks ─────────────────────────────────────────────────────

#[test]
fn models_levels_and_commands_are_antigravitys() {
    let folder = with_agy();
    let mut pi = folder.start();
    let data = pi.get(json!({"type": "get_available_models"}));
    let models = data["models"].as_array().unwrap();
    let named: Vec<_> = models
        .iter()
        .map(|m| (m["id"].as_str().unwrap(), m["name"].as_str().unwrap()))
        .collect();
    assert_eq!(
        named,
        [
            ("gemini-big", "The gemini-big"),
            ("claude-small", "The claude-small"),
            ("solo", "The solo"),
        ]
    );
    assert!(models.iter().all(|m| m["provider"] == "antigravity"));
    let levels = |at: usize| gentle_core::profiles::thinking_levels(&models[at]);
    assert_eq!(levels(0), ["low", "high", "xhigh"]);
    assert_eq!(levels(1), ["low"]);
    assert_eq!(levels(2), ["off"]);
    let data = pi.get(json!({"type": "get_commands"}));
    let names = data["commands"].as_array().unwrap().iter();
    let names: Vec<_> = names.map(|c| c["name"].as_str().unwrap()).collect();
    assert_eq!(names, ["goal", "gentle:desktop"]);
    let state = pi.get(json!({"type": "get_state"}));
    assert_eq!(state["model"]["id"], "gemini-big");
    assert_eq!(state["thinkingLevel"], "high");
}

#[test]
fn the_model_and_effort_change_live() {
    let folder = with_agy();
    folder.script(
        1,
        &[
            json!({"want": {"params": {"value": "nope"}}, "as": "bad"}),
            refuse("bad", -32602, "Unknown model ID: nope"),
        ],
    );
    let mut pi = folder.start();
    let set = |id: &str| json!({"type": "set_model", "provider": "antigravity", "modelId": id});
    let model = pi.get(set("claude-small"));
    assert_eq!(model["id"], "claude-small");
    let state = pi.get(json!({"type": "get_state"}));
    assert_eq!(state["model"]["id"], "claude-small");
    assert_eq!(state["thinkingLevel"], "low", "each model has its own");
    assert_eq!(pi.refused(set("nope")), "Unknown model ID: nope");
    pi.get(set("solo"));
    let state = pi.get(json!({"type": "get_state"}));
    assert_eq!(state["thinkingLevel"], "off");
    pi.get(set("gemini-big"));
    pi.get(json!({"type": "set_thinking_level", "level": "low"}));
    assert_eq!(pi.get(json!({"type": "get_state"}))["thinkingLevel"], "low");
    let last = folder.sent("session/set_config_option").pop().unwrap();
    assert_eq!(
        last,
        json!({"sessionId": SESSION, "configId": "thought_level", "value": "low"})
    );
}

/// It goes back to what each model begins with, but the user chose one.
#[test]
fn another_model_keeps_the_effort_the_user_chose() {
    let folder = with_agy();
    let mut pi = folder.start();
    let set = |id: &str| json!({"type": "set_model", "provider": "antigravity", "modelId": id});
    let level = |pi: &mut Translator| pi.get(json!({"type": "get_state"}))["thinkingLevel"].take();
    pi.get(json!({"type": "set_thinking_level", "level": "xhigh"}));
    for (model, expected) in [
        // The nearest of its own, and none when it has none.
        ("claude-small", "low"),
        ("solo", "off"),
        ("gemini-big", "xhigh"),
    ] {
        assert_eq!(pi.get(set(model))["id"], model);
        assert_eq!(level(&mut pi), expected, "{model}");
    }
}

/// The effort chosen while the model changes is the last word: the one from
/// before doesn't come back over it.
#[test]
fn an_effort_chosen_while_the_model_changes_stays() {
    let folder = with_agy();
    let mut pi = folder.start();
    let set = |id: &str| json!({"type": "set_model", "provider": "antigravity", "modelId": id});
    pi.get(json!({"type": "set_thinking_level", "level": "xhigh"}));
    pi.get(set("claude-small"));
    let mut big = set("gemini-big");
    big["id"] = json!("model");
    pi.send(big);
    pi.send(json!({"type": "set_thinking_level", "id": "effort", "level": "low"}));
    let mut left = vec!["model", "effort"];
    while !left.is_empty() {
        let answer = pi.until(json!({"type": "response", "success": true}));
        left.retain(|id| answer["id"] != *id);
    }
    assert_eq!(pi.get(json!({"type": "get_state"}))["thinkingLevel"], "low");
    let last = folder.sent("session/set_config_option").pop().unwrap();
    assert_eq!(
        last,
        json!({"sessionId": SESSION, "configId": "thought_level", "value": "low"})
    );
}

#[test]
fn an_effort_for_a_model_without_them_is_said() {
    let folder = with_agy();
    let notes = |effort: &str| {
        let mut pi = folder.start_with(&["--model", "solo", "--effort", effort]);
        pi.get(json!({"type": "get_available_models"}));
        let shown = pi.all("extension_ui_request").into_iter();
        let shown = shown.filter(|it| it["method"] == "notify");
        shown
            .map(|it| (it["notifyType"].clone(), it["message"].clone()))
            .collect::<Vec<_>>()
    };
    let said = (json!("warning"), json!("The solo has no high effort"));
    assert_eq!(notes("high"), [said]);
    // It is what the model has.
    assert_eq!(notes("off"), []);
    let set = folder.sent("session/set_config_option");
    assert!(set.iter().all(|it| it["configId"] != "thought_level"));
}

#[test]
fn the_permission_mode_changes_live() {
    let folder = with_agy();
    folder.script(
        1,
        &[
            want_prompt("p"),
            update(json!({"sessionUpdate": "current_mode_update", "currentModeId": "plan"})),
            done("p", "end_turn"),
        ],
    );
    let mut pi = folder.start();
    for (mode, theirs) in [
        ("yolo", "accept-edits"),
        ("normal", "default"),
        ("auto", "auto"),
    ] {
        let answer = pi.desktop("set_permission_mode", json!({"mode": mode}));
        assert_eq!(answer["data"]["mode"], mode);
        let sent = folder.sent("session/set_config_option").pop().unwrap();
        assert_eq!(sent["configId"], "mode");
        assert_eq!(sent["value"], theirs);
    }
    // It has no such mode: where it asks, and we answer.
    let answer = pi.desktop("set_permission_mode", json!({"mode": "super-yolo"}));
    assert_eq!(answer["data"]["mode"], "super-yolo");
    let sent = folder.sent("session/set_config_option").pop().unwrap();
    assert_eq!(sent["value"], "default");
    // One agy changed, without a name here: the stricter one.
    pi.prompt("go");
    pi.settled();
    let answer = pi.desktop("get_permission_mode", json!({}));
    assert_eq!(answer["data"]["mode"], "normal");
}

// ── A turn ────────────────────────────────────────────────────────────────

#[test]
fn a_prompt_streams_and_is_saved() {
    let folder = with_agy();
    folder.script(
        1,
        &[
            want_prompt("p"),
            thought("Easy.\n\n"),
            said("Hello"),
            said(" you"),
            used(200),
            done("p", "end_turn"),
        ],
    );
    let mut pi = folder.start();
    let file = pi.file();
    assert_eq!(pi.prompt("hi"), json!({"disposition": "started"}));
    assert_eq!(pi.settled()["aborted"], false);
    let updates = pi.all("message_update").into_iter();
    let updates: Vec<_> = updates
        .map(|u| u["assistantMessageEvent"]["type"].as_str().unwrap())
        .collect();
    assert_eq!(
        updates,
        [
            "thinking_start",
            "thinking_delta",
            "thinking_end",
            "text_start",
            "text_delta",
            "text_delta",
            "text_end"
        ]
    );
    let reply = pi.messages("assistant")[0].clone();
    assert_eq!(
        reply["content"],
        json!([{"type": "thinking", "thinking": "Easy.\n\n"}, text("Hello you")])
    );
    assert_eq!(reply["stopReason"], "stop");
    assert_eq!(reply["provider"], "antigravity");
    assert_eq!(reply["model"], "gemini-big");
    assert_eq!(
        folder.sent("session/prompt"),
        [json!({"sessionId": SESSION, "prompt": [text("hi")]})]
    );

    let messages = pi.get(json!({"type": "get_messages"}));
    assert_eq!(messages["messages"][1], reply);
    let entries = entries(&file);
    assert_eq!(entries[0]["gentleAgent"], json!({"kind": "agy"}));
    let own = entries
        .iter()
        .find(|entry| entry["customType"] == "gentle-agent.engine");
    assert_eq!(
        own.unwrap()["data"],
        json!({"kind": "agy", "session": SESSION})
    );
    let stats = pi.get(json!({"type": "get_session_stats"}));
    assert_eq!(
        stats["tokens"],
        json!({"input": 10, "output": 5, "cacheRead": 70, "cacheWrite": 0, "total": 85})
    );
    // What is in the context, not what the turn used.
    assert_eq!(
        stats["contextUsage"],
        json!({"tokens": 200, "contextWindow": 1000, "percent": 20.0})
    );
}

#[test]
fn images_go_to_agy() {
    let folder = with_agy();
    folder.script(1, &answers("Red"));
    let mut pi = folder.start();
    pi.get(json!({"type": "prompt", "message": "what color",
        "images": [{"type": "image", "data": "QUJD", "mimeType": "image/png"}]}));
    pi.settled();
    assert_eq!(
        folder.sent("session/prompt")[0]["prompt"],
        json!([text("what color"),
            {"type": "image", "data": "QUJD", "mimeType": "image/png"}])
    );
}

#[test]
fn a_turn_that_fails_says_why() {
    for (code, message, shown) in [
        (-32603, "Out of quota", "Out of quota"),
        (-32000, "Auth required", "Antigravity isn't signed in."),
    ] {
        let folder = with_agy();
        folder.script(1, &[want_prompt("p"), refuse("p", code, message)]);
        let mut pi = folder.start();
        pi.prompt("hi");
        assert_eq!(pi.settled()["aborted"], false);
        let reply = pi.messages("assistant")[0];
        assert_eq!(reply["stopReason"], "error");
        let error = reply["errorMessage"].as_str().unwrap();
        assert!(error.starts_with(shown), "{error}");
    }
    let folder = with_agy();
    let steps = [want_prompt("p"), said("No"), done("p", "refusal")];
    folder.script(1, &steps);
    let mut pi = folder.start();
    pi.prompt("hi");
    pi.settled();
    let error = &pi.messages("assistant")[1]["errorMessage"];
    assert_eq!(error, "Antigravity stopped: refusal");
}

// ── Tools, permissions and questions ──────────────────────────────────────

#[test]
fn tools_show_as_pis_cards() {
    let folder = with_agy();
    // As on Windows.
    let path = r"C:\My work\a.txt";
    let none = json!({});
    let ran = "Created At: 2026-12-28\nCompleted At: 2026-12-28\nCommand exited with code 3.\n\n\
        Command output:\na.txt\r\nerr\r\n";
    let calls = [
        (
            "read_file",
            json!({"Path": path, "StartLine": 3, "EndLine": 7}),
            none.clone(),
            none.clone(),
        ),
        (
            "edit_file",
            json!({"Path": path, "Target": "f", "Replacement": "F"}),
            none.clone(),
            json!({"content": [{"type": "diff", "path": path,
                "oldText": "a\r\nb\r\nc\r\nd\r\ne\r\nf\r\ng\r\n",
                "newText": "a\r\nb\r\nc\r\nd\r\ne\r\nF\r\nF2\r\ng\r\n"}]}),
        ),
        (
            "write_file",
            json!({"Path": path, "Content": "hola", "Overwrite": true}),
            none.clone(),
            none.clone(),
        ),
        (
            "run_command",
            json!({"CommandLine": "ls", "WaitMsBeforeAsync": 5000, "toolSummary": "List"}),
            json!({"kind": "execute"}),
            json!({"rawOutput": {"exit_code": 3}, "content": output(ran)}),
        ),
        (
            "mcp_engram_mem_save",
            json!({"title": "x", "toolSummary": "Save it"}),
            none.clone(),
            json!({"status": "failed", "content": output("no room")}),
        ),
        (
            "call_mcp_tool",
            json!({"ServerName": "e", "ToolName": "mem_search", "Arguments": {"query": "q"}}),
            none.clone(),
            none.clone(),
        ),
        (
            "search_web",
            json!({"query": "q"}),
            none.clone(),
            none.clone(),
        ),
        // Without a name of ours, by its kind.
        (
            "view_file",
            none.clone(),
            json!({"kind": "read", "locations": [{"path": path}]}),
            none.clone(),
        ),
        (
            "manage_task",
            json!({"Action": "list"}),
            none.clone(),
            none.clone(),
        ),
        // The harness's Engram, as 1.6.5 can call it.
        (
            "mcp_gentle-ai-engram_engram_mem_context",
            none.clone(),
            none.clone(),
            none.clone(),
        ),
    ];
    let mut steps = vec![want_prompt("p"), thought("Reading."), used(100)];
    for (n, (name, input, start, end)) in calls.iter().enumerate() {
        steps.push(tool(&format!("t{n}"), name, input, start));
        steps.push(tool_ends(&format!("t{n}"), end));
    }
    steps.extend([said("Done"), used(400), done("p", "end_turn")]);
    folder.script(1, &steps);
    let mut pi = folder.start();
    pi.prompt("go");
    pi.settled();

    let starts = pi.all("tool_execution_start").into_iter();
    let starts: Vec<_> = starts
        .map(|r| (r["toolName"].as_str().unwrap(), r["args"].clone()))
        .collect();
    let edits = json!([{"oldText": "f", "newText": "F"}]);
    assert_eq!(
        starts,
        [
            ("read", json!({"path": path, "offset": 3, "limit": 5})),
            ("edit", json!({"path": path, "edits": edits})),
            ("write", json!({"path": path, "content": "hola"})),
            ("bash", json!({"command": "ls", "description": "List"})),
            ("mem_save", json!({"title": "x"})),
            ("mem_search", json!({"query": "q"})),
            ("web_search", json!({"query": "q"})),
            ("read", json!({"path": path})),
            ("manage_task", json!({"Action": "list"})),
            ("mem_context", json!({})),
        ]
    );
    let ends = pi.all("tool_execution_end");
    assert_eq!(
        ends[1]["result"]["details"]["diff"],
        " 2 b\n 3 c\n 4 d\n 5 e\n-6 f\n+6 F\n+7 F2\n 7 g"
    );
    assert_eq!(
        ends[3]["result"]["content"],
        json!([text("a.txt\nerr\n")]),
        "without the frame agy puts for the model"
    );
    assert_eq!(ends[4]["result"]["content"], json!([text("no room")]));
    let failed = ends.iter().map(|end| end["isError"] == true);
    let failed: Vec<_> = failed.collect();
    // The command exited with 3.
    let mut expected = [false; 10];
    (expected[3], expected[4]) = (true, true);
    assert_eq!(failed, expected);
    let first = pi.messages("assistant")[0];
    assert_eq!(first["content"][0]["type"], "thinking");
    assert_eq!(first["content"][1]["id"], "t0", "in the message that calls");
    assert_eq!(first["stopReason"], "toolUse");
}

#[test]
fn its_steps_are_pis_todo() {
    let folder = with_agy();
    let steps = json!({"steps": [{"title": "One", "status": "done"},
        {"title": "Two", "status": "in_progress"}, {"title": "Three", "status": "pending"}]});
    folder.script(
        1,
        &[
            want_prompt("p"),
            tool("t1", "update_steps", &steps, &json!({})),
            tool_ends("t1", &json!({})),
            done("p", "end_turn"),
        ],
    );
    let mut pi = folder.start();
    pi.prompt("go");
    pi.settled();
    let end = pi.all("tool_execution_end")[0];
    assert_eq!(end["toolName"], "todo");
    let tasks = gentle_core::tools::todo_tasks(&end["result"]["details"]).unwrap();
    let tasks: Vec<_> = tasks.iter().map(|t| (&*t.title, &*t.status)).collect();
    assert_eq!(
        tasks,
        [
            ("One", "done"),
            ("Two", "in_progress"),
            ("Three", "pending")
        ]
    );
    // Gentle Shell reads this list when it goes on with the conversation.
    let kept = &end["result"]["details"]["gentleTodo"];
    let ids: Vec<_> = kept["tasks"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| &t["id"])
        .collect();
    assert_eq!(ids, [1, 2, 3]);
    assert_eq!(kept["nextId"], 4);
}

#[test]
fn a_permission_is_a_dialog() {
    let input = json!({"CommandLine": "touch b", "toolSummary": "Make b"});
    let mut lasting = allow_or_deny();
    let always = json!({"optionId": "all", "name": "Always here", "kind": "allow_always"});
    lasting.as_array_mut().unwrap().insert(1, always);
    let two = json!(["Allow once", "Deny"]);
    let three = json!(["Allow once", "Allow for this session", "Deny"]);
    let value = |value: &str| json!({"value": value});
    for (offered, options, answer, chosen) in [
        (allow_or_deny(), &two, value("Allow once"), "allow"),
        (allow_or_deny(), &two, value("Deny"), "deny"),
        (allow_or_deny(), &two, json!({"cancelled": true}), "deny"),
        (lasting, &three, value("Allow for this session"), "all"),
    ] {
        let folder = with_agy();
        folder.script(
            1,
            &[
                want_prompt("p"),
                tool("t1", "run_command", &input, &json!({})),
                may_i(&input, offered),
                json!({"want": {"id": "r1"}}),
                tool_ends("t1", &json!({})),
                done("p", "end_turn"),
            ],
        );
        let mut pi = folder.start();
        pi.prompt("go");
        let dialog = pi.dialog(answer);
        assert_eq!(dialog["title"], "Allow Bash? touch b");
        assert_eq!(&dialog["options"], options);
        assert_eq!(pi.all("tool_execution_start").len(), 1, "its card first");
        pi.settled();
        assert_eq!(
            folder.reply_to("r1")["result"],
            json!({"outcome": {"outcome": "selected", "optionId": chosen}})
        );
    }
}

/// agy's own words then are for the model.
#[test]
fn what_the_user_denied_says_so() {
    let input = json!({"CommandLine": "touch b"});
    let why = "permission check failed. Do not attempt to circumvent this denial";
    let refused = json!({"status": "failed", "content": output(why)});
    for (answer, shown) in [("Deny", "The user denied this."), ("Allow once", why)] {
        let folder = with_agy();
        folder.script(
            1,
            &[
                want_prompt("p"),
                tool("t1", "run_command", &input, &json!({})),
                may_i(&input, allow_or_deny()),
                json!({"want": {"id": "r1"}}),
                tool_ends("t1", &refused),
                done("p", "end_turn"),
            ],
        );
        let mut pi = folder.start();
        pi.prompt("go");
        pi.dialog(json!({"value": answer}));
        pi.settled();
        let end = &pi.all("tool_execution_end")[0];
        assert_eq!(end["result"]["content"][0]["text"], shown);
        assert_eq!(end["isError"], true);
    }
}

/// A turn that asks two questions as `e1`.
fn asks() -> Vec<Value> {
    let named = |names: &[&str]| -> Value {
        let ids = (1..).zip(names);
        ids.map(|(n, name)| json!({"const": n.to_string(), "title": name}))
            .collect()
    };
    let other = json!({"type": "string", "title": "Other", "description": "Optional"});
    let input = json!({"questions": [
        {"question": "Tea or coffee?", "options": ["Tea", "Coffee"], "is_multi_select": false},
        {"question": "With what?", "options": ["Milk", "Sugar"], "is_multi_select": true}]});
    let form = json!({"type": "object", "properties": {
        "q1": {"type": "string", "title": "Tea or coffee?", "oneOf": named(&["Tea", "Coffee"])},
        "q1_other": other,
        "q2": {"type": "array", "title": "With what?",
            "items": {"anyOf": named(&["Milk", "Sugar"])}},
        "q2_other": other}});
    vec![
        want_prompt("p"),
        tool("t1", "ask_question", &input, &json!({})),
        json!({"say": {"jsonrpc": "2.0", "id": "e1", "method": "elicitation/create",
            "params": {"sessionId": SESSION, "toolCallId": "t1", "mode": "form",
                "message": "The agent has 2 questions.", "requestedSchema": form}}}),
        json!({"want": {"id": "e1"}}),
        tool_ends("t1", &json!({})),
        done("p", "end_turn"),
    ]
}

#[test]
fn questions_are_pis_dialogs() {
    let folder = with_agy();
    folder.script(1, &asks());
    let mut pi = folder.start();
    pi.prompt("go");
    let first = pi.dialog(json!({"value": "Coffee"}));
    assert_eq!(first["title"], "Tea or coffee?");
    assert_eq!(
        first["options"],
        json!(["Tea", "Coffee", "Type something."])
    );
    let start = pi.all("tool_execution_start")[0];
    assert_eq!(start["toolName"], "ask_user_question");
    assert_eq!(
        start["args"]["questions"][1],
        json!({"question": "With what?", "multiSelect": true,
            "options": [{"label": "Milk"}, {"label": "Sugar"}]}),
        "the server finds the question by them"
    );
    pi.dialog(json!({"value": "[ ] Sugar"}));
    pi.dialog(json!({"value": "Type something."}));
    pi.dialog(json!({"value": "and ice"}));
    pi.settled();
    assert_eq!(
        folder.reply_to("e1")["result"],
        json!({"action": "accept",
            "content": {"q1": "2", "q2": ["2"], "q2_other": "and ice"}})
    );

    let folder = with_agy();
    folder.script(1, &asks());
    let mut pi = folder.start();
    pi.prompt("go");
    pi.dialog(json!({"cancelled": true}));
    pi.settled();
    assert_eq!(folder.reply_to("e1")["result"], json!({"action": "cancel"}));
}

#[test]
fn a_request_it_does_not_know_is_refused_to_agy() {
    let folder = with_agy();
    let ask = |id: &str, method: &str, params: Value| json!({"say": {"jsonrpc": "2.0", "id": id, "method": method, "params": params}});
    let url = json!({"mode": "url", "url": "https://x", "message": "Open it"});
    folder.script(
        1,
        &[
            want_prompt("p"),
            ask("r1", "fs/read_text_file", json!({"path": "/x"})),
            json!({"want": {"id": "r1"}}),
            ask("r2", "elicitation/create", url),
            json!({"want": {"id": "r2"}}),
            done("p", "end_turn"),
        ],
    );
    let mut pi = folder.start();
    pi.prompt("go");
    pi.settled();
    assert_eq!(folder.reply_to("r1")["error"]["code"], -32601);
    assert_eq!(folder.reply_to("r2")["error"]["code"], -32602);
}

// ── Stopping, the queue and compacting ────────────────────────────────────

#[test]
fn stopping_settles_before_it_answers() {
    stops_at_once(with_agy(), &[]);
    // Nor to the limits, still asked for.
    stops_at_once(with_limits(), &[want_prompt("u")]);
}

fn stops_at_once(folder: Folder, before: &[Value]) {
    let mut steps = before.to_vec();
    steps.extend([
        want_prompt("p"),
        said("One,"),
        json!({"want": {"method": "session/cancel"}}),
        done("p", "cancelled"),
        // What was still on its way belongs to no turn.
        said(" two"),
        // Once this is answered, that has been read.
        json!({"say": {"jsonrpc": "2.0", "id": "late", "method": "fs/read_text_file", "params": {"path": "/x"}}}),
        json!({"want": {"id": "late"}}),
    ]);
    steps.extend(answers("Still here"));
    folder.script(1, &steps);
    let mut pi = folder.start();
    pi.prompt("count");
    pi.until(json!({"type": "message_update"}));
    pi.get(json!({"type": "abort"}));
    let last = pi.seen.last().unwrap();
    assert_eq!(last, &json!({"type": "agent_settled", "aborted": true}));
    assert_eq!(pi.messages("assistant")[0]["stopReason"], "aborted");
    let deadline = Instant::now() + WAIT;
    while !folder.received().iter().any(|line| line["id"] == "late") {
        assert!(Instant::now() < deadline, "the late text wasn't read");
        std::thread::sleep(Duration::from_millis(5));
    }
    pi.prompt("there?");
    assert_eq!(pi.settled()["aborted"], false);
    assert_eq!(
        talk(&pi),
        [
            ("user", "count"),
            ("assistant", "One,"),
            ("user", "there?"),
            ("assistant", "Still here"),
        ]
    );
}

#[test]
fn a_stop_answers_what_agy_was_asking() {
    let folder = with_agy();
    let input = json!({"CommandLine": "touch b"});
    folder.script(
        1,
        &[
            want_prompt("p"),
            tool("t1", "run_command", &input, &json!({})),
            may_i(&input, allow_or_deny()),
            json!({"want": {"id": "r1"}}),
            tool_ends("t1", &json!({"status": "failed"})),
            done("p", "cancelled"),
        ],
    );
    let mut pi = folder.start();
    pi.prompt("go");
    pi.until(json!({"method": "select"}));
    pi.get(json!({"type": "abort"}));
    assert_eq!(pi.all("agent_settled")[0]["aborted"], true);
    assert_eq!(
        folder.reply_to("r1")["result"],
        json!({"outcome": {"outcome": "cancelled"}})
    );
    assert_eq!(folder.sent("session/cancel").len(), 1);
}

#[test]
fn a_steer_joins_the_turn() {
    let folder = with_agy();
    folder.script(
        1,
        &[
            want_prompt("p"),
            said("One"),
            want_prompt("s"),
            // agy ends the first prompt at once; the second has the turn now.
            done("p", "end_turn"),
            said(" two"),
            used(100),
            said("PLUM"),
            used(200),
            done("s", "end_turn"),
            want_prompt("f"),
            said("And that"),
            done("f", "end_turn"),
        ],
    );
    let mut pi = folder.start();
    pi.prompt("count");
    pi.until(json!({"type": "message_update"}));
    pi.get(json!({"type": "follow_up", "message": "then this"}));
    let queued = pi.get(json!({"type": "steer", "message": "say PLUM"}));
    assert_eq!(queued, json!({"disposition": "queued"}));
    pi.settled();
    assert_eq!(
        talk(&pi),
        [
            ("user", "count"),
            ("assistant", "One two"),
            ("user", "say PLUM"),
            ("assistant", "PLUM"),
            ("user", "then this"),
            ("assistant", "And that"),
        ]
    );
    assert_eq!(pi.all("agent_start").len(), 1, "one run");
    assert_eq!(folder.prompts(), ["count", "say PLUM", "then this"]);
    let stats = pi.get(json!({"type": "get_session_stats"}));
    assert_eq!(stats["tokens"]["input"], 30, "of the three prompts");
}

#[test]
fn a_steer_agy_does_not_take_waits_for_the_end_of_the_turn() {
    let input = json!({"CommandLine": "ls"});
    let start = tool("t1", "run_command", &input, &json!({}));
    let expected = [
        ("user", "count"),
        ("assistant", ""),
        ("assistant", "One"),
        ("user", "say PLUM"),
        ("assistant", "PLUM"),
    ];
    // It says no.
    let folder = with_agy();
    let mut steps = vec![
        want_prompt("p"),
        start.clone(),
        want_prompt("s"),
        refuse("s", -32603, "Can't add this prompt"),
        said("One"),
        done("p", "end_turn"),
    ];
    steps.extend(answers("PLUM"));
    folder.script(1, &steps);
    let mut pi = folder.start();
    pi.prompt("count");
    pi.until(json!({"type": "tool_execution_start"}));
    pi.get(json!({"type": "steer", "message": "say PLUM"}));
    pi.settled();
    assert_eq!(talk(&pi), expected);

    // While it asks for permission it takes none: it isn't sent.
    let folder = with_agy();
    let mut steps = vec![
        want_prompt("p"),
        start,
        may_i(&input, allow_or_deny()),
        json!({"want": {"id": "r1"}}),
        said("One"),
        done("p", "end_turn"),
    ];
    steps.extend(answers("PLUM"));
    folder.script(1, &steps);
    let mut pi = folder.start();
    pi.prompt("count");
    let dialog = pi.until(json!({"method": "select"}));
    pi.get(json!({"type": "steer", "message": "say PLUM"}));
    assert_eq!(folder.prompts(), ["count"]);
    pi.send(json!({"type": "extension_ui_response", "id": dialog["id"], "value": "Allow once"}));
    pi.settled();
    assert_eq!(talk(&pi), expected);
}

#[test]
fn the_queue_can_be_taken_back_but_what_agy_has() {
    let folder = with_agy();
    folder.script(
        1,
        &[
            want_prompt("p"),
            said("One"),
            want_prompt("s"),
            done("p", "end_turn"),
            json!({"want": {"method": "session/cancel"}}),
            done("s", "cancelled"),
        ],
    );
    let mut pi = folder.start();
    pi.prompt("count");
    pi.until(json!({"type": "message_update"}));
    pi.get(json!({"type": "steer", "message": "say PLUM"}));
    pi.get(json!({"type": "follow_up", "message": "later"}));
    let taken = pi.get(json!({"type": "clear_queue"}));
    assert_eq!(taken, json!({"steering": [], "followUp": ["later"]}));
    pi.get(json!({"type": "abort"}));
    assert_eq!(talk(&pi)[2], ("user", "say PLUM"), "agy had it already");
    assert_eq!(pi.all("agent_settled").len(), 1);
}

#[test]
fn it_compacts() {
    let folder = with_agy();
    let mut steps = answers("Hi");
    steps.extend([want_prompt("c"), used(300), done("c", "end_turn")]);
    folder.script(1, &steps);
    let mut pi = folder.start();
    // agy would take it for an ordinary message.
    let error = pi.refused(json!({"type": "compact"}));
    assert_eq!(error, "There is nothing to compact yet");
    pi.prompt("hi");
    pi.settled();
    let error = pi.refused(json!({"type": "compact", "customInstructions": "short"}));
    assert_eq!(error, "Antigravity takes no instructions to compact");
    let result = pi.get(json!({"type": "compact"}));
    assert_eq!(result["tokensBefore"], 200);
    assert_eq!(folder.prompts(), ["hi", "/compact"]);
    let end = pi.all("compaction_end").into_iter().next_back().unwrap();
    assert_eq!(end["result"], result);
    assert_eq!(pi.messages("assistant").len(), 1);
    let stats = pi.get(json!({"type": "get_session_stats"}));
    assert_eq!(stats["contextUsage"]["tokens"], Value::Null, "not told");
}

// ── Sessions ──────────────────────────────────────────────────────────────

#[test]
fn a_saved_session_goes_on_where_it_was() {
    let folder = with_agy();
    folder.script(1, &answers("I will"));
    folder.script(2, &answers("PLUM"));
    let mut pi = folder.start();
    let file = pi.file();
    pi.get(json!({"type": "set_model", "provider": "antigravity", "modelId": "claude-small"}));
    pi.get(json!({"type": "set_thinking_level", "level": "low"}));
    pi.desktop("set_permission_mode", json!({"mode": "yolo"}));
    pi.prompt("remember PLUM");
    pi.settled();
    let before = pi.get(json!({"type": "get_messages"}));
    assert_eq!(pi.finish().0, Some(0));
    assert!(folder.agent_ends(1));
    let chosen = folder.sent("session/set_config_option").len();

    let mut pi = folder.start_with(&["--session", file.to_str().unwrap()]);
    assert_eq!(pi.get(json!({"type": "get_messages"})), before);
    pi.prompt("which word?");
    pi.settled();
    let resumed = &folder.sent("session/resume")[0];
    assert_eq!(resumed["sessionId"], SESSION);
    assert_eq!(resumed["mcpServers"][0]["name"], "engram");
    assert_eq!(folder.sent("session/new").len(), 1);
    // As it was left; the effort is the one that model starts with.
    let set = folder.sent("session/set_config_option").split_off(chosen);
    let set: Vec<_> = set
        .iter()
        .map(|s| {
            (
                s["configId"].as_str().unwrap(),
                s["value"].as_str().unwrap(),
            )
        })
        .collect();
    assert_eq!(set, [("model", "claude-small"), ("mode", "accept-edits")]);
    let answer = pi.desktop("get_permission_mode", json!({}));
    assert_eq!(answer["data"]["mode"], "yolo");
    assert_eq!(folder.prompts(), ["remember PLUM", "which word?"]);
}

#[test]
fn a_conversation_agy_does_not_have_starts_again_with_what_was_said() {
    let folder = with_agy();
    folder.script(1, &answers("Hi"));
    let steps = refuses_to_open("session/resume", -32603, "Failed to read session");
    folder.script(2, &[&steps[..], &takes_new(), &answers("PLUM")].concat());
    let mut pi = folder.start();
    let file = pi.file();
    pi.prompt("remember PLUM");
    pi.settled();
    pi.finish();
    let mut pi = folder.start_with(&["--session", file.to_str().unwrap()]);
    pi.prompt("which word?");
    pi.settled();
    assert_eq!(folder.sent("session/new").len(), 2);
    let prompt = folder.prompts().pop().unwrap();
    assert!(prompt.starts_with("which word?\n\n"), "{prompt}");
    assert!(prompt.contains(r#"{"user":"remember PLUM"}"#), "{prompt}");
}

#[test]
fn it_starts_and_switches_sessions() {
    let folder = with_agy();
    folder.script(1, &answers("First"));
    folder.script(3, &answers("First again"));
    let mut pi = folder.start();
    let first = pi.file();
    pi.prompt("one");
    pi.settled();
    pi.get(json!({"type": "new_session"}));
    assert_ne!(pi.file(), first);
    pi.get(json!({"type": "switch_session", "sessionPath": first}));
    assert_eq!(pi.file(), first);
    pi.prompt("two");
    pi.settled();
    assert_eq!(folder.sent("session/resume")[0]["sessionId"], SESSION);
    assert!(folder.agent_ends(1) && folder.agent_ends(2));
}

// ── agy's own subagents ───────────────────────────────────────────────────

#[test]
fn subagents_show_apart() {
    let folder = with_agy();
    let input = json!({"TypeName": "research", "Role": "Reader", "Prompt": "Read it"});
    let command = json!({"CommandLine": "ls"});
    let none = json!({});
    folder.script(
        1,
        &[
            want_prompt("p"),
            tool("t1", "invoke_subagent", &input, &none),
            tool_ends("t1", &none),
            tool("c1:t2", "run_command", &command, &none),
            tool_ends("c1:t2", &json!({"content": output("a.txt")})),
            said("It read"),
            done("p", "end_turn"),
        ],
    );
    let mut pi = folder.start();
    pi.prompt("go");
    pi.settled();
    let starts = pi.all("tool_execution_start");
    assert_eq!(starts.len(), 1, "the subagent's tools aren't the agent's");
    assert_eq!(starts[0]["toolName"], "subagent_run");
    assert_eq!(
        starts[0]["args"],
        json!({"agent": "gentle-ai-explore", "prompt": "Read it", "label": "Reader"})
    );
    let end = pi.all("tool_execution_end")[0];
    assert_eq!(
        end["result"]["details"]["gentleAgents"],
        json!({"taskId": "t1", "agent": "gentle-ai-explore", "status": "running"})
    );
    let mut widgets = pi.seen.iter().filter(|r| r["widgetKey"] == "gentle-agents");
    let line = widgets.next_back().unwrap()["widgetLines"][0]
        .as_str()
        .unwrap();
    let activity = gentle_core::activity::parse(&[line.to_string()]).unwrap();
    let task = &activity.tasks[0];
    // agy ends the turn when they are done.
    assert_eq!(task.summary.status, "completed");
    let gentle_core::activity::ThreadItem::Tool { name, .. } = &task.thread.items[0] else {
        panic!("{:?}", task.thread.items);
    };
    assert_eq!(name, "bash");
    let answer = pi.desktop("cancel_subagent", json!({"id": "t1"}));
    assert_eq!(answer["error"]["code"], "agents_unavailable");
    assert_eq!(
        answer["error"]["message"],
        "Antigravity can't stop one subagent: stop the whole turn"
    );
}

// ── The plan's limits ─────────────────────────────────────────────────────

/// What 1.6.4 answers to `/usage`, with these lines under its quota.
fn quota(lines: &str) -> String {
    format!(
        "### Session\n- Context: 0 / 1048576 tokens (0%)\n- Total tokens: 0\n\n### Quota\n{lines}"
    )
}

const QUOTA: &str = "\
- **Gemini Models**
  - Weekly Limit Remaining: 92% (resets 2027-07-04 18:36 CET)
  - Five Hour Limit Remaining: 100% (resets 2026-12-30 17:36 CET)
- **Claude and GPT models**
  - Weekly Limit Remaining: 0% (resets 2027-01-04 20:50 CET)
  - Five Hour Limit Remaining: 99.5%";

/// Answers the `/usage` wanted as `name`, as agy does: at once, in one piece
/// and with no usage of its own.
fn tells(name: &str, text: &str) -> [Value; 2] {
    let end = json!({"say": {"jsonrpc": "2.0", "id": format!("${name}/id"),
        "result": {"stopReason": "end_turn"}}});
    [said(text), end]
}

/// agy 1.6.4, which lists `usage`.
fn with_limits() -> Folder {
    let mut folder = with_agy();
    std::fs::write(folder.dir.join("has-limits"), "").unwrap();
    // The zone the letters of [`QUOTA`] don't say.
    folder.vars.push(("TZ", "EST5EDT,M3.2.0,M11.1.0".into()));
    folder
}

/// The next limits told, without when.
fn limits(pi: &mut Translator) -> Value {
    loop {
        let part = json!({"method": "setWidget", "widgetKey": "gentle-desktop-rpc"});
        let mut told = desktop_payload(&pi.until(part));
        if told["event"] == "rate_limit" {
            assert_eq!(told["data"]["source"], "response");
            let snapshot = &mut told["data"]["snapshots"][0];
            let when = snapshot.as_object_mut().unwrap().remove("fetchedAt");
            assert!(when.unwrap().is_u64());
            return told["data"]["snapshots"].take();
        }
    }
}

fn five(used: f64, resets: Value) -> Value {
    json!({"label": "5h", "usedPercent": used, "windowSeconds": 18_000, "resetAt": resets})
}

fn week(used: f64, resets: Value) -> Value {
    json!({"label": "7d", "usedPercent": used, "windowSeconds": 604_800, "resetAt": resets})
}

fn snapshots(limits: Value) -> Value {
    json!([{"provider": "antigravity", "status": "ok", "limits": limits}])
}

#[test]
fn the_plan_limits_show_at_the_start_and_after_a_turn() {
    let folder = with_limits();
    let later = "- **Gemini Models**\n  - Weekly Limit Remaining: 90%";
    let steps = [
        &[want_prompt("u")][..],
        &tells("u", &quota(QUOTA)),
        &answers("Hi"),
        &[want_prompt("v")],
        &tells("v", &quota(later).replace('\n', "\r\n")),
    ];
    folder.script(1, &steps.concat());
    let mut pi = folder.start();
    let told = limits(&mut pi);
    // This computer's own time, summer's or winter's. Windows takes its zone
    // from the system, not from `TZ`: any there is will do.
    let at = |iso: &str, limit: usize, window: usize| {
        let ms = |iso: &str| gentle_core::usage::time::parse_iso_ms(iso).unwrap();
        if cfg!(unix) {
            return json!(ms(iso));
        }
        let told = &told[0]["limits"][limit]["windows"][window]["resetAt"];
        let away = told.as_i64().unwrap() - ms(&format!("{}Z", &iso[..16]));
        assert!(away.abs() <= 14 * 3_600_000, "{told} for {iso}");
        assert_eq!(away % (15 * 60_000), 0, "{told} for {iso}");
        told.clone()
    };
    let gemini = [
        five(0.0, at("2026-12-30T17:36-05:00", 0, 0)),
        week(8.0, at("2027-07-04T18:36-04:00", 0, 1)),
    ];
    let claude = [
        five(0.5, Value::Null),
        week(100.0, at("2027-01-04T20:50-05:00", 1, 1)),
    ];
    assert_eq!(
        told,
        snapshots(json!([
            {"name": "Gemini Models", "limitReached": false, "windows": gemini},
            {"name": "Claude and GPT models", "limitReached": true, "windows": claude},
        ]))
    );
    // Nobody sees that it was asked.
    assert_eq!(types(&pi.seen), ["thinking_level_changed"], "as any start");
    let state = pi.get(json!({"type": "get_state"}));
    assert_eq!(state["isStreaming"], false);
    assert_eq!(state["messageCount"], 0);

    // Asked now: later it would read past the limits told by then.
    let file = pi.file();
    pi.prompt("hi");
    pi.settled();
    let settled = pi.seen.len();
    let kept = folder.read(file.to_str().unwrap());
    assert_eq!(
        limits(&mut pi),
        snapshots(json!([{"name": "Gemini Models", "limitReached": false,
            "windows": [week(10.0, Value::Null)]}]))
    );
    assert_eq!(folder.prompts(), ["/usage", "hi", "/usage"]);
    assert!(types(&pi.seen[settled..]).is_empty());
    assert_eq!(talk(&pi), [("user", "hi"), ("assistant", "Hi")]);
    assert_eq!(folder.read(file.to_str().unwrap()), kept);
    assert!(
        !kept.contains("Quota") && !kept.contains("/usage"),
        "{kept}"
    );
}

#[test]
fn the_plan_limits_are_not_asked_of_an_agy_without_them_nor_for_a_role() {
    let role = |folder: &Folder| {
        let file = folder.dir.join("role.md");
        std::fs::write(&file, "You read.").unwrap();
        file.display().to_string()
    };
    for (folder, is_role) in [(with_agy(), false), (with_limits(), true)] {
        folder.script(1, &[answers("Hi"), answers("Again")].concat());
        let role = role(&folder);
        let more = ["--role-prompt", &role];
        let mut pi = folder.start_with(if is_role { &more } else { &[] });
        for text in ["one", "two"] {
            pi.prompt(text);
            pi.settled();
        }
        pi.finish();
        let sent = folder.prompts();
        assert_eq!(sent.len(), 2, "{sent:?}");
        assert!(!sent.contains(&"/usage".into()), "{sent:?}");
    }
}

/// What the user sends doesn't wait for the limits, and each answer goes where
/// it belongs, the one to a `/usage` of the user's too.
#[test]
fn a_prompt_sent_while_the_limits_are_asked_goes_at_once() {
    let model = |text: &str| {
        update(
            json!({"sessionUpdate": "agent_message_chunk", "messageId": "step-2",
            "content": {"type": "text", "text": text}}),
        )
    };
    let folder = with_limits();
    let [ours, end_ours] = tells("w", &quota(QUOTA));
    let [theirs, end_theirs] = tells("r", &quota("all of theirs"));
    let steps = [
        &[want_prompt("u"), want_prompt("p"), model("One ")][..],
        &tells("u", &quota(QUOTA)),
        &[model("two"), used(200), done("p", "end_turn")],
        // The user's own overtakes ours.
        &[want_prompt("v"), want_prompt("q")],
        &tells("q", &quota("theirs")),
        &tells("v", &quota(QUOTA)),
        // Both texts come before either ends.
        &[want_prompt("w"), want_prompt("r")],
        &[ours, theirs, end_theirs, end_ours],
        &[want_prompt("x")],
    ];
    folder.script(1, &steps.concat());
    let mut pi = folder.start();
    pi.prompt("count");
    assert_eq!(limits(&mut pi)[0]["limits"][1]["limitReached"], true);
    pi.settled();
    pi.prompt("/usage");
    pi.settled();
    assert_eq!(limits(&mut pi)[0]["limits"][1]["limitReached"], true);
    pi.prompt("/usage all");
    pi.settled();
    assert_eq!(limits(&mut pi)[0]["limits"][1]["limitReached"], true);
    let (theirs, all) = (quota("theirs"), quota("all of theirs"));
    assert_eq!(
        talk(&pi),
        [
            ("user", "count"),
            ("assistant", "One two"),
            ("user", "/usage"),
            ("assistant", &*theirs),
            ("user", "/usage all"),
            ("assistant", &*all),
        ]
    );
}

/// Both texts can come before ours ends, which then takes only one.
#[test]
fn a_usage_of_the_users_is_answered_when_the_limits_end_first() {
    let folder = with_limits();
    let [ours, end_ours] = tells("u", &quota(QUOTA));
    let [theirs, end_theirs] = tells("p", &quota(QUOTA));
    let steps = [
        want_prompt("u"),
        want_prompt("p"),
        theirs,
        ours,
        end_ours,
        end_theirs,
    ];
    folder.script(1, &steps);
    let mut pi = folder.start();
    pi.prompt("/usage");
    pi.settled();
    let answer = quota(QUOTA);
    assert_eq!(talk(&pi), [("user", "/usage"), ("assistant", &*answer)]);
}

#[test]
fn a_usage_of_the_users_that_was_stopped_shows_nothing_later() {
    let folder = with_limits();
    let [theirs, _] = tells("p", &quota(QUOTA));
    let steps = [
        &[want_prompt("u"), want_prompt("p")][..],
        &[json!({"want": {"method": "session/cancel"}}), theirs],
        &[done("p", "cancelled")],
        &tells("u", &quota(QUOTA)),
        // Asked again, as that turn ended.
        &[want_prompt("v")],
        &answers("Still here"),
    ];
    folder.script(1, &steps.concat());
    let mut pi = folder.start();
    pi.prompt("/usage");
    pi.get(json!({"type": "abort"}));
    assert_eq!(limits(&mut pi)[0]["limits"][1]["limitReached"], true);
    pi.prompt("there?");
    pi.settled();
    let said = pi.messages("assistant");
    let said: Vec<_> = said.iter().map(|one| one["content"].to_string()).collect();
    assert!(!said.concat().contains("Quota"), "{said:?}");
    assert!(said.last().unwrap().contains("Still here"), "{said:?}");
}

/// Another version could leave out which message a text is of.
#[test]
fn what_the_model_says_without_an_id_is_not_taken_for_the_limits() {
    let folder = with_limits();
    let steps = [
        &[want_prompt("u"), want_prompt("p"), said("One ")][..],
        &tells("u", &quota(QUOTA)),
        &[said("two"), used(200), done("p", "end_turn")],
    ];
    folder.script(1, &steps.concat());
    let mut pi = folder.start();
    pi.prompt("count");
    pi.settled();
    assert_eq!(talk(&pi), [("user", "count"), ("assistant", "One two")]);
}

#[test]
fn a_turn_that_ends_first_does_not_show_the_limits() {
    let folder = with_limits();
    let [text, end] = tells("u", &quota(QUOTA));
    let turn = [want_prompt("p"), said("Hi"), text, done("p", "end_turn")];
    folder.script(1, &[&[want_prompt("u")][..], &turn, &[end]].concat());
    let mut pi = folder.start();
    pi.prompt("hi");
    assert_eq!(limits(&mut pi)[0]["limits"][1]["limitReached"], true);
    assert_eq!(talk(&pi), [("user", "hi"), ("assistant", "Hi")]);
}

/// Only what is understood is told, and nothing when that is nothing.
#[test]
fn an_answer_about_the_limits_in_another_shape_is_left_out() {
    let odd = "\
- **Gemini Models**
  - Monthly Limit Remaining: 50%
  - Weekly Limit Remaining: 120%
  - Weekly Limit Remaining: 92% used
  - Weekly Limit Remaining: 92% (resets 2027-01-04 6:36 pm)
  - Five Hour Limit Remaining: 40% (resets 2027-01-04 6:36 PM CET)
- A group with no name we know
  - Weekly Limit Remaining: 1%
- **Claude and GPT models**
  - Weekly Limit Used: 30%
  - Five Hour Limit Remaining: about 30%";
    let folder = with_limits();
    let mut steps = Vec::new();
    for text in [
        "You have 92% left".to_string(),
        "- **Gemini Models**\n  - Weekly Limit Remaining: 92%".into(),
        quota(odd),
    ] {
        steps.push(want_prompt("u"));
        steps.extend(tells("u", &text));
        steps.extend(answers("Hi"));
    }
    folder.script(1, &steps);
    let mut pi = folder.start();
    for _ in 0..2 {
        pi.prompt("hi");
        pi.settled();
    }
    let told = snapshots(json!([{"name": "Gemini Models", "limitReached": false,
        "windows": [five(60.0, Value::Null), week(8.0, Value::Null)]}]));
    // The first there is: the two before told nothing.
    assert_eq!(limits(&mut pi), told);
    assert_eq!(pi.messages("assistant").len(), 2);
}

/// As seen with 1.6.7: a command in the background is a call that goes on while
/// the model does, and a server outlives the turn.
#[test]
fn commands_it_leaves_running_are_listed_as_jobs() {
    let folder = with_agy();
    let command = |id: &str, more: &Value| {
        let input = json!({"CommandLine": format!("run {id}"), "WaitMsBeforeAsync": 500});
        tool(id, "run_command", &with(input, more), &json!({}))
    };
    let ended = |id: &str, status: &str, code: Value| {
        let input = json!({"CommandLine": format!("run {id}")});
        let more = json!({"sessionUpdate": "tool_call_update", "status": status,
            "rawOutput": {"output": "x", "exit_code": code}});
        update(call(id, "run_command", &input, &more))
    };
    let none = json!({});
    folder.script(
        1,
        &[
            want_prompt("p"),
            used(10),
            // The model waits for these two, which run at once.
            command("quick", &none),
            command("slow", &none),
            ended("quick", "completed", json!(0)),
            ended("slow", "completed", json!(0)),
            used(20),
            command("build", &json!({"toolSummary": "Build it"})),
            command("server", &none),
            used(30),
            command("bad", &none),
            said("Waiting"),
            ended("build", "completed", json!(0)),
            ended("bad", "failed", json!(3)),
            used(40),
            done("p", "end_turn"),
            want_prompt("p2"),
            ended("server", "failed", json!(-1)),
            said("Stopped"),
            used(50),
            done("p2", "end_turn"),
        ],
    );
    let mut pi = folder.start();
    let offered = pi.desktop("capabilities", json!({}));
    let offers = |list: &str, name: &str| {
        let names = offered["data"][list].as_array().unwrap();
        names.contains(&json!(name))
    };
    assert!(offers("methods", "list_jobs") && offers("events", "jobs_update"));
    let listed = |pi: &mut Translator| -> Vec<Value> {
        let list = pi.desktop("list_jobs", json!({}));
        let jobs = list["data"]["jobs"].as_array().unwrap().iter();
        jobs.map(|job| json!([job["id"], job["label"], job["status"], job["exitCode"]]))
            .collect()
    };
    pi.prompt("go");
    pi.settled();
    let build = json!(["build", "Build it", "exited", 0]);
    let bad = json!(["bad", "run bad", "failed", 3]);
    let server = |status: &str| json!(["server", "run server", status, null]);
    assert_eq!(
        listed(&mut pi),
        [build.clone(), server("running"), bad.clone()]
    );
    let cards = pi.all("tool_execution_start").len();
    pi.prompt("stop it");
    pi.settled();
    assert_eq!(listed(&mut pi), [build, server("stopped"), bad]);
    // It has its card already.
    assert_eq!((cards, pi.all("tool_execution_start").len()), (5, 5));

    pi.get(json!({"type": "new_session"}));
    assert!(listed(&mut pi).is_empty());
}
