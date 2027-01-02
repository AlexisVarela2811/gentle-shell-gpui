//! Which of this computer's Gentle Shells runs, for people on the main
//! channel: the one installed in its own folder, which goes first, or the main
//! build a terminal finds on its PATH. Everyone else always runs the first.
//!
//! The choice is a file in the server's state folder, so that the app, its
//! server and the agents' translators agree without sharing an environment:
//! `$GENTLE_SHELL_BIN` may be missing in an app that opens at login. It still
//! wins when it is set.

use std::path::{Path, PathBuf};

use gentle_core::server_state::{Platform, state_dir};
use serde_json::{Value, json};

use crate::launch;

const FILE: &str = "shell-install.json";
const MAX_BYTES: u64 = 64 * 1024;

/// The state folder of this computer's server. An isolated app's is in its own
/// folder whatever it inherits, as the app tells its server.
fn dir() -> Option<PathBuf> {
    let var = |name: &str| {
        let value = std::env::var_os(name)?;
        (!value.is_empty()).then(|| PathBuf::from(value))
    };
    let isolated = var("GENTLE_SHELL_GPUI_DATA_DIR").map(|dir| dir.join("server"));
    let explicit = isolated.or_else(|| var("GENTLE_SHELL_SERVER_DIR"));
    let platform = if cfg!(target_os = "macos") {
        Platform::MacOs
    } else if cfg!(windows) {
        Platform::Windows(var("LOCALAPPDATA"))
    } else {
        Platform::Unix(var("XDG_STATE_HOME"))
    };
    state_dir(explicit, platform, Some(crate::home::home_dir()))
}

/// The launcher chosen, while it is there: one that was uninstalled leaves
/// the usual order.
pub(crate) fn saved() -> Option<PathBuf> {
    saved_in(&dir()?)
}

fn saved_in(dir: &Path) -> Option<PathBuf> {
    let text = launch::read_bounded_file(&dir.join(FILE), MAX_BYTES)?;
    let saved: Value = serde_json::from_str(&text).ok()?;
    let launcher = PathBuf::from(saved["launcher"].as_str()?);
    (launcher.is_absolute() && launcher.is_file()).then_some(launcher)
}

/// Run `launcher` from now on, here and in this computer's server; `None`
/// goes back to the usual order. Agents already running keep theirs.
pub fn choose(launcher: Option<&Path>) -> std::io::Result<()> {
    let dir = dir().ok_or_else(|| std::io::Error::other("there is no folder to save it in"))?;
    choose_in(&dir, launcher)?;
    launch::forget_cached();
    Ok(())
}

fn choose_in(dir: &Path, launcher: Option<&Path>) -> std::io::Result<()> {
    let Some(launcher) = launcher else {
        return match std::fs::remove_file(dir.join(FILE)) {
            Err(error) if error.kind() != std::io::ErrorKind::NotFound => Err(error),
            _ => Ok(()),
        };
    };
    // A Node version manager's folder on the PATH is a link that goes with the
    // terminal (fnm): its folder is saved, and the launcher's own link kept,
    // which an update points elsewhere.
    let folder = launcher.parent().map(dunce::canonicalize).transpose()?;
    let launcher = match (folder, launcher.file_name()) {
        (Some(folder), Some(name)) => folder.join(name),
        _ => launcher.to_owned(),
    };
    let launcher = launcher
        .to_str()
        .ok_or_else(|| std::io::Error::other("its path isn't valid text"))?;
    let text = format!("{:#}\n", json!({ "launcher": launcher }));
    crate::remote::write_private(dir, FILE, text.as_bytes())
}

/// Whether `launcher` is a main build, the only kind offered beside the own
/// one. Blocking: it runs it with `--version`.
fn is_main(launcher: &Path) -> bool {
    launch::launcher_version(launcher)
        .is_some_and(|version| gentle_core::version::is_main_build(&version))
}

/// The two Gentle Shells of a computer that has its own and a main build.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Installs {
    /// The one in its own folder.
    pub own: PathBuf,
    /// The one a terminal finds, or the one chosen when that is `own`.
    pub on_path: PathBuf,
    /// Whether the PATH's runs; `None` when `$GENTLE_SHELL_BIN` names another.
    pub uses_path: Option<bool>,
    /// `$GENTLE_SHELL_BIN` decides, whatever is chosen.
    pub forced: bool,
}

impl Installs {
    /// The ones here; `None` unless a terminal runs a main build or another
    /// was chosen. Blocking: it looks along the PATH and runs what it finds.
    pub fn here() -> Option<Self> {
        let own = launch::bundled_launcher()?;
        Self::of(
            own,
            launch::launcher_on_path().filter(|launcher| is_main(launcher)),
            launch::shell_env(),
            saved(),
        )
    }

