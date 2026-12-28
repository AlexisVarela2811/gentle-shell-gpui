//! Where Gentle Shell's server keeps what is its own on a machine: one state
//! folder per account, which the server writes and the app reads its agents'
//! conversations from.

use std::path::PathBuf;

/// The system, and its own state folder variable.
pub enum Platform {
    MacOs,
    /// `%LOCALAPPDATA%`.
    Windows(Option<PathBuf>),
    /// `$XDG_STATE_HOME`.
    Unix(Option<PathBuf>),
}

/// The server's state folder, as the environment says it: `explicit`
/// (`$GENTLE_SHELL_SERVER_DIR`) wins; `None` without a home to put it in.
pub fn state_dir(
    explicit: Option<PathBuf>,
    platform: Platform,
    home: Option<PathBuf>,
) -> Option<PathBuf> {
    if let Some(dir) = explicit {
        return Some(dir);
    }
    let name = "gentle-shell-server";
    Some(match platform {
        Platform::MacOs => home?.join("Library/Application Support").join(name),
        Platform::Windows(local) => local
            .or_else(|| home.map(|home| home.join("AppData").join("Local")))?
            .join(name),
        Platform::Unix(xdg) => match xdg.filter(|dir| dir.is_absolute()) {
            Some(dir) => dir.join(name),
            None => home?.join(".local/state").join(name),
        },
    })
}

/// The folder in the server's state folder with the conversations of the
/// agents that aren't Gentle Shell, one folder per project as Pi's.
pub const AGENT_SESSIONS: &str = "agent-sessions";

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_state_folder_follows_the_platform_and_the_overrides() {
        let home = || Some(PathBuf::from("/home/me"));
        assert_eq!(
            state_dir(None, Platform::Unix(None), home()),
            Some("/home/me/.local/state/gentle-shell-server".into())
        );
        // Absolute on the system the test runs on: `/xdg` isn't on Windows.
        let xdg = if cfg!(windows) { "C:\\xdg" } else { "/xdg" };
        assert_eq!(
            state_dir(None, Platform::Unix(Some(xdg.into())), home()),
            Some(PathBuf::from(xdg).join("gentle-shell-server"))
        );
        // A relative XDG folder is ignored, as the spec says.
        assert_eq!(
            state_dir(None, Platform::Unix(Some("rel".into())), home()),
            Some("/home/me/.local/state/gentle-shell-server".into())
        );
        assert_eq!(
            state_dir(None, Platform::MacOs, home()),
            Some("/home/me/Library/Application Support/gentle-shell-server".into())
        );
        assert_eq!(
            state_dir(None, Platform::Windows(Some("/local".into())), home()),
            Some(PathBuf::from("/local").join("gentle-shell-server"))
        );
        assert_eq!(
            state_dir(None, Platform::Windows(None), home()),
            Some(PathBuf::from("/home/me/AppData/Local").join("gentle-shell-server"))
        );
        assert_eq!(
            state_dir(Some("/srv/gs".into()), Platform::Unix(None), None),
            Some("/srv/gs".into())
        );
        assert_eq!(state_dir(None, Platform::Unix(None), None), None);
    }
}
