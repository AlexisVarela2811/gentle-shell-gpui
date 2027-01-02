//! A session of the user's own in `super-yolo`: nothing asks, and what Gentle
//! Shell blocks there too, private paths and catastrophic commands, stays
//! blocked.

use serde_json::{Value, json};

use crate::agy::{self, allow_or_deny, want_prompt, with_agy};
use crate::children::{LONG, role, session};
use crate::claude::{can_use, done, say_ok, want_control, want_user, with_claude};
use crate::harness::harness;
use crate::mcp::Mcp;
use crate::stand_in::*;

fn want_answer() -> Value {
    json!({"want": {"type": "control_response"}})
}

/// Claude asks as `id` to use `tool`, and waits for the answer.
fn claude_asks(steps: &mut Vec<Value>, id: &str, tool: &str, input: Value) {
    steps.push(can_use(id, "t", tool, input, Value::Null));
    steps.push(want_answer());
}

fn mode(pi: &mut Translator, mode: &str) {
    let answer = pi.desktop("set_permission_mode", json!({"mode": mode}));
    assert_eq!(answer["ok"], true, "{answer}");
    assert_eq!(answer["data"]["mode"], mode);
}

fn dialogs(pi: &Translator) -> usize {
    let all = pi.all("extension_ui_request").into_iter();
    all.filter(|record| record["method"] == "select").count()
}

fn behavior(folder: &Folder, id: &str) -> Value {
    folder.answered(id)["behavior"].take()
}

fn said_why(folder: &Folder, id: &str, why: &str) {
    let answer = folder.answered(id);
    assert_eq!(answer["behavior"], "deny", "{id}: {answer}");
    let message = answer["message"].as_str().unwrap();
    assert!(message.contains(why), "{id}: {message}");
}

#[test]
fn claude_in_super_yolo_is_answered_but_for_what_stays_blocked() {
    let folder = with_claude();
    let mut steps = vec![
        want_control("set_permission_mode", "m"),
        say_ok("m", json!({"mode": "bypassPermissions"})),
        want_user("p"),
    ];
    let allowed = [
        ("a1", "Bash", json!({"command": "rm -rf $S/bin $S/*.log"})),
        ("a2", "Write", json!({"file_path": "/p/env.rs"})),
        ("a3", "Bash", json!({"command": "git push origin main"})),
        (
            "a4",
            "Bash",
            json!({"command": "git commit -m 'never reset --hard'"}),
        ),
        ("a5", "mcp__other__run", json!({"q": "1"})),
    ];
    let paths = [
        ("p1", "Read", json!({"file_path": "/p/.env"})),
        ("p2", "Write", json!({"file_path": "/p/key.pem"})),
        ("p3", "Bash", json!({"command": "cat ~/.ssh/id_rsa"})),
        ("p4", "Bash", json!({"command": "echo x > secrets/token"})),
        (
            "p5",
            "Grep",
            json!({"pattern": "a", "path": "/h/.aws/credentials"}),
        ),
        ("p6", "Bash", json!({"command": "bash -c 'cat .env'"})),
    ];
    let commands = [
        ("c1", "rm -rf /"),
        ("c2", "cd /tmp && rm -fr ~/work"),
        ("c3", "git -C /r reset --hard HEAD~1"),
        ("c4", "git clean -fdx"),
        ("c5", "git push --force-with-lease origin main"),
        ("c6", "echo $(rm -rf $HOME)"),
        ("c7", "sh -c 'git push -f'"),
    ];
    for (id, tool, input) in allowed.iter().chain(&paths) {
        claude_asks(&mut steps, id, tool, input.clone());
    }
    for (id, command) in commands {
        claude_asks(&mut steps, id, "Bash", json!({"command": command}));
    }
    // Neither plainly one thing nor the other: asked as before.
    let script = json!({"command": "python3 -c \"import os; os.system('git clean -f')\""});
    claude_asks(&mut steps, "q1", "Bash", script);
    let remote = json!({"command": "ssh host 'rm -r ~'"});
    claude_asks(&mut steps, "q2", "Bash", remote);
    let questions = json!({"questions": [{"question": "Which?", "header": "W",
        "multiSelect": false, "options": [{"label": "A"}, {"label": "B"}]}]});
    claude_asks(&mut steps, "q3", "AskUserQuestion", questions);
    steps.push(done(0.0));
    folder.script(1, &steps);
    let mut pi = folder.start();
    mode(&mut pi, "super-yolo");
    pi.prompt("go");
    pi.dialog(json!({"value": "Deny"}));
    pi.dialog(json!({"value": "Deny"}));
    let question = pi.dialog(json!({"value": "A"}));
    assert_eq!(question["title"], "W: Which?");
    pi.settled();
    assert_eq!(dialogs(&pi), 3);
    for (id, ..) in allowed {
        assert_eq!(behavior(&folder, id), "allow", "{id}");
    }
    for (id, ..) in paths {
        said_why(&folder, id, "sensitive path");
    }
    for (id, _) in commands {
        said_why(&folder, id, "catastrophic");
    }
    assert_eq!(behavior(&folder, "q1"), "deny");
    assert_eq!(behavior(&folder, "q2"), "deny");
    assert_eq!(behavior(&folder, "q3"), "allow");
}

