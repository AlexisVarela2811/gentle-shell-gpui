//! What the Command center tells at a glance: what goes on has its card, what
//! failed and finished has its place, since when a question waits, and
//! nothing says twice, moves or covers what is being read.

use gpui_kit::component::WindowExt as _;
use gpui_kit::component::notification::Notification;

use super::*;

impl Home {
    pub(super) fn resized(&mut self, width: f32, height: f32, scale: f32) {
        self.cx.simulate_resize(size(px(width), px(height)));
        self.cx
            .update(|_, cx| gpui_kit::component::Theme::global_mut(cx).font_size = px(16. * scale));
        for _ in 0..3 {
            self.redraw();
        }
    }

    /// Time goes by, and the window draws what changed by itself.
    fn wait(&mut self, seconds: u64) {
        let executor = self.cx.executor();
        executor.advance_clock(Duration::from_secs(seconds));
        self.cx.run_until_parked();
    }

    pub(super) fn toasts(&mut self) -> usize {
        self.cx.update(|window, cx| window.notifications(cx).len())
    }

    pub(super) fn unseen(&self, tab: usize) -> bool {
        self.workspace.read_with(&self.cx, |ws, _| {
            let mut tabs = ws.spaces.iter().flat_map(|space| &space.tabs);
            let tab = tabs.find(|found| found.id == tab).unwrap();
            ws.panes[&tab.leaves()[0]].done_unseen
        })
    }
}

/// S24: what works, failed or finished unseen has its card however many quiet
/// ones there are, which take the room that is left.
#[gpui::test]
fn what_goes_on_has_its_card(cx: &mut TestAppContext) {
    let mut home = Home::with_quiet(cx, 40);
    home.turn(TWO, "stop");
    home.works(ONE);
    let mut cards = vec!["One, working, A".to_string()];
    cards.extend((0..9).map(|n| format!("Quiet {n}, not opened yet, A")));
    cards.extend(["Three, idle, B".into(), "Two, finished, A".into()]);
    assert_eq!(home.labels("command-center-card"), cards);
    let fold = home.labels("command-center-fold");
    assert_eq!(fold, ["Show 31 not opened yet"]);
}

/// S14: under the ones that need the user go the ones that failed, with why,
/// and the ones that finished unseen. Being on screen marks none as seen;
/// reading its panel does.
#[gpui::test]
fn what_failed_and_what_finished_have_their_place(cx: &mut TestAppContext) {
    let mut home = Home::new(cx);
    home.turn(ONE, "error");
    home.turn(TWO, "stop");
    home.ask(THREE, "t", confirm());
    home.redraw();
    assert_eq!(home.rows(), ["1. Push?, Three · B"]);
    home.says("1 needs you · 1 failed · 1 finished");
    let news = home.heard_of("command-center-news");
    let news: Vec<_> = news.iter().map(|(label, _)| label.as_str()).collect();
    assert_eq!(
        news,
        ["One · A, failed, 529 overloaded", "Two · A, finished"]
    );
    let (list, failed, finished) = (
        home.bounds("command-center-row-1"),
        home.bounds("command-center-news-0"),
        home.bounds("command-center-news-1"),
    );
    assert!(list.bottom() <= failed.top() && failed.bottom() <= finished.top());
    assert!(home.unseen(12), "only listed");
    home.click("command-center-news-1");
    home.redraw();
    assert_eq!(home.talks_to(), "Two");
    assert!(!home.unseen(12), "read");
    home.click("command-center-see-all");
    home.redraw();
    assert_eq!(home.heard_of("command-center-news").len(), 1);
    // One that ends while it is being read is seen too.
    home.target("command-center-target-1");
    home.turn(TWO, "stop");
    assert!(!home.unseen(12));
}

/// Finished with its panel out of sight, it isn't seen until the panel is in
/// sight again: the smallest window, at 150 % and with the line of the latest
/// message, has room for the map alone.
#[gpui::test]
fn a_panel_out_of_sight_is_not_read(cx: &mut TestAppContext) {
    let mut home = Home::with_quiet(cx, 30);
    home.unfold();
    home.target("command-center-target-0");
    home.types("go on");
    home.keys("enter");
    home.resized(720., 480., 1.5);
    assert!(home.shows("command-center-latest"));
    home.turn(ONE, "stop");
    assert!(!home.unseen(11), "in sight");
    for (down, seen) in [(-200., true), (-9000., false)] {
        home.wheel("command-center", down);
        let (page, panel) = (
            home.bounds("command-center"),
            home.bounds("command-center-panel"),
        );
        assert_eq!(panel.bottom() > page.top(), seen, "{panel:?} in {page:?}");
        home.turn(ONE, "stop");
        assert_eq!(!home.unseen(11), seen, "{panel:?} in {page:?}");
    }
    assert_eq!(home.talks_to(), "One");
    home.wheel("command-center", 9000.);
    assert!(!home.unseen(11), "in sight again");
}

