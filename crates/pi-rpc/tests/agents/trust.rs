//! A project's own Claude settings load only in a folder the user trusts.

use std::path::Path;

use serde_json::{Value, json};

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
    // Until claude has it.
    pi.get(json!({"type": "set_session_name", "name": "x"}));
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
