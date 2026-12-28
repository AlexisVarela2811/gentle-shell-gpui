//! A session not opened yet, or asleep, loads in the background from its
//! context, and the user stays where they are.

use pi_rpc::remote::Connection;
use pi_rpc::remote::relay::{self, Activity, SessionInfo};

use super::super::super::all_sessions::tests::{Served, listed, serve};
use super::super::tests::change_saved;
use super::*;
use crate::features::workspaces::{SavedPane, SavedTab};
use crate::shared::pane::{PaneTree, SplitAxis};

const LOAD: &str = "command-center-load";

pub(super) fn asleep(id: &str) -> SessionInfo {
    SessionInfo {
        hibernated: true,
        ..listed(id, Activity::Idle, Some("/srv/app"))
    }
}

fn said(text: &str) -> Value {
    json!([{"role": "assistant", "content": [{"type": "text", "text": text}]}])
}

impl Home {
    /// Nothing opened, and two sessions asleep on the machine `box`, whose
    /// tabs would follow them for real: with its end of the connection.
    pub(super) fn beside_a_box(cx: &mut TestAppContext) -> (Self, Served, Connection) {
        let mut home = Self::with_quiet(cx, 0);
        let sessions = || vec![asleep("far"), asleep("other")];
        let served = serve(Vec::new(), sessions(), &mut home.cx);
        let end = home.answers(&served.1.fingerprint, None, &sessions());
        home.cx
            .update(|_, cx| cx.remove_global::<InertTestBackend>());
        home.redraw();
        (home, served, end)
    }

    /// Choose the session called `name`, by its row in the menu.
    pub(super) fn chooses(&mut self, name: &str) {
        let rows = [
            "command-center-target-0",
            "command-center-target-1",
            "command-center-target-2",
            "command-center-target-3",
            "command-center-target-4",
        ];
        for row in rows {
            self.target(row);
            if self.talks_to() == name {
                return;
            }
        }
        panic!("no session {name:?}");
    }

    /// The server at `end`, `machine`'s, lists its session `far` awake.
    fn lists_awake(&mut self, end: &Connection, machine: &str) {
        let info = listed("far", Activity::Idle, Some("/srv/app"));
        end.send(&relay::sessions(&[info])).unwrap();
        let deadline = Instant::now() + Duration::from_secs(10);
        while self
            .cx
            .update(|_, cx| crate::features::remote::asleep(machine, "far", cx))
        {
            assert!(Instant::now() < deadline, "never listed awake");
            std::thread::sleep(Duration::from_millis(5));
            self.redraw();
        }
        self.redraw();
    }

    /// The element that has the keyboard, by its id.
    pub(super) fn focused(&mut self) -> String {
        let tree: Value = serde_json::from_str(&self.heard()).unwrap();
        let at = tree["gpui_focus"].as_str().unwrap_or_default();
        let id = tree["nodes"][at]["element_id"].as_str();
        id.unwrap_or_default().to_owned()
    }

    /// The session that was loading, called `name`, has its conversation.
    fn arrives(&mut self, name: &str) -> usize {
        let loading = self.workspace.read_with(&self.cx, |ws, _| {
            let mut built = ws.panes.values().filter_map(|pane| pane.session.clone());
            built.find(|agent| !self.agents.contains(agent)).unwrap()
        });
        self.agents.push(loading);
        let new = self.agents.len() - 1;
        self.back(new);
        let snapshot = json!({"type": pi_rpc::remote::SNAPSHOT,
            "messages": said("All tests pass"),
            "state": {"sessionId": "s9", "sessionName": name}});
        self.feed(new, [event(snapshot)]);
        self.redraw();
        new
    }
}

