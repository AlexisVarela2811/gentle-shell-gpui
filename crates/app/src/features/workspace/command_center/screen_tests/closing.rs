//! Session actions, S1: a session is closed from its panel, that one alone,
//! and the user stays in the Command center with what was written.

use gentle_core::remote_machines::THIS_MACHINE;
use gentle_core::remote_tab_close::RemoteTabClose;
use gentle_core::workspaces::LastTabClose;
use gpui_kit::component::WindowExt as _;
use pi_rpc::remote::relay::{self, Activity, SessionInfo};
use pi_rpc::remote::{Connection, plain};

use super::super::super::all_sessions::tests::{Served, listed, serve};
use super::super::super::last_tab::Choice;
use super::super::super::{SplitAxis, TabState, remote_close};
use super::super::tests::change_saved;
use super::*;
use crate::features::remote;
use crate::features::workspaces::{SavedPane, SavedTab};
use crate::shared::pane::{PaneKind, PaneTree};

const CLOSE: &str = "command-center-close-session";

fn there(id: &str, doing: Activity) -> SessionInfo {
    listed(id, doing, Some("/srv/app"))
}

impl Home {
    /// [`Self::pair`] and the machine `box`, which lists `sessions` and, with
    /// `undo`, can bring back one it closed: with its end of the connection.
    /// Tabs follow their sessions for real.
    fn with_closing_box(
        cx: &mut TestAppContext,
        undo: bool,
        sessions: &[SessionInfo],
    ) -> (Self, Served, Connection) {
        let mut home = Self::pair(cx);
        let served = serve(Vec::new(), sessions.to_vec(), &mut home.cx);
        let mut hello = plain::hello();
        hello["closeUndo"] = json!(undo);
        let end = home.answers_as(&served.1.fingerprint, hello, sessions);
        home.cx
            .update(|_, cx| cx.remove_global::<InertTestBackend>());
        (home, served, end)
    }

    fn closes(&mut self) {
        self.redraw();
        self.click(CLOSE);
        self.redraw();
    }

    fn asking(&mut self) -> bool {
        self.cx.update(|window, cx| window.has_active_dialog(cx))
    }

    /// The question is answered by `answer`, and gone.
    #[track_caller]
    pub(super) fn answered(&mut self, answer: impl FnOnce(&mut Self)) {
        assert!(self.asking());
        answer(self);
        let executor = self.cx.executor();
        executor.advance_clock(Duration::from_millis(500));
        self.redraw();
        assert!(!self.asking());
    }

    /// What was closed last comes back.
    fn undoes(&mut self) {
        act(&self.workspace, &mut self.cx, |ws, window, cx| {
            ws.reopen_closed(window, cx)
        });
    }
}

/// S1c, S1e: a quiet one closes at once, with the notice that brings it back.
/// The Command center stays, and what was written goes to nobody.
#[gpui::test]
fn a_quiet_session_closes_at_once(cx: &mut TestAppContext) {
    let mut home = Home::pair(cx);
    home.chooses("One");
    home.types("half a thought");
    home.closes();
    assert!(!home.asking());
    assert!(at_home(&home.workspace, &mut home.cx));
    assert_eq!((home.tabs(), home.toasts()), (2, 1));
    home.says("This session closed");
    assert!(!home.shows(CLOSE), "it is closed already");
    home.types("!");
    home.keys("enter");
    home.redraw();
    assert_eq!(home.message(), "half a thought!");
    assert!(home.sent(TWO, 0).is_empty() && home.sent(THREE, 0).is_empty());

    home.undoes();
    assert_eq!(home.tabs(), 3);
}

