//! This machine's half of the switch that lets its agents and another
//! machine's write to each other (`pi_rpc::remote::intercom`). The server owns
//! it because the sessions live here, with or without an app: it runs Gentle
//! Shell's `intercom serve` on this machine's tailnet address while a link
//! needs it, keeps which machines are on, and makes its sessions reachable.
//! The links themselves (credentials, peers, trust) are Gentle Shell's.
//!
//! `<server state>/intercom.json` (owner only) keeps the port and, for each
//! machine, its address, its name in the intercom and whether it is on, and
//! the process it runs, to know it again after a hard stop: never a
//! credential. One that can't be read is off.
//!
//! Locks: `work` first, held for a whole change; `inner` only for a moment,
//! and never while asking the server about its clients or sessions.

use std::collections::{HashMap, HashSet};
use std::io::{BufRead as _, BufReader, Read as _, Write as _};
use std::net::{IpAddr, SocketAddr};
use std::path::{Path, PathBuf};
use std::process::{Child, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};

use gentle_core::intercom::{self as names, Failure};
use pi_rpc::PiProcess;
use pi_rpc::remote::intercom::{self as wire, Ask, Link, LinkState, Token};
use pi_rpc::remote::relay;
use serde_json::{Value, json};

use crate::host::Server;
use crate::tailnet::Tailscale;

/// Next to the ports the server itself uses.
const DEFAULT_PORT: u16 = 47473;
/// How long one `gentle-shell intercom` command may take, its start included.
const COMMAND_DEADLINE: Duration = Duration::from_secs(30);
/// How long an agent may take to answer, its start included.
const AGENT_DEADLINE: Duration = Duration::from_secs(30);
/// Between two tries to bring its intercom back; then it says it can't.
const TRIES: [Duration; 4] = [
    Duration::from_secs(1),
    Duration::from_secs(2),
    Duration::from_secs(4),
    Duration::from_secs(8),
];
/// One that ran this long starts its tries again.
const STEADY: Duration = Duration::from_secs(600);
/// Between two looks for the tailnet while this machine isn't on it.
const TAILNET_WAIT: Duration = Duration::from_secs(30);
/// Between two tries for the sessions that didn't answer, and how many.
const AGENT_WAIT: Duration = Duration::from_secs(5);
const AGENT_TRIES: usize = 6;
/// Between two looks at an intercom a person started.
const BY_HAND_WAIT: Duration = Duration::from_secs(30);
const STOP_GRACE: Duration = Duration::from_secs(3);
/// How many names a session tries when others have them.
const ALIAS_TRIES: usize = 5;
/// What `session_intercom` refuses with: the alias is another session's, or
/// the session has another alias; and no intercom runs.
const REFUSED: &str = "session_intercom_refused";
const NO_DAEMON: &str = "intercom_daemon_unavailable";
const NO_ANSWER: &str = "its agent did not answer";

/// Why a step failed: the code the app shows, and the detail.
type Failed = (Failure, String);

/// A session with its agent awake, as the server lists it.
pub(crate) struct Hosted {
    pub id: String,
    pub generation: u64,
    pub title: String,
    pub process: Arc<PiProcess>,
}

pub(crate) struct Intercom {
    file: PathBuf,
    work: Mutex<()>,
    /// Held while one is being stopped, so the server doesn't end before it.
    closing: Mutex<()>,
    inner: Mutex<Inner>,
}

#[derive(Default)]
struct Inner {
    machines: Vec<Machine>,
    port: u16,
    /// Its saved links couldn't be read, so which were on isn't known.
    unreadable: bool,
    /// Those links are still in Gentle Shell: nothing is served or saved until
    /// they are taken back.
    left_over: bool,
    address: Option<IpAddr>,
    name: String,
    tailnet: Option<String>,
    daemon: Daemon,
    /// The process started here last, while it wasn't seen to end.
    process: Option<Process>,
    /// Numbers its daemons, so the end of one isn't taken for another's.
    served: u64,
    /// Tries to bring it back since it last ran for a while.
    tries: usize,
    reviving: bool,
    /// The last one ended by itself, which `revive` has yet to count.
    ended: bool,
    failed: Option<Failure>,
    /// The clients that asked for it to run and made no link yet.
    starters: HashSet<u64>,
    reached: HashMap<String, Reached>,
    /// How many times its intercom ended, and each session's conversation may
    /// have changed: both end what was asked of an agent before.
    ends: u64,
    changes: HashMap<String, u64>,
    settling: bool,
    settle_again: bool,
}

/// One machine this one is linked to.
#[derive(Clone)]
struct Machine {
    address: IpAddr,
    /// Its name in this machine's intercom.
    name: String,
    on: bool,
    /// The client making the link; its leaving undoes it.
    client: Option<u64>,
    /// It got a credential here, and gave one.
    invited: bool,
    accepted: bool,
}

#[derive(Default)]
enum Daemon {
    #[default]
    Off,
    /// Started here: told to stop, it says when it did.
    Ours {
        number: u64,
        stop: Arc<AtomicBool>,
        stopped: mpsc::Receiver<()>,
    },
    /// A person started it for the same home: used, never stopped.
    ByHand(u64),
}

/// A process known by its number and by when it began, so another that got the
/// same number isn't taken for it.
#[derive(Clone, PartialEq)]
struct Process {
    pid: u32,
    since: String,
}

/// What was found or done about a session's agent.
#[derive(Clone)]
struct Reached {
    generation: u64,
    /// The title its alias was made from.
    title: String,
    is: Reach,
    /// `Inner::mark` when it was asked: another one now asks it again.
    mark: (u64, u64),
}

#[derive(Clone, PartialEq)]
enum Reach {
    /// Made reachable here, under this alias.
    Here(String),
    /// Asked to be, under this alias, and it didn't answer in time: it may be.
    Asked(String),
    /// Already reachable: a person did it, and it stays as it is.
    ByHand,
    /// Its Gentle Shell doesn't know how.
    Old,
}

/// The intercom that runs after asking for one.
enum Ran {
    /// This server's, and its port.
    Ours(Child, u16),
    /// A person's, and its local socket.
    Theirs(String),
}

impl Reach {
    /// The alias this server asked for.
    fn alias(&self) -> Option<&String> {
        match self {
            Self::Here(alias) | Self::Asked(alias) => Some(alias),
            _ => None,
        }
    }
}

impl Inner {
    fn mark(&self, session: &str) -> (u64, u64) {
        (self.ends, self.changes.get(session).copied().unwrap_or(0))
    }

    /// Whether a link is on and no intercom runs.
    fn needs_one(&self) -> bool {
        matches!(self.daemon, Daemon::Off) && self.machines.iter().any(|machine| machine.on)
    }
}

