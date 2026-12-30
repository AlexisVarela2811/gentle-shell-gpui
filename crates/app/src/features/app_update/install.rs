//! Installing a release: what the running app is (macOS bundle or Windows /
//! Linux executable), the per-OS in-place replacement, and the blocking
//! download → verify → extract → swap pipeline.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Mutex, PoisonError};

use super::archive::{extract, find_payload};
use super::network::{download, fetch_text};
use super::release::{Asset, Release, platform_asset, verify_digest};
use super::{BINARY, Phase, Problem, SUMS, Words, fail};

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Target {
    /// macOS: the running `X.app`.
    Bundle(PathBuf),
    /// Windows and Linux: the running executable.
    Exe(PathBuf),
}

impl Target {
    /// What a relaunch opens.
    pub fn path(&self) -> &Path {
        match self {
            Target::Bundle(path) | Target::Exe(path) => path,
        }
    }
}

/// `…/X.app/Contents/MacOS/<exe>` → `…/X.app`.
pub(super) fn bundle_of(exe: &Path) -> Option<PathBuf> {
    let macos = exe.parent()?;
    let contents = macos.parent()?;
    let bundle = contents.parent()?;
    (macos.file_name()? == "MacOS"
        && contents.file_name()? == "Contents"
        && bundle.extension()? == "app")
        .then(|| bundle.to_path_buf())
}

/// `…/target/[<triple>/]{debug,release,dist}/<exe>`: a `cargo` build, not a
/// release (`<triple>` for cross builds such as the packaging scripts make).
fn in_cargo_target(exe: &Path) -> bool {
    let profile = exe.parent();
    let named =
        |p: Option<&Path>, name: &str| p.and_then(Path::file_name).is_some_and(|n| n == name);
    let is_profile = profile
        .and_then(Path::file_name)
        .is_some_and(|n| n == "debug" || n == "release" || n == "dist");
    let parent = profile.and_then(Path::parent);
    is_profile && (named(parent, "target") || named(parent.and_then(Path::parent), "target"))
}

/// What an update would replace for the app running from `exe`.
pub(super) fn install_target(exe: &Path, os: &str, words: &Words) -> Result<Target, Problem> {
    let build_dir = || Problem::with_releases(words.build_dir.clone());
    match os {
        "macos" => {
            let bundle = bundle_of(exe).ok_or_else(build_dir)?;
            if bundle
                .components()
                .any(|c| c.as_os_str() == "AppTranslocation")
            {
                return Err(Problem::new(words.translocated.clone()));
            }
            Ok(Target::Bundle(bundle))
        }
        "windows" | "linux" if in_cargo_target(exe) => Err(build_dir()),
        "windows" | "linux" => Ok(Target::Exe(exe.to_path_buf())),
        other => Err(Problem::with_releases(format!(
            "{} {other}{}",
            words.platform_unavailable, words.platform_unavailable_suffix
        ))),
    }
}

fn not_writable(dir: &Path, words: &Words) -> Problem {
    Problem::with_releases(format!(
        "{} {}. {}",
        words.not_writable,
        dir.display(),
        words.not_writable_suffix
    ))
}

pub(super) fn ensure_writable(dir: &Path, words: &Words) -> Result<(), Problem> {
    let probe = dir.join(format!(".{BINARY}-write-test-{}", std::process::id()));
    match fs::File::create(&probe) {
        Ok(_) => {
            let _ = fs::remove_file(&probe);
            Ok(())
        }
        Err(_) => Err(not_writable(dir, words)),
    }
}

/// `dir/name` → `dir/.name.<tag>-<pid>`: hidden, same directory (same volume).
fn sibling(path: &Path, tag: &str) -> PathBuf {
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    path.with_file_name(format!(".{name}.{tag}-{}", std::process::id()))
}

/// Move `new` next to `target` so the swap is a same-volume rename.
fn stage_beside(new: &Path, target: &Path) -> io::Result<PathBuf> {
    let staged = sibling(target, "new");
    let _ = fs::remove_dir_all(&staged);
    if fs::rename(new, &staged).is_err() {
        // Another volume: copy, keeping symlinks, modes and signatures.
        let status = pi_rpc::command("ditto").arg(new).arg(&staged).status()?;
        if !status.success() {
            let _ = fs::remove_dir_all(&staged);
            return Err(io::Error::other(format!("ditto failed ({status})")));
        }
    }
    Ok(staged)
}

