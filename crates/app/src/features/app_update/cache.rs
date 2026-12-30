//! `app-update.json`: the six-hour cache of the latest release, the "Skip
//! this version" choice and the version whose archive was downloaded for its
//! pseudoconsole, and the blocking check and skip built on it.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use super::network::fetch_release;
use super::release::{Outcome, Release, decide};
use super::{CURRENT, Problem, Words};

/// A fresh answer is trusted for six hours.
const TTL_MS: u64 = 6 * 60 * 60 * 1000;

#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Store {
    #[serde(default)]
    checked_at: u64,
    #[serde(default)]
    latest: Option<Release>,
    #[serde(default)]
    skipped: Option<String>,
    /// The version whose archive was last downloaded whole to bring its
    /// pseudoconsole, whatever came of it.
    #[serde(default)]
    conpty_downloaded: Option<String>,
}

pub(super) fn store_path() -> Option<PathBuf> {
    crate::shared::data_dir::app().map(|dir| dir.join("app-update.json"))
}

fn read_store(path: &Path) -> Store {
    fs::read_to_string(path)
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or_default()
}

fn write_store(path: &Path, store: &Store) -> io::Result<()> {
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir)?;
    }
    let tmp = path.with_extension("json.tmp");
    fs::write(&tmp, serde_json::to_string_pretty(store)? + "\n")?;
    fs::rename(&tmp, path)
}

/// Change what the file holds now: the startup check and the pseudoconsole's
/// repair both write it, at the same time.
fn update_store(path: &Path, change: impl FnOnce(&mut Store)) -> io::Result<()> {
    static WRITING: Mutex<()> = Mutex::new(());
    let _writing = WRITING.lock().unwrap_or_else(PoisonError::into_inner);
    let mut store = read_store(path);
    change(&mut store);
    write_store(path, &store)
}

pub(super) fn conpty_downloaded(path: &Path, version: &str) -> bool {
    read_store(path).conpty_downloaded.as_deref() == Some(version)
}

/// Whether a download could be remembered at all.
pub(super) fn ensure_store_writable(path: &Path) -> io::Result<()> {
    update_store(path, |_| {})
}

pub(super) fn remember_conpty_download(path: &Path, version: &str) -> io::Result<()> {
    update_store(path, |store| {
        store.conpty_downloaded = Some(version.to_string());
    })
}

pub(super) fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

fn cached(store: &Store, now: u64) -> Option<&Release> {
    store
        .latest
        .as_ref()
        .filter(|_| now.saturating_sub(store.checked_at) < TTL_MS)
}

/// Blocking: the startup (cached) or manual (fresh) answer.
pub(super) fn check_blocking(manual: bool, words: &Words) -> Result<Outcome, Problem> {
    let path = store_path();
    let store = path.as_deref().map(read_store).unwrap_or_default();
    let now = now_ms();
    let release = match cached(&store, now).filter(|_| !manual) {
        Some(release) => release.clone(),
        None => {
            let release = fetch_release(words)?;
            if let Some(path) = &path {
                let _ = update_store(path, |store| {
                    store.latest = Some(release.clone());
                    store.checked_at = now;
                });
            }
            release
        }
    };
    Ok(decide(CURRENT, release, store.skipped.as_deref(), manual))
}

pub(super) fn skip_blocking(version: &str, words: &Words) -> io::Result<()> {
    let path = store_path().ok_or_else(|| io::Error::other(words.no_data_dir.clone()))?;
    update_store(&path, |store| store.skipped = Some(version.to_string()))
}

#[cfg(test)]
mod tests {
    use super::super::test_support::{release, temp_dir};
    use super::*;

    #[test]
    fn caches_for_six_hours() {
        let store = Store {
            checked_at: 1_000,
            latest: Some(release("0.2.0")),
            skipped: None,
            conpty_downloaded: None,
        };
        assert!(cached(&store, 1_000 + TTL_MS - 1).is_some());
        assert!(cached(&store, 1_000 + TTL_MS).is_none());
        let dir = temp_dir("store");
        let path = dir.join("app-update.json");
        write_store(&path, &store).unwrap();
        let read = read_store(&path);
        assert_eq!(read.latest, store.latest);
        assert_eq!(read.checked_at, 1_000);
        fs::remove_dir_all(&dir).unwrap();
    }

    /// The file of a version from before the download was remembered loads
    /// whole, and remembering one keeps the rest of it.
    #[test]
    fn remembering_a_download_keeps_what_an_older_version_saved() {
        let dir = temp_dir("store-older");
        let path = dir.join("app-update.json");
        let latest = serde_json::to_string(&release("0.2.0")).unwrap();
        let older = format!(r#"{{"checkedAt":1000,"latest":{latest},"skipped":"0.2.0"}}"#);
        fs::write(&path, older).unwrap();
        assert!(!conpty_downloaded(&path, "0.1.41"));
        remember_conpty_download(&path, "0.1.41").unwrap();
        assert!(conpty_downloaded(&path, "0.1.41"));
        let store = read_store(&path);
        assert_eq!(store.checked_at, 1_000);
        assert_eq!(store.latest, Some(release("0.2.0")));
        assert_eq!(store.skipped.as_deref(), Some("0.2.0"));
        fs::remove_dir_all(&dir).unwrap();
    }
}
