//! An authenticated, full-duplex connection: either end sends a JSON object
//! whenever it wants while the other's arrive on a channel.
//!
//! It runs over one of three byte streams ([`Stream`]): a TCP socket with
//! TLS on it (a paired host and its device), or, in plain text, a local
//! socket only its owner can open or the pipes of an `ssh` child, where the
//! operating system or SSH already said who the peer is and encrypts.
//!
//! Two threads per connection, like the Pi child's readers in `lib.rs`. The
//! reader blocks on the stream and decrypts; [`Connection::send`] encrypts on
//! the caller's thread; a writer thread puts the encrypted bytes on the wire.
//! The TLS state is shared under a mutex held only to encrypt or decrypt,
//! never across a socket read or write, so a send never waits for the peer to
//! say something and a slow peer never blocks the reader. Encrypted records
//! are queued while that lock is held, so they leave in the order they were
//! made. A plain stream takes the same path without the encryption.
//!
//! Every bound is the [`Limits`] the connection started with:
//!
//! - Liveness: each end sends a keepalive (an empty line) every
//!   `ping_interval`, and closes when it has heard nothing for
//!   `silence_limit` or a write has made no progress for that long. The
//!   writer sends the keepalives: it waits for bytes to write until the next
//!   one is due. The reader watches the silence: its socket reads time out at
//!   the silence deadline. Pipes have no timeouts: over them `ssh` watches
//!   the link (`ServerAliveInterval`) and its exit closes the pipes.
//! - Back-pressure: at most [`INCOMING_MESSAGES`] received messages wait for
//!   the caller; past that the reader stops reading until the caller takes
//!   one, and TCP holds the peer back. Keepalives keep going out meanwhile,
//!   and the time the reader waits for the caller is not counted as the
//!   peer's silence, so a caller that stops taking messages does not make
//!   either end close a live connection (a peer whose own writes then make
//!   no progress for `silence_limit` still closes, as for any peer that
//!   stops reading). A peer that vanishes meanwhile is noticed when the
//!   kernel gives up on the unacknowledged keepalives, or `silence_limit`
//!   after the caller takes messages again, whichever comes first.
//! - Memory: at most `max_queued` encrypted bytes wait for the peer; past
//!   that the connection closes. A line is at most `line_limit` bytes.
//! - Orderly close: [`Connection::finish`] queues TLS's `close_notify` behind
//!   what is queued; the writer shuts the write side once it is out, and the
//!   reader, discarding what still arrives, closes the rest when the peer
//!   closes in turn, or `silence_limit` after finish at the latest: what
//!   the peer sends after it, keepalives included, no longer counts as
//!   heard. Closing at once instead would discard what is queued, or make
//!   the kernel reset the connection before the peer read it.

use super::Limits;
use anyhow::{Result, anyhow, bail};
use serde_json::Value;
use std::io::{ErrorKind, Read, Write};
use std::net::{Shutdown, TcpStream};
use std::process::Child;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::sync::{Arc, Mutex, Weak};
use std::time::{Duration, Instant};

/// How many received messages wait for the caller at most. Past it the
/// connection stops reading, and TCP holds the peer back.
pub(super) const INCOMING_MESSAGES: usize = 64;

/// The byte stream a connection runs over.
pub enum Stream {
    Tcp(TcpStream),
    #[cfg(unix)]
    Unix(std::os::unix::net::UnixStream),
    /// A child's stdin and stdout (`ssh`); killing it closes them.
    Child(Child),
}

/// The stream's read side, as the reader thread holds it.
trait Source: Read + Send {
    /// Make a read wait at most `wait`; pipes can't, and wait for the peer.
    fn wait_at_most(&mut self, wait: Duration) -> std::io::Result<()>;
}

/// The stream's write side, as the writer thread holds it.
trait Sink: Write + Send {
    /// Tell the peer nothing more comes. A pipe is closed by dropping it.
    fn shutdown_write(&mut self);
}

impl Source for TcpStream {
    fn wait_at_most(&mut self, wait: Duration) -> std::io::Result<()> {
        self.set_read_timeout(Some(wait))
    }
}

impl Sink for TcpStream {
    fn shutdown_write(&mut self) {
        let _ = self.shutdown(Shutdown::Write);
    }
}

