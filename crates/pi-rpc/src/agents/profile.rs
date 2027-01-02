//! The user's profile, which says the model and effort of each role: Gentle
//! Shell's own files (gentle-pi `lib/agent-profiles.ts` and
//! `lib/agent-profile-pin.ts`), only read; or what a Gentle Shell session says
//! its own is.
//!
//! A session keeps the one it began with, or the one the user chose in it, as
//! an entry of its conversation (gentle-pi `lib/session-profile-persistence.ts`),
//! so whatever goes on with that has the same.

use std::io::{ErrorKind, Read as _};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use gentle_core::profiles::{
    Drops, ORCHESTRATOR, PinRead, PinStatus, ProfilesFile, RouteEntry, Routing, inherited_profile,
    is_valid_profile_name, normalize_routing, parse_model_ref, parse_pin, parse_profiles,
};
use serde_json::{Value, json};

use super::trust;

/// Far more than a pin has.
const MAX_PIN: u64 = 64 * 1024;

/// The entry of a conversation that says its profile.
pub(super) const RECORD: &str = "gentle-pi.session-profile/v1";
/// It, in any version.
const RECORDS: &str = "gentle-pi.session-profile/";
/// Whose it is when the user chose it in the session.
pub(super) const CHOSEN: &str = "user";

/// The profile that counts in a folder, or in a session.
#[derive(Clone)]
pub(super) struct Profile {
    /// One the session made for itself can have none.
    pub name: Option<String>,
    /// What says so: [`CHOSEN`], or the layer (`local`, `repo`, `global`) it
    /// comes from. None when that isn't told.
    pub origin: Option<&'static str>,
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
            origin: None,
            routing,
            store: None,
        })
    }

    /// Of a session that began when there was none.
    pub fn none() -> Self {
        Self {
            name: None,
            origin: None,
            routing: Routing::default(),
            unread: Vec::new(),
            store: None,
        }
    }

    /// The provider and id of the model for the session itself, and its effort.
    pub fn orchestrator(&self) -> Option<((String, String), Option<String>)> {
        let own = self.routing.orchestrator()?;
        let model = own.model.as_deref().and_then(parse_model_ref)?;
        Some((model, own.thinking.clone()))
    }

    /// The entry that keeps it in a conversation, after the one of `before`.
    pub fn record(&self, before: Option<&(String, Value)>) -> Value {
        let (Some(name), Some(origin)) = (&self.name, self.origin) else {
            return json!({"kind": "clear", "startup": "none"});
        };
        let mut record = json!({"kind": "bind", "origin": origin, "name": name,
            "modelProfiles": self.routing.to_json()});
        // Their names alone; Gentle Shell passes over it.
        if !self.unread.is_empty() {
            record["unread"] = json!(self.unread);
        }
        if origin == CHOSEN
            && let Some((_, before)) = before
        {
            // What it began with, which Gentle Shell can go back to.
            let began = match before["origin"].as_str() {
                Some(CHOSEN) | None => before["startup"].clone(),
                Some(origin) => {
                    let mut began = json!({"origin": origin, "name": before["name"],
                        "modelProfiles": before["modelProfiles"]});
                    if !before["unread"].is_null() {
                        began["unread"] = before["unread"].clone();
                    }
                    began
                }
            };
            if !began.is_null() {
                record["startup"] = began;
            }
        }
        record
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

/// The kind and data of `entry`, when it says the profile of a conversation.
pub(super) fn record_of(entry: &Value) -> Option<(String, Value)> {
    let kind = entry["customType"].as_str()?;
    let is = entry["type"] == "custom" && kind.starts_with(RECORDS);
    is.then(|| (kind.into(), entry["data"].clone()))
}

/// The profile in `record`, the last of a conversation; none when it says
/// nothing. An error when it can't be read: never as if there were none.
pub(super) fn recorded(record: &(String, Value)) -> Result<Option<Profile>, String> {
    let (kind, data) = record;
    let origins = [CHOSEN, "local", "repo", "global"];
    let known = |origin: &&str| data["origin"] == **origin;
    match data["kind"].as_str().filter(|_| kind == RECORD) {
        Some("clear") => Some((data["startup"] == "none").then(Profile::none)),
        Some("bind") if data["name"].as_str().is_some_and(is_valid_profile_name) => {
            let given = json!({"name": data["name"], "agents": data["modelProfiles"]});
            let origin = origins.into_iter().find(known);
            let profile = origin.and_then(|_| Profile::of_session(&given));
            profile.map(|mut profile| {
                let unread = data["unread"].as_array().into_iter().flatten();
                let unread = unread.filter_map(|role| role.as_str().map(String::from));
                profile.unread.extend(unread);
                Some(Profile { origin, ..profile })
            })
        }
        _ => None,
    }
    .ok_or_else(|| "what the conversation says of this session's profile can't be read".to_string())
}

/// Whether the session of `record`, the last of its conversation, is on another
/// profile than the one it began with. One that can't be read may be.
pub(super) fn is_chosen(record: &(String, Value)) -> bool {
    match recorded(record) {
        Ok(own) => own.is_some_and(|own| own.origin == Some(CHOSEN)),
        Err(_) => true,
    }
}

/// The profile that the session of `record` began with, before the user chose
/// another; None when that isn't known. What the repository declared is only
/// where the folder is `trusted`: Gentle Shell takes it without that.
pub(super) fn began(record: &(String, Value), trusted: bool) -> Option<Profile> {
    recorded(record).ok()??;
    let mut startup = record.1["startup"].clone();
    if startup == "none" {
        return Some(Profile::none());
    }
    if startup["origin"] == CHOSEN || startup["origin"] == "repo" && !trusted {
        return None;
    }
    startup
        .as_object_mut()?
        .insert("kind".into(), json!("bind"));
    recorded(&(RECORD.into(), startup)).ok()?
}

/// The model that begins a new session in `cwd`, by its profile: its provider
/// and id. `sessions` is where the conversations of Claude and Antigravity go.
pub fn starting_model(cwd: &Path, sessions: &Path) -> Result<Option<(String, String)>, String> {
    let config = crate::resolve_homes().config;
    let profile = active(cwd, &config, trust::is_trusted(cwd, sessions))?;
    let Some(profile) = profile else {
        return Ok(None);
    };
    // An error when it can't be read.
    profile.of(ORCHESTRATOR)?;
    let named = profile.routing.orchestrator();
    let named = named.and_then(|own| own.model.as_ref());
    match (profile.orchestrator(), named) {
        (Some((model, _)), _) => Ok(Some(model)),
        (None, Some(named)) => Err(format!(
            "the model of its orchestrator, {named:?}, doesn't say its provider and its id"
        )),
        (None, None) => Ok(None),
    }
}

/// The one that counts in `cwd`: the clone's pin, what the repository
/// declares, or the user's active one; none when the user has no profiles.
/// All they do is name one of the user's own. Still, it says which programs
/// run: what the repository declares, which can be anyone's, counts only where
/// the folder is `trusted`. (Gentle Shell takes it without that.)
///
/// An error when a file that would decide can't be read.
pub(super) fn active(cwd: &Path, config: &Path, trusted: bool) -> Result<Option<Profile>, String> {
    let Some((mut file, drops, store)) = load(config)? else {
        return Ok(None);
    };
    let pins = pins(cwd, trusted)?;
    let Some((origin, name)) = inherited_profile(Some(&pins), &file, &drops)
        .map_err(|error| format!("{error} (the profiles are in {})", store.display()))?
    else {
        return Ok(None);
    };
    Ok(take(&mut file, drops, store, &name, origin))
}

/// The user's profile `name`, chosen for a session.
pub(super) fn named(name: &str, config: &Path) -> Result<Option<Profile>, String> {
    let Some((mut file, drops, store)) = load(config)? else {
        return Ok(None);
    };
    Ok(take(&mut file, drops, store, name, CHOSEN))
}

/// The user's profiles, when they can be read.
pub(super) fn file(config: &Path) -> Option<ProfilesFile> {
    load(config).ok()?.map(|(file, ..)| file)
}

fn load(config: &Path) -> Result<Option<(ProfilesFile, Drops, PathBuf)>, String> {
    let store = config.join("profiles.json");
    let text = match std::fs::read_to_string(&store) {
        Ok(text) => text,
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(format!("{} can't be read: {error}", store.display())),
    };
    match parse_profiles(&text) {
        Some((file, drops)) => Ok(Some((file, drops, store))),
        None => Err(format!(
            "{} can't be read: it is damaged, or of a newer version",
            store.display()
        )),
    }
}

fn take(
    file: &mut ProfilesFile,
    drops: Drops,
    store: PathBuf,
    name: &str,
    origin: &'static str,
) -> Option<Profile> {
    let at = file.profiles.iter().position(|(known, _)| known == name)?;
    let (name, routing) = file.profiles.swap_remove(at);
    let unread = drops.agents.into_iter().filter(|(of, _)| *of == name);
    Some(Profile {
        unread: unread.map(|(_, role)| role).collect(),
        name: Some(name),
        origin: Some(origin),
        routing,
        store: Some(store),
    })
}

fn pins(cwd: &Path, trusted: bool) -> Result<PinStatus, String> {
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
        repo: if trusted {
            read_pin(&repo_path)
        } else {
            PinRead::Missing
        },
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
