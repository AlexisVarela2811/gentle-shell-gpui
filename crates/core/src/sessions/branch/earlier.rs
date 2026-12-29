//! What a session said before the messages its `get_messages` holds: after a
//! compaction those start at its summary, while the file keeps everything.
//!
//! Only a line's links are kept in memory, so reading back a long
//! conversation costs one pass over its file and the messages asked for.

use std::collections::HashMap;
use std::io::{self, BufRead as _, BufReader, Read, Seek, SeekFrom};

use serde::Deserialize;
use serde::de::{Deserializer, IgnoredAny};
use serde_json::Value;

use super::{active_path, edited, entry_messages, is_header, stamp, truthy};

/// The active branch of a session file, read back message by message.
pub struct Earlier<R> {
    file: R,
    /// From the root to the file's last entry.
    path: Vec<Entry>,
    /// The latest `context_edit` of each entry, by the entry's id.
    edits: HashMap<String, usize>,
}

/// What places an entry on its branch, and where its line is.
#[derive(Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Entry {
    #[serde(rename = "type")]
    kind: String,
    id: Option<String>,
    parent_id: Option<String>,
    timestamp: Option<Value>,
    first_kept_entry_id: Option<String>,
    target_id: Option<String>,
    /// Whether a `context_edit` removes its target (a `null` replacement).
    #[serde(default, rename = "replacement", deserialize_with = "is_null")]
    removes: bool,
    /// Whether it has a summary: a branch left without one says nothing.
    #[serde(default, rename = "summary", deserialize_with = "is_truthy")]
    summarized: bool,
    message: Option<Head>,
    #[serde(skip)]
    start: u64,
    #[serde(skip)]
    len: usize,
}

#[derive(Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Head {
    role: Option<String>,
    timestamp: Option<Value>,
    tool_call_id: Option<String>,
}

fn is_null<'de, D: Deserializer<'de>>(value: D) -> Result<bool, D::Error> {
    Ok(Option::<IgnoredAny>::deserialize(value)?.is_none())
}

fn is_truthy<'de, D: Deserializer<'de>>(value: D) -> Result<bool, D::Error> {
    Ok(truthy(&Value::deserialize(value)?))
}

impl Entry {
    /// Whether it is something said. A compaction isn't: what it summarized
    /// is on the branch before it.
    fn speaks(&self) -> bool {
        match self.kind.as_str() {
            "message" => self
                .message
                .as_ref()
                .and_then(|message| message.role.as_deref())
                .is_some_and(|role| role != "system"),
            "custom_message" => true,
            "branch_summary" => self.summarized,
            _ => false,
        }
    }

    /// Whether `message` is the one this entry holds. A message without a
    /// time can't be told from another.
    fn holds(&self, message: &Value) -> bool {
        if !message["timestamp"].is_number() {
            return false;
        }
        let role = match (self.kind.as_str(), &self.message) {
            ("message", Some(head)) => {
                return message["role"].as_str() == head.role.as_deref()
                    && message["toolCallId"].as_str() == head.tool_call_id.as_deref()
                    && Some(&message["timestamp"]) == head.timestamp.as_ref();
            }
            ("custom_message", _) => "custom",
            ("branch_summary", _) => "branchSummary",
            _ => return false,
        };
        message["role"] == role && message["timestamp"] == stamp(self.timestamp.as_ref())
    }
}

