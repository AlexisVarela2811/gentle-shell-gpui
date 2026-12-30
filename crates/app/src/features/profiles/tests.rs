//! File effects end to end, in a scratch directory: the store, seeding,
//! settings, Make default, managed agent files and pins.

use std::fs;
use std::path::PathBuf;

use gentle_core::profiles::{
    AccountsProblem, AgentSource, Drops, OrchestratorMode, PinRead, PinStatus, RouteEntry, Routing,
    assignment_names, assignment_names_of, bootstrap_profiles, create_profile, delete_profile,
    evaluate_pin, is_review_role, parse_claude_accounts, parse_profiles, serialize_profiles,
    set_controlled_engineering, set_orchestrator_mode, update_frontmatter_routing, update_profile,
};
use pi_rpc::desktop_rpc::{
    AgentDefinitions, ApplyProfileOutcome, ApplyProfileResult, ConfigErrorCode, ConfigLayer,
    ConfigLayerSource, ConfigScope, ConfigState, ConfigStatus, ConfigStore, ConfigWrite,
    ConfigWriteTarget, ConfigWriteTargetState, DefaultOrchestrator, PinSource,
    ProfileApplyErrorCode, ProfileApplyMode, ProfileConfirmation, ProfileNote, ProfileNoteLevel,
    SetConfigResult,
};
use serde_json::{Value, json};

use super::actions::{export_folder, missing_sign_in, notes_besides};
use super::apply::{
    MakeDefaultOutcome, SettingsWrite, apply_orchestrator_settings, make_default,
    plan_make_default, restore_active_marker, sha256_hex, update_managed_ownership,
};
use super::env::{
    ApplyAnswer, ConfigChange, ConfigFailure, ConfigOutcome, ConfigPort, ConfigTicket, Env, Landed,
    ProfileApply, Remote, SCREEN_STORES, discover_agents, uncovered_agents,
};
use super::files::{
    DiskWriteError, ProfileEdit, RpcLoad, StoreRead, fallbacks_write, files_job_start,
    follow_fallbacks, followed_fallbacks, load_screen, orchestrator_route, profiles_write,
    read_claude_accounts, read_store, reported_names, rpc_load, seed_profiles, unique_token,
    update_profiles_on_disk, write_atomic,
};
use super::pins::{
    local_pin_write, pin_status_at, renamed_pin_write, repo_pin_write, rpc_pin_status, write_pin,
};
use super::row::{AccountMark, AccountTone, row_marks};

struct Scratch(PathBuf);

impl Scratch {
    fn new(tag: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("gsg-profiles-{tag}-{}", unique_token()));
        fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }

    fn env(&self) -> Env {
        Env {
            cwd: self.0.join("project"),
            agent_home: self.0.join("agent"),
            config_home: self.0.join("config"),
            home: self.0.join("home"),
            package_root: None,
        }
    }

    fn write(&self, rel: &str, text: &str) -> PathBuf {
        let path = self.0.join(rel);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, text).unwrap();
        path
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn entry(model: Option<&str>, thinking: Option<&str>, tier: Option<&str>) -> RouteEntry {
    RouteEntry {
        model: model.map(str::to_string),
        thinking: thinking.map(str::to_string),
        tier: tier.map(str::to_string),
    }
}

#[test]
fn declared_but_not_winning_shows_the_declared_mark() {
    let marks = row_marks(true, false, false, false, None, "team");
    assert!(marks.declared, "the declared marker stays visible");
    assert!(!marks.pinned, "it is never presented as the winning pin");
}

#[test]
fn unconfigured_bound_account_yields_the_warning_state() {
    let accounts = parse_claude_accounts(
        r#"{"version":1,"accounts":{"work":"t"},"bindings":{"missing-profile":"gone"}}"#,
    )
    .unwrap();
    let marks = row_marks(
        false,
        false,
        false,
        false,
        Some(&accounts),
        "missing-profile",
    );
    assert_eq!(
        marks.account,
        Some(AccountMark {
            name: "gone".into(),
            tone: AccountTone::Warning,
        })
    );
    let mark = marks.account.unwrap();
    assert_eq!(
        mark.description("Claude: {}", "not configured"),
        "Claude: gone (not configured)"
    );
}

#[test]
fn configured_bound_account_yields_the_muted_state() {
    let accounts = parse_claude_accounts(
        r#"{"version":1,"accounts":{"work":"t"},"bindings":{"work-profile":"work"}}"#,
    )
    .unwrap();
    let marks = row_marks(false, false, false, false, Some(&accounts), "work-profile");
    assert_eq!(
        marks.account,
        Some(AccountMark {
            name: "work".into(),
            tone: AccountTone::Muted,
        })
    );
    assert_eq!(
        marks
            .account
            .unwrap()
            .description("Claude: {}", "not configured"),
        "Claude: work"
    );
}

#[test]
fn a_winning_pin_does_not_gain_a_declared_mark() {
    let marks = row_marks(true, true, false, false, None, "team");
    assert!(marks.pinned);
    assert!(!marks.declared, "only the winner is marked");
}

#[test]
fn claude_accounts_read_names_only_and_nothing_without_the_file() {
    let scratch = Scratch::new("claude-accounts");
    let agent = scratch.0.join("agent");
    assert_eq!(read_claude_accounts(&agent), None, "no file, nothing shown");

    let text = r#"{"version":1,"accounts":{"work":"sk-ant-SECRET"},"bindings":{"p-work":"work"}}"#;
    scratch.write("agent/claude-profile-accounts.json", text);
    let accounts = read_claude_accounts(&agent).unwrap().unwrap();
    assert_eq!(accounts.account_for("p-work"), Some("work"));
    assert_eq!(accounts.names(), ["default", "work"]);

    scratch.write(
        "agent/claude-profile-accounts.json",
        r#"{"version":1,"accounts":{"work":"sk-ant-SECRET"}"#,
    );
    assert_eq!(
        read_claude_accounts(&agent),
        Some(Err(AccountsProblem::Malformed))
    );
}

#[test]
fn save_is_atomic_and_keeps_unknown_top_level_keys() {
    let scratch = Scratch::new("save");
    let path = scratch.write(
        "config/profiles.json",
        r#"{"kind":"gentle-pi.agent_model_profiles","version":1,"futureKey":{"a":1},"profiles":{"p":{"w":"a/b"}}}"#,
    );
    let StoreRead::Valid(file, _) = read_store(&path) else {
        panic!("store should parse")
    };
    let next = create_profile(
        &file,
        "q",
        Routing(vec![(
            "orchestrator".into(),
            entry(Some("x/y"), Some("max"), None),
        )]),
    )
    .unwrap();
    write_atomic(&path, &serialize_profiles(&next)).unwrap();
    let text = fs::read_to_string(&path).unwrap();
    assert!(text.ends_with("}\n"));
    let value: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(value["futureKey"], json!({"a": 1}));
    assert_eq!(value["profiles"]["p"]["w"], json!({"model": "a/b"}));
    assert_eq!(
        value["profiles"]["q"]["orchestrator"],
        json!({"model": "x/y", "thinking": "max"})
    );
    let keys: Vec<&String> = value.as_object().unwrap().keys().collect();
    assert_eq!(keys, ["kind", "version", "profiles", "futureKey"]);
    let leftovers: Vec<_> = fs::read_dir(path.parent().unwrap())
        .unwrap()
        .flatten()
        .filter(|e| e.file_name().to_string_lossy().ends_with(".tmp"))
        .collect();
    assert!(leftovers.is_empty());
    // Identical bytes are not rewritten.
    let before = fs::metadata(&path).unwrap().modified().unwrap();
    write_atomic(&path, &text).unwrap();
    assert_eq!(fs::metadata(&path).unwrap().modified().unwrap(), before);
}

#[test]
fn seeds_current_from_saved_and_materialized_routing() {
    let scratch = Scratch::new("seed");
    let env = scratch.env();
    scratch.write(
        "config/models.json",
        r#"{"gentle-ai-worker":{"model":"openai/gpt-6-sol","thinking":"high"}}"#,
    );
    scratch.write(
        "agent/agents/gentle-ai-explore.md",
        "---\nname: gentle-ai-explore\ndescription: d\nmodel: anthropic/haiku\nthinking: low\n---\nbody\n",
    );
    scratch.write(
        "agent/agents/gentle-ai-worker.md",
        "---\nname: gentle-ai-worker\nmodel: ignored/model\n---\n",
    );
    scratch.write("agent/agents/plain.md", "---\nname: plain\n---\n");
    scratch.write(
        "agent/subagents.json",
        r#"{"model_profiles":{"gentle-ai-explore":{"effort":"medium"}}}"#,
    );
    scratch.write(
        "project/.pi/agents/proj.md",
        "---\nname: \"proj\"\npackage: team\n---\n",
    );
    let agents = discover_agents(&env);
    let names = assignment_names(&agents);
    assert_eq!(&names[..2], ["review-refuter", "review-validator"]);
    assert!(names.contains(&"team.proj".to_string()));
    let file = seed_profiles(&env, &agents);
    assert_eq!(file.active.as_deref(), Some("current"));
    let current = file.get("current").unwrap();
    assert_eq!(
        current.get("gentle-ai-worker"),
        Some(&entry(Some("openai/gpt-6-sol"), Some("high"), None))
    );
    // subagents.json effort wins over frontmatter; model falls back to it.
    assert_eq!(
        current.get("gentle-ai-explore"),
        Some(&entry(Some("anthropic/haiku"), Some("medium"), None))
    );
    assert!(!current.contains("plain"));
    // Nothing routed: seeded but not active.
    let empty = Scratch::new("seed-empty");
    let env = empty.env();
    let file = seed_profiles(&env, &discover_agents(&env));
    assert_eq!(file.active, None);
    assert_eq!(file.get("current"), Some(&Routing::default()));
}

#[test]
fn make_default_settings_merge_keeps_other_keys() {
    let scratch = Scratch::new("settings");
    let path = scratch.write(
        "agent/settings.json",
        "{\n  \"theme\": \"dark\",\n  \"defaultModel\": \"old\",\n  \"defaultThinkingLevel\": \"low\",\n  \"packages\": [\"npm:x\"]\n}\n",
    );
    let written = apply_orchestrator_settings(
        &path,
        &entry(Some("openai/gpt-6-sol"), Some("high"), Some("fast")),
    )
    .unwrap();
    assert_eq!(written, SettingsWrite::Written);
    let value: Value = serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
    let keys: Vec<&String> = value.as_object().unwrap().keys().collect();
    assert_eq!(
        keys,
        [
            "theme",
            "defaultModel",
            "defaultThinkingLevel",
            "packages",
            "defaultProvider"
        ]
    );
    assert_eq!(value["defaultProvider"], "openai");
    assert_eq!(value["defaultModel"], "gpt-6-sol");
    assert_eq!(value["defaultThinkingLevel"], "high");
    assert_eq!(value["packages"], json!(["npm:x"]));
    assert_eq!(
        apply_orchestrator_settings(&path, &entry(Some("openai/gpt-6-sol"), Some("high"), None))
            .unwrap(),
        SettingsWrite::Unchanged
    );
    apply_orchestrator_settings(&path, &entry(Some("openai/gpt-6-sol"), None, None)).unwrap();
    let value: Value = serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
    assert!(value.get("defaultThinkingLevel").is_none());
    assert_eq!(
        apply_orchestrator_settings(&path, &entry(None, Some("high"), None)).unwrap(),
        SettingsWrite::Unchanged
    );
    assert!(apply_orchestrator_settings(&path, &entry(Some("no-provider"), None, None)).is_err());
    let broken = scratch.write("agent/broken.json", "{nope");
    assert!(apply_orchestrator_settings(&broken, &entry(Some("a/b"), None, None)).is_err());
    assert_eq!(fs::read_to_string(&broken).unwrap(), "{nope");
}

