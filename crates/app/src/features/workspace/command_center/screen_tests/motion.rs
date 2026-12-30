//! S29: what the panel says comes in and goes, and what is folded comes out of
//! its line. It is only drawn: everything answers
//! from the first frame, as with nothing moving.

use pi_rpc::remote::relay::Activity;

use super::super::super::all_sessions::tests::{listed, serve};
use super::loading::asleep;
use super::*;

const HEAD: &str = "command-center-head";
const OPTION: &str = "command-center-option-0";

/// The words of the panel come in while its options are already in their
/// place, and nothing travels between it and the card, either way. Then
/// nothing asks for a frame.
#[gpui::test]
fn the_panel_comes_in_and_nothing_travels(cx: &mut TestAppContext) {
    let mut home = Home::new(cx);
    home.ask(ONE, "o", select(&["Here", "There"]));
    home.moving();
    assert_eq!(home.frames(), 0);
    let card = home.bounds("command-center-card-0");
    home.click("command-center-card-0");
    home.redraw();
    assert!(home.frames() > 0);
    let (option, head) = (home.bounds(OPTION), home.bounds(HEAD));
    for _ in 0..4 {
        home.after(60);
        assert!(!home.shows("command-center-outline"));
        assert_eq!(home.bounds("command-center-card-0"), card);
    }
    home.after(170);
    assert_eq!(home.frames(), 0, "and nothing moves");
    assert_eq!(home.bounds(OPTION), option, "it never moved");
    assert!(head.top() > home.bounds(HEAD).top(), "it rose");

    home.keys("escape");
    home.after(60);
    assert!(!home.shows(OPTION), "closed at once");
    assert!(!home.shows("command-center-outline"));
    home.after(350);
    assert_eq!(home.frames(), 0);
}

/// The next one comes from the right and the one before from the left; an
/// answer is given on the very first frame of any of them.
#[gpui::test]
fn next_and_before_come_from_their_side(cx: &mut TestAppContext) {
    let mut home = Home::new(cx);
    home.all_ask(|| select(&["Yes, go", "No"]));
    home.moving();
    home.click("command-center-row-1");
    home.after(500);
    let rests = home.bounds(HEAD).left();
    home.click("command-center-card-1");
    home.redraw();
    assert!(home.bounds(HEAD).left() > rests, "the next one");
    home.after(500);
    assert_eq!(home.bounds(HEAD).left(), rests);
    home.click("command-center-card-0");
    home.redraw();
    assert!(home.bounds(HEAD).left() < rests, "the one before");
    // Each answer opens the next, with no wait between them.
    for n in [ONE, TWO, THREE] {
        home.redraw();
        home.click(OPTION);
        assert_eq!(home.sent(n, 1), [json!(["q", "Yes, go"])]);
    }
    home.redraw();
    assert!(!home.shows(OPTION));
}

/// L24, with everything on its way: a press that began on one question
/// doesn't answer the one that takes its place, by the mouse or by Enter.
#[gpui::test]
fn a_press_answers_what_it_began_on_as_it_moves(cx: &mut TestAppContext) {
    let mut home = Home::new(cx);
    home.all_ask(|| select(&["Yes, go", "No"]));
    home.moving();
    home.click("command-center-row-1");
    home.after(50);
    let position = home.bounds(OPTION).center();
    let (button, modifiers) = (gpui_kit::MouseButton::Left, Modifiers::none());
    home.cx.simulate_event(gpui_kit::MouseDownEvent {
        button,
        position,
        modifiers,
        click_count: 1,
        first_mouse: false,
    });
    home.keys("escape 2");
    home.after(50);
    assert!(home.frames() > 0);
    home.cx.simulate_event(gpui_kit::MouseUpEvent {
        button,
        position,
        modifiers,
        click_count: 1,
    });
    home.cx.run_until_parked();
    for n in [ONE, TWO, THREE] {
        assert!(home.sent(n, 0).is_empty());
    }
    home.click(OPTION);
    assert_eq!(home.sent(TWO, 1), [json!(["q", "Yes, go"])]);
    assert!(home.sent(ONE, 0).is_empty() && home.sent(THREE, 0).is_empty());
}

/// In the only column, closing goes back to the part of the map the user
/// left.
#[gpui::test]
fn closing_goes_back_to_the_same_place(cx: &mut TestAppContext) {
    let mut home = Home::with_quiet(cx, 30);
    home.ask(ONE, "o", select(&["Here", "There"]));
    home.works(TWO);
    home.cx.simulate_resize(size(px(640.), px(500.)));
    home.redraw();
    home.redraw();
    home.wheel("command-center-message", -400.);
    home.redraw();
    let card = home.bounds("command-center-card-1");
    home.click("command-center-card-1");
    home.redraw();
    let panel = home.bounds("command-center-panel");
    let screen = home.bounds("command-center");
    assert!(panel.top() < screen.bottom() && panel.top() > screen.top());
    // Away from the map, which keeps in its place what is under the pointer.
    home.point_at("command-center-message");
    home.keys("escape");
    home.redraw();
    home.redraw();
    assert_eq!(home.bounds("command-center-card-1"), card);
}

