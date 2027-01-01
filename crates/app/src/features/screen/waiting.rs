//! The launches still waiting for their window, so another one doesn't answer
//! it as its own. Each holds `<data dir>/screen/launching-<pid>` locked while
//! it waits, `pid` being the process it started: the OS drops the lock even
//! when the command is killed. The file then has the window it answered.

use std::fs::{File, TryLockError};
use std::io::{Read as _, Seek as _, Write as _};
use std::path::{Path, PathBuf};

const PREFIX: &str = "launching-";

fn file(dir: &Path, started: u32) -> PathBuf {
    dir.join(format!("{PREFIX}{started}"))
}

/// A launch that is waiting, until dropped.
pub struct Waiting {
    path: PathBuf,
    lock: File,
    answered: bool,
}

impl Waiting {
    pub fn start(dir: &Path, started: u32) -> std::io::Result<Self> {
        std::fs::create_dir_all(dir)?;
        let path = file(dir, started);
        let lock = File::create(&path)?;
        lock.lock()?;
        Ok(Self {
            path,
            lock,
            answered: false,
        })
    }

    /// It answers `window`, instead of the one it said before (a splash).
    pub fn answer(&mut self, window: u64) -> std::io::Result<()> {
        self.answered = true;
        self.lock.set_len(0)?;
        self.lock.rewind()?;
        self.lock.write_all(window.to_string().as_bytes())
    }
}

impl Drop for Waiting {
    fn drop(&mut self) {
        // An answer stays for the launches that may not have read it yet.
        if !self.answered {
            let _ = std::fs::remove_file(&self.path);
        }
        // Closing the file isn't enough: a process being spawned has a copy.
        let _ = self.lock.unlock();
    }
}

/// Every launch's file, by the process it started.
fn files(dir: &Path) -> impl Iterator<Item = (u32, PathBuf)> {
    let entries = std::fs::read_dir(dir).into_iter().flatten().flatten();
    entries.filter_map(|entry| {
        let pid = entry.file_name().to_str()?.strip_prefix(PREFIX)?.parse();
        Some((pid.ok()?, entry.path()))
    })
}

/// Add to `started` the processes that the launches waiting now started.
pub fn note(dir: &Path, started: &mut Vec<u32>) {
    for (pid, path) in files(dir) {
        // A shared lock, so two commands looking at once don't take each
        // other for the launch.
        if !started.contains(&pid)
            && let Ok(file) = File::open(path)
            && matches!(file.try_lock_shared(), Err(TryLockError::WouldBlock))
        {
            started.push(pid);
        }
    }
}

/// Whether the launch that started `started` won't answer `window`: it
/// answered another one, or ended without any.
pub fn leaves(dir: &Path, started: u32, window: u64) -> bool {
    let mut file = match File::open(file(dir, started)) {
        Ok(file) => file,
        Err(e) => return e.kind() == std::io::ErrorKind::NotFound,
    };
    // Before reading: what it says once over is its last answer. Windows
    // doesn't let a locked file be read, which is no answer yet.
    let over = file.try_lock_shared().is_ok();
    let mut text = String::new();
    let _ = file.read_to_string(&mut text);
    text.parse::<u64>()
        .map_or(over, |answered| answered != window)
}

/// Drop the files of the launches that are over, once the process each one
/// started ended too.
pub fn forget(dir: &Path) {
    for (pid, path) in files(dir) {
        if !super::process_alive(pid)
            && File::open(&path).is_ok_and(|file| file.try_lock_shared().is_ok())
        {
            let _ = std::fs::remove_file(path);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn noted(dir: &Path) -> Vec<u32> {
        let mut started = Vec::new();
        note(dir, &mut started);
        started.sort();
        started
    }

    #[test]
    fn a_launch_keeps_its_window_from_the_others() {
        let dir = std::env::temp_dir().join(format!("gs-waiting-{}", std::process::id()));
        assert!(noted(&dir).is_empty());
        let mut one = Waiting::start(&dir, 10).unwrap();
        let two = Waiting::start(&dir, 20).unwrap();
        assert_eq!(noted(&dir), [10, 20]);
        // Any window may be its own until it answers one.
        assert!(!leaves(&dir, 10, 1) && !leaves(&dir, 10, 2));
        one.answer(12345).unwrap();
        one.answer(1).unwrap();
        // What a process being spawned has until it runs its program.
        let _copy = one.lock.try_clone().unwrap();
        drop(one);
        assert_eq!(noted(&dir), [20]);
        assert!(!leaves(&dir, 10, 1) && leaves(&dir, 10, 2));
        // This one ends without a window.
        drop(two);
        assert!(noted(&dir).is_empty());
        assert!(leaves(&dir, 20, 1));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_killed_launch_no_longer_waits() {
        let dir = std::env::temp_dir().join(format!("gs-killed-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        // Its file stays, unlocked, until its process ends.
        let (running, ended) = (std::process::id(), u32::MAX);
        File::create(file(&dir, running)).unwrap();
        File::create(file(&dir, ended)).unwrap();
        assert!(noted(&dir).is_empty());
        assert!(leaves(&dir, running, 1));
        forget(&dir);
        assert!(file(&dir, running).exists() && !file(&dir, ended).exists());
        std::fs::remove_dir_all(dir).unwrap();
    }
}
