//! The server's endpoint on its own machine, which `stdio`, `status` and
//! `stop` join.
//!
//! - Unix: a socket in the 0700 state folder; who can open it is the owner.
//! - Windows (no Unix sockets for us to rely on): a TCP listener on
//!   `127.0.0.1`, any free port, and a random 256-bit token. Both go in
//!   `server.port` in the state folder (`%LOCALAPPDATA%`, which only the
//!   account can read), and a client's first line must carry that token,
//!   `{"type":"local","token":"…"}`, or it is dropped: another account on
//!   the machine can reach the port but can't read the token.

use std::io::Write as _;
use std::path::Path;
use std::time::Duration;

use anyhow::{Context as _, Result, bail};
use pi_rpc::remote::{Connection, Stream, plain};

use crate::paths::Paths;

/// How long a liveness probe waits for the server's `hello` reply before
/// treating the endpoint record as stale (for example, an unrelated process
/// reusing the loopback port recorded in Windows' `server.port`).
const PROBE_DEADLINE: Duration = Duration::from_secs(3);

/// How long [`Listener::bind`] retries acquiring the exclusive lock so a
/// transient shared probe from [`lock_held`] never aborts a real startup.
const LOCK_RETRY_DEADLINE: Duration = Duration::from_millis(50);

#[cfg(unix)]
pub type LocalStream = std::os::unix::net::UnixStream;
#[cfg(not(unix))]
pub type LocalStream = std::net::TcpStream;

/// The listening endpoint; dropping it removes its socket or port file
/// before releasing the state-directory lock.
pub struct Listener {
    #[cfg(unix)]
    inner: std::os::unix::net::UnixListener,
    #[cfg(not(unix))]
    inner: std::net::TcpListener,
    /// What clients must present first (Windows).
    token: Option<String>,
    endpoint: std::path::PathBuf,
    /// Exclusive OS lock held for the server's lifetime (kept last so it is
    /// released after `Drop` removes the endpoint file).
    _lock: std::fs::File,
}

impl Listener {
    /// Listen at `paths`' endpoint, replacing one a server that is gone left
    /// behind; refused while another server owns the state directory or
    /// answers there.
    pub fn bind(paths: &Paths) -> Result<Self> {
        if lock_held(paths) || answers(paths) {
            bail!("a server already listens at {}", paths.endpoint.display());
        }
        #[cfg(not(unix))]
        let (inner, token, staged) = {
            let inner = std::net::TcpListener::bind(("127.0.0.1", 0))
                .context("could not listen on a loopback port")?;
            let token = token()?;
            let record = serde_json::json!({"port": inner.local_addr()?.port(), "token": token});
            let staged = stage_endpoint(&paths.endpoint, record.to_string().as_bytes())?;
            (inner, token, staged)
        };
        let lock = std::fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .open(paths.lock())
            .with_context(|| format!("could not open {}", paths.lock().display()));
        let lock = match lock {
            Ok(lock) => lock,
            Err(error) => {
                #[cfg(not(unix))]
                let _ = std::fs::remove_file(&staged);
                return Err(error);
            }
        };
        if let Err(error) = acquire_exclusive_lock(&lock, paths) {
            #[cfg(not(unix))]
            let _ = std::fs::remove_file(&staged);
            return Err(error);
        }
        #[cfg(unix)]
        {
            let _ = std::fs::remove_file(&paths.endpoint);
            let inner = std::os::unix::net::UnixListener::bind(&paths.endpoint)
                .with_context(|| format!("could not listen on {}", paths.endpoint.display()))?;
            Ok(Self {
                inner,
                token: None,
                endpoint: paths.endpoint.clone(),
                _lock: lock,
            })
        }
        #[cfg(not(unix))]
        {
            if let Err(error) = std::fs::rename(&staged, &paths.endpoint) {
                let _ = std::fs::remove_file(&staged);
                return Err(error)
                    .with_context(|| format!("could not write {}", paths.endpoint.display()));
            }
            Ok(Self {
                inner,
                token: Some(token),
                endpoint: paths.endpoint.clone(),
                _lock: lock,
            })
        }
    }

    pub fn accept(&self) -> std::io::Result<LocalStream> {
        self.inner.accept().map(|(stream, _)| stream)
    }

    /// What a client's first line must carry, on Windows.
    pub fn token(&self) -> Option<&str> {
        self.token.as_deref()
    }

    /// Where it listens, for the log.
    pub fn describe(&self) -> String {
        #[cfg(not(unix))]
        if let Ok(address) = self.inner.local_addr() {
            return format!("{address} ({})", self.endpoint.display());
        }
        self.endpoint.display().to_string()
    }
}

