//! A tab of another machine and `/resume`: that machine's past
//! conversations, listed and resumed by its Gentle Shell over the relay, in
//! the same tab, and never this computer's session files.

use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui_kit::{AppContext as _, Entity, TestAppContext, VisualTestContext};
use pi_rpc::Incoming;
use pi_rpc::desktop_rpc::{DesktopMethod, PROMPT_COMMAND, SCHEMA, WIDGET_KEY};
use pi_rpc::remote::relay;
use pi_rpc::remote::{Connection, RemoteSession, Stream};
use serde_json::{Value, json};

use super::super::SessionView;
use super::super::state::{BackendStatus, Link};
use crate::features::session::{ReadRequest, ReadSupport};
use crate::features::sessions::{Scope, SessionsEvent, SessionsView};

/// The attachment number the played host tags the tab's Desktop requests
/// with.
const TAG: u64 = 3;

/// The machine the tab follows, as its tab names it.
const MACHINE: &str = "studio";

/// The session's folder on [`MACHINE`].
const FOLDER: &str = "/srv/gentle-shell";

/// How long a played exchange may take before the test fails.
const PLAY_DEADLINE: Duration = Duration::from_secs(10);

/// A tab following session "7" of [`MACHINE`]. Its own folder is this
/// computer's (the workspace root): the screen browses [`FOLDER`].
fn remote_tab(cx: &mut TestAppContext) -> (Entity<SessionView>, &mut VisualTestContext) {
    cx.update(|cx| {
        gpui_kit::init(cx);
        cx.set_reduce_motion(true);
    });
    cx.add_window_view(|window, cx| {
        let at = crate::features::remote::SessionRef {
            machine: "ssh://me@studio".into(),
            machine_name: MACHINE.into(),
            session: "7".into(),
            title: "agent".into(),
        };
        let mut view = SessionView::new_remote(std::env::temp_dir(), at, window, cx);
        view.backend.started = true;
        view
    })
}

/// [`MACHINE`]'s server as the tab reaches it: what the tab sends arrives
/// on `host`, and what the host sends is handed to `session`, whose items
/// the tab applies.
struct Played {
    session: Arc<RemoteSession>,
    items: async_channel::Receiver<Incoming>,
    host: async_channel::Receiver<Value>,
    _host: Connection,
    /// Every message the tab sent, in order.
    sent: Vec<Value>,
}

impl Played {
    fn pair() -> (Connection, Connection) {
        let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let port = listener.local_addr().unwrap().port();
        let tab = std::net::TcpStream::connect(("127.0.0.1", port)).unwrap();
        let (host, _) = listener.accept().unwrap();
        let tab = Connection::plain(Stream::Tcp(tab), MACHINE.into()).unwrap();
        let host = Connection::plain(Stream::Tcp(host), "tab".into()).unwrap();
        (tab, host)
    }

    /// Follow session "7" through a loopback connection, attached.
    fn attach(view: &Entity<SessionView>, cx: &mut VisualTestContext) -> Self {
        let (tab, host) = Self::pair();
        let (session, items) = RemoteSession::new("7");
        session.attach(Arc::new(tab));
        view.update(cx, |view, _| {
            view.backend.status = BackendStatus::Ready(Link::Remote(session.clone()));
        });
        Self {
            session,
            items,
            host: host.incoming(),
            _host: host,
            sent: Vec::new(),
        }
    }

    /// Answer what the tab asks, as `answer` says, and hand it what comes
    /// back, until `done` holds once everything that arrived on either side
    /// was handled; a condition that doesn't come within [`PLAY_DEADLINE`]
    /// fails the test.
    fn play(
        &mut self,
        view: &Entity<SessionView>,
        cx: &mut VisualTestContext,
        answer: &dyn Fn(&Value) -> Vec<Value>,
        done: impl Fn(&mut VisualTestContext) -> bool,
    ) {
        let deadline = Instant::now() + PLAY_DEADLINE;
        loop {
            cx.run_until_parked();
            let mut moved = false;
            while let Ok(message) = self.host.try_recv() {
                moved = true;
                for reply in answer(&message) {
                    self.session.deliver(&reply);
                }
                self.sent.push(message);
            }
            let items: Vec<Incoming> = std::iter::from_fn(|| self.items.try_recv().ok()).collect();
            if !items.is_empty() {
                moved = true;
                view.update_in(cx, |view, window, cx| view.handle_batch(items, window, cx));
            }
            if !moved && done(cx) {
                return;
            }
            assert!(Instant::now() < deadline, "the played exchange never ended");
            if !moved {
                std::thread::sleep(Duration::from_millis(10));
            }
        }
    }

    /// The Desktop requests the tab sent, as their documents.
    fn desktop(&self) -> Vec<Value> {
        self.sent
            .iter()
            .filter(|message| message["type"] == "desktop")
            .map(|message| serde_json::from_str(message["payload"].as_str().unwrap()).unwrap())
            .collect()
    }

    /// The params of every Desktop `method` request the tab sent.
    fn asked(&self, method: &str) -> Vec<Value> {
        self.desktop()
            .into_iter()
            .filter(|document| document["method"] == method)
            .map(|document| document["params"].clone())
            .collect()
    }
}

/// Losing the link after the relay queues its snapshot but before the UI
/// drains it must leave the startup action for the live attachment.
#[gpui::test]
fn workspace_startup_waits_out_a_disconnect(cx: &mut TestAppContext) {
    use super::super::state::{Preload, Provisional};

    let (tab, cx) = super::tab(cx);
    let mut played = Played::attach(&tab, cx);
    tab.update(cx, |view, cx| {
        view.backend.preload = Preload::Reading;
        view.models.provisional = Provisional::Reading;
        view.backend.pending_prompt = Some("!echo queued".into());
        view.workspace_linked(cx);
    });
    let session = played.session.clone();
    let stale = |message: &Value| {
        assert_eq!(message["type"], "attach");
        session.deliver(&relay::snapshot(
            "7",
            json!([]),
            json!({"sessionFile": "stale.jsonl"}),
            vec![],
        ));
        session.lost();
        Vec::new()
    };
    played.play(&tab, cx, &stale, |cx| {
        tab.read_with(cx, |view, _| view.reconnecting)
    });
    tab.read_with(cx, |view, _| {
        assert_eq!(view.waiting_text(), Some("!echo queued"));
        assert!(view.transcript.items.is_empty());
        assert!(view.backend_booting());
    });

    // A replacement may already be ready by the time the UI drains the
    // previous attachment. Its readiness must not validate the stale path.
    let (old, _old_host) = Played::pair();
    played.session.attach(Arc::new(old));
    played.session.deliver(&relay::snapshot(
        "7",
        json!([]),
        json!({"sessionFile": "older.jsonl"}),
        vec![],
    ));
    played.session.lost();
    let (connection, host) = Played::pair();
    played.host = host.incoming();
    played._host = host;
    played.session.attach(Arc::new(connection));
    let snapshot = relay::snapshot(
        "7",
        json!([{"role": "user", "content": "saved"}]),
        json!({"sessionFile": "saved.jsonl", "thinkingLevel": "high"}),
        vec![],
    );
    played.session.deliver(&snapshot);
    tab.update_in(cx, |view, window, cx| {
        view.handle_batch([played.items.try_recv().unwrap()], window, cx);
        assert_eq!(view.waiting_text(), Some("!echo queued"));
        assert!(view.session_file().is_none());
    });
    let answer = |message: &Value| {
        if message["type"] == "attach" {
            Vec::new()
        } else {
            studio(message)
        }
    };
    played.play(&tab, cx, &answer, |cx| {
        tab.read_with(cx, |view, _| {
            !view.reconnecting && view.active_shell.is_none()
        })
    });
    tab.read_with(cx, |view, _| {
        assert_eq!(view.session_file(), Some("saved.jsonl".into()));
        assert_eq!(view.models.thinking, "high");
        assert_eq!(view.models.provisional, Provisional::Off);
        assert_eq!(view.backend.preload, Preload::Off);
        assert!(view.backend.pending_prompt.is_none());
        assert_eq!(view.transcript.items.len(), 2);
    });

    // A request sent after processing another snapshot fences the wire:
    // any duplicate startup command would reach the host before it.
    played.session.deliver(&snapshot);
    tab.update_in(cx, |view, window, cx| {
        view.handle_batch([played.items.try_recv().unwrap()], window, cx);
    });
    let barrier = std::cell::Cell::new(false);
    let _response = played.session.request(json!({"type": "get_state"}));
    played.play(
        &tab,
        cx,
        &|message| {
            if message["command"]["type"] == "get_state" {
                barrier.set(true);
            }
            studio(message)
        },
        |_| barrier.get(),
    );
    let commands: Vec<_> = played
        .sent
        .iter()
        .filter(|message| message["command"]["type"] == "bash")
        .map(|message| &message["command"])
        .collect();
    assert_eq!(
        commands,
        [&json!({"type": "bash", "command": "echo queued", "excludeFromContext": false})]
    );
}

/// The session to resume isn't opened after all: a message with images that
/// waited for its model comes back, and the blank one there is gets nothing.
#[gpui::test]
fn images_for_a_session_not_resumed_come_back(cx: &mut TestAppContext) {
    use super::super::SessionEvent;
    use super::super::attachments::Attachment;
    use super::super::command_center::{Refused, Taken};
    use super::super::message::{Attached, Message};

    let (tab, cx) = super::tab(cx);
    let mut played = Played::attach(&tab, cx);
    let settled = Rc::new(RefCell::new(Vec::new()));
    let told = settled.clone();
    let _telling = cx.update(|_, cx| {
        cx.subscribe(&tab, move |_, event, _| {
            if let SessionEvent::Settled { refused, .. } = event {
                told.borrow_mut().push(refused.clone());
            }
        })
    });
    tab.update_in(cx, |view, window, cx| {
        view.workspace_linked(cx);
        view.backend.pending_session = Some("saved.jsonl".into());
        let image = Attachment::from_bytes("a.png", super::PNG.to_vec()).unwrap();
        let attached = Attached {
            images: vec![image],
            ..Attached::default()
        };
        let message = Message::new("[Image #1]", attached);
        assert_eq!(view.send_message(message, window, cx), Ok(Taken::OnceUp));
    });
    let answer = |message: &Value| match message["command"]["type"].as_str() {
        Some("switch_session") => vec![relay::response(
            "7",
            message["id"].as_str().unwrap(),
            json!({"type": "response", "command": "switch_session", "success": true,
                "data": {"cancelled": true}}),
        )],
        _ => studio(message),
    };
    played.play(&tab, cx, &answer, |cx| {
        tab.read_with(cx, |view, _| !view.holds_message()) && !settled.borrow().is_empty()
    });
    let mut sent = played.sent.iter();
    assert!(!sent.any(|it| it["command"]["message"] == "[Image #1]"));
    let moved = "Its tab shows another conversation now. Choose it again to write to that one.";
    assert_eq!(*settled.borrow(), [Some(Refused::Unfit(moved.into()))]);
}

/// One of [`MACHINE`]'s saved sessions, as its Gentle Shell lists it.
fn listed(id: &str, project: &str, current: bool) -> Value {
    json!({"id": id, "name": null, "modified": 1_793_577_600_000u64, "messageCount": 3,
        "firstMessage": format!("Question in {project}"), "project": project, "current": current})
}

/// [`MACHINE`]'s session: a Gentle Shell with the Desktop extension that
/// lists its sessions (two of this folder, one of another) and switches by
/// id, when `sessions`.
fn studio_with(sessions: bool, message: &Value) -> Vec<Value> {
    let id = message["id"].as_str().unwrap_or_default();
    match message["type"].as_str() {
        Some("attach") => vec![relay::snapshot("7", json!([]), json!({}), vec![])],
        Some("request") => {
            let data = match message["command"]["type"].as_str() {
                Some("get_commands") => json!({"commands": [
                    {"name": "gentle:desktop", "description": "Handle a versioned Gentle Desktop RPC request", "source": "extension"},
                ]}),
                _ => json!({}),
            };
            vec![relay::response(
                "7",
                id,
                json!({"type": "response", "command": "x", "success": true, "data": data}),
            )]
        }
        Some("desktop") => {
            let payload = message["payload"].as_str().unwrap();
            let tagged = relay::desktop_command(payload, TAG).unwrap();
            let document: Value = serde_json::from_str(
                tagged["message"]
                    .as_str()
                    .unwrap()
                    .strip_prefix(&format!("{PROMPT_COMMAND} "))
                    .unwrap(),
            )
            .unwrap();
            let mut methods = vec!["capabilities", "get_snapshot"];
            if sessions {
                methods.extend(["list_sessions", "switch_session"]);
            }
            let params = &document["params"];
            let data = match document["method"].as_str() {
                Some("capabilities") => json!({
                    "schema": SCHEMA, "command": PROMPT_COMMAND, "widget": WIDGET_KEY,
                    "methods": methods, "events": [],
                }),
                Some("get_snapshot") => json!({"schema": SCHEMA, "sequence": 1, "state": {}}),
                Some("list_sessions") if sessions => {
                    let mut listed = vec![
                        listed("a", "gentle-shell", true),
                        listed("b", "gentle-shell", false),
                    ];
                    if params["scope"] == "all" {
                        listed.push(listed_other());
                    }
                    json!({"sessions": listed, "nextCursor": null})
                }
                Some("switch_session") if sessions => {
                    json!({"id": params["id"], "changed": true, "cancelled": false})
                }
                _ => return vec![handled(id)],
            };
            let line = json!({"schema": SCHEMA, "kind": "response",
                "requestId": document["requestId"], "ok": true, "data": data});
            let widget = json!({"type": "extension_ui_request", "id": "w", "method": "setWidget",
                "widgetKey": WIDGET_KEY, "widgetLines": [line.to_string()]});
            let record = relay::desktop_record(widget, TAG).expect("the tab's own answer");
            vec![handled(id), relay::event("7", record)]
        }
        _ => Vec::new(),
    }
}

/// Another project's session on [`MACHINE`], listed in "All".
fn listed_other() -> Value {
    listed("c", "other", false)
}

fn studio(message: &Value) -> Vec<Value> {
    studio_with(true, message)
}

/// The host's answer to a Desktop prompt it accepted.
fn handled(id: &str) -> Value {
    relay::response(
        "7",
        id,
        json!({"type": "response", "command": "prompt", "success": true,
            "data": {"disposition": "handled"}}),
    )
}

/// What the screen asked its window for, in order.
type Asked = Rc<RefCell<Vec<&'static str>>>;

/// `/resume` on `session`, as the workspace opens it for a remote tab: the
/// session's folder on its machine, no conversation file of this computer.
fn resume(
    session: &Entity<SessionView>,
    cx: &mut VisualTestContext,
) -> (Entity<SessionsView>, Asked) {
    let session = session.clone();
    let asked: Asked = Rc::default();
    let screen = cx.update(|window, cx| {
        let screen = cx.new(|cx| {
            SessionsView::new(
                PathBuf::from(FOLDER),
                None,
                Some(session),
                Vec::new(),
                window,
                cx,
            )
        });
        let log = asked.clone();
        cx.subscribe(&screen, move |_, event: &SessionsEvent, _| {
            log.borrow_mut().push(match event {
                SessionsEvent::Open { .. } => "open",
                SessionsEvent::OpenById { .. } => "open by id",
                SessionsEvent::NewSession => "new",
                SessionsEvent::Renamed { .. } => "renamed",
                SessionsEvent::Close => "close",
            });
        })
        .detach();
        screen
    });
    cx.run_until_parked();
    (screen, asked)
}

/// Whether `view`'s Shell has said whether it lists and switches sessions.
fn probed(view: &Entity<SessionView>, cx: &mut VisualTestContext) -> bool {
    view.read_with(cx, |view, _| {
        [DesktopMethod::ListSessions, DesktopMethod::SwitchSession]
            .into_iter()
            .all(|method| view.read_support(method) != ReadSupport::NotReady)
    })
}

/// Whether `screen` lists `count` sessions.
fn lists(screen: &Entity<SessionsView>, count: usize, cx: &mut VisualTestContext) -> bool {
    screen.read_with(cx, |screen, _| screen.listed_ids().len() == count)
}

