//! Nothing sent is lost and nothing said is false: a message with nowhere to
//! go yet, sessions that failed or aren't open yet, a question that still
//! waits, and coming back to the top.

use super::super::super::sidebars::TabEntry;
use super::*;
use crate::features::explorer::ExplorerEvent;

impl Home {
    /// With no workspace, and a message sent.
    fn homeless(cx: &mut TestAppContext, message: &str) -> Self {
        let mut home = Self::new(cx);
        act(&home.workspace, &mut home.cx, |ws, _, _| {
            ws.spaces.clear();
            ws.current = 0;
        });
        home.types(message);
        home.keys("enter");
        home
    }

    /// In the explorer that is open.
    pub(super) fn picks(&mut self, event: ExplorerEvent) {
        act(&self.workspace, &mut self.cx, |ws, _, cx| {
            let Some((Overlay::Explorer(view), _)) = &ws.overlay else {
                panic!("no explorer");
            };
            view.update(cx, |_, cx| cx.emit(event));
        });
        self.redraw();
    }

    /// The agent of the last tab, as `home.agents`' last.
    pub(super) fn newest(&mut self) -> usize {
        let agent = self.workspace.read_with(&self.cx, |ws, _| {
            let tab = ws.spaces[ws.current].tabs.last().unwrap();
            ws.panes[&tab.leaves()[0]].session.clone().unwrap()
        });
        self.agents.push(agent);
        self.agents.len() - 1
    }

    /// A turn of `n`'s agent, which ends for `why` ("stop", "error").
    pub(super) fn turn(&mut self, n: usize, why: &str) {
        let message = |stop: &str| {
            json!({"role": "assistant", "stopReason": stop, "errorMessage": "529 overloaded",
                   "content": []})
        };
        let end = message(why);
        self.feed(
            n,
            [
                json!({"type": "agent_start"}),
                json!({"type": "message_start", "message": message("")}),
                json!({"type": "message_end", "message": end}),
                json!({"type": "agent_settled", "aborted": why == "aborted"}),
            ]
            .map(event),
        );
        self.redraw();
    }

    fn row_of(&mut self, tab: usize) -> TabEntry {
        self.workspace.read_with(&self.cx, |ws, cx| {
            let rows = (0..ws.spaces.len()).flat_map(|space| ws.sidebar_tabs(space, cx));
            rows.into_iter().find(|row| row.id == tab).unwrap()
        })
    }
}

/// S9: the first message waits for the folder and goes once to the session
/// that starts there, behind the Command center.
#[gpui::test]
fn the_first_message_waits_for_its_folder(cx: &mut TestAppContext) {
    let mut home = Home::homeless(cx, "start here");
    let folder = home.dir.0.clone();
    home.picks(ExplorerEvent::OpenAgent(folder));
    assert!(at_home(&home.workspace, &mut home.cx));
    assert_eq!((home.tabs(), home.started.get()), (1, 1));
    home.says("Sent to a new session in");
    home.quiet_about("start here");
    let new = home.newest();
    home.back(new);
    assert_eq!(home.sent(new, 1), [json!("start here")]);
}

/// S9: with no folder chosen the text stays, and the screen says why.
#[gpui::test]
fn a_message_without_a_folder_stays(cx: &mut TestAppContext) {
    let mut home = Home::homeless(cx, "start here");
    home.picks(ExplorerEvent::Close);
    home.says("didn't choose a folder");
    home.says("start here");
    // Chosen later for something else, the folder takes no message.
    act(&home.workspace, &mut home.cx, |ws, window, cx| {
        ws.open_explorer(window, cx)
    });
    let folder = home.dir.0.clone();
    home.picks(ExplorerEvent::OpenAgent(folder));
    home.back_home();
    home.says("start here");
    assert_eq!(home.tabs(), 1);
    let new = home.newest();
    home.back(new);
    assert!(home.sent(new, 0).is_empty());
}

/// S9: a session that stops, or whose tab closes, before it has the message
/// gives it back, once.
#[gpui::test]
fn a_message_that_never_arrived_comes_back(cx: &mut TestAppContext) {
    for closed in [true, false] {
        let mut home = Home::new(cx);
        home.types("keep me");
        home.keys("enter");
        home.redraw();
        home.quiet_about("keep me");
        let new = home.newest();
        if closed {
            home.agents.pop();
            let tab = home
                .workspace
                .read_with(&home.cx, |ws, _| ws.spaces[0].tabs.last().unwrap().id);
            act(&home.workspace, &mut home.cx, |ws, window, cx| {
                ws.close_tab_by_id(tab, window, cx)
            });
        } else {
            home.feed(new, [Incoming::Exited(Some(1))]);
        }
        home.redraw();
        home.says("keep me");
        home.says("Your message is still here");
        if !closed {
            home.back(new);
            assert!(home.sent(new, 0).is_empty(), "it is the user's again");
        }
    }
}

/// S9: a message to a tab not opened yet opens it, and only it, behind the
/// Command center, and gets there.
#[gpui::test]
fn a_message_opens_a_tab_not_opened_yet(cx: &mut TestAppContext) {
    let mut home = Home::with_quiet(cx, 3);
    home.target("command-center-target-4");
    home.types("wake up");
    assert_eq!(home.started.get(), 0);
    home.keys("enter");
    home.redraw();
    assert!(at_home(&home.workspace, &mut home.cx));
    assert_eq!(home.started.get(), 1);
    home.says("“Quiet 2” gets it as soon as it is up");
    home.quiet_about("wake up");
    let built = home.workspace.read_with(&home.cx, |ws, _| {
        let tabs = ws.spaces[0].tabs.iter();
        tabs.filter(|tab| tab.is_built()).count()
    });
    assert_eq!(built, 3, "the other two stay as they were");
    let new = home.newest();
    home.back(new);
    assert_eq!(home.sent(new, 1), [json!("wake up")]);
    home.redraw();
    home.says("Sent to “Quiet 2”");
    home.quiet_about("as soon as it is up");
}

