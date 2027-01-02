//! Another machine's sessions as tabs. The other machine is a host in this
//! test process, over 127.0.0.1, whose server the test plays: it answers
//! `list` and `attach`, and hands everything else the app sends to the
//! test, which answers as a server would.

use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui_kit::{AppContext as _, Entity, IntoElement, Render, TestAppContext, VisualTestContext};
use pi_rpc::UiAnswer;
use pi_rpc::remote::Connection;
use pi_rpc::remote::relay::{self as wire, SessionInfo};
use serde_json::{Value, json};

use super::super::{SessionRef, add_machine, get};
use super::Scratch;
use super::machines::Other;
use crate::features::session::SessionView;

const SESSION: &str = "s1";

/// The other machine's server, as the test plays it.
struct Server {
    connection: Arc<Connection>,
    /// What the app sent, including `list` and `attach`.
    heard: async_channel::Receiver<Value>,
    /// Everything it sent, kept as it arrives, for what a test looks at more
    /// than once.
    log: Vec<Value>,
}

impl Server {
    /// Serve `connection`: `list` gets `sessions`, `attach` a snapshot of
    /// a conversation of one prompt, "hello". Everything either side says is
    /// kept, so a test can look at what came and went in any order.
    fn serve(connection: Connection, sessions: Vec<SessionInfo>) -> Self {
        Self::serve_with_list(connection, Some(sessions))
    }

    fn serve_with_list(connection: Connection, sessions: Option<Vec<SessionInfo>>) -> Self {
        let connection = Arc::new(connection);
        let (tell, heard) = async_channel::unbounded();
        let incoming = connection.incoming();
        let answering = connection.clone();
        std::thread::spawn(move || {
            while let Ok(message) = incoming.recv_blocking() {
                let reply = match message["type"].as_str() {
                    Some("list") => sessions.as_deref().map(wire::sessions),
                    Some("attach") => Some(wire::snapshot(
                        message["session"].as_str().unwrap_or_default(),
                        json!([{"role": "user", "content": "hello"}]),
                        json!({"isStreaming": false}),
                        Vec::new(),
                    )),
                    _ => None,
                };
                let _ = tell.send_blocking(message);
                if let Some(reply) = reply {
                    let _ = answering.send(&reply);
                }
            }
        });
        Self {
            connection,
            heard,
            log: Vec::new(),
        }
    }

    fn send(&self, message: Value) {
        self.connection.send(&message).unwrap();
    }

    /// Everything the app sent of `kind` so far, in order.
    fn seen(&mut self, kind: &str, cx: &mut VisualTestContext) -> Vec<Value> {
        cx.run_until_parked();
        while let Ok(message) = self.heard.try_recv() {
            self.log.push(message);
        }
        self.log
            .iter()
            .filter(|message| message["type"] == kind)
            .cloned()
            .collect()
    }

    /// The next message the app sent of `kind`.
    fn next(&self, kind: &str, cx: &mut VisualTestContext) -> Value {
        let mut found = None;
        until(cx, kind, |_| {
            while let Ok(message) = self.heard.try_recv() {
                if message["type"] == kind {
                    found = Some(message);
                    return true;
                }
            }
            false
        });
        found.unwrap()
    }
}

fn session(id: &str, title: &str) -> SessionInfo {
    SessionInfo::named(id, title)
}

/// A session its server put to sleep: listed, idle, with no agent of its own.
fn hibernated(id: &str, title: &str) -> SessionInfo {
    SessionInfo {
        hibernated: true,
        activity: Some(wire::Activity::Idle),
        ..SessionInfo::named(id, title)
    }
}

/// Run the app until `done` holds, while the network's threads work.
fn until(
    cx: &mut VisualTestContext,
    what: &str,
    mut done: impl FnMut(&mut VisualTestContext) -> bool,
) {
    let deadline = Instant::now() + Duration::from_secs(20);
    while !done(cx) {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        cx.executor().advance_clock(Duration::from_millis(20));
        cx.run_until_parked();
        std::thread::sleep(Duration::from_millis(2));
    }
}

