//! A project's own settings load only in a folder the user trusts. Claude
//! starts without them otherwise; Antigravity can't, so it doesn't start.

use std::path::Path;

use serde_json::{Value, json};

use crate::agy::{answers, want_prompt, with_agy};
use crate::stand_in::*;

const TRUST: &str = "Trust";
const DO_NOT: &str = "Don't trust";
const LEFT_OUT: &str =
    "This project's own Claude settings were left out: the folder isn't trusted.";

/// A stand-in claude in a project with a settings file.
fn with_settings() -> Folder {
    let folder = Folder::of("claude");
    put(&folder.work.join(".claude").join("settings.json"));
    folder
}

fn put(file: &Path) {
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(file, "{}").unwrap();
}

impl Folder {
    fn started(&self) -> bool {
        self.dir.join("starts").exists()
    }

    /// The answers remembered; none without a file.
    fn remembered(&self) -> Option<Value> {
        let text = std::fs::read_to_string(self.dir.join("trusted-folders.json"));
        text.ok().map(|text| serde_json::from_str(&text).unwrap())
    }

    /// Pi's file, with `folders` and what it says of each.
    fn pi_says(&self, folders: &[(&Path, Value)]) {
        let folders = folders.iter();
        let folders = folders.map(|(path, says)| (path.to_str().unwrap().to_string(), says));
        let folders: serde_json::Map<_, _> = folders.map(|(k, v)| (k, v.clone())).collect();
        self.gentle_shell("trust.json", &Value::from(folders).to_string());
    }

    /// Whether claude started last with the project's settings, by its exact
    /// arguments.
    fn loaded(&self) -> bool {
        let args = self.read("args");
        let env = self.read("env");
        let instructions = env.contains("CLAUDE_CODE_ADDITIONAL_DIRECTORIES_CLAUDE_MD=1\n");
        if args.contains("--setting-sources\nproject,local\n--strict-mcp-config\n") {
            assert!(!args.contains("--add-dir") && !instructions, "{args}");
            return true;
        }
        let work = self.work.display();
        // None of them, but its CLAUDE.md.
        let without = format!("--setting-sources\n\n--add-dir\n{work}\n--strict-mcp-config\n");
        assert!(args.contains(&without) && instructions, "{args}");
        assert!(!args.contains("project,local"));
        false
    }
}

/// Waits until claude runs.
fn ready(pi: &mut Translator) {
    pi.get(json!({"type": "get_available_models"}));
}

fn questions(pi: &Translator) -> usize {
    let shown = pi.all("extension_ui_request").into_iter();
    shown.filter(|record| record["method"] == "select").count()
}

fn notices(pi: &Translator) -> Vec<&str> {
    let shown = pi.all("extension_ui_request").into_iter();
    let notices = shown.filter(|record| record["method"] == "notify");
    notices
        .map(|record| {
            assert_eq!(record["notifyType"], "info");
            record["message"].as_str().unwrap()
        })
        .collect()
}

/// Starts it, and says whether it asked (dismissing it) and loaded.
fn outcome(folder: &Folder) -> (bool, bool) {
    let mut pi = folder.start();
    pi.send(json!({"type": "get_available_models", "id": "models"}));
    let mut asked = false;
    loop {
        let record = pi.until(json!({}));
        if record["method"] == "select" {
            assert!(!asked, "asked twice");
            asked = true;
            pi.send(json!({"type": "extension_ui_response", "id": record["id"],
                "cancelled": true}));
        }
        if record["id"] == "models" {
            return (asked, folder.loaded());
        }
    }
}

