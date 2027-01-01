//! What the Command center reads of a session and sends to it from outside
//! its tab (`command_center.rs`).

use std::cell::RefCell;
use std::rc::Rc;
#[cfg(unix)]
use std::time::Duration;

use gentle_core::transcript::Item;
use gpui_kit::{Entity, TestAppContext, VisualTestContext};
use pi_rpc::desktop_rpc::{PROMPT_COMMAND, SCHEMA, WIDGET_KEY};
use pi_rpc::{Incoming, UiAnswer, UiMethod, UiRequest};
use serde_json::{Value, json};

#[cfg(unix)]
use super::{Backend, composer_text, read_commands, type_in_composer};
use super::{SessionView, response, seed, tab, widget};
use crate::features::session::SessionEvent;
use crate::features::session::command_center::{NotTaken, QuestionKind, SubagentState, Taken};
use crate::features::session::state::desktop::sections::QUESTION_GRACE;
use crate::features::session::state::{BackendStatus, Preload};
#[cfg(unix)]
use crate::features::session::{
    attachments::{AttachedFile, Attachment},
    command_center::Refused,
    message::{Attached, Message},
};

fn select(options: &[&str]) -> UiMethod {
    UiMethod::Select {
        title: "Pick one".into(),
        options: options.iter().map(|option| (*option).into()).collect(),
    }
}

fn ask(view: &Entity<SessionView>, cx: &mut VisualTestContext, id: &str, method: UiMethod) {
    view.update_in(cx, |view, window, cx| {
        view.receive_ui(
            UiRequest {
                id: id.into(),
                timeout: None,
                method,
            },
            window,
            cx,
        );
    });
}

fn events(view: &Entity<SessionView>, cx: &mut VisualTestContext, events: &[Value]) {
    view.update_in(cx, |view, window, cx| {
        view.handle_batch(events.iter().cloned().map(Incoming::Event), window, cx);
    });
}

impl SessionView {
    /// Its question came `minutes` ago.
    #[cfg(unix)]
    pub(crate) fn asked_earlier(&mut self, minutes: u64) {
        let dialog = self.extension.dialogs.front_mut().expect("a question");
        dialog.asked_at = crate::features::session::agents::now_ms() - minutes * 60_000;
    }

    /// It starts with `prompt`, as `-p` asks.
    #[cfg(unix)]
    pub(crate) fn starts_with(&mut self, prompt: &str) {
        self.backend.pending_prompt = Some(prompt.into());
    }

    /// What its composer holds.
    #[cfg(unix)]
    pub(crate) fn written(&self, cx: &gpui_kit::App) -> String {
        self.composer.read(cx).value().to_string()
    }

    /// The notices its conversation shows.
    #[cfg(unix)]
    pub(crate) fn notices(&self) -> Vec<String> {
        let items = self.transcript.items.iter();
        let notices = items.filter_map(|item| match item {
            Item::Notice { text, .. } => Some(text.clone()),
            _ => None,
        });
        notices.collect()
    }

    /// Give the tab a session feed that asks nothing yet.
    pub(crate) fn open_feed(&mut self) {
        let probe = self.desktop.ready(true).sends.remove(0);
        let capabilities = response(
            probe.request.request_id(),
            json!({
                "schema": SCHEMA, "command": PROMPT_COMMAND, "widget": WIDGET_KEY,
                "methods": ["capabilities", "get_snapshot"], "events": ["session_snapshot"],
            }),
        );
        let snapshot = self.desktop.ui(&capabilities).sends.remove(0);
        self.desktop.ui(&response(
            snapshot.request.request_id(),
            json!({"schema": SCHEMA, "sequence": 1, "state": {"session": {}}}),
        ));
    }
}

/// The feed's event `seq`: the session waits on `question`, since `opened`.
pub(crate) fn feed_asks(seq: u64, question: &str, opened: &str, terminal_only: bool) -> UiRequest {
    let kind = if terminal_only {
        "consent"
    } else {
        "questionnaire"
    };
    feed_event(
        seq,
        json!({
            "kind": kind, "tool": null, "toolCallId": null, "question": question,
            "header": null, "options": [], "multi": false, "custom": false, "questions": [],
            "promptKind": null, "terminalOnly": terminal_only, "openedAt": opened,
        }),
    )
}

/// The feed's event `seq`: the session waits on `pending`, or on nothing.
pub(crate) fn feed_event(seq: u64, pending: Value) -> UiRequest {
    widget(json!({
        "schema": SCHEMA, "kind": "event", "seq": seq, "event": "session_snapshot",
        "data": {"sections": {"pendingQuestion": pending}},
    }))
}

/// Past [`QUESTION_GRACE`], by the clock and by the timers.
pub(crate) fn past_the_grace(cx: &mut VisualTestContext) {
    std::thread::sleep(QUESTION_GRACE);
    cx.executor().advance_clock(QUESTION_GRACE);
    cx.run_until_parked();
}

fn question_id(view: &Entity<SessionView>, cx: &mut VisualTestContext) -> Option<String> {
    view.read_with(cx, |view, _| view.question().map(|question| question.id))
}

/// The answers the backend was given: which question, and its value.
#[cfg(unix)]
fn answers(backend: &Backend) -> Vec<(String, String)> {
    read_commands(backend)
        .iter()
        .filter(|command| command["type"] == "extension_ui_response")
        .map(|command| {
            let text = |key: &str| command[key].as_str().unwrap_or_default().to_string();
            (text("id"), text("value"))
        })
        .collect()
}

/// The front question, as each kind is answered, and the next one's arrival
/// after the first's.
#[gpui::test]
fn the_question_says_how_it_is_answered(cx: &mut TestAppContext) {
    let (view, cx) = tab(cx);
    assert_eq!(question_id(&view, cx), None);
    let kinds = [
        (
            select(&["Yes", "No"]),
            "Pick one",
            QuestionKind::Choose(vec!["Yes".into(), "No".into()]),
        ),
        (
            UiMethod::Confirm {
                title: "Push?".into(),
                message: "To main".into(),
            },
            "Push?",
            QuestionKind::Confirm {
                message: "To main".into(),
            },
        ),
        (
            UiMethod::Input {
                title: "Name".into(),
                placeholder: Some("yours".into()),
            },
            "Name",
            QuestionKind::Write {
                placeholder: Some("yours".into()),
            },
        ),
        (
            UiMethod::Editor {
                title: "Edit".into(),
                prefill: None,
            },
            "Edit",
            QuestionKind::OpenSession,
        ),
        // Each choice of a multi-select asks the same list again.
        (
            select(&["[ ] Rust", "[x] Go", "Done"]),
            "Pick one",
            QuestionKind::Several(vec!["[ ] Rust".into(), "[x] Go".into(), "Done".into()]),
        ),
    ];
    for (n, (method, ..)) in kinds.iter().enumerate() {
        ask(&view, cx, &n.to_string(), method.clone());
    }
    let mut before = None;
    for (n, (_, title, kind)) in kinds.into_iter().enumerate() {
        view.update_in(cx, |view, window, cx| {
            let question = view.question().expect("a question");
            assert_eq!(question.id, n.to_string());
            assert_eq!(question.title, title);
            assert_eq!(question.kind, kind);
            assert!(before.is_none_or(|before| before <= question.asked_at));
            before = Some(question.asked_at);
            view.answer_dialog(UiAnswer::Cancelled, window, cx);
        });
    }
    assert_eq!(question_id(&view, cx), None);
}

