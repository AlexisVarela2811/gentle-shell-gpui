//! What the user allowed for the session is kept, and never as more, when
//! another agent goes on.

use serde_json::{Value, json};

use crate::agy::{self, allow_or_deny, want_prompt, with_agy};
use crate::claude::{asks_permission, with_claude};
use crate::stand_in::*;

fn claude_wants(tool: &str, input: Value, suggestions: Value) -> Folder {
    let folder = with_claude();
    folder.script(0, &asks_permission(tool, input, suggestions));
    folder
}

fn agy_wants(tool: &str, input: Value) -> Folder {
    let mut options = allow_or_deny();
    let always = json!({"optionId": "all", "name": "Always here", "kind": "allow_always"});
    options.as_array_mut().unwrap().insert(1, always);
    let call = json!({"toolCallId": "t1", "name": tool, "status": "in_progress",
        "kind": "other", "title": tool, "rawInput": input});
    let ask = json!({"say": {"jsonrpc": "2.0", "id": "r1", "method": "session/request_permission",
        "params": {"sessionId": agy::SESSION, "toolCall": call, "options": options}}});
    let steps = [
        want_prompt("p"),
        agy::tool("t1", tool, &input, &json!({})),
        ask,
        json!({"want": {"id": "r1"}}),
        agy::tool_ends("t1", &json!({})),
        agy::done("p", "end_turn"),
    ];
    let folder = with_agy();
    folder.script(0, &steps);
    folder
}

/// A turn of a session where `grants` were allowed before, and then a `mode`
/// chosen. What is asked is allowed for the session: what that is to others,
/// or nothing when it isn't asked.
fn turn(folder: &Folder, grants: &Value, mode: Option<&str>) -> Option<Value> {
    let mut pi = folder.start();
    let answer = pi.desktop("allow_for_session", json!({"grants": grants}));
    assert_eq!(answer["ok"], true, "{answer}");
    if let Some(mode) = mode {
        let answer = pi.desktop("set_permission_mode", json!({"mode": mode}));
        assert_eq!(answer["ok"], true, "{answer}");
    }
    pi.prompt("go");
    let mut allowed = None;
    loop {
        let record = pi.until(json!({}));
        if record["type"] == "agent_settled" {
            return allowed;
        }
        if record["method"] == "select" {
            pi.send(json!({"type": "extension_ui_response", "id": record["id"],
                "value": "Allow for this session"}));
            allowed = Some(json!([]));
        } else if record["widgetKey"] == "gentle-desktop-rpc" {
            let mut said = desktop_payload(&record);
            if said["event"] == "allowed_for_session" {
                allowed = Some(said["data"]["grants"].take());
            }
        }
    }
}

fn rule(command: &str) -> Value {
    json!([{"type": "addRules", "behavior": "allow", "destination": "session",
        "rules": [{"toolName": "Bash", "ruleContent": command}]}])
}

#[test]
fn a_command_allowed_in_one_is_allowed_in_the_others_to_the_letter() {
    let none = json!([]);
    let input = |command: &str| json!({"command": command});
    let theirs = |command: &str| json!({"CommandLine": command});
    let release = "make release";
    let claude = || claude_wants("Bash", input(release), rule(release));
    let grants = turn(&claude(), &none, None).unwrap();
    assert_eq!(
        grants,
        json!([{"claude": rule(release)}, {"command": release}])
    );
    // Claude is given again what it was.
    let again = claude();
    assert_eq!(turn(&again, &grants, None), None);
    assert_eq!(again.answered("r1")["updatedPermissions"], rule(release));
    let agy = agy_wants("run_command", theirs(release));
    assert_eq!(turn(&agy, &grants, None), None);
    let chosen = &agy.reply_to("r1")["result"]["outcome"]["optionId"];
    assert_eq!(chosen, "allow", "once each time");
    let agy = agy_wants("run_command", theirs("make release VERSION=2"));
    assert!(turn(&agy, &grants, None).is_some());
    let elsewhere = json!({"CommandLine": release, "Cwd": "/elsewhere"});
    let elsewhere = turn(&agy_wants("run_command", elsewhere), &grants, None);
    assert_eq!(elsewhere, Some(none.clone()));

    let grants = turn(&agy_wants("run_command", theirs(release)), &none, None).unwrap();
    assert_eq!(grants, json!([{"command": release}]));
    let folder = claude();
    assert_eq!(turn(&folder, &grants, None), None);
    let answer = folder.answered("r1");
    assert_eq!(answer["behavior"], "allow");
    assert_eq!(answer["updatedPermissions"], Value::Null, "only this one");
    let mut unboxed = input(release);
    unboxed["dangerouslyDisableSandbox"] = json!(true);
    for other in [input("make release VERSION=2"), unboxed] {
        let folder = claude_wants("Bash", other.clone(), rule("other"));
        assert!(turn(&folder, &grants, None).is_some(), "{other}");
    }
}

#[test]
fn edits_allowed_in_one_stay_edits_in_the_others() {
    let none = json!([]);
    let mode = json!([{"type": "setMode", "mode": "acceptEdits", "destination": "session"}]);
    let claude = with_claude();
    let file = |name: &str| claude.work.join(name);
    let edit = |name: &str| json!({"file_path": file(name), "old_string": "a", "new_string": "b"});
    claude.script(0, &asks_permission("Edit", edit("a.txt"), mode.clone()));
    let grants = turn(&claude, &none, None).unwrap();
    let kinds: Vec<_> = grants.as_array().unwrap().iter().collect();
    assert_eq!(*kinds[0], json!({"claude": mode}));
    assert_eq!(*kinds[1], json!({"file": file("a.txt")}));
    assert!(kinds[2]["folder"].is_string() && kinds.len() == 3);
    let write = |name: &str| json!({"Path": file(name), "Content": "b"});
    let asks = |folder: Folder, mode| turn(&folder, &grants, mode).is_some();
    assert!(!asks(agy_wants("write_file", write("b.txt")), None));
    // Neither a command, nor a file somewhere else.
    for (tool, input) in [
        ("run_command", json!({"CommandLine": "make release"})),
        ("write_file", write("../b.txt")),
        ("write_file", write(".git/config")),
    ] {
        assert!(asks(agy_wants(tool, input.clone()), None), "{input}");
    }
    // Nor does claude's own mode say more than that, given again to claude.
    for (name, asked) in [("b.txt", false), (".git/hooks/pre-commit", true)] {
        let folder = claude_wants("Edit", edit(name), mode.clone());
        std::fs::create_dir_all(folder.work.join(".git/hooks")).unwrap();
        assert_eq!(turn(&folder, &grants, None).is_some(), asked, "{name}");
    }
    // It ends as claude's own would, when the user chooses a mode.
    assert!(asks(
        agy_wants("write_file", write("b.txt")),
        Some("normal")
    ));
    assert!(!asks(
        agy_wants("write_file", write("a.txt")),
        Some("normal")
    ));

    // Antigravity doesn't say how much it allows: that file.
    let grants = turn(&agy_wants("write_file", write("a.txt")), &none, None).unwrap();
    assert_eq!(grants, json!([{"file": file("a.txt")}]));
    for (name, asked) in [("a.txt", false), ("b.txt", true)] {
        let folder = claude_wants("Edit", edit(name), mode.clone());
        assert_eq!(turn(&folder, &grants, None).is_some(), asked, "{name}");
    }
}
