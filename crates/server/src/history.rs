//! Immutable attachment-local history. Only the index stays resident. The
//! backing file has no reopenable name and dies with the last open handle.
//! What a compaction left out of the agent's messages is paged too, each page
//! read from the session's file and kept when it is first asked for.
use std::collections::HashMap;
use std::fs::{File, OpenOptions};
use std::io::{Read as _, Seek as _, SeekFrom, Write as _};
use std::sync::{Arc, Mutex};

use anyhow::{Result, ensure};
use pi_rpc::remote::images::by_reference;
use pi_rpc::remote::relay;
use serde_json::{Value, json};

use crate::earlier::{self, Before};

pub const COUNT: usize = 50;
pub const BYTES: usize = 1024 * 1024;
const CHUNK: usize = 64 * 1024;
const IMAGE_WINDOW: usize = 64;

#[derive(Clone, Default)]
pub struct History(Arc<Mutex<Current>>);

#[derive(Default)]
struct Current {
    serial: u64,
    book: Option<Book>,
}

impl History {
    /// A snapshot uses the attachment serial (a fresh one when it wakes);
    /// later get_messages requests use increasing serials. A late reply
    /// cannot expire newer cursors. `file` is the session's conversation
    /// file, when known. Answers whether the pages go on into it.
    pub fn refresh(
        &self,
        serial: u64,
        file: Option<&str>,
        data: &mut Value,
    ) -> Result<bool, &'static str> {
        let mut current = self.0.lock().unwrap();
        if serial <= current.serial {
            return Err("history refresh superseded");
        }
        current.serial = serial;
        if let Some(messages) = data["messages"].as_array() {
            let before = file
                .filter(|_| earlier::compacted(messages))
                .and_then(|file| {
                    Before::open(file, messages).unwrap_or_else(|error| {
                        eprintln!("history: could not read the conversation file: {error}");
                        None
                    })
                });
            let goes_on = before.is_some();
            match Book::new(messages, before) {
                Ok(Some(mut book)) => {
                    let Ok(mut newest) = book.page(0) else {
                        data["historyError"] = json!("paging_unavailable");
                        return Ok(false);
                    };
                    data["messages"] = newest["messages"].take();
                    data["historyPage"] = newest["historyPage"].take();
                    current.book = Some(book);
                    return Ok(goes_on);
                }
                Ok(None) => current.book = None,
                Err(_) => data["historyError"] = json!("paging_unavailable"),
            }
        }
        Ok(false)
    }

    pub fn read(&self, command: &Value) -> Option<Value> {
        let mut current = self.0.lock().unwrap();
        let book = current.book.as_mut()?;
        match command["type"].as_str()? {
            "get_history_page" => {
                let (generation, index) = command["cursor"].as_str()?.split_once(':')?;
                if generation != book.generation {
                    return None;
                }
                book.page(index.parse().ok()?).ok()
            }
            "get_image" => {
                let &(position, len) = book.images.get(command["ref"].as_str()?)?;
                book.file.seek(SeekFrom::Start(position)).ok()?;
                let mut bytes = vec![0; len];
                book.file.read_exact(&mut bytes).ok()?;
                serde_json::from_slice(&bytes).ok()
            }
            "get_history_chunk" => book
                .chunk(command["ref"].as_str()?, command["offset"].as_u64()?)
                .ok(),
            _ => None,
        }
    }
}

struct Page {
    start: usize,
    position: u64,
    len: usize,
}

struct Fragment {
    position: u64,
    // Includes an end sentinel, never accepted as a start.
    offsets: Vec<u64>,
    text_bytes: u64,
    image_windows: Vec<(u64, usize)>,
}

struct Book {
    file: File,
    generation: String,
    total: usize,
    pages: Vec<Page>, // newest first, messages within a page oldest first
    fragments: HashMap<String, Fragment>,
    images: HashMap<String, (u64, usize)>,
    /// What was said before the oldest page.
    before: Option<Before>,
}

/// The messages one page takes, newest first.
struct Room {
    count: usize,
    bytes: usize,
}

impl Room {
    fn new() -> Self {
        Self {
            count: COUNT,
            bytes: BYTES - 2, // []
        }
    }

    /// Whether `message` fits too, taking its place.
    fn takes(&mut self, message: &Value) -> bool {
        if self.count == 0 {
            return false;
        }
        let Some(size) = relay::compact_len(message, self.bytes) else {
            return false;
        };
        self.count -= 1;
        self.bytes = (self.bytes - size).saturating_sub(1); // comma
        true
    }
}

/// Preserve unknown blocks as JSON, but never render embedded image bytes as text.
fn readable_json(value: &Value) -> Result<String> {
    fn strip_images(value: &mut Value) {
        match value {
            Value::Array(items) => items.iter_mut().for_each(strip_images),
            Value::Object(fields) => {
                if fields.get("type").is_some_and(|kind| kind == "image") {
                    fields.remove("data");
                }
                fields.values_mut().for_each(strip_images);
            }
            _ => {}
        }
    }
    let mut copy = value.clone();
    strip_images(&mut copy);
    Ok(serde_json::to_string(&copy)?)
}