#[cfg(unix)]
impl Source for std::os::unix::net::UnixStream {
    fn wait_at_most(&mut self, wait: Duration) -> std::io::Result<()> {
        self.set_read_timeout(Some(wait))
    }
}

#[cfg(unix)]
impl Sink for std::os::unix::net::UnixStream {
    fn shutdown_write(&mut self) {
        let _ = self.shutdown(Shutdown::Write);
    }
}

impl Source for std::process::ChildStdout {
    fn wait_at_most(&mut self, _: Duration) -> std::io::Result<()> {
        Ok(())
    }
}

impl Sink for std::process::ChildStdin {
    fn shutdown_write(&mut self) {}
}

/// What closes the stream from any thread.
enum Closer {
    Tcp(TcpStream),
    #[cfg(unix)]
    Unix(std::os::unix::net::UnixStream),
    Child(Mutex<Child>),
}

impl Closer {
    fn close(&self) {
        match self {
            Self::Tcp(socket) => {
                let _ = socket.shutdown(Shutdown::Both);
            }
            #[cfg(unix)]
            Self::Unix(socket) => {
                let _ = socket.shutdown(Shutdown::Both);
            }
            Self::Child(child) => {
                let mut child = child.lock().unwrap();
                let _ = child.kill();
                let _ = child.wait();
            }
        }
    }
}

/// A stream's read side, write side and what closes it.
type Split = (Box<dyn Source>, Box<dyn Sink>, Closer);

impl Stream {
    /// Its read side, its write side and what closes it. A socket's write
    /// side stops waiting on a peer that makes no progress after
    /// `write_limit`.
    fn split(self, write_limit: Duration) -> Result<Split> {
        Ok(match self {
            Self::Tcp(socket) => {
                socket.set_write_timeout(Some(write_limit))?;
                (
                    Box::new(socket.try_clone()?),
                    Box::new(socket.try_clone()?),
                    Closer::Tcp(socket),
                )
            }
            #[cfg(unix)]
            Self::Unix(socket) => {
                socket.set_write_timeout(Some(write_limit))?;
                (
                    Box::new(socket.try_clone()?),
                    Box::new(socket.try_clone()?),
                    Closer::Unix(socket),
                )
            }
            Self::Child(mut child) => {
                let pipes = child.stdout.take().zip(child.stdin.take());
                let Some((stdout, stdin)) = pipes else {
                    let _ = child.kill();
                    let _ = child.wait();
                    bail!("the child's stdin and stdout are not piped");
                };
                (
                    Box::new(stdout),
                    Box::new(stdin),
                    Closer::Child(Mutex::new(child)),
                )
            }
        })
    }
}

/// An authenticated connection to a host or from a device. Dropping it
/// closes it at once: bytes the kernel already has still go out, messages
/// still queued in the connection do not.
pub struct Connection {
    peer_key: String,
    wire: Arc<Wire>,
}

/// What the connection, its two threads and its host share.
pub(super) struct Wire {
    /// The TLS state, or `None` on a plain stream. Held while a message is
    /// queued either way, so messages leave in the order they were sent.
    tls: Mutex<Option<rustls::Connection>>,
    closer: Closer,
    /// To the writer, which waits on it with a timeout to send keepalives.
    outgoing: mpsc::Sender<Vec<u8>>,
    incoming: async_channel::Receiver<Value>,
    /// Bytes queued for the writer and not written yet.
    queued: AtomicUsize,
    max_queued: usize,
    closed: AtomicBool,
    /// Set by [`Connection::finish`]: nothing more is sent.
    finishing: AtomicBool,
    /// Woken each time the writer hands bytes to the kernel; see
    /// [`Connection::catch_up`].
    drained: Mutex<Vec<async_channel::Sender<()>>>,
}

impl Wire {
    /// Encrypt `plain` and queue it for the writer.
    fn send(&self, plain: &[u8]) -> Result<()> {
        if self.closed.load(Ordering::SeqCst) {
            bail!("the connection is closed");
        }
        let mut tls = self.tls.lock().unwrap();
        if self.finishing.load(Ordering::SeqCst) {
            bail!("the connection is closing");
        }
        match tls.as_mut() {
            Some(tls) => {
                tls.writer().write_all(plain)?;
                self.queue(tls)
            }
            None => self.queue_bytes(plain.to_vec()),
        }
    }