    /// With the main build `on_path` that a terminal runs.
    fn of(
        own: PathBuf,
        on_path: Option<PathBuf>,
        env: Option<PathBuf>,
        saved: Option<PathBuf>,
    ) -> Option<Self> {
        let forced = env.is_some();
        let real = |path: &Path| dunce::canonicalize(path).unwrap_or_else(|_| path.to_owned());
        let another = |path: &PathBuf| real(path) != real(&own);
        let on_path = on_path
            .filter(another)
            .or_else(|| saved.clone().filter(another))?;
        let uses_path = match env.or(saved) {
            None => Some(false),
            Some(used) if real(&used) == real(&on_path) => Some(true),
            Some(used) if real(&used) == real(&own) => Some(false),
            Some(_) => None,
        };
        Some(Self {
            own,
            on_path,
            uses_path,
            forced,
        })
    }

    /// The versions of the one in use and of the PATH's, when the first is
    /// older. Blocking: it runs both with `--version`.
    pub fn behind(&self) -> Option<(String, String)> {
        if self.uses_path != Some(false) {
            return None;
        }
        let using = launch::launcher_version(&self.own)?;
        let other = launch::launcher_version(&self.on_path)?;
        gentle_core::version::is_behind(&using, &other).then_some((using, other))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Folder(PathBuf);

    impl Folder {
        fn new(name: &str) -> Self {
            let name = format!("gentle-choice-{name}-{}", std::process::id());
            let dir = std::env::temp_dir().join(name);
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            Self(dunce::canonicalize(dir).unwrap())
        }

        fn launcher(&self, name: &str) -> PathBuf {
            let path = self.0.join(name);
            std::fs::write(&path, name).unwrap();
            path
        }
    }

    impl Drop for Folder {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn the_choice_stays_while_its_launcher_does() {
        let dir = Folder::new("saved");
        let state = dir.0.join("state");
        assert_eq!(saved_in(&state), None);
        choose_in(&state, None).unwrap();

        let launcher = dir.launcher("gentle-shell");
        choose_in(&state, Some(&launcher)).unwrap();
        assert_eq!(saved_in(&state), Some(launcher.clone()));

        std::fs::remove_file(&launcher).unwrap();
        assert_eq!(saved_in(&state), None, "it was uninstalled");
        dir.launcher("gentle-shell");
        choose_in(&state, None).unwrap();
        assert_eq!(saved_in(&state), None);

        for broken in ["", "{}", r#"{"launcher": "gentle-shell"}"#] {
            std::fs::write(state.join(FILE), broken).unwrap();
            assert_eq!(saved_in(&state), None, "{broken}");
        }
    }

    #[test]
    fn the_variable_wins_over_the_choice_and_the_choice_over_the_usual_order() {
        let dir = Folder::new("order");
        let [own, path, other] = ["own", "path", "other"].map(|name| dir.launcher(name));
        for (env, saved, uses_path, forced) in [
            (None, None, Some(false), false),
            (None, Some(&path), Some(true), false),
            (Some(&own), Some(&path), Some(false), true),
            (Some(&path), None, Some(true), true),
            (Some(&other), Some(&path), None, true),
        ] {
            let on_path = Some(path.clone());
            let found = Installs::of(own.clone(), on_path, env.cloned(), saved.cloned());
            let found = found.unwrap();
            assert_eq!((found.uses_path, found.forced), (uses_path, forced));
        }

        // A terminal that runs the own one has no other to offer, but one
        // already chosen can still be left.
        for on_path in [None, Some(own.clone())] {
            let found = |saved| Installs::of(own.clone(), on_path.clone(), None, saved);
            assert_eq!(found(None), None);
            let chosen = found(Some(path.clone())).unwrap();
            assert_eq!(
                (chosen.on_path, chosen.uses_path),
                (path.clone(), Some(true))
            );
        }
    }

    #[cfg(unix)]
    #[test]
    fn only_a_main_build_is_offered() {
        use std::os::unix::fs::PermissionsExt;

        let dir = Folder::new("main");
        for (version, main) in [("5.8.0", false), ("5.8.0-main.d2c64e09ed71", true)] {
            let launcher = dir.0.join(version);
            let script = format!("#!/bin/sh\necho 'gentle-shell {version}'\n");
            std::fs::write(&launcher, script).unwrap();
            std::fs::set_permissions(&launcher, std::fs::Permissions::from_mode(0o755)).unwrap();
            assert_eq!(is_main(&launcher), main, "{version}");
        }
        assert!(!is_main(&dir.0.join("gone")));
    }

    /// fnm's folder on the PATH is a link that goes when its terminal ends.
    #[cfg(unix)]
    #[test]
    fn the_choice_outlives_the_terminals_link_to_its_folder() {
        use std::os::unix::fs::symlink;

        let dir = Folder::new("link");
        let bin = dir.0.join("node").join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        symlink(dir.launcher("gentle-shell.mjs"), bin.join("gentle-shell")).unwrap();
        let shell = dir.0.join("multishell");
        symlink(&bin, &shell).unwrap();

        let state = dir.0.join("state");
        choose_in(&state, Some(&shell.join("gentle-shell"))).unwrap();
        std::fs::remove_file(&shell).unwrap();
        assert_eq!(saved_in(&state), Some(bin.join("gentle-shell")));
    }
}
