//! The one way in to the harness: the active version, made again when the
//! things it was made with changed. One process at a time, because the app and
//! `gentle-shell-server` share the folder.

use std::fs::File;
use std::path::{Path, PathBuf};

use anyhow::{Context as _, Result};

use super::binaries::{self, Binaries};
use super::{build, engram, versions};

/// The blocks we replace in gentle-ai's instructions, each with our body.
const OVERLAY: &[(&str, &str)] = &[];

/// What starts `claude` and `agy` with the harness.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Harness {
    /// For `--append-system-prompt-file`.
    pub claude_prompt: PathBuf,
    /// For `--settings`.
    pub claude_settings: PathBuf,
    /// The same, for an agent that `run_agent` starts.
    pub claude_role_settings: PathBuf,
    /// For `--mcp-config`.
    pub claude_mcp: PathBuf,
    /// For `--plugin-dir`.
    pub claude_plugin: PathBuf,
    /// The plugin of Engram, for a session's second `--plugin-dir`.
    pub claude_engram: Option<PathBuf>,
    /// The Engram its scripts run, by its name.
    pub engram: Option<PathBuf>,
    /// For agy's `--gemini-dir`.
    pub gemini: PathBuf,
    /// For agy's `--app-data-dir`, which must be relative to `gemini`. It is
    /// `antigravity` in the harness folder, outside `versions`, so that the
    /// conversations outlive the version they started with.
    pub gemini_app_data: &'static str,
    /// Why the harness couldn't be brought up to date, when this is the
    /// version from before. To show to the user.
    pub update_error: Option<String>,
}

impl Harness {
    fn new(out: &Path, update_error: Option<String>) -> Self {
        let claude = out.join("claude");
        let settings = claude.join("settings.json");
        let role = claude.join(build::ROLE_SETTINGS);
        Self {
            claude_prompt: claude.join("prompt.md"),
            claude_role_settings: if role.is_file() {
                role
            } else {
                settings.clone()
            },
            claude_settings: settings,
            claude_mcp: claude.join("mcp.json"),
            claude_plugin: claude.join("plugin"),
            claude_engram: Some(claude.join(build::ENGRAM_FOLDER)).filter(|dir| dir.is_dir()),
            engram: build::engram_of(&claude.join("mcp.json")),
            gemini: out.join("gemini"),
            gemini_app_data: "../../../../antigravity",
            update_error,
        }
    }
}

/// The harness in `root` (created when missing), generated first when there is
/// none or it was made with other things. `cwd` finds the Gentle Shell in use.
/// Blocks for seconds when it generates, for minutes when it has to install
/// Engram first, and while another process does either. The version stays for
/// as long as this process runs.
pub fn ready(root: &Path, cwd: &Path) -> Result<Harness> {
    let user = crate::find_program("gentle-ai");
    let home = crate::home::home_dir();
    let find = || binaries::find(cwd);
    let (harness, in_use) = ready_with(root, &home, find, user.as_deref(), OVERLAY)?;
    // Whoever asks reads it until it ends, and the system closes it then.
    std::mem::forget(in_use);
    Ok(harness)
}

/// The same, for the user whose home is `home` and with the programs `find`
/// gives. Also gives what keeps the version from being removed, until it is
/// dropped.
fn ready_with(
    root: &Path,
    home: &Path,
    find: impl Fn() -> Result<Binaries>,
    user: Option<&Path>,
    overlay: &[(&str, &str)],
) -> Result<(Harness, Option<File>)> {
    let (_held, root) = lock(root)?;
    // Looked at only now: whoever had the lock may have just made it.
    let made = find().and_then(|mut binaries| {
        if binaries.engram.is_none() {
            engram::install(&binaries.gentle_ai, &root, home)?;
            // Where the next one will find it too.
            binaries = find()?;
        }
        match versions::current(&root, &binaries, user, overlay) {
            Some(out) => Ok(out),
            None => versions::update(&root, &binaries, user, overlay),
        }
    });
    let (out, update_error) = match made {
        Ok(out) => (out, None),
        Err(error) => match versions::active(&root) {
            Ok(Some(out)) => (out, Some(format!("{error:#}"))),
            _ => return Err(error),
        },
    };
    Ok((Harness::new(&out, update_error), versions::hold(&out)))
}

