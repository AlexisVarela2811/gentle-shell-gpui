//! Bringing back a missing `gentle-shell-server`, or one an update couldn't
//! replace, older than the app. An app updated by an
//! updater that replaced only its program (0.1.31's, on Windows and Linux)
//! has no server beside it, and local tabs run their agents only there.
//! Once per run, such an installed app with a stable version downloads its
//! own version's release archive, verifies it against that release's
//! `SHA256SUMS` and puts the server it holds beside itself, as an update
//! does. macOS's server is inside the bundle, which an update swaps whole.
//! On Windows the same goes for the pseudoconsole the terminals run in,
//! which the updaters before it was shipped leave out.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use gentle_core::remote_machines::{server_missing, server_not_repaired};

use super::archive::{extract, find_payload};
use super::cache::{
    conpty_downloaded, ensure_store_writable, remember_conpty_download, store_path,
};
use super::install::{
    add_conpty, archive_and_sums, ensure_writable, has_conpty, install_target, replace_server,
    server_beside,
};
use super::network::{download, fetch_tagged_release, fetch_text};
use super::release::{asset_name, is_dev, verify_digest};
use super::{BINARY, CURRENT, Problem, Words, fail};

const NOT_PLACED: &str = "Couldn't put the server beside the app";

/// The `gentle-shell-server` this app brought beside itself, tried once per
/// run, the first time none is found or an older one is; why not otherwise, as a tab says it.
/// Blocking: call it off the UI thread.
pub fn repair_server() -> Result<PathBuf, String> {
    static REPAIRED: OnceLock<Result<PathBuf, String>> = OnceLock::new();
    REPAIRED
        .get_or_init(|| {
            let words = Words::english();
            let exe = std::env::current_exe()
                .map_err(|e| server_not_repaired(&format!("{}: {e}", words.no_running_app)))?;
            let exe = dunce::canonicalize(&exe).unwrap_or(exe);
            let work = std::env::temp_dir().join(format!("{BINARY}-repair-{}", std::process::id()));
            repair(
                &exe,
                CURRENT,
                std::env::consts::OS,
                std::env::consts::ARCH,
                &work,
                &words,
                |asset, dest| download_own(CURRENT, asset, dest, &words),
            )
        })
        .clone()
}

/// Bring the pseudoconsole beside an app on Windows that lacks it, for the
/// terminals of its next start (or of this one, if none was opened yet).
/// Meanwhile they use Windows' own. A version downloads its archive whole at
/// most once, whatever comes of it; a download that failed is tried again at
/// the next start. Blocking: call it off the UI thread.
pub(super) fn repair_conpty() {
    let words = Words::english();
    let Ok(exe) = std::env::current_exe() else {
        return;
    };
    let exe = dunce::canonicalize(&exe).unwrap_or(exe);
    let work = std::env::temp_dir().join(format!("{BINARY}-conpty-{}", std::process::id()));
    let brought = bring_conpty(
        &exe,
        CURRENT,
        std::env::consts::OS,
        std::env::consts::ARCH,
        &work,
        store_path().as_deref(),
        &words,
        |asset, dest| download_own(CURRENT, asset, dest, &words),
    );
    if let Err(problem) = brought {
        eprintln!(
            "the terminals use Windows' own pseudoconsole: {}",
            problem.message
        );
    }
}

/// [`repair`] for the pseudoconsole: nothing to do where it isn't used, is
/// there already or `store` says this version downloaded it.
#[allow(clippy::too_many_arguments)]
fn bring_conpty(
    exe: &Path,
    version: &str,
    os: &str,
    arch: &str,
    work: &Path,
    store: Option<&Path>,
    words: &Words,
    fetch: impl FnOnce(&str, &Path) -> Result<(String, String), Problem>,
) -> Result<(), Problem> {
    if os != "windows" || has_conpty(exe) || !attempts(exe, version, os, words) {
        return Ok(());
    }
    let store = store.ok_or_else(|| Problem::new(words.no_data_dir.clone()))?;
    if conpty_downloaded(store, version) {
        return Ok(());
    }
    let unsaved = || fail("Couldn't remember the download");
    // Before downloading: what can't be remembered would repeat at every start.
    ensure_store_writable(store).map_err(unsaved())?;
    let fetch = |asset: &str, dest: &Path| {
        let downloaded = fetch(asset, dest)?;
        remember_conpty_download(store, version).map_err(unsaved())?;
        Ok(downloaded)
    };
    from_own_release(exe, version, os, arch, work, words, fetch, |payload| {
        add_conpty(exe, payload).map_err(fail(words.replace_failed.clone()))
    })
}

