//! Whether the Command center welcomes: nothing is open anywhere, so there
//! is nothing to put in the panels at its sides.

use super::*;
use crate::features::remote;

/// What [`Workspace::welcomes`] says.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum Welcomes {
    Yes,
    No,
    /// A machine hasn't said yet which sessions it has.
    #[default]
    Unknown,
}

/// What reads the `settings.json` of the agents that run for `cwd`.
#[cfg(not(all(test, unix)))]
fn agent_settings(cwd: PathBuf, _: &App) -> impl FnOnce() -> Option<String> + Send + 'static {
    use crate::features::backend;
    move || backend::agent_settings(&backend::for_tab(&cwd))
}

#[cfg(all(test, unix))]
fn agent_settings(cwd: PathBuf, cx: &App) -> impl FnOnce() -> Option<String> + Send + 'static {
    let settings = cx.try_global::<TestSettings>();
    let settings = settings.map(|it| it.0.replace("{cwd}", &cwd.to_string_lossy()));
    move || settings
}

/// What the agents' `settings.json` says in a test, which never reads the one
/// of whoever runs it. `{cwd}` is the folder they are read for.
#[cfg(all(test, unix))]
pub(super) struct TestSettings(pub String);

#[cfg(all(test, unix))]
impl Global for TestSettings {}

#[cfg(all(test, unix))]
pub(super) struct TestConnected(pub bool);

#[cfg(all(test, unix))]
impl Global for TestConnected {}

impl Workspace {
    /// Whether the Command center shows with nothing open: no tab of any
    /// kind, no session on any machine, also as last seen on one out of
    /// reach, and no terminal on another one. Once it welcomes, a machine that comes later is no reason to
    /// stop until it lists a session. Nor does it welcome before the setup
    /// screen would open over it.
    pub(super) fn welcomes(&self, cx: &App) -> Welcomes {
        if self.home.is_none() || !self.nothing_open(cx) {
            return Welcomes::No;
        }
        let machines = remote::get(cx).map_or(&[][..], |state| state.machines());
        let known = !self.checking_setup && machines.iter().all(remote::Machine::resolved);
        if self.welcomed == Welcomes::Yes || known {
            Welcomes::Yes
        } else {
            Welcomes::Unknown
        }
    }

    fn nothing_open(&self, cx: &App) -> bool {
        let machines = remote::get(cx).map_or(&[][..], |state| state.machines());
        self.spaces.iter().all(|space| space.tabs.is_empty())
            && machines.iter().all(|machine| {
                let terminals = machine.terminals.as_ref();
                machine.sessions.is_empty()
                    && (machine.saved.is_this_machine() || terminals.is_none_or(Vec::is_empty))
            })
    }

    /// Keep what it says now, before the window is drawn by it. The sidebar
    /// and the rails slide when that takes them away or brings them, and the Command center
    /// greets.
    pub(super) fn sync_welcomes(&mut self, cx: &mut Context<Self>) {
        let was_open = self.navigation_visible();
        let had_rails = self.welcomed != Welcomes::Yes;
        self.welcomed = self.welcomes(cx);
        if had_rails != (self.welcomed != Welcomes::Yes) {
            self.rails_motion.retarget(had_rails, cx.reduce_motion());
        }
        if was_open != self.navigation_visible() {
            self.tabs_sidebar_motion
                .retarget(was_open, cx.reduce_motion());
        }
        let Some((view, _)) = &self.command_center else {
            return;
        };
        let welcomes = self.welcomed == Welcomes::Yes && self.selected_machine.is_none();
        let (nothing_open, covers) = (self.nothing_open(cx), self.overlay.is_some());
        let begins = view.update(cx, |view, cx| {
            view.follow_welcomes(welcomes, nothing_open, covers, cx)
        });
        let read = self.default_model_read.as_ref();
        let elsewhere = || read.is_some_and(|(cwd, _)| *cwd != self.new_session_cwd(cx));
        if begins || welcomes && elsewhere() {
            self.read_default_model(cx);
        }
    }

    /// The folder the Command center's new session starts in, as far as this
    /// computer knows.
    pub(super) fn new_session_cwd(&self, cx: &App) -> PathBuf {
        let view = self.command_center.as_ref().map(|(view, _)| view.read(cx));
        let into = view.and_then(|view| view.new_session_in());
        let mut spaces = self.spaces.iter();
        let space = spaces.find(|space| into == Some(&all_sessions::space_site(space).id));
        space.map_or_else(|| self.active_cwd(cx), |space| space.root.clone())
    }

    /// Read the welcome's model and provider again as a screen that can
    /// change them leaves, closed or replaced by another.
    pub(super) fn recheck_welcome(&mut self, cx: &mut Context<Self>) {
        if self.welcomed == Welcomes::Yes
            && self.selected_machine.is_none()
            && matches!(
                &self.overlay,
                Some((
                    Overlay::Providers(_)
                        | Overlay::Profiles(_)
                        | Overlay::Settings(_)
                        | Overlay::Onboarding(_)
                        | Overlay::Welcome(_),
                    _
                ))
            )
        {
            self.read_default_model(cx);
        }
    }

