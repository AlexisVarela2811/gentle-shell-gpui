//! The model picker on an agent whose `models.json` changed: it answers
//! `get_available_models` from what it last read, until the command of the
//! app's extension makes it read the file again (#1988). The agent is played,
//! as in `remote_profiles`.

use std::cell::{Cell, RefCell};
use std::time::Duration;

use gpui_kit::{Entity, TestAppContext, VisualTestContext};
use pi_rpc::desktop_rpc::{PROMPT_COMMAND, SCHEMA, WIDGET_KEY};
use pi_rpc::extensions::{MODELS_RELOAD_WIDGET, RELOAD_MODELS};
use pi_rpc::remote::{AGENT_REPLACED, relay};
use serde_json::{Value, json};

use super::super::SessionView;
use super::super::rpc::UNSEEN_TURN_CHECK;
use super::super::state::BackendStatus;
use super::super::state::desktop::Step;
use super::remote_profiles::{Played, on_desktop, remote_tab, studio};

/// What a sign-in asks for, which reads the file in a turn too.
const CREDENTIALS: &str = "reload_credentials";
/// At least one step of the tab's ticker.
const TICK: Duration = Duration::from_millis(250);

/// An agent on `zai/glm-5.3` and the models it offers. Its Gentle Shell has
/// `reload_credentials`.
struct Agent {
    /// Its `models.json`, and what it last read of it.
    file: RefCell<Vec<&'static str>>,
    read: RefCell<Vec<&'static str>>,
    /// Its extension has the command that reads the file again.
    reloads: bool,
    /// What the command answers.
    says: Cell<&'static str>,
    /// What it takes and doesn't answer yet, as [`kind`] names it.
    holds: Cell<&'static str>,
}

/// The Desktop method or the command of `message`, and [`RELOAD_MODELS`] for
/// its prompt.
fn kind(message: &Value) -> String {
    if message["type"] == "desktop" {
        let document: Value = serde_json::from_str(message["payload"].as_str().unwrap()).unwrap();
        return document["method"].as_str().unwrap().into();
    }
    match reload_id(message) {
        Some(_) => RELOAD_MODELS.into(),
        None => (message["command"]["type"].as_str())
            .unwrap_or_default()
            .into(),
    }
}

/// The id a prompt asks the reload with.
fn reload_id(message: &Value) -> Option<&str> {
    let text = message["command"]["message"].as_str()?;
    text.strip_prefix(RELOAD_MODELS)?.strip_prefix(' ')
}

/// What the extension writes for the reload `id`.
fn answered(id: &str, result: &str) -> [Value; 2] {
    let widget = json!({"type": "extension_ui_request", "id": "w", "method": "setWidget",
        "widgetKey": MODELS_RELOAD_WIDGET});
    let mut told = widget.clone();
    told["widgetLines"] = json!([id, result]);
    [told, widget].map(|record| relay::event("7", record))
}

impl Agent {
    fn new(reloads: bool) -> Self {
        let models = vec!["glm-5.3", "auto:old"];
        Self {
            file: RefCell::new(models.clone()),
            read: RefCell::new(models),
            reloads,
            says: Cell::new("reloaded"),
            holds: Cell::new(""),
        }
    }

