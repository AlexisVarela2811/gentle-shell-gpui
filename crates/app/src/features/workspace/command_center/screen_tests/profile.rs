//! S2: the model profile of the chosen session, from its panel, with the
//! picker its own composer has. What the picker lists and how it answers are
//! tested over the composer (`session/view_tests/profile_switch.rs`).

use super::super::super::view::tests::isolated;
use super::traffic::FAR;
use super::*;
use crate::features::browser::popovers_open;
use crate::features::session::view_tests::profile_switch::{
    Shell, applied, applies, asked, status,
};
use crate::features::session::view_tests::remote_profiles::Played;

const PROFILE: &str = "command-center-profile";
const PICKER: &str = "profile-switch";
const HERE: &str = "command-center-target-0";
const OTHER: &str = "command-center-target-1";

/// Runs the test in its own process: a session of this computer reads its
/// agents' files from temporary homes there.
macro_rules! in_its_own_home {
    ($name:literal) => {
        if isolated(concat!(
            "features::workspace::command_center::screen_tests::profile::",
            $name
        )) {
            return;
        }
    };
}

impl Home {
    /// `n`'s Gentle Shell is `shell`, which told the profile it uses.
    fn runs(&mut self, n: usize, shell: &Shell) -> Played {
        let agent = self.agents[n].clone();
        let mut played = Played::attach(&agent, &mut self.cx);
        let told = agent.clone();
        played.play(
            &agent,
            &mut self.cx,
            &|message: &Value| shell.answer(message),
            |_, cx| told.read_with(cx, |agent, _| agent.profile_in_use().is_some()),
        );
        self.redraw();
        played
    }

    /// Until `done`, with `n`'s Gentle Shell answering.
    fn plays(
        &mut self,
        n: usize,
        (played, shell): (&mut Played, &Shell),
        done: impl Fn(&Played, &mut VisualTestContext) -> bool,
    ) {
        let agent = self.agents[n].clone();
        let answer = |message: &Value| shell.answer(message);
        played.play(&agent, &mut self.cx, &answer, done);
        self.redraw();
    }

    /// The picker of the chosen session, `n`, opened from its panel, with its
    /// list read.
    fn opens_picker(&mut self, n: usize, played: &mut Played, shell: &Shell) {
        let before = played.sent.len();
        self.click(PROFILE);
        self.reads_picker(n, played, shell, before);
    }

    /// The same once it was asked to open, with `before` messages sent.
    fn reads_picker(&mut self, n: usize, played: &mut Played, shell: &Shell, before: usize) {
        self.redraw();
        self.plays(n, (played, shell), |played, _| {
            asked(&played.sent[before..], "get_config") == 6
        });
        assert!(self.shows(PICKER));
        assert!(self.covers_pages());
    }

    /// The chosen session, `n`, was asked to use no profile: what its picker
    /// asks to open comes after anything sent before.
    #[track_caller]
    fn applies_none(&mut self, n: usize, played: &mut Played, shell: &Shell) {
        self.opens_picker(n, played, shell);
        assert!(applies(played).is_empty());
        self.keys("escape");
        self.picked();
    }

    /// Whether the web pages step aside for what is open.
    fn covers_pages(&mut self) -> bool {
        self.cx.update(|_, cx| popovers_open(cx))
    }

    /// The picker is closed, and the Command center as it was.
    #[track_caller]
    fn picked(&mut self) {
        self.redraw();
        assert!(!self.shows(PICKER));
        assert!(!self.covers_pages());
        assert!(at_home(&self.workspace, &mut self.cx));
    }

    /// What the button is called.
    #[track_caller]
    fn profile(&mut self) -> String {
        let nodes = nodes(PROFILE, &mut self.cx);
        assert_eq!(nodes.len(), 1, "one button");
        nodes[0]["aria"]["label"].as_str().unwrap().to_owned()
    }
}

