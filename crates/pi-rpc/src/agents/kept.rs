//! A folder of a session's own for what the programs it starts read, gone when
//! the session ends. A killed one can't take its own away: the next start does,
//! and knows it by the lock, which the system frees with the process.

use std::fs::File;
use std::io::{ErrorKind, Result};
use std::path::{Path, PathBuf};

use super::uuid;
use crate::remote::write_private;

const LOCK: &str = "lock";

pub(super) struct Kept {
    dir: PathBuf,
    /// Held while the session is alive.
    lock: Option<File>,
}

impl Kept {
    /// One in `parent`, without those of dead sessions there.
    pub fn new(parent: &Path) -> Result<Self> {
        std::fs::create_dir_all(parent)?;
        // One at a time: a folder just made isn't locked yet.
        let turn = File::create(parent.with_extension(LOCK))?;
        hold(&turn)?;
        for entry in std::fs::read_dir(parent)?.flatten() {
            let lock = File::options().write(true).open(entry.path().join(LOCK));
            if lock.is_ok_and(|lock| lock.try_lock().is_ok()) {
                let _ = std::fs::remove_dir_all(entry.path());
            }
        }
        let dir = parent.join(uuid());
        write_private(&dir, LOCK, b"")?;
        let lock = File::options().write(true).open(dir.join(LOCK))?;
        hold(&lock)?;
        Ok(Self {
            dir,
            lock: Some(lock),
        })
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }
}

/// Where files can't be locked nothing is ever taken for dead.
fn hold(file: &File) -> Result<()> {
    match file.lock() {
        Err(error) if error.kind() == ErrorKind::Unsupported => Ok(()),
        held => held,
    }
}

impl Drop for Kept {
    fn drop(&mut self) {
        // Windows deletes no folder with an open file.
        self.lock = None;
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}
