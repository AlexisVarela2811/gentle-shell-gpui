//! The profile of a session of Claude or Antigravity: the one it began with or
//! the one the user chose in it, as Gentle Shell keeps it in the conversation.

use std::path::Path;

use serde_json::{Value, json};

use crate::agy::with_agy;
use crate::children::*;
use crate::claude::{answers, say_ok, want_control};
use crate::mcp::Mcp;
use crate::profiles::has_profiles;
use crate::stand_in::*;

const RECORD: &str = "gentle-pi.session-profile/v1";

fn profiles() -> Value {
    json!({
        "small": {"orchestrator": {"model": "claude-code/claude-small-9", "thinking": "low"},
            "worker": {"model": "claude-code/worker-small"}},
        "big": {"orchestrator": {"model": "claude-code/claude-big-9", "thinking": "max"},
            "worker": {"model": "claude-code/worker-big"}},
        "shell": {"orchestrator": {"model": "openai/gpt-9", "thinking": "high"},
            "worker": {"model": "claude-code/worker-shell"}},
        "gemini": {"orchestrator": {"model": "antigravity/claude-small"}},
        "roles": {"worker": {"model": "claude-code/worker-only"}},
    })
}

/// What the conversation says its profile is, each time.
fn records(file: &Path) -> Vec<Value> {
    let mut entries = entries(file);
    entries.retain(|entry| entry["customType"] == RECORD);
    entries.into_iter().map(|mut e| e["data"].take()).collect()
}

fn binding(pi: &mut Translator) -> Value {
    let answer = pi.desktop("get_profile_binding", json!({}));
    assert_eq!(answer["ok"], true, "{answer}");
    answer["data"].clone()
}

fn apply(pi: &mut Translator, name: &str) -> Value {
    let answer = pi.desktop("apply_profile", json!({"profile": name, "mode": "session"}));
    assert_eq!(answer["ok"], true, "{answer}");
    answer["data"].clone()
}

fn clear(pi: &mut Translator) -> Value {
    let answer = pi.desktop("clear_profile_binding", json!({}));
    assert_eq!(answer["ok"], true, "{answer}");
    answer["data"].clone()
}

/// The entry of a conversation whose user chose `name`, and began with none.
fn bind(name: &str) -> Value {
    json!({"type": "custom", "customType": RECORD, "data": {"kind": "bind",
        "origin": "user", "name": name, "modelProfiles": profiles()[name],
        "startup": "none"}})
}

/// A conversation of Gentle Shell with `entries`.
fn conversation(folder: &Folder, entries: &[Value]) -> std::path::PathBuf {
    let mut text = json!({"type": "session", "version": 3, "id": "s-9",
        "timestamp": "2026-01-01T00:00:00.000Z", "cwd": "/w"})
    .to_string();
    for (at, entry) in entries.iter().enumerate() {
        let mut entry = entry.clone();
        entry["id"] = json!(format!("e{at}"));
        let before = at.checked_sub(1).map(|at| format!("e{at}"));
        entry["parentId"] = json!(before);
        text += &format!("\n{entry}");
    }
    let file = folder.dir.join("conversation.jsonl");
    std::fs::write(&file, text + "\n").unwrap();
    file
}

fn applied(name: &str, note: &str) -> Value {
    json!({"profile": name, "mode": "session", "status": "applied", "notes": [
        {"level": "info", "text": format!("This session now uses \"{name}\".{note}")}]})
}

fn say(pi: &mut Translator, text: &str) {
    pi.prompt(text);
    pi.settled();
}

/// The model `worker` starts with.
fn worker(folder: &Folder, pi: &mut Translator, child: &Folder) -> String {
    let mut mcp = Mcp::of(folder, pi);
    let (said, failed) = mcp.run("run_agent", json!({"role": "worker", "task": "x"}));
    assert!(!failed, "{said}");
    after(&args(child, child.starts()), "--model")
        .unwrap()
        .into()
}

/// A session of claude whose roles run in `child`.
fn with_child() -> (Folder, Folder) {
    let child = Folder::of("claude");
    child.script(0, &answers("Hi"));
    let folder = session("claude", &[&child]);
    folder.script(0, &answers("Hello"));
    (folder, child)
}

