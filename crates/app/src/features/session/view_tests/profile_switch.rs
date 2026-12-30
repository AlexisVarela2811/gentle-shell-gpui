//! The composer's profile chip and its quick switch, on a session whose
//! Gentle Shell answers over the relay. What the chip says and the list's
//! order are tested in `state` and in `gentle_core::profiles`.

use std::cell::RefCell;
use std::rc::Rc;

use gentle_core::input_style::InputStyle;
use gpui_kit::{AppContext as _, Entity, Focusable as _, TestAppContext, VisualTestContext};
use serde_json::{Value, json};

use super::super::state::desktop::config::RoutedProfile;
use super::super::{SessionEvent, SessionView};
use super::remote_profiles::{
    MACHINE, Played, connected, desktop_requests, missing_store, on_desktop, studio,
};
use super::{SizedSession, click, drawn};
use crate::features::profiles::ProfilesView;

pub(in crate::features) type Apply = fn(&Value) -> Result<Value, Value>;

/// A Gentle Shell whose session uses `profile`, held as `kind`.
pub(in crate::features) struct Shell {
    pub(in crate::features) binding: RefCell<(&'static str, &'static str)>,
    /// How it answers `apply_profile`; without it, it doesn't offer it.
    apply: Option<Apply>,
    /// Whether it reads and writes the profiles, as Gentle Shell does and
    /// Claude and Antigravity don't.
    stores: bool,
}

impl Shell {
    pub(in crate::features) fn applying(apply: Apply) -> Self {
        Self {
            binding: RefCell::new(("inherited", "daily")),
            apply: Some(apply),
            stores: true,
        }
    }

    pub(in crate::features) fn answer(&self, message: &Value) -> Vec<Value> {
        if message["type"] != "desktop" {
            return studio(message);
        }
        on_desktop(message, &|document| {
            let mut methods = vec![
                "capabilities",
                "get_snapshot",
                "get_profile_binding",
                "get_permission_mode",
            ];
            if self.stores {
                methods.extend(["get_config", "set_config"]);
            }
            if self.apply.is_some() {
                methods.push("apply_profile");
            }
            let params = &document["params"];
            Some(match document["method"].as_str()? {
                "capabilities" => Ok(json!({
                    "schema": pi_rpc::desktop_rpc::SCHEMA,
                    "command": pi_rpc::desktop_rpc::PROMPT_COMMAND,
                    "widget": pi_rpc::desktop_rpc::WIDGET_KEY,
                    "methods": methods, "events": ["config_changed"],
                })),
                "get_snapshot" => Ok(json!({
                    "schema": pi_rpc::desktop_rpc::SCHEMA, "sequence": 1, "state": {},
                })),
                // The session's own, which isn't the default.
                "get_permission_mode" => Ok(json!({"mode": "yolo", "default_mode": "normal"})),
                "get_profile_binding" => {
                    let (kind, profile) = *self.binding.borrow();
                    Ok(json!({"kind": kind, "profile": profile, "origin": "global"}))
                }
                "get_config" if params["store"] == "profiles" => Ok(json!({
                    "store": "profiles", "scope": "global", "readOnly": false, "status": "ok",
                    "revision": "r1",
                    "value": {"kind": "gentle-pi.agent_model_profiles", "version": 1,
                        "active": "daily",
                        "profiles": {
                            "steady": {"orchestrator": {"model": "zai/glm-5.3", "thinking": "high"}},
                            "daily": {"orchestrator": {"model": "zai/glm-5.3"}},
                            "quick": {"orchestrator": {"model": "zai/glm-5.3", "thinking": "low"}},
                        }},
                    "layers": [{"source": "global", "status": "ok"}],
                    "writeTargets": [{"target": "global", "status": "ok", "writeRevision": "w1"}],
                })),
                "get_config" => Ok(missing_store(params["store"].as_str()?)),
                "apply_profile" => (self.apply?)(params),
                _ => return None,
            })
        })
    }
}

pub(in crate::features) fn applied(params: &Value) -> Result<Value, Value> {
    Ok(json!({"profile": params["profile"], "mode": params["mode"],
        "status": "applied", "notes": []}))
}

