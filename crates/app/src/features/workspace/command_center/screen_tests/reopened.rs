//! S51: what is written and wasn't sent is there after the app closes and
//! opens again, for who it was for, and goes to nobody by itself.

use std::path::Path;

use gpui_kit::{AppContext as _, WindowOptions};
use pi_rpc::remote::relay::{self, Activity};

use super::super::super::all_sessions::tests::{listed, serve};
use super::super::super::view::tests::isolated;
use super::super::super::{PaneKind, SessionKey};
use super::refused::TOLD;
use super::*;

/// Runs the test in its own process, whose app folder is a temporary one.
macro_rules! in_its_own_app {
    ($name:literal) => {
        if isolated(concat!(
            "features::workspace::command_center::screen_tests::reopened::",
            $name
        )) {
            return;
        }
        crate::features::setup::mark_done();
    };
}

impl Home {
    /// [`Self::new`], saved as it changes, with no other app open that saves.
    fn saving(cx: &mut TestAppContext) -> Self {
        for window in cx.windows() {
            let _ = window.update(cx, |_, window, _| window.remove_window());
        }
        cx.run_until_parked();
        let mut home = Self::new(cx);
        act(&home.workspace, &mut home.cx, |ws, _, _| {
            ws.save_task = None
        });
        home
    }

    /// Time for what changed to be saved, and what the app's file says of the
    /// Command center.
    fn saved(&mut self) -> Value {
        self.cx.executor().advance_clock(Duration::from_secs(1));
        self.cx.run_until_parked();
        let file = crate::shared::data_dir::app().unwrap();
        let file = std::fs::read_to_string(file.join("workspaces.json")).unwrap();
        let mut file: Value = serde_json::from_str(&file).unwrap();
        file.get_mut("command_center")
            .map_or(Value::Null, Value::take)
    }

    /// The app closes, which saves, and opens again, in `folder` if any.
    fn reopens(mut self, folder: Option<&Path>) -> Self {
        act(&self.workspace, &mut self.cx, |ws, _, cx| ws.save_now(cx));
        self.agents.clear();
        self.started.set(0);
        let folder = folder.map(Path::to_owned);
        let opening = self.cx.update(|_, cx| {
            gpui_kit::open_window(WindowOptions::default(), cx, |window, cx| {
                cx.new(|cx| Workspace::new(folder, None, None, window, cx))
            })
        });
        let opened = self.cx.foreground_executor().block_test(opening);
        let (window, workspace) = opened.unwrap();
        self.cx.update(|window, _| window.remove_window());
        self.workspace = workspace;
        self.cx = VisualTestContext::from_window(window, &self.cx);
        self.cx.simulate_resize(size(px(1500.), px(1000.)));
        self.cx.update(|window, _| window.activate_window());
        self.cx.run_until_parked();
        // What is missing in the test's empty folders, asked over it.
        act(&self.workspace, &mut self.cx, |ws, window, cx| {
            if matches!(ws.overlay, Some((Overlay::Onboarding(_), _))) {
                ws.close_overlay(window, cx);
            }
        });
        self.redraw();
        self
    }

    /// Which tabs of each workspace are built.
    fn built(&self) -> Vec<Vec<bool>> {
        self.workspace.read_with(&self.cx, |ws, _| {
            let of = |tabs: &Vec<super::super::super::Tab>| {
                tabs.iter().map(|tab| tab.is_built()).collect()
            };
            ws.spaces.iter().map(|space| of(&space.tabs)).collect()
        })
    }
}

