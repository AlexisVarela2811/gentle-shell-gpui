//! The welcome: with nothing open anywhere, a question, the box and three
//! ideas over the rose that greets. S1-S3, S5-S9 of the first use.

use gpui_kit::{AppContext as _, Bounds, Context, Hsla, Pixels, Quad, Window, WindowOptions};

use super::super::super::view::tests::isolated;
use super::super::super::welcomes::TestSettings;
use super::super::super::{PaletteAction, ToolPlacement, last_tab};
use super::new_session::IN_B;
use super::*;
use crate::features::explorer::ExplorerEvent;
use crate::features::onboarding::OnboardingEvent;
use crate::features::remote::{self, MachineState};
use crate::features::welcome::WelcomeEvent;
use crate::shared::backdrop::{self, Motion};
use crate::shared::{rose, ui};

const QUESTION: &str = "command-center-question";
const BOX: &str = "command-center-box";
const IDEAS: &str = "command-center-ideas";
const IDEA: [&str; 3] = [
    "command-center-idea-0",
    "command-center-idea-1",
    "command-center-idea-2",
];
const IN: &str = "command-center-target";
const WITH: &str = "command-center-model";
const SEND: &str = "command-center-send";
const CLOSES: u64 = 650;

impl Home {
    /// Every session closed, with things that move or not.
    fn welcomed(cx: &mut TestAppContext, moves: bool) -> Self {
        let mut home = Self::new(cx);
        if moves {
            home.moving();
        }
        home.closes_all();
        home
    }

    fn closes_all(&mut self) {
        act(&self.workspace, &mut self.cx, |ws, _, cx| {
            ws.spaces.iter_mut().for_each(|space| space.tabs.clear());
            cx.notify();
        });
        self.sides_settle();
    }

    /// The sidebar and the rail are where they go: they slide by the real
    /// clock.
    fn sides_settle(&mut self) {
        act(&self.workspace, &mut self.cx, |ws, _, cx| {
            ws.tabs_sidebar_motion = Default::default();
            ws.rails_motion = Default::default();
            cx.notify();
        });
    }

    /// Nothing is open, and this computer's server didn't say so yet.
    fn unknown(cx: &mut TestAppContext) -> Self {
        let mut home = Self::new(cx);
        home.moving();
        home.says_nothing_yet();
        home.closes_all();
        home
    }

    /// This computer's server still starts.
    pub(super) fn says_nothing_yet(&mut self) {
        self.cx.update(|_, cx| {
            remote::load(None, None, false, cx);
            remote::set_this_machine(MachineState::Connecting, cx);
        });
    }

    /// And now it does.
    fn known(&mut self) {
        let none = MachineState::Unreachable("none".into());
        self.cx.update(|_, cx| remote::set_this_machine(none, cx));
        self.redraw();
        self.sides_settle();
    }

    fn rose(&mut self) -> bool {
        self.cx.update(|_, cx| rose::is_in_view(cx))
    }

    /// How long ago it began to open.
    fn opened(&mut self) -> Option<Duration> {
        self.cx.update(|_, cx| rose::opened_for(cx))
    }

    fn quads(&mut self) -> Vec<(Bounds<Pixels>, Quad)> {
        self.cx.update(|window, _| {
            let scale = window.scale_factor();
            let quads = window.painted_quads().into_iter();
            quads
                .map(|quad| (quad.bounds.map(|side| px(side.as_f32() / scale)), quad))
                .collect()
        })
    }

    /// The biggest thing of `color` painted in `part`, and how strong.
    fn painted(&mut self, part: &'static str, color: Hsla) -> Option<(Bounds<Pixels>, f32)> {
        let within = self.bounds(part).dilate(px(1.5));
        let quads = self.quads().into_iter().filter_map(|(at, quad)| {
            let found = quad.background.as_solid()?;
            let same = (found.h, found.s, found.l) == (color.h, color.s, color.l);
            let inside = within.contains(&at.origin) && within.contains(&at.bottom_right());
            (same && inside && found.a > 0.01).then_some((at, found.a))
        });
        quads.max_by(|(a, _), (b, _)| {
            let size = |of: &Bounds<Pixels>| of.size.width.as_f32() * of.size.height.as_f32();
            size(a).total_cmp(&size(b))
        })
    }

    /// The box is there, whole and at full strength, with what it has inside.
    #[track_caller]
    fn whole_box(&mut self) {
        let at = self.bounds(BOX);
        let (painted, strength) = self.painted(BOX, ui::popover_bg()).expect("the box");
        assert_eq!(strength, 1.);
        assert!((painted.size.width - at.size.width).abs() < px(1.));
        assert!((painted.size.height - at.size.height).abs() < px(1.));
        assert!(self.painted(BOX, ui::petal()).is_none(), "no line");
    }

    fn overlay(&mut self, is: fn(&Overlay) -> bool) -> bool {
        self.workspace.read_with(&self.cx, |ws, _| {
            ws.overlay.as_ref().is_some_and(|(it, _)| is(it))
        })
    }

    fn over(&mut self, action: PaletteAction) {
        act(&self.workspace, &mut self.cx, |ws, window, cx| {
            ws.run_palette_action(action, window, cx)
        });
    }

    /// The rose begins now, and the box is born with it.
    #[track_caller]
    fn greets(&mut self) {
        self.redraw();
        assert!(!self.overlay(|_| true));
        assert_eq!(self.opened(), Some(Duration::ZERO));
        self.after(1100);
        assert!(self.painted(BOX, ui::popover_bg()).is_none(), "not yet");
        self.after(300);
        assert!(self.painted(BOX, ui::petal()).is_some(), "a line");
        self.after(3000);
        self.whole_box();
    }

    fn uncovers(&mut self) {
        act(&self.workspace, &mut self.cx, |ws, window, cx| {
            ws.close_overlay(window, cx)
        });
    }
}