/// `/resume` on a tab of another machine lists that machine's sessions of
/// the session's folder there (and of every project in "All") through its
/// Gentle Shell, and resumes the chosen one there, in the same tab: a
/// `switch_session` by id over the relay. Another project's conversation
/// there says it can't open here, naming the machine, and nothing opens a
/// tab of this computer or reads its session files.
#[gpui::test]
fn resume_on_a_remote_tab_lists_and_switches_on_its_machine(cx: &mut TestAppContext) {
    let (view, cx) = remote_tab(cx);
    let mut played = Played::attach(&view, cx);
    played.play(&view, cx, &studio, |cx| probed(&view, cx));

    let (screen, asked) = resume(&view, cx);
    played.play(&view, cx, &studio, |cx| lists(&screen, 2, cx));
    screen.read_with(cx, |screen, _| {
        assert!(!screen.on_this_computers_files());
        assert_eq!(screen.listed_ids(), ["a", "b"]);
    });
    assert_eq!(
        played.asked("list_sessions"),
        [json!({"scope": "project", "limit": 50})]
    );

    // Another project's conversation on that machine: not here, and not
    // in a new tab of this computer either.
    screen.update(cx, |screen, cx| screen.press_scope(Scope::All, cx));
    played.play(&view, cx, &studio, |cx| lists(&screen, 3, cx));
    screen.update(cx, |screen, cx| {
        assert_eq!(screen.listed_ids(), ["a", "b", "c"]);
        screen.press_open("c", cx);
    });
    cx.run_until_parked();
    screen.read_with(cx, |screen, _| {
        let error = screen.error_text().expect("a reason");
        assert!(error.contains(MACHINE), "{error}");
        assert!(!screen.on_this_computers_files());
    });
    assert!(played.asked("switch_session").is_empty());
    assert!(asked.borrow().is_empty(), "{:?}", asked.borrow());

    // This folder's: switched there by id, and the screen closes.
    screen.update(cx, |screen, cx| screen.press_open("b", cx));
    played.play(&view, cx, &studio, |_| !asked.borrow().is_empty());
    assert_eq!(
        played.asked("switch_session"),
        [json!({"id": "b", "scope": "project"})]
    );
    assert_eq!(*asked.borrow(), ["close"]);
}

/// `/resume` in a tab with a conversation leaves it there: the one chosen is
/// asked of the window for another tab, and this one's Shell switches nothing.
#[gpui::test]
fn resume_never_replaces_a_conversation(cx: &mut TestAppContext) {
    let (view, cx) = remote_tab(cx);
    let mut played = Played::attach(&view, cx);
    let busy = |message: &Value| {
        let mut replies = studio(message);
        if message["type"] == "attach" {
            replies[0]["messages"] = json!([{"role": "user", "content": "kept"}]);
        }
        replies
    };
    played.play(&view, cx, &busy, |cx| probed(&view, cx));
    let (screen, asked) = resume(&view, cx);
    played.play(&view, cx, &busy, |cx| lists(&screen, 2, cx));
    screen.update(cx, |screen, cx| screen.press_open("b", cx));
    played.play(&view, cx, &busy, |_| !asked.borrow().is_empty());
    assert_eq!(*asked.borrow(), ["open by id"]);
    assert!(played.asked("switch_session").is_empty());
    view.read_with(cx, |view, _| assert_eq!(view.transcript.items.len(), 1));
}

/// A tab opened for a conversation known by its id sends nothing until it is
/// there, and says why when its Shell can't go to it: from then on it is a
/// tab like any other.
#[gpui::test]
fn a_tab_opened_for_a_conversation_waits_for_it(cx: &mut TestAppContext) {
    use gentle_core::transcript::Item;

    for sessions in [true, false] {
        let (view, cx) = remote_tab(cx);
        let mut played = Played::attach(&view, cx);
        view.update(cx, |view, cx| {
            view.resume_by_id("b".into(), None, cx);
            assert!(!view.is_blank(), "another pick leaves it alone");
            assert_eq!(view.conversation_id(), Some("b"));
            view.run_prompt("too soon".into(), cx);
        });
        let answer = |message: &Value| studio_with(sessions, message);
        played.play(&view, cx, &answer, |cx| {
            view.read_with(cx, |view, _| view.awaited.is_none())
        });
        let asked = played.asked("switch_session");
        assert_eq!(asked.len(), usize::from(sessions), "{asked:?}");
        let is = |message: &Value, text: &str| message["command"]["message"] == text;
        assert!(!played.sent.iter().any(|message| is(message, "too soon")));
        let last = view.read_with(cx, |view, _| match view.transcript.items.last() {
            Some(Item::Notice { text, .. }) => Some(text.clone()),
            _ => None,
        });
        assert_eq!(last.is_some(), !sessions, "why it isn't there: {last:?}");
        view.update(cx, |view, cx| view.run_prompt("now".into(), cx));
        let arrived = std::cell::Cell::new(false);
        let answer = |message: &Value| {
            arrived.set(arrived.get() || is(message, "now"));
            studio_with(sessions, message)
        };
        played.play(&view, cx, &answer, |_| arrived.get());
    }
}

/// The tab has the conversation from the Shell's answer on, before its state
/// is read again: another pick of it meanwhile finds it here.
#[gpui::test]
fn a_tab_has_the_conversation_as_soon_as_its_shell_switched(cx: &mut TestAppContext) {
    let (view, cx) = remote_tab(cx);
    let mut played = Played::attach(&view, cx);
    played.play(&view, cx, &studio, |cx| probed(&view, cx));
    view.update(cx, |view, cx| view.resume_by_id("b".into(), None, cx));
    let no_state = |message: &Value| match message["command"]["type"].as_str() {
        Some("get_state") => Vec::new(),
        _ => studio(message),
    };
    played.play(&view, cx, &no_state, |cx| {
        view.read_with(cx, |view, _| view.awaited.is_none())
    });
    view.read_with(cx, |view, _| assert_eq!(view.conversation_id(), Some("b")));
}

/// A new session asked for while the tab still waits for a conversation is
/// what the tab keeps, whether its agent was up by then or not.
#[gpui::test]
fn a_new_session_ends_the_wait_for_a_conversation(cx: &mut TestAppContext) {
    for up in [true, false] {
        let (view, cx) = remote_tab(cx);
        let mut played = Played::attach(&view, cx);
        view.update_in(cx, |view, window, cx| {
            let starting = (!up).then_some(BackendStatus::Starting);
            let ready = starting.map(|it| std::mem::replace(&mut view.backend.status, it));
            view.resume_by_id("b".into(), None, cx);
            view.new_session(window, cx);
            if let Some(ready) = ready {
                view.backend.status = ready;
            }
        });
        played.play(&view, cx, &studio, |cx| probed(&view, cx));
        // The Shell answers in order: a switch asked would come before this.
        view.update(cx, |view, cx| view.run_prompt("fence".into(), cx));
        let arrived = std::cell::Cell::new(false);
        let answer = |message: &Value| {
            arrived.set(arrived.get() || message["command"]["message"] == "fence");
            studio(message)
        };
        played.play(&view, cx, &answer, |_| arrived.get());
        assert!(played.asked("switch_session").is_empty(), "up: {up}");
    }
}

/// Where a pick is, from the click to the conversation, and what ends it.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Stage {
    /// Behind another read, not sent.
    Queued,
    Sent,
    /// The Shell went to it; its state isn't read yet.
    Answered,
    Refused,
    Cancelled,
    TimedOut,
    /// The channel started over: its agent restarted or attached again.
    Restarted,
    Exited,
    /// A new session was asked for while it was queued.
    NewWhileQueued,
    /// The same, once it was sent.
    NewWhileSent,
}

/// `studio`'s answer to a switch, with `with` in it.
fn switch_answered(message: &Value, with: &Value) -> Vec<Value> {
    let mut replies = studio(message);
    let line = &mut replies[1]["record"]["widgetLines"][0];
    let mut answer: Value = serde_json::from_str(line.as_str().unwrap()).unwrap();
    for (key, value) in with.as_object().unwrap() {
        answer[key] = value.clone();
    }
    *line = json!(answer.to_string());
    replies
}

/// The conversation of a tab at every stage of a pick, waited for in a tab
/// opened for it or asked for in place by Sessions: the one picked for as long
/// as it can still come, the one it had otherwise. While it can come, the tab
/// isn't blank for another pick.
#[gpui::test]
fn a_tab_has_the_conversation_picked_while_it_can_come(cx: &mut TestAppContext) {
    use Stage::*;
    const PICKED: Option<&str> = Some("b");
    const HAD: Option<&str> = Some("had");

    for (stage, opened_for_it, in_place) in [
        (Queued, PICKED, PICKED),
        (Sent, PICKED, PICKED),
        (Answered, PICKED, PICKED),
        (Refused, HAD, HAD),
        (Cancelled, HAD, HAD),
        (TimedOut, HAD, HAD),
        // One opened for it asks again; Sessions says it failed.
        (Restarted, PICKED, HAD),
        (Exited, PICKED, HAD),
        (NewWhileQueued, None, None),
        (NewWhileSent, None, None),
    ] {
        for (waits, has) in [(true, opened_for_it), (false, in_place)] {
            let what = format!("{stage:?}, opened for it: {waits}");
            let (view, cx) = remote_tab(cx);
            let mut played = Played::attach(&view, cx);
            played.play(&view, cx, &studio, |cx| probed(&view, cx));
            let queued = matches!(stage, Queued | NewWhileQueued);
            view.update(cx, |view, cx| {
                view.identity.identified("had");
                assert!(view.is_blank(), "{what}");
                if queued {
                    let first = ReadRequest::ListSessions(Default::default());
                    view.read(first, cx).unwrap();
                }
                if waits {
                    view.resume_by_id("b".into(), None, cx);
                } else {
                    let (id, scope) = ("b".into(), None);
                    let switch = ReadRequest::SwitchSession { id, scope };
                    view.read(switch, cx).unwrap();
                }
            });
            // Until what goes first is there, unanswered; what the tab asks on
            // its own as it comes up gets its answers.
            let first = if queued {
                "list_sessions"
            } else {
                "switch_session"
            };
            let asked = RefCell::new(None);
            let keeps = |message: &Value| {
                let payload = message["payload"].as_str().unwrap_or("null");
                let payload: Value = serde_json::from_str(payload).unwrap();
                if payload["method"] == first {
                    *asked.borrow_mut() = Some(message.clone());
                    return Vec::new();
                }
                studio(message)
            };
            played.play(&view, cx, &keeps, |_| asked.borrow().is_some());
            let asked = asked.take().unwrap();
            let switches = usize::from(!queued);
            assert_eq!(played.asked("switch_session").len(), switches, "{what}");
            view.read_with(cx, |view, _| {
                assert_eq!(view.conversation_id(), PICKED, "{what}: on its way");
            });

            let refused = json!({"ok": false, "data": null,
                "error": {"code": "not_found", "message": "gone"}});
            let cancelled = json!({"data": {"id": "b", "changed": false, "cancelled": true}});
            let replies = match stage {
                Answered | NewWhileSent => studio(&asked),
                Refused => switch_answered(&asked, &refused),
                Cancelled => switch_answered(&asked, &cancelled),
                NewWhileQueued => studio(&asked),
                Queued | Sent | TimedOut | Restarted | Exited => Vec::new(),
            };
            view.update_in(cx, |view, window, cx| match stage {
                NewWhileQueued | NewWhileSent => view.new_session(window, cx),
                Restarted => view.reset_desktop_channel(cx),
                Exited => view.handle_batch([Incoming::Exited(Some(1))], window, cx),
                _ => {}
            });
            if stage == TimedOut {
                cx.executor().advance_clock(Duration::from_secs(60));
            }
            for reply in replies {
                played.session.deliver(&reply);
            }
            let no_state = |message: &Value| match message["command"]["type"].as_str() {
                Some("get_state") => Vec::new(),
                _ if message["type"] == "desktop" => Vec::new(),
                _ => studio(message),
            };
            played.play(&view, cx, &no_state, |cx| {
                view.read_with(cx, |view, _| view.conversation_id() == has)
            });
            view.read_with(cx, |view, _| {
                assert_eq!(view.conversation_id(), has, "{what}");
                if has == PICKED && stage != Answered {
                    assert!(!view.is_blank(), "{what}: another pick leaves it");
                }
            });
            if stage == NewWhileQueued {
                assert!(played.asked("switch_session").is_empty(), "{what}");
            }
        }
    }
}

/// The same for one picked by its file, which the agent is asked for at once.
#[gpui::test]
fn a_tab_has_the_file_picked_while_it_can_come(cx: &mut TestAppContext) {
    use Stage::*;
    const PICKED: Option<&str> = Some("b");
    const HAD: Option<&str> = Some("had");

    for (stage, has) in [
        (Sent, PICKED),
        (Answered, PICKED),
        (Refused, HAD),
        (Cancelled, HAD),
        (Exited, HAD),
        // Until the new session, asked for behind it, is there.
        (NewWhileSent, PICKED),
    ] {
        let (view, cx) = remote_tab(cx);
        let mut played = Played::attach(&view, cx);
        played.play(&view, cx, &studio, |cx| probed(&view, cx));
        let file = |id: &str| PathBuf::from(format!("/s/t_{id}.jsonl"));
        view.update(cx, |view, cx| {
            view.identity.identified("had");
            view.session_file = Some(file("had"));
            view.resume_when_ready(file("b"), cx);
        });
        let asked = RefCell::new(None);
        let keeps = |message: &Value| {
            if message["command"]["type"] == "switch_session" {
                *asked.borrow_mut() = Some(message.clone());
                return Vec::new();
            }
            studio(message)
        };
        played.play(&view, cx, &keeps, |_| asked.borrow().is_some());
        view.read_with(cx, |view, _| {
            assert_eq!(view.conversation_id(), PICKED, "{stage:?}: on its way");
            assert_eq!(view.session_file(), Some(file("b")), "{stage:?}");
            assert!(!view.is_blank(), "{stage:?}: another pick leaves it");
        });
        let id = asked.take().unwrap()["id"].as_str().unwrap().to_owned();
        let answer = |success: bool, data: Value| {
            let record = json!({"type": "response", "command": "switch_session",
                "success": success, "error": "gone", "data": data});
            Some(relay::response("7", &id, record))
        };
        let reply = match stage {
            Answered | NewWhileSent => answer(true, json!({"cancelled": false})),
            Refused => answer(false, Value::Null),
            Cancelled => answer(true, json!({"cancelled": true})),
            _ => None,
        };
        view.update_in(cx, |view, window, cx| match stage {
            NewWhileSent => view.new_session(window, cx),
            Exited => view.handle_batch([Incoming::Exited(Some(1))], window, cx),
            _ => {}
        });
        if let Some(reply) = reply {
            played.session.deliver(&reply);
        }
        let no_state = |message: &Value| match message["command"]["type"].as_str() {
            Some("get_state") => Vec::new(),
            Some("new_session") => Vec::new(),
            _ => studio(message),
        };
        played.play(&view, cx, &no_state, |cx| {
            view.read_with(cx, |view, _| view.conversation_id() == has)
        });
        view.read_with(cx, |view, _| {
            assert_eq!(view.conversation_id(), has, "{stage:?}");
        });
    }
}