#[test]
fn make_default_writes_store_routing_agents_and_settings() {
    let scratch = Scratch::new("default");
    let env = scratch.env();
    fs::create_dir_all(&env.cwd).unwrap();
    let worker = scratch.write(
        "agent/agents/worker.md",
        "---\nname: worker\ndescription: w\nmodel: old/model\n---\nbody\n",
    );
    scratch.write(
        "agent/agents/other.md",
        "---\nname: other\nthinking: low\n---\n",
    );
    scratch.write(
        "agent/subagents.json",
        r#"{"keep":true,"model_profiles":{"other":{"effort":"low"}}}"#,
    );
    scratch.write("agent/settings.json", r#"{"theme":"x"}"#);
    let config = Routing(vec![
        (
            "orchestrator".into(),
            entry(Some("openai/gpt-6-sol"), Some("high"), None),
        ),
        (
            "worker".into(),
            entry(Some("anthropic/opus"), Some("max"), None),
        ),
    ]);
    let file = create_profile(
        &bootstrap_profiles(&Routing::default()),
        "deep",
        config.clone(),
    )
    .unwrap();
    let plan = plan_make_default(&env, &file, "deep", &config);
    let MakeDefaultOutcome::Applied(outcome) = make_default(&env, &file, &plan).unwrap() else {
        panic!("expected Applied outcome");
    };
    assert_eq!(outcome.file.active.as_deref(), Some("deep"));
    assert_eq!(
        outcome.orchestrator,
        Some(entry(Some("openai/gpt-6-sol"), Some("high"), None))
    );
    let StoreRead::Valid(stored, _) = read_store(&env.profiles_path()) else {
        panic!()
    };
    assert_eq!(stored.active.as_deref(), Some("deep"));
    let models: Value =
        serde_json::from_str(&fs::read_to_string(env.models_path()).unwrap()).unwrap();
    assert_eq!(
        models["worker"],
        json!({"model": "anthropic/opus", "thinking": "max"})
    );
    assert_eq!(
        fs::read_to_string(&worker).unwrap(),
        "---\nname: worker\ndescription: w\nmodel: anthropic/opus\nthinking: max\n---\nbody\n"
    );
    assert_eq!(
        fs::read_to_string(scratch.0.join("agent/agents/other.md")).unwrap(),
        "---\nname: other\n---\n"
    );
    let subagents: Value =
        serde_json::from_str(&fs::read_to_string(env.subagents_path(AgentSource::User)).unwrap())
            .unwrap();
    assert_eq!(
        subagents,
        json!({"keep": true, "model_profiles": {"worker": {"model": "anthropic/opus", "effort": "max"}}})
    );
    let settings: Value =
        serde_json::from_str(&fs::read_to_string(env.settings_path()).unwrap()).unwrap();
    assert_eq!(
        settings,
        json!({"theme": "x", "defaultProvider": "openai", "defaultModel": "gpt-6-sol", "defaultThinkingLevel": "high"})
    );
}

/// Every agent the screen lists, set, saved and made the default, is in each
/// store that routes it: a row never shows a route no store keeps.
#[test]
fn every_agent_offered_keeps_its_route_through_save_and_make_default() {
    let scratch = Scratch::new("offered");
    let env = scratch.env();
    fs::create_dir_all(&env.cwd).unwrap();
    for (file, name) in [
        ("exploring", "exploring"),
        ("packaged", "odd:closing"),
        ("spaced", "ODD authorizing"),
        ("commented", "planning # ODD phase"),
        ("accented", "revisión"),
    ] {
        scratch.write(
            &format!("agent/agents/{file}.md"),
            &format!("---\nname: {name}\n---\nbody\n"),
        );
    }
    let loaded = load_screen(&env).unwrap();
    assert!(loaded.names.iter().any(|name| name == "exploring"));
    assert!(loaded.names.iter().any(|name| name == "odd:closing"));

    let route = entry(Some("anthropic/opus"), Some("high"), None);
    let config = Routing(
        loaded
            .names
            .iter()
            .map(|name| (name.clone(), route.clone()))
            .collect(),
    );
    let edit = ProfileEdit::Save {
        name: "current".into(),
        config: config.clone(),
        mode: OrchestratorMode::Organic,
        controlled: false,
    };
    update_profiles_on_disk(&env.profiles_path(), &loaded.file, &edit).unwrap();
    let StoreRead::Valid(saved, _) = read_store(&env.profiles_path()) else {
        panic!()
    };
    assert_eq!(saved.get("current"), Some(&config), "profiles.json");

    let plan = plan_make_default(&env, &saved, "current", &config);
    let MakeDefaultOutcome::Applied(_) = make_default(&env, &saved, &plan).unwrap() else {
        panic!("expected Applied outcome");
    };
    let read = |path: PathBuf| -> Value {
        serde_json::from_str(&fs::read_to_string(path).unwrap()).unwrap()
    };
    let models = read(env.models_path());
    let subagents = read(env.subagents_path(AgentSource::User));
    for name in &loaded.names {
        assert_eq!(models[name]["model"], "anthropic/opus", "{name}");
        if !is_review_role(name) {
            let materialized = &subagents["model_profiles"][name];
            assert_eq!(materialized["model"], "anthropic/opus", "{name}");
            assert_eq!(materialized["effort"], "high", "{name}");
        }
    }
}

#[test]
fn managed_agent_files_keep_their_manifest_hash() {
    let scratch = Scratch::new("managed");
    let env = scratch.env();
    let original = "---\nname: worker\n---\n";
    let path = scratch.write("agent/agents/worker.md", original);
    scratch.write(
        "agent/gentle-ai/managed-assets.json",
        &json!({"schemaVersion": 1, "assets": {"agents/worker.md": sha256_hex(original.as_bytes())}}).to_string(),
    );
    let next = update_frontmatter_routing(original, &entry(Some("a/b"), None, None));
    assert!(update_managed_ownership(&env.agent_home, &path, original, &next).unwrap());
    assert_eq!(fs::read_to_string(&path).unwrap(), next);
    let manifest: Value = serde_json::from_str(
        &fs::read_to_string(scratch.0.join("agent/gentle-ai/managed-assets.json")).unwrap(),
    )
    .unwrap();
    assert_eq!(
        manifest["assets"]["agents/worker.md"],
        json!(sha256_hex(next.as_bytes()))
    );
    assert!(
        !scratch
            .0
            .join("agent/gentle-ai/managed-assets.lock")
            .exists()
    );
    assert_eq!(
        sha256_hex(b"abc"),
        "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
    );
}

#[test]
fn pins_resolve_local_then_repo() {
    let scratch = Scratch::new("pin");
    let file = create_profile(
        &bootstrap_profiles(&Routing::default()),
        "team",
        Routing::default(),
    )
    .unwrap();
    let status = pin_status_at(scratch.0.join("root"), &scratch.0.join("git"));
    write_pin(&status.repo_path, "team").unwrap();
    scratch.write("git/gentle-ai/profile-pin.json", "{}");
    let status = pin_status_at(scratch.0.join("root"), &scratch.0.join("git"));
    let eval = evaluate_pin(Some(&status), &file);
    assert_eq!(
        eval.winner.as_ref().map(|w| (w.0, w.1.as_str())),
        Some(("repo", "team"))
    );
    assert_eq!(eval.invalid.len(), 1);
    write_pin(&status.local_path, "gone").unwrap();
    let status = pin_status_at(scratch.0.join("root"), &scratch.0.join("git"));
    let eval = evaluate_pin(Some(&status), &file);
    assert_eq!(eval.stale.len(), 1);
    assert_eq!(eval.winner.map(|w| w.0), Some("repo"));
    assert_eq!(
        fs::read_to_string(&status.repo_path).unwrap(),
        "{\n  \"kind\": \"gentle-pi.agent_model_profile_pin\",\n  \"version\": 1,\n  \"profile\": \"team\"\n}\n"
    );
}

// ---------------------------------------------------------------------------
// The Gentle Shell config backend: the screen's stores over Desktop RPC,
// driven through a recording port so no process, file or home is involved.
// ---------------------------------------------------------------------------

/// The session side of the seam, recorded: every request the screen makes.
#[derive(Default)]
struct FakePort {
    next: ConfigTicket,
    gets: Vec<(ConfigTicket, ConfigStore)>,
    sets: Vec<(ConfigTicket, ConfigWrite, String)>,
    applies: Vec<(ConfigTicket, ProfileApply)>,
    refuse: Option<ConfigFailure>,
}

impl ConfigPort for FakePort {
    fn get(&mut self, store: ConfigStore) -> Result<ConfigTicket, ConfigFailure> {
        if let Some(failure) = self.refuse.clone() {
            return Err(failure);
        }
        self.next += 1;
        self.gets.push((self.next, store));
        Ok(self.next)
    }

    fn set(
        &mut self,
        write: ConfigWrite,
        expected_revision: String,
    ) -> Result<ConfigTicket, ConfigFailure> {
        if let Some(failure) = self.refuse.clone() {
            return Err(failure);
        }
        self.next += 1;
        self.sets.push((self.next, write, expected_revision));
        Ok(self.next)
    }

    fn apply(&mut self, request: ProfileApply) -> Result<ConfigTicket, ConfigFailure> {
        if let Some(failure) = self.refuse.clone() {
            return Err(failure);
        }
        self.next += 1;
        self.applies.push((self.next, request));
        Ok(self.next)
    }
}

impl FakePort {
    fn ticket_for(&self, store: ConfigStore) -> ConfigTicket {
        self.gets
            .iter()
            .rev()
            .find(|(_, s)| *s == store)
            .map(|(t, _)| *t)
            .expect("store was read")
    }
}

fn profiles_value(names: &[&str], active: Option<&str>) -> Value {
    let profiles: serde_json::Map<String, Value> = names
        .iter()
        .map(|name| {
            (
                (*name).to_string(),
                json!({"orchestrator": {"model": "openai/gpt-6-sol"}}),
            )
        })
        .collect();
    let mut value = json!({
        "kind": "gentle-pi.agent_model_profiles",
        "version": 1,
        "profiles": profiles,
    });
    if let Some(active) = active {
        value["active"] = json!(active);
    }
    value
}

fn writable(
    store: ConfigStore,
    status: ConfigStatus,
    value: Option<Value>,
    revision: &str,
    targets: &[(ConfigWriteTarget, &str)],
) -> ConfigState {
    ConfigState {
        store,
        scope: store.scope(),
        read_only: false,
        status,
        revision: revision.into(),
        value,
        layers: match store.scope() {
            ConfigScope::LocalRepo => vec![ConfigLayerSource::Local, ConfigLayerSource::Repo],
            ConfigScope::GlobalProject => {
                vec![ConfigLayerSource::Global, ConfigLayerSource::Project]
            }
            ConfigScope::Global => vec![ConfigLayerSource::Global],
        }
        .into_iter()
        .map(|source| ConfigLayer { source, status })
        .collect(),
        write_targets: Some(
            targets
                .iter()
                .map(|(target, write_revision)| ConfigWriteTargetState {
                    target: *target,
                    status,
                    write_revision: (*write_revision).into(),
                })
                .collect(),
        ),
    }
}

fn read_only(store: ConfigStore, value: Value) -> ConfigState {
    ConfigState {
        store,
        scope: store.scope(),
        read_only: true,
        status: ConfigStatus::Ok,
        revision: format!("sha256:{store}"),
        value: Some(value),
        layers: Vec::new(),
        write_targets: None,
    }
}

fn profiles_state(names: &[&str], write_revision: &str) -> ConfigState {
    writable(
        ConfigStore::Profiles,
        ConfigStatus::Ok,
        Some(profiles_value(names, Some(names[0]))),
        &format!("sha256:read-{write_revision}"),
        &[(ConfigWriteTarget::Global, write_revision)],
    )
}

fn fallbacks_state(write_revision: &str) -> ConfigState {
    writable(
        ConfigStore::ProfileFallbacks,
        ConfigStatus::Ok,
        Some(json!({
            "kind": "gentle-pi.profile_model_fallbacks",
            "version": 1,
            "profiles": {"deep": {"orchestrator": ["anthropic/opus"]}, "other": {}},
        })),
        "sha256:fallbacks",
        &[(ConfigWriteTarget::Global, write_revision)],
    )
}

fn pins_state(local: Option<&str>, repo: Option<&str>) -> ConfigState {
    let layer = |pin: Option<&str>| {
        if pin.is_some() {
            ConfigStatus::Ok
        } else {
            ConfigStatus::Missing
        }
    };
    let winner = local.or(repo).map(|profile| {
        json!({"source": if local.is_some() { "local" } else { "repo" }, "profile": profile})
    });
    let mut value = json!({"resolved": winner.is_some(), "invalid": [], "stale": []});
    if let Some(winner) = winner {
        value["winner"] = winner;
    }
    ConfigState {
        store: ConfigStore::Pins,
        scope: ConfigScope::LocalRepo,
        read_only: false,
        status: if local.or(repo).is_some() {
            ConfigStatus::Ok
        } else {
            ConfigStatus::Missing
        },
        revision: "sha256:pins".into(),
        value: Some(value),
        layers: vec![
            ConfigLayer {
                source: ConfigLayerSource::Local,
                status: layer(local),
            },
            ConfigLayer {
                source: ConfigLayerSource::Repo,
                status: layer(repo),
            },
        ],
        write_targets: Some(vec![
            ConfigWriteTargetState {
                target: ConfigWriteTarget::Local,
                status: layer(local),
                write_revision: "sha256:local".into(),
            },
            ConfigWriteTargetState {
                target: ConfigWriteTarget::Repo,
                status: layer(repo),
                write_revision: "sha256:repo".into(),
            },
        ]),
    }
}

fn written(state: ConfigState, target: ConfigWriteTarget, write_revision: &str) -> SetConfigResult {
    let mut state = state;
    if let Some(targets) = state.write_targets.as_mut() {
        for entry in targets.iter_mut().filter(|entry| entry.target == target) {
            entry.write_revision = write_revision.into();
        }
    }
    SetConfigResult {
        state,
        write_target: target,
        write_revision: write_revision.into(),
        changed: true,
    }
}

/// A screen whose six stores were read and answered.
fn opened(port: &mut FakePort) -> Remote<&'static str> {
    let mut remote = Remote::new();
    remote.read(port, &SCREEN_STORES).unwrap();
    let answers = [
        profiles_state(&["deep", "other"], "sha256:g1"),
        fallbacks_state("sha256:f1"),
        pins_state(Some("deep"), None),
        read_only(
            ConfigStore::Models,
            json!({"worker": {"model": "anthropic/opus"}}),
        ),
        read_only(ConfigStore::Subagents, json!({"defaultMode": "task"})),
        read_only(
            ConfigStore::ManagedAssets,
            json!({"schemaVersion": 1, "assets": {"agents/worker.md": "ab"}}),
        ),
    ];
    for state in answers {
        let ticket = port.ticket_for(state.store);
        let store = state.store;
        assert!(matches!(
            remote.land(port, ticket, ConfigOutcome::Read(state)),
            Landed::Read(read) if read == store
        ));
    }
    assert!(!remote.loading());
    remote
}

