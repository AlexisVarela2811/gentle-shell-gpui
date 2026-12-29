//! Claude and Antigravity don't read the user's profiles: in a session of
//! theirs a Gentle Shell started only for that answers.

use super::engines::Engines;
use super::profiles::{applied, in_a_line};
use super::*;

const UNSUPPORTED: &str =
    r#"\"ok\":false,\"error\":{\"code\":\"unsupported_method\",\"message\":\"no\"}"#;

/// How the Gentle Shell that only answers is started: as a tab's, with no
/// conversation, and no word about trust in the folder.
const ONLY_ANSWERS: &str = "--mode rpc --no-session";

/// A session on `agent`, in a folder with the files of `with`.
fn on(agent: &str, name: &str, with: &[(&str, &str)]) -> Engines {
    Engines::opened(name, with, &[], |scratch, client| {
        let project = std::fs::canonicalize(scratch.project().join("project")).unwrap();
        let session = open_agent(client, &project, agent);
        attach_for_sweep(client, &session);
        (session, project)
    })
}

impl Engines {
    /// The whole answer to a Desktop request, or the `error` that came
    /// instead.
    fn says(&self, method: &str, params: Value) -> Value {
        let payload = json!({"schema": "gentle-shell.desktop-rpc/v1", "requestId": method,
            "method": method, "params": params});
        let ask = relay::desktop(&self.session, method, &payload.to_string());
        self.client.send(&ask).unwrap();
        let (mut said, mut taken) = (Value::Null, false);
        while said.is_null() || !taken {
            let message = plain::first_message(&self.client, Duration::from_secs(20))
                .unwrap_or_else(|| panic!("no answer to {method}: {said}"));
            match message["type"].as_str() {
                Some("error") => return message,
                Some("response") if message["id"] == method => {
                    assert_eq!(message["session"], *self.session);
                    assert_eq!(message["record"]["success"], true, "{message}");
                    taken = true;
                }
                Some("event") => {
                    let line = message["record"]["widgetLines"][0].as_str();
                    let line: Value = serde_json::from_str(line.unwrap_or("{}")).unwrap();
                    if line["requestId"] == method {
                        said = line;
                    }
                }
                _ => {}
            }
        }
        said
    }

