//! Programs come only from absolute folders of the PATH (#1509): an empty or
//! relative entry would be searched in the folder a program runs in, the
//! project, where any repository can put a `gentle-shell` or a `node`.
#![cfg(unix)]

use std::os::unix::fs::PermissionsExt as _;
use std::path::{Path, PathBuf};
use std::process::Command;

/// Set in the copy of this test program that has the PATH under test: the
/// scratch folder.
const CHILD: &str = "PI_RPC_TEST_SEARCH_PATH";

struct Scratch(PathBuf);

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn scratch(name: &str) -> Scratch {
    let root = std::env::temp_dir().join(format!("pi-rpc-search-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(root.join("home")).unwrap();
    Scratch(root)
}

fn program(file: PathBuf, script: &str) {
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(&file, format!("#!/bin/sh\n{script}\n")).unwrap();
    std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o755)).unwrap();
}

/// Run the test `name` alone in a copy of this program, with `path` as the
/// PATH it inherits and `login` as its login shell's.
fn run_with(name: &str, root: &Path, path: &str, login: &str) {
    let shell = root.join("login-shell");
    program(
        shell.clone(),
        &format!("printf '__GENTLE_PATH_START__%s__GENTLE_PATH_END__' '{login}'"),
    );
    let out = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", name, "--nocapture"])
        .env(CHILD, root)
        .env("HOME", root.join("home"))
        .env("SHELL", shell)
        .env("PATH", path)
        .env_remove("GOBIN")
        .env_remove("GOPATH")
        .env_remove("GENTLE_SHELL_BIN")
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "PATH={path:?}, login PATH={login:?}:\n{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
}

#[test]
fn a_project_never_supplies_the_launcher_or_node() {
    if let Some(root) = std::env::var_os(CHILD).map(PathBuf::from) {
        let project = root.join("project");
        let inside = |file: &Path| file.starts_with(&project);
        if let Ok(spec) = pi_rpc::resolve_backend(&project) {
            assert!(!inside(&spec.program), "ran {}", spec.program.display());
        }
        if let Ok(node) = pi_rpc::resolve_node(&project) {
            assert!(!inside(&node), "ran {}", node.display());
        }
        // Agents and tools get only folders that mean the same everywhere.
        let path = pi_rpc::child_path();
        assert!(!path.is_empty(), "an empty PATH is the folder it runs in");
        for dir in std::env::split_paths(&path) {
            assert!(dir.is_absolute(), "{dir:?} in {path:?}");
        }
        return;
    }
    let scratch = scratch("project");
    for dir in ["", "tools", "~/bin"] {
        for name in ["gentle-shell", "node"] {
            program(scratch.0.join("project").join(dir).join(name), "exit 0");
        }
    }
    let run = |path: &str, login: &str| {
        run_with(
            "a_project_never_supplies_the_launcher_or_node",
            &scratch.0,
            path,
            login,
        );
    };
    for path in [
        "",
        ".",
        "./tools",
        "tools",
        ":/usr/bin",
        "/usr/bin::/bin",
        "/usr/bin:",
        "~/bin",
    ] {
        run(path, "/usr/bin");
        run("/usr/bin", path);
        run(path, path);
    }
}

/// With no folder to search, the system's: the one of the agents' installers,
/// which is always there, doesn't stand for them.
#[test]
fn a_path_without_folders_is_the_systems() {
    if let Some(root) = std::env::var_os(CHILD).map(PathBuf::from) {
        let dirs: Vec<PathBuf> = std::env::split_paths(&pi_rpc::child_path()).collect();
        let local = root.join("home/.local/bin");
        assert_eq!(dirs, [PathBuf::from("/usr/bin"), "/bin".into(), local]);
        return;
    }
    let scratch = scratch("none");
    run_with(
        "a_path_without_folders_is_the_systems",
        &scratch.0,
        ".",
        ".",
    );
}

/// Entries around the relative ones keep their order, and `~`, which only
/// some programs expand, is the home for all of them.
#[test]
fn absolute_and_home_entries_are_still_searched() {
    if let Some(root) = std::env::var_os(CHILD).map(PathBuf::from) {
        let spec = pi_rpc::resolve_backend(&root.join("project")).unwrap();
        assert_eq!(spec.program, root.join("home/bin/gentle-shell"));
        let (_, path) = spec.env.iter().find(|(key, _)| key == "PATH").unwrap();
        let dirs: Vec<PathBuf> = std::env::split_paths(path).collect();
        assert_eq!(
            dirs[..3],
            [root.join("first"), root.join("home/bin"), root.join("last")]
        );
        return;
    }
    let scratch = scratch("absolute");
    let root = scratch.0.display();
    program(scratch.0.join("home/bin/gentle-shell"), "exit 0");
    program(scratch.0.join("last/gentle-shell"), "exit 0");
    run_with(
        "absolute_and_home_entries_are_still_searched",
        &scratch.0,
        "/usr/bin:/bin",
        &format!("{root}/first:.:~/bin::{root}/last"),
    );
}

/// A program the app starts by its name (`git`, in the project's folder) is
/// searched on the PATH the app inherited.
#[test]
fn a_project_never_supplies_a_program_started_by_name() {
    const TOOL: &str = "gentle-planted-tool";
    if let Some(root) = std::env::var_os(CHILD).map(PathBuf::from) {
        // This copy too: macOS searches a relative entry in the folder of
        // whoever starts the program.
        std::env::set_current_dir(root.join("project")).unwrap();
        let run = || {
            pi_rpc::command(TOOL)
                .current_dir(root.join("project"))
                .status()
        };
        assert!(run().is_ok(), "the entry under test finds it");
        // SAFETY: nothing else in this copy reads or writes the environment.
        unsafe { pi_rpc::drop_relative_path_entries() };
        assert!(run().is_err(), "ran the project's");
        let git = pi_rpc::command("sh").args(["-c", "exit 0"]).status();
        assert!(git.unwrap().success(), "absolute entries stay");
        return;
    }
    let scratch = scratch("name");
    program(scratch.0.join("project").join(TOOL), "exit 0");
    for path in ["/usr/bin:/bin:", ".:/usr/bin:/bin", "."] {
        run_with(
            "a_project_never_supplies_a_program_started_by_name",
            &scratch.0,
            path,
            "/usr/bin:/bin",
        );
    }
}
