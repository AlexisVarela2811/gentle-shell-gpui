//! A tab of another machine and its Profiles: that machine's Gentle Shell,
//! reached over the relay, and never this computer's files.

use std::cell::Cell;
use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui_kit::{AppContext as _, Entity, TestAppContext, VisualTestContext};
use pi_rpc::Incoming;
use pi_rpc::desktop_rpc::{PROMPT_COMMAND, SCHEMA, WIDGET_KEY};
use pi_rpc::remote::relay;
use pi_rpc::remote::{Connection, RemoteSession, Stream};
use serde_json::{Value, json};

use super::super::SessionView;
use super::super::state::{BackendStatus, Link, ModelInfo};
use crate::features::profiles::{ConfigSupport, ProfilesView};
use crate::shared::language;

/// The attachment number the played host tags the tab's Desktop requests
/// with.
const TAG: u64 = 3;

/// The machine the tab follows, as its tab names it.
pub(super) const MACHINE: &str = "studio";

/// A tab following session "7" of [`MACHINE`].
pub(super) fn remote_tab(cx: &mut TestAppContext) -> (Entity<SessionView>, &mut VisualTestContext) {
    cx.update(|cx| {
        gpui_kit::init(cx);
        cx.set_reduce_motion(true);
    });
    cx.add_window_view(|window, cx| {
        let at = crate::features::remote::SessionRef {
            machine: "ssh://me@studio".into(),
            machine_name: MACHINE.into(),
            session: "7".into(),
            title: "agent".into(),
        };
        let mut view = SessionView::new_remote(std::env::temp_dir(), at, window, cx);
        view.backend.started = true;
        view
    })
}

/// [`MACHINE`]'s server as the tab reaches it: what the tab sends arrives
/// on `host`, and what the host sends is handed to `session`, whose items
/// the tab applies.
pub(in crate::features) struct Played {
    pub(super) session: Arc<RemoteSession>,
    items: async_channel::Receiver<Incoming>,
    host: async_channel::Receiver<Value>,
    _host: Connection,
    /// What the tab followed before: its end isn't the session's.
    _was: BackendStatus,
    /// Every message the tab sent, in order.
    pub(in crate::features) sent: Vec<Value>,
}

impl Played {
    /// Follow session "7" through a loopback connection, attached.
    pub(in crate::features) fn attach(
        view: &Entity<SessionView>,
        cx: &mut VisualTestContext,
    ) -> Self {
        let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let port = listener.local_addr().unwrap().port();
        let tab = std::net::TcpStream::connect(("127.0.0.1", port)).unwrap();
        let (host, _) = listener.accept().unwrap();
        let tab = Connection::plain(Stream::Tcp(tab), MACHINE.into()).unwrap();
        let host = Connection::plain(Stream::Tcp(host), "tab".into()).unwrap();
        let (session, items) = RemoteSession::new("7");
        session.attach(Arc::new(tab));
        let followed = BackendStatus::Ready(Link::Remote(session.clone()));
        let was = view.update(cx, |view, _| {
            std::mem::replace(&mut view.backend.status, followed)
        });
        Self {
            session,
            items,
            host: host.incoming(),
            _host: host,
            _was: was,
            sent: Vec::new(),
        }
    }

    /// Answer what the tab asks, as `answer` says, and hand it what comes
    /// back, until `done` holds once everything that arrived on either side
    /// was handled. Never a quiet period: a condition that doesn't come
    /// within [`PLAY_DEADLINE`] fails the test.
    pub(in crate::features) fn play(
        &mut self,
        view: &Entity<SessionView>,
        cx: &mut VisualTestContext,
        answer: &dyn Fn(&Value) -> Vec<Value>,
        done: impl Fn(&Self, &mut VisualTestContext) -> bool,
    ) {
        let deadline = Instant::now() + PLAY_DEADLINE;
        loop {
            cx.run_until_parked();
            let mut moved = false;
            while let Ok(message) = self.host.try_recv() {
                moved = true;
                for reply in answer(&message) {
                    self.session.deliver(&reply);
                }
                self.sent.push(message);
            }
            let items: Vec<Incoming> = std::iter::from_fn(|| self.items.try_recv().ok()).collect();
            if !items.is_empty() {
                moved = true;
                view.update_in(cx, |view, window, cx| view.handle_batch(items, window, cx));
            }
            if moved {
                continue;
            }
            if done(self, cx) {
                return;
            }
            assert!(
                Instant::now() < deadline,
                "the condition never held; sent: {:?}",
                self.sent
            );
            std::thread::sleep(Duration::from_millis(5));
        }
    }
}

/// How long [`Played::play`] waits for its condition before failing.
const PLAY_DEADLINE: Duration = Duration::from_secs(10);

