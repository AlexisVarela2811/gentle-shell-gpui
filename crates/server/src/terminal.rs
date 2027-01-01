//! PTYs owned by the relay, on Unix (Linux and macOS), through POSIX calls
//! only. The pump never waits for a peer or a PTY; it services bounded
//! batches so a busy shell doesn't starve other terminals. Only ending a
//! terminal waits, at most [`GRACE`], for what runs in it to exit.

use std::collections::VecDeque;
use std::ffi::{CStr, CString};
use std::fs::File;
use std::io::{self, Read as _, Write as _};
use std::os::fd::{AsRawFd as _, FromRawFd as _};
use std::os::unix::process::CommandExt as _;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use base64::{Engine as _, engine::general_purpose::STANDARD};
use pi_rpc::remote::{Connection, relay::DeviceMessage};
use serde_json::{Value, json};

const MAX_TERMINALS: usize = 8;
const MAX_INPUT: usize = 16 * 1024;
const MAX_PENDING: usize = 64 * 1024;
const RECENT: usize = 64 * 1024;
const CHUNK: usize = 4096;
/// How long a hung-up terminal's shell and foreground job get to exit
/// before they are killed.
const GRACE: Duration = Duration::from_secs(1);
/// At most this much output is read once a shell has ended: more than a PTY
/// holds, so a job the shell left writing can't hold the pump.
const MAX_DRAIN: usize = 4 * RECENT;

pub struct Terminals {
    // None once shutdown starts, so already admitted clients can't spawn more.
    sessions: Arc<Mutex<Option<Vec<Terminal>>>>,
    pump: thread::Thread,
}

impl Terminals {
    pub fn start() -> io::Result<Self> {
        let sessions = Arc::new(Mutex::new(Some(Vec::<Terminal>::new())));
        let shared = sessions.clone();
        let pump = thread::Builder::new()
            .name("terminal-pump".into())
            .spawn(move || {
                loop {
                    let active = {
                        let mut shared = shared.lock().unwrap();
                        let Some(sessions) = shared.as_mut() else {
                            return;
                        };
                        sessions.retain_mut(Terminal::pump);
                        !sessions.is_empty()
                    };
                    if active {
                        thread::park_timeout(Duration::from_millis(10));
                    } else {
                        thread::park();
                    }
                }
            })?;
        Ok(Self {
            sessions,
            pump: pump.thread().clone(),
        })
    }

    pub fn act(
        &self,
        number: u64,
        connection: &Arc<Connection>,
        message: DeviceMessage,
    ) -> Result<Option<Value>, String> {
        // Resolve paths before taking the PTY lock (the folder can be on a mount).
        let cwd = match &message {
            DeviceMessage::TerminalOpen { cwd, .. } => Some(super::host::folder(cwd)?),
            _ => None,
        };
        let mut state = self.sessions.lock().unwrap();
        let sessions = state.as_mut().ok_or("terminal sessions are unavailable")?;
        let controller = || Controller {
            number,
            connection: connection.clone(),
        };
        match message {
            DeviceMessage::TerminalList { id } => {
                let shells: Vec<_> = sessions
                    .iter()
                    .map(|t| (t.id.clone(), t.child.id(), t.cwd.clone()))
                    .collect();
                // The pump and other requests never wait for the system.
                drop(state);
                // Where each shell is now (after a `cd`), else where it opened.
                let list: Vec<_> = shells
                    .into_iter()
                    .map(|(terminal, pid, opened)| {
                        let cwd = pi_rpc::process_cwd(pid).unwrap_or(opened);
                        json!({"terminal": terminal, "cwd": cwd.display().to_string()})
                    })
                    .collect();
                Ok(Some(json!({"type":"terminals", "id":id, "terminals":list})))
            }
            DeviceMessage::TerminalOpen { id, rows, cols, .. } => {
                if sessions.len() >= MAX_TERMINALS {
                    return Err("too many terminal sessions".into());
                }
                let mut terminal = Terminal::open(cwd.unwrap(), rows, cols)
                    .map_err(|error| format!("could not open terminal: {error}"))?;
                if let Err(error) = terminal.attach(controller(), "terminal_opened", &id) {
                    // Finish cleanup before shutdown can take the registry.
                    terminal.end();
                    return Err(error);
                }
                sessions.push(terminal);
                self.pump.unpark();
                Ok(None)
            }
            DeviceMessage::TerminalAttach { id, terminal } => {
                find(sessions, &terminal)?.attach(controller(), "terminal_attached", &id)?;
                Ok(None)
            }
            DeviceMessage::TerminalInput { terminal, data, .. } => {
                let terminal = find(sessions, &terminal)?;
                terminal.check_controller(number)?;
                terminal.input(&data)?;
                self.pump.unpark();
                Ok(None)
            }
            DeviceMessage::TerminalResize {
                terminal,
                rows,
                cols,
                ..
            } => {
                let terminal = find(sessions, &terminal)?;
                terminal.check_controller(number)?;
                resize(&terminal.master, rows, cols)
                    .map_err(|error| format!("could not resize terminal: {error}"))?;
                Ok(None)
            }
            DeviceMessage::TerminalClose { id, terminal } => {
                let index = sessions
                    .iter()
                    .position(|t| t.id == terminal)
                    .ok_or(NO_TERMINAL)?;
                let mut closing = sessions.remove(index);
                let other = closing.controller.take().filter(|c| c.number != number);
                // The registry lock keeps shutdown from missing this child
                // between removal and reaping.
                closing.end();
                drop(state);
                if let Some(other) = other {
                    tell_exit(&other.connection, &terminal);
                }
                Ok(Some(
                    json!({"type":"terminal_closed", "id":id, "terminal":terminal}),
                ))
            }
            _ => unreachable!("only terminal requests reach the PTY manager"),
        }
    }

