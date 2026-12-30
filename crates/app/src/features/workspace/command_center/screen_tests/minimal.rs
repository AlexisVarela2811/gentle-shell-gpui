//! S4: the minimal view of the map, where each card is only its head.

use gentle_core::command_center::CARD_HEAD;
use gpui_kit::{Bounds, Pixels};

use super::super::super::view::tests::isolated;
use super::*;

const MINIMAL: &str = "command-center-minimal";
const AGENTS: &str = "command-center-map-agent";
const CARDS: [&str; 3] = [
    "command-center-card-0",
    "command-center-card-1",
    "command-center-card-2",
];

impl Home {
    /// Everything a card may have under its head: THREE has tasks and four
    /// subagents, and one that isn't on the map wrote to ONE.
    fn full(cx: &mut TestAppContext) -> Self {
        let mut home = Self::pair(cx);
        home.cx.simulate_resize(size(px(1500.), px(2000.)));
        home.works(THREE);
        home.tasks(THREE, &[("Check it", "in_progress", None)]);
        let agents = ["a", "b", "c", "d"].map(|id| (id, "Look", "running"));
        home.subagents(THREE, &agents);
        home.is_written(ONE, "s9", "Tell me when it ends");
        home
    }

    /// The session `from` writes to `n`.
    fn is_written(&mut self, n: usize, from: &str, text: &str) {
        let about = json!({"senderSessionId": from, "correlationId": text, "message": text});
        let kind = "gentle-agents.orchestrator-message";
        self.hears(n, kind, "Session message", about);
        self.redraw();
    }

    /// Presses the button of the view, which says what it is now.
    fn minimal(&mut self, on: bool) {
        self.click(MINIMAL);
        self.redraw();
        self.is_minimal(on);
    }

    #[track_caller]
    fn is_minimal(&mut self, on: bool) {
        let button = nodes(MINIMAL, &mut self.cx).remove(0);
        assert_eq!(button["aria"]["label"], "Minimal view");
        let says = if on { "True" } else { "False" };
        assert_eq!(button["aria"]["toggled"], says);
    }

    fn cards(&mut self) -> [Bounds<Pixels>; 3] {
        CARDS.map(|card| self.bounds(card))
    }
}

/// A card is only its icon, its title, its project and its state, and the
/// normal view comes back as it was, with what the user folded.
#[gpui::test]
fn each_card_is_only_its_head(cx: &mut TestAppContext) {
    let mut home = Home::full(cx);
    home.subagents(TWO, &[("z", "Look", "running")]);
    home.click("command-center-agents-fold-1");
    home.click("command-center-agents-more-2");
    home.redraw();
    let before = (home.cards(), home.bounds("command-center-box-0"));
    let heard = home.labels("command-center-card");
    assert!(before.0[0].size.height > px(CARD_HEAD));
    assert_eq!(home.labels(AGENTS).len(), 4);
    assert!(heard.iter().any(|card| card.contains("Tell me")));

    home.is_minimal(false);
    home.minimal(true);
    for card in home.cards() {
        assert_eq!(card.size.height, px(CARD_HEAD));
    }
    assert!(home.bounds("command-center-box-0").size.height < before.1.size.height);
    assert!(home.labels(AGENTS).is_empty());
    for part in [
        "command-center-agents-more-1",
        "command-center-agents-more-2",
        "command-center-agents-fold-1",
        "command-center-agents-fold-2",
        "command-center-line-agent-2-0",
        "command-center-bar-2",
    ] {
        assert!(!home.shows(part), "{part}");
    }
    assert_eq!(
        home.labels("command-center-card"),
        [
            "One, idle, A",
            "Three, working, B",
            "Two, 1 subagent working, A"
        ]
    );
    // Nor does a search bring them, but it still finds one of them.
    assert_eq!(home.finds("Look").len(), 2);
    assert!(home.labels(AGENTS).is_empty());
    home.keys("enter");
    home.redraw();
    assert!(
        home.talks_to().contains(" ↳ Explore"),
        "{}",
        home.talks_to()
    );
    home.keys("escape");
    assert_eq!(home.finds("").len(), 3);

    home.minimal(false);
    assert_eq!(home.labels("command-center-card"), heard);
    let after = (home.cards(), home.bounds("command-center-box-0"));
    assert_eq!(after, before);
}

/// What came of a notice isn't on the card either, and is there again after.
#[gpui::test]
fn no_card_has_the_mark_of_its_notice(cx: &mut TestAppContext) {
    let tool = "orchestrator_send_message";
    let mut wrote = vec![json!({"role": "user", "content": "Tell them"})];
    for to in ["s2", "s9"] {
        let args = json!({"recipient_session_id": to, "message": "Green", "reason": "r"});
        let call = json!({"type": "toolCall", "id": to, "name": tool, "arguments": args});
        wrote.push(json!({"role": "assistant", "content": [call]}));
        wrote.push(
            json!({"role": "toolResult", "toolCallId": to, "toolName": tool,
            "content": [{"type": "text", "text": "ok"}],
            "details": {"error": "not accepted"}}),
        );
    }
    let mut home = Home::pair(cx);
    home.attached_to(ONE, "s1", wrote.into());
    home.titled(ONE, "One");
    let one = |home: &mut Home| home.labels("command-center-card").remove(0);
    let marked = one(&mut home);
    assert!(marked.contains("2 failed"), "{marked}");
    home.minimal(true);
    assert_eq!(one(&mut home), "One, idle, A");
    assert_eq!(home.cards()[0].size.height, px(CARD_HEAD));
    home.minimal(false);
    assert_eq!(one(&mut home), marked);
}

