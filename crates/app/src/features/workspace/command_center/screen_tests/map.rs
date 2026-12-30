//! The map of the Command center: a box per machine, what it shows of each
//! session, how it folds, finds and chooses them, and that nothing moves under the pointer.

use gpui_kit::{Bounds, Pixels, ScrollDelta, ScrollEvent, point};

use pi_rpc::remote::relay::{Activity, SessionInfo};

use super::super::super::all_sessions::tests::{Served, listed, serve};
use super::super::tests::{change_saved, saved_agent};
use super::loading::asleep;
use super::*;

impl Home {
    /// Workspace A with `count` more tabs, not built, called "Quiet 0" on.
    pub(super) fn with_quiet(cx: &mut TestAppContext, count: usize) -> Self {
        let mut home = Self::new(cx);
        home.quiet(count);
        home
    }

    pub(super) fn quiet(&mut self, count: usize) {
        act(&self.workspace, &mut self.cx, |ws, _, cx| {
            for n in 0..count {
                ws.spaces[0].tabs.push(saved_agent(100 + n));
                change_saved(ws, 100 + n, |pane| pane.title = Some(format!("Quiet {n}")));
            }
            cx.notify();
        });
    }

    /// The first `count` "Quiet" ones are asleep, so they fold, once this
    /// computer's server lists what this gives.
    pub(super) fn sleeping(&mut self, count: usize) -> Vec<SessionInfo> {
        let id = |n: usize| format!("quiet-{n}");
        act(&self.workspace, &mut self.cx, |ws, _, _| {
            for n in 0..count {
                change_saved(ws, 100 + n, |pane| pane.served = Some(id(n)));
            }
        });
        (0..count).map(|n| asleep(&id(n))).collect()
    }

    /// [`Self::with_quiet`], all of them asleep: only One, Two and Three have
    /// a card.
    pub(super) fn with_folded(cx: &mut TestAppContext, count: usize) -> (Self, Served) {
        let mut home = Self::with_quiet(cx, count);
        let here = home.sleeping(count);
        let served = serve(here, Vec::new(), &mut home.cx);
        home.redraw();
        (home, served)
    }

    /// Twelve more sessions of this computer, with no tab, work: they take all
    /// the room for cards, so whichever has nothing going on folds.
    pub(super) fn no_room(&mut self) -> Served {
        let busy = |n: usize| listed(&format!("busy {n}"), Activity::Working, Some("/srv/app"));
        let served = serve((0..12).map(busy).collect(), Vec::new(), &mut self.cx);
        self.redraw();
        served
    }

    /// `n`'s subagents, as its agent reports them: id, label and status.
    pub(super) fn subagents(&mut self, n: usize, subagents: &[(&str, &str, &str)]) {
        let tasks: Vec<Value> = subagents
            .iter()
            .map(|(id, label, status)| {
                json!({"summary": {"id": id, "agent": "explore", "label": label,
                    "status": status, "lastStep": format!("reading {id}.ts")}})
            })
            .collect();
        let activity = json!({"schema": "gentle-agents.activity/v1", "summary": {},
            "tasks": tasks});
        let widget = UiMethod::SetWidget {
            key: "gentle-agents".into(),
            lines: Some(vec![activity.to_string()]),
            placement: None,
        };
        self.ask(n, "a", widget);
        self.redraw();
    }

    /// `n`'s session is at work.
    pub(super) fn works(&mut self, n: usize) {
        self.feed(n, [event(json!({"type": "agent_start"}))]);
        self.redraw();
    }

    /// What the map folds shows in pills, or folds again.
    pub(super) fn unfold(&mut self) {
        self.click("command-center-fold-here");
        self.redraw();
    }

    /// The labels of what `kind` a screen reader finds in the map.
    pub(super) fn labels(&mut self, kind: &str) -> Vec<String> {
        let heard = self.heard_of(kind).into_iter();
        heard.map(|(label, _)| label).collect()
    }

    pub(super) fn redraw(&mut self) {
        act(&self.workspace, &mut self.cx, |_, _, cx| cx.notify());
    }

    /// What a screen reader hears of the map's rows whose id has `kind`, and
    /// whether each is selected.
    pub(super) fn heard_of(&mut self, kind: &str) -> Vec<(String, bool)> {
        let nodes = nodes(kind, &mut self.cx).into_iter();
        let mut heard: Vec<_> = nodes
            .map(|node| {
                let label = node["aria"]["label"].as_str().unwrap().to_owned();
                (label, node["aria"]["selected"] == json!(true))
            })
            .collect();
        heard.sort();
        heard
    }

    /// The card or the pill a screen reader finds as selected.
    fn selected(&mut self) -> Vec<String> {
        let mut cards = self.heard_of("command-center-card");
        cards.extend(self.heard_of("command-center-pill"));
        cards
            .into_iter()
            .filter(|(_, selected)| *selected)
            .map(|(label, _)| label)
            .collect()
    }

    #[track_caller]
    pub(super) fn bounds(&mut self, part: &'static str) -> Bounds<Pixels> {
        let bounds = self.cx.debug_bounds(part);
        bounds.unwrap_or_else(|| panic!("no {part}"))
    }

    pub(super) fn point_at(&mut self, part: &'static str) {
        let at = self.bounds(part).center();
        self.cx
            .simulate_mouse_move(at, None::<gpui_kit::MouseButton>, Modifiers::none());
        self.redraw();
    }

    /// The row the arrows are on, as a screen reader hears it.
    pub(super) fn active(&mut self) -> String {
        let tree: Value = serde_json::from_str(&self.heard()).unwrap();
        let at = tree["active_descendant_focus"].as_str().unwrap_or_default();
        let label = &tree["nodes"][at]["aria"]["label"];
        label.as_str().unwrap_or_default().to_owned()
    }

