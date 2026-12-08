//! Updates for this app itself, from its GitHub releases.
//!
//! The latest release is checked on startup (stable builds only, cached for
//! six hours) and on demand from Configuration → App. Nothing is installed
//! until the user clicks: the platform archive is downloaded, verified against
//! the release's `SHA256SUMS`, extracted and swapped in place of the running
//! app, and "Restart now" relaunches it once this process has quit.
//!
//! The cache and the "Skip this version" choice live in
//! `<data dir>/gentle-shell-gpui/app-update.json`.

use std::io;
use std::path::PathBuf;

use gpui_kit::{App, BorrowAppContext as _, Global, Task};

use crate::shared::language;

mod archive;
mod cache;
mod install;
mod network;
mod relaunch;
mod release;
mod server;

// The extraction functions are `crate::features`'s: the setup installs unpack
// their downloads with the same code, and their words are read here.
pub(in crate::features) use archive::{extract_tar_gz, extract_tar_xz, extract_zip};
pub use release::{Release, expected_digest, is_dev};

use cache::{check_blocking, skip_blocking};
use install::install_blocking;
use relaunch::{remove_leftovers, spawn_relaunch};
use release::{Outcome, platform_asset};

pub const CURRENT: &str = env!("CARGO_PKG_VERSION");
pub const RELEASES_URL: &str =
    "https://github.com/Gentleman-Programming/gentle-shell-gpui/releases";
const SUMS: &str = "SHA256SUMS";
/// The executable inside every archive (`.exe` on Windows).
const BINARY: &str = "gentle-shell-gpui";
/// The server this app runs for its agents, beside itself where it is its
/// own file (`server::ensure`).
const SERVER: &str = "gentle-shell-server";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Problem {
    pub message: String,
    /// Somewhere to go instead (the releases page).
    pub link: Option<String>,
}

/// The text an update's failures are said in: the check and the install run
/// on the background executor, where there is no `&App` to read the interface
/// language from, so the screen resolves these before handing the job over.
pub(super) struct Words {
    // install
    pub(super) build_dir: String,
    pub(super) translocated: String,
    pub(super) platform_unavailable: String,
    pub(super) platform_unavailable_suffix: String,
    pub(super) not_writable: String,
    pub(super) not_writable_suffix: String,
    pub(super) stage_failed: String,
    pub(super) replace_failed: String,
    pub(super) no_running_app: String,
    pub(super) release: String,
    pub(super) no_download_for: String,
    pub(super) no_sums: String,
    pub(super) no_download_folder: String,
    pub(super) extract_failed: String,
    pub(super) unexpected_archive: String,
    // network
    pub(super) reach_github: String,
    pub(super) http: String,
    pub(super) for_url: String,
    pub(super) no_release: String,
    pub(super) rate_limit: String,
    pub(super) read_answer: String,
    pub(super) not_stable: String,
    pub(super) create_download: String,
    pub(super) interrupted: String,
    pub(super) too_large: String,
    pub(super) write_download: String,
    pub(super) read_sums: String,
    // release
    pub(super) sums_no_entry: String,
    pub(super) verification_failed: String,
    pub(super) expected: String,
    pub(super) nothing_installed: String,
    // archive
    pub(super) one_app: String,
    pub(super) no_macos_binary: String,
    pub(super) archive_missing: String,
    pub(super) extraction: Extraction,
    // cache
    pub(super) no_data_dir: String,
}

