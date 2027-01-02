//! How the user's profile has the work done: Controlled Engineering and who
//! writes the code, for the user's Claude and Antigravity and their roles.

use serde_json::{Value, json};

use crate::agy;
use crate::children::*;
use crate::claude::answers;
use crate::mcp::Mcp;
use crate::stand_in::*;

const CONTROLLED: &str = "## Controlled Engineering";
const BEFORE_WRITING: &str = "Before writing:";
const DELEGATION: &str = "## Full delegation";
const SCOPED: &str = "Do x.\n\n## Allowed edit surfaces\n- `src/a b.rs`\n";

fn has_workflows(folder: &Folder) {
    let on = |mode: &str| json!({"orchestratorMode": mode, "controlledEngineering": true});
    let file = json!({"kind": "gentle-pi.agent_model_profiles", "version": 1,
        "active": "careful", "profiles": {"careful": {}, "plain": {}, "boss": {}},
        "workflow": {"careful": on("organic"), "boss": on("full-delegation")}});
    let dir = folder.dir.join("gentle-ai");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("profiles.json"), file.to_string()).unwrap();
}

fn says(pi: &mut Translator, text: &str) {
    pi.prompt(text);
    pi.settled();
}

fn uses(pi: &mut Translator, profile: &str) {
    let params = json!({"profile": profile, "mode": "session"});
    let answer = pi.desktop("apply_profile", params);
    assert_eq!(answer["ok"], true, "{answer}");
}

/// The text of each message the agent got.
fn told(folder: &Folder, kind: &str) -> Vec<String> {
    let received: Vec<Value> = match kind {
        "agy" => folder.sent("session/prompt"),
        _ => {
            let mut lines = folder.received();
            lines.retain(|line| line["type"] == "user");
            lines
        }
    };
    received.iter().map(Value::to_string).collect()
}

#[test]
fn a_session_follows_its_profile_from_the_next_message() {
    for kind in ["claude", "agy"] {
        let folder = match kind {
            "agy" => agy::with_agy(),
            _ => Folder::of(kind),
        };
        let script = match kind {
            "agy" => agy::answers("Hello"),
            _ => answers("Hello"),
        };
        folder.script(0, &vec![script; 6].concat());
        has_workflows(&folder);
        let mut pi = folder.start();
        says(&mut pi, "one");
        says(&mut pi, "two");
        uses(&mut pi, "boss");
        says(&mut pi, "/context");
        says(&mut pi, "three");
        uses(&mut pi, "plain");
        says(&mut pi, "four");
        says(&mut pi, "five");

        let told = told(&folder, kind);
        let has = |at: usize, text: &str| told[at].contains(text);
        assert_eq!(told.len(), 6, "{kind}: {told:?}");
        assert!(has(0, CONTROLLED) && has(0, BEFORE_WRITING), "{kind}");
        assert!(!has(0, DELEGATION), "{kind}");
        assert!(!has(1, CONTROLLED), "{kind}: once is enough");
        assert!(!has(2, DELEGATION), "{kind}: not in a command");
        assert!(has(3, DELEGATION) && !has(3, CONTROLLED), "{kind}");
        assert!(has(4, "no longer hold"), "{kind}");
        assert!(
            !has(5, "From the user's profile") && !has(5, "no longer"),
            "{kind}"
        );
        // The user sees only what they wrote.
        let shown = json!(pi.messages("user")).to_string();
        assert!(
            !shown.contains(CONTROLLED) && !shown.contains(DELEGATION),
            "{kind}"
        );
    }
}

#[test]
fn without_them_a_session_is_told_nothing() {
    let folder = Folder::of("claude");
    folder.script(0, &answers("Hello"));
    let mut pi = folder.start();
    says(&mut pi, "one");
    let told = told(&folder, "claude");
    assert!(
        told[0].contains("one") && !told[0].contains("profile"),
        "{told:?}"
    );
}

/// Those that write and those that check, whoever writes the code.
#[test]
fn a_role_has_the_rules_of_its_work() {
    let child = Folder::of("claude");
    child.script(0, &holds("Hi"));
    let folder = session("claude", &[&child]);
    for name in ["gentle-ai-worker", "gentle-ai-verify", "jd-fix-agent"] {
        role(&folder, name, "");
    }
    has_workflows(&folder);
    let mut pi = folder.start_with(&["--wait-ms", "0,60000"]);
    let mut mcp = Mcp::of(&folder, &mut pi);
    for (profile, name, rules, writes) in [
        ("careful", "gentle-ai-worker", true, true),
        ("boss", "gentle-ai-worker", true, true),
        ("boss", "jd-fix-agent", true, true),
        ("boss", "gentle-ai-verify", true, false),
        ("careful", "explorer", false, false),
        ("plain", "gentle-ai-worker", false, false),
    ] {
        uses(&mut pi, profile);
        let before = child.starts();
        let (said, failed) = mcp.run("run_agent", task(name, SCOPED));
        assert!(!failed, "{said}");
        assert!(soon(|| child.starts() == before + 1));
        let got = args(&child, before + 1);
        let file = after(&got, "--append-system-prompt-file").unwrap();
        let read = std::fs::read_to_string(file).unwrap();
        assert!(read.starts_with("You are"), "{read}");
        assert_eq!(read.contains(CONTROLLED), rules, "{profile}: {name}");
        assert_eq!(read.contains(BEFORE_WRITING), writes, "{profile}: {name}");
        assert!(!read.contains(DELEGATION), "{profile}: {name}");
        mcp.run("cancel_agent", json!({"id": id_in(&said)}));
    }
}

