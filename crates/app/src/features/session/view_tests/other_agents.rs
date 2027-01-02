//! A tab that Claude or Antigravity runs: what it says, what it offers and
//! what never leaves it. Nothing starts a process, so these run on every
//! system.

use std::time::Duration;

use gentle_core::gentle_state::PermissionMode;
use gpui_kit::{Entity, TestAppContext, VisualTestContext, px};
use pi_rpc::desktop_rpc::{ConfigStore, SCHEMA, WIDGET_KEY};
use pi_rpc::remote::relay::{self, Agent, SessionInfo};
use serde_json::json;

use super::super::state::BackendStatus;
use super::super::{SessionEvent, SessionView};
use super::sleep::{KEY, Played, SESSION, listed, session_attached, tab as remote_tab};
use super::{click, composer_text, drawn, press_enter, tab, type_text};
use crate::features::profiles::{ConfigFailure, ConfigOutcome};
use crate::features::remote;

/// A tab `agent` runs, none started.
fn run_by(
    agent: Option<Agent>,
    cx: &mut TestAppContext,
) -> (Entity<SessionView>, &mut VisualTestContext) {
    let (view, cx) = tab(cx);
    view.update(cx, |view, cx| {
        view.run_by(agent);
        cx.notify();
    });
    (view, cx)
}

/// Its session as its server lists it, on `agent`.
fn listed_by(agent: Option<Agent>) -> SessionInfo {
    SessionInfo {
        agent,
        ..listed(false)
    }
}

/// What the tab says when `text` is sent, and what stays in the composer.
fn says(view: &Entity<SessionView>, cx: &mut VisualTestContext, text: &str) -> String {
    let notes = |cx: &mut VisualTestContext| {
        view.read_with(cx, |view, _| format!("{:?}", view.transcript.items))
    };
    let before = notes(cx);
    type_text(view, cx, text);
    press_enter(view, cx);
    cx.run_until_parked();
    let after = notes(cx);
    after
        .strip_prefix(before.trim_end_matches(']'))
        .unwrap_or(&after)
        .to_string()
}

/// S7: the `/` menu has the app's commands that work with any agent and the
/// agent's own; never Gentle Shell's.
#[gpui::test]
fn the_menu_leaves_out_what_only_gentle_shell_does(cx: &mut TestAppContext) {
    let (view, cx) = run_by(None, cx);
    let names = |cx: &mut VisualTestContext| {
        view.update(cx, |view, _| {
            view.commands = vec![("pr-comments".into(), "Read them".into())];
            view.commands()
                .into_iter()
                .map(|row| row.name)
                .collect::<Vec<_>>()
        })
    };
    let has = |names: &[String], name: &str| names.iter().any(|found| found == name);
    let shell = names(cx);
    for name in ["fork", "export", "model", "pr-comments"] {
        assert!(has(&shell, name), "Gentle Shell keeps /{name}");
    }
    view.update(cx, |view, _| view.run_by(Some(Agent::Claude)));
    let claude = names(cx);
    for name in ["fork", "clone", "export", "reload", "login"] {
        assert!(!has(&claude, name), "/{name} is Gentle Shell's");
    }
    assert!(!claude.iter().any(|name| name.starts_with("gentle:")));
    for name in ["model", "compact", "pr-comments"] {
        assert!(has(&claude, name), "/{name} is missing");
    }
}

/// S7: one of Gentle Shell's commands written in another agent's tab is
/// answered there: the agent never gets it as a message.
#[gpui::test]
fn gentle_shells_commands_never_reach_another_agent(cx: &mut TestAppContext) {
    let (view, mut played, cx) = remote_tab(vec![listed_by(Some(Agent::Claude))], cx);
    for command in ["/gentle:profiles", "/fork", "/clone", "/export notes.html"] {
        let name = command.split(' ').next().unwrap();
        let said = says(&view, cx, command);
        let expected = format!("{name} doesn't work with Anthropic · subscription");
        assert!(said.contains(&expected), "{command}: {said}");
        assert_eq!(composer_text(&view, cx), "");
    }
    played.settle(&view, cx);
    let asked = played.sent_of("request");
    let prompts = asked
        .iter()
        .filter(|sent| sent["command"]["type"] == "prompt");
    assert_eq!(prompts.count(), 0, "{asked:?}");
    says(&view, cx, "/new");
    played.settle(&view, cx);
    let asked = played.sent_of("request");
    let kinds: Vec<_> = asked.iter().map(|sent| &sent["command"]["type"]).collect();
    assert!(kinds.contains(&&json!("new_session")), "{kinds:?}");
    assert!(!kinds.contains(&&json!("prompt")), "{kinds:?}");
}

/// S26: the tools of Claude and Antigravity have Gentle Design's command. The
/// tab may not list it yet.
#[gpui::test]
fn gentle_design_reaches_another_agent(cx: &mut TestAppContext) {
    for agent in [Agent::Claude, Agent::Antigravity] {
        let (view, mut played, cx) = remote_tab(vec![listed_by(Some(agent))], cx);
        played.sent.clear();
        let said = says(&view, cx, "/gentle:design A login");
        assert!(!said.contains("doesn't work with"), "{said}");
        played.settle(&view, cx);
        let asked = played.sent_of("request");
        let prompts = asked
            .iter()
            .filter(|sent| sent["command"]["type"] == "prompt");
        let prompts: Vec<_> = prompts.map(|sent| &sent["command"]["message"]).collect();
        assert_eq!(prompts, [&json!("/gentle:design A login")], "{asked:?}");
    }
}