    /// Tell the welcome the default model of a new session, read off the UI
    /// thread from where its agent will run.
    pub(super) fn read_default_model(&mut self, cx: &mut Context<Self>) {
        let Some((view, _)) = self.command_center.as_ref() else {
            return;
        };
        view.update(cx, |view, cx| view.set_connected(None, cx));
        let view = view.downgrade();
        let cwd = self.new_session_cwd(cx);
        #[cfg(all(test, unix))]
        let answer = cx.try_global::<TestConnected>().map(|it| it.0);
        #[cfg(not(all(test, unix)))]
        let answer = None;
        let signed_in = matches!(
            &self.overlay,
            Some((Overlay::Providers(view), _)) if view.read(cx).local_subscription()
        );
        let connected = if cfg!(test) {
            Task::ready(signed_in.then_some(true).or(answer))
        } else {
            let folder = cwd.clone();
            cx.background_executor().spawn(async move {
                use crate::features::{backend, setup};
                if backend::for_tab(&folder) != gentle_core::backend::Backend::Local {
                    return None;
                }
                signed_in.then_some(true).or_else(setup::welcome_connected)
            })
        };
        let settings = agent_settings(cwd.clone(), cx);
        let read = cx.background_executor().spawn(async move {
            let settings = serde_json::from_str(&settings()?).ok()?;
            gentle_core::agent_settings::default_model(&settings)
        });
        let tell = cx.spawn(async move |_, cx| {
            let model = read.await.map(|found| found.model);
            let _ = view.update(cx, |view, cx| view.set_model(model, cx));
            let connected = connected.await;
            let _ = view.update(cx, |view, cx| view.set_connected(connected, cx));
        });
        self.default_model_read = Some((cwd, tell));
    }
}

#[cfg(all(test, unix))]
mod tests {
    use gentle_core::remote_machines::SshAddress;
    use gpui_kit::{Entity, TestAppContext, VisualTestContext};
    use pi_rpc::remote::plain;
    use pi_rpc::remote::relay::Activity;

    use super::super::all_sessions::tests::{listed, pair, serve};
    use super::super::command_center::tests::{act, change_saved, launched, restored};
    use super::super::{PaneKind, Workspace};
    use super::Welcomes;
    use crate::features::remote::{self, MachineState, SavedMachine, TerminalInfo};

    /// The Command center with no tab, and the machines not read yet.
    fn nothing_open(cx: &mut TestAppContext) -> (Entity<Workspace>, VisualTestContext) {
        let (workspace, mut cx, _) = launched(cx);
        act(&workspace, &mut cx, |ws, _, cx| {
            ws.spaces.iter_mut().for_each(|space| space.tabs.clear());
            cx.notify();
        });
        (workspace, cx)
    }

    fn says(workspace: &Entity<Workspace>, cx: &mut VisualTestContext) -> Welcomes {
        act(workspace, cx, |_, _, cx| cx.notify());
        workspace.read_with(cx, |ws, cx| ws.welcomes(cx))
    }

    /// D1: only at the Command center, and with no tab of any kind.
    #[gpui_kit::test]
    fn it_welcomes_at_the_command_center_with_no_tab(cx: &mut TestAppContext) {
        let (workspace, mut cx) = nothing_open(cx);
        assert_eq!(says(&workspace, &mut cx), Welcomes::Yes);
        act(&workspace, &mut cx, |ws, window, cx| {
            ws.leave_command_center(window, cx)
        });
        assert_eq!(says(&workspace, &mut cx), Welcomes::No);

        for kind in [PaneKind::Agent, PaneKind::Terminal, PaneKind::Canvas] {
            let (workspace, mut cx, _) = restored(&mut cx);
            act(&workspace, &mut cx, |ws, window, cx| {
                ws.spaces[0].tabs.truncate(1);
                ws.spaces[1].tabs.clear();
                change_saved(ws, 11, |pane| pane.kind = kind);
                ws.show_command_center(window, cx);
            });
            assert_eq!(says(&workspace, &mut cx), Welcomes::No, "{kind:?}");
        }
    }

    /// D1: it isn't known while this computer's server starts, or before it
    /// lists its sessions. One that can't be reached has nothing to wait for.
    #[gpui_kit::test]
    fn it_waits_for_every_machine_to_list_or_fail(cx: &mut TestAppContext) {
        let why = || "no server".to_owned();
        for (state, expected) in [
            (MachineState::Connecting, Welcomes::Unknown),
            (MachineState::Connected, Welcomes::Unknown),
            (MachineState::Unreachable(why()), Welcomes::Yes),
            (MachineState::Refused(why()), Welcomes::Yes),
        ] {
            let (workspace, mut cx, _) = launched(cx);
            act(&workspace, &mut cx, |ws, _, cx| {
                remote::load(None, None, false, cx);
                remote::set_this_machine(state.clone(), cx);
                ws.spaces.iter_mut().for_each(|space| space.tabs.clear());
            });
            assert_eq!(says(&workspace, &mut cx), expected, "{state:?}");
        }
    }

