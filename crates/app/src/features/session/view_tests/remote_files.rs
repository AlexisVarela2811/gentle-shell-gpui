//! Files dropped on a remote tab: their bytes go to the machine running the
//! session through `save_file`, and the host path comes back to attach.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use gpui_kit::{AppContext as _, Entity, TestAppContext, VisualTestContext};
use pi_rpc::remote::relay;
use serde_json::{Value, json};

use super::super::SessionView;
use super::super::attachments::{self, RemoteError};
use super::remote_profiles::Played;
use super::*;

const HOST_PATH: &str = "/srv/gentle/uploads/7/abc/report.pdf";

fn temp_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "gs-remote-drop-{tag}-{}-{:?}",
        std::process::id(),
        std::thread::current().id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn remote_tab(
    cwd: PathBuf,
    cx: &mut TestAppContext,
) -> (Entity<SessionView>, &mut VisualTestContext) {
    cx.update(|cx| {
        gpui_kit::init(cx);
        cx.set_reduce_motion(true);
    });
    let mut built = None;
    let (_root, cx) = cx.add_window_view(|window, cx| {
        let tab = cx.new(|cx| {
            let at = crate::features::remote::SessionRef {
                machine: "ssh://me@studio".into(),
                machine_name: "studio".into(),
                session: "7".into(),
                title: "agent".into(),
            };
            let mut view = SessionView::new_remote(cwd, at, window, cx);
            view.backend.started = true;
            view
        });
        built = Some(tab.clone());
        gpui_kit::base::Root::new(tab, window, cx)
    });
    (built.expect("the remote tab was built"), cx)
}

fn wait_until(
    cx: &mut VisualTestContext,
    what: &str,
    mut done: impl FnMut(&mut VisualTestContext) -> bool,
) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while !done(cx) {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        cx.executor().advance_clock(Duration::from_millis(20));
        cx.run_until_parked();
        std::thread::sleep(Duration::from_millis(2));
    }
}

fn relay_response(message: &Value, command: &str, data: Value, error: Option<&str>) -> Value {
    let mut record = json!({
        "type": "response",
        "command": command,
        "success": error.is_none(),
        "data": data,
    });
    if let Some(error) = error {
        record["error"] = json!(error);
    }
    relay::response(
        message["session"].as_str().unwrap_or("7"),
        message["id"].as_str().unwrap_or_default(),
        record,
    )
}

fn snapshot_for(message: &Value) -> Value {
    relay::snapshot(
        message["session"].as_str().unwrap_or("7"),
        json!([]),
        json!({}),
        Vec::new(),
    )
}

/// Answer attach with an empty snapshot, a `save_file` with `host_path`, and
/// a prompt as handled.
fn answer_requests(host_path: &str, message: &Value) -> Vec<Value> {
    match message["type"].as_str() {
        Some("attach") => return vec![snapshot_for(message)],
        Some("request") => {}
        _ => return Vec::new(),
    }
    match message["command"]["type"].as_str() {
        Some("save_file") => vec![relay_response(
            message,
            "save_file",
            json!({"path": host_path}),
            None,
        )],
        Some(kind @ ("prompt" | "steer")) => vec![relay_response(
            message,
            kind,
            json!({"disposition": "handled"}),
            None,
        )],
        _ => Vec::new(),
    }
}

fn prompt_request(played: &Played) -> &Value {
    played
        .sent
        .iter()
        .rev()
        .find(|message| message["type"] == "request" && message["command"]["type"] == "prompt")
        .expect("a prompt request reached the host")
}

/// The `kind` requests that reached the host.
fn requests<'a>(played: &'a Played, kind: &str) -> Vec<&'a Value> {
    let of_kind =
        |message: &&Value| message["type"] == "request" && message["command"]["type"] == kind;
    played.sent.iter().filter(of_kind).collect()
}

/// Drop a new file called `name` on the tab, whose host keeps its upload
/// unanswered: that request.
fn start_upload(
    dir: &std::path::Path,
    name: &str,
    view: &Entity<SessionView>,
    played: &mut Played,
    cx: &mut VisualTestContext,
) -> Value {
    let path = dir.join(name);
    std::fs::write(&path, b"remote bytes").unwrap();
    view.update_in(cx, |view, window, cx| {
        view.attach_paths(vec![path], window, cx)
    });
    play_until_uploading(name, view, played, cx)
}

fn play_until_uploading(
    name: &str,
    view: &Entity<SessionView>,
    played: &mut Played,
    cx: &mut VisualTestContext,
) -> Value {
    let asked = |played: &Played| {
        let uploads = requests(played, "save_file");
        let named = uploads.iter().find(|m| m["command"]["name"] == name);
        named.map(|message| (*message).clone())
    };
    played.play(view, cx, &unanswered_uploads, |played, _| {
        asked(played).is_some()
    });
    asked(played).unwrap()
}

