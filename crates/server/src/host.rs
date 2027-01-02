//! The server proper: agent sessions with no window, served to clients over
//! the session relay (`pi_rpc::remote::relay`).
//!
//! A session is one `gentle-shell --mode rpc` the server started in a
//! folder a client chose (`open`). It runs until a client closes it, its
//! agent exits or the server stops; clients come and go meanwhile. The
//! server is the only reader of each agent's stream: it keeps the dialogs
//! the agent is waiting on (so the first answer, from any client, wins and
//! one that times out is resolved for everyone) and logs its stderr.
//!
//! Clients attach the way devices attach to a window's tab: a tap on the
//! agent's records (`PiProcess::tap`), a snapshot made of `get_messages`
//! and `get_state`, then every record in order, each through a forwarder
//! thread per attachment that never makes the agent or another client
//! wait. A client [`BACKLOG`] records behind is dropped. Requests go to the
//! agent with ids it numbers itself (`PiProcess::relay`), and each response
//! goes back to its client under the client's id.
//!
//! Who may connect is who can open its local endpoint (`local.rs`): a
//! socket in a folder that is the owner's alone, or on Windows a loopback
//! port whose token only the owner can read. SSH clients arrive through
//! `stdio` as that same account. With `--tailnet`, or switched on from
//! this machine (`tailnet`), the server also listens on its machine's
//! tailnet addresses and lets in whom the machine's Tailscale says the
//! caller is, when [`crate::tailnet`]'s policy allows it. A client admitted
//! as the machine's owner (this machine's programs, SSH, a paired device,
//! the owner over the tailnet) may also run a program here ([`crate::exec`])
//! and, on Unix, open a terminal here ([`crate::terminal`]), read this
//! machine's Engram the way the app's Memory does ([`crate::engram`]), and
//! list and read its files, read-only, the way the app's Files does
//! ([`crate::files`]), and sign in to model providers here, on this
//! machine's `auth.json`, the way the app's Sign in does ([`crate::login`]);
//! anyone else is refused all of them
//! ([`Via::runs_programs`]). Made host
//! (`make_host`), it keeps the owner's machine list ([`crate::role`]),
//! keeps those machines connected ([`crate::hub`]) and, switched on
//! (`--web`, or `web` from this machine), serves the phone on loopback
//! ([`crate::web`]).

mod engines;
mod library;
mod models;
mod permissions;
mod profiles;

use std::cell::Cell;
use std::collections::{HashMap, HashSet};
use std::net::TcpListener;
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, Weak, mpsc};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use anyhow::{Context as _, Result, anyhow, bail};
use gentle_core::activity::is_active_status;
use pi_rpc::desktop_rpc::{DesktopAgent, DesktopJob, DesktopRecord, decode_widget};
use pi_rpc::extensions::{RUN_AGENTS_WIDGET, RunAgents};
use pi_rpc::remote::proxy::WebProxy;
use pi_rpc::remote::relay::{self as wire, Activity, Agent, DeviceMessage, Launch, SessionInfo};
use pi_rpc::remote::{Connection, Stream, plain};
use pi_rpc::{Incoming, LaunchSpec, PiProcess, StderrTail, UiAnswer, UiMethod, UiRequest};
use serde_json::{Map, Value, json};

use crate::activations;
use crate::assignments::{self, Outcome, Run};
use crate::hub::Hub;
use crate::hub::details::{Told, dialog};
use crate::hub::letters;
use crate::hub::recent;
use crate::images::{FileIndex, Images};
use crate::local;
use crate::pairing::Pairing;
use crate::paths::{self, Paths};
use crate::role::Role;
use crate::saved::{self, Permissions, Saved};
use crate::tailnet::{self, Tailscale};
use crate::web;
use engines::{Change, Trial, Why};
use library::Library;
use models::Models;
use permissions::Waking;
use profiles::{Chosen, Unheard};

/// How the server listens besides its socket.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Options {
    /// Listen on the machine's tailnet addresses on this port.
    pub tailnet: Option<u16>,
    /// Let in anyone Tailscale identifies, not only the machine's owner.
    pub allow_identified: bool,
    /// Serve the phone on this loopback port while this machine is host.
    pub web: Option<u16>,
    /// Serve the phone requests without `Tailscale-User-Login` too.
    pub web_local: bool,
    /// Phone access behind the owner's own proxy (`--web-bind`,
    /// `--web-trusted-proxy`, `--web-identity-header`, `--web-owner`,
    /// `--web-host`); given, it replaces the saved settings once saved.
    /// `install` saves it in `web.json` instead of passing it on; `start`
    /// passes it to the server it starts.
    pub proxy: Option<WebProxy>,
}

impl Options {
    /// Parse options for `run`, `start` and `install`, in any order.
    pub fn parse(args: &[String]) -> Result<Self> {
        let mut options = Self::default();
        let mut proxy = WebProxy::default();
        let mut proxied = false;
        let port = |arg: &str, port: &str| {
            let port = port.parse::<u16>().ok().filter(|port| *port > 0);
            port.with_context(|| format!("{arg}: not a port"))
        };
        for arg in args {
            match arg.as_str() {
                "--tailnet" => options.tailnet = Some(pi_rpc::remote::tailnet::DEFAULT_PORT),
                "--tailnet-allow-identified" => options.allow_identified = true,
                "--web" => options.web = Some(web::DEFAULT_PORT),
                "--web-local" => options.web_local = true,
                other => {
                    if let Some(given) = other.strip_prefix("--tailnet=") {
                        options.tailnet = Some(port(other, given)?);
                    } else if let Some(given) = other.strip_prefix("--web=") {
                        options.web = Some(port(other, given)?);
                    } else if let Some(given) = other.strip_prefix("--web-bind=") {
                        proxy.bind = Some(
                            given
                                .parse()
                                .map_err(|_| anyhow!("{other}: not an IP address"))?,
                        );
                        proxied = true;
                    } else if let Some(given) = other.strip_prefix("--web-trusted-proxy=") {
                        proxy
                            .trusted
                            .push(given.parse().map_err(|why| anyhow!("{why}"))?);
                        proxied = true;
                    } else if let Some(given) = other.strip_prefix("--web-identity-header=") {
                        proxy.identity_header = Some(given.to_string());
                        proxied = true;
                    } else if let Some(given) = other.strip_prefix("--web-owner=") {
                        // The service files the options go to don't quote them.
                        if !given
                            .bytes()
                            .all(|byte| byte.is_ascii_alphanumeric() || b"@._+-".contains(&byte))
                        {
                            bail!("--web-owner: a login has only letters, digits and @ . _ + -");
                        }
                        proxy.owner = Some(given.to_string());
                        proxied = true;
                    } else if let Some(given) = other.strip_prefix("--web-host=") {
                        proxy.host = Some(given.to_ascii_lowercase());
                        proxied = true;
                    } else {
                        bail!("unknown option {other:?}; see gentle-shell-server help");
                    }
                }
            }
        }
        if options.allow_identified && options.tailnet.is_none() {
            bail!("--tailnet-allow-identified needs --tailnet");
        }
        if proxied {
            proxy.validate().map_err(|why| anyhow!("{why}"))?;
            options.proxy = Some(proxy);
        }
        Ok(options)
    }

    /// The arguments that give these options again.
    pub fn args(&self) -> Vec<String> {
        let mut args = Vec::new();
        if let Some(port) = self.tailnet {
            args.push(format!("--tailnet={port}"));
        }
        if self.allow_identified {
            args.push("--tailnet-allow-identified".into());
        }
        if let Some(port) = self.web {
            args.push(format!("--web={port}"));
        }
        if self.web_local {
            args.push("--web-local".into());
        }
        if let Some(proxy) = &self.proxy {
            if let Some(bind) = proxy.bind {
                args.push(format!("--web-bind={bind}"));
            }
            for net in &proxy.trusted {
                args.push(format!("--web-trusted-proxy={net}"));
            }
            if let Some(header) = &proxy.identity_header {
                args.push(format!("--web-identity-header={header}"));
            }
            if let Some(owner) = &proxy.owner {
                args.push(format!("--web-owner={owner}"));
            }
            if let Some(host) = &proxy.host {
                args.push(format!("--web-host={host}"));
            }
        }
        args
    }
}

/// Why phone access is off although it is switched on.
const NOT_HOST: &str = "this machine isn't the host: make it the host to serve phone access";

/// How often phone access switched on, on the host, but not serving (its
/// port taken) is tried again, until it serves, is switched off, the
/// machine steps down or the server stops.
const WEB_RETRY: Duration = Duration::from_secs(30);

/// How many of a session's records may wait for one client. One that falls
/// this far behind is dropped: its connection closes.
const BACKLOG: usize = 256;

/// Bytes a client may have unread before its forwarder waits for it.
const WINDOW: usize = 1024 * 1024;

/// How often a forwarder waiting on its client looks again.
const WAIT_STEP: Duration = Duration::from_millis(20);

/// How long a tailnet listener sleeps with nothing to accept: its stop's wait.
const ACCEPT_PAUSE: Duration = Duration::from_millis(50);

/// How often a tailnet switched on but not listening at start (Tailscale
/// not running yet) is tried again, at first and then after
/// [`TAILNET_RETRY_FAST_FOR`].
const TAILNET_RETRY: Duration = Duration::from_secs(5);
const TAILNET_RETRY_FAST_FOR: Duration = Duration::from_secs(180);
const TAILNET_RETRY_SLOW: Duration = Duration::from_secs(60);

/// How long a client has to say `hello`.
const HELLO_DEADLINE: Duration = Duration::from_secs(10);

/// How long an agent has to exit after it is asked to.
const STOP_GRACE: Duration = Duration::from_secs(5);

const NOT_ATTACHED: &str = "this client is not attached to that session";
const NO_SESSION: &str = "there is no such session";
const BOT_AGENT: &str = "a bot session runs only on Gentle Shell";
const NOT_OWNER_EXEC: &str = "only this machine's owner may run commands on it";
const NOT_OWNER_ENGRAM: &str = "only this machine's owner may read its memory";
const NOT_OWNER_INTERCOM: &str = "only this machine's owner may let its agents write to others";
const NOT_OWNER_FILES: &str = "only this machine's owner may read its files";
const NOT_OWNER_LOGIN: &str = "only this machine's owner may sign in to its providers";

/// How long an agent has to say which conversation file it writes.
const FILE_DEADLINE: Duration = Duration::from_secs(5);

/// The same, for a bot session's agent when the server starts: the other
/// saved sessions start with it, and often Engram too. Nobody is told of a
/// failure, and nothing tries again until the next start. Clients wait
/// meanwhile, so it has an end.
const RESTORE_FILE_DEADLINE: Duration = Duration::from_secs(20);

const DEFAULT_IDLE_TIMEOUT: u64 = 30 * 60;
const IDLE_SWEEP_STEP: Duration = Duration::from_secs(1);
const IDLE_TIMEOUT_FILE: &str = "idle-timeout.json";
/// How long a session stays asleep before the sweep closes it, in seconds.
/// Never, without the file.
const CLOSE_ASLEEP_FILE: &str = "close-asleep.json";
const IDLE_SWEEP_FLOOR: u64 = 5 * 60;

fn idle_sweep_floor() -> u64 {
    #[cfg(debug_assertions)]
    if let Some(seconds) = std::env::var("GENTLE_SHELL_SERVER_TEST_IDLE_FLOOR_SECS")
        .ok()
        .and_then(|seconds| seconds.parse().ok())
    {
        return seconds;
    }
    IDLE_SWEEP_FLOOR
}

/// Read the login shell again when its last read failed, before an agent
/// starts. It may take 5 s: never under a lock other sessions wait for.
fn retry_failed_login_path() {
    #[cfg(debug_assertions)]
    if let Some(seconds) = std::env::var("GENTLE_SHELL_SERVER_TEST_LOGIN_RETRY_SECS")
        .ok()
        .and_then(|seconds| seconds.parse().ok())
    {
        return pi_rpc::retry_failed_login_path(Duration::from_secs(seconds));
    }
    pi_rpc::retry_failed_login_path(pi_rpc::FAILED_READ_RETRY);
}

/// The seconds saved in `file` of the state folder, or `default`.
fn load_seconds(dir: &Path, file: &str, default: u64) -> u64 {
    let path = dir.join(file);
    match std::fs::read_to_string(&path) {
        Ok(text) => match serde_json::from_str::<u64>(&text) {
            Ok(seconds) => return seconds,
            Err(error) => eprintln!("could not read {}: {error}", path.display()),
        },
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => eprintln!("could not read {}: {error}", path.display()),
    }
    default
}

/// How quiet a session must be before an explicit `hibernate` takes it:
/// longer than the instant between a prompt's response and the `agent_start`
/// that says its turn began, and longer than a settled turn takes to look
/// idle, so neither is slept on. Short next to the idle timeout the server
/// sweeps by (minutes), so it never delays a session that is really idle.
const QUIET: Duration = Duration::from_secs(2);

/// Why a client elsewhere may not say how an agent starts.
const CHOOSES_START: &str = "only a client on this machine may choose how an agent starts";

#[cfg(test)]
struct NotifyWriteProbe {
    dir: PathBuf,
    ready: mpsc::Sender<()>,
    reached: mpsc::Sender<()>,
    release: Mutex<mpsc::Receiver<()>>,
    clients: Mutex<Vec<std::thread::JoinHandle<()>>>,
}

#[cfg(test)]
static NOTIFY_WRITE_PROBE: Mutex<Option<Arc<NotifyWriteProbe>>> = Mutex::new(None);

#[cfg(test)]
fn notify_write_probe(dir: &Path) -> Option<Arc<NotifyWriteProbe>> {
    NOTIFY_WRITE_PROBE
        .lock()
        .unwrap()
        .as_ref()
        .filter(|probe| probe.dir == dir)
        .cloned()
}

/// The phone access settings `serve` starts with: the saved switch and
/// proxy, replaced by what `options` give. The proxy options replace the
/// saved settings once saved; until then it doesn't serve, and a `web`
/// message with them saves them again. The switch given counts once
/// saved; saved settings that can't be used stay as they are, to be
/// fixed, and so does the switch.
fn start_web_settings(
    paths: &Paths,
    options: &Options,
) -> (tailnet::Switch, WebProxy, Option<String>) {
    let web_file = paths.dir.join("web.json");
    let (saved_switch, saved_proxy) = web::read_settings(&web_file, web::DEFAULT_PORT);
    let mut web_switch = saved_switch;
    // The identity the saved settings name, for the options that replace
    // them: the phones enrolled for another owner hear no more.
    let saved_identity = saved_proxy.as_ref().ok().map(WebProxy::identity);
    let (mut web_proxy, mut web_invalid) = match saved_proxy {
        Ok(proxy) => (proxy, None),
        Err(why) => (WebProxy::default(), Some(why)),
    };
    if options.web.is_some() || options.proxy.is_some() {
        if let Some(port) = options.web {
            web_switch = tailnet::Switch {
                enabled: true,
                port,
            };
        }
        match &options.proxy {
            // The proxy options replace the saved settings once saved; until
            // then it doesn't serve, and a `web` message with them saves
            // them again.
            Some(proxy) => {
                // The owner changed with these options: the phones
                // enrolled for the old one are not the new owner's. Their
                // subscriptions are cleared for good before the change is
                // accepted, so a restart can never load them again; a
                // clearing that can't be persisted refuses the change and
                // the saved settings stay.
                // Settings that can't be used are replaced.
                let owner_changed = saved_identity != Some(proxy.identity());
                let revocation = if owner_changed {
                    web::clear_subscriptions(&paths.dir)
                } else {
                    Ok(())
                };
                match revocation {
                    Err(error) => {
                        web_invalid = Some(format!(
                            "could not clear the push subscriptions of the previous owner: {error:#}"
                        ));
                    }
                    Ok(()) => match web::write_settings(&web_file, web_switch, proxy) {
                        Ok(()) => {
                            web_proxy = proxy.clone();
                            web_invalid = None;
                        }
                        Err(error) => {
                            web_invalid = Some(format!(
                                "could not save the phone access settings: {error:#}"
                            ));
                        }
                    },
                }
            }
            // The switch given counts once saved; saved settings that can't
            // be used stay as they are, to be fixed, and so does the switch.
            None => {
                let saved = web_invalid.is_none()
                    && web::write_settings(&web_file, web_switch, &web_proxy)
                        .inspect_err(|error| {
                            eprintln!(
                                "could not save the phone access switch, so it stays as \
                                 saved: {error:#}"
                            );
                        })
                        .is_ok();
                if !saved {
                    web_switch = saved_switch;
                }
            }
        }
    }
    (web_switch, web_proxy, web_invalid)
}

/// Serve at the endpoint in `paths`, and on the tailnet when `options` say
/// so, until a client asks the server to stop.
pub fn serve(paths: &Paths, options: &Options) -> Result<()> {
    paths.create()?;
    // Keep the lock file stable: the OS releases its lock when the last
    // holder closes it, including after an unexpected process exit.
    let ownership = Arc::new(local::acquire_state_lock(paths)?);
    // An older server may not participate in the lock but can still answer.
    // Check without publishing our endpoint before fallible initialization.
    local::ensure_available(paths)?;
    // With --tailnet it listens there or doesn't start; else as this
    // machine's programs last switched it.
    let mut switch = tailnet::Switch::load(&paths.dir);
    let tailnet = match options.tailnet {
        Some(port) => {
            let bound = listen_on_tailnet(port, options.allow_identified)?;
            // Its port is kept, for when the switch is turned on later.
            if switch.port != port {
                let kept = tailnet::Switch { port, ..switch };
                if let Err(error) = kept.save(&paths.dir) {
                    eprintln!("could not save the tailnet switch: {error:#}");
                }
            }
            switch = tailnet::Switch {
                enabled: true,
                port,
            };
            Some(bound)
        }
        None => None,
    };
    // With --web it serves the phone while host; else as last switched.
    let (web_switch, web_proxy, web_invalid) = start_web_settings(paths, options);
    if let Some(why) = &web_invalid {
        eprintln!("{why}");
    }
    let listener = local::Listener::bind_checked(paths)?;
    eprintln!(
        "gentle-shell-server {} listening at {}",
        crate::VERSION,
        listener.describe()
    );
    // Without them it still serves everything else, and says it has none.
    #[cfg(unix)]
    let terminals = crate::terminal::Terminals::start()
        .inspect_err(|error| eprintln!("serving without terminals: {error}"))
        .ok();
    #[cfg(unix)]
    let has_terminals = terminals.is_some();
    #[cfg(not(unix))]
    let has_terminals = false;
    let server = Arc::new(Server {
        _ownership: Some(ownership.clone()),
        paths: paths.clone(),
        state: Mutex::new(State {
            idle_timeout: load_seconds(&paths.dir, IDLE_TIMEOUT_FILE, DEFAULT_IDLE_TIMEOUT),
            close_asleep: load_seconds(&paths.dir, CLOSE_ASLEEP_FILE, 0),
            idle_floor: idle_sweep_floor(),
            ..State::default()
        }),
        assignment_writes: Mutex::default(),
        counter: AtomicU64::new(0),
        pairing: Mutex::new(Pairing::load(&paths.dir, hello(has_terminals))),
        tailnet: Mutex::new(Tailnet {
            switch,
            allow_identified: options.allow_identified,
            listening: None,
            error: None,
        }),
        role: Mutex::new(Role::load(&paths.dir)),
        instance: saved::new_id(),
        hub: Mutex::default(),
        #[cfg(unix)]
        terminals,
        logins: Arc::default(),
        models: Mutex::default(),
        library: Mutex::default(),
        intercom: crate::intercom::Intercom::load(&paths.dir),
        web: Mutex::new(Web {
            switch: web_switch,
            proxy: web_proxy,
            invalid: web_invalid,
            local: options.web_local,
            running: None,
            error: None,
            retry: None,
            stopping: false,
        }),
    });
    server.restore();
    // Recover due intake before admitting clients, after the restore so a
    // session it starts is not started again. What it queues starts once,
    // through the owner's start path.
    server.reconcile_activations();
    if let Err(error) = server.ensure_idle_worker(&mut server.state.lock().unwrap()) {
        eprintln!("could not start the idle session sweep: {error}");
    }
    crate::intercom::resume(&server);
    server.apply_hosting(None);
    // Its own endpoint listens: the hub reaches this machine there.
    server.apply_web(None, None, None);
    match tailnet {
        Some(bound) => {
            let listening = server.run_tailnet(bound);
            server.tailnet.lock().unwrap().listening = Some(listening);
        }
        None if switch.enabled => {
            server.apply_tailnet(None);
            if server.tailnet.lock().unwrap().listening.is_none() {
                server.retry_tailnet();
            }
        }
        None => {}
    }
    let (activation_stop, activation_wait) = mpsc::channel::<()>();
    let activation_server = server.clone();
    let activation_task = std::thread::Builder::new()
        .name("bot-activations".into())
        .spawn(move || {
            while activation_wait.recv_timeout(Duration::from_secs(60))
                == Err(mpsc::RecvTimeoutError::Timeout)
            {
                activation_server.reconcile_activations();
            }
        })
        .inspect_err(|error| eprintln!("could not start daily bot activation checks: {error}"));
    let token: Option<Arc<str>> = listener.token().map(Arc::from);
    #[cfg(test)]
    if let Some(probe) = notify_write_probe(&paths.dir) {
        let _ = probe.ready.send(());
    }
    loop {
        let socket = listener.accept();
        if server.stopping() {
            drop(activation_stop);
            let worker = server.state.lock().unwrap().idle_worker.take();
            if let Some((stop, task)) = worker {
                drop(stop);
                let _ = task.join();
            }
            if let Ok(task) = activation_task {
                let _ = task.join();
            }
            server.stop();
            break;
        }
        let Ok(socket) = socket else {
            continue;
        };
        let (server, token) = (server.clone(), token.clone());
        let spawned = std::thread::Builder::new()
            .name("client".into())
            .spawn(move || {
                let Ok(connection) = Connection::plain(local::relay_stream(socket), "local".into())
                else {
                    return;
                };
                // Windows: the token first, or nothing.
                if let Some(token) = token {
                    let first = plain::first_message(&connection, HELLO_DEADLINE);
                    if !first.is_some_and(|first| local::presents(&first, &token)) {
                        return;
                    }
                }
                server.admit(connection, Via::Local, None);
            });
        match spawned {
            #[cfg(test)]
            Ok(task) if notify_write_probe(&paths.dir).is_some() => {
                notify_write_probe(&paths.dir)
                    .unwrap()
                    .clients
                    .lock()
                    .unwrap()
                    .push(task);
            }
            Ok(_) => {}
            Err(error) => eprintln!("could not serve a client: {error}"),
        }
    }
    // Dropping the listener removes the endpoint.
    drop(listener);
    eprintln!("stopped");
    Ok(())
}

/// The `hello` the server answers every client with: its version, what it
/// does (`terminals`: whether it has terminals) and the system it runs on.
/// Its pairing host answers paired devices with it as it is (`pairing.rs`);
/// the other clients' adds the machine list's role and this run's id, which
/// a paired device may not read.
pub fn hello(terminals: bool) -> Value {
    let mut hello = plain::hello();
    hello["server"] = json!(crate::VERSION);
    // `close` with `undo` keeps the agent that long (plain::closes_with_undo).
    hello["closeUndo"] = json!(true);
    // A listed question is answered without attaching (plain::answers_listed).
    hello["answerListed"] = json!(true);
    // It runs `exec` for the machine's owner (plain::runs_exec), reads its
    // Engram (plain::runs_engram) and its files (plain::runs_files) for the
    // same clients, and when it has terminals (Unix) opens them for them
    // too (plain::supports_terminal_sessions).
    hello["exec"] = json!(true);
    hello["engram"] = json!(true);
    hello["files"] = json!(true);
    // It signs in to providers here for the same clients (plain::runs_login).
    hello["login"] = json!(true);
    // It links its agents with another machine's for the same clients
    // (pi_rpc::remote::intercom::supports).
    hello["intercom"] = json!(true);
    // It says what its desktop app wears (wire::supports_theme).
    hello["theme"] = json!(true);
    // It takes `hold` from a client with a tab on one of its sessions
    // (wire::supports_hold): the idle sweep skips it while the client is here.
    hello["holdsAsleep"] = json!(true);
    // It runs sessions on other agents (wire::supports_agents).
    hello["agents"] = json!(true);
    if terminals {
        hello["terminalSessions"] = json!(true);
    }
    hello["os"] = json!(std::env::consts::OS);
    // Its agents inherit it and can't follow pnpm's junctions
    // (plain::redirection_guarded): the app starts one without it.
    if pi_rpc::redirection_guard() {
        hello["redirectionGuard"] = json!(true);
    }
    hello
}

/// The tailnet listeners bound, with who may come in that way and, when
/// MagicDNS names the machine, its address there.
type Bound = (Tailscale, tailnet::Policy, Vec<TcpListener>, Option<String>);

/// Bind `port` on each of this machine's tailnet addresses, and read who
/// may come in that way and, when MagicDNS names the machine, its address
/// there (`tailscale://<name>:<port>`).
fn listen_on_tailnet(port: u16, allow_identified: bool) -> Result<Bound> {
    let tailscale = Tailscale::find()?;
    let status = tailscale.status()?;
    let policy = tailnet::Policy::new(&status, allow_identified)?;
    let mut listeners = Vec::new();
    for ip in &status.addresses {
        let listener = TcpListener::bind((*ip, port))
            .with_context(|| format!("could not listen on {ip} port {port}"))?;
        eprintln!("listening on the tailnet at {}", listener.local_addr()?);
        // Polled, so a stop needs no caller to wake it.
        listener.set_nonblocking(true)?;
        listeners.push(listener);
    }
    eprintln!("{}", policy.describe());
    let reached = status
        .name
        .as_ref()
        .map(|name| format!("tailscale://{name}:{port}"));
    Ok((tailscale, policy, listeners, reached))
}

pub(crate) struct Server {
    /// Where it listens, to wake the accept loop when it stops.
    paths: Paths,
    state: Mutex<State>,
    /// Serialize assignment and reply writes and consistent reply reads without session state.
    /// It holds the assignments whose launch is in flight, by their reserved session id.
    assignment_writes: Mutex<HashMap<String, String>>,
    /// Numbers clients and attachments; sessions have saved ids.
    counter: AtomicU64,
    /// Its pairing host, for devices that pair with a code.
    pairing: Mutex<Pairing>,
    tailnet: Mutex<Tailnet>,
    /// Whether it keeps the machine list.
    role: Mutex<Role>,
    /// This run of the server, in `hello`: a host tells itself by it.
    instance: String,
    /// While host, its machines kept connected.
    hub: Mutex<Option<Arc<Hub>>>,
    /// Phone access.
    web: Mutex<Web>,
    /// Terminals ([`crate::terminal`]), for whoever may run a program here;
    /// `None` when they couldn't start.
    #[cfg(unix)]
    terminals: Option<crate::terminal::Terminals>,
    /// Sign-in helpers ([`crate::login`]), for the same clients.
    logins: Arc<crate::login::Logins>,
    /// What each agent offers, for the lists of every session.
    models: Mutex<Models>,
    /// What reads and saves the profiles for the sessions whose agent doesn't.
    library: Mutex<Library>,
    /// Its agents and other machines' writing to each other.
    pub(crate) intercom: crate::intercom::Intercom,
    // Drop last: detached client workers and other fields may still write.
    _ownership: Option<Arc<std::fs::File>>,
}

/// Phone access: how it is switched, and while it serves, where.
struct Web {
    switch: tailnet::Switch,
    /// How it sits behind the owner's own proxy; the default without.
    proxy: WebProxy,
    /// Why the proxy settings saved in `web.json` can't be used: until new
    /// ones are saved, it doesn't serve and changes nothing else.
    invalid: Option<String>,
    /// `--web-local`.
    local: bool,
    running: Option<web::Running>,
    /// Why it doesn't serve although it is switched on.
    error: Option<String>,
    /// While it is tried again ([`WEB_RETRY`]); dropped to stop that.
    retry: Option<mpsc::Sender<()>>,
    /// The server is stopping: nothing changes or is saved any more, so a
    /// change from Desktop can't land in `web.json` after `stop` (the
    /// command) returned, over what `install` saved then.
    stopping: bool,
}

/// The tailnet listener: how it is switched, and while it listens, where.
struct Tailnet {
    switch: tailnet::Switch,
    /// `--tailnet-allow-identified`.
    allow_identified: bool,
    listening: Option<Listening>,
    /// Why it isn't listening although it is switched on.
    error: Option<String>,
}

/// A tailnet listener running: a thread per address.
struct Listening {
    /// Where the tailnet reaches it, with MagicDNS.
    address: Option<String>,
    /// Tells its threads to stop, which they check between callers.
    stop: Arc<AtomicBool>,
    threads: Vec<std::thread::JoinHandle<()>>,
}

impl Listening {
    /// Stop listening: once this returns, nothing listens on its port.
    fn stop(self) {
        self.stop.store(true, Ordering::SeqCst);
        for thread in self.threads {
            let _ = thread.join();
        }
    }
}

/// How a client came in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Via {
    /// The local endpoint: a program of this account on this machine (the
    /// app, or `stdio` over SSH).
    Local,
    /// The tailnet listener, as whom its policy lets in: the machine's
    /// owner in Tailscale, or not (`--tailnet-allow-identified`).
    Tailnet { owner: bool },
    /// The pairing host, as a paired device.
    Paired,
}

impl Via {
    fn is_owner(self) -> bool {
        matches!(self, Self::Local | Self::Tailnet { owner: true })
    }

    /// Whether it may run a program here (`exec`), open a terminal, read
    /// this machine's Engram or files, or sign in to providers here: this
    /// machine's own programs
    /// (SSH comes in as one), a device the owner paired and confirmed, and
    /// the owner over the tailnet; not someone let in only by
    /// `--tailnet-allow-identified`.
    fn runs_programs(self) -> bool {
        matches!(
            self,
            Self::Local | Self::Paired | Self::Tailnet { owner: true }
        )
    }
}

/// What a stopped agent leaves for a client that came in as `via`: its exit
/// code when known, and its last stderr lines only when the client may run
/// programs here ([`Via::runs_programs`]). Deny by default: an unknown client
/// (or one that cannot be proven to be an owner) gets no lines.
fn stop_details(
    via: Option<Via>,
    tail: &StderrTail,
    code: Option<i32>,
) -> (Option<i32>, Vec<String>) {
    let lines = if via.is_some_and(Via::runs_programs) {
        tail.lines()
    } else {
        Vec::new()
    };
    (code, lines)
}

/// [`stop_details`] of `session` when its agent stopped; nothing while it
/// runs.
fn session_stop_details(via: Option<Via>, session: &Session) -> (Option<i32>, Vec<String>) {
    if session.ended.is_none() {
        return (None, Vec::new());
    }
    stop_details(via, &session.stderr_tail, session.exit_code)
}

/// A refused client message: why, and for a stopped agent's attach refusal
/// its exit code and last stderr lines, already passed through
/// [`stop_details`], from the same state snapshot as the reason.
struct Refusal {
    reason: String,
    exit_code: Option<i32>,
    stderr: Vec<String>,
}

impl From<String> for Refusal {
    fn from(reason: String) -> Self {
        Self {
            reason,
            exit_code: None,
            stderr: Vec::new(),
        }
    }
}

impl From<&str> for Refusal {
    fn from(reason: &str) -> Self {
        reason.to_string().into()
    }
}

#[derive(Default)]
struct State {
    sessions: Vec<Session>,
    /// A verified conversation before publication, or a saved bot session
    /// whose agent could not be restored. Keep both in the normal store.
    parked_bots: Vec<(Saved, Option<&'static str>)>,
    clients: Vec<Client>,
    idle_timeout: u64,
    /// Seconds asleep before the sweep closes a session; 0 never does.
    close_asleep: u64,
    /// The log said once that an older app keeps the sleeping ones open.
    older_app_told: bool,
    idle_floor: u64,
    idle_worker: Option<(mpsc::Sender<()>, std::thread::JoinHandle<()>)>,
    stopping: bool,
    /// The saved sessions are being brought back: nothing is saved until all
    /// were, or a server killed meanwhile would lose the ones to come.
    restoring: bool,
    /// Its agents were asked to exit, the last step of stopping. What each
    /// session was doing then is what the stop cut: from here on a run that
    /// ends was ended, and one that starts is cut too. None gets another
    /// agent.
    ending: bool,
}

struct Session {
    id: String,
    title: String,
    cwd: PathBuf,
    /// Its agent, while it is awake. `None` while it hibernates: nothing of
    /// it runs, its conversation stays, and it stays listed until a client
    /// attaches to it or writes to it, which starts the agent again
    /// ([`Server::wake_locked`]).
    process: Option<Arc<PiProcess>>,
    /// Bumped each time the agent is replaced or put to sleep (`restart`,
    /// `hibernate`, `wake`), so the follower of an agent that was replaced
    /// leaves the session alone, and the exit of one that hibernated is
    /// neither a failure nor its end.
    generation: u64,
    /// Held while its agent starts again ([`Server::wake_locked`]) and
    /// while it is put to sleep ([`Server::hibernate`]): several clients
    /// waking it at once start one agent, and a wake never meets a hibernate
    /// halfway.
    wake: Arc<Mutex<()>>,
    /// How its agent was started, when a client on this machine chose
    /// (`open` with `launch`): a restart starts it the same way.
    launch: Option<Launch>,
    /// The agent it runs, whatever starts it again; `None` is Gentle Shell.
    agent: Option<Agent>,
    /// A model of another agent was chosen in it.
    change: Option<Change>,
    /// What the user allows in it, whatever runs it.
    permissions: Permissions,
    /// The profile the user chose in it.
    profile: Option<String>,
    /// Why it doesn't run where its profile says, until it works again.
    notice: Option<Why>,
    /// The models chosen in it that didn't fail, the last one last.
    chosen: Vec<Chosen>,
    /// The commands Gentle Shell runs now, or asks about, by their call, and
    /// whether its `bash` does.
    commands: HashMap<String, (String, bool)>,
    /// While its agent, just started, hasn't taken the permission mode.
    waking: Option<Waking>,
    /// Its agent went to another conversation, whose file isn't known yet.
    left: bool,
    /// The same, until its agent is asked for that file.
    unasked: bool,
    /// Selects the dedicated launch profile on restart, not session access.
    bot_id: Option<String>,
    /// The dialogs the agent waits on, oldest first, each with when it
    /// arrived (Unix ms).
    questions: Vec<(UiRequest, u64)>,
    /// Its to-do, its failed turn and what was said about its questions.
    told: Told,
    /// What the list last said of these ([`Session::extras`]).
    extras: Map<String, Value>,
    /// A run is going: from `agent_start` to `agent_settled`.
    running: bool,
    /// Subagents and background jobs it started that still run (`agent:` or
    /// `job:` and their id): it works on while they do, its turn over.
    background: std::collections::BTreeSet<String>,
    /// The subagent each `subagent_cancel` call under way stops, by call.
    cancels: HashMap<String, String>,
    /// Why the agent stopped on its own, failing. The session stays listed
    /// with it until a client closes it.
    ended: Option<String>,
    /// What explains why its agent stopped: a bounded tail of its stderr
    /// lines and its exit code (none when a signal ended it). Both reset when
    /// a new agent starts.
    stderr_tail: StderrTail,
    exit_code: Option<i32>,
    /// A client closed it, so its agent's exit is no failure.
    closing: bool,
    /// A client closed it with an undo window: its agent runs on, listed
    /// `closed` and not saved, until the close is undone by an attach or
    /// its window ends ([`Server::close_later`]). Dropping it (an undo, a
    /// newer close, the session gone) ends that close's timer at once.
    closed: Option<mpsc::Sender<()>>,
    /// What the list last said it was doing and when activity last changed,
    /// work was started or continued, or the agent was started (Unix ms).
    activity: Activity,
    since: u64,
    /// Idle age starts here until the agent first does work. Starting an
    /// agent alone does not impose the explicit hibernate quiet window.
    awake_since: Instant,
    last_activity: Option<Instant>,
    /// When it went to sleep (Unix ms: it survives a restart), while it
    /// sleeps.
    asleep_since: Option<u64>,
    /// When the sweep last saw a client on it, or when it was listed: after a
    /// restart or a cut, its tabs get the sweep's floor to come back before a
    /// close for sleeping too long.
    last_followed: Instant,
    work: Work,
    /// Its conversation file, as `get_state` last said: what a restart
    /// resumes.
    session_file: Option<String>,
    /// Brought back after a restart, and no run since.
    restored: bool,
    /// A server stopped while it was at work ([`Self::unfinished`]), and no
    /// run since. A stop alone doesn't set it: work still under way when the
    /// agent ends counts by itself, and work the agent says it cut on its way
    /// out sets it. Kept across restarts, sleeps and wakes until then, so
    /// whoever comes back to it is told.
    interrupted: bool,
    /// Its title is the name its agent gave it, which a prompt never
    /// replaces.
    named: bool,
    /// The large images of the history last sent to a client, which it
    /// fetches by reference ([`Images`]).
    images: Images,
    /// Where its conversation file holds each large image, for the ones
    /// `images` no longer keeps: shared with the `get_image` reads.
    image_file: Arc<Mutex<FileIndex>>,
}

impl Session {
    /// Take the name its agent gave it; whether the title changed. An empty
    /// name keeps the title it has.
    fn rename(&mut self, name: &str) -> bool {
        let name = name.trim();
        if name.is_empty() {
            return false;
        }
        self.named = true;
        if self.title == name {
            return false;
        }
        self.title = name.to_string();
        true
    }

    /// What it is doing now: a failure, then a question, then a run or
    /// work it left running in the background.
    fn current(&self) -> Activity {
        if self.ended.is_some() {
            Activity::Error
        } else if !self.questions.is_empty() {
            Activity::Waiting
        } else if self.running || !self.background.is_empty() {
            Activity::Working
        } else {
            Activity::Idle
        }
    }

    /// Whether a turn or work it left in the background is under way, or
    /// waits for an answer: what it last said of its work still holds.
    fn at_work(&self) -> bool {
        matches!(self.current(), Activity::Working | Activity::Waiting)
    }

    /// Whether the server ending now leaves something of it cut, or an
    /// earlier end did and it hasn't run since. A question alone doesn't
    /// count: one a turn asked has the turn running.
    fn unfinished(&self) -> bool {
        self.interrupted || self.running || !self.background.is_empty()
    }