/// S13: a `!command` runs and stops the same in every tab.
#[gpui::test]
fn a_shell_command_runs_with_any_agent(cx: &mut TestAppContext) {
    for agent in [None, Some(Agent::Claude), Some(Agent::Antigravity)] {
        let (view, mut played, cx) = remote_tab(vec![listed_by(agent)], cx);
        for (typed, hidden) in [("!ls", false), ("!!ls", true)] {
            played.sent.clear();
            says(&view, cx, typed);
            played.settle(&view, cx);
            let sent = played.sent_of("request");
            let bash = sent.iter().find(|sent| sent["command"]["type"] == "bash");
            let bash = &bash.unwrap_or_else(|| panic!("{agent:?}: {sent:?}"))["command"];
            assert_eq!(bash["command"], "ls");
            assert_eq!(bash["excludeFromContext"], hidden);
            view.update(cx, |view, cx| view.stop(cx));
            played.settle(&view, cx);
            answer(&played, "abort_bash", json!({"success": true}));
            let ended = json!({"output": "a.txt\n", "cancelled": true, "truncated": false});
            answer(&played, "bash", json!({"success": true, "data": ended}));
            played.settle(&view, cx);
            let items = view.read_with(cx, |view, _| format!("{:?}", view.transcript.items));
            assert!(items.contains("a.txt"), "{items}");
        }
    }
}

/// S13: the limits its program tells show as Gentle Shell's do, and only
/// those: the app asks nobody.
#[gpui::test]
fn the_plan_limits_an_agent_tells_show(cx: &mut TestAppContext) {
    for agent in [Agent::Claude, Agent::Antigravity] {
        let provider = agent.provider();
        let (view, mut played, cx) = remote_tab(vec![listed_by(Some(agent))], cx);
        view.update(cx, |view, cx| {
            view.models.current = Some(model(provider, "fable", "Fable"));
            cx.notify();
        });
        played.settle(&view, cx);
        assert!(!drawn(cx, "plan-limits-chip"));
        assert_eq!(drawn(cx, "plan-limits-waiting"), agent == Agent::Claude);
        assert!(played.sent_of("desktop").is_empty());
        let limits = json!([{"name": "claude", "limitReached": false, "windows": [{"label": "7d",
            "usedPercent": 23, "windowSeconds": 604_800, "resetAt": null}]}]);
        let snapshot = json!({"provider": provider, "status": "ok", "fetchedAt": 1,
            "limits": limits});
        let said = json!({"schema": SCHEMA, "kind": "event", "seq": 2, "event": "rate_limit",
            "data": {"source": "response", "snapshots": [snapshot]}});
        let widget = json!({"type": "extension_ui_request", "id": "w", "method": "setWidget",
            "widgetKey": WIDGET_KEY, "widgetLines": [said.to_string()]});
        played.session.deliver(&relay::event(SESSION, widget));
        played.settle(&view, cx);
        assert!(drawn(cx, "plan-limits-chip"), "{provider}");
        assert!(!drawn(cx, "plan-limits-waiting"));
    }
}

/// A turn of Claude's that ends without its limits is no reason to go on
/// waiting for them; the next one can tell them, and so can another process.
#[gpui::test]
fn the_wait_for_plan_limits_ends_with_the_turn(cx: &mut TestAppContext) {
    let (view, mut played, cx) = remote_tab(vec![listed_by(Some(Agent::Claude))], cx);
    view.update(cx, |view, cx| {
        view.models.current = Some(model("claude-code", "fable", "Fable"));
        cx.notify();
    });
    let mut shows = |records: &[serde_json::Value], cx: &mut VisualTestContext| {
        for record in records {
            played.session.deliver(record);
        }
        played.settle(&view, cx);
        ["plan-limits-waiting", "plan-limits-chip"].map(|it| drawn(cx, it))
    };
    let event = |record| relay::event(SESSION, record);
    let turn = [
        event(json!({"type": "agent_start"})),
        event(json!({"type": "agent_settled", "aborted": false})),
    ];
    assert_eq!(shows(&turn[..1], cx), [true, false], "it can still tell");
    assert_eq!(shows(&turn[1..], cx), [false, false]);
    let limits = json!([{"name": "claude", "limitReached": false, "windows": [{"label": "7d",
        "usedPercent": 23, "windowSeconds": 604_800, "resetAt": null}]}]);
    let snapshot = json!({"provider": "claude-code", "status": "ok", "fetchedAt": 1,
        "limits": limits});
    let said = json!({"schema": SCHEMA, "kind": "event", "seq": 2, "event": "rate_limit",
        "data": {"source": "response", "snapshots": [snapshot]}});
    let widget = json!({"type": "extension_ui_request", "id": "w", "method": "setWidget",
        "widgetKey": WIDGET_KEY, "widgetLines": [said.to_string()]});
    let told = [turn[0].clone(), event(widget), turn[1].clone()];
    assert_eq!(shows(&told, cx), [false, true]);
    let replaced = [relay::agent_replaced(SESSION)];
    assert_eq!(shows(&replaced, cx), [true, false], "another process");
}