    pub(super) fn titled(&mut self, n: usize, title: &str) {
        let agent = self.agents[n].clone();
        let title = title.to_owned();
        self.cx.update(|_, cx| {
            agent.update(cx, |agent, cx| agent.set_restored_title(Some(title), cx))
        });
        self.redraw();
    }

    /// The last thing `n`'s session said.
    pub(super) fn said(&mut self, n: usize, text: &str) {
        let message = |kind: &str, content: Value| {
            event(json!({"type": kind, "message": {"role": "assistant", "content": content}}))
        };
        let text = json!([{"type": "text", "text": text}]);
        self.feed(
            n,
            [
                message("message_start", json!([])),
                message("message_end", text),
            ],
        );
        self.redraw();
    }

    /// Whether all of `part` is in sight in the map.
    fn in_sight(&mut self, part: &'static str) -> bool {
        let map = self.bounds("command-center-map-rows").dilate(px(1.));
        let part = self.cx.debug_bounds(part);
        part.is_some_and(|part| part.top() >= map.top() && part.bottom() <= map.bottom())
    }

    /// Who the message goes to.
    pub(super) fn talks_to(&mut self) -> String {
        let nodes = nodes("command-center-target", &mut self.cx);
        nodes[0]["aria"]["label"].as_str().unwrap().to_owned()
    }

    pub(super) fn wheel(&mut self, part: &'static str, y: f32) {
        let position = self.bounds(part).center();
        self.cx.simulate_event(ScrollEvent {
            position,
            delta: ScrollDelta::Pixels(point(px(0.), px(y))),
            ..Default::default()
        });
        self.redraw();
    }
}

/// S24: a box per machine, with its open sessions as cards side by side. Each
/// one says its number in the list, its name, its state and its project, and
/// has its subagents inside, hanging from it.
#[gpui::test]
fn a_box_has_its_sessions_side_by_side(cx: &mut TestAppContext) {
    let mut home = Home::new(cx);
    home.ask(TWO, "t", confirm());
    home.redraw();
    home.ask(ONE, "o", select(&["Here", "There"]));
    home.subagents(
        THREE,
        &[
            ("a", "Map auth", "running"),
            ("b", "Old one", "completed"),
            ("c", "Broken", "failed"),
        ],
    );
    home.ask(THREE, "h", confirm());
    home.redraw();
    let system = match std::env::consts::OS {
        "macos" => "macOS",
        _ => "Linux",
    };
    assert_eq!(
        home.labels("command-center-machine"),
        [format!("This computer, {system}, 3 sessions")]
    );
    assert_eq!(
        home.labels("command-center-card"),
        [
            "1. Two, needs you, A",
            "2. One, needs you, A",
            "3. Three, needs you, B",
        ]
    );
    assert_eq!(
        home.labels("command-center-map-agent"),
        [
            "Explore 1, Map auth, working, reading a.ts",
            "Explore 2, Old one, finished, reading b.ts",
            "Explore 3, Broken, failed, reading c.ts",
        ]
    );
    for width in [1500., 440.] {
        home.cx.simulate_resize(size(px(width), px(2000.)));
        home.redraw();
        home.redraw();
        // In the order the app has them, whoever asked first: one row, or one
        // column in a narrow window.
        let two = home.bounds("command-center-card-1");
        let one = home.bounds("command-center-card-0");
        let three = home.bounds("command-center-card-2");
        let machine = home.bounds("command-center-box-0");
        if width > 1000. {
            assert_eq!((two.top(), one.top()), (one.top(), three.top()));
            assert_eq!(two.size, three.size, "as tall as the tallest one");
            assert!(one.right() < two.left() && two.right() < three.left());
            let spine = home.bounds("command-center-spine-0");
            assert!((spine.right() - machine.left()).abs() <= px(1.));
        } else {
            assert_eq!((two.left(), one.left()), (one.left(), three.left()));
            assert!(one.bottom() < two.top() && two.bottom() < three.top());
            assert!(!home.shows("command-center-spine-0"));
        }
        for card in [one, two, three] {
            assert!(machine.contains(&card.origin) && machine.contains(&card.bottom_right()));
        }
        for part in [
            "command-center-agent-2-0",
            "command-center-agent-2-2",
            "command-center-line-agent-2-0",
            "command-center-line-agent-2-2",
        ] {
            let part = home.bounds(part);
            assert!(machine.contains(&part.origin) && machine.contains(&part.bottom_right()));
            assert!(part.top() >= three.bottom() - px(1.), "under its session");
        }
    }
    assert!(!home.shows("command-center-line-agent-0-0"), "it has none");
}

/// S24: what is asleep, and the quiet ones past twelve cards, fold in one line
/// of their machine, which says how many there are of each. It opens in pills
/// and folds again by mouse, and stays so while the screen lives.
#[gpui::test]
fn what_is_quiet_folds_and_unfolds(cx: &mut TestAppContext) {
    let mut home = Home::with_quiet(cx, 14);
    let _served = serve(vec![asleep("nap")], Vec::new(), &mut home.cx);
    home.ask(ONE, "o", confirm());
    home.works(TWO);
    let mut cards = vec!["1. One, needs you, A".to_string()];
    cards.extend((0..9).map(|n| format!("Quiet {n}, not opened yet, A")));
    cards.extend(["Three, idle, B".into(), "Two, working, A".into()]);
    assert_eq!(home.labels("command-center-card"), cards);
    assert!(home.labels("command-center-pill").is_empty());
    let fold = home.labels("command-center-fold");
    assert_eq!(fold, ["Show 5 not opened yet, 1 asleep"]);
    home.point_at("command-center-fold-here");
    let line = home.bounds("command-center-fold-here").top();
    home.unfold();
    let pills = home.labels("command-center-pill");
    assert_eq!(pills.len(), 6);
    assert_eq!(pills[0], "Quiet 10, not opened yet, A");
    assert_eq!(home.bounds("command-center-fold-here").top(), line);
    let fold = home.labels("command-center-fold");
    assert_eq!(fold, ["Fold 5 not opened yet, 1 asleep"]);
    home.at_tab(11);
    home.back_home();
    assert_eq!(home.labels("command-center-pill").len(), 6, "it stays");
    // The second click of a double one doesn't undo the first.
    home.double_click("command-center-fold-here");
    assert!(home.labels("command-center-pill").is_empty());
    home.feed(TWO, [Incoming::Exited(Some(1))]);
    home.redraw();
    let cards = home.labels("command-center-card");
    assert!(cards.contains(&"Two, failed, A".into()), "{cards:?}");
}

