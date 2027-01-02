//! What the user allowed for the session is kept, and never as more, when
//! another agent goes on.

use serde_json::{Value, json};

use crate::agy::{self, allow_or_deny, want_prompt, with_agy};
use crate::claude::{answers, asks_permission, say_ok, want_control, with_claude};
use crate::stand_in::*;

/// What the user's Gentle Shell keeps as the mode of new sessions.
fn default_is(folder: &Folder, text: &str) {
    let config = folder.dir.join("gentle-ai");
    std::fs::create_dir_all(&config).unwrap();
    std::fs::write(config.join("permission-mode.json"), text).unwrap();
}

fn default_in(folder: &Folder) -> String {
    folder.read("gentle-ai/permission-mode.json")
}

fn mode_file(mode: &str) -> String {
    json!({"schema": "gentle-pi.permission-mode/v1", "mode": mode}).to_string()
}

/// Claude's mode in its last start.
fn started_in(folder: &Folder, pi: &mut Translator) -> String {
    pi.get(json!({"type": "get_available_models"}));
    let args = folder.read("args");
    let mut args = args.lines().skip_while(|arg| *arg != "--permission-mode");
    args.nth(1).unwrap().into()
}

#[test]
fn a_new_session_begins_in_the_users_default_mode() {
    let folder = with_claude();
    default_is(&folder, &mode_file("yolo"));
    let mut pi = folder.start();
    assert_eq!(started_in(&folder, &mut pi), "acceptEdits");
    // Whoever starts it again has to know, before anything is said.
    let mode = pi.desktop("get_permission_mode", json!({}));
    assert_eq!(mode["data"]["chosen_mode"], "yolo");
    default_is(&folder, &mode_file("auto"));
    pi.get(json!({"type": "new_session"}));
    assert_eq!(started_in(&folder, &mut pi), "auto");

    let folder = with_agy();
    default_is(&folder, &mode_file("super-yolo"));
    let mode = folder.start().desktop("get_permission_mode", json!({}));
    assert_eq!(mode["data"]["mode"], "yolo", "the nearest it has");
    assert_eq!(mode["data"]["chosen_mode"], "super-yolo");
}

/// "Applies now to this conversation and to new ones".
#[test]
fn a_mode_chosen_to_be_kept_is_the_one_new_sessions_begin_in() {
    let claude = with_claude();
    claude.script(
        1,
        &[
            crate::claude::want_control("set_permission_mode", "m"),
            crate::claude::say_ok("m", json!({"mode": "default"})),
        ],
    );
    for folder in [claude, with_agy()] {
        default_is(&folder, &mode_file("yolo"));
        let mut pi = folder.start();
        let chosen = json!({"mode": "normal", "persist": true});
        let answer = pi.desktop("set_permission_mode", chosen);
        assert_eq!(
            answer["data"],
            json!({"mode": "normal", "default_mode": "normal", "persisted": true,
                "changed": true})
        );
        let event = json!({"method": "setWidget", "widgetKey": "gentle-desktop-rpc"});
        let event = desktop_payload(&pi.until(event));
        assert_eq!(event["event"], "permission_mode_changed");
        assert_eq!(event["data"]["persisted"], true);
        assert_eq!(event["data"]["default_mode"], "normal");
        let kept: Value = serde_json::from_str(&default_in(&folder)).unwrap();
        assert_eq!(
            kept,
            json!({"schema": "gentle-pi.permission-mode/v1", "mode": "normal"})
        );
        pi.finish();
        let mut pi = folder.start();
        let mode = pi.desktop("get_permission_mode", json!({}));
        assert_eq!(mode["data"]["mode"], "normal");
        assert_eq!(mode["data"]["chosen_mode"], "normal");
    }
}

/// As the server tells it when it wakes: Antigravity's can be only the nearest.
#[test]
fn a_mode_only_told_to_a_session_is_no_default() {
    let folder = with_agy();
    default_is(&folder, &mode_file("super-yolo"));
    let mut pi = folder.start();
    for params in [
        json!({"mode": "normal"}),
        json!({"mode": "yolo", "persist": false}),
    ] {
        let answer = pi.desktop("set_permission_mode", params);
        assert_eq!(answer["data"]["persisted"], false);
        assert_eq!(answer["data"]["default_mode"], "super-yolo");
        assert_eq!(answer["data"].get("persist_error"), None);
        assert_eq!(default_in(&folder), mode_file("super-yolo"));
    }
    // One it refuses isn't kept either.
    default_is(&folder, &mode_file("auto"));
    let refused = json!({"mode": "super-yolo", "persist": true});
    let answer = pi.desktop("set_permission_mode", refused);
    assert_eq!(answer["ok"], false);
    assert_eq!(default_in(&folder), mode_file("auto"));
}

