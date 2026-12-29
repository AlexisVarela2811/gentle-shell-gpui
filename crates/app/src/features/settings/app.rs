//! The App section: this app's own version and its updates from GitHub
//! releases.

use crate::shared::button::ActionButton;
use gpui_kit::assets::IconName;
use gpui_kit::component::spinner::Spinner;
use gpui_kit::component::{Icon, Sizable as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use super::layout::{Tone, actions, note, row, section};
use crate::{
    features::app_update,
    shared::{language, ui},
};

fn mb(bytes: u64) -> String {
    format!("{:.1} MB", bytes as f64 / (1024. * 1024.))
}

/// This app's version, flagged when it is a development build.
pub(super) fn version(cx: &App) -> String {
    if app_update::is_dev(app_update::CURRENT) {
        format!(
            "{} ({})",
            app_update::CURRENT,
            language::text(cx, "settings.updates.app.development_build")
        )
    } else {
        app_update::CURRENT.to_string()
    }
}

/// This app's own version and its updates from GitHub releases.
pub(super) fn app_section(cx: &App) -> Div {
    let status = app_update::status(cx).clone();
    let line = |tone: Tone, text: String| div().pt_2().child(note(tone, text));
    let releases_label = language::text(cx, "settings.updates.github_releases");
    let releases_button = |id: &'static str, url: String| {
        ActionButton::new(id)
            .secondary()
            .small()
            .icon(Icon::new(IconName::ExternalLink))
            .label(releases_label.clone())
            .on_click(move |_, _, cx| cx.open_url(&url))
    };
    let state: AnyElement = match &status {
        app_update::Status::Idle if app_update::is_dev(app_update::CURRENT) => line(
            Tone::Info,
            language::text(cx, "settings.updates.app.dev_checks_off"),
        )
        .into_any_element(),
        app_update::Status::Idle => div().into_any_element(),
        app_update::Status::Checking => h_flex()
            .pt_2()
            .gap_2()
            .text_xs()
            .text_color(ui::muted())
            .child(Spinner::new().xsmall().color(ui::accent_icon()))
            .child(language::text(cx, "settings.updates.app.checking"))
            .into_any_element(),
        app_update::Status::UpToDate => line(
            Tone::Success,
            language::text(cx, "settings.updates.app.up_to_date"),
        )
        .into_any_element(),
        app_update::Status::Skipped(version) => line(
            Tone::Info,
            format!(
                "{prefix} {version}. {suffix}",
                prefix = language::text(cx, "settings.updates.app.skipping_prefix"),
                suffix = language::text(cx, "settings.updates.app.skipping_suffix"),
            ),
        )
        .into_any_element(),
        app_update::Status::Available(release)
        | app_update::Status::Failed {
            release: Some(release),
            ..
        } => {
            let problem = match &status {
                app_update::Status::Failed { problem, .. } => Some(problem.clone()),
                _ => None,
            };
            let notes = release.notes_url.clone();
            v_flex()
                .mt_2()
                .p_3()
                .gap_2()
                .rounded_lg()
                .bg(ui::accent().opacity(0.10))
                .child(
                    h_flex()
                        .gap_2()
                        .child(
                            Icon::new(IconName::ArrowUp)
                                .small()
                                .text_color(ui::accent_icon_tinted()),
                        )
                        .child(
                            div()
                                .text_sm()
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(ui::fg())
                                .child(format!(
                                    "{tool} {version} {available}",
                                    tool = "Gentle Shell",
                                    version = release.version,
                                    available =
                                        language::text(cx, "settings.updates.card.available")
                                )),
                        )
                        .child(div().text_xs().text_color(ui::muted()).child(format!(
                            "{} {}",
                            language::text(cx, "settings.updates.card.you_have"),
                            app_update::CURRENT
                        ))),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(ui::muted())
                        .child(language::text(cx, "settings.updates.card.download_note")),
                )
                .when_some(problem.clone(), |d, problem| {
                    d.child(note(Tone::Danger, problem.message))
                })
                .child(
                    actions()
                        .mt_1()
                        .child(
                            ActionButton::new("app-update-notes")
                                .secondary()
                                .small()
                                .icon(Icon::new(IconName::ExternalLink))
                                .label(language::text(cx, "settings.updates.release_notes"))
                                .on_click(move |_, _, cx| cx.open_url(&notes)),
                        )
                        .when_some(problem.clone().and_then(|p| p.link), |d, url| {
                            d.child(releases_button("app-update-releases", url))
                        })
                        .child(
                            ActionButton::new("app-update-skip")
                                .secondary()
                                .small()
                                .label(language::text(cx, "settings.updates.card.skip"))
                                .on_click(|_, _, cx| app_update::skip(cx)),
                        )
                        .child(
                            ActionButton::new("app-update-install")
                                .primary()
                                .small()
                                .icon(Icon::new(IconName::ArrowDown))
                                .label(if problem.is_some() {
                                    language::text(cx, "settings.updates.card.try_again")
                                } else {
                                    language::text(cx, "settings.updates.card.install")
                                })
                                .on_click(|_, _, cx| app_update::install(cx)),
                        ),
                )
                .into_any_element()
        }
        app_update::Status::Downloading {
            release,
            done,
            total,
        } => {
            let fraction = total
                .filter(|t| *t > 0)
                .map(|t| (*done as f32 / t as f32).clamp(0., 1.));
            v_flex()
                .mt_2()
                .p_3()
                .gap_2()
                .rounded_lg()
                .bg(ui::accent().opacity(0.10))
                .child(
                    h_flex()
                        .gap_2()
                        .text_xs()
                        .child(Spinner::new().xsmall().color(ui::accent_icon_tinted()))
                        .child(div().flex_1().text_color(ui::fg()).child(format!(
                            "{} Gentle Shell {}…",
                            language::text(cx, "settings.updates.app.downloading"),
                            release.version
                        )))
                        .child(
                            div()
                                .text_size(ui::code_rems(12.))
                                .font_family(ui::mono())
                                .text_color(ui::muted())
                                .child(match total {
                                    Some(total) => format!("{} of {}", mb(*done), mb(*total)),
                                    None => mb(*done),
                                }),
                        ),
                )
                .when_some(fraction, |d, fraction| {
                    d.child(
                        div()
                            .h(px(4.))
                            .w_full()
                            .rounded_full()
                            .bg(ui::well())
                            .child(
                                div()
                                    .h_full()
                                    .w(relative(fraction))
                                    .rounded_full()
                                    .bg(ui::accent()),
                            ),
                    )
                })
                .into_any_element()
        }
        app_update::Status::Installing(release) => h_flex()
            .pt_2()
            .gap_2()
            .text_xs()
            .text_color(ui::muted())
            .child(Spinner::new().xsmall().color(ui::accent_icon()))
            .child(format!(
                "{} Gentle Shell {}…",
                language::text(cx, "settings.updates.app.verified"),
                release.version
            ))
            .into_any_element(),
        app_update::Status::Ready { release, .. } => v_flex()
            .mt_2()
            .p_3()
            .gap_2()
            .rounded_lg()
            .bg(ui::success().opacity(0.10))
            .child(
                h_flex()
                    .gap_2()
                    .child(
                        Icon::new(IconName::CircleCheck)
                            .small()
                            .text_color(ui::success()),
                    )
                    .child(
                        div()
                            .text_sm()
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(ui::fg())
                            .child(format!(
                                "{tool} {version} {installed}",
                                tool = "Gentle Shell",
                                version = release.version,
                                installed = language::text(cx, "settings.updates.app.installed")
                            )),
                    ),
            )
            .child(
                div()
                    .text_xs()
                    .text_color(ui::muted())
                    .child(language::text(cx, "settings.updates.app.restart_note")),
            )
            .child(
                actions().mt_1().child(
                    ActionButton::new("app-update-restart")
                        .primary()
                        .small()
                        .icon(Icon::new(IconName::RotateCw))
                        .label(language::text(cx, "settings.updates.app.restart_now"))
                        .on_click(|_, _, cx| app_update::restart(cx)),
                ),
            )
            .into_any_element(),
        app_update::Status::Failed {
            problem,
            release: None,
        } => v_flex()
            .child(line(Tone::Danger, problem.message.clone()))
            .when_some(problem.link.clone(), |d, url| {
                d.child(actions().child(releases_button("app-update-releases", url)))
            })
            .into_any_element(),
    };
    section(
        IconName::Info,
        language::text(cx, "settings.updates.app.section"),
    )
    .child(row(
        language::text(cx, "settings.updates.app.version"),
        version(cx),
    ))
    .child(state)
    .child(
        actions().mt_2().child(
            ActionButton::new("app-update-check")
                .secondary()
                .small()
                .icon(Icon::new(IconName::RefreshCw))
                .label(language::text(cx, "settings.updates.check"))
                .loading(matches!(status, app_update::Status::Checking))
                .disabled(status.busy())
                .on_click(|_, _, cx| app_update::check(true, cx)),
        ),
    )
}
