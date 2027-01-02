//! Reading the user's Gentle Shell configuration: its files, from the same
//! homes the launcher uses, plus the launcher's own read-only probes.

use std::path::{Path, PathBuf};

use gpui_kit::App;
use serde_json::Value;

use super::background::{BackgroundPolicy, resolve_background_policy};
use crate::shared::language;

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Snapshot {
    pub home_mode: String,
    pub agent: PathBuf,
    pub config: PathBuf,
    pub launcher: Option<PathBuf>,
    pub versions: Vec<String>,
    pub default_model: Option<String>,
    pub default_thinking: Option<String>,
    pub enabled_models: Vec<String>,
    pub theme: Option<String>,
    pub packages: Vec<Package>,
    pub extensions: Vec<String>,
    pub sign_ins: Vec<(String, String)>,
    pub custom_providers: Vec<String>,
    pub mcp_servers: Vec<String>,
    pub permission_mode: Option<String>,
    pub persona: Option<String>,
    pub active_profile: Option<String>,
    pub profiles: Vec<String>,
    pub background_subagents: BackgroundPolicy,
    /// The user's `banner.json`, in words where the screen draws it.
    pub banner: Option<Value>,
    pub bridge_plan: Option<String>,
    /// Gentle Shell's Claude accounts and the profiles bound to each, from
    /// `claude-profile-accounts.json` (names only); `None` without the file.
    pub claude_accounts: Option<
        Result<gentle_core::profiles::ClaudeAccounts, gentle_core::profiles::AccountsProblem>,
    >,
    pub claude_code: Option<super::claude::ClaudeAuth>,
    /// A newer Gentle Shell release, checked as the launcher's startup does
    /// (only when the active tab's Shell does not report its update status).
    pub update: Option<crate::features::updates::UpdateOffer>,
    /// gentle-ai manages this install, and updates it itself.
    pub managed: bool,
    /// As [`Probed::installs`].
    pub installs: Option<(pi_rpc::shell_choice::Installs, Option<(String, String)>)>,
    /// The release "Skip this version" set aside.
    pub skipped_release: Option<String>,
    /// A newer Engram release than the one the app runs.
    pub engram_update: Option<crate::features::updates::UpdateOffer>,
}