type Shown = Rc<RefCell<Vec<Entity<ProfilesView>>>>;

/// A tab of [`MACHINE`] connected to `shell`, its chip drawn, and the
/// library screens it asks its window for.
fn tab<'a>(
    shell: &Shell,
    cx: &'a mut TestAppContext,
) -> (
    Entity<SessionView>,
    Played,
    Shown,
    &'a mut VisualTestContext,
) {
    cx.update(|cx| {
        gpui_kit::init(cx);
        cx.set_reduce_motion(true);
    });
    let mut built = None;
    let (_, cx) = cx.add_window_view(|window, cx| {
        let tab = cx.new(|cx| {
            let at = crate::features::remote::SessionRef {
                machine: "ssh://me@studio".into(),
                machine_name: MACHINE.into(),
                session: "7".into(),
                title: "agent".into(),
            };
            let mut view = SessionView::new_remote(std::env::temp_dir(), at, window, cx);
            view.backend.started = true;
            view
        });
        built = Some(tab.clone());
        gpui_kit::base::Root::new(tab, window, cx)
    });
    let view = built.unwrap();
    let mut played = Played::attach(&view, cx);
    let answer = |message: &Value| shell.answer(message);
    if shell.stores {
        played.play(&view, cx, &answer, connected(&view));
    }
    let seen = view.clone();
    played.play(&view, cx, &answer, move |_, cx| {
        seen.read_with(cx, |view, _| view.desktop.routed_profile().is_some())
    });
    let shown = Shown::default();
    let asked = shown.clone();
    cx.update(|_, cx| {
        cx.subscribe(&view, move |_, event: &SessionEvent, _| {
            if let SessionEvent::ShowProfiles(screen) = event {
                asked.borrow_mut().push(screen.clone());
            }
        })
        .detach();
    });
    (view, played, shown, cx)
}

/// Open the switch from its chip and wait for its list.
fn open(
    view: &Entity<SessionView>,
    played: &mut Played,
    shell: &Shell,
    cx: &mut VisualTestContext,
) {
    click(cx, "profile-chip");
    let before = played.sent.len();
    played.play(
        view,
        cx,
        &|message: &Value| shell.answer(message),
        |played, _| {
            // The six stores, answered in order.
            asked(&played.sent[before..], "get_config") == 6
        },
    );
    assert!(drawn(cx, "profile-switch"));
}

/// How many `method` requests are in `sent`.
pub(in crate::features) fn asked(sent: &[Value], method: &str) -> usize {
    sent.iter()
        .filter(|message| message["type"] == "desktop")
        .filter(|message| {
            let document: Value =
                serde_json::from_str(message["payload"].as_str().unwrap()).unwrap();
            document["method"] == method
        })
        .count()
}

pub(in crate::features) fn applies(played: &Played) -> Vec<Value> {
    desktop_requests(played)
        .into_iter()
        .filter(|document| document["method"] == "apply_profile")
        .map(|document| document["params"].clone())
        .collect()
}

/// What the switch says under its list.
pub(in crate::features) fn status(cx: &mut VisualTestContext) -> Option<String> {
    cx.simulate_accessibility_activation();
    cx.run_until_parked();
    let tree = cx.update(|window, _| window.debug_a11y_tree_json())?;
    let tree: Value = serde_json::from_str(&tree).unwrap();
    let mut nodes = vec![&tree];
    while let Some(node) = nodes.pop() {
        if node["aria"]["role"] == "Status" {
            return node["aria"]["label"].as_str().map(str::to_owned);
        }
        match node {
            Value::Array(items) => nodes.extend(items),
            Value::Object(items) => nodes.extend(items.values()),
            _ => {}
        }
    }
    None
}

fn is_open(view: &Entity<SessionView>, cx: &mut VisualTestContext) -> bool {
    cx.run_until_parked();
    view.read_with(cx, |view, _| view.live.profile_picker)
}

fn typing(view: &Entity<SessionView>, cx: &mut VisualTestContext) -> bool {
    let view = view.clone();
    cx.update(|window, cx| {
        view.read(cx)
            .composer
            .read(cx)
            .focus_handle(cx)
            .is_focused(window)
    })
}