impl Drop for Listener {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.endpoint);
    }
}

/// Join the server at `paths`' endpoint. On Windows the token line is
/// already sent: what follows is the relay.
pub fn connect(paths: &Paths) -> std::io::Result<LocalStream> {
    #[cfg(unix)]
    {
        LocalStream::connect(&paths.endpoint)
    }
    #[cfg(not(unix))]
    {
        let (port, token) = read_endpoint(&paths.endpoint)?;
        let mut stream = LocalStream::connect(("127.0.0.1", port))?;
        let line = serde_json::json!({"type": "local", "token": token});
        stream.write_all(format!("{line}\n").as_bytes())?;
        Ok(stream)
    }
}

/// Acquire the exclusive lifetime lock, retrying briefly so a transient
/// shared probe in [`lock_held`] never aborts a real startup.
fn acquire_exclusive_lock(file: &std::fs::File, paths: &Paths) -> Result<()> {
    let until = std::time::Instant::now() + LOCK_RETRY_DEADLINE;
    loop {
        match file.try_lock() {
            Ok(()) => return Ok(()),
            Err(std::fs::TryLockError::WouldBlock) if std::time::Instant::now() < until => {
                std::thread::sleep(Duration::from_millis(5));
            }
            Err(std::fs::TryLockError::WouldBlock) => {
                bail!("a server already listens at {}", paths.endpoint.display());
            }
            Err(std::fs::TryLockError::Error(error)) => {
                return Err(error)
                    .with_context(|| format!("could not lock {}", paths.lock().display()));
            }
        }
    }
}

/// Whether a server currently holds the state directory's exclusive lock
/// (including while it is still restoring sessions before entering `accept`).
pub fn lock_held(paths: &Paths) -> bool {
    let Ok(file) = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(paths.lock())
    else {
        return false;
    };
    matches!(
        file.try_lock_shared(),
        Err(std::fs::TryLockError::WouldBlock)
    )
}

/// Whether a Gentle Shell server actually answers `hello` at `paths`'
/// endpoint. A bare TCP connect is not enough on Windows: after a server
/// exits leaving `server.port` behind, an unrelated process can reuse that
/// loopback port and accept TCP connections without speaking our protocol.
pub fn answers(paths: &Paths) -> bool {
    answers_within(paths, PROBE_DEADLINE)
}

/// Like [`answers`], bounded to `deadline` (capped at [`PROBE_DEADLINE`]).
/// Returns `false` immediately when `deadline` is zero.
pub fn answers_within(paths: &Paths, deadline: Duration) -> bool {
    let budget = deadline.min(PROBE_DEADLINE);
    if budget.is_zero() {
        return false;
    }
    let Ok(stream) = connect(paths) else {
        return false;
    };
    let Ok(connection) = Connection::plain(relay_stream(stream), "local".into()) else {
        return false;
    };
    matches!(plain::greet(&connection, budget), Ok(Some(_)))
}

/// The relay's stream over a local connection.
pub fn relay_stream(stream: LocalStream) -> Stream {
    #[cfg(unix)]
    {
        Stream::Unix(stream)
    }
    #[cfg(not(unix))]
    {
        Stream::Tcp(stream)
    }
}

/// Whether `message`, a local client's first, carries `token`.
#[cfg_attr(unix, allow(dead_code))]
pub fn presents(message: &serde_json::Value, token: &str) -> bool {
    use subtle::ConstantTimeEq as _;
    message["type"] == "local"
        && message["token"]
            .as_str()
            .is_some_and(|given| given.as_bytes().ct_eq(token.as_bytes()).into())
}

/// The port and token in a Windows `server.port`.
#[cfg_attr(unix, allow(dead_code))]
fn read_endpoint(file: &Path) -> std::io::Result<(u16, String)> {
    let text = std::fs::read_to_string(file)?;
    let record: serde_json::Value = serde_json::from_str(&text)?;
    let invalid = || std::io::Error::new(std::io::ErrorKind::InvalidData, "a damaged server.port");
    let port = record["port"]
        .as_u64()
        .and_then(|port| u16::try_from(port).ok())
        .ok_or_else(invalid)?;
    let token = record["token"].as_str().ok_or_else(invalid)?.to_string();
    Ok((port, token))
}

/// 32 random bytes, in hex.
pub fn token() -> Result<String> {
    use ring::rand::SecureRandom as _;
    let mut bytes = [0u8; 32];
    ring::rand::SystemRandom::new()
        .fill(&mut bytes)
        .map_err(|_| anyhow::anyhow!("the system gave no random bytes"))?;
    Ok(bytes.iter().map(|byte| format!("{byte:02x}")).collect())
}