impl Snapshot {
    /// `source` is among the packages, whatever version either names.
    pub(super) fn has_package(&self, source: &str) -> bool {
        self.packages
            .iter()
            .any(|p| npm_name(&p.source) == npm_name(source))
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Package {
    pub source: String,
    pub version: Option<String>,
}

pub(super) fn read_json(path: &Path) -> Option<Value> {
    serde_json::from_str(&std::fs::read_to_string(path).ok()?).ok()
}

/// `npm:@scope/name@1.2` → `@scope/name`.
pub fn npm_name(source: &str) -> Option<&str> {
    let spec = source.strip_prefix("npm:")?;
    let cut = if let Some(rest) = spec.strip_prefix('@') {
        rest.find('@').map(|i| i + 1)
    } else {
        spec.find('@')
    };
    Some(match cut {
        Some(i) => &spec[..i],
        None => spec,
    })
}

/// `pink · rose on · text on`: a `banner.json` (or Gentle Shell's `banner`
/// store) in words, defaults where a setting is missing. The color and the two
/// flags keep the names their own file gives them.
pub(super) fn describe_banner(banner: &Value, cx: &App) -> String {
    let on = language::text(cx, "settings.appearance.terminal.banner_on");
    let off = language::text(cx, "settings.appearance.terminal.banner_off");
    let on_off = |value: &Value| {
        if *value == false {
            off.as_str()
        } else {
            on.as_str()
        }
    };
    format!(
        "{} · rose {} · text {}",
        banner["color"].as_str().unwrap_or("pink"),
        on_off(&banner["showRose"]),
        on_off(&banner["showTextLogo"]),
    )
}

/// Everything readable without running anything but `--version`.
pub fn read_snapshot(agent: &Path, config: &Path, cwd: &Path) -> Snapshot {
    let settings = read_json(&agent.join("settings.json")).unwrap_or(Value::Null);
    let str_of = |v: &Value| v.as_str().map(str::to_string);
    let packages = settings["packages"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|p| p.as_str().or(p["source"].as_str()))
        .map(|source| Package {
            source: source.to_string(),
            version: npm_name(source).and_then(|name| {
                read_json(
                    &agent
                        .join("npm")
                        .join("node_modules")
                        .join(name)
                        .join("package.json"),
                )
                .and_then(|p| p["version"].as_str().map(str::to_string))
            }),
        })
        .collect();
    let sign_ins = read_json(&agent.join("auth.json"))
        .and_then(|v| v.as_object().cloned())
        .map(|o| {
            o.into_iter()
                .map(|(k, v)| (k, v["type"].as_str().unwrap_or("?").to_string()))
                .collect()
        })
        .unwrap_or_default();
    let keys = |v: Option<Value>, field: &str| -> Vec<String> {
        v.and_then(|v| v[field].as_object().map(|o| o.keys().cloned().collect()))
            .unwrap_or_default()
    };
    let profiles_file = read_json(&config.join("profiles.json"));
    let persona = read_json(&cwd.join(".pi").join("gentle-ai").join("persona.json"))
        .or_else(|| read_json(&config.join("persona.json")))
        .and_then(|v| str_of(&v["mode"]));
    let background = resolve_background_policy(
        cwd,
        config,
        std::env::var("GENTLE_PI_BACKGROUND_SUBAGENTS")
            .ok()
            .as_deref(),
    );
    let banner = read_json(&config.join("banner.json"));
    Snapshot {
        home_mode: String::new(),
        agent: agent.to_path_buf(),
        config: config.to_path_buf(),
        launcher: None,
        versions: Vec::new(),
        default_model: gentle_core::agent_settings::default_model(&settings)
            .map(|model| model.to_string()),
        default_thinking: str_of(&settings["defaultThinkingLevel"]),
        enabled_models: settings["enabledModels"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(&str_of)
            .collect(),
        theme: str_of(&settings["theme"]),
        packages,
        extensions: settings["extensions"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(&str_of)
            .collect(),
        sign_ins,
        custom_providers: keys(read_json(&agent.join("models.json")), "providers"),
        mcp_servers: keys(read_json(&agent.join("mcp.json")), "mcpServers"),
        permission_mode: read_json(&config.join("permission-mode.json"))
            .and_then(|v| str_of(&v["mode"])),
        persona,
        active_profile: profiles_file.as_ref().and_then(|v| str_of(&v["active"])),
        profiles: keys(profiles_file, "profiles"),
        background_subagents: background,
        banner,
        bridge_plan: read_json(&agent.join("claude-bridge.json"))
            .and_then(|v| str_of(&v["provider"]["plan"])),
        claude_accounts: crate::features::profiles::read_claude_accounts(agent),
        claude_code: None,
        update: None,
        managed: false,
        installs: None,
        skipped_release: None,
        engram_update: None,
    }
}

/// What the launcher's own read-only probes say, filled into a [`Snapshot`]
/// after its files are read.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Probed {
    pub home_mode: String,
    pub launcher: Option<PathBuf>,
    pub versions: Vec<String>,
    /// gentle-ai manages this install, and updates it itself.
    pub managed: bool,
    /// The two Gentle Shells of this computer, when it has two and its agents
    /// run here, and both versions when the one in use is older.
    pub installs: Option<(pi_rpc::shell_choice::Installs, Option<(String, String)>)>,
}

impl Snapshot {
    pub(super) fn adopt_probe(&mut self, probed: Probed) {
        self.home_mode = probed.home_mode;
        self.launcher = probed.launcher;
        self.versions = probed.versions;
        self.managed = probed.managed;
        self.installs = probed.installs;
    }

    /// Keep what `previous`'s slower checks found while this read's own run
    /// (a reload shows the last answers, not loading states, meanwhile).
    pub(super) fn keep_checks_of(&mut self, previous: &Snapshot, npm_updates: bool) {
        self.home_mode = previous.home_mode.clone();
        self.launcher = previous.launcher.clone();
        self.versions = previous.versions.clone();
        self.managed = previous.managed;
        self.installs = previous.installs.clone();
        self.claude_code = previous.claude_code.clone();
        if npm_updates {
            self.update = previous.update.clone();
        }
        self.engram_update = previous.engram_update.clone();
    }
}

/// Runs the launcher's own read-only probes: `--version` and the home mode.
pub(super) fn probe(spec: &pi_rpc::LaunchSpec, probed: &mut Probed) {
    probed.launcher = Some(spec.launcher.clone());
    if let Some(text) = pi_rpc::version_output(spec) {
        for line in text.lines() {
            if let Some(mode) = line.strip_prefix("home ") {
                probed.home_mode = mode.to_string();
            } else if !line.trim().is_empty() {
                probed.versions.push(line.trim().to_string());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::claude::save_bridge_plan;
    use super::{Probed, Snapshot, npm_name, read_snapshot};
    use crate::features::updates::UpdateOffer;
    use std::path::PathBuf;

    #[test]
    fn a_reload_keeps_the_last_checks_until_its_own_arrive() {
        let offer = UpdateOffer {
            current: "1.0.0".into(),
            latest: "1.1.0".into(),
            notes_url: String::new(),
        };
        let previous = Snapshot {
            home_mode: "isolated".into(),
            launcher: Some(PathBuf::from("/bin/gentle-shell")),
            versions: vec!["gentle-shell 1.0.0".into()],
            managed: true,
            claude_code: Some(super::super::claude::ClaudeAuth::SignedIn(
                "claude.ai".into(),
            )),
            update: Some(offer.clone()),
            engram_update: Some(offer.clone()),
            ..Snapshot::default()
        };

        let mut reread = Snapshot::default();
        reread.keep_checks_of(&previous, false);
        assert_eq!(reread.home_mode, "isolated");
        assert_eq!(reread.launcher, previous.launcher);
        assert_eq!(reread.versions, previous.versions);
        assert!(reread.managed);
        assert_eq!(reread.claude_code, previous.claude_code);
        assert_eq!(reread.update, None, "the npm path is not in use");
        assert_eq!(reread.engram_update, Some(offer.clone()));

        let mut npm = Snapshot::default();
        npm.keep_checks_of(&previous, true);
        assert_eq!(npm.update, Some(offer));

        reread.adopt_probe(Probed::default());
        assert_eq!(reread.launcher, None);
        assert!(!reread.managed);
        assert!(reread.versions.is_empty());
        assert_eq!(reread.claude_code, previous.claude_code);
    }

    #[test]
    fn npm_names_drop_versions() {
        assert_eq!(npm_name("npm:pi-claude-bridge"), Some("pi-claude-bridge"));
        assert_eq!(npm_name("npm:pi-web-access@0.47.0"), Some("pi-web-access"));
        assert_eq!(npm_name("npm:@scope/tool@1"), Some("@scope/tool"));
        assert_eq!(npm_name("git:github.com/a/b"), None);
    }

    #[test]
    fn snapshot_reads_existing_configuration() {
        let root = std::env::temp_dir().join(format!("gs-settings-test-{}", std::process::id()));
        let (agent, config) = (root.join("agent"), root.join("gentle-ai"));
        std::fs::create_dir_all(agent.join("npm/node_modules/pi-claude-bridge")).unwrap();
        std::fs::create_dir_all(&config).unwrap();
        std::fs::write(
            agent.join("settings.json"),
            r#"{"defaultProvider":"claude-bridge","defaultModel":"claude-opus-5-5","packages":["npm:pi-claude-bridge",{"source":"npm:pi-btw"}]}"#,
        )
        .unwrap();
        std::fs::write(
            agent.join("npm/node_modules/pi-claude-bridge/package.json"),
            r#"{"version":"0.10.0"}"#,
        )
        .unwrap();
        std::fs::write(
            agent.join("auth.json"),
            r#"{"anthropic":{"type":"oauth","access":"secret"}}"#,
        )
        .unwrap();
        std::fs::write(
            config.join("profiles.json"),
            r#"{"active":"claude","profiles":{"claude":{},"current":{}}}"#,
        )
        .unwrap();
        std::fs::write(
            config.join("permission-mode.json"),
            r#"{"schema":"gentle-pi.permission-mode/v1","mode":"yolo"}"#,
        )
        .unwrap();
        save_bridge_plan(&agent, "max").unwrap();

        let s = read_snapshot(&agent, &config, &root);
        assert_eq!(
            s.default_model.as_deref(),
            Some("claude-bridge/claude-opus-5-5")
        );
        assert_eq!(s.packages.len(), 2);
        assert_eq!(s.packages[0].version.as_deref(), Some("0.10.0"));
        assert_eq!(
            s.sign_ins,
            vec![("anthropic".to_string(), "oauth".to_string())],
            "types only, never secrets"
        );
        assert_eq!(s.active_profile.as_deref(), Some("claude"));
        assert_eq!(s.permission_mode.as_deref(), Some("yolo"));
        assert_eq!(s.bridge_plan.as_deref(), Some("max"));
        std::fs::remove_dir_all(root).unwrap();
    }
}
