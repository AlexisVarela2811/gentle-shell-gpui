//! gentle_ui, Gentle Design and the questions in a session of claude or agy.
//! A stand-in for Node plays their process by a script; the last test runs the
//! real one, with the user's own gentle-pi.

use std::path::{Path, PathBuf};

use serde_json::{Value, json};

use crate::agy;
use crate::children::{LONG, session, task};
use crate::claude::{self, want_user};
use crate::mcp::Mcp;
use crate::stand_in::*;

/// A Gentle Shell installed in its own folder, whose Node is the stand-in.
struct Shell {
    base: Folder,
    /// Where its Node is.
    node: PathBuf,
}

impl Shell {
    fn new() -> Self {
        let base = Folder::of("node");
        let mut node = base.dir.join("runtime").join("node-1");
        if !cfg!(windows) {
            node.push("bin");
        }
        std::fs::create_dir_all(&node).unwrap();
        let program = base.program();
        std::fs::rename(&program, node.join(program.file_name().unwrap())).unwrap();
        let extensions = base.dir.join("current/node_modules/gentle-pi/extensions");
        std::fs::create_dir_all(&extensions).unwrap();
        std::fs::write(extensions.join("gentle-design.ts"), "").unwrap();
        let bin = base.dir.join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        let launcher = "gentle-shell bundled launcher (generated; do not edit)\n\
            runtime/node-1/bin/node";
        std::fs::write(bin.join("gentle-shell"), launcher).unwrap();
        Self { base, node }
    }

    /// Gives `folder` this Gentle Shell, whose tools are ready on each start
    /// and then do `steps`.
    fn plays(&self, folder: &mut Folder, steps: &[Value]) {
        let launcher = self.base.dir.join("bin").join("gentle-shell");
        folder
            .vars
            .push(("GENTLE_SHELL_BIN", launcher.into_os_string()));
        let steps = [&[ready()], steps].concat();
        std::fs::write(
            self.node.join("script-0.json"),
            Value::from(steps).to_string(),
        )
        .unwrap();
    }

    fn received(&self) -> Vec<Value> {
        let lines = std::fs::read_to_string(self.node.join("received")).unwrap_or_default();
        let lines = lines.lines();
        lines.map(|l| serde_json::from_str(l).unwrap()).collect()
    }

    /// Whether it gets a line that has `part`.
    fn gets(&self, part: Value) -> bool {
        soon(|| self.received().iter().any(|line| has(line, &part)))
    }

    fn args(&self, start: usize) -> Vec<String> {
        let args = std::fs::read_to_string(self.node.join(format!("args-{start}")));
        args.unwrap().lines().map(String::from).collect()
    }

    fn go(&self, name: &str) {
        std::fs::write(self.node.join(name), "").unwrap();
    }
}

/// How many rules gentle_ui has: more than fit in what the model reads first.
const RULES: usize = 40;

fn ready() -> Value {
    let rules: Vec<_> = (0..RULES)
        .map(|n| format!("Rule {n} {}", "x".repeat(80)))
        .collect();
    let tool = |name: &str, rules: Value| {
        json!({"name": name, "description": format!("Does {name}."),
        "inputSchema": {"type": "object", "properties": {"q": {"type": "string"}}},
        "guidelines": rules})
    };
    json!({"say": {"op": "ready", "failed": [],
        "commands": [{"name": "gentle:design", "description": "Designs"}],
        "tools": [tool("gentle_ui", json!(rules)), tool("gentle_design", json!(["Only one."])),
            tool("ask_user_choice", json!([]))]}})
}

fn want_call(tool: &str, name: &str) -> Value {
    json!({"want": {"op": "call", "tool": tool}, "as": name})
}

fn ends(name: &str, said: &str) -> Value {
    json!({"say": {"op": "result", "id": format!("${name}/id"), "isError": false,
        "result": {"content": [text(said)], "details": {"surface": said}}}})
}

