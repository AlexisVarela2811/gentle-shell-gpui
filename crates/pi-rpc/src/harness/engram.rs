//! Installs Engram when there is none, with gentle-ai's own installer, in a
//! home that goes afterwards: in the user's it would write in their Claude and
//! Gemini folders.

use std::env::consts::EXE_SUFFIX;
use std::fs::File;
use std::path::Path;

use anyhow::{Context as _, Result, anyhow, bail};

use super::binaries::GentleAi;
use super::generate;

/// Installs it for the user, whose home is `home`, working in `root`, the
/// harness folder. Blocks until gentle-ai ends. Only `ready.rs` calls this,
/// holding the folder's lock.
pub fn install(gentle_ai: &GentleAi, root: &Path, home: &Path) -> Result<()> {
    let own = root.join("engram-install");
    // One that was cut leaves it.
    let _ = std::fs::remove_dir_all(&own);
    let installed = install_in(gentle_ai, &own, home);
    let _ = std::fs::remove_dir_all(&own);
    // Last, because a session that ends shows only its last lines.
    installed.map_err(|error| {
        anyhow!(
            "{error:#}\nThe harness needs Engram, and it couldn't be installed. Install Engram \
             and try again."
        )
    })
}

fn install_in(gentle_ai: &GentleAi, own: &Path, home: &Path) -> Result<()> {
    std::fs::create_dir(own).with_context(|| format!("Couldn't create {}", own.display()))?;
    generate::run(gentle_ai, None, false, own)?;
    let made = own.join(".local").join("bin");
    let made = made.join(format!("engram{EXE_SUFFIX}"));
    // Homebrew and Windows have their own places, which last.
    if made.is_file() {
        keep(&made, &home.join(".local").join("bin"))?;
    }
    Ok(())
}

/// Copies `program` to `folder`, whole or not at all.
fn keep(program: &Path, folder: &Path) -> Result<()> {
    let to = folder.join(program.file_name().unwrap_or_default());
    if to.symlink_metadata().is_ok() {
        bail!(
            "{} is there already, but it isn't a program that can run.",
            to.display()
        );
    }
    let part = folder.join(format!(".engram-{}", std::process::id()));
    let copy = || {
        std::fs::create_dir_all(folder)?;
        std::fs::copy(program, &part)?;
        File::options().write(true).open(&part)?.sync_all()?;
        std::fs::rename(&part, &to)
    };
    copy()
        .inspect_err(|_| {
            let _ = std::fs::remove_file(&part);
        })
        .with_context(|| format!("Couldn't write {}", to.display()))
}
