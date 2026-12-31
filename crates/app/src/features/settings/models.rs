//! Model defaults and provider/profile inventory; actual profile routing
//! remains in the application's dedicated Profiles editor.

use crate::shared::button::ActionButton;
use gpui_kit::assets::IconName;
use gpui_kit::*;

use super::layout::{Tone, actions, note, or_dash, row, section};
use super::snapshot::Snapshot;
use super::{SettingsEvent, SettingsView};
use crate::shared::language;

pub(super) fn models_section(s: &Snapshot, cx: &App) -> Div {
    section(
        IconName::Cpu,
        language::text(cx, "settings.models.defaults.section"),
    )
    .child(row(
        language::text(cx, "settings.models.default_model"),
        or_dash(
            &s.default_model,
            &language::text(cx, "settings.models.default_model_fallback"),
        ),
    ))
    .child(row(
        language::text(cx, "settings.models.default_effort"),
        or_dash(&s.default_thinking, "medium"),
    ))
    .child(row(
        language::text(cx, "settings.models.scoped"),
        if s.enabled_models.is_empty() {
            language::text(cx, "settings.models.all")
        } else {
            s.enabled_models.join(", ")
        },
    ))
}

pub(super) fn providers_section(
    s: &Snapshot,
    sign_ins: String,
    cx: &mut Context<SettingsView>,
) -> Div {
    let none = language::text(cx, "settings.models.none");
    section(
        IconName::Bot,
        language::text(cx, "settings.models.providers.section"),
    )
    .child(row(
        language::text(cx, "settings.models.active_profile"),
        or_dash(&s.active_profile, &none),
    ))
    .child(row(
        language::text(cx, "settings.models.profiles"),
        if s.profiles.is_empty() {
            "—".into()
        } else {
            s.profiles.join(", ")
        },
    ))
    .child(row(
        language::text(cx, "settings.models.sign_ins"),
        sign_ins,
    ))
    .child(row(
        language::text(cx, "settings.models.custom_providers"),
        if s.custom_providers.is_empty() {
            "—".into()
        } else {
            s.custom_providers.join(", ")
        },
    ))
    .child(div().pt_2().child(note(
        Tone::Info,
        language::text(cx, "settings.models.providers.note"),
    )))
    .child(
        actions().mt_2().child(
            ActionButton::new("settings-manage-profiles")
                .secondary()
                .small()
                .label(language::text(cx, "settings.models.manage_profiles"))
                .on_click(cx.listener(|_, _, _, cx| cx.emit(SettingsEvent::OpenProfiles))),
        ),
    )
}

#[cfg(test)]
mod tests {
    /// S3: the default only chooses among Gentle Shell's own providers, and a
    /// subscription is chosen with a default profile.
    #[test]
    fn the_default_model_promises_no_subscription() {
        let catalog = gentle_core::locale::Catalog::builtin();
        for (language, says) in [
            (
                "en",
                ["Gentle Shell's own", "subscription", "default profile"],
            ),
            (
                "es",
                [
                    "propios de Gentle Shell",
                    "suscripción",
                    "perfil predeterminado",
                ],
            ),
        ] {
            let text = catalog.text(language, "settings.models.default_model_fallback");
            for part in says {
                assert!(text.contains(part), "{language}: {text}");
            }
        }
    }
}