    fn answer(&self, message: &Value) -> Vec<Value> {
        let kind = kind(message);
        if !kind.is_empty() && kind == self.holds.get() {
            return Vec::new();
        }
        let response = |data: Value| {
            relay::response(
                "7",
                message["id"].as_str().unwrap(),
                json!({"type": "response", "command": "x", "success": true, "data": data}),
            )
        };
        if let Some(id) = reload_id(message) {
            assert!(self.reloads, "it would go to the model");
            if self.says.get() == "reloaded" {
                *self.read.borrow_mut() = self.file.borrow().clone();
            }
            let mut said = answered(id, self.says.get()).to_vec();
            said.push(response(json!({"disposition": "handled"})));
            return said;
        }
        match kind.as_str() {
            "get_available_models" => {
                let models: Vec<Value> = (self.read.borrow().iter())
                    .map(|id| json!({"provider": "zai", "id": id, "name": id}))
                    .collect();
                return vec![response(json!({"models": models}))];
            }
            "get_commands" => {
                let mut names = vec![PROMPT_COMMAND];
                names.extend(self.reloads.then_some(RELOAD_MODELS));
                let commands: Vec<Value> = (names.iter())
                    .map(
                        |name| json!({"name": name.trim_start_matches('/'), "source": "extension"}),
                    )
                    .collect();
                return vec![response(json!({"commands": commands}))];
            }
            _ if message["type"] != "desktop" => return studio(message),
            _ => {}
        }
        on_desktop(message, &|document| match document["method"].as_str()? {
            "capabilities" => Some(Ok(
                json!({"schema": SCHEMA, "command": PROMPT_COMMAND, "widget": WIDGET_KEY,
                    "methods": ["capabilities", "get_snapshot", CREDENTIALS], "events": []}),
            )),
            "get_snapshot" => Some(Ok(json!({"schema": SCHEMA, "sequence": 1, "state": {}}))),
            CREDENTIALS => {
                *self.read.borrow_mut() = self.file.borrow().clone();
                Some(Ok(
                    json!({"reloaded": true, "aborted": false, "failedProviders": [],
                    "providers": [], "truncated": false}),
                ))
            }
            _ => Some(Err(
                json!({"code": "unsupported_method", "message": "not served"}),
            )),
        })
    }

    fn play(
        &self,
        played: &mut Played,
        view: &Entity<SessionView>,
        cx: &mut VisualTestContext,
        done: impl Fn(&Played, &mut VisualTestContext) -> bool,
    ) {
        played.play(view, cx, &|message| self.answer(message), done);
    }

    /// The tab has the agent's list and knows what its Shell serves, with
    /// nothing left on its way.
    fn connect(&self, view: &Entity<SessionView>, cx: &mut VisualTestContext) -> Played {
        let mut played = Played::attach(view, cx);
        self.play(&mut played, view, cx, |_, cx| {
            view.read_with(cx, |view, _| {
                view.models.loaded
                    && view.models.current.is_some()
                    && view.desktop.step() == Step::Ready
            })
        });
        played
    }

    /// Play until the tab offers `models`.
    fn until_offered(
        &self,
        models: &[&str],
        played: &mut Played,
        view: &Entity<SessionView>,
        cx: &mut VisualTestContext,
    ) {
        self.play(played, view, cx, |_, cx| offered(view, cx) == models);
    }

    /// Its answer, as of now, to the last request it held.
    fn answer_held(&self, played: &Played) -> Vec<Value> {
        let holds = self.holds.replace("");
        let held = played.sent.iter().rfind(|sent| kind(sent) == holds);
        self.answer(held.expect("a request held"))
    }

    fn release(&self, played: &Played) {
        for reply in self.answer_held(played) {
            played.session.deliver(&reply);
        }
    }

    /// Everything the tab sent so far has arrived: the list it reads now is
    /// asked for behind it, on the same connection.
    fn catch_up(
        &self,
        played: &mut Played,
        view: &Entity<SessionView>,
        cx: &mut VisualTestContext,
    ) {
        let rev = view.update(cx, |view, cx| {
            view.refresh_models(cx);
            view.models.rev
        });
        self.play(played, view, cx, |_, cx| {
            view.read_with(cx, |view, _| view.models.rev > rev)
        });
    }
}

fn offered(view: &Entity<SessionView>, cx: &mut VisualTestContext) -> Vec<String> {
    view.read_with(cx, |view, _| {
        let models = view.model_choices().into_iter();
        models.map(|model| model.id).collect()
    })
}

fn show_picker(view: &Entity<SessionView>, open: bool, cx: &mut VisualTestContext) {
    view.update_in(cx, |view, window, cx| {
        view.set_model_picker(open, window, cx)
    });
}

/// How often the file was asked for. The picker never asks for it as a
/// sign-in does.
fn reloads(played: &Played) -> usize {
    assert_eq!(asked(played, CREDENTIALS), 0);
    asked(played, RELOAD_MODELS)
}