/// S14: a long list of them is short until the user asks for the rest.
#[gpui::test]
fn a_long_list_of_failures_is_short(cx: &mut TestAppContext) {
    let mut home = Home::new(cx);
    for _ in 0..2 {
        home.types("go");
        home.keys("enter");
        home.redraw();
        let new = home.newest();
        home.back(new);
        home.sent(new, 1);
    }
    for n in 0..5 {
        home.turn(n, "error");
    }
    let news = |home: &mut Home| home.heard_of("command-center-news").len();
    assert_eq!(news(&mut home), 3);
    home.click("command-center-more-failed");
    home.redraw();
    assert_eq!(news(&mut home), 5);
}

/// S15: a question says since when it waits, in the list, on its card and
/// over the answers, and goes on counting by itself.
#[gpui::test]
fn a_question_says_how_long_it_waits(cx: &mut TestAppContext) {
    let mut home = Home::new(cx);
    home.ask(ONE, "o", confirm());
    home.redraw();
    assert_eq!(home.rows(), ["1. Push?, One · A"], "it just came");
    let ago = |home: &mut Home, minutes| {
        let agent = home.agents[ONE].clone();
        home.cx.update(|_, cx| {
            agent.update(cx, |agent, _| agent.asked_earlier(minutes));
        });
    };
    // The minutes are the real clock's: little of it goes by after each one.
    home.wait(55);
    ago(&mut home, 12);
    home.wait(6);
    assert_eq!(home.rows(), ["1. Push?, One · A, 12 min"]);
    home.says("1. One, needs you · 12 min, A");
    ago(&mut home, 60);
    home.wait(61);
    assert_eq!(home.rows(), ["1. Push?, One · A, 1 h"]);
    home.click("command-center-row-1");
    home.says("1 of 1 for you · 1 h");
}

/// S16: the title is for when there is nothing else to look at.
#[gpui::test]
fn the_title_shows_only_with_no_sessions(cx: &mut TestAppContext) {
    let mut home = Home::new(cx);
    assert!(home.heard_of("command-center-question").is_empty());
    act(&home.workspace, &mut home.cx, |ws, _, cx| {
        for space in &mut ws.spaces {
            space.tabs.clear();
        }
        cx.notify();
    });
    home.redraw();
    assert_eq!(home.heard_of("command-center-question").len(), 1);
}

/// S16: saying that something was sent moves nothing, and goes away. Why it
/// wasn't stays.
#[gpui::test]
fn what_was_sent_is_said_without_moving_anything(cx: &mut TestAppContext) {
    for width in [1500., 700.] {
        let mut home = Home::new(cx);
        home.resized(width, 1000., 1.);
        home.ask(ONE, "o", select(&["Here", "There"]));
        home.ask(TWO, "t", select(&["Up", "Down"]));
        home.target("command-center-target-0");
        let parts = [
            "command-center-option-0",
            "command-center-open",
            "command-center-map",
        ];
        let before = parts.map(|part| home.bounds(part).origin);
        home.types("hello");
        home.keys("enter");
        home.redraw();
        home.says("Sent to “One”");
        home.says("Its question still waits");
        assert_eq!(
            parts.map(|part| home.bounds(part).origin),
            before,
            "{width}"
        );
        home.click("command-center-option-1");
        home.redraw();
        home.says("Sent to “One”: There");
        assert_eq!(
            parts.map(|part| home.bounds(part).origin),
            before,
            "{width}"
        );
        home.wait(10);
        home.quiet_about("Sent to");
        assert_eq!(
            parts.map(|part| home.bounds(part).origin),
            before,
            "{width}"
        );
    }
    let mut home = Home::new(cx);
    home.target("command-center-target-0");
    home.types("!");
    home.keys("enter");
    home.wait(60);
    home.says("There is nothing to run");
}

/// S16: with eight options at 150 %, the user's own words and "Later" are in
/// sight, and the scrollbar covers no button.
#[gpui::test]
fn eight_options_leave_the_rest_in_sight(cx: &mut TestAppContext) {
    let mut home = Home::new(cx);
    let options = [
        "One", "Two", "Three", "Four", "Five", "Six", "Seven", "Eight",
    ];
    let options = [&options[..], &["Type something."]].concat();
    home.ask(ONE, "o", select(&options));
    home.click("command-center-row-1");
    home.resized(1900., 1000., 1.5);
    let (screen, panel) = (
        home.bounds("command-center"),
        home.bounds("command-center-panel"),
    );
    for part in ["command-center-or-write", "command-center-later"] {
        let bounds = home.bounds(part);
        assert!(bounds.bottom() <= screen.bottom(), "{part}: {bounds:?}");
        assert!(bounds.right() <= panel.right() - px(12.), "{part}");
    }
}