/// The names of the tools the agent of the session is offered.
fn names(mcp: &mut Mcp) -> Vec<String> {
    let tools = tools(mcp);
    let names = tools.iter().map(|tool| tool["name"].as_str().unwrap());
    names.map(String::from).collect()
}

fn tools(mcp: &mut Mcp) -> Vec<Value> {
    let id = mcp.ask("tools/list", json!({}));
    let tools = mcp.answer(id)["result"]["tools"].take();
    tools.as_array().unwrap().clone()
}

const OURS: [&str; 3] = ["run_agent", "wait_agent", "cancel_agent"];

#[test]
fn they_are_offered_with_the_rules_of_each() {
    let shell = Shell::new();
    let mut folder = Folder::of("claude");
    let steps = [
        want_call("gentle_ui", "a"),
        ends("a", "Shown"),
        want_call("gentle_ui", "b"),
        ends("b", "Shown again"),
    ];
    shell.plays(&mut folder, &steps);
    let mut pi = folder.start();
    let mut mcp = Mcp::of(&folder, &mut pi);
    let tools = tools(&mut mcp);
    let names: Vec<_> = tools.iter().map(|tool| &tool["name"]).collect();
    let theirs = ["gentle_ui", "gentle_design", "ask_user_choice"];
    assert_eq!(names, [&OURS[..], &theirs].concat());
    assert_eq!(tools[3]["inputSchema"]["properties"]["q"]["type"], "string");
    let about = tools[4]["description"].as_str().unwrap();
    assert_eq!(about, "Does gentle_design.\n- Only one.");
    // Claude cuts what is longer; the first result brings the rest.
    let about = tools[3]["description"].as_str().unwrap();
    assert!(about.chars().count() <= 2048);
    assert!(about.starts_with("Does gentle_ui.\n- Rule 0 "));
    let id = mcp.call("gentle_ui", json!({"q": "x"}));
    let result = mcp.answer(id)["result"].take();
    assert_eq!(result["content"][0], text("Shown"));
    let rest = result["content"][1]["text"].as_str().unwrap();
    for n in 0..RULES {
        let rule = format!("- Rule {n} ");
        assert!(about.contains(&rule) != rest.contains(&rule), "{rule}");
    }
    let id = mcp.call("gentle_ui", json!({"q": "x"}));
    let result = mcp.answer(id)["result"].take();
    assert_eq!(result["content"], json!([text("Shown again")]));
    // What it was started with.
    let args = shell.args(1);
    assert!(args[0].ends_with("main.mjs"));
    assert_eq!(args[1], "--gentle-pi");
    assert!(args[3].ends_with("gentle-ui.ts"));
    assert!(args[4].ends_with("gentle-design.ts"));
    // An empty session isn't one to bring back.
    assert!(!args.contains(&"--session".to_string()));
}

#[test]
fn without_them_the_session_works_and_says_why() {
    for (tell, why) in [("gone", "gentle-pi package"), ("old", "update it")] {
        let shell = Shell::new();
        let child = Folder::of("claude");
        child.script(0, &claude::answers("Three."));
        let mut folder = session("claude", &[&child]);
        shell.plays(&mut folder, &[]);
        if tell == "gone" {
            folder.vars.pop();
        } else {
            let extensions = "current/node_modules/gentle-pi/extensions/gentle-design.ts";
            std::fs::remove_file(shell.base.dir.join(extensions)).unwrap();
        }
        let mut pi = folder.start_with(&["--wait-ms", LONG]);
        let mut mcp = Mcp::of(&folder, &mut pi);
        let id = mcp.ask("tools/list", json!({}));
        let said = pi.until(json!({"method": "notify", "notifyType": "warning"}));
        let said = said["message"].as_str().unwrap();
        assert!(said.starts_with("gentle_ui, Gentle Design and"), "{said}");
        assert!(said.contains(why), "{said}");
        let tools = mcp.answer(id)["result"]["tools"].take();
        assert_eq!(tools.as_array().unwrap().len(), OURS.len());
        let (said, _) = mcp.run("run_agent", task("explorer", "Count"));
        assert!(said.ends_with("Three."), "{said}");
    }
}