fn rejected(code: ConfigErrorCode) -> ConfigOutcome {
    ConfigOutcome::Failed(ConfigFailure::Rejected {
        code,
        message: format!("{code} from the server"),
    })
}

#[test]
fn rpc_screen_reads_every_store_by_name() {
    let mut port = FakePort::default();
    let remote = opened(&mut port);
    let mut asked: Vec<ConfigStore> = port.gets.iter().map(|(_, store)| *store).collect();
    asked.sort_by_key(|store| store.as_str());
    let mut every = SCREEN_STORES.to_vec();
    every.sort_by_key(|store| store.as_str());
    assert_eq!(asked, every, "each store once, by name");
    assert!(port.sets.is_empty(), "reading writes nothing");

    let RpcLoad::Ready { file, pin, notices } = rpc_load(&remote).unwrap() else {
        panic!("a present store needs no seed")
    };
    assert_eq!(file.names().collect::<Vec<_>>(), ["deep", "other"]);
    assert_eq!(file.active.as_deref(), Some("deep"));
    let pin = pin.expect("inside a worktree");
    assert_eq!(pin.local, PinRead::Valid("deep".into()));
    assert_eq!(pin.repo, PinRead::Missing);
    // Desktop resolves no pin file: the labels are logical, never absolute.
    assert!(pin.local_path.is_relative() && pin.repo_path.is_relative());
    // Healthy read-only stores need no warning.
    assert!(
        !notices.iter().any(|n| n.contains("read-only")),
        "{notices:?}"
    );

    // One that is invalid is reported, with the others for context.
    let mut port = FakePort::default();
    let mut remote = opened(&mut port);
    let mut broken = read_only(ConfigStore::Subagents, json!({}));
    broken.status = ConfigStatus::Invalid;
    broken.value = None;
    remote.read(&mut port, &[ConfigStore::Subagents]).unwrap();
    let ticket = port.ticket_for(ConfigStore::Subagents);
    remote.land(&mut port, ticket, ConfigOutcome::Read(broken));
    let RpcLoad::Ready { notices, .. } = rpc_load(&remote).unwrap() else {
        panic!()
    };
    let summary = notices.join("\n");
    assert!(summary.contains("subagent settings: invalid"), "{summary}");
    assert!(summary.contains("1 saved agent route"), "{summary}");
    assert!(summary.contains("1 installer-managed file"), "{summary}");
}

#[test]
fn rpc_missing_profiles_store_is_seeded_from_the_saved_routing() {
    let mut port = FakePort::default();
    let mut remote = opened(&mut port);
    let missing = writable(
        ConfigStore::Profiles,
        ConfigStatus::Missing,
        None,
        "sha256:none",
        &[(ConfigWriteTarget::Global, "sha256:absent")],
    );
    remote.read(&mut port, &[ConfigStore::Profiles]).unwrap();
    let ticket = port.ticket_for(ConfigStore::Profiles);
    remote.land(&mut port, ticket, ConfigOutcome::Read(missing));
    let RpcLoad::Seed(seed) = rpc_load(&remote).unwrap() else {
        panic!("a missing store is seeded")
    };
    assert_eq!(seed.active.as_deref(), Some("current"));
    assert_eq!(
        seed.get("current").and_then(|r| r.get("worker")),
        Some(&entry(Some("anthropic/opus"), None, None))
    );
    // The seed is a whole-store write guarded by the missing target's revision.
    remote
        .write(&mut port, profiles_write(&seed).unwrap(), "seed")
        .unwrap();
    let (_, write, expected) = port.sets.last().unwrap();
    assert_eq!(write.store(), ConfigStore::Profiles);
    assert_eq!(expected, "sha256:absent");

    // An invalid store is an error, never a seed or a write.
    let invalid = writable(
        ConfigStore::Profiles,
        ConfigStatus::Invalid,
        None,
        "sha256:bad",
        &[(ConfigWriteTarget::Global, "sha256:bad")],
    );
    let mut port = FakePort::default();
    let mut remote = opened(&mut port);
    remote.read(&mut port, &[ConfigStore::Profiles]).unwrap();
    let ticket = port.ticket_for(ConfigStore::Profiles);
    remote.land(&mut port, ticket, ConfigOutcome::Read(invalid));
    assert!(rpc_load(&remote).is_err());
    assert!(port.sets.is_empty());
}

#[test]
fn rpc_writes_carry_the_last_write_revision() {
    let mut port = FakePort::default();
    let mut remote = opened(&mut port);

    // profiles: whole-store replacement guarded by the global target.
    let RpcLoad::Ready { file, pin, .. } = rpc_load(&remote).unwrap() else {
        panic!()
    };
    let next = create_profile(&file, "fresh", Routing::default()).unwrap();
    let ticket = remote
        .write(&mut port, profiles_write(&next).unwrap(), "save")
        .unwrap();
    let (sent, write, expected) = port.sets.last().unwrap().clone();
    assert_eq!(sent, ticket);
    assert_eq!(expected, "sha256:g1");
    let ConfigWrite::Profiles(data) = &write else {
        panic!("a whole profiles store")
    };
    assert!(data.as_value()["profiles"]["fresh"].is_object());
    assert!(data.as_value()["profiles"]["deep"].is_object());
    // One write per store at a time: a second one waits for the answer.
    assert!(
        remote
            .write(&mut port, profiles_write(&next).unwrap(), "again")
            .is_err()
    );
    let result = written(
        profiles_state(&["deep", "other", "fresh"], "sha256:g2"),
        ConfigWriteTarget::Global,
        "sha256:g2",
    );
    assert!(matches!(
        remote.land(&mut port, ticket, ConfigOutcome::Written(result)),
        Landed::Written("save", _)
    ));
    // The next write sends the revision the last write returned.
    remote
        .write(&mut port, profiles_write(&next).unwrap(), "next")
        .unwrap();
    assert_eq!(port.sets.last().unwrap().2, "sha256:g2");

    // profile_fallbacks: follows a rename, and a delete clears.
    let fallbacks = remote.state(ConfigStore::ProfileFallbacks).unwrap().clone();
    let renamed = fallbacks_write(&fallbacks, "deep", Some("deeper"))
        .expect("the renamed profile has chains")
        .unwrap();
    remote.write(&mut port, renamed, "follow").unwrap();
    let (_, write, expected) = port.sets.last().unwrap();
    assert_eq!(expected, "sha256:f1");
    let ConfigWrite::ProfileFallbacks(data) = write else {
        panic!("a whole fallbacks store")
    };
    assert_eq!(
        data.as_value()["profiles"],
        json!({"other": {}, "deeper": {"orchestrator": ["anthropic/opus"]}})
    );
    let cleared = fallbacks_write(&fallbacks, "other", None).unwrap().unwrap();
    let ConfigWrite::ProfileFallbacks(data) = &cleared else {
        panic!()
    };
    assert_eq!(
        data.as_value()["profiles"],
        json!({"deep": {"orchestrator": ["anthropic/opus"]}})
    );
    // A profile without chains needs no write at all.
    assert!(fallbacks_write(&fallbacks, "nobody", None).is_none());

    // pins: the clone layer only, set and cleared, guarded by its own target.
    let (clear, pinned) = local_pin_write(pin.as_ref(), "deep").unwrap();
    assert!(pinned, "deep is pinned here, so the toggle clears it");
    assert_eq!(clear, ConfigWrite::clear_pin(PinSource::Local));
    remote.write(&mut port, clear, "unpin").unwrap();
    assert_eq!(port.sets.last().unwrap().2, "sha256:local");
    let (set, pinned) = local_pin_write(pin.as_ref(), "other").unwrap();
    assert!(!pinned);
    assert_eq!(set, ConfigWrite::pin(PinSource::Local, "other"));
    assert!(
        local_pin_write(None, "other").is_err(),
        "outside a worktree"
    );
    // A rename follows the clone pin only.
    assert_eq!(
        renamed_pin_write(pin.as_ref(), "deep", "deeper"),
        Some(ConfigWrite::pin(PinSource::Local, "deeper"))
    );
    assert_eq!(renamed_pin_write(pin.as_ref(), "other", "x"), None);
}

#[test]
fn rpc_conflict_rereads_the_store_and_never_retries() {
    let mut port = FakePort::default();
    let mut remote = opened(&mut port);
    let RpcLoad::Ready { file, .. } = rpc_load(&remote).unwrap() else {
        panic!()
    };
    let ticket = remote
        .write(&mut port, profiles_write(&file).unwrap(), "save")
        .unwrap();
    let (gets, sets) = (port.gets.len(), port.sets.len());
    assert!(matches!(
        remote.land(
            &mut port,
            ticket,
            rejected(ConfigErrorCode::RevisionConflict)
        ),
        Landed::Conflict("save", ConfigStore::Profiles)
    ));
    // Exactly one fresh read of that store, and no write.
    assert_eq!(port.gets.len(), gets + 1);
    assert_eq!(port.gets.last().unwrap().1, ConfigStore::Profiles);
    assert_eq!(port.sets.len(), sets, "never a blind retry");

    // The fresh read lands as the refresh that recomputes the draft.
    let fresh = profiles_state(&["deep", "other", "theirs"], "sha256:g9");
    let reread = port.ticket_for(ConfigStore::Profiles);
    assert!(matches!(
        remote.land(&mut port, reread, ConfigOutcome::Read(fresh)),
        Landed::Refreshed(ConfigStore::Profiles)
    ));
    let RpcLoad::Ready { file, .. } = rpc_load(&remote).unwrap() else {
        panic!()
    };
    assert!(file.has("theirs"));
    // A new write is guarded by the fresh revision.
    remote
        .write(&mut port, profiles_write(&file).unwrap(), "again")
        .unwrap();
    assert_eq!(port.sets.last().unwrap().2, "sha256:g9");
}

