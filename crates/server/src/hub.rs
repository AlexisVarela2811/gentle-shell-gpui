//! The host's view of every machine in its list, for the phone (`web.rs`).
//!
//! While this server is the host (`role.rs`), the hub keeps one relay
//! connection per machine it can reach: this machine through its own
//! local endpoint, as any program of its owner, and each machine of the
//! list added by its SSH or tailnet address the way the app reaches it
//! (`pi_rpc::remote::ssh`, `pi_rpc::remote::tailnet`). A paired machine is
//! skipped: its key is the app's, not this server's. A list entry whose
//! server turns out to be this one (its `hello` carries this run's
//! `instance`) is this machine, already shown. A connection that fails or
//! drops is tried again, waiting twice as long each time, up to
//! [`LAST_RETRY`].
//!
//! Each machine lists its sessions as its server announces them
//! (`sessions`). One that becomes unreachable keeps the last list it gave
//! and when it was last seen, and none of its sessions shows as working:
//! nobody can tell any more.
//!
//! A phone viewing a session ([`Hub::view`]) is one more client of that
//! machine's server, on a connection of its own, attached to the session:
//! it never starts an agent, and closing it detaches. Up to
//! [`VIEW_BACKLOG`] of its records wait for the phone; one further behind
//! is let go ([`Watching::fell_behind`]) and comes back for a fresh
//! snapshot.

use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock, Weak, mpsc};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use anyhow::{Result, anyhow};
use pi_rpc::extensions::RUN_AGENTS_WIDGET;
use pi_rpc::remote::relay::{self as wire, Activity, Agent, SessionInfo};
use pi_rpc::remote::{Connection, plain};
use serde_json::{Value, json};

use crate::local;
use crate::paths::Paths;

pub mod agents;
pub mod center;
pub mod details;
pub mod letters;
pub mod recent;

/// This machine's id among the machines.
pub const THIS: &str = "this";

/// The machine list's key for this machine (`gentle_core::remote_machines`).
const THIS_MACHINE: &str = "local://this-machine";

/// The first wait before a machine is tried again, doubled each time.
const FIRST_RETRY: Duration = Duration::from_secs(1);
/// The longest wait before a machine is tried again.
const LAST_RETRY: Duration = Duration::from_secs(60);

/// How long a machine has to answer what the phone asks.
const ANSWER_DEADLINE: Duration = Duration::from_secs(30);

/// How long it has to keep a file: up to 15 MB must reach it first, over a
/// link that may be slow. As long as the phone has to send it here.
const FILE_DEADLINE: Duration = Duration::from_secs(120);

/// How long a machine has to say its theme: the phone's list waits for all.
const THEME_DEADLINE: Duration = Duration::from_secs(5);

/// How long this machine's own server has to say `hello`.
const HELLO_DEADLINE: Duration = Duration::from_secs(10);

/// How many records may wait for a phone viewing a session.
const VIEW_BACKLOG: usize = 256;

/// How the hub reaches a machine.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Target {
    This,
    Ssh {
        destination: String,
        port: Option<u16>,
    },
    Tailnet {
        host: String,
        port: u16,
    },
}

impl Target {
    /// How to reach `entry` of the machine list, as the app saves it
    /// (`name`, `host`, `port`, `fingerprint`); none for a paired machine.
    fn of(entry: &Value) -> Option<Self> {
        let fingerprint = entry["fingerprint"].as_str()?;
        let host = entry["host"].as_str().filter(|host| !host.is_empty())?;
        let port = entry["port"].as_u64().and_then(|p| u16::try_from(p).ok())?;
        if fingerprint.starts_with("ssh://") {
            // The app saves 22 when no port was given, and puts the port in
            // the address only when one was: otherwise it is ssh's choice.
            let given = fingerprint.ends_with(&format!(":{port}"));
            Some(Self::Ssh {
                destination: host.to_string(),
                port: given.then_some(port),
            })
        } else if fingerprint.starts_with("tailscale://") || fingerprint.starts_with("ts://") {
            Some(Self::Tailnet {
                host: host.to_string(),
                port,
            })
        } else {
            None
        }
    }
}

/// Whether a machine's server answers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Status {
    Connecting,
    Connected,
    Unreachable,
}

impl Status {
    fn as_str(self) -> &'static str {
        match self {
            Self::Connecting => "connecting",
            Self::Connected => "connected",
            Self::Unreachable => "unreachable",
        }
    }
}

/// What the hub knows of one machine.
#[derive(Debug, Clone, PartialEq)]
struct Seen {
    status: Status,
    /// When it was last known to answer (Unix ms): when it connected, and
    /// when its connection was found gone.
    last_seen: Option<u64>,
    os: Option<String>,
    /// Whether the current connection has listed sessions, even an empty list.
    sessions_known: bool,
    /// Its sessions as it last listed them, those closed with undo left out.
    sessions: Vec<SessionInfo>,
    /// What its server says of each one for the Command center, by its id.
    center: HashMap<String, center::Listed>,
}

impl Seen {
    fn new() -> Self {
        Self {
            status: Status::Connecting,
            last_seen: None,
            os: None,
            sessions_known: false,
            sessions: Vec::new(),
            center: HashMap::new(),
        }
    }

    fn connected(&mut self, now: u64, os: Option<String>) {
        self.status = Status::Connected;
        self.last_seen = Some(now);
        if os.is_some() {
            self.os = os;
        }
    }

    fn listed(&mut self, sessions: Vec<SessionInfo>) {
        self.sessions_known = true;
        self.sessions = sessions.into_iter().filter(|s| !s.closed).collect();
    }

    /// Whether it says what `other` does, but for when each session last did
    /// something.
    fn same_but_since(&self, other: &Self) -> bool {
        let same = |(one, other): (&SessionInfo, &SessionInfo)| {
            let since = other.since;
            SessionInfo {
                since,
                ..one.clone()
            } == *other
        };
        self.sessions_known == other.sessions_known
            && self.center == other.center
            && self.sessions.len() == other.sessions.len()
            && self.sessions.iter().zip(&other.sessions).all(same)
    }

    /// Its connection is gone, or reaching it failed: what it said last
    /// stays, as last known.
    fn lost(&mut self, now: u64) {
        if self.status == Status::Connected {
            self.last_seen = Some(now);
        }
        self.status = Status::Unreachable;
        self.sessions_known = false;
    }

    /// Whether `command` chooses the model `session` goes on with once its
    /// work ends: it is answered then, however long that takes.
    fn waits_for(&self, session: &str, command: &Value) -> bool {
        let next = self
            .center
            .get(session)
            .and_then(center::Listed::next_model);
        let chosen = command["provider"]
            .as_str()
            .zip(command["modelId"].as_str());
        command["type"] == "set_model"
            && next
                .zip(chosen)
                .is_some_and(|(next, (provider, id))| next == format!("{provider}/{id}"))
    }

    /// The phone's entry for it (`/api/events`).
    fn to_json(&self, id: &str, name: &str, host: bool) -> Value {
        let reached = self.status == Status::Connected;
        let sessions: Vec<Value> = self
            .sessions
            .iter()
            .map(|session| {
                let activity = session.activity.unwrap_or(Activity::Idle);
                let state = match activity {
                    // Out of reach, nobody can say it still runs.
                    Activity::Working if !reached => Activity::Idle,
                    state => state,
                };
                let mut entry = json!({
                    "id": session.id,
                    "title": session.title,
                    "cwd": session.cwd,
                    "state": state.as_str(),
                    "since": session.since,
                    "error": session.error,
                    "restored": session.restored,
                });
                if session.interrupted {
                    entry["interrupted"] = json!(true);
                }
                if session.hibernated {
                    entry["hibernated"] = json!(true);
                }
                if let Some(agent) = session.agent {
                    entry["agent"] = json!(agent.as_str());
                }
                if self.sessions_known
                    && let Some(question) = &session.question
                {
                    entry["question"] = center::for_phone(question);
                }
                if self.sessions_known
                    && let Some(listed) = self.center.get(&session.id)
                {
                    listed.add_to(&mut entry, activity);
                }
                entry
            })
            .collect();
        json!({
            "id": id,
            "name": name,
            "os": self.os,
            "host": host,
            "status": self.status.as_str(),
            "lastSeen": self.last_seen,
            "sessionsKnown": self.sessions_known,
            "sessions": sessions,
        })
    }
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| since.as_millis() as u64)
}

/// Who waits for the answer to a message, by its id.
type Pending = Arc<Mutex<HashMap<String, mpsc::Sender<Value>>>>;

/// Why the hub could not do what the phone asked.
#[derive(Debug, PartialEq, Eq)]
pub enum Failure {
    /// No such machine in the list, or one the hub doesn't reach.
    Unknown(String),
    /// The machine doesn't answer.
    Unreachable(String),
    /// The machine's server refused, and said why.
    Refused(String),
    /// The connection does not advertise the API it needs (private bots, themes, agents).
    Unsupported(String),
}

