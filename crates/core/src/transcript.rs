//! Conversation state rebuilt from Pi session events. Pure data: the view
//! layer renders it and owns no protocol knowledge.

use serde_json::Value;

pub mod steps;

#[derive(Debug, Clone, PartialEq)]
pub enum Block {
    Text(String),
    Thinking(String),
    /// A tool call announced by the model; the matching [`Item::Tool`] shows it.
    ToolCall,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToolStatus {
    Running,
    Done,
    Failed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NoticeLevel {
    Info,
    Warning,
    Error,
}

/// An image in a user message or a tool's result (a page screenshot),
/// still base64-encoded as Pi stores it.
#[derive(Debug, Clone, PartialEq)]
pub struct UserImage {
    pub mime_type: String,
    pub data: std::sync::Arc<str>,
    /// [`image_key`] of `data`, computed once: the view's decode-cache key.
    pub key: u64,
    /// What the server named a large image by instead of sending it in the
    /// history (`data` is then empty): fetched with `get_image` when shown.
    pub reference: Option<std::sync::Arc<str>>,
}

impl UserImage {
    pub fn new(mime_type: impl Into<String>, data: std::sync::Arc<str>) -> Self {
        Self {
            mime_type: mime_type.into(),
            key: image_key(&data),
            data,
            reference: None,
        }
    }

    /// Pi's `ImageContent` block: `{"type":"image","data":…,"mimeType":…}`,
    /// or the server's `{"type":"image","ref":…,"mimeType":…}` for one it
    /// kept out of a history.
    fn parse(block: &Value) -> Option<Self> {
        if block["type"] != "image" {
            return None;
        }
        let mime_type = block["mimeType"].as_str().unwrap_or_default();
        if let Some(data) = block["data"].as_str() {
            return Some(Self::new(mime_type, data.into()));
        }
        let reference = block["ref"].as_str()?;
        Some(Self {
            mime_type: mime_type.into(),
            data: "".into(),
            key: image_key(reference),
            reference: Some(reference.into()),
        })
    }
}

/// A stable identity for base64 image data within this process.
pub fn image_key(data: &str) -> u64 {
    use std::hash::{DefaultHasher, Hash as _, Hasher as _};
    let mut hasher = DefaultHasher::new();
    data.hash(&mut hasher);
    hasher.finish()
}

/// One entry of a conversation: what you or the model wrote, a tool call
/// with its result, a `!command`, a notice or an extension message.
#[derive(Debug, Clone)]
pub enum Item {
    User {
        text: String,
        images: Vec<UserImage>,
    },
    Assistant {
        blocks: Vec<Block>,
        streaming: bool,
        error: Option<String>,
    },
    Tool {
        call_id: String,
        name: String,
        args: Value,
        status: ToolStatus,
        output: String,
        /// Pictures in the result (`browser` screenshots), shown in the card.
        images: Vec<UserImage>,
        details: Value,
        duration_ms: Option<u64>,
    },
    /// A `!command` run through RPC `bash`.
    Shell {
        command: String,
        output: String,
        exit_code: Option<i64>,
        running: bool,
    },
    Notice {
        level: NoticeLevel,
        text: String,
    },
    /// A visible extension message, e.g. `gentle-agents.result` (a helper's
    /// answer); `details` is the extension's display data.
    Custom {
        kind: String,
        text: String,
        details: Value,
    },
    /// What an extension command (`/gentle:doctor`) reported through
    /// `notify`, gathered into one result.
    CommandOutput {
        command: String,
        notices: Vec<(NoticeLevel, String)>,
    },
}

/// Whether a step starts open, from its kind and status: a failed tool
/// step does (its error is why you'd look at it), every other collapsible
/// step starts folded to its quiet one-line row. `None` for items that
/// never fold this way — `Shell` (what you ran yourself) keeps its output
/// visible, the generative-UI tool and its event cards are rendered by the
/// genui views as their own live cards (content, not collapsible steps),
/// and the other items are not steps.
pub fn step_open_by_default(item: &Item) -> Option<bool> {
    match item {
        Item::Tool { name, .. } if name == crate::genui::TOOL => None,
        Item::Tool { status, images, .. } => {
            Some(*status == ToolStatus::Failed || !images.is_empty())
        }
        Item::Custom { kind, .. } if kind == crate::genui::EVENT_MESSAGE => None,
        Item::Custom { .. } => Some(false),
        _ => None,
    }
}

/// Whether an assistant message shows anything to the user: text beyond
/// whitespace, thinking while `thinking` shows, an error — or it is still
/// streaming ("Working…"). A finished message that only announced tool
/// calls (or only thought, with thinking hidden) shows nothing: it renders
/// no row, and a run of steps flows across it as if it weren't there.
pub fn assistant_visible(item: &Item, thinking: bool) -> bool {
    match item {
        Item::Assistant {
            blocks,
            streaming,
            error,
        } => {
            *streaming
                || error.is_some()
                || blocks.iter().any(|b| match b {
                    Block::Text(text) => !text.trim().is_empty(),
                    Block::Thinking(text) => thinking && !text.trim().is_empty(),
                    Block::ToolCall => false,
                })
        }
        _ => true,
    }
}

/// Whether a step shows its quiet one-line row instead of its card: its
/// default ([`step_open_by_default`]) flipped once by the user's click
/// (`toggled`). Items that never fold this way always show their card.
pub fn step_folded(item: &Item, toggled: bool) -> bool {
    step_open_by_default(item).is_some_and(|open| open == toggled)
}

/// Token usage reported while the latest assistant message streams.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Usage {
    pub input: u64,
    pub output: u64,
    pub cache_read: u64,
    pub cache_write: u64,
    pub cost: f64,
}

pub struct Transcript {
    pub items: Vec<Item>,
    /// Index into `items` of the assistant message being streamed.
    streaming: Option<usize>,
    pub running: bool,
    pub last_usage: Option<Usage>,
    /// Changes not yet taken by the view: see [`Transcript::take_dirty`].
    dirty: Option<Dirty>,
    /// `!command` shells still running.
    running_shells: usize,
    /// Tool items still [`ToolStatus::Running`].
    running_tools: usize,
    /// The `timestamp` of the newest answer of the conversation just loaded,
    /// until another answer comes: its `message_end` may still be on its way.
    loaded_answer: Option<u64>,
}

impl Default for Transcript {
    /// A fresh transcript reports itself replaced, so views drop what they
    /// derived from the previous one.
    fn default() -> Self {
        Self {
            items: Vec::new(),
            streaming: None,
            running: false,
            last_usage: None,
            dirty: Some(Dirty {
                from: 0,
                reset: true,
            }),
            running_shells: 0,
            running_tools: 0,
            loaded_answer: None,
        }
    }
}

/// What changed in `items` since the view last looked: every item at
/// `from` or later may differ (or be new); earlier items are untouched.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Dirty {
    pub from: usize,
    /// The whole list was replaced; indices no longer name the same items.
    pub reset: bool,
}

/// What an applied event changed, for side effects the view performs.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Effects {
    pub settled: bool,
    /// A tool finished that may have changed the working tree.
    pub files_touched: bool,
}

impl Transcript {
    /// Take the changes since the last call (`None`: nothing changed).
    /// The assistant message being streamed, if any.
    pub fn streaming_item(&self) -> Option<usize> {
        self.streaming
    }