#[test]
fn rpc_rejections_are_reported_and_never_fall_back() {
    let failures = [
        rejected(ConfigErrorCode::InvalidData),
        rejected(ConfigErrorCode::WriteFailed),
        rejected(ConfigErrorCode::ConfigUnavailable),
        rejected(ConfigErrorCode::ReadOnly),
        ConfigOutcome::Failed(ConfigFailure::Timeout),
        ConfigOutcome::Failed(ConfigFailure::Dropped),
        ConfigOutcome::Failed(ConfigFailure::NotReady),
        ConfigOutcome::Failed(ConfigFailure::Failure("transport".into())),
    ];
    for failure in failures {
        let mut port = FakePort::default();
        let mut remote = opened(&mut port);
        let RpcLoad::Ready { file, .. } = rpc_load(&remote).unwrap() else {
            panic!()
        };
        let ticket = remote
            .write(&mut port, profiles_write(&file).unwrap(), "save")
            .unwrap();
        let (gets, sets) = (port.gets.len(), port.sets.len());
        let label = format!("{failure:?}");
        match remote.land(&mut port, ticket, failure) {
            Landed::Rejected("save", reported) => {
                assert!(!reported.is_legacy(), "{label}");
                assert!(!reported.message().is_empty(), "{label}");
            }
            _ => panic!("{label} must be reported as a rejection"),
        }
        assert_eq!((port.gets.len(), port.sets.len()), (gets, sets), "{label}");
        // The store keeps the state it had: nothing was adopted.
        assert_eq!(
            remote
                .state(ConfigStore::Profiles)
                .unwrap()
                .write_revision(ConfigWriteTarget::Global),
            Some("sha256:g1")
        );
    }
}

#[test]
fn rpc_falls_back_only_when_the_methods_are_unsupported() {
    for failure in [ConfigFailure::Unsupported, ConfigFailure::UnsupportedMethod] {
        // A refused read and a refused write both mean the direct-file path.
        let mut port = FakePort::default();
        let mut remote: Remote<&str> = Remote::new();
        remote.read(&mut port, &[ConfigStore::Profiles]).unwrap();
        let ticket = port.ticket_for(ConfigStore::Profiles);
        assert!(matches!(
            remote.land(&mut port, ticket, ConfigOutcome::Failed(failure.clone())),
            Landed::Legacy(reported) if reported == failure
        ));

        let mut port = FakePort::default();
        let mut remote = opened(&mut port);
        let RpcLoad::Ready { file, .. } = rpc_load(&remote).unwrap() else {
            panic!()
        };
        let ticket = remote
            .write(&mut port, profiles_write(&file).unwrap(), "save")
            .unwrap();
        assert!(matches!(
            remote.land(&mut port, ticket, ConfigOutcome::Failed(failure.clone())),
            Landed::Legacy(_)
        ));
        assert!(failure.is_legacy());
    }
    // A failed read that is not "unsupported" stays an error for that store.
    let mut port = FakePort::default();
    let mut remote: Remote<&str> = Remote::new();
    remote.read(&mut port, &[ConfigStore::Profiles]).unwrap();
    let ticket = port.ticket_for(ConfigStore::Profiles);
    assert!(matches!(
        remote.land(
            &mut port,
            ticket,
            rejected(ConfigErrorCode::ConfigUnavailable)
        ),
        Landed::ReadFailed(ConfigStore::Profiles, _)
    ));
    assert!(rpc_load(&remote).is_err());
    // The port refusing up front is reported the same way, without a ticket.
    let mut port = FakePort {
        refuse: Some(ConfigFailure::NotReady),
        ..FakePort::default()
    };
    let mut remote: Remote<&str> = Remote::new();
    assert_eq!(
        remote.read(&mut port, &[ConfigStore::Profiles]),
        Err(ConfigFailure::NotReady)
    );
}

#[test]
fn rpc_config_changes_reread_only_what_moved() {
    let mut port = FakePort::default();
    let mut remote = opened(&mut port);
    let before = port.gets.len();
    // Our own write's echo: the revision is the one already held.
    let held = remote
        .state(ConfigStore::Profiles)
        .unwrap()
        .revision
        .clone();
    remote
        .changed(
            &mut port,
            &[ConfigChange {
                store: ConfigStore::Profiles,
                revision: Some(held),
            }],
        )
        .unwrap();
    assert_eq!(port.gets.len(), before);
    // Another revision, or a gap with none: re-read that store.
    remote
        .changed(
            &mut port,
            &[
                ConfigChange {
                    store: ConfigStore::Pins,
                    revision: Some("sha256:new".into()),
                },
                ConfigChange {
                    store: ConfigStore::Models,
                    revision: None,
                },
            ],
        )
        .unwrap();
    let asked: Vec<ConfigStore> = port.gets[before..].iter().map(|(_, s)| *s).collect();
    assert_eq!(asked, [ConfigStore::Pins, ConfigStore::Models]);
    // A store already being re-read is not asked twice.
    remote
        .changed(
            &mut port,
            &[ConfigChange {
                store: ConfigStore::Pins,
                revision: None,
            }],
        )
        .unwrap();
    assert_eq!(port.gets.len(), before + 2);
    assert!(port.sets.is_empty());
}

#[test]
fn rpc_late_and_unknown_answers_change_nothing() {
    let mut port = FakePort::default();
    let mut remote = opened(&mut port);
    let state = profiles_state(&["intruder"], "sha256:x");
    // A ticket this screen never held (an old screen's, or another tab's).
    assert!(matches!(
        remote.land(&mut port, 999, ConfigOutcome::Read(state.clone())),
        Landed::Ignored
    ));
    // An answer to an already-answered ticket.
    let answered = port.ticket_for(ConfigStore::Profiles);
    assert!(matches!(
        remote.land(&mut port, answered, ConfigOutcome::Read(state)),
        Landed::Ignored
    ));
    let RpcLoad::Ready { file, .. } = rpc_load(&remote).unwrap() else {
        panic!()
    };
    assert!(!file.has("intruder"));
    // A read answered with another store's state is not adopted.
    remote.read(&mut port, &[ConfigStore::Pins]).unwrap();
    let ticket = port.ticket_for(ConfigStore::Pins);
    assert!(matches!(
        remote.land(
            &mut port,
            ticket,
            ConfigOutcome::Read(profiles_state(&["intruder"], "sha256:x"))
        ),
        Landed::ReadFailed(ConfigStore::Pins, _)
    ));
    // Forgetting (the session was replaced) drops every outstanding ticket.
    remote.read(&mut port, &[ConfigStore::Models]).unwrap();
    let ticket = port.ticket_for(ConfigStore::Models);
    remote.forget();
    assert!(!remote.loading() && !remote.writing());
    assert!(matches!(
        remote.land(
            &mut port,
            ticket,
            ConfigOutcome::Read(read_only(ConfigStore::Models, json!({})))
        ),
        Landed::Ignored
    ));
}

#[test]
fn rpc_read_only_stores_are_never_written() {
    let mut port = FakePort::default();
    let mut remote = opened(&mut port);
    // The read-only stores offer no write revision, so the screen has
    // nothing to guard a write with; the typed writes cannot name them.
    for store in [
        ConfigStore::Models,
        ConfigStore::Subagents,
        ConfigStore::ManagedAssets,
    ] {
        assert!(remote.state(store).unwrap().write_targets.is_none());
    }
    // Pins outside a worktree offer no target: a pin is refused up front.
    let outside = ConfigState {
        store: ConfigStore::Pins,
        scope: ConfigScope::LocalRepo,
        read_only: false,
        status: ConfigStatus::Invalid,
        revision: "sha256:00".into(),
        value: Some(
            json!({"resolved": false, "invalid": [], "stale": [], "reason": "worktree_unresolved"}),
        ),
        layers: Vec::new(),
        write_targets: Some(Vec::new()),
    };
    remote.read(&mut port, &[ConfigStore::Pins]).unwrap();
    let ticket = port.ticket_for(ConfigStore::Pins);
    remote.land(&mut port, ticket, ConfigOutcome::Read(outside.clone()));
    let (status, _) = rpc_pin_status(&outside);
    assert!(status.is_none(), "no worktree, no pin layers");
    assert!(
        remote
            .write(&mut port, ConfigWrite::pin(PinSource::Local, "deep"), "pin")
            .is_err()
    );
    // Every write the screen ever sent named a writable store.
    let RpcLoad::Ready { file, .. } = rpc_load(&remote).unwrap() else {
        panic!()
    };
    remote
        .write(&mut port, profiles_write(&file).unwrap(), "save")
        .unwrap();
    assert!(
        port.sets
            .iter()
            .all(|(_, write, _)| !write.store().is_read_only())
    );
}

#[test]
fn rpc_pin_layers_map_without_paths_and_say_what_they_hide() {
    // A stale clone pin over a valid declaration.
    let mut state = pins_state(Some("gone"), Some("team"));
    state.value = Some(json!({
        "resolved": true,
        "winner": {"source": "repo", "profile": "team"},
        "invalid": [],
        "stale": [{"source": "local", "profile": "gone"}],
    }));
    let (status, notice) = rpc_pin_status(&state);
    let status = status.unwrap();
    assert_eq!(status.local, PinRead::Valid("gone".into()));
    assert_eq!(status.repo, PinRead::Valid("team".into()));
    assert!(notice.is_none());

    // An invalid clone pin file.
    let mut state = pins_state(None, Some("team"));
    state.layers[0].status = ConfigStatus::Invalid;
    state.value = Some(json!({
        "resolved": true,
        "winner": {"source": "repo", "profile": "team"},
        "invalid": [{"source": "local"}],
        "stale": [],
    }));
    let (status, _) = rpc_pin_status(&state);
    assert_eq!(status.unwrap().local, PinRead::Invalid);

    // A declaration shadowed by the clone pin is not reported by the store:
    // the screen says so instead of claiming there is none.
    let state = pins_state(Some("deep"), Some("team"));
    let (status, notice) = rpc_pin_status(&state);
    assert_eq!(status.unwrap().local, PinRead::Valid("deep".into()));
    assert!(notice.unwrap().contains("declaration"));
}

#[test]
fn legacy_fallbacks_follow_a_rename_through_the_shared_rule() {
    let scratch = Scratch::new("fallbacks");
    let env = scratch.env();
    let path = scratch.write(
        "config/profile-fallbacks.json",
        r#"{"kind":"gentle-pi.profile_model_fallbacks","version":1,"profiles":{"deep":{"orchestrator":["a/b"]}}}"#,
    );
    follow_fallbacks(&env.config_home, "deep", Some("deeper"));
    let value: Value = serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
    assert_eq!(
        value["profiles"],
        json!({"deeper": {"orchestrator": ["a/b"]}})
    );
    assert_eq!(
        followed_fallbacks(&value, "deeper", None),
        Some(json!({"kind": "gentle-pi.profile_model_fallbacks", "version": 1, "profiles": {}}))
    );
    assert_eq!(
        followed_fallbacks(&json!({"kind": "other"}), "deeper", None),
        None
    );
}

#[test]
fn rpc_writes_are_never_sent_while_make_default_holds_the_files() {
    let mut port = FakePort::default();
    let mut remote = opened(&mut port);
    let RpcLoad::Ready { file, pin, .. } = rpc_load(&remote).unwrap() else {
        panic!()
    };
    let started = files_job_start(&mut remote).expect("nothing open: Make default may start");
    assert_eq!(started.names().collect::<Vec<_>>(), ["deep", "other"]);

    // Every write kind is refused at the entry point, and none reaches the
    // session.
    let edited = create_profile(&file, "draft", Routing::default()).unwrap();
    let fallbacks = remote.state(ConfigStore::ProfileFallbacks).unwrap().clone();
    let writes = [
        profiles_write(&edited).unwrap(),
        fallbacks_write(&fallbacks, "deep", Some("deeper"))
            .unwrap()
            .unwrap(),
        local_pin_write(pin.as_ref(), "other").unwrap().0,
        ConfigWrite::clear_pin(PinSource::Local),
    ];
    for write in writes {
        let refused = remote.write(&mut port, write, "held").unwrap_err();
        assert_eq!(refused, ConfigFailure::Held);
        assert!(
            refused
                .message()
                .contains("wait for Make default to finish")
        );
        assert!(!refused.is_legacy(), "a hold never switches to files");
    }
    assert!(port.sets.is_empty(), "nothing was sent while held");
    // Nothing was adopted, so the draft built on the held store is still
    // valid against it and can be saved once the hold ends.
    assert_eq!(
        remote
            .state(ConfigStore::Profiles)
            .unwrap()
            .write_revision(ConfigWriteTarget::Global),
        Some("sha256:g1")
    );
    assert!(
        files_job_start(&mut remote).is_err(),
        "one files job at a time"
    );

    remote.release();
    remote
        .write(&mut port, profiles_write(&edited).unwrap(), "after")
        .unwrap();
    assert_eq!(port.sets.len(), 1);
    assert_eq!(port.sets[0].2, "sha256:g1");
}