/// Download the archive `name` of release `version` into `dest`: its
/// SHA-256 and the release's `SHA256SUMS`.
fn download_own(
    version: &str,
    name: &str,
    dest: &Path,
    words: &Words,
) -> Result<(String, String), Problem> {
    let release = fetch_tagged_release(version, words)?;
    let (asset, sums) = archive_and_sums(&release, release.asset(name), words)?;
    let sums = fetch_text(&sums.url, words)?;
    let actual = download(&asset.url, dest, asset.size, &mut |_| {}, words)?;
    Ok((actual, sums))
}

/// Whether `exe` repairs its server at all: an installed app (no Cargo
/// build) on Windows or Linux, of a released version. macOS's server is in
/// the bundle an update swaps whole.
fn attempts(exe: &Path, version: &str, os: &str, words: &Words) -> bool {
    os != "macos" && !is_dev(version) && install_target(exe, os, words).is_ok()
}

/// The archive `exe`'s server can come from, when its folder can take it.
fn archive_for(
    exe: &Path,
    version: &str,
    os: &str,
    arch: &str,
    words: &Words,
) -> Result<String, Problem> {
    let name = asset_name(version, os, arch).ok_or_else(|| {
        Problem::new(format!(
            "{} {version} {} {os}-{arch}.",
            words.release, words.no_download_for
        ))
    })?;
    ensure_writable(exe.parent().unwrap_or(exe), words)?;
    Ok(name)
}

/// `place` what `exe` lacks from the program unpacked out of the
/// `(os, arch)` archive of release `version`, its own: `fetch` downloads
/// the archive it names into the file it is given and answers with the
/// download's SHA-256 and the release's `SHA256SUMS`. It is unpacked in `work`, removed after.
#[allow(clippy::too_many_arguments)]
fn from_own_release<T>(
    exe: &Path,
    version: &str,
    os: &str,
    arch: &str,
    work: &Path,
    words: &Words,
    fetch: impl FnOnce(&str, &Path) -> Result<(String, String), Problem>,
    place: impl FnOnce(&Path) -> Result<T, Problem>,
) -> Result<T, Problem> {
    let name = archive_for(exe, version, os, arch, words)?;
    let _ = fs::remove_dir_all(work);
    fs::create_dir_all(work).map_err(fail(words.no_download_folder.clone()))?;
    let placed = (|| {
        let archive = work.join(&name);
        let (actual, sums) = fetch(&name, &archive)?;
        verify_digest(&name, &actual, &sums, words)?;
        let unpacked = work.join("unpacked");
        extract(&archive, &unpacked, &words.extraction)
            .map_err(fail(words.extract_failed.clone()))?;
        let payload = find_payload(os, &unpacked, version, words)
            .map_err(fail(words.unexpected_archive.clone()))?;
        place(&payload)
    })();
    let _ = fs::remove_dir_all(work);
    placed
}