impl Intercom {
    pub(crate) fn load(dir: &Path) -> Self {
        let file = dir.join("intercom.json");
        let (saved, unreadable) = match std::fs::read_to_string(&file) {
            Ok(text) => match parse(&text) {
                Some(saved) => (saved, false),
                None => (Default::default(), true),
            },
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Default::default(),
            Err(_) => (Default::default(), true),
        };
        let (port, machines, process) = saved;
        Self {
            file,
            work: Mutex::default(),
            closing: Mutex::default(),
            inner: Mutex::new(Inner {
                port: if port == 0 { DEFAULT_PORT } else { port },
                machines,
                process,
                unreadable,
                left_over: unreadable,
                ..Inner::default()
            }),
        }
    }

    fn save(&self) -> Result<(), Failed> {
        let text = {
            let inner = self.inner.lock().unwrap();
            if inner.left_over {
                return Err((Failure::Broken, "its saved links can't be read".into()));
            }
            let machines: Vec<Value> = inner
                .machines
                .iter()
                .map(|m| json!({"address": m.address, "name": m.name, "on": m.on}))
                .collect();
            let mut saved = json!({"port": inner.port, "machines": machines});
            if let Some(process) = &inner.process {
                saved["serve"] = json!({"pid": process.pid, "since": process.since});
            }
            saved.to_string()
        };
        crate::saved::write_private(&self.file, &text)
            .map_err(|error| (Failure::Broken, format!("could not save it: {error:#}")))
    }

    fn state(&self) -> wire::State {
        let inner = self.inner.lock().unwrap();
        wire::State {
            address: inner.address,
            port: inner.port,
            name: inner.name.clone(),
            tailnet: inner.tailnet.clone(),
            receives: !cfg!(windows),
            by_hand: matches!(inner.daemon, Daemon::ByHand(_)),
            links: inner
                .machines
                .iter()
                .map(|machine| Link {
                    address: machine.address,
                    state: if machine.on {
                        LinkState::On
                    } else {
                        LinkState::Unfinished
                    },
                })
                .collect(),
            failed: inner.failed.map(|failure| failure.code().to_string()),
            unreadable: inner.unreadable,
            old_sessions: inner
                .reached
                .values()
                .filter(|reached| reached.is == Reach::Old)
                .count(),
        }
    }

    /// Learn this machine's tailnet address and name.
    fn locate(&self) -> Result<IpAddr, Failed> {
        let status = Tailscale::find().and_then(|tailscale| tailscale.status());
        let mut inner = self.inner.lock().unwrap();
        inner.address = None;
        let status = status.map_err(|error| (Failure::NoTailnet, format!("{error:#}")))?;
        let address = status.addresses[0];
        inner.address = Some(address);
        inner.name = status
            .machine()
            .map_or_else(|| address.to_string(), str::to_string);
        inner.tailnet = status
            .name
            .as_deref()
            .and_then(|name| name.split_once('.'))
            .map(|(_, tailnet)| tailnet.to_string());
        Ok(address)
    }

    /// Stop the one started here, with the server.
    pub(crate) fn close(&self) {
        let _closing = self.closing.lock().unwrap();
        let daemon = std::mem::take(&mut self.inner.lock().unwrap().daemon);
        if let Daemon::Ours { stop, stopped, .. } = daemon {
            // Every session's reach ends with it.
            self.inner.lock().unwrap().ends += 1;
            stop.store(true, Ordering::SeqCst);
            if stopped.recv_timeout(STOP_GRACE * 2).is_ok() {
                self.inner.lock().unwrap().process = None;
                log("save that it stopped", self.save());
            }
        }
    }

    /// Session `id` may be in another conversation: its agent is asked again.
    pub(crate) fn look_again(&self, id: &str) {
        let mut inner = self.inner.lock().unwrap();
        *inner.changes.entry(id.to_string()).or_default() += 1;
    }
}

/// The port, machines and process saved in `text`; `None` unless the first two
/// are right. Machines whose link was unfinished come back so.
fn parse(text: &str) -> Option<(u16, Vec<Machine>, Option<Process>)> {
    let saved: Value = serde_json::from_str(text).ok()?;
    let machines = saved["machines"]
        .as_array()?
        .iter()
        .map(|machine| {
            Some(Machine {
                address: machine["address"].as_str()?.parse().ok()?,
                name: machine["name"]
                    .as_str()
                    .filter(|name| names::linked_here(name))?
                    .to_string(),
                on: machine["on"].as_bool()?,
                client: None,
                invited: false,
                accepted: false,
            })
        })
        .collect::<Option<_>>()?;
    let serve = &saved["serve"];
    let process = serve["pid"]
        .as_u64()
        .and_then(|pid| u32::try_from(pid).ok())
        .zip(serve["since"].as_str())
        .map(|(pid, since)| Process {
            pid,
            since: since.to_string(),
        });
    Some((
        u16::try_from(saved["port"].as_u64()?).ok()?,
        machines,
        process,
    ))
}

/// Bring back what was on when the server last stopped, and undo what was
/// halfway.
pub(crate) fn resume(server: &Arc<Server>) {
    let (halfway, unreadable, on, left) = {
        let inner = server.intercom.inner.lock().unwrap();
        let halfway: Vec<IpAddr> = inner
            .machines
            .iter()
            .filter(|machine| !machine.on)
            .map(|machine| machine.address)
            .collect();
        let on = inner.machines.iter().any(|machine| machine.on);
        (halfway, inner.unreadable, on, inner.process.is_some())
    };
    if halfway.is_empty() && !unreadable && !on && !left {
        return;
    }
    apart("intercom-resume", server, move |server| {
        {
            let _work = server.intercom.work.lock().unwrap();
            stop_left(&server);
        }
        for address in halfway {
            log("undo a link left halfway", undo(&server, address));
        }
        if unreadable {
            eprintln!("intercom: its saved links could not be read; all are off");
            let _work = server.intercom.work.lock().unwrap();
            log("undo the links it can't tell", forget_left_over(&server));
        }
        if on {
            revive(&server);
        }
    });
}

/// Client `number` left: what it began and didn't finish is undone.
pub(crate) fn left(server: &Arc<Server>, number: u64) {
    let halfway: Vec<IpAddr> = {
        let mut inner = server.intercom.inner.lock().unwrap();
        let started = inner.starters.remove(&number);
        let halfway: Vec<IpAddr> = inner
            .machines
            .iter()
            .filter(|machine| !machine.on && machine.client == Some(number))
            .map(|machine| machine.address)
            .collect();
        if !started && halfway.is_empty() {
            return;
        }
        halfway
    };
    if server.stopping() {
        return;
    }
    apart("intercom-left", server, move |server| {
        for address in halfway {
            log("undo a link left halfway", undo(&server, address));
        }
        let _work = server.intercom.work.lock().unwrap();
        rest(&server);
    });
}