#[test]
fn make_default_starts_only_from_the_freshest_profiles_store() {
    let mut port = FakePort::default();
    let mut remote = opened(&mut port);
    let RpcLoad::Ready { file, .. } = rpc_load(&remote).unwrap() else {
        panic!()
    };
    let next = create_profile(&file, "fresh", Routing::default()).unwrap();
    let ticket = remote
        .write(&mut port, profiles_write(&next).unwrap(), "save")
        .unwrap();
    // A write still open: refused, and nothing is held.
    assert!(files_job_start(&mut remote).is_err());
    assert!(!remote.held());

    // Once it lands, Make default starts from the store it produced.
    let result = written(
        profiles_state(&["deep", "other", "fresh"], "sha256:g2"),
        ConfigWriteTarget::Global,
        "sha256:g2",
    );
    remote.land(&mut port, ticket, ConfigOutcome::Written(result));
    let started = files_job_start(&mut remote).unwrap();
    assert!(started.has("fresh"));
    remote.release();

    // A re-read of the store still open: refused until it lands.
    remote.read(&mut port, &[ConfigStore::Profiles]).unwrap();
    assert!(files_job_start(&mut remote).is_err());
    assert!(!remote.held());
    let reread = port.ticket_for(ConfigStore::Profiles);
    remote.land(
        &mut port,
        reread,
        ConfigOutcome::Read(profiles_state(&["deep", "theirs"], "sha256:g3")),
    );
    let started = files_job_start(&mut remote).unwrap();
    assert!(started.has("theirs") && !started.has("fresh"));
}

#[test]
fn a_reread_asked_while_a_read_is_open_follows_it_exactly_once() {
    let mut port = FakePort::default();
    let mut remote = opened(&mut port);
    remote.read(&mut port, &[ConfigStore::Profiles]).unwrap();
    let first = port.ticket_for(ConfigStore::Profiles);
    let before = port.gets.len();
    // Make default finished and asks again, twice: no concurrent read.
    remote.read(&mut port, &[ConfigStore::Profiles]).unwrap();
    remote.read(&mut port, &[ConfigStore::Profiles]).unwrap();
    assert_eq!(port.gets.len(), before);

    // The open read answers with content from before Make default's write:
    // exactly one follow-up read goes out, and the screen keeps waiting.
    remote.land(
        &mut port,
        first,
        ConfigOutcome::Read(profiles_state(&["deep"], "sha256:before")),
    );
    assert_eq!(port.gets.len(), before + 1);
    assert_eq!(port.gets.last().unwrap().1, ConfigStore::Profiles);
    assert!(remote.loading());

    let follow_up = port.ticket_for(ConfigStore::Profiles);
    remote.land(
        &mut port,
        follow_up,
        ConfigOutcome::Read(profiles_state(&["deep", "made-default"], "sha256:after")),
    );
    assert_eq!(port.gets.len(), before + 1, "no third read");
    assert!(!remote.loading());
    assert_eq!(
        remote
            .state(ConfigStore::Profiles)
            .unwrap()
            .write_revision(ConfigWriteTarget::Global),
        Some("sha256:after")
    );
    let RpcLoad::Ready { file, .. } = rpc_load(&remote).unwrap() else {
        panic!()
    };
    assert!(file.has("made-default"));
}

// ---------------------------------------------------------------------------
// Make default and Use in this session through Gentle Shell's `apply_profile`
// ---------------------------------------------------------------------------

fn apply_result(mode: ProfileApplyMode, outcome: ApplyProfileOutcome) -> ApplyProfileResult {
    ApplyProfileResult {
        profile: "deep".into(),
        mode,
        outcome,
    }
}

fn confirmation(token: &str) -> ApplyProfileOutcome {
    ApplyProfileOutcome::ConfirmationRequired(ProfileConfirmation {
        title: "Apply profile \"deep\"?".into(),
        message:
            "Applying it will replace global routing.\nworker: anthropic/opus (added). Continue?"
                .into(),
        token: token.into(),
    })
}

/// Land the open apply and turn Gentle Shell's answer into the screen's next
/// step.
fn answer(
    remote: &mut Remote<&'static str>,
    port: &mut FakePort,
    outcome: ConfigOutcome,
) -> ApplyAnswer {
    let (ticket, request) = port.applies.last().unwrap().clone();
    match remote.land(port, ticket, outcome) {
        Landed::Applied(landed, result) => {
            assert_eq!(landed, request, "the answer is for the request sent");
            ApplyAnswer::new(&landed, result)
        }
        _ => panic!("an apply answer lands as an apply"),
    }
}

#[test]
fn shell_confirmation_is_shown_exactly_and_resent_only_with_its_token() {
    let mut port = FakePort::default();
    let mut remote = opened(&mut port);
    let first = ProfileApply::new("deep", ProfileApplyMode::Default);
    remote.apply(&mut port, first.clone()).unwrap();
    assert_eq!(port.applies[0].1, first);
    assert_eq!(
        first.confirmation, None,
        "the first request carries no token"
    );

    let ask = answer(
        &mut remote,
        &mut port,
        ConfigOutcome::Applied(apply_result(ProfileApplyMode::Default, confirmation("t1"))),
    );
    let ApplyAnswer::Confirm {
        title,
        message,
        retry,
    } = ask
    else {
        panic!("Gentle Shell asked first")
    };
    // Gentle Shell's own text, untouched: the token is bound to it.
    assert_eq!(title, "Apply profile \"deep\"?");
    assert_eq!(
        message,
        "Applying it will replace global routing.\nworker: anthropic/opus (added). Continue?"
    );
    assert_eq!(retry, first.confirmed("t1"));
    // Asking writes nothing and sends nothing more by itself.
    assert_eq!(port.applies.len(), 1);
    assert!(port.sets.is_empty());
    assert!(!remote.applying(), "the card is not a lock on the screen");

    // The human's Apply resends the same request with the token.
    remote.apply(&mut port, retry).unwrap();
    assert_eq!(port.applies.len(), 2);
    let resent = &port.applies[1].1;
    assert_eq!(resent.profile, "deep");
    assert_eq!(resent.mode, ProfileApplyMode::Default);
    assert_eq!(resent.confirmation.as_deref(), Some("t1"));

    let notes = vec![ProfileNote {
        level: ProfileNoteLevel::Info,
        text: "Applied profile \"deep\".".into(),
    }];
    assert_eq!(
        answer(
            &mut remote,
            &mut port,
            ConfigOutcome::Applied(apply_result(
                ProfileApplyMode::Default,
                ApplyProfileOutcome::Applied(notes.clone()),
            )),
        ),
        ApplyAnswer::Done {
            applied: true,
            notes,
        }
    );
    assert!(!remote.applying());
}

#[test]
fn cancelling_shell_confirmation_sends_nothing() {
    let mut port = FakePort::default();
    let mut remote = opened(&mut port);
    remote
        .apply(
            &mut port,
            ProfileApply::new("deep", ProfileApplyMode::Default),
        )
        .unwrap();
    let ask = answer(
        &mut remote,
        &mut port,
        ConfigOutcome::Applied(apply_result(ProfileApplyMode::Default, confirmation("t1"))),
    );
    assert!(matches!(ask, ApplyAnswer::Confirm { .. }));
    // Cancel drops the card: no request is sent, no token goes out, and the
    // screen may write again.
    drop(ask);
    assert_eq!(port.applies.len(), 1);
    assert!(
        port.applies
            .iter()
            .all(|(_, sent)| sent.confirmation.is_none())
    );
    assert!(port.sets.is_empty());
    let RpcLoad::Ready { file, .. } = rpc_load(&remote).unwrap() else {
        panic!()
    };
    remote
        .write(&mut port, profiles_write(&file).unwrap(), "save")
        .unwrap();
}

#[test]
fn a_stale_token_is_asked_again_never_answered() {
    let mut port = FakePort::default();
    let mut remote = opened(&mut port);
    let approved = ProfileApply::new("deep", ProfileApplyMode::Default).confirmed("t1");
    remote.apply(&mut port, approved.clone()).unwrap();
    // The routing changed since the dialog was shown: Gentle Shell asks
    // again with a new text and token, and the screen shows it again.
    let ask = answer(
        &mut remote,
        &mut port,
        ConfigOutcome::Applied(apply_result(ProfileApplyMode::Default, confirmation("t2"))),
    );
    let ApplyAnswer::Confirm { retry, .. } = ask else {
        panic!("asked again")
    };
    assert_eq!(retry.confirmation.as_deref(), Some("t2"));
    assert_eq!(port.applies.len(), 1, "nothing resent without the human");
}

#[test]
fn not_applied_and_session_answers_carry_their_notes() {
    let mut port = FakePort::default();
    let mut remote = opened(&mut port);
    remote
        .apply(
            &mut port,
            ProfileApply::new("deep", ProfileApplyMode::Session),
        )
        .unwrap();
    let notes = vec![ProfileNote {
        level: ProfileNoteLevel::Warning,
        text: "Profile \"deep\" was not applied.".into(),
    }];
    assert_eq!(
        answer(
            &mut remote,
            &mut port,
            ConfigOutcome::Applied(apply_result(
                ProfileApplyMode::Session,
                ApplyProfileOutcome::NotApplied(notes.clone()),
            )),
        ),
        ApplyAnswer::Done {
            applied: false,
            notes,
        }
    );
    // `session` binds the profile without writing a store from here.
    assert!(port.sets.is_empty());
}

/// Gentle Shell's note when the session could not switch to `provider`.
fn no_authentication(provider: &str) -> ProfileNote {
    ProfileNote {
        level: ProfileNoteLevel::Info,
        text: format!(
            "Applied profile \"openai\".\nno authentication is configured for {provider}; \
             this session keeps its current model."
        ),
    }
}

#[test]
fn a_model_kept_for_want_of_a_sign_in_names_the_provider() {
    use ProfileApplyMode::{Default, Session};
    let profile = ("openai", "gpt-6.1-sol");
    let glm = Some(("zai", "glm-5.3"));
    // Use in this session: the provider offers none of the session's models,
    // whether or not the session's model is known (before a switch).
    for current in [glm, None] {
        assert_eq!(
            missing_sign_in(profile, current, &["zai"], &[], Session),
            Some("openai".into())
        );
    }
    // Gentle Shell says so, whatever the models list (Make default too).
    for mode in [Session, Default] {
        assert_eq!(
            missing_sign_in(
                profile,
                glm,
                &["zai", "openai"],
                &[no_authentication("openai")],
                mode
            ),
            Some("openai".into())
        );
    }
    // Make default without that note may not touch the session.
    assert_eq!(missing_sign_in(profile, glm, &["zai"], &[], Default), None);
    // Another provider's note is not this one's.
    assert_eq!(
        missing_sign_in(
            profile,
            glm,
            &["zai", "openai"],
            &[no_authentication("openai-codex")],
            Session
        ),
        None
    );
    // Signed in there, or already on the profile's model: nothing to warn.
    assert_eq!(
        missing_sign_in(profile, glm, &["zai", "openai"], &[], Session),
        None
    );
    assert_eq!(
        missing_sign_in(profile, Some(profile), &["zai"], &[], Session),
        None
    );
    // No models reported yet: nothing is known to be missing.
    assert_eq!(missing_sign_in(profile, glm, &[], &[], Session), None);
}

#[test]
fn notes_besides_drop_only_the_providers_no_authentication_line() {
    let routes = ProfileNote {
        level: ProfileNoteLevel::Info,
        text: "Subagent routes follow \"openai\".".into(),
    };
    assert_eq!(
        notes_besides(&[routes, no_authentication("openai")], "openai"),
        "Subagent routes follow \"openai\". Applied profile \"openai\"."
    );
    // Another provider's line stays.
    assert_eq!(
        notes_besides(&[no_authentication("zai")], "openai"),
        "Applied profile \"openai\".\nno authentication is configured for zai; this session \
         keeps its current model."
    );
}

