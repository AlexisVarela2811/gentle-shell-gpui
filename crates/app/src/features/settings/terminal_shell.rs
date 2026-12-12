//! Where agents run's terminal choices: which shell this computer's terminal
//! panes run, and which terminal application a folder opens in. The shell
//! choice lives in `features::terminal::shell`, the application choice in
//! `features::terminal::apps`; the shells and applications found here come
//! from `platform::terminals` and `platform::terminal_apps`, on the catalogs
//! of `gentle_core::terminals` and `gentle_core::terminal_apps`.

use gentle_core::terminals::Shell;
use gpui_kit::assets::IconName;
use gpui_kit::component::spinner::Spinner;
use gpui_kit::component::{Sizable as _, h_flex, v_flex};
use gpui_kit::*;

use super::SettingsView;
use super::layout::{Tone, note, section_described, stacked};
use crate::features::terminal::{apps, shell};
use crate::platform::terminal_apps::Installed;
use crate::platform::{terminal_apps, terminals};
use crate::shared::{language, ui};

/// The shells and terminal applications found on this machine, once looked
/// for.
#[derive(Default)]
pub(super) struct TerminalChoices {
    shells: Option<Vec<&'static Shell>>,
    apps: Option<Vec<Installed>>,
    _task: Option<Task<()>>,
}

impl SettingsView {
    pub(super) fn refresh_terminal_choices(&mut self, cx: &mut Context<Self>) {
        self.terminal_choices._task = Some(cx.spawn(async move |this, cx| {
            let (shells, apps) = cx
                .background_executor()
                .spawn(async { (terminals::detect(), terminal_apps::detect()) })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.terminal_choices.shells =
                    Some(shells.into_iter().map(|found| found.shell).collect());
                this.terminal_choices.apps = Some(apps);
                cx.notify();
            });
        }));
    }

    pub(super) fn terminal_shell_section(&self, cx: &mut Context<Self>) -> Div {
        section_described(
            IconName::Terminal,
            language::text(cx, "settings.general.terminal_shell.section"),
            language::text(cx, "settings.general.terminal_shell.description"),
        )
        .child(stacked(
            language::text(cx, "settings.general.terminal_shell.which"),
            None,
            self.terminal_shell_list(cx),
        ))
    }

    /// The login shell, then every shell found here; the chosen one has the
    /// check.
    fn terminal_shell_list(&self, cx: &mut Context<Self>) -> AnyElement {
        let Some(found) = &self.terminal_choices.shells else {
            return looking(cx, "settings.general.terminal_shell.looking");
        };
        let chosen = shell::chosen(cx);
        let mut choices: Vec<Option<&'static Shell>> = vec![None];
        choices.extend(found.iter().copied().map(Some));
        // A saved shell that isn't here any more still shows, so the choice
        // is visible (panes run the login shell meanwhile).
        if let Some(shell) = chosen
            && !found.iter().any(|s| s.id == shell.id)
        {
            choices.push(Some(shell));
        }
        let missing = |shell: &Shell| !found.iter().any(|s| s.id == shell.id);
        let list = list().children(choices.into_iter().enumerate().map(|(ix, choice)| {
            let selected = choice.map(|s| s.id) == chosen.map(|s| s.id);
            let label = match choice {
                None => language::text(cx, "settings.general.terminal_shell.login_shell"),
                Some(shell) if missing(shell) => format!(
                    "{} ({})",
                    shell.name,
                    language::text(cx, "settings.general.terminal_shell.not_found")
                ),
                Some(shell) => shell.name.to_string(),
            };
            choice_row(("terminal-shell", ix), selected, label).on_click(cx.listener(
                move |_, _, _, cx| {
                    shell::set_chosen(choice, cx);
                    cx.notify();
                },
            ))
        }));
        if found.is_empty() {
            return list
                .child(note(
                    Tone::Info,
                    language::text(cx, "settings.general.terminal_shell.none_found"),
                ))
                .into_any_element();
        }
        list.into_any_element()
    }

    pub(super) fn terminal_app_section(&self, cx: &mut Context<Self>) -> Div {
        section_described(
            IconName::Terminal,
            language::text(cx, "settings.general.terminal_app.section"),
            language::text(cx, "settings.general.terminal_app.description"),
        )
        .child(stacked(
            language::text(cx, "settings.general.terminal_app.which"),
            None,
            self.terminal_app_list(cx),
        ))
    }

    /// Every terminal application found here; the one a folder opens in has
    /// the check.
    fn terminal_app_list(&self, cx: &mut Context<Self>) -> AnyElement {
        let Some(found) = &self.terminal_choices.apps else {
            return looking(cx, "settings.general.terminal_app.looking");
        };
        let choosing = apps::resolve(found, cx).map(|installed| installed.app.id);
        let list = list().children(found.iter().enumerate().map(|(ix, installed)| {
            let app = installed.app;
            let selected = choosing == Some(app.id);
            choice_row(("terminal-app", ix), selected, app.name.to_string()).on_click(cx.listener(
                move |_, _, _, cx| {
                    apps::set_chosen(Some(app), cx);
                    cx.notify();
                },
            ))
        }));
        if found.is_empty() {
            return list
                .child(note(
                    Tone::Info,
                    language::text(cx, "settings.general.terminal_app.none_found"),
                ))
                .into_any_element();
        }
        list.into_any_element()
    }
}

fn looking(cx: &mut Context<SettingsView>, key: &'static str) -> AnyElement {
    h_flex()
        .pt_1()
        .gap_2()
        .text_xs()
        .text_color(ui::muted())
        .child(Spinner::new().xsmall().color(ui::accent()))
        .child(language::text(cx, key))
        .into_any_element()
}

fn list() -> Div {
    v_flex().pt_1().max_w(rems(420. / 16.))
}

/// One choice of a list: its icon, its name, and the check when chosen. The
/// caller adds the click (a shell and an application choice differ only in
/// what they save).
fn choice_row(id: impl Into<ElementId>, selected: bool, label: String) -> Stateful<Div> {
    ui::picker_row(
        id,
        false,
        selected,
        Some(IconName::Terminal),
        div()
            .flex_1()
            .min_w_0()
            .truncate()
            .text_sm()
            .text_color(if selected { ui::fg() } else { ui::muted() })
            .child(label),
    )
}