impl Book {
    fn new(messages: &[Value], before: Option<Before>) -> Result<Option<Self>> {
        if before.is_none()
            && messages.len() <= COUNT
            && relay::compact_len(messages, BYTES).is_some()
        {
            return Ok(None);
        }
        let earlier = before.as_ref().map_or(0, |before| before.count);
        let mut book = Self {
            file: temporary()?,
            generation: crate::local::token()?,
            total: earlier + messages.len(),
            pages: Vec::new(),
            fragments: HashMap::new(),
            images: HashMap::new(),
            before,
        };
        let mut end = messages.len();
        while end > 0 {
            let mut start = end;
            let mut room = Room::new();
            while start > 0 && room.takes(&messages[start - 1]) {
                start -= 1;
            }
            if start == end {
                start -= 1;
                let placeholder = book.fragment(&messages[start])?;
                book.keep(earlier + start, &[placeholder])?;
            } else {
                book.keep(earlier + start, &messages[start..end])?;
            }
            end = start;
        }
        Ok(Some(book))
    }

    /// Add `messages`, the first of them message `start`, as the oldest page.
    fn keep(&mut self, start: usize, messages: &[Value]) -> Result<()> {
        let bytes = serde_json::to_vec(messages)?;
        ensure!(bytes.len() <= BYTES, "history metadata too large");
        let position = self.file.stream_position()?;
        self.file.write_all(&bytes)?;
        self.pages.push(Page {
            start,
            position,
            len: bytes.len(),
        });
        Ok(())
    }

    /// Read the page before the oldest one, message `end` on, from the
    /// session's file.
    fn read_before(&mut self, end: usize) -> Result<()> {
        let before = self
            .before
            .as_mut()
            .ok_or_else(|| anyhow::anyhow!("nothing before the first page"))?;
        let mut at = before.at;
        let mut room = Room::new();
        let mut messages = Vec::new();
        let mut large = None;
        while messages.len() < COUNT {
            let Some((entry, mut message)) = before.file.previous(at)? else {
                break;
            };
            by_reference(&mut message, &mut |_, _, _| {});
            if !room.takes(&message) {
                if messages.is_empty() {
                    at = entry;
                    large = Some(message);
                }
                break;
            }
            at = entry;
            messages.push(message);
        }
        self.file.seek(SeekFrom::End(0))?;
        if let Some(message) = large {
            messages.push(self.fragment(&message)?);
        }
        messages.reverse();
        let start = end.checked_sub(messages.len());
        let start = start.filter(|start| *start < end);
        self.keep(
            start.ok_or_else(|| anyhow::anyhow!("the conversation file changed"))?,
            &messages,
        )?;
        if let Some(before) = &mut self.before {
            before.at = at;
        }
        Ok(())
    }

    fn fragment(&mut self, message: &Value) -> Result<Value> {
        let reference = format!("{}:f{}", self.generation, self.fragments.len());
        let content = message.get("content").unwrap_or(&message["output"]);
        let mut images = Vec::new();
        let mut window_bytes = 2; // JSON array brackets
        let mut image_windows = Vec::new();
        for block in content
            .as_array()
            .into_iter()
            .flatten()
            .filter(|b| b["type"] == "image")
        {
            let key = if block["data"].is_string() {
                let key = format!("history:{}:{}", self.generation, self.images.len());
                let bytes = serde_json::to_vec(block)?;
                let location = (self.file.stream_position()?, bytes.len());
                self.images.insert(key.clone(), location);
                self.file.write_all(&bytes)?;
                key
            } else if let Some(key) = block["ref"].as_str() {
                key.to_owned()
            } else {
                continue;
            };
            // Keep opaque references intact. Split on serialized bytes as well
            // as count, since escaped external keys can dwarf host keys.
            let mime = block["mimeType"].as_str();
            let image = json!({"type":"image","mimeType":mime,"ref":key});
            let size = relay::compact_len(&image, CHUNK - 2)
                .ok_or_else(|| anyhow::anyhow!("history image reference exceeds chunk limit"))?;
            if images.len() == IMAGE_WINDOW
                || window_bytes + size + usize::from(!images.is_empty()) > CHUNK
            {
                image_windows.push(self.write_images(&images)?);
                images.clear();
                window_bytes = 2;
            }
            window_bytes += size + usize::from(!images.is_empty());
            images.push(image);
        }
        if !image_windows.is_empty() {
            image_windows.push(self.write_images(&images)?);
            images.clear();
        }
        let position = self.file.stream_position()?;
        let text = match content.as_str().filter(|s| !s.is_empty()) {
            Some(text) => std::borrow::Cow::Borrowed(text),
            None => {
                let mut text = String::new();
                for block in content.as_array().into_iter().flatten() {
                    if block["type"] == "image" {
                        continue;
                    }
                    if !text.is_empty() {
                        text.push('\n');
                    }
                    let plain = match block["type"].as_str() {
                        Some("text") => block["text"].as_str(),
                        Some("thinking") => block["thinking"].as_str(),
                        _ => block.as_str(),
                    };
                    if let Some(plain) = plain {
                        text.push_str(plain);
                    } else {
                        text.push_str(&readable_json(block)?);
                    }
                }
                if text.is_empty() && !images.is_empty() {
                    image_windows.push(self.write_images(&images)?);
                    images.clear();
                }
                if text.is_empty() && image_windows.is_empty() {
                    text = readable_json(message)?;
                }
                std::borrow::Cow::Owned(text)
            }
        };
        self.file.write_all(text.as_bytes())?;
        let mut offsets = vec![0];
        let mut offset = 0;
        while offset < text.len() {
            offset = text.floor_char_boundary((offset + CHUNK).min(text.len()));
            offsets.push(offset as u64);
        }
        // Pair each image window with a text chunk. Beyond EOF, one logical
        // offset per remaining window keeps both directions independently seekable.
        let tail = image_windows.len().saturating_sub(offsets.len() - 1);
        offsets.extend((1..=tail).map(|i| (text.len() + i) as u64));
        let last = offsets[offsets.len() - 2];
        self.fragments.insert(
            reference.clone(),
            Fragment {
                position,
                offsets,
                text_bytes: text.len() as u64,
                image_windows,
            },
        );
        let role = message["role"].as_str().unwrap_or("user");
        let mut placeholder = json!({"role":role,"content":"…","historyRef":reference,
            "toolCallId":message["toolCallId"],"toolName":message["toolName"],"isError":message["isError"],
            "customType":message["customType"],"display":message["display"],
            "command":message["command"],"exitCode":message["exitCode"],
            "historyBytes":text.len(),"historyLast":last});
        if tail > 0 {
            placeholder["historyImageTail"] = json!(tail);
        }
        if !images.is_empty() {
            placeholder["historyImages"] = Value::Array(images);
        }
        Ok(placeholder)
    }