#[test]
fn a_shell_apply_holds_every_write_until_it_answers() {
    let mut port = FakePort::default();
    let mut remote = opened(&mut port);
    let RpcLoad::Ready { file, .. } = rpc_load(&remote).unwrap() else {
        panic!()
    };
    remote
        .apply(
            &mut port,
            ProfileApply::new("deep", ProfileApplyMode::Default),
        )
        .unwrap();
    assert!(remote.applying());
    assert_eq!(
        remote
            .write(&mut port, profiles_write(&file).unwrap(), "save")
            .unwrap_err(),
        ConfigFailure::Applying
    );
    assert_eq!(
        remote
            .apply(
                &mut port,
                ProfileApply::new("other", ProfileApplyMode::Session)
            )
            .unwrap_err(),
        ConfigFailure::Applying
    );
    assert!(
        files_job_start(&mut remote).is_err(),
        "nor Make default's files"
    );
    assert!(!remote.held());
    assert!(port.sets.is_empty());
    assert_eq!(port.applies.len(), 1);

    // A documented refusal is said, never a switch to the files, and the
    // hold ends with it.
    let (ticket, _) = port.applies[0].clone();
    let busy = ConfigFailure::ApplyRefused {
        code: ProfileApplyErrorCode::ProfileApplyBusy,
        message: "busy".into(),
    };
    match remote.land(&mut port, ticket, ConfigOutcome::Failed(busy.clone())) {
        Landed::ApplyFailed(_, failure) => {
            assert_eq!(failure, busy);
            assert!(!failure.is_legacy());
            assert!(failure.message().contains("nothing was written"));
        }
        _ => panic!("a refused apply is reported"),
    }
    assert!(!remote.applying());
    remote
        .write(&mut port, profiles_write(&file).unwrap(), "save")
        .unwrap();

    // Nor does an apply start while a store write is still open.
    assert!(
        remote
            .apply(
                &mut port,
                ProfileApply::new("deep", ProfileApplyMode::Default)
            )
            .is_err()
    );
    assert_eq!(port.applies.len(), 1);
}

#[test]
fn an_apply_answer_for_another_profile_is_not_adopted() {
    let mut port = FakePort::default();
    let mut remote = opened(&mut port);
    remote
        .apply(
            &mut port,
            ProfileApply::new("other", ProfileApplyMode::Default),
        )
        .unwrap();
    let (ticket, _) = port.applies[0].clone();
    // `apply_result` answers for "deep".
    assert!(matches!(
        remote.land(
            &mut port,
            ticket,
            ConfigOutcome::Applied(apply_result(ProfileApplyMode::Default, confirmation("t1"))),
        ),
        Landed::ApplyFailed(_, ConfigFailure::Failure(_))
    ));
    assert!(!remote.applying());
    // Forgetting (the session went away) also ends an open apply.
    remote
        .apply(
            &mut port,
            ProfileApply::new("deep", ProfileApplyMode::Default),
        )
        .unwrap();
    remote.forget();
    assert!(!remote.applying());
}

#[test]
fn a_write_refused_while_an_apply_runs_elsewhere_is_kept_for_a_retry() {
    // Another session (or the TUI) is applying a profile: Gentle Shell
    // refuses every profile store write until it finishes.
    let writes = |remote: &Remote<&'static str>| {
        let RpcLoad::Ready { file, pin, .. } = rpc_load(remote).unwrap() else {
            panic!()
        };
        let fallbacks = remote.state(ConfigStore::ProfileFallbacks).unwrap().clone();
        [
            (ConfigStore::Profiles, profiles_write(&file).unwrap()),
            (
                ConfigStore::ProfileFallbacks,
                fallbacks_write(&fallbacks, "deep", Some("deeper"))
                    .unwrap()
                    .unwrap(),
            ),
            (
                ConfigStore::Pins,
                local_pin_write(pin.as_ref(), "other").unwrap().0,
            ),
        ]
    };
    let mut port = FakePort::default();
    let mut remote = opened(&mut port);
    for (store, write) in writes(&remote) {
        let ticket = remote.write(&mut port, write, "save").unwrap();
        let (gets, sets) = (port.gets.len(), port.sets.len());
        match remote.land(
            &mut port,
            ticket,
            rejected(ConfigErrorCode::ProfileApplyBusy),
        ) {
            Landed::Busy("save", busy) => assert_eq!(busy, store),
            _ => panic!("{store}: a busy refusal keeps the edit for a retry"),
        }
        // Never retried, never a switch to the files, and the held state
        // still guards the next save.
        assert_eq!((port.gets.len(), port.sets.len()), (gets, sets), "{store}");
        assert!(!remote.writing());
        let failure = ConfigFailure::Rejected {
            code: ConfigErrorCode::ProfileApplyBusy,
            message: String::new(),
        };
        assert!(!failure.is_legacy());
        assert!(failure.message().contains("applying a profile"));
    }
    assert_eq!(
        remote
            .state(ConfigStore::Profiles)
            .unwrap()
            .write_revision(ConfigWriteTarget::Global),
        Some("sha256:g1")
    );
    // Once the apply finishes, the same edit saves with the revision held.
    let (_, write) = writes(&remote).into_iter().next().unwrap();
    remote.write(&mut port, write, "again").unwrap();
    assert_eq!(port.sets.last().unwrap().2, "sha256:g1");
}

#[test]
fn reported_agents_join_only_the_roots_gentle_shell_does_not_read() {
    let scratch = Scratch::new("reported-agents");
    let agent = |name: &str| format!("---\nname: {name}\n---\n");
    // Read by `list_agent_definitions`: never taken from the files here.
    scratch.write("agent/agents/covered.md", &agent("covered"));
    scratch.write(
        "project/.pi/agents/project-covered.md",
        &agent("project-covered"),
    );
    // Not read by it: `~/.agents` and `<cwd>/.agents`.
    scratch.write("home/.agents/personal.md", &agent("personal"));
    scratch.write("project/.agents/local.md", &agent("local"));
    let env = scratch.env();
    let uncovered: Vec<String> = uncovered_agents(&env)
        .into_iter()
        .map(|agent| agent.name)
        .collect();
    assert_eq!(uncovered, ["personal", "local"]);

    let definitions: AgentDefinitions = serde_json::from_value(json!({
        "agents": [
            { "name": "covered", "description": null, "scope": "global", "model": null, "thinking": null, "mode": null, "tools": [], "toolsTruncated": false },
            { "name": "project-covered", "description": null, "scope": "project", "model": null, "thinking": null, "mode": null, "tools": [], "toolsTruncated": false }
        ],
        "truncated": false,
        "problems": { "invalid": 0, "notices": 0 },
        "subagentDefaults": { "model": null, "thinking": null, "mode": "task" },
        "defaultOrchestrator": { "status": "set", "model": "openai/gpt-5", "thinking": "high" }
    }))
    .unwrap();
    let names = reported_names(&definitions, Some(&env));
    // The same names the file discovery finds, from the Shell where it reads.
    assert_eq!(names, assignment_names(&discover_agents(&env)));
    assert!(names.iter().any(|name| name == "project-covered"));

    // Pi's default as the file read would give it; nothing unless it is set.
    assert_eq!(
        orchestrator_route(&definitions.default_orchestrator),
        Some(RouteEntry {
            model: Some("openai/gpt-5".into()),
            thinking: Some("high".into()),
            tier: None,
        })
    );
    let unset: DefaultOrchestrator =
        serde_json::from_value(json!({ "status": "missing" })).unwrap();
    assert_eq!(orchestrator_route(&unset), None);
}

#[test]
fn agents_that_say_where_they_came_from_are_the_whole_list() {
    let scratch = Scratch::new("sourced-agents");
    let agent = |name: &str| format!("---\nname: {name}\n---\n");
    // On disk, but a Shell that sends `source` already read these roots: the
    // answer is the list, so a stale or extra file here is never added.
    scratch.write("home/.agents/on-disk.md", &agent("on-disk"));
    scratch.write("project/.agents/also-on-disk.md", &agent("also-on-disk"));
    let env = scratch.env();
    let answer = |agents: Value| -> AgentDefinitions {
        serde_json::from_value(json!({
            "agents": agents,
            "truncated": false,
            "problems": { "invalid": 0, "notices": 0 },
            "subagentDefaults": { "model": null, "thinking": null, "mode": "task" },
            "defaultOrchestrator": { "status": "unset" }
        }))
        .unwrap()
    };
    let entry = |name: &str, scope: &str, source: Option<&str>| {
        let mut entry = json!({ "name": name, "description": null, "scope": scope, "model": null, "thinking": null, "mode": null, "tools": [], "toolsTruncated": false });
        if let Some(source) = source {
            entry["source"] = json!(source);
        }
        entry
    };

    let sourced = answer(json!([
        entry("explore", "global", Some("user")),
        entry("jd-judge-a", "global", Some("builtin")),
        entry("local", "project", Some("project")),
    ]));
    assert_eq!(
        reported_names(&sourced, Some(&env)),
        assignment_names_of(["jd-judge-a", "explore", "local"])
    );

    // One agent without `source` (or with a kind this app does not know)
    // makes it an older answer: the uncovered roots are read as before.
    for odd in [None, Some("plugin")] {
        let mixed = answer(json!([
            entry("explore", "global", Some("user")),
            entry("worker", "project", odd),
        ]));
        assert!(!mixed.lists_every_root(), "{odd:?}");
        assert_eq!(
            reported_names(&mixed, Some(&env)),
            assignment_names_of(["also-on-disk", "explore", "on-disk", "worker"]),
            "{odd:?}"
        );
    }
}

/// `list_agent_definitions` lists agents whose names `set_config` refuses to
/// route (`invalid_data` for the whole store). None is offered, so setting
/// every agent stays a write Gentle Shell takes.
#[test]
fn reported_agents_gentle_shell_cannot_route_are_not_offered() {
    let agent = |name: &str| json!({ "name": name, "description": null, "scope": "global", "source": "user", "model": null, "thinking": null, "mode": null, "tools": [], "toolsTruncated": false });
    let definitions: AgentDefinitions = serde_json::from_value(json!({
        "agents": [agent("exploring"), agent("ODD authorizing"), agent("revisión")],
        "truncated": false,
        "problems": { "invalid": 0, "notices": 0 },
        "subagentDefaults": { "model": null, "thinking": null, "mode": "task" },
        "defaultOrchestrator": { "status": "unset" }
    }))
    .unwrap();
    let names = reported_names(&definitions, None);
    assert!(names.iter().any(|name| name == "exploring"));

    let route = entry(Some("anthropic/opus"), Some("high"), None);
    let every = Routing(
        names
            .into_iter()
            .map(|name| (name, route.clone()))
            .collect(),
    );
    let file = create_profile(&bootstrap_profiles(&Routing::default()), "deep", every).unwrap();
    let (_, drops) = parse_profiles(&serialize_profiles(&file)).unwrap();
    assert_eq!(drops, Drops::default());
}

#[test]
fn publishing_toggles_the_repo_pin_layer_by_name() {
    let status = |repo: PinRead| PinStatus {
        local_path: PathBuf::from("<Git common dir>/gentle-ai/profile-pin.json"),
        repo_path: PathBuf::from(".pi/gentle-ai/profile.json"),
        local: PinRead::Missing,
        repo,
    };
    let (write, declared) = repo_pin_write(Some(&status(PinRead::Missing)), "team").unwrap();
    assert!(!declared);
    assert_eq!(write, ConfigWrite::pin(PinSource::Repo, "team"));
    assert_eq!(write.write_target(), ConfigWriteTarget::Repo);
    let (write, declared) =
        repo_pin_write(Some(&status(PinRead::Valid("team".into()))), "team").unwrap();
    assert!(
        declared,
        "publishing the declared profile again unpublishes it"
    );
    assert_eq!(write, ConfigWrite::clear_pin(PinSource::Repo));
    assert!(repo_pin_write(None, "team").is_err(), "outside a worktree");
}

/// Export opens in Gentle Shell's config home on this computer, so
/// `/gentle:profiles import` finds it, and nowhere before the homes are
/// resolved; only another machine's tab, which has none here, opens in the
/// home folder.
#[test]
fn export_opens_in_the_config_home_here_and_the_home_folder_only_for_a_remote_tab() {
    let config = std::path::Path::new("/config");
    let home = || Some(PathBuf::from("/home"));
    assert_eq!(
        export_folder(Some(config), false, home()),
        Some(config.to_path_buf())
    );
    assert_eq!(export_folder(None, false, home()), None, "not resolved yet");
    assert_eq!(export_folder(None, true, home()), home());
    assert_eq!(export_folder(None, true, None), None);
}

