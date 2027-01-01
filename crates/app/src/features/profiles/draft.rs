//! Draft edits to the shown profile's routes (`RoutingTablePanel`
//! `setModel` / `setThinking` / `toggleTier`): nothing is written until Save.

use gentle_core::profiles::{self, Job, is_of_run_agent, normalize_model_id, parse_model_ref};
use gpui_kit::*;

use super::{ProfilesView, Tone, supported_levels};
use crate::shared::language;

fn on_antigravity(model: &str) -> bool {
    model.starts_with("antigravity/")
}

/// Whether `model` can do a review, which has no tools: Antigravity can't start
/// without its own.
pub(super) fn can_review(model: &str) -> bool {
    !on_antigravity(model)
}

impl ProfilesView {
    /// Whether `agent` is one of the reviews.
    fn is_review(&self, agent: &str) -> bool {
        let jobs = self.jobs();
        let reviews = jobs.iter().find(|(job, _)| *job == Job::Review);
        reviews.is_some_and(|(_, agents)| agents.iter().any(|name| name == agent))
    }

    /// Whether row `key` is only of reviews.
    pub(super) fn only_reviews(&self, key: &str) -> bool {
        self.target_keys(key).iter().all(|key| self.is_review(key))
    }

    /// Whether a review among `agents` has a model that can't do it.
    pub(super) fn has_broken_review(&self, agents: &[String]) -> bool {
        agents.iter().any(|agent| {
            let model = self.draft.get(agent).and_then(|e| e.model.as_deref());
            self.is_review(agent) && model.is_some_and(|model| !can_review(model))
        })
    }

    /// Whether the native reviews (RDD) don't run in a session with this
    /// profile: none starts from an orchestrator on Antigravity.
    pub(super) fn skips_rdd(&self) -> bool {
        let orchestrator = self.draft.orchestrator();
        let model = orchestrator.and_then(|e| e.model.as_deref());
        model.is_some_and(on_antigravity)
    }

    /// Whether the tab's session, which says its models, has none of
    /// `model`'s provider.
    fn is_not_here(&self, model: &str) -> bool {
        let provider = |id: &str| id.split_once('/').map(|(provider, _)| provider.to_string());
        let of = provider(model);
        self.session.is_some()
            && !self.models.is_empty()
            && !self.models.iter().any(|m| Some(&m.provider) == of.as_ref())
    }

    pub(super) fn set_model(&mut self, key: &str, model: Option<String>, cx: &mut Context<Self>) {
        let mut keys = self.target_keys(key);
        let mut trouble = None;
        if let Some(model) = model.as_deref().filter(|model| is_of_run_agent(model)) {
            let all = keys.len();
            keys.retain(|key| can_review(model) || !self.is_review(key));
            if keys.is_empty() {
                self.say(
                    language::text(cx, "profiles.say.reviews_refused"),
                    Tone::Bad,
                );
                cx.notify();
                return;
            }
            trouble = if self.is_not_here(model) {
                Some("profiles.say.not_here_note")
            } else if keys.len() < all {
                Some("profiles.say.reviews_keep_note")
            } else {
                None
            };
        }
        let models = self.models.clone();
        let levels = |model: Option<&str>| supported_levels(&models, model);
        profiles::set_model(&mut self.draft, &keys, model.as_deref(), &levels);
        let label = model.unwrap_or_else(|| self.inherit_label(key, cx));
        let selected = self.selected.clone().unwrap_or_default();
        self.say(
            format!(
                "{}{}{}{}{selected}.{}",
                Self::row_label(key, cx),
                language::text(cx, "profiles.say.model_mid"),
                label,
                language::text(cx, "profiles.say.kept_suffix"),
                trouble.map_or_else(String::new, |note| language::text(cx, note)),
            ),
            if trouble.is_some() {
                Tone::Warn
            } else {
                Tone::Info
            },
        );
        cx.notify();
    }

    pub(super) fn set_thinking(
        &mut self,
        key: &str,
        thinking: Option<String>,
        cx: &mut Context<Self>,
    ) {
        let keys = self.target_keys(key);
        let models = self.models.clone();
        let levels = |model: Option<&str>| supported_levels(&models, model);
        profiles::set_thinking(&mut self.draft, &keys, thinking.as_deref(), &levels);
        let selected = self.selected.clone().unwrap_or_default();
        let level = thinking.unwrap_or_else(|| language::text(cx, "profiles.say.inherit_level"));
        self.say(
            format!(
                "{}{}{}{}{selected}.",
                Self::row_label(key, cx),
                language::text(cx, "profiles.say.effort_mid"),
                level,
                language::text(cx, "profiles.say.kept_suffix"),
            ),
            Tone::Info,
        );
        cx.notify();
    }

    /// Whether every agent of row `key` whose model offers Fast has it on;
    /// `None` when none does, and the row has no switch.
    pub(super) fn row_fast(&self, key: &str) -> Option<bool> {
        profiles::fast_state(&self.draft, &self.target_keys(key), &|model| {
            self.fast_capable(Some(model))
        })
    }

    /// The row's Fast switch: on every agent of it whose model offers Fast.
    pub(super) fn set_fast(&mut self, key: &str, on: bool, cx: &mut Context<Self>) {
        let keys = self.target_keys(key);
        let models = self.models.clone();
        let offers = |model: &str| {
            models
                .iter()
                .any(|choice| choice.route_id() == model && choice.supports_fast())
        };
        profiles::set_fast(&mut self.draft, &self.stored, &keys, on, &offers);
        let selected = self.selected.clone().unwrap_or_default();
        let (tier, note) = if on {
            (
                language::text(cx, "profiles.cell.fast"),
                language::text(cx, "profiles.say.fast_note"),
            )
        } else {
            (language::text(cx, "profiles.cell.standard"), String::new())
        };
        self.say(
            format!(
                "{}: {tier}{}{selected}.{note}",
                Self::row_label(key, cx),
                language::text(cx, "profiles.say.kept_suffix"),
            ),
            Tone::Info,
        );
        cx.notify();
    }

    /// Discard: the profile as it is saved.
    pub(super) fn discard(&mut self, cx: &mut Context<Self>) {
        self.reset_draft();
        self.status = None;
        cx.notify();
    }

    pub(super) fn open_custom(&mut self, key: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.custom_target = Some(key.to_string());
        let current = self
            .draft
            .get(key)
            .and_then(|e| e.model.clone())
            .unwrap_or_default();
        self.custom_input.update(cx, |s, cx| {
            s.set_value(current, window, cx);
            s.focus(window, cx);
        });
        cx.notify();
    }

    pub(super) fn submit_custom(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(key) = self.custom_target.take() else {
            return;
        };
        let answer = self.custom_input.read(cx).value().trim().to_string();
        self.custom_input
            .update(cx, |s, cx| s.set_value("", window, cx));
        if answer.is_empty() {
            self.say(language::text(cx, "profiles.say.no_custom"), Tone::Info);
        } else if let Some(model) = normalize_model_id(&answer)
            // One of theirs written only up to its provider is no model.
            && (!is_of_run_agent(&model) || parse_model_ref(&model).is_some())
        {
            self.set_model(&key, Some(model), cx);
        } else {
            self.say(language::text(cx, "profiles.say.custom_invalid"), Tone::Bad);
        }
        cx.notify();
    }
}