    /// What its entry in the list has for the Command center.
    fn extras(&self) -> Map<String, Value> {
        let idle = self.current() == Activity::Idle;
        let mut extras = self.told.listed(self.at_work(), idle, self.awake());
        if let Some(question) = self
            .questions
            .first()
            .and_then(|(q, at)| wire::Question::of(q, *at))
        {
            extras.insert("question".into(), question.to_json());
        }
        if let Some(model) = self.change.as_ref().and_then(Change::listed) {
            extras.insert("nextModel".into(), json!(model));
        }
        extras
    }

    /// Whether an agent of it runs now.
    fn awake(&self) -> bool {
        self.process.is_some()
    }

    /// Whether it sleeps: nothing of it runs, nor is about to.
    fn asleep(&self) -> bool {
        self.asleep_now() && self.change.is_none()
    }

    /// The same, although it may be about to change what runs it.
    fn asleep_now(&self) -> bool {
        !self.awake() && self.ended.is_none()
    }

    /// Whether a client could attach to it now, waking it when it
    /// hibernated.
    fn available(&self) -> bool {
        !self.closing
            && self.ended.is_none()
            && self.process.as_ref().is_none_or(|process| !process.ended())
    }

    fn note_activity(&mut self) {
        self.since = now_ms();
        self.last_activity = Some(Instant::now());
        self.work.probe_delay = 0;
        self.work.probe_skips = 0;
    }

    fn sync_work(&mut self) {
        if self.work.sync(&mut self.told) {
            self.note_activity();
        }
        for (order, took) in std::mem::take(&mut self.work.answered) {
            self.settle_choice(order, took);
        }
        if self.told.left() {
            self.starts_anew();
            self.left = true;
            self.unasked = true;
        }
    }

    fn idle_past(&self, seconds: u64) -> bool {
        seconds != 0
            && self.awake()
            && self.available()
            && self.last_activity.unwrap_or(self.awake_since).elapsed()
                > Duration::from_secs(seconds)
    }

    /// Why it may not hibernate now (S4), or nothing: never one with a run,
    /// background work or a question it waits on, one closing or closed,
    /// nor one that ended. The server also checks an assignment's launch
    /// reservation: after launch, its activity says whether it works.
    fn hibernate_refusal(&self) -> Option<String> {
        if self.ended.is_some() || self.process.as_ref().is_some_and(|process| process.ended()) {
            return Some("that session has ended".into());
        }
        if self.closed.is_some() {
            return Some("that session is closed".into());
        }
        if self.closing {
            return Some("that session is closing".into());
        }
        if self.change.as_ref().is_some_and(Change::is_trying) {
            return Some("that session is changing its model".into());
        }
        if self.waking.is_some() {
            return Some("that session is starting".into());
        }
        if self.running {
            return Some("that session is running a turn".into());
        }
        if !self.questions.is_empty() {
            return Some("that session is waiting for an answer".into());
        }
        if !self.background.is_empty() {
            return Some("that session has background work running".into());
        }
        None
    }
}
/// The agent generation's outstanding work, independent of relay clients.
#[derive(Default)]
struct Work {
    records: Option<async_channel::Receiver<Value>>,
    pending: HashMap<String, Instant>,
    /// What clients asked that is answered later than their request is, and
    /// the server has to hear.
    unheard: Vec<Unheard>,
    /// The `set_model` requests, by the agent's id, with [`Asked::order`].
    models: HashMap<String, u64>,
    /// Those that were answered, and whether the agent took the model.
    answered: Vec<(u64, bool)>,
    /// The last widget with the agents of `run_agent`: nobody can ask for it,
    /// so who attaches later is told it.
    run_agents: Option<Value>,
    probe_delay: u8,
    probe_skips: u8,
}

impl Work {
    fn track(process: &PiProcess) -> Self {
        let (send, receive) = async_channel::unbounded();
        process.tap(send);
        Self {
            records: Some(receive),
            ..Self::default()
        }
    }

    fn relay(&mut self, process: &PiProcess, command: Value) -> anyhow::Result<String> {
        let id = process.relay(command)?;
        self.pending.insert(id.clone(), Instant::now());
        Ok(id)
    }

    /// Whether the agent emitted an event or answered a non-read request.
    /// All other Desktop widget records are replies or widget clears.
    /// `told` hears every record.
    fn sync(&mut self, told: &mut Told) -> bool {
        let Some(records) = &self.records else {
            return false;
        };
        let mut active = false;
        for _ in 0..records.len() {
            let Ok(record) = records.try_recv() else {
                break;
            };
            told.note(&record);
            if record["type"] == "response" {
                let (id, took) = (&record["id"], record["success"] == true);
                // Nothing more comes of one that failed.
                self.unheard.retain(|asked| took || *id != asked.sent);
                let model = id.as_str().and_then(|id| self.models.remove(id));
                self.answered.extend(model.map(|order| (order, took)));
            }
            if record["widgetKey"] == RUN_AGENTS_WIDGET {
                self.run_agents = record["widgetLines"].is_array().then(|| record.clone());
            }
            active |= match record["type"].as_str() {
                // The tap synthesizes these for answers and expiry. The
                // server already records those at the source.
                Some("extension_ui_response") => false,
                Some("response") => record["id"]
                    .as_str()
                    .is_some_and(|id| self.pending.remove(id).is_some()),
                Some("extension_ui_request")
                    if record["widgetKey"] == pi_rpc::desktop_rpc::WIDGET_KEY =>
                {
                    record["widgetLines"][0]
                        .as_str()
                        .and_then(|line| serde_json::from_str::<Value>(line).ok())
                        .is_some_and(|line| line["kind"] == "event")
                }
                _ => true,
            };
        }
        active
    }

    fn busy(&mut self, timeout: u64) -> bool {
        let stale_after = Duration::from_secs(timeout.max(DEFAULT_IDLE_TIMEOUT));
        self.pending.retain(|_, sent| sent.elapsed() < stale_after);
        self.unheard
            .retain(|asked| asked.since.elapsed() < stale_after);
        !self.pending.is_empty() || !self.unheard.is_empty()
    }

    fn defer_probe(&mut self) {
        // 1, 2, 4, … up to 128 passes (about two minutes at the normal cadence).
        self.probe_delay = self.probe_delay.saturating_mul(2).clamp(1, 128);
        self.probe_skips = self.probe_delay;
    }

    fn skip_probe(&mut self) -> bool {
        let skipped = self.probe_skips != 0;
        self.probe_skips = self.probe_skips.saturating_sub(1);
        skipped
    }
}

/// Tell `process`, just started for session `id`, what it goes on with.
fn tell(id: &str, process: &PiProcess, first: Vec<Value>) {
    for command in first {
        if let Err(error) = process.relay(command) {
            eprintln!("session {id}: could not tell its agent how it goes on: {error:#}");
        }
    }
}

/// What a session in `cwd` is called until something says what it is
/// about: its folder's name.
fn folder_title(cwd: &std::path::Path) -> String {
    cwd.file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| cwd.display().to_string())
}

/// A user message's first line of text, or the names of its files when it has
/// none, as a title: at most [`TITLE_CHARS`] characters, `…` when cut. `None`
/// without either, or for what wakes an agent, which nobody wrote.
fn prompt_title(content: &Value) -> Option<String> {
    let text = match content {
        Value::String(text) => text.as_str(),
        Value::Array(blocks) => blocks
            .iter()
            .find(|block| block["type"] == "text")
            .and_then(|block| block["text"].as_str())?,
        _ => return None,
    };
    if gentle_core::transcript::is_agent_wake(text) {
        return None;
    }
    let text = gentle_core::attachments::summary(text);
    let line = text.lines().map(str::trim).find(|line| !line.is_empty())?;
    let mut title: String = line.chars().take(TITLE_CHARS).collect();
    if line.chars().count() > TITLE_CHARS {
        title.push('…');
    }
    Some(title)
}

/// The longest title a prompt gives a session.
const TITLE_CHARS: usize = 80;

/// Keep `background` up to date with a tool result's or notice's `details`:
/// a Gentle Agents subagent (`gentleAgents`, by `taskId`) or a background
/// job (`gentleJobs`, by `jobId`) runs while its status says so. Whether it
/// changed.
fn note_background(background: &mut std::collections::BTreeSet<String>, details: &Value) -> bool {
    let (key, live) = if let Some(agent) = details.get("gentleAgents") {
        let Some(id) = agent["taskId"].as_str() else {
            return false;
        };
        // Its messages and questions name it without a status: no change.
        let Some(status) = agent["status"].as_str() else {
            return false;
        };
        (
            format!("agent:{id}"),
            matches!(
                status,
                "running" | "queued" | "starting" | "started" | "pending" | "waiting"
            ),
        )
    } else if let Some(job) = details.get("gentleJobs") {
        let Some(id) = job["jobId"].as_str() else {
            return false;
        };
        (format!("job:{id}"), job["status"] == "running")
    } else {
        return false;
    };
    if live {
        background.insert(key)
    } else {
        background.remove(&key)
    }
}

/// Drop from `background` the subagent a `subagent_cancel` call stopped: its
/// result names none, and a cancelled one sends no notice. Only the call's
/// start names it, and a call may start and never run, so `cancels` keeps the
/// task by call until the call ends. Whether it changed.
fn note_cancel(
    background: &mut std::collections::BTreeSet<String>,
    cancels: &mut HashMap<String, String>,
    event: &Value,
) -> bool {
    let Some(call) = event["toolCallId"].as_str() else {
        return false;
    };
    if event["type"] == "tool_execution_start" {
        if event["toolName"] == "subagent_cancel"
            && let Some(task) = event["args"]["task_id"].as_str()
        {
            cancels.insert(call.into(), format!("agent:{task}"));
        }
        return false;
    }
    cancels
        .remove(call)
        .is_some_and(|task| event["isError"] != true && background.remove(&task))
}

/// Whether a subagent's or job's `status` says it was stopped before its end.
fn was_cut(status: &Value) -> bool {
    matches!(status.as_str(), Some("cancelled" | "stopped"))
}

/// [`was_cut`] of the subagent or job a tool result's or notice's `details`
/// tell of.
fn background_cut(details: &Value) -> bool {
    was_cut(&details["gentleAgents"]["status"]) || was_cut(&details["gentleJobs"]["status"])
}

/// Drop from `background` the subagents a desktop `agents_update` lists as
/// ended: the only word of one its owner stopped. If it changed, whether one
/// of them [`was_cut`].
fn note_agents_ended(
    background: &mut std::collections::BTreeSet<String>,
    request: &UiRequest,
) -> Option<bool> {
    if background.is_empty() {
        return None;
    }
    // Only a record of the protocol counts, as in the app.
    let Ok(Some(DesktopRecord::Event(record))) = decode_widget(request) else {
        return None;
    };
    if record.event != "agents_update" {
        return None;
    }
    let mut ended = None;
    for agent in record.data["agents"].as_array().into_iter().flatten() {
        if let (Some(id), Some("completed" | "failed" | "cancelled" | "timed_out")) =
            (agent["id"].as_str(), agent["status"].as_str())
            && background.remove(&format!("agent:{id}"))
        {
            ended = Some(ended == Some(true) || was_cut(&agent["status"]));
        }
    }
    ended
}

/// Keep in `background` the jobs at work of an agent that isn't Gentle Shell,
/// when `request` says them all (a desktop `jobs_update`). If it changed,
/// whether one that was there [`was_cut`]. Gentle Shell says its own in its
/// tools' results ([`note_background`]).
fn note_jobs(
    background: &mut std::collections::BTreeSet<String>,
    request: &UiRequest,
) -> Option<bool> {
    let Ok(Some(DesktopRecord::Event(record))) = decode_widget(request) else {
        return None;
    };
    let jobs = record.jobs_update().ok()?.jobs;
    let before = background.clone();
    background.retain(|key| !key.starts_with("job:"));
    let at_work = jobs.iter().filter(|job| job.ended_at.is_none());
    background.extend(at_work.map(|job| format!("job:{}", job.id)));
    let cut = |job: &DesktopJob| {
        was_cut(&json!(job.status)) && before.contains(&format!("job:{}", job.id))
    };
    (*background != before).then(|| jobs.iter().any(cut))
}

/// Keep in `background` the agents of `run_agent` at work, when `request` says
/// them. If it changed, whether one that was there [`was_cut`].
fn note_run_agents(
    background: &mut std::collections::BTreeSet<String>,
    request: &UiRequest,
) -> Option<bool> {
    let told = RunAgents::told(&request.method)?;
    let before = background.clone();
    background.retain(|key| !key.starts_with("run-agent:"));
    let at_work = told.agents.iter().filter(|a| is_active_status(&a.status));
    background.extend(at_work.map(|agent| format!("run-agent:{}", agent.id)));
    let cut = |agent: &DesktopAgent| {
        was_cut(&json!(agent.status)) && before.contains(&format!("run-agent:{}", agent.id))
    };
    (*background != before).then(|| told.agents.iter().any(cut))
}

/// An assignment's run as its owner sees it: the stored outcome, whether its
/// session is live now or why it could not be brought back, and, while it
/// is live, its activity as the sessions list reports it.
fn run_summary(state: &State, run: Option<&Run>) -> (Value, Option<Activity>) {
    let session_id = run.and_then(|run| run.session_id.as_deref());
    let (outcome, reason) = run.map_or(("queued", None), |run| run.outcome.status());
    let live = session_id.and_then(|id| {
        state
            .sessions
            .iter()
            .find(|session| session.id == id && session.available())
    });
    let unavailable = session_id.and_then(|id| {
        state
            .parked_bots
            .iter()
            .find(|(saved, _)| saved.id == id)
            .and_then(|(_, reason)| *reason)
    });
    let mut summary = json!({"state": outcome, "sessionId": session_id,
        "sessionAvailable": live.is_some()});
    if let Some(reason) = reason {
        summary["reason"] = json!(reason);
    }
    if let Some(reason) = unavailable {
        summary["unavailableReason"] = json!(reason);
    }
    (summary, live.map(|session| session.activity))
}

pub(crate) fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| since.as_millis() as u64)
}

struct Client {
    number: u64,
    connection: Arc<Connection>,
    attached: Vec<Attachment>,
    /// The sessions its tabs are on (`hold`), awake or asleep: the idle
    /// sweep skips them while this client is connected.
    held: HashSet<String>,
    /// It read or set the idle timeout, as the desktop app does on connecting,
    /// and `close_asleep`, which only an app that sends `hold` knows.
    asked_idle_timeout: bool,
    asked_close_asleep: bool,
    /// Only one that came in through the local endpoint may choose how an
    /// agent starts; a paired device may not touch the machine list.
    via: Via,
    /// Held by an exec's, an Engram read's or a file read's answer from
    /// waiting for the client to catch up
    /// until it is sent, so answers go one at a time: however many end
    /// together, at most one large answer is queued beyond [`WINDOW`].
    exec_turn: Arc<Mutex<()>>,
    /// Its `get_image` requests, answered in order by one worker of its own
    /// ([`Server::image_worker`]), started at its first.
    image_asks: Option<mpsc::Sender<ImageAsk>>,
}

impl Client {
    fn new(number: u64, connection: Connection, via: Via) -> Self {
        Self {
            number,
            connection: Arc::new(connection),
            attached: Vec::new(),
            held: HashSet::new(),
            asked_idle_timeout: false,
            asked_close_asleep: false,
            via,
            exec_turn: Arc::default(),
            image_asks: None,
        }
    }
}

/// A client's `get_image`: the image `reference` of `session`, answered
/// under the client's request `id`.
struct ImageAsk {
    session: String,
    id: String,
    reference: String,
}

/// The conversation and whether the agent can safely stop, from `get_state`.
struct AgentState {
    file: Option<String>,
    name: Option<String>,
    busy: bool,
    data: Value,
}

impl AgentState {
    /// Why its agent can't be stopped: a turn or a compaction, which may have
    /// said nothing.
    fn refusal(&self) -> Option<&'static str> {
        self.busy.then_some("that session is running a turn")
    }
}

/// What starting a session's agent takes.
struct Start {
    id: String,
    title: String,
    cwd: PathBuf,
    launch: Option<Launch>,
    agent: Option<Agent>,
    bot_id: Option<String>,
    resume: Option<String>,
    restored: bool,
    permissions: Permissions,
    profile: Option<String>,
    interrupted: bool,
}

struct Attachment {
    session: String,
    number: u64,
    /// The client's id of each request in flight, by the agent's id.
    pending: Pending,
    paging: Option<crate::history::History>,
    /// What sends this client this session's records, while its agent is
    /// awake. `None` once the session hibernated and until a wake starts the
    /// agent again: the client stays attached, so what it sends next is
    /// written to the new agent, and what that agent says follows through
    /// the forwarder of the new [`Forwarding`].
    forwarding: Option<Forwarding>,
}

/// One client's follow of one session's agent: its forwarder's records and
/// the gate that ends it.
struct Forwarding {
    gate: Gate,
    /// Its forwarder's records: closed when it ends, so a forwarder waiting
    /// on a quiet agent stops now and lets go of the client's connection.
    records: Arc<async_channel::Receiver<Value>>,
}

impl Drop for Forwarding {
    fn drop(&mut self) {
        self.gate.close();
        self.records.close();
    }
}

/// A command of a client for a session's agent.
struct Asked {
    client: u64,
    attachment: u64,
    /// The client's id of it.
    id: String,
    /// When the server got it: a later one has a higher number.
    order: u64,
    pure_read: bool,
    command: Value,
}

struct PendingRequest {
    id: String,
    history: Option<u64>,
    /// What the client is answered, whatever the agent says.
    answer: Option<Value>,
    /// When it was asked.
    since: Instant,
}

impl PendingRequest {
    /// A client's request `id`, whose answer is `record`.
    fn answered(id: &str, record: Value) -> Self {
        Self {
            id: id.into(),
            history: None,
            answer: Some(record),
            since: Instant::now(),
        }
    }
}

type Pending = Arc<Mutex<HashMap<String, PendingRequest>>>;

/// Whether an attachment's forwarder may still send. A send holds it, and
/// it is closed before the client is told it was detached, so nothing the
/// forwarder sends follows that message.
#[derive(Clone, Default)]
struct Gate(Arc<Mutex<GateState>>);

#[derive(Default)]
struct GateState {
    /// Closed: the attachment is gone, or its agent is replaced.
    closed: bool,
    /// The session hibernated: its forwarder parks, waiting for the agent to
    /// start again, instead of ending and letting go of the client.
    parked: bool,
}

impl Gate {
    fn close(&self) {
        self.0.lock().unwrap().closed = true;
    }

    /// Park the forwarder: its agent is asleep, and it follows the one a
    /// wake starts.
    fn park(&self) {
        self.0.lock().unwrap().parked = true;
    }

    /// Whether it was parked by a session that hibernated.
    fn parked(&self) -> bool {
        self.0.lock().unwrap().parked
    }

    fn send(&self, connection: &Connection, message: &Value) -> Result<(), End> {
        let closed = self.0.lock().unwrap();
        if closed.closed {
            return Err(End::Detached);
        }
        connection.send(message).map_err(|_| End::Behind)
    }
}

/// Why a forwarder stopped.
enum End {
    /// The client fell [`BACKLOG`] records behind, or its connection closed.
    Behind,
    /// The session's agent stopped.
    Stopped,
    /// The attachment is gone: its gate closed.
    Detached,
    /// Its agent hibernated: the attachment stays, and a wake starts a
    /// forwarder for it again.
    Parked,
}

impl State {
    fn client(&mut self, number: u64) -> Option<&mut Client> {
        self.clients
            .iter_mut()
            .find(|client| client.number == number)
    }

    fn attachment(&mut self, number: u64, session: &str) -> Option<&Attachment> {
        self.client(number)?
            .attached
            .iter()
            .find(|a| a.session == session)
    }

    /// The session that client `number`'s attachment `serial` follows through
    /// the forwarder with `gate`; nothing once another one follows it, or is
    /// about to.
    fn follows(&mut self, number: u64, serial: u64, gate: &Gate) -> Option<String> {
        let client = self.client(number)?;
        let attached = client.attached.iter().find(|a| a.number == serial)?;
        let forwarding = attached.forwarding.as_ref()?;
        if !Arc::ptr_eq(&forwarding.gate.0, &gate.0) || gate.parked() {
            return None;
        }
        let id = attached.session.clone();
        let change = self.session(&id).and_then(|found| found.change.as_ref());
        (!change.is_some_and(Change::is_trying)).then_some(id)
    }

    /// Session `id` while generation `generation` of its agent runs.
    fn live(&mut self, id: &str, generation: u64) -> Option<&mut Session> {
        self.session(id)
            .filter(|session| session.generation == generation)
    }

    /// Whether session `id` is listed and can be attached to, waking it when
    /// it hibernated.
    fn available(&self, id: &str) -> bool {
        self.sessions
            .iter()
            .any(|session| session.id == id && session.available())
    }

    fn has_idle_worker(&self) -> bool {
        !self.stopping
            && self
                .idle_worker
                .as_ref()
                .is_some_and(|(_, task)| !task.is_finished())
    }

    fn sweep_timeout(&self) -> u64 {
        if self.idle_timeout == 0 {
            0
        } else {
            self.idle_timeout.max(self.idle_floor)
        }
    }

    /// Whether a client is on session `id`: attached to it, or with a tab on
    /// it (`hold`).
    fn followed(&self, id: &str) -> bool {
        self.clients.iter().any(|client| {
            client.held.contains(id) || client.attached.iter().any(|a| a.session == id)
        })
    }

    /// Whether a desktop app from before `hold` is connected. It doesn't say
    /// which of its tabs it left asleep, so any session may be one of them.
    fn older_app(&self) -> bool {
        self.clients
            .iter()
            .any(|client| client.asked_idle_timeout && !client.asked_close_asleep)
    }

    /// Whether session `id` has been asleep for longer than the machine's
    /// setting allows and nothing known needs it: no client on it, and nothing
    /// under way or waiting.
    fn due_asleep(&mut self, launching: &HashMap<String, String>, id: &str) -> bool {
        let (after, floor) = (self.close_asleep, self.idle_floor);
        if self.stopping
            || after == 0
            || self.followed(id)
            || launching.values().any(|session| session == id)
        {
            return false;
        }
        let limit = after.max(floor).saturating_mul(1000);
        self.session(id).is_some_and(|session| {
            !session.awake()
                && session.hibernate_refusal().is_none()
                && session
                    .asleep_since
                    .is_some_and(|since| now_ms().saturating_sub(since) > limit)
        })
    }

    /// Whether session `id` is quiet and has no busy work, and during an
    /// automatic sweep whether its idle time exceeds the effective timeout
    /// and no client holds it.
    fn may_hibernate(
        &mut self,
        launching: &HashMap<String, String>,
        id: &str,
        sweep: bool,
    ) -> Result<(), String> {
        if launching.values().any(|session| session == id) {
            return Err("that session is starting a bot assignment".into());
        }
        // Only the sweep leaves a held session alone: an explicit `hibernate`
        // still sleeps it.
        if sweep && self.clients.iter().any(|client| client.held.contains(id)) {
            return Err("that session is held by a connected client".into());
        }
        let (timeout, stopping) = (self.sweep_timeout(), self.stopping);
        let session = self.session(id).ok_or(NO_SESSION)?;
        session.sync_work();
        if sweep && (stopping || !session.idle_past(timeout)) {
            return Err("that session is no longer due to hibernate".into());
        }
        if let Some(reason) = session.hibernate_refusal() {
            return Err(reason);
        }
        if session.work.busy(timeout)
            || session.last_activity.is_some_and(|at| at.elapsed() < QUIET)
        {
            return Err("that session is running a turn".into());
        }
        let written = self
            .clients
            .iter()
            .flat_map(|client| client.attached.iter())
            .any(|attachment| {
                attachment.session == id && !attachment.pending.lock().unwrap().is_empty()
            });
        if written {
            return Err("that session is running a turn".into());
        }
        Ok(())
    }

    /// Take session `id`'s agent from it, to stop it. Everyone that follows it
    /// keeps following: its forwarder parks until another one starts.
    fn take_agent(&mut self, id: &str) -> Option<Arc<PiProcess>> {
        for client in &mut self.clients {
            for attachment in &mut client.attached {
                if attachment.session == id
                    && let Some(forwarding) = &attachment.forwarding
                {
                    forwarding.gate.park();
                }
            }
        }
        let session = self.session(id)?;
        // The exit of the agent it just lost is neither its failure nor its
        // end: its follower is of a generation it left.
        session.generation += 1;
        session.work = Work::default();
        session.commands.clear();
        // Without one it holds no images: a fetch reads them from its file.
        session.images = Images::default();
        session.told.sleeps();
        session.process.take()
    }

    fn session(&mut self, id: &str) -> Option<&mut Session> {
        self.sessions.iter_mut().find(|session| session.id == id)
    }

    /// Why client `via` may not attach to `id` because its agent stopped,
    /// with its stop details from this same snapshot; nothing when the
    /// session is unknown or its agent didn't stop.
    fn stopped_refusal(&self, via: Option<Via>, id: &str) -> Option<Refusal> {
        let session = self.sessions.iter().find(|session| session.id == id)?;
        let why = session.ended.as_deref()?;
        let (exit_code, stderr) = stop_details(via, &session.stderr_tail, session.exit_code);
        Some(Refusal {
            reason: format!("that session's agent stopped: {why}"),
            exit_code,
            stderr,
        })
    }

    fn sessions(&self) -> Value {
        let list: Vec<SessionInfo> = self
            .sessions
            .iter()
            .map(|s| SessionInfo {
                id: s.id.clone(),
                title: s.title.clone(),
                cwd: Some(s.cwd.display().to_string()),
                activity: Some(s.activity),
                since: Some(s.since),
                error: s.ended.clone(),
                restored: s.restored,
                interrupted: s.interrupted,
                closed: s.closed.is_some(),
                hibernated: s.asleep(),
                session_file: s.session_file.clone(),
                // Its extras say it.
                question: None,
                agent: s.agent,
            })
            .collect();
        let mut message = wire::sessions(&list);
        for (ix, session) in self.sessions.iter().enumerate() {
            for (name, value) in session.extras() {
                message["sessions"][ix][name] = value;
            }
        }
        message
    }

    /// Bring session `id`'s listed activity and extras up to date; whether
    /// either changed, so the list must be sent again.
    fn refresh(&mut self, id: &str) -> bool {
        let Some(session) = self.session(id) else {
            return false;
        };
        let extras = session.extras();
        let same = extras == session.extras;
        session.extras = extras;
        let now = session.current();
        if now == session.activity {
            return !same;
        }
        session.activity = now;
        session.note_activity();
        true
    }

    /// [`Self::refresh`], then send the list when it changed.
    fn touched(&mut self, id: &str) {
        let told = self.session(id).is_some_and(|s| s.told.has_letters());
        if self.refresh(id) || told {
            self.announce();
        }
    }

    /// Send every client the session list, after it changed, with what was
    /// told since the last one, which goes to the clients there now alone: no
    /// list asked for says it.
    fn announce(&mut self) {
        let mut sessions = self.sessions();
        for (ix, session) in self.sessions.iter_mut().enumerate() {
            let letters = session.told.letters();
            if !letters.is_empty() {
                sessions["sessions"][ix]["messages"] = letters.into();
            }
        }
        for client in &self.clients {
            let _ = client.connection.send(&sessions);
        }
    }

    /// Save the sessions to bring back after a restart, at `path`. Not
    /// while stopping: they are taken out then, and must stay saved
    /// ([`Server::stop`] saves them).
    fn persist(&self, path: &Path) {
        if let Err(error) = self.save(path) {
            eprintln!("could not save the sessions: {error:#}");
        }
    }

    fn save(&self, path: &Path) -> Result<()> {
        if self.stopping || self.restoring {
            return Ok(());
        }
        saved::write(path, &self.saved())
    }

    /// The sessions to bring back after a restart, as they are now.
    fn saved(&self) -> Vec<Saved> {
        // One closed and waiting to stop doesn't come back after a restart.
        self.sessions
            .iter()
            .filter(|s| s.closed.is_none())
            .map(|s| Saved {
                id: s.id.clone(),
                title: s.title.clone(),
                cwd: s.cwd.display().to_string(),
                session_file: s.session_file.clone(),
                launch: s.launch.clone(),
                // A change that hasn't worked yet isn't brought back.
                agent: s.change.as_ref().and_then(Change::from).unwrap_or(s.agent),
                bot_id: s.bot_id.clone(),
                hibernated: s.asleep(),
                asleep_since: s.asleep_since,
                permissions: s.permissions.clone(),
                profile: s.profile.clone(),
                interrupted: s.unfinished(),
            })
            .chain(self.parked_bots.iter().map(|(saved, _)| saved.clone()))
            .collect()
    }
}

impl Server {
    pub(crate) fn next(&self) -> u64 {
        self.counter.fetch_add(1, Ordering::Relaxed) + 1
    }

    /// Its state folder.
    pub(crate) fn dir(&self) -> &Path {
        &self.paths.dir
    }

    pub(crate) fn has_client(&self, number: u64) -> bool {
        self.state.lock().unwrap().client(number).is_some()
    }

    /// The sessions whose agent runs.
    pub(crate) fn hosted(&self) -> Vec<crate::intercom::Hosted> {
        let state = self.state.lock().unwrap();
        state
            .sessions
            .iter()
            .filter(|session| session.ended.is_none() && !session.closing)
            .filter_map(|session| {
                Some(crate::intercom::Hosted {
                    id: session.id.clone(),
                    generation: session.generation,
                    title: session.title.clone(),
                    process: session.process.clone()?,
                })
            })
            .collect()
    }

    /// Where the sessions to bring back after a restart are saved.
    fn saved_path(&self) -> PathBuf {
        self.paths.dir.join("sessions.json")
    }

    /// Start again the sessions saved by a previous run, with their ids and
    /// conversations. A failed ordinary restore is dropped as before. A bot
    /// conversation is retained so a later server run can still resume it.
    fn restore(self: &Arc<Self>) {
        let saved = match saved::read(&self.saved_path()) {
            Ok(saved) => saved,
            Err(error) => {
                eprintln!("no sessions restored: {error:#}");
                return;
            }
        };
        // A save must not discard a bot entry that failed this time.
        {
            let mut state = self.state.lock().unwrap();
            state.restoring = true;
            state.parked_bots.extend(
                saved
                    .iter()
                    .filter(|entry| entry.bot_id.is_some())
                    .cloned()
                    .map(|entry| (entry, None)),
            );
        }
        for entry in saved {
            let cwd = PathBuf::from(&entry.cwd);
            // Ordinary sessions can start afresh. Bot sessions must resume
            // their own conversation.
            let resume = entry
                .session_file
                .clone()
                .filter(|file| entry.bot_id.is_some() || Path::new(file).is_file());
            let started = if entry.bot_id.is_some() && resume.is_none() {
                Err(
                    "the bot conversation file is unavailable; assignment input was not replayed"
                        .into(),
                )
            } else if !cwd.is_dir() {
                Err(format!("its folder {} is gone", entry.cwd))
            } else if entry.hibernated {
                // Asleep when the server stopped: listed, and nothing of it
                // starts until a client attaches to it or writes to it —
                // unless it is a bot whose conversation is gone, which is not
                // brought back either, on the rule the awake restore applies
                // by starting it.
                if let Some(bot_id) = &entry.bot_id
                    && !resume.as_deref().is_some_and(|file| {
                        bot_conversation(self.legacy_bot_sessions(bot_id).as_deref(), file, true)
                    })
                {
                    Err(
                        "the bot conversation file is unavailable in this account's sessions folder"
                            .into(),
                    )
                } else {
                    self.restore_hibernated(&entry, cwd, resume);
                    Ok(())
                }
            } else {
                self.start(Start {
                    id: entry.id.clone(),
                    title: entry.title.clone(),
                    cwd,
                    launch: entry.launch.clone(),
                    agent: entry.agent,
                    bot_id: entry.bot_id.clone(),
                    resume,
                    restored: true,
                    permissions: entry.permissions.clone(),
                    profile: entry.profile.clone(),
                    interrupted: entry.interrupted,
                })
            };
            match started {
                Ok(()) if entry.hibernated => {
                    eprintln!("session {}: restored, hibernated", entry.id)
                }
                Ok(()) => eprintln!("session {}: restored", entry.id),
                Err(why) => {
                    eprintln!("session {}: not restored: {why}", entry.id);
                    if let Some((_, reason)) = self
                        .state
                        .lock()
                        .unwrap()
                        .parked_bots
                        .iter_mut()
                        .find(|(saved, _)| saved.id == entry.id)
                    {
                        *reason = Some(
                            "could not restore the bot session; its saved conversation was retained",
                        );
                    }
                }
            }
        }
        let known: Vec<String> = {
            let mut state = self.state.lock().unwrap();
            state.restoring = false;
            state.persist(&self.saved_path());
            let listed = state.sessions.iter().map(|session| session.id.clone());
            let parked = state.parked_bots.iter().map(|(saved, _)| saved.id.clone());
            listed.chain(parked).collect()
        };
        // Those of sessions closed while a file couldn't be deleted, or
        // that weren't brought back.
        crate::uploads::sweep(&self.paths.dir, |id| known.iter().any(|known| known == id));
    }

    /// List the saved session `entry` without starting its agent: it was
    /// hibernated when this server last stopped, so it comes back asleep,
    /// its conversation ready and nothing of it running, until a client
    /// attaches to it or writes to it ([`Self::wake_locked`]).
    fn restore_hibernated(&self, entry: &Saved, cwd: PathBuf, resume: Option<String>) {
        let mut state = self.state.lock().unwrap();
        // A list from before `asleepSince`: a session sleeps once it has been
        // quiet for the idle timeout, so that long after its conversation was
        // last written. Without a conversation, all that is known is that it
        // sleeps now.
        let asleep_since = entry.asleep_since.unwrap_or_else(|| {
            let written = resume.as_ref().and_then(|file| {
                let written = std::fs::metadata(file).ok()?.modified().ok()?;
                written.duration_since(UNIX_EPOCH).ok()
            });
            let quiet = Duration::from_secs(state.sweep_timeout().max(DEFAULT_IDLE_TIMEOUT));
            let now = now_ms();
            written.map_or(now, |written| {
                (written.saturating_add(quiet).as_millis() as u64).min(now)
            })
        });
        state.sessions.push(Session {
            id: entry.id.clone(),
            title: entry.title.clone(),
            cwd,
            process: None,
            generation: 0,
            wake: Arc::default(),
            launch: entry.launch.clone(),
            agent: entry.agent,
            change: None,
            permissions: entry.permissions.clone(),
            profile: entry.profile.clone(),
            notice: None,
            chosen: Vec::new(),
            commands: HashMap::new(),
            waking: None,
            left: false,
            unasked: false,
            bot_id: entry.bot_id.clone(),
            questions: Vec::new(),
            told: Told::default(),
            extras: Map::new(),
            running: false,
            background: Default::default(),
            cancels: Default::default(),
            ended: None,
            stderr_tail: StderrTail::new(),
            exit_code: None,
            closing: false,
            closed: None,
            activity: Activity::Idle,
            since: now_ms(),
            awake_since: Instant::now(),
            last_activity: None,
            asleep_since: Some(asleep_since),
            last_followed: Instant::now(),
            work: Work::default(),
            session_file: resume,
            // Nothing of it ran when the server stopped: it was asleep.
            restored: false,
            interrupted: entry.interrupted,
            named: false,
            images: Images::default(),
            image_file: Arc::default(),
        });
        // It is listed, not a bot session whose agent could not be brought
        // back.
        state.parked_bots.retain(|(saved, _)| saved.id != entry.id);
    }

    /// Ask session `id`'s agent for its conversation file, on a thread of
    /// its own, and save it when it changed.
    fn remember_file_later(self: &Arc<Self>, id: &str) {
        let server = Arc::downgrade(self);
        let id = id.to_string();
        let _ = std::thread::Builder::new()
            .name("session-file".into())
            .spawn(move || {
                if let Some(server) = server.upgrade() {
                    server.remember_file(&id);
                    server.ask_context(&id);
                }
            });
    }

    /// Ask session `id`'s agent how much of its context is used: what it told
    /// before this server heard it isn't known otherwise. Its answer is heard
    /// with the rest ([`Told::note`]).
    fn ask_context(&self, id: &str) {
        let mut state = self.state.lock().unwrap();
        if let Some(process) = state.session(id).and_then(|found| found.process.clone()) {
            let _ = process.relay(json!({"type": "get_session_stats"}));
        }
    }

    /// [`Self::remember_file_later`], waiting for the answer here.
    fn remember_file(self: &Arc<Self>, id: &str) {
        let Some(AgentState {
            file, name, data, ..
        }) = self.read_agent_state(id)
        else {
            return;
        };
        let mut state = self.state.lock().unwrap();
        if state.ending {
            return;
        }
        let Some(session) = state.session(id) else {
            return;
        };
        let renamed = name.is_some_and(|name| session.rename(&name));
        let another = file
            .as_deref()
            .is_some_and(|file| !same_file(session.session_file.as_deref(), file));
        let unlisted =
            file.is_some() && session.told.file(another && session.session_file.is_some());
        session.told.state(&data);
        let was_interrupted = session.interrupted;
        let known = file.is_some();
        if let Some(file) = file.filter(|_| another) {
            session.goes_on_in(file);
            self.intercom.look_again(id);
        } else {
            // A change it said is over: it says nothing of a later one.
            session.left &= !known;
            if !renamed {
                return;
            }
        }
        let interrupted = session.interrupted;
        state.persist(&self.saved_path());
        if renamed || unlisted || interrupted != was_interrupted {
            state.announce();
        }
        crate::intercom::settle(self);
    }

    /// Whether `file` is the conversation file known of session `id`.
    fn knows_file(&self, id: &str, file: &str) -> bool {
        let mut state = self.state.lock().unwrap();
        state
            .session(id)
            .is_some_and(|session| session.session_file.as_deref() == Some(file))
    }