fn asked(played: &Played, what: &str) -> usize {
    let sent = played.sent.iter();
    sent.filter(|message| kind(message) == what).count()
}

/// The agent's own record, as its server forwards it.
fn says(played: &Played, kind: &str) {
    let record = json!({"type": kind});
    played.session.deliver(&relay::event("7", record));
}

/// It opens at once on the list it had, then shows the file's, asked for
/// once per opening however often it is drawn. The session's model stays,
/// also when the file no longer has it.
#[gpui::test]
fn opening_the_picker_shows_what_models_json_has_now(cx: &mut TestAppContext) {
    let (view, cx) = remote_tab(cx);
    let agent = Agent::new(true);
    let mut played = agent.connect(&view, cx);
    *agent.file.borrow_mut() = vec!["auto:new"];

    show_picker(&view, true, cx);
    assert!(view.read_with(cx, |view, _| view.live.model_picker));
    assert_eq!(offered(&view, cx), ["glm-5.3", "auto:old"]);
    agent.until_offered(&["auto:new"], &mut played, &view, cx);
    let current = |cx: &mut VisualTestContext| {
        view.read_with(cx, |view, _| view.current_model().map(|model| model.1))
    };
    assert_eq!(current(cx).as_deref(), Some("glm-5.3"));
    view.read_with(cx, |view, _| {
        assert!(view.extension.widgets.is_empty(), "the answer shows")
    });

    for _ in 0..3 {
        view.update(cx, |_, cx| cx.notify());
        cx.run_until_parked();
    }
    show_picker(&view, false, cx);
    agent.catch_up(&mut played, &view, cx);
    assert_eq!(reloads(&played), 1);

    *agent.file.borrow_mut() = vec!["glm-5.3", "auto:newer"];
    show_picker(&view, true, cx);
    agent.until_offered(&["glm-5.3", "auto:newer"], &mut played, &view, cx);
    assert_eq!(reloads(&played), 2);
}

/// The app opened again on an agent that kept running, its picker opened
/// before the tab knows the commands it has.
#[gpui::test]
fn a_picker_opened_while_the_tab_connects_reloads_once_it_can(cx: &mut TestAppContext) {
    let (view, cx) = remote_tab(cx);
    let agent = Agent::new(true);
    *agent.file.borrow_mut() = vec!["glm-5.3", "auto:new"];
    agent.holds.set("get_commands");
    let mut played = Played::attach(&view, cx);
    agent.play(&mut played, &view, cx, |played, cx| {
        asked(played, "get_commands") > 0 && view.read_with(cx, |view, _| view.models.loaded)
    });
    show_picker(&view, true, cx);
    agent.catch_up(&mut played, &view, cx);
    assert_eq!(reloads(&played), 0);
    agent.release(&played);
    agent.until_offered(&["glm-5.3", "auto:new"], &mut played, &view, cx);
    assert_eq!(reloads(&played), 1);
}

/// An agent without the command, which is sent nothing the model could read,
/// and one whose reload fails keep their list; neither restarts the tab.
#[gpui::test]
fn a_picker_that_cannot_reload_keeps_its_list(cx: &mut TestAppContext) {
    let (view, cx) = remote_tab(cx);
    for (offers, asks) in [(false, 0), (true, 1)] {
        let agent = Agent::new(offers);
        agent.says.set("failed");
        view.update(cx, |view, cx| view.reset_desktop_channel(cx));
        let mut played = agent.connect(&view, cx);
        *agent.file.borrow_mut() = vec!["auto:new"];
        show_picker(&view, true, cx);
        agent.catch_up(&mut played, &view, cx);
        assert_eq!(reloads(&played), asks, "offers it: {offers}");
        assert_eq!(asked(&played, "prompt"), 0);
        assert_eq!(offered(&view, cx), ["glm-5.3", "auto:old"]);
        view.read_with(cx, |view, _| {
            assert!(matches!(view.backend.status, BackendStatus::Ready(_)));
            assert!(!view.backend.restart_pending);
        });
        show_picker(&view, false, cx);
    }
}

