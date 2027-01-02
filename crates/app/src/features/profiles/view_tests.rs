//! The library drawn: what fits, the keyboard, and what happens to unsaved
//! edits. Its rules are tested in `gentle_core::profiles`.

use std::cell::RefCell;
use std::rc::Rc;

use gentle_core::profiles::{Job, OrchestratorMode, ProfilesFile, Routing, parse_profiles};
use gpui_kit::component::input::InputState;
use gpui_kit::{
    AppContext as _, Context, Entity, Focusable as _, KeyBinding, Keystroke, Modifiers,
    ScrollHandle, Task, TestAppContext, VisualTestContext, Window, px, size,
};
use serde_json::{Value, json};

use super::library::Library;
use super::{
    ALL_ROW, Backend, Confirm, Leave, ModelChoice, ProfilesEvent, ProfilesView, job_row, parked,
};
use crate::features::session::{InertTestBackend, SessionView};
use crate::features::workspace::CloseOverlay;

const AGENTS: [&str; 3] = ["gentle-ai-worker", "review-risk", "my-agent"];
const OPUS: &str = "anthropic/claude-opus-5-5";
const SOL: &str = "openai-codex/gpt-6.2-sol";

fn names(names: &[&str]) -> Vec<String> {
    names.iter().map(|name| name.to_string()).collect()
}

fn models() -> Vec<ModelChoice> {
    [
        ("anthropic", "claude-opus-5-5"),
        ("openai-codex", "gpt-6.2-sol"),
    ]
    .map(|(provider, id)| ModelChoice {
        provider: provider.into(),
        id: id.into(),
        name: id.into(),
        thinking_levels: gentle_core::profiles::THINKING_LEVELS.to_vec(),
    })
    .into()
}

/// A store of `profiles`, each on Opus at high; the first is the default.
fn store(profiles: &[&str]) -> ProfilesFile {
    let routes = json!({
        "orchestrator": {"model": OPUS, "thinking": "high"},
        "gentle-ai-worker": {"model": OPUS, "thinking": "high"},
    });
    let all: serde_json::Map<String, serde_json::Value> = profiles
        .iter()
        .map(|name| (name.to_string(), routes.clone()))
        .collect();
    let text = json!({
        "kind": "gentle-pi.agent_model_profiles", "version": 1,
        "active": profiles[0], "profiles": all,
    });
    parse_profiles(&text.to_string()).unwrap().0
}

/// The screen on `file`, with no read started: none of this computer's
/// files.
fn screen(file: ProfilesFile, window: &mut Window, cx: &mut Context<ProfilesView>) -> ProfilesView {
    ProfilesView {
        env: None,
        cwd: std::env::temp_dir(),
        session: None,
        machine: None,
        backend: Backend::Legacy,
        local_loaded: false,
        definitions: None,
        clearing: None,
        asked: None,
        seeding: false,
        profiles_moved: false,
        io_jobs: 0,
        models: Rc::new(models()),
        loading: false,
        error: None,
        file,
        names: names(&AGENTS),
        pin: None,
        notices: Vec::new(),
        pi_default: None,
        in_session: None,
        claude_accounts: None,
        _accounts_read: Task::ready(()),
        selected: None,
        library: Library::opening(),
        parked: None,
        focus: cx.focus_handle(),
        stored: Routing::default(),
        draft: Routing::default(),
        stored_mode: OrchestratorMode::default(),
        draft_mode: OrchestratorMode::default(),
        stored_controlled: false,
        draft_controlled: false,
        status: None,
        sign_in: false,
        busy: false,
        name_mode: None,
        name_input: cx.new(|cx| InputState::new(window, cx)),
        profile_search: cx.new(|cx| InputState::new(window, cx)),
        custom_target: None,
        custom_input: cx.new(|cx| InputState::new(window, cx)),
        confirm: None,
        model_menu: None,
        model_search: cx.new(|cx| InputState::new(window, cx)),
        model_cursor: 0,
        model_scroll: ScrollHandle::new(),
        effort_menu: None,
        _subscriptions: Vec::new(),
        _deadline: Task::ready(()),
    }
}

