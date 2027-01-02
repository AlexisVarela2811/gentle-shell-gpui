//! Runs gentle-ai once, in a home of its own, to generate the untouched base
//! of the harness, or to install Engram (`engram.rs`). The user's own Claude
//! and Gemini folders are never used.

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use anyhow::{Context as _, Result, anyhow, bail};

use super::binaries::GentleAi;

/// It takes about a second; this only ends a run that hangs.
const TIMEOUT: Duration = Duration::from_secs(5 * 60);

/// The same when Engram's setup downloads its plugin, about ten seconds: the
/// first message waits for it, and there is a harness without it.
const SETUP_TIMEOUT: Duration = Duration::from_secs(90);

/// The same when it installs Engram: gentle-ai gives each download 5 minutes,
/// and Homebrew may update itself first.
const INSTALL_TIMEOUT: Duration = Duration::from_secs(10 * 60);

/// How much of gentle-ai's output an error shows.
const OUTPUT_LINES: usize = 20;

/// Generates the base with `persona` in `destination`, an existing empty
/// folder, and returns where it is, by its real path. A failed run removes its
/// folder. With `setup` Engram also sets itself up for Claude, which takes the
/// network: when that run fails, the base is made without it, in a new folder
/// beside `destination`. Blocks until gentle-ai ends.
pub fn base(
    gentle_ai: &GentleAi,
    engram: Option<&Path>,
    setup: bool,
    persona: &str,
    destination: &Path,
) -> Result<PathBuf> {
    let engram = engram
        .context("The harness needs Engram, and none was found. Install Engram and try again.")?;
    // gentle-ai refuses to lock its state in a home reached through a link
    // (macOS's /var).
    let mut home = dunce::canonicalize(destination)
        .with_context(|| format!("Couldn't open {}", destination.display()))?;
    let mut entries =
        std::fs::read_dir(&home).with_context(|| format!("Couldn't read {}", home.display()))?;
    // A failure removes the whole folder, so it must hold nothing else.
    if entries.next().is_some() {
        bail!(
            "{} must be empty to generate the harness in it.",
            home.display()
        );
    }
    let generate = |setup, home: &Path| {
        run(gentle_ai, Some((engram, persona)), setup, home).map_err(|error| {
            match std::fs::remove_dir_all(home) {
                Ok(()) => error,
                Err(kept) => anyhow!("{error}\nCouldn't remove {}: {kept}", home.display()),
            }
        })
    };
    if setup {
        if generate(true, &home).is_ok() {
            // The clone that the plugin comes from, of 45 MB.
            let clone = home.join(".claude").join("plugins").join("marketplaces");
            let _ = std::fs::remove_dir_all(clone);
            return Ok(home);
        }
        // On Windows, what a run that timed out started goes on, and keeps
        // its folder from being removed.
        home.set_file_name("plain");
        std::fs::create_dir(&home)
            .with_context(|| format!("Couldn't create {}", home.display()))?;
    }
    generate(false, &home)?;
    Ok(home)
}