    /// Queue `close_notify` (on TLS) behind everything queued, then an
    /// empty write that tells the writer to shut the write side. Incoming
    /// messages are no longer delivered.
    fn finish(&self) {
        let mut tls = self.tls.lock().unwrap();
        if self.closed.load(Ordering::SeqCst) || self.finishing.swap(true, Ordering::SeqCst) {
            return;
        }
        let queued = match tls.as_mut() {
            Some(tls) => {
                tls.send_close_notify();
                self.queue(tls)
            }
            None => Ok(()),
        };
        if queued.is_ok() {
            let _ = self.outgoing.send(Vec::new());
        }
        drop(tls);
        self.incoming.close();
    }

    /// Queue every encrypted record `tls` has for the writer, closing the
    /// connection instead when the queue would pass its bound.
    fn queue(&self, tls: &mut rustls::Connection) -> Result<()> {
        let mut bytes = Vec::new();
        while tls.wants_write() {
            tls.write_tls(&mut bytes)?;
        }
        self.queue_bytes(bytes)
    }

    /// Queue `bytes` for the writer, closing the connection instead when the
    /// queue would pass its bound.
    fn queue_bytes(&self, bytes: Vec<u8>) -> Result<()> {
        if bytes.is_empty() {
            return Ok(());
        }
        let queued = self.queued.fetch_add(bytes.len(), Ordering::SeqCst) + bytes.len();
        if queued > self.max_queued {
            self.close();
            bail!("the peer is not reading; the connection is closed");
        }
        self.outgoing
            .send(bytes)
            .map_err(|_| anyhow!("the connection is closed"))
    }

    /// Close the connection now: the incoming channel and the stream, and
    /// wake the writer with an empty write, which it drops. Messages already
    /// in the incoming channel can still be taken; lines the reader had not
    /// delivered yet are dropped.
    pub(super) fn close(&self) {
        self.closed.store(true, Ordering::SeqCst);
        let _ = self.outgoing.send(Vec::new());
        self.incoming.close();
        self.closer.close();
        // Their waits end.
        self.drained.lock().unwrap().clear();
    }

    /// Wake every [`Connection::catch_up`] waiting; forget those gone.
    fn wake(&self) {
        self.drained
            .lock()
            .unwrap()
            .retain(|waiter| waiter.try_send(()).is_ok() || waiter.is_full());
    }
}

impl Connection {
    /// Start the reader and writer threads. `tls` is the finished TLS
    /// session on `stream`, or `None` for a plain stream. `received` is
    /// plaintext already read during authentication and not yet consumed.
    pub(super) fn start(
        tls: Option<rustls::Connection>,
        stream: Stream,
        received: Vec<u8>,
        peer_key: String,
        limits: Limits,
    ) -> Result<Self> {
        let (source, sink, closer) = stream.split(limits.silence_limit)?;
        let mut tls = tls;
        if let Some(tls) = tls.as_mut() {
            // Encrypted bytes go to our own queue right away, so rustls holds
            // at most one message; the queue has the bound.
            tls.set_buffer_limit(None);
        }
        let (outgoing, to_write) = mpsc::channel::<Vec<u8>>();
        let (deliver, incoming) = async_channel::bounded(INCOMING_MESSAGES);
        let wire = Arc::new(Wire {
            tls: Mutex::new(tls),
            closer,
            outgoing,
            incoming,
            queued: AtomicUsize::new(0),
            max_queued: limits.max_queued,
            closed: AtomicBool::new(false),
            finishing: AtomicBool::new(false),
            drained: Mutex::default(),
        });

        let writing = {
            let wire = wire.clone();
            std::thread::Builder::new()
                .name("remote-write".into())
                .spawn(move || write_bytes(sink, &wire, &to_write, limits.ping_interval))
        };
        if let Err(error) = writing {
            // Nothing runs yet: close the stream (a child is killed and
            // reaped) rather than leave it to whoever had none.
            wire.closer.close();
            return Err(error.into());
        }
        let reading = {
            let wire = wire.clone();
            std::thread::Builder::new()
                .name("remote-read".into())
                .spawn(move || read_lines(source, &wire, received, &deliver, limits))
        };
        if let Err(error) = reading {
            // The writer is running: closing wakes it and closes the stream.
            wire.close();
            return Err(error.into());
        }
        Ok(Self { peer_key, wire })
    }

