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

/// Whether `path` is a program this computer can start directly: a file, and
/// on Unix one the current user may execute, on Windows one with a native
/// executable extension the PTY launcher can run.
#[cfg(unix)]
fn executable(path: &Path) -> bool {
    path.is_file() && unix::may_execute(path)
}

#[cfg(windows)]
fn executable(path: &Path) -> bool {
    path.is_file() && windows::executable(path)
}

#[cfg(not(any(unix, windows)))]
fn executable(path: &Path) -> bool {
    path.is_file()
}

/// Whether `name` is a path (holds a separator) rather than a bare program
/// name to look up on the PATH.
pub(crate) fn is_path(name: &str) -> bool {
    name.contains(['/', '\\'])
}

/// Execute permission for the effective user on Unix.
#[cfg(unix)]
mod unix {
    use std::os::unix::fs::MetadataExt as _;
    use std::path::Path;

    unsafe extern "C" {
        fn geteuid() -> u32;
        fn getegid() -> u32;
        fn getgroups(size: i32, list: *mut u32) -> i32;
    }

    /// Whether the effective user may execute `path`: only the class that
    /// matches the effective user (owner, group including the supplementary
    /// groups, or other) decides, so a `0601` file owned by the user is not
    /// executable here even though others may run it.
    pub(super) fn may_execute(path: &Path) -> bool {
        let Ok(meta) = std::fs::metadata(path) else {
            return false;
        };
        if !meta.file_type().is_file() {
            return false;
        }
        // SAFETY: `geteuid` and `getegid` take no arguments and cannot fail.
        let (euid, egid) = unsafe { (geteuid(), getegid()) };
        let groups = groups();
        may_execute_for(meta.uid(), meta.gid(), meta.mode(), euid, egid, &groups)
    }

    /// The permission decision of [`may_execute`] for one file metadata.
    pub(super) fn may_execute_for(
        file_uid: u32,
        file_gid: u32,
        mode: u32,
        euid: u32,
        egid: u32,
        groups: &[u32],
    ) -> bool {
        if euid == 0 {
            // Root may execute any file that has some execute bit set.
            return mode & 0o111 != 0;
        }
        if file_uid == euid {
            return mode & 0o100 != 0;
        }
        if file_gid == egid || groups.contains(&file_gid) {
            return mode & 0o010 != 0;
        }
        mode & 0o001 != 0
    }

    /// Whether the effective user is root (who may execute any file with an
    /// execute bit, whatever its class). Only the tests need it: what a
    /// normal build decides is [`may_execute`], so this is compiled for
    /// tests alone and a Unix build is not warned about dead code.
    #[cfg(test)]
    pub(super) fn effective_root() -> bool {
        // SAFETY: `geteuid` takes no arguments and cannot fail.
        unsafe { geteuid() == 0 }
    }

    fn groups() -> Vec<u32> {
        // SAFETY: `getgroups(0, null)` queries the count; the second call
        // writes at most that many gids into our buffer.
        let count = unsafe { getgroups(0, std::ptr::null_mut()) };
        if count <= 0 {
            return Vec::new();
        }
        let mut groups = vec![0u32; count as usize];
        let written = unsafe { getgroups(count, groups.as_mut_ptr()) };
        if written <= 0 {
            return Vec::new();
        }
        groups.truncate(written as usize);
        groups
    }
}

/// Executable forms on Windows: a file whose extension the PTY launcher can
/// start directly with `CreateProcessW`. Batch and interpreter scripts
/// (`.cmd`, `.bat`, `.py`, `.vbs`, ...) need their interpreter, so a program
/// must be a native executable (`.exe`, `.com`), never `PATHEXT`-only or an
/// ordinary file such as `notes.txt`.
#[cfg(windows)]
mod windows {
    use std::path::Path;

    const DIRECT_EXTENSIONS: &[&str] = &[".exe", ".com"];

    pub(super) fn executable(path: &Path) -> bool {
        executable_extension(path)
    }

    fn executable_extension(path: &Path) -> bool {
        let Some(extension) = path.extension().and_then(|ext| ext.to_str()) else {
            return false;
        };
        let extension = format!(".{}", extension.to_ascii_lowercase());
        DIRECT_EXTENSIONS.contains(&extension.as_str())
    }

    #[cfg(test)]
    mod tests {
        use std::path::Path;

        use super::executable_extension;