/// S1a: it is the last action, loaded or not, and fits with the others at any
/// width and interface size.
#[gpui::test]
fn it_is_the_last_action(cx: &mut TestAppContext) {
    let mut home = Home::pair(cx);
    home.quiet(1);
    for (name, others) in [
        ("One", &["command-center-open"][..]),
        ("Quiet 0", &["command-center-load", "command-center-open"]),
    ] {
        home.resized(1500., 1000., 1.);
        home.chooses(name);
        home.says("\"Close session\"");
        for (width, scale) in [(1500., 0.8), (1500., 1.5), (500., 1.), (500., 1.5)] {
            home.resized(width, 1000., scale);
            let panel = home.bounds("command-center-panel");
            let close = home.bounds(CLOSE);
            assert!(close.left() >= panel.left() && close.right() <= panel.right());
            for other in others {
                let other = home.bounds(other);
                let after = close.top() > other.top()
                    || (close.top() == other.top() && close.left() >= other.right());
                assert!(after, "{name}, {width} at {scale}: {close:?}, {other:?}");
            }
        }
    }
}

/// S1a: neither a subagent nor one out of reach has it.
#[gpui::test]
fn what_cannot_be_closed_does_not_offer_it(cx: &mut TestAppContext) {
    let far = [there("far", Activity::Idle)];
    let (mut home, served, _end) = Home::with_closing_box(cx, true, &far);
    home.chooses("far");
    home.redraw();
    assert!(home.shows(CLOSE));
    home.loses(&served);
    assert!(!home.shows(CLOSE), "out of reach");

    let activity = json!({"schema": "gentle-agents.activity/v1", "summary": {}, "tasks": [
        {"summary": {"id": "a", "agent": "explore", "label": "Map", "status": "completed"}}]});
    let widget = UiMethod::SetWidget {
        key: "gentle-agents".into(),
        lines: Some(vec![activity.to_string()]),
        placement: None,
    };
    home.ask(ONE, "a", widget);
    home.chooses("One");
    home.redraw();
    assert!(home.shows(CLOSE));
    let agents = [
        "command-center-agent-0-0",
        "command-center-agent-1-0",
        "command-center-agent-2-0",
    ];
    let agent = agents.into_iter().find(|agent| home.shows(agent));
    home.click(agent.expect("its card shows it"));
    home.redraw();
    home.says("Subagent of “One”");
    assert!(!home.shows(CLOSE), "a subagent");
}

/// S1b: of a split tab, only its pane goes.
#[gpui::test]
fn the_other_panes_of_a_split_stay(cx: &mut TestAppContext) {
    for shown in [0, 1] {
        let mut home = Home::pair(cx);
        let two = act(&home.workspace, &mut home.cx, |ws, window, cx| {
            let second = ws.spaces[0].tabs.remove(1);
            let (one, two) = (ws.spaces[0].tabs[0].leaves()[0], second.leaves()[0]);
            ws.spaces[0].tabs[0].state.set_built(
                PaneTree::Split {
                    axis: SplitAxis::Horizontal,
                    ratio: 0.5,
                    first: Box::new(PaneTree::Leaf(one)),
                    second: Box::new(PaneTree::Leaf(two)),
                },
                one,
            );
            ws.spaces[0].active = 0;
            // Also from another workspace.
            ws.go_to_workspace(shown + 1, window, cx);
            ws.show_command_center(window, cx);
            two
        });
        home.chooses("One");
        home.closes();
        assert!(!home.asking());
        assert_eq!(home.tabs(), 2);
        let left = home
            .workspace
            .read_with(&home.cx, |ws, _| ws.spaces[0].tabs[0].leaves());
        assert_eq!(left, [two]);
        home.says("This session closed");
        assert!(home.sent(TWO, 0).is_empty(), "it still runs");
    }
}