#[test]
fn one_that_dies_ends_its_calls_and_takes_its_tools() {
    let shell = Shell::new();
    let mut folder = Folder::of("claude");
    let steps = [
        want_call("gentle_design", "a"),
        json!({"exit": 1, "stderr": "Out of memory"}),
    ];
    shell.plays(&mut folder, &steps);
    let mut pi = folder.start();
    let mut mcp = Mcp::of(&folder, &mut pi);
    names(&mut mcp);
    let (said, failed) = mcp.run("gentle_design", json!({}));
    assert_eq!(said, "The tool's program ended.");
    assert!(failed);
    let warned = pi.until(json!({"method": "notify"}));
    let warned = warned["message"].as_str().unwrap();
    assert!(warned.ends_with("Out of memory"), "{warned}");
    assert_eq!(names(&mut mcp), OURS);
    let changed = json!({"method": "notifications/tools/list_changed"});
    assert!(mcp.others.iter().any(|line| has(line, &changed)));
}

/// gentle_ui and the questions one at a time, as in Gentle Shell; the rest at
/// once.
#[test]
fn what_asks_the_user_goes_one_at_a_time() {
    let shell = Shell::new();
    let mut folder = Folder::of("claude");
    let steps = [
        want_call("ask_user_choice", "a"),
        want_call("gentle_design", "b"),
        ends("b", "Listed"),
        json!({"file": "go"}),
        ends("a", "Chosen"),
        want_call("gentle_ui", "c"),
        ends("c", "Shown"),
    ];
    shell.plays(&mut folder, &steps);
    let mut pi = folder.start();
    let mut mcp = Mcp::of(&folder, &mut pi);
    names(&mut mcp);
    let choice = mcp.call("ask_user_choice", json!({"q": "one"}));
    let ui = mcp.call("gentle_ui", json!({"q": "two"}));
    assert_eq!(mcp.run("gentle_design", json!({})).0, "Listed");
    let sent = || {
        let lines = shell.received().into_iter();
        let mut lines: Vec<_> = lines.filter(|line| line["op"] == "call").collect();
        let tools = lines.iter_mut().map(|line| line["tool"].take());
        tools.collect::<Vec<_>>()
    };
    assert_eq!(sent(), ["ask_user_choice", "gentle_design"]);
    shell.go("go");
    assert_eq!(mcp.result(choice).0, "Chosen");
    assert_eq!(mcp.result(ui).0, "Shown");
}

/// What the model does in a session of `kind`: calls the tool `name`, waits for
/// the file `id`, and has its result.
fn calls(kind: &str, id: &str, name: &str, input: &Value) -> Vec<Value> {
    let (go, none) = (json!({"file": id}), json!({}));
    if kind == "claude" {
        let name = format!("mcp__gentle__{name}");
        let mut steps = claude::message(id, &[claude::tool(id, &name, input.clone())]);
        // Its own account of the result isn't ours.
        steps.extend([go, claude::tool_result(id, json!("{\"cut"), Value::Null)]);
        return steps;
    }
    let name = format!("mcp_@gentle@_{name}");
    vec![
        agy::tool(id, &name, input, &none),
        go,
        agy::tool_ends(id, &none),
    ]
}

fn begins(kind: &str) -> Value {
    match kind {
        "claude" => want_user("p"),
        _ => agy::want_prompt("p"),
    }
}

/// The call `id` of the model's, as the session's agent makes it.
fn call_as(kind: &str, mcp: &mut Mcp, id: &str, name: &str, input: &Value) -> u64 {
    let mut params = json!({"name": name, "arguments": input});
    if kind == "claude" {
        params["_meta"] = json!({"claudecode/toolUseId": id});
    }
    mcp.ask("tools/call", params)
}

