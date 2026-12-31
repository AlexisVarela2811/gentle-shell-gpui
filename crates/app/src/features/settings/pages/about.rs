//! This app's version, license and links, the people behind it (the
//! repository's `CREDITS.md`, built in) and where the third-party licenses
//! are.

use std::sync::LazyLock;

use crate::shared::button::ActionButton;
use gentle_core::credits::{self, Group};
use gpui_kit::assets::IconName;
use gpui_kit::component::{Icon, h_flex};
use gpui_kit::*;

use super::super::{
    app,
    layout::{actions, row, section, section_described, stacked},
};
use crate::shared::{language, ui};

const REPOSITORY: &str = "https://github.com/Gentleman-Programming/gentle-shell-gpui";
const ISSUES: &str = "https://github.com/Gentleman-Programming/gentle-shell-gpui/issues";
/// The README's license notice: MIT, and the trademark terms that go with it.
const LICENSE: &str = "https://github.com/Gentleman-Programming/gentle-shell-gpui#license";
/// The animated scenes' license.
const SCENES_LICENSE: &str = "https://github.com/Gentleman-Programming/gentle-shell-gpui/blob/main/crates/app/themes/scenes/LICENSE";
/// Who made the example themes' pictures, and their license (CC BY-SA 4.0).
const PICTURES_LICENSE: &str = "https://github.com/Gentleman-Programming/gentle-shell-gpui/blob/main/crates/core/themes/examples/IMAGES.md";
/// Every crate built into the app, each under the license crates.io lists.
const DEPENDENCIES: &str =
    "https://github.com/Gentleman-Programming/gentle-shell-gpui/blob/main/Cargo.lock";

static CREDITS: LazyLock<Vec<Group>> =
    LazyLock::new(|| credits::parse(include_str!("../../../../../../CREDITS.md")));

fn link(id: &'static str, label: String, url: &'static str) -> ActionButton {
    ActionButton::new(id)
        .secondary()
        .small()
        .icon(Icon::new(IconName::ExternalLink))
        .label(label)
        .on_click(move |_, _, cx| cx.open_url(url))
}

/// Keep the current editor or sign-in flow open while reading the same guidance.
pub(crate) fn privacy_link(id: &'static str, cx: &App) -> ActionButton {
    link(
        id,
        language::text(cx, "settings.about.use"),
        "https://github.com/Gentleman-Programming/gentle-shell-gpui/blob/c82eb74ff3c660682d7886b7027e320ad9334936/docs/privacy.md#subscription-agents",
    )
    .ghost()
    .xsmall()
    .debug_selector(move || id.into())
}

pub(super) fn about_section(cx: &App) -> Div {
    section(IconName::Info, "Gentle Shell")
        .child(row(
            language::text(cx, "settings.about.version"),
            app::version(cx),
        ))
        .child(row(language::text(cx, "settings.about.license"), "MIT"))
        .child(
            actions()
                .mt_2()
                .child(link(
                    "about-repository",
                    language::text(cx, "settings.about.repository"),
                    REPOSITORY,
                ))
                .child(link(
                    "about-issues",
                    language::text(cx, "settings.about.issues"),
                    ISSUES,
                ))
                .child(link(
                    "about-license",
                    language::text(cx, "settings.about.license"),
                    LICENSE,
                )),
        )
}