/// What a machine folds comes out of its line, which stays under the pointer,
/// and the arrows reach it at once.
#[gpui::test]
fn what_is_folded_comes_out_of_its_line(cx: &mut TestAppContext) {
    let (mut home, _served) = Home::with_folded(cx, 12);
    home.cx.simulate_resize(size(px(1500.), px(1600.)));
    home.works(ONE);
    home.moving();
    let line = home.bounds("command-center-fold-here");
    let tall = home.bounds("command-center-box-0").size.height;
    home.click("command-center-fold-here");
    home.redraw();
    let pill = "command-center-pill-5";
    let top = |home: &mut Home, part| home.bounds(part).top();
    assert_eq!(top(&mut home, pill), line.top());
    assert_eq!(home.bounds("command-center-box-0").size.height, tall);
    assert!(home.frames() > 0);
    home.after(40);
    let going = top(&mut home, pill);
    let grows = home.bounds("command-center-box-0").size.height;
    assert!(going > line.top() && grows > tall);
    assert_eq!(home.bounds("command-center-fold-here"), line);
    home.keys("down");
    assert!(home.active().contains("asleep"), "{}", home.active());
    home.after(400);
    assert!(top(&mut home, pill) > going);
    assert_eq!(home.frames(), 0);
    let full = home.bounds("command-center-box-0").size.height;

    // Folded again and then unfolded on the way, from where it is.
    home.click("command-center-fold-here");
    home.after(40);
    let going = home.bounds("command-center-box-0").size.height;
    assert!(tall < going && going < full);
    home.click("command-center-fold-here");
    home.redraw();
    assert_eq!(home.bounds("command-center-box-0").size.height, going);
    home.after(400);
    assert_eq!(home.bounds("command-center-box-0").size.height, full);
}

/// So do the rest of the subagents of a card.
#[gpui::test]
fn more_subagents_come_out_of_their_line(cx: &mut TestAppContext) {
    let mut home = Home::new(cx);
    home.cx.simulate_resize(size(px(1500.), px(1600.)));
    let many: Vec<_> = ["a", "b", "c", "d", "e", "f"]
        .map(|id| (id, "Look", "running"))
        .into();
    home.subagents(ONE, &many);
    home.moving();
    let more = home.bounds("command-center-agents-more-0");
    home.click("command-center-agents-more-0");
    home.redraw();
    let last = "command-center-agent-0-5";
    let machine = |home: &mut Home| home.bounds("command-center-box-0");
    assert!(home.bounds(last).bottom() <= machine(&mut home).bottom());
    assert!(home.bounds(last).bottom() <= more.top());
    home.after(40);
    let going = home.bounds(last).top();
    let fewer = home.bounds("command-center-agents-more-0");
    assert!(fewer.top() > more.top() && fewer.bottom() <= machine(&mut home).bottom());
    assert!(
        home.bounds(last).bottom() <= fewer.top(),
        "over the line that folds them"
    );
    home.after(400);
    assert!(home.bounds(last).top() > going);
    assert_eq!(home.frames(), 0);
}

/// And the rest of the list of subagents, whose button makes room for them
/// little by little, back too.
#[gpui::test]
fn the_list_of_subagents_unfolds(cx: &mut TestAppContext) {
    let mut home = Home::new(cx);
    home.cx.simulate_resize(size(px(1500.), px(2000.)));
    let ids = ["a", "b", "c", "d", "e", "f", "g", "h"];
    home.subagents(ONE, &ids.map(|id| (id, "Look", "running")));
    home.click("command-center-card-0");
    home.moving();
    let more = "command-center-subagents-more";
    let first = home.bounds("command-center-subagent-0");
    let top = |home: &mut Home| home.bounds(more).top();
    let folded = top(&mut home);
    home.click(more);
    home.redraw();
    assert_eq!(top(&mut home), folded);
    home.after(40);
    let going = top(&mut home);
    home.after(400);
    let whole = top(&mut home);
    assert!(folded < going && going < whole);
    assert_eq!(home.frames(), 0);
    assert!(home.bounds("command-center-subagent-7").bottom() <= whole);
    home.click(more);
    home.after(40);
    let going = top(&mut home);
    assert!(folded < going && going < whole);
    home.after(250);
    assert_eq!((top(&mut home), home.frames()), (folded, 0));
    assert!(!home.shows("command-center-subagent-5"));
    assert_eq!(home.bounds("command-center-subagent-0"), first);
}

