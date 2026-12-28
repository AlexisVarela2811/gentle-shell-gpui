//! The library drawn: what fits, the keyboard, and what happens to unsaved
//! edits. Its rules are tested in `gentle_core::profiles`.

use std::cell::RefCell;
use std::rc::Rc;

use gentle_core::profiles::{OrchestratorMode, ProfilesFile, Routing, parse_profiles};
use gpui_kit::component::input::InputState;
use gpui_kit::{
    AppContext as _, Context, Entity, Focusable as _, KeyBinding, Keystroke, Modifiers,
    ScrollHandle, Task, TestAppContext, VisualTestContext, Window, px, size,
};
use serde_json::json;

use super::library::Library;
use super::{ALL_ROW, Backend, Confirm, Leave, ModelChoice, ProfilesEvent, ProfilesView, parked};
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

/// [`opened`] on `daily`, in a tab whose session has `run_agent` or not, and
/// with a model that a Claude tab knows.
fn beside_run_agent(
    has_it: bool,
    cx: &mut TestAppContext,
) -> (Entity<ProfilesView>, &mut VisualTestContext) {
    let (view, _, cx) = opened(&["daily"], 900., 16., cx);
    view.update_in(cx, |view, window, cx| {
        cx.set_global(InertTestBackend(Default::default()));
        let cwd = std::env::temp_dir();
        let session = cx.new(|cx| SessionView::new(cwd, None, window, cx, false));
        session.update(cx, |session, _| {
            session.lists_command(if has_it {
                pi_rpc::extensions::STOP_RUN_AGENT
            } else {
                "gentle:mode"
            });
        });
        view.session = Some(session);
        view.show_profile("daily".into(), cx);
        view.know_models(vec![ModelChoice {
            provider: "claude-code".into(),
            id: "claude-sonnet-5-5".into(),
            name: "Sonnet 5.5".into(),
            thinking_levels: vec!["low", "high"],
        }]);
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

/// The user's Claude and Antigravity, for the roles that `run_agent` runs.
#[gpui::test]
fn other_agents_are_offered_only_where_they_can_run(cx: &mut TestAppContext) {
    let before = [
        "Inherit",
        "# anthropic",
        OPUS,
        "# openai-codex",
        SOL,
        "Custom",
    ];
    let with = [
        "Inherit",
        "# anthropic",
        OPUS,
        "# openai-codex",
        SOL,
        "# claude-code",
        "claude-code/claude-sonnet-5-5",
        "Write(\"claude-code\")",
        "# antigravity",
        "Write(\"antigravity\")",
        "Custom",
    ];
    for (has_it, role) in [(false, &before[..]), (true, &with[..])] {
        let (view, cx) = beside_run_agent(has_it, cx);
        view.read_with(cx, |view, cx| {
            assert_eq!(view.offered("gentle-ai-worker", cx), role);
            // The orchestrator is the tab's own agent, and is in the row of all.
            assert_eq!(view.offered("orchestrator", cx), before);
            assert_eq!(view.offered(ALL_ROW, cx), before);
            // Gentle Shell runs its reviews itself.
            assert_eq!(view.offered("review-risk", cx), before);
        });
    }
}

#[gpui::test]
fn a_role_goes_to_another_agent_by_an_id_written_by_hand(cx: &mut TestAppContext) {
    let (view, cx) = beside_run_agent(true, cx);
    let model = |key: &str, cx: &mut VisualTestContext| {
        view.read_with(cx, |view, _| {
            view.draft.get(key).and_then(|entry| entry.model.clone())
        })
    };
    let tone = |cx: &mut VisualTestContext| view.read_with(cx, |view, _| view.status_tone());
    typed(&view, "gentle-ai-worker", "antigravity/gemini-3-pro", cx);
    let worker = model("gentle-ai-worker", cx);
    assert_eq!(worker.as_deref(), Some("antigravity/gemini-3-pro"));
    assert_eq!(tone(cx), Some("info"));
    // Gentle Shell's own format, which it reads as any other model.
    let saved = view.read_with(cx, |view, _| view.draft.to_json());
    let route = json!({"model": "antigravity/gemini-3-pro", "thinking": "high"});
    assert_eq!(saved["gentle-ai-worker"], route);
    // A provider alone is no model.
    typed(&view, "my-agent", "claude-code/", cx);
    assert_eq!((model("my-agent", cx), tone(cx)), (None, Some("bad")));
    // Neither the orchestrator nor the row that has it.
    for key in ["orchestrator", ALL_ROW] {
        typed(&view, key, "claude-code/opus", cx);
        assert_eq!(model("orchestrator", cx).as_deref(), Some(OPUS));
        assert_eq!((model("my-agent", cx), tone(cx)), (None, Some("bad")));
    }
    // Gentle Shell runs its reviews itself: it is told what comes of it.
    typed(&view, "review-risk", "claude-code/opus", cx);
    assert_eq!(
        model("review-risk", cx).as_deref(),
        Some("claude-code/opus")
    );
    assert_eq!(tone(cx), Some("warn"));
}

#[gpui::test]
fn an_agent_this_session_cant_run_is_told(cx: &mut TestAppContext) {
    let (view, cx) = beside_run_agent(false, cx);
    let tone = |cx: &mut VisualTestContext| view.read_with(cx, |view, _| view.status_tone());
    typed(&view, "gentle-ai-worker", "claude-code/opus", cx);
    assert_eq!(tone(cx), Some("warn"));
    typed(&view, "gentle-ai-worker", "somewhere/else", cx);
    assert_eq!(tone(cx), Some("info"));
}
