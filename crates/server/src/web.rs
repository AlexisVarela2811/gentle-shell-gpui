//! Phone access: the host's web client and its API, over plain HTTP/1.1 on
//! loopback (`127.0.0.1`, and `::1` when the machine has it), for
//! `tailscale serve --bg http://127.0.0.1:<port>/<prefix>` to put HTTPS in
//! front of on the owner's tailnet, or on the one address `--web-bind`
//! names, for the owner's own HTTPS reverse proxy ([`WebProxy`]). One
//! request per connection; the event streams stay open. Every path below
//! is served only under `/<prefix>` ([`prefix`]); anything else is 404.
//!
//! - `GET /`, `/app.js`, `/app.css`, `/manifest.webmanifest`, `/sw.js`,
//!   `/icon.svg`: the client, built into the server (`crates/server/web`).
//! - `GET /api/events`: Server-Sent Events, `machines` with every machine
//!   of the hub (`hub.rs`) on connect and on every change, with what the
//!   Command center draws ([`crate::hub::center`]).
//! - `GET /api/workspaces`: the host's saved `{owner,workspaces:[{root,name,color}]}`,
//!   with `cwd` where the root's canonical folder reads otherwise. `owner`
//!   keeps them: `desktop`, or `server` on a host without the app.
//! - `POST /api/workspaces/rename` `{name,root,newName}`: `{ok:true}` from the
//!   owner, a running Desktop or this server.
//! - `POST /api/workspaces/create` `{name}` or `{root}`: the live Desktop
//!   selection `{name,root}`; this server saves only a `{root}`.
//! - `GET /api/session?machine=<id>&session=<id>`: Server-Sent Events,
//!   `snapshot` `{messages,state,questions}`, then `record` per Pi record,
//!   `resolved` `{id}`, another `snapshot` when the session hibernated and
//!   woke, and `ended` `{reason}` last. With messages before those, a
//!   snapshot has `historyBefore`, where to read them from.
//! - `POST /api/command` `{machine,session,command}`: the Pi response, or
//!   that machine's own for `{"type":"get_earlier_history","before":…}`:
//!   `{messages,historyBefore}`, the page before that place, and for
//!   `{"type":"save_file","name":…,"data":<base64>}`: `{path}`, where it kept
//!   the file for the agent ([`crate::uploads`]).
//! - `POST /api/answer` `{machine,session,id,value|confirmed|cancelled}`:
//!   `{ok:true}`, or `{error}`.
//! - `GET /api/session-details?machine=<id>&session=<id>`: the to-do of a
//!   session at work, what was said about its open question, and the question
//!   itself when the list has no room for it, `{todo?,question?,dialog?}`
//!   ([`crate::hub::details`]), or `{error}`; it wakes no agent.
//! - `GET /api/browse?machine=<id>&path=<path>`: the server's `folder`.
//! - `GET /api/theme`: the host's active terminal theme as CSS-var roles, and
//!   `app`, whether the host has the desktop app whose theme it is.
//! - `GET /api/theme?machine=<id>`: the theme that machine's desktop app
//!   wears now; 404 when it has none or doesn't answer.
//! - `GET /api/machine-themes`: `{machines:[{id,name,theme}]}`, the other
//!   connected machines that have the desktop app.
//! - `GET /api/themes`: `{themes,animated}`, the ones a phone can choose
//!   instead, alike; the animated ones have a scene behind the page.
//! - `GET /api/agents?machine=<id>`: `{agents}`, those that machine has
//!   besides Gentle Shell (`claude`, `antigravity`); 501 when its server is
//!   too old to run them.
//! - `POST /api/open` `{machine,cwd}`: `{session}`, on `agent` when given.
//! - `POST /api/restart` `{machine,session}`: start that idle session's agent
//!   again, with its conversation, folder and launch settings; `{ok:true}`,
//!   or `{error}`.
//! - `GET /api/bots?machine=<id>`: the machine's private bot names and ids.
//! - `POST /api/bot-create` `{machine,name,cwd,instructions}`: create that bot
//!   and answer `{machine,bot}` with the definition the machine now holds.
//!   The machine's own validation decides, so a bad name, folder or set of
//!   instructions is refused with its reason.
//! - `GET /api/bot-assignments?machine=<id>&botId=<id>`: the bot's history.
//! - `POST /api/bot-assignments` `{machine,botId,submissionId,text}`: the
//!   recorded assignment, not a session or running work.
//! - `GET /api/bot-assignment-replies?machine=<id>&botId=<id>&assignmentId=<id>`:
//!   queued replies in append order for one assignment.
//! - `POST /api/bot-assignment-replies` `{machine,botId,assignmentId,replyId,text}`:
//!   the recorded reply, not delivered input or running work.
//! - `GET /api/bot-assignment-run?machine=<id>&botId=<id>&assignmentId=<id>`:
//!   read delivery and session availability without starting anything.
//! - `POST /api/bot-assignment-run` `{machine,botId,assignmentId}`: explicitly
//!   start that assignment and return the same run status projection.
//! - `POST /api/bot-delete` `{machine,botId}`: delete that bot (its
//!   conversations stay) and answer `{machine,botId,deleted:true}`.
//! - `GET /api/bot-daily?machine=<id>&botId=<id>`: `{machine,botId,daily}`,
//!   the bot's daily rule (`{workKey,text}`, with `time` and `days` when
//!   chosen) or `null`, and `clock` (`{time,utcOffsetMinutes}`) when the
//!   machine's server reports it.
//! - `POST /api/bot-daily` `{machine,botId,daily}`: set that rule, or turn it
//!   off with `null`; the same answer.
//!
//! Who gets in ([`admit`]): only connections from this machine or, behind
//! the owner's own proxy, from its trusted proxies (`--web-trusted-proxy`),
//! naming this machine (`127.0.0.1`, `localhost`, `::1`), the proxy's public
//! host (`--web-host`) or its own MagicDNS name as the host, so a web page
//! elsewhere can't reach it by renaming itself to loopback. `tailscale
//! serve` adds `Tailscale-User-Login`, which must be this machine's owner in
//! Tailscale; a request without it is served only with `--web-local` (from
//! this machine), for testing. That is read from Tailscale again after
//! [`MACHINE_FOR`]. With `--web-identity-header` and `--web-owner`, the
//! proxy's header names the owner instead (compared ASCII case-insensitively,
//! `Tailscale-User-Login` ignored and Tailscale never asked); verifying the
//! proxy's signed token is not done. No CORS, and no change a page of another
//! site asks for ([`same_site`], any method but `GET`): `Sec-Fetch-Site:
//! cross-site`, or an `Origin` other than this server's own, gets 403, and a
//! `POST` must be `application/json` (415), which a page elsewhere can't
//! send without CORS. No page may show an answer in a frame. API answers are
//! never cached. Any process on this machine can send those headers, so the
//! prefix, which only the owner and the proxy know, is what keeps another
//! account out.
//!
//! Limits: [`CONNECTIONS`] at once (one more is closed at once), a request's
//! head and body within [`READ_DEADLINE`] in all, its head read and let in
//! before its body is, up to [`HEADERS`] headers (431 past them), and a body
//! only with a `Content-Length` (411).

use std::collections::{BTreeMap, HashMap};
use std::io::{Read as _, Write as _};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, TcpListener, TcpStream};
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock, mpsc};
use std::time::{Duration, Instant};

use anyhow::{Context as _, Result};
use pi_rpc::remote::proxy::{Identity, WebProxy};
use serde_json::{Value, json};

use crate::hub::{Failure, Hub};
use crate::tailnet::Tailscale;
use pi_rpc::remote::relay as wire;

mod workspaces;

/// The port phone access listens on unless told another.
pub const DEFAULT_PORT: u16 = 47472;

/// How often an idle event stream gets a comment, so proxies keep it and a
/// phone that left is noticed.
const KEEP_ALIVE: Duration = Duration::from_secs(15);

/// The longest request head, and body.
const HEAD_LIMIT: usize = 16 * 1024;
const BODY_LIMIT: usize = 1024 * 1024;
/// A message to the agent may carry images the phone already shrank: its
/// body may be larger, and take longer to arrive over a phone's network.
const COMMAND_LIMIT: usize = 24 * 1024 * 1024;
const COMMAND_DEADLINE: Duration = Duration::from_secs(120);
/// At most this many bodies larger than [`BODY_LIMIT`] are read at once;
/// another gets 503, so memory stays bounded.
const LARGE_BODIES: usize = 2;
static LARGE_READING: AtomicUsize = AtomicUsize::new(0);

/// The Desktop requests the phone may make of a session: what it answers
/// (`capabilities`), so it is asked for nothing else, what it reads, and
/// the few changes the composer offers (cancel a subagent or a job, refresh
/// the subscription usage, save a profile's edits, apply one to the session,
/// choose the session's permission mode, resume a conversation of its
/// project). Settings, the mode new sessions begin in, telemetry, other
/// projects' conversations and credentials stay with the computer.
const DESKTOP_METHODS: [&str; 21] = [
    "capabilities",
    "get_subscription_usage",
    "refresh_subscription_usage",
    "get_usage_stats",
    "list_subagents",
    "cancel_subagent",
    "list_jobs",
    "get_job_output",
    "cancel_job",
    "get_changes",
    "get_change_diff",
    "get_config",
    "list_agent_definitions",
    "get_profile_binding",
    "get_permission_mode",
    "set_permission_mode",
    "save_profile",
    "apply_profile",
    "get_status",
    "list_sessions",
    "switch_session",
];

/// The most headers a request may have.
const HEADERS: usize = 64;

/// How long a request, head and body, may take to arrive in all, and a
/// write to be taken.
const READ_DEADLINE: Duration = Duration::from_secs(10);
const WRITE_DEADLINE: Duration = Duration::from_secs(30);

/// How long a listener sleeps with nothing to accept: its stop's wait.
const ACCEPT_PAUSE: Duration = Duration::from_millis(50);

/// The most connections served at once, event streams included.
const CONNECTIONS: usize = 64;

/// How long what Tailscale says of this machine (its owner, its name) is
/// kept before it is read again.
const MACHINE_FOR: Duration = Duration::from_secs(5 * 60);

/// The client, by path: its type and its bytes, from `crates/server/web/`,
/// which is committed with the server and built into it (no build step).
const FILES: [(&str, &str, &[u8]); 15] = [
    (
        "/",
        "text/html; charset=utf-8",
        include_bytes!("../web/index.html"),
    ),
    (
        "/app.js",
        "text/javascript; charset=utf-8",
        include_bytes!("../web/app.js"),
    ),
    (
        "/dom.js",
        "text/javascript; charset=utf-8",
        include_bytes!("../web/dom.js"),
    ),
    (
        "/rich.js",
        "text/javascript; charset=utf-8",
        include_bytes!("../web/rich.js"),
    ),
    (
        "/surfaces.js",
        "text/javascript; charset=utf-8",
        include_bytes!("../web/surfaces.js"),
    ),
    (
        "/profiles.js",
        "text/javascript; charset=utf-8",
        include_bytes!("../web/profiles.js"),
    ),
    (
        "/sky.js",
        "text/javascript; charset=utf-8",
        include_bytes!("../web/sky.js"),
    ),
    (
        "/scenes.js",
        "text/javascript; charset=utf-8",
        include_bytes!("../web/scenes.js"),
    ),
    (
        "/app.css",
        "text/css; charset=utf-8",
        include_bytes!("../web/app.css"),
    ),
    (
        "/manifest.webmanifest",
        "application/manifest+json",
        include_bytes!("../web/manifest.webmanifest"),
    ),
    (
        "/sw.js",
        "text/javascript; charset=utf-8",
        include_bytes!("../web/sw.js"),
    ),
    (
        "/icon.svg",
        "image/svg+xml",
        include_bytes!("../web/icon.svg"),
    ),
    // PNG for what can't read SVG: Android's notification icons (the badge,
    // a white silhouette on transparent), iOS's home screen.
    (
        "/icon-192.png",
        "image/png",
        include_bytes!("../web/icon-192.png"),
    ),
    (
        "/icon-512.png",
        "image/png",
        include_bytes!("../web/icon-512.png"),
    ),
    (
        "/badge.png",
        "image/png",
        include_bytes!("../web/badge.png"),
    ),
];