/// The sessions the app lists for the other machine.
fn listed(cx: &mut VisualTestContext) -> Vec<(String, String)> {
    cx.update(|_, cx| {
        get(cx)
            .unwrap()
            .machines()
            .first()
            .map(|machine| {
                machine
                    .sessions
                    .iter()
                    .map(|info| (info.id.clone(), info.title.clone()))
                    .collect()
            })
            .unwrap_or_default()
    })
}

/// A window with nothing in it but the app's root, which a tab's toasts
/// need; the tabs live outside it, so dropping one releases it.
struct Blank;

impl Render for Blank {
    fn render(
        &mut self,
        _: &mut gpui_kit::Window,
        _: &mut gpui_kit::Context<Self>,
    ) -> impl IntoElement {
        gpui_kit::div()
    }
}

/// The app paired with another machine whose server lists `sessions`; its
/// key, the machine, its server, and a window.
fn paired<'a>(
    scratch: &Scratch,
    sessions: Vec<SessionInfo>,
    cx: &'a mut TestAppContext,
) -> (String, Other, Server, &'a mut VisualTestContext) {
    cx.executor().allow_parking();
    cx.update(|cx| {
        gpui_kit::init(cx);
        cx.set_reduce_motion(true);
    });
    scratch.start(cx);
    let other = Other::new(scratch, "studio");
    let link = other.link();
    cx.update(|cx| add_machine(&link, "laptop", cx));
    let server = Server::serve(other.admitted(cx), sessions);
    let (_root, cx) = cx.add_window_view(|window, cx| {
        let blank = cx.new(|_| Blank);
        gpui_kit::base::Root::new(blank, window, cx)
    });
    until(cx, "the machine to list", |cx| !listed(cx).is_empty());
    let machine = other.host.identity().fingerprint();
    (machine, other, server, cx)
}

/// A tab following the other machine's session [`SESSION`].
fn remote_tab(scratch: &Scratch, machine: &str, cx: &mut VisualTestContext) -> Entity<SessionView> {
    let at = SessionRef {
        machine: machine.to_string(),
        machine_name: "studio".into(),
        session: SESSION.into(),
        title: "agent".into(),
    };
    let dir = scratch.0.clone();
    cx.update(|window, cx| {
        cx.new(|cx| {
            let mut tab = SessionView::new_remote(dir, at, window, cx);
            tab.ensure_started(window, cx);
            tab
        })
    })
}

fn named(tab: &Entity<SessionView>, cx: &mut VisualTestContext) -> Option<String> {
    tab.read_with(cx, |tab, _| tab.named_title())
}

fn needs_you(tab: &Entity<SessionView>, cx: &mut VisualTestContext) -> bool {
    tab.read_with(cx, |tab, _| tab.needs_you())
}

fn renamed(name: &str) -> Value {
    wire::event(
        SESSION,
        json!({"type": "session_info_changed", "name": name}),
    )
}

#[gpui_kit::test]
fn a_machines_session_list_follows_its_host(cx: &mut TestAppContext) {
    let scratch = Scratch::new("tabs-list");
    let (_, _other, server, cx) = paired(&scratch, vec![session(SESSION, "agent")], cx);
    assert_eq!(listed(cx), [(SESSION.to_string(), "agent".to_string())]);

    let both = vec![session(SESSION, "Renamed"), session("s2", "second")];
    server.send(wire::sessions(&both));
    until(cx, "the new list", |cx| {
        listed(cx)
            == [
                (SESSION.to_string(), "Renamed".to_string()),
                ("s2".to_string(), "second".to_string()),
            ]
    });
    server.send(wire::sessions(&both[1..]));
    until(cx, "the closed session to go", |cx| listed(cx).len() == 1);
}