/// S1: one question, the box with the keyboard in it, where it works, and
/// three ideas. Nothing that would have nothing to act on.
#[gpui::test]
fn it_is_a_question_a_box_and_three_ideas(cx: &mut TestAppContext) {
    let mut home = Home::welcomed(cx, false);
    let asks = home.heard_of(QUESTION);
    assert_eq!(asks, [("What do you want to get done?".into(), false)]);
    let ideas: Vec<_> = IDEA.map(|idea| home.bounds(idea).top()).into();
    assert!(home.bounds(QUESTION).bottom() <= home.bounds(BOX).top());
    assert!(home.bounds(BOX).bottom() < ideas[0] && ideas.is_sorted());
    for idea in [
        "Explain how this project works",
        "Review what I changed today",
        "Run the tests and fix what fails",
        "Or start with one of these",
    ] {
        home.says(idea);
    }
    assert_eq!(home.talks_to(), "in A");
    for gone in [
        "command-center-new",
        "command-center-map",
        "command-center-panel",
        "command-center-totals",
    ] {
        assert!(!home.shows(gone), "{gone}");
    }
    home.types("hello");
    assert_eq!(home.message(), "hello");
}

/// S1: an idea fills the box, has the keyboard after it and sends nothing.
/// Another one takes its place, and what the user wrote is never lost.
#[gpui::test]
fn an_idea_fills_the_box_and_sends_nothing(cx: &mut TestAppContext) {
    let mut home = Home::welcomed(cx, false);
    home.click(IDEA[0]);
    assert_eq!(home.message(), "Explain how this project works");
    home.click(IDEA[1]);
    assert_eq!(home.message(), "Review what I changed today");
    home.types(", please");
    assert_eq!(home.message(), "Review what I changed today, please");
    home.click(IDEA[2]);
    let both = home.message();
    assert!(both.starts_with("Review what I changed today, please"));
    assert!(both.ends_with("Run the tests and fix what fails"), "{both}");
    assert_eq!((home.tabs(), home.started.get()), (0, 0));
}

#[gpui::test]
fn first_run_guides_only_after_confirming_no_provider(cx: &mut TestAppContext) {
    use super::super::super::welcomes::TestConnected;

    let mut home = Home::welcomed(cx, false);
    let guide = "command-center-providers";
    assert!(!home.shows(guide), "unknown, with no default");
    home.types("keep this");
    act(&home.workspace, &mut home.cx, |ws, _, cx| {
        cx.set_global(TestConnected(false));
        ws.read_default_model(cx);
    });
    home.redraw();
    assert!(home.shows(guide));
    home.over(PaletteAction::OpenExplorer);
    home.cx.update(|_, cx| cx.set_global(TestConnected(true)));
    home.uncovers();
    home.redraw();
    assert!(home.shows(guide), "Explorer does not recheck providers");
    home.click(guide);
    home.redraw();
    assert!(home.overlay(|it| matches!(it, Overlay::Providers(_))));
    home.uncovers();
    home.redraw();
    assert!(!home.shows(guide), "signed in, still no default");
    assert_eq!(home.message(), "keep this");
    assert_eq!((home.tabs(), home.started.get()), (0, 0));
}

#[gpui::test]
fn first_run_never_guides_a_remote_target_from_local_status(cx: &mut TestAppContext) {
    use super::super::super::all_sessions::tests::serve;
    use super::super::super::welcomes::TestConnected;
    use super::there::ON_BOX;

    let mut home = Home::new(cx);
    let served = serve(Vec::new(), Vec::new(), &mut home.cx);
    let _end = home.answers(&served.1.fingerprint, None, &[]);
    home.cx.update(|_, cx| cx.set_global(TestConnected(false)));
    home.closes_all();
    home.redraw();
    let guide = "command-center-providers";
    assert!(home.shows(guide));
    home.target(ON_BOX);
    home.redraw();
    assert!(!home.shows(guide));
    home.target(IN_B);
    home.redraw();
    assert!(home.shows(guide));
}

#[gpui::test]
fn first_run_refreshes_setup_after_provider_change(cx: &mut TestAppContext) {
    use crate::features::onboarding::Probe;
    use crate::features::providers::ProvidersEvent;
    use crate::features::setup::{Check, CheckId, Fix, Need, Status};

    let mut home = Home::welcomed(cx, false);
    let probe = || Probe {
        platform: "test".into(),
        first_run: true,
        checks: Vec::new(),
    };
    act(&home.workspace, &mut home.cx, |ws, window, cx| {
        let mut initial = probe();
        initial.checks.push(Check {
            id: CheckId::Provider,
            title: "setup.check.provider.title",
            summary: "setup.check.provider.summary",
            need: Need::Required,
            status: Status::Missing("No provider signed in".into()),
            fix: Fix::SignIn,
            subscriptions: Vec::new(),
            unchecked: None,
        });
        ws.open_welcome(Some(initial), window, cx);
    });
    let setup = home.cx.update(|_, cx| {
        let Some((Overlay::Welcome(view), _)) = &home.workspace.read(cx).overlay else {
            unreachable!()
        };
        let setup = view.read(cx).test_setup();
        setup.update(cx, |setup, cx| {
            assert!(setup.needs_sign_in() && setup.ready());
            setup.test_probe = Some(std::sync::Arc::new(probe));
            cx.emit(OnboardingEvent::SignIn);
        });
        setup
    });
    home.redraw();
    home.cx.update(|_, cx| {
        let Some((Overlay::Providers(view), _)) = &home.workspace.read(cx).overlay else {
            unreachable!()
        };
        view.clone().update(cx, |_, cx| {
            cx.emit(ProvidersEvent::AgentChanged(None));
            cx.emit(ProvidersEvent::Close);
        });
    });
    home.redraw();
    assert!(home.overlay(|it| matches!(it, Overlay::Welcome(_))));
    assert!(!setup.read_with(&home.cx, |setup, _| setup.needs_sign_in()));
}

