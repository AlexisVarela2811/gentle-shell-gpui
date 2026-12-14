//! The shells a terminal pane can run, and the one the user chose: the
//! catalog of shells the app looks for, where each one installs per OS, what
//! starts it as a login shell and how a dropped path is escaped for it, plus
//! the app's `settings.json` key [`KEY`]. Looking on disk and running the shell is the
//! app's job (`platform/terminals.rs`, `features/terminal/shell.rs`).

use std::path::Path;

use serde_json::Value;

use crate::ides::{Base, Lookup, Os, Spot, spot_lookups};

/// Key of the app's `settings.json` for the chosen shell: a catalogued
/// [`Shell::id`] (`"zsh"`) or a [`Custom`] as
/// `{"program": …, "args": […], "posix": …}`; missing or unknown means the
/// system's login shell.
pub const KEY: &str = "terminalShell";

/// How a path dropped on a pane is escaped for a shell: each shell reads its
/// own quoting (`crate::terminal_drop`). Every shell of [`SHELLS`] says which
/// one it reads, so a new entry has to choose.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Quoting {
    /// sh syntax (sh, bash, zsh, ksh, Git Bash): a backslash before each
    /// special character, `$'…'` for control characters.
    Sh,
    /// fish: `'…'` with only `'` and `\` escaped, a control character written
    /// as fish's own escape outside the quotes. fish has no `$'…'`.
    Fish,
    /// PowerShell: a single-quoted verbatim string, `'` doubled; `$` never
    /// expands there.
    PowerShell,
    /// cmd: double quotes around a name that needs them; a path holding a
    /// control character is refused (cmd cannot write one literally).
    Cmd,
    /// Nushell: `"…"` with `\` escapes (`$"…"` is the interpolating one).
    Nu,
    /// tcsh: `'…'` verbatim (`$` and backtick are literal inside), history
    /// `!` escaped with `\`, `'` closed and escaped; a path holding a control
    /// character is refused.
    Tcsh,
    /// Elvish: `"…"` with `\` escapes; `$` is not interpolated there.
    Elvish,
    /// xonsh: a raw Python `r'…'` literal (`$NAME` expands in every non-raw
    /// subprocess string); a path a raw string cannot hold is one `@('…')`
    /// Python expression.
    Xonsh,
}

/// A shell a terminal pane can run.
#[derive(Debug, PartialEq, Eq)]
pub struct Shell {
    /// What the settings file calls it.
    pub id: &'static str,
    pub name: &'static str,
    /// The arguments that start it as a login shell (none when it has no
    /// such flag, and then it starts the way it always does).
    pub login_args: &'static [&'static str],
    /// How a path dropped on the pane is escaped for it
    /// (`crate::terminal_drop`).
    pub quoting: Quoting,
    mac: &'static [Spot],
    windows: &'static [Spot],
    linux: &'static [Spot],
}

impl Shell {
    /// Where to look on `os`, most preferred first; the first hit is used.
    pub fn lookups(&self, os: Os) -> Vec<Lookup> {
        spot_lookups(match os {
            Os::Mac => self.mac,
            Os::Windows => self.windows,
            Os::Linux => self.linux,
        })
    }

    /// The program found at `path` and the arguments that start it.
    pub fn argv(&self, path: &Path) -> (String, Vec<String>) {
        let program = path.to_string_lossy().into_owned();
        let args = self.login_args.iter().map(|arg| arg.to_string()).collect();
        (program, args)
    }

    /// Whether `name` (a bare file name) is this shell's program: any command
    /// or path its catalog entries name, `.exe` aside.
    fn is_program(&self, name: &str) -> bool {
        [Os::Mac, Os::Windows, Os::Linux]
            .into_iter()
            .flat_map(|os| self.lookups(os))
            .any(|lookup| {
                let named = match lookup {
                    Lookup::Command(command) => command.to_string(),
                    Lookup::Path(_, path) => path,
                };
                program_name(&named) == name
            })
    }
}

/// `program`'s file name, without `.exe` and in lower case, so a typed
/// `C:\…\pwsh.exe` and a catalog's `pwsh` compare equal.
fn program_name(program: &str) -> String {
    let base = program.rsplit(['/', '\\']).next().unwrap_or(program);
    let lower = base.to_ascii_lowercase();
    lower.strip_suffix(".exe").unwrap_or(&lower).to_string()
}

/// The quoting of the catalogued shell `program` names, when the catalog
/// knows it: a typed `pwsh -NoLogo` runs PowerShell, so a path dropped on
/// its pane is escaped the way PowerShell reads it, whatever the sh toggle
/// says.
pub fn quoting_of(program: &str) -> Option<Quoting> {
    let name = program_name(program);
    SHELLS
        .iter()
        .find(|shell| shell.is_program(&name))
        .map(|shell| shell.quoting)
}

