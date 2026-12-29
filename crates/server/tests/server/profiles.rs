//! A session runs on what its profile's orchestrator needs: the one of its
//! folder when it is new, or the one the user chose in it.

use super::engines::{Engines, set_model};
use super::*;

const NOT_THERE: &str = "is not in the model catalog; this session keeps its current model.";

fn has_profiles(scratch: &Scratch, active: &str) {
    let on = |model: &str| json!({"orchestrator": {"model": model}});
    let file = json!({"kind": "gentle-pi.agent_model_profiles", "version": 1, "active": active,
        "profiles": {"claude": on("claude-code/opus"), "gemini": on("antigravity/gemini"),
            "shell": on("openai/gpt-9"), "roles": {"worker": {"model": "claude-code/opus"}}}});
    std::fs::write(scratch.0.join("gentle-ai/profiles.json"), file.to_string()).unwrap();
}

/// Opens a session with `more` in what the client asks, and attaches to it.
fn open(scratch: &Scratch, client: &Connection, more: Value) -> (String, PathBuf) {
    let project = std::fs::canonicalize(scratch.project().join("project")).unwrap();
    let mut ask = relay::open("o1", project.to_str().unwrap());
    for (key, value) in more.as_object().unwrap() {
        ask[key] = value.clone();
    }
    client.send(&ask).unwrap();
    let session = next(client, "opened")["session"]
        .as_str()
        .unwrap()
        .to_string();
    client.send(&relay::attach(&session)).unwrap();
    (session, project)
}

/// A new session in a folder with the files of `with`, where `active` is the
/// user's profile.
fn new_session(name: &str, with: &[(&str, &str)], active: &str, more: Value) -> Engines {
    Engines::opened(name, with, &[], |scratch, client| {
        has_profiles(scratch, active);
        open(scratch, client, more)
    })
}

/// The notice the client gets.
fn notice(client: &Connection) -> String {
    loop {
        let record = next(client, "event")["record"].take();
        if record["method"] == "notify" {
            return record["message"].as_str().unwrap().into();
        }
    }
}

/// `said`, as the stand-in puts it in the line of its widget.
pub(super) fn in_a_line(said: &Value) -> String {
    let said = said.to_string();
    let line = json!(said[1..said.len() - 1]).to_string();
    line[1..line.len() - 1].into()
}

pub(super) fn applied(profile: &str, note: &str) -> String {
    let notes = json!([{"level": "info", "text": format!("bound.{note}")}]);
    in_a_line(
        &json!({"ok": true, "data": {"profile": profile, "mode": "session",
        "status": "applied", "notes": notes}}),
    )
}

impl Engines {
    /// What is said of `profile`, used in this session.
    fn use_profile(&self, profile: &str) -> String {
        let params = json!({"profile": profile, "mode": "session"});
        let mut said = self.desktop("apply_profile", params);
        assert_eq!(said["status"], "applied", "{said}");
        said["notes"][0]["text"].take().as_str().unwrap().into()
    }

    /// Its agent says that the profile of the session is `profile` now.
    fn binds(&self, kind: &str, profile: &str) {
        let event = json!({"kind": "event", "event": "profile_binding_changed", "data":
            {"kind": kind, "profile": profile, "origin": "session", "source": "external"}});
        let widget = json!({"type": "extension_ui_request", "id": "b", "method": "setWidget",
            "widgetKey": "gentle-desktop-rpc", "widgetLines": [event.to_string()]});
        self.file("emit", &format!("{widget}\n"));
        self.send("bound", json!({"type": "emit"}));
        self.answer("bound");
    }

    pub(super) fn runs_on(&self, agent: Value) {
        let entry = self.entry(|entry| entry.get("nextModel").is_none() && entry["agent"] == agent);
        assert_eq!(entry["state"], "idle", "{entry}");
    }
}