#[gpui::test]
fn typing_and_enter_use_the_profile_found_in_this_session(cx: &mut TestAppContext) {
    let shell = Shell::applying(applied);
    let (view, mut played, shown, cx) = tab(&shell, cx);
    assert!(drawn(cx, "profile-chip-inherited"));
    open(&view, &mut played, &shell, cx);

    let read = asked(&played.sent, "get_config");
    cx.simulate_input("low");
    cx.run_until_parked();
    *shell.binding.borrow_mut() = ("explicit", "quick");
    cx.simulate_keystrokes("enter");
    let done = view.clone();
    played.play(
        &view,
        cx,
        &|message: &Value| shell.answer(message),
        |_, cx| {
            done.read_with(cx, |view, _| {
                view.desktop.routed_profile() == Some(RoutedProfile::Chosen("quick"))
            })
        },
    );
    assert_eq!(
        applies(&played),
        [json!({"profile": "quick", "mode": "session"})]
    );
    assert_eq!(asked(&played.sent, "get_config"), read, "read once");
    assert!(!is_open(&view, cx));
    assert!(typing(&view, cx));
    assert!(drawn(cx, "profile-chip"));
    assert!(!drawn(cx, "profile-chip-inherited"));
    assert!(shown.borrow().is_empty());
}

#[gpui::test]
fn arrows_start_at_the_sessions_profile_and_wrap(cx: &mut TestAppContext) {
    let shell = Shell::applying(applied);
    let (view, mut played, _, cx) = tab(&shell, cx);
    // In use first, then the store's order: daily, steady, quick.
    for (keys, profile) in [
        ("enter", "daily"),
        ("down enter", "steady"),
        ("up enter", "quick"),
    ] {
        open(&view, &mut played, &shell, cx);
        let before = applies(&played).len();
        cx.simulate_keystrokes(keys);
        played.play(
            &view,
            cx,
            &|message: &Value| shell.answer(message),
            |played, _| applies(played).len() > before,
        );
        assert_eq!(applies(&played)[before]["profile"], profile);
        assert!(!is_open(&view, cx));
    }
}

#[gpui::test]
fn escape_closes_it_and_gives_the_keyboard_back(cx: &mut TestAppContext) {
    let shell = Shell::applying(applied);
    let (view, mut played, _, cx) = tab(&shell, cx);
    open(&view, &mut played, &shell, cx);
    assert!(!typing(&view, cx));
    cx.simulate_keystrokes("escape");
    assert!(!is_open(&view, cx));
    assert_eq!(
        view.read_with(cx, |view, _| view.escape_marks()),
        (true, true),
        "held until it comes up"
    );
    assert!(typing(&view, cx));
    assert!(!drawn(cx, "profile-switch"));
    assert!(applies(&played).is_empty());

    // Something else took the keyboard: it closes and leaves it there.
    cx.update(|window, _| window.activate_window());
    open(&view, &mut played, &shell, cx);
    let elsewhere = cx.update(|window, cx| {
        let handle = cx.focus_handle();
        handle.focus(window, cx);
        handle
    });
    cx.update(|window, cx| {
        let _ = window.draw(cx);
    });
    assert!(!is_open(&view, cx));
    cx.update(|window, _| assert!(elsewhere.is_focused(window)));
}

#[gpui::test]
fn a_refusal_stays_in_the_list_and_says_why(cx: &mut TestAppContext) {
    let shell = Shell::applying(|_| {
        Err(json!({"code": "profile_apply_busy", "message": "another apply is running"}))
    });
    let (view, mut played, shown, cx) = tab(&shell, cx);
    open(&view, &mut played, &shell, cx);
    cx.simulate_keystrokes("down enter");
    played.play(
        &view,
        cx,
        &|message: &Value| shell.answer(message),
        // It also says that it applies, before the refusal comes.
        |_, cx| status(cx).is_some_and(|said| said.contains("was not applied")),
    );
    cx.run_until_parked();
    assert_eq!(applies(&played).len(), 1, "never retried");
    assert!(is_open(&view, cx));
    assert!(shown.borrow().is_empty());
}