/// The tab knows its machine's Gentle Shell serves its config, and has that
/// machine's models.
pub(super) fn connected(
    view: &Entity<SessionView>,
) -> impl Fn(&Played, &mut VisualTestContext) -> bool {
    let view = view.clone();
    move |_, cx| {
        view.read_with(cx, |view, _| {
            view.config_support() == ConfigSupport::Rpc && !view.model_choices().is_empty()
        })
    }
}

/// Profiles shows `studio`'s profiles, read over the relay.
fn listing(screen: &Entity<ProfilesView>) -> impl Fn(&Played, &mut VisualTestContext) -> bool {
    let screen = screen.clone();
    move |_, cx| {
        screen.read_with(cx, |screen, _| {
            screen.on_rpc() && screen.error().is_none() && screen.listed().1 == Some("openai")
        })
    }
}

/// Profiles says why it shows nothing.
fn failed(screen: &Entity<ProfilesView>) -> impl Fn(&Played, &mut VisualTestContext) -> bool {
    let screen = screen.clone();
    move |_, cx| screen.read_with(cx, |screen, _| screen.error().is_some())
}

/// [`MACHINE`]'s session: a Gentle Shell with the Desktop extension, one
/// model, its two profiles over `get_config`, and `apply_profile`.
pub(super) fn studio(message: &Value) -> Vec<Value> {
    studio_with(true, message)
}

/// [`studio`], with or without `apply_profile`.
fn studio_with(applies: bool, message: &Value) -> Vec<Value> {
    studio_answering(applies, false, message)
}

/// [`studio_with`]; `refuses` answers `get_config` `unsupported_method`,
/// as a Shell mid-restart may for a moment.
fn studio_answering(applies: bool, refuses: bool, message: &Value) -> Vec<Value> {
    studio_full(applies, refuses, &json!([glm()]), &json!([]), message)
}

/// The session's model there: GLM 5.3.
fn glm() -> Value {
    json!({"provider": "zai", "id": "glm-5.3", "name": "GLM 5.3", "reasoning": true})
}

/// [`studio_answering`], whose agent offers `models` (signed-in providers
/// only), runs on GLM 5.3, and applies a profile with `notes`.
fn studio_full(
    applies: bool,
    refuses: bool,
    models: &Value,
    notes: &Value,
    message: &Value,
) -> Vec<Value> {
    let id = message["id"].as_str().unwrap_or_default();
    match message["type"].as_str() {
        Some("attach") => vec![relay::snapshot(
            "7",
            json!([]),
            json!({"model": glm()}),
            vec![],
        )],
        Some("request") => {
            let data = match message["command"]["type"].as_str() {
                Some("get_commands") => json!({"commands": [
                    {"name": "gentle:desktop", "description": "Handle a versioned Gentle Desktop RPC request", "source": "extension"},
                ]}),
                Some("get_available_models") => json!({"models": models}),
                Some("get_state") => json!({"model": glm()}),
                _ => json!({}),
            };
            vec![relay::response(
                "7",
                id,
                json!({"type": "response", "command": "x", "success": true, "data": data}),
            )]
        }
        Some("desktop") => on_desktop(message, &|document| {
            let mut methods = vec!["capabilities", "get_snapshot", "get_config", "set_config"];
            if applies {
                methods.push("apply_profile");
            }
            Some(
                match (
                    document["method"].as_str(),
                    document["params"]["store"].as_str(),
                ) {
                    (Some("capabilities"), _) => Ok(json!({
                        "schema": SCHEMA, "command": PROMPT_COMMAND, "widget": WIDGET_KEY,
                        "methods": methods, "events": ["config_changed"],
                    })),
                    (Some("get_snapshot"), _) => {
                        Ok(json!({"schema": SCHEMA, "sequence": 1, "state": {}}))
                    }
                    (Some("get_config"), _) if refuses => Err(
                        json!({"code": "unsupported_method", "message": "get_config is not served"}),
                    ),
                    (Some("get_config"), Some("profiles")) => Ok(json!({
                        "store": "profiles", "scope": "global", "readOnly": false, "status": "ok",
                        "revision": "r1",
                        "value": {"kind": "gentle-pi.agent_model_profiles", "version": 1, "active": "openai",
                            "profiles": {
                                "openai": {"orchestrator": {"model": "openai/gpt-6.1-sol"}},
                                "opensource": {},
                            }},
                        "layers": [{"source": "global", "status": "ok"}],
                        "writeTargets": [{"target": "global", "status": "ok", "writeRevision": "w1"}],
                    })),
                    (Some("get_config"), Some(store)) => Ok(missing_store(store)),
                    (Some("apply_profile"), _) => Ok(json!({
                        "profile": document["params"]["profile"],
                        "mode": document["params"]["mode"],
                        "status": "applied",
                        "notes": notes,
                    })),
                    _ => return None,
                },
            )
        }),
        _ => Vec::new(),
    }
}

