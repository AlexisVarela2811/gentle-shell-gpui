//! The model picker on an agent whose `models.json` changed: it answers
//! `get_available_models` from what it last read, until it is asked to read
//! the file again (#1988). The agent is played, as in `remote_profiles`.

use std::cell::{Cell, RefCell};
use std::time::Duration;

use gpui_kit::{Entity, TestAppContext, VisualTestContext};
use pi_rpc::desktop_rpc::{DesktopMethod, PROMPT_COMMAND, SCHEMA, WIDGET_KEY};
use pi_rpc::remote::relay;
use serde_json::{Value, json};

use super::super::state::BackendStatus;
use super::super::{ReadRequest, ReadSupport, SessionView};
use super::remote_profiles::{Played, desktop_requests, on_desktop, remote_tab, studio};

const RELOAD: &str = "reload_credentials";
/// At least one step of the tab's ticker.
const TICK: Duration = Duration::from_millis(250);

/// An agent on `zai/glm-5.3` and the models it offers.
struct Agent {
    /// Its `models.json`, and what it last read of it.
    file: RefCell<Vec<&'static str>>,
    read: RefCell<Vec<&'static str>>,
    /// Its Gentle Shell has `reload_credentials`.
    reloads: bool,
    /// The file can't be read again.
    fails: Cell<bool>,
    /// The Desktop method it takes and doesn't answer yet.
    holds: Cell<&'static str>,
}

impl Agent {
    fn new(reloads: bool) -> Self {
        let models = vec!["glm-5.3", "auto:old"];
        Self {
            file: RefCell::new(models.clone()),
            read: RefCell::new(models),
            reloads,
            fails: Cell::new(false),
            holds: Cell::new(""),
        }
    }

    fn answer(&self, message: &Value) -> Vec<Value> {
        if message["command"]["type"] == "get_available_models" {
            let models: Vec<Value> = (self.read.borrow().iter())
                .map(|id| json!({"provider": "zai", "id": id, "name": id}))
                .collect();
            return vec![relay::response(
                "7",
                message["id"].as_str().unwrap(),
                json!({"type": "response", "command": "get_available_models",
                    "success": true, "data": {"models": models}}),
            )];
        }
        if message["type"] != "desktop" {
            return studio(message);
        }
        on_desktop(message, &|document| match document["method"].as_str()? {
            method if method == self.holds.get() => None,
            "capabilities" => {
                let mut methods = vec!["capabilities", "get_snapshot", "get_status"];
                methods.extend(self.reloads.then_some(RELOAD));
                Some(Ok(
                    json!({"schema": SCHEMA, "command": PROMPT_COMMAND, "widget": WIDGET_KEY,
                    "methods": methods, "events": []}),
                ))
            }
            "get_snapshot" => Some(Ok(json!({"schema": SCHEMA, "sequence": 1, "state": {}}))),
            RELOAD if self.fails.get() => Some(Err(
                json!({"code": "reload_failed", "message": "The reload failed"}),
            )),
            RELOAD => {
                assert_eq!(document["params"], json!({}));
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
                    && view.read_support(DesktopMethod::GetStatus) == ReadSupport::Rpc
                    && view.desktop.reads_free()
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

    /// Its answer, as of now, to the request it held: the last one the tab
    /// sent it.
    fn answer_held(&self, played: &Played) -> Vec<Value> {
        self.holds.set("");
        let held = played.sent.iter().rfind(|sent| sent["type"] == "desktop");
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

fn reloads(played: &Played) -> usize {
    desktop_requests(played)
        .iter()
        .filter(|document| document["method"] == RELOAD)
        .count()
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
/// before the tab knows what its Shell serves.
#[gpui::test]
fn a_picker_opened_while_the_tab_connects_reloads_once_it_can(cx: &mut TestAppContext) {
    let (view, cx) = remote_tab(cx);
    let agent = Agent::new(true);
    *agent.file.borrow_mut() = vec!["glm-5.3", "auto:new"];
    agent.holds.set("capabilities");
    let mut played = Played::attach(&view, cx);
    agent.play(&mut played, &view, cx, |played, cx| {
        !desktop_requests(played).is_empty() && view.read_with(cx, |view, _| view.models.loaded)
    });
    show_picker(&view, true, cx);
    agent.release(&played);
    agent.until_offered(&["glm-5.3", "auto:new"], &mut played, &view, cx);
    assert_eq!(reloads(&played), 1);
}

/// A Shell without the request, and one whose reload fails, keep their list;
/// neither restarts the tab.
#[gpui::test]
fn a_picker_that_cannot_reload_keeps_its_list(cx: &mut TestAppContext) {
    let (view, cx) = remote_tab(cx);
    for (offers, asked) in [(false, 0), (true, 1)] {
        let agent = Agent::new(offers);
        agent.fails.set(true);
        view.update(cx, |view, _| view.reset_desktop_channel());
        let mut played = agent.connect(&view, cx);
        *agent.file.borrow_mut() = vec!["auto:new"];
        show_picker(&view, true, cx);
        agent.catch_up(&mut played, &view, cx);
        assert_eq!(reloads(&played), asked, "offers it: {offers}");
        assert_eq!(offered(&view, cx), ["glm-5.3", "auto:old"]);
        view.read_with(cx, |view, _| {
            assert!(matches!(view.backend.status, BackendStatus::Ready(_)));
            assert!(!view.backend.restart_pending);
        });
        show_picker(&view, false, cx);
    }
}

/// Pi rebuilds its providers from the file, which a turn's next request
/// reads: nothing is asked while one runs, nor left queued for one that
/// starts first. The picker still open then reloads.
#[gpui::test]
fn a_turn_is_never_met_by_the_reload(cx: &mut TestAppContext) {
    let (view, cx) = remote_tab(cx);
    let agent = Agent::new(true);
    let mut played = agent.connect(&view, cx);
    *agent.file.borrow_mut() = vec!["glm-5.3", "auto:new"];

    // Another read holds the channel when the picker opens.
    agent.holds.set("get_status");
    view.update(cx, |view, cx| view.read(ReadRequest::Status, cx))
        .expect("the Shell serves it");
    show_picker(&view, true, cx);
    says(&played, "agent_start");
    agent.play(&mut played, &view, cx, |played, cx| {
        view.read_with(cx, |view, _| view.in_turn())
            && desktop_requests(played)
                .iter()
                .any(|document| document["method"] == "get_status")
    });
    agent.release(&played);
    agent.play(&mut played, &view, cx, |_, cx| {
        view.read_with(cx, |view, _| view.desktop.reads_free())
    });
    // And opened again, in the turn, on a free channel.
    show_picker(&view, false, cx);
    show_picker(&view, true, cx);
    agent.catch_up(&mut played, &view, cx);
    assert_eq!(reloads(&played), 0);
    assert_eq!(offered(&view, cx), ["glm-5.3", "auto:old"]);

    says(&played, "agent_settled");
    agent.until_offered(&["glm-5.3", "auto:new"], &mut played, &view, cx);
    assert_eq!(reloads(&played), 1);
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
    agent.holds.set(RELOAD);
    show_picker(&view, true, cx);
    agent.play(&mut played, &view, cx, |played, _| reloads(played) == 1);
    let late = agent.answer_held(&played);

    *agent.file.borrow_mut() = vec!["glm-5.3", "auto:newer"];
    show_picker(&view, false, cx);
    show_picker(&view, true, cx);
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