/// Goes back to the version before the active one, which then stays until
/// something it is made with changes. Doing it again undoes it.
pub fn restore_previous(root: &Path) -> Result<Harness> {
    let (_held, root) = lock(root)?;
    Ok(Harness::new(&versions::restore_previous(&root)?, None))
}

/// Waits for the harness folder to be this caller's alone, until the file is
/// dropped. The system also lets go of it when the process dies.
fn lock(root: &Path) -> Result<(File, PathBuf)> {
    std::fs::create_dir_all(root).with_context(|| format!("Couldn't create {}", root.display()))?;
    let root =
        dunce::canonicalize(root).with_context(|| format!("Couldn't open {}", root.display()))?;
    let path = root.join("lock");
    let file = File::options()
        .create(true)
        .truncate(false)
        .write(true)
        .open(&path)
        .and_then(|file| file.lock().map(|()| file))
        .with_context(|| format!("Couldn't lock {}", path.display()))?;
    Ok((file, root))
}

#[cfg(test)]
mod tests {
    use super::super::fixture::{ENGRAM, StandIn, add_engram, at, read, stand_in_program, write};
    use super::*;

    fn ready(stand_in: &StandIn) -> Result<Harness> {
        let find = || stand_in.find();
        ready_with(&stand_in.root, &stand_in.home, find, None, &[]).map(|(harness, _)| harness)
    }

    #[test]
    fn it_is_generated_again_only_when_something_it_is_made_with_changes() {
        let mut stand_in = StandIn::new();
        let mut user = None;
        let mut overlay: &[(&str, &str)] = &[];
        type Change = fn(&mut StandIn, &mut Option<&Path>, &mut &[(&str, &str)]);
        let changes: [(&str, Change); 13] = [
            ("nothing generated yet", |_, _, _| {}),
            ("gentle-ai's version", |s, _, _| {
                s.binaries.gentle_ai.version = "5.4.0".into();
            }),
            ("gentle-ai's binary", |s, _, _| {
                s.binaries.gentle_ai.sha256 = "b2".into();
            }),
            ("Engram", |s, _, _| {
                s.binaries.engram = Some("/my/engram".into());
            }),
            // Then it can be set up for Claude. When that fails it isn't done
            // again at each start, only a day later.
            ("what Engram's setup needs", |s, _, _| {
                s.binaries.engram_setup = true;
            }),
            ("the persona", |s, _, _| s.binaries.persona = "neutral"),
            ("the hooks' gentle-ai", |_, user, _| {
                *user = Some(Path::new("/my/gentle-ai"));
            }),
            // Momentum's hooks run it, also when the others run the user's.
            ("where the bundled gentle-ai is", |s, _, _| {
                let name = s.binaries.gentle_ai.path.file_name().unwrap().to_owned();
                s.binaries.gentle_ai.path = s.dir.0.join(".").join(name);
            }),
            ("the overlay", |_, _, o| *o = &[("persona", "Ours.")]),
            ("the overlay's body", |_, _, o| *o = &[("persona", "New.")]),
            ("the app's version", |s, _, _| {
                edit_record(s, |record| {
                    let ours = env!("CARGO_PKG_VERSION");
                    assert!(record.contains(ours), "{record}");
                    Some(record.replace(ours, "0.0.1"))
                });
            }),
            ("a damaged record", |s, _, _| {
                edit_record(s, |_| Some("{".into()));
            }),
            ("a missing record", |s, _, _| edit_record(s, |_| None)),
        ];
        for (n, (what, change)) in changes.into_iter().enumerate() {
            change(&mut stand_in, &mut user, &mut overlay);
            let find = || Ok(stand_in.binaries.clone());
            let (made, _) =
                ready_with(&stand_in.root, &stand_in.home, find, user, overlay).unwrap();
            assert_eq!(stand_in.runs(), n + 1, "{what}");
            let (again, _) =
                ready_with(&stand_in.root, &stand_in.home, find, user, overlay).unwrap();
            assert_eq!(stand_in.runs(), n + 1, "{what}, asked again");
            assert_eq!(made, again, "{what}");
            assert_eq!(made.update_error, None, "{what}");
        }
    }