/// S1, S2, S3: choosing starts nothing. The button starts that session and no
/// other, behind the Command center, with the choice, the text and the
/// keyboard as they were. Meanwhile it says so, and pressed again it does
/// nothing. Then its context is there.
#[gpui::test]
fn it_loads_that_session_and_nothing_else_moves(cx: &mut TestAppContext) {
    let mut home = Home::with_quiet(cx, 3);
    home.target("command-center-target-4");
    assert_eq!(home.talks_to(), "Quiet 2");
    home.types("later");
    home.says("\"Load session\"");
    assert!(home.shows("command-center-open"));
    assert_eq!(home.started.get(), 0, "choosing starts nothing");

    home.click(LOAD);
    home.redraw();
    assert!(at_home(&home.workspace, &mut home.cx));
    assert_eq!(home.started.get(), 1);
    let built = home.workspace.read_with(&home.cx, |ws, _| {
        let tabs = ws.spaces[0].tabs.iter();
        tabs.filter(|tab| tab.is_built()).count()
    });
    assert_eq!(built, 3, "the other two stay as they were");
    home.says("Loading session…");
    home.quiet_about("\"Load session\"");
    home.quiet_about("hasn't done anything yet");
    home.click(LOAD);
    home.redraw();
    assert_eq!(home.started.get(), 1, "pressed twice");
    home.types("!");
    assert_eq!(
        (home.message(), home.talks_to()),
        ("later!".into(), "Quiet 2".into())
    );

    let new = home.arrives("Quiet 2");
    home.says("All tests pass");
    home.quiet_about("Loading session…");
    assert!(!home.shows(LOAD));
    assert_eq!(
        (home.message(), home.talks_to()),
        ("later!".into(), "Quiet 2".into())
    );
    assert!(home.sent(new, 0).is_empty(), "nothing was sent to it");
}

/// S1: pressed with the mouse, the message keeps the keyboard and its cursor
/// while the session loads and after, and Enter sends it.
#[gpui::test]
fn the_message_keeps_the_keyboard(cx: &mut TestAppContext) {
    let mut home = Home::with_quiet(cx, 1);
    home.target("command-center-target-2");
    home.types("later");
    home.keys("left");
    home.redraw();
    let message = home.focused();
    assert!(!message.is_empty());
    for _ in 0..2 {
        home.click(LOAD);
        home.redraw();
        home.says("Loading session…");
        assert_eq!(home.focused(), message, "while it loads");
    }
    let new = home.arrives("Quiet 0");
    home.says("All tests pass");
    assert_eq!(home.focused(), message, "once it loaded");
    home.types("!");
    assert_eq!(home.message(), "late!r");
    home.keys("enter");
    assert_eq!(home.sent(new, 1), [json!("late!r")]);
}

/// S1: in one column, what the context comes to say doesn't move the message
/// box, with the pointer left on the button or gone to the map.
#[gpui::test]
fn the_page_does_not_scroll_when_it_loads(cx: &mut TestAppContext) {
    for (width, height, scale) in [(900., 900., 1.), (760., 1100., 1.5)] {
        for to_the_map in [true, false] {
            let mut home = Home::with_quiet(cx, 30);
            home.unfold();
            home.target("command-center-target-2");
            assert_eq!(home.talks_to(), "Quiet 0");
            home.resized(width, height, scale);
            home.types("later");
            home.redraw();
            let at = |home: &mut Home| home.bounds("command-center-message").top();
            let before = at(&mut home);
            home.click(LOAD);
            home.redraw();
            assert_eq!(at(&mut home), before, "while it loads");
            if to_the_map {
                home.point_at("command-center-find");
            }
            let new = home.arrives("Quiet 0");
            let titles: Vec<_> = (0..20).map(|n| format!("Step {n} of the plan")).collect();
            let tasks: Vec<_> = titles.iter().map(|it| (&it[..], "pending", None)).collect();
            // Its to-do comes later, with the user writing on.
            home.types("!");
            home.tasks(new, &tasks);
            home.redraw();
            home.says("Step 1 of the plan");
            let what = format!("{width} at {scale}, to the map: {to_the_map}");
            assert_eq!(at(&mut home), before, "{what}");
        }
    }
}

/// S1: with the keyboard, it stays on the button while the session loads.
#[gpui::test]
fn the_keyboard_stays_on_the_button(cx: &mut TestAppContext) {
    let mut home = Home::with_quiet(cx, 1);
    home.target("command-center-target-2");
    let on_it = |home: &mut Home| home.focused().contains(LOAD);
    for _ in 0..12 {
        if on_it(&mut home) {
            break;
        }
        home.keys("tab");
        home.redraw();
    }
    assert!(on_it(&mut home), "Tab reaches it: {}", home.heard());
    home.keys("enter");
    home.redraw();
    assert_eq!(home.started.get(), 1);
    home.says("Loading session…");
    assert!(on_it(&mut home));
    home.keys("enter");
    assert_eq!(home.started.get(), 1, "pressed twice");
}

