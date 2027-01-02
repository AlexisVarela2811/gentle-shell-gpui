//! Provider list: grouping, filtering and one row per provider.

use crate::shared::button::ActionButton;
use gentle_core::provider_region;
use gpui_kit::assets::IconName;
use gpui_kit::component::{Icon, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use pi_rpc::ProviderInfo;

use super::render::{badge, notice};
use super::{Agent, Mode, ProvidersView};
use crate::shared::language;
use crate::shared::ui;

impl ProvidersView {
    /// Only positive evidence from an explicitly opened local sign-in.
    /// A failed model listing also produces an unconfigured row.
    pub(crate) fn local_subscription(&self) -> bool {
        Agent::ALL
            .into_iter()
            .any(|agent| self.signed_in_here(agent))
    }

    /// [`Self::local_subscription`], to `agent`.
    pub(crate) fn signed_in_here(&self, agent: Agent) -> bool {
        self.machine.is_none()
            && self.remote.is_none()
            && (self
                .providers
                .iter()
                .any(|row| row.configured && row.id == agent.provider())
                || self.flow.as_ref().is_some_and(|flow| {
                    flow.agent == Some(agent)
                        && !flow.install
                        && matches!(flow.finished, Some(Ok(())))
                }))
    }

    #[cfg(all(test, unix))]
    pub(crate) fn list_for_test(&mut self, providers: Vec<ProviderInfo>) {
        self.providers = providers;
    }

    pub(super) fn render_list(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let query = self.filter.read(cx).value().to_lowercase();
        let matching = self.providers.iter().filter(|p| {
            (self.mode != Mode::Logout || (p.configured && p.source.as_deref() == Some("stored")))
                && (query.is_empty()
                    || p.name.to_lowercase().contains(&query)
                    || p.id.contains(&query))
        });
        // Signed in first, then subscriptions (what most people sign in
        // with), then everything that only takes an API key.
        let mut groups: [(&'static str, Vec<&ProviderInfo>); 3] = [
            ("providers.group.signed_in", Vec::new()),
            ("providers.group.subscriptions", Vec::new()),
            ("providers.group.api_keys", Vec::new()),
        ];
        let mut use_notice = None;
        for provider in matching {
            match Agent::of_provider(&provider.id) {
                Some(Agent::Claude) => use_notice = Some("providers.agent.claude_use"),
                Some(Agent::Antigravity) if use_notice.is_none() => {
                    use_notice = Some("providers.agent.use");
                }
                _ => {}
            }
            let group = if provider.configured {
                0
            } else if provider.oauth.is_some() || provider.install || provider.checking {
                1
            } else {
                2
            };
            groups[group].1.push(provider);
        }
        groups[1].1.sort_by_key(|p| {
            (
                Agent::of_provider(&p.id).is_none(),
                p.oauth.as_ref().is_some_and(|o| !o.subscription),
            )
        });
        if groups.iter().all(|(_, list)| list.is_empty()) {
            return v_flex()
                .py_8()
                .items_center()
                .gap_1()
                .child(div().text_sm().text_color(ui::muted()).child(
                    if self.mode == Mode::Logout && query.is_empty() {
                        language::text(cx, "providers.empty.nothing_stored")
                    } else {
                        language::text(cx, "providers.empty.no_match")
                    },
                ))
                .child(div().text_xs().text_color(ui::faint()).child(
                    if self.mode == Mode::Logout && query.is_empty() {
                        language::text(cx, "providers.empty.environment_note")
                    } else {
                        language::text(cx, "providers.empty.try_other")
                    },
                ));
        }
        let mut column = v_flex().gap_4();
        if self.mode != Mode::Logout
            && let Some(key) = use_notice
        {
            column = column.child(
                v_flex()
                    .items_start()
                    .child(
                        notice(IconName::Info, ui::muted(), language::text(cx, key))
                            .w_full()
                            .debug_selector(move || key.into()),
                    )
                    .child(crate::features::settings::privacy_link(
                        "providers-privacy",
                        cx,
                    )),
            );
        }
        for (title, list) in groups {
            if list.is_empty() {
                continue;
            }
            let count = list.len();
            let mut rows = Vec::with_capacity(count);
            for (i, provider) in list.into_iter().enumerate() {
                rows.push(self.render_row(provider, i, cx).into_any_element());
            }
            column = column.child(
                v_flex()
                    .gap_1()
                    .child(
                        h_flex()
                            .px_1()
                            .pb_1()
                            .gap_2()
                            .child(ui::section_label(language::text(cx, title)))
                            .child(
                                div()
                                    .text_size(rems(10. / 16.))
                                    .text_color(ui::faint())
                                    .child(count.to_string()),
                            ),
                    )
                    .child(ui::card().p_1().gap_0p5().children(rows)),
            );
        }
        column
    }

    fn render_row(
        &self,
        provider: &ProviderInfo,
        index: usize,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let p = provider.clone();
        let p2 = provider.clone();
        let p3 = provider.clone();
        let p4 = provider.clone();
        let status = match provider.source.as_deref() {
            _ if provider.install => Some(("providers.row.not_installed", ui::muted())),
            _ if provider.checking => Some(("providers.row.checking", ui::muted())),
            _ if !provider.configured => None,
            Some("environment") => Some(("providers.row.env", ui::info())),
            _ => Some(("providers.row.signed_in", ui::success())),
        };
        let status = status.map(|(key, color)| (language::text(cx, key), color));
        // A key of the environment is nobody's sign-in.
        let signed_in = provider.configured && provider.source.as_deref() != Some("environment");
        let sign_in_label = match signed_in {
            true => "providers.sign_in_again",
            false => "providers.sign_in",
        };
        // What a row says under its name: how it is signed in, then where its
        // requests go — the region when the host places it in one, and the
        // host itself. Both stay on the line when both are known.
        let mut details = Vec::with_capacity(3);
        let sign_in = provider
            .oauth
            .as_ref()
            .map(|o| {
                if provider.id == "anthropic" {
                    language::text(cx, "providers.row.anthropic")
                } else {
                    o.label.clone()
                }
            })
            .or_else(|| {
                provider
                    .source
                    .as_deref()
                    .filter(|s| provider.configured && *s != "stored" && *s != "environment")
                    .map(|s| format!("{} {s}", language::text(cx, "providers.row.via_prefix")))
            });
        details.extend(sign_in);
        if let Some(host) = provider.base_url.as_deref().and_then(provider_region::host) {
            details.extend(provider_region::region(host).map(|region| language::text(cx, region)));
            details.push(host.to_string());
        }
        let detail = (!details.is_empty()).then(|| details.join(" · "));
        let row = h_flex()
            // An id, so the row lights up as the pointer enters it.
            .id(SharedString::from(format!("provider-row-{}", provider.id)))
            .debug_selector({
                let id = provider.id.clone();
                move || format!("provider-row-{id}")
            })
            .px_2()
            .py_1p5()
            .gap_3()
            .rounded_lg()
            .hover(|s| s.bg(ui::surface_hover()))
            .child(badge(&provider.name, provider.configured))
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .child(
                        h_flex()
                            .gap_2()
                            .min_w_0()
                            .child(
                                div()
                                    .min_w_0()
                                    .truncate()
                                    .text_sm()
                                    .text_color(ui::fg())
                                    .child(provider.name.clone()),
                            )
                            .when_some(status, |d, (label, color)| {
                                d.child(ui::chip(label, color).flex_shrink_0())
                            }),
                    )
                    .when_some(detail, |d, detail| {
                        d.child(
                            div()
                                .min_w_0()
                                .when(provider.id != "anthropic", |row| row.truncate())
                                .text_xs()
                                .text_color(ui::muted())
                                .child(detail),
                        )
                    }),
            )
            .child(
                h_flex()
                    .flex_shrink_0()
                    .gap_1()
                    .when(provider.install, |d| {
                        let id = SharedString::from(format!("install-{}", provider.id));
                        let selector = id.to_string();
                        d.child(
                            ActionButton::new(id)
                                .debug_selector(move || selector.clone())
                                .small()
                                .icon(Icon::new(IconName::Download))
                                .label(language::text(cx, "providers.install"))
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.begin(&p4, true, window, cx)
                                })),
                        )
                    })
                    .when(self.mode != Mode::Logout && provider.oauth.is_some(), |d| {
                        d.child(
                            ActionButton::new(SharedString::from(format!("oauth-{}", provider.id)))
                                .small()
                                .icon(Icon::new(IconName::LogIn))
                                .label(language::text(cx, sign_in_label))
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.begin(&p, true, window, cx)
                                })),
                        )
                    })
                    .when(
                        self.mode != Mode::Logout
                            && provider.api_key.as_ref().is_some_and(|k| k.interactive),
                        |d| {
                            d.child(
                                ActionButton::new(SharedString::from(format!(
                                    "key-{}",
                                    provider.id
                                )))
                                .small()
                                .icon(Icon::new(IconName::KeyRound))
                                .label(language::text(cx, "providers.row.api_key"))
                                .on_click(cx.listener(
                                    move |this, _, window, cx| this.begin(&p2, false, window, cx),
                                )),
                            )
                        },
                    )
                    .when(
                        self.mode != Mode::Login
                            && provider.configured
                            && provider.source.as_deref() == Some("stored"),
                        |d| {
                            d.child(
                                ActionButton::new(SharedString::from(format!(
                                    "logout-{}",
                                    provider.id
                                )))
                                .small()
                                .ghost()
                                .icon(Icon::new(IconName::LogOut))
                                .tooltip(language::text(cx, "providers.sign_out"))
                                .on_click(cx.listener(
                                    move |this, _, _, cx| {
                                        this.pending_logout = Some(p3.clone());
                                        cx.notify();
                                    },
                                )),
                            )
                        },
                    ),
            );
        ui::appear(
            SharedString::from(format!("provider-{}-{index}", provider.id)),
            row,
        )
    }
}

