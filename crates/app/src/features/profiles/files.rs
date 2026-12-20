//! File effects: atomic writes, reading `profiles.json`, the saved and
//! materialized routing, Pi's `settings.json`, following a renamed profile in
//! `profile-fallbacks.json`, and the screen's initial load. Over Desktop RPC
//! the same store documents arrive as config states instead: the screen's
//! load and its store writes are built from those here, without a path.

use std::collections::HashMap;
use std::fs;
use std::io::{self, Write as _};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use gentle_core::profiles::{
    AccountsProblem, AgentEntry, CLAUDE_ACCOUNTS_FILE, ClaudeAccounts, Drops, OrchestratorMode,
    PinStatus, ProfilesFile, RouteEntry, Routing, assignment_names, bootstrap_profiles,
    create_profile, delete_profile, duplicate_profile, entry_from_model_profile, is_review_role,
    is_thinking_level, normalize_entry, normalize_routing, parse_claude_accounts, parse_profiles,
    pretty, read_frontmatter_routing, rename_profile, reported_assignment_names,
    serialize_profiles, set_controlled_engineering, set_orchestrator_mode, update_profile,
    without_key,
};
use pi_rpc::desktop_rpc::{
    AgentDefinitions, ConfigState, ConfigStatus, ConfigStore, ConfigWrite, DefaultOrchestrator,
    ProfileFallbacksData, ProfilesData,
};
use serde_json::{Map, Value};

use super::env::{Env, Remote, discover_agents, uncovered_agents};
use super::pins::{read_pin_status, rpc_pin_status};

const FALLBACKS_KIND: &str = "gentle-pi.profile_model_fallbacks";

// ---------------------------------------------------------------------------
// Atomic file writes
// ---------------------------------------------------------------------------

static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

pub(super) fn unique_token() -> String {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    format!(
        "{}-{nanos:x}-{}",
        std::process::id(),
        TEMP_COUNTER.fetch_add(1, Ordering::Relaxed)
    )
}

/// `writeJsonFileAtomicallySync`: identical bytes are skipped; otherwise a
/// sibling temp file is renamed over the destination (through a symlink to its
/// target, keeping existing permissions) and removed on every failure path.
pub fn write_atomic(path: &Path, text: &str) -> io::Result<()> {
    if fs::read_to_string(path).is_ok_and(|current| current == text) {
        return Ok(());
    }
    let target = match fs::symlink_metadata(path) {
        Ok(meta) if meta.file_type().is_symlink() => dunce::canonicalize(path)?,
        _ => path.to_path_buf(),
    };
    let dir = target
        .parent()
        .filter(|d| !d.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    fs::create_dir_all(dir)?;
    let file_name = target
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let temp = dir.join(format!(".{file_name}.{}.tmp", unique_token()));
    let result = (|| {
        let mut options = fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt as _;
            options.mode(0o600);
        }
        let mut file = options.open(&temp)?;
        file.write_all(text.as_bytes())?;
        file.sync_all()?;
        drop(file);
        if let Ok(meta) = fs::metadata(&target) {
            fs::set_permissions(&temp, meta.permissions())?;
        }
        fs::rename(&temp, &target)
    })();
    if result.is_err() {
        let _ = fs::remove_file(&temp);
    }
    result
}

