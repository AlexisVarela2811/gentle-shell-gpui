//! Setup's checks when agents run in a backend (a WSL distro, a VM, a
//! container): Node.js, Gentle Shell, its setup, a provider, git and the
//! optional pieces are looked for there, never on this computer. Fixes are
//! commands for a terminal, which opens in the backend too.

use gentle_core::backend::Backend;
use serde_json::Value;

use super::gentle::{self, BRIDGE, Marker};
use super::probe::{parse_version, show_version};
use super::{Check, CheckId, Fix, Log, MIN_NODE, Status, Words, extras, fetch, meta};
use crate::features::backend;

/// The backend agents run in, when they don't run on this computer.
pub(super) fn backend() -> Option<Backend> {
    Some(backend::saved()).filter(|choice| *choice != Backend::Local)
}

/// What `engram version` prints in `choice`.
pub(super) fn engram_version_text(choice: &Backend) -> Option<String> {
    run(choice, "engram", &["version"])
}

/// Where Engram goes in a backend: over the one there when it can be
/// written, else a folder of the user's own on the PATH, else
/// `/usr/local/bin` when it can be written (root in a container), else
/// `~/.local/bin` (which Ubuntu's login profile adds once it exists).
const ENGRAM_TARGET: &str = r#"e="$(command -v engram 2>/dev/null)"; if [ -n "$e" ] && [ -w "$e" ]; then echo "$e"; exit 0; fi; for d in "$HOME/.local/bin" "$HOME/bin" "$HOME/go/bin"; do case ":$PATH:" in *":$d:"*) echo "$d/engram"; exit 0;; esac; done; if [ -w /usr/local/bin ]; then echo /usr/local/bin/engram; exit 0; fi; echo "$HOME/.local/bin/engram""#;

/// The latest Engram release for `choice`'s machine, downloaded and
/// verified here and copied there. The version it runs afterwards.
pub(super) fn install_engram(choice: &Backend, log: &Log, words: &Words) -> Result<String, String> {
    let label = choice.label();
    let arch = backend::arch(choice).ok_or_else(|| {
        format!(
            "{} {label}{}",
            words.remote_no_arch_prefix, words.remote_no_arch_suffix
        )
    })?;
    let (_staging, found, version) = fetch::download_engram("linux", arch, log, words)?;
    let there = run(choice, "sh", &["-c", ENGRAM_TARGET])
        .map(|out| out.trim().to_string())
        .filter(|path| path.starts_with('/'))
        .ok_or_else(|| format!("{} {label}.", words.remote_no_folder))?;
    log(format!(
        "{} {version} {} {there} {} {label}…",
        words.remote_copying, words.remote_to, words.remote_in
    ));
    backend::put_file(choice, &found, &there, true)?;
    backend::forget_paths();
    let text = engram_version_text(choice).ok_or_else(|| {
        format!(
            "{} {there}{}",
            words.remote_engram_no_run_prefix, words.remote_engram_no_run_suffix
        )
    })?;
    extras::engram_version_of(&text).ok_or_else(|| {
        format!(
            "{} {there}{} {text}",
            words.remote_engram_no_run_prefix, words.remote_engram_says
        )
    })
}

/// Node.js 22 through nvm, which needs only curl and no admin rights.
const INSTALL_NODE: &str = r#"curl -fsSL https://raw.githubusercontent.com/nvm-sh/nvm/v0.40.3/install.sh | bash && . "$HOME/.nvm/nvm.sh" && nvm install 22"#;

/// `npm install -g <package>`, into `~/.local` when npm's global prefix
/// isn't the user's (a distro's Node puts it in root-owned `/usr/local`;
/// Ubuntu's login profile puts `~/.local/bin` on the PATH).
fn npm_global(package: &str) -> String {
    format!(
        r#"p="$(npm prefix -g)"; if [ -w "$p/lib/node_modules" ] || [ -w "$p/lib" ]; then npm install -g {package}; else npm install -g --prefix "$HOME/.local" {package}; fi"#
    )
}