#[gpui::test]
fn a_confirmation_opens_the_library_on_that_profile(cx: &mut TestAppContext) {
    let shell = Shell::applying(|params| {
        Ok(json!({"profile": params["profile"], "mode": params["mode"],
            "status": "confirmation_required",
            "confirmation": {"title": "Apply?", "message": "It changes things.", "token": "t1"}}))
    });
    let (view, mut played, shown, cx) = tab(&shell, cx);
    open(&view, &mut played, &shell, cx);
    cx.simulate_keystrokes("down enter");
    let asked = shown.clone();
    played.play(
        &view,
        cx,
        &|message: &Value| shell.answer(message),
        move |_, _| !asked.borrow().is_empty(),
    );
    assert!(!is_open(&view, cx));
    shown.borrow()[0].read_with(cx, |screen, _| {
        assert_eq!(screen.listed().1, Some("steady"));
        assert!(screen.asks_to_confirm(), "Gentle Shell's own dialog");
    });
    assert_eq!(applies(&played).len(), 1, "nothing is confirmed for them");
}

/// Edits the library left unsaved: applying never saves nor drops them.
#[gpui::test]
fn unsaved_edits_open_the_library_instead_of_applying(cx: &mut TestAppContext) {
    let shell = Shell::applying(applied);
    let (view, mut played, shown, cx) = tab(&shell, cx);
    open(&view, &mut played, &shell, cx);
    click(cx, "profile-switch-edit");
    assert!(!is_open(&view, cx));
    let screen = shown.borrow_mut().pop().expect("Edit profile opens it");
    screen.update(cx, |screen, cx| {
        assert_eq!(screen.listed().1, Some("daily"));
        screen.edit_effort("low", cx);
    });
    // The library goes without asking.
    drop(screen);
    cx.run_until_parked();

    // Another profile applies, and the edits wait.
    open(&view, &mut played, &shell, cx);
    cx.simulate_keystrokes("down enter");
    played.play(
        &view,
        cx,
        &|message: &Value| shell.answer(message),
        |played, _| applies(played).len() == 1,
    );
    assert!(!is_open(&view, cx));
    cx.update(|window, cx| {
        let _ = window.draw(cx);
    });

    open(&view, &mut played, &shell, cx);
    cx.simulate_keystrokes("enter");
    assert!(!is_open(&view, cx));
    assert_eq!(applies(&played).len(), 1);
    let screen = shown.borrow_mut().pop().expect("the library shows them");
    screen.read_with(cx, |screen, _| {
        assert_eq!(screen.listed().1, Some("daily"));
        assert!(screen.has_unsaved_edits());
    });
    assert_eq!(asked(&played.sent, "set_config"), 0);
}

#[gpui::test]
fn all_profiles_opens_the_library_with_what_was_read(cx: &mut TestAppContext) {
    let shell = Shell::applying(applied);
    let (view, mut played, shown, cx) = tab(&shell, cx);
    open(&view, &mut played, &shell, cx);
    let read = asked(&played.sent, "get_config");
    click(cx, "profile-switch-all");
    assert!(!is_open(&view, cx));
    shown.borrow()[0].read_with(cx, |screen, _| assert_eq!(screen.listed().0.len(), 3));
    assert_eq!(asked(&played.sent, "get_config"), read);
}

/// A Gentle Shell without `apply_profile`: the same switch the library
/// makes there.
#[gpui::test]
fn an_older_shell_switches_the_sessions_model(cx: &mut TestAppContext) {
    let shell = Shell {
        binding: RefCell::new(("inherited", "daily")),
        apply: None,
        stores: true,
    };
    let (view, mut played, _, cx) = tab(&shell, cx);
    open(&view, &mut played, &shell, cx);
    cx.simulate_keystrokes("down enter");
    let sent = |played: &Played, kind: &str| {
        played
            .sent
            .iter()
            .find(|message| message["command"]["type"] == kind)
            .map(|message| message["command"].clone())
    };
    played.play(
        &view,
        cx,
        &|message: &Value| shell.answer(message),
        |played, _| sent(played, "set_thinking_level").is_some(),
    );
    let model = sent(&played, "set_model").unwrap();
    assert_eq!(
        (&model["provider"], &model["modelId"]),
        (&json!("zai"), &json!("glm-5.3"))
    );
    assert_eq!(
        sent(&played, "set_thinking_level").unwrap()["level"],
        "high"
    );
    assert!(!is_open(&view, cx));
}