pub(super) fn read_optional(path: &Path) -> io::Result<Option<String>> {
    match fs::read_to_string(path) {
        Ok(text) => Ok(Some(text)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

/// A missing file restores by removal.
pub(super) fn restore_bytes(path: &Path, previous: Option<&str>) -> io::Result<()> {
    match previous {
        Some(text) => write_atomic(path, text),
        None => match fs::remove_file(path) {
            Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
            _ => Ok(()),
        },
    }
}

#[derive(Debug)]
pub enum StoreRead {
    Missing,
    Invalid,
    Valid(ProfilesFile, Box<Drops>),
}

pub fn read_store(path: &Path) -> StoreRead {
    match fs::read_to_string(path) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => StoreRead::Missing,
        Err(_) => StoreRead::Invalid,
        Ok(text) => match parse_profiles(&text) {
            Some((file, drops)) => StoreRead::Valid(file, Box::new(drops)),
            None => StoreRead::Invalid,
        },
    }
}

/// One profile-level mutation made by the Profiles screen, so direct-file
/// writes can re-read `profiles.json` right before writing and apply only this
/// change instead of overwriting unrelated profiles saved from the terminal.
#[derive(Clone, Debug)]
pub enum ProfileEdit {
    Save {
        name: String,
        config: Routing,
        mode: OrchestratorMode,
        controlled: bool,
    },
    Create {
        name: String,
        config: Routing,
    },
    Duplicate {
        from: String,
        to: String,
    },
    Rename {
        from: String,
        to: String,
    },
    Delete {
        name: String,
    },
    Import {
        name: String,
        config: Routing,
    },
}

/// Outcome of a direct-file profile update that could not write.
#[derive(Debug)]
pub enum DiskWriteError {
    /// The profile this edit acts on changed on disk since the screen read it;
    /// nothing was overwritten and `latest` holds the current file from disk.
    Conflict { latest: Box<ProfilesFile> },
    /// Validation or I/O failure; nothing was overwritten.
    Failed(String),
}

/// Apply one [`ProfileEdit`] to `file` in memory.
pub fn apply_profile_edit(file: &ProfilesFile, edit: &ProfileEdit) -> Result<ProfilesFile, String> {
    match edit {
        ProfileEdit::Save {
            name,
            config,
            mode,
            controlled,
        } => {
            let next = if file.has(name) {
                update_profile(file, name, config.clone())?
            } else {
                create_profile(file, name, config.clone())?
            };
            let next = set_orchestrator_mode(&next, name, *mode)?;
            set_controlled_engineering(&next, name, *controlled)
        }
        ProfileEdit::Create { name, config } => create_profile(file, name, config.clone()),
        ProfileEdit::Duplicate { from, to } => duplicate_profile(file, from, to),
        ProfileEdit::Rename { from, to } => rename_profile(file, from, to),
        ProfileEdit::Delete { name } => delete_profile(file, name),
        ProfileEdit::Import { name, config } => {
            if file.has(name) {
                update_profile(file, name, config.clone())
            } else {
                create_profile(file, name, config.clone())
            }
        }
    }
}

fn profile_snapshot(file: &ProfilesFile, name: &str) -> Option<(Routing, OrchestratorMode, bool)> {
    let routing = file
        .get(name)
        .map(|r| normalize_routing(&r.to_json()).unwrap_or_default())?;
    Some((
        routing,
        file.orchestrator_mode(name),
        file.controlled_engineering(name),
    ))
}

/// Whether any profile this edit touches changed on disk since `base` was
/// loaded (content, existence, or—for `Delete`—becoming the active profile).
fn has_edit_conflict(base: &ProfilesFile, disk: &ProfilesFile, edit: &ProfileEdit) -> bool {
    let changed = |name: &str| profile_snapshot(base, name) != profile_snapshot(disk, name);
    match edit {
        ProfileEdit::Save { name, .. }
        | ProfileEdit::Create { name, .. }
        | ProfileEdit::Import { name, .. } => changed(name),
        ProfileEdit::Duplicate { from, to } | ProfileEdit::Rename { from, to } => {
            changed(from) || changed(to)
        }
        ProfileEdit::Delete { name } => {
            changed(name)
                || (base.active.as_deref() == Some(name.as_str()))
                    != (disk.active.as_deref() == Some(name.as_str()))
        }
    }
}

/// Re-read `profiles.json`, reject the write when any profile this edit acts
/// on changed on disk since `base` was loaded, otherwise apply only `edit` on
/// top of the fresh store and write it atomically. Unrelated profiles edited
/// in another session (such as `gentle-shell` in a terminal) are preserved.
pub fn update_profiles_on_disk(
    path: &Path,
    base: &ProfilesFile,
    edit: &ProfileEdit,
) -> Result<ProfilesFile, DiskWriteError> {
    let current = match read_store(path) {
        StoreRead::Valid(file, _) => {
            if has_edit_conflict(base, &file, edit) {
                return Err(DiskWriteError::Conflict {
                    latest: Box::new(file),
                });
            }
            file
        }
        StoreRead::Missing => base.clone(),
        StoreRead::Invalid => {
            return Err(DiskWriteError::Failed(format!(
                "{} is invalid JSON or not a profiles file",
                path.display()
            )));
        }
    };
    let next = apply_profile_edit(&current, edit).map_err(DiskWriteError::Failed)?;
    let text = serialize_profiles(&next);
    write_atomic(path, &text).map_err(|e| DiskWriteError::Failed(e.to_string()))?;
    Ok(next)
}

/// Gentle Shell's `claude-profile-accounts.json` in `agent`, `None` when
/// there is none. Read only (Gentle Shell owns it); the tokens in it never
/// leave the parser.
pub(crate) fn read_claude_accounts(
    agent: &Path,
) -> Option<Result<ClaudeAccounts, AccountsProblem>> {
    match fs::read_to_string(agent.join(CLAUDE_ACCOUNTS_FILE)) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => None,
        Err(_) => Some(Err(AccountsProblem::Unreadable)),
        Ok(text) => Some(parse_claude_accounts(&text)),
    }
}

pub(super) enum RoutingRead {
    Missing,
    Invalid,
    Valid(Routing),
}

/// `readModelConfigFile`: entries normalized, keys taken as written.
fn read_routing_file(path: &Path) -> RoutingRead {
    let text = match fs::read_to_string(path) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return RoutingRead::Missing,
        Err(_) => return RoutingRead::Invalid,
        Ok(text) => text,
    };
    match serde_json::from_str::<Value>(&text) {
        Ok(Value::Object(map)) => RoutingRead::Valid(routing_from_map(&map)),
        _ => RoutingRead::Invalid,
    }
}