#[gpui_kit::test]
fn opening_a_session_shows_its_snapshot_then_its_events(cx: &mut TestAppContext) {
    let scratch = Scratch::new("tabs-open");
    let (machine, _other, server, cx) = paired(&scratch, vec![session(SESSION, "agent")], cx);
    let tab = remote_tab(&scratch, &machine, cx);
    assert_eq!(tab.read_with(cx, |tab, _| tab.title()), "agent · studio");

    until(cx, "the snapshot", |cx| {
        named(&tab, cx).as_deref() == Some("hello")
    });
    server.send(renamed("Renamed"));
    until(cx, "the event", |cx| {
        named(&tab, cx).as_deref() == Some("Renamed")
    });
}

#[gpui_kit::test]
fn a_prompt_from_a_remote_tab_reaches_the_host_and_its_answer_comes_back(cx: &mut TestAppContext) {
    let scratch = Scratch::new("tabs-prompt");
    let (machine, _other, server, cx) = paired(&scratch, vec![session(SESSION, "agent")], cx);
    let tab = remote_tab(&scratch, &machine, cx);
    until(cx, "the snapshot", |cx| named(&tab, cx).is_some());

    let answer = std::rc::Rc::new(std::cell::RefCell::new(None));
    tab.update(cx, |tab, cx| {
        let answer = answer.clone();
        tab.run_extension_command("handled".into(), cx, move |result, _, _| {
            *answer.borrow_mut() = Some(result);
        });
    });
    // Past the tab's own requests (models, commands, state).
    let request = loop {
        let request = server.next("request", cx);
        if request["command"]["type"] == "prompt" {
            break request;
        }
    };
    assert_eq!(request["session"], SESSION);
    assert_eq!(request["command"]["message"], "handled");
    server.send(wire::response(
        SESSION,
        request["id"].as_str().unwrap(),
        json!({"type": "response", "command": "prompt", "success": true,
               "data": {"disposition": "handled"}}),
    ));
    until(cx, "the answer", |_| answer.borrow().is_some());
    assert_eq!(answer.borrow_mut().take(), Some(Ok(())));
}

#[gpui_kit::test]
fn a_question_is_answered_from_a_remote_tab_and_resolved_by_its_host(cx: &mut TestAppContext) {
    let scratch = Scratch::new("tabs-answer");
    let (machine, _other, server, cx) = paired(&scratch, vec![session(SESSION, "agent")], cx);
    let tab = remote_tab(&scratch, &machine, cx);
    until(cx, "the snapshot", |cx| named(&tab, cx).is_some());
    let ask = |id: &str| {
        wire::event(
            SESSION,
            json!({"type": "extension_ui_request", "id": id, "method": "confirm",
                   "title": "Go?", "message": "Sure?"}),
        )
    };

    server.send(ask("q1"));
    until(cx, "the question", |cx| needs_you(&tab, cx));
    tab.update_in(cx, |tab, window, cx| {
        tab.answer_dialog(UiAnswer::Confirmed(true), window, cx)
    });
    let answer = server.next("answer", cx);
    assert_eq!(
        answer,
        json!({"type": "answer", "session": SESSION, "id": "q1", "confirmed": true})
    );
    assert!(!needs_you(&tab, cx));

    // Answered elsewhere (on the host, or another device): the tab's copy
    // goes.
    server.send(ask("q2"));
    until(cx, "the second question", |cx| needs_you(&tab, cx));
    server.send(wire::resolved(SESSION, "q2"));
    until(cx, "the tab to drop it", |cx| !needs_you(&tab, cx));
}

#[gpui_kit::test]
fn closing_a_remote_tab_detaches_it(cx: &mut TestAppContext) {
    let scratch = Scratch::new("tabs-close");
    let (machine, _other, server, cx) = paired(&scratch, vec![session(SESSION, "agent")], cx);
    let tab = remote_tab(&scratch, &machine, cx);
    until(cx, "the snapshot", |cx| named(&tab, cx).is_some());
    drop(tab);
    cx.update(|_, _| {});
    assert_eq!(
        server.next("detach", cx),
        json!({"type": "detach", "session": SESSION})
    );
}

