//! Where agents run's terminal choices: which shell this computer's terminal
//! panes run, and which terminal application a folder opens in. The shell
//! choice lives in `features::terminal::shell`, the application choice in
//! `features::terminal::apps`; the shells and applications found here come
//! from `platform::terminals` and `platform::terminal_apps`, on the catalogs
//! of `gentle_core::terminals` and `gentle_core::terminal_apps`. Any shell the
//! catalog doesn't know is typed here as a program and its arguments.

use std::cell::RefCell;
use std::collections::HashMap;
use std::path::Path;

use gentle_core::terminals::{Choice, Custom, Shell};
use gpui_kit::assets::IconName;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::notification::Notification;
use gpui_kit::component::spinner::Spinner;
use gpui_kit::component::{Icon, Sizable as _, WindowExt as _, h_flex, v_flex};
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
    /// What the free form's lookups write when they land.
    completions: Completions,
    /// Enter's lookup of the typed program, off the main thread
    /// (`platform::terminals::program`).
    _save: Option<Task<()>>,
    _task: Option<Task<()>>,
    /// Each selectable row's focus handle, by its key, made on first use so
    /// keyboard navigation reaches the shell and terminal-app rows.
    row_focus: RefCell<HashMap<String, FocusHandle>>,
}

/// The free form's requests, so a lookup that lands late writes nothing: a
/// newer Enter (even an empty one, which saves nothing) or a pick of another
/// row supersedes every lookup already in flight.
#[derive(Default)]
struct Requests(u64);

impl Requests {
    /// A new request; the id its completion checks.
    fn start(&mut self) -> u64 {
        self.0 += 1;
        self.0
    }

    /// Whether the request `id` is still the newest.
    fn is_current(&self, id: u64) -> bool {
        self.0 == id
    }
}

/// A validation warning under the free form, kept as what went wrong so it
/// is translated when it renders (and follows a later language change).
#[derive(Clone, Debug, PartialEq, Eq)]
enum Warning {
    Empty,
    Missing { program: String },
}

impl Warning {
    fn text(&self, text: impl Fn(&'static str) -> String) -> String {
        match self {
            Warning::Empty => text("settings.general.terminal_shell.custom_empty"),
            Warning::Missing { program } => {
                text("settings.general.terminal_shell.custom_missing").replace("{program}", program)
            }
        }
    }
}

/// What the free form's lookups write when they land: the probed presence of
/// the saved program (`custom_found`), the note under the field, and the
/// choice a save made. Each completion belongs to a request, and a stale one
/// writes nothing at all.
#[derive(Default)]
struct Completions {
    custom_found: Option<bool>,
    custom_note: Option<Warning>,
    chosen: Option<Choice>,
    requests: Requests,
    /// Bumped whenever the chosen shell changes (a pick or a save that is
    /// stored), so a probe started before it is stale even for the same name.
    revision: u64,
    /// The Enter request whose lookup is still running; shown as pending.
    pending: Option<u64>,
}

/// What an Enter's lookup answer did.
#[derive(Debug, PartialEq, Eq)]
enum Saved {
    /// A newer Enter or a pick came first: nothing was written.
    Stale,
    /// The program is not here: the note says so and nothing was saved.
    Missing,
    /// The choice was saved.
    Chosen(Choice),
}

impl Completions {
    /// A new request (an Enter, even one that saves nothing), superseding
    /// the lookup in flight.
    fn start_request(&mut self) -> u64 {
        self.pending = None;
        self.requests.start()
    }

    /// A new Enter that starts a lookup: it is pending until the lookup lands
    /// or a newer Enter or pick supersedes it.
    fn start_save(&mut self) -> u64 {
        let request = self.start_request();
        self.pending = Some(request);
        request
    }

    /// A pick of `choice`: it supersedes every lookup in flight, clears the
    /// note and becomes the chosen shell.
    fn pick(&mut self, choice: Option<Choice>) {
        self.requests.start();
        self.pending = None;
        self.revision += 1;
        self.chosen = choice;
        self.custom_note = None;
    }

