use anyhow::{Result, anyhow};
use std::collections::BTreeMap;
use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Mutex;
use std::time::Duration;

use crate::file_cache::Stamp;

/// A `Command` for a background child of this GUI app.
///
/// On Windows it sets `CREATE_NO_WINDOW`: a release build has no console, so
/// every console child (git, node, shells, the backend) would flash a console
/// window of its own, and a debug build's children would attach to the
/// launching terminal. It also starts in [`neutral_dir`] unless the caller
/// sets `current_dir`, so no child holds the app's install folder open.
/// Elsewhere it is plain `Command::new`.
pub fn command(program: impl AsRef<std::ffi::OsStr>) -> std::process::Command {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt as _;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        let mut command = std::process::Command::new(program);
        command.creation_flags(CREATE_NO_WINDOW);
        if let Some(dir) = neutral_dir() {
            command.current_dir(dir);
        }
        command
    }
    #[cfg(not(windows))]
    std::process::Command::new(program)
}

/// A folder outside any install for this app and its children to work in on
/// Windows: the user's profile folder, else `System32`.
///
/// A process holds its working folder open, and Windows can't rename or
/// delete a folder a process works in, so a child (or the app itself)
/// started in the app's install folder would make the installer's update
/// fail with "Access is denied". The profile comes from the shell's known
/// folder, not `%USERPROFILE%`: gentle-ai's managed install points that
/// variable at a folder inside the install for its children.
#[cfg(windows)]
pub fn neutral_dir() -> Option<&'static Path> {
    static DIR: std::sync::OnceLock<Option<PathBuf>> = std::sync::OnceLock::new();
    DIR.get_or_init(|| {
        known_profile_dir()
            .or_else(system_dir)
            .filter(|dir| dir.is_dir())
    })
    .as_deref()
}

#[cfg(windows)]
fn known_profile_dir() -> Option<PathBuf> {
    use windows::Win32::System::Com::CoTaskMemFree;
    use windows::Win32::UI::Shell::{FOLDERID_Profile, KF_FLAG_DEFAULT, SHGetKnownFolderPath};
    // SAFETY: the returned string is read once and then freed as documented.
    unsafe {
        let path = SHGetKnownFolderPath(&FOLDERID_Profile, KF_FLAG_DEFAULT, None).ok()?;
        let dir = path.to_string().ok().map(PathBuf::from);
        CoTaskMemFree(Some(path.0 as *const _));
        dir.filter(|dir| dir.is_dir())
    }
}

#[cfg(windows)]
fn system_dir() -> Option<PathBuf> {
    use windows::Win32::System::SystemInformation::GetSystemDirectoryW;
    let mut buffer = [0u16; 260];
    // SAFETY: the buffer outlives the call, which writes at most its length.
    let len = unsafe { GetSystemDirectoryW(Some(&mut buffer)) } as usize;
    (len > 0 && len < buffer.len()).then(|| PathBuf::from(String::from_utf16_lossy(&buffer[..len])))
}

/// How to start one RPC backend process.
#[derive(Debug, Clone)]
pub struct LaunchSpec {
    pub program: PathBuf,
    pub args: Vec<String>,
    pub cwd: PathBuf,
    pub env: Vec<(String, OsString)>,
    /// The `gentle-shell` command a person runs for this install: shown in
    /// the app and named in its messages. `program` itself, except for
    /// gentle-ai's managed install, whose Node the app starts directly.
    pub launcher: PathBuf,
    /// The Node and `gentle-pi` package of a self-contained or managed
    /// install; `None` for a launcher (npm, pnpm) that finds its own.
    pub bundled: Option<BundledInstall>,
}

impl LaunchSpec {
    /// The RPC launch of `agent` in `cwd` through `translator`, the app's or the
    /// server's own program, which speaks Pi's RPC for it (`agent-rpc`): its
    /// conversations go in `sessions` and what the agent runs with in `harness`.
    /// Of `options`, only the folders on the PATH: the rest is Gentle Shell's.
    pub fn of_agent(
        translator: PathBuf,
        agent: crate::remote::relay::Agent,
        cwd: &Path,
        options: &LaunchOptions,
        sessions: &Path,
        harness: &Path,
    ) -> Self {
        let folder = |path: &Path| path.to_string_lossy().into_owned();
        Self {
            args: vec![
                "agent-rpc".into(),
                agent.program().into(),
                "--mode".into(),
                "rpc".into(),
                "--sessions".into(),
                folder(sessions),
                "--harness".into(),
                folder(harness),
            ],
            cwd: cwd.to_path_buf(),
            env: vec![("PATH".into(), search_path_with(&options.extra_path))],
            launcher: translator.clone(),
            program: translator,
            bundled: None,
        }
    }

    /// `gentle-shell <sub…>` as this install runs it: the same program and
    /// the arguments that precede Pi's (launcher options from
    /// `GENTLE_SHELL_ARGS`, or a managed install's entry script), in `cwd`
    /// with `env`.
    pub fn launcher_command<S: AsRef<OsStr>>(
        &self,
        sub: impl IntoIterator<Item = S>,
    ) -> std::process::Command {
        let mut command = command(&self.program);
        command
            .args(self.args.iter().take_while(|a| *a != "--mode"))
            .args(sub)
            .current_dir(&self.cwd);
        for (key, value) in &self.env {
            command.env(key, value);
        }
        command
    }

    /// [`Self::launcher_command`] for a one-shot run no host answers
    /// (`--print`): without `GENTLE_SHELL_INTERACTIVE_HOST`, whether it is
    /// set here or passed to a backend as an `env` argument.
    pub fn print_command<S: AsRef<OsStr>>(
        &self,
        sub: impl IntoIterator<Item = S>,
    ) -> std::process::Command {
        const HOST: &str = "GENTLE_SHELL_INTERACTIVE_HOST";
        let mut command = command(&self.program);
        command
            .args(
                self.args
                    .iter()
                    .take_while(|a| *a != "--mode")
                    .filter(|a| a.split_once('=').is_none_or(|(key, _)| key != HOST)),
            )
            .args(sub)
            .current_dir(&self.cwd)
            .env_remove(HOST);
        for (key, value) in self.env.iter().filter(|(key, _)| key != HOST) {
            command.env(key, value);
        }
        command
    }

    /// Start the RPC backend this spec describes once, with no session and
    /// its input already closed, and wait (up to `timeout`) for it to exit:
    /// Pi loads its extensions, then ends at the end of its input. Pi keeps
    /// their TypeScript transforms (jiti) and compiled code (Node's compile
    /// cache) in the temporary folder, keyed by file path, so a version just
    /// installed in a new folder starts its first real session warm. Whether
    /// it ran to the end; a run past `timeout` is killed.
    pub fn prewarm(&self, timeout: Duration) -> bool {
        let mut command = command(&self.program);
        command
            .args(&self.args)
            .arg("--no-session")
            .current_dir(&self.cwd)
            .stdin(Stdio::null())
            .stderr(Stdio::null());
        for (key, value) in &self.env {
            command.env(key, value);
        }
        output_within(&mut command, timeout).is_some_and(|(ran, _)| ran)
    }

    /// gentle-ai installed this Gentle Shell and is what repairs and updates
    /// it (its TUI): `gentle-shell upgrade` and `setup` must not, and its
    /// launcher config is gentle-ai's to write.
    pub fn managed_by_gentle_ai(&self) -> bool {
        self.bundled.as_ref().is_some_and(|bundled| bundled.managed)
    }

    /// Its self-contained or managed install is in a backend
    /// ([`BundledInstall::in_backend`]).
    pub(crate) fn install_in_backend(&self) -> bool {
        self.bundled
            .as_ref()
            .is_some_and(|bundled| bundled.in_backend)
    }

    /// Whether a failed launcher must be repaired by its own installer.
    pub fn requires_installer_repair(&self) -> bool {
        self.bundled.is_some() || protected_launcher(&self.launcher, &Installs::here().candidates())
    }
}

fn protected_launcher(launcher: &Path, candidates: &[PathBuf]) -> bool {
    let is_candidate = |path: &Path| {
        candidates.iter().any(|candidate| {
            path == candidate
                || (cfg!(windows)
                    && path
                        .to_string_lossy()
                        .eq_ignore_ascii_case(&candidate.to_string_lossy()))
                || dunce::canonicalize(path)
                    .ok()
                    .zip(dunce::canonicalize(candidate).ok())
                    .is_some_and(|(path, candidate)| path == candidate)
        })
    };
    if is_candidate(launcher) {
        return true;
    }
    let Ok(script) = std::fs::read_to_string(launcher) else {
        return false;
    };
    if script.contains(BUNDLED_LAUNCHER_MARK) || supervisor_root(&script).is_some() {
        return true;
    }
    shim_target(&script).is_some_and(|target| {
        is_candidate(&target)
            || std::fs::read_to_string(target)
                .ok()
                .is_some_and(|binding| supervisor_root(&binding).is_some())
    })
}

/// Resolve `gentle-shell` and build the RPC launch for `cwd`.
///
/// Order: `$GENTLE_SHELL_BIN`, then the one chosen in Configuration
/// ([`crate::shell_choice`]), then an install in its own folder
/// ([`bundled_launcher`]), then `gentle-shell` on the PATH, then gentle-ai's
/// Unix managed install ([`pick_launcher`]). GUI launches
/// (Finder, a desktop entry) inherit a minimal PATH without the user's Node
/// version manager, so the login PATH (`login_path`) is merged in first;
/// the child gets the same PATH so the launcher's `#!/usr/bin/env node`
/// resolves. gentle-ai's managed install starts its own Node instead.
pub fn resolve_backend(cwd: &Path) -> Result<LaunchSpec> {
    resolve_backend_with(cwd, &LaunchOptions::current())
}

/// What the app adds to every agent it starts: folders first on the PATH
/// (its toolchain), its instructions (`--append-system-prompt`) and its Pi
/// extensions (`--extension`). The app sets them for its own launches
/// ([`set_extra_path`], [`set_system_prompt`], [`set_extensions`]);
/// `gentle-shell-server` gets them with each local tab it starts.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LaunchOptions {
    pub extra_path: Vec<PathBuf>,
    pub system_prompt: Option<PathBuf>,
    pub extensions: Vec<PathBuf>,
}

impl LaunchOptions {
    /// The ones set in this process.
    pub fn current() -> Self {
        Self {
            extra_path: EXTRA_PATH.lock().unwrap_or_else(|e| e.into_inner()).clone(),
            system_prompt: SYSTEM_PROMPT
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .clone(),
            extensions: EXTENSIONS.lock().unwrap_or_else(|e| e.into_inner()).clone(),
        }
    }
}

/// [`resolve_backend`] with `options` instead of this process's.
pub fn resolve_backend_with(cwd: &Path, options: &LaunchOptions) -> Result<LaunchSpec> {
    let path = || search_path_with(&options.extra_path);
    let launcher = pick_launcher(&Installs::here(), shell_bin(), || {
        find_on_path_in(path, |path| {
            which::which_in("gentle-shell", Some(path), cwd).ok()
        })
    })
    .ok_or_else(|| {
        anyhow!(
            "gentle-shell was not found on your PATH.\n\
             Install it with `npm i -g gentle-pi`, or set GENTLE_SHELL_BIN to the launcher."
        )
    })?;
    Ok(launch_spec(
        launcher,
        cwd,
        path(),
        options.system_prompt.as_deref(),
        &options.extensions,
    ))
}

/// The RPC launch of `gentle-shell` in another environment (a WSL distro, a
/// Linux VM, a container). `launch` runs a program there in the project's
/// folder (`gentle_core::backend::Backend::launch`), `managed` is gentle-ai's
/// managed install when that is its `gentle-shell`
/// ([`ManagedInstall::in_backend`]), started as [`resolve_backend`] starts one
/// here, `path` is that environment's login PATH when known (its launcher's
/// `#!/usr/bin/env node` needs the user's Node; for a managed install,
/// [`ManagedInstall::path_there`]), `env` is what the tab adds (already as the
/// backend reads it), and `map` gives each host file Pi reads (the app's
/// instructions, its extensions) a path in the backend (a copy there).
/// The host's
/// launcher, `GENTLE_SHELL_ARGS` and PATH belong to this computer and stay
/// out; the environment travels as `env` arguments, which `wsl.exe` and
/// other commands pass on where they don't forward their own environment.
pub fn remote_backend(
    launch: &[String],
    managed: Option<&ManagedInstall>,
    path: Option<&str>,
    env: &[(String, String)],
    map: impl Fn(&Path) -> Option<String>,
) -> Result<LaunchSpec> {
    let (program, prefix) = launch
        .split_first()
        .ok_or_else(|| anyhow!("the backend has no command to run"))?;
    let mut args = prefix.to_vec();
    args.extend([
        "env".to_string(),
        "GENTLE_SHELL_INTERACTIVE_HOST=1".to_string(),
    ]);
    // PATH only comes from `path`: what `ManagedInstall::env` makes here uses
    // this computer's separator.
    args.extend(
        managed
            .map(|managed| managed.env(OsStr::new("")))
            .into_iter()
            .flatten()
            .filter(|(key, _)| key != "PATH")
            .map(|(key, value)| format!("{key}={}", there(Path::new(&value)))),
    );
    args.extend(path.map(|path| format!("PATH={path}")));
    args.extend(env.iter().map(|(key, value)| format!("{key}={value}")));
    match managed {
        Some(managed) => args.extend([there(&managed.node()), there(&managed.cli())]),
        None => args.push("gentle-shell".to_string()),
    }
    args.extend(["--mode", "rpc"].map(str::to_string));
    let host_file = |file: &Path| {
        map(file).ok_or_else(|| {
            anyhow!(
                "Couldn't copy {} into the backend, a file the app gives every agent.",
                file.display()
            )
        })
    };
    let prompt = SYSTEM_PROMPT
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone();
    if let Some(file) = prompt {
        args.push("--append-system-prompt".to_string());
        args.push(host_file(&file)?);
    }
    let extensions = EXTENSIONS.lock().unwrap_or_else(|e| e.into_inner()).clone();
    for file in extensions {
        args.push("--extension".to_string());
        args.push(host_file(&file)?);
    }
    Ok(LaunchSpec {
        program: PathBuf::from(program),
        args,
        cwd: crate::home::home_dir(),
        env: Vec::new(),
        launcher: PathBuf::from(managed.map_or_else(
            || "gentle-shell".to_string(),
            |managed| there(&managed.binding()),
        )),
        bundled: managed.map(|managed| BundledInstall {
            node: there(&managed.node()).into(),
            package: there(&managed.package()).into(),
            managed: true,
            in_backend: true,
        }),
    })
}

/// The RPC launch through `launcher`, with `path` as the child's PATH,
/// `prompt` as the host's instructions file and `extensions` as the host's
/// Pi extensions.
fn launch_spec(
    launcher: PathBuf,
    cwd: &Path,
    path: OsString,
    prompt: Option<&Path>,
    extensions: &[PathBuf],
) -> LaunchSpec {
    let managed = managed_install(&launcher);
    // Launcher options such as `--link` or `--home <dir>` go before the Pi
    // args. A managed install takes none: its supervisor refuses them too.
    let mut args = match &managed {
        Some(managed) => vec![managed.cli().to_string_lossy().into_owned()],
        None => extra_args(),
    };
    args.extend(["--mode".to_string(), "rpc".to_string()]);
    // The host's own instructions (how to open pages and devices in the
    // app), as a file: arguments through Windows' `.cmd` launcher mangle
    // quotes, `%` and newlines.
    if let Some(file) = prompt {
        args.push("--append-system-prompt".to_string());
        args.push(file.to_string_lossy().into_owned());
    }
    // The host's Pi extensions (the generative UI tool); the launcher passes
    // `--extension` through to Pi.
    for file in extensions {
        args.push("--extension".to_string());
        args.push(file.to_string_lossy().into_owned());
    }
    // Turns on ask_user_question dialogs and live helper activity for
    // interactive RPC hosts (gentle-shell docs: "Interactive RPC hosts").
    let mut env: Vec<(String, OsString)> =
        vec![("GENTLE_SHELL_INTERACTIVE_HOST".into(), "1".into())];
    match managed {
        Some(managed) => {
            env.extend(managed.env(&path));
            LaunchSpec {
                program: managed.node(),
                args,
                cwd: cwd.to_path_buf(),
                env,
                launcher: managed.binding(),
                bundled: Some(BundledInstall {
                    node: managed.node(),
                    package: managed.package(),
                    managed: true,
                    in_backend: false,
                }),
            }
        }
        None => {
            env.push(("PATH".into(), path));
            LaunchSpec {
                program: launcher.clone(),
                args,
                cwd: cwd.to_path_buf(),
                env,
                bundled: bundled_install(&launcher),
                launcher,
            }
        }
    }
}

/// `$GENTLE_SHELL_BIN`, when set and not empty.
pub(crate) fn shell_env() -> Option<PathBuf> {
    std::env::var_os("GENTLE_SHELL_BIN")
        .filter(|bin| !bin.is_empty())
        .map(PathBuf::from)
}

/// The launcher someone named: `$GENTLE_SHELL_BIN`, else the one chosen in
/// Configuration.
fn shell_bin() -> Option<PathBuf> {
    shell_env().or_else(crate::shell_choice::saved)
}

/// The `gentle-shell` a terminal runs: the first on the PATH.
pub(crate) fn launcher_on_path() -> Option<PathBuf> {
    let home = crate::home::home_dir();
    find_on_path(|path| which::which_in("gentle-shell", Some(path), &home).ok())
}

/// The version `launcher` says it is. Blocking: runs it unless it is cached.
pub(crate) fn launcher_version(launcher: &Path) -> Option<String> {
    let home = crate::home::home_dir();
    backend_version(&launch_spec(
        launcher.to_owned(),
        &home,
        search_path(),
        None,
        &[],
    ))
}

/// The `gentle-shell` a launch runs: `bin` ([`shell_bin`]), else an
/// install in its own folder ([`Installs::own`]), else the one `on_path`
/// finds (what the person runs in a terminal), else gentle-ai's Unix managed
/// install ([`Installs::unix_managed`]). A managed install left behind after
/// moving to an npm/pnpm global `gentle-pi` must not take over from it
/// (#1089); when it is the one in use, its `~/.local/bin/gentle-shell`
/// symlink is what the PATH finds anyway.
fn pick_launcher(
    installs: &Installs,
    bin: Option<PathBuf>,
    on_path: impl FnOnce() -> Option<PathBuf>,
) -> Option<PathBuf> {
    bin.or_else(|| installs.own())
        .or_else(on_path)
        .or_else(|| installs.unix_managed())
}

/// gentle-ai's managed install when it is what [`pick_launcher`] runs. The
/// PATH is searched only when a Unix managed install could be weighed
/// against it, so other machines don't pay for a PATH lookup on every homes
/// read; a managed install reached through the PATH alone (not registered,
/// outside the default folder) doesn't move the homes.
fn pick_managed_install(
    installs: &Installs,
    bin: Option<PathBuf>,
    on_path: impl FnOnce() -> Option<PathBuf>,
) -> Option<ManagedInstall> {
    let launcher = match bin.or_else(|| installs.own()) {
        Some(launcher) => launcher,
        None => {
            let managed = installs.unix_managed()?;
            on_path().unwrap_or(managed)
        }
    };
    managed_install(&launcher)
}

/// gentle-ai's managed install, when it is the launcher a launch runs: the
/// homes and the launcher config follow it.
pub(crate) fn chosen_managed_install() -> Option<ManagedInstall> {
    let installs = Installs::here();
    pick_managed_install(&installs, shell_bin(), || {
        find_on_path(|path| which::which_in("gentle-shell", Some(path), &installs.home).ok())
    })
}

/// The folder of gentle-ai's managed install
/// (`%LOCALAPPDATA%\gentle-shell\install`) when it is the chosen launcher,
/// which its installer replaces whole on an update.
pub fn managed_install_root() -> Option<PathBuf> {
    chosen_managed_install().map(|install| install.root)
}

/// Gentle Shell installed in its own folder, when present: the self-contained
/// install its installer and `gentle-shell upgrade` (since 4.7) set up, with
/// its own Node and Pi, or on Windows gentle-ai's managed install. It wins
/// over a global npm `gentle-pi` found on the PATH, which upgrading leaves
/// behind and which may come first there.
pub fn bundled_launcher() -> Option<PathBuf> {
    Installs::here().own()
}

/// Where this computer keeps Gentle Shell installs the launcher resolution
/// weighs against the PATH.
struct Installs {
    home: PathBuf,
    local_app_data: Option<PathBuf>,
    windows: bool,
}

impl Installs {
    fn here() -> Self {
        Self {
            home: crate::home::home_dir(),
            local_app_data: std::env::var_os("LOCALAPPDATA").map(PathBuf::from),
            windows: cfg!(windows),
        }
    }

    /// The install in its own folder that wins over the PATH
    /// ([`bundled_launcher`]).
    fn own(&self) -> Option<PathBuf> {
        let candidates =
            bundled_candidates(&self.home, self.local_app_data.as_deref(), self.windows);
        first_usable_launcher(candidates, &self.home, self.windows)
    }

    /// gentle-ai's Unix managed install, newest registered first: what runs
    /// when nothing is on the PATH.
    fn unix_managed(&self) -> Option<PathBuf> {
        if self.windows {
            return None;
        }
        let registered = unix_registered_managed_targets(&self.home);
        first_usable_launcher(
            unix_managed_candidates(&self.home, &registered),
            &self.home,
            false,
        )
    }

    /// Every launcher these installs may have, usable or not: one of them
    /// is repaired by its own installer, never replaced through npm.
    fn candidates(&self) -> Vec<PathBuf> {
        let mut candidates =
            bundled_candidates(&self.home, self.local_app_data.as_deref(), self.windows);
        if !self.windows {
            let registered = unix_registered_managed_targets(&self.home);
            candidates.extend(unix_managed_candidates(&self.home, &registered));
        }
        candidates
    }
}

/// The first of `candidates` that is there. On macOS and Linux one outside
/// `~/.gentle-shell` is gentle-ai's managed install, which counts only when
/// it is whole ([`managed_install`]: a valid `installation.json` among
/// others), as gentle-ai's `DiscoverUserShellInstalls` skips a broken one: a
/// broken newer install must not hide a working older one, nor be launched
/// through its raw binding.
fn first_usable_launcher(candidates: Vec<PathBuf>, home: &Path, windows: bool) -> Option<PathBuf> {
    let own = home.join(".gentle-shell");
    candidates.into_iter().find(|launcher| {
        launcher.is_file()
            && (windows || launcher.starts_with(&own) || managed_install(launcher).is_some())
    })
}

/// Where the installs that win over the PATH keep their launcher: on macOS
/// and Linux `~/.gentle-shell/bin`; on Windows
/// `%LOCALAPPDATA%\gentle-shell\bin`, or
/// `%USERPROFILE%\.gentle-shell-bundle\bin` when the first folder was
/// refused, then gentle-ai's managed install (its command binding in
/// `%LOCALAPPDATA%\gentle-shell\install\bin`, gentle-ai
/// `DiscoverUserShellInstalls`).
fn bundled_candidates(home: &Path, local_app_data: Option<&Path>, windows: bool) -> Vec<PathBuf> {
    if windows {
        let launcher = Path::new("bin").join("gentle-shell.cmd");
        let own = local_app_data.map(|dir| dir.join("gentle-shell"));
        own.iter()
            .map(|dir| dir.join(&launcher))
            .chain([home.join(".gentle-shell-bundle").join(&launcher)])
            .chain(own.iter().map(|dir| dir.join("install").join(&launcher)))
            .collect()
    } else {
        vec![home.join(".gentle-shell").join("bin").join("gentle-shell")]
    }
}