/// `exe`'s server, from its own release ([`from_own_release`]). Why not, as
/// a tab says it.
pub(super) fn repair(
    exe: &Path,
    version: &str,
    os: &str,
    arch: &str,
    work: &Path,
    words: &Words,
    fetch: impl FnOnce(&str, &Path) -> Result<(String, String), Problem>,
) -> Result<PathBuf, String> {
    if !attempts(exe, version, os, words) {
        // Nothing is tried, so nothing claims a download failed.
        return Err(server_missing(false));
    }
    let placed = from_own_release(exe, version, os, arch, work, words, fetch, |payload| {
        let server = server_beside(payload);
        if !server.is_file() {
            let name = server.file_name().unwrap_or_default().to_string_lossy();
            return Err(Problem::new(format!("{} {name}", words.archive_missing)));
        }
        replace_server(exe, payload).map_err(fail(NOT_PLACED))?;
        Ok(server_beside(exe))
    });
    placed.map_err(|problem| server_not_repaired(&problem.message))
}

#[cfg(test)]
mod tests {
    use std::fs;

    use gentle_core::remote_machines::server_missing;

    use super::super::BINARY;
    use super::super::install::{CONPTY, server_beside};
    use super::super::release::hex;
    use super::super::test_support::temp_dir;
    use super::*;

    const VERSION: &str = "1.2.3";
    const ASSET: &str = "gentle-shell-gpui-1.2.3-linux-x86_64.tar.gz";

    /// A Linux release archive holding the app and, beside it, the server.
    fn linux_archive(dir: &Path) -> Vec<u8> {
        let payload = Path::new("gentle-shell-gpui-1.2.3").join(BINARY);
        let mut tar = tar::Builder::new(flate2::write::GzEncoder::new(
            Vec::new(),
            flate2::Compression::default(),
        ));
        for (path, body) in [
            (payload.clone(), "app"),
            (server_beside(&payload), "server"),
        ] {
            let mut header = tar::Header::new_gnu();
            header.set_size(body.len() as u64);
            header.set_mode(0o755);
            header.set_cksum();
            tar.append_data(&mut header, &path, body.as_bytes())
                .unwrap();
        }
        let bytes = tar.into_inner().unwrap().finish().unwrap();
        fs::write(dir.join(ASSET), &bytes).unwrap();
        bytes
    }

    /// An installed app's folder, holding only the app.
    fn installed(tag: &str) -> (PathBuf, PathBuf) {
        let dir = temp_dir(tag);
        let exe = dir.join(BINARY);
        fs::write(&exe, "app").unwrap();
        (dir.clone(), exe)
    }

    fn names(dir: &Path) -> Vec<String> {
        let mut names: Vec<String> = fs::read_dir(dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        names
    }

    fn sha256(bytes: &[u8]) -> String {
        use sha2::{Digest as _, Sha256};
        hex(&Sha256::digest(bytes))
    }

    #[test]
    fn puts_the_server_of_its_own_verified_release_beside_the_app() {
        let (dir, exe) = installed("repair-ok");
        let source = temp_dir("repair-ok-source");
        let work = temp_dir("repair-ok-work");
        let bytes = linux_archive(&source);
        let mut asked = None;
        let repaired = repair(
            &exe,
            VERSION,
            "linux",
            "x86_64",
            &work,
            &Words::english(),
            |asset, dest| {
                asked = Some(asset.to_string());
                fs::copy(source.join(asset), dest).unwrap();
                Ok((sha256(&bytes), format!("{}  {ASSET}\n", sha256(&bytes))))
            },
        );
        assert_eq!(asked.as_deref(), Some(ASSET));
        assert_eq!(repaired, Ok(server_beside(&exe)));
        assert_eq!(fs::read_to_string(server_beside(&exe)).unwrap(), "server");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let mode = fs::metadata(server_beside(&exe))
                .unwrap()
                .permissions()
                .mode();
            assert_eq!(mode & 0o777, 0o755);
        }
        // The app and its server, nothing staged; the download is gone.
        let server = server_beside(&exe);
        let server = server.file_name().unwrap().to_string_lossy();
        assert_eq!(names(&dir), [BINARY.to_string(), server.into_owned()]);
        assert_eq!(fs::read_to_string(&exe).unwrap(), "app");
        assert!(!work.exists());
        for dir in [dir, source] {
            fs::remove_dir_all(dir).unwrap();
        }
    }