/// How a dropped path is escaped for a program the catalog doesn't name:
/// the dialect of the catalogued shell its name matches, else the user's sh
/// toggle. An unknown program keeps the Windows quoting when the toggle is
/// off: it may be a Windows shell, which reads double quotes and takes sh
/// escapes literally.
pub fn custom_quoting(program: &str, posix: bool) -> Quoting {
    quoting_of(program).unwrap_or(if posix { Quoting::Sh } else { Quoting::Cmd })
}

/// The shells the app looks for, in the order Configuration lists them.
pub const SHELLS: &[Shell] = &[
    Shell {
        id: "zsh",
        name: "zsh",
        login_args: &["-l"],
        quoting: Quoting::Sh,
        mac: &[Spot::Path(Base::Root, "bin/zsh"), Spot::Command("zsh")],
        windows: &[],
        linux: &[Spot::Path(Base::Root, "bin/zsh"), Spot::Command("zsh")],
    },
    Shell {
        id: "bash",
        name: "bash",
        login_args: &["-l"],
        quoting: Quoting::Sh,
        mac: &[Spot::Path(Base::Root, "bin/bash"), Spot::Command("bash")],
        windows: &[],
        linux: &[Spot::Path(Base::Root, "bin/bash"), Spot::Command("bash")],
    },
    Shell {
        id: "fish",
        name: "fish",
        login_args: &["-l"],
        quoting: Quoting::Fish,
        mac: &[
            Spot::Command("fish"),
            Spot::Path(Base::Root, "opt/homebrew/bin/fish"),
            Spot::Path(Base::Root, "usr/local/bin/fish"),
        ],
        windows: &[],
        linux: &[
            Spot::Path(Base::Root, "usr/bin/fish"),
            Spot::Command("fish"),
        ],
    },
    Shell {
        id: "nu",
        name: "Nushell",
        login_args: &["--login"],
        quoting: Quoting::Nu,
        mac: &[Spot::Command("nu")],
        windows: &[Spot::Command("nu.exe")],
        linux: &[Spot::Command("nu")],
    },
    Shell {
        id: "ksh",
        name: "ksh",
        login_args: &["-l"],
        quoting: Quoting::Sh,
        mac: &[Spot::Path(Base::Root, "bin/ksh")],
        windows: &[],
        linux: &[Spot::Command("ksh"), Spot::Path(Base::Root, "bin/ksh")],
    },
    Shell {
        id: "tcsh",
        name: "tcsh",
        login_args: &["-l"],
        quoting: Quoting::Tcsh,
        mac: &[Spot::Path(Base::Root, "bin/tcsh")],
        windows: &[],
        linux: &[Spot::Command("tcsh")],
    },
    Shell {
        id: "elvish",
        name: "Elvish",
        login_args: &[],
        quoting: Quoting::Elvish,
        mac: &[Spot::Command("elvish")],
        windows: &[],
        linux: &[Spot::Command("elvish")],
    },
    Shell {
        id: "xonsh",
        name: "xonsh",
        login_args: &[],
        quoting: Quoting::Xonsh,
        mac: &[Spot::Command("xonsh")],
        windows: &[],
        linux: &[Spot::Command("xonsh")],
    },
    Shell {
        id: "pwsh",
        name: "PowerShell",
        login_args: &[],
        quoting: Quoting::PowerShell,
        mac: &[
            Spot::Command("pwsh"),
            Spot::Path(Base::Root, "usr/local/bin/pwsh"),
        ],
        windows: &[Spot::Command("pwsh.exe")],
        linux: &[
            Spot::Command("pwsh"),
            Spot::Path(Base::Root, "usr/bin/pwsh"),
        ],
    },
    Shell {
        id: "powershell",
        name: "Windows PowerShell",
        login_args: &[],
        quoting: Quoting::PowerShell,
        mac: &[],
        windows: &[Spot::Command("powershell.exe")],
        linux: &[],
    },
    Shell {
        id: "cmd",
        name: "Command Prompt",
        login_args: &[],
        quoting: Quoting::Cmd,
        mac: &[],
        windows: &[Spot::Command("cmd.exe")],
        linux: &[],
    },
    Shell {
        id: "git-bash",
        name: "Git Bash",
        login_args: &["-l"],
        quoting: Quoting::Sh,
        mac: &[],
        windows: &[
            Spot::Path(Base::ProgramFiles, "Git/bin/bash.exe"),
            Spot::Path(Base::LocalAppData, "Programs/Git/bin/bash.exe"),
        ],
        linux: &[],
    },
];