#[test]
fn it_asks_before_claude_starts_and_remembers_a_yes() {
    let folder = with_settings();
    let mut pi = folder.start();
    let question = pi.until(json!({"method": "select"}));
    let title = question["title"].as_str().unwrap();
    assert!(title.contains("Claude settings"), "{title}");
    assert!(title.contains("can run commands on this computer"));
    assert!(title.contains(folder.work.to_str().unwrap()));
    assert_eq!(question["options"], json!([TRUST, DO_NOT]));
    // Meanwhile the session shows, and what is sent waits.
    pi.send(json!({"type": "prompt", "message": "hello", "id": "early"}));
    assert_eq!(pi.get(json!({"type": "get_state"}))["isStreaming"], false);
    let messages = pi.get(json!({"type": "get_messages"}));
    assert_eq!(messages, json!({"messages": []}));
    assert!(!folder.started());
    assert_eq!(folder.remembered(), None);
    pi.send(json!({"type": "extension_ui_response", "id": question["id"], "value": TRUST}));
    let taken = pi.until(json!({"type": "response", "id": "early"}));
    assert_eq!(taken["data"]["disposition"], "started");
    // The end would kill a claude that didn't read it yet.
    let has_it = || folder.received().iter().any(|line| line["type"] == "user");
    assert!(soon(has_it));
    assert_eq!(pi.finish().0, Some(0));
    let sent = folder.received().into_iter();
    let sent: Vec<_> = sent.filter(|line| line["type"] == "user").collect();
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0]["message"]["content"], "hello");
    assert!(folder.loaded());
    let work = folder.work.to_str().unwrap();
    assert_eq!(folder.remembered(), Some(json!({work: true})));
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let file = folder.dir.join("trusted-folders.json");
        let mode = std::fs::metadata(file).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
    }

    let mut pi = folder.start();
    ready(&mut pi);
    assert_eq!(questions(&pi), 0);
    assert!(notices(&pi).is_empty());
    assert!(folder.loaded());
}

#[test]
fn a_no_is_remembered_and_said() {
    let folder = with_settings();
    let mut pi = folder.start();
    pi.dialog(json!({"value": DO_NOT}));
    ready(&mut pi);
    assert!(!folder.loaded());
    assert_eq!(notices(&pi), [LEFT_OUT]);
    let work = folder.work.to_str().unwrap();
    assert_eq!(folder.remembered(), Some(json!({work: false})));
    pi.finish();

    let mut pi = folder.start();
    ready(&mut pi);
    assert_eq!(questions(&pi), 0);
    assert_eq!(notices(&pi), [LEFT_OUT]);
    assert!(!folder.loaded());
}

#[test]
fn a_dismissed_question_is_a_no_for_this_time_only() {
    let folder = with_settings();
    let mut pi = folder.start();
    pi.dialog(json!({"cancelled": true}));
    ready(&mut pi);
    assert!(!folder.loaded());
    assert_eq!(notices(&pi), [LEFT_OUT]);
    assert_eq!(folder.remembered(), None);
    pi.finish();
    assert_eq!(outcome(&folder), (true, false), "it asks again");
}

#[test]
fn without_an_answer_nothing_starts() {
    let folder = with_settings();
    let mut pi = folder.start();
    pi.until(json!({"method": "select"}));
    assert_eq!(pi.finish().0, Some(0));
    assert!(!folder.started());
    assert_eq!(folder.remembered(), None);
}

