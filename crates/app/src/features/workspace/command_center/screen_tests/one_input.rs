//! S26: one field to write in. Who gets it is chosen in the menu or by a
//! click, both always agree, and what is written stays.

use super::*;

impl Home {
    /// What the button that sends says.
    fn send_says(&mut self) -> String {
        let nodes = nodes("command-center-send", &mut self.cx);
        nodes[0]["aria"]["label"].as_str().unwrap().to_owned()
    }

    /// The button that puts back a message that didn't arrive.
    fn returned(&mut self) -> usize {
        self.heard_of("command-center-put-back").len()
    }
}

/// The menu, a card, a pill and a row of the list choose the same one, and
/// what is written stays through all of them. The chosen one again, Esc and
/// Close go back to a new session.
#[gpui::test]
fn what_is_written_stays_whoever_gets_it(cx: &mut TestAppContext) {
    let (mut home, _served) = Home::with_folded(cx, 3);
    home.ask(ONE, "o", select(&["Here", "There"]));
    home.works(TWO);
    home.types("run the tests");
    let written = |home: &mut Home, to: &str| {
        home.redraw();
        assert_eq!(home.talks_to(), to);
        assert_eq!(home.message(), "run the tests", "{to}");
    };
    home.click("command-center-row-1");
    written(&mut home, "One");
    home.click("command-center-card-1");
    written(&mut home, "Two");
    let cards = home.heard_of("command-center-card");
    let chosen: Vec<_> = cards.iter().filter(|(_, chosen)| *chosen).collect();
    assert!(
        chosen.len() == 1 && chosen[0].0.starts_with("Two"),
        "in the map too: {cards:?}"
    );
    home.target("command-center-target-0");
    written(&mut home, "One");
    home.unfold();
    home.click("command-center-pill-2");
    written(&mut home, "Quiet 0");
    home.click("command-center-see-all");
    written(&mut home, "New session in A");
    home.click("command-center-card-1");
    written(&mut home, "Two");
    home.click("command-center-card-1");
    written(&mut home, "New session in A");
    home.click("command-center-card-1");
    home.keys("escape");
    written(&mut home, "New session in A");
    home.click("command-center-card-1");
    home.keys("enter");
    assert_eq!(home.sent(TWO, 1), [json!("run the tests")]);
    assert_eq!(home.message(), "");
    assert_eq!(home.tabs(), 6);
    assert!(home.sent(ONE, 0).is_empty());
}

/// Chosen with the pointer, the field gets the keyboard. Chosen with the keys
/// in the map, the map keeps it, says how to write, and typing does.
#[gpui::test]
fn the_keyboard_goes_where_it_is_wanted(cx: &mut TestAppContext) {
    let mut home = Home::new(cx);
    home.all_ask(confirm);
    home.redraw();
    home.click("command-center-card-1");
    home.types("typed");
    assert_eq!(home.message(), "typed");
    home.keys(SELECT_ALL);
    home.keys("backspace tab tab tab tab tab tab tab left enter");
    home.redraw();
    assert_eq!(home.talks_to(), "One");
    assert!(home.active().starts_with("1. One"), "{}", home.active());
    home.says("Start typing to write to “One”");
    home.keys("right");
    assert!(home.active().starts_with("2. Two"), "{}", home.active());
    home.keys("h i");
    home.types(" you");
    assert_eq!(home.message(), "hi you");
    assert_eq!(home.talks_to(), "One");
    // Back in the map, the chosen one again leaves it there too.
    home.keys("tab tab tab tab tab tab tab left enter");
    assert_eq!(home.talks_to(), "New session in A");
    assert!(home.active().starts_with("1. One"), "{}", home.active());
    assert_eq!(home.message(), "hi you");
    for n in [ONE, TWO, THREE] {
        assert!(home.sent(n, 0).is_empty());
    }
}