/// Write and sync `bytes` into a sibling temporary file so callers can
/// publish it with a single `rename` after acquiring `server.lock`.
#[cfg_attr(unix, allow(dead_code))]
fn stage_endpoint(file: &Path, bytes: &[u8]) -> Result<std::path::PathBuf> {
    let temp = file.with_extension(format!("tmp-{}", std::process::id()));
    let written = std::fs::File::create(&temp)
        .and_then(|mut out| out.write_all(bytes).and_then(|()| out.sync_all()));
    if written.is_err() {
        let _ = std::fs::remove_file(&temp);
    }
    written.with_context(|| format!("could not write {}", file.display()))?;
    Ok(temp)
}

/// Write `bytes` to `file` through a temporary file renamed over it, so a
/// client never reads half of it.
#[cfg(test)]
fn write_atomically(file: &Path, bytes: &[u8]) -> Result<()> {
    let temp = stage_endpoint(file, bytes)?;
    let renamed = std::fs::rename(&temp, file);
    if renamed.is_err() {
        let _ = std::fs::remove_file(&temp);
    }
    renamed.with_context(|| format!("could not write {}", file.display()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn only_the_right_token_opens_the_door() {
        let token = token().unwrap();
        assert_eq!(token.len(), 64);
        assert!(presents(&json!({"type": "local", "token": token}), &token));
        assert!(!presents(
            &json!({"type": "local", "token": "0".repeat(64)}),
            &token
        ));
        assert!(!presents(&json!({"type": "hello", "version": 1}), &token));
        assert!(!presents(&json!({"type": "local"}), &token));
    }

    #[test]
    fn the_port_file_round_trips_and_a_damaged_one_is_refused() {
        let dir = std::env::temp_dir().join(format!("gss-local-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("server.port");
        write_atomically(&file, br#"{"port":4242,"token":"ab"}"#).unwrap();
        assert_eq!(read_endpoint(&file).unwrap(), (4242, "ab".to_string()));
        write_atomically(&file, br#"{"port":70000,"token":"ab"}"#).unwrap();
        assert!(read_endpoint(&file).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(not(unix))]
    #[test]
    fn bind_replaces_stale_port_owned_by_unrelated_listener() {
        let dir = std::env::temp_dir().join(format!("gss-stale-bind-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let paths = Paths::in_dir(&dir);

        let unrelated = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let stale_port = unrelated.local_addr().unwrap().port();
        let record = serde_json::json!({"port": stale_port, "token": "stale"});
        write_atomically(&paths.endpoint, record.to_string().as_bytes()).unwrap();

        assert!(
            !answers(&paths),
            "an unrelated TCP listener must not count as a running server"
        );
        let listener = Listener::bind(&paths).expect("bind replaces stale server.port");
        let (bound_port, _) = read_endpoint(&paths.endpoint).unwrap();
        assert_ne!(bound_port, stale_port, "new listener binds a fresh port");

        drop(listener);
        drop(unrelated);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn bind_refuses_to_replace_a_listener_that_has_not_started_accepting_yet() {
        let dir = std::env::temp_dir().join(format!("gss-lock-bind-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let paths = Paths::in_dir(&dir);

        let first = Listener::bind(&paths).expect("first bind acquires the lock");
        assert!(lock_held(&paths));
        assert!(
            Listener::bind(&paths).is_err(),
            "a second bind must not displace an active listener while it is still starting"
        );
        assert!(
            paths.endpoint.exists(),
            "the first listener's endpoint must remain intact"
        );

        drop(first);
        assert!(!lock_held(&paths));
        let second = Listener::bind(&paths).expect("bind succeeds after the first listener drops");
        drop(second);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn bind_succeeds_during_concurrent_lock_held_polling() {
        use std::sync::Arc;
        use std::sync::atomic::{AtomicBool, Ordering};

        let dir = std::env::temp_dir().join(format!("gss-lock-poll-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let paths = Paths::in_dir(&dir);
        // Pre-create server.lock as left behind by a previous run.
        std::fs::File::create(paths.lock()).unwrap();

        let stop = Arc::new(AtomicBool::new(false));
        let stop_poller = stop.clone();
        let poll_paths = paths.clone();
        let poller = std::thread::spawn(move || {
            while !stop_poller.load(Ordering::Relaxed) {
                let _ = lock_held(&poll_paths);
            }
        });

        for _ in 0..10 {
            let listener =
                Listener::bind(&paths).expect("transient lock_held probes must not abort bind");
            drop(listener);
        }

        stop.store(true, Ordering::Relaxed);
        poller.join().unwrap();
        let _ = std::fs::remove_dir_all(&dir);
    }
}
