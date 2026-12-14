//! Where agents run's terminal choices: which shell this computer's terminal
//! panes run, and which terminal application a folder opens in. The shell
//! choice lives in `features::terminal::shell`, the application choice in
//! `features::terminal::apps`; the shells and applications found here come
//! from `platform::terminals` and `platform::terminal_apps`, on the catalogs
//! of `gentle_core::terminals` and `gentle_core::terminal_apps`. Any shell the
//! catalog doesn't know is typed here as a program and its arguments.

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
    /// What the free form's lookups write when they land.
    completions: Completions,
    /// Enter's lookup of the typed program, off the main thread
    /// (`platform::terminals::program`).
    _save: Option<Task<()>>,
    _task: Option<Task<()>>,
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

/// What the free form's lookups write when they land: the probed presence of
/// the saved program (`custom_found`), the note under the field, and the
/// choice a save made. Each completion belongs to a request, and a stale one
/// writes nothing at all.
#[derive(Default)]
struct Completions {
    custom_found: Option<bool>,
    custom_note: Option<(Tone, String)>,
    chosen: Option<Choice>,
    requests: Requests,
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
    /// A new request (an Enter, even one that saves nothing).
    fn start_request(&mut self) -> u64 {
        self.requests.start()
    }

    /// A pick of `choice`: it supersedes every lookup in flight, clears the
    /// note and becomes the chosen shell.
    fn pick(&mut self, choice: Option<Choice>) {
        self.requests.start();
        self.chosen = choice;
        self.custom_note = None;
    }

    /// The probe's answer about `captured` (the custom program chosen when it
    /// started): written only while that program is still the chosen one, so
    /// a save or pick made while it ran keeps its own answer.
    fn finish_probe(&mut self, captured: Option<&str>, found: bool) -> bool {
        if !probe_is_current(captured, self.chosen.as_ref()) {
            return false;
        }
        self.custom_found = found.then_some(true);
        true
    }

    /// An Enter's lookup answer for `request`: written only while it is still
    /// the newest request, so a newer Enter or a pick keeps its own choice
    /// and note.
    fn finish_save(
        &mut self,
        request: u64,
        found: bool,
        program: String,
        args: Vec<String>,
        posix: bool,
        missing: &str,
    ) -> Saved {
        if !self.requests.is_current(request) {
            return Saved::Stale;
        }
        if !found {
            self.custom_note = Some((Tone::Warning, missing.replace("{program}", &program)));
            return Saved::Missing;
        }
        let choice = Choice::Custom(Custom {
            program,
            args,
            posix,
        });
        self.chosen = Some(choice.clone());
        self.custom_found = Some(true);
        self.custom_note = None;
        Saved::Chosen(choice)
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
            completions: Completions {
                chosen,
                ..Default::default()
            },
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
                // The answer is about the program the probe started with: a
                // save made while it ran is newer, and would show an
                // installed program as not found.
                this.terminal_choices
                    .completions
                    .finish_probe(custom.as_deref(), program.is_some());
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
        if let Some((tone, text)) = self.terminal_choices.completions.custom_note.clone() {
            column = column.child(div().pt_2().child(note(tone, text)));
        }
        column
    }

