//! Downloads the engine installs into the app's own toolchain folder: Node.js
//! from nodejs.org, the Engram and Maestro releases from GitHub and a Java
//! runtime from Adoptium, each verified against the checksums its release
//! publishes.

use std::fs;
use std::io::{Read as _, Seek as _, Write as _};
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde_json::Value;

use super::{Log, MIN_NODE, Words, capture, parse_version, prefix_bin, toolchain_dir};
use crate::features::app_update::{expected_digest, extract_tar_gz, extract_tar_xz, extract_zip};
use crate::shared::http::{GITHUB, latest_release_tag};

const USER_AGENT: &str = concat!("gentle-shell-gpui/", env!("CARGO_PKG_VERSION"));
const NODE_DIST: &str = "https://nodejs.org/dist";
const ENGRAM_REPO: &str = "Gentleman-Programming/engram";
const MAESTRO_REPO: &str = "mobile-dev-inc/maestro";
const ADOPTIUM_LATEST: &str = "https://api.adoptium.net/v3/assets/latest";
/// The Java Maestro runs on: Temurin's LTS JRE (Maestro needs 17 or newer).
const JAVA_FEATURE: u32 = 21;
/// merman's CLI draws Mermaid diagrams. Pinned: a diagram looks the same
/// until the app moves to a newer one on purpose.
const MERMAN_VERSION: &str = "0.10.0";
const MERMAN_RELEASES: &str = "https://github.com/Latias94/merman/releases/download";

/// Where the diagram renderer comes from, as the Docs screen names it.
pub fn diagram_renderer_source() -> String {
    let repo = MERMAN_RELEASES
        .trim_start_matches("https://")
        .trim_end_matches("/releases/download");
    format!("merman {MERMAN_VERSION} from {repo}")
}

// ── Pure helpers ───────────────────────────────────────────────────────────

/// The newest Node 22 LTS in nodejs.org's `index.json` that meets the minimum.
pub fn pick_node22(index: &Value) -> Option<String> {
    index
        .as_array()?
        .iter()
        .filter(|e| e["lts"].is_string() || e["lts"] == true)
        .filter_map(|e| e["version"].as_str())
        .filter(|v| v.starts_with("v22."))
        .filter_map(|v| Some((parse_version(v)?, v)))
        .filter(|(parsed, _)| *parsed >= MIN_NODE)
        .max_by_key(|(parsed, _)| *parsed)
        .map(|(_, v)| v.to_string())
}

/// nodejs.org's archive for `(os, arch)` as `std::env::consts` names them.
pub fn node_asset(version: &str, os: &str, arch: &str) -> Option<String> {
    let os = match os {
        "macos" => "darwin",
        "linux" => "linux",
        "windows" => "win",
        _ => return None,
    };
    let arch = match arch {
        "aarch64" => "arm64",
        "x86_64" => "x64",
        _ => return None,
    };
    let ext = if os == "win" { "zip" } else { "tar.gz" };
    Some(format!("node-{version}-{os}-{arch}.{ext}"))
}

/// Engram's release archive (GoReleaser names) for `(os, arch)`.
pub fn engram_asset(version: &str, os: &str, arch: &str) -> Option<String> {
    let os = match os {
        "macos" => "darwin",
        "linux" => "linux",
        "windows" => "windows",
        _ => return None,
    };
    let arch = match arch {
        "aarch64" => "arm64",
        "x86_64" => "amd64",
        _ => return None,
    };
    let ext = if os == "windows" { "zip" } else { "tar.gz" };
    Some(format!("engram_{version}_{os}_{arch}.{ext}"))
}

/// A GitHub release: its version (tag without `v`) and `(name, url)` assets.
pub struct Release {
    pub version: String,
    pub assets: Vec<(String, String)>,
}

pub fn parse_release(json: &str) -> Option<Release> {
    let value: Value = serde_json::from_str(json).ok()?;
    let tag = value["tag_name"].as_str()?;
    let assets = value["assets"]
        .as_array()?
        .iter()
        .filter_map(|a| {
            Some((
                a["name"].as_str()?.to_string(),
                a["browser_download_url"].as_str()?.to_string(),
            ))
        })
        .collect();
    Some(Release {
        version: tag.strip_prefix('v').unwrap_or(tag).to_string(),
        assets,
    })
}

/// The release tagged `tag`, for when the API doesn't list it: its files are
/// at known addresses, whether they exist or not.
fn release_at(repo: &str, tag: &str, files: &[String]) -> Release {
    Release {
        version: tag.strip_prefix('v').unwrap_or(tag).to_string(),
        assets: files
            .iter()
            .map(|name| {
                let url = format!("{GITHUB}/{repo}/releases/download/{tag}/{name}");
                (name.clone(), url)
            })
            .collect(),
    }
}