/// [`answer_requests`], but for the uploads.
fn unanswered_uploads(message: &Value) -> Vec<Value> {
    match message["command"]["type"] == "save_file" {
        true => Vec::new(),
        false => answer_requests(HOST_PATH, message),
    }
}

/// The host saved the file of `upload` at [`HOST_PATH`], or refused it; until
/// the tab says so with a tile or a warning more.
fn answer_upload(
    upload: &Value,
    error: Option<&str>,
    view: &Entity<SessionView>,
    played: &mut Played,
    cx: &mut VisualTestContext,
) {
    let told = |view: &Entity<SessionView>, cx: &mut VisualTestContext| {
        warnings(cx) + view.read_with(cx, |view, _| view.files.len())
    };
    let before = told(view, cx);
    let answer = relay_response(upload, "save_file", json!({"path": HOST_PATH}), error);
    played.session.deliver(&answer);
    let of = view.clone();
    played.play(view, cx, &unanswered_uploads, move |_, cx| {
        told(&of, cx) > before
    });
}

/// Enter while a dropped file uploads sends nothing, keeps what is written
/// and says why; once it ends, refused or attached, the message goes.
#[gpui::test]
fn enter_while_a_file_uploads_sends_nothing(cx: &mut TestAppContext) {
    let dir = temp_dir("enter");
    let (view, cx) = remote_tab(dir.clone(), cx);
    let mut played = Played::attach(&view, cx);
    type_text(&view, cx, "look");
    for (name, error) in [("one.txt", Some("the disk is full")), ("two.txt", None)] {
        let upload = start_upload(&dir, name, &view, &mut played, cx);
        let told = warnings(cx);
        press_enter(&view, cx);
        played.play(&view, cx, &unanswered_uploads, |_, _| true);
        assert_eq!(warnings(cx), told + 1, "it says why");
        assert_eq!(composer_text(&view, cx), "look");
        assert!(requests(&played, "prompt").is_empty(), "nothing was sent");
        answer_upload(&upload, error, &view, &mut played, cx);
    }
    press_enter(&view, cx);
    played.play(&view, cx, &unanswered_uploads, |played, _| {
        !requests(played, "prompt").is_empty()
    });
    assert_eq!(
        prompt_request(&played)["command"]["message"],
        format!("look\n\nAttached files:\n- {HOST_PATH} (on studio)")
    );
    std::fs::remove_dir_all(&dir).unwrap();
}

/// A file dropped right after Enter, while the attached ones are looked for,
/// holds the message too.
#[gpui::test]
fn a_file_dropped_before_the_message_left_holds_it(cx: &mut TestAppContext) {
    let dir = temp_dir("right-after");
    let (view, cx) = remote_tab(dir.clone(), cx);
    let mut played = Played::attach(&view, cx);
    let upload = start_upload(&dir, "one.txt", &view, &mut played, cx);
    answer_upload(&upload, None, &view, &mut played, cx);
    type_text(&view, cx, "look");
    let late = dir.join("two.txt");
    std::fs::write(&late, b"late").unwrap();
    view.update_in(cx, |view, window, cx| {
        view.submit(window, cx);
        view.attach_paths(vec![late], window, cx);
    });
    play_until_uploading("two.txt", &view, &mut played, cx);
    assert!(requests(&played, "prompt").is_empty(), "nothing was sent");
    assert_eq!(composer_text(&view, cx), "look");
    assert_eq!(warnings(cx), 1, "it says why");
    std::fs::remove_dir_all(&dir).unwrap();
}

/// A file dropped while the session attaches: its host answers before the
/// snapshot.
#[gpui::test]
fn an_upload_answered_before_the_snapshot_attaches(cx: &mut TestAppContext) {
    let dir = temp_dir("early");
    let report = dir.join("report.pdf");
    std::fs::write(&report, b"remote bytes").unwrap();
    let (view, cx) = remote_tab(dir.clone(), cx);
    let mut played = Played::attach(&view, cx);
    view.update_in(cx, |view, window, cx| {
        view.attach_paths(vec![report], window, cx)
    });
    let of = view.clone();
    let no_snapshot = |message: &Value| match message["type"] == "attach" {
        true => Vec::new(),
        false => answer_requests(HOST_PATH, message),
    };
    played.play(&view, cx, &no_snapshot, move |_, cx| {
        of.read_with(cx, |view, _| view.files.len() == 1)
    });
    assert_eq!(warnings(cx), 0);
    std::fs::remove_dir_all(&dir).unwrap();
}