/// S2a, S2d: the button is called as the profile in use, beside Open session,
/// and what is chosen is for that session only, by the same path as its
/// composer's. What is typed there finds a profile and isn't written in the
/// message, which stays, with the keyboard back on it. The session's own
/// picker stays closed behind.
#[gpui::test]
fn a_profile_chosen_is_of_that_session_only(cx: &mut TestAppContext) {
    in_its_own_home!("a_profile_chosen_is_of_that_session_only");
    let mut home = Home::new(cx);
    let (one, two) = (Shell::applying(applied), Shell::applying(applied));
    let mut played = home.runs(ONE, &one);
    let mut other = home.runs(TWO, &two);
    home.target(HERE);
    assert_eq!(home.profile(), "daily");
    home.says("Profile: daily, inherited");
    let (open, button) = (home.bounds("command-center-open"), home.bounds(PROFILE));
    assert_eq!(open.top(), button.top());
    assert!(button.left() > open.right());
    home.types("later");

    home.opens_picker(ONE, &mut played, &one);
    home.types("low");
    assert_eq!(home.message(), "later");
    *one.binding.borrow_mut() = ("explicit", "quick");
    home.keys("enter");
    let agent = home.agents[ONE].clone();
    home.plays(ONE, (&mut played, &one), |_, cx| {
        agent.read_with(cx, |agent, _| agent.profile_in_use() == Some("quick"))
    });
    home.picked();
    assert_eq!(home.profile(), "quick");
    assert_eq!(
        applies(&played),
        [json!({"profile": "quick", "mode": "session"})]
    );
    home.types("!");
    assert_eq!(home.message(), "later!");

    home.target(OTHER);
    assert_eq!(home.profile(), "daily");
    home.applies_none(TWO, &mut other, &two);
    home.at_tab(11);
    assert!(home.shows("profile-chip"));
    assert!(!home.shows(PICKER), "its own stays closed");
}

/// S2a: a session of another machine shows and uses that machine's.
#[gpui::test]
fn a_session_there_shows_its_machines_profiles(cx: &mut TestAppContext) {
    in_its_own_home!("a_session_there_shows_its_machines_profiles");
    let (mut home, _served) = Home::apart(cx);
    let shell = Shell::applying(applied);
    let mut played = home.runs(FAR, &shell);
    home.target("command-center-target-2");
    assert!(home.talks_to().starts_with("far"), "{}", home.talks_to());
    assert_eq!(home.profile(), "daily");
    home.opens_picker(FAR, &mut played, &shell);
    let rows = nodes("profile-switch-row", &mut home.cx);
    assert_eq!(rows.len(), 3);
    home.says("on box");
    home.keys("down enter");
    home.plays(FAR, (&mut played, &shell), |played, _| {
        applies(played).len() == 1
    });
    assert_eq!(
        applies(&played),
        [json!({"profile": "steady", "mode": "session"})]
    );
    home.picked();
}

/// S2b: only where the session's own composer offers it: not on one that isn't
/// loaded, one whose Gentle Shell tells no profile, or a subagent.
#[gpui::test]
fn it_shows_only_where_the_composer_offers_it(cx: &mut TestAppContext) {
    in_its_own_home!("it_shows_only_where_the_composer_offers_it");
    let mut home = Home::with_quiet(cx, 1);
    let shell = Shell::applying(applied);
    let _played = home.runs(ONE, &shell);
    home.subagents(ONE, &[("a", "Look around", "running")]);
    home.target(HERE);
    assert!(home.shows(PROFILE));
    home.click("command-center-agent-0-0");
    home.redraw();
    assert!(home.shows("command-center-open-agents"));
    assert!(!home.shows(PROFILE), "a subagent");
    home.target(OTHER);
    assert!(home.shows("command-center-open"));
    assert!(!home.shows(PROFILE), "not supported");
    home.target("command-center-target-2");
    assert!(home.shows("command-center-load"));
    assert!(!home.shows(PROFILE), "not loaded");
}

/// S2c: Esc and a click outside close it and change nothing: the session stays
/// chosen, and the keyboard goes back to where it was, be it the message or
/// the button.
#[gpui::test]
fn esc_and_a_click_outside_change_nothing(cx: &mut TestAppContext) {
    in_its_own_home!("esc_and_a_click_outside_change_nothing");
    let mut home = Home::new(cx);
    let shell = Shell::applying(applied);
    let mut played = home.runs(ONE, &shell);
    home.target(HERE);
    home.types("later");
    for (outside, message) in [(false, "later!"), (true, "later!!")] {
        home.opens_picker(ONE, &mut played, &shell);
        match outside {
            true => home.click("command-center-title"),
            false => home.keys("escape"),
        }
        home.picked();
        assert!(home.shows(PROFILE), "it is still the chosen one");
        home.types("!");
        assert_eq!(home.message(), message);
    }

    for _ in 0..40 {
        if home.focused().contains(PROFILE) {
            break;
        }
        home.keys("tab");
        home.redraw();
    }
    assert!(home.focused().contains(PROFILE), "Tab reaches it");
    let before = played.sent.len();
    home.keys("enter");
    home.reads_picker(ONE, &mut played, &shell, before);
    home.keys("escape");
    home.picked();
    assert!(home.focused().contains(PROFILE), "{}", home.focused());
    home.applies_none(ONE, &mut played, &shell);
}