    /// An installed Windows app without its pseudoconsole, and the starts
    /// that look for it.
    struct Conpty {
        dir: PathBuf,
        exe: PathBuf,
        data: PathBuf,
    }

    /// What a start's download comes to.
    #[derive(Clone, Copy)]
    enum Fetch {
        Whole,
        Mismatch,
        WithoutIt,
        Unreachable,
    }

    impl Conpty {
        fn new(tag: &str) -> Self {
            let dir = temp_dir(tag);
            let exe = dir.join(format!("{BINARY}.exe"));
            fs::write(&exe, "app").unwrap();
            let data = temp_dir(&format!("{tag}-data"));
            Self { dir, exe, data }
        }

        /// One start: whether it downloaded, and whether it went well.
        fn start(&self, exe: &Path, version: &str, os: &str, fetch: Fetch) -> (bool, bool) {
            use std::io::Write as _;
            use zip::write::SimpleFileOptions;

            let work = self.data.join("work");
            let mut fetched = false;
            let result = bring_conpty(
                exe,
                version,
                os,
                "x86_64",
                &work,
                Some(&self.data.join("app-update.json")),
                &Words::english(),
                |asset, dest| {
                    fetched = true;
                    if matches!(fetch, Fetch::Unreachable) {
                        return Err(Problem::new("unreachable"));
                    }
                    let app = format!("{BINARY}.exe");
                    let mut held = vec![app.as_str()];
                    if !matches!(fetch, Fetch::WithoutIt) {
                        held.extend(CONPTY);
                    }
                    let mut zip = zip::ZipWriter::new(fs::File::create(dest).unwrap());
                    for name in held {
                        zip.start_file(name, SimpleFileOptions::default()).unwrap();
                        zip.write_all(name.as_bytes()).unwrap();
                    }
                    zip.finish().unwrap();
                    let actual = sha256(&fs::read(dest).unwrap());
                    let published = match fetch {
                        Fetch::Mismatch => sha256(b"other"),
                        _ => actual.clone(),
                    };
                    Ok((actual, format!("{published}  {asset}\n")))
                },
            );
            assert!(!work.exists());
            (fetched, result.is_ok())
        }

        fn starts(&self, version: &str, fetch: Fetch) -> (bool, bool) {
            self.start(&self.exe, version, "windows", fetch)
        }

        fn remove(self) {
            for dir in [self.dir, self.data] {
                fs::remove_dir_all(dir).unwrap();
            }
        }
    }

    /// An app on Windows updated by an updater from before the pseudoconsole
    /// was shipped gets it from its own release.
    #[test]
    fn brings_the_pseudoconsole_an_older_updater_left_out() {
        let app = Conpty::new("conpty-repair");
        assert_eq!(app.starts(VERSION, Fetch::Whole), (true, true));
        for name in CONPTY {
            assert_eq!(fs::read_to_string(app.dir.join(name)).unwrap(), name);
        }
        assert_eq!(names(&app.dir).len(), 4);
        // All there: a later version has nothing to download.
        assert_eq!(app.starts("1.2.4", Fetch::Whole), (false, true));
        app.remove();
    }

    /// An antivirus that takes it away, a bad archive or one without it
    /// don't cost a download at every start.
    #[test]
    fn a_version_downloads_the_pseudoconsole_whole_only_once() {
        let app = Conpty::new("conpty-once");
        for (version, fetch, well) in [
            ("1.2.3", Fetch::Whole, true),
            ("1.2.4", Fetch::Mismatch, false),
            ("1.2.5", Fetch::WithoutIt, true),
        ] {
            assert_eq!(app.starts(version, fetch), (true, well), "{version}");
            for name in CONPTY {
                let _ = fs::remove_file(app.dir.join(name));
            }
            assert_eq!(
                app.starts(version, Fetch::Whole),
                (false, true),
                "{version}"
            );
            assert_eq!(names(&app.dir), [format!("{BINARY}.exe")]);
        }
        app.remove();
    }