/// S1: signed in to Antigravity from the welcome, its check says so, though a
/// look at the computer can't tell.
#[gpui::test]
fn first_run_antigravity_sign_in_passes_the_check(cx: &mut TestAppContext) {
    use crate::features::onboarding::{OnboardingEvent, Probe};
    use crate::features::providers::ProvidersEvent;
    use crate::features::setup::{Check, CheckId, Fix, Need, Status};

    let mut home = Home::welcomed(cx, false);
    let probe = || Probe {
        platform: "test".into(),
        first_run: true,
        checks: vec![Check {
            id: CheckId::Provider,
            title: "setup.check.provider.title",
            summary: "setup.check.provider.summary",
            need: Need::Required,
            status: Status::Missing("not checked".into()),
            fix: Fix::SignIn,
            subscriptions: Vec::new(),
            unchecked: Some("not checked".into()),
        }],
    };
    act(&home.workspace, &mut home.cx, |ws, window, cx| {
        ws.open_welcome(Some(probe()), window, cx);
    });
    let setup = home.cx.update(|_, cx| {
        let Some((Overlay::Welcome(view), _)) = &home.workspace.read(cx).overlay else {
            unreachable!()
        };
        view.read(cx).test_setup()
    });
    for (signed_in, needs) in [(false, true), (true, false)] {
        setup.update(&mut home.cx, |setup, cx| {
            setup.test_probe = Some(std::sync::Arc::new(probe));
            cx.emit(OnboardingEvent::SignIn);
        });
        home.redraw();
        home.cx.update(|_, cx| {
            let Some((Overlay::Providers(view), _)) = &home.workspace.read(cx).overlay else {
                unreachable!()
            };
            view.clone().update(cx, |view, cx| {
                let row = serde_json::json!({
                    "id": "antigravity", "name": "Gemini", "configured": signed_in});
                view.list_for_test(vec![serde_json::from_value(row).unwrap()]);
                cx.emit(ProvidersEvent::AgentChanged(None));
                cx.emit(ProvidersEvent::Close);
            });
        });
        home.redraw();
        assert_eq!(setup.read_with(&home.cx, |it, _| it.needs_sign_in()), needs);
    }
}

#[gpui::test]
fn first_run_rechecks_when_another_screen_replaces_providers(cx: &mut TestAppContext) {
    use super::super::super::welcomes::TestConnected;
    use crate::features::onboarding::Probe;

    let mut home = Home::welcomed(cx, false);
    let guide = "command-center-providers";
    act(&home.workspace, &mut home.cx, |ws, window, cx| {
        cx.set_global(TestConnected(false));
        ws.read_default_model(cx);
        let probe = Probe {
            platform: "test".into(),
            first_run: true,
            checks: Vec::new(),
        };
        ws.open_welcome(Some(probe), window, cx);
    });
    home.redraw();
    assert!(home.shows(guide));
    home.cx.update(|_, cx| {
        let Some((Overlay::Welcome(view), _)) = &home.workspace.read(cx).overlay else {
            unreachable!()
        };
        let setup = view.read(cx).test_setup();
        setup.update(cx, |_, cx| cx.emit(OnboardingEvent::SignIn));
    });
    home.redraw();
    assert!(home.overlay(|it| matches!(it, Overlay::Providers(_))));
    home.cx.update(|_, cx| cx.set_global(TestConnected(true)));
    home.over(PaletteAction::OpenExplorer);
    home.uncovers();
    home.redraw();
    assert!(
        !home.shows(guide),
        "signed in before Providers was replaced"
    );
}

#[gpui::test]
fn first_run_choose_a_model_without_sending(cx: &mut TestAppContext) {
    use super::super::super::welcomes::TestConnected;
    let mut home = Home::new(cx);
    home.cx.update(|_, cx| cx.set_global(TestConnected(true)));
    home.closes_all();
    home.redraw();
    home.types("keep my message");
    home.redraw();
    for width in [480., 1200.] {
        for scale in [0.8, 1., 1.5] {
            home.resized(width, 600., scale);
            let screen = home.bounds("command-center");
            for id in ["command-center-choose-model", SEND] {
                let bounds = home.bounds(id);
                assert!(
                    bounds.left() >= screen.left() && bounds.right() <= screen.right(),
                    "{id} at {width}/{scale}: {bounds:?}"
                );
            }
        }
    }
    assert!(!home.shows("command-center-default"));
    assert_eq!(home.tabs(), 0);
    home.click("command-center-choose-model");
    home.redraw();
    assert_eq!(home.tabs(), 1);
    assert!(home.shows("session-model-search"));
    home.keys("escape");
    act(&home.workspace, &mut home.cx, |ws, window, cx| {
        ws.show_command_center(window, cx);
    });
    home.redraw();
    assert_eq!(home.message(), "keep my message");
}

/// D4: with what it works, when a default is known, which opens Profiles. It
/// is read again when that closes.
#[gpui::test]
fn it_says_with_what_model_and_opens_profiles(cx: &mut TestAppContext) {
    let mut home = Home::welcomed(cx, false);
    assert!(!home.shows(WITH), "nothing is known");
    let mut home = Home::new(cx);
    let model = |home: &mut Home, name: &str| {
        let settings = json!({"defaultProvider": "anthropic", "defaultModel": name});
        let settings = TestSettings(settings.to_string());
        home.cx.update(|_, cx| cx.set_global(settings));
    };
    model(&mut home, "claude-one");
    home.closes_all();
    home.redraw();
    assert_eq!(home.heard_of(WITH), [("with claude-one".into(), false)]);
    home.click(WITH);
    home.redraw();
    assert!(home.overlay(|it| matches!(it, Overlay::Profiles(_))));
    assert!(home.rose(), "it stays behind the screen");
    model(&mut home, "claude-two");
    home.uncovers();
    home.redraw();
    assert_eq!(home.heard_of(WITH), [("with claude-two".into(), false)]);
}