/// A connection that ends takes its uploads with it, and says so.
#[gpui::test]
fn a_connection_that_ends_refuses_the_file(cx: &mut TestAppContext) {
    let dir = temp_dir("lost");
    let (view, cx) = remote_tab(dir.clone(), cx);
    let mut played = Played::attach(&view, cx);
    start_upload(&dir, "one.txt", &view, &mut played, cx);
    played.session.lost();
    played.play(&view, cx, &unanswered_uploads, |_, cx| warnings(cx) == 1);
    view.read_with(cx, |view, _| {
        assert!(view.files.is_empty());
        assert!(view.uploading.is_empty(), "Enter isn't held any more");
    });
    std::fs::remove_dir_all(&dir).unwrap();
}

/// The composer takes the keyboard when a file is dropped, not from where the
/// person went while it uploaded.
#[gpui::test]
fn an_upload_that_ends_takes_no_keyboard(cx: &mut TestAppContext) {
    let dir = temp_dir("keyboard");
    let (view, cx) = remote_tab(dir.clone(), cx);
    let mut played = Played::attach(&view, cx);
    let elsewhere = cx.update(|window, cx| {
        let elsewhere = cx.focus_handle();
        window.focus(&elsewhere, cx);
        elsewhere
    });
    let upload = start_upload(&dir, "one.txt", &view, &mut played, cx);
    view.update_in(cx, |view, window, cx| {
        let composer = gpui_kit::Focusable::focus_handle(view.composer.read(cx), cx);
        assert!(composer.is_focused(window), "taken as it is dropped");
        window.focus(&elsewhere, cx);
    });
    answer_upload(&upload, None, &view, &mut played, cx);
    cx.update(|window, _| assert!(elsewhere.is_focused(window)));
    std::fs::remove_dir_all(&dir).unwrap();
}

/// A file of the conversation the tab left isn't the next one's, and the
/// person hears it.
#[gpui::test]
fn a_tab_on_another_conversation_does_not_get_the_file(cx: &mut TestAppContext) {
    let dir = temp_dir("moved-on");
    let (view, cx) = remote_tab(dir.clone(), cx);
    let mut played = Played::attach(&view, cx);
    let upload = start_upload(&dir, "one.txt", &view, &mut played, cx);
    view.update(cx, |view, cx| {
        view.replace_session(json!({"type": "new_session"}), cx)
    });
    answer_upload(&upload, None, &view, &mut played, cx);
    assert!(view.read_with(cx, |view, _| view.files.is_empty()));
    assert_eq!(warnings(cx), 1);
    std::fs::remove_dir_all(&dir).unwrap();
}

/// Nor the images dropped with it.
#[gpui::test]
fn a_tab_on_another_conversation_does_not_get_the_images_of_the_drop(cx: &mut TestAppContext) {
    let dir = temp_dir("moved-on-image");
    let (shot, notes) = (dir.join("shot.png"), dir.join("one.txt"));
    std::fs::write(&shot, PNG).unwrap();
    std::fs::write(&notes, b"notes").unwrap();
    let (view, cx) = remote_tab(dir.clone(), cx);
    let mut played = Played::attach(&view, cx);
    view.update_in(cx, |view, window, cx| {
        view.attach_paths(vec![shot, notes], window, cx)
    });
    let upload = play_until_uploading("one.txt", &view, &mut played, cx);
    view.update(cx, |view, cx| {
        view.replace_session(json!({"type": "new_session"}), cx)
    });
    answer_upload(&upload, None, &view, &mut played, cx);
    view.read_with(cx, |view, _| {
        assert!(view.attachments.is_empty() && view.files.is_empty());
    });
    assert_eq!(composer_text(&view, cx), "");
    assert_eq!(warnings(cx), 1);
    std::fs::remove_dir_all(&dir).unwrap();
}

