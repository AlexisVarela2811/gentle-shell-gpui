//! Claude's and Antigravity's own sign-ins in Configuration: Setup's provider
//! check and Models › Sign-ins, from what the active tab's server says.

use std::sync::Arc;

use gentle_core::backend::Backend;
use gpui_kit::{AppContext as _, Entity, TestAppContext, VisualTestContext};
use pi_rpc::desktop_rpc::{AuthStatus, AuthType, PersonaMode, ProviderAuth};
use pi_rpc::remote::relay::Agent;
use serde_json::{Value, json};

use super::super::{SettingsView, navigation::SettingsPage};
use super::ClaudeAuth;
use crate::features::onboarding::Probe;
use crate::features::session::SessionView;
use crate::features::setup::{Check, CheckId, Fix, Need, Status, Words, run_checks};
use crate::features::workspace::{isolate_test_homes, settings_capture_window};

const CLAUDE: &str = "Anthropic · subscription";
const GEMINI: &str = "Gemini · subscription";

/// What a computer with Antigravity's program says, Claude signed in or not.
fn look(claude: bool) -> Probe {
    let (status, fix) = match claude {
        true => (Status::Ok(CLAUDE.into()), Fix::None),
        false => (Status::Missing("not checked".into()), Fix::SignIn),
    };
    Probe {
        platform: "test".into(),
        first_run: false,
        checks: vec![Check {
            id: CheckId::Provider,
            title: "setup.check.provider.title",
            summary: "setup.check.provider.summary",
            need: Need::Required,
            status,
            fix,
            subscriptions: claude
                .then(|| Agent::Claude.provider().into())
                .into_iter()
                .collect(),
            unchecked: Some("not checked".into()),
        }],
    }
}

/// Configuration open for a tab on `backend` whose server answered `models`.
fn open(
    claude: bool,
    backend: Backend,
    models: Value,
    cx: &mut TestAppContext,
) -> (Entity<SettingsView>, VisualTestContext) {
    let (settings, mut cx) = settings_capture_window(cx);
    cx.update(|window, cx| {
        crate::shared::language::use_for_test("en", cx);
        let session = cx.new(|cx| SessionView::new(std::env::temp_dir(), None, window, cx, false));
        session.update(cx, |session, _| {
            session.set_fork_backend(backend);
            session.models_for_test(&models);
        });
        settings.update(cx, |this, cx| {
            this.session = Some(session);
            this.setup.update(cx, |setup, cx| {
                setup.test_probe = Some(Arc::new(move || look(claude)));
                setup.check_again(cx);
            });
            this.session_changed(cx);
        });
    });
    cx.run_until_parked();
    (settings, cx)
}

fn sign_ins(settings: &Entity<SettingsView>, cx: &VisualTestContext) -> String {
    settings.read_with(cx, |s, cx| {
        s.sign_ins_text(s.snapshot.as_ref().unwrap(), cx)
    })
}

fn needs_sign_in(settings: &Entity<SettingsView>, cx: &VisualTestContext) -> bool {
    settings.read_with(cx, |s, cx| s.setup.read(cx).needs_sign_in())
}

fn with_gemini() -> Value {
    json!({"models": [{"provider": "antigravity", "id": "pro", "name": "Pro"}]})
}

/// S1, S2: each one signed in is a sign-in and passes the check, with the
/// files' read and with `get_auth_status`, which lists none of them.
#[gpui::test]
fn subscriptions_are_sign_ins(cx: &mut TestAppContext) {
    if isolate_test_homes(
        "features::settings::sign_ins::subscription_tests::subscriptions_are_sign_ins",
    ) {
        return;
    }
    let (settings, mut cx) = open(true, Backend::Local, with_gemini(), cx);
    assert!(!needs_sign_in(&settings, &cx));
    assert_eq!(sign_ins(&settings, &cx), format!("{CLAUDE}, {GEMINI}"));
    settings.update(&mut cx, |s, _| {
        s.snapshot.as_mut().unwrap().sign_ins = vec![("groq".into(), "api_key".into())];
    });
    let beside = format!("groq (api_key), {CLAUDE}, {GEMINI}");
    assert_eq!(sign_ins(&settings, &cx), beside);
    for (provider, says) in [
        (None, format!("{CLAUDE}, {GEMINI}")),
        (Some("groq"), beside),
    ] {
        settings.update(&mut cx, |s, cx| {
            let providers = provider.map(|id| ProviderAuth {
                provider: id.into(),
                display_name: id.into(),
                configured: true,
                kind: Some(AuthType::ApiKey),
                source: None,
            });
            s.sign_ins.status = Some(AuthStatus {
                providers: providers.into_iter().collect(),
                truncated: false,
            });
            s.adopt_shell(cx);
        });
        assert_eq!(sign_ins(&settings, &cx), says);
        assert!(!needs_sign_in(&settings, &cx));
    }
}

