//! A tab whose session its server put to sleep: it may ask it nothing on its
//! own (any message starts its agent, and nobody asked for that), and showing
//! its tab wakes it, once per show. The other machine's server is played by
//! the test, as in `remote_resume`.

use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui_kit::{AppContext as _, Entity, TestAppContext, VisualTestContext};
use pi_rpc::Incoming;
use pi_rpc::desktop_rpc::{ConfigStore, DesktopMethod, PROMPT_COMMAND, SCHEMA, WIDGET_KEY};
use pi_rpc::remote::relay::{self as wire, SessionInfo};
use pi_rpc::remote::{Connection, RemoteSession, Stream};
use serde_json::{Value, json};

use super::super::SessionView;
use super::super::command_center::{NotTaken, Taken};
use super::super::state::{BackendStatus, Link};
use crate::features::remote::{self, SavedMachine};
use crate::features::session::{ReadRequest, ReadSupport};

/// The session the tab follows, and the machine whose server it is.
pub(super) const SESSION: &str = "s1";

/// The attachment number the played host tags the tab's Desktop requests
/// with.
const TAG: u64 = 3;
pub(super) const KEY: &str = "ssh://me@studio";
/// What [`Played::settle`] sends behind the tab's messages.
const MARK: &str = "played_mark";
const MACHINE: &str = "studio";

/// How long a played exchange may take before the test fails.
const DEADLINE: Duration = Duration::from_secs(10);

/// A session as a server that hibernates lists it: asleep or awake, and idle
/// either way.
pub(super) fn listed(hibernated: bool) -> SessionInfo {
    SessionInfo {
        hibernated,
        activity: Some(wire::Activity::Idle),
        ..SessionInfo::named(SESSION, "agent")
    }
}

/// A loopback pair: the app's end, and the other machine's.
pub(super) fn pair() -> (Connection, Connection) {
    let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let port = listener.local_addr().unwrap().port();
    let app = std::net::TcpStream::connect(("127.0.0.1", port)).unwrap();
    let (host, _) = listener.accept().unwrap();
    (
        Connection::plain(Stream::Tcp(app), MACHINE.into()).unwrap(),
        Connection::plain(Stream::Tcp(host), "tab".into()).unwrap(),
    )
}

/// What the tab sent on its session, in order.
pub(super) struct Played {
    pub(super) session: Arc<RemoteSession>,
    pub(super) items: async_channel::Receiver<Incoming>,
    pub(super) host: async_channel::Receiver<Value>,
    pub(super) sent: Vec<Value>,
    pub(super) _host: Connection,
    /// The app's end of the session's connection. A machine keeps its own
    /// while a session on it restarts, so what that one sent still goes out.
    pub(super) app: Arc<Connection>,
    /// The machine's own connection's other end, kept open.
    _machine: Connection,
}

/// The app paired with a machine whose server lists `sessions`, and a tab
/// following [`SESSION`] there, attached through a played connection. The
/// window has the app's root, so the warnings the tab raises show.
pub(super) fn tab(
    sessions: Vec<SessionInfo>,
    cx: &mut TestAppContext,
) -> (Entity<SessionView>, Played, &mut VisualTestContext) {
    cx.update(|cx| {
        gpui_kit::init(cx);
        cx.set_reduce_motion(true);
        // The machine this computer keeps, whose server the test plays.
        remote::load(None, None, false, cx);
    });
    let (machine_side, machine_host) = pair();
    cx.update(|cx| {
        remote::serve_machine(
            SavedMachine {
                name: MACHINE.into(),
                host: "studio".into(),
                port: 22,
                fingerprint: KEY.into(),
            },
            machine_side,
            &json!({"version": 1}),
            sessions,
            cx,
        );
    });
    let (app_side, host_side) = pair();
    let (session, items) = RemoteSession::new(SESSION);
    let app = Arc::new(app_side);
    session.attach(app.clone());
    let mut built = None;
    let (_root, cx) = cx.add_window_view(|window, cx| {
        let at = remote::SessionRef {
            machine: KEY.into(),
            machine_name: MACHINE.into(),
            session: SESSION.into(),
            title: "agent".into(),
        };
        let tab = cx.new(|cx| {
            let mut view = SessionView::new_remote(std::env::temp_dir(), at, window, cx);
            view.backend.started = true;
            view.backend.status = BackendStatus::Ready(Link::Remote(session.clone()));
            view
        });
        built = Some(tab.clone());
        gpui_kit::base::Root::new(tab, window, cx)
    });
    let view = built.expect("the tab was built");
    let mut played = Played {
        session,
        items,
        host: host_side.incoming(),
        sent: Vec::new(),
        _host: host_side,
        app,
        _machine: machine_host,
    };
    // The attachment the tab starts with: the host's snapshot of its
    // conversation, and the Desktop channel it probes and settles, none of
    // it the tab asking on its own.
    session_attached(&played);
    played.settle_answering(&view, cx, true);
    played.sent.clear();
    (view, played, cx)
}

impl Played {
    /// Hand the tab what its host sent and collect what it sends, until
    /// nothing moves.
    pub(super) fn settle(&mut self, view: &Entity<SessionView>, cx: &mut VisualTestContext) {
        self.settle_answering(view, cx, false);
    }

