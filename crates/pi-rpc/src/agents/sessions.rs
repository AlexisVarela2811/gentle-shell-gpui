//! The conversations an agent has on this machine, for a tab of another: the
//! shapes of Desktop RPC's `list_sessions` and `switch_session` (gentle-pi
//! `lib/desktop-rpc-sessions.ts`). No folder goes out, only ids and names.

use std::fs::File;
use std::io::{BufRead as _, BufReader};
use std::path::{Path, PathBuf};

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use gentle_core::sessions::{parse_iso_ms, project_name, session_dir_name};
use serde_json::{Map, Value, json};

use crate::desktop_rpc::{MAX_SESSION_ID_UNITS, MAX_SESSIONS_LIMIT, SessionsScope};

const PAGE: u64 = 20;
/// The longest name and first message that go out, in UTF-16 units.
const TEXT: usize = 200;

/// Whose conversations, and where.
pub(super) struct Place {
    /// The folder with one for each project.
    pub sessions: PathBuf,
    pub cwd: PathBuf,
    /// The agent's word in the files.
    pub kind: &'static str,
}

/// What `list_sessions` asks.
pub(super) struct Query {
    scope: SessionsScope,
    limit: usize,
    /// The last of the page before: when it was used, and its id.
    after: Option<(i64, String)>,
}

/// None for anything the contract doesn't have.
pub(super) fn query(params: &Value) -> Option<Query> {
    let params = only(params, &["scope", "limit", "cursor"])?;
    let limit = match params.get("limit") {
        Some(limit) => limit.as_u64()?,
        None => PAGE,
    };
    let after = match params.get("cursor") {
        Some(cursor) => {
            let cursor = URL_SAFE_NO_PAD.decode(cursor.as_str()?).ok()?;
            Some(serde_json::from_slice(&cursor).ok()?)
        }
        None => None,
    };
    (1..=MAX_SESSIONS_LIMIT.into())
        .contains(&limit)
        .then_some(Query {
            scope: scope(params)?,
            limit: limit as usize,
            after,
        })
}

/// The conversation `switch_session` asks for, and where to look for it.
pub(super) fn wanted(params: &Value) -> Option<(String, SessionsScope)> {
    let params = only(params, &["id", "scope"])?;
    let id = params.get("id")?.as_str()?;
    let fits = (1..=MAX_SESSION_ID_UNITS).contains(&id.encode_utf16().count());
    let scope = scope(params)?;
    fits.then(|| (id.into(), scope))
}

/// The params, when they are no others than `known`.
fn only<'a>(params: &'a Value, known: &[&str]) -> Option<&'a Map<String, Value>> {
    let params = params.as_object()?;
    let ours = params.keys().all(|key| known.contains(&&**key));
    ours.then_some(params)
}

fn scope(params: &Map<String, Value>) -> Option<SessionsScope> {
    match params.get("scope") {
        Some(scope) => scope.as_str()?.parse().ok(),
        None => Some(SessionsScope::Project),
    }
}

/// One page, the last used first; `current` is the session shown now. It
/// reads every file there is.
pub(super) fn page(place: &Place, query: &Query, current: &str) -> Value {
    let files = files(place, query.scope);
    let mut found: Vec<_> = files.iter().filter_map(|file| read(file, place)).collect();
    let order = |entry: &Entry| (std::cmp::Reverse(entry.modified), entry.id.clone());
    if let Some((modified, id)) = &query.after {
        let after = (std::cmp::Reverse(*modified), id.clone());
        found.retain(|entry| order(entry) > after);
    }
    found.sort_by_cached_key(order);
    let more = found.len() > query.limit;
    found.truncate(query.limit);
    let shown: Vec<_> = found
        .iter()
        .map(|entry| {
            let first = entry.first.as_deref().unwrap_or("(no messages)");
            let mut shown = json!({"id": entry.id, "modified": entry.modified,
                "messageCount": entry.messages, "firstMessage": cut(first),
                "project": project_name(&entry.cwd), "current": entry.id == current});
            if let Some(name) = &entry.name {
                shown["name"] = json!(cut(name));
            }
            shown
        })
        .collect();
    let mut page = json!({"sessions": shown});
    if let Some(last) = found.last().filter(|_| more) {
        let cursor = json!([last.modified, last.id]).to_string();
        page["nextCursor"] = json!(URL_SAFE_NO_PAD.encode(cursor));
    }
    page
}