#[test]
fn a_session_keeps_the_profile_it_began_with() {
    let (folder, child) = with_child();
    has_profiles(&folder, "small", profiles());
    let mut pi = folder.start_with(&["--wait-ms", LONG]);
    let is = json!({"kind": "inherited", "profile": "small", "origin": "global"});
    assert_eq!(binding(&mut pi), is);
    let args = folder.read("args");
    assert!(args.contains("--model\nclaude-small-9\n"), "{args}");
    assert!(args.contains("--effort\nlow\n"), "{args}");
    // Another default is only for new sessions.
    has_profiles(&folder, "big", profiles());
    assert_eq!(binding(&mut pi), is);
    assert_eq!(worker(&folder, &mut pi, &child), "worker-small");
    say(&mut pi, "hi");
    let file = pi.file();
    let kept = json!({"kind": "bind", "origin": "global", "name": "small",
        "modelProfiles": profiles()["small"]});
    assert_eq!(records(&file), [kept]);
    pi.finish();
    let mut pi = folder.start_with(&["--wait-ms", LONG, "--session", file.to_str().unwrap()]);
    assert_eq!(binding(&mut pi), is);
    assert_eq!(worker(&folder, &mut pi, &child), "worker-small");
    assert_eq!(records(&file).len(), 1);
    // A new conversation begins with the one there is now.
    pi.get(json!({"type": "new_session"}));
    assert_eq!(binding(&mut pi)["profile"], "big");
    let args = folder.read("args");
    assert!(args.contains("--model\nclaude-big-9\n"), "{args}");
    assert!(args.contains("--effort\nmax\n"), "{args}");
}

/// Only its name is kept, and it never runs with a default instead.
#[test]
fn a_role_that_cannot_be_read_is_refused_after_a_resume_too() {
    let (folder, child) = with_child();
    let mut given = profiles();
    given["small"]["worker"] = json!({"thinking": "enormous"});
    has_profiles(&folder, "small", given);
    let refused = |pi: &mut Translator| {
        let mut mcp = Mcp::of(&folder, pi);
        let (said, failed) = mcp.run("run_agent", json!({"role": "worker", "task": "x"}));
        assert!(failed && said.contains("can't be read"), "{said}");
    };
    let mut pi = folder.start_with(&["--wait-ms", LONG]);
    refused(&mut pi);
    say(&mut pi, "hi");
    let file = pi.file();
    pi.finish();
    let orchestrator = &profiles()["small"]["orchestrator"];
    let kept = json!({"kind": "bind", "origin": "global", "name": "small",
        "modelProfiles": {"orchestrator": orchestrator}, "unread": ["worker"]});
    let mut pi = folder.start_with(&["--wait-ms", LONG, "--session", file.to_str().unwrap()]);
    refused(&mut pi);
    assert_eq!(records(&file), [kept]);
    assert_eq!(child.starts(), 0);
}

/// The server starts it with the model that was chosen: that one counts.
#[test]
fn the_model_it_is_started_with_goes_before_the_profiles() {
    let (folder, _child) = with_child();
    has_profiles(&folder, "small", profiles());
    for (model, effort) in [("claude-big-9", false), ("claude-small-9", true)] {
        let mut pi = folder.start_with(&["--model", model]);
        binding(&mut pi);
        let args = folder.read("args");
        assert!(args.contains(&format!("--model\n{model}\n")), "{args}");
        assert_eq!(args.contains("--effort\nlow\n"), effort, "{args}");
        pi.finish();
    }
}

#[test]
fn one_that_began_with_no_profile_says_so_and_keeps_none() {
    let (folder, _child) = with_child();
    let mut pi = folder.start();
    let none = json!({"kind": "inherited", "profile": null, "origin": null});
    assert_eq!(binding(&mut pi), none);
    say(&mut pi, "hi");
    let file = pi.file();
    assert_eq!(
        records(&file),
        [json!({"kind": "clear", "startup": "none"})]
    );
    pi.finish();
    has_profiles(&folder, "small", profiles());
    let mut pi = folder.start_with(&["--session", file.to_str().unwrap()]);
    assert_eq!(binding(&mut pi), none);
}

