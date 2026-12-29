//! What agy takes from a project by itself, as measured with 1.5.17: hooks,
//! MCP servers and plugins start without a question, and no option leaves
//! them out.

use std::ffi::OsStr;
use std::io::ErrorKind;
use std::path::Path;

/// The folders of a project it looks in.
const FOLDERS: [&str; 4] = [".agents", ".agent", "_agents", "_agent"];
/// What is in them that runs nothing by itself: text for the model, whose
/// commands ask for permission as any other. The rest, known or not, may run.
const TEXT: [&str; 9] = [
    "rules",
    "rules.json",
    "skills",
    "skills.json",
    "workflows",
    "workflows.json",
    ".gitkeep",
    ".gitignore",
    ".DS_Store",
];

/// Whether agy would run something of the project in `cwd`. It looks in every
/// folder up to the root of the repository, or only in `cwd` outside of one.
/// Not every `.git` is a repository for it, so this goes on to the last one:
/// it can ask in vain, but a false `.git` hides nothing.
pub(in crate::agents) fn has_settings(cwd: &Path) -> bool {
    // The user's own `.agents` is no project's: it needs no trust.
    loads(cwd, false)
}

/// The same, also when they are the user's own: agy loads `~/.agents` as a
/// project's when the home is in the repository.
pub(super) fn loads_settings(cwd: &Path) -> bool {
    loads(cwd, true)
}

fn loads(cwd: &Path, with_home: bool) -> bool {
    let Ok(cwd) = dunce::canonicalize(cwd) else {
        return true;
    };
    if may_run(&cwd) {
        return true;
    }
    let home = std::env::home_dir().and_then(|home| dunce::canonicalize(home).ok());
    let mut found = false;
    for dir in cwd.ancestors() {
        found |= (with_home || Some(dir) != home.as_deref()) && may_run(dir);
        if found && [".git", ".jj"].iter().any(|name| dir.join(name).exists()) {
            return true;
        }
    }
    false
}

/// Whether `dir` itself has something that may run; also when it can't be told.
fn may_run(dir: &Path) -> bool {
    let is_text = |name: &OsStr| {
        TEXT.iter().any(|text| name == *text)
            || Path::new(name).extension().is_some_and(|kind| kind == "md")
    };
    FOLDERS
        .iter()
        .any(|name| match std::fs::read_dir(dir.join(name)) {
            Ok(mut entries) => {
                entries.any(|entry| !entry.is_ok_and(|entry| is_text(&entry.file_name())))
            }
            Err(error) => error.kind() != ErrorKind::NotFound,
        })
}