/// Each folder can have its own agents, as one in WSL does.
#[gpui::test]
fn it_says_the_model_of_where_the_session_goes(cx: &mut TestAppContext) {
    let mut home = Home::new(cx);
    act(&home.workspace, &mut home.cx, |ws, _, cx| {
        let settings = json!({"defaultProvider": "anthropic", "defaultModel": "{cwd}"});
        cx.set_global(TestSettings(settings.to_string()));
        for (space, root) in ws.spaces.iter_mut().zip(["/first", "/second"]) {
            space.root = root.into();
        }
    });
    home.closes_all();
    home.redraw();
    for (space, says) in [(1, "with /second"), (0, "with /first")] {
        act(&home.workspace, &mut home.cx, |ws, window, cx| {
            ws.pick_space(space, window, cx)
        });
        home.redraw();
        assert_eq!(home.heard_of(WITH), [(says.into(), false)]);
        // Profiles is about that folder too: its default can be a repository's.
        home.click(WITH);
        home.redraw();
        let folder = home
            .workspace
            .read_with(&home.cx, |ws, cx| match &ws.overlay {
                Some((Overlay::Profiles(view), _)) => view.read(cx).folder(),
                _ => panic!("Profiles isn't open"),
            });
        assert_eq!(format!("with {}", folder.display()), says);
        home.uncovers();
        home.redraw();
    }
}

/// Two reads can end in any order: what it says is what the last one read.
#[gpui::test(iterations = 20)]
fn the_last_read_of_the_model_is_the_one_it_says(cx: &mut TestAppContext) {
    let mut home = Home::new(cx);
    home.closes_all();
    act(&home.workspace, &mut home.cx, |ws, _, cx| {
        for model in ["claude-one", "claude-two"] {
            let settings = json!({"defaultProvider": "anthropic", "defaultModel": model});
            cx.set_global(TestSettings(settings.to_string()));
            ws.read_default_model(cx);
        }
    });
    home.redraw();
    assert_eq!(home.heard_of(WITH), [("with claude-two".into(), false)]);
}

/// D3: with no folder, "in…" asks for one. It is where the session will go,
/// and nothing starts there.
#[gpui::test]
fn in_asks_for_the_first_folder(cx: &mut TestAppContext) {
    let mut home = Home::new(cx);
    act(&home.workspace, &mut home.cx, |ws, _, cx| {
        ws.spaces.clear();
        ws.current = 0;
        cx.notify();
    });
    assert!(!home.overlay(|_| true), "nothing opens by itself");
    assert_eq!(home.talks_to(), "in a folder you choose");
    home.types("fix");
    home.click(IN);
    home.redraw();
    assert!(home.overlay(|it| matches!(it, Overlay::Explorer(_))));
    let folder = home.dir.0.join("lab");
    std::fs::create_dir(&folder).unwrap();
    home.picks(ExplorerEvent::Pick(folder));
    assert!(!home.overlay(|_| true));
    assert_eq!(home.talks_to(), "in lab");
    assert_eq!(home.message(), "fix");
    assert_eq!((home.tabs(), home.started.get()), (0, 0));
}

/// Someone new has no folder yet: the picker opens once they choose it, and
/// not in what they open later if they don't.
#[gpui::test]
fn first_run_choose_a_model_asks_for_the_folder_first(cx: &mut TestAppContext) {
    use super::super::super::welcomes::TestConnected;

    for chosen in [true, false] {
        let mut home = Home::new(cx);
        home.cx.update(|_, cx| cx.set_global(TestConnected(true)));
        act(&home.workspace, &mut home.cx, |ws, _, cx| {
            ws.spaces.clear();
            ws.current = 0;
            ws.read_default_model(cx);
        });
        home.redraw();
        home.types("keep my message");
        home.click("command-center-choose-model");
        home.redraw();
        assert!(home.overlay(|it| matches!(it, Overlay::Explorer(_))));
        let folder = home.dir.0.join("lab");
        std::fs::create_dir(&folder).unwrap();
        if !chosen {
            home.uncovers();
            act(&home.workspace, &mut home.cx, |ws, window, cx| {
                ws.open_explorer(window, cx)
            });
        }
        home.picks(ExplorerEvent::OpenAgent(folder));
        home.redraw();
        assert_eq!(home.tabs(), 1);
        assert_eq!(home.shows("session-model-search"), chosen);
        act(&home.workspace, &mut home.cx, |ws, window, cx| {
            ws.show_command_center(window, cx)
        });
        assert_eq!(home.message(), "keep my message");
    }
}

/// With a folder "in…" has the places of a new session, and the way to another
/// one, as "+ New session" has.
#[gpui::test]
fn in_goes_to_any_place(cx: &mut TestAppContext) {
    let mut home = Home::welcomed(cx, false);
    home.types("fix");
    home.click(IN);
    home.redraw();
    home.click(IN_B);
    home.redraw();
    assert_eq!(home.talks_to(), "in B");
    home.click(IN);
    home.redraw();
    home.click("menu-gentle::OpenWorkspaces");
    home.redraw();
    assert!(home.overlay(|it| matches!(it, Overlay::Palette(_))));
    home.keys("escape");
    home.redraw();
    home.keys("enter");
    home.redraw();
    home.says("Sent to a new session in B");
}

/// Why a message didn't go is said in the welcome too, with its text back.
#[gpui::test]
fn it_says_why_a_message_did_not_go(cx: &mut TestAppContext) {
    let mut home = Home::welcomed(cx, false);
    act(&home.workspace, &mut home.cx, |ws, _, cx| {
        cx.remove_global::<InertTestBackend>();
        ws.spaces[0].root = "/nowhere/at/all".into();
    });
    home.types("keep me");
    home.keys("enter");
    home.redraw();
    home.says("couldn't start");
    assert_eq!((home.message().as_str(), home.tabs()), ("keep me", 0));
    assert!(home.rose(), "nothing was sent");
}

/// S2: it greets when the welcome is in sight: not under a screen, but as it
/// goes away.
#[gpui::test]
fn the_rose_greets_once_nothing_covers_it(cx: &mut TestAppContext) {
    let mut home = Home::new(cx);
    home.moving();
    home.over(PaletteAction::OpenExplorer);
    home.closes_all();
    home.after(2000);
    assert!(!home.rose(), "a screen covers it");
    home.uncovers();
    assert_eq!(home.opened(), Some(Duration::ZERO));
    // One that comes later is over it, and goes with it as it was.
    home.after(1000);
    home.over(PaletteAction::OpenExplorer);
    home.after(1000);
    home.uncovers();
    assert_eq!(home.opened(), Some(Duration::from_secs(2)));
}