/// A `models.json` object as routing: entries normalized, keys as written.
fn routing_from_map(map: &Map<String, Value>) -> Routing {
    Routing(
        map.iter()
            .filter_map(|(k, v)| normalize_entry(v).map(|e| (k.clone(), e)))
            .collect(),
    )
}

/// `readSavedModelConfig`: global `models.json`, else the legacy project file
/// (an unreadable legacy file counts as empty).
pub(super) fn read_saved_routing(env: &Env) -> RoutingRead {
    match read_routing_file(&env.models_path()) {
        RoutingRead::Missing => {
            let legacy = env.cwd.join(".pi").join("gentle-ai").join("models.json");
            match read_routing_file(&legacy) {
                RoutingRead::Invalid => RoutingRead::Valid(Routing::default()),
                other => other,
            }
        }
        other => other,
    }
}

fn read_model_profiles(path: &Path) -> Map<String, Value> {
    fs::read_to_string(path)
        .ok()
        .and_then(|t| serde_json::from_str::<Value>(&t).ok())
        .and_then(|v| v.get("model_profiles").and_then(Value::as_object).cloned())
        .unwrap_or_default()
}

/// `readMaterializedRoutingEntry`: `subagents.json` first, frontmatter for
/// whatever field it leaves unset.
fn read_materialized(
    env: &Env,
    agent: &AgentEntry,
    cache: &mut HashMap<PathBuf, Map<String, Value>>,
) -> Option<RouteEntry> {
    let path = env.subagents_path(agent.source);
    let profiles = cache
        .entry(path.clone())
        .or_insert_with(|| read_model_profiles(&path));
    let from_profile = profiles.get(&agent.name).and_then(entry_from_model_profile);
    let from_file = fs::read_to_string(&agent.path)
        .ok()
        .and_then(|c| read_frontmatter_routing(&c));
    match (from_profile, from_file) {
        (Some(p), Some(f)) => Some(RouteEntry {
            model: p.model.or(f.model),
            thinking: p.thinking.or(f.thinking),
            tier: None,
        }),
        (p, f) => p.or(f),
    }
}

/// `readGlobalEffectiveModelConfigFrom`: the saved routing, plus the
/// materialized route of every discoverable agent it is silent about.
pub(super) fn global_effective(env: &Env, agents: &[AgentEntry], base: Routing) -> Routing {
    let mut effective = base;
    let mut cache = HashMap::new();
    for agent in agents {
        if is_review_role(&agent.name) || effective.contains(&agent.name) {
            continue;
        }
        if let Some(entry) = read_materialized(env, agent, &mut cache) {
            effective.set(&agent.name, entry);
        }
    }
    effective
}

/// The seed for a missing store (`loadProfilesStore`). No pin can win while
/// the store is missing, so the global effective routing is what's in effect.
pub fn seed_profiles(env: &Env, agents: &[AgentEntry]) -> ProfilesFile {
    let saved = match read_saved_routing(env) {
        RoutingRead::Valid(routing) => routing,
        _ => Routing::default(),
    };
    bootstrap_profiles(&global_effective(env, agents, saved))
}