/// Give the offline-capable shell only the static catalog text it uses, not
/// private bot data. Keep both languages in the shell for browser selection.
fn localized_index(template: &[u8]) -> &[u8] {
    static INDEX: OnceLock<String> = OnceLock::new();
    INDEX
        .get_or_init(|| {
            let catalogs = [
                ("en", include_str!("../../core/locales/en.json")),
                ("es", include_str!("../../core/locales/es.json")),
            ]
            .into_iter()
            .map(|(language, catalog)| {
                let mut catalog: BTreeMap<String, String> =
                    serde_json::from_str(catalog).expect("valid interface catalog");
                catalog.retain(|key, _| {
                    key.starts_with("phone.bots.")
                        || key.starts_with("phone.ui.")
                        || key.starts_with("bots.status.")
                        || key.starts_with("session.permission.")
                        || key.starts_with("session.permissions.mode_")
                        || key.starts_with("session.trust.")
                        || matches!(
                            key.as_str(),
                            "bots.title"
                                | "bots.reload"
                                | "bots.unavailable"
                                | "bots.loading"
                                | "bots.list_failed"
                                | "bots.empty"
                        )
                });
                (language, catalog)
            })
            .collect::<BTreeMap<_, _>>();
            let json = serde_json::to_string(&catalogs)
                .expect("interface texts serialize")
                .replace('<', "\\u003c");
            std::str::from_utf8(template)
                .expect("index is UTF-8")
                .replace("<!--BOT_TEXT-->", &json)
        })
        .as_bytes()
}

/// Phone access listening.
pub struct Running {
    pub port: u16,
    /// The secret first path segment it serves under.
    pub prefix: String,
    /// The proxy settings it serves with: it is served again when they
    /// change.
    pub proxy: WebProxy,
    stop: Arc<AtomicBool>,
    threads: Vec<std::thread::JoinHandle<()>>,
}

impl Running {
    /// Stop listening: once this returns, nothing listens on its port. Event
    /// streams end at their next keep-alive.
    pub fn stop(self) {
        self.stop.store(true, Ordering::SeqCst);
        for thread in self.threads {
            let _ = thread.join();
        }
    }
}

/// A socket listening for the phone. Its port closes with it, even while a
/// child being started still holds a copy ([`pi_rpc::remote::close_port`]).
struct Listener(TcpListener);

impl Drop for Listener {
    fn drop(&mut self) {
        pi_rpc::remote::close_port(&self.0);
    }
}

/// Phone access bound to its port, not serving yet.
pub struct Bound {
    port: u16,
    prefix: String,
    listeners: Vec<Listener>,
    state: std::path::PathBuf,
}

/// What `web.json` in `file` keeps: whether phone access is on and its port
/// (`default_port` without), and how it sits behind the owner's own proxy:
/// the default proxy when there is no file or it names none; when the file
/// can't be read or its proxy settings fail [`WebProxy::from_json`], why,
/// for phone access not to serve with others than the owner saved.
pub fn read_settings(
    file: &Path,
    default_port: u16,
) -> (crate::tailnet::Switch, Result<WebProxy, String>) {
    let switch = crate::tailnet::Switch::read(file, default_port);
    let proxy = match std::fs::read_to_string(file) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(WebProxy::default()),
        Err(error) => Err(error.to_string()),
        Ok(text) => serde_json::from_str::<Value>(&text)
            .map_err(|error| error.to_string())
            .and_then(|saved| WebProxy::from_json(&saved)),
    };
    let proxy = proxy.map_err(|why| {
        format!("the saved proxy settings are invalid: {why}; save them again or remove web.json")
    });
    (switch, proxy)
}

/// Whom the settings saved in `state` let in; none when they can't be used.
pub fn saved_identity(state: &Path) -> Option<Identity> {
    let (_, proxy) = read_settings(&state.join("web.json"), DEFAULT_PORT);
    proxy.ok().map(|proxy| proxy.identity())
}

/// Keep `switch` and `proxy` in `file`, owner only: `{"enabled","port"}`,
/// and the proxy's fields when it isn't the default.
pub fn write_settings(file: &Path, switch: crate::tailnet::Switch, proxy: &WebProxy) -> Result<()> {
    let mut text = json!({"enabled": switch.enabled, "port": switch.port});
    if *proxy != WebProxy::default()
        && let (Some(text), Value::Object(fields)) = (text.as_object_mut(), proxy.to_json())
    {
        text.extend(fields);
    }
    crate::saved::write_private(file, &text.to_string())
}

/// Take `port` for the phone, with the prefix kept in `state` for whom
/// `proxy` lets in: on the one address it names, else on loopback
/// (`127.0.0.1` and `::1`).
pub fn bind(port: u16, state: &Path, proxy: &WebProxy) -> Result<Bound> {
    let prefix = prefix(state, &proxy.identity())?;
    let mut listeners = Vec::new();
    match proxy.bind {
        Some(address) => listeners
            .push(Listener(TcpListener::bind((address, port)).with_context(
                || format!("could not listen on {address} port {port}"),
            )?)),
        None => {
            listeners.push(Listener(
                TcpListener::bind((Ipv4Addr::LOCALHOST, port))
                    .with_context(|| format!("could not listen on 127.0.0.1 port {port}"))?,
            ));
            match TcpListener::bind((Ipv6Addr::LOCALHOST, port)) {
                Ok(listener) => listeners.push(Listener(listener)),
                Err(error) => eprintln!("phone access: not on [::1]:{port}: {error}"),
            }
        }
    }
    for listener in &listeners {
        // Polled, so a stop needs no caller to wake it.
        listener.0.set_nonblocking(true)?;
    }
    Ok(Bound {
        port,
        prefix,
        listeners,
        state: state.to_path_buf(),
    })
}

impl Bound {
    /// Serve `hub`'s machines, admitting as `proxy` says; `local`: without
    /// the header that names the owner too, from this machine
    /// (`--web-local`). Failing, nothing it started is left listening.
    pub fn serve(self, hub: Arc<Hub>, local: bool, proxy: &WebProxy) -> Result<Running> {
        // Notifications: a phone that subscribed hears of what needs its
        // owner while phone access serves; one sender per hub, however
        // often serving starts again.
        let push = notifications(&hub, &self.state, proxy);
        let auth = Arc::new(Auth {
            local,
            proxy: proxy.clone(),
            prefix: self.prefix.clone(),
            machine: Mutex::default(),
            push,
        });
        let open = Arc::new(AtomicUsize::new(0));
        let mut running = Running {
            port: self.port,
            prefix: self.prefix,
            proxy: proxy.clone(),
            stop: Arc::new(AtomicBool::new(false)),
            threads: Vec::new(),
        };
        let addresses: Vec<String> = self
            .listeners
            .iter()
            .filter_map(|listener| listener.0.local_addr().ok())
            .map(|address| address.ip().to_string())
            .collect();
        for listener in self.listeners {
            let (hub, auth, stop, open) = (
                hub.clone(),
                auth.clone(),
                running.stop.clone(),
                open.clone(),
            );
            let spawned = std::thread::Builder::new()
                .name("web".into())
                .spawn(move || accept(&listener, &hub, &auth, &stop, &open));
            match spawned {
                Ok(thread) => running.threads.push(thread),
                Err(error) => {
                    running.stop();
                    return Err(error).context("could not serve phone access");
                }
            }
        }
        eprintln!(
            "phone access: listening on {} port {}",
            addresses.join(" and "),
            running.port
        );
        Ok(running)
    }
}

/// One connection served, counted while it is held.
struct Slot(Arc<AtomicUsize>);

impl Drop for Slot {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

fn accept(
    listener: &Listener,
    hub: &Arc<Hub>,
    auth: &Arc<Auth>,
    stop: &Arc<AtomicBool>,
    open: &Arc<AtomicUsize>,
) {
    while !stop.load(Ordering::SeqCst) {
        let Ok((socket, peer)) = listener.0.accept() else {
            std::thread::sleep(ACCEPT_PAUSE);
            continue;
        };
        // Past the cap, closed at once.
        let slot = Slot(open.clone());
        if open.fetch_add(1, Ordering::SeqCst) >= CONNECTIONS {
            continue;
        }
        if socket.set_nonblocking(false).is_err() {
            continue;
        }
        let (hub, auth, stop) = (hub.clone(), auth.clone(), stop.clone());
        let _ = std::thread::Builder::new()
            .name("web-request".into())
            .spawn(move || {
                let _slot = slot;
                serve(socket, peer, &hub, &auth, &stop);
            });
    }
}

/// Who may use phone access.
struct Auth {
    /// `--web-local`: requests without the header that names the owner
    /// too, from this machine.
    local: bool,
    /// How it sits behind the owner's own proxy; the default without.
    proxy: WebProxy,
    prefix: String,
    /// What Tailscale says of this machine, and when it was read.
    machine: Mutex<Option<(Instant, Machine)>>,
    /// Web Push, when its key could be read or made.
    push: Option<Arc<crate::push::Sender>>,
}

/// This machine as Tailscale says it.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Machine {
    /// Its owner's login; empty for a tagged machine.
    owner: String,
    /// Its MagicDNS name, without the trailing dot.
    name: Option<String>,
}

impl Auth {
    fn machine(&self) -> Result<Machine, String> {
        self.machine_at(Instant::now(), || {
            let status = Tailscale::find()
                .and_then(|tailscale| tailscale.status())
                .map_err(|error| format!("{error:#}"))?;
            Ok(Machine {
                owner: status.owner_login,
                name: status.name,
            })
        })
    }

    /// What was read within [`MACHINE_FOR`] of `now`, else what `read` says.
    fn machine_at(
        &self,
        now: Instant,
        read: impl FnOnce() -> Result<Machine, String>,
    ) -> Result<Machine, String> {
        if let Some((at, machine)) = self.machine.lock().unwrap().as_ref()
            && now.saturating_duration_since(*at) < MACHINE_FOR
        {
            return Ok(machine.clone());
        }
        let machine = read()?;
        *self.machine.lock().unwrap() = Some((now, machine.clone()));
        Ok(machine)
    }
}

/// Whose `<state>/web-prefix` is ([`Identity::to_json`]). Without this file,
/// as an older server left it, the default identity's: Tailscale's owner;
/// anything else in it, nobody's.
const PREFIX_IDENTITY: &str = "web-prefix-identity.json";

/// The secret path prefix, 64 hex digits, owner-only in `<state>/web-prefix`;
/// made on first use, again once that file is deleted, and again when it
/// was served to another than `identity`: a route left from then (a
/// `tailscale serve` that sends any header it gets) reaches nothing.
fn prefix(state: &Path, identity: &Identity) -> Result<String> {
    let file = state.join("web-prefix");
    let whose = state.join(PREFIX_IDENTITY);
    let same = match std::fs::read_to_string(&whose) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            *identity == Identity::default()
        }
        Err(_) => false,
        Ok(text) => serde_json::from_str::<Value>(&text)
            .ok()
            .and_then(|saved| Identity::from_json(&saved))
            .is_some_and(|saved| saved == *identity),
    };
    if same && let Ok(saved) = std::fs::read_to_string(&file) {
        let saved = saved.trim();
        if saved.len() == 64 && saved.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Ok(saved.to_string());
        }
    }
    let changed = !same && file.exists();
    let prefix = crate::local::token()?;
    // The prefix first: stopped between the two, it is made again.
    crate::saved::write_private(&file, &prefix).context("could not save the phone prefix")?;
    if !same {
        crate::saved::write_private(&whose, &identity.to_json().to_string())
            .context("could not save whose the phone prefix is")?;
    }
    if changed {
        eprintln!(
            "phone access: its address changed with who is let in; \
             run `gentle-shell-server phone-url` for the new one"
        );
    }
    Ok(prefix)
}

