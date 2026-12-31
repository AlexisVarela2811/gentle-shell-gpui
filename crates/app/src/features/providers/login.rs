//! Login-helper IO and sign-in flow state: spawning the helper (this
//! computer's, or another machine's for a tab following one of its
//! sessions), applying its messages, and starting, answering or cancelling
//! a flow.

use std::path::PathBuf;

use gentle_core::agent_help::{Need, need, page_to_open};
use gentle_core::list_nav;
use gentle_core::login_options::default_option;
use gpui_kit::component::input::InputState;
use gpui_kit::*;
use pi_rpc::remote::relay::Agent;
use pi_rpc::{
    AuthEvent, AuthPrompt, LoginHelper, LoginMessage, LoginRequest, PromptOption, ProviderInfo,
};

use crate::features::remote::{self, RemoteLogin};
use crate::features::workspace::CloseOverlay;

use super::{Flow, OnMachine, ProvidersEvent, ProvidersView};
use crate::shared::language;

/// The sign-in helper the screen drives: this computer's, or the one
/// another machine runs for it.
pub(super) enum Helper {
    Here(LoginHelper),
    Machine(RemoteLogin),
}

impl Helper {
    fn request(&self, request: &LoginRequest) -> anyhow::Result<()> {
        match self {
            Self::Here(helper) => helper.request(request),
            Self::Machine(login) => login.request(request),
        }
    }
}

type Started = anyhow::Result<(Helper, async_channel::Receiver<LoginMessage>)>;

impl ProvidersView {
    /// Resolving the launcher can wait on the login-shell PATH probe, and
    /// spawning starts Node: both run on the background executor.
    pub(super) fn start(&mut self, cwd: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        #[cfg(test)]
        if cx
            .try_global::<crate::features::session::InertTestBackend>()
            .is_some()
        {
            return;
        }
        self._io = cx.spawn_in(window, async move |this, cx| {
            let (helper, rx) = cx
                .background_executor()
                .spawn(async move {
                    // With the folders of the server that runs their sessions.
                    let server = crate::features::sessions::server_dir();
                    let harness = server.unwrap_or_else(std::env::temp_dir).join("harness");
                    let homes = pi_rpc::this_computer_homes();
                    LoginHelper::spawn(pi_rpc::resolve_backend(&cwd), &homes, harness)
                })
                .await;
            Self::listen(Ok((Helper::Here(helper), rx)), this, cx).await;
        });
    }

    /// Sign in on `machine`, with its own helper, when its server can;
    /// else say why, by its name.
    pub(super) fn start_on_machine(
        &mut self,
        machine: OnMachine,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let target = remote::login_target(&machine.fingerprint, &machine.name, self.start, cx);
        let name = machine.name.clone();
        let target = match target {
            Ok(target) => {
                self.machine = Some((machine, None));
                target
            }
            Err(why) => {
                self.machine = Some((machine, Some(why)));
                return;
            }
        };
        let unoffered = match self.start {
            Some(_) => "providers.agent.older",
            None => "providers.machine.unoffered",
        };
        let unoffered = language::text(cx, unoffered).replace("{}", &name);
        let silent = language::text(cx, "providers.machine.silent").replace("{}", &name);
        self._io = cx.spawn_in(window, async move |this, cx| {
            let started = remote::open_login(target, unoffered, silent, cx)
                .await
                .map(|(login, rx)| (Helper::Machine(login), rx));
            Self::listen(started, this, cx).await;
        });
    }

    /// Take the helper `started`, or say why there is none, ask it for its
    /// providers and apply what it says until it ends or the screen goes.
    async fn listen(started: Started, this: WeakEntity<Self>, cx: &mut AsyncWindowContext) {
        let rx = this.update(cx, |this, cx| {
            cx.notify();
            match started {
                Ok((helper, rx)) => {
                    let _ = helper.request(&LoginRequest::List);
                    this.helper = Some(helper);
                    Some(rx)
                }
                Err(error) => {
                    this.error = Some(format!("{error:#}"));
                    None
                }
            }
        });
        let Ok(Some(rx)) = rx else { return };
        while let Ok(message) = rx.recv().await {
            if this
                .update_in(cx, |this, window, cx| this.handle(message, window, cx))
                .is_err()
            {
                break;
            }
        }
    }

    /// The machine whose key the credentials are under, when not this
    /// computer's.
    fn machine_key(&self) -> Option<String> {
        self.machine.as_ref().map(|(m, _)| m.fingerprint.clone())
    }