    pub fn take_dirty(&mut self) -> Option<Dirty> {
        self.dirty.take()
    }

    /// Report every item changed, without replacing them: what the view
    /// derives from them must be derived again (thinking shown or hidden).
    pub fn touch_all(&mut self) {
        self.touch(0);
    }

    /// Whether a `!command` shell is still running.
    pub fn shells_running(&self) -> bool {
        self.running_shells > 0
    }

    /// How many tool calls are still running.
    pub fn running_tools(&self) -> usize {
        self.running_tools
    }

    /// Item `ix` changed (or was added).
    fn touch(&mut self, ix: usize) {
        match &mut self.dirty {
            Some(dirty) => dirty.from = dirty.from.min(ix),
            None => {
                self.dirty = Some(Dirty {
                    from: ix,
                    reset: false,
                })
            }
        }
    }

    fn push(&mut self, item: Item) {
        self.touch(self.items.len());
        self.items.push(item);
    }

    pub fn apply(&mut self, event: &Value) -> Effects {
        let mut effects = Effects::default();
        let Some(kind) = event.get("type").and_then(Value::as_str) else {
            return effects;
        };
        match kind {
            "agent_start" => self.running = true,
            "agent_settled" => {
                self.running = false;
                self.close_stream();
                // Pi ends every tool, even on abort; one left running would
                // spin forever.
                self.settle_tools();
                effects.settled = true;
            }
            "message_start" => self.message_start(&event["message"]),
            "message_update" => {
                // Streaming updates often carry an empty usage; keep the
                // previous numbers until one reports output (or `message_end`).
                if let Some(usage) = parse_usage(&event["usage"]).filter(|u| u.output > 0) {
                    self.last_usage = Some(usage);
                }
                self.message_update(&event["assistantMessageEvent"]);
            }
            "message_end" => self.message_end(&event["message"]),
            // A call the history brought already ([`Self::resume`]).
            "tool_execution_start"
                if matches!(
                    self.tool_mut(&str_field(event, "toolCallId")),
                    Some((
                        _,
                        Item::Tool {
                            status: ToolStatus::Running,
                            ..
                        }
                    ))
                ) => {}
            "tool_execution_start" => {
                self.running_tools += 1;
                self.push(Item::Tool {
                    call_id: str_field(event, "toolCallId"),
                    name: str_field(event, "toolName"),
                    args: event["args"].clone(),
                    status: ToolStatus::Running,
                    output: String::new(),
                    images: Vec::new(),
                    details: Value::Null,
                    duration_ms: None,
                })
            }
            "tool_execution_update" => {
                let id = str_field(event, "toolCallId");
                if let Some((
                    ix,
                    Item::Tool {
                        name,
                        output,
                        details,
                        ..
                    },
                )) = self.tool_mut(&id)
                {
                    let partial = content_text(&event["partialResult"]["content"]);
                    let mut changed = *output != partial;
                    *output = partial;
                    // A gentle_ui review waiting for the user's decisions
                    // shows its surface while the call runs.
                    let shown = &event["partialResult"]["details"];
                    if name == crate::genui::TOOL && !shown.is_null() && *details != *shown {
                        *details = shown.clone();
                        changed = true;
                    }
                    if changed {
                        self.touch(ix);
                    }
                }
            }
            "tool_execution_end" => {
                let id = str_field(event, "toolCallId");
                let failed = event["isError"].as_bool().unwrap_or(false);
                if let Some((
                    ix,
                    Item::Tool {
                        name,
                        status,
                        output,
                        images,
                        details,
                        duration_ms,
                        ..
                    },
                )) = self.tool_mut(&id)
                {
                    let was_running = *status == ToolStatus::Running;
                    *status = if failed {
                        ToolStatus::Failed
                    } else {
                        ToolStatus::Done
                    };
                    *output = content_text(&event["result"]["content"]);
                    *images = content_images(&event["result"]["content"]);
                    *details = event["result"]["details"].clone();
                    *duration_ms = event["durationMs"].as_u64();
                    effects.files_touched = matches!(name.as_str(), "edit" | "write" | "bash");
                    if was_running {
                        self.running_tools = self.running_tools.saturating_sub(1);
                    }
                    self.touch(ix);
                }
            }
            "auto_retry_start" => {
                // The failed attempt before it reads differently once it is
                // retried (the view leaves explanations to the last word).
                self.touch(self.items.len().saturating_sub(1));
                self.notice(
                    NoticeLevel::Warning,
                    format!(
                        "Retrying ({}/{}): {}",
                        event["attempt"].as_u64().unwrap_or(0),
                        event["maxAttempts"].as_u64().unwrap_or(0),
                        event["errorMessage"].as_str().unwrap_or("provider error")
                    ),
                )
            }
            "auto_retry_end" if event["success"] == false => {
                self.touch(self.items.len().saturating_sub(1));
                self.notice(
                    NoticeLevel::Error,
                    event["finalError"]
                        .as_str()
                        .unwrap_or("Retries exhausted")
                        .to_string(),
                )
            }
            "compaction_start" => self.notice(NoticeLevel::Info, "Compacting context…".into()),
            "compaction_end" => {
                if let Some(error) = event["errorMessage"].as_str() {
                    let error = error.strip_prefix("Compaction failed: ").unwrap_or(error);
                    self.notice(NoticeLevel::Error, format!("Compaction failed: {error}"));
                } else if event["aborted"] == true {
                    self.notice(NoticeLevel::Info, "Compaction cancelled".into());
                } else if let Some(before) = event["result"]["tokensBefore"].as_u64() {
                    let text = match event["result"]["estimatedTokensAfter"].as_u64() {
                        Some(after) => format!(
                            "Context compacted from {} to ~{}",
                            format_tokens(before),
                            format_tokens(after)
                        ),
                        None => format!("Context compacted from {}", format_tokens(before)),
                    };
                    self.notice(NoticeLevel::Info, text);
                }
            }
            "extension_error" => self.notice(
                NoticeLevel::Error,
                format!(
                    "Extension error ({}): {}",
                    event["event"].as_str().unwrap_or("?"),
                    event["error"].as_str().unwrap_or("")
                ),
            ),
            _ => {}
        }
        effects
    }

    pub fn notice(&mut self, level: NoticeLevel, text: String) {
        self.push(Item::Notice { level, text });
    }

    /// Show or drop the notice `text`: one that says how things stand, not
    /// what happened, so it is there once or not at all.
    pub fn standing_notice(&mut self, level: NoticeLevel, text: String, stands: bool) {
        let is_it = |item: &Item| matches!(item, Item::Notice { text: said, .. } if *said == text);
        let Some(at) = self.items.iter().position(is_it) else {
            if stands {
                self.notice(level, text);
            }
            return;
        };
        if !stands {
            self.items.remove(at);
            self.streaming = self.streaming.map(|ix| ix - usize::from(ix > at));
            self.dirty = Some(Dirty {
                from: 0,
                reset: true,
            });
        }
    }

    /// An extension command's gathered `notify` output, as one result.
    pub fn command_output(&mut self, command: String, notices: Vec<(NoticeLevel, String)>) {
        self.push(Item::CommandOutput { command, notices });
    }

    /// Start a `!command` shell item and return its index.
    pub fn start_shell(&mut self, command: String) -> usize {
        self.running_shells += 1;
        self.push(Item::Shell {
            command,
            output: String::new(),
            exit_code: None,
            running: true,
        });
        self.items.len() - 1
    }

