//! S46: the question of a session whose tab isn't built, as after the app
//! opens again: shown and answered from what its machine's server lists,
//! with no tab built and no agent started.

use gentle_core::remote_machines::THIS_MACHINE;
use pi_rpc::remote::Connection;
use pi_rpc::remote::relay::{self, Activity, Question, SessionInfo};

use super::super::super::all_sessions::tests::{Served, listed, serve};
use super::super::tests::change_saved;
use super::*;
use crate::features::remote::{self, MachineState};

fn asks(id: &str, question: Value) -> SessionInfo {
    SessionInfo {
        question: Some(Question::parse(&question).unwrap()),
        ..listed(id, Activity::Waiting, Some("/srv/app"))
    }
}

fn choice(id: &str) -> Value {
    json!({"id": id, "method": "select", "title": "Deploy: Where to?",
        "options": ["Here", "There", "Type something."], "asked": 7})
}

fn line(id: &str) -> Value {
    json!({"id": id, "method": "input", "title": "Deploy: Where to?", "asked": 8})
}

/// What the server tells of the question `q1`, asked by `details`.
fn details_of(details: &Value) -> Value {
    let told = json!({"type": "response", "command": "get_session_details", "success": true,
        "data": {"question": {"id": "q1", "number": 1, "of": 2,
            "descriptions": {"Here": "This Mac"}, "context": {"risk": "It restarts"}}}});
    relay::response("s", details["id"].as_str().unwrap(), told)
}

impl Home {
    /// The app opened again: tab 11 isn't built, and this computer's server
    /// still runs its session `s`. The machine `box` lists `far`.
    fn reopened(cx: &mut TestAppContext, far: Vec<SessionInfo>) -> (Self, Served) {
        let (workspace, mut cx, started) = launched(cx);
        cx.simulate_resize(size(px(1500.), px(1000.)));
        let served = serve(Vec::new(), far, &mut cx);
        act(&workspace, &mut cx, |ws, _, cx| {
            change_saved(ws, 11, |pane| pane.served = Some("s".into()));
            cx.notify();
        });
        let home = Self {
            workspace,
            cx,
            agents: Vec::new(),
            dir: crate::TestDir::new(),
            started,
            marks: 0,
        };
        (home, served)
    }

