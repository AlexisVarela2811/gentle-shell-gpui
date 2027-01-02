//! Finds the programs the harness is generated with: the gentle-ai Gentle
//! Shell runs, its verified one or the user's override, and the Engram to use.
//! Nothing is downloaded.

use std::ffi::OsString;
use std::path::{Path, PathBuf};

use anyhow::{Context as _, Result, anyhow, bail};
use ring::digest::{SHA256, digest};

use crate::LaunchSpec;
use crate::desktop_rpc::PersonaMode;

/// The gentle-ai to generate with.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GentleAi {
    pub path: PathBuf,
    /// The one its package pins, or `dev-` and the start of its SHA-256 for an
    /// override, which has none that can be known without running it.
    pub version: String,
    /// Its SHA-256, in hexadecimal.
    pub sha256: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Binaries {
    pub gentle_ai: GentleAi,
    /// `None` when the user has no Engram and Gentle Shell bundles none:
    /// `ready.rs` has it installed.
    pub engram: Option<PathBuf>,
    /// `None` when Gentle Shell's gentle-pi has none: the harness goes without.
    pub design: Option<DesignSkills>,
    /// Whether there is all that Engram needs to set itself up for Claude.
    pub engram_setup: bool,
    /// The persona the user chose for Gentle Shell, as gentle-ai names it.
    pub persona: &'static str,
}

/// The persona chosen in `config`, Gentle Shell's config folder. All the
/// projects share the harness, so a project's own choice isn't in it.
fn persona(config: &Path) -> &'static str {
    let chosen = std::fs::read(config.join("persona.json")).ok();
    let chosen = chosen.and_then(|file| serde_json::from_slice::<serde_json::Value>(&file).ok());
    match chosen.as_ref().and_then(|chosen| chosen["mode"].as_str()) {
        Some("neutral") => "neutral",
        _ => "gentleman",
    }
}

/// The persona new sessions of Claude and Antigravity begin with.
pub fn chosen_persona() -> &'static str {
    persona(&crate::home::this_computer_homes().config)
}

/// Keeps the choice of `mode` where Gentle Shell keeps it.
pub fn choose_persona(mode: PersonaMode) -> std::io::Result<()> {
    keep_persona(&crate::home::this_computer_homes().config, mode)
}

fn keep_persona(config: &Path, mode: PersonaMode) -> std::io::Result<()> {
    let file = format!("{{\n  \"mode\": \"{}\"\n}}\n", mode.as_str());
    crate::remote::write_private(config, "persona.json", file.as_bytes())
}

/// Gentle Design's skill and the one it reads. They come with gentle-pi:
/// gentle-ai doesn't generate them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DesignSkills {
    /// The name of each and its folder.
    pub folders: Vec<(&'static str, PathBuf)>,
    /// Of its files and their names, in hexadecimal.
    pub sha256: String,
}

/// The variable that names an override of gentle-ai for one run.
const DEV_BINARY: &str = "GENTLE_PI_GENTLE_AI_DEV_BINARY";

/// What its file, `dev-binary.json`, says it is.
const DEV_SCHEMA: &str = "gentle-pi.dev-binary/v1";

/// The programs of the Gentle Shell this computer runs. Hashes gentle-ai
/// (about 20 MB), so call it off any thread that must stay quick.
pub fn find(cwd: &Path) -> Result<Binaries> {
    let spec = crate::resolve_backend(cwd)?;
    let home = crate::home::home_dir();
    Ok(Binaries {
        gentle_ai: gentle_ai_of(&spec, |name| std::env::var_os(name), &home)?,
        engram: engram(crate::find_program("engram"), &spec, cfg!(windows)).or_else(|| {
            let local = std::env::var_os("LOCALAPPDATA").map(PathBuf::from);
            installed_engram(&home, local)
        }),
        design: crate::gentle_pi_root(&spec).and_then(|package| design(&package)),
        engram_setup: ["claude", "jq", "curl"]
            .iter()
            .all(|name| crate::find_program(name).is_some())
            && crate::agents::bash().is_ok(),
        persona: persona(&crate::home::this_computer_homes().config),
    })
}

