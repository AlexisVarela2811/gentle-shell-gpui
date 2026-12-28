//! The conversation as a session file in Pi's format (version 3), so that
//! whatever lists, previews and resumes Pi's sessions reads it. What the
//! agent itself remembers is in its own files; the header names them.

use std::collections::HashSet;
use std::fs::{DirBuilder, OpenOptions};
use std::io::Write as _;
use std::path::{Path, PathBuf};

use anyhow::{Context as _, Result, anyhow, bail};
use gentle_core::sessions::{branch, session_dir_name};
use gentle_core::usage::time::format_iso_ms;
use serde_json::{Value, json};

use super::{now_ms, uuid};

/// Where the running cost is kept: an entry Pi's readers skip.
const COST: &str = "gentle-agent.cost";
/// The tokens in the context, when the messages don't tell; the same way.
const CONTEXT: &str = "gentle-agent.context";
/// The permission mode the user chose, in Gentle Shell's names; the same way.
const MODE: &str = "gentle-agent.mode";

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
    pub name: Option<String>,
    /// The model, effort and permission mode the user chose here.
    pub chosen_model: Option<String>,
    pub chosen_effort: Option<String>,
    pub chosen_mode: Option<String>,
    /// The model that last answered.
    pub last_model: Option<String>,
    pub totals: Totals,
    kind: &'static str,
    cwd: PathBuf,
    leaf: Option<String>,
    ids: HashSet<String>,
    /// What waits for the first message: until then there is no file, so an
    /// untouched session leaves nothing behind.
    unwritten: Option<Vec<Value>>,
}

impl Log {
    fn empty(path: PathBuf, id: String, kind: &'static str, cwd: &Path) -> Self {
        Self {
            path,
            id,
            native: None,
            name: None,
            chosen_model: None,
            chosen_effort: None,
            chosen_mode: None,
            last_model: None,
            totals: Totals::default(),
            kind,
            cwd: cwd.into(),
            leaf: None,
            ids: HashSet::new(),
            unwritten: Some(Vec::new()),
        }
    }

    /// A new session of the agent `kind` in `sessions`, in its project's folder.
    pub fn create(sessions: &Path, kind: &'static str, cwd: &Path) -> Self {
        let id = uuid();
        let stamp = format_iso_ms(now_ms()).replace([':', '.'], "-");
        let path = sessions
            .join(session_dir_name(cwd))
            .join(format!("{stamp}_{id}.jsonl"));
        Self::empty(path, id, kind, cwd)
    }

    /// The session in `path`; a new one there when there is no such file, as
    /// one closed before anything was said has none. `name` is the agent's,
    /// for the error when the file is another's.
    pub fn open(path: &Path, kind: &'static str, name: &str, cwd: &Path) -> Result<Self> {
        let text = match std::fs::read_to_string(path) {
            Ok(text) => text,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return Ok(Self::empty(path.into(), uuid(), kind, cwd));
            }
            Err(error) => {
                return Err(error).with_context(|| format!("Couldn't read {}", path.display()));
            }
        };
        let mut lines = text
            .lines()
            .filter_map(|line| serde_json::from_str::<Value>(line).ok());
        let header = lines.next().unwrap_or_default();
        let id = header["id"].as_str().map(str::to_string);
        let ours = header["type"] == "session" && header["gentleAgent"]["kind"] == kind;
        let Some(id) = id.filter(|_| ours) else {
            bail!("{} isn't a {name} conversation", path.display());
        };
        let mut log = Self::empty(path.into(), id, kind, cwd);
        log.unwritten = None;
        log.native = header["gentleAgent"]["session"].as_str().map(Into::into);
        for entry in lines {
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
            Some("message") => self.count(&entry["message"]),
            Some("session_info") => self.name = text(&entry["name"]),
            Some("model_change") => self.chosen_model = text(&entry["modelId"]),
            Some("thinking_level_change") => self.chosen_effort = text(&entry["thinkingLevel"]),
            Some("compaction") => self.totals.context = entry["tokensAfter"].as_u64(),
            Some("custom") if entry["customType"] == COST => {
                self.totals.cost = entry["data"]["total"].as_f64().unwrap_or_default();
            }
            Some("custom") if entry["customType"] == CONTEXT => {
                self.totals.context = entry["data"]["tokens"].as_u64();
            }
            Some("custom") if entry["customType"] == MODE => {
                self.chosen_mode = text(&entry["data"]["mode"]);
            }
            _ => {}
        }
    }

    fn count(&mut self, message: &Value) {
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
                self.last_model = message["model"].as_str().map(Into::into);
            }
            _ => {}
        }
    }

    /// Adds an entry of the type `kind` with the fields of `fields`.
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
        self.read(&entry);
        let Some(waiting) = &mut self.unwritten else {
            return self.write(&format!("{entry}\n"));
        };
        waiting.push(entry);
        if kind != "message" {
            return Ok(());
        }
        let header = json!({"type": "session", "version": 3, "id": self.id,
            "timestamp": format_iso_ms(now_ms()), "cwd": self.cwd,
            "gentleAgent": {"kind": self.kind, "session": self.native}});
        let lines = std::iter::once(&header).chain(&*waiting);
        let text: String = lines.map(|line| format!("{line}\n")).collect();
        self.write(&text)?;
        self.unwritten = None;
        Ok(())
    }

    /// What the conversation has cost so far.
    pub fn cost(&mut self, total: f64) -> Result<()> {
        if total == self.totals.cost {
            return Ok(());
        }
        self.custom(COST, json!({"total": total}))
    }

    /// How many tokens the context has.
    pub fn context(&mut self, tokens: u64) -> Result<()> {
        if Some(tokens) == self.totals.context {
            return Ok(());
        }
        self.custom(CONTEXT, json!({"tokens": tokens}))
    }

    /// The user chose the permission mode `mode`.
    pub fn mode(&mut self, mode: &str) -> Result<()> {
        self.custom(MODE, json!({"mode": mode}))
    }

    fn custom(&mut self, kind: &str, data: Value) -> Result<()> {
        self.append("custom", json!({"customType": kind, "data": data}))
    }

    fn write(&self, text: &str) -> Result<()> {
        let mut folder = DirBuilder::new();
        let mut file = OpenOptions::new();
        folder.recursive(true);
        file.append(true).create(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::{DirBuilderExt as _, OpenOptionsExt as _};
            folder.mode(0o700);
            file.mode(0o600);
        }
        let parent = self.path.parent().ok_or_else(|| anyhow!("no folder"));
        parent
            .and_then(|parent| Ok(folder.create(parent)?))
            .and_then(|()| Ok(file.open(&self.path)?.write_all(text.as_bytes())?))
            .with_context(|| format!("Couldn't save the conversation in {}", self.path.display()))
    }

    /// The conversation as Pi's `get_messages` gives it, from the file.
    pub fn messages(&self) -> Result<Vec<Value>> {
        if self.unwritten.is_some() {
            return Ok(Vec::new());
        }
        let text = std::fs::read_to_string(&self.path)
            .with_context(|| format!("Couldn't read {}", self.path.display()))?;
        branch::messages(&text).ok_or_else(|| anyhow!("{} is damaged", self.path.display()))
    }
}