/// A tab opened for a conversation whose Shell never says what it offers
/// gives it up, says so and takes messages again; the switch is never sent.
#[gpui::test]
fn a_tab_gives_up_a_conversation_its_shell_cannot_be_asked_for(cx: &mut TestAppContext) {
    use gentle_core::transcript::Item;

    #[derive(Clone, Copy, Debug, PartialEq)]
    enum Shell {
        /// It refuses to list its commands.
        Refuses,
        /// It lists something else.
        Garbled,
        /// It never answers.
        Silent,
        /// Its extension is there and doesn't take what it is asked.
        NotHandled,
        /// It takes it and never answers.
        Mute,
        /// What it answers isn't what it was asked.
        Malformed,
    }
    use Shell::*;

    for shell in [Refuses, Garbled, Silent, NotHandled, Mute, Malformed] {
        let (view, cx) = remote_tab(cx);
        let mut played = Played::attach(&view, cx);
        view.update(cx, |view, cx| view.resume_by_id("b".into(), None, cx));
        let answer = |message: &Value| {
            let id = message["id"].as_str().unwrap_or_default();
            let lists = message["command"]["type"] == "get_commands";
            let respond = |record: Value| vec![relay::response("7", id, record)];
            let desktop = message["type"] == "desktop";
            match shell {
                Refuses if lists => respond(json!({"type": "response",
                    "command": "get_commands", "success": false, "error": "not now"})),
                Garbled if lists => respond(json!({"type": "response",
                    "command": "get_commands", "success": true, "data": "?"})),
                Silent if lists => Vec::new(),
                NotHandled if desktop => respond(json!({"type": "response",
                    "command": "prompt", "success": true, "data": {}})),
                Mute if desktop => vec![handled(id)],
                Malformed if desktop => {
                    let mut replies = studio(message);
                    let line = &mut replies[1]["record"]["widgetLines"][0];
                    let mut said: Value = serde_json::from_str(line.as_str().unwrap()).unwrap();
                    said["data"] = json!({"methods": 7});
                    *line = json!(said.to_string());
                    replies
                }
                _ => studio(message),
            }
        };
        // Until it was asked all it answers, then past every wait.
        let step = |message: &Value| message["type"] == "desktop";
        let reached = std::cell::Cell::new(false);
        let watched = |message: &Value| {
            let last = match shell {
                Refuses | Garbled | Silent => message["command"]["type"] == "get_commands",
                NotHandled | Mute | Malformed => step(message),
            };
            reached.set(reached.get() || last);
            answer(message)
        };
        played.play(&view, cx, &watched, |_| reached.get());
        if matches!(shell, Silent | Mute) {
            view.read_with(cx, |view, _| {
                assert_eq!(view.conversation_id(), Some("b"), "{shell:?}");
            });
            cx.executor().advance_clock(Duration::from_secs(61));
        }
        played.play(&view, cx, &answer, |cx| {
            view.read_with(cx, |view, _| view.awaited.is_none())
        });
        view.read_with(cx, |view, _| {
            assert_eq!(view.conversation_id(), None, "{shell:?}");
            let said = view.transcript.items.last();
            assert!(matches!(said, Some(Item::Notice { .. })), "{shell:?}");
        });
        view.update(cx, |view, cx| view.run_prompt("now".into(), cx));
        let arrived = std::cell::Cell::new(false);
        let fenced = |message: &Value| {
            arrived.set(arrived.get() || message["command"]["message"] == "now");
            answer(message)
        };
        played.play(&view, cx, &fenced, |_| arrived.get());
        assert!(played.asked("switch_session").is_empty(), "{shell:?}");
    }
}

#[gpui::test]
fn resume_on_a_served_workspace_shows_the_selected_history(cx: &mut TestAppContext) {
    use gentle_core::transcript::{Item, NoticeLevel};

    let (view, cx) = super::tab_in(cx, PathBuf::from(FOLDER));
    view.update(cx, |view, cx| {
        view.follow_served(Some("7".into()));
        crate::shared::language::use_for_test("es", cx);
    });
    let mut played = Played::attach(&view, cx);
    view.update(cx, |view, cx| view.workspace_linked(cx));
    let initial = |message: &Value| {
        let mut replies = studio(message);
        if message["type"] == "attach" {
            replies[0]["messages"] = json!([{"role":"user", "content":"anterior"}]);
            replies[0]["omittedMessages"] = json!(2);
        }
        replies
    };
    played.play(&view, cx, &initial, |cx| probed(&view, cx));
    view.read_with(cx, |view, _| {
        assert!(matches!(view.transcript.items.as_slice(),
            [Item::User { text, .. }, Item::Notice { level: NoticeLevel::Warning, .. }]
            if text == "anterior"));
    });
    view.update(cx, |view, cx| view.resume_by_id("b".into(), None, cx));
    let selected = |message: &Value| {
        let mut replies = studio(message);
        if message["command"]["type"] == "get_messages" {
            replies[0]["record"]["data"] = json!({
                "messages": [{"role":"user", "content":"elegida"}], "omittedMessages": 1
            });
        }
        replies
    };
    played.play(&view, cx, &selected, |cx| {
        view.read_with(cx, |view, _| {
            view.awaited.is_none() && view.transcript.items.len() == 2
        })
    });
    assert_eq!(played.asked("switch_session"), [json!({"id":"b"})]);
    view.read_with(cx, |view, _| {
        assert!(matches!(view.transcript.items.as_slice(),
            [Item::User { text, .. }, Item::Notice { level: NoticeLevel::Warning, text: warning }]
            if text == "elegida" && warning == "Se omitieron mensajes porque la conversación era demasiado grande para cargarla completa. La conversación completa sigue guardada en el disco."));
    });
    view.update_in(cx, |v, window, cx| {
        let prior = v.transcript.items.len();
        let rows = (0..52).map(|i| {
            Incoming::Event(json!({"type":"message_start",
                "message":{"role":"user","content":i.to_string()}}))
        });
        v.handle_batch(rows, window, cx);
        v.bound_live_history(cx);
        assert_eq!(v.transcript.items.len(), prior + 52);
        assert!(v.history_status().is_none());
    });
}

#[gpui::test]
fn resume_omitted_history_is_reported_once_even_when_no_message_fits(cx: &mut TestAppContext) {
    use gentle_core::transcript::{Item, NoticeLevel};

    let (view, cx) = remote_tab(cx);
    let mut played = Played::attach(&view, cx);
    const WARNING: &str = "Some messages were left out because the conversation was too large to load in full. The full conversation is still saved on disk.";
    let suffix = json!([{"role":"user", "content":"latest"}]);
    let history = |message: &Value| {
        let mut replies = studio(message);
        if message["type"] == "attach" {
            replies[0]["messages"] = suffix.clone();
            replies[0]["omittedMessages"] = json!(2);
        } else if message["command"]["type"] == "get_messages" {
            replies[0]["record"]["data"] = json!({"messages": suffix, "omittedMessages": 2});
        }
        replies
    };
    let check_suffix = |cx: &mut VisualTestContext| {
        view.read_with(cx, |view, _| {
            assert!(matches!(view.transcript.items.as_slice(),
                [Item::User { text, .. }, Item::Notice { level: NoticeLevel::Warning, text: warning }]
                if text == "latest" && warning == WARNING));
        });
    };
    played.play(&view, cx, &history, |cx| probed(&view, cx));
    check_suffix(cx);
    // Workspace startup requests the same history after the snapshot.
    view.update(cx, |view, cx| {
        view.transcript.notice(NoticeLevel::Info, "stale".into());
        view.refresh_state(cx);
    });
    played.play(&view, cx, &history, |cx| {
        view.read_with(cx, |view, _| view.transcript.items.len() == 2)
    });
    check_suffix(cx);

    view.update(cx, |view, cx| view.resume_by_id("b".into(), None, cx));
    let empty = |message: &Value| {
        let mut replies = studio(message);
        if message["command"]["type"] == "get_messages" {
            replies[0]["record"]["data"] = json!({"messages": [], "omittedMessages": 1});
        }
        replies
    };
    played.play(&view, cx, &empty, |cx| {
        view.read_with(cx, |view, _| {
            view.awaited.is_none() && !view.transcript.items.is_empty()
        })
    });
    view.read_with(cx, |view, _| {
        assert!(matches!(view.transcript.items.as_slice(),
            [Item::Notice { level: NoticeLevel::Warning, text }]
            if text == WARNING));
    });

    // A complete reply from an older host carries no omission metadata.
    view.update(cx, |view, cx| view.refresh_state(cx));
    let full = |message: &Value| {
        let mut replies = studio(message);
        if message["command"]["type"] == "get_messages" {
            replies[0]["record"]["data"] = json!({"messages": suffix});
        }
        replies
    };
    played.play(&view, cx, &full, |cx| {
        view.read_with(cx, |view, _| {
            matches!(view.transcript.items.as_slice(), [Item::User { text, .. }] if text == "latest")
        })
    });
}

#[gpui::test]
fn paged_history_unavailable_warns_once_on_attach_and_reconnect(cx: &mut TestAppContext) {
    use gentle_core::transcript::{Item, NoticeLevel};
    let (view, cx) = remote_tab(cx);
    let mut played = Played::attach(&view, cx);
    let mut snapshot = relay::snapshot(
        "7",
        json!([{"role":"user","content":"latest"}]),
        json!({}),
        vec![],
    );
    snapshot["historyError"] = json!("paging_unavailable");
    let answer = |message: &Value| {
        if message["type"] == "attach" {
            vec![snapshot.clone()]
        } else {
            studio(message)
        }
    };
    played.play(&view, cx, &answer, |cx| probed(&view, cx));
    let check = |cx: &mut VisualTestContext, empty: bool| {
        view.read_with(cx, |view,_| {
            let (last, messages) = view.transcript.items.split_last().unwrap();
            assert!(matches!(last,Item::Notice{level:NoticeLevel::Warning,text} if text=="Couldn’t load the full conversation. Some messages may be missing."));
            if empty {assert!(messages.is_empty());} else {
                assert!(matches!(messages,[Item::User{text,..}] if text=="latest"));
            }
        });
    };
    check(cx, false);
    view.update(cx, |v, cx| {
        v.transcript.load_messages(&[]);
        v.refresh_history(cx);
    });
    let fallback = |message: &Value| {
        let mut replies = studio(message);
        if message["command"]["type"] == "get_messages" {
            replies[0]["record"]["data"] = snapshot.clone();
        }
        replies
    };
    played.play(&view, cx, &fallback, |cx| {
        view.read_with(cx, |v, _| !v.transcript.items.is_empty())
    });
    check(cx, false);
    snapshot["omittedMessages"] = json!(2);
    for empty in [false, true, true] {
        if empty {
            snapshot["messages"] = json!([]);
        }
        played.session.deliver(&snapshot);
        played.play(&view, cx, &studio, |_| true);
        check(cx, empty);
    }
}

/// S47: earlier messages loaded while a question is open leave its row
/// waiting, also once they took the newest ones off the screen and back.
#[gpui::test]
fn paged_history_keeps_an_open_question_waiting(cx: &mut TestAppContext) {
    use gentle_core::transcript::{Item, ToolStatus};
    let (view, cx) = remote_tab(cx);
    let mut played = Played::attach(&view, cx);
    let pages = five_pages();
    let answer = |m: &Value| {
        let mut replies = pages(m);
        if m["type"] == "attach" {
            replies[0]["state"] = json!({"isStreaming": true});
        }
        let page = match m["command"]["type"].as_str() {
            _ if m["type"] == "attach" => &mut replies[0],
            Some("get_history_page") => &mut replies[0]["record"]["data"],
            _ => return replies,
        };
        if page["historyPage"]["start"] == 4 {
            page["messages"] = json!([{"role":"assistant","content":[
                {"type":"toolCall","id":"ask","name":"ask_user_question","arguments":{}}]}]);
        }
        replies
    };
    let asked = |cx: &mut VisualTestContext| {
        view.read_with(cx, |v, _| {
            v.transcript.items.iter().find_map(|item| match item {
                Item::Tool { status, .. } => Some(*status),
                _ => None,
            })
        })
    };
    played.play(&view, cx, &answer, |cx| probed(&view, cx));
    assert_eq!(asked(cx), Some(ToolStatus::Running));
    let mut turn = |up: bool, cx: &mut VisualTestContext| {
        view.update(cx, |v, cx| v.history_scroll(up, !up, cx));
        played.play(&view, cx, &answer, |cx| {
            view.read_with(cx, |v, _| v.history_status().is_none())
        });
        asked(cx)
    };
    for (up, expected) in [
        (true, Some(ToolStatus::Running)),
        (true, Some(ToolStatus::Running)),
        (true, None),
        (false, Some(ToolStatus::Running)),
    ] {
        assert_eq!(turn(up, cx), expected, "up {up}");
    }
    // Answered, it stays so when earlier messages are read again.
    view.update_in(cx, |v, w, cx| {
        let end = json!({"type":"tool_execution_end","toolCallId":"ask","result":{"content":[]}});
        v.handle_batch(vec![Incoming::Event(end)], w, cx);
    });
    assert_eq!(asked(cx), Some(ToolStatus::Done));
}

#[gpui::test]
fn paged_history_ordinary_results_survive_call_eviction(cx: &mut TestAppContext) {
    use gentle_core::transcript::Item;
    let (view, cx) = remote_tab(cx);
    let mut played = Played::attach(&view, cx);
    let pages = five_pages();
    let answer = |m: &Value| {
        let mut replies = pages(m);
        if m["type"] == "attach" || m["command"]["type"] == "get_history_page" {
            let page = if m["type"] == "attach" {
                &mut replies[0]
            } else {
                &mut replies[0]["record"]["data"]
            };
            let i = page["historyPage"]["start"].as_u64().unwrap();
            page["messages"] = if i == 0 {
                let calls = (1..=4)
                    .map(|id| json!({"type":"toolCall","id":id.to_string(),"name":"read"}))
                    .collect::<Vec<_>>();
                json!([{"role":"assistant","content":calls}])
            } else {
                json!([{"role":"toolResult","toolName":"read","toolCallId":i.to_string(),"content":i.to_string().repeat(600*1024)}])
            };
        }
        replies
    };
    played.play(&view, cx, &answer, |cx| probed(&view, cx));
    for (step, last) in [4, 3, 2, 1, 0, 1, 2].into_iter().enumerate() {
        if step > 0 {
            view.update(cx, |v, cx| v.history_scroll(step <= 4, step > 4, cx));
            played.play(&view, cx, &answer, |cx| {
                view.read_with(cx, |v, _| v.history_status().is_none())
            });
        }
        view.read_with(cx,|v,_|{
            let rows=&v.transcript.items;
            let tools=rows.iter().filter(|row|matches!(row,Item::Tool{..})).count();
            assert_eq!(tools,[1,2,3,3,4,3,3][step]);
            let id=last.max(1).to_string();
            assert!(rows.iter().any(|r|matches!(r,Item::Tool{call_id,output,..} if call_id==&id && output==&id.repeat(600*1024))));
        });
        // A turn at work past the window being read: the finished steps on
        // screen are not what it is working on.
        if step == 3 {
            for (kind, running) in [("agent_start", true), ("agent_settled", false)] {
                view.update_in(cx, |v, w, cx| {
                    v.handle_batch(vec![Incoming::Event(json!({"type": kind}))], w, cx);
                });
                cx.run_until_parked();
                view.read_with(cx, |v, _| {
                    assert_eq!(v.transcript.running, running);
                    assert!(v.live.relay.is_none(), "{kind}");
                });
            }
            // Read from outside, the session said what its live end does.
            view.update_in(cx, |v, w, cx| {
                let said = ["message_start", "message_end"].map(|kind| {
                    let content = json!([{"type": "text", "text": "Live"}]);
                    let message = json!({"role": "assistant", "content": content});
                    Incoming::Event(json!({"type": kind, "message": message}))
                });
                v.handle_batch(said, w, cx);
                assert!(v.history.is_detached());
                assert_eq!(v.last_said(), Some("Live"));
            });
        }
    }
}

/// Five pages of one answer each, saying which page they are.
fn five_answers() -> impl Fn(&Value) -> Vec<Value> {
    let pages = five_pages();
    move |m: &Value| {
        let mut replies = pages(m);
        if m["type"] == "attach" || m["command"]["type"] == "get_history_page" {
            let page = if m["type"] == "attach" {
                &mut replies[0]
            } else {
                &mut replies[0]["record"]["data"]
            };
            let start = &page["historyPage"]["start"];
            let text = format!("answer {start}");
            page["messages"] = json!([{"role": "assistant",
                "content": [{"type": "text", "text": format!("https://{start}.dev")},
                    {"type": "text", "text": text}]}]);
        }
        replies
    }
}