    /// [`Self::settle`], with a host that answers the tab's Desktop channel
    /// (`desktop_answer`) when `answering`.
    pub(super) fn settle_answering(
        &mut self,
        view: &Entity<SessionView>,
        cx: &mut VisualTestContext,
        answering: bool,
    ) {
        let deadline = Instant::now() + DEADLINE;
        // What the tab sends leaves on a writer thread and crosses a loopback
        // pair, in order: once a mark sent behind it is here, so is all of it.
        let (mut marks, mut marked) = (0, false);
        loop {
            cx.run_until_parked();
            let mut moved = false;
            let mut here = false;
            while let Ok(message) = self.host.try_recv() {
                if message["type"] == MARK {
                    here = message["n"] == marks;
                    continue;
                }
                moved = true;
                if answering {
                    for reply in desktop_answer(&message) {
                        self.session.deliver(&reply);
                    }
                }
                self.sent.push(message);
            }
            let items: Vec<Incoming> = std::iter::from_fn(|| self.items.try_recv().ok()).collect();
            if !items.is_empty() {
                moved = true;
                view.update_in(cx, |view, window, cx| view.handle_batch(items, window, cx));
            }
            assert!(Instant::now() < deadline, "the played exchange never ended");
            if moved {
                // The tab may have sent more because of it.
                marked = false;
            } else if marked && here {
                return;
            } else if marked {
                std::thread::sleep(Duration::from_millis(1));
            } else {
                marks += 1;
                marked = true;
                let mark = json!({"type": MARK, "n": marks});
                self.app.send(&mark).expect("the played connection is open");
            }
        }
    }

    /// The requests the tab sent to wake its session.
    fn woke(&self) -> Vec<Value> {
        self.sent_of("request")
            .into_iter()
            .filter(|request| request["command"]["type"] == "get_state")
            .collect()
    }

    /// Answer the request the tab sent last, as its host would.
    fn answer(&mut self, view: &Entity<SessionView>, cx: &mut VisualTestContext, data: Value) {
        let id = self
            .sent
            .last()
            .and_then(|message| message["id"].as_str())
            .expect("a request to answer")
            .to_string();
        let record = json!({"type": "response", "command": "get_state", "success": true,
                            "data": data});
        self.session.deliver(&wire::response(SESSION, &id, record));
        self.settle(view, cx);
    }

    /// What the tab sent of `kind`.
    pub(super) fn sent_of(&self, kind: &str) -> Vec<Value> {
        self.sent
            .iter()
            .filter(|message| message["type"] == kind)
            .cloned()
            .collect()
    }

    /// The Desktop requests the tab sent, as their documents.
    pub(super) fn desktop(&self) -> Vec<Value> {
        self.sent_of("desktop")
            .iter()
            .filter_map(|message| serde_json::from_str(message["payload"].as_str()?).ok())
            .collect()
    }
}

/// The host's snapshot of its conversation, which every attachment gets.
pub(super) fn session_attached(played: &Played) {
    played.session.deliver(&wire::snapshot(
        SESSION,
        json!([{"role": "user", "content": "hello"}]),
        json!({"isStreaming": false}),
        Vec::new(),
    ));
}

/// What a host with Gentle Desktop answers to a request of the tab: its
/// command listing, and the channel's capabilities and snapshot, which let
/// the tab ask its own questions.
fn desktop_answer(message: &Value) -> Vec<Value> {
    let id = message["id"].as_str().unwrap_or_default();
    let handled = || {
        wire::response(
            SESSION,
            id,
            json!({"type": "response", "command": "prompt", "success": true,
                   "data": {"disposition": "handled"}}),
        )
    };
    match message["type"].as_str() {
        Some("request") => {
            let data = match message["command"]["type"].as_str() {
                Some("get_commands") => json!({"commands": [
                    {"name": "gentle:desktop",
                     "description": "Handle a versioned Gentle Desktop RPC request",
                     "source": "extension"},
                ]}),
                _ => json!({}),
            };
            vec![wire::response(
                SESSION,
                id,
                json!({"type": "response", "command": "x", "success": true, "data": data}),
            )]
        }
        Some("desktop") => {
            let payload = message["payload"].as_str().unwrap_or_default();
            let document: Value = wire::desktop_command(payload, TAG)
                .ok()
                .and_then(|tagged| {
                    let message = tagged["message"].as_str()?;
                    serde_json::from_str(message.strip_prefix(&format!("{PROMPT_COMMAND} "))?).ok()
                })
                .unwrap_or_default();
            let data = match document["method"].as_str() {
                Some("capabilities") => json!({"schema": SCHEMA, "command": PROMPT_COMMAND,
                    "widget": WIDGET_KEY, "methods": ["get_status", "get_snapshot", "get_config",
                        "set_permission_mode"],
                    "events": ["rate_limit"]}),
                Some("get_snapshot") => json!({"schema": SCHEMA, "sequence": 1, "state": {}}),
                _ => return vec![handled()],
            };
            let line = json!({"schema": SCHEMA, "kind": "response",
                "requestId": document["requestId"], "ok": true, "data": data});
            let widget = json!({"type": "extension_ui_request", "id": "w",
                "method": "setWidget", "widgetKey": WIDGET_KEY,
                "widgetLines": [line.to_string()]});
            let Some(record) = wire::desktop_record(widget, TAG) else {
                return vec![handled()];
            };
            vec![handled(), wire::event(SESSION, record)]
        }
        _ => Vec::new(),
    }
}