#[test]
fn a_default_mode_that_cannot_be_saved_still_changes_the_session() {
    let folder = with_agy();
    // A file where its folder would be.
    std::fs::write(folder.dir.join("gentle-ai"), "").unwrap();
    let mut pi = folder.start();
    let answer = pi.desktop(
        "set_permission_mode",
        json!({"mode": "yolo", "persist": true}),
    );
    assert_eq!(answer["ok"], true, "{answer}");
    let data = &answer["data"];
    assert_eq!(data["mode"], "yolo");
    assert_eq!(data["default_mode"], "normal");
    assert_eq!(data["persisted"], false);
    assert_eq!(data["persist_error"]["code"], "default_unchanged");
    let mode = pi.desktop("get_permission_mode", json!({}));
    assert_eq!(mode["data"]["mode"], "yolo");
}

#[test]
fn a_default_mode_that_cannot_be_saved_leaves_no_file_behind() {
    let folder = with_agy();
    let config = folder.dir.join("gentle-ai");
    // A folder where its file would be.
    std::fs::create_dir_all(config.join("permission-mode.json")).unwrap();
    let mode = gentle_core::gentle_state::PermissionMode::Yolo;
    assert!(pi_rpc::save_default_mode(&config, mode).is_err());
    let left = std::fs::read_dir(&config).unwrap();
    let left: Vec<_> = left.map(|entry| entry.unwrap().file_name()).collect();
    assert_eq!(left, ["permission-mode.json"]);
}

/// Gentle Shell takes such a file for none too.
#[test]
fn a_default_mode_that_cannot_be_read_is_normal() {
    let extra = json!({"schema": "gentle-pi.permission-mode/v1", "mode": "yolo", "more": 1});
    let bad = [
        "{",
        r#"{"mode":"yolo"}"#,
        &mode_file("free"),
        &extra.to_string(),
    ];
    for text in bad {
        let folder = with_claude();
        default_is(&folder, text);
        assert_eq!(
            started_in(&folder, &mut folder.start()),
            "default",
            "{text}"
        );
    }
}

#[test]
fn the_default_mode_never_changes_a_session_there_was() {
    let folder = with_claude();
    folder.script(1, &answers("Hi"));
    default_is(&folder, &mode_file("auto"));
    let mut pi = folder.start();
    let file = pi.file();
    pi.prompt("hi");
    pi.settled();
    pi.finish();
    default_is(&folder, &mode_file("super-yolo"));
    let mut pi = folder.start_with(&["--session", file.to_str().unwrap()]);
    assert_eq!(started_in(&folder, &mut pi), "auto");
    // One that doesn't say its own, and one closed before anything was said.
    let text = std::fs::read_to_string(&file).unwrap();
    let old = text.replace("gentle-agent.mode", "something.else");
    assert_ne!(old, text);
    let before = folder.dir.join("before.jsonl");
    std::fs::write(&before, old).unwrap();
    for file in [before, folder.dir.join("none.jsonl")] {
        pi.get(json!({"type": "switch_session", "sessionPath": file}));
        assert_eq!(
            started_in(&folder, &mut pi),
            "default",
            "{}",
            file.display()
        );
    }
}

fn claude_wants(tool: &str, input: Value, suggestions: Value) -> Folder {
    let folder = with_claude();
    folder.script(0, &asks_permission(tool, input, suggestions));
    folder
}

