//! A folder of a session's own for what the programs it starts read, gone when
//! the session ends. A killed one can't take its own away: the next start does,
//! and knows it by the lock, which the system frees with the process.

use std::fs::File;
use std::io::Result;
use std::path::{Path, PathBuf};

use super::uuid;
use crate::remote::write_private;

const LOCK: &str = "lock";

pub(super) struct Kept {
    dir: PathBuf,
    /// Held while the session is alive, where files can be locked.
    lock: Option<File>,
}

impl Kept {
    /// One in `parent`, without those of dead sessions there.
    pub fn new(parent: &Path) -> Result<Self> {
        Self::locked_by(parent, File::lock)
    }

    /// Where files can't be locked, which each system says its own way, it has
    /// no lock and nobody is taken for dead.
    fn locked_by(parent: &Path, lock: fn(&File) -> Result<()>) -> Result<Self> {
        std::fs::create_dir_all(parent)?;
        // One at a time: a folder just made isn't locked yet.
        let turn = File::create(parent.with_extension(LOCK))?;
        let locks = lock(&turn).is_ok();
        let mut kept = Self {
            dir: parent.join(uuid()),
            lock: None,
        };
        if !locks {
            return Ok(kept);
        }
        for entry in std::fs::read_dir(parent)?.flatten() {
            let lock = File::options().write(true).open(entry.path().join(LOCK));
            if lock.is_ok_and(|lock| lock.try_lock().is_ok()) {
                let _ = std::fs::remove_dir_all(entry.path());
            }
        }
        write_private(&kept.dir, LOCK, b"")?;
        let own = File::options().write(true).open(kept.dir.join(LOCK))?;
        if lock(&own).is_ok() {
            kept.lock = Some(own);
        } else {
            drop(own);
            std::fs::remove_file(kept.dir.join(LOCK))?;
        }
        Ok(kept)
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }
}

impl Drop for Kept {
    fn drop(&mut self) {
        // Windows deletes no folder with an open file.
        self.lock = None;
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

#[cfg(test)]
mod tests {
    use std::io::ErrorKind;

    use super::*;

    /// As some network folders: each names the error its own way.
    #[test]
    fn where_files_cannot_be_locked_it_works_and_takes_nobody_for_dead() {
        let temp = std::env::temp_dir().join(format!("gs kept-{}", uuid()));
        let parent = temp.join("mcp");
        let failures: [fn(&File) -> Result<()>; 2] = [
            |_| Err(ErrorKind::Unsupported.into()),
            |_| Err(std::io::Error::other("No locks available")),
        ];
        for fails in failures {
            let one = Kept::locked_by(&parent, fails).unwrap();
            write_private(one.dir(), "mcp.json", b"{}").unwrap();
            // Another can get what this one couldn't.
            let other = Kept::new(&parent).unwrap();
            assert!(one.dir().join("mcp.json").is_file());
            let dirs = [one.dir().to_owned(), other.dir().to_owned()];
            drop((one, other));
            assert!(!dirs.iter().any(|dir| dir.exists()));
        }
        std::fs::remove_dir_all(temp).unwrap();
    }
}
