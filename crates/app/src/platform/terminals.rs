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