/// S4: the search finds a session by its name, folded or not, without taking
/// the keyboard from the message when the screen shows. With none it says so
/// and offers all of them again.
#[gpui::test]
fn a_session_is_found_by_its_name(cx: &mut TestAppContext) {
    let mut home = Home::with_quiet(cx, 15);
    home.types("for the message");
    assert_eq!(home.message(), "for the message");
    let mut all = home.labels("command-center-card");
    let folded = !all.iter().any(|card| card.starts_with("Quiet 13"));
    assert!(all.len() == 12 && folded, "{all:?}");
    home.click("command-center-find");
    home.types("quiet 13");
    home.redraw();
    let cards = home.heard_of("command-center-card");
    assert_eq!(cards, [("Quiet 13, not opened yet, A".to_string(), false)]);
    assert!(home.heard_of("command-center-fold").is_empty());
    // A digit is text there too.
    home.ask(ONE, "o", confirm());
    home.types("1");
    assert!(home.shows("command-center-row-1"), "still the list");
    home.redraw();
    assert!(home.heard_of("command-center-card").is_empty());
    home.says("Nothing matches “quiet 131”");
    home.click("command-center-find-clear");
    home.redraw();
    home.quiet_about("Nothing matches");
    let one = all.iter_mut().find(|card| *card == "One, idle, A");
    *one.unwrap() = "1. One, needs you, A".into();
    all.sort();
    assert_eq!(home.labels("command-center-card"), all);
    assert_eq!(home.message(), "for the message");
    // The keyboard stays in the search, to look for another one.
    home.types("two");
    home.redraw();
    assert_eq!(home.heard_of("command-center-card").len(), 1);
    home.says("Two, idle, A");
}

/// S3, S6: choosing a card is choosing the session, for the map, the list
/// and the message alike, by mouse, by keyboard and by assistive technology.
/// It sends nothing, and a second click changes nothing.
#[gpui::test]
fn a_card_chooses_its_session(cx: &mut TestAppContext) {
    let mut home = Home::new(cx);
    home.all_ask(|| select(&["Yes, go", "No"]));
    assert!(home.selected().is_empty());
    home.double_click("command-center-card-1");
    home.says("2 of 3 for you");
    assert_eq!(home.talks_to(), "Two");
    assert_eq!(home.selected(), ["2. Two, needs you, A".to_string()]);
    home.activate("command-center-card-2");
    assert_eq!(home.talks_to(), "Three");
    assert_eq!(home.selected().len(), 1);
    // Chosen in the list or the menu, it is selected in the map.
    home.click("command-center-see-all");
    assert!(home.selected().is_empty());
    home.keys("1");
    home.redraw();
    assert!(home.selected()[0].starts_with("1. One"));
    home.target("command-center-target-1");
    home.redraw();
    assert!(home.selected()[0].starts_with("2. Two"));
    for n in [ONE, TWO, THREE] {
        assert!(home.sent(n, 0).is_empty());
    }
}

/// S24: the map is one stop of the Tab key, and arrows go through it both
/// ways. Enter chooses a session, unfolds a line and shows the subagents that
/// don't fit.
#[gpui::test]
fn the_keyboard_goes_through_the_map(cx: &mut TestAppContext) {
    let mut home = Home::with_quiet(cx, 40);
    for n in [ONE, TWO, THREE] {
        home.ask(n, "q", select(&["Here", "There"]));
        home.redraw();
    }
    let agents: Vec<String> = (0..7).map(|n| format!("s{n}")).collect();
    let agents: Vec<_> = agents
        .iter()
        .map(|id| (id.as_str(), "Look", "running"))
        .collect();
    home.subagents(THREE, &agents);
    // From the message: who it goes to, Attach, Send, a new session, the search,
    // the one that loads them all, the minimal view and the map.
    home.keys("tab tab tab tab tab tab tab tab");
    let on = |home: &mut Home, keys: &'static str, name: &str| {
        home.keys(keys);
        home.redraw();
        assert!(home.active().starts_with(name), "{keys}: {}", home.active());
    };
    on(&mut home, "right", "2. Two");
    on(&mut home, "right", "3. Three");
    // Its subagents over a few are a count, under its card.
    let count = |home: &mut Home| home.heard_of("command-center-map-agent").len();
    assert_eq!(count(&mut home), 3);
    on(&mut home, "down", "Explore 7, Look");
    on(&mut home, "down down down", "4 more subagents");
    on(&mut home, "enter", "3. Three");
    assert_eq!(count(&mut home), 7);
    on(&mut home, "down", "Explore 7, Look");
    on(&mut home, "up", "3. Three");
    home.click("command-center-agents-more-42");
    home.redraw();
    assert_eq!(count(&mut home), 3);
    assert_eq!(home.talks_to(), "New session in A", "nothing was chosen");
    // Down to the next row, and up to the nearest one over it.
    on(&mut home, "left down", "Quiet 1, ");
    on(&mut home, "down down down", "Show 31 not opened yet");
    on(&mut home, "right down", "Quiet 9, ");
    on(&mut home, "right", "Quiet 10, ");
    on(&mut home, "up", "Fold 31");
    on(&mut home, "up", "Quiet 6, ");
    on(&mut home, "up up up", "1. One");
    on(&mut home, "end", "Quiet 39, ");
    assert!(home.in_sight("command-center-pill-41"));
    on(&mut home, "left", "Quiet 38, ");
    home.keys("home enter");
    home.says("1 of 3 for you");
    assert_eq!(home.talks_to(), "One");
    // The keyboard is on its panel, to answer.
    home.keys("tab tab enter");
    assert_eq!(home.sent(ONE, 1), [json!(["q", "Here"])]);
}