    /// A plain connection over `stream`, whose peer someone else already
    /// authenticated (the socket's owner-only permissions, SSH), called
    /// `peer` here. It starts right away: the caller makes the `hello`
    /// exchange over it.
    pub fn plain(stream: Stream, peer: String) -> Result<Self> {
        Self::start(None, stream, Vec::new(), peer, super::LIMITS)
    }

    /// The peer's public key, in [`super::Identity::public_key`]'s text form;
    /// what a plain connection's peer was called.
    pub fn peer_key(&self) -> &str {
        &self.peer_key
    }
    /// Every JSON object the peer sends, in order. The channel closes when the
    /// connection ends.
    pub fn incoming(&self) -> async_channel::Receiver<Value> {
        self.wire.incoming.clone()
    }

    /// Send `message` as one line. Never waits for the peer: when the peer
    /// has left too much unread, the connection closes and this fails.
    pub fn send(&self, message: &Value) -> Result<()> {
        let mut line = serde_json::to_vec(message)?;
        line.push(b'\n');
        self.wire.send(&line)
    }

    /// Close in order: what was sent before goes out, then the connection
    /// closes once the peer closes too, or within the silence limit of this
    /// call whatever the peer does; what is still queued then is dropped.
    /// Later sends fail, and incoming messages are no longer delivered.
    /// Dropping the connection afterwards does not cut this short.
    pub fn finish(&self) {
        self.wire.finish();
    }

    /// Bytes sent and not yet handed to the kernel: how far the peer is
    /// behind.
    pub fn unsent(&self) -> usize {
        self.wire.queued.load(Ordering::SeqCst)
    }

    /// Wait until at most `bytes` are [`Self::unsent`], or the connection
    /// closes.
    pub async fn catch_up(&self, bytes: usize) {
        let (waiter, woken) = async_channel::bounded(1);
        self.wire.drained.lock().unwrap().push(waiter);
        while self.unsent() > bytes && !self.wire.closed.load(Ordering::SeqCst) {
            if woken.recv().await.is_err() {
                return;
            }
        }
    }

    /// A handle that closes this connection, held by its host.
    pub(super) fn wire(&self) -> Weak<Wire> {
        Arc::downgrade(&self.wire)
    }
}

impl Drop for Connection {
    fn drop(&mut self) {
        if !self.wire.finishing.load(Ordering::SeqCst) {
            self.wire.close();
        }
    }
}

/// Put the encrypted bytes `to_write` brings on the wire, and a keepalive
/// every `ping_interval`, until a write fails or makes no progress for the
/// socket's write timeout, or the connection is closed.
fn write_bytes(
    mut writer: Box<dyn Sink>,
    wire: &Wire,
    to_write: &mpsc::Receiver<Vec<u8>>,
    ping_interval: Duration,
) {
    let mut ping_due = Instant::now() + ping_interval;
    loop {
        let now = Instant::now();
        if now >= ping_due {
            // Queued behind what is already waiting, like any other line.
            // Once finishing, none is due.
            if wire.send(b"\n").is_err() && !wire.finishing.load(Ordering::SeqCst) {
                break;
            }
            ping_due = now + ping_interval;
        }
        let bytes = match to_write.recv_timeout(ping_due.saturating_duration_since(now)) {
            Ok(bytes) => bytes,
            Err(RecvTimeoutError::Timeout) => continue,
            Err(RecvTimeoutError::Disconnected) => break,
        };
        if wire.closed.load(Ordering::SeqCst) {
            break;
        }
        if bytes.is_empty() && wire.finishing.load(Ordering::SeqCst) {
            // Everything before it, `close_notify` last, is out: the reader
            // closes the rest.
            writer.shutdown_write();
            return;
        }
        let written = writer.write_all(&bytes).and_then(|()| writer.flush());
        wire.queued.fetch_sub(bytes.len(), Ordering::SeqCst);
        wire.wake();
        if written.is_err() {
            break;
        }
    }
    wire.close();
}