/// For a session, one of its subagents or a new one in another workspace: it
/// is there for the same one, told apart from another called the same. No
/// agent starts and no tab is built until it is sent, to that one.
#[gpui::test]
fn what_is_written_is_kept_with_its_recipient(cx: &mut TestAppContext) {
    in_its_own_app!("what_is_written_is_kept_with_its_recipient");
    let mut home = Home::saving(cx);
    // Two sessions called the same.
    let two = home.agents[TWO].clone();
    home.cx
        .update(|_, cx| two.update(cx, |two, cx| two.set_restored_title(Some("One".into()), cx)));
    home.redraw();
    home.target("command-center-target-1");
    home.types("go on\nñ 🌹");
    let mut home = home.reopens(None);
    assert_eq!(home.message(), "go on\nñ 🌹");
    assert!(home.talks_to().starts_with("One"), "{}", home.talks_to());
    home.nothing_opened();
    home.keys("enter");
    assert_eq!(home.built(), [vec![false, true], vec![false]]);
    assert_eq!((home.started.get(), home.message()), (1, String::new()));

    let mut home = Home::saving(cx);
    home.subagents(ONE, &[("a", "Look around", "running")]);
    home.click("command-center-agent-0-0");
    home.redraw();
    home.types("look twice");
    let to = home.talks_to();
    assert!(to.contains("One ↳ Explore"), "{to}");
    let mut home = home.reopens(None);
    assert_eq!((home.message(), home.talks_to()), ("look twice".into(), to));
    home.nothing_opened();

    let mut home = Home::saving(cx);
    home.types("fix the build");
    home.target("command-center-target-new-1");
    home.redraw();
    let mut home = home.reopens(None);
    assert_eq!(
        (home.message(), home.talks_to()),
        ("fix the build".into(), "New session in B".into())
    );
    home.nothing_opened();
}