/// S6: a model whose name doesn't say whose it is ("Orchestrator (Neon)" is
/// Antigravity's own) has beside it who runs it, while there is room.
#[gpui::test]
fn the_model_says_whose_agent_runs_it(cx: &mut TestAppContext) {
    let (view, cx) = tab(cx);
    for (provider, says) in [
        ("antigravity", Some("Gemini · subscription")),
        ("claude-code", Some("Anthropic · subscription")),
        ("openai-codex", None),
    ] {
        view.update(cx, |view, cx| {
            view.models.current = Some(model(provider, "neon", "Orchestrator (Neon)"));
            cx.notify();
        });
        view.read_with(cx, |view, cx| {
            assert_eq!(view.model_runs_on(cx).as_deref(), says, "{provider}");
            assert_eq!(view.model_label(cx), "Orchestrator (Neon)");
        });
        for (width, scale) in [360., 560., 900.]
            .into_iter()
            .flat_map(|width| [0.8, 1., 1.5].map(|scale| (width, scale)))
        {
            cx.simulate_resize(gpui_kit::size(px(width), px(700.)));
            cx.update(|window, _| window.set_rem_size(px(16. * scale)));
            view.update(cx, |view, cx| {
                view.pane_width.set(width);
                cx.notify();
            });
            let at = format!("{provider} {width} px at {scale}");
            let narrow = width < f32::from(px(520. * scale));
            assert_eq!(
                drawn(cx, "model-runs-on"),
                says.is_some() && !narrow,
                "{at}"
            );
            let chip = cx.debug_bounds("model-chip").expect(&at);
            assert!(chip.right() <= px(width), "{at}: {chip:?}");
        }
    }
}

/// While its server changes what runs it, a session answers nothing: a
/// request's time doesn't count then. One that is only slow runs out of it.
#[gpui::test]
fn a_change_of_agent_is_no_time_out(cx: &mut TestAppContext) {
    let (view, mut played, cx) = on_opus(cx);
    let timed_out = |view: &Entity<SessionView>, cx: &mut VisualTestContext| {
        let outcomes = view.update(cx, |view, _| view.take_config_outcomes());
        let late = ConfigOutcome::Failed(ConfigFailure::Timeout);
        outcomes.iter().any(|(_, outcome)| *outcome == late)
    };
    view.update(cx, |view, cx| {
        view.config_get(ConfigStore::Models, cx).unwrap();
    });
    played.settle(&view, cx);
    let wait = |played: &mut Played, seconds: u64, cx: &mut VisualTestContext| {
        cx.executor().advance_clock(Duration::from_secs(seconds));
        played.settle(&view, cx);
    };
    list(None, Some("claude-code/fable"), cx);
    wait(&mut played, 60, cx);
    assert!(!timed_out(&view, cx), "it changes");
    list(Some(Agent::Claude), None, cx);
    wait(&mut played, 28, cx);
    assert!(!timed_out(&view, cx), "it has its time still");
    wait(&mut played, 4, cx);
    assert!(timed_out(&view, cx), "it is only slow");
}

/// S9: a change of Agent UI reaches every tab of this computer, whoever runs
/// it.
#[gpui::test]
fn a_new_agent_ui_mode_reaches_another_agent(cx: &mut TestAppContext) {
    use crate::features::genui::mode;
    use gentle_core::genui::mode::Mode;

    for (agent, now) in [(None, Mode::Off), (Some(Agent::Claude), Mode::WhenAsked)] {
        let (view, mut played, cx) = remote_tab(vec![listed_by(agent)], cx);
        view.update(cx, |view, _| {
            // One of this computer's own, which its server runs.
            view.remote = None;
            view.awaiting_workspace_snapshot = false;
        });
        cx.update(|_, cx| mode::set_mode(now, cx));
        played.settle(&view, cx);
        let sent = played.sent_of("request");
        let told = sent
            .iter()
            .filter(|sent| sent["command"]["message"] == now.command());
        assert_eq!(told.count(), 1, "{agent:?}: {sent:?}");
    }
}

/// L25: another agent only knows its model once its models are there, so the
/// state is read again then. Gentle Shell's isn't.
#[gpui::test]
fn the_model_is_read_again_when_the_models_arrive(cx: &mut TestAppContext) {
    for (agent, times) in [(None, 0), (Some(Agent::Claude), 1)] {
        let (view, mut played, cx) = remote_tab(vec![listed_by(agent)], cx);
        view.update(cx, |view, cx| view.refresh_models(cx));
        played.settle(&view, cx);
        let asked = |played: &Played, kind: &str| {
            let sent = played.sent_of("request");
            let of = sent.iter().filter(|sent| sent["command"]["type"] == kind);
            of.map(|sent| sent["id"].as_str().unwrap().to_string())
                .collect::<Vec<_>>()
        };
        let before = asked(&played, "get_state").len();
        let id = asked(&played, "get_available_models").pop().unwrap();
        let models = json!({"type": "response", "command": "get_available_models",
            "success": true, "data": {"models": [{"provider": "anthropic", "id": "m",
            "name": "M", "contextWindow": 200000}]}});
        let models = relay::response(SESSION, &id, models);
        played.session.deliver(&models);
        played.settle(&view, cx);
        let after = asked(&played, "get_state").len();
        assert_eq!(after - before, times, "{agent:?}");
        if times == 0 {
            continue;
        }
        // One that waited for the user's trust has its own id only then.
        view.update(cx, |view, _| view.apply_state(&json!({"sessionId": "s1"})));
        for (id, known) in [("another", false), ("s1", true)] {
            let state = json!({"sessionId": id, "nativeSessionId": "n1"});
            view.update(cx, |view, cx| view.refresh_model(cx));
            played.settle(&view, cx);
            answer(
                &played,
                "get_state",
                json!({"success": true, "data": state}),
            );
            played.settle(&view, cx);
            assert_eq!(view.read_with(cx, |view, _| view.answers_to("n1")), known);
        }
    }
}