    fn handle(&mut self, message: LoginMessage, window: &mut Window, cx: &mut Context<Self>) {
        match message {
            LoginMessage::Ready => {}
            LoginMessage::Notice(why) => self.notice = Some(why),
            LoginMessage::Providers(mut list) => {
                for row in &mut list {
                    if Agent::of_provider(&row.id).is_some() {
                        row.name = language::provider_name(cx, &row.id);
                    }
                }
                self.providers = list;
                if let Some(agent) = self.start.take() {
                    let mut rows = self.providers.iter();
                    match rows.find(|row| row.id == agent.provider()).cloned() {
                        // Whether it is there isn't known yet.
                        Some(row) if row.checking => self.start = Some(agent),
                        Some(row) => self.begin(&row, true, window, cx),
                        None => {
                            let name = self.machine.as_ref().map(|(machine, _)| &machine.name);
                            let why = language::text(cx, "providers.agent.older");
                            self.notice = name.map(|name| why.replace("{}", name));
                        }
                    }
                }
            }
            LoginMessage::Prompt { id, prompt } => {
                if let Some(flow) = &mut self.flow
                    && flow.finished.is_none()
                    && (flow.agent.is_none() || matches!(prompt, AuthPrompt::ManualCode { .. }))
                {
                    if let AuthPrompt::Select { options, .. } = &prompt {
                        self.option_cursor =
                            default_option(options.iter().map(|o| o.label.as_str())).unwrap_or(0);
                        self.focus.focus(window, cx);
                    }
                    flow.prompt = Some((id, prompt));
                }
            }
            LoginMessage::PromptDismissed(id) => {
                if let Some(flow) = &mut self.flow
                    && flow.prompt.as_ref().is_some_and(|(p, _)| *p == id)
                {
                    flow.prompt = None;
                }
            }
            LoginMessage::Event(event) => {
                if let Some(flow) = &mut self.flow {
                    match event {
                        AuthEvent::AuthUrl {
                            url,
                            instructions,
                            opened,
                        } => {
                            // An agent's is checked here too, whoever says it.
                            let page = match flow.agent {
                                Some(agent) => page_to_open(agent.program(), &url),
                                None => Some(url),
                            };
                            if let Some(url) = page {
                                // What another machine opened isn't here.
                                if !opened || self.machine.is_some() {
                                    cx.open_url(&url);
                                }
                                flow.auth_url = Some((url, instructions));
                            } else {
                                let why = language::text(cx, "providers.agent.other_page");
                                flow.finished = Some(Err(why));
                                flow.prompt = None;
                                if let Some(helper) = &self.helper {
                                    let _ = helper.request(&LoginRequest::Cancel);
                                }
                            }
                        }
                        // No agent signs in with one.
                        AuthEvent::DeviceCode { .. } if flow.agent.is_some() => {}
                        AuthEvent::DeviceCode {
                            user_code,
                            verification_uri,
                        } => {
                            cx.write_to_clipboard(ClipboardItem::new_string(user_code.clone()));
                            cx.open_url(&verification_uri);
                            flow.device = Some((user_code, verification_uri));
                        }
                        AuthEvent::Info { message } | AuthEvent::Progress { message } => {
                            flow.log.push(message)
                        }
                        AuthEvent::Other => {}
                    }
                }
            }
            LoginMessage::Done => {
                if let Some(flow) = &mut self.flow {
                    flow.finished = Some(Ok(()));
                    flow.prompt = None;
                }
                if let Some(helper) = &self.helper {
                    let _ = helper.request(&LoginRequest::List);
                }
                // This computer's Claude sign-in, only when it changed here.
                if self.machine.is_none() {
                    crate::features::settings::forget_claude_auth();
                }
                let machine = self.machine_key();
                cx.emit(match self.flow.as_ref().and_then(|flow| flow.agent) {
                    Some(_) => ProvidersEvent::AgentChanged(machine),
                    None => ProvidersEvent::Changed(machine),
                });
            }
            LoginMessage::Error(message) => match &mut self.flow {
                Some(flow) => {
                    let agent = flow
                        .agent
                        .filter(|agent| need(agent.program(), &message) == Some(Need::NormalUser));
                    let message = agent.map_or(message, |agent| {
                        let name = language::provider_name(cx, agent.provider());
                        language::text(cx, "session.agent.as_root").replace("{agent}", &name)
                    });
                    // Why it was stopped, over that it stopped.
                    flow.finished.get_or_insert(Err(message));
                    flow.prompt = None;
                }
                None => self.error = Some(message),
            },
            LoginMessage::Exited => {
                self.helper = None;
                if self.error.is_none() {
                    self.error = Some(language::text(cx, "providers.error.helper_stopped"));
                }
            }
        }
        cx.notify();
    }