/// Nothing is asked while the tab sees a turn. The picker still open then
/// reloads.
#[gpui::test]
fn a_turn_is_never_met_by_the_reload(cx: &mut TestAppContext) {
    let (view, cx) = remote_tab(cx);
    let agent = Agent::new(true);
    let mut played = agent.connect(&view, cx);
    *agent.file.borrow_mut() = vec!["glm-5.3", "auto:new"];

    says(&played, "agent_start");
    agent.play(&mut played, &view, cx, |_, cx| {
        view.read_with(cx, |view, _| view.in_turn())
    });
    show_picker(&view, true, cx);
    agent.catch_up(&mut played, &view, cx);
    assert_eq!(reloads(&played), 0);
    assert_eq!(offered(&view, cx), ["glm-5.3", "auto:old"]);

    says(&played, "agent_settled");
    agent.until_offered(&["glm-5.3", "auto:new"], &mut played, &view, cx);
    assert_eq!(reloads(&played), 1);
}

/// Another client's turn starts before the tab hears of it: the agent says
/// it is busy, and is asked again once idle, while the picker is open.
#[gpui::test]
fn a_busy_agent_is_asked_again_when_idle(cx: &mut TestAppContext) {
    let (view, cx) = remote_tab(cx);
    let agent = Agent::new(true);
    let mut played = agent.connect(&view, cx);
    *agent.file.borrow_mut() = vec!["glm-5.3", "auto:new"];
    agent.says.set("busy");
    show_picker(&view, true, cx);
    agent.catch_up(&mut played, &view, cx);
    assert_eq!(reloads(&played), 1, "not at once");
    assert_eq!(offered(&view, cx), ["glm-5.3", "auto:old"]);
    // Still not told of.
    cx.executor().advance_clock(UNSEEN_TURN_CHECK);
    agent.catch_up(&mut played, &view, cx);
    assert_eq!(reloads(&played), 2);

    says(&played, "agent_start");
    agent.catch_up(&mut played, &view, cx);
    cx.executor().advance_clock(UNSEEN_TURN_CHECK * 3);
    agent.catch_up(&mut played, &view, cx);
    assert_eq!(reloads(&played), 2, "in the turn");
    agent.says.set("reloaded");
    says(&played, "agent_settled");
    agent.until_offered(&["glm-5.3", "auto:new"], &mut played, &view, cx);
    assert_eq!(reloads(&played), 3);

    // Closed meanwhile, nobody wants it.
    agent.says.set("busy");
    show_picker(&view, false, cx);
    show_picker(&view, true, cx);
    agent.catch_up(&mut played, &view, cx);
    show_picker(&view, false, cx);
    cx.executor().advance_clock(UNSEEN_TURN_CHECK * 3);
    agent.catch_up(&mut played, &view, cx);
    assert_eq!(reloads(&played), 4);
}

/// The agent that was asked went, and its answer with it.
#[gpui::test]
fn a_new_agent_is_asked_again(cx: &mut TestAppContext) {
    let (view, cx) = remote_tab(cx);
    let agent = Agent::new(true);
    let mut played = agent.connect(&view, cx);
    *agent.file.borrow_mut() = vec!["auto:new"];
    agent.holds.set(RELOAD_MODELS);
    show_picker(&view, true, cx);
    agent.play(&mut played, &view, cx, |played, _| reloads(played) == 1);
    agent.holds.set("");
    says(&played, AGENT_REPLACED);
    agent.until_offered(&["auto:new"], &mut played, &view, cx);
    assert_eq!(reloads(&played), 2);
}

