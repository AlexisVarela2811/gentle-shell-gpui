//! Draft edits to the shown profile's routes (`RoutingTablePanel`
//! `setModel` / `setThinking` / `toggleTier`): nothing is written until Save.

use std::rc::Rc;

use gentle_core::profiles::{
    self, Job, ORCHESTRATOR, is_of_run_agent, normalize_model_id, parse_model_ref,
};
use gpui_kit::*;

use super::{ModelChoice, ProfilesView, Tone, supported_levels};
use crate::shared::language;

impl ProfilesView {
    /// Offer `known` too: the models of the Claude and Antigravity tabs.
    pub(crate) fn know_models(&mut self, known: Vec<ModelChoice>) {
        let models = Rc::make_mut(&mut self.models);
        for model in known {
            if models
                .iter()
                .all(|other| other.route_id() != model.route_id())
            {
                models.push(model);
            }
        }
    }

    /// Whether `run_agent` can run what row `key` sets: the orchestrator is
    /// the tab's own agent, and Gentle Shell runs its reviews itself.
    fn run_agent_runs(&self, key: &str) -> bool {
        let jobs = self.jobs();
        let reviews = jobs.iter().find(|(job, _)| *job == Job::Review);
        self.target_keys(key).iter().all(|key| {
            key != ORCHESTRATOR && !reviews.is_some_and(|(_, agents)| agents.contains(key))
        })
    }

    fn has_run_agent(&self, cx: &App) -> Option<bool> {
        self.session.as_ref()?.read(cx).has_run_agent()
    }

    /// Whether row `key` is offered the providers of `run_agent`.
    pub(super) fn offers_run_agent(&self, key: &str, cx: &App) -> bool {
        self.has_run_agent(cx) == Some(true) && self.run_agent_runs(key)
    }

    pub(super) fn set_model(&mut self, key: &str, model: Option<String>, cx: &mut Context<Self>) {
        let keys = self.target_keys(key);
        let mut trouble = None;
        if model.as_deref().is_some_and(is_of_run_agent) {
            if keys.iter().any(|key| key == ORCHESTRATOR) {
                self.say(language::text(cx, "profiles.say.own_agent"), Tone::Bad);
                cx.notify();
                return;
            }
            trouble = if !self.run_agent_runs(key) {
                Some("profiles.say.reviews_note")
            } else if self.has_run_agent(cx) == Some(false) {
                Some("profiles.say.no_run_agent_note")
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

    /// [`Self::open_custom`] for a model of `provider`, whose id is left to
    /// write.
    pub(super) fn open_custom_of(
        &mut self,
        key: &str,
        provider: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_custom(key, window, cx);
        self.custom_input.update(cx, |input, cx| {
            let start = format!("{provider}/");
            if !input.value().starts_with(&start) {
                input.set_value(start, window, cx);
            }
        });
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