/// Opens the app for real, with nothing saved, in the process of the test
/// `name`. Nothing if this isn't it yet.
fn opens_app(cx: &mut TestAppContext, name: &str, first: bool) -> Option<Home> {
    let path = "features::workspace::command_center::screen_tests::welcome::";
    if isolated(&format!("{path}{name}")) {
        return None;
    }
    if !first {
        crate::features::setup::mark_done();
    }
    let mut home = Home::new(cx);
    home.moving();
    home.agents.clear();
    let opening = home.cx.update(|_, cx| {
        gpui_kit::open_window(WindowOptions::default(), cx, |window, cx| {
            cx.new(|cx| Workspace::new(None, None, None, window, cx))
        })
    });
    let opened = home.cx.foreground_executor().block_test(opening);
    let (window, workspace) = opened.unwrap();
    home.cx.update(|window, _| window.remove_window());
    home.workspace = workspace;
    home.cx = VisualTestContext::from_window(window, &home.cx);
    home.cx.update(|window, cx| {
        window.activate_window();
        let _ = window.draw(cx);
    });
    Some(home)
}

/// S2: the setup screen opens by itself, once the look at the machine that
/// begins with the app says something is missing. The rose waits for that
/// look, and greets with the box as the screen goes.
#[gpui::test]
fn the_rose_waits_for_the_setup_screen(cx: &mut TestAppContext) {
    let name = "the_rose_waits_for_the_setup_screen";
    let Some(mut home) = opens_app(cx, name, false) else {
        return;
    };
    assert!(!home.overlay(|_| true), "it still looks");
    assert!(!home.rose(), "a screen may come");
    home.redraw();
    assert!(home.overlay(|it| matches!(it, Overlay::Onboarding(_))));
    home.after(4000);
    assert!(!home.rose(), "it is covered");
    home.cx.update(|_, cx| {
        let Some((Overlay::Onboarding(view), _)) = &home.workspace.read(cx).overlay else {
            unreachable!()
        };
        view.clone()
            .update(cx, |_, cx| cx.emit(OnboardingEvent::Close))
    });
    home.greets();
}

/// S2: the same after the screen of the first time.
#[gpui::test]
fn the_rose_waits_for_the_first_screen(cx: &mut TestAppContext) {
    let name = "the_rose_waits_for_the_first_screen";
    let Some(mut home) = opens_app(cx, name, true) else {
        return;
    };
    home.after(4000);
    assert!(home.overlay(|it| matches!(it, Overlay::Welcome(_))));
    assert!(!home.rose(), "it is covered");
    home.cx.update(|_, cx| {
        let Some((Overlay::Welcome(view), _)) = &home.workspace.read(cx).overlay else {
            unreachable!()
        };
        view.clone()
            .update(cx, |_, cx| cx.emit(WelcomeEvent::Close))
    });
    home.greets();
}

/// S2, S5: it closes as the first message is sent, and there is none while
/// there are sessions.
#[gpui::test]
fn the_rose_closes_with_the_first_message(cx: &mut TestAppContext) {
    let mut home = Home::new(cx);
    home.moving();
    assert!(!home.rose(), "there are sessions");
    home.closes_all();
    home.after(4000);
    home.types("fix");
    home.keys("enter");
    home.redraw();
    assert_eq!(home.tabs(), 1);
    assert!(home.rose(), "closing");
    home.after(CLOSES);
    assert!(!home.rose());
    home.after(4000);
    assert!(!home.rose());
}

/// D7: left for something else it closes; back, it is open and at rest, and
/// the box is there. After closing the last session it greets again.
#[gpui::test]
fn back_it_is_at_rest_and_after_the_last_session_it_greets_again(cx: &mut TestAppContext) {
    let mut home = Home::welcomed(cx, true);
    home.after(4000);
    act(&home.workspace, &mut home.cx, |ws, window, cx| {
        ws.leave_command_center(window, cx)
    });
    home.after(CLOSES);
    assert!(!home.rose(), "left");
    act(&home.workspace, &mut home.cx, |ws, window, cx| {
        ws.show_command_center(window, cx)
    });
    home.sides_settle();
    assert!(home.opened().unwrap() >= Duration::from_millis(3200));
    home.whole_box();
    home.frames();
    assert_eq!(home.frames(), 0, "nothing moves");

    home.types("fix");
    home.keys("enter");
    home.after(1000);
    assert!(!home.rose());
    home.closes_all();
    assert_eq!(home.opened(), Some(Duration::ZERO), "from its bud");
}

/// D7: also when the last one is closed from its own panel here.
#[gpui::test]
fn it_greets_after_closing_the_last_one_from_its_panel(cx: &mut TestAppContext) {
    let mut home = Home::new(cx);
    act(&home.workspace, &mut home.cx, |ws, _, cx| {
        ws.spaces[1].tabs.clear();
        ws.spaces[0].tabs.truncate(1);
        cx.notify();
    });
    home.redraw();
    home.target("command-center-target-0");
    home.click("command-center-close-session");
    home.redraw();
    assert_eq!(home.tabs(), 0);
    assert!(home.rose());
    home.whole_box();
    assert!(!home.shows("command-center-panel"));
}