/// The host's records for the Desktop request in `message`, answered by
/// `answer` from its document (`None`: accepted, never answered).
pub(super) fn on_desktop(
    message: &Value,
    answer: &dyn Fn(&Value) -> Option<Result<Value, Value>>,
) -> Vec<Value> {
    let id = message["id"].as_str().unwrap_or_default();
    let payload = message["payload"].as_str().unwrap();
    let tagged = relay::desktop_command(payload, TAG).unwrap();
    let document: Value = serde_json::from_str(
        tagged["message"]
            .as_str()
            .unwrap()
            .strip_prefix(&format!("{PROMPT_COMMAND} "))
            .unwrap(),
    )
    .unwrap();
    let Some(answer) = answer(&document) else {
        return vec![handled(id)];
    };
    let line = match answer {
        Ok(data) => json!({"schema": SCHEMA, "kind": "response",
            "requestId": document["requestId"], "ok": true, "data": data}),
        Err(error) => json!({"schema": SCHEMA, "kind": "response",
            "requestId": document["requestId"], "ok": false, "error": error}),
    };
    let widget = json!({"type": "extension_ui_request", "id": "w", "method": "setWidget",
        "widgetKey": WIDGET_KEY, "widgetLines": [line.to_string()]});
    let record = relay::desktop_record(widget, TAG).expect("the tab's own answer");
    vec![handled(id), relay::event("7", record)]
}

/// `store` read as missing there (no pin for `pins`), as a Shell with
/// nothing in it answers: rereads after Make default land quietly.
pub(super) fn missing_store(store: &str) -> Value {
    let scope = match store {
        "models" | "subagents" => "global+project",
        "pins" => "local+repo",
        _ => "global",
    };
    let mut data = json!({"store": store, "scope": scope, "status": "missing",
        "revision": "r0", "layers": []});
    match store {
        "models" | "subagents" | "managed_assets" => data["readOnly"] = json!(true),
        "pins" => {
            data["readOnly"] = json!(false);
            data["value"] = json!({});
            data["writeTargets"] = json!([]);
        }
        _ => {
            data["readOnly"] = json!(false);
            data["writeTargets"] =
                json!([{"target": "global", "status": "missing", "writeRevision": "w0"}]);
        }
    }
    data
}

/// The host's answer to a Desktop prompt it accepted.
fn handled(id: &str) -> Value {
    relay::response(
        "7",
        id,
        json!({"type": "response", "command": "prompt", "success": true,
            "data": {"disposition": "handled"}}),
    )
}

/// Open Profiles on `session`, as the workspace does for the shown tab.
fn profiles(session: &Entity<SessionView>, cx: &mut VisualTestContext) -> Entity<ProfilesView> {
    let models = session.read_with(cx, |session, _| {
        crate::features::profiles::session_models(session)
    });
    let session = session.clone();
    let view = cx.update(|window, cx| {
        cx.new(|cx| ProfilesView::new(std::env::temp_dir(), models, Some(session), window, cx))
    });
    cx.run_until_parked();
    view
}

/// The probe goes over the relay and answers: the tab knows its machine's
/// Gentle Shell serves its config and applies profiles, offers that
/// machine's models, and Profiles reads its stores there.
#[gpui::test]
fn a_remote_tab_reads_its_machines_profiles_over_the_relay(cx: &mut TestAppContext) {
    let (view, cx) = remote_tab(cx);
    let mut played = Played::attach(&view, cx);
    played.play(&view, cx, &studio, connected(&view));
    view.read_with(cx, |view, _| {
        assert_eq!(view.config_support(), ConfigSupport::Rpc);
        assert!(view.profile_apply_supported());
        assert_eq!(
            view.model_choices()
                .iter()
                .map(|m| (m.route_id(), m.name.as_str()))
                .collect::<Vec<_>>(),
            [("zai/glm-5.3".to_string(), "GLM 5.3")]
        );
    });

    let screen = profiles(&view, cx);
    played.play(&view, cx, &studio, listing(&screen));
    screen.read_with(cx, |screen, _| {
        assert!(screen.on_rpc());
        assert!(!screen.on_this_computers_files());
        assert_eq!(
            screen.listed(),
            (
                vec!["openai".to_string(), "opensource".to_string()],
                Some("openai")
            )
        );
    });

    // Use in this session is that machine's own apply, for its session.
    screen.update(cx, |screen, cx| screen.press_use_in_session(cx));
    played.play(&view, cx, &studio, |played, _| {
        desktop_requests(played)
            .iter()
            .any(|document| document["method"] == "apply_profile")
    });
    let applied: Vec<Value> = desktop_requests(&played)
        .into_iter()
        .filter(|document| document["method"] == "apply_profile")
        .map(|document| document["params"].clone())
        .collect();
    assert_eq!(applied, [json!({"profile": "openai", "mode": "session"})]);
    // Nothing went to the session as a model of its own.
    assert!(
        !played
            .sent
            .iter()
            .any(|message| message["command"]["type"] == "set_model")
    );
}