/// S1: Antigravity alone passes the check, as Claude alone does; one signed
/// out, or that nobody could ask, isn't a sign-in.
#[gpui::test]
fn only_a_known_sign_in_counts(cx: &mut TestAppContext) {
    if isolate_test_homes(
        "features::settings::sign_ins::subscription_tests::only_a_known_sign_in_counts",
    ) {
        return;
    }
    let refused = |sign_in: bool| {
        json!({"models": [], "unavailable": [
            {"provider": "antigravity", "why": "no", "signIn": sign_in}]})
    };
    for (models, says) in [
        (with_gemini(), GEMINI),
        (refused(true), "none"),
        (refused(false), "none"),
        (json!({"models": [], "loading": true}), "none"),
    ] {
        let (settings, cx) = open(false, Backend::Local, models, cx);
        assert_eq!(sign_ins(&settings, &cx), says);
        assert_eq!(needs_sign_in(&settings, &cx), says == "none");
    }
}

/// S2: a tab whose agents run elsewhere doesn't show this computer's.
#[gpui::test]
fn a_tab_elsewhere_has_none_of_this_computer(cx: &mut TestAppContext) {
    if isolate_test_homes(
        "features::settings::sign_ins::subscription_tests::a_tab_elsewhere_has_none_of_this_computer",
    ) {
        return;
    }
    let wsl = Backend::Wsl {
        distro: "Ubuntu".into(),
    };
    let command = Backend::Command {
        prefix: vec!["docker".into()],
    };
    for backend in [wsl, command] {
        let (settings, mut cx) = open(true, backend, with_gemini(), cx);
        assert_eq!(sign_ins(&settings, &cx), "none");
        settings.update(&mut cx, |s, _| {
            s.snapshot.as_mut().unwrap().sign_ins = vec![("groq".into(), "api_key".into())];
        });
        assert_eq!(sign_ins(&settings, &cx), "groq (api_key)");
    }
}

fn refused(provider: &str) -> Value {
    json!({"models": [], "unavailable": [{"provider": provider, "why": "no", "signIn": true}]})
}

/// Signing out of Antigravity undoes its sign-in only, whatever Setup found.
#[gpui::test]
fn signing_out_of_antigravity_is_seen(cx: &mut TestAppContext) {
    if isolate_test_homes(
        "features::settings::sign_ins::subscription_tests::signing_out_of_antigravity_is_seen",
    ) {
        return;
    }
    for (claude, says) in [(false, "none"), (true, CLAUDE)] {
        let (settings, mut cx) = open(claude, Backend::Local, with_gemini(), cx);
        assert!(!needs_sign_in(&settings, &cx));
        settings.update(&mut cx, |s, cx| {
            let session = s.session.clone().unwrap();
            session.update(cx, |session, _| {
                session.models_for_test(&refused("antigravity"));
            });
            s.session_changed(cx);
        });
        assert_eq!(sign_ins(&settings, &cx), says);
        assert_eq!(needs_sign_in(&settings, &cx), !claude);
    }
}

/// The tab knows better than Setup's last look that nobody is signed in.
#[gpui::test]
fn a_tab_that_says_no_wins_over_setup(cx: &mut TestAppContext) {
    if isolate_test_homes(
        "features::settings::sign_ins::subscription_tests::a_tab_that_says_no_wins_over_setup",
    ) {
        return;
    }
    let (settings, cx) = open(true, Backend::Local, refused("claude-code"), cx);
    assert_eq!(sign_ins(&settings, &cx), "none");
}

/// Has the tab be Claude's own, which can't say whether somebody is signed in,
/// on a computer where `claude` says yes.
fn claudes_own_tab(settings: &Entity<SettingsView>, cx: &mut VisualTestContext) {
    use std::os::unix::fs::PermissionsExt as _;

    // The isolated PATH is this folder.
    let claude = std::env::temp_dir().join("claude");
    std::fs::write(&claude, "#!/bin/sh\necho '{\"loggedIn\": true}'\n").unwrap();
    std::fs::set_permissions(&claude, std::fs::Permissions::from_mode(0o700)).unwrap();
    settings.update(cx, |s, cx| {
        let session = s.session.clone().unwrap();
        session.update(cx, |session, _| session.run_by(Some(Agent::Claude)));
    });
}

