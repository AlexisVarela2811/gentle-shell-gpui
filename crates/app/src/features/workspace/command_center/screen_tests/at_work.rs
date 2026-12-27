//! A session that takes a message says that it works on its card, in its
//! context and in the totals, until its turn is over.

use gentle_core::remote_machines::THIS_MACHINE;
use pi_rpc::remote::relay::{self, Activity, SessionInfo};

use super::super::super::all_sessions::tests::{listed, serve};
use super::super::super::{PaneKind, TabState};
use super::loading::asleep;
use super::*;
use crate::features::workspaces::{SavedPane, SavedTab};
use crate::shared::pane::{PaneTree, SplitAxis};

impl Home {
    /// Send `text` to tab 11's session, with its context in sight.
    fn sends_one(&mut self, text: &str) {
        self.types(text);
        self.keys("enter");
        self.redraw();
    }

    /// The card of the session called `name`.
    fn card(&mut self, name: &str) -> String {
        self.redraw();
        let start = format!("{name}, ");
        let mut cards = self.labels("command-center-card");
        cards.extend(self.labels("command-center-pill"));
        let card = cards.iter().find(|card| card.starts_with(&start));
        card.unwrap_or_else(|| panic!("no {name} in {cards:?}"))
            .clone()
    }

    /// On its card and in its context.
    #[track_caller]
    fn one_works(&mut self) {
        assert_eq!(self.card("One"), "One, working, A");
        self.says("\"working\"");
    }

    #[track_caller]
    fn one_is(&mut self, state: &str) {
        assert_eq!(self.card("One"), format!("One, {state}, A"));
        self.quiet_about("\"working\"");
    }
}

/// S5: from the message on, also while its agent prepares its turn, which
/// may take long, and until the turn ends, fails or is stopped.
#[gpui::test]
fn a_session_works_from_its_message_to_its_end(cx: &mut TestAppContext) {
    let mut home = Home::new(cx);
    home.target("command-center-target-0");
    home.one_is("idle");
    for (why, then) in [("stop", "idle"), ("error", "failed"), ("aborted", "idle")] {
        home.sends_one("go on");
        home.one_works();
        home.quiet_about("529 overloaded");
        // The totals have the place of what the last message did.
        home.click("command-center-see-all");
        home.redraw();
        home.says("1 working · 2 idle");
        home.chooses("One");
        home.feed(ONE, [event(json!({"type": "agent_start"}))]);
        home.one_works();
        let tool = json!({"type": "tool_execution_start", "toolCallId": "t",
            "toolName": "bash", "args": {"command": "cargo test"}});
        home.feed(ONE, [event(tool)]);
        home.one_works();
        home.turn(ONE, why);
        home.one_is(then);
        home.click("command-center-see-all");
        home.redraw();
        home.quiet_about("1 working");
        home.chooses("One");
    }
}

/// S5: one whose agent refuses the message, or stops before its turn, doesn't
/// go on working, and one that answers on its own soon doesn't either.
#[gpui::test]
fn a_message_with_no_turn_leaves_no_session_working(cx: &mut TestAppContext) {
    let mut home = Home::new(cx);
    home.answering(ONE, "refuse this");
    home.target("command-center-target-0");
    home.holds(ONE, true);
    home.sends_one("refuse this");
    home.one_works();
    home.holds(ONE, false);
    home.settles();
    home.one_is("idle");

    home.keys(SELECT_ALL);
    home.sends_one("/skills");
    home.settles();
    home.one_works();
    std::thread::sleep(Duration::from_millis(1600));
    let executor = home.cx.executor();
    executor.advance_clock(Duration::from_secs(1));
    home.cx.run_until_parked();
    home.one_is("idle");

    home.sends_one("exit");
    home.until("its agent stopped", |home| {
        home.agents[ONE].read_with(&home.cx, |agent, _| agent.stopped())
    });
    home.one_is("failed");
}

/// S5: the agent that woke for a message tells the conversation it resumed,
/// which may read otherwise than before. The message is still on its way.
#[gpui::test]
fn a_woken_session_works_on_its_message(cx: &mut TestAppContext) {
    let mut home = Home::new(cx);
    let snapshot = |text: &str| {
        event(json!({"type": pi_rpc::remote::SNAPSHOT,
            "messages": [{"role": "assistant", "content": [{"type": "text", "text": text}]},
                {"role": "user", "content": "thanks"}],
            "state": {"sessionId": "s1", "sessionName": "One", "isStreaming": false}}))
    };
    home.feed(ONE, [snapshot("All of it")]);
    home.target("command-center-target-0");
    home.sends_one("go on");
    home.one_works();
    home.feed(ONE, [snapshot("Compacted")]);
    home.one_works();
    home.turn(ONE, "stop");
    home.one_is("idle");
}

