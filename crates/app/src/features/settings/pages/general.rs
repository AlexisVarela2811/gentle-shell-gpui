//! General's Gentle Shell page: the homes and launcher, Gentle Shell's own
//! status and the setup checklist. Its other pages are single sections.

use crate::shared::button::ActionButton;
use gpui_kit::assets::IconName;
use gpui_kit::component::{Icon, h_flex, v_flex};
use gpui_kit::*;

use pi_rpc::desktop_rpc::ShellStatus;

use super::super::{
    SettingsView,
    layout::{actions, pending_row, row, section},
    shell_status::{status_rows, warns},
    snapshot::Snapshot,
};
use crate::shared::{language, ui};

pub(super) fn shell(
    view: &SettingsView,
    snapshot: &Snapshot,
    cx: &mut Context<SettingsView>,
) -> Div {
    v_flex()
        .gap_3()
        .child({
            let installs = snapshot.installs.as_ref().filter(|_| view.load.probed());
            let install = installs
                .map(|(installs, behind)| view.shell_install(installs, behind.as_ref(), cx));
            gentle_shell_section(
                snapshot,
                view.load.probed(),
                install,
                view.shell_status.status.as_ref(),
                cx,
            )
        })
        .child(
            section(
                IconName::CircleCheck,
                language::text(cx, "settings.general.setup.section"),
            )
            .child(view.setup.clone()),
        )
}

/// The homes and launcher, then, when the active agent tab's Shell offers
/// `get_status`, what `/gentle:status` reports and whether it warns.
/// Until the launcher's probe answers, its rows say they are checking.
fn gentle_shell_section(
    snapshot: &Snapshot,
    probed: bool,
    install: Option<Div>,
    status: Option<&ShellStatus>,
    cx: &App,
) -> Div {
    let probing = |label| {
        pending_row(label, language::text(cx, "settings.general.shell.checking")).into_any_element()
    };
    section(IconName::SquareTerminal, "Gentle Shell")
        .child(if probed {
            row(
                language::text(cx, "settings.general.shell.home"),
                if snapshot.home_mode.is_empty() {
                    snapshot.agent.display().to_string()
                } else {
                    snapshot.home_mode.clone()
                },
            )
            .into_any_element()
        } else {
            probing(language::text(cx, "settings.general.shell.home"))
        })
        .child(row(
            language::text(cx, "settings.general.shell.agent_dir"),
            snapshot.agent.display().to_string(),
        ))
        .child(row(
            language::text(cx, "settings.general.shell.config_dir"),
            snapshot.config.display().to_string(),
        ))
        .child(if probed {
            row(
                language::text(cx, "settings.general.shell.launcher"),
                snapshot
                    .launcher
                    .as_ref()
                    .map(|path| path.display().to_string())
                    .unwrap_or_else(|| language::text(cx, "settings.general.shell.not_found")),
            )
            .into_any_element()
        } else {
            probing(language::text(cx, "settings.general.shell.launcher"))
        })
        .children(install)
        .children(status.map(|status| status_block(status, cx)))
        .child(
            actions()
                .mt_2()
                .child({
                    let dir = snapshot.agent.clone();
                    ActionButton::new("open-agent-dir")
                        .secondary()
                        .small()
                        .icon(Icon::new(IconName::FolderOpen))
                        .label(language::text(cx, "settings.general.shell.open_agent_dir"))
                        .on_click(move |_, _, cx| cx.open_url(&format!("file://{}", dir.display())))
                })
                .child({
                    let dir = snapshot.config.clone();
                    ActionButton::new("open-config-dir")
                        .secondary()
                        .small()
                        .icon(Icon::new(IconName::FolderOpen))
                        .label(language::text(cx, "settings.general.shell.open_config_dir"))
                        .on_click(move |_, _, cx| cx.open_url(&format!("file://{}", dir.display())))
                }),
        )
}

/// `/gentle:status`'s facts: a chip with its severity, then one row each.
/// A warning points at `/gentle:doctor`, which repairs from a session.
fn status_block(status: &ShellStatus, cx: &App) -> Div {
    let warning = warns(status);
    v_flex()
        .child(
            h_flex()
                .pt_3()
                .pb_1()
                .gap_2()
                .child(ui::section_label(language::text(
                    cx,
                    "settings.general.status.section",
                )))
                .child(if warning {
                    ui::chip(
                        language::text(cx, "settings.general.status.needs_attention"),
                        ui::warning(),
                    )
                } else {
                    ui::chip(
                        language::text(cx, "settings.general.status.ok"),
                        ui::success(),
                    )
                })
                .children(warning.then(|| {
                    div()
                        .text_xs()
                        .text_color(ui::muted())
                        .child(language::text(cx, "settings.general.status.doctor_hint"))
                })),
        )
        .children(
            status_rows(status, &|key| language::text(cx, key))
                .into_iter()
                .map(|(label, value)| row(label, value)),
        )
}