/// The gentle-ai the Gentle Shell of `spec` runs, started with the variables
/// `inherited`.
fn gentle_ai_of(
    spec: &LaunchSpec,
    inherited: impl Fn(&str) -> Option<OsString>,
    home: &Path,
) -> Result<GentleAi> {
    if let Some((origin, path)) = dev_override(spec, inherited, home)? {
        return dev_binary(&origin, &path);
    }
    let package = crate::gentle_pi_root(spec).ok_or_else(|| {
        anyhow!(
            "Couldn't find the gentle-pi package {} runs.",
            spec.launcher.display()
        )
    })?;
    gentle_ai(&package, cfg!(windows))
}

/// The override of gentle-ai that is declared, and where, by the rules of
/// gentle-pi's `lib/gentle-ai-binary.ts`: the variable, then the file in its
/// config folder, which is the install's own when it is self-contained. An
/// isolated Gentle Shell's isn't looked at, as gentle-pi doesn't.
fn dev_override(
    spec: &LaunchSpec,
    inherited: impl Fn(&str) -> Option<OsString>,
    home: &Path,
) -> Result<Option<(String, PathBuf)>> {
    let variable = |name: &str| {
        let own = spec.env.iter().find(|(known, _)| known == name);
        let value = own.map(|(_, value)| value.clone());
        value
            .or_else(|| inherited(name))
            .filter(|value| !value.is_empty())
    };
    if let Some(path) = variable(DEV_BINARY) {
        return Ok(Some((DEV_BINARY.into(), path.into())));
    }
    let own = spec.bundled.as_ref().filter(|install| !install.managed);
    let config = match own.and_then(|_| spec.launcher.parent()?.parent()) {
        Some(prefix) => prefix.join("config").join("gentle-ai"),
        None => variable("GENTLE_PI_CONFIG_HOME")
            .map_or_else(|| home.join(".pi").join("gentle-ai"), PathBuf::from),
    };
    let file = config.join("dev-binary.json");
    if !file.exists() {
        return Ok(None);
    }
    let origin = file.display().to_string();
    match registered(&file) {
        Ok(path) => Ok(Some((origin, path))),
        Err(why) => Err(refused(&origin, &why)),
    }
}

