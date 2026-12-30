//! The host side: its identity, its paired devices, the pairing code, the
//! device asking to pair while its owner confirms it, and the listener that
//! admits devices.

use super::connection::Wire;
use super::devices::{self, Device};
use super::identity::{Identity, parse_key};
use super::pairing::{PairingLink, PendingCode, confirmation_code, valid_host};
use super::tls::Handshake;
use super::{Connection, LIMITS, Limits, PROTOCOL_VERSION};
use anyhow::{Context as _, Result, anyhow, bail};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::io::ErrorKind;
use std::net::{IpAddr, SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError, Weak};
use std::thread::JoinHandle;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const NOT_PAIRED: &str = "this device is not paired with this host";
const BAD_CODE: &str = "the pairing code is wrong, expired or already used";
const DECLINED: &str = "this host's owner declined this device";
const UNANSWERED: &str = "this host's owner didn't confirm this device in time";
const REPLACED: &str = "another device asked to pair with this host";
const STOPPED: &str = "the host stopped listening";

/// A device that presented the pairing code and waits for this host's owner
/// to confirm it ([`Host::decide`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PairingRequest {
    /// The name it asks to be listed under.
    pub name: String,
    /// Its public key, in [`super::Identity::public_key`]'s form.
    pub key: String,
    /// The code it shows: the owner confirms when the device shows this one.
    pub code: String,
}

/// The request waiting, and how it was answered.
struct Asking {
    request: PairingRequest,
    /// Tells this request from the one that may replace it.
    serial: u64,
    /// `Ok` once confirmed; why it is refused otherwise.
    answer: Option<Result<(), &'static str>>,
}

/// How many connections may be authenticating at once; one more is closed
/// as soon as it is accepted. Authenticated connections do not count.
pub(super) const MAX_AUTHENTICATING: usize = 32;

/// How many of those may come from one source address, so that one address
/// alone can't hold them all. A device needs one.
pub(super) const MAX_AUTHENTICATING_PER_ADDRESS: usize = 4;

/// The authentication slots in use, in total and per source address.
#[derive(Default)]
pub(super) struct Slots {
    total: usize,
    per_address: HashMap<IpAddr, usize>,
}

impl Slots {
    /// Take a slot for a connection from `address`; `false` when none is free.
    pub(super) fn take(&mut self, address: IpAddr) -> bool {
        let held = self.per_address.get(&address).copied().unwrap_or(0);
        if self.total >= MAX_AUTHENTICATING || held >= MAX_AUTHENTICATING_PER_ADDRESS {
            return false;
        }
        self.total += 1;
        self.per_address.insert(address, held + 1);
        true
    }

    /// Give back the slot a connection from `address` took.
    pub(super) fn release(&mut self, address: IpAddr) {
        self.total -= 1;
        if let Some(held) = self.per_address.get_mut(&address) {
            *held -= 1;
            if *held == 0 {
                self.per_address.remove(&address);
            }
        }
    }
}

/// The slots, also after a panic while they were locked: the count itself
/// is always consistent.
fn lock_slots(slots: &Mutex<Slots>) -> MutexGuard<'_, Slots> {
    slots.lock().unwrap_or_else(PoisonError::into_inner)
}

/// A slot one connection holds while it authenticates. Dropping it gives it
/// back on every exit, a panic included.
struct Slot {
    slots: Arc<Mutex<Slots>>,
    address: IpAddr,
}

impl Drop for Slot {
    fn drop(&mut self) {
        lock_slots(&self.slots).release(self.address);
    }
}

/// How long the listener sleeps when there is nothing to accept, or when
/// `accept` failed (out of file descriptors, say), before trying again. It
/// is also the longest dropping the [`Listener`] waits for its thread.
const ACCEPT_PAUSE: Duration = Duration::from_millis(50);