/// D8: closing the last thing open brings the Command center, which greets,
/// however it is closed: its tab, several at once, or its workspace.
#[gpui::test]
fn closing_the_last_one_from_its_workspace_brings_the_rose(cx: &mut TestAppContext) {
    type Close = fn(&mut Workspace, &mut Window, &mut Context<Workspace>);
    let ways: [(&str, usize, Close); 3] = [
        ("its tab", 1, |ws, window, cx| ws.close_tab(0, window, cx)),
        ("several", 2, |ws, window, cx| {
            let ids: Vec<_> = ws.spaces[0].tabs.iter().map(|tab| tab.id).collect();
            ws.close_tab_ids_now(0, &ids, window, cx);
        }),
        ("its workspace", 1, |ws, window, cx| {
            ws.delete_workspace(0, window, cx)
        }),
    ];
    for (what, tabs, close) in ways {
        let mut home = Home::new(cx);
        home.moving();
        act(&home.workspace, &mut home.cx, |ws, window, cx| {
            cx.set_global(last_tab::Choice(
                gentle_core::workspaces::LastTabClose::KeepOpen,
            ));
            ws.spaces[1].tabs.clear();
            ws.spaces[0].tabs.truncate(tabs);
            ws.leave_command_center(window, cx);
        });
        home.redraw();
        assert!(!home.rose(), "{what}");
        act(&home.workspace, &mut home.cx, close);
        home.redraw();
        assert_eq!(home.tabs(), 0, "{what}: and no new one opens");
        assert_eq!(home.opened(), Some(Duration::ZERO), "{what}: from its bud");
    }
}

/// D8: asked whether the workspace closes too, the rose waits for the answer.
#[gpui::test]
fn the_rose_waits_for_the_last_tabs_question(cx: &mut TestAppContext) {
    for answer in ["escape", "enter"] {
        let mut home = Home::new(cx);
        home.moving();
        act(&home.workspace, &mut home.cx, |ws, window, cx| {
            cx.set_global(last_tab::Choice(gentle_core::workspaces::LastTabClose::Ask));
            ws.spaces[1].tabs.clear();
            ws.spaces[0].tabs.truncate(1);
            ws.leave_command_center(window, cx);
            ws.close_tab(0, window, cx);
        });
        home.redraw();
        assert!(!home.rose(), "asked");
        home.keys(answer);
        home.redraw();
        assert!(home.rose(), "{answer}");
        let left = home.workspace.read_with(&home.cx, |ws, _| ws.spaces.len());
        assert_eq!(left, if answer == "enter" { 1 } else { 2 });
        home.types("fix");
        assert_eq!(home.message(), "fix", "the box has the keyboard");
    }
}

/// D8: with something left in another workspace, closing the last tab of one
/// goes nowhere.
#[gpui::test]
fn closing_the_last_of_one_workspace_stays_there(cx: &mut TestAppContext) {
    let mut home = Home::new(cx);
    act(&home.workspace, &mut home.cx, |ws, window, cx| {
        cx.set_global(last_tab::Choice(
            gentle_core::workspaces::LastTabClose::KeepOpen,
        ));
        ws.spaces[0].tabs.truncate(1);
        ws.leave_command_center(window, cx);
        ws.close_tab(0, window, cx);
    });
    home.redraw();
    home.workspace.read_with(&home.cx, |ws, _| {
        assert!(ws.home.is_none());
        assert!(!ws.spaces[1].tabs.is_empty());
    });
}

/// S9: at the smallest window nothing in the title bar covers the rest.
#[gpui::test]
fn the_title_bar_fits_in_every_language(cx: &mut TestAppContext) {
    for lang in ["en", "es"] {
        for minimal in [false, true] {
            let mut home = Home::new(cx);
            home.cx
                .update(|_, cx| crate::shared::language::set_language(lang, cx));
            if minimal {
                act(&home.workspace, &mut home.cx, |ws, window, cx| {
                    let mut profiles = ws.presentation_snapshot(cx);
                    profiles.active = crate::features::workspaces::LayoutPreset::Minimal;
                    ws.apply_presentation(profiles, window, cx);
                });
            }
            home.resized(720., 600., 1.5);
            home.closes_all();
            // The last thing on the left: Minimal has its tabs across.
            let last = home.bounds(if minimal {
                "workspace-chip"
            } else {
                "title-new-workspace"
            });
            let actions = home.bounds("title-bar-actions");
            assert!(
                last.right() <= actions.left(),
                "{lang}, minimal {minimal}: {last:?} {actions:?}"
            );
        }
    }
}

/// S4: hidden with the keyboard in it, the sidebar gives it back.
#[gpui::test]
fn hiding_the_sidebar_gives_the_keyboard_back(cx: &mut TestAppContext) {
    use gpui_kit::Focusable as _;
    let mut home = Home::new(cx);
    act(&home.workspace, &mut home.cx, |ws, window, cx| {
        ws.go_to_tab(11, window, cx)
    });
    act(&home.workspace, &mut home.cx, |ws, window, cx| {
        ws.tab_search.read(cx).focus_handle(cx).focus(window, cx)
    });
    home.click("title-toggle-tabs-sidebar");
    home.redraw();
    home.keys(if cfg!(target_os = "macos") {
        "cmd-k"
    } else {
        "ctrl-k"
    });
    home.redraw();
    assert!(home.overlay(|it| matches!(it, Overlay::Palette(_))));
}

/// S3: a line in the heart of the rose that widens, then opens into the box;
/// then what is in it, and then the rest. For assistive technology all of it
/// is there from the start.
#[gpui::test]
fn the_box_is_born_from_a_line(cx: &mut TestAppContext) {
    let mut home = Home::welcomed(cx, true);
    let ideas = home.heard_of("command-center-idea");
    assert_eq!(ideas.len(), 4, "with their title: {ideas:?}");
    assert_eq!(home.heard_of(QUESTION).len(), 1);
    home.after(1100);
    let bare = |home: &mut Home| {
        let (popover, petal) = (ui::popover_bg(), ui::petal());
        home.painted(BOX, popover).is_none() && home.painted(BOX, petal).is_none()
    };
    assert!(bare(&mut home), "the rose alone");
    assert!(home.painted(IDEAS, ui::popover_bg()).is_none());

    home.after(300);
    let whole = home.bounds(BOX);
    let (line, _) = home.painted(BOX, ui::petal()).expect("a line");
    assert!(line.size.height <= px(3.), "{line:?}");
    assert!(line.size.width > px(20.) && line.size.width < whole.size.width);
    assert!((line.center().x - whole.center().x).abs() < px(1.));
    assert!((line.center().y - whole.center().y).abs() < px(1.));

    home.after(320);
    let (opens, _) = home.painted(BOX, ui::popover_bg()).expect("it opens");
    assert!((opens.size.width - whole.size.width).abs() < px(1.));
    assert!(opens.size.height > px(3.) && opens.size.height < whole.size.height);

    home.after(330);
    let (send, idea) = (home.bounds(SEND), home.bounds(IDEA[0]));
    let faint = home.painted(IDEAS, ui::popover_bg());
    assert!(faint.is_none(), "the ideas come last");
    home.after(200);
    let (_, faint) = home.painted(IDEAS, ui::popover_bg()).expect("they come");
    assert!(faint < 1.);
    home.after(700);
    assert!(home.bounds(SEND).top() < send.top(), "it rose");
    assert!(home.bounds(IDEA[0]).top() < idea.top(), "they rose");
    home.whole_box();
    assert_eq!(home.painted(IDEAS, ui::popover_bg()).unwrap().1, 1.);
    assert_eq!(home.bounds(BOX), whole, "it never moved");
    home.after(1000);
    home.frames();
    assert_eq!(home.frames(), 0, "nothing moves");
}

