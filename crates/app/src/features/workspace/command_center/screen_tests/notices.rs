//! What a session wrote to the other ones in one turn, in its panel and as a
//! mark on its card.

use pi_rpc::remote::relay::Activity;

use super::super::super::SessionKey;
use super::super::super::all_sessions::tests::{listed, opened, serve};
use super::traffic::FAR;
use super::*;

const SENDS: &str = "orchestrator_send_message";

/// The messages of a conversation where the user asked for it, and each of
/// `to` got `text`, or not when its call failed.
fn past(to: &[(&str, &str, bool)]) -> Value {
    let mut messages = vec![json!({"role": "user", "content": "Tell them"})];
    for (id, text, went) in to {
        let about = json!({"messageId": id, "senderSessionId": "s1", "recipientSessionId": id,
            "message": text, "recipientLabel": "Far away"});
        let details = match went {
            true => json!({"gentleAgents": about}),
            false => json!({"error": "not accepted"}),
        };
        let args = json!({"recipient_session_id": id, "message": text, "reason": "r"});
        messages.push(json!({"role": "assistant", "content": [{"type": "toolCall",
            "id": id, "name": SENDS, "arguments": args}]}));
        messages.push(
            json!({"role": "toolResult", "toolCallId": id, "toolName": SENDS,
            "content": [{"type": "text", "text": "ok"}], "details": details}),
        );
    }
    messages.into()
}

impl Home {
    /// [`Self::pair`] with THREE as "s3", all at work, and what ONE sent as
    /// its conversation comes.
    fn with_notice(cx: &mut TestAppContext, to: &[(&str, &str, bool)]) -> Self {
        let mut home = Self::pair(cx);
        home.attached_to(THREE, "s3", json!([]));
        home.titled(THREE, "Three");
        home.attached_to(ONE, "s1", past(to));
        home.titled(ONE, "One");
        for n in [ONE, TWO, THREE] {
            home.works(n);
        }
        home
    }

    /// `from` writes back to ONE.
    fn writes_back(&mut self, from: &str, text: &str) {
        let about = json!({"senderSessionId": from, "recipientSessionId": "s1", "message": text});
        let kind = "gentle-agents.orchestrator-message";
        self.hears(ONE, kind, "Session message", about);
        self.redraw();
        self.redraw();
    }

    fn marked(&mut self) -> String {
        let mut cards = self.labels("command-center-card").into_iter();
        cards.find(|card| card.starts_with("One, ")).expect("One's")
    }
}

/// S1, S2, S3: the panel of a session has its last notice, also of a
/// conversation that is only loaded: how many got it, what it says, what came
/// of each one and who got nothing. Choosing a row chooses that session.
#[gpui::test]
fn the_panel_tells_what_came_of_a_notice(cx: &mut TestAppContext) {
    let mut home = Home::with_notice(
        cx,
        &[
            ("s2", "Main is green", true),
            ("s9", "Main is green", false),
        ],
    );
    home.target("command-center-target-1");
    assert!(!home.shows("command-center-notice"), "Two wrote to nobody");
    home.target("command-center-target-0");
    home.redraw();
    let headline = |home: &mut Home| home.labels("command-center-notice-told").remove(0);
    assert_eq!(headline(&mut home), "Told 1 of 3 sessions");
    assert_eq!(
        home.labels("command-center-notice-text"),
        ["Main is green"],
        "once, when all got the same"
    );
    let rows = |home: &mut Home| home.labels("command-center-notice-to-");
    assert_eq!(
        rows(&mut home),
        [
            "Another session · s9, Couldn't be sent",
            "Two, Sent, no answer"
        ]
    );
    home.says("Not told · 1 open session");
    assert_eq!(home.labels("command-center-notice-missed-"), ["Three"]);

    home.writes_back("s2", "On it");
    assert_eq!(headline(&mut home), "Told 1 of 3 sessions · 1 answered");
    home.says("Two, Answered");
    assert_eq!(
        home.labels("command-center-notice-text"),
        ["Main is green", "On it"]
    );
    home.click("command-center-notice-to-1");
    home.redraw();
    assert_eq!(home.talks_to(), "One", "it isn't on the map");
    home.click("command-center-notice-to-0");
    home.redraw();
    assert_eq!(home.talks_to(), "Two");
    home.target("command-center-target-0");
    home.redraw();
    home.click("command-center-notice-missed-0");
    home.redraw();
    assert_eq!(home.talks_to(), "Three");
}