/// Blocking: every check, run in `choice`.
pub(super) fn run_checks(choice: &Backend, words: &Words) -> Vec<Check> {
    // What the user installed in a terminal there since the last look.
    backend::forget_paths();
    let label = choice.label();
    let launcher = gentle::launcher();
    let shell_path = backend::own_shell(choice);
    let managed = backend::managed_install(choice);
    let version = launcher.as_ref().ok().and_then(|l| l.version.clone());
    let home = managed
        .as_ref()
        .map(pi_rpc::ManagedInstall::agent_there)
        .or_else(|| {
            let dir = version.as_ref()?.home_dir.as_ref()?;
            Some(dir.to_string_lossy().into_owned())
        });
    backend::use_home(choice, home.as_deref());
    let read_json = |path: &str| {
        backend::read(choice, path).and_then(|text| serde_json::from_str::<Value>(&text).ok())
    };
    let agent_file = |name: &str| {
        home.as_deref()
            .and_then(|h| read_json(&format!("{h}/{name}")))
    };
    let settings = agent_file("settings.json").unwrap_or(Value::Null);
    let bridge = gentle::settings_list(&settings, BRIDGE).then(|| {
        agent_file(&format!("npm/node_modules/{BRIDGE}/package.json"))
            .map(|p| p["version"].as_str().unwrap_or("?").to_string())
    });
    let claude = run(choice, "claude", &["auth", "status"])
        .map(|out| serde_json::from_str::<Value>(out.trim()).is_ok_and(|v| v["loggedIn"] == true));
    let ids = [
        CheckId::Node,
        CheckId::GentleShell,
        CheckId::Setup,
        CheckId::Provider,
        CheckId::Git,
        CheckId::Engram,
    ];
    ids.into_iter()
        .map(|id| {
            let (status, fix) = match id {
                CheckId::Node => node(choice, &label, words),
                CheckId::GentleShell => {
                    gentle_shell(&launcher, shell_path.as_deref(), &label, words)
                }
                CheckId::Setup => setup(
                    choice,
                    managed.as_ref(),
                    version.as_ref(),
                    home.as_deref(),
                    &settings,
                    words,
                ),
                CheckId::Provider => {
                    let mut found = keys(agent_file("auth.json"), None);
                    found.extend(keys(agent_file("models.json"), Some("providers")));
                    if !found.is_empty() {
                        (
                            Status::Ok(format!(
                                "{} {}",
                                words.provider_signed_in,
                                found.join(", ")
                            )),
                            Fix::None,
                        )
                    } else if bridge.as_ref().is_some_and(Option::is_some) && claude == Some(true) {
                        (Status::Ok(words.provider_claude_sign_in.clone()), Fix::None)
                    } else {
                        (
                            Status::Missing(words.remote_provider_none.clone()),
                            terminal("gentle-shell"),
                        )
                    }
                }
                CheckId::Git => match run(choice, "git", &["--version"]) {
                    Some(text) => (
                        Status::Ok(format!(
                            "Git {}",
                            text.trim().trim_start_matches("git version ")
                        )),
                        Fix::None,
                    ),
                    None => (
                        Status::Missing(format!("{} {label}", words.remote_git_missing)),
                        Fix::None,
                    ),
                },
                CheckId::Engram => match engram_version_text(choice) {
                    Some(text) => extras::engram_status(&text, words),
                    None => (
                        Status::Missing(format!("{} {label}", words.remote_engram_missing)),
                        Fix::Auto,
                    ),
                },
                // Go builds Gentle AI on Windows itself; a backend's setup brings its own.
                CheckId::Go => (Status::Ok(words.remote_go_not_needed.clone()), Fix::None),
            };
            let (status, fix) = if managed.is_some() {
                super::for_managed_install(id, status, fix, words)
            } else {
                (status, fix)
            };
            let (title, summary, need) = meta(id);
            Check {
                id,
                title,
                summary,
                need,
                status,
                fix,
                subscriptions: Vec::new(),
                unchecked: None,
            }
        })
        .collect()
}