/// S24: a card keeps its place while the others change what they do. One that
/// comes goes after them, and the one under the pointer stays where it is
/// whatever comes or goes, card or pill.
#[gpui::test]
fn nothing_moves_under_the_pointer(cx: &mut TestAppContext) {
    let mut home = Home::with_quiet(cx, 30);
    let _served = home.no_room();
    home.works(THREE);
    home.works(ONE);
    home.point_at("command-center-message");
    let cards = ["command-center-card-0", "command-center-card-42"];
    let cards = [cards[0], "command-center-card-32"];
    let before = cards.map(|card| home.bounds(card));
    home.ask(ONE, "o", write("Name it"));
    home.turn(THREE, "error");
    home.ask(TWO, "t", write("Name it"));
    home.redraw();
    let place = |bounds: Bounds<Pixels>| (bounds.origin, bounds.size.width);
    assert_eq!(
        cards.map(|card| place(home.bounds(card))),
        before.map(place)
    );

    // The first one leaves: the pointer keeps the last one where it is, and
    // the gap closes once it goes.
    home.point_at("command-center-card-1");
    let under = home.bounds("command-center-card-1");
    home.answered_there(ONE, "o", "x");
    home.turn(ONE, "aborted");
    home.turn(THREE, "aborted");
    home.redraw();
    assert_eq!(home.bounds("command-center-card-1"), under);
    assert!(!home.shows("command-center-card-0"));
    home.point_at("command-center-message");
    home.redraw();
    assert_eq!(
        home.bounds("command-center-card-1").origin,
        before[1].origin,
        "the first place"
    );

    // What the pointer is on doesn't fold under it; once it leaves, it does.
    home.point_at("command-center-card-1");
    home.answered_there(TWO, "t", "x");
    home.redraw();
    home.says("Two, idle");
    assert!(home.shows("command-center-card-1"));
    home.point_at("command-center-message");
    home.redraw();
    assert!(!home.shows("command-center-card-1"));

    // A row of cards comes over the pills: the one under it stays.
    home.unfold();
    home.point_at("command-center-pill-12");
    let under = home.bounds("command-center-pill-12");
    home.ask(ONE, "o", write("Name it"));
    home.redraw();
    assert!(home.shows("command-center-card-0"));
    assert_eq!(home.bounds("command-center-pill-12"), under);
    // Chosen, it gets its card once the pointer leaves it.
    home.click("command-center-pill-12");
    home.redraw();
    assert_eq!(home.bounds("command-center-pill-12"), under);
    assert!(home.selected()[0].starts_with("Quiet 10, "));
    home.point_at("command-center-message");
    home.redraw();
    assert!(home.shows("command-center-card-12"));
    // The chosen one doesn't fold, wherever the pointer is.
    home.click("command-center-see-all");
    home.target("command-center-target-1");
    home.redraw();
    let selected = home.selected();
    assert!(selected[0].starts_with("Two, idle"), "{selected:?}");
    assert!(!home.shows("command-center-card-12"), "it folded at last");
}

/// Only what is in sight is drawn, however many there are, and the wheel
/// scrolls the map alone.
#[gpui::test]
fn many_sessions_draw_only_what_is_in_sight(cx: &mut TestAppContext) {
    let mut home = Home::with_quiet(cx, 600);
    home.unfold();
    let pills = home.heard_of("command-center-pill").len();
    assert!((5..150).contains(&pills), "{pills} pills drawn");
    let talk = home.bounds("command-center-talk");
    let before = home.bounds("command-center-pill-11").top();
    home.wheel("command-center-map-rows", -100.);
    assert_eq!(
        before - home.bounds("command-center-pill-11").top(),
        px(100.)
    );
    for _ in 0..40 {
        home.wheel("command-center-map-rows", -900.);
    }
    assert!(home.shows("command-center-pill-601"), "the very last one");
    assert_eq!(home.bounds("command-center-talk"), talk);
    let pills = home.heard_of("command-center-pill").len();
    assert!((5..150).contains(&pills), "{pills} pills drawn");
}

