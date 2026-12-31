//! The composer's model picker: trigger, searchable list and its keys.

use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::Input;
use gpui_kit::component::popover::Popover;
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::component::{ActiveTheme as _, Icon, Sizable as _, Size, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::features::session::SessionView;
use crate::features::session::state::{BackendStatus, MissingModels, ModelInfo};
use crate::shared::language;
use crate::shared::ui;
use gentle_core::agent_help::{Need, need};
use gentle_core::transcript::format_tokens;
use pi_rpc::remote::relay::Agent;

impl SessionView {
    fn filtered_models(&self, cx: &App) -> Vec<ModelInfo> {
        let query = self.model_search.read(cx).value().trim().to_lowercase();
        // One header per provider: the current and default models lead
        // with their provider's whole group instead of splitting it. Grouped
        // before the search, so the providers keep that order in any search.
        gentle_core::profiles::group_by_provider(self.ordered_models(), |m| m.provider.clone())
            .into_iter()
            .filter(|m| {
                query.is_empty()
                    || m.name.to_lowercase().contains(&query)
                    || m.id.to_lowercase().contains(&query)
                    || m.provider.to_lowercase().contains(&query)
                    || (language::provider_name(cx, &m.provider).to_lowercase()).contains(&query)
            })
            .collect()
    }

    /// Why the models of `missing` aren't in the list, and what to do.
    pub(in crate::features::session) fn missing_says(
        &self,
        missing: &MissingModels,
        cx: &App,
    ) -> String {
        let agent = Agent::of_provider(&missing.provider);
        if agent.and_then(|agent| need(agent.program(), &missing.why)) == Some(Need::NormalUser) {
            let name = language::provider_name(cx, &missing.provider);
            return language::text(cx, "session.agent.as_root").replace("{agent}", &name);
        }
        if !missing.sign_in {
            return language::text(cx, "session.picker.not_listed").replace("{why}", &missing.why);
        }
        let here = gentle_core::remote_machines::THIS_MACHINE;
        match self.remote.as_ref().filter(|at| at.machine != here) {
            Some(at) => language::text(cx, "session.picker.sign_in_on")
                .replace("{machine}", &at.machine_name),
            None => language::text(cx, "session.picker.sign_in_here"),
        }
    }

    /// The providers whose models are missing that the search finds, by the
    /// name people read or by its id. None while the list is on its way.
    fn filtered_missing(&self, cx: &App) -> Vec<MissingModels> {
        let query = self.model_search.read(cx).value().trim().to_lowercase();
        let missing = self.models.missing.iter().filter(|missing| {
            let name = language::provider_name(cx, &missing.provider);
            name.to_lowercase().contains(&query) || missing.provider.contains(&query)
        });
        missing.filter(|_| self.models.loaded).cloned().collect()
    }

    /// A provider under the models, with why it has none.
    fn render_missing(&self, missing: &MissingModels, cx: &mut Context<Self>) -> Div {
        let provider = missing.provider.clone();
        let agent = Agent::of_provider(&provider).filter(|_| missing.sign_in);
        let sign_in = agent.map(|agent| {
            let selector = format!("model-sign-in-{provider}");
            let privacy = if agent == Agent::Claude {
                "model-privacy-claude"
            } else {
                "model-privacy-antigravity"
            };
            h_flex()
                .flex_wrap()
                .gap_1()
                .child(
                    div().debug_selector(move || selector.clone()).child(
                        Button::new(SharedString::from(format!("sign-in-{provider}")))
                            .small()
                            .icon(Icon::new(IconName::LogIn))
                            .label(language::text(cx, "providers.sign_in"))
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.set_model_picker(false, window, cx);
                                cx.emit(crate::features::session::SessionEvent::SignIn(agent));
                            })),
                    ),
                )
                .child(crate::features::settings::privacy_link(privacy, cx))
        });
        let selector = format!("model-missing-{provider}");
        v_flex()
            .debug_selector(move || selector.clone())
            .w_full()
            .child(provider_heading(&provider, cx))
            .child(
                v_flex()
                    .px_3()
                    .pb_2()
                    .gap_1p5()
                    .child(
                        div()
                            .text_size(rems(12. / 16.))
                            .text_color(ui::muted())
                            .whitespace_normal()
                            .child(self.missing_says(missing, cx)),
                    )
                    .when(sign_in.is_some(), |column| {
                        let selector = format!("model-use-{provider}");
                        column.child(
                            div()
                                .debug_selector(move || selector.clone())
                                .text_xs()
                                .text_color(ui::muted())
                                .whitespace_normal()
                                .child(language::text(
                                    cx,
                                    if agent == Some(Agent::Claude) {
                                        "providers.agent.claude_use"
                                    } else {
                                        "providers.agent.use"
                                    },
                                )),
                        )
                    })
                    .children(sign_in),
            )
    }

    pub(crate) fn choose_first_model(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.set_model_picker(true, window, cx);
        self.live.welcome_picker = true;
    }

    /// The row `model` is on.
    fn model_row(&self, model: &ModelInfo, cx: &App) -> Option<usize> {
        self.filtered_models(cx).iter().position(|m| m.same(model))
    }

    /// The row an opened list highlights: the session's model, else the first.
    fn first_row(&self, cx: &App) -> usize {
        let current = self.models.current.as_ref();
        current
            .and_then(|current| self.model_row(current, cx))
            .unwrap_or(0)
    }

    /// Offer `available`. A list replaced while the picker shows it keeps
    /// the highlight on its model, which may be on another row now: Enter
    /// picks what is highlighted.
    pub(in crate::features::session) fn offer_models(
        &mut self,
        available: Vec<ModelInfo>,
        cx: &App,
    ) {
        let highlighted = self
            .live
            .model_picker
            .then(|| self.filtered_models(cx))
            .and_then(|models| models.into_iter().nth(self.live.model_cursor));
        self.models.available = available;
        if self.live.model_picker {
            self.live.model_cursor = highlighted
                .and_then(|model| self.model_row(&model, cx))
                .unwrap_or_else(|| self.first_row(cx));
        }
    }

    pub(crate) fn set_model_picker(
        &mut self,
        open: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.live.model_picker == open {
            return;
        }
        self.live.model_picker = open;
        self.live.welcome_picker = false;
        if open {
            // Who signed in since has them now.
            if !self.models.missing.is_empty() {
                self.refresh_models(cx);
            }
            self.live.effort_picker = false;
            self.usage.context_details_open = false;
            self.usage.session_details_expanded = false;
            self.live.model_query.clear();
            self.model_search.update(cx, |state, cx| {
                state.set_value("", window, cx);
                state.focus(window, cx);
            });
            self.live.model_cursor = self.first_row(cx);
            self.want_models_reload(cx);
        } else {
            self.focus_composer(window, cx);
        }
        cx.notify();
    }

    /// The search text changed: highlight the first match again.
    pub(in crate::features::session) fn model_query_changed(&mut self, cx: &mut Context<Self>) {
        let query = self.model_search.read(cx).value().to_string();
        if query != self.live.model_query {
            self.live.model_query = query;
            self.live.model_cursor = 0;
        }
        cx.notify();
    }

    /// ↑/↓/Enter/Esc while the model picker is open. Runs as a keystroke
    /// interceptor so it wins over the focused search field.
    pub(in crate::features::session) fn model_picker_key(
        &mut self,
        keystroke: &Keystroke,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        // Keys typed in a screen over this tab, or in another tab, aren't
        // the picker's.
        if !self.live.model_picker || !self.focus_handle.contains_focused(window, cx) {
            return false;
        }
        let m = &keystroke.modifiers;
        if m.platform || m.control || m.alt {
            return false;
        }
        let models = self.filtered_models(cx);
        let n = models.len();
        let cursor = self.live.model_cursor.min(n.saturating_sub(1));
        match keystroke.key.as_str() {
            "up" | "down" if n > 0 => {
                let next = if keystroke.key == "up" {
                    (cursor + n - 1) % n
                } else {
                    (cursor + 1) % n
                };
                self.live.model_cursor = next;
                // Rows sit between provider headers in the scrolled list.
                let headers = 1 + models[1..=next]
                    .iter()
                    .zip(&models[..next])
                    .filter(|(a, b)| a.provider != b.provider)
                    .count();
                self.live.model_scroll.scroll_to_item(next + headers);
            }
            "enter" => {
                if let Some(model) = models.get(cursor) {
                    self.pick_model(model.clone(), window, cx);
                }
            }
            "escape" => {
                self.set_model_picker(false, window, cx);
                self.live.escape_closed = Some(std::time::Instant::now());
            }
            _ => return false,
        }
        cx.notify();
        true
    }

    fn pick_model(&mut self, model: ModelInfo, window: &mut Window, cx: &mut Context<Self>) {
        let offer = self.live.welcome_picker;
        self.set_model_picker(false, window, cx);
        if self.models.current.as_ref() != Some(&model) {
            self.set_model(model, offer, cx);
        } else if offer && self.next_model(cx).is_none() {
            self.offer_profiles(cx);
        }
    }

    /// The provisional default's label: its name once the catalog lists it,
    /// else the id `settings.json` names.
    fn provisional_label(&self, default: &gentle_core::agent_settings::DefaultModel) -> String {
        self.models
            .available
            .iter()
            .find(|m| {
                m.id == default.model
                    && default
                        .provider
                        .as_ref()
                        .is_none_or(|provider| *provider == m.provider)
            })
            .map_or_else(|| default.model.clone(), |m| m.name.clone())
    }

    /// The agent home's default, which stands in for "No model" while the
    /// backend starts, until `get_state` names the real one.
    fn provisional_model(&self) -> Option<&gentle_core::agent_settings::DefaultModel> {
        match self.backend.status {
            BackendStatus::Starting | BackendStatus::Ready(_) if self.models.current.is_none() => {
                self.models.provisional.shown()
            }
            _ => None,
        }
    }

    /// Whose subscription runs the tab's model, by the name people read; none
    /// for Gentle Shell's. Not every model's own name says it.
    pub(in crate::features::session) fn model_runs_on(&self, cx: &App) -> Option<String> {
        let agent = Agent::of_provider(&self.models.current.as_ref()?.provider)?;
        Some(language::provider_name(cx, agent.provider()))
    }

    /// The model the tab is on, and the one it goes on with once its work
    /// ends.
    pub(in crate::features::session) fn model_label(&self, cx: &App) -> String {
        let now = match (&self.models.current, self.provisional_model()) {
            (Some(model), _) => model.name.clone(),
            (None, Some(default)) => self.provisional_label(default),
            (None, None) => language::text(cx, "session.picker.no_model"),
        };
        match self.next_model(cx) {
            Some(next) => format!("{now} → {next}"),
            None => now,
        }
    }

    pub(super) fn render_model_picker(
        &self,
        narrow: bool,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let weak = cx.entity().downgrade();
        // Muted and turning.
        let provisional = self.provisional_model();
        let next = self.next_model(cx);
        let label = self.model_label(cx);
        let runs_on = self.model_runs_on(cx).filter(|_| next.is_none());
        let dot = self
            .models
            .current
            .as_ref()
            .map_or(ui::faint(), |m| ui::provider_color(&m.provider));
        let trigger = Button::new("model")
            .ghost()
            .xsmall()
            .text_color(if provisional.is_some() {
                ui::muted()
            } else {
                ui::info()
            })
            .tooltip(if let Some(next) = &next {
                language::text(cx, "session.picker.goes_on").replace("{model}", next)
            } else if provisional.is_some() {
                language::text(cx, "session.picker.default_model_waiting")
            } else {
                let choose = language::text(cx, "session.picker.choose_model");
                match &runs_on {
                    Some(name) => format!("{choose} · {name}"),
                    None => choose,
                }
            })
            .map(|button| match provisional {
                Some(_) => button.child(ui::spinner(Size::XSmall, ui::muted())),
                None => button.child(div().size(rems(7. / 16.)).rounded_full().bg(dot)),
            })
            .child(
                div()
                    .min_w_0()
                    .when(narrow, |d| d.max_w(rems(120. / 16.)))
                    .truncate()
                    .child(label),
            )
            // Gives its room up before the model's name does.
            .when_some(runs_on.filter(|_| !narrow), |button, name| {
                button.child(
                    div()
                        .debug_selector(|| "model-runs-on".into())
                        .min_w_0()
                        .flex_shrink(1000.)
                        .truncate()
                        .text_color(ui::muted())
                        .child(format!("· {name}")),
                )
            })
            .dropdown_caret(true);

        // Sorted and searched only while the list shows: the closed picker
        // drew on every frame the conversation did.
        let (models, missing) = if self.live.model_picker {
            (self.filtered_models(cx), self.filtered_missing(cx))
        } else {
            Default::default()
        };
        let cursor = self.live.model_cursor.min(models.len().saturating_sub(1));
        let current = self.models.current.clone();
        let search = self.model_search.clone();
        let has_any = !self.models.available.is_empty();
        let more = self.models.loading_more;
        let loading = models_loading(self.models.loaded && !more, &self.backend.status);
        let (empty_key, show_sign_in) = model_picker_empty_state(loading, has_any);
        // A tab in a backend signs in there: say where.
        let empty_message = match &self.runs_on {
            Some(choice)
                if !has_any && !loading && *choice != gentle_core::backend::Backend::Local =>
            {
                format!(
                    "{} {} {}",
                    language::text(cx, "session.picker.sign_in_there.prefix"),
                    choice.label_text(&|key| language::text(cx, key)),
                    language::text(cx, "session.picker.sign_in_there.suffix"),
                )
            }
            _ => language::text(cx, empty_key),
        };
        let content_weak = weak.clone();
        let scroll = self.live.model_scroll.clone();

        Popover::new("model-picker")
            .anchor(Anchor::BottomLeft)
            .trigger(trigger)
            .open(self.live.model_picker)
            .track_focus(&self.model_search.focus_handle(cx))
            .on_open_change(move |open, window, cx| {
                let _ = weak.update(cx, |this, cx| this.set_model_picker(*open, window, cx));
            })
            .w(rems(380. / 16.))
            .appearance(false)
            .content(move |_, _, cx| {
                let weak = content_weak.clone();
                let missing = weak.update(cx, |this, cx| {
                    let missing = missing
                        .iter()
                        .map(|missing| this.render_missing(missing, cx));
                    missing.collect::<Vec<_>>()
                });
                let missing = missing.unwrap_or_default();
                let sign_in_label = language::text(
                    cx,
                    if has_any {
                        "session.picker.sign_in_another"
                    } else {
                        "session.picker.sign_in_provider"
                    },
                );
                let mut list = v_flex()
                    .id("model-list")
                    .max_h(rems(340. / 16.))
                    .overflow_y_scroll()
                    .track_scroll(&scroll)
                    .px(rems(6. / 16.));
                let mut provider = "";
                for (i, model) in models.iter().enumerate() {
                    if model.provider != provider {
                        provider = &model.provider;
                        list = list.child(provider_heading(provider, cx));
                    }
                    let is_current = current.as_ref().is_some_and(|m| m.same(model));
                    let pick = model.clone();
                    let weak = weak.clone();
                    list = list.child(
                        h_flex()
                            .id(("model-row", i))
                            .role(Role::ListBoxOption)
                            .aria_label(model.name.clone())
                            .aria_selected(is_current)
                            .relative()
                            .w_full()
                            .gap_2()
                            .px_3()
                            .py_1p5()
                            .rounded(rems(ui::ISLAND_ROW / 16.))
                            .cursor_pointer()
                            .hover(|s| s.bg(ui::surface_hover()))
                            .when(i == cursor, |this| this.bg(ui::surface_hover()))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .overflow_hidden()
                                    .text_ellipsis()
                                    .whitespace_nowrap()
                                    .text_size(rems(13. / 16.))
                                    .text_color(if is_current { ui::accent() } else { ui::fg() })
                                    .child(model.name.clone()),
                            )
                            .when(model.context_window > 0, |this| {
                                this.child(
                                    ui::chip(format_tokens(model.context_window), ui::muted())
                                        .border_0()
                                        .rounded_full(),
                                )
                            })
                            .when_some(model.price.clone(), |this, price| {
                                this.child(
                                    div()
                                        .id(("model-price", i))
                                        .tooltip(move |window, cx| {
                                            gpui_kit::component::tooltip::Tooltip::new(
                                                language::text(cx, "session.picker.price"),
                                            )
                                            .build(window, cx)
                                        })
                                        .child(
                                            ui::chip(price, ui::success())
                                                .border_0()
                                                .rounded_full(),
                                        ),
                                )
                            })
                            .when(model.reasoning, |this| {
                                this.child(
                                    ui::chip(
                                        language::text(cx, "session.picker.reasoning"),
                                        ui::petal(),
                                    )
                                    .border_0()
                                    .rounded_full(),
                                )
                            })
                            .when(is_current, |this| {
                                this.child(
                                    Icon::new(IconName::Check)
                                        .xsmall()
                                        .text_color(ui::accent_icon()),
                                )
                            })
                            .on_click(move |_, window, cx| {
                                let _ = weak.update(cx, |this, cx| {
                                    this.pick_model(pick.clone(), window, cx)
                                });
                            })
                            .test_support(),
                    );
                }
                if models.is_empty() && missing.is_empty() {
                    list = list.child(
                        div()
                            .px_3()
                            .py_4()
                            .text_size(rems(12. / 16.))
                            .text_color(ui::faint())
                            .child(empty_message.clone()),
                    );
                }
                list = list.children(missing);
                // With no model at all, the empty list says it.
                if loading && more && has_any {
                    list = list.child(
                        div()
                            .debug_selector(|| "models-loading-more".into())
                            .px_3()
                            .py_2()
                            .text_size(rems(12. / 16.))
                            .text_color(ui::muted())
                            .child(language::text(cx, "session.picker.loading_more")),
                    );
                }
                let sign_in = weak.clone();
                let content = v_flex()
                    .w_full()
                    .font_family(cx.theme().font_family.clone())
                    .text_color(ui::fg())
                    .child(
                        div().p(rems(6. / 16.)).child(
                            h_flex()
                                .items_center()
                                .gap_2()
                                .h(rems(36. / 16.))
                                .px_3()
                                .rounded(rems(ui::ISLAND_ROW / 16.))
                                .bg(ui::well())
                                .child(Icon::new(IconName::Search).xsmall().text_color(ui::faint()))
                                .child(
                                    div()
                                        .debug_selector(|| "session-model-search".into())
                                        .flex_1()
                                        .child(Input::new(&search).appearance(false)),
                                ),
                        ),
                    )
                    .child(div().relative().child(list).vertical_scrollbar(&scroll))
                    .children(show_sign_in.then(|| {
                        div().p(rems(6. / 16.)).child(
                            Button::new("picker-sign-in")
                                .ghost()
                                .small()
                                .w_full()
                                .icon(Icon::new(IconName::LogIn))
                                .label(sign_in_label)
                                .on_click(move |_, window, cx| {
                                    let _ = sign_in.update(cx, |this, cx| {
                                        this.set_model_picker(false, window, cx);
                                        cx.emit(
                                            crate::features::session::SessionEvent::OpenProviders,
                                        );
                                    });
                                }),
                        )
                    }));
                ui::island(cx)
                    .w_full()
                    .child(ui::popover_in(
                        ElementId::Name("model-picker-in".into()),
                        content,
                    ))
                    .into_any_element()
            })
    }
}

