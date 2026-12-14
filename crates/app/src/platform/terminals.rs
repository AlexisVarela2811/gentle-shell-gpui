//! The shells installed on this machine. What to look for is
//! `gentle_core::terminals`; the places are probed like the editors'
//! (`platform::ides`).

use std::path::{Path, PathBuf};

use gentle_core::ides::Os;
use gentle_core::terminals::{SHELLS, Shell};

use super::ides::find;

/// A shell found on disk.
#[derive(Clone, Debug)]
pub struct Installed {
    pub shell: &'static Shell,
    /// The program to run.
    pub path: PathBuf,
}

/// Where `shell` is installed here, if it is. Reads the disk and may run the
/// login shell once for the PATH: call it off the main thread.
pub fn locate(shell: &'static Shell) -> Option<Installed> {
    // A file nobody here may run is skipped, so a later place it installs
    // in, or the login shell, is used instead of a pane that fails with
    // EACCES.
    let path = shell
        .lookups(Os::CURRENT)
        .iter()
        .filter_map(find)
        .find(|path| executable(path))?;
    Some(Installed { shell, path })
}

/// Whether `path` is a program this computer can start: a file, and on Unix
/// one it may execute.
fn executable(path: &Path) -> bool {
    let is_file = path.is_file();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        is_file && std::fs::metadata(path).is_ok_and(|m| m.permissions().mode() & 0o111 != 0)
    }
    #[cfg(not(unix))]
    {
        is_file
    }
}

/// Every catalogued shell present here, in catalog order. Off the main
/// thread, like [`locate`].
pub fn detect() -> Vec<Installed> {
    SHELLS.iter().filter_map(locate).collect()
}

/// The program `name` names (a free-form choice, `gentle_core::terminals::Custom`):
/// a path when it holds a separator, else a name on the PATH, always answered
/// as an absolute path so that a pane in another folder starts this same
/// program. Off the main thread, like [`locate`].
pub fn program(name: &str) -> Option<PathBuf> {
    let path = if name.contains(['/', '\\']) {
        PathBuf::from(name)
    } else {
        pi_rpc::find_program(name)?
    };
    if !executable(&path) {
        return None;
    }
    std::path::absolute(path).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_path_is_checked_and_a_bare_name_is_looked_up() {
        let here = std::env::current_exe().unwrap();
        let found = program(&here.to_string_lossy()).unwrap();
        // Answered absolute: a pane in another folder starts this program.
        assert!(found.is_absolute(), "{found:?}");
        assert_eq!(found, here);
        assert!(program("/no/such/program/anywhere").is_none());
        assert!(program("gentle-shell-no-such-program").is_none());
    }

    #[test]
    fn a_relative_path_is_answered_absolute() {
        // Cargo runs this test in the crate's folder, which is two folders
        // under the repository's: a script anyone may run.
        let found = program("../../scripts/credits.sh").expect("the script is here and runnable");
        assert!(found.is_absolute(), "{found:?}");
        assert!(found.ends_with("scripts/credits.sh"));
        assert!(program("./no-such-file").is_none());
    }

    #[test]
    fn a_folder_is_not_a_program() {
        assert!(!executable(Path::new(env!("CARGO_MANIFEST_DIR"))));
        assert!(executable(&std::env::current_exe().unwrap()));
    }

    /// A chosen program nobody may run is refused: saved as the shell, it
    /// would fail every pane with EACCES instead of the login shell running.
    #[cfg(unix)]
    #[test]
    fn only_a_file_that_may_run_is_a_program() {
        use std::os::unix::fs::PermissionsExt as _;

        let dir = std::env::temp_dir().join(format!(
            "gentle-terminals-exec-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let plain = dir.join("plain-file");
        let runnable = dir.join("runnable-file");
        for path in [&plain, &runnable] {
            std::fs::write(path, "#!/bin/sh\n").unwrap();
        }
        std::fs::set_permissions(&plain, std::fs::Permissions::from_mode(0o600)).unwrap();
        std::fs::set_permissions(&runnable, std::fs::Permissions::from_mode(0o700)).unwrap();
        assert!(
            !executable(&plain),
            "a file nobody may run was taken for a program"
        );
        assert!(executable(&runnable));
        assert!(program(&plain.to_string_lossy()).is_none());
        assert!(program(&runnable.to_string_lossy()).is_some());
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