    /// As the ones of 0.2.0's own test builds: the app's version is the same.
    #[test]
    fn a_harness_from_before_the_memories_is_generated_again() {
        let stand_in = StandIn::new();
        let first = ready(&stand_in).unwrap();
        let gentle_ai = &stand_in.binaries.gentle_ai;
        let record = serde_json::json!({
            "app": env!("CARGO_PKG_VERSION"),
            "gentleAi": gentle_ai.version,
            "gentleAiSha256": gentle_ai.sha256,
            "gentleAiPath": gentle_ai.path,
            "engram": stand_in.binaries.engram,
            "designSkillsSha256": null,
            "hooksGentleAi": gentle_ai.path,
            "overlay": [],
        });
        let id = read(&stand_in.root, "active");
        let path = format!("versions/{id}/made-with.json");
        write(&stand_in.root, &path, &format!("{record:#}\n"));
        let second = ready(&stand_in).unwrap();
        assert_eq!(stand_in.runs(), 2);
        assert!(second != first && second.update_error.is_none());
        assert_eq!(ready(&stand_in).unwrap(), second);
        assert_eq!(stand_in.runs(), 2);
    }

    /// As on Windows, where what a run that timed out started keeps its folder.
    #[cfg(unix)]
    #[test]
    fn a_failed_setup_whose_folder_cant_be_removed_still_leaves_a_harness() {
        use std::os::unix::fs::PermissionsExt;

        let mut stand_in = StandIn::new();
        add_engram(&stand_in.dir.0.join("fixture"));
        stand_in.binaries.engram_setup = true;
        write(&stand_in.dir.0, "breaks", "held");
        let made = ready(&stand_in);
        for version in stand_in.versions() {
            let held = stand_in.root.join("versions").join(version);
            let held = held.join("base").join("held");
            std::fs::set_permissions(held, PermissionsExt::from_mode(0o700)).unwrap();
        }
        let harness = made.unwrap();
        assert_eq!((harness.claude_engram, harness.update_error), (None, None));
        assert!(harness.claude_settings.is_file());
        assert_eq!(stand_in.runs(), 2);
    }

    #[test]
    fn engrams_plugin_is_in_the_harness_when_it_can_be_set_up() {
        let mut stand_in = StandIn::new();
        add_engram(&stand_in.dir.0.join("fixture"));
        assert_eq!(ready(&stand_in).unwrap().claude_engram, None);

        // A setup that fails half way leaves the harness without it.
        stand_in.binaries.engram_setup = true;
        write(&stand_in.dir.0, "breaks", "");
        let broken = ready(&stand_in).unwrap();
        assert_eq!((broken.claude_engram, broken.update_error), (None, None));
        assert!(broken.claude_settings.is_file());
        assert_eq!(stand_in.runs(), 3);
        ready(&stand_in).unwrap();
        assert_eq!(stand_in.runs(), 3);

        // It is tried again a day later, and never once it's there.
        std::fs::remove_file(stand_in.dir.0.join("breaks")).unwrap();
        let a_day_passes = || {
            let id = read(&stand_in.root, "active");
            let record = stand_in.root.join("versions").join(id);
            let record = File::options()
                .write(true)
                .open(record.join("made-with.json"))
                .unwrap();
            let day = std::time::Duration::from_secs(24 * 60 * 60 + 1);
            record
                .set_modified(std::time::SystemTime::now() - day)
                .unwrap();
        };
        a_day_passes();
        let harness = ready(&stand_in).unwrap();
        assert_eq!(stand_in.runs(), 4);
        a_day_passes();
        assert_eq!(ready(&stand_in).unwrap(), harness);
        assert_eq!(stand_in.runs(), 4);
        let plugin = harness.claude_engram.unwrap();
        assert!(plugin.join("hooks").join("hooks.json").is_file());
        assert_eq!(harness.engram.as_deref(), Some(Path::new("/opt/engram")));
        // The clone it came from is large.
        let files = super::build::files(&stand_in.root).unwrap();
        assert!(!files.iter().any(|path| path.ends_with("go.mod")));
    }