/// S2c: with another session chosen, the chosen one left, or the Command
/// center left, it is closed, also once the user is back.
#[gpui::test]
fn it_closes_with_its_session(cx: &mut TestAppContext) {
    in_its_own_home!("it_closes_with_its_session");
    let mut home = Home::new(cx);
    let shell = Shell::applying(applied);
    let mut played = home.runs(ONE, &shell);
    let _other = home.runs(TWO, &shell);
    home.titled(TWO, "Two");
    home.target(HERE);
    home.opens_picker(ONE, &mut played, &shell);
    home.click("command-center-card-1");
    home.picked();
    assert!(home.talks_to().starts_with("Two"), "{}", home.talks_to());

    // Also with the window behind, as when a notification opens a tab.
    for behind in [false, true] {
        home.cx.update(|window, _| window.activate_window());
        home.target(HERE);
        home.opens_picker(ONE, &mut played, &shell);
        if behind {
            home.cx.deactivate_window();
        }
        act(&home.workspace, &mut home.cx, |ws, window, cx| {
            let (view, _) = ws.command_center.as_ref().unwrap();
            view.update(cx, |view, cx| view.later(window, cx))
        });
        home.picked();

        home.cx.update(|window, _| window.activate_window());
        home.target(HERE);
        home.picked();
        home.opens_picker(ONE, &mut played, &shell);
        if behind {
            home.cx.deactivate_window();
        }
        home.at_tab(12);
        assert!(!home.shows(PICKER) && !home.covers_pages());
        home.back_home();
        home.picked();
        assert!(home.shows(PROFILE), "behind: {behind}");
    }
    home.cx.update(|window, _| window.activate_window());
    home.applies_none(ONE, &mut played, &shell);
}

/// S2a, S2d: a refusal says why in the picker, which stays, and the profile is
/// the one it was.
#[gpui::test]
fn a_refusal_stays_in_the_picker(cx: &mut TestAppContext) {
    in_its_own_home!("a_refusal_stays_in_the_picker");
    let mut home = Home::new(cx);
    let shell = Shell::applying(|_| {
        Err(json!({"code": "profile_apply_busy", "message": "another apply is running"}))
    });
    let mut played = home.runs(ONE, &shell);
    home.target(HERE);
    home.opens_picker(ONE, &mut played, &shell);
    home.keys("down enter");
    home.plays(ONE, (&mut played, &shell), |_, cx| {
        status(cx).is_some_and(|said| said.contains("was not applied"))
    });
    assert_eq!(applies(&played).len(), 1, "never retried");
    assert!(home.shows(PICKER));
    assert_eq!(home.profile(), "daily");
    assert!(at_home(&home.workspace, &mut home.cx));
}

/// S2d: only the picker's way to the library leaves the Command center, with
/// what was written still there.
#[gpui::test]
fn the_library_is_the_only_way_out(cx: &mut TestAppContext) {
    in_its_own_home!("the_library_is_the_only_way_out");
    let mut home = Home::new(cx);
    let shell = Shell::applying(applied);
    let mut played = home.runs(ONE, &shell);
    home.target(HERE);
    home.types("later");
    home.opens_picker(ONE, &mut played, &shell);
    home.click("profile-switch-all");
    home.redraw();
    assert!(!home.shows(PICKER) && !home.covers_pages());
    home.workspace.read_with(&home.cx, |ws, _| {
        assert!(ws.home.is_none());
        assert!(matches!(ws.overlay, Some((Overlay::Profiles(_), _))));
    });
    act(&home.workspace, &mut home.cx, |ws, window, cx| {
        ws.close_overlay(window, cx)
    });
    home.back_home();
    home.picked();
    assert_eq!(home.message(), "later");
}

/// S4: with a name longer than the panel, it stays whole inside it, at narrow
/// widths and at 150 %.
#[gpui::test]
fn a_long_name_stays_in_the_panel(cx: &mut TestAppContext) {
    in_its_own_home!("a_long_name_stays_in_the_panel");
    const LONG: &str = "a-profile-with-a-name-long-enough-to-need-all-the-room-there-is-and-more";
    let mut home = Home::new(cx);
    let shell = Shell::applying(applied);
    *shell.binding.borrow_mut() = ("explicit", LONG);
    let _played = home.runs(ONE, &shell);
    home.target(HERE);
    assert_eq!(home.profile(), LONG);
    for (width, scale) in [(1500., 1.), (1500., 1.5), (420., 1.), (420., 1.5)] {
        home.resized(width, 1000., scale);
        let (head, button) = (home.bounds("command-center-head"), home.bounds(PROFILE));
        let fits = button.left() >= head.left() && button.right() <= head.right() + px(0.5);
        assert!(fits, "{width} at {scale}: {button:?} in {head:?}");
    }
}
