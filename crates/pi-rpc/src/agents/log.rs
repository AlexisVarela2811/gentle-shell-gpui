//! The conversation as a session file in Pi's format (version 3), so that
//! whatever lists, previews and resumes Pi's sessions reads it. Gentle Shell,
//! Claude and Antigravity can go on with the same file in turn: each also
//! remembers it in files of its own, which an `ENGINE` entry names.

use std::collections::{HashMap, HashSet};
use std::fs::{DirBuilder, OpenOptions};
use std::io::Write as _;
use std::path::{Path, PathBuf};

use anyhow::{Context as _, Result, anyhow, bail};
use gentle_core::sessions::{branch, session_dir_name};
use gentle_core::usage::time::format_iso_ms;
use serde_json::{Value, json};

use super::{Spec, claude, handover, now_ms, profile, uuid};
use crate::remote::relay;

/// An agent's own id for the conversation (`kind`, `session`): an entry Pi's
/// readers skip. The agent has read all that is before it in the file; its
/// `parentId` is the last of it.
const ENGINE: &str = "gentle-agent.engine";
/// The running cost: of the whole conversation (`total`), and the part that
/// the claude process running then counts (`own`). The same way.
const COST: &str = "gentle-agent.cost";
/// The tokens in the context, when the messages don't tell; the same way.
const CONTEXT: &str = "gentle-agent.context";
/// The permission mode the user chose, in Gentle Shell's names; the same way.
const MODE: &str = "gentle-agent.mode";
/// Our entry that says whether the agent has rules of the profile.
const RULES: &str = "gentle-agent.profile-rules";

/// What the messages of a session add up to.
#[derive(Default)]
pub(super) struct Totals {
    pub user: u64,
    pub assistant: u64,
    pub tool_calls: u64,
    pub tool_results: u64,
    pub messages: u64,
    pub input: u64,
    pub output: u64,
    pub cache_read: u64,
    pub cache_write: u64,
    pub cost: f64,
    /// Tokens in the context, as last told.
    pub context: Option<u64>,
}

pub(super) struct Log {
    pub path: PathBuf,
    pub id: String,
    /// The agent's own id for this conversation.
    pub native: Option<String>,
    /// The file has that id: the agent can be asked for that conversation.
    pub resumes: bool,
    /// The agent has read everything that was said here.
    pub caught_up: bool,
    /// The last entry it had read when another agent went on.
    read: Option<String>,
    /// Its id is in the header, as before there were `ENGINE` entries. Then
    /// claude's provider was `anthropic`.
    old: bool,
    pub name: Option<String>,
    /// The model, effort and permission mode the user chose here.
    pub chosen_model: Option<String>,
    pub chosen_effort: Option<String>,
    pub chosen_mode: Option<String>,
    /// The last entry that says the session's profile: its kind and data.
    pub profile: Option<(String, Value)>,
    /// Whether the agent was told rules of a profile that still hold.
    pub has_rules: bool,
    /// The model that last answered.
    pub last_model: Option<String>,
    pub totals: Totals,
    /// The part of the cost that the agent's process counts.
    pub own_cost: f64,
    kind: &'static str,
    provider: &'static str,
    pub cwd: PathBuf,
    leaf: Option<String>,
    ids: HashSet<String>,
    /// What waits for the first message: until then there is no file, so an
    /// untouched session leaves nothing behind.
    unwritten: Option<Vec<Value>>,
    /// The last write failed: the file can end in a part of it.
    cut: bool,
}

impl Log {
    fn empty(path: PathBuf, id: String, spec: &Spec, cwd: &Path) -> Self {
        Self {
            path,
            id,
            native: None,
            resumes: false,
            caught_up: true,
            read: None,
            old: false,
            name: None,
            chosen_model: None,
            chosen_effort: None,
            chosen_mode: None,
            profile: None,
            has_rules: false,
            last_model: None,
            totals: Totals::default(),
            own_cost: 0.0,
            kind: spec.kind,
            provider: spec.provider,
            cwd: cwd.into(),
            leaf: None,
            ids: HashSet::new(),
            unwritten: Some(Vec::new()),
            cut: false,
        }
    }