/// A machine other devices reach: its identity and its device list, both in
/// the directory the caller passes, and the current pairing code.
pub struct Host {
    dir: PathBuf,
    identity: Identity,
    config: Arc<rustls::ServerConfig>,
    limits: Limits,
    /// Serializes changes to the device list.
    devices: Mutex<()>,
    /// The code minted last, until it is used.
    code: Mutex<Option<PendingCode>>,
    /// The device that spent the code and waits for the owner, if any.
    asking: Mutex<Option<Asking>>,
    /// Wakes the device waiting when it is answered or replaced.
    answered: Condvar,
    requests: AtomicU64,
    /// The connections admitted, by device key, so revoking a device closes
    /// them. Entries of closed connections go when the next one is added.
    live: Mutex<Vec<(String, Weak<Wire>)>>,
    /// The `hello` a device is answered with ([`Self::answer_hello_with`]).
    hello: Mutex<Value>,
}

impl Host {
    /// Open the host whose identity (`identity.key`) and device list
    /// (`devices.json`) live in `dir`, creating the identity on first use.
    pub fn open(dir: &Path) -> Result<Arc<Self>> {
        Self::open_with(dir, LIMITS)
    }

    /// [`Self::open`] with other bounds, for tests.
    pub(super) fn open_with(dir: &Path, limits: Limits) -> Result<Arc<Self>> {
        let identity = Identity::load_or_create(dir)?;
        let config = super::tls::server_config(identity.certified_key()?)?;
        Ok(Arc::new(Self {
            dir: dir.to_owned(),
            identity,
            config,
            limits,
            devices: Mutex::default(),
            code: Mutex::default(),
            asking: Mutex::default(),
            answered: Condvar::new(),
            requests: AtomicU64::new(0),
            live: Mutex::default(),
            hello: Mutex::new(json!({"type": "hello", "version": PROTOCOL_VERSION})),
        }))
    }

    /// Answer each device's `hello` with `hello` from now on: what the
    /// server behind this host does (its version, `closeUndo`, `exec`…),
    /// as its other clients hear it. Its `type` and `version` stay this
    /// protocol's.
    pub fn answer_hello_with(&self, mut hello: Value) {
        hello["type"] = json!("hello");
        hello["version"] = json!(PROTOCOL_VERSION);
        *self.hello.lock().unwrap() = hello;
    }

    pub fn identity(&self) -> &Identity {
        &self.identity
    }

    /// The paired devices, oldest first.
    pub fn devices(&self) -> Result<Vec<Device>> {
        let _guard = self.devices.lock().unwrap();
        devices::list(&self.dir)
    }

    /// Add the device with public key `key` (in
    /// [`Identity::public_key`]'s form). A key already listed stays as it is.
    pub fn add_device(&self, name: &str, key: &str, added: SystemTime) -> Result<()> {
        let name = name.trim();
        if name.is_empty() {
            bail!("a device needs a name");
        }
        if parse_key(key).is_none() {
            bail!("{key:?} is not a device key");
        }
        let added = added
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs();
        let _guard = self.devices.lock().unwrap();
        devices::add(
            &self.dir,
            Device {
                name: name.into(),
                key: key.into(),
                added,
            },
        )
    }

    /// Remove the device with public key `key`, and only it; `false` when no
    /// device has it. Its live connections close, and its next one is refused.
    pub fn revoke(&self, key: &str) -> Result<bool> {
        let removed = {
            let _guard = self.devices.lock().unwrap();
            devices::remove(&self.dir, key)?
        };
        for (owner, wire) in self.live.lock().unwrap().iter() {
            if owner == key
                && let Some(wire) = wire.upgrade()
            {
                wire.close();
            }
        }
        Ok(removed)
    }

    /// Track `connection` so revoking its device closes it; `false` when its
    /// device was revoked since it was admitted, which [`Self::revoke`] may
    /// have missed.
    fn track(&self, connection: &Connection) -> bool {
        {
            let mut live = self.live.lock().unwrap();
            live.retain(|(_, wire)| wire.strong_count() > 0);
            live.push((connection.peer_key().to_owned(), connection.wire()));
        }
        self.devices().is_ok_and(|listed| {
            listed
                .iter()
                .any(|entry| entry.key == connection.peer_key())
        })
    }

