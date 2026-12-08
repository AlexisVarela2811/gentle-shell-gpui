//! The `gentle-shell-server` this app runs beside itself, on the platforms
//! that keep it as its own file (Windows and Linux; on macOS it lives inside
//! the bundle, which an update swaps whole).
//!
//! The installers put it there, and an update replaces the one that came with
//! its archive. An install that arrived without it — a version that predates
//! the server performed the update (#674) — cannot start a single tab, so it
//! fetches the same release's own server asset instead of asking for a
//! reinstall.

use std::fs;
use std::path::{Path, PathBuf};

use super::archive::extract;
use super::install::{in_cargo_target, replace_server, server_name};
use super::network::{download, fetch_text};
use super::release::{asset_url, server_asset_name, verify_digest};
use super::{BINARY, Problem, SERVER, SUMS, Words, fail};

/// The archive to fetch, or `None` when there is nothing to fetch: this app
/// already has a server, it is a development build (which builds one), or its
/// platform keeps the server inside the app bundle.
fn wanted(
    has_server: bool,
    cargo_build: bool,
    version: &str,
    os: &str,
    arch: &str,
) -> Option<String> {
    if has_server || cargo_build {
        return None;
    }
    server_asset_name(version, os, arch)
}

/// The server inside an unpacked server archive: `gentle-shell-server` in a
/// `gentle-shell-server-<version>/` folder, as the Linux and macOS archives
/// pack it, or at the archive's root, as the Windows zip does.
fn find_server(root: &Path, version: &str) -> Option<PathBuf> {
    let name = server_name();
    [root.join(format!("{SERVER}-{version}")), root.to_path_buf()]
        .into_iter()
        .map(|dir| dir.join(name))
        .find(|binary| binary.is_file())
}

/// Put the release's own server beside this app, unless one is already there.
/// Blocking: the callers run it on the background executor.
pub(super) fn ensure(version: &str, words: &Words) -> Result<(), Problem> {
    let exe = std::env::current_exe().map_err(fail(words.no_running_app.clone()))?;
    let exe = dunce::canonicalize(&exe).unwrap_or(exe);
    let Some(name) = wanted(
        crate::features::remote::this_machine_server().is_ok(),
        in_cargo_target(&exe),
        version,
        std::env::consts::OS,
        std::env::consts::ARCH,
    ) else {
        return Ok(());
    };
    let work = std::env::temp_dir().join(format!("{BINARY}-server-{}", std::process::id()));
    let _ = fs::remove_dir_all(&work);
    fs::create_dir_all(&work).map_err(fail(words.no_download_folder.clone()))?;
    let result = (|| {
        // The same release publishes the server and the sums that vouch for
        // it: without its entry nothing is placed.
        let sums = fetch_text(&asset_url(version, SUMS), words)?;
        let archive = work.join(&name);
        let actual = download(&asset_url(version, &name), &archive, 0, &mut |_| {}, words)?;
        verify_digest(&name, &actual, &sums, words)?;
        let unpacked = work.join("unpacked");
        extract(&archive, &unpacked, &words.extraction)
            .map_err(fail(words.extract_failed.clone()))?;
        let payload = find_server(&unpacked, version)
            .ok_or_else(|| Problem::new(words.unexpected_archive.clone()))?;
        replace_server(&exe, &payload).map_err(fail(words.replace_failed.clone()))?;
        Ok(())
    })();
    let _ = fs::remove_dir_all(&work);
    result
}

#[cfg(test)]
mod tests {
    use super::super::install::server_beside;
    use super::super::test_support::temp_dir;
    use super::*;

    #[test]
    fn wants_an_archive_only_without_a_server() {
        let name =
            |has_server, cargo_build| wanted(has_server, cargo_build, "1.2.3", "windows", "x86_64");
        assert_eq!(
            name(false, false).as_deref(),
            Some("gentle-shell-server-1.2.3-windows-x86_64.zip")
        );
        // One is already there, or Cargo builds it: nothing to download.
        assert_eq!(name(true, false), None);
        assert_eq!(name(false, true), None);
        // A platform with no separate server has nothing to fetch either.
        assert_eq!(wanted(false, false, "1.2.3", "macos", "aarch64"), None);
    }

    #[test]
    fn finds_and_places_the_server_of_an_unpacked_archive() {
        let dir = temp_dir("server-archive");
        let root = dir.join("unpacked");
        // The Linux and macOS archives keep it in a folder named after the
        // release; the Windows zip puts it at the archive's root.
        let packed = root.join("gentle-shell-server-1.2.3").join(server_name());
        fs::create_dir_all(packed.parent().unwrap()).unwrap();
        fs::write(&packed, "server").unwrap();
        assert_eq!(find_server(&root, "1.2.3"), Some(packed.clone()));
        // Another version's folder is not this release's server.
        assert_eq!(find_server(&root, "1.2.4"), None);

        let flat = dir.join("flat");
        fs::create_dir_all(&flat).unwrap();
        fs::write(flat.join(server_name()), "flat server").unwrap();
        assert_eq!(find_server(&flat, "1.2.3"), Some(flat.join(server_name())));
        assert_eq!(find_server(&dir.join("empty"), "1.2.3"), None);

        let app = dir.join("app");
        fs::create_dir_all(&app).unwrap();
        let exe = app.join(if cfg!(windows) {
            "gentle-shell-gpui.exe"
        } else {
            "gentle-shell-gpui"
        });
        fs::write(&exe, "app").unwrap();
        replace_server(&exe, &packed).unwrap();
        assert_eq!(fs::read_to_string(server_beside(&exe)).unwrap(), "server");
        fs::remove_dir_all(&dir).unwrap();
    }
}