    /// Enter in the free form: the first word is the program, the rest its
    /// arguments (the app's own argv split), saved once the program is here.
    /// The lookup runs off the main thread, like the detection: a bare name
    /// can run the login shell once for the PATH.
    fn save_custom_shell(&mut self, text: String, cx: &mut Context<Self>) {
        // An Enter supersedes the lookup in flight, even an empty one that
        // saves nothing.
        let request = self.terminal_choices.completions.start_request();
        let mut argv = pi_rpc::split_args(&text);
        if argv.is_empty() {
            self.terminal_choices.completions.custom_note = Some((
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
                // A pick of another shell, or a newer Enter, came first:
                // neither this choice nor its note may land now.
                let missing = language::text(cx, "settings.general.terminal_shell.custom_missing");
                let saved = this.terminal_choices.completions.finish_save(
                    request,
                    found.is_some(),
                    program,
                    argv,
                    posix,
                    &missing,
                );
                if let Saved::Chosen(choice) = &saved {
                    shell::set_chosen(Some(choice), cx);
                }
                if saved != Saved::Stale {
                    cx.notify();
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
                choice_row(("terminal-shell", ix), selected, label)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        // The pick supersedes the lookup an Enter left in
                        // flight: its answer would overwrite this one.
                        let picked = choice.map(Choice::Catalog);
                        this.terminal_choices.completions.pick(picked.clone());
                        shell::set_chosen(picked.as_ref(), cx);
                        cx.notify();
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
}

#[cfg(test)]
mod tests {
    use super::{Completions, Requests, Saved, probe_is_current};
    use gentle_core::terminals::{Choice, Custom, SHELLS};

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

    fn note_text(state: &Completions) -> Option<&str> {
        state.custom_note.as_ref().map(|(_, text)| text.as_str())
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
        let missing = "{program} was not found";

        // The probe: its answer describes the program it asked about.
        let mut state = Completions::default();
        assert!(state.finish_probe(None, true), "the login shell's probe");
        assert_eq!(state.custom_found, Some(true));

        // A save made while the probe ran is newer than its answer.
        let request = state.start_request();
        assert_eq!(
            state.finish_save(request, true, "pwsh".into(), vec![], true, missing),
            Saved::Chosen(custom("pwsh"))
        );
        assert!(!state.finish_probe(None, false), "a save came first");
        assert_eq!(
            state.custom_found,
            Some(true),
            "a stale probe overwrote custom_found"
        );
        assert!(state.finish_probe(Some("pwsh"), true), "the current probe");
        assert_eq!(state.custom_found, Some(true));

        // A pick of another shell is newer than the probe's answer too.
        state.pick(Some(custom("fish")));
        assert!(
            !state.finish_probe(Some("pwsh"), false),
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
            state.finish_save(stale, true, "pwsh".into(), vec![], true, missing),
            Saved::Stale
        );
        assert_eq!(state.custom_found, None, "a stale save marked it found");
        assert_eq!(state.chosen, None, "a stale save chose it");
        assert!(state.custom_note.is_none(), "a stale save wrote a note");

        // Nor after a pick of another row.
        let picked = custom("fish");
        state.pick(Some(picked.clone()));
        assert_eq!(
            state.finish_save(newer, true, "pwsh".into(), vec![], true, missing),
            Saved::Stale
        );
        assert_eq!(
            state.chosen,
            Some(picked),
            "a stale save overwrote the pick"
        );
        assert_eq!(state.custom_found, None, "a stale save marked it found");
        assert!(state.custom_note.is_none(), "a stale save wrote a note");

        // A current save writes the choice, marks it found and clears the
        // note it had.
        state.custom_note = Some((super::Tone::Info, "old".into()));
        let request = state.start_request();
        let saved = state.finish_save(
            request,
            true,
            "pwsh".into(),
            vec!["-NoLogo".into()],
            true,
            missing,
        );
        let choice = custom_argv("pwsh", &["-NoLogo"], true);
        assert_eq!(saved, Saved::Chosen(choice.clone()));
        assert_eq!(state.chosen, Some(choice.clone()));
        assert_eq!(state.custom_found, Some(true));
        assert_eq!(note_text(&state), None);

        // A current save of a program that isn't here writes the note only.
        let request = state.start_request();
        let saved = state.finish_save(request, false, "ghost".into(), vec![], false, missing);
        assert_eq!(saved, Saved::Missing);
        assert_eq!(note_text(&state), Some("ghost was not found"));
        assert_eq!(state.custom_found, Some(true), "kept");
        assert_eq!(state.chosen, Some(choice), "unchanged");
    }
}