/// `program args` in `choice`: its output when it succeeded.
fn run(choice: &Backend, program: &str, args: &[&str]) -> Option<String> {
    backend::run(choice, program, args)
        .filter(|(ok, _)| *ok)
        .map(|(_, out)| out)
}

fn terminal(command: &str) -> Fix {
    Fix::Terminal(command.to_string())
}

fn node(choice: &Backend, label: &str, words: &Words) -> (Status, Fix) {
    let Some(text) = run(choice, "node", &["--version"]) else {
        return (
            Status::Missing(format!("{} {label}", words.remote_node_missing)),
            terminal(INSTALL_NODE),
        );
    };
    match parse_version(&text) {
        Some(version) if version >= MIN_NODE => match run(choice, "npm", &["--version"]) {
            Some(npm) => (
                Status::Ok(format!(
                    "Node {} · npm {}",
                    show_version(version),
                    npm.trim()
                )),
                Fix::None,
            ),
            None => (
                Status::Missing(format!(
                    "Node {} {}",
                    show_version(version),
                    words.found_but_no_npm
                )),
                terminal(INSTALL_NODE),
            ),
        },
        Some(version) => (
            Status::Outdated(format!(
                "Node {} — {} {} {}",
                show_version(version),
                words.needs,
                show_version(MIN_NODE),
                words.or_newer
            )),
            terminal(INSTALL_NODE),
        ),
        None => (
            Status::Failed(format!("{} {}", words.node_unexpected_version, text.trim())),
            terminal(INSTALL_NODE),
        ),
    }
}

/// The backend's `gentle-shell`, at `path` on its login PATH.
fn gentle_shell(
    launcher: &Result<gentle::Launcher, String>,
    path: Option<&str>,
    label: &str,
    words: &Words,
) -> (Status, Fix) {
    let launched = launcher.as_ref().ok();
    let managed = launched.is_some_and(|l| l.spec.managed_by_gentle_ai());
    match path {
        // WSL appends Windows' PATH: a Windows install answers, but it isn't
        // the distro's own.
        Some(path) if gentle_core::backend::is_windows_file(path) => (
            Status::Missing(format!("{} {label} ({path})", words.remote_windows_shell)),
            terminal(&npm_global("gentle-pi")),
        ),
        _ if launched.is_some_and(|l| l.version.is_some()) => {
            match gentle::check_gentle_shell(launcher, words) {
                (Status::Ok(found), _) => (Status::Ok(found), Fix::None),
                (status, _) => (status, terminal("gentle-shell upgrade")),
            }
        }
        // There, but it doesn't answer: its own error.
        _ if managed => gentle::check_gentle_shell(launcher, words),
        _ => (
            Status::Missing(format!("{} {label}", words.remote_shell_missing)),
            terminal(&npm_global("gentle-pi")),
        ),
    }
}

/// The launcher's setup marker in the backend's `~/.gentle-shell/config.json`,
/// or in the config of its `managed` install.
fn setup(
    choice: &Backend,
    managed: Option<&pi_rpc::ManagedInstall>,
    version: Option<&gentle::LauncherVersion>,
    home: Option<&str>,
    settings: &Value,
    words: &Words,
) -> (Status, Fix) {
    let (Some(version), Some(home)) = (version, home) else {
        return (Status::Missing(words.setup_needs_shell.clone()), Fix::None);
    };
    if version.home_mode.as_deref() == Some("link") {
        return if gentle::settings_list(settings, "gentle-engram") {
            (
                Status::Ok(format!("{} {home}", words.setup_linked)),
                Fix::None,
            )
        } else {
            (
                Status::Missing(format!("{home} {}", words.setup_isnt_set_up)),
                terminal("gentle-shell setup"),
            )
        };
    }
    let config = match managed {
        Some(managed) => backend::read(choice, &managed.config_file_there()),
        None => run(
            choice,
            "sh",
            &[
                "-c",
                r#"cat "${GENTLE_SHELL_CONFIG:-$HOME/.gentle-shell/config.json}""#,
            ],
        ),
    }
    .and_then(|text| serde_json::from_str::<Value>(&text).ok())
    .unwrap_or(Value::Null);
    match gentle::marker_state(&config, home, None, &version.gentle_shell) {
        Marker::Match { at } => (
            Status::Ok(format!(
                "{} {}",
                words.remote_set_up,
                at.get(..10).unwrap_or(&at)
            )),
            Fix::None,
        ),
        Marker::Missing => (
            Status::Missing(words.setup_not_yet.clone()),
            terminal("gentle-shell setup"),
        ),
        Marker::StalePin { recorded } => (
            Status::Outdated(format!("{} {recorded}", words.setup_stale_pin)),
            terminal("gentle-shell setup"),
        ),
        Marker::StaleGentlePi { recorded } => (
            Status::Outdated(format!(
                "{} {}; {} {}",
                words.setup_stale_gentle_pi,
                recorded.as_deref().unwrap_or(&words.setup_older_version),
                version.gentle_shell,
                words.setup_is_installed
            )),
            terminal("gentle-shell setup"),
        ),
    }
}

