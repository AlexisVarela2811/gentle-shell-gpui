//! What the user's active profile decides about the roles of `run_agent`.

use std::path::{Path, PathBuf};
use std::process::Command;

use serde_json::{Value, json};

use crate::agy::{self, with_agy};
use crate::children::*;
use crate::claude::answers;
use crate::harness::harness;
use crate::mcp::Mcp;
use crate::stand_in::*;

fn write(file: &Path, text: &str) {
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(file, text).unwrap();
}

fn store(folder: &Folder) -> PathBuf {
    folder.dir.join("gentle-ai").join("profiles.json")
}

/// The user's profiles, as Gentle Shell keeps them.
pub fn has_profiles(folder: &Folder, active: &str, profiles: Value) {
    let file = json!({"kind": "gentle-pi.agent_model_profiles", "version": 1,
        "active": active, "profiles": profiles});
    write(&store(folder), &file.to_string());
}

fn pin(file: &Path, profile: &str) {
    let pin = json!({"kind": "gentle-pi.agent_model_profile_pin", "version": 1,
        "profile": profile});
    write(file, &pin.to_string());
}

fn declaration(root: &Path) -> PathBuf {
    root.join(".pi").join("gentle-ai").join("profile.json")
}

fn git_init(dir: &Path) {
    let mut git = Command::new("git");
    for name in [
        "GIT_DIR",
        "GIT_WORK_TREE",
        "GIT_COMMON_DIR",
        "GIT_INDEX_FILE",
    ] {
        git.env_remove(name);
    }
    let made = git.args(["init", "-q"]).arg(dir).status().unwrap();
    assert!(made.success());
}

/// The model and effort claude starts with for `ask`.
fn chosen(mcp: &mut Mcp, child: &Folder, ask: Value) -> (Option<String>, Option<String>) {
    let (said, failed) = mcp.run("run_agent", ask);
    assert!(!failed, "{said}");
    let got = args(child, child.starts());
    let of = |name| after(&got, name).map(String::from);
    (of("--model"), of("--effort"))
}

#[test]
fn the_profile_goes_after_the_caller_and_before_the_definition() {
    let child = Folder::of("claude");
    child.script(0, &answers("Hi"));
    let folder = session("claude", &[&child]);
    let own = "model: claude-code/defined\nthinking: high\ntools: read";
    for name in ["keeper", "half", "other"] {
        role(&folder, name, own);
    }
    role(&folder, "orchestrator", "tools: read");
    has_profiles(
        &folder,
        "work",
        json!({"work": {
            "orchestrator": {"model": "openai/gpt"},
            "keeper": {"model": "claude-code/profiled", "thinking": "max"},
            "half": {"thinking": "low"},
        }}),
    );
    let before = std::fs::read(store(&folder)).unwrap();
    let mut pi = folder.start_with(&["--wait-ms", LONG]);
    let mut mcp = Mcp::of(&folder, &mut pi);
    while pi.get(json!({"type": "get_state"}))["model"]["id"] != "claude-big-9" {}
    let mut with = |mut ask: Value, model: &str, effort: Option<&str>| {
        ask["task"] = json!("x");
        let got = chosen(&mut mcp, &child, ask);
        assert_eq!((got.0.as_deref(), got.1.as_deref()), (Some(model), effort));
    };
    with(json!({"role": "keeper"}), "profiled", Some("max"));
    let asked = json!({"role": "keeper", "model": "claude-code/asked"});
    with(asked, "asked", Some("max"));
    // Only who runs it was asked: its model of that provider stays.
    let asked = json!({"role": "keeper", "provider": "claude-code"});
    with(asked, "profiled", Some("max"));
    // What the profile doesn't say is the definition's.
    with(json!({"role": "half"}), "defined", Some("low"));
    with(json!({"role": "other"}), "defined", Some("high"));
    // That one is the session itself, not a role of this name.
    with(json!({"role": "orchestrator"}), "claude-big-9", None);
    assert_eq!(std::fs::read(store(&folder)).unwrap(), before);
}

