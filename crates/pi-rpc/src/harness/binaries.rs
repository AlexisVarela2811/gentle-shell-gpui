//! Finds the programs the harness is generated with: the gentle-ai Gentle
//! Shell bundles, verified, and the Engram to use. Nothing is downloaded.

use std::path::{Path, PathBuf};

use anyhow::{Context as _, Result, anyhow, bail};
use ring::digest::{SHA256, digest};

use crate::LaunchSpec;

/// The verified gentle-ai of a `gentle-pi` package.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GentleAi {
    pub path: PathBuf,
    pub version: String,
    /// Its SHA-256, in hexadecimal.
    pub sha256: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Binaries {
    pub gentle_ai: GentleAi,
    /// `None` when the user has no Engram and Gentle Shell bundles none.
    pub engram: Option<PathBuf>,
}

/// The programs of the Gentle Shell this computer runs. Hashes gentle-ai
/// (about 20 MB), so call it off any thread that must stay quick.
pub fn find(cwd: &Path) -> Result<Binaries> {
    let spec = crate::resolve_backend(cwd)?;
    let package = crate::gentle_pi_root(&spec).ok_or_else(|| {
        anyhow!(
            "Couldn't find the gentle-pi package {} runs.",
            spec.launcher.display()
        )
    })?;
    Ok(Binaries {
        gentle_ai: gentle_ai(&package, cfg!(windows))?,
        engram: engram(crate::find_program("engram"), &spec, cfg!(windows)),
    })
}

/// The gentle-ai `package` pins, once it matches the `integrity.json` its
/// installer wrote beside it.
pub fn gentle_ai(package: &Path, windows: bool) -> Result<GentleAi> {
    let version = pinned(
        &package.join("scripts").join("gentle-ai-installer.mjs"),
        "export const INSTALLER_VERSION = \"",
    )?;
    let folder = package.join(".gentle-ai").join(format!("v{version}"));
    let path = folder.join(exe("gentle-ai", windows));
    let binary = std::fs::read(&path).with_context(|| {
        format!(
            "Gentle Shell's gentle-ai {version} can't be read at {}. Reinstall Gentle Shell.",
            path.display()
        )
    })?;
    let integrity = folder.join("integrity.json");
    let expected = std::fs::read(&integrity)
        .ok()
        .and_then(|json| serde_json::from_slice::<serde_json::Value>(&json).ok())
        .and_then(|json| Some(json.get("binarySha256")?.as_str()?.to_owned()))
        .with_context(|| {
            format!(
                "{} has no binarySha256 to check gentle-ai with. Reinstall Gentle Shell.",
                integrity.display()
            )
        })?;
    let actual: String = digest(&SHA256, &binary)
        .as_ref()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    if actual != expected {
        bail!(
            "{} doesn't match its integrity.json: its SHA-256 is {actual}, expected {expected}. \
             Reinstall Gentle Shell.",
            path.display()
        );
    }
    Ok(GentleAi {
        path,
        version,
        sha256: actual,
    })
}

/// The user's own Engram, else the one Gentle Shell bundles.
pub fn engram(user: Option<PathBuf>, spec: &LaunchSpec, windows: bool) -> Option<PathBuf> {
    user.or_else(|| bundled_engram(spec, windows))
}

/// Both kinds of install keep their launcher in `<root>/bin`. gentle-ai's
/// managed one has Engram in `agent/bin`, the self-contained one the version
/// its package pins in `runtime`.
fn bundled_engram(spec: &LaunchSpec, windows: bool) -> Option<PathBuf> {
    let install = spec.bundled.as_ref()?;
    let root = spec.launcher.parent()?.parent()?;
    let folder = if install.managed {
        root.join("agent").join("bin")
    } else {
        let pins = install
            .package
            .join("scripts")
            .join("installer-downloads.mjs");
        let version = pinned(&pins, "const engram = Object.freeze({\n\tversion: \"").ok()?;
        root.join("runtime").join(format!("engram-{version}"))
    };
    let path = folder.join(exe("engram", windows));
    path.is_file().then_some(path)
}

/// The version `script` (one of gentle-pi's) pins: the text between `before`
/// and the next quote.
fn pinned(script: &Path, before: &str) -> Result<String> {
    let text = std::fs::read_to_string(script)
        .with_context(|| format!("Couldn't read {}", script.display()))?;
    text.split_once(before)
        .and_then(|(_, rest)| rest.split_once('"'))
        .map(|(version, _)| version.to_owned())
        .with_context(|| format!("{} pins no version that can be read.", script.display()))
}