/// S1b: a tab of two sessions, not built yet, closes none of them: closing it
/// would take both.
#[gpui::test]
fn one_of_an_unbuilt_split_waits_until_it_is_loaded(cx: &mut TestAppContext) {
    let mut home = Home::with_quiet(cx, 1);
    act(&home.workspace, &mut home.cx, |ws, _, cx| {
        let pane = |title: &str| {
            Box::new(PaneTree::Leaf(SavedPane {
                kind: PaneKind::Agent,
                cwd: std::env::temp_dir(),
                path: None,
                session: None,
                title: Some(title.into()),
                served: None,
                agent: None,
            }))
        };
        let layout = PaneTree::Split {
            axis: SplitAxis::Horizontal,
            ratio: 0.5,
            first: pane("Left"),
            second: pane("Right"),
        };
        ws.spaces[0].tabs.last_mut().unwrap().state = TabState::Unbuilt(SavedTab {
            stamps: Default::default(),
            layout,
            pinned: false,
            focused: 0,
        });
        cx.notify();
    });
    home.chooses("Left");
    home.redraw();
    assert!(!home.shows(CLOSE));
    home.click("command-center-load");
    home.redraw();
    assert!(home.shows(CLOSE));
}

/// S1b, S1c: one not loaded, alone in its tab, closes with its tab, and its
/// server is told once. It starts nothing.
#[gpui::test]
fn one_not_loaded_closes_with_its_tab(cx: &mut TestAppContext) {
    let mut home = Home::with_quiet(cx, 2);
    let here = [listed("q", Activity::Idle, None)];
    let _served = serve(here.to_vec(), Vec::new(), &mut home.cx);
    let mut hello = plain::hello();
    hello["closeUndo"] = json!(true);
    let end = home.answers_as(THIS_MACHINE, hello, &here);
    act(&home.workspace, &mut home.cx, |ws, _, cx| {
        change_saved(ws, 100, |pane| pane.served = Some("q".into()));
        cx.notify();
    });
    home.chooses("Quiet 0");
    home.closes();
    assert!(!home.asking());
    assert_eq!((home.tabs(), home.started.get()), (4, 0));
    let mut closed = home.asked_all(&end, "close", 1);
    closed.extend(home.asked_all(&end, "close", 0));
    let close = json!({"type": "close", "session": "q", "undo": 300});
    assert_eq!(closed, [close]);
    home.says("This session closed");
    home.undoes();
    assert_eq!(home.tabs(), 5);
}

/// S1b, S1e: the last tab of a workspace that isn't shown, whatever the user
/// chose for one closed from its tab: the workspace stays, nothing asks about
/// it, and the notice still brings the session back.
#[gpui::test]
fn the_last_tab_of_another_workspace_asks_nothing(cx: &mut TestAppContext) {
    for choice in [LastTabClose::Ask, LastTabClose::CloseWorkspace] {
        let mut home = Home::pair(cx);
        home.attached_to(THREE, "s3", json!([]));
        home.titled(THREE, "Three");
        home.cx.update(|_, cx| cx.set_global(Choice(choice)));
        home.chooses("Three");
        home.types("kept");
        home.closes();
        assert!(!home.asking());
        assert!(at_home(&home.workspace, &mut home.cx));
        assert_eq!(home.message(), "kept");
        home.workspace.read_with(&home.cx, |ws, _| {
            let tabs: Vec<_> = ws.spaces.iter().map(|space| space.tabs.len()).collect();
            assert_eq!((tabs, ws.current), (vec![2, 0], 0));
        });
        home.undoes();
        assert_eq!(home.tabs(), 3);
    }
}