/// Scrolled up until the newest page is let go, the session still said what it
/// last said, and not what the older pages on screen have.
#[gpui::test]
fn paged_history_keeps_the_last_thing_said(cx: &mut TestAppContext) {
    let (view, cx) = remote_tab(cx);
    let mut played = Played::attach(&view, cx);
    let answer = five_answers();
    played.play(&view, cx, &answer, |cx| probed(&view, cx));
    let mut detached = 0;
    for up in [true, true, true, true, false, false] {
        view.read_with(cx, |v, _| {
            assert_eq!(v.last_said(), Some("answer 4"));
            let points = v.points();
            let last = points.first().map(|one| one.at.as_str());
            assert_eq!(last, Some("https://4.dev"));
            detached += usize::from(v.history.is_detached());
        });
        view.update(cx, |v, cx| v.history_scroll(up, !up, cx));
        played.play(&view, cx, &answer, |cx| {
            view.read_with(cx, |v, _| v.history_status().is_none())
        });
    }
    assert!(detached > 0, "the newest page was never let go");
    view.read_with(cx, |v, _| assert_eq!(v.last_said(), Some("answer 4")));
}

/// The last notice holds while older pages are read, also what the newest page
/// had of it once it is let go.
#[gpui::test]
fn paged_history_keeps_the_notice(cx: &mut TestAppContext) {
    let (view, cx) = remote_tab(cx);
    let mut played = Played::attach(&view, cx);
    let pages = five_pages();
    let answer = move |m: &Value| {
        let mut replies = pages(m);
        if m["type"] == "attach" || m["command"]["type"] == "get_history_page" {
            let page = if m["type"] == "attach" {
                &mut replies[0]
            } else {
                &mut replies[0]["record"]["data"]
            };
            let id = page["historyPage"]["start"].to_string();
            let about = json!({"recipientSessionId": id, "message": "Hi"});
            page["messages"] = json!([{"role": "toolResult", "toolCallId": id,
                "toolName": "orchestrator_send_message",
                "content": [{"type": "text", "text": "ok"}],
                "details": {"gentleAgents": about}}]);
        }
        replies
    };
    played.play(&view, cx, &answer, |cx| probed(&view, cx));
    let mut detached = 0;
    for up in [true, true, true, true, false, false] {
        view.read_with(cx, |v, _| {
            let notice = v.notice().expect("a notice");
            let last = notice.recipients.last().map(|one| &one.address[..]);
            assert_eq!(last, Some("4"));
            detached += usize::from(v.history.is_detached());
        });
        view.update(cx, |v, cx| v.history_scroll(up, !up, cx));
        played.play(&view, cx, &answer, |cx| {
            view.read_with(cx, |v, _| v.history_status().is_none())
        });
    }
    assert!(detached > 0, "the newest page was never let go");
}

/// What only an older page tells is known as it loads, also once the newest
/// one was let go: in the order of the conversation, and once, also when a
/// call and its result are in different pages.
#[gpui::test]
fn paged_history_finds_what_older_pages_tell(cx: &mut TestAppContext) {
    let (view, cx) = remote_tab(cx);
    let mut played = Played::attach(&view, cx);
    let pages = five_pages();
    let answer = move |m: &Value| {
        let mut replies = pages(m);
        let page = match m["command"]["type"].as_str() {
            _ if m["type"] == "attach" => &mut replies[0],
            Some("get_history_page") => &mut replies[0]["record"]["data"],
            _ => return replies,
        };
        let tool = "orchestrator_send_message";
        let result = |id: &str| {
            let about = json!({"recipientSessionId": id, "message": "Hi"});
            json!({"role": "toolResult", "toolCallId": id, "toolName": tool,
                "content": [], "details": {"gentleAgents": about}})
        };
        let start = page["historyPage"]["start"].as_u64().unwrap();
        page["messages"] = json!([match start {
            0 => result("a"),
            1 => json!({"role": "assistant", "content": [
                {"type": "text", "text": "https://one.dev"},
                {"type": "toolCall", "id": "b", "name": tool,
                    "arguments": {"recipient_session_id": "b", "message": "Hi"}}]}),
            2 => result("b"),
            _ => json!({"role": "assistant", "content": [{"type": "text", "text": "Working"}]}),
        }]);
        replies
    };
    played.play(&view, cx, &answer, |cx| probed(&view, cx));
    let mut turn = |up: bool, cx: &mut VisualTestContext| {
        view.update(cx, |v, cx| v.history_scroll(up, !up, cx));
        played.play(&view, cx, &answer, |cx| {
            view.read_with(cx, |v, _| v.history_status().is_none())
        });
        view.read_with(cx, |v, _| {
            let told = v.notice().into_iter().flat_map(|notice| notice.recipients);
            let told = told.map(|one| format!("{}: {}", one.address, one.text));
            let points = v.points().into_iter().map(|one| one.at);
            let detached = v.history.is_detached();
            (
                told.collect::<Vec<_>>(),
                points.collect::<Vec<_>>(),
                detached,
            )
        })
    };
    let one = || vec!["https://one.dev".to_owned()];
    let (b, both) = (["b: Hi".to_owned()], ["a: Hi", "b: Hi"].map(str::to_owned));
    assert_eq!(turn(true, cx), (vec![], vec![], false));
    assert_eq!(turn(true, cx), (b.to_vec(), vec![], false));
    assert_eq!(turn(true, cx), (b.to_vec(), one(), true));
    for up in [true, false, true] {
        assert_eq!(turn(up, cx), (both.to_vec(), one(), true), "up {up}");
    }
}

/// An answer still being written as the newest page is let go, and that ends
/// with no text, isn't what was last said.
#[gpui::test]
fn paged_history_forgets_an_answer_that_ended_empty(cx: &mut TestAppContext) {
    let (view, cx) = remote_tab(cx);
    let mut played = Played::attach(&view, cx);
    let answer = five_answers();
    played.play(&view, cx, &answer, |cx| probed(&view, cx));
    let message =
        |kind: &str| json!({"type": kind, "message": {"role": "assistant", "content": []}});
    let hears = |cx: &mut VisualTestContext, event: Value| {
        view.update_in(cx, |v, w, cx| {
            v.handle_batch(vec![Incoming::Event(event)], w, cx)
        });
    };
    hears(cx, message("message_start"));
    hears(
        cx,
        json!({"type": "message_update", "assistantMessageEvent":
            {"type": "text_delta", "contentIndex": 0, "delta": "Sec"}}),
    );
    for _ in 0..4 {
        view.update(cx, |v, cx| v.history_scroll(true, false, cx));
        played.play(&view, cx, &answer, |cx| {
            view.read_with(cx, |v, _| v.history_status().is_none())
        });
    }
    view.read_with(cx, |v, _| {
        assert!(v.history.is_detached());
        assert_eq!(v.last_said(), Some("Sec"));
    });
    hears(cx, message("message_end"));
    view.read_with(cx, |v, _| assert_eq!(v.last_said(), Some("answer 4")));
}

#[gpui::test]
fn paged_history_rejected_shell_is_local(cx: &mut TestAppContext) {
    use gentle_core::transcript::Item;
    let (view, cx) = remote_tab(cx);
    let mut played = Played::attach(&view, cx);
    let answer = |m: &Value| {
        let mut replies = studio(m);
        if m["type"] == "attach" {
            replies[0]["historyPage"] =
                json!({"generation":"a","total":51,"start":50,"before":"old","after":null});
            replies[0]["messages"] = json!([{"role":"user","content":"old"}]);
        } else if m["command"]["type"] == "bash" {
            replies[0]["record"]["success"] = json!(m["command"]["command"] == "exit 1");
            replies[0]["record"]["data"] = json!({"exitCode":1});
            replies[0]["record"]["error"] = json!("rejected");
        } else if m["command"]["type"] == "get_messages" {
            replies[0]["record"]["data"] = json!({"messages":[{"role":"bashExecution","command":"exit 1","exitCode":1}],"historyPage":{"generation":"b","total":102,"start":101,"before":"old","after":null}});
        }
        replies
    };
    played.play(&view, cx, &answer, |cx| probed(&view, cx));
    view.update(cx, |v, cx| v.run_text("!blocked".into(), cx));
    played.play(&view, cx, &answer, |cx| {
        view.read_with(cx, |v, _| !v.is_running_shell())
    });
    view.update_in(cx,|v,w,cx|{
        v.handle_batch((0..50).map(|i|Incoming::Event(json!({"type":"message_start","message":{"role":"user","content":i.to_string()}}))),w,cx);
        v.bound_live_history(cx);
        assert!(v.history_status().is_none());
    });
    view.update(cx, |v, cx| v.run_text("!exit 1".into(), cx));
    played.play(&view, cx, &answer, |cx| {
        view.read_with(cx, |v, _| {
            !v.is_running_shell() && v.history_status().is_none()
        })
    });
    view.read_with(cx, |v, _| {
        assert!(matches!(
            &v.transcript.items[..],
            [Item::Shell {
                exit_code: Some(1),
                ..
            }]
        ))
    });
}

fn five_pages() -> impl Fn(&Value) -> Vec<Value> {
    let page = |i: u64| {
        json!({
            "messages":[{"role":"user","content":i.to_string()}],
            "historyPage":{"generation":"a","total":5,"start":i,
                "before":i.checked_sub(1).map(|p|p.to_string()),"after":(i<4).then(||(i+1).to_string())}
        })
    };
    move |message: &Value| {
        let mut replies = studio(message);
        if message["type"] == "attach" {
            replies[0]
                .as_object_mut()
                .unwrap()
                .extend(page(4).as_object().unwrap().clone());
        } else if message["command"]["type"] == "get_history_page" {
            replies[0]["record"]["data"] = page(
                message["command"]["cursor"]
                    .as_str()
                    .unwrap()
                    .parse()
                    .unwrap(),
            );
        }
        replies
    }
}

#[gpui::test]
fn failed_edge_allows_return_to_latest(cx: &mut TestAppContext) {
    history_failure(cx, false);
}

#[gpui::test]
fn failed_renewal_keeps_live_boundary_until_retry_succeeds(cx: &mut TestAppContext) {
    history_failure(cx, true);
}

fn history_failure(cx: &mut TestAppContext, overflow: bool) {
    use gentle_core::transcript::Item;
    let (view, cx) = remote_tab(cx);
    let mut played = Played::attach(&view, cx);
    let answer = five_pages();
    let idle = |cx: &mut VisualTestContext| view.read_with(cx, |v, _| v.history_status().is_none());
    let retry = |cx: &mut VisualTestContext| {
        view.read_with(cx, |v, _| {
            v.history_status().as_deref() == Some("Couldn’t load messages. Click to retry.")
        })
    };
    played.play(&view, cx, &answer, |cx| probed(&view, cx));
    for _ in 0..3 {
        view.update(cx, |v, cx| v.history_scroll(true, false, cx));
        played.play(&view, cx, &answer, idle);
    }
    if overflow {
        view.update_in(cx, |v, window, cx| {
            let rows = (0..105).map(|i| {
                Incoming::Event(json!({"type":"message_start",
                    "message":{"role":"user","content":format!("live{i}")}}))
            });
            v.handle_batch(rows, window, cx);
            v.bound_live_history(cx);
            // An explicit refresh must not retire the cursors needed to return.
            v.refresh_history(cx);
        });
    } else {
        view.update(cx, |v, cx| v.history_scroll(true, false, cx));
        played.play(&view, cx, &studio, retry);
        view.update(cx, |v, cx| {
            v.history_scroll(true, false, cx);
            assert_eq!(
                v.history_status().as_deref(),
                Some("Couldn’t load messages. Click to retry.")
            );
        });
    }
    view.update(cx, |v, cx| {
        v.history_scroll(false, true, cx);
        v.history_scroll(true, false, cx);
    });
    played.play(&view, cx, &answer, |cx| {
        if overflow { retry(cx) } else { idle(cx) }
    });
    if !overflow {
        assert!(idle(cx));
        view.read_with(cx, |v, _| {
            assert!(
                matches!(v.transcript.items.last(), Some(Item::User { text, .. }) if text == "4")
            );
        });
        return;
    }
    for attempt in 0..2 {
        if attempt == 1 {
            view.update(cx, |v, cx| v.history_retry(cx));
            played.play(&view, cx, &studio, retry);
        }
        view.read_with(cx, |v, _| {
            assert!(matches!(&v.transcript.items[3], Item::User { text, .. } if text == "live0"));
            assert_eq!(v.transcript.items.len(), 108);
            for (i, item) in v.transcript.items[3..].iter().enumerate() {
                assert!(matches!(item, Item::User{text,..} if text==&format!("live{i}")));
            }
        });
        assert!(retry(cx));
    }
    view.update(cx, |v, cx| v.history_retry(cx));
    let renewed = |message: &Value| {
        let mut replies = studio(message);
        if message["command"]["type"] == "get_messages" {
            replies[0]["record"]["data"] = json!({"messages":[{"role":"user","content":"live104"}],"historyPage":{"generation":"b","total":110,"start":109,"before":"older","after":null}});
        }
        replies
    };
    played.play(&view, cx, &renewed, idle);
    view.read_with(cx, |v, _| {
        assert!(matches!(&v.transcript.items[..], [Item::User { text, .. }] if text == "live104"));
    });
    assert_eq!(
        played
            .sent
            .iter()
            .filter(|m| m["command"]["type"] == "get_messages")
            .count(),
        3
    );
}

#[gpui::test]
fn checkpoint_reports_legacy_omission_once(cx: &mut TestAppContext) {
    use gentle_core::transcript::Item;
    let (view, cx) = remote_tab(cx);
    let mut played = Played::attach(&view, cx);
    played.play(&view, cx, &studio, |cx| probed(&view, cx));
    view.update_in(cx, |v, window, cx| {
        let rows = (0..53).map(|_| {
            Incoming::Event(json!({
                "type":"message_start", "message":{"role":"user","content":"live"}
            }))
        });
        v.handle_batch(rows, window, cx);
        v.bound_live_history(cx);
    });
    let answer = |message: &Value| {
        let mut replies = studio(message);
        if message["command"]["type"] == "get_messages" {
            replies[0]["record"]["data"] = json!({"messages":[],"omittedMessages":53});
        }
        replies
    };
    played.play(&view, cx, &answer, |cx| {
        view.read_with(cx, |v, _| v.history_status().is_none())
    });
    view.update(cx,|v,cx| {
        v.bound_live_history(cx);
        assert!(v.history_status().is_none());
        assert_eq!(v.transcript.items.len(),54);
        assert!(matches!(&v.transcript.items[53], Item::Notice {text,..}
            if text=="Some messages were left out because the conversation was too large to load in full. The full conversation is still saved on disk."));
    });
}

#[gpui::test]
fn checkpoint_retries_storage_failure(cx: &mut TestAppContext) {
    checkpoint_fragment(cx, 0);
}

#[gpui::test]
fn checkpoint_waits_for_fragment(cx: &mut TestAppContext) {
    checkpoint_fragment(cx, 1);
}

#[gpui::test]
fn checkpoint_keeps_late_agent_notices(cx: &mut TestAppContext) {
    checkpoint_fragment(cx, 2);
}