/// Claude says in `steps` why it asks, too.
fn because(steps: &mut [Value], why: &Value) {
    for step in steps {
        let request = step.pointer_mut("/say/request");
        if let Some(request) = request.filter(|it| it["subtype"] == "can_use_tool") {
            for (key, value) in why.as_object().unwrap() {
                request[key] = value.clone();
            }
        }
    }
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
            let mut options = record["options"].as_array().unwrap().iter();
            let session = options.find(|it| it.as_str().unwrap().ends_with("for this session"));
            let session = session.map_or(json!("Deny"), Value::clone);
            pi.send(json!({"type": "extension_ui_response", "id": record["id"],
                "value": session}));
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
    // Where it really is.
    let work = dunce::canonicalize(&claude.work).unwrap();
    let file = |name: &str| work.join(name);
    let edit = |name: &str| json!({"file_path": file(name), "old_string": "a", "new_string": "b"});
    claude.script(0, &asks_permission("Edit", edit("a.txt"), mode.clone()));
    let grants = turn(&claude, &none, None).unwrap();
    let kinds: Vec<_> = grants.as_array().unwrap().iter().collect();
    assert_eq!(*kinds[0], json!({"claude": mode}));
    assert_eq!(*kinds[1], json!({"file": file("a.txt")}));
    assert!(kinds[2]["folder"].is_string() && kinds.len() == 3);

    // Replay after startup, then read the same state as a reattaching tab.
    let restarted = with_claude();
    restarted.script(
        0,
        &[
            crate::claude::want_control("set_permission_mode", "m"),
            crate::claude::say_ok("m", json!({"mode": "default"})),
        ],
    );
    let mut pi = restarted.start();
    let narrow = json!([kinds[0], kinds[1], {"command": "ls"}]);
    pi.desktop("allow_for_session", json!({"grants": narrow}));
    let before = pi.desktop("get_permission_mode", json!({}));
    assert_ne!(before["data"]["folder_edits"], true);
    pi.desktop("allow_for_session", json!({"grants": grants}));
    let after = pi.desktop("get_permission_mode", json!({}));
    assert_eq!(after["data"]["folder_edits"], true);
    for key in ["mode", "chosen_mode", "default_mode"] {
        assert_eq!(after["data"][key], before["data"][key]);
    }
    assert_eq!(after["data"]["mode"], "normal");
    let reset = pi.desktop("set_permission_mode", json!({"mode": "normal"}));
    assert_eq!(reset["ok"], true);
    let now = pi.desktop("get_permission_mode", json!({}));
    assert_ne!(now["data"]["folder_edits"], true);
    let changes: Vec<_> = pi
        .all("extension_ui_request")
        .into_iter()
        .filter(|r| r["widgetKey"] == "gentle-desktop-rpc")
        .map(desktop_payload)
        .filter(|r| r["event"] == "permission_mode_changed")
        .map(|r| r["data"].get("folder_edits").cloned())
        .collect();
    assert_eq!(changes, [Some(json!(true)), None]);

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

/// Real claude 2.1.354 sends these suggestions: the same for an ordinary edit
/// as for a file it guards, and for a command its rule covers as for another
/// that it asks about for where it writes.
#[test]
fn what_claude_suggests_again_is_not_what_was_allowed() {
    let none = json!([]);
    let mode = json!([{"type": "setMode", "mode": "acceptEdits", "destination": "session"}]);
    let folder = with_claude();
    let file = |name: &str| folder.work.join(name);
    let write = |name: &str| json!({"file_path": file(name), "content": "x"});
    folder.script(0, &asks_permission("Write", write("a.txt"), mode.clone()));
    let grants = turn(&folder, &none, None).unwrap();
    for guarded in [".git/hooks/pre-commit", ".claude/settings.json", ".bashrc"] {
        let folder = claude_wants("Write", write(guarded), mode.clone());
        assert!(turn(&folder, &grants, None).is_some(), "{guarded}");
    }
    let run = |command: &str| json!({"command": command});
    let guarded = |command: &str, path: &str, suggestions: Value| {
        let mut steps = asks_permission("Bash", run(command), suggestions);
        because(&mut steps, &json!({"blocked_path": path}));
        let folder = with_claude();
        folder.script(0, &steps);
        folder
    };
    let build = claude_wants("Bash", run("npm run build"), rule("npm run *"));
    let grants = turn(&build, &none, None).unwrap();
    let outside = guarded("npm run other > ../out.txt", "/out.txt", rule("npm run *"));
    assert!(turn(&outside, &grants, None).is_some());
    let hooks = json!([{"type": "addDirectories", "directories": ["/w/.git/hooks"],
        "destination": "session"}]);
    let lint = claude_wants("Bash", run("npm run lint > .git/hooks/log"), hooks.clone());
    let grants = turn(&lint, &none, None).unwrap();
    let other = claude_wants("Bash", run("echo x > .git/hooks/pre-commit"), hooks);
    assert!(turn(&other, &grants, None).is_some());
}

/// The same command, to the letter, writes in the same place; what claude
/// says it can't allow by itself is asked when that isn't what was allowed.
#[test]
fn what_claude_guards_is_allowed_only_with_the_same_path() {
    let input = json!({"command": "npm run build > ../out.txt"});
    let wants = |more: Value| {
        let mut steps = asks_permission("Bash", input.clone(), rule("npm run *"));
        because(&mut steps, &more);
        let folder = with_claude();
        folder.script(0, &steps);
        folder
    };
    let blocked = |path: &str| json!({"blocked_path": path});
    let safety = json!({"decision_reason_type": "safetyCheck"});
    let none = json!([]);
    let allowed = turn(&wants(blocked("/out.txt")), &none, None).unwrap();
    let plain = turn(&wants(json!({})), &none, None).unwrap();
    for (grants, now, asked) in [
        (&allowed, blocked("/out.txt"), false),
        (&allowed, blocked("/other.txt"), true),
        (&allowed, safety.clone(), true),
        (&allowed, json!({}), false),
        (&plain, blocked("/out.txt"), true),
        (&plain, safety, true),
        (&plain, json!({}), false),
    ] {
        let is = turn(&wants(now.clone()), grants, None).is_some();
        assert_eq!(is, asked, "{now} after {grants}");
    }
}

/// Real claude 2.1.358 asks in `bypassPermissions` too, for what it guards:
/// with a `safetyCheck` and nothing to allow for the session.
#[test]
fn in_super_yolo_what_claude_guards_is_not_asked() {
    let input = json!({"command": "rm -rf $OUT/*"});
    for (mode, asked) in [("super-yolo", false), ("yolo", true)] {
        let mut steps = asks_permission("Bash", input.clone(), json!([]));
        because(
            &mut steps,
            &json!({"decision_reason_type": "safetyCheck",
                "decision_reason_code": "wide_removal"}),
        );
        steps.splice(
            0..0,
            [
                want_control("set_permission_mode", "m"),
                say_ok("m", json!({})),
            ],
        );
        let folder = with_claude();
        folder.script(1, &steps);
        let mut pi = folder.start();
        let chosen = pi.desktop("set_permission_mode", json!({"mode": mode}));
        assert_eq!(chosen["data"]["mode"], mode);
        pi.prompt("go");
        if asked {
            let dialog = pi.dialog(json!({"value": "Allow once"}));
            assert_eq!(dialog["options"], json!(["Allow once", "Deny"]));
        }
        pi.settled();
        let dialogs = pi.all("extension_ui_request").into_iter();
        let dialogs = dialogs.filter(|r| r["method"] == "select").count();
        assert_eq!(dialogs, usize::from(asked), "{mode}");
        assert_eq!(
            folder.answered("r1"),
            json!({"behavior": "allow", "updatedInput": input}),
            "{mode}"
        );
    }
}

/// The user chose to be asked again, and claude hasn't answered yet.
#[test]
fn on_the_way_out_of_super_yolo_it_is_asked() {
    let input = json!({"command": "rm -rf $OUT/*"});
    let mut steps = asks_permission("Bash", input.clone(), json!([]));
    let is_ask = |step: &Value| step["say"]["request"]["subtype"] == "can_use_tool";
    let at = steps.iter().position(is_ask).unwrap();
    steps.insert(at + 1, say_ok("n", json!({})));
    steps.insert(at, want_control("set_permission_mode", "n"));
    steps.insert(0, say_ok("m", json!({})));
    steps.insert(0, want_control("set_permission_mode", "m"));
    let folder = with_claude();
    folder.script(1, &steps);
    let mut pi = folder.start();
    pi.desktop("set_permission_mode", json!({"mode": "super-yolo"}));
    pi.prompt("go");
    let chosen = pi.desktop("set_permission_mode", json!({"mode": "normal"}));
    assert_eq!(chosen["data"]["mode"], "normal");
    let dialog = pi.dialog(json!({"value": "Deny"}));
    assert_eq!(dialog["options"], json!(["Allow once", "Deny"]));
    pi.settled();
    assert_eq!(folder.answered("r1")["behavior"], "deny");
}

/// Real claude 2.1.354 on `npm run other | tee ../t3`: no `blocked_path` nor
/// `safetyCheck`, only one more folder suggested with the same rule.
#[test]
fn a_rule_is_not_enough_for_a_command_that_also_needs_a_folder() {
    let none = json!([]);
    let run = |command: &str| json!({"command": command});
    let build = claude_wants("Bash", run("npm run build"), rule("npm run *"));
    let grants = turn(&build, &none, None).unwrap();
    let mut both = rule("npm run *");
    both.as_array_mut().unwrap().extend([
        json!({"type": "addDirectories", "directories": ["/w"], "destination": "session"}),
        json!({"type": "setMode", "mode": "acceptEdits", "destination": "session"}),
    ]);
    let mut steps = asks_permission("Bash", run("npm run other | tee ../t3"), both);
    because(
        &mut steps,
        &json!({"decision_reason_type": "subcommandResults"}),
    );
    let outside = with_claude();
    outside.script(0, &steps);
    assert!(turn(&outside, &grants, None).is_some());
}

#[test]
fn leaving_a_conversation_reports_the_end_of_its_folder_grant() {
    let folder = with_claude();
    folder.script(1, &answers("Hi"));
    let mut pi = folder.start();
    let first = pi.file();
    pi.prompt("hi");
    pi.settled();
    let work = dunce::canonicalize(&folder.work).unwrap();
    for command in [
        json!({"type": "new_session"}),
        json!({"type": "switch_session", "sessionPath": first}),
    ] {
        let grants = json!({"grants": [{"folder": work}]});
        assert_eq!(pi.desktop("allow_for_session", grants)["ok"], true);
        let before = pi.desktop("get_permission_mode", json!({}));
        assert_eq!(before["data"]["folder_edits"], true);
        assert_eq!(before["data"]["mode"], "normal");
        let seen = pi.all("extension_ui_request").len();
        pi.get(command);
        // The same attached tab doesn't issue another permission read.
        let changes: Vec<_> = pi
            .all("extension_ui_request")
            .into_iter()
            .skip(seen)
            .filter(|r| r["widgetKey"] == "gentle-desktop-rpc")
            .map(desktop_payload)
            .filter(|r| r["event"] == "permission_mode_changed")
            .collect();
        assert_eq!(changes.len(), 1);
        assert!(changes[0]["data"].get("folder_edits").is_none());
        assert_eq!(changes[0]["data"]["mode"], "normal");
        let after = pi.desktop("get_permission_mode", json!({}));
        assert!(after["data"].get("folder_edits").is_none());
    }
}

/// Whoever runs the session waits for the answer: a server doesn't change what
/// runs it, nor lets it sleep, until it comes.
#[test]
fn a_mode_asked_right_before_another_conversation_is_answered() {
    let answers = [with_claude(), with_agy()].map(|folder| {
        let mut pi = folder.start();
        pi.get(json!({"type": "get_available_models"}));
        // Claude's stand-in never answers it, and Antigravity's too late.
        let request = json!({"schema": "gentle-shell.desktop-rpc/v1", "requestId": "mode",
            "method": "set_permission_mode", "params": {"mode": "auto"}});
        let message = format!("/gentle:desktop {request}");
        pi.send(json!({"type": "prompt", "id": "p", "message": message}));
        pi.get(json!({"type": "new_session"}));
        pi.get(json!({"type": "get_available_models"}));
        let widgets = pi.all("extension_ui_request").into_iter();
        let widgets = widgets.filter(|it| it["widgetKey"] == "gentle-desktop-rpc");
        let answers = widgets.map(desktop_payload);
        answers.filter(|it| it["requestId"] == "mode").count()
    });
    assert_eq!(answers, [1, 1], "Claude's and Antigravity's");
}

/// What was allowed is a command, not a tool that some server calls `bash`.
#[test]
fn a_servers_tool_takes_no_grant_of_ours() {
    let grants = json!([{"command": "ls"}]);
    let input = json!({"command": "ls"});
    let by_name = json!({"ServerName": "other", "ToolName": "bash", "Arguments": input});
    for (tool, input) in [
        ("mcp_other_bash", &input),
        ("mcp_gentle-ai-engram_engram_bash", &input),
        ("call_mcp_tool", &by_name),
    ] {
        let asked = turn(&agy_wants(tool, input.clone()), &grants, None);
        assert!(asked.is_some(), "{tool}");
    }
}