impl Words {
    pub(super) fn read(cx: &App) -> Self {
        Self {
            build_dir: language::text(cx, "app_update.error.build_dir"),
            translocated: language::text(cx, "app_update.error.translocated"),
            platform_unavailable: language::text(cx, "app_update.error.platform_unavailable"),
            platform_unavailable_suffix: language::text(
                cx,
                "app_update.error.platform_unavailable_suffix",
            ),
            not_writable: language::text(cx, "app_update.error.not_writable"),
            not_writable_suffix: language::text(cx, "app_update.error.not_writable_suffix"),
            stage_failed: language::text(cx, "app_update.error.stage_failed"),
            replace_failed: language::text(cx, "app_update.error.replace_failed"),
            no_running_app: language::text(cx, "app_update.error.no_running_app"),
            release: language::text(cx, "app_update.error.release"),
            no_download_for: language::text(cx, "app_update.error.no_download_for"),
            no_sums: language::text(cx, "app_update.error.no_sums"),
            no_download_folder: language::text(cx, "app_update.error.no_download_folder"),
            extract_failed: language::text(cx, "app_update.error.extract_failed"),
            unexpected_archive: language::text(cx, "app_update.error.unexpected_archive"),
            reach_github: language::text(cx, "app_update.error.reach_github"),
            http: language::text(cx, "app_update.error.http"),
            for_url: language::text(cx, "app_update.error.for_url"),
            no_release: language::text(cx, "app_update.error.no_release"),
            rate_limit: language::text(cx, "app_update.error.rate_limit"),
            read_answer: language::text(cx, "app_update.error.read_answer"),
            not_stable: language::text(cx, "app_update.error.not_stable"),
            create_download: language::text(cx, "app_update.error.create_download"),
            interrupted: language::text(cx, "app_update.error.interrupted"),
            too_large: language::text(cx, "app_update.error.too_large"),
            write_download: language::text(cx, "app_update.error.write_download"),
            read_sums: language::text(cx, "app_update.error.read_sums"),
            sums_no_entry: language::text(cx, "app_update.error.sums_no_entry"),
            verification_failed: language::text(cx, "app_update.error.verification_failed"),
            expected: language::text(cx, "app_update.error.expected"),
            nothing_installed: language::text(cx, "app_update.error.nothing_installed"),
            one_app: language::text(cx, "app_update.error.one_app"),
            no_macos_binary: language::text(cx, "app_update.error.no_macos_binary"),
            archive_missing: language::text(cx, "app_update.error.archive_missing"),
            extraction: Extraction::of(|key| language::text(cx, key)),
            no_data_dir: language::text(cx, "app_update.error.no_data_dir"),
        }
    }

    /// The words in English, as the catalog ships them: a job is exercised
    /// without an `&App` to read the interface language from.
    #[cfg(test)]
    pub(super) fn english() -> Self {
        let catalog = gentle_core::locale::Catalog::builtin();
        let text = |key: &'static str| catalog.text("en", key).to_string();
        Self {
            build_dir: text("app_update.error.build_dir"),
            translocated: text("app_update.error.translocated"),
            platform_unavailable: text("app_update.error.platform_unavailable"),
            platform_unavailable_suffix: text("app_update.error.platform_unavailable_suffix"),
            not_writable: text("app_update.error.not_writable"),
            not_writable_suffix: text("app_update.error.not_writable_suffix"),
            stage_failed: text("app_update.error.stage_failed"),
            replace_failed: text("app_update.error.replace_failed"),
            no_running_app: text("app_update.error.no_running_app"),
            release: text("app_update.error.release"),
            no_download_for: text("app_update.error.no_download_for"),
            no_sums: text("app_update.error.no_sums"),
            no_download_folder: text("app_update.error.no_download_folder"),
            extract_failed: text("app_update.error.extract_failed"),
            unexpected_archive: text("app_update.error.unexpected_archive"),
            reach_github: text("app_update.error.reach_github"),
            http: text("app_update.error.http"),
            for_url: text("app_update.error.for_url"),
            no_release: text("app_update.error.no_release"),
            rate_limit: text("app_update.error.rate_limit"),
            read_answer: text("app_update.error.read_answer"),
            not_stable: text("app_update.error.not_stable"),
            create_download: text("app_update.error.create_download"),
            interrupted: text("app_update.error.interrupted"),
            too_large: text("app_update.error.too_large"),
            write_download: text("app_update.error.write_download"),
            read_sums: text("app_update.error.read_sums"),
            sums_no_entry: text("app_update.error.sums_no_entry"),
            verification_failed: text("app_update.error.verification_failed"),
            expected: text("app_update.error.expected"),
            nothing_installed: text("app_update.error.nothing_installed"),
            one_app: text("app_update.error.one_app"),
            no_macos_binary: text("app_update.error.no_macos_binary"),
            archive_missing: text("app_update.error.archive_missing"),
            extraction: Extraction::english(),
            no_data_dir: text("app_update.error.no_data_dir"),
        }
    }
}

/// The text a failed extraction is said in. Extraction answers with an
/// `io::Error`, which carries only its message, and it runs wherever the
/// archive is unpacked (the background executor, or a caller without an
/// `&App`), so those words are read where there is a context and handed over.
///
/// It is apart from [`Words`] because the toolchain installs under `setup`
/// unpack archives too, with their own words.
pub(super) struct Extraction {
    pub(super) entry_outside: String,
    pub(super) links_prefix: String,
    pub(super) links_suffix: String,
    pub(super) symlink_suffix: String,
    pub(super) not_xz: String,
}