#[test]
fn claude_asks_again_once_super_yolo_is_left_or_refused() {
    let folder = with_claude();
    let ls = json!({"command": "ls"});
    let mut steps = vec![
        want_control("set_permission_mode", "m"),
        say_ok("m", json!({"mode": "bypassPermissions"})),
        // Asked before claude said it left: the user's choice counts at once.
        want_control("set_permission_mode", "n"),
    ];
    claude_asks(&mut steps, "r1", "Bash", ls.clone());
    steps.push(say_ok("n", json!({"mode": "default"})));
    steps.push(want_control("set_permission_mode", "o"));
    steps.push(
        json!({"say": {"type": "control_response", "response": {"subtype": "error",
        "request_id": "$o/request_id", "error": "Not allowed here"}}}),
    );
    claude_asks(&mut steps, "r2", "Bash", ls);
    folder.script(1, &steps);
    let mut pi = folder.start();
    mode(&mut pi, "super-yolo");
    let request = json!({"schema": "gentle-shell.desktop-rpc/v1", "requestId": "leave",
        "method": "set_permission_mode", "params": {"mode": "normal"}});
    pi.send(json!({"type": "prompt", "id": "l",
        "message": format!("/gentle:desktop {request}")}));
    pi.dialog(json!({"value": "Deny"}));
    let refused = pi.desktop("set_permission_mode", json!({"mode": "super-yolo"}));
    assert_eq!(refused["ok"], false, "{refused}");
    pi.dialog(json!({"value": "Deny"}));
    // The stand-in has both answers only once they are sent.
    assert!(soon(|| folder
        .received()
        .iter()
        .any(|line| line["response"]["request_id"] == "r2")));
    assert_eq!(behavior(&folder, "r1"), "deny");
    assert_eq!(behavior(&folder, "r2"), "deny");
}

/// Agy asks as `id` for `call`, and waits for the answer.
fn agy_asks(steps: &mut Vec<Value>, id: &str, call: Value) {
    let mut call = call;
    call["toolCallId"] = json!(id);
    steps.push(
        json!({"say": {"jsonrpc": "2.0", "id": id, "method": "session/request_permission",
        "params": {"sessionId": agy::SESSION, "toolCall": call, "options": allow_or_deny()}}}),
    );
    steps.push(json!({"want": {"id": id}}));
}

fn command(line: &str) -> Value {
    json!({"name": "run_command", "kind": "execute", "rawInput": {"CommandLine": line}})
}

fn edit(tool: &str, path: &str) -> Value {
    json!({"name": tool, "kind": "edit",
        "rawInput": {"Path": path, "Content": "x", "Target": "x", "Replacement": "y"}})
}

fn chosen(folder: &Folder, id: &str) -> Value {
    folder.reply_to(id)["result"]["outcome"]["optionId"].take()
}