pub(super) fn provider_use_section(cx: &App) -> Div {
    section_described(
        IconName::Info,
        language::text(cx, "settings.about.use"),
        language::text(cx, "settings.about.programs"),
    )
    .child(stacked(
        language::text(cx, "settings.about.accounts"),
        Some(language::text(cx, "settings.about.plans").into()),
        div()
            .text_sm()
            .text_color(ui::fg())
            .child(language::text(cx, "settings.about.devices")),
    ))
    .child(stacked(
        language::text(cx, "settings.about.data"),
        Some(language::text(cx, "settings.about.tools").into()),
        div()
            .text_sm()
            .text_color(ui::fg())
            .child(language::text(cx, "settings.about.history")),
    ))
    .child(stacked(
        language::text(cx, "settings.about.policies"),
        Some(language::text(cx, "settings.about.responsibility").into()),
        div()
            .text_sm()
            .text_color(ui::fg())
            .child(language::text(cx, "settings.about.role_terms")),
    ))
    .child(stacked(
        language::text(cx, "settings.about.claude"),
        Some(language::text(cx, "settings.about.claude_accounts").into()),
        h_flex()
            .flex_wrap()
            .gap_2()
            .child(link(
                "claude-terms",
                language::text(cx, "settings.about.claude_terms"),
                "https://code.claude.com/docs/en/legal-and-compliance",
            ))
            .child(link(
                "claude-personal",
                language::text(cx, "settings.about.personal"),
                "https://www.anthropic.com/legal/consumer-terms",
            ))
            .child(link(
                "claude-commercial",
                language::text(cx, "settings.about.commercial"),
                "https://www.anthropic.com/legal/commercial-terms",
            ))
            .child(link(
                "claude-usage",
                language::text(cx, "settings.about.usage_policy"),
                "https://www.anthropic.com/legal/aup",
            ))
            .child(link(
                "anthropic-privacy",
                language::text(cx, "settings.about.anthropic_privacy"),
                "https://www.anthropic.com/legal/privacy",
            )),
    ))
    .child(stacked(
        language::text(cx, "settings.about.antigravity"),
        Some(language::text(cx, "settings.about.improvement").into()),
        h_flex()
            .flex_wrap()
            .gap_2()
            .child(link(
                "google-terms",
                language::text(cx, "settings.about.google_terms"),
                "https://policies.google.com/terms",
            ))
            .child(link(
                "antigravity-terms",
                language::text(cx, "settings.about.antigravity_terms"),
                "https://antigravity.google/terms",
            ))
            .child(link(
                "google-privacy",
                language::text(cx, "settings.about.google_privacy"),
                "https://policies.google.com/privacy",
            )),
    ))
}

/// One labelled group per heading in `CREDITS.md`; a name links to the
/// person's GitHub profile when the file names their account.
pub(super) fn credits_section(cx: &App) -> Div {
    let on_github = language::text(cx, "settings.about.on_github");
    section(
        IconName::Heart,
        language::text(cx, "settings.about.credits"),
    )
    .children(CREDITS.iter().enumerate().map(|(ix, group)| {
        stacked(
            group.title.clone(),
            None,
            h_flex()
                .gap_1()
                .flex_wrap()
                .children(group.people.iter().enumerate().map(|(ix, person)| {
                    match person.login.as_ref().zip(person.profile_url()) {
                        Some((login, url)) => ActionButton::new(("about-credit", ix))
                            .secondary()
                            .small()
                            .label(person.name.clone())
                            .tooltip(format!("@{login} {on_github}"))
                            .on_click(move |_, _, cx| cx.open_url(&url))
                            .into_any_element(),
                        None => div()
                            .px_2()
                            .text_sm()
                            .text_color(ui::fg())
                            .child(person.name.clone())
                            .into_any_element(),
                    }
                })),
        )
        .id(("about-credits", ix))
    }))
}

pub(super) fn third_party_section(cx: &App) -> Div {
    section_described(
        IconName::FileText,
        language::text(cx, "settings.about.third_party.section"),
        language::text(cx, "settings.about.third_party.description"),
    )
    .child(
        actions()
            .mt_2()
            .child(link(
                "about-scenes-license",
                language::text(cx, "settings.about.scenes_license"),
                SCENES_LICENSE,
            ))
            .child(link(
                "about-pictures-license",
                language::text(cx, "settings.about.pictures_license"),
                PICTURES_LICENSE,
            ))
            .child(link(
                "about-dependencies",
                language::text(cx, "settings.about.dependencies"),
                DEPENDENCIES,
            )),
    )
}
