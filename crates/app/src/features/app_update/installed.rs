//! The version Windows shows for the app in Installed apps. Setup writes it,
//! and an in-app update replaces the programs without running Setup, so the app
//! corrects it when it starts.

use std::path::Path;

/// Where Setup registers the app for its user: Inno Setup's `AppId`
/// (`packaging/windows/installer.iss`) and `_is1`.
#[cfg(windows)]
const KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Uninstall\{EA8317C7-3FC6-4F38-B4D6-C32357A71260}_is1";

/// Correct the version, when this is the app Setup installed. One unzipped
/// elsewhere leaves it alone. Blocking.
#[cfg(windows)]
pub(super) fn tell_version() {
    let Ok(exe) = std::env::current_exe() else {
        return;
    };
    if let Err(error) = correct(KEY, &exe, super::CURRENT) {
        eprintln!("the version in Installed apps wasn't updated: {error}");
    }
}

/// [`tell_version`] for the app `exe` of `version`, registered in `key`. A key
/// that isn't there is never made.
#[cfg(windows)]
fn correct(key: &str, exe: &Path, version: &str) -> windows_registry::Result<()> {
    let user = windows_registry::CURRENT_USER;
    let Ok(read) = user.open(key) else {
        return Ok(());
    };
    let value = |name: &str| read.get_string(name).unwrap_or_default();
    if value("DisplayVersion") == version || !is_in(exe, Path::new(&value("InstallLocation"))) {
        return Ok(());
    }
    let key = user.options().write().open(key)?;
    key.set_string("DisplayVersion", version)
}

/// Whether `exe` is right in the folder `dir`, however each is written.
fn is_in(exe: &Path, dir: &Path) -> bool {
    let real = |path: &Path| dunce::canonicalize(path).ok();
    let of_exe = real(exe).and_then(|exe| exe.parent().map(Path::to_path_buf));
    of_exe.is_some() && of_exe == real(dir)
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::super::test_support::temp_dir;
    use super::*;

    #[test]
    fn only_the_installed_app_is_in_its_folder() {
        let root = temp_dir("installed");
        let (installed, unzipped) = (root.join("Installed"), root.join("Unzipped"));
        for dir in [&installed, &unzipped] {
            fs::create_dir_all(dir.join("bin")).unwrap();
            fs::write(dir.join("app.exe"), "").unwrap();
        }
        // Setup writes its folder with a separator at the end.
        let told = installed.join("");
        assert!(is_in(&installed.join("app.exe"), &told));
        assert!(is_in(
            &installed.join("bin").join("..").join("app.exe"),
            &told
        ));
        assert!(!is_in(&unzipped.join("app.exe"), &told));
        assert!(!is_in(&installed.join("app.exe"), Path::new("")));
        assert!(!is_in(
            &root.join("gone").join("app.exe"),
            &root.join("gone")
        ));
        fs::remove_dir_all(&root).unwrap();
    }

    #[cfg(windows)]
    #[test]
    fn the_version_of_the_installed_app_is_corrected() {
        let user = windows_registry::CURRENT_USER;
        let root = temp_dir("registered");
        let exe = root.join("app.exe");
        fs::write(&exe, "").unwrap();
        let path = format!(r"Software\gentle-shell-gpui-test-{}", std::process::id());

        correct(&path, &exe, "0.2.0").unwrap();
        assert!(user.open(&path).is_err(), "no key is made");

        let key = user.create(&path).unwrap();
        let version = || key.get_string("DisplayVersion").unwrap();
        key.set_string("DisplayVersion", "0.1.36").unwrap();
        key.set_string("InstallLocation", r"C:\Elsewhere\").unwrap();
        correct(&path, &exe, "0.2.0").unwrap();
        assert_eq!(version(), "0.1.36", "another copy is the installed one");

        let location = format!(r"{}\", root.display());
        key.set_string("InstallLocation", location).unwrap();
        correct(&path, &exe, "0.2.0").unwrap();
        assert_eq!(version(), "0.2.0");

        user.remove_tree(&path).unwrap();
        fs::remove_dir_all(&root).unwrap();
    }
}