/// Do what client `number` asked under `id`; the answer.
pub(crate) fn answer(server: &Arc<Server>, number: u64, id: &str, ask: Ask) -> Value {
    let mut told = json!({});
    let done = match ask {
        Ask::State => {
            // Without a tailnet it has no address, which the state says.
            let _ = server.intercom.locate();
            Ok(())
        }
        Ask::Start => start(server, number),
        Ask::Invite { address, name } => invite(server, number, address, &name).map(|invited| {
            told = invited;
        }),
        Ask::Accept {
            address,
            port,
            name,
            token,
            fingerprint,
        } => accept(
            server,
            number,
            SocketAddr::new(address, port),
            &name,
            &token,
            &fingerprint,
        ),
        Ask::Finish { address } => finish(server, number, address),
        Ask::Stop { address } => {
            server
                .intercom
                .inner
                .lock()
                .unwrap()
                .starters
                .remove(&number);
            undo(server, address)
        }
    };
    if let Err((failure, detail)) = done {
        return wire::failed(id, failure.code(), &detail);
    }
    let mut reply = server.intercom.state().message();
    reply["id"] = json!(id);
    for field in ["token", "fingerprint"] {
        if told[field].is_string() {
            reply[field] = told[field].take();
        }
    }
    reply
}

fn start(server: &Arc<Server>, number: u64) -> Result<(), Failed> {
    let _work = server.intercom.work.lock().unwrap();
    // Before anything that takes its time: whoever leaves meanwhile is noted
    // to have started it (`left`), and one gone already is seen here.
    let by_hand = {
        let mut inner = server.intercom.inner.lock().unwrap();
        inner.starters.insert(number);
        matches!(inner.daemon, Daemon::ByHand(_))
    };
    let started = present(server, number).and_then(|()| {
        let usage = run(server, &["--help"], None)?;
        if !names::can_be_linked(&usage.stderr) {
            return Err((
                Failure::OldShell,
                "this machine's Gentle Shell can't be linked".into(),
            ));
        }
        forget_left_over(server)?;
        server.intercom.inner.lock().unwrap().tries = 0;
        // It may have ended since.
        if !serve_after_by_hand(server)? {
            serve(server)?;
        }
        if server.intercom.inner.lock().unwrap().failed == Some(Failure::ByHandElsewhere) {
            return Err((
                Failure::ByHandElsewhere,
                "the one started by hand listens elsewhere".into(),
            ));
        }
        // Gone while it started: its leaving found nothing to stop.
        present(server, number)
    });
    if started.is_err() {
        let mut inner = server.intercom.inner.lock().unwrap();
        inner.starters.remove(&number);
        drop(inner);
        close_unneeded(server);
        // The one a person had ended, and a link still needs one.
        if by_hand && server.intercom.inner.lock().unwrap().needs_one() {
            apart("intercom-revive", server, |server| revive(&server));
        }
    }
    started?;
    changed(server);
    settle(server);
    Ok(())
}

fn invite(server: &Arc<Server>, number: u64, address: IpAddr, name: &str) -> Result<Value, Failed> {
    let _work = server.intercom.work.lock().unwrap();
    present(server, number)?;
    let name = begin(server, number, address, name)?;
    let (own, port, me) = {
        let inner = server.intercom.inner.lock().unwrap();
        let own = inner
            .address
            .ok_or((Failure::NoTailnet, "no tailnet address".to_string()))?;
        (own, inner.port, names::machine_name(&inner.name))
    };
    let at = SocketAddr::new(own, port).to_string();
    let pair = [
        "pair",
        "--for",
        &name,
        "--name",
        &me,
        "--address",
        &at,
        "--replace",
        "--json",
    ];
    let mut paired = json_of(run(server, &pair, None)?)?;
    note(server, address, |machine| machine.invited = true);
    Ok(json!({"token": paired["token"].take(), "fingerprint": paired["fingerprint"].take()}))
}

fn accept(
    server: &Arc<Server>,
    number: u64,
    at: SocketAddr,
    name: &str,
    token: &Token,
    fingerprint: &str,
) -> Result<(), Failed> {
    let _work = server.intercom.work.lock().unwrap();
    present(server, number)?;
    let name = begin(server, number, at.ip(), name)?;
    let to = at.to_string();
    let link = [
        "link",
        &name,
        &to,
        "--token",
        "-",
        "--fingerprint",
        fingerprint,
        "--json",
    ];
    json_of(run(server, &link, Some(token))?)?;
    note(server, at.ip(), |machine| machine.accepted = true);
    let peers = json_of(run(server, &["peers", "--check", "--json"], None)?)?;
    let peer = peers["peers"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|peer| peer["name"] == json!(name))
        .ok_or((Failure::Broken, "the link was not kept".to_string()))?;
    if peer["reachable"] == true {
        return Ok(());
    }
    let reason = peer["reason"].as_str().unwrap_or("unreachable");
    Err((Failure::of_check(reason), format!("{to}: {reason}")))
}

fn finish(server: &Arc<Server>, number: u64, address: IpAddr) -> Result<(), Failed> {
    let _work = server.intercom.work.lock().unwrap();
    present(server, number)?;
    let machine = server
        .intercom
        .inner
        .lock()
        .unwrap()
        .machines
        .iter()
        .find(|machine| machine.address == address)
        .filter(|machine| machine.on || machine.client == Some(number))
        .filter(|machine| machine.on || machine.invited || machine.accepted)
        .cloned()
        .ok_or((
            Failure::Broken,
            "there is no such link to finish".to_string(),
        ))?;
    if machine.on {
        return Ok(());
    }
    let trusted = json_of(run(server, &["trust", &machine.name, "--json"], None)?)?;
    if (machine.invited && trusted["credential"].is_null())
        || (machine.accepted && trusted["peer"].is_null())
    {
        return Err((Failure::Broken, "half of the link is missing".into()));
    }
    note(server, address, |machine| machine.on = true);
    if let Err(failed) = server.intercom.save() {
        note(server, address, |machine| machine.on = false);
        return Err(failed);
    }
    {
        let mut inner = server.intercom.inner.lock().unwrap();
        inner.starters.remove(&number);
        inner.unreadable = false;
        // It ended while no link needed it yet, which counts as a try too.
        // Windows runs none.
        if !cfg!(windows) && inner.needs_one() {
            inner.ended = true;
            apart("intercom-revive", server, |server| revive(&server));
        }
    }
    changed(server);
    settle(server);
    Ok(())
}