#[test]
fn direct_save_preserves_changes_to_other_profiles_saved_on_disk() {
    let scratch = Scratch::new("reread-save");
    let path = scratch.0.join("profiles.json");
    let team_old = Routing(vec![(
        "orchestrator".into(),
        entry(Some("openai/gpt-5"), Some("low"), None),
    )]);
    let fast_old = Routing(vec![(
        "orchestrator".into(),
        entry(Some("anthropic/haiku"), Some("low"), None),
    )]);
    let base = create_profile(&bootstrap_profiles(&Routing::default()), "team", team_old).unwrap();
    let base = create_profile(&base, "fast", fast_old).unwrap();
    write_atomic(&path, &serialize_profiles(&base)).unwrap();

    // Terminal session updates `team` and its workflow while gpui still holds `base`.
    let team_new = Routing(vec![(
        "orchestrator".into(),
        entry(Some("openai/gpt-6-sol"), Some("high"), None),
    )]);
    let on_disk = update_profile(&base, "team", team_new.clone()).unwrap();
    let on_disk =
        set_orchestrator_mode(&on_disk, "team", OrchestratorMode::FullDelegation).unwrap();
    let on_disk = set_controlled_engineering(&on_disk, "team", true).unwrap();
    write_atomic(&path, &serialize_profiles(&on_disk)).unwrap();

    // gpui saves edits to `fast` from its older `base`.
    let fast_new = Routing(vec![(
        "orchestrator".into(),
        entry(Some("anthropic/sonnet"), Some("medium"), None),
    )]);
    let merged = update_profiles_on_disk(
        &path,
        &base,
        &ProfileEdit::Save {
            name: "fast".into(),
            config: fast_new.clone(),
            mode: OrchestratorMode::Organic,
            controlled: false,
        },
    )
    .unwrap();

    let StoreRead::Valid(stored, _) = read_store(&path) else {
        panic!("expected valid profiles.json");
    };
    assert_eq!(merged, stored);
    assert_eq!(stored.get("team"), Some(&team_new));
    assert_eq!(
        stored.orchestrator_mode("team"),
        OrchestratorMode::FullDelegation
    );
    assert!(stored.controlled_engineering("team"));
    assert_eq!(stored.get("fast"), Some(&fast_new));
}

#[test]
fn direct_save_delete_and_import_reject_when_same_profile_changed_on_disk() {
    let scratch = Scratch::new("reread-conflict");
    let path = scratch.0.join("profiles.json");
    let team_old = Routing(vec![(
        "orchestrator".into(),
        entry(Some("openai/gpt-5"), Some("low"), None),
    )]);
    let base = create_profile(&bootstrap_profiles(&Routing::default()), "team", team_old).unwrap();
    write_atomic(&path, &serialize_profiles(&base)).unwrap();

    // Terminal session edits `team` in the meantime.
    let team_new = Routing(vec![(
        "orchestrator".into(),
        entry(Some("openai/gpt-6-sol"), Some("high"), None),
    )]);
    let on_disk = update_profile(&base, "team", team_new.clone()).unwrap();
    let disk_text = serialize_profiles(&on_disk);
    write_atomic(&path, &disk_text).unwrap();

    let gpui_edit = Routing(vec![(
        "orchestrator".into(),
        entry(Some("anthropic/opus"), Some("max"), None),
    )]);
    for edit in [
        ProfileEdit::Save {
            name: "team".into(),
            config: gpui_edit.clone(),
            mode: OrchestratorMode::Organic,
            controlled: false,
        },
        ProfileEdit::Delete {
            name: "team".into(),
        },
        ProfileEdit::Import {
            name: "team".into(),
            config: gpui_edit,
        },
        ProfileEdit::Rename {
            from: "team".into(),
            to: "team-renamed".into(),
        },
        ProfileEdit::Duplicate {
            from: "team".into(),
            to: "team-copy".into(),
        },
    ] {
        let Err(DiskWriteError::Conflict { latest }) = update_profiles_on_disk(&path, &base, &edit)
        else {
            panic!("expected conflict for {edit:?}");
        };
        assert_eq!(latest.get("team"), Some(&team_new));
        assert_eq!(fs::read_to_string(&path).unwrap(), disk_text);
    }

    // Creating a profile that another session already created, or deleting one
    // that another session just made active, also reports Conflict with latest.
    let mut active_team = base.clone();
    active_team.active = Some("team".into());
    let active_team = create_profile(&active_team, "other", Routing::default()).unwrap();
    write_atomic(&path, &serialize_profiles(&active_team)).unwrap();

    assert!(matches!(
        update_profiles_on_disk(
            &path,
            &base,
            &ProfileEdit::Create {
                name: "other".into(),
                config: Routing::default(),
            },
        ),
        Err(DiskWriteError::Conflict { latest }) if latest.has("other")
    ));
    assert!(matches!(
        update_profiles_on_disk(
            &path,
            &base,
            &ProfileEdit::Delete {
                name: "team".into(),
            },
        ),
        Err(DiskWriteError::Conflict { latest }) if latest.active.as_deref() == Some("team")
    ));
}

#[test]
fn direct_create_duplicate_rename_and_corrupt_file_preserve_external_changes() {
    let scratch = Scratch::new("reread-ops");
    let path = scratch.0.join("profiles.json");
    let base = create_profile(
        &bootstrap_profiles(&Routing::default()),
        "fast",
        Routing(vec![(
            "worker".into(),
            entry(Some("anthropic/haiku"), None, None),
        )]),
    )
    .unwrap();
    write_atomic(&path, &serialize_profiles(&base)).unwrap();

    // Terminal adds `extra` while gpui still holds `base`.
    let extra = Routing(vec![(
        "orchestrator".into(),
        entry(Some("openai/gpt-6-sol"), Some("high"), None),
    )]);
    let on_disk = create_profile(&base, "extra", extra.clone()).unwrap();
    write_atomic(&path, &serialize_profiles(&on_disk)).unwrap();

    let after_create = update_profiles_on_disk(
        &path,
        &base,
        &ProfileEdit::Create {
            name: "fresh".into(),
            config: Routing::default(),
        },
    )
    .unwrap();
    assert_eq!(after_create.get("extra"), Some(&extra));
    assert!(after_create.has("fresh"));

    let after_dup = update_profiles_on_disk(
        &path,
        &base,
        &ProfileEdit::Duplicate {
            from: "fast".into(),
            to: "fast-copy".into(),
        },
    )
    .unwrap();
    assert_eq!(after_dup.get("extra"), Some(&extra));
    assert!(after_dup.has("fast-copy"));

    // Terminal edits `extra` again before gpui renames `fast-copy` -> `fast-v2`.
    let extra_v2 = Routing(vec![(
        "orchestrator".into(),
        entry(Some("anthropic/opus"), Some("max"), None),
    )]);
    let on_disk_v2 = update_profile(&after_dup, "extra", extra_v2.clone()).unwrap();
    write_atomic(&path, &serialize_profiles(&on_disk_v2)).unwrap();

    let after_rename = update_profiles_on_disk(
        &path,
        &after_dup,
        &ProfileEdit::Rename {
            from: "fast-copy".into(),
            to: "fast-v2".into(),
        },
    )
    .unwrap();
    assert_eq!(after_rename.get("extra"), Some(&extra_v2));
    assert!(!after_rename.has("fast-copy"));
    assert!(after_rename.has("fast-v2"));

    // A corrupt profiles.json on disk is never overwritten.
    fs::write(&path, "{broken").unwrap();
    assert!(matches!(
        update_profiles_on_disk(
            &path,
            &base,
            &ProfileEdit::Create {
                name: "other".into(),
                config: Routing::default(),
            },
        ),
        Err(DiskWriteError::Failed(_))
    ));
    assert_eq!(fs::read_to_string(&path).unwrap(), "{broken");
}