#[test]
fn what_pi_trusts_is_not_asked() {
    let folder = with_settings();
    let (work, dir) = (&*folder.work, &*folder.dir);
    // As Windows also names it.
    let other_case = work.to_str().unwrap().to_uppercase();
    let windows = [(Path::new(&other_case), json!(true))];
    type Case<'a> = (&'a [(&'a Path, Value)], (bool, bool));
    let cases: [Case; 6] = [
        (&[(work, json!(true))], (false, true)),
        (&[(dir, json!(true))], (false, true)),
        (&[(dir, json!(true)), (work, json!(false))], (false, false)),
        (&[(dir, json!(false)), (work, json!(true))], (false, true)),
        (&[(dir, json!(true)), (work, json!(null))], (false, true)),
        (&windows, (!cfg!(windows), cfg!(windows))),
    ];
    for (says, expected) in cases {
        folder.pi_says(says);
        let before = folder.read("gentle-shell/trust.json");
        assert_eq!(outcome(&folder), expected, "{says:?}");
        assert_eq!(folder.read("gentle-shell/trust.json"), before);
    }
    assert_eq!(folder.remembered(), None);
}

#[test]
fn pis_default_decides_what_nobody_did() {
    let folder = with_settings();
    let default = |value: &str| {
        let settings = json!({"defaultProjectTrust": value}).to_string();
        folder.gentle_shell("settings.json", &settings);
    };
    default("always");
    assert_eq!(outcome(&folder), (false, true));
    default("never");
    assert_eq!(outcome(&folder), (false, false));
    default("ask");
    assert_eq!(outcome(&folder), (true, false));
    folder.gentle_shell("settings.json", "{\"defaultProjectTrust\": \"always\"");
    assert_eq!(outcome(&folder), (true, false), "damaged");
    default("always");
    folder.pi_says(&[(&folder.work, json!(false))]);
    assert_eq!(outcome(&folder), (false, false), "a decision goes first");
}

#[test]
fn a_damaged_file_trusts_nothing() {
    let folder = with_settings();
    let work = folder.work.to_str().unwrap();
    for text in [
        String::new(),
        "[]".into(),
        format!("{{{}: true", json!(work)),
        json!({work: "true"}).to_string(),
        json!({work: true, "/other": 1}).to_string(),
    ] {
        folder.gentle_shell("trust.json", &text);
        assert_eq!(outcome(&folder), (false, false), "{text}");
        assert_eq!(folder.read("gentle-shell/trust.json"), text);
    }
    folder.gentle_shell("trust.json", "{}");
    std::fs::write(folder.dir.join("trusted-folders.json"), "{").unwrap();
    let mut pi = folder.start();
    ready(&mut pi);
    assert!(!folder.loaded());
    let said = notices(&pi);
    assert_eq!(said.len(), 1);
    assert!(said[0].contains("trusted-folders.json"), "{said:?}");
    assert_eq!(folder.read("trusted-folders.json"), "{");
}

#[test]
fn it_asks_only_when_claude_would_load_something() {
    let mut folder = Folder::of("claude");
    let repo = folder.dir.join("repo");
    folder.work = repo.join("part").join("work");
    let work = folder.work.clone();
    std::fs::create_dir_all(work.join(".claude").join("hooks")).unwrap();
    std::fs::create_dir_all(repo.join(".git")).unwrap();
    std::fs::write(work.join("CLAUDE.md"), "Be nice.").unwrap();
    // Not read from there: beyond the repository, or only of its own folder.
    put(&folder.dir.join(".claude").join("agents").join("a.md"));
    put(&repo.join(".claude").join("settings.json"));
    put(&repo
        .join("part")
        .join(".claude")
        .join("settings.local.json"));
    let mut pi = folder.start();
    ready(&mut pi);
    assert_eq!((questions(&pi), notices(&pi).len()), (0, 0));
    assert!(!folder.loaded());
    pi.finish();

    let part = repo.join("part");
    for (dir, name) in [
        (&work, "settings.json"),
        (&work, "settings.local.json"),
        (&work, "agents"),
        (&work, "commands"),
        (&work, "skills"),
        (&work, "workflows"),
        (&part, "agents"),
        (&repo, "skills"),
        (&repo, "settings.local.json"),
    ] {
        let file = dir.join(".claude").join(name);
        put(&file);
        assert_eq!(outcome(&folder), (true, false), "{}", file.display());
        std::fs::remove_file(&file).unwrap();
    }
}

#[test]
fn a_worktree_has_what_its_main_checkout_has() {
    let folder = Folder::of("claude");
    let main = folder.dir.join("main");
    let git = main.join(".git").join("worktrees").join("work");
    std::fs::create_dir_all(&git).unwrap();
    std::fs::write(git.join("commondir"), "../..\n").unwrap();
    let link = format!("gitdir: {}\n", git.display());
    std::fs::write(folder.work.join(".git"), link).unwrap();
    assert_eq!(outcome(&folder), (false, false));
    put(&main.join(".claude").join("settings.local.json"));
    assert_eq!(outcome(&folder), (true, false));
}

#[test]
fn another_session_follows_the_same_rule() {
    let folder = Folder::of("claude");
    let mut pi = folder.start();
    ready(&mut pi);
    let first = pi.file();
    assert_eq!(questions(&pi), 0);

    // It came with a pull.
    put(&folder.work.join(".claude").join("settings.json"));
    let done = pi.get(json!({"type": "new_session"}));
    assert_eq!(done, json!({"cancelled": false}));
    let question = pi.until(json!({"method": "select"}));
    assert_ne!(pi.file(), first, "the new one shows meanwhile");
    assert!(folder.agent_ends(1));
    assert_eq!(folder.read("starts").lines().count(), 1);
    pi.send(json!({"type": "extension_ui_response", "id": question["id"], "cancelled": true}));
    ready(&mut pi);
    assert_eq!(folder.read("starts").lines().count(), 2);
    assert!(!folder.loaded());

    pi.get(json!({"type": "switch_session", "sessionPath": first}));
    pi.dialog(json!({"value": DO_NOT}));
    ready(&mut pi);
    assert_eq!(pi.file(), first);
    assert!(!folder.loaded());
    assert_eq!(questions(&pi), 2);

    pi.get(json!({"type": "new_session"}));
    ready(&mut pi);
    assert_eq!(questions(&pi), 2);
    assert_eq!(notices(&pi), [LEFT_OUT; 3]);
    assert!(!folder.loaded());

    folder.pi_says(&[(&folder.work, json!(true))]);
    pi.get(json!({"type": "new_session"}));
    ready(&mut pi);
    assert_eq!(notices(&pi).len(), 3);
    assert!(folder.loaded());
}

#[test]
fn answers_given_at_once_are_all_kept() {
    let mut folder = Folder::of("claude");
    let mut asked = Vec::new();
    let mut expected = serde_json::Map::new();
    for n in 0..8 {
        folder.work = folder.dir.join(format!("work-{n}"));
        put(&folder.work.join(".claude").join("settings.json"));
        expected.insert(folder.work.to_str().unwrap().into(), json!(false));
        let mut pi = folder.start();
        let question = pi.until(json!({"method": "select"}));
        asked.push((pi, question["id"].clone()));
    }
    for (pi, id) in &mut asked {
        pi.send(json!({"type": "extension_ui_response", "id": id, "value": DO_NOT}));
    }
    for (pi, _) in &mut asked {
        // Said once it is saved.
        pi.until(json!({"method": "notify"}));
    }
    assert_eq!(folder.remembered(), Some(Value::Object(expected)));
}

#[test]
fn the_users_own_folder_is_no_projects() {
    let mut folder = Folder::of("claude");
    let home = folder.dir.join("home");
    folder.home = Some(home.clone());
    folder.work = home.join("work");
    std::fs::create_dir_all(&folder.work).unwrap();
    put(&home.join(".claude").join("agents").join("a.md"));
    put(&home.join(".git").join("HEAD"));
    assert_eq!(outcome(&folder), (false, false));

    let mut folder = with_agy();
    let home = folder.dir.join("home");
    folder.home = Some(home.clone());
    folder.work = home.join("work");
    std::fs::create_dir_all(&folder.work).unwrap();
    put(&home.join(".agents").join("hooks.json"));
    put(&home.join(".git").join("HEAD"));
    assert!(!agy_asks(&folder));
}

// ── Antigravity ───────────────────────────────────────────────────────────

const OPEN: &str = "Trust and open";
const DO_NOT_OPEN: &str = "Don't open";
const NOT_OPENED: &str = "agent-rpc: Antigravity wasn't opened: this folder isn't trusted, \
    and Antigravity can't leave its settings out.";

const NOT_SENT: &str = "Nothing was sent to Antigravity: this folder now has its own \
    Antigravity settings, which can run commands on this computer, and it isn't trusted.";
const ANSWER_FIRST: &str = "Answer first whether you trust this folder";

/// A stand-in agy in a project with hooks.
fn with_hooks() -> Folder {
    let folder = with_agy();
    put(&folder.work.join(".agents").join("hooks.json"));
    folder
}

fn answer(pi: &mut Translator, question: &Value, value: &str) {
    pi.send(json!({"type": "extension_ui_response", "id": question["id"], "value": value}));
}

/// Starts it, and says whether it asked. It dismisses the question, which must
/// leave nothing behind.
fn agy_asks(folder: &Folder) -> bool {
    let starts = || std::fs::read_to_string(folder.dir.join("starts")).unwrap_or_default();
    let before = starts();
    let kept = std::fs::read(folder.dir.join("trusted-folders.json")).ok();
    let mut pi = folder.start();
    pi.send(json!({"type": "get_available_models", "id": "models"}));
    let asked = loop {
        let record = pi.until(json!({}));
        if record["method"] == "select" {
            pi.send(json!({"type": "extension_ui_response", "id": record["id"],
                "cancelled": true}));
            break true;
        }
        if record["id"] == "models" {
            break false;
        }
    };
    if asked {
        let (code, stderr) = pi.exit();
        assert_eq!((code, stderr.trim()), (Some(1), NOT_OPENED));
        assert_eq!(starts(), before);
        let now = std::fs::read(folder.dir.join("trusted-folders.json")).ok();
        assert_eq!(now, kept);
    } else {
        assert_eq!(notices(&pi).len(), 0);
        assert_ne!(starts(), before);
    }
    asked
}

#[test]
fn antigravity_asks_before_it_starts_and_remembers_a_yes() {
    let folder = with_hooks();
    folder.script(1, &answers("Hi"));
    let mut pi = folder.start();
    let question = pi.until(json!({"method": "select"}));
    let title = question["title"].as_str().unwrap();
    assert!(
        title.contains("can run commands on this computer"),
        "{title}"
    );
    assert!(title.contains("Antigravity can't leave them out"));
    assert!(title.contains("only opens if you trust the folder"));
    assert!(title.contains(folder.work.to_str().unwrap()));
    assert_eq!(question["options"], json!([OPEN, DO_NOT_OPEN]));
    pi.send(json!({"type": "prompt", "message": "hello", "id": "early"}));
    assert_eq!(pi.get(json!({"type": "get_state"}))["isStreaming"], false);
    let messages = pi.get(json!({"type": "get_messages"}));
    assert_eq!(messages, json!({"messages": []}));
    assert!(!folder.started());
    answer(&mut pi, &question, OPEN);
    pi.settled();
    assert_eq!(folder.prompts(), ["hello"]);
    let work = folder.work.to_str().unwrap();
    assert_eq!(folder.remembered(), Some(json!({work: true})));
    pi.finish();
    assert!(!agy_asks(&folder));
}

#[test]
fn antigravity_does_not_open_without_a_yes() {
    let folder = with_hooks();
    for _ in 0..2 {
        let mut pi = folder.start();
        let question = pi.until(json!({"method": "select"}));
        answer(&mut pi, &question, DO_NOT_OPEN);
        let (code, stderr) = pi.exit();
        assert_eq!((code, stderr.trim()), (Some(1), NOT_OPENED));
        assert!(!folder.started());
        assert_eq!(folder.remembered(), None);
        assert!(agy_asks(&folder), "dismissed");
    }
}

#[test]
fn only_a_saved_yes_opens_antigravity() {
    let folder = with_hooks();
    let (work, dir) = (&*folder.work, &*folder.dir);
    let default = |value: &str| {
        let settings = json!({"defaultProjectTrust": value}).to_string();
        folder.gentle_shell("settings.json", &settings);
    };
    let ours = |text: &str| {
        std::fs::write(folder.dir.join("trusted-folders.json"), text).unwrap();
    };
    folder.pi_says(&[(dir, json!(true))]);
    assert!(!agy_asks(&folder));
    folder.pi_says(&[(dir, json!(true)), (work, json!(false))]);
    assert!(agy_asks(&folder));
    folder.gentle_shell("trust.json", "{");
    assert!(agy_asks(&folder));
    folder.gentle_shell("trust.json", "{}");
    default("always");
    assert!(!agy_asks(&folder));
    default("never");
    assert!(agy_asks(&folder));
    ours(&json!({work.to_str().unwrap(): true}).to_string());
    assert!(!agy_asks(&folder));
    // Which of the two came last can't be told.
    folder.pi_says(&[(work, json!(false))]);
    assert!(agy_asks(&folder));
    folder.gentle_shell("trust.json", "{}");
    // As Claude can have it.
    ours(&json!({work.to_str().unwrap(): false}).to_string());
    assert!(agy_asks(&folder));
    ours("{");
    assert!(agy_asks(&folder));
}

#[test]
fn antigravity_asks_only_about_what_can_run() {
    let mut folder = with_agy();
    let outer = folder.dir.join("outer");
    let repo = outer.join("repo");
    folder.work = repo.join("part").join("work");
    let work = folder.work.clone();
    std::fs::create_dir_all(&work).unwrap();
    // Text for the model, or what agy doesn't read.
    for name in ["AGENTS.md", "rules/r.md", "rules.json", "skills/s/SKILL.md"] {
        put(&work.join(".agents").join(name));
    }
    for name in [
        "skills.json",
        "workflows/w.md",
        "workflows.json",
        ".gitkeep",
    ] {
        put(&work.join(".agents").join(name));
    }
    put(&work.join(".gemini").join("hooks.json"));
    put(&work.join("below").join(".agents").join("hooks.json"));
    put(&outer.join(".agents").join("hooks.json"));
    // Without a repository, only of its own folder.
    put(&repo.join(".agents").join("hooks.json"));
    assert!(!agy_asks(&folder));
    std::fs::remove_file(repo.join(".agents").join("hooks.json")).unwrap();
    put(&repo.join(".git").join("HEAD"));
    assert!(!agy_asks(&folder));

    let part = repo.join("part");
    for (dir, name) in [
        (&work, ".agents/hooks.json"),
        (&work, ".agents/mcp_config.json"),
        (&work, ".agents/plugins.json"),
        (&work, ".agents/plugins/p.json"),
        // One we know nothing of.
        (&work, ".agents/news"),
        (&work, ".agent/hooks.json"),
        (&work, "_agents/hooks.json"),
        (&work, "_agent/hooks.json"),
        (&part, ".agents/hooks.json"),
        (&repo, ".agents/hooks.json"),
    ] {
        let file = dir.join(name);
        put(&file);
        assert!(agy_asks(&folder), "{}", file.display());
        std::fs::remove_file(&file).unwrap();
        // agy doesn't mind an empty folder, but we can't tell what `plugins` has.
        if name.contains("plugins/") {
            std::fs::remove_dir(file.parent().unwrap()).unwrap();
        }
    }
    // Between a folder and the user's home, when that is the repository.
    folder.home = Some(repo.clone());
    put(&part.join(".agents").join("hooks.json"));
    assert!(agy_asks(&folder));
    std::fs::remove_file(part.join(".agents").join("hooks.json")).unwrap();
    folder.home = None;
    // agy goes on past a `.git` that is no repository.
    put(&part.join(".git").join("junk"));
    put(&repo.join(".agents").join("hooks.json"));
    assert!(agy_asks(&folder));
}

/// A turn that goes on until [`end_turn`].
fn long_turn() -> Vec<Value> {
    let mut steps = vec![
        want_prompt("p"),
        json!({"want": {"method": "session/set_config_option"}, "as": "c"}),
        json!({"say": {"jsonrpc": "2.0", "id": "$c/id",
            "error": {"code": -32602, "message": "no such model"}}}),
    ];
    steps.extend(answers("Worked").into_iter().skip(1));
    steps
}

/// The stand-in leaves only this one for its script.
fn end_turn(pi: &mut Translator) {
    pi.refused(json!({"type": "set_model", "provider": "antigravity", "modelId": "nope"}));
    pi.settled();
}

/// The project gets hooks, as with a pull.
fn pull(folder: &Folder) {
    put(&folder.work.join(".agents").join("hooks.json"));
}

fn undo_pull(folder: &Folder) {
    std::fs::remove_dir_all(folder.work.join(".agents")).unwrap();
}

#[test]
fn a_no_leaves_antigravitys_session_as_it_was() {
    let folder = with_agy();
    folder.script(1, &[answers("One"), answers("Two")].concat());
    let mut pi = folder.start();
    let first = pi.file();
    pi.prompt("one");
    pi.settled();
    pull(&folder);
    pi.send(json!({"type": "new_session", "id": "new"}));
    let question = pi.until(json!({"method": "select"}));
    assert_eq!(pi.file(), first);
    for command in [
        json!({"type": "new_session"}),
        json!({"type": "prompt", "message": "lost?"}),
    ] {
        assert_eq!(pi.refused(command), ANSWER_FIRST);
    }
    answer(&mut pi, &question, DO_NOT_OPEN);
    let done = pi.until(json!({"type": "response", "id": "new"}));
    assert_eq!(
        (&done["success"], &done["data"]),
        (&json!(true), &json!({"cancelled": true}))
    );
    assert_eq!(pi.file(), first);
    undo_pull(&folder);
    pi.prompt("two");
    pi.settled();
    assert_eq!(folder.prompts(), ["one", "two"]);
    let messages = pi.get(json!({"type": "get_messages"}));
    assert_eq!(messages["messages"].as_array().unwrap().len(), 4);
    assert_eq!(folder.read("starts").lines().count(), 1);
    assert_eq!(folder.remembered(), None);
}

#[test]
fn a_yes_changes_antigravitys_session() {
    let folder = with_agy();
    folder.script(1, &[answers("One"), long_turn()].concat());
    folder.script(2, &answers("Three"));
    let mut pi = folder.start();
    let first = pi.file();
    pi.prompt("one");
    pi.settled();
    pi.prompt("two");
    pull(&folder);
    pi.send(json!({"type": "switch_session", "sessionPath": first, "id": "again"}));
    let question = pi.until(json!({"method": "select"}));
    end_turn(&mut pi);
    answer(&mut pi, &question, OPEN);
    let done = pi.until(json!({"type": "response", "id": "again"}));
    assert_eq!(done["data"], json!({"cancelled": false}));
    pi.prompt("three");
    pi.settled();
    // With what was said while it asked.
    let messages = pi.get(json!({"type": "get_messages"}));
    assert_eq!(messages["messages"].as_array().unwrap().len(), 6);
    assert!(folder.agent_ends(1));
    let work = folder.work.to_str().unwrap();
    assert_eq!(folder.remembered(), Some(json!({work: true})));
    pi.get(json!({"type": "new_session"}));
    assert_ne!(pi.file(), first);
    assert_eq!(questions(&pi), 1);
}

/// A stop closes every dialog in the app.
#[test]
fn a_stop_is_a_no_to_another_session() {
    let folder = with_agy();
    folder.script(
        1,
        &[
            want_prompt("p"),
            json!({"want": {"method": "session/cancel"}}),
            crate::agy::done("p", "cancelled"),
        ],
    );
    let mut pi = folder.start();
    let first = pi.file();
    pi.prompt("work");
    put(&folder.work.join(".agents").join("hooks.json"));
    pi.send(json!({"type": "new_session", "id": "new"}));
    pi.until(json!({"method": "select"}));
    pi.send(json!({"type": "abort", "id": "stop"}));
    let done = pi.until(json!({"type": "response", "id": "new"}));
    assert_eq!(done["data"], json!({"cancelled": true}));
    assert_eq!(pi.file(), first);
    assert_eq!(folder.read("starts").lines().count(), 1);
}

// ── Settings that appear while it is open ─────────────────────────────────

#[test]
fn a_message_waits_when_the_folder_gets_something_to_run() {
    let folder = with_agy();
    folder.script(
        1,
        &[answers("One"), answers("Two"), answers("Three")].concat(),
    );
    let mut pi = folder.start();
    pi.prompt("one");
    pi.settled();
    assert_eq!(questions(&pi), 0);
    pull(&folder);
    pi.send(json!({"type": "prompt", "message": "two", "id": "two"}));
    let question = pi.until(json!({"method": "select"}));
    assert_eq!(question["options"], json!([OPEN, DO_NOT_OPEN]));
    assert_eq!(pi.get(json!({"type": "get_state"}))["isStreaming"], false);
    let error = pi.refused(json!({"type": "prompt", "message": "another"}));
    assert_eq!(error, ANSWER_FIRST);
    assert_eq!(folder.prompts(), ["one"]);
    answer(&mut pi, &question, OPEN);
    let taken = pi.until(json!({"type": "response", "id": "two"}));
    assert_eq!(taken["data"]["disposition"], "started");
    pi.settled();
    pi.prompt("three");
    pi.settled();
    assert_eq!(folder.prompts(), ["one", "two", "three"]);
    assert_eq!(questions(&pi), 1);
    let work = folder.work.to_str().unwrap();
    assert_eq!(folder.remembered(), Some(json!({work: true})));
    assert_eq!(folder.read("starts").lines().count(), 1);
}

#[test]
fn a_no_refuses_what_would_reach_antigravity() {
    let folder = with_agy();
    folder.script(1, &[answers("One"), answers("Two")].concat());
    let mut pi = folder.start();
    pi.prompt("one");
    pi.settled();
    pull(&folder);
    let no = [json!({"value": DO_NOT_OPEN}), json!({"cancelled": true})];
    let commands = [
        json!({"type": "prompt", "message": "a"}),
        json!({"type": "steer", "message": "b"}),
        json!({"type": "follow_up", "message": "c"}),
        json!({"type": "compact"}),
    ];
    for (n, mut command) in commands.into_iter().enumerate() {
        command["id"] = json!("held");
        pi.send(command);
        pi.dialog(no[n % 2].clone());
        let refused = pi.until(json!({"type": "response", "id": "held"}));
        // Refused, the app gives the text back.
        assert_eq!(
            (&refused["success"], &refused["error"]),
            (&json!(false), &json!(NOT_SENT))
        );
    }
    assert!(pi.all("compaction_start").is_empty());
    assert_eq!(folder.prompts(), ["one"]);
    assert_eq!(folder.remembered(), None);
    // The session goes on.
    undo_pull(&folder);
    pi.prompt("two");
    pi.settled();
    assert_eq!(folder.prompts(), ["one", "two"]);
    assert_eq!(questions(&pi), 4);
}

#[test]
fn a_compaction_goes_on_with_a_yes() {
    let folder = with_agy();
    let compacts = vec![want_prompt("c"), crate::agy::done("c", "end_turn")];
    folder.script(1, &[answers("One"), compacts].concat());
    let mut pi = folder.start();
    pi.prompt("one");
    pi.settled();
    pull(&folder);
    pi.send(json!({"type": "compact", "id": "held"}));
    pi.dialog(json!({"value": OPEN}));
    let done = pi.until(json!({"type": "response", "id": "held"}));
    assert_eq!(done["success"], true, "{done}");
    assert_eq!(folder.prompts(), ["one", "/compact"]);
}

/// Sends two messages while agy works in a folder that just got hooks, and
/// ends that turn.
fn queue_two(folder: &Folder) -> Translator {
    let mut pi = folder.start();
    pi.prompt("work");
    pull(folder);
    for (kind, text) in [("steer", "sooner"), ("follow_up", "later")] {
        let taken = pi.get(json!({"type": kind, "message": text}));
        assert_eq!(taken["disposition"], "queued");
    }
    assert_eq!(questions(&pi), 0, "it asks when they would go");
    end_turn(&mut pi);
    pi
}

#[test]
fn queued_messages_go_with_a_yes() {
    let folder = with_agy();
    folder.script(
        1,
        &[long_turn(), answers("Sooner"), answers("Later")].concat(),
    );
    let mut pi = queue_two(&folder);
    let queue = pi.until(json!({"type": "queue_update"}));
    assert_eq!(
        (&queue["steering"], &queue["followUp"]),
        (&json!(["sooner"]), &json!(["later"]))
    );
    let question = pi.until(json!({"method": "select"}));
    assert_eq!(folder.prompts(), ["work"]);
    answer(&mut pi, &question, OPEN);
    pi.settled();
    assert_eq!(folder.prompts(), ["work", "sooner", "later"]);
    assert_eq!(questions(&pi), 1);
}

#[test]
fn queued_messages_stay_with_a_no_and_can_be_taken_back() {
    let folder = with_agy();
    folder.script(1, &long_turn());
    let mut pi = queue_two(&folder);
    pi.dialog(json!({"value": DO_NOT_OPEN}));
    pi.until(json!({"method": "notify"}));
    assert_eq!(notices(&pi), [NOT_SENT]);
    let taken = pi.get(json!({"type": "clear_queue"}));
    assert_eq!(
        taken,
        json!({"steering": ["sooner"], "followUp": ["later"]})
    );
    assert_eq!(folder.prompts(), ["work"]);
    assert_eq!(folder.remembered(), None);
}

#[test]
fn a_trusted_session_is_not_looked_at_again() {
    let folder = with_agy();
    folder.script(1, &answers("One"));
    folder.pi_says(&[(&folder.work, json!(true))]);
    let mut pi = folder.start();
    ready(&mut pi);
    // Reading it again would ask.
    folder.gentle_shell("trust.json", "{");
    pull(&folder);
    pi.prompt("one");
    pi.settled();
    assert_eq!(questions(&pi), 0);
    assert_eq!(folder.prompts(), ["one"]);
}

/// It was started without them for good.
#[test]
fn claude_does_not_ask_about_settings_that_appear() {
    let folder = Folder::of("claude");
    let mut pi = folder.start();
    ready(&mut pi);
    put(&folder.work.join(".claude").join("settings.json"));
    pi.prompt("one");
    pi.get(json!({"type": "get_available_models"}));
    assert_eq!(questions(&pi), 0);
    assert!(!folder.loaded());
    assert_eq!(folder.read("starts").lines().count(), 1);
}