/// Adoptium's query for the latest Temurin JRE on `(os, arch)` as
/// `std::env::consts` names them.
pub fn java_runtime_query(os: &str, arch: &str) -> Option<String> {
    let os = match os {
        "macos" => "mac",
        "linux" => "linux",
        "windows" => "windows",
        _ => return None,
    };
    let arch = match arch {
        "aarch64" => "aarch64",
        "x86_64" => "x64",
        _ => return None,
    };
    Some(format!(
        "{ADOPTIUM_LATEST}/{JAVA_FEATURE}/hotspot?os={os}&architecture={arch}&image_type=jre&vendor=eclipse"
    ))
}

/// One download with its published sha256.
#[derive(Debug, PartialEq)]
pub struct Package {
    pub name: String,
    pub url: String,
    pub sha256: String,
}

/// The package of Adoptium's first answer.
pub fn parse_java_runtime(json: &str) -> Option<Package> {
    let value: Value = serde_json::from_str(json).ok()?;
    let package = &value.as_array()?.first()?["binary"]["package"];
    Some(Package {
        name: package["name"].as_str()?.to_string(),
        url: package["link"].as_str()?.to_string(),
        sha256: package["checksum"].as_str()?.to_lowercase(),
    })
}

// ── HTTP ───────────────────────────────────────────────────────────────────

fn agent(download: bool) -> ureq::Agent {
    let config = crate::shared::http::config().http_status_as_error(false);
    let config = if download {
        config
            .timeout_connect(Some(Duration::from_secs(20)))
            .timeout_per_read(Some(Duration::from_secs(60)))
    } else {
        config.timeout_global(Some(Duration::from_secs(30)))
    };
    config.build().into()
}

/// `from` > 0 asks for the rest of the file from that byte (HTTP Range).
fn get(
    agent: &ureq::Agent,
    url: &str,
    github_api: bool,
    from: u64,
    words: &Words,
) -> Result<ureq::http::Response<ureq::Body>, String> {
    let mut request = agent.get(url).header("User-Agent", USER_AGENT);
    if from > 0 {
        request = request.header("Range", format!("bytes={from}-"));
    }
    if github_api {
        request = request
            .header("Accept", "application/vnd.github+json")
            .header("X-GitHub-Api-Version", "2022-11-28");
    }
    let response = request
        .call()
        .map_err(|e| format!("{} {}: {e}", words.error_reach, host(url)))?;
    match response.status().as_u16() {
        200..=299 => Ok(response),
        403 | 429 if github_api => Err(words.error_rate_limit.clone()),
        status => Err(format!(
            "{} {} HTTP {status} {} {url}",
            host(url),
            words.error_answered_http,
            words.error_http_for
        )),
    }
}

fn host(url: &str) -> &str {
    url.split("//")
        .nth(1)
        .and_then(|r| r.split('/').next())
        .unwrap_or(url)
}

fn get_text(url: &str, github_api: bool, words: &Words) -> Result<String, String> {
    get(&agent(false), url, github_api, 0, words)?
        .body_mut()
        .with_config()
        .limit(32 * 1024 * 1024)
        .read_to_string()
        .map_err(|e| format!("{} {url}: {e}", words.error_read))
}

/// `repo`'s latest release from GitHub's API, or from its public page when the
/// API refuses: `files` names the ones needed of a version. `unreadable` says
/// that the API's answer made no sense.
fn latest_release(
    repo: &str,
    files: impl Fn(&str) -> Vec<String>,
    unreadable: &str,
    words: &Words,
) -> Result<Release, String> {
    let api = format!("https://api.github.com/repos/{repo}/releases/latest");
    match get_text(&api, true, words) {
        Ok(json) => parse_release(&json).ok_or_else(|| unreadable.to_string()),
        Err(error) => {
            let tag = latest_release_tag(GITHUB, repo).ok_or(error)?;
            let version = tag.strip_prefix('v').unwrap_or(&tag);
            Ok(release_at(repo, &tag, &files(version)))
        }
    }
}

fn latest_engram(os: &str, arch: &str, words: &Words) -> Result<Release, String> {
    let files = |version: &str| {
        engram_asset(version, os, arch)
            .into_iter()
            .chain(["checksums.txt".to_string()])
            .collect()
    };
    latest_release(ENGRAM_REPO, files, &words.engram_github_unreadable, words)
}

/// Stalls in a row (no new bytes between them) before a download gives up.
const DOWNLOAD_ATTEMPTS: u32 = 5;

