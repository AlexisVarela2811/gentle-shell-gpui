//! What a session on another agent than Gentle Shell needs before it can
//! work: its program, or the user signed in to it.

/// What is missing, read from why the session failed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Need {
    /// Its program isn't on the machine the session runs on.
    Install,
    /// Nobody signed in; the command that does.
    SignIn(String),
}

/// What `why`, the failure of a session on the agent whose program is
/// `program`, asks for. The words are those of `agent-rpc` (`pi-rpc`).
pub fn need(program: &str, why: &str) -> Option<Need> {
    if why.contains(&format!("{program} was not found on your PATH")) {
        return Some(Need::Install);
    }
    // Antigravity's says its own folders, so the command is its.
    let given = why
        .lines()
        .filter(|line| line.contains("isn't signed in."))
        .find_map(|line| Some(line.split_once("try again: ")?.1.trim()));
    let claude = why
        .contains("`claude auth login`")
        .then_some("claude auth login");
    given.or(claude).map(|command| Need::SignIn(command.into()))
}

/// The maker's own way to install `program` on `os` (`std::env::consts::OS`);
/// `None` where it has none. The Windows ones work both in cmd and in
/// PowerShell, whichever the terminal opens.
pub fn install_command(program: &str, os: &str) -> Option<&'static str> {
    Some(match (program, os) {
        ("claude", "macos" | "linux") => "curl -fsSL https://claude.ai/install.sh | bash",
        ("claude", "windows") => {
            r#"powershell -ExecutionPolicy Bypass -Command "irm https://claude.ai/install.ps1 | iex""#
        }
        ("agy", "macos" | "linux") => "curl -fsSL https://antigravity.google/cli/install.sh | bash",
        ("agy", "windows") => {
            r#"powershell -ExecutionPolicy Bypass -Command "irm https://antigravity.google/cli/install.ps1 | iex""#
        }
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_failure_says_what_the_agent_needs() {
        let missing = "agent-rpc: claude was not found on your PATH: install Claude Code first";
        assert_eq!(need("claude", missing), Some(Need::Install));
        assert_eq!(need("agy", missing), None);
        let login = "Not logged in · Please run /login\nRun `claude auth login` in a terminal, \
                     then send your message again.";
        let sign_in = |command: &str| Some(Need::SignIn(command.into()));
        assert_eq!(need("claude", login), sign_in("claude auth login"));
        // On Windows too, with its separators and drive.
        for dir in ["/home/me/state/gemini", r"C:\Users\me\state\gemini"] {
            let command = format!(r#"agy acp --login --gemini-dir "{dir}" --app-data-dir "../a""#);
            let why = format!(
                "agent-rpc: Antigravity isn't signed in. Run this in a terminal and try again: {command}\n"
            );
            assert_eq!(need("agy", &why), sign_in(&command));
        }
        assert_eq!(need("claude", "Overloaded"), None);
    }

    #[test]
    fn each_system_installs_with_its_own_command() {
        for program in ["claude", "agy"] {
            for os in ["macos", "linux"] {
                assert!(
                    install_command(program, os)
                        .unwrap()
                        .ends_with(".sh | bash")
                );
            }
            let windows = install_command(program, "windows").unwrap();
            assert!(windows.starts_with("powershell ") && windows.contains(".ps1"));
            assert_eq!(install_command(program, "freebsd"), None);
        }
    }
}