/// S5: the conversation that comes with the connection back may have the
/// message already, with its reply or its turn under way: it isn't in flight
/// any more, nor shown twice. The same words said before are another message.
#[gpui::test]
fn a_message_the_session_already_has_is_not_on_its_way(cx: &mut TestAppContext) {
    let user = |text: &str| json!({"role": "user", "content": text});
    let says =
        |text: &str| json!({"role": "assistant", "content": [{"type": "text", "text": text}]});
    let snapshot = |messages: &[Value], running: bool| {
        event(
            json!({"type": pi_rpc::remote::SNAPSHOT, "messages": messages,
            "state": {"sessionId": "s1", "sessionName": "One", "isStreaming": running}}),
        )
    };
    // Read otherwise than before, or the same with something of its tab after.
    for (first, noted) in [
        ("Compacted", false),
        ("All of it", false),
        ("All of it", true),
    ] {
        let what = format!("{first} {noted}");
        let mut sent_after = |messages: &[Value]| {
            let mut home = Home::new(cx);
            home.feed(ONE, [snapshot(messages, false)]);
            let agent = home.agents[ONE].clone();
            let notes = ["One thing", "Another", "And another"];
            for note in notes.into_iter().filter(|_| noted) {
                home.cx
                    .update(|_, cx| agent.update(cx, |agent, cx| agent.note(note.into(), cx)));
            }
            home.target("command-center-target-0");
            home.sends_one("go on");
            home.one_works();
            home
        };
        let mut home = sent_after(&[says("All of it"), user("go on")]);
        let before = [says(first), user("go on")];
        home.feed(ONE, [snapshot(&before, false)]);
        home.one_works();

        let mut home = sent_after(&[says("All of it"), user("go on")]);
        let under_way = [&before[..], &[user("go on")]].concat();
        home.feed(ONE, [snapshot(&under_way, true)]);
        home.one_works();
        home.at_tab(11);
        let shown = [home.shows("user-text-2"), home.shows("user-text-3")];
        assert_eq!(shown, [true, false], "{what}: once");
        home.back_home();
        let over = [&under_way[..], &[says("Done")]].concat();
        home.feed(ONE, [snapshot(&over, false)]);
        assert_eq!(home.card("One"), "One, idle, A", "{what}");

        // Its reply came with the connection.
        let mut home = sent_after(&[says("All of it"), user("thanks")]);
        let over = [says(first), user("thanks"), user("go on"), says("Done")];
        home.feed(ONE, [snapshot(&over, false)]);
        assert_eq!(home.card("One"), "One, idle, A", "{what}");
    }
}

/// S5: the session of a tab that doesn't follow it, for the other one of its
/// split is the one the user opened, says what its server lists.
#[gpui::test]
fn a_session_its_tab_does_not_follow_works(cx: &mut TestAppContext) {
    let mut home = Home::with_quiet(cx, 1);
    let list = |doing| {
        let info = |id, doing| listed(id, doing, Some("/srv/app"));
        vec![info("left", Activity::Idle), info("right", doing)]
    };
    let _served = serve(list(Activity::Idle), Vec::new(), &mut home.cx);
    act(&home.workspace, &mut home.cx, |ws, _, cx| {
        let pane = |title: &str, served: &str| {
            Box::new(PaneTree::Leaf(SavedPane {
                kind: PaneKind::Agent,
                cwd: std::env::temp_dir(),
                path: None,
                session: None,
                title: Some(title.into()),
                served: Some(served.into()),
            }))
        };
        let layout = PaneTree::Split {
            axis: SplitAxis::Horizontal,
            ratio: 0.5,
            first: pane("Left", "left"),
            second: pane("Right", "right"),
        };
        ws.spaces[0].tabs.last_mut().unwrap().state = TabState::Unbuilt(SavedTab {
            stamps: Default::default(),
            layout,
            pinned: false,
            focused: 0,
        });
        cx.notify();
    });
    home.unfold();
    home.chooses("Left");
    home.click("command-center-load");
    home.redraw();
    assert_eq!(home.started.get(), 1, "Left's alone");
    for (doing, says) in [
        (Activity::Working, "Right, working, A"),
        (Activity::Idle, "Right, idle, A"),
    ] {
        let _server = home.answers(THIS_MACHINE, None, &list(doing));
        assert_eq!(home.card("Right"), says);
    }
}

/// S5: so does one that was asleep when its machine came back, which left its
/// tab out, once somebody else wakes it. Out of reach, nothing is known.
#[gpui::test]
fn a_session_somebody_else_wakes_works(cx: &mut TestAppContext) {
    let (mut home, served, _end) = Home::beside_a_box(cx);
    let machine = served.1.fingerprint.clone();
    home.unfold();
    home.chooses("far");
    home.click("command-center-load");
    let end = home.answers(&machine, None, &[asleep("far")]);
    home.redraw();
    for (doing, says) in [
        (Activity::Working, "far, working, app"),
        (Activity::Idle, "far, not reachable, app"),
        (Activity::Working, "far, working, app"),
    ] {
        let info: SessionInfo = listed("far", doing, Some("/srv/app"));
        end.send(&relay::sessions(&[info])).unwrap();
        home.until(says, |home| home.card("far") == says);
    }
    assert!(home.asked_all(&end, "attach", 0).is_empty(), "read only");
    home.loses(&served);
    assert_eq!(home.card("far"), "far, not reachable, app");
}
