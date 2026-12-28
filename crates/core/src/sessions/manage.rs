//! Renaming and deleting a saved session the way Pi's own session picker
//! (`/resume` in the terminal) does, so the terminal and the app see the same
//! names and the same remaining sessions.
//!
//! - **Rename.** Pi opens the file (`SessionManager.open`) and appends one
//!   `session_info` entry (`appendSessionInfo`): a fresh 8-hex `id` no entry
//!   of the file uses, `parentId` the id of the file's last entry (the leaf Pi
//!   loads), the time, and the name with its line breaks folded. The latest
//!   such entry names the session.
//! - **Delete.** Pi moves the file to the trash, and refuses the session it
//!   is running. A session runs anywhere Gentle Shell runs, so the guard here
//!   also counts the tabs that show it and every live Gentle Shell publishing
//!   a desktop snapshot (`<agent>/desktop/sessions/*.json`) for it.

use std::collections::HashSet;

use serde::Deserialize;
use serde_json::{Value, json};

/// A session's new name as Pi stores it: each run of line breaks becomes one
/// space and the ends are trimmed (`appendSessionInfo`). `None` for a blank
/// name, which Pi's picker does not save.
pub fn clean_name(raw: &str) -> Option<String> {
    let mut name = String::with_capacity(raw.len());
    let mut chars = raw.chars().peekable();
    while let Some(c) = chars.next() {
        if matches!(c, '\r' | '\n') {
            while chars.next_if(|c| matches!(c, '\r' | '\n')).is_some() {}
            name.push(' ');
        } else {
            name.push(c);
        }
    }
    let name = name.trim();
    (!name.is_empty()).then(|| name.to_string())
}

/// The file does not start with a session header, so Pi would not open it.
#[derive(Debug, PartialEq, Eq)]
pub struct NotASession;

/// One JSONL line, as far as Pi's loader looks at it to place a new entry.
#[derive(Deserialize)]
struct Placed {
    #[serde(rename = "type")]
    kind: Option<String>,
    id: Option<Value>,
}

/// What to append to a session file so that `name` (already
/// [`clean_name`]d) names it: the `session_info` entry Pi's
/// `appendSessionInfo` writes, as one line, after the `\n` Pi's loader adds
/// first when the file does not end with one. `lines` are the file's lines
/// (split on `\n`; blank and malformed ones are skipped, as Pi does),
/// `timestamp` is `toISOString()`'s form, and `fresh_id` gives candidate ids
/// (8 hex characters, like Pi's) until one no entry uses.
pub fn session_info_append<I, S>(
    lines: I,
    ends_with_newline: bool,
    name: &str,
    timestamp: &str,
    mut fresh_id: impl FnMut() -> String,
) -> Result<String, NotASession>
where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    let mut header = false;
    let mut ids = HashSet::new();
    let mut leaf: Option<String> = None;
    for line in lines {
        let line = line.as_ref();
        if line.trim().is_empty() {
            continue;
        }
        let Ok(entry) = serde_json::from_str::<Placed>(line) else {
            continue;
        };
        let is_header = entry.kind.as_deref() == Some("session");
        if !header {
            // Pi's loader: the first entry it parses is the header, or the
            // file is not a session.
            if !is_header || !entry.id.as_ref().is_some_and(Value::is_string) {
                return Err(NotASession);
            }
            header = true;
            continue;
        }
        if is_header {
            continue;
        }
        // Every later entry moves Pi's leaf, even one without an id (a
        // version 1 file, which Pi migrates on its next load).
        leaf = entry.id.and_then(|id| id.as_str().map(str::to_string));
        if let Some(id) = &leaf {
            ids.insert(id.clone());
        }
    }
    if !header {
        return Err(NotASession);
    }
    // Pi tries 100 short ids, then settles for a full UUID.
    let id = (0..100)
        .map(|_| fresh_id())
        .find(|id| !ids.contains(id))
        .unwrap_or_else(|| (0..4).map(|_| fresh_id()).collect());
    // Pi's key order (`JSON.stringify` of the entry it builds).
    let entry = json!({
        "type": "session_info",
        "id": id,
        "parentId": leaf,
        "timestamp": timestamp,
        "name": name,
    });
    let mut text = String::new();
    if !ends_with_newline {
        text.push('\n');
    }
    text.push_str(&entry.to_string());
    text.push('\n');
    Ok(text)
}

