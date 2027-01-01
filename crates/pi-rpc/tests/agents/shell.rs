//! The user's own `!` commands (Pi's `bash` and `abort_bash`), with either
//! agent.

use serde_json::{Value, json};

use crate::agy::{self, with_agy};
use crate::claude::{answers, done, message, replay, want_user, with_claude};
use crate::stand_in::*;

fn both() -> [Folder; 2] {
    [with_claude(), with_agy()]
}

fn bash(command: &str) -> Value {
    json!({"type": "bash", "command": command})
}

/// What the agent was sent as the user.
fn sent(folder: &Folder) -> Vec<String> {
    let users = folder.received_users().into_iter();
    let users = users.map(|user| user["content"].as_str().unwrap().to_string());
    users.chain(folder.prompts()).collect()
}

/// The JSON objects in `text`, one in a line.
fn objects(text: &str) -> Vec<Value> {
    let lines = text.lines();
    lines
        .filter_map(|line| serde_json::from_str(line).ok())
        .collect()
}

fn saved(pi: &mut Translator) -> Vec<Value> {
    let mut entries = entries(&pi.file());
    entries.retain(|entry| entry["type"] == "message");
    let entries = entries.into_iter();
    entries.map(|mut entry| entry["message"].take()).collect()
}

/// A command that doesn't end, and says the process it waits for.
const ENDLESS: &str = "sleep 100 & echo $!; wait";

/// Runs [`ENDLESS`] without waiting for it; the process it said.
fn start_endless(pi: &mut Translator) -> String {
    let mut command = bash(ENDLESS);
    command["id"] = json!("endless");
    pi.send(command);
    let said = pi.until(json!({"type": "bash_execution_update", "id": "endless"}));
    said["delta"].as_str().unwrap().trim().to_string()
}

fn is_gone(process: &str) -> bool {
    // On Windows only Git Bash knows the number it gave.
    let bash = match std::env::var_os("ProgramFiles") {
        Some(dir) if cfg!(windows) => std::path::Path::new(&dir).join(r"Git\bin\bash.exe"),
        _ => "bash".into(),
    };
    let is_there = || {
        let mut kill = std::process::Command::new(&bash);
        let kill = kill.args(["-c", "kill -0 $0", process]).output();
        kill.unwrap().status.success()
    };
    soon(|| !is_there())
}

#[test]
fn a_command_runs_in_the_folder_and_is_kept() {
    // Git Bash names the folders of Windows its own way, unless asked.
    let pwd = if cfg!(windows) { "pwd -W" } else { "pwd" };
    let command = format!("{pwd}; printf '\\033[31mbad\\033[0m\\n' >&2; exit 3");
    for folder in both() {
        let mut pi = folder.start();
        let ran = pi.get(bash(&command));
        let work = folder.work.display().to_string().replace('\\', "/");
        let output = format!("{work}\nbad\n");
        let result = json!({"output": output, "exitCode": 3, "cancelled": false,
            "truncated": false});
        assert_eq!(ran, result);
        let kept = saved(&mut pi);
        assert_eq!(kept.len(), 1);
        assert_eq!(kept[0]["role"], "bashExecution");
        assert_eq!(kept[0]["command"], command);
        assert!(has(&kept[0], &result), "{}", kept[0]);
        let shown = pi.get(json!({"type": "get_messages"}));
        assert_eq!(shown["messages"], json!(kept));
        // Nobody asks for it, and the agent isn't sent anything.
        assert!(pi.all("extension_ui_request").is_empty());
        assert!(sent(&folder).is_empty());
    }
}

/// As Gentle Shell, whatever shell the user has in their terminal. `$0` is
/// the program that runs it.
#[cfg(unix)]
#[test]
fn it_is_bash_with_the_programs_of_gentle_shell() {
    let mut folder = with_claude();
    folder.vars.push(("SHELL", "/bin/sh".into()));
    let ran = folder.start().get(bash("echo \"$0 ${PATH%%:*}\""));
    let bin = folder.dir.join("gentle-shell").join("bin");
    assert_eq!(ran["output"], format!("/bin/bash {}\n", bin.display()));
}

/// The user's own settings, never a project's.
#[cfg(unix)]
#[test]
fn it_is_the_shell_of_the_users_settings() {
    let folder = with_claude();
    let shell = folder.dir.join("my shell");
    std::os::unix::fs::symlink("/bin/sh", &shell).unwrap();
    let settings = json!({"shellPath": shell, "shellCommandPrefix": "word=plum"});
    folder.gentle_shell("settings.json", &settings.to_string());
    let project = folder.work.join(".pi");
    std::fs::create_dir(&project).unwrap();
    let theirs = json!({"shellPath": "/none", "shellCommandPrefix": "word=red"});
    std::fs::write(project.join("settings.json"), theirs.to_string()).unwrap();
    let mut pi = folder.start();
    let command = "echo \"$0 $word\"";
    let ran = pi.get(bash(command));
    assert_eq!(ran["output"], format!("{} plum\n", shell.display()));
    assert_eq!(saved(&mut pi)[0]["command"], command, "as they wrote it");
}