/// How the screen is pressed in [`pressing`].
type Press = fn(&mut ProfilesView, &mut gpui_kit::Context<ProfilesView>);

/// `press` on Profiles over `studio`'s session, whose agent offers
/// `models` and whose Shell (with `apply_profile` when `applies`) applies
/// with `notes`, until the screen says how it went; then `check` it.
fn pressing(
    applies: bool,
    models: Value,
    notes: Value,
    press: Press,
    cx: &mut TestAppContext,
    check: impl FnOnce(&ProfilesView),
) {
    let (view, cx) = remote_tab(cx);
    let mut played = Played::attach(&view, cx);
    let studio = move |message: &Value| studio_full(applies, false, &models, &notes, message);
    played.play(&view, cx, &studio, connected(&view));
    let screen = profiles(&view, cx);
    played.play(&view, cx, &studio, listing(&screen));
    screen.update(cx, press);
    played.play(&view, cx, &studio, |_, cx| {
        screen.read_with(cx, |screen, _| {
            screen.status_tone().is_some_and(|tone| tone != "info")
        })
    });
    screen.read_with(cx, |screen, _| check(screen));
}

/// Use in this session through `studio`'s `apply_profile`.
fn use_in_session_offering(
    models: Value,
    notes: Value,
    cx: &mut TestAppContext,
    check: impl FnOnce(&ProfilesView),
) {
    pressing(
        true,
        models,
        notes,
        ProfilesView::press_use_in_session,
        cx,
        check,
    );
}

/// `studio`'s agent offering GLM and openai's model.
fn signed_in_to_openai() -> Value {
    json!([
        glm(),
        {"provider": "openai", "id": "gpt-6.1-sol", "name": "GPT 6.1 Sol", "reasoning": true},
    ])
}

/// Gentle Shell's note when Pi refused openai's model for want of
/// credentials.
fn no_openai_authentication() -> Value {
    json!({"level": "warning",
        "text": "no authentication is configured for openai; this session keeps its current model."})
}

/// "openai" applies, but `studio` has no sign-in for openai (its agent
/// offers no openai model), so the session stays on GLM 5.3: the screen
/// warns, naming the machine and the provider, and offers Sign in.
#[gpui::test]
fn an_apply_whose_provider_has_no_sign_in_there_warns_and_offers_sign_in(cx: &mut TestAppContext) {
    use_in_session_offering(json!([glm()]), json!([]), cx, |screen| {
        assert_eq!(
            screen.status(),
            Some(
                "Profile \u{201c}openai\u{201d} applies to this session, but its model \
                 stays GLM 5.3: studio has no sign-in for openai."
            )
        );
        assert_eq!(screen.status_tone(), Some("warn"));
        assert!(screen.offers_sign_in());
    });
}

/// The warning replaces only the Shell's no-authentication note: its
/// other notes follow it, in order.
#[gpui::test]
fn the_warning_keeps_the_shells_other_notes(cx: &mut TestAppContext) {
    let notes = json!([
        {"level": "info", "text": "Subagent routes follow \"openai\"."},
        no_openai_authentication(),
    ]);
    use_in_session_offering(json!([glm()]), notes, cx, |screen| {
        assert_eq!(
            screen.status(),
            Some(
                "Profile \u{201c}openai\u{201d} applies to this session, but its model \
                 stays GLM 5.3: studio has no sign-in for openai. Subagent routes follow \
                 \"openai\"."
            )
        );
        assert_eq!(screen.status_tone(), Some("warn"));
        assert!(screen.offers_sign_in());
    });
}

/// Make default whose Shell says the session couldn't switch for want of
/// a sign-in: the warning says the profile is the default, not that it
/// applies to this session.
#[gpui::test]
fn make_default_without_a_sign_in_there_warns_as_the_default(cx: &mut TestAppContext) {
    let notes = json!([no_openai_authentication()]);
    pressing(
        true,
        json!([glm()]),
        notes,
        ProfilesView::press_make_default,
        cx,
        |screen| {
            assert_eq!(
                screen.status(),
                Some(
                    "Profile \u{201c}openai\u{201d} is the default, but this session's model \
                     stays GLM 5.3: studio has no sign-in for openai."
                )
            );
            assert_eq!(screen.status_tone(), Some("warn"));
            assert!(screen.offers_sign_in());
        },
    );
}