    pub fn shell_output(&mut self, index: usize, delta: &str) {
        if let Some(Item::Shell { output, .. }) = self.items.get_mut(index) {
            output.push_str(delta);
            // Trim only past twice the cap so appends stay amortized O(chunk).
            if output.len() > 2 * SHELL_OUTPUT_CAP {
                trim_shell_output(output);
            }
            self.touch(index);
        }
    }

    /// The backend went away mid-turn: nothing is streaming or running
    /// anymore, so nothing should keep animating.
    pub fn interrupt(&mut self) {
        self.running = false;
        self.close_stream();
        self.settle_tools();
        for ix in 0..self.items.len() {
            if let Item::Shell { running, .. } = &mut self.items[ix]
                && *running
            {
                *running = false;
                self.touch(ix);
            }
        }
        self.running_shells = 0;
    }

    /// Mark tools still running as failed.
    fn settle_tools(&mut self) {
        if self.running_tools == 0 {
            return;
        }
        for ix in 0..self.items.len() {
            if let Item::Tool { status, .. } = &mut self.items[ix]
                && *status == ToolStatus::Running
            {
                *status = ToolStatus::Failed;
                self.touch(ix);
            }
        }
        self.running_tools = 0;
    }

    pub fn reject_shell(&mut self, index: usize, error: String) {
        self.finish_shell(index, None, None);
        if let Some(Item::Shell {
            command, output, ..
        }) = self.items.get_mut(index)
        {
            let mut notices = Vec::new();
            if !output.is_empty() {
                notices.push((NoticeLevel::Info, std::mem::take(output)));
            }
            notices.push((NoticeLevel::Error, error));
            self.items[index] = Item::CommandOutput {
                command: std::mem::take(command),
                notices,
            };
        }
    }

    pub fn finish_shell(&mut self, index: usize, code: Option<i64>, final_output: Option<String>) {
        if let Some(Item::Shell {
            output,
            exit_code,
            running,
            ..
        }) = self.items.get_mut(index)
        {
            if *running {
                self.running_shells = self.running_shells.saturating_sub(1);
            }
            *running = false;
            *exit_code = code;
            if let Some(text) = final_output.filter(|_| output.is_empty()) {
                *output = text;
            }
            self.touch(index);
        }
    }

    /// Replace only the persisted prefix. Live tools and a streaming answer
    /// retain their identities even as the user loads earlier messages.
    pub fn replace_history(&mut self, old_len: usize, mut history: Transcript) {
        let start = old_len.min(self.items.len());
        // The events heard since say more of a call than its messages, read
        // while it was open.
        for old in &self.items[..start] {
            let Item::Tool {
                call_id, status, ..
            } = old
            else {
                continue;
            };
            if *status != ToolStatus::Failed
                && let Some((_, new)) = history.tool_mut(call_id)
                && matches!(new, Item::Tool { status, .. } if *status != ToolStatus::Done)
            {
                *new = old.clone();
            }
        }
        self.streaming = self
            .streaming
            .and_then(|ix| ix.checked_sub(start))
            .map(|ix| history.items.len() + ix);
        history.items.extend(self.items.drain(start..));
        self.items = history.items;
        self.dirty = Some(Dirty {
            from: 0,
            reset: true,
        });
    }

    /// Replace the conversation with persisted messages (`get_messages`).
    pub fn load_messages(&mut self, messages: &[Value]) {
        self.load_window(messages, false);
    }

    /// In a partial window a result can outlive its evicted call.
    pub fn load_window(&mut self, messages: &[Value], paged: bool) {
        self.items.clear();
        self.streaming = None;
        self.running_shells = 0;
        self.running_tools = 0;
        self.loaded_answer = None;
        self.dirty = Some(Dirty {
            from: 0,
            reset: true,
        });
        let mut results = std::collections::HashMap::new();
        let mut paired = std::collections::HashSet::new();
        for message in messages {
            if message["role"] == "toolResult" {
                if message["historyRef"].is_string() {
                    results
                        .entry(str_field(message, "toolCallId"))
                        .or_insert(message);
                    continue;
                }
                results.insert(str_field(message, "toolCallId"), message);
            }
        }
        for message in messages {
            match message["role"].as_str() {
                Some("user") => self.message_start(message),
                Some("assistant") => {
                    self.message_start(message);
                    self.message_end(message);
                    self.loaded_answer = message["timestamp"].as_u64();
                    for block in message["content"].as_array().into_iter().flatten() {
                        if block["type"] != "toolCall" {
                            continue;
                        }
                        let id = str_field(block, "id");
                        let result = results.get(&id);
                        if result.is_some_and(|r| paged || r["historyRef"].is_string()) {
                            paired.insert(id.clone());
                        }
                        let failed = result.is_some_and(|r| r["isError"] == true);
                        self.items.push(Item::Tool {
                            name: str_field(block, "name"),
                            args: block["arguments"].clone(),
                            status: match result {
                                None => ToolStatus::Failed,
                                Some(_) if failed => ToolStatus::Failed,
                                Some(_) => ToolStatus::Done,
                            },
                            output: result
                                .map(|r| content_text(&r["content"]))
                                .unwrap_or_default(),
                            images: result
                                .map(|r| content_images(&r["content"]))
                                .unwrap_or_default(),
                            details: result.map(|r| result_details(r)).unwrap_or_default(),
                            duration_ms: None,
                            call_id: id,
                        });
                    }
                }
                Some("toolResult") if paged || message["historyRef"].is_string() => {
                    let id = str_field(message, "toolCallId");
                    if paired.remove(&id) {
                        continue;
                    }
                    self.items.push(Item::Tool {
                        name: str_field(message, "toolName"),
                        args: Value::Null,
                        status: match message["isError"].as_bool() {
                            Some(true) => ToolStatus::Failed,
                            _ => ToolStatus::Done,
                        },
                        output: content_text(&message["content"]),
                        images: content_images(&message["content"]),
                        details: result_details(message),
                        duration_ms: None,
                        call_id: id,
                    });
                }
                Some("custom") => self.push_custom(message),
                Some("bashExecution") => self.items.push(Item::Shell {
                    command: str_field(message, "command"),
                    output: str_field(message, "output"),
                    exit_code: message["exitCode"].as_i64(),
                    running: false,
                }),
                _ => {}
            }
        }
    }

    /// The turn of the conversation just loaded from `messages` is running:
    /// the calls of its last answer with no result yet are at work, not cut.
    pub fn resume(&mut self, messages: &[Value]) {
        self.running = true;
        let Some(last) = messages.iter().rposition(|m| m["role"] == "assistant") else {
            return;
        };
        let calls = messages[last]["content"].as_array();
        for call in calls.into_iter().flatten() {
            let id = str_field(call, "id");
            let answered = messages[last..]
                .iter()
                .any(|m| m["role"] == "toolResult" && m["toolCallId"] == id.as_str());
            if call["type"] != "toolCall" || answered {
                continue;
            }
            if let Some((ix, Item::Tool { status, .. })) = self.tool_mut(&id)
                && *status == ToolStatus::Failed
            {
                *status = ToolStatus::Running;
                self.running_tools += 1;
                self.touch(ix);
            }
        }
    }

