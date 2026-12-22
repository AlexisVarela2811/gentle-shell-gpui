//! Gentle Tower's web app, built here when Gentle Shell shipped without it.
//! gentle-pi 4.9.0's npm package left `web/tower/dist` out (its
//! `web/tower/.gitignore` ignores `dist/`, and npm honors nested ignore
//! files), so `gentle-shell tower` reports "the web app is not built"; 5.0.0
//! and later ship it. For such a release this downloads its source from
//! GitHub at the commit `gentle_core::tower` pins, refuses it unless it
//! matches the pinned SHA-256, builds the web app with the Node Gentle Shell
//! runs on (pnpm through npx, the package's own `build:tower` steps) and puts
//! `dist` where the server looks for it. A version without a pin is refused.
//! Nothing else in the install changes; on macOS, Linux and Windows alike.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use super::fetch::{Staging, download};
use super::probe::run_logged;
use super::{Log, Words, toolchain_dir};
use crate::features::app_update::extract_tar_gz;
use crate::features::backend;
use gentle_core::backend::Backend;
use gentle_core::tower::Source;

/// pnpm major the package builds Tower with (`packageManager`).
const PNPM: &str = "pnpm@10";

/// Where Tower stands in the Gentle Shell the app runs.
#[derive(Clone, Debug, PartialEq)]
pub struct TowerStatus {
    /// gentle-pi's package folder; `None` when it can't be found.
    pub package: Option<PathBuf>,
    pub version: Option<String>,
    /// `web/tower/dist/index.html` is there.
    pub built: bool,
}

/// Tower's built page in `package`.
fn index(package: &Path) -> PathBuf {
    package
        .join("web")
        .join("tower")
        .join("dist")
        .join("index.html")
}

fn version_of(package: &Path) -> Option<String> {
    let json: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(package.join("package.json")).ok()?).ok()?;
    json["version"].as_str().map(str::to_string)
}

/// Checks the Gentle Shell the app would run (in the backend agents run
/// in, when there is one).
pub fn status() -> TowerStatus {
    if let Some(choice) = super::remote::backend() {
        return remote_status(&choice).unwrap_or(TowerStatus {
            package: None,
            version: None,
            built: false,
        });
    }
    let home = dirs::home_dir().unwrap_or_else(std::env::temp_dir);
    let package = pi_rpc::resolve_backend(&home)
        .ok()
        .and_then(|spec| pi_rpc::gentle_pi_root(&spec));
    TowerStatus {
        version: package.as_deref().and_then(version_of),
        built: package.as_deref().is_some_and(|p| index(p).is_file()),
        package,
    }
}

/// gentle-pi's package folder behind `gentle-shell` in a backend (its npm
/// link, or the global `node_modules` beside it), its version and whether
/// Tower is built there.
const REMOTE_LOOK: &str = r#"g="$(command -v gentle-shell)" || exit 3; r="$(readlink -f "$g")"; for p in "$(dirname "$(dirname "$r")")" "$(dirname "$g")/../lib/node_modules/gentle-pi"; do if grep -q '"name": *"gentle-pi"' "$p/package.json" 2>/dev/null; then p="$(cd "$p" && pwd -P)"; echo "package=$p"; echo "version=$(node -p 'require(process.argv[1]).version' "$p/package.json")"; [ -f "$p/web/tower/dist/index.html" ] && echo built=yes; exit 0; fi; done; exit 4"#;

fn remote_status(choice: &Backend) -> Option<TowerStatus> {
    let (ok, out) = backend::run(choice, "sh", &["-c", REMOTE_LOOK])?;
    let field = |key: &str| out.lines().find_map(|line| line.strip_prefix(key));
    ok.then(|| TowerStatus {
        package: field("package=").map(PathBuf::from),
        version: field("version=").map(str::to_string),
        built: field("built=").is_some(),
    })
}