/// The levels last read can be another model's, or nobody's yet: the card of a
/// model of Claude or Antigravity has the ones of that model.
#[gpui::test]
fn the_effort_card_has_the_levels_of_a_model_of_theirs(cx: &mut TestAppContext) {
    let (view, cx) = run_by(Some(Agent::Claude), cx);
    let efforts = |provider: &str, cx: &mut VisualTestContext| {
        view.update(cx, |view, _| {
            let model = json!({"provider": provider, "id": "m", "reasoning": true,
                "thinkingLevelMap": {"off": null, "minimal": null, "low": "low",
                    "medium": null, "high": "high", "xhigh": null, "max": "max"}});
            view.apply_state(&json!({"model": model, "thinkingLevel": "low"}));
            view.models.efforts()
        })
    };
    for provider in ["claude-code", "antigravity"] {
        assert_eq!(efforts(provider, cx), ["low", "high", "max"], "{provider}");
    }
    // Gentle Shell's own says them when asked.
    let before = ["off", "minimal", "low", "medium", "high"];
    assert_eq!(efforts("anthropic", cx), before);
}

/// S7: the switch of Gentle Shell's own compaction isn't drawn for an agent
/// that compacts by its own rules.
#[gpui::test]
fn another_agent_has_no_auto_compaction_switch(cx: &mut TestAppContext) {
    let (view, cx) = run_by(None, cx);
    let switch = |agent: Option<Agent>, cx: &mut VisualTestContext| {
        view.update(cx, |view, cx| {
            view.run_by(agent);
            view.usage.context_details_open = true;
            cx.notify();
        });
        assert!(drawn(cx, "context-compact-control"));
        drawn(cx, "context-auto-compaction")
    };
    assert!(switch(None, cx), "Gentle Shell's switch");
    assert!(!switch(Some(Agent::Antigravity), cx));
}

/// What `claude` says as root, and what the app says of it.
const AS_ROOT: &str = "Claude ended: --dangerously-skip-permissions cannot be used with \
    root/sudo privileges for security reasons";
const NORMAL_USER: &str = "Anthropic · subscription doesn't work as root or with sudo. Start the \
    app, or the server the session runs on, as a normal user and try again.";

/// S21: not installed or not signed in, the tab says so with a button for it,
/// and nothing to run.
#[gpui::test]
fn a_missing_agent_has_a_button_for_it(cx: &mut TestAppContext) {
    let (view, cx) = run_by(Some(Agent::Claude), cx);
    let asked = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
    let heard = asked.clone();
    let _listening = cx.update(|_, cx| {
        cx.subscribe(&view, move |_, event: &SessionEvent, _| {
            if let SessionEvent::SignIn(agent) = event {
                heard.borrow_mut().push(*agent);
            }
        })
    });
    let fails = |why: &str, cx: &mut VisualTestContext| {
        view.update(cx, |view, cx| {
            view.backend.status = BackendStatus::Failed(why.into());
            cx.notify();
        });
        drawn(cx, "agent-help")
    };
    assert!(!fails("no space left on the disk", cx));
    let missing = "claude was not found on your PATH: install it";
    // What a server from before says too.
    let old = "Claude isn't signed in. Run this in a terminal and try again: claude auth login";
    let signed_out = "Claude isn't signed in. Sign in, then send your message again.";
    for (why, does) in [
        (
            missing,
            "Install it, sign in, then send your message again.",
        ),
        (old, "Sign in, then send your message again."),
        (signed_out, "Sign in, then send your message again."),
    ] {
        assert!(fails(why, cx), "{why}");
        let says = view.read_with(cx, |view, cx| view.agent_help(why, cx).unwrap().1);
        assert!(says.ends_with(does) && !says.contains("terminal"), "{says}");
        super::click(cx, "agent-help-do");
        assert_eq!(asked.borrow_mut().pop(), Some(Agent::Claude), "{why}");
    }
    // Nothing here changes who runs the app: there is only what to do.
    assert!(fails(AS_ROOT, cx));
    assert!(!drawn(cx, "agent-help-do"));
    let says = view.read_with(cx, |view, cx| view.agent_help(AS_ROOT, cx).unwrap().1);
    assert_eq!(says, NORMAL_USER);
    // The same words in a Gentle Shell tab are only an error.
    view.update(cx, |view, _| view.run_by(None));
    assert!(!fails(missing, cx));
}

/// S21: signed in, a tab that stopped for want of it starts again by itself,
/// one that failed for another reason doesn't, and one that runs reads the
/// models there are now, though none of Gentle Shell's files changed.
#[gpui::test]
fn a_sign_in_reaches_the_tabs_of_its_machine(cx: &mut TestAppContext) {
    let starts = std::rc::Rc::new(std::cell::Cell::new(0));
    let (view, cx) = run_by(Some(Agent::Claude), cx);
    cx.update(|_, cx| cx.set_global(crate::features::session::InertTestBackend(starts.clone())));
    let signed_out = "Claude isn't signed in. Sign in, then send your message again.";
    for (why, again) in [
        ("no space left on the disk", 0),
        (AS_ROOT, 0),
        (signed_out, 1),
    ] {
        cx.update(|window, cx| {
            view.update(cx, |view, cx| {
                view.backend.status = BackendStatus::Failed(why.into());
                view.agent_changed(window, cx);
            });
        });
        cx.run_until_parked();
        assert_eq!(starts.get(), again, "{why}");
    }
}