/// The file of the conversation `id`, and the folder it is about.
pub(super) fn find(place: &Place, id: &str, scope: SessionsScope) -> Option<(PathBuf, PathBuf)> {
    files(place, scope).into_iter().find_map(|file| {
        let mut first = String::new();
        BufReader::new(File::open(&file).ok()?)
            .read_line(&mut first)
            .ok()?;
        let header = header(&first, place)?;
        (header.id == id).then_some((file, header.cwd))
    })
}

fn files(place: &Place, scope: SessionsScope) -> Vec<PathBuf> {
    let inside = |dir: &Path| {
        let entries = std::fs::read_dir(dir).into_iter().flatten().flatten();
        entries.map(|entry| entry.path())
    };
    let projects = match scope {
        SessionsScope::Project => vec![place.sessions.join(session_dir_name(&place.cwd))],
        SessionsScope::All => inside(&place.sessions).collect(),
    };
    let files = projects.iter().flat_map(|dir| inside(dir));
    files
        .filter(|file| file.extension().is_some_and(|kind| kind == "jsonl"))
        .collect()
}

struct Entry {
    id: String,
    cwd: PathBuf,
    name: Option<String>,
    first: Option<String>,
    messages: u64,
    modified: i64,
}

/// What the first line of a file says, when it is a conversation of `place`'s
/// agent.
fn header(line: &str, place: &Place) -> Option<Entry> {
    let header: Value = serde_json::from_str(line).ok()?;
    let ours = header["type"] == "session" && header["gentleAgent"]["kind"] == place.kind;
    let started = header["timestamp"].as_str().and_then(parse_iso_ms);
    ours.then_some(Entry {
        id: header["id"].as_str()?.into(),
        cwd: header["cwd"].as_str().unwrap_or_default().into(),
        name: None,
        first: None,
        messages: 0,
        modified: started.unwrap_or_default(),
    })
}

/// The whole of it, as Pi sums up one of its own (`buildSessionInfo`).
fn read(file: &Path, place: &Place) -> Option<Entry> {
    let mut lines = BufReader::new(File::open(file).ok()?)
        .split(b'\n')
        .map_while(Result::ok);
    let mut entry = header(&String::from_utf8(lines.next()?).ok()?, place)?;
    let mut last = 0;
    for line in lines {
        let Ok(line) = serde_json::from_slice::<Value>(&line) else {
            continue;
        };
        if line["type"] == "session_info" {
            let name = line["name"].as_str().map(str::trim);
            entry.name = name.filter(|name| !name.is_empty()).map(Into::into);
        }
        if line["type"] != "message" {
            continue;
        }
        entry.messages += 1;
        let message = &line["message"];
        if message["role"] != "user" && message["role"] != "assistant" {
            continue;
        }
        last = last.max(message["timestamp"].as_i64().unwrap_or_default());
        if message["role"] == "user" && entry.first.is_none() {
            entry.first = Some(words(&message["content"])).filter(|text| !text.is_empty());
        }
    }
    if last > 0 {
        entry.modified = last;
    }
    Some(entry)
}

fn words(content: &Value) -> String {
    if let Some(text) = content.as_str() {
        return text.into();
    }
    let blocks = content.as_array().into_iter().flatten();
    let texts: Vec<_> = blocks.filter_map(|block| block["text"].as_str()).collect();
    texts.join(" ")
}

/// `text` on one line, with `…` where it was cut.
fn cut(text: &str) -> String {
    let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if text.encode_utf16().count() <= TEXT {
        return text;
    }
    let mut units = 0;
    let fits = text.chars().take_while(|letter| {
        units += letter.len_utf16();
        units < TEXT
    });
    let fits: String = fits.collect();
    format!("{}…", fits.trim_end())
}
