//! GitHub requests: the `releases/latest` lookup (or a version's own
//! release), `SHA256SUMS`, and the archive download, hashed while it
//! streams to disk.

use std::fs;
use std::io::{Read as _, Write as _};
use std::path::Path;
use std::time::Duration;

use super::release::{Release, hex, parse_release, release_tagged};
use super::{Phase, Problem, Words, fail};
use crate::shared::http::{GITHUB, latest_release_tag};

const REPO: &str = "Gentleman-Programming/gentle-shell-gpui";
const USER_AGENT: &str = concat!("gentle-shell-gpui/", env!("CARGO_PKG_VERSION"));
const CHECK_TIMEOUT: Duration = Duration::from_secs(15);

fn agent(download: bool) -> ureq::Agent {
    let config = crate::shared::http::config().http_status_as_error(false);
    let config = if download {
        config
            .timeout_connect(Some(Duration::from_secs(20)))
            .timeout_per_read(Some(Duration::from_secs(60)))
    } else {
        config.timeout_global(Some(CHECK_TIMEOUT))
    };
    config.build().into()
}

fn get(
    agent: &ureq::Agent,
    url: &str,
    words: &Words,
) -> Result<ureq::http::Response<ureq::Body>, Problem> {
    let response = agent
        .get(url)
        .header("User-Agent", USER_AGENT)
        .call()
        .map_err(|e| Problem::new(format!("{} {e}", words.reach_github)))?;
    let status = response.status().as_u16();
    if (200..300).contains(&status) {
        Ok(response)
    } else {
        Err(Problem::new(format!(
            "{} {status} {} {url}",
            words.http, words.for_url
        )))
    }
}

pub(super) fn fetch_release(words: &Words) -> Result<Release, Problem> {
    match fetch_release_at("latest", words) {
        Ok(Some(release)) => Ok(release),
        Ok(None) => latest_release_tag(GITHUB, REPO)
            .and_then(|tag| release_tagged(&format!("{GITHUB}/{REPO}"), &tag))
            .ok_or_else(|| Problem::new(words.rate_limit.clone())),
        Err(problem) => Err(problem),
    }
}

/// The release tagged `v<version>`, read as the latest one is.
pub(super) fn fetch_tagged_release(version: &str, words: &Words) -> Result<Release, Problem> {
    let tag = format!("v{version}");
    match fetch_release_at(&format!("tags/{tag}"), words)? {
        Some(release) => Ok(release),
        None => release_tagged(&format!("{GITHUB}/{REPO}"), &tag)
            .ok_or_else(|| Problem::new(words.rate_limit.clone())),
    }
}

/// `which` release as GitHub's API tells it; `None` when it takes no more
/// requests from this network for now.
fn fetch_release_at(which: &str, words: &Words) -> Result<Option<Release>, Problem> {
    let mut response = agent(false)
        .get(format!(
            "https://api.github.com/repos/{REPO}/releases/{which}"
        ))
        .header("User-Agent", USER_AGENT)
        .header("Accept", "application/vnd.github+json")
        .header("X-GitHub-Api-Version", "2022-11-28")
        .call()
        .map_err(|e| Problem::new(format!("{} {e}", words.reach_github)))?;
    match response.status().as_u16() {
        200..=299 => {}
        404 => return Err(Problem::new(words.no_release.clone())),
        403 | 429 => return Ok(None),
        status => return Err(Problem::new(format!("{} {status}.", words.http))),
    }
    let body = response
        .body_mut()
        .read_to_string()
        .map_err(|e| Problem::new(format!("{} {e}", words.read_answer)))?;
    parse_release(&body)
        .map(Some)
        .ok_or_else(|| Problem::new(words.not_stable.clone()))
}

/// Stream `url` into `dest`, hashing on the way; returns the sha256 hex.
pub(super) fn download(
    url: &str,
    dest: &Path,
    size: u64,
    progress: &mut dyn FnMut(Phase),
    words: &Words,
) -> Result<String, Problem> {
    use sha2::{Digest as _, Sha256};
    let mut response = get(&agent(true), url, words)?;
    let total = response
        .body()
        .content_length()
        .or((size > 0).then_some(size));
    let mut reader = response.body_mut().as_reader();
    let mut file = fs::File::create(dest).map_err(fail(words.create_download.clone()))?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; 64 * 1024];
    let (mut done, mut reported) = (0u64, 0u64);
    progress(Phase::Downloading(0, total));
    loop {
        let n = reader
            .read(&mut buf)
            .map_err(|e| Problem::new(format!("{} {e}", words.interrupted)))?;
        if n == 0 {
            break;
        }
        done += n as u64;
        if total.is_some_and(|t| done > t) {
            return Err(Problem::new(words.too_large.clone()));
        }
        hasher.update(&buf[..n]);
        file.write_all(&buf[..n])
            .map_err(fail(words.write_download.clone()))?;
        if done - reported >= 256 * 1024 {
            reported = done;
            progress(Phase::Downloading(done, total));
        }
    }
    file.sync_all()
        .map_err(fail(words.write_download.clone()))?;
    progress(Phase::Downloading(done, total));
    Ok(hex(&hasher.finalize()))
}

pub(super) fn fetch_text(url: &str, words: &Words) -> Result<String, Problem> {
    get(&agent(false), url, words)?
        .body_mut()
        .read_to_string()
        .map_err(|e| Problem::new(format!("{} {e}", words.read_sums)))
}
