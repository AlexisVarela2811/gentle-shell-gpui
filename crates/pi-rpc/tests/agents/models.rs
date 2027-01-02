//! `agent-rpc claude|agy --models`: what each offers, without a session.

use std::path::Path;

use serde_json::{Value, json};

use crate::harness::harness;
use crate::stand_in::*;

/// Every file and folder in `dir`, by its path from it.
fn tree(dir: &Path) -> Vec<String> {
    let mut found = Vec::new();
    let mut folders = vec![dir.to_path_buf()];
    while let Some(folder) = folders.pop() {
        for entry in std::fs::read_dir(folder).unwrap() {
            let path = entry.unwrap().path();
            found.push(path.strip_prefix(dir).unwrap().display().to_string());
            if path.is_dir() {
                folders.push(path);
            }
        }
    }
    found.sort();
    found
}

/// The command in `folder`'s project: its code, stdout and stderr.
fn list(folder: &Folder, agent: &str) -> (Option<i32>, String, String) {
    let program = std::env::current_exe().unwrap();
    let mut command = std::process::Command::new(program);
    command
        .args(["agent-rpc", agent, "--models", "--harness"])
        .arg(folder.dir.join("harness"))
        .arg("--program")
        .arg(folder.program())
        .current_dir(&folder.work)
        // A run from inside a Gentle Shell session on Claude inherits it.
        .env_remove("CLAUDE_CODE_ENABLE_TODO_TOOLS")
        .envs(folder.env());
    let out = command.output().unwrap();
    let text = |bytes: Vec<u8>| String::from_utf8(bytes).unwrap();
    (out.status.code(), text(out.stdout), text(out.stderr))
}

/// The one line it printed.
fn said(stdout: &str) -> Value {
    assert_eq!(stdout.lines().count(), 1, "{stdout:?}");
    serde_json::from_str(stdout).unwrap()
}

/// The folder it ran in is its own, new and gone; nothing was asked of the
/// model, and nothing is left in the project.
fn leaves_nothing(folder: &Folder) {
    assert_eq!(tree(&folder.work), Vec::<String>::new());
    assert_eq!(tree(&folder.dir.join("models")), Vec::<String>::new());
    assert!(!folder.dir.join("sessions").exists());
    let sent = folder.received();
    let prompts = |line: &&Value| line["type"] == "user" || line["method"] == "session/prompt";
    assert_eq!(sent.iter().find(prompts), None);
    assert!(folder.agent_ends(1));
}

#[test]
fn claude_says_its_models_and_leaves_no_conversation() {
    let folder = Folder::of("claude");
    let (code, stdout, stderr) = list(&folder, "claude");
    assert_eq!((code, &*stderr), (Some(0), ""));
    let env = folder.read("env");
    assert!(!env.contains("CLAUDE_CODE_ENABLE_TODO_TOOLS"));
    assert!(env.contains("CLAUDE_CODE_DISABLE_AUTO_MEMORY=1\n"));
    let said: Value = serde_json::from_str(&stdout).unwrap();
    // As its session gives them.
    let mut pi = folder.start();
    let models = pi.get(json!({"type": "get_available_models"}));
    assert_eq!(said, models);
    assert_eq!(said["models"][0]["provider"], "claude-code");
    assert_eq!(said["models"][0]["name"], "Big 9");
    assert_eq!(pi.finish().0, Some(0));
    let args = folder.read("args-1");
    let args: Vec<_> = args.lines().collect();
    assert!(args.contains(&"--no-session-persistence"));
    assert!(!args.contains(&"--settings"), "it has no hooks");
    assert!(!folder.dir.join("harness").exists(), "it needs none");
    let sources = args.iter().position(|arg| *arg == "--setting-sources");
    assert_eq!(args[sources.unwrap() + 1], "", "no settings of a project");
    let ran_in = args.iter().position(|arg| *arg == "--add-dir").unwrap();
    assert!(args[ran_in + 1].starts_with(folder.dir.join("models").to_str().unwrap()));
    leaves_nothing(&folder);
}