/// A question the app gets no dialog for opens its session, once its grace
/// ran out, and the window hears of it then.
#[gpui::test]
fn a_question_for_the_terminal_opens_its_session(cx: &mut TestAppContext) {
    let (view, cx) = tab(cx);
    view.update_in(cx, |view, window, cx| {
        view.open_feed();
        view.receive_ui(feed_asks(2, "Allow the push?", "t1", true), window, cx);
        assert!(view.question().is_none(), "its dialog may still come");
    });
    let (changes, _changes) = chrome_changes(&view, cx);
    past_the_grace(cx);
    view.read_with(cx, |view, _| {
        let question = view.question().expect("a question");
        assert_eq!(question.title, "Allow the push?");
        assert_eq!(question.kind, QuestionKind::OpenSession);
    });
    assert_eq!(*changes.borrow(), 1);
}

/// L46: answered, a question the feed still has on record doesn't count, for
/// its next dialog may come. One nothing else answers counts again after the
/// grace, since when it was asked, and the window hears of it.
#[gpui::test]
fn a_closed_dialog_gives_the_feeds_question_its_grace_again(cx: &mut TestAppContext) {
    let (view, cx) = tab(cx);
    view.update_in(cx, |view, window, cx| {
        view.open_feed();
        view.receive_ui(feed_asks(2, "Allow the push?", "t1", true), window, cx);
    });
    past_the_grace(cx);
    let asked = view.read_with(cx, |view, _| view.question().unwrap().asked_at);
    for (id, resolved) in [("a", false), ("b", true)] {
        ask(&view, cx, id, select(&["Yes"]));
        if resolved {
            let resolved = json!({"type": pi_rpc::remote::RESOLVED, "id": id});
            events(&view, cx, &[resolved]);
        } else {
            view.update_in(cx, |view, window, cx| {
                view.answer_dialog(UiAnswer::Value("Yes".into()), window, cx)
            });
        }
        assert_eq!(question_id(&view, cx), None, "{id}");
        let (changes, _changes) = chrome_changes(&view, cx);
        past_the_grace(cx);
        assert_eq!(question_id(&view, cx).as_deref(), Some("t1"), "{id}");
        assert_eq!(*changes.borrow(), 1, "{id}");
        let since = view.read_with(cx, |view, _| view.question().unwrap().asked_at);
        assert_eq!(since, asked, "{id}");
    }
    ask(&view, cx, "c", select(&["Yes"]));
    view.update_in(cx, |view, window, cx| {
        view.answer_dialog(UiAnswer::Value("Yes".into()), window, cx);
        view.receive_ui(feed_event(3, Value::Null), window, cx);
    });
    past_the_grace(cx);
    assert_eq!(question_id(&view, cx), None);
}

/// A question the app gets by dialogs waits for nobody once one of them
/// closed, wherever it was answered, until the next one is here: also the same
/// one again. Another dialog's end says nothing of it.
#[gpui::test]
fn a_question_that_comes_by_dialogs_waits_only_with_one(cx: &mut TestAppContext) {
    let titled = |title: &str| UiMethod::Select {
        title: title.into(),
        options: vec!["80".into()],
    };
    for kind in ["questionnaire", "choice"] {
        let (view, cx) = tab(cx);
        view.update_in(cx, |view, window, cx| {
            view.open_feed();
            let mut asks = json!({
                "kind": kind, "tool": null, "toolCallId": null, "question": "Which port?",
                "header": "Port", "options": [], "multi": false, "custom": false,
                "questions": [], "promptKind": null, "terminalOnly": true, "openedAt": "t1",
            });
            if kind == "questionnaire" {
                asks["questions"] = json!([
                    {"question": "Which port?", "header": "Port", "multi": false,
                        "custom": false, "options": []},
                    {"question": "Which host?", "header": null, "multi": false,
                        "custom": false, "options": []},
                ]);
            }
            view.receive_ui(feed_event(2, asks), window, cx);
        });
        ask(&view, cx, "other", titled("Pick a model"));
        let resolved = |id: &str| json!({"type": pi_rpc::remote::RESOLVED, "id": id});
        events(&view, cx, &[resolved("other")]);
        past_the_grace(cx);
        assert_eq!(question_id(&view, cx).as_deref(), Some("t1"), "{kind}");
        let title = match kind {
            "choice" => "Which port?",
            _ => ": Which host?",
        };
        for (id, there) in [("a", true), ("b", false)] {
            ask(&view, cx, id, titled(title));
            assert_eq!(question_id(&view, cx).as_deref(), Some(id), "{kind}");
            if there {
                events(&view, cx, &[resolved(id)]);
            } else {
                view.update_in(cx, |view, window, cx| {
                    view.answer_dialog(UiAnswer::Value("80".into()), window, cx)
                });
            }
            past_the_grace(cx);
            assert_eq!(question_id(&view, cx), None, "{kind}, {id}");
        }
    }
}

/// How many times the window was told the chrome changed, while the
/// subscription lives.
fn chrome_changes(
    view: &Entity<SessionView>,
    cx: &mut VisualTestContext,
) -> (Rc<RefCell<usize>>, gpui_kit::Subscription) {
    let count: Rc<RefCell<usize>> = Rc::default();
    let seen = count.clone();
    let subscription = cx.cx.update(|cx| {
        cx.subscribe(view, move |_, event: &SessionEvent, _| {
            if matches!(event, SessionEvent::ChromeChanged) {
                *seen.borrow_mut() += 1;
            }
        })
    });
    (count, subscription)
}

/// The session needs the user before and after: only the question changed.
#[gpui::test]
fn the_window_hears_when_one_question_follows_another(cx: &mut TestAppContext) {
    let (view, cx) = tab(cx);
    ask(&view, cx, "a", select(&["Yes"]));
    ask(&view, cx, "b", select(&["Yes"]));
    let (changes, _changes) = chrome_changes(&view, cx);
    events(
        &view,
        cx,
        &[json!({"type": pi_rpc::remote::RESOLVED, "id": "a"})],
    );
    assert_eq!(question_id(&view, cx).as_deref(), Some("b"));
    assert_eq!(*changes.borrow(), 1);
    // Nothing the window shows changed: it is not told again.
    events(&view, cx, &[json!({"type": "queue_update"})]);
    assert_eq!(*changes.borrow(), 1);
}

#[cfg(unix)]
#[gpui::test]
fn an_answer_reaches_only_the_question_it_was_for(cx: &mut TestAppContext) {
    let (view, cx) = tab(cx);
    let backend = Backend::start(&view, cx);
    ask(&view, cx, "a", select(&["Yes", "No"]));
    ask(
        &view,
        cx,
        "b",
        UiMethod::Input {
            title: "Name".into(),
            placeholder: None,
        },
    );
    let answer = |cx: &mut VisualTestContext, id: &str, value: &str| {
        view.update_in(cx, |view, window, cx| {
            view.answer_question(id, UiAnswer::Value(value.into()), window, cx)
        })
    };
    assert!(!answer(cx, "b", "early"), "b waits behind a");
    assert_eq!(question_id(&view, cx).as_deref(), Some("a"));
    assert!(answer(cx, "a", "No"));

    // `b` is in front now, with something typed: a late answer to `a`
    // neither answers it nor clears what was typed.
    view.update_in(cx, |view, window, cx| {
        view.dialog_input
            .update(cx, |state, cx| state.set_value("half", window, cx));
    });
    let shown = view.read_with(cx, |view, _| view.question());
    assert!(!answer(cx, "a", "Yes"));
    view.read_with(cx, |view, cx| {
        assert_eq!(view.question(), shown);
        assert_eq!(view.dialog_text(cx), "half");
    });

    backend.settle(&view, cx, |_| true);
    assert_eq!(answers(&backend), [("a".to_string(), "No".to_string())]);
    backend.stop(&view, cx);
}