/// "openai" applies and `studio` is signed in to openai: the Shell's
/// notes stay the success they were, with no Sign in.
#[gpui::test]
fn an_apply_that_switches_the_model_stays_a_success(cx: &mut TestAppContext) {
    let notes = json!([{"level": "info", "text": "This session now runs on openai/gpt-6.1-sol."}]);
    use_in_session_offering(signed_in_to_openai(), notes, cx, |screen| {
        assert_eq!(
            screen.status(),
            Some("This session now runs on openai/gpt-6.1-sol.")
        );
        assert_eq!(screen.status_tone(), Some("good"));
        assert!(!screen.offers_sign_in());
    });
}

/// The switch a Shell without `apply_profile` gets (`set_model` from the
/// screen): its message stays, and only when openai offers none of the
/// session's models does it add why it can't switch, with Sign in.
#[gpui::test]
fn the_set_model_switch_adds_why_it_cant_switch_without_a_sign_in(cx: &mut TestAppContext) {
    let switching = "Using \"openai\" in this session. Switching this session to \
                     openai/gpt-6.1-sol.";
    pressing(
        false,
        json!([glm()]),
        json!([]),
        ProfilesView::press_use_in_session,
        cx,
        |screen| {
            let expected = format!(
                "{switching} This session can't switch to openai/gpt-6.1-sol: studio has \
                 no sign-in for openai."
            );
            assert_eq!(screen.status(), Some(expected.as_str()));
            assert_eq!(screen.status_tone(), Some("warn"));
            assert!(screen.offers_sign_in());
        },
    );
}

/// The same switch where openai is signed in: the message it always was.
#[gpui::test]
fn the_set_model_switch_stays_a_success_when_signed_in(cx: &mut TestAppContext) {
    pressing(
        false,
        signed_in_to_openai(),
        json!([]),
        ProfilesView::press_use_in_session,
        cx,
        |screen| {
            assert_eq!(
                screen.status(),
                Some(
                    "Using \"openai\" in this session. Switching this session to \
                     openai/gpt-6.1-sol."
                )
            );
            assert_eq!(screen.status_tone(), Some("good"));
            assert!(!screen.offers_sign_in());
        },
    );
}

/// The Desktop requests the tab sent, as their documents.
pub(super) fn desktop_requests(played: &Played) -> Vec<Value> {
    played
        .sent
        .iter()
        .filter(|message| message["type"] == "desktop")
        .map(|message| serde_json::from_str(message["payload"].as_str().unwrap()).unwrap())
        .collect()
}

/// A Gentle Shell there that serves its config but can't apply a profile:
/// Make default says so, naming the machine, and never writes this
/// computer's files for it.
#[gpui::test]
fn make_default_on_a_remote_shell_without_apply_names_the_machine(cx: &mut TestAppContext) {
    let (view, cx) = remote_tab(cx);
    let mut played = Played::attach(&view, cx);
    let studio = |message: &Value| studio_with(false, message);
    played.play(&view, cx, &studio, connected(&view));
    let screen = profiles(&view, cx);
    played.play(&view, cx, &studio, listing(&screen));
    screen.update(cx, |screen, cx| screen.press_make_default(cx));
    played.play(&view, cx, &studio, |_, cx| {
        screen.read_with(cx, |screen, _| screen.status().is_some())
    });
    screen.read_with(cx, |screen, _| {
        assert!(screen.on_rpc());
        assert!(!screen.on_this_computers_files());
        let status = screen.status().expect("a reason");
        assert!(status.contains(MACHINE), "{status}");
    });
}

/// Profiles on `view` says why it shows nothing, naming [`MACHINE`], and
/// never reads this computer's files instead.
fn names_the_machine(view: &Entity<SessionView>, cx: &mut VisualTestContext) {
    let screen = profiles(view, cx);
    screen.read_with(cx, |screen, _| {
        assert!(!screen.on_this_computers_files());
        let error = screen.error().expect("a reason");
        assert!(error.contains(MACHINE), "{error}");
    });
}

/// A machine whose Gentle Shell can't serve its config (no Desktop
/// extension): Profiles says so, naming the machine.
#[gpui::test]
fn profiles_of_a_remote_shell_without_desktop_name_the_machine(cx: &mut TestAppContext) {
    let (view, cx) = remote_tab(cx);
    view.update(cx, |view, _| {
        let _ = view.desktop.ready(false);
        assert_eq!(view.config_support(), ConfigSupport::Legacy);
    });
    names_the_machine(&view, cx);
}

/// A remote session that is gone: the same, never this computer's files.
#[gpui::test]
fn profiles_of_a_remote_session_that_ended_name_the_machine(cx: &mut TestAppContext) {
    let (view, cx) = remote_tab(cx);
    view.update(cx, |view, _| {
        view.backend.status = BackendStatus::Exited(None)
    });
    names_the_machine(&view, cx);
}