    /// Both clients list them by their names, and find their files.
    #[test]
    fn gentle_pis_design_skills_are_in_the_harness_while_it_has_them() {
        let stand_in = StandIn::new();
        let package = stand_in.dir.0.join("gentle-pi");
        let made = || {
            let mut binaries = stand_in.binaries.clone();
            binaries.design = binaries::design(&package);
            let find = || Ok(binaries.clone());
            let made = ready_with(&stand_in.root, &stand_in.home, find, None, &[]);
            let (harness, _) = made.unwrap();
            assert_eq!(harness.update_error, None);
            let skills = [
                harness.claude_plugin.join("skills"),
                harness.gemini.join("config").join("skills"),
            ];
            skills.map(|skills| skills.join("gentle-design"))
        };
        // Only what Gentle Design reads, and nothing without it.
        let guide = "skills/gentle-ui-design/SKILL.md";
        write(&package, guide, "Guide.");
        for folder in made() {
            assert!(!folder.exists());
            assert!(!folder.with_file_name("gentle-ui-design").exists());
        }
        write(&package, "skills/comment-writer/SKILL.md", "Comments.");
        // Naming a client's own folder is only a mistake in what gentle-ai writes.
        write(&package, "skills/design/references/two.md", "~/.claude");
        for (n, text) in ["Design.", "Design more."].into_iter().enumerate() {
            write(&package, "skills/design/SKILL.md", text);
            write(&package, "skills/design/references/one.md", "One.");
            for folder in made() {
                assert_eq!(read(&folder, "SKILL.md"), text);
                assert_eq!(read(&folder, "references/one.md"), "One.");
                let guide = folder.with_file_name("gentle-ui-design");
                assert_eq!(read(&guide, "SKILL.md"), "Guide.");
                assert!(!folder.with_file_name("comment-writer").exists());
            }
            made();
            assert_eq!(stand_in.runs(), n + 2);
        }
        write(&package, guide, "Another guide.");
        for folder in made() {
            let guide = folder.with_file_name("gentle-ui-design");
            assert_eq!(read(&guide, "SKILL.md"), "Another guide.");
        }
        // An older gentle-pi has no guide.
        std::fs::remove_dir_all(package.join("skills").join("gentle-ui-design")).unwrap();
        for folder in made() {
            assert!(folder.exists());
            assert!(!folder.with_file_name("gentle-ui-design").exists());
        }
        std::fs::remove_dir_all(&package).unwrap();
        for folder in made() {
            assert!(!folder.exists());
        }
    }