/// Narrow, the map comes after the field and the answers, in one column that
/// is never wider than the screen. Choosing goes up to the answers.
#[gpui::test]
fn a_narrow_map_comes_after_the_answers(cx: &mut TestAppContext) {
    let (mut home, _served) = Home::with_folded(cx, 30);
    home.ask(ONE, "o", select(&["Here", "There"]));
    home.subagents(THREE, &[("a", &"a long name ".repeat(9), "running")]);
    for (width, scale) in [
        (1000., 1.),
        (640., 1.),
        (640., 0.8),
        (640., 1.5),
        (1400., 1.5),
        (1500., 1.),
        (1500., 0.8),
    ] {
        let what = format!("{width} px at {scale}");
        home.cx.simulate_resize(size(px(width), px(900.)));
        home.cx
            .update(|_, cx| gpui_kit::component::Theme::global_mut(cx).font_size = px(16. * scale));
        for _ in 0..3 {
            home.redraw();
        }
        let screen = home.bounds("command-center");
        let (map, panel) = (
            home.bounds("command-center-map"),
            home.bounds("command-center-panel"),
        );
        let narrow = screen.size.width < px(880. * scale);
        if narrow {
            assert!(panel.bottom() <= map.top(), "{what}: {panel:?} {map:?}");
        } else {
            assert!(map.right() <= panel.left(), "{what}: {panel:?} {map:?}");
        }
        for part in [
            "command-center-find",
            "command-center-card-0",
            "command-center-card-32",
            "command-center-fold-here",
            "command-center-agent-32-0",
        ] {
            let bounds = home.bounds(part);
            assert!(
                bounds.left() >= screen.left() && bounds.right() <= screen.right(),
                "{what}: {part} {bounds:?} in {screen:?}"
            );
            assert!(bounds.size.width > px(60. * scale), "{what}: {part}");
        }
        assert!(home.shows("command-center-send"), "{what}");
    }

    home.unfold();
    home.cx.simulate_resize(size(px(700.), px(400.)));
    for _ in 0..3 {
        home.redraw();
    }
    home.wheel("command-center-panel", -2000.);
    home.redraw();
    let scrolled = home.bounds("command-center-panel").top();
    assert!(scrolled < home.bounds("command-center").top());
    home.click("command-center-card-0");
    home.redraw();
    let (screen, panel) = (
        home.bounds("command-center"),
        home.bounds("command-center-panel"),
    );
    assert!(panel.top() > screen.top(), "{panel:?} in {screen:?}");
}

/// #1781: the panel is a box around what it says, beside the map and over it,
/// with a session chosen and without one.
#[gpui::test]
fn the_panel_is_a_box_around_what_it_says(cx: &mut TestAppContext) {
    let mut home = Home::with_quiet(cx, 3);
    for (width, scale) in [(1400., 1.), (1400., 0.8), (1500., 1.5), (700., 1.)] {
        home.cx.simulate_resize(size(px(width), px(900.)));
        home.cx
            .update(|_, cx| gpui_kit::component::Theme::global_mut(cx).font_size = px(16. * scale));
        let inside = |home: &mut Home, part: &'static str| {
            for _ in 0..3 {
                home.redraw();
            }
            let (panel, part_at) = (home.bounds("command-center-panel"), home.bounds(part));
            let room = px(12. * scale);
            assert!(
                part_at.left() >= panel.left() + room
                    && part_at.right() <= panel.right() - room
                    && part_at.top() >= panel.top() + room
                    && part_at.bottom() <= panel.bottom() - room,
                "{width} px at {scale}: {part} {part_at:?} in {panel:?}"
            );
        };
        inside(&mut home, "command-center-hint");
        home.click("command-center-card-0");
        inside(&mut home, "command-center-open");
        home.click("command-center-see-all");
    }
}

/// In one column, what the panel over the map comes to say moves nothing
/// under the pointer either.
#[gpui::test]
fn a_panel_that_grows_moves_nothing_under_the_pointer(cx: &mut TestAppContext) {
    let mut home = Home::with_quiet(cx, 30);
    home.cx.simulate_resize(size(px(700.), px(700.)));
    for _ in 0..3 {
        home.redraw();
    }
    home.unfold();
    home.works(THREE);
    home.target("command-center-target-0");
    home.redraw();
    home.wheel("command-center-panel", -60.);
    home.point_at("command-center-card-32");
    let under = home.bounds("command-center-card-32");
    home.ask(ONE, "o", confirm());
    home.redraw();
    home.says("It has a question for you now");
    assert_eq!(home.bounds("command-center-card-32").top(), under.top());
}

/// In one column the wheel over the map scrolls it, and the column once the
/// map is at its end.
#[gpui::test]
fn the_wheel_scrolls_the_map_and_then_the_column(cx: &mut TestAppContext) {
    let mut home = Home::with_quiet(cx, 120);
    home.unfold();
    home.cx.simulate_resize(size(px(700.), px(600.)));
    for _ in 0..3 {
        home.redraw();
    }
    let map = home.bounds("command-center-map-rows");
    let panel = home.bounds("command-center-panel");
    let position = point(map.center().x, map.top() + px(10.));
    let wheel = |home: &mut Home, y: f32| {
        home.cx.simulate_event(ScrollEvent {
            position,
            delta: ScrollDelta::Pixels(point(px(0.), px(y))),
            ..Default::default()
        });
        home.redraw();
    };
    wheel(&mut home, -200.);
    assert_eq!(home.bounds("command-center-panel"), panel);
    assert!(!home.shows("command-center-pill-121"), "not at the end");
    for _ in 0..9 {
        wheel(&mut home, -900.);
    }
    assert!(home.shows("command-center-pill-121"));
    assert!(home.bounds("command-center-panel").top() < panel.top());
}

/// S4: a name is found however its accents are written.
#[gpui::test]
fn a_session_is_found_with_or_without_accents(cx: &mut TestAppContext) {
    let mut home = Home::new(cx);
    let mut missed = Vec::new();
    for (title, query) in [
        ("Sesión única", "sesion unica"),
        ("Sesio\u{301}n", "sesión"),
        ("ÁRBOL", "árbol"),
        ("Arbol", "árbol"),
    ] {
        home.titled(ONE, title);
        home.click("command-center-find");
        home.types(query);
        home.redraw();
        if home.heard_of("command-center-card").len() != 1 {
            missed.push((title, query));
        }
        home.keys(SELECT_ALL);
        home.keys("backspace");
        home.redraw();
        assert_eq!(home.heard_of("command-center-card").len(), 3, "all again");
    }
    assert!(missed.is_empty(), "{missed:?}");
}