#[gpui_kit::test]
fn a_lost_connection_shows_reconnecting_and_reattaches_with_a_fresh_snapshot(
    cx: &mut TestAppContext,
) {
    let scratch = Scratch::new("tabs-reconnect");
    let (machine, mut other, server, cx) = paired(&scratch, vec![session(SESSION, "agent")], cx);
    let tab = remote_tab(&scratch, &machine, cx);
    until(cx, "the snapshot", |cx| {
        named(&tab, cx).as_deref() == Some("hello")
    });
    server.send(renamed("Renamed"));
    until(cx, "the event", |cx| {
        named(&tab, cx).as_deref() == Some("Renamed")
    });

    // The machine goes away.
    other.stop();
    server.connection.finish();
    let reconnecting = |tab: &Entity<SessionView>, cx: &mut VisualTestContext| {
        tab.read_with(cx, |tab, _| tab.reconnecting())
    };
    until(cx, "reconnecting", |cx| reconnecting(&tab, cx));

    // Back: the tab attaches again and shows the conversation as the host
    // has it, without the name the event gave before.
    other.listen();
    let mut server = Server::serve(other.admitted(cx), vec![session(SESSION, "agent")]);
    until(cx, "the reattach", |cx| !reconnecting(&tab, cx));
    assert_eq!(
        server.seen("attach", cx),
        vec![json!({"type": "attach", "session": SESSION, "historyPaging": true})]
    );
    assert_eq!(named(&tab, cx).as_deref(), Some("hello"));
}

#[gpui_kit::test]
fn a_sleeping_session_is_reattached_only_once_its_tab_is_shown(cx: &mut TestAppContext) {
    let scratch = Scratch::new("tabs-sleep");
    let (machine, mut other, server, cx) = paired(&scratch, vec![hibernated(SESSION, "agent")], cx);
    let tab = remote_tab(&scratch, &machine, cx);
    until(cx, "the snapshot", |cx| {
        named(&tab, cx).as_deref() == Some("hello")
    });

    // The machine goes away and comes back, its session still asleep.
    other.stop();
    server.connection.finish();
    let reconnecting = |tab: &Entity<SessionView>, cx: &mut VisualTestContext| {
        tab.read_with(cx, |tab, _| tab.reconnecting())
    };
    until(cx, "reconnecting", |cx| reconnecting(&tab, cx));
    other.listen();
    let mut server = Server::serve(other.admitted(cx), vec![hibernated(SESSION, "back")]);
    // Wait until the app has received the fresh listing, not just until
    // the server has seen the list request.
    until(cx, "the new asleep listing", |cx| {
        listed(cx) == [(SESSION.into(), "back".into())]
    });
    assert!(server.seen("attach", cx).is_empty(), "the tab attached");
    assert!(reconnecting(&tab, cx));

    // Shown, its tab attaches, which is what wakes it.
    assert_reattached(&tab, &mut server, cx);
}

/// Its server closes sessions asleep for too long, but not one a tab is on:
/// the tab left asleep says so on each connection, and says when it goes. The
/// other sleeping sessions of the machine, which nobody opened, are not held.
#[gpui_kit::test]
fn a_hidden_tab_left_asleep_holds_its_session_until_it_closes(cx: &mut TestAppContext) {
    let scratch = Scratch::new("tabs-hold");
    let (machine, _other, _server, cx) = paired(&scratch, vec![hibernated(SESSION, "agent")], cx);
    let tab = remote_tab(&scratch, &machine, cx);
    until(cx, "the snapshot", |cx| {
        named(&tab, cx).as_deref() == Some("hello")
    });
    let connected = |holds: bool, title: &str, cx: &mut VisualTestContext| {
        let (near, far) = super::agents::pair();
        let mut list = vec![hibernated(SESSION, title)];
        list.extend((0..20).map(|n| hibernated(&format!("triage-{n}"), "triage")));
        let server = Server::serve(far, list);
        let hello = json!({"type": "hello", "version": 1, "holdsAsleep": holds});
        cx.update(|_, cx| crate::features::remote::reconnect(&machine, Some(near), &hello, cx));
        until(cx, "the listing", |cx| {
            listed(cx).first() == Some(&(SESSION.into(), title.into()))
        });
        server
    };
    for title in ["back", "back again"] {
        let mut server = connected(true, title, cx);
        until(cx, "the hold", |cx| !server.seen("hold", cx).is_empty());
        assert_eq!(server.seen("hold", cx), [wire::hold(SESSION)]);
        assert!(server.seen("attach", cx).is_empty(), "the tab attached");
    }
    // An older server isn't sent what it doesn't know.
    let mut older = connected(false, "older", cx);
    assert!(older.seen("hold", cx).is_empty());

    let mut server = connected(true, "newer", cx);
    until(cx, "the hold", |cx| !server.seen("hold", cx).is_empty());
    assert!(server.seen("detach", cx).is_empty());
    drop(tab);
    cx.update(|_, _| ());
    until(cx, "the detach", |cx| !server.seen("detach", cx).is_empty());
    assert_eq!(server.seen("detach", cx), [wire::detach(SESSION)]);
}