/// `old` → backup, `new` → `old`, backup removed. If the second rename fails
/// the original is put back, so a failed swap leaves the app as it was.
pub(super) fn swap_dir(old: &Path, new: &Path) -> io::Result<()> {
    let backup = sibling(old, "old");
    let _ = fs::remove_dir_all(&backup);
    fs::rename(old, &backup)?;
    if let Err(error) = fs::rename(new, old) {
        fs::rename(&backup, old)?;
        return Err(error);
    }
    let _ = fs::remove_dir_all(&backup);
    Ok(())
}

/// Linux: a same-directory copy of `new`, given `target`'s mode, renamed
/// over `target` (the running binary keeps its open inode).
pub(super) fn replace_file(target: &Path, new: &Path) -> io::Result<()> {
    let staged = sibling(target, "new");
    let result = fs::copy(new, &staged)
        .and_then(|_| fs::set_permissions(&staged, fs::metadata(target)?.permissions()))
        .and_then(|()| fs::rename(&staged, target));
    if result.is_err() {
        let _ = fs::remove_file(&staged);
    }
    result
}

/// `gentle-shell-gpui.exe` → `gentle-shell-gpui.exe.old`.
pub(super) fn old_exe(exe: &Path) -> PathBuf {
    let mut name = exe.file_name().unwrap_or_default().to_os_string();
    name.push(".old");
    exe.with_file_name(name)
}

/// Windows: a running exe can be renamed but not overwritten, so it moves to
/// `*.old` (deleted on the next start) and the new one takes its path.
pub(super) fn replace_running_exe(target: &Path, new: &Path) -> io::Result<()> {
    let old = old_exe(target);
    let _ = fs::remove_file(&old);
    fs::rename(target, &old)?;
    let moved = fs::rename(new, target).or_else(|_| fs::copy(new, target).map(drop));
    if let Err(error) = moved {
        let _ = fs::remove_file(target);
        fs::rename(&old, target)?;
        return Err(error);
    }
    Ok(())
}

/// The `gentle-shell-server` the installers put beside the app's `exe`.
pub(super) fn server_beside(exe: &Path) -> PathBuf {
    exe.with_file_name(if cfg!(windows) {
        "gentle-shell-server.exe"
    } else {
        "gentle-shell-server"
    })
}

/// Windows and Linux: the server that came with the update replaces the
/// one beside `exe` (macOS's is inside the bundle, swapped whole). An
/// archive without one leaves it as it is.
pub(super) fn replace_server(exe: &Path, payload: &Path) -> io::Result<()> {
    let (new, installed) = (server_beside(payload), server_beside(exe));
    if !new.is_file() {
        return Ok(());
    }
    place(&new, &installed)
}

/// Put `new` at `installed`, whether or not something is there already.
fn place(new: &Path, installed: &Path) -> io::Result<()> {
    if !installed.exists() {
        // Copied under a hidden name, then renamed: a copy that fails
        // leaves no partial file for the next start to run.
        let staged = sibling(installed, "new");
        let copied = fs::copy(new, &staged).and_then(|_| fs::rename(&staged, installed));
        if copied.is_err() {
            let _ = fs::remove_file(&staged);
        }
        return copied;
    }
    if cfg!(windows) {
        replace_running_exe(installed, new)
    } else {
        replace_file(installed, new)
    }
}

/// Microsoft's pseudoconsole, which the Windows archives hold beside the app
/// (`packaging/windows/conpty.ps1`): the library the terminals load from
/// there, the host it starts for each one, and their license.
pub(super) const CONPTY: [&str; 3] = ["OpenConsole.exe", "conpty.dll", "ConPTY-LICENSE.txt"];

/// The pseudoconsole that came with the update replaces the one beside
/// `exe`. The library and its host go together: when one can't be placed,
/// those before it are put back. Open terminals keep the host they run (its
/// file moves to `*.old`); one the update doesn't change is left alone. An
/// archive without it leaves it as it is.
pub(super) fn replace_conpty(exe: &Path, payload: &Path) -> io::Result<()> {
    let _placing = CONPTY_PLACING
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    place_conpty(exe, payload)
}

