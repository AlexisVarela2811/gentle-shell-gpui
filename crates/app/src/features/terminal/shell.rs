//! The shell a terminal pane of this computer runs: the login shell this app
//! always ran, or the one the user picked in Configuration → Where agents run
//! (the app's `settings.json` key [`KEY`]). The shells themselves are
//! `gentle_core::terminals`; what is installed here, `platform::terminals`.

use gentle_core::terminals::{self, Choice, KEY};
use gpui_kit::{App, Global};

/// A shell of this computer, ready to run.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LocalShell {
    program: String,
    args: Vec<String>,
    /// Whether it accepts sh-style quoting: a path dropped on the pane is
    /// escaped for it (`gentle_core::terminal_drop`).
    posix: bool,
}

impl LocalShell {
    pub fn new(program: impl Into<String>, args: Vec<String>, posix: bool) -> Self {
        Self {
            program: program.into(),
            args,
            posix,
        }
    }

    pub fn program(&self) -> &str {
        &self.program
    }

    pub fn args(&self) -> &[String] {
        &self.args
    }

    pub fn posix(&self) -> bool {
        self.posix
    }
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

/// Read the saved choice.
pub fn init(cx: &mut App) {
    cx.set_global(Saved { choice: read() });
}

/// The shell the user picked; `None` is the system's login shell.
pub fn chosen(cx: &App) -> Option<&Choice> {
    cx.try_global::<Saved>()
        .and_then(|saved| saved.choice.as_ref())
}

pub fn set_chosen(choice: Option<&Choice>, cx: &mut App) {
    cx.set_global(Saved {
        choice: choice.cloned(),
    });
    if let Some(path) = crate::shared::themes::store_path()
        && let Err(err) =
            crate::shared::themes::write_key(&path, KEY, terminals::choice_json(choice))
    {
        eprintln!("gentle-shell-gpui: could not save the terminal shell: {err}");
    }
}

/// The shell a pane of this computer runs: the chosen one while it is
/// installed here, the login shell otherwise.
pub fn local_shell(cx: &App) -> LocalShell {
    let Some(choice) = chosen(cx) else {
        return login_shell();
    };
    match choice {
        Choice::Catalog(shell) => {
            crate::platform::terminals::locate(shell).map_or_else(login_shell, |installed| {
                let (program, args) = installed.shell.argv(&installed.path);
                LocalShell::new(program, args, installed.shell.posix)
            })
        }
        Choice::Custom(custom) => {
            crate::platform::terminals::program(&custom.program).map_or_else(login_shell, |path| {
                LocalShell::new(
                    path.to_string_lossy().into_owned(),
                    custom.args.clone(),
                    custom.posix,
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
        assert!(login_shell().posix() || cfg!(windows));
        assert!(!login_shell().program().is_empty());
    }

    #[test]
    fn a_catalogued_shell_starts_with_its_own_arguments() {
        let Some(Choice::Catalog(shell)) = terminals::choice(&json!("zsh")) else {
            panic!("zsh is in the catalog");
        };
        let (program, args) = shell.argv(std::path::Path::new("/bin/zsh"));
        let local = LocalShell::new(program, args, shell.posix);
        assert_eq!(local.program(), "/bin/zsh");
        assert_eq!(local.args(), ["-l"]);
        assert!(local.posix());
    }
}