fn checkpoint_fragment(cx: &mut TestAppContext, first: usize) {
    use gentle_core::transcript::Item;
    let (view, cx) = remote_tab(cx);
    let mut played = Played::attach(&view, cx);
    played.play(&view, cx, &studio, |cx| probed(&view, cx));
    view.update_in(cx, |v, window, cx| {
        let rows = (0..53).map(|i| {
            Incoming::Event(json!({
                "type":"message_start", "message":{"role":"user","content":i.to_string()}
            }))
        });
        v.handle_batch(rows, window, cx);
        v.bound_live_history(cx);
    });
    for attempt in first..3 {
        view.update_in(cx, |v, window, cx| {
            if attempt > first {
                v.history_retry(cx);
            }
            if attempt == 2 {
                let error = json!({"type":"extension_error","event":"test","error":"late"});
                let retry =
                    json!({"type":"auto_retry_end","success":false,"finalError":"late retry"});
                v.handle_batch([Incoming::Event(error), Incoming::Event(retry)], window, cx);
            }
        });
        let answer = |message: &Value| {
            let mut replies = studio(message);
            let command = &message["command"]["type"];
            if command == "get_messages" {
                replies[0]["record"]["command"] = command.clone();
                replies[0]["record"]["data"] = if attempt == 0 {
                    json!({"messages":[],"omittedMessages":53,"historyError":"paging_unavailable"})
                } else {
                    json!({"messages":[{"role":"user","content":"…","historyRef":"r","historyBytes":2,"historyLast":0}],"historyPage":{"generation":"same","total":53,"start":52,"before":"older","after":null}})
                };
            } else if command == "get_history_chunk" && attempt == 2 {
                replies[0]["record"]["data"] =
                    json!({"text":"52","start":0,"previous":null,"next":null});
            }
            replies
        };
        played.play(&view, cx, &answer, |cx| {
            view.read_with(cx, |v, _| {
                v.history_status().as_deref() != Some("Loading conversation…")
            })
        });
        view.read_with(cx, |v, _| {
            if attempt < 2 {
                assert_eq!(
                    v.history_status().as_deref(),
                    Some("Couldn’t load messages. Click to retry.")
                );
                assert_eq!(v.transcript.items.len(), 53);
                assert!(matches!(&v.transcript.items[52], Item::User {text,..} if text=="52"));
            } else {
                assert!(v.history_status().is_none());
                assert!(matches!(&v.transcript.items[..],
                    [Item::User {text,..}, Item::Notice {text:a,..}, Item::Notice {text:b,..}]
                    if text=="52" && a=="Extension error (test): late" && b=="late retry"));
            }
        });
    }
}

#[gpui::test]
fn current_legacy_checkpoint_settles(cx: &mut TestAppContext) {
    legacy_checkpoint(cx, 0);
}

#[gpui::test]
fn stale_legacy_checkpoint_recovers_on_legacy_host(cx: &mut TestAppContext) {
    legacy_checkpoint(cx, 2);
}

fn legacy_checkpoint(cx: &mut TestAppContext, failures: usize) {
    use gentle_core::transcript::Item;
    let (view, cx) = remote_tab(cx);
    let mut played = Played::attach(&view, cx);
    played.play(&view, cx, &studio, |cx| probed(&view, cx));
    let row = |i: usize| json!({"role":"user","content":i.to_string()});
    let start = |i| Incoming::Event(json!({"type":"message_start","message":row(i)}));
    view.update_in(cx, |v, window, cx| {
        v.handle_batch((0..51).map(start), window, cx);
        v.bound_live_history(cx);
    });
    for remaining in (0..=failures).rev() {
        if remaining < failures {
            view.update(cx, |v, cx| v.history_retry(cx));
        }
        let mut rows = (0..51).map(row).collect::<Vec<_>>();
        if remaining == 2 {
            rows[50] = json!({"role":"custom","display":false,"content":"hidden"});
        } else if remaining == 1 {
            rows.swap(1, 2);
        }
        let answer = |message: &Value| {
            let mut replies = studio(message);
            if message["command"]["type"] == "get_messages" {
                replies[0]["record"]["command"] = json!("get_messages");
                replies[0]["record"]["data"] = json!({"messages":rows});
            }
            replies
        };
        played.play(&view, cx, &answer, |cx| {
            view.read_with(cx, |v, _| {
                v.history_status().as_deref() != Some("Loading conversation…")
            })
        });
        view.update_in(cx, |v, window, cx| {
            assert_eq!(v.transcript.items.len(), 51);
            for (i, item) in v.transcript.items.iter().enumerate() {
                assert!(matches!(item, Item::User{text,..} if text == &i.to_string()));
            }
            if remaining == 0 {
                v.handle_batch([start(51)], window, cx);
            }
            v.bound_live_history(cx);
            assert_eq!(
                v.history_status().as_deref(),
                (remaining > 0).then_some("Couldn’t load messages. Click to retry.")
            );
        });
    }
}

#[gpui::test]
fn checkpoint_rejects_unversioned_replay(cx: &mut TestAppContext) {
    use gentle_core::transcript::Item;
    let (view, cx) = remote_tab(cx);
    let mut played = Played::attach(&view, cx);
    played.play(&view, cx, &studio, |cx| probed(&view, cx));
    let hidden = json!({"role":"custom","display":false,"customType":"note","content":"hidden"});
    let row = |i: usize| json!({"role":"user","content":i.to_string()});
    let start = |i| Incoming::Event(json!({"type":"message_start","message":row(i)}));
    view.update_in(cx, |v, window, cx| {
        let event = Incoming::Event(json!({"type":"message_end","message":hidden}));
        v.handle_batch(std::iter::once(event).chain((0..53).map(start)), window, cx);
        v.bound_live_history(cx);
        v.handle_batch([start(53)], window, cx);
    });
    for attempt in 0..3 {
        if attempt > 0 {
            view.update(cx, |v, cx| v.history_retry(cx));
        }
        let fresh = attempt == 2;
        let answer = |message: &Value| {
            let mut replies = studio(message);
            if message["command"]["type"] == "get_messages" {
                replies[0]["record"]["command"] = json!("get_messages");
                replies[0]["record"]["data"] = if fresh {
                    json!({"messages":[row(53)],"historyPage":{"generation":"C","total":55,"start":54,"before":"prior","after":null}})
                } else {
                    json!({"messages":std::iter::once(hidden.clone()).chain((0..53).map(row)).collect::<Vec<_>>()})
                };
            }
            replies
        };
        played.play(&view, cx, &answer, |cx| {
            view.read_with(cx, |v, _| {
                v.history_status().as_deref() != Some("Loading conversation…")
            })
        });
        view.update(cx, |v, cx| {
            assert_eq!(v.transcript.items.len(), if fresh { 1 } else { 54 });
            assert!(
                matches!(v.transcript.items.last(), Some(Item::User {text,..}) if text == "53")
            );
            if attempt == 1 {
                v.bound_live_history(cx);
            }
            assert_eq!(
                v.history_status().as_deref(),
                (!fresh).then_some("Couldn’t load messages. Click to retry.")
            );
        });
    }
}

#[gpui::test]
fn checkpoint_rejects_replayed_generation(cx: &mut TestAppContext) {
    replay_checkpoint(cx, false, false);
}

#[gpui::test]
fn checkpoint_rejects_replayed_fragment_generation(cx: &mut TestAppContext) {
    replay_checkpoint(cx, true, false);
}

#[gpui::test]
fn checkpoint_rejects_fragment_changed_between_attempts(cx: &mut TestAppContext) {
    replay_checkpoint(cx, true, true);
}

fn replay_checkpoint(cx: &mut TestAppContext, fragment: bool, between: bool) {
    use gentle_core::transcript::Item;
    let (view, cx) = remote_tab(cx);
    let mut played = Played::attach(&view, cx);
    played.play(&view, cx, &studio, |cx| probed(&view, cx));
    let row = |i: usize| json!({"role":"user","content":i.to_string()});
    let start = |i| Incoming::Event(json!({"type":"message_start","message":row(i)}));
    view.update_in(cx, |v, window, cx| {
        // One persisted message has no visible row: the total alone cannot prove freshness.
        let hidden = Incoming::Event(json!({"type":"message_end","message":{
            "role":"custom","display":false,"customType":"note","content":"hidden"
        }}));
        v.handle_batch(
            std::iter::once(hidden).chain((0..106).map(start)),
            window,
            cx,
        );
        v.bound_live_history(cx);
        if !fragment {
            v.handle_batch([start(106)], window, cx);
        }
    });
    for attempt in 0..3 {
        if attempt > 0 {
            view.update(cx, |v, cx| v.history_retry(cx));
        }
        let fresh = attempt == 2;
        let held = RefCell::new(None);
        let answer = |message: &Value| {
            let mut replies = studio(message);
            let command = &message["command"]["type"];
            if command == "get_messages" {
                let end = if fresh { 107 } else { 106 };
                let messages = if fragment && !fresh {
                    vec![
                        json!({"role":"user","content":"…","historyRef":"r","historyBytes":3,"historyLast":0}),
                    ]
                } else {
                    (end - 50..end).map(row).collect()
                };
                replies[0]["record"]["command"] = command.clone();
                replies[0]["record"]["data"] = json!({"messages":messages,"historyPage":{
                    "generation":if fresh {"C"} else {"B"},"total":end+1,
                    "start":end+1-messages.len(),"before":"prior","after":null
                }});
            } else if command == "get_history_chunk" {
                if between {
                    assert_eq!(attempt, 0, "stale B must not request another chunk");
                }
                replies[0]["record"]["data"] =
                    json!({"start":0,"text":"105","previous":null,"next":null});
                if attempt == 0 && between {
                    replies[0]["record"]["data"] = json!({});
                } else if attempt == 0 {
                    *held.borrow_mut() = replies.pop();
                }
            }
            replies
        };
        if fragment && !between && attempt == 0 {
            played.play(&view, cx, &answer, |_| held.borrow().is_some());
            view.update_in(cx, |v, window, cx| v.handle_batch([start(106)], window, cx));
            played.session.deliver(&held.take().unwrap());
        }
        played.play(&view, cx, &answer, |cx| {
            view.read_with(cx, |v, _| {
                v.history_status().as_deref() != Some("Loading conversation…")
            })
        });
        if between && attempt == 0 {
            view.update_in(cx, |v, window, cx| v.handle_batch([start(106)], window, cx));
        }
        view.read_with(cx, |v, _| {
            assert_eq!(v.transcript.items.len(), if fresh { 50 } else { 107 });
            if between && !fresh {
                for (i, item) in v.transcript.items.iter().enumerate() {
                    assert!(matches!(item, Item::User {text,..} if text == &i.to_string()));
                }
            }
            assert!(
                matches!(v.transcript.items.last(), Some(Item::User {text,..}) if text == "106")
            );
            assert_eq!(
                v.history_status().as_deref(),
                (!fresh).then_some("Couldn’t load messages. Click to retry.")
            );
        });
    }
}

#[gpui::test]
fn short_history_checkpoints_shell_and_rejects_late_replies(cx: &mut TestAppContext) {
    use gentle_core::transcript::Item;
    let (view, cx) = remote_tab(cx);
    let mut played = Played::attach(&view, cx);
    let answer = |message: &Value| {
        let mut replies = studio(message);
        if message["type"] == "attach" {
            replies[0]["messages"] = json!(vec![json!({"role":"user","content":"old"}); 50]);
        } else if message["command"]["type"] == "bash" {
            replies[0]["record"]["data"] = json!({"exitCode":0,"output":"sentinel"});
        } else if message["command"]["type"] == "get_messages" {
            replies[0]["record"]["command"] = json!("get_messages");
            replies[0]["record"]["data"] = json!({"messages":[{"role":"bashExecution","command":"echo sentinel","output":"sentinel","exitCode":0}],"historyPage":{"generation":"first","total":51,"start":50,"before":"older","after":null}});
        }
        replies
    };
    played.play(&view, cx, &answer, |cx| probed(&view, cx));
    view.update(cx, |v, cx| v.run_text("!echo sentinel".into(), cx));
    played.play(&view, cx, &answer, |cx| {
        view.read_with(cx, |v, _| {
            !v.is_running_shell() && v.history_status().is_none()
        })
    });
    view.update_in(cx, |v, window, cx| {
        assert!(matches!(&v.transcript.items[..],[Item::Shell{output,..}] if output=="sentinel"));
        let row = |i: usize| {
            Incoming::Event(
                json!({"type":"message_start","message":{"role":"user","content":i.to_string()}}),
            )
        };
        v.handle_batch((0..105).map(row), window, cx);
        v.bound_live_history(cx);
        assert_eq!(v.transcript.items.len(), 106);
        v.handle_batch([row(105)], window, cx);
    });
    for attempt in 0..2 {
        if attempt > 0 {
            view.update(cx, |v, cx| v.history_retry(cx));
        }
        // First reply would otherwise pass generation and size checks.
        // The retry has no concurrent events, but returns the old generation.
        let delayed = |message: &Value| {
            let mut replies = answer(message);
            if attempt == 0 && message["command"]["type"] == "get_messages" {
                replies[0]["record"]["data"] = json!({
                    "messages":[{"role":"user","content":"104"}],
                    "historyPage":{"generation":"second","total":157,"start":156,"before":"older","after":null}
                });
            }
            replies
        };
        played.play(&view, cx, &delayed, |cx| {
            view.read_with(cx, |v, _| {
                v.history_status().as_deref() == Some("Couldn’t load messages. Click to retry.")
            })
        });
        view.read_with(cx, |v, _| {
            assert_eq!(v.transcript.items.len(), 107);
            for (i, item) in v.transcript.items[1..].iter().enumerate() {
                assert!(matches!(item,Item::User{text,..} if text==&i.to_string()));
            }
        });
    }
    view.update(cx, |v, cx| {
        v.history_scroll(true, false, cx);
        assert_eq!(
            v.history_status().as_deref(),
            Some("Couldn’t load messages. Click to retry.")
        );
        v.history_retry(cx);
    });
    let recovered = |message: &Value| {
        let mut replies = answer(message);
        if message["command"]["type"] == "get_messages" {
            replies[0]["record"]["data"] = json!({
                "messages":[{"role":"user","content":"105"}],
                "historyPage":{"generation":"third","total":157,"start":156,"before":"older","after":null}
            });
        }
        replies
    };
    played.play(&view, cx, &recovered, |cx| {
        view.read_with(cx, |v, _| v.history_status().is_none())
    });
    view.read_with(cx, |v, _| {
        assert!(matches!(&v.transcript.items[..], [Item::User {text,..}] if text=="105"))
    });
    assert!(
        !played
            .sent
            .iter()
            .any(|m| m["command"]["type"] == "get_history_page")
    );
}

#[gpui::test]
fn paged_history_round_trip_preserves_live_messages(cx: &mut TestAppContext) {
    use gentle_core::transcript::Item;
    let (view, cx) = remote_tab(cx);
    let mut played = Played::attach(&view, cx);
    let answer = five_pages();
    played.play(&view, cx, &answer, |cx| probed(&view, cx));
    let visible = |cx: &mut VisualTestContext| {
        view.read_with(cx, |view, _| {
            view.transcript
                .items
                .iter()
                .map(|item| match item {
                    Item::User { text, .. } => text.as_str(),
                    _ => panic!("unexpected history item"),
                })
                .collect::<String>()
        })
    };
    assert_eq!(visible(cx), "4");
    for (older, expected) in [
        (true, "34"),
        (true, "234"),
        (true, "123"),
        (true, "012"),
        (false, "123"),
        (false, "234live"),
    ] {
        view.update(cx, |view, cx| {
            view.history_scroll(older, !older, cx);
            view.history_scroll(older, !older, cx);
        });
        played.play(&view, cx, &answer, |cx| {
            view.read_with(cx, |view, _| view.history_status().is_none())
        });
        assert_eq!(visible(cx), expected);
        if expected == "012" {
            view.update_in(cx, |view, window, cx| {
                view.handle_batch(
                    [Incoming::Event(
                        json!({"type":"message_start","message":{"role":"user","content":"live"}}),
                    )],
                    window,
                    cx,
                )
            });
            assert_eq!(visible(cx), expected);
        }
    }
    assert_eq!(
        played
            .sent
            .iter()
            .filter(|m| m["command"]["type"] == "get_history_page")
            .count(),
        6
    );
}