/// Files that can't be read are the reason, until someone repairs them.
#[test]
fn a_profile_that_cannot_be_read_is_not_kept() {
    let (folder, _child) = with_child();
    let store = folder.dir.join("gentle-ai").join("profiles.json");
    std::fs::create_dir_all(store.parent().unwrap()).unwrap();
    std::fs::write(&store, "{").unwrap();
    let mut pi = folder.start();
    let answer = pi.desktop("get_profile_binding", json!({}));
    assert_eq!(answer["error"]["code"], "profiles_unavailable", "{answer}");
    let answer = pi.desktop("clear_profile_binding", json!({}));
    assert_eq!(answer["error"]["code"], "profiles_unavailable", "{answer}");
    let answer = apply(&mut pi, "big");
    assert_eq!(answer["status"], "not_applied");
    assert_eq!(answer["notes"][0]["level"], "warning");
    let why = answer["notes"][0]["text"].as_str().unwrap();
    assert!(why.contains(&store.display().to_string()), "{why}");
    say(&mut pi, "hi");
    let file = pi.file();
    assert_eq!(records(&file), [] as [Value; 0]);
}

#[test]
fn use_in_this_session_changes_the_model_the_effort_and_the_roles() {
    let (folder, child) = with_child();
    let takes = |what: &str| [want_control(what, "c"), say_ok("c", json!({}))];
    let mut steps = takes("set_permission_mode").to_vec();
    steps.extend(answers("Hello"));
    steps.extend(takes("set_model"));
    steps.extend(takes("apply_flag_settings"));
    folder.script(0, &steps);
    has_profiles(&folder, "small", profiles());
    let mut pi = folder.start_with(&["--wait-ms", LONG]);
    let mode = pi.desktop("set_permission_mode", json!({"mode": "auto"}));
    assert_eq!(mode["ok"], true, "{mode}");
    say(&mut pi, "hi");
    let file = pi.file();
    let done = apply(&mut pi, "big");
    let note = "\nThis session now runs on claude-code/claude-big-9 · max.";
    assert_eq!(done, applied("big", note));
    let state = pi.get(json!({"type": "get_state"}));
    assert_eq!(state["model"]["id"], "claude-big-9");
    assert_eq!(state["thinkingLevel"], "max");
    let is = json!({"kind": "explicit", "profile": "big", "origin": "session"});
    assert_eq!(binding(&mut pi), is);
    let widgets = pi.all("extension_ui_request").into_iter();
    let widgets = widgets.filter(|record| record["widgetKey"] == "gentle-desktop-rpc");
    let told: Vec<_> = widgets.map(desktop_payload).collect();
    let event = |name: &str| {
        let event = told.iter().find(|told| told["event"] == name);
        event.unwrap_or_else(|| panic!("no {name}"))["data"].clone()
    };
    let mut changed = is.clone();
    changed["source"] = json!("desktop");
    assert_eq!(event("profile_binding_changed"), changed);
    let from = json!({"profile": "big", "mode": "session", "source": "desktop"});
    assert_eq!(event("profile_applied"), from);
    // The mode is the session's, whatever its profile.
    let mode = pi.desktop("get_permission_mode", json!({}));
    assert_eq!(mode["data"]["mode"], "auto");
    assert_eq!(worker(&folder, &mut pi, &child), "worker-big");
    // As Gentle Shell writes it, with what it began with.
    let began = json!({"origin": "global", "name": "small", "modelProfiles": profiles()["small"]});
    let kept = json!({"kind": "bind", "origin": "user", "name": "big",
        "modelProfiles": profiles()["big"], "startup": began});
    assert_eq!(records(&file)[1..], *std::slice::from_ref(&kept));
    apply(&mut pi, "roles");
    assert_eq!(records(&file)[2]["startup"], kept["startup"]);
    let note = applied("roles", "");
    assert_eq!(apply(&mut pi, "roles"), note);
    pi.finish();

    let mut pi = folder.start_with(&["--wait-ms", LONG, "--session", file.to_str().unwrap()]);
    assert_eq!(binding(&mut pi)["profile"], "roles");
    let args = folder.read("args");
    assert!(args.contains("--model\nclaude-big-9\n"), "{args}");
    assert!(args.contains("--effort\nmax\n"), "{args}");
}