    fn message_start(&mut self, message: &Value) {
        match message["role"].as_str() {
            Some("user") => {
                let (text, images) = match &message["content"] {
                    Value::String(text) => (text.clone(), Vec::new()),
                    Value::Array(blocks) => (
                        content_text(&message["content"]),
                        blocks.iter().filter_map(UserImage::parse).collect(),
                    ),
                    _ => (String::new(), Vec::new()),
                };
                if images.is_empty() && is_agent_wake(&text) {
                    return;
                }
                self.push(Item::User { text, images });
            }
            Some("assistant") => {
                self.close_stream();
                self.start_answer(parse_blocks(&message["content"]));
            }
            _ => {}
        }
    }

    /// Show an answer being written, `blocks` so far; the events that follow
    /// go to it.
    fn start_answer(&mut self, blocks: Vec<Block>) -> usize {
        self.loaded_answer = None;
        self.push(Item::Assistant {
            blocks,
            streaming: true,
            error: None,
        });
        let index = self.items.len() - 1;
        self.streaming = Some(index);
        index
    }

    fn message_update(&mut self, update: &Value) {
        // Loaded mid-answer: Pi's `get_messages` leaves out the one still
        // being written, and its `message_start` came before the load.
        let stream_ix = match self.streaming {
            Some(index) => index,
            None => self.start_answer(Vec::new()),
        };
        let Some(Item::Assistant { blocks, .. }) = self.items.get_mut(stream_ix) else {
            return;
        };
        let index = update["contentIndex"].as_u64().unwrap_or(0) as usize;
        let ensure = |blocks: &mut Vec<Block>, block: Block| {
            while blocks.len() <= index {
                blocks.push(Block::ToolCall);
            }
            blocks[index] = block;
        };
        match update["type"].as_str() {
            Some("text_start") => ensure(blocks, Block::Text(String::new())),
            Some("thinking_start") => ensure(blocks, Block::Thinking(String::new())),
            Some("toolcall_start") => ensure(blocks, Block::ToolCall),
            Some("text_delta") => match blocks.get_mut(index) {
                Some(Block::Text(text)) => text.push_str(update["delta"].as_str().unwrap_or("")),
                _ => ensure(blocks, Block::Text(str_field(update, "delta"))),
            },
            Some("thinking_delta") => match blocks.get_mut(index) {
                Some(Block::Thinking(text)) => {
                    text.push_str(update["delta"].as_str().unwrap_or(""))
                }
                _ => ensure(blocks, Block::Thinking(str_field(update, "delta"))),
            },
            Some("text_end") => ensure(blocks, Block::Text(str_field(update, "content"))),
            Some("thinking_end") => ensure(blocks, Block::Thinking(str_field(update, "content"))),
            _ => {}
        }
        self.touch(stream_ix);
    }

    fn message_end(&mut self, message: &Value) {
        if message["role"] == "custom" {
            self.push_custom(message);
            return;
        }
        if message["role"] != "assistant" {
            return;
        }
        // Pi adds the finished answer to its messages before it writes this
        // event, so a load in between already has it.
        let loaded = self.loaded_answer.take();
        if loaded.is_some() && loaded == message["timestamp"].as_u64() {
            return;
        }
        // Loaded without it, after its last update: it is shown here.
        let index = match self.streaming {
            Some(index) => index,
            None => self.start_answer(Vec::new()),
        };
        self.streaming = None;
        if let Some(Item::Assistant {
            blocks,
            streaming,
            error,
        }) = self.items.get_mut(index)
        {
            *blocks = parse_blocks(&message["content"]);
            *streaming = false;
            *error = match message["stopReason"].as_str() {
                Some("error") => Some(
                    message["errorMessage"]
                        .as_str()
                        .unwrap_or("The provider returned an error")
                        .to_string(),
                ),
                Some("aborted") => Some("Aborted".into()),
                _ => None,
            };
            self.touch(index);
        }
        if let Some(usage) = parse_usage(&message["usage"]) {
            self.last_usage = Some(usage);
        }
    }

    fn push_custom(&mut self, message: &Value) {
        if message["display"] == false {
            return;
        }
        let text = content_text(&message["content"]);
        if text.trim().is_empty() {
            return;
        }
        self.push(Item::Custom {
            kind: str_field(message, "customType"),
            text,
            details: message["details"].clone(),
        });
    }

    fn close_stream(&mut self) {
        if let Some(index) = self.streaming.take()
            && let Some(Item::Assistant { streaming, .. }) = self.items.get_mut(index)
        {
            *streaming = false;
            self.touch(index);
        }
    }

    fn tool_mut(&mut self, id: &str) -> Option<(usize, &mut Item)> {
        self.items
            .iter_mut()
            .enumerate()
            .rev()
            .find(|(_, item)| matches!(item, Item::Tool { call_id, .. } if call_id == id))
    }
}

/// The record a loaded result keeps of the calls its tool made to others: none
/// of them is a message of the conversation. It goes with its `details`.
pub(crate) const NESTED_CALLS: &str = "nestedCalls";

fn result_details(message: &Value) -> Value {
    let mut details = message["details"].clone();
    let nested = &message[NESTED_CALLS];
    if nested.is_object() && (details.is_object() || details.is_null()) {
        details[NESTED_CALLS] = nested.clone();
    }
    details
}

fn parse_blocks(content: &Value) -> Vec<Block> {
    content
        .as_array()
        .into_iter()
        .flatten()
        .map(|block| match block["type"].as_str() {
            Some("text") => Block::Text(str_field(block, "text")),
            Some("thinking") => Block::Thinking(str_field(block, "thinking")),
            _ => Block::ToolCall,
        })
        .collect()
}

fn parse_usage(usage: &Value) -> Option<Usage> {
    let input = usage.get("input")?.as_u64()?;
    Some(Usage {
        input,
        output: usage["output"].as_u64().unwrap_or(0),
        cache_read: usage["cacheRead"].as_u64().unwrap_or(0),
        cache_write: usage["cacheWrite"].as_u64().unwrap_or(0),
        cost: usage["cost"]["total"].as_f64().unwrap_or(0.0),
    })
}

/// How much `!command` output a shell item keeps (its tail).
const SHELL_OUTPUT_CAP: usize = 256 * 1024;
/// First line of shell output whose head was dropped.
const SHELL_TRIMMED: &str = "[earlier output trimmed]\n";

/// Keep the last [`SHELL_OUTPUT_CAP`] bytes (on a char boundary), marked.
fn trim_shell_output(output: &mut String) {
    let body = output.strip_prefix(SHELL_TRIMMED).unwrap_or(output);
    let mut cut = output.len() - body.len() + body.len().saturating_sub(SHELL_OUTPUT_CAP);
    while !output.is_char_boundary(cut) {
        cut += 1;
    }
    output.replace_range(..cut, SHELL_TRIMMED);
}

/// The prompt Gentle Agents sends to wake an idle parent once a background
/// helper's answer is in the session (Claude Bridge only takes user turns).
/// Gentle Shell's own UI hides it; it was never written by the person.
const AGENT_WAKE: &str = "[System-generated Gentle Agents notification, not written by the user] Subagent output was delivered to this session above. Review it and continue.";