#[gpui::test]
fn paged_history_tool_image_windows_survive_eviction(cx: &mut TestAppContext) {
    use gentle_core::transcript::Item;
    let (view, cx) = remote_tab(cx);
    let mut played = Played::attach(&view, cx);
    let answer = |message: &Value| {
        let mut replies = studio(message);
        if message["type"] == "attach" {
            replies[0]["historyPage"] =
                json!({"generation":"a","total":1,"start":0,"before":null,"after":null});
            replies[0]["messages"] = json!([{"role":"toolResult","toolName":"read","toolCallId":"c",
                "historyRef":"r","historyBytes":3,"historyImageTail":4,"historyLast":6,"content":"…"}]);
        } else if message["command"]["type"] == "get_history_chunk" {
            let start = message["command"]["offset"].as_u64().unwrap();
            let previous = match start {
                0 => None,
                3 => Some(0),
                4..=6 => Some(start - 1),
                _ => panic!("bad offset"),
            };
            let next = match start {
                0 => Some(3),
                6 => None,
                _ => Some(start + 1),
            };
            replies[0]["record"]["data"] = json!({"start":start,"previous":previous,"next":next,
                "text":if start == 0 { "界" } else { "" },
                "historyImages":[{"type":"image","mimeType":"image/png","ref":start.to_string()}]});
        }
        replies
    };
    played.play(&view, cx, &answer, |cx| {
        probed(&view, cx) && view.read_with(cx, |v, _| v.history_status().is_none())
    });
    let visible = |cx: &mut VisualTestContext| {
        view.read_with(cx, |v, _| {
            v.transcript
                .items
                .iter()
                .map(|item| {
                    let Item::Tool { images, output, .. } = item else {
                        panic!("expected tool")
                    };
                    assert_eq!(images.len(), 1);
                    let id = images[0].reference.as_deref().unwrap();
                    assert_eq!(output, if id == "0" { "界" } else { "" });
                    id.to_string()
                })
                .collect::<String>()
        })
    };
    assert_eq!(visible(cx), "6");
    for (older, expected) in [
        (true, "56"),
        (true, "456"),
        (true, "345"),
        (true, "034"),
        (false, "345"),
        (false, "456"),
    ] {
        view.update(cx, |v, cx| v.history_scroll(older, !older, cx));
        played.play(&view, cx, &answer, |cx| {
            view.read_with(cx, |v, _| v.history_status().is_none())
        });
        assert_eq!(visible(cx), expected);
    }
}

#[gpui::test]
fn paged_history_newest_giant_preserves_mixed_images(cx: &mut TestAppContext) {
    use gentle_core::transcript::Item;
    let (view, cx) = remote_tab(cx);
    let mut played = Played::attach(&view, cx);
    let answer = |message: &Value| {
        let mut replies = studio(message);
        if message["type"] == "attach" {
            replies[0]["historyPage"] =
                json!({"generation":"a","total":1,"start":0,"before":null,"after":null});
            replies[0]["messages"] = json!([{"role":"user","content":"…","historyRef":"r","historyBytes":65537,"historyLast":65536,"historyImages":[{"type":"image","mimeType":"image/png","data":"AAAA"},{"type":"image","mimeType":"image/png","ref":"image-a"}]}]);
        } else if message["command"]["type"] == "get_history_chunk" {
            replies[0]["record"]["data"] = match message["command"]["offset"].as_u64().unwrap() {
                65536 => json!({"start":65536,"text":"z","previous":0,"next":null}),
                0 => json!({"start":0,"text":"x".repeat(65536),"previous":null,"next":65536}),
                _ => panic!("unexpected offset"),
            };
        }
        replies
    };
    played.play(&view, cx, &answer, |cx| {
        probed(&view, cx) && view.read_with(cx, |v, _| v.history_status().is_none())
    });
    view.update(cx, |v, cx| v.history_scroll(true, false, cx));
    played.play(&view, cx, &answer, |cx| {
        view.read_with(cx, |v, _| v.history_status().is_none())
    });
    view.read_with(cx, |v, _| {
        let [Item::User { images, .. }, Item::User { images: tail, .. }] =
            v.transcript.items.as_slice()
        else {
            panic!("expected two fragments")
        };
        assert_eq!(images.len(), 2);
        assert_eq!(&*images[0].data, "AAAA");
        assert_eq!(images[1].reference.as_deref(), Some("image-a"));
        assert!(tail.is_empty());
    });
    let mut tool = answer(&json!({"type":"attach"})).remove(0);
    let message = &mut tool["messages"][0];
    message["role"] = json!("toolResult");
    message["toolName"] = json!("read");
    message["toolCallId"] = json!("c");
    played.session.deliver(&tool);
    played.play(&view, cx, &answer, |cx| {
        view.read_with(cx, |v, _| v.history_status().is_none())
    });
    view.read_with(cx, |v, _| {
        assert!(
            matches!(&v.transcript.items[..], [Item::Tool { call_id, name, output, .. }]
            if call_id == "c" && name == "read" && output == "z")
        );
    });
}

#[gpui::test]
fn paged_history_keeps_shell_output_at_the_live_end(cx: &mut TestAppContext) {
    use gentle_core::transcript::Item;
    let (view, cx) = remote_tab(cx);
    let mut played = Played::attach(&view, cx);
    let page = |start: u64| {
        let messages: Vec<_> = (start..start + 50)
            .map(|i| json!({"role":"user","content":i.to_string()}))
            .collect();
        json!({"messages":messages,"historyPage":{"generation":"a","total":200,"start":start,
            "before":start.checked_sub(50).map(|p|p.to_string()),"after":(start<150).then(||(start+50).to_string())}})
    };
    let answer = |message: &Value| {
        let mut replies = studio(message);
        let command = &message["command"];
        if message["type"] == "attach" {
            replies[0]
                .as_object_mut()
                .unwrap()
                .extend(page(150).as_object().unwrap().clone());
        } else if command["type"] == "get_history_page" {
            replies[0]["record"]["data"] =
                page(command["cursor"].as_str().unwrap().parse().unwrap());
        } else if command["type"] == "bash" {
            assert_eq!(command["command"], "echo sentinel");
            replies[0]["record"]["data"] = json!({"output":"sentinel","exitCode":0});
        }
        replies
    };
    played.play(&view, cx, &answer, |cx| probed(&view, cx));
    let scroll = |played: &mut Played, cx: &mut VisualTestContext, older: bool| {
        view.update(cx, |v, cx| v.history_scroll(older, !older, cx));
        played.play(&view, cx, &answer, |cx| {
            view.read_with(cx, |v, _| v.history_status().is_none())
        });
    };
    for _ in 0..3 {
        scroll(&mut played, cx, true);
    }
    view.update(cx, |v, cx| v.run_text("!echo sentinel".into(), cx));
    played.play(&view, cx, &answer, |cx| {
        view.read_with(cx, |v, _| !v.is_running_shell())
    });
    for _ in 0..2 {
        view.read_with(cx, |v, _| {
            assert!(matches!(v.transcript.items.last(),Some(Item::User{text,..}) if text=="149"))
        });
        scroll(&mut played, cx, false);
        view.read_with(cx,|v,_| {
            assert_eq!(v.transcript.items.len(),151);
            assert!(matches!(&v.transcript.items[149..], [Item::User{text,..}, Item::Shell{command,output,exit_code:Some(0),running:false}] if text=="199" && command=="echo sentinel" && output=="sentinel"));
        });
        scroll(&mut played, cx, true);
    }
    view.update_in(cx, |v, window, cx| {
        v.run_text("!echo sentinel".into(), cx);
        v.handle_batch(
            [Incoming::Event(
                json!({"type":"bash_execution_update","delta":"sentinel\n"}),
            )],
            window,
            cx,
        );
    });
    played.play(&view, cx, &answer, |cx| {
        view.read_with(cx, |v, _| !v.is_running_shell())
    });
    scroll(&mut played, cx, false);
    view.read_with(cx,|v,_|assert!(matches!(&v.transcript.items[150..], [Item::Shell{output:first,..},Item::Shell{output:second,..}] if first=="sentinel" && second=="sentinel\n")));
    // While an attached shell owns its row index, scrolling must not evict it.
    view.update(cx, |v, cx| {
        v.run_text("!echo sentinel".into(), cx);
        v.history_scroll(true, false, cx);
        assert!(v.history_status().is_none());
    });
    played.play(&view, cx, &answer, |cx| {
        view.read_with(cx, |v, _| !v.is_running_shell())
    });
    scroll(&mut played, cx, true);
    scroll(&mut played, cx, false);
    view.read_with(cx,|v,_| {
        assert_eq!(v.transcript.items.len(),153);
        assert!(matches!(v.transcript.items.last(),Some(Item::Shell{output,running:false,exit_code:Some(0),..}) if output=="sentinel"));
    });
}

#[gpui::test]
fn paged_history_reads_every_fragment_then_returns_to_latest(cx: &mut TestAppContext) {
    use gentle_core::transcript::Item;
    let (view, cx) = remote_tab(cx);
    let mut played = Played::attach(&view, cx);
    let newest = json!({"messages":[{"role":"user","content":"latest"}],"historyPage":{"generation":"a","total":2,"start":1,"before":"older","after":null}});
    let answer = |message: &Value| {
        let mut replies = studio(message);
        if message["type"] == "attach" {
            replies[0]
                .as_object_mut()
                .unwrap()
                .extend(newest.as_object().unwrap().clone());
        } else if message["command"]["type"] == "get_history_page" {
            replies[0]["record"]["data"] = if message["command"]["cursor"] == "older" {
                json!({"messages":[{"role":"user","content":"…","historyRef":"r","historyBytes":6}],"historyPage":{"generation":"a","total":2,"start":0,"before":null,"after":"newer"}})
            } else {
                newest.clone()
            };
        } else if message["command"]["type"] == "get_history_chunk" {
            assert_eq!(message["command"]["ref"], "r");
            replies[0]["record"]["data"] = match message["command"]["offset"].as_u64().unwrap() {
                0 => json!({"start":0,"text":"é","previous":null,"next":2}),
                2 => json!({"start":2,"text":"abcd","previous":0,"next":null}),
                _ => panic!("unexpected offset"),
            };
        }
        replies
    };
    played.play(&view, cx, &answer, |cx| probed(&view, cx));
    for (older, expected) in [(true, "é"), (false, "éabcd"), (false, "éabcdlatest")] {
        view.update(cx, |view, cx| view.history_scroll(older, !older, cx));
        played.play(&view, cx, &answer, |cx| {
            view.read_with(cx, |view, _| view.history_status().is_none())
        });
        view.read_with(cx, |view, _| {
            assert_eq!(
                view.transcript
                    .items
                    .iter()
                    .map(|item| match item {
                        Item::User { text, .. } => text.as_str(),
                        _ => panic!("unexpected item"),
                    })
                    .collect::<String>(),
                expected
            )
        });
    }
}

#[gpui::test]
fn paged_history_crosses_giant_in_both_directions(cx: &mut TestAppContext) {
    cross_giant(cx, false);
}

#[gpui::test]
fn paged_history_opens_newest_giant_at_the_end(cx: &mut TestAppContext) {
    cross_giant(cx, true);
}

fn cross_giant(cx: &mut TestAppContext, giant_last: bool) {
    use gentle_core::transcript::Item;
    let (view, cx) = remote_tab(cx);
    let mut played = Played::attach(&view, cx);
    let last = if giant_last { 3 } else { 4 };
    let page = |i: u64| {
        let message = if i == 3 {
            let mut placeholder = json!({"role":"user","content":"…","historyRef":"r","historyBytes":7,"historyLast":6});
            if giant_last {
                placeholder["role"] = json!("assistant");
            } else {
                placeholder["historyImages"] = json!([{"type":"image","mimeType":"image/png","ref":"image-a"},
                           {"type":"image","mimeType":"image/jpeg","data":"YWJj"}]);
            }
            placeholder
        } else {
            json!({"role":"user","content":i.to_string()})
        };
        json!({"messages":[message],"historyPage":{"generation":"a","total":last+1,"start":i,
            "before":i.checked_sub(1).map(|p|p.to_string()),"after":(i<last).then(||(i+1).to_string())}})
    };
    let answer = |message: &Value| {
        let mut replies = studio(message);
        let command = &message["command"];
        if message["type"] == "attach" {
            replies[0]
                .as_object_mut()
                .unwrap()
                .extend(page(last).as_object().unwrap().clone());
        } else if command["type"] == "get_history_page" {
            replies[0]["record"]["data"] =
                page(command["cursor"].as_str().unwrap().parse().unwrap());
        } else if command["type"] == "get_history_chunk" {
            assert_eq!(command["ref"], "r");
            replies[0]["record"]["data"] = match command["offset"].as_u64().unwrap() {
                0 => json!({"start":0,"text":"é","previous":null,"next":2}),
                2 => json!({"start":2,"text":"🌊","previous":0,"next":6}),
                6 => json!({"start":6,"text":"z","previous":2,"next":null}),
                _ => panic!("invalid UTF-8 fragment offset"),
            };
        }
        replies
    };
    played.play(&view, cx, &answer, |cx| {
        probed(&view, cx) && view.read_with(cx, |v, _| v.history_status().is_none())
    });
    let visible = |cx: &mut VisualTestContext| {
        view.read_with(cx, |v, _| {
            v.transcript
                .items
                .iter()
                .map(|item| match item {
                    Item::User { text, images } => {
                        if text == "é" {
                            assert_eq!(images.len(), 2);
                            assert_eq!(images[0].reference.as_deref(), Some("image-a"));
                            assert_eq!(images[1].mime_type, "image/jpeg");
                            assert_eq!(&*images[1].data, "YWJj");
                            assert!(images[1].reference.is_none());
                        } else {
                            assert!(images.is_empty());
                        }
                        if giant_last {
                            assert!(text.parse::<u64>().is_ok(), "assistant rendered as user");
                        }
                        text.as_str()
                    }
                    Item::Assistant {
                        blocks,
                        streaming: false,
                        ..
                    } if giant_last => {
                        let [gentle_core::transcript::Block::Text(text)] = blocks.as_slice() else {
                            panic!("expected native assistant text")
                        };
                        text.as_str()
                    }
                    _ => panic!("unexpected history item"),
                })
                .collect::<String>()
        })
    };
    let mut scroll = |older, expected: &str| {
        view.update(cx, |v, cx| v.history_scroll(older, !older, cx));
        played.play(&view, cx, &answer, |cx| {
            view.read_with(cx, |v, _| v.history_status().is_none())
        });
        assert_eq!(visible(cx), expected);
    };
    if giant_last {
        scroll(false, "z");
        scroll(true, "🌊z");
    } else {
        scroll(true, "z4");
        scroll(true, "🌊z4");
    }
    for expected in ["é🌊z", "2é🌊", "12é", "012", "012"] {
        scroll(true, expected);
    }
    for expected in ["12é", "2é🌊", "é🌊z"] {
        scroll(false, expected);
    }
    if !giant_last {
        scroll(false, "🌊z4");
    }
    scroll(false, if giant_last { "é🌊z" } else { "🌊z4" });
    assert_eq!(
        played
            .sent
            .iter()
            .filter_map(|m| m["command"]["offset"].as_u64())
            .collect::<Vec<_>>(),
        [6, 2, 0, 0, 2, 6]
    );
}

#[gpui::test]
fn paged_history_rejects_mismatched_results_and_late_refresh(cx: &mut TestAppContext) {
    use gentle_core::transcript::Item;
    let (view, cx) = remote_tab(cx);
    let mut played = Played::attach(&view, cx);
    let answer = |message: &Value| {
        let mut replies = studio(message);
        if message["type"] == "attach" {
            replies[0]["messages"] = json!([{"role":"user","content":"original"}]);
            replies[0]["historyPage"] =
                json!({"generation":"a","total":2,"start":1,"before":"older","after":null});
        } else if message["command"]["type"] == "get_history_page" {
            replies[0]["record"]["data"] = json!({"messages":[{"role":"user","content":"wrong"}],"historyPage":{"generation":"b","total":2,"start":0,"before":null,"after":"newer"}});
        }
        replies
    };
    played.play(&view, cx, &answer, |cx| probed(&view, cx));
    view.update(cx, |view, cx| view.history_scroll(true, false, cx));
    played.play(&view, cx, &answer, |cx| {
        view.read_with(cx, |view, _| {
            view.history_status().as_deref() == Some("Couldn’t load messages. Click to retry.")
        })
    });
    view.read_with(cx, |view, _| {
        assert!(matches!(&view.transcript.items[..],[Item::User{text,..}] if text=="original"))
    });
    let held = RefCell::new(Vec::new());
    let hold = |message: &Value| {
        let mut replies = studio(message);
        if matches!(
            message["command"]["type"].as_str(),
            Some("get_history_page" | "get_messages")
        ) {
            replies[0]["record"]["data"] = json!({"messages":[{"role":"user","content":"late"}],"historyPage":{"generation":"a","total":2,"start":0,"before":null,"after":"newer"}});
            held.borrow_mut().push(replies.remove(0));
        }
        replies
    };
    view.update(cx, |view, cx| {
        view.history_retry(cx);
        view.refresh_state(cx);
    });
    played.play(&view, cx, &hold, |_| held.borrow().len() == 2);
    played.session.deliver(&relay::snapshot(
        "7",
        json!([{"role":"user","content":"new"}]),
        json!({}),
        vec![],
    ));
    played.play(&view, cx, &studio, |cx| {
        view.read_with(
            cx,
            |view, _| matches!(&view.transcript.items[..],[Item::User{text,..}] if text=="new"),
        )
    });
    for reply in held.into_inner() {
        played.session.deliver(&reply);
    }
    cx.run_until_parked();
    view.read_with(cx, |view, _| {
        assert!(view.history_status().is_none());
        assert!(matches!(&view.transcript.items[..],[Item::User{text,..}] if text=="new"));
    });
}

