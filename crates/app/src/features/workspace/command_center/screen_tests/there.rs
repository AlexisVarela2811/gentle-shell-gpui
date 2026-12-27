//! S44: a new session on another machine, from the menu of who gets what is
//! written. The first message starts it there, in the folder the user chooses.

use gentle_core::remote_machines::THIS_MACHINE;
use pi_rpc::remote::Connection;
use pi_rpc::remote::relay::{self, Activity, SessionInfo};

use super::super::super::all_sessions::tests::{Served, listed, serve};
use super::refused::{NO_KEY, TOLD};
use super::*;
use crate::features::explorer::ExplorerEvent;

pub(super) const ON_BOX: &str = "command-center-target-new-on-0";

fn other() -> SessionInfo {
    listed("other", Activity::Idle, Some("/srv/app"))
}

impl Home {
    /// Two sessions here and one on the machine `box`, with its end of the
    /// connection. Tabs follow their sessions for real.
    pub(super) fn with_box(cx: &mut TestAppContext) -> (Self, Served, Connection) {
        let mut home = Self::pair(cx);
        let served = serve(Vec::new(), vec![other()], &mut home.cx);
        let end = home.answers(&served.1.fingerprint, None, &[other()]);
        home.cx
            .update(|_, cx| cx.remove_global::<InertTestBackend>());
        (home, served, end)
    }