/// A new conversation doesn't wait for the files of the one the tab left, and
/// the end of those doesn't let it send without its own.
#[gpui::test]
fn a_new_conversation_waits_only_for_its_own_uploads(cx: &mut TestAppContext) {
    let dir = temp_dir("own-uploads");
    let (view, cx) = remote_tab(dir.clone(), cx);
    let mut played = Played::attach(&view, cx);
    let old = start_upload(&dir, "old.txt", &view, &mut played, cx);
    view.update(cx, |view, cx| {
        view.replace_session(json!({"type": "new_session"}), cx)
    });
    played.play(&view, cx, &unanswered_uploads, |played, _| {
        !requests(played, "new_session").is_empty()
    });
    let switch = requests(&played, "new_session")[0].clone();
    let answer = relay_response(&switch, "new_session", json!({"cancelled": false}), None);
    played.session.deliver(&answer);
    played.play(&view, cx, &unanswered_uploads, |_, _| true);

    type_text(&view, cx, "look");
    press_enter(&view, cx);
    assert_eq!(warnings(cx), 0, "nothing holds it");
    played.play(&view, cx, &unanswered_uploads, |played, _| {
        requests(played, "prompt")
            .iter()
            .any(|sent| sent["command"]["message"] == "look")
    });

    let new = start_upload(&dir, "new.txt", &view, &mut played, cx);
    answer_upload(&old, None, &view, &mut played, cx);
    type_text(&view, cx, "and this");
    let told = warnings(cx);
    press_enter(&view, cx);
    assert_eq!(warnings(cx), told + 1, "its own still uploads");
    assert_eq!(composer_text(&view, cx), "and this");
    answer_upload(&new, None, &view, &mut played, cx);
    assert_eq!(view.read_with(cx, |view, _| view.files.len()), 1);
    std::fs::remove_dir_all(&dir).unwrap();
}

/// A host that never answers holds Enter for two minutes a file, no more;
/// what it answers later is no one's.
#[gpui::test]
fn a_host_that_never_answers_refuses_the_file(cx: &mut TestAppContext) {
    let dir = temp_dir("silent");
    let (view, cx) = remote_tab(dir.clone(), cx);
    let mut played = Played::attach(&view, cx);
    let upload = start_upload(&dir, "one.txt", &view, &mut played, cx);
    cx.executor().advance_clock(Duration::from_secs(119));
    cx.run_until_parked();
    assert_eq!(warnings(cx), 0);
    type_text(&view, cx, "look");
    press_enter(&view, cx);
    assert_eq!(warnings(cx), 1, "it still uploads");

    cx.executor().advance_clock(Duration::from_secs(2));
    cx.run_until_parked();
    assert_eq!(warnings(cx), 2, "the file is refused");
    let late = relay_response(&upload, "save_file", json!({"path": HOST_PATH}), None);
    played.session.deliver(&late);
    cx.run_until_parked();
    assert!(view.read_with(cx, |view, _| view.files.is_empty()));
    press_enter(&view, cx);
    played.play(&view, cx, &unanswered_uploads, |played, _| {
        !requests(played, "prompt").is_empty()
    });
    assert_eq!(prompt_request(&played)["command"]["message"], "look");
    assert_eq!(warnings(cx), 2);
    std::fs::remove_dir_all(&dir).unwrap();
}

/// Each file of a drop is read when its turn to upload comes, so they don't
/// all wait in memory.
#[gpui::test]
fn a_file_is_read_when_its_turn_comes(cx: &mut TestAppContext) {
    let dir = temp_dir("turns");
    let paths = [dir.join("one.txt"), dir.join("two.txt")];
    for path in &paths {
        std::fs::write(path, b"at first").unwrap();
    }
    let (view, cx) = remote_tab(dir.clone(), cx);
    let mut played = Played::attach(&view, cx);
    view.update_in(cx, |view, window, cx| {
        view.attach_paths(paths.to_vec(), window, cx)
    });
    let first = play_until_uploading("one.txt", &view, &mut played, cx);
    std::fs::write(&paths[1], b"by its turn").unwrap();
    let answer = relay_response(&first, "save_file", json!({"path": "/up/1/one.txt"}), None);
    played.session.deliver(&answer);
    let second = play_until_uploading("two.txt", &view, &mut played, cx);
    assert_eq!(second["command"]["data"], STANDARD.encode(b"by its turn"));
    answer_upload(&second, None, &view, &mut played, cx);
    let names = view.read_with(cx, |view, _| {
        let names = view.files.iter().map(|file| file.name.clone());
        names.collect::<Vec<_>>()
    });
    assert_eq!(names, ["one.txt", "two.txt"]);
    std::fs::remove_dir_all(&dir).unwrap();
}

/// A tab closed while its file uploads lets go of its session, and what the
/// host answers then breaks nothing.
#[gpui::test]
fn a_tab_closed_while_a_file_uploads_lets_go_of_its_session(cx: &mut TestAppContext) {
    let dir = temp_dir("closed");
    let (view, cx) = remote_tab(dir.clone(), cx);
    let mut played = Played::attach(&view, cx);
    let upload = start_upload(&dir, "one.txt", &view, &mut played, cx);
    drop(view);
    cx.update(|window, _| window.remove_window());
    cx.run_until_parked();
    assert_eq!(
        Arc::strong_count(&played.session),
        1,
        "only the test has it"
    );
    let answer = relay_response(&upload, "save_file", json!({"path": HOST_PATH}), None);
    played.session.deliver(&answer);
    cx.run_until_parked();
    std::fs::remove_dir_all(&dir).unwrap();
}

