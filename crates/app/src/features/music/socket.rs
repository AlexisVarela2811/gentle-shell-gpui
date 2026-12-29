//! Talks to gentle-stream's running player over its own Unix socket
//! (`gentle_core::music::wire`), so following it starts no process. Blocking;
//! callers run it off the main thread. It never starts a player.

use std::io::{self, Read};
use std::os::unix::fs::MetadataExt as _;
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::sync::{Mutex, PoisonError};
use std::time::Duration;

use gentle_core::music::{MusicState, wire};

use super::client::Error;

/// Each read or write of a request; it takes four reads at most.
const TIMEOUT: Duration = Duration::from_secs(2);
/// A stopping player fades out and exits before its connections end.
const STOP_TIMEOUT: Duration = Duration::from_secs(8);

/// The connection to the player, kept between requests while it lives.
static PLAYER: Mutex<Option<UnixStream>> = Mutex::new(None);

/// Send one request (`wire::request`) to the running player.
pub fn send(request: &[u8]) -> Result<Option<MusicState>, Error> {
    let Some(home) = dirs::home_dir() else {
        return Err(Error::NoPlayer);
    };
    let dir = wire::runtime_dir(
        std::env::var_os("XDG_RUNTIME_DIR").as_deref(),
        std::env::var_os("XDG_CACHE_HOME").as_deref(),
        &home,
    );
    let mut player = PLAYER.lock().unwrap_or_else(PoisonError::into_inner);
    send_to(&dir, &mut player, request, TIMEOUT)
}

fn send_to(
    dir: &Path,
    player: &mut Option<UnixStream>,
    request: &[u8],
    timeout: Duration,
) -> Result<Option<MusicState>, Error> {
    let kept = player
        .as_mut()
        .map(|stream| exchange(stream, request))
        // That player is gone; another may have taken its place.
        .filter(|answer| !matches!(answer, Err(e) if hung_up(e)));
    let answer = kept.unwrap_or_else(|| {
        *player = None;
        exchange(player.insert(connect(dir, timeout)?), request)
    });
    let state = answer
        .map_err(|e| failure(&e))
        .and_then(|answer| wire::parse_answer(&answer).map_err(Error::Failed));
    if let Ok(Some(_)) = state {
        return state;
    }
    // After an error a late answer could pass for the next request's.
    if let (Some(mut stream), Ok(None)) = (player.take(), &state) {
        // Stopped: like the CLI, wait until the player is gone (it hangs up),
        // so a start right after doesn't attach to it.
        let _ = stream.set_read_timeout(Some(STOP_TIMEOUT));
        let _ = stream.read(&mut [0]);
    }
    state
}

fn connect(dir: &Path, timeout: Duration) -> io::Result<UnixStream> {
    let key = std::fs::read(dir.join("authkey"))?;
    // In someone else's folder the key proves nothing.
    // SAFETY: `geteuid` takes nothing and can't fail.
    if std::fs::symlink_metadata(dir)?.uid() != unsafe { libc::geteuid() } {
        return Err(io::Error::other("not this user's folder"));
    }
    // Without blocking: on Linux a blocking connect to a hung player with a
    // full queue never returns.
    let connecting = smol::Async::<UnixStream>::connect(dir.join("player.sock"));
    let mut stream = smol::block_on(connecting)?.into_inner()?;
    stream.set_nonblocking(false)?;
    stream.set_read_timeout(Some(timeout))?;
    stream.set_write_timeout(Some(timeout))?;
    let mut nonce = [0; wire::NONCE];
    std::fs::File::open("/dev/urandom")?.read_exact(&mut nonce)?;
    wire::authenticate(&mut stream, &key, &nonce)?;
    Ok(stream)
}

fn exchange(stream: &mut UnixStream, request: &[u8]) -> io::Result<Vec<u8>> {
    wire::write_frame(stream, request)?;
    wire::read_frame(stream, wire::MAX_ANSWER)
}