/// S3: to one session alone it doesn't say who got nothing, and when the texts
/// differ each row has its own.
#[gpui::test]
fn each_row_has_its_own_text_when_they_differ(cx: &mut TestAppContext) {
    let mut home = Home::with_notice(cx, &[("s2", "Take the parser", true)]);
    home.target("command-center-target-0");
    home.redraw();
    home.says("Told 1 session\"");
    home.quiet_about("Not told");
    home.attached_to(
        ONE,
        "s1",
        past(&[
            ("s2", "Take the parser", true),
            ("s3", "Take the map", true),
        ]),
    );
    home.redraw();
    home.says("Told 2 of 2 sessions");
    home.quiet_about("Not told");
    let texts = home.labels("command-center-notice-text");
    assert_eq!(texts, ["Take the map", "Take the parser"]);
    let (two, own, three) = (
        home.bounds("command-center-notice-to-0"),
        home.bounds("command-center-notice-text-to-s2"),
        home.bounds("command-center-notice-to-1"),
    );
    assert!(two.bottom() <= own.top() && own.bottom() <= three.top());
}

/// S4: a long message shows its first lines, and all of it right there when
/// asked to. So does an answer, on its own.
#[gpui::test]
fn a_long_text_opens_and_folds(cx: &mut TestAppContext) {
    let long = format!("{}the end", "Another line\n\n".repeat(400));
    let mut home = Home::with_notice(cx, &[("s2", &long, true)]);
    home.target("command-center-target-0");
    home.writes_back("s2", &"One more\n\n".repeat(9));
    let (text, more) = (
        "command-center-notice-text-all",
        "command-center-notice-more-all",
    );
    let short = home.bounds(text).size.height;
    let answer = home.bounds("command-center-notice-text-answer-s2").size;
    home.quiet_about("the end");
    home.says("Show it whole");
    home.click(more);
    home.redraw();
    home.redraw();
    assert!(home.bounds(text).size.height > short * 20.);
    home.says("the end");
    let answered = home.bounds("command-center-notice-text-answer-s2").size;
    assert_eq!(answered, answer, "only that one");
    home.resized(1500., 20000., 1.);
    home.click(more);
    home.redraw();
    assert_eq!(home.bounds(text).size.height, short);
    home.click("command-center-notice-more-answer-s2");
    home.redraw();
    home.redraw();
    let whole = home.bounds("command-center-notice-text-answer-s2").size;
    assert!(whole.height > answer.height);
}

/// Tab reaches the rows and what opens a text, and brings them in sight.
#[gpui::test]
fn the_keyboard_reaches_a_notice(cx: &mut TestAppContext) {
    let long = "Another line\n\n".repeat(60);
    let mut home = Home::with_notice(cx, &[("s2", &long, true)]);
    home.cx.simulate_resize(size(px(1500.), px(420.)));
    home.target("command-center-target-0");
    home.redraw();
    let tabs = |home: &mut Home, count: usize| {
        for _ in 0..count {
            home.keys("tab");
            home.redraw();
        }
    };
    let screen = home.bounds("command-center");
    let in_sight = |home: &mut Home, part: &'static str| {
        let at = home.bounds(part);
        assert!(
            at.top() >= screen.top() && at.bottom() <= screen.bottom(),
            "{part}: {at:?} in {screen:?}"
        );
    };
    tabs(&mut home, 11);
    in_sight(&mut home, "command-center-notice-more-all");
    let short = home.bounds("command-center-notice-text-all").size.height;
    home.keys("enter");
    home.redraw();
    assert!(home.bounds("command-center-notice-text-all").size.height > short);
    tabs(&mut home, 1);
    in_sight(&mut home, "command-center-notice-to-0");
    home.keys("enter");
    home.redraw();
    assert_eq!(home.talks_to(), "Two");
}