/// A path or a machine with a placeholder in its name is shown as it is.
#[gpui::test]
fn placeholders_in_names_are_text(cx: &mut TestAppContext) {
    cx.update(|cx| {
        gpui_kit::init(cx);
        let file = attachments::AttachedFile {
            name: "{machine}.txt".into(),
            path: "/srv/{size}/{machine}.txt".into(),
            canonical: "/srv/{size}/{machine}.txt".into(),
            bytes: 12,
            remote: Some("{path} studio".into()),
        };
        assert_eq!(
            attachments::attachment_tip(&file, cx),
            "/srv/{size}/{machine}.txt (12 B) · on {path} studio"
        );
        let failed = RemoteError::Failed {
            name: "{error}.txt".into(),
            error: "no {name}".into(),
        };
        assert_eq!(
            failed.warning(cx, "{error}"),
            "Could not upload {error}.txt to {error}: no {name}."
        );
    });
}

/// S1, S3, S6, S9: a file dropped on a remote tab is sent as `save_file`
/// with its bytes; the returned absolute host path is attached, marked with
/// the machine, and the prompt names that path, never the local one.
#[gpui::test]
fn dropping_a_file_on_a_remote_tab_uploads_it_and_attaches_the_host_path(cx: &mut TestAppContext) {
    let dir = temp_dir("upload");
    let report = dir.join("report.pdf");
    std::fs::write(&report, b"remote bytes").unwrap();

    let (view, cx) = remote_tab(dir.clone(), cx);
    let mut played = Played::attach(&view, cx);
    view.update_in(cx, |view, window, cx| {
        view.attach_paths(vec![report.clone()], window, cx)
    });
    let done_view = view.clone();
    played.play(
        &view,
        cx,
        &|message| answer_requests(HOST_PATH, message),
        move |_, cx| done_view.read_with(cx, |view, _| view.files.len() == 1),
    );

    let request = played
        .sent
        .iter()
        .find(|message| message["type"] == "request" && message["command"]["type"] == "save_file")
        .expect("the file was uploaded");
    assert_eq!(request["session"], "7");
    assert_eq!(
        request["command"],
        json!({
            "type": "save_file",
            "name": "report.pdf",
            "data": STANDARD.encode(b"remote bytes"),
        })
    );

    let files = view.read_with(cx, |view, _| view.files.clone());
    assert_eq!(files.len(), 1);
    assert_eq!(files[0].name, "report.pdf");
    assert_eq!(files[0].path, PathBuf::from(HOST_PATH));
    assert_eq!(files[0].bytes, 12);
    assert_eq!(files[0].remote.as_deref(), Some("studio"));
    let tip = cx.update(|_, cx| attachments::attachment_tip(&files[0], cx));
    assert_eq!(tip, format!("{HOST_PATH} (12 B) · on studio"));

    let message = view.read_with(cx, |view, _| view.prompt_message("look", &view.files));
    assert_eq!(
        message,
        format!("look\n\nAttached files:\n- {HOST_PATH} (on studio)")
    );
    assert!(
        !message.contains(dir.to_str().unwrap()),
        "the local path was not named: {message:?}"
    );

    type_text(&view, cx, "look");
    press_enter(&view, cx);
    let done_view = view.clone();
    played.play(
        &view,
        cx,
        &|message| answer_requests(HOST_PATH, message),
        move |played, cx| {
            played.sent.iter().any(|message| {
                message["type"] == "request" && message["command"]["type"] == "prompt"
            }) && done_view.read_with(cx, |view, _| view.files.is_empty())
        },
    );
    let prompt = prompt_request(&played);
    assert_eq!(
        prompt["command"]["message"],
        format!("look\n\nAttached files:\n- {HOST_PATH} (on studio)")
    );
    assert!(
        !prompt["command"]["message"]
            .as_str()
            .unwrap()
            .contains(dir.to_str().unwrap()),
        "never the local path to a remote agent"
    );
    std::fs::remove_dir_all(&dir).unwrap();
}