    /// The next message `server` was sent, of `kind`.
    #[track_caller]
    fn asked(&mut self, server: &Connection, kind: &str) -> Value {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            self.cx.run_until_parked();
            if let Ok(message) = server.incoming().try_recv() {
                if message["type"] == kind {
                    return message;
                }
                continue;
            }
            assert!(Instant::now() < deadline, "no {kind} came");
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    /// `server` says `message`, and the screen comes to say `text`.
    #[track_caller]
    fn told(&mut self, server: &Connection, message: &Value, text: &str) {
        server.send(message).unwrap();
        let deadline = Instant::now() + Duration::from_secs(10);
        while !self.heard().contains(text) {
            assert!(Instant::now() < deadline, "no {text:?} in {}", self.heard());
            std::thread::sleep(Duration::from_millis(2));
            self.redraw();
        }
    }

    #[track_caller]
    pub(super) fn nothing_opened(&mut self) {
        assert_eq!(self.started.get(), 0, "an agent started");
        let built = self.workspace.read_with(&self.cx, |ws, _| ws.panes.len());
        assert_eq!(built, 0, "a tab was built");
    }
}

/// Its list names the question, and choosing it shows its options with what
/// the agent said, asked once of the server. An option answers that question
/// by its id. The next one it asks takes its place.
#[gpui::test]
fn a_question_shows_and_is_answered_before_its_tab_is_built(cx: &mut TestAppContext) {
    let (mut home, _served) = Home::reopened(cx, Vec::new());
    let server = home.answers(THIS_MACHINE, None, &[asks("s", choice("q1"))]);
    home.says("1. Deploy: Where to?");
    home.click("command-center-row-1");
    home.redraw();
    home.quiet_about("Load it to read it here");
    assert!(home.shows("command-center-option-1"));
    assert!(
        home.shows("command-center-load"),
        "the rest of it loads too"
    );

    let details = home.asked(&server, "request");
    assert_eq!(details["command"]["type"], "get_session_details");
    home.told(&server, &details_of(&details), "It restarts");
    home.says("Here, This Mac");
    let again = home.asked_all(&server, "request", 0);
    assert!(again.is_empty(), "asked again");

    home.click("command-center-option-0");
    let answer = home.asked(&server, "answer");
    let here = UiAnswer::Value("Here".into());
    assert_eq!(answer, relay::answer_to("s", "q1", &here));
    // Still listed: it isn't asked twice.
    home.redraw();
    home.click("command-center-option-0");
    let again = home.asked_all(&server, "answer", 0);
    assert!(again.is_empty(), "answered twice");
    server.send(&relay::resolved("s", "q1")).unwrap();
    let next = asks(
        "s",
        json!({"id": "q2", "method": "confirm", "title": "Deploy: Sure?",
            "message": "It goes to main", "asked": 9}),
    );
    home.told(&server, &relay::sessions(&[next]), "It goes to main");
    home.click("command-center-no");
    let answer = home.asked(&server, "answer");
    let no = UiAnswer::Confirmed(false);
    assert_eq!(answer, relay::answer_to("s", "q2", &no));
    home.nothing_opened();
}

/// The user's own words for a list wait for the line it asks next, and what
/// is written for a line answers it, on any machine that is connected.
#[gpui::test]
fn own_words_reach_a_session_of_another_machine(cx: &mut TestAppContext) {
    let (mut home, served) = Home::reopened(cx, vec![asks("far", choice("q1"))]);
    let there = served.1.fingerprint.clone();
    // Its server doesn't say yet that it takes an answer from here: as before.
    home.click("command-center-row-1");
    home.redraw();
    home.says("Load it to read it here");
    home.click("command-center-see-all");
    let server = home.answers(&there, None, &[asks("far", choice("q1"))]);
    home.click("command-center-row-1");
    home.click("command-center-message");
    home.types("on the moon");
    home.keys("enter");
    let own = UiAnswer::Value("Type something.".into());
    let answer = home.asked(&server, "answer");
    assert_eq!(answer, relay::answer_to("far", "q1", &own));
    home.says("Passing on your words");
    server.send(&relay::resolved("far", "q1")).unwrap();
    let list = relay::sessions(&[asks("far", line("q2"))]);
    home.told(&server, &list, "Sent to “far”: on the moon");
    let words = UiAnswer::Value("on the moon".into());
    let answer = home.asked(&server, "answer");
    assert_eq!(answer, relay::answer_to("far", "q2", &words));
    let again = home.asked_all(&server, "answer", 0);
    assert!(again.is_empty(), "answered twice");
    home.nothing_opened();
}

/// They go on, once, with the Command center left for a tab.
#[gpui::test]
fn own_words_go_on_with_the_command_center_left(cx: &mut TestAppContext) {
    let (mut home, served) = Home::reopened(cx, vec![asks("far", choice("q1"))]);
    let there = served.1.fingerprint.clone();
    let server = home.answers(&there, None, &[asks("far", choice("q1"))]);
    home.click("command-center-row-1");
    home.click("command-center-message");
    home.types("on the moon");
    home.keys("enter");
    assert_eq!(home.asked(&server, "answer")["id"], "q1");
    home.at_tab(12);
    assert!(!at_home(&home.workspace, &mut home.cx));
    server.send(&relay::resolved("far", "q1")).unwrap();
    let list = relay::sessions(&[asks("far", line("q2"))]);
    server.send(&list).unwrap();
    let words = UiAnswer::Value("on the moon".into());
    let answer = home.asked(&server, "answer");
    assert_eq!(answer, relay::answer_to("far", "q2", &words));
    server.send(&list).unwrap();
    let again = home.asked_all(&server, "answer", 0);
    assert!(again.is_empty(), "answered twice");
    assert!(!at_home(&home.workspace, &mut home.cx));
    home.back_home();
    assert_eq!(home.message(), "");
    let again = home.asked_all(&server, "answer", 0);
    assert!(again.is_empty(), "answered twice");
}

impl Home {
    /// "on the moon" was written for the list of session `id` of `machine`.
    fn wrote_for(&mut self, server: &Connection, id: &str) {
        self.click("command-center-row-1");
        self.click("command-center-message");
        self.types("on the moon");
        self.keys("enter");
        assert_eq!(self.asked(server, "answer")["id"], "q1");
        server.send(&relay::resolved(id, "q1")).unwrap();
    }

