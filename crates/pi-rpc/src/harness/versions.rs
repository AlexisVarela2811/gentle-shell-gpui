//! Makes new versions of the harness and switches between them.
//!
//! The harness folder holds `versions/<id>/{base,out}` and two files with the
//! id of a version: `active` and `previous`. Each version says what it was made
//! with in `made-with.json`, and whoever reads it has its `in-use` locked.
//! Only `ready.rs` calls this, holding the folder's lock.

use std::fs::{File, TryLockError};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use anyhow::{Context as _, Result, anyhow, bail};
use serde_json::json;

use super::binaries::Binaries;
use super::{build, generate};
use crate::remote::write_private;

const ACTIVE: &str = "active";
const PREVIOUS: &str = "previous";
/// Beside `out`, so the clients never see it.
const MADE_WITH: &str = "made-with.json";
/// Beside it: whoever reads the version has it locked.
const IN_USE: &str = "in-use";
/// How long a version without Engram's plugin waits to try it again.
const PLUGIN_RETRY: Duration = Duration::from_secs(24 * 60 * 60);

/// Makes a version with `binaries` and `overlay` (block names and the bodies
/// that replace them), activates it and returns its `out`. A failure removes
/// it and leaves the active one as it was. Blocks until gentle-ai ends.
///
/// The hooks run `user`, the user's own gentle-ai, when there is one: a
/// review is refused when another version than the terminal's runs it.
/// Momentum's always run the one of `binaries`.
pub fn update(
    root: &Path,
    binaries: &Binaries,
    user: Option<&Path>,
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
    let hooks = hooks(binaries, user);
    let make = || {
        std::fs::create_dir(&base)
            .with_context(|| format!("Couldn't create {}", base.display()))?;
        let base = generate::base(
            &binaries.gentle_ai,
            binaries.engram.as_deref(),
            binaries.engram_setup,
            binaries.persona,
            &base,
        )?;
        let engram = binaries
            .engram
            .as_deref()
            .context("The harness needs Engram.")?;
        build::build(
            &base,
            &out,
            hooks,
            &binaries.gentle_ai.path,
            engram,
            overlay,
        )?;
        build::validate(&base, &out)?;
        if let Some(design) = &binaries.design {
            build::add_skills(&design.folders, &out)?;
        }
        let record = made_with(binaries, user, overlay);
        save(&folder, MADE_WITH, record.as_bytes())?;
        activate(root, &id)
    };
    make().map_err(|error| match std::fs::remove_dir_all(&folder) {
        Ok(()) => error,
        Err(kept) => anyhow!("{error}\nCouldn't remove {}: {kept}", folder.display()),
    })?;
    remove_old(root, &versions, &id);
    Ok(out)
}

/// The gentle-ai the hooks run, but Momentum's.
fn hooks<'a>(binaries: &'a Binaries, user: Option<&'a Path>) -> &'a Path {
    user.unwrap_or(&binaries.gentle_ai.path)
}

/// Everything a version depends on, as its record says it. Our own rules to
/// build it change with this crate's version.
fn made_with(binaries: &Binaries, user: Option<&Path>, overlay: &[(&str, &str)]) -> String {
    let text = |path: &Path| path.to_string_lossy().into_owned();
    // An update leaves Engram at the same path, and asking its version would
    // run it for every session.
    let file = |path: &Path| {
        let file = path.metadata().ok()?;
        let modified = file.modified().ok()?.duration_since(UNIX_EPOCH).ok()?;
        Some((file.len(), modified.as_secs()))
    };
    let record = json!({
        "app": env!("CARGO_PKG_VERSION"),
        "gentleAi": binaries.gentle_ai.version,
        "gentleAiSha256": binaries.gentle_ai.sha256,
        "gentleAiPath": text(&binaries.gentle_ai.path),
        "engram": binaries.engram.as_deref().map(text),
        "engramFile": binaries.engram.as_deref().and_then(file),
        "designSkillsSha256": binaries.design.as_ref().map(|skills| &skills.sha256),
        "hooksGentleAi": text(hooks(binaries, user)),
        "engramSetup": binaries.engram_setup,
        "persona": binaries.persona,
        "overlay": overlay,
    });
    format!("{record:#}\n")
}