/// One frame of the workspace, which tells every agent pane whether its
/// session sleeps and whether it is on screen.
fn frame(view: &Entity<SessionView>, on_screen: bool, cx: &mut VisualTestContext) {
    view.update(cx, |view, cx| view.sync_sleep(on_screen, cx));
}

/// Every request the tab makes of itself: the read a screen asked for, and
/// the channel's pumps, run as a frame or an event would run them.
fn ask_on_its_own(view: &Entity<SessionView>, cx: &mut VisualTestContext) {
    view.update(cx, |view, cx| {
        let _ = view.config_get(ConfigStore::Models, cx);
        let _ = view.read(ReadRequest::Status, cx);
        view.sync_config(cx);
        view.sync_output(cx);
        view.sync_review(cx);
        view.sync_reads(cx);
    });
}

#[gpui_kit::test]
fn a_session_asleep_is_asked_nothing_on_its_own(cx: &mut TestAppContext) {
    let (view, mut played, cx) = tab(vec![listed(true)], cx);
    // A background tab: its frame runs, and it is not on screen.
    frame(&view, false, cx);
    ask_on_its_own(&view, cx);
    played.settle(&view, cx);
    assert!(
        played.sent.is_empty(),
        "an asleep session was asked {:?}",
        played.sent
    );
    // A screen that would read from it keeps its own path instead.
    assert_eq!(
        view.read_with(cx, |view, _| view.read_support(DesktopMethod::GetStatus)),
        ReadSupport::Legacy
    );
    assert!(played.desktop().is_empty());
}

#[gpui_kit::test]
fn showing_a_sleeping_tab_wakes_it_once_and_asks_nothing_else(cx: &mut TestAppContext) {
    let (view, mut played, cx) = tab(vec![listed(true)], cx);
    // The tab is on screen for a few frames.
    for _ in 0..3 {
        frame(&view, true, cx);
    }
    played.settle(&view, cx);
    let waking = played.woke();
    assert_eq!(waking.len(), 1, "the show asked {:?}", played.sent);
    assert!(played.desktop().is_empty());

    // The agent it started answers: this show asks nothing more.
    played.answer(
        &view,
        cx,
        json!({"isStreaming": false, "model": {"id": "m", "name": "M"}}),
    );
    for _ in 0..3 {
        frame(&view, true, cx);
    }
    played.settle(&view, cx);
    assert_eq!(played.woke().len(), 1);

    // Leaving the screen and coming back is another show: it wakes it again.
    frame(&view, false, cx);
    frame(&view, true, cx);
    played.settle(&view, cx);
    assert_eq!(played.woke().len(), 2, "{:?}", played.sent);
}

/// The channel takes one request at a time: a permission mode chosen behind
/// another goes next, the last one chosen, and nothing says that it failed.
#[gpui_kit::test]
fn a_mode_chosen_behind_another_request_goes_next(cx: &mut TestAppContext) {
    use gentle_core::gentle_state::PermissionMode;

    let (view, mut played, cx) = tab(vec![listed(false)], cx);
    let asked = |played: &Played| {
        let all = played.desktop().into_iter();
        all.map(|asked| (asked["method"].clone(), asked["params"].clone()))
            .collect::<Vec<_>>()
    };
    view.update(cx, |view, cx| {
        let _ = view.config_get(ConfigStore::Models, cx);
    });
    played.settle(&view, cx);
    let reading = asked(&played);
    assert_eq!(reading.len(), 1, "{reading:?}");
    for mode in [PermissionMode::Yolo, PermissionMode::Normal] {
        view.update_in(cx, |view, window, cx| view.choose_mode(mode, window, cx));
        played.settle(&view, cx);
    }
    assert_eq!(asked(&played), reading, "one at a time");

    let id = played.sent_of("desktop")[0]["id"].clone();
    let refused = json!({"type": "response", "command": "prompt", "success": true, "data": {}});
    let refused = wire::response(SESSION, id.as_str().unwrap(), refused);
    played.session.deliver(&refused);
    played.settle(&view, cx);
    assert_eq!(
        asked(&played)[1..],
        [(
            json!("set_permission_mode"),
            json!({"mode": "normal", "persist": true})
        )]
    );
    let said = view.read_with(cx, |view, _| format!("{:?}", view.transcript.items));
    assert!(!said.contains("permission mode"), "{said}");
}

