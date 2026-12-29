//! A tab whose session its server put to sleep.
//!
//! A sleeping session has no agent of its own: its conversation stays, it
//! stays listed, and any message a client delivers starts the agent again
//! (`docs/integrations.md`, Hibernation). So the tab may not ask it anything
//! on its own — a poll, a pump, a read a screen wanted, a follow-up to an
//! event — and only the person wakes it: writing to it, answering it, or
//! showing its tab. What the tab may send of itself is
//! [`gentle_core::hibernation::Sleep`], and what it says while it sleeps.

use gpui_kit::*;
use serde_json::json;

use super::SessionView;
use super::state::BackendStatus;
use crate::shared::language;
use gentle_core::backend::Backend;
use gentle_core::hibernation::Sleep;
use gentle_core::remote_machines::Tone;

impl SessionView {
    /// The server session this tab follows, when it follows one: the machine
    /// whose connection carries it, and its id there. A tab with an agent
    /// process of its own (this computer's, a WSL distro's, a container's)
    /// follows none, and nothing sleeps it.
    fn served_session(&self) -> Option<(&str, &str)> {
        match (&self.remote, &self.served) {
            (Some(at), _) => Some((at.machine.as_str(), at.session.as_str())),
            (None, Some(served)) => {
                Some((gentle_core::remote_machines::THIS_MACHINE, served.as_str()))
            }
            (None, None) => None,
        }
    }

    /// Whether a server runs its agent: what it asked may be from before the
    /// tab got there.
    pub(crate) fn follows_a_server(&self) -> bool {
        self.served_session().is_some() && !self.runs_its_own()
    }

    /// Whether the session is asleep, as its server last listed it: no agent
    /// of its own runs, and a message of this tab would start one.
    pub(crate) fn listed_asleep(&self, cx: &App) -> bool {
        self.served_session()
            .is_some_and(|(machine, session)| crate::features::remote::asleep(machine, session, cx))
    }

    /// Whether the session can't be told anything now: its machine is out of
    /// reach, or it waits to attach again. One left asleep there only sleeps.
    pub(crate) fn out_of_reach(&self, cx: &App) -> bool {
        let machine = self.remote.as_ref().map(|at| at.machine.as_str());
        machine.is_some_and(|machine| crate::features::remote::out_of_reach(machine, cx))
            || (self.reconnecting && !self.listed_asleep(cx))
    }

    /// Whether [`Self::load`] can't bring it: [`Self::out_of_reach`], but for
    /// one that only waits to attach again to a machine that is there.
    pub(crate) fn cannot_load(&self, cx: &App) -> bool {
        self.out_of_reach(cx)
            && self
                .served_session()
                .is_none_or(|(machine, _)| crate::features::remote::out_of_reach(machine, cx))
    }

    /// Whether the tab's agent is a process of its own (a WSL distro's, a
    /// custom command's), by the backend it runs on: a restored tab still
    /// keeps the id of the server session it had before. Unknown until a
    /// first start comes up, when no run of it can have finished either.
    fn runs_its_own(&self) -> bool {
        self.remote.is_none()
            && self
                .runs_on
                .as_ref()
                .is_some_and(|backend| *backend != Backend::Local)
    }

    /// Whether its server last listed the session as stopped, failing. Never
    /// for an agent process of the tab's own ([`Self::agent_failed`]).
    fn listed_failed(&self, cx: &App) -> bool {
        !self.runs_its_own()
            && self.served_session().is_some_and(|(machine, session)| {
                crate::features::remote::failed(machine, session, cx)
            })
    }

    /// Since when the session waits for the user, in Unix milliseconds, as
    /// its server last listed it; `None` when it doesn't.
    pub(super) fn listed_waiting_since(&self, cx: &App) -> Option<u64> {
        let (machine, session) = self.served_session().filter(|_| !self.runs_its_own())?;
        let mut machines = crate::features::remote::get(cx)?.machines().iter();
        let machine = machines.find(|found| found.saved.fingerprint == machine)?;
        let info = machine.sessions.iter().find(|info| info.id == session)?;
        let waits = machine.status(info)?.tone == Tone::Waiting;
        info.since.filter(|_| waits)
    }

    /// Whether the tab couldn't start its agent, or its own agent process
    /// stopped, failing. An exit with 0 is no failure, as for a server. The
    /// end of the link to a server's session is none either: its server says
    /// ([`Self::listed_failed`]).
    pub(super) fn agent_failed(&self) -> bool {
        match self.backend.status {
            BackendStatus::Exited(code) => self.runs_its_own() && code != Some(0),
            BackendStatus::Failed(_) | BackendStatus::FolderMissing => true,
            BackendStatus::Starting | BackendStatus::Ready(_) => false,
        }
    }

    /// Whether the session failed, for every place that says so: its agent
    /// ([`Self::agent_failed`], or as its server lists it), or its last turn
    /// ([`Self::turn_error`]).
    pub(crate) fn failed(&self, cx: &App) -> bool {
        self.agent_failed() || self.turn_error().is_some() || self.listed_failed(cx)
    }