/// `readOrchestratorSettings`, entry only.
pub(super) fn read_orchestrator_settings(path: &Path) -> Option<RouteEntry> {
    let value: Value = serde_json::from_str(&fs::read_to_string(path).ok()?).ok()?;
    let provider = value
        .get("defaultProvider")?
        .as_str()
        .filter(|s| !s.is_empty())?;
    let model = value
        .get("defaultModel")?
        .as_str()
        .filter(|s| !s.is_empty())?;
    let thinking = value
        .get("defaultThinkingLevel")
        .and_then(Value::as_str)
        .filter(|t| is_thinking_level(t));
    Some(RouteEntry {
        model: Some(format!("{provider}/{model}")),
        thinking: thinking.map(str::to_string),
        tier: None,
    })
}

/// `readOrchestratorSettings` as Gentle Shell reports it
/// (`list_agent_definitions`): the same entry [`read_orchestrator_settings`]
/// reads from the file, only when Pi names a default.
pub(super) fn orchestrator_route(orchestrator: &DefaultOrchestrator) -> Option<RouteEntry> {
    let (model, thinking) = orchestrator.route()?;
    Some(RouteEntry {
        model: Some(model.to_string()),
        thinking: thinking
            .filter(|t| is_thinking_level(t))
            .map(str::to_string),
        tier: None,
    })
}

/// The screen's assignment names from what Gentle Shell reported. An answer
/// that says where each agent came from lists every root `/gentle:profiles`
/// does, so it is the whole list; an older Shell's (no `source`) is joined
/// with the agents of the roots its read does not cover, read from `env`
/// (none for another machine's Shell: those roots are not on this computer).
pub(super) fn reported_names(definitions: &AgentDefinitions, env: Option<&Env>) -> Vec<String> {
    let uncovered = match env {
        Some(env) if !definitions.lists_every_root() => uncovered_agents(env),
        _ => Vec::new(),
    };
    let reported: Vec<String> = definitions
        .agents
        .iter()
        .map(|agent| agent.name.clone())
        .collect();
    reported_assignment_names(&reported, &uncovered)
}

/// `followProfileRename` for `profile-fallbacks.json`; a broken file is left alone.
pub(super) fn follow_fallbacks(config_home: &Path, from: &str, to: Option<&str>) {
    let path = config_home.join("profile-fallbacks.json");
    let Some(root) = fs::read_to_string(&path)
        .ok()
        .and_then(|t| serde_json::from_str::<Value>(&t).ok())
    else {
        return;
    };
    if let Some(next) = followed_fallbacks(&root, from, to) {
        let _ = write_atomic(&path, &pretty(&next));
    }
}

/// The fallbacks document with `from`'s chains moved to `to` (or dropped
/// when `to` is `None`); `None` when it is not a fallbacks document or `from`
/// has no chains, so nothing needs writing.
pub(super) fn followed_fallbacks(root: &Value, from: &str, to: Option<&str>) -> Option<Value> {
    let mut root = root.as_object()?.clone();
    if root.get("kind").and_then(Value::as_str) != Some(FALLBACKS_KIND)
        || root.get("version").and_then(Value::as_f64) != Some(1.0)
    {
        return None;
    }
    let Some(Value::Object(profiles)) = root.remove("profiles") else {
        return None;
    };
    let chains = profiles.get(from).cloned()?;
    let mut profiles = without_key(profiles, from);
    if let Some(to) = to {
        profiles.insert(to.to_string(), chains);
    }
    root.insert("profiles".into(), Value::Object(profiles));
    Some(Value::Object(root))
}

/// The `profile_fallbacks` write that follows a rename or delete over
/// Desktop RPC, from the store as last read; `None` when nothing changes
/// (no chains for `from`, or the store is missing or invalid, which is left
/// alone like the file).
pub(super) fn fallbacks_write(
    state: &ConfigState,
    from: &str,
    to: Option<&str>,
) -> Option<Result<ConfigWrite, String>> {
    let next = followed_fallbacks(state.value.as_ref()?, from, to)?;
    Some(
        ProfileFallbacksData::new(next)
            .map(ConfigWrite::ProfileFallbacks)
            .map_err(|e| e.to_string()),
    )
}

/// The whole `profiles` store as one `set_config` write.
pub(super) fn profiles_write(file: &ProfilesFile) -> Result<ConfigWrite, String> {
    let value: Value =
        serde_json::from_str(&serialize_profiles(file)).map_err(|e| e.to_string())?;
    ProfilesData::new(value)
        .map(ConfigWrite::Profiles)
        .map_err(|e| e.to_string())
}

