//! L63: what the session already sent about its question helps to answer it:
//! which one of the questionnaire it is, and what each option means.

use super::*;

const WHERE: &str = "Where do the drafts live?";
const WHAT: &str = "What do we keep?";

impl Home {
    /// `n`'s feed: its session waits on these questions, asked in one go.
    pub(super) fn questionnaire(&mut self, n: usize, questions: Value) {
        let agent = self.agents[n].clone();
        self.cx
            .update(|_, cx| agent.update(cx, |agent, _| agent.open_feed()));
        self.feed(n, [Incoming::Ui(feed_event(2, pending(questions)))]);
        self.redraw();
    }
}

/// What the feed says while a session waits on these questions.
fn pending(questions: Value) -> Value {
    let first = questions[0].clone();
    json!({"kind": "questionnaire", "tool": "ask_user_question",
        "toolCallId": "t", "question": first["question"], "header": first["header"],
        "options": first["options"], "multi": first["multi"], "custom": true,
        "questions": questions, "promptKind": null, "terminalOnly": true,
        "openedAt": "2026-12-25T10:00:00.000Z"})
}

pub(super) fn titled(title: &str, options: &[&str]) -> UiMethod {
    UiMethod::Select {
        title: title.into(),
        options: options.iter().map(|option| (*option).into()).collect(),
    }
}

fn two(second: &str) -> Value {
    json!([
        {"question": WHAT, "header": "Keep", "multi": true, "custom": true, "options": [
            {"label": "Text", "description": "What was written"},
            {"label": "Files", "description": null},
        ]},
        {"question": second, "header": "Drafts", "multi": false, "custom": true, "options": [
            {"label": "Disk", "description": "They survive a restart"},
            {"label": "Memory", "description": "They are lost on quit"},
        ]},
    ])
}

/// Its place among the questions, what each option means and how it would
/// look. A click still answers with the option, word for word.
#[gpui::test]
fn a_question_says_what_its_options_mean(cx: &mut TestAppContext) {
    let mut home = Home::new(cx);
    let args = json!({"questions": [{"question": WHAT}, {"question": WHERE, "options": [
        {"label": "Disk", "preview": "drafts/one.json"}, {"label": "Memory"},
    ]}]});
    let call = json!({"type": "tool_execution_start", "toolCallId": "t",
        "toolName": "ask_user_question", "args": args});
    home.feed(ONE, [event(call)]);
    let title = format!("Drafts: {WHERE}");
    home.ask(
        ONE,
        "a",
        titled(&title, &["Disk", "Memory", "Type something."]),
    );
    home.redraw();
    home.click("command-center-card-0");
    home.redraw();
    // Until its session says more, the question alone.
    home.says("Disk");
    home.quiet_about("They survive a restart");
    home.quiet_about("Question 2 of 2");

    home.questionnaire(ONE, two(WHERE));
    home.says("Question 2 of 2");
    home.says("Disk, They survive a restart");
    home.says("drafts/one.json");
    home.says("Memory, They are lost on quit");
    home.quiet_about("What was written");
    home.click("command-center-option-0");
    assert_eq!(home.sent(ONE, 1), [json!(["a", "Disk"])]);
}

/// Of two questions that read the same, or with none that does, nothing is
/// said that may be of another one.
#[gpui::test]
fn a_question_that_matches_no_single_one_says_nothing_more(cx: &mut TestAppContext) {
    let mut home = Home::new(cx);
    let title = format!("Drafts: {WHERE}");
    home.ask(ONE, "a", titled(&title, &["Disk", "Memory"]));
    home.redraw();
    home.click("command-center-card-0");
    home.questionnaire(ONE, two("Another one?"));
    home.says("Disk");
    home.quiet_about("They survive a restart");
    home.quiet_about(" of 2");
}

/// A list that takes several is shown with what is marked and what each option
/// means. One that waits in the terminal is answered in its own tab.
#[gpui::test]
fn a_list_that_takes_several_is_shown(cx: &mut TestAppContext) {
    let mut home = Home::new(cx);
    let rows = ["[x] Text", "[ ] Files", "Done", "Type something."];
    home.ask(ONE, "a", titled(&format!("Keep: {WHAT}"), &rows));
    home.redraw();
    home.click("command-center-card-0");
    home.questionnaire(ONE, two(WHERE));
    home.says("Question 1 of 2");
    home.says("Text, What was written, chosen");
    home.says("Files, not chosen");
    home.quiet_about("in its own tab");
    assert!(home.sent(ONE, 0).is_empty());

    home.questionnaire(TWO, two(WHERE));
    past_the_grace(&mut home.cx);
    home.redraw();
    home.click("command-center-card-1");
    home.redraw();
    home.says("Files, not chosen");
    home.says("It takes several options at once");
    assert!(!home.shows("command-center-option-0"));
}

