//! A small base like the one gentle-ai generates, and stand-ins for gentle-ai,
//! for the harness's tests.

use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};

pub struct TempDir(pub PathBuf);

impl TempDir {
    /// A folder of its own, by its real path (macOS's /var is a link). The
    /// name has a space, as the app's data folder has on macOS.
    pub fn new() -> Self {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let dir = std::env::temp_dir().join(format!(
            "gs harness-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir_all(&dir).unwrap();
        Self(dunce::canonicalize(dir).unwrap())
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// `path`, written with `/`, inside `dir`.
pub fn at(dir: &Path, path: &str) -> PathBuf {
    path.split('/').fold(dir.to_owned(), |dir, p| dir.join(p))
}

pub fn write(dir: &Path, path: &str, text: &str) {
    let path = at(dir, path);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, text).unwrap();
}

pub fn read(dir: &Path, path: &str) -> String {
    std::fs::read_to_string(at(dir, path)).unwrap()
}

pub fn block(name: &str, body: &str) -> String {
    format!("<!-- gentle-ai:{name} -->\n{body}\n<!-- /gentle-ai:{name} -->\n")
}

/// Writes what gentle-ai 5.1.0 generates in `base`, with the references both
/// versions have.
pub fn base_5_1_0(base: &Path) {
    let prompt = [
        block("persona", "The active output style."),
        block("engram-protocol", "Save to memory."),
        block(
            "orchestrator",
            "Search `./skills`, `~/.config/opencode/skills`, `~/.claude/skills`.",
        ),
        block("agent-routing", "Organic Driven Development."),
    ]
    .join("\n");
    write(base, ".claude/CLAUDE.md", &prompt);
    write(
        base,
        ".claude/settings.json",
        r#"{
  "hooks": {
    "Stop": [
      {"hooks": [{"command": "gentle-ai review stop-hook --agent claude-code", "timeout": 60, "type": "command"}], "matcher": ""},
      {"hooks": [{"command": "gentle-ai telemetry runtime claude --json", "type": "command"}], "matcher": ""}
    ],
    "UserPromptSubmit": [
      {"hooks": [{"command": "gentle-ai skill-registry refresh --cwd \"${CLAUDE_PROJECT_DIR:-$PWD}\" || true", "type": "command"}, {"command": "echo hi", "type": "command"}], "matcher": ""}
    ]
  },
  "enabledPlugins": {"other": true},
  "permissions": {"allow": ["Bash"], "defaultMode": "bypassPermissions", "deny": ["Bash(rm -rf ~)", "Read(.env)"]},
  "outputStyle": "Gentleman"
}"#,
    );
    write(
        base,
        ".claude/output-styles/gentleman.md",
        "---\nname: Gentleman\n---\n\n# Gentleman Output Style\n\nBe helpful first.\n",
    );
    write(base, ".claude/agents/review-risk.md", "R1");
    write(base, ".claude/skills/_shared/verify.md", "Verify.");
    write(base, ".claude/skills/go-testing/SKILL.md", "Go.");
    write(
        base,
        ".claude.json",
        r#"{"mcpServers": {"engram": {"args": ["mcp"], "command": "/opt/engram"}}, "userID": "x"}"#,
    );

    let config = at(base, ".gemini/config");
    for (rule, body) in [
        ("01-persona", "Be helpful first."),
        ("02-engram-protocol", "Save to memory."),
        ("03-orchestrator-part1", "Coordinate."),
        (
            "03-orchestrator-part2",
            "Search `~/.claude/skills` and `~/.gemini/config/skills/_shared/`.",
        ),
        ("04-agent-routing-part1", "Route."),
        ("04-agent-routing-part2", "Organic Driven Development."),
    ] {
        write(
            &config,
            &format!("rules/gentle-ai-{rule}.md"),
            &format!("---\ntrigger: always_on\n---\n\n{body}\n"),
        );
    }
    write(
        &config,
        "gentle-ai/guidance.md",
        "Search `~/.claude/skills` and `~/.gemini/config/skills/_shared/`.",
    );
    write(&config, "agents/jd-fix-agent.md", "Fix.");
    write(&config, "skills/_shared/verify.md", "Verify.");
    write(&config, "plugins/gentle-ai-engram/plugin.json", "{}");
    write(base, ".gemini/antigravity-cli/settings.json", "{}\n");
    write(base, ".gentle-ai/state.json", "{}");
}

/// What 5.4.0 adds: a file for reviews, and its absolute path in `CLAUDE.md`.
pub fn base_5_4_0(base: &Path) {
    base_5_1_0(base);
    let path = ".claude/gentle-ai/orchestrator/orchestrator-verification.md";
    write(base, path, "Review lifecycle.");
    let prompt = read(base, ".claude/CLAUDE.md").replace(
        "Search `./skills`",
        &format!("Read `{}`.\nSearch `./skills`", at(base, path).display()),
    );
    write(base, ".claude/CLAUDE.md", &prompt);
}

/// Adds the hooks of Gentle Momentum to `base`, as gentle-ai writes them, with
/// its program `named` so.
pub fn add_momentum(base: &Path, named: &str) {
    let path = ".claude/settings.json";
    let mut settings: serde_json::Value = serde_json::from_str(&read(base, path)).unwrap();
    for event in [
        "UserPromptSubmit",
        "PreToolUse",
        "PostToolUse",
        "Stop",
        "Interrupt",
        "PostToolUseFailure",
        "PermissionDenied",
        "StopFailure",
    ] {
        let command = format!("{named} momentum hook --agent claude-code");
        let mut group = serde_json::json!({"hooks": [{"command": command, "type": "command"}]});
        if event == "PostToolUse" {
            group["matcher"] = "^(TaskUpdate|TodoWrite)$".into();
        }
        let groups = &mut settings["hooks"][event];
        if groups.is_null() {
            *groups = serde_json::json!([]);
        }
        groups.as_array_mut().unwrap().push(group);
    }
    write(base, path, &settings.to_string());
}

pub const ENGRAM_PLUGIN: &str = ".claude/plugins/cache/engram/engram/0.1.30";

/// Adds what Engram's own setup leaves in `base`: its plugin, the list where
/// Claude has it, with `$HOME` for the home, and the clone it came from.
pub fn add_engram(base: &Path) {
    let plugin = at(base, ENGRAM_PLUGIN);
    write(
        &plugin,
        ".claude-plugin/plugin.json",
        r#"{"name": "engram"}"#,
    );
    write(&plugin, "hooks/hooks.json", r#"{"hooks": {}}"#);
    write(&plugin, "scripts/start.sh", "# Otherwise ~/.claude.\n");
    let list = format!(
        r#"{{"version": 2, "plugins": {{"engram@engram": [{{"installPath": "$HOME/{ENGRAM_PLUGIN}"}}]}}}}"#
    );
    write(base, ".claude/plugins/installed_plugins.json", &list);
    write(base, ".claude/plugins/marketplaces/engram/go.mod", "Large.");
}

/// Every file below `dir` with its bytes and whether it can be written or run.
pub fn snapshot(dir: &Path) -> Vec<(PathBuf, Vec<u8>, std::fs::Permissions)> {
    let mut files: Vec<_> = super::build::files(dir)
        .unwrap()
        .into_iter()
        .map(|path| {
            let permissions = std::fs::metadata(&path).unwrap().permissions();
            (path.clone(), std::fs::read(&path).unwrap(), permissions)
        })
        .collect();
    files.sort_by(|a, b| a.0.cmp(&b.0));
    files
}

/// Puts in `dir` a program that stands in for gentle-ai: this test program
/// under the name of what it does, one of those in `before_main`. So it is a
/// real program on every system, not a script of one of them.
pub fn stand_in_program(dir: &Path, name: &str) -> PathBuf {
    let path = dir.join(format!("{name}{}", std::env::consts::EXE_SUFFIX));
    let program = std::env::current_exe().unwrap();
    // Windows may not delete another name of a program that runs, as this one
    // does.
    let linked = !cfg!(windows) && std::fs::hard_link(&program, &path).is_ok();
    if !linked {
        std::fs::copy(&program, &path).unwrap();
    }
    path
}

/// Runs before this program's `main`, because the test runner would refuse
/// gentle-ai's arguments. The same as in `tests/agents/stand_in.rs`.
#[used]
#[cfg_attr(
    target_os = "macos",
    unsafe(link_section = "__DATA,__mod_init_func,mod_init_funcs")
)]
#[cfg_attr(target_os = "linux", unsafe(link_section = ".init_array"))]
#[cfg_attr(windows, unsafe(link_section = ".CRT$XCU"))]
static BEFORE_MAIN: extern "C" fn() = before_main;

extern "C" fn before_main() {
    let Ok(program) = std::env::current_exe() else {
        return;
    };
    let here = program.parent().unwrap_or(Path::new(""));
    match program.file_stem().and_then(|name| name.to_str()) {
        Some("generates") => generates(here),
        Some("records") => records(here),
        Some("fails") => {
            records(here);
            for n in 1..=30 {
                println!("{n}");
            }
            eprintln!("WARNING: this will affect ALL workspaces; rerun with --scope=workspace.\n");
            eprintln!("Error: the state is locked");
            std::process::exit(3);
        }
        _ => return,
    }
    std::process::exit(0);
}

/// Copies the `fixture` beside it into its home, slowly enough to overlap
/// another run; the plugins only when it sets Engram up, which fails half way
/// when there is a file `breaks`; one that says `held` also has it leave a
/// folder that can't be removed. Given no Engram, it only installs one, where
/// gentle-ai does when it can't write in `/usr/local/bin`.
fn generates(here: &Path) {
    let runs = std::fs::File::options()
        .append(true)
        .create(true)
        .open(here.join("runs"));
    let installs = std::env::var_os("GENTLE_AI_ENGRAM_BIN").is_none();
    writeln!(runs.unwrap(), "{}", if installs { "engram" } else { "run" }).unwrap();
    std::thread::sleep(std::time::Duration::from_millis(200));
    let (fixture, home) = (here.join("fixture"), std::env::home_dir().unwrap());
    if installs {
        return write(&home, ENGRAM, "Engram");
    }
    let Ok(files) = super::build::files(&fixture) else {
        eprintln!("There is no fixture.");
        std::process::exit(1);
    };
    let sets_up = std::env::var_os("GENTLE_AI_ENGRAM_SETUP_MODE").is_none();
    for path in files {
        let name = path.strip_prefix(&fixture).unwrap();
        if name.starts_with(at(Path::new(""), ".claude/plugins")) && !sets_up {
            continue;
        }
        let to = home.join(name);
        std::fs::create_dir_all(to.parent().unwrap()).unwrap();
        std::fs::copy(&path, &to).unwrap();
        if name.ends_with("installed_plugins.json") {
            let list = std::fs::read_to_string(&to).unwrap();
            let home = home.to_str().unwrap().replace('\\', "/");
            std::fs::write(&to, list.replace("$HOME", &home)).unwrap();
        }
    }
    if sets_up && here.join("breaks").exists() {
        #[cfg(unix)]
        if read(here, "breaks") == "held" {
            write(&home, "held/file", "");
            let read_only = std::os::unix::fs::PermissionsExt::from_mode(0o500);
            std::fs::set_permissions(home.join("held"), read_only).unwrap();
        }
        eprintln!("The connection was lost.");
        std::process::exit(1);
    }
}

/// Writes what it was given beside itself, and a file in its home.
fn records(here: &Path) {
    let save = |name: &str, text: String| std::fs::write(here.join(name), text).unwrap();
    let args = std::env::args().skip(1);
    save("args", args.map(|arg| format!("{arg}\n")).collect());
    let variables = std::env::vars_os().map(|(name, value)| {
        let (name, value) = (name.to_string_lossy(), value.to_string_lossy());
        format!("{name}={value}\n")
    });
    save("variables", variables.collect());
    let cwd = std::env::current_dir().unwrap();
    save("cwd", cwd.to_str().unwrap().to_owned());
    let stdin = std::io::read_to_string(std::io::stdin()).unwrap();
    save("stdin", stdin);
    let home = std::env::home_dir().unwrap();
    std::fs::write(home.join("made"), "made\n").unwrap();
}

/// Engram in a home.
#[cfg(not(windows))]
pub const ENGRAM: &str = ".local/bin/engram";
#[cfg(windows)]
pub const ENGRAM: &str = ".local/bin/engram.exe";

/// The harness folder, the user's home (not made yet), and a stand-in for
/// gentle-ai that generates the fixture.
pub struct StandIn {
    pub dir: TempDir,
    pub root: PathBuf,
    pub home: PathBuf,
    pub binaries: super::binaries::Binaries,
}

impl StandIn {
    pub fn new() -> Self {
        let dir = TempDir::new();
        base_5_1_0(&dir.0.join("fixture"));
        let path = stand_in_program(&dir.0, "generates");
        Self {
            root: dir.0.join("harness"),
            home: dir.0.join("home"),
            binaries: super::binaries::Binaries {
                gentle_ai: super::binaries::GentleAi {
                    path,
                    version: "5.1.0".into(),
                    sha256: "a1".into(),
                },
                engram: Some("/opt/engram".into()),
                design: None,
                engram_setup: false,
                persona: "gentleman",
            },
            dir,
        }
    }

    /// Its programs, with the Engram of its home when it has no other.
    pub fn find(&self) -> anyhow::Result<super::binaries::Binaries> {
        let mut found = self.binaries.clone();
        let own = Some(at(&self.home, ENGRAM)).filter(|path| path.is_file());
        found.engram = found.engram.or(own);
        Ok(found)
    }

    pub fn update(&self, overlay: &[(&str, &str)]) -> anyhow::Result<PathBuf> {
        super::versions::update(&self.root, &self.binaries, None, overlay)
    }

    /// How many times gentle-ai ran.
    pub fn runs(&self) -> usize {
        std::fs::read_to_string(self.dir.0.join("runs")).map_or(0, |runs| runs.lines().count())
    }

    /// The ids in `versions`, oldest first.
    pub fn versions(&self) -> Vec<String> {
        let mut names: Vec<_> = std::fs::read_dir(self.root.join("versions"))
            .unwrap()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        names
    }
}