// ---------------------------------------------------------------------------
// Loading the screen
// ---------------------------------------------------------------------------

#[derive(Debug)]
pub(super) struct Loaded {
    pub(super) file: ProfilesFile,
    pub(super) names: Vec<String>,
    pub(super) pin: Option<PinStatus>,
    pub(super) notices: Vec<String>,
    pub(super) pi_default: Option<RouteEntry>,
    pub(super) status: Option<String>,
}

pub(super) fn load_screen(env: &Env) -> Result<Loaded, String> {
    let path = env.profiles_path();
    let agents = discover_agents(env);
    let mut notices = Vec::new();
    let mut status = None;
    let file = match read_store(&path) {
        StoreRead::Invalid => {
            return Err(format!(
                "Cannot open agent profiles because {} is invalid JSON or not a profiles file. Fix or remove the file, then open Profiles again.",
                path.display()
            ));
        }
        StoreRead::Valid(file, drops) => {
            notices.extend(drops_notice(&drops, &path.display().to_string()));
            file
        }
        StoreRead::Missing => {
            let file = seed_profiles(env, &agents);
            write_atomic(&path, &serialize_profiles(&file))
                .map_err(|e| format!("Could not create {}: {e}", path.display()))?;
            status = Some(format!(
                "Seeded the \"current\" profile in {} from the routing currently in effect.",
                path.display()
            ));
            file
        }
    };
    let pin = read_pin_status(&env.cwd);
    let pi_default = read_orchestrator_settings(&env.settings_path());
    Ok(Loaded {
        file,
        names: assignment_names(&agents),
        pin,
        notices,
        status,
        pi_default,
    })
}

/// What normalization dropped while loading `origin`, said once.
fn drops_notice(drops: &Drops, origin: &str) -> Option<String> {
    let mut parts = Vec::new();
    if !drops.profiles.is_empty() {
        parts.push(format!("profiles: {}", drops.profiles.join(", ")));
    }
    if !drops.agents.is_empty() {
        let list: Vec<String> = drops
            .agents
            .iter()
            .map(|(p, a)| format!("{p}/{a}"))
            .collect();
        parts.push(format!("routing entries: {}", list.join(", ")));
    }
    if let Some(active) = &drops.active {
        parts.push(format!("active marker: {active}"));
    }
    if !drops.workflow.is_empty() {
        let list: Vec<String> = drops
            .workflow
            .iter()
            .map(|(p, mode)| format!("{p} ({mode})"))
            .collect();
        parts.push(format!("orchestrator modes: {}", list.join(", ")));
    }
    (!parts.is_empty()).then(|| {
        format!(
            "Dropped invalid entries while loading {origin} — {}.",
            parts.join("; ")
        )
    })
}

// ---------------------------------------------------------------------------
// Loading the screen over Desktop RPC
// ---------------------------------------------------------------------------

/// The screen's stores as Gentle Shell reported them.
#[derive(Debug)]
pub(super) enum RpcLoad {
    Ready {
        file: ProfilesFile,
        pin: Option<PinStatus>,
        notices: Vec<String>,
    },
    /// The `profiles` store does not exist yet: write this seed first, like
    /// the direct-file path creates `profiles.json`.
    Seed(ProfilesFile),
}

/// Build the screen from the stores last read. Only the `profiles` store is
/// required; the others add the pin and the read-only notes, or say why they
/// could not be read.
pub(super) fn rpc_load<K>(remote: &Remote<K>) -> Result<RpcLoad, String> {
    let Some(profiles) = remote.state(ConfigStore::Profiles) else {
        return Err(match remote.failure(ConfigStore::Profiles) {
            Some(failure) => format!("Cannot open agent profiles: {}", failure.message()),
            None => "Gentle Shell has not sent the profiles store yet.".to_string(),
        });
    };
    let file = match (profiles.status, profiles.value.as_ref()) {
        (ConfigStatus::Missing, _) => {
            let saved = remote
                .state(ConfigStore::Models)
                .and_then(|state| state.value.as_ref())
                .and_then(Value::as_object)
                .map(routing_from_map)
                .unwrap_or_default();
            return Ok(RpcLoad::Seed(bootstrap_profiles(&saved)));
        }
        (ConfigStatus::Ok, Some(value)) => parse_profiles(&value.to_string()),
        _ => None,
    };
    let Some((file, drops)) = file else {
        return Err(
            "Cannot open agent profiles because Gentle Shell reports its profiles store as invalid. Fix or remove profiles.json, then open Profiles again."
                .to_string(),
        );
    };
    let mut notices: Vec<String> = drops_notice(&drops, "the profiles store")
        .into_iter()
        .collect();
    let pin = match remote.state(ConfigStore::Pins) {
        Some(state) => {
            let (pin, notice) = rpc_pin_status(state);
            notices.extend(notice);
            pin
        }
        None => {
            if let Some(failure) = remote.failure(ConfigStore::Pins) {
                notices.push(format!(
                    "The repository pins could not be read: {}",
                    failure.message()
                ));
            }
            None
        }
    };
    if let Some(failure) = remote.failure(ConfigStore::ProfileFallbacks) {
        notices.push(format!(
            "The profile fallbacks could not be read, so a rename or delete leaves them as they are: {}",
            failure.message()
        ));
    }
    notices.extend(read_only_summary(remote));
    Ok(RpcLoad::Ready { file, pin, notices })
}

