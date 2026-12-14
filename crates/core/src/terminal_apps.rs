//! Terminal applications a folder can be opened in: where each one installs
//! on macOS, Windows and Linux, and the command that opens a folder in it,
//! plus the app's `settings.json` key [`KEY`]. Looking on disk and starting
//! the app is the app's job (`platform/terminal_apps.rs`); the shells a
//! terminal pane runs are `crate::terminals`.

use std::ffi::OsString;
use std::path::{Path, PathBuf};

use serde_json::Value;

use crate::ides::{Base, Lookup, MAC_SYSTEM_APP_DIRS, Os, Spot, app_lookups, mac_lookups};

/// Key of the app's `settings.json` for the chosen [`TerminalApp::id`].
pub const KEY: &str = "externalTerminal";

/// What a catalog entry's arguments put in place of a folder.
const DIR: &str = "$dir";

/// A terminal application a folder opens in.
#[derive(Debug)]
pub struct TerminalApp {
    /// What the settings file calls it.
    pub id: &'static str,
    pub name: &'static str,
    /// macOS app bundles, looked up in the usual app folders.
    mac: &'static [&'static str],
    windows: &'static [Spot],
    linux: &'static [Spot],
    /// Its arguments that open a folder, [`DIR`] standing for the folder.
    /// Unused on macOS, where an app bundle opens a folder with `open -a`.
    folder_args: &'static [&'static str],
}

impl TerminalApp {
    /// Where to look on `os`, most preferred first; the first hit is used.
    pub fn lookups(&self, os: Os) -> Vec<Lookup> {
        let mut lookups = app_lookups(os, self.mac, self.windows, self.linux);
        // The terminal the system ships is in `Utilities` (or `CoreServices`
        // before it), not among the usual app folders.
        if os == Os::Mac {
            lookups.extend(mac_lookups(self.mac, &MAC_SYSTEM_APP_DIRS));
        }
        lookups
    }
}

/// The terminal applications the app looks for, in the order Configuration
/// lists them.
pub const APPS: &[TerminalApp] = &[
    TerminalApp {
        id: "terminal",
        name: "Terminal",
        mac: &["Terminal.app"],
        windows: &[],
        linux: &[],
        folder_args: &[],
    },
    TerminalApp {
        id: "iterm",
        name: "iTerm2",
        mac: &["iTerm.app"],
        windows: &[],
        linux: &[],
        folder_args: &[],
    },
    TerminalApp {
        id: "ghostty",
        name: "Ghostty",
        mac: &["Ghostty.app"],
        windows: &[],
        linux: &[Spot::Command("ghostty")],
        folder_args: &["--working-directory", DIR],
    },
    TerminalApp {
        id: "warp",
        name: "Warp",
        mac: &["Warp.app"],
        windows: &[],
        linux: &[],
        folder_args: &[],
    },
    TerminalApp {
        id: "windows-terminal",
        name: "Windows Terminal",
        mac: &[],
        windows: &[Spot::Command("wt.exe")],
        linux: &[],
        folder_args: &["-d", DIR],
    },
    TerminalApp {
        id: "alacritty",
        name: "Alacritty",
        mac: &["Alacritty.app"],
        windows: &[
            Spot::Command("alacritty.exe"),
            Spot::Path(Base::ProgramFiles, "Alacritty/alacritty.exe"),
            Spot::Path(Base::LocalAppData, "Programs/Alacritty/alacritty.exe"),
        ],
        linux: &[Spot::Command("alacritty")],
        folder_args: &["--working-directory", DIR],
    },
    TerminalApp {
        id: "wezterm",
        name: "WezTerm",
        mac: &["WezTerm.app"],
        windows: &[
            Spot::Command("wezterm-gui.exe"),
            Spot::Path(Base::ProgramFiles, "WezTerm/wezterm-gui.exe"),
        ],
        linux: &[Spot::Command("wezterm")],
        folder_args: &["start", "--cwd", DIR],
    },
    TerminalApp {
        id: "kitty",
        name: "kitty",
        mac: &["kitty.app"],
        windows: &[],
        linux: &[Spot::Command("kitty")],
        folder_args: &["--directory", DIR],
    },
    TerminalApp {
        id: "hyper",
        name: "Hyper",
        mac: &["Hyper.app"],
        windows: &[],
        linux: &[Spot::Command("hyper")],
        // Hyper reads an absolute `argv[1]` as the folder to open in.
        folder_args: &[DIR],
    },
    TerminalApp {
        id: "tabby",
        name: "Tabby",
        mac: &["Tabby.app"],
        windows: &[Spot::Command("tabby.exe")],
        linux: &[Spot::Command("tabby")],
        // `tabby open <folder>` opens a tab in that folder.
        folder_args: &["open", DIR],
    },
    TerminalApp {
        id: "gnome-terminal",
        name: "GNOME Terminal",
        mac: &[],
        windows: &[],
        linux: &[
            Spot::Command("gnome-terminal"),
            Spot::Flatpak("org.gnome.Terminal"),
        ],
        folder_args: &["--working-directory", DIR],
    },
    TerminalApp {
        id: "konsole",
        name: "Konsole",
        mac: &[],
        windows: &[],
        linux: &[Spot::Command("konsole"), Spot::Flatpak("org.kde.konsole")],
        folder_args: &["--workdir", DIR],
    },
    TerminalApp {
        id: "xfce4-terminal",
        name: "Xfce Terminal",
        mac: &[],
        windows: &[],
        linux: &[Spot::Command("xfce4-terminal")],
        folder_args: &["--working-directory", DIR],
    },
    TerminalApp {
        id: "tilix",
        name: "Tilix",
        mac: &[],
        windows: &[],
        linux: &[Spot::Command("tilix")],
        folder_args: &["--working-directory", DIR],
    },
    TerminalApp {
        id: "blackbox",
        name: "Black Box",
        mac: &[],
        windows: &[],
        linux: &[Spot::Flatpak("com.raggesilver.BlackBox")],
        folder_args: &["--working-directory", DIR],
    },
    TerminalApp {
        id: "foot",
        name: "foot",
        mac: &[],
        windows: &[],
        linux: &[Spot::Command("foot")],
        folder_args: &[],
    },
];