type Events = Rc<RefCell<Vec<&'static str>>>;

fn opened<'a>(
    profiles: &[&str],
    width: f32,
    rem: f32,
    cx: &'a mut TestAppContext,
) -> (Entity<ProfilesView>, Events, &'a mut VisualTestContext) {
    cx.update(|cx| {
        gpui_kit::component::init(cx);
        crate::shared::themes::init(cx);
        crate::shared::backdrop::init(cx);
        cx.bind_keys([KeyBinding::new("escape", CloseOverlay, None)]);
    });
    let file = store(profiles);
    let (view, cx) = cx.add_window_view(|window, cx| {
        let mut view = screen(file, window, cx);
        view.reselect(false);
        view.focus.focus(window, cx);
        view
    });
    let events = Events::default();
    let seen = events.clone();
    cx.update(|window, cx| {
        window.set_rem_size(px(rem));
        cx.subscribe(&view, move |_, event: &ProfilesEvent, _| {
            seen.borrow_mut().push(match event {
                ProfilesEvent::Close => "close",
                _ => "other",
            })
        })
        .detach();
    });
    cx.simulate_resize(size(px(width), px(900.)));
    draw(cx);
    (view, events, cx)
}

fn draw(cx: &mut VisualTestContext) {
    // The first frame measures the screen; the next ones draw for it.
    for _ in 0..3 {
        cx.run_until_parked();
        cx.update(|window, cx| {
            let _ = window.draw(cx);
        });
    }
    cx.run_until_parked();
}

fn panes(cx: &mut VisualTestContext) -> (bool, bool) {
    (
        cx.debug_bounds("profiles-list-pane").is_some(),
        cx.debug_bounds("profiles-editor-pane").is_some(),
    )
}

/// "Use in this session" needs one in front: with none (the Command center)
/// it is off; with one it applies the profile, as always.
#[gpui::test]
fn using_a_profile_in_the_session_needs_one(cx: &mut TestAppContext) {
    for in_front in [false, true] {
        let (view, events, cx) = opened(&["daily"], 1200., 16., cx);
        view.update_in(cx, |view, window, cx| {
            if in_front {
                cx.set_global(InertTestBackend(Default::default()));
                let cwd = std::env::temp_dir();
                view.session = Some(cx.new(|cx| SessionView::new(cwd, None, window, cx, false)));
            }
            view.show_profile("daily".into(), cx);
        });
        draw(cx);
        let button = cx.debug_bounds("use-session").unwrap().center();
        cx.simulate_click(button, Modifiers::none());
        draw(cx);
        assert_eq!(events.borrow().contains(&"other"), in_front);
        assert_eq!(
            view.read_with(cx, |view, _| view.status.is_some()),
            in_front
        );
    }
}

#[gpui::test]
fn the_list_and_the_editor_sit_together_or_take_turns(cx: &mut TestAppContext) {
    let (view, _, cx) = opened(&["daily", "quick"], 1300., 16., cx);
    assert_eq!(panes(cx), (true, true), "wide");

    // The same window with the interface at 150 % has less room.
    cx.update(|window, _| window.set_rem_size(px(24.)));
    draw(cx);
    assert_eq!(panes(cx), (true, true), "866 px at 100 % still fit both");
    cx.simulate_resize(size(px(1100.), px(900.)));
    draw(cx);
    assert_eq!(panes(cx), (true, false), "the list first");

    cx.update(|window, cx| {
        view.update(cx, |view, cx| {
            view.leave(Leave::Switch("quick".into()), window, cx)
        })
    });
    draw(cx);
    assert_eq!(panes(cx), (false, true), "then the chosen profile");

    cx.simulate_resize(size(px(1300.), px(900.)));
    draw(cx);
    assert_eq!(panes(cx), (true, true), "and both again with room");
    view.read_with(cx, |view, _| {
        assert_eq!(view.selected.as_deref(), Some("quick"));
    });
}