fn card_ends(pi: &mut Translator, folder: &Folder, id: &str) -> Value {
    std::fs::write(folder.dir.join(id), "").unwrap();
    pi.until(json!({"type": "tool_execution_end", "toolCallId": id}))
}

/// agy gives no text of a result, and nobody gives the details of the surface.
#[test]
fn the_card_has_our_own_result() {
    for kind in ["claude", "agy"] {
        let shell = Shell::new();
        let mut folder = session(kind, &[]);
        let steps = [
            want_call("gentle_design", "a"),
            json!({"say": {"op": "update", "id": "$a/id",
                "result": {"content": [text("Waiting")], "details": {"surface": "open"}}}}),
            json!({"file": "go"}),
            ends("a", "Approved"),
        ];
        shell.plays(&mut folder, &steps);
        let input = json!({"q": "x"});
        let mut steps = vec![begins(kind)];
        steps.extend(calls(kind, "t1", "gentle_design", &input));
        folder.script(1, &steps);
        let mut pi = folder.start_with(&["--wait-ms", LONG]);
        let mut mcp = Mcp::of(&folder, &mut pi);
        names(&mut mcp);
        pi.prompt("go");
        pi.until(json!({"type": "tool_execution_start"}));
        let call = call_as(kind, &mut mcp, "t1", "gentle_design", &input);
        let update = pi.until(json!({"type": "tool_execution_update"}));
        let partial = json!({"content": [text("Waiting")], "details": {"surface": "open"}});
        assert_eq!(update["partialResult"], partial);
        shell.go("go");
        assert_eq!(mcp.result(call).0, "Approved");
        let end = card_ends(&mut pi, &folder, "t1");
        let result = json!({"content": [text("Approved")], "details": {"surface": "Approved"}});
        assert_eq!(end["result"], result, "{kind}");
        // The session keeps it, from where the surface comes back.
        let kept = pi.until(json!({"type": "message_end", "message": {"role": "toolResult"}}));
        assert_eq!(kept["message"]["details"], result["details"]);
    }
}

/// A role's result in the card of `run_agent`, which agy gives no text of.
#[test]
fn the_card_of_run_agent_has_the_roles_answer() {
    let child = Folder::of("claude");
    child.script(0, &claude::answers("Three."));
    let folder = session("agy", &[&child]);
    let mut steps = vec![begins("agy")];
    steps.extend(calls("agy", "t1", "run_agent", &task("explorer", "Count")));
    folder.script(1, &steps);
    let mut pi = folder.start_with(&["--wait-ms", LONG]);
    let mut mcp = Mcp::of(&folder, &mut pi);
    pi.prompt("go");
    pi.until(json!({"type": "tool_execution_start"}));
    let (said, _) = mcp.run("run_agent", task("explorer", "Count"));
    let end = card_ends(&mut pi, &folder, "t1");
    assert_eq!(end["result"]["content"], json!([text(&said)]));
    let task = &end["result"]["details"]["gentleAgents"];
    assert_eq!(task["status"], "completed");
}