/// With no backend to take it, the answer isn't delivered and the question
/// stays.
#[gpui::test]
fn an_answer_nobody_takes_leaves_the_question(cx: &mut TestAppContext) {
    let (view, cx) = tab(cx);
    ask(&view, cx, "a", select(&["Yes"]));
    let delivered = view.update_in(cx, |view, window, cx| {
        view.answer_question("a", UiAnswer::Value("Yes".into()), window, cx)
    });
    assert!(!delivered);
    assert_eq!(question_id(&view, cx).as_deref(), Some("a"));
}

/// The dialog's own controls still answer whatever is in front.
#[cfg(unix)]
#[gpui::test]
fn answer_dialog_still_answers_the_front_question(cx: &mut TestAppContext) {
    let (view, cx) = tab(cx);
    let backend = Backend::start(&view, cx);
    for id in ["a", "b"] {
        ask(&view, cx, id, select(&["Yes", "No"]));
    }
    for (value, next) in [("Yes", Some("b")), ("No", None)] {
        view.update_in(cx, |view, window, cx| {
            view.answer_dialog(UiAnswer::Value(value.into()), window, cx)
        });
        assert_eq!(question_id(&view, cx).as_deref(), next);
    }
    backend.settle(&view, cx, |_| true);
    let sent = answers(&backend);
    backend.stop(&view, cx);
    assert_eq!(
        sent,
        [("a", "Yes"), ("b", "No")].map(|(id, value)| (id.to_string(), value.to_string()))
    );
}

/// An option answers with its own words, whatever is written in the composer:
/// from outside the tab and in its dialog. The draft stays.
#[cfg(unix)]
#[gpui::test]
fn an_option_never_sends_the_draft(cx: &mut TestAppContext) {
    let (view, cx) = tab(cx);
    let backend = Backend::start(&view, cx);
    type_in_composer(&view, cx, "a draft");
    for id in ["a", "b"] {
        ask(&view, cx, id, select(&["Yes", "No", "Type something."]));
    }
    view.update_in(cx, |view, window, cx| {
        assert!(view.answer_question("a", UiAnswer::Value("Yes".into()), window, cx));
    });
    cx.run_until_parked();
    let option = cx.debug_bounds("dialog-option-1").expect("the dialog");
    cx.simulate_click(option.center(), gpui_kit::Modifiers::none());
    backend.settle(&view, cx, |_| true);
    let sent = answers(&backend);
    assert_eq!(composer_text(&view, cx), "a draft");
    backend.stop(&view, cx);
    assert_eq!(
        sent,
        [("a", "Yes"), ("b", "No")].map(|(id, value)| (id.to_string(), value.to_string()))
    );
}

#[gpui::test]
fn the_subagents_say_their_state_and_step(cx: &mut TestAppContext) {
    let (view, cx) = tab(cx);
    // The structured channel's.
    seed(&view, &[], cx);
    view.read_with(cx, |view, _| {
        let subagents = view.subagents();
        assert_eq!(subagents.len(), 1);
        assert_eq!(subagents[0].id, "agent-1");
        assert_eq!(subagents[0].name, "Worker");
        assert_eq!(subagents[0].label, None);
        assert_eq!(subagents[0].state, SubagentState::Running);
        assert_eq!(subagents[0].doing.as_deref(), Some("writing"));
    });
}

/// The widget of the agents `run_agent` started.
fn run_agents(agents: &[(&str, &str)]) -> UiMethod {
    let tasks: Vec<Value> = agents
        .iter()
        .map(|(id, status)| {
            json!({"summary": {"id": id, "agent": "reviewer", "label": "Read it", "status": status}})
        })
        .collect();
    let agents: Vec<Value> = agents
        .iter()
        .map(|(id, status)| {
            json!({"id": id, "agent": "reviewer", "status": status, "lastStep": status,
                "model": "opus", "usage": {"total": 1200, "cost": 0}})
        })
        .collect();
    let activity = json!({"schema": "gentle-agents.activity/v1", "tasks": tasks});
    let update = json!({"schema": SCHEMA, "kind": "event", "seq": 1, "event": "agents_update",
        "data": {"agents": agents}});
    UiMethod::SetWidget {
        key: pi_rpc::extensions::RUN_AGENTS_WIDGET.into(),
        lines: (!agents.is_empty()).then(|| vec![activity.to_string(), update.to_string()]),
        placement: None,
    }
}

/// Gentle Shell doesn't know them, so its whole list never takes them away.
#[gpui::test]
fn the_agents_of_run_agent_are_beside_the_sessions_own(cx: &mut TestAppContext) {
    let (view, cx) = tab(cx);
    let shown = |cx: &mut VisualTestContext| {
        view.read_with(cx, |view, _| {
            let subagents = view.subagents().into_iter();
            subagents.map(|s| (s.id, s.state)).collect::<Vec<_>>()
        })
    };
    let ours = |state| ("agent-9".to_string(), state);
    assert_eq!(shown(cx), []);
    // Gentle Shell says its own.
    seed(&view, &[], cx);
    let own = ("agent-1".to_string(), SubagentState::Running);
    assert_eq!(shown(cx), std::slice::from_ref(&own));
    ask(&view, cx, "w", run_agents(&[("agent-9", "running")]));
    assert_eq!(shown(cx), [own.clone(), ours(SubagentState::Running)]);
    view.read_with(cx, |view, _| {
        assert!(view.extension.widgets.is_empty(), "no chip of its own");
        let helpers = view.helpers();
        let figures = helpers[1].figures(0);
        assert!(figures.starts_with("1.2k"), "{figures}");
        assert_eq!(helpers[1].label(), Some("Read it"));
        assert_eq!(view.agents_tally().active, 2);
    });
    ask(&view, cx, "w", run_agents(&[("agent-9", "completed")]));
    assert_eq!(shown(cx), [own.clone(), ours(SubagentState::Finished)]);
    ask(&view, cx, "w", run_agents(&[]));
    assert_eq!(shown(cx), [own]);
    ask(&view, cx, "w", run_agents(&[("agent-9", "completed")]));
    view.update(cx, |view, _| view.reset_conversation());
    let ids: Vec<_> = shown(cx).into_iter().map(|(id, _)| id).collect();
    assert_eq!(ids, ["agent-1"]);
}

/// Its extension stops one of `run_agent`; Gentle Shell its own, as before.
#[cfg(unix)]
#[gpui::test]
fn an_agent_of_run_agent_stops_through_its_extension(cx: &mut TestAppContext) {
    let (view, cx) = tab(cx);
    let backend = Backend::start(&view, cx);
    seed(&view, &["cancel_subagent"], cx);
    ask(&view, cx, "w", run_agents(&[("agent-9", "running")]));
    view.update(cx, |view, cx| {
        view.stop_agent("agent-9", cx);
        view.stop_agent("agent-1", cx);
    });
    backend.settle(&view, cx, |read| {
        read.iter().filter(|c| *c == "prompt").count() == 2
    });
    let sent: Vec<String> = read_commands(&backend)
        .iter()
        .filter_map(|command| command["message"].as_str().map(str::to_string))
        .collect();
    backend.stop(&view, cx);
    assert_eq!(sent[0], "/gentle-run-agents:stop agent-9");
    assert!(!sent[1].contains("run-agents"), "{}", sent[1]);
}