#[test]
fn make_default_and_rollback_preserve_other_profiles_edited_on_disk() {
    let scratch = Scratch::new("reread-default");
    let env = scratch.env();
    fs::create_dir_all(&env.cwd).unwrap();
    scratch.write("agent/settings.json", r#"{"theme":"x"}"#);

    let team_old = Routing(vec![(
        "orchestrator".into(),
        entry(Some("openai/gpt-5"), Some("low"), None),
    )]);
    let fast = Routing(vec![(
        "orchestrator".into(),
        entry(Some("openai/gpt-6-sol"), Some("high"), None),
    )]);
    let stale = create_profile(&bootstrap_profiles(&Routing::default()), "team", team_old).unwrap();
    let mut stale = create_profile(&stale, "fast", fast).unwrap();
    stale.active = Some("current".into());
    write_atomic(&env.profiles_path(), &serialize_profiles(&stale)).unwrap();

    // Terminal updates `team` in profiles.json before gpui runs Make default on `fast`.
    let team_new = Routing(vec![(
        "orchestrator".into(),
        entry(Some("anthropic/opus"), Some("max"), None),
    )]);
    let on_disk = update_profile(&stale, "team", team_new.clone()).unwrap();
    write_atomic(&env.profiles_path(), &serialize_profiles(&on_disk)).unwrap();

    let fast_plan = plan_make_default(&env, &stale, "fast", stale.get("fast").unwrap());
    let MakeDefaultOutcome::Applied(outcome) = make_default(&env, &stale, &fast_plan).unwrap()
    else {
        panic!("expected Applied outcome");
    };
    assert_eq!(outcome.file.active.as_deref(), Some("fast"));
    assert_eq!(outcome.file.get("team"), Some(&team_new));
    let StoreRead::Valid(stored, _) = read_store(&env.profiles_path()) else {
        panic!("expected valid profiles.json");
    };
    assert_eq!(stored.active.as_deref(), Some("fast"));
    assert_eq!(stored.get("team"), Some(&team_new));

    // Rollback case: break settings.json so apply_orchestrator_settings fails
    // after claiming `active`; reverting must restore the previous active
    // marker without reverting `team` back to `stale`.
    let team_v3 = Routing(vec![(
        "orchestrator".into(),
        entry(Some("anthropic/sonnet"), Some("medium"), None),
    )]);
    let on_disk_v3 = update_profile(&stored, "team", team_v3.clone()).unwrap();
    write_atomic(&env.profiles_path(), &serialize_profiles(&on_disk_v3)).unwrap();
    scratch.write("agent/settings.json", "{broken");

    let team_plan = plan_make_default(&env, &on_disk_v3, "team", &team_v3);
    assert!(make_default(&env, &stale, &team_plan).is_err());
    let StoreRead::Valid(after_rollback, _) = read_store(&env.profiles_path()) else {
        panic!("expected valid profiles.json after rollback");
    };
    assert_eq!(after_rollback.active.as_deref(), Some("fast"));
    assert_eq!(after_rollback.get("team"), Some(&team_v3));
}

#[test]
fn make_default_rollback_keeps_a_default_another_session_claimed() {
    let scratch = Scratch::new("rollback-claimed-elsewhere");
    let path = scratch.env().profiles_path();
    let file = create_profile(
        &bootstrap_profiles(&Routing::default()),
        "fast",
        Routing::default(),
    )
    .unwrap();
    let file = create_profile(&file, "team", Routing::default()).unwrap();

    // Still our claim: the previous default comes back.
    let mut claimed = file.clone();
    claimed.active = Some("fast".into());
    write_atomic(&path, &serialize_profiles(&claimed)).unwrap();
    assert!(restore_active_marker(&path, "fast", Some("current")).unwrap());
    let StoreRead::Valid(restored, _) = read_store(&path) else {
        panic!("expected valid profiles.json");
    };
    assert_eq!(restored.active.as_deref(), Some("current"));

    // The terminal made `team` the default while the apply ran: keep it.
    let mut elsewhere = file.clone();
    elsewhere.active = Some("team".into());
    let text = serialize_profiles(&elsewhere);
    write_atomic(&path, &text).unwrap();
    assert!(!restore_active_marker(&path, "fast", Some("current")).unwrap());
    assert_eq!(fs::read_to_string(&path).unwrap(), text);

    // A file broken meanwhile is never replaced by an older copy.
    fs::write(&path, "{broken").unwrap();
    assert!(!restore_active_marker(&path, "fast", Some("current")).unwrap());
    assert_eq!(fs::read_to_string(&path).unwrap(), "{broken");
}

#[test]
fn make_default_reconfirms_when_target_profile_changed_on_disk() {
    let scratch = Scratch::new("reconfirm-routing");
    let env = scratch.env();
    fs::create_dir_all(&env.cwd).unwrap();
    scratch.write("agent/settings.json", r#"{"theme":"x"}"#);

    let worker_v1 = Routing(vec![(
        "worker".into(),
        entry(Some("anthropic/opus"), Some("max"), None),
    )]);
    let screen = create_profile(
        &bootstrap_profiles(&Routing::default()),
        "team",
        worker_v1.clone(),
    )
    .unwrap();
    write_atomic(&env.profiles_path(), &serialize_profiles(&screen)).unwrap();

    // Confirmation is planned while `team` still has worker routes.
    let plan = plan_make_default(&env, &screen, "team", &worker_v1);
    assert!(!plan.pinned);

    // Another session empties `team` before the user clicks Apply.
    let emptied = update_profile(&screen, "team", Routing::default()).unwrap();
    write_atomic(&env.profiles_path(), &serialize_profiles(&emptied)).unwrap();

    let MakeDefaultOutcome::Reconfirm {
        file,
        plan: refreshed,
        ..
    } = make_default(&env, &screen, &plan).unwrap()
    else {
        panic!("expected Reconfirm when target profile routing changed on disk");
    };
    assert_eq!(file.get("team"), Some(&Routing::default()));
    assert_eq!(refreshed.confirmed_config, Routing::default());
    assert!(
        !env.models_path().exists(),
        "no models.json written before reconfirm"
    );
    let StoreRead::Valid(stored, _) = read_store(&env.profiles_path()) else {
        panic!("expected valid profiles.json");
    };
    assert_eq!(
        stored.active, screen.active,
        "active marker untouched before reconfirm"
    );

    // Re-running with the refreshed plan applies cleanly.
    let MakeDefaultOutcome::Applied(outcome) = make_default(&env, &file, &refreshed).unwrap()
    else {
        panic!("expected Applied after reconfirmation");
    };
    assert_eq!(outcome.file.active.as_deref(), Some("team"));
}

#[test]
fn make_default_reconfirms_when_repo_scoped_plan_becomes_global() {
    let scratch = Scratch::new("reconfirm-scope");
    let env = scratch.env();
    fs::create_dir_all(&env.cwd).unwrap();
    // Pin discovery ignores an inherited repository location; so must this
    // init, or it writes wherever `GIT_DIR` points instead of the scratch.
    let init = std::process::Command::new("git")
        .args(["init", "-q"])
        .current_dir(&env.cwd)
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE")
        .env_remove("GIT_COMMON_DIR")
        .env_remove("GIT_INDEX_FILE")
        .status()
        .unwrap();
    assert!(init.success(), "git init failed");
    scratch.write("agent/settings.json", r#"{"theme":"x"}"#);

    let fast = Routing(vec![(
        "orchestrator".into(),
        entry(Some("openai/gpt-6-sol"), Some("high"), None),
    )]);
    let screen = create_profile(
        &bootstrap_profiles(&Routing::default()),
        "team",
        Routing::default(),
    )
    .unwrap();
    let screen = create_profile(&screen, "fast", fast.clone()).unwrap();
    write_atomic(&env.profiles_path(), &serialize_profiles(&screen)).unwrap();

    // Local pin names `team`, so planning produces a repo-scoped confirmation.
    let local_pin = env
        .cwd
        .join(".git")
        .join("gentle-ai")
        .join("profile-pin.json");
    write_pin(&local_pin, "team").unwrap();
    let plan = plan_make_default(&env, &screen, "fast", &fast);
    assert!(plan.pinned, "expected clone-only confirmation");

    // Another session deletes `team`, turning the local pin stale.
    let without_team = delete_profile(&screen, "team").unwrap();
    write_atomic(&env.profiles_path(), &serialize_profiles(&without_team)).unwrap();

    let MakeDefaultOutcome::Reconfirm {
        file,
        plan: refreshed,
        ..
    } = make_default(&env, &screen, &plan).unwrap()
    else {
        panic!("expected Reconfirm when scope changed from repo-scoped to global");
    };
    assert!(
        !refreshed.pinned,
        "refreshed plan must reflect global scope"
    );
    assert_eq!(file.get("team"), None);
    assert!(!env.models_path().exists(), "no global models.json written");
    assert_eq!(
        fs::read_to_string(env.settings_path()).unwrap(),
        r#"{"theme":"x"}"#,
        "settings.json untouched"
    );
    let StoreRead::Valid(stored, _) = read_store(&env.profiles_path()) else {
        panic!("expected valid profiles.json");
    };
    assert_eq!(
        stored.active, screen.active,
        "global active marker untouched"
    );
}

#[test]
fn make_default_rollback_restores_applied_routing_not_unapplied_disk_definition() {
    let scratch = Scratch::new("rollback-applied");
    let env = scratch.env();
    fs::create_dir_all(&env.cwd).unwrap();
    let worker = scratch.write(
        "agent/agents/worker.md",
        "---\nname: worker\ndescription: w\nmodel: old/model\n---\nbody\n",
    );
    scratch.write("agent/settings.json", r#"{"theme":"x"}"#);

    let routing_a = Routing(vec![(
        "worker".into(),
        entry(Some("anthropic/sonnet"), Some("medium"), None),
    )]);
    let routing_b = Routing(vec![(
        "worker".into(),
        entry(Some("openai/gpt-5"), Some("low"), None),
    )]);
    let fast = Routing(vec![
        (
            "orchestrator".into(),
            entry(Some("openai/gpt-6-sol"), Some("high"), None),
        ),
        (
            "worker".into(),
            entry(Some("anthropic/opus"), Some("max"), None),
        ),
    ]);
    let file = create_profile(
        &bootstrap_profiles(&Routing::default()),
        "team",
        routing_a.clone(),
    )
    .unwrap();
    let file = create_profile(&file, "fast", fast.clone()).unwrap();
    write_atomic(&env.profiles_path(), &serialize_profiles(&file)).unwrap();

    // Apply `team` with routing A so models.json and worker.md hold A.
    let plan_team = plan_make_default(&env, &file, "team", &routing_a);
    let MakeDefaultOutcome::Applied(applied_team) = make_default(&env, &file, &plan_team).unwrap()
    else {
        panic!("expected Applied for team");
    };

    // Save routing B for `team` on disk WITHOUT applying it.
    let saved_b = update_profile(&applied_team.file, "team", routing_b.clone()).unwrap();
    write_atomic(&env.profiles_path(), &serialize_profiles(&saved_b)).unwrap();
    // The terminal saves routing C in models.json without materializing it,
    // so the saved and materialized worker routes differ.
    let saved_c = r#"{"worker":{"model":"google/gemini","thinking":"high"}}"#;
    scratch.write("config/models.json", saved_c);

    // Break settings.json and try to make `fast` default -> rollback triggers.
    scratch.write("agent/settings.json", "{broken");
    let plan_fast = plan_make_default(&env, &saved_b, "fast", &fast);
    let err = make_default(&env, &saved_b, &plan_fast).unwrap_err();
    assert!(err.contains("Restored: routing and active marker"), "{err}");

    // Rollback restores each file as it was: models.json still saves C and
    // worker.md still holds A (what was applied), never B.
    assert_eq!(fs::read_to_string(env.models_path()).unwrap(), saved_c);
    assert_eq!(
        fs::read_to_string(&worker).unwrap(),
        "---\nname: worker\ndescription: w\nmodel: anthropic/sonnet\nthinking: medium\n---\nbody\n"
    );
    let StoreRead::Valid(stored, _) = read_store(&env.profiles_path()) else {
        panic!("expected valid profiles.json");
    };
    assert_eq!(stored.active.as_deref(), Some("team"));
    assert_eq!(
        stored.get("team"),
        Some(&routing_b),
        "unapplied disk edit survives"
    );
}

#[test]
fn make_default_rollback_without_prior_models_json_removes_the_routing_it_wrote() {
    let scratch = Scratch::new("rollback-no-models");
    let env = scratch.env();
    fs::create_dir_all(&env.cwd).unwrap();
    let original_worker = "---\nname: worker\ndescription: w\nmodel: old/model\n---\nbody\n";
    let worker = scratch.write("agent/agents/worker.md", original_worker);
    scratch.write("agent/settings.json", "{broken");

    let unapplied_team = Routing(vec![(
        "worker".into(),
        entry(Some("openai/gpt-5"), Some("low"), None),
    )]);
    let fast = Routing(vec![
        (
            "orchestrator".into(),
            entry(Some("openai/gpt-6-sol"), Some("high"), None),
        ),
        (
            "worker".into(),
            entry(Some("anthropic/opus"), Some("max"), None),
        ),
    ]);
    let mut file = create_profile(
        &bootstrap_profiles(&Routing::default()),
        "team",
        unapplied_team,
    )
    .unwrap();
    file = create_profile(&file, "fast", fast.clone()).unwrap();
    file.active = Some("team".into());
    write_atomic(&env.profiles_path(), &serialize_profiles(&file)).unwrap();

    // Note: no models.json exists yet.
    let plan_fast = plan_make_default(&env, &file, "fast", &fast);
    let err = make_default(&env, &file, &plan_fast).unwrap_err();
    assert!(
        err.contains("Restored: routing and active marker."),
        "{err}"
    );
    assert!(
        !env.models_path().exists(),
        "the models.json this apply created is removed"
    );
    assert_eq!(fs::read_to_string(&worker).unwrap(), original_worker);
    let StoreRead::Valid(stored, _) = read_store(&env.profiles_path()) else {
        panic!("expected valid profiles.json");
    };
    assert_eq!(stored.active.as_deref(), Some("team"));
}

#[test]
fn make_default_hands_back_the_fresh_file_when_the_profile_was_deleted() {
    let scratch = Scratch::new("deleted-before-apply");
    let env = scratch.env();
    fs::create_dir_all(&env.cwd).unwrap();
    let fast = Routing(vec![(
        "orchestrator".into(),
        entry(Some("openai/gpt-6-sol"), Some("high"), None),
    )]);
    let screen = create_profile(
        &bootstrap_profiles(&Routing::default()),
        "fast",
        fast.clone(),
    )
    .unwrap();
    write_atomic(&env.profiles_path(), &serialize_profiles(&screen)).unwrap();
    let plan = plan_make_default(&env, &screen, "fast", &fast);

    // The terminal deletes `fast` before the user clicks Apply.
    let without_fast = delete_profile(&screen, "fast").unwrap();
    let text = serialize_profiles(&without_fast);
    write_atomic(&env.profiles_path(), &text).unwrap();

    let MakeDefaultOutcome::Missing { file, message } = make_default(&env, &screen, &plan).unwrap()
    else {
        panic!("expected Missing when the confirmed profile was deleted on disk");
    };
    assert!(
        message.contains("Profile does not exist: fast"),
        "{message}"
    );
    assert!(!file.has("fast"), "the screen adopts the file without it");
    assert_eq!(fs::read_to_string(env.profiles_path()).unwrap(), text);
    assert!(!env.models_path().exists());
}

#[test]
fn make_default_reconfirms_when_the_shown_routing_diff_changed() {
    let scratch = Scratch::new("reconfirm-global-routing");
    let env = scratch.env();
    fs::create_dir_all(&env.cwd).unwrap();
    scratch.write(
        "agent/agents/worker.md",
        "---\nname: worker\ndescription: w\n---\nbody\n",
    );
    scratch.write("agent/settings.json", r#"{"theme":"x"}"#);
    let team = Routing(vec![(
        "worker".into(),
        entry(Some("anthropic/opus"), Some("max"), None),
    )]);
    let screen = create_profile(
        &bootstrap_profiles(&Routing::default()),
        "team",
        team.clone(),
    )
    .unwrap();
    write_atomic(&env.profiles_path(), &serialize_profiles(&screen)).unwrap();
    scratch.write(
        "config/models.json",
        r#"{"worker":{"model":"anthropic/opus","thinking":"max"}}"#,
    );
    let plan = plan_make_default(&env, &screen, "team", &team);
    assert!(
        plan.lines.iter().any(|l| l.contains("already match")),
        "{:?}",
        plan.lines
    );

    // The terminal routes the worker elsewhere before the user clicks Apply.
    let terminal = r#"{"worker":{"model":"openai/gpt-5","thinking":"low"}}"#;
    scratch.write("config/models.json", terminal);

    let MakeDefaultOutcome::Reconfirm {
        plan: refreshed, ..
    } = make_default(&env, &screen, &plan).unwrap()
    else {
        panic!("expected Reconfirm when the routing the dialog compared against changed");
    };
    assert!(
        refreshed
            .lines
            .iter()
            .any(|l| l.contains("worker: openai/gpt-5")),
        "{:?}",
        refreshed.lines
    );
    assert_eq!(fs::read_to_string(env.models_path()).unwrap(), terminal);

    // The refreshed plan still matches the disk: it applies.
    let MakeDefaultOutcome::Applied(_) = make_default(&env, &screen, &refreshed).unwrap() else {
        panic!("expected Applied after reconfirmation");
    };
}