/// S1: both buttons fit in the panel, wide and narrow, at any interface size.
#[gpui::test]
fn both_buttons_fit_in_the_panel(cx: &mut TestAppContext) {
    let mut home = Home::with_quiet(cx, 1);
    home.target("command-center-target-2");
    for (width, scale) in [(1500., 0.8), (1500., 1.5), (500., 1.), (500., 1.5)] {
        home.resized(width, 1000., scale);
        let panel = home.bounds("command-center-panel");
        for button in [LOAD, "command-center-open"] {
            let at = home.bounds(button);
            let fits = at.left() >= panel.left() && at.right() <= panel.right();
            assert!(fits, "{width} at {scale}: {button} {at:?} in {panel:?}");
        }
    }
}

/// S2, S3, S4: one asleep on another machine. Choosing it doesn't wake it, and
/// the button attaches to it alone, once. Refused, it says why, and is tried
/// again.
#[gpui::test]
fn a_sleeping_session_of_another_machine_loads_or_says_why(cx: &mut TestAppContext) {
    let (mut home, _served, end) = Home::beside_a_box(cx);
    home.chooses("far");
    home.types("later");
    assert!(home.asked_all(&end, "attach", 0).is_empty(), "woken");
    home.click(LOAD);
    let attached = home.asked_all(&end, "attach", 1);
    assert_eq!(attached.len(), 1);
    assert_eq!(attached[0]["session"], "far");
    home.says("Loading session…");
    home.click(LOAD);
    assert!(home.asked_all(&end, "attach", 0).is_empty(), "twice");

    end.send(&relay::error(&attached[0], "its folder is gone"))
        .unwrap();
    home.comes_to_say("its folder is gone");
    home.quiet_about("Loading session…");
    home.quiet_about("hasn't done anything yet");
    home.click("command-center-restart");
    let attached = home.asked_all(&end, "attach", 1);
    assert_eq!(attached.len(), 1);
    assert_eq!(attached[0]["session"], "far");
    home.says("Loading session…");
    home.quiet_about("its folder is gone");
    let state = json!({"sessionId": "s9"});
    end.send(&relay::snapshot(
        "far",
        said("All tests pass"),
        state,
        Vec::new(),
    ))
    .unwrap();
    home.comes_to_say("All tests pass");
    home.quiet_about("Loading session…");
    assert!(at_home(&home.workspace, &mut home.cx));
    assert_eq!(
        (home.message(), home.talks_to()),
        ("later".into(), "far".into())
    );
    assert!(
        home.asked_all(&end, "attach", 0).is_empty(),
        "the other one"
    );
}

/// S4: out of reach it isn't offered, chosen before or while it loads. Back
/// with the session still asleep, which nothing wakes by itself, it is again.
#[gpui::test]
fn out_of_reach_it_is_not_offered(cx: &mut TestAppContext) {
    let (mut home, served, _end) = Home::beside_a_box(cx);
    let machine = served.1.fingerprint.clone();
    home.chooses("far");
    assert!(home.shows(LOAD));
    home.loses(&served);
    assert!(!home.shows(LOAD));
    home.says("Its machine is out of reach.");

    let end = home.answers(&machine, None, &[asleep("far")]);
    home.click(LOAD);
    assert_eq!(home.asked_all(&end, "attach", 1).len(), 1);
    home.loses(&served);
    assert!(!home.shows(LOAD));
    home.says("Its machine is out of reach.");
    home.quiet_about("Loading session…");

    let end = home.answers(&machine, None, &[asleep("far")]);
    assert!(home.asked_all(&end, "attach", 0).is_empty(), "woken");
    home.says("\"Load session\"");
    home.click(LOAD);
    assert_eq!(home.asked_all(&end, "attach", 1)[0]["session"], "far");
    home.says("Loading session…");
}