/// The `gentle-agents` widget's, of a Shell without the channel.
#[gpui::test]
fn the_widgets_subagents_say_their_state_and_step(cx: &mut TestAppContext) {
    let (view, cx) = tab(cx);
    let states = [
        ("running", SubagentState::Running),
        ("queued", SubagentState::Waiting),
        ("waiting", SubagentState::Waiting),
        ("completed", SubagentState::Finished),
        ("failed", SubagentState::Failed),
        ("timed_out", SubagentState::Failed),
        ("cancelled", SubagentState::Stopped),
    ];
    let tasks: Vec<Value> = states
        .iter()
        .map(|(status, _)| {
            json!({"summary": {"id": status, "agent": "explore", "label": "Map auth",
                               "status": status, "lastStep": "reading auth.ts"}})
        })
        .collect();
    let document = json!({"schema": "gentle-agents.activity/v1", "summary": {}, "tasks": tasks});
    ask(
        &view,
        cx,
        "w",
        UiMethod::SetWidget {
            key: "gentle-agents".into(),
            lines: Some(vec![document.to_string()]),
            placement: None,
        },
    );
    view.read_with(cx, |view, _| {
        let subagents = view.subagents();
        assert_eq!(subagents.len(), states.len());
        for (status, state) in states {
            let subagent = subagents.iter().find(|s| s.id == status).unwrap();
            assert_eq!(subagent.state, state, "{status}");
            assert_eq!(subagent.label.as_deref(), Some("Map auth"));
            assert_eq!(subagent.doing.as_deref(), Some("reading auth.ts"));
        }
    });
}

/// L46: a step that only repeats the state says nothing.
#[gpui::test]
fn a_subagents_step_that_repeats_its_state_is_not_said(cx: &mut TestAppContext) {
    let (view, cx) = tab(cx);
    let steps = [
        ("running", "running", None),
        ("completed", "completed", None),
        ("timed_out", "timed out", None),
        ("running", "writing", Some("writing")),
        ("failed", "interrupted", Some("interrupted")),
    ];
    let tasks: Vec<Value> = steps
        .iter()
        .enumerate()
        .map(|(n, (status, step, _))| {
            json!({"summary": {"id": n.to_string(), "agent": "explore", "status": status,
                               "lastStep": step}})
        })
        .collect();
    let document = json!({"schema": "gentle-agents.activity/v1", "summary": {}, "tasks": tasks});
    let widget = UiMethod::SetWidget {
        key: "gentle-agents".into(),
        lines: Some(vec![document.to_string()]),
        placement: None,
    };
    ask(&view, cx, "w", widget);
    view.read_with(cx, |view, _| {
        for (n, (status, step, doing)) in steps.into_iter().enumerate() {
            let subagents = view.subagents().into_iter();
            let mut subagents = subagents.filter(|s| s.id == n.to_string());
            let said = subagents.next().unwrap().doing;
            assert_eq!(said.as_deref(), doing, "{status}: {step}");
        }
    });
}

#[gpui::test]
fn the_last_thing_said_follows_the_conversation(cx: &mut TestAppContext) {
    let (view, cx) = tab(cx);
    let said = |cx: &mut VisualTestContext| {
        view.read_with(cx, |view, _| view.last_said().map(str::to_string))
    };
    let message = |kind: &str, content: Value| json!({"type": kind, "message": {"role": "assistant", "content": content}});
    let text = |text: &str| json!([{"type": "text", "text": text}]);
    assert_eq!(said(cx), None);

    events(
        &view,
        cx,
        &[
            message("message_start", json!([])),
            message("message_end", text("First.")),
        ],
    );
    assert_eq!(said(cx).as_deref(), Some("First."));

    // Tools, notices, and an answer with no text yet leave it.
    events(
        &view,
        cx,
        &[
            json!({"type": "tool_execution_start", "toolCallId": "t", "toolName": "read", "args": {}}),
            message("message_start", json!([])),
        ],
    );
    view.update(cx, |view, cx| view.note("noted".into(), cx));
    assert_eq!(said(cx).as_deref(), Some("First."));

    // What streams is said as it comes.
    events(
        &view,
        cx,
        &[json!({"type": "message_update", "assistantMessageEvent":
            {"type": "text_delta", "contentIndex": 0, "delta": "Sec"}})],
    );
    assert_eq!(said(cx).as_deref(), Some("Sec"));
    // It ended with no text after all: back to the one before.
    events(&view, cx, &[message("message_end", json!([]))]);
    assert_eq!(said(cx).as_deref(), Some("First."));

    // Another conversation.
    view.update(cx, |view, cx| {
        view.reset_conversation();
        view.sync_view(cx);
    });
    assert_eq!(said(cx), None);
}

/// What the conversation points to follows it: the pages somebody named, not
/// the ones a command printed, and the files it wrote once they are.
#[gpui::test]
fn the_resources_follow_the_conversation(cx: &mut TestAppContext) {
    let (view, cx) = tab(cx);
    let at = |cx: &mut VisualTestContext| {
        let resources = view.read_with(cx, |view, _| view.points());
        let at = resources.into_iter().map(|one| one.at);
        at.collect::<Vec<_>>()
    };
    let message = |kind: &str, content: Value| json!({"type": kind, "message": {"role": "assistant", "content": content}});
    let start = |id: &str, tool: &str, args: Value| json!({"type": "tool_execution_start", "toolCallId": id, "toolName": tool, "args": args});
    let end = |id: &str, tool: &str, failed: bool| {
        json!({"type": "tool_execution_end", "toolCallId": id, "toolName": tool, "isError": failed,
        "result": {"content": [{"type": "text", "text": "https://printed.dev"}]}})
    };
    assert!(at(cx).is_empty());
    events(
        &view,
        cx,
        &[
            start("w", "write", json!({"path": "src/a.rs"})),
            start("b", "bash", json!({"command": "curl https://run.dev"})),
            end("b", "bash", false),
        ],
    );
    assert!(at(cx).is_empty(), "not written yet");
    events(
        &view,
        cx,
        &[
            end("w", "write", false),
            start("s", "edit", json!({"path": "./src/a.rs"})),
            end("s", "edit", false),
            start("e", "edit", json!({"path": "src/b.rs"})),
            end("e", "edit", true),
            message("message_start", json!([])),
            message(
                "message_end",
                json!([{"type": "text", "text": "See https://one.dev and https://two.dev"}]),
            ),
        ],
    );
    assert_eq!(at(cx), ["https://two.dev", "https://one.dev", "./src/a.rs"]);
    view.update(cx, |view, cx| {
        view.reset_conversation();
        view.sync_view(cx);
    });
    assert!(at(cx).is_empty());
}