impl<R: Read + Seek> Earlier<R> {
    /// The branch `file` ends on. `None` when it isn't a session in the
    /// current format, or its entries loop.
    pub fn open(file: R) -> io::Result<Option<Self>> {
        let mut reader = BufReader::new(file);
        let (mut line, mut start) = (Vec::new(), 0);
        let mut header = false;
        let mut entries = Vec::new();
        loop {
            line.clear();
            let len = reader.read_until(b'\n', &mut line)?;
            if len == 0 {
                break;
            }
            if !header {
                if let Ok(first) = serde_json::from_slice::<Value>(&line) {
                    if !is_header(&first) {
                        return Ok(None);
                    }
                    header = true;
                }
            } else if let Ok(mut entry) = serde_json::from_slice::<Entry>(&line)
                && entry.kind != "session"
            {
                (entry.start, entry.len) = (start, len);
                entries.push(entry);
            }
            start += len as u64;
        }
        if !header {
            return Ok(None);
        }
        let path = active_path(&entries, |entry| {
            (entry.id.as_deref(), entry.parent_id.as_deref())
        });
        let Some(path) = path else {
            return Ok(None);
        };
        let path: Vec<Entry> = path.into_iter().cloned().collect();
        let edits = path
            .iter()
            .enumerate()
            .filter(|(_, entry)| entry.kind == "context_edit")
            .filter_map(|(ix, entry)| Some((entry.target_id.clone()?, ix)))
            .collect();
        Ok(Some(Self {
            file: reader.into_inner(),
            path,
            edits,
        }))
    }

    /// The entry the conversation `shown` starts at, as `get_messages` lists
    /// it or its newest part: what comes before it on the branch isn't
    /// shown. `None` when nothing does, or `shown` isn't on this branch.
    pub fn start_of(&mut self, shown: &[Value]) -> Option<&str> {
        let mut unknown = 0;
        for message in shown.iter().filter(|message| message["role"] != "system") {
            if message["role"] == "compactionSummary" {
                let at = self.path.iter().rposition(|entry| {
                    entry.kind == "compaction"
                        && stamp(entry.timestamp.as_ref()) == message["timestamp"]
                })?;
                let kept = self.path[at].first_kept_entry_id.as_deref();
                let kept = kept.and_then(|id| self.position(id));
                return self.cursor(kept.filter(|kept| *kept < at).unwrap_or(at));
            }
            let Some(mut at) = self.path.iter().rposition(|entry| entry.holds(message)) else {
                // An extension's message is stamped again when it is saved:
                // counted back from the next one.
                unknown += 1;
                continue;
            };
            for _ in 0..unknown {
                at = self.previous(at).ok()??.0;
            }
            return self.cursor(at);
        }
        None
    }

    /// Where the entry `id` is on the branch.
    pub fn position(&self, id: &str) -> Option<usize> {
        self.path
            .iter()
            .position(|entry| entry.id.as_deref() == Some(id))
    }

    /// The id of the entry at `at` when something was said before it: what
    /// to ask for next.
    pub fn cursor(&self, at: usize) -> Option<&str> {
        let earlier = self.path[..at].iter().any(Entry::speaks);
        self.path[at].id.as_deref().filter(|_| earlier)
    }

    /// How many messages [`Self::previous`] reads back from the entry at
    /// `at`, told without reading them.
    pub fn count(&self, at: usize) -> usize {
        (0..at).filter(|ix| self.says(*ix)).count()
    }

    /// Whether the entry at `ix` is something said and not deleted since.
    fn says(&self, ix: usize) -> bool {
        let entry = &self.path[ix];
        let edit = self.edits.get(entry.id.as_deref().unwrap_or_default());
        entry.speaks() && !edit.is_some_and(|edit| self.path[*edit].removes)
    }

    /// The last message said before the entry at `at`, and where it is.
    pub fn previous(&mut self, at: usize) -> io::Result<Option<(usize, Value)>> {
        for ix in (0..at).rev() {
            if !self.says(ix) {
                continue;
            }
            let id = self.path[ix].id.as_deref().unwrap_or_default();
            let edit = match self.edits.get(id).copied() {
                Some(edit) => Some(self.read(edit)?),
                None => None,
            };
            let messages = edited(entry_messages(&self.read(ix)?), edit.as_ref());
            if let Some(message) = messages.into_iter().next() {
                return Ok(Some((ix, message)));
            }
        }
        Ok(None)
    }

    fn read(&mut self, at: usize) -> io::Result<Value> {
        let mut line = vec![0; self.path[at].len];
        self.file.seek(SeekFrom::Start(self.path[at].start))?;
        self.file.read_exact(&mut line)?;
        Ok(serde_json::from_str(&String::from_utf8_lossy(&line)).unwrap_or_default())
    }
}

