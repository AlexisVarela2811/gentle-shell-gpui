//! S21, S22: which session a message goes to, and answering without losing
//! the thread: a questionnaire to its end, several options, a question that
//! went, and Later.

use super::question::titled;
use super::*;

/// S21: the menu offers a new session in every workspace. The one chosen gets
/// it without leaving the shown one, and Esc goes back to that.
#[gpui::test]
fn a_new_session_starts_in_the_workspace_chosen(cx: &mut TestAppContext) {
    let mut home = Home::new(cx);
    let tabs = |home: &Home| {
        home.workspace.read_with(&home.cx, |ws, _| {
            let tabs: Vec<_> = ws.spaces.iter().map(|space| space.tabs.len()).collect();
            (tabs, ws.current)
        })
    };
    home.types("fix the build");
    home.target("command-center-target-new-1");
    home.redraw();
    assert_eq!(home.talks_to(), "New session in B");
    assert_eq!(home.message(), "fix the build");
    home.keys("enter");
    home.redraw();
    assert_eq!(tabs(&home), (vec![2, 2], 0));
    home.says("Sent to a new session in B");
    assert_eq!(home.message(), "");
    home.keys("escape");
    home.redraw();
    assert_eq!(home.talks_to(), "New session in A");
    home.types("and test it");
    home.keys("enter");
    assert_eq!(tabs(&home), (vec![3, 2], 0));
    home.says("Sent to a new session in A");
}

/// S21: two sessions called the same say where each one is, wherever they are
/// named; any other keeps its name alone.
#[gpui::test]
fn sessions_called_the_same_say_where_they_are(cx: &mut TestAppContext) {
    let mut home = Home::new(cx);
    home.titled(ONE, "Fix");
    home.titled(THREE, "Fix");
    home.click("command-center-find");
    home.types("fix");
    home.redraw();
    home.click("command-center-card-2");
    home.redraw();
    assert_eq!(home.talks_to(), "Fix · B");
    home.says("Write to “Fix · B”");
    home.types("hello");
    home.keys("enter");
    assert_eq!(home.sent(THREE, 1), [json!("hello")]);
    home.says("Sent to “Fix · B”");
    home.quiet_about("Fix · B · B");
    home.target("command-center-target-1");
    home.redraw();
    assert_eq!(home.talks_to(), "Two");
}

/// Two questions asked in one go, each with one answer.
fn both() -> Value {
    json!([
        {"question": "Which port?", "header": "Port", "multi": false, "custom": true,
            "options": [{"label": "80", "description": null}, {"label": "81", "description": null}]},
        {"question": "Which host?", "header": "Host", "multi": false, "custom": true,
            "options": [{"label": "a", "description": null}, {"label": "b", "description": null}]},
    ])
}

/// S22: a questionnaire stays with its session until its last question, by the
/// keyboard or in the user's own words. The next session waits.
#[gpui::test]
fn a_questionnaire_stays_until_it_ends(cx: &mut TestAppContext) {
    let mut home = Home::new(cx);
    home.works(ONE);
    let own = "Type something.";
    home.ask(ONE, "p", titled("Port: Which port?", &["80", "81", own]));
    home.ask(TWO, "t", confirm());
    home.questionnaire(ONE, both());
    home.keys("1");
    home.says("Question 1 of 2");
    home.keys("2 enter");
    assert_eq!(home.sent(ONE, 1), [json!(["p", "81"])]);
    home.redraw();
    assert_eq!(home.talks_to(), "One");
    home.says("Waiting for its next question");
    // However long it takes: what the feed has on record is this same go.
    past_the_grace(&mut home.cx);
    home.redraw();
    home.says("Waiting for its next question");
    // Until it comes nothing answers.
    home.click("command-center-option-0");
    assert_eq!(home.sent(ONE, 1).len(), 1);
    home.ask(ONE, "h", titled("Host: Which host?", &["a", "b", own]));
    home.redraw();
    home.says("Question 2 of 2");
    home.quiet_about("Waiting for its next question");
    home.keys("1 enter");
    assert_eq!(home.sent(ONE, 2)[1..], [json!(["h", "a"])]);
    home.redraw();
    assert_eq!(home.talks_to(), "Two");
}

/// S22: answered, the session waits for nobody until its next question is
/// here, however long that takes: it isn't listed, nothing answers it, and it
/// works.
#[gpui::test]
fn between_two_questions_a_session_works(cx: &mut TestAppContext) {
    let mut home = Home::new(cx);
    home.works(ONE);
    home.ask(ONE, "p", titled("Port: Which port?", &["80", "81"]));
    home.questionnaire(ONE, both());
    home.keys("1");
    home.keys("2 enter");
    assert_eq!(home.sent(ONE, 1), [json!(["p", "81"])]);
    past_the_grace(&mut home.cx);
    home.redraw();
    home.says("Waiting for its next question");
    home.says("One, working, A");
    home.keys("escape");
    home.redraw();
    home.says("No session needs you");
    assert!(!home.shows("command-center-row-1"));
    home.ask(ONE, "h", titled("Host: Which host?", &["a", "b"]));
    home.redraw();
    home.says("1 session needs you");
    assert_eq!(home.rows(), ["1. Host: Which host?, One · A"]);
}