/// Whether a user message is that wake: [`AGENT_WAKE`] alone, or followed by
/// its session's identity, ` [gentle-agents wake: <uuid>]`.
pub fn is_agent_wake(text: &str) -> bool {
    let Some(rest) = text.strip_prefix(AGENT_WAKE) else {
        return false;
    };
    rest.is_empty()
        || rest
            .strip_prefix(" [gentle-agents wake: ")
            .and_then(|r| r.strip_suffix(']'))
            .is_some_and(|nonce| {
                nonce.len() == 36
                    && nonce.char_indices().all(|(i, c)| match i {
                        8 | 13 | 18 | 23 => c == '-',
                        _ => c.is_ascii_hexdigit(),
                    })
            })
}

/// Concatenate the text blocks of a tool result or user message.
pub fn content_text(content: &Value) -> String {
    match content {
        Value::String(text) => text.clone(),
        Value::Array(blocks) => blocks
            .iter()
            .filter_map(|b| b["text"].as_str())
            .collect::<Vec<_>>()
            .join("\n"),
        _ => String::new(),
    }
}

/// The image blocks of a tool result's `content`.
pub fn content_images(content: &Value) -> Vec<UserImage> {
    content
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(UserImage::parse)
        .collect()
}

pub fn str_field(value: &Value, key: &str) -> String {
    value[key].as_str().unwrap_or_default().to_string()
}