/// S1d: what would be cut short asks first, and says it. Esc changes nothing.
#[gpui::test]
fn what_is_cut_short_asks_first(cx: &mut TestAppContext) {
    let subagent = json!({"schema": "gentle-agents.activity/v1", "summary": {}, "tasks": [
        {"summary": {"id": "a", "agent": "explore", "label": "Map", "status": "running"}}]});
    let working = Incoming::Event(json!({"type": "agent_start"}));
    let asks = |method| {
        Incoming::Ui(UiRequest {
            id: "q".into(),
            timeout: None,
            method,
        })
    };
    let subagents = asks(UiMethod::SetWidget {
        key: "gentle-agents".into(),
        lines: Some(vec![subagent.to_string()]),
        placement: None,
    });
    for (doing, says) in [
        (working, "It is working"),
        (subagents, "Its subagents are working"),
        (asks(confirm()), "It waits for your answer"),
    ] {
        let mut home = Home::pair(cx);
        home.feed(ONE, [doing]);
        home.chooses("One");
        home.types("half a thought");
        home.closes();
        home.says("Close “One”?");
        home.says(says);
        home.says("The conversation is kept");
        home.says("\"Cancel\"");
        home.answered(|home| home.keys("escape"));
        assert_eq!((home.tabs(), home.toasts()), (3, 0));
        assert_eq!(home.talks_to(), "One");
        assert_eq!(home.message(), "half a thought");
        assert!(home.sent(ONE, 0).is_empty());

        home.closes();
        home.answered(|home| home.keys("enter"));
        assert_eq!((home.tabs(), home.toasts()), (2, 1));
        assert!(at_home(&home.workspace, &mut home.cx));
        assert_eq!(home.message(), "half a thought");
        home.says("This session closed");
    }
}

/// S1d: so does one that starts with a message for it.
#[gpui::test]
fn a_waiting_message_asks_first(cx: &mut TestAppContext) {
    let mut home = Home::pair(cx);
    home.types("fix the build");
    home.keys("enter");
    home.redraw();
    assert_eq!(home.tabs(), 4);
    home.click("command-center-sent-open");
    home.back_home();
    let shown = home.workspace.read_with(&home.cx, |ws, cx| {
        let tab = ws.spaces[0].tabs.last().unwrap();
        ws.panes[&tab.leaves()[0]]
            .session
            .clone()
            .unwrap()
            .read(cx)
            .holds_message()
    });
    assert!(shown);
    let starting = home.card_starting();
    home.chooses(&starting);
    home.closes();
    home.says("It is starting");
    home.says("A message still waits for it");
    home.answered(|home| home.keys("escape"));
    assert_eq!(home.tabs(), 4);
    home.closes();
    home.answered(|home| home.keys("enter"));
    assert_eq!(home.tabs(), 3);
}

impl Home {
    /// The name of the session that is starting.
    fn card_starting(&mut self) -> String {
        self.redraw();
        let cards = self.labels("command-center-card");
        let card = cards.iter().find(|card| card.contains(", starting"));
        let card = card.unwrap_or_else(|| panic!("none starts: {cards:?}"));
        card.split(", ").next().unwrap().to_owned()
    }
}

/// S1c: one no tab has closes on its server, which keeps it 300 s, and the
/// notice brings it back in a tab that follows it.
#[gpui::test]
fn a_session_only_listed_closes_with_undo(cx: &mut TestAppContext) {
    let both = [there("far", Activity::Idle), there("other", Activity::Idle)];
    let (mut home, _served, end) = Home::with_closing_box(cx, true, &both);
    home.chooses("far");
    home.types("kept");
    home.closes();
    assert!(!home.asking());
    let closed = home.asked_all(&end, "close", 1);
    let close = json!({"type": "close", "session": "far", "undo": 300});
    assert_eq!(closed, [close]);
    assert!(at_home(&home.workspace, &mut home.cx));
    assert_eq!((home.tabs(), home.toasts()), (3, 1));
    home.says("This session closed");
    assert_eq!(home.message(), "kept");
    home.undoes();
    assert_eq!(home.asked_all(&end, "attach", 1)[0]["session"], "far");
    assert_eq!(home.tabs(), 4);
}