/// Builds Tower in a backend: the source downloaded and verified here,
/// copied there, built with that backend's Node (pnpm through npx) and put
/// in its package, in one step.
const REMOTE_BUILD: &str = r#"set -e; d="$(mktemp -d)"; trap 'rm -rf "$d"' EXIT; tar -xzf "$1" -C "$d"; rm -f "$1"; cd "$d"/*/web/tower; npx -y pnpm@10 install --frozen-lockfile; npx -y pnpm@10 build; test -f dist/index.html; w="$2/web/tower"; mkdir -p "$w"; rm -rf "$w/.dist-$$"; cp -R dist "$w/.dist-$$"; rm -rf "$w/dist"; mv "$w/.dist-$$" "$w/dist""#;

fn remote_install(choice: &Backend, log: &Log, words: &Words) -> Result<(), String> {
    let label = choice.label();
    let found =
        remote_status(choice).ok_or_else(|| format!("{} {label}.", words.tower_no_package_in))?;
    if found.built {
        log(words.tower_already_there.clone());
        return Ok(());
    }
    let (Some(package), Some(version)) = (found.package, found.version) else {
        return Err(format!("{} {label}.", words.tower_no_version_in));
    };
    let source = pinned_source(&version, words)?;
    let toolchain = toolchain_dir().ok_or_else(|| words.no_data_dir.clone())?;
    fs::create_dir_all(&toolchain).map_err(|e| e.to_string())?;
    let staging = Staging::new(&toolchain, "tower", words)?;
    let archive = download_source(source, &staging.0, log, words)?;
    let there = format!(
        "{}/tower-source-{version}.tar.gz",
        backend::toolchain(choice).ok_or_else(|| format!("{} {label}.", words.error_reach))?
    );
    backend::put_file(choice, &archive, &there, false)?;
    log(format!(
        "{} {} {label} (pnpm)…",
        words.tower_building, words.remote_in
    ));
    let package = package.to_string_lossy();
    let command = backend::in_root(choice, &["sh", "-c", REMOTE_BUILD, "sh", &there, &package])
        .ok_or_else(|| format!("{} {label}.", words.error_reach))?;
    run_logged(command, words.tower_build_job.as_str(), log, words)?;
    log(format!("{} {package}/web/tower.", words.tower_ready));
    Ok(())
}

/// The pinned source of Gentle Shell `version`, or the refusal to build an
/// unverified one.
fn pinned_source(version: &str, words: &Words) -> Result<&'static Source, String> {
    gentle_core::tower::source(version).ok_or_else(|| {
        format!(
            "{} {version} {}",
            words.tower_unpinned_prefix, words.tower_unpinned_suffix
        )
    })
}

/// Downloads `source` into `dir` and checks it against its pinned SHA-256
/// before anything unpacks or builds it; returns the archive.
fn download_source(
    source: &Source,
    dir: &Path,
    log: &Log,
    words: &Words,
) -> Result<PathBuf, String> {
    log(format!(
        "{} {} {}",
        words.tower_downloading_source, source.version, words.tower_from_github
    ));
    let archive = dir.join("source.tar.gz");
    let digest = download(&source.url(), &archive, log, words)?;
    if !source.verifies(&digest) {
        return Err(format!(
            "{} {} {}",
            words.tower_source_of_shell, source.version, words.error_pinned_checksum
        ));
    }
    Ok(archive)
}

/// npm's `npx` script beside `node`: `lib/node_modules/npm` on macOS and
/// Linux, `node_modules/npm` next to `node.exe` on Windows.
fn npx_script(node: &Path) -> Option<PathBuf> {
    let dir = node.parent()?;
    [
        dir.join("node_modules")
            .join("npm")
            .join("bin")
            .join("npx-cli.js"),
        dir.parent()?
            .join("lib")
            .join("node_modules")
            .join("npm")
            .join("bin")
            .join("npx-cli.js"),
    ]
    .into_iter()
    .find(|script| script.is_file())
}