    #[test]
    fn a_pseudoconsole_download_that_failed_is_tried_at_the_next_start() {
        let app = Conpty::new("conpty-retry");
        assert_eq!(app.starts(VERSION, Fetch::Unreachable), (true, false));
        assert_eq!(app.starts(VERSION, Fetch::Unreachable), (true, false));
        assert_eq!(app.starts(VERSION, Fetch::Whole), (true, true));
        app.remove();
    }

    #[test]
    fn the_pseudoconsole_is_not_downloaded_where_it_has_no_place() {
        let app = Conpty::new("conpty-never");
        let build = Path::new("/src/gentle-shell-gpui/target/release/gentle-shell-gpui.exe");
        for (exe, version, os) in [
            (app.exe.as_path(), VERSION, "linux"),
            (app.exe.as_path(), "0.0.0", "windows"),
            (app.exe.as_path(), "1.2.3-dev", "windows"),
            (build, VERSION, "windows"),
        ] {
            let started = app.start(exe, version, os, Fetch::Whole);
            assert_eq!(started, (false, true), "{os} {version} {}", exe.display());
        }
        // A folder that takes no files (here, none at all).
        let gone = app.dir.join("gone").join("gentle-shell-gpui.exe");
        let started = app.start(&gone, VERSION, "windows", Fetch::Whole);
        assert_eq!(started, (false, false));
        // Nowhere to remember the download: it would repeat at every start.
        let store = app.data.join("app-update.json");
        fs::remove_file(&store).unwrap();
        fs::create_dir(&store).unwrap();
        assert_eq!(app.starts(VERSION, Fetch::Whole), (false, false));
        assert_eq!(names(&app.dir), [format!("{BINARY}.exe")]);
        app.remove();
    }

    #[test]
    fn a_download_that_fails_verification_places_nothing() {
        let (dir, exe) = installed("repair-mismatch");
        let source = temp_dir("repair-mismatch-source");
        let work = temp_dir("repair-mismatch-work");
        linux_archive(&source);
        let published = sha256(b"another archive");
        let error = repair(
            &exe,
            VERSION,
            "linux",
            "x86_64",
            &work,
            &Words::english(),
            |asset, dest| {
                let bytes = fs::read(source.join(asset)).unwrap();
                fs::write(dest, &bytes).unwrap();
                Ok((sha256(&bytes), format!("{published}  {ASSET}\n")))
            },
        )
        .unwrap_err();
        assert!(
            error.starts_with(&format!("{}. ", server_missing(false))),
            "{error}"
        );
        assert!(error.contains("failed verification"), "{error}");
        assert!(!server_beside(&exe).exists());
        assert_eq!(names(&dir), [BINARY]);
        assert!(!work.exists());
        for dir in [dir, source] {
            fs::remove_dir_all(dir).unwrap();
        }
    }

    #[test]
    fn macos_development_versions_and_builds_download_nothing() {
        let (dir, exe) = installed("repair-never");
        let work = temp_dir("repair-never-work");
        let bundle = Path::new("/Applications/Gentle Shell.app/Contents/MacOS").join(BINARY);
        let build = Path::new("/src/gentle-shell-gpui/target/release").join(BINARY);
        for (exe, version, os) in [
            (bundle.as_path(), VERSION, "macos"),
            (exe.as_path(), "0.0.0", "linux"),
            (exe.as_path(), "1.2.3-dev", "windows"),
            (build.as_path(), VERSION, "linux"),
            (build.as_path(), VERSION, "windows"),
        ] {
            let error = repair(
                exe,
                version,
                os,
                "x86_64",
                &work,
                &Words::english(),
                |_, _| panic!("{os} {version} {} downloaded", exe.display()),
            )
            .unwrap_err();
            // Nothing was tried, so nothing claims a download failed.
            assert_eq!(error, server_missing(false));
        }
        assert_eq!(names(&dir), [BINARY]);
        fs::remove_dir_all(dir).unwrap();
        let _ = fs::remove_dir_all(work);
    }
}