/// What is written to a session that asks answers it, and the field and its
/// button say so. There is no other field to answer in.
#[gpui::test]
fn writing_to_one_that_asks_answers_it(cx: &mut TestAppContext) {
    let mut home = Home::new(cx);
    assert_eq!(home.send_says(), "Send");
    home.types("Rosa");
    home.ask(ONE, "w", write("Name it"));
    home.ask(TWO, "s", select(&["Here", "Type something."]));
    home.click("command-center-card-0");
    home.redraw();
    assert_eq!(home.send_says(), "Answer");
    home.says("Answer “One” in your own words");
    assert!(!home.shows("command-center-answer-field"));
    home.keys("enter");
    assert_eq!(home.sent(ONE, 1), [json!(["w", "Rosa"])]);
    // The next one is there, with the keyboard still in the field.
    assert_eq!((home.message(), home.talks_to()), ("".into(), "Two".into()));
    home.types("on the moon");
    home.click("command-center-send");
    assert_eq!(home.message(), "", "it is on its way");
    assert_eq!(home.sent(TWO, 1), [json!(["s", "Type something."])]);
    home.ask(TWO, "s2", write("Deploy: Where to?"));
    assert_eq!(home.sent(TWO, 2)[1..], [json!(["s2", "on the moon"])]);
    home.redraw();
    assert_eq!(home.send_says(), "Send");
}

/// A list that takes only its options gets no words: they go as a message,
/// which the panel says before, and its question still waits.
#[gpui::test]
fn a_list_of_options_gets_a_message(cx: &mut TestAppContext) {
    let mut home = Home::new(cx);
    home.ask(ONE, "o", select(&["Here", "There"]));
    home.click("command-center-row-1");
    home.redraw();
    assert_eq!(home.send_says(), "Send");
    home.says("Write to “One”");
    home.says("This question takes one of its options");
    home.types("why there?");
    home.keys("enter");
    assert_eq!(home.sent(ONE, 1), [json!("why there?")]);
    home.says("Its question still waits for your answer");
}

/// S7: a question that changed under the text doesn't get it, and neither
/// does one the user hasn't seen. The text stays through it all.
#[gpui::test]
fn a_question_that_changed_gets_nothing(cx: &mut TestAppContext) {
    let mut home = Home::new(cx);
    home.ask(ONE, "w", write("Name it"));
    home.click("command-center-row-1");
    home.types("Rosa");
    home.answered_there(ONE, "w", "x");
    home.ask(ONE, "w2", write("Which port?"));
    home.keys("enter");
    assert_eq!(home.sent(ONE, 1), [json!(["w", "x"])]);
    home.says("Nothing was sent");
    assert_eq!(home.message(), "Rosa");
    home.click("command-center-see-question");
    home.says("Which port?");
    assert_eq!(home.message(), "Rosa", "for the user to decide");
    home.click("command-center-send");
    assert_eq!(home.sent(ONE, 2)[1..], [json!(["w2", "Rosa"])]);
}

/// Words that couldn't arrive are never mixed with what is written since for
/// another one: they say whose they were, and go back when asked to.
#[gpui::test]
fn words_that_come_back_wait_to_be_put_back(cx: &mut TestAppContext) {
    let mut home = Home::new(cx);
    home.passing(ONE, true);
    home.target("command-center-target-1");
    home.types("for two");
    home.ask(ONE, "other", write("Another thing"));
    home.redraw();
    assert_eq!(home.message(), "for two");
    home.says("One: It didn't ask for your words");
    home.says("on the moon");
    assert_eq!(home.returned(), 1);
    home.keys("enter");
    assert_eq!(home.sent(TWO, 1), [json!("for two")]);
    assert_eq!(home.returned(), 1, "sending something else keeps them");
    home.click("command-center-put-back");
    home.redraw();
    assert_eq!(home.returned(), 0);
    assert_eq!(home.message(), "on the moon");
    assert_eq!(home.talks_to(), "One");
}