/// The Tab key coming back to the map shows the row the arrows are on, also
/// when the only column has to scroll to it.
#[gpui::test]
fn coming_back_to_the_map_shows_where_the_arrows_are(cx: &mut TestAppContext) {
    let mut home = Home::with_quiet(cx, 60);
    home.unfold();
    home.click("command-center-message");
    home.keys("tab tab tab tab tab tab tab tab end");
    home.redraw();
    for width in [1500., 700.] {
        home.cx.simulate_resize(size(px(width), px(600.)));
        home.redraw();
        home.redraw();
        home.click("command-center-message");
        for _ in 0..20 {
            home.wheel("command-center-map-rows", 900.);
        }
        home.click("command-center-message");
        assert!(!home.in_sight("command-center-pill-61"), "{width}");
        home.keys("tab tab tab tab tab tab tab tab");
        home.redraw();
        assert!(home.in_sight("command-center-pill-61"), "{width}");
        let (screen, card) = (
            home.bounds("command-center"),
            home.bounds("command-center-pill-61"),
        );
        assert!(card.bottom() <= screen.bottom(), "{width}: {card:?}");
    }
    home.keys("enter");
    assert_eq!(home.talks_to(), "Quiet 59");
}

/// A long text is cut before it is drawn or read out, also one with no
/// spaces to cut it at, as Chinese or Japanese have.
#[gpui::test]
fn a_long_text_is_cut(cx: &mut TestAppContext) {
    let mut home = Home::new(cx);
    for said in ["word ".repeat(20_000), "漢字".repeat(10_000)] {
        home.said(THREE, &said);
        home.subagents(THREE, &[("a", &said, "running")]);
        let heard = home.labels("command-center-map-agent").into_iter();
        let most = heard.map(|label| label.chars().count()).max();
        assert!(most.is_some_and(|most| most < 1000), "{most:?}");
        home.target("command-center-target-2");
        let heard = home.heard().chars().count();
        assert!(heard < 60_000, "{heard} letters in all");
        home.click("command-center-see-all");
    }
}

/// The cards over what the pointer is on are answered elsewhere and fold:
/// what is left takes the map from its top, with no blank room the wheel
/// can't take away.
#[gpui::test]
fn no_blank_room_stays_over_the_map(cx: &mut TestAppContext) {
    let mut home = Home::with_quiet(cx, 10);
    let _served = home.no_room();
    home.unfold();
    let top = |home: &mut Home| home.bounds("command-center-fold-here").top();
    let rests = top(&mut home);
    let ask = |home: &mut Home, id: &str| {
        home.ask(ONE, id, write("Name it"));
        home.ask(TWO, id, write("Name it"));
        home.redraw();
    };
    let answered = |home: &mut Home, id: &str| {
        home.answered_there(ONE, id, "x");
        home.answered_there(TWO, id, "x");
        home.redraw();
    };
    // The pointer is on it: it stays, until the wheel turns.
    ask(&mut home, "a");
    home.click("command-center-pill-5");
    let under = home.bounds("command-center-pill-5").origin;
    answered(&mut home, "a");
    assert_eq!(home.bounds("command-center-pill-5").origin, under);
    home.wheel("command-center-map-rows", 100.);
    assert_eq!(top(&mut home), rests, "after the wheel");
    // The pointer is somewhere else.
    home.click("command-center-see-all");
    home.point_at("command-center-message");
    ask(&mut home, "b");
    answered(&mut home, "b");
    assert_eq!(top(&mut home), rests, "with the pointer away");
    // Over what is no session's, it goes as soon as the pointer does.
    ask(&mut home, "c");
    home.point_at("command-center-fold-here");
    let under = top(&mut home);
    answered(&mut home, "c");
    assert_eq!(top(&mut home), under);
    let edge = home.bounds("command-center").origin + point(px(3.), px(3.));
    home.cx
        .simulate_mouse_move(edge, None::<gpui_kit::MouseButton>, Modifiers::none());
    home.cx.run_until_parked();
    assert_eq!(top(&mut home), rests, "once the pointer left");
}

/// The card the arrows are on neither folds nor unfolds, so Enter chooses the
/// session it was on.
#[gpui::test]
fn the_row_of_the_arrows_does_not_fold(cx: &mut TestAppContext) {
    let mut home = Home::with_quiet(cx, 10);
    home.ask(ONE, "o", write("Name it"));
    home.ask(TWO, "t", write("Name it"));
    let _served = home.no_room();
    home.keys("tab tab tab tab tab tab tab tab right");
    home.answered_there(TWO, "t", "x");
    assert!(home.active().starts_with("Two, idle"), "{}", home.active());
    home.keys("enter");
    home.redraw();
    assert_eq!(home.talks_to(), "Two");
}

/// The arrows go through every subagent of a card that shows them all, and
/// back. Enter on one chooses it, and on the last line folds them.
#[gpui::test]
fn the_arrows_reach_every_subagent(cx: &mut TestAppContext) {
    let ids: Vec<String> = (0..40).map(|n| format!("s{n}")).collect();
    let agents: Vec<_> = ids
        .iter()
        .map(|id| (id.as_str(), id.as_str(), "running"))
        .collect();
    for width in [1500., 700.] {
        let mut home = Home::new(cx);
        home.subagents(THREE, &agents);
        home.cx.simulate_resize(size(px(width), px(700.)));
        home.redraw();
        home.redraw();
        home.keys("tab tab tab tab tab tab tab right right down down down down enter");
        home.redraw();
        for id in ids.iter().rev() {
            home.keys("down");
            home.redraw();
            let active = home.active();
            assert!(active.contains(&format!(", {id}, ")), "{id}: {active}");
        }
        assert!(home.in_sight("command-center-agent-2-39"), "{width}");
        home.keys("down");
        assert_eq!(home.active(), "Show fewer");
        home.keys("up");
        assert!(home.active().contains(", s0, "));
        // A change leaves it where it is.
        home.redraw();
        let last = home.bounds("command-center-agent-2-39");
        home.ask(ONE, "o", confirm());
        home.redraw();
        assert_eq!(home.bounds("command-center-agent-2-39"), last, "{width}");
        home.keys("down enter");
        home.redraw();
        assert!(!home.shows("command-center-agent-2-39"));
        assert!(home.active().starts_with("Three"), "{}", home.active());
        assert_eq!(home.talks_to(), "New session in A");
        home.keys("down down enter");
        home.redraw();
        assert_eq!(home.talks_to(), "Three ↳ Explore 39");
    }
}