/// [`MACHINE`]'s Profiles, read over the relay, then refused by its Shell
/// for a moment (`unsupported_method`, as mid-restart): the screen says
/// so, naming the machine. Returns the screen and the played Shell, which
/// refuses while `refuses` is set (cleared on return).
fn refused_once<'a>(
    view: &Entity<SessionView>,
    played: &mut Played,
    refuses: &'a Cell<bool>,
    cx: &mut VisualTestContext,
) -> (Entity<ProfilesView>, impl Fn(&Value) -> Vec<Value> + 'a) {
    let studio = move |message: &Value| studio_answering(true, refuses.get(), message);
    played.play(view, cx, &studio, connected(view));
    let screen = profiles(view, cx);
    played.play(view, cx, &studio, listing(&screen));
    refuses.set(true);
    screen.update(cx, |screen, cx| screen.press_refresh(cx));
    played.play(view, cx, &studio, failed(&screen));
    screen.read_with(cx, |screen, _| {
        assert!(!screen.on_rpc());
        assert!(!screen.on_this_computers_files());
        let error = screen.error().unwrap();
        assert!(error.contains(MACHINE), "{error}");
    });
    refuses.set(false);
    (screen, studio)
}

/// A refusal is not the end: Retry (or the header's refresh) decides again
/// and reads the machine's profiles once its Shell serves them.
#[gpui::test]
fn remote_profiles_recover_on_refresh_after_a_transient_refusal(cx: &mut TestAppContext) {
    let (view, cx) = remote_tab(cx);
    let mut played = Played::attach(&view, cx);
    let refuses = Cell::new(false);
    let (screen, studio) = refused_once(&view, &mut played, &refuses, cx);
    screen.update(cx, |screen, cx| screen.press_refresh(cx));
    played.play(&view, cx, &studio, listing(&screen));
    screen.read_with(cx, |screen, _| assert!(!screen.on_this_computers_files()));
}

/// After a refusal the screen follows the tab: its connection dropping is
/// said as such (not as an old Gentle Shell), and once it is back and its
/// Shell serves the config again, the screen reads it by itself.
#[gpui::test]
fn remote_profiles_follow_the_session_back_after_it_reconnects(cx: &mut TestAppContext) {
    let (view, cx) = remote_tab(cx);
    let mut played = Played::attach(&view, cx);
    let refuses = Cell::new(false);
    let (screen, studio) = refused_once(&view, &mut played, &refuses, cx);

    view.update(cx, |view, cx| {
        view.backend.status = BackendStatus::Exited(None);
        cx.notify();
    });
    cx.run_until_parked();
    screen.read_with(cx, |screen, cx| {
        let down = language::text(cx, "profiles.error.remote_down").replace("{machine}", MACHINE);
        assert_eq!(screen.error(), Some(down.as_str()));
    });

    // Back: a fresh channel, probed again behind the session's snapshot.
    let session = played.session.clone();
    view.update(cx, |view, cx| {
        view.backend.status = BackendStatus::Ready(Link::Remote(session));
        view.desktop.reset();
        cx.notify();
    });
    played
        .session
        .deliver(&relay::snapshot("7", json!([]), json!({}), vec![]));
    played.play(&view, cx, &studio, listing(&screen));
    screen.read_with(cx, |screen, _| assert!(!screen.on_this_computers_files()));
}