struct Peer {
    relay: Connection,
    bot_definitions: bool,
    bot_assignments: bool,
    bot_assignment_replies: bool,
    bot_assignment_runs: bool,
    bot_activations: bool,
    bot_delete: bool,
    theme: bool,
    agents: bool,
    answers_listed: bool,
}

/// One machine the hub keeps connected.
struct Link {
    id: String,
    name: Mutex<String>,
    target: Target,
    seen: Mutex<Seen>,
    /// While connected; dropping it closes the connection.
    connection: Mutex<Option<Peer>>,
    pending: Pending,
    /// Dropped to stop it: wakes its retry wait.
    wake: Mutex<Option<mpsc::Sender<()>>>,
    stopped: AtomicBool,
    /// Its server is this one.
    itself: AtomicBool,
}

impl Link {
    fn stop(&self) {
        self.stopped.store(true, Ordering::SeqCst);
        self.wake.lock().unwrap().take();
        self.connection.lock().unwrap().take();
    }

    /// Send `message`, which carries `id`, and wait for the message
    /// answering it.
    fn ask(&self, id: &str, message: &Value) -> Result<Value, Failure> {
        self.ask_within(id, message, ANSWER_DEADLINE)
    }

    /// The theme its machine's app wears; `None` without the app.
    fn theme(&self, id: &str) -> Result<Option<Value>, Failure> {
        let reply = self.ask_within(id, &wire::theme(id), THEME_DEADLINE)?;
        let mut theme = wire::parse_theme(&reply).ok_or_else(|| refusal(&reply))?;
        // A scene this server doesn't ship never runs: the colors stay.
        if let Some(Value::Object(theme)) = &mut theme
            && let Some(name) = theme.get("scene").and_then(|scene| scene["name"].as_str())
            && crate::scene::shipped(name).is_none()
        {
            theme.remove("scene");
        }
        Ok(theme)
    }

    fn ask_within(&self, id: &str, message: &Value, deadline: Duration) -> Result<Value, Failure> {
        let name = self.name.lock().unwrap().clone();
        let (answer, answered) = mpsc::channel();
        self.pending.lock().unwrap().insert(id.to_string(), answer);
        let sent = match self.connection.lock().unwrap().as_ref() {
            Some(peer) => {
                // Check the capabilities of the very connection used to send.
                if matches!(
                    message["type"].as_str(),
                    Some("bot_assignment_reply_append" | "bot_assignment_reply_list")
                ) && !peer.bot_assignment_replies
                {
                    self.pending.lock().unwrap().remove(id);
                    return Err(Failure::Unsupported(
                        "private bot replies are not available on this connection".into(),
                    ));
                }
                if matches!(
                    message["type"].as_str(),
                    Some("bot_assignment_start" | "bot_assignment_status")
                ) && !peer.bot_assignment_runs
                {
                    self.pending.lock().unwrap().remove(id);
                    return Err(Failure::Unsupported(
                        "private bot runs are not available on this connection".into(),
                    ));
                }
                if matches!(
                    message["type"].as_str(),
                    Some("bot_activation_daily_get" | "bot_activation_daily_set")
                ) && !peer.bot_activations
                {
                    self.pending.lock().unwrap().remove(id);
                    return Err(Failure::Unsupported(
                        "private bot activations are not available on this connection".into(),
                    ));
                }
                if message["type"] == "bot_delete" && !peer.bot_delete {
                    self.pending.lock().unwrap().remove(id);
                    return Err(Failure::Unsupported(
                        "private bot deletion is not available on this connection".into(),
                    ));
                }
                if message["type"] == "theme" && !peer.theme {
                    self.pending.lock().unwrap().remove(id);
                    return Err(Failure::Unsupported(
                        "the machine's server is too old to say its theme".into(),
                    ));
                }
                // One too old would open Gentle Shell instead.
                if (message["type"] == "agents" || message["agent"].is_string()) && !peer.agents {
                    self.pending.lock().unwrap().remove(id);
                    return Err(Failure::Unsupported(
                        "that machine's server is too old to run other agents; update it".into(),
                    ));
                }
                let allowed = match message["type"].as_str() {
                    Some("bot_list" | "bot_create") => peer.bot_definitions,
                    Some("bot_assignment_list" | "bot_assignment_submit") => peer.bot_assignments,
                    _ => true,
                };
                if !allowed {
                    self.pending.lock().unwrap().remove(id);
                    return Err(Failure::Unsupported(
                        "private bots are not available on this connection".into(),
                    ));
                }
                peer.relay.send(message).is_ok()
            }
            None => false,
        };
        let reply = if sent {
            answered.recv_timeout(deadline).ok()
        } else {
            None
        };
        self.pending.lock().unwrap().remove(id);
        reply.ok_or_else(|| Failure::Unreachable(format!("{name} is not reachable")))
    }
}

/// The host's machines, kept connected.
pub struct Hub {
    paths: Paths,
    /// This run of the server (`hello`'s `instance`).
    instance: String,
    /// This machine's name, read once, when first asked for.
    name: OnceLock<String>,
    links: Mutex<Vec<Arc<Link>>>,
    /// Told when what `machines` says may have changed.
    watchers: Mutex<Vec<mpsc::SyncSender<()>>>,
    /// The phone's attachments, so a command reuses one already open.
    viewers: Mutex<Vec<Weak<Viewer>>>,
    /// What the sessions, their subagents and the user told each other.
    post: Mutex<letters::Post>,
    counter: AtomicU64,
}

impl Hub {
    /// Start keeping this machine and those of `machines` connected.
    pub fn start(paths: Paths, instance: String, machines: &[Value]) -> Arc<Self> {
        let hub = Arc::new(Self {
            paths,
            instance,
            name: OnceLock::new(),
            links: Mutex::default(),
            watchers: Mutex::default(),
            viewers: Mutex::default(),
            post: Mutex::default(),
            counter: AtomicU64::new(0),
        });
        hub.spawn(THIS.into(), String::new(), Target::This);
        hub.set_machines(machines);
        hub
    }

    /// The server's state folder.
    pub fn state(&self) -> &Path {
        &self.paths.dir
    }

    /// Follow `machines`, the host's list now: a machine no longer in it is
    /// let go, a new one is connected.
    pub fn set_machines(self: &Arc<Self>, machines: &[Value]) {
        let wanted = wanted(machines);
        let mut new = Vec::new();
        {
            let mut links = self.links.lock().unwrap();
            links.retain(|link| {
                let kept = link.target == Target::This
                    || wanted
                        .iter()
                        .any(|(id, _, target)| *id == link.id && *target == link.target);
                if !kept {
                    link.stop();
                }
                kept
            });
            for (id, name, target) in wanted {
                match links.iter().find(|link| link.id == id) {
                    Some(link) => *link.name.lock().unwrap() = name,
                    None => new.push((id, name, target)),
                }
            }
        }
        for (id, name, target) in new {
            self.spawn(id, name, target);
        }
        self.changed();
    }

    /// Let go of every machine.
    pub fn stop(&self) {
        for link in self.links.lock().unwrap().drain(..) {
            link.stop();
        }
        self.watchers.lock().unwrap().clear();
    }

    /// Every machine, as `/api/events`' `machines` says them.
    pub fn machines(&self) -> Value {
        // Out of the lock: it may run `tailscale status` and `hostname`.
        let this_name = self.name.get_or_init(host_name);
        let links = self.links.lock().unwrap();
        let mut list: Vec<Value> = links
            .iter()
            .filter(|link| !link.itself.load(Ordering::SeqCst))
            .map(|link| {
                let this = link.target == Target::This;
                let name = if this {
                    this_name.clone()
                } else {
                    link.name.lock().unwrap().clone()
                };
                link.seen.lock().unwrap().to_json(&link.id, &name, this)
            })
            .collect();
        center::arrange(&mut list);
        Value::Array(list)
    }

    /// A receiver told when the machines may have changed; changes come
    /// together while it isn't read.
    pub fn watch(&self) -> mpsc::Receiver<()> {
        let (sender, receiver) = mpsc::sync_channel(1);
        self.watchers.lock().unwrap().push(sender);
        receiver
    }

    /// How many messages were told until now ([`Self::told_since`]).
    pub fn told(&self) -> u64 {
        self.post.lock().unwrap().count()
    }

    /// The messages told since [`Self::told`] was `since`, and how many it is
    /// now.
    pub fn told_since(&self, since: u64) -> (u64, Vec<Value>) {
        let post = self.post.lock().unwrap();
        (post.count(), post.since(since))
    }

    /// Take the messages a `sessions` of `machine` carries.
    fn take_letters(&self, machine: &str, message: &Value) {
        let sessions = message["sessions"].as_array().into_iter().flatten();
        let mut telling = sessions
            .filter(|entry| entry["messages"].is_array() && entry["closed"] != true)
            .peekable();
        if telling.peek().is_none() {
            return;
        }
        let links = self.links.lock().unwrap().clone();
        let find = |id: &str| {
            links.iter().find_map(|link| {
                let seen = link.seen.lock().unwrap();
                let mut sessions = seen.sessions.iter();
                let found = sessions.find(|session| {
                    let file = session.session_file.as_deref();
                    file.is_some_and(|file| letters::is_of(file, id))
                })?;
                Some((link.id.clone(), found.id.clone()))
            })
        };
        let mut post = self.post.lock().unwrap();
        for entry in telling {
            let session = entry["id"].as_str().unwrap_or_default();
            post.take(machine, session, &entry["messages"], find);
        }
    }

