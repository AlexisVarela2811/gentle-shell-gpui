//! `gentle-shell-server stdio`: what SSH runs for Gentle Shell Desktop. It
//! joins the account's server ([`local::connect`]), starting the server in
//! the background when none answers, and passes bytes both ways until
//! either side closes. It never reads the relay itself: the Desktop and the
//! server talk through it as if it weren't there.

use std::io::{Read, Write};
use std::net::Shutdown;
use std::time::{Duration, Instant};

use anyhow::{Context as _, Result};

use crate::host::Options;
use crate::local::{self, LocalStream};
use crate::paths::Paths;
use crate::service;

/// How long a server started here may take to listen.
const START_DEADLINE: Duration = Duration::from_secs(10);

pub fn stdio(paths: &Paths) -> Result<()> {
    let socket = reach(paths)?;
    let mut to_server = socket.try_clone()?;
    std::thread::spawn(move || {
        let mut stdin = std::io::stdin().lock();
        let _ = copy(&mut stdin, &mut to_server);
        // The Desktop (or ssh) closed: the server sees it and lets go.
        let _ = to_server.shutdown(Shutdown::Write);
    });
    let mut from_server = socket;
    let mut stdout = std::io::stdout().lock();
    let _ = copy(&mut from_server, &mut stdout);
    Ok(())
}

/// Join the account's server, starting it in the background when none
/// answers (`stdio`, `rpc`).
pub fn reach(paths: &Paths) -> Result<LocalStream> {
    if (local::lock_held(paths) || local::answers(paths))
        && let Ok(socket) = local::connect(paths)
    {
        return Ok(socket);
    }
    // A server SSH starts on demand listens on its endpoint only.
    service::start(paths, &Options::default())?;
    wait_for(paths, START_DEADLINE)
}

/// Connect to the server once it listens, within `deadline`.
pub fn wait_for(paths: &Paths, deadline: Duration) -> Result<LocalStream> {
    let until = Instant::now() + deadline;
    loop {
        let remaining = until.saturating_duration_since(Instant::now());
        if local::lock_held(paths) || local::answers_within(paths, remaining) {
            match local::connect(paths) {
                Ok(socket) => return Ok(socket),
                Err(error) if Instant::now() >= until => {
                    return Err(error).with_context(|| {
                        format!(
                            "the server did not start listening at {}; see {}",
                            paths.endpoint.display(),
                            paths.log.display()
                        )
                    });
                }
                Err(_) => {}
            }
        } else if Instant::now() >= until {
            anyhow::bail!(
                "the server did not start listening at {}; see {}",
                paths.endpoint.display(),
                paths.log.display()
            );
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// Copy until `from` ends, flushing after each read: the relay's messages
/// go out as they come instead of waiting in a buffer.
fn copy(from: &mut impl Read, to: &mut impl Write) -> std::io::Result<()> {
    let mut chunk = vec![0u8; 64 * 1024];
    loop {
        let read = match from.read(&mut chunk) {
            Ok(0) => return Ok(()),
            Ok(read) => read,
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(error) => return Err(error),
        };
        to.write_all(&chunk[..read])?;
        to.flush()?;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn locked_listener_accepts_connect_before_answering_hello() {
        let dir = std::env::temp_dir().join(format!("gss-restore-lock-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let paths = Paths::in_dir(&dir);

        // Simulate a server that has bound its endpoint and acquired its
        // lifetime lock, but has not entered `accept()` yet (e.g. still
        // running `server.restore()`).
        let listener = local::Listener::bind(&paths).expect("bind locked listener");
        let started = Instant::now();
        let stream = wait_for(&paths, Duration::from_secs(1))
            .expect("wait_for connects to a locked listener without waiting for hello");
        drop(stream);
        let stream = reach(&paths)
            .expect("reach connects to a locked listener without spawning another server");
        drop(stream);
        assert!(
            !service::start(&paths, &Options::default()).expect("start sees locked server"),
            "start must treat a locked restoring server as already running"
        );
        assert!(
            started.elapsed() < Duration::from_secs(2),
            "lock-first checks must not block on hello probes"
        );

        drop(listener);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn wait_for_ignores_stale_endpoint_while_bind_is_paused_before_publish() {
        use std::sync::mpsc;

        let dir = std::env::temp_dir().join(format!("gss-bind-pause-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let paths = Paths::in_dir(&dir);

        #[cfg(not(unix))]
        let (unrelated, stale_port) = {
            let unrelated = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
            let stale_port = unrelated.local_addr().unwrap().port();
            let record = serde_json::json!({"port": stale_port, "token": "stale"});
            std::fs::write(&paths.endpoint, record.to_string()).unwrap();
            (unrelated, stale_port)
        };

        let (paused_tx, paused_rx) = mpsc::channel();
        let (resume_tx, resume_rx) = mpsc::channel();
        let bind_paths = paths.clone();
        let publisher = std::thread::spawn(move || {
            local::Listener::bind_with_hook(&bind_paths, move || {
                paused_tx.send(()).unwrap();
                resume_rx.recv().unwrap();
            })
        });

        paused_rx.recv_timeout(Duration::from_secs(5)).unwrap();
        assert!(local::bind_in_progress(&paths));
        assert!(
            !local::lock_held(&paths),
            "lifetime lock must not be held before the replacement endpoint is published"
        );
        assert!(
            wait_for(&paths, Duration::from_millis(50)).is_err(),
            "wait_for must not connect through a stale endpoint while bind is still publishing"
        );
        assert!(
            local::Listener::bind(&paths).is_err(),
            "a concurrent bind must be serialized while the first publisher holds bind.lock"
        );

        resume_tx.send(()).unwrap();
        let listener = publisher
            .join()
            .unwrap()
            .expect("publisher completes binding");
        assert!(local::lock_held(&paths));
        assert!(!local::bind_in_progress(&paths));

        let stream = wait_for(&paths, Duration::from_secs(1))
            .expect("wait_for connects immediately once the replacement endpoint is published");
        #[cfg(not(unix))]
        assert_ne!(
            stream.peer_addr().unwrap().port(),
            stale_port,
            "connected stream must reach the replacement listener, not the stale port"
        );
        drop(stream);
        drop(listener);
        #[cfg(not(unix))]
        drop(unrelated);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