/// Where gentle-ai's Unix managed installs keep their launcher: the targets
/// registered in `~/.gentle-ai/shell-installs.json` (newest first, covering
/// custom `--target` folders, passed in as `registered` to keep this
/// function pure), then the conventional `~/.local/share/gentle-shell/install`.
fn unix_managed_candidates(home: &Path, registered: &[PathBuf]) -> Vec<PathBuf> {
    let launcher = Path::new("bin").join("gentle-shell");
    let default_root = home
        .join(".local")
        .join("share")
        .join("gentle-shell")
        .join("install");
    let mut candidates: Vec<PathBuf> = Vec::new();
    for root in registered.iter().chain([&default_root]) {
        let candidate = root.join(&launcher);
        if !candidates.contains(&candidate) {
            candidates.push(candidate);
        }
    }
    candidates
}

/// Read a regular (non-symlink) UTF-8 file up to `max_bytes`, avoiding
/// unbounded reads or blocking on special files.
pub(crate) fn read_bounded_file(path: &Path, max_bytes: u64) -> Option<String> {
    use std::io::Read as _;
    let meta = std::fs::symlink_metadata(path).ok()?;
    if !meta.file_type().is_file() || meta.len() > max_bytes {
        return None;
    }
    let file = std::fs::File::open(path).ok()?;
    let mut buf = Vec::new();
    file.take(max_bytes + 1).read_to_end(&mut buf).ok()?;
    if buf.len() as u64 > max_bytes {
        return None;
    }
    String::from_utf8(buf).ok()
}

/// Lexical path check mirroring gentle-ai's `privateHierarchyPath`: valid
/// UTF-8, Unix absolute, clean (no `.`, `..`, empty `//`, or trailing `/`
/// except `/`), no `\`, and no control characters.
#[cfg(any(unix, test))]
fn private_hierarchy_path(path: &str) -> bool {
    if !path.starts_with('/') || path.contains('\\') || path.chars().any(char::is_control) {
        return false;
    }
    if path == "/" {
        return true;
    }
    if path.ends_with('/') {
        return false;
    }
    path[1..]
        .split('/')
        .all(|segment| !segment.is_empty() && segment != "." && segment != "..")
}

/// Physical directory trust check mirroring gentle-ai's `privateDirectory` /
/// `userShellStateDirectory`: `path` must be an existing directory (not a
/// symlink) with no symlinked ancestor components, owned by the current user,
/// and not writable by group or others (`mode & 0o022 == 0`).
#[cfg(unix)]
fn is_trusted_unix_target_dir(path: &Path) -> bool {
    use std::os::unix::fs::MetadataExt as _;
    unsafe extern "C" {
        fn geteuid() -> u32;
    }
    let Ok(meta) = std::fs::symlink_metadata(path) else {
        return false;
    };
    if !meta.file_type().is_dir() {
        return false;
    }
    let Ok(canonical) = dunce::canonicalize(path) else {
        return false;
    };
    if canonical != path {
        return false;
    }
    // SAFETY: POSIX `geteuid` takes no arguments and cannot fail.
    let euid = unsafe { geteuid() };
    meta.uid() == euid && (meta.mode() & 0o022) == 0
}

/// Targets recorded in gentle-ai's Unix registry
/// (`~/.gentle-ai/shell-installs.json`, `ReadUserShellInstalls` /
/// `DiscoverUserShellInstalls`), ordered newest `updated_at` first (compared
/// as instants, as gentle-ai's `time.Time`). Tolerant for discovery: a
/// missing, oversized, or malformed registry yields no entries, as does one
/// with an `updated_at` that isn't RFC 3339 (Go fails to read the whole file
/// then), and every target must pass both [`private_hierarchy_path`] and
/// [`is_trusted_unix_target_dir`] before it is returned.
#[cfg(unix)]
fn unix_registered_managed_targets(home: &Path) -> Vec<PathBuf> {
    const MAX_REGISTRY_BYTES: u64 = 1 << 20;
    const REGISTRY_SCHEMA: &str = "gentle-ai.shell-installs/v1";

    let path = home.join(".gentle-ai").join("shell-installs.json");
    let Some(text) = read_bounded_file(&path, MAX_REGISTRY_BYTES) else {
        return Vec::new();
    };
    let Ok(value) = serde_json::from_str::<serde_json::Value>(&text) else {
        return Vec::new();
    };
    let Some(obj) = value.as_object() else {
        return Vec::new();
    };
    if obj.get("schema").and_then(serde_json::Value::as_str) != Some(REGISTRY_SCHEMA) {
        return Vec::new();
    }
    let Some(installs) = obj.get("installs").and_then(serde_json::Value::as_array) else {
        return Vec::new();
    };
    // Missing or `null` is Go's zero time, older than any other.
    let mut updated = Vec::with_capacity(installs.len());
    for entry in installs {
        let instant = match entry.get("updated_at") {
            None | Some(serde_json::Value::Null) => None,
            Some(serde_json::Value::String(text)) => match rfc3339_instant(text) {
                Some(instant) => Some(instant),
                None => return Vec::new(),
            },
            Some(_) => return Vec::new(),
        };
        updated.push(instant);
    }
    let mut entries: Vec<(Option<(i64, u32)>, PathBuf)> = installs
        .iter()
        .zip(updated)
        .filter_map(|(entry, updated_at)| {
            let entry = entry.as_object()?;
            let target = entry.get("target")?.as_str()?;
            let mode = entry.get("mode")?.as_str()?;
            let channel = entry.get("channel")?.as_str()?;
            if !private_hierarchy_path(target)
                || !matches!(mode, "separate" | "shared" | "agent")
                || !matches!(channel, "stable" | "main-preview")
            {
                return None;
            }
            let path = PathBuf::from(target);
            if path
                .file_name()
                .and_then(OsStr::to_str)
                .is_some_and(|name| name.contains(".replaced-"))
                || !is_trusted_unix_target_dir(&path)
            {
                return None;
            }
            Some((updated_at, path))
        })
        .collect();
    entries.sort_by_key(|entry| std::cmp::Reverse(entry.0));
    let mut unique = Vec::new();
    for (_, path) in entries {
        if !unique.contains(&path) {
            unique.push(path);
        }
    }
    unique
}

/// An RFC 3339 timestamp as Go's `time.Time` reads it from JSON
/// (`2026-12-08T10:00:00.5Z`, or with a `±hh:mm` offset), as seconds since
/// the epoch and nanoseconds, so that one written with a fraction of a second
/// and one without compare as instants, not as text.
#[cfg(any(unix, test))]
fn rfc3339_instant(text: &str) -> Option<(i64, u32)> {
    let number = |part: &str| -> Option<i64> {
        (!part.is_empty() && part.bytes().all(|c| c.is_ascii_digit()))
            .then(|| part.parse().ok())
            .flatten()
    };
    let (date, time) = text.split_once(['T', 't'])?;
    let mut date = date.split('-');
    let (year, month, day) = (date.next()?, date.next()?, date.next()?);
    if date.next().is_some() || year.len() != 4 || month.len() != 2 || day.len() != 2 {
        return None;
    }
    let (year, month, day) = (number(year)?, number(month)?, number(day)?);
    let clock = time.get(..8)?;
    let mut clock_parts = clock.split(':');
    let (hour, minute, second) = (
        clock_parts.next()?,
        clock_parts.next()?,
        clock_parts.next()?,
    );
    if [hour, minute, second].iter().any(|part| part.len() != 2) {
        return None;
    }
    let (hour, minute, second) = (number(hour)?, number(minute)?, number(second)?);
    if !(1..=12).contains(&month)
        || !(1..=31).contains(&day)
        || hour > 23
        || minute > 59
        || second > 59
    {
        return None;
    }
    let mut rest = &time[8..];
    let mut nanos = 0;
    if let Some(fraction) = rest.strip_prefix('.') {
        let digits = fraction.bytes().take_while(u8::is_ascii_digit).count();
        if !(1..=9).contains(&digits) {
            return None;
        }
        nanos = u32::try_from(number(&fraction[..digits])?).ok()? * 10u32.pow(9 - digits as u32);
        rest = &fraction[digits..];
    }
    let offset = match rest {
        "Z" | "z" => 0,
        _ => {
            let sign = match rest.as_bytes().first()? {
                b'+' => 1,
                b'-' => -1,
                _ => return None,
            };
            let (hours, minutes) = rest[1..].split_once(':')?;
            if hours.len() != 2 || minutes.len() != 2 {
                return None;
            }
            sign * (number(hours)? * 3600 + number(minutes)? * 60)
        }
    };
    // Days since 1970-01-01 of a proleptic Gregorian date (H. Hinnant's
    // `days_from_civil`).
    let (y, m) = if month <= 2 {
        (year - 1, month + 9)
    } else {
        (year, month - 3)
    };
    let era = y.div_euclid(400);
    let year_of_era = y - era * 400;
    let day_of_year = (153 * m + 2) / 5 + day - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    let days = era * 146_097 + day_of_era - 719_468;
    Some((
        days * 86_400 + hour * 3600 + minute * 60 + second - offset,
        nanos,
    ))
}

#[cfg(not(unix))]
fn unix_registered_managed_targets(_home: &Path) -> Vec<PathBuf> {
    Vec::new()
}

/// The first line Gentle Shell writes into its self-contained install's
/// generated launcher (`scripts/bundled-install.mjs`, `LAUNCHER_MARK`).
const BUNDLED_LAUNCHER_MARK: &str = "gentle-shell bundled launcher (generated; do not edit)";

/// What a self-contained or managed install runs: its own Node and the
/// active `gentle-pi` package.
#[derive(Debug, Clone)]
pub struct BundledInstall {
    pub node: PathBuf,
    pub package: PathBuf,
    /// gentle-ai's managed install ([`LaunchSpec::managed_by_gentle_ai`]).
    pub managed: bool,
    /// It is in the backend a [`remote_backend`] launch runs in: `node` and
    /// `package` are paths there, which nothing on this computer reads.
    pub in_backend: bool,
}

/// `launcher` as Gentle Shell's self-contained install (4.7) lays it out:
/// `<prefix>/bin/gentle-shell[.cmd]` running `<prefix>/runtime/node-<v>`'s
/// Node (`bin/node`, or `node.exe` on Windows) with the active version,
/// `<prefix>/current` (a link, or on Windows a file naming the folder in
/// `<prefix>/versions`). `None` for any other launcher.
pub fn bundled_install(launcher: &Path) -> Option<BundledInstall> {
    let script = std::fs::read_to_string(launcher).ok()?;
    if !script.contains(BUNDLED_LAUNCHER_MARK) {
        return None;
    }
    let prefix = launcher.parent()?.parent()?;
    let runtime = node_runtime_name(&script)?;
    let runtime = prefix.join("runtime").join(runtime);
    let node = [runtime.join("bin").join("node"), runtime.join("node.exe")]
        .into_iter()
        .find(|node| node.is_file())?;
    let current = prefix.join("current");
    let version = if current.is_dir() {
        current
    } else {
        let name = std::fs::read_to_string(&current).ok()?;
        prefix.join("versions").join(name.trim())
    };
    let package = version.join("node_modules").join("gentle-pi");
    package.is_dir().then_some(BundledInstall {
        node,
        package,
        managed: false,
        in_backend: false,
    })
}

/// `node-<version>` from the launcher's `…runtime/node-<version>/…` path.
fn node_runtime_name(script: &str) -> Option<&str> {
    script.match_indices("runtime").find_map(|(at, _)| {
        let rest = script[at + "runtime".len()..].strip_prefix(['/', '\\'])?;
        let name = &rest[..rest.find(['/', '\\'])?];
        name.starts_with("node-").then_some(name)
    })
}

/// gentle-ai's managed Gentle Shell (its TUI's "Separate" install, gentle-ai
/// `internal/shellinstaller`):
/// - Windows (`%LOCALAPPDATA%\gentle-shell\install`): `supervisor.exe`,
///   `manifest.json`, `runtime\node\node.exe`, `prefix\node_modules\gentle-pi`,
///   and `bin\gentle-shell.cmd` (called by the WindowsApps shim).
/// - Unix (`~/.local/share/gentle-shell/install`): `supervisor`,
///   `installation.json` (`gentle-shell-user-install/v1`),
///   `runtime/node/bin/node`, `<prefix>/lib/node_modules/gentle-pi`, and
///   `bin/gentle-shell` (symlinked from `~/.local/bin/gentle-shell`).
///
/// The app starts that Node itself, in the same environment: through the
/// supervisor, `GENTLE_SHELL_INTERACTIVE_HOST` (Gentle Desktop, dialogs) and
/// the app's PATH would never reach Gentle Shell, and the launcher's own
/// subcommands (`--version`, `setup`) would go to Pi as arguments.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ManagedKind {
    Windows,
    Unix,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ManagedInstall {
    root: PathBuf,
    prefix: PathBuf,
    agent: PathBuf,
    kind: ManagedKind,
}

impl ManagedInstall {
    fn node(&self) -> PathBuf {
        match self.kind {
            ManagedKind::Windows => self.root.join("runtime").join("node").join("node.exe"),
            ManagedKind::Unix => self
                .root
                .join("runtime")
                .join("node")
                .join("bin")
                .join("node"),
        }
    }

    fn package(&self) -> PathBuf {
        match self.kind {
            ManagedKind::Windows => self.prefix.join("node_modules").join("gentle-pi"),
            ManagedKind::Unix => self
                .prefix
                .join("lib")
                .join("node_modules")
                .join("gentle-pi"),
        }
    }

    /// gentle-ai `userWindowsLaunchCLI` / Unix `gentle-shell.mjs`.
    fn cli(&self) -> PathBuf {
        self.package().join("bin").join("gentle-shell.mjs")
    }

    /// gentle-ai `userWindowsBinding` / `userBinding`.
    fn binding(&self) -> PathBuf {
        match self.kind {
            ManagedKind::Windows => self.root.join("bin").join("gentle-shell.cmd"),
            ManagedKind::Unix => self.root.join("bin").join("gentle-shell"),
        }
    }

    fn agent(&self) -> PathBuf {
        self.agent.clone()
    }

    fn config(&self) -> PathBuf {
        self.root.join("config")
    }

    /// Its launcher config, with the setup marker its installer records.
    pub(crate) fn config_file(&self) -> PathBuf {
        self.config().join("gentle-shell.json")
    }

    /// Where its Gentle Shell keeps its state: `GENTLE_SHELL_HOME` (the
    /// isolated home its config selects) and `GENTLE_PI_CONFIG_HOME`.
    pub(crate) fn homes(&self) -> crate::Homes {
        crate::Homes {
            agent: self.agent(),
            config: self.config(),
        }
    }

    /// The Unix install's own folders that go before any other on its PATH.
    fn unix_runtime_dirs(&self) -> [PathBuf; 2] {
        let runtime = self.root.join("runtime");
        [
            runtime.join("node").join("bin"),
            runtime.join("codegraph").join("bin"),
        ]
    }

