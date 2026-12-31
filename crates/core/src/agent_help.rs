//! What a session on another agent than Gentle Shell needs before it can
//! work, its program or the user signed in to it, and what that program says
//! while somebody signs in or installs it.

use std::sync::LazyLock;

use regex::Regex;

/// What is missing, read from why the session failed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Need {
    /// Its program isn't on the machine the session runs on.
    Install,
    /// Nobody signed in.
    SignIn,
    /// Somebody else to run it: it refuses to work as root.
    NormalUser,
}

/// What `why`, the failure of a session on the agent whose program is
/// `program`, asks for. The words are those of `agent-rpc` (`pi-rpc`), and of
/// the one of an older server.
pub fn need(program: &str, why: &str) -> Option<Need> {
    if why.contains(&format!("{program} was not found on your PATH")) {
        return Some(Need::Install);
    }
    if program == "claude" && why.contains("cannot be used with root/sudo privileges") {
        return Some(Need::NormalUser);
    }
    let said: &[&str] = match program {
        "claude" => &["Claude isn't signed in", "`claude auth login`"],
        "agy" => &["Antigravity isn't signed in"],
        _ => &[],
    };
    let signed_out = said.iter().any(|said| why.contains(said));
    signed_out.then_some(Need::SignIn)
}

/// The maker's own way to install `program` on `os` (`std::env::consts::OS`);
/// `None` where it has none. The Windows ones are for cmd.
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

/// The page to open when `url` can be the one where the user of `program` signs
/// in: https, on a site of its maker. As it was read here, and only when there
/// is one way to read it: who opens it could take another site from it.
pub fn page_to_open(program: &str, url: &str) -> Option<String> {
    let sites: &[&str] = match program {
        "claude" => &["claude.ai", "claude.com", "anthropic.com"],
        "agy" => &["google.com"],
        _ => &[],
    };
    if url.contains(|c: char| c == '\\' || c.is_whitespace() || c.is_control()) {
        return None;
    }
    let url = url::Url::parse(url).ok()?;
    let plain = url.username().is_empty() && url.password().is_none() && url.port().is_none();
    let host = url.host_str().unwrap_or_default();
    let is_theirs = |site: &&str| {
        let under = host.strip_suffix(site);
        under.is_some_and(|under| under.is_empty() || under.ends_with('.'))
    };
    let is_page = url.scheme() == "https" && plain && sites.iter().any(is_theirs);
    is_page.then(|| url.into())
}

/// The page to sign in to `program`: the first of its maker's in what it has
/// `said`, in a link of the terminal or in the text. One that `said` ends with
/// counts only when it is `whole`: the rest of it can be on its way.
pub fn sign_in_page(program: &str, said: &str, whole: bool) -> Option<String> {
    said.match_indices("https://").find_map(|(at, _)| {
        let rest = &said[at..];
        let ends = |c: char| c.is_whitespace() || c.is_control() || "\"'<>`".contains(c);
        let end = rest.find(ends).or(whole.then_some(rest.len()))?;
        let url = rest[..end].trim_end_matches(['.', ',', ';', ')', ']']);
        page_to_open(program, url)
    })
}

/// `said` without colors, links and the like of a terminal.
pub fn plain(said: &str) -> String {
    static CODES: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"\x1b\[[0-9;?]*[ -/]*[@-~]|\x1b\][^\x07\x1b]*(\x07|\x1b\\)?").unwrap()
    });
    CODES.replace_all(said, "").into_owned()
}

/// The last line of `said` with something in it, to say why a program failed:
/// without addresses.
pub fn last_line(said: &str) -> Option<String> {
    static ADDRESS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)https?://\S*").unwrap());
    const LONGEST: usize = 300;
    let said = plain(said);
    let lines = said.split(['\n', '\r']).rev();
    lines
        .map(|line| {
            let line = ADDRESS.replace_all(line, "");
            line.trim().chars().take(LONGEST).collect::<String>()
        })
        .find(|line| !line.is_empty())
}