/// S17: what a session said is drawn as Markdown in the panel, whose rest
/// shows when asked for.
#[gpui::test]
fn what_it_said_is_read_as_markdown(cx: &mut TestAppContext) {
    let mut home = Home::new(cx);
    let said = "## Done\n\n**All** of `x_y.rs`, see [the guide](https://example.com/a_b).\n\n\
                - one\n- 2 * 3\n\n```sh\ncargo test\n```\n";
    home.said(THREE, said);
    let plain = "Done All of x_y.rs, see the guide. one 2 * 3 cargo test";
    home.target("command-center-target-2");
    home.redraw();
    assert_eq!(home.heard_of("command-center-said")[0].0, plain);
    home.quiet_about("**");
    assert!(!home.shows("command-center-said-more"), "all of it shows");
    home.said(THREE, &"Another line\n\n".repeat(60));
    home.redraw();
    let short = home.bounds("command-center-said").size.height;
    home.click("command-center-said-more");
    home.redraw();
    home.redraw();
    assert!(home.bounds("command-center-said").size.height > short * 2.);
    // As tall as all of it, to reach the button after it.
    home.resized(1500., 3000., 1.);
    home.click("command-center-said-more");
    home.redraw();
    assert_eq!(home.bounds("command-center-said").size.height, short);
}

/// S18: no toast says what the Command center shows while it does; from a
/// tab they come as always, and so does any other toast.
#[gpui::test]
fn no_toast_repeats_what_is_on_screen(cx: &mut TestAppContext) {
    let mut home = Home::new(cx);
    home.cx
        .update(|_, cx| crate::features::session::todo_style::set_test_toasts(true, cx));
    let tasks = |home: &mut Home, status: &str| {
        let agent = home.agents[ONE].clone();
        let task = gentle_core::tools::TodoTask {
            title: "Build".into(),
            status: status.into(),
            note: None,
        };
        act(&home.workspace, &mut home.cx, |_, _, cx| {
            agent.update(cx, |agent, cx| agent.apply_todo(vec![task], cx))
        });
        home.redraw();
    };
    tasks(&mut home, "pending");
    home.ask(ONE, "o", write("Name it"));
    tasks(&mut home, "done");
    assert_eq!(home.toasts(), 0);
    let why = "no space left";
    let failed = Notification::error(why);
    home.cx
        .update(|window, cx| window.push_notification(failed, cx));
    assert_eq!(home.toasts(), 1, "it is about no session");
    home.answered_there(ONE, "o", "x");
    home.at_tab(21);
    home.ask(ONE, "o2", confirm());
    assert_eq!(home.toasts(), 2);
    tasks(&mut home, "pending");
    tasks(&mut home, "done");
    assert_eq!(home.toasts(), 3);
}

/// The same words for the same thing, and nothing to see twice.
#[gpui::test]
fn the_words_are_the_same_everywhere(cx: &mut TestAppContext) {
    let mut home = Home::new(cx);
    let agent = home.agents[ONE].clone();
    let task = |status: &str| gentle_core::tools::TodoTask {
        title: "Build".into(),
        status: status.into(),
        note: None,
    };
    let tasks = vec![task("done"), task("pending")];
    act(&home.workspace, &mut home.cx, |_, _, cx| {
        agent.update(cx, |agent, cx| agent.apply_todo(tasks, cx))
    });
    home.ask(ONE, "o", confirm());
    home.click("command-center-row-1");
    home.says("1 of 2");
    home.quiet_about("1/2");
    home.quiet_about("See all 1");
    home.ask(TWO, "t", confirm());
    home.redraw();
    home.says("See all 2");
}

/// With no room for all of the line under the field, each state it says is
/// whole: a count never goes without its word.
#[gpui::test]
fn a_narrow_line_says_whole_counts(cx: &mut TestAppContext) {
    let mut home = Home::with_quiet(cx, 5);
    home.ask(ONE, "q", confirm());
    home.turn(TWO, "error");
    home.works(THREE);
    // 720 x 480 at 150 %, and less.
    for width in [480., 330., 260.] {
        home.cx.simulate_resize(size(px(width), px(320.)));
        home.redraw();
        home.redraw();
        let line = home.bounds("command-center-totals");
        let mut hidden = 0;
        for ix in [
            "command-center-total-0",
            "command-center-total-1",
            "command-center-total-2",
            "command-center-total-3",
        ] {
            let total = home.bounds(ix);
            let under = total.top() >= line.bottom();
            assert!(under || total.right() <= line.right(), "{ix} at {width}");
            hidden += usize::from(under);
        }
        assert!(hidden < 4, "{width}");
        if width < 300. {
            assert!(hidden > 0, "nothing to leave out");
        }
        home.says("1 needs you · 1 failed · 1 working · 5 not opened yet");
    }
}