    /// `launcher`, the `gentle-shell` on a backend's login PATH, as
    /// gentle-ai's Unix managed install there: what [`managed_install`]
    /// recognizes here, asked through `run` (an `sh` script and its
    /// arguments, run there: its output when it succeeded). One run for any
    /// other launcher, three for a managed one. Its paths are the backend's:
    /// only the `_there` methods and [`remote_backend`] read them.
    pub fn in_backend(
        launcher: &str,
        run: impl Fn(&str, &[&str]) -> Option<String>,
    ) -> Option<Self> {
        let binding = run(
            &format!(r#"head -c {MAX_UNIX_MANIFEST_BYTES} "$1""#),
            &[launcher],
        )?;
        let root = unix_binding_root(&binding)?;
        let found = run(
            &format!(
                r#"m=installation.json; cd -P "$1" && pwd -P && [ ! -L "$m" ] && [ -f "$m" ] && head -c {} "$m""#,
                MAX_UNIX_MANIFEST_BYTES + 1
            ),
            &[&root],
        )?;
        let (canonical_root, manifest) = found.split_once('\n')?;
        if manifest.len() as u64 > MAX_UNIX_MANIFEST_BYTES {
            return None;
        }
        let (prefix, agent) = unix_manifest_paths(&root, OsStr::new(canonical_root), manifest)?;
        // gentle-ai accepts no `\` in these; without any, `there` can tell
        // the separators this computer joins with.
        if [&root, &prefix, &agent]
            .iter()
            .any(|dir| !dir.starts_with('/') || dir.contains('\\'))
        {
            return None;
        }
        let install = Self {
            root: root.into(),
            prefix: prefix.into(),
            agent: agent.into(),
            kind: ManagedKind::Unix,
        };
        let files = [
            install.root.join("supervisor"),
            install.root.join("installation.json"),
            install.node(),
            install.cli(),
        ]
        .map(|file| there(&file));
        run(
            r#"for file do [ -f "$file" ] || exit 1; done"#,
            &files.each_ref().map(String::as_str),
        )?;
        Some(install)
    }

    /// The PATH its processes get in its backend, whose login PATH is `login`.
    pub fn path_there(&self, login: &str) -> String {
        let mut dirs: Vec<String> = self
            .unix_runtime_dirs()
            .iter()
            .map(|dir| there(dir))
            .collect();
        dirs.push(login.to_string());
        dirs.join(":")
    }

    /// Its agent dir ([`crate::Homes::agent`]), as its backend reads it.
    pub fn agent_there(&self) -> String {
        there(&self.agent)
    }

    /// Its Gentle AI config ([`crate::Homes::config`]), as its backend reads it.
    pub fn config_there(&self) -> String {
        there(&self.config())
    }

    /// Its launcher config, with the setup marker, as its backend reads it.
    pub fn config_file_there(&self) -> String {
        there(&self.config_file())
    }

    /// gentle-ai `userWindowsEnvironment(root)` / `userEnvironment(root,
    /// prefix, agent)` for its launch, with `path` (the app's PATH) after the
    /// install's own runtime folders. The rest of the app's environment is
    /// inherited.
    fn env(&self, path: &OsStr) -> Vec<(String, OsString)> {
        let root = &self.root;
        let (home, agent, config) = (root.join("home"), self.agent(), self.config());
        match self.kind {
            ManagedKind::Windows => {
                let own = [
                    root.join("runtime").join("node"),
                    root.join("runtime").join("go").join("bin"),
                    root.join("runtime").join("codegraph").join("bin"),
                ];
                let path = merge_dirs(own.into_iter().chain(std::env::split_paths(path)))
                    .unwrap_or_else(|| path.to_os_string());
                [
                    ("HOME", home.clone().into_os_string()),
                    ("USERPROFILE", home.clone().into_os_string()),
                    ("APPDATA", config.clone().into_os_string()),
                    ("LOCALAPPDATA", root.join("state").into_os_string()),
                    ("TEMP", root.join("tmp").into_os_string()),
                    ("TMP", root.join("tmp").into_os_string()),
                    ("GENTLE_PI_CONFIG_HOME", config.clone().into_os_string()),
                    ("PI_CODING_AGENT_DIR", agent.clone().into_os_string()),
                    ("GENTLE_PI_AGENT_HOME", agent.clone().into_os_string()),
                    ("GENTLE_PI_NO_SKILL_REGISTRY", "1".into()),
                    ("GENTLE_SHELL_HOME", agent.into_os_string()),
                    ("GENTLE_SHELL_CONFIG", self.config_file().into_os_string()),
                    ("GOPATH", home.join("go").into_os_string()),
                    (
                        "GOMODCACHE",
                        home.join("go").join("pkg").join("mod").into_os_string(),
                    ),
                    (
                        "GOCACHE",
                        root.join("state").join("go-build").into_os_string(),
                    ),
                    ("PATH", path),
                    ("NPM_CONFIG_PREFIX", self.prefix.clone().into_os_string()),
                    ("npm_config_prefix", self.prefix.clone().into_os_string()),
                    ("NPM_CONFIG_IGNORE_SCRIPTS", "true".into()),
                    ("npm_config_ignore_scripts", "true".into()),
                    ("NPM_CONFIG_AUDIT", "false".into()),
                    ("NPM_CONFIG_FUND", "false".into()),
                    (
                        "NPM_CONFIG_USERCONFIG",
                        config.join("user.npmrc").into_os_string(),
                    ),
                    (
                        "NPM_CONFIG_GLOBALCONFIG",
                        config.join("global.npmrc").into_os_string(),
                    ),
                    (
                        "NPM_CONFIG_CACHE",
                        root.join("runtime").join("cache").into_os_string(),
                    ),
                    ("NODE_USE_SYSTEM_CA", "1".into()),
                ]
                .into_iter()
                .map(|(key, value)| (key.to_string(), value))
                .collect()
            }
            ManagedKind::Unix => {
                let own = self.unix_runtime_dirs();
                let path = merge_dirs(own.into_iter().chain(std::env::split_paths(path)))
                    .unwrap_or_else(|| path.to_os_string());
                [
                    ("HOME", home.into_os_string()),
                    ("TMPDIR", root.join("tmp").into_os_string()),
                    ("XDG_CONFIG_HOME", config.clone().into_os_string()),
                    ("XDG_STATE_HOME", root.join("state").into_os_string()),
                    ("GENTLE_PI_CONFIG_HOME", config.clone().into_os_string()),
                    ("PI_CODING_AGENT_DIR", agent.clone().into_os_string()),
                    ("GENTLE_PI_AGENT_HOME", agent.clone().into_os_string()),
                    ("GENTLE_PI_NO_SKILL_REGISTRY", "1".into()),
                    ("GENTLE_SHELL_HOME", agent.into_os_string()),
                    ("GENTLE_SHELL_CONFIG", self.config_file().into_os_string()),
                    ("PATH", path),
                    ("NPM_CONFIG_PREFIX", self.prefix.clone().into_os_string()),
                    ("npm_config_prefix", self.prefix.clone().into_os_string()),
                    ("NPM_CONFIG_IGNORE_SCRIPTS", "true".into()),
                    ("npm_config_ignore_scripts", "true".into()),
                    ("NPM_CONFIG_AUDIT", "false".into()),
                    ("NPM_CONFIG_FUND", "false".into()),
                    (
                        "NPM_CONFIG_USERCONFIG",
                        config.join("user.npmrc").into_os_string(),
                    ),
                    (
                        "NPM_CONFIG_GLOBALCONFIG",
                        config.join("global.npmrc").into_os_string(),
                    ),
                    (
                        "NPM_CONFIG_CACHE",
                        root.join("runtime").join("cache").into_os_string(),
                    ),
                    ("NODE_USE_SYSTEM_CA", "1".into()),
                ]
                .into_iter()
                .map(|(key, value)| (key.to_string(), value))
                .collect()
            }
        }
    }
}

/// `path` is absolute on this computer or in a backend, whose `/…`
/// [`Path::is_absolute`] refuses on Windows.
fn unix_install_path(path: &str) -> bool {
    path.starts_with('/') || Path::new(path).is_absolute()
}

/// `path` of an install in a backend, always Unix: with `/`, whatever this
/// computer joins paths with.
fn there(path: &Path) -> String {
    path.to_string_lossy().replace('\\', "/")
}

/// `launcher` as gentle-ai's managed install: its command binding (or on
/// Windows a shim in WindowsApps that `call`s one, or on Unix a symlink to it)
/// into a folder with the supervisor, its manifest, its Node and its
/// `gentle-pi`. `None` for any other launcher.
pub(crate) fn managed_install(launcher: &Path) -> Option<ManagedInstall> {
    let (install, files) = managed_layout(launcher)?;
    files.iter().all(|file| file.is_file()).then_some(install)
}

/// The files gentle-ai's managed install lacks when `launcher` is its
/// command binding (or a shim to it) and one of the files the app starts it
/// with is gone (its supervisor, manifest, Node or `gentle-pi`'s CLI), as
/// when its supervisor refuses every launch; `None` for any other launcher.
pub(crate) fn missing_managed_files(launcher: &Path) -> Option<Vec<PathBuf>> {
    let (_, files) = managed_layout(launcher)?;
    let missing: Vec<PathBuf> = files.into_iter().filter(|file| !file.is_file()).collect();
    (!missing.is_empty()).then_some(missing)
}

/// gentle-ai's managed install `launcher` names and the files a launch
/// needs from it, whether they are there or not.
fn managed_layout(launcher: &Path) -> Option<(ManagedInstall, [PathBuf; 4])> {
    let script = std::fs::read_to_string(launcher).ok()?;
    let binding = match shim_target(&script) {
        Some(target) => std::fs::read_to_string(target).ok()?,
        None => script,
    };
    let (kind, root) = supervisor_binding(&binding)?;
    let (supervisor, manifest, prefix, agent) = match kind {
        ManagedKind::Windows => (
            root.join("supervisor.exe"),
            root.join("manifest.json"),
            root.join("prefix"),
            root.join("agent"),
        ),
        ManagedKind::Unix => {
            let manifest = root.join("installation.json");
            let (prefix, agent) = parse_unix_manifest(&root, &manifest)?;
            (root.join("supervisor"), manifest, prefix, agent)
        }
    };
    let install = ManagedInstall {
        root,
        prefix,
        agent,
        kind,
    };
    let files = [supervisor, manifest, install.node(), install.cli()];
    Some((install, files))
}

/// How much of a Unix `installation.json` is read, and of a launcher in a
/// backend.
const MAX_UNIX_MANIFEST_BYTES: u64 = 4096;

/// [`unix_manifest_paths`] of the install in `root` on this computer; `None`
/// also when `manifest` is missing or oversized.
fn parse_unix_manifest(root: &Path, manifest: &Path) -> Option<(PathBuf, PathBuf)> {
    let text = read_bounded_file(manifest, MAX_UNIX_MANIFEST_BYTES)?;
    let canonical_root = dunce::canonicalize(root).ok()?;
    let (prefix, agent) = unix_manifest_paths(root.to_str()?, canonical_root.as_os_str(), &text)?;
    Some((prefix.into(), agent.into()))
}

/// Validate gentle-ai's Unix `installation.json` (`userManifest`,
/// `userReadInstallationManifest`) and extract its `Prefix` and `Agent` paths
/// (defaulting to `<root>/prefix` and `<root>/agent` when omitted). Returns
/// `None` when `text` is invalid JSON, has an unknown schema or mode, has a
/// `Destination` that does not match `canonical_root`, uses a PNPM layout, or
/// specifies a non-absolute `Prefix`/`Agent`. Reads nothing: the paths may be
/// a backend's ([`unix_install_path`]).
fn unix_manifest_paths(root: &str, canonical_root: &OsStr, text: &str) -> Option<(String, String)> {
    let value: serde_json::Value = serde_json::from_str(text).ok()?;
    let obj = value.as_object()?;
    let schema = obj
        .get("Schema")
        .or_else(|| obj.get("schema"))
        .and_then(serde_json::Value::as_str)?;
    if schema != "gentle-shell-user-install/v1" {
        return None;
    }
    let mode = obj
        .get("Mode")
        .or_else(|| obj.get("mode"))
        .and_then(serde_json::Value::as_str)?;
    if !matches!(mode, "separate" | "shared" | "agent") {
        return None;
    }
    let destination = obj
        .get("Destination")
        .or_else(|| obj.get("destination"))
        .and_then(serde_json::Value::as_str)?;
    if canonical_root != OsStr::new(destination) {
        return None;
    }
    if obj.get("pnpm").is_some_and(|v| !v.is_null()) {
        return None;
    }
    let field = |upper: &str, lower: &str| -> Option<String> {
        match obj.get(upper).or_else(|| obj.get(lower)) {
            None | Some(serde_json::Value::Null) => Some(format!("{root}/{lower}")),
            Some(v) => {
                let s = v.as_str()?;
                unix_install_path(s).then(|| s.to_string())
            }
        }
    };
    let prefix = field("Prefix", "prefix")?;
    let agent = field("Agent", "agent")?;
    Some((prefix, agent))
}

/// The binding a WindowsApps shim forwards to: `call "<binding>" %*`
/// (gentle-ai `userWindowsLauncherShim`).
fn shim_target(script: &str) -> Option<PathBuf> {
    script.lines().find_map(|line| {
        let (target, _) = line.trim().strip_prefix("call \"")?.split_once('"')?;
        Some(PathBuf::from(target))
    })
}

/// `<root>` from a managed install's command binding (Windows
/// `userWindowsBinding` or Unix `userBinding`).
fn supervisor_root(script: &str) -> Option<PathBuf> {
    supervisor_binding(script).map(|(_, root)| root)
}

fn supervisor_binding(script: &str) -> Option<(ManagedKind, PathBuf)> {
    windows_supervisor_root(script)
        .map(|root| (ManagedKind::Windows, root))
        .or_else(|| unix_supervisor_root(script).map(|root| (ManagedKind::Unix, root)))
}

/// `"<root>\supervisor.exe" shell launch "<root>" gentle-shell %*`
/// (gentle-ai `userWindowsBinding`).
fn windows_supervisor_root(script: &str) -> Option<PathBuf> {
    script.lines().find_map(|line| {
        let (supervisor, rest) = line.trim().strip_prefix('"')?.split_once('"')?;
        let name = supervisor.rsplit(['\\', '/']).next()?;
        if !name.eq_ignore_ascii_case("supervisor.exe") {
            return None;
        }
        let (root, product) = rest
            .trim_start()
            .strip_prefix("shell launch \"")?
            .split_once('"')?;
        (product.split_whitespace().next() == Some("gentle-shell")).then(|| PathBuf::from(root))
    })
}

/// [`unix_binding_root`] on this computer, by its own idea of absolute: on
/// Windows, not a backend's `/…`.
fn unix_supervisor_root(script: &str) -> Option<PathBuf> {
    unix_binding_root(script)
        .map(PathBuf::from)
        .filter(|root| root.is_absolute())
}

/// `<root>` from gentle-ai's Unix `userBinding` for `gentle-shell`:
/// ```sh
/// #!/bin/sh
/// if test "${1-}" = install; then shift; exec '<root>/supervisor' shell install "$@"; fi
/// exec '<root>/supervisor' shell launch '<root>' "$@"
/// ```
/// Requiring the `shell install` dispatch distinguishes `bin/gentle-shell`
/// from `bin/pi` (which omits it).
fn unix_binding_root(script: &str) -> Option<String> {
    let has_install_dispatch = |supervisor: &str| {
        script.lines().any(|line| {
            let Some((_, after_exec)) = line.split_once("exec ") else {
                return false;
            };
            let Some((sup, rest)) = parse_posix_single_quoted(after_exec.trim_start()) else {
                return false;
            };
            sup == supervisor && rest.trim_start().starts_with("shell install")
        })
    };
    script.lines().find_map(|line| {
        let rest = line.trim().strip_prefix("exec ")?.trim_start();
        let (supervisor, rest) = parse_posix_single_quoted(rest)?;
        let after = rest.trim_start().strip_prefix("shell launch ")?;
        let (root, trailing) = parse_posix_single_quoted(after.trim_start())?;
        if !unix_install_path(&root)
            || supervisor.strip_suffix("/supervisor") != Some(root.as_str())
        {
            return None;
        }
        let next = trailing.split_whitespace().next();
        let names_gentle_shell = matches!(next, Some("gentle-shell") | Some("'gentle-shell'"));
        let is_gentle_shell = names_gentle_shell
            || (matches!(next, None | Some("\"$@\"")) && has_install_dispatch(&supervisor));
        is_gentle_shell.then_some(root)
    })
}

/// Decode one POSIX single-quoted word where literal `'` is escaped as `'\''`.
fn parse_posix_single_quoted(input: &str) -> Option<(String, &str)> {
    let mut rest = input.strip_prefix('\'')?;
    let mut value = String::new();
    loop {
        let (chunk, after) = rest.split_once('\'')?;
        value.push_str(chunk);
        if let Some(continued) = after.strip_prefix("\\''") {
            value.push('\'');
            rest = continued;
        } else {
            return Some((value, after));
        }
    }
}

/// The Node script `launcher` runs, by its real path: the launcher itself
/// when it is (a link to) one, as npm and yarn link `<prefix>/bin/gentle-shell`
/// on macOS and Linux, else the script a package manager's shim starts
/// ([`shim_script`]): npm's, pnpm's or yarn's `gentle-shell.cmd` on Windows,
/// pnpm's `gentle-shell` everywhere. Links are followed to the end, so a pnpm
/// global install lands in its store (`…/links/@/gentle-pi/<v>/<hash>/
/// node_modules/gentle-pi/bin/gentle-shell.mjs`). `None` when the launcher
/// is neither.
pub(crate) fn launcher_script(launcher: &Path) -> Option<PathBuf> {
    let real = dunce::canonicalize(launcher).ok()?;
    if is_node_script(&real.to_string_lossy()) {
        return Some(real);
    }
    let shim = std::fs::read_to_string(&real).ok()?;
    dunce::canonicalize(shim_script(&shim, real.parent()?)?).ok()
}

/// `path` names a Node script (`.mjs`, `.cjs`, `.js`), whatever its separators.
fn is_node_script(path: &str) -> bool {
    path.rsplit_once('.').is_some_and(|(_, ext)| {
        ["mjs", "cjs", "js"]
            .iter()
            .any(|js| ext.eq_ignore_ascii_case(js))
    })
}

/// The script a package manager's shim for a Node bin starts, from the shim's
/// text and the folder it is in (`@zkochan/cmd-shim`, which pnpm and yarn
/// use, and npm's `cmd-shim`):
/// - the POSIX shim pnpm writes records it: `# cmd-shim-target=<absolute path>`;
/// - the `.cmd`, `.ps1` and older POSIX shims quote it relative to their own
///   folder: `"%~dp0\<path>"` (pnpm, which doubles `%` since 11, and yarn),
///   `"%dp0%\<path>"` (npm), `"$basedir/<path>"`, `"$basedir_win/<path>"`,
///   or absolute when it is on another drive.
/// - a shell wrapper may name it through a variable: `CHECKOUT="/abs"` then
///   `REAL="$CHECKOUT/bin/x.mjs"`; only an absolute folder counts.
fn shim_script(text: &str, dir: &Path) -> Option<PathBuf> {
    if let Some(target) = text
        .lines()
        .find_map(|line| line.trim().strip_prefix("# cmd-shim-target="))
    {
        return Some(PathBuf::from(target.trim()));
    }
    let variables = shell_variables(text);
    text.lines()
        .flat_map(|line| line.split('"').skip(1).step_by(2))
        .filter_map(move |quoted| {
            let expanded = variables.iter().rev().find_map(|(name, value)| {
                quoted
                    .strip_prefix(&format!("${name}/"))
                    .map(|rest| format!("{value}/{rest}"))
            });
            expanded
                .as_deref()
                .or(Some(quoted))
                .filter(|q| is_node_script(q))
                .map(str::to_string)
        })
        .find_map(|quoted| {
            if let Some(path) = quoted.strip_prefix("%~dp0") {
                return Some(join_relative(dir, &path.replace("%%", "%")));
            }
            let relative = ["%dp0%", "$basedir_win", "$basedir"]
                .iter()
                .find_map(|base| quoted.strip_prefix(base));
            match relative {
                Some(path) => Some(join_relative(dir, path)),
                None => Path::new(&quoted)
                    .is_absolute()
                    .then(|| PathBuf::from(quoted)),
            }
        })
}

/// The `NAME="/abs"` (or `export NAME=/abs`) assignments of a shell wrapper,
/// the last one of a name winning, as the shell runs it. Only top-level lines
/// count: a name assigned again after the first control-flow line (an `if`,
/// `case`, loop or function) depends on a condition, so it resolves nothing.
/// A value counts when it is absolute, with no space, `$` or parenthesis in it.
fn shell_variables(text: &str) -> Vec<(String, String)> {
    let lines: Vec<&str> = text.lines().map(str::trim).collect();
    let first_branch = lines.iter().position(|line| opens_branch(line));
    let mut variables: Vec<(String, String)> = Vec::new();
    for (index, line) in lines.iter().enumerate() {
        let Some(name) = assigned_name(line) else {
            continue;
        };
        variables.retain(|(seen, _)| seen != name);
        if first_branch.is_some_and(|branch| index > branch) {
            continue;
        }
        let value = line.split_once('=').unwrap_or_default().1;
        if let Some(value) = absolute_value(value) {
            variables.push((name.to_string(), value.to_string()));
        }
    }
    variables
}

/// The name of an assignment on its own line: `NAME=` or `export NAME=`, for a
/// name made of letters, digits and `_`. Whatever the value is, it replaces
/// whatever the name held before.
fn assigned_name(line: &str) -> Option<&str> {
    let line = line.strip_prefix("export ").unwrap_or(line);
    let (name, _) = line.split_once('=')?;
    let is_name = |c: char| c.is_ascii_alphanumeric() || c == '_';
    (name.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_') && name.chars().all(is_name))
        .then_some(name)
}

/// The assigned value when the app can follow it: a folder that is absolute,
/// optionally quoted, with no space, `$` or parenthesis in it.
fn absolute_value(value: &str) -> Option<&str> {
    let value = value
        .strip_prefix('"')
        .and_then(|value| value.strip_suffix('"'))
        .unwrap_or(value);
    let plain = ![' ', '$', '(', ')'].iter().any(|c| value.contains(*c));
    (value.starts_with('/') && plain).then_some(value)
}

/// A line that opens a conditional, a loop or a function body. A keyword is a
/// whole word: `do`, not the `do` of `docs=...`.
fn opens_branch(line: &str) -> bool {
    let first = line
        .split_whitespace()
        .next()
        .unwrap_or(line)
        .trim_end_matches([';', '&', '|']);
    [
        "if", "then", "elif", "else", "case", "esac", "for", "while", "until", "do", "done", "{",
        "(",
    ]
    .contains(&first)
        || line.starts_with(['{', '('])
        || line.contains("()")
}

/// `dir` joined with `relative`, a path with `\` or `/` separators.
fn join_relative(dir: &Path, relative: &str) -> PathBuf {
    relative
        .split(['\\', '/'])
        .filter(|part| !part.is_empty() && *part != ".")
        .fold(dir.to_path_buf(), |path, part| path.join(part))
}

/// Launcher options from `GENTLE_SHELL_ARGS`.
pub(crate) fn extra_args() -> Vec<String> {
    std::env::var("GENTLE_SHELL_ARGS")
        .map(|extra| split_args(&extra))
        .unwrap_or_default()
}

/// Split like a shell does for the common cases: whitespace separates,
/// `"…"` or `'…'` keeps spaces inside one argument (`--home "C:\Users\Ana
/// Li\gs"`) and the quotes go. A backslash stays literal: on Windows it is
/// the path separator, not an escape.
pub fn split_args(text: &str) -> Vec<String> {
    let mut args = Vec::new();
    let mut current = String::new();
    // An argument started, even if empty (`""`).
    let mut started = false;
    let mut quote: Option<char> = None;
    for c in text.chars() {
        match quote {
            Some(q) if c == q => quote = None,
            Some(_) => current.push(c),
            None if c == '"' || c == '\'' => {
                quote = Some(c);
                started = true;
            }
            None if c.is_whitespace() => {
                if started {
                    args.push(std::mem::take(&mut current));
                    started = false;
                }
            }
            None => {
                current.push(c);
                started = true;
            }
        }
    }
    if started {
        args.push(current);
    }
    args
}

/// `node` on the merged search PATH (Gentle Shell requires it).
pub fn resolve_node(cwd: &Path) -> Result<PathBuf> {
    find_on_path(|path| which::which_in("node", Some(path), cwd).ok())
        .ok_or_else(|| anyhow::anyhow!("node was not found on your PATH"))
}

/// `name` on the merged search PATH (with the app's extra dirs first).
pub fn find_program(name: &str) -> Option<PathBuf> {
    let cwd = std::env::temp_dir();
    find_on_path(|path| which::which_in(name, Some(path), &cwd).ok())
}

/// `name` as [`find_program`] finds it, but never on the
/// [`set_path_fallback`] PATH, which is no login PATH read now: for a
/// program trusted to vouch for something (the Tailscale CLI that names a
/// tailnet caller), not just run.
pub fn find_program_unaided(name: &str) -> Option<PathBuf> {
    let cwd = std::env::temp_dir();
    let path = || {
        // Computed first, as `find_program` would.
        let _ = base_path();
        let extra = EXTRA_PATH.lock().unwrap_or_else(|e| e.into_inner()).clone();
        with_extra(&extra, unaided_base(&BASE_PATH))
    };
    find_on_path_in(path, |path| which::which_in(name, Some(path), &cwd).ok())
}

/// A PATH searched in place of the login PATH while the login shell can't
/// be read, or `None`: the one `gentle-shell-server install` read, which
/// its launch agent keeps (reading it right after login can time out,
/// #1440). [`find_program_unaided`] never searches it, and `forget_cached`
/// keeps it. Set before first use.
pub fn set_path_fallback(path: Option<OsString>) {
    BASE_PATH.lock().unwrap_or_else(|e| e.into_inner()).fallback =
        path.filter(|path| !path.is_empty());
}

/// The merged search PATH handed to every child.
pub fn child_path() -> OsString {
    search_path()
}

/// Directories searched before everything else (toolchains the app installed
/// into folders it owns). Replaces the previous list.
pub fn set_extra_path(dirs: Vec<PathBuf>) {
    *EXTRA_PATH.lock().unwrap_or_else(|e| e.into_inner()) = dirs;
}

static SYSTEM_PROMPT: Mutex<Option<PathBuf>> = Mutex::new(None);

/// A file Pi appends to every new RPC session's system prompt
/// (`--append-system-prompt`), or `None`. Sessions already running keep
/// what they started with.
pub fn set_system_prompt(file: Option<PathBuf>) {
    *SYSTEM_PROMPT.lock().unwrap_or_else(|e| e.into_inner()) = file;
}

static EXTENSIONS: Mutex<Vec<PathBuf>> = Mutex::new(Vec::new());

/// Pi extension files loaded into every new RPC session (`--extension`).
/// Replaces the previous list; sessions already running keep theirs.
pub fn set_extensions(files: Vec<PathBuf>) {
    *EXTENSIONS.lock().unwrap_or_else(|e| e.into_inner()) = files;
}

/// Forget everything resolved from the environment: cached `--version`
/// output and the login PATH (both recomputed on next use, the login PATH
/// by reading it again, not from the saved one), after something was
/// installed.
pub fn forget_cached() {
    forget_versions();
    BASE_PATH.lock().unwrap_or_else(|e| e.into_inner()).forget();
}

/// The launcher's own version line (`gentle-shell 4.6.0` → `4.6.0`).
pub fn backend_version(spec: &LaunchSpec) -> Option<String> {
    let text = version_output(spec)?;
    let line = text.lines().find(|l| l.starts_with("gentle-shell "))?;
    Some(line.trim_start_matches("gentle-shell ").trim().to_string())
}

/// Which launcher build, and which home config, a cached `--version` ran against.
#[derive(Clone, Copy, PartialEq, Eq)]
struct VersionKey {
    program: Stamp,
    /// `~/.gentle-shell/config.json`: its `home` line follows `gentle-shell home`.
    config: Option<Stamp>,
}

static VERSIONS: Mutex<BTreeMap<PathBuf, (VersionKey, String)>> = Mutex::new(BTreeMap::new());
/// Held while a probe runs, so concurrent tab starts share one run.
static VERSION_RUN: Mutex<()> = Mutex::new(());
/// Serializes tests that assert on or clear [`VERSIONS`], so a parallel
/// [`forget_versions`] cannot evict another test's cached entry mid-assertion.
#[cfg(test)]
static VERSION_CACHE_TEST_LOCK: Mutex<()> = Mutex::new(());

/// Everything `<launcher> --version` prints on stdout, cached per launcher
/// until the launcher file (an upgrade) or the home config changes. For a
/// self-contained or managed install that file is its `gentle-pi`'s
/// `package.json`: an update replaces the package, not the launcher or Node.
/// A run that failed, or printed nothing, is not a version and is not kept.
/// Nor is a managed install's in a backend: no file here changes with it.
pub fn version_output(spec: &LaunchSpec) -> Option<String> {
    if spec.install_in_backend() {
        return run_version(spec).map(|(_, text)| text);
    }
    let identity = spec.bundled.as_ref().map_or_else(
        || spec.program.clone(),
        |bundled| bundled.package.join("package.json"),
    );
    let program = dunce::canonicalize(&identity).unwrap_or(identity);
    let key = || {
        Some(VersionKey {
            program: Stamp::of(&program)?,
            config: Stamp::of(&crate::home::launcher_config_path()),
        })
    };
    let cached = |key: VersionKey| {
        let versions = VERSIONS.lock().unwrap_or_else(|e| e.into_inner());
        versions
            .get(&program)
            .filter(|(k, _)| *k == key)
            .map(|(_, text)| text.clone())
    };
    if let Some(text) = key().and_then(cached) {
        return Some(text);
    }
    let _run = VERSION_RUN.lock().unwrap_or_else(|e| e.into_inner());
    // Stat before running, so a change mid-run only costs another run later.
    let key = key();
    if let Some(text) = key.and_then(cached) {
        return Some(text);
    }
    let (ran, text) = run_version(spec)?;
    // A probe that failed, or printed nothing, is not a version: keeping it
    // would repeat its first failure (and the setup check's refusal to
    // install) until the app restarts, with the launcher answering fine.
    let answered = ran && !text.trim().is_empty();
    if let Some(key) = key.filter(|_| answered) {
        VERSIONS
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(program, (key, text.clone()));
    }
    Some(text)
}

/// Drop every cached `--version` (after `gentle-shell upgrade`).
pub fn forget_versions() {
    VERSIONS.lock().unwrap_or_else(|e| e.into_inner()).clear();
}

/// How long `--version` may take: a Node start on a slow, busy machine.
const VERSION_TIMEOUT: Duration = Duration::from_secs(30);

fn run_version(spec: &LaunchSpec) -> Option<(bool, String)> {
    let mut command = spec.launcher_command(["--version"]);
    command.stdin(Stdio::null()).stderr(Stdio::null());
    output_within(&mut command, VERSION_TIMEOUT)
}

/// Re-run a failed version probe to capture bounded diagnostics, without
/// changing the cached stdout or the normal probe's treatment of stderr.
pub fn version_stderr(spec: &LaunchSpec) -> Option<String> {
    // Shorter than VERSION_TIMEOUT: a hung launcher already cost one full wait.
    version_stderr_within(spec, Duration::from_secs(10))
}

fn version_stderr_within(spec: &LaunchSpec, timeout: Duration) -> Option<String> {
    use std::io::Read as _;

    const STDERR_LIMIT: usize = 16 * 1024;
    let (mut reader, writer) = std::io::pipe().ok()?;
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut buf = [0u8; 4096];
        let mut remaining = STDERR_LIMIT;
        while remaining > 0 {
            let Ok(n) = reader.read(&mut buf[..remaining.min(4096)]) else {
                break;
            };
            if n == 0 || tx.send(buf[..n].to_vec()).is_err() {
                break;
            }
            remaining -= n;
        }
    });
    let mut command = spec.launcher_command(["--version"]);
    command.stdin(Stdio::null()).stderr(Stdio::from(writer));
    let _ = output_within(&mut command, timeout);
    drop(command);
    let deadline = std::time::Instant::now() + DRAIN_GRACE;
    let mut bytes = Vec::new();
    while let Ok(chunk) =
        rx.recv_timeout(deadline.saturating_duration_since(std::time::Instant::now()))
    {
        bytes.extend_from_slice(&chunk);
    }
    Some(String::from_utf8_lossy(&bytes).into_owned())
}