/// The agent is replaced (another one's model was chosen) or another
/// conversation opens while a mode waits: it isn't for what comes, and the tab
/// says that it wasn't applied.
#[gpui_kit::test]
fn a_mode_that_waits_is_only_for_where_it_was_chosen(cx: &mut TestAppContext) {
    use gentle_core::gentle_state::PermissionMode;

    for then in ["snapshot", "replaced", "new_session"] {
        let (view, mut played, cx) = tab(vec![listed(false)], cx);
        view.update_in(cx, |view, window, cx| {
            let _ = view.config_get(ConfigStore::Models, cx);
            view.choose_mode(PermissionMode::Normal, window, cx);
        });
        played.settle(&view, cx);
        match then {
            "snapshot" => session_attached(&played),
            "replaced" => {
                let replaced = json!({"type": pi_rpc::remote::AGENT_REPLACED});
                played.session.deliver(&wire::event(SESSION, replaced));
            }
            _ => {
                view.update_in(cx, |view, window, cx| view.new_session(window, cx));
                played.settle(&view, cx);
                let asked = played.sent_of("request");
                let asked = asked.iter().find(|it| it["command"]["type"] == then);
                let id = asked.unwrap()["id"].clone();
                let opened = json!({"type": "response", "command": then, "success": true,
                    "data": {"cancelled": false}});
                let opened = wire::response(SESSION, id.as_str().unwrap(), opened);
                played.session.deliver(&opened);
            }
        }
        played.settle_answering(&view, cx, true);
        let said = view.read_with(cx, |view, _| format!("{:?}", view.transcript.items));
        let told = "try the permission change again in a moment";
        assert_eq!(said.matches(told).count(), 1, "{then}: {said}");
        let asked = played.desktop();
        let asked = asked.iter().map(|asked| &asked["method"]);
        assert!(!asked.clone().any(|method| method == "set_permission_mode"));
    }
}

#[gpui_kit::test]
fn hibernation_wake_disconnect_adds_no_error_notice(cx: &mut TestAppContext) {
    use gentle_core::transcript::Item;

    let (view, mut played, cx) = tab(vec![listed(true)], cx);
    let notices = |cx: &mut VisualTestContext| {
        view.read_with(cx, |view, _| {
            view.transcript
                .items
                .iter()
                .filter_map(|item| match item {
                    Item::Notice { text, .. } => Some(text.clone()),
                    _ => None,
                })
                .collect::<Vec<_>>()
        })
    };
    let before = notices(cx);
    frame(&view, true, cx);
    played.settle(&view, cx);
    assert_eq!(played.woke().len(), 1);

    // Loss both fails the pending request and tells the tab it is reconnecting.
    played.session.lost();
    played.settle(&view, cx);
    assert!(view.read_with(cx, |view, _| view.reconnecting()));
    assert_eq!(notices(cx), before, "the reconnect state is enough");
    assert_eq!(played.woke().len(), 1);
}

#[gpui_kit::test]
fn reconnect_does_not_report_pending_metadata_requests(cx: &mut TestAppContext) {
    use gentle_core::transcript::Item;

    let (view, mut played, cx) = tab(vec![listed(true)], cx);
    view.update_in(cx, |view, _, cx| view.refresh_state(cx));
    played.settle(&view, cx);
    let requests = played.sent_of("request");
    for name in ["get_commands", "get_available_models"] {
        assert!(
            requests
                .iter()
                .any(|request| request["command"]["type"] == name),
            "missing {name}: {requests:?}"
        );
    }
    played.session.lost();
    played.settle(&view, cx);
    let notices = view.read_with(cx, |view, _| {
        view.transcript
            .items
            .iter()
            .filter_map(|item| match item {
                Item::Notice { text, .. } => Some(text.clone()),
                _ => None,
            })
            .collect::<Vec<_>>()
    });
    assert!(
        notices.is_empty(),
        "reconnect produced notices: {notices:?}"
    );
}

#[gpui_kit::test]
fn malformed_remote_response_is_reported_while_connected(cx: &mut TestAppContext) {
    use gentle_core::transcript::Item;

    let (view, mut played, cx) = tab(vec![listed(true)], cx);
    view.update_in(cx, |view, _, cx| view.refresh_models(cx));
    played.settle(&view, cx);
    let request = played
        .sent_of("request")
        .into_iter()
        .find(|request| request["command"]["type"] == "get_available_models")
        .expect("models request");
    played
        .session
        .deliver(&json!({"type":"response", "id":request["id"], "record":{}}));
    played.settle(&view, cx);
    view.read_with(cx, |view, _| {
        assert!(
            view.transcript.items.iter().any(|item| matches!(item,
            Item::Notice { text, .. } if text == "the connection to the other machine was lost")),
            "malformed response must not be suppressed as a disconnect"
        );
    });
}

#[gpui_kit::test]
fn hibernation_wake_still_reports_a_relay_refusal(cx: &mut TestAppContext) {
    use gentle_core::hibernation::Sleep;
    use gentle_core::transcript::{Item, NoticeLevel};

    let (view, mut played, cx) = tab(vec![listed(true)], cx);
    frame(&view, true, cx);
    played.settle(&view, cx);
    let wakes = played.woke();
    assert_eq!(wakes.len(), 1);
    let refusal = "the agent could not start";
    played
        .session
        .deliver(&json!({"type":"error", "id":wakes[0]["id"], "message":refusal}));
    played.settle(&view, cx);
    view.read_with(cx, |view, _| {
        assert_eq!(view.sleep(), Sleep::Asleep);
        assert!(!view.reconnecting());
        assert!(matches!(
            view.transcript.items.last(),
            Some(Item::Notice { level: NoticeLevel::Error, text }) if text == refusal
        ));
    });
    frame(&view, true, cx);
    played.settle(&view, cx);
    assert_eq!(played.woke().len(), 1);
}