    /// Why it failed, when it did, as its tab says it.
    pub(crate) fn failure(&self, cx: &App) -> Option<String> {
        if self.agent_failed() {
            return Some(match &self.backend.status {
                BackendStatus::Failed(why) => why.clone(),
                BackendStatus::FolderMissing => format!(
                    "{}: {}",
                    language::text(cx, "session.view.folder_missing"),
                    self.cwd.display()
                ),
                _ => self.stopped_card_text(cx)?.1,
            });
        }
        if self.listed_failed(cx) {
            let (machine, session) = self.served_session()?;
            let mut machines = crate::features::remote::get(cx)?.machines().iter();
            let machine = machines.find(|found| found.saved.fingerprint == machine)?;
            let info = machine.sessions.iter().find(|info| info.id == session)?;
            return Some(super::command_center::listed_failure(info, cx));
        }
        self.turn_error().map(str::to_string)
    }

    /// Take what the server last listed of the session: asleep, or awake.
    /// Only changes reach the view; a listed wake settles the ask this tab
    /// had on its way.
    pub(crate) fn set_asleep(&mut self, asleep: bool, cx: &mut Context<Self>) {
        if self.asleep == asleep {
            return;
        }
        self.asleep = asleep;
        self.waking = None;
        cx.notify();
    }

    /// How the session stands for what this tab may ask of itself, and for
    /// what it says under the conversation.
    pub(crate) fn sleep(&self) -> Sleep {
        Sleep::listed(self.asleep.then_some(true), self.waking.is_some())
    }

    /// Whether a request the tab makes on its own — a poll, a pump, a read a
    /// screen asked for, a follow-up to what the backend said — may be sent.
    pub(crate) fn asks_on_its_own(&self) -> bool {
        self.sleep().asks_on_its_own()
    }

    /// Once a frame, from the workspace: take what the session's machine last
    /// listed of it, and, while the conversation is on screen, wake it. Only
    /// changes send anything, so a sleeping session is woken once per show
    /// and never asked anything else.
    pub(crate) fn sync_sleep(&mut self, on_screen: bool, cx: &mut Context<Self>) {
        let asleep = self.listed_asleep(cx);
        self.set_asleep(asleep, cx);
        if !asleep || !on_screen {
            self.wake_asked = false;
        }
        // A message the person sent it goes with the snapshot of an attach,
        // shown or not.
        if self.reconnecting && (on_screen || self.backend.pending_prompt.is_some()) {
            self.attach_deferred(false, cx);
            return;
        }
        if !on_screen {
            return;
        }

        if !self.wake_asked && self.sleep().wakes_on_show() {
            self.ask_to_wake(cx);
        }
    }

    /// The connection may still be down, or the normal reattach may already
    /// be awaiting its snapshot. Only send an attach, which wakes the
    /// session, if the reconnect deliberately left this follower out;
    /// whether it did. `again` is the user asking once more, after an attach
    /// that nothing answered.
    pub(super) fn attach_deferred(&mut self, again: bool, cx: &mut Context<Self>) -> bool {
        let attached = self.served_session().is_some_and(|(machine, session)| {
            crate::features::remote::attach_deferred(machine, session, again, cx)
        });
        if attached && self.asleep {
            self.start_waking(cx);
        }
        attached
    }

    /// Whether [`Self::load`] attaches it again.
    pub(super) fn attaches_when_asked(&self, cx: &App) -> bool {
        self.served_session().is_some_and(|(machine, session)| {
            crate::features::remote::attaches_when_asked(machine, session, cx)
        })
    }

    /// Keep a silent relay from leaving the wake indicator on indefinitely.
    /// The last listing and the once-per-show gate still apply after expiry.
    fn start_waking(&mut self, cx: &mut Context<Self>) -> u64 {
        self.wake_attempt += 1;
        let attempt = self.wake_attempt;
        self.wake_asked = true;
        self.waking = Some(attempt);
        let deadline = cx
            .background_executor()
            .timer(crate::features::remote::WAKE_WAIT);
        cx.spawn(async move |this, cx| {
            deadline.await;
            let _ = this.update(cx, |this, cx| {
                if this.waking == Some(attempt) {
                    this.waking = None;
                    cx.notify();
                }
            });
        })
        .detach();
        cx.notify();
        attempt
    }

    /// Ask the session to wake: any request the server delivers starts its
    /// agent again, so the cheapest one the app reads — the state it already
    /// knows how to apply — is what asks.
    fn ask_to_wake(&mut self, cx: &mut Context<Self>) {
        if self.link().is_none() {
            return;
        }
        let attempt = self.start_waking(cx);
        self.request(json!({"type": "get_state"}), cx, move |this, result, _| {
            if this.wake_attempt != attempt {
                return;
            }
            this.waking = None;
            if let Some(state) = this.report(result) {
                this.apply_state(&state);
            }
        });
    }
}
