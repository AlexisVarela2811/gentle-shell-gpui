//! What the user allowed for the session, in words any agent's translator can
//! go by, so that it is not asked again when another agent goes on:
//!
//! - `{"command": C}`: that command, to the letter. With `"blocked_path": P`
//!   when claude asked because of that path.
//! - `{"file": F}`: to write or edit that file, where it really was then.
//! - `{"folder": D}`: the same for those in it. Not for the ones with a name
//!   that starts with a dot, or in such a folder: claude asks for those too.
//! - `{"claude": [...]}`: the permissions claude suggested, which only claude
//!   understands.
//!
//! They never cover more than what was allowed: the rest is asked.

use std::path::{Component, Path, PathBuf};

use serde_json::{Value, json};

#[derive(Default)]
pub(super) struct Grants(Vec<Value>);

impl Grants {
    /// Takes `grants` in; the ones it didn't have.
    pub fn add(&mut self, grants: Vec<Value>) -> Vec<Value> {
        let mut new = Vec::new();
        for grant in grants {
            if !self.0.contains(&grant) {
                self.0.push(grant.clone());
                new.push(grant);
            }
        }
        new
    }

    /// A file or a Claude suggestion alone never covers a folder.
    pub fn folder_edits(&self) -> bool {
        self.0.iter().any(|grant| grant["folder"].is_string())
    }

    /// The user chose a permission mode.
    pub fn mode_chosen(&mut self) {
        self.0.retain(|grant| !is_of_a_mode(grant));
    }

    /// Whether claude was given all of `updates` already, and they are about
    /// this call. Only rules are: claude suggests the same mode or folder for
    /// others.
    pub fn has(&self, updates: &[Value]) -> bool {
        !updates.is_empty()
            && updates.iter().all(|update| update["type"] == "addRules")
            && self.0.contains(&json!({"claude": updates}))
    }

    /// Whether the user allowed the tool `name`, under Pi's name and
    /// arguments, before. What claude `guards` is only what was allowed by name.
    pub fn cover(&self, name: &str, args: &Value, guards: Option<&Guard>) -> bool {
        match name {
            "bash" => {
                let same = |grant: &&Value| grant["command"] == args["command"];
                let place = |grant: &Value| match guards {
                    None => true,
                    Some(Guard(None)) => false,
                    Some(Guard(Some(path))) => grant["blocked_path"] == **path,
                };
                args["command"].is_string() && self.0.iter().filter(same).any(place)
            }
            "edit" | "write" => {
                let Some(file) = args["path"].as_str().and_then(own) else {
                    return false;
                };
                // Where they were when they were allowed: a link put there
                // later leads somewhere else.
                self.0.iter().any(|grant| {
                    let is = |key: &str| grant[key].as_str().map(Path::new);
                    is("file").is_some_and(|allowed| allowed == file)
                        || guards.is_none()
                            && is("folder").is_some_and(|folder| holds(folder, &file))
                })
            }
            _ => false,
        }
    }
}

/// Claude asks about a call for what it does itself, whatever its rules say:
/// the path that is why, when it tells it.
pub(super) struct Guard(pub Option<String>);

/// What allowing the tool `name` for the session allows, that others
/// understand.
pub(super) fn of_call(name: &str, args: &Value, guards: Option<&Guard>) -> Option<Value> {
    match name {
        "bash" if args["command"].is_string() => {
            let mut grant = json!({"command": args["command"]});
            if let Some(Guard(Some(path))) = guards {
                grant["blocked_path"] = json!(path);
            }
            Some(grant)
        }
        "edit" | "write" => Some(json!({"file": own(args["path"].as_str()?)?})),
        _ => None,
    }
}

/// The same for the edits in the folder `cwd`.
pub(super) fn of_folder(cwd: &Path) -> Option<Value> {
    Some(json!({"folder": real(cwd.to_str()?)?}))
}

/// Whether `grant` was a mode of claude's, where edits go by themselves: it
/// ends when the user chooses one.
pub fn is_of_a_mode(grant: &Value) -> bool {
    let mut updates = grant["claude"].as_array().into_iter().flatten();
    grant["folder"].is_string() || updates.any(|update| update["type"] == "setMode")
}