#[test]
#[cfg_attr(not(debug_assertions), ignore = "needs the test translator")]
fn a_new_session_begins_in_what_its_profile_needs() {
    for (active, agent, model) in [
        ("claude", json!("claude"), "claude-code/opus"),
        ("gemini", json!("antigravity"), "antigravity/gemini"),
    ] {
        let engines = new_session(&format!("prof-{active}"), &[], active, json!({}));
        let snapshot = next(&engines.client, "snapshot");
        let id = model.split_once('/').unwrap().1;
        assert_eq!(snapshot["state"]["model"]["id"], id);
        engines.runs_on(agent);
        // Nothing else was started first.
        assert_eq!(engines.started(), [engines.start_of(model, true)]);
    }
    for active in ["shell", "roles"] {
        let engines = new_session(&format!("prof-{active}"), &[], active, json!({}));
        next(&engines.client, "snapshot");
        engines.runs_on(Value::Null);
        assert_eq!(engines.started(), ["--mode rpc"]);
    }
}

#[test]
#[cfg_attr(not(debug_assertions), ignore = "needs the test translator")]
fn an_agent_that_is_asked_for_goes_before_the_profile() {
    let asked = json!({"agent": "antigravity"});
    let engines = new_session("prof-asked", &[], "claude", asked);
    next(&engines.client, "snapshot");
    engines.runs_on(json!("antigravity"));
    let agy = translator_args(&engines.scratch, "agy", "");
    assert_eq!(engines.started(), [agy]);
}

/// It opens the same, in Gentle Shell, and says why.
#[test]
#[cfg_attr(not(debug_assertions), ignore = "needs the test translator")]
fn a_profile_that_cannot_run_here_opens_gentle_shell_and_says_why() {
    let missing = "agent-rpc: claude was not found on your PATH: install it\n";
    for (at, (file, text, why)) in [
        (
            "fails-claude",
            missing,
            "claude was not found on your PATH: install it",
        ),
        ("refuses-opus", "", "Model not found: opus"),
    ]
    .into_iter()
    .enumerate()
    {
        let name = format!("prof-no{at}");
        // Nothing is said yet: no agent wrote the conversation.
        let with = [(file, text), ("unsaid", "")];
        let engines = new_session(&name, &with, "claude", json!({}));
        let said = notice(&engines.client);
        let expected = format!(
            "This session could not go on with claude-code/opus, so it stays in Gentle Shell: {why}"
        );
        assert_eq!(said, expected);
        engines.runs_on(Value::Null);
        assert_eq!(engines.started().len(), 2);
        assert_eq!(engines.started()[1], "--mode rpc");
        assert_eq!(engines.read("overlaps"), "");
        engines.send("p", json!({"type": "prompt", "message": "hi"}));
        engines.answer("p");
        assert!(engines.heard("\"hi\"")[0].starts_with("gentle-shell "));
        // Who comes later reads it too, until the session goes on.
        let other = engines.scratch.client();
        attach_for_sweep(&other, &engines.session);
        assert_eq!(notice(&other), expected);
        engines.file("emit", "{\"type\":\"agent_start\"}\n");
        engines.send("s", json!({"type": "emit"}));
        engines.answer("s");
        let third = engines.scratch.client();
        attach_for_sweep(&third, &engines.session);
        third
            .send(&relay::request(&engines.session, "x", json!({"type": "x"})))
            .unwrap();
        let came = Engines::until(&third, "x");
        let told = |m: &Value| m["record"]["method"] == "notify";
        assert!(!came.iter().any(told), "{came:?}");
    }
}

#[test]
#[cfg_attr(not(debug_assertions), ignore = "needs the test translator")]
fn profiles_that_cannot_be_read_open_gentle_shell_and_say_so() {
    let engines = Engines::opened("prof-bad", &[], &[], |scratch, client| {
        std::fs::write(scratch.0.join("gentle-ai/profiles.json"), "{").unwrap();
        open(scratch, client, json!({}))
    });
    let said = notice(&engines.client);
    assert!(said.contains("profiles.json"), "{said}");
    assert_eq!(engines.started(), ["--mode rpc"]);
}