#[gpui::test]
fn the_keyboard_goes_from_the_search_to_a_profile(cx: &mut TestAppContext) {
    let (view, _, cx) = opened(&["daily", "quick", "slow"], 1300., 16., cx);
    cx.update(|window, cx| {
        let search = view.read(cx).profile_search.focus_handle(cx);
        assert!(search.is_focused(window), "opening gives it to the search");
    });
    cx.simulate_input("qui");
    draw(cx);
    view.update(cx, |view, cx| assert_eq!(view.rows(cx).len(), 2));

    let row = |name: &str, cx: &mut VisualTestContext| {
        let key = format!("profile {name}");
        cx.update(|window, cx| view.read(cx).library.row_focus(&key, cx).is_focused(window))
    };
    cx.update(|window, cx| view.update(cx, |view, cx| view.show_all(window, cx)));
    draw(cx);
    cx.update(|window, cx| {
        view.update(cx, |view, cx| {
            assert!(view.search_key(&Keystroke::parse("down").unwrap(), window, cx))
        })
    });
    draw(cx);
    assert!(row("daily", cx), "down enters the list");
    cx.simulate_keystrokes("end");
    draw(cx);
    assert!(row("slow", cx));
    cx.simulate_keystrokes("up");
    draw(cx);
    assert!(row("quick", cx));
}

#[gpui::test]
fn escape_asks_before_leaving_unsaved_edits(cx: &mut TestAppContext) {
    let (view, events, cx) = opened(&["daily", "quick"], 1300., 16., cx);
    view.update(cx, |view, cx| {
        view.set_thinking(ALL_ROW, Some("low".into()), cx)
    });
    draw(cx);

    cx.simulate_keystrokes("escape");
    draw(cx);
    view.read_with(cx, |view, _| {
        assert!(matches!(view.confirm, Some(Confirm::Unsaved(Leave::Close))));
    });
    // Again closes the question, and the edits stay.
    cx.simulate_keystrokes("escape");
    draw(cx);
    view.read_with(cx, |view, _| {
        assert!(view.confirm.is_none());
        assert!(view.change_count() > 0);
    });
    assert!(events.borrow().is_empty(), "the screen stayed");

    view.update(cx, |view, cx| view.discard(cx));
    draw(cx);
    cx.simulate_keystrokes("escape");
    draw(cx);
    assert_eq!(*events.borrow(), ["close"]);
}

#[gpui::test]
fn all_agents_sets_every_agent_and_discard_undoes_it(cx: &mut TestAppContext) {
    let (view, _, cx) = opened(&["daily"], 1300., 16., cx);
    view.update(cx, |view, cx| {
        let saved = view.draft.clone();
        view.set_model(ALL_ROW, Some(SOL.into()), cx);
        view.set_fast(ALL_ROW, true, cx);
        for agent in ["orchestrator"].iter().chain(&AGENTS) {
            let entry = view.draft.get(agent).expect(agent);
            assert_eq!(entry.model.as_deref(), Some(SOL), "{agent}");
            assert_eq!(entry.tier.as_deref(), Some("fast"), "{agent}");
        }
        assert_eq!(
            view.draft.orchestrator().unwrap().thinking.as_deref(),
            Some("high"),
            "its effort stays"
        );
        assert_eq!(view.file.get("daily"), Some(&saved), "nothing is saved");
        view.discard(cx);
        assert_eq!(view.draft, saved);
    });
    draw(cx);
}

#[gpui::test]
fn edits_come_back_when_the_screen_went_without_asking(cx: &mut TestAppContext) {
    let (view, _, cx) = opened(&["daily", "quick"], 1300., 16., cx);
    view.update(cx, |view, cx| {
        view.set_model(ALL_ROW, Some(SOL.into()), cx);
        let edited = view.draft.clone();
        view.park(cx);
        assert!(
            parked::take(Some("studio"), cx).is_none(),
            "another machine"
        );

        // The next screen on this computer.
        view.reset_draft();
        view.selected = None;
        view.parked = parked::take(None, cx);
        view.reselect(false);
        assert_eq!(view.selected.as_deref(), Some("daily"));
        assert_eq!(view.draft, edited);
        assert!(parked::take(None, cx).is_none(), "only once");
    });
}

