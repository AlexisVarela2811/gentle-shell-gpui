//! The terminal applications installed on this machine, and opening a folder
//! in one. What to look for and how to launch it is
//! `gentle_core::terminal_apps`.

use std::path::{Path, PathBuf};
use std::process::Stdio;

use gentle_core::ides::Os;
use gentle_core::terminal_apps::{self, TerminalApp};

use super::ides::find;

/// A terminal application found on disk.
#[derive(Clone, Debug)]
pub struct Installed {
    pub app: &'static TerminalApp,
    /// The app bundle (macOS) or the program to run.
    pub path: PathBuf,
}

/// Where `app` is installed here, if it is. Reads the disk and may run the
/// login shell once for the PATH: call it off the main thread.
pub fn locate(app: &'static TerminalApp) -> Option<Installed> {
    let path = app.lookups(Os::CURRENT).iter().find_map(find)?;
    Some(Installed { app, path })
}

/// Every catalogued terminal application present here, in catalog order.
/// Off the main thread, like [`locate`].
pub fn detect() -> Vec<Installed> {
    terminal_apps::APPS.iter().filter_map(locate).collect()
}

/// Open `folder` in the terminal application, without waiting for it.
pub fn open(installed: &Installed, folder: &Path) -> std::io::Result<()> {
    let (program, args) = terminal_apps::launch(&installed.path, folder, installed.app);
    let mut child = pi_rpc::command(program)
        .args(args)
        .current_dir(folder)
        .env("PATH", pi_rpc::child_path())
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()?;
    // Reap it whenever it exits (`open` and most launchers return at once).
    std::thread::spawn(move || {
        let _ = child.wait();
    });
    Ok(())
}