#[gpui_kit::test]
fn hibernation_wake_reports_refusal_even_when_it_names_connection_loss(cx: &mut TestAppContext) {
    use gentle_core::transcript::{Item, NoticeLevel};

    let (view, mut played, cx) = tab(vec![listed(true)], cx);
    frame(&view, true, cx);
    played.settle(&view, cx);
    let wakes = played.woke();
    assert_eq!(wakes.len(), 1);
    let refusal = "the connection to the other machine was lost";
    played
        .session
        .deliver(&json!({"type":"error", "id":wakes[0]["id"], "message":refusal}));
    played.settle(&view, cx);
    view.read_with(cx, |view, _| {
        assert!(matches!(view.transcript.items.last(),
            Some(Item::Notice { level: NoticeLevel::Error, text }) if text == refusal));
    });
}

#[gpui_kit::test]
fn hibernation_wake_deadline_leaves_a_later_show_one_retry(cx: &mut TestAppContext) {
    use gentle_core::hibernation::Sleep;

    let (view, mut played, cx) = tab(vec![listed(true)], cx);
    frame(&view, true, cx);
    played.settle(&view, cx);
    assert_eq!(played.woke().len(), 1);
    let sleep = |cx: &mut VisualTestContext| view.read_with(cx, |view, _| view.sleep());
    assert_eq!(sleep(cx), Sleep::Waking);

    cx.executor().advance_clock(Duration::from_secs(29));
    played.settle(&view, cx);
    assert_eq!(sleep(cx), Sleep::Waking);

    cx.executor().advance_clock(Duration::from_secs(1));
    played.settle(&view, cx);
    assert_eq!(
        sleep(cx),
        Sleep::Asleep,
        "stop saying Waking on a silent relay"
    );
    assert!(!view.read_with(cx, |view, _| view.reconnecting()));

    frame(&view, true, cx);
    ask_on_its_own(&view, cx);
    played.settle(&view, cx);
    assert_eq!(
        played.woke().len(),
        1,
        "no automatic retry on the same show"
    );
    assert!(
        played.desktop().is_empty(),
        "don't poll a still-asleep session"
    );

    frame(&view, false, cx);
    for _ in 0..3 {
        frame(&view, true, cx);
    }
    played.settle(&view, cx);
    let wakes = played.woke();
    assert_eq!(wakes.len(), 2);
    assert_ne!(wakes[0]["id"], wakes[1]["id"]);
    assert_eq!(sleep(cx), Sleep::Waking);

    let old = wakes[0]["id"].as_str().unwrap();
    played.session.deliver(&wire::response(
        SESSION,
        old,
        json!({"type":"response", "command":"get_state", "success":true, "data":{}}),
    ));
    played.settle(&view, cx);
    assert_eq!(
        sleep(cx),
        Sleep::Waking,
        "the old reply cannot finish the retry"
    );
    played.answer(&view, cx, json!({"isStreaming": false}));
    assert_eq!(sleep(cx), Sleep::Asleep);
}

#[gpui_kit::test]
fn hibernation_wake_ignores_a_late_success_after_retry(cx: &mut TestAppContext) {
    late_wake_reply_after_retry(cx, |id| {
        wire::response(
            SESSION,
            id,
            json!({"type":"response", "command":"get_state", "success":true,
                   "data":{"sessionName":"stale"}}),
        )
    });
}

#[gpui_kit::test]
fn hibernation_wake_ignores_a_late_refusal_after_retry(cx: &mut TestAppContext) {
    late_wake_reply_after_retry(
        cx,
        |id| json!({"type":"error", "id":id, "message":"the first wake failed"}),
    );
}

fn late_wake_reply_after_retry(cx: &mut TestAppContext, late: impl FnOnce(&str) -> Value) {
    use gentle_core::hibernation::Sleep;

    let (view, mut played, cx) = tab(vec![listed(true)], cx);
    frame(&view, true, cx);
    played.settle(&view, cx);
    cx.executor().advance_clock(Duration::from_secs(30));
    played.settle(&view, cx);
    frame(&view, false, cx);
    frame(&view, true, cx);
    played.settle(&view, cx);
    let wakes = played.woke();
    assert_eq!(wakes.len(), 2);
    played.answer(&view, cx, json!({"sessionName": "current"}));
    let items = view.read_with(cx, |view, _| {
        assert_eq!(view.sleep(), Sleep::Asleep);
        assert_eq!(view.session_name.as_deref(), Some("current"));
        view.transcript.items.len()
    });

    played
        .session
        .deliver(&late(wakes[0]["id"].as_str().unwrap()));
    played.settle(&view, cx);
    view.read_with(cx, |view, _| {
        assert_eq!(view.sleep(), Sleep::Asleep);
        assert_eq!(view.session_name.as_deref(), Some("current"));
        assert_eq!(view.transcript.items.len(), items, "no new error notice");
    });
}