/// S21: the running tab of another agent asks for its models again.
#[gpui::test]
fn a_running_tab_reads_its_models_after_a_sign_in(cx: &mut TestAppContext) {
    let (view, mut played, cx) = remote_tab(vec![listed_by(Some(Agent::Claude))], cx);
    for credentials in [false, true] {
        played.settle(&view, cx);
        played.sent.clear();
        cx.update(|window, cx| {
            view.update(cx, |view, cx| match credentials {
                true => view.reload_models(window, cx),
                false => view.agent_changed(window, cx),
            });
        });
        played.settle(&view, cx);
        let asked = played.sent_of("request");
        let models = asked
            .iter()
            .filter(|sent| sent["command"]["type"] == "get_available_models");
        assert_eq!(models.count(), 1, "{asked:?}");
    }
}

/// S7: a session that another device started on another agent shows as what
/// its server lists.
#[gpui::test]
fn a_tab_takes_the_agent_its_server_lists(cx: &mut TestAppContext) {
    for agent in [None, Some(Agent::Antigravity)] {
        let (view, _played, cx) = remote_tab(vec![listed_by(agent)], cx);
        assert_eq!(view.read_with(cx, |view, _| view.agent()), agent);
    }
}

/// The files already have its conversations; its own list would show them
/// twice.
#[gpui::test]
fn resume_lists_each_conversation_once(cx: &mut TestAppContext) {
    use crate::features::sessions::SessionsView;
    use gpui_kit::AppContext as _;

    let (view, cx) = tab(cx);
    for (agent, by_files) in [(None, false), (Some(Agent::Claude), true)] {
        let cwd = view.update(cx, |view, _| {
            view.run_by(agent);
            view.backend.status = BackendStatus::Starting;
            view.cwd().clone()
        });
        let screen = cx.update(|window, cx| {
            let tab = Some(view.clone());
            cx.new(|cx| SessionsView::new(cwd, None, tab, Vec::new(), window, cx))
        });
        screen.read_with(cx, |screen, _| {
            assert_eq!(screen.on_this_computers_files(), by_files, "{agent:?}");
        });
    }
}

/// Its server lists it on `agent`, about to go on with `next`.
fn list(agent: Option<Agent>, next: Option<&str>, cx: &mut VisualTestContext) {
    let mut message = relay::sessions(&[listed_by(agent)]);
    if let Some(next) = next {
        message["sessions"][0]["nextModel"] = next.into();
    }
    cx.update(|_, cx| remote::hear(KEY, &message, cx));
}

fn model(provider: &str, id: &str, name: &str) -> super::super::state::ModelInfo {
    let model = json!({"provider": provider, "id": id, "name": name, "contextWindow": 200000});
    super::super::state::ModelInfo::parse(&model).unwrap()
}

/// The last `kind` request the tab sent is answered with `answer`.
fn answer(played: &Played, kind: &str, answer: serde_json::Value) {
    let asked = played.sent_of("request");
    let request = asked.iter().rfind(|sent| sent["command"]["type"] == kind);
    let id = request.expect(kind)["id"].as_str().unwrap();
    let mut record = json!({"type": "response", "command": kind});
    record
        .as_object_mut()
        .unwrap()
        .extend(answer.as_object().unwrap().clone());
    played
        .session
        .deliver(&relay::response(SESSION, id, record));
}

/// A tab on Opus by API key, its list with the user's Claude too.
fn on_opus(cx: &mut TestAppContext) -> (Entity<SessionView>, Played, &mut VisualTestContext) {
    let (view, played, cx) = remote_tab(vec![listed_by(None)], cx);
    view.update(cx, |view, _| {
        let models = [
            model("anthropic", "opus", "Opus"),
            model("claude-code", "fable", "Fable"),
        ];
        view.models.current = Some(models[0].clone());
        view.models.available = models.into();
    });
    (view, played, cx)
}

/// S1, S2, S4: who is signed in on this computer is what its server's list of
/// models says, and nothing when the tab runs elsewhere.
#[gpui::test]
fn the_models_say_who_is_signed_in_here(cx: &mut TestAppContext) {
    let gemini = Some(Agent::Antigravity);
    let of = |provider: &str| json!([{"provider": provider, "id": "m", "name": "M"}]);
    let missing =
        |sign_in: bool| json!([{"provider": "antigravity", "why": "no", "signIn": sign_in}]);
    for (runs, asked, data, says) in [
        (
            None,
            gemini,
            json!({"models": of("antigravity")}),
            Some(true),
        ),
        (None, gemini, json!({"models": of("google")}), None),
        (
            None,
            gemini,
            json!({"models": [], "unavailable": missing(true)}),
            Some(false),
        ),
        (
            None,
            gemini,
            json!({"models": [], "unavailable": missing(false)}),
            None,
        ),
        (
            None,
            Some(Agent::Claude),
            json!({"models": of("claude-code")}),
            Some(true),
        ),
        // Claude's own tab lists its models signed in or not.
        (
            Some(Agent::Claude),
            Some(Agent::Claude),
            json!({"models": of("claude-code")}),
            None,
        ),
        (
            gemini,
            gemini,
            json!({"models": of("antigravity")}),
            Some(true),
        ),
    ] {
        let (view, mut played, cx) = remote_tab(vec![listed_by(runs)], cx);
        view.update(cx, |view, cx| view.refresh_models(cx));
        played.settle(&view, cx);
        answer(
            &played,
            "get_available_models",
            json!({"success": true, "data": data}),
        );
        played.settle(&view, cx);
        let asked = asked.unwrap();
        let signed_in =
            |cx: &mut VisualTestContext| view.read_with(cx, |view, _| view.signed_in_here(asked));
        assert_eq!(signed_in(cx), None, "another machine's: {data}");
        view.update(cx, |view, _| {
            let here = gentle_core::remote_machines::THIS_MACHINE;
            view.remote.as_mut().unwrap().machine = here.into();
        });
        assert_eq!(signed_in(cx), says, "{runs:?} {data}");
    }
}