/// The `out` of the active version when its record says these same things.
/// A record that is missing or can't be read doesn't. One that should have
/// Engram's plugin and doesn't, because the network failed, is good for a day.
pub fn current(
    root: &Path,
    binaries: &Binaries,
    user: Option<&Path>,
    overlay: &[(&str, &str)],
) -> Option<PathBuf> {
    let id = pointer(root, ACTIVE).ok()??;
    let path = root.join("versions").join(&id).join(MADE_WITH);
    let same = std::fs::read_to_string(&path).ok()? == made_with(binaries, user, overlay);
    let out = same.then(|| out(root, &id).ok()).flatten()?;
    let lacks_plugin =
        binaries.engram_setup && !out.join("claude").join(build::ENGRAM_FOLDER).is_dir();
    let age = || path.metadata().ok()?.modified().ok()?.elapsed().ok();
    let try_again = lacks_plugin && age().is_some_and(|age| age > PLUGIN_RETRY);
    (!try_again).then_some(out)
}

/// The `out` of the active version, or `None` when there is none yet.
pub fn active(root: &Path) -> Result<Option<PathBuf>> {
    pointer(root, ACTIVE)?.map(|id| out(root, &id)).transpose()
}

/// Makes the previous version the active one, and the other way round.
/// Returns its `out`.
///
/// It takes the record of the version it replaces: the user chose it for those
/// same things, so it stays until one of them changes.
pub fn restore_previous(root: &Path) -> Result<PathBuf> {
    let id =
        pointer(root, PREVIOUS)?.context("There is no previous harness version to restore.")?;
    let out = out(root, &id)?;
    let versions = root.join("versions");
    if let Ok(Some(replaced)) = pointer(root, ACTIVE)
        && let Ok(record) = std::fs::read(versions.join(replaced).join(MADE_WITH))
    {
        save(&versions.join(&id), MADE_WITH, &record)?;
    }
    activate(root, &id)?;
    Ok(out)
}

/// Points `active` to `id`, and `previous` to the one it replaces. `active`
/// goes last: until then nothing changes for the clients.
fn activate(root: &Path, id: &str) -> Result<()> {
    let before = std::fs::read(root.join(PREVIOUS)).ok();
    // A damaged pointer names nothing to go back to.
    if let Ok(Some(replaced)) = pointer(root, ACTIVE) {
        save(root, PREVIOUS, replaced.as_bytes())?;
    }
    save(root, ACTIVE, id.as_bytes()).inspect_err(|_| {
        let _ = match before {
            Some(before) => write_private(root, PREVIOUS, &before),
            None => std::fs::remove_file(root.join(PREVIOUS)),
        };
    })
}

