//! S31: a session's list of tasks, in its card and in its panel.

use super::*;

impl Home {
    /// `n`'s tasks: title, status and note.
    pub(super) fn tasks(&mut self, n: usize, tasks: &[(&str, &str, Option<&str>)]) {
        let task =
            |&(title, status, note): &(&str, &str, Option<&str>)| gentle_core::tools::TodoTask {
                title: title.into(),
                status: status.into(),
                note: note.map(str::to_owned),
            };
        let tasks = tasks.iter().map(task).collect();
        let agent = self.agents[n].clone();
        act(&self.workspace, &mut self.cx, |_, _, cx| {
            agent.update(cx, |agent, cx| agent.apply_todo(tasks, cx))
        });
        self.redraw();
    }

    /// What the panel lists, from top to bottom.
    fn listed(&mut self) -> Vec<String> {
        let mut tasks = nodes("command-center-task", &mut self.cx);
        tasks.sort_by_key(|task| {
            let id = task["element_id"].as_str().unwrap();
            let ix = id.rsplit(|c: char| !c.is_ascii_digit());
            ix.into_iter().find_map(|ix| ix.parse::<usize>().ok())
        });
        let label = |task: &Value| task["aria"]["label"].as_str().unwrap().to_owned();
        tasks.iter().map(label).collect()
    }
}

/// The card says how far it got and what it is on, live; the panel, each task
/// in the order of the list. What was dropped isn't counted, and with no list
/// nothing is said of one.
#[gpui::test]
fn a_sessions_tasks_are_in_its_card_and_its_panel(cx: &mut TestAppContext) {
    let mut home = Home::new(cx);
    home.works(TWO);
    home.works(THREE);
    home.redraw();
    let card = home.bounds("command-center-card-2");
    assert!(!home.shows("command-center-bar-2"));
    home.tasks(
        THREE,
        &[
            ("Find it", "done", Some("in link.rs")),
            ("Ask first", "dropped", None),
            ("Check it", "in_progress", Some("cutting the network")),
            ("Agree on it", "blocked", Some("Remote protocol")),
            ("Update the guide", "pending", None),
        ],
    );
    home.says("Three, working, B, 1 of 4 tasks, Check it");
    let bar = home.bounds("command-center-bar-2");
    let now = home.bounds("command-center-card-2");
    assert!(now.contains(&bar.origin) && now.contains(&bar.bottom_right()));
    assert!(now.size.height > card.size.height);
    assert!(!home.shows("command-center-bar-1"), "it has no list");
    home.click("command-center-card-2");
    home.redraw();
    let all = [
        "Find it, done",
        "Check it, doing now, cutting the network",
        "Agree on it, blocked, Waits for: Remote protocol",
        "Update the guide, to do",
    ];
    assert_eq!(home.listed(), all);
    home.quiet_about("Ask first");
    home.quiet_about("in link.rs");

    home.tasks(
        THREE,
        &[("Find it", "done", None), ("Check it", "done", None)],
    );
    home.says("Three, working, B, 2 of 2 tasks\"");
    assert_eq!(home.listed(), ["Find it, done", "Check it, done"]);
    home.tasks(THREE, &[]);
    assert!(home.listed().is_empty() && !home.shows("command-center-bar-2"));
    assert_eq!(home.bounds("command-center-card-2").size, card.size);
    home.quiet_about(" tasks");
}

/// A long list opens around the task under way, and whole when asked to;
/// another session's opens around its own.
#[gpui::test]
fn a_long_list_opens_around_the_present_task(cx: &mut TestAppContext) {
    let mut home = Home::new(cx);
    home.cx.simulate_resize(size(px(1500.), px(2000.)));
    let titles: Vec<String> = (0..20).map(|n| format!("Task {n}.")).collect();
    let state = |n| match n {
        ..9 => "done",
        9 => "in_progress",
        _ => "pending",
    };
    let tasks = titles.iter().enumerate();
    let tasks: Vec<_> = tasks
        .map(|(n, title)| (&title[..], state(n), None))
        .collect();
    home.tasks(THREE, &tasks);
    home.target("command-center-target-2");
    home.redraw();
    assert_eq!(home.listed().len(), 7);
    assert_eq!(home.listed()[2], "Task 9., doing now");
    home.says("7 more");
    home.says("6 more");
    home.click("command-center-to-do-after");
    home.redraw();
    assert_eq!(home.listed().len(), 20);
    home.click("command-center-to-do-fewer");
    home.redraw();
    assert_eq!(home.listed().len(), 7);
    home.click("command-center-to-do-before");
    home.redraw();
    assert_eq!(home.listed().len(), 20);
    home.target("command-center-target-0");
    home.redraw();
    assert_eq!(home.talks_to(), "One");
    home.target("command-center-target-2");
    home.redraw();
    assert_eq!(home.talks_to(), "Three");
    assert_eq!(home.listed().len(), 7);
}