#[test]
#[cfg_attr(not(debug_assertions), ignore = "needs the test translator")]
fn an_orchestrator_that_cannot_be_read_opens_gentle_shell_and_says_so() {
    for (name, model, why) in [
        ("prof-odd", json!(42), "\"orchestrator\""),
        ("prof-bare", json!("claude-code"), "\"claude-code\""),
    ] {
        let engines = Engines::opened(name, &[], &[], |scratch, client| {
            has_profiles(scratch, "claude");
            let file = scratch.0.join("gentle-ai/profiles.json");
            let saved = std::fs::read(&file).unwrap();
            let mut saved: Value = serde_json::from_slice(&saved).unwrap();
            saved["profiles"]["claude"]["orchestrator"]["model"] = model;
            std::fs::write(&file, saved.to_string()).unwrap();
            open(scratch, client, json!({}))
        });
        let said = notice(&engines.client);
        let began = "The profile of this session can't be used, so it began in Gentle Shell: ";
        assert!(said.starts_with(began) && said.contains(why), "{said}");
        assert_eq!(engines.started(), ["--mode rpc"]);
    }
}

/// What a project declares says which program runs, so it needs the user's
/// trust in its folder.
#[test]
#[cfg_attr(not(debug_assertions), ignore = "needs the test translator")]
fn a_folder_that_is_not_trusted_does_not_choose_what_runs() {
    for trusted in [false, true] {
        let name = format!("prof-trust{}", u8::from(trusted));
        // Its own folder of Gentle Shell: the user's trust isn't read.
        let home = std::env::temp_dir().join(format!("gss-home-{name}-{}", std::process::id()));
        std::fs::create_dir_all(&home).unwrap();
        let none = home.join("none.json");
        let env = [
            ("GENTLE_SHELL_HOME", home.to_str().unwrap()),
            ("GENTLE_SHELL_CONFIG", none.to_str().unwrap()),
        ];
        let engines = Engines::opened(&name, &[], &env, |scratch, client| {
            has_profiles(scratch, "shell");
            let project = std::fs::canonicalize(scratch.project().join("project")).unwrap();
            let pin = project.join(".pi/gentle-ai/profile.json");
            std::fs::create_dir_all(pin.parent().unwrap()).unwrap();
            let declares = json!({"kind": "gentle-pi.agent_model_profile_pin", "version": 1,
                "profile": "claude"});
            std::fs::write(pin, declares.to_string()).unwrap();
            let folders = json!({project.to_str().unwrap(): trusted});
            std::fs::write(home.join("trust.json"), folders.to_string()).unwrap();
            open(scratch, client, json!({}))
        });
        next(&engines.client, "snapshot");
        let agent = if trusted {
            json!("claude")
        } else {
            Value::Null
        };
        engines.runs_on(agent);
        assert_eq!(engines.started().len(), 1);
        let _ = std::fs::remove_dir_all(home);
    }
}

/// Each way: the profile is kept first, then what runs the session changes
/// as with a model, and nobody reads that it stays.
#[test]
#[cfg_attr(not(debug_assertions), ignore = "needs the test translator")]
fn use_in_this_session_changes_what_runs_it() {
    let engines = Engines::new("prof-use", &[("mode-gentle-shell", "auto")]);
    let mut starts = vec!["--mode rpc".to_string()];
    for (profile, model, agent) in [
        ("claude", "claude-code/opus", json!("claude")),
        ("gemini", "antigravity/gemini", json!("antigravity")),
        ("claude", "claude-code/opus", json!("claude")),
        ("shell", "openai/gpt-9", Value::Null),
        ("gemini", "antigravity/gemini", json!("antigravity")),
        ("shell", "openai/gpt-9", Value::Null),
    ] {
        engines.file(
            "applies",
            &applied(profile, &format!("\n{model} {NOT_THERE}")),
        );
        let said = engines.use_profile(profile);
        assert_eq!(
            said,
            format!("bound.\nThis session goes on with {model} once its work ends.")
        );
        // Written right after, it is for the new one.
        engines.send("p", json!({"type": "prompt", "message": "after"}));
        engines.answer("p");
        engines.runs_on(agent);
        starts.push(engines.start_of(model, false));
        assert_eq!(engines.started(), starts);
        let name = ["claude ", "agy ", "gentle-shell "];
        let name = name[match model.split_once('/').unwrap().0 {
            "claude-code" => 0,
            "antigravity" => 1,
            _ => 2,
        }];
        assert!(engines.heard("after").last().unwrap().starts_with(name));
        // What the user allows is the session's, whatever its profile.
        assert_eq!(engines.told(name.trim()), "auto");
    }
    assert_eq!(engines.read("overlaps"), "");
}