/// Has gentle-ai generate the base in `home`, an empty folder, with an Engram
/// and a persona; or, without them, only install Engram. With `setup`, Engram's
/// own for Claude runs too.
pub(super) fn run(
    gentle_ai: &GentleAi,
    with: Option<(&Path, &str)>,
    setup: bool,
    home: &Path,
) -> Result<()> {
    let (components, timeout, purpose): (&[&str], _, _) = match with {
        Some(_) => (
            &["persona", "engram", "skills", "permissions"],
            if setup { SETUP_TIMEOUT } else { TIMEOUT },
            "generate the harness",
        ),
        None => (&["engram"], INSTALL_TIMEOUT, "install Engram"),
    };
    // Where gentle-ai works and its stderr is kept; not part of the base.
    let run = home.join("run");
    std::fs::create_dir(&run).with_context(|| format!("Couldn't create {}", run.display()))?;
    let log = run.join("stderr");
    let stderr = std::fs::File::create(&log)
        .with_context(|| format!("Couldn't create {}", log.display()))?;

    let mut command = crate::command(&gentle_ai.path);
    command
        .args([
            "install",
            "--agent",
            "claude-code",
            "--agent",
            "antigravity",
        ])
        .args(components.iter().flat_map(|name| ["--component", name]))
        .args(with.iter().flat_map(|(_, persona)| ["--persona", persona]))
        .current_dir(&run)
        .env("PATH", crate::child_path())
        .env("HOME", home)
        .env("USERPROFILE", home)
        // These would send files to the user's own folders.
        .env_remove("GENTLE_AI_HOME")
        .env_remove("GENTLE_AI_PI_CONFIG_DIR")
        .env_remove("CLAUDE_CONFIG_DIR")
        .env_remove("CODEX_HOME")
        .env_remove("CLAUDE_CODE_PLUGIN_CACHE_DIR")
        .env_remove("ENGRAM_DATA_DIR")
        // "workspace" would generate in the working folder instead.
        .env_remove("GENTLE_AI_INSTALL_SCOPE")
        .env("GENTLE_AI_TELEMETRY", "0")
        .env("GENTLE_AI_NO_SELF_UPDATE", "1")
        .stdin(Stdio::null())
        .stderr(stderr);
    match with {
        Some((engram, _)) => command
            .env("GENTLE_AI_ENGRAM_BIN", engram)
            .env("GENTLE_AI_TODO_HOST", "gpui"),
        // The user's own would keep it from installing, or have Go build it.
        None => command
            .env_remove("GENTLE_AI_TODO_HOST")
            .env_remove("GENTLE_AI_ENGRAM_BIN")
            .env_remove("GENTLE_AI_CHANNEL"),
    };
    if setup {
        command.env_remove("GENTLE_AI_ENGRAM_SETUP_MODE");
    } else {
        command.env("GENTLE_AI_ENGRAM_SETUP_MODE", "off");
    }
    // A run that hangs is ended with everything it started.
    #[cfg(unix)]
    std::os::unix::process::CommandExt::process_group(&mut command, 0);
    let ran = crate::output_within(&mut command, timeout);
    // Windows can't remove a file that is still open here.
    drop(command);

    let failure = match &ran {
        Some((true, _)) => {
            return std::fs::remove_dir_all(&run)
                .with_context(|| format!("Couldn't remove {}", run.display()));
        }
        Some((false, _)) => format!("couldn't {purpose}:"),
        None => format!(
            "couldn't start, or didn't finish in {} minutes.",
            timeout.as_secs() / 60
        ),
    };
    let mut output = ran.map(|(_, stdout)| stdout).unwrap_or_default();
    let errors = std::fs::read(&log).unwrap_or_default();
    let errors = String::from_utf8_lossy(&errors);
    // It warns first that it writes in the user's folders. Here it doesn't.
    let warned = errors.split_once("rerun with --scope=workspace.\n");
    output.push_str(warned.map_or(&errors, |(_, rest)| rest.trim_start()));
    let lines: Vec<&str> = output.trim_end().lines().collect();
    let end = lines[lines.len().saturating_sub(OUTPUT_LINES)..].join("\n");
    let error = format!("gentle-ai {} {failure}\n{end}", gentle_ai.version);
    Err(anyhow!("{}", error.trim_end()))
}

#[cfg(test)]
mod tests {
    use super::super::fixture::stand_in_program;
    use super::*;
    use std::env::consts::EXE_SUFFIX;
    use std::sync::atomic::{AtomicU32, Ordering};

    /// Set in the copy of the test binary that runs a test with the user's
    /// own Gentle AI variables in its environment.
    const CHILD: &str = "GENTLE_TEST_HARNESS_CHILD";

    /// A temporary folder with an empty `base` to generate in, and the stand-in
    /// for gentle-ai of that `name`, which writes what it was given beside
    /// itself.
    struct StandIn {
        dir: PathBuf,
        gentle_ai: GentleAi,
        base: PathBuf,
    }