    pub fn detach(&self, number: u64) {
        if let Some(sessions) = self.sessions.lock().unwrap().as_mut() {
            for terminal in sessions {
                if terminal.controlled_by(number) {
                    terminal.detach();
                }
            }
        }
    }

    pub fn stop(&self) {
        let sessions = self.sessions.lock().unwrap().take();
        self.pump.unpark();
        end_all(sessions.into_iter().flatten());
    }
}

impl Drop for Terminals {
    fn drop(&mut self) {
        self.stop();
    }
}

const NO_TERMINAL: &str = "there is no such terminal";

fn find<'a>(sessions: &'a mut [Terminal], id: &str) -> Result<&'a mut Terminal, String> {
    sessions
        .iter_mut()
        .find(|t| t.id == id)
        .ok_or_else(|| NO_TERMINAL.into())
}

struct Controller {
    number: u64,
    connection: Arc<Connection>,
}

struct Terminal {
    id: String,
    cwd: PathBuf,
    child: Child,
    master: File,
    recent: VecDeque<u8>,
    pending: VecDeque<u8>,
    controller: Option<Controller>,
}

impl Terminal {
    fn open(cwd: PathBuf, rows: u16, cols: u16) -> io::Result<Self> {
        let (master, slave) = open_pty()?;
        resize(&master, rows, cols)?;
        let mut command = Command::new(shell());
        command
            .arg("-i")
            .current_dir(&cwd)
            .env("TERM", "xterm-256color")
            .stdin(Stdio::from(slave.try_clone()?))
            .stdout(Stdio::from(slave.try_clone()?))
            .stderr(Stdio::from(slave));
        // SAFETY: between fork and exec, the hook only makes syscalls
        // (setsid, ioctl) and reads errno on failure. No allocation, locks or
        // shared state. Command has already installed the slave as fd 0.
        unsafe {
            command.pre_exec(|| {
                // TIOCSCTTY's type differs between systems (macOS: u32).
                if libc::setsid() == -1
                    || libc::ioctl(libc::STDIN_FILENO, libc::TIOCSCTTY as _, 0) == -1
                {
                    return Err(io::Error::last_os_error());
                }
                Ok(())
            });
        }
        let child = command.spawn()?;
        Ok(Self {
            id: crate::saved::new_id(),
            cwd,
            child,
            master,
            recent: VecDeque::new(),
            pending: VecDeque::new(),
            controller: None,
        })
    }

    fn attach(&mut self, controller: Controller, kind: &str, id: &str) -> Result<(), String> {
        if self.controller.is_some() {
            return Err("that terminal already has a controller".into());
        }
        let conn = &controller.connection;
        let result = conn
            .send(&json!({"type":kind, "id":id, "terminal":self.id}))
            .and_then(|()| {
                for data in self.recent.make_contiguous().chunks(CHUNK) {
                    send_output(conn, &self.id, data)?;
                }
                Ok(())
            });
        result.map_err(|_| "terminal connection is closed".to_string())?;
        self.controller = Some(controller);
        Ok(())
    }