/// The name over the models of a provider.
fn provider_heading(provider: &str, cx: &App) -> Div {
    h_flex()
        .gap_1p5()
        .px_2()
        .pt_2()
        .pb_1()
        .child(
            div()
                .size(rems(6. / 16.))
                .rounded_full()
                .bg(ui::provider_color(provider)),
        )
        .child(ui::section_label(language::provider_name(cx, provider)))
}

/// The list is still on its way only while the backend can answer; once it
/// failed or exited, `loaded` would stay `false` for good.
fn models_loading(loaded: bool, status: &BackendStatus) -> bool {
    !loaded && matches!(status, BackendStatus::Starting | BackendStatus::Ready(_))
}

/// The text the list shows while it is empty, as its key, and whether the
/// card offers to sign in to another provider.
fn model_picker_empty_state(loading: bool, has_any: bool) -> (&'static str, bool) {
    if has_any {
        ("session.picker.no_models_match", true)
    } else if loading {
        ("session.picker.loading", false)
    } else {
        ("session.picker.no_models_yet", true)
    }
}

#[cfg(test)]
mod tests {
    use super::{model_picker_empty_state, models_loading};
    use crate::features::session::state::BackendStatus;

    #[test]
    fn model_picker_empty_state_loading() {
        assert_eq!(
            model_picker_empty_state(true, false),
            ("session.picker.loading", false)
        );
    }

    #[test]
    fn model_picker_empty_state_preserves_loaded_and_search_states() {
        assert_eq!(
            model_picker_empty_state(false, false),
            ("session.picker.no_models_yet", true)
        );
        for loading in [false, true] {
            assert_eq!(
                model_picker_empty_state(loading, true),
                ("session.picker.no_models_match", true)
            );
        }
    }

    #[test]
    fn models_loading_only_while_the_backend_can_still_answer() {
        assert!(models_loading(false, &BackendStatus::Starting));
        assert!(!models_loading(true, &BackendStatus::Starting));
        // A backend that never answers must not leave the picker loading.
        assert!(!models_loading(
            false,
            &BackendStatus::Failed("not installed".into())
        ));
        assert!(!models_loading(false, &BackendStatus::Exited(Some(1))));
        assert!(!models_loading(false, &BackendStatus::Exited(None)));
    }
}