/// S30: what the agent said about the question it asks, over its options and
/// only what it said. The long texts are cut until the user asks for them, so
/// the options stay in sight.
#[gpui::test]
fn a_question_says_what_the_agent_told_about_it(cx: &mut TestAppContext) {
    let mut home = Home::new(cx);
    home.cx.simulate_resize(size(px(1440.), px(900.)));
    let options = ["Disk", "Memory", "Both of them", "Type something."];
    home.ask(ONE, "a", titled(&format!("Drafts: {WHERE}"), &options));
    home.redraw();
    home.click("command-center-row-1");
    // A Gentle Shell that says nothing about it.
    home.questionnaire(ONE, two(WHERE));
    home.quiet_about("What is happening");

    let long = |start: &str| format!("{start} {}the end", "and on ".repeat(60));
    let mut asks = two(WHERE);
    asks[0]["context"] = json!({"happening": "This is of the other one", "done": null,
        "risk": null, "recommendation": null, "ifUnanswered": null});
    asks[1]["context"] = json!({"happening": long("Drafts get lost"), "done": null,
        "risk": long("Old ones"), "recommendation": "Disk", "ifUnanswered": long("I wait")});
    home.feed(ONE, [Incoming::Ui(feed_event(3, pending(asks)))]);
    home.redraw();
    for says in [
        "What is happening",
        "Drafts get lost",
        "What can go wrong",
        "What it recommends",
        "If you don’t answer",
    ] {
        home.says(says);
    }
    for not in ["What was done", "This is of the other one", "the end"] {
        home.quiet_about(not);
    }
    let screen = home.bounds("command-center");
    for part in ["command-center-option-0", "command-center-option-2"] {
        let at = home.bounds(part);
        assert!(
            at.top() >= screen.top() && at.bottom() <= screen.bottom(),
            "{part} {at:?}"
        );
    }
    home.cx.simulate_resize(size(px(1440.), px(2000.)));
    home.redraw();
    home.click("command-center-about-more");
    home.redraw();
    home.says("the end");
    home.click("command-center-about-more");
    home.redraw();
    home.quiet_about("the end");
    home.click("command-center-option-0");
    assert_eq!(home.sent(ONE, 1), [json!(["a", "Disk"])]);
}

/// With all it can say about it, every option and what is under them comes in
/// sight as the keyboard gets there, whatever the window and the interface
/// size. The next question is read from its top.
#[gpui::test]
fn the_keyboard_brings_every_option_in_sight(cx: &mut TestAppContext) {
    let mut home = Home::new(cx);
    let labels = ["One way", "Two ways", "Three ways", "Four ways"];
    let options = [&labels[..], &["Type something."]].concat();
    home.ask(ONE, "a", titled(&format!("Drafts: {WHERE}"), &options));
    home.ask(TWO, "t", titled("Another?", &["Up"]));
    let long = "what there is to know about it, ".repeat(9);
    let means = labels.map(|label| json!({"label": label, "description": &long[..90]}));
    let asks = json!([{"question": WHERE, "header": "Drafts", "multi": false, "custom": true,
        "options": means, "context": {"happening": long, "done": long, "risk": long,
        "recommendation": long, "ifUnanswered": long}}]);
    home.questionnaire(ONE, asks);
    for (width, height, scale) in [
        (1440., 900., 1.),
        (1440., 900., 1.5),
        (800., 600., 1.),
        (560., 600., 1.5),
    ] {
        let what = format!("{width}x{height} at {scale}");
        home.cx.simulate_resize(size(px(width), px(height)));
        home.cx
            .update(|_, cx| gpui_kit::component::Theme::global_mut(cx).font_size = px(16. * scale));
        let settle = |home: &mut Home| (0..4).for_each(|_| home.redraw());
        let seen = |home: &mut Home, part: &'static str| {
            let (screen, at) = (home.bounds("command-center"), home.bounds(part));
            assert!(
                at.top() >= screen.top() && at.bottom() <= screen.bottom(),
                "{what}: {part} {at:?} in {screen:?}"
            );
        };
        home.keys("escape");
        settle(&mut home);
        home.keys("1");
        settle(&mut home);
        seen(&mut home, "command-center-title");
        home.keys("4");
        settle(&mut home);
        seen(&mut home, "command-center-option-3");
        home.keys("1");
        settle(&mut home);
        seen(&mut home, "command-center-option-0");
        home.keys("4 tab tab");
        settle(&mut home);
        seen(&mut home, "command-center-later");
        // Any letter goes on in the field.
        home.types("x");
        settle(&mut home);
        seen(&mut home, "command-center-message");
        home.keys("backspace");
    }
    home.keys("escape 1 4 enter");
    (0..4).for_each(|_| home.redraw());
    assert_eq!(home.sent(ONE, 1), [json!(["a", "Four ways"])]);
    assert_eq!(home.talks_to(), "Two");
    let (screen, title) = (
        home.bounds("command-center"),
        home.bounds("command-center-title"),
    );
    assert!(title.top() >= screen.top(), "{title:?} in {screen:?}");
}

