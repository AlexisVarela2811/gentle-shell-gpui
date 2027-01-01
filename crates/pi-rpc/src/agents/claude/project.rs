//! What claude takes from a project by itself, as measured with 2.1.354 under
//! `--setting-sources project,local`.

use std::path::{Path, PathBuf};

/// Things of a project's `.claude` that claude takes from every folder between
/// the working one and the root of the repository. `CLAUDE.md` and `rules` are
/// only text for the model, and nothing in `hooks` runs unless a settings file
/// says so.
const EVERYWHERE: [&str; 4] = ["agents", "commands", "skills", "workflows"];
const SETTINGS: &str = "settings.json";
const LOCAL_SETTINGS: &str = "settings.local.json";

/// Whether claude would load settings, or anything that can run commands, from
/// the project in `cwd`.
pub(in crate::agents) fn has_settings(cwd: &Path) -> bool {
    let Ok(cwd) = dunce::canonicalize(cwd) else {
        return false;
    };
    let has = |dir: &Path, name: &str| dir.join(".claude").join(name).exists();
    let has_any = |dir: &Path| EVERYWHERE.iter().any(|name| has(dir, name));
    if has(&cwd, SETTINGS) || has(&cwd, LOCAL_SETTINGS) || has_any(&cwd) {
        return true;
    }
    // The user's own `.claude` is no project's.
    let home = std::env::home_dir().and_then(|home| dunce::canonicalize(home).ok());
    for dir in cwd.ancestors() {
        if Some(dir) == home.as_deref() {
            return false;
        }
        if has_any(dir) {
            return true;
        }
        if dir.join(".git").exists() {
            let main = main_checkout(dir);
            return has(dir, LOCAL_SETTINGS)
                || main.is_some_and(|main| has(&main, LOCAL_SETTINGS) || has_any(&main));
        }
    }
    false
}

/// The main checkout of the git worktree `root`, whose files claude takes too.
fn main_checkout(root: &Path) -> Option<PathBuf> {
    let link = std::fs::read_to_string(root.join(".git")).ok()?;
    let git = root.join(link.trim().strip_prefix("gitdir:")?.trim());
    let common = std::fs::read_to_string(git.join("commondir")).ok()?;
    let common = dunce::canonicalize(git.join(common.trim())).ok()?;
    common.parent().map(Into::into)
}