    /// Mint a one-time pairing code, issued at `issued` and valid for
    /// [`super::CODE_LIFETIME`], and return the link that carries it to a
    /// device dialing `address`:`port`. Replaces a code not used yet.
    pub fn pairing_link(
        &self,
        address: &str,
        port: u16,
        issued: SystemTime,
    ) -> Result<PairingLink> {
        if !valid_host(address) {
            bail!("{address:?} is not an address or host name");
        }
        if port == 0 {
            bail!("a pairing link needs a port");
        }
        let pending = PendingCode::mint(issued)?;
        let link = PairingLink {
            host: address.into(),
            port,
            code: pending.code().into(),
            fingerprint: self.identity.fingerprint(),
        };
        *self.code.lock().unwrap() = Some(pending);
        Ok(link)
    }

    /// The device asking to pair now, while its owner hasn't answered.
    pub fn request(&self) -> Option<PairingRequest> {
        let asking = self.asking.lock().unwrap();
        asking
            .as_ref()
            .filter(|asking| asking.answer.is_none())
            .map(|asking| asking.request.clone())
    }

    /// Confirm (`confirmed`) or decline the device with public key `key`
    /// that asks to pair: confirmed, it is added and admitted; declined, it
    /// is refused. `false` when no such device is asking.
    pub fn decide(&self, key: &str, confirmed: bool) -> bool {
        let mut asking = self.asking.lock().unwrap();
        match asking.as_mut() {
            Some(waiting) if waiting.request.key == key && waiting.answer.is_none() => {
                waiting.answer = Some(if confirmed { Ok(()) } else { Err(DECLINED) });
                self.answered.notify_all();
                true
            }
            _ => false,
        }
    }

    /// Refuse the device asking, if any: its listener stopped.
    fn withdraw(&self) {
        let mut asking = self.asking.lock().unwrap();
        if let Some(waiting) = asking.as_mut().filter(|asking| asking.answer.is_none()) {
            waiting.answer = Some(Err(STOPPED));
            self.answered.notify_all();
        }
    }