/// S4: a file over 15 MB dropped on a remote tab is refused before any
/// upload: nothing attaches, a warning shows, and the prompt has no local path.
#[gpui::test]
fn an_oversized_file_on_a_remote_tab_attaches_nothing(cx: &mut TestAppContext) {
    let dir = temp_dir("too-large");
    let big = dir.join("huge.bin");
    let file = std::fs::File::create(&big).unwrap();
    file.set_len(15 * 1024 * 1024 + 1).unwrap();
    drop(file);

    let (view, cx) = remote_tab(dir.clone(), cx);
    let mut played = Played::attach(&view, cx);
    view.update_in(cx, |view, window, cx| {
        view.attach_paths(vec![big.clone()], window, cx)
    });
    let done_view = view.clone();
    played.play(
        &view,
        cx,
        &|message| answer_requests(HOST_PATH, message),
        move |_, cx| warnings(cx) >= 1 && done_view.read_with(cx, |view, _| view.files.is_empty()),
    );
    assert_eq!(warnings(cx), 1);
    assert!(
        played.sent.iter().all(|message| {
            !(message["type"] == "request" && message["command"]["type"] == "save_file")
        }),
        "an oversized file is never uploaded"
    );

    type_text(&view, cx, "look");
    press_enter(&view, cx);
    let done_view = view.clone();
    played.play(
        &view,
        cx,
        &|message| answer_requests(HOST_PATH, message),
        move |played, cx| {
            played.sent.iter().any(|message| {
                message["type"] == "request" && message["command"]["type"] == "prompt"
            }) && done_view.read_with(cx, |view, _| view.files.is_empty())
        },
    );
    let prompt = prompt_request(&played);
    assert_eq!(prompt["command"]["message"], "look");
    assert!(
        !prompt["command"]["message"]
            .as_str()
            .unwrap()
            .contains(dir.to_str().unwrap())
    );
    std::fs::remove_dir_all(&dir).unwrap();
}

/// S5: a host that refuses the upload attaches nothing and warns; the next
/// prompt carries only what was typed, never the local path.
#[gpui::test]
fn a_refused_upload_attaches_nothing_and_never_falls_back(cx: &mut TestAppContext) {
    let dir = temp_dir("refused");
    let report = dir.join("report.pdf");
    std::fs::write(&report, b"%PDF-1.7\n").unwrap();

    let (view, cx) = remote_tab(dir.clone(), cx);
    let mut played = Played::attach(&view, cx);
    let refused = |message: &Value| {
        if message["type"] == "attach" {
            vec![snapshot_for(message)]
        } else if message["type"] == "request" && message["command"]["type"] == "save_file" {
            vec![relay_response(
                message,
                "save_file",
                Value::Null,
                Some("the file is larger than 15 MB"),
            )]
        } else if message["type"] == "request" && message["command"]["type"] == "prompt" {
            vec![relay_response(
                message,
                "prompt",
                json!({"disposition": "handled"}),
                None,
            )]
        } else {
            Vec::new()
        }
    };
    view.update_in(cx, |view, window, cx| {
        view.attach_paths(vec![report.clone()], window, cx)
    });
    let done_view = view.clone();
    played.play(&view, cx, &refused, move |_, cx| {
        warnings(cx) >= 1 && done_view.read_with(cx, |view, _| view.files.is_empty())
    });
    assert_eq!(warnings(cx), 1);
    assert!(
        view.read_with(cx, |view, _| view.files.is_empty()),
        "a refused file leaves nothing attached"
    );

    type_text(&view, cx, "look");
    press_enter(&view, cx);
    let done_view = view.clone();
    played.play(&view, cx, &refused, move |played, cx| {
        played
            .sent
            .iter()
            .any(|message| message["type"] == "request" && message["command"]["type"] == "prompt")
            && done_view.read_with(cx, |view, _| view.files.is_empty())
    });
    let prompt = prompt_request(&played);
    assert_eq!(prompt["command"]["message"], "look");
    assert!(
        !prompt["command"]["message"]
            .as_str()
            .unwrap()
            .contains(dir.to_str().unwrap()),
        "the local path is never sent as a fallback"
    );
    std::fs::remove_dir_all(&dir).unwrap();
}

/// S7: a folder dropped on a remote tab is refused as it is locally, with
/// no upload and no attachment.
#[gpui::test]
fn a_folder_on_a_remote_tab_stays_rejected(cx: &mut TestAppContext) {
    let dir = temp_dir("folder");
    let folder = dir.join("notes");
    std::fs::create_dir_all(&folder).unwrap();

    let (view, cx) = remote_tab(dir.clone(), cx);
    let mut played = Played::attach(&view, cx);
    view.update_in(cx, |view, window, cx| {
        view.attach_paths(vec![folder.clone()], window, cx)
    });
    let done_view = view.clone();
    played.play(
        &view,
        cx,
        &|message| answer_requests(HOST_PATH, message),
        move |_, cx| warnings(cx) >= 1 && done_view.read_with(cx, |view, _| view.files.is_empty()),
    );
    assert!(
        played.sent.iter().all(|message| {
            !(message["type"] == "request" && message["command"]["type"] == "save_file")
        }),
        "a folder is never uploaded"
    );
    assert!(view.read_with(cx, |view, _| view.files.is_empty()));
    std::fs::remove_dir_all(&dir).unwrap();
}