    fn changed(&self) {
        self.watchers.lock().unwrap().retain(|watcher| {
            !matches!(
                watcher.try_send(()),
                Err(mpsc::TrySendError::Disconnected(_))
            )
        });
    }

    fn next(&self, what: &str) -> String {
        format!(
            "web-{what}-{}",
            self.counter.fetch_add(1, Ordering::Relaxed) + 1
        )
    }

    fn link(&self, machine: &str) -> Result<Arc<Link>, Failure> {
        self.links
            .lock()
            .unwrap()
            .iter()
            .find(|link| link.id == machine && !link.itself.load(Ordering::SeqCst))
            .cloned()
            .ok_or_else(|| Failure::Unknown(format!("there is no machine {machine:?}")))
    }

    /// Create `spec` on `machine`, and answer the definition the machine now
    /// holds. Only a connection that advertised the private bot API takes it.
    pub fn bot_create(&self, machine: &str, spec: &wire::BotSpec) -> Result<Value, Failure> {
        let id = self.next("bot-create");
        let reply = self.ask_bot(machine, &id, &wire::bot_create(&id, spec))?;
        let Some(Ok(wire::BotReply::Created(bot))) = wire::parse_bot_reply(&reply, &id) else {
            return Err(bad_bot_reply());
        };
        Ok(json!({
            "machine": machine,
            "bot": {
                "id": bot.id, "name": bot.spec.name,
                "cwd": bot.spec.cwd, "instructions": bot.spec.instructions,
            },
        }))
    }

    /// The owner's phone sees each bot's folder and instructions, as validated
    /// from the relay's list; non-owners never reach this.
    pub fn bots(&self, machine: &str) -> Result<Value, Failure> {
        let id = self.next("bots");
        let reply = self.ask_bot(machine, &id, &wire::bot_list(&id))?;
        let Some(Ok(wire::BotReply::List(bots))) = wire::parse_bot_reply(&reply, &id) else {
            return Err(bad_bot_reply());
        };
        let bots: Vec<_> = bots
            .into_iter()
            .map(|bot| {
                json!({
                    "id": bot.id, "name": bot.spec.name,
                    "cwd": bot.spec.cwd, "instructions": bot.spec.instructions,
                })
            })
            .collect();
        Ok(json!({"machine": machine, "bots": bots}))
    }

    pub fn bot_history(&self, machine: &str, bot: &str) -> Result<Value, Failure> {
        let id = self.next("bot-history");
        let reply = self.ask_bot(
            machine,
            &id,
            &json!({"type": "bot_assignment_list", "id": id, "botId": bot}),
        )?;
        if reply["type"] != "bot_assignments" || reply["botId"] != bot {
            return Err(bad_bot_reply());
        }
        let records = reply["assignments"]
            .as_array()
            .filter(|records| records.len() <= wire::BOT_ASSIGNMENT_LIMIT)
            .ok_or_else(bad_bot_reply)?;
        let records = records
            .iter()
            .map(|record| serde_json::from_value::<wire::BotAssignment>(record.clone()))
            .collect::<Result<Vec<_>, _>>()
            .map_err(|_| bad_bot_reply())?;
        let (mut ids, mut submissions) = (HashSet::new(), HashSet::new());
        if !records.iter().all(|record| {
            record.valid_for(bot)
                && ids.insert(&record.id)
                && submissions.insert(&record.submission_id)
        }) {
            return Err(bad_bot_reply());
        }
        let mut history = json!({"machine": machine, "botId": bot, "assignments": records});
        // Older servers send no summaries; a malformed one is left out, not the list.
        if let Some(runs) = reply["runs"].as_object() {
            let runs: serde_json::Map<_, _> = records
                .iter()
                .filter_map(|record| {
                    let run = run_summary(runs.get(&record.id)?)?;
                    Some((record.id.clone(), Value::Object(run)))
                })
                .collect();
            history["runs"] = runs.into();
        }
        Ok(history)
    }

    pub fn submit_bot_assignment(
        &self,
        machine: &str,
        bot: &str,
        submission: &str,
        text: &str,
    ) -> Result<Value, Failure> {
        let id = self.next("bot-submit");
        let reply = self.ask_bot(
            machine,
            &id,
            &json!({
                "type": "bot_assignment_submit", "id": id, "botId": bot,
                "submissionId": submission, "text": text,
            }),
        )?;
        if reply["type"] != "bot_assignment_submitted" {
            return Err(bad_bot_reply());
        }
        let assignment: wire::BotAssignment =
            serde_json::from_value(reply["assignment"].clone()).map_err(|_| bad_bot_reply())?;
        if !assignment.valid_for(bot) || assignment.submission_id != submission {
            return Err(bad_bot_reply());
        }
        Ok(json!({"machine": machine, "assignment": assignment}))
    }

    pub fn bot_assignment_replies(
        &self,
        machine: &str,
        bot: &str,
        assignment: &str,
    ) -> Result<Value, Failure> {
        let id = self.next("bot-replies");
        let answer = self.ask_bot(
            machine,
            &id,
            &json!({"type": "bot_assignment_reply_list", "id": id, "botId": bot, "assignmentId": assignment}),
        )?;
        if answer["type"] != "bot_assignment_replies"
            || answer["botId"] != bot
            || answer["assignmentId"] != assignment
        {
            return Err(bad_bot_reply());
        }
        let records = answer["replies"]
            .as_array()
            .filter(|records| records.len() <= wire::BOT_ASSIGNMENT_REPLY_LIMIT)
            .ok_or_else(bad_bot_reply)?;
        let mut ids = HashSet::new();
        let replies = records
            .iter()
            .map(|record| {
                let reply: wire::BotAssignmentReply =
                    parse_bot_assignment_reply(record, bot, assignment)?;
                if !ids.insert(reply.reply_id.clone()) {
                    return Err(bad_bot_reply());
                }
                Ok(reply)
            })
            .collect::<Result<Vec<_>, _>>()?;
        Ok(
            json!({"machine": machine, "botId": bot, "assignmentId": assignment, "replies": replies}),
        )
    }

    pub fn append_bot_assignment_reply(
        &self,
        machine: &str,
        bot: &str,
        assignment: &str,
        reply_id: &str,
        text: &str,
    ) -> Result<Value, Failure> {
        let id = self.next("bot-reply");
        let answer = self.ask_bot(
            machine,
            &id,
            &json!({"type": "bot_assignment_reply_append", "id": id, "botId": bot,
                "assignmentId": assignment, "replyId": reply_id, "text": text}),
        )?;
        if answer["type"] != "bot_assignment_reply_appended" {
            return Err(bad_bot_reply());
        }
        let reply = parse_bot_assignment_reply(&answer["reply"], bot, assignment)?;
        if reply.reply_id != reply_id {
            return Err(bad_bot_reply());
        }
        Ok(json!({"machine": machine, "reply": reply}))
    }

    pub fn bot_assignment_run(
        &self,
        machine: &str,
        bot: &str,
        assignment: &str,
        start: bool,
    ) -> Result<Value, Failure> {
        let kind = if start {
            "bot_assignment_start"
        } else {
            "bot_assignment_status"
        };
        let id = self.next("bot-run");
        let reply = self.ask_bot(
            machine,
            &id,
            &json!({"type": kind, "id": id, "botId": bot, "assignmentId": assignment}),
        )?;
        let invalid = || Failure::Unreachable("unexpected private bot run reply".into());
        let mut run = run_summary(&reply).ok_or_else(invalid)?;
        if reply["type"] != "bot_assignment_run"
            || reply["botId"] != bot
            || reply["assignmentId"] != assignment
        {
            return Err(invalid());
        }
        run.insert("machine".into(), json!(machine));
        run.insert("botId".into(), json!(bot));
        run.insert("assignmentId".into(), json!(assignment));
        Ok(Value::Object(run))
    }

    /// Delete the bot on `machine`; its conversations stay.
    pub fn bot_delete(&self, machine: &str, bot: &str) -> Result<Value, Failure> {
        let id = self.next("bot-delete");
        let reply = self.ask_bot(
            machine,
            &id,
            &json!({"type": "bot_delete", "id": id, "botId": bot}),
        )?;
        if reply != wire::bot_deleted(&id, bot) {
            return Err(bad_bot_reply());
        }
        Ok(json!({"machine": machine, "botId": bot, "deleted": true}))
    }