    fn controlled_by(&self, number: u64) -> bool {
        self.controller.as_ref().is_some_and(|c| c.number == number)
    }

    fn check_controller(&self, number: u64) -> Result<(), String> {
        if self.controlled_by(number) {
            Ok(())
        } else {
            Err("this client is not attached to that terminal".into())
        }
    }

    fn detach(&mut self) {
        self.controller = None;
        self.pending.clear();
    }

    fn input(&mut self, data: &str) -> Result<(), String> {
        let too_large = "terminal input exceeds 16384 bytes";
        if data.len() > MAX_INPUT.div_ceil(3) * 4 {
            return Err(too_large.into());
        }
        let data = STANDARD
            .decode(data)
            .map_err(|_| "terminal input is not valid base64")?;
        if data.len() > MAX_INPUT {
            return Err(too_large.into());
        }
        if self.pending.len() + data.len() > MAX_PENDING {
            return Err("terminal input queue is full".into());
        }
        self.pending.extend(data);
        Ok(())
    }

    /// Drain a bounded chunk from the PTY even without a controller. Check
    /// the child independently of EOF: a descendant may still hold the slave.
    /// Once the shell has ended, what it wrote is read to the end before
    /// `terminal_exit`; the jobs it left keep running, as a local shell's
    /// do. One that can't be waited for (reaped elsewhere) may still run,
    /// so it is hung up as a close hangs it up.
    fn pump(&mut self) -> bool {
        let status = self.child.try_wait();
        let exited = !matches!(status, Ok(None));
        if !exited
            && !self.pending.is_empty()
            && let Ok(count) = self.master.write(self.pending.as_slices().0)
        {
            self.pending.drain(..count);
        }
        self.read(4);
        if exited {
            if status.is_err() {
                let ending = [(session(&self.child), foreground(&self.master))];
                hang_up(&ending, || {
                    self.read(RECENT / CHUNK);
                    true
                });
            }
            self.read(MAX_DRAIN / CHUNK);
            if let Some(controller) = &self.controller {
                tell_exit(&controller.connection, &self.id);
            }
        }
        !exited
    }

    /// Read output, up to `chunks` reads, into `recent` and to the
    /// controller; stop once the PTY has none (or is hung up).
    fn read(&mut self, chunks: usize) {
        let mut bytes = [0; CHUNK];
        for _ in 0..chunks {
            let Ok(size @ 1..) = self.master.read(&mut bytes) else {
                break;
            };
            let data = &bytes[..size];
            self.recent
                .drain(..(self.recent.len() + size).saturating_sub(RECENT));
            self.recent.extend(data);
            if let Some(controller) = &self.controller
                && send_output(&controller.connection, &self.id, data).is_err()
            {
                self.detach();
            }
        }
    }

    fn end(self) {
        end_all([self]);
    }
}

/// End `terminals` as closing local terminal windows does: hang up their
/// PTYs and sessions ([`hang_up`]), then reap their shells.
fn end_all(terminals: impl IntoIterator<Item = Terminal>) {
    let mut shells = Vec::new();
    let mut ending = Vec::new();
    for terminal in terminals {
        ending.push((session(&terminal.child), foreground(&terminal.master)));
        shells.push(terminal.child);
        // Its master closes here, hanging up its PTY.
    }
    hang_up(&ending, || {
        let mut ended = true;
        for shell in &mut shells {
            ended &= !matches!(shell.try_wait(), Ok(None));
        }
        ended
    });
    shells.iter_mut().for_each(reap);
}

/// The session a terminal's shell leads (it calls `setsid`): its pid.
fn session(shell: &Child) -> libc::pid_t {
    shell.id() as libc::pid_t
}

/// The PTY's foreground process group, if it has one.
fn foreground(master: &File) -> Option<libc::pid_t> {
    // SAFETY: only reads the terminal's foreground group.
    let group = unsafe { libc::tcgetpgrp(master.as_raw_fd()) };
    (group > 1).then_some(group)
}