/// S5: the card of a session that wrote to several says what came of it, in a
/// line, until the user leaves that session once chosen: nothing moves as it is
/// chosen. An answer or a failure brings it back.
#[gpui::test]
fn a_mark_on_the_card_goes_once_seen_and_comes_back(cx: &mut TestAppContext) {
    let to = [
        ("s2", "Main is green", true),
        ("s9", "Main is green", false),
    ];
    let mut home = Home::with_notice(cx, &to[..1]);
    assert_eq!(home.marked(), "One, working, A", "it wrote to one");
    let plain = home.bounds("command-center-card-0").size;
    home.attached_to(ONE, "s1", past(&to));
    home.titled(ONE, "One");
    home.works(ONE);
    assert_eq!(home.marked(), "One, working, A, Told 1 · 1 failed");
    let marked = home.bounds("command-center-card-0").size;
    assert_eq!(marked.width, plain.width);
    let line = px(gentle_core::command_center::CARD_SAYS);
    assert_eq!(marked.height, plain.height + line);

    let unmarked = "One, working, A";
    home.click("command-center-card-0");
    home.redraw();
    assert_eq!(home.marked(), "One, working, A, Told 1 · 1 failed");
    assert_eq!(home.bounds("command-center-card-0").size, marked);
    // What comes while it is chosen is read there.
    home.writes_back("s2", "On it");
    assert_eq!(
        home.marked(),
        "One, working, A, Told 1 · 1 failed · 1 answered"
    );
    home.click("command-center-see-all");
    home.redraw();
    assert_eq!(home.marked(), unmarked, "it was seen");
    home.click("command-center-card-0");
    home.redraw();
    home.writes_back("s2", "Still on it");
    assert_eq!(home.marked(), unmarked, "nor does it come while chosen");
    home.click("command-center-see-all");
    home.redraw();
    home.writes_back("s2", "Done");
    assert_eq!(
        home.marked(),
        "One, working, A, Told 1 · 1 failed · 1 answered",
        "a narrow card cuts the answers, not the failure"
    );
    home.target("command-center-target-0");
    home.click("command-center-see-all");
    home.redraw();
    assert_eq!(home.marked(), unmarked);
}

/// S5: a chosen card goes on saying its notice while its session begins another
/// turn, which wrote to one or to nobody: the map doesn't move until the user
/// leaves it.
#[gpui::test]
fn a_mark_stays_through_another_turn_while_chosen(cx: &mut TestAppContext) {
    let to = [("s2", "Hi", true), ("s3", "Hi", true)];
    let mut home = Home::with_notice(cx, &to);
    home.click("command-center-card-0");
    home.redraw();
    let card = home.bounds("command-center-card-0");
    for turn in [&to[..1], &[]] {
        home.attached_to(ONE, "s1", past(turn));
        home.titled(ONE, "One");
        home.works(ONE);
        home.redraw();
        assert_eq!(home.marked(), "One, working, A, Told 2");
        assert_eq!(home.bounds("command-center-card-0"), card);
    }
    home.click("command-center-see-all");
    home.redraw();
    assert_eq!(home.marked(), "One, working, A");
}

/// S5: with a draft for the conversation its tab had, the panel doesn't show
/// what the new one wrote: its card says it until that one is chosen.
#[gpui::test]
fn a_notice_the_panel_does_not_show_is_not_seen(cx: &mut TestAppContext) {
    let to = [("s2", "Hi", true), ("s3", "Hi", true)];
    let mut home = Home::with_notice(cx, &[]);
    home.target("command-center-target-0");
    home.types("only for one");
    home.attached_to(ONE, "other", past(&to));
    home.titled(ONE, "One");
    home.works(ONE);
    home.redraw();
    home.says("another conversation");
    assert_eq!(home.marked(), "One, working, A, Told 2");
    home.target("command-center-target-0");
    home.redraw();
    home.quiet_about("another conversation");
    home.says("Told 2 of 2 sessions");
    home.click("command-center-see-all");
    home.redraw();
    assert_eq!(home.marked(), "One, working, A");
}