/// The user can take longer than the client waits.
#[test]
fn a_long_one_gives_an_id_and_its_result_comes_later() {
    for kind in ["claude", "agy"] {
        let shell = Shell::new();
        let mut folder = session(kind, &[]);
        let steps = [
            want_call("gentle_ui", "a"),
            json!({"file": "go"}),
            ends("a", "Approved"),
            json!({"say": {"op": "record", "record": {"type": "extension_ui_request",
                "id": "n", "method": "notify", "message": "over"}}}),
        ];
        shell.plays(&mut folder, &steps);
        let input = json!({"q": "x"});
        let mut steps = vec![begins(kind)];
        steps.extend(calls(kind, "t1", "gentle_ui", &input));
        steps.push(json!({"then": "more"}));
        folder.script(1, &steps);
        let mut pi = folder.start_with(&["--wait-ms", "0,0"]);
        let mut mcp = Mcp::of(&folder, &mut pi);
        names(&mut mcp);
        pi.prompt("go");
        pi.until(json!({"type": "tool_execution_start"}));
        let call = call_as(kind, &mut mcp, "t1", "gentle_ui", &input);
        let (said, failed) = mcp.result(call);
        assert!(!failed);
        let (what, next) = said.split_once("call wait_agent with the id ").unwrap();
        assert_eq!(
            what,
            "The user already sees it and hasn't answered yet. This is not its result. Don't end \
             your turn and don't ask the user to tell you: "
        );
        let id = next.strip_suffix(" now, which gives it.").unwrap();
        let end = card_ends(&mut pi, &folder, "t1");
        assert_eq!(end["result"]["content"], json!([text(&said)]));
        shell.go("go");
        pi.until(json!({"method": "notify", "message": "over"}));
        let wait = json!({"id": id});
        let more = Value::from(calls(kind, "t2", "wait_agent", &wait));
        std::fs::write(folder.dir.join("more"), more.to_string()).unwrap();
        // It shows as the same call, with its end.
        let start = pi.until(json!({"type": "tool_execution_start"}));
        assert_eq!(start["toolName"], "gentle_ui");
        assert_eq!(start["args"], input);
        let call = call_as(kind, &mut mcp, "t2", "wait_agent", &wait);
        assert_eq!(mcp.result(call), ("Approved".into(), false));
        let end = card_ends(&mut pi, &folder, "t2");
        assert_eq!(end["toolName"], "gentle_ui");
        assert_eq!(end["result"]["details"]["surface"], "Approved");
    }
}

fn select(name: &str) -> Value {
    json!({"say": {"op": "record", "record": {"type": "extension_ui_request", "id": name,
        "method": "select", "title": "Which?", "options": ["One", "Two"]}}})
}

#[test]
fn its_dialogs_are_the_sessions() {
    let shell = Shell::new();
    let mut folder = Folder::of("claude");
    let steps = [
        want_call("ask_user_choice", "a"),
        select("theirs"),
        json!({"want": {"op": "ui_response"}, "as": "r"}),
        ends("a", "Two"),
    ];
    shell.plays(&mut folder, &steps);
    let mut pi = folder.start();
    let mut mcp = Mcp::of(&folder, &mut pi);
    names(&mut mcp);
    let call = mcp.call("ask_user_choice", json!({}));
    let dialog = pi.dialog(json!({"value": "Two"}));
    assert_eq!(dialog["title"], "Which?");
    assert_eq!(dialog["options"], json!(["One", "Two"]));
    assert_eq!(mcp.result(call).0, "Two");
    let answer = json!({"op": "ui_response", "id": "theirs", "value": "Two"});
    assert!(shell.gets(answer));
}

/// The client gives up, the user stops the turn, or it ends: what asked is
/// told, its dialog goes, and the next one has its turn.
#[test]
fn an_end_of_the_call_or_the_turn_cancels_it() {
    for by in ["client", "stop", "turn"] {
        let shell = Shell::new();
        let mut folder = Folder::of("claude");
        shell.plays(
            &mut folder,
            &[want_call("ask_user_choice", "a"), select("theirs")],
        );
        let end = match by {
            "stop" => vec![
                claude::want_control("interrupt", "x"),
                claude::say_ok("x", json!({"still_queued": []})),
                claude::stopped(),
            ],
            _ => vec![json!({"file": "end"}), claude::done(0.0)],
        };
        folder.script(1, &[vec![want_user("p")], end].concat());
        let mut pi = folder.start();
        let mut mcp = Mcp::of(&folder, &mut pi);
        names(&mut mcp);
        pi.prompt("go");
        let call = mcp.call("ask_user_choice", json!({}));
        let dialog = pi.until(json!({"method": "select"}));
        match by {
            "client" => mcp.send(
                &json!({"jsonrpc": "2.0", "method": "notifications/cancelled",
                    "params": {"requestId": call}})
                .to_string(),
            ),
            "stop" => {
                pi.get(json!({"type": "abort"}));
            }
            _ => {
                std::fs::write(folder.dir.join("end"), "").unwrap();
                pi.settled();
            }
        }
        assert!(shell.gets(json!({"op": "cancel"})), "{by}");
        // Whoever shows it takes it away.
        let closed = json!({"type": "extension_ui_response", "id": dialog["id"],
            "cancelled": true});
        if !pi.seen.contains(&closed) {
            pi.until(closed);
        }
        match by {
            "client" => {}
            "stop" => assert_eq!(
                mcp.result(call),
                ("The user stopped the turn.".into(), true)
            ),
            _ => assert_eq!(mcp.result(call), ("The turn ended.".into(), true)),
        }
        // An answer that comes now is nobody's.
        pi.send(json!({"type": "extension_ui_response", "id": dialog["id"], "value": "One"}));
        pi.get(json!({"type": "get_state"}));
        let answered = json!({"op": "ui_response", "value": "One"});
        assert!(!shell.received().iter().any(|line| has(line, &answered)));
    }
}