/// With reduced motion the same changes, with nothing on the way and no frame
/// asked for.
#[gpui::test]
fn with_reduced_motion_it_is_there_at_once(cx: &mut TestAppContext) {
    let (mut home, _served) = Home::with_folded(cx, 12);
    home.ask(ONE, "o", select(&["Here", "There"]));
    home.redraw();
    home.frames();
    home.click("command-center-card-0");
    home.redraw();
    assert_eq!(home.frames(), 0);
    let (head, option) = (home.bounds(HEAD), home.bounds(OPTION));
    home.after(500);
    assert_eq!((home.bounds(HEAD), home.bounds(OPTION)), (head, option));
    home.click("command-center-fold-here");
    home.redraw();
    let pill = home.bounds("command-center-pill-5");
    assert_eq!(home.frames(), 0);
    home.after(500);
    assert_eq!(home.bounds("command-center-pill-5"), pill);
}

/// Written to from its pill, a session no tab had gets its card, with the
/// pointer still where the pill was: what goes by under it on the way doesn't
/// push the map.
#[gpui::test]
fn what_goes_by_under_the_pointer_pushes_nothing(cx: &mut TestAppContext) {
    let mut home = Home::pair(cx);
    let idle = |n: usize| listed(&format!("far {n}"), Activity::Idle, Some("/srv/app"));
    let _served = serve((0..12).map(idle).collect(), Vec::new(), &mut home.cx);
    for n in [ONE, TWO, THREE] {
        home.works(n);
    }
    home.unfold();
    home.moving();
    let first = home.bounds("command-center-card-0");
    // The last of them, which has no room for a card.
    let pill = "command-center-pill-14";
    home.point_at(pill);
    home.click(pill);
    home.after(500);
    home.keys(SELECT_ALL);
    home.types("go on");
    home.keys("enter");
    for _ in 0..12 {
        home.after(40);
        assert_eq!(home.bounds("command-center-card-0").origin, first.origin);
    }
}

/// S45: choosing one session after another by their pills pushes the map
/// nowhere: while the pointer is there, the one before keeps its card and the
/// chosen one stays a pill.
#[gpui::test]
fn going_from_pill_to_pill_pushes_nothing(cx: &mut TestAppContext) {
    let (mut home, _served) = Home::with_folded(cx, 6);
    // Three across, with a card each: a fourth one would take another row.
    home.cx.simulate_resize(size(px(1500.), px(760.)));
    home.redraw();
    home.unfold();
    home.target("command-center-target-0");
    home.point_at("command-center-message");
    let first = home.bounds("command-center-box-0").origin;
    for pill in [
        "command-center-pill-2",
        "command-center-pill-3",
        "command-center-pill-4",
        "command-center-pill-5",
    ] {
        home.moving();
        let under = home.bounds(pill);
        home.point_at(pill);
        home.after(500);
        home.click(pill);
        for _ in 0..10 {
            home.after(40);
            assert_eq!(home.bounds("command-center-box-0").origin, first, "{pill}");
            assert_eq!(home.bounds(pill), under);
        }
    }
    // Once the pointer goes, only the chosen one of them has a card.
    home.point_at("command-center-message");
    home.after(500);
    assert_eq!(
        home.labels("command-center-card"),
        [
            "One, idle, A",
            "Quiet 3, asleep, A",
            "Three, idle, B",
            "Two, idle, A"
        ]
    );
    assert_eq!(home.bounds("command-center-box-0").origin, first);
}

/// S45: neither does choosing it from the menu, whatever of the map was under
/// that.
#[gpui::test]
fn choosing_from_the_menu_pushes_nothing(cx: &mut TestAppContext) {
    let mut home = Home::with_quiet(cx, 6);
    let here = home.sleeping(6);
    let far = (0..6).map(|n| asleep(&format!("far {n}"))).collect();
    let _served = serve(here, far, &mut home.cx);
    home.redraw();
    home.unfold();
    home.click("command-center-fold-box");
    home.point_at("command-center-message");
    home.moving();
    let first = home.bounds("command-center-box-0").origin;
    for ix in [0, 5, 10, 1, 9, 2, 11, 3] {
        let choice: &'static str = format!("command-center-target-{ix}").leak();
        home.target(choice);
        for _ in 0..10 {
            home.after(40);
            assert_eq!(
                home.bounds("command-center-box-0").origin,
                first,
                "{choice}"
            );
        }
    }
}