/// The path that `file`, a `dev-binary.json`, declares.
fn registered(file: &Path) -> Result<PathBuf, String> {
    let text = std::fs::read_to_string(file).map_err(|error| format!("can't be read: {error}"))?;
    let said: serde_json::Value =
        serde_json::from_str(&text).map_err(|_| "isn't valid JSON".to_owned())?;
    let keys = said.as_object().filter(|keys| keys.len() == 2);
    if !keys.is_some_and(|keys| keys.contains_key("schema") && keys.contains_key("path")) {
        return Err(r#"must have exactly the keys "schema" and "path""#.into());
    }
    if said["schema"] != DEV_SCHEMA {
        return Err(format!("must have the schema {DEV_SCHEMA}"));
    }
    let path = said["path"].as_str().filter(|path| !path.is_empty());
    path.map(PathBuf::from).ok_or("must have a path".into())
}

/// The override at `path`, which `origin` declares. It is built again in the
/// same place, so it is read each time.
pub(super) fn dev_binary(origin: &str, path: &Path) -> Result<GentleAi> {
    let sha256 = read_dev_binary(path).map_err(|why| refused(origin, &why))?;
    Ok(GentleAi {
        path: path.to_owned(),
        version: format!("dev-{}", &sha256[..8]),
        sha256,
    })
}

/// The SHA-256 of the override at `path`, once it is a program that can run.
fn read_dev_binary(path: &Path) -> Result<String, String> {
    let shown = path.display();
    // As Node's `isAbsolute`: on Windows a path without its drive is too.
    if !path.has_root() {
        return Err(format!("must name an absolute path, not \"{shown}\""));
    }
    let details = std::fs::symlink_metadata(path)
        .map_err(|_| format!("names {shown}, which doesn't exist"))?;
    if !details.is_file() {
        return Err(format!("names {shown}, which isn't a regular file"));
    }
    #[cfg(unix)]
    if std::os::unix::fs::PermissionsExt::mode(&details.permissions()) & 0o111 == 0 {
        return Err(format!("names {shown}, which isn't executable"));
    }
    let binary = std::fs::read(path)
        .map_err(|error| format!("names {shown}, which can't be read: {error}"))?;
    Ok(sha256(&binary))
}

fn refused(origin: &str, why: &str) -> anyhow::Error {
    anyhow!(
        "{origin} {why}. Fix or remove this override of gentle-ai: the bundled one isn't used \
         instead."
    )
}

fn sha256(bytes: &[u8]) -> String {
    let digest = digest(&SHA256, bytes);
    digest.as_ref().iter().map(|b| format!("{b:02x}")).collect()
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
    let actual = sha256(&binary);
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

/// The skills of Gentle Design in `package`, when its own is there and they can
/// be read. Older ones don't have the other.
pub(super) fn design(package: &Path) -> Option<DesignSkills> {
    let skill = |folder: &str| {
        let folder = package.join("skills").join(folder);
        folder.join("SKILL.md").is_file().then_some(folder)
    };
    let mut folders = vec![("gentle-design", skill("design")?)];
    folders.extend(skill("gentle-ui-design").map(|folder| ("gentle-ui-design", folder)));
    let mut all = String::new();
    for (skill, folder) in &folders {
        let mut files = super::build::files(folder).ok()?;
        files.sort();
        for file in files {
            let name = file.strip_prefix(folder).ok()?.to_string_lossy();
            let hash = sha256(&std::fs::read(&file).ok()?);
            all += &format!("{hash} {skill} {name}\n");
        }
    }
    Some(DesignSkills {
        folders,
        sha256: sha256(all.as_bytes()),
    })
}

/// The user's own Engram, else the one Gentle Shell bundles.
pub fn engram(user: Option<PathBuf>, spec: &LaunchSpec, windows: bool) -> Option<PathBuf> {
    user.or_else(|| bundled_engram(spec, windows))
}

/// The Engram gentle-ai installed, where it may not be on the PATH: in the
/// user's `home` (see `engram.rs`), in Windows' `local_app_data`, or where
/// Homebrew and gentle-ai put it on the other systems.
fn installed_engram(home: &Path, local_app_data: Option<PathBuf>) -> Option<PathBuf> {
    let mut folders = vec![home.join(".local").join("bin")];
    folders.extend(local_app_data.map(|folder| folder.join("engram").join("bin")));
    if cfg!(unix) {
        let shared = [
            "/opt/homebrew/bin",
            "/usr/local/bin",
            "/home/linuxbrew/.linuxbrew/bin",
        ];
        folders.extend(shared.map(PathBuf::from));
    }
    let folders = std::env::join_paths(folders).ok()?;
    which::which_in("engram", Some(folders), home).ok()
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
    fn the_design_skill_is_the_one_of_the_package() {
        let dir = TempDir::new();
        let package = dir.pins("gentle-pi");
        assert_eq!(design(&package), None);
        // A folder without its SKILL.md isn't a skill.
        dir.write("gentle-pi/skills/design/more.md", "More.");
        assert_eq!(design(&package), None);
        let skill = dir.write("gentle-pi/skills/design/SKILL.md", "Design.");
        let found = design(&package).unwrap();
        let folder = skill.parent().unwrap().to_owned();
        assert_eq!(found.folders, [("gentle-design", folder)]);
        assert_eq!(design(&package), Some(found.clone()));
        dir.write("gentle-pi/skills/design/more.md", "Changed.");
        assert_ne!(design(&package).unwrap().sha256, found.sha256);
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

    #[test]
    fn the_persona_is_the_one_chosen_for_gentle_shell() {
        let dir = TempDir::new();
        assert_eq!(persona(&dir.0), "gentleman");
        for (file, expected) in [
            (r#"{"mode": "neutral"}"#, "neutral"),
            (r#"{"mode": "gentleman"}"#, "gentleman"),
            (r#"{"mode": "another"}"#, "gentleman"),
            ("not json", "gentleman"),
        ] {
            dir.write("persona.json", file);
            assert_eq!(persona(&dir.0), expected, "{file}");
        }
        for mode in [PersonaMode::Neutral, PersonaMode::Gentleman] {
            keep_persona(&dir.0, mode).unwrap();
            assert_eq!(persona(&dir.0), mode.as_str());
        }
    }

    /// They may be missing from the PATH.
    #[test]
    fn engram_is_found_where_gentle_ai_installs_it() {
        let dir = TempDir::new();
        let (home, local) = (dir.0.join("home"), dir.0.join("Local"));
        let find = || installed_engram(&home, Some(local.clone()));
        let exe = std::env::consts::EXE_SUFFIX;
        // The place of Windows' own.
        for folder in ["Local/engram/bin", "home/.local/bin"] {
            let path = dir.write(&format!("{folder}/engram{exe}"), "");
            #[cfg(unix)]
            {
                let runs = std::os::unix::fs::PermissionsExt::from_mode(0o755);
                std::fs::set_permissions(&path, runs).unwrap();
            }
            assert_eq!(find(), Some(path));
        }
    }

    const DEV: &str = "GENTLE_PI_GENTLE_AI_DEV_BINARY";

    impl TempDir {
        /// An executable that says `text`.
        fn program(&self, path: &str, text: &str) -> PathBuf {
            let path = self.write(path, text);
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt as _;
                let mode = std::fs::Permissions::from_mode(0o755);
                std::fs::set_permissions(&path, mode).unwrap();
            }
            path
        }

        /// Declares `program` in `folder`, as `gentle-pi` writes it.
        fn declare(&self, folder: &str, program: &Path) -> PathBuf {
            let text = serde_json::json!({"schema": "gentle-pi.dev-binary/v1", "path": program});
            self.write(&format!("{folder}/dev-binary.json"), &text.to_string())
        }

        /// The gentle-ai of `spec`, with these variables and its home here.
        fn chosen(&self, spec: &LaunchSpec, env: &[(&str, &Path)]) -> Result<GentleAi> {
            let inherited = |name: &str| {
                let found = env.iter().find(|(known, _)| *known == name)?;
                Some(found.1.into())
            };
            gentle_ai_of(spec, inherited, &self.0.join("home"))
        }

        /// A package that has its gentle-ai, "abc".
        fn whole(&self, package: &str) -> PathBuf {
            let exe = exe("gentle-ai", cfg!(windows));
            let folder = format!("{package}/.gentle-ai/v5.1.0");
            self.write(&format!("{folder}/{exe}"), "abc");
            self.write(&format!("{folder}/integrity.json"), &manifest(ABC));
            self.pins(package)
        }
    }

    /// Each install reads the one of its own config folder, in gentle-pi's
    /// order.
    #[test]
    fn the_declared_dev_binary_of_each_install_is_used() {
        let own = Path::new("own");
        // A self-contained install: its folder, whatever the variable says.
        let dir = TempDir::new();
        let package = dir.whole("current/node_modules/gentle-pi");
        let spec = dir.spec("bin/gentle-shell", Some((package, false)));
        let (mine, other) = (dir.program("mine", "mine"), dir.program("other", "other"));
        let there = dir.0.join("elsewhere");
        dir.declare("elsewhere", &other);
        let env = [("GENTLE_PI_CONFIG_HOME", &*there)];
        assert_eq!(dir.chosen(&spec, &env).unwrap().version, "5.1.0");
        dir.declare("config/gentle-ai", &mine);
        assert_eq!(dir.chosen(&spec, &env).unwrap().path, mine);

        // The managed one starts with its own variables.
        let dir = TempDir::new();
        let package = dir.whole("prefix/node_modules/gentle-pi");
        let mut spec = dir.spec("bin/gentle-shell", Some((package, true)));
        let config = dir.0.join("config");
        spec.env = vec![("GENTLE_PI_CONFIG_HOME".into(), config.into())];
        let mine = dir.program("mine", "mine");
        dir.declare("config", &mine);
        let env = [("GENTLE_PI_CONFIG_HOME", own)];
        assert_eq!(dir.chosen(&spec, &env).unwrap().path, mine);

        // npm's: the variable's folder, else the one in the home; never the
        // one of an isolated Gentle Shell.
        let dir = TempDir::new();
        dir.whole("lib/node_modules/gentle-pi");
        let package = r#"{"name": "gentle-pi"}"#;
        dir.write("lib/node_modules/gentle-pi/package.json", package);
        let spec = dir.spec("lib/node_modules/gentle-pi/bin/gentle-shell.mjs", None);
        let (mine, other) = (dir.program("mine", "mine"), dir.program("other", "other"));
        dir.declare("home/.gentle-shell/gentle-ai", &other);
        let marker = dir.0.join("home/.gentle-shell/gentle-ai");
        let marker = ("GENTLE_SHELL_CONFIG_HOME", &*marker);
        assert_eq!(dir.chosen(&spec, &[marker]).unwrap().sha256, ABC);
        dir.declare("home/.pi/gentle-ai", &mine);
        let empty = ("GENTLE_PI_CONFIG_HOME", Path::new(""));
        assert_eq!(dir.chosen(&spec, &[marker, empty]).unwrap().path, mine);
        let there = dir.0.join("elsewhere");
        dir.declare("elsewhere", &other);
        let env = [("GENTLE_PI_CONFIG_HOME", &*there)];
        assert_eq!(dir.chosen(&spec, &env).unwrap().path, other);
    }

    /// The variable goes before the file. The package needs no gentle-ai then,
    /// and what is recorded is the override's.
    #[test]
    fn the_dev_binary_of_the_variable_goes_first_and_needs_no_bundled_one() {
        let dir = TempDir::new();
        let package = dir.pins("current/node_modules/gentle-pi");
        let spec = dir.spec("bin/gentle-shell", Some((package, false)));
        let program = dir.program("dev/gentle-ai", "abc");
        dir.write("config/gentle-ai/dev-binary.json", "{");
        let expected = GentleAi {
            path: program.clone(),
            version: "dev-ba7816bf".into(),
            sha256: ABC.into(),
        };
        assert_eq!(dir.chosen(&spec, &[(DEV, &program)]).unwrap(), expected);
        // Built again there: it is another one.
        dir.program("dev/gentle-ai", "abcd");
        let again = dir.chosen(&spec, &[(DEV, &program)]).unwrap();
        assert_eq!(again.path, program);
        assert!(again.sha256 != ABC && again.version != expected.version);
    }

    #[test]
    fn a_dev_binary_that_cannot_be_used_is_an_error_that_names_it() {
        let dir = TempDir::new();
        // There is a good one, which nobody gets.
        let package = dir.whole("current/node_modules/gentle-pi");
        let spec = dir.spec("bin/gentle-shell", Some((package, false)));
        let refused = |env: &[(&str, &Path)], origin: &str, why: &str| {
            let error = dir.chosen(&spec, env).unwrap_err().to_string();
            let rest =
                "Fix or remove this override of gentle-ai: the bundled one isn't used instead.";
            assert_eq!(error, format!("{origin} {why}. {rest}"));
        };
        let (gone, folder) = (dir.0.join("gone"), dir.0.join("bin"));
        let program = dir.program("mine", "mine");
        let relative = r#"must name an absolute path, not "mine""#.to_owned();
        let missing = format!("names {}, which doesn't exist", gone.display());
        let no_file = |path: &Path| format!("names {}, which isn't a regular file", path.display());
        #[cfg_attr(windows, allow(unused_mut))]
        let mut cases = vec![
            (PathBuf::from("mine"), relative),
            (gone, missing),
            (folder.clone(), no_file(&folder)),
        ];
        #[cfg(unix)]
        {
            let link = dir.0.join("link");
            std::os::unix::fs::symlink(&program, &link).unwrap();
            let why = no_file(&link);
            cases.push((link, why));
            let plain = dir.write("plain", "mine");
            let why = format!("names {}, which isn't executable", plain.display());
            cases.push((plain, why));
        }
        for (path, why) in &cases {
            refused(&[(DEV, path)], DEV, why);
            let file = dir.declare("config/gentle-ai", path);
            refused(&[], &file.display().to_string(), why);
        }
        let mine = serde_json::json!(program).to_string();
        let keys = r#"must have exactly the keys "schema" and "path""#;
        let schema = "must have the schema gentle-pi.dev-binary/v1";
        let path = "must have a path";
        for (text, why) in [
            ("{", "isn't valid JSON"),
            ("[]", keys),
            (r#"{"schema": "gentle-pi.dev-binary/v1"}"#, keys),
            (
                &format!(r#"{{"schema": "gentle-pi.dev-binary/v1", "path": {mine}, "x": 1}}"#),
                keys,
            ),
            (
                &format!(r#"{{"schema": "gentle-pi.dev-binary/v2", "path": {mine}}}"#),
                schema,
            ),
            (r#"{"schema": "gentle-pi.dev-binary/v1", "path": ""}"#, path),
            (r#"{"schema": "gentle-pi.dev-binary/v1", "path": 1}"#, path),
        ] {
            let file = dir.write("config/gentle-ai/dev-binary.json", text);
            refused(&[], &file.display().to_string(), why);
        }
    }
}