/// It says why, and the session goes on as it was.
#[test]
#[cfg_attr(not(debug_assertions), ignore = "needs the test translator")]
fn a_profile_whose_agent_cannot_start_leaves_the_session_as_it_was() {
    let engines = Engines::new("prof-back", &[("fails-claude", "agent-rpc: no claude\n")]);
    let note = format!("\nclaude-code/opus {NOT_THERE}");
    engines.file("applies", &applied("claude", &note));
    engines.use_profile("claude");
    assert_eq!(
        notice(&engines.client),
        "This session could not go on with claude-code/opus, so it stays in Gentle Shell: \
         no claude"
    );
    engines.runs_on(Value::Null);
    let back = engines.start_of("openai/first", false);
    assert_eq!(engines.started().last(), Some(&back));
}

/// What Gentle Shell says of a model of its own stays: nothing else runs it.
#[test]
#[cfg_attr(not(debug_assertions), ignore = "needs the test translator")]
fn a_model_that_nobody_has_changes_nothing() {
    let engines = Engines::new("prof-none", &[]);
    for note in [
        format!("\nopenai/gpt-0 {NOT_THERE}"),
        "\nThis session now runs on openai/gpt-9.".into(),
        String::new(),
    ] {
        engines.file("applies", &applied("shell", &note));
        assert_eq!(engines.use_profile("shell"), format!("bound.{note}"));
    }
    let refused = json!({"ok": true, "data": {"status": "not_applied", "notes": [
        {"level": "warning", "text": format!("claude-code/opus {NOT_THERE}")}]}});
    engines.file("applies", &in_a_line(&refused));
    let params = json!({"profile": "claude", "mode": "session"});
    let said = engines.desktop("apply_profile", params);
    assert_eq!(said, refused["data"]);
    quiet();
    assert_eq!(engines.started(), ["--mode rpc"]);
}