    /// Ask about the agent's conversation and busy flags without changing
    /// or saving anything. Absent when there is no agent or no answer.
    fn read_agent_state(&self, id: &str) -> Option<AgentState> {
        let process = {
            let mut state = self.state.lock().unwrap();
            state.session(id)?.process.clone()
        }?;
        match process.request_blocking(json!({"type": "get_state"}), FILE_DEADLINE) {
            Ok(response) => Some(AgentState {
                file: response.data["sessionFile"].as_str().map(str::to_string),
                name: response.data["sessionName"].as_str().map(str::to_string),
                busy: response.data["isStreaming"] == true || response.data["isCompacting"] == true,
                data: response.data,
            }),
            Err(error) => {
                eprintln!("session {id}: could not read its conversation file: {error:#}");
                None
            }
        }
    }

    pub(crate) fn stopping(&self) -> bool {
        self.state.lock().unwrap().stopping
    }

    /// Listen on the tailnet listeners `bound`, a thread each.
    fn run_tailnet(self: &Arc<Self>, bound: Bound) -> Listening {
        let (tailscale, policy, listeners, address) = bound;
        let tailscale = Arc::new(tailscale);
        let stop = Arc::new(AtomicBool::new(false));
        let mut threads = Vec::new();
        for listener in listeners {
            let (server, tailscale, stop) = (self.clone(), tailscale.clone(), stop.clone());
            match std::thread::Builder::new()
                .name("tailnet".into())
                .spawn(move || server.serve_tailnet(&listener, &tailscale, policy, &stop))
            {
                Ok(thread) => threads.push(thread),
                Err(error) => eprintln!("could not listen on the tailnet: {error}"),
            }
        }
        Listening {
            address,
            stop,
            threads,
        }
    }

    /// Switched on but not listening at start: try again in the background,
    /// every [`TAILNET_RETRY`] and after [`TAILNET_RETRY_FAST_FOR`] every
    /// [`TAILNET_RETRY_SLOW`], until it listens, the switch is turned off or
    /// the server stops. Each try tells this machine's clients how it stands.
    fn retry_tailnet(self: &Arc<Self>) {
        let server = Arc::downgrade(self);
        let spawned = std::thread::Builder::new()
            .name("tailnet-retry".into())
            .spawn(move || {
                let started = Instant::now();
                loop {
                    std::thread::sleep(if started.elapsed() < TAILNET_RETRY_FAST_FOR {
                        TAILNET_RETRY
                    } else {
                        TAILNET_RETRY_SLOW
                    });
                    let Some(server) = server.upgrade() else {
                        return;
                    };
                    let waiting = {
                        let tailnet = server.tailnet.lock().unwrap();
                        tailnet.switch.enabled && tailnet.listening.is_none()
                    };
                    if !waiting || server.stopping() {
                        return;
                    }
                    server.apply_tailnet(None);
                }
            });
        if let Err(error) = spawned {
            eprintln!("could not try the tailnet again: {error}");
        }
    }

    /// Listen on the tailnet as `enabled` switches it (saved), or as it is
    /// switched; how it stands then. Switched off, the listener stops and
    /// whoever came in that way is let go. Every local client is told.
    fn apply_tailnet(self: &Arc<Self>, enabled: Option<bool>) -> wire::Hosting {
        let (on, stopped) = {
            let mut tailnet = self.tailnet.lock().unwrap();
            if let Some(enabled) = enabled {
                tailnet.switch.enabled = enabled;
                if let Err(error) = tailnet.switch.save(&self.paths.dir) {
                    eprintln!("could not save the tailnet switch: {error:#}");
                }
            }
            let mut stopped = None;
            if !tailnet.switch.enabled {
                tailnet.error = None;
                stopped = tailnet.listening.take();
            } else if tailnet.listening.is_none() {
                match listen_on_tailnet(tailnet.switch.port, tailnet.allow_identified) {
                    Ok(bound) => {
                        tailnet.error = None;
                        tailnet.listening = Some(self.run_tailnet(bound));
                    }
                    Err(error) => {
                        eprintln!("could not listen on the tailnet: {error:#}");
                        tailnet.error = Some(format!("{error:#}"));
                    }
                }
            }
            (tailnet.switch.enabled, stopped)
        };
        // Out of the lock: how it stands is read meanwhile.
        if let Some(listening) = stopped {
            listening.stop();
            eprintln!("stopped listening on the tailnet");
        }
        if !on {
            for client in &self.state.lock().unwrap().clients {
                if matches!(client.via, Via::Tailnet { .. }) {
                    client.connection.finish();
                }
            }
        }
        let status = self.hosting();
        self.tell_local(&self.hosting_message());
        status
    }

    /// Take tailnet callers on `listener`: each is served once the
    /// machine's Tailscale names it and `policy` lets it in, and refused
    /// with why otherwise. Ends within a pause of `stop`.
    fn serve_tailnet(
        self: Arc<Self>,
        listener: &TcpListener,
        tailscale: &Arc<Tailscale>,
        policy: tailnet::Policy,
        stop: &AtomicBool,
    ) {
        while !stop.load(Ordering::SeqCst) {
            let Ok((socket, _)) = listener.accept() else {
                std::thread::sleep(ACCEPT_PAUSE);
                continue;
            };
            // Accepted sockets may inherit the listener's non-blocking mode.
            if socket.set_nonblocking(false).is_err() {
                continue;
            }
            let (server, tailscale) = (self.clone(), tailscale.clone());
            let _ = std::thread::Builder::new()
                .name("tailnet-client".into())
                .spawn(move || {
                    let Ok(peer) = socket.peer_addr() else {
                        return;
                    };
                    let caller = tailscale.whois(peer);
                    let refusal = match &caller {
                        Ok(caller) => policy.admits(caller).err(),
                        Err(error) => {
                            Some(format!("Tailscale could not say who {peer} is: {error:#}"))
                        }
                    };
                    let owner = caller.as_ref().is_ok_and(|caller| policy.is_owner(caller));
                    let label = match &caller {
                        Ok(caller) => format!("{} on {}", caller.login, caller.node),
                        Err(_) => peer.to_string(),
                    };
                    eprintln!(
                        "tailnet: {label} {}",
                        refusal
                            .as_deref()
                            .map_or("connected".into(), |why| format!("refused: {why}"))
                    );
                    if let Ok(connection) = Connection::plain(Stream::Tcp(socket), label) {
                        server.admit(connection, Via::Tailnet { owner }, refusal);
                    }
                });
        }
    }

    /// Serve `connection` until it closes: `hello`, then its messages in
    /// order. With a `refusal`, it is told why after its `hello`, and closed.
    fn admit(self: Arc<Self>, connection: Connection, via: Via, refusal: Option<String>) {
        let hello = plain::first_message(&connection, HELLO_DEADLINE);
        if hello
            .as_ref()
            .is_none_or(|hello| plain::check_hello(hello).is_err())
        {
            let _ = connection.send(&wire::refused("a client starts with hello in version 1"));
            connection.finish();
            return;
        }
        if let Some(refusal) = refusal {
            let _ = connection.send(&wire::refused(&refusal));
            connection.finish();
            return;
        }
        #[cfg(unix)]
        let mut hello = self::hello(self.terminals.is_some());
        #[cfg(not(unix))]
        let mut hello = self::hello(false);
        let messages = connection.incoming();
        // Held until the client is registered: a change to the machine list
        // is either in its `hello` or told to it, never missed between them.
        let role = self.role.lock().unwrap();
        let list = wire::machine_list(role.list());
        hello["host"] = list["host"].clone();
        hello["hostMoved"] = list["hostMoved"].clone();
        hello["instance"] = json!(self.instance);
        // `restart` with `ifIdle` (wire::supports_restart_if_idle).
        hello["restartIfIdle"] = json!(true);
        if cfg!(windows) && via == Via::Local {
            hello["firstHostRecovery"] = json!(true);
        }
        if via.is_owner() {
            hello["botDefinitions"] = json!(true);
            hello["botAssignments"] = json!(true);
            hello["botAssignmentReplies"] = json!(true);
            hello["botAssignmentRuns"] = json!(true);
            hello["botActivations"] = json!(true);
            hello["botDelete"] = json!(true);
        }
        let number = self.next();
        {
            let mut state = self.state.lock().unwrap();
            if via.is_owner() && state.has_idle_worker() {
                hello["idleTimeout"] = json!(true);
                hello["closeAsleep"] = json!(true);
            }
            // Under the lock `tell` takes, so `hello` comes first.
            if connection.send(&hello).is_err() {
                return;
            }
            state.clients.push(Client::new(number, connection, via));
        }
        drop(role);
        self.serve_client(number, &messages, via);
    }

    /// Serve client `number`, registered and past `hello`, until it closes:
    /// its `messages` in order.
    fn serve_client(
        self: Arc<Self>,
        number: u64,
        messages: &async_channel::Receiver<Value>,
        via: Via,
    ) {
        while let Ok(message) = messages.recv_blocking() {
            // Only this machine's own programs stop the server.
            if message["type"] == "stop_server" && via == Via::Local {
                self.state.lock().unwrap().stopping = true;
                // The accept loop is blocked: one more connection wakes it,
                // and it stops the server.
                let _ = local::connect(&self.paths);
                break;
            }
            if !self.handle(number, &message) {
                break;
            }
        }
        #[cfg(unix)]
        if let Some(terminals) = &self.terminals {
            terminals.detach(number);
        }
        // Its sign-in helpers stop with it.
        self.logins.detach(number);
        self.state
            .lock()
            .unwrap()
            .clients
            .retain(|client| client.number != number);
        crate::intercom::left(&self, number);
    }

    /// Listen for paired devices as `setting` says (saved), or as the saved
    /// setting does; how the pairing host stands then. Every local client
    /// is told.
    fn apply_hosting(self: &Arc<Self>, setting: Option<wire::HostSetting>) -> wire::Hosting {
        let incoming = self.pairing.lock().unwrap().apply(setting);
        let status = self.hosting();
        if let Some((incoming, requests)) = incoming {
            let server = Arc::downgrade(self);
            let _ = std::thread::Builder::new()
                .name("pairing-requests".into())
                .spawn(move || {
                    // A device asks to pair, or its request ends: this
                    // machine's clients show it, or stop.
                    while requests.recv_blocking().is_ok() {
                        let Some(server) = server.upgrade() else {
                            return;
                        };
                        server.tell_local(&server.hosting_message());
                    }
                });
            let server = Arc::downgrade(self);
            let _ = std::thread::Builder::new()
                .name("paired".into())
                .spawn(move || {
                    // Ends when the listener goes (a new setting, or off).
                    while let Ok(connection) = incoming.recv_blocking() {
                        let Some(server) = server.upgrade() else {
                            return;
                        };
                        // A device that just paired is in the list now.
                        server.announce_devices();
                        let _ =
                            std::thread::Builder::new()
                                .name("device".into())
                                .spawn(move || {
                                    let messages = connection.incoming();
                                    let number = server.next();
                                    let client = Client::new(number, connection, Via::Paired);
                                    server.state.lock().unwrap().clients.push(client);
                                    server.serve_client(number, &messages, Via::Paired);
                                });
                    }
                });
        }
        self.tell_local(&self.hosting_message());
        status
    }

    /// `hosting`, with how phone access stands (`web`).
    fn hosting_message(&self) -> Value {
        let mut message = wire::hosting(&self.hosting());
        let web = self.web.lock().unwrap();
        message["web"] = wire::WebStatus {
            on: web.switch.enabled,
            port: web.switch.port,
            error: web.error.clone(),
            prefix: web
                .running
                .as_ref()
                .map(|running| running.prefix.clone())
                .unwrap_or_default(),
            proxy: web.proxy.clone(),
        }
        .to_json();
        message
    }

    /// Keep the hub as the role and phone access (`on`) say: while host with
    /// phone access on, it follows the machine list; otherwise it doesn't run,
    /// so no machine is connected (and its server started again) for a phone
    /// that can't come. The hub, while it runs.
    fn apply_role(&self, on: bool) -> Option<Arc<Hub>> {
        let list = self.role.lock().unwrap().list().clone();
        let stale = {
            let mut hub = self.hub.lock().unwrap();
            match hub.as_ref() {
                Some(hub) if list.host && on => {
                    hub.set_machines(&list.machines);
                    None
                }
                None if list.host && on => {
                    let started =
                        Hub::start(self.paths.clone(), self.instance.clone(), &list.machines);
                    *hub = Some(started);
                    None
                }
                _ => hub.take(),
            }
        };
        if let Some(hub) = stale {
            hub.stop();
        }
        self.hub.lock().unwrap().clone()
    }

    /// Serve the phone as `enabled`, `port` and `proxy` set it (saved), or
    /// as it is set, while this machine is the host. Its hub runs only while
    /// it serves; failing to (its port taken), it is tried again every
    /// [`WEB_RETRY`]. A new port or proxy settings serve it again, with the
    /// same prefix unless they let another owner in. A change is applied
    /// only once saved — and, when the owner changes, only once the old
    /// owner's subscriptions are revoked for good: one that can't be leaves
    /// everything as it was, says why (`error`), and is tried again when
    /// asked again. While the saved proxy settings can't be used, only new
    /// ones are taken; until then it doesn't serve and says why. Every
    /// local client is told how it stands.
    fn apply_web(
        self: &Arc<Self>,
        enabled: Option<bool>,
        port: Option<u16>,
        proxy: Option<WebProxy>,
    ) {
        let stopped = {
            let mut web = self.web.lock().unwrap();
            if web.stopping {
                return;
            }
            if proxy.is_none()
                && let Some(why) = web.invalid.clone()
            {
                web.error = Some(why);
                drop(web);
                self.tell_local(&self.hosting_message());
                return;
            }
            let mut switch = web.switch;
            if let Some(enabled) = enabled {
                switch.enabled = enabled;
            }
            if let Some(port) = port {
                switch.port = port;
            }
            let proxy = proxy.unwrap_or_else(|| web.proxy.clone());
            if (switch, &proxy) != (web.switch, &web.proxy) || web.invalid.is_some() {
                let file = self.paths.dir.join("web.json");
                // The saved owner changed: the phones enrolled for the old
                // one are not the new owner's. Their subscriptions are
                // cleared for good before the change is accepted, so a
                // restart can never load them again; a clearing that can't
                // be persisted refuses the change, leaving everything as
                // it was. Settings that can't be used don't say who the
                // owner was: replacing them counts as a change.
                if (web.invalid.is_some() || web.proxy.identity() != proxy.identity())
                    && let Err(error) = web::clear_subscriptions(&self.paths.dir)
                {
                    let why = format!(
                        "could not clear the push subscriptions of the previous owner: {error:#}"
                    );
                    eprintln!("{why}");
                    web.error = Some(why);
                    drop(web);
                    self.tell_local(&self.hosting_message());
                    return;
                }
                if let Err(error) = web::write_settings(&file, switch, &proxy) {
                    let why = format!("could not save the phone access settings: {error:#}");
                    eprintln!("{why}");
                    web.error = Some(why);
                    drop(web);
                    self.tell_local(&self.hosting_message());
                    return;
                }
                web::hand_over_subscriptions(proxy.identity());
                web.switch = switch;
                web.proxy = proxy;
                web.invalid = None;
            }
            let (port, local, proxy) = (web.switch.port, web.local, web.proxy.clone());
            let host = self.role.lock().unwrap().list().host;
            if !(web.switch.enabled && host) {
                self.apply_role(false);
                web.retry = None;
                web.error = web.switch.enabled.then(|| NOT_HOST.to_string());
                web.running.take()
            } else if web
                .running
                .as_ref()
                .is_some_and(|running| running.port == port && running.proxy == proxy)
            {
                self.apply_role(true);
                // It serves: a change that couldn't be saved is over.
                web.error = None;
                None
            } else {
                let mut stale = web.running.take();
                // The same port, with other settings: it is free for the
                // new listener only once the old one stops.
                if stale.as_ref().is_some_and(|stale| stale.port == port)
                    && let Some(stale) = stale.take()
                {
                    stale.stop();
                    eprintln!("phone access: stopped");
                }
                // The port first: the hub starts only once it is taken.
                let started = web::bind(port, &self.paths.dir, &proxy).and_then(|bound| {
                    let hub = self
                        .apply_role(true)
                        .ok_or_else(|| anyhow::anyhow!(NOT_HOST))?;
                    bound.serve(hub, local, &proxy)
                });
                match started {
                    Ok(running) => {
                        web.running = Some(running);
                        web.error = None;
                        web.retry = None;
                    }
                    Err(error) => {
                        eprintln!("phone access: {error:#}");
                        self.apply_role(false);
                        web.error = Some(format!("{error:#}"));
                        if web.retry.is_none() {
                            web.retry = self.retry_web();
                        }
                    }
                }
                stale
            }
        };
        // Out of the lock: how it stands is read meanwhile.
        if let Some(stopped) = stopped {
            stopped.stop();
            eprintln!("phone access: stopped");
        }
        self.tell_local(&self.hosting_message());
    }

    /// Try phone access again every [`WEB_RETRY`] until the sender returned
    /// is dropped (it serves, is switched off, or this machine steps down)
    /// or the server stops.
    fn retry_web(self: &Arc<Self>) -> Option<mpsc::Sender<()>> {
        let (cancel, cancelled) = mpsc::channel::<()>();
        let server = Arc::downgrade(self);
        let spawned = std::thread::Builder::new()
            .name("web-retry".into())
            .spawn(move || {
                while let Err(mpsc::RecvTimeoutError::Timeout) = cancelled.recv_timeout(WEB_RETRY) {
                    let Some(server) = server.upgrade() else {
                        return;
                    };
                    if server.stopping() {
                        return;
                    }
                    server.apply_web(None, None, None);
                }
            });
        match spawned {
            Ok(_) => Some(cancel),
            Err(error) => {
                eprintln!("could not try phone access again: {error}");
                None
            }
        }
    }

    /// How its pairing host stands, and its tailnet listener.
    fn hosting(&self) -> wire::Hosting {
        let tailnet = self.tailnet.lock().unwrap();
        wire::Hosting {
            tailnet: tailnet.switch.enabled.then(|| wire::TailnetStatus {
                address: tailnet
                    .listening
                    .as_ref()
                    .and_then(|listening| listening.address.clone()),
                error: tailnet.error.clone(),
            }),
            ..self.pairing.lock().unwrap().status()
        }
    }

    /// Send `message` to every client on this machine.
    fn tell_local(&self, message: &Value) {
        self.tell(message, |via| via == Via::Local);
    }

    /// Send `message` to every client that may run a program here.
    pub(crate) fn tell_programs(&self, message: &Value) {
        self.tell(message, Via::runs_programs);
    }

    /// Send `message` to every client that came in a way `to` takes.
    fn tell(&self, message: &Value, to: impl Fn(Via) -> bool) {
        for client in &self.state.lock().unwrap().clients {
            if to(client.via) {
                let _ = client.connection.send(message);
            }
        }
    }

    /// Change the machine list with `change`; every client but paired
    /// devices hears the list that follows, and the hub follows it.
    fn change_role(
        self: &Arc<Self>,
        change: impl FnOnce(&mut Role) -> Result<(), String>,
    ) -> Result<Option<Value>, String> {
        let list = {
            let mut role = self.role.lock().unwrap();
            change(&mut role)?;
            wire::machine_list(role.list())
        };
        self.tell(&list, |via| via != Via::Paired);
        self.apply_web(None, None, None);
        Ok(None)
    }

    /// The paired devices, to every client on this machine.
    fn announce_devices(&self) {
        let devices = self.pairing.lock().unwrap().devices();
        match devices {
            Ok(devices) => self.tell_local(&wire::devices(&devices)),
            Err(error) => eprintln!("could not read the paired devices: {error}"),
        }
    }

    /// Stop every session, once the server is stopping: clients are told,
    /// and the agents asked to exit. The sessions stay saved, with their
    /// latest conversation files, for the next run. The accept loop runs it
    /// before `serve` returns, so the process outlives it: `stop` (the
    /// command) wakes that loop again each time it checks whether the server
    /// is gone.
    fn stop(self: &Arc<Self>) {
        #[cfg(unix)]
        if let Some(terminals) = &self.terminals {
            terminals.stop();
        }
        // Before the local endpoint closes and `stop` (the command) returns,
        // so a server started next can listen on the same port.
        self.pairing.lock().unwrap().close();
        self.intercom.close();
        let serving = {
            let mut web = self.web.lock().unwrap();
            // Before the local endpoint closes, which `stop` (the command)
            // waits for: a change saved before this did so before it returns.
            web.stopping = true;
            web.retry = None;
            web.running.take()
        };
        if let Some(serving) = serving {
            serving.stop();
        }
        let hub = self.hub.lock().unwrap().take();
        if let Some(hub) = hub {
            hub.stop();
        }
        // The clients first: none asks for another turn from here on.
        let mut state = self.state.lock().unwrap();
        let clients = std::mem::take(&mut state.clients);
        for client in &clients {
            for attachment in &client.attached {
                if let Some(forwarding) = &attachment.forwarding {
                    forwarding.gate.close();
                }
                let (code, stderr) = state
                    .sessions
                    .iter()
                    .find(|session| session.id == attachment.session)
                    .map(|session| session_stop_details(Some(client.via), session))
                    .unwrap_or((None, Vec::new()));
                let _ = client.connection.send(&wire::detached_with_details(
                    &attachment.session,
                    wire::SERVER_STOPPED,
                    code,
                    &stderr,
                ));
            }
            client.connection.finish();
        }
        let ids: Vec<String> = state.sessions.iter().map(|s| s.id.clone()).collect();
        drop(state);
        // All at once: one that doesn't answer holds up no other.
        std::thread::scope(|scope| {
            for id in &ids {
                scope.spawn(|| self.remember_file(id));
            }
        });
        let write = |saved: &[Saved]| {
            if let Err(error) = saved::write(&self.saved_path(), saved) {
                eprintln!("could not save the sessions: {error:#}");
            }
        };
        let saved = {
            let mut state = self.state.lock().unwrap();
            state.ending = true;
            for session in &state.sessions {
                if let Some(process) = &session.process {
                    process.shutdown(STOP_GRACE);
                }
            }
            state.saved()
        };
        write(&saved);
        // Wait for them, so a service manager stopping the server next finds
        // nothing left to kill, and then for all they said to be heard. Each
        // is killed once its grace ends, which on a busy machine starts late.
        let wait = |most: Duration, done: fn(&Session) -> bool| {
            let until = Instant::now() + most;
            while Instant::now() < until && !self.state.lock().unwrap().sessions.iter().all(done) {
                std::thread::sleep(Duration::from_millis(50));
            }
        };
        wait(STOP_GRACE * 3, |session| {
            session.process.as_ref().is_none_or(|it| it.exited())
        });
        wait(STOP_GRACE, |session| {
            session.process.is_none() || session.closing || session.ended.is_some()
        });
        let mut state = self.state.lock().unwrap();
        let last = state.saved();
        let sessions = std::mem::take(&mut state.sessions);
        drop(state);
        if last != saved {
            write(&last);
        }
        // One that changes what runs a session, puts it to sleep or starts it
        // again stops an agent nobody else has: it holds the wake lock.
        let until = Instant::now() + STOP_GRACE * 3;
        for session in &sessions {
            while matches!(
                session.wake.try_lock(),
                Err(std::sync::TryLockError::WouldBlock)
            ) && Instant::now() < until
            {
                std::thread::sleep(WAIT_STEP);
            }
        }
        let library = std::mem::take(&mut *self.library.lock().unwrap());
        library.end();
        // `finish` only queues what the clients were told: it goes out on
        // each connection's writer thread, which ends with this process.
        let until = Instant::now() + STOP_GRACE;
        for client in &clients {
            while client.connection.unsent() > 0 && Instant::now() < until {
                std::thread::sleep(WAIT_STEP);
            }
        }
    }

    /// A failed checkpoint/history must not stop other bots or the session relay.
    fn reconcile_activations(self: &Arc<Self>) {
        let bots = match crate::bots::list(&self.paths.bots()) {
            Ok(bots) => bots,
            Err(error) => {
                eprintln!("could not check daily bot activations: {error}");
                return;
            }
        };
        let clock = activations::Clock::now();
        let mut queued = Vec::new();
        for bot in bots {
            if self.stopping() {
                break;
            }
            let launching = self.assignment_writes.lock().unwrap();
            let running = self.running_assignment(&launching);
            if let Err(error) =
                activations::reconcile(&self.paths, &bot.id, clock, &mut queued, &running)
            {
                eprintln!(
                    "could not reconcile daily activation for bot {}: {error}",
                    bot.id
                );
            }
        }
        for assignment in queued {
            if self.stopping() {
                break;
            }
            self.start_activated(&assignment.bot_id, &assignment.id);
        }
    }