#[gpui::test]
fn opening_on_a_profile_shows_it_and_its_group(cx: &mut TestAppContext) {
    let bench: Vec<String> = (0..9).map(|n| format!("bench-{n}")).collect();
    let mut all = vec!["daily"];
    all.extend(bench.iter().map(String::as_str));
    let (view, _, cx) = opened(&all, 1300., 16., cx);
    view.update(cx, |view, cx| {
        let listed = view.rows(cx).len();
        view.show_profile("bench-4".into(), cx);
        assert_eq!(view.selected.as_deref(), Some("bench-4"));
        assert_eq!(view.rows(cx).len(), listed + 9, "its group opened");
    });
    draw(cx);
}

const SONNET: &str = "claude-code/claude-sonnet-5-5";
const GEMINI: &str = "antigravity/gemini-3-pro";

/// [`opened`] on `daily`, in a tab whose session offers the user's Claude and
/// Antigravity or not.
fn beside_subscriptions(
    offered: bool,
    cx: &mut TestAppContext,
) -> (Entity<ProfilesView>, &mut VisualTestContext) {
    let (view, _, cx) = opened(&["daily"], 900., 16., cx);
    view.update_in(cx, |view, window, cx| {
        cx.set_global(InertTestBackend(Default::default()));
        let cwd = std::env::temp_dir();
        view.session = Some(cx.new(|cx| SessionView::new(cwd, None, window, cx, false)));
        view.show_profile("daily".into(), cx);
        if offered {
            let models = [SONNET, GEMINI].map(|model| {
                let (provider, id) = model.split_once('/').unwrap();
                ModelChoice {
                    provider: provider.into(),
                    id: id.into(),
                    name: id.into(),
                    thinking_levels: vec!["low", "high"],
                }
            });
            Rc::make_mut(&mut view.models).extend(models);
        }
    });
    (view, cx)
}

fn typed(view: &Entity<ProfilesView>, key: &str, id: &str, cx: &mut VisualTestContext) {
    view.update_in(cx, |view, window, cx| {
        view.open_custom(key, window, cx);
        let input = view.custom_input.clone();
        input.update(cx, |input, cx| input.set_value(id, window, cx));
        view.submit_custom(window, cx);
    });
}

fn model_of(view: &Entity<ProfilesView>, key: &str, cx: &mut VisualTestContext) -> Option<String> {
    view.read_with(cx, |view, _| view.draft.get(key)?.model.clone())
}

fn tone(view: &Entity<ProfilesView>, cx: &mut VisualTestContext) -> Option<&'static str> {
    view.read_with(cx, |view, _| view.status_tone())
}

/// S14: they are offered as any other provider, by name and never as an id to
/// type, for the orchestrator, every agent at once and each role. Antigravity
/// can't do the reviews: there its models are listed off (`- `), under why
/// (S18). A session that has none (in WSL, a container) offers none.
#[gpui::test]
fn the_providers_by_subscription_are_offered_as_any_other(cx: &mut TestAppContext) {
    let before = ["Inherit", "# anthropic", OPUS, "# openai-codex", SOL];
    for offered in [false, true] {
        let (view, cx) = beside_subscriptions(offered, cx);
        let with = |more: &[&str]| -> Vec<String> {
            let more = if offered { more } else { &[] };
            names(&[&before[..], more, &["Custom"]].concat())
        };
        let theirs = [
            "# Anthropic · subscription",
            SONNET,
            "# Gemini · subscription",
            GEMINI,
        ];
        view.read_with(cx, |view, cx| {
            for key in ["orchestrator", ALL_ROW, "gentle-ai-worker"] {
                assert_eq!(view.offered(key, cx), with(&theirs), "{key}");
            }
            let off = format!("- {GEMINI}");
            let reviews = [theirs[0], theirs[1], theirs[2], "! reviews", &off];
            assert_eq!(view.offered("review-risk", cx), with(&reviews));
        });
    }
}