impl Extraction {
    /// One field per text, each read by its key.
    pub(super) fn of(text: impl Fn(&'static str) -> String) -> Self {
        Self {
            entry_outside: text("app_update.error.entry_outside"),
            links_prefix: text("app_update.error.links_prefix"),
            links_suffix: text("app_update.error.links_suffix"),
            symlink_suffix: text("app_update.error.symlink_suffix"),
            not_xz: text("app_update.error.not_xz"),
        }
    }

    /// The words in English, as the catalog ships them: extraction is
    /// exercised without an `&App` to read the interface language from.
    #[cfg(test)]
    pub(super) fn english() -> Self {
        let catalog = gentle_core::locale::Catalog::builtin();
        Self::of(|key| catalog.text("en", key).to_string())
    }
}

impl Problem {
    fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            link: None,
        }
    }

    fn with_releases(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            link: Some(RELEASES_URL.to_string()),
        }
    }
}

fn fail(what: impl Into<String>) -> impl FnOnce(io::Error) -> Problem {
    let what = what.into();
    move |e| Problem::new(format!("{what}: {e}"))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Phase {
    Downloading(u64, Option<u64>),
    Installing,
}

// ---------------------------------------------------------------------------
// App state

#[derive(Debug, Clone, PartialEq)]
pub enum Status {
    /// No answer yet (development builds don't check on startup).
    Idle,
    Checking,
    UpToDate,
    Skipped(String),
    Available(Release),
    Downloading {
        release: Release,
        done: u64,
        total: Option<u64>,
    },
    Installing(Release),
    /// Installed; "Restart now" opens `relaunch`.
    Ready {
        release: Release,
        relaunch: PathBuf,
    },
    /// The last check or install failed; `release` can be retried.
    Failed {
        problem: Problem,
        release: Option<Release>,
    },
}

impl Status {
    /// Checking, installing, or waiting for the restart: no new check.
    pub fn busy(&self) -> bool {
        matches!(
            self,
            Status::Checking
                | Status::Downloading { .. }
                | Status::Installing(_)
                | Status::Ready { .. }
        )
    }

    /// A release the user can install right now.
    pub fn installable(&self) -> Option<&Release> {
        match self {
            Status::Available(release)
            | Status::Failed {
                release: Some(release),
                ..
            } => Some(release),
            _ => None,
        }
    }
}

pub struct AppUpdate {
    pub status: Status,
    _job: Task<()>,
}

impl Global for AppUpdate {}

fn set_status(status: Status, cx: &mut App) {
    cx.update_global::<AppUpdate, _>(|update, _| update.status = status);
}

pub fn status(cx: &App) -> &Status {
    &cx.global::<AppUpdate>().status
}

/// The title-bar pill: `(label, tooltip)` while an update waits for the user.
pub fn badge(cx: &App) -> Option<(String, String)> {
    let available = |version: &str| {
        format!(
            "Gentle Shell {version} {}",
            language::text(cx, "app_update.available")
        )
    };
    match &cx.try_global::<AppUpdate>()?.status {
        Status::Available(r) => Some((
            language::text(cx, "app_update.badge.update"),
            available(&r.version),
        )),
        Status::Downloading { release: r, .. } | Status::Installing(r) => Some((
            language::text(cx, "app_update.badge.updating"),
            format!(
                "{} {}",
                language::text(cx, "app_update.installing_prefix"),
                r.version
            ),
        )),
        Status::Ready { release: r, .. } => Some((
            language::text(cx, "app_update.badge.restart"),
            format!(
                "Gentle Shell {} {}",
                r.version,
                language::text(cx, "app_update.installed")
            ),
        )),
        _ => None,
    }
}

/// Register the state and, for release builds, check in the background.
pub fn init(cx: &mut App) {
    cx.set_global(AppUpdate {
        status: Status::Idle,
        _job: Task::ready(()),
    });
    cx.background_executor()
        .spawn(async { remove_leftovers() })
        .detach();
    if !is_dev(CURRENT) {
        check(false, cx);
        // An install that arrived without the server it runs for its agents
        // (#674) cannot start a tab: fetch this release's own one, once,
        // while the window opens. With a server already beside the app this
        // returns at once.
        let words = Words::read(cx);
        cx.background_executor()
            .spawn(async move {
                if let Err(error) = server::ensure(CURRENT, &words) {
                    eprintln!("the server could not be fetched: {}", error.message);
                }
            })
            .detach();
    }
}

/// Ask GitHub (or, on startup, the six-hour cache). Startup failures stay
/// quiet; a manual check reports them.
pub fn check(manual: bool, cx: &mut App) {
    if status(cx).busy() {
        return;
    }
    set_status(Status::Checking, cx);
    let words = Words::read(cx);
    let job = cx.spawn(async move |cx| {
        let result = cx
            .background_executor()
            .spawn(async move { check_blocking(manual, &words) })
            .await;
        let status = match result {
            Ok(Outcome::UpToDate) => Status::UpToDate,
            Ok(Outcome::Skipped(version)) => Status::Skipped(version),
            Ok(Outcome::Available(release)) => Status::Available(release),
            Err(problem) if manual => Status::Failed {
                problem,
                release: None,
            },
            Err(_) => Status::Idle,
        };
        cx.update(|cx| set_status(status, cx));
    });
    cx.global_mut::<AppUpdate>()._job = job;
}

/// Download & install the offered release; only ever from a user's click.
pub fn install(cx: &mut App) {
    let Some(release) = status(cx).installable().cloned() else {
        return;
    };
    let size = platform_asset(&release).map(|a| a.size).filter(|s| *s > 0);
    set_status(
        Status::Downloading {
            release: release.clone(),
            done: 0,
            total: size,
        },
        cx,
    );
    let (tx, rx) = async_channel::unbounded::<Phase>();
    let words = Words::read(cx);
    let job = cx.spawn(async move |cx| {
        let work = cx.background_executor().spawn({
            let release = release.clone();
            async move {
                install_blocking(&release, &words, &mut |phase| {
                    let _ = tx.try_send(phase);
                })
            }
        });
        while let Ok(phase) = rx.recv().await {
            let status = match phase {
                Phase::Downloading(done, total) => Status::Downloading {
                    release: release.clone(),
                    done,
                    total,
                },
                Phase::Installing => Status::Installing(release.clone()),
            };
            cx.update(|cx| set_status(status, cx));
        }
        let status = match work.await {
            Ok(relaunch) => Status::Ready { release, relaunch },
            Err(problem) => Status::Failed {
                problem,
                release: Some(release),
            },
        };
        cx.update(|cx| set_status(status, cx));
    });
    cx.global_mut::<AppUpdate>()._job = job;
}

/// "Skip this version": the startup check stays quiet until a newer one.
pub fn skip(cx: &mut App) {
    let Some(release) = status(cx).installable().cloned() else {
        return;
    };
    let words = Words::read(cx);
    let status = match skip_blocking(&release.version, &words) {
        Ok(()) => Status::Skipped(release.version),
        Err(e) => Status::Failed {
            problem: Problem::new(format!(
                "{} {e}",
                language::text(cx, "app_update.error.skip_prefix")
            )),
            release: Some(release),
        },
    };
    set_status(status, cx);
}

/// Schedule the relaunch, then quit. Workspaces are saved by the
/// workspace's `on_app_quit` hook. Quit directly: `App::dispatch_action`
/// routes through the active window, and from a click handler that window
/// is already being updated, so the action would be dropped.
pub fn restart(cx: &mut App) {
    let Status::Ready { release, relaunch } = status(cx).clone() else {
        return;
    };
    match spawn_relaunch(&relaunch) {
        Ok(()) => cx.quit(),
        Err(e) => set_status(
            Status::Failed {
                problem: Problem::new(format!(
                    "Gentle Shell {} {} ({e}). {}",
                    release.version,
                    language::text(cx, "app_update.error.restart_prefix"),
                    language::text(cx, "app_update.error.restart_suffix")
                )),
                release: None,
            },
            cx,
        ),
    }
}

/// Scratch directories, releases and bundles shared by the children's tests.
#[cfg(test)]
mod test_support {
    use std::fs;
    use std::path::{Path, PathBuf};

    use super::cache::now_ms;
    use super::{BINARY, RELEASES_URL, Release};

    pub(super) fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "gs-app-update-{tag}-{}-{}",
            std::process::id(),
            now_ms()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    pub(super) fn release(version: &str) -> Release {
        Release {
            version: version.into(),
            notes_url: format!("{RELEASES_URL}/tag/v{version}"),
            assets: Vec::new(),
        }
    }

    pub(super) fn fake_bundle(root: &Path, name: &str, body: &str) -> PathBuf {
        let bundle = root.join(name);
        let macos = bundle.join("Contents/MacOS");
        fs::create_dir_all(&macos).unwrap();
        fs::write(macos.join(BINARY), body).unwrap();
        bundle
    }
}