#[gpui_kit::test]
fn a_server_that_never_says_leaves_the_tab_as_it_was(cx: &mut TestAppContext) {
    // A server from before hibernation: its list says nothing of it.
    let (view, mut played, cx) = tab(vec![SessionInfo::named(SESSION, "agent")], cx);
    // Showing it wakes nothing, since nothing was asleep.
    frame(&view, true, cx);
    played.settle(&view, cx);
    assert!(
        played.sent.is_empty(),
        "an awake session was asked {:?}",
        played.sent
    );
    // And it asks its own questions as it always did.
    ask_on_its_own(&view, cx);
    played.settle(&view, cx);
    assert!(
        played.sent_of("request").is_empty(),
        "an awake session was woken: {:?}",
        played.sent
    );
    assert!(
        !played.desktop().is_empty(),
        "the tab asked nothing at all: {:?}",
        played.sent
    );
    assert!(
        view.read_with(cx, |view, _| view.sleep().asks_on_its_own()),
        "an old server's session was taken for a sleeping one"
    );
    assert_ne!(
        view.read_with(cx, |view, _| view.read_support(DesktopMethod::GetStatus)),
        ReadSupport::Legacy,
        "a screen fell back to its own path for an awake session"
    );
}

/// The attachment the tab follows its session through, to tell a restart of
/// it from the tab keeping the one it has.
pub(super) fn attachment(
    view: &Entity<SessionView>,
    cx: &mut VisualTestContext,
) -> Arc<RemoteSession> {
    view.read_with(cx, |view, _| match view.link() {
        Some(Link::Remote(session)) => session,
        _ => panic!("the tab is not following its session"),
    })
}

#[gpui_kit::test]
fn a_settings_change_does_not_restart_a_sleeping_session(cx: &mut TestAppContext) {
    let (view, mut played, cx) = tab(vec![listed(true)], cx);
    frame(&view, false, cx);
    let before = attachment(&view, cx);
    // A settings change and an update restart every tab's backend; a session
    // asleep has none to restart, and its next wake reads them as they are.
    view.update_in(cx, |view, window, cx| {
        view.reload_models(window, cx);
        view.restart_for_update(window, cx);
    });
    played.settle(&view, cx);
    assert!(
        Arc::ptr_eq(&before, &attachment(&view, cx)),
        "the backend of a sleeping session was restarted"
    );
    assert!(
        played.sent.is_empty(),
        "a sleeping session was restarted: {:?}",
        played.sent
    );
}

#[gpui_kit::test]
fn a_settings_change_restarts_an_awake_session_as_it_always_did(cx: &mut TestAppContext) {
    // The same call without a session asleep: the tab restarts its backend,
    // which attaches to the session again (and wakes it).
    let (view, mut played, cx) = tab(vec![SessionInfo::named(SESSION, "agent")], cx);
    frame(&view, false, cx);
    let before = attachment(&view, cx);
    view.update_in(cx, |view, window, cx| view.restart_for_update(window, cx));
    played.settle(&view, cx);
    assert!(
        !Arc::ptr_eq(&before, &attachment(&view, cx)),
        "an awake session was not restarted"
    );
}

/// A window with nothing in it: a tab outside it isn't drawn, so nothing
/// starts it.
struct Blank;

impl gpui_kit::Render for Blank {
    fn render(
        &mut self,
        _: &mut gpui_kit::Window,
        _: &mut gpui_kit::Context<Self>,
    ) -> impl gpui_kit::IntoElement {
        gpui_kit::div()
    }
}