    /// The program is built again in the same place, and an older one can write
    /// what we can't use.
    #[test]
    fn an_override_built_again_makes_another_version() {
        let mut stand_in = StandIn::new();
        let program = stand_in.binaries.gentle_ai.path.clone();
        let build = |stand_in: &mut StandIn| {
            // A new file, as a build leaves it, with other bytes at its end.
            let new = program.with_file_name("new");
            std::fs::copy(&program, &new).unwrap();
            let mut file = File::options().append(true).open(&new).unwrap();
            std::io::Write::write_all(&mut file, b"more").unwrap();
            drop(file);
            std::fs::rename(&new, &program).unwrap();
            let built = binaries::dev_binary("the variable", &program).unwrap();
            stand_in.binaries.gentle_ai = built;
        };
        build(&mut stand_in);
        let first = ready(&stand_in).unwrap();
        assert_eq!(ready(&stand_in).unwrap(), first);
        assert_eq!(stand_in.runs(), 1);
        let id = read(&stand_in.root, "active");
        let own = &stand_in.binaries.gentle_ai;
        assert!(id.starts_with(&format!("{}-", own.version)), "{id}");
        let record = read(&stand_in.root, &format!("versions/{id}/made-with.json"));
        let record: serde_json::Value = serde_json::from_str(&record).unwrap();
        assert_eq!(record["gentleAi"], own.version);
        assert_eq!(record["gentleAiSha256"], own.sha256);
        assert_eq!(record["gentleAiPath"], program.to_str().unwrap());

        build(&mut stand_in);
        let second = ready(&stand_in).unwrap();
        assert!(second != first && second.update_error.is_none());
        assert_eq!(stand_in.runs(), 2);

        let prompt = super::super::fixture::block("persona", "Old.");
        write(&stand_in.dir.0, "fixture/.claude/CLAUDE.md", &prompt);
        build(&mut stand_in);
        let why = "Claude: gentle-ai block \"engram-protocol\" is missing";
        let kept = Harness {
            update_error: Some(why.into()),
            ..second
        };
        assert_eq!(ready(&stand_in).unwrap(), kept);
    }

    /// Changes, or removes, what the active version says it was made with.
    fn edit_record(stand_in: &StandIn, edit: fn(String) -> Option<String>) {
        let id = read(&stand_in.root, "active");
        let path = at(&stand_in.root, &format!("versions/{id}/made-with.json"));
        match edit(std::fs::read_to_string(&path).unwrap()) {
            Some(record) => std::fs::write(path, record).unwrap(),
            None => std::fs::remove_file(path).unwrap(),
        }
    }

    #[test]
    fn two_that_start_together_generate_once() {
        let stand_in = StandIn::new();
        let start = std::sync::Barrier::new(2);
        let run = || {
            start.wait();
            ready(&stand_in).unwrap()
        };
        let (one, other) = std::thread::scope(|scope| {
            let other = scope.spawn(run);
            (run(), other.join().unwrap())
        });
        assert_eq!(one, other);
        assert_eq!(stand_in.runs(), 1);
        assert_eq!(stand_in.versions().len(), 1);
    }

    #[test]
    fn a_restore_waits_for_its_turn() {
        let stand_in = StandIn::new();
        stand_in.update(&[]).unwrap();
        stand_in.update(&[]).unwrap();
        let active = read(&stand_in.root, "active");
        let (held, _) = lock(&stand_in.root).unwrap();
        std::thread::scope(|scope| {
            let restore = scope.spawn(|| restore_previous(&stand_in.root));
            std::thread::sleep(std::time::Duration::from_millis(300));
            let meanwhile = read(&stand_in.root, "active");
            drop(held);
            restore.join().unwrap().unwrap();
            assert_eq!(meanwhile, active);
        });
        assert_ne!(read(&stand_in.root, "active"), active);
    }

    #[test]
    fn a_failure_gives_the_active_version_and_says_why() {
        let mut stand_in = StandIn::new();
        let gone = || anyhow::bail!("Reinstall Gentle Shell.");
        let error = ready_with(&stand_in.root, &stand_in.home, gone, None, &[]).unwrap_err();
        assert_eq!(error.to_string(), "Reinstall Gentle Shell.");

        let first = ready(&stand_in).unwrap();
        let kept = |error: &str| Harness {
            update_error: Some(error.into()),
            ..first.clone()
        };
        assert_eq!(
            ready_with(&stand_in.root, &stand_in.home, gone, None, &[])
                .unwrap()
                .0,
            kept("Reinstall Gentle Shell.")
        );
        // Engram is gone, and can't be installed.
        stand_in.binaries.engram = None;
        stand_in.binaries.gentle_ai.path = stand_in_program(&stand_in.dir.0, "fails");
        assert_eq!(ready(&stand_in).unwrap(), kept(&not_installed()));
        assert_eq!(stand_in.versions().len(), 1);
    }