    /// Ask the owner about `request` and wait for the answer, up to the
    /// confirmation's lifetime. A request made meanwhile replaces it, and
    /// `asked` hears each one come and end. Refused at once when its
    /// listener has `stopped`: checked under the lock [`Self::withdraw`]
    /// takes after the listener sets it, so a request that spent its code
    /// just before the listener went is never left for the owner to confirm.
    fn ask(
        &self,
        request: PairingRequest,
        asked: &async_channel::Sender<()>,
        stopped: &AtomicBool,
    ) -> Result<(), &'static str> {
        let serial = self.requests.fetch_add(1, Ordering::Relaxed);
        let deadline = Instant::now() + self.limits.confirm_lifetime;
        let mut asking = self.asking.lock().unwrap();
        if stopped.load(Ordering::SeqCst) {
            return Err(STOPPED);
        }
        *asking = Some(Asking {
            request,
            serial,
            answer: None,
        });
        // The one it replaces, if any, learns so.
        self.answered.notify_all();
        let _ = asked.try_send(());
        let answer = loop {
            match asking.as_ref() {
                Some(waiting) if waiting.serial == serial => {
                    if let Some(answer) = waiting.answer {
                        break answer;
                    }
                }
                _ => return Err(REPLACED),
            }
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                break Err(UNANSWERED);
            }
            asking = self.answered.wait_timeout(asking, left).unwrap().0;
        };
        *asking = None;
        drop(asking);
        let _ = asked.try_send(());
        answer
    }

    /// Listen on `address` (any address and port the caller chooses; port 0
    /// picks one). Each device that authenticates arrives on
    /// [`Listener::connections`]; a refused one never does. A device asking
    /// to pair waits on [`Self::decide`], and is refused when the listener
    /// goes first.
    pub fn listen(self: &Arc<Self>, address: SocketAddr) -> Result<Listener> {
        let listener =
            TcpListener::bind(address).with_context(|| format!("could not listen on {address}"))?;
        let local_addr = listener.local_addr()?;
        // Polled, so the thread notices a stop without a connection to wake
        // it, and dropping the listener can wait for the port to close.
        listener.set_nonblocking(true)?;
        let stopped = Arc::new(AtomicBool::new(false));
        let (admitted, connections) = async_channel::unbounded();
        let (asked, requests) = async_channel::unbounded();
        let slots = Arc::new(Mutex::new(Slots::default()));
        let host = self.clone();
        let stop = stopped.clone();
        let held = slots.clone();
        let accepting = std::thread::Builder::new()
            .name("remote-listen".into())
            .spawn(move || {
                while !stop.load(Ordering::SeqCst) {
                    let (socket, peer) = match listener.accept() {
                        Ok(accepted) => accepted,
                        Err(e) if e.kind() == ErrorKind::Interrupted => continue,
                        Err(_) => {
                            std::thread::sleep(ACCEPT_PAUSE);
                            continue;
                        }
                    };
                    host.accept(socket, peer, &held, &admitted, &asked, &stop);
                }
                close_port(&listener);
            })?;
        Ok(Listener {
            host: self.clone(),
            local_addr,
            connections,
            requests,
            stopped,
            accepting: Some(accepting),
            #[cfg(test)]
            slots,
        })
    }

    /// Authenticate `socket` from `peer` on a thread of its own when a slot
    /// is free, and deliver it to `admitted`; close it at once otherwise.
    fn accept(
        self: &Arc<Self>,
        socket: TcpStream,
        peer: SocketAddr,
        slots: &Arc<Mutex<Slots>>,
        admitted: &async_channel::Sender<Connection>,
        asked: &async_channel::Sender<()>,
        stopped: &Arc<AtomicBool>,
    ) {
        let start = Instant::now();
        let address = peer.ip().to_canonical();
        // Accepted sockets may inherit the listener's non-blocking mode.
        if socket.set_nonblocking(false).is_err() || !lock_slots(slots).take(address) {
            return;
        }
        let slot = Slot {
            slots: slots.clone(),
            address,
        };
        let host = self.clone();
        let (admitted, asked, stopped) = (admitted.clone(), asked.clone(), stopped.clone());
        // A thread that can't start drops the closure, and the slot with it.
        let _ = std::thread::Builder::new()
            .name("remote-admit".into())
            .spawn(move || {
                let result = host.admit(socket, start, &asked, &stopped);
                drop(slot);
                if let Ok(connection) = result
                    && host.track(&connection)
                {
                    // Fails once the listener is gone, which closes it.
                    let _ = admitted.send_blocking(connection);
                }
            });
    }

    /// Authenticate the peer on `socket`, accepted at `start`, within the
    /// authentication deadline; a device pairing also waits for its owner.
    fn admit(
        &self,
        socket: TcpStream,
        start: Instant,
        asked: &async_channel::Sender<()>,
        stopped: &AtomicBool,
    ) -> Result<Connection> {
        let tls = rustls::ServerConnection::new(self.config.clone())?;
        let deadline = start + self.limits.auth_deadline;
        let mut session = Handshake::complete(tls.into(), socket, deadline)?;
        let key = session.peer_key()?;
        let mut message = session.receive_line()?;
        // Decided once the first line is in, so a device revoked while the
        // host waited for that line is refused.
        let known = self.devices()?.iter().any(|device| device.key == key);
        if message["type"] == "pair" {
            if !known {
                let name = match self.redeem(&message) {
                    Ok(name) => name,
                    Err(reason) => return Err(refuse(&mut session, reason)),
                };
                let code = confirmation_code()?;
                session.send(&json!({"type": "confirming", "code": code}))?;
                let request = PairingRequest {
                    name: name.clone(),
                    key: key.clone(),
                    code,
                };
                let answer = self.ask(request, asked, stopped);
                session.extend(Instant::now() + self.limits.auth_deadline);
                if let Err(reason) = answer.and_then(|()| {
                    self.add_device(&name, &key, SystemTime::now())
                        .map_err(|_| "the host could not save this device")
                }) {
                    return Err(refuse(&mut session, reason));
                }
            }
            session.send(&json!({"type": "paired"}))?;
            message = session.receive_line()?;
        } else if !known {
            return Err(refuse(&mut session, NOT_PAIRED));
        }
        if message["type"] != "hello" {
            return Err(refuse(&mut session, "expected hello"));
        }
        if message["version"] != PROTOCOL_VERSION {
            return Err(refuse(
                &mut session,
                &format!("this host speaks protocol version {PROTOCOL_VERSION}"),
            ));
        }
        let hello = self.hello.lock().unwrap().clone();
        session.send(&hello)?;
        session.into_connection(key, self.limits)
    }

    /// Poison the pairing code's lock, so the next pairing panics.
    #[cfg(test)]
    pub(super) fn poison_code(&self) {
        std::thread::scope(|scope| {
            let _ = scope
                .spawn(|| {
                    let _guard = self.code.lock().unwrap();
                    panic!("poisoned for a test");
                })
                .join();
        });
    }

    /// Spend the pending code when `request` carries it and names the
    /// device; the name. Otherwise nothing changes.
    fn redeem(&self, request: &Value) -> Result<String, &'static str> {
        let name = request["name"].as_str().unwrap_or_default().trim();
        let code = request["code"].as_str().unwrap_or_default();
        let mut pending = self.code.lock().unwrap();
        if !pending
            .as_ref()
            .is_some_and(|pending| pending.accepts(code, SystemTime::now()))
        {
            return Err(BAD_CODE);
        }
        if name.is_empty() {
            return Err("pairing needs a device name");
        }
        *pending = None;
        Ok(name.to_string())
    }
}