/// After the child exits, how long to wait for its stdout to close: a
/// process it left in the background may hold the pipe open for good.
const DRAIN_GRACE: std::time::Duration = std::time::Duration::from_millis(200);

/// Maximum time to wait out a transient `ETXTBSY` when spawning a freshly
/// written executable while another thread forks in parallel (Linux).
const BUSY_SPAWN_GRACE: std::time::Duration = std::time::Duration::from_millis(500);

fn spawn_retrying_busy(
    command: &mut std::process::Command,
    deadline: std::time::Instant,
) -> Option<std::process::Child> {
    let retry_until = deadline.min(std::time::Instant::now() + BUSY_SPAWN_GRACE);
    loop {
        match command.spawn() {
            Ok(child) => return Some(child),
            Err(err)
                if err.kind() == std::io::ErrorKind::ExecutableFileBusy
                    && std::time::Instant::now() < retry_until =>
            {
                let remaining = retry_until.saturating_duration_since(std::time::Instant::now());
                std::thread::sleep(std::time::Duration::from_millis(5).min(remaining));
            }
            Err(_) => return None,
        }
    }
}

/// Run `command` with its stdout piped and return whether it succeeded and
/// what it printed; `None` when it can't start or outlives `timeout` (it is
/// killed then). Stdout is read on a thread of its own, so neither a full
/// pipe nor a background process that inherited it (an ssh-agent started by
/// a shell's rc file) can keep the caller waiting past the deadline.
pub fn output_within(
    command: &mut std::process::Command,
    timeout: std::time::Duration,
) -> Option<(bool, String)> {
    use std::io::Read as _;
    use std::sync::mpsc::{self, RecvTimeoutError};
    use std::time::Instant;

    let deadline = Instant::now() + timeout;
    let mut child = spawn_retrying_busy(command.stdout(std::process::Stdio::piped()), deadline)?;
    // A run killed at its deadline may leave processes it started; they end
    // with the app at the latest (Windows; elsewhere a no-op).
    crate::job::contain(&child);
    let mut stdout = child.stdout.take()?;
    let (tx, rx) = mpsc::channel::<Vec<u8>>();
    std::thread::spawn(move || {
        let mut buf = [0u8; 8192];
        while let Ok(n) = stdout.read(&mut buf) {
            if n == 0 || tx.send(buf[..n].to_vec()).is_err() {
                break;
            }
        }
    });
    let mut out = Vec::new();
    let mut exited: Option<(std::process::ExitStatus, Instant)> = None;
    loop {
        match rx.recv_timeout(std::time::Duration::from_millis(20)) {
            Ok(chunk) => out.extend_from_slice(&chunk),
            // Stdout closed: everything it printed is in.
            Err(RecvTimeoutError::Disconnected) if exited.is_some() => break,
            Err(_) => {}
        }
        if exited.is_none()
            && let Ok(Some(status)) = child.try_wait()
        {
            exited = Some((status, Instant::now()));
        }
        match exited {
            Some((_, at)) if at.elapsed() >= DRAIN_GRACE => break,
            None if Instant::now() >= deadline => {
                // A child leading its own process group (the login shell)
                // takes what it started with it, or one that inherited stdout
                // would outlive the run.
                #[cfg(unix)]
                // SAFETY: plain syscall on a pid we own; for a child that
                // isn't a group leader there is no such group and it fails
                // harmlessly (ESRCH).
                unsafe {
                    libc::killpg(child.id() as libc::pid_t, libc::SIGKILL);
                }
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
            _ => {}
        }
    }
    // Late chunks that arrived in the same instant.
    while let Ok(chunk) = rx.try_recv() {
        out.extend_from_slice(&chunk);
    }
    let (status, _) = exited?;
    Some((status.success(), String::from_utf8_lossy(&out).into_owned()))
}

static EXTRA_PATH: Mutex<Vec<PathBuf>> = Mutex::new(Vec::new());

/// The login PATH merged ahead of the inherited one: computed on first use
/// (from the last launch's login PATH when [`set_login_path_file`] kept one)
/// and again after `forget_cached`.
static BASE_PATH: Mutex<BasePath> = Mutex::new(BasePath::new());

static LOGIN_PATH_FILE: Mutex<Option<PathBuf>> = Mutex::new(None);

/// Where the last login PATH read is kept between launches (a file in the
/// app's data folder), or `None` to keep nothing. With one saved for the
/// same shell, a run's first use takes it and reads the login PATH again in
/// the background, so the first session starts without waiting for the
/// login shell; later ones get what that read found. Set before first use.
pub fn set_login_path_file(file: Option<PathBuf>) {
    *LOGIN_PATH_FILE.lock().unwrap_or_else(|e| e.into_inner()) = file;
}

struct BasePath {
    /// The merged PATH; `None` before first use and after `forget_cached`.
    value: Option<OsString>,
    /// Bumped by `forget_cached`: a background read started before it is
    /// stale and is dropped.
    generation: u64,
    /// The saved login PATH was offered already: only a run's first use
    /// takes it, and none after `forget_cached`, which wants a fresh read.
    offered: bool,
    /// `value` is still the saved login PATH: the background read hasn't
    /// answered yet, or the login shell read failed, so a program missing
    /// from it may be in a fresh one.
    provisional: bool,
    /// When the last login shell read failed: a miss reads it again only
    /// [`FAILED_READ_RETRY`] later, so a shell that always fails or hangs
    /// doesn't cost every lookup a run of up to [`LOGIN_PATH_TIMEOUT`].
    failed_at: Option<std::time::Instant>,
    /// Searched in place of a login PATH that couldn't be read
    /// ([`set_path_fallback`]).
    fallback: Option<OsString>,
    /// `value` searches `fallback` in place of an unread login PATH.
    on_fallback: bool,
}

/// How long after a failed login shell read a miss, or an agent about to
/// start ([`retry_failed_login_path`]), reads it again.
pub const FAILED_READ_RETRY: Duration = Duration::from_secs(30);

impl BasePath {
    const fn new() -> Self {
        Self {
            value: None,
            generation: 0,
            offered: false,
            provisional: false,
            failed_at: None,
            fallback: None,
            on_fallback: false,
        }
    }

    fn forget(&mut self) {
        self.value = None;
        self.generation += 1;
        self.offered = true;
        self.provisional = false;
        self.failed_at = None;
        self.on_fallback = false;
    }
}

fn base_path() -> OsString {
    if let Some(value) = &BASE_PATH.lock().unwrap_or_else(|e| e.into_inner()).value {
        return value.clone();
    }
    let file = LOGIN_PATH_FILE
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone();
    resolve_base(&BASE_PATH, file, login_source(), login_path)
}

/// `state`'s PATH, or one computed now from the login PATH `login` reads
/// from `source`. The run's first use takes the one saved in `file` for the
/// same `source`, if any, and reads it again on a thread of its own: a read
/// that succeeds replaces it in `state` and in `file`; one that fails or
/// times out leaves both. Otherwise it reads now and saves what it found
/// (`state`'s fallback in its place when the read fails), holding `state`
/// so concurrent callers share one run.
fn resolve_base(
    state: &'static Mutex<BasePath>,
    file: Option<PathBuf>,
    source: String,
    login: fn(&str) -> Option<OsString>,
) -> OsString {
    let mut base = state.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(value) = &base.value {
        return value.clone();
    }
    let first = !std::mem::replace(&mut base.offered, true);
    if first
        && let Some(file) = file.clone()
        && let Some(saved) = saved_login_path(&file, &source)
    {
        let value = merge_login(Some(saved.clone()));
        base.value = Some(value.clone());
        base.provisional = true;
        let generation = base.generation;
        std::thread::spawn(move || {
            let fresh = login(&source);
            let mut base = state.lock().unwrap_or_else(|e| e.into_inner());
            if base.generation != generation {
                return;
            }
            let Some(fresh) = fresh else {
                // Still the saved PATH, read again only after the delay.
                base.failed_at = Some(std::time::Instant::now());
                return;
            };
            if fresh != saved {
                save_login_path(&file, &source, &fresh);
            }
            base.value = Some(merge_login(Some(fresh)));
            base.provisional = false;
        });
        return value;
    }
    let fresh = login(&source);
    if let (Some(file), Some(fresh)) = (&file, &fresh) {
        save_login_path(file, &source, fresh);
    }
    // A read that failed or timed out (a busy machine right after login)
    // isn't the answer for the whole run: the next miss reads it again.
    base.provisional = fresh.is_none();
    base.failed_at = fresh.is_none().then(std::time::Instant::now);
    base.on_fallback = fresh.is_none() && base.fallback.is_some();
    let value = merge_login(fresh.or_else(|| base.fallback.clone()));
    base.value = Some(value.clone());
    value
}

/// `state`'s PATH without its fallback: while that stands in for a login
/// PATH that couldn't be read (or the PATH was forgotten meanwhile), the
/// inherited one alone, as when there is no fallback.
fn unaided_base(state: &Mutex<BasePath>) -> OsString {
    let base = state.lock().unwrap_or_else(|e| e.into_inner());
    match &base.value {
        Some(value) if !base.on_fallback => value.clone(),
        _ => merge_login(None),
    }
}

/// The run started on the saved login PATH and the fresh read hasn't
/// answered, or the login shell read failed (again only
/// `retry_after` a failure): read the login shell now (a
/// program wasn't found, and an install since the last launch may have
/// added its folder) and keep what it found. Whether the PATH may have
/// changed; `false` once it is a fresh read.
fn confirm_base(
    state: &'static Mutex<BasePath>,
    file: Option<PathBuf>,
    source: String,
    login: fn(&str) -> Option<OsString>,
    retry_after: Duration,
) -> bool {
    let mut base = state.lock().unwrap_or_else(|e| e.into_inner());
    if !base.provisional
        || base
            .failed_at
            .is_some_and(|failed| failed.elapsed() < retry_after)
    {
        return false;
    }
    // The background read, still running, is dropped: this one answers.
    base.generation += 1;
    let Some(fresh) = login(&source) else {
        // Still unconfirmed: a later miss tries again.
        base.failed_at = Some(std::time::Instant::now());
        return false;
    };
    base.provisional = false;
    base.failed_at = None;
    base.on_fallback = false;
    if let Some(file) = &file {
        save_login_path(file, &source, &fresh);
    }
    base.value = Some(merge_login(Some(fresh)));
    true
}

/// `find` on the search PATH; when it finds nothing on a saved login PATH
/// not yet confirmed, once more on a fresh read of it.
fn find_on_path<T>(find: impl Fn(&OsString) -> Option<T>) -> Option<T> {
    find_on_path_in(search_path, find)
}

/// [`find_on_path`] on the PATH `path` gives.
fn find_on_path_in<T>(
    path: impl Fn() -> OsString,
    find: impl Fn(&OsString) -> Option<T>,
) -> Option<T> {
    retry_when_changed(path, || confirm_login_path(FAILED_READ_RETRY), find)
}

/// [`confirm_base`] for this process's PATH.
fn confirm_login_path(retry_after: Duration) {
    let file = LOGIN_PATH_FILE
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone();
    confirm_base(&BASE_PATH, file, login_source(), login_path, retry_after);
}

/// Read the login PATH again if its last read failed at least `retry_after`
/// ([`FAILED_READ_RETRY`]) ago, waiting for it (up to [`LOGIN_PATH_TIMEOUT`]).
/// For a host about to start an agent, which keeps the PATH it starts with:
/// a self-contained `gentle-shell` is found without the PATH, so no lookup
/// would miss and read it again (#1424).
pub fn retry_failed_login_path(retry_after: Duration) {
    let failed = BASE_PATH
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .failed_at
        .is_some();
    // A saved PATH whose first background read still runs is no failure.
    if failed {
        confirm_login_path(retry_after);
    }
}

/// `find` on `path()`; after a miss, `confirm` (which may read the login
/// PATH again), then `find` once more if the PATH changed since the miss:
/// by that read, or by the background one answering in between, which
/// leaves `confirm` nothing to do.
fn retry_when_changed<T>(
    path: impl Fn() -> OsString,
    confirm: impl FnOnce(),
    find: impl Fn(&OsString) -> Option<T>,
) -> Option<T> {
    let missed = path();
    find(&missed).or_else(|| {
        confirm();
        let now = path();
        (now != missed).then(|| find(&now)).flatten()
    })
}

/// The login PATH kept in `file`, when it was read from `source`.
fn saved_login_path(file: &Path, source: &str) -> Option<OsString> {
    let text = std::fs::read_to_string(file).ok()?;
    let saved: serde_json::Value = serde_json::from_str(&text).ok()?;
    if saved["source"].as_str()? != source {
        return None;
    }
    saved["path"]
        .as_str()
        .filter(|path| !path.is_empty())
        .map(OsString::from)
}

/// Keep `login`, read from `source`, in `file` for the next launch: written
/// beside it and renamed over it, so an interrupted write leaves the old one.
fn save_login_path(file: &Path, source: &str, login: &OsStr) {
    let Some(path) = login.to_str() else {
        return;
    };
    let text = serde_json::json!({ "source": source, "path": path }).to_string();
    let mut tmp = file.as_os_str().to_owned();
    tmp.push(".tmp");
    let written = file
        .parent()
        .map_or(Ok(()), std::fs::create_dir_all)
        .and_then(|()| std::fs::write(&tmp, text))
        .and_then(|()| std::fs::rename(&tmp, file));
    if let Err(error) = written {
        let _ = std::fs::remove_file(&tmp);
        eprintln!(
            "Could not save the login PATH to {}: {error}",
            file.display()
        );
    }
}

/// `login` (the login PATH, if read), then the inherited PATH, then the
/// `go install` folder and `~/.local/bin`, each directory once.
fn merge_login(login: Option<OsString>) -> OsString {
    let current = std::env::var_os("PATH").unwrap_or_default();
    // Last, filling a gap only: where `go install` puts programs (gentle-ai,
    // Engram), missing from the PATH when Go's installer didn't add it.
    let go = go_bin_dir(
        std::env::var_os("GOBIN"),
        std::env::var_os("GOPATH"),
        &crate::home::home_dir(),
    );
    let dirs = login
        .iter()
        .flat_map(std::env::split_paths)
        .chain(std::env::split_paths(&current))
        .chain(go.is_dir().then_some(go));
    let path = merge_dirs(dirs)
        .or_else(|| merge_dirs(std::env::split_paths(&current)))
        .unwrap_or_default();
    let path = or_system_dirs(path);
    // Where the installers of Claude and Antigravity put them, also when no
    // shell has it on its PATH. The folder can come later, and never stands
    // for the system's.
    let local = crate::home::home_dir().join(".local").join("bin");
    merge_dirs(std::env::split_paths(&path).chain([local])).unwrap_or(path)
}

/// `path`, or the system's folders when it is empty: on Unix an empty PATH is
/// the folder a program runs in. On Windows it is just empty.
fn or_system_dirs(path: OsString) -> OsString {
    if cfg!(unix) && path.is_empty() {
        return "/usr/bin:/bin".into();
    }
    path
}

/// Where `go install` puts programs (`go help environment`): `GOBIN`, else
/// the first `GOPATH` entry's `bin`, else `~/go/bin` (`%USERPROFILE%\go\bin`).
fn go_bin_dir(gobin: Option<OsString>, gopath: Option<OsString>, home: &Path) -> PathBuf {
    if let Some(gobin) = gobin.filter(|dir| !dir.is_empty()) {
        return PathBuf::from(gobin);
    }
    gopath
        .as_deref()
        .and_then(|gopath| std::env::split_paths(gopath).find(|dir| !dir.as_os_str().is_empty()))
        .unwrap_or_else(|| home.join("go"))
        .join("bin")
}

/// `dirs` in order, each once, as one PATH value. Only absolute ones (`~` is
/// the home): a relative or empty entry is searched in the folder a program
/// runs in, the project, whose files must never pass for `gentle-shell`,
/// `node` or a tool (#1509).
fn merge_dirs(dirs: impl IntoIterator<Item = PathBuf>) -> Option<OsString> {
    let mut unique: Vec<PathBuf> = Vec::new();
    for dir in dirs {
        let dir = match dir.strip_prefix("~") {
            Ok(rest) => crate::home::home_dir().join(rest),
            Err(_) => dir,
        };
        if !dir.is_absolute() {
            continue;
        }
        if !unique.contains(&dir) {
            unique.push(dir);
        }
    }
    std::env::join_paths(unique).ok()
}

/// Take the relative and empty entries out of this process's own PATH, as
/// [`merge_dirs`] does: programs started by their name (`git` in a project's
/// folder) are searched on it, and children that get no other inherit it.
///
/// # Safety
/// As [`std::env::set_var`]: call it first in `main`, before any thread.
pub unsafe fn drop_relative_path_entries() {
    let Some(path) = std::env::var_os("PATH") else {
        return;
    };
    if std::env::split_paths(&path).all(|dir| dir.is_absolute()) {
        return;
    }
    let path = or_system_dirs(merge_dirs(std::env::split_paths(&path)).unwrap_or_default());
    // SAFETY: the caller's.
    unsafe { std::env::set_var("PATH", path) };
}

fn search_path() -> OsString {
    let extra = EXTRA_PATH.lock().unwrap_or_else(|e| e.into_inner()).clone();
    search_path_with(&extra)
}

/// The login PATH with `extra` first.
fn search_path_with(extra: &[PathBuf]) -> OsString {
    with_extra(extra, base_path())
}

/// `base` with `extra` first.
fn with_extra(extra: &[PathBuf], base: OsString) -> OsString {
    if extra.is_empty() {
        return base;
    }
    merge_dirs(extra.iter().cloned().chain(std::env::split_paths(&base))).unwrap_or(base)
}

/// What the login PATH is read from: the user's shell (`$SHELL`, else
/// [`account_shell`], else `/bin/sh`), or on Windows the registry. A saved
/// login PATH counts only for the same one.
fn login_source() -> String {
    #[cfg(windows)]
    return "registry".into();
    #[cfg(not(windows))]
    std::env::var("SHELL")
        .ok()
        .or_else(|| {
            let shell = account_shell().filter(|shell| gives_login_path(shell))?;
            shell.into_os_string().into_string().ok()
        })
        .unwrap_or_else(|| "/bin/sh".into())
}

/// Whether `shell` can be asked its login PATH as [`login_shell_path`] does:
/// csh and tcsh take `-l` only alone, and Nushell doesn't expand `"$PATH"`.
#[cfg(unix)]
fn gives_login_path(shell: &Path) -> bool {
    !shell
        .file_name()
        .is_some_and(|name| name == "csh" || name == "tcsh" || name == "nu")
}

/// The shell the password database gives this account, for a process started
/// without `$SHELL` (a container, a service). `None` when it is no shell to
/// log in with ([`is_login_shell`]).
#[cfg(unix)]
pub fn account_shell() -> Option<PathBuf> {
    use std::os::unix::ffi::OsStrExt as _;

    // SAFETY: the reentrant lookup writes into this buffer; pw_shell, on a
    // successful lookup, is a NUL-terminated pointer valid within the buffer.
    let shell = unsafe {
        let mut entry = std::mem::MaybeUninit::<libc::passwd>::uninit();
        let mut buf = [0u8; 16 * 1024];
        let mut found = std::ptr::null_mut();
        if libc::getpwuid_r(
            libc::geteuid(),
            entry.as_mut_ptr(),
            buf.as_mut_ptr().cast(),
            buf.len(),
            &mut found,
        ) != 0
            || found.is_null()
            || (*found).pw_shell.is_null()
        {
            return None;
        }
        let shell = std::ffi::CStr::from_ptr((*found).pw_shell);
        PathBuf::from(std::ffi::OsStr::from_bytes(shell.to_bytes()))
    };
    is_login_shell(&shell).then_some(shell)
}

/// Whether `shell` is an absolute path to a program that can run and isn't
/// one that refuses logins, as service accounts have (`nologin`, `false`).
#[cfg(unix)]
fn is_login_shell(shell: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt as _;

    shell.is_absolute()
        && std::fs::metadata(shell)
            .is_ok_and(|found| found.is_file() && found.permissions().mode() & 0o111 != 0)
        && !shell
            .file_name()
            .is_some_and(|name| name == "nologin" || name == "false")
}

/// Longest a login PATH read (the login shell, or each `reg query`) may run.
const LOGIN_PATH_TIMEOUT: Duration = Duration::from_secs(5);

/// The last login PATH read, for the app's diagnostics.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PathProbe {
    pub started: std::time::Instant,
    pub took: Duration,
    /// It gave a PATH; otherwise the inherited one is used for the run.
    pub found: bool,
    /// It ran into [`LOGIN_PATH_TIMEOUT`] without a PATH.
    pub timed_out: bool,
}

static PATH_PROBE: Mutex<Option<PathProbe>> = Mutex::new(None);

/// How the last login PATH read went; `None` before the first one.
pub fn path_probe() -> Option<PathProbe> {
    *PATH_PROBE.lock().unwrap_or_else(|e| e.into_inner())
}

/// The PATH a session started now would get, which the inherited one may
/// lack: on Unix the login shell's (a GUI launch inherits a minimal PATH);
/// on Windows the one saved in the registry (an install since this app,
/// or what launched it, started).
fn login_path(source: &str) -> Option<OsString> {
    let started = std::time::Instant::now();
    let path = if cfg!(windows) {
        registry_path()
    } else {
        login_shell_path(source)
    };
    let took = started.elapsed();
    *PATH_PROBE.lock().unwrap_or_else(|e| e.into_inner()) = Some(PathProbe {
        started,
        took,
        found: path.is_some(),
        timed_out: path.is_none() && took >= LOGIN_PATH_TIMEOUT,
    });
    path
}

fn login_shell_path(shell: &str) -> Option<OsString> {
    const START: &str = "__GENTLE_PATH_START__";
    const END: &str = "__GENTLE_PATH_END__";
    // Interactive login so rc files that set up nvm/fnm/mise run; markers fence
    // the value from anything those files print.
    let mut command = crate::command(shell);
    command
        .args([
            "-l",
            "-i",
            "-c",
            &format!("printf '{START}%s{END}' \"$PATH\""),
        ])
        .stdin(Stdio::null())
        .stderr(Stdio::null());
    // Its own session, so a run past the deadline is killed with what its rc
    // files started (`output_within` kills the group the session leads).
    // Not just its own process group: an interactive zsh in a background
    // group of the terminal the app was started from waits to take that
    // terminal and never answers; with no controlling terminal it can't.
    #[cfg(unix)]
    // SAFETY: `setsid` is async-signal-safe, the only kind of call allowed
    // between fork and exec.
    unsafe {
        std::os::unix::process::CommandExt::pre_exec(&mut command, || {
            if libc::setsid() == -1 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        });
    }
    let (_, out) = output_within(&mut command, LOGIN_PATH_TIMEOUT)?;
    let start = out.find(START)? + START.len();
    let end = out[start..].find(END)? + start;
    Some(OsString::from(&out[start..end]))
}