/// Choosing a subagent marks the card of its session, and unfolds nothing for
/// when the normal view is back.
#[gpui::test]
fn a_chosen_subagent_leaves_the_folds_as_they_were(cx: &mut TestAppContext) {
    let mut home = Home::full(cx);
    home.click("command-center-agents-fold-2");
    home.redraw();
    home.minimal(true);
    home.target("command-center-target-2-0");
    home.redraw();
    assert!(home.talks_to().starts_with("Three ↳ "));
    let chosen = home.heard_of("command-center-card").into_iter();
    let chosen: Vec<_> = chosen.filter(|(_, chosen)| *chosen).collect();
    assert_eq!(chosen, [("Three, working, B".to_owned(), true)]);
    home.minimal(false);
    assert!(home.labels(AGENTS).is_empty());
    assert!(home.shows("command-center-agents-more-2"));
}

/// Tab reaches the button between the search and the map. The arrows go from
/// card to card, and from a subagent to its card when the view changes.
#[gpui::test]
fn the_arrows_only_find_cards(cx: &mut TestAppContext) {
    let mut home = Home::full(cx);
    home.click("command-center-find");
    home.keys("tab tab home right right down down");
    home.redraw();
    assert!(home.active().starts_with("Explore "), "{}", home.active());
    home.keys("shift-tab enter");
    home.redraw();
    home.is_minimal(true);
    home.keys("tab");
    home.redraw();
    assert_eq!(home.active(), "Three, working, B");
    for keys in ["down", "up", "-", "end"] {
        home.keys(keys);
        home.redraw();
        assert_eq!(home.active(), "Three, working, B", "{keys}");
    }
    home.keys("left");
    home.redraw();
    assert!(home.active().starts_with("Two, "), "{}", home.active());
    // Minus folded nothing.
    home.minimal(false);
    assert_eq!(home.labels(AGENTS).len(), 3);
}

/// A message to a subagent is only written under the map: no light waits for
/// a way, on its way or not when the view changes, and no frame is asked for.
/// The ones between sessions go as ever.
#[gpui::test]
fn no_light_waits_for_a_subagent(cx: &mut TestAppContext) {
    let mut home = Home::full(cx);
    home.moving();
    let light = "command-center-light-0";
    let asks = |home: &mut Home, text: &str| {
        let about = json!({"taskId": "a", "agent": "explore", "kind": "query", "requestId": text});
        let text = format!("Subagent explore asks:\nTask ID: a\nRequest ID: q\nQuestion: {text}");
        home.hears(THREE, "gentle-agents.message", &text, about);
        home.redraw();
    };
    asks(&mut home, "Which one?");
    home.after(100);
    assert!(home.shows(light));
    home.minimal(true);
    // Once the cards are in their place.
    home.after(400);
    assert!(!home.shows(light));
    assert_eq!(home.frames(), 0);

    asks(&mut home, "And now?");
    let latest = home.labels("command-center-latest");
    assert_eq!(latest, ["Explore 1 to Three: And now?"]);
    // Its words come in under the map, and nothing else moves.
    home.after(230);
    assert!(!home.shows(light));
    assert_eq!(home.frames(), 0);
    // Nor did it wait for the normal view.
    home.minimal(false);
    home.after(100);
    assert!(!home.shows(light));
    home.minimal(true);
    home.after(400);

    home.is_written(TWO, "s1", "Take the memory code");
    home.after(100);
    assert!(home.shows(light) && home.frames() > 0);
}

/// The button is always whole in the header, whatever its width and the size
/// of the interface; how many sessions there are yields before the search.
#[gpui::test]
fn the_button_fits_in_the_header(cx: &mut TestAppContext) {
    let mut home = Home::full(cx);
    for scale in [0.8, 1., 1.5] {
        // From the least the window has.
        for width in [720., 900., 1200., 1800.] {
            let what = format!("{width} px at {scale}");
            home.resized(width, 900., scale);
            let px = |at_100: f32| px(at_100 * scale);
            let [map, find, button, count] = [
                "command-center-map",
                "command-center-find",
                MINIMAL,
                "command-center-map-count",
            ]
            .map(|part| home.bounds(part));
            assert!((button.size.width - px(28.)).abs() < px(1.), "{what}");
            assert!(button.right() <= map.right(), "{what}: {button:?} {map:?}");
            assert!(find.right() <= button.left(), "{what}: {find:?} {button:?}");
            assert!(count.right() <= find.left(), "{what}: {count:?} {find:?}");
            assert!(find.size.width >= px(119.), "{what}: {find:?}");
            if count.size.width > px(1.) {
                assert!((find.size.width - px(240.)).abs() < px(1.), "{what}");
            }
            assert!(home.shows("command-center-card-0"), "{what}");
        }
    }
}

/// It is saved with the app's settings, and there when the app opens again.
#[gpui::test]
fn the_view_is_remembered(cx: &mut TestAppContext) {
    if isolated(
        "features::workspace::command_center::screen_tests::minimal::the_view_is_remembered",
    ) {
        return;
    }
    let path = crate::shared::themes::store_path().unwrap();
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, r#"{"chatWidth": "full"}"#).unwrap();
    let saved =
        || -> Value { serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap() };
    let mut home = Home::new(cx);
    home.redraw();
    home.is_minimal(false);
    home.minimal(true);
    let on = json!({"chatWidth": "full", "commandCenterMinimal": true});
    assert_eq!(saved(), on);

    let mut home = Home::new(cx);
    home.redraw();
    home.is_minimal(true);
    home.minimal(false);
    assert_eq!(saved()["commandCenterMinimal"], false);

    std::fs::write(&path, r#"{"commandCenterMinimal": "yes"}"#).unwrap();
    let mut home = Home::new(cx);
    home.redraw();
    home.is_minimal(false);
}
