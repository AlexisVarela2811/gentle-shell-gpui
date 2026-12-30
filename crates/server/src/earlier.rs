//! What a conversation said before the messages its agent holds, for a reader
//! scrolling up: read from the session's own file, a page at a time, without
//! asking the agent. A phone's page needs only the entry it ends before, so
//! it is the same for every attachment, and a compaction moves nothing; a
//! desktop's go on from [`Before`] in its [`crate::history`].

use std::fs::File;

use gentle_core::sessions::branch::earlier::Earlier;
use pi_rpc::remote::images::by_reference;
use pi_rpc::remote::relay;
use serde_json::{Value, json};

use crate::history::{BYTES, COUNT};

/// The longest cursor sent, or taken, in bytes.
pub const CURSOR_LIMIT: usize = 256;

/// Whether a compaction summarized what came before `messages`.
pub fn compacted(messages: &[Value]) -> bool {
    messages
        .iter()
        .any(|message| message["role"] == "compactionSummary")
}

/// What was said before the messages an agent holds, in its conversation file.
pub struct Before {
    pub file: Earlier<File>,
    /// The entry they start at.
    pub at: usize,
    /// How many messages are before it.
    pub count: usize,
}

impl Before {
    /// What the conversation in `file` said before `held`. `None` when that
    /// is nothing, or `file` isn't their conversation.
    pub fn open(file: &str, held: &[Value]) -> std::io::Result<Option<Self>> {
        let Some(mut file) = Earlier::open(File::open(file)?)? else {
            return Ok(None);
        };
        let start = file.start_of(held).map(str::to_string);
        let Some(at) = start.and_then(|start| file.position(&start)) else {
            return Ok(None);
        };
        let count = file.count(at);
        Ok((count > 0).then_some(Self { file, at, count }))
    }
}

/// Where to read what came before `shown`, what a snapshot sends of the
/// conversation in `file`. `None` when nothing did, or it can't be told.
pub fn cursor(file: &str, shown: &[Value]) -> Option<String> {
    let mut earlier = Earlier::open(File::open(file).ok()?).ok()??;
    // Quoted too: it takes the place kept for it in the snapshot.
    let cursor = earlier.start_of(shown)?;
    relay::compact_len(cursor, CURSOR_LIMIT + 2)?;
    Some(cursor.to_string())
}

/// The messages said before the entry `before` of the conversation in
/// `file`, oldest first, and where to go on from: at most [`COUNT`] of them
/// and [`BYTES`], their large images by reference (`get_image` finds them in
/// the same file).
pub fn page(file: &str, before: &str) -> Result<Value, String> {
    let unreadable = |error| format!("could not read the conversation: {error}");
    let mut earlier = File::open(file)
        .and_then(Earlier::open)
        .map_err(unreadable)?
        .ok_or("the conversation file is not one this server reads")?;
    let mut at = Some(before)
        .filter(|before| before.len() <= CURSOR_LIMIT)
        .and_then(|before| earlier.position(before))
        .ok_or("that place is not in this conversation")?;
    let mut messages = Vec::new();
    let mut remaining = BYTES - 2; // []
    let mut ended = false;
    while messages.len() < COUNT {
        let Some((entry, mut message)) = earlier.previous(at).map_err(unreadable)? else {
            // What is left was deleted: a cursor there would never move.
            ended = true;
            break;
        };
        by_reference(&mut message, &mut |_, _, _| {});
        let size = match relay::compact_len(&message, remaining) {
            Some(size) => size,
            None if messages.is_empty() => {
                message = shortened(message, remaining);
                remaining
            }
            None => break,
        };
        remaining = (remaining - size).saturating_sub(1); // comma
        messages.push(message);
        at = entry;
    }
    messages.reverse();
    let before = earlier.cursor(at).filter(|_| !ended);
    Ok(json!({"messages": messages, "historyBefore": before}))
}

/// `message`, larger than a whole page, with its long texts cut (each cut
/// ends in "…") and its inline images left out until it takes `limit` bytes.
fn shortened(mut message: Value, limit: usize) -> Value {
    fn cut(value: &mut Value, longest: usize) {
        match value {
            Value::String(text) if text.len() > longest => {
                text.truncate(text.floor_char_boundary(longest));
                text.push('…');
            }
            Value::Array(items) => items.iter_mut().for_each(|item| cut(item, longest)),
            Value::Object(fields) => {
                if fields.get("type").is_some_and(|kind| kind == "image") {
                    fields.remove("data");
                }
                fields.values_mut().for_each(|field| cut(field, longest));
            }
            _ => {}
        }
    }
    let mut longest = limit / 2;
    while longest >= CURSOR_LIMIT {
        cut(&mut message, longest);
        if relay::compact_len(&message, limit).is_some() {
            return message;
        }
        longest /= 2;
    }
    // Too many parts, not long ones: only what it was.
    json!({"role": message["role"], "toolCallId": message["toolCallId"],
        "toolName": message["toolName"], "isError": message["isError"], "content": "…"})
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The first message was deleted: nothing said is left before the next.
    #[test]
    fn a_conversation_whose_first_message_was_deleted_ends() {
        let said = |id: &str, parent: Value| {
            json!({"type": "message", "id": id, "parentId": parent,
                "message": {"role": "user", "content": id, "timestamp": 1}})
        };
        let lines = [
            json!({"type": "session", "version": 3, "id": "s1"}),
            said("e1", Value::Null),
            said("e2", json!("e1")),
            said("e3", json!("e2")),
            json!({"type": "context_edit", "id": "e4", "parentId": "e3", "targetId": "e1",
                "replacement": null}),
        ]
        .map(|line| format!("{line}\n"));
        let path =
            std::env::temp_dir().join(format!("gss-earlier-{}", crate::local::token().unwrap()));
        std::fs::write(&path, lines.concat()).unwrap();
        let read = page(path.to_str().unwrap(), "e3");
        std::fs::remove_file(&path).unwrap();
        let read = read.unwrap();
        assert_eq!(read["messages"].as_array().unwrap().len(), 1);
        assert_eq!(read["messages"][0]["content"], "e2");
        assert_eq!(read["historyBefore"], Value::Null);
    }

    #[test]
    fn a_message_over_a_page_is_cut_to_fit_keeping_what_it_is() {
        let call = json!({"type": "toolCall", "id": "c1", "name": "write",
            "arguments": {"path": "a.txt", "content": "\u{1}".repeat(BYTES)}});
        let image = json!({"type": "image", "mimeType": "image/png", "data": "A".repeat(200_000)});
        let message = json!({"role": "assistant", "content": [call, image]});
        let cut = shortened(message, BYTES);
        assert!(relay::compact_len(&cut, BYTES).is_some());
        assert_eq!(cut["content"][0]["id"], "c1");
        assert_eq!(cut["content"][0]["arguments"]["path"], "a.txt");
        let text = cut["content"][0]["arguments"]["content"].as_str().unwrap();
        assert!(text.ends_with('…'));
        assert_eq!(
            cut["content"][1],
            json!({"type": "image", "mimeType": "image/png"})
        );

        let parts = vec![json!({"type": "text", "text": "x"}); BYTES / 8];
        let message = json!({"role": "toolResult", "toolCallId": "c1", "content": parts});
        let cut = shortened(message, BYTES);
        assert_eq!(
            (&cut["toolCallId"], &cut["content"]),
            (&json!("c1"), &json!("…"))
        );
    }
}