/// The nearest its model has, and it says which.
#[test]
fn an_effort_of_the_profile_that_the_model_doesnt_have_is_the_nearest() {
    let (folder, _child) = with_child();
    let mut steps = Vec::new();
    for what in ["set_model", "apply_flag_settings"] {
        steps.extend([want_control(what, "c"), say_ok("c", json!({}))]);
    }
    folder.script(1, &steps);
    let of = |thinking: &str| json!({"orchestrator": {"model": "claude-code/claude-big-9", "thinking": thinking}});
    has_profiles(
        &folder,
        "calm",
        json!({"calm": of("off"), "middle": of("medium")}),
    );
    let mut pi = folder.start();
    pi.get(json!({"type": "get_available_models"}));
    let args = folder.read("args");
    assert!(args.contains("--effort\nlow\n"), "{args}");
    let note = "\nThis session now runs on claude-code/claude-big-9 · high.";
    assert_eq!(apply(&mut pi, "middle"), applied("middle", note));
    let state = pi.get(json!({"type": "get_state"}));
    assert_eq!(state["thinkingLevel"], "high");
}

/// Who starts it changes what runs the session then: it knows by these words,
/// Gentle Shell's own.
#[test]
fn a_profile_of_another_agent_is_kept_and_said_to_need_it() {
    let (folder, _child) = with_child();
    has_profiles(&folder, "small", profiles());
    let mut pi = folder.start();
    say(&mut pi, "hi");
    let file = pi.file();
    let model = |pi: &mut Translator| pi.get(json!({"type": "get_state"}))["model"].clone();
    let before = model(&mut pi);
    for (name, wanted) in [
        ("shell", "openai/gpt-9"),
        ("gemini", "antigravity/claude-small"),
    ] {
        let note = format!(
            "\n{wanted} is not in the model catalog; this session keeps its current model."
        );
        assert_eq!(apply(&mut pi, name), applied(name, &note));
        assert_eq!(binding(&mut pi)["profile"], name);
        assert_eq!(model(&mut pi), before);
    }
    // Its effort, for whoever goes on: Gentle Shell takes the last there is.
    let mut efforts = entries(&file);
    efforts.retain(|entry| entry["type"] == "thinking_level_change");
    assert_eq!(efforts.len(), 1, "{efforts:?}");
    assert_eq!(efforts[0]["thinkingLevel"], "high");
    assert_eq!(efforts[0]["provider"], "openai");
}

#[test]
fn what_it_cannot_apply_is_refused_and_changes_nothing() {
    let (folder, _child) = with_child();
    has_profiles(&folder, "small", profiles());
    let mut pi = folder.start();
    say(&mut pi, "hi");
    let file = pi.file();
    let before = std::fs::read(&file).unwrap();
    let draft = json!({"config": {}});
    for (method, params, code) in [
        ("get_profile_binding", json!({"x": 1}), "invalid_request"),
        ("clear_profile_binding", json!({"x": 1}), "invalid_request"),
        ("apply_profile", json!({}), "invalid_request"),
        (
            "apply_profile",
            json!({"profile": "big"}),
            "invalid_request",
        ),
        (
            "apply_profile",
            json!({"profile": "", "mode": "session"}),
            "invalid_request",
        ),
        (
            "apply_profile",
            json!({"profile": "big", "mode": "session", "draft": draft, "base": null}),
            "invalid_request",
        ),
        (
            "apply_profile",
            json!({"profile": "none", "mode": "session"}),
            "unknown_profile",
        ),
    ] {
        let answer = pi.desktop(method, params.clone());
        assert_eq!(answer["ok"], false, "{params}: {answer}");
        assert_eq!(answer["error"]["code"], code, "{params}: {answer}");
    }
    // It would write files of Gentle Shell's, which only that one does.
    let answer = pi.desktop(
        "apply_profile",
        json!({"profile": "big", "mode": "default"}),
    );
    assert_eq!(answer["data"]["status"], "not_applied", "{answer}");
    assert_eq!(answer["data"]["mode"], "default");
    let why = answer["data"]["notes"][0]["text"].as_str().unwrap();
    assert!(why.contains("Gentle Shell"), "{why}");
    assert_eq!(binding(&mut pi)["profile"], "small");
    assert_eq!(std::fs::read(&file).unwrap(), before);
}