/// Who publishes a desktop snapshot for a session.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Publisher {
    /// The Gentle Shell process with this pid.
    Pid(u32),
    /// The snapshot names no usable pid: nothing proves it gone.
    Unknown,
}

/// The publisher of a Gentle Shell desktop snapshot
/// (`gentle-shell.desktop-feed/v1`) when it is session `session_id`'s;
/// `None` for another session's and for text that is not a snapshot.
pub fn feed_publisher(snapshot: &str, session_id: &str) -> Option<Publisher> {
    let value: Value = serde_json::from_str(snapshot).ok()?;
    let identity = value.get("identity")?;
    if identity.get("sessionId")?.as_str()? != session_id {
        return None;
    }
    Some(
        match identity
            .get("pid")
            .and_then(Value::as_u64)
            .and_then(|pid| u32::try_from(pid).ok())
            .filter(|&pid| pid > 0)
        {
            Some(pid) => Publisher::Pid(pid),
            None => Publisher::Unknown,
        },
    )
}

/// Why a session cannot be deleted now.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DeleteBlocker {
    /// A tab of this window shows it (running or waiting to resume it).
    OpenInTab,
    /// A Gentle Shell somewhere (a terminal, another app) runs it.
    Running,
    /// This computer's server keeps it, on another agent than Gentle Shell.
    OnServer,
}

/// Whether deleting a session would pull it from under someone: a tab that
/// shows it, or a snapshot publisher that `gone` cannot prove has exited (a
/// crashed session leaves its snapshot behind until the next start sweeps
/// it).
pub fn delete_blocker(
    open_in_tab: bool,
    publishers: &[Publisher],
    gone: impl Fn(u32) -> bool,
) -> Option<DeleteBlocker> {
    if open_in_tab {
        return Some(DeleteBlocker::OpenInTab);
    }
    publishers
        .iter()
        .any(|publisher| match publisher {
            Publisher::Pid(pid) => !gone(*pid),
            Publisher::Unknown => true,
        })
        .then_some(DeleteBlocker::Running)
}

#[cfg(test)]
mod tests {
    use super::*;

    const HEADER: &str = r#"{"type":"session","version":3,"id":"s1","timestamp":"2024-12-03T14:00:00.000Z","cwd":"/w"}"#;
    const USER: &str = r#"{"type":"message","id":"a1","parentId":null,"timestamp":"2024-12-03T14:00:01.000Z","message":{"role":"user","content":"hi"}}"#;
    const REPLY: &str = r#"{"type":"message","id":"b2","parentId":"a1","timestamp":"2024-12-03T14:00:02.000Z","message":{"role":"assistant","content":[]}}"#;
    const TS: &str = "2024-12-03T14:35:00.000Z";

    fn ids(list: &[&str]) -> impl FnMut() -> String {
        let mut list: Vec<String> = list.iter().map(|s| s.to_string()).collect();
        list.reverse();
        move || list.pop().expect("enough candidate ids")
    }

    #[test]
    fn names_fold_line_breaks_and_blank_ones_are_not_saved() {
        assert_eq!(
            clean_name("  Refactor auth  ").as_deref(),
            Some("Refactor auth")
        );
        assert_eq!(
            clean_name("one\r\n\ntwo\rthree").as_deref(),
            Some("one two three")
        );
        assert_eq!(clean_name("\n tail \n").as_deref(), Some("tail"));
        assert_eq!(clean_name(" \r\n\t"), None);
        assert_eq!(clean_name(""), None);
    }

    #[test]
    fn the_entry_is_the_one_pi_appends_under_the_leaf() {
        let text = session_info_append(
            [HEADER, USER, REPLY, ""],
            true,
            "Refactor auth",
            TS,
            ids(&["c3d4e5f6"]),
        )
        .unwrap();
        assert_eq!(
            text,
            "{\"type\":\"session_info\",\"id\":\"c3d4e5f6\",\"parentId\":\"b2\",\
             \"timestamp\":\"2024-12-03T14:35:00.000Z\",\"name\":\"Refactor auth\"}\n"
        );
    }

    #[test]
    fn a_name_is_json_escaped_inside_its_one_line() {
        let text =
            session_info_append([HEADER], true, "say \"hi\" \\ ✓", TS, ids(&["0a0b0c0d"])).unwrap();
        assert_eq!(text.matches('\n').count(), 1);
        let entry: Value = serde_json::from_str(text.trim_end()).unwrap();
        assert_eq!(entry["name"], "say \"hi\" \\ ✓");
        // Nothing but the header: the new entry is a root, as in Pi.
        assert_eq!(entry["parentId"], Value::Null);
    }