    /// Read the bot's daily rule (with the machine's clock, when its server
    /// tells it), or replace it with `set` (`null` turns it off).
    pub fn bot_daily(
        &self,
        machine: &str,
        bot: &str,
        set: Option<&Value>,
    ) -> Result<Value, Failure> {
        let id = self.next("bot-daily");
        let request = match set {
            Some(daily) => {
                json!({"type": "bot_activation_daily_set", "id": id, "botId": bot, "daily": daily})
            }
            None => json!({"type": "bot_activation_daily_get", "id": id, "botId": bot}),
        };
        let reply = self.ask_bot(machine, &id, &request)?;
        let daily = &reply["daily"];
        if reply["type"] != "bot_activation_daily"
            || reply["botId"] != bot
            || !(daily.is_null() || wire::BotDailyActivation::parse(daily).is_ok())
        {
            return Err(bad_bot_reply());
        }
        let mut answer = json!({"machine": machine, "botId": bot, "daily": daily});
        // A newer server's read names its clock; an older one's doesn't.
        if let Some(clock) = wire::MachineClock::parse(&reply["clock"]) {
            answer["clock"] = json!(clock);
        }
        Ok(answer)
    }

    fn ask_bot(&self, machine: &str, id: &str, message: &Value) -> Result<Value, Failure> {
        let reply = self.link(machine)?.ask(id, message)?;
        if reply["type"] == "error" && reply["message"].is_string() {
            return Err(refusal(&reply));
        }
        Ok(reply)
    }

    /// The agents `machine` has besides Gentle Shell.
    pub fn agents(&self, machine: &str) -> Result<Vec<Agent>, Failure> {
        let link = self.link(machine)?;
        let id = self.next("agents");
        let reply = link.ask(&id, &wire::agents(&id))?;
        wire::parse_agents(&reply).ok_or_else(|| refusal(&reply))
    }

    /// Start a session in `cwd` on `machine`, on `agent` when it isn't
    /// Gentle Shell: its id.
    pub fn open(&self, machine: &str, cwd: &str, agent: Option<Agent>) -> Result<String, Failure> {
        let link = self.link(machine)?;
        let id = self.next("open");
        let mut message = wire::open(&id, cwd);
        if let Some(agent) = agent {
            message = wire::with_agent(message, agent);
        }
        let reply = link.ask(&id, &message)?;
        match reply["type"].as_str() {
            Some("opened") => Ok(reply["session"].as_str().unwrap_or_default().to_string()),
            _ => Err(refusal(&reply)),
        }
    }

    /// `machine`'s folder `path` (empty: the home), as its server's `folder`.
    pub fn browse(&self, machine: &str, path: &str) -> Result<Value, Failure> {
        let link = self.link(machine)?;
        let id = self.next("browse");
        let reply = link.ask(&id, &wire::browse(&id, path))?;
        match reply["type"].as_str() {
            Some("folder") => Ok(reply),
            _ => Err(refusal(&reply)),
        }
    }

    /// The theme `machine`'s app wears now; `None` without the app.
    pub fn theme(&self, machine: &str) -> Result<Option<Value>, Failure> {
        self.link(machine)?.theme(&self.next("theme"))
    }

    /// The theme of each connected machine but this one that has the app,
    /// as `{id,name,theme}`: all asked at once, and one that fails, is too
    /// old to say or has no app is left out.
    pub fn themes(&self) -> Vec<Value> {
        let links: Vec<Arc<Link>> = self
            .links
            .lock()
            .unwrap()
            .iter()
            .filter(|link| link.target != Target::This && !link.itself.load(Ordering::SeqCst))
            .cloned()
            .collect();
        std::thread::scope(|scope| {
            let asked: Vec<_> = links
                .iter()
                .filter_map(|link| {
                    std::thread::Builder::new()
                        .name("hub-theme".into())
                        .spawn_scoped(scope, move || {
                            let theme = link.theme(&self.next("theme")).ok()??;
                            let name = link.name.lock().unwrap().clone();
                            Some(json!({"id": link.id, "name": name, "theme": theme}))
                        })
                        .ok()
                })
                .collect();
            asked
                .into_iter()
                .filter_map(|asked| asked.join().ok()?)
                .collect()
        })
    }

    /// Attach to `session` on `machine` as one more client: its snapshot,
    /// then its records, until the returned viewer is dropped.
    pub fn view(&self, machine: &str, session: &str) -> Result<Watching, Failure> {
        let link = self.link(machine)?;
        let name = link.name.lock().unwrap().clone();
        let (connection, hello) = self
            .reach(&link.target)
            .map_err(|error| Failure::Unreachable(format!("{error:#}")))?;
        let pending = Pending::default();
        let (records, received) = mpsc::sync_channel(VIEW_BACKLOG);
        let behind = Arc::new(AtomicBool::new(false));
        {
            let incoming = connection.incoming();
            let (pending, session) = (pending.clone(), session.to_string());
            let behind = behind.clone();
            std::thread::Builder::new()
                .name("web-viewer".into())
                .spawn(move || dispatch(&incoming, &pending, &session, records, &behind))
                .map_err(|error| Failure::Unreachable(error.to_string()))?;
        }
        connection
            .send(&wire::attach(session))
            .map_err(|error| Failure::Unreachable(format!("{error:#}")))?;
        let snapshot = match received.recv_timeout(ANSWER_DEADLINE) {
            Ok(message) if message["type"] == "snapshot" => message,
            Ok(message) => return Err(refusal(&message)),
            Err(_) => {
                return Err(Failure::Unreachable(format!(
                    "{name} did not send the session"
                )));
            }
        };
        let viewer = Arc::new(Viewer {
            machine: machine.to_string(),
            session: session.to_string(),
            connection,
            restarts_if_idle: wire::supports_restart_if_idle(&hello),
            pending,
            counter: AtomicU64::new(0),
        });
        let mut viewers = self.viewers.lock().unwrap();
        viewers.retain(|viewer| viewer.strong_count() > 0);
        viewers.push(Arc::downgrade(&viewer));
        Ok(Watching {
            viewer,
            snapshot,
            records: received,
            behind,
        })
    }

    /// An attachment to `session` on `machine` already open, or a new one
    /// for as long as it is held.
    fn viewer(&self, machine: &str, session: &str) -> Result<Arc<Viewer>, Failure> {
        let open = self
            .viewers
            .lock()
            .unwrap()
            .iter()
            .filter_map(Weak::upgrade)
            .find(|viewer| viewer.machine == machine && viewer.session == session);
        match open {
            Some(viewer) => Ok(viewer),
            None => Ok(self.view(machine, session)?.viewer),
        }
    }

    /// Send `command` to `session`'s agent on `machine`: its response, or
    /// the relay's refusal as a failed response. A `set_model` that has to wait
    /// for the session's work says so (`data.waits`) once the deadline passes;
    /// what comes of it reaches the phone with the session's records.
    pub fn command(&self, machine: &str, session: &str, command: Value) -> Result<Value, Failure> {
        let kind = command["type"].clone();
        let viewer = self.viewer(machine, session)?;
        let id = format!("web-{}", viewer.counter.fetch_add(1, Ordering::Relaxed) + 1);
        let deadline = if kind == "save_file" {
            FILE_DEADLINE
        } else {
            ANSWER_DEADLINE
        };
        let request = wire::request(session, &id, command.clone());
        let reply = match viewer.ask_within(&id, &request, deadline)? {
            None if self.waits_for(machine, session, &command) => {
                return Ok(json!({"type": "response", "command": kind, "success": true,
                    "data": {"waits": true}}));
            }
            reply => reply.ok_or_else(unanswered)?,
        };
        match reply["type"].as_str() {
            Some("response") => Ok(reply["record"].clone()),
            _ => Ok(
                json!({"type": "response", "command": kind, "success": false,
                "error": reply["message"].as_str().unwrap_or("refused")}),
            ),
        }
    }

    /// Whether `machine` lists `session` as waiting to do `command`.
    fn waits_for(&self, machine: &str, session: &str, command: &Value) -> bool {
        self.link(machine)
            .is_ok_and(|link| link.seen.lock().unwrap().waits_for(session, command))
    }

    /// What the Command center shows of `session` on `machine` beyond the
    /// list: what it was asked, did and said, its model and context, its to-do,
    /// its subagents, what was said about its question and the question whole
    /// when the list has no room for it, or what its `subagent` is about.
    /// Asked of that machine's server without attaching, so nothing wakes; an
    /// older one refuses, or leaves out what it doesn't tell.
    pub fn session_details(
        &self,
        machine: &str,
        session: &str,
        subagent: Option<&str>,
    ) -> Result<Value, Failure> {
        let id = self.next("details");
        let command = json!({"type": "get_session_details", "subagent": subagent});
        let reply = self
            .link(machine)?
            .ask(&id, &wire::request(session, &id, command))?;
        match reply["type"].as_str() {
            Some("response") => {
                let mut details = details::checked(&reply["record"]["data"]);
                if let Some(dialog) = details.get_mut("dialog") {
                    center::dialog_for_phone(dialog);
                }
                Ok(details)
            }
            _ => Err(refusal(&reply)),
        }
    }