#[test]
fn it_hears_when_a_turn_starts_and_ends() {
    let shell = Shell::new();
    let mut folder = Folder::of("claude");
    shell.plays(&mut folder, &[]);
    folder.script(1, &claude::answers("Hi"));
    let mut pi = folder.start();
    let mut mcp = Mcp::of(&folder, &mut pi);
    names(&mut mcp);
    pi.prompt("go");
    pi.settled();
    assert!(shell.gets(json!({"op": "idle", "value": true})));
    let told = shell.received();
    let told: Vec<_> = told.iter().map(|line| &line["value"]).collect();
    assert_eq!(told, [false, true]);
}

/// What the user does in a surface, and the comments of the canvas.
#[test]
fn what_the_user_does_reaches_the_agent() {
    let shell = Shell::new();
    let mut folder = Folder::of("claude");
    let event = "<gentle-ui.event>Approved</gentle-ui.event>";
    let shown = |display: bool, content: &str| {
        json!({"say": {"op": "record", "record": {"type": "message_end", "message": {
            "role": "custom", "customType": "gentle-design.comments", "content": content,
            "display": display, "timestamp": 1}}}})
    };
    let steps = [
        json!({"want": {"op": "command", "name": "gentle-ui:event", "args": "{\"id\":\"r\"}"}}),
        // Now, as the user's.
        json!({"say": {"op": "prompt", "text": event}}),
        json!({"want": {"op": "idle", "value": true}}),
        // With what they say next.
        shown(true, "A comment"),
        json!({"say": {"op": "prompt", "text": "A comment", "deliverAs": "nextTurn",
            "customType": "gentle-design.comments"}}),
        json!({"say": {"op": "record", "record": {"type": "extension_ui_request",
            "id": "n", "method": "notify", "message": "kept"}}}),
        json!({"want": {"op": "idle", "value": false}}),
        json!({"want": {"op": "command", "name": "gentle:design", "args": "x"}}),
        // While it works.
        shown(true, "Another"),
        json!({"say": {"op": "prompt", "text": "Another", "deliverAs": "steer",
            "customType": "gentle-design.comments"}}),
    ];
    shell.plays(&mut folder, &steps);
    let mut turns = claude::answers("Right");
    turns.extend([want_user("p"), want_user("s"), claude::replay("s")]);
    turns.push(claude::done(0.0));
    folder.script(1, &turns);
    let mut pi = folder.start();
    let mut mcp = Mcp::of(&folder, &mut pi);
    names(&mut mcp);
    let commands = pi.get(json!({"type": "get_commands"}));
    let design = json!({"name": "gentle:design", "description": "Designs", "source": "extension"});
    assert!(commands["commands"].as_array().unwrap().contains(&design));

    let taken = pi.prompt("/gentle-ui:event {\"id\":\"r\"}");
    assert_eq!(taken, json!({"disposition": "handled"}));
    pi.settled();
    let card = pi.until(json!({"type": "message_end", "message": {"role": "custom"}}));
    assert_eq!(card["message"]["content"], "A comment");
    pi.until(json!({"method": "notify", "message": "kept"}));
    pi.prompt("And?");
    pi.prompt("/gentle:design x");
    pi.settled();
    let sent = folder.received_users();
    let sent: Vec<_> = sent.iter().map(|message| &message["content"]).collect();
    assert_eq!(sent, [event, "And?\n\nA comment", "Another"]);
    let said = pi.messages("user");
    let said: Vec<_> = said.iter().map(|message| &message["content"]).collect();
    assert_eq!(said, [event, "And?"]);
    assert_eq!(pi.messages("custom").len(), 2);
}