    /// Whether a bot assignment must stay in its history: its launch is in
    /// flight or its session runs. Called under the assignment lock.
    fn running_assignment<'a>(
        &'a self,
        launching: &'a HashMap<String, String>,
    ) -> impl Fn(&str, Option<&str>) -> bool + 'a {
        move |assignment, session| {
            launching.contains_key(assignment)
                || session.is_some_and(|id| self.state.lock().unwrap().available(id))
        }
    }

    /// Start activated work as its owner's `bot_assignment_start` would, once:
    /// work that already has a run (started, or refused with its reason) is
    /// left as it is, so a failure is never retried on its own.
    fn start_activated(self: &Arc<Self>, bot_id: &str, assignment_id: &str) {
        let history = self.paths.bot_assignments(bot_id);
        let untried = {
            let _write = self.assignment_writes.lock().unwrap();
            assignments::run(&history, assignment_id).map(|run| run.is_none())
        };
        if untried == Ok(true)
            && let Err(error) = self.assignment_run(bot_id, assignment_id, true)
        {
            eprintln!("bot {bot_id}: assignment {assignment_id} was not started: {error}");
        }
    }

    /// Act on one message from client `number` and answer it: an error, and
    /// nothing changed, when it is malformed or can't be done. `false` once
    /// the client is gone.
    fn handle(self: &Arc<Self>, number: u64, message: &Value) -> bool {
        if self.state.lock().unwrap().client(number).is_none() {
            return false;
        }
        let parsed = DeviceMessage::parse(message);
        let reply = match parsed {
            Ok(parsed) => self.act(number, parsed),
            Err(reason) => Err(reason.into()),
        };
        let reply = match reply {
            Ok(None) => return true,
            Ok(Some(reply)) => reply,
            Err(refusal) => wire::error_with_details(
                message,
                &refusal.reason,
                refusal.exit_code,
                &refusal.stderr,
            ),
        };
        if let Some(client) = self.state.lock().unwrap().client(number) {
            let _ = client.connection.send(&reply);
        }
        true
    }

    fn act(
        self: &Arc<Self>,
        number: u64,
        message: DeviceMessage,
    ) -> Result<Option<Value>, Refusal> {
        // How an agent starts is for this machine's own programs to choose.
        let via = || {
            let mut state = self.state.lock().unwrap();
            state.client(number).map(|client| client.via)
        };
        let local = || via() == Some(Via::Local);
        // The machine list is the owner's: read by any client but a
        // paired device, changed only by this machine's programs or its
        // owner over the tailnet.
        let unpaired = |what: &str| {
            if via() == Some(Via::Paired) {
                Err(format!("a paired device may not {what}"))
            } else {
                Ok(())
            }
        };
        let owner = |what: &str| {
            unpaired(what)?;
            if via().is_some_and(Via::is_owner) {
                Ok(())
            } else {
                Err(format!("only this machine's owner may {what}"))
            }
        };
        let choose = |launch: &Option<Launch>, resume: &Option<String>| {
            if (launch.is_some() || resume.is_some()) && !local() {
                Err(CHOOSES_START.to_string())
            } else {
                Ok(())
            }
        };
        let only_here = |what: &str| {
            if local() {
                Ok(())
            } else {
                Err(format!("only a client on this machine may {what}"))
            }
        };
        match message {
            DeviceMessage::List => Ok(Some(self.state.lock().unwrap().sessions())),
            DeviceMessage::IdleTimeout { id, seconds } => {
                owner("configure the server's idle timeout")?;
                let mut state = self.state.lock().unwrap();
                if let Some(client) = state.client(number) {
                    client.asked_idle_timeout = true;
                }
                let (saved, was) = ((IDLE_TIMEOUT_FILE, "the idle timeout"), state.idle_timeout);
                state.idle_timeout = self.sweep_setting(&mut state, saved, was, seconds)?;
                Ok(Some(wire::idle_timeout_value(&id, state.idle_timeout)))
            }
            DeviceMessage::CloseAsleep { id, seconds } => {
                owner("configure when the server closes sleeping sessions")?;
                let mut state = self.state.lock().unwrap();
                if let Some(client) = state.client(number) {
                    client.asked_close_asleep = true;
                }
                let saved = (CLOSE_ASLEEP_FILE, "when to close sleeping sessions");
                let was = state.close_asleep;
                state.close_asleep = self.sweep_setting(&mut state, saved, was, seconds)?;
                Ok(Some(wire::close_asleep_value(&id, state.close_asleep)))
            }
            DeviceMessage::Hold { session } => {
                let mut state = self.state.lock().unwrap();
                state.session(&session).ok_or(NO_SESSION)?;
                if let Some(client) = state.client(number) {
                    client.held.insert(session);
                }
                Ok(None)
            }
            DeviceMessage::BotCreate { id, mut bot } => {
                owner("create a private bot")?;
                let cwd = folder(&bot.cwd)
                    .map_err(|_| "cwd must name an existing folder on this machine")?;
                bot.cwd = wire::bot_workspace(cwd.to_str().unwrap_or_default())?;
                let created = {
                    // Hold the server state lock across read and atomic save
                    // so two clients can't each overwrite the other's create.
                    let _state = self.state.lock().unwrap();
                    crate::bots::create(&self.paths.bots(), bot)?
                };
                Ok(Some(wire::bot_created(&id, &created)))
            }
            DeviceMessage::BotList { id } => {
                owner("list private bots")?;
                let bots = {
                    let _state = self.state.lock().unwrap();
                    crate::bots::list(&self.paths.bots())?
                };
                Ok(Some(wire::bots(&id, &bots)))
            }
            DeviceMessage::BotDelete { id, bot_id } => {
                owner("delete a private bot")?;
                // The assignment lock first, as every other writer takes it:
                // no launch can begin while the checks and the removal run.
                let launching = self.assignment_writes.lock().unwrap();
                assignments::check_deletable(&self.paths, &bot_id, &launching)?;
                // The definition goes first, in one atomic save: from then on
                // the bot is gone for every request, and a crash leaves only
                // files no request can reach, never a bot missing its records.
                {
                    let _state = self.state.lock().unwrap();
                    crate::bots::remove(&self.paths.bots(), &bot_id)?;
                }
                // Best effort: an orphan left by a failure here is never read,
                // but it is logged. Sessions and their conversations are not
                // the bot's to remove.
                match self.paths.bot_files(&bot_id) {
                    Ok(files) => {
                        for file in files {
                            if let Err(error) = std::fs::remove_file(&file) {
                                eprintln!(
                                    "could not remove {} of deleted private bot {bot_id}: {error}",
                                    file.display()
                                );
                            }
                        }
                    }
                    Err(error) => eprintln!(
                        "could not list the state folder to clean up deleted private bot {bot_id}: {error:#}"
                    ),
                }
                Ok(Some(wire::bot_deleted(&id, &bot_id)))
            }
            DeviceMessage::BotActivationDailySet { id, bot_id, daily } => {
                owner("configure private bot activations")?;
                let _write = self.assignment_writes.lock().unwrap();
                activations::configure(
                    &self.paths,
                    &bot_id,
                    daily.as_ref(),
                    activations::Clock::now(),
                )?;
                Ok(Some(
                    json!({"type":"bot_activation_daily", "id":id, "botId":bot_id, "daily":daily}),
                ))
            }
            DeviceMessage::BotActivationDailyGet { id, bot_id } => {
                owner("read private bot activations")?;
                let daily = {
                    let _write = self.assignment_writes.lock().unwrap();
                    activations::current(&self.paths, &bot_id)?
                };
                // The machine's clock, so the owner reads the rule's times on it.
                Ok(Some(
                    json!({"type":"bot_activation_daily", "id":id, "botId":bot_id, "daily":daily,
                        "clock":activations::Clock::now().wire()}),
                ))
            }
            DeviceMessage::BotActivationEvent {
                id,
                bot_id,
                work_key,
                occurrence_id,
                text,
            } => {
                owner("admit a private bot activation event")?;
                let assignment = {
                    let launching = self.assignment_writes.lock().unwrap();
                    activations::admit_event(
                        &self.paths,
                        &bot_id,
                        &work_key,
                        &occurrence_id,
                        text,
                        &self.running_assignment(&launching),
                    )?
                };
                self.start_activated(&bot_id, &assignment.id);
                Ok(Some(
                    json!({"type":"bot_activation_queued", "id":id, "assignment":assignment}),
                ))
            }
            DeviceMessage::BotAssignmentSubmit {
                id,
                bot_id,
                submission_id,
                text,
            } => {
                owner("submit a private bot assignment")?;
                let path = crate::assignments::history_path(&self.paths, &bot_id)?;
                let assignment = {
                    let launching = self.assignment_writes.lock().unwrap();
                    crate::assignments::submit(
                        &path,
                        bot_id,
                        submission_id,
                        text,
                        &self.running_assignment(&launching),
                    )?
                };
                Ok(Some(wire::bot_assignment_submitted(&id, &assignment)))
            }
            DeviceMessage::BotAssignmentList { id, bot_id } => {
                owner("list private bot assignments")?;
                let path = crate::assignments::history_path(&self.paths, &bot_id)?;
                let assignments = crate::assignments::list(&path, &bot_id)?;
                // Only read: a run that can't be read is left out, not the list.
                let runs: Vec<_> = {
                    let _read = self.assignment_writes.lock().unwrap();
                    assignments
                        .iter()
                        .filter_map(|record| {
                            Some((&record.id, assignments::run(&path, &record.id).ok()?))
                        })
                        .collect()
                };
                let state = self.state.lock().unwrap();
                let runs: serde_json::Map<_, _> = runs
                    .into_iter()
                    .map(|(id, run)| {
                        let (mut summary, activity) = run_summary(&state, run.as_ref());
                        if let Some(activity) = activity {
                            summary["activity"] = json!(activity.as_str());
                        }
                        (id.clone(), summary)
                    })
                    .collect();
                let mut reply = wire::bot_assignments(&id, &bot_id, &assignments);
                reply["runs"] = runs.into();
                Ok(Some(reply))
            }
            DeviceMessage::BotAssignmentRun {
                id,
                bot_id,
                assignment_id,
                start,
            } => {
                owner(if start {
                    "start a private bot assignment"
                } else {
                    "read a private bot assignment run"
                })?;
                let run = self.assignment_run(&bot_id, &assignment_id, start)?;
                let (mut reply, _) = run_summary(&self.state.lock().unwrap(), run.as_ref());
                reply["type"] = json!("bot_assignment_run");
                reply["id"] = json!(id);
                reply["botId"] = json!(bot_id);
                reply["assignmentId"] = json!(assignment_id);
                Ok(Some(reply))
            }
            DeviceMessage::BotAssignmentReplyAppend { id, reply } => {
                owner("append a private bot assignment reply")?;
                let path = crate::assignments::history_path(&self.paths, &reply.bot_id)?;
                let reply = {
                    let _write = self.assignment_writes.lock().unwrap();
                    crate::assignments::append_reply(&path, reply)?
                };
                Ok(Some(wire::bot_assignment_reply_appended(&id, &reply)))
            }
            DeviceMessage::BotAssignmentReplyList {
                id,
                bot_id,
                assignment_id,
            } => {
                owner("list private bot assignment replies")?;
                let path = crate::assignments::history_path(&self.paths, &bot_id)?;
                let replies = {
                    let _read = self.assignment_writes.lock().unwrap();
                    crate::assignments::list_replies(&path, &bot_id, &assignment_id)?
                };
                Ok(Some(wire::bot_assignment_replies(
                    &id,
                    &bot_id,
                    &assignment_id,
                    &replies,
                )))
            }
            DeviceMessage::TerminalList { .. }
            | DeviceMessage::TerminalOpen { .. }
            | DeviceMessage::TerminalAttach { .. }
            | DeviceMessage::TerminalInput { .. }
            | DeviceMessage::TerminalResize { .. }
            | DeviceMessage::TerminalClose { .. } => {
                // A shell runs programs: whoever may `exec`, refused alike.
                if !via().is_some_and(Via::runs_programs) {
                    return Err(NOT_OWNER_EXEC.into());
                }
                #[cfg(unix)]
                if let Some(terminals) = &self.terminals {
                    let connection = self
                        .state
                        .lock()
                        .unwrap()
                        .client(number)
                        .map(|client| client.connection.clone())
                        .ok_or("terminal connection is closed")?;
                    return terminals
                        .act(number, &connection, message)
                        .map_err(Refusal::from);
                }
                Err("terminal sessions are unavailable".into())
            }
            DeviceMessage::Host { setting } => {
                only_here("change how devices pair")?;
                if let Some(setting) = setting {
                    self.apply_hosting(Some(setting));
                }
                Ok(Some(self.hosting_message()))
            }
            DeviceMessage::Pair { id, reach } => {
                only_here("change how devices pair")?;
                let link = self.pairing.lock().unwrap().pair(&reach)?;
                Ok(Some(wire::pairing(&id, &link)))
            }
            DeviceMessage::Devices => {
                only_here("change how devices pair")?;
                let devices = self.pairing.lock().unwrap().devices()?;
                Ok(Some(wire::devices(&devices)))
            }
            DeviceMessage::Revoke { key } => {
                only_here("change how devices pair")?;
                self.pairing.lock().unwrap().revoke(&key)?;
                self.announce_devices();
                Ok(None)
            }
            // Every local client hears the `hosting` that follows.
            DeviceMessage::Decide { key, confirmed } => {
                only_here("change how devices pair")?;
                self.pairing.lock().unwrap().decide(&key, confirmed)?;
                Ok(None)
            }
            DeviceMessage::Open {
                id,
                cwd,
                launch,
                resume,
                agent,
            } => {
                choose(&launch, &resume)?;
                let session = self.open(&cwd, launch, resume, agent)?;
                Ok(Some(wire::opened(&id, &session)))
            }
            DeviceMessage::Restart {
                session,
                cwd,
                launch,
                resume,
                agent,
                if_idle,
            } => {
                // A client elsewhere may name a conversation only to start
                // the session again as it is; `ifIdle` asks for that from
                // anywhere.
                choose(&launch, &None)?;
                let as_it_is = if if_idle {
                    Some("the session's folder or conversation changed; it was not restarted")
                } else if resume.is_some() && !local() {
                    Some(CHOOSES_START)
                } else {
                    None
                };
                self.restart(&session, &cwd, launch, resume, agent, as_it_is)
                    .map(|()| None)
                    .map_err(Refusal::from)
            }
            DeviceMessage::Browse { id, path } => {
                let (path, entries) = browse(&path)?;
                Ok(Some(wire::folder(&id, &path, &entries)))
            }
            // On a thread of its own: the first one may wait for a login
            // shell to find the installed themes.
            DeviceMessage::Theme { id } => self
                .answer_apart(number, "theme", move |_| {
                    wire::theme_answer(&id, crate::theme::of_app())
                })
                .map(|()| None)
                .map_err(|error| Refusal::from(format!("could not read the theme: {error}"))),
            // Not on the client's own thread: it may wait for a login shell
            // to say the search PATH.
            DeviceMessage::Agents { id } => self
                .answer_apart(number, "agents", move |_| {
                    let mut agents = Agent::ALL.to_vec();
                    agents.retain(|agent| pi_rpc::find_program(agent.program()).is_some());
                    wire::agents_answer(&id, &agents)
                })
                .map(|()| None)
                .map_err(|error| Refusal::from(format!("could not look for agents: {error}"))),
            DeviceMessage::Close { session, undo } => {
                let mut state = self.state.lock().unwrap();
                // Another client still follows it: a close it could undo
                // only lets go of this client, as a detach.
                let followed = state.clients.iter().any(|client| {
                    client.number != number && client.attached.iter().any(|a| a.session == session)
                });
                let (ended, process) = match state.session(&session) {
                    None => return Err(NO_SESSION.into()),
                    Some(found) => (found.ended.is_some(), found.process.clone()),
                };
                if ended {
                    // Its agent is gone already: closing only unlists it.
                    drop(state);
                    self.unlist(&session);
                } else if undo.is_some() && followed {
                    drop(state);
                    return Ok(self.detach(number, &session).unwrap_or(None));
                } else if let Some(secs) = undo {
                    // A newer close replaces the timer of an older one. It
                    // keeps the window either way: its agent runs on hidden
                    // and stops when the window ends, or, asleep, it has
                    // none and is unlisted then.
                    let (pending, cancelled) = mpsc::channel();
                    if let Some(found) = state.session(&session) {
                        found.closed = Some(pending);
                    }
                    state.persist(&self.saved_path());
                    state.announce();
                    drop(state);
                    eprintln!("session {session}: closed, undoable for {secs} s");
                    self.close_later(&session, cancelled, Duration::from_secs(secs));
                } else if let Some(process) = process {
                    if let Some(found) = state.session(&session) {
                        found.closing = true;
                    }
                    process.shutdown(STOP_GRACE);
                } else {
                    // Asleep, with no window: there is no agent to stop, and
                    // nothing that would end it, so it is unlisted now.
                    drop(state);
                    self.unlist(&session);
                }
                Ok(None)
            }
            DeviceMessage::Hibernate { session } => {
                self.hibernate(&session, false)?;
                // Its hibernated state reaches every client in the list.
                Ok(None)
            }
            DeviceMessage::Attach {
                session,
                history_paging,
            } => self.attach(number, session, history_paging).map(|()| None),
            DeviceMessage::Detach { session } => {
                self.detach(number, &session).map_err(Refusal::from)
            }
            // What its agent said that the Command center shows: known here,
            // so it needs no attachment, and neither asks nor wakes it.
            DeviceMessage::Request {
                session,
                id,
                command,
            } if command["type"] == "get_session_details" => {
                // Before this server heard it, only its file says: read once.
                let file = {
                    let mut state = self.state.lock().unwrap();
                    let found = state.session(&session).ok_or(NO_SESSION)?;
                    found.sync_work();
                    let wanted = command["subagent"].is_null() && found.told.wants_past();
                    found.session_file.clone().filter(|_| wanted)
                };
                let past = file.and_then(|file| Some((recent::past(&file)?, file)));
                let mut state = self.state.lock().unwrap();
                let found = state.session(&session).ok_or(NO_SESSION)?;
                found.sync_work();
                if let Some((past, file)) = past
                    && found.told.wants_past()
                    && found.session_file.as_ref() == Some(&file)
                {
                    found.told.remember(past);
                }
                let question = found.questions.first().and_then(|(request, _)| {
                    let title = match &request.method {
                        UiMethod::Select { title, .. }
                        | UiMethod::Confirm { title, .. }
                        | UiMethod::Input { title, .. }
                        | UiMethod::Editor { title, .. } => title,
                        _ => return None,
                    };
                    Some((request.id.as_str(), title.as_str()))
                });
                let at_work = found.at_work();
                let data = match command["subagent"].as_str() {
                    Some(id) => found.told.subagent(id, at_work),
                    None => {
                        let mut details = found.told.details(at_work, question);
                        let asked = found.questions.first();
                        if let Some(dialog) = asked.and_then(|(request, _)| dialog(request)) {
                            details["dialog"] = dialog;
                        }
                        details
                    }
                };
                let record =
                    json!({"type":"response","command":command["type"],"success":true,"data":data});
                Ok(Some(wire::response(&session, &id, record)))
            }
            // What was said before the messages a snapshot carried: read
            // from the session's file, without its agent.
            DeviceMessage::Request {
                session,
                id,
                command,
            } if command["type"] == "get_earlier_history" => {
                let file = {
                    let mut state = self.state.lock().unwrap();
                    state.attachment(number, &session).ok_or(NOT_ATTACHED)?;
                    let found = state.session(&session).ok_or(NO_SESSION)?;
                    found.session_file.clone()
                };
                let page = file
                    .ok_or("the session has no conversation file".to_string())
                    .and_then(|file| {
                        let before = command["before"].as_str().unwrap_or_default();
                        crate::earlier::page(&file, before)
                    });
                let record = match page {
                    Ok(data) => {
                        json!({"type":"response","command":command["type"],"success":true,"data":data})
                    }
                    Err(error) => {
                        json!({"type":"response","command":command["type"],"success":false,"error":error})
                    }
                };
                Ok(Some(wire::response(&session, &id, record)))
            }
            // A file for the agent to read by path: kept here without
            // asking or waking it, on a thread of its own.
            DeviceMessage::Request {
                session,
                id,
                command,
            } if command["type"] == "save_file" => {
                {
                    let mut state = self.state.lock().unwrap();
                    state.attachment(number, &session).ok_or(NOT_ATTACHED)?;
                    state.session(&session).ok_or(NO_SESSION)?;
                }
                let server = self.clone();
                self.answer_apart(number, "save-file", move |_| {
                    let saved = crate::uploads::save(&server.paths.dir, &session, &command);
                    // Closed while it was written.
                    server.drop_uploads(&session);
                    let record = match saved {
                        Ok(path) => json!({"type":"response","command":command["type"],
                            "success":true,"data":{"path":path}}),
                        Err(error) => {
                            json!({"type":"response","command":command["type"],"success":false,"error":error})
                        }
                    };
                    wire::response(&session, &id, record)
                })
                .map(|()| None)
                .map_err(|error| Refusal::from(format!("could not save the file: {error}")))
            }
            DeviceMessage::Request {
                session,
                id,
                command,
            } if wire::history_read(&command)
                || (command["type"] == "get_image"
                    && command["ref"]
                        .as_str()
                        .is_some_and(|r| r.starts_with("history:"))) =>
            {
                // Never wait on the attachment's file under the server lock,
                // or wake an agent to answer a history read.
                let paging = self
                    .state
                    .lock()
                    .unwrap()
                    .attachment(number, &session)
                    .ok_or(NOT_ATTACHED)?
                    .paging
                    .clone();
                let record = match paging.and_then(|history| history.read(&command)) {
                    Some(data) => {
                        json!({"type":"response","command":command["type"],"success":true,"data":data})
                    }
                    None => {
                        json!({"type":"response","command":command["type"],"success":false,"error":"history page unavailable or expired"})
                    }
                };
                Ok(Some(wire::response(&session, &id, record)))
            }
            // An image a history sent by reference: answered here, without
            // waking or asking the agent.
            DeviceMessage::Request {
                session,
                id,
                command,
            } if command["type"] == "get_image" => {
                let ask = ImageAsk {
                    session,
                    id,
                    reference: command["ref"].as_str().unwrap_or_default().to_string(),
                };
                let mut state = self.state.lock().unwrap();
                state.attachment(number, &ask.session).ok_or(NOT_ATTACHED)?;
                state.session(&ask.session).ok_or(NO_SESSION)?;
                let worker = Arc::downgrade(self);
                let client = state.client(number).ok_or(NOT_ATTACHED)?;
                let asks = match &client.image_asks {
                    Some(asks) => asks.clone(),
                    None => {
                        let asks = Server::image_worker(
                            worker,
                            client.connection.clone(),
                            client.exec_turn.clone(),
                        )
                        .map_err(|error| format!("could not fetch it: {error}"))?;
                        client.image_asks = Some(asks.clone());
                        asks
                    }
                };
                drop(state);
                let _ = asks.send(ask);
                Ok(None)
            }
            DeviceMessage::Request {
                session,
                id,
                command,
            } if command["type"] == "set_model" => self
                .set_model(number, &session, id, command)
                .map_err(Refusal::from),
            DeviceMessage::Request {
                session,
                id,
                command,
            } => {
                let pure_read = matches!(
                    command["type"].as_str(),
                    Some(
                        "get_state"
                            | "get_messages"
                            | "get_available_models"
                            | "get_session_stats"
                            | "get_commands"
                            | "get_available_thinking_levels"
                            | "get_last_assistant_text"
                            | "get_fork_messages"
                    )
                );
                self.request(number, &session, id, self.next(), pure_read, |tag| {
                    wire::tagged_command(command, tag)
                })
                .map_err(Refusal::from)
            }
            // Tagged with the attachment, so its answer reaches only it.
            DeviceMessage::Desktop {
                session,
                id,
                payload,
                pure_read,
            } => {
                let asked = serde_json::from_str::<Value>(&payload).unwrap_or_default();
                if asked["method"] == "allow_for_session" {
                    let why = "only the server says what was allowed for the session";
                    return Err(why.to_string().into());
                }
                if self.ask_library(number, &session, &id, &payload, &asked)? {
                    return Ok(None);
                }
                self.request(number, &session, id, self.next(), pure_read, |tag| {
                    wire::desktop_command(&payload, tag)
                })
                .map_err(Refusal::from)
            }
            DeviceMessage::Answer {
                session,
                id,
                answer,
            } => {
                {
                    let mut state = self.state.lock().unwrap();
                    if state.attachment(number, &session).is_none() {
                        // Every client reads the question in the list, so it
                        // answers it from there: its agent is up, or it asks
                        // nothing, and no forwarder tells this client.
                        let found = state.session(&session).ok_or(NO_SESSION)?;
                        let allows = answer_question(found, &id, answer)?;
                        found.note_activity();
                        state.touched(&session);
                        if allows {
                            state.persist(&self.saved_path());
                        }
                        return Ok(Some(wire::resolved(&session, &id)));
                    }
                }
                // A hibernated session starts its agent again for this, as
                // for a prompt, and the answer is not met halfway by another
                // hibernate.
                let gate = self.wake_gate(&session)?;
                let _answering = gate.lock().unwrap();
                // Refused before anything wakes: an answer that fits no open
                // question (already answered, expired, or one that never
                // was) is not worth an agent.
                let serial = {
                    let mut state = self.state.lock().unwrap();
                    let serial = state
                        .attachment(number, &session)
                        .ok_or(NOT_ATTACHED)?
                        .number;
                    let found = state.session(&session).ok_or(NO_SESSION)?;
                    answer_fits(found, &id, &answer)?;
                    serial
                };
                self.wake_locked(number, &session, None)
                    .map_err(|refusal| refusal.reason)?;
                let mut state = self.state.lock().unwrap();
                state
                    .attachment(number, &session)
                    .filter(|a| a.number == serial)
                    .ok_or(NOT_ATTACHED)?;
                let found = state.session(&session).ok_or(NO_SESSION)?;
                let allows = answer_question(found, &id, answer)?;
                found.note_activity();
                state.touched(&session);
                if allows {
                    state.persist(&self.saved_path());
                }
                Ok(None)
            }
            DeviceMessage::Tailnet { enabled } => {
                only_here("switch listening on the tailnet")?;
                match enabled {
                    // Every local client hears the `hosting` that follows.
                    Some(enabled) => {
                        self.apply_tailnet(Some(enabled));
                        Ok(None)
                    }
                    None => Ok(Some(self.hosting_message())),
                }
            }
            DeviceMessage::Web {
                enabled,
                port,
                proxy,
            } => {
                only_here("switch phone access")?;
                if enabled.is_none() && port.is_none() && proxy.is_none() {
                    return Ok(Some(self.hosting_message()));
                }
                // Every local client hears the `hosting` that follows.
                self.apply_web(enabled, port, proxy);
                Ok(None)
            }
            DeviceMessage::MakeHost { machines } => {
                owner("make this machine the host")?;
                self.change_role(|role| role.make_host(machines))
                    .map_err(Refusal::from)
            }
            DeviceMessage::FirstHostApply { id, key, machines } => {
                only_here("recover a first-host promotion")?;
                if !cfg!(windows) {
                    return Err("first-host recovery is available on Windows only".into());
                }
                let (outcome, snapshot, changed) = {
                    let mut role = self.role.lock().unwrap();
                    let before = wire::machine_list(role.list());
                    let outcome = role.apply_first_host(&key, machines);
                    let snapshot = role.list().clone();
                    let after = wire::machine_list(&snapshot);
                    (outcome, snapshot, (before != after).then_some(after))
                };
                if let Some(list) = changed {
                    self.tell(&list, |via| via != Via::Paired);
                    self.apply_web(None, None, None);
                }
                let outcome = match outcome {
                    Ok(crate::role::FirstHostOutcome::Applied) => wire::FirstHostOutcome::Applied,
                    Ok(crate::role::FirstHostOutcome::Cancelled) => {
                        wire::FirstHostOutcome::Cancelled
                    }
                    Err(_) => wire::FirstHostOutcome::Unknown,
                };
                Ok(Some(if outcome == wire::FirstHostOutcome::Applied {
                    wire::first_host_applied_with_role(&id, &key, &snapshot)
                } else {
                    wire::first_host_result(&id, &key, outcome)
                }))
            }
            DeviceMessage::FirstHostResolve { id, key } => {
                only_here("recover a first-host promotion")?;
                if !cfg!(windows) {
                    return Err("first-host recovery is available on Windows only".into());
                }
                let (outcome, snapshot) = {
                    let mut role = self.role.lock().unwrap();
                    let outcome = role.resolve_or_cancel(&key);
                    (outcome, role.list().clone())
                };
                let outcome = match outcome {
                    Ok(crate::role::FirstHostOutcome::Applied) => wire::FirstHostOutcome::Applied,
                    Ok(crate::role::FirstHostOutcome::Cancelled) => {
                        wire::FirstHostOutcome::Cancelled
                    }
                    Err(_) => wire::FirstHostOutcome::Unknown,
                };
                Ok(Some(if outcome == wire::FirstHostOutcome::Applied {
                    wire::first_host_applied_with_role(&id, &key, &snapshot)
                } else {
                    wire::first_host_result(&id, &key, outcome)
                }))
            }
            DeviceMessage::Machines => {
                unpaired("read the machine list")?;
                Ok(Some(wire::machine_list(self.role.lock().unwrap().list())))
            }
            DeviceMessage::PutMachines { machines } => {
                owner("change the machine list")?;
                self.change_role(|role| role.put(machines))
                    .map_err(Refusal::from)
            }
            DeviceMessage::StepDown { host } => {
                owner("change which machine is the host")?;
                self.change_role(|role| role.step_down(host))
                    .map_err(Refusal::from)
            }
            // An ntfy topic's URL is as good as a password: read only by
            // whoever may change it.
            DeviceMessage::Notify { ntfy } => {
                owner("change its notifications")?;
                let dir = &self.paths.dir;
                let mut channels = crate::notify::Channels::load(dir);
                if let Some(ntfy) = ntfy {
                    channels = channels.with_ntfy(ntfy);
                    #[cfg(test)]
                    if let Some(probe) = notify_write_probe(dir) {
                        let _ = probe.reached.send(());
                        probe
                            .release
                            .lock()
                            .unwrap()
                            .recv_timeout(Duration::from_secs(20))
                            .expect("notify writer released");
                    }
                    channels.save(dir).map_err(|error| format!("{error:#}"))?;
                }
                let phones = crate::push::Store::load(dir).list().len();
                Ok(Some(wire::notify_status(&channels.status(phones))))
            }
            // Running a program here is the owner's (`Via::runs_programs`).
            DeviceMessage::Exec { id, exec } => {
                if via().is_some_and(Via::runs_programs) {
                    Ok(self.exec(number, id, exec))
                } else {
                    Ok(Some(wire::exec_error(&id, NOT_OWNER_EXEC)))
                }
            }
            // It lets another machine's agents wake this one's: the owner's
            // to choose, as running a program here is.
            DeviceMessage::Intercom { id, ask } => {
                if !via().is_some_and(Via::runs_programs) {
                    return Err(NOT_OWNER_INTERCOM.into());
                }
                let server = self.clone();
                self.answer_apart(number, "intercom-ask", move |_| {
                    crate::intercom::answer(&server, number, &id, ask)
                })
                .map(|()| None)
                .map_err(|error| Refusal::from(format!("could not do it: {error}")))
            }
            // This machine's memory is its owner's, as running a program
            // here is; read on a thread of its own, as an exec runs.
            DeviceMessage::Engram { id, read } => {
                if !via().is_some_and(Via::runs_programs) {
                    return Err(NOT_OWNER_ENGRAM.into());
                }
                self.answer_apart(number, "engram", move |_| {
                    match crate::engram::read(&read) {
                        Ok(answer) => wire::engram_result(&id, &answer),
                        Err(error) => json!({"type": "error", "id": id, "message": error}),
                    }
                })
                .map(|()| None)
                .map_err(|error| Refusal::from(format!("could not read Engram: {error}")))
            }
            // This machine's files are its owner's too: listed and read,
            // never written, on a thread of their own.
            DeviceMessage::FsList {
                id,
                path,
                show_ignored,
            } => {
                if !via().is_some_and(Via::runs_programs) {
                    return Err(NOT_OWNER_FILES.into());
                }
                self.answer_apart(number, "fs-list", move |_| {
                    match crate::files::list(&path, show_ignored) {
                        Ok(entries) => wire::fs_list_result(&id, &entries),
                        Err(error) => json!({"type": "error", "id": id, "message": error}),
                    }
                })
                .map(|()| None)
                .map_err(|error| Refusal::from(format!("could not list it: {error}")))
            }
            DeviceMessage::FsRead { id, path, limit } => {
                if !via().is_some_and(Via::runs_programs) {
                    return Err(NOT_OWNER_FILES.into());
                }
                self.answer_apart(number, "fs-read", move |_| {
                    match crate::files::read(&path, limit) {
                        Ok(file) => wire::fs_read_result(&id, &file),
                        Err(error) => json!({"type": "error", "id": id, "message": error}),
                    }
                })
                .map(|()| None)
                .map_err(|error| Refusal::from(format!("could not read it: {error}")))
            }
            // Signing in to a provider here writes this machine's
            // credentials: the owner's, as running a program here is.
            DeviceMessage::LoginOpen { id } => {
                if !via().is_some_and(Via::runs_programs) {
                    return Err(NOT_OWNER_LOGIN.into());
                }
                let connection = self
                    .state
                    .lock()
                    .unwrap()
                    .client(number)
                    .map(|client| client.connection.clone())
                    .ok_or("the client's connection is closed")?;
                let harness = self.paths.dir.join("harness");
                let server = Arc::downgrade(self);
                let changed = move || {
                    if let Some(server) = server.upgrade() {
                        server.look_again(None);
                    }
                };
                self.logins
                    .open(number, &id, connection, harness, changed)
                    .map(|()| None)
                    .map_err(Refusal::from)
            }
            DeviceMessage::LoginInput { id, request } => {
                if !via().is_some_and(Via::runs_programs) {
                    return Err(NOT_OWNER_LOGIN.into());
                }
                self.logins
                    .input(number, &id, &request)
                    .map(|()| None)
                    .map_err(Refusal::from)
            }
            DeviceMessage::LoginClose { id } => {
                if !via().is_some_and(Via::runs_programs) {
                    return Err(NOT_OWNER_LOGIN.into());
                }
                self.logins
                    .close(number, &id)
                    .map(|()| None)
                    .map_err(Refusal::from)
            }
            // Sent on a thread of its own: a slow service holds up nothing
            // else this client asked for.
            DeviceMessage::NotifyTest { channel } => {
                owner("change its notifications")?;
                let server = self.clone();
                std::thread::Builder::new()
                    .name("notify-test".into())
                    .spawn(move || {
                        let outcome = crate::notify::test(&server.paths.dir, channel);
                        let reply = wire::notify_tested(channel, &outcome);
                        if let Some(client) = server.state.lock().unwrap().client(number) {
                            let _ = client.connection.send(&reply);
                        }
                    })
                    .map_err(|error| format!("could not send a test: {error}"))?;
                Ok(None)
            }
        }
    }

    /// Run `exec` for client `number` on a thread of its own, so its other
    /// messages go on meanwhile, and answer it under `id` once it ends;
    /// `exec_error` now when no thread can run it. It is stopped when the
    /// client's connection closes (it left, or was revoked).
    fn exec(self: &Arc<Self>, number: u64, id: String, exec: wire::Exec) -> Option<Value> {
        let answer_id = id.clone();
        let spawned = self.answer_apart(number, "exec", move |connection| {
            let gone = || connection.incoming().is_closed();
            match crate::exec::run(&exec, gone) {
                Ok(output) => wire::exec_result(&answer_id, &output),
                Err(error) => wire::exec_error(&answer_id, &error),
            }
        });
        match spawned {
            Ok(()) => None,
            Err(error) => Some(wire::exec_error(&id, &format!("could not run it: {error}"))),
        }
    }

    /// A client's `get_image` worker: it answers each ask in turn, looking
    /// the image up only when it gets to it (kept, else in the session's
    /// conversation file), and sends it once the client caught up, as
    /// [`Self::answer_apart`] does. So however many images a client asks for
    /// at once, one answer is made at a time. It ends with the client.
    fn image_worker(
        server: Weak<Server>,
        connection: Arc<Connection>,
        turn: Arc<Mutex<()>>,
    ) -> std::io::Result<mpsc::Sender<ImageAsk>> {
        let (asks, received) = mpsc::channel::<ImageAsk>();
        std::thread::Builder::new()
            .name("get-image".into())
            .spawn(move || {
                for ask in received {
                    let Some(server) = server.upgrade() else {
                        return;
                    };
                    let found = server.find_image(&ask.session, &ask.reference);
                    drop(server);
                    let record = match found {
                        Ok(Some(data)) if !crate::images::sendable(&data) => {
                            json!({"type": "response", "command": "get_image", "success": false,
                                "error": format!("{}: it is too large to send", wire::IMAGE_GONE)})
                        }
                        Ok(Some(data)) => json!({"type": "response", "command": "get_image",
                            "success": true, "data": data}),
                        Ok(None) => json!({"type": "response", "command": "get_image",
                            "success": false, "error": wire::IMAGE_GONE}),
                        Err(error) => json!({"type": "response", "command": "get_image",
                            "success": false, "error": error}),
                    };
                    let reply = wire::response(&ask.session, &ask.id, record);
                    let _turn = turn.lock().unwrap();
                    while connection.unsent() > WINDOW && !connection.incoming().is_closed() {
                        std::thread::sleep(WAIT_STEP);
                    }
                    if connection.send(&reply).is_err() {
                        return;
                    }
                }
            })
            .map(|_| asks)
    }

    /// Session `id`'s image `reference`: kept, else read from its
    /// conversation file. A file that can't be read now is an error, not the
    /// image being gone.
    fn find_image(&self, id: &str, reference: &str) -> Result<Option<Value>, String> {
        let (kept, file, index) = {
            let mut state = self.state.lock().unwrap();
            let Some(session) = state.session(id) else {
                return Ok(None);
            };
            (
                session.images.get(reference),
                session.session_file.clone(),
                session.image_file.clone(),
            )
        };
        match (kept, file) {
            (Some(image), _) => Ok(Some(image)),
            (None, Some(path)) => index
                .lock()
                .unwrap()
                .find(&path, reference)
                .map_err(|error| format!("could not read its conversation file: {error}")),
            (None, None) => Ok(None),
        }
    }

    /// Make client `number`'s answer with `work` on a thread named `name`,
    /// so its other messages go on meanwhile, and send it once made; why
    /// not when no thread can make it. Nothing when the client is gone.
    fn answer_apart(
        self: &Arc<Self>,
        number: u64,
        name: &str,
        work: impl FnOnce(&Connection) -> Value + Send + 'static,
    ) -> std::io::Result<()> {
        let client = {
            let mut state = self.state.lock().unwrap();
            state
                .client(number)
                .map(|client| (client.connection.clone(), client.exec_turn.clone()))
        };
        let Some((connection, turn)) = client else {
            return Ok(());
        };
        std::thread::Builder::new()
            .name(name.into())
            .spawn(move || {
                let reply = work(&connection);
                // Its turn, then once the client caught up, as a forwarder
                // waits: answers ending together never pile up unread
                // past the connection's bound, which would close it.
                let _turn = turn.lock().unwrap();
                while connection.unsent() > WINDOW && !connection.incoming().is_closed() {
                    std::thread::sleep(WAIT_STEP);
                }
                let _ = connection.send(&reply);
            })
            .map(drop)
    }

    /// Write client `number`'s command to attached `session`'s agent, its
    /// response to come back under the client's `id`; `command` is given
    /// the attachment's number. A hibernated session starts its agent again
    /// first, and the attachment follows the one that starts.
    fn request(
        self: &Arc<Self>,
        number: u64,
        session: &str,
        id: String,
        order: u64,
        pure_read: bool,
        command: impl FnOnce(u64) -> Result<Value, String>,
    ) -> Result<Option<Value>, String> {
        // Only what a client that follows the session writes wakes it.
        {
            let mut state = self.state.lock().unwrap();
            let attached = state.attachment(number, session).ok_or(NOT_ATTACHED)?;
            let attachment = attached.number;
            let found = state.session(session).ok_or(NO_SESSION)?;
            let awake = found.awake();
            if let Some(change) = found.change.as_mut().filter(|change| change.holds()) {
                // Its connection doesn't wait for the change.
                let asked = Asked {
                    client: number,
                    attachment,
                    id,
                    order,
                    pure_read,
                    command: command(attachment)?,
                };
                let kind = asked.command["type"].as_str().unwrap_or_default();
                if kind == "set_model" {
                    return Ok(Some(wire::response(
                        session,
                        &asked.id,
                        engines::replaced(),
                    )));
                }
                if kind.starts_with("abort") && awake && !change.is_trying() {
                    // For what runs now, in the one it has.
                    self.write_asked(&mut state, session, asked, false)?;
                } else {
                    change.hold(asked);
                }
                return Ok(None);
            }
        }
        // A hibernated session starts its agent again for this, and the
        // write is not met halfway by another hibernate.
        let gate = self.wake_gate(session)?;
        let _writing = gate.lock().unwrap();
        self.request_locked(number, session, id, order, pure_read, command)
    }

    /// [`Self::request`] with the session's wake lock held.
    fn request_locked(
        self: &Arc<Self>,
        number: u64,
        session: &str,
        id: String,
        order: u64,
        pure_read: bool,
        command: impl FnOnce(u64) -> Result<Value, String>,
    ) -> Result<Option<Value>, String> {
        // Still followed (it may have detached meanwhile), and a message the
        // server won't deliver: neither wakes a session for nothing.
        let serial = self
            .state
            .lock()
            .unwrap()
            .attachment(number, session)
            .ok_or(NOT_ATTACHED)?
            .number;
        let command = command(serial)?;
        self.wake_locked(number, session, permissions::chosen_in(&command))
            .map_err(|refusal| refusal.reason)?;
        let asked = Asked {
            client: number,
            attachment: serial,
            id,
            order,
            pure_read,
            command,
        };
        let mut state = self.state.lock().unwrap();
        let change = state.session(session).and_then(|s| s.change.as_mut());
        if let Some(change) = change.filter(|change| change.holds()) {
            // It waited for the lock, and another model was chosen since.
            if asked.command["type"] == "set_model" {
                let refusal = engines::replaced();
                return Ok(Some(wire::response(session, &asked.id, refusal)));
            }
            change.hold(asked);
            return Ok(None);
        }
        self.write_asked(&mut state, session, asked, false)?;
        Ok(None)
    }

    /// Write what a client asked to `session`'s agent, which is awake. What
    /// was `held` goes also when its client left, unless it only reads.
    fn write_asked(
        &self,
        state: &mut State,
        session: &str,
        asked: Asked,
        held: bool,
    ) -> Result<(), String> {
        let Asked {
            client: number,
            attachment: serial,
            id,
            order,
            pure_read,
            command,
        } = asked;
        // After the wake: its snapshot pages with a serial of its own, which
        // this request's later one must not lose to.
        let history = (command["type"] == "get_messages").then(|| self.next());
        // A wake can detach a client if its forwarder could not be started.
        let pending = state
            .attachment(number, session)
            .filter(|a| a.number == serial)
            .map(|a| a.pending.clone());
        if pending.is_none() && (pure_read || !held) {
            return Err(NOT_ATTACHED.into());
        }
        let found = state.session(session).ok_or(NO_SESSION)?;
        if let Some(waking) = &mut found.waking {
            waking.hold(Asked {
                client: number,
                attachment: serial,
                id,
                order,
                pure_read,
                command,
            });
            return Ok(());
        }
        found.sync_work();
        found.told.asked(&command);
        let wrote = letters::written(&command);
        let is_model = command["type"] == "set_model";
        let unheard = profiles::unheard_in(&command).filter(|_| found.bot_id.is_none());
        let process = found.process.as_ref().ok_or("that session hibernated")?;
        // The state lock keeps the response from being handled before its
        // id is known.
        let ours = if pure_read {
            process.relay(command).map_err(|err| format!("{err:#}"))?
        } else {
            let ours = found
                .work
                .relay(process, command)
                .map_err(|err| format!("{err:#}"))?;
            if let Some(text) = wrote {
                found.told.wrote(&ours, text);
            }
            found.note_activity();
            ours
        };
        if is_model {
            found.work.models.insert(ours.clone(), order);
        }
        found.work.unheard.extend(unheard.map(|request| Unheard {
            request,
            sent: ours.clone(),
            order,
            since: Instant::now(),
        }));
        if let Some(pending) = pending {
            let request = PendingRequest {
                id,
                history,
                answer: None,
                since: Instant::now(),
            };
            pending.lock().unwrap().insert(ours, request);
        }
        Ok(())
    }

    /// The lock that orders starting session `id`'s agent again with putting
    /// it to sleep, and with following it; why there is no such session.
    fn wake_gate(&self, id: &str) -> Result<Arc<Mutex<()>>, String> {
        let state = self.state.lock().unwrap();
        let session = state
            .sessions
            .iter()
            .find(|session| session.id == id)
            .ok_or(NO_SESSION)?;
        Ok(session.wake.clone())
    }

    /// Start session `id`'s agent again if it hibernated, resuming the
    /// conversation it had, or a fresh one in its folder when it never had
    /// any; awake, nothing happens. The caller holds its wake lock
    /// ([`Self::wake_gate`]), so however many clients wake it at once, one
    /// agent starts, and no hibernate meets the start halfway. It starts in the
    /// session's permission mode, or in the one that is being `chosen`.
    fn wake_locked(
        self: &Arc<Self>,
        number: u64,
        id: &str,
        chosen: Option<String>,
    ) -> Result<(), Refusal> {
        let (cwd, launch, agent, bot, resume, told) = {
            let mut state = self.state.lock().unwrap();
            let via = state.client(number).map(|client| client.via);
            let awake = state
                .sessions
                .iter()
                .find(|session| session.id == id)
                .ok_or(NO_SESSION)?
                .awake();
            // Started while this waited for the lock.
            if awake {
                return Ok(());
            }
            if let Some(refusal) = state.stopped_refusal(via, id) {
                return Err(refusal);
            }
            let session = state.session(id).ok_or(NO_SESSION)?;
            if session.closing {
                return Err("that session is closing".into());
            }
            (
                session.cwd.clone(),
                session.launch.clone(),
                session.agent,
                session.bot_id.clone(),
                session.session_file.clone(),
                {
                    let mode = session.permissions.mode.clone();
                    session.permissions.mode = chosen.or(mode.clone());
                    let told = self.told_as_it_wakes(session);
                    // It is the session's once its agent took it.
                    session.permissions.mode = mode;
                    told?
                },
            )
        };
        // A conversation that is not there is never resumed: the session
        // starts fresh in its folder, as one that never got a message does.
        // A bot resumes only its own, or does not start.
        let resume = resume.filter(|file| Path::new(file).is_file());
        if bot.is_some() && resume.is_none() {
            return Err("the bot conversation file is unavailable".into());
        }
        eprintln!("session {id}: waking");
        let spawned = match bot {
            Some(bot_id) => {
                retry_failed_login_path();
                bot_backend(&cwd).and_then(|spec| {
                    self.spawn_bot(&spec, &bot_id, resume.as_deref(), FILE_DEADLINE)
                        .map(|(process, incoming, file)| (process, incoming, Some(file)))
                })
            }
            None => self
                .spawn_agent(&cwd, launch.as_ref(), agent, resume.as_deref(), None)
                .map(|(process, incoming)| (process, incoming, resume)),
        };
        let (process, incoming, resume) =
            spawned.map_err(|why| format!("could not start its agent again: {why}"))?;
        let trial = {
            // Before anyone can ask it something.
            let mut state = self.state.lock().unwrap();
            let next = state
                .session(id)
                .map_or(0, |session| session.generation + 1);
            let trial = Trial::new(next, &process, told.mode);
            self.wait_for_the_mode(&mut state, id, &trial);
            trial
        };
        if let Err(why) = self.go_on_with(id, &process, incoming, resume, agent, told.commands) {
            self.state.lock().unwrap().refuse_waking(id, &why);
            return Err(why.into());
        }
        self.watch(id, trial);
        eprintln!("session {id}: woken");
        Ok(())
    }

    /// Session `id`, which has no agent now, goes on with `process`: `agent`,
    /// just started on the conversation `resume`. It is told `first` before
    /// anything else, and whoever is on the session follows it. The caller
    /// holds the wake lock. The generation it is.
    fn go_on_with(
        self: &Arc<Self>,
        id: &str,
        process: &Arc<PiProcess>,
        incoming: async_channel::Receiver<Incoming>,
        resume: Option<String>,
        agent: Option<Agent>,
        first: Vec<Value>,
    ) -> Result<u64, String> {
        let mut state = self.state.lock().unwrap();
        let ending = state.ending;
        let Some(session) = state.session(id).filter(|_| !ending) else {
            // Closed meanwhile, or the server stops.
            drop(state);
            engines::stop_and_wait(Some(process.clone()));
            return Err(NO_SESSION.into());
        };
        if session.closing {
            drop(state);
            engines::stop_and_wait(Some(process.clone()));
            return Err("that session is closing".into());
        }
        // Install the session's tap before any attachment can see replies.
        session.work = Work::track(process);
        session.process = Some(process.clone());
        session.agent = agent;
        session.generation += 1;
        session.session_file = resume;
        session.restored = false;
        session.stderr_tail = StderrTail::new();
        session.exit_code = None;
        // Start a new awake interval, whatever woke it. Subsequent reads
        // of this agent don't change that interval.
        session.since = now_ms();
        session.awake_since = Instant::now();
        session.last_activity = None;
        session.asleep_since = None;
        let generation = session.generation;
        let changing = session.change.as_ref().is_some_and(Change::is_trying);
        // Pi reads what it is asked once its extensions started, so all they
        // say of that comes before its first answer. The others' notices are
        // only of what fails.
        let is_change = session.change.as_ref().is_some_and(Change::starts);
        let quiet = is_change && agent.is_none();
        // Every client that followed it while it slept follows the agent
        // that starts: the same attachment, a forwarder on the new tap.
        let mut following = Vec::new();
        for client in &mut state.clients {
            for attachment in &mut client.attached {
                if attachment.session != id {
                    continue;
                }
                let (sink, records) = async_channel::bounded(BACKLOG);
                process.tap(sink);
                let (gate, records) = (Gate::default(), Arc::new(records));
                following.push((
                    client.number,
                    attachment.number,
                    client.connection.clone(),
                    attachment.pending.clone(),
                    attachment.paging.clone(),
                    gate.clone(),
                    records.clone(),
                ));
                attachment.forwarding = Some(Forwarding { gate, records });
            }
        }
        tell(id, process, first);
        // Each of them is told another agent answers now: a snapshot of it,
        // as an attach gets, asked once every tap is in place (#1173).
        let snapshot = if following.is_empty() {
            None
        } else {
            let asked = (|| {
                let messages = process.relay(json!({"type": "get_messages"}))?;
                anyhow::Ok((messages, process.relay(json!({"type": "get_state"}))?))
            })();
            asked
                .map_err(|error| eprintln!("session {id}: could not ask for a snapshot: {error:#}"))
                .ok()
        };
        state.refresh(id);
        state.persist(&self.saved_path());
        state.announce();
        drop(state);
        if let Err(why) = self.follow_later(id, generation, incoming) {
            // Nobody would read it, and another one can't write beside it.
            let mut state = self.state.lock().unwrap();
            if state.live(id, generation).is_some() {
                state.take_agent(id);
                if let Some(session) = state.session(id) {
                    session.asleep_since = Some(now_ms());
                }
                state.refresh(id);
                state.persist(&self.saved_path());
                state.announce();
            }
            drop(state);
            engines::stop_and_wait(Some(process.clone()));
            return Err(why);
        }
        self.remember_file_later(id);
        // Their client never detached: it gets the new agent's snapshot, then
        // what it says, the waking request's answer included.
        for (number, serial, connection, pending, paging, gate, records) in following {
            let Some((messages, state_id)) = snapshot.clone() else {
                // It ended already, and its client is told why once that is
                // known. Of a change, another one comes.
                if !changing {
                    let server = self.clone();
                    std::thread::spawn(move || {
                        server.ended(number, serial, &gate, End::Stopped);
                    });
                }
                continue;
            };
            // Its paged history already took a refresh at this attachment's
            // serial: the new snapshot pages with a later one.
            let refresh = self.next();
            let forwarder = Forwarder {
                session: id.to_string(),
                tag: serial,
                connection,
                records,
                pending,
                paging,
                gate,
                process: Arc::downgrade(process),
                agent,
                quiet: Cell::new(quiet),
                server: Arc::downgrade(self),
            };
            let server = self.clone();
            if let Err(error) =
                std::thread::Builder::new()
                    .name("forward".into())
                    .spawn(move || {
                        let gate = forwarder.gate.clone();
                        let end = forwarder.run(&messages, &state_id, refresh);
                        server.ended(number, serial, &gate, end);
                    })
            {
                // Not left attached receiving nothing: it is let go of and
                // told why, as a client whose agent stopped is, alone.
                eprintln!("session {id}: could not follow it for a client: {error}");
                self.unforwarded(number, serial, id);
            }
        }
        Ok(generation)
    }

    /// Let go of attachment `serial` of client `number`, whose forwarder
    /// could not start, telling the client why: the session runs on, but this
    /// client no longer follows it.
    fn unforwarded(&self, number: u64, serial: u64, session: &str) {
        let mut state = self.state.lock().unwrap();
        let Some(client) = state.client(number) else {
            return;
        };
        let before = client.attached.len();
        client
            .attached
            .retain(|attachment| attachment.number != serial);
        if client.attached.len() < before {
            let _ = client.connection.send(&wire::detached(
                session,
                "the session's agent could not be followed",
            ));
        }
    }

    /// The sweep's setting saved in `file`, `was` until now, once `seconds`
    /// (when given) is saved; a nonzero one needs the sweep running. Why it
    /// wasn't changed, naming it `what`.
    fn sweep_setting(
        self: &Arc<Self>,
        state: &mut State,
        (file, what): (&str, &str),
        was: u64,
        seconds: Option<u64>,
    ) -> Result<u64, String> {
        let Some(seconds) = seconds else {
            return Ok(was);
        };
        if seconds != 0 {
            self.ensure_idle_worker(state)
                .map_err(|error| format!("could not start the idle session sweep: {error}"))?;
        }
        if seconds != was {
            saved::write_private(&self.paths.dir.join(file), &seconds.to_string())
                .map_err(|error| format!("could not save {what}: {error:#}"))?;
        }
        Ok(seconds)
    }

    /// Called under the state lock so startup and setting retries share one worker.
    fn ensure_idle_worker(self: &Arc<Self>, state: &mut State) -> std::io::Result<()> {
        if state.has_idle_worker() {
            return Ok(());
        }
        if state.stopping {
            return Err(std::io::Error::other("the server is stopping"));
        }
        let (stop, wait) = mpsc::channel();
        let server = Arc::downgrade(self);
        let task = std::thread::Builder::new()
            .name("idle-sweep".into())
            .spawn(move || {
                while wait.recv_timeout(IDLE_SWEEP_STEP) == Err(mpsc::RecvTimeoutError::Timeout) {
                    let Some(server) = server.upgrade() else {
                        break;
                    };
                    server.sweep_idle();
                }
            })?;
        state.idle_worker = Some((stop, task));
        Ok(())
    }

    /// Observe replies even from agents without attached clients, whether
    /// or not automatic hibernation is enabled. A session any client holds
    /// is left awake. No shared state or other session's wake lock is held
    /// during an agent probe.
    fn sweep_idle(self: &Arc<Self>) {
        let due: Vec<_> = {
            let mut state = self.state.lock().unwrap();
            let timeout = state.sweep_timeout();
            let held: HashSet<String> = state
                .clients
                .iter()
                .flat_map(|client| client.held.iter().cloned())
                .collect();
            state
                .sessions
                .iter_mut()
                .filter_map(|session| {
                    session.sync_work();
                    let backed_off = session.work.skip_probe();
                    (!backed_off
                        && !held.contains(&session.id)
                        && session.idle_past(timeout)
                        && session.hibernate_refusal().is_none())
                    .then(|| session.id.clone())
                })
                .collect()
        };
        for id in due {
            let _ = self.hibernate(&id, true);
        }
        self.sweep_asleep();
    }

    /// Close the sessions asleep for longer than the machine's setting, as a
    /// client's `close` of a sleeping one does ([`Self::unlist_locked`]).
    /// Whether one may close is decided under the locks it is closed under,
    /// its wake lock included, so one that wakes, or that a client reaches
    /// first, stays.
    fn sweep_asleep(&self) {
        let asleep: Vec<_> = {
            let mut state = self.state.lock().unwrap();
            let older_app = state.older_app();
            let followed: Vec<_> = state
                .sessions
                .iter()
                .map(|s| older_app || state.followed(&s.id))
                .collect();
            for (session, followed) in state.sessions.iter_mut().zip(followed) {
                if followed {
                    session.last_followed = Instant::now();
                }
            }
            if state.close_asleep == 0 {
                return;
            }
            let asleep = state.sessions.iter().filter(|session| !session.awake());
            asleep.map(|session| session.id.clone()).collect()
        };
        for id in asleep {
            let Ok(gate) = self.wake_gate(&id) else {
                continue;
            };
            // Held: it is waking, or a client is reaching it.
            let Ok(_closing) = gate.try_lock() else {
                continue;
            };
            let launching = self.assignment_writes.lock().unwrap();
            let mut state = self.state.lock().unwrap();
            if !state.due_asleep(&launching, &id) {
                continue;
            }
            // Its close would delete them, and nobody asked for it.
            if crate::uploads::kept(&self.paths.dir, &id) {
                continue;
            }
            drop(launching);
            if state.older_app() {
                if !std::mem::replace(&mut state.older_app_told, true) {
                    eprintln!(
                        "sessions asleep for too long stay open while an older desktop app is \
                         connected: it can't say which ones its tabs are on; update it"
                    );
                }
                return;
            }
            // A client was on it a moment ago, or the server just started: its
            // tabs may be coming back.
            let floor = Duration::from_secs(state.idle_floor);
            let session = state.session(&id);
            if session.is_none_or(|session| session.last_followed.elapsed() <= floor) {
                continue;
            }
            eprintln!("session {id}: closed, asleep for too long");
            self.unlist_locked(state, &id);
        }
    }

    /// Put session `id` to sleep when S4 allows it and it is quiet
    /// ([`QUIET`]): its conversation file is remembered first (as `stop`
    /// does), its agent and everything it started stop, and the session stays
    /// listed, hibernated, with the clients that follow it still attached:
    /// what one of them writes next starts the agent again
    /// ([`Self::wake_locked`]). Why not, otherwise — and a refusal changes
    /// nothing, its saved sessions included.
    fn hibernate(self: &Arc<Self>, id: &str, sweep: bool) -> Result<(), String> {
        let gate = self.wake_gate(id)?;
        // Against a wake of the same session: neither meets the other half
        // way, and a prompt written now reaches the agent that starts after.
        let _hibernating = if sweep {
            gate.try_lock().map_err(|_| "that session is busy")?
        } else {
            gate.lock().unwrap()
        };
        {
            let launching = self.assignment_writes.lock().unwrap();
            let mut state = self.state.lock().unwrap();
            state.may_hibernate(&launching, id, sweep)?;
            let asleep = state
                .sessions
                .iter()
                .find(|session| session.id == id)
                .is_some_and(|session| !session.awake());
            if asleep {
                // Asleep already: left as it is.
                return Ok(());
            }
        }
        // Its conversation file before it goes, as a stop remembers it, so a
        // later wake resumes it. Asked here and applied below, under the check
        // that decides: a refusal writes nothing. A file its agent won't name
        // is never slept on, since resuming a stale one would bring back the
        // wrong conversation.
        let probe_started = Instant::now();
        let now = match self.read_agent_state(id) {
            Some(remembered) => remembered,
            None => {
                // The RPC helper reports errors without a typed timeout;
                // only failed probes that reached the deadline back off.
                let timed_out = probe_started.elapsed() >= FILE_DEADLINE;
                let mut state = self.state.lock().unwrap();
                let session = state.session(id).ok_or(NO_SESSION)?;
                if sweep && timed_out && session.last_activity.is_none_or(|at| at < probe_started) {
                    session.work.defer_probe();
                }
                return Err("could not read its conversation file; it was not put to sleep".into());
            }
        };
        if let Some(why) = now.refusal() {
            return Err(why.into());
        }
        let AgentState { file, name, .. } = now;
        let process = {
            let launching = self.assignment_writes.lock().unwrap();
            let mut state = self.state.lock().unwrap();
            // Checked again under the lock it shares with `request` and
            // `answer`, which also hold its wake lock: nothing written in
            // between is lost.
            state.may_hibernate(&launching, id, sweep)?;
            drop(launching);
            if state.session(id).is_none() {
                // Gone meanwhile: a client closed it.
                return Err(NO_SESSION.into());
            }
            // What its agent said of its conversation and name just now,
            // applied only because it goes.
            if let Some(session) = state.session(id) {
                if let Some(name) = name.as_deref() {
                    session.rename(name);
                }
                if let Some(file) = file {
                    session.goes_on_in(file);
                }
            }
            let process = state.take_agent(id);
            if let Some(session) = state.session(id) {
                session.asleep_since = Some(now_ms());
            }
            state.refresh(id);
            state.persist(&self.saved_path());
            state.announce();
            process
        };
        eprintln!("session {id}: hibernated");
        // Before a wake may start another agent on the same conversation.
        engines::stop_and_wait(process);
        Ok(())
    }

    /// Delete the files sent to session `id`, unless the server still has it:
    /// one that is stopping took it off the list to bring it back.
    fn drop_uploads(&self, id: &str) {
        let kept = {
            let mut state = self.state.lock().unwrap();
            state.stopping || state.session(id).is_some()
        };
        if !kept {
            crate::uploads::forget(&self.paths.dir, id);
        }
    }

    /// Unlist session `id`, which has no agent left to stop, and let go of
    /// every client that follows it, as the exit of a running one does.
    fn unlist(&self, id: &str) {
        self.unlist_locked(self.state.lock().unwrap(), id);
    }

    /// [`Self::unlist`] under the state lock its caller decided it with.
    fn unlist_locked(&self, mut state: MutexGuard<'_, State>, id: &str) {
        let stopped = state
            .sessions
            .iter()
            .find(|session| session.id == id)
            .and_then(|session| {
                session
                    .ended
                    .as_ref()
                    .map(|_| (session.stderr_tail.clone(), session.exit_code))
            });
        state.sessions.retain(|session| session.id != id);
        state.persist(&self.saved_path());
        state.announce();
        let mut told = Vec::new();
        for client in &mut state.clients {
            let connection = client.connection.clone();
            let via = client.via;
            let before = client.attached.len();
            client.held.remove(id);
            client
                .attached
                .retain(|attachment| attachment.session != id);
            if client.attached.len() < before {
                told.push((connection, via));
            }
        }
        drop(state);
        for (connection, via) in told {
            let (code, stderr) = stopped
                .as_ref()
                .map(|(tail, code)| stop_details(Some(via), tail, *code))
                .unwrap_or((None, Vec::new()));
            let _ = connection.send(&wire::detached_with_details(
                id,
                "the session's agent stopped",
                code,
                &stderr,
            ));
        }
        self.drop_uploads(id);
    }

    /// Start an agent in `cwd` (`~` is this account's home), by `launch`
    /// when given, resuming `resume`; list it and save it.
    fn open(
        self: &Arc<Self>,
        cwd: &str,
        launch: Option<Launch>,
        resume: Option<String>,
        agent: Option<Agent>,
    ) -> Result<String, String> {
        let cwd = folder(cwd)?;
        let title = folder_title(&cwd);
        let id = saved::new_id();
        eprintln!("session {id}: started in {}", cwd.display());
        let mut notice = None;
        let agent = match (agent, &resume) {
            (Some(agent), _) => Some(agent),
            // Which says what ran it last.
            (None, Some(file)) => pi_rpc::agents::last_agent(Path::new(file)).flatten(),
            (None, None) => {
                let (model, why) = self.beginning(&cwd);
                if let Some(model) = model {
                    return self.open_on(id, title, cwd, launch, model);
                }
                notice = why;
                None
            }
        };
        self.start(Start {
            id: id.clone(),
            title,
            cwd,
            launch,
            agent,
            bot_id: None,
            resume,
            restored: false,
            permissions: Permissions::default(),
            profile: None,
            interrupted: false,
        })?;
        if let Some(session) = self.state.lock().unwrap().session(&id) {
            session.notice = notice;
        }
        Ok(id)
    }

    /// Session `id`, new, begins with `model`, which another agent than Gentle
    /// Shell runs. It is one of Gentle Shell's that sleeps and changes: when
    /// that agent can't start, it opens there.
    fn open_on(
        self: &Arc<Self>,
        id: String,
        title: String,
        cwd: PathBuf,
        launch: Option<Launch>,
        model: (String, String),
    ) -> Result<String, String> {
        if self.stopping() {
            return Err("the server is stopping".into());
        }
        let entry = Saved {
            id: id.clone(),
            title,
            cwd: cwd.display().to_string(),
            session_file: None,
            launch,
            agent: None,
            bot_id: None,
            hibernated: true,
            asleep_since: Some(now_ms()),
            permissions: Permissions::default(),
            profile: None,
            interrupted: false,
        };
        self.restore_hibernated(&entry, cwd, None);
        // Whoever attaches must not wake it first.
        let (begun, has_begun) = mpsc::channel();
        self.go_on_with_model(&id, model, self.next(), Some(begun));
        let _ = has_begun.recv();
        let state = self.state.lock().unwrap();
        state.persist(&self.saved_path());
        Ok(id)
    }

    fn assignment_run(
        self: &Arc<Self>,
        bot_id: &str,
        assignment_id: &str,
        start: bool,
    ) -> Result<Option<Run>, String> {
        let bot = assignments::definition(&self.paths, bot_id)?;
        let history = self.paths.bot_assignments(bot_id);
        if start {
            retry_failed_login_path();
        }
        let (assignment, mut run, cwd, spec) = {
            let mut launching = self.assignment_writes.lock().unwrap();
            let assignment = assignments::list(&history, bot_id)?
                .into_iter()
                .find(|record| record.id == assignment_id)
                .ok_or("private bot assignment not found")?;
            let stored = assignments::run(&history, assignment_id)?;
            if !start || stored.as_ref().is_some_and(|run| run.session_id.is_some()) {
                return Ok(stored);
            }
            let prepare = || {
                let cwd = folder(&bot.spec.cwd)
                    .map_err(|_| "the bot workspace is unavailable".to_owned())?;
                let spec = bot_backend(&cwd)?;
                Ok::<_, String>((cwd, spec))
            };
            let (cwd, spec) = match prepare() {
                Ok(prepared) => prepared,
                Err(reason) => {
                    assignments::save_run(
                        &history,
                        assignment_id,
                        &Run {
                            session_id: None,
                            outcome: Outcome::NotDelivered(reason.clone()),
                        },
                    )?;
                    return Err(reason);
                }
            };
            let run = Run {
                session_id: Some(saved::new_id()),
                outcome: Outcome::NotDelivered("the assignment prompt was not sent".into()),
            };
            assignments::save_run(&history, assignment_id, &run)?;
            launching.insert(
                assignment_id.to_owned(),
                run.session_id.clone().expect("the launch is reserved"),
            );
            (assignment, run, cwd, spec)
        };
        // Until it is a session or has failed, rotation keeps it.
        let result = self.launch_assignment(bot, &history, assignment, &mut run, cwd, spec);
        self.assignment_writes.lock().unwrap().remove(assignment_id);
        result.map(|()| Some(run))
    }

    fn launch_assignment(
        self: &Arc<Self>,
        bot: wire::BotDefinition,
        history: &Path,
        assignment: wire::BotAssignment,
        run: &mut Run,
        cwd: PathBuf,
        spec: LaunchSpec,
    ) -> Result<(), String> {
        let (bot_id, assignment_id) = (bot.id.as_str(), assignment.id.as_str());
        let session_id = run.session_id.clone().expect("the launch is reserved");
        let save_outcome = |run: &mut Run, outcome| {
            run.outcome = outcome;
            let _write = self.assignment_writes.lock().unwrap();
            assignments::save_run(history, assignment_id, run)
        };
        let launch = || {
            let (process, incoming, file) = self.spawn_bot(&spec, bot_id, None, FILE_DEADLINE)?;
            let start = Start {
                id: session_id,
                title: bot.spec.name,
                cwd,
                launch: None,
                agent: None,
                bot_id: Some(bot_id.to_owned()),
                resume: Some(file),
                restored: false,
                permissions: Permissions::default(),
                profile: None,
                interrupted: false,
            };
            self.save_bot_conversation(&start)?;
            Ok::<_, String>((start, process, incoming))
        };
        let (start, process, incoming) = match launch() {
            Ok(launch) => launch,
            Err(reason) => {
                save_outcome(run, Outcome::NotDelivered(reason.clone()))?;
                return Err(reason);
            }
        };
        // First save the native conversation path, then mark the send as
        // uncertain before touching stdin.
        save_outcome(run, Outcome::Unconfirmed)?;
        if self.stopping() {
            let reason = "the server is stopping";
            save_outcome(run, Outcome::NotDelivered(reason.into()))?;
            return Err(reason.into());
        }
        let message = format!(
            "Bot instructions:\n{}\n\nAssignment:\n{}",
            bot.spec.instructions, assignment.text
        );
        let mut work = Work::track(&process);
        let (sink, receipts) = async_channel::unbounded();
        process.tap(sink);
        let delivered: Result<bool, String> = work
            .relay(&process, json!({"type":"prompt", "message":message}))
            .map_or(Ok(false), |id| {
                // The assignment API has its own deadline, but letting it
                // expire must not consume the session's eventual reply.
                let (send, wait) = mpsc::channel();
                let records = receipts.clone();
                let task = std::thread::Builder::new()
                    .name("assignment-receipt".into())
                    .spawn(move || {
                        while let Ok(record) = records.recv_blocking() {
                            if record["type"] == "response" && record["id"] == id {
                                let _ = send.send(record["success"] == true);
                                break;
                            }
                        }
                    })
                    .map_err(|error| format!("could not start the assignment receipt: {error}"))?;
                let delivered = wait.recv_timeout(FILE_DEADLINE) == Ok(true);
                receipts.close();
                let _ = task.join();
                Ok(delivered)
            });
        // A receipt failure doesn't undo the send: list the session before
        // returning that error, and leave the delivery unconfirmed.
        self.register(start, process, incoming, work)?;
        if delivered? {
            save_outcome(run, Outcome::Delivered)?;
        }
        Ok(())
    }

    /// Where an earlier version kept this bot's conversations.
    fn legacy_bot_sessions(&self, bot_id: &str) -> Option<PathBuf> {
        let state = dunce::canonicalize(&self.paths.dir).ok()?;
        Some(state.join(format!("bot-profiles/{bot_id}/agent/sessions")))
    }

    fn save_bot_conversation(&self, start: &Start) -> Result<(), String> {
        let path = self.saved_path();
        let mut state = self.state.lock().unwrap();
        if state.stopping {
            return Err("the server is stopping".into());
        }
        state.parked_bots.push((
            Saved {
                id: start.id.clone(),
                title: start.title.clone(),
                cwd: start.cwd.display().to_string(),
                session_file: start.resume.clone(),
                launch: None,
                agent: None,
                bot_id: start.bot_id.clone(),
                hibernated: false,
                asleep_since: None,
                permissions: Permissions::default(),
                profile: None,
                interrupted: false,
            },
            None,
        ));
        if let Err(error) = state.save(&path).and_then(|()| saved::sync_parent(&path)) {
            state.parked_bots.pop();
            eprintln!("could not save the bot conversation: {error:#}");
            return Err("could not save the bot conversation before delivery".into());
        }
        Ok(())
    }

    /// Start the agent from `spec`, the account's ordinary launch, in the
    /// permission mode any session of the account starts in, and check its
    /// conversation file, which it has `deadline` to say, before exposing it
    /// or sending any assignment text.
    fn spawn_bot(
        &self,
        spec: &LaunchSpec,
        bot_id: &str,
        resume: Option<&str>,
        deadline: Duration,
    ) -> Result<(Arc<PiProcess>, async_channel::Receiver<Incoming>, String), String> {
        let legacy = resume.and_then(|_| self.legacy_bot_sessions(bot_id));
        let mut spec = spec.clone();
        if let Some(file) = resume {
            if !bot_conversation(legacy.as_deref(), file, true) {
                return Err(
                    "the bot conversation file is unavailable in this account's sessions folder"
                        .into(),
                );
            }
            spec.args.extend(["--session".into(), file.to_owned()]);
        }
        let (process, incoming) = PiProcess::spawn(&spec).map_err(|err| format!("{err:#}"))?;
        let file_error =
            "the bot session did not report a conversation in this account's sessions folder";
        let state = process
            .request_blocking(json!({"type":"get_state"}), deadline)
            .map_err(|_| file_error)?;
        let file = state.data["sessionFile"]
            .as_str()
            .filter(|file| {
                bot_conversation(legacy.as_deref(), file, resume.is_some())
                    && resume.is_none_or(|want| want == *file)
            })
            .ok_or(file_error)?;
        Ok((process, incoming, file.to_owned()))
    }

    fn apply_agent_env(env: &mut Vec<(String, std::ffi::OsString)>, launch: Option<&Launch>) {
        let Some(launch) = launch else { return };
        env.extend(
            launch
                .env
                .iter()
                .map(|(key, value)| (key.clone(), value.into())),
        );
        // Derive ownership per child. Older servers reject new launch.env keys.
        if launch
            .env
            .iter()
            .any(|(key, value)| key == "GENTLE_SHELL_GPUI_INSTANCE" && !value.is_empty())
        {
            env.push(("GENTLE_SHELL_GPUI_GIT_OWNER".into(), "1".into()));
        }
    }

    /// Start an agent in `cwd` as the server resolves `gentle-shell`, with
    /// what a local tab's `launch` adds (its allowed variables, the app's
    /// instructions, extensions and toolchain folders), resuming the
    /// conversation in `resume`. With `agent`, that one instead, through this
    /// program's own `agent-rpc`. With `model`, its provider and id, on it.
    fn spawn_agent(
        &self,
        cwd: &std::path::Path,
        launch: Option<&Launch>,
        agent: Option<Agent>,
        resume: Option<&str>,
        model: Option<&(String, String)>,
    ) -> Result<(Arc<PiProcess>, async_channel::Receiver<Incoming>), String> {
        retry_failed_login_path();
        let mut spec = self.agent_spec(cwd, launch, agent)?;
        if let Some(file) = resume {
            spec.args.push("--session".into());
            spec.args.push(file.to_string());
        }
        if let Some((provider, id)) = model {
            spec.args.push("--model".into());
            spec.args.push(match agent {
                Some(_) => id.clone(),
                None => format!("{provider}/{id}"),
            });
        }
        PiProcess::spawn(&spec).map_err(|err| format!("{err:#}"))
    }

    /// Start a Gentle Shell in `cwd` only to ask it something: as a session's
    /// ([`Self::spawn_agent`]), without a conversation.
    fn spawn_to_ask(
        &self,
        cwd: &std::path::Path,
        launch: Option<&Launch>,
    ) -> Result<(Arc<PiProcess>, async_channel::Receiver<Incoming>), String> {
        let mut spec = self.agent_spec(cwd, launch, None)?;
        spec.args.push("--no-session".into());
        PiProcess::spawn(&spec).map_err(|err| format!("{err:#}"))
    }

    /// How an agent starts in `cwd`, whatever its conversation and model.
    fn agent_spec(
        &self,
        cwd: &std::path::Path,
        launch: Option<&Launch>,
        agent: Option<Agent>,
    ) -> Result<LaunchSpec, String> {
        let mut spec = match (agent, launch) {
            (Some(agent), launch) => pi_rpc::agents::translator().map(|translator| {
                let options = launch.map_or_else(pi_rpc::LaunchOptions::current, Launch::options);
                pi_rpc::LaunchSpec::of_agent(
                    translator,
                    agent,
                    cwd,
                    &options,
                    &self.paths.dir.join("agent-sessions"),
                    &self.paths.dir.join("harness"),
                )
            }),
            (None, Some(launch)) => pi_rpc::resolve_backend_with(cwd, &launch.options()),
            (None, None) => pi_rpc::resolve_backend(cwd),
        }
        .map_err(|err| format!("{err:#}"))?;
        Self::apply_agent_env(&mut spec.env, launch);
        if agent.is_none()
            && let Err(error) = self.give_run_agent(&mut spec)
        {
            // It works without, as it always did.
            eprintln!("a session opens without run_agent: {error:#}");
        }
        Ok(spec)
    }

    /// Give a Gentle Shell session the agents of other providers.
    fn give_run_agent(&self, spec: &mut LaunchSpec) -> Result<()> {
        let state = &self.paths.dir;
        pi_rpc::extensions::give_run_agent(
            spec,
            state,
            &pi_rpc::agents::translator()?,
            &state.join("agent-sessions"),
            &state.join("harness"),
        )?;
        Ok(())
    }

    /// Start a session's agent as `start` says, then list and save it and
    /// follow its agent. A bot's only comes here when the server starts.
    fn start(self: &Arc<Self>, mut start: Start) -> Result<(), String> {
        let (process, incoming) = if let Some(bot_id) = &start.bot_id {
            retry_failed_login_path();
            let spec = bot_backend(&start.cwd)?;
            let (process, incoming, file) = self.spawn_bot(
                &spec,
                bot_id,
                start.resume.as_deref(),
                RESTORE_FILE_DEADLINE,
            )?;
            start.resume = Some(file);
            (process, incoming)
        } else {
            self.spawn_agent(
                &start.cwd,
                start.launch.as_ref(),
                start.agent,
                start.resume.as_deref(),
                None,
            )?
        };
        let work = Work::track(&process);
        self.register(start, process, incoming, work)
    }

    fn register(
        self: &Arc<Self>,
        start: Start,
        process: Arc<PiProcess>,
        incoming: async_channel::Receiver<Incoming>,
        work: Work,
    ) -> Result<(), String> {
        let id = start.id;
        let wake: Arc<Mutex<()>> = Arc::default();
        let _starting = wake.lock().unwrap();
        let mut trial = None;
        {
            let mut state = self.state.lock().unwrap();
            if state.stopping {
                process.shutdown(STOP_GRACE);
                return Err("the server is stopping".into());
            }
            let session = Session {
                id: id.clone(),
                title: start.title,
                cwd: start.cwd,
                process: Some(process),
                generation: 0,
                wake: wake.clone(),
                launch: start.launch,
                agent: start.agent,
                change: None,
                permissions: start.permissions,
                profile: start.profile,
                notice: None,
                chosen: Vec::new(),
                commands: HashMap::new(),
                waking: None,
                left: false,
                unasked: false,
                bot_id: start.bot_id,
                questions: Vec::new(),
                told: Told::default(),
                extras: Map::new(),
                running: false,
                background: Default::default(),
                cancels: Default::default(),
                ended: None,
                stderr_tail: StderrTail::new(),
                exit_code: None,
                closing: false,
                closed: None,
                activity: Activity::Idle,
                since: now_ms(),
                awake_since: Instant::now(),
                last_activity: None,
                asleep_since: None,
                last_followed: Instant::now(),
                work,
                session_file: start.resume,
                restored: start.restored,
                interrupted: start.interrupted,
                named: false,
                images: Images::default(),
                image_file: Arc::default(),
            };
            let told = self.told_as_it_wakes(&session)?;
            let process = session.process.clone();
            state.sessions.push(session);
            if let Some(process) = process {
                let started = Trial::new(0, &process, told.mode);
                self.wait_for_the_mode(&mut state, &id, &started);
                tell(&id, &process, told.commands);
                trial = Some(started);
            }
            state.parked_bots.retain(|(saved, _)| saved.id != id);
            state.persist(&self.saved_path());
            state.announce();
        }
        if let Err(why) = self.follow_later(&id, 0, incoming) {
            // Nobody would read it.
            self.sleeps_again(&id, 0, &why);
            return Err(why);
        }
        self.remember_file_later(&id);
        if let Some(trial) = trial {
            self.watch(&id, trial);
        }
        Ok(())
    }

    /// Follow generation `generation` of session `id`'s agent on a thread.
    fn follow_later(
        self: &Arc<Self>,
        id: &str,
        generation: u64,
        incoming: async_channel::Receiver<Incoming>,
    ) -> Result<(), String> {
        #[cfg(debug_assertions)]
        if let Some(file) = std::env::var_os("GENTLE_SHELL_SERVER_TEST_UNFOLLOWED_FILE")
            && std::fs::remove_file(file).is_ok()
        {
            return Err("a test doesn't let it be followed".into());
        }
        let server = self.clone();
        let session = id.to_string();
        std::thread::Builder::new()
            .name(format!("session-{id}"))
            .spawn(move || server.follow(&session, generation, &incoming))
            .map_err(|err| err.to_string())?;
        crate::intercom::settle(self);
        Ok(())
    }

    /// Stop session `id`'s agent and start it again in `cwd`, by `launch`
    /// (else as it was started) and on `agent` (else the one it has),
    /// resuming `resume`, under the same id.
    /// Every client attached is told `detached` once the new agent runs, so
    /// it attaches again to it; one that failed to start leaves the session
    /// listed as `error`, with why, which their `detached` says too.
    ///
    /// With `as_it_is`, only when nothing would be lost, on the rule that lets
    /// it hibernate ([`State::may_hibernate`]), and only with the folder and
    /// the conversation it has now, `as_it_is` being why not otherwise. A
    /// refusal changes nothing.
    fn restart(
        self: &Arc<Self>,
        id: &str,
        cwd: &str,
        launch: Option<Launch>,
        resume: Option<String>,
        agent: Option<Agent>,
        as_it_is: Option<&str>,
    ) -> Result<(), String> {
        let cwd = folder(cwd)?;
        // A conversation says what ran it last.
        let ran = resume.as_deref().filter(|_| agent.is_none());
        let ran = ran.and_then(|file| pi_rpc::agents::last_agent(Path::new(file)));
        // Its wake lock, as hibernate, wake and the clients' writes hold it:
        // a restart, a sleep and a wake of the same session are serialized
        // per session, so one never starts an agent while another stops the
        // one in the session, and neither is left following an agent nobody
        // owns.
        let gate = self.wake_gate(id)?;
        let _restarting = gate.lock().unwrap();
        // Now: a bot's launch is resolved below under the state lock.
        retry_failed_login_path();
        // Asked of an awake agent under the lock its clients' writes hold: a
        // remembered file may be of a conversation it left. Asleep, its saved
        // file is the one it has.
        let awake = || {
            let mut state = self.state.lock().unwrap();
            state.session(id).is_some_and(|session| session.awake())
        };
        let now = if as_it_is.is_some() && awake() {
            Some(
                self.read_agent_state(id)
                    .ok_or("could not read the session's conversation; it was not restarted")?,
            )
        } else {
            None
        };
        // Out of the way first: the attachments end quietly, and the old
        // agent's exit is no failure.
        let (old, launch, agent, bot, resume, attached) = {
            let launching = as_it_is.map(|_| self.assignment_writes.lock().unwrap());
            let mut state = self.state.lock().unwrap();
            if let (Some(changed), Some(launching)) = (as_it_is, launching) {
                state.may_hibernate(&launching, id, false)?;
                if let Some(why) = now.as_ref().and_then(AgentState::refusal) {
                    return Err(why.into());
                }
                let session = state.session(id).ok_or(NO_SESSION)?;
                let file = now.map_or_else(|| session.session_file.clone(), |now| now.file);
                let changes = agent.is_some() && agent != session.agent;
                if cwd != session.cwd || resume.is_none() || resume != file || changes {
                    return Err(changed.into());
                }
            }
            let session = state.session(id).ok_or(NO_SESSION)?;
            let (bot, resume) = if let Some(bot_id) = session.bot_id.clone() {
                if launch.is_some() {
                    return Err("a bot session does not accept a launch override".into());
                }
                if agent.is_some() {
                    return Err(BOT_AGENT.into());
                }
                let file = session
                    .session_file
                    .as_ref()
                    .ok_or("the bot conversation file is unavailable")?;
                if cwd != session.cwd || resume.as_ref().is_some_and(|resume| resume != file) {
                    return Err(
                        "a bot session restarts in its original workspace and conversation".into(),
                    );
                }
                if !bot_conversation(self.legacy_bot_sessions(&bot_id).as_deref(), file, true) {
                    return Err(
                        "the bot conversation file is unavailable in this account's sessions folder"
                            .into(),
                    );
                }
                (Some((bot_backend(&cwd)?, bot_id)), Some(file.clone()))
            } else {
                (None, resume)
            };
            session.closing = true;
            // In the middle of a change, it is what it was before.
            if let Some(change) = &session.change {
                session.agent = change.from().unwrap_or(session.agent);
            }
            // Restarted: a close waiting to stop it is undone.
            session.closed = None;
            session.generation += 1;
            session.work = Work::default();
            let launch = if bot.is_some() {
                None
            } else {
                launch.or_else(|| session.launch.clone())
            };
            // Its own one goes on in what it has.
            let ran = ran.filter(|_| bot.is_none() && session.session_file != resume);
            let agent = agent.or(ran.unwrap_or(session.agent));
            let old = session.process.clone();
            state.cancel_change(id);
            let mut attached = Vec::new();
            for client in &mut state.clients {
                client.attached.retain(|attachment| {
                    if attachment.session != id {
                        return true;
                    }
                    if let Some(forwarding) = &attachment.forwarding {
                        forwarding.gate.close();
                    }
                    attached.push(client.connection.clone());
                    false
                });
            }
            (old, launch, agent, bot, resume, attached)
        };
        // The conversation file is written by one agent at a time.
        engines::stop_and_wait(old);
        let spawned = match bot {
            Some((spec, bot_id)) => self
                .spawn_bot(&spec, &bot_id, resume.as_deref(), FILE_DEADLINE)
                .map(|(process, incoming, _)| (process, incoming)),
            None => self.spawn_agent(&cwd, launch.as_ref(), agent, resume.as_deref(), None),
        };
        let mut state = self.state.lock().unwrap();
        let ending = state.ending;
        let Some(session) = state.session(id).filter(|_| !ending) else {
            // Closed meanwhile, or the server stops.
            if let Ok((process, _)) = spawned {
                process.shutdown(STOP_GRACE);
            }
            return Err(NO_SESSION.into());
        };
        session.closing = false;
        session.questions.clear();
        session.running = false;
        session.background.clear();
        session.cancels.clear();
        session.commands.clear();
        session.told = Told::default();
        session.restored = false;
        session.stderr_tail = StderrTail::new();
        session.exit_code = None;
        session.goes_to(cwd);
        session.launch = launch;
        session.agent = agent;
        if session.leaves(resume.as_deref()) {
            session.starts_anew();
        }
        session.left = false;
        session.unasked = false;
        session.notice = None;
        // One that can't be told what the user allows doesn't start.
        let spawned = spawned.and_then(|(process, incoming)| {
            let told = self.told_as_it_wakes(session);
            let told = told.inspect_err(|_| process.shutdown(STOP_GRACE))?;
            Ok((process, incoming, told))
        });
        let generation = session.generation;
        let mut trial = None;
        let started = match spawned {
            Ok((process, incoming, told)) => {
                session.work = Work::track(&process);
                trial = Some(Trial::new(generation, &process, told.mode));
                tell(id, &process, told.commands);
                session.process = Some(process);
                session.ended = None;
                session.interrupted &= resume
                    .as_deref()
                    .is_some_and(|file| same_file(session.session_file.as_deref(), file));
                session.session_file = resume;
                session.since = now_ms();
                session.awake_since = Instant::now();
                session.last_activity = None;
                session.asleep_since = None;
                Some(incoming)
            }
            Err(why) => {
                session.ended = Some(format!("could not start the agent again: {why}"));
                None
            }
        };
        let ended = session.ended.clone();
        if let Some(trial) = &trial {
            self.wait_for_the_mode(&mut state, id, trial);
        }
        let mut told = wire::detached(id, "the session's agent restarted");
        if let Some(why) = &ended {
            told["error"] = json!(why);
        }
        state.refresh(id);
        state.persist(&self.saved_path());
        state.announce();
        for connection in attached {
            let _ = connection.send(&told);
        }
        drop(state);
        eprintln!("session {id}: restarted");
        if let Some(incoming) = started {
            if let Err(why) = self.follow_later(id, generation, incoming) {
                // Nobody would read it.
                self.sleeps_again(id, generation, &why);
                return Err(why);
            }
            self.remember_file_later(id);
        }
        if let Some(trial) = trial {
            self.watch(id, trial);
        }
        Ok(())
    }

    /// Read session `id`'s agent stream until it exits: its dialogs, its
    /// stderr to the log, and its end.
    fn follow(
        self: &Arc<Self>,
        id: &str,
        generation: u64,
        incoming: &async_channel::Receiver<Incoming>,
    ) {
        let mut exit = None;
        while let Ok(item) = incoming.recv_blocking() {
            match item {
                Incoming::Ui(request) => {
                    let mut state = self.state.lock().unwrap();
                    let ending = state.ending;
                    if let Some(session) = state.live(id, generation) {
                        session.sync_work();
                        if std::mem::take(&mut session.unasked) {
                            self.remember_file_later(id);
                        }
                        if !request.method.is_dialog() {
                            let allows =
                                session.note_permissions(&request) | session.note_profile(&request);
                            let told = session.told.changed();
                            let unfinished = session.unfinished();
                            let run = note_run_agents(&mut session.background, &request);
                            let ended = note_agents_ended(&mut session.background, &request);
                            let jobs = (session.agent.is_some())
                                .then(|| note_jobs(&mut session.background, &request))
                                .flatten();
                            let cut = [run, ended, jobs].contains(&Some(true));
                            session.interrupted |= ending && cut;
                            if session.unfinished() != unfinished {
                                state.persist(&self.saved_path());
                            }
                            if ended.is_some() || told || run.is_some() || jobs.is_some() {
                                state.touched(id);
                            }
                            if allows {
                                state.persist(&self.saved_path());
                            }
                            drop(state);
                            self.hear_answer(id, generation, &request);
                            continue;
                        }
                        if session.answers_itself(&request) {
                            continue;
                        }
                        if let Some(timeout) = request.timeout {
                            self.expire_later(id, request.id.clone(), timeout);
                        }
                        session.questions.push((request, now_ms()));
                        state.touched(id);
                    }
                }
                Incoming::Event(event) => {
                    let mut state = self.state.lock().unwrap();
                    let ending = state.ending;
                    let mut retitled = false;
                    if let Some(session) = state.live(id, generation) {
                        session.sync_work();
                        session.note_command(&event);
                        let told = session.told.changed();
                        let unfinished = session.unfinished();
                        match event["type"].as_str() {
                            Some("agent_start") => {
                                session.running = true;
                                session.notice = None;
                                // It runs again: no longer just restored.
                                // The list goes out below, as it starts
                                // working.
                                session.restored = false;
                                session.interrupted = false;
                            }
                            Some("tool_execution_start" | "tool_execution_end")
                                if note_cancel(
                                    &mut session.background,
                                    &mut session.cancels,
                                    &event,
                                ) => {}
                            // A subagent or job it started, or one ending:
                            // its tool's result, then its notice.
                            Some("tool_execution_end")
                                if note_background(
                                    &mut session.background,
                                    &event["result"]["details"],
                                ) =>
                            {
                                session.interrupted |=
                                    ending && background_cut(&event["result"]["details"]);
                            }
                            Some("message_end")
                                if event["message"]["role"] == "custom"
                                    && note_background(
                                        &mut session.background,
                                        &event["message"]["details"],
                                    ) =>
                            {
                                session.interrupted |=
                                    ending && background_cut(&event["message"]["details"]);
                            }
                            Some("agent_settled") => {
                                session.running = false;
                                // One its agent's exit cut is aborted.
                                session.interrupted |= ending && event["aborted"] == true;
                                // An aborted run ends its dialogs, as the
                                // taps take it (`PiProcess::tap`).
                                if event["aborted"] == true {
                                    session.questions.clear();
                                }
                                // A run may have started its conversation
                                // file, or another one (`/new`, `/resume`).
                                self.remember_file_later(id);
                            }
                            // The agent has no use for that answer any more.
                            Some("extension_ui_response") => {
                                let still = |q: &UiRequest| event["id"] != q.id.as_str();
                                session.questions.retain(|(q, _)| still(q));
                            }
                            Some("session_info_changed") => {
                                retitled = event["name"]
                                    .as_str()
                                    .is_some_and(|name| session.rename(name));
                            }
                            // Until it is named, the first prompt says what
                            // it is about.
                            Some("message_end")
                                if event["message"]["role"] == "user"
                                    && !session.named
                                    && session.title == folder_title(&session.cwd) =>
                            {
                                if let Some(title) = prompt_title(&event["message"]["content"]) {
                                    session.title = title;
                                    retitled = true;
                                }
                            }
                            _ if told => {}
                            _ => continue,
                        }
                        // Saved as it starts and ends its work, so a server
                        // that is killed says what it cut when it is back.
                        if retitled || session.unfinished() != unfinished {
                            state.persist(&self.saved_path());
                        }
                        if retitled {
                            state.announce();
                            crate::intercom::settle(self);
                        }
                        state.touched(id);
                    }
                }
                Incoming::Stderr(line) => {
                    eprintln!("session {id}: {line}");
                    let mut state = self.state.lock().unwrap();
                    if let Some(session) = state.live(id, generation) {
                        session.stderr_tail.push(&line);
                    }
                }
                Incoming::Exited(code) => {
                    eprintln!("session {id}: agent exited ({code:?})");
                    exit = Some(code);
                    // The stderr reader may still hand over lines the agent
                    // wrote before it exited; take them until it closes,
                    // briefly in case something it left holds stderr open.
                    let deadline = Instant::now() + Duration::from_millis(50);
                    drain_stderr(
                        incoming,
                        deadline,
                        || std::thread::sleep(Duration::from_millis(1)),
                        |line| {
                            eprintln!("session {id}: {line}");
                            let mut state = self.state.lock().unwrap();
                            if let Some(session) = state.live(id, generation) {
                                session.stderr_tail.push(&line);
                            }
                        },
                    );
                    break;
                }
            }
        }
        let mut state = self.state.lock().unwrap();
        let stopping = state.stopping;
        // Gone already when the server stops.
        let Some(session) = state.live(id, generation) else {
            return;
        };
        let code = exit.flatten();
        // One just started in place of another: that one comes back.
        if !session.closing
            && !stopping
            && let Some(change) = session.change.as_mut().filter(|c| c.is_trying())
        {
            change.died = true;
            session.exit_code = code;
            return;
        }
        match ended_by(exit, session.closing || stopping) {
            // It comes back with the server, as it was: `stop` saves it.
            None if stopping && !session.closing => {
                session.ended = Some(wire::SERVER_STOPPED.into());
                return;
            }
            None => {
                state.sessions.retain(|session| session.id != id);
                state.persist(&self.saved_path());
            }
            Some(why) => {
                session.ended = Some(why);
                session.exit_code = code;
                session.work = Work::default();
                session.running = false;
                session.background.clear();
                session.cancels.clear();
                session.questions.clear();
                session.told = Told::default();
                state.refresh(id);
                state.persist(&self.saved_path());
            }
        }
        state.announce();
        drop(state);
        self.drop_uploads(id);
    }

    /// Client `number` stops following `session`, which runs on.
    fn detach(&self, number: u64, session: &str) -> Result<Option<Value>, String> {
        let mut state = self.state.lock().unwrap();
        let client = state.client(number).ok_or(NOT_ATTACHED)?;
        // Its tab was only on it, awake or asleep: nothing was sent that
        // must end.
        let held = client.held.remove(session);
        let Some(at) = client
            .attached
            .iter()
            .position(|attachment| attachment.session == session)
        else {
            return if held {
                Ok(None)
            } else {
                Err(NOT_ATTACHED.into())
            };
        };
        client.attached.remove(at);
        Ok(Some(wire::detached(session, "the client detached")))
    }

    /// Stop session `id`'s agent once `after` passes, unless its close was
    /// undone meanwhile (an attach, a restart), replaced, or overtaken by a
    /// close without undo. Undone or replaced, the close's sender is
    /// dropped, which wakes this timer to end at once.
    fn close_later(self: &Arc<Self>, id: &str, cancelled: mpsc::Receiver<()>, after: Duration) {
        let server = Arc::downgrade(self);
        let id = id.to_string();
        std::thread::spawn(move || {
            if !matches!(
                cancelled.recv_timeout(after),
                Err(mpsc::RecvTimeoutError::Timeout)
            ) {
                return;
            }
            let Some(server) = server.upgrade() else {
                return;
            };
            let mut state = server.state.lock().unwrap();
            // Still its close: undone or replaced since, the sender is gone.
            let current = matches!(cancelled.try_recv(), Err(mpsc::TryRecvError::Empty));
            let pending = state.session(&id).filter(|s| current && !s.closing);
            let Some((asleep, process)) = pending.map(|session| {
                // An agent that stopped on its own, or none at all because
                // it hibernated, leaves nothing for the close to stop.
                if session.ended.is_some() || session.process.is_none() {
                    return (true, None);
                }
                session.closing = true;
                (false, session.process.clone())
            }) else {
                return;
            };
            eprintln!("session {id}: closed");
            drop(state);
            if asleep {
                server.unlist(&id);
            } else if let Some(process) = process {
                process.shutdown(STOP_GRACE);
            }
        });
    }

    /// Resolve the dialog `question` of session `id` as unanswered once its
    /// `timeout` (ms) passes, as the agent itself does then.
    fn expire_later(self: &Arc<Self>, id: &str, question: String, timeout: u64) {
        let server = Arc::downgrade(self);
        let id = id.to_string();
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(timeout));
            let Some(server) = server.upgrade() else {
                return;
            };
            let mut state = server.state.lock().unwrap();
            if let Some(session) = state.session(&id) {
                let open = session.questions.len();
                session.questions.retain(|(q, _)| q.id != question);
                if session.questions.len() < open {
                    if let Some(process) = &session.process {
                        process.expire_ui(&question);
                    }
                    state.touched(&id);
                }
            }
        });
    }

    /// Attach client `number` to `session`: a tap on its agent, and the
    /// requests whose answers make the snapshot, before any record goes. A
    /// hibernated session starts its agent again first.
    fn attach(
        self: &Arc<Self>,
        number: u64,
        session: String,
        history_paging: bool,
    ) -> Result<(), Refusal> {
        // One that was only being tried ended: another one is about to start.
        while !self.attach_now(number, &session, history_paging)? {
            std::thread::sleep(WAIT_STEP);
        }
        Ok(())
    }

    /// The same, or false while there is no agent to attach to.
    fn attach_now(
        self: &Arc<Self>,
        number: u64,
        session: &str,
        history_paging: bool,
    ) -> Result<bool, Refusal> {
        // Its wake lock, held while its agent starts and this attachment is
        // made: a hibernate never slips between the two.
        let gate = self.wake_gate(session)?;
        let _attaching = gate.lock().unwrap();
        self.wake_locked(number, session, None)?;
        let mut state = self.state.lock().unwrap();
        let change = state.session(session).and_then(|s| s.change.as_ref());
        let trying = change.is_some_and(Change::is_trying);
        let via = state.client(number).map(|client| client.via);
        if let Some(refusal) = state.stopped_refusal(via, session) {
            return Err(refusal);
        }
        let (process, agent) = match state.session(session) {
            None => return Err(NO_SESSION.into()),
            Some(found) => (
                found.process.clone().ok_or("that session hibernated")?,
                found.agent,
            ),
        };
        if trying && process.ended() {
            return Ok(false);
        }
        let client = state.client(number).ok_or(NOT_ATTACHED)?;
        if client.attached.iter().any(|a| a.session == session) {
            return Err("this client is already attached to that session".into());
        }
        let (sink, records) = async_channel::bounded(BACKLOG);
        process.tap(sink);
        let asked = (|| {
            let messages = process.relay(json!({"type": "get_messages"}))?;
            anyhow::Ok((messages, process.relay(json!({"type": "get_state"}))?))
        })();
        let (messages, state_id) = match asked {
            Ok(asked) => asked,
            Err(_) if trying => return Ok(false),
            Err(err) => return Err(format!("{err:#}").into()),
        };
        let serial = self.next();
        let pending = Pending::default();
        let paging = history_paging.then(crate::history::History::default);
        let gate = Gate::default();
        let records = Arc::new(records);
        let forwarder = Forwarder {
            session: session.to_string(),
            tag: serial,
            connection: client.connection.clone(),
            records: records.clone(),
            pending: pending.clone(),
            paging: paging.clone(),
            gate: gate.clone(),
            process: Arc::downgrade(&process),
            agent,
            quiet: Cell::new(false),
            server: Arc::downgrade(self),
        };
        client.attached.push(Attachment {
            session: session.to_string(),
            number: serial,
            pending,
            paging,
            forwarding: Some(Forwarding { gate, records }),
        });
        // Attached again: a close waiting to stop it is undone.
        if let Some(found) = state.session(session)
            && found.closed.take().is_some()
        {
            eprintln!("session {session}: close undone");
            state.persist(&self.saved_path());
            state.announce();
        }
        drop(state);
        let server = self.clone();
        std::thread::Builder::new()
            .name("forward".into())
            .spawn(move || {
                let gate = forwarder.gate.clone();
                let end = forwarder.run(&messages, &state_id, serial);
                server.ended(number, serial, &gate, end);
            })
            .map(|_| true)
            .map_err(|err| Refusal::from(err.to_string()))
    }

    /// Attachment `serial` of client `number` stopped forwarding: a client
    /// that fell behind is dropped, one whose agent stopped is told, and one
    /// whose agent hibernated stays attached, waiting for a wake.
    fn ended(&self, number: u64, serial: u64, gate: &Gate, end: End) {
        // A stopped forwarder can wake before the follower has recorded the
        // agent's exit code and tail: give it a moment so the message carries
        // them.
        if matches!(end, End::Stopped) {
            let until = Instant::now() + FILE_DEADLINE;
            while Instant::now() < until {
                {
                    let mut state = self.state.lock().unwrap();
                    let Some(id) = state.follows(number, serial, gate) else {
                        break;
                    };
                    let session = state.session(&id);
                    if session.is_none_or(|session| session.ended.is_some()) {
                        break;
                    }
                }
                std::thread::sleep(Duration::from_millis(5));
            }
        }
        let mut state = self.state.lock().unwrap();
        let Some(client) = state.client(number) else {
            return;
        };
        let Some(at) = client.attached.iter().position(|a| a.number == serial) else {
            return;
        };
        // Parked by a hibernate: it keeps following, and a wake starts its
        // forwarder again.
        if matches!(end, End::Parked) {
            return;
        }
        // Its agent was replaced, or is about to be: the one that takes its
        // place has a forwarder of its own.
        if !matches!(end, End::Behind) && state.follows(number, serial, gate).is_none() {
            return;
        }
        let Some(client) = state.client(number) else {
            return;
        };
        let attachment = client.attached.remove(at);
        let via = client.via;
        let connection = client.connection.clone();
        match end {
            End::Stopped => {
                // No agent has to say these.
                for (_, request) in attachment.pending.lock().unwrap().drain() {
                    if let Some(record) = request.answer {
                        let answer = wire::response(&attachment.session, &request.id, record);
                        let _ = connection.send(&answer);
                    }
                }
                let (code, stderr) = state
                    .session(&attachment.session)
                    .map(|session| session_stop_details(Some(via), session))
                    .unwrap_or((None, Vec::new()));
                let _ = connection.send(&wire::detached_with_details(
                    &attachment.session,
                    "the session's agent stopped",
                    code,
                    &stderr,
                ));
            }
            End::Behind => state.clients.retain(|client| client.number != number),
            End::Detached | End::Parked => {}
        }
    }
}