/// The program and arguments that open `folder` in `app` found at `found`:
/// `open -a` on macOS, the app itself elsewhere. An app whose arguments
/// can't take a folder starts at the folder instead (the child's working
/// directory, `platform::terminal_apps`).
pub fn launch(found: &Path, folder: &Path, app: &TerminalApp) -> (PathBuf, Vec<OsString>) {
    if found.extension().is_some_and(|ext| ext == "app") {
        return (
            PathBuf::from("/usr/bin/open"),
            vec!["-a".into(), found.into(), folder.into()],
        );
    }
    let args = app
        .folder_args
        .iter()
        .map(|arg| {
            if *arg == DIR {
                folder.as_os_str().to_owned()
            } else {
                OsString::from(arg)
            }
        })
        .collect();
    (found.to_path_buf(), args)
}

/// The saved terminal application, or `None` when nothing usable was saved
/// (also for a value this version doesn't know).
pub fn choice(value: &Value) -> Option<&'static TerminalApp> {
    let id = value.as_str()?;
    APPS.iter().find(|app| app.id == id)
}

/// The settings value for `app` (`None`: nothing saved).
pub fn choice_json(app: Option<&TerminalApp>) -> Value {
    app.map_or(Value::Null, |app| Value::from(app.id))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn the_choice_round_trips_and_anything_unknown_is_nothing() {
        let iterm = choice(&json!("iterm")).unwrap();
        assert_eq!(iterm.name, "iTerm2");
        assert_eq!(choice(&choice_json(Some(iterm))).unwrap().id, "iterm");
        assert!(choice(&json!("tmux")).is_none());
        assert!(choice(&Value::Null).is_none());
        assert_eq!(choice_json(None), Value::Null);
    }

    #[test]
    fn ids_and_names_are_unique() {
        let mut ids: Vec<_> = APPS.iter().map(|app| app.id).collect();
        ids.sort_unstable();
        ids.dedup();
        assert_eq!(ids.len(), APPS.len());
        let mut names: Vec<_> = APPS.iter().map(|app| app.name).collect();
        names.sort_unstable();
        names.dedup();
        assert_eq!(names.len(), APPS.len());
    }

    #[test]
    fn every_app_installs_somewhere_and_nowhere_it_should_not() {
        for app in APPS {
            for os in [Os::Mac, Os::Windows, Os::Linux] {
                let lookups = app.lookups(os);
                assert!(
                    lookups.iter().all(|lookup| match lookup {
                        Lookup::Command(name) => !name.is_empty(),
                        Lookup::Path(_, path) => !path.is_empty() && !path.starts_with('/'),
                    }),
                    "{} on {os:?}",
                    app.id
                );
            }
            assert!(
                [Os::Mac, Os::Windows, Os::Linux]
                    .into_iter()
                    .any(|os| !app.lookups(os).is_empty()),
                "{} is nowhere",
                app.id
            );
        }
        let lookups = |id: &str, os: Os| {
            APPS.iter()
                .find(|app| app.id == id)
                .unwrap()
                .lookups(os)
                .len()
        };
        // Each OS ships one, and the ones it doesn't.
        assert!(lookups("terminal", Os::Mac) > 0);
        assert!(lookups("gnome-terminal", Os::Linux) > 0);
        assert!(lookups("windows-terminal", Os::Windows) > 0);
        assert_eq!(lookups("windows-terminal", Os::Linux), 0);
        assert_eq!(lookups("terminal", Os::Windows), 0);
    }

    #[test]
    fn a_folder_opens_with_the_apps_own_arguments() {
        let alacritty = APPS.iter().find(|app| app.id == "alacritty").unwrap();
        let (program, args) = launch(
            Path::new("/usr/bin/alacritty"),
            Path::new("/tmp/a folder"),
            alacritty,
        );
        assert_eq!(program, Path::new("/usr/bin/alacritty"));
        assert_eq!(
            args,
            vec![
                OsString::from("--working-directory"),
                OsString::from("/tmp/a folder")
            ]
        );
        let wt = APPS
            .iter()
            .find(|app| app.id == "windows-terminal")
            .unwrap();
        let (_, args) = launch(Path::new(r"C:\wt.exe"), Path::new(r"C:\work"), wt);
        assert_eq!(args, vec![OsString::from("-d"), OsString::from(r"C:\work")]);
        // A macOS bundle opens through `open`, whatever its arguments say.
        let iterm = choice(&json!("iterm")).unwrap();
        let (program, args) = launch(Path::new("/Applications/iTerm.app"), Path::new("/w"), iterm);
        assert_eq!(program, Path::new("/usr/bin/open"));
        assert_eq!(
            args,
            vec![
                OsString::from("-a"),
                OsString::from("/Applications/iTerm.app"),
                OsString::from("/w")
            ]
        );
    }

    /// A Mac that ships only Terminal.app has it in the system's Utilities
    /// folder, not in any of the usual app folders: it must still be found.
    #[test]
    fn mac_system_apps_are_found_in_the_utilities_folders() {
        let terminal = APPS.iter().find(|app| app.id == "terminal").unwrap();
        let lookups = terminal.lookups(Os::Mac);
        assert!(
            lookups.contains(&Lookup::Path(
                Base::Root,
                "Applications/Utilities/Terminal.app".into()
            )),
            "{lookups:?}"
        );
        assert!(
            lookups.contains(&Lookup::Path(
                Base::Root,
                "System/Applications/Utilities/Terminal.app".into()
            )),
            "{lookups:?}"
        );
        assert!(
            lookups.contains(&Lookup::Path(
                Base::Root,
                "System/Library/CoreServices/Applications/Terminal.app".into()
            )),
            "{lookups:?}"
        );
        // Third-party bundles still come from the usual app folders first.
        let iterm = APPS.iter().find(|app| app.id == "iterm").unwrap();
        assert_eq!(
            iterm.lookups(Os::Mac)[0],
            Lookup::Path(Base::Root, "Applications/iTerm.app".into())
        );
    }

    /// Hyper and Tabby read the folder from their own arguments, not from the
    /// child's working directory: Hyper reads argv[1], Tabby's `open`
    /// subcommand opens a tab there.
    #[test]
    fn hyper_and_tabby_open_the_folder_through_their_own_arguments() {
        let hyper = APPS.iter().find(|app| app.id == "hyper").unwrap();
        let (program, args) = launch(
            Path::new("/usr/bin/hyper"),
            Path::new("/tmp/a folder"),
            hyper,
        );
        assert_eq!(program, Path::new("/usr/bin/hyper"));
        assert_eq!(args, vec![OsString::from("/tmp/a folder")]);
        let tabby = APPS.iter().find(|app| app.id == "tabby").unwrap();
        let (program, args) = launch(Path::new(r"C:\tabby.exe"), Path::new(r"C:\work"), tabby);
        assert_eq!(program, Path::new(r"C:\tabby.exe"));
        assert_eq!(
            args,
            vec![OsString::from("open"), OsString::from(r"C:\work")]
        );
        // A macOS bundle still opens through `open -a`, its arguments unused.
        let (program, args) = launch(Path::new("/Applications/Hyper.app"), Path::new("/w"), hyper);
        assert_eq!(program, Path::new("/usr/bin/open"));
        assert_eq!(
            args,
            vec![
                OsString::from("-a"),
                OsString::from("/Applications/Hyper.app"),
                OsString::from("/w")
            ]
        );
    }
}