/// Hang up `terminals` (each its shell's session and its PTY's foreground
/// group): SIGHUP to every process group in each session, the shell's and
/// its jobs' (which `sh`, or a shell killed, doesn't hang up itself). Then,
/// once [`GRACE`] has passed, SIGKILL to what is left of each foreground
/// group ([`reap`] kills the shell); never to the other groups, so a
/// background job that ignores hangup on purpose (`nohup`) keeps running,
/// as after closing a local terminal. `settled` runs before each look
/// (reaping the shells, reading output) and says whether every shell ended.
fn hang_up(terminals: &[(libc::pid_t, Option<libc::pid_t>)], mut settled: impl FnMut() -> bool) {
    let sessions: Vec<_> = terminals.iter().map(|(session, _)| *session).collect();
    signal(&groups_in(&sessions), libc::SIGHUP);
    let until = Instant::now() + GRACE;
    loop {
        let shells_ended = settled();
        let groups = groups_in(&sessions);
        let foreground: Vec<_> = terminals
            .iter()
            .filter_map(|(_, foreground)| *foreground)
            .filter(|group| groups.contains(group))
            .collect();
        if shells_ended && foreground.is_empty() {
            return;
        }
        if Instant::now() >= until {
            signal(&foreground, libc::SIGKILL);
            return;
        }
        thread::sleep(Duration::from_millis(20));
    }
}

/// Wait for `shell`, killing it first if it still runs (it may ignore
/// hangup). One reaped elsewhere is left alone: its pid may be another's.
fn reap(shell: &mut Child) {
    if matches!(shell.try_wait(), Ok(None)) {
        let _ = shell.kill();
        let _ = shell.wait();
    }
}

/// The process groups with a process in one of `sessions`.
fn groups_in(sessions: &[libc::pid_t]) -> Vec<libc::pid_t> {
    let mut groups: Vec<_> = pids()
        .into_iter()
        // SAFETY: both only read another process's ids (-1 if it is gone).
        .filter(|&pid| sessions.contains(&unsafe { libc::getsid(pid) }))
        .map(|pid| unsafe { libc::getpgid(pid) })
        // Never 1: `kill(-1)` would signal every process.
        .filter(|&group| group > 1)
        .collect();
    groups.sort_unstable();
    groups.dedup();
    groups
}

fn signal(groups: &[libc::pid_t], signal: libc::c_int) {
    for &group in groups {
        // SAFETY: signals one process group of a terminal's session.
        unsafe {
            libc::kill(-group, signal);
        }
    }
}

/// Every process's id, from `/proc`.
#[cfg(not(target_os = "macos"))]
fn pids() -> Vec<libc::pid_t> {
    std::fs::read_dir("/proc")
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|entry| entry.file_name().to_str()?.parse().ok())
        .collect()
}

/// Every process's id, from `proc_listallpids`.
#[cfg(target_os = "macos")]
fn pids() -> Vec<libc::pid_t> {
    // SAFETY: a null buffer only asks how many there are; the second call
    // writes at most the buffer's size in bytes.
    unsafe {
        let count = libc::proc_listallpids(std::ptr::null_mut(), 0);
        let Ok(count) = usize::try_from(count) else {
            return Vec::new();
        };
        // Room for processes started between the two calls.
        let mut pids: Vec<libc::pid_t> = vec![0; count + 64];
        let size = libc::c_int::try_from(std::mem::size_of_val(pids.as_slice()))
            .unwrap_or(libc::c_int::MAX);
        let filled = libc::proc_listallpids(pids.as_mut_ptr().cast(), size);
        pids.truncate(usize::try_from(filled).unwrap_or(0));
        pids
    }
}

fn send_output(connection: &Connection, terminal: &str, data: &[u8]) -> anyhow::Result<()> {
    // The existing relay writer bounds queued bytes and closes a slow transport.
    connection
        .send(&json!({"type":"terminal_output", "terminal":terminal, "data":STANDARD.encode(data)}))
}

fn tell_exit(connection: &Connection, terminal: &str) {
    let _ = connection.send(&json!({"type":"terminal_exit", "terminal":terminal}));
}

/// The flags the PTY master opens with. Other relay threads can spawn
/// programs, which must not keep it: Linux's `posix_openpt` takes
/// `O_CLOEXEC`, so no child can inherit it between open and `fcntl`;
/// macOS documents only `O_RDWR | O_NOCTTY`, so [`open_pty`] sets
/// close-on-exec right after.
#[cfg(target_os = "linux")]
const OPENPT_FLAGS: libc::c_int = libc::O_RDWR | libc::O_NOCTTY | libc::O_CLOEXEC;
#[cfg(not(target_os = "linux"))]
const OPENPT_FLAGS: libc::c_int = libc::O_RDWR | libc::O_NOCTTY;