    /// A new session of `spec`'s agent in `sessions`, in its project's folder.
    pub fn create(sessions: &Path, spec: &Spec, cwd: &Path) -> Self {
        let id = uuid();
        let stamp = format_iso_ms(now_ms()).replace([':', '.'], "-");
        let path = sessions
            .join(session_dir_name(cwd))
            .join(format!("{stamp}_{id}.jsonl"));
        Self::empty(path, id, spec, cwd)
    }

    /// The session in `path`, whichever agent wrote it; a new one there when
    /// there is no such file, as one closed before anything was said has none.
    pub fn open(path: &Path, spec: &Spec, cwd: &Path) -> Result<Self> {
        let text = match std::fs::read_to_string(path) {
            Ok(text) => text,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return Ok(Self::empty(path.into(), uuid(), spec, cwd));
            }
            Err(error) => {
                return Err(error).with_context(|| format!("Couldn't read {}", path.display()));
            }
        };
        let (header, entries) = parse(&text);
        // The second: whether its messages can be read.
        let id = header["id"].as_str().filter(|_| header["version"] == 3);
        let Some(id) = id.filter(|_| branch::messages(&text).is_some()) else {
            bail!(
                "{} isn't a conversation that can go on here",
                path.display()
            );
        };
        let mut log = Self::empty(path.into(), id.into(), spec, cwd);
        log.unwritten = None;
        let old = &header["gentleAgent"];
        if let Some(native) = old["session"].as_str().filter(|_| old["kind"] == spec.kind) {
            log.native = Some(native.into());
            (log.resumes, log.old) = (true, true);
        }
        let ids = entries.iter().filter_map(|entry| entry["id"].as_str());
        log.ids = ids.map(Into::into).collect();
        for entry in active(entries) {
            log.read(&entry);
        }
        if !text.ends_with('\n') {
            // A line cut short by a crash: what follows starts its own.
            log.write("\n")?;
        }
        Ok(log)
    }

    /// Takes in what `entry` says of the session.
    fn read(&mut self, entry: &Value) {
        let text = |value: &Value| value.as_str().map(str::to_string);
        if let Some(id) = entry["id"].as_str() {
            self.ids.insert(id.into());
            self.leaf = Some(id.into());
        }
        match entry["type"].as_str() {
            Some("message") => {
                let message = &entry["message"];
                self.count(message);
                let answer = message["role"] == "assistant";
                // What the user ran, no agent has read. What they keep out of
                // it (`!!`), none has to.
                let ran = message["role"] == "bashExecution";
                if ran && message["excludeFromContext"] == true {
                    return;
                }
                if !self.resumes || ran || answer && !self.is_own(message) {
                    self.caught_up = false;
                } else if self.caught_up && answer && message["stopReason"] != "error" {
                    self.read = text(&entry["id"]);
                }
            }
            Some("session_info") => self.name = text(&entry["name"]),
            Some("model_change") if self.is_own(entry) => {
                self.chosen_model = text(&entry["modelId"]);
            }
            // Another agent is about to go on.
            Some("model_change") => self.caught_up &= !self.resumes,
            // Gentle Shell's don't say whose they are.
            Some("thinking_level_change") if self.is_own(entry) => {
                // Neither agent has such a level: it is how having none shows.
                self.chosen_effort = text(&entry["thinkingLevel"]).filter(|it| it != "off");
            }
            Some("compaction") => self.totals.context = entry["tokensAfter"].as_u64(),
            Some("custom") if entry["customType"] == COST => {
                let cost = |key: &str| entry["data"][key].as_f64();
                self.totals.cost = cost("total").unwrap_or_default();
                self.own_cost = cost("own").unwrap_or(self.totals.cost);
            }
            Some("custom") if entry["customType"] == ENGINE => {
                let native = text(&entry["data"]["session"]);
                if entry["data"]["kind"] != self.kind {
                    self.caught_up &= !self.resumes;
                    return;
                }
                if self.native != native {
                    self.own_cost = 0.0;
                }
                self.native = native;
                self.read = text(&entry["id"]);
                (self.resumes, self.caught_up, self.old) = (true, true, false);
            }
            Some("custom") if entry["customType"] == CONTEXT => {
                self.totals.context = entry["data"]["tokens"].as_u64();
            }
            Some("custom") if entry["customType"] == RULES => {
                // Another agent's says nothing of what this one was told.
                if entry["data"]["kind"] == self.kind {
                    self.has_rules = entry["data"]["hold"] == true;
                }
            }
            Some("custom") if entry["customType"] == MODE => {
                self.chosen_mode = text(&entry["data"]["mode"]);
            }
            Some("custom") => {
                let Some(record) = profile::record_of(entry) else {
                    return;
                };
                // Choosing it chose its model too.
                let own = profile::recorded(&record).ok().flatten();
                let own = own.and_then(|own| own.orchestrator());
                if let Some(((provider, model), effort)) = own
                    && provider == self.provider
                {
                    self.chosen_model = Some(model);
                    self.chosen_effort = effort.or(self.chosen_effort.take());
                }
                self.profile = Some(record);
            }
            _ => {}
        }
    }

    /// Whether `said`, a message or an entry, is of this agent.
    fn is_own(&self, said: &Value) -> bool {
        match said["provider"].as_str() {
            Some(provider) if provider == self.provider => true,
            // Gentle Shell says which API it used.
            Some("anthropic") => {
                self.old && self.kind == claude::SPEC.kind && said["api"].is_null()
            }
            Some(_) => false,
            None => self.old,
        }
    }

    fn count(&mut self, message: &Value) {
        let own = self.is_own(message);
        let totals = &mut self.totals;
        totals.messages += 1;
        match message["role"].as_str() {
            Some("user") => totals.user += 1,
            Some("toolResult") => totals.tool_results += 1,
            Some("assistant") => {
                totals.assistant += 1;
                let blocks = message["content"].as_array().into_iter().flatten();
                totals.tool_calls += blocks.filter(|b| b["type"] == "toolCall").count() as u64;
                let usage = |key: &str| message["usage"][key].as_u64().unwrap_or_default();
                totals.input += usage("input");
                totals.output += usage("output");
                totals.cache_read += usage("cacheRead");
                totals.cache_write += usage("cacheWrite");
                if usage("totalTokens") > 0 {
                    totals.context = Some(usage("totalTokens"));
                }
                totals.cost += message["usage"]["cost"]["total"]
                    .as_f64()
                    .unwrap_or_default();
                if own {
                    self.last_model = message["model"].as_str().map(Into::into);
                }
            }
            _ => {}
        }
    }

    /// Adds an entry of the type `kind` with the fields of `fields`. When it
    /// can't be saved, the next one goes after the last that was.
    pub fn append(&mut self, kind: &str, fields: Value) -> Result<()> {
        let id = loop {
            let id = uuid()[..8].to_string();
            if !self.ids.contains(&id) {
                break id;
            }
        };
        let mut entry = json!({"type": kind, "id": id, "parentId": self.leaf,
            "timestamp": format_iso_ms(now_ms())});
        for (key, value) in fields.as_object().into_iter().flatten() {
            entry[key] = value.clone();
        }
        let last = (self.leaf.clone(), self.read.clone());
        self.read(&entry);
        let Some(waiting) = &mut self.unwritten else {
            let written = self.write(&format!("{entry}\n"));
            if written.is_err() {
                (self.leaf, self.read) = last;
            }
            return written;
        };
        waiting.push(entry);
        if kind != "message" {
            return Ok(());
        }
        let header = json!({"type": "session", "version": 3, "id": self.id,
            "timestamp": format_iso_ms(now_ms()), "cwd": self.cwd,
            "gentleAgent": {"kind": self.kind}});
        let lines = std::iter::once(&header).chain(&*waiting);
        let text: String = lines.map(|line| format!("{line}\n")).collect();
        self.write(&text)?;
        self.unwritten = None;
        Ok(())
    }

    /// What the agent's process has cost so far.
    pub fn cost(&mut self, own: f64) -> Result<()> {
        if own == self.own_cost {
            return Ok(());
        }
        let others = self.totals.cost - self.own_cost;
        self.custom(COST, json!({"total": others + own, "own": own}))
    }

    /// The agent has read all there is, in its conversation `native`.
    pub fn catch_up(&mut self) -> Result<()> {
        if self.caught_up && self.resumes {
            return Ok(());
        }
        let engine = json!({"kind": self.kind, "session": self.native});
        self.custom(ENGINE, engine)
    }

    /// What the agent has to be told of the conversation, where it runs in
    /// `cwd`; None when it has read it all.
    pub fn handover(&self, cwd: &Path) -> Result<Option<String>> {
        if self.caught_up {
            return Ok(None);
        }
        let entries = active(parse(&self.text()?).1);
        Ok(handover::note(&entries, self.read.as_deref(), cwd))
    }

    /// The agent doesn't have its conversation any more, and needs a new one.
    /// False when it was new already.
    pub fn forget(&mut self) -> bool {
        (self.native, self.read) = (None, None);
        (self.caught_up, self.own_cost) = (false, 0.0);
        std::mem::take(&mut self.resumes)
    }

    /// How many tokens the context has.
    pub fn context(&mut self, tokens: u64) -> Result<()> {
        if Some(tokens) == self.totals.context {
            return Ok(());
        }
        self.custom(CONTEXT, json!({"tokens": tokens}))
    }

    /// The agent made its context smaller, and doesn't say how.
    pub fn context_unknown(&mut self) -> Result<()> {
        self.custom(CONTEXT, json!({"tokens": null}))
    }

    /// Whether nothing was said yet.
    pub fn is_new(&self) -> bool {
        self.unwritten.is_some()
    }

    /// The session's profile is `profile`, from now on.
    pub fn profile_is(&mut self, profile: &profile::Profile) -> Result<()> {
        let record = profile.record(self.profile.as_ref());
        self.custom(profile::RECORD, record)
    }

    /// Whether the agent has rules of the profile from now on.
    pub fn rules(&mut self, hold: bool) -> Result<()> {
        self.custom(RULES, json!({"kind": self.kind, "hold": hold}))
    }

    /// The user chose the permission mode `mode`.
    pub fn mode(&mut self, mode: &str) -> Result<()> {
        self.custom(MODE, json!({"mode": mode}))
    }

    fn custom(&mut self, kind: &str, data: Value) -> Result<()> {
        self.append("custom", json!({"customType": kind, "data": data}))
    }

    fn write(&mut self, text: &str) -> Result<()> {
        let mut folder = DirBuilder::new();
        let mut file = OpenOptions::new();
        folder.recursive(true);
        file.create(true);
        let mut start = "";
        let saved = self.cut.then(|| std::fs::read(&self.path).ok()).flatten();
        let saved = saved.unwrap_or_default();
        if self.unwritten.is_some() && !saved.is_empty() && text.as_bytes().starts_with(&saved) {
            // The part that was saved of this same text, which goes again.
            file.write(true).truncate(true);
        } else {
            file.append(true);
            if saved.last().is_some_and(|last| *last != b'\n') {
                start = "\n";
            }
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::{DirBuilderExt as _, OpenOptionsExt as _};
            folder.mode(0o700);
            file.mode(0o600);
        }
        let parent = self.path.parent().ok_or_else(|| anyhow!("no folder"));
        let text = format!("{start}{text}");
        let written = parent
            .and_then(|parent| Ok(folder.create(parent)?))
            .and_then(|()| Ok(file.open(&self.path)?.write_all(text.as_bytes())?));
        self.cut = written.is_err();
        written
            .with_context(|| format!("Couldn't save the conversation in {}", self.path.display()))
    }

    /// The conversation as Pi's `get_messages` gives it, from the file.
    pub fn messages(&self) -> Result<Vec<Value>> {
        if self.unwritten.is_some() {
            return Ok(Vec::new());
        }
        let messages = branch::messages(&self.text()?);
        messages.ok_or_else(|| anyhow!("{} is damaged", self.path.display()))
    }

    fn text(&self) -> Result<String> {
        std::fs::read_to_string(&self.path)
            .with_context(|| format!("Couldn't read {}", self.path.display()))
    }
}