/// Undo the link with `address` here, whatever of it there is.
fn undo(server: &Arc<Server>, address: IpAddr) -> Result<(), Failed> {
    let _work = server.intercom.work.lock().unwrap();
    forget_left_over(server)?;
    let machine = {
        let mut inner = server.intercom.inner.lock().unwrap();
        inner
            .machines
            .iter_mut()
            .find(|machine| machine.address == address)
            .map(|machine| {
                // Off from now, even if the rest of it fails or is cut short.
                machine.on = false;
                machine.client = None;
                machine.name.clone()
            })
    };
    if let Some(name) = machine {
        let saved = server.intercom.save();
        let forgotten = forget(server, &name);
        // Kept until it is saved too, so asking again does what is left.
        if forgotten.is_ok() && saved.is_ok() {
            server
                .intercom
                .inner
                .lock()
                .unwrap()
                .machines
                .retain(|machine| machine.address != address);
        }
        if forgotten.is_err() {
            // It may still have access: cut off now, not once the sessions are
            // off.
            close_unneeded(server);
        }
        rest(server);
        changed(server);
        forgotten?;
        saved?;
        server.intercom.save()?;
    } else {
        rest(server);
    }
    Ok(())
}

/// Take from this machine's Gentle Shell all it keeps of `name`, its trust
/// first, so its messages stop waking anyone at once.
fn forget(server: &Arc<Server>, name: &str) -> Result<(), Failed> {
    // Refused when there is nothing to lift, or more than one credential:
    // the rest takes them all.
    let _ = run(server, &["untrust", name, "--json"], None)?;
    let devices = json_of(run(server, &["devices", "--json"], None)?)?;
    let peers = json_of(run(server, &["peers", "--json"], None)?)?;
    let named = |list: &Value| -> Vec<Value> {
        list.as_array()
            .into_iter()
            .flatten()
            .filter(|kept| kept["name"] == json!(name))
            .cloned()
            .collect()
    };
    for device in named(&devices["devices"]) {
        let id = device["id"].as_str().unwrap_or_default();
        json_of(run(server, &["revoke", id, "--json"], None)?)?;
    }
    if !named(&peers["peers"]).is_empty() {
        json_of(run(server, &["unlink", name, "--json"], None)?)?;
    }
    Ok(())
}

/// Take every link a switch made, told by its name, when which were on can't
/// be read. Those a person made stay. Until it works nothing is served and the
/// file stays as it is. The caller holds `work`.
fn forget_left_over(server: &Arc<Server>) -> Result<(), Failed> {
    if !server.intercom.inner.lock().unwrap().left_over {
        return Ok(());
    }
    let devices = json_of(run(server, &["devices", "--json"], None)?)?;
    let peers = json_of(run(server, &["peers", "--json"], None)?)?;
    let linked: HashSet<&str> = [&devices["devices"], &peers["peers"]]
        .into_iter()
        .filter_map(Value::as_array)
        .flatten()
        .filter_map(|kept| kept["name"].as_str())
        .filter(|name| names::linked_here(name))
        .collect();
    for name in linked {
        forget(server, name)?;
    }
    server.intercom.inner.lock().unwrap().left_over = false;
    server.intercom.save()
}

/// Stop what no link needs: the sessions' reach in the background, since an
/// agent may take its time, and then the intercom. The caller holds `work`.
fn rest(server: &Arc<Server>) {
    let reached = {
        let inner = server.intercom.inner.lock().unwrap();
        // One being asked now isn't in `reached` until it answers.
        inner.settling || !inner.reached.is_empty()
    };
    if reached {
        settle(server);
    } else {
        close_unneeded(server);
    }
}

/// Stop the intercom started here once no link is on or being made. The
/// caller holds `work`.
fn close_unneeded(server: &Arc<Server>) {
    {
        let mut inner = server.intercom.inner.lock().unwrap();
        let needed = |machine: &Machine| machine.on || machine.client.is_some();
        if !inner.starters.is_empty() || inner.machines.iter().any(needed) {
            return;
        }
        inner.failed = None;
    }
    server.intercom.close();
}

/// Note a link being made with `address`, saved before anything is given, so
/// it can always be undone; its name here.
fn begin(
    server: &Arc<Server>,
    number: u64,
    address: IpAddr,
    label: &str,
) -> Result<String, Failed> {
    let name = names::machine_name(label);
    let busy = || {
        (
            Failure::Broken,
            "another app is changing it now".to_string(),
        )
    };
    let others =
        |machine: &Machine| !machine.on && machine.client.is_some_and(|client| client != number);
    // Checked whole before anything changes.
    let replaced = {
        let inner = server.intercom.inner.lock().unwrap();
        let machines = &inner.machines;
        if let Some(machine) = machines.iter().find(|m| m.address == address) {
            if machine.name != name {
                return Err((Failure::Broken, "that machine changed its name".into()));
            }
            if others(machine) {
                return Err(busy());
            }
            if !machine.on && machine.client == Some(number) {
                return Ok(name);
            }
        }
        let same = machines.iter().find(|m| m.name == name);
        let replaced = same.filter(|machine| machine.address != address);
        if replaced.is_some_and(others) {
            return Err(busy());
        }
        replaced.map(|machine| machine.address)
    };
    // Another machine had that name before: what it was given is taken back
    // first, and only then is it forgotten.
    if let Some(replaced) = replaced {
        forget(server, &name)?;
        let mut inner = server.intercom.inner.lock().unwrap();
        inner.machines.retain(|m| m.address != replaced);
    }
    {
        let mut inner = server.intercom.inner.lock().unwrap();
        inner.machines.retain(|m| m.address != address);
        inner.machines.push(Machine {
            address,
            name: name.clone(),
            on: false,
            client: Some(number),
            invited: false,
            accepted: false,
        });
    }
    server.intercom.save()?;
    changed(server);
    // Gone just now: its leaving may not have seen this one.
    if !server.has_client(number) {
        left(server, number);
    }
    present(server, number)?;
    Ok(name)
}

fn note(server: &Arc<Server>, address: IpAddr, change: impl FnOnce(&mut Machine)) {
    let mut inner = server.intercom.inner.lock().unwrap();
    if let Some(machine) = inner.machines.iter_mut().find(|m| m.address == address) {
        change(machine);
    }
}

/// Whether client `number` is still there: what it asked and can no longer
/// finish isn't begun.
fn present(server: &Arc<Server>, number: u64) -> Result<(), Failed> {
    if server.has_client(number) {
        Ok(())
    } else {
        Err((Failure::Broken, "who asked for it left".into()))
    }
}

/// Tell every client that may ask how its links stand now.
fn changed(server: &Arc<Server>) {
    server.tell_programs(&server.intercom.state().message());
}