/// S1c, S1d: where its server can't undo, one no tab has asks first and says
/// so, with what is cut short.
#[gpui::test]
fn a_session_only_listed_asks_without_undo(cx: &mut TestAppContext) {
    let far = [there("far", Activity::Working)];
    let (mut home, _served, end) = Home::with_closing_box(cx, false, &far);
    home.chooses("far");
    home.closes();
    home.says("Close “far”?");
    home.says("It is working");
    home.says("can't be undone");
    home.answered(|home| home.keys("escape"));
    assert!(home.asked_all(&end, "close", 0).is_empty());
    home.closes();
    home.answered(|home| home.keys("enter"));
    let closed = home.asked_all(&end, "close", 1);
    assert_eq!(closed, [json!({"type": "close", "session": "far"})]);
}

/// S1c: the tab of a session whose server can't undo asks what the app asks
/// today. Left running, its session stays the one chosen; ended, it closes.
#[gpui::test]
fn a_tab_whose_server_cannot_undo_asks_as_today(cx: &mut TestAppContext) {
    for (answer, ends) in [("remote-close-leave", false), ("remote-close-end", true)] {
        let far = [there("far", Activity::Idle)];
        let (mut home, _served, end) = Home::with_closing_box(cx, false, &far);
        home.chooses("far");
        home.click("command-center-load");
        assert_eq!(home.asked_all(&end, "attach", 1).len(), 1);
        let snapshot = relay::snapshot("far", json!([]), json!({"sessionId": "s9"}), Vec::new());
        end.send(&snapshot).unwrap();
        home.until("loaded", |home| !home.shows("command-center-load"));
        assert_eq!(home.tabs(), 4);
        home.closes();
        home.says("Its agent is running on box");
        home.answered(|home| home.keys("escape"));
        assert_eq!(home.tabs(), 4);
        home.closes();
        home.answered(|home| home.click(answer));
        assert_eq!(home.tabs(), 3);
        assert!(at_home(&home.workspace, &mut home.cx));
        let closed = home.asked_all(&end, "close", ends.into());
        if ends {
            assert_eq!(closed, [json!({"type": "close", "session": "far"})]);
        } else {
            assert!(closed.is_empty());
            assert_eq!(home.talks_to(), "far");
            home.quiet_about("This session closed");
        }
    }
}

/// S1f: another device follows it, so its server only lets go of this one: it
/// is there again, and a notice says why. The same when the connection ends
/// before it answers.
#[gpui::test]
fn a_server_that_does_not_close_it_is_told(cx: &mut TestAppContext) {
    let far = [there("far", Activity::Idle)];
    let (mut home, served, end) = Home::with_closing_box(cx, true, &far);
    home.chooses("far");
    home.closes();
    let asked = home.asked_all(&end, "request", 1);
    end.send(&relay::sessions(&far)).unwrap();
    let id = asked[0]["id"].as_str().unwrap();
    let told = json!({"type": "response", "command": "get_session_details", "success": true});
    end.send(&relay::response("far", id, told)).unwrap();
    home.comes_to_say("“far” didn't close");
    let executor = home.cx.executor();
    executor.advance_clock(Duration::from_millis(500));
    home.redraw();
    assert_eq!(home.toasts(), 0, "it can't say that it closed");
    home.quiet_about("This session closed");
    assert_eq!(home.talks_to(), "far");

    home.closes();
    home.drops(&served.1.fingerprint);
    home.comes_to_say("It isn't known whether “far” closed");
}

/// S1f: a machine lost while the question was there closes nothing: neither
/// the session nor its tab.
#[gpui::test]
fn a_machine_lost_meanwhile_closes_nothing(cx: &mut TestAppContext) {
    let far = [there("far", Activity::Working)];
    let (mut home, served, _end) = Home::with_closing_box(cx, true, &far);
    home.chooses("far");
    home.click("command-center-load");
    home.redraw();
    assert_eq!(home.tabs(), 4);
    home.closes();
    home.loses(&served);
    home.answered(|home| home.keys("enter"));
    assert_eq!(home.tabs(), 4);
    home.says("“far” didn't close");
}