/// [`replace_conpty`] for an app that lacks it: one an update brought
/// meanwhile stays.
pub(super) fn add_conpty(exe: &Path, payload: &Path) -> io::Result<()> {
    let _placing = CONPTY_PLACING
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    if has_conpty(exe) {
        return Ok(());
    }
    place_conpty(exe, payload)
}

pub(super) fn has_conpty(exe: &Path) -> bool {
    CONPTY.iter().all(|name| exe.with_file_name(name).is_file())
}

/// An update and the startup repair may place it at the same time, through
/// the same staged names.
static CONPTY_PLACING: Mutex<()> = Mutex::new(());

fn place_conpty(exe: &Path, payload: &Path) -> io::Result<()> {
    let files = CONPTY.map(|name| (payload.with_file_name(name), exe.with_file_name(name)));
    if !files.iter().all(|(new, _)| new.is_file()) {
        return Ok(());
    }
    let mut placed = Vec::new();
    for (new, installed) in &files {
        // Not from the read: one that can't be read still moves to `*.old`.
        let was_there = installed.exists();
        let before = fs::read(installed).ok();
        if before.is_some() && before == fs::read(new).ok() {
            continue;
        }
        if let Err(error) = place(new, installed) {
            for (installed, was_there) in placed {
                let _ = fs::remove_file(installed);
                if was_there {
                    let _ = fs::rename(old_exe(installed), installed);
                }
            }
            return Err(error);
        }
        placed.push((installed, was_there));
    }
    Ok(())
}

fn replace(target: &Target, payload: &Path, words: &Words) -> Result<(), Problem> {
    let dir = target
        .path()
        .parent()
        .unwrap_or(target.path())
        .to_path_buf();
    let denied = |e: io::Error, what: &str| {
        if e.kind() == io::ErrorKind::PermissionDenied {
            not_writable(&dir, words)
        } else {
            Problem::new(format!("{what}: {e}"))
        }
    };
    match target {
        Target::Bundle(bundle) => {
            let staged =
                stage_beside(payload, bundle).map_err(|e| denied(e, &words.stage_failed))?;
            if let Err(e) = swap_dir(bundle, &staged) {
                let _ = fs::remove_dir_all(&staged);
                return Err(denied(e, &words.replace_failed));
            }
            // Downloads made by this app carry no quarantine, but a copied
            // bundle might; failing to strip it is harmless.
            let _ = pi_rpc::command("xattr")
                .args(["-dr", "com.apple.quarantine"])
                .arg(bundle)
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status();
            Ok(())
        }
        Target::Exe(exe) => {
            let replaced = if cfg!(windows) {
                replace_running_exe(exe, payload)
            } else {
                replace_file(exe, payload)
            };
            replaced.map_err(|e| denied(e, &words.replace_failed))?;
            // The app is updated either way: an older server is replaced
            // when it connects (`pi_rpc::remote::local`), from this file.
            if let Err(error) = replace_server(exe, payload) {
                eprintln!("the update kept the previous gentle-shell-server: {error}");
            }
            // Without it the terminals use Windows' own pseudoconsole.
            if let Err(error) = replace_conpty(exe, payload) {
                eprintln!("the update kept the previous pseudoconsole: {error}");
            }
            Ok(())
        }
    }
}

/// `release`'s archive `asset` and its `SHA256SUMS`, or why it lacks one.
pub(super) fn archive_and_sums<'a>(
    release: &'a Release,
    asset: Option<&'a Asset>,
    words: &Words,
) -> Result<(&'a Asset, &'a Asset), Problem> {
    let asset = asset.ok_or_else(|| {
        Problem::with_releases(format!(
            "{} {} {} {}-{}.",
            words.release,
            release.version,
            words.no_download_for,
            std::env::consts::OS,
            std::env::consts::ARCH
        ))
    })?;
    let sums = release.asset(SUMS).ok_or_else(|| {
        Problem::new(format!(
            "{} {} {}",
            words.release, release.version, words.no_sums
        ))
    })?;
    Ok((asset, sums))
}