/// Stream `url` into `dest`, hashing on the way; returns the sha256 hex.
/// A stalled or dropped connection resumes from the last byte received
/// (HTTP Range), so a slow link doesn't lose a big download to one stall.
pub(super) fn download(url: &str, dest: &Path, log: &Log, words: &Words) -> Result<String, String> {
    use sha2::{Digest as _, Sha256};
    let agent = agent(true);
    let mut file =
        fs::File::create(dest).map_err(|e| format!("{} {e}", words.download_create_file))?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; 64 * 1024];
    let (mut done, mut step, mut total) = (0u64, 0u64, None::<u64>);
    let mut stalls = 0;
    loop {
        let before = done;
        let attempt = (|| -> Result<(), String> {
            let mut response = get(&agent, url, false, done, words)?;
            if done > 0 && response.status().as_u16() != 206 {
                // The server ignored the range and sent the whole file again.
                file.set_len(0)
                    .and_then(|()| file.rewind())
                    .map_err(|e| format!("{} {e}", words.download_restart))?;
                (hasher, done, step) = (Sha256::new(), 0, 0);
            }
            if done == 0 {
                total = response.body().content_length().filter(|t| *t > 0);
            }
            let mut reader = response.body_mut().as_reader();
            loop {
                let n = reader.read(&mut buf).map_err(|e| e.to_string())?;
                if n == 0 {
                    return Ok(());
                }
                done += n as u64;
                hasher.update(&buf[..n]);
                file.write_all(&buf[..n])
                    .map_err(|e| format!("{} {e}", words.download_write))?;
                if let Some(total) = total {
                    let now = done * 20 / total;
                    if now > step {
                        step = now;
                        log(format!(
                            "  {}% {} {:.1} MB",
                            now * 5,
                            words.download_of,
                            total as f64 / 1_048_576.
                        ));
                    }
                }
            }
        })();
        let error = match attempt {
            Ok(()) if total.is_none_or(|t| done >= t) => break,
            Ok(()) => words.download_closed_early.clone(),
            Err(e)
                if e.starts_with(&words.download_write)
                    || e.starts_with(&words.download_restart) =>
            {
                return Err(e);
            }
            Err(e) => e,
        };
        stalls = if done > before { 1 } else { stalls + 1 };
        if stalls >= DOWNLOAD_ATTEMPTS {
            return Err(format!("{} {error}", words.download_interrupted));
        }
        log(format!(
            "  {} {:.1} MB{}",
            words.download_dropped_at,
            done as f64 / 1_048_576.,
            words.download_resuming
        ));
    }
    file.sync_all()
        .map_err(|e| format!("{} {e}", words.download_write))?;
    Ok(hasher
        .finalize()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect())
}

/// Refuse anything but an exact match with the published digest.
fn verify(name: &str, actual: &str, sums: &str, words: &Words) -> Result<(), String> {
    match expected_digest(sums, name) {
        Some(expected) if expected == actual => Ok(()),
        Some(_) => Err(format!("{name} {}", words.error_checksum)),
        None => Err(format!(
            "{} {name}{}",
            words.error_no_checksum_prefix, words.error_no_checksum_suffix
        )),
    }
}

fn extract(archive: &Path, dest: &Path, words: &Words) -> Result<(), String> {
    let name = archive.file_name().unwrap_or_default().to_string_lossy();
    let result = if name.ends_with(".zip") {
        extract_zip(archive, dest, &words.extraction)
    } else if name.ends_with(".tar.xz") {
        extract_tar_xz(archive, dest, &words.extraction)
    } else {
        extract_tar_gz(archive, dest)
    };
    result.map_err(|e| format!("{} {name}: {e}", words.error_unpack))
}

/// A scratch folder inside the toolchain dir (same volume as the target).
pub(super) struct Staging(pub(super) PathBuf);