/// One hold per connection for each followed session, however its lists come,
/// and none for a session that is gone; a tab that starts following after the
/// listing is held too. The attach to `s2` is a wire barrier: what the lists
/// before it made the app send arrives first.
#[gpui_kit::test]
fn a_hidden_tab_holds_its_session_once_and_not_when_it_is_gone(cx: &mut TestAppContext) {
    let scratch = Scratch::new("tabs-hold-once");
    let (machine, _other, _server, cx) = paired(&scratch, vec![hibernated(SESSION, "agent")], cx);
    let tab = remote_tab(&scratch, &machine, cx);
    until(cx, "the snapshot", |cx| {
        named(&tab, cx).as_deref() == Some("hello")
    });
    let held = |lists: [Vec<SessionInfo>; 2], cx: &mut VisualTestContext| {
        let (near, far) = super::agents::pair();
        let mut server = Server::serve_with_list(far, None);
        let hello = json!({"type": "hello", "version": 1, "holdsAsleep": true});
        cx.update(|_, cx| crate::features::remote::reconnect(&machine, Some(near), &hello, cx));
        until(cx, "the list request", |cx| {
            !server.seen("list", cx).is_empty()
        });
        for list in lists {
            let title = list.last().unwrap().title.clone();
            server.send(wire::sessions(&list));
            until(cx, "the listing", |cx| {
                listed(cx).last().is_some_and(|(_, last)| *last == title)
            });
            // Past the wait for a list that never comes.
            cx.executor().advance_clock(Duration::from_secs(5));
        }
        let at = SessionRef {
            machine: machine.clone(),
            machine_name: "studio".into(),
            session: "s2".into(),
            title: "fresh".into(),
        };
        let _follower = cx.update(|_, cx| crate::features::remote::follow(&at, cx).unwrap());
        until(cx, "the barrier", |cx| {
            !server.seen("attach", cx).is_empty()
        });
        assert_eq!(server.seen("attach", cx), [wire::paged_attach("s2")]);
        server.seen("hold", cx)
    };
    let list = |title: &str| vec![hibernated(SESSION, "agent"), session("s2", title)];
    let both = [wire::hold(SESSION), wire::hold("s2")];
    assert_eq!(held([list("one"), list("two")], cx), both);
    assert_eq!(held([list("three"), list("four")], cx), both);
    let gone = |title: &str| vec![session("s2", title)];
    assert_eq!(held([gone("five"), gone("six")], cx), [wire::hold("s2")]);
}