/// `session/new` is the only way to ask agy, which keeps that conversation:
/// what it wrote of it goes, and the user's stay.
#[test]
fn antigravity_says_its_models_and_what_it_wrote_goes() {
    let folder = Folder::of("agy");
    let (root, out) = harness(&folder);
    std::fs::create_dir_all(out.join("gemini")).unwrap();
    let data = Path::new(&root).join("antigravity");
    for id in ["s-1", "s-10"] {
        let brain = data.join("brain").join(id).join("scratch");
        std::fs::create_dir_all(brain).unwrap();
        std::fs::create_dir_all(data.join("conversations")).unwrap();
        for end in ["db", "db-wal"] {
            let file = data.join("conversations").join(format!("{id}.{end}"));
            std::fs::write(file, "").unwrap();
        }
    }
    let (code, stdout, stderr) = list(&folder, "agy");
    assert_eq!((code, &*stderr), (Some(0), ""));
    let said: Value = serde_json::from_str(&stdout).unwrap();
    let models = said["models"].as_array().unwrap();
    let ids: Vec<_> = models.iter().map(|m| m["id"].as_str().unwrap()).collect();
    assert_eq!(ids, ["gemini-big", "claude-small", "solo"]);
    assert_eq!(models[0]["provider"], "antigravity");
    assert_eq!(models[0]["name"], "The gemini-big");
    // The folders of its sessions, where its login can be.
    let gemini = out.join("gemini").display().to_string();
    let args = folder.read("args");
    let args: Vec<_> = args.lines().collect();
    let app_data = "../../../../antigravity";
    let folders = ["acp", "--gemini-dir", &gemini, "--app-data-dir", app_data];
    assert_eq!(args, folders);
    let sent = folder.received();
    let new = sent.iter().find(|line| line["method"] == "session/new");
    let params = &new.unwrap()["params"];
    let own = folder.dir.join("models").display().to_string();
    assert!(params["cwd"].as_str().unwrap().starts_with(&own));
    assert_eq!(params["mcpServers"], json!([]));
    let kept = tree(&data);
    assert!(
        !kept
            .iter()
            .any(|path| path.contains("s-1.") || path.ends_with("s-1"))
    );
    assert_eq!(kept.iter().filter(|path| path.contains("s-10")).count(), 4);
    leaves_nothing(&folder);
}

/// Its settings are never read, so there is nothing to ask the user.
#[test]
fn a_folder_nobody_trusts_does_not_matter() {
    for (agent, settings) in [("claude", ".claude"), ("agy", ".agents")] {
        let folder = Folder::of(agent);
        harness(&folder);
        let dir = folder.work.join(settings);
        std::fs::create_dir_all(&dir).unwrap();
        for file in ["settings.json", "hooks.json", "mcp_config.json"] {
            std::fs::write(dir.join(file), r#"{"hooks":{"x":[]}}"#).unwrap();
        }
        let (code, stdout, stderr) = list(&folder, agent);
        assert_eq!((code, &*stderr), (Some(0), ""), "{agent}");
        assert_eq!(stdout.lines().count(), 1, "{stdout}");
    }
}

#[test]
fn one_that_is_not_signed_in_says_so_and_lists_nothing() {
    let folder = Folder::of("claude");
    std::fs::write(folder.dir.join("signed-out"), "").unwrap();
    let (code, stdout, stderr) = list(&folder, "claude");
    let reason = "Claude isn't signed in. Sign in, then send your message again.";
    // The command is for the apps from before S21, which show it.
    let refused = json!({"error": reason, "signIn": true, "command": "claude auth login"});
    assert_eq!((code, said(&stdout)), (Some(1), refused));
    assert_eq!(stderr, format!("agent-rpc: {reason}\n"));
    assert_eq!(tree(&folder.dir.join("models")), Vec::<String>::new());

    let folder = Folder::of("agy");
    let (_, out) = harness(&folder);
    let refused = json!({"jsonrpc": "2.0", "id": "$open/id",
        "error": {"code": -32000, "message": "Authentication required"}});
    folder.script(
        1,
        &[
            json!("by hand"),
            json!({"want": {"method": "initialize"}, "as": "start"}),
            json!({"say": {"jsonrpc": "2.0", "id": "$start/id", "result": {}}}),
            json!({"want": {"method": "session/new"}, "as": "open"}),
            json!({"say": refused}),
        ],
    );
    let (code, stdout, stderr) = list(&folder, "agy");
    assert_eq!(code, Some(1));
    // In its sessions' folders, not the ones that go, and from any folder: agy
    // takes the second one from the first.
    let command = format!(
        "agy acp --login --gemini-dir \"{}\" --app-data-dir \"../../../../antigravity\"",
        out.join("gemini").display()
    );
    let reason = "Antigravity isn't signed in. Sign in, then send your message again.";
    let refused = json!({"error": reason, "signIn": true, "command": command});
    assert_eq!(said(&stdout), refused);
    assert_eq!(stderr, format!("agent-rpc: {reason}\n"));
    assert_eq!(tree(&folder.dir.join("models")), Vec::<String>::new());
}

#[test]
fn one_that_ends_or_has_no_folder_says_why() {
    let folder = Folder::of("claude");
    folder.script(
        1,
        &[
            json!("by hand"),
            json!({"exit": 3, "stderr": "too old a system"}),
        ],
    );
    let (code, stdout, stderr) = list(&folder, "claude");
    let reason = json!({"error": "Claude ended: too old a system"});
    assert_eq!((code, said(&stdout)), (Some(1), reason));
    assert!(
        stderr.ends_with("agent-rpc: Claude ended: too old a system\n"),
        "{stderr}"
    );
    let args = json!(["claude", "--models"]).to_string();
    let (code, stderr) = Translator::spawn(&folder, &args).finish();
    assert_eq!(code, Some(2));
    assert_eq!(stderr.trim(), "agent-rpc: --harness ROOT is needed");
}