/// In every input style the profile yields before the model: its name
/// shortens, then only its icon stays, and a tiny pane leaves it out.
#[gpui::test]
fn the_chip_yields_first_as_the_pane_narrows(cx: &mut TestAppContext) {
    cx.update(|cx| {
        gpui_kit::init(cx);
        cx.set_reduce_motion(true);
    });
    let (root, cx) = cx.add_window_view(|window, cx| {
        let session = cx.new(|cx| {
            let mut view = SessionView::new(std::env::temp_dir(), None, window, cx, false);
            view.backend.started = true;
            view.usage.context_test_ready = true;
            view.usage.context_stats_received = true;
            view.models.current = super::super::state::ModelInfo::parse(&json!({
                "id": "m", "provider": "zai", "name": "A model with a rather long name",
                "reasoning": true,
            }));
            view
        });
        SizedSession {
            session,
            width: 700.,
        }
    });
    let long = "a-profile-with-a-name-long-enough-to-need-all-the-room-there-is-and-more";
    let show = |width: f32, profile: Option<&str>, cx: &mut VisualTestContext| {
        root.update(cx, |root, cx| {
            root.width = width;
            root.session.update(cx, |view, cx| {
                view.pane_width.set(width);
                view.desktop.set_session_profile(profile.map(Into::into));
                cx.notify();
            });
            cx.notify();
        });
        cx.run_until_parked();
    };
    for style in InputStyle::ALL {
        cx.update(|_, cx| super::super::input_style::set_test_style(style, cx));
        show(560., None, cx);
        assert!(!drawn(cx, "profile-chip"), "{style:?}: no profile, no chip");
        let model = cx.debug_bounds("model-chip").unwrap().size.width;

        show(560., Some(long), cx);
        assert!(drawn(cx, "profile-chip-name"), "{style:?}");
        assert_eq!(
            cx.debug_bounds("model-chip").unwrap().size.width,
            model,
            "{style:?}: the model keeps its room"
        );
        let ring = cx.debug_bounds("context-ring").unwrap();
        assert!(f32::from(ring.right()) <= 560., "{style:?}: {ring:?}");

        show(500., Some(long), cx);
        assert!(drawn(cx, "profile-chip"), "{style:?}");
        assert!(!drawn(cx, "profile-chip-name"), "{style:?}: its icon stays");

        show(400., Some(long), cx);
        assert!(!drawn(cx, "profile-chip"), "{style:?}: gone when tiny");
    }
}

/// S14, L113: the permissions shown are the session's, asked again when
/// another agent goes on with it; the default is no change to come.
#[gpui::test]
fn the_permissions_shown_are_the_sessions(cx: &mut TestAppContext) {
    use gentle_core::gentle_state::PermissionMode;
    use pi_rpc::remote::relay;
    let shell = Shell::applying(applied);
    let (view, mut played, _, cx) = tab(&shell, cx);
    let answer = |message: &Value| shell.answer(message);
    let seen = view.clone();
    played.play(&view, cx, &answer, move |_, cx| {
        seen.read_with(cx, |view, _| view.mode == Some(PermissionMode::Yolo))
    });
    assert_eq!(
        view.read_with(cx, |view, _| view.mode_to_be()),
        Some(PermissionMode::Yolo)
    );
    let state = json!({"isStreaming": false});
    // One too slow for a snapshot comes without it.
    for comes in [
        relay::snapshot("7", json!([]), state, Vec::new()),
        relay::agent_replaced("7"),
    ] {
        view.update(cx, |view, _| view.mode = Some(PermissionMode::Normal));
        played.session.deliver(&comes);
        let seen = view.clone();
        played.play(&view, cx, &answer, move |_, cx| {
            seen.read_with(cx, |view, _| view.mode == Some(PermissionMode::Yolo))
        });
    }
    // A Shell that doesn't say it restarts into its default.
    view.update(cx, |view, _| {
        view.permission = Default::default();
        assert_eq!(view.mode_to_be(), Some(PermissionMode::Normal));
    });
}