/// The same for a choice, whose dialog has the question alone for a title.
#[gpui::test]
fn a_choice_says_what_the_agent_told_about_it(cx: &mut TestAppContext) {
    let mut home = Home::new(cx);
    home.ask(ONE, "a", titled(WHERE, &["Disk", "Memory"]));
    home.redraw();
    home.click("command-center-row-1");
    let mut choice = pending(json!([{"question": WHERE, "header": null, "multi": false,
        "custom": true, "options": [], "context": {"happening": "Drafts get lost", "done": null,
        "risk": null, "recommendation": null, "ifUnanswered": null}}]));
    choice["kind"] = json!("choice");
    let agent = home.agents[ONE].clone();
    home.cx
        .update(|_, cx| agent.update(cx, |agent, _| agent.open_feed()));
    home.feed(ONE, [Incoming::Ui(feed_event(2, choice.clone()))]);
    home.redraw();
    home.says("Drafts get lost");
    choice["questions"][0]["question"] = json!("Another one?");
    home.feed(ONE, [Incoming::Ui(feed_event(3, choice))]);
    home.redraw();
    home.quiet_about("Drafts get lost");
}

/// The cards the app knows are read in its language, in the list, in the
/// panel and in what it says went, and answer with the agent's own option,
/// byte for byte. One it doesn't know is shown as it came.
#[gpui::test]
fn a_known_card_is_in_the_users_language(cx: &mut TestAppContext) {
    let trust = "Trust this folder? It has its own Claude settings, which can run commands on this \
        computer.\n/repo";
    let mut home = Home::new(cx);
    home.cx
        .update(|_, cx| crate::shared::language::use_for_test("es", cx));
    home.ask(
        ONE,
        "a",
        titled(
            "Allow Write? /w/a.txt",
            &["Allow once", "Allow for this session", "Deny"],
        ),
    );
    home.ask(TWO, "b", titled(trust, &["Trust", "Don't trust"]));
    home.ask(
        THREE,
        "c",
        titled("Allow Write? /w/a.txt", &["Allow once", "Remember"]),
    );
    home.redraw();
    home.says("1. ¿Permitir Write? /w/a.txt");
    home.says("2. ¿Confías en esta carpeta?");
    home.says("3. Allow Write? /w/a.txt");
    home.click("command-center-row-1");
    home.redraw();
    for shown in [
        "¿Permitir Write? /w/a.txt",
        "Permitir una vez",
        "Permitir durante esta sesión",
        "Denegar",
    ] {
        home.says(shown);
    }
    home.quiet_about("Allow");
    home.click("command-center-option-1");
    assert_eq!(home.sent(ONE, 1), [json!(["a", "Allow for this session"])]);
    // The next one opens, under what went.
    home.redraw();
    home.says("Permitir durante esta sesión");
    home.says("Tiene sus propios ajustes de Claude");
    home.says("No confiar");
    home.quiet_about("Trust");
    home.click("command-center-option-1");
    assert_eq!(home.sent(TWO, 1), [json!(["b", "Don't trust"])]);
    home.redraw();
    home.says("Allow Write? /w/a.txt");
    home.says("Allow once");
    home.says("Remember");
    home.click("command-center-option-0");
    assert_eq!(home.sent(THREE, 1), [json!(["c", "Allow once"])]);
}