#[test]
fn each_provider_of_the_profile_runs_in_its_program() {
    let (claude, agy) = (Folder::of("claude"), with_agy());
    let shell = Folder::of("gentle-shell");
    claude.script(0, &answers("Claude's"));
    agy.script(0, &agy::answers("Antigravity's"));
    let mut steps = takes_the_prompt().to_vec();
    steps.extend(gentle_shell_says(json!("Gentle Shell's")));
    shell.script(0, &steps);
    let mut folder = session("claude", &[&claude, &agy]);
    let program = shell.program().into();
    folder.vars.push(("GENTLE_SHELL_BIN", program));
    for name in ["one", "two", "three"] {
        role(&folder, name, "tools: read");
    }
    has_profiles(
        &folder,
        "mixed",
        json!({"mixed": {
            "one": {"model": "claude-code/claude-small-9"},
            "two": {"model": "antigravity/claude-small"},
            // One of the user's sign-ins in Gentle Shell, as always.
            "three": {"model": "anthropic/opus", "thinking": "high"},
        }}),
    );
    let (root, _) = harness(&folder);
    let mut pi = folder.start_with(&["--wait-ms", LONG, "--harness", &root]);
    let mut mcp = Mcp::of(&folder, &mut pi);
    for (role, said) in [
        ("one", "Claude's"),
        ("two", "Antigravity's"),
        ("three", "Gentle Shell's"),
    ] {
        let (got, _) = mcp.run("run_agent", json!({"role": role, "task": "x"}));
        assert!(got.ends_with(said), "{got}");
    }
    assert_eq!([&claude, &agy, &shell].map(|child| child.starts()), [1; 3]);
    assert_eq!(
        after(&args(&shell, 1), "--model"),
        Some("anthropic/opus:high")
    );
}

/// Gentle Shell's order: the clone's, the repository's, the user's. What a
/// project declares says which programs run, so it needs the user's trust; its
/// roles are never freer for it. Each session keeps the one it began with.
#[test]
fn the_closest_profile_counts() {
    let child = Folder::of("claude");
    child.script(0, &answers("Hi"));
    let mut folder = session("claude", &[&child]);
    let model = |model: &str| json!({"worker": {"model": format!("claude-code/{model}")}});
    has_profiles(
        &folder,
        "global",
        json!({"global": model("global"), "team": model("team"), "mine": model("mine")}),
    );
    let root = folder.work.clone();
    folder.work = root.join("deep").join("inside");
    std::fs::create_dir_all(&folder.work).unwrap();
    let is = |expected: &str| {
        let mut pi = folder.start_with(&["--wait-ms", LONG]);
        let mut mcp = Mcp::of(&folder, &mut pi);
        let got = chosen(&mut mcp, &child, json!({"role": "worker", "task": "x"}));
        assert_eq!(got.0.as_deref(), Some(expected));
        let mode = args(&child, child.starts());
        assert_eq!(after(&mode, "--permission-mode"), Some("default"));
    };
    is("global");
    let trusts = |yes: bool| {
        let folders = json!({root.to_str().unwrap(): yes});
        folder.gentle_shell("trust.json", &folders.to_string());
    };
    // No repository: the folder itself.
    pin(&declaration(&folder.work), "team");
    is("global");
    trusts(true);
    is("team");
    git_init(&root);
    is("global");
    pin(&declaration(&root), "team");
    is("team");
    trusts(false);
    is("global");
    trusts(true);
    let clone = root.join(".git").join("gentle-ai").join("profile-pin.json");
    pin(&clone, "mine");
    is("mine");
    // One that names no profile of the user's is skipped, as there.
    pin(&clone, "gone");
    is("team");
}

#[test]
fn a_file_it_cannot_read_is_the_reason_and_nothing_starts() {
    let child = Folder::of("claude");
    child.script(0, &answers("Hi"));
    let folder = session("claude", &[&child]);
    git_init(&folder.work);
    let trusted = json!({folder.work.to_str().unwrap(): true});
    folder.gentle_shell("trust.json", &trusted.to_string());
    let run = |ask: Value| {
        let mut pi = folder.start_with(&["--wait-ms", LONG]);
        Mcp::of(&folder, &mut pi).run("run_agent", ask)
    };
    let refused = |file: &Path, why: &str| {
        let ask = json!({"role": "worker", "task": "x", "provider": "claude-code", "model": "m"});
        let (said, failed) = run(ask);
        let start = "The agent wasn't started, because the user's profile can't be used: ";
        assert!(failed && said.starts_with(start), "{said}");
        assert!(said.contains(&file.display().to_string()), "{said}");
        assert!(said.contains(why), "{said}");
    };
    let file = store(&folder);
    let unread = "it is damaged, or of a newer version";
    for text in [
        "{not json",
        r#"{"kind": "gentle-pi.agent_model_profiles", "version": 2, "profiles": {}}"#,
    ] {
        write(&file, text);
        refused(&file, unread);
    }
    has_profiles(&folder, "gone", json!({"work": {}}));
    refused(&file, "\"gone\"");
    let level = json!({"thinking": "enormous"});
    has_profiles(&folder, "work", json!({"work": {"worker": level}}));
    refused(&file, "\"worker\"");

    has_profiles(&folder, "work", json!({"work": {}, "team": {}}));
    let declared = declaration(&folder.work);
    write(&declared, "[]");
    refused(&declared, unread);
    // A project may be anyone's: no more of it is read than a pin has.
    pin(&declared, "team");
    let long = std::fs::read_to_string(&declared).unwrap() + &" ".repeat(64 * 1024);
    write(&declared, &long);
    refused(&declared, unread);
    #[cfg(unix)]
    {
        std::fs::remove_file(&declared).unwrap();
        std::os::unix::fs::symlink("/dev/zero", &declared).unwrap();
        refused(&declared, unread);
    }
    // One that doesn't count can't be in the way.
    let clone = folder.work.join(".git").join("gentle-ai");
    pin(&clone.join("profile-pin.json"), "team");
    assert_eq!(child.starts(), 0);
    let (said, failed) = run(task("worker", "x"));
    assert!(!failed, "{said}");
    // Without git nobody knows whether the clone has a pin.
    write(&folder.work.join(".git").join("config"), "[damaged");
    let (said, failed) = run(task("worker", "x"));
    assert!(failed && said.contains("git can't tell"), "{said}");
}