/// `/resume` on `view` says why it lists nothing, naming [`MACHINE`], and
/// never reads this computer's session files instead.
fn names_the_machine(view: &Entity<SessionView>, cx: &mut VisualTestContext) {
    let (screen, asked) = resume(view, cx);
    // Past the wait for a tab still probing: nothing changes its mind.
    cx.executor()
        .advance_clock(crate::features::session::READ_DECIDE_WAIT * 2);
    cx.run_until_parked();
    screen.read_with(cx, |screen, _| {
        assert!(!screen.on_this_computers_files());
        assert!(screen.listed_ids().is_empty());
        let error = screen.error_text().expect("a reason");
        assert!(error.contains(MACHINE), "{error}");
    });
    // A session id typed into the filter never opens a file of this
    // computer either.
    screen.update(cx, |screen, cx| screen.press_open("a", cx));
    cx.run_until_parked();
    assert!(asked.borrow().is_empty(), "{:?}", asked.borrow());
}

/// A machine whose Gentle Shell doesn't list its sessions (a gentle-pi
/// from before `list_sessions`): the screen says so, naming the machine.
#[gpui::test]
fn resume_on_a_remote_shell_without_sessions_names_the_machine(cx: &mut TestAppContext) {
    let (view, cx) = remote_tab(cx);
    let mut played = Played::attach(&view, cx);
    let studio = |message: &Value| studio_with(false, message);
    played.play(&view, cx, &studio, |cx| probed(&view, cx));
    names_the_machine(&view, cx);
    assert!(played.asked("list_sessions").is_empty());
}

/// A remote session that is gone: the same, never this computer's files.
#[gpui::test]
fn resume_on_a_remote_session_that_ended_names_the_machine(cx: &mut TestAppContext) {
    let (view, cx) = remote_tab(cx);
    view.update(cx, |view, _| {
        view.backend.status = BackendStatus::Exited(None)
    });
    names_the_machine(&view, cx);
}

/// A remote tab still connecting (its Shell hasn't said what it offers):
/// past the wait the screen says so, naming the machine, instead of reading
/// this computer's files.
#[gpui::test]
fn resume_on_a_remote_tab_still_connecting_names_the_machine(cx: &mut TestAppContext) {
    let (view, cx) = remote_tab(cx);
    names_the_machine(&view, cx);
}

#[gpui::test]
fn short_checkpoint_with_notice_keeps_paging_eligibility(cx: &mut TestAppContext) {
    use gentle_core::transcript::Item;
    let (view, cx) = remote_tab(cx);
    let mut played = Played::attach(&view, cx);
    let row = |i: usize| json!({"role":"user","content":i.to_string()});
    let answer = |message: &Value| {
        let mut replies = studio(message);
        if message["type"] == "attach" {
            replies[0]["messages"] = json!((0..50).map(row).collect::<Vec<_>>());
        } else if message["command"]["type"] == "get_messages" {
            replies[0]["record"]["command"] = json!("get_messages");
            replies[0]["record"]["data"] = json!({"messages":(0..50).map(row).collect::<Vec<_>>()});
        }
        replies
    };
    played.play(&view, cx, &answer, |cx| probed(&view, cx));
    view.update_in(cx, |v, window, cx| {
        let notice =
            Incoming::Event(json!({"type":"extension_error","event":"test","error":"local"}));
        v.handle_batch([notice], window, cx);
        v.bound_live_history(cx);
        assert!(v.history_status().is_none());
    });
    played.play(&view, cx, &answer, |cx| {
        view.read_with(cx, |v, _| v.history_status().is_none())
    });
    view.update_in(cx, |v, window, cx| {
        assert_eq!(v.transcript.items.len(), 51);
        assert!(matches!(
            v.transcript.items.last(),
            Some(Item::Notice { .. })
        ));
        v.handle_batch(
            [Incoming::Event(
                json!({"type":"message_start","message":row(50)}),
            )],
            window,
            cx,
        );
        v.bound_live_history(cx);
        assert_eq!(v.history_status().as_deref(), Some("Loading conversation…"));
    });
}

/// Issue #1421: the host's projection leaves out a retried failed attempt
/// (and compaction drops more), so a renewal can hold fewer rows than the
/// tab counted. The automatic renewal still refuses it, but the retry the
/// bar offers takes the host's snapshot and the bar goes away.
#[gpui::test]
fn retry_takes_a_renewal_without_a_retried_attempt(cx: &mut TestAppContext) {
    use gentle_core::transcript::Item;
    let (view, cx) = remote_tab(cx);
    let mut played = Played::attach(&view, cx);
    played.play(&view, cx, &five_pages(), |cx| probed(&view, cx));
    view.update_in(cx, |v, window, cx| {
        let failed = json!({"role":"assistant","content":[],"stopReason":"error","errorMessage":"overloaded"});
        let mut rows = (0..51)
            .map(|i| {
                Incoming::Event(json!({"type":"message_start",
                    "message":{"role":"user","content":format!("live{i}")}}))
            })
            .collect::<Vec<_>>();
        rows.push(Incoming::Event(
            json!({"type":"message_start","message":failed}),
        ));
        rows.push(Incoming::Event(json!({"type":"message_end","message":failed})));
        v.handle_batch(rows, window, cx);
        v.bound_live_history(cx);
    });
    // 5 paged rows and 51 live ones: the failed attempt is not in it.
    let renewed = |message: &Value| {
        let mut replies = studio(message);
        if message["command"]["type"] == "get_messages" {
            replies[0]["record"]["data"] = json!({"messages":[{"role":"user","content":"live50"}],"historyPage":{"generation":"b","total":56,"start":55,"before":"older","after":null}});
        }
        replies
    };
    let settled = |cx: &mut VisualTestContext| {
        view.read_with(cx, |v, _| {
            v.history_status().as_deref() != Some("Loading conversation…")
        })
    };
    played.play(&view, cx, &renewed, settled);
    view.read_with(cx, |v, _| {
        assert_eq!(
            v.history_status().as_deref(),
            Some("Couldn’t load messages. Click to retry.")
        );
        assert_eq!(v.transcript.items.len(), 53);
    });
    view.update(cx, |v, cx| v.history_retry(cx));
    played.play(&view, cx, &renewed, settled);
    view.read_with(cx, |v, _| {
        assert!(v.history_status().is_none());
        assert!(matches!(&v.transcript.items[..], [Item::User { text, .. }] if text == "live50"));
    });
    let renewals = played
        .sent
        .iter()
        .filter(|m| m["command"]["type"] == "get_messages")
        .count();
    assert_eq!(renewals, 2);
}

/// A page whose fetch failed while its cursor is still current is asked
/// again as it was, and the bar goes away once it loads.
#[gpui::test]
fn retry_of_a_failed_page_asks_the_same_cursor_again(cx: &mut TestAppContext) {
    use gentle_core::transcript::Item;
    let (view, cx) = remote_tab(cx);
    let mut played = Played::attach(&view, cx);
    let answer = five_pages();
    played.play(&view, cx, &answer, |cx| probed(&view, cx));
    view.update(cx, |v, cx| v.history_scroll(true, false, cx));
    played.play(&view, cx, &studio, |cx| {
        view.read_with(cx, |v, _| {
            v.history_status().as_deref() == Some("Couldn’t load messages. Click to retry.")
        })
    });
    view.update(cx, |v, cx| v.history_retry(cx));
    played.play(&view, cx, &answer, |cx| {
        view.read_with(cx, |v, _| v.history_status().is_none())
    });
    view.read_with(cx, |v, _| {
        let texts: Vec<_> = v
            .transcript
            .items
            .iter()
            .map(|item| match item {
                Item::User { text, .. } => text.as_str(),
                _ => "?",
            })
            .collect();
        assert_eq!(texts, ["3", "4"]);
    });
    let asked: Vec<_> = played
        .sent
        .iter()
        .filter(|m| m["command"]["type"] == "get_history_page")
        .map(|m| m["command"]["cursor"].clone())
        .collect();
    assert_eq!(asked, [json!("3"), json!("3")]);
    assert!(
        !played
            .sent
            .iter()
            .any(|m| m["command"]["type"] == "get_messages")
    );
}

/// A paged tab (5 rows) whose live suffix outgrew the first page (51
/// rows), so its next settled turn renews the snapshot.
fn overgrown(cx: &mut TestAppContext) -> (Entity<SessionView>, &mut VisualTestContext, Played) {
    let (view, cx) = remote_tab(cx);
    let mut played = Played::attach(&view, cx);
    played.play(&view, cx, &five_pages(), |cx| probed(&view, cx));
    view.update_in(cx, |v, window, cx| {
        let rows = (0..51)
            .map(|i| {
                Incoming::Event(json!({"type":"message_start",
                    "message":{"role":"user","content":format!("live{i}")}}))
            })
            .collect::<Vec<_>>();
        v.handle_batch(rows, window, cx);
    });
    (view, cx, played)
}

/// The host answering every `get_messages` with `data`.
fn renewing(data: Value) -> impl Fn(&Value) -> Vec<Value> {
    move |message: &Value| {
        let mut replies = studio(message);
        if message["command"]["type"] == "get_messages" {
            replies[0]["record"]["data"] = data.clone();
        }
        replies
    }
}

/// A projection of `generation` with fewer rows (40) than the tab counted.
fn shrunk(generation: &str) -> Value {
    json!({"messages":[{"role":"user","content":"live50"}],
        "historyPage":{"generation":generation,"total":40,"start":39,"before":"older","after":null}})
}

/// Whether no renewal is loading.
fn renewal_settled(view: &Entity<SessionView>, cx: &mut VisualTestContext) -> bool {
    view.read_with(cx, |v, _| {
        v.history_status().as_deref() != Some("Loading conversation…")
    })
}

/// The tab's next renewal, answered with a shrunk projection, is refused:
/// the retry bar stays.
fn next_renewal_keeps_the_bar(
    view: &Entity<SessionView>,
    cx: &mut VisualTestContext,
    played: &mut Played,
) {
    played.play(view, cx, &renewing(shrunk("c")), |cx| {
        renewal_settled(view, cx)
    });
    view.read_with(cx, |v, _| {
        assert_eq!(
            v.history_status().as_deref(),
            Some("Couldn’t load messages. Click to retry.")
        );
    });
}

/// A paged tab whose host shrank to one page gets that page unversioned
/// (no `historyPage`). The retry bar takes it, and the paged window goes.
#[gpui::test]
fn retry_takes_a_short_unversioned_renewal_of_a_paged_tab(cx: &mut TestAppContext) {
    use gentle_core::transcript::Item;
    let (view, cx, mut played) = overgrown(cx);
    let short = renewing(json!({"messages":[{"role":"user","content":"live50"}]}));
    view.update(cx, |v, cx| v.bound_live_history(cx));
    played.play(&view, cx, &short, |cx| renewal_settled(&view, cx));
    view.read_with(cx, |v, _| {
        assert_eq!(
            v.history_status().as_deref(),
            Some("Couldn’t load messages. Click to retry.")
        );
    });
    view.update(cx, |v, cx| v.history_retry(cx));
    played.play(&view, cx, &short, |cx| renewal_settled(&view, cx));
    view.read_with(cx, |v, _| {
        assert!(v.history_status().is_none());
        assert!(matches!(&v.transcript.items[..], [Item::User { text, .. }] if text == "live50"));
    });
    // No older page is left to ask for.
    view.update(cx, |v, cx| v.history_scroll(true, false, cx));
    played.play(&view, cx, &short, |_| true);
    assert!(
        !played
            .sent
            .iter()
            .any(|m| m["command"]["type"] == "get_history_page")
    );
}

/// A retry clicked while a turn runs starts no renewal, so the automatic
/// renewal after the turn keeps the lower bound.
#[gpui::test]
fn retry_during_a_turn_leaves_the_next_renewal_bounded(cx: &mut TestAppContext) {
    let (view, cx, mut played) = overgrown(cx);
    view.update(cx, |v, cx| v.bound_live_history(cx));
    played.play(&view, cx, &renewing(shrunk("b")), |cx| {
        renewal_settled(&view, cx)
    });
    view.update_in(cx, |v, window, cx| {
        v.handle_batch(
            vec![Incoming::Event(json!({"type":"agent_start"}))],
            window,
            cx,
        );
        v.history_retry(cx);
        let settled = json!({"type":"agent_settled","aborted":false});
        v.handle_batch(vec![Incoming::Event(settled)], window, cx);
    });
    next_renewal_keeps_the_bar(&view, cx, &mut played);
}

/// A retry clicked on a renewal still loading starts nothing; once that
/// renewal is dropped on reconnect, the next one keeps the lower bound.
#[gpui::test]
fn retry_while_a_renewal_loads_leaves_the_next_renewal_bounded(cx: &mut TestAppContext) {
    let (view, cx, mut played) = overgrown(cx);
    view.update_in(cx, |v, window, cx| {
        v.bound_live_history(cx);
        v.history_retry(cx);
        let reconnecting = json!({"type": pi_rpc::remote::RECONNECTING});
        v.handle_batch(vec![Incoming::Event(reconnecting)], window, cx);
        v.bound_live_history(cx);
    });
    next_renewal_keeps_the_bar(&view, cx, &mut played);
}

/// The renewal a retry started, dropped on reconnect, takes its exception
/// with it: the next automatic renewal keeps the lower bound.
#[gpui::test]
fn dropped_retry_renewal_leaves_the_next_renewal_bounded(cx: &mut TestAppContext) {
    let (view, cx, mut played) = overgrown(cx);
    view.update(cx, |v, cx| v.bound_live_history(cx));
    played.play(&view, cx, &renewing(shrunk("b")), |cx| {
        renewal_settled(&view, cx)
    });
    view.update_in(cx, |v, window, cx| {
        v.history_retry(cx);
        let reconnecting = json!({"type": pi_rpc::remote::RECONNECTING});
        v.handle_batch(vec![Incoming::Event(reconnecting)], window, cx);
        v.bound_live_history(cx);
    });
    next_renewal_keeps_the_bar(&view, cx, &mut played);
}

/// After a retry took one short snapshot (clearing the paged window), the
/// host shrinks again: the next renewal is refused, and a retry takes it.
#[gpui::test]
fn retry_takes_a_second_short_renewal_after_the_window_cleared(cx: &mut TestAppContext) {
    use gentle_core::transcript::Item;
    let (view, cx, mut played) = overgrown(cx);
    let short = renewing(json!({"messages":[{"role":"user","content":"live50"}]}));
    view.update(cx, |v, cx| v.bound_live_history(cx));
    played.play(&view, cx, &short, |cx| renewal_settled(&view, cx));
    view.update(cx, |v, cx| v.history_retry(cx));
    played.play(&view, cx, &short, |cx| renewal_settled(&view, cx));
    view.update_in(cx, |v, window, cx| {
        let rows = (0..51)
            .map(|i| {
                Incoming::Event(json!({"type":"message_start",
                    "message":{"role":"user","content":format!("more{i}")}}))
            })
            .collect::<Vec<_>>();
        v.handle_batch(rows, window, cx);
        v.bound_live_history(cx);
    });
    let again = renewing(json!({"messages":[{"role":"user","content":"again"}]}));
    played.play(&view, cx, &again, |cx| renewal_settled(&view, cx));
    view.read_with(cx, |v, _| {
        assert_eq!(
            v.history_status().as_deref(),
            Some("Couldn’t load messages. Click to retry.")
        );
    });
    view.update(cx, |v, cx| v.history_retry(cx));
    played.play(&view, cx, &again, |cx| renewal_settled(&view, cx));
    view.read_with(cx, |v, _| {
        assert!(v.history_status().is_none());
        assert!(matches!(&v.transcript.items[..], [Item::User { text, .. }] if text == "again"));
    });
}

