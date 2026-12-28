//! The user's profile, which says the model and effort of each role: Gentle
//! Shell's own files (gentle-pi `lib/agent-profiles.ts` and
//! `lib/agent-profile-pin.ts`), only read, each time they are needed; or what a
//! Gentle Shell session says its own is.

use std::io::{ErrorKind, Read as _};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use gentle_core::profiles::{
    PinRead, PinStatus, RouteEntry, Routing, inherited_profile, normalize_routing, parse_pin,
    parse_profiles,
};
use serde_json::Value;

/// Far more than a pin has.
const MAX_PIN: u64 = 64 * 1024;

/// The profile that counts in a folder, or in a session.
#[derive(Clone)]
pub(super) struct Profile {
    /// One the session made for itself can have none.
    pub name: Option<String>,
    routing: Routing,
    /// The roles it says something about that can't be read.
    unread: Vec<String>,
    /// The file it is in; none of a session's.
    store: Option<PathBuf>,
}

impl Profile {
    /// A session's own: `{"name":...,"agents":{ROLE: entry}}`, each entry as in
    /// the files. None when it is something else.
    pub fn of_session(given: &Value) -> Option<Self> {
        let agents = &given["agents"];
        let routing = normalize_routing(agents)?;
        let roles = agents.as_object()?.keys();
        let unread = roles.filter(|role| !routing.contains(role));
        Some(Self {
            unread: unread.cloned().collect(),
            name: given["name"].as_str().map(Into::into),
            routing,
            store: None,
        })
    }

    /// What it says about `role`. The session itself has a name in it that
    /// isn't a role's.
    pub fn of(&self, role: &str) -> Result<Option<&RouteEntry>, String> {
        if self.unread.iter().any(|name| name == role) {
            let name = match &self.name {
                Some(name) => format!("{name:?}"),
                None => "the session's".into(),
            };
            let store = self.store.as_ref();
            let store = store.map(|store| format!(" in {}", store.display()));
            let store = store.unwrap_or_default();
            return Err(format!(
                "what {name} says about {role:?}{store} can't be read"
            ));
        }
        let mut roles = self.routing.roles();
        Ok(roles.find(|(name, _)| name == role).map(|(_, entry)| entry))
    }
}

/// The one that counts in `cwd`: the clone's pin, what the repository
/// declares, or the user's active one; none when the user has no profiles.
/// The repository's counts without trust, as in Gentle Shell: it only names
/// one of the user's own, and none says what a role may do.
///
/// An error when a file that would decide can't be read.
pub(super) fn active(cwd: &Path, config: &Path) -> Result<Option<Profile>, String> {
    let store = config.join("profiles.json");
    let text = match std::fs::read_to_string(&store) {
        Ok(text) => text,
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(format!("{} can't be read: {error}", store.display())),
    };
    let Some((mut file, drops)) = parse_profiles(&text) else {
        return Err(format!(
            "{} can't be read: it is damaged, or of a newer version",
            store.display()
        ));
    };
    let pins = pins(cwd)?;
    let Some((_, name)) = inherited_profile(Some(&pins), &file, &drops)
        .map_err(|error| format!("{error} (the profiles are in {})", store.display()))?
    else {
        return Ok(None);
    };
    let at = file.profiles.iter().position(|(known, _)| *known == name);
    let Some(at) = at else { return Ok(None) };
    let (_, routing) = file.profiles.swap_remove(at);
    let unread = drops.agents.into_iter().filter(|(of, _)| *of == name);
    Ok(Some(Profile {
        unread: unread.map(|(_, role)| role).collect(),
        name: Some(name),
        routing,
        store: Some(store),
    }))
}

fn pins(cwd: &Path) -> Result<PinStatus, String> {
    let (root, common) = match (git(cwd, "--show-toplevel"), git(cwd, "--git-common-dir")) {
        (Some(root), Some(common)) => (root, Some(common)),
        // The clone may have a pin.
        _ if cwd.ancestors().any(|dir| dir.join(".git").exists()) => {
            return Err(format!("git can't tell about {}", cwd.display()));
        }
        // Only what the folder itself declares.
        _ => (cwd.into(), None),
    };
    let repo_path = root.join(".pi").join("gentle-ai").join("profile.json");
    let local_path = common.map(|common| common.join("gentle-ai").join("profile-pin.json"));
    Ok(PinStatus {
        local: local_path.as_deref().map_or(PinRead::Missing, read_pin),
        repo: read_pin(&repo_path),
        local_path: local_path.unwrap_or_default(),
        repo_path,
    })
}

/// A project may be anyone's, and its file a link to a device that never ends.
fn read_pin(file: &Path) -> PinRead {
    match std::fs::metadata(file) {
        Err(error) if error.kind() == ErrorKind::NotFound => return PinRead::Missing,
        Ok(found) if found.is_file() && found.len() <= MAX_PIN => {}
        _ => return PinRead::Invalid,
    }
    let mut text = String::new();
    let read =
        std::fs::File::open(file).and_then(|file| file.take(MAX_PIN).read_to_string(&mut text));
    let name = read.ok().and_then(|_| parse_pin(&text));
    name.map_or(PinRead::Invalid, PinRead::Valid)
}

/// One of the folders of the repository `cwd` is in.
fn git(cwd: &Path, which: &str) -> Option<PathBuf> {
    let mut git = crate::command("git");
    // Ours must not lead it to another repository.
    for (name, _) in std::env::vars_os() {
        if name.to_string_lossy().to_uppercase().starts_with("GIT_") {
            git.env_remove(name);
        }
    }
    git.args(["--no-optional-locks", "rev-parse", which])
        .current_dir(cwd)
        .stdin(Stdio::null())
        .stderr(Stdio::null());
    let (true, path) = crate::output_within(&mut git, Duration::from_secs(5))? else {
        return None;
    };
    // From `cwd`, when it isn't whole: only git 2.31 can be asked for that.
    dunce::canonicalize(cwd.join(path.trim_end_matches(['\n', '\r']))).ok()
}