/// Decrypt what the socket brings and deliver each line as a JSON object,
/// until the peer closes or goes silent, the socket fails, the peer breaks
/// the protocol, or the connection is closed.
fn read_lines(
    mut source: Box<dyn Source>,
    wire: &Wire,
    mut pending: Vec<u8>,
    deliver: &async_channel::Sender<Value>,
    limits: Limits,
) {
    let mut chunk = vec![0u8; 16 * 1024];
    // How much of `pending` is known to hold no newline.
    let mut scanned = 0;
    let mut heard = Instant::now();
    // Plaintext rustls decrypted during authentication that nobody read.
    let mut open = match wire.tls.lock().unwrap().as_mut() {
        Some(tls) => drain_plaintext(tls, &mut pending),
        None => true,
    };
    loop {
        // Lines already in go out before stopping, and before the next read.
        let delivering = Instant::now();
        let delivered = deliver_lines(&mut pending, &mut scanned, deliver, limits.line_limit);
        let finishing = wire.finishing.load(Ordering::SeqCst);
        if !open || !(delivered || finishing) {
            break;
        }
        if finishing {
            // Nobody takes them any more.
            pending.clear();
            scanned = 0;
        }
        // Waiting for the caller to take messages is not the peer's silence.
        heard += delivering.elapsed();
        if pending.len() > limits.line_limit || wire.closed.load(Ordering::SeqCst) {
            break;
        }
        let wait = (heard + limits.silence_limit).saturating_duration_since(Instant::now());
        if wait.is_zero() || source.wait_at_most(wait).is_err() {
            break;
        }
        let read = match source.read(&mut chunk) {
            Ok(0) => break,
            Ok(read) => read,
            Err(e)
                if matches!(
                    e.kind(),
                    ErrorKind::WouldBlock | ErrorKind::TimedOut | ErrorKind::Interrupted
                ) =>
            {
                continue;
            }
            Err(_) => break,
        };
        // Once finishing, nothing the peer says keeps the connection open.
        if !wire.finishing.load(Ordering::SeqCst) {
            heard = Instant::now();
        }
        let mut tls = wire.tls.lock().unwrap();
        let Some(tls) = tls.as_mut() else {
            pending.extend_from_slice(&chunk[..read]);
            continue;
        };
        let mut data = &chunk[..read];
        while open && !data.is_empty() {
            open = tls.read_tls(&mut data).is_ok()
                && tls.process_new_packets().is_ok()
                && drain_plaintext(tls, &mut pending);
        }
        // Whatever TLS answers on its own (a key update, an alert).
        open &= wire.queue(tls).is_ok();
    }
    wire.close();
}

/// Move what rustls has decrypted into `pending`; `false` once the peer has
/// closed or TLS has failed.
fn drain_plaintext(tls: &mut rustls::Connection, pending: &mut Vec<u8>) -> bool {
    let mut plain = [0u8; 16 * 1024];
    loop {
        match tls.reader().read(&mut plain) {
            Ok(0) => return false,
            Ok(n) => pending.extend_from_slice(&plain[..n]),
            Err(e) if e.kind() == ErrorKind::WouldBlock => return true,
            Err(_) => return false,
        }
    }
}

/// Deliver every complete line in `pending`, skipping keepalives (empty
/// lines). The first `scanned` bytes are known to hold no newline, so each
/// byte is searched once. `false` once a line is longer than `line_limit` or
/// not a JSON object, or the connection is closed.
fn deliver_lines(
    pending: &mut Vec<u8>,
    scanned: &mut usize,
    deliver: &async_channel::Sender<Value>,
    line_limit: usize,
) -> bool {
    while let Some(found) = pending[*scanned..].iter().position(|b| *b == b'\n') {
        let end = *scanned + found;
        *scanned = 0;
        let line: Vec<u8> = pending.drain(..=end).collect();
        if end == 0 {
            continue;
        }
        if end > line_limit {
            return false;
        }
        let message = serde_json::from_slice::<Value>(&line[..end])
            .ok()
            .filter(Value::is_object);
        let Some(message) = message else {
            return false;
        };
        if deliver.send_blocking(message).is_err() {
            return false;
        }
    }
    *scanned = pending.len();
    true
}
