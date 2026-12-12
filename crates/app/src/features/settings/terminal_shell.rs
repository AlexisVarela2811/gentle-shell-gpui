//! Where agents run's terminal shell: which shell this computer's terminal
//! panes run. The choice lives in `features::terminal::shell`; the shells
//! found here come from `platform::terminals`, on the catalog of
//! `gentle_core::terminals`. Any shell the catalog doesn't know is typed
//! here as a program and its arguments.

use gentle_core::terminals::{Choice, Custom, Shell};
use gpui_kit::assets::IconName;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::spinner::Spinner;
use gpui_kit::component::{Icon, Sizable as _, h_flex, v_flex};
use gpui_kit::*;

use super::SettingsView;
use super::layout::{Tone, note, section_described, setting, stacked, switch};
use crate::features::terminal::{apps, shell};
use crate::platform::terminal_apps::Installed;
use crate::platform::{terminal_apps, terminals};
use crate::shared::{language, ui};

/// The shells and terminal applications found on this machine, once looked
/// for.
pub(super) struct TerminalChoices {
    shells: Option<Vec<&'static Shell>>,
    apps: Option<Vec<Installed>>,
    /// Any shell, even one the catalog doesn't know: a program and its
    /// arguments, saved on Enter.
    custom: Entity<InputState>,
    _custom: Subscription,
    /// Whether the free form's program reads sh syntax.
    custom_posix: bool,
    /// Whether the saved free-form program was here when the list was read:
    /// the lookup runs off the main thread with the rest of the detection.
    custom_found: Option<bool>,
    /// What the last Enter in the free form said, when it wasn't saved.
    custom_note: Option<(Tone, String)>,
    /// Enter's lookup of the typed program, off the main thread
    /// (`platform::terminals::program`).
    _save: Option<Task<()>>,
    _task: Option<Task<()>>,
}

/// A custom choice as the list shows it: its program, then its arguments.
/// Display only: it is never read back into the free form, which would parse
/// the arguments apart again.
fn custom_text(custom: &Custom) -> String {
    std::iter::once(custom.program.as_str())
        .chain(custom.args.iter().map(String::as_str))
        .collect::<Vec<_>>()
        .join(" ")
}

impl TerminalChoices {
    pub(super) fn new(window: &mut Window, cx: &mut Context<SettingsView>) -> Self {
        let saved = match shell::chosen(cx) {
            Some(Choice::Custom(custom)) => Some(custom.clone()),
            _ => None,
        };
        // The field never holds the saved choice: only what the user types is
        // parsed, so a saved argv can't be split again and rewritten. What is
        // saved shows in the list above.
        let placeholder = language::text(cx, "settings.general.terminal_shell.custom_placeholder");
        let custom = cx.new(|cx| InputState::new(window, cx).placeholder(placeholder));
        let subscription = cx.subscribe(&custom, |this, input, event: &InputEvent, cx| {
            if let InputEvent::PressEnter { .. } = event {
                let text = input.read(cx).value().to_string();
                this.save_custom_shell(text, cx);
            }
        });
        Self {
            shells: None,
            apps: None,
            custom,
            _custom: subscription,
            custom_posix: saved.is_none_or(|custom| custom.posix),
            custom_found: None,
            custom_note: None,
            _save: None,
            _task: None,
        }
    }
}