    /// What is said when the stand-in that `fails` has to install Engram.
    fn not_installed() -> String {
        let lines: Vec<String> = (12..=30).map(|n| n.to_string()).collect();
        format!(
            "gentle-ai 5.1.0 couldn't install Engram:\n{}\nError: the state is locked\n\
             The harness needs Engram, and it couldn't be installed. Install Engram and try again.",
            lines.join("\n")
        )
    }

    #[test]
    fn a_missing_engram_is_installed_once_where_it_lasts() {
        let mut stand_in = StandIn::new();
        stand_in.binaries.engram = None;
        let start = std::sync::Barrier::new(2);
        let run = || {
            start.wait();
            ready(&stand_in).unwrap()
        };
        let (one, other) = std::thread::scope(|scope| {
            let other = scope.spawn(run);
            (run(), other.join().unwrap())
        });
        assert_eq!(one, other);
        assert_eq!(one.update_error, None);
        // Installed first, then used, and there for the next one.
        assert_eq!(ready(&stand_in).unwrap(), one);
        assert_eq!(read(&stand_in.dir.0, "runs"), "engram\nrun\n");
        let id = read(&stand_in.root, "active");
        let record = read(&stand_in.root, &format!("versions/{id}/made-with.json"));
        let record: serde_json::Value = serde_json::from_str(&record).unwrap();
        let engram = at(&stand_in.home, ENGRAM);
        assert_eq!(record["engram"], engram.to_str().unwrap());
        // It is all there is in the home, and none of it is in the harness.
        let files = |dir: &Path| super::build::files(dir).unwrap();
        assert_eq!(files(&stand_in.home), [engram]);
        assert_eq!(read(&stand_in.home, ENGRAM), "Engram");
        let inside = files(&stand_in.root);
        let name = Path::new(ENGRAM).file_name();
        assert!(inside.iter().all(|path| path.file_name() != name));
        assert!(!stand_in.root.join("engram-install").exists());
    }

    #[test]
    fn an_engram_that_cant_be_installed_leaves_nothing() {
        let mut stand_in = StandIn::new();
        stand_in.binaries.engram = None;
        stand_in.binaries.gentle_ai.path = stand_in_program(&stand_in.dir.0, "fails");
        assert_eq!(ready(&stand_in).unwrap_err().to_string(), not_installed());
        assert!(!stand_in.home.exists());
        let left = super::build::files(&stand_in.root).unwrap();
        assert_eq!(left, [stand_in.root.join("lock")]);
    }

    #[test]
    fn a_file_in_engrams_place_is_never_replaced() {
        let mut stand_in = StandIn::new();
        stand_in.binaries.engram = None;
        write(&stand_in.home, ENGRAM, "mine");
        // As one that can't run, which isn't found.
        let find = || Ok(stand_in.binaries.clone());
        let made = ready_with(&stand_in.root, &stand_in.home, find, None, &[]);
        let place = at(&stand_in.home, ENGRAM);
        assert_eq!(
            made.unwrap_err().to_string(),
            format!(
                "{} is there already, but it isn't a program that can run.\nThe harness needs \
                 Engram, and it couldn't be installed. Install Engram and try again.",
                place.display()
            )
        );
        assert_eq!(read(&stand_in.home, ENGRAM), "mine");
        assert_eq!(super::build::files(&stand_in.home).unwrap(), [place]);
        assert!(!stand_in.root.join("engram-install").exists());
    }