/// `cwd` as typed, `~` expanded, if it is a folder.
pub(super) fn folder(cwd: &str) -> Result<PathBuf, String> {
    wire::resolve_folder(cwd, paths::home().as_deref())
}

/// A bot starts as `open` starts an agent with no launch of its own: the
/// account's `gentle-shell`, with its home and sign-ins. Its callers may hold
/// server-wide locks: they call [`retry_failed_login_path`] before those.
fn bot_backend(cwd: &Path) -> Result<LaunchSpec, String> {
    pi_rpc::resolve_backend(cwd).map_err(|err| format!("{err:#}"))
}

/// [`bot_session_file`] in the account's sessions folder or, for a saved
/// conversation, in `legacy`.
fn bot_conversation(legacy: Option<&Path>, file: &str, existing: bool) -> bool {
    let sessions = pi_rpc::resolve_homes().agent.join("sessions");
    bot_session_file(&sessions, file, existing)
        || legacy.is_some_and(|root| bot_session_file(root, file, existing))
}

/// `file` is inside the `sessions` folder. The launcher may report a
/// not-yet-written file for a fresh conversation. No fallback to another
/// folder or a fresh conversation on resume.
fn bot_session_file(sessions: &Path, file: &str, existing: bool) -> bool {
    let mut path = sessions.to_path_buf();
    let Ok(relative) = Path::new(file).strip_prefix(&path) else {
        return false;
    };
    if relative.as_os_str().is_empty()
        || !relative
            .components()
            .all(|part| matches!(part, Component::Normal(_)))
    {
        return false;
    }
    let mut parts = relative.components().peekable();
    while let Some(part) = parts.next() {
        path.push(part.as_os_str());
        let last = parts.peek().is_none();
        match std::fs::symlink_metadata(&path) {
            Ok(m) if if last { m.is_file() } else { m.is_dir() } => (),
            Err(error) if !existing && error.kind() == std::io::ErrorKind::NotFound => return true,
            _ => return false,
        }
    }
    true
}