/// As Gentle Shell's: only the roles go back, and the model stays.
#[test]
fn clearing_goes_back_to_the_profile_it_began_with() {
    let (folder, child) = with_child();
    let takes = |what: &str| [want_control(what, "c"), say_ok("c", json!({}))];
    let mut steps = answers("Hello");
    steps.extend(takes("set_model"));
    steps.extend(takes("apply_flag_settings"));
    folder.script(0, &steps);
    has_profiles(&folder, "small", profiles());
    let mut pi = folder.start_with(&["--wait-ms", LONG]);
    let methods = pi.desktop("capabilities", json!({}))["data"]["methods"].take();
    let methods = methods.as_array().unwrap();
    assert!(methods.contains(&json!("clear_profile_binding")));
    say(&mut pi, "hi");
    let file = pi.file();
    let small = json!({"kind": "inherited", "profile": "small", "origin": "global"});
    let nothing = json!({"status": "unchanged", "changed": false, "binding": small});
    assert_eq!(clear(&mut pi), nothing);
    assert_eq!(records(&file).len(), 1);

    apply(&mut pi, "big");
    let done = json!({"status": "cleared", "changed": true, "binding": small});
    assert_eq!(clear(&mut pi), done);
    assert_eq!(binding(&mut pi), small);
    let widgets = pi.all("extension_ui_request").into_iter();
    let widgets = widgets.filter(|record| record["widgetKey"] == "gentle-desktop-rpc");
    let told = widgets.map(desktop_payload);
    let mut told = told.filter(|told| told["event"] == "profile_binding_changed");
    let mut changed = small.clone();
    changed["source"] = json!("desktop");
    assert_eq!(told.next_back().unwrap()["data"], changed);
    let state = pi.get(json!({"type": "get_state"}));
    assert_eq!(state["model"]["id"], "claude-big-9");
    assert_eq!(state["thinkingLevel"], "max");
    assert_eq!(worker(&folder, &mut pi, &child), "worker-small");
    let kept = records(&file);
    assert_eq!((kept.len(), &kept[2]), (3, &kept[0]));
    assert_eq!(clear(&mut pi), nothing);
    assert_eq!(records(&file).len(), 3);
    pi.finish();

    let mut pi = folder.start_with(&["--wait-ms", LONG, "--session", file.to_str().unwrap()]);
    assert_eq!(binding(&mut pi), small);
    let args = folder.read("args");
    assert!(args.contains("--model\nclaude-big-9\n"), "{args}");
    assert!(args.contains("--effort\nmax\n"), "{args}");
}

#[test]
fn clearing_one_that_began_with_none_leaves_it_with_none() {
    let (folder, _child) = with_child();
    let mut pi = folder.start();
    say(&mut pi, "hi");
    let file = pi.file();
    has_profiles(&folder, "small", profiles());
    apply(&mut pi, "roles");
    let none = json!({"kind": "inherited", "profile": null, "origin": null});
    let done = json!({"status": "cleared", "changed": true, "binding": none});
    assert_eq!(clear(&mut pi), done);
    let last = records(&file).pop().unwrap();
    assert_eq!(last, json!({"kind": "clear", "startup": "none"}));
}

/// It never runs with a default instead, however often its profile changes.
#[test]
fn a_role_that_cannot_be_read_is_refused_after_a_clear_too() {
    let (folder, _child) = with_child();
    let mut given = profiles();
    given["small"]["worker"] = json!({"thinking": "enormous"});
    has_profiles(&folder, "small", given);
    let mut pi = folder.start_with(&["--wait-ms", LONG]);
    apply(&mut pi, "roles");
    assert_eq!(clear(&mut pi)["binding"]["profile"], "small");
    let mut mcp = Mcp::of(&folder, &mut pi);
    let (said, failed) = mcp.run("run_agent", json!({"role": "worker", "task": "x"}));
    assert!(failed && said.contains("can't be read"), "{said}");
}