/// Windows builds a new process's PATH from the machine's `Path`, then the
/// user's, as saved in the registry with their `%VARIABLES%` expanded. Read
/// with `reg query` (always in `System32`), each within 5 s.
fn registry_path() -> Option<OsString> {
    const KEYS: [&str; 2] = [
        r"HKLM\SYSTEM\CurrentControlSet\Control\Session Manager\Environment",
        r"HKCU\Environment",
    ];
    let reg = std::env::var_os("SystemRoot").map_or_else(
        || PathBuf::from("reg.exe"),
        |root| PathBuf::from(root).join("System32").join("reg.exe"),
    );
    let entries: Vec<String> = KEYS
        .iter()
        .filter_map(|key| {
            let mut command = crate::command(&reg);
            command
                .args(["query", key, "/v", "Path"])
                .stdin(Stdio::null())
                .stderr(Stdio::null());
            let (ok, out) = output_within(&mut command, LOGIN_PATH_TIMEOUT)?;
            if !ok {
                return None;
            }
            let value = reg_value(&out, "Path")?;
            Some(expand_vars(&value, |name| std::env::var(name).ok()))
        })
        .filter(|value| !value.is_empty())
        .collect();
    (!entries.is_empty()).then(|| OsString::from(entries.join(";")))
}

/// `name`'s string data in `reg query` output, whose value lines read
/// `    <name>    REG_SZ|REG_EXPAND_SZ    <data>`.
fn reg_value(out: &str, name: &str) -> Option<String> {
    out.lines().find_map(|line| {
        let (key, rest) = line.trim_start().split_once("    ")?;
        if !key.eq_ignore_ascii_case(name) {
            return None;
        }
        let rest = rest.trim_start();
        let (kind, data) = rest.split_once("    ").unwrap_or((rest.trim_end(), ""));
        matches!(kind, "REG_SZ" | "REG_EXPAND_SZ").then(|| data.trim_end().to_string())
    })
}