impl Home {
    /// The clock goes on, and what was due comes.
    fn passes(&mut self, seconds: u64) {
        let executor = self.cx.executor();
        executor.advance_clock(Duration::from_secs(seconds));
        self.redraw();
    }

    /// What the line under the field says.
    fn note(&mut self) -> Vec<String> {
        self.redraw();
        self.labels("command-center-sent")
    }

    /// `end` lists `sessions`, and answers `asked` with or without what it
    /// was asked for. The same list again tells that both were read here.
    fn acts(&mut self, end: &Connection, sessions: &[SessionInfo], asked: Option<&Value>) {
        let lists = |home: &mut Self| {
            home.cx.update(|_, cx| {
                let machines = crate::features::remote::get(cx).unwrap().machines();
                machines.iter().map(|it| it.sessions_listed()).sum::<u64>()
            })
        };
        let before = lists(self);
        end.send(&relay::sessions(sessions)).unwrap();
        if let Some(asked) = asked {
            let (session, id) = (asked["session"].as_str(), asked["id"].as_str());
            let told = json!({"type": "response", "command": "get_session_details",
                "success": true});
            let told = relay::response(session.unwrap(), id.unwrap(), told);
            end.send(&told).unwrap();
        }
        end.send(&relay::sessions(sessions)).unwrap();
        self.until("read", |home| lists(home) >= before + 2);
    }

    /// The tab of the session `far`, which `streams` or not, behind the
    /// Command center.
    fn loads_far(&mut self, end: &Connection, streams: bool) {
        self.chooses("far");
        self.click("command-center-load");
        assert_eq!(self.asked_all(end, "attach", 1).len(), 1);
        self.tells_far(end, streams);
        self.until("loaded", |home| !home.shows("command-center-load"));
    }

    fn tells_far(&mut self, end: &Connection, streams: bool) {
        let state = json!({"sessionId": "s9", "isStreaming": streams});
        end.send(&relay::snapshot("far", json!([]), state, Vec::new()))
            .unwrap();
        self.asked_all(end, "none", 0);
    }
}

/// S1a: a machine taken off the list can't be told to close its session.
#[gpui::test]
fn a_machine_off_the_list_does_not_offer_it(cx: &mut TestAppContext) {
    let far = [there("far", Activity::Idle)];
    let (mut home, served, end) = Home::with_closing_box(cx, true, &far);
    home.loads_far(&end, false);
    assert!(home.shows(CLOSE));
    home.cx
        .update(|_, cx| remote::remove_machine(&served.1.fingerprint, cx));
    home.redraw();
    assert!(home.shows("command-center-open"), "its tab is still there");
    assert!(!home.shows(CLOSE));
}

/// S1f: a server that is connected and never answers doesn't leave it unsaid.
#[gpui::test]
fn a_server_that_never_answers_is_told(cx: &mut TestAppContext) {
    let far = [there("far", Activity::Idle)];
    let (mut home, _served, end) = Home::with_closing_box(cx, true, &far);
    home.chooses("far");
    home.closes();
    assert_eq!(home.asked_all(&end, "close", 1).len(), 1);
    assert!(home.note().is_empty());
    home.passes(11);
    home.says("It isn't known whether “far” closed");
}

/// S1f: that one didn't close takes away its own notice, not the one of
/// another session closed after it.
#[gpui::test]
fn the_notice_of_another_session_stays(cx: &mut TestAppContext) {
    let both = [there("far", Activity::Idle), there("other", Activity::Idle)];
    let (mut home, _served, end) = Home::with_closing_box(cx, true, &both);
    home.chooses("far");
    home.closes();
    let asked = home.asked_all(&end, "request", 1);
    home.chooses("other");
    home.closes();
    assert_eq!(home.asked_all(&end, "request", 1)[0]["session"], "other");
    home.acts(&end, &both[..1], Some(&asked[0]));
    home.says("“far” didn't close");
    home.passes(1);
    assert_eq!(home.toasts(), 1);
}