#[gpui::test]
fn first_run_offers_profiles_only_after_the_model_is_confirmed(cx: &mut TestAppContext) {
    let (view, mut played, cx) = on_opus(cx);
    let choose = |cx: &mut VisualTestContext| {
        cx.update(|window, cx| {
            view.update(cx, |view, cx| view.choose_first_model(window, cx));
        });
    };
    choose(cx);
    played.settle(&view, cx);
    cx.simulate_keystrokes("escape");
    played.settle(&view, cx);
    assert_eq!(super::warnings(cx), 0);
    choose(cx);
    played.settle(&view, cx);
    cx.simulate_keystrokes("down enter");
    played.settle(&view, cx);
    assert_eq!(super::warnings(cx), 0);
    answer(&played, "set_model", json!({"success": true, "data": {}}));
    played.settle(&view, cx);
    assert_eq!(super::warnings(cx), 1);
}

/// S14: until the work under way ends the tab says what it goes on with, also
/// when another device chose it, and works as before meanwhile.
#[gpui::test]
fn a_model_that_waits_is_said_and_the_tab_goes_on(cx: &mut TestAppContext) {
    let (view, mut played, cx) = on_opus(cx);
    let label = |cx: &mut VisualTestContext| view.read_with(cx, |view, cx| view.model_label(cx));
    assert_eq!(label(cx), "Opus");
    list(None, Some("claude-code/fable"), cx);
    assert_eq!(label(cx), "Opus → Fable");
    // One this tab has no name for yet.
    list(None, Some("antigravity/gemini-3-pro"), cx);
    assert_eq!(label(cx), "Opus → gemini-3-pro");
    type_text(&view, cx, "go on");
    press_enter(&view, cx);
    played.settle(&view, cx);
    let sent = played.sent_of("request");
    assert!(
        sent.iter()
            .any(|sent| sent["command"]["message"] == "go on")
    );
    list(None, None, cx);
    assert_eq!(label(cx), "Opus");
}

/// S14: a choice whose place another took is no failure; one that couldn't be
/// done says why, and the tab stays on the model it has.
#[gpui::test]
fn a_model_that_was_not_taken_leaves_the_one_there_is(cx: &mut TestAppContext) {
    for (why, said) in [
        ("Another model was chosen instead", false),
        ("claude exited with code 1", true),
    ] {
        let (view, mut played, cx) = on_opus(cx);
        view.update(cx, |view, cx| {
            view.set_model(model("claude-code", "fable", "Fable"), true, cx)
        });
        played.settle(&view, cx);
        answer(
            &played,
            "set_model",
            json!({"success": false, "error": why}),
        );
        played.settle(&view, cx);
        view.read_with(cx, |view, cx| {
            assert_eq!(view.model_label(cx), "Opus");
            let items = format!("{:?}", view.transcript.items);
            assert_eq!(items.contains(why), said, "{items}");
        });
        assert_eq!(super::warnings(cx), 0, "no offer for a rejected model");
    }
}

/// S14: the agent that goes on sends the same conversation: nothing the user
/// has open, wrote or queued moves.
#[gpui::test]
fn another_agent_goes_on_in_the_same_view(cx: &mut TestAppContext) {
    let (view, mut played, cx) = on_opus(cx);
    type_text(&view, cx, "half a thought");
    view.update(cx, |view, _| {
        view.expanded.insert(7);
        let queued = json!({"steering": ["later"], "followUp": []});
        view.activity.queue = gentle_core::message_queue::parse(&queued);
        assert!(!view.activity.queue.is_empty());
    });
    let shown = view.read_with(cx, |view, _| view.transcript.items.len());
    list(Some(Agent::Claude), None, cx);
    played.session.deliver(&relay::snapshot(
        SESSION,
        json!([{"role": "user", "content": "hello"}]),
        json!({"isStreaming": false,
            "model": {"provider": "claude-code", "id": "fable", "name": "Fable"}}),
        Vec::new(),
    ));
    played.settle(&view, cx);
    assert_eq!(composer_text(&view, cx), "half a thought");
    view.read_with(cx, |view, cx| {
        assert_eq!(view.model_label(cx), "Fable");
        assert_eq!(view.transcript.items.len(), shown);
        assert!(view.expanded.contains(&7));
        assert!(!view.activity.queue.is_empty());
    });
}

/// S14: a long conversation can come back without its first prompt: the tab is
/// still called by it.
#[gpui::test]
fn a_long_conversation_keeps_its_title_with_another_agent(cx: &mut TestAppContext) {
    let (view, mut played, cx) = on_opus(cx);
    let says = |id: &str, prompt: &str| {
        let mut snapshot = relay::snapshot(
            SESSION,
            json!([{"role": "user", "content": prompt}, {"role": "user", "content": "more"}]),
            json!({"isStreaming": false, "sessionId": id}),
            Vec::new(),
        );
        snapshot["omittedMessages"] = json!(prompt.len());
        snapshot
    };
    let title = |cx: &mut VisualTestContext| view.read_with(cx, |view, _| view.named_title());
    played.session.deliver(&says("one", "tea or coffee"));
    played.settle(&view, cx);
    assert_eq!(title(cx).as_deref(), Some("tea or coffee"));
    played.session.deliver(&says("one", "A"));
    played.settle(&view, cx);
    assert_eq!(title(cx).as_deref(), Some("tea or coffee"));
    played.session.deliver(&says("another", "A"));
    played.settle(&view, cx);
    assert_eq!(title(cx).as_deref(), Some("A"));
}