fn exe(name: &str, windows: bool) -> String {
    if windows {
        format!("{name}.exe")
    } else {
        name.to_owned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::BundledInstall;
    use std::sync::atomic::{AtomicU32, Ordering};

    // SHA-256 of "abc" (FIPS 180-2).
    const ABC: &str = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";

    struct TempDir(PathBuf);

    impl TempDir {
        fn new() -> Self {
            static NEXT: AtomicU32 = AtomicU32::new(0);
            let dir = std::env::temp_dir().join(format!(
                "gs-harness-binaries-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            std::fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }

        fn write(&self, path: &str, text: &str) -> PathBuf {
            let path = path.split('/').fold(self.0.clone(), |dir, p| dir.join(p));
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, text).unwrap();
            path
        }

        /// A package that pins gentle-ai 5.1.0 and Engram 3.7.2, written as
        /// gentle-pi 5.1.0 writes them.
        fn pins(&self, package: &str) -> PathBuf {
            self.write(
                &format!("{package}/scripts/gentle-ai-installer.mjs"),
                "// The one pinned version.\nexport const INSTALLER_VERSION = \"5.1.0\";\n\
                 export const TAG = `v${INSTALLER_VERSION}`;\n",
            );
            self.write(
                &format!("{package}/scripts/installer-downloads.mjs"),
                "const go = Object.freeze({\n\tversion: \"1.26.0\",\n});\n\
                 const engram = Object.freeze({\n\tversion: \"3.7.2\",\n});\n\
                 const uv = Object.freeze({\n\tversion: \"0.9.0\",\n});\n",
            );
            package
                .split('/')
                .fold(self.0.clone(), |dir, p| dir.join(p))
        }

        /// A launch through `launcher`, with its own `package` or none.
        fn spec(&self, launcher: &str, bundled: Option<(PathBuf, bool)>) -> LaunchSpec {
            let launcher = self.write(launcher, "");
            LaunchSpec {
                program: launcher.clone(),
                args: Vec::new(),
                cwd: self.0.clone(),
                env: Vec::new(),
                launcher,
                bundled: bundled.map(|(package, managed)| BundledInstall {
                    node: self.0.join("node"),
                    package,
                    managed,
                    in_backend: false,
                }),
            }
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn manifest(hash: &str) -> String {
        format!("{{\"version\":\"5.1.0\",\"binarySha256\":\"{hash}\"}}\n")
    }

    #[test]
    fn the_pinned_gentle_ai_is_used_among_several() {
        for (windows, exe) in [(false, "gentle-ai"), (true, "gentle-ai.exe")] {
            let dir = TempDir::new();
            let package = dir.pins("gentle-pi");
            for version in ["4.9.0", "5.1.0", "6.0.0"] {
                let folder = format!("gentle-pi/.gentle-ai/v{version}");
                dir.write(&format!("{folder}/{exe}"), "abc");
                dir.write(&format!("{folder}/integrity.json"), &manifest(ABC));
            }
            assert_eq!(
                gentle_ai(&package, windows).unwrap(),
                GentleAi {
                    path: package.join(".gentle-ai").join("v5.1.0").join(exe),
                    version: "5.1.0".into(),
                    sha256: ABC.into(),
                }
            );
        }
    }

    #[test]
    fn a_changed_gentle_ai_is_refused() {
        let dir = TempDir::new();
        let package = dir.pins("gentle-pi");
        let path = dir.write("gentle-pi/.gentle-ai/v5.1.0/gentle-ai", "abc");
        let other = "0".repeat(64);
        dir.write(
            "gentle-pi/.gentle-ai/v5.1.0/integrity.json",
            &manifest(&other),
        );
        assert_eq!(
            gentle_ai(&package, false).unwrap_err().to_string(),
            format!(
                "{} doesn't match its integrity.json: its SHA-256 is {ABC}, expected {other}. \
                 Reinstall Gentle Shell.",
                path.display()
            )
        );
    }

    #[test]
    fn a_missing_gentle_ai_is_named() {
        let dir = TempDir::new();
        let package = dir.pins("gentle-pi");
        // Another version's folder doesn't stand in for the pinned one.
        dir.write("gentle-pi/.gentle-ai/v4.9.0/gentle-ai", "abc");
        let path = package.join(".gentle-ai").join("v5.1.0").join("gentle-ai");
        assert_eq!(
            gentle_ai(&package, false).unwrap_err().to_string(),
            format!(
                "Gentle Shell's gentle-ai 5.1.0 can't be read at {}. Reinstall Gentle Shell.",
                path.display()
            )
        );
    }

    #[test]
    fn the_users_engram_wins_and_the_bundled_one_stands_in() {
        // Unix's `current` is a link; Windows' names a folder in `versions`.
        for (windows, launcher, package, exe) in [
            (
                false,
                "bin/gentle-shell",
                "current/node_modules/gentle-pi",
                "engram",
            ),
            (
                true,
                "bin/gentle-shell.cmd",
                "versions/5.1.0-1.8.0/node_modules/gentle-pi",
                "engram.exe",
            ),
        ] {
            let dir = TempDir::new();
            let package = dir.pins(package);
            let spec = dir.spec(launcher, Some((package, false)));
            dir.write(&format!("runtime/engram-3.8.0/{exe}"), "");
            assert_eq!(engram(None, &spec, windows), None);

            let bundled = dir.write(&format!("runtime/engram-3.7.2/{exe}"), "");
            assert_eq!(engram(None, &spec, windows), Some(bundled));

            let user = dir.0.join("user").join(exe);
            assert_eq!(engram(Some(user.clone()), &spec, windows), Some(user));
        }
    }

    #[test]
    fn the_windows_managed_install_keeps_engram_with_its_agent() {
        let dir = TempDir::new();
        let package = dir.pins("prefix/node_modules/gentle-pi");
        let spec = dir.spec("bin/gentle-shell.cmd", Some((package, true)));
        let bundled = dir.write("agent/bin/engram.exe", "");
        assert_eq!(engram(None, &spec, true), Some(bundled));
    }

    #[test]
    fn an_npm_install_bundles_no_engram() {
        let dir = TempDir::new();
        let spec = dir.spec("bin/gentle-shell", None);
        dir.write("runtime/engram-3.7.2/engram", "");
        assert_eq!(engram(None, &spec, false), None);
    }
}