/// S1c, S1f: nothing is said of a close that was undone, its answer and the
/// list with the session back coming at once.
#[gpui::test]
fn an_undone_close_says_nothing(cx: &mut TestAppContext) {
    let far = [there("far", Activity::Idle)];
    let (mut home, _served, end) = Home::with_closing_box(cx, true, &far);
    home.chooses("far");
    home.closes();
    let asked = home.asked_all(&end, "request", 1);
    home.undoes();
    home.back_home();
    home.acts(&end, &far, Some(&asked[0]));
    assert!(home.note().is_empty(), "{:?}", home.note());
    home.passes(11);
    assert!(home.note().is_empty(), "{:?}", home.note());
}

/// S1f: closed, brought back and closed again, each close has its answer.
#[gpui::test]
fn each_close_has_its_own_answer(cx: &mut TestAppContext) {
    let far = [there("far", Activity::Idle)];
    let (mut home, _served, end) = Home::with_closing_box(cx, true, &far);
    home.chooses("far");
    home.closes();
    let first = home.asked_all(&end, "request", 1);
    home.undoes();
    home.back_home();
    // The attach brought it back there.
    home.acts(&end, &far, None);
    home.tells_far(&end, false);
    home.closes();
    if home.asking() {
        home.answered(|home| home.keys("enter"));
    }
    let second = home.asked_all(&end, "request", 1);
    assert!(home.note().is_empty(), "{:?}", home.note());
    home.acts(&end, &[], Some(&first[0]));
    home.acts(&end, &[], Some(&second[0]));
    home.passes(11);
    assert!(home.note().is_empty(), "{:?}", home.note());
}

/// S1f: a server that lists its sessions and doesn't know what else it is
/// asked, as those from 0.1.32 to 0.1.38: its list says whether it closed.
#[gpui::test]
fn the_list_of_an_older_server_decides(cx: &mut TestAppContext) {
    let far = [there("far", Activity::Idle)];
    for open in [true, false] {
        let (mut home, _served, end) = Home::with_closing_box(cx, true, &far);
        home.chooses("far");
        home.closes();
        home.acts(&end, &far[..open.into()], None);
        assert!(home.note().is_empty());
        home.passes(11);
        match open {
            true => home.says("“far” didn't close: another device"),
            false => assert!(home.note().is_empty(), "{:?}", home.note()),
        }
    }
}

/// S1f: without undo its server lists it until its agent stopped, and says
/// nothing of a close of its own.
#[gpui::test]
fn a_close_without_undo_is_followed(cx: &mut TestAppContext) {
    let far = [there("far", Activity::Idle)];
    for (ends, says) in [
        ("closed", None),
        ("open", Some("“far” didn't close. It is still here")),
        ("dropped", Some("It isn't known whether “far” closed")),
    ] {
        let (mut home, served, end) = Home::with_closing_box(cx, false, &far);
        home.chooses("far");
        home.closes();
        home.answered(|home| home.keys("enter"));
        let asked = home.asked_all(&end, "request", 1);
        match ends {
            "dropped" => home.drops(&served.1.fingerprint),
            _ => {
                home.acts(&end, &far, Some(&asked[0]));
                assert!(home.note().is_empty(), "it is stopping");
            }
        }
        if ends == "closed" {
            home.acts(&end, &[], None);
        }
        home.passes(11);
        match says {
            Some(says) => home.says(says),
            None => assert!(home.note().is_empty(), "{:?}", home.note()),
        }
    }
}