/// An awake hidden tab's session is held on each connection, whether the tab
/// was already following when it connected or starts after the listing; a
/// later list neither holds nor attaches it again, sessions no tab follows
/// are not held, and closing the tab tells the server it went.
#[gpui_kit::test]
fn an_awake_hidden_tab_holds_its_session_once_per_connection(cx: &mut TestAppContext) {
    let scratch = Scratch::new("tabs-hold-awake");
    let (machine, _other, _server, cx) = paired(
        &scratch,
        vec![session(SESSION, "agent"), session("s2", "other")],
        cx,
    );
    let connect = |title: &str, cx: &mut VisualTestContext| {
        let (near, far) = super::agents::pair();
        let list = vec![session(SESSION, title), session("s2", "other")];
        let mut server = Server::serve_with_list(far, None);
        let hello = json!({"type": "hello", "version": 1, "holdsAsleep": true});
        cx.update(|_, cx| crate::features::remote::reconnect(&machine, Some(near), &hello, cx));
        until(cx, "the list request", |cx| {
            !server.seen("list", cx).is_empty()
        });
        server.send(wire::sessions(&list));
        until(cx, "the listing", |cx| listed(cx).len() == 2);
        server
    };
    let mut first = connect("first", cx);
    let tab = remote_tab(&scratch, &machine, cx);
    until(cx, "the hold and attach", |cx| {
        !first.seen("hold", cx).is_empty() && !first.seen("attach", cx).is_empty()
    });
    // Past the wait for a list that never comes; the late list neither holds
    // nor attaches the tab again.
    cx.executor().advance_clock(Duration::from_secs(5));
    first.send(wire::sessions(&[
        session(SESSION, "again"),
        session("s2", "other"),
    ]));
    until(cx, "the late list", |cx| {
        listed(cx)
            .first()
            .is_some_and(|(_, title)| title == "again")
    });
    drop(tab);
    cx.update(|_, _| ());
    until(cx, "the detach", |cx| !first.seen("detach", cx).is_empty());
    assert_eq!(first.seen("hold", cx), [wire::hold(SESSION)]);
    assert_eq!(first.seen("attach", cx), [wire::paged_attach(SESSION)]);
    assert_eq!(first.seen("detach", cx), [wire::detach(SESSION)]);

    // A new connection holds the new tab's session once as well.
    let mut second = connect("second", cx);
    let tab = remote_tab(&scratch, &machine, cx);
    until(cx, "the second hold", |cx| {
        !second.seen("hold", cx).is_empty()
    });
    assert_eq!(second.seen("hold", cx), [wire::hold(SESSION)]);
    assert_eq!(second.seen("attach", cx), [wire::paged_attach(SESSION)]);
    drop(tab);
    cx.update(|_, _| ());
    until(cx, "the second detach", |cx| {
        !second.seen("detach", cx).is_empty()
    });
    assert_eq!(second.seen("detach", cx), [wire::detach(SESSION)]);
}

/// An older server that does not take `hold` (`hello` without
/// `holdsAsleep`) is sent none: a tab following a sleeping session or an
/// awake one is told nothing about holding.
#[gpui_kit::test]
fn a_server_without_hold_is_not_told_one(cx: &mut TestAppContext) {
    let scratch = Scratch::new("tabs-no-hold");
    let (machine, _other, _server, cx) = paired(&scratch, vec![hibernated(SESSION, "agent")], cx);
    let tab = remote_tab(&scratch, &machine, cx);
    until(cx, "the snapshot", |cx| {
        named(&tab, cx).as_deref() == Some("hello")
    });
    let (near, far) = super::agents::pair();
    let mut server = Server::serve_with_list(far, None);
    let hello = json!({"type": "hello", "version": 1});
    cx.update(|_, cx| crate::features::remote::reconnect(&machine, Some(near), &hello, cx));
    until(cx, "the list request", |cx| {
        !server.seen("list", cx).is_empty()
    });
    server.send(wire::sessions(&[
        hibernated(SESSION, "agent"),
        session("s2", "other"),
    ]));
    until(cx, "the listing", |cx| listed(cx).len() == 2);
    // Past the wait for a list that never comes.
    cx.executor().advance_clock(Duration::from_secs(5));
    let at = SessionRef {
        machine: machine.clone(),
        machine_name: "studio".into(),
        session: "s2".into(),
        title: "fresh".into(),
    };
    let _follower = cx.update(|_, cx| crate::features::remote::follow(&at, cx).unwrap());
    until(cx, "the barrier", |cx| {
        !server.seen("attach", cx).is_empty()
    });
    assert_eq!(server.seen("attach", cx), [wire::paged_attach("s2")]);
    assert!(
        server.seen("hold", cx).is_empty(),
        "a server that takes no hold was told one"
    );
}

