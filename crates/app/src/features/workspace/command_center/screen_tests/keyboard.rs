//! S19, S20: everything with the keyboard, the way here and back, and what
//! the search finds.

use super::*;

#[cfg(target_os = "macos")]
const SHORTCUT: &str = "cmd-shift-h";
#[cfg(not(target_os = "macos"))]
const SHORTCUT: &str = "ctrl-shift-h";

#[cfg(target_os = "macos")]
const FOCUS_MESSAGE: &str = "cmd-l";
#[cfg(not(target_os = "macos"))]
const FOCUS_MESSAGE: &str = "ctrl-shift-l";

impl Home {
    /// The cards a search for `text` leaves.
    pub(super) fn finds(&mut self, text: &str) -> Vec<String> {
        self.click("command-center-find");
        self.keys(SELECT_ALL);
        self.keys("backspace");
        self.types(text);
        self.redraw();
        self.labels("command-center-card")
    }
}

/// S19: with nothing written, a number opens that session of the list and
/// another one goes to that option, which Enter sends. With something written
/// it is text.
#[gpui::test]
fn numbers_choose_a_session_and_an_option(cx: &mut TestAppContext) {
    let mut home = Home::new(cx);
    home.ask(ONE, "o", select(&["Here", "There", "Type something."]));
    home.ask(TWO, "t", select(&["Up", "Down"]));
    home.types("on 2");
    assert_eq!(home.message(), "on 2");
    home.says("2 sessions need you");
    home.keys(SELECT_ALL);
    home.keys("backspace 2");
    home.says("2 of 2 for you");
    assert_eq!(home.message(), "");
    home.keys("2");
    assert!(home.sent(TWO, 0).is_empty(), "it only goes there");
    home.keys("enter");
    assert_eq!(home.sent(TWO, 1), [json!(["t", "Down"])]);
    home.says("1 of 1 for you");
    home.keys("1 enter");
    assert_eq!(home.sent(ONE, 1), [json!(["o", "Here"])]);
    assert_eq!(home.message(), "");
}

/// A question to write an answer to has no options: a number is text.
#[gpui::test]
fn a_number_is_part_of_an_answer(cx: &mut TestAppContext) {
    let mut home = Home::new(cx);
    home.ask(ONE, "w", write("Which port?"));
    home.keys("1");
    home.says("Which port?");
    home.types("8080");
    home.keys("enter");
    assert_eq!(home.sent(ONE, 1), [json!(["w", "8080"])]);
}

/// Past nine there is no key for them, so no number is drawn or said.
#[gpui::test]
fn only_nine_have_a_number(cx: &mut TestAppContext) {
    let mut home = Home::new(cx);
    let options: Vec<String> = (1..=11).map(|n| format!("Port {n}")).collect();
    let options: Vec<&str> = options.iter().map(String::as_str).collect();
    home.ask(ONE, "o", select(&options));
    home.keys("1");
    assert!(home.shows("command-center-option-key-9"));
    assert!(!home.shows("command-center-option-key-10"));
}

/// S19: once something was sent, or the last question answered, the keyboard
/// is in the field; so it is after the key that focuses the message.
#[gpui::test]
fn the_keyboard_ends_in_the_field(cx: &mut TestAppContext) {
    let mut home = Home::new(cx);
    home.ask(ONE, "o", select(&["Here", "There"]));
    home.keys("1 1 enter");
    assert_eq!(home.sent(ONE, 1), [json!(["o", "Here"])]);
    home.says("No session needs you");
    home.types("7 to go");
    assert_eq!(home.message(), "7 to go");

    // Send, with the keyboard on it.
    home.target("command-center-target-1");
    home.keys("tab tab tab enter");
    assert_eq!(home.sent(TWO, 1), [json!("7 to go")]);
    home.types("and more");
    assert_eq!(home.message(), "and more");

    home.click("command-center-find");
    home.keys(FOCUS_MESSAGE);
    home.types("!");
    assert_eq!(home.message(), "and more!");
}

/// S19: the shortcut shows the Command center from any tab, and goes back to
/// the one the user was on, with the keyboard where it was. When that one was
/// closed it stays.
#[gpui::test]
fn the_shortcut_comes_and_goes(cx: &mut TestAppContext) {
    let mut home = Home::new(cx);
    home.at_tab(12);
    let composer = home.agents[TWO].read_with(&home.cx, |agent, _| agent.composer().clone());
    home.types("half a");
    let written =
        |home: &mut Home| composer.read_with(&home.cx, |text, _| text.value().to_string());
    assert_eq!(written(&mut home), "half a");
    home.keys(SHORTCUT);
    assert!(at_home(&home.workspace, &mut home.cx));
    home.types("hello");
    assert_eq!(home.message(), "hello");
    home.keys(SHORTCUT);
    assert!(!at_home(&home.workspace, &mut home.cx));
    home.types(" thought");
    assert_eq!(written(&mut home), "half a thought");

    home.keys(SHORTCUT);
    act(&home.workspace, &mut home.cx, |ws, _, cx| {
        for space in &mut ws.spaces {
            space.tabs.retain(|tab| tab.id != 12);
            space.active = 0;
        }
        cx.notify();
    });
    home.keys(SHORTCUT);
    assert!(at_home(&home.workspace, &mut home.cx), "it is gone");
    assert_eq!(home.message(), "hello");
}

/// S20: the search finds by workspace, question and subagent too, folded or
/// not. Enter chooses the first one and Down goes to the map.
#[gpui::test]
fn a_search_finds_what_a_session_is_about(cx: &mut TestAppContext) {
    let mut home = Home::with_quiet(cx, 3);
    home.ask(ONE, "o", select(&["Here"]));
    home.subagents(
        TWO,
        &[
            ("a", "Look", "running"),
            ("b", "Read", "running"),
            ("c", "List", "running"),
            ("d", "Paint the fence", "running"),
        ],
    );
    let found = home.finds("where to");
    assert!(found.len() == 1 && found[0].contains("One"), "{found:?}");
    let found = home.finds("b");
    assert!(found.len() == 1 && found[0].contains("Three"), "{found:?}");
    let found = home.finds("quiet 2");
    assert_eq!(found, ["Quiet 2, not opened yet, A"]);
    home.finds("nobody");
    home.says("Nothing matches “nobody”");

    // Its card would only count that one.
    let found = home.finds("fence");
    assert!(found.len() == 1 && found[0].contains("Two"), "{found:?}");
    let agents = home.labels("command-center-map-agent");
    assert!(agents.iter().any(|agent| agent.contains("Paint the fence")));
    home.keys("enter");
    home.redraw();
    assert_eq!(home.talks_to(), "Two ↳ Explore 4");

    home.finds("quiet");
    home.keys("down");
    home.redraw();
    assert!(home.active().starts_with("Quiet 0"), "{}", home.active());
    home.keys("right enter");
    home.redraw();
    assert_eq!(home.talks_to(), "Quiet 1");
    assert_eq!(home.started.get(), 0, "it only looks");

    // Esc empties it first, and then leaves the chosen one.
    home.finds("quiet 2");
    home.keys("enter");
    home.click("command-center-find");
    home.keys("escape");
    home.redraw();
    assert_eq!(home.talks_to(), "Quiet 2");
    assert_eq!(home.labels("command-center-card").len(), 6, "all again");
    home.keys("escape");
    home.redraw();
    assert_eq!(home.talks_to(), "New session in A");
}