fn hung_up(error: &io::Error) -> bool {
    use io::ErrorKind::*;
    matches!(
        error.kind(),
        UnexpectedEof | BrokenPipe | ConnectionReset | NotConnected
    )
}

/// The same outcomes as the CLI's: a stale socket, or one whose handshake
/// fails, is no player.
fn failure(error: &io::Error) -> Error {
    use io::ErrorKind::*;
    match error.kind() {
        NotFound | ConnectionRefused | PermissionDenied => Error::NoPlayer,
        _ if hung_up(error) => Error::NoPlayer,
        WouldBlock | TimedOut => Error::Failed("gentle-stream didn't answer in time.".into()),
        _ => Error::Failed("the player is unavailable".into()),
    }
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use std::os::unix::net::UnixListener;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU32, Ordering};
    use std::sync::mpsc::{Receiver, channel};
    use std::time::Instant;

    pub const KEY: [u8; 32] = [7; 32];
    const SHORT: Duration = Duration::from_millis(200);
    const STATE: &[u8] = br#"{"ok": true, "state": {"playing": true, "volume": 0.8,
        "style": {"name": "Cafe Rain", "genre": "jazz", "mood": "rainy cafe"}}}"#;

    /// A runtime folder of the test's own, with `KEY` in it.
    struct Dir(PathBuf);

    impl Dir {
        fn new() -> Self {
            static NEXT: AtomicU32 = AtomicU32::new(0);
            let name = format!(
                "gsm-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            );
            let dir = std::env::temp_dir().join(name);
            std::fs::create_dir(&dir).unwrap();
            std::fs::write(dir.join("authkey"), KEY).unwrap();
            Self(dir)
        }

        fn listen(&self) -> UnixListener {
            UnixListener::bind(self.0.join("player.sock")).unwrap()
        }
    }

    impl Drop for Dir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    /// The player's side of the handshake. It is the client's with the turns
    /// swapped: challenge first, then answer.
    pub fn accept(listener: &UnixListener, key: &[u8]) -> Option<UnixStream> {
        let (mut stream, _) = listener.accept().unwrap();
        let challenge = [&b"{sha256}"[..], &[1; wire::NONCE]].concat();
        wire::write_frame(&mut stream, &[b"#CHALLENGE#", &challenge[..]].concat()).unwrap();
        let answer = wire::read_frame(&mut stream, 256).ok()?;
        if answer != wire::proof(&KEY, &challenge) {
            wire::write_frame(&mut stream, b"#FAILURE#").unwrap();
            return None;
        }
        wire::write_frame(&mut stream, b"#WELCOME#").unwrap();
        let theirs = wire::read_frame(&mut stream, 256).unwrap();
        let message = theirs.strip_prefix(b"#CHALLENGE#").unwrap();
        wire::write_frame(&mut stream, &wire::proof(key, message)).unwrap();
        (wire::read_frame(&mut stream, 256).ok()? == b"#WELCOME#").then_some(stream)
    }

    /// Serve one connection per script, each frame of it answering one
    /// request; then hang up. What was asked comes back in order.
    fn serve(listener: UnixListener, scripts: Vec<Vec<&'static [u8]>>) -> Receiver<Vec<u8>> {
        let (asked, requests) = channel();
        std::thread::spawn(move || {
            for script in scripts {
                let mut stream = accept(&listener, &KEY).unwrap();
                for answer in script {
                    let Ok(request) = wire::read_frame(&mut stream, 1024) else {
                        break;
                    };
                    let _ = asked.send(request);
                    wire::write_frame(&mut stream, answer).unwrap();
                }
            }
        });
        requests
    }

    fn cafe(result: Result<Option<MusicState>, Error>) {
        let state = result.unwrap().unwrap();
        assert_eq!((state.name.as_str(), state.volume), ("Cafe Rain", 0.8));
    }

    #[test]
    fn one_connection_answers_many_requests_and_is_replaced_when_it_drops() {
        let dir = Dir::new();
        let requests = serve(dir.listen(), vec![vec![STATE, STATE], vec![STATE]]);
        let mut player = None;
        for request in [b"one", b"two", b"six"] {
            cafe(send_to(&dir.0, &mut player, request, TIMEOUT));
        }
        assert_eq!(
            requests.iter().collect::<Vec<_>>(),
            [b"one", b"two", b"six"]
        );
    }

    #[test]
    fn stop_waits_for_the_player_to_go() {
        let dir = Dir::new();
        let listener = dir.listen();
        let (gone, is_gone) = channel();
        std::thread::spawn(move || {
            let mut stream = accept(&listener, &KEY).unwrap();
            wire::read_frame(&mut stream, 1024).unwrap();
            wire::write_frame(&mut stream, br#"{"ok": true}"#).unwrap();
            std::thread::sleep(SHORT);
            gone.send(()).unwrap();
        });
        let mut player = None;
        assert_eq!(send_to(&dir.0, &mut player, b"stop", TIMEOUT), Ok(None));
        assert!(is_gone.try_recv().is_ok());
        assert!(player.is_none());
    }

    #[test]
    fn no_player_is_no_socket_a_stale_one_or_another_key() {
        let ask = |dir: &Path| send_to(dir, &mut None, b"x", TIMEOUT);
        let dir = Dir::new();
        assert_eq!(ask(&dir.0.join("missing")), Err(Error::NoPlayer));
        assert_eq!(ask(&dir.0), Err(Error::NoPlayer));
        // Left by a crashed player: the file stays, nobody listens.
        drop(dir.listen());
        assert!(dir.0.join("player.sock").exists());
        assert_eq!(ask(&dir.0), Err(Error::NoPlayer));

        // We have another key.
        let dir = Dir::new();
        let listener = dir.listen();
        std::fs::write(dir.0.join("authkey"), [8; 32]).unwrap();
        let server = std::thread::spawn(move || accept(&listener, &KEY).is_none());
        assert_eq!(ask(&dir.0), Err(Error::NoPlayer));
        assert!(server.join().unwrap());

        // The other side takes our proof but can't give its own.
        let dir = Dir::new();
        let listener = dir.listen();
        let server = std::thread::spawn(move || accept(&listener, &[9; 32]).is_none());
        assert_eq!(ask(&dir.0), Err(Error::NoPlayer));
        assert!(server.join().unwrap());
    }

    #[test]
    fn a_player_that_never_answers_times_out() {
        let dir = Dir::new();
        let listener = dir.listen();
        let start = Instant::now();
        let late = Err(Error::Failed("gentle-stream didn't answer in time.".into()));
        // Before the handshake: nobody accepts.
        let mut player = None;
        assert_eq!(send_to(&dir.0, &mut player, b"x", SHORT), late);
        // After it. The dead connection isn't kept: its late answer would
        // pass for the next request's.
        listener.accept().unwrap();
        let server = std::thread::spawn(move || {
            let mut stream = accept(&listener, &KEY).unwrap();
            wire::read_frame(&mut stream, 1024).unwrap();
            stream.read(&mut [0]).unwrap()
        });
        assert_eq!(send_to(&dir.0, &mut player, b"x", SHORT), late);
        assert!(player.is_none());
        assert_eq!(server.join().unwrap(), 0);
        assert!(start.elapsed() < Duration::from_secs(5));
    }

    #[test]
    fn an_oversized_answer_is_refused() {
        let dir = Dir::new();
        let listener = dir.listen();
        std::thread::spawn(move || {
            let mut stream = accept(&listener, &KEY).unwrap();
            wire::read_frame(&mut stream, 1024).unwrap();
            let _ = wire::write_frame(&mut stream, &vec![b' '; wire::MAX_ANSWER + 1]);
        });
        let mut player = None;
        assert_eq!(
            send_to(&dir.0, &mut player, b"x", TIMEOUT),
            Err(Error::Failed("the player is unavailable".into()))
        );
        assert!(player.is_none());
    }
}