#[cfg(test)]
mod tests {
    use std::io::Cursor;

    use serde_json::{Value, json};

    use super::super::messages;
    use super::Earlier;

    fn file(entries: &[Value]) -> String {
        let header = json!({"type": "session", "version": 3, "id": "s1"});
        std::iter::once(&header)
            .chain(entries)
            .map(|line| format!("{line}\n"))
            .collect()
    }

    /// Entry `n`, a message that says its own id, after `parent`.
    fn said(n: u64, parent: Option<u64>) -> Value {
        json!({"type": "message", "id": format!("e{n}"), "parentId": parent.map(|p| format!("e{p}")),
            "message": {"role": if n % 2 == 1 { "user" } else { "assistant" },
                "content": [{"type": "text", "text": format!("e{n}")}], "timestamp": n}})
    }

    fn compaction(n: u64, kept: u64) -> Value {
        json!({"type": "compaction", "id": format!("e{n}"), "parentId": format!("e{}", n - 1),
            "summary": format!("up to e{kept}"), "firstKeptEntryId": format!("e{kept}"),
            "timestamp": format!("2026-01-01T00:00:{n:02}.000Z")})
    }

    fn open(text: &str) -> Earlier<Cursor<&[u8]>> {
        Earlier::open(Cursor::new(text.as_bytes()))
            .unwrap()
            .unwrap()
    }

    /// Everything said before `cursor`, oldest first.
    fn before(earlier: &mut Earlier<Cursor<&[u8]>>, cursor: &str) -> Vec<String> {
        let mut at = earlier.position(cursor).unwrap();
        let mut texts = Vec::new();
        while let Some((ix, message)) = earlier.previous(at).unwrap() {
            texts.push(text_of(&message));
            at = ix;
        }
        texts.reverse();
        texts
    }

    fn text_of(message: &Value) -> String {
        let text = message["content"][0]["text"].as_str();
        text.unwrap_or_default().to_string()
    }

    fn twice_compacted() -> Vec<Value> {
        vec![
            said(1, None),
            said(2, Some(1)),
            said(3, Some(2)),
            compaction(4, 3),
            said(5, Some(4)),
            said(6, Some(5)),
            said(7, Some(6)),
            compaction(8, 6),
            said(9, Some(8)),
        ]
    }

    #[test]
    fn everything_before_two_compactions_is_read_back_once() {
        let text = file(&twice_compacted());
        let shown = messages(&text).unwrap();
        let mut earlier = open(&text);
        let cursor = earlier.start_of(&shown).unwrap().to_string();
        assert_eq!(cursor, "e6", "the first entry the last compaction kept");
        let mut all = before(&mut earlier, &cursor);
        assert_eq!(all, ["e1", "e2", "e3", "e5"]);
        all.extend(shown[1..].iter().map(text_of));
        assert_eq!(all, ["e1", "e2", "e3", "e5", "e6", "e7", "e9"]);
    }

    #[test]
    fn a_later_compaction_moves_nothing_shown_before_it() {
        let mut entries = twice_compacted();
        let shown = messages(&file(&entries)).unwrap();
        entries.extend([said(10, Some(9)), compaction(11, 10)]);
        let text = file(&entries);
        let mut earlier = open(&text);
        let cursor = earlier.start_of(&shown).unwrap().to_string();
        assert_eq!(cursor, "e6");
        assert_eq!(before(&mut earlier, &cursor), ["e1", "e2", "e3", "e5"]);
    }

    #[test]
    fn a_compaction_that_kept_nothing_starts_at_itself() {
        // Pi names the compaction itself when it keeps nothing.
        let text = file(&[
            said(1, None),
            said(2, Some(1)),
            compaction(3, 3),
            said(4, Some(3)),
        ]);
        let shown = messages(&text).unwrap();
        let mut earlier = open(&text);
        let cursor = earlier.start_of(&shown).unwrap().to_string();
        assert_eq!(cursor, "e3");
        assert_eq!(before(&mut earlier, &cursor), ["e1", "e2"]);
    }