    /// The machine lists `info`, read with nothing drawn.
    #[track_caller]
    fn lists(&mut self, server: &Connection, info: SessionInfo) {
        self.gets_list(server, &relay::sessions(&[info]));
    }

    /// The same, with the `list` as its server sends it.
    #[track_caller]
    pub(super) fn gets_list(&mut self, server: &Connection, list: &Value) {
        let read = |home: &mut Self| -> u64 {
            home.cx.run_until_parked();
            home.cx.update(|_, cx| {
                let machines = remote::get(cx).unwrap().machines().iter();
                machines.map(|machine| machine.sessions_listed()).sum()
            })
        };
        let before = read(self);
        server.send(list).unwrap();
        let deadline = Instant::now() + Duration::from_secs(10);
        while read(self) == before {
            assert!(Instant::now() < deadline, "the list was never read");
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    /// The agent of the tab shown, with a backend that writes what it reads.
    fn shown_agent(&mut self) -> usize {
        let agent = self
            .workspace
            .read_with(&self.cx, |ws, _| ws.active_session().unwrap());
        self.agents.push(agent);
        let n = self.agents.len() - 1;
        self.back(n);
        n
    }
}

/// The words for the list of a session whose tab is then opened go on from
/// its agent, once: while it starts, and while its feed still has that
/// question on record, they wait.
#[gpui::test]
fn own_words_follow_the_tab_that_is_built(cx: &mut TestAppContext) {
    let (mut home, _served) = Home::reopened(cx, Vec::new());
    let server = home.answers(THIS_MACHINE, None, &[asks("s", choice("q1"))]);
    home.wrote_for(&server, "s");
    home.at_tab(11);
    home.lists(&server, listed("s", Activity::Working, Some("/srv/app")));
    let n = home.shown_agent();
    home.lists(&server, listed("s", Activity::Working, Some("/srv/app")));
    home.attached(n, "s1", "Eleven", true);
    let agent = home.agents[n].clone();
    home.cx
        .update(|_, cx| agent.update(cx, |agent, _| agent.open_feed()));
    home.feed(n, [Incoming::Ui(feed_asks(2, "Where to?", "t1", false))]);
    past_the_grace(&mut home.cx);
    home.feed(n, [event(json!({"type": "tick"}))]);
    home.back_home();
    home.says("Passing on your words");
    home.at_tab(11);

    home.ask(n, "q2", write("Deploy: Where to?"));
    assert_eq!(home.sent(n, 1), [json!(["q2", "on the moon"])]);
    home.lists(&server, listed("s", Activity::Working, Some("/srv/app")));
    home.back_home();
    assert_eq!(home.sent(n, 1).len(), 1);
    assert_eq!(home.message(), "");
    home.quiet_about("didn't ask for your words");
    home.quiet_about("command-center-returned");
}

/// The same for a session that no tab had, on another machine.
#[gpui::test]
fn own_words_follow_a_session_to_its_new_tab(cx: &mut TestAppContext) {
    let (mut home, served) = Home::reopened(cx, vec![asks("far", choice("q1"))]);
    // Tabs follow their sessions for real.
    home.cx
        .update(|_, cx| cx.remove_global::<InertTestBackend>());
    let machine = served.1.fingerprint.clone();
    let server = home.answers(&machine, None, &[asks("far", choice("q1"))]);
    home.wrote_for(&server, "far");
    let key = super::super::super::SessionKey::Detached {
        machine,
        session: "far".into(),
    };
    act(&home.workspace, &mut home.cx, |ws, window, cx| {
        ws.open_by_key(&key, window, cx)
    });
    assert_eq!(home.asked(&server, "attach")["session"], "far");
    home.lists(&server, listed("far", Activity::Working, Some("/srv/app")));
    let state = json!({"sessionId": "s9", "isStreaming": true});
    server
        .send(&relay::snapshot("far", json!([]), state, Vec::new()))
        .unwrap();
    home.lists(&server, listed("far", Activity::Working, Some("/srv/app")));
    let asks = json!({"type": "extension_ui_request", "id": "q2", "method": "input",
        "title": "Deploy: Where to?"});
    server.send(&relay::event("far", asks)).unwrap();
    let answer = home.asked(&server, "answer");
    let words = UiAnswer::Value("on the moon".into());
    assert_eq!(answer, relay::answer_to("far", "q2", &words));
    home.back_home();
    let again = home.asked_all(&server, "answer", 0);
    assert!(again.is_empty(), "answered twice");
    assert_eq!(home.message(), "");
    home.quiet_about("didn't ask for your words");
}

/// Two sessions may ask with the same id: what is told of one's question is
/// never shown for the other's, known already or still on its way.
#[gpui::test]
fn what_is_told_of_a_question_is_of_its_session_alone(cx: &mut TestAppContext) {
    let two = || ["far", "farther"].map(|id| asks(id, choice("q1")));
    let (mut home, served) = Home::reopened(cx, two().into());
    let server = home.answers(&served.1.fingerprint, None, &two());
    let tells = |details: &Value, risk: &str| {
        let told = json!({"type": "response", "command": "get_session_details", "success": true,
            "data": {"question": {"id": "q1", "number": 1, "of": 1, "context": {"risk": risk}}}});
        let (session, id) = (&details["session"], &details["id"]);
        relay::response(session.as_str().unwrap(), id.as_str().unwrap(), told)
    };
    home.click("command-center-row-1");
    home.redraw();
    let first = home.asked(&server, "request");
    home.told(&server, &tells(&first, "It restarts"), "It restarts");

    home.click("command-center-see-all");
    home.redraw();
    home.click("command-center-row-2");
    home.redraw();
    home.quiet_about("It restarts");
    let second = home.asked(&server, "request");
    assert_ne!(first["session"], second["session"]);

    // The answer about this one comes with the other on screen again.
    home.click("command-center-see-all");
    home.redraw();
    home.click("command-center-row-1");
    home.redraw();
    let again = home.asked(&server, "request");
    assert_eq!(again["session"], first["session"]);
    server.send(&tells(&second, "It costs money")).unwrap();
    home.told(&server, &tells(&again, "It restarts"), "It restarts");
    home.quiet_about("It costs money");
    home.nothing_opened();
}

/// When they can't go on in that tab, for its run ended, they come back with
/// the name of their session, and put back they are for it.
#[gpui::test]
fn own_words_that_come_back_from_a_new_tab_say_whose(cx: &mut TestAppContext) {
    let (mut home, _served) = Home::reopened(cx, Vec::new());
    let server = home.answers(THIS_MACHINE, None, &[asks("s", choice("q1"))]);
    home.wrote_for(&server, "s");
    home.click("command-center-see-all");
    home.at_tab(11);
    let n = home.shown_agent();
    home.attached(n, "s1", "Eleven", true);
    home.lists(&server, listed("s", Activity::Working, Some("/srv/app")));
    let settled = json!({"type": "agent_settled", "aborted": false});
    home.feed(n, [event(settled)]);
    home.back_home();
    home.says(": It didn't ask for your words");
    home.quiet_about("\": It didn't ask");
    home.click("command-center-put-back");
    home.redraw();
    assert_eq!(home.message(), "on the moon");
    assert!(!home.talks_to().contains("New session"));
    assert!(home.sent(n, 0).is_empty());
}

/// What is known of a question that didn't come, refused or not told as it
/// should, is asked again once, when the question is listed again.
#[gpui::test]
fn refused_details_are_asked_again_once(cx: &mut TestAppContext) {
    for malformed in [true, false] {
        let (mut home, _served) = Home::reopened(cx, Vec::new());
        let list = [asks("s", choice("q1"))];
        let server = home.answers(THIS_MACHINE, None, &list);
        let fails = |details: &Value| match malformed {
            true => json!({"type": "response", "session": "s", "id": details["id"],
                "record": "nonsense"}),
            false => relay::error(details, "not now"),
        };
        home.click("command-center-row-1");
        home.redraw();
        let details = home.asked(&server, "request");
        server.send(&fails(&details)).unwrap();
        let again = home.asked_all(&server, "request", 0);
        assert!(again.is_empty(), "before it is listed again");

        server.send(&relay::sessions(&list)).unwrap();
        let details = home.asked_all(&server, "request", 1);
        assert_eq!(details.len(), 1, "{details:?}");
        server.send(&fails(&details[0])).unwrap();
        let again = home.asked_all(&server, "request", 0);
        assert!(again.is_empty(), "again and again");
        server.send(&relay::sessions(&list)).unwrap();
        let again = home.asked_all(&server, "request", 0);
        assert!(again.is_empty(), "a third time");
        assert!(home.shows("command-center-option-1"));
        home.nothing_opened();
    }
}

/// The same when it couldn't be sent, or its connection dropped before the
/// answer: once it is back.
#[gpui::test]
fn lost_details_are_asked_again_once_connected(cx: &mut TestAppContext) {
    for sent in [true, false] {
        let (mut home, _served) = Home::reopened(cx, Vec::new());
        let list = [asks("s", choice("q1"))];
        let server = home.answers(THIS_MACHINE, None, &list);
        if !sent {
            // Nothing reaches it, and it still counts as connected.
            home.drops(THIS_MACHINE);
            home.cx.update(|_, cx| {
                remote::set_machine_state(THIS_MACHINE, MachineState::Connected, cx)
            });
            home.redraw();
        }
        home.target("command-center-target-0");
        assert!(home.shows("command-center-option-1"), "{sent}");
        if sent {
            home.asked(&server, "request");
            home.drops(THIS_MACHINE);
            home.redraw();
        }
        let server = home.answers(THIS_MACHINE, None, &list);
        let details = home.asked_all(&server, "request", 1);
        assert_eq!(details.len(), 1, "{sent}: {details:?}");
        home.told(&server, &details_of(&details[0]), "It restarts");
        server.send(&relay::sessions(&list)).unwrap();
        let again = home.asked_all(&server, "request", 0);
        assert!(again.is_empty(), "{sent}: it is known");
        home.nothing_opened();
    }
}

/// L24: an answer goes to the question that was read, never to the one that
/// took its place; one its server couldn't give, or lost before it said so,
/// is told, and what was written comes back.
#[gpui::test]
fn an_answer_that_cannot_be_given_is_told_and_kept(cx: &mut TestAppContext) {
    let (mut home, _served) = Home::reopened(cx, Vec::new());
    let server = home.answers(THIS_MACHINE, None, &[asks("s", line("q1"))]);
    home.click("command-center-row-1");
    home.click("command-center-message");
    home.types("on the moon");
    let list = relay::sessions(&[asks("s", line("q2"))]);
    home.told(&server, &list, "it asks something else now");
    home.keys("enter");
    home.redraw();
    home.says("Nothing was sent");
    assert_eq!(home.message(), "on the moon");
    while let Ok(message) = server.incoming().try_recv() {
        assert_ne!(message["type"], "answer", "{message}");
    }

    home.click("command-center-see-question");
    home.keys("enter");
    let answer = home.asked(&server, "answer");
    assert_eq!(answer["id"], "q2");
    let no = relay::error(&answer, "its agent's input is closed");
    home.told(&server, &no, "couldn't take the answer");
    home.quiet_about("Sent to");
    assert!(home.heard().contains("on the moon"));

    // An option, and the connection goes before the server says anything.
    // Its title is its own, to tell when it has taken the place of `q2`.
    let mut next = choice("q3");
    next["title"] = json!("Deploy: Which one?");
    let list = relay::sessions(&[asks("s", next)]);
    home.told(&server, &list, "Deploy: Which one?");
    home.click("command-center-row-1");
    home.redraw();
    home.click("command-center-option-1");
    assert_eq!(home.asked(&server, "answer")["id"], "q3");
    home.drops(THIS_MACHINE);
    home.redraw();
    home.says("lost before it said whether the answer arrived");
    home.nothing_opened();
}