/// Its last notice follows the conversation: a message once it went or failed,
/// what was answered since, and the user's next message, which begins another.
#[gpui::test]
fn the_notice_follows_the_conversation(cx: &mut TestAppContext) {
    use gentle_core::notices::State::{Answered, Failed, Sent};
    let (view, cx) = tab(cx);
    let told = |cx: &mut VisualTestContext| {
        let notice = view.read_with(cx, |view, _| view.notice());
        let recipients = notice.into_iter().flat_map(|notice| notice.recipients);
        let told = recipients.map(|one| (one.address.clone(), one.state()));
        told.collect::<Vec<_>>()
    };
    let tool = "orchestrator_send_message";
    let start = |to: &str| json!({"type": "tool_execution_start", "toolCallId": to, "toolName": tool, "args": {"recipient_session_id": to, "message": "Hi"}});
    let end = |to: &str, details: Value| {
        json!({"type": "tool_execution_end", "toolCallId": to, "toolName": tool, "isError": false,
        "result": {"content": [{"type": "text", "text": "ok"}], "details": details}})
    };
    events(&view, cx, &[start("a"), start("b")]);
    assert!(told(cx).is_empty(), "they are on their way");
    let about = json!({"gentleAgents": {"recipientSessionId": "a", "message": "Hi"}});
    let refused = json!({"error": "not accepted"});
    events(&view, cx, &[end("b", refused), end("a", about.clone())]);
    let went = [("a".to_owned(), Sent), ("b".to_owned(), Failed)];
    assert_eq!(told(cx), went);
    let answer = json!({"type": "message_end", "message": {"role": "custom",
        "customType": "gentle-agents.orchestrator-message", "content": "Session message",
        "details": {"gentleAgents": {"senderSessionId": "a", "message": "Yes"}}}});
    let user = json!({"type": "message_start", "message": {"role": "user", "content": "Go on"}});
    events(&view, cx, &[user, answer]);
    assert_eq!(told(cx)[0], ("a".to_owned(), Answered));
    events(&view, cx, &[start("c"), end("c", about)]);
    assert_eq!(told(cx), [("a".to_owned(), Sent)]);
    view.update(cx, |view, cx| {
        view.reset_conversation();
        view.sync_view(cx);
    });
    assert!(told(cx).is_empty());
}

/// Reading it looks at one message, however long the conversation: a change
/// the tab was not told of is not found by a search.
#[gpui::test]
fn reading_the_last_thing_said_searches_nothing(cx: &mut TestAppContext) {
    let (view, cx) = tab(cx);
    view.update(cx, |view, _| {
        view.transcript.items.push(Item::Assistant {
            blocks: vec![gentle_core::transcript::Block::Text("Unseen".into())],
            streaming: false,
            error: None,
        });
        assert_eq!(view.last_said(), None);
    });
}

/// A message goes as typing it would: a prompt, a steer while a turn runs,
/// a `!command` to the shell. The composer keeps its draft.
#[cfg(unix)]
#[gpui::test]
fn a_message_goes_as_the_composer_sends_it(cx: &mut TestAppContext) {
    let (view, cx) = tab(cx);
    let backend = Backend::start(&view, cx);
    type_in_composer(&view, cx, "draft");
    let send = |cx: &mut VisualTestContext, text: &str| {
        view.update_in(cx, |view, window, cx| view.send_message(text, window, cx))
    };
    assert_eq!(send(cx, "  \n"), Err(NotTaken::Empty));
    assert_eq!(send(cx, "go on"), Ok(Taken::Now));
    backend.settle(&view, cx, |read| read.iter().any(|kind| kind == "prompt"));
    view.update(cx, |view, _| view.transcript.running = true);
    assert_eq!(send(cx, "faster"), Ok(Taken::Now));
    assert_eq!(send(cx, "!ls"), Ok(Taken::Now));
    // Another conversation is opening: it would land in the wrong one.
    view.update(cx, |view, _| view.fork_pending = true);
    assert_eq!(send(cx, "lost?"), Err(NotTaken::Busy));
    let sent: Vec<Value> = {
        // `Backend::settle` reads up to its first marker: wait on the log.
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        while !read_commands(&backend).iter().any(|c| c["type"] == "bash") {
            assert!(std::time::Instant::now() < deadline);
            cx.run_until_parked();
            std::thread::sleep(Duration::from_millis(5));
        }
        read_commands(&backend)
            .into_iter()
            .filter(|c| matches!(c["type"].as_str(), Some("prompt" | "bash")))
            .collect()
    };
    assert_eq!(composer_text(&view, cx), "draft");
    backend.stop(&view, cx);
    assert_eq!(sent.len(), 3, "{sent:?}");
    assert_eq!(sent[0]["type"], "prompt");
    assert_eq!(sent[0]["message"], "go on");
    assert_eq!(sent[0]["streamingBehavior"], "steer", "if Pi is in a turn");
    assert_eq!(sent[1]["streamingBehavior"], "steer");
    assert_eq!(sent[1]["message"], "faster");
    assert_eq!(sent[2]["command"], "ls");
}

#[cfg(unix)]
fn with_image(text: &str) -> Message {
    let image = Attachment::from_bytes("a.png", super::PNG.to_vec()).unwrap();
    let attached = Attached {
        images: vec![image],
        ..Attached::default()
    };
    Message::new(text, attached)
}

/// Which model an agent has is known once it is up: a message with images
/// that waited for it goes when it takes them, and else comes back.
#[cfg(unix)]
#[gpui::test]
fn images_wait_until_the_model_is_known(cx: &mut TestAppContext) {
    for (input, goes) in [(json!(["text", "image"]), true), (json!(["text"]), false)] {
        let (view, cx) = tab(cx);
        let settled = Rc::new(RefCell::new(Vec::new()));
        let told = settled.clone();
        let _told = cx.update(|_, cx| {
            cx.subscribe(&view, move |_, event, _| {
                if let SessionEvent::Settled { refused, .. } = event {
                    told.borrow_mut().push(refused.clone());
                }
            })
        });
        let taken = view.update_in(cx, |view, window, cx| {
            view.send_message(with_image("[Image #1]"), window, cx)
        });
        assert_eq!(taken, Ok(Taken::OnceUp));
        let backend = Backend::start(&view, cx);
        let state = json!({"model": {"id": "m", "name": "Blind", "input": input}});
        std::fs::write(backend.dir.join("state.json"), state.to_string()).unwrap();
        view.update(cx, |view, cx| view.workspace_linked(cx));
        backend.settle(&view, cx, |read| {
            read.iter().any(|kind| kind == "get_state")
        });
        // What its answer sent was read too.
        backend.settle(&view, cx, |_| true);
        let sent = read_commands(&backend).into_iter();
        let sent: Vec<_> = sent.filter(|c| c["message"] == "[Image #1]").collect();
        assert_eq!(sent.len(), usize::from(goes), "{sent:?}");
        let waits = view.read_with(cx, |view, _| view.waiting_text().is_some());
        assert!(!waits, "goes: {goes}");
        match (goes, &settled.borrow()[..]) {
            (true, [None]) => {}
            (false, [Some(Refused::Unfit(why))]) => {
                assert!(why.starts_with("Blind does not accept images."), "{why}")
            }
            (_, told) => panic!("{told:?}"),
        }
        backend.stop(&view, cx);
    }
}

/// What the view told of the messages it was given: the id of each, and why it
/// didn't go.
#[cfg(unix)]
type Told = Rc<RefCell<Vec<(u64, Option<Refused>)>>>;

#[cfg(unix)]
fn settled(
    view: &Entity<SessionView>,
    cx: &mut VisualTestContext,
) -> (Told, gpui_kit::Subscription) {
    let settled = Told::default();
    let told = settled.clone();
    let telling = cx.update(|_, cx| {
        cx.subscribe(view, move |_, event, _| {
            if let SessionEvent::Settled { message, refused } = event {
                told.borrow_mut().push((message.id, refused.clone()));
            }
        })
    });
    (settled, telling)
}

#[cfg(unix)]
const MOVED: &str = "Its tab shows another conversation now.";