/// A tab of an empty conversation, linked.
fn empty_tab(cx: &mut TestAppContext) -> (Entity<SessionView>, &mut VisualTestContext, Played) {
    let (view, cx) = remote_tab(cx);
    let mut played = Played::attach(&view, cx);
    played.play(&view, cx, &studio, |cx| probed(&view, cx));
    (view, cx, played)
}

fn user(text: impl ToString) -> Value {
    json!({"role": "user", "content": text.to_string()})
}

/// The conversation goes on with `messages`.
fn hear(
    view: &Entity<SessionView>,
    cx: &mut VisualTestContext,
    messages: impl IntoIterator<Item = Value>,
) {
    let events = messages
        .into_iter()
        .map(|message| Incoming::Event(json!({"type": "message_start", "message": message})));
    let events: Vec<_> = events.collect();
    view.update_in(cx, |view, window, cx| view.handle_batch(events, window, cx));
}

/// The tab says `text` itself, in a notice.
fn note(view: &Entity<SessionView>, cx: &mut VisualTestContext, text: &str) {
    let event = json!({"type": "auto_retry_end", "success": false, "finalError": text});
    view.update_in(cx, |view, window, cx| {
        view.handle_batch([Incoming::Event(event)], window, cx)
    });
}

/// The rows on screen: a notice after `!`, a command's output after `/`.
fn on_screen(view: &Entity<SessionView>, cx: &mut VisualTestContext) -> String {
    use gentle_core::transcript::Item;
    let row = |item: &Item| match item {
        Item::User { text, .. } => text.clone(),
        Item::Notice { text, .. } => format!("!{text}"),
        Item::CommandOutput { command, .. } => format!("/{command}"),
        item => panic!("{item:?}"),
    };
    view.read_with(cx, |view, _| {
        let rows: Vec<_> = view.transcript.items.iter().map(row).collect();
        rows.join(" ")
    })
}

/// The last `messages` of a conversation of `total`.
fn newest(generation: &str, total: usize, messages: Vec<Value>) -> Value {
    let start = total - messages.len();
    json!({"messages": messages, "historyPage": {"generation": generation, "total": total,
        "start": start, "before": (start > 0).then(|| start.to_string()), "after": null}})
}

/// Renew the conversation with `data`, asking for it again when `retry`.
fn renew(
    view: &Entity<SessionView>,
    cx: &mut VisualTestContext,
    played: &mut Played,
    data: Value,
    retry: bool,
) {
    view.update(cx, |view, cx| match retry {
        true => view.history_retry(cx),
        false => view.bound_live_history(cx),
    });
    let answer = renewing(data);
    let answer = |message: &Value| {
        let mut replies = answer(message);
        if message["command"]["type"] == "get_messages" {
            // What tells the tab that this host has pages.
            replies[0]["record"]["command"] = json!("get_messages");
        }
        replies
    };
    played.play(view, cx, &answer, |cx| renewal_settled(view, cx));
}

/// S16: a notice or a command's output stays after the message it followed,
/// goes with it, and what arrives during the renewal stays at the end.
#[gpui::test]
fn a_renewal_leaves_notices_after_the_message_they_followed(cx: &mut TestAppContext) {
    let (view, cx, mut played) = empty_tab(cx);
    hear(&view, cx, (0..10).map(user));
    note(&view, cx, "old");
    hear(&view, cx, (10..51).map(user));
    note(&view, cx, "compacting");
    note(&view, cx, "compacted");
    hear(&view, cx, [user(51)]);
    view.update(cx, |view, _| {
        view.transcript.command_output("doctor".into(), Vec::new())
    });
    hear(&view, cx, [user(52)]);
    note(&view, cx, "last");
    view.update(cx, |view, cx| view.bound_live_history(cx));
    note(&view, cx, "during");
    note(&view, cx, "after");
    let page = newest("b", 53, (50..53).map(user).collect());
    played.play(&view, cx, &renewing(page), |cx| renewal_settled(&view, cx));
    assert_eq!(
        on_screen(&view, cx),
        "50 !compacting !compacted 51 /doctor 52 !last !during !after"
    );
}

/// S16: a notice put back in its place is there after the next renewal too,
/// also when the host's snapshot has fewer messages (it compacted them).
#[gpui::test]
fn a_notice_keeps_its_place_through_the_next_renewal(cx: &mut TestAppContext) {
    let (view, cx, mut played) = empty_tab(cx);
    note(&view, cx, "first");
    hear(&view, cx, (0..5).map(user));
    note(&view, cx, "gone");
    hear(&view, cx, (5..50).map(user));
    note(&view, cx, "compacted");
    hear(&view, cx, [user(50)]);
    let short = json!({"messages": (10..51).map(user).collect::<Vec<_>>()});
    renew(&view, cx, &mut played, short.clone(), false);
    renew(&view, cx, &mut played, short, true);
    let shown = on_screen(&view, cx);
    assert!(shown.starts_with("!first 10 11 "), "{shown}");
    assert!(shown.ends_with(" 49 !compacted 50"), "{shown}");
    assert!(!shown.contains("gone"), "{shown}");
    // 41 messages and 10 more: the notice is not one of them.
    hear(&view, cx, (51..60).map(user));
    view.update(cx, |view, cx| view.bound_live_history(cx));
    assert!(view.read_with(cx, |view, _| view.history_status().is_none()));
    hear(&view, cx, [user(60)]);
    let page = newest("b", 51, (48..61).map(user).collect());
    renew(&view, cx, &mut played, page, false);
    assert_eq!(
        on_screen(&view, cx),
        "48 49 !compacted 50 51 52 53 54 55 56 57 58 59 60"
    );
    // Nor does it bring the renewal after that one forward.
    hear(&view, cx, (61..111).map(user));
    view.update(cx, |view, cx| view.bound_live_history(cx));
    assert!(view.read_with(cx, |view, _| view.history_status().is_none()));
}

/// S16: older pages come before the notices put back, which leave with the
/// page of their message and come back with it.
#[gpui::test]
fn paging_leaves_notices_with_their_message(cx: &mut TestAppContext) {
    let (view, cx, mut played) = empty_tab(cx);
    hear(&view, cx, (0..52).map(user));
    note(&view, cx, "compacted");
    hear(&view, cx, [user(52)]);
    let page = newest("b", 53, vec![user(51), user(52)]);
    renew(&view, cx, &mut played, page, false);
    note(&view, cx, "live");
    // The page of the message `cursor`, or that ends before it.
    let answer = |message: &Value| {
        let mut replies = studio(message);
        if message["command"]["type"] == "get_history_page" {
            let cursor = message["command"]["cursor"].as_str().unwrap();
            let start: usize = match cursor.strip_prefix("after") {
                Some(end) => end.parse().unwrap(),
                None => cursor.parse::<usize>().unwrap() - 2,
            };
            let mut page = newest("b", start + 2, vec![user(start), user(start + 1)]);
            page["historyPage"]["total"] = json!(53);
            if start < 51 {
                page["historyPage"]["after"] = json!(format!("after{}", start + 2));
            }
            replies[0]["record"]["data"] = page;
        }
        replies
    };
    for (older, expected) in [
        (true, "49 50 51 !compacted 52 !live"),
        (true, "47 48 49 50 51 !compacted 52 !live"),
        (true, "45 46 47 48 49 50"),
        (true, "43 44 45 46 47 48"),
        (false, "45 46 47 48 49 50"),
        (false, "47 48 49 50 51 !compacted 52 !live"),
        (true, "45 46 47 48 49 50"),
        (false, "47 48 49 50 51 !compacted 52 !live"),
    ] {
        view.update(cx, |view, cx| view.history_scroll(older, !older, cx));
        played.play(&view, cx, &answer, |cx| renewal_settled(&view, cx));
        assert_eq!(on_screen(&view, cx), expected);
    }
    hear(&view, cx, [user(53)]);
    assert!(on_screen(&view, cx).ends_with("51 !compacted 52 !live 53"));
}

/// S16: among messages that say the same, a notice stays after its own.
#[gpui::test]
fn a_notice_stays_after_its_own_message_among_equal_ones(cx: &mut TestAppContext) {
    let (view, cx, mut played) = empty_tab(cx);
    hear(&view, cx, (0..10).map(|_| user("ok")));
    note(&view, cx, "old");
    hear(&view, cx, (0..41).map(|_| user("ok")));
    note(&view, cx, "recent");
    hear(&view, cx, [user("ok"), user("ok")]);
    let page = newest("b", 53, vec![user("ok"); 4]);
    renew(&view, cx, &mut played, page, false);
    assert_eq!(on_screen(&view, cx), "ok ok !recent ok ok");
}

/// S16: a notice stays though the message it followed is not in the host's
/// snapshot, or reads differently there.
#[gpui::test]
fn a_recent_notice_outlives_the_message_it_followed(cx: &mut TestAppContext) {
    let image = |kept: Value| {
        let mut block = json!({"type": "image", "mimeType": "image/png"});
        block
            .as_object_mut()
            .unwrap()
            .extend(kept.as_object().unwrap().clone());
        json!({"role": "user", "content": [{"type": "text", "text": "look"}, block]})
    };
    let sent = image(json!({"data": "AAAA"}));
    let kept = image(json!({"ref": "r"}));
    for (followed, renewed, expected) in [
        (
            user("retried"),
            vec![user(51), user(52)],
            "51 !recent 52 !last",
        ),
        (
            sent,
            vec![user(51), kept, user(52)],
            "51 look !recent 52 !last",
        ),
    ] {
        let (view, cx, mut played) = empty_tab(cx);
        hear(&view, cx, (0..52).map(user));
        hear(&view, cx, [followed]);
        note(&view, cx, "recent");
        hear(&view, cx, [user(52), user("retried too")]);
        note(&view, cx, "last");
        renew(&view, cx, &mut played, newest("b", 60, renewed), false);
        assert_eq!(on_screen(&view, cx), expected);
    }
}

/// The file of the conversation `id`, which starts with `first`.
fn saved_as(folder: &crate::TestDir, id: &str, first: &str) -> PathBuf {
    let file = folder.0.join(format!("{id}.jsonl"));
    let lines = [
        json!({"type": "session", "version": 3, "id": id, "cwd": "/w",
            "timestamp": "2026-01-01T00:00:00.000Z"}),
        json!({"type": "message", "id": "a", "parentId": null,
            "message": {"role": "user", "content": first}}),
    ];
    std::fs::write(&file, lines.map(|line| format!("{line}\n")).concat()).unwrap();
    file
}

/// The last page of a conversation of 60 messages.
fn last_page() -> Value {
    json!({"messages": [{"role": "user", "content": "which word?"}],
        "historyPage": {"generation": "a", "total": 60, "start": 59, "before": "older",
            "after": null}})
}

/// [`studio`], its session kept in `file` as `name`, of which it sends the
/// last page.
fn with_last_page(message: &Value, file: &std::path::Path, name: &Value) -> Vec<Value> {
    let mut replies = studio(message);
    let state = json!({"sessionId": "s1", "sessionFile": file, "sessionName": name});
    if message["type"] == "attach" {
        replies[0]["state"] = state;
    } else if message["command"]["type"] == "get_state" {
        replies[0]["record"]["data"] = state;
    } else if message["command"]["type"] == "get_messages" {
        replies[0]["record"]["data"] = last_page();
    }
    replies
}

/// S15: a conversation resumed with only its last page is still called by its
/// first message, and by its name when it has one.
#[gpui::test]
fn a_resumed_conversation_is_called_by_its_first_message(cx: &mut TestAppContext) {
    for (name, title) in [
        (json!(null), "remember the word mango"),
        (json!("Fruit"), "Fruit"),
    ] {
        let folder = crate::TestDir::new();
        let file = saved_as(&folder, "s1", "remember the word mango");
        let (view, cx) = super::tab(cx);
        let mut played = Played::attach(&view, cx);
        view.update(cx, |view, cx| view.open_session(file.clone(), cx));
        let answer = |message: &Value| with_last_page(message, &file, &name);
        played.play(&view, cx, &answer, |cx| {
            view.read_with(cx, |view, _| !view.transcript.items.is_empty())
        });
        view.read_with(cx, |view, _| {
            assert_eq!(view.named_title().as_deref(), Some(title));
        });
    }
}

/// S15: a conversation that outgrows a page goes on with its last one, with
/// nobody asking for it: its title stays.
#[gpui::test]
fn a_conversation_that_outgrows_a_page_keeps_its_title(cx: &mut TestAppContext) {
    let folder = crate::TestDir::new();
    let file = saved_as(&folder, "s1", "remember the word mango");
    let (view, cx) = super::tab(cx);
    let mut played = Played::attach(&view, cx);
    view.update(cx, |view, cx| view.workspace_linked(cx));
    let answer = |message: &Value| with_last_page(message, &file, &json!(null));
    played.play(&view, cx, &answer, |cx| probed(&view, cx));
    view.update_in(cx, |view, window, cx| {
        let said = |text: String| {
            Incoming::Event(json!({"type": "message_start",
                "message": {"role": "user", "content": text}}))
        };
        let more = (0..52).map(|i| said(i.to_string()));
        let rows = std::iter::once(said("remember the word mango".into())).chain(more);
        view.handle_batch(rows, window, cx);
        view.bound_live_history(cx);
    });
    let shown = |cx: &mut VisualTestContext| {
        view.read_with(cx, |view, _| {
            (view.transcript.items.len(), view.named_title().unwrap())
        })
    };
    assert_eq!(shown(cx), (53, "remember the word mango".into()));
    played.play(&view, cx, &answer, |cx| shown(cx).0 == 1);
    assert_eq!(shown(cx).1, "remember the word mango");
}

/// S15: another machine's session file is not one of this computer's, though
/// one here has the same path.
#[gpui::test]
fn another_machines_conversation_is_not_called_by_a_file_here(cx: &mut TestAppContext) {
    let folder = crate::TestDir::new();
    let file = saved_as(&folder, "s1", "of this computer");
    let (view, cx) = remote_tab(cx);
    let mut played = Played::attach(&view, cx);
    let answer = |message: &Value| with_last_page(message, &file, &json!(null));
    played.play(&view, cx, &answer, |cx| probed(&view, cx));
    view.update(cx, |view, cx| view.refresh_state(cx));
    played.play(&view, cx, &answer, |cx| {
        view.read_with(cx, |view, _| !view.transcript.items.is_empty())
    });
    view.read_with(cx, |view, _| {
        assert_eq!(view.session_file(), Some(file.clone()));
        assert_eq!(view.named_title().as_deref(), Some("which word?"));
    });
}

/// S15: another client moves the session to another conversation while the
/// title of the one it leaves is still being read: the tab is called by the
/// new one's.
#[gpui::test]
fn a_title_read_late_is_not_another_conversations(cx: &mut TestAppContext) {
    let folder = crate::TestDir::new();
    let (view, cx) = super::tab(cx);
    let _played = Played::attach(&view, cx);
    view.update(cx, |view, cx| {
        for (id, first) in [("s1", "remember the word mango"), ("s2", "tea or coffee")] {
            let mut snapshot = last_page();
            snapshot["state"] =
                json!({"sessionId": id, "sessionFile": saved_as(&folder, id, first)});
            view.apply_snapshot(&snapshot, cx);
        }
    });
    cx.run_until_parked();
    view.read_with(cx, |view, _| {
        assert_eq!(view.named_title().as_deref(), Some("tea or coffee"));
    });
}
