//! Makes new versions of the harness and switches between them.
//!
//! The harness folder holds `versions/<id>/{base,out}` and two files with the
//! id of a version: `active` and `previous`. Callers must not run two updates
//! or restores of the same folder at once.

use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::{Context as _, Result, anyhow, bail};

use super::binaries::Binaries;
use super::{build, generate};
use crate::remote::write_private;

const ACTIVE: &str = "active";
const PREVIOUS: &str = "previous";

/// Makes a version with `binaries` and `overlay` (block names and the bodies
/// that replace them), activates it and returns its `out`. A failure removes
/// it and leaves the active one as it was. Blocks until gentle-ai ends.
pub fn update(root: &Path, binaries: &Binaries, overlay: &[(&str, &str)]) -> Result<PathBuf> {
    update_with(root, binaries, crate::find_program("gentle-ai"), overlay)
}

/// The hooks run `user`, the user's own gentle-ai, when there is one: a
/// review is refused when another version than the terminal's runs it.
fn update_with(
    root: &Path,
    binaries: &Binaries,
    user: Option<PathBuf>,
    overlay: &[(&str, &str)],
) -> Result<PathBuf> {
    let versions = root.join("versions");
    std::fs::create_dir_all(&versions)
        .with_context(|| format!("Couldn't create {}", versions.display()))?;
    let made = SystemTime::now().duration_since(UNIX_EPOCH)?.as_millis();
    let id = format!("{}-{made}", binaries.gentle_ai.version);
    // The files name their own folder, so it is the final one from the start,
    // by the real path gentle-ai writes.
    let folder = dunce::canonicalize(&versions)
        .with_context(|| format!("Couldn't open {}", versions.display()))?
        .join(&id);
    std::fs::create_dir(&folder)
        .with_context(|| format!("Couldn't create {}", folder.display()))?;

    let (base, out) = (folder.join("base"), folder.join("out"));
    let hooks = user.as_deref().unwrap_or(&binaries.gentle_ai.path);
    let make = || {
        std::fs::create_dir(&base)
            .with_context(|| format!("Couldn't create {}", base.display()))?;
        generate::base(&binaries.gentle_ai, binaries.engram.as_deref(), &base)?;
        build::build(&base, &out, hooks, overlay)?;
        build::validate(&base, &out)?;
        activate(root, &id)
    };
    make().map_err(|error| match std::fs::remove_dir_all(&folder) {
        Ok(()) => error,
        Err(kept) => anyhow!("{error}\nCouldn't remove {}: {kept}", folder.display()),
    })?;
    remove_old(root, &versions, &id);
    Ok(out)
}

/// The `out` of the active version, or `None` when there is none yet.
pub fn active(root: &Path) -> Result<Option<PathBuf>> {
    pointer(root, ACTIVE)?.map(|id| out(root, &id)).transpose()
}

/// Makes the previous version the active one, and the other way round.
/// Returns its `out`.
pub fn restore_previous(root: &Path) -> Result<PathBuf> {
    let id =
        pointer(root, PREVIOUS)?.context("There is no previous harness version to restore.")?;
    let out = out(root, &id)?;
    activate(root, &id)?;
    Ok(out)
}

/// Points `active` to `id`, and `previous` to the one it replaces. `active`
/// goes last: until then nothing changes for the clients.
fn activate(root: &Path, id: &str) -> Result<()> {
    let before = std::fs::read(root.join(PREVIOUS)).ok();
    // A damaged pointer names nothing to go back to.
    if let Ok(Some(replaced)) = pointer(root, ACTIVE) {
        point(root, PREVIOUS, replaced.as_bytes())?;
    }
    point(root, ACTIVE, id.as_bytes()).inspect_err(|_| {
        let _ = match before {
            Some(before) => write_private(root, PREVIOUS, &before),
            None => std::fs::remove_file(root.join(PREVIOUS)),
        };
    })
}

fn point(root: &Path, name: &str, id: &[u8]) -> Result<()> {
    write_private(root, name, id)
        .with_context(|| format!("Couldn't write {}", root.join(name).display()))
}

/// The id in a pointer file, or `None` when there is no such file.
fn pointer(root: &Path, name: &str) -> Result<Option<String>> {
    let path = root.join(name);
    let id = match std::fs::read_to_string(&path) {
        Ok(id) => id,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => {
            return Err(error).with_context(|| format!("Couldn't read {}", path.display()));
        }
    };
    // Anything else could lead out of `versions`.
    let plain = |c: char| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_');
    if id.is_empty() || id.starts_with('.') || !id.chars().all(plain) {
        bail!(
            "{} holds {id:?}, which isn't a harness version.",
            path.display()
        );
    }
    Ok(Some(id))
}