/// Close `socket`'s port now, not when its last descriptor closes. A child
/// started with fork (a `Command` with `pre_exec`, or one that sets `PATH`
/// for a bare program name) holds a copy of every descriptor until it execs,
/// close-on-exec ones included, so closing ours alone would leave the port
/// listening meanwhile. macOS's `disconnectx` (`<sys/socket.h>`, since 10.11)
/// acts on the socket every copy shares: TCP closes a listening one, so the
/// port is free and connections are refused. (`shutdown` refuses a listening
/// socket there with `ENOTCONN`.) Should it fail, the port is free once those
/// children exec.
#[cfg(target_os = "macos")]
pub fn close_port(socket: &TcpListener) {
    use std::ffi::c_int;
    use std::os::fd::AsRawFd as _;
    unsafe extern "C" {
        fn disconnectx(socket: c_int, association: u32, connection: u32) -> c_int;
    }
    // <sys/socket.h>: `sae_associd_t` and `sae_connid_t` are 32-bit.
    const SAE_ASSOCID_ANY: u32 = 0;
    const SAE_CONNID_ANY: u32 = 0;
    // SAFETY: the descriptor stays open while `socket` is borrowed, and the
    // call only changes the state of the socket it names.
    let closed = unsafe { disconnectx(socket.as_raw_fd(), SAE_ASSOCID_ANY, SAE_CONNID_ANY) };
    if closed == -1 {
        let error = std::io::Error::last_os_error();
        eprintln!(
            "remote access: the listening port did not close at once ({error}); \
             a child starting now keeps it until it execs"
        );
    }
}

