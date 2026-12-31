//! Where agent tabs run: this computer, a WSL2 distro, or any environment a
//! command reaches (a Linux VM through OrbStack or Lima, a container). The
//! app stays the native frontend; `gentle-shell --mode rpc` runs in the
//! backend and speaks the same JSONL over the launching command's stdio.
//!
//! A backend is two things: the command that runs a program in a folder
//! there ([`Backend::launch`]), and how a path on this computer reads there
//! ([`Backend::path`]). The choice is the app's `settings.json` key
//! [`KEY`]; a folder under `\\wsl.localhost\<distro>\` implies that distro
//! ([`Backend::for_folder`]).

use serde_json::{Value, json};

/// The app's `settings.json` key.
pub const KEY: &str = "backend";

#[derive(Debug, Clone, Default, PartialEq, Eq, Hash)]
pub enum Backend {
    /// This computer, as before.
    #[default]
    Local,
    /// A WSL2 distro, through `wsl.exe`.
    Wsl { distro: String },
    /// Any environment a command prefix reaches, given as argv
    /// (`orb -m dev --`, `limactl shell dev`, `docker exec -i dev`). It sees
    /// this computer's paths as they are, as OrbStack and Lima mount them.
    Command { prefix: Vec<String> },
}

impl Backend {
    /// `{"kind": "wsl", "distro": "Ubuntu"}` or `{"kind": "command",
    /// "prefix": ["orb", "-m", "dev", "--"]}`; anything else, a blank distro
    /// or an empty prefix is [`Backend::Local`].
    pub fn from_json(value: &Value) -> Self {
        match value["kind"].as_str() {
            Some("wsl") => match value["distro"].as_str().map(str::trim) {
                Some(distro) if !distro.is_empty() => Self::Wsl {
                    distro: distro.to_string(),
                },
                _ => Self::Local,
            },
            Some("command") => {
                let prefix: Vec<String> = value["prefix"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|arg| arg.as_str().map(str::to_string))
                    .collect();
                if prefix
                    .first()
                    .is_some_and(|program| !program.trim().is_empty())
                {
                    Self::Command { prefix }
                } else {
                    Self::Local
                }
            }
            _ => Self::Local,
        }
    }

    /// The value [`Self::from_json`] reads back; `None` for
    /// [`Backend::Local`], whose key is removed.
    pub fn to_json(&self) -> Option<Value> {
        match self {
            Self::Local => None,
            Self::Wsl { distro } => Some(json!({"kind": "wsl", "distro": distro})),
            Self::Command { prefix } => Some(json!({"kind": "command", "prefix": prefix})),
        }
    }

    /// The distro a folder under `\\wsl.localhost\<distro>\` (or the older
    /// `\\wsl$\<distro>\`) lives in: a project opened from there runs there.
    pub fn for_folder(folder: &str) -> Option<Self> {
        let (distro, _) = wsl_share(folder)?;
        Some(Self::Wsl {
            distro: distro.to_string(),
        })
    }

