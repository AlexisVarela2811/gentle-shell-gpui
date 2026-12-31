//! The conversations of this machine that `/resume` lists and opens in a tab of
//! another: Desktop RPC's `list_sessions` and `switch_session`.

use std::path::{Path, PathBuf};

use gentle_core::sessions::session_dir_name;
use pi_rpc::desktop_rpc::{SessionList, SwitchSessionResult};
use serde_json::{Value, json};

use crate::claude::{answers, want_user};
use crate::stand_in::*;

/// Writes the conversation `id` of the agent `kind` in `cwd`, last used at `at`.
fn saved(sessions: &Path, kind: Value, cwd: &Path, id: &str, at: i64, more: &[Value]) -> PathBuf {
    let dir = sessions.join(session_dir_name(cwd));
    std::fs::create_dir_all(&dir).unwrap();
    let header = json!({"type": "session", "version": 3, "id": id, "cwd": cwd,
        "timestamp": "2026-01-01T00:00:00.000Z", "gentleAgent": kind});
    let first = json!({"type": "message", "id": "1", "parentId": null, "message":
        {"role": "user", "content": format!("About\n  {id}"), "timestamp": at - 5}});
    let last = json!({"type": "message", "id": "2", "parentId": "1", "message":
        {"role": "assistant", "content": [text("Yes")], "timestamp": at}});
    let lines = [header, first, last]
        .into_iter()
        .chain(more.iter().cloned());
    let lines: String = lines.map(|line| format!("{line}\n")).collect();
    let file = dir.join(format!("x_{id}.jsonl"));
    std::fs::write(&file, lines).unwrap();
    file
}

fn claudes() -> Value {
    json!({"kind": "claude", "session": "native"})
}

fn list(pi: &mut Translator, params: Value) -> SessionList {
    let mut answer = pi.desktop("list_sessions", params);
    assert_eq!(answer["ok"], true, "{answer}");
    serde_json::from_value(answer["data"].take()).unwrap()
}

fn ids(list: &SessionList) -> Vec<&str> {
    list.sessions.iter().map(|session| &*session.id).collect()
}

fn refused(pi: &mut Translator, method: &str, params: Value) -> String {
    let answer = pi.desktop(method, params);
    assert_eq!(answer["ok"], false, "{answer}");
    // No folder of this machine goes out.
    let message = answer["error"]["message"].as_str().unwrap();
    assert!(!message.contains(['/', '\\']), "{message}");
    answer["error"]["code"].as_str().unwrap().into()
}

#[test]
fn it_lists_its_own_conversations_of_the_project_and_of_all() {
    let folder = Folder::of("claude");
    let sessions = folder.dir.join("sessions");
    let other = folder.dir.join("other");
    let work = &folder.work;
    let named = |name: &str| json!({"type": "session_info", "id": "n", "name": name});
    let more = [named("Old name"), named(" Release  prep ")];
    saved(&sessions, claudes(), work, "one", 1_000, &more);
    saved(
        &sessions,
        claudes(),
        work,
        "two",
        3_000,
        &[named("x"), named("")],
    );
    saved(&sessions, claudes(), &other, "far", 2_000, &[]);
    // Not claude's, nor the user's.
    saved(&sessions, json!({"kind": "agy"}), work, "agys", 9_000, &[]);
    saved(&sessions, Value::Null, work, "pis", 9_000, &[]);
    let children = folder.dir.join("child-sessions");
    saved(&children, claudes(), work, "child", 9_000, &[]);
    let project = sessions.join(session_dir_name(work));
    std::fs::write(project.join("broken.jsonl"), "{").unwrap();

    let mut pi = folder.start();
    let capabilities = pi.desktop("capabilities", json!({}));
    let methods = capabilities["data"]["methods"].as_array().unwrap();
    for method in ["list_sessions", "switch_session"] {
        assert!(methods.contains(&json!(method)), "{method}");
    }
    let mine = list(&mut pi, json!({}));
    assert_eq!(ids(&mine), ["two", "one"]);
    assert_eq!(mine.next_cursor, None);
    let [two, one] = &mine.sessions[..] else {
        panic!("{mine:?}");
    };
    assert_eq!((two.name.as_deref(), two.modified), (None, 3_000));
    assert_eq!(one.name.as_deref(), Some("Release prep"));
    assert_eq!((&*one.first_message, &*one.project), ("About one", "work"));
    assert_eq!((one.message_count, one.current), (Some(2), false));

    let all = list(&mut pi, json!({"scope": "all"}));
    assert_eq!(ids(&all), ["two", "far", "one"]);
    assert_eq!(all.sessions[1].project, "other");
}

