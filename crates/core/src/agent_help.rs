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
}

/// What `why`, the failure of a session on the agent whose program is
/// `program`, asks for. The words are those of `agent-rpc` (`pi-rpc`), and of
/// the one of an older server.
pub fn need(program: &str, why: &str) -> Option<Need> {
    if why.contains(&format!("{program} was not found on your PATH")) {
        return Some(Need::Install);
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

/// Whether `url` can be the page where the user of `program` signs in: https,
/// on a site of its maker.
pub fn is_sign_in_page(program: &str, url: &str) -> bool {
    let sites: &[&str] = match program {
        "claude" => &["claude.ai", "claude.com", "anthropic.com"],
        "agy" => &["google.com"],
        _ => &[],
    };
    let Ok(url) = url::Url::parse(url) else {
        return false;
    };
    let plain = url.username().is_empty() && url.password().is_none() && url.port().is_none();
    let host = url.host_str().unwrap_or_default();
    let is_theirs = |site: &&str| {
        let under = host.strip_suffix(site);
        under.is_some_and(|under| under.is_empty() || under.ends_with('.'))
    };
    url.scheme() == "https" && plain && sites.iter().any(is_theirs)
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
        is_sign_in_page(program, url).then(|| url.to_string())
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
/// without addresses, nor any part of the `codes` it was given.
pub fn last_line(said: &str, codes: &[String]) -> Option<String> {
    static ADDRESS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)https?://\S*").unwrap());
    const LONGEST: usize = 300;
    let said = plain(said);
    let lines = said.split(['\n', '\r']).rev();
    lines
        .map(|line| {
            let mut line = ADDRESS.replace_all(line, "").into_owned();
            for code in codes {
                // An address holds it escaped, and the program may say it both
                // ways or only a part.
                let unescaped = code.replace("%2F", "/").replace("%2f", "/");
                let mut parts: Vec<&str> = [code.as_str(), &unescaped]
                    .into_iter()
                    .flat_map(|code| {
                        code.split(|c: char| !c.is_alphanumeric() && !"-_".contains(c))
                    })
                    .filter(|part| part.len() > 5)
                    .collect();
                parts.extend([code.as_str()].iter().filter(|code| !code.is_empty()));
                parts.sort_by_key(|part| std::cmp::Reverse(part.len()));
                for part in parts {
                    line = line.replace(part, "…");
                }
            }
            line.trim().chars().take(LONGEST).collect::<String>()
        })
        .find(|line| !line.is_empty())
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
        assert_eq!(need("claude", "Overloaded"), None);
        assert_eq!(need("agy", "Claude isn't signed in"), None);
    }

    #[test]
    fn only_a_page_of_the_maker_signs_in() {
        for (program, url) in [
            ("claude", "https://claude.ai/oauth/authorize?code=true"),
            ("claude", "https://platform.claude.com/x"),
            ("claude", "https://CONSOLE.anthropic.com/"),
            ("agy", "https://accounts.google.com/o/oauth2/auth?a=b"),
        ] {
            assert!(is_sign_in_page(program, url), "{url}");
        }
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
            ("claude", "file:///claude.ai"),
            ("other", "https://claude.ai/"),
        ] {
            assert!(!is_sign_in_page(program, url), "{url}");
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
    fn the_last_line_has_neither_the_code_nor_an_address() {
        let codes = ["abcdef123#state-456".to_string()];
        for (said, line) in [
            ("one\n\x1b[31mtwo\x1b[0m\n\n", "two"),
            (
                "Loading\rBad code abcdef123#state-456 (state-456)",
                "Bad code … (…)",
            ),
            ("Bad code: abcdef123", "Bad code: …"),
            (
                "See https://claude.ai/x?code=abcdef123 for more",
                "See  for more",
            ),
        ] {
            assert_eq!(last_line(said, &codes).as_deref(), Some(line), "{said:?}");
        }
        assert_eq!(last_line(" \n\x1b[0m\n", &codes), None);
        let address = ["http://localhost:1/?code=4%2F0AbCdEfGh&scope=x".to_string()];
        let said = last_line("no such grant 4/0AbCdEfGh", &address).unwrap();
        assert!(!said.contains("0AbCdEfGh"), "{said}");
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