/// The same with words of the user's own, and when the rest is never asked:
/// then the next session opens.
#[gpui::test]
fn a_questionnaire_that_is_cut_short_goes_on(cx: &mut TestAppContext) {
    let mut home = Home::new(cx);
    home.works(ONE);
    let own = "Type something.";
    home.ask(ONE, "p", titled("Port: Which port?", &["80", own]));
    home.ask(TWO, "t", confirm());
    home.questionnaire(ONE, both());
    home.keys("1");
    home.types("eighty");
    home.keys("enter");
    home.ask(ONE, "p2", write("Port: Which port?"));
    assert_eq!(
        home.sent(ONE, 2),
        [json!(["p", own]), json!(["p2", "eighty"])]
    );
    home.redraw();
    assert_eq!(home.talks_to(), "One");
    home.says("Waiting for its next question");
    home.feed(ONE, [Incoming::Ui(feed_event(3, Value::Null))]);
    home.redraw();
    home.redraw();
    assert_eq!(home.talks_to(), "Two");
}

/// S22, L24: a list that takes several is answered here: a press marks one,
/// once even with a double click, and the button of the list ends it.
#[gpui::test]
fn several_options_are_chosen_here(cx: &mut TestAppContext) {
    let mut home = Home::new(cx);
    home.works(ONE);
    let round = |text: bool, files: bool| {
        let row = |on: bool, name: &str| format!("[{}] {name}", if on { "x" } else { " " });
        let (text, files) = (row(text, "Text"), row(files, "Files"));
        titled(
            "Keep: What?",
            &[&text, &files, "[ ] Links", "Done", "Type something."],
        )
    };
    home.ask(ONE, "a", round(false, false));
    home.ask(TWO, "t", confirm());
    home.click("command-center-row-1");
    home.redraw();
    home.says("Files, not chosen");
    home.double_click("command-center-option-1");
    assert_eq!(home.sent(ONE, 1), [json!(["a", "[ ] Files"])]);
    // Nothing answers before the list comes back.
    home.click("command-center-option-0");
    assert_eq!(home.sent(ONE, 1).len(), 1);
    home.ask(ONE, "b", round(false, true));
    home.redraw();
    home.says("Files, chosen");
    assert_eq!(home.talks_to(), "One");
    home.click("command-center-option-0");
    home.ask(ONE, "c", round(true, true));
    home.redraw();
    home.click("command-center-list-3");
    assert_eq!(
        home.sent(ONE, 3)[1..],
        [json!(["b", "[ ] Text"]), json!(["c", "Done"])]
    );
    home.says("Sent to “One”: Text, Files");
    home.redraw();
    assert_eq!(home.talks_to(), "Two");
}

/// S22: a question that went while the user wrote to it keeps the text, and
/// sends it as a message when asked to.
#[gpui::test]
fn what_was_written_for_a_question_that_went_is_a_message(cx: &mut TestAppContext) {
    let mut home = Home::new(cx);
    home.ask(ONE, "w", write("Name it"));
    home.click("command-center-row-1");
    home.answered_there(ONE, "w", "x");
    home.redraw();
    assert!(
        !home.shows("command-center-send-instead"),
        "nothing written"
    );
    home.click("command-center-message");
    home.types("Rosa");
    home.redraw();
    home.says("no longer waiting");
    home.click("command-center-send");
    home.redraw();
    // Nothing to answer: the button is off.
    home.quiet_about("That question is gone or changed");
    assert_eq!(home.message(), "Rosa");
    home.click("command-center-send-instead");
    assert_eq!(home.sent(ONE, 2), [json!(["w", "x"]), json!("Rosa")]);
    assert_eq!(home.message(), "");
    home.says("Sent to “One”");
}

/// What is written for a session is still for it once one of the options of
/// its question was chosen: the next one doesn't open.
#[gpui::test]
fn with_something_written_an_answer_opens_nobody_else(cx: &mut TestAppContext) {
    let mut home = Home::new(cx);
    home.ask(ONE, "o", confirm());
    home.ask(TWO, "t", confirm());
    home.click("command-center-row-1");
    home.click("command-center-message");
    home.types("then the tests");
    home.click("command-center-no");
    home.redraw();
    assert_eq!(home.sent(ONE, 1), [json!(["o", false])]);
    home.says("Sent to “One”");
    assert_eq!(home.talks_to(), "One");
    assert_eq!(home.message(), "then the tests");
    assert!(!home.shows("command-center-no"), "it was answered");
    home.keys("enter");
    assert_eq!(home.sent(ONE, 2)[1], json!("then the tests"));
    assert!(home.sent(TWO, 0).is_empty());
}

/// S22: Later says so, and is undone: the session is back in its place, open.
#[gpui::test]
fn later_is_undone(cx: &mut TestAppContext) {
    let mut home = Home::new(cx);
    home.all_ask(confirm);
    home.keys("1");
    home.click("command-center-later");
    home.says("“One” waits for later");
    assert!(home.rows()[2].contains("One"));
    home.after(20_000);
    home.click("command-center-undo");
    home.redraw();
    home.says("1 of 3 for you");
    assert_eq!(home.talks_to(), "One");
    assert!(!home.shows("command-center-undo"));
    for n in [ONE, TWO, THREE] {
        assert!(home.sent(n, 0).is_empty());
    }
}