#[cfg(test)]
mod tests {
    use gpui_kit::TestAppContext;
    use serde_json::json;

    use super::{Agent, Mode, ProviderInfo, ProvidersView};

    fn row(id: &str, configured: bool) -> ProviderInfo {
        serde_json::from_value(json!({
            "id": id, "name": id, "configured": configured,
            "oauth": {"label": id, "subscription": true}
        }))
        .unwrap()
    }

    #[gpui_kit::test]
    fn first_run_only_trusts_positive_subscription_evidence(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let (view, cx) =
            cx.add_window_view(|window, cx| ProvidersView::blank(Mode::Manage, window, cx));
        view.update(cx, |view, _| {
            for id in ["claude-code", "antigravity"] {
                view.providers = vec![row("anthropic", false), row(id, false)];
                assert!(!view.local_subscription());
                view.providers = vec![row("anthropic", false), row(id, true)];
                assert!(view.local_subscription());
                for agent in Agent::ALL {
                    assert_eq!(view.signed_in_here(agent), agent.provider() == id);
                }
            }
        });
    }

    #[gpui_kit::test]
    fn first_run_subscription_precedes_plain_anthropic(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let (view, cx) =
            cx.add_window_view(|window, cx| ProvidersView::blank(Mode::Manage, window, cx));
        view.update(cx, |view, cx| {
            view.providers = vec![row("anthropic", false), row("claude-code", false)];
            cx.notify();
        });
        cx.run_until_parked();
        let claude = cx.debug_bounds("provider-row-claude-code").unwrap();
        let plain = cx.debug_bounds("provider-row-anthropic").unwrap();
        assert!(claude.top() < plain.top());
    }
}