/// `told` is only of `message`, which came back because `why`.
#[cfg(unix)]
#[track_caller]
fn came_back(told: &Told, message: u64, why: &str) {
    match &told.borrow()[..] {
        [(id, Some(Refused::Unfit(told)))] if *id == message => {
            assert!(told.starts_with(why), "{told}")
        }
        told => panic!("{told:?}"),
    }
}

/// The tab goes on to another conversation while a message waits, for its files
/// or for the model of its agent: it goes to nobody, and comes back.
#[cfg(unix)]
#[gpui::test]
fn a_message_goes_only_to_the_conversation_it_was_for(cx: &mut TestAppContext) {
    for for_files in [true, false] {
        let (view, cx) = tab(cx);
        let (told, _telling) = settled(&view, cx);
        let message = match for_files {
            true => with_file("read"),
            false => with_image("read [Image #1]"),
        };
        let id = message.id;
        let up = for_files.then(|| Backend::start(&view, cx));
        view.update_in(cx, |view, window, cx| {
            view.send_message(message, window, cx).unwrap();
        });
        let backend = up.unwrap_or_else(|| Backend::start(&view, cx));
        view.update_in(cx, |view, window, cx| {
            if !for_files {
                view.workspace_linked(cx);
            }
            view.new_session(window, cx);
        });
        backend.settle(&view, cx, |read| read.contains(&"new_session".into()));
        backend.settle(&view, cx, |_| true);
        let sent = read_commands(&backend).into_iter();
        let sent: Vec<_> = sent.filter(|it| it["type"] == "prompt").collect();
        assert!(sent.is_empty(), "files: {for_files}, {sent:?}");
        came_back(&told, id, MOVED);
        assert!(!view.read_with(cx, |view, _| view.holds_message()));
        backend.stop(&view, cx);
    }
}

/// A message waits for its agent and the tab moves to another folder, where a
/// fresh conversation starts: it comes back. A restart on the same conversation
/// keeps it waiting, and then it goes.
#[cfg(unix)]
#[gpui::test]
fn a_message_does_not_follow_its_tab_to_another_folder(cx: &mut TestAppContext) {
    use crate::features::session::InertTestBackend;
    cx.update(|cx| cx.set_global(InertTestBackend(Default::default())));
    for moves in [true, false] {
        let (view, cx) = tab(cx);
        let (told, _telling) = settled(&view, cx);
        let message = with_file("read");
        let id = message.id;
        view.update_in(cx, |view, window, cx| {
            view.session_file = Some("saved.jsonl".into());
            let taken = view.send_message(message, window, cx);
            assert_eq!(taken, Ok(Taken::OnceUp));
            match moves {
                true => view.change_cwd(std::env::temp_dir().join("elsewhere"), window, cx),
                false => view.restart_backend(window, cx),
            }
        });
        cx.run_until_parked();
        let waits = view.read_with(cx, |view, _| view.holds_message());
        let backend = Backend::start(&view, cx);
        view.update(cx, |view, cx| view.workspace_linked(cx));
        backend.settle(&view, cx, |read| read.contains(&"get_state".into()));
        backend.settle(&view, cx, |_| true);
        let sent = read_commands(&backend).into_iter();
        let sent = sent.filter(|it| it["type"] == "prompt").count();
        assert_eq!(sent, usize::from(!moves), "moves: {moves}");
        assert_eq!(waits, !moves);
        match moves {
            true => came_back(&told, id, MOVED),
            false => assert_eq!(*told.borrow(), [(id, None)]),
        }
        backend.stop(&view, cx);
    }
}

/// A tab that follows another machine's session goes on with it, whatever its
/// folder: the message keeps waiting.
#[gpui::test]
fn a_message_for_another_machine_waits_through_a_folder_change(cx: &mut TestAppContext) {
    use crate::features::{remote::SessionRef, session::InertTestBackend};
    cx.update(|cx| cx.set_global(InertTestBackend(Default::default())));
    let (view, cx) = tab(cx);
    view.update_in(cx, |view, window, cx| {
        view.remote = Some(SessionRef {
            machine: "box".into(),
            machine_name: "Box".into(),
            session: "7".into(),
            title: "work".into(),
        });
        view.send_message("read", window, cx).unwrap();
        view.change_cwd(std::env::temp_dir().join("elsewhere"), window, cx);
        assert_eq!(view.waiting_text(), Some("read"));
    });
}

/// With a session to resume, the model that takes the images or doesn't is that
/// one's, not the one of the blank session its agent starts in.
#[cfg(unix)]
#[gpui::test]
fn images_wait_for_the_model_of_the_session_to_resume(cx: &mut TestAppContext) {
    for goes in [true, false] {
        let (view, cx) = tab(cx);
        let (told, _telling) = settled(&view, cx);
        let message = with_image("[Image #1]");
        let id = message.id;
        view.update_in(cx, |view, window, cx| {
            view.send_message(message, window, cx).unwrap();
        });
        let backend = Backend::start(&view, cx);
        let model = |name: &str, images: bool| {
            let input = if images {
                json!(["text", "image"])
            } else {
                json!(["text"])
            };
            let state = json!({"model": {"id": name, "name": name, "input": input}});
            std::fs::write(backend.dir.join("state.json"), state.to_string()).unwrap();
        };
        model("Blank", !goes);
        view.update(cx, |view, cx| {
            view.backend.pending_session = Some("saved.jsonl".into());
            view.workspace_linked(cx);
        });
        // Nothing it answered is read here until it has the switch.
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        while !backend.read().contains(&"switch_session".into()) {
            assert!(std::time::Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(5));
        }
        model("Resumed", goes);
        let asked = |read: &[String]| read.iter().filter(|kind| *kind == "get_state").count();
        backend.settle(&view, cx, |read| asked(read) > 1);
        backend.settle(&view, cx, |_| true);
        let sent = read_commands(&backend).into_iter();
        let sent = sent.filter(|it| it["type"] == "prompt").count();
        assert_eq!(sent, usize::from(goes));
        match goes {
            true => assert_eq!(*told.borrow(), [(id, None)]),
            false => came_back(&told, id, "Resumed does not accept images."),
        }
        backend.stop(&view, cx);
    }
}

#[cfg(unix)]
fn with_file(text: &str) -> Message {
    let path = std::env::current_exe().unwrap();
    let file = AttachedFile {
        name: "app".into(),
        canonical: path.clone(),
        path,
        bytes: 1,
        remote: None,
    };
    let attached = Attached {
        files: vec![file],
        ..Attached::default()
    };
    Message::new(text, attached)
}

/// Taken back while its files are looked for, as the Command center does when
/// it sees that its agent ended, it isn't told again. While its connection is
/// lost it goes on waiting.
#[cfg(unix)]
#[gpui::test]
fn a_message_taken_back_is_not_told_again(cx: &mut TestAppContext) {
    let (view, cx) = tab(cx);
    let backend = Backend::start(&view, cx);
    let (told, _telling) = settled(&view, cx);
    let up = view.update_in(cx, |view, window, cx| {
        view.send_message(with_file("read"), window, cx).unwrap();
        let up = std::mem::replace(&mut view.backend.status, BackendStatus::Exited(None));
        assert_eq!(view.take_waiting_message().unwrap().text, "read");
        up
    });
    cx.run_until_parked();
    view.update_in(cx, |view, window, cx| {
        assert!(!view.holds_message());
        view.backend.status = up;
        view.send_message(with_file("again"), window, cx).unwrap();
        view.reconnecting = true;
    });
    cx.run_until_parked();
    assert_eq!(
        view.read_with(cx, |view, _| view.waiting_text().map(str::to_string)),
        Some("again".into())
    );
    assert!(told.borrow().is_empty());
    backend.stop(&view, cx);
}