    #[test]
    fn only_the_branch_the_file_ends_on_is_read() {
        let text = file(&[
            said(1, None),
            said(2, Some(1)),
            said(3, Some(2)),
            // Went back to e1 and on from there.
            json!({"type": "branch_summary", "id": "e4", "parentId": "e1", "summary": "tried"}),
            said(5, Some(4)),
            said(6, Some(5)),
            compaction(7, 6),
        ]);
        let shown = messages(&text).unwrap();
        let mut earlier = open(&text);
        assert_eq!(earlier.position("e3"), None, "on the branch left behind");
        let cursor = earlier.start_of(&shown).unwrap().to_string();
        assert_eq!(before(&mut earlier, &cursor), ["e1", "", "e5"]);
        assert_eq!(earlier.count(earlier.position(&cursor).unwrap()), 3);
        assert_eq!(earlier.cursor(1), Some("e4"));
        assert_eq!(earlier.cursor(0), None, "nothing before the first");
    }

    #[test]
    fn a_conversation_cut_to_its_newest_messages_starts_where_it_was_cut() {
        let mut entries: Vec<Value> = (1..=5).map(|n| said(n, (n > 1).then(|| n - 1))).collect();
        // Persisted a moment after the agent stamped its own copy.
        entries[3] = json!({"type": "custom_message", "id": "e4", "parentId": "e3",
            "customType": "note", "content": "x", "timestamp": "2026-01-01T00:00:04.001Z"});
        let text = file(&entries);
        let shown = messages(&text).unwrap();
        let mut earlier = open(&text);
        assert_eq!(earlier.start_of(&shown), None, "nothing is missing");
        assert_eq!(earlier.start_of(&shown[2..]), Some("e3"));
        let mut live = shown.clone();
        live[3]["timestamp"] = json!(4);
        assert_eq!(earlier.start_of(&live[3..]), Some("e4"), "by the next one");
        assert_eq!(earlier.start_of(&[json!({"role": "user"})]), None);
        // A deleted message between them isn't the one before.
        entries.insert(4, said(6, Some(4)));
        entries[5]["parentId"] = json!("e6");
        entries.push(
            json!({"type": "context_edit", "id": "e7", "parentId": "e5", "targetId": "e6",
            "replacement": null}),
        );
        let text = file(&entries);
        assert_eq!(open(&text).start_of(&live[3..]), Some("e4"));
    }

    #[test]
    fn edits_apply_and_what_is_not_conversation_is_passed_over() {
        let text = file(&[
            json!({"type": "message", "id": "e0", "parentId": null, "message": {"role": "system", "content": "s"}}),
            said(1, Some(0)),
            said(2, Some(1)),
            said(3, Some(2)),
            json!({"type": "context_edit", "id": "e4", "parentId": "e3", "targetId": "e1", "replacement": {"content": [{"type": "text", "text": "short"}]}}),
            json!({"type": "context_edit", "id": "e5", "parentId": "e4", "targetId": "e2", "replacement": null}),
            json!({"type": "branch_summary", "id": "e6", "parentId": "e5", "summary": ""}),
            compaction(7, 7),
        ]);
        let mut earlier = open(&text);
        assert_eq!(before(&mut earlier, "e7"), ["short", "e3"]);
        assert_eq!(earlier.count(earlier.position("e7").unwrap()), 2);
        assert_eq!(earlier.cursor(1), None, "a system prompt is not shown");
    }

    #[test]
    fn only_a_current_session_that_ends_is_read() {
        let open = |text: &str| Earlier::open(Cursor::new(text.as_bytes().to_vec())).unwrap();
        assert!(open("").is_none());
        assert!(open(&said(1, None).to_string()).is_none());
        assert!(open(r#"{"type":"session","version":2,"id":"s1"}"#).is_none());
        assert!(open(&file(&[said(1, Some(2)), said(2, Some(1))])).is_none());
    }
}