/// A list that comes while the picker is open keeps what it highlights, on
/// whichever row it is now: Enter picks that.
#[gpui::test]
fn a_new_list_keeps_what_the_picker_highlights(cx: &mut TestAppContext) {
    let (view, _, cx) = opened(&["daily"], 900., 16., cx);
    view.update_in(cx, |view, window, cx| {
        view.show_profile("daily".into(), cx);
        view.set_model_menu(Some("my-agent".into()), window, cx);
        for _ in 0..2 {
            view.model_menu_key(&Keystroke::parse("down").unwrap(), window, cx);
        }
        let first = ModelChoice {
            provider: "a-new-one".into(),
            ..models().remove(0)
        };
        view.set_models([vec![first], models()].concat(), cx);
        view.model_menu_key(&Keystroke::parse("enter").unwrap(), window, cx);
    });
    assert_eq!(model_of(&view, "my-agent", cx).as_deref(), Some(SOL));
}

/// S14 and S16: any agent takes Claude, the reviews too, which don't take
/// Antigravity; the row of all sets that one on the rest and says so.
#[gpui::test]
fn every_agent_takes_claude_and_the_reviews_no_antigravity(cx: &mut TestAppContext) {
    let (view, cx) = beside_subscriptions(true, cx);
    typed(&view, "orchestrator", SONNET, cx);
    assert_eq!(model_of(&view, "orchestrator", cx).as_deref(), Some(SONNET));
    assert_eq!(tone(&view, cx), Some("info"));
    // Refused, and nothing changes.
    typed(&view, "review-risk", GEMINI, cx);
    assert_eq!(model_of(&view, "review-risk", cx), None);
    assert_eq!(tone(&view, cx), Some("bad"));
    typed(&view, ALL_ROW, GEMINI, cx);
    for key in ["orchestrator", "gentle-ai-worker", "my-agent"] {
        assert_eq!(model_of(&view, key, cx).as_deref(), Some(GEMINI), "{key}");
    }
    assert_eq!(model_of(&view, "review-risk", cx), None);
    assert_eq!(tone(&view, cx), Some("warn"));
    typed(&view, ALL_ROW, SONNET, cx);
    for key in ["orchestrator", "gentle-ai-worker", "review-risk"] {
        assert_eq!(model_of(&view, key, cx).as_deref(), Some(SONNET), "{key}");
    }
    assert_eq!(tone(&view, cx), Some("info"));
    typed(&view, "my-agent", GEMINI, cx);
    // A provider alone is no model.
    typed(&view, "my-agent", "claude-code/", cx);
    assert_eq!(model_of(&view, "my-agent", cx).as_deref(), Some(GEMINI));
    assert_eq!(tone(&view, cx), Some("bad"));
}

#[gpui::test]
fn one_this_session_cant_run_is_told(cx: &mut TestAppContext) {
    let (view, cx) = beside_subscriptions(false, cx);
    for key in ["gentle-ai-worker", "review-risk"] {
        typed(&view, key, SONNET, cx);
        assert_eq!(tone(&view, cx), Some("warn"), "{key}");
    }
    typed(&view, "gentle-ai-worker", "somewhere/else", cx);
    assert_eq!(tone(&view, cx), Some("info"));
}

const NO_REVIEWS: &str =
    "Antigravity can't do reviews: it needs its tools to start, and a review has none.";
const NO_RDD: &str =
    "With Antigravity as the orchestrator, RDD (Gentle AI's code reviews) doesn't run.";

/// What a screen reader finds with `role`: each one's name, and whether it
/// offers no click.
fn heard(role: &str, cx: &mut VisualTestContext) -> Vec<(String, bool)> {
    cx.simulate_accessibility_activation();
    draw(cx);
    let tree = cx
        .update(|window, _| window.debug_a11y_tree_json())
        .unwrap();
    let tree: Value = serde_json::from_str(&tree).unwrap();
    let mut nodes = vec![&tree];
    let mut found = Vec::new();
    while let Some(node) = nodes.pop() {
        let aria = &node["aria"];
        if aria["role"] == role {
            let label = aria["label"].as_str().unwrap_or_default().to_string();
            let clicks = aria["on_action"].as_array();
            let clicks = clicks.is_some_and(|all| all.iter().any(|action| action == "Click"));
            found.push((label, !clicks));
        }
        match node {
            Value::Array(items) => nodes.extend(items),
            Value::Object(items) => nodes.extend(items.values()),
            _ => {}
        }
    }
    found
}