    /// Ask Gentle Shell's extension in `session` on `machine` one Desktop
    /// request, `method` with `params`: its answer (`ok`, `data`, `error`).
    /// The relay sends it as the session's `/gentle:desktop` prompt and the
    /// widget record that answers it reaches only this attachment. A switch of
    /// conversation is refused while the session is busy ([`Self::idle`]).
    pub fn desktop(
        &self,
        machine: &str,
        session: &str,
        method: &str,
        params: Value,
    ) -> Result<Value, Failure> {
        if method == "switch_session" {
            self.idle(machine, session)?;
        }
        let viewer = self.viewer(machine, session)?;
        let n = viewer.counter.fetch_add(1, Ordering::Relaxed) + 1;
        let (id, request) = (format!("web-{n}"), format!("web-desktop-{n}"));
        let payload = json!({
            "schema": pi_rpc::desktop_rpc::SCHEMA,
            "requestId": request,
            "method": method,
            "params": params,
        });
        let (answer, answered) = mpsc::channel();
        let waiting = desktop_key(&request);
        viewer
            .pending
            .lock()
            .unwrap()
            .insert(waiting.clone(), answer);
        let accepted = viewer.ask(&id, &wire::desktop(session, &id, &payload.to_string()));
        let reply = match accepted {
            Ok(reply) if reply["type"] == "response" && reply["record"]["success"] != false => {
                answered.recv_timeout(ANSWER_DEADLINE).map_err(|_| {
                    Failure::Unreachable("the session did not answer the request".into())
                })
            }
            Ok(reply) if reply["type"] == "response" => Err(Failure::Refused(
                reply["record"]["error"]
                    .as_str()
                    .unwrap_or("the session refused the request")
                    .to_string(),
            )),
            Ok(reply) => Err(refusal(&reply)),
            Err(failure) => Err(failure),
        };
        viewer.pending.lock().unwrap().remove(&waiting);
        reply
    }

    /// The id of the yes/no question `session` on `machine` waits on, if
    /// any: read from a snapshot of its own.
    pub fn confirm_question(&self, machine: &str, session: &str) -> Option<String> {
        let watching = self.view(machine, session).ok()?;
        watching.snapshot["questions"]
            .as_array()?
            .iter()
            .find(|question| question["method"] == "confirm")?["id"]
            .as_str()
            .map(str::to_string)
    }

    /// Approve or deny the yes/no question `id` of `session` on `machine`,
    /// while it is the one the session waits on: what a notification's
    /// Approve and Deny do, never a later question the owner hasn't seen.
    pub fn approve(
        &self,
        machine: &str,
        session: &str,
        id: &str,
        confirmed: bool,
    ) -> Result<(), Failure> {
        if self.confirm_question(machine, session).as_deref() != Some(id) {
            return Err(Failure::Refused(
                "that question was answered or replaced; open the session".into(),
            ));
        }
        self.answer(machine, session, id, &json!({"confirmed": confirmed}))
    }

    /// Close `session` on `machine`: its agent stops, whoever else follows
    /// it (a close with undo would only let go of this client while a tab
    /// on a computer follows it).
    pub fn close(&self, machine: &str, session: &str) -> Result<(), Failure> {
        let link = self.link(machine)?;
        let sent = link
            .connection
            .lock()
            .unwrap()
            .as_ref()
            .is_some_and(|peer| peer.relay.send(&wire::close(session)).is_ok());
        if sent {
            return Ok(());
        }
        let name = link.name.lock().unwrap().clone();
        Err(Failure::Unreachable(format!("{name} is not reachable")))
    }

    /// `session` as `machine` last listed it, when it neither works nor waits
    /// for an answer: what would take its agent's conversation away is refused
    /// otherwise.
    fn idle(&self, machine: &str, session: &str) -> Result<SessionInfo, Failure> {
        let link = self.link(machine)?;
        let seen = link.seen.lock().unwrap();
        let listed = seen
            .sessions
            .iter()
            .find(|listed| listed.id == session)
            .ok_or_else(|| Failure::Refused("there is no such session".into()))?;
        match listed.activity {
            Some(Activity::Working | Activity::Waiting) => Err(busy()),
            _ => Ok(listed.clone()),
        }
    }

    /// Start idle `session`'s agent on `machine` again, in its folder and with
    /// the conversation it has now; its server keeps how it was launched,
    /// which the phone never says. That server decides: it refuses when the
    /// session works or waits by then, or no longer has that folder and
    /// conversation. One too old to know the condition is never asked. Its
    /// viewers are told `detached` once the new agent runs or failed to start.
    pub fn restart(&self, machine: &str, session: &str) -> Result<(), Failure> {
        let listed = self.idle(machine, session)?;
        // An attachment of its own: its snapshot names the conversation, and
        // its `detached` says when the new agent could not start.
        let watching = self.view(machine, session)?;
        if !watching.viewer.restarts_if_idle {
            return Err(Failure::Unsupported(
                "that machine's server is too old to restart a session only while it is idle; update it"
                    .into(),
            ));
        }
        let state = &watching.snapshot["state"];
        // Without them it would start another conversation, or elsewhere.
        let (Some(cwd), Some(file)) = (listed.cwd.as_deref(), state["sessionFile"].as_str()) else {
            return Err(Failure::Refused(
                "its machine did not say its folder and conversation, so it was not restarted"
                    .into(),
            ));
        };
        // A refusal carries the restart's id; a success has no answer of its
        // own, and a `detached` can be another client's close or restart. The
        // server takes a client's messages in order, so once it answers the
        // `browse` sent next, a restart it did not refuse is done.
        let viewer = &watching.viewer;
        let id = self.next("restart");
        let mut message = wire::restart_if_idle(session, cwd, file);
        message["id"] = json!(id);
        let (answer, refused) = mpsc::channel();
        viewer.pending.lock().unwrap().insert(id, answer);
        viewer
            .connection
            .send(&message)
            .map_err(|_| Failure::Unreachable("the machine did not answer".into()))?;
        let after = self.next("browse");
        let answered = viewer.ask(&after, &wire::browse(&after, ""));
        if let Ok(error) = refused.try_recv() {
            return Err(refusal(&error));
        }
        let failed = watching
            .records
            .try_iter()
            .find_map(|message| message["error"].as_str().map(str::to_string));
        if let Some(why) = failed {
            return Err(Failure::Refused(why));
        }
        // It may have restarted all the same, or failed to in a record missed.
        if answered.is_err() || watching.fell_behind() {
            return Err(Failure::Unreachable(
                "the machine did not confirm the restart; check the session before trying again"
                    .into(),
            ));
        }
        Ok(())
    }

    /// Answer `session`'s question `id` on `machine` with `answer`'s
    /// `value`, `confirmed` or `cancelled`. The one its list says goes over the
    /// link: attaching would wait for the whole conversation first. A server
    /// too old to take that is attached to.
    pub fn answer(
        &self,
        machine: &str,
        session: &str,
        id: &str,
        answer: &Value,
    ) -> Result<(), Failure> {
        let mut message = json!({"type": "answer", "session": session, "id": id});
        for field in ["value", "confirmed", "cancelled"] {
            if let Some(given) = answer.get(field) {
                message[field] = given.clone();
            }
        }
        let link = self.link(machine)?;
        let listed = link.seen.lock().unwrap().sessions.iter().any(|listed| {
            let question = listed.question.as_ref().filter(|_| listed.id == session);
            question.is_some_and(|question| question.id == id)
        });
        let takes = {
            let peer = link.connection.lock().unwrap();
            peer.as_ref().is_some_and(|peer| peer.answers_listed)
        };
        let reply = if listed && takes {
            link.ask(&answer_key(session, id), &message)?
        } else {
            self.viewer(machine, session)?.ask(id, &message)?
        };
        match reply["type"].as_str() {
            Some("resolved") => Ok(()),
            _ => Err(refusal(&reply)),
        }
    }

    /// Keep `target` connected on a thread of its own.
    fn spawn(self: &Arc<Self>, id: String, name: String, target: Target) {
        let (wake, woken) = mpsc::channel();
        let link = Arc::new(Link {
            id,
            name: Mutex::new(name),
            target,
            seen: Mutex::new(Seen::new()),
            connection: Mutex::default(),
            pending: Pending::default(),
            wake: Mutex::new(Some(wake)),
            stopped: AtomicBool::new(false),
            itself: AtomicBool::new(false),
        });
        self.links.lock().unwrap().push(link.clone());
        let hub = Arc::downgrade(self);
        let spawned = std::thread::Builder::new()
            .name("hub-link".into())
            .spawn(move || keep(&hub, &link, &woken));
        if let Err(error) = spawned {
            eprintln!("hub: could not follow a machine: {error}");
        }
    }

    /// Connect to `target`: the connection past `hello`, and the server's.
    fn reach(&self, target: &Target) -> Result<(Connection, Value)> {
        match target {
            Target::This => {
                let socket = local::connect(&self.paths)?;
                let connection =
                    Connection::plain(local::relay_stream(socket), "this machine".into())?;
                let hello = plain::greet(&connection, HELLO_DEADLINE)?
                    .ok_or_else(|| anyhow!("this machine's server did not answer"))?;
                Ok((connection, hello))
            }
            Target::Ssh { destination, port } => pi_rpc::remote::ssh::connect(destination, *port),
            Target::Tailnet { host, port } => pi_rpc::remote::tailnet::connect(host, *port),
        }
    }
}