/// The session the arrows are on closes: they go to what takes its place, or
/// to the one before it when it was the last, always in sight.
#[gpui::test]
fn the_arrows_go_to_what_takes_the_place(cx: &mut TestAppContext) {
    let mut home = Home::with_quiet(cx, 60);
    home.unfold();
    home.click("command-center-message");
    home.keys("tab tab tab tab tab tab tab tab end left left");
    home.redraw();
    assert_eq!(home.active(), "Quiet 57, not opened yet, A");
    let close = |home: &mut Home, tab: usize| {
        act(&home.workspace, &mut home.cx, |ws, _, cx| {
            ws.spaces[0].tabs.remove(tab);
            cx.notify();
        });
    };
    close(&mut home, 59);
    assert_eq!(home.active(), "Quiet 58, not opened yet, A");
    assert!(home.in_sight("command-center-pill-59"));
    home.keys("end");
    assert_eq!(home.active(), "Quiet 59, not opened yet, A");
    close(&mut home, 60);
    assert_eq!(home.active(), "Quiet 58, not opened yet, A");
    assert!(home.in_sight("command-center-pill-59"));
    home.keys("enter");
    home.redraw();
    assert_eq!(home.talks_to(), "Quiet 58");
}

/// The arrows stay on their subagent while others come and go. When it goes,
/// they are on the one that takes its place, never on "Show fewer".
#[gpui::test]
fn the_arrows_stay_on_their_subagent(cx: &mut TestAppContext) {
    let mut home = Home::new(cx);
    let _served = serve(vec![asleep("nap")], Vec::new(), &mut home.cx);
    let list = |home: &mut Home, ids: std::ops::Range<usize>, status: &str| {
        let mut ids: Vec<String> = ids.map(|n| format!("s{n}")).collect();
        if status == "completed" {
            // The ones listed first are the ones kept.
            ids.reverse();
        }
        let agents: Vec<_> = ids
            .iter()
            .map(|id| (id.as_str(), id.as_str(), status))
            .collect();
        home.subagents(ONE, &agents);
    };
    list(&mut home, 0..60, "running");
    home.keys("tab tab tab tab tab tab tab tab down down down down enter end up up up");
    assert!(home.active().contains(", s1, "), "{}", home.active());
    // The ones left out stay while they work.
    list(&mut home, 5..60, "running");
    assert!(home.active().contains(", s1, "), "{}", home.active());
    // Of the finished ones a session keeps 50, and it goes.
    list(&mut home, 0..60, "completed");
    assert!(home.active().contains(", s10, "), "{}", home.active());
    assert!(home.in_sight("command-center-agent-0-49"));
    list(&mut home, 10..60, "running");
    assert!(home.active().contains(", s10, "), "{}", home.active());
    home.keys("end up");
    assert_eq!(home.active(), "Show fewer");
    list(&mut home, 0..60, "completed");
    assert_eq!(home.active(), "Show fewer");
    // Another conversation has none: the card.
    home.attached(ONE, "other", "One", false);
    assert!(home.active().starts_with("One"), "{}", home.active());
}

/// Enter on "Show fewer" folds them, however long it is held.
#[gpui::test]
fn a_held_enter_only_folds_the_subagents(cx: &mut TestAppContext) {
    let mut home = Home::new(cx);
    let _served = serve(vec![asleep("nap")], Vec::new(), &mut home.cx);
    let ids: Vec<String> = (0..9).map(|n| format!("s{n}")).collect();
    let agents: Vec<_> = ids
        .iter()
        .map(|id| (id.as_str(), "Look", "running"))
        .collect();
    home.subagents(ONE, &agents);
    home.keys("tab tab tab tab tab tab tab tab down down down down enter end up");
    assert_eq!(home.active(), "Show fewer");
    home.cx.simulate_keystrokes("enter");
    home.redraw();
    for _ in 0..3 {
        home.cx.simulate_event(gpui_kit::KeyDownEvent {
            keystroke: Keystroke::parse("enter").unwrap(),
            is_held: true,
            prefer_character_input: false,
        });
        home.redraw();
    }
    assert_eq!(home.talks_to(), "New session in A");
    assert_eq!(home.heard_of("command-center-map-agent").len(), 3);
}

/// L32: a session whose turn is over with subagents still at work says so,
/// not that it is idle.
#[gpui::test]
fn a_session_says_its_subagents_work(cx: &mut TestAppContext) {
    let mut home = Home::new(cx);
    let two = [("a", "Map auth", "running"), ("b", "Look", "running")];
    home.subagents(THREE, &two);
    home.target("command-center-target-2");
    home.says("Three, 2 subagents working");
    let says = home.heard().matches("\"2 subagents working\"").count();
    assert!(says > 0, "its context says it too");
    home.feed(THREE, [event(json!({"type": "agent_start"}))]);
    home.redraw();
    home.says("Three, working");
}