/// S3: the box has the keyboard from the first frame. No key is lost at any
/// moment, and it shows the box whole at once.
#[gpui::test]
fn a_key_shows_it_whole_and_none_is_lost(cx: &mut TestAppContext) {
    for at in [0, 150, 700, 1300, 1700, 2100, 2500] {
        let mut home = Home::welcomed(cx, true);
        home.after(at);
        home.types("h");
        home.redraw();
        home.whole_box();
        assert_eq!(home.painted(IDEAS, ui::popover_bg()).unwrap().1, 1., "{at}");
        home.types("ello");
        assert_eq!(home.message(), "hello", "at {at} ms");
    }
}

/// S3: so does a click, which presses nothing that couldn't be seen, and the
/// keyboard stays.
#[gpui::test]
fn a_click_shows_it_whole_and_presses_nothing_unseen(cx: &mut TestAppContext) {
    let mut home = Home::welcomed(cx, true);
    home.after(700);
    home.click(IDEA[0]);
    home.redraw();
    home.whole_box();
    assert_eq!(home.message(), "");
    home.types("mine");
    assert_eq!(home.message(), "mine");
}

/// S3: with something written it is whole from the first frame.
#[gpui::test]
fn a_draft_shows_the_box_whole(cx: &mut TestAppContext) {
    let mut home = Home::new(cx);
    home.moving();
    home.types("a draft");
    home.closes_all();
    home.after(500);
    home.whole_box();
    assert_eq!(home.message(), "a draft");
}

/// S8, D5: with reduced motion or a still scene all is there at once.
#[gpui::test]
fn with_nothing_to_move_all_is_there_at_once(cx: &mut TestAppContext) {
    for reduced in [true, false] {
        let mut home = Home::new(cx);
        home.moving();
        home.cx.update(|_, cx| match reduced {
            true => cx.set_reduce_motion(true),
            false => backdrop::set_motion(Motion::Still, cx),
        });
        home.closes_all();
        assert!(home.rose());
        home.whole_box();
        assert_eq!(home.painted(IDEAS, ui::popover_bg()).unwrap().1, 1.);
        let (question, send) = (home.bounds(QUESTION), home.bounds(SEND));
        home.frames();
        assert_eq!(home.frames(), 0);
        home.after(3000);
        assert_eq!((home.bounds(QUESTION), home.bounds(SEND)), (question, send));
        // Sending moves nothing either.
        home.types("fix");
        home.keys("enter");
        home.redraw();
        home.sides_settle();
        let up = home.bounds(BOX);
        home.after(1000);
        assert_eq!(home.bounds(BOX), up);
        assert!(!home.rose());
    }
}

/// S6: the first message takes the box up to its place in one move, and the
/// session's card shows.
#[gpui::test]
fn the_first_message_takes_the_box_up(cx: &mut TestAppContext) {
    for width in [1500., 700.] {
        let mut home = Home::new(cx);
        home.resized(width, 1000., 1.);
        home.moving();
        home.closes_all();
        home.after(4000);
        let from = home.bounds(BOX);
        home.types("fix");
        home.keys("enter");
        home.redraw();
        home.sides_settle();
        let first = home.bounds(BOX);
        assert!((first.top() - from.top()).abs() < px(2.), "{width}");
        // The sides came, and may leave it less.
        let room = home.bounds("command-center").size.width - px(32.);
        let wide = from.size.width.min(room);
        assert!((first.size.width - wide).abs() < px(2.), "{width}");
        assert!(home.shows("command-center-card-0"));
        home.after(100);
        let way = home.bounds(BOX).top();
        assert!(way < first.top());
        home.after(1000);
        let there = home.bounds(BOX);
        assert!(there.top() < way);
        home.redraw();
        assert_eq!(home.bounds(BOX), there);
        // As it is with sessions: at the top, as wide as the rest.
        let screen = home.bounds("command-center");
        assert!((there.top() - screen.top() - px(16.)).abs() < px(1.));
        assert!((there.size.width - screen.size.width + px(32.)).abs() < px(20.));
        assert_eq!(home.message(), "");
        home.types("next");
        assert_eq!(home.message(), "next", "the keyboard stays");
    }
}

/// S7, D1: until it is known the screen is today's, with no rose.
#[gpui::test]
fn until_it_is_known_it_is_as_it_was(cx: &mut TestAppContext) {
    let mut home = Home::unknown(cx);
    home.after(4000);
    assert!(!home.rose());
    home.says("What are you going to do today?");
    assert_eq!(home.talks_to(), "New session in A");
    assert!(home.shows("command-center-new") && !home.shows(IDEAS));
    home.frames();
    assert_eq!(home.frames(), 0);
}

