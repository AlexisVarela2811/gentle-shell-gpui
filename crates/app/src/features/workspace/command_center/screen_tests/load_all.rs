//! S5: one button loads every session that is left to load.

use pi_rpc::remote::relay::{self, Activity};

use super::super::super::all_sessions::tests::{listed, serve};
use super::super::super::{PaneKind, TabState};
use super::super::tests::change_saved;
use super::loading::{asleep, the_page_stays};
use super::*;
use crate::features::workspaces::{SavedPane, SavedTab};
use crate::shared::pane::{PaneTree, SplitAxis};

const ALL: &str = "command-center-map-load";

impl Home {
    /// What the button is called, when there is one.
    fn load_all(&mut self) -> Option<String> {
        self.redraw();
        let button = nodes(ALL, &mut self.cx).pop()?;
        Some(button["aria"]["label"].as_str().unwrap().to_owned())
    }

    /// The last tab, not built yet, has two sessions: "Left" and "Right".
    pub(super) fn splits_the_last(&mut self) {
        act(&self.workspace, &mut self.cx, |ws, _, cx| {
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
    }

    /// How many sessions have a tab that was built, and of those how many were
    /// asked to load.
    fn tabs_built(&self) -> (usize, usize) {
        self.workspace.read_with(&self.cx, |ws, cx| {
            let agents = ws.panes.values().filter_map(|pane| pane.session.as_ref());
            let started: Vec<_> = agents.map(|agent| agent.read(cx).started()).collect();
            let count = started.iter().filter(|started| **started).count();
            (started.len(), count)
        })
    }
}

/// The ones in a tab not built, both of a split one, the ones no tab has, here
/// and on another machine, and the ones asleep, folded: each one starts once.
/// Two presses before the screen draws again are one.
#[gpui::test]
fn each_one_loads_once(cx: &mut TestAppContext) {
    let mut home = Home::with_quiet(cx, 3);
    assert_eq!(home.load_all().unwrap(), "Load all (3)");
    home.splits_the_last();
    let mut here = home.sleeping(1);
    here.push(listed("loose", Activity::Idle, Some("/srv/app")));
    let there = vec![asleep("far"), listed("idle", Activity::Idle, None)];
    let _served = serve(here, there, &mut home.cx);
    assert_eq!(home.load_all().unwrap(), "Load all (7)");
    assert!(home.shows("command-center-fold-here"), "one is folded");
    assert_eq!(home.started.get(), 0);

    let position = home.bounds(ALL).center();
    home.cx.update(|window, cx| {
        let (button, modifiers) = (gpui_kit::MouseButton::Left, Modifiers::none());
        for _ in 0..2 {
            let down = gpui_kit::MouseDownEvent {
                button,
                position,
                modifiers,
                click_count: 1,
                first_mouse: false,
            };
            let up = gpui_kit::MouseUpEvent {
                button,
                position,
                modifiers,
                click_count: 1,
            };
            window.dispatch_event(gpui_kit::PlatformInput::MouseDown(down), cx);
            window.dispatch_event(gpui_kit::PlatformInput::MouseUp(up), cx);
        }
    });
    home.cx.run_until_parked();
    assert_eq!(home.load_all(), None, "none is left");
    assert_eq!(home.started.get(), 7);
    assert_eq!(home.tabs_built(), (10, 10), "with One, Two and Three");
    assert!(at_home(&home.workspace, &mut home.cx));
}

/// It counts neither the loaded ones, nor one that is loading, nor the ones
/// of a machine out of reach, and loads none of them.
#[gpui::test]
fn it_leaves_the_others_as_they_are(cx: &mut TestAppContext) {
    let mut home = Home::new(cx);
    assert_eq!(home.load_all(), None, "all of them are loaded");
    home.quiet(2);
    home.splits_the_last();
    let served = serve(Vec::new(), vec![asleep("far")], &mut home.cx);
    assert_eq!(home.load_all().unwrap(), "Load all (4)");
    home.chooses("Left");
    home.click("command-center-load");
    assert_eq!(home.started.get(), 1);
    assert_eq!(home.load_all().unwrap(), "Load all (3)");
    home.loses(&served);
    assert_eq!(home.load_all().unwrap(), "Load all (2)");
    let tabs = home.tabs();
    home.click(ALL);
    assert_eq!(home.load_all(), None);
    assert_eq!(home.started.get(), 3, "Quiet 0 and Right");
    assert_eq!(home.tabs(), tabs, "none for the one out of reach");
}

/// One whose folder is gone and one its machine refuses say why, each in its
/// context, and the other one loads. None of them is left to load.
#[gpui::test]
fn one_that_fails_does_not_stop_the_others(cx: &mut TestAppContext) {
    let (mut home, _served, end) = Home::beside_a_box(cx);
    home.quiet(1);
    act(&home.workspace, &mut home.cx, |ws, _, _| {
        change_saved(ws, 100, |pane| pane.cwd = "/nowhere/at/all".into())
    });
    assert_eq!(home.load_all().unwrap(), "Load all (3)");
    home.click(ALL);
    let attached = home.asked_all(&end, "attach", 2);
    let far = attached.iter().find(|ask| ask["session"] == "far").unwrap();
    assert!(attached.iter().any(|ask| ask["session"] == "other"));
    assert!(home.asked_all(&end, "attach", 0).is_empty(), "twice");
    end.send(&relay::error(far, "it broke there")).unwrap();
    let said = json!([{"role": "assistant",
        "content": [{"type": "text", "text": "All tests pass"}]}]);
    let state = json!({"sessionId": "s9"});
    end.send(&relay::snapshot("other", said, state, Vec::new()))
        .unwrap();

    home.chooses("other");
    home.comes_to_say("All tests pass");
    home.chooses("far");
    home.comes_to_say("it broke there");
    home.chooses("Quiet 0");
    home.says("/nowhere/at/all");
    assert_eq!(home.load_all(), None);
}

/// Left out when their machine came back, for they slept, they are left to
/// load again, though their tabs are built.
#[gpui::test]
fn the_ones_a_reconnection_left_out_load_again(cx: &mut TestAppContext) {
    let (mut home, served, end) = Home::beside_a_box(cx);
    home.click(ALL);
    assert_eq!(home.asked_all(&end, "attach", 2).len(), 2);
    let tabs = home.tabs();
    home.loses(&served);
    assert_eq!(home.load_all(), None);
    let there = [asleep("far"), asleep("other")];
    let end = home.answers(&served.1.fingerprint, None, &there);
    assert_eq!(home.load_all().unwrap(), "Load all (2)");
    home.click(ALL);
    assert_eq!(home.asked_all(&end, "attach", 2).len(), 2);
    assert_eq!(home.load_all(), None);
    assert_eq!(home.tabs(), tabs);
}

/// With no workspace there is nowhere for the tabs of the ones that have
/// none: it says so, and they are still to load.
#[gpui::test]
fn without_a_workspace_it_says_why(cx: &mut TestAppContext) {
    let (mut home, _served, end) = Home::beside_a_box(cx);
    act(&home.workspace, &mut home.cx, |ws, _, _| {
        ws.spaces.clear();
        ws.current = 0;
    });
    assert_eq!(home.load_all().unwrap(), "Load all (2)");
    home.click(ALL);
    home.redraw();
    home.says("Open a workspace first");
    assert_eq!(home.load_all().unwrap(), "Load all (2)");
    assert!(home.asked_all(&end, "attach", 0).is_empty());
}

/// Who is chosen, one that loads too, what is written and its cursor, what is
/// searched and the keyboard stay as they were.
#[gpui::test]
fn the_user_stays_where_they_were(cx: &mut TestAppContext) {
    let mut home = Home::with_quiet(cx, 1);
    let _served = serve(Vec::new(), vec![asleep("far")], &mut home.cx);
    home.redraw();
    assert_eq!(home.finds("Quiet 0").len(), 1);
    assert_eq!(home.load_all().unwrap(), "Load all (2)", "not only it");
    home.chooses("far");
    home.types("later");
    home.keys("left");
    home.redraw();
    let message = home.focused();
    home.click(ALL);
    assert_eq!(home.load_all(), None);
    assert_eq!(home.started.get(), 2);
    assert!(at_home(&home.workspace, &mut home.cx));
    assert_eq!(home.focused(), message);
    home.types("!");
    assert_eq!(
        (home.message(), home.talks_to()),
        ("late!r".into(), "far".into())
    );
    assert_eq!(home.labels("command-center-card").len(), 1, "the search");
}

/// Tab reaches it after the search. As it goes once pressed, the keyboard goes
/// back there.
#[gpui::test]
fn the_keyboard_presses_it(cx: &mut TestAppContext) {
    let mut home = Home::with_quiet(cx, 2);
    home.redraw();
    home.click("command-center-find");
    home.redraw();
    let search = home.focused();
    home.keys("tab");
    home.redraw();
    assert!(home.focused().contains(ALL), "{}", home.focused());
    home.keys("enter");
    assert_eq!(home.load_all(), None);
    assert_eq!(home.started.get(), 2);
    assert_eq!(home.focused(), search);
}

/// Whole in the header at any width and size of the interface: with its words
/// where there is room, else only its icon, called the same.
#[gpui::test]
fn it_fits_in_the_header(cx: &mut TestAppContext) {
    let mut home = Home::with_quiet(cx, 14);
    let mut named = Vec::new();
    for scale in [0.8, 1., 1.5] {
        // From the least the window has.
        for width in [720., 900., 1200., 1800.] {
            let what = format!("{width} px at {scale}");
            home.resized(width, 900., scale);
            let px = |at_100: f32| px(at_100 * scale);
            let [map, count, find, all, minimal] = [
                "command-center-map",
                "command-center-map-count",
                "command-center-find",
                ALL,
                "command-center-minimal",
            ]
            .map(|part| home.bounds(part));
            assert_eq!(home.load_all().unwrap(), "Load all (14)", "{what}");
            assert!(count.right() <= find.left(), "{what}: {count:?} {find:?}");
            assert!(find.right() <= all.left(), "{what}: {find:?} {all:?}");
            assert!(all.right() <= minimal.left(), "{what}: {all:?} {minimal:?}");
            assert!(minimal.right() <= map.right(), "{what}: {minimal:?}");
            assert!(find.size.width >= px(119.), "{what}: {find:?}");
            assert!((minimal.size.width - px(28.)).abs() < px(1.), "{what}");
            let words = all.size.width > px(29.);
            if words {
                assert!(all.size.width > px(90.), "{what}: cut, {all:?}");
                assert!((find.size.width - px(240.)).abs() < px(1.), "{what}");
                assert!(count.size.width > px(60.), "{what}: {count:?}");
            }
            named.push(words);
        }
    }
    assert!(named.contains(&true) && named.contains(&false), "{named:?}");
}

/// S5: nor does it move the page, with the chosen session among them.
#[gpui::test]
fn the_page_does_not_scroll_when_all_load(cx: &mut TestAppContext) {
    the_page_stays(ALL, cx);
}