/// What ran the conversation in `file` last: one of these, or `Some(None)`,
/// Gentle Shell. None when it can't be read.
pub fn last_agent(file: &Path) -> Option<Option<relay::Agent>> {
    let (header, entries) = parse(&std::fs::read_to_string(file).ok()?);
    let of_kind = |kind: &Value| {
        let mut all = relay::Agent::ALL.into_iter();
        all.find(|agent| kind == agent.program())
    };
    let mut old = of_kind(&header["gentleAgent"]["kind"]);
    let mut last = old;
    for entry in active(entries) {
        let message = &entry["message"];
        let said = match entry["type"].as_str() {
            Some("model_change") => &entry,
            Some("message") if message["role"] == "assistant" => message,
            Some("custom") if entry["customType"] == ENGINE => {
                last = of_kind(&entry["data"]["kind"]);
                old = None;
                continue;
            }
            _ => continue,
        };
        match said["provider"].as_str() {
            // Claude's, before there were `ENGINE` entries.
            Some("anthropic") if old.is_some() && said["api"].is_null() => {}
            Some(provider) => last = relay::Agent::of_provider(provider),
            None => {}
        }
    }
    Some(last)
}

/// The header of a session file and its entries.
fn parse(text: &str) -> (Value, Vec<Value>) {
    let mut lines = text
        .lines()
        .filter_map(|line| serde_json::from_str::<Value>(line).ok());
    (lines.next().unwrap_or_default(), lines.collect())
}