/// `path` within `/<prefix>` (`/` for the prefix itself); none outside it.
fn under<'a>(path: &'a str, prefix: &str) -> Option<&'a str> {
    use subtle::ConstantTimeEq as _;
    let (head, rest) = path.strip_prefix('/')?.split_at_checked(prefix.len())?;
    let rest = if rest.is_empty() { "/" } else { rest };
    let secret = bool::from(head.as_bytes().ct_eq(prefix.as_bytes()));
    (secret && rest.starts_with('/')).then_some(rest)
}

/// Whether a request from `peer` naming `host`, whose headers `header`
/// reads (every value of one), is served; why not. A login header sent
/// twice names nobody. `machine` reads this machine as Tailscale says it,
/// and is not asked when `proxy` names the owner's login header.
fn admit<'a>(
    peer: IpAddr,
    host: Option<&str>,
    header: impl Fn(&str) -> Vec<&'a str>,
    local: bool,
    proxy: &WebProxy,
    machine: impl Fn() -> Result<Machine, String>,
) -> Result<(), String> {
    let here = peer.to_canonical().is_loopback();
    if !here && !proxy.trusts(peer) {
        return Err(if proxy.trusted.is_empty() {
            "phone access answers only on this machine"
        } else {
            "phone access answers only on this machine or through a trusted proxy"
        }
        .into());
    }
    let name = host.map(host_name).unwrap_or_default();
    let named = match name.as_str() {
        "127.0.0.1" | "localhost" | "::1" => true,
        "" => false,
        name if proxy.host.as_deref().is_some_and(|own| own == name) => true,
        name => machine().is_ok_and(|machine| {
            machine
                .name
                .is_some_and(|own| own.eq_ignore_ascii_case(name))
        }),
    };
    if !named {
        return Err("phone access answers only as this machine or its own tailnet name".into());
    }
    // With the proxy's header, a request without it is refused from every
    // peer, this machine included: `--web-local` doesn't open it.
    if let (Some(name), Some(owner)) = (&proxy.identity_header, &proxy.owner) {
        return match header(name).as_slice() {
            [login] if login.trim().eq_ignore_ascii_case(owner.trim()) => Ok(()),
            [login] => Err(format!("{} is not phone access's owner", login.trim())),
            _ => Err("phone access answers through your proxy, to its owner".into()),
        };
    }
    match header("tailscale-user-login").as_slice() {
        &[login] => {
            let owner = machine()?.owner;
            if owner.is_empty() {
                Err("this machine is tagged in Tailscale, so it has no owner to let in".into())
            } else if owner == login {
                Ok(())
            } else {
                Err(format!("{login} is not this machine's owner in Tailscale"))
            }
        }
        [] if local && here => Ok(()),
        _ => Err("phone access answers through tailscale serve, to this machine's owner".into()),
    }
}

/// The name in `host` (a `Host` header: a name, an IPv4 or a bracketed IPv6
/// address, and maybe a port), lowercase.
fn host_name(host: &str) -> String {
    let name = match host.strip_prefix('[') {
        Some(bracketed) => bracketed.split(']').next().unwrap_or_default(),
        None => match host.rsplit_once(':') {
            Some((name, port)) if port.chars().all(|c| c.is_ascii_digit()) => name,
            _ => host,
        },
    };
    name.to_ascii_lowercase()
}

/// Why `request` looks sent by a page of another site, which isn't
/// served: the browser says so (`Sec-Fetch-Site`), or names an `Origin`
/// that isn't this server's own (`http` or `https` with its `Host`).
fn same_site(request: &Request) -> Result<(), String> {
    let refused = || Err("phone access answers only its own pages".to_string());
    if request
        .header("sec-fetch-site")
        .is_some_and(|site| site.trim().eq_ignore_ascii_case("cross-site"))
    {
        return refused();
    }
    let Some(origin) = request.header("origin") else {
        return Ok(());
    };
    let host = request.header("host").unwrap_or_default().trim();
    let own = origin
        .trim()
        .split_once("://")
        .is_some_and(|(scheme, authority)| {
            ["http", "https"].contains(&scheme.to_ascii_lowercase().as_str())
                && !host.is_empty()
                && authority.eq_ignore_ascii_case(host)
        });
    if own { Ok(()) } else { refused() }
}

/// Whether `request`'s body is JSON, as its `Content-Type` says.
fn is_json(request: &Request) -> bool {
    request
        .header("content-type")
        .and_then(|kind| kind.split(';').next())
        .is_some_and(|kind| kind.trim().eq_ignore_ascii_case("application/json"))
}

/// A request as read.
struct Request {
    method: String,
    path: String,
    query: HashMap<String, String>,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
}

impl Request {
    fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(key, _)| key.eq_ignore_ascii_case(name))
            .map(|(_, value)| value.as_str())
    }

    /// Every value of the header `name`, as sent.
    fn header_values(&self, name: &str) -> Vec<&str> {
        self.headers
            .iter()
            .filter(|(key, _)| key.eq_ignore_ascii_case(name))
            .map(|(_, value)| value.as_str())
            .collect()
    }

    fn query(&self, name: &str) -> Option<&str> {
        self.query.get(name).map(String::as_str)
    }
}

/// The request head at the start of `buffer`: its length and the request,
/// without its body; none while it is cut short.
fn parse_head(buffer: &[u8]) -> Result<Option<(usize, Request)>, (u16, String)> {
    let bad = |why: &str| (400, why.to_string());
    let mut headers = [httparse::EMPTY_HEADER; HEADERS];
    let mut parsed = httparse::Request::new(&mut headers);
    let head = match parsed.parse(buffer) {
        Ok(httparse::Status::Complete(head)) => head,
        Ok(httparse::Status::Partial) if buffer.len() < HEAD_LIMIT => return Ok(None),
        Ok(httparse::Status::Partial) => {
            return Err((431, "the request head is too long".into()));
        }
        Err(httparse::Error::TooManyHeaders) => {
            return Err((431, format!("a request may have at most {HEADERS} headers")));
        }
        Err(_) => return Err(bad("not an HTTP request")),
    };
    let target = parsed.path.unwrap_or_default();
    let (path, query) = split_target(target).ok_or_else(|| bad("a bad request path"))?;
    let request = Request {
        method: parsed.method.unwrap_or_default().to_string(),
        path,
        query,
        headers: parsed
            .headers
            .iter()
            .map(|header| {
                let value = String::from_utf8_lossy(header.value).into_owned();
                (header.name.to_string(), value)
            })
            .collect(),
        body: Vec::new(),
    };
    Ok(Some((head, request)))
}

/// Read what comes next on `stream` into `chunk`, by `deadline`.
fn receive(
    stream: &mut TcpStream,
    chunk: &mut [u8],
    deadline: Instant,
) -> Result<usize, (u16, String)> {
    let late = || (408, "the request took too long".to_string());
    let left = deadline
        .checked_duration_since(Instant::now())
        .filter(|left| !left.is_zero())
        .ok_or_else(late)?;
    stream.set_read_timeout(Some(left)).map_err(|_| late())?;
    match stream.read(chunk) {
        Ok(0) => Err((400, "the request ended early".into())),
        Ok(read) => Ok(read),
        Err(error)
            if matches!(
                error.kind(),
                std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
            ) =>
        {
            Err(late())
        }
        Err(_) => Err((400, "the request did not arrive".into())),
    }
}

/// Read one request's head from `stream` by `deadline`: the request, and
/// what came after its head; the status and why, when it can't be.
fn read_head(
    stream: &mut TcpStream,
    deadline: Instant,
) -> Result<(Request, Vec<u8>), (u16, String)> {
    let mut buffer = Vec::new();
    let mut chunk = [0u8; 4096];
    loop {
        let read = receive(stream, &mut chunk, deadline)?;
        buffer.extend_from_slice(&chunk[..read]);
        if let Some((head, request)) = parse_head(&buffer)? {
            return Ok((request, buffer.split_off(head)));
        }
    }
}

/// Read `request`'s body, which starts with `body`, from `stream` by
/// `deadline`.
fn read_body(
    stream: &mut TcpStream,
    deadline: Instant,
    request: &Request,
    mut body: Vec<u8>,
    limit: usize,
) -> Result<Vec<u8>, (u16, String)> {
    if request.header("transfer-encoding").is_some() {
        return Err((411, "a body must come with a Content-Length".into()));
    }
    let length = match request.header("content-length") {
        None => 0,
        Some(length) => length
            .trim()
            .parse::<usize>()
            .map_err(|_| (400, "a bad Content-Length".to_string()))?,
    };
    if length > limit {
        return Err((413, format!("a body may be at most {limit} bytes")));
    }
    let _large = if length > BODY_LIMIT {
        Some(Large::take().ok_or((503, "too many large requests at once".to_string()))?)
    } else {
        None
    };
    let mut chunk = [0u8; 4096];
    while body.len() < length {
        let read = receive(stream, &mut chunk, deadline)?;
        body.extend_from_slice(&chunk[..read]);
    }
    body.truncate(length);
    Ok(body)
}

/// One of the [`LARGE_BODIES`] bodies being read, until dropped.
struct Large;

impl Large {
    fn take() -> Option<Self> {
        let mut reading = LARGE_READING.load(Ordering::SeqCst);
        loop {
            if reading >= LARGE_BODIES {
                return None;
            }
            match LARGE_READING.compare_exchange_weak(
                reading,
                reading + 1,
                Ordering::SeqCst,
                Ordering::SeqCst,
            ) {
                Ok(_) => return Some(Self),
                Err(now) => reading = now,
            }
        }
    }
}

impl Drop for Large {
    fn drop(&mut self) {
        LARGE_READING.fetch_sub(1, Ordering::SeqCst);
    }
}

/// A request target's path and its query's fields, decoded.
fn split_target(target: &str) -> Option<(String, HashMap<String, String>)> {
    let (path, query) = target.split_once('?').unwrap_or((target, ""));
    let mut fields = HashMap::new();
    for pair in query.split('&').filter(|pair| !pair.is_empty()) {
        let (key, value) = pair.split_once('=').unwrap_or((pair, ""));
        fields.insert(decode(key)?, decode(value)?);
    }
    Some((decode(path)?, fields))
}

/// `text` with its `%XX` escapes and `+` decoded; none when they aren't
/// UTF-8 or are cut short.
fn decode(text: &str) -> Option<String> {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut at = 0;
    while at < bytes.len() {
        match bytes[at] {
            b'%' => {
                let hex = std::str::from_utf8(bytes.get(at + 1..at + 3)?).ok()?;
                out.push(u8::from_str_radix(hex, 16).ok()?);
                at += 3;
            }
            b'+' => {
                out.push(b' ');
                at += 1;
            }
            byte => {
                out.push(byte);
                at += 1;
            }
        }
    }
    String::from_utf8(out).ok()
}