impl Staging {
    pub(super) fn new(toolchain: &Path, tag: &str, words: &Words) -> Result<Self, String> {
        let dir = toolchain.join(format!(".{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir)
            .map_err(|e| format!("{} {}: {e}", words.error_create, dir.display()))?;
        Ok(Self(dir))
    }
}

impl Drop for Staging {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

// ── Node.js ────────────────────────────────────────────────────────────────

/// The latest Node 22 LTS into `<toolchain>/node`, verified against the
/// release's `SHASUMS256.txt`. Never touches a system Node.
pub fn install_node(log: &Log, words: &Words) -> Result<(), String> {
    let toolchain = toolchain_dir().ok_or_else(|| words.no_data_dir.clone())?;
    log(words.node_looking_up.clone());
    let index: Value =
        serde_json::from_str(&get_text(&format!("{NODE_DIST}/index.json"), false, words)?)
            .map_err(|e| format!("{} {e}", words.node_index_unreadable))?;
    let version = pick_node22(&index).ok_or_else(|| words.node_no_release.clone())?;
    let asset = node_asset(&version, std::env::consts::OS, std::env::consts::ARCH)
        .ok_or_else(|| words.node_no_build.clone())?;
    let target = toolchain.join("node");
    let node =
        prefix_bin(&target, cfg!(windows)).join(if cfg!(windows) { "node.exe" } else { "node" });
    if capture(&node, &["--version"]).is_some_and(|(ok, out)| ok && out.trim() == version) {
        log(format!(
            "Node.js {version} {} {}.",
            words.node_already_installed,
            target.display()
        ));
        return Ok(());
    }
    let sums = get_text(
        &format!("{NODE_DIST}/{version}/SHASUMS256.txt"),
        false,
        words,
    )?;
    let staging = Staging::new(&toolchain, "node-download", words)?;
    let archive = staging.0.join(&asset);
    log(format!("{} {asset}…", words.download_downloading));
    let digest = download(
        &format!("{NODE_DIST}/{version}/{asset}"),
        &archive,
        log,
        words,
    )?;
    verify(&asset, &digest, &sums, words)?;
    log(words.download_verified.clone());
    let unpacked = staging.0.join("unpacked");
    extract(&archive, &unpacked, words)?;
    let root = unpacked.join(
        asset
            .strip_suffix(".tar.gz")
            .or_else(|| asset.strip_suffix(".zip"))
            .unwrap_or(&asset),
    );
    if !root.is_dir() {
        return Err(format!("{asset} {}", words.error_layout));
    }
    if target.exists() {
        fs::remove_dir_all(&target).map_err(|e| {
            format!(
                "{} {} ({e}). {}",
                words.node_cant_replace,
                target.display(),
                words.error_close_and_retry
            )
        })?;
    }
    fs::rename(&root, &target)
        .map_err(|e| format!("{} {}: {e}", words.node_cant_move, target.display()))?;
    log(format!(
        "Node.js {version} {} {}.",
        words.installed_in,
        target.display()
    ));
    Ok(())
}

// ── Engram ─────────────────────────────────────────────────────────────────

/// The latest Engram release's version (`3.7.2`), from GitHub.
pub fn engram_latest() -> Result<String, String> {
    let words = Words::english();
    latest_engram(std::env::consts::OS, std::env::consts::ARCH, &words)
        .map(|release| release.version)
}

/// The latest Engram release binary into `<toolchain>/bin`, verified when
/// the release publishes checksums.
pub fn install_engram_release(log: &Log, words: &Words) -> Result<(), String> {
    let toolchain = toolchain_dir().ok_or_else(|| words.no_data_dir.clone())?;
    let (_staging, found, version) =
        download_engram(std::env::consts::OS, std::env::consts::ARCH, log, words)?;
    let exe = if cfg!(windows) {
        "engram.exe"
    } else {
        "engram"
    };
    let bin = place_binary(&toolchain, &found, exe, words)?;
    log(format!(
        "Engram {version} {} {}.",
        words.installed_in,
        bin.display()
    ));
    Ok(())
}

/// The latest Engram release built for `os` and `arch`, downloaded,
/// verified when the release publishes checksums, and unpacked: its binary
/// (inside the returned staging folder) and version.
pub fn download_engram(
    os: &str,
    arch: &str,
    log: &Log,
    words: &Words,
) -> Result<(Staging, PathBuf, String), String> {
    let toolchain = toolchain_dir().ok_or_else(|| words.no_data_dir.clone())?;
    log(words.engram_looking_up.clone());
    let release = latest_engram(os, arch, words)?;
    let name =
        engram_asset(&release.version, os, arch).ok_or_else(|| words.engram_no_build.clone())?;
    let url = release
        .assets
        .iter()
        .find(|(n, _)| *n == name)
        .map(|(_, u)| u.clone())
        .ok_or_else(|| format!("Engram {} {} {name}.", release.version, words.has_no))?;
    let sums_url = release
        .assets
        .iter()
        .find(|(n, _)| n.ends_with("checksums.txt"))
        .map(|(_, u)| u.clone());
    let staging = Staging::new(&toolchain, "engram-download", words)?;
    let archive = staging.0.join(&name);
    log(format!("{} {name}…", words.download_downloading));
    let digest = download(&url, &archive, log, words)?;
    match sums_url {
        Some(sums_url) => {
            verify(&name, &digest, &get_text(&sums_url, false, words)?, words)?;
            log(words.download_verified.clone());
        }
        None => log(words.download_no_checksums.clone()),
    }
    let unpacked = staging.0.join("unpacked");
    extract(&archive, &unpacked, words)?;
    let exe = if os == "windows" {
        "engram.exe"
    } else {
        "engram"
    };
    let found =
        find_file(&unpacked, exe).ok_or_else(|| format!("{name} {} {exe}.", words.has_no))?;
    Ok((staging, found, release.version))
}

/// Copy `found` into `<toolchain>/bin/<exe>` (executable), replacing any
/// previous one in one step. Returns the bin folder.
fn place_binary(
    toolchain: &Path,
    found: &Path,
    exe: &str,
    words: &Words,
) -> Result<PathBuf, String> {
    let bin = toolchain.join("bin");
    fs::create_dir_all(&bin)
        .map_err(|e| format!("{} {}: {e}", words.error_create, bin.display()))?;
    let target = bin.join(exe);
    let staged = bin.join(format!(".{exe}.new"));
    fs::copy(found, &staged)
        .and_then(|_| {
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt as _;
                fs::set_permissions(&staged, fs::Permissions::from_mode(0o755))?;
            }
            fs::rename(&staged, &target)
        })
        .map_err(|e| format!("{} {}: {e}", words.error_install, target.display()))?;
    Ok(bin)
}

// ── Mermaid diagram renderer ───────────────────────────────────────────────

/// merman's CLI archive for `os`/`arch` (`std::env::consts`).
pub fn merman_asset(os: &str, arch: &str) -> Option<&'static str> {
    Some(match (os, arch) {
        ("macos", "aarch64") => "merman-cli-aarch64-apple-darwin.tar.xz",
        ("macos", "x86_64") => "merman-cli-x86_64-apple-darwin.tar.xz",
        ("linux", "x86_64") => "merman-cli-x86_64-unknown-linux-gnu.tar.xz",
        ("linux", "aarch64") => "merman-cli-aarch64-unknown-linux-gnu.tar.xz",
        ("windows", "x86_64") => "merman-cli-x86_64-pc-windows-msvc.zip",
        _ => return None,
    })
}

fn merman_exe() -> &'static str {
    if cfg!(windows) {
        "merman-cli.exe"
    } else {
        "merman-cli"
    }
}