/// The saved choice: a shell of [`SHELLS`], or any program the user typed
/// with its own arguments (the shell the catalog doesn't know).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Choice {
    /// A shell of the catalog.
    Catalog(&'static Shell),
    /// A program the catalog doesn't know.
    Custom(Custom),
}

/// A program the catalog doesn't know: what the user typed, the arguments
/// that start it, and whether it accepts sh-style quoting (only the user can
/// say for a program the catalog can't answer for).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Custom {
    pub program: String,
    pub args: Vec<String>,
    pub posix: bool,
}

/// The saved choice, or `None` for the system's login shell (also for a
/// value this version doesn't know).
pub fn choice(value: &Value) -> Option<Choice> {
    if let Some(id) = value.as_str() {
        return SHELLS
            .iter()
            .find(|shell| shell.id == id)
            .map(Choice::Catalog);
    }
    let object = value.as_object()?;
    let program = object.get("program")?.as_str().filter(|p| !p.is_empty())?;
    let args = object
        .get("args")
        .and_then(Value::as_array)
        .map(|args| {
            args.iter()
                .filter_map(|arg| arg.as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default();
    let posix = object
        .get("posix")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    Some(Choice::Custom(Custom {
        program: program.to_string(),
        args,
        posix,
    }))
}

/// The settings value for `choice` (`None`: the system's login shell).
pub fn choice_json(choice: Option<&Choice>) -> Value {
    match choice {
        None => Value::Null,
        Some(Choice::Catalog(shell)) => Value::from(shell.id),
        Some(Choice::Custom(custom)) => serde_json::json!({
            "program": custom.program,
            "args": custom.args,
            "posix": custom.posix,
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_catalogued_choice_round_trips_and_anything_unknown_is_the_login_shell() {
        let zsh = Choice::Catalog(SHELLS.iter().find(|shell| shell.id == "zsh").unwrap());
        let Some(Choice::Catalog(zsh)) = choice(&choice_json(Some(&zsh))) else {
            panic!("zsh does not round trip");
        };
        assert_eq!(zsh.name, "zsh");
        let Some(Choice::Catalog(zsh)) = choice(&json!("zsh")) else {
            panic!("zsh is in the catalog");
        };
        assert_eq!(zsh.name, "zsh");
        assert!(choice(&json!("csh")).is_none());
        assert!(choice(&Value::Null).is_none());
        assert_eq!(choice_json(None), Value::Null);
    }

    #[test]
    fn a_custom_choice_round_trips_with_its_arguments_and_posix() {
        let custom = Choice::Custom(Custom {
            program: "/opt/homebrew/bin/fish".to_string(),
            args: vec!["-l".to_string(), "--no-config".to_string()],
            posix: true,
        });
        assert_eq!(
            choice_json(Some(&custom)),
            json!({
                "program": "/opt/homebrew/bin/fish",
                "args": ["-l", "--no-config"],
                "posix": true,
            })
        );
        assert_eq!(choice(&choice_json(Some(&custom))), Some(custom));
        // A program and nothing else still round trips.
        let bare = Choice::Custom(Custom {
            program: "pwsh".to_string(),
            args: Vec::new(),
            posix: false,
        });
        assert_eq!(choice(&choice_json(Some(&bare))), Some(bare));
    }

    #[test]
    fn an_object_without_a_program_is_the_login_shell() {
        assert!(choice(&json!({ "args": ["-l"], "posix": true })).is_none());
        assert!(choice(&json!({ "program": "", "args": [] })).is_none());
        assert!(choice(&json!({ "program": 7 })).is_none());
    }

    #[test]
    fn ids_and_names_are_unique() {
        let mut ids: Vec<_> = SHELLS.iter().map(|shell| shell.id).collect();
        ids.sort_unstable();
        ids.dedup();
        assert_eq!(ids.len(), SHELLS.len());
        let mut names: Vec<_> = SHELLS.iter().map(|shell| shell.name).collect();
        names.sort_unstable();
        names.dedup();
        assert_eq!(names.len(), SHELLS.len());
    }

    #[test]
    fn every_shell_installs_somewhere_and_nowhere_it_should_not() {
        for shell in SHELLS {
            let found = [Os::Mac, Os::Windows, Os::Linux]
                .into_iter()
                .any(|os| !shell.lookups(os).is_empty());
            assert!(found, "{} is nowhere", shell.id);
            for os in [Os::Mac, Os::Windows, Os::Linux] {
                let lookups = shell.lookups(os);
                assert!(
                    lookups.iter().all(|lookup| match lookup {
                        Lookup::Command(name) => !name.is_empty(),
                        Lookup::Path(_, path) => !path.is_empty() && !path.starts_with('/'),
                    }),
                    "{} on {os:?}",
                    shell.id
                );
            }
        }
        // The shell each OS ships, and the ones it doesn't.
        for (os, id) in [
            (Os::Mac, "zsh"),
            (Os::Mac, "bash"),
            (Os::Linux, "zsh"),
            (Os::Linux, "bash"),
            (Os::Linux, "fish"),
            (Os::Windows, "powershell"),
            (Os::Windows, "cmd"),
            (Os::Windows, "pwsh"),
            (Os::Windows, "git-bash"),
            (Os::Mac, "pwsh"),
        ] {
            let shell = SHELLS.iter().find(|shell| shell.id == id).unwrap();
            assert!(!shell.lookups(os).is_empty(), "{id} on {os:?}");
        }
        let windows = |id: &str| {
            let shell = SHELLS.iter().find(|shell| shell.id == id).unwrap();
            shell.lookups(Os::Windows).is_empty()
        };
        assert!(windows("zsh") && windows("bash") && windows("fish"));
    }

    #[test]
    fn a_shell_starts_as_a_login_shell_where_it_can() {
        let argv = |id: &str, path: &str| {
            SHELLS
                .iter()
                .find(|shell| shell.id == id)
                .unwrap()
                .argv(Path::new(path))
        };
        assert_eq!(
            argv("zsh", "/bin/zsh"),
            ("/bin/zsh".to_string(), vec!["-l".to_string()])
        );
        assert_eq!(
            argv("fish", "/opt/homebrew/bin/fish"),
            ("/opt/homebrew/bin/fish".to_string(), vec!["-l".to_string()])
        );
        assert_eq!(
            argv("cmd", r"C:\Windows\System32\cmd.exe").1,
            Vec::<String>::new()
        );
        assert_eq!(
            argv("nu", "/usr/local/bin/nu"),
            ("/usr/local/bin/nu".to_string(), vec!["--login".to_string()])
        );
    }

    #[test]
    fn every_shell_says_which_quoting_a_dropped_path_gets() {
        let quoting = |id: &str| SHELLS.iter().find(|shell| shell.id == id).unwrap().quoting;
        // sh syntax, on Windows too (Git Bash).
        for id in ["zsh", "bash", "ksh", "git-bash"] {
            assert_eq!(quoting(id), Quoting::Sh, "{id}");
        }
        // Their own syntax: a dropped path must not be quoted as sh, and
        // PowerShell on Linux or macOS must not get Windows quoting either.
        assert_eq!(quoting("fish"), Quoting::Fish);
        assert_eq!(quoting("pwsh"), Quoting::PowerShell);
        assert_eq!(quoting("powershell"), Quoting::PowerShell);
        assert_eq!(quoting("cmd"), Quoting::Cmd);
        assert_eq!(quoting("nu"), Quoting::Nu);
        assert_eq!(quoting("tcsh"), Quoting::Tcsh);
        assert_eq!(quoting("elvish"), Quoting::Elvish);
        assert_eq!(quoting("xonsh"), Quoting::Xonsh);
    }

    /// Git Bash is only looked for where Git for Windows installs: a bare
    /// `bash.exe` on the PATH may be WSL's launcher, which is no Git Bash.
    #[test]
    fn git_bash_is_only_looked_for_where_git_for_windows_installs() {
        let git_bash = SHELLS.iter().find(|shell| shell.id == "git-bash").unwrap();
        let lookups = git_bash.lookups(Os::Windows);
        assert!(!lookups.is_empty());
        assert!(
            lookups.iter().all(|lookup| match lookup {
                Lookup::Path(_, path) => path.ends_with("Git/bin/bash.exe"),
                Lookup::Command(name) => panic!("a bare {name} may be WSL's bash"),
            }),
            "{lookups:?}"
        );
    }

    /// A typed program is quoted for the shell its name names: `pwsh
    /// -NoLogo` runs PowerShell, so a dropped path is PowerShell's, not
    /// sh's or Windows'. A name the catalog doesn't know keeps the toggle.
    #[test]
    fn a_typed_program_is_quoted_for_the_shell_it_names() {
        assert_eq!(custom_quoting("pwsh", false), Quoting::PowerShell);
        assert_eq!(custom_quoting("pwsh", true), Quoting::PowerShell);
        assert_eq!(custom_quoting("/usr/local/bin/fish", true), Quoting::Fish);
        assert_eq!(
            custom_quoting(
                r"C:\Windows\System32\WindowsPowerShell\v1.0\powershell.exe",
                false
            ),
            Quoting::PowerShell
        );
        assert_eq!(
            custom_quoting(r"C:\Program Files\Git\bin\bash.exe", false),
            Quoting::Sh
        );
        assert_eq!(custom_quoting("my-own-shell", true), Quoting::Sh);
        assert_eq!(custom_quoting("/opt/own/shell", false), Quoting::Cmd);
    }
}