    #[test]
    fn an_unterminated_last_line_gets_the_newline_pi_adds_first() {
        let text = session_info_append([HEADER, USER], false, "n", TS, ids(&["11112222"])).unwrap();
        assert!(text.starts_with("\n{\"type\":\"session_info\""));
        assert!(text.ends_with("}\n"));
    }

    #[test]
    fn a_used_id_is_never_reused() {
        let text = session_info_append(
            [HEADER, USER, REPLY],
            true,
            "n",
            TS,
            ids(&["a1", "b2", "f00dcafe"]),
        )
        .unwrap();
        assert!(text.contains("\"id\":\"f00dcafe\""));
    }

    #[test]
    fn the_leaf_skips_malformed_lines_and_later_headers() {
        let text = session_info_append(
            [HEADER, USER, "{not json", REPLY, "   ", HEADER],
            true,
            "n",
            TS,
            ids(&["12345678"]),
        )
        .unwrap();
        assert!(text.contains("\"parentId\":\"b2\""));
        // An earlier name is just another entry: the new one goes under it.
        let named =
            r#"{"type":"session_info","id":"c3","parentId":"b2","timestamp":"x","name":"Old"}"#;
        let text =
            session_info_append([HEADER, USER, REPLY, named], true, "n", TS, ids(&["9"])).unwrap();
        assert!(text.contains("\"parentId\":\"c3\""));
    }

    #[test]
    fn files_pi_would_not_open_are_refused() {
        let refuse =
            |lines: &[&str]| session_info_append(lines.iter().copied(), true, "n", TS, ids(&["1"]));
        assert_eq!(refuse(&[]), Err(NotASession));
        assert_eq!(refuse(&["", "  "]), Err(NotASession));
        assert_eq!(refuse(&[USER, HEADER]), Err(NotASession));
        assert_eq!(refuse(&[r#"{"type":"session","id":7}"#]), Err(NotASession));
        // Malformed lines before the header are skipped, as Pi does.
        assert!(refuse(&["garbage", HEADER]).is_ok());
    }

    #[test]
    fn a_snapshot_names_its_session_and_publisher() {
        let snapshot = |id: &str, pid: &str| {
            format!(
                r#"{{"schema":"gentle-shell.desktop-feed/v1","identity":{{"sessionId":"{id}","sessionFile":"/s/x.jsonl","pid":{pid}}}}}"#
            )
        };
        assert_eq!(
            feed_publisher(&snapshot("s1", "4242"), "s1"),
            Some(Publisher::Pid(4242))
        );
        assert_eq!(feed_publisher(&snapshot("s2", "4242"), "s1"), None);
        assert_eq!(
            feed_publisher(&snapshot("s1", "null"), "s1"),
            Some(Publisher::Unknown)
        );
        assert_eq!(
            feed_publisher(&snapshot("s1", "0"), "s1"),
            Some(Publisher::Unknown)
        );
        assert_eq!(
            feed_publisher(&snapshot("s1", "-5"), "s1"),
            Some(Publisher::Unknown)
        );
        assert_eq!(feed_publisher("{half", "s1"), None);
        assert_eq!(feed_publisher(r#"{"identity":{}}"#, "s1"), None);
    }

    #[test]
    fn a_session_is_deleted_only_when_nothing_runs_or_shows_it() {
        let gone = |pid: u32| pid == 1;
        assert_eq!(delete_blocker(false, &[], gone), None);
        assert_eq!(delete_blocker(false, &[Publisher::Pid(1)], gone), None);
        assert_eq!(
            delete_blocker(false, &[Publisher::Pid(1), Publisher::Pid(2)], gone),
            Some(DeleteBlocker::Running)
        );
        assert_eq!(
            delete_blocker(false, &[Publisher::Unknown], |_| true),
            Some(DeleteBlocker::Running)
        );
        assert_eq!(
            delete_blocker(true, &[], gone),
            Some(DeleteBlocker::OpenInTab)
        );
        assert_eq!(
            delete_blocker(true, &[Publisher::Pid(2)], gone),
            Some(DeleteBlocker::OpenInTab)
        );
    }
}