/// The installed diagram renderer, if any.
pub fn merman_bin() -> Option<PathBuf> {
    let bin = toolchain_dir()?.join("bin").join(merman_exe());
    bin.is_file().then_some(bin)
}

/// merman's CLI into `<toolchain>/bin`, verified against the checksum its
/// release publishes next to each archive.
pub fn install_merman(log: &Log, words: &Words) -> Result<PathBuf, String> {
    let toolchain = toolchain_dir().ok_or_else(|| words.no_data_dir.clone())?;
    let name = merman_asset(std::env::consts::OS, std::env::consts::ARCH)
        .ok_or_else(|| words.merman_no_build.clone())?;
    let url = format!("{MERMAN_RELEASES}/v{MERMAN_VERSION}/{name}");
    let sums = get_text(&format!("{url}.sha256"), false, words)?;
    let staging = Staging::new(&toolchain, "merman-download", words)?;
    let archive = staging.0.join(name);
    log(format!("{} {MERMAN_VERSION})…", words.merman_downloading));
    let digest = download(&url, &archive, log, words)?;
    verify(name, &digest, &sums, words)?;
    log(words.download_verified.clone());
    let unpacked = staging.0.join("unpacked");
    extract(&archive, &unpacked, words)?;
    let exe = merman_exe();
    let found =
        find_file(&unpacked, exe).ok_or_else(|| format!("{name} {} {exe}.", words.has_no))?;
    let bin = place_binary(&toolchain, &found, exe, words)?;
    log(format!("{} {}.", words.merman_installed, bin.display()));
    Ok(bin.join(exe))
}

fn find_file(dir: &Path, name: &str) -> Option<PathBuf> {
    for entry in fs::read_dir(dir).ok()?.flatten() {
        let path = entry.path();
        if path.is_dir() {
            if let Some(found) = find_file(&path, name) {
                return Some(found);
            }
        } else if entry.file_name() == name {
            return Some(path);
        }
    }
    None
}

/// Move the single folder an archive unpacked to into `target`, replacing
/// what was there.
fn install_root(unpacked: &Path, target: &Path, what: &str, words: &Words) -> Result<(), String> {
    let root = fs::read_dir(unpacked)
        .ok()
        .and_then(|entries| entries.flatten().map(|e| e.path()).find(|p| p.is_dir()))
        .ok_or_else(|| format!("{what} {}", words.error_layout))?;
    if target.exists() {
        fs::remove_dir_all(target).map_err(|e| {
            format!(
                "{} {what} {} {} ({e}). {}",
                words.install_cant_replace,
                words.remote_in,
                target.display(),
                words.error_close_and_retry
            )
        })?;
    }
    fs::rename(&root, target).map_err(|e| {
        format!(
            "{} {what} {} {}: {e}",
            words.install_cant_move,
            words.download_into,
            target.display()
        )
    })
}

// ── Java and Maestro ───────────────────────────────────────────────────────

/// The latest Temurin JRE into `<toolchain>/java`, verified against the
/// checksum Adoptium publishes. Never touches a system Java.
pub fn install_java_runtime(log: &Log, words: &Words) -> Result<(), String> {
    let toolchain = toolchain_dir().ok_or_else(|| words.no_data_dir.clone())?;
    install_java_runtime_into(
        &toolchain.join("java"),
        std::env::consts::OS,
        std::env::consts::ARCH,
        log,
        words,
    )
}