impl SettingsView {
    pub(super) fn refresh_terminal_choices(&mut self, cx: &mut Context<Self>) {
        // The free form's program is looked up with the rest of the detection,
        // off the main thread: the list only reads the answer.
        let custom = match shell::chosen(cx) {
            Some(Choice::Custom(custom)) => Some(custom.program.clone()),
            _ => None,
        };
        self.terminal_choices._task = Some(cx.spawn(async move |this, cx| {
            let (shells, apps, program) = cx
                .background_executor()
                .spawn(async move {
                    (
                        terminals::detect(),
                        terminal_apps::detect(),
                        custom.as_deref().and_then(terminals::program),
                    )
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.terminal_choices.shells =
                    Some(shells.into_iter().map(|found| found.shell).collect());
                this.terminal_choices.apps = Some(apps);
                this.terminal_choices.custom_found = program.map(|_| true);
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
        .child(self.custom_shell(cx))
        .child(self.terminal_app_section(cx))
    }

    /// Any shell, even one the catalog doesn't know: a program and its
    /// arguments, and whether it reads sh syntax. Enter saves it.
    fn custom_shell(&self, cx: &mut Context<Self>) -> Div {
        let field = ui::field()
            .w_full()
            .min_w_0()
            .child(
                Icon::new(IconName::SquareTerminal)
                    .small()
                    .text_color(ui::faint()),
            )
            .child(
                Input::new(&self.terminal_choices.custom)
                    .appearance(false)
                    .small(),
            );
        let mut column = stacked(
            language::text(cx, "settings.general.terminal_shell.custom"),
            Some(language::text(cx, "settings.general.terminal_shell.custom_hint").into()),
            field,
        )
        .child(setting(
            language::text(cx, "settings.general.terminal_shell.custom_posix"),
            Some(language::text(cx, "settings.general.terminal_shell.custom_posix_hint").into()),
            switch(
                "terminal-shell-posix",
                self.terminal_choices.custom_posix,
                cx.listener(|this, posix: &bool, _, cx| {
                    this.terminal_choices.custom_posix = *posix;
                    cx.notify();
                }),
            ),
        ));
        if let Some((tone, text)) = self.terminal_choices.custom_note.clone() {
            column = column.child(div().pt_2().child(note(tone, text)));
        }
        column
    }

    /// Enter in the free form: the first word is the program, the rest its
    /// arguments (the app's own argv split), saved once the program is here.
    /// The lookup runs off the main thread, like the detection: a bare name
    /// can run the login shell once for the PATH.
    fn save_custom_shell(&mut self, text: String, cx: &mut Context<Self>) {
        let mut argv = pi_rpc::split_args(&text);
        if argv.is_empty() {
            self.terminal_choices.custom_note = Some((
                Tone::Warning,
                language::text(cx, "settings.general.terminal_shell.custom_empty"),
            ));
            cx.notify();
            return;
        }
        let program = argv.remove(0);
        let posix = self.terminal_choices.custom_posix;
        self.terminal_choices._save = Some(cx.spawn(async move |this, cx| {
            let typed = program.clone();
            let found = cx
                .background_executor()
                .spawn(async move { terminals::program(&typed) })
                .await;
            let _ = this.update(cx, |this, cx| {
                if found.is_none() {
                    let note = language::text(cx, "settings.general.terminal_shell.custom_missing")
                        .replace("{program}", &program);
                    this.terminal_choices.custom_note = Some((Tone::Warning, note));
                } else {
                    let choice = Choice::Custom(Custom {
                        program,
                        args: argv,
                        posix,
                    });
                    shell::set_chosen(Some(&choice), cx);
                    this.terminal_choices.custom_found = Some(true);
                    this.terminal_choices.custom_note = None;
                }
                cx.notify();
            });
        }));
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
        if let Some(Choice::Catalog(shell)) = chosen
            && !found.iter().any(|s| s.id == shell.id)
        {
            choices.push(Some(shell));
        }
        let missing = |shell: &Shell| !found.iter().any(|s| s.id == shell.id);
        let mut rows: Vec<AnyElement> = choices
            .into_iter()
            .enumerate()
            .map(|(ix, choice)| {
                // One row selected only: a custom choice selects its own row
                // below, not the login shell's.
                let selected = match (choice, chosen) {
                    (None, None) => true,
                    (Some(shell), Some(Choice::Catalog(chosen))) => shell.id == chosen.id,
                    _ => false,
                };
                let label = match choice {
                    None => language::text(cx, "settings.general.terminal_shell.login_shell"),
                    Some(shell) if missing(shell) => format!(
                        "{} ({})",
                        shell.name,
                        language::text(cx, "settings.general.terminal_shell.not_found")
                    ),
                    Some(shell) => shell.name.to_string(),
                };
                choice_row(("terminal-shell", ix), selected, label)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        shell::set_chosen(choice.map(Choice::Catalog).as_ref(), cx);
                        this.terminal_choices.custom_note = None;
                        cx.notify();
                    }))
                    .into_any_element()
            })
            .collect();
        // The free-form program, while it is the chosen one, shows as its
        // own row: the text as typed, and whether it is here.
        if let Some(Choice::Custom(custom)) = chosen {
            let label = match self.terminal_choices.custom_found {
                Some(true) => custom_text(custom),
                _ => format!(
                    "{} ({})",
                    custom_text(custom),
                    language::text(cx, "settings.general.terminal_shell.not_found")
                ),
            };
            rows.push(choice_row("terminal-shell-custom", true, label).into_any_element());
        }
        let list = list().children(rows);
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
        let list = v_flex()
            .pt_1()
            .max_w(rems(420. / 16.))
            .children(found.iter().enumerate().map(|(ix, installed)| {
                let app = installed.app;
                let selected = choosing == Some(app.id);
                ui::picker_row(
                    ("terminal-app", ix),
                    false,
                    selected,
                    Some(IconName::Terminal),
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_sm()
                        .text_color(if selected { ui::fg() } else { ui::muted() })
                        .child(app.name.to_string()),
                )
                .on_click(cx.listener(move |_, _, _, cx| {
                    apps::set_chosen(Some(app), cx);
                    cx.notify();
                }))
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