/// A PTY's two ends, by POSIX calls Linux and macOS share: the master from
/// `posix_openpt` ([`OPENPT_FLAGS`]; non-blocking set right after), the
/// slave opened by the name [`pty_name`] gives. Both are close-on-exec.
fn open_pty() -> io::Result<(File, File)> {
    // SAFETY: newly opened descriptors are transferred to exactly one File
    // each; fcntl only changes flags of the master this owns.
    unsafe {
        let master = libc::posix_openpt(OPENPT_FLAGS);
        if master == -1 {
            return Err(io::Error::last_os_error());
        }
        let master = File::from_raw_fd(master);
        let fd = master.as_raw_fd();
        let flags = libc::fcntl(fd, libc::F_GETFL);
        if (cfg!(not(target_os = "linux"))
            && libc::fcntl(fd, libc::F_SETFD, libc::FD_CLOEXEC) == -1)
            || flags == -1
            || libc::fcntl(fd, libc::F_SETFL, flags | libc::O_NONBLOCK) == -1
            || libc::grantpt(fd) == -1
            || libc::unlockpt(fd) == -1
        {
            return Err(io::Error::last_os_error());
        }
        let name = pty_name(fd)?;
        let slave = libc::open(
            name.as_ptr(),
            libc::O_RDWR | libc::O_NOCTTY | libc::O_CLOEXEC,
        );
        if slave == -1 {
            return Err(io::Error::last_os_error());
        }
        Ok((master, File::from_raw_fd(slave)))
    }
}

/// The slave's name, written by `ptsname_r` into a buffer of this call's
/// own (Linux; macOS since 10.13.4, below the app's minimum).
#[cfg(any(target_os = "linux", target_os = "macos"))]
fn pty_name(master: libc::c_int) -> io::Result<CString> {
    #[cfg(target_os = "macos")]
    unsafe extern "C" {
        fn ptsname_r(fd: libc::c_int, buf: *mut libc::c_char, len: libc::size_t) -> libc::c_int;
    }
    #[cfg(target_os = "linux")]
    use libc::ptsname_r;

    let mut name = [0u8; 128];
    // SAFETY: writes at most `name.len()` bytes, NUL included, into `name`.
    match unsafe { ptsname_r(master, name.as_mut_ptr().cast(), name.len()) } {
        0 => CStr::from_bytes_until_nul(&name)
            .map(CStr::to_owned)
            .map_err(io::Error::other),
        // macOS and glibc set errno; musl returns the error, negated.
        -1 => Err(io::Error::last_os_error()),
        error => Err(io::Error::from_raw_os_error(error.abs())),
    }
}

/// The slave's name, from `ptsname`. Called with the registry locked
/// (`Terminals::act`), so no other thread uses `ptsname`'s static buffer
/// meanwhile; nothing else in the server calls it.
#[cfg(not(any(target_os = "linux", target_os = "macos")))]
fn pty_name(master: libc::c_int) -> io::Result<CString> {
    // SAFETY: the result is copied before anything else can call ptsname.
    unsafe {
        let name = libc::ptsname(master);
        if name.is_null() {
            return Err(io::Error::last_os_error());
        }
        Ok(CStr::from_ptr(name).to_owned())
    }
}

fn resize(master: &File, rows: u16, cols: u16) -> io::Result<()> {
    let size = libc::winsize {
        ws_row: rows,
        ws_col: cols,
        ws_xpixel: 0,
        ws_ypixel: 0,
    };
    // SAFETY: fd stays open and the ioctl reads one initialized winsize.
    if unsafe { libc::ioctl(master.as_raw_fd(), libc::TIOCSWINSZ as _, &size) } == -1 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}