/// Use in this session on a remote tab whose Shell isn't serving its
/// config says why, naming the machine, like Make default; nothing is
/// sent to the session.
#[gpui::test]
fn use_in_session_on_a_remote_tab_off_rpc_names_the_machine(cx: &mut TestAppContext) {
    let (view, cx) = remote_tab(cx);
    let mut played = Played::attach(&view, cx);
    let refuses = Cell::new(false);
    let (screen, _) = refused_once(&view, &mut played, &refuses, cx);
    screen.update(cx, |screen, cx| screen.press_use_in_session(cx));
    cx.run_until_parked();
    screen.read_with(cx, |screen, cx| {
        let why =
            language::text(cx, "profiles.error.remote_unserved").replace("{machine}", MACHINE);
        assert_eq!(screen.status(), Some(why.as_str()));
    });
    // The refresh that was refused may still be reading.
    while let Ok(message) = played.host.try_recv() {
        let payload = message["payload"].as_str().unwrap_or_default();
        assert!(payload.contains(r#""method":"get_config""#), "{message}");
    }
}

/// Export on a remote tab opens in the home folder: that machine's Gentle
/// Shell folders aren't on this computer.
#[gpui::test]
fn export_on_a_remote_tab_opens_in_the_home_folder(cx: &mut TestAppContext) {
    let (view, cx) = remote_tab(cx);
    let mut played = Played::attach(&view, cx);
    played.play(&view, cx, &studio, connected(&view));
    let screen = profiles(&view, cx);
    played.play(&view, cx, &studio, listing(&screen));
    screen.read_with(cx, |screen, _| {
        assert_eq!(screen.export_folder(), dirs::home_dir());
    });
}

const OPUS: &str = "anthropic/claude-opus-5-5";
const HAIKU: &str = "anthropic/claude-haiku-5-5";
/// A model reported with no map of its levels.
const GLM: &str = "zai/glm-5.3";
const PLAIN: &str = "local/plain";
/// A model the agent doesn't offer.
const UNKNOWN: &str = "elsewhere/any";
const UP_TO_HIGH: [&str; 5] = ["off", "minimal", "low", "medium", "high"];

/// Profiles on the profile "openai" with `routes`, over a `studio` whose
/// agent says which efforts its models take; `edit` it, press Save, and
/// answer the routes it saves.
fn saved_routes(
    routes: Value,
    cx: &mut TestAppContext,
    edit: impl FnOnce(&mut ProfilesView, &mut gpui_kit::Context<ProfilesView>),
) -> Value {
    let models = json!([
        glm(),
        {"provider": "anthropic", "id": "claude-opus-5-5", "reasoning": true,
            "thinkingLevelMap": {"off": null, "xhigh": "xhigh", "max": "max"}},
        {"provider": "anthropic", "id": "claude-haiku-5-5", "reasoning": true,
            "thinkingLevelMap": {"minimal": null, "max": null}},
        {"provider": "local", "id": "plain", "reasoning": false},
    ]);
    let studio = move |message: &Value| {
        if message["type"] != "desktop" {
            return studio_full(true, false, &models, &json!([]), message);
        }
        on_desktop(message, &|document| {
            let params = &document["params"];
            Some(Ok(match document["method"].as_str()? {
                "capabilities" => json!({
                    "schema": SCHEMA, "command": PROMPT_COMMAND, "widget": WIDGET_KEY,
                    "methods": ["capabilities", "get_snapshot", "get_config", "set_config",
                        "list_agent_definitions"],
                    "events": ["config_changed"],
                }),
                "get_snapshot" => json!({"schema": SCHEMA, "sequence": 1, "state": {}}),
                // The two review roles are always listed.
                "list_agent_definitions" => json!({
                    "agents": [], "truncated": false,
                    "problems": {"invalid": 0, "notices": 0},
                    "subagentDefaults": {"model": null, "thinking": null, "mode": "task"},
                    "defaultOrchestrator": {"status": "unset"},
                }),
                "get_config" if params["store"] == "profiles" => json!({
                    "store": "profiles", "scope": "global", "readOnly": false, "status": "ok",
                    "revision": "r1",
                    "value": {"kind": "gentle-pi.agent_model_profiles", "version": 1,
                        "active": "openai", "profiles": {"openai": routes}},
                    "layers": [{"source": "global", "status": "ok"}],
                    "writeTargets": [{"target": "global", "status": "ok", "writeRevision": "w1"}],
                }),
                "get_config" => missing_store(params["store"].as_str()?),
                _ => return None,
            }))
        })
    };
    let (view, cx) = remote_tab(cx);
    let mut played = Played::attach(&view, cx);
    played.play(&view, cx, &studio, connected(&view));
    let screen = profiles(&view, cx);
    played.play(&view, cx, &studio, listing(&screen));
    screen.update(cx, |screen, cx| {
        edit(screen, cx);
        screen.press_save(cx);
    });
    let written = |played: &Played| {
        desktop_requests(played)
            .into_iter()
            .find(|document| document["method"] == "set_config")
    };
    played.play(&view, cx, &studio, |played, _| written(played).is_some());
    written(&played).unwrap()["params"]["data"]["profiles"]["openai"].clone()
}

/// The orchestrator on Opus, one review role on Haiku and the other on a
/// model nobody knows, with no effort set.
fn mixed_routes() -> Value {
    json!({
        "orchestrator": {"model": OPUS},
        "review-refuter": {"model": HAIKU},
        "review-validator": {"model": UNKNOWN},
    })
}

/// All agents at an effort only some of their models take: each saves the
/// nearest one its model takes.
#[gpui::test]
fn all_agents_at_max_saves_what_each_model_takes(cx: &mut TestAppContext) {
    let saved = saved_routes(mixed_routes(), cx, |screen, cx| {
        screen.edit_effort("max", cx);
    });
    assert_eq!(
        saved,
        json!({
            "orchestrator": {"model": OPUS, "thinking": "max"},
            "review-refuter": {"model": HAIKU, "thinking": "high"},
            "review-validator": {"model": UNKNOWN, "thinking": "max"},
        })
    );
}

/// Each row offers what its model takes, an unknown model every effort, and
/// All agents what all of them take: a pick is saved as it was offered.
#[gpui::test]
fn the_efforts_offered_are_the_ones_the_model_takes(cx: &mut TestAppContext) {
    let every = gentle_core::profiles::THINKING_LEVELS;
    let saved = saved_routes(mixed_routes(), cx, |screen, cx| {
        assert_eq!(screen.offered_efforts(Some("orchestrator")), every[1..]);
        assert_eq!(
            screen.offered_efforts(Some("review-refuter")),
            ["off", "low", "medium", "high"]
        );
        assert_eq!(screen.offered_efforts(Some("review-validator")), every);
        assert_eq!(screen.offered_efforts(None), ["low", "medium", "high"]);
        screen.edit_effort("low", cx);
    });
    for agent in ["orchestrator", "review-refuter", "review-validator"] {
        assert_eq!(saved[agent]["thinking"], "low", "{agent}");
    }
}

/// A model of the user's Claude that the session doesn't list offers no effort,
/// and its own once the list arrives with the screen open.
#[gpui::test]
fn the_efforts_of_a_model_of_claude_arrive_with_its_list(cx: &mut TestAppContext) {
    const SONNET: &str = "claude-code/claude-sonnet-5-5";
    let (view, cx) = remote_tab(cx);
    let mut played = Played::attach(&view, cx);
    played.play(&view, cx, &studio, connected(&view));
    let screen = profiles(&view, cx);
    played.play(&view, cx, &studio, listing(&screen));
    let offered = |cx: &mut VisualTestContext| {
        screen.update(cx, |screen, cx| {
            screen.edit_model("review-refuter", SONNET, cx);
            screen.offered_efforts(Some("review-refuter"))
        })
    };
    assert!(offered(cx).is_empty());
    let model = json!({"provider": "claude-code", "id": "claude-sonnet-5-5", "reasoning": true,
        "thinkingLevelMap": {"off": null, "minimal": null, "medium": null, "max": "max"}});
    let listed = view.update(cx, |view, cx| {
        view.offer_models(vec![ModelInfo::parse(&model).unwrap()], cx);
        view.model_choices()
    });
    screen.update(cx, |screen, cx| screen.set_models(listed, cx));
    assert_eq!(offered(cx), ["low", "high", "max"]);
}

/// A model with no map of its levels takes them up to high, and one that
/// doesn't reason only `off`: changing to them brings the effort along.
#[gpui::test]
fn a_model_with_no_level_map_takes_up_to_high(cx: &mut TestAppContext) {
    let routes = json!({
        "orchestrator": {"model": OPUS, "thinking": "max"},
        "review-refuter": {"model": OPUS, "thinking": "max"},
        "review-validator": {"model": GLM, "thinking": "low"},
    });
    let saved = saved_routes(routes, cx, |screen, cx| {
        assert_eq!(screen.offered_efforts(Some("review-validator")), UP_TO_HIGH);
        screen.edit_model("orchestrator", GLM, cx);
        screen.edit_model("review-refuter", PLAIN, cx);
        assert_eq!(screen.offered_efforts(Some("review-refuter")), ["off"]);
        assert_eq!(screen.offered_efforts(None), UP_TO_HIGH);
    });
    assert_eq!(
        saved,
        json!({
            "orchestrator": {"model": GLM, "thinking": "high"},
            "review-refuter": {"model": PLAIN, "thinking": "off"},
            "review-validator": {"model": GLM, "thinking": "low"},
        })
    );
}

/// An effort saved before that its model doesn't take stays as it is until
/// that agent is edited, even when another one is saved.
#[gpui::test]
fn a_saved_effort_the_model_refuses_stays_until_edited(cx: &mut TestAppContext) {
    let routes = json!({
        "review-refuter": {"model": HAIKU, "thinking": "max"},
        "review-validator": {"model": HAIKU, "thinking": "low"},
    });
    let saved = saved_routes(routes, cx, |screen, cx| {
        assert!(!screen.has_unsaved_edits(), "opening it changes nothing");
        screen.edit_model("review-validator", OPUS, cx);
    });
    assert_eq!(
        saved,
        json!({
            "review-refuter": {"model": HAIKU, "thinking": "max"},
            "review-validator": {"model": OPUS, "thinking": "low"},
        })
    );
}

/// An orchestrator left untouched has no effort of its own, so it adds none
/// to the ones offered for all.
#[gpui::test]
fn an_untouched_orchestrator_adds_no_effort_to_all_agents(cx: &mut TestAppContext) {
    let routes = json!({
        "review-refuter": {"model": HAIKU},
        "review-validator": {"model": HAIKU},
    });
    let saved = saved_routes(routes, cx, |screen, cx| {
        assert_eq!(
            screen.offered_efforts(None),
            ["off", "low", "medium", "high"]
        );
        screen.edit_effort("high", cx);
    });
    assert_eq!(
        saved,
        json!({
            "review-refuter": {"model": HAIKU, "thinking": "high"},
            "review-validator": {"model": HAIKU, "thinking": "high"},
        })
    );
}