/// A sign-in still reloads in place, in a turn too.
#[gpui::test]
fn a_sign_in_reloads_as_before(cx: &mut TestAppContext) {
    let (view, cx) = remote_tab(cx);
    let agent = Agent::new(true);
    let mut played = agent.connect(&view, cx);
    *agent.file.borrow_mut() = vec!["auto:new"];
    says(&played, "agent_start");
    agent.play(&mut played, &view, cx, |_, cx| {
        view.read_with(cx, |view, _| view.in_turn())
    });
    view.update_in(cx, |view, window, cx| view.reload_credentials(window, cx));
    agent.until_offered(&["auto:new"], &mut played, &view, cx);
    let count = |what| asked(&played, what);
    assert_eq!((count(CREDENTIALS), count(RELOAD_MODELS)), (1, 0));
    assert!(!view.read_with(cx, |view, _| view.backend.restart_pending));
}

/// A model added above the highlighted one doesn't take its place: Enter
/// picks the one that was highlighted.
#[gpui::test]
fn the_highlight_stays_on_its_model_when_the_list_changes(cx: &mut TestAppContext) {
    let (view, cx) = remote_tab(cx);
    let agent = Agent::new(true);
    let mut played = agent.connect(&view, cx);
    let models = ["glm-5.3", "auto:added", "auto:old"];
    *agent.file.borrow_mut() = models.to_vec();
    show_picker(&view, true, cx);
    cx.run_until_parked();
    cx.simulate_keystrokes("down");
    agent.until_offered(&models, &mut played, &view, cx);
    cx.simulate_keystrokes("enter");
    let picked = |played: &Played| {
        let mut sent = played.sent.iter().map(|message| &message["command"]);
        sent.find(|command| command["type"] == "set_model").cloned()
    };
    agent.play(&mut played, &view, cx, |played, _| picked(played).is_some());
    assert_eq!(picked(&played).unwrap()["modelId"], "auto:old");
}

/// Opened again after the agent read the file but before it answered: an
/// edit made in between is asked for once that answer is in.
#[gpui::test]
fn a_picker_opened_again_before_the_answer_reloads_again(cx: &mut TestAppContext) {
    let (view, cx) = remote_tab(cx);
    let agent = Agent::new(true);
    let mut played = agent.connect(&view, cx);
    *agent.file.borrow_mut() = vec!["glm-5.3", "auto:new"];
    agent.holds.set(RELOAD_MODELS);
    show_picker(&view, true, cx);
    agent.play(&mut played, &view, cx, |played, _| reloads(played) == 1);
    let late = agent.answer_held(&played);

    *agent.file.borrow_mut() = vec!["glm-5.3", "auto:newer"];
    show_picker(&view, false, cx);
    show_picker(&view, true, cx);
    // Another client's is none of its own.
    for record in answered("1", "reloaded") {
        played.session.deliver(&record);
    }
    agent.catch_up(&mut played, &view, cx);
    assert_eq!(reloads(&played), 1);
    for reply in &late {
        played.session.deliver(reply);
    }
    agent.until_offered(&["glm-5.3", "auto:newer"], &mut played, &view, cx);
    agent.catch_up(&mut played, &view, cx);
    assert_eq!(reloads(&played), 2);
}

/// A command that starts no turn also holds the reload back, and nothing
/// says it is over: the tab stops waiting for a turn on its own.
#[gpui::test]
fn a_command_without_a_turn_only_delays_the_reload(cx: &mut TestAppContext) {
    let (view, cx) = remote_tab(cx);
    let agent = Agent::new(true);
    let mut played = agent.connect(&view, cx);
    *agent.file.borrow_mut() = vec!["glm-5.3", "auto:new"];
    // The timers of the requests that connected it are over.
    cx.executor().advance_clock(Duration::from_secs(120));
    cx.run_until_parked();

    view.update(cx, |view, cx| view.send_prompt("/quiet".into(), cx));
    show_picker(&view, true, cx);
    agent.catch_up(&mut played, &view, cx);
    assert!(view.read_with(cx, |view, _| view.busy()));
    assert_eq!(reloads(&played), 0);

    agent.play(&mut played, &view, cx, |_, cx| {
        cx.executor().advance_clock(TICK);
        cx.run_until_parked();
        view.read_with(cx, |view, _| !view.busy())
    });
    agent.until_offered(&["glm-5.3", "auto:new"], &mut played, &view, cx);
    assert_eq!(reloads(&played), 1);
}
