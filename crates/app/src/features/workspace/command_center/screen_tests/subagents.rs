//! S27: a subagent can be chosen, to know what it needs, what it was asked,
//! what it did and what came of it, and to write about it to its session.

use super::*;

impl Home {
    /// `n`'s subagents, whole: what the widget says of each one.
    fn agents_say(&mut self, n: usize, tasks: Value) {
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

    /// The subagent a screen reader finds as chosen in the map.
    fn chosen_agent(&mut self) -> Vec<String> {
        let agents = self.heard_of("command-center-map-agent").into_iter();
        let chosen = agents.filter(|(_, chosen)| *chosen);
        chosen.map(|(label, _)| label).collect()
    }
}

fn tool(name: &str, args: Value, running: bool) -> Value {
    json!({"kind": "tool", "name": name, "args": args.to_string(), "running": running,
        "isError": false, "output": ""})
}

/// Two workers, the older one waiting for its session, and one that failed.
fn three() -> Value {
    let question = "Which of the two parsers do I keep?";
    json!([
        {"summary": {"id": "b", "agent": "gentle-ai-worker", "label": "Write the tests",
            "prompt": "Write the tests of the parser", "status": "completed", "createdAt": 20},
         "thread": {"dropped": 0, "items": [
            tool("edit", json!({"path": "parser.rs"}), false),
            tool("bash", json!({"command": "cargo test"}), false),
            {"kind": "text", "text": "All **12** pass."},
         ]}},
        {"summary": {"id": "a", "agent": "gentle-ai-worker", "label": "Compare the parsers",
            "prompt": "Compare both parsers and say which one to keep", "status": "waiting",
            "createdAt": 10},
         "thread": {"dropped": 3, "items": [
            tool("read", json!({"path": "old.rs"}), false),
            tool("subagent_parent_message", json!({"kind": "query", "message": question}), true),
         ]}},
        {"summary": {"id": "c", "agent": "gentle-ai-verify", "status": "failed", "prompt": "Check it all",
            "createdAt": 30, "error": "529 overloaded"},
         "thread": {"dropped": 0, "items": []}},
    ])
}

/// A click on a subagent chooses it, for the map, the menu and the field, and
/// its panel tells what it is about. Its session is a click away.
#[gpui::test]
fn a_subagent_tells_what_it_is_about(cx: &mut TestAppContext) {
    let mut home = Home::new(cx);
    home.works(THREE);
    home.agents_say(THREE, three());
    home.types("half a thought");
    home.click("command-center-agent-2-2");
    home.redraw();
    assert_eq!(home.message(), "half a thought");
    assert_eq!(home.talks_to(), "Three ↳ Worker 1");
    assert_eq!(home.chosen_agent().len(), 1);
    assert!(home.chosen_agent()[0].starts_with("Worker 1, Compare the parsers"));
    home.says("Tell “Three” something about this subagent");
    home.says("Subagent of “Three”");
    home.says("It asked “Three” and waits for the answer");
    home.says("Which of the two parsers do I keep?");
    home.says("Compare both parsers and say which one to keep");
    home.says("Read old.rs");
    home.says("Only its latest steps are here");
    home.quiet_about("Its result");

    home.click("command-center-agent-2-1");
    home.redraw();
    assert_eq!(home.talks_to(), "Three ↳ Worker 2");
    home.says("Nothing. It finished.");
    home.says("Edit parser.rs");
    home.says("Its result");
    home.says("All 12 pass.");

    home.click("command-center-agent-2-0");
    home.redraw();
    assert_eq!(home.talks_to(), "Three ↳ Verify");
    home.says("Why it failed");
    home.says("529 overloaded");
    home.says("There is nothing to read of what it did");
    home.click("command-center-see-session");
    home.redraw();
    assert_eq!(home.talks_to(), "Three");
    assert!(home.chosen_agent().is_empty());
    home.quiet_about("Why it failed");
}

/// The menu has them under their session, and choosing one shows it in the
/// map even among the ones its card counts. The chosen one again leaves it.
#[gpui::test]
fn the_menu_and_the_map_choose_the_same_subagent(cx: &mut TestAppContext) {
    let mut home = Home::new(cx);
    let ids: Vec<String> = (0..9).map(|n| format!("s{n}")).collect();
    let agents: Vec<_> = ids
        .iter()
        .map(|id| (id.as_str(), id.as_str(), "running"))
        .collect();
    home.subagents(THREE, &agents);
    home.target("command-center-target-2-1");
    home.redraw();
    assert_eq!(home.talks_to(), "Three ↳ Explore 2");
    assert!(home.chosen_agent()[0].starts_with("Explore 2, s1"));
    home.click("command-center-agent-2-7");
    home.redraw();
    assert_eq!(home.talks_to(), "New session in A");
    // By the keys, which stay on it.
    home.click("command-center-message");
    home.keys("tab tab tab tab tab tab tab home right right down down enter");
    home.redraw();
    assert_eq!(home.talks_to(), "Three ↳ Explore 8");
    assert!(
        home.active().starts_with("Explore 8, s7"),
        "{}",
        home.active()
    );
    home.keys("escape");
    assert_eq!(home.talks_to(), "New session in A");
}

/// What is written goes to its session, naming it, which the screen says
/// before and after. It never answers what that session asks.
#[gpui::test]
fn writing_about_a_subagent_goes_to_its_session(cx: &mut TestAppContext) {
    let mut home = Home::new(cx);
    home.works(THREE);
    home.agents_say(THREE, three());
    home.click("command-center-agent-2-2");
    home.redraw();
    home.says("It only listens to “Three”");
    home.types("keep the new one");
    home.keys("enter");
    let about = "About your subagent gentle-ai-worker 1 (Compare the parsers): keep the new one";
    assert_eq!(home.sent(THREE, 1), [json!(about)]);
    home.says("Sent to “Three”, about Worker 1");
    assert_eq!(home.message(), "");

    home.ask(THREE, "w", write("Name it"));
    home.redraw();
    home.says("doesn't answer the question “Three” has for you");
    home.types("and hurry");
    home.keys("enter");
    let sent = home.sent(THREE, 2);
    let about = "About your subagent gentle-ai-worker 1 (Compare the parsers): and hurry";
    assert_eq!(sent[1..], [json!(about)]);
    home.says("Its question still waits for your answer");
    home.click("command-center-sent-answer");
    home.types("Rosa");
    home.keys("enter");
    assert_eq!(home.sent(THREE, 3)[2..], [json!(["w", "Rosa"])]);
}

/// One that its session no longer lists stays, with the last that was known.
#[gpui::test]
fn a_subagent_that_goes_is_still_read(cx: &mut TestAppContext) {
    let mut home = Home::new(cx);
    home.works(THREE);
    home.agents_say(THREE, three());
    home.click("command-center-agent-2-1");
    // A session keeps the last 50 that finished.
    let ids: Vec<String> = (0..55).map(|n| format!("s{n}")).collect();
    let agents: Vec<_> = ids
        .iter()
        .map(|id| (id.as_str(), id.as_str(), "completed"))
        .collect();
    home.subagents(THREE, &agents);
    home.says("“Three” no longer lists this subagent");
    home.says("Worker 2, Write the tests");
    assert_eq!(home.talks_to(), "Three ↳ Worker 2");
}

/// S23: each one is a card of its own under its session's, joined to it: the
/// last launched first, whatever they do. The ones at work or asking always
/// show, and the others are a count that opens.
#[gpui::test]
fn subagents_hang_from_their_session(cx: &mut TestAppContext) {
    let mut home = Home::new(cx);
    let list = |home: &mut Home, last: &str| {
        let states = ["completed", "running", "completed", "waiting", last];
        let ids = ["s0", "s1", "s2", "s3", "s4"];
        let agents = ids.into_iter().zip(states);
        let agents: Vec<_> = agents.map(|(id, status)| (id, id, status)).collect();
        home.subagents(THREE, &agents);
    };
    list(&mut home, "failed");
    home.works(ONE);
    let shown = [
        "Explore 2, s1, working, reading s1.ts",
        "Explore 4, s3, waiting, reading s3.ts",
        "Explore 5, s4, failed, reading s4.ts",
    ];
    assert_eq!(home.labels("command-center-map-agent"), shown);
    for width in [1500., 440.] {
        home.cx.simulate_resize(size(px(width), px(2000.)));
        home.redraw();
        home.redraw();
        let card = home.bounds("command-center-card-2");
        let machine = home.bounds("command-center-box-0");
        let mut over = card.bottom();
        for part in [
            "command-center-agent-2-0",
            "command-center-agent-2-1",
            "command-center-agent-2-2",
            "command-center-agents-more-2",
        ] {
            let part = home.bounds(part);
            assert!(part.top() > over, "{width}: {part:?} under {over:?}");
            assert!(part.left() > card.left() && part.right() <= card.right() + px(1.));
            assert!(machine.contains(&part.bottom_right()));
            over = part.bottom();
        }
        let line = home.bounds("command-center-line-agent-2-0");
        assert!((line.top() - card.bottom()).abs() <= px(1.));
        let agent = home.bounds("command-center-agent-2-0");
        assert!((line.right() - agent.left()).abs() <= px(1.));
        assert!((line.bottom() - agent.center().y).abs() <= px(1.));
    }
    // It does something else, in the same place.
    let before = home.bounds("command-center-agent-2-2");
    list(&mut home, "running");
    assert_eq!(home.bounds("command-center-agent-2-2"), before);
    home.click("command-center-agents-more-2");
    home.redraw();
    let all = home.labels("command-center-map-agent");
    let names: Vec<_> = all.iter().map(|label| &label[..9]).collect();
    let five = [
        "Explore 1",
        "Explore 2",
        "Explore 3",
        "Explore 4",
        "Explore 5",
    ];
    assert_eq!(names, five);
    home.says("Show fewer");
    assert_eq!(home.talks_to(), "New session in A");
    // Assistive technology presses the middle of what it names.
    home.activate("command-center-agent-2-3");
    assert_eq!(home.talks_to(), "Three ↳ Explore 2");
    home.activate("command-center-card-2");
    assert_eq!(home.talks_to(), "Three");
}

/// Twelve, launched in the order of their number: the first two are at work.
fn twelve(home: &mut Home) {
    let ids: Vec<String> = (0..12).map(|n| format!("s{n}")).collect();
    let agents = ids.iter().enumerate();
    let agents: Vec<_> = agents
        .map(|(n, id)| {
            let status = ["waiting", "running"].get(n).unwrap_or(&"completed");
            (id.as_str(), id.as_str(), *status)
        })
        .collect();
    home.subagents(THREE, &agents);
}

impl Home {
    /// The subagents the panel lists, by name.
    fn listed_agents(&mut self) -> Vec<String> {
        let rows = self.labels("command-center-subagent-").into_iter();
        rows.map(|row| row.split(',').next().unwrap().to_owned())
            .collect()
    }
}

/// S40: a long list shows five, the ones at work or waiting before the last
/// launched, and all when asked to. Another session folds it again.
#[gpui::test]
fn a_long_list_of_subagents_shows_five(cx: &mut TestAppContext) {
    let mut home = Home::new(cx);
    home.cx.simulate_resize(size(px(1500.), px(2000.)));
    home.works(ONE);
    twelve(&mut home);
    home.target("command-center-target-2");
    home.redraw();
    let few = [
        "Explore 1",
        "Explore 10",
        "Explore 11",
        "Explore 12",
        "Explore 2",
    ];
    assert_eq!(home.listed_agents(), few);
    for (row, name) in [
        ("command-center-subagent-0", "Explore 2"),
        ("command-center-subagent-1", "Explore 1"),
        ("command-center-subagent-2", "Explore 12"),
    ] {
        home.click(row);
        home.redraw();
        assert_eq!(home.talks_to(), format!("Three ↳ {name}"));
        home.click("command-center-see-session");
        home.redraw();
    }
    home.says("7 more");
    home.click("command-center-subagents-more");
    home.redraw();
    assert_eq!(home.listed_agents().len(), 12);
    home.click("command-center-subagents-more");
    home.redraw();
    assert_eq!(home.listed_agents(), few);
    // By the keys, which stay on the button.
    home.click("command-center-message");
    home.keys("tab tab tab tab tab tab tab tab tab tab tab tab tab tab tab tab tab enter");
    home.redraw();
    assert_eq!(home.listed_agents().len(), 12);
    home.keys("space");
    home.redraw();
    assert_eq!(home.listed_agents(), few);
    home.keys("enter");
    home.redraw();
    assert_eq!(home.listed_agents().len(), 12);
    home.click("command-center-card-0");
    home.redraw();
    assert_eq!(home.talks_to(), "One");
    home.click("command-center-card-2");
    home.redraw();
    assert_eq!(home.talks_to(), "Three");
    assert_eq!(home.listed_agents(), few);

    home.subagents(TWO, &[("a", "One", "running"), ("b", "Two", "completed")]);
    home.click("command-center-card-1");
    home.redraw();
    assert_eq!(home.listed_agents().len(), 2);
    assert!(!home.shows("command-center-subagents-more"));
}

/// S40: a row is a click, Enter or Space away from what its card in the map
/// shows, in sight when Tab gets to it, and going back leaves the list as it
/// was.
#[gpui::test]
fn a_row_of_the_list_shows_its_subagent(cx: &mut TestAppContext) {
    for press in [None, Some("enter"), Some("space")] {
        let mut home = Home::new(cx);
        home.cx.simulate_resize(size(px(1500.), px(500.)));
        twelve(&mut home);
        home.target("command-center-target-2");
        home.redraw();
        home.click("command-center-open");
        home.back_home();
        home.redraw();
        match press {
            None => {
                home.wheel("command-center-panel", -2000.);
                home.click("command-center-subagents-more");
                home.redraw();
                home.wheel("command-center-panel", -2000.);
                home.click("command-center-subagent-11");
            }
            Some(press) => {
                // From the field: its menu, Attach, Send, a new session, the search, the
                // minimal view, the map, then the panel's way back, Open session, Close session and
                // what folds the list.
                home.keys("tab tab tab tab tab tab tab tab tab tab tab tab");
                home.redraw();
                let screen = home.bounds("command-center");
                let row = home.bounds("command-center-subagent-0");
                assert!(row.bottom() <= screen.bottom(), "{row:?} in {screen:?}");
                home.keys(press);
            }
        }
        home.redraw();
        let name = press.map_or("Explore 3", |_| "Explore 2");
        assert_eq!(home.talks_to(), format!("Three ↳ {name}"));
        assert!(home.chosen_agent()[0].starts_with(name));
        home.says("Subagent of “Three”");
        home.click("command-center-see-session");
        home.redraw();
        assert_eq!(home.talks_to(), "Three");
        let rows = press.map_or(12, |_| 5);
        assert_eq!(home.listed_agents().len(), rows, "{press:?}");
    }
}

/// S40: from a subagent, its session's Agents window opens on it, in its tab,
/// where it is seen, whatever that window last showed.
#[gpui::test]
fn the_agents_window_opens_on_the_subagent(cx: &mut TestAppContext) {
    let mut home = Home::new(cx);
    twelve(&mut home);
    let agent = home.agents[THREE].clone();
    act(&home.workspace, &mut home.cx, |_, _, cx| {
        agent.update(cx, |agent, cx| {
            agent.open_agents_panel(crate::features::session::AgentsTab::Jobs, cx);
            agent.close_agents_panel(cx);
        })
    });
    home.target("command-center-target-2-6");
    home.redraw();
    assert!(!home.shows("agents-overlay"));
    home.click("command-center-open-agents");
    act(&home.workspace, &mut home.cx, |_, _, _| ());
    assert!(!at_home(&home.workspace, &mut home.cx));
    let shown = home
        .workspace
        .read_with(&home.cx, |ws, _| ws.active_session());
    assert_eq!(shown.as_ref(), Some(&home.agents[THREE]));
    assert!(home.shows("agents-overlay"));
    assert!(home.shows("agents-detail"), "not its jobs");
    let on = agent.read_with(&home.cx, |agent, _| agent.agents_window_shows());
    assert_eq!(on.as_deref(), Some("s6"));

    // One its session no longer lists isn't there either.
    home.back_home();
    let ids: Vec<String> = (20..75).map(|n| format!("s{n}")).collect();
    let agents = ids.iter().map(|id| (id.as_str(), "Other", "completed"));
    home.subagents(THREE, &agents.collect::<Vec<_>>());
    home.says("“Three” no longer lists this subagent");
    assert!(!home.shows("command-center-open-agents"));
}

/// A session's subagents fold away, in the map and in its panel at once, and
/// come back as they were. Folded, one line counts them, however few.
#[gpui::test]
fn the_subagents_of_a_session_fold_away(cx: &mut TestAppContext) {
    let mut home = Home::new(cx);
    home.cx.simulate_resize(size(px(1500.), px(2000.)));
    home.works(THREE);
    home.agents_say(THREE, three());
    let map = "command-center-map-agent";
    let fold = "command-center-agents-fold-2";
    assert_eq!(home.labels(map).len(), 3);
    assert!(!home.shows("command-center-agents-fold-0"), "it has none");
    let open = home.bounds("command-center-box-0").size.height;

    home.click(fold);
    home.redraw();
    assert_eq!(home.talks_to(), "New session in A", "its card isn't chosen");
    assert!(home.labels(map).is_empty());
    home.says("3 subagents");
    assert!(home.bounds("command-center-box-0").size.height < open);
    // Of that session alone, and what they do next doesn't open them.
    home.subagents(ONE, &[("z", "Look", "running")]);
    home.agents_say(THREE, three());
    assert_eq!(home.labels(map).len(), 1);

    // Its panel too, which opens them again in both.
    home.click("command-center-card-2");
    home.redraw();
    assert!(!home.shows("command-center-subagent-0"));
    home.click("command-center-subagents-fold");
    home.redraw();
    assert!(home.shows("command-center-subagent-0"));
    assert_eq!(home.labels(map).len(), 4);
    home.click("command-center-subagents-fold");
    home.redraw();
    assert!(!home.shows("command-center-subagent-0"));
    // So does the line that counts them, and choosing one of them.
    home.click("command-center-agents-more-2");
    home.redraw();
    assert_eq!(home.labels(map).len(), 4);
    home.click(fold);
    home.target("command-center-target-2-0");
    home.redraw();
    assert_eq!(home.chosen_agent().len(), 1);
}

/// By the keys, minus folds them, and a search finds one that is folded.
#[gpui::test]
fn the_keys_fold_the_subagents_and_a_search_finds_them(cx: &mut TestAppContext) {
    let mut home = Home::new(cx);
    home.cx.simulate_resize(size(px(1500.), px(2000.)));
    home.agents_say(THREE, three());
    home.keys("tab tab tab tab tab tab tab home right right down -");
    home.redraw();
    let map = "command-center-map-agent";
    assert!(home.labels(map).is_empty());
    assert!(home.active().starts_with("Three"), "{}", home.active());
    home.keys("down");
    assert_eq!(home.active(), "3 subagents");
    home.redraw();
    home.keys("enter");
    home.redraw();
    assert_eq!(home.labels(map).len(), 3);
    home.keys("- -");
    home.redraw();
    assert_eq!(home.labels(map).len(), 3);
    home.keys("-");
    assert_eq!(home.finds("Compare the parsers").len(), 1);
    assert_eq!(home.labels(map).len(), 3);
}

/// In a short panel, Tab brings in sight the button that shows the rest of
/// the subagents, not the one over them, and so with the resources.
#[gpui::test]
fn the_button_of_the_rest_comes_in_sight(cx: &mut TestAppContext) {
    for (list, sixth) in [
        ("subagents", "command-center-subagent-5"),
        ("resources", "command-center-resource-5"),
    ] {
        let mut home = Home::new(cx);
        home.cx.simulate_resize(size(px(1500.), px(420.)));
        match list {
            "subagents" => twelve(&mut home),
            _ => {
                let pages = (1..=9).map(|n| format!("https://github.com/a/b/pull/{n}"));
                home.said(THREE, &pages.collect::<Vec<_>>().join(" "));
            }
        }
        home.target("command-center-target-2");
        home.redraw();
        let more = format!("command-center-{list}-more").leak();
        let screen = home.bounds("command-center");
        let tabs = 9 + 2 + 5 + usize::from(list == "subagents");
        for _ in 0..tabs {
            home.keys("tab");
            home.redraw();
        }
        let at = home.bounds(more);
        assert!(
            at.top() >= screen.top() && at.bottom() <= screen.bottom(),
            "{list}: {at:?} in {screen:?}"
        );
        home.keys("enter");
        home.redraw();
        assert!(home.shows(sixth), "{list}");
    }
}