    /// Who was asked `method` last.
    fn asked_last(&self, method: &str) -> String {
        let heard = self.heard(&format!(r#"\"method\":\"{method}\""#));
        let last = heard.last().and_then(|line| line.split_once(' '));
        last.map(|(who, _)| who.into()).unwrap_or_default()
    }

    /// Waits until only `left` of the agents run.
    fn come_down_to(&self, left: usize) {
        let until = std::time::Instant::now() + Duration::from_secs(60);
        while running_agents(&self.scratch) != left {
            assert!(std::time::Instant::now() < until, "it did not end");
            std::thread::sleep(Duration::from_millis(200));
        }
    }
}

#[test]
#[cfg_attr(not(debug_assertions), ignore = "needs the test translator")]
fn a_session_of_another_agent_reads_and_saves_the_profiles() {
    for (agent, name) in [("claude", "claude"), ("antigravity", "agy")] {
        let engines = on(agent, &format!("lib-{name}"), &[]);
        let own = json!({"ok": true, "data": {"methods": ["capabilities", "apply_profile"],
            "events": ["profile_applied"]}});
        engines.file(&format!("says-{name}-capabilities"), &in_a_line(&own));
        let said = engines.says("capabilities", json!({}));
        let all = json!([
            "capabilities",
            "apply_profile",
            "get_config",
            "set_config",
            "list_agent_definitions",
            "save_profile"
        ]);
        assert_eq!(said["data"]["methods"], all);
        assert_eq!(said["data"]["events"], own["data"]["events"]);
        // Nothing starts until it is needed.
        assert_eq!(engines.started().len(), 1);

        let store = |store: &str| {
            json!({"ok": true, "data": {"store": store, "status": "ok",
            "value": {"active": "work", "profiles": {"work": {}}}}})
        };
        let busy = json!({"ok": false, "error":
            {"code": "profile_apply_busy", "message": "Another profile apply is in progress"}});
        for (method, params, answer) in [
            (
                "get_config",
                json!({"store": "profiles"}),
                store("profiles"),
            ),
            ("get_config", json!({"store": "pins"}), store("pins")),
            (
                "set_config",
                json!({"store": "profiles", "data": {}}),
                store("profiles"),
            ),
            (
                "set_config",
                json!({"store": "profile_fallbacks", "data": {}}),
                store("profile_fallbacks"),
            ),
            (
                "set_config",
                json!({"store": "pins", "data": {"source": "local", "profile": "work"}}),
                store("pins"),
            ),
            (
                "set_config",
                json!({"store": "pins", "data": {"source": "repo", "profile": null}}),
                store("pins"),
            ),
            (
                "list_agent_definitions",
                json!({}),
                json!({"ok": true, "data": {"agents": [{"name": "worker"}]}}),
            ),
            ("save_profile", json!({"profile": "work"}), busy),
        ] {
            engines.file(&format!("says-gentle-shell-{method}"), &in_a_line(&answer));
            let mut expected = answer;
            expected["requestId"] = json!(method);
            assert_eq!(engines.says(method, params), expected);
            assert_eq!(engines.asked_last(method), "gentle-shell");
        }
        // One for all, which ends when nobody asks any more.
        let of_session = translator_args(&engines.scratch, name, "");
        assert_eq!(engines.started(), [&*of_session, ONLY_ANSWERS]);
        engines.come_down_to(1);
        assert_eq!(engines.read("stops"), "gentle-shell\n");
        let entry = engines.entry(|_| true);
        assert_eq!(
            (&entry["agent"], &entry["state"]),
            (&json!(agent), &json!("idle"))
        );
        // And another one starts for whoever asks later.
        engines.says("get_config", json!({"store": "profiles"}));
        assert_eq!(engines.started().len(), 3);
    }
}

#[test]
#[cfg_attr(not(debug_assertions), ignore = "needs the test translator")]
fn the_profiles_are_read_without_waking_a_session() {
    let engines = on(
        "claude",
        "lib-asleep",
        &[("says-gentle-shell-get_config", r#"\"ok\":true"#)],
    );
    engines.sleep();
    let said = engines.says("get_config", json!({"store": "profiles"}));
    assert_eq!(said["ok"], true, "{said}");
    let entry = engines.entry(|_| true);
    assert_eq!(entry["hibernated"], true, "{entry}");
    assert_eq!(engines.started().len(), 2);
}

/// Making a profile the default is the user's; using it, the session's.
#[test]
#[cfg_attr(not(debug_assertions), ignore = "needs the test translator")]
fn a_profile_is_made_the_default_and_the_session_stays_as_it_is() {
    let engines = on("claude", "lib-default", &[]);
    // As if it were for this session, which would go on with that model.
    let note = "\nopenai/gpt-9 is not in the model catalog; this session keeps its current model.";
    engines.file("applies", &applied("work", note));
    let said = engines.says(
        "apply_profile",
        json!({"profile": "work", "mode": "default"}),
    );
    assert_eq!(said["data"]["status"], "applied", "{said}");
    assert_eq!(said["data"]["notes"][0]["text"], format!("bound.{note}"));
    assert_eq!(engines.asked_last("apply_profile"), "gentle-shell");
    // What Gentle Shell asks before it goes to who asked, and its answer back.
    let asks = json!({"ok": true, "data": {"profile": "work", "mode": "default",
        "status": "confirmation_required", "title": "Sure?", "message": "It writes.",
        "confirmation": "9b07"}});
    engines.file("applies", &in_a_line(&asks));
    let said = engines.says(
        "apply_profile",
        json!({"profile": "work", "mode": "default", "confirmation": "0000"}),
    );
    assert_eq!(said["data"], asks["data"]);
    let heard = engines.heard("apply_profile");
    assert!(heard.last().unwrap().contains("0000"), "{heard:?}");
    engines.runs_on(json!("claude"));
    assert_eq!(engines.started().len(), 2);
    let kept = json!({"ok": true, "data": {"kind": "inherited", "profile": "before"}});
    engines.file("says-claude-get_profile_binding", &in_a_line(&kept));
    let said = engines.says("get_profile_binding", json!({}));
    assert_eq!(said["data"], kept["data"]);

    engines.file("applies", &applied("work", ""));
    for params in [
        json!({"profile": "work", "mode": "session"}),
        json!({"profile": "work"}),
        json!({"profile": "work", "mode": "other"}),
    ] {
        // So that the last one is of this.
        engines.file("lines", "");
        engines.says("apply_profile", params);
        assert_eq!(engines.asked_last("apply_profile"), "claude");
    }
}

/// The conversation has it, so its agent clears it: only the roles change.
#[test]
#[cfg_attr(not(debug_assertions), ignore = "needs the test translator")]
fn clearing_the_profile_of_a_session_is_its_agents() {
    let engines = on("claude", "lib-clear", &[]);
    let done = json!({"ok": true, "data": {"status": "cleared", "changed": true,
        "binding": {"kind": "inherited", "profile": "shell", "origin": "global"}}});
    engines.file("says-claude-clear_profile_binding", &in_a_line(&done));
    let said = engines.says("clear_profile_binding", json!({}));
    assert_eq!(said["data"], done["data"]);
    assert_eq!(engines.asked_last("clear_profile_binding"), "claude");
    engines.runs_on(json!("claude"));
    assert_eq!(engines.started().len(), 1);
}

#[test]
#[cfg_attr(not(debug_assertions), ignore = "needs the test translator")]
fn no_other_setting_is_read_nor_saved() {
    let engines = on(
        "claude",
        "lib-other",
        &[("says-claude-get_config", UNSUPPORTED)],
    );
    let said = engines.says("get_config", json!({"store": "persona"}));
    assert_eq!(said["error"]["code"], "unsupported_method");
    assert_eq!(engines.asked_last("get_config"), "claude");
    for store in ["models", "persona"] {
        let said = engines.says("set_config", json!({"store": store, "data": {}}));
        assert_eq!(said["ok"], false);
        assert_eq!(
            said["error"],
            json!({"code": "read_only", "message":
                "A session on Claude or Antigravity saves only what its Profiles screen does"})
        );
    }
    assert_eq!(engines.heard("set_config"), [] as [&str; 0]);
    assert_eq!(engines.started().len(), 1);
}

#[test]
#[cfg_attr(not(debug_assertions), ignore = "needs the test translator")]
fn a_gentle_shell_that_cannot_start_says_why_and_is_tried_again() {
    let with = [
        ("fails-gentle-shell", "warning\nno Node here\n"),
        ("says-gentle-shell-get_config", r#"\"ok\":true"#),
    ];
    let engines = on("claude", "lib-fails", &with);
    let read = || engines.says("get_config", json!({"store": "profiles"}));
    assert_eq!(
        read(),
        json!({"type": "error", "session": engines.session, "id": "get_config",
            "message": "Gentle Shell could not answer: no Node here"})
    );
    std::fs::remove_file(engines.project.join("fails-gentle-shell")).unwrap();
    assert_eq!(read()["ok"], true);
    engines.runs_on(json!("claude"));
}

/// A session of Gentle Shell answers itself, as always.
#[test]
#[cfg_attr(not(debug_assertions), ignore = "needs the test translator")]
fn a_gentle_shell_session_answers_for_itself() {
    let engines = Engines::new("lib-own", &[]);
    let own = json!({"ok": true, "data": {"methods": ["capabilities"]}});
    for method in ["capabilities", "set_config"] {
        engines.file(&format!("says-gentle-shell-{method}"), &in_a_line(&own));
        let said = engines.says(method, json!({"store": "pins"}));
        assert_eq!(said["data"], own["data"]);
    }
    assert_eq!(engines.started(), ["--mode rpc"]);
}

#[test]
#[cfg_attr(not(debug_assertions), ignore = "needs the test translator")]
fn a_server_that_stops_ends_it_too() {
    let engines = on(
        "claude",
        "lib-stop",
        &[("says-gentle-shell-get_config", r#"\"ok\":true"#)],
    );
    engines.says("get_config", json!({"store": "profiles"}));
    let stopped = engines.scratch.command("stop").output().unwrap();
    assert!(stopped.status.success(), "{stopped:?}");
    assert!(engines.read("stops").contains("gentle-shell\n"));
    assert_eq!(running_agents(&engines.scratch), 0);
}