pub fn format_tokens(tokens: u64) -> String {
    match tokens {
        0..1_000 => tokens.to_string(),
        1_000..1_000_000 => format!("{:.1}k", tokens as f64 / 1e3).replace(".0k", "k"),
        _ => format!("{:.1}M", tokens as f64 / 1e6).replace(".0M", "M"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn an_image_the_server_sent_by_reference_is_kept_to_fetch() {
        let images = content_images(&json!([
            {"type": "image", "mimeType": "image/png", "ref": "ab12-300000"},
            {"type": "image", "mimeType": "image/png", "data": "iVBO"},
        ]));
        assert_eq!(images.len(), 2);
        assert_eq!(images[0].reference.as_deref(), Some("ab12-300000"));
        assert_eq!(images[0].mime_type, "image/png");
        assert!(images[0].data.is_empty());
        assert_eq!(images[1].reference, None);
        assert_eq!(&*images[1].data, "iVBO");
        assert_ne!(images[0].key, images[1].key);
    }

    #[test]
    fn the_agent_wake_is_not_a_user_message() {
        let wake =
            format!("{AGENT_WAKE} [gentle-agents wake: 44edcc0e-0c33-4c24-92ee-0bd7363ce726]");
        let mut t = Transcript::default();
        // Live, as the parent resumes.
        t.apply(&json!({"type":"message_start","message":{"role":"user","content":[{"type":"text","text":wake}]}}));
        t.apply(&json!({"type":"message_start","message":{"role":"user","content":AGENT_WAKE}}));
        assert!(t.items.is_empty());
        // Reloaded, around the helper's answer, which stays.
        t.load_messages(&[
            json!({"role":"custom","customType":"gentle-agents.result","content":"found 3 files","display":true}),
            json!({"role":"user","content":[{"type":"text","text":wake}]}),
        ]);
        assert!(matches!(&t.items[..], [Item::Custom { .. }]));
        // What a person writes, even quoting the wake, is theirs.
        for text in [
            format!("{AGENT_WAKE} why did this show up?"),
            format!("{AGENT_WAKE} [gentle-agents wake: not-a-nonce]"),
            format!("see: {wake}"),
        ] {
            let mut t = Transcript::default();
            t.apply(&json!({"type":"message_start","message":{"role":"user","content":text}}));
            assert_eq!(t.items.len(), 1, "{text}");
        }
    }

    #[test]
    fn a_textless_assistant_message_shows_nothing() {
        let assistant =
            |blocks: Vec<Block>, streaming: bool, error: Option<&str>| Item::Assistant {
                blocks,
                streaming,
                error: error.map(String::from),
            };
        // A message that only announced tool calls shows nothing.
        assert!(!assistant_visible(
            &assistant(vec![Block::ToolCall, Block::ToolCall], false, None),
            true
        ));
        // Whitespace text alone is no content either.
        assert!(!assistant_visible(
            &assistant(vec![Block::Text("  \n\t".into())], false, None),
            true
        ));
        // Text, thinking, an error and a live message all show.
        assert!(assistant_visible(
            &assistant(vec![Block::Text("hi".into())], false, None),
            true
        ));
        assert!(assistant_visible(
            &assistant(vec![Block::Thinking("hmm".into())], false, None),
            true
        ));
        // With thinking hidden, a message that only thought shows nothing;
        // one still streaming shows its working line.
        assert!(!assistant_visible(
            &assistant(vec![Block::Thinking("hmm".into())], false, None),
            false
        ));
        assert!(assistant_visible(
            &assistant(vec![Block::Thinking("hmm".into())], true, None),
            false
        ));
        assert!(assistant_visible(
            &assistant(vec![], false, Some("boom")),
            true
        ));
        assert!(assistant_visible(&assistant(vec![], true, None), true));
        // Anything else always shows.
        assert!(assistant_visible(
            &Item::User {
                text: "hi".into(),
                images: vec![],
            },
            true
        ));
    }

    #[test]
    fn a_step_shows_its_line_until_a_click_unfolds_it() {
        let tool = |status| Item::Tool {
            call_id: "a".into(),
            name: "bash".into(),
            args: json!({}),
            status,
            output: "out".into(),
            images: Vec::new(),
            details: json!({}),
            duration_ms: Some(10),
        };
        // A finished step is folded; a click unfolds it, another folds it.
        assert!(step_folded(&tool(ToolStatus::Done), false));
        assert!(!step_folded(&tool(ToolStatus::Done), true));
        // A failed step starts open; a click folds it.
        assert!(!step_folded(&tool(ToolStatus::Failed), false));
        assert!(step_folded(&tool(ToolStatus::Failed), true));
        // A helper card folds like a finished step.
        let helper = Item::Custom {
            kind: "gentle-agents.result".into(),
            text: "done".into(),
            details: json!({}),
        };
        assert!(step_folded(&helper, false));
        // What never folds stays open whatever the toggle says.
        let shell = Item::Shell {
            command: "ls".into(),
            output: String::new(),
            exit_code: Some(0),
            running: false,
        };
        assert!(!step_folded(&shell, false));
        assert!(!step_folded(&shell, true));
    }

    #[test]
    fn steps_open_by_default_only_when_failed() {
        let tool = |status| Item::Tool {
            call_id: "a".into(),
            name: "bash".into(),
            args: json!({}),
            status,
            output: String::new(),
            images: Vec::new(),
            details: json!({}),
            duration_ms: None,
        };
        // Running and done steps fold to their quiet line.
        assert_eq!(
            step_open_by_default(&tool(ToolStatus::Running)),
            Some(false)
        );
        assert_eq!(step_open_by_default(&tool(ToolStatus::Done)), Some(false));
        // A failed one starts open, so you see why it broke.
        assert_eq!(step_open_by_default(&tool(ToolStatus::Failed)), Some(true));
        // Helper cards fold; what you ran yourself keeps its output, and
        // the generative-UI cards stay as their own live views.
        assert_eq!(
            step_open_by_default(&Item::Custom {
                kind: "gentle-agents.result".into(),
                text: "done".into(),
                details: json!({}),
            }),
            Some(false)
        );
        assert_eq!(
            step_open_by_default(&Item::Tool {
                call_id: "g".into(),
                name: crate::genui::TOOL.into(),
                args: json!({}),
                status: ToolStatus::Done,
                output: String::new(),
                images: Vec::new(),
                details: json!({}),
                duration_ms: None,
            }),
            None
        );
        assert_eq!(
            step_open_by_default(&Item::Custom {
                kind: crate::genui::EVENT_MESSAGE.into(),
                text: String::new(),
                details: json!({}),
            }),
            None
        );
        assert_eq!(
            step_open_by_default(&Item::Shell {
                command: "ls".into(),
                output: String::new(),
                exit_code: Some(0),
                running: false,
            }),
            None
        );
        assert_eq!(
            step_open_by_default(&Item::Notice {
                level: NoticeLevel::Info,
                text: "hi".into(),
            }),
            None
        );
        assert_eq!(
            step_open_by_default(&Item::User {
                text: "hi".into(),
                images: vec![],
            }),
            None
        );
    }

    fn apply_all(t: &mut Transcript, events: &[Value]) -> Vec<Effects> {
        events.iter().map(|e| t.apply(e)).collect()
    }

    #[test]
    fn streaming_text_is_replaced_by_the_final_message() {
        let mut t = Transcript::default();
        apply_all(
            &mut t,
            &[
                json!({"type":"agent_start"}),
                json!({"type":"message_start","message":{"role":"user","content":"hi"}}),
                json!({"type":"message_start","message":{"role":"assistant","content":[]}}),
                json!({"type":"message_update","assistantMessageEvent":{"type":"thinking_start","contentIndex":0}}),
                json!({"type":"message_update","assistantMessageEvent":{"type":"thinking_delta","contentIndex":0,"delta":"hmm"}}),
                json!({"type":"message_update","assistantMessageEvent":{"type":"text_start","contentIndex":1}}),
                json!({"type":"message_update","usage":{"input":10,"output":2,"cost":{"total":0.5}},"assistantMessageEvent":{"type":"text_delta","contentIndex":1,"delta":"Hel"}}),
            ],
        );
        let Item::Assistant {
            blocks, streaming, ..
        } = &t.items[1]
        else {
            panic!()
        };
        assert!(*streaming);
        assert_eq!(
            blocks,
            &[Block::Thinking("hmm".into()), Block::Text("Hel".into())]
        );
        assert_eq!(t.last_usage.unwrap().input, 10);

        let effects = apply_all(
            &mut t,
            &[
                json!({"type":"message_end","message":{"role":"assistant","stopReason":"stop","content":[{"type":"thinking","thinking":"hmm."},{"type":"text","text":"Hello"}]}}),
                json!({"type":"agent_settled","aborted":false}),
            ],
        );
        let Item::Assistant {
            blocks,
            streaming,
            error,
        } = &t.items[1]
        else {
            panic!()
        };
        assert!(!*streaming && error.is_none());
        assert_eq!(
            blocks,
            &[Block::Thinking("hmm.".into()), Block::Text("Hello".into())]
        );
        assert!(effects[1].settled && !t.running);
    }

    #[test]
    fn tool_lifecycle_correlates_by_call_id() {
        let mut t = Transcript::default();
        apply_all(
            &mut t,
            &[
                json!({"type":"tool_execution_start","toolCallId":"a","toolName":"bash","args":{"command":"ls"}}),
                json!({"type":"tool_execution_start","toolCallId":"b","toolName":"read","args":{"path":"x"}}),
                json!({"type":"tool_execution_update","toolCallId":"a","partialResult":{"content":[{"type":"text","text":"par"}]}}),
            ],
        );
        let effects = t.apply(&json!({"type":"tool_execution_end","toolCallId":"a","toolName":"bash","isError":true,"durationMs":12,"result":{"content":[{"type":"text","text":"boom"}]}}));
        assert!(effects.files_touched);
        let Item::Tool {
            status,
            output,
            duration_ms,
            ..
        } = &t.items[0]
        else {
            panic!()
        };
        assert_eq!(
            (*status, output.as_str(), *duration_ms),
            (ToolStatus::Failed, "boom", Some(12))
        );
        let Item::Tool { status, .. } = &t.items[1] else {
            panic!()
        };
        assert_eq!(*status, ToolStatus::Running);
    }

    #[test]
    fn a_waiting_gentle_ui_call_shows_its_partial_details() {
        let mut t = Transcript::default();
        let surface = json!({"id": "r", "version": 1, "kind": "review", "title": "Review", "spec": {"files": []}});
        apply_all(
            &mut t,
            &[
                json!({"type":"tool_execution_start","toolCallId":"a","toolName":"gentle_ui","args":{"action":"show"}}),
                json!({"type":"tool_execution_start","toolCallId":"b","toolName":"bash","args":{"command":"ls"}}),
                json!({"type":"tool_execution_update","toolCallId":"a","partialResult":{"content":[{"type":"text","text":"waiting"}],"details":surface}}),
                json!({"type":"tool_execution_update","toolCallId":"b","partialResult":{"content":[],"details":{"x":1}}}),
            ],
        );
        let Item::Tool {
            status, details, ..
        } = &t.items[0]
        else {
            panic!()
        };
        assert_eq!((*status, details), (ToolStatus::Running, &surface));
        // Other tools keep their details for the end.
        let Item::Tool { details, .. } = &t.items[1] else {
            panic!()
        };
        assert!(details.is_null());
    }

    /// The items a client that loaded `messages` mid-turn shows after `events`.
    fn joined(messages: &[Value], events: &[Value]) -> Vec<Item> {
        let mut t = Transcript::default();
        t.load_messages(messages);
        apply_all(&mut t, events);
        assert_eq!(t.streaming_item(), None);
        t.items
    }

    /// A client that joins while an answer is being written gets a
    /// conversation without it, and never sees its `message_start` (#1504).
    #[test]
    fn an_answer_joined_midway_is_shown() {
        let asked = json!({"role":"user","content":"hi"});
        let end = json!({"type":"message_end","message":{"role":"assistant","timestamp":7,"stopReason":"stop","content":[{"type":"thinking","thinking":""},{"type":"text","text":"Hello"}]}});
        let update = json!({"type":"message_update","assistantMessageEvent":{"type":"text_delta","contentIndex":1,"delta":"lo"}});
        // Joined during its last words, and after them.
        for events in [vec![update, end.clone()], vec![end]] {
            let items = joined(std::slice::from_ref(&asked), &events);
            let [
                Item::User { .. },
                Item::Assistant {
                    blocks,
                    streaming: false,
                    error: None,
                },
            ] = &items[..]
            else {
                panic!("{items:?}")
            };
            assert_eq!(
                blocks,
                &[Block::Thinking(String::new()), Block::Text("Hello".into())]
            );
        }
    }

    /// Pi lists a finished answer before it writes its `message_end`.
    #[test]
    fn an_answer_loaded_before_its_end_is_shown_once() {
        let answer = |at: u64| json!({"role":"assistant","timestamp":at,"stopReason":"stop","content":[{"type":"text","text":"Done"}]});
        let end = |at: u64| json!({"type":"message_end","message":answer(at)});
        assert_eq!(joined(&[answer(7)], &[end(7)]).len(), 1);
        // The next answer may say the same, even in the same millisecond:
        // only one event ends the loaded one.
        assert_eq!(joined(&[answer(7)], &[end(7), end(9)]).len(), 2);
        assert_eq!(joined(&[answer(7)], &[end(7), end(7)]).len(), 2);
        // With no time to know it by, showing it is better than losing it.
        let mut untimed = end(7);
        untimed["message"]
            .as_object_mut()
            .unwrap()
            .remove("timestamp");
        assert_eq!(joined(&[], &[untimed]).len(), 1);
    }

    /// The calls of an answer follow it, once, whether the conversation was
    /// loaded before the answer ended or just after.
    #[test]
    fn an_answer_joined_midway_keeps_its_tool_calls_after_it() {
        let asked = json!({"role":"user","content":"hi"});
        let answer = json!({"role":"assistant","timestamp":7,"stopReason":"toolUse","content":[{"type":"text","text":"Looking"},{"type":"toolCall","id":"a","name":"read","arguments":{"path":"x"}}]});
        let events = [
            json!({"type":"message_end","message":answer}),
            json!({"type":"tool_execution_start","toolCallId":"a","toolName":"read","args":{"path":"x"}}),
            json!({"type":"tool_execution_end","toolCallId":"a","toolName":"read","isError":false,"result":{"content":[{"type":"text","text":"ok"}]}}),
        ];
        for messages in [vec![asked.clone()], vec![asked, answer]] {
            let mut t = Transcript::default();
            t.load_messages(&messages);
            t.resume(&messages);
            apply_all(&mut t, &events);
            assert!(
                matches!(
                    &t.items[..],
                    [
                        Item::User { .. },
                        Item::Assistant {
                            streaming: false,
                            ..
                        },
                        Item::Tool {
                            status: ToolStatus::Done,
                            ..
                        },
                    ]
                ),
                "{:?}",
                t.items
            );
            assert_eq!(t.running_tools(), 0);
        }
    }

    /// Stopped after the conversation was loaded, it shows what it got to say.
    #[test]
    fn an_answer_joined_midway_and_stopped_says_so() {
        let update = json!({"type":"message_update","assistantMessageEvent":{"type":"text_delta","contentIndex":0,"delta":"lf"}});
        let end = json!({"type":"message_end","message":{"role":"assistant","timestamp":7,"stopReason":"aborted","content":[{"type":"text","text":"Half"}]}});
        let settled = json!({"type":"agent_settled","aborted":true});
        for events in [
            vec![update, end.clone(), settled.clone()],
            vec![end, settled],
        ] {
            let items = joined(&[], &events);
            assert!(
                matches!(&items[..], [Item::Assistant { blocks, streaming: false, error: Some(error) }]
                    if blocks == &[Block::Text("Half".into())] && error == "Aborted"),
                "{items:?}"
            );
        }
    }

    #[test]
    fn empty_streaming_usage_keeps_the_previous_response() {
        let mut t = Transcript::default();
        // The previous response.
        t.apply(&json!({"type":"message_start","message":{"role":"assistant","content":[]}}));
        t.apply(&json!({"type":"message_end","message":{"role":"assistant","stopReason":"stop","content":[],"usage":{"input":5,"output":40}}}));

        t.apply(&json!({"type":"message_start","message":{"role":"assistant","content":[]}}));
        t.apply(&json!({"type":"message_update","usage":{"input":0,"output":0},"assistantMessageEvent":{"type":"text_start","contentIndex":0}}));
        assert_eq!(t.last_usage.map(|u| u.output), Some(40));

        t.apply(&json!({"type":"message_end","message":{"role":"assistant","stopReason":"stop","content":[],"usage":{"input":7,"output":12}}}));
        assert_eq!(t.last_usage.map(|u| (u.input, u.output)), Some((7, 12)));
    }

    #[test]
    fn provider_errors_surface_on_the_message() {
        let mut t = Transcript::default();
        t.apply(&json!({"type":"message_start","message":{"role":"assistant","content":[]}}));
        t.apply(&json!({"type":"message_end","message":{"role":"assistant","stopReason":"error","errorMessage":"No API key","content":[]}}));
        let Item::Assistant { error, .. } = &t.items[0] else {
            panic!()
        };
        assert_eq!(error.as_deref(), Some("No API key"));
    }

    #[test]
    fn history_pairs_tool_calls_with_results() {
        let mut t = Transcript::default();
        t.load_messages(&[json!({"role":"toolResult","toolCallId":"c1","content":"done"})]);
        assert!(t.items.is_empty());
        t.load_messages(&[
            json!({"role":"user","content":[{"type":"text","text":"go"},{"type":"image","data":"AAAA","mimeType":"image/png"}]}),
            json!({"role":"assistant","stopReason":"toolUse","content":[{"type":"text","text":"ok"},{"type":"toolCall","id":"c1","name":"edit","arguments":{"path":"a.rs"}}]}),
            json!({"role":"toolResult","toolCallId":"c1","toolName":"edit","isError":false,"content":[{"type":"text","text":"done"}],"details":{"diff":"+x"}}),
        ]);
        assert!(matches!(
            &t.items[0],
            Item::User { text, images } if text == "go"
                && images.len() == 1
                && images[0].mime_type == "image/png"
                && &*images[0].data == "AAAA"
                && images[0].key == image_key("AAAA")
        ));
        assert!(matches!(
            &t.items[1],
            Item::Assistant {
                streaming: false,
                ..
            }
        ));
        let Item::Tool {
            status,
            output,
            details,
            ..
        } = &t.items[2]
        else {
            panic!()
        };
        assert_eq!((*status, output.as_str()), (ToolStatus::Done, "done"));
        assert_eq!(details["diff"], "+x");
    }

    fn call(ids: &[&str]) -> Value {
        let calls: Vec<Value> = ids
            .iter()
            .map(|id| json!({"type":"toolCall","id":id,"name":"ask_user_question","arguments":{}}))
            .collect();
        json!({"role":"assistant","stopReason":"toolUse","content":calls})
    }

    fn statuses(t: &Transcript) -> Vec<(&str, ToolStatus)> {
        let tools = t.items.iter().filter_map(|item| match item {
            Item::Tool {
                call_id, status, ..
            } => Some((call_id.as_str(), *status)),
            _ => None,
        });
        tools.collect()
    }

    /// S47: loaded while its turn runs, a call with no result is still at
    /// work; one an earlier turn left without a result was cut.
    #[test]
    fn a_running_turn_loaded_from_history_keeps_its_open_calls_running() {
        use ToolStatus::{Done, Failed, Running};
        let messages = [
            json!({"role":"user","content":"go"}),
            call(&["cut"]),
            json!({"role":"user","content":"again"}),
            call(&["read", "ask"]),
            json!({"role":"toolResult","toolCallId":"read","isError":true,"content":[]}),
        ];
        let mut t = Transcript::default();
        t.load_messages(&messages);
        let cut = [("cut", Failed), ("read", Failed), ("ask", Failed)];
        assert_eq!(statuses(&t), cut, "with no turn running");
        t.resume(&messages);
        assert!(t.running);
        let open = [("cut", Failed), ("read", Failed), ("ask", Running)];
        assert_eq!(statuses(&t), open);
        assert_eq!(t.running_tools(), 1);
        // The start of a call the history brought adds no second row.
        t.apply(&json!({"type":"tool_execution_start","toolCallId":"ask","toolName":"ask_user_question","args":{}}));
        assert_eq!((statuses(&t).len(), t.running_tools()), (3, 1));
        t.apply(&json!({"type":"tool_execution_end","toolCallId":"ask","result":{"content":[]}}));
        assert_eq!(statuses(&t)[2], ("ask", Done));
        assert_eq!(t.running_tools(), 0);

        // The same messages read again (earlier ones loaded with them) are
        // from before the call ended.
        let mut again = Transcript::default();
        again.load_messages(&messages);
        t.replace_history(t.items.len(), again);
        assert_eq!(statuses(&t)[2], ("ask", Done));

        // The turn that ends with a call still open cut it.
        let mut t = Transcript::default();
        t.load_messages(&messages);
        t.resume(&messages);
        t.apply(&json!({"type":"agent_settled"}));
        assert_eq!(statuses(&t), cut);
    }

    #[test]
    fn visible_custom_messages_become_items() {
        let mut t = Transcript::default();
        t.apply(&json!({"type":"message_end","message":{"role":"custom","customType":"gentle-agents.result","content":"Explorer found 3 files","display":true,"details":{"gentleAgents":{"agent":"explorer","status":"completed"}}}}));
        t.apply(&json!({"type":"message_end","message":{"role":"custom","customType":"gentle-todo-state","content":"hidden","display":false}}));
        assert_eq!(t.items.len(), 1);
        assert!(matches!(&t.items[0], Item::Custom { kind, details, .. }
            if kind == "gentle-agents.result" && details["gentleAgents"]["agent"] == "explorer"));
    }

    #[test]
    fn token_formatting() {
        assert_eq!(format_tokens(999), "999");
        assert_eq!(format_tokens(200_000), "200k");
        assert_eq!(format_tokens(1_500), "1.5k");
        assert_eq!(format_tokens(1_000_000), "1M");
    }

    #[test]
    fn dirty_from_tracks_the_first_changed_item() {
        let mut t = Transcript::default();
        assert_eq!(
            t.take_dirty(),
            Some(Dirty {
                from: 0,
                reset: true
            })
        );
        assert_eq!(t.take_dirty(), None);

        apply_all(
            &mut t,
            &[
                json!({"type":"message_start","message":{"role":"user","content":"hi"}}),
                json!({"type":"tool_execution_start","toolCallId":"a","toolName":"bash","args":{}}),
                json!({"type":"message_start","message":{"role":"assistant","content":[]}}),
            ],
        );
        let first = Dirty {
            from: 0,
            reset: false,
        };
        assert_eq!(t.take_dirty(), Some(first));

        // Streaming only touches the streamed message.
        t.apply(&json!({"type":"message_update","assistantMessageEvent":{"type":"text_delta","contentIndex":0,"delta":"x"}}));
        assert_eq!(t.take_dirty().map(|d| d.from), Some(2));

        // A late tool update lowers the mark to the tool; later items stay included.
        t.apply(&json!({"type":"message_update","assistantMessageEvent":{"type":"text_delta","contentIndex":0,"delta":"y"}}));
        t.apply(&json!({"type":"tool_execution_update","toolCallId":"a","partialResult":{"content":[{"type":"text","text":"out"}]}}));
        assert_eq!(t.take_dirty().map(|d| d.from), Some(1));

        // Unknown events and updates for missing tools change nothing.
        t.apply(&json!({"type":"queue_update"}));
        t.apply(&json!({"type":"tool_execution_update","toolCallId":"zz","partialResult":{}}));
        assert_eq!(t.take_dirty(), None);

        t.notice(NoticeLevel::Info, "n".into());
        assert_eq!(t.take_dirty().map(|d| d.from), Some(3));

        t.load_messages(&[json!({"role":"user","content":"again"})]);
        assert_eq!(
            t.take_dirty(),
            Some(Dirty {
                from: 0,
                reset: true
            })
        );
    }

    #[test]
    fn running_counters_follow_tools_and_shells() {
        let mut t = Transcript::default();
        t.apply(
            &json!({"type":"tool_execution_start","toolCallId":"a","toolName":"bash","args":{}}),
        );
        t.apply(
            &json!({"type":"tool_execution_start","toolCallId":"b","toolName":"read","args":{}}),
        );
        assert_eq!(t.running_tools(), 2);
        t.apply(
            &json!({"type":"tool_execution_end","toolCallId":"a","toolName":"bash","result":{}}),
        );
        t.apply(
            &json!({"type":"tool_execution_end","toolCallId":"a","toolName":"bash","result":{}}),
        );
        assert_eq!(t.running_tools(), 1);

        let shell = t.start_shell("ls".into());
        assert!(t.shells_running());
        t.finish_shell(shell, Some(0), None);
        t.finish_shell(shell, Some(0), None);
        assert!(!t.shells_running());
    }

    #[test]
    fn interrupt_settles_stream_tools_and_shells() {
        let mut t = Transcript::default();
        apply_all(
            &mut t,
            &[
                json!({"type":"agent_start"}),
                json!({"type":"tool_execution_start","toolCallId":"a","toolName":"bash","args":{}}),
                json!({"type":"message_start","message":{"role":"assistant","content":[]}}),
            ],
        );
        let shell = t.start_shell("ls".into());
        t.take_dirty();
        t.interrupt();
        assert!(!t.running);
        assert_eq!(t.streaming_item(), None);
        assert_eq!(t.running_tools(), 0);
        assert!(!t.shells_running());
        assert!(matches!(
            t.items[0],
            Item::Tool {
                status: ToolStatus::Failed,
                ..
            }
        ));
        assert!(matches!(t.items[shell], Item::Shell { running: false, .. }));
        assert_eq!(t.take_dirty().map(|d| d.from), Some(0));
    }

    #[test]
    fn settled_turn_fails_tools_left_running() {
        let mut t = Transcript::default();
        t.apply(
            &json!({"type":"tool_execution_start","toolCallId":"a","toolName":"bash","args":{}}),
        );
        t.apply(&json!({"type":"agent_settled","aborted":true}));
        assert_eq!(t.running_tools(), 0);
        assert!(matches!(
            t.items[0],
            Item::Tool {
                status: ToolStatus::Failed,
                ..
            }
        ));
    }

    #[test]
    fn shell_output_keeps_a_bounded_tail_on_a_char_boundary() {
        let mut t = Transcript::default();
        let shell = t.start_shell("yes".into());
        let chunk = "é".repeat(1000) + "x";
        for _ in 0..1000 {
            t.shell_output(shell, &chunk);
        }
        t.shell_output(shell, "end");
        let Item::Shell { output, .. } = &t.items[shell] else {
            panic!()
        };
        assert!(output.len() <= 2 * SHELL_OUTPUT_CAP + SHELL_TRIMMED.len());
        assert!(output.starts_with(SHELL_TRIMMED));
        assert!(output.ends_with("xend"));
    }

    #[test]
    fn unchanged_partial_update_is_not_dirty() {
        let mut t = Transcript::default();
        let update = json!({"type":"tool_execution_update","toolCallId":"a","partialResult":{"content":[{"type":"text","text":"out"}]}});
        t.apply(
            &json!({"type":"tool_execution_start","toolCallId":"a","toolName":"bash","args":{}}),
        );
        t.apply(&update);
        t.take_dirty();
        t.apply(&update);
        assert_eq!(t.take_dirty(), None);
    }
}