/// Have an intercom running on this machine's tailnet address, and only
/// there. The caller holds `work`.
fn serve(server: &Arc<Server>) -> Result<(), Failed> {
    let address = server.intercom.locate()?;
    // Windows writes to the others and can't be written to: being on the
    // tailnet again is all it needed.
    if cfg!(windows) {
        server.intercom.inner.lock().unwrap().failed = None;
        return Ok(());
    }
    let (port, linked) = {
        let inner = server.intercom.inner.lock().unwrap();
        if !matches!(inner.daemon, Daemon::Off) {
            return Ok(());
        }
        (inner.port, !inner.machines.is_empty())
    };
    stop_left(server);
    let ran = match spawn(server, SocketAddr::new(address, port)) {
        // Nobody knows its port yet: any free one does.
        Err((Failure::PortTaken, _)) if !linked => spawn(server, SocketAddr::new(address, 0)),
        ran => ran,
    }?;
    let (child, port) = match ran {
        Ran::Ours(child, port) => (child, port),
        Ran::Theirs(socket) => {
            let at = SocketAddr::new(address, port);
            let away = (!answers(at)).then_some(Failure::ByHandElsewhere);
            eprintln!("intercom: using the one already running");
            let number = {
                let mut inner = server.intercom.inner.lock().unwrap();
                inner.failed = away;
                inner.served += 1;
                inner.daemon = Daemon::ByHand(inner.served);
                inner.served
            };
            apart("intercom-by-hand", server, move |server| {
                follow_by_hand(&server, &socket, at, number)
            });
            return Ok(());
        }
    };
    let process = process(child.id());
    let mut inner = server.intercom.inner.lock().unwrap();
    inner.failed = None;
    eprintln!("intercom: serving at {}", SocketAddr::new(address, port));
    inner.port = port;
    inner.process = process;
    inner.served += 1;
    let number = inner.served;
    let stop = Arc::new(AtomicBool::new(false));
    let (say, stopped) = mpsc::channel();
    inner.daemon = Daemon::Ours {
        number,
        stop: stop.clone(),
        stopped,
    };
    drop(inner);
    log("save its process", server.intercom.save());
    apart("intercom", server, move |server| {
        watch(server, child, number, &stop, &say)
    });
    // The server may have closed its intercom while this one started.
    if server.stopping() {
        server.intercom.close();
    }
    Ok(())
}

/// See that the one a person started still runs and can be written to, and
/// start its own when it doesn't. Until it is another's turn or it is let go.
fn follow_by_hand(server: &Arc<Server>, socket: &str, at: SocketAddr, number: u64) {
    loop {
        let until = Instant::now() + BY_HAND_WAIT;
        while Instant::now() < until {
            if server.stopping() {
                return;
            }
            std::thread::sleep(Duration::from_millis(200));
        }
        let away = (!answers(at)).then_some(Failure::ByHandElsewhere);
        {
            let runs = runs_at(socket);
            let mut inner = server.intercom.inner.lock().unwrap();
            if !matches!(inner.daemon, Daemon::ByHand(now) if now == number) {
                return;
            }
            if runs {
                let told = std::mem::replace(&mut inner.failed, away) != away;
                drop(inner);
                if told {
                    changed(server);
                }
                continue;
            }
            // Every session's reach ended with it, also if a person started
            // another since.
            inner.ends += 1;
        }
        let tried = {
            let _work = server.intercom.work.lock().unwrap();
            serve_after_by_hand(server)
        };
        match tried {
            // Another follows it now.
            Ok(_) => {
                changed(server);
                settle(server);
            }
            Err((_, why)) => {
                eprintln!("intercom: {why}");
                revive(server);
            }
        }
        return;
    }
}

/// Whether anything listens at `at`.
fn answers(at: SocketAddr) -> bool {
    std::net::TcpStream::connect_timeout(&at, STOP_GRACE).is_ok()
}

/// Whether the intercom whose local socket this is runs.
#[cfg(unix)]
fn runs_at(socket: &str) -> bool {
    std::os::unix::net::UnixStream::connect(socket).is_ok()
}

/// Windows has no `intercom serve`.
#[cfg(not(unix))]
fn runs_at(_: &str) -> bool {
    false
}

/// Start its own in place of a person's that ended; whether there was one to
/// look at. The caller holds `work`.
fn serve_after_by_hand(server: &Arc<Server>) -> Result<bool, Failed> {
    {
        let mut inner = server.intercom.inner.lock().unwrap();
        if !matches!(inner.daemon, Daemon::ByHand(_)) {
            return Ok(false);
        }
        inner.daemon = Daemon::Off;
    }
    let served = serve(server);
    let mut inner = server.intercom.inner.lock().unwrap();
    if !matches!(inner.daemon, Daemon::ByHand(_)) {
        // Every session's reach ended with it.
        inner.ends += 1;
    }
    drop(inner);
    served.map(|()| true)
}

/// Stop the intercom this server left running when it ended with no chance to
/// stop it. Its sessions ended with the server, so nobody uses it. Only the
/// very process it started: any other is a person's. The caller holds `work`.
fn stop_left(server: &Arc<Server>) {
    let kept = || server.intercom.inner.lock().unwrap();
    let left = kept().process.clone();
    let Some(left) = left else { return };
    // Nothing starts one on Windows.
    #[cfg(not(unix))]
    let _ = left;
    #[cfg(unix)]
    if process(left.pid).as_ref() == Some(&left) {
        eprintln!("intercom: stopping the one left running");
        for signal in [libc::SIGTERM, libc::SIGKILL] {
            let until = Instant::now() + STOP_GRACE;
            // SAFETY: plain syscall on the group this server started, whose
            // leader was just seen to be that same process.
            unsafe {
                libc::killpg(left.pid as libc::pid_t, signal);
            }
            while Instant::now() < until && process(left.pid).as_ref() == Some(&left) {
                std::thread::sleep(Duration::from_millis(50));
            }
            if process(left.pid).as_ref() != Some(&left) {
                break;
            }
        }
        // Still there: it is known again the next time.
        if process(left.pid).as_ref() == Some(&left) {
            eprintln!("intercom: it doesn't stop");
            return;
        }
    }
    kept().process = None;
    log("save that it stopped", server.intercom.save());
}

/// Process `pid` as the system knows it now; `None` when there is none, or
/// when it began can't be told.
#[cfg(target_os = "linux")]
fn process(pid: u32) -> Option<Process> {
    // Its ticks since the system started, and which start that was. The name,
    // in parentheses, may hold spaces.
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    let mut fields = stat.rsplit_once(')')?.1.split_whitespace();
    let ended = fields.next()? == "Z";
    let ticks = fields.nth(18)?;
    let boot = std::fs::read_to_string("/proc/sys/kernel/random/boot_id").ok()?;
    (!ended).then(|| Process {
        pid,
        since: format!("{} {ticks}", boot.trim()),
    })
}