#[test]
fn a_shell_of_the_settings_that_is_not_there_is_said() {
    let folder = with_claude();
    folder.gentle_shell("settings.json", r#"{"shellPath": "/none/bash"}"#);
    let mut pi = folder.start();
    let error = pi.refused(bash("echo plum"));
    assert_eq!(error, "Custom shell path not found: /none/bash");
    let shown = pi.get(json!({"type": "get_messages"}));
    assert_eq!(shown["messages"], json!([]));
}

#[test]
fn what_it_said_goes_with_the_next_message_once() {
    let turns = [answers("PLUM"), agy::answers("PLUM")];
    for (folder, turn) in both().into_iter().zip(turns) {
        folder.script(2, &[&turn[..], &turn].concat());
        let mut pi = folder.start();
        let file = pi.file();
        pi.get(bash("echo plum"));
        let mut hidden = bash("echo secret");
        hidden["excludeFromContext"] = json!(true);
        pi.get(hidden);
        // Another process goes on: it is in the file.
        pi.finish();
        let mut pi = folder.start_with(&["--session", file.to_str().unwrap()]);
        for prompt in ["which word?", "and now?"] {
            pi.prompt(prompt);
            pi.settled();
        }
        let sent = sent(&folder);
        let (user, note) = sent[0].split_once("\n\n").unwrap();
        assert_eq!(user, "which word?");
        let ran = objects(note);
        assert_eq!(ran.len(), 1, "{note}");
        assert_eq!(ran[0]["user_ran"], "echo plum");
        assert_eq!(ran[0]["output"].as_str().unwrap().trim(), "plum");
        assert!(!note.contains("secret"), "{note}");
        // It has read the rest: it needn't look for it.
        assert!(!note.contains("mem_context"), "{note}");
        assert_eq!(sent[1..], ["and now?"]);
        let shown = pi.messages("user").into_iter();
        let shown: Vec<_> = shown.map(|user| &user["content"]).collect();
        assert_eq!(shown, ["which word?", "and now?"]);
        assert_eq!(saved(&mut pi)[1]["excludeFromContext"], true);
    }
}

/// Between a call and its result, no provider would take it.
#[test]
fn one_run_while_the_agent_works_is_kept_after_its_turn() {
    let folder = with_claude();
    let mut steps = vec![want_user("p"), replay("p"), json!({"file": "go"})];
    steps.extend(message("m", &[text("Done")]));
    steps.push(done(0.0));
    steps.extend(answers("PLUM"));
    folder.script(1, &steps);
    let mut pi = folder.start();
    pi.prompt("work");
    pi.get(bash("echo plum"));
    std::fs::write(folder.dir.join("go"), "").unwrap();
    pi.settled();
    let roles: Vec<_> = saved(&mut pi).iter().map(|m| m["role"].clone()).collect();
    assert_eq!(roles, ["user", "assistant", "bashExecution"]);
    pi.prompt("which word?");
    pi.settled();
    let sent = sent(&folder);
    assert_eq!(sent[0], "work");
    let ran = objects(&sent[1]);
    assert_eq!(ran.len(), 1, "{}", sent[1]);
    assert_eq!(ran[0]["user_ran"], "echo plum");
}

#[test]
fn it_stops_when_asked() {
    let folder = with_claude();
    let mut pi = folder.start();
    let process = start_endless(&mut pi);
    assert_eq!(pi.get(json!({"type": "abort_bash"})), Value::Null);
    let ended = pi.until(json!({"type": "response", "id": "endless"}));
    assert_eq!(ended["success"], true);
    assert_eq!(ended["data"]["cancelled"], true);
    assert!(is_gone(&process));
    assert_eq!(saved(&mut pi)[0]["cancelled"], true);
    // With nothing to stop, as Pi.
    assert_eq!(pi.get(json!({"type": "abort_bash"})), Value::Null);
}

#[test]
fn it_ends_with_its_session() {
    let folder = with_claude();
    let mut pi = folder.start();
    let first = pi.file();
    let process = start_endless(&mut pi);
    pi.get(json!({"type": "new_session"}));
    assert!(is_gone(&process));
    let cancelled = |file: &std::path::Path| {
        let entries = entries(file).into_iter();
        let mut ran = entries.filter(|entry| entry["message"]["role"] == "bashExecution");
        ran.next().unwrap()["message"]["cancelled"] == true
    };
    assert!(cancelled(&first), "in the conversation it was run in");
    let second = pi.file();
    assert_ne!(first, second);
    let process = start_endless(&mut pi);
    assert_eq!(pi.finish().0, Some(0));
    assert!(is_gone(&process));
    assert!(cancelled(&second));
}

/// A role's process does only what its agent asks for.
#[test]
fn a_role_runs_none() {
    let folder = with_claude();
    let role = folder.dir.join("role.md");
    std::fs::write(&role, "Look").unwrap();
    let mut pi = folder.start_with(&["--role-prompt", role.to_str().unwrap()]);
    let error = pi.refused(bash("echo hi > ran"));
    assert_eq!(error, "bash isn't available with Claude");
    assert!(!folder.work.join("ran").exists());
}

/// Pi's: the last 2000 lines or 50 KB, and all of it in a file.
#[test]
fn a_long_output_keeps_its_end() {
    let folder = with_claude();
    let mut pi = folder.start();
    let count = "i=0; while [ $i -lt 3000 ]; do i=$((i+1)); echo line $i; done";
    let lines = |from: usize| {
        let lines = (from..=3000).map(|n| format!("line {n}"));
        lines.collect::<Vec<_>>().join("\n")
    };
    let whole = |ran: &Value| {
        let file = std::path::PathBuf::from(ran["fullOutputPath"].as_str().unwrap());
        let text = std::fs::read_to_string(&file).unwrap();
        std::fs::remove_file(file).unwrap();
        text
    };
    let ran = pi.get(bash(count));
    assert_eq!(ran["truncated"], true);
    assert_eq!(ran["output"], lines(1001));
    assert_eq!(whole(&ran), lines(1) + "\n");
    assert_eq!(saved(&mut pi)[0]["fullOutputPath"], ran["fullOutputPath"]);
    // One line longer than the limit, with a letter of two bytes.
    let ran = pi.get(bash("yes é | tr -d '\\n' | head -c 300000"));
    assert_eq!(ran["output"], "é".repeat(25 * 1024));
    assert_eq!(whole(&ran).len(), 300_000);
}