/// The entries of the conversation as it is now, which ends in the last one:
/// Gentle Shell keeps in the file what the user left when they went back.
/// `branch::messages` gave its messages, so the parents don't loop.
fn active(mut entries: Vec<Value>) -> Vec<Value> {
    let ids = entries.iter().enumerate();
    let ids = ids.filter_map(|(at, entry)| Some((entry["id"].as_str()?.to_string(), at)));
    let ids: HashMap<_, _> = ids.collect();
    let mut path = Vec::new();
    let mut next = entries.len().checked_sub(1);
    while let Some(at) = next {
        let entry = entries[at].take();
        next = entry["parentId"]
            .as_str()
            .and_then(|id| ids.get(id))
            .copied();
        path.push(entry);
    }
    path.reverse();
    path
}

#[cfg(all(test, unix))]
mod tests {
    use std::os::unix::fs::PermissionsExt as _;

    use super::*;

    fn said(role: &str, text: &str) -> Value {
        json!({"message": {"role": role, "content": text,
            "provider": claude::SPEC.provider, "timestamp": 1}})
    }

    fn new(name: &str) -> (PathBuf, Log) {
        let folder = std::env::temp_dir().join(format!("{name}-{}", uuid()));
        let log = Log::create(&folder, &claude::SPEC, Path::new("/w"));
        (folder, log)
    }