/// What is still being dictated isn't written yet: only the user's own words
/// are kept, and all of it once it was heard.
#[gpui::test]
fn what_is_being_dictated_is_not_kept(cx: &mut TestAppContext) {
    in_its_own_app!("what_is_being_dictated_is_not_kept");
    let mut home = Home::saving(cx);
    home.offers_voice(ONE, true);
    home.types("note: ");
    home.records(ONE, 3);
    home.partial(ONE, 4, "hello wor");
    assert_eq!(home.message(), "note: hello wor");
    let saved = home.saved().to_string();
    assert!(saved.contains(r#""note: ""#), "{saved}");
    home.click("voice-button");
    home.takes_voice(ONE, "voice_stop");
    home.whole(ONE, 5, "hello world");
    let saved = home.saved().to_string();
    assert!(saved.contains(r#""note: hello world""#), "{saved}");
}

/// One its agent refused is kept, in the field or, with something else
/// written there, in its own line with the reason: for the session that
/// refused it, also one it was the first message of.
#[gpui::test]
fn a_refused_message_is_kept(cx: &mut TestAppContext) {
    in_its_own_app!("a_refused_message_is_kept");
    let mut home = Home::saving(cx);
    home.types("fix the build");
    home.keys("enter");
    let new = home.newest();
    home.answering(new, "fix the build");
    home.comes_to_say(TOLD);
    let mut home = home.reopens(None);
    assert_eq!(home.message(), "fix the build");
    home.nothing_opened();
    home.keys("enter");
    assert_eq!(home.built(), [vec![false, false, true], vec![false]]);
    assert_eq!(home.message(), "");

    let mut home = Home::saving(cx);
    home.answering(TWO, "go on");
    home.holds(TWO, true);
    home.target("command-center-target-1");
    home.types("go on");
    home.keys("enter");
    home.target("command-center-target-0");
    home.types("something else");
    home.holds(TWO, false);
    home.comes_to_say(&format!("Two: {TOLD} go on"));
    let mut home = home.reopens(None);
    assert_eq!(
        (home.message(), home.talks_to()),
        ("something else".into(), "One".into())
    );
    home.says(&format!("Two: {TOLD} go on"));
    home.nothing_opened();
    home.keys(SELECT_ALL);
    home.keys("backspace");
    home.click("command-center-put-back");
    home.redraw();
    assert_eq!(
        (home.message(), home.talks_to()),
        ("go on".into(), "Two".into())
    );
    home.nothing_opened();
}

/// Sent or emptied, nothing is kept. Neither is a message its agent has and
/// didn't answer when the app closes: it may have arrived.
#[gpui::test]
fn what_was_sent_or_emptied_is_not_kept(cx: &mut TestAppContext) {
    in_its_own_app!("what_was_sent_or_emptied_is_not_kept");
    for how in ["sent", "emptied", "on its way"] {
        let mut home = Home::saving(cx);
        home.answering(ONE, "nothing at all");
        if how == "on its way" {
            home.holds(ONE, true);
        }
        home.target("command-center-target-0");
        home.types("go on");
        assert!(home.saved().to_string().contains("go on"), "{how}");
        if how == "emptied" {
            home.keys(SELECT_ALL);
            home.keys("backspace");
        } else {
            home.keys("enter");
            match how {
                "sent" => home.settles(),
                _ => home.has_read(ONE, "go on"),
            }
        }
        assert_eq!(home.saved(), Value::Null, "{how}");
        let mut home = home.reopens(None);
        assert_eq!(home.message(), "", "{how}");
        home.quiet_about("go on");
        home.nothing_opened();
    }
}

/// Its session closed, or its tab went on to another conversation: the text
/// stays, sent it goes to nobody, and it is still there the next time.
#[gpui::test]
fn with_its_recipient_gone_it_goes_to_nobody(cx: &mut TestAppContext) {
    in_its_own_app!("with_its_recipient_gone_it_goes_to_nobody");
    for closed in [true, false] {
        let mut home = Home::saving(cx);
        home.attached(ONE, "one", "One", false);
        home.target("command-center-target-0");
        home.types("go on");
        if closed {
            home.agents.remove(ONE);
            act(&home.workspace, &mut home.cx, |ws, window, cx| {
                ws.close_tab_now(0, window, cx);
                ws.show_command_center(window, cx);
            });
        } else {
            home.attached(ONE, "other", "Other", false);
        }
        let tabs = home.tabs();
        let mut home = home.reopens(None);
        for _ in 0..2 {
            assert_eq!(
                (home.message(), home.talks_to()),
                ("go on".into(), "One".into())
            );
            home.keys("enter");
            home.redraw();
            home.says("This session closed.");
            assert_eq!((home.message(), home.tabs()), ("go on".into(), tabs));
            home.nothing_opened();
            home = home.reopens(None);
        }
    }
}

/// A session of another machine, with a tab here or without one, waits for
/// that machine: until it is connected nobody gets the text, and then it does.
#[gpui::test]
fn one_on_another_machine_waits_for_it(cx: &mut TestAppContext) {
    in_its_own_app!("one_on_another_machine_waits_for_it");
    for in_a_tab in [false, true] {
        let mut home = Home::saving(cx);
        let far = || listed("far", Activity::Idle, Some("/srv/app"));
        let served = serve(Vec::new(), vec![far()], &mut home.cx);
        let machine = served.1.fingerprint.clone();
        if in_a_tab {
            let key = SessionKey::Detached {
                machine: machine.clone(),
                session: "far".into(),
            };
            super::super::super::all_sessions::tests::opened(&key, &home.workspace, &mut home.cx);
        }
        home.redraw();
        // A tab's is listed with its workspace's.
        home.target(match in_a_tab {
            true => "command-center-target-2",
            false => "command-center-target-3",
        });
        assert_eq!(home.talks_to(), "far");
        home.types("go on");
        home.saved();
        // As a launch finds it: known, not connected, nothing listed yet.
        let _served = serve(Vec::new(), Vec::new(), &mut home.cx);
        home.drops(&machine);
        let mut home = home.reopens(None);
        let tabs = home.tabs();
        home.keys("enter");
        home.redraw();
        home.says("Its machine is out of reach. Your message is still here.");
        assert_eq!(
            (home.message(), home.talks_to()),
            ("go on".into(), "far".into())
        );
        home.nothing_opened();
        assert!(home.saved().to_string().contains("go on"));

        let _end = home.answers(&machine, None, &[far()]);
        assert_eq!(
            (home.message(), home.talks_to()),
            ("go on".into(), "far".into())
        );
        home.nothing_opened();
        home.keys("enter");
        assert_eq!((home.tabs(), home.message()), (tabs + 1, String::new()));
        let there = home.workspace.read_with(&home.cx, |ws, cx| {
            assert_eq!(ws.panes.len(), 1, "only its tab");
            let pane = ws.panes.values().next().unwrap();
            assert!(pane.item.kind == PaneKind::Agent);
            let agent = pane.session.as_ref().unwrap().read(cx);
            let at = agent.remote_session().unwrap();
            (at.machine.clone(), at.session.clone())
        });
        assert_eq!(there, (machine, "far".into()));
    }

    // The same for a new session there.
    let mut home = Home::saving(cx);
    let served = serve(Vec::new(), Vec::new(), &mut home.cx);
    home.redraw();
    home.types("fix the build");
    home.target("command-center-target-new-on-0");
    home.redraw();
    let to = home.talks_to();
    assert_eq!(to, "New session on box, in a folder you choose");
    home.drops(&served.1.fingerprint);
    let mut home = home.reopens(None);
    home.keys("enter");
    home.redraw();
    home.says("Its machine is out of reach. Your message is still here.");
    assert_eq!(
        (home.message(), home.talks_to()),
        ("fix the build".into(), to)
    );
    home.nothing_opened();
}

/// A message that waits for its session to start on another machine is the
/// user's until that one has it: closed meanwhile, the app has it again, to be
/// sent by the user or not. What was written since for another session, with
/// the same words, is kept as that one's.
#[gpui::test]
fn one_that_waits_for_its_session_to_start_is_kept(cx: &mut TestAppContext) {
    in_its_own_app!("one_that_waits_for_its_session_to_start_is_kept");
    let on_box = "New session on box, in a folder you choose";
    let mut home = Home::saving(cx);
    let served = serve(Vec::new(), Vec::new(), &mut home.cx);
    let machine = served.1.fingerprint.clone();
    let end = home.answers(&machine, None, &[]);
    let open = home.sends_there(&end, "deploy");
    assert!(home.saved().to_string().contains("deploy"));
    home.target("command-center-target-0");
    home.keys(SELECT_ALL);
    home.types("deploy");
    let kept = home.saved().to_string();
    assert_eq!(kept.matches("deploy").count(), 2, "{kept}");

    let mut home = home.reopens(None);
    home.nothing_opened();
    assert!(home.asked_all(&end, "open", 0).is_empty(), "sent by itself");
    assert_eq!(
        (home.message(), home.talks_to()),
        ("deploy".into(), "One".into())
    );
    home.says("before it said whether the session started");
    home.keys(SELECT_ALL);
    home.keys("backspace");
    home.click("command-center-put-back");
    home.redraw();
    assert_eq!(
        (home.message(), home.talks_to()),
        ("deploy".into(), on_box.into())
    );
    home.nothing_opened();
    drop(open);

    // Given to its session, it isn't any more: it may have arrived.
    let mut home = Home::saving(cx);
    let served = serve(Vec::new(), Vec::new(), &mut home.cx);
    let end = home.answers(&served.1.fingerprint, None, &[]);
    let open = home.sends_there(&end, "deploy");
    assert!(home.saved().to_string().contains("deploy"));
    let new = listed("new", Activity::Idle, Some("/srv/app"));
    end.send(&relay::sessions(&[new])).unwrap();
    end.send(&relay::opened(open["id"].as_str().unwrap(), "new"))
        .unwrap();
    home.comes_to_say("Sent to a new session on box");
    assert_eq!(home.saved(), Value::Null);
}

/// Opened in a folder, the app shows a tab and not the Command center: the
/// text is kept meanwhile, and follows its session if that is the tab.
#[gpui::test]
fn it_is_kept_while_the_command_center_does_not_show(cx: &mut TestAppContext) {
    in_its_own_app!("it_is_kept_while_the_command_center_does_not_show");
    let folder = crate::TestDir::new();
    let mut home = Home::saving(cx);
    act(&home.workspace, &mut home.cx, |ws, _, _| {
        ws.spaces[1].root = folder.0.clone()
    });
    home.target("command-center-target-2");
    home.types("go on");
    let mut home = home.reopens(Some(&folder.0));
    assert!(!at_home(&home.workspace, &mut home.cx));
    assert_eq!(home.built(), [vec![false, false], vec![true]]);
    let mut home = home.reopens(Some(&folder.0));
    home.back_home();
    assert_eq!(
        (home.message(), home.talks_to()),
        ("go on".into(), "Three".into())
    );
}