#[test]
fn a_page_goes_on_where_the_last_ended() {
    let folder = Folder::of("claude");
    let sessions = folder.dir.join("sessions");
    let long = "é ".repeat(300);
    let said = json!({"type": "message", "id": "0", "message": {"role": "user",
        "content": long, "timestamp": 1}});
    for (id, at) in [("a", 10), ("b", 20), ("c", 20), ("d", 30)] {
        saved(&sessions, claudes(), &folder.work, id, at, &[]);
    }
    let mut pi = folder.start();
    let first = list(&mut pi, json!({"limit": 2}));
    assert_eq!(ids(&first), ["d", "b"]);
    // One saved meanwhile neither shifts nor repeats any.
    let file = saved(&sessions, claudes(), &folder.work, "new", 40, &[]);
    let next = list(&mut pi, json!({"limit": 2, "cursor": first.next_cursor}));
    assert_eq!(ids(&next), ["c", "a"]);
    assert_eq!(next.next_cursor, None);

    // The first message goes out cut.
    let whole = std::fs::read_to_string(&file).unwrap();
    let (header, _) = whole.split_once('\n').unwrap();
    std::fs::write(&file, format!("{header}\n{said}\n")).unwrap();
    let cut = list(&mut pi, json!({"limit": 1, "scope": "all"}));
    let new = list(&mut pi, json!({}));
    assert_eq!(ids(&cut), ["d"]);
    let new = new
        .sessions
        .iter()
        .find(|session| session.id == "new")
        .unwrap();
    assert_eq!(new.first_message.chars().count(), 200);
    assert!(new.first_message.ends_with('…'));

    for params in [
        json!({"limit": 0}),
        json!({"limit": 51}),
        json!({"limit": 1.5}),
        json!({"scope": "mine"}),
        json!({"cursor": "not one"}),
        json!({"cursor": 7}),
        json!({"query": "a"}),
    ] {
        assert_eq!(refused(&mut pi, "list_sessions", params), "invalid_request");
    }
}

#[test]
fn one_opens_by_its_id() {
    let folder = Folder::of("claude");
    folder.script(1, &answers("Hi"));
    let sessions = folder.dir.join("sessions");
    let file = saved(&sessions, claudes(), &folder.work, "one", 1_000, &[]);
    saved(
        &sessions,
        json!({"kind": "agy"}),
        &folder.work,
        "agys",
        1_000,
        &[],
    );
    saved(
        &sessions,
        claudes(),
        &folder.dir.join("other"),
        "far",
        1_000,
        &[],
    );
    let mut pi = folder.start();
    pi.prompt("hello");
    pi.settled();
    let current = pi.get(json!({"type": "get_state"}))["sessionId"].clone();
    let listed = list(&mut pi, json!({}));
    let shown = listed.sessions.iter().find(|session| session.current);
    assert_eq!(
        shown.map(|session| json!(session.id)),
        Some(current.clone())
    );

    for (params, code) in [
        (json!({}), "invalid_request"),
        (json!({"id": ""}), "invalid_request"),
        (json!({"id": "one", "sessionPath": "x"}), "invalid_request"),
        (json!({"id": "gone"}), "not_found"),
        (json!({"id": "agys"}), "not_found"),
        (json!({"id": "far"}), "not_found"),
        // Found, but its agent would have to run in another folder.
        (json!({"id": "far", "scope": "all"}), "sessions_unavailable"),
    ] {
        assert_eq!(refused(&mut pi, "switch_session", params), code);
    }
    assert_eq!(pi.get(json!({"type": "get_state"}))["sessionId"], current);

    let mut switch = |id: &Value| -> SwitchSessionResult {
        let mut answer = pi.desktop("switch_session", json!({"id": id}));
        assert_eq!(answer["ok"], true, "{answer}");
        serde_json::from_value(answer["data"].take()).unwrap()
    };
    let same = switch(&current);
    assert_eq!((json!(same.id), same.changed), (current, false));
    let one = switch(&json!("one"));
    assert_eq!((&*one.id, one.changed, one.cancelled), ("one", true, false));
    assert_eq!(pi.file(), file);
    pi.get(json!({"type": "get_available_models"}));
    assert!(folder.read("args").contains("--resume\nnative\n"));
    assert!(folder.agent_ends(1));
}

/// Reading them all can take long: the turn goes on meanwhile.
#[test]
fn it_lists_while_the_agent_works() {
    let folder = Folder::of("claude");
    folder.script(1, &[want_user("p"), json!({"want": {"never": 1}})]);
    let sessions = folder.dir.join("sessions");
    saved(&sessions, claudes(), &folder.work, "one", 1_000, &[]);
    let mut pi = folder.start();
    pi.prompt("work");
    let listed = list(&mut pi, json!({}));
    assert!(ids(&listed).contains(&"one"));
}