/// S14: its server says when the models it offers changed.
#[gpui::test]
fn the_models_are_asked_again_when_they_changed(cx: &mut TestAppContext) {
    let (view, mut played, cx) = on_opus(cx);
    played.sent.clear();
    let changed = json!({"type": "available_models_changed"});
    played.session.deliver(&relay::event(SESSION, changed));
    played.settle(&view, cx);
    let asked = played.sent_of("request");
    let kinds: Vec<_> = asked.iter().map(|sent| &sent["command"]["type"]).collect();
    assert_eq!(kinds, [&json!("get_available_models")]);
}

/// S14: an agent that takes too long to say its conversation comes without a
/// snapshot, and the tab is that agent's all the same.
#[gpui::test]
fn a_slow_agent_is_the_tabs_agent_too(cx: &mut TestAppContext) {
    let (view, mut played, cx) = remote_tab(vec![listed_by(Some(Agent::Claude))], cx);
    assert!(says(&view, cx, "/gentle:mode").contains("doesn't work with"));
    list(None, None, cx);
    played.session.deliver(&relay::agent_replaced(SESSION));
    played.settle(&view, cx);
    assert_eq!(view.read_with(cx, |view, _| view.agent()), None);
    assert!(!says(&view, cx, "/gentle:mode").contains("doesn't work with"));
    assert_eq!(composer_text(&view, cx), "");
    list(Some(Agent::Claude), None, cx);
    played.session.deliver(&relay::agent_replaced(SESSION));
    played.settle(&view, cx);
    let agent = view.read_with(cx, |view, _| view.agent());
    assert_eq!(agent, Some(Agent::Claude));
}

/// What is answered is what the agent asked, whatever language it shows in.
#[gpui::test]
fn the_question_of_trust_is_answered_in_its_own_words(cx: &mut TestAppContext) {
    let (view, mut played, cx) = remote_tab(vec![listed_by(Some(Agent::Claude))], cx);
    cx.update(|_, cx| crate::shared::language::use_for_test("es", cx));
    let ask = json!({"type": "extension_ui_request", "id": "trust", "method": "select",
        "title": "Trust this folder? It has its own Claude settings, which can run commands on \
            this computer.\n/repo",
        "options": ["Trust", "Don't trust"]});
    played.session.deliver(&relay::event(SESSION, ask));
    played.settle(&view, cx);
    click(cx, "dialog-option-1");
    played.settle(&view, cx);
    let answers = played.sent_of("answer");
    assert_eq!(answers.len(), 1, "{answers:?}");
    assert_eq!(answers[0]["value"], "Don't trust");
}

/// S20: a provider whose program is there and whose models aren't says why in
/// the picker, with a button that signs in; and opening it asks again, only
/// then.
#[gpui::test]
fn the_picker_says_why_a_providers_models_are_missing(cx: &mut TestAppContext) {
    let (view, mut played, cx) = remote_tab(vec![listed_by(None)], cx);
    // One from before S21 gives only the command.
    let agy = json!({"provider": "antigravity", "why": "Antigravity isn't signed in.",
        "command": "agy acp --login"});
    let signed_in = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
    let heard = signed_in.clone();
    let _listening = cx.update(|_, cx| {
        cx.subscribe(&view, move |_, event: &SessionEvent, _| {
            if let SessionEvent::SignIn(agent) = event {
                heard.borrow_mut().push(*agent);
            }
        })
    });
    let claude = json!({"provider": "claude-code", "why": "Claude ended: too old a system"});
    // An older server says nothing of it.
    for missing in [json!(null), json!([claude, agy])] {
        let is_said = missing.is_array();
        view.update(cx, |view, cx| view.refresh_models(cx));
        played.settle(&view, cx);
        let models = json!([{"provider": "openai", "id": "gpt", "name": "GPT"}]);
        let data = json!({"models": models, "unavailable": missing});
        let answered = json!({"success": true, "data": data});
        answer(&played, "get_available_models", answered);
        played.settle(&view, cx);
        played.sent.clear();
        cx.update(|window, cx| {
            view.update(cx, |view, cx| view.set_model_picker(true, window, cx));
        });
        played.settle(&view, cx);
        assert_eq!(drawn(cx, "model-missing-antigravity"), is_said);
        assert_eq!(drawn(cx, "model-missing-claude-code"), is_said);
        assert!(
            !drawn(cx, "model-sign-in-claude-code"),
            "nothing to sign in to"
        );
        let asked = played.sent_of("request");
        let again = asked
            .iter()
            .filter(|sent| sent["command"]["type"] == "get_available_models");
        assert_eq!(again.count(), usize::from(is_said), "{asked:?}");
        if is_said {
            // At any size, in a narrow window too, the button is in its place.
            for (rem, width) in [(12.8, 900.), (16., 480.), (24., 700.)] {
                cx.simulate_resize(gpui_kit::size(px(width), px(800.)));
                cx.update(|window, _| window.set_rem_size(px(rem)));
                cx.run_until_parked();
                let whole = cx.debug_bounds("model-missing-antigravity").unwrap();
                let notice = cx.debug_bounds("model-use-antigravity").unwrap();
                let copy = cx.debug_bounds("model-sign-in-antigravity").unwrap();
                let link = cx.debug_bounds("model-privacy-antigravity").unwrap();
                assert!(link.left() >= whole.left() && link.right() <= whole.right());
                assert!(copy.right() <= link.left() || copy.bottom() <= link.top());
                assert!(notice.top() >= whole.top() && notice.bottom() <= copy.top());
                assert!(notice.left() >= whole.left() && notice.right() <= whole.right());
                assert!(copy.left() > whole.left() && copy.right() <= whole.right());
                assert!(copy.right() <= px(width), "{rem}: {copy:?}");
            }
            view.read_with(cx, |view, cx| {
                let says = view
                    .models
                    .missing
                    .iter()
                    .map(|it| view.missing_says(it, cx));
                let expected = [
                    "Its models couldn't be listed: Claude ended: too old a system",
                    "Not signed in on studio.",
                ];
                assert_eq!(says.collect::<Vec<_>>(), expected);
                let mut as_root = view.models.missing[0].clone();
                as_root.why = AS_ROOT.into();
                assert_eq!(view.missing_says(&as_root, cx), NORMAL_USER);
            });
            // It is found as the provider is, by the name people read.
            for (typed, agy, claude) in [("gemini", true, false), ("gpt", false, false)] {
                cx.update(|window, cx| {
                    let search = view.read(cx).model_search.clone();
                    search.update(cx, |search, cx| search.set_value(typed, window, cx));
                });
                assert_eq!(drawn(cx, "model-missing-antigravity"), agy, "{typed}");
                assert_eq!(drawn(cx, "model-missing-claude-code"), claude, "{typed}");
            }
        }
        cx.update(|window, cx| {
            view.update(cx, |view, cx| view.set_model_picker(false, window, cx));
        });
    }
}

