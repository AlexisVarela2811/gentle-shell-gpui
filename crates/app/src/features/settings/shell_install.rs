//! Which Gentle Shell agents run, on a computer with two (Configuration ›
//! General › Gentle Shell). The choice and its order are
//! `pi_rpc::shell_choice`'s; with a single install there is nothing to choose.

use gpui_kit::component::{WindowExt as _, notification::Notification};
use gpui_kit::*;
use pi_rpc::shell_choice::{self, Installs};

use super::SettingsView;
use super::layout::setting;
use crate::shared::{language, ui};

/// The one in use is older than the terminal's, with the versions of both.
fn older_text((using, other): &(String, String), cx: &App) -> String {
    language::text(cx, "settings.general.shell.install.behind")
        .replace("{using}", using)
        .replace("{other}", other)
}

/// The bell's notice: the older version and how to change it (`forced`: by
/// the variable).
pub(crate) fn behind_text(versions: &(String, String), forced: bool, cx: &App) -> String {
    let change = if forced {
        language::text(cx, "settings.general.shell.install.forced")
    } else {
        language::text(cx, "settings.general.shell.install.change")
    };
    format!("{} {change}", older_text(versions, cx))
}

impl SettingsView {
    pub(super) fn shell_install(
        &self,
        installs: &Installs,
        behind: Option<&(String, String)>,
        cx: &mut Context<Self>,
    ) -> Div {
        let hint = match behind {
            Some(versions) if installs.forced => behind_text(versions, true, cx),
            // The choice is beside this text: no need to say where it is.
            Some(versions) => older_text(versions, cx),
            None if installs.forced => language::text(cx, "settings.general.shell.install.forced"),
            None => language::text(cx, "settings.general.shell.install.hint"),
        };
        let title = language::text(cx, "settings.general.shell.install.title");
        let labels = [
            language::text(cx, "settings.general.shell.install.own"),
            language::text(cx, "settings.general.shell.install.path"),
        ];
        let on_path = installs.on_path.clone();
        let forced = installs.forced;
        setting(
            title.clone(),
            Some(hint.into()),
            ui::segmented(
                "shell-install",
                title,
                &labels,
                installs.uses_path.map(usize::from),
                cx.listener(move |this, index: &usize, window, cx| {
                    // The variable decides: a choice would change nothing.
                    if forced {
                        return;
                    }
                    let chosen = (*index == 1).then_some(on_path.as_path());
                    if let Err(error) = shell_choice::choose(chosen) {
                        let failed = language::text(cx, "settings.general.shell.install.failed");
                        let failed = failed.replace("{error}", &error.to_string());
                        window.push_notification(Notification::error(failed), cx);
                        return;
                    }
                    crate::features::backend::forget_paths();
                    this.reload(cx);
                }),
            ),
        )
    }
}