/// Answer one request on `stream`.
fn serve(mut stream: TcpStream, peer: SocketAddr, hub: &Hub, auth: &Auth, stop: &AtomicBool) {
    let _ = stream.set_write_timeout(Some(WRITE_DEADLINE));
    let deadline = Instant::now() + READ_DEADLINE;
    let failed = |stream: &mut TcpStream, (status, why): (u16, String)| {
        let _ = reply(stream, status, &json!({"error": why}));
    };
    let (mut request, rest) = match read_head(&mut stream, deadline) {
        Ok(read) => read,
        Err(error) => return failed(&mut stream, error),
    };
    let Some(path) = under(&request.path, &auth.prefix).map(str::to_string) else {
        return failed(&mut stream, (404, "not found".into()));
    };
    let path = path.as_str();
    // Let in from the head, before its body is read.
    let admitted = admit(
        peer.ip(),
        request.header("host"),
        |name| request.header_values(name),
        auth.local,
        &auth.proxy,
        || auth.machine(),
    )
    // Only what changes something needs to come from its own pages: a GET
    // from a link elsewhere (the URL in a chat) opens the app, and another
    // site can't read what a GET answers without CORS.
    .and_then(|()| match request.method.as_str() {
        "GET" => Ok(()),
        _ => same_site(&request),
    });
    if let Err(why) = admitted {
        eprintln!("phone access: refused {} {path}: {why}", request.method);
        return failed(&mut stream, (403, why));
    }
    if request.method == "POST" && !is_json(&request) {
        let why = "a request body must be application/json".to_string();
        return failed(&mut stream, (415, why));
    }
    // Only a message to the agent, which may carry images, may be large.
    let (limit, deadline) = match (request.method.as_str(), path) {
        ("POST", "/api/command") => (COMMAND_LIMIT, Instant::now() + COMMAND_DEADLINE),
        _ => (BODY_LIMIT, deadline),
    };
    match read_body(&mut stream, deadline, &request, rest, limit) {
        Ok(body) => request.body = body,
        Err(error) => return failed(&mut stream, error),
    }
    // Phone access may have been switched off, or serve others, while the
    // body arrived.
    if request.method == "POST" && stop.load(Ordering::SeqCst) {
        let why = "phone access stopped or changed since this request was let in".to_string();
        return failed(&mut stream, (403, why));
    }
    // `/<prefix>` alone: the client's relative URLs need the trailing slash.
    if request.path.len() == auth.prefix.len() + 1 {
        let _ = stream.write_all(
            format!(
                "HTTP/1.1 308 Permanent Redirect\r\nLocation: /{}/\r\nContent-Length: 0\r\n\
                 Connection: close\r\n\r\n",
                auth.prefix
            )
            .as_bytes(),
        );
        return;
    }
    let answered = match (request.method.as_str(), path) {
        ("GET", "/api/events") => {
            events(stream, hub, stop);
            return;
        }
        ("GET", "/api/session") => {
            session(stream, hub, &request, stop);
            return;
        }
        ("POST", "/api/command") => command(hub, &request),
        ("POST", "/api/answer") => answer(hub, &request),
        ("GET", "/api/session-details") => session_details(hub, &request),
        ("GET", "/api/browse") => browse(hub, &request),
        ("GET", "/api/workspaces") => workspaces::catalog(hub.state()),
        ("POST", "/api/workspaces/rename") => workspaces::rename(hub.state(), &request),
        ("POST", "/api/workspaces/create") => workspaces::create(hub.state(), &request),
        ("GET", "/api/bots") => bots(hub, &request),
        ("POST", "/api/bot-create") => create_bot(hub, &request),
        ("GET", "/api/bot-assignments") => bot_history(hub, &request),
        ("POST", "/api/bot-assignments") => submit_bot_assignment(hub, &request),
        ("GET", "/api/bot-assignment-replies") => bot_assignment_replies(hub, &request),
        ("POST", "/api/bot-assignment-replies") => append_bot_assignment_reply(hub, &request),
        ("GET", "/api/bot-assignment-run") => bot_assignment_run(hub, &request),
        ("POST", "/api/bot-assignment-run") => start_bot_assignment(hub, &request),
        ("GET", "/api/bot-daily") => bot_daily(hub, &request),
        ("POST", "/api/bot-daily") => set_bot_daily(hub, &request),
        ("POST", "/api/bot-delete") => delete_bot(hub, &request),
        ("GET", "/api/theme") => theme(hub, &request),
        ("GET", "/api/machine-themes") => Ok(json!({"machines": hub.themes()})),
        ("GET", "/api/themes") => Ok(crate::theme::presets()),
        ("GET", "/api/agents") => agents(hub, &request),
        ("POST", "/api/open") => open(hub, &request),
        ("POST", "/api/desktop") => desktop(hub, &request),
        ("POST", "/api/approve") => approve(hub, &request),
        ("GET", "/api/push") => push_state(auth, &request),
        ("POST", "/api/push") => push_change(auth, &request),
        ("POST", "/api/close") => close(hub, &request),
        ("POST", "/api/restart") => restart(hub, &request),
        (
            _,
            "/api/events" | "/api/session" | "/api/browse" | "/api/bots" | "/api/bot-assignments",
        )
        | (
            _,
            "/api/bot-assignment-replies"
            | "/api/bot-assignment-run"
            | "/api/bot-daily"
            | "/api/bot-delete"
            | "/api/bot-create"
            | "/api/theme"
            | "/api/machine-themes"
            | "/api/themes"
            | "/api/agents",
        )
        | (_, "/api/command" | "/api/answer" | "/api/open" | "/api/desktop")
        | (_, "/api/session-details")
        | (_, "/api/approve" | "/api/push" | "/api/close" | "/api/restart")
        | (_, "/api/workspaces" | "/api/workspaces/rename" | "/api/workspaces/create") => {
            Err((405, "that method is not served there".into()))
        }
        (_, path) if path.starts_with("/api/") => Err((404, "no such API".into())),
        ("GET", path) => {
            let _ = match FILES.iter().find(|(served, _, _)| *served == path) {
                Some(("/", kind, bytes)) => {
                    send(&mut stream, 200, kind, localized_index(bytes), false)
                }
                Some(("/scenes.js", kind, bytes)) => {
                    send(&mut stream, 200, kind, crate::scene::script(bytes), false)
                }
                Some((_, kind, bytes)) => send(&mut stream, 200, kind, bytes, false),
                None => send(
                    &mut stream,
                    404,
                    "text/plain; charset=utf-8",
                    b"not found",
                    false,
                ),
            };
            return;
        }
        _ => Err((405, "that method is not served there".into())),
    };
    let _ = match answered {
        Ok(body) => reply(&mut stream, 200, &body),
        Err((status, why)) => reply(&mut stream, status, &json!({"error": why})),
    };
}

type Answer = Result<Value, (u16, String)>;

/// `request`'s body as a JSON object.
fn body(request: &Request) -> Result<Value, (u16, String)> {
    serde_json::from_slice::<Value>(&request.body)
        .ok()
        .filter(Value::is_object)
        .ok_or((400, "the body must be a JSON object".into()))
}

/// `value[field]`, text.
fn text<'a>(value: &'a Value, field: &str) -> Result<&'a str, (u16, String)> {
    value[field]
        .as_str()
        .ok_or_else(|| (400, format!("{field} must be text")))
}

/// What a failure answers: a refusal is the machine's answer.
fn failed(failure: Failure) -> Answer {
    match failure {
        Failure::Unknown(why) => Err((404, why)),
        Failure::Unreachable(why) => Err((502, why)),
        Failure::Refused(why) => Ok(json!({"error": why})),
        Failure::Unsupported(why) => Err((501, why)),
    }
}

fn bots(hub: &Hub, request: &Request) -> Answer {
    let machine = request
        .query("machine")
        .ok_or((400, "machine is required".into()))?;
    hub.bots(machine).or_else(failed)
}

fn create_bot(hub: &Hub, request: &Request) -> Answer {
    let body = body(request)?;
    if body.as_object().is_none_or(|fields| fields.len() != 4) {
        return Err((
            400,
            "expected only machine, name, cwd and instructions".into(),
        ));
    }
    let fields = json!({
        "name": text(&body, "name")?,
        "cwd": text(&body, "cwd")?,
        "instructions": text(&body, "instructions")?,
    });
    let spec = wire::BotSpec::parse(&fields).map_err(|why| (400, why))?;
    hub.bot_create(text(&body, "machine")?, &spec)
        .or_else(failed)
}

fn bot_history(hub: &Hub, request: &Request) -> Answer {
    let machine = request
        .query("machine")
        .ok_or((400, "machine is required".into()))?;
    let bot = request
        .query("botId")
        .ok_or((400, "botId is required".into()))?;
    hub.bot_history(machine, bot).or_else(failed)
}

fn submit_bot_assignment(hub: &Hub, request: &Request) -> Answer {
    let body = body(request)?;
    if body.as_object().is_none_or(|fields| fields.len() != 4) {
        return Err((
            400,
            "expected only machine, botId, submissionId and text".into(),
        ));
    }
    hub.submit_bot_assignment(
        text(&body, "machine")?,
        text(&body, "botId")?,
        text(&body, "submissionId")?,
        text(&body, "text")?,
    )
    .or_else(failed)
}

fn bot_assignment_replies(hub: &Hub, request: &Request) -> Answer {
    let machine = request
        .query("machine")
        .ok_or((400, "machine is required".into()))?;
    let bot = request
        .query("botId")
        .ok_or((400, "botId is required".into()))?;
    let assignment = request
        .query("assignmentId")
        .ok_or((400, "assignmentId is required".into()))?;
    hub.bot_assignment_replies(machine, bot, assignment)
        .or_else(failed)
}

fn append_bot_assignment_reply(hub: &Hub, request: &Request) -> Answer {
    let body = body(request)?;
    if body.as_object().is_none_or(|fields| fields.len() != 5) {
        return Err((
            400,
            "expected only machine, botId, assignmentId, replyId and text".into(),
        ));
    }
    hub.append_bot_assignment_reply(
        text(&body, "machine")?,
        text(&body, "botId")?,
        text(&body, "assignmentId")?,
        text(&body, "replyId")?,
        text(&body, "text")?,
    )
    .or_else(failed)
}

fn bot_assignment_run(hub: &Hub, request: &Request) -> Answer {
    let machine = request
        .query("machine")
        .ok_or((400, "machine is required".into()))?;
    let bot = request
        .query("botId")
        .ok_or((400, "botId is required".into()))?;
    let assignment = request
        .query("assignmentId")
        .ok_or((400, "assignmentId is required".into()))?;
    hub.bot_assignment_run(machine, bot, assignment, false)
        .or_else(failed)
}

fn start_bot_assignment(hub: &Hub, request: &Request) -> Answer {
    let body = body(request)?;
    if body.as_object().is_none_or(|fields| fields.len() != 3) {
        return Err((400, "expected only machine, botId and assignmentId".into()));
    }
    hub.bot_assignment_run(
        text(&body, "machine")?,
        text(&body, "botId")?,
        text(&body, "assignmentId")?,
        true,
    )
    .or_else(failed)
}

fn bot_daily(hub: &Hub, request: &Request) -> Answer {
    let machine = request
        .query("machine")
        .ok_or((400, "machine is required".into()))?;
    let bot = request
        .query("botId")
        .ok_or((400, "botId is required".into()))?;
    hub.bot_daily(machine, bot, None).or_else(failed)
}

fn set_bot_daily(hub: &Hub, request: &Request) -> Answer {
    let body = body(request)?;
    let Some(daily) = body
        .get("daily")
        .filter(|_| body.as_object().is_some_and(|fields| fields.len() == 3))
    else {
        return Err((400, "expected only machine, botId and daily".into()));
    };
    hub.bot_daily(text(&body, "machine")?, text(&body, "botId")?, Some(daily))
        .or_else(failed)
}

fn delete_bot(hub: &Hub, request: &Request) -> Answer {
    let body = body(request)?;
    if body.as_object().is_none_or(|fields| fields.len() != 2) {
        return Err((400, "expected only machine and botId".into()));
    }
    hub.bot_delete(text(&body, "machine")?, text(&body, "botId")?)
        .or_else(failed)
}

fn command(hub: &Hub, request: &Request) -> Answer {
    let body = body(request)?;
    let (machine, session) = (text(&body, "machine")?, text(&body, "session")?);
    if !body["command"].is_object() {
        return Err((400, "command must be a JSON object".into()));
    }
    hub.command(machine, session, body["command"].clone())
        .or_else(failed)
}

fn answer(hub: &Hub, request: &Request) -> Answer {
    let body = body(request)?;
    let (machine, session) = (text(&body, "machine")?, text(&body, "session")?);
    match hub.answer(machine, session, text(&body, "id")?, &body) {
        Ok(()) => Ok(json!({"ok": true})),
        Err(failure) => failed(failure),
    }
}

/// The hub's notification sender, however often serving starts again with
/// that hub; replaced when it serves with another.
type Started = Option<(std::sync::Weak<Hub>, Arc<crate::push::Sender>)>;
static STARTED: Mutex<Started> = Mutex::new(None);

