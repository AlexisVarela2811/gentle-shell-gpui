//! The shell a terminal pane of this computer runs: the login shell this app
//! always ran, or the one the user picked in Configuration → Where agents run
//! (the app's `settings.json` key [`KEY`]). The shells themselves are
//! `gentle_core::terminals`; what is installed here, `platform::terminals`.

use std::path::Path;

use gentle_core::terminals::{self, Choice, KEY, Quoting};
use gpui_kit::{App, Global};

/// A shell of this computer, ready to run.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LocalShell {
    program: String,
    args: Vec<String>,
    /// How a path dropped on the pane is escaped for it
    /// (`gentle_core::terminal_drop`).
    quoting: Quoting,
}

impl LocalShell {
    /// A shell whose quoting comes from the program's name through the
    /// catalog (`login_shell_quoting`), falling back to `posix`: sh syntax
    /// when it is true, cmd's quoting when it is false.
    pub fn new(program: impl Into<String>, args: Vec<String>, posix: bool) -> Self {
        let program = program.into();
        let quoting = login_shell_quoting(&program, posix);
        Self::with_quoting(program, args, quoting)
    }

    /// A shell of a catalogued dialect ([`Quoting`]).
    pub fn with_quoting(program: impl Into<String>, args: Vec<String>, quoting: Quoting) -> Self {
        Self {
            program: program.into(),
            args,
            quoting,
        }
    }

    pub fn program(&self) -> &str {
        &self.program
    }

    pub fn args(&self) -> &[String] {
        &self.args
    }

    pub fn quoting(&self) -> Quoting {
        self.quoting
    }
}

/// How a dropped path is escaped for the login shell `program` names: its
/// catalogued dialect, else sh syntax on Unix and cmd's quoting on Windows
/// (the shell a computer there hands a pane).
fn login_shell_quoting(program: &str, unix: bool) -> Quoting {
    terminals::custom_quoting(program, unix)
}

/// The login shell this computer hands a pane when nothing is chosen.
#[cfg(unix)]
pub fn login_shell() -> LocalShell {
    let program = std::env::var("SHELL")
        .ok()
        .filter(|s| !s.is_empty() && std::path::Path::new(s).exists())
        .or_else(|| {
            std::path::Path::new("/bin/zsh")
                .exists()
                .then(|| "/bin/zsh".to_string())
        })
        .unwrap_or_else(|| "/bin/sh".to_string());
    LocalShell::new(program, vec!["-l".to_string()], true)
}

/// The login shell this computer hands a pane when nothing is chosen.
#[cfg(windows)]
pub fn login_shell() -> LocalShell {
    let program = std::env::var("COMSPEC")
        .ok()
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "powershell.exe".to_string());
    LocalShell::new(program, Vec::new(), false)
}

#[derive(Clone, Default)]
struct Saved {
    /// `None`: the system's login shell.
    choice: Option<Choice>,
}

impl Global for Saved {}

fn read() -> Option<Choice> {
    let path = crate::shared::themes::store_path()?;
    crate::shared::themes::read_key(&path, KEY).and_then(|value| terminals::choice(&value))
}

/// Set the chosen shell in memory only (a test): the settings file is not
/// touched.
#[cfg(test)]
pub(crate) fn choose_for_test(choice: Option<&Choice>, cx: &mut App) {
    cx.set_global(Saved {
        choice: choice.cloned(),
    });
}

/// Read the saved choice.
pub fn init(cx: &mut App) {
    cx.set_global(Saved { choice: read() });
}

/// The shell the user picked; `None` is the system's login shell.
pub fn chosen(cx: &App) -> Option<&Choice> {
    cx.try_global::<Saved>()
        .and_then(|saved| saved.choice.as_ref())
}

/// Save `choice` and make it the shell in memory: the write happens first,
/// so a choice that cannot be saved leaves the previous one in place.
pub fn set_chosen(choice: Option<&Choice>, cx: &mut App) -> std::io::Result<()> {
    let path = crate::shared::themes::store_path();
    set_chosen_at(path.as_deref(), choice, cx)
}

fn set_chosen_at(
    path: Option<&Path>,
    choice: Option<&Choice>,
    cx: &mut App,
) -> std::io::Result<()> {
    let path = path.ok_or_else(|| std::io::Error::other("no data folder"))?;
    crate::shared::themes::write_key(path, KEY, terminals::choice_json(choice))?;
    cx.set_global(Saved {
        choice: choice.cloned(),
    });
    Ok(())
}