/// What the agent was sent to say or queue, in order: how each goes (`prompt`,
/// a prompt that steers, `steer`…) and its first line.
#[cfg(unix)]
fn said_to(backend: &Backend) -> Vec<String> {
    let sent = read_commands(backend).into_iter();
    sent.filter(|it| matches!(it["type"].as_str(), Some("prompt" | "steer" | "follow_up")))
        .map(|it| {
            let how = match it["streamingBehavior"].as_str() {
                Some(how) => format!("prompt as {how}"),
                None => it["type"].as_str().unwrap().to_string(),
            };
            let text = it["message"].as_str().unwrap_or_default();
            format!("{how}: {}", text.lines().next().unwrap_or_default())
        })
        .collect()
}

/// A message sent while the turn is being stopped waits for the stop, whichever
/// comes first, its answers or the end of the turn, and goes once as a new
/// prompt. The turn goes on after a stop that fails, and gets it. Behind the
/// queued messages that Esc twice sends, it goes to their turn. One stopped
/// before its turn began has none.
#[cfg(unix)]
#[gpui::test]
fn a_message_waits_for_the_stop_of_the_turn(cx: &mut TestAppContext) {
    for stop in [
        "ended first",
        "answered first",
        "failed",
        "sends the queued",
        "not begun",
    ] {
        let (view, cx) = super::running_tab_with_escape(cx);
        let backend = Backend::start(&view, cx);
        let (told, _telling) = settled(&view, cx);
        // The agent answers `clear_queue` once the test writes the answer here.
        let answer = backend.dir.join("queue.json");
        let made = std::process::Command::new("mkfifo").arg(&answer).status();
        assert!(made.unwrap().success());
        if stop == "failed" {
            std::fs::write(backend.dir.join("abort-fails"), "").unwrap();
        }
        let end = |cx: &mut VisualTestContext| {
            let end = json!({"type": "agent_settled", "aborted": true});
            view.update_in(cx, |view, window, cx| {
                view.handle_batch([Incoming::Event(end)], window, cx)
            });
        };
        let message = Message::from("read");
        let id = message.id;
        view.update_in(cx, |view, window, cx| {
            if stop == "not begun" {
                view.transcript.running = false;
                view.sync_view(cx);
                view.send_prompt("first".into(), cx);
            }
            match stop {
                "sends the queued" => view.stop_and_send_queued(cx),
                _ => view.stop(cx),
            }
            view.send_message(message, window, cx).unwrap();
        });
        if stop == "ended first" {
            end(cx);
        }
        let waits = view.read_with(cx, |view, _| view.holds_message());
        let queue = match stop {
            "sends the queued" => json!({"steering": ["A"]}),
            _ => json!({}),
        };
        std::fs::write(&answer, queue.to_string()).unwrap();
        backend.settle(&view, cx, |read| read.contains(&"abort".into()));
        backend.settle(&view, cx, |_| true);
        if stop != "ended first" {
            end(cx);
        }
        backend.settle(&view, cx, |_| true);
        let sent = said_to(&backend);
        match stop {
            "failed" => assert_eq!(sent, ["prompt as steer: read"]),
            "sends the queued" => assert_eq!(sent, ["prompt: A", "prompt as steer: read"]),
            "not begun" => {
                assert_eq!(sent, ["prompt as steer: first", "prompt as steer: read"])
            }
            _ => assert_eq!(sent, ["prompt as steer: read"], "{stop}"),
        }
        let starts = view.read_with(cx, |view, _| {
            view.live.pending.as_ref().map(|it| it.text.clone())
        });
        let new_turn = match stop {
            "failed" => None,
            "sends the queued" => Some("A"),
            _ => Some("read"),
        };
        assert_eq!(starts.as_deref(), new_turn, "{stop}");
        assert!(waits, "{stop}");
        assert_eq!(*told.borrow(), [(id, None)], "{stop}");
        assert!(!view.read_with(cx, |view, _| view.holds_message()));
        backend.stop(&view, cx);
    }
}

/// The files of a message are found while an edit of a queued one waits for its
/// answer: the message waits too, and goes once, behind what the edit queues
/// again, however the edit ends.
#[cfg(unix)]
#[gpui::test]
fn a_message_waits_for_the_edit_of_a_queued_one(cx: &mut TestAppContext) {
    use gentle_core::message_queue::{EditTarget, parse};
    for end in ["answered", "refused", "replaced", "stopped"] {
        let (view, cx) = super::running_tab_with_escape(cx);
        let mut backend = Backend::start(&view, cx);
        let (told, _telling) = settled(&view, cx);
        // The agent answers `clear_queue` once the test writes the answer here.
        let answer = backend.dir.join("queue.json");
        let made = std::process::Command::new("mkfifo").arg(&answer).status();
        assert!(made.unwrap().success());
        let queue = json!({"steering": ["A", "B"]});
        let message = with_file("read");
        let id = message.id;
        view.update_in(cx, |view, window, cx| {
            view.send_message(message, window, cx).unwrap();
            view.activity.queue = parse(&queue);
            let target = EditTarget::at(&view.activity.queue, 0).unwrap();
            view.edit_queued(target, cx);
        });
        cx.run_until_parked();
        let waits = view.read_with(cx, |view, _| view.holds_message());
        assert!(waits && told.borrow().is_empty(), "{end}");

        match end {
            "answered" => std::fs::write(&answer, queue.to_string()).unwrap(),
            "refused" => {
                let no = r#"{},"success":false,"error":"no""#;
                std::fs::write(&answer, no).unwrap();
            }
            "replaced" => {
                let old = view.read_with(cx, |view, _| view.process()).unwrap();
                let before = std::mem::replace(&mut backend, Backend::start(&view, cx));
                std::fs::write(&answer, queue.to_string()).unwrap();
                view.update(cx, |view, cx| view.workspace_linked(cx));
                old.shutdown(Duration::ZERO);
                let _ = std::fs::remove_dir_all(&before.dir);
            }
            _ => {
                view.update(cx, |view, cx| view.stop(cx));
                std::fs::write(&answer, queue.to_string()).unwrap();
                // The stop asks for the queue too, by then empty. Answered once
                // the agent read that, so done with the first answer.
                let asked =
                    |read: Vec<String>| read.iter().filter(|it| *it == "clear_queue").count();
                let deadline = std::time::Instant::now() + Duration::from_secs(10);
                while asked(backend.read()) < 2 {
                    assert!(std::time::Instant::now() < deadline, "the stop never asked");
                    std::thread::sleep(Duration::from_millis(5));
                }
                std::fs::write(&answer, "{}").unwrap();
                backend.settle(&view, cx, |read| read.contains(&"abort".into()));
            }
        }
        backend.settle(&view, cx, |read| read.contains(&"prompt".into()));
        backend.settle(&view, cx, |_| true);
        let sent = said_to(&backend);
        match end {
            "answered" => assert_eq!(sent, ["steer: B", "prompt as steer: read"]),
            _ => assert_eq!(sent, ["prompt as steer: read"], "{end}"),
        }
        assert_eq!(*told.borrow(), [(id, None)], "{end}");
        assert!(!view.read_with(cx, |view, _| view.holds_message()));
        backend.stop(&view, cx);
    }
}