#[cfg(all(unix, not(target_os = "linux")))]
fn process(pid: u32) -> Option<Process> {
    let mut command = pi_rpc::command("/bin/ps");
    command
        .args(["-o", "stat=,lstart=", "-p", &pid.to_string()])
        .env("LC_ALL", "C")
        .env("TZ", "UTC")
        .stdin(Stdio::null())
        .stderr(Stdio::null());
    let (_, said) = pi_rpc::output_within(&mut command, COMMAND_DEADLINE)?;
    let (stat, since) = said.trim().split_once(char::is_whitespace)?;
    (!stat.starts_with('Z')).then(|| Process {
        pid,
        since: since.trim().to_string(),
    })
}

/// No intercom runs on Windows.
#[cfg(windows)]
fn process(_: u32) -> Option<Process> {
    None
}

/// Start `intercom serve` at `bind`: it and the port it took once it listens,
/// or `None` when one already runs.
fn spawn(server: &Arc<Server>, bind: SocketAddr) -> Result<Ran, Failed> {
    let broken = |why: String| (Failure::NotRunning, why);
    let mut command = intercom(server, &["serve", "--bind", &bind.to_string(), "--json"])?;
    command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    #[cfg(unix)]
    std::os::unix::process::CommandExt::process_group(&mut command, 0);
    let mut child = command
        .spawn()
        .map_err(|error| broken(format!("could not start it: {error}")))?;
    pi_rpc::contain(&child);
    let (mut out, err) = (child.stdout.take(), child.stderr.take());
    let (say, first) = mpsc::channel();
    let reading = std::thread::Builder::new()
        .name("intercom-out".into())
        .spawn(move || {
            let mut line = String::new();
            if let Some(out) = out.as_mut() {
                let _ = BufReader::new(out).read_line(&mut line);
            }
            let _ = say.send(line);
            // What it says while it runs goes to the server's log.
            let mut said = String::new();
            for line in err.into_iter().flat_map(|err| BufReader::new(err).lines()) {
                let Ok(line) = line else { break };
                eprintln!("intercom: {line}");
                if said.len() < 4096 {
                    said.push_str(&line);
                    said.push('\n');
                }
            }
            said
        });
    let line = first.recv_timeout(COMMAND_DEADLINE).unwrap_or_default();
    let port = serde_json::from_str::<Value>(&line)
        .ok()
        .and_then(|ready| u16::try_from(ready["port"].as_u64()?).ok());
    if let Some(port) = port {
        return Ok(Ran::Ours(child, port));
    }
    pi_rpc::stop_tree(&mut child, STOP_GRACE);
    let said = reading
        .ok()
        .and_then(|reading| reading.join().ok())
        .unwrap_or_default();
    if let Some(socket) = names::serves_already(&said) {
        return Ok(Ran::Theirs(socket.to_string()));
    }
    Err((Failure::of_serve(&said), first_line(&said)))
}

/// Wait for the intercom `child` to be told to stop, or to end by itself,
/// which brings it back.
fn watch(
    server: Arc<Server>,
    mut child: Child,
    number: u64,
    stop: &AtomicBool,
    say: &mpsc::Sender<()>,
) {
    let since = Instant::now();
    while matches!(child.try_wait(), Ok(None)) {
        if stop.load(Ordering::SeqCst) {
            pi_rpc::stop_tree(&mut child, STOP_GRACE);
            let _ = say.send(());
            eprintln!("intercom: stopped");
            return;
        }
        std::thread::sleep(Duration::from_millis(200));
    }
    let _ = say.send(());
    if !lost(&server, Some(number)) {
        return;
    }
    {
        let mut inner = server.intercom.inner.lock().unwrap();
        inner.ended = true;
        if since.elapsed() >= STEADY {
            inner.tries = 0;
        }
    }
    revive(&server);
}

/// Its intercom ended, and with it every session's reach. Whether it was the
/// one it had: `number` of those started here, or else a person's.
fn lost(server: &Arc<Server>, number: Option<u64>) -> bool {
    let mut inner = server.intercom.inner.lock().unwrap();
    let had = match &inner.daemon {
        Daemon::Off => false,
        Daemon::Ours { number: had, .. } => Some(*had) == number,
        Daemon::ByHand(_) => number.is_none(),
    };
    if had {
        inner.process = None;
        inner.daemon = Daemon::Off;
        inner.ends += 1;
    }
    had
}

/// Bring its intercom back while a link needs it: a few tries, then it says it
/// can't. One that listens and ends soon after counts as a try like one that
/// never listened. It waits for the tailnet as long as it takes.
fn revive(server: &Arc<Server>) {
    if std::mem::replace(&mut server.intercom.inner.lock().unwrap().reviving, true) {
        return;
    }
    loop {
        let tried = {
            let _work = server.intercom.work.lock().unwrap();
            let (needed, ended) = {
                let mut inner = server.intercom.inner.lock().unwrap();
                (inner.needs_one(), std::mem::take(&mut inner.ended))
            };
            if !needed || server.stopping() {
                None
            } else if ended {
                Some(Err((Failure::NotRunning, "it ended by itself".into())))
            } else {
                Some(serve(server))
            }
        };
        let wait = match tried {
            None => None,
            Some(Ok(())) => {
                changed(server);
                settle(server);
                None
            }
            Some(Err((failure, why))) => {
                eprintln!("intercom: {why}");
                let (wait, told) = {
                    let mut inner = server.intercom.inner.lock().unwrap();
                    let wait = if failure == Failure::NoTailnet {
                        Some(TAILNET_WAIT)
                    } else {
                        inner.tries += 1;
                        TRIES.get(inner.tries - 1).copied()
                    };
                    // Said at once without a tailnet, which only a person
                    // brings back; else once it gives up.
                    let failed =
                        (failure == Failure::NoTailnet || wait.is_none()).then_some(failure);
                    (wait, std::mem::replace(&mut inner.failed, failed) != failed)
                };
                if told {
                    changed(server);
                }
                wait
            }
        };
        let Some(wait) = wait else {
            let stopping = server.stopping();
            // One that ended meanwhile found this still at it, and left.
            let mut inner = server.intercom.inner.lock().unwrap();
            if inner.ended && inner.needs_one() && !stopping {
                continue;
            }
            inner.reviving = false;
            return;
        };
        let until = Instant::now() + wait;
        while Instant::now() < until && !server.stopping() {
            std::thread::sleep(Duration::from_millis(200));
        }
    }
}