#[test]
fn antigravity_in_super_yolo_is_answered_but_for_what_stays_blocked() {
    let folder = with_agy();
    let mut steps = vec![want_prompt("p")];
    agy_asks(&mut steps, "a1", command("rm -rf $S/bin $S/*.log"));
    let server = json!({"name": "call_mcp_tool", "kind": "other",
        "rawInput": {"ServerName": "x", "ToolName": "run", "Arguments": {}}});
    agy_asks(&mut steps, "a2", server);
    agy_asks(&mut steps, "a3", edit("edit_file", "/w/a.rs"));
    agy_asks(&mut steps, "a4", edit("write_file", "/w/b.rs"));
    agy_asks(&mut steps, "b1", command("git reset --hard"));
    let write = json!({"name": "write_file", "kind": "edit",
        "rawInput": {"Path": "/p/.env", "Content": "x"}});
    agy_asks(&mut steps, "b2", write);
    let form = json!({"q1": {"type": "string", "title": "Tea or coffee?",
        "oneOf": [{"const": "Tea", "title": "Tea"}]}});
    steps.push(
        json!({"say": {"jsonrpc": "2.0", "id": "e1", "method": "elicitation/create",
        "params": {"sessionId": agy::SESSION, "mode": "form", "message": "One question.",
            "requestedSchema": {"properties": form}}}}),
    );
    steps.push(json!({"want": {"id": "e1"}}));
    steps.push(agy::done("p", "end_turn"));
    folder.script(1, &steps);
    let mut pi = folder.start();
    mode(&mut pi, "super-yolo");
    // It has no such mode: it stays where it asks, for us to answer.
    let sent = folder.sent("session/set_config_option");
    assert!(sent.iter().all(|it| it["value"] == "default"), "{sent:?}");
    // What it says of its options after doesn't lower it.
    pi.get(json!({"type": "set_model", "provider": "antigravity", "modelId": "claude-small"}));
    let now = pi.desktop("get_permission_mode", json!({}));
    assert_eq!(now["data"]["mode"], "super-yolo");
    pi.prompt("go");
    // A warning for each one blocked comes first.
    let question = pi.until(json!({"method": "select"}));
    pi.send(json!({"type": "extension_ui_response", "id": question["id"], "value": "Tea"}));
    assert_eq!(question["title"], "Tea or coffee?");
    pi.settled();
    assert_eq!(dialogs(&pi), 1);
    for (id, option) in [
        ("a1", "allow"),
        ("a2", "allow"),
        ("b1", "deny"),
        ("b2", "deny"),
    ] {
        assert_eq!(chosen(&folder, id), option, "{id}");
    }
    let warned = pi.all("extension_ui_request").into_iter();
    let warned: Vec<_> = warned
        .filter(|record| record["notifyType"] == "warning")
        .filter_map(|record| record["message"].as_str())
        .collect();
    assert!(
        warned.iter().any(|it| it.contains("catastrophic")),
        "{warned:?}"
    );
    assert!(
        warned.iter().any(|it| it.contains("sensitive path")),
        "{warned:?}"
    );
}

#[test]
fn antigravity_starts_in_super_yolo_and_asks_once_it_is_left() {
    let folder = with_agy();
    let config = folder.dir.join("gentle-ai");
    std::fs::create_dir_all(&config).unwrap();
    let kept = json!({"schema": "gentle-pi.permission-mode/v1", "mode": "super-yolo"});
    std::fs::write(config.join("permission-mode.json"), kept.to_string()).unwrap();
    let mut steps = vec![want_prompt("p")];
    agy_asks(&mut steps, "a1", command("ls"));
    steps.push(agy::done("p", "end_turn"));
    steps.push(want_prompt("q"));
    agy_asks(&mut steps, "r1", command("ls"));
    steps.push(agy::done("q", "end_turn"));
    folder.script(1, &steps);
    let mut pi = folder.start();
    let now = pi.desktop("get_permission_mode", json!({}));
    assert_eq!(now["data"]["mode"], "super-yolo", "{now}");
    pi.prompt("go");
    pi.settled();
    assert_eq!(dialogs(&pi), 0);
    assert_eq!(chosen(&folder, "a1"), "allow");
    mode(&mut pi, "normal");
    pi.prompt("again");
    pi.dialog(json!({"value": "Deny"}));
    pi.settled();
    assert_eq!(chosen(&folder, "r1"), "deny");
}

