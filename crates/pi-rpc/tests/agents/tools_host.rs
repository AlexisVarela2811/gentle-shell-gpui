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

    fn with_peers(&self) {
        let lib = self.base.dir.join("current/node_modules/gentle-pi/lib");
        std::fs::create_dir_all(&lib).unwrap();
        std::fs::write(lib.join("native-orchestrator-peers.ts"), "").unwrap();
    }

    /// Gives `folder` this Gentle Shell, whose tools are ready on each start
    /// and then do `steps`.
    fn plays(&self, folder: &mut Folder, steps: &[Value]) {
        let launcher = self.base.dir.join("bin").join("gentle-shell");
        folder
            .vars
            .push(("GENTLE_SHELL_BIN", launcher.into_os_string()));
        self.script(0, &[&[ready()], steps].concat());
    }

    /// What its `start`th process does, or each one with 0.
    fn script(&self, start: usize, steps: &[Value]) {
        let file = self.node.join(format!("script-{start}.json"));
        std::fs::write(file, Value::from(steps).to_string()).unwrap();
    }

    fn starts(&self) -> usize {
        let starts = std::fs::read_to_string(self.node.join("starts")).unwrap_or_default();
        starts.lines().count()
    }

    /// The Agent UI mode the last one started with.
    fn mode(&self) -> Option<String> {
        let vars = std::fs::read_to_string(self.node.join("env")).unwrap();
        let mut vars = vars.lines();
        vars.find_map(|var| Some(var.strip_prefix("GENTLE_UI_MODE=")?.to_string()))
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

    /// Whether its `start`th process ends.
    fn ended(&self, start: usize) -> bool {
        let running = self.node.join(format!("running-{start}"));
        let running = std::fs::File::open(running).unwrap();
        soon(|| running.try_lock().is_ok())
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

/// The command wanted as `name` ended.
fn ran(name: &str) -> Value {
    json!({"say": {"op": "ran", "id": format!("${name}/id")}})
}

fn want_event(name: &str) -> Value {
    json!({"want": {"op": "command", "name": "gentle-ui:event"}, "as": name})
}

/// Sends the command `text`, whose answer comes later under `id`.
fn sends(pi: &mut Translator, id: &str, text: &str) {
    pi.send(json!({"type": "prompt", "id": id, "message": text}));
}

fn answer_of(pi: &mut Translator, id: &str) -> Value {
    pi.until(json!({"type": "response", "id": id}))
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
    assert!(
        !args
            .iter()
            .any(|arg| arg.ends_with("native-orchestrator-peers.ts"))
    );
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

#[test]
fn a_peer_follow_up_during_initialization_waits_for_the_users_prompt() {
    let shell = Shell::new();
    shell.with_peers();
    let mut folder = Folder::of("claude");
    let steps = [
        json!({"say": {"op": "prompt", "text": "Context", "deliverAs": "nextTurn",
            "customType": "gentle-design.comments"}}),
        json!({"say": {"op": "record", "record": {"type": "extension_ui_request",
            "id": "note", "method": "notify", "message": "note received"}}}),
        json!({"file": "peer"}),
        json!({"say": {"op": "prompt", "text": "Peer", "deliverAs": "followUp",
            "customType": "orchestrator.message"}}),
        json!({"say": {"op": "record", "record": {"type": "extension_ui_request",
            "id": "n", "method": "notify", "message": "peer received"}}}),
    ];
    shell.plays(&mut folder, &steps);
    let mut turns = vec![json!({"file": "initialize"})];
    turns.extend(claude::answers("First"));
    turns.extend(claude::answers("Second"));
    folder.script(1, &turns);
    let mut pi = folder.start();
    assert!(soon(|| folder.starts() == 1));
    let mut mcp = Mcp::from_config(&folder);
    names(&mut mcp);
    pi.until(json!({"method": "notify", "message": "note received"}));
    sends(&mut pi, "user", "Human");
    pi.get(json!({"type": "get_state"}));
    shell.go("peer");
    pi.until(json!({"method": "notify", "message": "peer received"}));
    std::fs::write(folder.dir.join("initialize"), "").unwrap();

    let answer = answer_of(&mut pi, "user");
    assert_eq!(answer["data"]["disposition"], "started", "{answer}");
    pi.settled();
    let sent = folder.received_users();
    let sent: Vec<_> = sent.iter().map(|message| &message["content"]).collect();
    assert_eq!(sent, ["Human\n\nContext", "Peer"]);
    assert_eq!(pi.messages("user").len(), 1);
    assert_eq!(pi.messages("user")[0]["content"], "Human");
}

#[test]
fn peer_sends_keep_their_name_and_details_for_command_center() {
    let name = "orchestrator_send_message";
    for kind in ["claude", "agy"] {
        let shell = Shell::new();
        shell.with_peers();
        let mut folder = session(kind, &[]);
        shell.plays(&mut folder, &[]);
        let details = json!({"sessionId": "other", "accepted": true});
        let mut listed = ready();
        listed["say"]["tools"] = json!([{"name": name, "inputSchema": {"type": "object"}}]);
        shell.script(0, &[listed, want_call(name, "a"), json!({"say": {
            "op": "result", "id": "$a/id", "result": {"content": [text("Accepted")], "details": details}
        }})]);
        let input = json!({"message": "Review"});
        let mut steps = vec![begins(kind)];
        steps.extend(calls(kind, "t1", name, &input));
        folder.script(1, &steps);
        let mut pi = folder.start_with(&["--wait-ms", LONG]);
        let mut mcp = Mcp::of(&folder, &mut pi);
        assert!(names(&mut mcp).iter().any(|tool| tool == name));
        pi.prompt("go");
        let start = pi.until(json!({"type": "tool_execution_start"}));
        assert_eq!(start["toolName"], name, "{kind}");
        assert_eq!(start["args"], input);
        let call = call_as(kind, &mut mcp, "t1", name, &input);
        assert_eq!(mcp.result(call).0, "Accepted");
        assert_eq!(
            card_ends(&mut pi, &folder, "t1")["result"]["details"],
            details
        );
    }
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

/// Says something the test can wait for.
fn mark(name: &str) -> Value {
    json!({"say": {"op": "record", "record": {"type": "extension_ui_request", "id": name,
        "method": "notify", "message": name}}})
}

/// What the user decided is never lost: the agent hears it in a turn of its
/// own, or with the next message when the user had decided before they stopped
/// the turn.
#[test]
fn what_ends_while_nobody_waits_reaches_the_agent() {
    for how in ["turn", "stop", "fall", "late", "after a stop"] {
        let shell = Shell::new();
        let mut folder = Folder::of("claude");
        let mut steps = vec![want_call("gentle_ui", "a")];
        steps.push(match how {
            // Decided before it read that nobody waits.
            "late" | "after a stop" => json!({"want": {"op": "cancel"}}),
            _ => json!({"file": "go"}),
        });
        steps.extend([ends("a", "Approved"), mark("over")]);
        if how == "fall" {
            steps.push(json!({"exit": 1, "stderr": "Out of memory"}));
        }
        shell.plays(&mut folder, &steps);
        let end = match how {
            "stop" | "after a stop" => vec![
                claude::want_control("interrupt", "x"),
                claude::say_ok("x", json!({"still_queued": []})),
                claude::stopped(),
            ],
            _ => vec![json!({"file": "end"}), claude::done(0.0)],
        };
        let next = vec![want_user("n"), claude::replay("n"), claude::done(0.0)];
        folder.script(1, &[vec![want_user("p")], end, next].concat());
        let mut pi = folder.start_with(&["--wait-ms", "0,0"]);
        let mut mcp = Mcp::of(&folder, &mut pi);
        // A slow host can return only the built-ins on the first list.
        assert!(
            soon_mut(|| names(&mut mcp).iter().any(|name| name == "gentle_ui")),
            "gentle_ui was not registered: {how}"
        );
        pi.prompt("go");
        let (said, _) = mcp.run("gentle_ui", json!({}));
        let (_, id) = said.split_once("with the id ").unwrap();
        let id = id.split(' ').next().unwrap();
        if !["late", "after a stop"].contains(&how) {
            shell.go("go");
            pi.until(json!({"message": "over"}));
        }
        if how == "fall" {
            pi.until(json!({"notifyType": "warning"}));
        }
        if how == "stop" {
            pi.get(json!({"type": "abort"}));
            pi.prompt("And now?");
        } else if how == "after a stop" {
            pi.get(json!({"type": "abort"}));
            pi.until(json!({"type": "message_end", "message": {"role": "custom"}}));
        } else {
            std::fs::write(folder.dir.join("end"), "").unwrap();
            pi.settled();
        }
        pi.settled();
        let told = format!("gentle_ui ended ({id}):\n\nApproved");
        let sent = folder.received_users();
        let expected = match how {
            "stop" => format!("And now?\n\n{told}"),
            _ => told.clone(),
        };
        assert_eq!(sent[1]["content"], expected, "{how}");
        // The session keeps the surface as the user left it.
        let cards = pi.messages("custom");
        assert_eq!(cards.len(), 1, "{how}");
        assert_eq!(cards[0]["customType"], "gentle-ui.event");
        assert_eq!(cards[0]["content"], told);
        assert_eq!(cards[0]["details"]["surface"], "Approved");
        // Once.
        let (said, failed) = mcp.run("wait_agent", json!({"id": id}));
        assert!(failed, "{said}");
    }
}

/// What it says of a call that was cancelled is no decision.
#[test]
fn a_cancelled_call_wakes_nobody() {
    let shell = Shell::new();
    let mut folder = Folder::of("claude");
    let mut end = ends("a", "Not decided");
    end["say"]["cancelled"] = json!(true);
    let steps = [
        want_call("gentle_ui", "a"),
        json!({"want": {"op": "cancel"}}),
        end,
        mark("over"),
    ];
    shell.plays(&mut folder, &steps);
    folder.script(1, &claude::answers("Hi"));
    let mut pi = folder.start_with(&["--wait-ms", "0,0"]);
    let mut mcp = Mcp::of(&folder, &mut pi);
    names(&mut mcp);
    let call = mcp.call("gentle_ui", json!({}));
    mcp.result(call);
    pi.prompt("go");
    pi.settled();
    pi.until(json!({"message": "over"}));
    pi.get(json!({"type": "get_state"}));
    assert_eq!(folder.received_users().len(), 1);
    assert_eq!(pi.messages("custom").len(), 0);
}

#[test]
fn everyone_who_waits_for_a_call_is_answered() {
    let shell = Shell::new();
    let mut folder = Folder::of("claude");
    let steps = [
        want_call("gentle_ui", "a"),
        json!({"file": "go"}),
        ends("a", "Approved"),
    ];
    shell.plays(&mut folder, &steps);
    let mut pi = folder.start_with(&["--wait-ms", "0,3000"]);
    let mut mcp = Mcp::of(&folder, &mut pi);
    names(&mut mcp);
    let (said, _) = mcp.run("gentle_ui", json!({}));
    let (_, id) = said.split_once("with the id ").unwrap();
    let id = id.split(' ').next().unwrap();
    let waits = [(); 2].map(|()| mcp.call("wait_agent", json!({"id": id})));
    shell.go("go");
    for wait in waits {
        let (said, failed) = mcp.result(wait);
        assert!(said.starts_with("Approved"), "{said}");
        assert!(!failed);
    }
}

/// Not without end: one that always falls is left after a few.
#[test]
fn one_that_fell_starts_again_with_the_next_message() {
    let shell = Shell::new();
    let mut folder = Folder::of("claude");
    shell.plays(&mut folder, &[]);
    let why = ["One", "Two", "Three", "Four"];
    for (start, why) in (1..).zip(why) {
        let falls = json!({"exit": 1, "stderr": why});
        let steps = match why {
            "Three" => vec![ready(), want_event("e"), ran("e"), falls],
            _ => vec![ready(), falls],
        };
        shell.script(start, &steps);
    }
    let turn = [want_user("p"), claude::replay("p"), claude::done(0.0)];
    folder.script(1, &vec![turn; 5].concat());
    let mut pi = folder.start();
    let mut mcp = Mcp::of(&folder, &mut pi);
    let fell = |pi: &mut Translator, why: &str| {
        let warned = json!(format!(
            "gentle_ui, Gentle Design and Gentle Shell's questions aren't available in this \
             session; the rest works. {why}"
        ));
        // It can fall before the turn ends, or after.
        if pi.seen.iter().all(|record| record["message"] != warned) {
            pi.until(json!({"message": warned}));
        }
    };
    mcp.ask("tools/list", json!({}));
    fell(&mut pi, "One");
    pi.prompt("go");
    pi.settled();
    fell(&mut pi, "Two");
    // Also with what the user does in a surface that stayed.
    let event = "/gentle-ui:event {\"id\":\"r\"}";
    assert_eq!(pi.prompt(event), json!({"disposition": "handled"}));
    fell(&mut pi, "Three");
    pi.prompt("go");
    pi.settled();
    fell(&mut pi, "Four");
    pi.prompt("go");
    pi.settled();
    let error = pi.refused(json!({"type": "prompt", "message": event}));
    assert!(error.contains("isn't available"), "{error}");
    assert_eq!(shell.starts(), why.len());
}

/// As Pi: the surface hears first what became of it, and nobody waits
/// meanwhile.
#[test]
fn a_command_is_answered_when_it_ended() {
    let shell = Shell::new();
    let mut folder = Folder::of("claude");
    let outcome = json!({"say": {"op": "record", "record": {"type": "extension_ui_request",
        "id": "o", "method": "setWidget", "widgetKey": "gentle-ui.outcome",
        "widgetLines": ["{\"id\":\"r\",\"version\":1,\"ok\":false}"]}}});
    let steps = [
        want_event("a"),
        json!({"want": {"op": "command", "name": "gentle:design"}, "as": "b"}),
        json!({"say": {"op": "ran", "id": "$b/id", "error": "No such design"}}),
        json!({"file": "go"}),
        outcome,
        ran("a"),
    ];
    shell.plays(&mut folder, &steps);
    folder.script(
        1,
        &[
            want_user("p"),
            claude::want_control("interrupt", "x"),
            claude::say_ok("x", json!({"still_queued": []})),
            claude::stopped(),
        ],
    );
    let mut pi = folder.start();
    names(&mut Mcp::of(&folder, &mut pi));
    sends(
        &mut pi,
        "a",
        "/gentle-ui:event {\"id\":\"r\",\"version\":1}",
    );
    let design = json!({"type": "prompt", "message": "/gentle:design x"});
    assert_eq!(pi.refused(design), "No such design");
    pi.prompt("go");
    pi.get(json!({"type": "abort"}));
    shell.go("go");
    let answer = answer_of(&mut pi, "a");
    assert_eq!(answer["data"], json!({"disposition": "handled"}));
    let told = json!({"widgetKey": "gentle-ui.outcome"});
    assert!(pi.seen.iter().any(|record| has(record, &told)));
}

const UNSURE: &str = "The tool's program ended before it answered: the agent may not know.";

/// It may have done it or not: the user hears that it isn't sure.
#[test]
fn a_command_of_one_that_fell_is_refused() {
    let shell = Shell::new();
    let mut folder = Folder::of("claude");
    let falls = json!({"exit": 1, "stderr": "Out of memory"});
    shell.plays(&mut folder, &[want_event("e"), falls]);
    let mut pi = folder.start();
    names(&mut Mcp::of(&folder, &mut pi));
    let event = json!({"type": "prompt", "message": "/gentle-ui:event {\"id\":\"r\"}"});
    assert_eq!(pi.refused(event), UNSURE);
    // Nobody does it a second time.
    pi.get(json!({"type": "get_state"}));
    assert_eq!(shell.starts(), 1);
}

/// What the user did while it started is for the next one, while there is one.
#[test]
fn what_the_user_did_outlives_one_that_fell() {
    let shell = Shell::new();
    let mut folder = Folder::of("claude");
    shell.plays(&mut folder, &[want_event("e"), ran("e")]);
    let falls = [json!({"exit": 1, "stderr": "One"})];
    shell.script(1, &falls);
    let event = "/gentle-ui:event {\"id\":\"r\"}";
    let mut pi = folder.start();
    assert_eq!(pi.prompt(event), json!({"disposition": "handled"}));
    assert_eq!(shell.starts(), 2);
    drop(pi);

    let shell = Shell::new();
    let mut folder = Folder::of("claude");
    shell.plays(&mut folder, &[]);
    shell.script(0, &falls);
    let mut pi = folder.start();
    let error = pi.refused(json!({"type": "prompt", "message": event}));
    let unheard = "The tool's program couldn't start: the agent doesn't know.";
    assert_eq!(error, unheard);
    assert_eq!(shell.starts(), 4);
}

/// The one of the conversation there was has nothing to say in the next.
#[test]
fn leaving_the_conversation_answers_its_commands() {
    let shell = Shell::new();
    let mut folder = Folder::of("claude");
    let steps = [
        want_event("e"),
        json!({"file": "go"}),
        ran("e"),
        json!({"say": {"op": "prompt", "text": "Approved"}}),
    ];
    shell.plays(&mut folder, &steps);
    folder.script(2, &claude::answers("Hi"));
    let mut pi = folder.start();
    names(&mut Mcp::of(&folder, &mut pi));
    sends(&mut pi, "e", "/gentle-ui:event {\"id\":\"r\"}");
    assert!(shell.gets(json!({"op": "command"})));
    pi.send(json!({"type": "new_session", "id": "new"}));
    let answer = answer_of(&mut pi, "e");
    assert_eq!(answer["error"], "The session was left.");
    answer_of(&mut pi, "new");
    shell.go("go");
    assert!(shell.ended(1));
    pi.prompt("go");
    pi.settled();
    let sent = folder.received_users();
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0]["content"], "go");
    assert!(pi.seen.iter().all(|record| record["id"] != "e"));
}

#[test]
fn the_end_of_the_session_answers_its_commands() {
    let shell = Shell::new();
    let mut folder = Folder::of("claude");
    shell.plays(&mut folder, &[want_event("e")]);
    let mut pi = folder.start();
    names(&mut Mcp::of(&folder, &mut pi));
    sends(&mut pi, "e", "/gentle-ui:event {\"id\":\"r\"}");
    assert!(shell.gets(json!({"op": "command"})));
    pi.close();
    let answer = answer_of(&mut pi, "e");
    assert_eq!(answer["error"], "The session ended.");
}

/// It is alive and never reads that its input ended.
#[test]
fn one_that_does_not_end_is_ended() {
    let shell = Shell::new();
    let mut folder = Folder::of("claude");
    shell.plays(&mut folder, &[json!({"file": "never"})]);
    let mut pi = folder.start();
    names(&mut Mcp::of(&folder, &mut pi));
    pi.get(json!({"type": "new_session"}));
    assert!(shell.ended(1), "it was left running");
}

#[test]
fn one_that_does_not_end_ends_with_the_session() {
    let shell = Shell::new();
    let mut folder = Folder::of("claude");
    shell.plays(&mut folder, &[json!({"file": "never"})]);
    let mut pi = folder.start();
    names(&mut Mcp::of(&folder, &mut pi));
    pi.finish();
    assert!(shell.ended(1), "it was left running");
}

/// Too late to cancel: the agent hears what the user decided.
#[test]
fn a_call_that_ended_is_not_cancelled() {
    let shell = Shell::new();
    let mut folder = Folder::of("claude");
    let steps = [
        want_call("gentle_ui", "a"),
        json!({"file": "go"}),
        ends("a", "Approved"),
        mark("over"),
    ];
    shell.plays(&mut folder, &steps);
    let mut pi = folder.start_with(&["--wait-ms", "0,0"]);
    let mut mcp = Mcp::of(&folder, &mut pi);
    names(&mut mcp);
    // While the agent works nothing is told by itself.
    pi.prompt("go");
    let (said, _) = mcp.run("gentle_ui", json!({}));
    let (_, id) = said.split_once("with the id ").unwrap();
    let id = id.split(' ').next().unwrap();
    shell.go("go");
    pi.until(json!({"message": "over"}));
    let (said, failed) = mcp.run("cancel_agent", json!({"id": id}));
    assert!(said.starts_with("Approved"), "{said}");
    assert!(!failed);
}

/// It says why it doesn't come once, however many times it is the same.
#[test]
fn the_same_failure_is_said_once() {
    let mut folder = Folder::of("claude");
    let event = json!({"type": "prompt", "message": "/gentle-ui:event {\"id\":\"r\"}"});
    let nowhere = folder.dir.join("nowhere").into_os_string();
    folder.vars.push(("GENTLE_SHELL_BIN", nowhere));
    let mut pi = folder.start();
    assert!(soon_mut(|| pi.ask(event.clone())["success"] == false));
    pi.get(json!({"type": "get_state"}));
    let warned = pi.seen.iter().filter(|r| r["notifyType"] == "warning");
    assert_eq!(warned.count(), 1);
}

/// One that never says it is ready is as one that fell: the agent waits for
/// it once.
#[test]
fn one_that_says_nothing_is_given_up_on() {
    let shell = Shell::new();
    let mut folder = Folder::of("claude");
    shell.plays(&mut folder, &[]);
    shell.script(0, &[]);
    let mut pi = folder.start_with(&["--wait-ms", "0,60000,2000"]);
    let mut mcp = Mcp::of(&folder, &mut pi);
    assert_eq!(names(&mut mcp), OURS);
    let warned = pi.until(json!({"notifyType": "warning"}));
    let warned = warned["message"].as_str().unwrap();
    assert!(warned.ends_with("It didn't start in 2 s."), "{warned}");
    let asked = std::time::Instant::now();
    assert_eq!(names(&mut mcp), OURS);
    assert!(asked.elapsed() < std::time::Duration::from_secs(5));
    assert!(shell.ended(1), "it was left running");
}

/// A busy computer starts it late: the agent goes on without its tools, and
/// has them once they come.
#[test]
fn one_that_starts_late_still_gives_its_tools() {
    let shell = Shell::new();
    let mut folder = Folder::of("claude");
    shell.plays(&mut folder, &[]);
    shell.script(0, &[json!({"file": "go"}), ready()]);
    let mut pi = folder.start();
    let mut mcp = Mcp::of(&folder, &mut pi);
    let asked = std::time::Instant::now();
    assert_eq!(names(&mut mcp), OURS);
    // agy gives up on the whole server at 5 s.
    assert!(asked.elapsed() < std::time::Duration::from_millis(4500));
    shell.go("go");
    let theirs = ["gentle_ui", "gentle_design", "ask_user_choice"];
    assert!(soon_mut(
        || names(&mut mcp).ends_with(&theirs.map(String::from))
    ));
    let changed = json!({"method": "notifications/tools/list_changed"});
    assert!(mcp.others.iter().any(|line| has(line, &changed)));
    assert_eq!(shell.starts(), 1);
    assert!(pi.seen.iter().all(|r| r["notifyType"] != "warning"));
}

/// The dialog of a call that nobody has any more was asked before it knew.
#[test]
fn a_dialog_of_a_cancelled_call_never_shows() {
    let shell = Shell::new();
    let mut folder = Folder::of("claude");
    let steps = [
        want_call("ask_user_choice", "a"),
        json!({"want": {"op": "cancel"}}),
        select_of("theirs", "a"),
        mark("over"),
    ];
    shell.plays(&mut folder, &steps);
    let mut pi = folder.start();
    let mut mcp = Mcp::of(&folder, &mut pi);
    names(&mut mcp);
    let call = mcp.call("ask_user_choice", json!({}));
    assert!(shell.gets(json!({"op": "call"})));
    // Another one asks meanwhile.
    mcp.call("ask_user_choice", json!({}));
    let gives_up = json!({"jsonrpc": "2.0", "method": "notifications/cancelled",
        "params": {"requestId": call}});
    mcp.send(&gives_up.to_string());
    pi.until(json!({"message": "over"}));
    assert!(pi.seen.iter().all(|record| record["method"] != "select"));
}

/// Each process has the user's choice, and telling it starts none.
#[test]
fn the_agent_ui_mode_holds() {
    let shell = Shell::new();
    let mut folder = Folder::of("claude");
    shell.plays(&mut folder, &[]);
    let mut pi = folder.start();
    let mode = |pi: &mut Translator, mode: &str| {
        let event = format!("/gentle-ui:event {{\"op\":\"mode\",\"mode\":\"{mode}\"}}");
        assert_eq!(pi.prompt(&event), json!({"disposition": "handled"}));
    };
    mode(&mut pi, "off");
    assert_eq!(shell.starts(), 0);
    names(&mut Mcp::of(&folder, &mut pi));
    assert_eq!(shell.mode().as_deref(), Some("off"));
    mode(&mut pi, "asked");
    let told = json!({"op": "command", "name": "gentle-ui:event",
        "args": "{\"op\":\"mode\",\"mode\":\"asked\"}"});
    assert!(shell.gets(told));
    pi.get(json!({"type": "new_session"}));
    names(&mut Mcp::of(&folder, &mut pi));
    assert_eq!(shell.starts(), 2);
    assert_eq!(shell.mode().as_deref(), Some("asked"));
}

fn soon_mut(mut it: impl FnMut() -> bool) -> bool {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while !it() {
        if std::time::Instant::now() > deadline {
            return false;
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    true
}

fn select(name: &str) -> Value {
    json!({"say": {"op": "record", "record": {"type": "extension_ui_request", "id": name,
        "method": "select", "title": "Which?", "options": ["One", "Two"]}}})
}

/// The dialog of the call wanted as `call`.
fn select_of(name: &str, call: &str) -> Value {
    let mut select = select(name);
    select["say"]["call"] = json!(format!("${call}/id"));
    select
}

fn closed(dialog: &Value) -> Value {
    json!({"type": "extension_ui_response", "id": dialog["id"], "cancelled": true})
}

/// A dialog that a command of the user's opened is nobody else's.
#[test]
fn a_cancelled_call_takes_only_its_own_dialog() {
    let shell = Shell::new();
    let mut folder = Folder::of("claude");
    let steps = [
        json!({"want": {"op": "command", "name": "gentle:design"}}),
        select("command"),
        want_call("ask_user_choice", "a"),
        select_of("theirs", "a"),
    ];
    shell.plays(&mut folder, &steps);
    let mut pi = folder.start();
    let mut mcp = Mcp::of(&folder, &mut pi);
    names(&mut mcp);
    sends(&mut pi, "x", "/gentle:design x");
    let by_command = pi.until(json!({"method": "select"}));
    let call = mcp.call("ask_user_choice", json!({}));
    let by_call = pi.until(json!({"method": "select"}));
    let gives_up = json!({"jsonrpc": "2.0", "method": "notifications/cancelled",
        "params": {"requestId": call}});
    mcp.send(&gives_up.to_string());
    pi.until(closed(&by_call));
    pi.send(json!({"type": "extension_ui_response", "id": by_command["id"], "value": "Two"}));
    let answer = json!({"op": "ui_response", "id": "command", "value": "Two"});
    assert!(shell.gets(answer));
    assert!(!pi.seen.contains(&closed(&by_command)));
}

/// Nobody is there for the answer.
#[test]
fn one_that_falls_takes_its_dialogs() {
    let shell = Shell::new();
    let mut folder = Folder::of("claude");
    let steps = [
        json!({"want": {"op": "command", "name": "gentle:design"}}),
        select("command"),
        json!({"file": "go"}),
        json!({"exit": 1, "stderr": "Out of memory"}),
    ];
    shell.plays(&mut folder, &steps);
    let mut pi = folder.start();
    names(&mut Mcp::of(&folder, &mut pi));
    sends(&mut pi, "x", "/gentle:design x");
    let dialog = pi.until(json!({"method": "select"}));
    shell.go("go");
    pi.until(closed(&dialog));
}

/// It is alive and doesn't read, and a pipe holds only so much.
#[test]
fn one_that_stops_reading_does_not_stop_the_session() {
    let shell = Shell::new();
    let mut folder = Folder::of("claude");
    let go = json!({"file": "go"});
    let event = json!({"want": {"op": "command", "name": "gentle-ui:event"}});
    shell.plays(&mut folder, &[go, event, mark("read")]);
    folder.script(
        1,
        &[
            want_user("p"),
            claude::want_control("interrupt", "x"),
            claude::say_ok("x", json!({"still_queued": []})),
            claude::stopped(),
        ],
    );
    let mut pi = folder.start();
    names(&mut Mcp::of(&folder, &mut pi));
    pi.prompt("go");
    let review = format!("/gentle-ui:event {{\"note\":\"{}\"}}", "x".repeat(1 << 20));
    sends(&mut pi, "review", &review);
    pi.get(json!({"type": "abort"}));
    // All of it is there once it reads.
    shell.go("go");
    pi.until(json!({"message": "read"}));
}

/// Without our server nobody takes it, and the model isn't who it is for.
#[test]
fn what_the_user_does_in_a_surface_is_never_a_message() {
    let folder = Folder::of("claude");
    std::fs::write(folder.dir.join("mcp"), "in the way").unwrap();
    let mut pi = folder.start();
    let warned = pi.until(json!({"notifyType": "warning"}));
    let warned = warned["message"].as_str().unwrap();
    assert!(warned.starts_with("Gentle's tools aren't"), "{warned}");
    let event = json!({"type": "prompt", "message": "/gentle-ui:event {\"id\":\"r\"}"});
    let error = pi.refused(event);
    assert_eq!(error, "/gentle-ui:event isn't available with Claude");
    assert_eq!(folder.received_users().len(), 0);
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
            &[want_call("ask_user_choice", "a"), select_of("theirs", "a")],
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
        json!({"want": {"op": "command", "name": "gentle-ui:event", "args": "{\"id\":\"r\"}"},
            "as": "a"}),
        // Now, as the user's.
        json!({"say": {"op": "prompt", "text": event}}),
        ran("a"),
        json!({"want": {"op": "idle", "value": true}}),
        // With what they say next.
        shown(true, "A comment"),
        json!({"say": {"op": "prompt", "text": "A comment", "deliverAs": "nextTurn",
            "customType": "gentle-design.comments"}}),
        json!({"say": {"op": "record", "record": {"type": "extension_ui_request",
            "id": "n", "method": "notify", "message": "kept"}}}),
        json!({"want": {"op": "idle", "value": false}}),
        json!({"want": {"op": "command", "name": "gentle:design", "args": "x"}, "as": "b"}),
        // While it works.
        shown(true, "Another"),
        json!({"say": {"op": "prompt", "text": "Another", "deliverAs": "steer",
            "customType": "gentle-design.comments"}}),
        ran("b"),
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

/// The user can write it before the agent asked which tools there are.
#[test]
fn gentle_design_can_be_the_first_message() {
    for kind in ["claude", "agy"] {
        let shell = Shell::new();
        let mut folder = session(kind, &[]);
        let steps = [
            json!({"want": {"op": "command", "name": "gentle:design", "args": "A login"},
                "as": "a"}),
            json!({"say": {"op": "prompt", "text": "Follow the skill"}}),
            ran("a"),
        ];
        shell.plays(&mut folder, &steps);
        let answers = match kind {
            "claude" => claude::answers("Done"),
            _ => agy::answers("Done"),
        };
        folder.script(1, &answers);
        let mut pi = folder.start();
        let taken = pi.prompt("/gentle:design A login");
        assert_eq!(taken, json!({"disposition": "handled"}), "{kind}");
        // Its turn may end before the command does.
        if pi.all("agent_settled").is_empty() {
            pi.settled();
        }
        let said = pi.messages("user");
        let said: Vec<_> = said.iter().map(|message| &message["content"]).collect();
        assert_eq!(said, ["Follow the skill"], "{kind}");
    }
}

#[test]
fn peers_use_the_launchers_home_instead_of_inherited_homes() {
    let mut mismatches = Vec::new();
    for kind in ["claude", "agy"] {
        for mode in ["--isolated", "--link"] {
            let shell = Shell::new();
            shell.with_peers();
            let mut folder = session(kind, &[]);
            let linked = folder.dir.join("linked");
            let inherited = folder.dir.join("inherited");
            folder.vars.extend([
                ("GENTLE_SHELL_ARGS", mode.into()),
                ("GENTLE_SHELL_USER_PI_HOME", linked.clone().into_os_string()),
                ("GENTLE_PI_AGENT_HOME", inherited.clone().into_os_string()),
                ("PI_CODING_AGENT_DIR", inherited.into_os_string()),
            ]);
            shell.plays(&mut folder, &[]);
            let mut pi = folder.start();
            names(&mut Mcp::of(&folder, &mut pi));
            let selected = if mode == "--link" {
                linked
            } else {
                folder.dir.join("gentle-shell")
            };
            let vars = std::fs::read_to_string(shell.node.join("env")).unwrap();
            for key in ["GENTLE_PI_AGENT_HOME", "PI_CODING_AGENT_DIR"] {
                let expected = format!("{key}={}", selected.display());
                if !vars.lines().any(|line| line == expected) {
                    mismatches.push((kind, mode, key));
                }
            }
        }
    }
    assert!(mismatches.is_empty(), "wrong peer home: {mismatches:?}");
}

#[test]
fn peers_wake_an_idle_parent_and_follow_up_without_a_human_message() {
    for kind in ["claude", "agy"] {
        let shell = Shell::new();
        shell.with_peers();
        let mut folder = session(kind, &[]);
        let peer = "gentle-agents.orchestrator-message";
        let note = |content: &str| {
            [
                json!({"say": {"op": "record", "record": {"type": "message_end", "message": {
                    "role": "custom", "customType": peer, "content": content, "details": {"from": "peer"}
                }}}}),
                json!({"say": {"op": "prompt", "text": content, "customType": peer, "deliverAs": "followUp"}}),
            ]
        };
        let mut steps = note("Peer one").to_vec();
        steps.push(json!({"want": {"op": "idle", "value": false}}));
        steps.extend(note("Peer two"));
        shell.plays(&mut folder, &steps);
        let answers = match kind {
            "claude" => claude::answers("Done"),
            _ => agy::answers("Done"),
        };
        let mut turns = answers.clone();
        turns.insert(1, json!({"file": "finish"}));
        turns.extend(answers);
        folder.script(1, &turns);
        let mut pi = folder.start();
        let state = pi.get(json!({"type": "get_state"}));
        assert!(soon(|| shell.starts() == 1), "{kind}");
        pi.until(json!({"type": "queue_update", "followUp": []}));
        let args = shell.args(1);
        assert!(
            args.iter()
                .any(|arg| arg.ends_with("native-orchestrator-peers.ts"))
        );
        let at = args.iter().position(|arg| arg == "--session-id").unwrap();
        assert_eq!(state["sessionId"], args[at + 1]);
        assert!(!args.contains(&"--session".into()));
        std::fs::write(folder.dir.join("finish"), "").unwrap();
        pi.settled();
        assert!(pi.messages("user").is_empty());
        assert_eq!(pi.messages("custom").len(), 2);
        let sent: Vec<_> = if kind == "claude" {
            folder
                .received_users()
                .iter()
                .map(|message| message["content"].clone())
                .collect()
        } else {
            folder
                .sent("session/prompt")
                .iter()
                .map(|params| params["prompt"][0]["text"].clone())
                .collect()
        };
        assert_eq!(sent, ["Peer one", "Peer two"], "{kind}");
        pi.get(json!({"type": "new_session"}));
        assert!(soon(|| shell.starts() == 2));
        assert!(shell.ended(1));
        assert_ne!(shell.args(2)[at + 1], args[at + 1]);
    }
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
    assert!(shell.ended(1) && shell.ended(2));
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
