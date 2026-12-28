//! S9: the button that starts a new session, in sight. It asks where, and the
//! message is what creates it.

use super::there::ON_BOX;
use super::*;
use crate::shared::language;

pub(super) const NEW: &str = "command-center-new";
pub(super) const HERE: &str = "command-center-target-new";
pub(super) const IN_B: &str = "command-center-target-new-1";

impl Home {
    /// Open the button's menu.
    pub(super) fn new_session(&mut self) {
        self.click(NEW);
        self.redraw();
    }
}

/// With a single place it asks too, for another one can be opened from there.
/// Until it is chosen the session talked to stays; then what was written stays,
/// and the keyboard is after it. Nothing is created until the message is sent.
#[gpui::test]
fn a_single_place_is_asked_too(cx: &mut TestAppContext) {
    let mut home = Home::new(cx);
    act(&home.workspace, &mut home.cx, |ws, _, cx| {
        ws.spaces.truncate(1);
        cx.notify();
    });
    home.target("command-center-target-0");
    home.types("fix");
    home.says("Write to “One”");
    home.new_session();
    assert!(home.shows(HERE) && !home.shows(IN_B));
    assert_eq!(home.talks_to(), "One");
    home.click(HERE);
    home.redraw();
    assert_eq!(home.talks_to(), "New session in A");
    home.says("New session in A: write its first message");
    home.types(" the build");
    assert_eq!(home.message(), "fix the build");
    assert_eq!((home.tabs(), home.started.get()), (2, 0), "nothing created");
    assert!(home.sent(ONE, 0).is_empty());
    home.keys("enter");
    assert!(at_home(&home.workspace, &mut home.cx));
    assert_eq!((home.tabs(), home.started.get()), (3, 1));
    home.says("Sent to a new session in A");
}

/// With several it asks which one, and only that: the shown workspace first,
/// the others, and the machines in reach. The one chosen gets the message.
#[gpui::test]
fn it_offers_only_the_places_for_a_new_one(cx: &mut TestAppContext) {
    let (mut home, served, end) = Home::with_box(cx);
    let tabs = home.tabs();
    home.target("command-center-target-0");
    home.types("fix");
    home.new_session();
    let tops = [HERE, IN_B, ON_BOX].map(|place| home.bounds(place).top());
    assert!(tops.is_sorted(), "{tops:?}");
    home.says("New session in B");
    assert!(!home.shows("command-center-target-0"), "no session");
    home.click(ON_BOX);
    home.redraw();
    assert_eq!(
        home.talks_to(),
        "New session on box, in a folder you choose"
    );
    home.says("New session on box: write its first message");
    home.types(" the build");
    assert_eq!(home.message(), "fix the build");
    assert_eq!(home.tabs(), tabs);
    assert!(home.asked_all(&end, "open", 0).is_empty(), "nothing starts");

    home.new_session();
    home.click(IN_B);
    home.redraw();
    assert_eq!(home.talks_to(), "New session in B");
    home.loses(&served);
    home.new_session();
    assert!(home.shows(IN_B) && !home.shows(ON_BOX), "out of reach");
    home.click(HERE);
    home.redraw();
    assert_eq!(home.talks_to(), "New session in A");
    assert_eq!(home.message(), "fix the build");

    // The other one shown, it is the first.
    act(&home.workspace, &mut home.cx, |ws, window, cx| {
        ws.go_to_workspace(2, window, cx);
        ws.show_command_center(window, cx);
    });
    home.new_session();
    let (shown, other) = (
        home.bounds(HERE),
        home.bounds("command-center-target-new-0"),
    );
    assert!(shown.top() < other.top());
    home.click(HERE);
    home.redraw();
    assert_eq!(home.talks_to(), "New session in B");
    assert_eq!(home.tabs(), tabs);
}

/// By the keyboard: Tab reaches it after Send, a screen reader finds it by its
/// name, and once the place is chosen the keyboard is in the message.
#[gpui::test]
fn the_keyboard_starts_a_new_session(cx: &mut TestAppContext) {
    let mut home = Home::new(cx);
    home.target("command-center-target-0");
    home.types("fix");
    let label = nodes(NEW, &mut home.cx)[0]["aria"]["label"].clone();
    assert_eq!(label, "New session");
    home.keys("tab tab tab tab enter");
    home.redraw();
    assert!(home.shows(IN_B));
    home.keys("down down enter");
    home.redraw();
    assert_eq!(home.talks_to(), "New session in B");
    home.types(" the build");
    assert_eq!(home.message(), "fix the build");
    assert_eq!((home.tabs(), home.started.get()), (3, 0));
    home.keys("enter");
    home.says("Sent to a new session in B");
}

/// In one column the box it leads to is in sight, wherever the page was when
/// the user went to the session they leave.
#[gpui::test]
fn the_message_is_in_sight(cx: &mut TestAppContext) {
    let mut home = Home::with_quiet(cx, 30);
    home.all_ask(confirm);
    home.resized(900., 600., 1.);
    home.unfold();
    home.wheel("command-center-panel", -300.);
    let screen = home.bounds("command-center");
    let at = |home: &mut Home| home.bounds("command-center-message").top();
    assert!(at(&mut home) < screen.top(), "out of sight");
    home.click("command-center-row-3");
    home.redraw();
    assert!(at(&mut home) > screen.top());
    home.new_session();
    home.click(HERE);
    home.redraw();
    assert_eq!(home.talks_to(), "New session in A");
    assert!(at(&mut home) > screen.top());
}

/// It keeps its place whole at any width and interface size, over the sessions
/// and beside what the line under the message says, or over it with no room.
#[gpui::test]
fn it_is_always_whole(cx: &mut TestAppContext) {
    let mut home = Home::with_quiet(cx, 3);
    home.offers_voice(ONE, true);
    home.ask(ONE, "o", select(&["Here"]));
    home.works(TWO);
    home.redraw();
    let target = home.bounds("command-center-target");
    assert!(target.size.width < px(300.), "as wide as its name");
    act(&home.workspace, &mut home.cx, |ws, _, cx| {
        ws.spaces[0].name = "a workspace with quite a long name, longer than its room".into();
        cx.notify();
    });
    home.cx.update(|_, cx| language::use_for_test("es", cx));
    for (width, scale) in [
        (1440., 1.),
        (1440., 1.5),
        (760., 1.),
        (760., 1.5),
        (500., 1.5),
    ] {
        home.resized(width, 900., scale);
        let what = format!("{width} px at {scale}");
        let screen = home.bounds("command-center");
        let new = home.bounds(NEW);
        for part in [
            NEW,
            "command-center-send",
            "voice-button",
            "command-center-target",
        ] {
            let at = home.bounds(part);
            let fits = at.left() >= screen.left() && at.right() <= screen.right();
            assert!(fits, "{what}: {part} {at:?} in {screen:?}");
            assert!(at.size.width > px(20. * scale), "{what}: {part}");
        }
        let target = home.bounds("command-center-target");
        assert!(
            target.right() <= home.bounds("voice-button").left(),
            "{what}"
        );
        assert!(new.top() >= home.bounds("command-center-send").bottom());
        assert!(new.bottom() <= home.bounds("command-center-map").top());
        let totals = home.bounds("command-center-totals");
        let beside = new.right() <= totals.left();
        assert_eq!(beside, width > 500., "{what}");
        assert!(beside || new.bottom() <= totals.top(), "{what}");
        assert!(totals.right() <= screen.right(), "{what}");
    }
}