/// How many times the screen says `text` as a note.
fn noted(text: &str, cx: &mut VisualTestContext) -> usize {
    let notes = heard("Note", cx);
    notes.iter().filter(|(label, _)| label == text).count()
}

fn menu(view: &Entity<ProfilesView>, key: Option<&str>, search: &str, cx: &mut VisualTestContext) {
    view.update_in(cx, |view, window, cx| {
        view.set_model_menu(key.map(str::to_string), window, cx);
        let field = view.model_search.clone();
        field.update(cx, |field, cx| field.set_value(search, window, cx));
    });
    draw(cx);
}

/// S18: in a review's picker Antigravity's models show off, with why once
/// over them, also when only they match the search. No click nor key picks
/// one. It holds narrow and at any interface size.
#[gpui::test]
fn a_review_shows_antigravity_off_with_why(cx: &mut TestAppContext) {
    let (view, cx) = beside_subscriptions(true, cx);
    let review = job_row(Job::Review);
    view.update(cx, |view, cx| {
        // Two, so that the job opens and has a row for each.
        view.names.push("review-readability".into());
        view.library.open_jobs.push(Job::Review);
        cx.notify();
    });
    for rem in [12.8, 16., 24.] {
        cx.update(|window, _| window.set_rem_size(px(rem)));
        for (key, search) in [(&*review, ""), ("review-risk", "gemini")] {
            menu(&view, Some(key), search, cx);
            let options = heard("ListBoxOption", cx);
            for (name, off) in &options {
                assert_eq!(*off, name == "gemini-3-pro", "{name} at {rem}");
            }
            assert!(options.iter().any(|(_, off)| *off), "{options:?}");
            assert!(
                options
                    .iter()
                    .all(|(name, _)| !name.starts_with("No model matches"))
            );
            assert_eq!(noted(NO_REVIEWS, cx), 1, "{search} at {rem}");

            // They are the last of a list that scrolls.
            view.update(cx, |view, cx| {
                view.model_scroll.scroll_to_bottom();
                cx.notify();
            });
            draw(cx);
            let why = cx.debug_bounds("model-menu-no-reviews").unwrap();
            let row = cx.debug_bounds("model-menu-off").unwrap();
            assert!(why.bottom() <= row.top(), "over them at {rem}");
            assert!(why.right() <= row.right(), "inside the list at {rem}");
            cx.simulate_click(row.center(), Modifiers::none());
            draw(cx);
            assert_eq!(view.read_with(cx, |view, _| view.change_count()), 0);
            assert!(cx.debug_bounds("model-menu-off").is_some(), "still open");
            // Enter after as many keys as reach any row.
            for downs in 0..options.len() {
                menu(&view, None, "", cx);
                menu(&view, Some(key), search, cx);
                view.update_in(cx, |view, window, cx| {
                    for key in vec!["down"; downs].into_iter().chain(["enter"]) {
                        view.model_menu_key(&Keystroke::parse(key).unwrap(), window, cx);
                    }
                });
                assert_ne!(model_of(&view, "review-risk", cx).as_deref(), Some(GEMINI));
                view.update(cx, |view, cx| view.discard(cx));
            }
        }
    }
    // The row of all still takes it, with no reason to give.
    menu(&view, Some(ALL_ROW), "", cx);
    assert!(heard("ListBoxOption", cx).iter().all(|(_, off)| !off));
    assert_eq!(noted(NO_REVIEWS, cx), 0);
}