/// Have the sessions as reachable as the links say, in the background: called
/// whenever one starts, wakes, or changes its name or conversation. Costs
/// nothing while no machine is on.
pub(crate) fn settle(server: &Arc<Server>) {
    {
        let mut inner = server.intercom.inner.lock().unwrap();
        if inner.settling {
            inner.settle_again = true;
            return;
        }
        if !inner.machines.iter().any(|machine| machine.on) && inner.reached.is_empty() {
            return;
        }
        inner.settling = true;
    }
    let started = apart("intercom-sessions", server, |server| {
        let mut tries = 0;
        loop {
            let settled = reach(&server);
            let stopping = server.stopping();
            {
                let mut inner = server.intercom.inner.lock().unwrap();
                if std::mem::take(&mut inner.settle_again) {
                    tries = 0;
                    continue;
                }
                tries += 1;
                if settled || tries == AGENT_TRIES || stopping {
                    inner.settling = false;
                    break;
                }
            }
            std::thread::sleep(AGENT_WAIT);
        }
        let _work = server.intercom.work.lock().unwrap();
        close_unneeded(&server);
    });
    if !started {
        server.intercom.inner.lock().unwrap().settling = false;
    }
}

/// Ask every session's agent to be as reachable as the links say, all at
/// once; whether all answered. Only [`settle`] calls it, one at a time.
fn reach(server: &Arc<Server>) -> bool {
    let sessions = server.hosted();
    let old = |inner: &Inner| {
        let reached = inner.reached.values();
        reached.filter(|reached| reached.is == Reach::Old).count()
    };
    let (on, before, marks, had_old) = {
        let mut inner = server.intercom.inner.lock().unwrap();
        let had_old = old(&inner);
        inner.reached.retain(|id, reached| {
            sessions
                .iter()
                .any(|session| session.id == *id && session.generation == reached.generation)
        });
        let on = inner.machines.iter().any(|machine| machine.on);
        // Not back yet: its return settles them.
        if on && matches!(inner.daemon, Daemon::Off) {
            return true;
        }
        // As they are before asking: one that changes meanwhile asks again.
        let marks: Vec<_> = sessions.iter().map(|s| inner.mark(&s.id)).collect();
        (on, inner.reached.clone(), marks, had_old)
    };
    let aliases = before.values().filter_map(|reached| reached.is.alias());
    let taken = Mutex::new(aliases.cloned().collect::<Vec<_>>());
    let answers: Vec<(&Hosted, Result<Option<Reach>, String>)> = std::thread::scope(|scope| {
        let asked: Vec<_> = sessions
            .iter()
            .zip(&marks)
            .map(|(session, mark)| {
                let (had, taken) = (before.get(&session.id), &taken);
                let again = had.is_some_and(|had| had.mark != *mark);
                // Given out in the order of the list, so those called the
                // same keep their names after a restart.
                let alias = on.then(|| reserve(session, had, again, taken)).flatten();
                let ask = move || {
                    if on {
                        turn_on(server, session, had, again, alias, taken).map(Some)
                    } else {
                        turn_off(server, session, had).map(|()| None)
                    }
                };
                // `scope.spawn` would panic without a thread for it, and end
                // the settling for good.
                (
                    session,
                    std::thread::Builder::new().spawn_scoped(scope, ask),
                )
            })
            .collect();
        asked
            .into_iter()
            .map(|(session, asked)| {
                let answer = match asked {
                    Ok(asked) => asked.join().unwrap_or(Err("panicked".into())),
                    Err(error) => Err(error.to_string()),
                };
                (session, answer)
            })
            .collect()
    });
    let (mut settled, mut gone) = (true, false);
    let has_old = {
        let mut inner = server.intercom.inner.lock().unwrap();
        for ((session, answer), mark) in answers.into_iter().zip(marks) {
            let reached = match answer {
                Ok(reached) => reached,
                Err(why) => {
                    eprintln!("intercom: session {}: {why}", session.id);
                    gone |= why == NO_DAEMON;
                    // Its reach ended with the intercom.
                    if on || why != NO_DAEMON {
                        // What it was asked before still holds: asked again.
                        settled = false;
                        continue;
                    }
                    None
                }
            };
            match reached {
                Some(is) => {
                    settled &= !matches!(is, Reach::Asked(_));
                    let named = before
                        .get(&session.id)
                        .filter(|had| had.is.alias() == is.alias());
                    let reached = Reached {
                        generation: session.generation,
                        title: named.map_or(&session.title, |had| &had.title).clone(),
                        is,
                        mark,
                    };
                    inner.reached.insert(session.id.clone(), reached);
                }
                None => {
                    inner.reached.remove(&session.id);
                }
            }
        }
        old(&inner)
    };
    if had_old != has_old {
        changed(server);
    }
    // A person's intercom ended: this machine's own takes its place.
    if gone && lost(server, None) {
        apart("intercom-revive", server, |server| revive(&server));
    }
    settled
}

/// Take a free alias for `session`; `None` when it keeps the one it has.
fn reserve(
    session: &Hosted,
    had: Option<&Reached>,
    again: bool,
    taken: &Mutex<Vec<String>>,
) -> Option<String> {
    if had.is_some_and(|had| !again || had.is.alias().is_some()) {
        return None;
    }
    let mut taken = taken.lock().unwrap();
    let alias = names::alias(&session.title, taken.iter().map(String::as_str));
    taken.push(alias.clone());
    Some(alias)
}

/// Make `session` reachable as `alias`, or leave it as a person did.
fn turn_on(
    server: &Server,
    session: &Hosted,
    had: Option<&Reached>,
    again: bool,
    mut alias: Option<String>,
    taken: &Mutex<Vec<String>>,
) -> Result<Reach, String> {
    let on = |alias: &str| match ask(server, session, json!({"action": "on", "alias": alias})) {
        Ok(_) => Ok(Reach::Here(alias.into())),
        // It may do it yet: known as asked here, never as a person's.
        Err(why) if why == NO_ANSWER => Ok(Reach::Asked(alias.into())),
        Err(code) => Err(code),
    };
    let state = || ask(server, session, json!({"action": "state"}));
    if let Some(had) = had {
        if !again && !matches!(had.is, Reach::Asked(_)) {
            return Ok(had.is.clone());
        }
        if let Some(alias) = had.is.alias() {
            // It keeps its alias while it is on, whatever its title does now:
            // the way to another is turning it off, which drops the messages
            // it hasn't read. Once it is off, there are none.
            if had.title == session.title || state()? {
                match on(alias) {
                    Ok(is) => return Ok(is),
                    // Under another alias now: a person's.
                    Err(code) if code == REFUSED => {}
                    Err(code) => return Err(code),
                }
            } else {
                taken.lock().unwrap().retain(|taken| taken != alias);
            }
        }
    }
    match state() {
        Ok(true) => return Ok(Reach::ByHand),
        Ok(false) => {}
        Err(code) if code == "unsupported_method" => return Ok(Reach::Old),
        Err(code) => return Err(code),
    }
    for _ in 0..ALIAS_TRIES {
        let alias = alias.take().unwrap_or_else(|| {
            let mut taken = taken.lock().unwrap();
            let alias = names::alias(&session.title, taken.iter().map(String::as_str));
            taken.push(alias.clone());
            alias
        });
        match on(&alias) {
            Ok(is) => return Ok(is),
            // Someone else's, unless a person turned this one on meanwhile.
            Err(code) if code == REFUSED => {
                if state()? {
                    return Ok(Reach::ByHand);
                }
            }
            Err(code) => return Err(code),
        }
    }
    Err("its name is taken".into())
}