/// What `browse` answers for `path` (empty is the home).
fn browse(path: &str) -> Result<(String, Vec<wire::FolderEntry>), String> {
    wire::read_folder(path, paths::home().as_deref())
}

/// Whether `file` is the conversation `known`, however each is spelled: an
/// agent may name it by the real path of a folder opened through a link
/// (macOS's `/tmp` is one).
fn same_file(known: Option<&str>, file: &str) -> bool {
    let real = |path: &str| dunce::canonicalize(path).ok();
    known.is_some_and(|known| known == file || real(known).is_some_and(|k| real(file) == Some(k)))
}

/// Why an agent that stopped failed, or `None` when its end is no failure:
/// a client closed it, the server is stopping, or it exited with 0.
fn ended_by(exit: Option<Option<i32>>, asked: bool) -> Option<String> {
    match exit {
        _ if asked => None,
        Some(Some(0)) => None,
        Some(Some(code)) => Some(format!("the agent exited with code {code}")),
        Some(None) => Some("the agent was stopped by a signal".into()),
        None => Some("the agent's output ended".into()),
    }
}
/// Answer `session`'s open question `id`, when `answer` fits it. Whether that
/// allows something for the session.
fn answer_question(session: &mut Session, id: &str, answer: UiAnswer) -> Result<bool, String> {
    let index = answer_fits(session, id, &answer)?;
    let process = session.process.clone().ok_or("that session hibernated")?;
    let (question, _) = session.questions.remove(index);
    let allows = session.note_allowed(&question, &answer);
    process
        .respond_ui(id, answer)
        .map_err(|err| format!("{err:#}"))?;
    Ok(allows)
}

/// Where `session`'s open question `id` is, when `answer` fits it, so an
/// answer the server will refuse is refused before anything wakes for it.
fn answer_fits(session: &Session, id: &str, answer: &UiAnswer) -> Result<usize, String> {
    let index = session
        .questions
        .iter()
        .position(|(question, _)| question.id == id)
        .ok_or("that question was already answered, or it expired")?;
    if !session.questions[index].0.method.accepts(answer) {
        return Err("that answer does not fit the question".into());
    }
    Ok(index)
}

/// Moves one session's records to one client, on a thread of its own.
struct Forwarder {
    session: String,
    /// The attachment's number: its Desktop requests' tag.
    tag: u64,
    connection: Arc<Connection>,
    records: Arc<async_channel::Receiver<Value>>,
    pending: Pending,
    paging: Option<crate::history::History>,
    gate: Gate,
    process: Weak<PiProcess>,
    /// Which one that is.
    agent: Option<Agent>,
    /// It takes the place of another one and hasn't answered anything yet:
    /// its client isn't told that it starts.
    quiet: Cell<bool>,
    server: Weak<Server>,
}

impl Forwarder {
    /// Send the snapshot, then every record, until the client falls behind
    /// or the agent stops. `messages` and `state` are the ids of the
    /// `get_messages` and `get_state` requests sent after the tap began. `refresh`
    /// is the history refresh serial its snapshot pages with: the attachment's
    /// on attach, a fresh one on a wake, which a stale refresh never beats.
    fn run(self, messages: &str, state: &str, refresh: u64) -> End {
        if let Err(end) = self.join(messages, state, refresh) {
            return end;
        }
        loop {
            let sent = match self.next() {
                Ok(record) if self.is_of_the_start(&record) => continue,
                Ok(record) => self.forward(record),
                Err(end) => Err(end),
            };
            if let Err(end) = sent {
                return end;
            }
        }
    }

    /// Whether `record`, the next one, is a notice of one that takes the place
    /// of another, as it starts. That something failed is shown.
    fn is_of_the_start(&self, record: &Value) -> bool {
        if record["type"] == "response" {
            self.quiet.set(false);
        }
        self.quiet.get() && record["method"] == "notify" && record["notifyType"] != "error"
    }

    /// Records before the `get_messages` answer are in it, except the
    /// questions, which go in the snapshot, and, on a wake, the other UI
    /// requests, which follow it; those after it wait until the `get_state`
    /// answer completes the snapshot, then follow it. A wake that ends with
    /// no snapshot forwards them all instead.
    fn join(&self, messages: &str, state: &str, refresh: u64) -> Result<(), End> {
        let mut questions: Vec<Value> = Vec::new();
        let mut conversation = None;
        // On a wake, all it said before the `get_messages` answer, in order:
        // the wait's deadline bounds it.
        let mut early: Vec<Value> = Vec::new();
        let mut held = Vec::new();
        // A wake pages with a serial drawn after the attachment's. Its client
        // already shows a conversation and waits on the request that woke
        // the agent: an agent that never answers the reads is waited on as
        // long as for its conversation file, not until the backlog fills.
        // The wait counts from its first record: until then it is starting,
        // and nothing is held back.
        let woke = refresh != self.tag;
        let mut deadline = None;
        loop {
            let mut record = match deadline {
                None => {
                    let record = self.next()?;
                    deadline = woke.then(|| Instant::now() + FILE_DEADLINE);
                    record
                }
                Some(deadline) => match self.next_until(deadline)? {
                    Some(record) => record,
                    None => return self.follow_unread(early, held, "unanswered"),
                },
            };
            if self.is_of_the_start(&record) {
                continue;
            }
            if conversation.is_none() {
                if is_question(&record) {
                    questions.push(record.clone());
                } else if record["type"] == "extension_ui_response" {
                    questions.retain(|question| question["id"] != record["id"]);
                }
            }
            let answers = |id: &str| record["type"] == "response" && record["id"] == id;
            match &conversation {
                None if answers(messages) => {
                    // A failed answer, or one with no conversation, is none.
                    conversation = Some(
                        (record["success"] == true)
                            .then(|| record.pointer_mut("/data/messages"))
                            .flatten()
                            .filter(|messages| messages.is_array())
                            .map(Value::take),
                    );
                }
                None if woke => early.push(record),
                None if record["type"] != "response" => {}
                Some(_) if answers(state) => {
                    let read = record["success"] == true && record["data"].is_object();
                    let conversation = conversation.take().flatten();
                    if woke && (conversation.is_none() || !read) {
                        let why = if conversation.is_none() {
                            "get_messages failed"
                        } else {
                            "get_state failed"
                        };
                        return self.follow_unread(early, held, why);
                    }
                    let mut conversation = conversation.unwrap_or_default();
                    self.keep_large_images(&mut conversation);
                    let mut snapshot = wire::snapshot(
                        &self.session,
                        conversation,
                        record["data"].clone(),
                        questions,
                    );
                    if self.interrupted(&snapshot["state"]) {
                        snapshot["interrupted"] = json!(true);
                    }
                    if let Some(history) = &self.paging {
                        let file = snapshot["state"]["sessionFile"]
                            .as_str()
                            .map(str::to_string);
                        match history.refresh(refresh, file.as_deref(), &mut snapshot) {
                            Ok(true) => self.learn_file(file.as_deref().unwrap_or_default()),
                            Ok(false) => {}
                            // Keep the bounded fallback usable, but distinguish a storage
                            // failure from a complete, unpaged conversation.
                            Err(_) => snapshot["historyError"] = json!("paging_unavailable"),
                        }
                        self.send(snapshot, true)?;
                    } else {
                        self.deliver(&self.with_earlier(snapshot))?;
                    }
                    if let Some(notice) = self.notice() {
                        self.forward(notice)?;
                    }
                    // A woken agent starts with none.
                    if !woke && let Some(widget) = self.run_agents() {
                        self.forward(widget)?;
                    }
                    // The snapshot has the questions, but not the statuses,
                    // widgets, titles and notices.
                    early.retain(|record| match record["type"].as_str() {
                        Some("response") => true,
                        Some("extension_ui_request") => !is_question(record),
                        _ => false,
                    });
                    for record in early.into_iter().chain(held) {
                        self.forward(record)?;
                    }
                    return Ok(());
                }
                _ if held.len() == BACKLOG => return Err(End::Behind),
                _ => held.push(record),
            }
        }
    }

    /// The last widget with the agents of `run_agent`.
    fn run_agents(&self) -> Option<Value> {
        let server = self.server.upgrade()?;
        let mut state = server.state.lock().unwrap();
        let session = state.session(&self.session)?;
        session.sync_work();
        session.work.run_agents.clone()
    }

    /// A woken agent could not be read for a snapshot (`why`): no made-up
    /// snapshot replaces the conversation the client shows. It is told another
    /// agent answers now, which a snapshot says on its own, and follows that
    /// agent from its start: all it said before the `get_messages` answer
    /// (`early`) and after it (`held`), in order, so the request that woke it
    /// is answered once and never sent again. A read's late answer matches no
    /// request of the client's and is not sent.
    fn follow_unread(&self, early: Vec<Value>, held: Vec<Value>, why: &str) -> Result<(), End> {
        eprintln!("session {}: no snapshot for a wake: {why}", self.session);
        self.deliver(&wire::agent_replaced(&self.session))?;
        for record in early.into_iter().chain(held) {
            self.forward(record)?;
        }
        Ok(())
    }

    /// [`Self::next`], or none by `deadline`.
    fn next_until(&self, deadline: Instant) -> Result<Option<Value>, End> {
        loop {
            if self.gate.parked() {
                return Err(End::Parked);
            }
            match self.records.try_recv() {
                Ok(record) => return Ok(Some(record)),
                Err(async_channel::TryRecvError::Empty) if Instant::now() < deadline => {
                    std::thread::sleep(WAIT_STEP);
                }
                Err(async_channel::TryRecvError::Empty) => return Ok(None),
                // Says why, as a closed tap does.
                Err(async_channel::TryRecvError::Closed) => return self.next().map(Some),
            }
        }
    }

    /// `snapshot` as it is sent, with where to read what came before its
    /// messages (`historyBefore`): what a compaction summarized, or what the
    /// line limit left out.
    fn with_earlier(&self, mut snapshot: Value) -> Value {
        let compacted = snapshot["messages"]
            .as_array()
            .is_some_and(|messages| crate::earlier::compacted(messages));
        // Its room is kept, so adding it never leaves out one more message.
        snapshot["historyBefore"] = json!(" ".repeat(crate::earlier::CURSOR_LIMIT));
        let mut snapshot = wire::bounded_session_message(snapshot, true);
        let Some(fields) = snapshot.as_object_mut() else {
            return snapshot;
        };
        fields.remove("historyBefore");
        let file = snapshot["state"]["sessionFile"].as_str();
        if (compacted || snapshot["omittedMessages"].is_number())
            && let (Some(file), Some(messages)) = (file, snapshot["messages"].as_array())
            && let Some(before) = crate::earlier::cursor(file, messages)
        {
            self.learn_file(file);
            snapshot["historyBefore"] = json!(before);
        }
        snapshot
    }

    /// Whether a server's stop cut the last turn of what a snapshot with
    /// `state` shows: not one that runs again already, nor another
    /// conversation the server hasn't heard of yet.
    fn interrupted(&self, state: &Value) -> bool {
        let file = state["sessionFile"].as_str();
        if state["isStreaming"] == true {
            return false;
        }
        self.server.upgrade().is_some_and(|server| {
            let mut state = server.state.lock().unwrap();
            state.session(&self.session).is_some_and(|session| {
                let known = session.session_file.as_deref();
                session.interrupted
                    && (known.is_none() || file.is_none_or(|file| same_file(known, file)))
            })
        })
    }

    /// Earlier pages, or their images, are read from the file the server
    /// knows. It may not have heard of `file`, a snapshot's, yet (a `/resume`
    /// just now): the agent says which it has, never the snapshot, already old.
    fn learn_file(&self, file: &str) {
        if let Some(server) = self.server.upgrade()
            && !server.knows_file(&self.session, file)
        {
            server.remember_file(&self.session);
        }
    }

    /// The next record, or why there is none: a tap closed while its agent
    /// runs was full, one whose session hibernated parks this forwarder, and
    /// one whose agent ended stops it.
    fn next(&self) -> Result<Value, End> {
        if self.gate.parked() {
            return Err(End::Parked);
        }
        if self.records.is_closed() && !self.stopped() {
            return Err(End::Behind);
        }
        self.records.recv_blocking().map_err(|_| {
            if self.gate.parked() {
                End::Parked
            } else if self.stopped() {
                End::Stopped
            } else {
                End::Behind
            }
        })
    }

    fn stopped(&self) -> bool {
        self.process.upgrade().is_none_or(|process| process.ended())
    }

    /// Take the large images out of `messages`, a history about to be sent,
    /// keeping them with the session for `get_image`.
    fn keep_large_images(&self, messages: &mut Value) {
        let images = Images::detach(messages);
        let Some(server) = self.server.upgrade() else {
            return;
        };
        let mut state = server.state.lock().unwrap();
        // Only for the agent it still runs: one put to sleep meanwhile
        // keeps none (a fetch reads them from its file).
        if let Some(session) = state.session(&self.session)
            && let Some(running) = &session.process
            && self
                .process
                .upgrade()
                .is_some_and(|ours| Arc::ptr_eq(&ours, running))
        {
            session.images.absorb(images);
        }
    }

    /// Send `record` as the relay message it makes: a response to one of
    /// this client's requests with its id back, an answer as `resolved`,
    /// anything else as an event. Other clients' responses are not sent.
    fn forward(&self, mut record: Value) -> Result<(), End> {
        let mut history = false;
        let message = match record["type"].as_str() {
            Some("response") => {
                let ours = record["id"].as_str().unwrap_or_default();
                let Some(server) = self.server.upgrade() else {
                    return Err(End::Stopped);
                };
                let mut state = server.state.lock().unwrap();
                let Some(request) = self.pending.lock().unwrap().remove(ours) else {
                    return Ok(());
                };
                if let Some(answer) = request.answer {
                    record = answer;
                }
                let file = state
                    .session(&self.session)
                    .filter(|_| request.history.is_some())
                    .and_then(|session| session.session_file.clone());
                if let Some(session) = state.session(&self.session)
                    && let (Some(current), Some(ours)) = (&session.process, self.process.upgrade())
                    && Arc::ptr_eq(current, &ours)
                {
                    session.sync_work();
                    let refused = record["command"] == "set_model" && record["success"] == false;
                    let before = session.unfulfilled().filter(|_| refused);
                    let left = std::mem::take(&mut session.unasked);
                    if session.told.changed() {
                        state.touched(&self.session);
                    }
                    if left {
                        server.remember_file_later(&self.session);
                    }
                    if let Some(Chosen { order, model, .. }) = before {
                        drop(state);
                        server.go_on_with_model(&self.session, model, order, None);
                        state = server.state.lock().unwrap();
                    }
                }
                drop(state);
                if record["command"] == "get_available_models" {
                    server.add_models(&self.session, &mut record);
                }
                if let Some(serial) = request.history
                    && record["success"] == true
                {
                    history = true;
                    if let Some(messages) = record.pointer_mut("/data/messages") {
                        self.keep_large_images(messages);
                    }
                    if let Some(paging) = &self.paging
                        && let Err(error) =
                            paging.refresh(serial, file.as_deref(), &mut record["data"])
                    {
                        record = json!({"type":"response","command":"get_messages","success":false,"error":error});
                        history = false;
                    }
                }
                wire::response(&self.session, &request.id, record)
            }
            Some("extension_ui_response") => {
                wire::resolved(&self.session, record["id"].as_str().unwrap_or_default())
            }
            // A Desktop answer, or an Agent UI event's outcome, reaches only
            // the attachment that asked.
            Some("extension_ui_request") => match wire::desktop_record(record, self.tag)
                .and_then(|record| wire::ui_outcome_record(record, self.tag))
            {
                Some(record) => {
                    let record = library::offered(self.agent, record);
                    wire::event(&self.session, self.says_what_goes_on(record))
                }
                None => return Ok(()),
            },
            _ => wire::event(&self.session, record),
        };
        self.send(message, history)
    }

    /// [`Self::deliver`] `message`, kept under the line limit.
    fn send(&self, message: Value, history: bool) -> Result<(), End> {
        self.deliver(&wire::bounded_session_message(message, history))
    }

    /// Send `message` once the client has caught up to [`WINDOW`], unless
    /// its backlog overflows, its connection closes, or its agent hibernated
    /// first.
    fn deliver(&self, message: &Value) -> Result<(), End> {
        while self.connection.unsent() > WINDOW {
            if self.gate.parked() {
                return Err(End::Parked);
            }
            if self.connection.incoming().is_closed()
                || (self.records.is_closed() && !self.stopped())
            {
                return Err(End::Behind);
            }
            std::thread::sleep(WAIT_STEP);
        }
        self.gate.send(&self.connection, message)
    }
}

/// Drain the stderr lines the reader still holds after the agent exited,
/// stopping when its channel closes or `deadline` passes, so a stream that
/// stays open never holds the exit past it.
fn drain_stderr(
    incoming: &async_channel::Receiver<Incoming>,
    deadline: Instant,
    mut wait: impl FnMut(),
    mut on_line: impl FnMut(String),
) {
    loop {
        match incoming.try_recv() {
            Ok(Incoming::Stderr(line)) => {
                on_line(line);
                if Instant::now() >= deadline {
                    break;
                }
            }
            Ok(_) => {
                if Instant::now() >= deadline {
                    break;
                }
            }
            // Queued items always come before `Closed`; only a drained,
            // sender-less channel ends the drain.
            Err(async_channel::TryRecvError::Closed) => break,
            Err(async_channel::TryRecvError::Empty) => {
                if Instant::now() >= deadline {
                    break;
                }
                wait();
            }
        }
    }
}