/// Writes a small file whole, or leaves the one there was.
fn save(dir: &Path, name: &str, bytes: &[u8]) -> Result<()> {
    write_private(dir, name, bytes)
        .with_context(|| format!("Couldn't write {}", dir.join(name).display()))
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

/// Keeps the version of `out` from being removed until the file is dropped or
/// the process ends. None where files can't be locked.
pub fn hold(out: &Path) -> Option<File> {
    let mut file = File::options();
    file.create(true).truncate(false).read(true).write(true);
    let file = file.open(out.with_file_name(IN_USE)).ok()?;
    file.try_lock_shared().is_ok().then_some(file)
}

/// Whether a process holds the version in `folder`.
fn is_held(folder: &Path) -> bool {
    let file = File::options()
        .read(true)
        .write(true)
        .open(folder.join(IN_USE));
    file.is_ok_and(|file| matches!(file.try_lock(), Err(TryLockError::WouldBlock)))
}

/// Removes every version but `active`, the previous one and those in use. One
/// that can't be removed now (Windows, while a client has it open) goes after
/// a later update, as one that isn't used any more.
fn remove_old(root: &Path, versions: &Path, active: &str) {
    let (Ok(previous), Ok(entries)) = (pointer(root, PREVIOUS), std::fs::read_dir(versions)) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let kept = name == active || previous.as_deref().is_some_and(|it| name == it);
        if !kept && !is_held(&entry.path()) {
            let _ = std::fs::remove_dir_all(entry.path());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::fixture::{StandIn, TempDir, add_momentum, at, read, write};
    use super::*;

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

    #[test]
    fn hooks_use_the_users_gentle_ai_and_the_bundled_one_stands_in() {
        let stand_in = StandIn::new();
        let bundled = stand_in.binaries.gentle_ai.path.clone();
        for (user, expected) in [
            (None, bundled),
            (Some(Path::new("/my/gentle-ai")), "/my/gentle-ai".into()),
        ] {
            let out = update(&stand_in.root, &stand_in.binaries, user, &[]).unwrap();
            let settings = read(&out, "claude/settings.json");
            let settings: serde_json::Value = serde_json::from_str(&settings).unwrap();
            let command = &settings["hooks"]["Stop"][0]["hooks"][0]["command"];
            let expected = expected.display();
            let expected = if cfg!(windows) {
                expected.to_string()
            } else {
                format!("'{expected}' review stop-hook --agent claude-code")
            };
            assert_eq!(*command, expected);
        }
    }

    /// The user's own can be too old to know them.
    #[test]
    fn momentums_hooks_run_the_bundled_gentle_ai_and_a_role_has_none() {
        let user = Path::new("/my/gentle-ai");
        // Named alone, or by the path of whoever installed them.
        for named in [
            "gentle-ai",
            "'/their own/gentle-ai'",
            r#""C:\x\gentle-ai.exe""#,
        ] {
            let stand_in = StandIn::new();
            let make = || update(&stand_in.root, &stand_in.binaries, Some(user), &[]).unwrap();
            let settings = |out: &Path, name: &str| -> serde_json::Value {
                serde_json::from_str(&read(out, &format!("claude/{name}.json"))).unwrap()
            };
            let before = make();
            let without = settings(&before, "settings");
            let role = settings(&before, "role-settings");
            add_momentum(&stand_in.dir.0.join("fixture"), named);
            let out = make();

            let bundled = stand_in.binaries.gentle_ai.path.display().to_string();
            let hook = if cfg!(windows) {
                json!({"command": bundled, "args": ["momentum", "hook", "--agent", "claude-code"], "type": "command"})
            } else {
                let command = format!("'{bundled}' momentum hook --agent claude-code");
                json!({"command": command, "type": "command"})
            };
            let mut expected = without.clone();
            let hooks = &mut expected["hooks"];
            for event in ["Stop", "UserPromptSubmit"] {
                let groups = hooks[event].as_array_mut().unwrap();
                groups.push(json!({"hooks": [hook]}));
            }
            for event in [
                "PreToolUse",
                "Interrupt",
                "PostToolUseFailure",
                "PermissionDenied",
                "StopFailure",
            ] {
                hooks[event] = json!([{"hooks": [hook]}]);
            }
            hooks["PostToolUse"] =
                json!([{"hooks": [hook], "matcher": "^(TaskUpdate|TodoWrite)$"}]);
            assert_eq!(settings(&out, "settings"), expected);
            assert_eq!(settings(&out, "role-settings"), role);
        }
    }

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

    /// gentle-ai writes the hooks that the installed Engram knows.
    #[test]
    fn an_engram_updated_in_its_place_makes_another_version() {
        let mut stand_in = StandIn::new();
        let engram = stand_in.dir.0.join("engram");
        std::fs::write(&engram, "3.9.1").unwrap();
        stand_in.binaries.engram = Some(engram.clone());
        let out = stand_in.update(&[]).unwrap();
        let current = || current(&stand_in.root, &stand_in.binaries, None, &[]);
        assert_eq!(current(), Some(out));
        std::fs::write(&engram, "3.10.0").unwrap();
        assert_eq!(current(), None);
    }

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

    #[test]
    fn an_update_replaces_a_damaged_pointer() {
        let stand_in = StandIn::new();
        write(&stand_in.root, "active", "../..");
        let out = stand_in.update(&[]).unwrap();
        assert_eq!(active(&stand_in.root).unwrap(), Some(out));
        assert!(!stand_in.root.join("previous").exists());
    }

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
}