/// S7: then today's box goes little by little before the line is born, not in
/// a jump.
#[gpui::test]
fn the_box_of_before_fades_away(cx: &mut TestAppContext) {
    let mut home = Home::unknown(cx);
    let before = home.bounds(BOX);
    home.known();
    assert!(home.rose());
    // The sides go, so its middle is another one.
    let now = home.bounds(BOX);
    assert_eq!((now.top(), now.size), (before.top(), before.size));
    home.after(100);
    assert_eq!(home.bounds(BOX), now);
    assert!(home.frames() > 0, "it fades");
    home.after(300);
    assert!(home.shows(IDEAS));
    assert!(home.painted(BOX, ui::popover_bg()).is_none());
    home.after(3000);
    home.whole_box();
}

/// S7: the rail goes with the sidebar, not before it: the box never jumps.
#[gpui::test]
fn the_rail_goes_with_the_sidebar(cx: &mut TestAppContext) {
    let mut home = Home::unknown(cx);
    let none = MachineState::Unreachable("none".into());
    home.cx.update(|_, cx| remote::set_this_machine(none, cx));
    // They slide by the real clock, and have hardly begun.
    act(&home.workspace, &mut home.cx, |ws, _, cx| {
        ws.sync_welcomes(cx);
        let now = std::time::Instant::now();
        assert!(ws.rail(ToolPlacement::Right, now) > 0.);
        let later = now + Duration::from_secs(1);
        assert_eq!(ws.rail(ToolPlacement::Right, later), 0.);
    });
}

/// S7: under someone who types, or pressed a key, the box stays whole and
/// goes to its place from where it was. Only the rest arrives.
#[gpui::test]
fn the_box_in_use_never_vanishes(cx: &mut TestAppContext) {
    for typed in [true, false] {
        let mut home = Home::unknown(cx);
        home.types("he");
        if !typed {
            home.keys("backspace backspace");
        }
        home.redraw();
        let before = home.bounds(BOX);
        home.known();
        assert!(home.rose());
        home.whole_box();
        let first = home.bounds(BOX);
        assert!((first.top() - before.top()).abs() < px(2.), "{before:?}");
        assert!((first.size.width - before.size.width).abs() < px(2.));
        assert!(home.painted(IDEAS, ui::popover_bg()).is_none());
        for _ in 0..8 {
            home.types("y");
            home.after(100);
            home.whole_box();
        }
        assert_eq!(home.painted(IDEAS, ui::popover_bg()).unwrap().1, 1.);
        let said = if typed { "heyyyyyyyy" } else { "yyyyyyyy" };
        assert_eq!(home.message(), said);
    }
}

/// D6: the box and the ideas have the opaque ground, and nothing else is
/// painted over the rose.
#[gpui::test]
fn only_the_box_and_the_ideas_cover_the_rose(cx: &mut TestAppContext) {
    let mut home = Home::welcomed(cx, false);
    home.whole_box();
    assert_eq!(home.painted(IDEAS, ui::popover_bg()).unwrap().1, 1.);
    let screen = home.bounds("command-center");
    let (question, ideas) = (home.bounds(QUESTION), home.bounds(IDEAS));
    let beside = gpui_kit::point(question.right() - px(4.), question.top() + px(2.));
    let under = gpui_kit::point(ideas.center().x, (ideas.bottom() + screen.bottom()) / 2.);
    let covers = home.quads().into_iter().filter(|(at, quad)| {
        let seen = quad.background.as_solid().is_none_or(|color| color.a > 0.);
        // The test's window has a ground of its own.
        let window = at.origin == gpui_kit::point(px(0.), px(0.));
        seen && !window && (at.contains(&beside) || at.contains(&under))
    });
    let covers: Vec<_> = covers.map(|(at, _)| at).collect();
    assert!(covers.is_empty(), "{covers:?} over {screen:?}");
}

/// S9: at every size everything is in the screen or a scroll away, and
/// nothing is cut at the sides.
#[gpui::test]
fn everything_is_reached_at_every_size(cx: &mut TestAppContext) {
    let mut home = Home::new(cx);
    let long = "claude-a-model-with-quite-a-long-name-20991231-preview";
    let settings = TestSettings(json!({ "defaultModel": long }).to_string());
    home.cx.update(|_, cx| cx.set_global(settings));
    act(&home.workspace, &mut home.cx, |ws, _, _| {
        ws.spaces[0].name = "a workspace with quite a long name, longer than its room".into();
    });
    home.closes_all();
    for (width, height) in [(1500., 1000.), (1000., 600.), (640., 600.), (480., 600.)] {
        for scale in [0.8, 1., 1.5] {
            home.resized(width, height, scale);
            let what = format!("{width} x {height} at {scale}");
            let screen = home.bounds("command-center");
            let parts = [
                QUESTION,
                BOX,
                IN,
                WITH,
                "command-center-attach",
                SEND,
                IDEAS,
            ];
            for part in parts.into_iter().chain(IDEA) {
                let at = home.bounds(part);
                assert!(at.left() >= screen.left(), "{what}: {part} {at:?}");
                assert!(at.right() <= screen.right(), "{what}: {part} {at:?}");
            }
            let top = home.bounds(QUESTION).top();
            assert!(top >= screen.top(), "{what}: {top:?}");
            assert!(home.bounds(SEND).right() <= home.bounds(BOX).right());
            home.wheel(BOX, -2000.);
            let last = home.bounds(IDEAS).bottom();
            assert!(last <= screen.bottom(), "{what}: {last:?} {screen:?}");
            home.click(IDEA[2]);
            assert_eq!(home.message(), "Run the tests and fix what fails", "{what}");
            home.wheel(BOX, 2000.);
        }
    }
}

/// S9: the keyboard goes through all of it, and brings in sight what it is on.
#[gpui::test]
fn the_keyboard_reaches_the_ideas_in_sight(cx: &mut TestAppContext) {
    let mut home = Home::welcomed(cx, false);
    home.resized(640., 420., 1.);
    // In, attach, Send, and the ideas.
    home.keys("tab tab tab tab");
    home.redraw();
    home.redraw();
    let screen = home.bounds("command-center");
    assert!(home.bounds(IDEA[0]).bottom() <= screen.bottom());
    home.keys("enter");
    assert_eq!(home.message(), "Explain how this project works");
}