    #[test]
    fn a_first_write_that_opened_nothing_erases_nothing() {
        let (folder, mut ours) = new("log-first");
        let parent = ours.path.parent().unwrap().to_path_buf();
        std::fs::create_dir_all(&parent).unwrap();
        let allow = |mode| {
            std::fs::set_permissions(&parent, std::fs::Permissions::from_mode(mode)).unwrap();
        };
        allow(0o500);
        assert!(ours.append("message", said("user", "A1")).is_err());
        allow(0o700);
        // Another process saves there meanwhile.
        let mut other = Log::open(&ours.path, &claude::SPEC, Path::new("/w")).unwrap();
        other.append("message", said("user", "B1")).unwrap();
        ours.append("message", said("user", "A2")).unwrap();
        let saved = std::fs::read_to_string(&ours.path).unwrap();
        assert!(["A1", "A2", "B1"].iter().all(|it| saved.contains(it)));
        std::fs::remove_dir_all(folder).unwrap();
    }

    /// What the agent already has isn't told again.
    #[test]
    fn an_answer_not_saved_is_not_the_last_one_read() {
        let (folder, mut log) = new("log-read");
        log.append("message", said("user", "FIRST")).unwrap();
        log.native = Some("n1".into());
        log.catch_up().unwrap();
        log.append("message", said("assistant", "one")).unwrap();
        let aside = log.path.with_extension("aside");
        std::fs::rename(&log.path, &aside).unwrap();
        std::fs::create_dir(&log.path).unwrap();
        assert!(log.append("message", said("assistant", "lost")).is_err());
        std::fs::remove_dir(&log.path).unwrap();
        std::fs::rename(&aside, &log.path).unwrap();
        let ran = json!({"message": {"role": "bashExecution", "command": "ls",
            "output": "x", "timestamp": 1}});
        log.append("message", ran).unwrap();
        let told = log.handover(Path::new("/w")).unwrap().unwrap();
        assert!(!told.contains("FIRST"), "{told}");
        std::fs::remove_dir_all(folder).unwrap();
    }
}
