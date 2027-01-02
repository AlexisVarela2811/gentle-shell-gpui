//! Providers: sign in to model providers (OAuth or API key) without a terminal.
//! This file keeps the view's types and constructor; children add `impl`s.
//! For a tab following another machine's session it signs in on that
//! machine, with its own helper and credentials (`remote::open_login`). The
//! user's own Claude and Antigravity are two more, with a sign-in of their own.

use std::path::PathBuf;

use gentle_core::backend::Backend;
use gpui_kit::component::input::{InputEvent, InputState};
use gpui_kit::*;
use pi_rpc::remote::relay::Agent;
use pi_rpc::{AuthPrompt, ProviderInfo};

use crate::shared::language;

mod flow_view;
mod list;
mod login;
mod render;

pub enum ProvidersEvent {
    Close,
    /// Credentials changed; sessions should reload their models: this
    /// computer's (`None`), or those of the machine whose key it is.
    Changed(Option<String>),
    /// Somebody signed in to Claude or Antigravity, or installed it, there:
    /// only their models are others.
    AgentChanged(Option<String>),
    /// Agents run in a backend: sign in there, in a terminal in this folder
    /// with this command typed (`gentle-shell`, then `/login`).
    Terminal(PathBuf, String),
    /// The machine's server can't sign in there: a terminal there instead,
    /// to run `gentle-shell` and `/login` in.
    MachineTerminal(crate::features::remote::OpenTerminal),
}

/// The other machine whose credentials the screen is about: a tab follows
/// one of its sessions.
pub(crate) struct OnMachine {
    /// Its key fingerprint.
    pub fingerprint: String,
    pub name: String,
}

struct Flow {
    provider: String,
    /// The program that signs in, or is installed, when it is one of its own.
    agent: Option<Agent>,
    install: bool,
    /// A code was given already.
    answered: bool,
    log: Vec<String>,
    auth_url: Option<(String, Option<String>)>,
    device: Option<(String, String)>,
    prompt: Option<(u64, AuthPrompt)>,
    finished: Option<Result<(), String>>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    Manage,
    Login,
    Logout,
}

pub struct ProvidersView {
    mode: Mode,
    pending_logout: Option<ProviderInfo>,
    helper: Option<login::Helper>,
    error: Option<String>,
    /// Why the list has only some.
    notice: Option<String>,
    /// What to sign in to, or install, as soon as the list is there.
    start: Option<Agent>,
    /// It was opened for that, from a conversation, which is where the person
    /// goes back to.
    straight: bool,
    providers: Vec<ProviderInfo>,
    filter: Entity<InputState>,
    answer: Entity<InputState>,
    secret: Entity<InputState>,
    flow: Option<Flow>,
    /// The keyboard cursor in a sign-in choice (`Select` prompt); it starts
    /// on the provider's default option.
    option_cursor: usize,
    /// Takes the keyboard while a sign-in choice is shown, so its arrows,
    /// Enter, 1–9 and Esc land here.
    focus: FocusHandle,
    /// Where the folder's agents run, when not on this computer: they sign in
    /// there (`/login` in a terminal), not with this computer's helper.
    remote: Option<(PathBuf, Backend)>,
    /// The other machine it signs in on, when the tab follows one of its
    /// sessions; with why it can't, when its server is from before that or
    /// it isn't connected.
    machine: Option<(OnMachine, Option<String>)>,
    _io: Task<()>,
    _subscriptions: Vec<Subscription>,
}

impl EventEmitter<ProvidersEvent> for ProvidersView {}

impl ProvidersView {
    pub fn new(cwd: PathBuf, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let backend = crate::features::backend::for_tab(&cwd);
        Self::for_agent(cwd, backend, window, cx)
    }

    /// The screen for an agent, on the backend it runs on, even if the
    /// saved backend for newly opened agents has since changed.
    pub(crate) fn for_agent(
        cwd: PathBuf,
        backend: Backend,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        Self::with_backend(cwd, backend, Mode::Manage, window, cx)
    }

    /// The command uses the originating agent's backend, even if the saved
    /// backend for newly opened agents has since changed.
    pub(crate) fn for_command(
        cwd: PathBuf,
        backend: Backend,
        logout: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let mode = if logout { Mode::Logout } else { Mode::Login };
        Self::with_backend(cwd, backend, mode, window, cx)
    }

    /// For a tab following a session of `machine`: its providers, signed
    /// in and out there (`logout`: `Some(true)` for `/logout`, `Some(false)`
    /// for `/login`, `None` for the screen itself); `start` as for
    /// [`Self::starting`].
    pub(crate) fn for_machine(
        machine: OnMachine,
        logout: Option<bool>,
        start: Option<Agent>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let mode = match logout {
            None => Mode::Manage,
            Some(false) => Mode::Login,
            Some(true) => Mode::Logout,
        };
        let mut this = Self::blank(mode, window, cx).starting(start);
        this.start_on_machine(machine, window, cx);
        this
    }

    /// It goes straight to sign in to `agent`, or to install it.
    pub(crate) fn starting(mut self, agent: Option<Agent>) -> Self {
        self.start = agent;
        self.straight = agent.is_some();
        self
    }

    /// The other machine it signs in on, when it does.
    #[cfg(test)]
    pub(crate) fn machine(&self) -> Option<&str> {
        self.machine.as_ref().map(|(m, _)| m.fingerprint.as_str())
    }

    /// The backend its agent runs on, when that isn't this computer.
    #[cfg(test)]
    pub(crate) fn remote_backend(&self) -> Option<&Backend> {
        self.remote.as_ref().map(|(_, backend)| backend)
    }

    /// Whether a new terminal opens where the agent runs: it uses the
    /// folder's current backend, and the agent may run on an older one.
    pub(crate) fn offers_terminal(&self) -> bool {
        self.mode == Mode::Manage
            && self
                .remote
                .as_ref()
                .is_some_and(|(cwd, backend)| crate::features::backend::for_tab(cwd) == *backend)
    }

    fn with_backend(
        cwd: PathBuf,
        backend: Backend,
        mode: Mode,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut this = Self::blank(mode, window, cx);
        match backend {
            Backend::Local => this.start(cwd, window, cx),
            choice => this.remote = Some((cwd, choice)),
        }
        this
    }

    fn blank(mode: Mode, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let filter = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(language::text(cx, "providers.search.placeholder"))
        });
        let answer = cx.new(|cx| InputState::new(window, cx));
        let secret = cx.new(|cx| InputState::new(window, cx).masked(true));
        let submit_on_enter = |this: &mut Self,
                               _: &Entity<InputState>,
                               event: &InputEvent,
                               window: &mut Window,
                               cx: &mut Context<Self>| {
            if let InputEvent::PressEnter { .. } = event {
                this.submit_answer(window, cx);
            }
        };
        let subscriptions = vec![
            cx.subscribe_in(&secret, window, submit_on_enter),
            cx.subscribe_in(&filter, window, |_, _, _: &InputEvent, _, cx| cx.notify()),
            cx.subscribe_in(&answer, window, submit_on_enter),
        ];
        Self {
            mode,
            pending_logout: None,
            helper: None,
            error: None,
            notice: None,
            start: None,
            straight: false,
            providers: Vec::new(),
            filter,
            answer,
            secret,
            flow: None,
            option_cursor: 0,
            focus: cx.focus_handle(),
            remote: None,
            machine: None,
            _io: Task::ready(()),
            _subscriptions: subscriptions,
        }
    }
}