/// The latest Temurin JRE built for `os` and `arch` into the folder
/// `target` here (a backend's is copied there from it).
pub fn install_java_runtime_into(
    target: &Path,
    os: &str,
    arch: &str,
    log: &Log,
    words: &Words,
) -> Result<(), String> {
    let toolchain = toolchain_dir().ok_or_else(|| words.no_data_dir.clone())?;
    let query = java_runtime_query(os, arch).ok_or_else(|| words.java_no_build.clone())?;
    log(format!(
        "{} {JAVA_FEATURE} {}",
        words.java_looking_up_prefix, words.java_looking_up_suffix
    ));
    let package = parse_java_runtime(&get_text(&query, false, words)?)
        .ok_or_else(|| words.java_unreadable.clone())?;
    let staging = Staging::new(&toolchain, "java-download", words)?;
    let archive = staging.0.join(&package.name);
    log(format!("{} {}…", words.download_downloading, package.name));
    let digest = download(&package.url, &archive, log, words)?;
    if digest != package.sha256 {
        return Err(format!("{} {}", package.name, words.error_checksum));
    }
    log(words.download_verified.clone());
    let unpacked = staging.0.join("unpacked");
    extract(&archive, &unpacked, words)?;
    let target = target.to_path_buf();
    install_root(&unpacked, &target, words.java_runtime.as_str(), words)?;
    log(format!("{} {}.", words.java_installed, target.display()));
    Ok(())
}

/// The latest Maestro CLI release into `<toolchain>/maestro`, verified
/// against the release's `checksums_sha256.txt`.
pub fn install_maestro_release(log: &Log, words: &Words) -> Result<(), String> {
    let toolchain = toolchain_dir().ok_or_else(|| words.no_data_dir.clone())?;
    install_maestro_into(&toolchain.join("maestro"), log, words)
}

/// The latest Maestro CLI release (one for every system) into the folder
/// `target` here.
pub fn install_maestro_into(target: &Path, log: &Log, words: &Words) -> Result<(), String> {
    const NAME: &str = "maestro.zip";
    const SUMS: &str = "checksums_sha256.txt";
    let toolchain = toolchain_dir().ok_or_else(|| words.no_data_dir.clone())?;
    log(words.maestro_looking_up.clone());
    let release = latest_release(
        MAESTRO_REPO,
        |_| vec![NAME.to_string(), SUMS.to_string()],
        &words.maestro_unreadable,
        words,
    )?;
    let asset = |wanted: &str| {
        release
            .assets
            .iter()
            .find(|(name, _)| name == wanted)
            .map(|(_, url)| url.clone())
    };
    let url = asset(NAME)
        .ok_or_else(|| format!("Maestro {} {} {NAME}.", release.version, words.has_no))?;
    let sums = asset(SUMS)
        .ok_or_else(|| format!("Maestro {} {}", release.version, words.maestro_no_checksums))?;
    let staging = Staging::new(&toolchain, "maestro-download", words)?;
    let archive = staging.0.join(NAME);
    log(format!(
        "{} {} {}",
        words.maestro_downloading, release.version, words.maestro_size_suffix
    ));
    let digest = download(&url, &archive, log, words)?;
    verify(NAME, &digest, &get_text(&sums, false, words)?, words)?;
    log(words.download_verified.clone());
    let unpacked = staging.0.join("unpacked");
    extract(&archive, &unpacked, words)?;
    let target = target.to_path_buf();
    install_root(&unpacked, &target, "Maestro", words)?;
    log(format!(
        "Maestro {} {} {}.",
        release.version,
        words.installed_in,
        target.display()
    ));
    Ok(())
}

// ── uv (for gentle-stream) ─────────────────────────────────────────────────

/// The uv that installs the music player: the version and checksums Gentle
/// Shell's own `/gentle:music` offer pins (`scripts/installer-downloads.mjs`).
const UV_VERSION: &str = "0.13.6";

/// uv's release archive and its sha256 for `(os, arch)` as
/// `std::env::consts` names them; gentle-stream runs on macOS and Linux only.
pub fn uv_asset(os: &str, arch: &str) -> Option<(&'static str, &'static str)> {
    Some(match (os, arch) {
        ("macos", "aarch64") => (
            "uv-aarch64-apple-darwin.tar.gz",
            "60fbd5c8a1ed681845eea28d9d622fcde03c51e91a43465b64a1e17db1ed3472",
        ),
        ("macos", "x86_64") => (
            "uv-x86_64-apple-darwin.tar.gz",
            "63ba17fdda55ad1a230d4b37fc6017ffa10c23688c83818bd3bfdf914c652a02",
        ),
        ("linux", "x86_64") => (
            "uv-x86_64-unknown-linux-gnu.tar.gz",
            "f29c3e94ffabd7e6f3ba521dba169a9b7ec12100bf3257087f0f24f6123f3645",
        ),
        ("linux", "aarch64") => (
            "uv-aarch64-unknown-linux-gnu.tar.gz",
            "229e194255c7958d86d56e8790d969a6f74736592133f0dfd0076f754c642c1d",
        ),
        _ => return None,
    })
}

/// The pinned uv into `target` (its executable only), verified against the
/// pinned checksum; nothing happens when that uv is already there.
pub fn install_uv(target: &Path, log: &Log, words: &Words) -> Result<(), String> {
    if capture(target, &["--version"])
        .is_some_and(|(ok, out)| ok && out.starts_with(&format!("uv {UV_VERSION} ")))
    {
        return Ok(());
    }
    download_uv(
        target,
        std::env::consts::OS,
        std::env::consts::ARCH,
        log,
        words,
    )
}