/// Its agent stops while the files of a message are looked for: the message
/// comes back, once, and nothing of it waits.
#[cfg(unix)]
#[gpui::test]
fn a_message_waits_while_its_files_are_looked_for(cx: &mut TestAppContext) {
    let (view, cx) = tab(cx);
    let backend = Backend::start(&view, cx);
    let (told, _telling) = settled(&view, cx);
    let message = with_file("read");
    let id = message.id;
    let up = view.update_in(cx, |view, window, cx| {
        let sent = view.send_message(message, window, cx);
        assert_eq!(sent, Ok(Taken::Now));
        assert_eq!(view.waiting_text(), Some("read"));
        std::mem::replace(&mut view.backend.status, BackendStatus::Exited(None))
    });
    cx.run_until_parked();
    view.update(cx, |view, _| {
        assert_eq!(view.waiting_text(), None);
        view.backend.status = up;
    });
    came_back(&told, id, "Its agent isn't running.");
    backend.stop(&view, cx);
}

/// A session still starting keeps the message for when it is up, one at a
/// time; one that stopped, or whose folder is gone, takes none.
#[gpui::test]
fn a_message_waits_for_the_start_or_is_refused(cx: &mut TestAppContext) {
    let (view, cx) = tab(cx);
    view.update_in(cx, |view, window, cx| {
        let first = view.send_message("first", window, cx);
        assert_eq!(first, Ok(Taken::OnceUp));
        assert_eq!(view.waiting_text(), Some("first"));
        let second = view.send_message("second", window, cx);
        assert_eq!(second, Err(NotTaken::OneWaits));
        assert_eq!(view.take_waiting_message().unwrap().text, "first");

        for status in [
            BackendStatus::Exited(None),
            BackendStatus::Failed("no".into()),
            BackendStatus::FolderMissing,
        ] {
            view.backend.status = status;
            let sent = view.send_message("hello", window, cx);
            assert_eq!(sent, Err(NotTaken::Stopped));
            assert_eq!(view.waiting_text(), None);
        }

        // Not started: its start says at once that the folder is gone.
        view.backend.started = false;
        view.cwd = std::env::temp_dir().join("gs-command-center-no-such-folder");
        let sent = view.send_message("hello", window, cx);
        assert_eq!(sent, Err(NotTaken::Stopped));
        assert!(view.backend.started);
        assert_eq!(view.waiting_text(), None);
    });
}

/// A Select takes one of its options and nothing else: its server would
/// refuse the rest and keep waiting.
#[cfg(unix)]
#[gpui::test]
fn an_answer_that_does_not_fit_leaves_the_question(cx: &mut TestAppContext) {
    let (view, cx) = tab(cx);
    let backend = Backend::start(&view, cx);
    ask(&view, cx, "a", select(&["Yes", "No"]));
    for answer in [UiAnswer::Value("Maybe".into()), UiAnswer::Confirmed(true)] {
        let delivered = view.update_in(cx, |view, window, cx| {
            view.answer_question("a", answer, window, cx)
        });
        assert!(!delivered);
        assert_eq!(question_id(&view, cx).as_deref(), Some("a"));
    }
    backend.settle(&view, cx, |_| true);
    let sent = answers(&backend);
    backend.stop(&view, cx);
    assert!(sent.is_empty(), "{sent:?}");
}

/// Answered from outside, the next question is ready in its tab and the
/// window hears of it.
#[cfg(unix)]
#[gpui::test]
fn an_answer_brings_the_next_question(cx: &mut TestAppContext) {
    let (view, cx) = tab(cx);
    let backend = Backend::start(&view, cx);
    ask(&view, cx, "a", select(&["Yes"]));
    let edit = UiMethod::Editor {
        title: "Edit".into(),
        prefill: Some("to edit".into()),
    };
    ask(&view, cx, "b", edit);
    let (changes, _changes) = chrome_changes(&view, cx);
    assert!(view.update_in(cx, |view, window, cx| {
        view.answer_question("a", UiAnswer::Value("Yes".into()), window, cx)
    }));
    assert_eq!(*changes.borrow(), 1);
    assert_eq!(
        view.read_with(cx, |view, cx| view.dialog_text(cx)),
        "to edit"
    );
    backend.stop(&view, cx);
}

/// A tab in the background shows its file's conversation without being drawn.
#[gpui::test]
fn the_last_thing_said_is_the_preloaded_files(cx: &mut TestAppContext) {
    let (view, cx) = tab(cx);
    let say =
        |text: &str| json!({"role": "assistant", "content": [{"type": "text", "text": text}]});
    view.update(cx, |view, cx| {
        view.backend.preload = Preload::Reading;
        view.show_preloaded(vec![say("oldest"), say("newest")], cx);
        assert_eq!(view.last_said(), Some("newest"));
    });
}

/// A `!` with no command runs nothing, now or once the session is up.
#[cfg(unix)]
#[gpui::test]
fn a_shell_message_without_a_command_is_refused(cx: &mut TestAppContext) {
    let (view, cx) = tab(cx);
    let refused = |cx: &mut VisualTestContext| {
        view.update_in(cx, |view, window, cx| {
            for text in ["!", "!!", " ! "] {
                let sent = view.send_message(text, window, cx);
                assert_eq!(sent, Err(NotTaken::Empty), "{text:?}");
            }
            assert_eq!(view.waiting_text(), None);
        });
    };
    refused(cx);
    let backend = Backend::start(&view, cx);
    refused(cx);
    backend.stop(&view, cx);
}

/// While an edited message waits for the queue, a send could get ahead of the
/// ones that go back in it.
#[cfg(unix)]
#[gpui::test]
fn a_message_is_refused_while_a_queued_one_is_edited(cx: &mut TestAppContext) {
    let (view, cx) = tab(cx);
    let backend = Backend::start(&view, cx);
    view.update_in(cx, |view, window, cx| {
        view.activity.editing = view.link().map(|link| link.downgrade());
        let sent = view.send_message("hello", window, cx);
        assert_eq!(sent, Err(NotTaken::Busy));
    });
    backend.stop(&view, cx);
}

/// A connection still owing its first snapshot could lose what it is sent: the
/// message goes with that snapshot, once.
#[cfg(unix)]
#[gpui::test]
fn a_message_waits_for_the_workspaces_first_snapshot(cx: &mut TestAppContext) {
    let (view, cx) = tab(cx);
    let backend = Backend::start(&view, cx);
    view.update_in(cx, |view, window, cx| {
        view.awaiting_workspace_snapshot = true;
        let sent = view.send_message("hello", window, cx);
        assert_eq!(sent, Ok(Taken::OnceUp));
        assert_eq!(view.waiting_text(), Some("hello"));
    });
    let prompts = |cx: &mut VisualTestContext| {
        backend.settle(&view, cx, |_| true);
        let sent = read_commands(&backend).into_iter();
        let prompts = sent.filter(|command| command["type"] == "prompt");
        let said: Vec<Value> = prompts.map(|command| command["message"].clone()).collect();
        said
    };
    assert!(prompts(cx).is_empty(), "before its snapshot");
    let snapshot = json!({
        "type": pi_rpc::remote::SNAPSHOT, "messages": [], "state": {"sessionId": "s"},
    });
    for _ in 0..2 {
        events(&view, cx, std::slice::from_ref(&snapshot));
        assert_eq!(prompts(cx), ["hello"]);
    }
    backend.stop(&view, cx);
}