/// Where nothing says what it began with, the one that counts in the folder
/// now does. What a repository declares never does in a folder nobody trusts,
/// though Gentle Shell began with it.
#[test]
fn clearing_without_knowing_what_it_began_with_takes_the_one_that_counts_now() {
    let (folder, _child) = with_child();
    has_profiles(&folder, "small", profiles());
    let mut unknown = bind("roles");
    unknown["data"].as_object_mut().unwrap().remove("startup");
    let mut odd = bind("roles");
    odd["data"]["origin"] = json!("someone");
    let mut declared = bind("roles");
    declared["data"]["startup"] =
        json!({"origin": "repo", "name": "big", "modelProfiles": profiles()["big"]});
    let small = json!({"kind": "inherited", "profile": "small", "origin": "global"});
    for entry in [unknown, odd, declared.clone()] {
        let file = conversation(&folder, &[entry]);
        let session = ["--session", file.to_str().unwrap()];
        let mut pi = folder.start_with(&session);
        let done = json!({"status": "cleared", "changed": true, "binding": small});
        assert_eq!(clear(&mut pi), done);
        assert_eq!(records(&file).pop().unwrap(), json!({"kind": "clear"}));
        assert_eq!(clear(&mut pi)["status"], "unchanged");
        pi.finish();
        let mut pi = folder.start_with(&session);
        assert_eq!(binding(&mut pi), small);
    }
    let trusted = json!({folder.work.to_str().unwrap(): true});
    folder.gentle_shell("trust.json", &trusted.to_string());
    let file = conversation(&folder, &[declared]);
    let mut pi = folder.start_with(&["--session", file.to_str().unwrap()]);
    let repo = json!({"kind": "inherited", "profile": "big", "origin": "repo"});
    assert_eq!(clear(&mut pi)["binding"], repo);
}

/// A model that isn't offered leaves the one there is, and says why.
#[test]
fn a_model_that_is_refused_leaves_the_one_there_is() {
    let folder = session("claude", &[]);
    let refusal = json!({"say": {"type": "control_response", "response":
        {"subtype": "error", "request_id": "$m/request_id", "error": "no such model"}}});
    let mut steps = answers("Hello");
    steps.extend([want_control("set_model", "m"), refusal]);
    folder.script(0, &steps);
    folder.script(2, &answers("Hello again"));
    has_profiles(
        &folder,
        "plain",
        json!({"plain": {}, "nope": {"orchestrator": {"model": "claude-code/nope", "thinking": "max"}}}),
    );
    let mut pi = folder.start();
    say(&mut pi, "hi");
    let note = "\nThis session could not switch to claude-code/nope: no such model.";
    assert_eq!(apply(&mut pi, "nope"), applied("nope", note));
    let state = pi.get(json!({"type": "get_state"}));
    assert_eq!(state["model"]["id"], "claude-big-9");

    // Nor does it come back when the conversation goes on later.
    let file = pi.file();
    pi.finish();
    let mut pi = folder.start_with(&["--session", file.to_str().unwrap()]);
    say(&mut pi, "again");
    let args = folder.read("args");
    assert!(args.contains("--resume\n"), "{args}");
    assert!(args.contains("--model\nclaude-big-9\n"), "{args}");
    assert!(!args.contains("max"), "{args}");
}