/// Whether `file` is in `folder`, both real.
fn holds(folder: &Path, file: &Path) -> bool {
    file.strip_prefix(folder).is_ok_and(|rest| {
        rest.components()
            .all(|part| !part.as_os_str().to_string_lossy().starts_with('.'))
    })
}

/// Where the file `path` is; nothing for a link, which can lead elsewhere later.
fn own(path: &str) -> Option<PathBuf> {
    let meta = Path::new(path).symlink_metadata();
    let is_link = meta.is_ok_and(|meta| meta.is_symlink());
    (!is_link).then(|| real(path)).flatten()
}

/// Where `path` leads, links followed; its last parts may not exist yet.
fn real(path: &str) -> Option<PathBuf> {
    let path = Path::new(path);
    if !path.is_absolute() || path.components().any(|part| part == Component::ParentDir) {
        return None;
    }
    let there = path.ancestors().find(|p| p.symlink_metadata().is_ok())?;
    // A link that leads nowhere yet has no real place.
    let real = dunce::canonicalize(there).ok()?;
    let rest = path.strip_prefix(there).ok()?;
    Some(match rest.as_os_str().is_empty() {
        true => real,
        false => real.join(rest),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_folder_covers_only_the_files_that_are_in_it() {
        let dir = std::env::temp_dir().join(format!("grants-{}", super::super::uuid()));
        let (work, other) = (dir.join("work"), dir.join("other"));
        std::fs::create_dir_all(&work).unwrap();
        std::fs::create_dir_all(&other).unwrap();
        let [dir, work, other] = [&dir, &work, &other].map(|it| dunce::canonicalize(it).unwrap());
        #[cfg(unix)]
        for (to, link) in [("../other", "out"), ("../other/new", "nowhere")] {
            std::os::unix::fs::symlink(to, work.join(link)).unwrap();
        }
        let mut grants = Grants::default();
        let file = other.join("one.txt");
        grants.add(vec![json!({"folder": work}), json!({"file": file})]);
        let covers = |name: &str, path: &Path| grants.cover(name, &json!({"path": path}), None);
        for (path, covered) in [
            (work.join("a.txt"), true),
            (work.join("new/deep/a.txt"), true),
            (file, true),
            (other.join("two.txt"), false),
            (work.join("../other/two.txt"), false),
            #[cfg(unix)]
            (work.join("out/two.txt"), false),
            #[cfg(unix)]
            (work.join("nowhere"), false),
            (work.join(".git/config"), false),
            (work.join(".hidden"), false),
            (dir.join("workshop/a.txt"), false),
            ("a.txt".into(), false),
        ] {
            assert_eq!(covers("edit", &path), covered, "{path:?}");
            assert_eq!(covers("write", &path), covered, "{path:?}");
            assert!(!covers("read", &path), "{path:?}");
        }
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_command_is_covered_to_the_letter() {
        let mut grants = Grants::default();
        grants.add(vec![json!({"command": "rm -r out"})]);
        let covers = |command: &str| grants.cover("bash", &json!({"command": command}), None);
        assert!(covers("rm -r out"));
        for other in ["rm -r out ", "rm -r out; ls", "rm -r", "rm  -r out", ""] {
            assert!(!covers(other), "{other}");
        }
        assert!(!grants.cover("bash", &json!({}), None));
    }

    /// The file that was allowed, not wherever its name leads later.
    #[cfg(unix)]
    #[test]
    fn a_link_put_there_later_is_not_the_file_that_was_allowed() {
        let dir = std::env::temp_dir().join(format!("grants-{}", super::super::uuid()));
        std::fs::create_dir_all(dir.join("work")).unwrap();
        let dir = dir.canonicalize().unwrap();
        let (file, keys) = (dir.join("work/a.txt"), dir.join("keys"));
        std::fs::write(&file, "").unwrap();
        std::fs::write(&keys, "").unwrap();
        let mut grants = Grants::default();
        grants.add(vec![json!({"file": file})]);
        assert!(grants.cover("write", &json!({"path": file}), None));
        std::fs::rename(&file, dir.join("work/old")).unwrap();
        std::os::unix::fs::symlink(&keys, &file).unwrap();
        for path in [&file, &keys] {
            assert!(
                !grants.cover("write", &json!({"path": path}), None),
                "{path:?}"
            );
        }
    }
}