/// Blocking: download, verify, extract and swap in `release`; returns what a
/// relaunch should open.
pub(super) fn install_blocking(
    release: &Release,
    words: &Words,
    progress: &mut dyn FnMut(Phase),
) -> Result<PathBuf, Problem> {
    let exe = std::env::current_exe().map_err(fail(words.no_running_app.clone()))?;
    let exe = dunce::canonicalize(&exe).unwrap_or(exe);
    let target = install_target(&exe, std::env::consts::OS, words)?;
    ensure_writable(target.path().parent().unwrap_or(target.path()), words)?;
    let (asset, sums) = archive_and_sums(release, platform_asset(release), words)?;
    let work = std::env::temp_dir().join(format!("{BINARY}-update-{}", std::process::id()));
    let _ = fs::remove_dir_all(&work);
    fs::create_dir_all(&work).map_err(fail(words.no_download_folder.clone()))?;
    let result = (|| {
        let sums = fetch_text(&sums.url, words)?;
        let archive = work.join(&asset.name);
        let actual = download(&asset.url, &archive, asset.size, progress, words)?;
        verify_digest(&asset.name, &actual, &sums, words)?;
        progress(Phase::Installing);
        let unpacked = work.join("unpacked");
        extract(&archive, &unpacked, &words.extraction)
            .map_err(fail(words.extract_failed.clone()))?;
        let payload = find_payload(std::env::consts::OS, &unpacked, &release.version, words)
            .map_err(fail(words.unexpected_archive.clone()))?;
        replace(&target, &payload, words)?;
        Ok(target.path().to_path_buf())
    })();
    let _ = fs::remove_dir_all(&work);
    result
}

#[cfg(test)]
mod tests {
    use super::super::RELEASES_URL;
    use super::super::test_support::{fake_bundle, temp_dir};
    use super::*;

    #[test]
    fn finds_bundles_and_targets() {
        let words = Words::english();
        let exe = Path::new("/Applications/Gentle Shell.app/Contents/MacOS/gentle-shell-gpui");
        assert_eq!(
            bundle_of(exe).as_deref(),
            Some(Path::new("/Applications/Gentle Shell.app"))
        );
        assert_eq!(
            install_target(exe, "macos", &words),
            Ok(Target::Bundle("/Applications/Gentle Shell.app".into()))
        );
        let dev = Path::new("/src/gentle-shell-gpui/target/debug/gentle-shell-gpui");
        assert_eq!(bundle_of(dev), None);
        let problem = install_target(dev, "macos", &words).unwrap_err();
        assert!(problem.message.contains("build directory"));
        assert_eq!(problem.link.as_deref(), Some(RELEASES_URL));
        assert!(install_target(dev, "linux", &words).is_err());
        // The packaging profile, plain and cross-compiled, is a build dir too.
        for build in [
            "/src/g/target/dist/gentle-shell-gpui",
            "/src/g/target/x86_64-unknown-linux-gnu/dist/gentle-shell-gpui",
            "/src/g/target/x86_64-pc-windows-msvc/release/gentle-shell-gpui.exe",
        ] {
            assert!(
                install_target(Path::new(build), "linux", &words).is_err(),
                "{build}"
            );
        }
        assert!(bundle_of(Path::new("/x/App/Contents/MacOS/bin")).is_none());
        let translocated = Path::new(
            "/private/var/folders/x/AppTranslocation/ABC/d/Gentle Shell.app/Contents/MacOS/gentle-shell-gpui",
        );
        assert!(install_target(translocated, "macos", &words).is_err());
        let installed = Path::new("/opt/gentle/gentle-shell-gpui");
        assert_eq!(
            install_target(installed, "linux", &words),
            Ok(Target::Exe(installed.into()))
        );
    }