fn out(root: &Path, id: &str) -> Result<PathBuf> {
    let out = root.join("versions").join(id).join("out");
    if !out.is_dir() {
        bail!(
            "The harness version {id} is missing: there is no {}.",
            out.display()
        );
    }
    Ok(out)
}

/// Removes every version but `active` and the previous one. One that can't be
/// removed now (Windows, while a client has it open) goes after a later update.
fn remove_old(root: &Path, versions: &Path, active: &str) {
    let (Ok(previous), Ok(entries)) = (pointer(root, PREVIOUS), std::fs::read_dir(versions)) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        if name != active && previous.as_deref().is_none_or(|previous| name != previous) {
            let _ = std::fs::remove_dir_all(entry.path());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::fixture::{TempDir, at, read, write};
    use super::*;

    /// The harness folder, and a stand-in for gentle-ai that copies the
    /// fixture beside it into its home.
    #[cfg(unix)]
    struct StandIn {
        dir: TempDir,
        root: PathBuf,
        binaries: Binaries,
    }

    #[cfg(unix)]
    impl StandIn {
        fn new() -> Self {
            use std::os::unix::fs::PermissionsExt as _;
            let dir = TempDir::new();
            super::super::fixture::base_5_1_0(&dir.0.join("fixture"));
            let path = dir.0.join("gentle-ai");
            std::fs::write(
                &path,
                "#!/bin/sh\ncp -R \"$(dirname \"$0\")/fixture/.\" \"$HOME\"\n",
            )
            .unwrap();
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
            Self {
                root: dir.0.join("harness"),
                binaries: Binaries {
                    gentle_ai: super::super::binaries::GentleAi {
                        path,
                        version: "5.1.0".into(),
                    },
                    engram: Some("/opt/engram".into()),
                },
                dir,
            }
        }

        fn update(&self, overlay: &[(&str, &str)]) -> Result<PathBuf> {
            update_with(&self.root, &self.binaries, None, overlay)
        }

        /// The ids in `versions`, oldest first.
        fn versions(&self) -> Vec<String> {
            let mut names: Vec<_> = std::fs::read_dir(self.root.join("versions"))
                .unwrap()
                .map(|entry| entry.unwrap().file_name().into_string().unwrap())
                .collect();
            names.sort();
            names
        }
    }

    #[cfg(unix)]
    #[test]
    fn an_update_becomes_active_and_only_the_one_before_is_kept() {
        let stand_in = StandIn::new();
        assert_eq!(active(&stand_in.root).unwrap(), None);
        let mut outs = Vec::new();
        for _ in 0..3 {
            let out = stand_in.update(&[]).unwrap();
            assert_eq!(active(&stand_in.root).unwrap(), Some(out.clone()));
            assert!(out.join("claude").join("prompt.md").is_file());
            outs.push(out);
        }
        assert!(!outs[0].exists());
        assert_eq!(
            stand_in.versions(),
            [
                read(&stand_in.root, "previous"),
                read(&stand_in.root, "active")
            ]
        );
        assert!(outs[1].is_dir());
    }

    #[cfg(unix)]
    #[test]
    fn hooks_use_the_users_gentle_ai_and_the_bundled_one_stands_in() {
        let stand_in = StandIn::new();
        let bundled = stand_in.binaries.gentle_ai.path.clone();
        for (user, expected) in [
            (None, bundled),
            (Some("/my/gentle-ai".into()), "/my/gentle-ai".into()),
        ] {
            let out = update_with(&stand_in.root, &stand_in.binaries, user, &[]).unwrap();
            let settings = read(&out, "claude/settings.json");
            assert!(
                settings.contains(&format!("'{}' review", expected.display())),
                "{settings}"
            );
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_failure_at_any_step_leaves_the_active_version_as_it_was() {
        let stand_in = StandIn::new();
        let out = stand_in.update(&[]).unwrap();
        let pointer = std::fs::read(stand_in.root.join("active")).unwrap();
        let versions = stand_in.versions();
        let unchanged = |error: anyhow::Error, expected: &str| {
            assert!(error.to_string().contains(expected), "{error}");
            assert_eq!(
                std::fs::read(stand_in.root.join("active")).unwrap(),
                pointer
            );
            assert_eq!(active(&stand_in.root).unwrap(), Some(out.clone()));
            assert!(!stand_in.root.join("previous").exists());
            assert_eq!(stand_in.versions(), versions);
        };

        unchanged(
            stand_in.update(&[("theme", "x")]).unwrap_err(),
            "gentle-ai block \"theme\" is missing",
        );
        let fixture = stand_in.dir.0.join("fixture");
        write(&fixture, ".claude/skills/new/SKILL.md", "See ~/.claude/x");
        unchanged(
            stand_in.update(&[]).unwrap_err(),
            "still points to ~/.claude",
        );
        std::fs::remove_dir_all(&fixture).unwrap();
        unchanged(
            stand_in.update(&[]).unwrap_err(),
            "couldn't generate the harness",
        );
    }

    #[cfg(unix)]
    #[test]
    fn the_previous_version_can_be_restored() {
        let stand_in = StandIn::new();
        let first = stand_in.update(&[]).unwrap();
        assert_eq!(
            restore_previous(&stand_in.root).unwrap_err().to_string(),
            "There is no previous harness version to restore."
        );
        let second = stand_in.update(&[]).unwrap();
        assert_eq!(restore_previous(&stand_in.root).unwrap(), first);
        assert_eq!(active(&stand_in.root).unwrap(), Some(first.clone()));
        // The one it replaced is kept, so the change can be undone.
        assert_eq!(restore_previous(&stand_in.root).unwrap(), second);

        std::fs::remove_dir_all(&first).unwrap();
        assert!(restore_previous(&stand_in.root).is_err());
        assert_eq!(active(&stand_in.root).unwrap(), Some(second));
    }

    #[test]
    fn a_pointer_that_isnt_a_plain_folder_name_is_refused() {
        let dir = TempDir::new();
        let root = dir.0.join("harness");
        // A usable folder wherever the hostile ids would lead.
        for path in [
            "out",
            "harness/out",
            "harness/versions/out",
            "harness/versions/a/b/out",
        ] {
            std::fs::create_dir_all(at(&dir.0, path)).unwrap();
        }
        let absolute = dir.0.display().to_string();
        for id in [
            "", ".", "..", "../..", "a/b", r"a\b", "a/../..", "C:", "a\n", &absolute,
        ] {
            write(&root, "active", id);
            write(&root, "previous", id);
            for error in [
                active(&root).unwrap_err(),
                restore_previous(&root).unwrap_err(),
            ] {
                assert!(
                    error.to_string().contains("isn't a harness version"),
                    "{id:?}: {error}"
                );
            }
            assert_eq!(read(&root, "active"), id);
        }
    }

    #[cfg(unix)]
    #[test]
    fn an_update_replaces_a_damaged_pointer() {
        let stand_in = StandIn::new();
        write(&stand_in.root, "active", "../..");
        let out = stand_in.update(&[]).unwrap();
        assert_eq!(active(&stand_in.root).unwrap(), Some(out));
        assert!(!stand_in.root.join("previous").exists());
    }

    #[cfg(unix)]
    #[test]
    fn a_failed_switch_leaves_the_active_version_as_it_was() {
        let stand_in = StandIn::new();
        let out = stand_in.update(&[]).unwrap();
        let versions = stand_in.versions();
        // A folder in the way of a pointer makes its write fail.
        write(&stand_in.root, "previous/in-the-way", "");
        let error = stand_in.update(&[]).unwrap_err().to_string();
        assert!(error.contains("previous"), "{error}");
        assert_eq!(active(&stand_in.root).unwrap(), Some(out));
        assert_eq!(stand_in.versions(), versions);
    }

    /// Updates the harness in `GENTLE_TEST_HARNESS_ROOT` with this computer's
    /// Gentle Shell (`GENTLE_SHELL_BIN` picks another one) and leaves it there
    /// to look at and to start the clients with.
    #[test]
    #[ignore = "runs the real gentle-ai"]
    fn live_update() {
        let root = PathBuf::from(std::env::var_os("GENTLE_TEST_HARNESS_ROOT").unwrap());
        let found = super::super::binaries::find(&std::env::temp_dir()).unwrap();
        let out = update(&root, &found, &[]).unwrap();
        assert_eq!(active(&root).unwrap(), Some(out.clone()));
        println!("OUT={}", out.display());
    }
}