/// `npx -y pnpm@10 <args>`, run by the Node Gentle Shell uses.
fn pnpm(node: &Path, args: &[&str], dir: &Path, words: &Words) -> Result<Command, String> {
    let mut command = match npx_script(node) {
        Some(script) => {
            let mut c = Command::new(node);
            c.arg(script);
            c
        }
        None => {
            Command::new(pi_rpc::find_program("npx").ok_or_else(|| words.tower_no_npx.clone())?)
        }
    };
    command.arg("-y").arg(PNPM).args(args).current_dir(dir);
    // Its child processes (the build) find the same Node first.
    if let Some(bin) = node.parent() {
        let path = std::env::join_paths(
            std::iter::once(bin.to_path_buf()).chain(std::env::split_paths(&pi_rpc::child_path())),
        )
        .map_err(|e| e.to_string())?;
        command.env("PATH", path);
    }
    Ok(command)
}

/// Copies the folder `from` to `to` (which must not exist).
fn copy_dir(from: &Path, to: &Path) -> std::io::Result<()> {
    fs::create_dir_all(to)?;
    for entry in fs::read_dir(from)? {
        let entry = entry?;
        let target = to.join(entry.file_name());
        if entry.file_type()?.is_dir() {
            copy_dir(&entry.path(), &target)?;
        } else {
            fs::copy(entry.path(), target)?;
        }
    }
    Ok(())
}