/// The keys of a JSON object (`field` of it, when given).
fn keys(value: Option<Value>, field: Option<&str>) -> Vec<String> {
    let Some(value) = value else {
        return Vec::new();
    };
    let value = field.map_or(&value, |f| &value[f]);
    value
        .as_object()
        .map(|o| o.keys().cloned().collect())
        .unwrap_or_default()
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    /// A managed launcher that prints no version is there and broken: its own
    /// error shows, and gentle-ai repairs it.
    #[test]
    fn a_managed_launcher_without_a_version_shows_its_own_error() {
        let words = Words::english();
        let managed = backend::managed_at("/i");
        let launch = ["sh", "-c", "echo 'Error: broken install' >&2; exit 1"].map(str::to_string);
        let launcher = Ok(gentle::Launcher {
            spec: pi_rpc::remote_backend(&launch, Some(&managed), None, &[], |_| None).unwrap(),
            version: None,
        });
        let (status, fix) = gentle_shell(&launcher, Some("/bin/gentle-shell"), "WSL", &words);
        assert!(
            matches!(&status, Status::Failed(why)
                if why.contains("/i/bin/gentle-shell") && why.contains("broken install")),
            "{status:?}"
        );
        let (_, fix) = super::super::for_managed_install(CheckId::GentleShell, status, fix, &words);
        assert_eq!(fix, terminal("gentle-ai"));

        // Any other launcher is still installed with npm.
        let launcher = Ok(gentle::Launcher {
            spec: pi_rpc::remote_backend(&launch, None, None, &[], |_| None).unwrap(),
            version: None,
        });
        let (status, fix) = gentle_shell(&launcher, Some("/bin/gentle-shell"), "WSL", &words);
        assert!(matches!(status, Status::Missing(_)), "{status:?}");
        assert_eq!(fix, terminal(&npm_global("gentle-pi")));
    }

    #[test]
    fn a_managed_installs_setup_marker_is_in_its_own_config() {
        let words = Words::english();
        let root = std::env::temp_dir().join(format!("gpui-managed-marker-{}", std::process::id()));
        std::fs::create_dir_all(root.join("config")).unwrap();
        let managed = backend::managed_at(root.to_str().unwrap());
        let home = managed.agent_there();
        std::fs::write(
            root.join("config").join("gentle-shell.json"),
            serde_json::json!({
                "provisioned": { &home: { "gentleAi": "4.3.1", "gentlePi": "5.0.0", "at": "2026-12-01T00:00:00Z" } }
            })
            .to_string(),
        )
        .unwrap();
        // `env` runs what follows it: this computer, reached by a command.
        let choice = Backend::Command {
            prefix: vec!["env".into()],
        };
        let version = gentle::parse_launcher_version("gentle-shell 5.0.0\npi 1.5.0\n");
        let found = setup(
            &choice,
            Some(&managed),
            version.as_ref(),
            Some(&home),
            &Value::Null,
            &words,
        );
        std::fs::remove_dir_all(&root).unwrap();
        assert!(matches!(found, (Status::Ok(_), Fix::None)), "{found:?}");
    }
}