#[test]
fn the_tool_says_who_runs_each_role() {
    let folder = session("claude", &[]);
    role(&folder, "keeper", "description: Keeps");
    role(&folder, "own", "model: openai/gpt\nthinking: low");
    has_profiles(
        &folder,
        "work",
        json!({"work": {
            "explorer": {"model": "antigravity/gemini-9", "thinking": "high"},
            "keeper": {"model": "claude-code/claude-small-9"},
        }}),
    );
    let about = || {
        let mut pi = folder.start();
        let mut mcp = Mcp::of(&folder, &mut pi);
        let id = mcp.ask("tools/list", json!({}));
        let tools = mcp.answer(id)["result"]["tools"].take();
        tools[0]["description"].as_str().unwrap().to_string()
    };
    let said = about();
    let roles = "The user's profile \"work\" says who runs some of them. The roles:\n\
        - explorer (antigravity/gemini-9, high): \n\
        - keeper (claude-code/claude-small-9): Keeps\n\
        - own (openai/gpt, low): \n- worker (claude-code): ";
    assert!(said.ends_with(roles), "{said}");
    let own = "One that claude-code runs can also be a subagent of your own.";
    assert!(said.contains(own), "{said}");
    write(&store(&folder), "{");
    let said = about();
    assert!(
        said.contains("The user's profile can't be used: "),
        "{said}"
    );
}

/// One whose definition gives it every tool can't lose some: it doesn't start
/// as if the user had taken nothing.
#[test]
fn a_role_with_every_tool_does_not_start_once_the_user_takes_some() {
    let child = Folder::of("claude");
    child.script(0, &answers("Hi"));
    let folder = session("claude", &[&child]);
    role(&folder, "every", "description: x");
    let tools = store(&folder).with_file_name("tools.json");
    let mut pi = folder.start_with(&["--wait-ms", LONG]);
    let mut mcp = Mcp::of(&folder, &mut pi);
    write(&tools, r#"{"every": {"remove": ["bash", "write"]}}"#);
    let (said, failed) = mcp.run("run_agent", task("every", "x"));
    assert!(
        failed && said.contains("takes bash, write from it"),
        "{said}"
    );
    assert_eq!(child.starts(), 0);
    write(&tools, "{}");
    let (said, failed) = mcp.run("run_agent", task("every", "x"));
    assert!(!failed, "{said}");
}

/// Before 2.31 git takes no `--path-format`: it writes it back, and the folder
/// from where it is.
#[test]
fn an_older_git_finds_the_clones_pin() {
    let (child, git) = (Folder::of("claude"), Folder::of("git"));
    child.script(0, &answers("Hi"));
    let mut folder = session("claude", &[&git, &child]);
    has_profiles(
        &folder,
        "work",
        json!({"work": {}, "mine": {"worker": {"model": "claude-code/mine"}}}),
    );
    let root = folder.work.clone();
    git_init(&root);
    folder.work = root.join("deep").join("inside");
    std::fs::create_dir_all(&folder.work).unwrap();
    let clone = root.join(".git").join("gentle-ai").join("profile-pin.json");
    pin(&clone, "mine");
    let mut pi = folder.start_with(&["--wait-ms", LONG]);
    let mut mcp = Mcp::of(&folder, &mut pi);
    let got = chosen(&mut mcp, &child, json!({"role": "worker", "task": "x"}));
    assert_eq!(got.0.as_deref(), Some("mine"));
}