    /// The probe's answer about `captured` (the custom program chosen when it
    /// started, at choice `revision`): written only while neither the choice
    /// nor that program has changed since, so a save or pick made while it
    /// ran keeps its own answer.
    fn finish_probe(&mut self, captured: Option<&str>, revision: u64, found: bool) -> bool {
        if revision != self.revision || !probe_is_current(captured, self.chosen.as_ref()) {
            return false;
        }
        self.custom_found = found.then_some(true);
        true
    }

    /// An Enter's lookup answer for `request`: written only while it is still
    /// the newest request, so a newer Enter or a pick keeps its own choice
    /// and note. A found program is chosen only once [`Self::commit_save`]
    /// records that it was saved.
    fn finish_save(
        &mut self,
        request: u64,
        found: bool,
        program: String,
        args: Vec<String>,
        posix: bool,
    ) -> Saved {
        if !self.requests.is_current(request) {
            return Saved::Stale;
        }
        self.pending = None;
        if !found {
            self.custom_note = Some(Warning::Missing { program });
            return Saved::Missing;
        }
        Saved::Chosen(Choice::Custom(Custom {
            program,
            args,
            posix,
        }))
    }

    /// A save that was stored: it becomes the chosen shell, is marked found,
    /// clears the note and advances the choice revision.
    fn commit_save(&mut self, choice: Choice) {
        self.chosen = Some(choice);
        self.custom_found = Some(true);
        self.custom_note = None;
        self.revision += 1;
    }
}

/// Whether the probe's answer (`custom_found`) still describes the chosen
/// shell: `captured` is the custom program that was chosen when the probe
/// started (`None` when nothing of the kind was). A save made while it ran, or
/// a pick of another shell, is newer than its answer.
fn probe_is_current(captured: Option<&str>, chosen: Option<&Choice>) -> bool {
    let current = match chosen {
        Some(Choice::Custom(custom)) => Some(custom.program.as_str()),
        _ => None,
    };
    current == captured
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
    /// The focus handle of the selectable row keyed `key`, made on first use.
    fn focus_handle(&self, key: String, cx: &App) -> FocusHandle {
        self.row_focus
            .borrow_mut()
            .entry(key)
            .or_insert_with(|| selectable_row_focus(cx))
            .clone()
    }

    pub(super) fn new(window: &mut Window, cx: &mut Context<SettingsView>) -> Self {
        let chosen = shell::chosen(cx).cloned();
        let saved = match &chosen {
            Some(Choice::Custom(custom)) => Some(custom.clone()),
            _ => None,
        };
        // The field never holds the saved choice: only what the user types is
        // parsed, so a saved argv can't be split again and rewritten. What is
        // saved shows in the list above.
        let placeholder = language::text(cx, "settings.general.terminal_shell.custom_placeholder");
        let custom = cx.new(|cx| InputState::new(window, cx).placeholder(placeholder));
        let subscription = cx.subscribe_in(
            &custom,
            window,
            |this, input, event: &InputEvent, window, cx| {
                if let InputEvent::PressEnter { .. } = event {
                    let text = input.read(cx).value().to_string();
                    this.save_custom_shell(text, window, cx);
                }
            },
        );
        Self {
            shells: None,
            apps: None,
            custom,
            _custom: subscription,
            custom_posix: saved.is_none_or(|custom| custom.posix),
            completions: Completions {
                chosen,
                ..Default::default()
            },
            _save: None,
            _task: None,
            row_focus: RefCell::new(HashMap::new()),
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
        let revision = self.terminal_choices.completions.revision;
        self.terminal_choices._task = Some(cx.spawn(async move |this, cx| {
            let probed = custom.clone();
            let (shells, apps, program) = cx
                .background_executor()
                .spawn(async move {
                    (
                        terminals::detect(),
                        terminal_apps::detect(),
                        probed.as_deref().and_then(terminals::program),
                    )
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.terminal_choices.shells =
                    Some(shells.into_iter().map(|found| found.shell).collect());
                // The Files tree's `...` menu resolves against the same list:
                // share the fresh detection so it sees what Configuration does.
                apps::store(apps.clone(), cx);
                this.terminal_choices.apps = Some(apps);
                // The answer is about the choice the probe started with: a
                // save or pick made while it ran is newer, and would show
                // an installed program as not found even for the same name.
                this.terminal_choices.completions.finish_probe(
                    custom.as_deref(),
                    revision,
                    program.is_some(),
                );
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
    }

    /// Any shell, even one the catalog doesn't know: a program and its
    /// arguments, and whether it reads sh syntax. Enter saves it.
    fn custom_shell(&self, cx: &mut Context<Self>) -> Div {
        let field = ui::field()
            .w_full()
            .min_w_0()
            .h(rems(30. / 16.))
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
        if self.terminal_choices.completions.pending.is_some() {
            column = column.child(
                h_flex()
                    .pt_2()
                    .gap_2()
                    .text_xs()
                    .text_color(ui::muted())
                    .child(Spinner::new().xsmall().color(ui::accent()))
                    .child(language::text(cx, "settings.general.terminal_shell.saving")),
            );
        }
        if let Some(warning) = self.terminal_choices.completions.custom_note.clone() {
            let text = warning.text(|key| language::text(cx, key));
            column = column.child(div().pt_2().child(note(Tone::Warning, text)));
        }
        column
    }

    /// Enter in the free form: the first word is the program, the rest its
    /// arguments (the app's own argv split), saved once the program is here.
    /// The lookup runs off the main thread, like the detection: a bare name
    /// can run the login shell once for the PATH.
    fn save_custom_shell(&mut self, text: String, window: &mut Window, cx: &mut Context<Self>) {
        // An Enter supersedes the lookup in flight, even an empty one that
        // saves nothing.
        self.terminal_choices._save = None;
        let mut argv = pi_rpc::split_args(&text);
        if argv.is_empty() {
            self.terminal_choices.completions.start_request();
            self.terminal_choices.completions.custom_note = Some(Warning::Empty);
            cx.notify();
            return;
        }
        let request = self.terminal_choices.completions.start_save();
        let program = argv.remove(0);
        let posix = self.terminal_choices.custom_posix;
        self.terminal_choices._save = Some(cx.spawn_in(window, async move |this, cx| {
            let typed = program.clone();
            let found = cx
                .background_executor()
                .spawn(async move { terminals::program(&typed) })
                .await;
            let _ = this.update_in(cx, |this, window, cx| {
                let stored = match &found {
                    Some(path) => stored_program(&program, path),
                    None => program,
                };
                // A pick of another shell, or a newer Enter, came first:
                // neither this choice nor its note may land now.
                let saved = this.terminal_choices.completions.finish_save(
                    request,
                    found.is_some(),
                    stored,
                    argv,
                    posix,
                );
                match saved {
                    Saved::Stale => {}
                    Saved::Missing => cx.notify(),
                    Saved::Chosen(choice) => {
                        match shell::set_chosen(Some(&choice), cx) {
                            Ok(()) => this.terminal_choices.completions.commit_save(choice),
                            Err(err) => {
                                let text = language::text(
                                    cx,
                                    "settings.general.terminal_shell.could_not_save",
                                )
                                .replace("{error}", &err.to_string());
                                window.push_notification(Notification::error(text), cx);
                            }
                        }
                        cx.notify();
                    }
                }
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
                let focus = self
                    .terminal_choices
                    .focus_handle(format!("terminal-shell-{ix}"), cx);
                selectable_choice_row(("terminal-shell", ix), selected, label, &focus)
                    .on_click(cx.listener(move |this, _, window, cx| {
                        let picked = choice.map(Choice::Catalog);
                        match shell::set_chosen(picked.as_ref(), cx) {
                            Ok(()) => {
                                // The pick supersedes the lookup an Enter left
                                // in flight: its answer would overwrite this one.
                                this.terminal_choices._save = None;
                                this.terminal_choices.completions.pick(picked);
                                cx.notify();
                            }
                            Err(err) => {
                                let text = language::text(
                                    cx,
                                    "settings.general.terminal_shell.could_not_save",
                                )
                                .replace("{error}", &err.to_string());
                                window.push_notification(Notification::error(text), cx);
                            }
                        }
                    }))
                    .into_any_element()
            })
            .collect();
        // The free-form program, while it is the chosen one, shows as its
        // own row: the text as typed, and whether it is here.
        if let Some(Choice::Custom(custom)) = chosen {
            let label = match self.terminal_choices.completions.custom_found {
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
            let key = empty_shells_note(chosen, self.terminal_choices.completions.custom_found);
            return list
                .child(note(Tone::Info, language::text(cx, key)))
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
            let focus = self
                .terminal_choices
                .focus_handle(format!("terminal-app-{ix}"), cx);
            selectable_choice_row(("terminal-app", ix), selected, app.name.to_string(), &focus)
                .on_click(cx.listener(move |_, _, window, cx| {
                    match apps::set_chosen(Some(app), cx) {
                        Ok(()) => cx.notify(),
                        Err(err) => {
                            let text =
                                language::text(cx, "settings.general.terminal_app.could_not_save")
                                    .replace("{error}", &err.to_string());
                            window.push_notification(Notification::error(text), cx);
                        }
                    }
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
    v_flex().pt_1()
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
    .border_1()
    .border_color(transparent_black())
}

/// The focus handle of a selectable row, made a tab stop so Tab reaches it.
fn selectable_row_focus(cx: &App) -> FocusHandle {
    cx.focus_handle().tab_stop(true)
}

/// A clickable choice row: focusable from the keyboard, with a visible focus
/// ring; Enter and Space activate its click like any GPUI control.
fn selectable_choice_row(
    id: impl Into<ElementId>,
    selected: bool,
    label: String,
    focus: &FocusHandle,
) -> Stateful<Div> {
    choice_row(id, selected, label)
        .track_focus(focus)
        .role(Role::Button)
        .focus_visible(|s| s.border_color(ui::petal()))
}

/// The program a custom save stores: a typed path becomes the absolute one
/// the lookup found, so a pane in another folder runs the same program; a
/// bare name stays a name to follow each pane's PATH.
fn stored_program(typed: &str, resolved: &Path) -> String {
    if terminals::is_path(typed) {
        resolved.to_string_lossy().into_owned()
    } else {
        typed.to_string()
    }
}

/// The note under an empty shell catalog: when a usable custom shell is
/// chosen, new panes run it, not the login shell the plain note names.
fn empty_shells_note(chosen: Option<&Choice>, custom_found: Option<bool>) -> &'static str {
    if matches!(chosen, Some(Choice::Custom(_))) && custom_found == Some(true) {
        "settings.general.terminal_shell.none_found_custom"
    } else {
        "settings.general.terminal_shell.none_found"
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::rc::Rc;

    use gentle_core::terminals::{Choice, Custom, SHELLS};
    use gpui_kit::{
        Context, FocusHandle, IntoElement, KeyDownEvent, KeyUpEvent, Keystroke, ParentElement as _,
        Render, StatefulInteractiveElement as _, Styled as _, TestAppContext, VisualTestContext,
        Window, div,
    };

    use super::{
        Completions, Requests, Saved, Warning, empty_shells_note, probe_is_current,
        selectable_choice_row, selectable_row_focus, stored_program,
    };

    fn custom(program: &str) -> Choice {
        Choice::Custom(Custom {
            program: program.to_string(),
            args: Vec::new(),
            posix: true,
        })
    }

    fn custom_argv(program: &str, args: &[&str], posix: bool) -> Choice {
        Choice::Custom(Custom {
            program: program.to_string(),
            args: args.iter().map(|arg| arg.to_string()).collect(),
            posix,
        })
    }

    fn note_text(state: &Completions) -> Option<String> {
        state.custom_note.as_ref().map(|warning| {
            warning.text(|key| match key {
                "settings.general.terminal_shell.custom_empty" => {
                    "Type the program to run, with its arguments.".to_string()
                }
                "settings.general.terminal_shell.custom_missing" => {
                    "{program} was not found".to_string()
                }
                key => key.to_string(),
            })
        })
    }

    /// A validation warning is stored as what went wrong and translated when
    /// it renders, so a later language change shows it in the new language.
    #[test]
    fn a_validation_warning_is_translated_when_it_renders() {
        let catalog = gentle_core::locale::Catalog::builtin();
        let missing = Warning::Missing {
            program: "ghost".into(),
        };
        let en = missing.text(|key| catalog.text("en", key).to_string());
        let es = missing.text(|key| catalog.text("es", key).to_string());
        assert_eq!(
            en,
            catalog
                .text("en", "settings.general.terminal_shell.custom_missing")
                .replace("{program}", "ghost")
        );
        assert_eq!(
            es,
            catalog
                .text("es", "settings.general.terminal_shell.custom_missing")
                .replace("{program}", "ghost")
        );
        assert_ne!(en, es, "the warning followed the interface language");
        assert_eq!(
            Warning::Empty.text(|key| catalog.text("es", key).to_string()),
            catalog.text("es", "settings.general.terminal_shell.custom_empty")
        );
    }

    /// A save made while the probe ran is newer than the probe's answer: the
    /// list would show an installed program as not found.
    #[test]
    fn a_probes_answer_only_applies_to_the_program_it_asked_about() {
        assert!(probe_is_current(Some("pwsh"), Some(&custom("pwsh"))));
        assert!(
            !probe_is_current(None, Some(&custom("pwsh"))),
            "a save landed while the probe ran"
        );
        assert!(
            !probe_is_current(Some("fish"), Some(&custom("pwsh"))),
            "another program was saved"
        );
        assert!(
            !probe_is_current(Some("pwsh"), None),
            "the login shell was picked"
        );
        let zsh = SHELLS.iter().find(|shell| shell.id == "zsh").unwrap();
        assert!(
            !probe_is_current(Some("pwsh"), Some(&Choice::Catalog(zsh))),
            "a catalogued shell was picked"
        );
        assert!(probe_is_current(None, None));
    }

    /// A save of the same program is newer than a probe started before it:
    /// the probe's answer must not mark the saved program as not found.
    #[test]
    fn a_probe_started_before_a_save_of_the_same_program_is_stale() {
        let mut state = Completions::default();
        let revision = state.revision;
        let request = state.start_request();
        let saved = state.finish_save(request, true, "pwsh".into(), vec![], true);
        assert_eq!(saved, Saved::Chosen(custom("pwsh")));
        state.commit_save(custom("pwsh"));
        assert!(state.revision > revision, "a successful save is newer");
        assert!(
            !state.finish_probe(Some("pwsh"), revision, false),
            "a save of the same program came first"
        );
        assert_eq!(
            state.custom_found,
            Some(true),
            "a stale probe cleared the saved program's presence"
        );

        // An empty or missing submission changes no choice, so the probe
        // started before it still applies.
        let mut state = Completions::default();
        let revision = state.revision;
        let request = state.start_request();
        assert_eq!(
            state.finish_save(request, false, "ghost".into(), vec![], false),
            Saved::Missing
        );
        assert_eq!(state.revision, revision, "a rejected save changed nothing");
        assert!(
            state.finish_probe(None, revision, true),
            "a rejected save superseded the probe"
        );
        assert_eq!(state.custom_found, Some(true));
    }

    /// An Enter save is shown pending from the lookup until it lands, and a
    /// newer Enter or pick supersedes it.
    #[test]
    fn an_enter_save_is_pending_until_its_lookup_lands_or_is_superseded() {
        let mut state = Completions::default();
        let first = state.start_save();
        assert_eq!(state.pending, Some(first));

        let second = state.start_save();
        assert_eq!(state.pending, Some(second), "a newer Enter superseded it");
        assert_eq!(
            state.finish_save(first, false, "ghost".into(), vec![], false),
            Saved::Stale
        );
        assert_eq!(state.pending, Some(second), "a stale lookup cleared it");

        assert_eq!(
            state.finish_save(second, false, "ghost".into(), vec![], false),
            Saved::Missing
        );
        assert_eq!(state.pending, None, "the lookup landed");

        let third = state.start_save();
        state.pick(None);
        assert_eq!(state.pending, None, "a pick superseded the save");
        assert_eq!(
            state.finish_save(third, true, "pwsh".into(), vec![], true),
            Saved::Stale
        );

        let _fourth = state.start_save();
        let empty = state.start_request();
        assert_eq!(state.pending, None, "an empty Enter starts no lookup");
        assert!(state.requests.is_current(empty));
    }

    /// A typed path is stored as the absolute program the lookup found, so a
    /// pane started in another folder runs it; a bare name stays a name for
    /// the PATH of each pane.
    #[test]
    fn an_explicit_path_is_saved_absolute_and_a_bare_name_stays_a_name() {
        let resolved = std::path::PathBuf::from("/opt/bin/my-shell");
        assert_eq!(
            stored_program("./bin/my-shell", &resolved),
            "/opt/bin/my-shell"
        );
        assert_eq!(
            stored_program(r"bin\\my-shell.exe", &resolved),
            "/opt/bin/my-shell"
        );
        assert_eq!(stored_program("pwsh", &resolved), "pwsh");
    }

    /// The empty-catalog note only claims the login shell is used when it is:
    /// a usable custom shell is what new panes run.
    #[test]
    fn the_empty_catalog_note_only_claims_the_login_shell_when_it_is_used() {
        let pwsh = custom("pwsh");
        assert_eq!(
            empty_shells_note(None, None),
            "settings.general.terminal_shell.none_found"
        );
        assert_eq!(
            empty_shells_note(Some(&pwsh), Some(true)),
            "settings.general.terminal_shell.none_found_custom"
        );
        assert_eq!(
            empty_shells_note(Some(&pwsh), None),
            "settings.general.terminal_shell.none_found"
        );
    }

    /// A lookup that lands after a newer Enter or pick must write neither the
    /// choice nor its note: the newer one stands.
    #[test]
    fn a_request_that_was_superseded_writes_nothing() {
        let mut requests = Requests::default();
        let save = requests.start();
        assert!(requests.is_current(save), "the newest request applies");
        let pick = requests.start();
        assert!(
            !requests.is_current(save),
            "a lookup older than the pick applied"
        );
        assert!(requests.is_current(pick));
    }

    /// A completion that lands late writes nothing at all: neither the probe's
    /// `custom_found`, nor a save's choice, nor its note. A current one writes
    /// each of them.
    #[test]
    fn a_stale_completion_writes_nothing_and_a_current_one_writes() {
        // The probe: its answer describes the program it asked about.
        let mut state = Completions::default();
        let revision = state.revision;
        assert!(
            state.finish_probe(None, revision, true),
            "the login shell's probe"
        );
        assert_eq!(state.custom_found, Some(true));

        // A save made while the probe ran is newer than its answer.
        let request = state.start_request();
        let saved = state.finish_save(request, true, "pwsh".into(), vec![], true);
        assert_eq!(saved, Saved::Chosen(custom("pwsh")));
        state.commit_save(custom("pwsh"));
        assert!(
            !state.finish_probe(None, revision, false),
            "a save came first"
        );
        assert_eq!(
            state.custom_found,
            Some(true),
            "a stale probe overwrote custom_found"
        );
        let revision = state.revision;
        assert!(
            state.finish_probe(Some("pwsh"), revision, true),
            "the current probe"
        );
        assert_eq!(state.custom_found, Some(true));

        // A pick of another shell is newer than the probe's answer too.
        state.pick(Some(custom("fish")));
        assert!(
            !state.finish_probe(Some("pwsh"), revision, false),
            "a pick came first"
        );
        assert_eq!(
            state.custom_found,
            Some(true),
            "a stale probe overwrote custom_found"
        );

        // A save whose lookup lands after a newer Enter writes nothing.
        let mut state = Completions::default();
        let stale = state.start_request();
        let newer = state.start_request();
        assert_eq!(
            state.finish_save(stale, true, "pwsh".into(), vec![], true),
            Saved::Stale
        );
        assert_eq!(state.custom_found, None, "a stale save marked it found");
        assert_eq!(state.chosen, None, "a stale save chose it");
        assert!(state.custom_note.is_none(), "a stale save wrote a note");

        // Nor after a pick of another row.
        let picked = custom("fish");
        state.pick(Some(picked.clone()));
        assert_eq!(
            state.finish_save(newer, true, "pwsh".into(), vec![], true),
            Saved::Stale
        );
        assert_eq!(
            state.chosen,
            Some(picked.clone()),
            "a stale save overwrote the pick"
        );
        assert_eq!(state.custom_found, None, "a stale save marked it found");
        assert!(state.custom_note.is_none(), "a stale save wrote a note");

        // A current save writes the choice only once committed, marks it
        // found and clears the note it had.
        state.custom_note = Some(Warning::Empty);
        let request = state.start_request();
        let saved = state.finish_save(request, true, "pwsh".into(), vec!["-NoLogo".into()], true);
        let choice = custom_argv("pwsh", &["-NoLogo"], true);
        assert_eq!(saved, Saved::Chosen(choice.clone()));
        assert_eq!(
            state.chosen,
            Some(picked.clone()),
            "the choice changed before it was saved"
        );
        assert_eq!(
            note_text(&state),
            Some("Type the program to run, with its arguments.".into())
        );
        state.commit_save(choice.clone());
        assert_eq!(state.chosen, Some(choice.clone()));
        assert_eq!(state.custom_found, Some(true));
        assert_eq!(note_text(&state), None);

        // A current save of a program that isn't here writes the note only.
        let request = state.start_request();
        let saved = state.finish_save(request, false, "ghost".into(), vec![], false);
        assert_eq!(saved, Saved::Missing);
        assert_eq!(note_text(&state), Some("ghost was not found".into()));
        assert_eq!(state.custom_found, Some(true), "kept");
        assert_eq!(state.chosen, Some(choice), "unchanged");
    }

    /// A selectable choice row is reached with Tab and activates with Enter
    /// or Space from the keyboard, not just a click.
    #[gpui::test]
    fn a_selectable_choice_row_is_reached_by_tab_and_activates(cx: &mut TestAppContext) {
        struct Host {
            first: FocusHandle,
            second: FocusHandle,
            clicks: Rc<RefCell<Vec<usize>>>,
        }

        impl Render for Host {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                let row = |ix: usize, label: &str, focus: &FocusHandle| {
                    let clicks = self.clicks.clone();
                    selectable_choice_row(("row", ix), false, label.to_string(), focus)
                        .on_click(move |_, _, _| clicks.borrow_mut().push(ix))
                };
                div()
                    .size_full()
                    .child(row(0, "zsh", &self.first))
                    .child(row(1, "fish", &self.second))
            }
        }

        fn press(cx: &mut VisualTestContext, key: &str) {
            let stroke = cx
                .update(|_, cx| Keystroke::parse_with_os(key, cx.platform_info().os))
                .unwrap();
            cx.simulate_event(KeyDownEvent {
                keystroke: stroke.clone(),
                is_held: false,
                prefer_character_input: false,
            });
            cx.simulate_event(KeyUpEvent { keystroke: stroke });
        }

        cx.update(gpui_kit::init);
        let (first, second) = cx.update(|cx| (selectable_row_focus(cx), selectable_row_focus(cx)));
        let clicks = Rc::new(RefCell::new(Vec::new()));
        let (_host, vcx) = cx.add_window_view(|_, _| Host {
            first,
            second,
            clicks: clicks.clone(),
        });
        vcx.run_until_parked();
        vcx.update(|window, cx| {
            let _ = window.draw(cx);
        });
        vcx.update(|window, cx| window.focus_next(cx));
        press(vcx, "enter");
        assert_eq!(*clicks.borrow(), vec![0], "Tab reaches the first row");
        vcx.update(|window, cx| window.focus_next(cx));
        press(vcx, "space");
        assert_eq!(
            *clicks.borrow(),
            vec![0, 1],
            "Tab reaches the second row and Space activates it"
        );
    }
}