/// Another conversation has surfaces of its own.
#[test]
fn it_starts_again_with_the_session() {
    let shell = Shell::new();
    let mut folder = Folder::of("claude");
    shell.plays(&mut folder, &[]);
    folder.script(1, &claude::answers("Hi"));
    let mut pi = folder.start();
    names(&mut Mcp::of(&folder, &mut pi));
    pi.prompt("go");
    pi.settled();
    let file = pi.file();
    pi.get(json!({"type": "new_session"}));
    let mut mcp = Mcp::of(&folder, &mut pi);
    names(&mut mcp);
    assert!(!shell.args(2).contains(&"--session".into()));
    pi.get(json!({"type": "switch_session", "sessionPath": file}));
    let mut mcp = Mcp::of(&folder, &mut pi);
    names(&mut mcp);
    let args = shell.args(3);
    let at = args.iter().position(|arg| arg == "--session").unwrap();
    assert_eq!(Path::new(&args[at + 1]), file);
    // Those of before ended.
    for start in [1, 2] {
        let running = shell.node.join(format!("running-{start}"));
        let running = std::fs::File::open(running).unwrap();
        assert!(soon(|| running.try_lock().is_ok()));
    }
}

/// The real extensions: `GENTLE_PI_DIR=DIR cargo test -- --ignored`.
#[test]
#[ignore = "needs Node and an installed gentle-pi, in GENTLE_PI_DIR"]
fn the_real_ones_work() {
    let package = PathBuf::from(std::env::var_os("GENTLE_PI_DIR").unwrap());
    let mut folder = Folder::of("claude");
    let launcher = package.join("bin").join("gentle-shell.mjs");
    folder.vars.push(("GENTLE_SHELL_BIN", launcher.into()));
    let mut pi = folder.start();
    let mut mcp = Mcp::of(&folder, &mut pi);
    let tools = tools(&mut mcp);
    let mut size = 0;
    for tool in &tools {
        let long = tool["description"].as_str().unwrap().chars().count();
        let schema = tool["inputSchema"].to_string().len();
        println!("{}: {long} + {schema}", tool["name"]);
        assert!(long <= 2048 || tool["name"] == "run_agent");
        size += long + schema;
    }
    println!("all: {size} characters");
    let names: Vec<_> = tools.iter().map(|tool| &tool["name"]).collect();
    for name in [
        "gentle_ui",
        "gentle_design",
        "gentle_design_comments",
        "ask_user_choice",
        "ask_user_question",
    ] {
        assert!(names.contains(&&json!(name)), "{names:?}");
    }
    let asked = json!({"question": "Which database?", "options": [
        {"label": "Postgres", "description": "Relational", "value": "pg"},
        {"label": "Redis", "description": "In memory", "value": "redis"}]});
    let call = mcp.call("ask_user_choice", asked);
    let dialog = pi.until(json!({"method": "select"}));
    let chosen = &dialog["options"][0];
    pi.send(json!({"type": "extension_ui_response", "id": dialog["id"], "value": chosen}));
    let (said, failed) = mcp.result(call);
    assert!(said.contains("pg") || said.contains("Postgres"), "{said}");
    assert!(!failed);
}