/// Run the app until `connection` got a message of `kind`; everything it got
/// goes to `heard`.
fn hears(
    connection: &async_channel::Receiver<Value>,
    heard: &mut Vec<Value>,
    kind: &str,
    cx: &mut VisualTestContext,
) -> Value {
    let deadline = Instant::now() + DEADLINE;
    loop {
        cx.run_until_parked();
        while let Ok(message) = connection.try_recv() {
            heard.push(message);
        }
        if let Some(message) = heard.iter().find(|message| message["type"] == kind) {
            return message.clone();
        }
        assert!(Instant::now() < deadline, "no {kind} in {heard:?}");
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// Everything the Command center reads of a session.
fn read_from_outside(view: &Entity<SessionView>, cx: &mut VisualTestContext) {
    view.read_with(cx, |view, cx| {
        let _ = view.question();
        let _ = view.subagents();
        let _ = view.last_said();
        let _ = view.todo_brief(cx);
    });
}

#[gpui_kit::test]
fn a_session_read_from_outside_stays_asleep_until_a_message(cx: &mut TestAppContext) {
    let (view, mut played, cx) = tab(vec![listed(true)], cx);
    frame(&view, false, cx);
    read_from_outside(&view, cx);
    played.settle(&view, cx);
    assert!(played.sent.is_empty(), "reading asked {:?}", played.sent);

    // Any message its server delivers wakes it.
    let taken = view.update_in(cx, |view, window, cx| {
        view.send_message("good morning", window, cx)
    });
    assert_eq!(taken, Ok(Taken::Now));
    hears(&played.host, &mut played.sent, "request", cx);
    let sent = played.sent_of("request");
    assert_eq!(sent[0]["command"]["type"], "prompt");
    assert_eq!(sent[0]["command"]["message"], "good morning");

    // Its connection lost, there is nobody to take one.
    played.session.lost();
    played.settle(&view, cx);
    let taken = view.update_in(cx, |view, window, cx| {
        view.send_message("anyone?", window, cx)
    });
    assert_eq!(taken, Err(NotTaken::Away));
}

/// A machine whose server lists the session asleep, the other end of its
/// connection, and a tab for the session that nothing has started.
fn unstarted(cx: &mut TestAppContext) -> (Entity<SessionView>, Connection, &mut VisualTestContext) {
    // The machine's connection wakes the app from its own threads.
    cx.executor().allow_parking();
    cx.update(|cx| {
        gpui_kit::init(cx);
        cx.set_reduce_motion(true);
        remote::load(None, None, false, cx);
    });
    let (machine_side, host) = pair();
    let machine = SavedMachine {
        name: MACHINE.into(),
        host: "studio".into(),
        port: 22,
        fingerprint: KEY.into(),
    };
    let hello = json!({"version": 1});
    cx.update(|cx| remote::serve_machine(machine, machine_side, &hello, vec![listed(true)], cx));
    // With the app's root, so the warnings the tab raises show.
    let (_, cx) = cx.add_window_view(|window, cx| {
        let blank = cx.new(|_| Blank);
        gpui_kit::base::Root::new(blank, window, cx)
    });
    let view = cx.update(|window, cx| {
        let at = remote::SessionRef {
            machine: KEY.into(),
            machine_name: MACHINE.into(),
            session: SESSION.into(),
            title: "agent".into(),
        };
        gpui_kit::AppContext::new(cx, |cx| {
            SessionView::new_remote(std::env::temp_dir(), at, window, cx)
        })
    });
    (view, host, cx)
}

/// A tab never shown starts for the message; one its machine's reconnection
/// left out because its session sleeps attaches for it. Either way the
/// message goes once the session's snapshot came.
#[gpui_kit::test]
fn a_message_starts_or_attaches_the_tab_it_is_for(cx: &mut TestAppContext) {
    let (view, host, cx) = unstarted(cx);
    let hello = json!({"version": 1});
    let prompted = |incoming: &async_channel::Receiver<Value>,
                    heard: &mut Vec<Value>,
                    cx: &mut VisualTestContext| {
        hears(incoming, heard, "attach", cx);
        assert!(heard.iter().all(|message| message["type"] != "request"));
        attachment(&view, cx).deliver(&wire::snapshot(
            SESSION,
            json!([{"role": "user", "content": "hello"}]),
            json!({"isStreaming": false}),
            Vec::new(),
        ));
        let deadline = Instant::now() + DEADLINE;
        loop {
            hears(incoming, heard, "request", cx);
            let prompt = heard.iter().find(|m| m["command"]["type"] == "prompt");
            if let Some(prompt) = prompt {
                return prompt["command"]["message"].as_str().unwrap().to_string();
            }
            assert!(Instant::now() < deadline, "no prompt in {heard:?}");
        }
    };

    read_from_outside(&view, cx);
    cx.run_until_parked();
    assert!(!view.read_with(cx, |view, _| view.backend.started));
    let (incoming, mut heard) = (host.incoming(), Vec::new());
    let taken = view.update_in(cx, |view, window, cx| {
        view.send_message("start", window, cx)
    });
    assert_eq!(taken, Ok(Taken::OnceUp));
    assert_eq!(prompted(&incoming, &mut heard, cx), "start");

    let (again, host) = pair();
    cx.update(|_, cx| remote::reconnect(KEY, Some(again), &hello, cx));
    let (incoming, mut heard) = (host.incoming(), Vec::new());
    hears(&incoming, &mut heard, "list", cx);
    host.send(&wire::sessions(&[listed(true)])).unwrap();
    let deadline = Instant::now() + DEADLINE;
    while !view.update(cx, |view, cx| {
        view.sync_sleep(false, cx);
        view.reconnecting() && view.asleep
    }) {
        assert!(Instant::now() < deadline, "never listed asleep");
        cx.run_until_parked();
        std::thread::sleep(Duration::from_millis(5));
    }
    read_from_outside(&view, cx);
    cx.run_until_parked();
    assert!(heard.iter().all(|message| message["type"] != "attach"));
    // The list may still be on its way: the attach waits for it.
    while view
        .update_in(cx, |view, window, cx| view.send_message("wake", window, cx))
        .is_err()
    {
        assert!(Instant::now() < deadline, "never taken");
        cx.run_until_parked();
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(prompted(&incoming, &mut heard, cx), "wake");
}

/// Followed and not caught up yet, now or after a restart, the tab can't tell
/// that a turn runs: the message waits for the snapshot and steers.
#[gpui_kit::test]
fn a_message_waits_for_a_followed_sessions_snapshot(cx: &mut TestAppContext) {
    let (view, host, cx) = unstarted(cx);
    let incoming = host.incoming();
    view.update_in(cx, |view, window, cx| view.ensure_started(window, cx));
    for text in ["first", "again"] {
        let mut heard = Vec::new();
        hears(&incoming, &mut heard, "attach", cx);
        view.update_in(cx, |view, window, cx| {
            let sent = view.send_message(text, window, cx);
            assert_eq!(sent, Ok(Taken::OnceUp));
            assert_eq!(view.waiting_text(), Some(text));
        });
        attachment(&view, cx).deliver(&wire::snapshot(
            SESSION,
            json!([{"role": "user", "content": "hello"}]),
            json!({"isStreaming": true}),
            Vec::new(),
        ));
        let deadline = Instant::now() + DEADLINE;
        let prompt = loop {
            hears(&incoming, &mut heard, "request", cx);
            if let Some(prompt) = heard.iter().find(|m| m["command"]["type"] == "prompt") {
                break prompt["command"].clone();
            }
            assert!(Instant::now() < deadline, "no prompt in {heard:?}");
        };
        assert_eq!(prompt["message"], text);
        assert_eq!(prompt["streamingBehavior"], "steer");
        // The followed session ends and is followed again.
        view.update_in(cx, |view, window, cx| {
            view.backend.status = BackendStatus::Exited(None);
            view.restart_stopped(window, cx);
        });
    }
}

/// A tab its machine's reconnection left out because the session slept, and
/// shown once another client's prompt woke it: with the answer half written,
/// and with it in the snapshot but its end not told yet. It shows the prompt
/// and the answer, once (#1504).
#[gpui_kit::test]
fn a_tab_shown_after_another_client_woke_its_session_shows_the_answer_once(
    cx: &mut TestAppContext,
) {
    use gentle_core::transcript::{Block, Item};

    let (view, host, cx) = unstarted(cx);
    let hello = json!({"role": "user", "content": "hello"});
    let asked = json!({"role": "user", "content": "connected?"});
    let answer = json!({"role": "assistant", "timestamp": 7, "stopReason": "stop",
        "content": [{"type": "thinking", "thinking": ""}, {"type": "text", "text": "Yes"}]});
    let snapshot = |messages: Value, streaming: bool| {
        let state = json!({"isStreaming": streaming});
        wire::snapshot(SESSION, messages, state, Vec::new())
    };
    view.update_in(cx, |view, window, cx| view.ensure_started(window, cx));
    hears(&host.incoming(), &mut Vec::new(), "attach", cx);
    attachment(&view, cx).deliver(&snapshot(json!([hello]), false));
    cx.run_until_parked();

    let update = json!({"type": "message_update", "assistantMessageEvent":
        {"type": "text_delta", "contentIndex": 1, "delta": "s"}});
    let midway = (json!([hello, asked]), Some(update));
    let at_its_end = (json!([hello, asked, answer]), None);
    for (messages, update) in [midway, at_its_end] {
        let (again, host) = pair();
        let machine = json!({"version": 1});
        cx.update(|_, cx| remote::reconnect(KEY, Some(again), &machine, cx));
        let (incoming, mut heard) = (host.incoming(), Vec::new());
        hears(&incoming, &mut heard, "list", cx);
        host.send(&wire::sessions(&[listed(true)])).unwrap();
        let deadline = Instant::now() + DEADLINE;
        while !view.update(cx, |view, cx| {
            view.sync_sleep(false, cx);
            view.reconnecting() && view.asleep
        }) {
            assert!(Instant::now() < deadline, "never listed asleep");
            cx.run_until_parked();
            std::thread::sleep(Duration::from_millis(5));
        }
        // The other client's prompt wakes it; this tab is still hidden.
        host.send(&wire::sessions(&[listed(false)])).unwrap();
        while view.update(cx, |view, cx| {
            view.sync_sleep(false, cx);
            view.asleep
        }) {
            assert!(Instant::now() < deadline, "never listed awake");
            cx.run_until_parked();
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(heard.iter().all(|message| message["type"] != "attach"));
        view.update(cx, |view, cx| view.sync_sleep(true, cx));
        hears(&incoming, &mut heard, "attach", cx);

        let session = attachment(&view, cx);
        session.deliver(&snapshot(messages, true));
        let end = json!({"type": "message_end", "message": answer});
        let settled = json!({"type": "agent_settled", "aborted": false});
        for record in update.into_iter().chain([end, settled]) {
            session.deliver(&wire::event(SESSION, record));
        }
        while view.read_with(cx, |view, _| view.reconnecting() || view.transcript.running) {
            assert!(Instant::now() < deadline, "the turn never ended");
            cx.run_until_parked();
            std::thread::sleep(Duration::from_millis(5));
        }
        view.read_with(cx, |view, _| {
            let items = &view.transcript.items;
            assert!(
                matches!(&items[..], [
                    Item::User { text: first, .. },
                    Item::User { text: prompt, .. },
                    Item::Assistant { blocks, streaming: false, error: None },
                ] if first == "hello" && prompt == "connected?"
                    && blocks[1..] == [Block::Text("Yes".into())]),
                "{items:?}"
            );
        });
    }
}