    /// D1: a session on any machine is one, also as last seen on a machine
    /// that is out of reach.
    #[gpui_kit::test]
    fn a_session_on_any_machine_is_no_welcome(cx: &mut TestAppContext) {
        let quiet = || vec![listed("quiet", Activity::Idle, None)];
        for (here, there) in [(quiet(), vec![]), (vec![], quiet())] {
            let (workspace, mut cx) = nothing_open(cx);
            let served = serve(here, there, &mut cx);
            assert_eq!(says(&workspace, &mut cx), Welcomes::No);
            cx.update(|_, cx| {
                for machine in [
                    gentle_core::remote_machines::THIS_MACHINE,
                    &served.1.fingerprint,
                ] {
                    let why = MachineState::Unreachable("no route".into());
                    remote::set_machine_state(machine, why, cx);
                }
            });
            assert_eq!(says(&workspace, &mut cx), Welcomes::No);
        }
    }

    /// S7: a terminal left on another machine is listed in the sidebar, so
    /// it stays; so is one of this computer's by another of its addresses.
    #[gpui_kit::test]
    fn a_terminal_on_another_machine_is_no_welcome(cx: &mut TestAppContext) {
        let (workspace, mut cx) = nothing_open(cx);
        let served = serve(Vec::new(), Vec::new(), &mut cx);
        assert_eq!(says(&workspace, &mut cx), Welcomes::Yes);
        for (terminals, expected) in [(vec!["shell"], Welcomes::No), (Vec::new(), Welcomes::Yes)] {
            let left = terminals.into_iter().map(|terminal| TerminalInfo {
                terminal: terminal.into(),
                cwd: "/srv/box".into(),
            });
            let left = left.collect();
            cx.update(|_, cx| remote::set_terminal_list(&served.1.fingerprint, left, cx));
            assert_eq!(says(&workspace, &mut cx), expected);
        }

        let mut hello = plain::hello();
        hello["instance"] = "run".into();
        let there = served.1.fingerprint.as_str();
        let _ends = [gentle_core::remote_machines::THIS_MACHINE, there].map(|machine| {
            let (ours, theirs) = pair();
            cx.update(|_, cx| remote::reconnect(machine, Some(ours), &hello, cx));
            theirs
        });
        let left = vec![TerminalInfo {
            terminal: "shell".into(),
            cwd: "/srv/box".into(),
        }];
        cx.update(|_, cx| remote::set_terminal_list(there, left, cx));
        assert_eq!(says(&workspace, &mut cx), Welcomes::No);
    }

    /// The shells of a machine that offers terminals are listed apart from its
    /// sessions: until then none listed doesn't mean none. A listing that
    /// fails has nothing more to wait for.
    #[gpui_kit::test]
    fn it_waits_for_the_terminals_of_every_machine(cx: &mut TestAppContext) {
        let (workspace, mut cx, _) = launched(cx);
        // The connections read on their own threads.
        cx.executor().allow_parking();
        let saved = SavedMachine::over_ssh(&SshAddress::parse("ssh://me@box").unwrap());
        let there = saved.fingerprint.clone();
        let (ours, _theirs) = pair();
        act(&workspace, &mut cx, |ws, _, cx| {
            remote::load(None, None, false, cx);
            remote::set_this_machine(MachineState::Unreachable("no server".into()), cx);
            let mut hello = plain::hello();
            hello["terminalSessions"] = true.into();
            remote::serve_machine(saved, ours, &hello, Vec::new(), cx);
            ws.spaces.iter_mut().for_each(|space| space.tabs.clear());
        });
        assert_eq!(says(&workspace, &mut cx), Welcomes::Unknown);
        cx.update(|_, cx| remote::fail_terminal_list(&there, cx));
        assert_eq!(says(&workspace, &mut cx), Welcomes::Yes);
    }

    /// D1: once it welcomes, a machine that connects doesn't make it blink;
    /// its first session ends it.
    #[gpui_kit::test]
    fn a_machine_that_comes_later_does_not_make_it_blink(cx: &mut TestAppContext) {
        let (workspace, mut cx) = nothing_open(cx);
        let _none = serve(Vec::new(), Vec::new(), &mut cx);
        assert_eq!(says(&workspace, &mut cx), Welcomes::Yes);
        for state in [MachineState::Connecting, MachineState::Connected] {
            cx.update(|_, cx| remote::set_this_machine(state.clone(), cx));
            assert_eq!(says(&workspace, &mut cx), Welcomes::Yes, "{state:?}");
        }
        let _some = serve(
            vec![listed("first", Activity::Working, None)],
            Vec::new(),
            &mut cx,
        );
        assert_eq!(says(&workspace, &mut cx), Welcomes::No);
    }
}