/// The machines of the list the hub follows, by fingerprint: their id,
/// name and how to reach them; the first of two with one fingerprint.
fn wanted(machines: &[Value]) -> Vec<(String, String, Target)> {
    let mut wanted: Vec<(String, String, Target)> = Vec::new();
    for entry in machines {
        if entry["fingerprint"] == THIS_MACHINE {
            continue;
        }
        let (Some(target), Some(id)) = (Target::of(entry), entry["fingerprint"].as_str()) else {
            continue;
        };
        if wanted.iter().any(|(listed, _, _)| listed == id) {
            continue;
        }
        let name = entry["name"].as_str().unwrap_or(id).to_string();
        wanted.push((id.to_string(), name, target));
    }
    wanted
}

/// The fields of an assignment run a phone may see, when `run` is well formed:
/// its state, session and availability, and why it was not delivered or its
/// session can't come back; `activity` only when it names one.
fn run_summary(run: &Value) -> Option<serde_json::Map<String, Value>> {
    let session = match run.get("sessionId")? {
        Value::Null => None,
        Value::String(id) if wire::saved_id(id) => Some(id),
        _ => return None,
    };
    let available = run["sessionAvailable"].as_bool()?;
    let state = run["state"].as_str()?;
    let well_formed = match state {
        "queued" => session.is_none(),
        "notDelivered" => run["reason"].is_string(),
        "unconfirmed" | "delivered" => session.is_some(),
        _ => false,
    };
    if !well_formed || (available && session.is_none()) {
        return None;
    }
    let mut summary = serde_json::Map::new();
    summary.insert("state".into(), json!(state));
    summary.insert("sessionId".into(), json!(session));
    summary.insert("sessionAvailable".into(), json!(available));
    for field in ["reason", "unavailableReason"] {
        if let Some(reason) = run.get(field) {
            summary.insert(field.into(), json!(reason.as_str()?));
        }
    }
    if let Some(activity) = run["activity"].as_str().and_then(Activity::parse) {
        summary.insert("activity".into(), json!(activity.as_str()));
    }
    Some(summary)
}

fn parse_bot_assignment_reply(
    record: &Value,
    bot: &str,
    assignment: &str,
) -> Result<wire::BotAssignmentReply, Failure> {
    let reply: wire::BotAssignmentReply =
        serde_json::from_value(record.clone()).map_err(|_| bad_bot_reply())?;
    if !reply.valid_for(bot) || reply.assignment_id != assignment {
        return Err(bad_bot_reply());
    }
    Ok(reply)
}

fn bad_bot_reply() -> Failure {
    Failure::Unreachable("the machine did not confirm the private bot request".into())
}

/// `message` without the agent's stderr lines: a `detached` or attach-refusal
/// `error` may carry them for a client that runs programs, and the hub's
/// records never do.
fn without_stop_stderr(mut message: Value) -> Value {
    if matches!(message["type"].as_str(), Some("detached" | "error"))
        && let Some(fields) = message.as_object_mut()
    {
        fields.remove("stderr");
    }
    message
}

/// `message` without what the page doesn't read and is too much for a phone:
/// each step of an agent of `run_agent` comes with all that every one did, and
/// the page takes only their list, the second line.
fn for_the_page(mut message: Value) -> Value {
    if message["record"]["widgetKey"] == RUN_AGENTS_WIDGET
        && let Some(did) = message.pointer_mut("/record/widgetLines/0")
    {
        *did = json!("{}");
    }
    message
}

fn busy() -> Failure {
    Failure::Refused(
        "that session is working or waiting for an answer; try again once it finishes".into(),
    )
}

/// The refusal in `reply`, an `error`.
fn refusal(reply: &Value) -> Failure {
    Failure::Refused(
        reply["message"]
            .as_str()
            .or_else(|| reply["reason"].as_str())
            .unwrap_or("refused")
            .to_string(),
    )
}

/// Keep `link` connected until it is stopped or the hub is gone.
fn keep(hub: &Weak<Hub>, link: &Arc<Link>, woken: &mpsc::Receiver<()>) {
    let mut delay = FIRST_RETRY;
    loop {
        let Some(strong) = hub.upgrade() else {
            return;
        };
        if link.stopped.load(Ordering::SeqCst) {
            return;
        }
        let reached = strong.reach(&link.target);
        let instance = strong.instance.clone();
        drop(strong);
        match reached {
            Ok((connection, hello)) => {
                if link.target != Target::This && hello["instance"] == instance.as_str() {
                    // This server, listed by another of its addresses.
                    link.itself.store(true, Ordering::SeqCst);
                    if let Some(hub) = hub.upgrade() {
                        hub.changed();
                    }
                    return;
                }
                let incoming = connection.incoming();
                let _ = connection.send(&json!({"type": "list"}));
                let os = match link.target {
                    Target::This => Some(std::env::consts::OS.to_string()),
                    _ => plain::server_os(&hello).map(str::to_string),
                };
                *link.connection.lock().unwrap() = Some(Peer {
                    relay: connection,
                    bot_definitions: wire::supports_bot_definitions(&hello),
                    bot_assignments: wire::supports_bot_assignments(&hello),
                    bot_assignment_replies: hello["botAssignmentReplies"] == true,
                    bot_assignment_runs: wire::supports_bot_assignment_runs(&hello),
                    bot_activations: hello["botActivations"] == true,
                    bot_delete: wire::supports_bot_delete(&hello),
                    theme: wire::supports_theme(&hello),
                    agents: wire::supports_agents(&hello),
                    answers_listed: plain::answers_listed(&hello),
                });
                if link.stopped.load(Ordering::SeqCst) {
                    link.connection.lock().unwrap().take();
                    return;
                }
                link.seen.lock().unwrap().connected(now_ms(), os);
                notify(hub);
                let since = Instant::now();
                while let Ok(message) = incoming.recv_blocking() {
                    heard(hub, link, &message);
                }
                link.connection.lock().unwrap().take();
                link.pending.lock().unwrap().clear();
                if since.elapsed() >= LAST_RETRY {
                    // It held a while: try again soon.
                    delay = FIRST_RETRY;
                }
            }
            Err(error) => {
                let name = link.name.lock().unwrap().clone();
                eprintln!("hub: could not reach {}: {error:#}", name);
            }
        }
        link.seen.lock().unwrap().lost(now_ms());
        notify(hub);
        // Stopped: its sender is gone, which ends the wait at once.
        if !matches!(
            woken.recv_timeout(delay),
            Err(mpsc::RecvTimeoutError::Timeout)
        ) {
            return;
        }
        delay = (delay * 2).min(LAST_RETRY);
    }
}

fn notify(hub: &Weak<Hub>) {
    if let Some(hub) = hub.upgrade() {
        hub.changed();
    }
}

/// Take `message` from `link`'s server: its sessions, or an answer.
fn heard(hub: &Weak<Hub>, link: &Link, message: &Value) {
    if message["type"] == "sessions" {
        let mut seen = link.seen.lock().unwrap();
        let mut now = seen.clone();
        now.listed(wire::parse_sessions(message));
        now.center = center::listed(message);
        // A list that only brings a message isn't sent to the phones again.
        let sessions = message["sessions"].as_array().into_iter().flatten();
        let mut brings = sessions.filter(|entry| entry["messages"].is_array());
        if brings.next().is_none() || !now.same_but_since(&seen) {
            *seen = now;
        }
        drop(seen);
        if let Some(hub) = hub.upgrade() {
            hub.take_letters(&link.id, message);
            hub.changed();
        }
        return;
    }
    if let Some(id) = message["id"].as_str() {
        let mut pending = link.pending.lock().unwrap();
        let answered = message["session"]
            .as_str()
            .and_then(|session| pending.remove(&answer_key(session, id)));
        if let Some(waiter) = answered.or_else(|| pending.remove(id)) {
            let _ = waiter.send(message.clone());
        }
    }
}

/// What a phone viewing a session gets: its snapshot, then its records
/// (`event`, `resolved`, `detached`) until the attachment ends.
pub struct Watching {
    pub viewer: Arc<Viewer>,
    pub snapshot: Value,
    pub records: mpsc::Receiver<Value>,
    behind: Arc<AtomicBool>,
}

impl Watching {
    /// Whether `records` ended because the phone fell [`VIEW_BACKLOG`]
    /// records behind.
    pub fn fell_behind(&self) -> bool {
        self.behind.load(Ordering::SeqCst)
    }
}

/// One attachment of the phone to one session; dropping it detaches.
pub struct Viewer {
    machine: String,
    session: String,
    connection: Connection,
    /// Its server honors `restart` with `ifIdle`.
    restarts_if_idle: bool,
    pending: Pending,
    counter: AtomicU64,
}

impl Viewer {
    /// Send `message`, answered by a message with `id`, and wait for it.
    fn ask(&self, id: &str, message: &Value) -> Result<Value, Failure> {
        self.ask_within(id, message, ANSWER_DEADLINE)?
            .ok_or_else(unanswered)
    }