/// Linux: `shutdown` on a listening socket stops it listening (TCP moves
/// it to CLOSE), on the socket every copy shares, so connections are refused
/// and, both bound with `SO_REUSEADDR` as `std` binds them, the port can be
/// listened on again while a forked child still holds a copy.
#[cfg(target_os = "linux")]
pub fn close_port(socket: &TcpListener) {
    use std::ffi::c_int;
    use std::os::fd::AsRawFd as _;
    unsafe extern "C" {
        fn shutdown(socket: c_int, how: c_int) -> c_int;
    }
    // <sys/socket.h>
    const SHUT_RDWR: c_int = 2;
    // SAFETY: the descriptor stays open while `socket` is borrowed, and the
    // call only changes the state of the socket it names.
    if unsafe { shutdown(socket.as_raw_fd(), SHUT_RDWR) } == -1 {
        let error = std::io::Error::last_os_error();
        eprintln!(
            "remote access: the listening port did not close at once ({error}); \
             a child starting now keeps it until it execs"
        );
    }
}

/// Elsewhere (Windows, whose sockets `std` makes non-inheritable) the port
/// closes with the socket's last descriptor.
#[cfg(not(any(target_os = "macos", target_os = "linux")))]
pub fn close_port(_: &TcpListener) {}

/// Tell the peer why it is refused; the error for the host's side.
fn refuse(session: &mut Handshake, reason: &str) -> anyhow::Error {
    let _ = session.send(&json!({"type": "refused", "reason": reason}));
    anyhow!("refused: {reason}")
}

/// A listening host. Dropping it stops accepting and frees its port before
/// it returns; connections already admitted stay open, none is delivered
/// after, and a device asking to pair is refused.
pub struct Listener {
    /// Its host, to refuse the device asking when it goes.
    host: Arc<Host>,
    local_addr: SocketAddr,
    connections: async_channel::Receiver<Connection>,
    requests: async_channel::Receiver<()>,
    stopped: Arc<AtomicBool>,
    accepting: Option<JoinHandle<()>>,
    #[cfg(test)]
    slots: Arc<Mutex<Slots>>,
}

impl Listener {
    /// The address and port actually bound.
    pub fn local_addr(&self) -> SocketAddr {
        self.local_addr
    }

    /// Every connection that authenticated, as it does.
    pub fn connections(&self) -> async_channel::Receiver<Connection> {
        self.connections.clone()
    }

    /// A signal each time a device asks to pair, and each time that request
    /// ends: [`Host::request`] says which, if any, waits.
    pub fn requests(&self) -> async_channel::Receiver<()> {
        self.requests.clone()
    }

    /// How many connections are authenticating now.
    #[cfg(test)]
    pub(super) fn authenticating(&self) -> usize {
        lock_slots(&self.slots).total
    }
}

impl Drop for Listener {
    fn drop(&mut self) {
        // Connections still authenticating can no longer be delivered, and
        // those delivered but not taken close.
        self.connections.close();
        while self.connections.try_recv().is_ok() {}
        self.stopped.store(true, Ordering::SeqCst);
        // The thread owns the socket: once it returns, the port is free.
        if let Some(accepting) = self.accepting.take() {
            let _ = accepting.join();
        }
        self.host.withdraw();
    }
}

#[cfg(test)]
mod asking_tests {
    use super::*;

    #[test]
    fn a_request_made_after_its_listener_stopped_is_refused_and_never_listed() {
        let dir = std::env::temp_dir().join(format!("pi-rpc-ask-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let host = Host::open_with(&dir, LIMITS).unwrap();
        let (asked, heard) = async_channel::unbounded();
        let request = PairingRequest {
            name: "phone".into(),
            key: "key".into(),
            code: "123 456".into(),
        };
        let stopped = AtomicBool::new(true);
        assert_eq!(host.ask(request, &asked, &stopped), Err(STOPPED));
        assert!(host.request().is_none());
        assert!(!host.decide("key", true));
        assert!(heard.try_recv().is_err());
        assert!(host.devices().unwrap().is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
