//! Which providers have credentials, as the active agent tab's Gentle Shell
//! knows them (`get_auth_status`, Gentle Shell 5.0.0): status only, never a
//! value, from Pi's model registry in memory. It fills Models › Sign-ins and
//! the Setup & requirements provider check. A Shell without the method keeps
//! the reads of `auth.json`, `models.json` and the environment.

use gentle_core::backend::Backend;
use gpui_kit::*;
use pi_rpc::desktop_rpc::{AuthStatus, AuthType, DesktopMethod};
use pi_rpc::remote::relay::Agent;

use super::SettingsView;
use super::claude::ClaudeAuth;
use super::snapshot::Snapshot;
use crate::features::session::{ReadOutcome, ReadRequest, ReadSupport, ReadTicket};
use crate::shared::language;

/// Gentle Shell's answer and the read in flight.
#[derive(Default)]
pub(super) struct SignIns {
    pub(super) status: Option<AuthStatus>,
    ticket: Option<ReadTicket>,
    /// Asked while the tab's probe had not answered.
    awaiting: bool,
}

/// Models › Sign-ins as `(provider, kind)`, like the `auth.json` read:
/// only the providers with credentials.
pub(super) fn sign_ins_of(status: &AuthStatus) -> Vec<(String, String)> {
    status
        .configured()
        .map(|entry| {
            let kind = match entry.kind {
                Some(AuthType::OAuth) => "oauth",
                Some(AuthType::ApiKey) => "api_key",
                None => "?",
            };
            (entry.provider.clone(), kind.to_string())
        })
        .collect()
}

impl SettingsView {
    /// Ask the active tab's Gentle Shell which providers have credentials,
    /// when it advertises `get_auth_status`.
    pub(super) fn ask_sign_ins(&mut self, cx: &mut Context<Self>) {
        let Some(session) = self.session.clone() else {
            return;
        };
        match session.read(cx).read_support(DesktopMethod::GetAuthStatus) {
            ReadSupport::Rpc => {}
            ReadSupport::NotReady => {
                self.sign_ins.awaiting = true;
                return;
            }
            ReadSupport::Legacy => {
                self.sign_ins.awaiting = false;
                return;
            }
        }
        self.sign_ins.awaiting = false;
        if self.sign_ins.ticket.is_some() {
            return;
        }
        if let Ok(ticket) =
            session.update(cx, |session, cx| session.read(ReadRequest::AuthStatus, cx))
        {
            self.sign_ins.ticket = Some(ticket);
        }
    }

    /// The tab changed: a probe that answered, or the `get_auth_status`
    /// answer. A failed read keeps the files' read.
    pub(super) fn sign_ins_changed(&mut self, cx: &mut Context<Self>) {
        if self.sign_ins.awaiting {
            let decided = self.session.as_ref().is_some_and(|session| {
                session.read(cx).read_support(DesktopMethod::GetAuthStatus) != ReadSupport::NotReady
            });
            if decided {
                self.ask_sign_ins(cx);
            }
            return;
        }
        let (Some(ticket), Some(session)) = (self.sign_ins.ticket, self.session.clone()) else {
            return;
        };
        let Some(outcome) = session.update(cx, |session, _| session.take_read(ticket)) else {
            return;
        };
        self.sign_ins.ticket = None;
        if let ReadOutcome::AuthStatus(status) = outcome {
            self.sign_ins.status = Some(status);
            self.adopt_shell(cx);
        }
    }

    /// The subscriptions signed in on this computer, by name, when the tab's
    /// agents run on it: what its server says, else what `claude` says
    /// itself, else what Setup found.
    fn subscriptions(&self, s: &Snapshot, cx: &App) -> Vec<String> {
        let session = self.session.as_ref().map(|session| session.read(cx));
        let here = session.map_or_else(
            || crate::features::backend::for_tab(&self.cwd) == Backend::Local,
            |session| session.runs_here(),
        );
        let found = self.setup.read(cx).subscriptions();
        let signed_in = |agent: Agent| {
            let id = agent.provider();
            let said = session.and_then(|session| session.signed_in_here(agent));
            let known = || match &s.claude_code {
                Some(ClaudeAuth::SignedIn(_)) if agent == Agent::Claude => true,
                Some(ClaudeAuth::NotSignedIn) if agent == Agent::Claude => false,
                _ => found.iter().any(|known| known == id),
            };
            (said.unwrap_or_else(known)).then(|| language::provider_name(cx, id))
        };
        let all = Agent::ALL.into_iter().filter(|_| here);
        all.filter_map(signed_in).collect()
    }

    /// What Models › Sign-ins says.
    pub(super) fn sign_ins_text(&self, s: &Snapshot, cx: &App) -> String {
        let mut all: Vec<_> = (s.sign_ins.iter())
            .map(|(provider, kind)| format!("{provider} ({kind})"))
            .collect();
        all.extend(self.subscriptions(s, cx));
        match all.is_empty() {
            true => language::text(cx, "settings.models.none"),
            false => all.join(", "),
        }
    }

    /// Hand what the tab's server says of Antigravity to the same check.
    pub(super) fn adopt_antigravity(&self, cx: &mut Context<Self>) {
        let session = self.session.as_ref().map(|session| session.read(cx));
        let said = session.and_then(|session| session.signed_in_here(Agent::Antigravity));
        if let Some(signed_in) = said {
            self.setup
                .update(cx, |setup, cx| setup.adopt_antigravity(signed_in, cx));
        }
    }

    /// Hand the registry's answer to Setup & requirements' provider check.
    pub(super) fn adopt_sign_ins(&self, cx: &mut Context<Self>) {
        let Some(status) = &self.sign_ins.status else {
            return;
        };
        let configured: Vec<&str> = status
            .configured()
            .map(|entry| entry.provider.as_str())
            .collect();
        self.setup
            .update(cx, |setup, cx| setup.adopt_signed_in(&configured, cx));
    }
}

#[cfg(test)]
mod tests {
    use pi_rpc::desktop_rpc::{AuthSource, AuthStatus, AuthType, ProviderAuth};

    use super::sign_ins_of;

    fn provider(id: &str, kind: Option<AuthType>) -> ProviderAuth {
        ProviderAuth {
            provider: id.into(),
            display_name: id.into(),
            configured: kind.is_some(),
            kind,
            source: kind.map(|_| AuthSource::Stored),
        }
    }

    /// The doc's answer: only the provider with credentials is a sign-in,
    /// with its kind, as the `auth.json` read showed it.
    #[test]
    fn only_configured_providers_are_sign_ins() {
        let status = AuthStatus {
            providers: vec![
                provider("anthropic", Some(AuthType::OAuth)),
                provider("groq", Some(AuthType::ApiKey)),
                provider("openai-codex", None),
            ],
            truncated: false,
        };
        assert_eq!(
            sign_ins_of(&status),
            vec![
                ("anthropic".to_string(), "oauth".to_string()),
                ("groq".to_string(), "api_key".to_string()),
            ]
        );
    }
}

#[cfg(all(test, unix))]
#[path = "tests/subscriptions.rs"]
mod subscription_tests;
