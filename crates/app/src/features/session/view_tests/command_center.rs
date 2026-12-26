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
    assert_eq!(sent[0]["streamingBehavior"], Value::Null);
    assert_eq!(sent[1]["streamingBehavior"], "steer");
    assert_eq!(sent[1]["message"], "faster");
    assert_eq!(sent[2]["command"], "ls");
}

/// A session still starting keeps the message for when it is up, one at a
/// time; one that stopped, or whose folder is gone, takes none.
#[gpui::test]
fn a_message_waits_for_the_start_or_is_refused(cx: &mut TestAppContext) {
    let (view, cx) = tab(cx);
    view.update_in(cx, |view, window, cx| {
        let first = view.send_message("first", window, cx);
        assert_eq!(first, Ok(Taken::OnceUp));
        assert_eq!(view.backend.pending_prompt.as_deref(), Some("first"));
        let second = view.send_message("second", window, cx);
        assert_eq!(second, Err(NotTaken::OneWaits));
        assert_eq!(view.backend.pending_prompt.take().as_deref(), Some("first"));

        for status in [
            BackendStatus::Exited(None),
            BackendStatus::Failed("no".into()),
            BackendStatus::FolderMissing,
        ] {
            view.backend.status = status;
            let sent = view.send_message("hello", window, cx);
            assert_eq!(sent, Err(NotTaken::Stopped));
            assert_eq!(view.backend.pending_prompt, None);
        }

        // Not started: its start says at once that the folder is gone.
        view.backend.started = false;
        view.cwd = std::env::temp_dir().join("gs-command-center-no-such-folder");
        let sent = view.send_message("hello", window, cx);
        assert_eq!(sent, Err(NotTaken::Stopped));
        assert!(view.backend.started);
        assert_eq!(view.backend.pending_prompt, None);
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
            assert_eq!(view.backend.pending_prompt, None);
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
        assert_eq!(view.backend.pending_prompt.as_deref(), Some("hello"));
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