/// Drop every Web Push subscription, the one serving with and the file
/// keeping them: when the saved owner changes, the phones enrolled for the
/// old one are not the new owner's, and hear no more of its sessions. The
/// error says when the clearing could not be persisted: whoever accepts
/// the change must refuse it then, so a restart can never load the old
/// owner's subscriptions again. Saved settings that can't be used don't say
/// who that owner was: the prefix is nobody's then either ([`prefix`]).
pub fn clear_subscriptions(state: &Path) -> Result<()> {
    // First: stopped between the two, the prefix is made again.
    if saved_identity(state).is_none() {
        crate::saved::write_private(&state.join(PREFIX_IDENTITY), "null")
            .context("could not save whose the phone prefix is")?;
    }
    let sender = {
        let started = STARTED.lock().unwrap();
        started.as_ref().map(|(_, sender)| sender.clone())
    };
    match sender {
        Some(sender) => sender.store.clear(),
        // No sender runs: empty the file, so the first one loads none.
        None => crate::push::Store::load(state).clear(),
    }
}

/// The settings that let `identity` in are saved: the sender running, if
/// any, keeps and hears its phones alone from now on
/// ([`crate::push::Store::hand_over`]).
pub fn hand_over_subscriptions(identity: Identity) {
    if let Some((_, sender)) = STARTED.lock().unwrap().as_ref() {
        sender.store.hand_over(identity);
    }
}

/// `GET /api/session-details?machine=<id>&session=<id>[&subagent=<id>]`.
fn session_details(hub: &Hub, request: &Request) -> Answer {
    let asked = |name: &str| {
        let missing = || (400, format!("{name} is missing"));
        request.query(name).ok_or_else(missing)
    };
    let subagent = request.query("subagent");
    hub.session_details(asked("machine")?, asked("session")?, subagent)
        .or_else(failed)
}

/// The hub's notification sender, started with it the first time, for the
/// phones of whom `proxy` lets in.
fn notifications(
    hub: &Arc<Hub>,
    state: &Path,
    proxy: &WebProxy,
) -> Option<Arc<crate::push::Sender>> {
    let mut started = STARTED.lock().unwrap();
    if let Some((watched, sender)) = started.as_ref()
        && watched
            .upgrade()
            .is_some_and(|watched| Arc::ptr_eq(&watched, hub))
    {
        return Some(sender.clone());
    }
    let sender = crate::push::Sender::new(state)
        .map(|mut sender| {
            sender.store = crate::push::Store::of(state, Some(proxy.identity()));
            Arc::new(sender)
        })
        .map_err(|error| eprintln!("phone access: no notifications: {error:#}"))
        .ok()?;
    if let Err(error) = crate::push::start(hub.clone(), sender.clone(), state.to_path_buf()) {
        eprintln!("phone access: no notifications: {error:#}");
        return None;
    }
    *started = Some((Arc::downgrade(hub), sender.clone()));
    Some(sender)
}

/// `POST /api/approve` `{machine, session, id, confirmed}`: answer the
/// yes/no question `id` a notification named, from its Approve or Deny.
fn approve(hub: &Hub, request: &Request) -> Answer {
    let body = body(request)?;
    let (machine, session) = (text(&body, "machine")?, text(&body, "session")?);
    let id = text(&body, "id")?;
    let confirmed = body["confirmed"]
        .as_bool()
        .ok_or((400, "confirmed must be true or false".to_string()))?;
    match hub.approve(machine, session, id, confirmed) {
        Ok(()) => Ok(json!({"ok": true})),
        Err(failure) => failed(failure),
    }
}

/// `GET /api/push?endpoint=…`: the key to subscribe with, and whether that
/// subscription is kept.
fn push_state(auth: &Auth, request: &Request) -> Answer {
    let push = auth
        .push
        .as_ref()
        .ok_or((503, "notifications are not available".to_string()))?;
    let subscribed = request.query("endpoint").is_some_and(|e| push.store.has(e));
    Ok(json!({"key": push.vapid.public(), "subscribed": subscribed}))
}

/// `POST /api/push` `{subscribe: <PushSubscription>}`, `{unsubscribe:
/// <endpoint>}` or `{test: <endpoint>}`.
fn push_change(auth: &Auth, request: &Request) -> Answer {
    let push = auth
        .push
        .as_ref()
        .ok_or((503, "notifications are not available".to_string()))?;
    let body = body(request)?;
    if body["subscribe"].is_object() {
        let subscription = crate::push::Subscription::parse(&body["subscribe"])
            .map_err(|error| (400, format!("{error:#}")))?;
        // The owner may have changed since this request was let in.
        let kept = push
            .store
            .add_from(Some(&auth.proxy.identity()), subscription)
            .map_err(|error| (500, format!("{error:#}")))?;
        if !kept {
            return Err((403, "phone access lets another owner in now".into()));
        }
        return Ok(json!({"ok": true}));
    }
    if let Some(endpoint) = body["unsubscribe"].as_str() {
        push.store
            .remove(endpoint)
            .map_err(|error| (500, format!("{error:#}")))?;
        return Ok(json!({"ok": true}));
    }
    if let Some(endpoint) = body["test"].as_str() {
        let message = json!({"title": "Gentle Shell", "body": "Notifications work on this phone.", "state": "test"});
        return match push.send_to(endpoint, &message) {
            Ok(()) => Ok(json!({"ok": true})),
            Err(why) => Err((502, why)),
        };
    }
    Err((400, "say subscribe, unsubscribe or test".into()))
}

/// `POST /api/desktop`: one of [`DESKTOP_METHODS`] for a session, answered
/// with the extension's answer. `get_config` reads the profiles only.
fn desktop(hub: &Hub, request: &Request) -> Answer {
    let body = body(request)?;
    let (machine, session) = (text(&body, "machine")?, text(&body, "session")?);
    let method = text(&body, "method")?;
    desktop_allowed(method, &body["params"])?;
    let params = match &body["params"] {
        Value::Null => json!({}),
        params => params.clone(),
    };
    hub.desktop(machine, session, method, params)
        .or_else(failed)
}

/// Whether the phone may make the Desktop request `method` with `params`.
fn desktop_allowed(method: &str, params: &Value) -> Result<(), (u16, String)> {
    if !DESKTOP_METHODS.contains(&method) {
        return Err((403, format!("{method} is not offered to the phone")));
    }
    if !(params.is_null() || params.is_object()) {
        return Err((400, "params must be a JSON object".into()));
    }
    if method == "get_config" && params["store"] != "profiles" {
        return Err((403, "the phone reads only the profiles".into()));
    }
    // A profile applies to this session only, never as the default.
    if method == "apply_profile" && params["mode"] != "session" {
        return Err((
            403,
            "the phone applies a profile to its session only".into(),
        ));
    }
    // Approving a save refreshes the machine's global routing.
    if method == "save_profile" && params.get("confirmation").is_some() {
        return Err((
            403,
            "the default profile's routing is refreshed on the computer only".into(),
        ));
    }
    let known: &[&str] = match method {
        // With a `draft`, applying to a session may write profiles.json.
        "apply_profile" => &["profile", "mode"],
        "save_profile" => &["profile", "draft", "base"],
        "capabilities"
        | "list_agent_definitions"
        | "get_profile_binding"
        | "get_permission_mode" => &[],
        // With `persist`, new sessions would begin in it too.
        "set_permission_mode" => &["mode"],
        "list_sessions" => &["scope", "limit", "cursor"],
        "switch_session" => &["scope", "id"],
        _ => return Ok(()),
    };
    if matches!(method, "list_sessions" | "switch_session") && params["scope"] != "project" {
        return Err((
            403,
            "the phone resumes only conversations of the session's project".into(),
        ));
    }
    if let Some(other) = params
        .as_object()
        .and_then(|params| params.keys().find(|key| !known.contains(&key.as_str())))
    {
        return Err((400, format!("{method} takes no {other}")));
    }
    // Without a saved version (`base: null`) it would create a profile.
    if method == "save_profile" && !(params["draft"].is_object() && params["base"].is_object()) {
        return Err((400, "draft and base must be JSON objects".into()));
    }
    if method == "switch_session" && params["id"].as_str().is_none_or(str::is_empty) {
        return Err((400, "id must be text".into()));
    }
    Ok(())
}

/// `POST /api/close` `{machine, session}`: end the session; its agent stops.
fn close(hub: &Hub, request: &Request) -> Answer {
    let body = body(request)?;
    match hub.close(text(&body, "machine")?, text(&body, "session")?) {
        Ok(()) => Ok(json!({"ok": true})),
        Err(failure) => failed(failure),
    }
}

/// `POST /api/restart` `{machine, session}`: start the session's agent
/// again, as it was.
fn restart(hub: &Hub, request: &Request) -> Answer {
    let body = body(request)?;
    match hub.restart(text(&body, "machine")?, text(&body, "session")?) {
        Ok(()) => Ok(json!({"ok": true})),
        Err(failure) => failed(failure),
    }
}

fn browse(hub: &Hub, request: &Request) -> Answer {
    let machine = request
        .query("machine")
        .ok_or((400, "machine is missing".to_string()))?;
    hub.browse(machine, request.query("path").unwrap_or_default())
        .or_else(failed)
}

fn theme(hub: &Hub, request: &Request) -> Answer {
    let Some(machine) = request.query("machine") else {
        return Ok(crate::theme::vars());
    };
    match hub.theme(machine) {
        Ok(Some(theme)) => Ok(theme),
        Ok(None) => Err((404, "that machine has no desktop app".into())),
        Err(
            Failure::Unknown(why)
            | Failure::Unreachable(why)
            | Failure::Refused(why)
            | Failure::Unsupported(why),
        ) => Err((404, why)),
    }
}

/// The agents `machine` has besides Gentle Shell.
fn agents(hub: &Hub, request: &Request) -> Answer {
    let machine = request
        .query("machine")
        .ok_or((400, "machine is required".into()))?;
    match hub.agents(machine) {
        Ok(agents) => {
            let agents: Vec<_> = agents.iter().map(|agent| agent.as_str()).collect();
            Ok(json!({"agents": agents}))
        }
        Err(failure) => failed(failure),
    }
}

fn open(hub: &Hub, request: &Request) -> Answer {
    let body = body(request)?;
    let agent = wire::agent(&body).map_err(|why| (400, why))?;
    match hub.open(text(&body, "machine")?, text(&body, "cwd")?, agent) {
        Ok(session) => Ok(json!({"session": session})),
        Err(failure) => failed(failure),
    }
}

/// `GET /api/events`: the machines now, then again on every change, and each
/// message told from now on, once, after the machines it is of.
fn events(mut stream: TcpStream, hub: &Hub, stop: &AtomicBool) {
    let changes = hub.watch();
    if open_stream(&mut stream).is_err() {
        return;
    }
    let mut sent = Value::Null;
    let mut told = hub.told();
    loop {
        let (now, letters) = hub.told_since(told);
        told = now;
        let machines = hub.machines();
        if machines != sent {
            if event(&mut stream, "machines", &machines).is_err() {
                return;
            }
            sent = machines;
        }
        if !letters.is_empty() && event(&mut stream, "messages", &letters.into()).is_err() {
            return;
        }
        match changes.recv_timeout(KEEP_ALIVE) {
            Ok(()) => {}
            Err(mpsc::RecvTimeoutError::Timeout) => {
                if keep_alive(&mut stream).is_err() {
                    return;
                }
            }
            // The hub stopped: this machine stepped down.
            Err(mpsc::RecvTimeoutError::Disconnected) => return,
        }
        if stop.load(Ordering::SeqCst) {
            return;
        }
    }
}