/// S2: back after a reconnection, its machine takes the attach and never
/// answers. Until that one is given up the button says that it loads and sends
/// no other; then it is offered again, and pressing it asks again.
#[gpui::test]
fn left_unanswered_it_is_asked_again(cx: &mut TestAppContext) {
    let (mut home, served, _end) = Home::beside_a_box(cx);
    let machine = served.1.fingerprint.clone();
    home.chooses("far");
    home.click(LOAD);
    home.loses(&served);
    let end = home.answers(&machine, None, &[asleep("far")]);
    let pass = |home: &mut Home, seconds: u64| {
        let executor = home.cx.executor();
        executor.advance_clock(Duration::from_secs(seconds));
        home.redraw();
    };
    for time in ["first", "second", "third"] {
        home.says("\"Load session\"");
        home.click(LOAD);
        let attached = home.asked_all(&end, "attach", 1);
        assert_eq!(attached.len(), 1, "{time}");
        assert_eq!(attached[0]["session"], "far");
        pass(&mut home, 29);
        home.says("Loading session…");
        home.click(LOAD);
        assert!(
            home.asked_all(&end, "attach", 0).is_empty(),
            "{time}, twice"
        );
        pass(&mut home, 2);
        assert!(
            home.asked_all(&end, "attach", 0).is_empty(),
            "{time}, alone"
        );
    }
    home.says("\"Load session\"");
    home.click(LOAD);
    assert_eq!(home.asked_all(&end, "attach", 1).len(), 1);
    let (said, state) = (said("All tests pass"), json!({"sessionId": "s9"}));
    end.send(&relay::snapshot("far", said, state, Vec::new()))
        .unwrap();
    home.comes_to_say("All tests pass");
    home.quiet_about("Loading session…");
}

/// S2: a server says that a session is awake before it answers the attach that
/// woke it. When the answer never comes the button is back all the same.
#[gpui::test]
fn listed_awake_and_unanswered_it_is_asked_again(cx: &mut TestAppContext) {
    let (mut home, served, _end) = Home::beside_a_box(cx);
    let machine = served.1.fingerprint.clone();
    home.chooses("far");
    home.click(LOAD);
    home.loses(&served);
    let end = home.answers(&machine, None, &[asleep("far")]);
    home.click(LOAD);
    assert_eq!(home.asked_all(&end, "attach", 1).len(), 1);
    home.lists_awake(&end, &machine);
    home.says("Loading session…");
    home.quiet_about("Its machine is out of reach.");
    home.click(LOAD);
    assert!(home.asked_all(&end, "attach", 0).is_empty(), "twice");

    home.cx.executor().advance_clock(Duration::from_secs(31));
    home.redraw();
    assert!(home.asked_all(&end, "attach", 0).is_empty(), "alone");
    home.says("\"Load session\"");
    home.click(LOAD);
    assert_eq!(home.asked_all(&end, "attach", 1)[0]["session"], "far");
    home.says("Loading session…");
}

/// S3, S4: one left asleep that somebody else wakes attaches by itself no
/// more than before, and loads when the user asks.
#[gpui::test]
fn one_somebody_else_woke_loads_when_asked(cx: &mut TestAppContext) {
    let (mut home, served, _end) = Home::beside_a_box(cx);
    let machine = served.1.fingerprint.clone();
    home.chooses("far");
    home.click(LOAD);
    home.loses(&served);
    let end = home.answers(&machine, None, &[asleep("far")]);
    home.lists_awake(&end, &machine);
    assert!(home.asked_all(&end, "attach", 0).is_empty(), "alone");
    home.says("\"Load session\"");
    home.quiet_about("Its machine is out of reach.");
    let states = home.heard_of("command-center-state");
    assert!(states.is_empty(), "its machine is there: {states:?}");

    home.click(LOAD);
    assert_eq!(home.asked_all(&end, "attach", 1)[0]["session"], "far");
    home.says("Loading session…");
    let (said, state) = (said("All tests pass"), json!({"sessionId": "s9"}));
    end.send(&relay::snapshot("far", said, state, Vec::new()))
        .unwrap();
    home.comes_to_say("All tests pass");
}

/// S2: one of this computer whose folder is gone says so, and stays to be
/// tried again.
#[gpui::test]
fn a_session_whose_folder_is_gone_says_why(cx: &mut TestAppContext) {
    let mut home = Home::with_quiet(cx, 1);
    act(&home.workspace, &mut home.cx, |ws, _, cx| {
        cx.remove_global::<InertTestBackend>();
        change_saved(ws, 100, |pane| pane.cwd = "/nowhere/at/all".into());
    });
    home.target("command-center-target-2");
    home.click(LOAD);
    home.redraw();
    home.says("/nowhere/at/all");
    home.quiet_about("Loading session…");
    home.quiet_about("hasn't done anything yet");
    assert!(home.shows("command-center-restart"));
}