    /// Like [`Self::ask`], waiting at most `deadline`; nothing when that
    /// passes.
    fn ask_within(
        &self,
        id: &str,
        message: &Value,
        deadline: Duration,
    ) -> Result<Option<Value>, Failure> {
        let (answer, answered) = mpsc::channel();
        self.pending.lock().unwrap().insert(id.to_string(), answer);
        let reply = match self.connection.send(message) {
            Ok(()) => match answered.recv_timeout(deadline) {
                Ok(reply) => Ok(Some(reply)),
                Err(mpsc::RecvTimeoutError::Timeout) => Ok(None),
                Err(mpsc::RecvTimeoutError::Disconnected) => Err(unanswered()),
            },
            Err(_) => Err(unanswered()),
        };
        self.pending.lock().unwrap().remove(id);
        reply
    }
}

fn unanswered() -> Failure {
    Failure::Unreachable("the machine did not answer".into())
}

/// Pass what a viewer's server sends: answers to whoever waits for them,
/// and `session`'s own messages to `records`, until the connection ends.
/// With `records` full, it lets them go and says the phone is `behind`.
fn dispatch(
    incoming: &async_channel::Receiver<Value>,
    pending: &Pending,
    session: &str,
    records: mpsc::SyncSender<Value>,
    behind: &AtomicBool,
) {
    let mut records = Some(records);
    while let Ok(message) = incoming.recv_blocking() {
        let waiter = message["id"]
            .as_str()
            .and_then(|id| pending.lock().unwrap().remove(id));
        let kind = message["type"].as_str().unwrap_or_default();
        // The widget that answers a Desktop request goes to its asker.
        if kind == "event"
            && let Some((request, answer)) = desktop_answer(&message["record"])
            && let Some(waiter) = pending.lock().unwrap().remove(&desktop_key(&request))
        {
            let _ = waiter.send(answer);
            continue;
        }
        if let Some(waiter) = waiter {
            let _ = waiter.send(message.clone());
            // A question answered is news for the stream too.
            if kind != "resolved" {
                continue;
            }
        }
        let ours = message["session"] == session;
        let record = matches!(kind, "snapshot" | "event" | "resolved" | "detached")
            // Its attach refused: no `id`, its session.
            || kind == "error" && message.get("id").is_none()
            // What came of a choice of model nobody waits for any more.
            || kind == "response" && message["record"]["command"] == "set_model";
        // Nobody reads them for a command's own attachment: dropped.
        if ours
            && record
            && let Some(sink) = &records
            && let Err(error) = sink.try_send(for_the_page(without_stop_stderr(message)))
        {
            if matches!(error, mpsc::TrySendError::Full(_)) {
                behind.store(true, Ordering::SeqCst);
            }
            records = None;
        }
    }
    pending.lock().unwrap().clear();
}

/// Where the answer to `session`'s question `id` waits among a machine's
/// pending ids: another session's question may have the same id.
fn answer_key(session: &str, id: &str) -> String {
    format!("answer\n{session}\n{id}")
}

/// Where a Desktop request `request` waits for its answer among the
/// pending ids, apart from the relay's own message ids.
fn desktop_key(request: &str) -> String {
    format!("desktop\n{request}")
}

/// The `requestId` and inner answer a Desktop widget `record` carries.
fn desktop_answer(record: &Value) -> Option<(String, Value)> {
    if record["type"] != "extension_ui_request"
        || record["method"] != "setWidget"
        || record["widgetKey"] != pi_rpc::desktop_rpc::WIDGET_KEY
    {
        return None;
    }
    let line = record["widgetLines"].as_array()?.first()?.as_str()?;
    let answer: Value = serde_json::from_str(line).ok()?;
    let request = answer["requestId"].as_str()?.to_string();
    Some((request, answer))
}

/// This machine's name: its Tailscale machine name, else what `hostname`
/// says, without its domain.
fn host_name() -> String {
    let status = crate::tailnet::Tailscale::find().and_then(|tailscale| tailscale.status());
    named(
        status.as_ref().ok().and_then(|status| status.machine()),
        || {
            // No console window of its own on Windows, like the tailscale CLI.
            let mut command = pi_rpc::command("hostname");
            // Keep the server's inherited working directory, not the GUI's neutral one.
            #[cfg(windows)]
            command.current_dir(std::env::current_dir().ok()?);
            command.stdin(std::process::Stdio::null());
            pi_rpc::output_within(&mut command, Duration::from_secs(5))
                .filter(|(ok, _)| *ok)
                .and_then(|(_, out)| {
                    let name = out.trim().split('.').next()?.to_string();
                    (!name.is_empty()).then_some(name)
                })
        },
    )
}