/// S1/S2: a local tab still attaches a dropped file by its local path, with
/// no upload and the same prompt block as before.
#[gpui::test]
fn a_local_tab_still_attaches_the_local_path(cx: &mut TestAppContext) {
    let dir = temp_dir("local");
    let workspace = dir.join("workspace");
    std::fs::create_dir_all(&workspace).unwrap();
    let report = dir.join("report.pdf");
    std::fs::write(&report, b"%PDF-1.7\n").unwrap();

    let (view, cx) = tab_in(cx, workspace);
    view.update_in(cx, |view, window, cx| {
        view.attach_paths(vec![report.clone()], window, cx)
    });
    let done_view = view.clone();
    wait_until(cx, "the local attachment", move |cx| {
        done_view.read_with(cx, |view, _| view.files.len() == 1)
    });
    let files = view.read_with(cx, |view, _| view.files.clone());
    assert_eq!(files[0].path, report);
    assert_eq!(files[0].remote, None);
    assert_eq!(
        view.read_with(cx, |view, _| view.prompt_message("look", &view.files)),
        format!("look\n\nAttached files:\n- {}", report.display())
    );
    let tip = cx.update(|_, cx| attachments::attachment_tip(&files[0], cx));
    assert_eq!(tip, format!("{} (9 B)", report.display()));
    std::fs::remove_dir_all(&dir).unwrap();
}

/// Localized upload errors: the catalog has the Spanish text, no voseo.
#[gpui::test]
fn remote_upload_errors_are_localized(cx: &mut TestAppContext) {
    cx.update(|cx| {
        gpui_kit::init(cx);
        crate::shared::language::use_for_test("es", cx);
        let too_large = RemoteError::TooLarge {
            name: "huge.bin".into(),
        };
        assert_eq!(
            too_large.warning(cx, "studio"),
            "huge.bin no cabe: los archivos subidos a studio pueden pesar hasta 15 MB."
        );
        let failed = RemoteError::Failed {
            name: "report.pdf".into(),
            error: "the file is larger than 15 MB".into(),
        };
        assert_eq!(
            failed.warning(cx, "studio"),
            "No se pudo subir report.pdf a studio: the file is larger than 15 MB."
        );
        let disconnected = RemoteError::NotConnected {
            name: "report.pdf".into(),
        };
        assert_eq!(
            disconnected.warning(cx, "studio"),
            "No se pudo subir report.pdf a studio: no hay conexión con la máquina."
        );
    });
}

/// S4 boundary: exactly 15 MB is accepted and uploaded.
#[gpui::test]
fn exactly_15_mb_on_a_remote_tab_is_uploaded(cx: &mut TestAppContext) {
    let dir = temp_dir("exact-limit");
    let edge = dir.join("edge.bin");
    let file = std::fs::File::create(&edge).unwrap();
    file.set_len(15 * 1024 * 1024).unwrap();
    drop(file);

    let (view, cx) = remote_tab(dir.clone(), cx);
    let mut played = Played::attach(&view, cx);
    view.update_in(cx, |view, window, cx| {
        view.attach_paths(vec![edge.clone()], window, cx)
    });
    let done_view = view.clone();
    played.play(
        &view,
        cx,
        &|message| answer_requests(HOST_PATH, message),
        move |_, cx| done_view.read_with(cx, |view, _| view.files.len() == 1),
    );
    assert_eq!(warnings(cx), 0, "no warning for a file at the limit");
    let files = view.read_with(cx, |view, _| view.files.clone());
    assert_eq!(files[0].bytes, 15 * 1024 * 1024);
    assert_eq!(files[0].path, PathBuf::from(HOST_PATH));
    assert_eq!(files[0].remote.as_deref(), Some("studio"));
    let request = played
        .sent
        .iter()
        .find(|m| m["type"] == "request" && m["command"]["type"] == "save_file")
        .expect("it was uploaded");
    let sent = STANDARD
        .decode(request["command"]["data"].as_str().unwrap())
        .unwrap();
    assert_eq!(sent.len(), 15 * 1024 * 1024);
    std::fs::remove_dir_all(&dir).unwrap();
}