/// As Gentle Shell: every change is a worker's there, with the files it may
/// change, and needs no document of tasks.
#[test]
fn in_full_delegation_a_worker_needs_the_files_it_may_change() {
    let child = Folder::of("claude");
    child.script(0, &answers("Hi"));
    let folder = session("claude", &[&child]);
    role(&folder, "gentle-ai-worker", "");
    has_workflows(&folder);
    let mut pi = folder.start_with(&["--wait-ms", LONG]);
    let mut mcp = Mcp::of(&folder, &mut pi);
    let mut runs = |pi: &mut Translator, profile: &str, name: &str, what: &str| {
        uses(pi, profile);
        let before = child.starts();
        let (said, failed) = mcp.run("run_agent", task(name, what));
        assert_eq!(failed, child.starts() == before, "{said}");
        assert_eq!(failed, said.contains("## Allowed edit surfaces"), "{said}");
        !failed
    };
    let listing =
        |entry: &str| format!("Do x.\n## Allowed edit surfaces\n\n{entry}\n## More\na.rs");
    for entry in [
        "",
        "- .",
        "- /etc/a",
        "- a.rs\n- **",
        "- src/..",
        "- ../a.rs",
    ] {
        assert!(
            !runs(&mut pi, "boss", "gentle-ai-worker", &listing(entry)),
            "{entry:?}"
        );
    }
    assert!(!runs(&mut pi, "boss", "gentle-ai-worker", "Do x."));
    assert!(runs(&mut pi, "boss", "gentle-ai-worker", SCOPED));
    assert!(runs(&mut pi, "boss", "explorer", "Look at x."));
    assert!(runs(&mut pi, "careful", "gentle-ai-worker", "Do x."));
}

/// The conversation goes on without the rules that a profile had before.
#[test]
fn a_session_opened_again_is_told_that_the_rules_are_gone() {
    let folder = Folder::of("claude");
    folder.script(0, &answers("Hello"));
    has_workflows(&folder);
    let mut pi = folder.start();
    says(&mut pi, "one");
    let file = pi.file();
    pi.finish();
    std::fs::remove_file(folder.dir.join("gentle-ai").join("profiles.json")).unwrap();
    let gone = |folder: &Folder| {
        let told = told(folder, "claude");
        told.last().unwrap().contains("no longer hold")
    };
    for (text, is_told) in [("two", true), ("three", false)] {
        let mut pi = folder.start_with(&["--session", file.to_str().unwrap()]);
        says(&mut pi, text);
        assert_eq!(gone(&folder), is_told, "{text}");
        pi.finish();
    }
}

/// An agent can drop a message that it refused.
#[test]
fn after_a_turn_that_failed_the_rules_go_again() {
    let folder = agy::with_agy();
    let refused = json!({"say": {"jsonrpc": "2.0", "id": "$p/id",
        "error": {"code": -32603, "message": "Out of quota"}}});
    let mut steps = vec![agy::want_prompt("p"), refused];
    steps.extend(agy::answers("Hello"));
    steps.extend(agy::answers("Hello"));
    folder.script(0, &steps);
    has_workflows(&folder);
    let mut pi = folder.start();
    for text in ["one", "two", "three"] {
        says(&mut pi, text);
    }
    let has: Vec<_> = told(&folder, "agy")
        .iter()
        .map(|text| text.contains(CONTROLLED))
        .collect();
    assert_eq!(has, [true, true, false]);
}

/// Claude and Antigravity can take turns in a conversation, and each knows only
/// what it was told.
#[test]
fn each_agent_of_a_conversation_has_its_own_rules() {
    let claude = Folder::of("claude");
    claude.script(0, &answers("Hello"));
    has_workflows(&claude);
    let mut pi = claude.start();
    says(&mut pi, "one");
    let file = pi.file();
    pi.finish();
    std::fs::remove_file(claude.dir.join("gentle-ai").join("profiles.json")).unwrap();
    let agy = agy::with_agy();
    agy.script(0, &agy::answers("Hello"));
    for (folder, kind, is_told) in [(&agy, "agy", false), (&claude, "claude", true)] {
        let mut pi = folder.start_with(&["--session", file.to_str().unwrap()]);
        says(&mut pi, "next");
        pi.finish();
        let told = told(folder, kind);
        let has = told.last().unwrap().contains("no longer hold");
        assert_eq!(has, is_told, "{kind}");
    }
}