/// L46: after a restart only the step is left of a subagent, and it repeats
/// its state: the agent it is names it.
#[gpui::test]
fn a_subagent_is_never_called_by_its_state(cx: &mut TestAppContext) {
    let mut home = Home::new(cx);
    let tasks = json!([
        {"summary": {"id": "a", "agent": "explore", "status": "completed", "lastStep": "completed"}},
        {"summary": {"id": "b", "agent": "worker", "label": "Map auth", "status": "running",
                     "lastStep": "running"}},
    ]);
    let activity = json!({"schema": "gentle-agents.activity/v1", "summary": {}, "tasks": tasks});
    let widget = UiMethod::SetWidget {
        key: "gentle-agents".into(),
        lines: Some(vec![activity.to_string()]),
        placement: None,
    };
    home.ask(THREE, "a", widget);
    home.redraw();
    let agents = home.heard_of("command-center-map-agent");
    let agents: Vec<_> = agents.iter().map(|(label, _)| label.as_str()).collect();
    assert_eq!(agents, ["Explore, finished", "Worker, Map auth, working"]);
}

/// Choosing a session elsewhere brings its card in sight.
#[gpui::test]
fn the_chosen_session_comes_in_sight(cx: &mut TestAppContext) {
    let mut home = Home::with_quiet(cx, 200);
    home.unfold();
    home.ask(THREE, "t", confirm());
    home.wheel("command-center-map-rows", -900.);
    assert!(!home.shows("command-center-card-202"));
    home.click("command-center-row-1");
    home.redraw();
    assert!(home.in_sight("command-center-card-202"));
}

/// A screen that closes over it gives the keyboard back to the map, where the
/// arrows were.
#[gpui::test]
fn the_map_gets_the_keyboard_back(cx: &mut TestAppContext) {
    let mut home = Home::new(cx);
    home.all_ask(confirm);
    home.redraw();
    home.keys("tab tab tab tab tab tab tab right");
    assert_eq!(home.active(), "2. Two, needs you, A");
    act(&home.workspace, &mut home.cx, |ws, window, cx| {
        ws.open_explorer(window, cx)
    });
    act(&home.workspace, &mut home.cx, |ws, window, cx| {
        ws.close_overlay(window, cx)
    });
    home.keys("right");
    assert_eq!(home.active(), "3. Three, needs you, B");
}

/// What the pointer held in its place is free once it leaves the map, or the
/// window, without waiting for anything else to change.
#[gpui::test]
fn a_row_is_free_once_the_pointer_leaves(cx: &mut TestAppContext) {
    let mut home = Home::with_quiet(cx, 10);
    let _served = home.no_room();
    let held = |home: &mut Home, id: &str| {
        home.ask(ONE, id, write("Name it"));
        home.redraw();
        home.point_at("command-center-card-0");
        home.answered_there(ONE, id, "x");
        home.redraw();
        assert!(home.shows("command-center-card-0"), "under the pointer");
    };
    held(&mut home, "o");
    let at = home.bounds("command-center-message").center();
    home.cx
        .simulate_mouse_move(at, None::<gpui_kit::MouseButton>, Modifiers::none());
    home.cx.run_until_parked();
    assert!(!home.shows("command-center-card-0"), "out of the map");

    held(&mut home, "o2");
    let position = home.bounds("command-center-card-0").center();
    home.cx.simulate_event(gpui_kit::MouseExitEvent {
        position,
        ..Default::default()
    });
    home.cx.run_until_parked();
    assert!(!home.shows("command-center-card-0"), "out of the window");
}

/// The second click of a double one on a card chooses nothing else, whatever
/// the first one brought under it.
#[gpui::test]
fn a_double_click_on_a_card_chooses_once(cx: &mut TestAppContext) {
    let (mut home, _served) = Home::with_folded(cx, 30);
    home.unfold();
    home.cx.simulate_resize(size(px(700.), px(700.)));
    for _ in 0..3 {
        home.redraw();
    }
    home.wheel("command-center-panel", -100.);
    let at = home.bounds("command-center-pill-15").center();
    home.double_click("command-center-pill-15");
    home.redraw();
    assert_eq!(home.talks_to(), "Quiet 13");
    let others = (0..32).filter(|ix| *ix != 15).map(|ix| {
        let pill: &'static str = format!("command-center-pill-{ix}").leak();
        home.cx.debug_bounds(pill)
    });
    let mut others = others.flatten();
    let under = others.any(|pill| pill.contains(&at));
    assert!(under, "nothing else came under it");
}

/// In one column, choosing a card shows the answers over the map, however
/// much room they take.
#[gpui::test]
fn choosing_in_a_column_goes_up_to_the_answers(cx: &mut TestAppContext) {
    let mut home = Home::new(cx);
    home.said(TWO, &"A line\n".repeat(9));
    home.works(TWO);
    home.cx.simulate_resize(size(px(700.), px(700.)));
    for _ in 0..3 {
        home.redraw();
    }
    let talk = home.bounds("command-center-talk");
    home.click("command-center-card-1");
    home.redraw();
    home.redraw();
    assert_eq!(home.bounds("command-center-talk"), talk);
}

/// With no session there is only the field: no empty map.
#[gpui::test]
fn with_no_session_there_is_no_map(cx: &mut TestAppContext) {
    let mut home = Home::new(cx);
    assert!(home.shows("command-center-map"));
    act(&home.workspace, &mut home.cx, |ws, window, cx| {
        for space in &mut ws.spaces {
            space.tabs.clear();
        }
        ws.show_command_center(window, cx);
    });
    home.redraw();
    assert!(!home.shows("command-center-map"));
    assert!(!home.shows("command-center-panel"));
    assert!(home.shows("command-center-message"));
}