/// S2: one whose agent exits before it answers says why, and not that the
/// session did nothing.
#[gpui::test]
fn a_session_whose_agent_exits_says_why(cx: &mut TestAppContext) {
    let mut home = Home::with_quiet(cx, 1);
    home.target("command-center-target-2");
    home.click(LOAD);
    home.redraw();
    let new = home.newest();
    let spec = pi_rpc::LaunchSpec {
        program: "/bin/sh".into(),
        args: vec![
            "-c".into(),
            "read asked; exec >&-; echo no luck >&2; sleep 0.3; exit 1".into(),
        ],
        cwd: home.dir.0.clone(),
        env: tools(),
        launcher: "/bin/sh".into(),
        bundled: None,
    };
    let agent = home.agents[new].clone();
    home.cx.update(|window, cx| {
        agent.update(cx, |agent, cx| {
            agent.start_stand_in(&spec, window, cx);
            agent.ask_stand_in(cx);
        })
    });
    // What it was asked fails before its exit is known.
    let deadline = Instant::now() + Duration::from_secs(10);
    while !home.heard().contains("no luck") {
        assert!(Instant::now() < deadline, "no reason in {}", home.heard());
        home.quiet_about("hasn't done anything yet");
        std::thread::sleep(Duration::from_millis(5));
        home.redraw();
    }
    home.redraw();
    home.quiet_about("hasn't done anything yet");
    home.quiet_about("Loading session…");
    assert!(home.shows("command-center-restart"));
}

/// One that was read already keeps what it said while its agent starts again.
#[gpui::test]
fn starting_again_keeps_what_was_read(cx: &mut TestAppContext) {
    let mut home = Home::with_quiet(cx, 1);
    home.target("command-center-target-2");
    home.click(LOAD);
    home.redraw();
    let new = home.arrives("Quiet 0");
    home.says("All tests pass");
    home.feed(new, [Incoming::Exited(Some(1))]);
    home.redraw();
    home.says("All tests pass");
    home.click("command-center-restart");
    home.redraw();
    assert_eq!(home.started.get(), 2);
    home.says("All tests pass");
    home.quiet_about("Loading session…");
}

/// S2: with no workspace there is nowhere for its tab, and it says so.
#[gpui::test]
fn without_a_workspace_it_says_why(cx: &mut TestAppContext) {
    let (mut home, _served, end) = Home::beside_a_box(cx);
    act(&home.workspace, &mut home.cx, |ws, _, _| {
        ws.spaces.clear();
        ws.current = 0;
    });
    home.chooses("far");
    home.click(LOAD);
    home.redraw();
    home.says("Open a workspace first");
    home.quiet_about("Your message");
    assert!(home.shows(LOAD), "to try again");
    assert!(home.asked_all(&end, "attach", 0).is_empty());
}

/// S3: the other session of a split tab isn't started with it, and loads on
/// its own.
#[gpui::test]
fn the_other_session_of_its_tab_loads_on_its_own(cx: &mut TestAppContext) {
    let mut home = Home::with_quiet(cx, 1);
    act(&home.workspace, &mut home.cx, |ws, _, cx| {
        let pane = |title: &str| {
            Box::new(PaneTree::Leaf(SavedPane {
                kind: super::super::super::PaneKind::Agent,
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
        let tab = ws.spaces[0].tabs.last_mut().unwrap();
        tab.state = super::super::super::TabState::Unbuilt(SavedTab {
            stamps: Default::default(),
            layout,
            pinned: false,
            focused: 0,
        });
        cx.notify();
    });
    home.chooses("Left");
    home.click(LOAD);
    home.redraw();
    assert_eq!(home.started.get(), 1);
    home.chooses("Right");
    home.says("Load it to read it here");
    home.quiet_about("hasn't done anything yet");
    home.click(LOAD);
    home.redraw();
    assert_eq!(home.started.get(), 2);
    home.says("Loading session…");
}
