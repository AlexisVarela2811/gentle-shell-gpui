//! The agents a session's agent starts, as the app shows them: the activity
//! document (`gentle-agents.activity/v1`, read by `gentle_core::activity`) and
//! Desktop RPC's list.

use gentle_core::activity::{SCHEMA, is_active_status};
use serde_json::{Value, json};

use super::now_ms;

/// The most a thread keeps, and of each text: the document goes out whole
/// every time something changes.
const ITEMS: usize = 60;
const LETTERS: usize = 4000;

/// One subagent.
pub(super) struct Task {
    pub id: String,
    pub agent: String,
    pub label: Option<String>,
    pub prompt: Option<String>,
    /// `running`, `completed`, `failed` or `cancelled`.
    pub status: &'static str,
    pub tokens: u64,
    pub model: Option<String>,
    started: i64,
    ended: Option<i64>,
    active_tool: Option<String>,
    turns: u64,
    tool_calls: u64,
    dropped: u64,
    /// Thread items as the activity document has them, a tool's with its `id`.
    items: Vec<Value>,
}

impl Task {
    pub fn new(id: &str, agent: &str, label: Option<&str>, prompt: Option<&str>) -> Self {
        Self {
            id: id.into(),
            agent: agent.into(),
            label: label.map(Into::into),
            prompt: prompt.map(Into::into),
            status: "running",
            tokens: 0,
            model: None,
            started: now_ms(),
            ended: None,
            active_tool: None,
            turns: 0,
            tool_calls: 0,
            dropped: 0,
            items: Vec::new(),
        }
    }

    fn push(&mut self, item: Value) {
        self.items.push(item);
        if self.items.len() > ITEMS {
            self.items.remove(0);
            self.dropped += 1;
        }
    }

    /// It said (`text`) or thought (`thinking`) something.
    pub fn say(&mut self, kind: &str, text: &str) {
        if !text.is_empty() {
            self.turns += u64::from(kind == "text");
            self.push(json!({"kind": kind, "text": cut(text)}));
        }
    }

    pub fn tool_start(&mut self, id: &str, name: &str, args: &Value) {
        self.tool_calls += 1;
        self.active_tool = Some(name.into());
        self.push(
            json!({"kind": "tool", "id": id, "name": name, "args": args.to_string(),
            "running": true, "isError": false}),
        );
    }

    pub fn tool_end(&mut self, id: &str, output: &str, is_error: bool) {
        self.active_tool = None;
        if let Some(item) = self.items.iter_mut().find(|item| item["id"] == id) {
            item["running"] = json!(false);
            item["isError"] = json!(is_error);
            item["output"] = json!(cut(output));
        }
    }

    pub fn end(&mut self, status: &'static str) {
        self.status = status;
        self.active_tool = None;
        self.ended = Some(now_ms());
    }

    /// What the card of the call that started it links to.
    pub fn details(&self) -> Value {
        json!({"gentleAgents": {"taskId": self.id, "agent": self.agent, "status": self.status}})
    }

    /// As Desktop RPC lists it.
    pub fn listed(&self) -> Value {
        let mut entry = json!({"id": self.id, "agent": self.agent, "status": self.status,
            "lastStep": self.status, "turns": self.turns, "toolCalls": self.tool_calls,
            "usage": {"total": self.tokens, "cost": 0}});
        if let Some(model) = &self.model {
            entry["model"] = json!(model);
        }
        if let Some(tool) = &self.active_tool {
            entry["activeTool"] = json!(tool);
        }
        entry
    }
}

#[derive(Default)]
pub(super) struct Subagents {
    tasks: Vec<Task>,
}

impl Subagents {
    pub fn add(&mut self, task: Task) {
        self.tasks.push(task);
    }

    pub fn get(&mut self, id: &str) -> Option<&mut Task> {
        self.tasks.iter_mut().find(|task| task.id == id)
    }

    /// The ids of those at work, in the order they started.
    pub fn running(&self) -> Vec<String> {
        let running = self.tasks.iter().filter(|t| is_active_status(t.status));
        running.map(|task| task.id.clone()).collect()
    }

    pub fn list(&self) -> Value {
        json!({"agents": self.tasks.iter().map(Task::listed).collect::<Vec<_>>()})
    }

    pub fn activity(&self) -> Value {
        let running = self.running().len();
        let tasks: Vec<_> = self
            .tasks
            .iter()
            .map(|task| {
                let step = match &task.active_tool {
                    Some(tool) => format!("running {tool}"),
                    None => task.status.into(),
                };
                json!({"summary": {"id": task.id, "agent": task.agent, "label": task.label,
                    "prompt": task.prompt, "status": task.status, "createdAt": task.started,
                    "startedAt": task.started, "endedAt": task.ended, "lastStep": step,
                    "turns": task.turns, "toolCalls": task.tool_calls, "error": null},
                    "thread": {"dropped": task.dropped, "items": task.items}})
            })
            .collect();
        json!({"schema": SCHEMA, "summary": {"running": running, "queued": 0, "waiting": 0,
            "finished": self.tasks.len() - running}, "tasks": tasks})
    }
}

fn cut(text: &str) -> String {
    match text.char_indices().nth(LETTERS) {
        Some((at, _)) => format!("{}…", &text[..at]),
        None => text.into(),
    }
}