/// One line for the stores the screen shows but never writes, only when
/// one of them is invalid or unreadable: healthy stores need no warning.
fn read_only_summary<K>(remote: &Remote<K>) -> Option<String> {
    let count = |n: usize, one: &str| {
        if n == 1 {
            format!("1 {one}")
        } else {
            format!("{n} {one}s")
        }
    };
    let mut trouble = false;
    let mut describe = |store: ConfigStore, ok: &dyn Fn(&Value) -> String| -> Option<String> {
        if let Some(state) = remote.state(store) {
            let broken: Vec<String> = state
                .layers
                .iter()
                .filter(|layer| layer.status == ConfigStatus::Invalid)
                .map(|layer| format!("{} layer invalid", layer.source))
                .collect();
            let base = match (state.status, state.value.as_ref()) {
                (ConfigStatus::Ok, Some(value)) => ok(value),
                (ConfigStatus::Missing, _) => "none".to_string(),
                _ => {
                    trouble = true;
                    "invalid".to_string()
                }
            };
            Some(if broken.is_empty() {
                base
            } else {
                trouble = true;
                format!("{base} ({})", broken.join(", "))
            })
        } else {
            remote.failure(store).map(|failure| {
                trouble = true;
                format!("unreadable ({})", failure.message())
            })
        }
    };
    let parts: Vec<String> = [
        describe(ConfigStore::Models, &|value| {
            count(value.as_object().map_or(0, Map::len), "saved agent route")
        })
        .map(|text| format!("global routing: {text}")),
        describe(ConfigStore::Subagents, &|_| "present".to_string())
            .map(|text| format!("subagent settings: {text}")),
        describe(ConfigStore::ManagedAssets, &|value| {
            count(
                value
                    .get("assets")
                    .and_then(Value::as_object)
                    .map_or(0, Map::len),
                "installer-managed file",
            )
        })
        .map(|text| format!("managed assets: {text}")),
    ]
    .into_iter()
    .flatten()
    .collect();
    (trouble && !parts.is_empty()).then(|| {
        format!(
            "Shown read-only from Gentle Shell — {}. Make default rewrites the routing.",
            parts.join(" · ")
        )
    })
}

/// Start Make default on the RPC path: the `profiles` file it rewrites
/// directly is built from the store as last read, and only once no store
/// write is open and no read of the store is open or owed, so it can never be
/// older than a write that landed. On success every store write is held until
/// the job releases it, so none can land while it writes the files.
pub(super) fn files_job_start<K>(remote: &mut Remote<K>) -> Result<ProfilesFile, String> {
    if remote.held() {
        return Err("Make default is already running; wait for it to finish.".to_string());
    }
    if remote.applying() {
        return Err("Gentle Shell is still applying a profile; wait for it to finish.".to_string());
    }
    if remote.writing() {
        return Err(
            "A profile change is still being saved; Make default again once it lands.".to_string(),
        );
    }
    if !remote.settled(ConfigStore::Profiles) {
        return Err(
            "The profiles store is still being read; Make default again in a moment.".to_string(),
        );
    }
    match rpc_load(remote)? {
        RpcLoad::Ready { file, .. } => {
            remote.hold();
            Ok(file)
        }
        RpcLoad::Seed(_) => Err(
            "The profiles store does not exist yet; open Profiles again to create it.".to_string(),
        ),
    }
}