/// S1b, S1f: between asking this computer's server for its agent and knowing
/// its session, closing would leave it running there with no tab.
#[gpui::test]
fn one_its_server_is_opening_waits(cx: &mut TestAppContext) {
    let mut home = Home::with_quiet(cx, 1);
    let _served = serve(Vec::new(), Vec::new(), &mut home.cx);
    let mut hello = plain::hello();
    hello["closeUndo"] = json!(true);
    let end = home.answers_as(THIS_MACHINE, hello, &[]);
    home.chooses("Quiet 0");
    home.click("command-center-load");
    home.redraw();
    let agent = home.workspace.read_with(&home.cx, |ws, _| {
        let mut agents = ws.panes.values().filter_map(|pane| pane.session.clone());
        agents.find(|agent| !home.agents.contains(agent)).unwrap()
    });
    let launch = relay::Launch::default();
    let _answer = home.cx.update(|_, cx| {
        agent.update(cx, |agent, cx| {
            agent.open_here(None, false, "/srv/app", &launch, None, cx)
        })
    });
    assert_eq!(home.asked_all(&end, "open", 1).len(), 1);
    let tabs = home.tabs();
    home.closes();
    assert!(!home.asking());
    assert_eq!((home.tabs(), home.toasts()), (tabs, 0));
    home.says("“Quiet 0” didn't close: it is still starting");
}

/// S1b: the question is about one conversation: its tab goes to another one
/// meanwhile, and that one doesn't close.
#[gpui::test]
fn a_conversation_that_changed_does_not_close(cx: &mut TestAppContext) {
    let mut home = Home::pair(cx);
    home.feed(ONE, [event(json!({"type": "agent_start"}))]);
    home.chooses("One");
    home.closes();
    home.attached_to(ONE, "another", json!([]));
    home.answered(|home| home.keys("enter"));
    assert_eq!((home.tabs(), home.toasts()), (3, 0));
    home.says("Its tab shows another conversation now");
}

/// S1c, S1d: with "End it there" remembered, one at work asks, and says that
/// it can't be undone.
#[gpui::test]
fn a_remembered_end_says_it_cannot_be_undone(cx: &mut TestAppContext) {
    let far = [there("far", Activity::Working)];
    let (mut home, _served, end) = Home::with_closing_box(cx, false, &far);
    home.cx
        .update(|_, cx| cx.set_global(remote_close::Choice(RemoteTabClose::End)));
    home.loads_far(&end, true);
    home.closes();
    home.says("It is working");
    home.says("can't be undone");
}

/// S1c: closed, and its server says so: nothing else is said, and the notice
/// still brings it back.
#[gpui::test]
fn a_good_close_keeps_its_undo(cx: &mut TestAppContext) {
    let far = [there("far", Activity::Idle)];
    let (mut home, _served, end) = Home::with_closing_box(cx, true, &far);
    home.chooses("far");
    home.closes();
    let asked = home.asked_all(&end, "request", 1);
    let hidden = SessionInfo {
        closed: true,
        ..there("far", Activity::Idle)
    };
    home.acts(&end, &[hidden], Some(&asked[0]));
    home.passes(1);
    assert!(home.note().is_empty(), "{:?}", home.note());
    assert_eq!(home.toasts(), 1);
    home.undoes();
    assert_eq!(home.asked_all(&end, "attach", 1)[0]["session"], "far");
    assert_eq!(home.tabs(), 4);
}

/// S1e: the last tab of the workspace shown, with another one open.
#[gpui::test]
fn the_last_tab_of_the_workspace_shown_asks_nothing(cx: &mut TestAppContext) {
    let mut home = Home::pair(cx);
    home.cx
        .update(|_, cx| cx.set_global(Choice(LastTabClose::Ask)));
    for name in ["One", "Two"] {
        home.chooses(name);
        home.types("kept ");
        home.closes();
        assert!(!home.asking());
        assert!(at_home(&home.workspace, &mut home.cx));
    }
    assert_eq!(home.message(), "kept kept ");
    home.workspace.read_with(&home.cx, |ws, _| {
        let tabs: Vec<_> = ws.spaces.iter().map(|space| space.tabs.len()).collect();
        assert_eq!((tabs, ws.current), (vec![0, 1], 0));
    });
}
