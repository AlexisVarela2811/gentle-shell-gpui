//! The shells installed on this machine. What to look for is
//! `gentle_core::terminals`; the places are probed like the editors'
//! (`platform::ides`).

use std::path::PathBuf;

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
    let path = shell.lookups(Os::CURRENT).iter().find_map(find)?;
    Some(Installed { shell, path })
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
    if !path.is_file() {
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
        // Cargo runs this test in the crate's folder, where this file is.
        let found = program("./Cargo.toml").expect("this crate's Cargo.toml is here");
        assert!(found.is_absolute(), "{found:?}");
        assert!(found.ends_with("Cargo.toml"));
        assert!(program("./no-such-file").is_none());
    }
}