/// Whether `record` is a question the agent waits on: a dialog request.
fn is_question(record: &Value) -> bool {
    record["type"] == "extension_ui_request"
        && serde_json::from_value::<UiRequest>(record.clone())
            .is_ok_and(|request| request.method.is_dialog())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_prompt_of_files_alone_titles_its_session_by_their_names() {
        let title = |text: &str| prompt_title(&json!([{"type":"text","text":text}]));
        let files = "Attached files:\n- /up/1/a.pdf\n- C:\\up\\2\\b.txt";
        assert_eq!(title(files).as_deref(), Some("a.pdf, b.txt"));
        assert_eq!(title(&format!("Read\n\n{files}")).as_deref(), Some("Read"));
    }

    #[test]
    fn what_wakes_an_agent_does_not_title_its_session() {
        let title = |text: &str| prompt_title(&json!([{"type":"text","text":text}]));
        let wake = "[System-generated Gentle Agents notification, not written by the user] Subagent output was delivered to this session above. Review it and continue. [gentle-agents wake: e1b2cc48-d15c-4269-8928-e98c379242d6]";
        assert_eq!(title(wake), None);
        assert_eq!(
            title(&format!("Why {wake}?")).unwrap().get(..4),
            Some("Why ")
        );
    }

    #[test]
    fn stop_stderr_lines_go_only_to_clients_that_may_run_programs() {
        let mut tail = StderrTail::new();
        tail.push("first line");
        tail.push("second line");
        let lines = vec!["first line".to_string(), "second line".to_string()];
        // Any client that may run programs here gets the exit code and the
        // lines.
        for via in [Via::Local, Via::Paired, Via::Tailnet { owner: true }] {
            assert_eq!(
                stop_details(Some(via), &tail, Some(3)),
                (Some(3), lines.clone())
            );
        }
        // Everyone else gets only the exit code; an unknown client gets no
        // lines either (deny by default).
        for via in [Some(Via::Tailnet { owner: false }), None] {
            assert_eq!(stop_details(via, &tail, Some(3)), (Some(3), Vec::new()));
        }
        // An unknown exit code stays unknown, and no lines means none sent.
        assert_eq!(
            stop_details(Some(Via::Local), &StderrTail::new(), None),
            (None, Vec::new())
        );
    }

    /// What a bot may do is only the owner's to set.
    #[test]
    fn a_bots_allow_for_this_session_is_not_kept() {
        let server = stopped_agent_server("bot-allows", "work", &[], 1);
        let mut state = server.state.lock().unwrap();
        let session = state.session("work").unwrap();
        let start = json!({"type": "tool_execution_start", "toolCallId": "a",
            "toolName": "bash", "args": {"command": "git push"}});
        session.note_command(&start);
        let question: UiRequest = serde_json::from_value(json!({"id": "q", "method": "select",
            "title": "Allow guarded git push?\ngit push",
            "options": ["Allow once", "Allow for this session", "Deny"]}))
        .unwrap();
        let answer = UiAnswer::Value("Allow for this session".into());
        session.bot_id = Some("bot".into());
        assert!(!session.note_allowed(&question, &answer));
        assert_eq!(session.permissions, Permissions::default());
        session.bot_id = None;
        assert!(session.note_allowed(&question, &answer));
        drop(state);
        let _ = std::fs::remove_dir_all(&server.paths.dir);
    }

    /// An agent may name its conversation by the real path of a folder opened
    /// through a link: what was allowed there, and that a stop cut it, stay.
    /// They are not of another one.
    #[cfg(unix)]
    #[test]
    fn only_another_conversation_forgets_what_is_of_this_one() {
        let server = stopped_agent_server("same-file", "work", &[], 1);
        let dir = &server.paths.dir;
        std::fs::create_dir_all(dir.join("real")).unwrap();
        std::os::unix::fs::symlink(dir.join("real"), dir.join("link")).unwrap();
        let path = |name: &str| dir.join(name).to_string_lossy().into_owned();
        for file in ["real/one", "real/two"] {
            std::fs::write(dir.join(file), "").unwrap();
        }
        let mut state = server.state.lock().unwrap();
        let session = state.session("work").unwrap();
        session.session_file = Some(path("link/one"));
        session.permissions.mode = Some("yolo".into());
        session.interrupted = true;
        session.goes_on_in(path("real/one"));
        assert_eq!(session.permissions.mode.as_deref(), Some("yolo"));
        assert!(session.interrupted);
        session.goes_on_in(path("real/two"));
        assert_eq!(session.permissions, Permissions::default());
        assert!(!session.interrupted);
        drop(state);
        let _ = std::fs::remove_dir_all(&server.paths.dir);
    }

    /// A server whose session `id` holds a stopped agent that wrote `lines`
    /// and exited with `code`.
    fn stopped_agent_server(name: &str, id: &str, lines: &[String], code: i32) -> Arc<Server> {
        #[cfg(unix)]
        let server = test_server(name, None);
        #[cfg(not(unix))]
        let server = test_server(name);
        server.restore_hibernated(
            &Saved {
                id: id.into(),
                title: id.into(),
                cwd: String::new(),
                session_file: None,
                launch: None,
                agent: None,
                bot_id: None,
                hibernated: true,
                asleep_since: None,
                permissions: Permissions::default(),
                profile: None,
                interrupted: false,
            },
            PathBuf::new(),
            None,
        );
        let (send, incoming) = async_channel::unbounded();
        for line in lines {
            send.try_send(Incoming::Stderr(line.clone())).unwrap();
        }
        send.try_send(Incoming::Exited(Some(code))).unwrap();
        drop(send);
        server.follow(id, 0, &incoming);
        server
    }

    #[test]
    fn a_stopped_agents_stderr_reaches_only_clients_that_may_run_programs() {
        let lines = vec!["first line".to_string(), "second line".to_string()];
        let server = stopped_agent_server("stop-details-via", "work", &lines, 3);
        let reason = "that session's agent stopped: the agent exited with code 3";
        for (via, expected) in [
            (
                Via::Local,
                json!({
                    "type": "error",
                    "session": "work",
                    "message": reason,
                    "exitCode": 3,
                    "stderr": lines.clone(),
                }),
            ),
            (
                Via::Tailnet { owner: false },
                json!({
                    "type": "error",
                    "session": "work",
                    "message": reason,
                    "exitCode": 3,
                }),
            ),
        ] {
            let (client, _, task) = join(&server, via);
            client.send(&wire::attach("work")).unwrap();
            let reply = plain::first_message(&client, HELLO_DEADLINE).unwrap();
            assert_eq!(reply, expected, "{via:?}");
            if via == Via::Local {
                assert_eq!(reply["stderr"], json!(lines));
            } else {
                assert!(reply.get("stderr").is_none(), "{via:?}: {reply}");
            }
            drop(client);
            task.join().unwrap();
        }
        // A client whose via can no longer be resolved gets the code, no
        // lines.
        let refusal = server
            .state
            .lock()
            .unwrap()
            .stopped_refusal(None, "work")
            .unwrap();
        assert_eq!(refusal.reason, reason);
        assert_eq!(refusal.exit_code, Some(3));
        assert!(refusal.stderr.is_empty());
    }

    #[test]
    fn stopped_refusal_pairs_reason_and_details_from_one_snapshot() {
        let lines = vec!["first line".to_string(), "second line".to_string()];
        let server = stopped_agent_server("stop-refusal-snapshot", "work", &lines, 3);
        let mut state = server.state.lock().unwrap();

        // Owner: unchanged reason with its exit code and lines from this
        // snapshot.
        let owner = state.stopped_refusal(Some(Via::Local), "work").unwrap();
        assert_eq!(
            owner.reason,
            "that session's agent stopped: the agent exited with code 3"
        );
        assert_eq!(owner.exit_code, Some(3));
        assert_eq!(owner.stderr, lines);

        // Non-owner: same reason and code, no lines.
        let other = state
            .stopped_refusal(Some(Via::Tailnet { owner: false }), "work")
            .unwrap();
        assert_eq!(other.reason, owner.reason);
        assert_eq!(other.exit_code, Some(3));
        assert!(other.stderr.is_empty());

        // Unknown or not stopped: no refusal, hence no details.
        assert!(state.stopped_refusal(Some(Via::Local), "missing").is_none());

        // Restarted: ended cleared and tail/code reset, so the old reason is
        // never paired with the new run's details.
        {
            let session = state.session("work").unwrap();
            session.ended = None;
            session.stderr_tail = StderrTail::new();
            session.exit_code = None;
        }
        assert!(state.stopped_refusal(Some(Via::Local), "work").is_none());

        // A later stop with another code and lines pairs its own snapshot.
        {
            let session = state.session("work").unwrap();
            session.ended = Some("the agent exited with code 7".into());
            session.stderr_tail.push("new line");
            session.exit_code = Some(7);
        }
        let again = state.stopped_refusal(Some(Via::Local), "work").unwrap();
        assert_eq!(
            again.reason,
            "that session's agent stopped: the agent exited with code 7"
        );
        assert_eq!(again.exit_code, Some(7));
        assert_eq!(again.stderr, vec!["new line".to_string()]);
    }

    #[test]
    fn a_long_and_busy_stderr_tail_reaches_the_owner_bounded() {
        let lines: Vec<String> = (0..20)
            .map(|i| format!("{i:02}{}", "x".repeat(998)))
            .collect();
        let server = stopped_agent_server("stop-details-tail", "work", &lines, 3);
        let (client, _, task) = join(&server, Via::Local);
        client.send(&wire::attach("work")).unwrap();
        let reply = plain::first_message(&client, HELLO_DEADLINE).unwrap();
        let stderr = reply["stderr"].as_array().expect("owner sees stderr");
        assert!(!stderr.is_empty());
        assert!(stderr.len() <= 12, "{} lines", stderr.len());
        assert!(
            stderr.iter().all(|line| line
                .as_str()
                .is_some_and(|line| line.chars().count() <= 240)),
            "{stderr:?}"
        );
        drop(client);
        task.join().unwrap();
    }

    #[test]
    fn stopped_details_builders_leave_absent_fields_out() {
        let empty: &[String] = &[];
        let plain_detached = wire::detached("work", "the server stopped");
        let details = wire::detached_with_details("work", "the server stopped", None, empty);
        assert_eq!(details, plain_detached);
        assert_eq!(
            serde_json::to_vec(&details).unwrap(),
            serde_json::to_vec(&plain_detached).unwrap()
        );
        let attach = wire::attach("work");
        let reason = "that session's agent stopped: the agent exited with code 3";
        let plain_error = wire::error(&attach, reason);
        let details = wire::error_with_details(&attach, reason, None, empty);
        assert_eq!(details, plain_error);
        assert_eq!(
            serde_json::to_vec(&details).unwrap(),
            serde_json::to_vec(&plain_error).unwrap()
        );
    }

    #[test]
    fn git_owner_is_only_on_the_desktop_servers_child() {
        let mut env = vec![("EXISTING".into(), "kept".into())];
        let original = env.clone();
        Server::apply_agent_env(&mut env, None);
        assert_eq!(env, original);
        let mut launch = Launch::default();
        launch.env.push(("GENTLE_UI_MODE".into(), "auto".into()));
        Server::apply_agent_env(&mut env, Some(&launch));
        assert_eq!(&env[1..], &[("GENTLE_UI_MODE".into(), "auto".into())]);
        let mut env = original;
        launch
            .env
            .push(("GENTLE_SHELL_GPUI_INSTANCE".into(), "record".into()));
        Server::apply_agent_env(&mut env, Some(&launch));
        assert_eq!(
            env,
            vec![
                ("EXISTING".into(), "kept".into()),
                ("GENTLE_UI_MODE".into(), "auto".into()),
                ("GENTLE_SHELL_GPUI_INSTANCE".into(), "record".into()),
                ("GENTLE_SHELL_GPUI_GIT_OWNER".into(), "1".into()),
            ]
        );
        assert!(!wire::LAUNCH_ENV.contains(&"GENTLE_SHELL_GPUI_GIT_OWNER"));
    }

    #[test]
    fn a_session_works_while_a_subagent_or_job_it_started_runs() {
        let mut background = std::collections::BTreeSet::new();
        let agent = |status: &str| json!({"gentleAgents": {"taskId": "t1", "agent": "gentle-ai-worker", "status": status, "mode": "background"}});
        let job = |status: &str| json!({"gentleJobs": {"jobId": "job-1", "kind": "command", "status": status, "exitCode": null}});
        assert!(note_background(&mut background, &agent("running")));
        assert!(note_background(&mut background, &job("running")));
        assert!(
            !note_background(&mut background, &job("running")),
            "no change"
        );
        assert_eq!(background.len(), 2);
        assert!(note_background(&mut background, &agent("completed")));
        assert!(note_background(&mut background, &job("exited")));
        assert!(background.is_empty());
        // A subagent run to its end in the turn is never counted.
        assert!(!note_background(&mut background, &agent("failed")));
        assert!(!note_background(&mut background, &json!({"other": 1})));

        // A message or question from a running subagent carries no status: it
        // still runs.
        assert!(note_background(&mut background, &agent("running")));
        for kind in ["notification", "query"] {
            let message = json!({"gentleAgents": {"taskId": "t1", "kind": kind}});
            assert!(!note_background(&mut background, &message), "{kind}");
        }
        // So does one waiting for an answer.
        assert!(!note_background(&mut background, &agent("waiting")));
        assert!(!background.is_empty());
    }

    /// Claude lists its background commands whole: the session works until the
    /// last one is gone, and only one that was stopped was cut.
    #[test]
    fn a_session_works_while_a_background_command_of_its_agent_runs() {
        let said = |event: &str, jobs: Value| {
            let line = json!({"schema": pi_rpc::desktop_rpc::SCHEMA, "kind": "event", "seq": 1,
                "event": event, "data": {"jobs": jobs}});
            let widget = json!({"type": "extension_ui_request", "id": "w", "method": "setWidget",
                "widgetKey": "gentle-desktop-rpc", "widgetLines": [line.to_string()]});
            serde_json::from_value::<UiRequest>(widget).unwrap()
        };
        let job = |id: &str, status: &str, ended: Option<u64>| {
            json!({"id": id, "label": "", "status": status, "startedAt": 1, "endedAt": ended,
                "exitCode": null})
        };
        let mut background = std::collections::BTreeSet::from(["agent:t1".to_string()]);
        let mut note = |jobs: Value| note_jobs(&mut background, &said("jobs_update", jobs));
        let (a, b) = (job("a", "running", None), job("b", "running", None));
        assert_eq!(note(json!([a, b])), Some(false));
        assert_eq!(note(json!([a, b])), None, "no change");
        assert_eq!(note(json!([job("a", "exited", Some(2)), b])), Some(false));
        assert_eq!(note(json!([job("b", "stopped", Some(2))])), Some(true));
        assert_eq!(note(json!([])), None);
        assert_eq!(background.len(), 1, "its subagent is told apart");
        let other = said("agents_update", json!([a]));
        assert_eq!(note_jobs(&mut background, &other), None);
    }

    /// A hold counts for the idle sweep even from a client attached to the
    /// session, and `detach` releases the hold and the attachment together;
    /// an explicit `hibernate` is not refused for a held session.
    #[test]
    fn a_hold_from_an_attached_client_counts_for_the_sweep_and_detach_releases_it() {
        #[cfg(unix)]
        let server = test_server("hold-sweep", None);
        #[cfg(not(unix))]
        let server = test_server("hold-sweep");
        server.restore_hibernated(
            &Saved {
                id: "work".into(),
                title: "work".into(),
                cwd: String::new(),
                session_file: None,
                launch: None,
                agent: None,
                bot_id: None,
                hibernated: true,
                asleep_since: None,
                permissions: Permissions::default(),
                profile: None,
                interrupted: false,
            },
            PathBuf::new(),
            None,
        );
        let (client, _hello, task) = join(&server, Via::Local);
        let deadline = Instant::now() + HELLO_DEADLINE;
        let number = loop {
            let listed = server
                .state
                .lock()
                .unwrap()
                .clients
                .first()
                .map(|client| client.number);
            if let Some(number) = listed {
                break number;
            }
            assert!(Instant::now() < deadline, "the client was never listed");
            std::thread::sleep(Duration::from_millis(1));
        };
        // Attached already, as a tab that reconnected on it is.
        {
            let mut state = server.state.lock().unwrap();
            let client = state.client(number).unwrap();
            client.attached.push(Attachment {
                session: "work".into(),
                number: 1,
                pending: Pending::default(),
                paging: None,
                forwarding: None,
            });
        }
        client.send(&wire::hold("work")).unwrap();
        // Its `list` is answered after the hold was handled.
        client.send(&json!({"type": "list"})).unwrap();
        assert_eq!(
            plain::first_message(&client, HELLO_DEADLINE).unwrap()["type"],
            "sessions"
        );
        let launching = HashMap::new();
        {
            let mut state = server.state.lock().unwrap();
            let client = state.client(number).unwrap();
            assert!(
                client.held.contains("work"),
                "the hold was ignored while attached"
            );
            assert_eq!(
                state.may_hibernate(&launching, "work", true),
                Err("that session is held by a connected client".into())
            );
            // Explicit hibernate is not refused for a held session.
            assert_eq!(state.may_hibernate(&launching, "work", false), Ok(()));
        }
        // One detach releases the hold and the attachment, answering as
        // detaching an attachment does.
        client.send(&wire::detach("work")).unwrap();
        assert_eq!(
            plain::first_message(&client, HELLO_DEADLINE).unwrap(),
            wire::detached("work", "the client detached")
        );
        {
            let mut state = server.state.lock().unwrap();
            let client = state.client(number).unwrap();
            assert!(!client.held.contains("work"), "the hold stayed");
            assert!(client.attached.is_empty(), "the attachment stayed");
            assert_eq!(
                state.may_hibernate(&launching, "work", true),
                Err("that session is no longer due to hibernate".into())
            );
        }
        // A client that only held the session lets go of it without an answer;
        // a second detach is refused.
        client.send(&wire::hold("work")).unwrap();
        client.send(&wire::detach("work")).unwrap();
        client.send(&wire::detach("work")).unwrap();
        let error = plain::first_message(&client, HELLO_DEADLINE).unwrap();
        assert_eq!(error["type"], "error", "{error}");
        assert_eq!(
            error["message"],
            "this client is not attached to that session"
        );
        {
            let mut state = server.state.lock().unwrap();
            let client = state.client(number).unwrap();
            assert!(!client.held.contains("work"), "the hold stayed");
        }
        drop(client);
        task.join().unwrap();
        let _ = std::fs::remove_dir_all(server.dir());
    }

    #[test]
    fn a_folder_is_absolute_existing_and_may_start_at_home() {
        let temp = std::env::temp_dir();
        assert_eq!(
            folder(temp.to_str().unwrap()),
            Ok(dunce::canonicalize(&temp).unwrap())
        );
        assert!(folder("relative/dir").is_err());
        assert!(folder("/definitely/not/here/gentle").is_err());
        if let Some(home) = paths::home() {
            let home = dunce::canonicalize(home).unwrap();
            assert_eq!(folder("~"), Ok(home.clone()));
            assert_eq!(folder("~/"), Ok(home));
            // Spaces are part of the path: one before `~` makes it relative.
            assert!(folder(" ~/ ").is_err());
        }
        assert!(folder("   ").is_err());
        // `~user` is not expanded.
        assert!(folder("~root-nobody-here").is_err());
    }

    /// A server for tests in `gss-<name>-<pid>`, with `terminals`.
    fn test_server(
        name: &str,
        #[cfg(unix)] terminals: Option<crate::terminal::Terminals>,
    ) -> Arc<Server> {
        #[cfg(unix)]
        let has_terminals = terminals.is_some();
        #[cfg(not(unix))]
        let has_terminals = false;
        let paths =
            Paths::in_dir(&std::env::temp_dir().join(format!("gss-{name}-{}", std::process::id())));
        Arc::new(Server {
            _ownership: None,
            state: Mutex::default(),
            assignment_writes: Mutex::default(),
            counter: AtomicU64::default(),
            pairing: Mutex::new(Pairing::load(&paths.dir, hello(has_terminals))),
            tailnet: Mutex::new(Tailnet {
                switch: tailnet::Switch::load(&paths.dir),
                allow_identified: true,
                listening: None,
                error: None,
            }),
            role: Mutex::new(Role::load(&paths.dir)),
            instance: "test".into(),
            hub: Mutex::default(),
            #[cfg(unix)]
            terminals,
            logins: Arc::default(),
            models: Mutex::default(),
            library: Mutex::default(),
            intercom: crate::intercom::Intercom::load(&paths.dir),
            web: Mutex::new(Web {
                switch: tailnet::Switch::read(&paths.dir.join("web.json"), web::DEFAULT_PORT),
                proxy: WebProxy::default(),
                invalid: None,
                local: false,
                running: None,
                error: None,
                retry: None,
                stopping: false,
            }),
            paths,
        })
    }

    const NOTIFY_CHILD_DIR: &str = "GSS_TEST_NOTIFY_CHILD_DIR";
    const NOTIFY_CHILD_MODE: &str = "GSS_TEST_NOTIFY_CHILD_MODE";
    const NOTIFY_TEST: &str = "host::tests::ownership_covers_notify_writer_after_shutdown";

    // Never remove the state until this specific child has been reaped.
    struct NotifyChild {
        dir: PathBuf,
        child: Option<std::process::Child>,
    }

    impl NotifyChild {
        fn new(mode: &str) -> Self {
            let dir = std::env::temp_dir().join(format!("gss-notify-lock-{}", saved::new_id()));
            std::fs::create_dir(&dir).unwrap();
            let mut fixture = Self { dir, child: None };
            let mut command = std::process::Command::new(std::env::current_exe().unwrap());
            command
                .args(["--exact", NOTIFY_TEST, "--nocapture"])
                .env(NOTIFY_CHILD_DIR, &fixture.dir)
                .env(NOTIFY_CHILD_MODE, mode);
            // The other modes fail on purpose: their report in this run's
            // output would read as a failure of `NOTIFY_TEST` itself.
            if mode != "normal" {
                command
                    .stdout(std::process::Stdio::null())
                    .stderr(std::process::Stdio::null());
            }
            fixture.child = Some(command.spawn().unwrap());
            fixture
        }

        fn wait(&mut self, timeout: Duration) -> (std::process::ExitStatus, bool) {
            let until = Instant::now() + timeout;
            let child = self.child.as_mut().unwrap();
            loop {
                if let Some(status) = child.try_wait().unwrap() {
                    self.child = None;
                    return (status, false);
                }
                if Instant::now() >= until {
                    // A failed kill may mean the child just exited: only a
                    // successful wait proves that it is safe to clean up.
                    if let Err(error) = child.kill() {
                        if child.try_wait().ok().flatten().is_some() {
                            self.child = None;
                        }
                        panic!("could not terminate notify test child: {error}");
                    }
                    let status = child.wait().expect("reap notify test child");
                    self.child = None;
                    return (status, true);
                }
                std::thread::park_timeout(Duration::from_millis(20));
            }
        }
    }

    impl Drop for NotifyChild {
        fn drop(&mut self) {
            if let Some(child) = &mut self.child {
                if let Err(error) = child.kill()
                    && !matches!(child.try_wait(), Ok(Some(_)))
                {
                    eprintln!(
                        "could not terminate notify test child; keeping {}: {error}",
                        self.dir.display()
                    );
                    return;
                }
                if let Err(error) = child.wait() {
                    eprintln!(
                        "could not reap notify test child; keeping {}: {error}",
                        self.dir.display()
                    );
                    return;
                }
            }
            if let Err(error) = std::fs::remove_dir_all(&self.dir) {
                if !std::thread::panicking() {
                    panic!("could not remove {}: {error}", self.dir.display());
                }
                eprintln!("could not remove {}: {error}", self.dir.display());
            }
        }
    }

    #[test]
    fn notify_child_failure_cleanup() {
        for mode in ["panic", "timeout"] {
            let mut child = NotifyChild::new(mode);
            let dir = child.dir.clone();
            let (status, timed_out) = child.wait(Duration::from_secs(5));
            assert!(
                dir.join("writer-reached").exists(),
                "{mode} did not reach writer"
            );
            assert!(!status.success(), "{mode} unexpectedly succeeded");
            assert_eq!(timed_out, mode == "timeout");
            drop(child);
            assert!(!dir.exists(), "{mode} state was not cleaned");
        }
    }

    #[test]
    fn ownership_covers_notify_writer_after_shutdown() {
        let Some(dir) = std::env::var_os(NOTIFY_CHILD_DIR) else {
            let mut child = NotifyChild::new("normal");
            let (status, timed_out) = child.wait(Duration::from_secs(60));
            assert!(!timed_out, "notify test child timed out");
            assert!(status.success(), "notify test child failed: {status}");
            return;
        };
        let dir = PathBuf::from(dir);
        let paths = Paths::in_dir(&dir);
        let (ready_send, ready) = mpsc::channel();
        let (reached_send, reached) = mpsc::channel();
        let (release, release_recv) = mpsc::channel();
        let probe = Arc::new(NotifyWriteProbe {
            dir: dir.clone(),
            ready: ready_send,
            reached: reached_send,
            release: Mutex::new(release_recv),
            clients: Mutex::default(),
        });
        *NOTIFY_WRITE_PROBE.lock().unwrap() = Some(probe.clone());
        let (finished_send, finished) = mpsc::channel();
        let server_paths = paths.clone();
        let server = std::thread::spawn(move || {
            let result = serve(&server_paths, &Options::default());
            let _ = finished_send.send(result);
        });
        let timeout = Duration::from_secs(20);
        ready.recv_timeout(timeout).expect("server ready");
        let connect = || {
            let socket = local::connect(&paths).unwrap();
            let connection = Connection::plain(local::relay_stream(socket), "test".into()).unwrap();
            connection.send(&plain::hello()).unwrap();
            let hello = plain::first_message(&connection, timeout).expect("server hello");
            plain::check_hello(&hello).unwrap();
            connection
        };
        let writer = connect();
        writer.send(&wire::set_ntfy(None)).unwrap();
        reached
            .recv_timeout(timeout)
            .expect("notify writer reached save");
        assert!(!dir.join("notify.json").exists());
        match std::env::var(NOTIFY_CHILD_MODE).as_deref() {
            Ok("panic") => {
                std::fs::write(dir.join("writer-reached"), b"reached").unwrap();
                panic!("controlled notify writer failure");
            }
            Ok("timeout") => {
                std::fs::write(dir.join("writer-reached"), b"reached").unwrap();
                loop {
                    std::thread::park();
                }
            }
            _ => {}
        }
        let stop = connect();
        stop.send(&json!({"type": "stop_server"})).unwrap();
        finished
            .recv_timeout(timeout)
            .expect("server shutdown")
            .unwrap();
        server.join().unwrap();
        assert!(!paths.endpoint.exists());
        let contender = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(dir.join("server.lock"))
            .unwrap();
        assert!(
            matches!(contender.try_lock(), Err(std::fs::TryLockError::WouldBlock)),
            "writer must retain ownership"
        );
        release.send(()).unwrap();
        for client in std::mem::take(&mut *probe.clients.lock().unwrap()) {
            client.join().unwrap();
        }
        assert_eq!(
            serde_json::from_slice::<Value>(&std::fs::read(dir.join("notify.json")).unwrap())
                .unwrap(),
            json!({"ntfy": null})
        );
        contender
            .try_lock()
            .expect("ownership released after writer finished");
        drop((contender, writer, stop));
        *NOTIFY_WRITE_PROBE.lock().unwrap() = None;
    }

    #[test]
    fn ownership_outlives_server_references() {
        let dir = std::env::temp_dir().join(format!("gss-arc-lock-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(dir.join("server.lock"))
            .unwrap();
        file.try_lock().unwrap();
        #[cfg(unix)]
        let mut server = test_server("arc-lock", None);
        #[cfg(not(unix))]
        let mut server = test_server("arc-lock");
        Arc::get_mut(&mut server).unwrap()._ownership = Some(Arc::new(file));
        let worker = server.clone();
        drop(server);
        let contender = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(dir.join("server.lock"))
            .unwrap();
        assert!(contender.try_lock().is_err());
        drop(worker);
        // A process another test is starting holds a copy of the lock until it
        // execs, so it may be released a moment later.
        let deadline = Instant::now() + Duration::from_secs(10);
        while let Err(error) = contender.try_lock() {
            assert!(
                matches!(error, std::fs::TryLockError::WouldBlock) && Instant::now() < deadline,
                "ownership not released with the last server reference: {error}"
            );
            std::thread::sleep(Duration::from_millis(1));
        }
        drop(contender);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[cfg(unix)]
    fn work_fixture(server: &Server) {
        server.restore_hibernated(
            &Saved {
                id: "work".into(),
                title: "work".into(),
                cwd: String::new(),
                session_file: None,
                launch: None,
                agent: None,
                bot_id: None,
                hibernated: true,
                asleep_since: None,
                permissions: Permissions::default(),
                profile: None,
                interrupted: false,
            },
            PathBuf::new(),
            None,
        );
    }

    #[cfg(unix)]
    #[test]
    fn idle_sweep_late_work_reply_renews_quiet_while_disabled() {
        let server = test_server("late-work", None);
        work_fixture(&server);
        let (send, tap) = async_channel::unbounded();
        {
            let mut state = server.state.lock().unwrap();
            let work = &mut state.session("work").unwrap().work;
            work.records = Some(tap);
            let sent = Instant::now() - Duration::from_secs(DEFAULT_IDLE_TIMEOUT + 1);
            work.pending.insert("late".into(), sent);
        }
        server.sweep_idle();
        send.try_send(json!({"type": "response", "id": "late", "success": true}))
            .unwrap();
        assert_eq!(
            server.hibernate("work", false),
            Err("that session is running a turn".into())
        );
    }

    /// The forwarder of the agent before can end after another one follows.
    #[cfg(unix)]
    #[test]
    fn a_forwarder_that_was_replaced_detaches_nobody() {
        let server = test_server("late-forwarder", None);
        work_fixture(&server);
        let (client, _, task) = join(&server, Via::Local);
        let (now, before) = (Gate::default(), Gate::default());
        // The hello goes out just before its client is listed.
        let deadline = Instant::now() + HELLO_DEADLINE;
        while server.state.lock().unwrap().clients.is_empty() {
            assert!(Instant::now() < deadline, "the client was never listed");
            std::thread::sleep(Duration::from_millis(1));
        }
        let number = {
            let mut state = server.state.lock().unwrap();
            let client = &mut state.clients[0];
            client.attached.push(Attachment {
                session: "work".into(),
                number: 7,
                pending: Pending::default(),
                paging: None,
                forwarding: Some(Forwarding {
                    gate: now.clone(),
                    records: Arc::new(async_channel::bounded(1).1),
                }),
            });
            client.number
        };
        let follows = || {
            let mut state = server.state.lock().unwrap();
            state.attachment(number, "work").is_some()
        };
        server.ended(number, 7, &before, End::Detached);
        assert!(follows());
        server.ended(number, 7, &now, End::Detached);
        assert!(!follows());
        drop(client);
        task.join().unwrap();
        let _ = std::fs::remove_dir_all(server.dir());
    }

    /// Wait until the sweep's floor (none in a test server) has passed since
    /// session `work` was listed.
    #[cfg(unix)]
    fn closes(server: &Server) -> bool {
        std::thread::sleep(Duration::from_millis(5));
        server.sweep_asleep();
        !server.state.lock().unwrap().available("work")
    }

    #[cfg(unix)]
    #[test]
    fn close_asleep_leaves_a_session_that_wakes_or_has_work_waiting() {
        let server = test_server("close-asleep-busy", None);
        work_fixture(&server);
        {
            let mut state = server.state.lock().unwrap();
            state.close_asleep = 60;
            state.session("work").unwrap().asleep_since = Some(now_ms() - 61_000);
        }
        // A wake or an attach under way holds it from its first step.
        let gate = server.wake_gate("work").unwrap();
        let waking = gate.lock().unwrap();
        assert!(!closes(&server), "closed while it wakes");
        drop(waking);
        let launching = ("assignment".to_string(), "work".to_string());
        server.assignment_writes.lock().unwrap().extend([launching]);
        assert!(!closes(&server), "closed with an assignment starting");
        server.assignment_writes.lock().unwrap().clear();
        let background = |on: bool| {
            let mut state = server.state.lock().unwrap();
            let session = state.session("work").unwrap();
            session.background = on.then(|| "job:1".to_string()).into_iter().collect();
        };
        background(true);
        assert!(!closes(&server), "closed with a job");
        background(false);
        // A close deletes the files a device sent to it.
        let sent = json!({"name": "notes.txt", "data": "aGVsbG8="});
        crate::uploads::save(server.dir(), "work", &sent).unwrap();
        assert!(!closes(&server), "closed with a file sent to it");
        crate::uploads::forget(server.dir(), "work");
        // Its tab was here a moment ago: its app may be coming back.
        server.state.lock().unwrap().idle_floor = 60;
        assert!(!closes(&server), "closed before its tabs could come back");
        server.state.lock().unwrap().idle_floor = 0;
        server.state.lock().unwrap().close_asleep = 0;
        assert!(!closes(&server), "closed while off");
        server.state.lock().unwrap().close_asleep = 60;
        assert!(closes(&server), "still listed");
        let _ = std::fs::remove_dir_all(server.dir());
    }

    /// A list from before `asleepSince`: it slept the idle timeout after its
    /// conversation was last written, not when it was written.
    #[cfg(unix)]
    #[test]
    fn close_asleep_estimates_when_an_older_list_slept_without_closing_early() {
        let server = test_server("close-asleep-older", None);
        std::fs::create_dir_all(server.dir()).unwrap();
        let file = server.dir().join("conversation.jsonl");
        std::fs::write(&file, "said").unwrap();
        let written = SystemTime::now() - Duration::from_secs(DEFAULT_IDLE_TIMEOUT + 600);
        let opened = std::fs::File::options().write(true).open(&file).unwrap();
        opened.set_modified(written).unwrap();
        let entry = Saved {
            id: "work".into(),
            title: "work".into(),
            cwd: String::new(),
            session_file: None,
            launch: None,
            agent: None,
            bot_id: None,
            hibernated: true,
            asleep_since: None,
            permissions: Permissions::default(),
            profile: None,
            interrupted: false,
        };
        let file = file.to_string_lossy().into_owned();
        server.restore_hibernated(&entry, PathBuf::new(), Some(file));
        server.state.lock().unwrap().close_asleep = 900;
        assert!(!closes(&server), "closed early");
        server.state.lock().unwrap().close_asleep = 300;
        assert!(closes(&server), "still listed");
        let _ = std::fs::remove_dir_all(server.dir());
    }

    #[cfg(unix)]
    #[test]
    fn idle_sweep_work_is_dropped_when_the_agent_crashes() {
        let server = test_server("crashed-work", None);
        work_fixture(&server);
        let (_, tap) = async_channel::unbounded();
        let (send, incoming) = async_channel::bounded(1);
        {
            let mut state = server.state.lock().unwrap();
            let session = state.session("work").unwrap();
            session.work.records = Some(tap);
            session
                .work
                .pending
                .insert("unanswered".into(), Instant::now());
        }
        send.try_send(Incoming::Exited(Some(3))).unwrap();
        server.follow("work", 0, &incoming);
        let mut state = server.state.lock().unwrap();
        let session = state.session("work").unwrap();
        assert_eq!(session.activity, Activity::Error);
        assert!(session.work.pending.is_empty());
        assert!(session.work.records.is_none());
    }

    #[test]
    fn exit_drain_keeps_a_line_sent_before_the_channel_closes() {
        let (send, incoming) = async_channel::unbounded();
        let send = std::cell::RefCell::new(Some(send));
        let waits = std::sync::atomic::AtomicUsize::new(0);
        let mut lines = Vec::new();
        drain_stderr(
            &incoming,
            Instant::now() + Duration::from_millis(50),
            || {
                waits.fetch_add(1, Ordering::Relaxed);
                if let Some(send) = send.borrow_mut().take() {
                    send.try_send(Incoming::Stderr("last words".into()))
                        .unwrap();
                    drop(send);
                }
            },
            |line| lines.push(line),
        );
        assert_eq!(lines, vec!["last words".to_string()]);
        assert_eq!(waits.load(Ordering::Relaxed), 1);
    }

    #[test]
    fn exit_drain_yields_every_queued_line_of_a_closed_channel() {
        let (send, incoming) = async_channel::unbounded();
        send.try_send(Incoming::Stderr("one".into())).unwrap();
        send.try_send(Incoming::Stderr("two".into())).unwrap();
        drop(send);
        let waits = std::sync::atomic::AtomicUsize::new(0);
        let mut lines = Vec::new();
        drain_stderr(
            &incoming,
            Instant::now() + Duration::from_millis(50),
            || {
                waits.fetch_add(1, Ordering::Relaxed);
            },
            |line| lines.push(line),
        );
        assert_eq!(lines, vec!["one".to_string(), "two".to_string()]);
        assert_eq!(waits.load(Ordering::Relaxed), 0);
    }

    #[test]
    fn exit_drain_stops_at_its_deadline_while_the_channel_stays_open() {
        let (_send, incoming) = async_channel::unbounded();
        let mut lines = Vec::new();
        let started = Instant::now();
        drain_stderr(
            &incoming,
            started + Duration::from_millis(20),
            || std::thread::sleep(Duration::from_millis(1)),
            |line| lines.push(line),
        );
        assert!(started.elapsed() < Duration::from_millis(200));
        assert!(lines.is_empty());
    }

    #[test]
    fn exit_drain_stops_at_its_deadline_while_stderr_keeps_arriving() {
        #[cfg(unix)]
        let server = test_server("exit-drain", None);
        #[cfg(not(unix))]
        let server = test_server("exit-drain");
        let (send, incoming) = async_channel::bounded(100_001);
        send.try_send(Incoming::Exited(Some(1))).unwrap();
        for _ in 0..100_000 {
            send.try_send(Incoming::Stderr(String::new())).unwrap();
        }
        let flood = std::thread::spawn(move || {
            let until = Instant::now() + Duration::from_millis(250);
            while Instant::now() < until && !send.is_closed() {
                let _ = send.try_send(Incoming::Stderr(String::new()));
            }
        });
        let started = Instant::now();
        server.follow("work", 0, &incoming);
        let elapsed = started.elapsed();
        drop(incoming);
        flood.join().unwrap();
        assert!(elapsed < Duration::from_millis(200), "{elapsed:?}");
    }

    #[cfg(unix)]
    #[test]
    fn idle_sweep_probe_delay_grows_to_the_cap_and_activity_resets_it() {
        let server = test_server("probe-delay", None);
        work_fixture(&server);
        let mut state = server.state.lock().unwrap();
        let session = state.session("work").unwrap();
        for passes in [1, 2, 4, 8, 16, 32, 64, 128, 128] {
            session.work.defer_probe();
            for _ in 0..passes {
                assert!(session.work.skip_probe());
            }
            assert!(!session.work.skip_probe());
        }
        session.work.defer_probe();
        session.note_activity();
        assert!(!session.work.skip_probe());
        session.work.defer_probe();
        assert!(session.work.skip_probe());
        assert!(!session.work.skip_probe());
    }

    /// A client admitted to `server` as `via`: its connection, the `hello`
    /// it got and the task serving it.
    #[cfg(unix)]
    fn join(server: &Arc<Server>, via: Via) -> (Connection, Value, std::thread::JoinHandle<()>) {
        let (peer, accepted) = std::os::unix::net::UnixStream::pair().unwrap();
        let client = Connection::plain(Stream::Unix(peer), "test".into()).unwrap();
        let accepted = Connection::plain(Stream::Unix(accepted), "test".into()).unwrap();
        let server = server.clone();
        let task = std::thread::spawn(move || server.admit(accepted, via, None));
        let hello = plain::greet(&client, HELLO_DEADLINE).unwrap().unwrap();
        (client, hello, task)
    }

    /// [`join`] over a loopback TCP pair where there are no Unix sockets.
    #[cfg(not(unix))]
    fn join(server: &Arc<Server>, via: Via) -> (Connection, Value, std::thread::JoinHandle<()>) {
        let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let peer = std::net::TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        let (accepted, _) = listener.accept().unwrap();
        let client = Connection::plain(Stream::Tcp(peer), "test".into()).unwrap();
        let accepted = Connection::plain(Stream::Tcp(accepted), "test".into()).unwrap();
        let server = server.clone();
        let task = std::thread::spawn(move || server.admit(accepted, via, None));
        let hello = plain::greet(&client, HELLO_DEADLINE).unwrap().unwrap();
        (client, hello, task)
    }

    /// `hello` says whether this machine is the host, and the clients are
    /// told when that changes: a change can't come between a client's `hello`
    /// and its registration, where neither would say it.
    #[cfg(unix)]
    #[test]
    fn a_client_being_greeted_never_misses_a_change_to_the_machine_list() {
        let server = test_server("greeted-list", None);
        std::fs::create_dir_all(&server.paths.dir).unwrap();
        let (peer, accepted) = std::os::unix::net::UnixStream::pair().unwrap();
        let client = Connection::plain(Stream::Unix(peer), "test".into()).unwrap();
        let accepted = Connection::plain(Stream::Unix(accepted), "test".into()).unwrap();

        // The client can't be registered while this holds the state; it has
        // got as far as that once it takes its number.
        let state = server.state.lock().unwrap();
        let numbered = server.counter.load(Ordering::Relaxed);
        client.send(&plain::hello()).unwrap();
        let task = std::thread::spawn({
            let server = server.clone();
            move || server.admit(accepted, Via::Tailnet { owner: false }, None)
        });
        while server.counter.load(Ordering::Relaxed) == numbered {
            assert!(!task.is_finished(), "the client was not admitted");
            std::thread::yield_now();
        }
        assert!(
            server.role.try_lock().is_err(),
            "the machine list could change before the client is told of changes"
        );
        drop(state);

        let hello = plain::first_message(&client, HELLO_DEADLINE).unwrap();
        assert!(!plain::is_host(&hello));
        server
            .change_role(|role| role.make_host(Vec::new()))
            .unwrap();
        let told = plain::first_message(&client, HELLO_DEADLINE).unwrap();
        assert!(wire::parse_machine_list(&told).unwrap().host, "{told}");

        drop(client);
        task.join().unwrap();
        let _ = std::fs::remove_dir_all(&server.paths.dir);
    }

    #[cfg(unix)]
    #[test]
    fn first_host_recovery_is_not_offered_or_authorized_to_remote_peers() {
        let server = test_server("first-host-via", None);
        for via in [
            Via::Paired,
            Via::Tailnet { owner: false },
            Via::Tailnet { owner: true },
        ] {
            let (client, hello, task) = join(&server, via);
            assert!(!plain::supports_first_host_recovery(&hello));
            for message in [
                wire::first_host_apply("a", "key", &[]),
                wire::first_host_resolve("r", "key"),
            ] {
                client.send(&message).unwrap();
                assert_eq!(
                    plain::first_message(&client, HELLO_DEADLINE).unwrap(),
                    json!({"type":"error", "id":message["id"], "message":"only a client on this machine may recover a first-host promotion"})
                );
            }
            drop(client);
            task.join().unwrap();
        }
    }

    #[cfg(unix)]
    #[test]
    fn setting_the_saved_timeout_again_starts_a_missing_idle_worker() {
        let server = test_server("sweep-retry", None);
        server.state.lock().unwrap().idle_timeout = DEFAULT_IDLE_TIMEOUT;
        let (client, before, task) = join(&server, Via::Local);
        client
            .send(&wire::idle_timeout("retry", Some(DEFAULT_IDLE_TIMEOUT)))
            .unwrap();
        assert_eq!(
            plain::first_message(&client, HELLO_DEADLINE).unwrap(),
            wire::idle_timeout_value("retry", DEFAULT_IDLE_TIMEOUT),
        );
        drop(client);
        task.join().unwrap();
        let (client, after, task) = join(&server, Via::Local);
        drop(client);
        task.join().unwrap();
        assert_eq!(
            (
                wire::supports_idle_timeout(&before),
                wire::supports_idle_timeout(&after)
            ),
            (false, true),
        );
    }

    #[cfg(unix)]
    #[test]
    fn private_bot_activation_is_for_the_machine_owner() {
        let server = test_server("activation-via", None);
        let daily = json!({"type":"bot_activation_daily_set", "id":"daily",
            "botId":"1234567890abcdef", "daily":null});
        let event = json!({"type":"bot_activation_event", "id":"event", "botId":"1234567890abcdef",
            "workKey":"notes", "occurrenceId":"revision-3", "text":"Review the notes."});
        let read = json!({"type":"bot_activation_daily_get", "id":"read",
            "botId":"1234567890abcdef"});
        for (via, refusal) in [
            (Via::Paired, "a paired device may not"),
            (
                Via::Tailnet { owner: false },
                "only this machine's owner may",
            ),
        ] {
            let (client, hello, task) = join(&server, via);
            assert!(hello.get("botActivations").is_none());
            for (request, action) in [
                (&daily, "configure private bot activations"),
                (&event, "admit a private bot activation event"),
                (&read, "read private bot activations"),
            ] {
                client.send(request).unwrap();
                assert_eq!(
                    plain::first_message(&client, HELLO_DEADLINE).unwrap(),
                    json!({"type":"error", "id":request["id"], "message":format!("{refusal} {action}")})
                );
            }
            client.send(&json!({"type":"list"})).unwrap();
            assert_eq!(
                plain::first_message(&client, HELLO_DEADLINE).unwrap(),
                json!({"type":"sessions", "sessions":[]})
            );
            drop(client);
            task.join().unwrap();
        }
        let (client, hello, task) = join(&server, Via::Tailnet { owner: true });
        assert_eq!(hello["botActivations"], true);
        drop(client);
        task.join().unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn private_bots_and_assignments_are_for_the_owner_not_every_session_client() {
        let server = test_server("bots-via", None);
        let list = json!({"type": "bot_list", "id": "list"});
        let create = json!({"type": "bot_create", "id": "create", "bot": {
            "name": "Notes", "instructions": "Summarize notes.",
            "cwd": std::env::temp_dir(),
        }});
        let assignment_list = json!({"type": "bot_assignment_list", "id": "history",
            "botId": "1234567890abcdef"});
        let submit = json!({"type": "bot_assignment_submit", "id": "submit",
            "botId": "1234567890abcdef", "submissionId": "manual-1", "text": "Summarize notes."});
        let start = json!({"type": "bot_assignment_start", "id": "start",
            "botId": "1234567890abcdef", "assignmentId": "abcdef1234567890"});
        let status = json!({"type": "bot_assignment_status", "id": "status",
            "botId": "1234567890abcdef", "assignmentId": "abcdef1234567890"});
        let delete = json!({"type": "bot_delete", "id": "delete", "botId": "1234567890abcdef"});
        for (via, refusal) in [
            (Via::Paired, "a paired device may not"),
            (
                Via::Tailnet { owner: false },
                "only this machine's owner may",
            ),
        ] {
            let (client, hello, task) = join(&server, via);
            for (request, action) in [
                (&list, "list private bots"),
                (&create, "create a private bot"),
                (&assignment_list, "list private bot assignments"),
                (&submit, "submit a private bot assignment"),
                (&start, "start a private bot assignment"),
                (&status, "read a private bot assignment run"),
                (&delete, "delete a private bot"),
            ] {
                client.send(request).unwrap();
                assert_eq!(
                    plain::first_message(&client, HELLO_DEADLINE).unwrap(),
                    json!({"type": "error", "id": request["id"],
                        "message": format!("{refusal} {action}")}),
                    "{via:?}"
                );
            }
            assert!(hello.get("botDefinitions").is_none());
            assert!(hello.get("botAssignments").is_none());
            assert!(hello.get("botDelete").is_none());
            assert!(!wire::supports_bot_assignment_runs(&hello));
            client.send(&json!({"type": "list"})).unwrap();
            assert_eq!(
                plain::first_message(&client, HELLO_DEADLINE).unwrap(),
                json!({"type": "sessions", "sessions": []})
            );
            drop(client);
            task.join().unwrap();
        }

        for via in [Via::Local, Via::Tailnet { owner: true }] {
            let (client, hello, task) = join(&server, via);
            client.send(&list).unwrap();
            assert_eq!(
                plain::first_message(&client, HELLO_DEADLINE).unwrap(),
                json!({"type": "bots", "id": "list", "bots": []})
            );
            assert_eq!(hello["botDefinitions"], true, "{via:?}");
            assert_eq!(hello["botAssignments"], true, "{via:?}");
            assert_eq!(hello["botDelete"], true, "{via:?}");
            assert!(wire::supports_bot_assignment_runs(&hello));
            drop(client);
            task.join().unwrap();
        }
    }

    #[cfg(unix)]
    #[test]
    fn private_bot_replies_are_for_the_owner_not_every_session_client() {
        let server = test_server("replies-via", None);
        server.paths.create().unwrap();
        struct Cleanup<'a>(&'a std::path::Path);
        impl Drop for Cleanup<'_> {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(self.0);
            }
        }
        let _cleanup = Cleanup(&server.paths.dir);
        let (owner, hello, owner_task) = join(&server, Via::Tailnet { owner: true });
        let send = |client: &Connection, request: &Value| {
            client.send(request).unwrap();
            plain::first_message(client, HELLO_DEADLINE).unwrap()
        };
        let bot = send(
            &owner,
            &json!({"type": "bot_create", "id": "bot", "bot": {
                "name": "Notes", "instructions": "Summarize notes.", "cwd": server.paths.dir,
            }}),
        );
        let bot = &bot["bot"]["id"];
        let assignment = send(
            &owner,
            &json!({"type": "bot_assignment_submit", "id": "submit",
            "botId": bot, "submissionId": "manual-1", "text": "Summarize notes."}),
        );
        let assignment_id = &assignment["assignment"]["id"];
        assert!(assignment_id.is_string(), "{assignment}");
        let list = json!({"type": "bot_assignment_reply_list", "id": "replies",
            "botId": bot, "assignmentId": assignment_id});
        let append = json!({"type": "bot_assignment_reply_append", "id": "append",
            "botId": bot, "assignmentId": assignment_id, "replyId": "continue", "text": "More notes."});

        for (via, refusal) in [
            (Via::Paired, "a paired device may not"),
            (
                Via::Tailnet { owner: false },
                "only this machine's owner may",
            ),
        ] {
            let (client, hello, task) = join(&server, via);
            for (request, action) in [
                (&list, "list private bot assignment replies"),
                (&append, "append a private bot assignment reply"),
            ] {
                assert_eq!(
                    send(&client, request),
                    json!({"type": "error", "id": request["id"],
                        "message": format!("{refusal} {action}")}),
                    "{via:?}"
                );
            }
            assert!(hello.get("botAssignmentReplies").is_none());
            drop(client);
            task.join().unwrap();

            assert_eq!(
                send(&owner, &list),
                json!({"type": "bot_assignment_replies", "id": "replies",
                "botId": bot, "assignmentId": assignment_id, "replies": []})
            );
            assert_eq!(
                send(
                    &owner,
                    &json!({"type": "bot_assignment_list", "id": "history", "botId": bot})
                ),
                json!({"type": "bot_assignments", "id": "history", "botId": bot,
                    "assignments": [assignment["assignment"]], "runs": {assignment_id.as_str().unwrap():
                    {"state": "queued", "sessionId": null, "sessionAvailable": false}}})
            );
        }
        assert_eq!(hello["botAssignmentReplies"], true);
        let reply = json!({"botId": bot, "assignmentId": assignment_id,
            "replyId": "continue", "text": "More notes."});
        assert_eq!(
            send(&owner, &append),
            json!({"type": "bot_assignment_reply_appended", "id": "append", "reply": reply})
        );
        assert_eq!(
            send(&owner, &list),
            json!({"type": "bot_assignment_replies", "id": "replies",
            "botId": bot, "assignmentId": assignment_id, "replies": [reply]})
        );
        drop(owner);
        owner_task.join().unwrap();
    }

    /// Every terminal request, for a terminal nobody has.
    #[cfg(unix)]
    fn terminal_requests() -> [Value; 6] {
        [
            json!({"type":"terminal_list", "id":"list"}),
            json!({"type":"terminal_open", "id":"open", "cwd":"/", "rows":24, "cols":80}),
            json!({"type":"terminal_attach", "id":"attach", "terminal":"missing"}),
            json!({"type":"terminal_input", "id":"input", "terminal":"missing", "data":"Cg=="}),
            json!({"type":"terminal_resize", "id":"resize", "terminal":"missing", "rows":30, "cols":90}),
            json!({"type":"terminal_close", "id":"close", "terminal":"missing"}),
        ]
    }

    /// Terminals are for whoever may run a program here (`exec`): this
    /// machine's programs, a paired device, the owner over the tailnet;
    /// someone let in only by `--tailnet-allow-identified` is refused as
    /// `exec` refuses them. Every client's `hello` says the server has them.
    #[cfg(unix)]
    #[test]
    fn terminal_sessions_are_for_whoever_may_run_a_program_here() {
        let server = test_server(
            "terminal-via",
            Some(crate::terminal::Terminals::start().unwrap()),
        );

        {
            let (client, hello, task) = join(&server, Via::Tailnet { owner: false });
            assert_eq!(hello["terminalSessions"], true, "as `exec`: {hello}");
            for message in terminal_requests() {
                client.send(&message).unwrap();
                assert_eq!(
                    plain::first_message(&client, HELLO_DEADLINE).unwrap(),
                    json!({"type":"error", "id":message["id"], "message":NOT_OWNER_EXEC})
                );
            }
            drop(client);
            task.join().unwrap();
        }

        for via in [Via::Local, Via::Paired, Via::Tailnet { owner: true }] {
            let (owner, hello, task) = join(&server, via);
            assert_eq!(hello["terminalSessions"], true);
            owner
                .send(&json!({"type":"terminal_list", "id":"list"}))
                .unwrap();
            assert_eq!(
                plain::first_message(&owner, HELLO_DEADLINE).unwrap(),
                json!({"type":"terminals", "id":"list", "terminals":[]}),
                "{via:?}"
            );
            drop(owner);
            task.join().unwrap();
        }
    }

    /// Phone access's proxy settings are this machine's programs' alone: a
    /// paired device or anyone over the tailnet, the owner included, is
    /// refused and nothing changes or is saved.
    #[cfg(unix)]
    #[test]
    fn only_this_machines_programs_change_the_proxy_settings() {
        let server = test_server("web-proxy-via", None);
        let web_file = server.paths.dir.join("web.json");
        let before = std::fs::read(&web_file).ok();
        let change = json!({"type":"web", "id":"w1", "enabled":true, "proxy":{
            "bind":"192.168.1.10", "trustedProxies":["0.0.0.0/0"],
            "identityHeader":"X-Email", "owner":"them@example.com"}});
        for via in [
            Via::Paired,
            Via::Tailnet { owner: true },
            Via::Tailnet { owner: false },
        ] {
            let (client, _, task) = join(&server, via);
            client.send(&change).unwrap();
            assert_eq!(
                plain::first_message(&client, HELLO_DEADLINE).unwrap(),
                json!({"type":"error", "id":"w1",
                    "message":"only a client on this machine may switch phone access"}),
                "{via:?}"
            );
            drop(client);
            task.join().unwrap();
            let web = server.web.lock().unwrap();
            assert_eq!(web.proxy, WebProxy::default(), "{via:?}");
            assert!(!web.switch.enabled, "{via:?}");
            assert!(web.running.is_none(), "{via:?}");
        }
        assert_eq!(std::fs::read(&web_file).ok(), before);
    }

    /// A phone access change that can't be saved is not applied: the
    /// previous settings stay, local clients are told why (`web.error`), and
    /// the same change asked again is saved and applied.
    #[test]
    fn a_web_change_that_cant_be_saved_is_not_applied_and_is_tried_again() {
        #[cfg(unix)]
        let server = test_server("web-unsaved", None);
        #[cfg(not(unix))]
        let server = test_server("web-unsaved");
        let file = server.paths.dir.join("web.json");
        // A folder where the file goes: writing it fails.
        std::fs::create_dir_all(&file).unwrap();
        let before = wire::WebStatus::parse(&server.hosting_message()).unwrap();
        let proxy = WebProxy {
            host: Some("phone.example.com".into()),
            ..WebProxy::default()
        };
        server.apply_web(Some(true), Some(8080), Some(proxy.clone()));
        let refused = wire::WebStatus::parse(&server.hosting_message()).unwrap();
        let error = refused.error.clone().unwrap_or_default();
        assert!(
            error.starts_with("could not save the phone access settings: "),
            "{error}"
        );
        assert_eq!(
            refused,
            wire::WebStatus {
                error: Some(error),
                ..before
            }
        );
        assert!(server.web.lock().unwrap().running.is_none());

        std::fs::remove_dir(&file).unwrap();
        server.apply_web(Some(true), Some(8080), Some(proxy.clone()));
        let on = tailnet::Switch {
            enabled: true,
            port: 8080,
        };
        assert_eq!(
            web::read_settings(&file, web::DEFAULT_PORT),
            (on, Ok(proxy.clone()))
        );
        let web = wire::WebStatus::parse(&server.hosting_message()).unwrap();
        assert_eq!(
            (web.on, web.port, web.proxy, web.error.as_deref()),
            (true, 8080, proxy, Some(NOT_HOST))
        );
        std::fs::remove_dir_all(&server.paths.dir).unwrap();
    }

    /// Saved proxy settings that can't be used keep phone access from
    /// serving: it says why, a change of its switch alone is not taken and
    /// leaves them saved as they were, and valid ones saved clear it.
    #[test]
    fn invalid_saved_proxy_settings_are_kept_and_told_until_new_ones_are_saved() {
        #[cfg(unix)]
        let server = test_server("web-invalid", None);
        #[cfg(not(unix))]
        let server = test_server("web-invalid");
        let file = server.paths.dir.join("web.json");
        std::fs::create_dir_all(&server.paths.dir).unwrap();
        let saved = r#"{"enabled":true,"port":8080,"trustedProxies":["10.0.0.1"]}"#;
        std::fs::write(&file, saved).unwrap();
        let (switch, proxy) = web::read_settings(&file, web::DEFAULT_PORT);
        let why = proxy.unwrap_err();
        assert_eq!(
            why,
            "the saved proxy settings are invalid: trusted proxies need an \
             identity header and an owner; save them again or remove web.json"
        );
        {
            // As the server starts with them.
            let mut web = server.web.lock().unwrap();
            web.switch = switch;
            web.invalid = Some(why.clone());
        }

        server.apply_web(None, None, None);
        let told = wire::WebStatus::parse(&server.hosting_message()).unwrap();
        assert_eq!(told.error.as_deref(), Some(why.as_str()));
        server.apply_web(Some(false), Some(9090), None);
        let told = wire::WebStatus::parse(&server.hosting_message()).unwrap();
        assert_eq!(
            (told.on, told.port, told.error.as_deref()),
            (true, 8080, Some(why.as_str()))
        );
        assert_eq!(std::fs::read_to_string(&file).unwrap(), saved);

        server.apply_web(None, None, Some(WebProxy::default()));
        let on = tailnet::Switch {
            enabled: true,
            port: 8080,
        };
        assert_eq!(
            web::read_settings(&file, web::DEFAULT_PORT),
            (on, Ok(WebProxy::default()))
        );
        let told = wire::WebStatus::parse(&server.hosting_message()).unwrap();
        // Not the host here, so that is all that keeps it from serving.
        assert_eq!(told.error.as_deref(), Some(NOT_HOST));
        assert!(server.web.lock().unwrap().invalid.is_none());
        std::fs::remove_dir_all(&server.paths.dir).unwrap();
    }

    /// An owner change revokes Web Push: the subscriptions saved for the
    /// old owner are dropped when the settings that name the owner change;
    /// a change that keeps the owner keeps them.
    #[test]
    fn an_owner_change_drops_the_push_subscriptions_of_the_old_owner() {
        #[cfg(unix)]
        let server = test_server("web-owner", None);
        #[cfg(not(unix))]
        let server = test_server("web-owner");
        let dir = server.paths.dir.clone();
        std::fs::create_dir_all(&dir).unwrap();
        let enroll = || {
            crate::push::Store::load(&dir)
                .add(crate::push::Subscription {
                    endpoint: "https://push.invalid/send/1".into(),
                    p256dh: vec![4u8; 65],
                    auth: vec![7u8; 16],
                })
                .unwrap();
        };
        enroll();
        assert_eq!(crate::push::Store::load(&dir).list().len(), 1);
        // A change of the port and the public host, the owner staying: the
        // phone stays subscribed.
        server.apply_web(
            Some(true),
            Some(8080),
            Some(WebProxy {
                host: Some("phone.example.com".into()),
                ..WebProxy::default()
            }),
        );
        assert_eq!(
            crate::push::Store::load(&dir).list().len(),
            1,
            "the owner stayed, so the phone stays"
        );
        // The saved owner changes: the phone enrolled for the old one is
        // dropped, before it serves with the new settings.
        server.apply_web(
            Some(true),
            Some(8080),
            Some(WebProxy {
                identity_header: Some("X-Auth-Email".into()),
                owner: Some("me@example.com".into()),
                ..WebProxy::default()
            }),
        );
        assert_eq!(
            crate::push::Store::load(&dir).list().len(),
            0,
            "an owner change drops the subscriptions of the old owner"
        );
        // The settings change again with the owner kept: nothing more is
        // dropped.
        enroll();
        server.apply_web(
            Some(true),
            Some(9090),
            Some(WebProxy {
                identity_header: Some("X-Auth-Email".into()),
                owner: Some("me@example.com".into()),
                ..WebProxy::default()
            }),
        );
        assert_eq!(crate::push::Store::load(&dir).list().len(), 1);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// Saved proxy settings that can't be used don't say who the owner was:
    /// the settings that replace them drop the subscriptions, the default
    /// ones too.
    #[test]
    fn replacing_invalid_proxy_settings_drops_the_push_subscriptions() {
        #[cfg(unix)]
        let server = test_server("web-invalid-owner", None);
        #[cfg(not(unix))]
        let server = test_server("web-invalid-owner");
        let dir = server.paths.dir.clone();
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("web.json");
        let saved = r#"{"enabled":true,"port":8080,"owner":"old@example.com"}"#;
        std::fs::write(&file, saved).unwrap();
        // As the server starts with them.
        let why = web::read_settings(&file, web::DEFAULT_PORT).1.unwrap_err();
        server.web.lock().unwrap().invalid = Some(why);
        crate::push::Store::load(&dir)
            .add(crate::push::Subscription {
                endpoint: "https://push.invalid/send/1".into(),
                p256dh: vec![4u8; 65],
                auth: vec![7u8; 16],
            })
            .unwrap();
        server.apply_web(None, None, Some(WebProxy::default()));
        assert_eq!(
            web::read_settings(&file, web::DEFAULT_PORT).1,
            Ok(WebProxy::default())
        );
        assert_eq!(crate::push::Store::load(&dir).list(), []);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// A clearing of the old owner's subscriptions that can't be
    /// persisted refuses the owner change (the `web` message path): the
    /// previous settings stay and nothing is saved; once the clearing can
    /// be persisted, the retry takes the change and a store loaded from
    /// the folder afterwards — a restart — has none of the old owner's.
    #[test]
    fn an_owner_change_whose_clearing_cannot_be_persisted_is_refused() {
        #[cfg(unix)]
        let server = test_server("web-owner-refuse", None);
        #[cfg(not(unix))]
        let server = test_server("web-owner-refuse");
        let dir = server.paths.dir.clone();
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("web-push.json");
        crate::push::Store::load(&dir)
            .add(crate::push::Subscription {
                endpoint: "https://push.invalid/send/1".into(),
                p256dh: vec![4u8; 65],
                auth: vec![7u8; 16],
            })
            .unwrap();
        let kept = std::fs::read_to_string(&file).unwrap();
        // A directory stands where the subscriptions are saved: the
        // clearing cannot be persisted.
        std::fs::remove_file(&file).unwrap();
        std::fs::create_dir(&file).unwrap();
        let proxy = WebProxy {
            identity_header: Some("X-Auth-Email".into()),
            owner: Some("me@example.com".into()),
            ..WebProxy::default()
        };
        server.apply_web(Some(true), Some(8080), Some(proxy.clone()));
        let web = server.web.lock().unwrap();
        assert!(
            web.error
                .as_deref()
                .is_some_and(|why| why.contains("could not clear the push subscriptions")),
            "the refused change says why: {:?}",
            web.error
        );
        assert_eq!(
            web.proxy,
            WebProxy::default(),
            "the refused change leaves the settings as they were"
        );
        drop(web);
        assert!(
            !dir.join("web.json").exists(),
            "the refused change saves no settings"
        );
        // Once the file can be written again, the retry clears the old
        // subscriptions and takes the change.
        std::fs::remove_dir(&file).unwrap();
        std::fs::write(&file, &kept).unwrap();
        server.apply_web(Some(true), Some(8080), Some(proxy.clone()));
        assert_eq!(
            server.web.lock().unwrap().proxy,
            proxy,
            "the retry takes the change"
        );
        assert_eq!(
            web::read_settings(&dir.join("web.json"), web::DEFAULT_PORT),
            (
                tailnet::Switch {
                    enabled: true,
                    port: 8080
                },
                Ok(proxy)
            )
        );
        assert_eq!(
            crate::push::Store::load(&dir).list().len(),
            0,
            "a store loaded after the retry — a restart — has none of the old owner's"
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// The `run` path refuses an owner change whose clearing of the old
    /// subscriptions can't be persisted: the saved settings stay and are
    /// not replaced; once the clearing can be persisted, the retry takes
    /// the change and a store loaded from the folder afterwards — a
    /// restart — has none of the old owner's.
    #[test]
    fn run_options_refuse_an_owner_change_whose_clearing_cannot_be_persisted() {
        let dir = std::env::temp_dir().join(format!("gss-web-run-refuse-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let paths = Paths::in_dir(&dir);
        let old = WebProxy {
            identity_header: Some("X-Auth-Email".into()),
            owner: Some("old@example.com".into()),
            ..WebProxy::default()
        };
        let switch = tailnet::Switch {
            enabled: true,
            port: 8080,
        };
        web::write_settings(&dir.join("web.json"), switch, &old).unwrap();
        let file = dir.join("web-push.json");
        crate::push::Store::load(&dir)
            .add(crate::push::Subscription {
                endpoint: "https://push.invalid/send/1".into(),
                p256dh: vec![4u8; 65],
                auth: vec![7u8; 16],
            })
            .unwrap();
        let kept = std::fs::read_to_string(&file).unwrap();
        // A directory stands where the subscriptions are saved: the
        // clearing cannot be persisted.
        std::fs::remove_file(&file).unwrap();
        std::fs::create_dir(&file).unwrap();
        let new = WebProxy {
            identity_header: Some("X-Auth-Email".into()),
            owner: Some("new@example.com".into()),
            ..WebProxy::default()
        };
        let options = Options::parse(
            &[
                "--web-identity-header=X-Auth-Email",
                "--web-owner=new@example.com",
            ]
            .map(String::from),
        )
        .unwrap();
        let (kept_switch, kept_proxy, invalid) = start_web_settings(&paths, &options);
        assert!(
            invalid
                .as_deref()
                .is_some_and(|why| why.contains("could not clear the push subscriptions")),
            "the refused change says why: {invalid:?}"
        );
        assert_eq!(kept_proxy, old, "the saved settings stay");
        assert_eq!(kept_switch, switch);
        assert_eq!(
            web::read_settings(&dir.join("web.json"), web::DEFAULT_PORT).1,
            Ok(old),
            "the refused change saves no settings"
        );
        // Once the file can be written again, the retry clears the old
        // subscriptions and takes the change.
        std::fs::remove_dir(&file).unwrap();
        std::fs::write(&file, &kept).unwrap();
        let (switch, proxy, invalid) = start_web_settings(&paths, &options);
        assert_eq!(invalid, None);
        assert_eq!(proxy, new);
        assert_eq!(
            switch,
            tailnet::Switch {
                enabled: true,
                port: 8080
            }
        );
        assert_eq!(
            crate::push::Store::load(&dir).list().len(),
            0,
            "a store loaded after the retry — a restart — has none of the old owner's"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Once the server starts stopping it no longer saves phone access
    /// settings: a change from Desktop arriving then can't land in
    /// `web.json` after `stop` (the command) returned, over what `install`
    /// saved, and changes nothing.
    #[test]
    fn a_stopping_server_no_longer_saves_phone_access_settings() {
        #[cfg(unix)]
        let server = test_server("web-stopping", None);
        #[cfg(not(unix))]
        let server = test_server("web-stopping");
        let file = server.paths.dir.join("web.json");
        std::fs::create_dir_all(&server.paths.dir).unwrap();
        let saved = r#"{"enabled":true,"port":8080}"#;
        std::fs::write(&file, saved).unwrap();
        server.web.lock().unwrap().switch = tailnet::Switch {
            enabled: true,
            port: 8080,
        };
        let before = wire::WebStatus::parse(&server.hosting_message()).unwrap();
        server.stop();
        let proxy = WebProxy {
            host: Some("phone.example.com".into()),
            ..WebProxy::default()
        };
        server.apply_web(Some(false), Some(9090), Some(proxy));
        server.apply_web(Some(false), None, None);
        assert_eq!(std::fs::read_to_string(&file).unwrap(), saved);
        assert_eq!(
            wire::WebStatus::parse(&server.hosting_message()).unwrap(),
            before
        );
        std::fs::remove_dir_all(&server.paths.dir).unwrap();
    }

    /// Reading this machine's Engram is for whoever may run a program here:
    /// someone let in only by `--tailnet-allow-identified` is refused before
    /// anything is read. Every client's `hello` says the server reads it.
    #[cfg(unix)]
    #[test]
    fn engram_reads_are_for_whoever_may_run_a_program_here() {
        let server = test_server("engram-via", None);
        let (client, hello, task) = join(&server, Via::Tailnet { owner: false });
        assert_eq!(hello["engram"], true, "{hello}");
        let read = json!({"type":"engram", "id":"m1", "read":{"kind":"recent", "limit":5}});
        client.send(&read).unwrap();
        assert_eq!(
            plain::first_message(&client, HELLO_DEADLINE).unwrap(),
            json!({"type":"error", "id":"m1",
                "message":"only this machine's owner may read its memory"})
        );
        drop(client);
        task.join().unwrap();
    }

    /// Letting another machine's agents wake this one's is for whoever may
    /// run a program here: anyone else is refused, and nothing changes.
    #[test]
    fn linking_agents_is_for_whoever_may_run_a_program_here() {
        #[cfg(unix)]
        let server = test_server("intercom-via", None);
        #[cfg(not(unix))]
        let server = test_server("intercom-via");
        let (client, hello, task) = join(&server, Via::Tailnet { owner: false });
        assert_eq!(hello["intercom"], true, "{hello}");
        for ask in [
            json!({"do": "state"}),
            json!({"do": "start"}),
            json!({"do": "invite", "address": "100.64.0.2", "name": "mini"}),
            json!({"do": "accept", "address": "100.64.0.2", "port": 1, "name": "mini",
                "token": "gss_x", "fingerprint": "x"}),
            json!({"do": "finish", "address": "100.64.0.2"}),
            json!({"do": "stop", "address": "100.64.0.2"}),
        ] {
            let mut message = ask;
            message["type"] = json!("intercom");
            message["id"] = json!("i1");
            client.send(&message).unwrap();
            assert_eq!(
                plain::first_message(&client, HELLO_DEADLINE).unwrap(),
                json!({"type":"error", "id":"i1",
                    "message":"only this machine's owner may let its agents write to others"})
            );
        }
        assert!(!server.dir().join("intercom.json").exists());
        drop(client);
        task.join().unwrap();
    }

    /// Reading this machine's files is for whoever may run a program here:
    /// someone let in only by `--tailnet-allow-identified` is refused before
    /// anything is read. Every client's `hello` says the server reads them.
    #[cfg(unix)]
    #[test]
    fn file_reads_are_for_whoever_may_run_a_program_here() {
        let server = test_server("files-via", None);
        let (client, hello, task) = join(&server, Via::Tailnet { owner: false });
        assert_eq!(hello["files"], true, "{hello}");
        for read in [
            wire::fs_list("l1", "/", true),
            wire::fs_read("r1", "/etc/hosts", 10),
        ] {
            client.send(&read).unwrap();
            assert_eq!(
                plain::first_message(&client, HELLO_DEADLINE).unwrap(),
                json!({"type":"error", "id":read["id"],
                    "message":"only this machine's owner may read its files"})
            );
        }
        drop(client);
        task.join().unwrap();
        for via in [Via::Local, Via::Paired, Via::Tailnet { owner: true }] {
            let (owner, _, task) = join(&server, via);
            owner.send(&wire::fs_read("r1", "/", 10)).unwrap();
            let answer = plain::first_message(&owner, HELLO_DEADLINE).unwrap();
            assert_eq!(
                (&answer["type"], &answer["id"]),
                (&json!("error"), &json!("r1")),
                "{via:?}: a folder isn't read, but it was asked: {answer}"
            );
            assert_ne!(
                answer["message"],
                "only this machine's owner may read its files"
            );
            drop(owner);
            task.join().unwrap();
        }
    }

    /// Signing in to providers on this machine is for whoever may run a
    /// program here: someone let in only by `--tailnet-allow-identified` is
    /// refused every sign-in message before any helper starts. Every
    /// client's `hello` says the server signs in.
    #[cfg(unix)]
    #[test]
    fn sign_ins_are_for_whoever_may_run_a_program_here() {
        let server = test_server("login-via", None);
        let requests = [
            wire::login_open("s1"),
            wire::login_input("s1", &pi_rpc::LoginRequest::List),
            wire::login_input(
                "s1",
                &pi_rpc::LoginRequest::Install {
                    provider: "claude-code".into(),
                },
            ),
            wire::login_close("s1"),
        ];
        let (client, hello, task) = join(&server, Via::Tailnet { owner: false });
        assert_eq!(hello["login"], true, "{hello}");
        for message in &requests {
            client.send(message).unwrap();
            assert_eq!(
                plain::first_message(&client, HELLO_DEADLINE).unwrap(),
                json!({"type":"error", "id":"s1",
                    "message":"only this machine's owner may sign in to its providers"})
            );
        }
        drop(client);
        task.join().unwrap();
        // The owner is past the gate: no helper is open by that name.
        for via in [Via::Local, Via::Paired, Via::Tailnet { owner: true }] {
            let (owner, hello, task) = join(&server, via);
            assert_eq!(hello["login"], true, "{via:?}");
            for message in &requests[1..] {
                owner.send(message).unwrap();
                assert_eq!(
                    plain::first_message(&owner, HELLO_DEADLINE).unwrap(),
                    json!({"type":"error", "id":"s1", "message":"there is no such sign-in helper"}),
                    "{via:?}"
                );
            }
            drop(owner);
            task.join().unwrap();
        }
    }

    /// A Unix server whose terminals couldn't start serves without them:
    /// its `hello` doesn't say it has them, and every terminal request is
    /// refused as on Windows.
    #[cfg(unix)]
    #[test]
    fn a_server_whose_terminals_could_not_start_serves_without_them() {
        assert!(hello(false).get("terminalSessions").is_none());
        let server = test_server("terminal-none", None);
        let (client, hello, task) = join(&server, Via::Local);
        assert!(hello.get("terminalSessions").is_none(), "{hello}");
        assert_eq!(hello["exec"], true, "{hello}");
        for message in terminal_requests() {
            client.send(&message).unwrap();
            assert_eq!(
                plain::first_message(&client, HELLO_DEADLINE).unwrap(),
                json!({"type":"error", "id":message["id"], "message":"terminal sessions are unavailable"})
            );
        }
        drop(client);
        task.join().unwrap();
    }

    #[test]
    fn tailnet_options_parse_and_give_back_the_same_arguments() {
        let args = |list: &[&str]| list.iter().map(|arg| arg.to_string()).collect::<Vec<_>>();
        assert_eq!(Options::parse(&[]).unwrap(), Options::default());
        let default = Options::parse(&args(&["--tailnet"])).unwrap();
        assert_eq!(default.tailnet, Some(pi_rpc::remote::tailnet::DEFAULT_PORT));
        let open =
            Options::parse(&args(&["--tailnet-allow-identified", "--tailnet=7297"])).unwrap();
        assert_eq!(Options::parse(&open.args()).unwrap(), open);
        assert_eq!(
            Options::parse(&args(&["--web"])).unwrap().web,
            Some(web::DEFAULT_PORT)
        );
        let phone = Options::parse(&args(&["--web-local", "--web=8080", "--tailnet"])).unwrap();
        assert_eq!((phone.web, phone.web_local), (Some(8080), true));
        assert_eq!(Options::parse(&phone.args()).unwrap(), phone);
        // Behind the owner's own proxy: given back as given, in any order,
        // and replacing nothing unless any is given.
        assert_eq!(phone.proxy, None);
        let proxied = Options::parse(&args(&[
            "--web-host=Phone.Example.COM",
            "--web-owner=me@example.com",
            "--web-trusted-proxy=192.168.1.0/24",
            "--web-bind=192.168.1.10",
            "--web-trusted-proxy=10.0.0.5",
            "--web-identity-header=Cf-Access-Authenticated-User-Email",
            "--web",
        ]))
        .unwrap();
        let proxy = proxied.proxy.clone().unwrap();
        assert_eq!(proxy.bind, Some("192.168.1.10".parse().unwrap()));
        assert_eq!(proxy.trusted.len(), 2);
        assert_eq!(proxy.owner.as_deref(), Some("me@example.com"));
        assert_eq!(proxy.host.as_deref(), Some("phone.example.com"));
        assert_eq!(
            proxied.args(),
            args(&[
                "--web=47472",
                "--web-bind=192.168.1.10",
                "--web-trusted-proxy=192.168.1.0/24",
                "--web-trusted-proxy=10.0.0.5",
                "--web-identity-header=Cf-Access-Authenticated-User-Email",
                "--web-owner=me@example.com",
                "--web-host=phone.example.com",
            ])
        );
        assert_eq!(Options::parse(&proxied.args()).unwrap(), proxied);
        // A proxy on this machine, without trusted proxies.
        let here = Options::parse(&args(&[
            "--web-identity-header=X-Auth-Request-Email",
            "--web-owner=me@example.com",
        ]))
        .unwrap();
        assert_eq!(Options::parse(&here.args()).unwrap(), here);
        // Invalid combinations fail with the message of the model.
        for (wrong, why) in [
            (
                &["--web-bind=0.0.0.0"][..],
                "the bind address can't be a wildcard (0.0.0.0 or ::); name one address",
            ),
            (
                &["--web-bind=::"],
                "the bind address can't be a wildcard (0.0.0.0 or ::); name one address",
            ),
            (
                &["--web-bind=192.168.1.10"],
                "a bind address other than loopback needs at least one trusted proxy",
            ),
            (
                &["--web-trusted-proxy=10.0.0.1"],
                "trusted proxies need an identity header and an owner",
            ),
            (
                &["--web-owner=me@example.com"],
                "an identity header and an owner go together",
            ),
            (
                &["--web-identity-header=X-Email"],
                "an identity header and an owner go together",
            ),
            (
                &[
                    "--web-identity-header=bad header",
                    "--web-owner=me@example.com",
                ],
                "the identity header must be a header name (letters, digits and -)",
            ),
            (
                &["--web-identity-header=X-Email", "--web-owner="],
                "the owner can't be empty",
            ),
            (
                &["--web-host=https://phone.example.com"],
                "the public host must be a host name, without scheme or port",
            ),
            (
                &["--web-trusted-proxy=nowhere"],
                "nowhere: not an IP address or CIDR range",
            ),
            (
                &["--web-trusted-proxy=10.0.0.0/40"],
                "10.0.0.0/40: not an IP address or CIDR range",
            ),
        ] {
            let error = Options::parse(&args(wrong)).unwrap_err();
            assert_eq!(error.to_string(), why, "{wrong:?}");
        }
        assert!(Options::parse(&args(&["--web-bind=phone"])).is_err());
        // The owner reaches the service files unquoted: an e-mail or a
        // login, nothing a shell or systemd reads as more.
        for owner in [
            "a b",
            "me@x.com;rm",
            "\"me\"",
            "$HOME",
            "me%h",
            "a\\b",
            "me\n",
            "ñu",
        ] {
            let error = Options::parse(&args(&[
                "--web-identity-header=X-Email",
                &format!("--web-owner={owner}"),
            ]))
            .unwrap_err();
            assert_eq!(
                error.to_string(),
                "--web-owner: a login has only letters, digits and @ . _ + -",
                "{owner:?}"
            );
        }
        let login = Options::parse(&args(&[
            "--web-identity-header=X-Email",
            "--web-owner=Me.Name_1+phone-x@example.com",
        ]))
        .unwrap();
        assert_eq!(Options::parse(&login.args()).unwrap(), login);
        for wrong in [
            &["--web=0"][..],
            &["--tailnet=0"],
            &["--tailnet=x"],
            &["--tailnet-allow-identified"],
            &["--listen"],
        ] {
            assert!(Options::parse(&args(wrong)).is_err(), "{wrong:?}");
        }
    }
}