    #[test]
    fn swaps_bundles() {
        let dir = temp_dir("swap");
        let old = fake_bundle(&dir, "Gentle Shell.app", "old");
        let new = fake_bundle(&dir.join("download"), "Gentle Shell.app", "new");
        let staged = stage_beside(&new, &old).unwrap();
        assert_eq!(staged.parent(), old.parent());
        swap_dir(&old, &staged).unwrap();
        assert_eq!(
            fs::read_to_string(old.join("Contents/MacOS").join(BINARY)).unwrap(),
            "new"
        );
        assert!(!staged.exists());
        // Only the bundle and the emptied download folder remain: no backup.
        let mut left: Vec<String> = fs::read_dir(&dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        left.sort();
        assert_eq!(left, ["Gentle Shell.app", "download"]);
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn failed_swap_keeps_the_original() {
        let dir = temp_dir("swap-fail");
        let old = fake_bundle(&dir, "Gentle Shell.app", "old");
        assert!(swap_dir(&old, &dir.join("missing.app")).is_err());
        assert_eq!(
            fs::read_to_string(old.join("Contents/MacOS").join(BINARY)).unwrap(),
            "old"
        );
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 1);
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn an_update_brings_the_server_beside_the_app() {
        let installed = temp_dir("server-installed");
        let payload = temp_dir("server-payload");
        let exe = installed.join(BINARY);
        fs::write(&exe, "old app").unwrap();
        fs::write(server_beside(&exe), "old server").unwrap();
        let new = payload.join(BINARY);
        fs::write(&new, "new app").unwrap();
        fs::write(server_beside(&new), "new server").unwrap();
        replace(&Target::Exe(exe.clone()), &new, &Words::english()).unwrap();
        assert_eq!(fs::read_to_string(&exe).unwrap(), "new app");
        assert_eq!(
            fs::read_to_string(server_beside(&exe)).unwrap(),
            "new server"
        );
        fs::remove_dir_all(&installed).unwrap();
        fs::remove_dir_all(&payload).unwrap();
    }

    #[test]
    fn an_update_brings_a_missing_server_beside_the_app() {
        let installed = temp_dir("server-missing");
        let payload = temp_dir("server-missing-payload");
        let exe = installed.join(BINARY);
        fs::write(&exe, "old app").unwrap();
        let new = payload.join(BINARY);
        fs::write(&new, "new app").unwrap();
        fs::write(server_beside(&new), "new server").unwrap();
        replace(&Target::Exe(exe.clone()), &new, &Words::english()).unwrap();
        assert_eq!(
            fs::read_to_string(server_beside(&exe)).unwrap(),
            "new server"
        );
        // No staged server is left behind (Windows also keeps the replaced
        // program as `*.old`, removed on the next start).
        let staged = fs::read_dir(&installed)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .filter(|name| name.starts_with('.'))
            .collect::<Vec<_>>();
        assert!(staged.is_empty(), "{staged:?}");
        fs::remove_dir_all(&installed).unwrap();
        fs::remove_dir_all(&payload).unwrap();
    }

    fn write_conpty(exe: &Path, text: &str) {
        for name in CONPTY {
            fs::write(exe.with_file_name(name), format!("{text} {name}")).unwrap();
        }
    }

    fn read_conpty(exe: &Path) -> [Option<String>; 3] {
        CONPTY.map(|name| fs::read_to_string(exe.with_file_name(name)).ok())
    }

    #[test]
    fn an_update_brings_the_pseudoconsole_whether_or_not_one_is_there() {
        for before in [None, Some("old")] {
            let installed = temp_dir("conpty-installed");
            let payload = temp_dir("conpty-payload");
            let (exe, new) = (installed.join(BINARY), payload.join(BINARY));
            fs::write(&exe, "old app").unwrap();
            fs::write(&new, "new app").unwrap();
            if let Some(text) = before {
                write_conpty(&exe, text);
            }
            write_conpty(&new, "new");
            replace(&Target::Exe(exe.clone()), &new, &Words::english()).unwrap();
            assert_eq!(
                read_conpty(&exe),
                CONPTY.map(|name| Some(format!("new {name}"))),
                "with {before:?} there"
            );
            fs::remove_dir_all(&installed).unwrap();
            fs::remove_dir_all(&payload).unwrap();
        }
    }

    #[test]
    fn an_archive_without_the_pseudoconsole_keeps_the_installed_one() {
        let installed = temp_dir("conpty-kept");
        let payload = temp_dir("conpty-kept-payload");
        let exe = installed.join(BINARY);
        write_conpty(&exe, "old");
        fs::write(payload.join("conpty.dll"), "alone").unwrap();
        replace_conpty(&exe, &payload.join(BINARY)).unwrap();
        assert_eq!(
            read_conpty(&exe),
            CONPTY.map(|name| Some(format!("old {name}")))
        );
        fs::remove_dir_all(&installed).unwrap();
        fs::remove_dir_all(&payload).unwrap();
    }

    #[test]
    fn a_repair_keeps_the_pseudoconsole_an_update_brought_meanwhile() {
        let installed = temp_dir("conpty-meanwhile");
        let payload = temp_dir("conpty-meanwhile-payload");
        let (exe, new) = (installed.join(BINARY), payload.join(BINARY));
        write_conpty(&new, "repair's");
        write_conpty(&exe, "update's");
        add_conpty(&exe, &new).unwrap();
        assert_eq!(
            read_conpty(&exe),
            CONPTY.map(|name| Some(format!("update's {name}")))
        );
        // One of them missing: the repair brings the set.
        fs::remove_file(installed.join("OpenConsole.exe")).unwrap();
        add_conpty(&exe, &new).unwrap();
        assert_eq!(
            read_conpty(&exe),
            CONPTY.map(|name| Some(format!("repair's {name}")))
        );
        fs::remove_dir_all(&installed).unwrap();
        fs::remove_dir_all(&payload).unwrap();
    }

    /// As below, with a host that can't be read (here a folder has its name).
    #[cfg(windows)]
    #[test]
    fn a_host_that_cannot_be_read_is_put_back_too() {
        let installed = temp_dir("conpty-unread");
        let payload = temp_dir("conpty-unread-payload");
        let (exe, new) = (installed.join(BINARY), payload.join(BINARY));
        write_conpty(&exe, "old");
        write_conpty(&new, "new");
        let host = installed.join("OpenConsole.exe");
        fs::remove_file(&host).unwrap();
        fs::create_dir(&host).unwrap();
        fs::create_dir_all(installed.join("conpty.dll.old").join("busy")).unwrap();
        assert!(replace_conpty(&exe, &new).is_err());
        assert!(host.is_dir(), "the one that was there is back");
        fs::remove_dir_all(&installed).unwrap();
        fs::remove_dir_all(&payload).unwrap();
    }

    /// Windows, where a replaced file waits as `*.old`: a library that can't
    /// be replaced (here a folder with something in it is in the way of its
    /// `*.old`) takes the host already replaced back with it.
    #[cfg(windows)]
    #[test]
    fn a_pseudoconsole_half_replaced_is_put_back() {
        let installed = temp_dir("conpty-back");
        let payload = temp_dir("conpty-back-payload");
        let (exe, new) = (installed.join(BINARY), payload.join(BINARY));
        write_conpty(&exe, "old");
        write_conpty(&new, "new");
        fs::create_dir_all(installed.join("conpty.dll.old").join("busy")).unwrap();
        assert!(replace_conpty(&exe, &new).is_err());
        assert_eq!(
            read_conpty(&exe),
            CONPTY.map(|name| Some(format!("old {name}")))
        );
        fs::remove_dir_all(&installed).unwrap();
        fs::remove_dir_all(&payload).unwrap();
    }

    #[test]
    fn replaces_files_keeping_mode() {
        let dir = temp_dir("replace");
        let target = dir.join(BINARY);
        fs::write(&target, "old").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            fs::set_permissions(&target, fs::Permissions::from_mode(0o750)).unwrap();
        }
        let new = dir.join("new-binary");
        fs::write(&new, "new").unwrap();
        replace_file(&target, &new).unwrap();
        assert_eq!(fs::read_to_string(&target).unwrap(), "new");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            assert_eq!(
                fs::metadata(&target).unwrap().permissions().mode() & 0o777,
                0o750
            );
        }
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 2);
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn replaces_running_exe_via_old() {
        let dir = temp_dir("exe");
        let target = dir.join("gentle-shell-gpui.exe");
        fs::write(&target, "old").unwrap();
        let new = dir.join("download.exe");
        fs::write(&new, "new").unwrap();
        replace_running_exe(&target, &new).unwrap();
        assert_eq!(fs::read_to_string(&target).unwrap(), "new");
        assert_eq!(fs::read_to_string(old_exe(&target)).unwrap(), "old");
        assert_eq!(old_exe(&target), dir.join("gentle-shell-gpui.exe.old"));
        // A missing download leaves the original in place.
        fs::remove_file(old_exe(&target)).unwrap();
        assert!(replace_running_exe(&target, &dir.join("missing.exe")).is_err());
        assert_eq!(fs::read_to_string(&target).unwrap(), "new");
        fs::remove_dir_all(&dir).unwrap();
    }
}