/// Builds Tower's web app for the Gentle Shell the app runs and installs it
/// into its package. Does nothing when it's already there.
pub fn install(log: &Log, words: &Words) -> Result<(), String> {
    if let Some(choice) = super::remote::backend() {
        return remote_install(&choice, log, words);
    }
    let home = dirs::home_dir().unwrap_or_else(std::env::temp_dir);
    let spec = pi_rpc::resolve_backend(&home).map_err(|e| format!("{e:#}"))?;
    let package = pi_rpc::gentle_pi_root(&spec).ok_or_else(|| words.tower_no_package.clone())?;
    if index(&package).is_file() {
        log(words.tower_already_there.clone());
        return Ok(());
    }
    let version = version_of(&package).ok_or_else(|| words.tower_no_version.clone())?;
    let source = pinned_source(&version, words)?;
    let node = match &spec.bundled {
        Some(bundled) => bundled.node.clone(),
        None => pi_rpc::resolve_node(&home).map_err(|e| format!("{e:#}"))?,
    };
    let toolchain = toolchain_dir().ok_or_else(|| words.no_data_dir.clone())?;
    fs::create_dir_all(&toolchain).map_err(|e| e.to_string())?;
    let staging = Staging::new(&toolchain, "tower", words)?;

    let archive = download_source(source, &staging.0, log, words)?;
    let unpacked = staging.0.join("source");
    extract_tar_gz(&archive, &unpacked)
        .map_err(|e| format!("{} {e}", words.tower_cant_unpack_source))?;
    // GitHub's tarball has one top folder (`gentle-shell-<commit>`).
    let tower = fs::read_dir(&unpacked)
        .map_err(|e| e.to_string())?
        .filter_map(Result::ok)
        .map(|entry| entry.path().join("web").join("tower"))
        .find(|dir| dir.join("package.json").is_file())
        .ok_or_else(|| {
            format!(
                "{} {version} {}",
                words.tower_source_of_shell, words.tower_has_no_web_tower
            )
        })?;

    log(words.tower_dependencies.clone());
    run_logged(
        pnpm(&node, &["install", "--frozen-lockfile"], &tower, words)?,
        "pnpm install",
        log,
        words,
    )?;
    log(format!("{}…", words.tower_building));
    run_logged(
        pnpm(&node, &["build"], &tower, words)?,
        "pnpm build",
        log,
        words,
    )?;
    let built = tower.join("dist");
    if !built.join("index.html").is_file() {
        return Err(words.tower_no_index.clone());
    }

    // Copied beside, then renamed into place: never half a dist.
    let web = package.join("web").join("tower");
    let partial = web.join(format!(".dist-{}", std::process::id()));
    let _ = fs::remove_dir_all(&partial);
    copy_dir(&built, &partial)
        .and_then(|()| fs::rename(&partial, web.join("dist")))
        .map_err(|e| {
            let _ = fs::remove_dir_all(&partial);
            format!("{} {}: {e}", words.error_write_into, web.display())
        })?;
    log(format!("{} {}.", words.tower_ready, web.display()));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn npx_is_found_where_each_system_installs_npm() {
        let root = std::env::temp_dir().join(format!("tower-npx-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        // macOS and Linux: <prefix>/bin/node, <prefix>/lib/node_modules/npm.
        let unix = root.join("unix");
        let script = unix.join("lib/node_modules/npm/bin/npx-cli.js");
        fs::create_dir_all(script.parent().unwrap()).unwrap();
        fs::write(&script, "").unwrap();
        assert_eq!(npx_script(&unix.join("bin").join("node")), Some(script));
        // Windows: <prefix>\node.exe, <prefix>\node_modules\npm.
        let win = root.join("win");
        let script = win.join("node_modules/npm/bin/npx-cli.js");
        fs::create_dir_all(script.parent().unwrap()).unwrap();
        fs::write(&script, "").unwrap();
        assert_eq!(npx_script(&win.join("node.exe")), Some(script));
        assert_eq!(npx_script(&root.join("none").join("node")), None);
        let _ = fs::remove_dir_all(&root);
    }

    /// A pnpm global shim runs a package in pnpm's store, not one beside the
    /// shim. Tower must find the package the launcher actually runs.
    #[test]
    fn a_launcher_shim_finds_the_gentle_pi_package_it_runs() {
        const NAME: &str =
            "features::setup::tower::tests::a_launcher_shim_finds_the_gentle_pi_package_it_runs";
        if crate::features::workspace::isolate_test_homes(NAME) {
            return;
        }
        let root = std::env::temp_dir().join(format!("tower-package-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let package = root
            .join("store")
            .join("links")
            .join("@")
            .join("gentle-pi")
            .join("5.4.0")
            .join("hash")
            .join("node_modules")
            .join("gentle-pi");
        fs::create_dir_all(package.join("bin")).unwrap();
        fs::create_dir_all(package.join("web").join("tower").join("dist")).unwrap();
        fs::write(
            package.join("package.json"),
            r#"{"name":"gentle-pi","version":"5.4.0"}"#,
        )
        .unwrap();
        let script = package.join("bin").join("gentle-shell.mjs");
        fs::write(&script, "").unwrap();
        fs::write(
            package
                .join("web")
                .join("tower")
                .join("dist")
                .join("index.html"),
            "",
        )
        .unwrap();
        let launcher = std::env::var_os("GENTLE_SHELL_BIN")
            .map(PathBuf::from)
            .expect("the isolated test sets a launcher");
        fs::write(
            &launcher,
            format!("#!/bin/sh\n# cmd-shim-target={}\n", script.display()),
        )
        .unwrap();
        let found = status();
        assert_eq!(found.package, Some(dunce::canonicalize(&package).unwrap()));
        assert_eq!(found.version.as_deref(), Some("5.4.0"));
        assert!(found.built);
        // A hand-written wrapper may single-quote the literal script path.
        fs::write(
            &launcher,
            format!("#!/bin/sh\nexec node '{}' \"$@\"\n", script.display()),
        )
        .unwrap();
        let found = status();
        assert_eq!(found.package, Some(dunce::canonicalize(&package).unwrap()));
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn copies_nested_folders() {
        let root = std::env::temp_dir().join(format!("tower-copy-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(root.join("from/assets")).unwrap();
        fs::write(root.join("from/index.html"), "i").unwrap();
        fs::write(root.join("from/assets/a.js"), "a").unwrap();
        copy_dir(&root.join("from"), &root.join("to")).unwrap();
        assert_eq!(
            fs::read_to_string(root.join("to/assets/a.js")).unwrap(),
            "a"
        );
        assert!(root.join("to/index.html").is_file());
        let _ = fs::remove_dir_all(&root);
    }
}