    fn write_images(&mut self, images: &[Value]) -> Result<(u64, usize)> {
        let bytes = serde_json::to_vec(images)?;
        ensure!(bytes.len() <= CHUNK, "history image window too large");
        let position = self.file.stream_position()?;
        self.file.write_all(&bytes)?;
        Ok((position, bytes.len()))
    }

    fn page(&mut self, index: usize) -> Result<Value> {
        if index == self.pages.len()
            && let Some(end) = self.pages.last().map(|page| page.start)
            && end > 0
        {
            self.read_before(end).inspect_err(|error| {
                eprintln!("history: could not read an earlier page: {error:#}");
            })?;
        }
        let page = self
            .pages
            .get(index)
            .ok_or_else(|| anyhow::anyhow!("unknown history page"))?;
        let mut bytes = vec![0; page.len];
        self.file.seek(SeekFrom::Start(page.position))?;
        self.file.read_exact(&mut bytes)?;
        let cursor = |i: usize| format!("{}:{i}", self.generation);
        let mut data = json!({"historyPage":{"generation":self.generation,"start":page.start,"total":self.total,
            "before":(page.start>0).then(||cursor(index+1)),"after":index.checked_sub(1).map(cursor)}});
        data["messages"] = serde_json::from_slice(&bytes)?;
        Ok(data)
    }

    fn chunk(&mut self, reference: &str, start: u64) -> Result<Value> {
        let fragment = self
            .fragments
            .get(reference)
            .ok_or_else(|| anyhow::anyhow!("unknown history fragment"))?;
        let offsets = &fragment.offsets;
        let index = offsets
            .binary_search(&start)
            .map_err(|_| anyhow::anyhow!("invalid fragment start"))?;
        ensure!(index + 1 < offsets.len(), "past end of fragment");
        let end = offsets[index + 1];
        let mut bytes = vec![0; (end.min(fragment.text_bytes).saturating_sub(start)) as usize];
        if !bytes.is_empty() {
            self.file.seek(SeekFrom::Start(fragment.position + start))?;
            self.file.read_exact(&mut bytes)?;
        }
        let mut data = json!({"text":String::from_utf8(bytes)?,"start":start,"next":(index+2<offsets.len()).then_some(end),"previous":index.checked_sub(1).map(|i|offsets[i])});
        if let Some(&(position, len)) = fragment.image_windows.get(index) {
            let mut bytes = vec![0; len];
            self.file.seek(SeekFrom::Start(position))?;
            self.file.read_exact(&mut bytes)?;
            data["historyImages"] = serde_json::from_slice(&bytes)?;
        }
        Ok(data)
    }
}

fn temporary() -> Result<File> {
    let path = std::env::temp_dir().join(format!("gss-history-{}", crate::local::token()?));
    let mut options = OpenOptions::new();
    options.read(true).write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        options.mode(0o600);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt as _;
        options.share_mode(0).custom_flags(0x04000000); // FILE_FLAG_DELETE_ON_CLOSE
    }
    let file = options.open(&path)?;
    #[cfg(unix)]
    std::fs::remove_file(path)?;
    Ok(file)
}