/// S13: while the server still asks the other agents for their models, the
/// picker says that more are coming; and no longer once it says so.
#[gpui::test]
fn the_picker_says_that_more_models_are_on_their_way(cx: &mut TestAppContext) {
    let (view, mut played, cx) = remote_tab(vec![listed_by(None)], cx);
    cx.update(|window, cx| {
        view.update(cx, |view, cx| view.set_model_picker(true, window, cx));
    });
    let gpt = json!([{"provider": "openai", "id": "gpt", "name": "GPT"}]);
    let failed = json!([{"provider": "claude-code", "why": "too old a system"}]);
    for (data, is_said) in [
        (json!({"models": gpt, "loading": true}), true),
        (json!({"models": gpt, "unavailable": failed}), false),
        (json!({"models": gpt, "loading": true}), true),
        // An older server says nothing of it.
        (json!({"models": gpt}), false),
        // With no other model, the list itself says that it is loading.
        (json!({"models": [], "loading": true}), false),
    ] {
        let changed = json!({"type": "available_models_changed"});
        played.session.deliver(&relay::event(SESSION, changed));
        played.settle(&view, cx);
        let answered = json!({"success": true, "data": data});
        answer(&played, "get_available_models", answered);
        played.settle(&view, cx);
        played.sent.clear();
        assert_eq!(drawn(cx, "models-loading-more"), is_said, "{data}");
    }
}

/// Every agent has every mode: Enter and a click ask the host for Super YOLO,
/// and close the picker.
#[gpui::test]
fn every_agent_can_choose_super_yolo(cx: &mut TestAppContext) {
    for agent in [None, Some(Agent::Claude), Some(Agent::Antigravity)] {
        for by in ["Enter", "click"] {
            let (view, mut played, cx) = remote_tab(vec![listed_by(agent)], cx);
            session_attached(&played);
            played.settle_answering(&view, cx, true);
            played.sent.clear();
            cx.update(|window, cx| {
                view.update(cx, |view, cx| {
                    // Not the mode this machine has saved.
                    (view.mode, view.default_mode) = (None, None);
                    view.open_permission_picker(window, cx);
                });
            });
            for mode in PermissionMode::ALL {
                assert!(drawn(cx, mode.id()), "{agent:?}: {mode:?}");
            }
            match by {
                // From the first one, up goes to the last.
                "Enter" => cx.simulate_keystrokes("up enter"),
                _ => click(cx, "super-yolo"),
            }
            assert!(!drawn(cx, "super-yolo"), "{agent:?}: {by}");
            played.settle_answering(&view, cx, true);
            let asked = played.desktop();
            let asked = asked
                .iter()
                .find(|asked| asked["method"] == "set_permission_mode");
            let mode = asked.map(|asked| &asked["params"]["mode"]);
            assert_eq!(mode, Some(&json!("super-yolo")), "{agent:?}: {by}");
        }
    }
}

/// S3: the permission picker says what Normal asks in each agent, whole at
/// every size and in the longest language.
#[gpui::test]
fn the_permission_picker_says_what_normal_is_in_each_agent(cx: &mut TestAppContext) {
    let (view, cx) = tab(cx);
    cx.update(|window, cx| {
        crate::shared::language::use_for_test("es", cx);
        view.update(cx, |view, cx| view.open_permission_picker(window, cx));
    });
    for (width, scale) in [(480., 0.8), (900., 1.), (900., 1.5)] {
        cx.simulate_resize(gpui_kit::size(px(width), px(900.)));
        cx.update(|window, _| window.set_rem_size(px(16. * scale)));
        assert!(drawn(cx, "permissions-normal-by-agent"));
        let note = cx.debug_bounds("permissions-normal-by-agent").unwrap();
        assert!(
            note.left() >= px(0.) && note.right() <= px(width),
            "{note:?}"
        );
        assert!(
            note.size.height > px(2. * 11. * scale),
            "it wraps: {note:?}"
        );
        assert!(
            note.top() >= px(0.) && note.bottom() <= px(900.),
            "{note:?}"
        );
    }
}