/// S1/S2: the host 15 MB limit does not reach a local tab.
#[gpui::test]
fn a_16_mb_file_on_a_local_tab_still_attaches(cx: &mut TestAppContext) {
    let dir = temp_dir("local-big");
    let workspace = dir.join("workspace");
    std::fs::create_dir_all(&workspace).unwrap();
    let big = workspace.join("big.bin");
    let file = std::fs::File::create(&big).unwrap();
    file.set_len(16 * 1024 * 1024).unwrap();
    drop(file);

    let (view, cx) = tab_in(cx, workspace.clone());
    view.update_in(cx, |view, window, cx| {
        view.attach_paths(vec![big.clone()], window, cx)
    });
    let done_view = view.clone();
    wait_until(cx, "the local attachment", move |cx| {
        done_view.read_with(cx, |view, _| view.files.len() == 1)
    });
    let files = view.read_with(cx, |view, _| view.files.clone());
    assert_eq!(files[0].path, big);
    assert_eq!(files[0].remote, None);
    assert_eq!(
        view.read_with(cx, |view, _| view.prompt_message("look", &view.files)),
        "look\n\nAttached files:\n- big.bin"
    );
    std::fs::remove_dir_all(&dir).unwrap();
}

/// S5: a success answering no path attaches nothing and warns.
#[gpui::test]
fn a_save_file_without_a_path_attaches_nothing(cx: &mut TestAppContext) {
    let dir = temp_dir("no-path");
    let report = dir.join("report.pdf");
    std::fs::write(&report, b"%PDF-1.7\n").unwrap();

    let (view, cx) = remote_tab(dir.clone(), cx);
    let mut played = Played::attach(&view, cx);
    view.update_in(cx, |view, window, cx| {
        view.attach_paths(vec![report.clone()], window, cx)
    });
    let done_view = view.clone();
    played.play(
        &view,
        cx,
        &|message| {
            if message["type"] == "request" && message["command"]["type"] == "save_file" {
                vec![relay_response(message, "save_file", json!({}), None)]
            } else {
                answer_requests(HOST_PATH, message)
            }
        },
        move |_, cx| warnings(cx) >= 1 && done_view.read_with(cx, |view, _| view.files.is_empty()),
    );
    assert!(view.read_with(cx, |view, _| view.files.is_empty()));
    assert_eq!(
        view.read_with(cx, |view, _| view.prompt_message("look", &view.files)),
        "look"
    );
    std::fs::remove_dir_all(&dir).unwrap();
}

/// S5: a remote tab with no connection to its machine uploads nothing,
/// attaches nothing, warns, and never names the local path.
#[gpui::test]
fn a_disconnected_remote_tab_attaches_nothing(cx: &mut TestAppContext) {
    let dir = temp_dir("disconnected");
    let report = dir.join("report.pdf");
    std::fs::write(&report, b"%PDF-1.7\n").unwrap();

    let (view, cx) = remote_tab(dir.clone(), cx);
    view.update_in(cx, |view, window, cx| {
        view.attach_paths(vec![report.clone()], window, cx)
    });
    let done_view = view.clone();
    wait_until(cx, "the disconnected warning", move |cx| {
        warnings(cx) >= 1 && done_view.read_with(cx, |view, _| view.files.is_empty())
    });
    assert!(view.read_with(cx, |view, _| view.files.is_empty()));
    let message = view.read_with(cx, |view, _| view.prompt_message("look", &view.files));
    assert_eq!(message, "look");
    assert!(!message.contains(dir.to_str().unwrap()));
    std::fs::remove_dir_all(&dir).unwrap();
}

/// S7/S1: dropping a folder beside a file on a remote tab uploads the
/// file, refuses the folder, and shows one warning.
#[gpui::test]
fn a_folder_beside_a_file_on_a_remote_tab(cx: &mut TestAppContext) {
    let dir = temp_dir("mixed");
    let report = dir.join("report.pdf");
    std::fs::write(&report, b"remote bytes").unwrap();
    let folder = dir.join("notes");
    std::fs::create_dir_all(&folder).unwrap();

    let (view, cx) = remote_tab(dir.clone(), cx);
    let mut played = Played::attach(&view, cx);
    view.update_in(cx, |view, window, cx| {
        view.attach_paths(vec![folder.clone(), report.clone()], window, cx)
    });
    let done_view = view.clone();
    played.play(
        &view,
        cx,
        &|message| answer_requests(HOST_PATH, message),
        move |_, cx| warnings(cx) >= 1 && done_view.read_with(cx, |view, _| view.files.len() == 1),
    );
    assert_eq!(warnings(cx), 1, "one warning for the folder");
    let files = view.read_with(cx, |view, _| view.files.clone());
    assert_eq!(files.len(), 1);
    assert_eq!(files[0].path, PathBuf::from(HOST_PATH));
    assert_eq!(files[0].remote.as_deref(), Some("studio"));
    let uploads = played
        .sent
        .iter()
        .filter(|m| m["type"] == "request" && m["command"]["type"] == "save_file")
        .count();
    assert_eq!(uploads, 1, "only the file was uploaded");
    std::fs::remove_dir_all(&dir).unwrap();
}