        #[test]
        fn only_directly_launchable_extensions_are_accepted() {
            assert!(executable_extension(Path::new(r"C:\Tools\shell.exe")));
            assert!(executable_extension(Path::new(r"C:\Tools\SHELL.EXE")));
            assert!(executable_extension(Path::new(r"C:\Tools\shell.com")));
            assert!(executable_extension(Path::new(
                r"C:\Program Files\PowerShell\7\pwsh.exe"
            )));
            assert!(!executable_extension(Path::new(r"C:\Tools\notes.txt")));
            assert!(!executable_extension(Path::new(r"C:\Tools\shell")));
            assert!(
                !executable_extension(Path::new(r"C:\Tools\script.cmd")),
                "a cmd script needs cmd.exe"
            );
            assert!(
                !executable_extension(Path::new(r"C:\Tools\script.bat")),
                "a batch script needs cmd.exe"
            );
            assert!(
                !executable_extension(Path::new(r"C:\Tools\script.py")),
                "a Python script needs its interpreter"
            );
            assert!(
                !executable_extension(Path::new(r"C:\Tools\script.vbs")),
                "a VBScript needs its interpreter"
            );
        }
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
    let path = if is_path(name) {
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

    #[cfg(unix)]
    #[test]
    fn a_relative_path_is_answered_absolute() {
        // Cargo runs this test in the crate's folder, which is two folders
        // under the repository's: a script anyone may run. A `.sh` script is
        // not a Windows executable, so this is Unix-only.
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

    /// An ordinary file such as `notes.txt` is not a Windows executable:
    /// ConPTY cannot start it as a shell.
    #[cfg(windows)]
    #[test]
    fn an_ordinary_windows_file_is_not_a_program() {
        let dir = std::env::temp_dir().join(format!(
            "gentle-terminals-windows-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let notes = dir.join("notes.txt");
        let shell = dir.join("my-shell.exe");
        let batch = dir.join("my-shell.cmd");
        for path in [&notes, &shell, &batch] {
            std::fs::write(path, "x").unwrap();
        }
        assert!(
            program(&notes.to_string_lossy()).is_none(),
            "an ordinary file was taken for a shell"
        );
        assert!(program(&shell.to_string_lossy()).is_some());
        assert!(
            program(&batch.to_string_lossy()).is_none(),
            "a batch script was taken for a shell the PTY launcher cannot start"
        );
        std::fs::remove_dir_all(&dir).unwrap();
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
        let owner_may_not = dir.join("owner-may-not-run");
        for path in [&plain, &runnable, &owner_may_not] {
            std::fs::write(path, "#!/bin/sh\n").unwrap();
        }
        std::fs::set_permissions(&plain, std::fs::Permissions::from_mode(0o600)).unwrap();
        std::fs::set_permissions(&runnable, std::fs::Permissions::from_mode(0o700)).unwrap();
        // The owner has no execute bit although others do: its non-root
        // owner cannot start it, so it is not a program there; root may
        // execute any file with an execute bit, so the filesystem
        // assertions account for the effective user.
        std::fs::set_permissions(&owner_may_not, std::fs::Permissions::from_mode(0o601)).unwrap();
        let root = unix::effective_root();
        assert!(
            !executable(&plain),
            "a file nobody may run was taken for a program"
        );
        assert!(executable(&runnable));
        assert_eq!(
            executable(&owner_may_not),
            root,
            "only root may execute a 0601 file it owns"
        );
        assert!(program(&plain.to_string_lossy()).is_none());
        assert!(program(&runnable.to_string_lossy()).is_some());
        assert_eq!(
            program(&owner_may_not.to_string_lossy()).is_some(),
            root,
            "only root may choose a 0601 file as a program"
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// The execute bit is chosen by the class the effective user belongs to:
    /// an owner without `x` cannot run a file just because others may.
    #[cfg(unix)]
    #[test]
    fn execute_permission_applies_to_the_current_users_class() {
        let may = unix::may_execute_for;
        assert!(may(1000, 2000, 0o700, 1000, 2000, &[]));
        assert!(may(1000, 2000, 0o100, 1000, 2000, &[]));
        assert!(
            !may(1000, 2000, 0o601, 1000, 2000, &[]),
            "the owner cannot execute a 0601 file"
        );
        assert!(
            !may(1000, 2000, 0o010, 1000, 2000, &[]),
            "the owner class decides, even with the group bit set"
        );
        assert!(may(1001, 2000, 0o010, 1000, 2000, &[]));
        assert!(!may(1001, 2000, 0o010, 1000, 3000, &[]));
        assert!(may(1001, 2000, 0o010, 1000, 3000, &[2000]));
        assert!(may(1001, 2000, 0o001, 1000, 3000, &[]));
        assert!(!may(1001, 2000, 0o100, 1000, 3000, &[]));
        assert!(may(1001, 2000, 0o001, 0, 0, &[]));
        assert!(!may(1001, 2000, 0o000, 0, 0, &[]));
    }
}
