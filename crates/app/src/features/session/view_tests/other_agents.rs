//! A tab that Claude or Antigravity runs: what it says, what it offers and
//! what never leaves it. Nothing starts a process, so these run on every
//! system.

use gentle_core::agent_help::install_command;
use gpui_kit::{Entity, TestAppContext, VisualTestContext};
use pi_rpc::remote::plain;
use pi_rpc::remote::relay::{self, Agent, SessionInfo};
use serde_json::json;

use super::super::state::BackendStatus;
use super::super::{SessionEvent, SessionView};
use super::sleep::{Played, SESSION, listed, pair, tab as remote_tab};
use super::{composer_text, drawn, press_enter, tab, type_text};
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

/// S7: one of Gentle Shell's commands, or a `!shell` one, written in another
/// agent's tab is answered there: the agent never gets it as a message.
#[gpui::test]
fn gentle_shells_commands_never_reach_another_agent(cx: &mut TestAppContext) {
    let (view, mut played, cx) = remote_tab(vec![listed_by(Some(Agent::Claude))], cx);
    for command in ["/gentle:profiles", "/fork", "/clone", "/export notes.html"] {
        let name = command.split(' ').next().unwrap();
        let said = says(&view, cx, command);
        let expected = format!("{name} doesn't work with Claude");
        assert!(said.contains(&expected), "{command}: {said}");
        assert_eq!(composer_text(&view, cx), "");
    }
    let said = says(&view, cx, "!ls");
    assert!(
        said.contains("Commands with ! don't work with Claude"),
        "{said}"
    );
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
        let answer = relay::response(SESSION, &id, models);
        played.session.deliver(&answer);
        played.settle(&view, cx);
        let after = asked(&played, "get_state").len();
        assert_eq!(after - before, times, "{agent:?}");
    }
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

/// S7, S12: not installed or not signed in, the tab says so, with the command
/// for the system it runs on, which a terminal there gets typed.
#[gpui::test]
fn a_missing_agent_says_what_to_run(cx: &mut TestAppContext) {
    let (view, cx) = run_by(Some(Agent::Claude), cx);
    let typed = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
    let heard = typed.clone();
    let _listening = cx.update(|_, cx| {
        cx.subscribe(&view, move |_, event: &SessionEvent, _| {
            if let SessionEvent::TypeInTerminal(command) = event {
                heard.borrow_mut().push(command.clone());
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
    assert!(fails("claude was not found on your PATH: install it", cx));
    super::click(cx, "agent-help-terminal");
    let install = install_command("claude", std::env::consts::OS);
    assert_eq!(*typed.borrow(), [install.unwrap()]);
    // The same words in a Gentle Shell tab are only an error.
    view.update(cx, |view, _| view.run_by(None));
    assert!(!fails("claude was not found on your PATH: install it", cx));
}

/// S12: on another machine the command is that machine's, whatever system
/// this computer has.
#[gpui::test]
fn the_command_is_for_the_machine_the_session_runs_on(cx: &mut TestAppContext) {
    let (view, _played, cx) = remote_tab(vec![listed_by(Some(Agent::Claude))], cx);
    // Each connection reads on its own thread.
    cx.executor().allow_parking();
    let machine = view.read_with(cx, |view, _| view.remote_session().unwrap().machine.clone());
    for os in ["windows", "linux", "macos"] {
        let (ours, _theirs) = pair();
        let mut hello = plain::hello();
        hello["os"] = os.into();
        cx.update(|_, cx| remote::reconnect(&machine, Some(ours), &hello, cx));
        let missing = "claude was not found on your PATH: install it";
        let command = view.read_with(cx, |view, cx| view.agent_help(missing, cx).unwrap().1);
        let expected = install_command("claude", os);
        assert_eq!(command.as_deref(), expected, "{os}");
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