/// `GET /api/session`: one session's snapshot, then its records, until it
/// ends, the phone leaves or phone access stops.
fn session(mut stream: TcpStream, hub: &Hub, request: &Request, stop: &AtomicBool) {
    let (Some(machine), Some(session)) = (request.query("machine"), request.query("session"))
    else {
        let _ = reply(
            &mut stream,
            400,
            &json!({"error": "machine and session are needed"}),
        );
        return;
    };
    if open_stream(&mut stream).is_err() {
        return;
    }
    let ended = |stream: &mut TcpStream, reason: &str| {
        let _ = event(stream, "ended", &json!({"reason": reason}));
    };
    // Its server is gone, not the session: the page follows it again once
    // its machine lists it.
    let lost = |stream: &mut TcpStream, reason: &str| {
        let _ = event(stream, "ended", &json!({"reason": reason, "lost": true}));
    };
    let watching = match hub.view(machine, session) {
        Ok(watching) => watching,
        Err(Failure::Unreachable(why)) => {
            lost(&mut stream, &why);
            return;
        }
        Err(Failure::Unknown(why) | Failure::Refused(why) | Failure::Unsupported(why)) => {
            ended(&mut stream, &why);
            return;
        }
    };
    if snapshot(&mut stream, &watching.snapshot).is_err() {
        return;
    }
    loop {
        let sent = match watching.records.recv_timeout(KEEP_ALIVE) {
            Ok(message) => match message["type"].as_str() {
                // The session hibernated and woke: another agent answers.
                Some("snapshot") => snapshot(&mut stream, &message),
                // A `response` is what came of a choice of model that took long.
                Some("event" | "response") => event(&mut stream, "record", &message["record"]),
                Some("resolved") => event(&mut stream, "resolved", &json!({"id": message["id"]})),
                Some("detached") if message["reason"] == wire::SERVER_STOPPED => {
                    lost(&mut stream, wire::SERVER_STOPPED);
                    return;
                }
                Some("detached") => {
                    ended(
                        &mut stream,
                        message["reason"].as_str().unwrap_or("detached"),
                    );
                    return;
                }
                Some("error") => {
                    ended(
                        &mut stream,
                        message["message"].as_str().unwrap_or("refused"),
                    );
                    return;
                }
                _ => Ok(()),
            },
            Err(mpsc::RecvTimeoutError::Timeout) => keep_alive(&mut stream),
            // Too far behind: closed without `ended`, so the client comes
            // back for a fresh snapshot.
            Err(mpsc::RecvTimeoutError::Disconnected) if watching.fell_behind() => {
                let _ = stream.write_all(b": fell behind, reconnect for a fresh snapshot\n\n");
                return;
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                lost(&mut stream, "the connection to the machine closed");
                return;
            }
        };
        if sent.is_err() || stop.load(Ordering::SeqCst) {
            return;
        }
    }
}

/// The session's `snapshot` as the phone reads it.
fn snapshot(stream: &mut TcpStream, snapshot: &Value) -> std::io::Result<()> {
    let mut data = json!({"messages": snapshot["messages"], "state": snapshot["state"],
        "questions": snapshot["questions"]});
    if snapshot["historyBefore"].is_string() {
        data["historyBefore"] = snapshot["historyBefore"].clone();
    }
    if snapshot["interrupted"] == true {
        data["interrupted"] = json!(true);
    }
    event(stream, "snapshot", &data)
}

fn open_stream(stream: &mut TcpStream) -> std::io::Result<()> {
    stream.write_all(
        b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nCache-Control: no-store\r\n\
          Connection: close\r\n\r\n",
    )?;
    keep_alive(stream)
}

/// One Server-Sent Event: `name` with `data` as one line of JSON.
fn event(stream: &mut TcpStream, name: &str, data: &Value) -> std::io::Result<()> {
    stream.write_all(format!("event: {name}\ndata: {data}\n\n").as_bytes())?;
    stream.flush()
}

/// Says that the stream is alive: an event, as a page never sees a comment,
/// and a dead connection looks open to it.
fn keep_alive(stream: &mut TcpStream) -> std::io::Result<()> {
    event(stream, "alive", &json!({}))
}

/// Answer with `body` as JSON, never cached.
fn reply(stream: &mut TcpStream, status: u16, body: &Value) -> std::io::Result<()> {
    send(
        stream,
        status,
        "application/json",
        body.to_string().as_bytes(),
        true,
    )
}