    /// Everything `end` was asked of `kind`, once there are `count` or after a
    /// while.
    pub(super) fn asked_all(&mut self, end: &Connection, kind: &str, count: usize) -> Vec<Value> {
        let incoming = end.incoming();
        let wait = if count > 0 { 10_000 } else { 200 };
        let deadline = Instant::now() + Duration::from_millis(wait);
        let mut asked = Vec::new();
        while Instant::now() < deadline && (count == 0 || asked.len() < count) {
            self.redraw();
            while let Ok(message) = incoming.try_recv() {
                if message["type"] == kind {
                    asked.push(message);
                }
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        asked
    }

    /// `text`, sent to a new session on the box, in /srv/app: the request.
    pub(super) fn sends_there(&mut self, end: &Connection, text: &str) -> Value {
        self.types(text);
        self.target(ON_BOX);
        self.redraw();
        self.keys("enter");
        self.picks(ExplorerEvent::OpenAgent("/srv/app".into()));
        let open = self.asked_all(end, "open", 1);
        assert_eq!(open.len(), 1, "{open:?}");
        open[0].clone()
    }

    /// Until a screen reader finds `text`.
    #[track_caller]
    pub(super) fn comes_to_say(&mut self, text: &str) {
        let deadline = Instant::now() + Duration::from_secs(10);
        while !self.heard().contains(text) {
            assert!(Instant::now() < deadline, "no {text:?} in {}", self.heard());
            std::thread::sleep(Duration::from_millis(5));
            self.redraw();
        }
    }
}

/// Choosing it starts nothing. Sent, the message waits in the field for the
/// folder and for the machine, and goes once, to the session that starts
/// there, in a tab behind the Command center.
#[gpui::test]
fn a_new_session_starts_on_the_machine_chosen(cx: &mut TestAppContext) {
    let (mut home, served, end) = Home::with_box(cx);
    let tabs = home.tabs();
    home.types("fix the build");
    home.target(ON_BOX);
    home.redraw();
    assert_eq!(
        home.talks_to(),
        "New session on box, in a folder you choose"
    );
    assert!(
        home.asked_all(&end, "open", 0).is_empty(),
        "nothing starts yet"
    );
    home.keys("enter");
    home.redraw();
    assert_eq!(home.message(), "fix the build");
    home.picks(ExplorerEvent::OpenAgent("/srv/app".into()));
    let open = home.asked_all(&end, "open", 1);
    assert_eq!(open.len(), 1, "{open:?}");
    let open = &open[0];
    assert_eq!(open["cwd"], "/srv/app");
    home.says("Starting a session on box for your message");
    assert_eq!(home.message(), "fix the build");
    // Sent again meanwhile, it is the same one.
    home.keys("enter");
    assert!(home.asked_all(&end, "open", 0).is_empty(), "twice");
    assert_eq!(home.tabs(), tabs);

    let new = listed("new", Activity::Idle, Some("/srv/app"));
    end.send(&relay::sessions(&[other(), new])).unwrap();
    let id = open["id"].as_str().unwrap();
    end.send(&relay::opened(id, "new")).unwrap();
    home.comes_to_say("Sent to a new session on box");
    assert!(at_home(&home.workspace, &mut home.cx));
    assert_eq!((home.tabs(), home.message()), (tabs + 1, String::new()));
    assert_eq!(home.asked_all(&end, "attach", 1)[0]["session"], "new");
    let snapshot = relay::snapshot("new", json!([]), json!({"sessionId": "s9"}), Vec::new());
    end.send(&snapshot).unwrap();
    let sent = home.asked_all(&end, "request", 1);
    let is_message = |sent: &Value| sent.to_string().contains("fix the build");
    let mut all = sent;
    let deadline = Instant::now() + Duration::from_secs(10);
    while !all.iter().any(is_message) {
        assert!(Instant::now() < deadline, "{all:?}");
        all.extend(home.asked_all(&end, "request", 1));
    }
    all.extend(home.asked_all(&end, "request", 0));
    assert_eq!(all.iter().filter(|sent| is_message(sent)).count(), 1);
    assert!(home.sent(ONE, 0).is_empty() && home.sent(TWO, 0).is_empty());
    let there = home.workspace.read_with(&home.cx, |ws, cx| {
        let mut panes = ws.panes.values().filter_map(|pane| pane.session.as_ref());
        panes.any(|agent| {
            let agent = agent.read(cx).remote_session();
            agent.is_some_and(|at| at.machine == served.1.fingerprint && at.session == "new")
        })
    });
    assert!(there);
}

impl Home {
    /// The message `text` that `end` is asked to give to the session `id`:
    /// its request.
    fn prompted(&mut self, end: &Connection, id: &str, text: &str) -> Value {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            let mut asked = self.asked_all(end, "request", 1).into_iter();
            let is_message = |asked: &Value| asked["command"]["message"] == text;
            if let Some(asked) = asked.find(is_message) {
                assert_eq!(asked["session"], id);
                return asked;
            }
            assert!(Instant::now() < deadline, "no {text:?} came");
        }
    }
}

fn refuses(asked: &Value) -> Value {
    let (session, id) = (&asked["session"], &asked["id"]);
    let no = json!({"type": "response", "command": "prompt", "success": false, "error": NO_KEY});
    relay::response(session.as_str().unwrap(), id.as_str().unwrap(), no)
}

/// Refused by the agent there, it is the user's again, for the session that
/// started: sent again, it starts no other. With the connection cut before it
/// answers nothing says that it didn't arrive.
#[gpui::test]
fn a_message_refused_there_comes_back(cx: &mut TestAppContext) {
    let (mut home, served, end) = Home::with_box(cx);
    let tabs = home.tabs();
    let open = home.sends_there(&end, "fix the build");
    let new = listed("new", Activity::Idle, Some("/srv/app"));
    end.send(&relay::sessions(&[other(), new])).unwrap();
    end.send(&relay::opened(open["id"].as_str().unwrap(), "new"))
        .unwrap();
    home.comes_to_say("Sent to a new session on box");
    let snapshot = relay::snapshot("new", json!([]), json!({"sessionId": "s9"}), Vec::new());
    end.send(&snapshot).unwrap();
    let asked = home.prompted(&end, "new", "fix the build");
    end.send(&refuses(&asked)).unwrap();
    home.comes_to_say(TOLD);
    assert_eq!(home.message(), "fix the build");
    assert!(!home.talks_to().contains("New session"));
    home.quiet_about("Sent to");
    assert!(!home.shows("command-center-latest"));
    // Its tab keeps saying why, also attached again to the empty session.
    // Its name tells when it is.
    let state = json!({"sessionId": "s9", "sessionName": "Again"});
    end.send(&relay::snapshot("new", json!([]), state, Vec::new()))
        .unwrap();
    home.until("it is attached again", |home| {
        home.workspace.read_with(&home.cx, |ws, cx| {
            let mut panes = ws.panes.values().filter_map(|pane| pane.session.as_ref());
            panes.any(|agent| agent.read(cx).named_title().as_deref() == Some("Again"))
        })
    });
    let why = home.workspace.read_with(&home.cx, |ws, cx| {
        let mut panes = ws.panes.values().filter_map(|pane| pane.session.as_ref());
        panes.any(|agent| agent.read(cx).notices().contains(&NO_KEY.to_string()))
    });
    assert!(why);

    home.keys("enter");
    let asked = home.prompted(&end, "new", "fix the build");
    assert_eq!(asked["command"]["type"], "prompt");
    assert!(home.asked_all(&end, "open", 0).is_empty(), "another one");
    assert_eq!((home.tabs(), home.message()), (tabs + 1, String::new()));
    home.loses(&served);
    home.asked_all(&end, "request", 0);
    assert_eq!(home.message(), "");
    home.quiet_about("still here");
}

/// A session that was there, with no tab open until the message.
#[gpui::test]
fn a_session_there_that_refuses_gives_the_message_back(cx: &mut TestAppContext) {
    let (mut home, _served, end) = Home::with_box(cx);
    home.target("command-center-target-3");
    home.types("go on");
    home.keys("enter");
    home.redraw();
    assert_eq!(home.asked_all(&end, "attach", 1)[0]["session"], "other");
    let snapshot = relay::snapshot("other", json!([]), json!({"sessionId": "s8"}), Vec::new());
    end.send(&snapshot).unwrap();
    let asked = home.prompted(&end, "other", "go on");
    home.comes_to_say("Sent to “other”");
    end.send(&refuses(&asked)).unwrap();
    home.comes_to_say(TOLD);
    assert_eq!(home.message(), "go on");
    assert!(home.talks_to().starts_with("other"), "{}", home.talks_to());
    home.quiet_about("Sent to");
}

/// Too large for the connection to that machine (#1730), it isn't sent: it is
/// in the field again, whole, and the screen says that it doesn't fit, in the
/// user's language. Its tab has none of it, and with one image less it goes.
#[gpui::test]
fn a_message_too_large_for_the_machine_comes_back(cx: &mut TestAppContext) {
    for (language, why, agent) in [
        (
            "en",
            "This message is too large and wasn't sent: with its attachments it goes over \
             32 MiB. It is still here: remove an attachment or shorten it.",
            "Its agent didn't take",
        ),
        (
            "es",
            "Este mensaje es demasiado grande y no se envió: con sus adjuntos supera los \
             32 MiB. Sigue aquí: quita un adjunto o acórtalo.",
            "Su agente no aceptó",
        ),
    ] {
        let (mut home, _served, end) = Home::with_box(cx);
        home.cx
            .update(|_, cx| crate::shared::language::use_for_test(language, cx));
        home.target("command-center-target-3");
        home.types("look at");
        home.pastes_large_image(1);
        home.pastes_large_image(2);
        home.keys("enter");
        home.redraw();
        assert_eq!(home.asked_all(&end, "attach", 1)[0]["session"], "other");
        let snapshot = relay::snapshot("other", json!([]), json!({"sessionId": "s8"}), Vec::new());
        end.send(&snapshot).unwrap();
        home.comes_to_say(why);
        home.quiet_about(agent);
        home.says("look at [Image #1] [Image #2]");
        assert!(home.shows("composer-image-0") && home.shows("composer-image-1"));
        let (written, notices) = home.workspace.read_with(&home.cx, |ws, cx| {
            let mut panes = ws.panes.values().filter_map(|pane| pane.session.as_ref());
            let agent = panes.find(|agent| agent.read(cx).remote_session().is_some());
            let agent = agent.unwrap().read(cx);
            (agent.written(cx), agent.notices())
        });
        assert_eq!((written, notices), (String::new(), Vec::new()));

        home.click("attachment-remove-0");
        home.redraw();
        home.keys("enter");
        let asked = home.prompted(&end, "other", "look at [Image #1]");
        assert_eq!(super::attaching::images(&asked["command"]), ["#2"]);
    }
}

/// With no folder chosen, refused by the machine, or with its connection cut
/// before it said, no tab opens, the message stays and the screen says why.
#[gpui::test]
fn a_session_that_does_not_start_there_leaves_the_message(cx: &mut TestAppContext) {
    let (mut home, served, end) = Home::with_box(cx);
    let tabs = home.tabs();
    home.types("fix the build");
    home.target(ON_BOX);
    home.keys("enter");
    home.picks(ExplorerEvent::Close);
    home.says("You didn't choose a folder. Your message is still here.");
    assert_eq!(home.message(), "fix the build");
    assert!(home.asked_all(&end, "open", 0).is_empty());

    home.keys(SELECT_ALL);
    let open = home.sends_there(&end, "fix the build");
    let why = "/srv/app is not a folder";
    let no = json!({"type": "error", "id": open["id"], "message": why});
    end.send(&no).unwrap();
    home.comes_to_say("couldn't start on box. Your message is still here. /srv/app is not");
    assert_eq!(home.message(), "fix the build");

    home.keys(SELECT_ALL);
    home.sends_there(&end, "fix the build");
    home.loses(&served);
    home.comes_to_say("The connection to box ended before it said whether the session started.");
    assert_eq!(
        (home.tabs(), home.message()),
        (tabs, "fix the build".into())
    );
}

/// What came of one start says nothing of another: the one that goes on isn't
/// asked for again, whatever else started meanwhile. Refused, it can be.
#[gpui::test]
fn two_starts_there_end_each_on_its_own(cx: &mut TestAppContext) {
    let (mut home, _served, end) = Home::with_box(cx);
    let first = home.sends_there(&end, "fix the build");
    home.keys(SELECT_ALL);
    let second = home.sends_there(&end, "write the docs");
    let asks_for_a_folder = |home: &mut Home| {
        home.redraw();
        home.keys("enter");
        home.redraw();
        home.workspace.read_with(&home.cx, |ws, _| {
            matches!(ws.overlay, Some((Overlay::Explorer(_), _)))
        })
    };

    let new = listed("new", Activity::Idle, Some("/srv/app"));
    end.send(&relay::sessions(&[other(), new])).unwrap();
    end.send(&relay::opened(first["id"].as_str().unwrap(), "new"))
        .unwrap();
    home.comes_to_say("Sent to a new session on box");
    assert_eq!(home.message(), "write the docs");
    assert!(!asks_for_a_folder(&mut home), "after the first one");
    home.says("Starting a session on box for your message");

    // A new session here is no news of it either.
    let started = home.started.clone();
    home.cx
        .update(|_, cx| cx.set_global(InertTestBackend(started)));
    home.keys(SELECT_ALL);
    home.types("something here");
    home.target("command-center-target-new");
    home.keys("enter");
    home.redraw();
    home.says("Sent to a new session in A");
    home.types("write the docs");
    home.target(ON_BOX);
    assert!(!asks_for_a_folder(&mut home), "after a local one");
    assert!(home.asked_all(&end, "open", 0).is_empty(), "twice");

    let no = json!({"type": "error", "id": second["id"], "message": "no room"});
    end.send(&no).unwrap();
    home.comes_to_say("couldn't start on box");
    assert!(asks_for_a_folder(&mut home), "it can be sent again");
}

/// What is written for another session while one starts there is that one's,
/// also with the same words. The text left from what was sent goes with it,
/// whoever is chosen meanwhile.
#[gpui::test]
fn a_start_there_takes_only_its_own_text(cx: &mut TestAppContext) {
    for again in [true, false] {
        let (mut home, _served, end) = Home::with_box(cx);
        let open = home.sends_there(&end, "deploy");
        home.target("command-center-target-0");
        if again {
            home.keys(SELECT_ALL);
            home.types("deploy");
        }
        let new = listed("new", Activity::Idle, Some("/srv/app"));
        end.send(&relay::sessions(&[other(), new])).unwrap();
        end.send(&relay::opened(open["id"].as_str().unwrap(), "new"))
            .unwrap();
        home.comes_to_say("Sent to a new session on box");
        let left = if again { "deploy" } else { "" };
        assert_eq!(home.message(), left);
        assert_eq!(home.talks_to(), "One");
        assert!(home.sent(ONE, 0).is_empty());

        // The same when it doesn't start.
        home.keys(SELECT_ALL);
        home.keys("backspace");
        let open = home.sends_there(&end, "again");
        home.target("command-center-target-0");
        if again {
            home.keys(SELECT_ALL);
            home.types("again");
        }
        let no = json!({"type": "error", "id": open["id"], "message": "no room"});
        end.send(&no).unwrap();
        home.comes_to_say("couldn't start on box");
        assert_eq!(home.message(), "again");
        let back = home.heard_of("command-center-put-back").len();
        assert_eq!(back, usize::from(again));
    }
}

/// A session that started there without getting the message isn't told as one
/// that didn't start: the message stays, and that session can be opened, when
/// it is there to open.
#[gpui::test]
fn a_session_that_started_without_the_message_is_told(cx: &mut TestAppContext) {
    let (mut home, _served, end) = Home::with_box(cx);
    let told = "The session started on box, but it didn't get your message.";
    let open = home.sends_there(&end, "!");
    end.send(&relay::opened(open["id"].as_str().unwrap(), "gone"))
        .unwrap();
    home.comes_to_say(told);
    home.quiet_about("couldn't start");
    assert_eq!(home.message(), "!");
    assert!(!home.shows("command-center-sent-open"), "nothing to open");

    // The user is on something else by then: it is told with the message.
    home.keys(SELECT_ALL);
    let open = home.sends_there(&end, "!");
    home.keys(SELECT_ALL);
    home.types("something else");
    let list = ["new", "newer"].map(|id| listed(id, Activity::Idle, Some("/srv/app")));
    end.send(&relay::sessions(&list)).unwrap();
    end.send(&relay::opened(open["id"].as_str().unwrap(), "new"))
        .unwrap();
    home.comes_to_say(told);
    assert_eq!(home.message(), "something else");
    assert!(home.shows("command-center-returned-open"));

    home.keys(SELECT_ALL);
    let open = home.sends_there(&end, "!");
    end.send(&relay::opened(open["id"].as_str().unwrap(), "newer"))
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    while !home.shows("command-center-sent-open") {
        assert!(Instant::now() < deadline, "{}", home.heard());
        std::thread::sleep(Duration::from_millis(5));
        home.redraw();
    }
    assert_eq!(home.message(), "!");
    let shown = |home: &mut Home| {
        home.redraw();
        assert!(!at_home(&home.workspace, &mut home.cx));
        home.workspace.read_with(&home.cx, |ws, cx| {
            let agent = ws.active_session().unwrap();
            agent.read(cx).remote_session().unwrap().session.clone()
        })
    };
    home.click("command-center-sent-open");
    assert_eq!(shown(&mut home), "newer");
    home.back_home();
    home.click("command-center-returned-open");
    assert_eq!(shown(&mut home), "new");
}

/// It comes back apart when the user went on with something else, and put
/// back it is for that machine again.
#[gpui::test]
fn a_message_that_comes_back_is_for_its_machine(cx: &mut TestAppContext) {
    let (mut home, _served, end) = Home::with_box(cx);
    let open = home.sends_there(&end, "fix the build");
    home.keys("escape");
    home.keys(SELECT_ALL);
    home.types("something else");
    let no = json!({"type": "error", "id": open["id"], "message": "no room"});
    end.send(&no).unwrap();
    home.comes_to_say("couldn't start on box");
    assert_eq!(home.message(), "something else");
    assert_eq!(home.talks_to(), "New session in A");
    home.click("command-center-put-back");
    home.redraw();
    assert_eq!(home.message(), "something else\nfix the build");
    assert_eq!(
        home.talks_to(),
        "New session on box, in a folder you choose"
    );
}

/// A machine out of reach isn't offered. One that drops once chosen gets
/// nothing, and neither does this computer in its place. This computer, saved
/// as a machine too, isn't offered as another one (S41).
#[gpui::test]
fn only_other_machines_in_reach_are_offered(cx: &mut TestAppContext) {
    let (mut home, served, _end) = Home::with_box(cx);
    let tabs = home.tabs();
    let offered = |home: &mut Home| {
        home.click("command-center-target");
        home.redraw();
        let offered = home.shows(ON_BOX);
        home.keys("escape");
        home.redraw();
        offered
    };
    assert!(offered(&mut home));
    home.types("fix the build");
    home.target(ON_BOX);
    home.loses(&served);
    home.keys("enter");
    home.redraw();
    home.says("Its machine is out of reach. Your message is still here.");
    assert_eq!(
        (home.tabs(), home.message()),
        (tabs, "fix the build".into())
    );
    assert!(!offered(&mut home), "out of reach");

    let mac = served.1.fingerprint.as_str();
    let _ends = [THIS_MACHINE, mac].map(|machine| home.answers(machine, Some("run"), &[other()]));
    assert!(!offered(&mut home), "this computer");
}
