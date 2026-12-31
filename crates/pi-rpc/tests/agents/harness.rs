//! `--harness`: the contained harness an agent starts with.

use std::path::PathBuf;

use serde_json::json;

use crate::children::{LONG, after, session, task};
use crate::claude::answers;
use crate::mcp::Mcp;
use crate::stand_in::*;

/// A harness folder with a version already made. The tests have no Gentle
/// Shell to make another with, so it is always the one from before.
pub fn harness(folder: &Folder) -> (String, PathBuf) {
    let root = folder.dir.join("harness");
    let out = root.join("versions").join("v1").join("out");
    std::fs::create_dir_all(&out).unwrap();
    std::fs::write(root.join("active"), "v1").unwrap();
    (root.display().to_string(), out)
}

fn args(folder: &Folder) -> Vec<String> {
    folder.read("args").lines().map(String::from).collect()
}

fn has_pair(args: &[String], name: &str, value: &str) -> bool {
    args.windows(2).any(|pair| pair == [name, value])
}

#[test]
fn both_agents_start_with_its_paths() {
    let folder = Folder::of("claude");
    let (root, out) = harness(&folder);
    let mut pi = folder.start_with(&["--harness", &root, "--settings", "/mine.json"]);
    pi.get(json!({"type": "get_available_models"}));
    let at = |path: &str| out.join("claude").join(path).display().to_string();
    let claude = args(&folder);
    assert!(has_pair(&claude, "--mcp-config", &at("mcp.json")));
    assert!(has_pair(&claude, "--plugin-dir", &at("plugin")));
    assert!(has_pair(
        &claude,
        "--append-system-prompt-file",
        &at("prompt.md")
    ));
    assert!(
        has_pair(&claude, "--settings", "/mine.json"),
        "given, it wins"
    );

    let folder = Folder::of("agy");
    let (root, out) = harness(&folder);
    let mut pi = folder.start_with(&["--harness", &root]);
    pi.get(json!({"type": "get_available_models"}));
    let agy = args(&folder);
    let gemini = out.join("gemini").display().to_string();
    assert!(has_pair(&agy, "--gemini-dir", &gemini));
    assert!(has_pair(&agy, "--app-data-dir", "../../../../antigravity"));

    let folder = Folder::of("agy");
    let (root, _) = harness(&folder);
    let mut pi = folder.start_with(&["--harness", &root, "--gemini-dir", "/mine"]);
    pi.get(json!({"type": "get_available_models"}));
    assert_eq!(args(&folder), ["acp", "--gemini-dir", "/mine"]);
}

/// Without the hooks of Momentum, which are for who has the whole request.
#[test]
fn a_role_starts_with_its_own_settings() {
    // On Windows a path is absolute only with its drive.
    let mine = if cfg!(windows) {
        "C:/mine.json"
    } else {
        "/mine.json"
    };
    for (agent, given, expected) in [
        ("claude", None, "role-settings.json"),
        ("agy", None, "role-settings.json"),
        ("claude", Some(mine), mine),
    ] {
        let child = Folder::of("claude");
        child.script(0, &answers("Hi"));
        let folder = session(agent, &[&child]);
        let (root, out) = harness(&folder);
        let claude = out.join("claude");
        std::fs::create_dir_all(&claude).unwrap();
        let mut options = vec!["--wait-ms", LONG, "--harness", &root];
        options.extend(given.iter().flat_map(|file| ["--settings", file]));
        let mut pi = folder.start_with(&options);
        let mut mcp = Mcp::of(&folder, &mut pi);
        let mut run = || {
            let (said, failed) = mcp.run("run_agent", task("explorer", "x"));
            assert!(!failed, "{said}");
            args(&child)
        };
        // `join` leaves an absolute path as it is.
        let at = |name: &str| claude.join(name).display().to_string();
        let one_for_all = at(given.unwrap_or("settings.json"));
        // A harness without Momentum has one file for all.
        assert_eq!(after(&run(), "--settings"), Some(&*one_for_all), "{agent}");
        std::fs::write(claude.join("role-settings.json"), "{}").unwrap();
        assert_eq!(after(&run(), "--settings"), Some(&*at(expected)), "{agent}");
        if agent == "claude" {
            assert!(has_pair(&args(&folder), "--settings", &one_for_all));
        }
        let env = child.read("env");
        assert!(!env.contains("CLAUDE_CODE_ENABLE_TODO_TOOLS"));
        assert!(env.contains("CLAUDE_CODE_DISABLE_AUTO_MEMORY=1\n"));
    }
}