/// S10: a turn that ended in an error failed, everywhere, with its reason,
/// until one ends well. One the user stopped didn't.
#[gpui::test]
fn a_turn_that_ends_in_an_error_failed(cx: &mut TestAppContext) {
    let mut home = Home::new(cx);
    home.turn(ONE, "error");
    home.says("One, failed");
    assert!(home.row_of(11).failed);
    assert_eq!(home.row_of(11).tone(), crate::shared::ui::danger());
    home.click("command-center-card-0");
    home.says("529 overloaded");
    assert!(!home.shows("command-center-restart"), "its tab has none");
    home.turn(ONE, "stop");
    home.quiet_about("failed");
    home.quiet_about("529 overloaded");
    assert!(!home.row_of(11).failed);
    home.turn(ONE, "aborted");
    home.quiet_about("failed");
}

/// S10: a session whose agent died says so with the reason, and its panel
/// starts it again as its tab does.
#[gpui::test]
fn a_session_whose_agent_died_restarts_from_here(cx: &mut TestAppContext) {
    let mut home = Home::new(cx);
    home.feed(
        ONE,
        [
            Incoming::Stderr("out of memory".into()),
            Incoming::Exited(Some(7)),
        ],
    );
    home.redraw();
    home.says("One, failed");
    assert!(home.row_of(11).failed);
    home.click("command-center-card-0");
    home.says("out of memory");
    home.click("command-center-restart");
    assert_eq!(home.started.get(), 1);
    assert!(at_home(&home.workspace, &mut home.cx));
}

/// S10: a tab not opened since the launch says so, in its card, its pill, the
/// folded counts and its panel, and the list doesn't say that nobody needs the
/// user.
#[gpui::test]
fn a_tab_not_opened_yet_says_so(cx: &mut TestAppContext) {
    let mut home = Home::with_quiet(cx, 15);
    home.quiet_about("No session needs you");
    home.says("15 sessions aren't open yet");
    home.says("Quiet 0, not opened yet");
    home.says("Show 6 not opened yet");
    home.click("command-center-fold-here");
    home.says("Quiet 14, not opened yet");
    home.click("command-center-card-2");
    home.says("\"not opened yet\"");
    assert_eq!(home.started.get(), 0);
}

/// S11: a message to a session whose question the user hasn't seen says that
/// it still waits, and goes to it.
#[gpui::test]
fn a_message_leaves_the_question_waiting(cx: &mut TestAppContext) {
    let mut home = Home::new(cx);
    home.quiet_about("answer someone");
    home.target("command-center-target-0");
    home.types("on the moon");
    home.ask(ONE, "o", select(&["Here", "Type something."]));
    home.keys("enter");
    assert_eq!(home.sent(ONE, 1), [json!("on the moon")]);
    home.says("Sent to “One”");
    home.says("Its question still waits for your answer");
    home.click("command-center-sent-answer");
    home.types("mars");
    home.keys("enter");
    let sent = home.sent(ONE, 2);
    assert_eq!(sent[1..], [json!(["o", "Type something."])]);
    home.quiet_about("Its question still waits for your answer");
}

/// S12: coming back shows the field and the top of the map, also with the
/// pointer resting on it, with the draft and the chosen session as they were.
#[gpui::test]
fn coming_back_shows_the_top(cx: &mut TestAppContext) {
    for (width, height) in [(1500., 1000.), (700., 600.)] {
        let mut home = Home::with_quiet(cx, 57);
        home.cx.simulate_resize(size(px(width), px(height)));
        for _ in 0..3 {
            home.redraw();
        }
        home.works(THREE);
        home.click("command-center-card-59");
        home.click("command-center-message");
        home.types("a draft");
        for _ in 0..4 {
            home.keys("shift-enter");
            home.types("goes on");
        }
        home.redraw();
        home.click("command-center-fold-here");
        home.redraw();
        for _ in 0..4 {
            home.wheel("command-center-map-rows", -4000.);
            home.redraw();
        }
        // Where the map is, also once the column is back at its top.
        home.wheel("command-center-panel", -4000.);
        let rests = gpui_kit::point(px(width / 3.), px(height - 12.));
        home.cx
            .simulate_mouse_move(rests, None::<gpui_kit::MouseButton>, Modifiers::none());
        home.redraw();
        home.at_tab(11);
        home.back_home();
        home.redraw();
        // The panel grows over the map the pointer was left on.
        home.feed(THREE, [Incoming::Exited(Some(7))]);
        for _ in 0..3 {
            home.redraw();
        }
        let what = format!("{width} px");
        let screen = home.bounds("command-center");
        let talk = home.bounds("command-center-talk");
        assert!(talk.top() >= screen.top(), "{what}: {talk:?} in {screen:?}");
        let (rows, machine) = (
            home.bounds("command-center-map-rows"),
            home.bounds("command-center-box-0"),
        );
        assert!(
            machine.top() >= rows.top(),
            "{what}: {machine:?} in {rows:?}"
        );
        assert!(home.message().starts_with("a draft"), "{what}");
        assert_eq!(home.talks_to(), "Three", "{what}");
    }
}