    impl StandIn {
        fn new(name: &str) -> Self {
            static NEXT: AtomicU32 = AtomicU32::new(0);
            let dir = std::env::temp_dir().join(format!(
                "gs-harness-generate-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            let base = dir.join("base");
            std::fs::create_dir_all(&base).unwrap();
            let path = stand_in_program(&dir, name);
            Self {
                dir,
                gentle_ai: GentleAi {
                    path,
                    version: "5.1.0".into(),
                    sha256: "a1".into(),
                },
                base,
            }
        }

        fn generate(&self) -> Result<PathBuf> {
            base(
                &self.gentle_ai,
                Some(Path::new("/opt/engram")),
                false,
                "neutral",
                &self.base,
            )
        }

        fn recorded(&self, name: &str) -> String {
            std::fs::read_to_string(self.dir.join(name)).unwrap()
        }
    }

    impl Drop for StandIn {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    fn names(dir: &Path) -> Vec<String> {
        let mut names: Vec<_> = std::fs::read_dir(dir)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        names
    }

    /// Makes `link` lead to the folder `to`, with what any user may make.
    #[cfg(unix)]
    fn link_folder(to: &Path, link: &Path) {
        std::os::unix::fs::symlink(to, link).unwrap();
    }

    /// Windows asks for a privilege to make a symbolic link, not a junction.
    #[cfg(windows)]
    fn link_folder(to: &Path, link: &Path) {
        let made = std::process::Command::new("cmd")
            .args(["/d", "/c", "mklink", "/J"])
            .args([link, to])
            .output()
            .unwrap();
        assert!(made.status.success(), "{made:?}");
    }

    #[test]
    fn gentle_ai_runs_once_in_a_home_of_its_own() {
        if std::env::var_os(CHILD).is_none() {
            let status = std::process::Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "harness::generate::tests::gentle_ai_runs_once_in_a_home_of_its_own",
                ])
                .env(CHILD, "1")
                .env("GENTLE_AI_HOME", "/user")
                .env("GENTLE_AI_PI_CONFIG_DIR", "/user")
                .env("CLAUDE_CONFIG_DIR", "/user")
                .env("CODEX_HOME", "/user")
                .env("GENTLE_AI_INSTALL_SCOPE", "workspace")
                .env("GENTLE_AI_TODO_HOST", "inherited")
                .env("GENTLE_AI_TELEMETRY", "1")
                .env("GENTLE_AI_ENGRAM_BIN", "/user")
                .env("GENTLE_AI_CHANNEL", "beta")
                .env("GENTLE_AI_ENGRAM_SETUP_MODE", "opencode")
                .env("ENGRAM_DATA_DIR", "/user")
                .env("CLAUDE_CODE_PLUGIN_CACHE_DIR", "/user")
                .status()
                .unwrap();
            assert!(status.success());
            return;
        }

        let mut stand_in = StandIn::new("records");
        // The destination is given through a link, as macOS's /var is.
        let home = dunce::canonicalize(&stand_in.base).unwrap();
        let link = stand_in.dir.join("link");
        link_folder(&stand_in.base, &link);
        stand_in.base = link;
        stand_in.generate().unwrap();

        assert_eq!(
            stand_in.recorded("args"),
            "install\n--agent\nclaude-code\n--agent\nantigravity\n--component\npersona\n\
             --component\nengram\n--component\nskills\n--component\npermissions\n--persona\nneutral\n"
        );
        let value = |name: &str| {
            let variables = stand_in.recorded("variables");
            variables.lines().find_map(|line| {
                let (known, value) = line.split_once('=')?;
                // Windows' own name for PATH is Path.
                let same = known == name || cfg!(windows) && known.eq_ignore_ascii_case(name);
                same.then(|| value.to_owned())
            })
        };
        let home_text = home.to_str().unwrap();
        for (name, expected) in [
            ("HOME", home_text),
            ("USERPROFILE", home_text),
            ("PATH", crate::child_path().to_str().unwrap()),
            ("GENTLE_AI_TELEMETRY", "0"),
            ("GENTLE_AI_NO_SELF_UPDATE", "1"),
            ("GENTLE_AI_TODO_HOST", "gpui"),
            ("GENTLE_AI_ENGRAM_SETUP_MODE", "off"),
            ("GENTLE_AI_ENGRAM_BIN", "/opt/engram"),
        ] {
            assert_eq!(value(name).as_deref(), Some(expected), "{name}");
        }
        let removed = [
            "GENTLE_AI_HOME",
            "GENTLE_AI_PI_CONFIG_DIR",
            "CLAUDE_CONFIG_DIR",
            "CODEX_HOME",
            "GENTLE_AI_INSTALL_SCOPE",
            "ENGRAM_DATA_DIR",
            "CLAUDE_CODE_PLUGIN_CACHE_DIR",
        ];
        for name in removed {
            assert_eq!(value(name), None, "{name}");
        }
        assert_eq!(stand_in.recorded("cwd"), home.join("run").to_str().unwrap());
        assert_eq!(stand_in.recorded("stdin"), "");
        // Only gentle-ai's own files stay in the base.
        assert_eq!(names(&home), ["made"]);

        // Engram's own setup, all in that home too.
        std::fs::remove_dir_all(&home).unwrap();
        std::fs::create_dir(&home).unwrap();
        run(
            &stand_in.gentle_ai,
            Some((Path::new("/opt/engram"), "gentleman")),
            true,
            &home,
        )
        .unwrap();
        for name in removed.into_iter().chain(["GENTLE_AI_ENGRAM_SETUP_MODE"]) {
            assert_eq!(value(name), None, "{name}");
        }
        assert_eq!(value("HOME").as_deref(), Some(home_text));
        assert_eq!(value("GENTLE_AI_TODO_HOST").as_deref(), Some("gpui"));

        // To install Engram: only that, its release, and as apart from the
        // user's folders.
        let home = home.with_file_name("engram-install");
        std::fs::create_dir(&home).unwrap();
        run(&stand_in.gentle_ai, None, false, &home).unwrap();
        assert_eq!(
            stand_in.recorded("args"),
            "install\n--agent\nclaude-code\n--agent\nantigravity\n--component\nengram\n"
        );
        assert_eq!(value("HOME").as_deref(), home.to_str());
        assert_eq!(value("USERPROFILE").as_deref(), home.to_str());
        let given = [
            "GENTLE_AI_ENGRAM_BIN",
            "GENTLE_AI_CHANNEL",
            "GENTLE_AI_TODO_HOST",
        ];
        for name in removed.into_iter().chain(given) {
            assert_eq!(value(name), None, "{name}");
        }
    }