/// S18: a profile saved with Antigravity in a review says on that row that it
/// doesn't work and why, on its agent's once the job is open, until it has
/// another model.
#[gpui::test]
fn a_saved_review_on_antigravity_says_it_doesnt_work(cx: &mut TestAppContext) {
    let (view, cx) = beside_subscriptions(true, cx);
    assert_eq!(noted(NO_REVIEWS, cx), 0);
    saved_on_antigravity(&view, "review-risk", cx);
    assert_eq!(noted(NO_REVIEWS, cx), 1);
    assert_eq!(noted(NO_RDD, cx), 0);
    view.update(cx, |view, cx| {
        view.names.push("review-readability".into());
        view.library.open_jobs.push(Job::Review);
        cx.notify();
    });
    assert_eq!(noted(NO_REVIEWS, cx), 1, "only the agent that has it");
    view.update(cx, |view, cx| {
        view.set_model("review-risk", Some(SONNET.into()), cx)
    });
    assert_eq!(noted(NO_REVIEWS, cx), 0);
}

/// `daily`, saved with `agent` on Antigravity, shown.
fn saved_on_antigravity(view: &Entity<ProfilesView>, agent: &str, cx: &mut VisualTestContext) {
    let text = json!({
        "kind": "gentle-pi.agent_model_profiles", "version": 1, "active": "daily",
        "profiles": {"daily": {agent: {"model": GEMINI, "thinking": "high"}}},
    });
    view.update(cx, |view, cx| {
        view.discard(cx);
        view.file = parse_profiles(&text.to_string()).unwrap().0;
        view.show_profile("daily".into(), cx);
    });
    draw(cx);
}

/// S18: while the orchestrator is on Antigravity its row says that RDD won't
/// run, in a saved profile too, and nothing is blocked by it.
#[gpui::test]
fn the_orchestrator_on_antigravity_says_rdd_doesnt_run(cx: &mut TestAppContext) {
    let (view, cx) = beside_subscriptions(true, cx);
    assert_eq!(noted(NO_RDD, cx), 0);
    for key in ["orchestrator", ALL_ROW] {
        view.update(cx, |view, cx| view.set_model(key, Some(GEMINI.into()), cx));
        assert_eq!(noted(NO_RDD, cx), 1, "{key}");
        // Another action's words at the bottom don't take it away.
        view.update(cx, |view, cx| {
            view.set_thinking(ALL_ROW, Some("low".into()), cx)
        });
        assert_eq!(noted(NO_RDD, cx), 1, "{key}");
        view.update(cx, |view, cx| {
            view.set_model("orchestrator", Some(SONNET.into()), cx)
        });
        assert_eq!(noted(NO_RDD, cx), 0, "{key}");
    }
    saved_on_antigravity(&view, "orchestrator", cx);
    for (width, rem) in [(1300., 16.), (500., 12.8), (500., 16.), (900., 24.)] {
        cx.update(|window, _| window.set_rem_size(px(rem)));
        cx.simulate_resize(size(px(width), px(900.)));
        draw(cx);
        assert_eq!(noted(NO_RDD, cx), 1, "{width} at {rem}");
        let pane = cx.debug_bounds("profiles-editor-pane").unwrap();
        let privacy = cx.debug_bounds("profiles-privacy").unwrap();
        assert!(privacy.left() >= pane.left() && privacy.right() <= pane.right());
        let note = cx.debug_bounds("orchestrator-no-rdd").unwrap();
        assert!(note.left() >= pane.left() && note.right() <= pane.right());
        assert!(note.bottom() <= pane.bottom(), "in view at {width}, {rem}");
    }
    view.update(cx, |view, cx| view.use_in_session(cx));
    assert_eq!(tone(&view, cx), Some("good"));
}

impl ProfilesView {
    /// The screen on this computer's files, `daily` shown, for `session`.
    pub(crate) fn on_files(
        session: Entity<SessionView>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut view = screen(store(&["daily"]), window, cx);
        view._subscriptions = vec![cx.observe(&session, |view, _, cx| view.session_changed(cx))];
        view.session = Some(session);
        view.show_profile("daily".into(), cx);
        view
    }
}