fn shell() -> PathBuf {
    std::env::var_os("SHELL")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .or_else(pi_rpc::account_shell)
        .unwrap_or_else(|| "/bin/sh".into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use pi_rpc::remote::{Stream, plain};

    /// A terminal running `child`, reading `master`, and the client that
    /// controls it.
    fn controlled(child: Child, master: File) -> (Terminal, Connection) {
        let (ours, theirs) = std::os::unix::net::UnixStream::pair().unwrap();
        let client = Connection::plain(Stream::Unix(theirs), "test".into()).unwrap();
        let connection = Arc::new(Connection::plain(Stream::Unix(ours), "test".into()).unwrap());
        let terminal = Terminal {
            id: "t".into(),
            cwd: PathBuf::from("/"),
            child,
            master,
            recent: VecDeque::new(),
            pending: VecDeque::new(),
            controller: Some(Controller {
                number: 1,
                connection,
            }),
        };
        (terminal, client)
    }

    /// What `client` hears until `terminal_exit`.
    fn output_until_exit(client: &Connection) -> Vec<u8> {
        let mut output = Vec::new();
        loop {
            let record = plain::first_message(client, Duration::from_secs(10)).expect("a record");
            if record["type"] != "terminal_output" {
                assert_eq!(record, json!({"type":"terminal_exit", "terminal":"t"}));
                return output;
            }
            output.extend(STANDARD.decode(record["data"].as_str().unwrap()).unwrap());
        }
    }

    /// Neither end of a new PTY reaches a program another relay thread
    /// spawns, and reading the master never blocks the pump.
    #[test]
    fn a_new_pty_is_close_on_exec_and_its_master_non_blocking() {
        let (master, slave) = open_pty().unwrap();
        for end in [&master, &slave] {
            // SAFETY: reads the flags of a descriptor this test owns.
            let fd_flags = unsafe { libc::fcntl(end.as_raw_fd(), libc::F_GETFD) };
            assert_ne!(fd_flags & libc::FD_CLOEXEC, 0);
        }
        // SAFETY: as above.
        let status = unsafe { libc::fcntl(master.as_raw_fd(), libc::F_GETFL) };
        assert_ne!(status & libc::O_NONBLOCK, 0);
    }

    /// The output an exited shell left is sent to its end before
    /// `terminal_exit`, more than one pump reads.
    #[test]
    fn an_exited_shell_sends_all_its_output_before_its_exit() {
        let written: Vec<u8> = (0..40_000u32).map(|i| b'a' + (i % 26) as u8).collect();
        let path = std::env::temp_dir().join(format!("gss-drain-{}", std::process::id()));
        std::fs::write(&path, &written).unwrap();
        let master = File::open(&path).unwrap();
        std::fs::remove_file(&path).unwrap();
        let mut child = Command::new("true").spawn().unwrap();
        child.wait().unwrap();
        let (mut terminal, client) = controlled(child, master);
        assert!(!terminal.pump());
        // Dropping the terminal closes its connection at once.
        let heard = output_until_exit(&client);
        assert_eq!(heard.len(), written.len());
        assert!(heard == written);
    }

    /// A shell the pump can't wait for (reaped elsewhere) is hung up as a
    /// close hangs one up: a job it left in its session gets SIGHUP too.
    #[test]
    fn a_shell_that_cannot_be_waited_for_is_hung_up_with_its_session() {
        let mut command = Command::new("/bin/sh");
        command
            .args(["-c", "sleep 300 >/dev/null 2>&1 & echo $!"])
            .stdin(Stdio::null())
            .stdout(Stdio::piped());
        // SAFETY: setsid only, as Terminal::open's hook.
        unsafe {
            command.pre_exec(|| {
                if libc::setsid() == -1 {
                    return Err(io::Error::last_os_error());
                }
                Ok(())
            });
        }
        let mut child = command.spawn().unwrap();
        let mut line = String::new();
        child
            .stdout
            .take()
            .unwrap()
            .read_to_string(&mut line)
            .unwrap();
        let job: libc::pid_t = line.trim().parse().unwrap();
        let shell = child.id() as libc::pid_t;
        let mut status = 0;
        // SAFETY: reaps this test's own child, so `try_wait` fails.
        assert_eq!(unsafe { libc::waitpid(shell, &mut status, 0) }, shell);
        let (mut terminal, client) = controlled(child, File::open("/dev/null").unwrap());
        assert!(!terminal.pump());
        output_until_exit(&client);
        // SAFETY: signal 0 only checks that this test's job exists.
        let alive = || unsafe { libc::kill(job, 0) } == 0;
        let until = std::time::Instant::now() + Duration::from_secs(5);
        while alive() && std::time::Instant::now() < until {
            thread::sleep(Duration::from_millis(50));
        }
        let survived = alive();
        if survived {
            // SAFETY: only this test's own job.
            unsafe { libc::kill(job, libc::SIGKILL) };
        }
        assert!(!survived, "job {job} outlived its shell");
    }
}