    pub(super) fn begin(
        &mut self,
        provider: &ProviderInfo,
        oauth: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(helper) = &self.helper else { return };
        let id = provider.id.clone();
        let login = match provider.install {
            true => LoginRequest::Install { provider: id },
            false => LoginRequest::Login {
                provider: id,
                oauth,
            },
        };
        if let Err(error) = helper.request(&login) {
            self.error = Some(format!("{error:#}"));
            return;
        }
        self.flow = Some(Flow {
            provider: provider.name.clone(),
            agent: Agent::of_provider(&provider.id),
            install: provider.install,
            answered: false,
            log: Vec::new(),
            auth_url: None,
            device: None,
            prompt: None,
            finished: None,
        });
        self.clear_inputs(window, cx);
        cx.notify();
    }

    /// Whether somebody was already signed in to what `flow` installed; `None`
    /// until that is known.
    pub(super) fn installed_signed_in(&self, flow: &Flow) -> Option<bool> {
        let provider = flow.agent?.provider();
        let row = self.providers.iter().find(|row| row.id == provider)?;
        (!row.install && !row.checking).then_some(row.configured)
    }

    /// What was just installed is signed in to next.
    pub(super) fn sign_in_to_installed(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let agent = self.flow.as_ref().and_then(|flow| flow.agent);
        let mut rows = self.providers.iter();
        let row = agent.and_then(|agent| rows.find(|row| row.id == agent.provider()));
        if let Some(row) = row.cloned() {
            self.begin(&row, true, window, cx);
        }
    }

    fn clear_inputs(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        for input in [&self.answer, &self.secret] {
            input.update(cx, |s, cx| s.set_value("", window, cx));
        }
    }

    pub(super) fn active_input(&self) -> &Entity<InputState> {
        match self.flow.as_ref().and_then(|f| f.prompt.as_ref()) {
            Some((_, AuthPrompt::Secret { .. })) => &self.secret,
            _ => &self.answer,
        }
    }

    /// Only the explicit confirmation button may remove stored credentials.
    pub(super) fn confirm_logout(&mut self, cx: &mut Context<Self>) {
        let Some(provider) = self.pending_logout.take() else {
            return;
        };
        if self.remote.is_none()
            && self.providers.iter().any(|p| {
                p.id == provider.id && p.configured && p.source.as_deref() == Some("stored")
            })
            && let Some(helper) = &self.helper
        {
            let _ = helper.request(&LoginRequest::Logout {
                provider: provider.id.clone(),
            });
            if self.machine.is_none() {
                crate::features::settings::forget_claude_auth();
            }
        }
        cx.notify();
    }

    pub(super) fn submit_answer(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let value = self.active_input().read(cx).value().trim().to_string();
        // An agent asks for its code only once: nothing isn't one.
        if value.is_empty() && self.flow.as_ref().is_some_and(|flow| flow.agent.is_some()) {
            return;
        }
        self.respond(value, window, cx);
    }