/// A list that comes after the wait for it doesn't hold the session again.
#[gpui_kit::test]
fn a_late_list_does_not_hold_a_session_twice(cx: &mut TestAppContext) {
    let scratch = Scratch::new("tabs-hold-late");
    let (machine, _other, _server, cx) = paired(&scratch, vec![hibernated(SESSION, "agent")], cx);
    let tab = remote_tab(&scratch, &machine, cx);
    until(cx, "the snapshot", |cx| {
        named(&tab, cx).as_deref() == Some("hello")
    });
    let (near, far) = super::agents::pair();
    let mut server = Server::serve_with_list(far, None);
    let hello = json!({"type": "hello", "version": 1, "holdsAsleep": true});
    cx.update(|_, cx| crate::features::remote::reconnect(&machine, Some(near), &hello, cx));
    cx.executor().advance_clock(Duration::from_secs(5));
    until(cx, "the hold", |cx| !server.seen("hold", cx).is_empty());
    server.send(wire::sessions(&[hibernated(SESSION, "late")]));
    until(cx, "the late list", |cx| {
        listed(cx) == [(SESSION.into(), "late".into())]
    });
    drop(tab);
    cx.update(|_, _| ());
    until(cx, "the detach", |cx| !server.seen("detach", cx).is_empty());
    assert_eq!(server.seen("hold", cx), [wire::hold(SESSION)]);
}

/// Drop the connection and wait for the tab to show it is reconnecting.
fn away(tab: &Entity<SessionView>, other: &mut Other, server: &Server, cx: &mut VisualTestContext) {
    other.stop();
    server.connection.finish();
    until(cx, "reconnecting", |cx| {
        tab.read_with(cx, |tab, _| tab.reconnecting())
    });
}

fn assert_reattached(tab: &Entity<SessionView>, server: &mut Server, cx: &mut VisualTestContext) {
    until(cx, "an attach and its snapshot", |cx| {
        tab.update(cx, |tab, cx| tab.sync_sleep(true, cx));
        !server.seen("attach", cx).is_empty() && !tab.read_with(cx, |tab, _| tab.reconnecting())
    });
    assert_eq!(
        server.seen("attach", cx),
        vec![json!({"type": "attach", "session": SESSION, "historyPaging": true})]
    );
}

#[gpui_kit::test]
fn a_tab_shown_while_its_machine_is_away_attaches_when_it_comes_back(cx: &mut TestAppContext) {
    let scratch = Scratch::new("tabs-sleep-away");
    let (machine, mut other, server, cx) = paired(&scratch, vec![hibernated(SESSION, "agent")], cx);
    let tab = remote_tab(&scratch, &machine, cx);
    until(cx, "the snapshot", |cx| {
        named(&tab, cx).as_deref() == Some("hello")
    });
    away(&tab, &mut other, &server, cx);
    tab.update(cx, |tab, cx| tab.sync_sleep(true, cx));
    cx.run_until_parked();

    other.listen();
    let mut server = Server::serve(other.admitted(cx), vec![hibernated(SESSION, "back")]);
    assert_reattached(&tab, &mut server, cx);
}

#[gpui_kit::test]
fn a_tab_left_out_of_a_reconnection_attaches_once_its_session_is_awake(cx: &mut TestAppContext) {
    let scratch = Scratch::new("tabs-sleep-awake");
    // It slept while the tab was disconnected: the new list, not the
    // remembered awake state, decides whether the hidden tab can attach.
    let (machine, mut other, server, cx) = paired(&scratch, vec![session(SESSION, "agent")], cx);
    let tab = remote_tab(&scratch, &machine, cx);
    until(cx, "the snapshot", |cx| {
        named(&tab, cx).as_deref() == Some("hello")
    });
    away(&tab, &mut other, &server, cx);

    other.listen();
    let mut server = Server::serve(other.admitted(cx), vec![hibernated(SESSION, "back")]);
    until(cx, "the new asleep listing", |cx| {
        listed(cx) == [(SESSION.into(), "back".into())]
    });
    assert!(
        server.seen("attach", cx).is_empty(),
        "the hidden tab attached"
    );

    server.send(wire::sessions(&[session(SESSION, "awake elsewhere")]));
    until(cx, "the new awake listing", |cx| {
        listed(cx) == [(SESSION.into(), "awake elsewhere".into())]
    });
    tab.update(cx, |tab, cx| tab.sync_sleep(false, cx));
    assert!(
        server.seen("attach", cx).is_empty(),
        "the hidden tab attached"
    );
    assert_reattached(&tab, &mut server, cx);
}