/// With nothing said there is no file that keeps the profile: the server
/// tells it to what starts next, whatever that is.
#[test]
#[cfg_attr(not(debug_assertions), ignore = "needs the test translator")]
fn a_session_without_messages_keeps_its_profile() {
    let engines = Engines::new("prof-new", &[("unsaid", "")]);
    let told = |engines: &Engines| -> Vec<String> {
        let heard = engines.heard("apply_profile");
        let of = |line: &String| {
            assert!(line.contains(r#"\"profile\":\"shell\""#), "{line}");
            assert!(line.contains(r#"\"mode\":\"session\""#), "{line}");
            line.split_once(' ').unwrap().0.into()
        };
        heard.iter().map(of).collect()
    };
    engines.binds("explicit", "shell");
    engines.send("m", set_model("claude-code/opus"));
    assert_eq!(engines.answer("m")["success"], true);
    assert_eq!(told(&engines), ["claude"]);
    engines.send("m", set_model("openai/gpt-9"));
    assert_eq!(engines.answer("m")["success"], true);
    assert_eq!(told(&engines), ["claude", "gentle-shell"]);
    // Gentle Shell takes the profile's model with it: the one chosen is last.
    let lines = engines.read("lines");
    let lines: Vec<_> = lines.lines().collect();
    let last = |what: &str| lines.iter().rposition(|line| line.contains(what)).unwrap();
    assert!(last("apply_profile") < last(r#""type":"set_model""#));
    quiet();
    hibernated(&engines.client, &engines.session);
    engines.send("w", json!({"type": "get_state"}));
    engines.answer("w");
    assert_eq!(told(&engines).len(), 3);
    let engines = engines.restart();
    engines.send("w", json!({"type": "get_state"}));
    engines.answer("w");
    assert_eq!(told(&engines).len(), 4);
    // Cleared, there is none to tell.
    engines.binds("inherited", "shell");
    engines.send("m", set_model("claude-code/opus"));
    assert_eq!(engines.answer("m")["success"], true);
    assert_eq!(told(&engines).len(), 4);
}

/// Its file says it otherwise.
#[test]
#[cfg_attr(not(debug_assertions), ignore = "needs the test translator")]
fn a_conversation_with_messages_says_its_profile_itself() {
    let engines = Engines::new("prof-file", &[]);
    waiting_for_its_file(&engines.scratch);
    engines.binds("explicit", "shell");
    engines.send("m", set_model("claude-code/opus"));
    assert_eq!(engines.answer("m")["success"], true);
    assert_eq!(engines.heard("apply_profile"), [] as [&str; 0]);
}

#[test]
#[cfg_attr(not(debug_assertions), ignore = "needs the test translator")]
fn a_conversation_that_is_resumed_goes_on_in_what_ran_it_last() {
    let entry = |at: usize, entry: Value| {
        let mut entry = entry;
        entry["id"] = json!(format!("e{at}"));
        let before = at.checked_sub(1).map(|at| format!("e{at}"));
        entry["parentId"] = json!(before);
        entry
    };
    let model =
        |provider: &str| json!({"type": "model_change", "provider": provider, "modelId": "m"});
    let reply = |provider: &str| {
        json!({"type": "message", "message": {"role": "assistant",
            "provider": provider, "api": "x", "content": []}})
    };
    let engine = |kind: &str| {
        json!({"type": "custom", "customType": "gentle-agent.engine",
            "data": {"kind": kind, "session": "n"}})
    };
    for (at, (kind, entries, last, asked)) in [
        ("", vec![model("openai"), reply("openai")], None, None),
        (
            "",
            vec![reply("openai"), engine("claude")],
            Some("claude"),
            None,
        ),
        (
            "claude",
            vec![reply("claude-code"), engine("agy"), reply("antigravity")],
            Some("agy"),
            None,
        ),
        (
            "claude",
            vec![reply("claude-code"), model("openai")],
            None,
            None,
        ),
        // Of before there were entries of each agent's own.
        (
            "claude",
            vec![json!({"type": "message", "message": {"role": "assistant",
                "provider": "anthropic", "content": []}})],
            Some("claude"),
            None,
        ),
        (
            "claude",
            vec![reply("claude-code")],
            Some("agy"),
            Some("antigravity"),
        ),
    ]
    .into_iter()
    .enumerate()
    {
        let mut header = json!({"type": "session", "version": 3, "id": "s",
            "timestamp": "2026-01-01T00:00:00.000Z", "cwd": "/w"});
        if !kind.is_empty() {
            header["gentleAgent"] = json!({"kind": kind});
        }
        let mut text = format!("{header}\n");
        for (at, one) in entries.into_iter().enumerate() {
            text += &format!("{}\n", entry(at, one));
        }
        let engines = Engines::opened(&format!("prof-res{at}"), &[], &[], |scratch, client| {
            // Which says nothing of a conversation there was already.
            has_profiles(scratch, "gemini");
            let project = std::fs::canonicalize(scratch.project().join("project")).unwrap();
            let file = project.join("conversation.jsonl");
            std::fs::write(&file, text).unwrap();
            let mut more = json!({"resume": file});
            if let Some(agent) = asked {
                more["agent"] = json!(agent);
            }
            open(scratch, client, more)
        });
        next(&engines.client, "snapshot");
        let file = engines.project.join("conversation.jsonl");
        let resume = format!(" --session {}", file.display());
        let expected = match last {
            Some(agent) => translator_args(&engines.scratch, agent, &resume),
            None => format!("--mode rpc{resume}"),
        };
        assert_eq!(engines.started(), [expected], "{at}");
        if at != 0 {
            continue;
        }
        // The same in a tab that goes to another conversation.
        let claudes = engines.project.join("claudes.jsonl");
        let header = json!({"type": "session", "version": 3, "id": "s",
            "gentleAgent": {"kind": "claude"}});
        std::fs::write(&claudes, format!("{header}\n")).unwrap();
        for (file, agent) in [(&claudes, json!("claude")), (&file, Value::Null)] {
            let folder = engines.project.to_str().unwrap();
            let restart = relay::restart(&engines.session, folder, None, file.to_str());
            engines.client.send(&restart).unwrap();
            engines.runs_on(agent);
        }
    }
}

/// The user thinks better of it before the work ends, as with a model
/// (`a_second_choice_takes_the_place_of_the_one_that_waits`).
#[test]
#[cfg_attr(not(debug_assertions), ignore = "needs the test translator")]
fn a_profile_of_what_runs_it_drops_the_change_that_waits() {
    let engines = Engines::new("prof-better", &[]);
    engines.emit("s", &[json!({"type": "agent_start"})]);
    let note = format!("\nclaude-code/opus {NOT_THERE}");
    engines.file("applies", &applied("claude", &note));
    engines.use_profile("claude");
    engines.entry(|entry| entry["nextModel"] == "claude-code/opus");
    // Gentle Shell has this one's model: it takes it by itself.
    engines.file(
        "applies",
        &applied("shell", "\nThis session now runs on openai/gpt-9."),
    );
    engines.use_profile("shell");
    engines.stays_in_gentle_shell();
}

impl Engines {
    /// Its work ends, and nothing waited for that.
    fn stays_in_gentle_shell(&self) {
        self.entry(|entry| entry.get("nextModel").is_none());
        self.emit("e", &[json!({"type": "agent_settled"})]);
        self.entry(|entry| entry["state"] == "idle");
        self.runs_on(Value::Null);
        assert_eq!(self.started().len(), 1);
    }
}

/// The profile has a model too: the one the user chose before isn't wanted.
#[test]
#[cfg_attr(not(debug_assertions), ignore = "needs the test translator")]
fn a_profile_of_what_runs_it_drops_the_model_that_was_chosen() {
    let engines = Engines::new("prof-instead", &[]);
    engines.emit("s", &[json!({"type": "agent_start"})]);
    engines.choose("m", "claude-code/opus");
    engines.entry(|entry| entry["nextModel"] == "claude-code/opus");
    engines.file(
        "applies",
        &applied("shell", "\nThis session now runs on openai/gpt-9."),
    );
    let using = json!({"schema": "gentle-shell.desktop-rpc/v1", "requestId": "u",
        "method": "apply_profile", "params": {"profile": "shell", "mode": "session"}});
    let using = relay::desktop(&engines.session, "u", &using.to_string());
    engines.client.send(&using).unwrap();
    let record = engines.answer("m");
    assert_eq!(record["success"], false, "{record}");
    assert_eq!(record["error"], "Another model was chosen instead");
    engines.stays_in_gentle_shell();
}

#[test]
#[cfg_attr(not(debug_assertions), ignore = "needs the test translator")]
fn a_profile_without_a_model_drops_the_change_of_the_one_before() {
    let engines = Engines::new("prof-none-now", &[]);
    engines.emit("s", &[json!({"type": "agent_start"})]);
    let note = format!("\nclaude-code/opus {NOT_THERE}");
    engines.file("applies", &applied("claude", &note));
    engines.use_profile("claude");
    engines.entry(|entry| entry["nextModel"] == "claude-code/opus");
    engines.file("applies", &applied("roles", ""));
    engines.use_profile("roles");
    engines.stays_in_gentle_shell();
}

/// It has no model: the one the user chose still comes.
#[test]
#[cfg_attr(not(debug_assertions), ignore = "needs the test translator")]
fn a_profile_without_a_model_leaves_the_one_that_was_chosen() {
    let engines = Engines::new("prof-keeps", &[]);
    engines.emit("s", &[json!({"type": "agent_start"})]);
    engines.choose("m", "claude-code/opus");
    engines.entry(|entry| entry["nextModel"] == "claude-code/opus");
    engines.file("applies", &applied("roles", ""));
    engines.use_profile("roles");
    engines.emit("e", &[json!({"type": "agent_settled"})]);
    assert_eq!(engines.answer("m")["success"], true);
    engines.runs_on(json!("claude"));
}