/// Its settings could have a server of that name.
#[test]
fn antigravity_in_super_yolo_still_asks_for_a_server_a_project_can_have() {
    let mut folder = with_agy();
    let home = folder.dir.join("home");
    for (dir, file) in [(".git", "HEAD"), (".agents", "mcp_config.json")] {
        std::fs::create_dir_all(home.join(dir)).unwrap();
        std::fs::write(home.join(dir).join(file), "{}").unwrap();
    }
    folder.work = home.join("work");
    std::fs::create_dir_all(&folder.work).unwrap();
    folder.home = Some(home);
    let mut steps = vec![want_prompt("p")];
    let server = json!({"name": "call_mcp_tool", "kind": "other",
        "rawInput": {"ServerName": "x", "ToolName": "run", "Arguments": {}}});
    agy_asks(&mut steps, "r1", server);
    steps.push(agy::done("p", "end_turn"));
    folder.script(1, &steps);
    let mut pi = folder.start();
    mode(&mut pi, "super-yolo");
    pi.prompt("go");
    pi.dialog(json!({"value": "Deny"}));
    pi.settled();
    assert_eq!(chosen(&folder, "r1"), "deny");
}

/// With both ways to change files, which in `yolo` would not ask at all.
#[test]
fn an_antigravity_role_in_super_yolo_edits_without_asking_the_user() {
    let child = with_agy();
    let mut steps = vec![want_prompt("p")];
    agy_asks(&mut steps, "a1", edit("edit_file", "/w/a.rs"));
    agy_asks(&mut steps, "a2", edit("write_file", "/w/b.rs"));
    agy_asks(&mut steps, "b1", edit("write_file", "/w/.env"));
    steps.extend([agy::said("Done"), agy::done("p", "end_turn")]);
    child.script(0, &steps);
    let folder = session("claude", &[&child]);
    role(&folder, "writer", "tools: edit, write");
    let claude = [
        want_control("set_permission_mode", "m"),
        say_ok("m", json!({"mode": "bypassPermissions"})),
    ];
    folder.script(1, &claude);
    let (root, _) = harness(&folder);
    let mut pi = folder.start_with(&["--wait-ms", LONG, "--harness", &root]);
    let mut mcp = Mcp::of(&folder, &mut pi);
    mode(&mut pi, "super-yolo");
    let ask = json!({"role": "writer", "task": "x", "provider": "antigravity"});
    let (said, _) = mcp.run("run_agent", ask);
    assert!(said.ends_with("finished.\n\nDone"), "{said}");
    for (id, option) in [("a1", "allow"), ("a2", "allow"), ("b1", "deny")] {
        assert_eq!(chosen(&child, id), option, "{id}");
    }
    assert_eq!(dialogs(&pi), 0);
}

#[test]
fn claude_in_super_yolo_is_blocked_whatever_tool_or_wrapper_carries_the_command() {
    let folder = with_claude();
    let mut steps = vec![
        want_control("set_permission_mode", "m"),
        say_ok("m", json!({"mode": "bypassPermissions"})),
        want_user("p"),
    ];
    let monitor = json!({"command": "rm -rf ~", "description": "d"});
    claude_asks(&mut steps, "z1", "Monitor", monitor);
    let reads = json!({"command": "cat ~/.ssh/id_rsa"});
    claude_asks(&mut steps, "z2", "Monitor", reads);
    let wrapped = json!({"command": "nice -n 5 rm -rf ~"});
    claude_asks(&mut steps, "z3", "Bash", wrapped);
    let loads = json!({"command": "source .env && docker compose --env-file .env up"});
    claude_asks(&mut steps, "z4", "Bash", loads);
    steps.push(done(0.0));
    folder.script(1, &steps);
    let mut pi = folder.start();
    mode(&mut pi, "super-yolo");
    pi.prompt("go");
    pi.settled();
    said_why(&folder, "z1", "catastrophic");
    said_why(&folder, "z2", "sensitive path");
    said_why(&folder, "z3", "catastrophic");
    assert_eq!(behavior(&folder, "z4"), "allow");
    assert_eq!(dialogs(&pi), 0);
}