    #[test]
    fn a_failure_shows_the_end_of_the_output_and_removes_the_destination() {
        let stand_in = StandIn::new("fails");
        let lines: Vec<String> = (12..=30).map(|n| n.to_string()).collect();
        assert_eq!(
            stand_in.generate().unwrap_err().to_string(),
            format!(
                "gentle-ai 5.1.0 couldn't generate the harness:\n{}\nError: the state is locked",
                lines.join("\n")
            )
        );
        assert_eq!(
            names(&stand_in.dir),
            [
                "args",
                "cwd",
                &format!("fails{EXE_SUFFIX}"),
                "stdin",
                "variables"
            ]
        );
    }

    #[test]
    fn a_gentle_ai_that_cant_start_removes_the_destination() {
        let mut stand_in = StandIn::new("records");
        stand_in.gentle_ai.path = stand_in.dir.join("missing");
        assert_eq!(
            stand_in.generate().unwrap_err().to_string(),
            "gentle-ai 5.1.0 couldn't start, or didn't finish in 5 minutes."
        );
        assert_eq!(names(&stand_in.dir), [format!("records{EXE_SUFFIX}")]);
    }

    #[test]
    fn a_missing_engram_is_an_error() {
        let stand_in = StandIn::new("records");
        assert_eq!(
            base(
                &stand_in.gentle_ai,
                None,
                false,
                "gentleman",
                &stand_in.base
            )
            .unwrap_err()
            .to_string(),
            "The harness needs Engram, and none was found. Install Engram and try again."
        );
        assert_eq!(
            names(&stand_in.dir),
            ["base", &format!("records{EXE_SUFFIX}")]
        );
    }

    #[test]
    fn a_destination_with_files_is_left_as_it_was() {
        let stand_in = StandIn::new("records");
        std::fs::write(stand_in.base.join("notes"), "mine").unwrap();
        assert_eq!(
            stand_in.generate().unwrap_err().to_string(),
            format!(
                "{} must be empty to generate the harness in it.",
                dunce::canonicalize(&stand_in.base).unwrap().display()
            )
        );
        assert_eq!(
            names(&stand_in.dir),
            ["base", &format!("records{EXE_SUFFIX}")]
        );
        assert_eq!(names(&stand_in.base), ["notes"]);
    }

    /// Generates with this computer's Gentle Shell (`GENTLE_SHELL_BIN` picks
    /// another one) in `GENTLE_TEST_HARNESS_BASE`, an empty folder that is
    /// left there to look at.
    #[test]
    #[ignore = "runs the real gentle-ai"]
    fn live_base() {
        let destination = PathBuf::from(std::env::var_os("GENTLE_TEST_HARNESS_BASE").unwrap());
        let found = super::super::binaries::find(&std::env::temp_dir()).unwrap();
        println!("{found:?}");
        let destination = base(
            &found.gentle_ai,
            found.engram.as_deref(),
            found.engram_setup,
            found.persona,
            &destination,
        )
        .unwrap();

        let read = |path: &str| std::fs::read_to_string(destination.join(path)).unwrap();
        let prompt = read(".claude/CLAUDE.md");
        for block in ["persona", "engram-protocol", "orchestrator"] {
            assert!(
                prompt.contains(&format!("<!-- gentle-ai:{block} -->")),
                "{block}"
            );
        }
        let servers: serde_json::Value = serde_json::from_str(&read(".claude.json")).unwrap();
        let servers = servers["mcpServers"].as_object().unwrap();
        assert_eq!(servers.keys().collect::<Vec<_>>(), ["engram"]);
        assert!(destination.join(".gemini/config/rules").is_dir());
        assert!(!destination.join("run").exists());
    }
}