/// What Setup found is still known after choosing another language.
#[gpui::test]
fn another_language_keeps_the_subscriptions(cx: &mut TestAppContext) {
    if isolate_test_homes(
        "features::settings::sign_ins::subscription_tests::another_language_keeps_the_subscriptions",
    ) {
        return;
    }
    let (settings, mut cx) = open(false, Backend::Local, json!({"models": []}), cx);
    claudes_own_tab(&settings, &mut cx);
    settings.update(&mut cx, |s, cx| {
        let words = Words::read(cx);
        s.setup.update(cx, |setup, cx| {
            setup.test_probe = Some(Arc::new(move || Probe {
                platform: "test".into(),
                first_run: false,
                checks: run_checks(&words),
            }));
            setup.check_again(cx);
        });
    });
    cx.run_until_parked();
    assert_eq!(sign_ins(&settings, &cx), CLAUDE);
    cx.update(|_, cx| crate::shared::language::use_for_test("es", cx));
    assert_eq!(sign_ins(&settings, &cx), "Anthropic · suscripción");
}

/// Claude's own tab runs on this computer also when Gentle Shell's agents, and
/// Setup's look, are elsewhere.
#[gpui::test]
fn claudes_tab_has_its_sign_in_with_the_agents_elsewhere(cx: &mut TestAppContext) {
    if isolate_test_homes(
        "features::settings::sign_ins::subscription_tests::claudes_tab_has_its_sign_in_with_the_agents_elsewhere",
    ) {
        return;
    }
    crate::features::backend::save(&Backend::Command {
        prefix: vec!["docker".into()],
    })
    .unwrap();
    let (settings, mut cx) = open(false, Backend::Local, json!({"models": []}), cx);
    claudes_own_tab(&settings, &mut cx);
    settings.update(&mut cx, |s, cx| {
        s.reload(cx);
        s.page_opened(SettingsPage::ModelsProviders, cx);
    });
    cx.run_until_parked();
    assert_eq!(sign_ins(&settings, &cx), CLAUDE);
}

/// `claude` saying that nobody is signed in is newer than Setup's last look.
#[gpui::test]
fn claude_saying_no_wins_over_setup(cx: &mut TestAppContext) {
    if isolate_test_homes(
        "features::settings::sign_ins::subscription_tests::claude_saying_no_wins_over_setup",
    ) {
        return;
    }
    let (settings, mut cx) = open(true, Backend::Local, json!({"models": []}), cx);
    claudes_own_tab(&settings, &mut cx);
    for (said, says) in [
        (ClaudeAuth::NoAnswer, CLAUDE),
        (ClaudeAuth::NotSignedIn, "none"),
    ] {
        settings.update(&mut cx, |s, _| {
            s.snapshot.as_mut().unwrap().claude_code = Some(said);
        });
        assert_eq!(sign_ins(&settings, &cx), says);
    }
}

/// Claude's own tab has no switch that does nothing, and its persona is chosen
/// right there, where the harness reads it.
#[gpui::test]
fn claudes_tab_chooses_its_persona_and_always_sends_helpers_to_the_background(
    cx: &mut TestAppContext,
) {
    if isolate_test_homes(
        "features::settings::sign_ins::subscription_tests::claudes_tab_chooses_its_persona_and_always_sends_helpers_to_the_background",
    ) {
        return;
    }
    let (settings, mut cx) = open(true, Backend::Local, json!({"models": []}), cx);
    let draw = |cx: &mut VisualTestContext| {
        settings.update(cx, |s, cx| {
            s.page = SettingsPage::AgentsGentleAi;
            cx.notify();
        });
        for _ in 0..2 {
            cx.run_until_parked();
            cx.update(|window, cx| {
                let _ = window.draw(cx);
            });
        }
    };
    // A Gentle Shell tab keeps its switch.
    draw(&mut cx);
    assert!(cx.debug_bounds("background-subagents-switch").is_some());
    assert!(cx.debug_bounds("background-subagents-always").is_none());

    claudes_own_tab(&settings, &mut cx);
    settings.update(&mut cx, |s, cx| s.adopt_shell(cx));
    draw(&mut cx);
    assert!(cx.debug_bounds("background-subagents-switch").is_none());
    assert!(cx.debug_bounds("background-subagents-always").is_some());
    let persona = |cx: &VisualTestContext| {
        settings.read_with(cx, |s, _| s.snapshot.as_ref().unwrap().persona.clone())
    };
    assert_eq!(persona(&cx).as_deref(), Some("gentleman"));

    settings.update(&mut cx, |s, cx| s.set_persona(PersonaMode::Neutral, cx));
    assert_eq!(persona(&cx).as_deref(), Some("neutral"));
    assert_eq!(pi_rpc::harness::binaries::chosen_persona(), "neutral");
    settings.read_with(&cx, |s, _| {
        let note = s.shell_config.persona_note.as_deref();
        assert_eq!(note, Some("Saved. New sessions use this persona."));
    });
}