/// The shell `choice` names: the chosen one while it is installed here, the
/// login shell otherwise. Reads the disk and may run the login shell once
/// for the PATH: call it off the main thread (`TerminalView::new`).
pub fn resolve(choice: Option<&Choice>) -> LocalShell {
    let Some(choice) = choice else {
        return login_shell();
    };
    match choice {
        Choice::Catalog(shell) => {
            crate::platform::terminals::locate(shell).map_or_else(login_shell, |installed| {
                let (program, args) = installed.shell.argv(&installed.path);
                LocalShell::with_quoting(program, args, installed.shell.quoting)
            })
        }
        Choice::Custom(custom) => {
            crate::platform::terminals::program(&custom.program).map_or_else(login_shell, |path| {
                LocalShell::with_quoting(
                    path.to_string_lossy().into_owned(),
                    custom.args.clone(),
                    // A typed `pwsh -NoLogo` is PowerShell, whatever the
                    // sh toggle says.
                    terminals::custom_quoting(&custom.program, custom.posix),
                )
            })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn nothing_chosen_keeps_the_login_shell_of_this_computer() {
        assert_eq!(
            login_shell().quoting(),
            super::login_shell_quoting(login_shell().program(), cfg!(unix))
        );
        assert!(!login_shell().program().is_empty());
    }

    /// The login shell is quoted for the program it names: PowerShell is not
    /// cmd (double quotes would expand `$(...)`), fish is not sh (`$'…'` is
    /// invalid there), and a program the catalog doesn't know keeps the
    /// platform's shell.
    #[test]
    fn a_login_shell_is_quoted_for_the_program_it_names() {
        assert_eq!(
            super::login_shell_quoting("powershell.exe", false),
            Quoting::PowerShell
        );
        assert_eq!(super::login_shell_quoting("cmd.exe", false), Quoting::Cmd);
        assert_eq!(
            super::login_shell_quoting("/opt/homebrew/bin/fish", true),
            Quoting::Fish
        );
        assert_eq!(
            super::login_shell_quoting("/usr/local/bin/pwsh", true),
            Quoting::PowerShell
        );
        assert_eq!(super::login_shell_quoting("/bin/zsh", true), Quoting::Sh);
    }

    /// A choice that cannot be written leaves the previous one in place so
    /// what the settings show is what a restart reads back.
    #[gpui::test]
    fn a_choice_that_cannot_be_saved_leaves_the_previous_one(cx: &mut gpui_kit::TestAppContext) {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!(
            "gentle-terminal-shell-choice-{}-{nanos}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("settings.json");
        // Unreadable settings refuse the write, as a read-only folder would.
        std::fs::write(&path, "not json").unwrap();
        let zsh = terminals::SHELLS
            .iter()
            .find(|shell| shell.id == "zsh")
            .unwrap();
        let fish = terminals::SHELLS
            .iter()
            .find(|shell| shell.id == "fish")
            .unwrap();

        cx.update(|cx| {
            gpui_kit::init(cx);
            choose_for_test(Some(&Choice::Catalog(zsh)), cx);
            assert!(
                set_chosen_at(None, Some(&Choice::Catalog(fish)), cx).is_err(),
                "a missing settings path reported success"
            );
            assert_eq!(
                chosen(cx),
                Some(&Choice::Catalog(zsh)),
                "a missing settings path changed the chosen shell"
            );
            assert!(
                set_chosen_at(Some(&path), Some(&Choice::Catalog(fish)), cx).is_err(),
                "an unwritable settings file reported success"
            );
            assert_eq!(
                chosen(cx),
                Some(&Choice::Catalog(zsh)),
                "a failed write changed the chosen shell"
            );
        });

        std::fs::remove_file(&path).unwrap();
        cx.update(|cx| {
            set_chosen_at(Some(&path), Some(&Choice::Catalog(fish)), cx).unwrap();
            assert_eq!(chosen(cx), Some(&Choice::Catalog(fish)));
        });
        let saved = crate::shared::themes::read_key(&path, KEY).unwrap();
        assert_eq!(saved, json!("fish"));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_catalogued_shell_starts_with_its_own_arguments() {
        let Some(Choice::Catalog(shell)) = terminals::choice(&json!("zsh")) else {
            panic!("zsh is in the catalog");
        };
        let (program, args) = shell.argv(std::path::Path::new("/bin/zsh"));
        let local = LocalShell::with_quoting(program, args, shell.quoting);
        assert_eq!(local.program(), "/bin/zsh");
        assert_eq!(local.args(), ["-l"]);
        assert_eq!(local.quoting(), Quoting::Sh);
    }
}