/// A session of another machine is known by what that machine calls it, once
/// its own conversation says so. Until then nobody there is said to have got
/// nothing.
#[gpui::test]
fn a_notice_finds_the_session_of_another_machine(cx: &mut TestAppContext) {
    let (mut home, _served) = Home::apart(cx);
    home.works(FAR);
    home.attached_to(ONE, "s1", past(&[("s2", "Hi", true)]));
    home.writes_away(ONE, "box.app", "Hi", Some("m"));
    home.target("command-center-target-0");
    home.redraw();
    home.says("Backend · box, Sent, no answer");
    assert!(home.labels("command-center-notice-missed-").is_empty());
    home.hears_from(FAR, "laptop.app", "Hi", Some("m"));
    home.says("far, Sent, no answer");
    home.click("command-center-notice-to-1");
    home.redraw();
    assert_eq!(home.talks_to(), "far");
}

/// Many sessions that got nothing are five and a count, which opens.
#[gpui::test]
fn many_left_out_are_a_few_and_a_count(cx: &mut TestAppContext) {
    let to = [("s2", "Hi", true), ("s3", "Hi", true)];
    let mut home = Home::with_notice(cx, &to);
    let ids: Vec<_> = (0..7).map(|n| format!("far{n}")).collect();
    let there = ids.iter().map(|id| listed(id, Activity::Idle, None));
    let served = serve(Vec::new(), there.collect(), &mut home.cx);
    for (n, id) in ids.iter().enumerate() {
        let key = SessionKey::Detached {
            machine: served.1.fingerprint.clone(),
            session: id.clone(),
        };
        let agent = opened(&key, &home.workspace, &mut home.cx);
        home.agents.push(agent);
        home.attached_to(FAR + n, id, json!([]));
    }
    home.target("command-center-target-0");
    home.resized(1500., 2000., 1.);
    home.says("Told 2 of 9 sessions");
    home.says("Not told · 7 open sessions");
    let rows = |home: &mut Home| home.labels("command-center-notice-missed-").len();
    assert_eq!(rows(&mut home), 5);
    home.says("2 more");
    home.click("command-center-notice-more-missed");
    home.redraw();
    assert_eq!(rows(&mut home), 7);
}

/// S4: what is open stays so while the notice grows or is answered, and
/// another one of the same session comes folded.
#[gpui::test]
fn another_notice_comes_folded(cx: &mut TestAppContext) {
    let long = format!("{}the end", "Another line\n\n".repeat(400));
    let ids: Vec<_> = (0..7).map(|n| format!("far{n}")).collect();
    let to = |ids: &[&str]| -> Value {
        let to: Vec<_> = ids.iter().map(|id| (*id, &long[..], true)).collect();
        past(&to)
    };
    let mut home = Home::with_notice(cx, &[("s2", &long, true), ("s3", &long, true)]);
    let there = ids.iter().map(|id| listed(id, Activity::Idle, None));
    let served = serve(Vec::new(), there.collect(), &mut home.cx);
    for (n, id) in ids.iter().enumerate() {
        let key = SessionKey::Detached {
            machine: served.1.fingerprint.clone(),
            session: id.clone(),
        };
        let agent = opened(&key, &home.workspace, &mut home.cx);
        home.agents.push(agent);
        home.attached_to(FAR + n, id, json!([]));
    }
    home.target("command-center-target-0");
    home.resized(1500., 6000., 1.);
    let rows = |home: &mut Home| home.labels("command-center-notice-missed-").len();
    home.click("command-center-notice-more-missed");
    home.click("command-center-notice-more-all");
    home.redraw();
    home.says("the end");
    assert_eq!(rows(&mut home), 7);
    home.attached_to(ONE, "s1", to(&["s2", "s3", "far0"]));
    home.writes_back("s2", "On it");
    home.says("the end");
    assert_eq!(rows(&mut home), 6, "the same one, all of them");
    home.attached_to(ONE, "s1", to(&["far1", "far2"]));
    home.redraw();
    home.redraw();
    home.quiet_about("the end");
    assert_eq!(rows(&mut home), 5);
}
