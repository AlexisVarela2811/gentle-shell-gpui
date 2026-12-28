//! Where the server keeps its endpoint and log: one state folder per
//! account, readable by its owner only.
//!
//! `$GENTLE_SHELL_SERVER_DIR` when set; else on macOS
//! `~/Library/Application Support/gentle-shell-server`; on Windows
//! `%LOCALAPPDATA%\gentle-shell-server`; elsewhere
//! `$XDG_STATE_HOME/gentle-shell-server`, by default
//! `~/.local/state/gentle-shell-server`.

use std::path::{Path, PathBuf};

use anyhow::{Result, anyhow};
use gentle_core::server_state::{Platform, state_dir};

#[derive(Debug, Clone)]
pub struct Paths {
    pub dir: PathBuf,
    /// Where clients find the server (`local.rs`): its Unix socket, or on
    /// Windows the file naming its loopback port and token.
    pub endpoint: PathBuf,
    /// What a server started in the background writes.
    pub log: PathBuf,
}

impl Paths {
    pub fn resolve() -> Result<Self> {
        let var = |name| std::env::var_os(name).filter(|value| !value.is_empty());
        let platform = if cfg!(windows) {
            Platform::Windows(var("LOCALAPPDATA").map(PathBuf::from))
        } else if cfg!(target_os = "macos") {
            Platform::MacOs
        } else {
            Platform::Unix(var("XDG_STATE_HOME").map(PathBuf::from))
        };
        let dir = state_dir(
            var("GENTLE_SHELL_SERVER_DIR").map(PathBuf::from),
            platform,
            home(),
        )
        .ok_or_else(|| anyhow!("no home folder; set GENTLE_SHELL_SERVER_DIR"))?;
        Ok(Self::in_dir(&dir))
    }

    pub fn in_dir(dir: &Path) -> Self {
        let endpoint = if cfg!(windows) {
            "server.port"
        } else {
            "server.sock"
        };
        Self {
            dir: dir.to_path_buf(),
            endpoint: dir.join(endpoint),
            log: dir.join("server.log"),
        }
    }

    /// Exclusive lock file held by `host::serve` while it owns this state
    /// directory.
    pub fn state_lock(&self) -> PathBuf {
        self.dir.join("server.lock")
    }

    /// Exclusive lock file held by the running listener for its lifetime after
    /// its endpoint is published.
    pub fn lock(&self) -> PathBuf {
        self.dir.join("server.endpoint.lock")
    }

    /// Exclusive lock file held only while `Listener::bind` publishes the
    /// endpoint and acquires `server.endpoint.lock`.
    pub fn bind_lock(&self) -> PathBuf {
        self.dir.join("server.bind.lock")
    }

    /// The private bot definitions owned by this server.
    pub fn bots(&self) -> PathBuf {
        self.dir.join("bots.json")
    }

    /// Private history for a validated server-issued bot id.
    pub fn bot_assignments(&self, bot_id: &str) -> PathBuf {
        self.dir.join(format!("bot-{bot_id}-assignments.json"))
    }

    /// The owner's daily activation rule and reconciliation checkpoint for this bot.
    pub fn bot_daily(&self, bot_id: &str) -> PathBuf {
        self.dir.join(format!("bot-{bot_id}-daily.json"))
    }

    /// Every file the server keeps for this bot: its assignment list, replies,
    /// run records and daily rule share the `bot-<id>-` prefix.
    pub fn bot_files(&self, bot_id: &str) -> Result<Vec<PathBuf>> {
        let prefix = format!("bot-{bot_id}-");
        let mut files = Vec::new();
        for entry in std::fs::read_dir(&self.dir)? {
            let entry = entry?;
            let belongs = entry.file_name().to_string_lossy().starts_with(&prefix);
            if belongs && entry.file_type()?.is_file() {
                files.push(entry.path());
            }
        }
        Ok(files)
    }

    /// Create the folder, readable by its owner only. On Windows a folder
    /// in `%LOCALAPPDATA%` already is, by the profile's inherited access.
    pub fn create(&self) -> Result<()> {
        #[cfg(unix)]
        {
            use std::os::unix::fs::{DirBuilderExt as _, PermissionsExt as _};
            std::fs::DirBuilder::new()
                .recursive(true)
                .mode(0o700)
                .create(&self.dir)?;
            // A folder that already existed keeps whatever mode it had.
            std::fs::set_permissions(&self.dir, std::fs::Permissions::from_mode(0o700))?;
        }
        #[cfg(not(unix))]
        std::fs::create_dir_all(&self.dir)?;
        Ok(())
    }
}

/// This account's home: `HOME`, else (Windows) `USERPROFILE`.
pub fn home() -> Option<PathBuf> {
    ["HOME", "USERPROFILE"]
        .iter()
        .find_map(|name| std::env::var_os(name).filter(|value| !value.is_empty()))
        .map(PathBuf::from)
}