/// The `s2` attach is a wire barrier: it is sent after the client reads the
/// new listing and would have sent any automatic attach for the closed row.
fn reconnect_with_closed(cx: &mut TestAppContext, closed: SessionInfo, expected: &[Value]) {
    let scratch = Scratch::new("tabs-closed-undo");
    let mut before_close = closed.clone();
    before_close.closed = false;
    let (machine, mut other, server, cx) = paired(&scratch, vec![before_close], cx);
    let tab = remote_tab(&scratch, &machine, cx);
    until(cx, "the first snapshot", |cx| {
        named(&tab, cx).as_deref() == Some("hello")
    });
    away(&tab, &mut other, &server, cx);
    tab.update(cx, |tab, cx| tab.sync_sleep(false, cx));

    other.listen();
    let mut server = Server::serve(other.admitted(cx), vec![closed, session("s2", "fresh")]);
    until(cx, "the fresh list", |cx| {
        listed(cx) == [("s2".into(), "fresh".into())]
    });
    let at = SessionRef {
        machine,
        machine_name: "studio".into(),
        session: "s2".into(),
        title: "fresh".into(),
    };
    let (_control, _incoming) =
        cx.update(|_, cx| crate::features::remote::follow(&at, cx).unwrap());
    until(cx, "the explicit control attach", |cx| {
        server
            .seen("attach", cx)
            .iter()
            .any(|m| m["session"] == "s2")
    });
    assert_eq!(server.seen("attach", cx), expected);
}

#[gpui_kit::test]
fn a_hidden_reconnect_does_not_wake_a_sleeping_session_closed_with_undo(cx: &mut TestAppContext) {
    let mut closed = hibernated(SESSION, "agent");
    closed.closed = true;
    reconnect_with_closed(cx, closed, &[wire::paged_attach("s2")]);
}

#[gpui_kit::test]
fn a_hidden_reconnect_still_attaches_an_awake_session_closed_with_undo(cx: &mut TestAppContext) {
    let mut closed = session(SESSION, "agent");
    closed.closed = true;
    reconnect_with_closed(
        cx,
        closed,
        &[wire::paged_attach(SESSION), wire::paged_attach("s2")],
    );
}

#[gpui_kit::test]
fn a_reconnect_still_attaches_when_the_peer_never_answers_list(cx: &mut TestAppContext) {
    let scratch = Scratch::new("tabs-no-list");
    let (machine, mut other, server, cx) = paired(&scratch, vec![session(SESSION, "agent")], cx);
    let tab = remote_tab(&scratch, &machine, cx);
    until(cx, "the first snapshot", |cx| {
        named(&tab, cx).as_deref() == Some("hello")
    });
    away(&tab, &mut other, &server, cx);

    other.listen();
    let mut server = Server::serve_with_list(other.admitted(cx), None);
    until(cx, "the list request", |cx| {
        !server.seen("list", cx).is_empty()
    });
    assert!(server.seen("attach", cx).is_empty());
    cx.executor().advance_clock(Duration::from_secs(5));
    until(cx, "the fallback attach and snapshot", |cx| {
        !server.seen("attach", cx).is_empty() && !tab.read_with(cx, |tab, _| tab.reconnecting())
    });
    assert_eq!(server.seen("attach", cx), vec![wire::paged_attach(SESSION)]);
}