/// A model without efforts has none to keep, nor to be asked for later.
#[test]
fn an_effort_that_the_model_doesnt_have_is_not_asked_of_antigravity() {
    let folder = with_agy();
    let error = json!({"code": -32602, "message": "Unknown model ID: nope"});
    let refuses = [
        json!({"want": {"params": {"value": "nope"}}, "as": "bad"}),
        json!({"say": {"jsonrpc": "2.0", "id": "$bad/id", "error": error}}),
    ];
    let mut steps = refuses.to_vec();
    steps.extend(refuses);
    let turn = [
        crate::agy::want_prompt("p"),
        crate::agy::done("p", "end_turn"),
    ];
    folder.script(2, &turn);
    steps.extend(turn);
    folder.script(1, &steps);
    let nope = |thinking: Value| {
        let mut nope = json!({"model": "antigravity/nope"});
        if !thinking.is_null() {
            nope["thinking"] = thinking;
        }
        json!({"orchestrator": nope})
    };
    let given = json!({"plain": {}, "nope": nope(Value::Null), "hard": nope(json!("high"))});
    has_profiles(&folder, "plain", given);
    let mut pi = folder.start();
    pi.get(json!({"type": "set_model", "provider": "antigravity", "modelId": "solo"}));
    let efforts = |file: &Path| {
        let mut entries = entries(file);
        entries.retain(|entry| entry["type"] == "thinking_level_change");
        entries.len()
    };
    apply(&mut pi, "nope");
    apply(&mut pi, "hard");
    say(&mut pi, "hi");
    let file = pi.file();
    // Only the second said one, which doesn't count.
    assert_eq!(efforts(&file), 1);
    pi.finish();
    let before = folder.sent("session/set_config_option").len();
    let mut pi = folder.start_with(&["--session", file.to_str().unwrap()]);
    let state = pi.get(json!({"type": "get_state"}));
    assert_eq!(state["model"]["id"], "solo");
    // The first message goes once it is as it was.
    say(&mut pi, "again");
    let sent = folder.sent("session/set_config_option");
    let asked: Vec<_> = sent[before..].iter().map(|it| &it["configId"]).collect();
    assert!(!asked.iter().any(|it| **it == "thought_level"), "{asked:?}");
}

/// Gentle Shell chose it, and another agent goes on.
#[test]
fn the_profile_of_gentle_shell_goes_on_in_the_others() {
    let (folder, child) = with_child();
    let own = json!({"type": "model_change", "provider": "claude-code",
        "modelId": "claude-big-9"});
    let file = conversation(&folder, &[own.clone(), bind("small")]);
    let mut pi = folder.start_with(&["--wait-ms", LONG, "--session", file.to_str().unwrap()]);
    let is = json!({"kind": "explicit", "profile": "small", "origin": "session"});
    assert_eq!(binding(&mut pi), is);
    let args = folder.read("args");
    assert!(args.contains("--model\nclaude-small-9\n"), "{args}");
    assert!(args.contains("--effort\nlow\n"), "{args}");
    assert_eq!(worker(&folder, &mut pi, &child), "worker-small");
    pi.finish();
    // A model chosen after it counts.
    let file = conversation(&folder, &[bind("small"), own]);
    let mut pi = folder.start_with(&["--session", file.to_str().unwrap()]);
    assert_eq!(binding(&mut pi), is);
    let args = folder.read("args");
    assert!(args.contains("--model\nclaude-big-9\n"), "{args}");
    pi.finish();
    // One nobody can read is never taken for none.
    let mut odd = bind("small");
    odd["data"]["origin"] = json!("someone");
    let mut newer = bind("small");
    newer["customType"] = json!("gentle-pi.session-profile/v2");
    for entry in [odd, newer] {
        let file = conversation(&folder, &[bind("big"), entry]);
        let mut pi = folder.start_with(&["--wait-ms", LONG, "--session", file.to_str().unwrap()]);
        let answer = pi.desktop("get_profile_binding", json!({}));
        assert_eq!(answer["error"]["code"], "profiles_unavailable", "{answer}");
        let mut mcp = Mcp::of(&folder, &mut pi);
        let (said, failed) = mcp.run("run_agent", json!({"role": "worker", "task": "x"}));
        assert!(failed && said.contains("this session's profile"), "{said}");
    }

    let folder = with_agy();
    let file = conversation(&folder, &[bind("gemini")]);
    let mut pi = folder.start_with(&["--session", file.to_str().unwrap()]);
    assert_eq!(binding(&mut pi)["profile"], "gemini");
    let state = pi.get(json!({"type": "get_state"}));
    assert_eq!(state["model"]["id"], "claude-small");
}