/// S14: the model the session goes on with is said beside the one it has, and
/// the rest of the row stays inside at every width and interface size.
#[gpui::test]
fn the_model_that_waits_fits_in_every_pane(cx: &mut TestAppContext) {
    use super::sleep::{KEY, listed};
    use crate::features::remote;
    use pi_rpc::remote::relay;

    let name = "A model with a rather long name";
    let (view, _played, cx) = super::sleep::tab(vec![listed(false)], cx);
    let mut list = relay::sessions(&[listed(false)]);
    list["sessions"][0]["nextModel"] = "claude-code/another-model-with-a-long-name".into();
    cx.update(|_, cx| remote::hear(KEY, &list, cx));
    view.update(cx, |view, _| {
        let model = json!({"id": "m", "provider": "zai", "name": name, "reasoning": true});
        view.models.current = super::super::state::ModelInfo::parse(&model);
        view.usage.context_test_ready = true;
        view.usage.context_stats_received = true;
    });
    for (scale, width) in [0.8, 1., 1.5]
        .into_iter()
        .flat_map(|scale| [360., 500., 560., 900.].map(|width| (scale, width)))
    {
        cx.simulate_resize(gpui_kit::size(gpui_kit::px(width), gpui_kit::px(700.)));
        cx.update(|window, _| window.set_rem_size(gpui_kit::px(16. * scale)));
        for style in InputStyle::ALL {
            cx.update(|_, cx| super::super::input_style::set_test_style(style, cx));
            view.update(cx, |view, cx| {
                view.pane_width.set(width);
                cx.notify();
            });
            cx.run_until_parked();
            let at = format!("{style:?} {width} px at {scale}");
            let model = cx.debug_bounds("model-chip").expect(&at);
            let ring = cx.debug_bounds("context-ring").expect(&at);
            assert!(f32::from(model.size.width) > 20., "{at}: {model:?}");
            assert!(
                model.right() <= ring.left()
                    || model.bottom() <= ring.top()
                    || ring.bottom() <= model.top()
                    || ring.right() <= model.left(),
                "{at}"
            );
            assert!(f32::from(ring.right()) <= width, "{at}: {ring:?}");
        }
    }
}

/// S15: a session that Claude or Antigravity runs takes a profile too, though
/// it keeps none, and its notes are shown.
#[gpui::test]
fn a_session_without_the_stores_takes_a_profile(cx: &mut TestAppContext) {
    let shell = Shell {
        stores: false,
        ..Shell::applying(|params| {
            let note = "This session goes on with openai/gpt once its work ends.";
            Ok(json!({"profile": params["profile"], "mode": params["mode"],
                "status": "applied", "notes": [{"level": "info", "text": note}]}))
        })
    };
    let (view, mut played, _, cx) = tab(&shell, cx);
    // Its chip says the profile, whatever runs it.
    view.update(cx, |view, _| {
        view.run_by(Some(pi_rpc::remote::relay::Agent::Claude));
        // Signed in to the provider of the profile's orchestrator.
        let opus = json!({"provider": "anthropic", "id": "claude-opus-5-5"});
        let opus = super::super::state::ModelInfo::parse(&opus).unwrap();
        view.models.available.push(opus);
    });
    assert!(view.read_with(cx, |view, cx| view.profile_words(cx).is_some()));
    let screen = cx.update(|window, cx| {
        let session = view.clone();
        cx.new(|cx| ProfilesView::on_files(session, window, cx))
    });
    screen.update(cx, |screen, cx| screen.press_use_in_session(cx));
    let seen = screen.clone();
    let answer = |message: &Value| shell.answer(message);
    played.play(&view, cx, &answer, move |played, cx| {
        applies(played).len() == 1
            && seen.read_with(cx, |screen, _| screen.status_tone() == Some("good"))
    });
    assert_eq!(
        applies(&played),
        [json!({"profile": "daily", "mode": "session"})]
    );
    let said = screen.read_with(cx, |screen, _| screen.status().unwrap().to_string());
    assert!(said.contains("goes on with openai/gpt"), "{said}");
}
