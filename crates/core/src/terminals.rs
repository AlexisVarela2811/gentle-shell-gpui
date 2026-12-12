//! The shells a terminal pane can run, and the one the user chose: the
//! catalog of shells the app looks for, where each one installs per OS, what
//! starts it as a login shell and whether it reads sh syntax, plus the app's
//! `settings.json` key [`KEY`]. Looking on disk and running the shell is the
//! app's job (`platform/terminals.rs`, `features/terminal/shell.rs`).

use std::path::Path;

use serde_json::Value;

use crate::ides::{Base, Lookup, Os, Spot, spot_lookups};

/// Key of the app's `settings.json` for the chosen [`Shell::id`]; missing or
/// unknown means the system's login shell.
pub const KEY: &str = "terminalShell";

/// A shell a terminal pane can run.
#[derive(Debug)]
pub struct Shell {
    /// What the settings file calls it.
    pub id: &'static str,
    pub name: &'static str,
    /// The arguments that start it as a login shell (none when it has no
    /// such flag, and then it starts the way it always does).
    pub login_args: &'static [&'static str],
    /// Whether it reads POSIX sh syntax: a path dropped on the pane is
    /// escaped for it (`crate::terminal_drop`).
    pub posix: bool,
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
}

/// The shells the app looks for, in the order Configuration lists them.
pub const SHELLS: &[Shell] = &[
    Shell {
        id: "zsh",
        name: "zsh",
        login_args: &["-l"],
        posix: true,
        mac: &[Spot::Path(Base::Root, "bin/zsh"), Spot::Command("zsh")],
        windows: &[],
        linux: &[Spot::Path(Base::Root, "bin/zsh"), Spot::Command("zsh")],
    },
    Shell {
        id: "bash",
        name: "bash",
        login_args: &["-l"],
        posix: true,
        mac: &[Spot::Path(Base::Root, "bin/bash"), Spot::Command("bash")],
        windows: &[],
        linux: &[Spot::Path(Base::Root, "bin/bash"), Spot::Command("bash")],
    },
    Shell {
        id: "fish",
        name: "fish",
        login_args: &["-l"],
        posix: true,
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
        posix: false,
        mac: &[Spot::Command("nu")],
        windows: &[Spot::Command("nu.exe")],
        linux: &[Spot::Command("nu")],
    },
    Shell {
        id: "ksh",
        name: "ksh",
        login_args: &["-l"],
        posix: true,
        mac: &[Spot::Path(Base::Root, "bin/ksh")],
        windows: &[],
        linux: &[Spot::Command("ksh"), Spot::Path(Base::Root, "bin/ksh")],
    },
    Shell {
        id: "tcsh",
        name: "tcsh",
        login_args: &["-l"],
        posix: false,
        mac: &[Spot::Path(Base::Root, "bin/tcsh")],
        windows: &[],
        linux: &[Spot::Command("tcsh")],
    },
    Shell {
        id: "elvish",
        name: "Elvish",
        login_args: &[],
        posix: false,
        mac: &[Spot::Command("elvish")],
        windows: &[],
        linux: &[Spot::Command("elvish")],
    },
    Shell {
        id: "xonsh",
        name: "xonsh",
        login_args: &[],
        posix: false,
        mac: &[Spot::Command("xonsh")],
        windows: &[],
        linux: &[Spot::Command("xonsh")],
    },
    Shell {
        id: "pwsh",
        name: "PowerShell",
        login_args: &[],
        posix: false,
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
        posix: false,
        mac: &[],
        windows: &[Spot::Command("powershell.exe")],
        linux: &[],
    },
    Shell {
        id: "cmd",
        name: "Command Prompt",
        login_args: &[],
        posix: false,
        mac: &[],
        windows: &[Spot::Command("cmd.exe")],
        linux: &[],
    },
    Shell {
        id: "git-bash",
        name: "Git Bash",
        login_args: &["-l"],
        posix: true,
        mac: &[],
        windows: &[
            Spot::Path(Base::ProgramFiles, "Git/bin/bash.exe"),
            Spot::Path(Base::LocalAppData, "Programs/Git/bin/bash.exe"),
            Spot::Command("bash.exe"),
        ],
        linux: &[],
    },
];

/// The saved shell choice, or `None` for the system's login shell (also for
/// a value this version doesn't know).
pub fn choice(value: &Value) -> Option<&'static Shell> {
    let id = value.as_str()?;
    SHELLS.iter().find(|shell| shell.id == id)
}

/// The settings value for `shell` (`None`: the system's login shell).
pub fn choice_json(shell: Option<&Shell>) -> Value {
    shell.map_or(Value::Null, |shell| Value::from(shell.id))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn the_choice_round_trips_and_anything_unknown_is_the_login_shell() {
        let zsh = choice(&json!("zsh")).unwrap();
        assert_eq!(zsh.name, "zsh");
        assert_eq!(choice(&choice_json(Some(zsh))).unwrap().id, "zsh");
        assert!(choice(&json!("csh")).is_none());
        assert!(choice(&Value::Null).is_none());
        assert_eq!(choice_json(None), Value::Null);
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
    fn a_dropped_path_is_escaped_for_the_shell_that_reads_it() {
        let posix = |id: &str| SHELLS.iter().find(|shell| shell.id == id).unwrap().posix;
        // sh syntax, on Windows too (Git Bash).
        assert!(posix("zsh") && posix("bash") && posix("fish") && posix("git-bash"));
        // Their own syntax: a dropped path must not be quoted as sh.
        assert!(!posix("cmd") && !posix("powershell") && !posix("pwsh") && !posix("nu"));
    }
}