    pub(super) fn respond(&mut self, value: String, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(helper), Some(flow)) = (&self.helper, &mut self.flow) else {
            return;
        };
        let Some((id, _)) = flow.prompt.take() else {
            return;
        };
        flow.answered = true;
        let _ = helper.request(&LoginRequest::Answer { id, value });
        self.clear_inputs(window, cx);
        cx.notify();
    }

    fn select_options(&self) -> Option<&[PromptOption]> {
        match self.flow.as_ref()?.prompt.as_ref()? {
            (_, AuthPrompt::Select { options, .. }) if !options.is_empty() => Some(options),
            _ => None,
        }
    }

    /// ↑/↓, Enter and 1–9 in a sign-in choice, as in the extension dialogs.
    pub(super) fn on_option_key(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let m = &event.keystroke.modifiers;
        if m.platform || m.control || m.alt {
            return;
        }
        let Some(options) = self.select_options() else {
            return;
        };
        let n = options.len();
        let cursor = self.option_cursor.min(n - 1);
        let chosen = match event.keystroke.key.as_str() {
            "up" | "down" => {
                self.option_cursor = list_nav::cycle(cursor, n, event.keystroke.key == "down");
                None
            }
            "enter" => Some(options[cursor].id.clone()),
            digit => match digit.parse::<usize>() {
                Ok(d) if (1..=9).contains(&d) && d <= n => Some(options[d - 1].id.clone()),
                _ => return,
            },
        };
        cx.stop_propagation();
        match chosen {
            Some(id) => self.respond(id, window, cx),
            None => cx.notify(),
        }
    }

    /// Esc while a sign-in choice is shown cancels the sign-in and goes back
    /// to the providers; otherwise it closes the screen as usual.
    pub(super) fn on_close_overlay(
        &mut self,
        _: &CloseOverlay,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.select_options().is_some() {
            self.cancel_flow(cx);
        } else {
            cx.propagate();
        }
    }

    pub(super) fn cancel_flow(&mut self, cx: &mut Context<Self>) {
        if let (Some(helper), Some(flow)) = (&self.helper, &self.flow)
            && flow.finished.is_none()
        {
            if let Some((id, _)) = &flow.prompt {
                let _ = helper.request(&LoginRequest::CancelPrompt { id: *id });
            }
            let _ = helper.request(&LoginRequest::Cancel);
        }
        self.flow = None;
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use super::super::{Flow, Mode, ProvidersView};
    use gpui_kit::{Entity, TestAppContext, VisualTestContext};
    use pi_rpc::remote::relay::Agent;
    use pi_rpc::{AuthEvent, LoginMessage, ProviderInfo};
    use serde_json::json;

    fn drawn(cx: &mut TestAppContext) -> (Entity<ProvidersView>, &mut VisualTestContext) {
        cx.update(gpui_kit::init);
        cx.add_window_view(|window, cx| ProvidersView::blank(Mode::Manage, window, cx))
    }

    /// The label of the button `id`, as a screen reader gets it.
    fn label(cx: &mut VisualTestContext, id: &str) -> Option<String> {
        cx.simulate_accessibility_activation();
        cx.run_until_parked();
        let tree = cx.update(|window, _| window.debug_a11y_tree_json());
        let tree: serde_json::Value = serde_json::from_str(&tree.unwrap()).unwrap();
        let mut nodes = tree["nodes"].as_object().unwrap().values();
        let named = |id: &str, node: &serde_json::Value| {
            let name = node["element_id"].as_str().unwrap_or_default();
            name.contains(id) && node["aria"]["role"] == "Button"
        };
        let node = nodes.find(|node| named(id, node))?;
        node["aria"]["label"].as_str().map(Into::into)
    }

    /// Once it ended, well or not, nothing says to finish in the browser.
    #[gpui_kit::test]
    fn an_ended_sign_in_shows_no_page_to_finish_on(cx: &mut TestAppContext) {
        let (view, cx) = drawn(cx);
        let auth_url = || AuthEvent::AuthUrl {
            url: "https://claude.ai/oauth/authorize".into(),
            instructions: Some("Finish there".into()),
            opened: true,
        };
        let device = || AuthEvent::DeviceCode {
            user_code: "AB".into(),
            verification_uri: "https://github.com/login/device".into(),
        };
        for (event, button) in [(auth_url(), "open-url"), (device(), "open-device")] {
            for ends in [LoginMessage::Done, LoginMessage::Error("No".into())] {
                view.update_in(cx, |this, window, cx| {
                    this.flow = Some(Flow {
                        provider: "One".into(),
                        agent: None,
                        install: false,
                        answered: false,
                        log: Vec::new(),
                        auth_url: None,
                        device: None,
                        prompt: None,
                        finished: None,
                    });
                    this.handle(LoginMessage::Event(event.clone()), window, cx);
                });
                assert!(label(cx, button).is_some(), "{button}");
                view.update_in(cx, |this, window, cx| this.handle(ends, window, cx));
                assert_eq!(label(cx, button), None);
            }
        }
    }

    /// Its own words name an option nobody here chose.
    #[gpui_kit::test]
    fn a_sign_in_as_root_says_to_use_a_normal_user(cx: &mut TestAppContext) {
        let (view, cx) = drawn(cx);
        let as_root = "Claude couldn't sign in: --dangerously-skip-permissions cannot be used \
            with root/sudo privileges for security reasons";
        let normal_user = "Anthropic · subscription doesn't work as root or with sudo. Start the \
            app, or the server the session runs on, as a normal user and try again.";
        for (agent, why, says) in [
            (Some(Agent::Claude), as_root, normal_user),
            (Some(Agent::Claude), "No network", "No network"),
            (None, as_root, as_root),
        ] {
            view.update_in(cx, |this, window, cx| {
                this.flow = Some(Flow {
                    provider: "One".into(),
                    agent,
                    install: false,
                    answered: false,
                    log: Vec::new(),
                    auth_url: None,
                    device: None,
                    prompt: None,
                    finished: None,
                });
                this.handle(LoginMessage::Error(why.into()), window, cx);
                let finished = this.flow.as_ref().unwrap().finished.clone();
                assert_eq!(finished, Some(Err(says.into())));
            });
        }
    }

    /// The button of who is signed in says that it does it again.
    #[gpui_kit::test]
    fn who_is_signed_in_is_offered_to_sign_in_again(cx: &mut TestAppContext) {
        let (view, cx) = drawn(cx);
        let row = |id: &str, configured: bool, source: Option<&str>| {
            let oauth = json!({"label": "Subscription", "subscription": true});
            let row = json!({"id": id, "name": id, "configured": configured,
                "source": source, "oauth": oauth});
            serde_json::from_value::<ProviderInfo>(row).unwrap()
        };
        let rows = [
            (row("claude-code", true, None), "Sign in again"),
            (row("antigravity", true, None), "Sign in again"),
            (row("openai-codex", true, Some("stored")), "Sign in again"),
            // A key of the environment is nobody's sign-in.
            (row("anthropic", true, Some("environment")), "Sign in"),
            (row("github-copilot", false, None), "Sign in"),
        ];
        view.update(cx, |this, cx| {
            this.providers = rows.iter().map(|(row, _)| row.clone()).collect();
            cx.notify();
        });
        for (row, says) in &rows {
            let shown = label(cx, &format!("oauth-{}", row.id));
            assert_eq!(shown.as_deref(), Some(*says), "{}", row.id);
        }
        // One notice for the whole list, including Claude account switching.
        use gpui_kit::{px, size};
        cx.update(|_, cx| crate::shared::language::use_for_test("es", cx));
        for (width, rem) in [(480., 16.), (960., 12.8), (900., 24.)] {
            cx.update(|window, _| window.set_rem_size(px(rem)));
            cx.simulate_resize(size(px(width), px(900.)));
            cx.run_until_parked();
            let notice = cx.debug_bounds("providers.agent.claude_use").unwrap();
            let link = cx.debug_bounds("providers-privacy").unwrap();
            assert!(notice.right() <= px(width) - notice.left(), "{notice:?}");
            assert!(notice.size.height > px(2. * rem));
            assert!(notice.bottom() <= link.top());
        }
        assert!(cx.debug_bounds("providers.agent.use").is_none());
        view.update(cx, |this, cx| {
            this.providers = vec![rows[1].0.clone()];
            cx.notify();
        });
        cx.run_until_parked();
        assert!(cx.debug_bounds("providers.agent.claude_use").is_none());
        assert!(cx.debug_bounds("providers.agent.use").is_some());
    }

    /// The page the program opened on this computer isn't opened again.
    #[gpui_kit::test]
    fn a_page_opened_here_already_is_only_shown(cx: &mut gpui::TestAppContext) {
        cx.update(gpui_kit::init);
        let page = "https://claude.ai/oauth/authorize?code=true";
        let view = cx.add_window(|window, cx| ProvidersView::blank(Mode::Login, window, cx));
        for (opened, opens) in [(true, None), (false, Some(page))] {
            view.update(cx, |this, window, cx| {
                this.flow = Some(Flow {
                    provider: "Claude".into(),
                    agent: Some(Agent::Claude),
                    install: false,
                    answered: false,
                    log: Vec::new(),
                    auth_url: None,
                    device: None,
                    prompt: None,
                    finished: None,
                });
                let event = AuthEvent::AuthUrl {
                    url: page.into(),
                    instructions: None,
                    opened,
                };
                this.handle(LoginMessage::Event(event), window, cx);
                let shown = this.flow.as_ref().and_then(|flow| flow.auth_url.as_ref());
                assert_eq!(shown.map(|(url, _)| url.as_str()), Some(page));
            })
            .unwrap();
            assert_eq!(cx.opened_url().as_deref(), opens);
        }
    }
}