/// The pinned uv built for `os` and `arch` into `target` here (a backend's
/// is copied there from it), verified against the pinned checksum.
pub fn download_uv(
    target: &Path,
    os: &str,
    arch: &str,
    log: &Log,
    words: &Words,
) -> Result<(), String> {
    let (name, sha256) = uv_asset(os, arch).ok_or_else(|| words.uv_no_build.clone())?;
    let dir = target.parent().ok_or_else(|| words.uv_no_target.clone())?;
    fs::create_dir_all(dir)
        .map_err(|e| format!("{} {}: {e}", words.error_create, dir.display()))?;
    let staging = Staging::new(dir, "uv-download", words)?;
    let archive = staging.0.join(name);
    log(format!("{} uv {UV_VERSION}…", words.download_downloading));
    let digest = download(
        &format!("https://github.com/astral-sh/uv/releases/download/{UV_VERSION}/{name}"),
        &archive,
        log,
        words,
    )?;
    if digest != sha256 {
        return Err(format!("{name} {}", words.error_pinned_checksum));
    }
    let unpacked = staging.0.join("unpacked");
    extract(&archive, &unpacked, words)?;
    let uv = find_file(&unpacked, "uv").ok_or_else(|| words.uv_no_executable.clone())?;
    fs::copy(&uv, target).map_err(|e| format!("{} uv: {e}", words.error_install))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        fs::set_permissions(target, fs::Permissions::from_mode(0o755))
            .map_err(|e| format!("{} {e}", words.uv_cant_chmod))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// The Docs screen names the renderer's version and repository.
    #[test]
    fn the_renderer_source_names_its_version_and_repository() {
        assert_eq!(
            diagram_renderer_source(),
            "merman 0.10.0 from github.com/Latias94/merman"
        );
    }

    /// A connection that drops halfway resumes with a Range request, and the
    /// digest covers the whole file exactly once.
    #[test]
    fn a_dropped_download_resumes_where_it_stopped() {
        use sha2::{Digest as _, Sha256};
        use std::io::{BufRead as _, BufReader};
        use std::net::TcpListener;
        let body: Vec<u8> = (0..300_000u32).map(|i| (i % 251) as u8).collect();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let served = body.clone();
        let server = std::thread::spawn(move || {
            let mut ranges = Vec::new();
            for _ in 0..2 {
                let (stream, _) = listener.accept().unwrap();
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                let mut from = None;
                loop {
                    let mut line = String::new();
                    reader.read_line(&mut line).unwrap();
                    if line.trim().is_empty() {
                        break;
                    }
                    if let Some(v) = line.to_ascii_lowercase().strip_prefix("range: bytes=") {
                        from = v.trim().trim_end_matches('-').parse::<usize>().ok();
                    }
                }
                ranges.push(from);
                let mut stream = stream;
                match from {
                    // First answer: the full length promised, a third sent, then hang up.
                    None => {
                        let head = format!(
                            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n",
                            served.len()
                        );
                        stream.write_all(head.as_bytes()).unwrap();
                        stream.write_all(&served[..100_000]).unwrap();
                    }
                    Some(from) => {
                        let rest = &served[from..];
                        let head = format!(
                            "HTTP/1.1 206 Partial Content\r\nContent-Length: {}\r\nContent-Range: bytes {from}-{}/{}\r\n\r\n",
                            rest.len(),
                            served.len() - 1,
                            served.len()
                        );
                        stream.write_all(head.as_bytes()).unwrap();
                        stream.write_all(rest).unwrap();
                    }
                }
            }
            ranges
        });
        let dir = std::env::temp_dir().join(format!("gs-fetch-resume-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let dest = dir.join("file.bin");
        let digest = download(
            &format!("http://127.0.0.1:{port}/file.bin"),
            &dest,
            &|_| {},
            &Words::english(),
        )
        .unwrap();
        assert_eq!(server.join().unwrap(), vec![None, Some(100_000)]);
        assert_eq!(fs::read(&dest).unwrap(), body);
        let expected: String = Sha256::digest(&body)
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        assert_eq!(digest, expected);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn picks_the_newest_qualifying_node_22_lts() {
        let index = json!([
            {"version": "v24.2.0", "lts": false},
            {"version": "v23.11.0", "lts": false},
            {"version": "v22.21.1", "lts": "Jod"},
            {"version": "v22.19.0", "lts": "Jod"},
            {"version": "v22.18.0", "lts": "Jod"},
            {"version": "v20.19.0", "lts": "Iron"}
        ]);
        assert_eq!(pick_node22(&index).as_deref(), Some("v22.21.1"));
        let too_old =
            json!([{"version": "v22.18.0", "lts": "Jod"}, {"version": "v22.20.0", "lts": false}]);
        assert_eq!(pick_node22(&too_old), None);
    }

    #[test]
    fn node_assets_per_platform() {
        let v = "v22.21.1";
        assert_eq!(
            node_asset(v, "macos", "aarch64").as_deref(),
            Some("node-v22.21.1-darwin-arm64.tar.gz")
        );
        assert_eq!(
            node_asset(v, "macos", "x86_64").as_deref(),
            Some("node-v22.21.1-darwin-x64.tar.gz")
        );
        assert_eq!(
            node_asset(v, "linux", "x86_64").as_deref(),
            Some("node-v22.21.1-linux-x64.tar.gz")
        );
        assert_eq!(
            node_asset(v, "linux", "aarch64").as_deref(),
            Some("node-v22.21.1-linux-arm64.tar.gz")
        );
        assert_eq!(
            node_asset(v, "windows", "x86_64").as_deref(),
            Some("node-v22.21.1-win-x64.zip")
        );
        assert_eq!(
            node_asset(v, "windows", "aarch64").as_deref(),
            Some("node-v22.21.1-win-arm64.zip")
        );
        assert_eq!(node_asset(v, "linux", "arm"), None);
        assert_eq!(node_asset(v, "freebsd", "x86_64"), None);
    }

    #[test]
    fn finds_an_asset_in_shasums256() {
        let a = "a".repeat(64);
        let b = "B".repeat(64);
        let sums = format!(
            "{a}  node-v22.21.1-darwin-arm64.tar.gz\n{b}  node-v22.21.1-win-x64.zip\n{a}  node-v22.21.1-win-x64.7z\n"
        );
        assert_eq!(
            expected_digest(&sums, "node-v22.21.1-win-x64.zip"),
            Some("b".repeat(64))
        );
        assert_eq!(
            expected_digest(&sums, "node-v22.21.1-linux-x64.tar.gz"),
            None
        );
        assert!(
            verify(
                "node-v22.21.1-win-x64.zip",
                &"b".repeat(64),
                &sums,
                &Words::english()
            )
            .is_ok()
        );
        assert!(
            verify(
                "node-v22.21.1-win-x64.zip",
                &"c".repeat(64),
                &sums,
                &Words::english()
            )
            .is_err()
        );
        assert!(verify("missing.zip", &"c".repeat(64), &sums, &Words::english()).is_err());
    }

    #[test]
    fn engram_assets_and_release() {
        assert_eq!(
            engram_asset("1.12.0", "macos", "aarch64").as_deref(),
            Some("engram_1.12.0_darwin_arm64.tar.gz")
        );
        assert_eq!(
            engram_asset("1.12.0", "linux", "x86_64").as_deref(),
            Some("engram_1.12.0_linux_amd64.tar.gz")
        );
        assert_eq!(
            engram_asset("1.12.0", "windows", "x86_64").as_deref(),
            Some("engram_1.12.0_windows_amd64.zip")
        );
        let release = parse_release(
            r#"{"tag_name":"v1.12.0","assets":[{"name":"checksums.txt","browser_download_url":"https://x/c"}]}"#,
        )
        .unwrap();
        assert_eq!(release.version, "1.12.0");
        assert_eq!(
            release.assets,
            vec![("checksums.txt".to_string(), "https://x/c".to_string())]
        );
    }

    /// Without the API's list, a release's files are where GitHub always has them.
    #[test]
    fn a_release_the_api_does_not_list_has_its_files_at_known_addresses() {
        let release = release_at(ENGRAM_REPO, "v3.9.0", &["checksums.txt".to_string()]);
        assert_eq!(release.version, "3.9.0");
        assert_eq!(
            release.assets,
            vec![(
                "checksums.txt".to_string(),
                "https://github.com/Gentleman-Programming/engram/releases/download/v3.9.0/checksums.txt"
                    .to_string()
            )]
        );
        let maestro = release_at(MAESTRO_REPO, "cli-2.14.0", &["maestro.zip".to_string()]);
        assert_eq!(maestro.version, "cli-2.14.0");
        assert!(
            maestro.assets[0]
                .1
                .ends_with("/download/cli-2.14.0/maestro.zip")
        );
    }

    #[test]
    fn java_runtime_query_and_package() {
        assert_eq!(
            java_runtime_query("macos", "aarch64").as_deref(),
            Some(
                "https://api.adoptium.net/v3/assets/latest/21/hotspot?os=mac&architecture=aarch64&image_type=jre&vendor=eclipse"
            )
        );
        assert!(
            java_runtime_query("windows", "x86_64")
                .unwrap()
                .contains("os=windows&architecture=x64")
        );
        assert_eq!(java_runtime_query("linux", "arm"), None);
        let json = r#"[{"binary":{"package":{"name":"OpenJDK21U-jre.tar.gz","link":"https://x/j.tar.gz","checksum":"ABC123"}}}]"#;
        assert_eq!(
            parse_java_runtime(json),
            Some(Package {
                name: "OpenJDK21U-jre.tar.gz".into(),
                url: "https://x/j.tar.gz".into(),
                sha256: "abc123".into(),
            })
        );
        assert_eq!(parse_java_runtime("[]"), None);
    }
}