/// `%NAME%` replaced by `lookup(NAME)`; an unknown one stays as written,
/// as Windows' `ExpandEnvironmentStrings` leaves it.
fn expand_vars(text: &str, lookup: impl Fn(&str) -> Option<String>) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(start) = rest.find('%') {
        out.push_str(&rest[..start]);
        let after = &rest[start + 1..];
        let Some(end) = after.find('%') else {
            out.push('%');
            rest = after;
            continue;
        };
        let name = &after[..end];
        match lookup(name).filter(|_| !name.is_empty()) {
            Some(value) => out.push_str(&value),
            None => {
                out.push('%');
                out.push_str(name);
                out.push('%');
            }
        }
        rest = &after[end + 1..];
    }
    out.push_str(rest);
    out
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::fs::File;
    use std::os::unix::fs::PermissionsExt as _;
    use std::time::{Duration, SystemTime};

    #[test]
    fn an_account_shell_is_absolute_runs_and_accepts_logins() {
        let dir = std::env::temp_dir().join(format!("pi-rpc-account-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        for name in ["fish", "nologin", "false"] {
            let file = dir.join(name);
            std::fs::write(&file, "").unwrap();
            std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        std::fs::write(dir.join("text"), "").unwrap();
        let accepted = |shell: PathBuf| is_login_shell(&shell);
        let found = [
            accepted(dir.join("fish")),
            accepted("fish".into()),
            accepted(dir.join("gone")),
            accepted(dir.join("text")),
            accepted(dir.clone()),
            accepted(dir.join("nologin")),
            accepted(dir.join("false")),
        ];
        std::fs::remove_dir_all(&dir).unwrap();
        assert_eq!(found, [true, false, false, false, false, false, false]);
    }

    #[test]
    fn csh_and_nushell_are_not_asked_their_login_path() {
        let asked = ["/bin/bash", "/bin/csh", "/bin/tcsh", "/usr/bin/nu"]
            .map(|shell| gives_login_path(shell.as_ref()));
        assert_eq!(asked, [true, false, false, false]);
    }

    /// In a copy of this program: the environment is shared by every test.
    #[test]
    fn without_shell_the_login_path_is_read_from_the_accounts() {
        const CHILD: &str = "PI_RPC_TEST_ACCOUNT_SHELL";
        if std::env::var_os(CHILD).is_some() {
            let account = account_shell()
                .filter(|shell| gives_login_path(shell))
                .unwrap_or_else(|| "/bin/sh".into());
            assert_eq!(PathBuf::from(login_source()), account);
            return;
        }
        let out = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "launch::tests::without_shell_the_login_path_is_read_from_the_accounts",
                "--nocapture",
            ])
            .env(CHILD, "1")
            .env_remove("SHELL")
            .output()
            .unwrap();
        let said = String::from_utf8_lossy(&out.stdout);
        assert!(
            out.status.success() && said.contains("1 passed"),
            "{said}{}",
            String::from_utf8_lossy(&out.stderr)
        );
    }

    #[test]
    fn launcher_args_keep_quoted_paths_with_spaces() {
        assert_eq!(split_args("--link"), ["--link"]);
        assert_eq!(split_args("  --home   /tmp/gs  "), ["--home", "/tmp/gs"]);
        // A Windows home with a space, backslashes kept as they are.
        assert_eq!(
            split_args(r#"--home "C:\Users\Ana Li\gs" --isolated"#),
            ["--home", r"C:\Users\Ana Li\gs", "--isolated"]
        );
        assert_eq!(split_args("--home='/a b'"), ["--home=/a b"]);
        assert_eq!(split_args(r#"--x """#), ["--x", ""]);
        assert!(split_args("   ").is_empty());
    }

    /// A backend's one-shot run keeps its PATH and the tab's variables but
    /// never the interactive host, which only an RPC host answers.
    #[test]
    fn print_runs_in_a_backend_without_the_interactive_host() {
        let launch = ["wsl.exe", "-d", "Ubuntu", "--cd", "/w", "--exec"].map(str::to_string);
        let spec = remote_backend(
            &launch,
            None,
            Some("/usr/bin"),
            &[("K".to_string(), "V".to_string())],
            |file| Some(file.display().to_string()),
        )
        .unwrap();
        let command = spec.print_command(["--print"]);
        let args: Vec<_> = command.get_args().map(|a| a.to_string_lossy()).collect();
        assert_eq!(
            args,
            [
                "-d",
                "Ubuntu",
                "--cd",
                "/w",
                "--exec",
                "env",
                "PATH=/usr/bin",
                "K=V",
                "gentle-shell",
                "--print"
            ]
        );
        assert!(
            spec.launcher_command(["--version"])
                .get_args()
                .any(|a| a == "GENTLE_SHELL_INTERACTIVE_HOST=1")
        );
    }

    /// The tab's variables (the design canvas's browser switch among them)
    /// reach Gentle Shell in a backend as `env` arguments before it starts.
    #[test]
    fn a_backend_rpc_launch_carries_the_tab_variables() {
        let launch = ["wsl.exe", "-d", "Ubuntu", "--exec"].map(str::to_string);
        let env = [("GENTLE_DESIGN_OPEN_BROWSER".to_string(), "0".to_string())];
        let spec = remote_backend(&launch, None, None, &env, |file| {
            Some(file.display().to_string())
        })
        .unwrap();
        let at = |arg: &str| spec.args.iter().position(|a| a == arg);
        let variable = at("GENTLE_DESIGN_OPEN_BROWSER=0").unwrap();
        assert!(at("env").unwrap() < variable);
        assert!(variable < at("gentle-shell").unwrap());
        assert_eq!(
            spec.args[at("gentle-shell").unwrap()..][..3],
            ["gentle-shell", "--mode", "rpc"]
        );
        // An npm launcher finds its own Node on the login PATH.
        assert_eq!(spec.launcher, Path::new("gentle-shell"));
        assert!(!spec.managed_by_gentle_ai());
        assert!(spec.bundled.is_none());
    }

    /// A shell rc file that starts a daemon (ssh-agent, keychain) leaves it
    /// holding stdout: the run still returns once the shell itself exits.
    #[cfg(unix)]
    #[test]
    fn output_within_returns_while_a_background_child_holds_stdout() {
        let started = std::time::Instant::now();
        let mut command = crate::command("/bin/sh");
        command.args(["-c", "printf ready; sleep 30 &"]);
        let out = output_within(&mut command, std::time::Duration::from_secs(10));
        assert_eq!(out, Some((true, "ready".to_string())));
        assert!(started.elapsed() < std::time::Duration::from_secs(5));
    }

    #[cfg(unix)]
    #[test]
    fn output_within_kills_a_run_past_its_deadline() {
        let started = std::time::Instant::now();
        let mut command = crate::command("/bin/sh");
        command.args(["-c", "sleep 30"]);
        let out = output_within(&mut command, std::time::Duration::from_millis(300));
        assert_eq!(out, None);
        assert!(started.elapsed() < std::time::Duration::from_secs(5));
    }

    /// A run killed at its deadline takes the processes it started with it
    /// when it leads its own process group (a login shell whose rc file
    /// started one that inherited stdout), so none is left holding the pipe.
    #[cfg(unix)]
    #[test]
    fn output_within_kills_the_process_group_of_a_run_past_its_deadline() {
        use std::os::unix::process::CommandExt as _;
        let dir = login_dir("killpg");
        let pid_file = dir.join("pid");
        let mut command = crate::command("/bin/sh");
        command
            .args(["-c", r#"sleep 30 & echo $! > "$1"; wait"#, "sh"])
            .arg(&pid_file)
            .process_group(0);
        let out = output_within(&mut command, Duration::from_millis(500));
        assert_eq!(out, None);
        let pid: libc::pid_t = std::fs::read_to_string(&pid_file)
            .unwrap()
            .trim()
            .parse()
            .unwrap();
        let deadline = std::time::Instant::now() + Duration::from_secs(3);
        // SAFETY: signal 0 only checks that `pid` exists; nothing is sent.
        while unsafe { libc::kill(pid, 0) } == 0 {
            assert!(
                std::time::Instant::now() < deadline,
                "the background child outlived the run"
            );
            std::thread::sleep(Duration::from_millis(20));
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn output_within_retries_when_executable_is_briefly_busy() {
        use std::io::Write as _;

        struct TempDir(PathBuf);
        impl Drop for TempDir {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }

        let dir = TempDir(login_dir("busy-exec"));
        let path = dir.0.join("probe");
        let mut writer = std::fs::File::create(&path).unwrap();
        writer.write_all(b"#!/bin/sh\nprintf ok\n").unwrap();
        writer.flush().unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();

        // Hold the write descriptor open briefly on another thread to
        // deterministically reproduce Linux's ETXTBSY race during parallel
        // fork/exec.
        let holder = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(50));
            drop(writer);
        });

        let mut command = crate::command(&path);
        let out = output_within(&mut command, Duration::from_secs(2));
        holder.join().unwrap();
        assert_eq!(out, Some((true, "ok".to_string())));

        // A permanent spawn error (missing executable) must not wait for the
        // busy-retry grace window.
        let missing = dir.0.join("missing-binary");
        let started = std::time::Instant::now();
        let mut command = crate::command(&missing);
        assert_eq!(output_within(&mut command, Duration::from_secs(2)), None);
        assert!(started.elapsed() < BUSY_SPAWN_GRACE);
    }

    /// A prewarm starts the backend as a tab would, but with no session and
    /// its input closed, so a Pi that has loaded ends by itself; one that
    /// doesn't is stopped at the deadline.
    #[cfg(unix)]
    #[test]
    fn a_prewarm_runs_the_backend_to_its_end_with_no_session_and_closed_input() {
        let dir = login_dir("prewarm");
        let log = dir.join("log");
        let spec = |script: &str| LaunchSpec {
            program: "/bin/sh".into(),
            args: vec![
                "-c".into(),
                script.into(),
                "sh".into(),
                log.to_string_lossy().into_owned(),
                "--mode".into(),
                "rpc".into(),
            ],
            cwd: dir.clone(),
            env: vec![("GENTLE_TEST_PREWARM".into(), "yes".into())],
            launcher: "/bin/sh".into(),
            bundled: None,
        };
        let backend = spec(
            r#"log=$1; shift; echo "$* $GENTLE_TEST_PREWARM" > "$log"
               if read -r line; then echo input >> "$log"; else echo closed >> "$log"; fi"#,
        );
        assert!(backend.prewarm(Duration::from_secs(10)));
        assert_eq!(
            std::fs::read_to_string(&log).unwrap(),
            "--mode rpc --no-session yes\nclosed\n"
        );

        let started = std::time::Instant::now();
        assert!(!spec("sleep 30").prewarm(Duration::from_millis(300)));
        assert!(started.elapsed() < Duration::from_secs(5));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn bundled_install_lives_in_gentle_shells_own_folder() {
        let home = Path::new("/home/me");
        assert_eq!(
            bundled_candidates(home, None, false),
            [PathBuf::from("/home/me/.gentle-shell/bin/gentle-shell")]
        );
        assert_eq!(
            unix_managed_candidates(home, &[]),
            [PathBuf::from(
                "/home/me/.local/share/gentle-shell/install/bin/gentle-shell"
            )]
        );
        // Registered Unix targets come in caller order, before the
        // conventional default, without duplicates.
        let registered = [
            PathBuf::from("/home/me/.local/share/gentle-shell/shell-5.2"),
            PathBuf::from("/home/me/.local/share/gentle-shell/install"),
            PathBuf::from("/home/me/.local/share/gentle-shell/shell-5.2"),
        ];
        assert_eq!(
            unix_managed_candidates(home, &registered),
            [
                PathBuf::from("/home/me/.local/share/gentle-shell/shell-5.2/bin/gentle-shell"),
                PathBuf::from("/home/me/.local/share/gentle-shell/install/bin/gentle-shell"),
            ]
        );
        // Windows: LOCALAPPDATA first, the fallback folder after it, then
        // gentle-ai's managed install.
        let local = Path::new("/home/me/AppData/Local");
        assert_eq!(
            bundled_candidates(home, Some(local), true),
            [
                local
                    .join("gentle-shell")
                    .join("bin")
                    .join("gentle-shell.cmd"),
                home.join(".gentle-shell-bundle")
                    .join("bin")
                    .join("gentle-shell.cmd"),
                local
                    .join("gentle-shell")
                    .join("install")
                    .join("bin")
                    .join("gentle-shell.cmd"),
            ]
        );
        assert_eq!(bundled_candidates(home, None, true).len(), 1);
    }

    fn set_mtime(path: &Path, secs: u64) {
        let file = File::options().write(true).open(path).unwrap();
        file.set_modified(SystemTime::UNIX_EPOCH + Duration::from_secs(secs))
            .unwrap();
    }

    #[test]
    fn extra_dirs_come_first_without_duplicates() {
        let base = OsString::from("/usr/bin:/opt/x/bin:/bin");
        let extra: Vec<PathBuf> = vec!["/opt/x/bin".into(), "/tc/node/bin".into()];
        let merged = merge_dirs(extra.into_iter().chain(std::env::split_paths(&base))).unwrap();
        assert_eq!(
            merged,
            OsString::from("/opt/x/bin:/tc/node/bin:/usr/bin:/bin")
        );
    }

    /// A folder of its own for one login PATH test.
    fn login_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("pi-rpc-login-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// A stand-in login shell running `body`; `$0.runs` counts its runs.
    fn fake_shell(dir: &Path, body: &str) -> String {
        let script = dir.join("shell");
        let count = r#"n=$(($(cat "$0.runs" 2>/dev/null || echo 0) + 1)); echo "$n" > "$0.runs""#;
        std::fs::write(&script, format!("#!/bin/sh\n{count}\n{body}\n")).unwrap();
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
        script.to_string_lossy().into_owned()
    }

    fn runs(shell: &str) -> usize {
        std::fs::read_to_string(format!("{shell}.runs"))
            .ok()
            .and_then(|n| n.trim().parse().ok())
            .unwrap_or(0)
    }

    fn first_dir(path: &OsStr) -> PathBuf {
        std::env::split_paths(path).next().unwrap()
    }

    /// Poll `done` for up to 15 s.
    fn wait_until(what: &str, mut done: impl FnMut() -> bool) {
        let deadline = std::time::Instant::now() + Duration::from_secs(15);
        while !done() {
            assert!(
                std::time::Instant::now() < deadline,
                "{what} never happened"
            );
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    /// A launch with a saved login PATH starts its first session on it
    /// without waiting for a slow login shell; the shell's answer, read in
    /// the background, is what later sessions get and what the next launch
    /// starts with.
    #[test]
    fn a_saved_login_path_is_used_without_waiting_for_the_shell() {
        static STATE: Mutex<BasePath> = Mutex::new(BasePath::new());
        let dir = login_dir("saved");
        let shell = fake_shell(
            &dir,
            "sleep 2; printf '__GENTLE_PATH_START__%s__GENTLE_PATH_END__' /fresh/bin",
        );
        let file = dir.join("login-path.json");
        save_login_path(&file, &shell, OsStr::new("/saved/bin"));
        let base = || resolve_base(&STATE, Some(file.clone()), shell.clone(), login_shell_path);

        let started = std::time::Instant::now();
        assert_eq!(first_dir(&base()), Path::new("/saved/bin"));
        assert!(started.elapsed() < Duration::from_secs(1), "it waited");

        wait_until("the background read", || {
            first_dir(&base()) == Path::new("/fresh/bin")
        });
        assert_eq!(runs(&shell), 1);
        assert_eq!(
            saved_login_path(&file, &shell),
            Some(OsString::from("/fresh/bin"))
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// A program missing from the saved login PATH (installed since the last
    /// launch, into a folder only the fresh PATH has) is looked for again on
    /// a fresh read right away, not after the background one; once the PATH
    /// is a fresh read, a miss is just a miss.
    #[test]
    fn a_miss_on_the_saved_login_path_reads_it_again_once() {
        static STATE: Mutex<BasePath> = Mutex::new(BasePath::new());
        let dir = login_dir("confirm");
        let shell = fake_shell(
            &dir,
            "sleep 1; printf '__GENTLE_PATH_START__%s__GENTLE_PATH_END__' /fresh/bin",
        );
        let file = dir.join("login-path.json");
        save_login_path(&file, &shell, OsStr::new("/saved/bin"));
        let base = || resolve_base(&STATE, Some(file.clone()), shell.clone(), login_shell_path);
        let confirm = || {
            confirm_base(
                &STATE,
                Some(file.clone()),
                shell.clone(),
                login_shell_path,
                FAILED_READ_RETRY,
            )
        };

        assert_eq!(first_dir(&base()), Path::new("/saved/bin"));
        assert!(confirm(), "the saved PATH was read again");
        assert_eq!(first_dir(&base()), Path::new("/fresh/bin"));
        assert_eq!(
            saved_login_path(&file, &shell),
            Some(OsString::from("/fresh/bin"))
        );
        assert!(!confirm(), "a fresh PATH isn't read again");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// The background read can answer between a miss on the saved login PATH
    /// and the fresh read the miss asks for, which then has nothing to do:
    /// the lookup still runs again on the PATH that changed. An unchanged
    /// PATH isn't searched twice.
    #[test]
    fn a_lookup_retries_on_a_path_refreshed_after_its_miss() {
        use std::cell::{Cell, RefCell};
        let path = RefCell::new(OsString::from("/saved/bin"));
        let looked = Cell::new(0);
        let found = retry_when_changed(
            || path.borrow().clone(),
            || {},
            |dirs| {
                looked.set(looked.get() + 1);
                if dirs == "/fresh/bin" {
                    return Some("gentle-shell");
                }
                // The background read answers right after this miss.
                *path.borrow_mut() = OsString::from("/fresh/bin");
                None
            },
        );
        assert_eq!(found, Some("gentle-shell"));
        assert_eq!(looked.get(), 2);

        looked.set(0);
        let missing = retry_when_changed(
            || OsString::from("/fresh/bin"),
            || {},
            |_| {
                looked.set(looked.get() + 1);
                None::<&str>
            },
        );
        assert_eq!(missing, None);
        assert_eq!(looked.get(), 1, "an unchanged PATH is searched once");
    }

    /// The first launch (or one with a login PATH saved for another shell)
    /// reads the login shell before answering, and keeps what it read.
    #[test]
    fn without_a_saved_login_path_the_shell_is_read_first_and_kept() {
        static STATE: Mutex<BasePath> = Mutex::new(BasePath::new());
        let dir = login_dir("unsaved");
        let shell = fake_shell(
            &dir,
            "printf '__GENTLE_PATH_START__%s__GENTLE_PATH_END__' /fresh/bin",
        );
        let file = dir.join("login-path.json");
        save_login_path(&file, "/bin/other-shell", OsStr::new("/other/bin"));

        let path = resolve_base(&STATE, Some(file.clone()), shell.clone(), login_shell_path);
        assert_eq!(first_dir(&path), Path::new("/fresh/bin"));
        assert_eq!(
            saved_login_path(&file, &shell),
            Some(OsString::from("/fresh/bin"))
        );
        assert_eq!(saved_login_path(&file, "/bin/other-shell"), None);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// A login shell that fails (or times out) never replaces a saved
    /// login PATH, in this run or for the next one; with none saved, the
    /// inherited PATH is used and nothing is kept.
    #[test]
    fn a_failed_login_shell_keeps_the_saved_path() {
        static SAVED: Mutex<BasePath> = Mutex::new(BasePath::new());
        static UNSAVED: Mutex<BasePath> = Mutex::new(BasePath::new());
        let dir = login_dir("failed");
        let shell = fake_shell(&dir, "exit 1");
        let file = dir.join("login-path.json");
        save_login_path(&file, &shell, OsStr::new("/saved/bin"));
        let base = || resolve_base(&SAVED, Some(file.clone()), shell.clone(), login_shell_path);

        assert_eq!(first_dir(&base()), Path::new("/saved/bin"));
        wait_until("the background read", || runs(&shell) == 1);
        // Past the run's drain grace: the read has come back empty.
        std::thread::sleep(DRAIN_GRACE * 3);
        assert_eq!(first_dir(&base()), Path::new("/saved/bin"));
        assert_eq!(
            saved_login_path(&file, &shell),
            Some(OsString::from("/saved/bin"))
        );

        let none = dir.join("none.json");
        let path = resolve_base(
            &UNSAVED,
            Some(none.clone()),
            shell.clone(),
            login_shell_path,
        );
        assert_eq!(path, merge_login(None));
        assert!(!none.exists());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// A background read of the login shell that fails (or times out) on a
    /// saved login PATH delays the next read like any failed one: a miss
    /// right after it doesn't run the shell, one past [`FAILED_READ_RETRY`]
    /// does.
    #[test]
    fn a_failed_background_read_delays_the_next_one() {
        static STATE: Mutex<BasePath> = Mutex::new(BasePath::new());
        let dir = login_dir("failed-background");
        let shell = fake_shell(&dir, "exit 1");
        let file = dir.join("login-path.json");
        save_login_path(&file, &shell, OsStr::new("/saved/bin"));
        let base = || resolve_base(&STATE, Some(file.clone()), shell.clone(), login_shell_path);
        let confirm = || {
            confirm_base(
                &STATE,
                Some(file.clone()),
                shell.clone(),
                login_shell_path,
                FAILED_READ_RETRY,
            )
        };

        assert_eq!(first_dir(&base()), Path::new("/saved/bin"));
        wait_until("the background read", || runs(&shell) == 1);
        // Past the run's drain grace: the read has come back empty.
        std::thread::sleep(DRAIN_GRACE * 3);
        assert!(!confirm());
        assert_eq!(runs(&shell), 1, "not again right after the failure");
        {
            let mut base = STATE.lock().unwrap();
            // `None` (a clock younger than the delay) counts as past it too.
            base.failed_at = base
                .failed_at
                .and_then(|at| at.checked_sub(FAILED_READ_RETRY));
        }
        assert!(!confirm());
        assert_eq!(runs(&shell), 2, "read again after the delay");
        assert_eq!(first_dir(&base()), Path::new("/saved/bin"));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// A login shell read that fails or times out with no saved login PATH
    /// (a busy machine right after login, #1440) is not the answer for the
    /// rest of the run: a miss (Try again) past [`FAILED_READ_RETRY`] reads
    /// the shell again and keeps what it finds. A shell that keeps failing
    /// is read again at most once per [`FAILED_READ_RETRY`], never on a hit.
    #[test]
    fn a_failed_login_shell_is_read_again_on_the_next_miss() {
        static STATE: Mutex<BasePath> = Mutex::new(BasePath::new());
        let dir = login_dir("retry");
        // The first run fails, as one timing out does; later ones answer.
        let shell = fake_shell(
            &dir,
            r#"[ "$n" = 1 ] && exit 1; printf '__GENTLE_PATH_START__%s__GENTLE_PATH_END__' /fresh/bin"#,
        );
        let file = dir.join("login-path.json");
        let base = || resolve_base(&STATE, Some(file.clone()), shell.clone(), login_shell_path);
        let confirm = || {
            confirm_base(
                &STATE,
                Some(file.clone()),
                shell.clone(),
                login_shell_path,
                FAILED_READ_RETRY,
            )
        };

        // Past the retry delay, without waiting for it.
        let age = |state: &Mutex<BasePath>| {
            let mut base = state.lock().unwrap();
            // `None` (a clock younger than the delay) counts as past it too.
            base.failed_at = base
                .failed_at
                .and_then(|at| at.checked_sub(FAILED_READ_RETRY));
        };
        assert_eq!(base(), merge_login(None));
        assert_eq!(runs(&shell), 1);
        assert!(!confirm(), "not again right away");
        assert_eq!(runs(&shell), 1);
        age(&STATE);
        assert!(confirm(), "the failed read was tried again");
        assert_eq!(first_dir(&base()), Path::new("/fresh/bin"));
        assert_eq!(runs(&shell), 2);
        assert_eq!(
            saved_login_path(&file, &shell),
            Some(OsString::from("/fresh/bin"))
        );
        assert!(!confirm(), "a fresh PATH isn't read again");
        assert_eq!(runs(&shell), 2);

        static FAILING: Mutex<BasePath> = Mutex::new(BasePath::new());
        let broken_dir = login_dir("retry-broken");
        let broken = fake_shell(&broken_dir, "exit 1");
        let base = || resolve_base(&FAILING, None, broken.clone(), login_shell_path);
        let confirm = || {
            confirm_base(
                &FAILING,
                None,
                broken.clone(),
                login_shell_path,
                FAILED_READ_RETRY,
            )
        };
        assert_eq!(base(), merge_login(None));
        assert_eq!(base(), merge_login(None));
        assert_eq!(runs(&broken), 1, "a hit doesn't read the shell");
        age(&FAILING);
        assert!(!confirm());
        assert!(!confirm());
        assert_eq!(runs(&broken), 2, "a burst of misses reads it once");
        age(&FAILING);
        assert!(!confirm());
        assert_eq!(runs(&broken), 3, "and again after the delay");
        std::fs::remove_dir_all(&dir).unwrap();
        std::fs::remove_dir_all(&broken_dir).unwrap();
    }

    /// `forget_cached` lifts the retry delay of a failed read: the next use
    /// reads the login shell at once, not [`FAILED_READ_RETRY`] later.
    #[test]
    fn forgetting_lifts_the_failed_read_delay() {
        static STATE: Mutex<BasePath> = Mutex::new(BasePath::new());
        let dir = login_dir("forget-failed");
        let shell = fake_shell(
            &dir,
            r#"[ "$n" = 1 ] && exit 1; printf '__GENTLE_PATH_START__%s__GENTLE_PATH_END__' /fresh/bin"#,
        );
        let base = || resolve_base(&STATE, None, shell.clone(), login_shell_path);
        assert_eq!(base(), merge_login(None));
        STATE.lock().unwrap().forget();
        assert_eq!(first_dir(&base()), Path::new("/fresh/bin"));
        assert_eq!(runs(&shell), 2);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// The fallback PATH (the one `gentle-shell-server install` kept, #1440)
    /// stands in for a login shell that can't be read, and only then: once a
    /// read answers, a folder the login shell no longer has is searched no
    /// more. Never by an unaided lookup (the Tailscale CLI that names a
    /// tailnet caller), which searches the inherited PATH alone meanwhile.
    #[test]
    fn the_fallback_path_stands_in_only_for_an_unread_login_shell() {
        static STATE: Mutex<BasePath> = Mutex::new(BasePath::new());
        let dir = login_dir("fallback");
        let captured = dir.join("captured");
        std::fs::create_dir_all(&captured).unwrap();
        // Not `tailscale`, which may be on this machine's own PATH.
        let tailscale = captured.join("gentle-fallback-tailscale");
        std::fs::write(&tailscale, "#!/bin/sh\n").unwrap();
        std::fs::set_permissions(&tailscale, std::fs::Permissions::from_mode(0o755)).unwrap();
        STATE.lock().unwrap().fallback = Some(captured.clone().into_os_string());
        // The first run fails, as one timing out after a reboot does.
        let shell = fake_shell(
            &dir,
            r#"[ "$n" = 1 ] && exit 1; printf '__GENTLE_PATH_START__%s__GENTLE_PATH_END__' /fresh/bin"#,
        );
        let base = || resolve_base(&STATE, None, shell.clone(), login_shell_path);
        let find =
            |path: &OsString| which::which_in("gentle-fallback-tailscale", Some(path), &dir).ok();

        assert_eq!(
            first_dir(&base()),
            captured,
            "the fallback finds the launcher"
        );
        assert_eq!(find(&base()), Some(tailscale.clone()));
        assert_eq!(unaided_base(&STATE), merge_login(None));
        assert_eq!(find(&unaided_base(&STATE)), None, "never the verifier");

        {
            let mut base = STATE.lock().unwrap();
            // `None` (a clock younger than the delay) counts as past it too.
            base.failed_at = base
                .failed_at
                .and_then(|at| at.checked_sub(FAILED_READ_RETRY));
        }
        assert!(confirm_base(
            &STATE,
            None,
            shell.clone(),
            login_shell_path,
            FAILED_READ_RETRY
        ));
        assert_eq!(base(), merge_login(Some(OsString::from("/fresh/bin"))));
        assert_eq!(find(&base()), None, "withdrawn once the shell answers");
        assert_eq!(unaided_base(&STATE), base());

        // `forget_cached` keeps it for the next failed read.
        STATE.lock().unwrap().forget();
        assert_eq!(
            STATE.lock().unwrap().fallback,
            Some(captured.clone().into_os_string())
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// After `forget_cached` (something was installed) the login PATH is
    /// read again before answering, and a background read started before
    /// it doesn't overwrite that newer answer when it lands.
    #[test]
    fn forgetting_reads_the_login_shell_again_and_drops_an_older_read() {
        static STATE: Mutex<BasePath> = Mutex::new(BasePath::new());
        let dir = login_dir("forget");
        // Each run answers with its own number; the first sleeps longest.
        let shell = fake_shell(
            &dir,
            r#"sleep $((3 - n)); printf '__GENTLE_PATH_START__%s__GENTLE_PATH_END__' "/run$n/bin""#,
        );
        let file = dir.join("login-path.json");
        save_login_path(&file, &shell, OsStr::new("/saved/bin"));
        let base = || resolve_base(&STATE, Some(file.clone()), shell.clone(), login_shell_path);

        assert_eq!(first_dir(&base()), Path::new("/saved/bin"));
        wait_until("the background read to start", || runs(&shell) == 1);
        STATE.lock().unwrap().forget();
        assert_eq!(first_dir(&base()), Path::new("/run2/bin"));
        // Past the first run's end: its answer was dropped.
        std::thread::sleep(Duration::from_secs(2));
        assert_eq!(first_dir(&base()), Path::new("/run2/bin"));
        assert_eq!(
            saved_login_path(&file, &shell),
            Some(OsString::from("/run2/bin"))
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// `go install github.com/…/gentle-ai` puts it in `~/go/bin` unless
    /// `GOBIN` or `GOPATH` say otherwise; that folder ends the search PATH.
    #[test]
    fn programs_installed_with_go_are_found() {
        let home = std::env::temp_dir().join(format!("pi-rpc-go-{}", std::process::id()));
        let bin = home.join("go").join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        let gentle_ai = bin.join("gentle-ai");
        std::fs::write(&gentle_ai, "#!/bin/sh\n").unwrap();
        std::fs::set_permissions(&gentle_ai, std::fs::Permissions::from_mode(0o755)).unwrap();

        let go = go_bin_dir(None, None, &home);
        assert_eq!(go, bin);
        let inherited = OsString::from("/usr/bin:/bin");
        let path = merge_dirs(std::env::split_paths(&inherited).chain([go])).unwrap();
        assert_eq!(
            which::which_in("gentle-ai", Some(&path), &home).unwrap(),
            gentle_ai
        );

        assert_eq!(
            go_bin_dir(Some("/opt/gobin".into()), Some("/gp".into()), &home),
            PathBuf::from("/opt/gobin")
        );
        assert_eq!(
            go_bin_dir(Some("".into()), Some("/gp1:/gp2".into()), &home),
            PathBuf::from("/gp1/bin")
        );
        std::fs::remove_dir_all(&home).unwrap();
    }

    #[test]
    fn version_is_cached_until_the_launcher_changes() {
        let _cache_lock = VERSION_CACHE_TEST_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let dir = std::env::temp_dir().join(format!("pi-rpc-version-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let runs = dir.join("runs");
        let program = dir.join("gentle-shell");
        std::fs::write(
            &program,
            format!(
                "#!/bin/sh\necho x >> '{}'\necho 'gentle-shell 1.2.3'\necho 'home isolated /h'\n",
                runs.display()
            ),
        )
        .unwrap();
        std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).unwrap();
        set_mtime(&program, 3_000_000);
        let spec = LaunchSpec {
            program: program.clone(),
            args: Vec::new(),
            cwd: dir.clone(),
            env: Vec::new(),
            launcher: program.clone(),
            bundled: None,
        };
        let run_count = || std::fs::read_to_string(&runs).map_or(0, |s| s.lines().count());

        assert_eq!(backend_version(&spec).as_deref(), Some("1.2.3"));
        assert_eq!(
            version_output(&spec).as_deref(),
            Some("gentle-shell 1.2.3\nhome isolated /h\n")
        );
        assert_eq!(run_count(), 1);

        // An upgrade rewrites the launcher.
        set_mtime(&program, 3_000_001);
        assert_eq!(backend_version(&spec).as_deref(), Some("1.2.3"));
        assert_eq!(run_count(), 2);

        forget_versions();
        assert_eq!(backend_version(&spec).as_deref(), Some("1.2.3"));
        assert_eq!(run_count(), 3);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}

/// gentle-ai's managed Windows install, as its installer lays it out
/// (`internal/shellinstaller`), in a temporary folder on any OS.
#[cfg(test)]
mod managed_tests {
    use super::*;

    struct Layout {
        dir: PathBuf,
        root: PathBuf,
        shim: PathBuf,
    }

    impl Drop for Layout {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    fn layout(name: &str) -> Layout {
        let dir =
            std::env::temp_dir().join(format!("pi-rpc-managed-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let root = dir.join("gentle-shell").join("install");
        let write = |path: PathBuf, text: &str| {
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        };
        for file in [
            "supervisor.exe",
            "manifest.json",
            "main.json",
            "selection.json",
            "runtime/node/node.exe",
            "prefix/node_modules/gentle-pi/bin/gentle-shell.mjs",
            "prefix/node_modules/gentle-pi/package.json",
        ] {
            write(root.join(file), "");
        }
        // gentle-ai `userWindowsBinding` and `userWindowsLauncherShim`.
        let binding = root.join("bin").join("gentle-shell.cmd");
        write(
            binding.clone(),
            &format!(
                "@echo off\r\n\"{}\" shell launch \"{}\" gentle-shell %*\r\n",
                root.join("supervisor.exe").display(),
                root.display()
            ),
        );
        let shim = dir
            .join("Microsoft")
            .join("WindowsApps")
            .join("gentle-shell.cmd");
        write(
            shim.clone(),
            &format!("@echo off\r\ncall \"{}\" %*\r\n", binding.display()),
        );
        Layout { dir, root, shim }
    }

    fn env_of<'a>(spec: &'a LaunchSpec, key: &str) -> Option<&'a OsStr> {
        spec.env
            .iter()
            .find(|(k, _)| k == key)
            .map(|(_, value)| value.as_os_str())
    }

    #[test]
    fn the_managed_install_runs_its_own_node_in_its_own_homes() {
        let layout = layout("launch");
        let root = &layout.root;
        // Joined part by part: the arguments are strings, compared with the
        // platform's own separators.
        let cli = [
            "prefix",
            "node_modules",
            "gentle-pi",
            "bin",
            "gentle-shell.mjs",
        ]
        .iter()
        .fold(root.clone(), |path, part| path.join(part));
        // Absolute on Windows too, where `/usr/bin` is not.
        let system = std::env::temp_dir();
        let inherited = std::env::join_paths([&system]).unwrap();
        // Found on the PATH (the WindowsApps shim) or in its own folder (the
        // command binding): the same launch.
        for launcher in [
            layout.shim.clone(),
            root.join("bin").join("gentle-shell.cmd"),
        ] {
            let spec = launch_spec(launcher, root, inherited.clone(), None, &[]);
            assert_eq!(spec.program, root.join("runtime/node/node.exe"));
            assert_eq!(spec.args, [&*cli.to_string_lossy(), "--mode", "rpc"]);
            assert_eq!(spec.launcher, root.join("bin").join("gentle-shell.cmd"));
            assert!(spec.managed_by_gentle_ai());
            assert_eq!(
                spec.bundled.as_ref().map(|b| b.package.clone()),
                Some(root.join("prefix/node_modules/gentle-pi"))
            );
            assert_eq!(
                env_of(&spec, "GENTLE_SHELL_INTERACTIVE_HOST"),
                Some(OsStr::new("1"))
            );
            // Where Pi and Gentle Shell keep their state is where the app
            // reads it.
            let homes = managed_install(&spec.launcher).unwrap().homes();
            assert_eq!(homes.agent, root.join("agent"));
            assert_eq!(homes.config, root.join("config"));
            for key in ["GENTLE_SHELL_HOME", "PI_CODING_AGENT_DIR"] {
                assert_eq!(env_of(&spec, key), Some(homes.agent.as_os_str()));
            }
            assert_eq!(
                env_of(&spec, "GENTLE_PI_CONFIG_HOME"),
                Some(homes.config.as_os_str())
            );
            assert_eq!(
                env_of(&spec, "GENTLE_SHELL_CONFIG"),
                Some(root.join("config").join("gentle-shell.json").as_os_str())
            );
            assert_eq!(env_of(&spec, "HOME"), Some(root.join("home").as_os_str()));
            // Its runtime first, then the app's PATH.
            let path: Vec<PathBuf> =
                std::env::split_paths(env_of(&spec, "PATH").unwrap()).collect();
            assert_eq!(path.first(), Some(&root.join("runtime").join("node")));
            assert_eq!(path.last(), Some(&system));
            // Launcher subcommands reach the launcher, not Pi.
            let version = spec.launcher_command(["--version"]);
            assert_eq!(version.get_program(), spec.program.as_os_str());
            let args: Vec<&OsStr> = version.get_args().collect();
            assert_eq!(args, [cli.as_os_str(), OsStr::new("--version")]);
        }
    }

    #[test]
    fn host_extensions_follow_the_system_prompt() {
        let layout = layout("extensions");
        let prompt = layout.dir.join("agent-instructions.md");
        let extension = layout.dir.join("gentle-ui.ts");
        let spec = launch_spec(
            layout.shim.clone(),
            &layout.root,
            OsString::new(),
            Some(&prompt),
            std::slice::from_ref(&extension),
        );
        assert_eq!(
            spec.args[1..],
            [
                "--mode".to_string(),
                "rpc".to_string(),
                "--append-system-prompt".to_string(),
                prompt.to_string_lossy().into_owned(),
                "--extension".to_string(),
                extension.to_string_lossy().into_owned(),
            ]
        );
    }

    #[test]
    fn only_a_complete_managed_install_is_recognized() {
        let layout = layout("partial");
        assert!(managed_install(&layout.shim).is_some());
        std::fs::remove_file(layout.root.join("supervisor.exe")).unwrap();
        assert!(managed_install(&layout.shim).is_none());
        // An npm or self-contained launcher is not one.
        let npm = layout.dir.join("npm-gentle-shell");
        std::fs::write(&npm, "#!/usr/bin/env node\n").unwrap();
        assert!(managed_install(&npm).is_none());
        let spec = launch_spec(npm.clone(), &layout.dir, OsString::new(), None, &[]);
        assert_eq!(spec.program, npm);
        assert!(!spec.managed_by_gentle_ai());
        // Another product of the supervisor is not Gentle Shell.
        assert_eq!(
            supervisor_root(r#""C:\i\supervisor.exe" shell launch "C:\i" pi %*"#),
            None
        );
        assert_eq!(
            supervisor_root(r#""C:\i\supervisor.exe" shell launch "C:\i" gentle-shell %*"#),
            Some(PathBuf::from(r"C:\i"))
        );
    }

    /// A managed install with a file gone (#662: its supervisor refuses every
    /// launch) is named as such, with what is gone, not as an unknown launcher.
    #[test]
    fn a_broken_managed_install_names_the_files_it_lacks() {
        let layout = layout("missing");
        let binding = layout.root.join("bin").join("gentle-shell.cmd");
        assert_eq!(missing_managed_files(&layout.shim), None);
        let node = layout.root.join("runtime/node/node.exe");
        std::fs::remove_file(&node).unwrap();
        for launcher in [&layout.shim, &binding] {
            assert_eq!(missing_managed_files(launcher), Some(vec![node.clone()]));
        }
        let npm = layout.dir.join("npm-gentle-shell");
        std::fs::write(&npm, "#!/usr/bin/env node\n").unwrap();
        assert_eq!(missing_managed_files(&npm), None);
    }

    fn unix_layout(name: &str) -> Layout {
        let base = dunce::canonicalize(std::env::temp_dir()).unwrap();
        let dir = base.join(format!("pi-rpc-managed-unix-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let root = dir
            .join(".local")
            .join("share")
            .join("gentle-shell")
            .join("install");
        let write = |path: PathBuf, text: &str| {
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        };
        for file in [
            "supervisor",
            "runtime/node/bin/node",
            "prefix/lib/node_modules/gentle-pi/bin/gentle-shell.mjs",
            "prefix/lib/node_modules/gentle-pi/package.json",
        ] {
            write(root.join(file), "");
        }
        let manifest = serde_json::json!({
            "Schema": "gentle-shell-user-install/v1",
            "Destination": root.to_string_lossy(),
            "Prefix": root.join("prefix").to_string_lossy(),
            "Agent": root.join("agent").to_string_lossy(),
            "Mode": "separate",
        });
        write(root.join("installation.json"), &manifest.to_string());
        // gentle-ai `userBinding` (internal/shellinstaller/user_install.go).
        let escaped = root.to_string_lossy().replace('\'', "'\\''");
        let binding = root.join("bin").join("gentle-shell");
        write(
            binding.clone(),
            &format!(
                "#!/bin/sh\nif test \"${{1-}}\" = install; then shift; exec '{escaped}/supervisor' shell install \"$@\"; fi\nexec '{escaped}/supervisor' shell launch '{escaped}' \"$@\"\n"
            ),
        );
        let shim = dir.join(".local").join("bin").join("gentle-shell");
        std::fs::create_dir_all(shim.parent().unwrap()).unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(&binding, &shim).unwrap();
        #[cfg(not(unix))]
        std::fs::copy(&binding, &shim).unwrap();
        Layout { dir, root, shim }
    }

    /// Installed while the app runs, with no launcher config file before or
    /// after: the homes are the new install's at once (#1509).
    #[test]
    #[cfg(unix)]
    fn an_install_that_appears_moves_the_homes_at_once() {
        const CHILD: &str = "PI_RPC_TEST_HOMES_DIR";
        let homes = crate::home::this_computer_homes;
        if let Some(dir) = std::env::var_os(CHILD).map(PathBuf::from) {
            let own = dir.join(".gentle-shell");
            assert_eq!(homes().config, own.join("gentle-ai"));

            let root = dir.join(".local/share/gentle-shell/install");
            std::fs::rename(dir.join("later"), &root).unwrap();
            assert_eq!(homes().agent, root.join("agent"), "gentle-ai's");

            std::fs::create_dir_all(own.join("bin")).unwrap();
            std::fs::write(own.join("bin/gentle-shell"), "").unwrap();
            assert_eq!(homes().agent, own.join("agent"), "self-contained");
            std::fs::remove_dir_all(&root).unwrap();
            assert_eq!(homes().config, own.join("config/gentle-ai"));

            std::fs::remove_dir_all(own.join("bin")).unwrap();
            assert_eq!(homes().config, own.join("gentle-ai"), "removed");
            return;
        }
        let layout = unix_layout("memo");
        std::fs::rename(&layout.root, layout.dir.join("later")).unwrap();
        let out = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "launch::managed_tests::an_install_that_appears_moves_the_homes_at_once",
                "--nocapture",
            ])
            .env(CHILD, &layout.dir)
            .env("HOME", &layout.dir)
            .env("SHELL", "/bin/false")
            .env("PATH", layout.dir.join("nothing"))
            .env_remove("GENTLE_SHELL_ARGS")
            .env_remove("GENTLE_SHELL_BIN")
            .env_remove("GENTLE_SHELL_CONFIG")
            .env_remove("GENTLE_SHELL_HOME")
            .env_remove("GENTLE_PI_CONFIG_HOME")
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
    }

    #[test]
    fn the_unix_managed_install_runs_its_own_node_in_its_own_homes() {
        let layout = unix_layout("launch");
        let root = &layout.root;
        let cli = [
            "prefix",
            "lib",
            "node_modules",
            "gentle-pi",
            "bin",
            "gentle-shell.mjs",
        ]
        .iter()
        .fold(root.clone(), |path, part| path.join(part));
        // Absolute on Windows too, where `/usr/bin` is not.
        let system = std::env::temp_dir();
        let inherited = std::env::join_paths([&system]).unwrap();
        for launcher in [layout.shim.clone(), root.join("bin").join("gentle-shell")] {
            let spec = launch_spec(launcher, root, inherited.clone(), None, &[]);
            assert_eq!(spec.program, root.join("runtime/node/bin/node"));
            assert_eq!(spec.args, [&*cli.to_string_lossy(), "--mode", "rpc"]);
            assert_eq!(spec.launcher, root.join("bin").join("gentle-shell"));
            assert!(spec.managed_by_gentle_ai());
            assert_eq!(
                spec.bundled.as_ref().map(|b| b.package.clone()),
                Some(root.join("prefix/lib/node_modules/gentle-pi"))
            );
            assert_eq!(
                env_of(&spec, "GENTLE_SHELL_INTERACTIVE_HOST"),
                Some(OsStr::new("1"))
            );
            let homes = managed_install(&spec.launcher).unwrap().homes();
            assert_eq!(homes.agent, root.join("agent"));
            assert_eq!(homes.config, root.join("config"));
            for key in [
                "GENTLE_SHELL_HOME",
                "PI_CODING_AGENT_DIR",
                "GENTLE_PI_AGENT_HOME",
            ] {
                assert_eq!(env_of(&spec, key), Some(homes.agent.as_os_str()));
            }
            for key in ["GENTLE_PI_CONFIG_HOME", "XDG_CONFIG_HOME"] {
                assert_eq!(env_of(&spec, key), Some(homes.config.as_os_str()));
            }
            assert_eq!(
                env_of(&spec, "GENTLE_SHELL_CONFIG"),
                Some(root.join("config").join("gentle-shell.json").as_os_str())
            );
            assert_eq!(env_of(&spec, "HOME"), Some(root.join("home").as_os_str()));
            assert_eq!(env_of(&spec, "TMPDIR"), Some(root.join("tmp").as_os_str()));
            assert_eq!(
                env_of(&spec, "XDG_STATE_HOME"),
                Some(root.join("state").as_os_str())
            );
            for key in ["NPM_CONFIG_PREFIX", "npm_config_prefix"] {
                assert_eq!(env_of(&spec, key), Some(root.join("prefix").as_os_str()));
            }
            for key in ["NPM_CONFIG_IGNORE_SCRIPTS", "npm_config_ignore_scripts"] {
                assert_eq!(env_of(&spec, key), Some(OsStr::new("true")));
            }
            let path: Vec<PathBuf> =
                std::env::split_paths(env_of(&spec, "PATH").unwrap()).collect();
            assert_eq!(
                path.first(),
                Some(&root.join("runtime").join("node").join("bin"))
            );
            assert_eq!(path.last(), Some(&system));
            let version = spec.launcher_command(["--version"]);
            assert_eq!(version.get_program(), spec.program.as_os_str());
            let args: Vec<&OsStr> = version.get_args().collect();
            assert_eq!(args, [cli.as_os_str(), OsStr::new("--version")]);
        }
    }

    #[test]
    fn only_a_complete_unix_managed_install_is_recognized() {
        let layout = unix_layout("partial");
        assert!(managed_install(&layout.shim).is_some());

        // All three canonical gentle-ai modes are accepted.
        let manifest_path = layout.root.join("installation.json");
        let original = std::fs::read_to_string(&manifest_path).unwrap();
        let root_str = layout.root.to_string_lossy().into_owned();
        for mode in ["separate", "shared", "agent"] {
            let valid = serde_json::json!({
                "Schema": "gentle-shell-user-install/v1",
                "Destination": &root_str,
                "Mode": mode,
            });
            std::fs::write(&manifest_path, valid.to_string()).unwrap();
            assert!(managed_install(&layout.shim).is_some(), "mode={mode}");
        }

        // Corrupt, wrong-schema, missing/invalid mode, mismatched/unclean
        // destination, oversized (> 4096 B), PNPM, or relative-path manifests
        // are each rejected on their own.
        let oversized = serde_json::json!({
            "Schema": "gentle-shell-user-install/v1",
            "Destination": &root_str,
            "Mode": "separate",
            "pad": "x".repeat(4096),
        })
        .to_string();
        assert!(oversized.len() > 4096);
        for (label, bad) in [
            ("not json", "not json".to_string()),
            (
                "wrong schema",
                serde_json::json!({
                    "Schema": "other/v1",
                    "Destination": &root_str,
                    "Mode": "separate",
                })
                .to_string(),
            ),
            (
                "missing mode",
                serde_json::json!({
                    "Schema": "gentle-shell-user-install/v1",
                    "Destination": &root_str,
                })
                .to_string(),
            ),
            (
                "invalid mode",
                serde_json::json!({
                    "Schema": "gentle-shell-user-install/v1",
                    "Destination": &root_str,
                    "Mode": "custom",
                })
                .to_string(),
            ),
            (
                "missing destination",
                serde_json::json!({
                    "Schema": "gentle-shell-user-install/v1",
                    "Mode": "separate",
                })
                .to_string(),
            ),
            (
                "moved destination",
                serde_json::json!({
                    "Schema": "gentle-shell-user-install/v1",
                    "Destination": layout.dir.join("moved-install").to_string_lossy(),
                    "Mode": "separate",
                })
                .to_string(),
            ),
            (
                "unclean destination",
                serde_json::json!({
                    "Schema": "gentle-shell-user-install/v1",
                    "Destination": format!("{root_str}/"),
                    "Mode": "separate",
                })
                .to_string(),
            ),
            ("oversized manifest", oversized),
            (
                "pnpm manifest",
                serde_json::json!({
                    "Schema": "gentle-shell-user-install/v1",
                    "Destination": &root_str,
                    "Mode": "separate",
                    "pnpm": {},
                })
                .to_string(),
            ),
            (
                "relative prefix",
                serde_json::json!({
                    "Schema": "gentle-shell-user-install/v1",
                    "Destination": &root_str,
                    "Mode": "separate",
                    "Prefix": "relative/prefix",
                })
                .to_string(),
            ),
            (
                "relative agent",
                serde_json::json!({
                    "Schema": "gentle-shell-user-install/v1",
                    "Destination": &root_str,
                    "Mode": "separate",
                    "Agent": "relative/agent",
                })
                .to_string(),
            ),
        ] {
            std::fs::write(&manifest_path, bad).unwrap();
            assert!(managed_install(&layout.shim).is_none(), "{label}");
        }
        std::fs::write(&manifest_path, original).unwrap();
        assert!(managed_install(&layout.shim).is_some());

        std::fs::remove_file(&manifest_path).unwrap();
        assert!(managed_install(&layout.shim).is_none());
        // Broken managed install stays protected from npm fallback overwrites.
        let spec = launch_spec(
            layout.shim.clone(),
            &layout.root,
            OsString::new(),
            None,
            &[],
        );
        assert!(spec.bundled.is_none());
        assert!(spec.requires_installer_repair());

        // Single-quoted root with an escaped apostrophe parses cleanly (on Unix
        // where `/home/...` is an absolute path).
        if cfg!(unix) {
            assert_eq!(
                supervisor_root(
                    "#!/bin/sh\nif test \"${1-}\" = install; then shift; exec '/home/o'\\''connor/install/supervisor' shell install \"$@\"; fi\nexec '/home/o'\\''connor/install/supervisor' shell launch '/home/o'\\''connor/install' \"$@\"\n"
                ),
                Some(PathBuf::from("/home/o'connor/install"))
            );
        }
        // `bin/pi` (no `shell install` dispatch), relative paths, explicit `pi`,
        // and unsupported `launch-pnpm` bindings are rejected.
        for rejected in [
            "#!/bin/sh\nexec '/tmp/i/supervisor' shell launch '/tmp/i' \"$@\"\n",
            "#!/bin/sh\nif test \"${1-}\" = install; then shift; exec 'rel/supervisor' shell install \"$@\"; fi\nexec 'rel/supervisor' shell launch 'rel' \"$@\"\n",
            "#!/bin/sh\nexec '/tmp/i/supervisor' shell launch '/tmp/i' pi \"$@\"\n",
            "#!/bin/sh\nexec '/tmp/i/supervisor' shell launch-pnpm '/tmp/i' 'gentle-shell' \"$@\"\n",
        ] {
            assert_eq!(supervisor_root(rejected), None, "{rejected}");
        }
    }

    /// A distro's managed install as the app sees it from any computer
    /// (Windows' included): only what the distro answers, nothing read here.
    #[test]
    fn a_backends_managed_install_starts_its_own_node_with_the_distros_paths() {
        const ROOT: &str = "/home/ana/.local/share/gentle-shell/install";
        let launcher = "/home/ana/.local/bin/gentle-shell";
        let answer = |script: &str, args: &[&str]| {
            assert!(!script.contains("/home/ana"), "{script}");
            assert!(args.iter().all(|arg| !arg.contains('\\')), "{args:?}");
            Some(match args {
                [only] if *only == launcher => format!(
                    "#!/bin/sh\nif test \"${{1-}}\" = install; then shift; exec '{ROOT}/supervisor' shell install \"$@\"; fi\nexec '{ROOT}/supervisor' shell launch '{ROOT}' \"$@\"\n"
                ),
                [only] if *only == ROOT => format!(
                    r#"{ROOT}
{{"Schema":"gentle-shell-user-install/v1","Destination":"{ROOT}","Mode":"shared","Agent":"/home/ana/.pi/agent"}}"#
                ),
                files => {
                    assert_eq!(
                        files,
                        [
                            format!("{ROOT}/supervisor"),
                            format!("{ROOT}/installation.json"),
                            format!("{ROOT}/runtime/node/bin/node"),
                            format!(
                                "{ROOT}/prefix/lib/node_modules/gentle-pi/bin/gentle-shell.mjs"
                            ),
                        ]
                    );
                    String::new()
                }
            })
        };
        let managed = ManagedInstall::in_backend(launcher, answer).expect("recognized");
        assert_eq!(managed.agent_there(), "/home/ana/.pi/agent");
        assert_eq!(managed.config_there(), format!("{ROOT}/config"));
        assert_eq!(
            managed.config_file_there(),
            format!("{ROOT}/config/gentle-shell.json")
        );

        let path = managed.path_there("/usr/local/bin:/usr/bin");
        assert_eq!(
            path,
            format!("{ROOT}/runtime/node/bin:{ROOT}/runtime/codegraph/bin:/usr/local/bin:/usr/bin")
        );
        let launch = ["wsl.exe", "-d", "Ubuntu", "--exec"].map(str::to_string);
        let tab = [("GENTLE_DESIGN_OPEN_BROWSER".to_string(), "0".to_string())];
        let spec = |path| remote_backend(&launch, Some(&managed), path, &tab, |_| None).unwrap();
        let with_path = spec(Some(path.as_str()));
        assert_eq!(with_path.program, Path::new("wsl.exe"));
        assert!(with_path.env.is_empty());
        let node = with_path
            .args
            .iter()
            .position(|arg| *arg == format!("{ROOT}/runtime/node/bin/node"))
            .expect("the install's own node");
        assert_eq!(
            with_path.args[node + 1..],
            [
                format!("{ROOT}/prefix/lib/node_modules/gentle-pi/bin/gentle-shell.mjs"),
                "--mode".to_string(),
                "rpc".to_string(),
            ]
        );
        assert_eq!(with_path.args[..4], ["-d", "Ubuntu", "--exec", "env"]);
        let variables = &with_path.args[4..node];
        for expected in [
            "GENTLE_SHELL_INTERACTIVE_HOST=1".to_string(),
            "GENTLE_DESIGN_OPEN_BROWSER=0".to_string(),
            format!("PATH={path}"),
            format!("HOME={ROOT}/home"),
            format!("TMPDIR={ROOT}/tmp"),
            format!("XDG_STATE_HOME={ROOT}/state"),
            format!("GENTLE_PI_CONFIG_HOME={ROOT}/config"),
            format!("GENTLE_SHELL_CONFIG={ROOT}/config/gentle-shell.json"),
            "GENTLE_SHELL_HOME=/home/ana/.pi/agent".to_string(),
            "PI_CODING_AGENT_DIR=/home/ana/.pi/agent".to_string(),
            format!("NPM_CONFIG_PREFIX={ROOT}/prefix"),
        ] {
            assert!(variables.contains(&expected), "{expected}: {variables:?}");
        }
        assert!(with_path.args.iter().all(|arg| !arg.contains('\\')));
        // Without a known login PATH the system's stays.
        assert!(!spec(None).args.iter().any(|arg| arg.starts_with("PATH=")));

        assert_eq!(
            with_path.launcher.to_string_lossy(),
            format!("{ROOT}/bin/gentle-shell")
        );
        assert!(with_path.managed_by_gentle_ai());
        assert!(with_path.requires_installer_repair());
        // Its package is in the distro: nothing here reads it, not even where
        // this computer has a folder by that name.
        assert_eq!(crate::gentle_pi_root(&with_path), None);
        assert!(crate::pi_package(&with_path).is_err());
    }

    /// The real probe, run by a real `sh`: what it recognizes starts, and the
    /// launcher itself answers `--version`, again after an update there.
    #[cfg(unix)]
    #[test]
    fn a_backends_launcher_is_probed_and_answers_its_version() {
        let layout = unix_layout("backend");
        let probes = std::cell::Cell::new(0);
        let recognize = |launcher: &Path| {
            probes.set(0);
            ManagedInstall::in_backend(launcher.to_str().unwrap(), |script, args| {
                probes.set(probes.get() + 1);
                let mut sh = command("/bin/sh");
                sh.args(["-c", script, "sh"])
                    .args(args)
                    .stderr(Stdio::null());
                output_within(&mut sh, Duration::from_secs(10))
                    .filter(|(ok, _)| *ok)
                    .map(|(_, out)| out)
            })
        };
        // The supervisor would pass `--version` on to Pi; its own Node, given
        // the launcher's script, answers with that package's version.
        // `sh` stands in for that Node, and a script it reads for the CLI.
        let node = layout.root.join("runtime/node/bin/node");
        std::fs::remove_file(&node).unwrap();
        std::os::unix::fs::symlink("/bin/sh", &node).unwrap();
        let cli = layout
            .root
            .join("prefix/lib/node_modules/gentle-pi/bin/gentle-shell.mjs");
        let install = |version: &str| {
            let script = format!("[ \"$1\" = --version ] && echo 'gentle-shell {version}'\n");
            std::fs::write(&cli, script).unwrap();
        };
        install("5.0.0");

        let managed = recognize(&layout.shim).expect("recognized");
        assert_eq!(probes.get(), 3);
        assert_eq!(managed, managed_install(&layout.shim).unwrap());
        let launch = ["/bin/sh", "-c", r#"exec "$@""#, "sh"].map(str::to_string);
        let path = managed.path_there("/usr/bin:/bin");
        let spec = remote_backend(&launch, Some(&managed), Some(&path), &[], |_| None).unwrap();
        assert_eq!(crate::backend_version(&spec).as_deref(), Some("5.0.0"));
        install("5.1.0");
        assert_eq!(crate::backend_version(&spec).as_deref(), Some("5.1.0"));

        // An npm launcher costs one probe and is not one.
        let npm = layout.dir.join("npm-gentle-shell");
        std::fs::write(&npm, "#!/usr/bin/env node\n").unwrap();
        assert_eq!(recognize(&npm), None);
        assert_eq!(probes.get(), 1);
        // The manifest is held to the same rules as here, and every file a
        // launch needs must be there.
        let manifest = layout.root.join("installation.json");
        let original = std::fs::read_to_string(&manifest).unwrap();
        for bad in [
            original.replace("/install\"", "/moved\""),
            format!("{original}{}", " ".repeat(4096)),
        ] {
            std::fs::write(&manifest, bad).unwrap();
            assert_eq!(recognize(&layout.shim), None);
        }
        std::fs::write(&manifest, &original).unwrap();
        assert!(recognize(&layout.shim).is_some());
        std::fs::remove_file(&cli).unwrap();
        assert_eq!(recognize(&layout.shim), None);
    }

    #[test]
    fn unix_managed_install_honors_manifest_prefix_and_agent_paths() {
        let layout = unix_layout("custom-paths");
        let custom_prefix = layout.dir.join("shared-prefix");
        let custom_agent = layout.dir.join("shared-agent");
        let custom_cli = custom_prefix
            .join("lib")
            .join("node_modules")
            .join("gentle-pi")
            .join("bin")
            .join("gentle-shell.mjs");
        std::fs::create_dir_all(custom_cli.parent().unwrap()).unwrap();
        std::fs::write(&custom_cli, "").unwrap();
        let manifest = serde_json::json!({
            "Schema": "gentle-shell-user-install/v1",
            "Destination": layout.root.to_string_lossy(),
            "Prefix": custom_prefix.to_string_lossy(),
            "Agent": custom_agent.to_string_lossy(),
            "Mode": "shared",
        });
        std::fs::write(layout.root.join("installation.json"), manifest.to_string()).unwrap();

        let spec = launch_spec(
            layout.shim.clone(),
            &layout.root,
            OsString::new(),
            None,
            &[],
        );
        assert!(spec.managed_by_gentle_ai());
        assert_eq!(spec.args[0], custom_cli.to_string_lossy());
        assert_eq!(
            spec.bundled.as_ref().map(|b| b.package.clone()),
            Some(custom_prefix.join("lib/node_modules/gentle-pi"))
        );
        assert_eq!(
            env_of(&spec, "GENTLE_SHELL_HOME"),
            Some(custom_agent.as_os_str())
        );
        assert_eq!(
            env_of(&spec, "PI_CODING_AGENT_DIR"),
            Some(custom_agent.as_os_str())
        );
        for key in ["NPM_CONFIG_PREFIX", "npm_config_prefix"] {
            assert_eq!(env_of(&spec, key), Some(custom_prefix.as_os_str()));
        }
        for key in ["NPM_CONFIG_IGNORE_SCRIPTS", "npm_config_ignore_scripts"] {
            assert_eq!(env_of(&spec, key), Some(OsStr::new("true")));
        }
        assert_eq!(
            managed_install(&layout.shim).unwrap().homes().agent,
            custom_agent
        );
    }

    #[test]
    fn private_hierarchy_path_matches_gentle_ai_rules() {
        for valid in [
            "/",
            "/home/me/.local/share/gentle-shell/shell-5.2",
            "/tmp/.hidden/..name",
        ] {
            assert!(private_hierarchy_path(valid), "expected valid: {valid}");
        }
        for invalid in [
            "",
            "relative/shell-5.2",
            "/home/me/",
            "/home//me",
            "//home/me",
            "/home/./me",
            "/home/../me",
            "/home/me\\sub",
            "/home/me\nnext",
            "/home/me\0",
            "/home/me\x7f",
        ] {
            assert!(
                !private_hierarchy_path(invalid),
                "expected invalid: {invalid:?}"
            );
        }
    }

    #[cfg(unix)]
    #[test]
    fn unix_bundled_candidates_discover_registered_renamed_targets() {
        use std::os::unix::fs::PermissionsExt as _;

        let base = dunce::canonicalize(std::env::temp_dir()).unwrap();
        let dir = base.join(format!("pi-rpc-managed-registry-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let guard = Layout {
            dir: dir.clone(),
            root: dir.clone(),
            shim: dir.clone(),
        };
        let registry = guard.dir.join(".gentle-ai").join("shell-installs.json");
        std::fs::create_dir_all(registry.parent().unwrap()).unwrap();

        let make_dir = |path: &Path, mode: u32| {
            std::fs::create_dir_all(path).unwrap();
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).unwrap();
        };

        let older = guard.dir.join(".local/share/gentle-shell/shell-5.1");
        let newer = guard.dir.join(".local/share/gentle-shell/shell-5.2");
        let backup = guard
            .dir
            .join(".local/share/gentle-shell/shell-5.2.replaced-1");
        let default_root = guard.dir.join(".local/share/gentle-shell/install");
        let group_writable = guard.dir.join(".local/share/gentle-shell/group-writable");
        let world_writable = guard.dir.join(".local/share/gentle-shell/world-writable");
        let file_target = guard.dir.join(".local/share/gentle-shell/regular-file");
        let missing_target = guard.dir.join(".local/share/gentle-shell/missing");
        let symlink_target = guard.dir.join(".local/share/gentle-shell/symlink-target");
        let symlink_parent = guard.dir.join(".local/share/gentle-shell/symlink-parent");
        let real_parent = guard.dir.join(".local/share/gentle-shell/real-parent");
        let child_under_real = real_parent.join("child");

        make_dir(&older, 0o700);
        make_dir(&newer, 0o700);
        make_dir(&backup, 0o700);
        make_dir(&default_root, 0o700);
        make_dir(&group_writable, 0o770);
        make_dir(&world_writable, 0o777);
        make_dir(&child_under_real, 0o700);
        std::fs::write(&file_target, "").unwrap();
        std::fs::set_permissions(&file_target, std::fs::Permissions::from_mode(0o600)).unwrap();
        std::os::unix::fs::symlink(&newer, &symlink_target).unwrap();
        std::os::unix::fs::symlink(&real_parent, &symlink_parent).unwrap();
        let symlink_ancestor_target = symlink_parent.join("child");
        let unclean_target = format!("{}/../shell-5.2", newer.display());

        // Malformed registry is ignored and falls back to the standard candidates.
        std::fs::write(&registry, "not json").unwrap();
        let launcher = Path::new("bin").join("gentle-shell");
        assert!(unix_registered_managed_targets(&guard.dir).is_empty());
        assert_eq!(
            unix_managed_candidates(&guard.dir, &[]),
            [default_root.join(&launcher)]
        );

        // Valid registry orders newest `updated_at` first, deduplicates, and
        // rejects `.replaced-` backups, relative/unclean paths, group/world-
        // writable dirs, non-directories, missing dirs, and symlinked targets
        // or ancestors.
        let entry = |target: &str, channel: &str, updated_at: &str| {
            serde_json::json!({
                "target": target,
                "mode": "separate",
                "channel": channel,
                "updated_at": updated_at,
            })
        };
        let payload = serde_json::json!({
            "schema": "gentle-ai.shell-installs/v1",
            "installs": [
                entry(&older.to_string_lossy(), "stable", "2026-12-01T10:00:00Z"),
                entry(&newer.to_string_lossy(), "stable", "2026-12-08T10:00:00Z"),
                entry(&backup.to_string_lossy(), "stable", "2026-12-09T10:00:00Z"),
                entry("relative/shell-5.2", "stable", "2026-12-09T10:00:00Z"),
                entry(&unclean_target, "stable", "2026-12-09T10:00:00Z"),
                entry(&group_writable.to_string_lossy(), "stable", "2026-12-09T10:00:00Z"),
                entry(&world_writable.to_string_lossy(), "stable", "2026-12-09T10:00:00Z"),
                entry(&file_target.to_string_lossy(), "stable", "2026-12-09T10:00:00Z"),
                entry(&missing_target.to_string_lossy(), "stable", "2026-12-09T10:00:00Z"),
                entry(&symlink_target.to_string_lossy(), "stable", "2026-12-09T10:00:00Z"),
                entry(&symlink_ancestor_target.to_string_lossy(), "stable", "2026-12-09T10:00:00Z"),
                entry(&default_root.to_string_lossy(), "main-preview", "2026-11-30T10:00:00Z"),
            ],
        });
        std::fs::write(&registry, payload.to_string()).unwrap();

        let registered = unix_registered_managed_targets(&guard.dir);
        assert_eq!(
            registered,
            [newer.clone(), older.clone(), default_root.clone()]
        );
        assert_eq!(
            unix_managed_candidates(&guard.dir, &registered),
            [
                newer.join(&launcher),
                older.join(&launcher),
                default_root.join(&launcher),
            ]
        );

        // End-to-end: a renamed target (`shell-5.2`) discovered from the
        // registry resolves to the same `<target>/agent` for both `homes()`
        // and the launched `gentle-shell.mjs`.
        for file in [
            "supervisor",
            "runtime/node/bin/node",
            "prefix/lib/node_modules/gentle-pi/bin/gentle-shell.mjs",
        ] {
            let p = newer.join(file);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(p, "").unwrap();
        }
        let manifest = serde_json::json!({
            "Schema": "gentle-shell-user-install/v1",
            "Destination": newer.to_string_lossy(),
            "Prefix": newer.join("prefix").to_string_lossy(),
            "Agent": newer.join("agent").to_string_lossy(),
            "Mode": "separate",
        });
        std::fs::write(newer.join("installation.json"), manifest.to_string()).unwrap();
        let escaped = newer.to_string_lossy().replace('\'', "'\\''");
        let binding = newer.join(&launcher);
        std::fs::create_dir_all(binding.parent().unwrap()).unwrap();
        std::fs::write(
            &binding,
            format!(
                "#!/bin/sh\nif test \"${{1-}}\" = install; then shift; exec '{escaped}/supervisor' shell install \"$@\"; fi\nexec '{escaped}/supervisor' shell launch '{escaped}' \"$@\"\n"
            ),
        )
        .unwrap();

        let chosen = first_usable_launcher(
            unix_managed_candidates(&guard.dir, &registered),
            &guard.dir,
            false,
        )
        .unwrap();
        assert_eq!(chosen, binding);
        let managed = managed_install(&chosen).unwrap();
        assert_eq!(managed.homes().agent, newer.join("agent"));
        let spec = launch_spec(chosen, &newer, OsString::new(), None, &[]);
        assert_eq!(
            env_of(&spec, "GENTLE_SHELL_HOME"),
            Some(newer.join("agent").as_os_str())
        );

        // A broken newer install (its manifest names another folder) doesn't
        // hide a whole older one, as in gentle-ai's `DiscoverUserShellInstalls`.
        let whole = |root: &Path| {
            for file in [
                "supervisor",
                "runtime/node/bin/node",
                "prefix/lib/node_modules/gentle-pi/bin/gentle-shell.mjs",
            ] {
                let p = root.join(file);
                std::fs::create_dir_all(p.parent().unwrap()).unwrap();
                std::fs::write(p, "").unwrap();
            }
            let manifest = serde_json::json!({
                "Schema": "gentle-shell-user-install/v1",
                "Destination": root.to_string_lossy(),
                "Mode": "separate",
            });
            std::fs::write(root.join("installation.json"), manifest.to_string()).unwrap();
            let escaped = root.to_string_lossy().replace('\'', "'\\''");
            let binding = root.join(&launcher);
            std::fs::create_dir_all(binding.parent().unwrap()).unwrap();
            std::fs::write(
                &binding,
                format!(
                    "#!/bin/sh\nif test \"${{1-}}\" = install; then shift; exec '{escaped}/supervisor' shell install \"$@\"; fi\nexec '{escaped}/supervisor' shell launch '{escaped}' \"$@\"\n"
                ),
            )
            .unwrap();
            binding
        };
        let older_binding = whole(&older);
        let moved = serde_json::json!({
            "Schema": "gentle-shell-user-install/v1",
            "Destination": older.to_string_lossy(),
            "Mode": "separate",
        });
        std::fs::write(newer.join("installation.json"), moved.to_string()).unwrap();
        assert_eq!(
            first_usable_launcher(
                unix_managed_candidates(&guard.dir, &registered),
                &guard.dir,
                false,
            ),
            Some(older_binding)
        );
    }

    /// The `gentle-shell` the PATH finds (an npm/pnpm global `gentle-pi`)
    /// wins over a gentle-ai Unix managed install left behind (#1089), whose
    /// own homes then stay out; the managed install runs, with its homes,
    /// when it is the one the PATH finds (its `~/.local/bin` symlink) or when
    /// nothing is on the PATH. `$GENTLE_SHELL_BIN` and the self-contained
    /// install still win over the PATH.
    #[cfg(unix)]
    #[test]
    fn the_path_wins_over_a_unix_managed_install_left_behind() {
        use std::os::unix::fs::PermissionsExt as _;

        let layout = unix_layout("precedence");
        let home = layout.dir.clone();
        let installs = Installs {
            home: home.clone(),
            local_app_data: None,
            windows: false,
        };
        let binding = layout.root.join("bin").join("gentle-shell");
        std::fs::set_permissions(&binding, std::fs::Permissions::from_mode(0o755)).unwrap();
        let npm_bin = home.join("npm-global").join("bin");
        std::fs::create_dir_all(&npm_bin).unwrap();
        let npm = npm_bin.join("gentle-shell");
        std::fs::write(&npm, "#!/usr/bin/env node\n").unwrap();
        std::fs::set_permissions(&npm, std::fs::Permissions::from_mode(0o755)).unwrap();
        let find_in = |dir: &Path| {
            let dir = dir.to_path_buf();
            let home = home.clone();
            move || which::which_in("gentle-shell", Some(&dir), &home).ok()
        };
        let nothing = || None::<PathBuf>;

        // An npm global on the PATH runs, and the homes don't follow the
        // managed install.
        assert_eq!(
            pick_launcher(&installs, None, find_in(&npm_bin)).as_deref(),
            Some(npm.as_path())
        );
        assert!(pick_managed_install(&installs, None, find_in(&npm_bin)).is_none());

        // The managed install published on the PATH runs as before, with
        // its own homes.
        let shim_dir = layout.shim.parent().unwrap();
        let launcher = pick_launcher(&installs, None, find_in(shim_dir)).unwrap();
        assert_eq!(launcher, layout.shim);
        let spec = launch_spec(launcher, &home, OsString::new(), None, &[]);
        assert!(spec.managed_by_gentle_ai());
        assert_eq!(
            pick_managed_install(&installs, None, find_in(shim_dir)).map(|install| install.root),
            Some(layout.root.clone())
        );

        // Nothing on the PATH: the managed install is the fallback.
        assert_eq!(
            pick_launcher(&installs, None, nothing).as_deref(),
            Some(binding.as_path())
        );
        assert_eq!(
            pick_managed_install(&installs, None, nothing).map(|install| install.root),
            Some(layout.root.clone())
        );

        // `$GENTLE_SHELL_BIN` wins over everything.
        assert_eq!(
            pick_launcher(&installs, Some(binding.clone()), find_in(&npm_bin)),
            Some(binding.clone())
        );
        assert!(pick_managed_install(&installs, Some(binding.clone()), nothing).is_some());

        // The self-contained install wins over the PATH, and no managed
        // install moves the homes then.
        let own = home.join(".gentle-shell").join("bin").join("gentle-shell");
        std::fs::create_dir_all(own.parent().unwrap()).unwrap();
        std::fs::write(&own, format!("#!/bin/sh\n# {BUNDLED_LAUNCHER_MARK}\n")).unwrap();
        assert_eq!(
            pick_launcher(&installs, None, find_in(&npm_bin)),
            Some(own.clone())
        );
        assert!(pick_managed_install(&installs, None, find_in(shim_dir)).is_none());
    }

    /// On Windows gentle-ai's managed install keeps winning over the PATH.
    #[test]
    fn the_windows_managed_install_still_wins_over_the_path() {
        let layout = layout("windows-precedence");
        let installs = Installs {
            home: layout.dir.join("home"),
            local_app_data: Some(layout.dir.clone()),
            windows: true,
        };
        let on_path = || Some(layout.dir.join("npm").join("gentle-shell.cmd"));
        assert_eq!(
            pick_launcher(&installs, None, on_path),
            Some(layout.root.join("bin").join("gentle-shell.cmd"))
        );
        assert_eq!(
            pick_managed_install(&installs, None, on_path).map(|install| install.root),
            Some(layout.root.clone())
        );
    }

    /// gentle-ai writes `updated_at` as Go's RFC 3339 with nanoseconds, which
    /// drops a zero fraction: compared as text, `…:00.5Z` sorts before
    /// `…:00Z` although it is later.
    #[test]
    fn registry_timestamps_compare_as_instants() {
        let at = |text: &str| rfc3339_instant(text).unwrap();
        assert_eq!(at("1970-01-01T00:00:00Z"), (0, 0));
        assert_eq!(at("2026-12-08T10:00:00Z").0, 1_796_724_000);
        assert!(at("2026-12-08T10:00:00.5Z") > at("2026-12-08T10:00:00Z"));
        assert!(at("2026-12-08T10:00:00.123456789Z") < at("2026-12-08T10:00:01Z"));
        // The same instant in another offset.
        assert_eq!(at("2026-12-08T12:30:00+02:30"), at("2026-12-08T10:00:00Z"));
        assert_eq!(at("2026-02-28T23:00:00-01:00"), at("2026-03-01T00:00:00Z"));
        for invalid in [
            "",
            "2026-12-08",
            "2026-12-08 10:00:00Z",
            "2026-13-08T10:00:00Z",
            "2026-12-08T24:00:00Z",
            "2026-12-08T10:00:00",
            "2026-12-08T10:00:00.Z",
            "2026-12-08T10:00:00.1234567891Z",
            "2026-12-08T10:00:00+0200",
        ] {
            assert_eq!(rfc3339_instant(invalid), None, "{invalid}");
        }
    }

    #[test]
    fn shell_wrapper_naming_its_script_through_a_variable_resolves() {
        let dir = Path::new("/home/me/.local/bin");
        let wrapper = [
            r#"#!/bin/sh"#,
            r#"CHECKOUT="/opt/src/gentle-shell""#,
            r#"REAL="$CHECKOUT/bin/gentle-shell.mjs""#,
            r#"exec "$REAL" "$@""#,
        ]
        .join("\n");
        // A POSIX wrapper names `/abs` folders, which are not absolute on Windows:
        // there it resolves nothing and setup falls back to its safe result.
        if cfg!(windows) {
            assert_eq!(shim_script(&wrapper, dir), None);
            return;
        }
        assert_eq!(
            shim_script(&wrapper, dir).as_deref(),
            Some(Path::new("/opt/src/gentle-shell/bin/gentle-shell.mjs"))
        );
        // Only an absolute folder counts: a relative or computed one is not resolved.
        let relative = [
            r#"ROOT="src""#,
            r#"REAL="$ROOT/bin/gentle-shell.mjs""#,
            r#"exec "$REAL" "$@""#,
        ]
        .join("\n");
        assert_eq!(shim_script(&relative, dir), None);
        // The shell runs the last assignment of a name, so that one counts.
        let reassigned = [
            r#"#!/bin/sh"#,
            r#"ROOT="/opt/old""#,
            r#"ROOT="/opt/new""#,
            r#"exec node "$ROOT/bin/gentle-shell.mjs" "$@""#,
        ]
        .join("\n");
        assert_eq!(
            shim_script(&reassigned, dir).as_deref(),
            Some(Path::new("/opt/new/bin/gentle-shell.mjs"))
        );
        // A name assigned again inside a conditional depends on a condition, so
        // it resolves nothing.
        let conditional = [
            r#"#!/bin/sh"#,
            r#"ROOT="/opt/old""#,
            r#"if [ -d /opt/new ]; then"#,
            r#"  ROOT="/opt/new""#,
            r#"fi"#,
            r#"exec node "$ROOT/bin/gentle-shell.mjs" "$@""#,
        ]
        .join("\n");
        assert_eq!(shim_script(&conditional, dir), None);
        // Assignments before a loop stay top-level, like a real interceptor.
        let looped = [
            r#"#!/bin/sh"#,
            r#"CHECKOUT="/opt/src/gentle-shell""#,
            r#"REAL="$CHECKOUT/bin/gentle-shell.mjs""#,
            r#"for a in "$@"; do"#,
            r#"  case "$a" in --version) exit 0 ;; esac"#,
            r#"done"#,
            r#"exec "$REAL" "$@""#,
        ]
        .join("\n");
        assert_eq!(
            shim_script(&looped, dir).as_deref(),
            Some(Path::new("/opt/src/gentle-shell/bin/gentle-shell.mjs"))
        );
        // A keyword is a whole word: `docs=` is an assignment, not `do`.
        let similar = [
            r#"#!/bin/sh"#,
            r#"docs="/opt/docs""#,
            r#"CHECKOUT="/opt/src/gentle-shell""#,
            r#"exec "$CHECKOUT/bin/gentle-shell.mjs" "$@""#,
        ]
        .join("\n");
        assert_eq!(
            shim_script(&similar, dir).as_deref(),
            Some(Path::new("/opt/src/gentle-shell/bin/gentle-shell.mjs"))
        );
        // A later assignment the app cannot resolve still replaces the earlier one.
        let overwritten = [
            r#"#!/bin/sh"#,
            r#"docs="/opt/docs""#,
            r#"ROOT="/opt/old""#,
            r#"ROOT="$HOME/new""#,
            r#"exec node "$ROOT/bin/gentle-shell.mjs" "$@""#,
        ]
        .join("\n");
        assert_eq!(shim_script(&overwritten, dir), None);
        let exported = [
            r#"#!/bin/sh"#,
            r#"ROOT="/opt/old""#,
            r#"export ROOT="relative/dir""#,
            r#"exec node "$ROOT/bin/gentle-shell.mjs" "$@""#,
        ]
        .join("\n");
        assert_eq!(shim_script(&exported, dir), None);
    }

    #[test]
    fn real_npm_and_pnpm_shims_are_not_protected() {
        let layout = layout("shims");
        for (name, body) in [
            (
                "npm.cmd",
                "@ECHO off\r\nGOTO start\r\n:find_dp0\r\nSET dp0=%~dp0\r\nEXIT /b\r\n:start\r\nSETLOCAL\r\nCALL :find_dp0\r\nendLocal & goto #_undefined_# 2>NUL || title %COMSPEC% & \"%_prog%\"  \"%dp0%\\node_modules\\gentle-pi\\bin\\gentle-shell.mjs\" %*\r\n",
            ),
            (
                "pnpm.cmd",
                "@SETLOCAL\r\n@IF EXIST \"%~dp0\\node.exe\" (\r\n  \"%~dp0\\node.exe\"  \"%~dp0\\..\\gentle-pi\\bin\\gentle-shell.mjs\" %*\r\n) ELSE (\r\n  node  \"%~dp0\\..\\gentle-pi\\bin\\gentle-shell.mjs\" %*\r\n)\r\n",
            ),
        ] {
            let path = layout.dir.join(name);
            std::fs::write(&path, body).unwrap();
            assert!(!protected_launcher(&path, &[]), "{name}");
        }
    }

    #[test]
    fn broken_generated_and_managed_launchers_are_protected() {
        let layout = layout("repair");
        let inherited = OsString::new();
        let generated = layout
            .dir
            .join("standalone")
            .join("bin")
            .join("gentle-shell.cmd");
        std::fs::create_dir_all(generated.parent().unwrap()).unwrap();
        std::fs::write(
            &generated,
            "@echo off\r\nrem gentle-shell bundled launcher (generated; do not edit)\r\n",
        )
        .unwrap();
        let spec = launch_spec(generated.clone(), &layout.dir, inherited.clone(), None, &[]);
        assert!(spec.bundled.is_none()); // No current version or runtime.
        assert!(spec.requires_installer_repair());

        std::fs::remove_file(layout.root.join("supervisor.exe")).unwrap();
        for launcher in [
            layout.shim.clone(),
            layout.root.join("bin/gentle-shell.cmd"),
        ] {
            let spec = launch_spec(launcher, &layout.dir, inherited.clone(), None, &[]);
            assert!(spec.bundled.is_none());
            assert!(spec.requires_installer_repair());
        }

        let candidate = layout.dir.join("candidate.cmd");
        std::fs::write(&candidate, "@echo off\r\n").unwrap();
        assert!(protected_launcher(
            &candidate,
            std::slice::from_ref(&candidate)
        ));
        let npm = layout.dir.join("npm.cmd");
        std::fs::write(
            &npm,
            "@node \"%dp0%\\node_modules\\gentle-pi\\bin\\gentle-shell.mjs\" %*\r\n",
        )
        .unwrap();
        let spec = launch_spec(npm.clone(), &layout.dir, inherited, None, &[]);
        assert!(!spec.requires_installer_repair());
        assert!(!protected_launcher(&npm, &[candidate]));
    }

    #[test]
    fn failed_version_diagnostics_capture_stderr_without_changing_version_output() {
        let layout = layout("version-error");
        let path = layout.dir.join(if cfg!(windows) {
            "broken.cmd"
        } else {
            "broken"
        });
        let script = if cfg!(windows) {
            "@echo off\r\necho gentle-shell: no active version 1>&2\r\nexit /b 1\r\n"
        } else {
            "#!/bin/sh\necho 'gentle-shell: no active version' >&2\nexit 1\n"
        };
        std::fs::write(&path, script).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        let spec = LaunchSpec {
            program: path.clone(),
            args: Vec::new(),
            cwd: layout.dir.clone(),
            env: Vec::new(),
            launcher: path,
            bundled: None,
        };
        assert_eq!(version_output(&spec).as_deref(), Some(""));
        assert_eq!(backend_version(&spec), None);
        assert_eq!(
            version_stderr(&spec).as_deref().map(str::trim),
            Some("gentle-shell: no active version")
        );
    }

    #[test]
    fn diagnostics_survive_a_version_probe_timing_out() {
        let layout = layout("version-timeout");
        // Avoid PowerShell's .NET cold start on Windows (which can exceed the
        // deadline under CI load before writing stderr) and busy-spinning. On
        // Windows `cmd.exe` prints stderr right away and `ping` sleeps idle
        // with stdout/stderr redirected to `nul` so it never holds the pipes
        // open after `cmd.exe` is killed (`job::contain` ends it with the test
        // binary).
        let (program, args, cwd) = if cfg!(windows) {
            let path = layout.dir.join("slow.cmd");
            let script = "@echo off\r\necho broken before timeout 1>&2\r\nping -n 31 127.0.0.1 >nul 2>nul\r\n";
            std::fs::write(&path, script).unwrap();
            (path, Vec::new(), std::env::temp_dir())
        } else {
            (
                PathBuf::from("/bin/sh"),
                vec![
                    "-c".into(),
                    "echo 'broken before timeout' >&2; exec sleep 30".into(),
                ],
                layout.dir.clone(),
            )
        };
        let spec = LaunchSpec {
            launcher: program.clone(),
            program,
            args,
            cwd,
            env: Vec::new(),
            bundled: None,
        };
        // Allow for shell startup and scheduling under load. The child
        // sleeps much longer than this test-only deadline, so we still
        // exercise the timeout path.
        assert_eq!(
            version_stderr_within(&spec, Duration::from_secs(5))
                .as_deref()
                .map(str::trim),
            Some("broken before timeout")
        );
    }

    #[test]
    fn successful_version_output_is_still_cached() {
        let _cache_lock = VERSION_CACHE_TEST_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let layout = layout("version-cache");
        let path = layout.dir.join(if cfg!(windows) {
            "working.cmd"
        } else {
            "working"
        });
        let runs = layout.dir.join("runs");
        let script = if cfg!(windows) {
            format!(
                "@echo off\r\necho x>>\"{}\"\r\necho gentle-shell 4.8.0\r\necho pi 1.5.2\r\necho warning 1>&2\r\n",
                runs.display()
            )
        } else {
            format!(
                "#!/bin/sh\necho x >> '{}'\necho 'gentle-shell 4.8.0'\necho 'pi 1.5.2'\necho warning >&2\n",
                runs.display()
            )
        };
        std::fs::write(&path, script).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        let spec = LaunchSpec {
            program: path.clone(),
            args: Vec::new(),
            cwd: layout.dir.clone(),
            env: Vec::new(),
            launcher: path,
            bundled: None,
        };
        let expected = if cfg!(windows) {
            "gentle-shell 4.8.0\r\npi 1.5.2\r\n"
        } else {
            "gentle-shell 4.8.0\npi 1.5.2\n"
        };
        assert_eq!(version_output(&spec).as_deref(), Some(expected));
        assert_eq!(version_output(&spec).as_deref(), Some(expected));
        assert_eq!(backend_version(&spec).as_deref(), Some("4.8.0"));
        assert_eq!(std::fs::read_to_string(runs).unwrap().lines().count(), 1);
    }

    /// A probe that failed is asked again. The launcher's `:missing` branch
    /// exits 1 with empty stdout, and caching that as a version kept Setup
    /// Failed, with npm refused behind it, until the app restarted.
    #[test]
    fn failed_version_output_is_not_cached_and_the_next_probe_answers() {
        let _cache_lock = VERSION_CACHE_TEST_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let layout = layout("version-cache-failure");
        let path = layout.dir.join(if cfg!(windows) {
            "missing-then-fixed.cmd"
        } else {
            "missing-then-fixed"
        });
        // The first run fails the way a launcher without an active version
        // does; every run after it answers.
        let answered_once = layout.dir.join("answered-once");
        let script = if cfg!(windows) {
            format!(
                "@echo off\r\nif exist \"{mark}\" goto answered\r\necho x>\"{mark}\"\r\nexit /b 1\r\n:answered\r\necho gentle-shell 4.8.0\r\necho pi 1.5.2\r\n",
                mark = answered_once.display()
            )
        } else {
            format!(
                "#!/bin/sh\nif [ -e '{mark}' ]; then\n  echo 'gentle-shell 4.8.0'\n  echo 'pi 1.5.2'\n  exit 0\nfi\n: > '{mark}'\nexit 1\n",
                mark = answered_once.display()
            )
        };
        std::fs::write(&path, script).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        let spec = LaunchSpec {
            program: path.clone(),
            args: Vec::new(),
            cwd: layout.dir.clone(),
            env: Vec::new(),
            launcher: path,
            bundled: None,
        };
        // The failed probe still reports its stdout (Setup shows the
        // launcher's own stderr), but it is not kept...
        assert_eq!(version_output(&spec).as_deref(), Some(""));
        // ...so the next check runs the launcher again and reads the version.
        let expected = if cfg!(windows) {
            "gentle-shell 4.8.0\r\npi 1.5.2\r\n"
        } else {
            "gentle-shell 4.8.0\npi 1.5.2\n"
        };
        assert_eq!(version_output(&spec).as_deref(), Some(expected));
        assert_eq!(backend_version(&spec).as_deref(), Some("4.8.0"));
    }

    #[test]
    fn windows_saved_path_is_read_and_expanded() {
        let out = "\r\nHKEY_CURRENT_USER\\Environment\r\n    Path    REG_EXPAND_SZ    %USERPROFILE%\\AppData\\Local\\Microsoft\\WindowsApps;C:\\Program Files\\Go\\bin;%USERPROFILE%\\go\\bin;%NOPE%\\x\r\n\r\n";
        let value = reg_value(out, "Path").unwrap();
        let lookup = |name: &str| (name == "USERPROFILE").then(|| r"C:\Users\Ana Li".to_string());
        assert_eq!(
            expand_vars(&value, lookup),
            r"C:\Users\Ana Li\AppData\Local\Microsoft\WindowsApps;C:\Program Files\Go\bin;C:\Users\Ana Li\go\bin;%NOPE%\x"
        );
        assert_eq!(
            reg_value("    PATH    REG_SZ    C:\\bin\r\n", "Path").as_deref(),
            Some(r"C:\bin")
        );
        assert_eq!(reg_value("    Path    REG_DWORD    0x1\r\n", "Path"), None);
        assert_eq!(expand_vars("50% off", lookup), "50% off");
    }
}