/// `tailnet`, the Tailscale machine name, else what `hostname` reads.
fn named(tailnet: Option<&str>, hostname: impl FnOnce() -> Option<String>) -> String {
    tailnet
        .map(str::to_string)
        .or_else(hostname)
        .unwrap_or_else(|| "This machine".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_desktop_widget_is_the_answer_to_its_request() {
        let line = json!({"schema": "gentle-shell.desktop-rpc/v1", "type": "response", "requestId": "web-desktop-3", "ok": true, "data": {"jobs": []}});
        let record = json!({
            "type": "extension_ui_request", "method": "setWidget",
            "widgetKey": "gentle-desktop-rpc", "widgetLines": [line.to_string()],
        });
        assert_eq!(
            desktop_answer(&record),
            Some(("web-desktop-3".to_string(), line))
        );
        let mut other = record.clone();
        other["widgetKey"] = json!("gentle-todo");
        assert_eq!(desktop_answer(&other), None);
        assert_eq!(desktop_answer(&json!({"type": "agent_start"})), None);
        assert_ne!(
            desktop_key("web-1"),
            "web-1",
            "apart from the relay's own ids"
        );
    }

    fn session(id: &str, activity: Activity) -> SessionInfo {
        SessionInfo {
            activity: Some(activity),
            since: Some(500),
            ..SessionInfo::named(id, id)
        }
    }

    #[test]
    fn this_machine_goes_by_its_tailscale_name_else_its_hostname() {
        let unasked = || -> Option<String> { panic!("hostname run with a tailnet name") };
        assert_eq!(named(Some("bee"), unasked), "bee");
        assert_eq!(named(None, || Some("gentleman".into())), "gentleman");
        assert_eq!(named(None, || None), "This machine");
    }

    #[test]
    fn a_phone_distinguishes_an_empty_session_listing_from_no_listing() {
        let mut seen = Seen::new();
        let entry = |seen: &Seen| seen.to_json("this", "box", true);
        assert_eq!(entry(&seen)["sessionsKnown"], false);
        seen.connected(1_000, None);
        assert_eq!(entry(&seen)["sessionsKnown"], false);
        assert_eq!(entry(&seen)["sessions"], json!([]));

        seen.listed(vec![]);
        assert_eq!(entry(&seen)["sessionsKnown"], true);
        assert_eq!(entry(&seen)["sessions"], json!([]));
        seen.connected(1_500, Some("linux".into()));
        assert_eq!(entry(&seen)["sessionsKnown"], true);

        seen.lost(2_000);
        assert_eq!(entry(&seen)["status"], "unreachable");
        assert_eq!(entry(&seen)["sessionsKnown"], false);
        seen.connected(3_000, None);
        assert_eq!(entry(&seen)["status"], "connected");
        assert_eq!(entry(&seen)["sessionsKnown"], false);
        assert_eq!(entry(&seen)["sessions"], json!([]));
        seen.listed(vec![]);
        assert_eq!(entry(&seen)["sessionsKnown"], true);
        assert_eq!(entry(&seen)["sessions"], json!([]));
    }

    #[test]
    fn a_machine_out_of_reach_keeps_when_it_was_last_seen_and_nothing_shows_working() {
        let mut seen = Seen::new();
        let entry = seen.to_json("ssh://me@box", "box", false);
        assert_eq!(
            (&entry["status"], &entry["lastSeen"]),
            (&json!("connecting"), &json!(null))
        );

        seen.connected(1_000, Some("linux".into()));
        seen.listed(vec![
            session("a", Activity::Working),
            session("b", Activity::Waiting),
            SessionInfo {
                closed: true,
                ..session("c", Activity::Idle)
            },
        ]);
        let entry = seen.to_json("ssh://me@box", "box", false);
        assert_eq!(entry["status"], "connected");
        assert_eq!(entry["os"], "linux");
        assert_eq!(entry["sessions"][0]["state"], "working");
        // A session closed with undo is out of every list a person sees.
        assert_eq!(entry["sessions"].as_array().unwrap().len(), 2);

        seen.lost(5_000);
        let entry = seen.to_json("ssh://me@box", "box", false);
        assert_eq!(entry["status"], "unreachable");
        assert_eq!(entry["lastSeen"], 5_000);
        assert_eq!(entry["os"], "linux");
        // Its sessions stay as last known, none of them working.
        let states: Vec<&Value> = entry["sessions"]
            .as_array()
            .unwrap()
            .iter()
            .map(|s| &s["state"])
            .collect();
        assert_eq!(states, [&json!("idle"), &json!("waiting")]);
        assert_eq!(entry["sessions"][0]["since"], 500);

        // Failing again doesn't move when it was last seen.
        seen.lost(9_000);
        assert_eq!(seen.to_json("x", "x", false)["lastSeen"], 5_000);

        // Back: as it says now.
        seen.connected(10_000, None);
        let entry = seen.to_json("x", "x", false);
        assert_eq!(
            (&entry["status"], &entry["lastSeen"], &entry["os"]),
            (&json!("connected"), &json!(10_000), &json!("linux"))
        );
        assert_eq!(entry["sessions"][0]["state"], "working");
    }

    #[test]
    fn the_phone_feed_only_marks_hibernated_sessions() {
        let mut seen = Seen::new();
        seen.connected(1_000, None);
        seen.listed(wire::parse_sessions(&json!({
            "type": "sessions",
            "sessions": [
                {"id": "asleep", "title": "Asleep", "state": "idle", "hibernated": true},
                {"id": "awake", "title": "Awake", "state": "idle"},
            ],
        })));

        let entry = seen.to_json(THIS, "studio", true);
        let sessions = entry["sessions"].as_array().unwrap();
        assert_eq!(sessions.len(), 2);
        assert_eq!(sessions[0]["id"], "asleep");
        assert_eq!(sessions[0]["state"], "idle");
        assert_eq!(sessions[0]["hibernated"], true);
        assert_eq!(sessions[1]["id"], "awake");
        assert_eq!(sessions[1]["state"], "idle");
        assert_eq!(sessions[1].get("hibernated"), None);
    }

    #[test]
    fn a_fingerprint_listed_twice_is_followed_once_as_first_listed() {
        let entry = |name: &str, fingerprint: &str| json!({"name": name, "host": "me@box", "port": 22, "fingerprint": fingerprint});
        let wanted = wanted(&[
            entry("box", "ssh://me@box"),
            entry("this", THIS_MACHINE),
            entry("again", "ssh://me@box"),
            entry("other", "ssh://me@other"),
        ]);
        let listed: Vec<(&str, &str)> = wanted
            .iter()
            .map(|(id, name, _)| (id.as_str(), name.as_str()))
            .collect();
        assert_eq!(
            listed,
            [("ssh://me@box", "box"), ("ssh://me@other", "other")]
        );
    }

    #[test]
    fn a_phone_that_falls_too_far_behind_a_session_is_let_go() {
        let forward = |count: usize| {
            let (sender, incoming) = async_channel::unbounded();
            for n in 0..count {
                sender
                    .send_blocking(json!({"type": "event", "session": "s", "record": {"n": n}}))
                    .unwrap();
            }
            drop(sender);
            let (records, received) = mpsc::sync_channel(VIEW_BACKLOG);
            let behind = AtomicBool::new(false);
            dispatch(&incoming, &Pending::default(), "s", records, &behind);
            let got: Vec<Value> = received.try_iter().collect();
            assert!(matches!(
                received.try_recv(),
                Err(mpsc::TryRecvError::Disconnected)
            ));
            (got.len(), behind.load(Ordering::SeqCst))
        };
        assert_eq!(forward(VIEW_BACKLOG), (VIEW_BACKLOG, false));
        assert_eq!(forward(VIEW_BACKLOG + 50), (VIEW_BACKLOG, true));
    }

    #[test]
    fn a_phone_gets_the_agents_of_run_agent_without_all_they_did() {
        let widget = |did: &str| {
            json!({"type": "event", "session": "s", "record": {
                "type": "extension_ui_request", "method": "setWidget",
                "widgetKey": "gentle-run-agents", "widgetLines": [did, "the list"]}})
        };
        let did = "x".repeat(600_000);
        assert_eq!(dispatched_records(vec![widget(&did)]), [widget("{}")]);
        // Cleared, it has no lines.
        let mut none = widget("");
        none["record"]
            .as_object_mut()
            .unwrap()
            .remove("widgetLines");
        assert_eq!(dispatched_records(vec![none.clone()]), [none]);
    }

    fn dispatched_records(messages: Vec<Value>) -> Vec<Value> {
        let (sender, incoming) = async_channel::unbounded();
        for message in messages {
            sender.send_blocking(message).unwrap();
        }
        drop(sender);
        let (records, received) = mpsc::sync_channel(VIEW_BACKLOG);
        let behind = AtomicBool::new(false);
        dispatch(&incoming, &Pending::default(), "s", records, &behind);
        received.try_iter().collect()
    }

    #[test]
    fn a_late_answer_to_a_choice_of_model_reaches_the_phone_records() {
        let answered = |command: &str| {
            json!({"type": "response", "session": "s", "id": "web-3", "record": {
                "type": "response", "command": command, "success": false, "error": "no sign-in"}})
        };
        let got = dispatched_records(vec![answered("prompt"), answered("set_model")]);
        assert_eq!(got, [answered("set_model")]);
    }

    #[test]
    fn a_session_says_the_model_it_goes_on_with_and_a_choice_of_it_waits() {
        let mut seen = Seen::new();
        seen.connected(1_000, None);
        let list = json!({"type": "sessions", "sessions": [
            {"id": "a", "title": "a", "state": "working", "nextModel": "claude-code/opus"},
            {"id": "b", "title": "b", "state": "working"},
        ]});
        seen.listed(wire::parse_sessions(&list));
        seen.center = center::listed(&list);
        let entry = seen.to_json(THIS, "studio", true);
        assert_eq!(entry["sessions"][0]["nextModel"], "claude-code/opus");
        assert_eq!(entry["sessions"][1].get("nextModel"), None);

        let choice = |kind: &str, provider: &str, id: &str| json!({"type": kind, "provider": provider, "modelId": id});
        assert!(seen.waits_for("a", &choice("set_model", "claude-code", "opus")));
        assert!(!seen.waits_for("a", &choice("set_model", "openai", "opus")));
        assert!(!seen.waits_for("a", &choice("prompt", "claude-code", "opus")));
        assert!(!seen.waits_for("b", &choice("set_model", "claude-code", "opus")));
    }

    #[test]
    fn a_detached_reaches_the_phone_records_without_the_agents_stderr() {
        let message = json!({
            "type": "detached",
            "session": "s",
            "reason": "the session's agent stopped",
            "exitCode": 7,
            "stderr": ["line one", "token=secret"],
        });
        let got = dispatched_records(vec![message]);
        assert_eq!(got.len(), 1);
        assert_eq!(got[0]["reason"], "the session's agent stopped");
        assert_eq!(got[0]["exitCode"], 7);
        assert!(got[0].get("stderr").is_none(), "{}", got[0]);
    }

    #[test]
    fn an_attach_refusal_reaches_the_phone_records_without_the_agents_stderr() {
        let message = json!({
            "type": "error",
            "session": "s",
            "message": "the session's agent stopped",
            "exitCode": 7,
            "stderr": ["line one", "token=secret"],
        });
        let got = dispatched_records(vec![message]);
        assert_eq!(got.len(), 1);
        assert_eq!(got[0]["message"], "the session's agent stopped");
        assert_eq!(got[0]["exitCode"], 7);
        assert_eq!(got[0]["session"], "s");
        assert!(got[0].get("stderr").is_none(), "{}", got[0]);
    }

    #[test]
    fn other_records_and_a_detached_without_stderr_pass_through_unchanged() {
        let messages = vec![
            json!({
                "type": "snapshot",
                "session": "s",
                "messages": [{"role": "user", "content": "hi"}],
            }),
            json!({
                "type": "event",
                "session": "s",
                "record": {"type": "tool_execution_end", "stderr": ["kept"]},
            }),
            json!({
                "type": "detached",
                "session": "s",
                "reason": "detached by request",
                "exitCode": 0,
            }),
        ];
        let got = dispatched_records(messages.clone());
        assert_eq!(got.len(), messages.len());
        for (got, wanted) in got.iter().zip(&messages) {
            assert_eq!(
                serde_json::to_string(got).unwrap(),
                serde_json::to_string(wanted).unwrap()
            );
        }
    }

    #[test]
    fn the_hub_reaches_servers_by_ssh_or_tailnet_and_skips_paired_machines() {
        let entry = |host: &str, port: u16, fingerprint: &str| json!({"name": "n", "host": host, "port": port, "fingerprint": fingerprint});
        assert_eq!(
            Target::of(&entry("me@box", 22, "ssh://me@box")),
            Some(Target::Ssh {
                destination: "me@box".into(),
                port: None
            })
        );
        assert_eq!(
            Target::of(&entry("me@box", 2222, "ssh://me@box:2222")),
            Some(Target::Ssh {
                destination: "me@box".into(),
                port: Some(2222)
            })
        );
        assert_eq!(
            Target::of(&entry(
                "box.tail1.ts.net",
                47471,
                "tailscale://box.tail1.ts.net:47471"
            )),
            Some(Target::Tailnet {
                host: "box.tail1.ts.net".into(),
                port: 47471
            })
        );
        assert_eq!(Target::of(&entry("10.0.0.2", 47470, "SHA256:abc")), None);
        assert_eq!(Target::of(&entry("", 0, THIS_MACHINE)), None);
    }
}