    #[test]
    fn a_restored_version_stays_until_something_else_changes() {
        let mut stand_in = StandIn::new();
        let first = ready(&stand_in).unwrap();
        stand_in.binaries.gentle_ai.version = "5.4.0".into();
        let second = ready(&stand_in).unwrap();

        assert_eq!(restore_previous(&stand_in.root).unwrap(), first);
        assert_eq!(ready(&stand_in).unwrap(), first);
        // Undone, it is the newer one that stays.
        assert_eq!(restore_previous(&stand_in.root).unwrap(), second);
        assert_eq!(ready(&stand_in).unwrap(), second);
        assert_eq!(stand_in.runs(), 2);

        restore_previous(&stand_in.root).unwrap();
        stand_in.binaries.gentle_ai.version = "5.5.0".into();
        let third = ready(&stand_in).unwrap();
        assert!(third != first && third != second);
        assert_eq!(stand_in.runs(), 3);
    }

    /// A long session goes on reading its version, whatever is made meanwhile.
    #[test]
    fn a_version_in_use_stays_until_nobody_uses_it() {
        let mut stand_in = StandIn::new();
        let mut made = |version: &str| {
            stand_in.binaries.gentle_ai.version = version.into();
            let find = || Ok(stand_in.binaries.clone());
            ready_with(&stand_in.root, &stand_in.home, find, None, &[]).unwrap()
        };
        let (first, held) = made("5.1.0");
        let (same, also) = made("5.1.0");
        assert_eq!(first, same);
        made("5.4.0");
        made("5.5.0");
        assert!(first.claude_settings.is_file());
        // Two sessions had it: one goes.
        drop(held);
        made("5.6.0");
        assert!(first.claude_settings.is_file());
        drop(also);
        made("5.7.0");
        assert!(!first.claude_settings.exists());
        assert_eq!(stand_in.versions().len(), 2);
    }

    #[test]
    fn agys_state_is_outside_the_versions_and_outlives_them() {
        let mut stand_in = StandIn::new();
        write(&stand_in.root, "antigravity/conversation", "Hello.");
        for version in ["5.1.0", "5.4.0", "5.5.0"] {
            stand_in.binaries.gentle_ai.version = version.into();
            let harness = ready(&stand_in).unwrap();
            for path in [
                &harness.claude_prompt,
                &harness.claude_settings,
                &harness.claude_mcp,
                &harness.claude_plugin,
                &harness.gemini,
            ] {
                assert!(path.exists(), "{}", path.display());
            }
            assert!(!Path::new(harness.gemini_app_data).is_absolute());
            let state = harness.gemini.join(harness.gemini_app_data);
            assert_eq!(
                dunce::canonicalize(state).unwrap(),
                stand_in.root.join("antigravity")
            );
        }
        // The first one was removed, the state wasn't.
        assert_eq!(stand_in.versions().len(), 2);
        assert_eq!(read(&stand_in.root, "antigravity/conversation"), "Hello.");
    }

    /// Makes the harness in `GENTLE_TEST_HARNESS_ROOT`, an empty folder, with
    /// this computer's Gentle Shell (`GENTLE_SHELL_BIN` picks another one) and
    /// leaves it there to look at and to start the clients with.
    #[test]
    #[ignore = "runs the real gentle-ai"]
    fn live_ready() {
        let root = PathBuf::from(std::env::var_os("GENTLE_TEST_HARNESS_ROOT").unwrap());
        let ready = || {
            let start = std::time::Instant::now();
            let harness = super::ready(&root, &std::env::temp_dir()).unwrap();
            println!("{:?} {harness:#?}", start.elapsed());
            harness
        };
        let first = ready();
        assert_eq!(first.update_error, None);
        assert_eq!(ready(), first);
        // gentle-ai didn't run again: each run makes a version.
        let versions = std::fs::read_dir(root.join("versions")).unwrap();
        assert_eq!(versions.count(), 1);
    }
}