    /// How the backend sees `host`, a path on this computer: unchanged
    /// locally and through a command; in WSL, `C:\a` is `/mnt/c/a` and
    /// `\\wsl.localhost\<distro>\home\a` is `/home/a`. `None` when the
    /// backend can't reach it (another distro's share, a network path).
    pub fn path(&self, host: &str) -> Option<String> {
        match self {
            Self::Local | Self::Command { .. } => Some(host.to_string()),
            Self::Wsl { .. } => {
                if wsl_share(host).is_some() {
                    return self.distro_path(host);
                }
                // A verbatim drive path (`\\?\C:\a`) reads as `C:\a`.
                let host = host.strip_prefix(r"\\?\").unwrap_or(host);
                if host.starts_with('/') {
                    return Some(host.to_string());
                }
                let mut chars = host.chars();
                let drive = chars.next().filter(char::is_ascii_alphabetic)?;
                let rest = chars.as_str().strip_prefix(':')?;
                if !(rest.is_empty() || rest.starts_with(['\\', '/'])) {
                    return None;
                }
                let rest = rest.trim_start_matches(['\\', '/']).replace('\\', "/");
                Some(format!("/mnt/{}/{rest}", drive.to_ascii_lowercase()))
            }
        }
    }

    /// The argv that runs a program (appended after it) in `cwd`, a path as
    /// the backend sees it. `wsl.exe --exec` passes the arguments as they
    /// are, without a shell re-reading them; through a command a small
    /// `sh` changes folder first. `None` for [`Backend::Local`].
    pub fn launch(&self, cwd: &str) -> Option<Vec<String>> {
        match self {
            Self::Local => None,
            Self::Wsl { distro } => Some(
                ["wsl.exe", "-d", distro, "--cd", cwd, "--exec"]
                    .map(str::to_string)
                    .to_vec(),
            ),
            Self::Command { prefix } => {
                let mut argv = prefix.clone();
                argv.extend(
                    ["sh", "-c", r#"cd "$1" && shift && exec "$@""#, "sh", cwd].map(str::to_string),
                );
                Some(argv)
            }
        }
    }

    /// The argv of an interactive terminal in `cwd`, a path as the backend
    /// sees it, or `~` for the user's home there: the user's login shell.
    /// `wsl.exe` without `--exec` starts the distro's own (its `--cd` takes
    /// `~` too). `None` for [`Backend::Local`].
    pub fn terminal(&self, cwd: &str) -> Option<Vec<String>> {
        match self {
            Self::Local => None,
            Self::Wsl { distro } => Some(
                ["wsl.exe", "-d", distro, "--cd", cwd]
                    .map(str::to_string)
                    .to_vec(),
            ),
            Self::Command { prefix } => {
                let script = format!(
                    r#"if [ "$1" = "~" ]; then cd; else cd "$1" 2>/dev/null; fi; {LOGIN_SHELL}; exec "$s" -l"#
                );
                let mut argv = prefix.clone();
                argv.extend(["sh", "-c", &script, "sh", cwd].map(str::to_string));
                Some(argv)
            }
        }
    }

    /// The Linux path of `host` when it is in this WSL distro's share
    /// (`\\wsl.localhost\<distro>\home\a` is `/home/a`): the folders the
    /// distro itself holds, not the Windows drives under `/mnt`. `None` for
    /// any other path or backend.
    pub fn distro_path(&self, host: &str) -> Option<String> {
        let Self::Wsl { distro } = self else {
            return None;
        };
        let (share, rest) = wsl_share(host)?;
        share
            .eq_ignore_ascii_case(distro)
            .then(|| format!("/{}", rest.replace('\\', "/")))
    }

    /// How this computer sees `path`, a path the backend printed (`git
    /// rev-parse --show-toplevel`): the reverse of [`Self::path`]. In WSL,
    /// `/mnt/c/a` is `C:\a` and `/home/a` is `\\wsl.localhost\<distro>\home\a`;
    /// elsewhere it is unchanged. A path this computer already spells (a
    /// drive, a share, `//wsl.localhost/…` with forward slashes too) is kept.
    pub fn host_path(&self, path: &str) -> String {
        let Self::Wsl { distro } = self else {
            return path.to_string();
        };
        if !path.starts_with('/') || path.starts_with("//") {
            return path.to_string();
        }
        if let Some(rest) = path.strip_prefix("/mnt/") {
            let (drive, rest) = rest.split_once('/').unwrap_or((rest, ""));
            if drive.len() == 1 && drive.chars().all(|c| c.is_ascii_alphabetic()) {
                return format!(
                    r"{}:\{}",
                    drive.to_ascii_uppercase(),
                    rest.replace('/', r"\")
                );
            }
        }
        format!(r"\\wsl.localhost\{distro}{}", path.replace('/', r"\"))
    }

    /// A short name for the backend: "This computer", "WSL · Ubuntu",
    /// "orb -m dev --".
    pub fn label(&self) -> String {
        match self {
            Self::Local => "This computer".to_string(),
            Self::Wsl { distro } => format!("WSL · {distro}"),
            Self::Command { prefix } => prefix.join(" "),
        }
    }

    /// The same short name in the interface language: `text` reads a catalog
    /// key (`language::text`) and `{}` is the WSL distro. A command's name is
    /// its argv, which reads as typed; English keeps what [`Self::label`]
    /// prints.
    pub fn label_text(&self, text: &dyn Fn(&'static str) -> String) -> String {
        match self {
            Self::Local => text("settings.general.runs_on.choice_this_computer"),
            Self::Wsl { distro } => {
                text("settings.general.runs_on.label_wsl").replace("{}", distro)
            }
            Self::Command { prefix } => prefix.join(" "),
        }
    }
}

/// `(distro, rest)` of `\\wsl.localhost\<distro>\<rest>` or
/// `\\wsl$\<distro>\<rest>`, either slash, also in the verbatim form
/// Windows canonicalizes it to (`\\?\UNC\wsl.localhost\…`).
fn wsl_share(path: &str) -> Option<(&str, &str)> {
    let rest = path
        .strip_prefix(r"\\?\UNC\")
        .or_else(|| path.strip_prefix(r"\\"))
        .or_else(|| path.strip_prefix("//"))?;
    let (host, rest) = rest.split_once(['\\', '/'])?;
    if !(host.eq_ignore_ascii_case("wsl.localhost") || host.eq_ignore_ascii_case("wsl$")) {
        return None;
    }
    let (distro, rest) = rest.split_once(['\\', '/']).unwrap_or((rest, ""));
    (!distro.is_empty()).then_some((distro, rest))
}

const PATH_START: &str = "__GENTLE_PATH_START__";
const PATH_END: &str = "__GENTLE_PATH_END__";
const VAR_START: &str = "__GENTLE_VAR_START__";
const VAR_END: &str = "__GENTLE_VAR_END__";

/// The variables an agent in WSL takes from the user's login shell besides
/// PATH: how to reach its model from behind a proxy, and which certificates
/// to trust there. A fixed list, never the whole environment.
pub const LOGIN_VARS: [&str; 12] = [
    "HTTP_PROXY",
    "http_proxy",
    "HTTPS_PROXY",
    "https_proxy",
    "ALL_PROXY",
    "all_proxy",
    "NO_PROXY",
    "no_proxy",
    "NODE_EXTRA_CA_CERTS",
    // Node's switch for the certificates installed in the system, the other
    // way to trust a company's.
    "NODE_USE_SYSTEM_CA",
    "SSL_CERT_FILE",
    "SSL_CERT_DIR",
];

/// `sh` that sets `s` to the user's login shell: `$SHELL`, else the
/// password database's, else `/bin/sh`.
const LOGIN_SHELL: &str = r#"s="${SHELL:-}"; [ -n "$s" ] || s="$(getent passwd "$(id -un)" 2>/dev/null | cut -d: -f7)"; s="${s:-/bin/sh}""#;

/// The argv (after [`Backend::launch`]) that prints the backend user's login
/// PATH between markers: its login shell, interactive so the rc files that
/// set up nvm, fnm or mise run. `wsl.exe --exec` and most commands start
/// programs without a login shell, so `gentle-shell` and its Node would not
/// be found otherwise.
///
/// The same run then prints the exported [`LOGIN_VARS`]. A plain `sh` does,
/// so any login shell will do (fish too), and after the PATH, which is read
/// even if that part fails.
///
/// The shell runs without a terminal: no controlling one (`setsid -w`, where
/// the system has it; `wsl.exe --exec` leaves one) and stdin from `/dev/null`.
/// An rc file that auto-attaches to the terminal (tmux, zellij or herdr),
/// whether it finds it through `/dev/tty` or `[ -t 0 ]`, would never answer.
pub fn path_probe() -> Vec<String> {
    let vars = format!(
        r#"for v in {}; do if x=$(printenv "$v"); then printf "{VAR_START}%s=%s{VAR_END}" "$v" "$x"; fi; done"#,
        LOGIN_VARS.join(" ")
    );
    let shell = format!(
        r#""$s" -l -i -c 'printf "{PATH_START}%s{PATH_END}" "$PATH"; /bin/sh -c "$GENTLE_LOGIN_VARS"' </dev/null"#
    );
    let script = format!(
        "{LOGIN_SHELL}; export GENTLE_LOGIN_VARS='{vars}'; if setsid -w true </dev/null >/dev/null 2>&1; then exec setsid -w {shell}; fi; exec {shell}"
    );
    vec!["sh".to_string(), "-c".to_string(), script]
}

/// Whether `path`, as WSL prints it, is a Windows file reached through its
/// interop (`/mnt/c/…`, Windows' PATH appended to the distro's): a Windows
/// install, not the distro's own.
pub fn is_windows_file(path: &str) -> bool {
    path.strip_prefix("/mnt/")
        .and_then(|rest| rest.split_once('/'))
        .is_some_and(|(drive, _)| {
            drive.len() == 1 && drive.chars().all(|c| c.is_ascii_alphabetic())
        })
}

/// The PATH [`path_probe`] printed, fenced from anything the rc files wrote.
/// Only its absolute folders: agents start in the project's, where a relative
/// or empty entry would find the project's own `gentle-shell` or `node`. With
/// none, the system's: no PATH at all would leave the one the backend has,
/// where such entries may be.
pub fn parse_path_probe(out: &str) -> Option<String> {
    let start = out.find(PATH_START)? + PATH_START.len();
    let end = out[start..].find(PATH_END)? + start;
    let printed = out[start..end].trim();
    if printed.is_empty() {
        return None;
    }
    let dirs = printed.split(':').filter(|dir| dir.starts_with('/'));
    let path = dirs.collect::<Vec<_>>().join(":");
    Some(if path.is_empty() {
        "/usr/bin:/bin".to_string()
    } else {
        path
    })
}

/// The [`LOGIN_VARS`] [`path_probe`] printed that have a value. A proxy's
/// may hold a password: never log them.
pub fn parse_login_vars(out: &str) -> Vec<(&'static str, String)> {
    out.split(VAR_START)
        .skip(1)
        .filter_map(|rest| {
            let (name, value) = rest.split_once(VAR_END)?.0.split_once('=')?;
            let name = LOGIN_VARS.into_iter().find(|known| *known == name)?;
            (!value.is_empty()).then(|| (name, value.to_string()))
        })
        .collect()
}

/// How `vars` ([`parse_login_vars`]) reach a program in a WSL distro: the
/// variables to set on its `wsl.exe`, and the argv, after
/// [`Backend::launch`], that runs the program appended to it with them.
/// Both empty when there is nothing to pass.
///
/// `WSLENV` carries them, not the command line, which other programs on
/// Windows can read and security tools record. They cross under names of
/// their own: Windows reads `HTTP_PROXY` and `http_proxy` as one variable,
/// and WSL sets a `WSLENV` name it doesn't find, compared by case, to empty.
/// Listed with no flag, they also go back, emptied by the `unset`: with `/u`
/// a Windows program the agent starts would inherit the values from `wsl.exe`.
///
/// `host` reads this computer's environment: a variable its own `WSLENV`
/// already forwards, in either case, stays as the user set it for the app.
pub fn wsl_login_vars(
    vars: &[(&'static str, String)],
    host: impl Fn(&str) -> Option<String>,
) -> (Vec<(String, String)>, Vec<String>) {
    let mut wslenv = host("WSLENV").unwrap_or_default().trim_end().to_string();
    let forwarded: Vec<String> = wslenv
        .split(':')
        .map(|entry| entry.split_once('/').unwrap_or((entry, "")))
        .filter(|(name, flags)| {
            !flags.contains('w') && host(name).is_some_and(|value| !value.is_empty())
        })
        .map(|(name, _)| name.to_string())
        .collect();
    let mut env = Vec::new();
    let mut script = String::new();
    for (name, value) in vars {
        if forwarded.iter().any(|set| set.eq_ignore_ascii_case(name)) {
            continue;
        }
        let carrier = format!("GENTLE_LOGIN_VAR_{}", env.len());
        if !wslenv.is_empty() {
            wslenv.push(':');
        }
        wslenv.push_str(&carrier);
        script.push_str(&format!(
            r#"[ -z "${carrier}" ] || export {name}="${carrier}"; unset {carrier}; "#
        ));
        env.push((carrier, value.clone()));
    }
    if env.is_empty() {
        return (env, Vec::new());
    }
    env.push(("WSLENV".to_string(), wslenv));
    script.push_str(r#"exec "$@""#);
    let argv = ["/bin/sh", "-c", &script, "sh"].map(str::to_string);
    (env, argv.to_vec())
}

/// One distro of `wsl.exe --list --verbose`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Distro {
    pub name: String,
    /// The default distro (marked `*`).
    pub default: bool,
    /// WSL 2 (WSL 1 has no real Linux kernel; it works, slower).
    pub wsl2: bool,
}

/// The distros in `wsl.exe --list --verbose` output: a header, then
/// `[*] NAME STATE VERSION` per line. `wsl.exe` writes UTF-16 unless
/// `WSL_UTF8=1`, so NULs are dropped first.
pub fn parse_distros(out: &str) -> Vec<Distro> {
    let out = out.replace(['\0', '\u{feff}'], "");
    out.lines()
        .skip(1)
        .filter_map(|line| {
            let line = line.trim();
            let (default, line) = match line.strip_prefix('*') {
                Some(rest) => (true, rest.trim_start()),
                None => (false, line),
            };
            let mut fields: Vec<&str> = line.split_whitespace().collect();
            let version = fields.pop()?;
            fields.pop()?;
            let name = fields.join(" ");
            (!name.is_empty()).then(|| Distro {
                name,
                default,
                wsl2: version == "2",
            })
        })
        .collect()
}

/// The argv that runs a program (appended after it) inside a backend and
/// kills it once `deadline` passes, rounded up to whole seconds, through the
/// backend's `timeout -s KILL <s>` (coreutils' also signals the program's
/// process group; busybox takes the same form). Ending the `wsl.exe` or
/// command on this computer doesn't end what it started there. Only `sh` is required, as for every backend run: a
/// backend without `timeout` runs the program as before, still stopped on
/// this computer's side at the same deadline.
pub fn killed_after(deadline: std::time::Duration) -> [String; 4] {
    let secs = deadline.as_secs() + u64::from(deadline.subsec_nanos() > 0);
    [
        "sh",
        "-c",
        r#"if command -v timeout >/dev/null 2>&1; then exec timeout -s KILL "$0" "$@"; fi; exec "$@""#,
        &secs.max(1).to_string(),
    ]
    .map(str::to_string)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_backend_deadline_never_ends_before_this_computers() {
        use std::time::Duration;
        let secs = |deadline| killed_after(deadline)[3].clone();
        assert_eq!(secs(Duration::from_secs(300)), "300");
        assert_eq!(secs(Duration::from_millis(4_001)), "5");
        // `timeout 0` would never kill.
        assert_eq!(secs(Duration::from_millis(200)), "1");
        assert_eq!(secs(Duration::ZERO), "1");
    }

    /// The program runs with its arguments as they are, is killed at the
    /// deadline where `timeout` exists, and still runs where it doesn't.
    #[cfg(unix)]
    #[test]
    fn a_backend_run_is_killed_at_its_deadline_and_runs_without_timeout() {
        use std::process::Command;
        use std::time::{Duration, Instant};

        let run = |path: &str, deadline, program: &[&str]| {
            Command::new("/bin/sh")
                .args(["-c", r#"exec "$@""#, "sh"])
                .args(killed_after(deadline))
                .args(program)
                .env("PATH", path)
                .output()
                .unwrap()
        };
        let path = std::env::var("PATH").unwrap();
        let out = run(
            &path,
            Duration::from_secs(5),
            &["/usr/bin/printf", "%s|%s", "a b", "$HOME"],
        );
        assert_eq!(String::from_utf8_lossy(&out.stdout), "a b|$HOME");
        assert!(out.status.success());

        if Command::new("sh")
            .args(["-c", "command -v timeout"])
            .output()
            .unwrap()
            .status
            .success()
        {
            // The program itself (git, in a backend) is killed at the
            // deadline. Nothing holds the output, so only that is timed.
            let started = Instant::now();
            let status = Command::new("/bin/sh")
                .args(["-c", r#"exec "$@""#, "sh"])
                .args(killed_after(Duration::from_secs(1)))
                .args(["sleep", "30"])
                .stdin(std::process::Stdio::null())
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .status()
                .unwrap();
            assert!(!status.success());
            assert!(started.elapsed() < Duration::from_secs(10));
        }

        // A PATH with `sh` but no `timeout`.
        let dir = std::env::temp_dir().join(format!("gsg-no-timeout-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let _ = std::fs::remove_file(dir.join("sh"));
        std::os::unix::fs::symlink("/bin/sh", dir.join("sh")).unwrap();
        let out = run(
            dir.to_str().unwrap(),
            Duration::from_secs(5),
            &["/usr/bin/printf", "ran"],
        );
        std::fs::remove_dir_all(&dir).unwrap();
        assert_eq!(String::from_utf8_lossy(&out.stdout), "ran");
    }

    /// A login shell whose rc attaches to the terminal (tmux, zellij or herdr
    /// auto-attach), found through `/dev/tty` or `[ -t 0 ]`, never returns
    /// while it has one; the probe still answers when it starts on a terminal
    /// (`script` gives it one as controlling terminal and stdin).
    #[cfg(target_os = "linux")]
    #[test]
    fn the_path_probe_answers_when_the_login_shell_would_attach_to_the_terminal() {
        use std::os::unix::fs::PermissionsExt;
        use std::time::{Duration, Instant};

        let dir = std::env::temp_dir().join(format!("gsg-path-probe-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let shell = dir.join("attaching-shell");
        std::fs::write(
            &shell,
            "#!/bin/sh\nif [ -t 0 ] || (: </dev/tty) 2>/dev/null; then sleep 60; fi\nprintf '__GENTLE_PATH_START__/opt/tools/bin:/usr/bin__GENTLE_PATH_END__'\n",
        )
        .unwrap();
        std::fs::set_permissions(&shell, std::fs::Permissions::from_mode(0o755)).unwrap();
        let probe = dir.join("probe.sh");
        std::fs::write(&probe, &path_probe()[2]).unwrap();

        let mut child = std::process::Command::new("script")
            .args([
                "-qec",
                &format!("SHELL={} sh {}", shell.display(), probe.display()),
                "/dev/null",
            ])
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::piped())
            .spawn()
            .expect("util-linux script");
        let started = Instant::now();
        while child.try_wait().unwrap().is_none() {
            if started.elapsed() > Duration::from_secs(10) {
                let _ = child.kill();
                let _ = std::fs::remove_dir_all(&dir);
                panic!("the probe hung on the login shell's terminal");
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        let out = child.wait_with_output().unwrap();
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(
            parse_path_probe(&String::from_utf8_lossy(&out.stdout)).as_deref(),
            Some("/opt/tools/bin:/usr/bin")
        );
    }

    fn wsl() -> Backend {
        Backend::Wsl {
            distro: "Ubuntu".into(),
        }
    }

    #[test]
    fn settings_round_trip_and_fall_back_to_local() {
        for backend in [
            wsl(),
            Backend::Command {
                prefix: vec!["orb".into(), "-m".into(), "dev".into(), "--".into()],
            },
        ] {
            assert_eq!(Backend::from_json(&backend.to_json().unwrap()), backend);
        }
        assert_eq!(Backend::Local.to_json(), None);
        for value in [
            json!(null),
            json!({"kind": "wsl", "distro": "  "}),
            json!({"kind": "command", "prefix": []}),
            json!({"kind": "command", "prefix": [""]}),
            json!({"kind": "ssh"}),
        ] {
            assert_eq!(Backend::from_json(&value), Backend::Local, "{value}");
        }
    }

    /// The names the app draws have a text in every language, and English
    /// keeps the words the screen had.
    #[test]
    fn the_backend_names_read_in_the_interface_language() {
        let backends = [
            Backend::Local,
            wsl(),
            Backend::Command {
                prefix: vec!["orb".into(), "-m".into(), "dev".into(), "--".into()],
            },
        ];
        let catalog = crate::locale::Catalog::builtin();
        let english = |key: &'static str| catalog.text(crate::locale::DEFAULT, key).to_string();
        for backend in &backends {
            assert_eq!(backend.label_text(&english), backend.label(), "{backend:?}");
        }
        for language in crate::locale::LANGUAGES {
            let text = |key: &'static str| {
                catalog
                    .lookup(language.code(), key)
                    .unwrap_or_else(|| panic!("{key} is missing from {}", language.code()))
                    .to_string()
            };
            for backend in &backends {
                let name = backend.label_text(&text);
                assert!(!name.contains("settings."), "{name} is a raw key");
                assert!(!name.trim().is_empty(), "{backend:?}");
            }
            assert!(wsl().label_text(&text).contains("Ubuntu"));
        }
    }

    #[test]
    fn a_folder_in_a_wsl_share_runs_in_that_distro() {
        for folder in [
            r"\\wsl.localhost\Ubuntu\home\ana\api",
            r"\\wsl$\Ubuntu\home\ana\api",
            "//wsl.localhost/Ubuntu/home/ana/api",
            // What `canonicalize` makes of a share on Windows.
            r"\\?\UNC\wsl.localhost\Ubuntu\home\ana\api",
            r"\\?\UNC\wsl$\Ubuntu\home\ana\api",
        ] {
            assert_eq!(Backend::for_folder(folder), Some(wsl()), "{folder}");
        }
        assert_eq!(Backend::for_folder(r"C:\Users\ana\api"), None);
        assert_eq!(Backend::for_folder(r"\\server\share\api"), None);
        assert_eq!(Backend::for_folder("/home/ana/api"), None);
    }

    #[test]
    fn windows_installs_seen_through_wsl_interop_are_told_apart() {
        assert!(is_windows_file(
            "/mnt/c/Users/ana/AppData/Local/pnpm/gentle-shell"
        ));
        assert!(!is_windows_file("/usr/local/bin/gentle-shell"));
        assert!(!is_windows_file(
            "/home/ana/.nvm/versions/node/v22/bin/gentle-shell"
        ));
        assert!(!is_windows_file("/mnt/wsl/shared/gentle-shell"));
        assert!(!is_windows_file("/mnt/mac/Users/ana/gentle-shell"));
    }

    #[test]
    fn wsl_reads_windows_and_share_paths_as_linux_paths() {
        let wsl = wsl();
        let cases = [
            (r"C:\Users\Ana Li\api", Some("/mnt/c/Users/Ana Li/api")),
            ("D:/data", Some("/mnt/d/data")),
            (r"C:\", Some("/mnt/c/")),
            (r"\\?\C:\Users\ana", Some("/mnt/c/Users/ana")),
            (
                r"\\wsl.localhost\Ubuntu\home\ana\api",
                Some("/home/ana/api"),
            ),
            (r"\\wsl$\ubuntu\home\ana", Some("/home/ana")),
            (
                r"\\?\UNC\wsl.localhost\Ubuntu\home\ana\api",
                Some("/home/ana/api"),
            ),
            (r"\\?\UNC\server\share\api", None),
            (r"\\wsl.localhost\Ubuntu", Some("/")),
            ("/home/ana/api", Some("/home/ana/api")),
            (r"\\wsl.localhost\Debian\home\ana", None),
            (r"\\server\share\api", None),
            ("relative\\path", None),
            ("C:relative", None),
        ];
        for (host, linux) in cases {
            assert_eq!(wsl.path(host).as_deref(), linux, "{host}");
        }
        let orb = Backend::Command {
            prefix: vec!["orb".into()],
        };
        assert_eq!(
            orb.path("/Users/ana/api").as_deref(),
            Some("/Users/ana/api")
        );
    }

    #[test]
    fn launch_runs_the_program_in_the_folder() {
        assert_eq!(Backend::Local.launch("/x"), None);
        assert_eq!(
            wsl().launch("/home/ana/api").unwrap(),
            ["wsl.exe", "-d", "Ubuntu", "--cd", "/home/ana/api", "--exec"]
        );
        let orb = Backend::Command {
            prefix: vec!["orb".into(), "-m".into(), "dev".into(), "--".into()],
        };
        let argv = orb.launch("/Users/ana/my api").unwrap();
        assert_eq!(&argv[..4], ["orb", "-m", "dev", "--"]);
        assert_eq!(argv.last().map(String::as_str), Some("/Users/ana/my api"));
    }

    #[test]
    fn backend_paths_read_back_as_this_computers() {
        let ubuntu = wsl();
        for host in [
            r"C:\Users\ana\my api",
            r"\\wsl.localhost\Ubuntu\home\ana\api",
        ] {
            let there = ubuntu.path(host).unwrap();
            assert_eq!(ubuntu.host_path(&there), host);
        }
        assert_eq!(ubuntu.host_path("/mnt/d"), r"D:\");
        assert_eq!(
            ubuntu.host_path("/mnt/wsl/x"),
            r"\\wsl.localhost\Ubuntu\mnt\wsl\x"
        );
        assert_eq!(ubuntu.host_path("relative/file.rs"), "relative/file.rs");
        let orb = Backend::Command {
            prefix: vec!["orb".into()],
        };
        assert_eq!(orb.host_path("/Users/ana/api"), "/Users/ana/api");
    }

    /// A path already spelled as this computer sees it comes back as it is:
    /// a WSL share (either separator), a drive path, a verbatim one. Only a
    /// path the distro printed (`/…`) is mapped.
    #[test]
    fn host_paths_stay_as_they_are() {
        let ubuntu = wsl();
        for host in [
            r"\\wsl.localhost\Ubuntu\home\ana\s\a.jsonl",
            "//wsl.localhost/Ubuntu/home/ana/s/a.jsonl",
            r"\\wsl$\Ubuntu\home\ana\s\a.jsonl",
            "//wsl$/Ubuntu/home/ana/s/a.jsonl",
            r"C:\Users\ana\s\a.jsonl",
            r"\\?\C:\Users\ana\s\a.jsonl",
        ] {
            assert_eq!(ubuntu.host_path(host), host, "{host}");
        }
    }

    /// The argv really runs the program in the folder, spaces and all.
    #[cfg(unix)]
    #[test]
    fn a_command_backend_runs_programs_in_the_folder() {
        let dir = std::env::temp_dir().join(format!("gentle backend {}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let dir = std::fs::canonicalize(&dir).unwrap();
        let env = Backend::Command {
            prefix: vec!["env".into()],
        };
        let mut argv = env.launch(&dir.to_string_lossy()).unwrap();
        argv.push("pwd".into());
        let out = std::process::Command::new(&argv[0])
            .args(&argv[1..])
            .output()
            .unwrap();
        let _ = std::fs::remove_dir(&dir);
        assert!(out.status.success());
        assert_eq!(
            String::from_utf8_lossy(&out.stdout).trim(),
            dir.to_string_lossy()
        );
    }

    #[test]
    fn the_probe_fences_the_path_from_rc_noise() {
        let out = "Welcome!\n__GENTLE_PATH_START__/home/ana/.nvm/bin:/usr/bin__GENTLE_PATH_END__";
        assert_eq!(
            parse_path_probe(out).as_deref(),
            Some("/home/ana/.nvm/bin:/usr/bin")
        );
        // A relative or empty entry there would be the project's folder.
        assert_eq!(
            parse_path_probe("__GENTLE_PATH_START__.:/a::b/c:/d:__GENTLE_PATH_END__").as_deref(),
            Some("/a:/d")
        );
        assert_eq!(
            parse_path_probe("__GENTLE_PATH_START__tools:.:__GENTLE_PATH_END__").as_deref(),
            Some("/usr/bin:/bin")
        );
        assert_eq!(parse_path_probe("no markers"), None);
        assert_eq!(
            parse_path_probe("__GENTLE_PATH_START____GENTLE_PATH_END__"),
            None
        );
    }

    /// `path_probe` run by a real login shell whose `.profile` is `profile`.
    #[cfg(unix)]
    fn probe_with_profile(name: &str, profile: &str) -> String {
        let home = std::env::temp_dir().join(format!("gsg-probe-{name}-{}", std::process::id()));
        std::fs::create_dir_all(&home).unwrap();
        std::fs::write(home.join(".profile"), profile).unwrap();
        let argv = path_probe();
        let out = std::process::Command::new(&argv[0])
            .args(&argv[1..])
            .env_clear()
            .env("HOME", &home)
            .env("SHELL", "/bin/sh")
            .env("PATH", "/usr/bin:/bin")
            .output()
            .unwrap();
        std::fs::remove_dir_all(&home).unwrap();
        String::from_utf8(out.stdout).unwrap()
    }

    #[cfg(unix)]
    #[test]
    fn the_probe_reads_the_exported_proxy_and_certificate_variables_as_they_are() {
        let out = probe_with_profile(
            "vars",
            r#"echo "Welcome! HTTP_PROXY=http://banner"
export HTTPS_PROXY='http://ana:p=a"s%40@proxy.corp:8080/?a=b'
export https_proxy='http://lower.corp:3128'
export NO_PROXY='localhost, 127.0.0.1
.corp'
export NODE_EXTRA_CA_CERTS="$HOME/it's a ca.pem" SSL_CERT_DIR=
export AWS_SECRET_ACCESS_KEY=private
ALL_PROXY=http://not-exported
"#,
        );
        assert!(parse_path_probe(&out).unwrap().contains("/usr/bin"));
        let vars = parse_login_vars(&out);
        let names: Vec<_> = vars.iter().map(|(name, _)| *name).collect();
        assert_eq!(
            names,
            [
                "HTTPS_PROXY",
                "https_proxy",
                "NO_PROXY",
                "NODE_EXTRA_CA_CERTS"
            ]
        );
        assert_eq!(vars[0].1, r#"http://ana:p=a"s%40@proxy.corp:8080/?a=b"#);
        assert_eq!(vars[1].1, "http://lower.corp:3128");
        assert_eq!(vars[2].1, "localhost, 127.0.0.1\n.corp");
        assert!(vars[3].1.ends_with("/it's a ca.pem"));
        assert!(!out.contains("private"), "only the listed ones are printed");
    }

    #[cfg(unix)]
    #[test]
    fn a_login_shell_without_the_variables_still_gives_its_path() {
        let out = probe_with_profile("none", "echo hi; PATH=/opt/none/bin:$PATH\n");
        assert!(
            parse_path_probe(&out)
                .unwrap()
                .starts_with("/opt/none/bin:")
        );
        assert_eq!(parse_login_vars(&out), []);
        assert_eq!(wsl_login_vars(&[], |_| None), (vec![], vec![]));
    }

    #[test]
    fn login_variables_are_read_only_whole_and_by_their_names() {
        // The PATH alone, as the probe printed it before.
        assert_eq!(
            parse_login_vars("__GENTLE_PATH_START__/usr/bin__GENTLE_PATH_END__"),
            []
        );
        let out = "__GENTLE_VAR_START__LD_PRELOAD=/x.so__GENTLE_VAR_END__noise\
                   __GENTLE_VAR_START__HTTP_PROXY=http://a__GENTLE_VAR_END__noise\
                   __GENTLE_VAR_START__HTTPS_PROXY=http://cut";
        assert_eq!(
            parse_login_vars(out),
            [("HTTP_PROXY", "http://a".to_string())]
        );
    }

    /// Names and `WSLENV` only: the values never reach the argv, and what the
    /// user already forwards to WSL for the app isn't replaced.
    #[test]
    fn login_variables_cross_to_wsl_off_the_command_line() {
        let vars = [
            ("HTTPS_PROXY", "http://ana:secret@upper".to_string()),
            ("https_proxy", "http://ana:secret@lower".to_string()),
            ("NODE_EXTRA_CA_CERTS", "/ca.pem".to_string()),
        ];
        let host = |wslenv: &'static str| {
            move |name: &str| match name {
                "WSLENV" => Some(wslenv.to_string()),
                "https_proxy" | "HTTPS_PROXY" => Some("http://set-for-the-app".to_string()),
                _ => None,
            }
        };
        let carried = |wslenv| {
            let (env, argv) = wsl_login_vars(&vars, host(wslenv));
            assert!(!argv.concat().contains("secret"), "{argv:?}");
            let (wslenv, values) = env.split_last().unwrap();
            assert_eq!(wslenv.0, "WSLENV");
            let values: Vec<_> = values.iter().map(|(_, value)| value.clone()).collect();
            (wslenv.1.clone(), values)
        };
        let all: Vec<_> = vars.iter().map(|(_, value)| value.clone()).collect();
        // No flag: with `/u`, Windows programs started there got the values.
        let own = "GENTLE_LOGIN_VAR_0:GENTLE_LOGIN_VAR_1:GENTLE_LOGIN_VAR_2";
        assert_eq!(carried(""), (own.to_string(), all.clone()));
        // Only from WSL to Windows, or named without a value: not forwarded.
        for kept in ["HTTPS_PROXY/w", "NODE_EXTRA_CA_CERTS/p"] {
            assert_eq!(carried(kept), (format!("{kept}:{own}"), all.clone()));
        }
        assert_eq!(
            carried("KEEP/p:https_proxy/u "),
            (
                "KEEP/p:https_proxy/u:GENTLE_LOGIN_VAR_0".to_string(),
                vec!["/ca.pem".to_string()]
            )
        );
    }

    #[test]
    fn distros_come_from_wsl_list_verbose() {
        let out = "  NAME            STATE           VERSION\n\
                   * Ubuntu-24.04    Running         2\n  \
                   Debian          Stopped         2\n  \
                   Legacy Box      Stopped         1\n";
        let utf16_like: String = out.chars().flat_map(|c| [c, '\0']).collect();
        for text in [out.to_string(), utf16_like] {
            assert_eq!(
                parse_distros(&text),
                [
                    Distro {
                        name: "Ubuntu-24.04".into(),
                        default: true,
                        wsl2: true
                    },
                    Distro {
                        name: "Debian".into(),
                        default: false,
                        wsl2: true
                    },
                    Distro {
                        name: "Legacy Box".into(),
                        default: false,
                        wsl2: false
                    },
                ]
            );
        }
    }
}