fn send(
    stream: &mut TcpStream,
    status: u16,
    kind: &str,
    body: &[u8],
    no_store: bool,
) -> std::io::Result<()> {
    let reason = match status {
        200 => "OK",
        400 => "Bad Request",
        403 => "Forbidden",
        404 => "Not Found",
        405 => "Method Not Allowed",
        408 => "Request Timeout",
        409 => "Conflict",
        411 => "Length Required",
        413 => "Payload Too Large",
        415 => "Unsupported Media Type",
        431 => "Request Header Fields Too Large",
        501 => "Not Implemented",
        503 => "Service Unavailable",
        504 => "Gateway Timeout",
        _ => "Bad Gateway",
    };
    let cache = if no_store {
        "Cache-Control: no-store\r\n"
    } else {
        ""
    };
    let head = format!(
        "HTTP/1.1 {status} {reason}\r\nContent-Type: {kind}\r\nContent-Length: {}\r\n{cache}\
         X-Frame-Options: DENY\r\nConnection: close\r\n\r\n",
        body.len()
    );
    stream.write_all(head.as_bytes())?;
    stream.write_all(body)?;
    stream.flush()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn machine(owner: &str) -> Result<Machine, String> {
        Ok(Machine {
            owner: owner.into(),
            name: Some("box.tail1.ts.net".into()),
        })
    }

    /// `admit` with the settings of today (no proxy), the request's login
    /// in `Tailscale-User-Login`.
    fn tailscale(
        peer: IpAddr,
        host: Option<&str>,
        login: Option<&str>,
        local: bool,
        machine: impl Fn() -> Result<Machine, String>,
    ) -> Result<(), String> {
        let headers: Vec<(&str, &str)> = login
            .map(|login| ("Tailscale-User-Login", login))
            .into_iter()
            .collect();
        ask(peer, host, &headers, local, &WebProxy::default(), machine)
    }

    /// `admit` for a request with `headers`.
    fn ask(
        peer: IpAddr,
        host: Option<&str>,
        headers: &[(&str, &str)],
        local: bool,
        proxy: &WebProxy,
        machine: impl Fn() -> Result<Machine, String>,
    ) -> Result<(), String> {
        let header = |name: &str| {
            headers
                .iter()
                .filter(|(key, _)| key.eq_ignore_ascii_case(name))
                .map(|(_, value)| *value)
                .collect()
        };
        admit(peer, host, header, local, proxy, machine)
    }

    #[test]
    fn only_this_machine_named_as_itself_or_its_own_tailnet_name_gets_in() {
        let loopback: IpAddr = "127.0.0.1".parse().unwrap();
        let owner = || machine("me@example.com");
        let local = Some("127.0.0.1:47472");
        // The owner through tailscale serve.
        assert!(
            tailscale(
                loopback,
                Some("Box.Tail1.ts.net"),
                Some("me@example.com"),
                false,
                owner
            )
            .is_ok()
        );
        assert!(
            tailscale(
                "::1".parse().unwrap(),
                Some("[::1]:47472"),
                Some("me@example.com"),
                false,
                owner
            )
            .is_ok()
        );
        // Another machine of the tailnet is not this one.
        assert_eq!(
            tailscale(
                loopback,
                Some("other.tail1.ts.net"),
                Some("me@example.com"),
                false,
                owner
            ),
            Err("phone access answers only as this machine or its own tailnet name".into())
        );
        // Someone else, or nobody without --web-local.
        assert_eq!(
            tailscale(loopback, local, Some("you@example.com"), true, owner),
            Err("you@example.com is not this machine's owner in Tailscale".into())
        );
        assert!(tailscale(loopback, local, None, false, owner).is_err());
        assert!(tailscale(loopback, Some("localhost:47472"), None, true, owner).is_ok());
        // Not from this machine, or a page renamed to loopback.
        assert!(tailscale("100.64.0.2".parse().unwrap(), local, None, true, owner).is_err());
        assert!(tailscale(loopback, Some("evil.example:47472"), None, true, owner).is_err());
        assert!(tailscale(loopback, None, None, true, owner).is_err());
        // Tailscale can't say who owns the machine, or it is tagged: nobody.
        let unknown = || Err("tailscale is not running".to_string());
        assert!(tailscale(loopback, local, Some("me@example.com"), false, unknown).is_err());
        assert!(tailscale(loopback, Some("box.tail1.ts.net"), None, true, unknown).is_err());
        let tagged = || machine("");
        assert!(tailscale(loopback, local, Some(""), false, tagged).is_err());
    }

    const HEADER: &str = "Cf-Access-Authenticated-User-Email";

    fn behind_proxy() -> WebProxy {
        WebProxy {
            bind: Some("192.168.1.10".parse().unwrap()),
            trusted: vec!["192.168.1.0/24".parse().unwrap()],
            identity_header: Some(HEADER.into()),
            owner: Some("me@example.com".into()),
            host: Some("phone.example.com".into()),
        }
    }

    /// Tailscale is never asked.
    fn silent() -> Result<Machine, String> {
        panic!("Tailscale was asked");
    }

    #[test]
    fn only_trusted_proxies_besides_this_machine_get_in_and_others_are_told_so() {
        let proxy = behind_proxy();
        let owner = [(HEADER, "me@example.com")];
        let host = Some("phone.example.com");
        for peer in ["192.168.1.2", "::ffff:192.168.1.2", "127.0.0.1", "::1"] {
            let peer: IpAddr = peer.parse().unwrap();
            assert_eq!(
                ask(peer, host, &owner, false, &proxy, silent),
                Ok(()),
                "{peer}"
            );
        }
        for peer in ["10.0.0.2", "192.168.2.2", "fd00::1", "::ffff:10.0.0.2"] {
            assert_eq!(
                ask(peer.parse().unwrap(), host, &owner, false, &proxy, silent),
                Err("phone access answers only on this machine or through a trusted proxy".into()),
                "{peer}"
            );
        }
        // With no trusted proxy, the refusal is the one of today.
        let local_proxy = WebProxy {
            bind: None,
            trusted: Vec::new(),
            ..behind_proxy()
        };
        for proxy in [&local_proxy, &WebProxy::default()] {
            assert_eq!(
                ask(
                    "192.168.1.2".parse().unwrap(),
                    host,
                    &owner,
                    true,
                    proxy,
                    silent
                ),
                Err("phone access answers only on this machine".into())
            );
        }
    }

    #[test]
    fn the_proxys_public_host_is_let_in_without_asking_tailscale() {
        let proxy = behind_proxy();
        let owner = [(HEADER, "me@example.com")];
        let peer: IpAddr = "192.168.1.2".parse().unwrap();
        for host in [
            "phone.example.com",
            "Phone.Example.COM",
            "phone.example.com:443",
            "PHONE.example.com:8443",
        ] {
            assert_eq!(
                ask(peer, Some(host), &owner, false, &proxy, silent),
                Ok(()),
                "{host}"
            );
        }
        // Another name is refused, and only then is Tailscale asked: its
        // MagicDNS name is let in as ever, loopback needs no one.
        let own = || machine("me@example.com");
        let refused =
            Err("phone access answers only as this machine or its own tailnet name".into());
        assert_eq!(
            ask(peer, Some("evil.example"), &owner, false, &proxy, own),
            refused
        );
        assert_eq!(
            ask(
                peer,
                Some("phone.example.com.evil.example"),
                &owner,
                false,
                &proxy,
                own
            ),
            refused
        );
        assert_eq!(ask(peer, None, &owner, false, &proxy, own), refused);
        assert_eq!(
            ask(peer, Some("box.tail1.ts.net"), &owner, false, &proxy, own),
            Ok(())
        );
        let down = || Err("tailscale is not running".to_string());
        assert_eq!(
            ask(peer, Some("box.tail1.ts.net"), &owner, false, &proxy, down),
            refused
        );
        assert_eq!(
            ask(peer, Some("localhost:47472"), &owner, false, &proxy, silent),
            Ok(())
        );
        // Without a public host, its name is just another one.
        let nameless = WebProxy {
            host: None,
            ..behind_proxy()
        };
        assert_eq!(
            ask(
                peer,
                Some("phone.example.com"),
                &owner,
                false,
                &nameless,
                own
            ),
            refused
        );
    }

    #[test]
    fn an_identity_header_names_the_owner_and_tailscale_is_never_asked() {
        let proxy = behind_proxy();
        let peer: IpAddr = "192.168.1.2".parse().unwrap();
        let host = Some("phone.example.com");
        let loopback: IpAddr = "127.0.0.1".parse().unwrap();
        // The owner, however the proxy cases the login or the header.
        for owner in ["me@example.com", "ME@Example.COM"] {
            assert_eq!(
                ask(peer, host, &[(HEADER, owner)], false, &proxy, silent),
                Ok(()),
                "{owner}"
            );
        }
        assert_eq!(
            ask(
                peer,
                host,
                &[("cf-access-authenticated-user-email", "me@example.com")],
                false,
                &proxy,
                silent
            ),
            Ok(())
        );
        // Another login.
        assert_eq!(
            ask(
                peer,
                host,
                &[(HEADER, "you@example.com")],
                false,
                &proxy,
                silent
            ),
            Err("you@example.com is not phone access's owner".into())
        );
        // Tailscale's header is ignored: neither lets in nor keeps out.
        assert_eq!(
            ask(
                peer,
                host,
                &[("Tailscale-User-Login", "me@example.com")],
                false,
                &proxy,
                silent
            ),
            Err("phone access answers through your proxy, to its owner".into())
        );
        assert_eq!(
            ask(
                peer,
                host,
                &[
                    ("Tailscale-User-Login", "you@example.com"),
                    (HEADER, "me@example.com")
                ],
                false,
                &proxy,
                silent
            ),
            Ok(())
        );
        // No header: refused from every peer, this machine included, even
        // with --web-local.
        let nobody = Err("phone access answers through your proxy, to its owner".to_string());
        assert_eq!(ask(peer, host, &[], false, &proxy, silent), nobody);
        assert_eq!(ask(peer, host, &[], true, &proxy, silent), nobody);
        assert_eq!(ask(loopback, host, &[], false, &proxy, silent), nobody);
        assert_eq!(ask(loopback, host, &[], true, &proxy, silent), nobody);
        assert_eq!(
            ask(
                "::1".parse().unwrap(),
                Some("[::1]:47472"),
                &[],
                true,
                &proxy,
                silent
            ),
            nobody
        );
        // A proxy on this machine: no bind, no trusted proxy.
        let here = WebProxy {
            identity_header: Some("X-Auth-Request-Email".into()),
            owner: Some("me@example.com".into()),
            ..WebProxy::default()
        };
        assert_eq!(
            ask(
                loopback,
                Some("127.0.0.1:47472"),
                &[("X-Auth-Request-Email", "me@example.com")],
                false,
                &here,
                silent
            ),
            Ok(())
        );
        assert_eq!(
            ask(
                loopback,
                Some("127.0.0.1:47472"),
                &[("X-Auth-Request-Email", "x@example.com")],
                false,
                &here,
                silent
            ),
            Err("x@example.com is not phone access's owner".into())
        );
        // Nor does --web-local let a header-less request in from loopback.
        for peer in [loopback, "::1".parse().unwrap()] {
            assert_eq!(
                ask(peer, Some("127.0.0.1:47472"), &[], true, &here, silent),
                nobody,
                "{peer}"
            );
        }
    }

    #[test]
    fn a_login_header_sent_twice_names_nobody() {
        let proxy = behind_proxy();
        let peer: IpAddr = "192.168.1.2".parse().unwrap();
        let loopback: IpAddr = "127.0.0.1".parse().unwrap();
        let host = Some("phone.example.com");
        let twice = Err("phone access answers through your proxy, to its owner".to_string());
        for headers in [
            [(HEADER, "me@example.com"), (HEADER, "you@example.com")],
            [(HEADER, "me@example.com"), (HEADER, "me@example.com")],
            [
                ("cf-access-authenticated-user-email", "you@example.com"),
                (HEADER, "me@example.com"),
            ],
        ] {
            assert_eq!(
                ask(peer, host, &headers, false, &proxy, silent),
                twice,
                "{headers:?}"
            );
            // Not even --web-local from this machine lets it in.
            assert_eq!(
                ask(loopback, host, &headers, true, &proxy, silent),
                twice,
                "{headers:?}"
            );
        }
        // Tailscale's own header, twice, is ignored behind a proxy...
        assert_eq!(
            ask(
                peer,
                host,
                &[
                    ("Tailscale-User-Login", "you@example.com"),
                    ("tailscale-user-login", "me@example.com"),
                    (HEADER, "me@example.com"),
                ],
                false,
                &proxy,
                silent
            ),
            Ok(())
        );
        // ...and names nobody through tailscale serve.
        let own = || machine("me@example.com");
        assert_eq!(
            ask(
                loopback,
                Some("box.tail1.ts.net"),
                &[
                    ("Tailscale-User-Login", "me@example.com"),
                    ("tailscale-user-login", "me@example.com"),
                ],
                true,
                &WebProxy::default(),
                own
            ),
            Err("phone access answers through tailscale serve, to this machine's owner".into())
        );
    }

    #[test]
    fn with_tailscale_web_local_lets_a_request_without_a_login_in_only_from_this_machine() {
        let own = || machine("me@example.com");
        // Settings that can't be saved (trusted proxies, no header) still
        // never let a header-less request in from afar.
        let trusting = WebProxy {
            trusted: vec!["192.168.1.0/24".parse().unwrap()],
            ..WebProxy::default()
        };
        let far: IpAddr = "192.168.1.2".parse().unwrap();
        assert_eq!(
            ask(far, Some("127.0.0.1"), &[], true, &trusting, own),
            Err("phone access answers through tailscale serve, to this machine's owner".into())
        );
        let loopback: IpAddr = "127.0.0.1".parse().unwrap();
        assert_eq!(
            ask(loopback, Some("127.0.0.1"), &[], true, &trusting, own),
            Ok(())
        );
        assert_eq!(
            ask(loopback, Some("127.0.0.1"), &[], false, &trusting, own),
            Err("phone access answers through tailscale serve, to this machine's owner".into())
        );
    }

    fn scratch(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("gss-web-{name}-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn the_proxy_settings_are_kept_with_the_switch_and_bad_saved_ones_say_why() {
        use crate::tailnet::Switch;
        let dir = scratch("settings");
        let file = dir.join("web.json");
        let on = Switch {
            enabled: true,
            port: 8080,
        };
        // Nothing saved: off, on the default port, no proxy.
        let (switch, proxy) = read_settings(&file, 47472);
        assert_eq!((switch.enabled, switch.port), (false, 47472));
        assert_eq!(proxy, Ok(WebProxy::default()));
        // The default proxy adds nothing to the switch's two fields.
        write_settings(&file, on, &WebProxy::default()).unwrap();
        let saved: Value = serde_json::from_str(&std::fs::read_to_string(&file).unwrap()).unwrap();
        assert_eq!(saved, json!({"enabled": true, "port": 8080}));
        assert_eq!(read_settings(&file, 47472), (on, Ok(WebProxy::default())));
        // Another one is kept next to them, owner only.
        write_settings(&file, on, &behind_proxy()).unwrap();
        let saved: Value = serde_json::from_str(&std::fs::read_to_string(&file).unwrap()).unwrap();
        assert_eq!(saved["enabled"], true);
        assert_eq!(saved["port"], 8080);
        assert_eq!(saved["bind"], "192.168.1.10");
        assert_eq!(saved["trustedProxies"], json!(["192.168.1.0/24"]));
        assert_eq!(saved["identityHeader"], HEADER);
        assert_eq!(saved["owner"], "me@example.com");
        assert_eq!(saved["host"], "phone.example.com");
        assert_eq!(read_settings(&file, 47472), (on, Ok(behind_proxy())));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let mode = std::fs::metadata(&file).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600);
        }
        // Saved settings that can't go together: the switch stays, the
        // proxy is not the default but why it can't be used.
        std::fs::write(
            &file,
            r#"{"enabled":true,"port":8080,"bind":"0.0.0.0","trustedProxies":["10.0.0.1"]}"#,
        )
        .unwrap();
        assert_eq!(
            read_settings(&file, 47472),
            (
                on,
                Err("the saved proxy settings are invalid: the bind address \
                     can't be a wildcard (0.0.0.0 or ::); name one address; save them again \
                     or remove web.json"
                    .into())
            )
        );
        // One that can't be read as settings either.
        std::fs::write(&file, "not json").unwrap();
        let (switch, proxy) = read_settings(&file, 47472);
        assert!(!switch.enabled);
        let why = proxy.unwrap_err();
        assert!(
            why.starts_with("the saved proxy settings are invalid: "),
            "{why}"
        );
        // As a file of an older server: the default.
        std::fs::write(&file, r#"{"enabled":true,"port":8080}"#).unwrap();
        assert_eq!(read_settings(&file, 47472), (on, Ok(WebProxy::default())));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_prefix_is_nobodys_before_the_subscriptions_are_dropped() {
        let dir = scratch("nobodys");
        std::fs::write(dir.join("web.json"), "not json").unwrap();
        // A directory where the subscriptions are saved: they can't be.
        std::fs::create_dir_all(dir.join("web-push.json")).unwrap();
        assert!(clear_subscriptions(&dir).is_err());
        assert_eq!(
            std::fs::read_to_string(dir.join(PREFIX_IDENTITY)).unwrap(),
            "null"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn it_listens_on_the_one_address_the_proxy_names_or_on_loopback() {
        let dir = scratch("bind");
        // A port free a moment ago may be taken by a test running alongside
        // before `bind` takes it: then it tries another.
        let bind_free = |proxy: &WebProxy| {
            for _ in 0..10 {
                let port = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
                    .unwrap()
                    .local_addr()
                    .unwrap()
                    .port();
                let bound = bind(port, &dir, proxy);
                let taken = bound
                    .as_ref()
                    .err()
                    .and_then(|error| error.root_cause().downcast_ref::<std::io::Error>())
                    .is_some_and(|error| error.kind() == std::io::ErrorKind::AddrInUse);
                if !taken {
                    return bound;
                }
            }
            panic!("no free port in 10 tries")
        };
        let named = WebProxy {
            bind: Some("127.0.0.1".parse().unwrap()),
            ..WebProxy::default()
        };
        let bound = bind_free(&named).unwrap();
        let addresses: Vec<_> = bound
            .listeners
            .iter()
            .map(|listener| listener.0.local_addr().unwrap().ip())
            .collect();
        assert_eq!(addresses, ["127.0.0.1".parse::<IpAddr>().unwrap()]);
        drop(bound);
        // Another address of this machine is not there: it says which.
        let elsewhere = WebProxy {
            bind: Some("192.0.2.1".parse().unwrap()),
            trusted: vec!["192.0.2.0/24".parse().unwrap()],
            identity_header: Some(HEADER.into()),
            owner: Some("me@example.com".into()),
            host: None,
        };
        let error = bind_free(&elsewhere).err().unwrap();
        assert!(
            format!("{error:#}").contains("could not listen on 192.0.2.1 port"),
            "{error:#}"
        );
        // Without one, loopback as ever.
        let bound = bind_free(&WebProxy::default()).unwrap();
        assert!(
            bound.listeners.iter().all(|listener| listener
                .0
                .local_addr()
                .unwrap()
                .ip()
                .is_loopback())
        );
        drop(bound);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A child of this process holds a copy of every listener until it
    /// execs: stopping, or never serving, frees the port all the same, and
    /// a connection already taken is still answered.
    #[cfg(unix)]
    #[test]
    fn its_port_is_free_at_once_while_a_forked_child_waits_to_exec() {
        use std::os::unix::net::UnixStream;
        use std::os::unix::process::CommandExt as _;
        let dir = scratch("forked");
        let named = WebProxy::default();
        // Out of the ports the system hands out, so no one takes it between.
        let port = (0..1000)
            .map(|step| 30_000 + ((std::process::id() + step) % 2_000) as u16)
            .find(|port| bind(*port, &dir, &named).is_ok_and(|bound| bound.listeners.len() == 2))
            .expect("a free port");
        // Runs `free` between the child's fork and its exec.
        let while_forked = |free: &mut dyn FnMut()| {
            let (forked, mut forked_seen) = UnixStream::pair().unwrap();
            let (mut go, go_seen) = UnixStream::pair().unwrap();
            let mut command = std::process::Command::new("true");
            // SAFETY: between fork and exec the closure only writes and
            // reads its own sockets, which allocates nothing.
            unsafe {
                command.pre_exec(move || {
                    (&forked).write_all(b"f")?;
                    (&go_seen).read_exact(&mut [0])
                });
            }
            let child = std::thread::spawn(move || command.status());
            forked_seen.read_exact(&mut [0]).unwrap();
            free();
            let again = bind(port, &dir, &named).map(|bound| bound.listeners.len());
            go.write_all(b"g").unwrap();
            assert!(child.join().unwrap().unwrap().success());
            assert_eq!(again.map_err(|error| format!("{error:#}")), Ok(2));
        };

        let mut bound = Some(bind(port, &dir, &named).unwrap());
        while_forked(&mut || drop(bound.take()));

        let hub = Hub::start(crate::paths::Paths::in_dir(&dir), "test".into(), &[]);
        let auth = Arc::new(Auth {
            local: true,
            proxy: named.clone(),
            prefix: "secret".into(),
            machine: Mutex::default(),
            push: None,
        });
        let stop = Arc::new(AtomicBool::new(false));
        let open = Arc::new(AtomicUsize::new(0));
        let bound = bind(port, &dir, &named).unwrap();
        let threads = bound.listeners.into_iter().map(|listener| {
            let (hub, auth, stop, open) = (hub.clone(), auth.clone(), stop.clone(), open.clone());
            std::thread::spawn(move || accept(&listener, &hub, &auth, &stop, &open))
        });
        let mut running = Some(Running {
            port,
            prefix: bound.prefix,
            proxy: named.clone(),
            threads: threads.collect(),
            stop,
        });
        let mut taken = TcpStream::connect((Ipv4Addr::LOCALHOST, port)).unwrap();
        while open.load(Ordering::SeqCst) == 0 {
            std::thread::sleep(ACCEPT_PAUSE);
        }
        while_forked(&mut || running.take().unwrap().stop());
        taken.write_all(b"GET / HTTP/1.1\r\n\r\n").unwrap();
        let mut answer = String::new();
        taken.read_to_string(&mut answer).unwrap();
        assert!(answer.starts_with("HTTP/1.1 404"), "{answer}");
        hub.stop();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn what_tailscale_says_of_this_machine_is_read_again_after_five_minutes() {
        let auth = Auth {
            local: false,
            proxy: WebProxy::default(),
            prefix: String::new(),
            machine: Mutex::default(),
            push: None,
        };
        let start = Instant::now();
        let reads = std::cell::Cell::new(0);
        let read = |owner: &'static str| {
            let reads = &reads;
            move || {
                reads.set(reads.get() + 1);
                machine(owner)
            }
        };
        assert_eq!(auth.machine_at(start, read("a@x")).unwrap().owner, "a@x");
        let later = start + MACHINE_FOR - Duration::from_secs(1);
        assert_eq!(auth.machine_at(later, read("b@x")).unwrap().owner, "a@x");
        assert_eq!(reads.get(), 1);
        let stale = start + MACHINE_FOR;
        assert_eq!(auth.machine_at(stale, read("b@x")).unwrap().owner, "b@x");
        assert_eq!(reads.get(), 2);
        // A failed read keeps nothing.
        let failed = stale + MACHINE_FOR;
        assert!(auth.machine_at(failed, || Err("down".to_string())).is_err());
        assert_eq!(auth.machine_at(failed, read("c@x")).unwrap().owner, "c@x");
    }

    fn request(headers: &[(&str, &str)]) -> Request {
        Request {
            method: "POST".into(),
            path: "/api/open".into(),
            query: HashMap::new(),
            headers: headers
                .iter()
                .map(|(name, value)| (name.to_string(), value.to_string()))
                .collect(),
            body: Vec::new(),
        }
    }

    #[test]
    fn a_request_a_page_of_another_site_sends_is_refused() {
        let host = ("Host", "box.tail1.ts.net");
        assert!(same_site(&request(&[host])).is_ok());
        assert!(same_site(&request(&[host, ("Origin", "https://box.tail1.ts.net")])).is_ok());
        assert!(same_site(&request(&[host, ("Sec-Fetch-Site", "same-origin")])).is_ok());
        let local = [
            ("Host", "127.0.0.1:47472"),
            ("Origin", "http://127.0.0.1:47472"),
        ];
        assert!(same_site(&request(&local)).is_ok());
        for refused in [
            [host, ("Origin", "https://evil.example")],
            [host, ("Origin", "null")],
            [host, ("Origin", "https://box.tail1.ts.net:8443")],
            [host, ("Sec-Fetch-Site", "cross-site")],
        ] {
            assert_eq!(
                same_site(&request(&refused)),
                Err("phone access answers only its own pages".into()),
                "{refused:?}"
            );
        }
        assert!(is_json(&request(&[(
            "Content-Type",
            "application/json; charset=utf-8"
        )])));
        assert!(!is_json(&request(&[("Content-Type", "text/plain")])));
        assert!(!is_json(&request(&[])));
    }

    #[test]
    fn a_request_head_has_at_most_its_headers() {
        let head = |count: usize| {
            let mut head = "GET /x HTTP/1.1\r\n".to_string();
            for n in 0..count {
                head.push_str(&format!("X-{n}: y\r\n"));
            }
            head + "\r\n"
        };
        let (length, parsed) = parse_head(head(HEADERS).as_bytes()).unwrap().unwrap();
        assert_eq!(
            (length, parsed.headers.len()),
            (head(HEADERS).len(), HEADERS)
        );
        assert_eq!(
            parse_head(head(HEADERS + 1).as_bytes()).err().map(|e| e.0),
            Some(431)
        );
        assert!(parse_head(b"GET /x HTTP/1.1\r\n").unwrap().is_none());
    }

    #[test]
    fn a_request_target_is_decoded_into_its_path_and_fields() {
        let (path, query) =
            split_target("/api/session?machine=ssh%3A%2F%2Fme%40box&session=a1+b").unwrap();
        assert_eq!(path, "/api/session");
        assert_eq!(query["machine"], "ssh://me@box");
        assert_eq!(query["session"], "a1 b");
        assert_eq!(split_target("/").unwrap().1.len(), 0);
        assert!(split_target("/api/browse?path=%E2%28").is_none());
        assert!(split_target("/api/browse?path=%4").is_none());
    }

    #[test]
    fn the_client_is_built_in_and_asks_for_its_files_under_the_prefix() {
        for (path, _, bytes) in FILES {
            assert!(!bytes.is_empty(), "{path} is empty");
        }
        let index = String::from_utf8(FILES[0].2.to_vec()).unwrap();
        assert!(index.contains("src=\"app.js\""), "{index}");
        assert!(index.contains("href=\"app.css\""), "{index}");
        // The modules app.js imports are served too.
        let app = String::from_utf8(FILES[1].2.to_vec()).unwrap();
        for module in ["dom.js", "rich.js", "surfaces.js", "profiles.js"] {
            assert!(app.contains(&format!("'./{module}'")), "{module}");
            assert!(
                FILES
                    .iter()
                    .any(|(path, _, _)| *path == format!("/{module}")),
                "{module}"
            );
        }
    }

    #[test]
    fn the_phone_makes_only_the_desktop_requests_offered_to_it() {
        for method in [
            "capabilities",
            "list_subagents",
            "list_jobs",
            "get_changes",
            "get_change_diff",
            "cancel_job",
            "get_subscription_usage",
        ] {
            assert_eq!(desktop_allowed(method, &json!({})), Ok(()), "{method}");
        }
        assert_eq!(
            desktop_allowed("apply_profile", &json!({"profile": "x", "mode": "session"})),
            Ok(())
        );
        assert_eq!(
            desktop_allowed("get_config", &json!({"store": "profiles"})),
            Ok(())
        );
        for (method, params) in [
            ("set_config", json!({})),
            ("set_config", json!({"store": "pins", "data": {}})),
            (
                "set_config",
                json!({"store": "profile_fallbacks", "data": {}}),
            ),
            ("set_telemetry", json!({})),
            ("reload_credentials", json!({})),
            ("switch_session", json!({})),
            ("switch_session", json!({"id": "a", "scope": "all"})),
            ("list_sessions", json!({})),
            ("list_sessions", json!({"scope": "all"})),
            ("get_config", json!({"store": "settings"})),
            ("get_config", json!({})),
            (
                "apply_profile",
                json!({"profile": "deep", "mode": "default"}),
            ),
            ("apply_profile", json!({"profile": "deep"})),
            // It would refresh the global routing.
            (
                "save_profile",
                json!({"profile": "deep", "draft": {"config": {}}, "base": {"config": {}}, "confirmation": "9b07"}),
            ),
            ("clear_profile_binding", json!({})),
        ] {
            assert_eq!(
                desktop_allowed(method, &params).map_err(|(status, _)| status),
                Err(403),
                "{method} {params}"
            );
        }
        assert_eq!(
            desktop_allowed("list_jobs", &json!([1])).map_err(|(status, _)| status),
            Err(400)
        );
    }

    #[test]
    fn the_phone_edits_a_profile_and_applies_it_with_only_the_keys_it_needs() {
        let config = json!({"config": {"worker": {"model": "openai/beta"}}});
        for (method, params) in [
            (
                "save_profile",
                json!({"profile": "deep", "draft": config, "base": config}),
            ),
            ("list_agent_definitions", json!({})),
            ("list_agent_definitions", Value::Null),
            ("get_profile_binding", json!({})),
            ("get_permission_mode", json!({})),
        ] {
            assert_eq!(desktop_allowed(method, &params), Ok(()), "{method}");
        }
        for (method, params) in [
            // A draft applied to a session may be written to profiles.json.
            (
                "apply_profile",
                json!({"profile": "deep", "mode": "session", "draft": config, "base": config}),
            ),
            (
                "apply_profile",
                json!({"profile": "deep", "mode": "session", "save": "draft"}),
            ),
            (
                "apply_profile",
                json!({"profile": "deep", "mode": "session", "confirmation": "3f1c"}),
            ),
            (
                "save_profile",
                json!({"profile": "deep", "draft": config, "base": config, "mode": "default"}),
            ),
            // With no saved version it would create a profile.
            (
                "save_profile",
                json!({"profile": "deep", "draft": config, "base": null}),
            ),
            ("save_profile", json!({"profile": "deep", "draft": config})),
            ("save_profile", json!({"profile": "deep", "base": config})),
            ("save_profile", Value::Null),
            ("list_agent_definitions", json!({"path": "/x"})),
            ("get_profile_binding", json!({"session": "other"})),
            ("get_permission_mode", json!({"mode": "yolo"})),
        ] {
            assert_eq!(
                desktop_allowed(method, &params).map_err(|(status, _)| status),
                Err(400),
                "{method} {params}"
            );
        }
    }

    #[test]
    fn the_phone_chooses_the_permission_mode_of_its_session_only() {
        let allowed = |params| desktop_allowed("set_permission_mode", &params);
        assert_eq!(allowed(json!({"mode": "yolo"})), Ok(()));
        // The one new sessions begin in is chosen on the computer.
        for persist in [true, false] {
            let refused = allowed(json!({"mode": "yolo", "persist": persist}));
            assert_eq!(refused.map_err(|(status, _)| status), Err(400));
        }
    }

    #[test]
    fn the_phone_lists_and_switches_conversations_of_the_sessions_project_only() {
        for (method, params) in [
            ("list_sessions", json!({"scope": "project"})),
            (
                "list_sessions",
                json!({"scope": "project", "limit": 20, "cursor": "c"}),
            ),
            ("switch_session", json!({"scope": "project", "id": "5e21"})),
        ] {
            assert_eq!(desktop_allowed(method, &params), Ok(()), "{params}");
        }
        for (method, params) in [
            ("switch_session", json!({"scope": "project"})),
            ("switch_session", json!({"scope": "project", "id": ""})),
            ("switch_session", json!({"scope": "project", "id": 7})),
            (
                "switch_session",
                json!({"scope": "project", "id": "5e21", "path": "/x"}),
            ),
            ("list_sessions", json!({"scope": "project", "cwd": "/x"})),
        ] {
            assert_eq!(
                desktop_allowed(method, &params).map_err(|(status, _)| status),
                Err(400),
                "{method} {params}"
            );
        }
    }
}