/// The user talks with a session; a role would be one more in Engram.
#[test]
fn only_a_session_has_engrams_plugin_and_finds_engram() {
    let child = Folder::of("claude");
    child.script(0, &answers("Hi"));
    let mut folder = session("claude", &[&child]);
    let (root, out) = harness(&folder);
    let claude = out.join("claude");
    let plugin = claude.join("engram");
    std::fs::create_dir_all(&plugin).unwrap();
    std::fs::write(claude.join("role-settings.json"), "{}").unwrap();
    let name = format!("engram{}", std::env::consts::EXE_SUFFIX);
    let engram = folder.dir.join("its own").join(&name);
    let mcp = json!({"mcpServers": {"engram": {"command": engram, "args": ["mcp"]}}});
    std::fs::write(claude.join("mcp.json"), mcp.to_string()).unwrap();
    let there = folder.dir.join("there");
    std::fs::create_dir(&there).unwrap();
    // The role's Claude first, and none of this computer's Engram.
    let given = [child.dir.clone(), there.clone()];
    let joined = std::env::join_paths(&given).unwrap();
    folder.vars.push(("PATH", joined));

    let path = |folder: &Folder| {
        let env = folder.read("env");
        let mut lines = env.lines();
        let path = lines.find_map(|line| {
            let (name, value) = line.split_once('=')?;
            name.eq_ignore_ascii_case("PATH").then(|| value.to_owned())
        });
        std::env::split_paths(&path.unwrap()).collect::<Vec<_>>()
    };
    let options = ["--wait-ms", LONG, "--harness", &root];
    let mut pi = folder.start_with(&options);
    let mut mcp = Mcp::of(&folder, &mut pi);
    let own = claude.join("plugin").display().to_string();
    let plugin = plugin.display().to_string();
    assert!(has_pair(&args(&folder), "--plugin-dir", &own));
    assert!(has_pair(&args(&folder), "--plugin-dir", &plugin));
    let its = engram.parent().unwrap().to_path_buf();
    assert_eq!(path(&folder), [&given[..], &[its]].concat());

    let (said, failed) = mcp.run("run_agent", task("explorer", "x"));
    assert!(!failed, "{said}");
    assert!(has_pair(&args(&child), "--plugin-dir", &own));
    assert!(!args(&child).contains(&plugin));
    drop(mcp);
    pi.finish();

    // One that is there stays the one.
    std::fs::copy(folder.program(), there.join(name)).unwrap();
    let mut pi = folder.start_with(&options);
    pi.get(json!({"type": "get_available_models"}));
    assert_eq!(path(&folder), given);
}

#[test]
fn the_session_shows_while_it_is_made() {
    let folder = Folder::of("claude");
    let (root, _) = harness(&folder);
    // Another process is making it.
    let lock = folder.dir.join("harness").join("lock");
    let lock = std::fs::File::create(lock).unwrap();
    lock.lock().unwrap();
    let mut pi = folder.start_with(&["--harness", &root]);
    let state = pi.get(json!({"type": "get_state"}));
    assert_eq!(state["isStreaming"], false);
    let messages = pi.get(json!({"type": "get_messages"}));
    assert_eq!(messages, json!({"messages": []}));
    assert!(!folder.dir.join("starts").exists());
    drop(lock);
    let models = pi.get(json!({"type": "get_available_models"}));
    assert_eq!(models["models"].as_array().unwrap().len(), 2);
}

/// So that no other process removes it.
#[test]
fn a_session_holds_its_version_until_it_ends() {
    let folder = Folder::of("claude");
    let (root, out) = harness(&folder);
    let mut pi = folder.start_with(&["--harness", &root]);
    pi.get(json!({"type": "get_available_models"}));
    // It opens its options again.
    pi.get(json!({"type": "new_session"}));
    let held = std::fs::File::open(out.with_file_name("in-use")).unwrap();
    assert!(held.try_lock().is_err());
    pi.finish();
    assert!(soon(|| held.try_lock().is_ok()));
}

#[test]
fn a_harness_from_before_is_said() {
    let folder = Folder::of("claude");
    let (root, _) = harness(&folder);
    let mut pi = folder.start_with(&["--harness", &root]);
    let notice = pi.until(json!({"method": "notify"}));
    assert_eq!(notice["notifyType"], "warning");
    let message = notice["message"].as_str().unwrap();
    let start = "The harness couldn't be updated, so this session uses the version from before: ";
    assert!(message.starts_with(start), "{message}");
    assert!(message.len() > start.len());
}

#[test]
fn without_any_it_ends_with_the_reason() {
    for agent in ["claude", "agy"] {
        let folder = Folder::of(agent);
        let root = folder.dir.join("harness").display().to_string();
        let (code, stderr) = folder.start_with(&["--harness", &root]).exit();
        assert_eq!(code, Some(1));
        let reason = stderr.trim().strip_prefix("agent-rpc: ");
        assert!(reason.is_some_and(|reason| !reason.is_empty()), "{stderr}");
        assert!(!folder.dir.join("starts").exists());
    }
}