/// A `line` of an installer as the app shows it: without the `?` that Windows'
/// console writes for a symbol it doesn't have, and none when it only says how
/// to put the program on a terminal's PATH. The app finds it without that.
pub fn installer_line(line: &str) -> Option<&str> {
    const FOR_A_TERMINAL: [&str; 3] = [
        "in your active PATH",
        "restart your active terminal session",
        "export PATH=",
    ];
    if FOR_A_TERMINAL.iter().any(|advice| line.contains(advice)) {
        return None;
    }
    Some(line.strip_prefix("? ").unwrap_or(line))
}

/// Whether `line` has a part of `code` that tells of it: 6 characters in a row,
/// in any case, or all of a shorter one.
pub fn has_code(line: &str, code: &str) -> bool {
    let letters = |text: &str| text.to_lowercase().chars().collect::<Vec<_>>();
    let (line, code) = (letters(line), letters(code));
    let run = code.len().min(6);
    run > 0 && (code.windows(run)).any(|part| line.windows(run).any(|it| it == part))
}

/// Whether `said` ends with a question for the code, on a line left open. More
/// is left open than questions: "Verifying the code...".
pub fn asks_for_code(said: &str) -> bool {
    let said = plain(said).to_lowercase();
    let line = said.rsplit(['\n', '\r']).next().unwrap_or_default().trim();
    line.contains("paste")
        || line.ends_with(['>', ':', '?'])
        || line.contains("code") && !line.ends_with(['.', '…'])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_failure_says_what_the_agent_needs() {
        let missing = "agent-rpc: claude was not found on your PATH: install Claude Code first";
        assert_eq!(need("claude", missing), Some(Need::Install));
        assert_eq!(need("agy", missing), None);
        for (program, why) in [
            (
                "claude",
                "Claude isn't signed in. Sign in, then send your message again.",
            ),
            (
                "agy",
                "agent-rpc: Antigravity isn't signed in. Sign in, then send your message again.\n",
            ),
            // An older server's.
            (
                "claude",
                "Not logged in · Please run /login\nRun `claude auth login` in a terminal.",
            ),
            (
                "agy",
                "Antigravity isn't signed in. Run this in a terminal and try again: agy acp",
            ),
        ] {
            assert_eq!(need(program, why), Some(Need::SignIn), "{why}");
        }
        let as_root = "Claude ended: --dangerously-skip-permissions cannot be used with \
            root/sudo privileges for security reasons";
        assert_eq!(need("claude", as_root), Some(Need::NormalUser));
        assert_eq!(need("agy", as_root), None);
        assert_eq!(need("claude", "Overloaded"), None);
        assert_eq!(need("agy", "Claude isn't signed in"), None);
    }

    #[test]
    fn only_a_page_of_the_maker_signs_in() {
        for (program, url) in [
            ("claude", "https://claude.ai/oauth/authorize?code=true"),
            ("claude", "https://platform.claude.com/x"),
            ("agy", "https://accounts.google.com/o/oauth2/auth?a=b"),
        ] {
            assert_eq!(page_to_open(program, url).as_deref(), Some(url));
        }
        let read = page_to_open("claude", "https:CONSOLE.anthropic.com");
        assert_eq!(read.as_deref(), Some("https://console.anthropic.com/"));
        for (program, url) in [
            ("claude", "http://claude.ai/oauth"),
            ("claude", "https://accounts.google.com/"),
            ("agy", "https://claude.ai/"),
            ("claude", "https://notclaude.ai/"),
            ("claude", "https://claude.ai.example.com/"),
            ("claude", "https://claude.ai@example.com/"),
            ("claude", "https://user:x@claude.ai/"),
            ("claude", "https://claude.ai:8443/"),
            ("claude", "https://example.com\\@claude.ai/"),
            ("claude", "https://claude.ai\\@example.com/x"),
            ("claude", "https://claude.ai/a\\b"),
            ("claude", " https://claude.ai/"),
            ("claude", "https://claude.ai/a\tb"),
            ("claude", "https://claude.ai/\u{a0}"),
            ("claude", "file:///claude.ai"),
            ("other", "https://claude.ai/"),
        ] {
            assert_eq!(page_to_open(program, url), None, "{url}");
        }
    }

    #[test]
    fn the_page_is_found_wherever_it_is() {
        let page = "https://claude.ai/oauth/authorize?code=true&state=a-b";
        for said in [
            format!("If the browser didn't open, visit: {page}\n"),
            format!("\x1b]8;;{page}\x07click here\x1b]8;;\x07\n"),
            format!("\x1b]8;;{page}\x1b\\{page}\x1b]8;;\x1b\\"),
            format!("visit \x1b[36m{page}\x1b[39m."),
            format!("help: https://example.com/docs and http://claude.ai/x, then <{page}>"),
        ] {
            assert_eq!(
                sign_in_page("claude", &said, false).as_deref(),
                Some(page),
                "{said:?}"
            );
        }
        // Its end isn't there yet, or there is no more to come.
        let cut = format!("visit: {page}");
        assert_eq!(sign_in_page("claude", &cut, false), None);
        assert_eq!(sign_in_page("claude", &cut, true).as_deref(), Some(page));
        assert_eq!(
            sign_in_page("claude", "http://claude.ai/x https://evil.test/ ", true),
            None
        );
    }

    #[test]
    fn the_last_line_has_no_address() {
        for (said, line) in [
            ("one\n\x1b[31mtwo\x1b[0m\n\n", Some("two")),
            ("Loading\rNot now", Some("Not now")),
            (
                "See https://claude.ai/x?code=abc for more",
                Some("See  for more"),
            ),
            (" \n\x1b[0m\n", None),
        ] {
            assert_eq!(last_line(said).as_deref(), line, "{said:?}");
        }
    }

    #[test]
    fn an_installer_shows_without_what_only_a_terminal_needs() {
        for (line, shown) in [
            // A Windows console without the symbol writes this in its place.
            ("? Installation complete!", Some("Installation complete!")),
            // The app finds the program without any of this.
            (
                "Please restart your active terminal session, or add it manually if needed.",
                None,
            ),
            (
                "Note: The binary is installed, but it is not in your active PATH. Please \
                 follow the instructions above to add it, then restart your terminal session.",
                None,
            ),
            (
                r#"echo 'export PATH="/me/.local/bin:$PATH"' >> ~/.zshrc && source ~/.zshrc"#,
                None,
            ),
        ] {
            assert_eq!(installer_line(line), shown, "{line}");
        }
        for line in [
            "✅ Installation complete!",
            "Continue?",
            "Write Error: Permission denied when attempting to create /me/.local/bin.",
            "Error: C:\\agy is not a valid PATH entry",
        ] {
            assert_eq!(installer_line(line), Some(line));
        }
    }

    #[test]
    fn a_part_of_the_code_is_found_in_any_case() {
        let code = "abcDEF123#state-456";
        for line in ["Bad ABCdef", "(state-4)", "x3#stat"] {
            assert!(has_code(line, code), "{line}");
        }
        assert!(!has_code("abcde stat- No network", code));
        assert!(has_code("no such 123", "123") && !has_code("anything", ""));
        // An address holds it escaped, and the program may say it so or not.
        let address = "http://localhost:1/?code=4%2F0AbCdEfGh&scope=x";
        assert!(has_code("no such grant 4/0AbCdEfGh", address));
    }

    #[test]
    fn only_a_question_asks_for_the_code() {
        for said in [
            "Not good.\nPaste it here",
            "Enter the code",
            "\x1b[1mTry again:\x1b[0m ",
            "> ",
        ] {
            assert!(asks_for_code(said), "{said:?}");
        }
        for said in [
            "Verifying...",
            "Checking the code…",
            "Paste:\nOne moment",
            "Paste:\n",
            "",
        ] {
            assert!(!asks_for_code(said), "{said:?}");
        }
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