fn turn_off(server: &Server, session: &Hosted, had: Option<&Reached>) -> Result<(), String> {
    let Some(had) = had else { return Ok(()) };
    if let Reach::Asked(alias) = &had.is {
        // Refused under that alias: a person turned it on since, and it stays.
        let on = json!({"action": "on", "alias": alias});
        if ask(server, session, on).is_err_and(|code| code == REFUSED) {
            return Ok(());
        }
    }
    if had.is.alias().is_some() {
        ask(server, session, json!({"action": "off"}))?;
    }
    Ok(())
}

/// Send `session`'s agent one `session_intercom` request: whether it is
/// reachable then, or the code it refused with.
fn ask(server: &Server, session: &Hosted, params: Value) -> Result<bool, String> {
    let method = "session_intercom";
    let tag = server.next();
    let data = ask_desktop(&session.process, tag, method, params, AGENT_DEADLINE)?;
    Ok(data["on"] == true)
}

const DESKTOP_REQUEST: &str = "server";

/// The command of the Desktop request `method`, under the server's `tag`.
pub(crate) fn desktop(tag: u64, method: &str, params: Value) -> Result<Value, String> {
    let payload = json!({
        "schema": pi_rpc::desktop_rpc::SCHEMA,
        "requestId": DESKTOP_REQUEST,
        "method": method,
        "params": params,
    });
    relay::desktop_command(&payload.to_string(), tag)
}

/// Whether `answer`, a Desktop record as the agent wrote it, is to one of
/// those requests.
pub(crate) fn is_ours(answer: &Value) -> bool {
    let request = answer["requestId"].as_str().unwrap_or_default();
    let request = request.strip_prefix(relay::RELAYED_REQUEST);
    let request = request.and_then(|request| request.split_once('-'));
    request.is_some_and(|(_, request)| request == DESKTOP_REQUEST)
}

/// The answer in `record` to that request, if it is of it.
pub(crate) fn desktop_answer(record: Value, tag: u64) -> Option<Value> {
    if record["widgetKey"] != pi_rpc::desktop_rpc::WIDGET_KEY {
        return None;
    }
    let record = relay::desktop_record(record, tag)?;
    let answer = serde_json::from_str::<Value>(record["widgetLines"][0].as_str()?).ok()?;
    (answer["requestId"] == DESKTOP_REQUEST).then_some(answer)
}

/// Send `process` that request and wait for its data, or the code it refused
/// with.
pub(crate) fn ask_desktop(
    process: &PiProcess,
    tag: u64,
    method: &str,
    params: Value,
    deadline: Duration,
) -> Result<Value, String> {
    let command = desktop(tag, method, params)?;
    let (sink, records) = async_channel::unbounded();
    process.tap(sink);
    process
        .relay(command)
        .map_err(|error| format!("{error:#}"))?;
    let until = Instant::now() + deadline;
    loop {
        let record = match records.try_recv() {
            Ok(record) => record,
            Err(error) if error.is_closed() => return Err("its agent stopped".into()),
            Err(_) if Instant::now() > until => return Err(NO_ANSWER.into()),
            Err(_) => {
                std::thread::sleep(Duration::from_millis(20));
                continue;
            }
        };
        if let Some(mut answer) = desktop_answer(record, tag) {
            return if answer["ok"] == true {
                Ok(answer["data"].take())
            } else {
                Err(answer["error"]["code"]
                    .as_str()
                    .unwrap_or("refused")
                    .to_string())
            };
        }
    }
}

struct Said {
    ok: bool,
    stdout: String,
    stderr: String,
}

/// `gentle-shell intercom <args>`, as this machine's sessions run it.
fn intercom(server: &Server, args: &[&str]) -> Result<std::process::Command, Failed> {
    let backend = pi_rpc::resolve_backend(server.dir())
        .map_err(|error| (Failure::OldShell, format!("{error:#}")))?;
    Ok(backend.launcher_command(std::iter::once("intercom").chain(args.iter().copied())))
}

/// Run `gentle-shell intercom <args>` to its end. `token` goes to its input
/// and nowhere else: neither it nor what the command prints is logged.
fn run(server: &Server, args: &[&str], token: Option<&Token>) -> Result<Said, Failed> {
    let broken = |why: String| (Failure::Broken, format!("intercom {}: {why}", args[0]));
    let io = |error: std::io::Error| broken(error.to_string());
    let mut command = intercom(server, args)?;
    match token {
        Some(token) => {
            let (read, mut write) = std::io::pipe().map_err(io)?;
            write
                .write_all(format!("{}\n", token.reveal()).as_bytes())
                .map_err(io)?;
            command.stdin(read);
        }
        None => {
            command.stdin(Stdio::null());
        }
    }
    let (mut errors, write) = std::io::pipe().map_err(io)?;
    command.stderr(write);
    let ran = pi_rpc::output_within(&mut command, COMMAND_DEADLINE);
    // Its end of the pipe goes with it.
    drop(command);
    let (ok, stdout) = ran.ok_or_else(|| broken("it did not end in time".into()))?;
    let mut stderr = String::new();
    errors.read_to_string(&mut stderr).map_err(io)?;
    Ok(Said { ok, stdout, stderr })
}

/// What a command that succeeded printed; why it failed, otherwise.
fn json_of(said: Said) -> Result<Value, Failed> {
    if !said.ok {
        return Err((Failure::Broken, first_line(&said.stderr)));
    }
    serde_json::from_str(&said.stdout)
        .map_err(|_| (Failure::Broken, "it did not answer in JSON".into()))
}

fn first_line(text: &str) -> String {
    let line = text.lines().next().unwrap_or("it ended without a word");
    line.chars().take(300).collect()
}

fn log(what: &str, done: Result<(), Failed>) {
    if let Err((_, why)) = done {
        eprintln!("intercom: could not {what}: {why}");
    }
}

/// Do `work` on a thread of its own; whether it started.
fn apart(
    name: &str,
    server: &Arc<Server>,
    work: impl FnOnce(Arc<Server>) + Send + 'static,
) -> bool {
    let server = server.clone();
    let started = std::thread::Builder::new()
        .name(name.into())
        .spawn(move || work(server));
    if let Err(error) = &started {
        eprintln!("intercom: {error}");
    }
    started.is_ok()
}
