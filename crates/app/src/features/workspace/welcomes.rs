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

impl Workspace {
    /// Whether the Command center shows with nothing open: no tab of any
    /// kind, and no session on any machine, also as last seen on one out of
    /// reach. Once it welcomes, a machine that comes later is no reason to
    /// stop until it lists a session.
    pub(super) fn welcomes(&self, cx: &App) -> Welcomes {
        let machines = remote::get(cx).map_or(&[][..], |state| state.machines());
        if self.home.is_none()
            || self.spaces.iter().any(|space| !space.tabs.is_empty())
            || machines.iter().any(|machine| !machine.sessions.is_empty())
        {
            return Welcomes::No;
        }
        if self.welcomed == Welcomes::Yes || machines.iter().all(remote::Machine::resolved) {
            Welcomes::Yes
        } else {
            Welcomes::Unknown
        }
    }

    /// Keep what it says now, before the window is drawn by it. The sidebar
    /// slides when that takes it away or brings it.
    pub(super) fn sync_welcomes(&mut self, cx: &mut Context<Self>) {
        let was_open = self.navigation_visible();
        self.welcomed = self.welcomes(cx);
        if was_open != self.navigation_visible() {
            self.tabs_sidebar_motion
                .retarget(was_open, cx.reduce_motion());
        }
    }
}

#[cfg(all(test, unix))]
mod tests {
    use gpui_kit::{Entity, TestAppContext, VisualTestContext};
    use pi_rpc::remote::relay::Activity;

    use super::super::all_sessions::tests::{listed, serve};
    use super::super::command_center::tests::{act, change_saved, launched, restored};
    use super::super::{PaneKind, Workspace};
    use super::Welcomes;
    use crate::features::remote::{self, MachineState};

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
