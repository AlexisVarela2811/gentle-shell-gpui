//! The agents a session's agent starts, as the app shows them: the activity
//! document (`gentle-agents.activity/v1`, read by `gentle_core::activity`) and
//! Desktop RPC's list.

use gentle_core::activity::{SCHEMA, is_active_status};
use serde_json::{Value, json};

use super::{now_ms, tools};

/// The most a thread keeps, and of each text: the document goes out whole
/// every time something changes.
const ITEMS: usize = 60;
const LETTERS: usize = 4000;

/// The worker that gentle-ai has a prompt say in its first line, for the
/// general agent that runs it.
const WORKER: &str = "ODD role: ";

/// What Gentle Shell calls the subagent that Claude or Antigravity calls
/// `kind` and starts with `prompt`, so that the same work has the same name
/// whoever runs it. One with no counterpart keeps its name, and a plugin's
/// goes without the plugin.
pub(super) fn role<'a>(kind: Option<&'a str>, prompt: Option<&str>) -> &'a str {
    let kind = kind.unwrap_or("general-purpose");
    let general = matches!(kind, "general-purpose" | "claude" | "self");
    let told = prompt
        .and_then(|prompt| prompt.lines().next()?.strip_prefix(WORKER))
        .filter(|_| general);
    match told.map_or(kind, str::trim) {
        "Explore" | "odd-explorer" | "research" => "gentle-ai-explore",
        "odd-verify" => "gentle-ai-verify",
        "odd-worker" => "gentle-ai-worker",
        _ if general => "gentle-ai-worker",
        _ => kind.strip_prefix("gentle-ai:").unwrap_or(kind),
    }
}

/// One subagent.
pub(super) struct Task {
    pub id: String,
    pub agent: String,
    pub label: Option<String>,
    pub prompt: Option<String>,
    /// `queued` (its turn hasn't come), `running`, `waiting` (for the user's
    /// answer), `completed`, `failed` or `cancelled`.
    pub status: &'static str,
    pub tokens: u64,
    /// In dollars, once it is known: never a guess.
    pub cost: Option<f64>,
    pub model: Option<String>,
    /// Why it failed, when that is known.
    pub error: Option<String>,
    /// We run it, for `run_agent`; the others are the agent's own.
    ours: bool,
    /// The call that started it was matched with it.
    linked: bool,
    created: i64,
    started: Option<i64>,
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
            cost: None,
            model: None,
            error: None,
            ours: false,
            linked: false,
            created: now_ms(),
            started: Some(now_ms()),
            ended: None,
            active_tool: None,
            turns: 0,
            tool_calls: 0,
            dropped: 0,
            items: Vec::new(),
        }
    }

    /// One we run, which waits for its turn.
    pub fn is_ours(&mut self) {
        self.ours = true;
        self.status = "queued";
        self.started = None;
    }

    /// Its turn came.
    pub fn start(&mut self) {
        self.status = "running";
        self.started = Some(now_ms());
    }

    fn push(&mut self, item: Value) {
        self.items.push(item);
        if self.items.len() > ITEMS {
            self.items.remove(0);
            self.dropped += 1;
        }
    }

    /// It said (`text`) or thought (`thinking`) something, or there is
    /// something to know of it (`note`).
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
        // One it was stopped at says no end of its own: it didn't go well.
        for item in &mut self.items {
            if item["running"] == true {
                item["running"] = json!(false);
                item["isError"] = json!(status != "completed");
            }
        }
    }

    /// What the card of the call that started it links to.
    pub fn details(&self) -> Value {
        let mut about = json!({"taskId": self.id, "agent": self.agent, "status": self.status});
        if let Some(error) = &self.error {
            about["error"] = json!(error);
        }
        json!({"gentleAgents": about})
    }

    /// As Desktop RPC lists it.
    pub fn listed(&self) -> Value {
        let mut entry = json!({"id": self.id, "agent": self.agent, "status": self.status,
            "lastStep": self.status, "turns": self.turns, "toolCalls": self.tool_calls,
            "usage": {"total": self.tokens, "cost": self.cost}});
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

    /// The ids of the agent's own at work, in the order they started.
    pub fn running(&self) -> Vec<String> {
        let own = self.tasks.iter().filter(|task| !task.ours);
        let running = own.filter(|task| is_active_status(task.status));
        running.map(|task| task.id.clone()).collect()
    }

    /// Whether `id` is one we run.
    pub fn is_ours(&self, id: &str) -> bool {
        self.tasks.iter().any(|task| task.id == id && task.ours)
    }

    /// The one of ours that a call of `tool`, one of Gentle's by the name it
    /// shows under, was about. No agent says which call of its is which of
    /// ours, so a start is matched by what it was told, each only once.
    pub fn of_call(&mut self, tool: &str, args: &Value) -> Option<&mut Task> {
        if tool != tools::RUN {
            return self
                .tasks
                .iter_mut()
                .find(|t| t.ours && args["task_id"] == t.id);
        }
        let trimmed = |key: &str| args[key].as_str().unwrap_or_default().trim();
        let (agent, prompt) = (trimmed("agent"), trimmed("prompt"));
        let task = self.tasks.iter_mut().find(|task| {
            let same = task.agent == agent && task.prompt.as_deref() == Some(prompt);
            task.ours && !task.linked && same
        })?;
        task.linked = true;
        Some(task)
    }

    pub fn list(&self) -> Value {
        json!({"agents": self.tasks.iter().map(Task::listed).collect::<Vec<_>>()})
    }

    pub fn activity(&self) -> Value {
        let count = |status: &str| self.tasks.iter().filter(|t| t.status == status).count();
        let (running, queued, waiting) = (count("running"), count("queued"), count("waiting"));
        let finished = self.tasks.len() - running - queued - waiting;
        let tasks: Vec<_> = self
            .tasks
            .iter()
            .map(|task| {
                let step = match &task.active_tool {
                    Some(tool) => format!("running {tool}"),
                    None => task.status.into(),
                };
                json!({"summary": {"id": task.id, "agent": task.agent, "label": task.label,
                    "prompt": task.prompt, "status": task.status, "createdAt": task.created,
                    "startedAt": task.started, "endedAt": task.ended, "lastStep": step,
                    "turns": task.turns, "toolCalls": task.tool_calls,
                    "error": task.error},
                    "thread": {"dropped": task.dropped, "items": task.items}})
            })
            .collect();
        json!({"schema": SCHEMA, "summary": {"running": running, "queued": queued,
            "waiting": waiting, "finished": finished}, "tasks": tasks})
    }
}

fn cut(text: &str) -> String {
    match text.char_indices().nth(LETTERS) {
        Some((at, _)) => format!("{}…", &text[..at]),
        None => text.into(),
    }
}

#[cfg(test)]
mod tests {
    use super::role;

    #[test]
    fn a_subagent_has_gentle_shells_name_for_its_work() {
        let verify = "ODD role: odd-verify\nRisk: item 3";
        for (kind, prompt, name) in [
            (Some("Explore"), "Find it", "gentle-ai-explore"),
            (Some("research"), "Find it", "gentle-ai-explore"),
            (Some("odd-explorer"), "Find it", "gentle-ai-explore"),
            (Some("odd-verify"), "Check it", "gentle-ai-verify"),
            (Some("general-purpose"), verify, "gentle-ai-verify"),
            (Some("self"), verify, "gentle-ai-verify"),
            (Some("claude"), "ODD role: odd-worker", "gentle-ai-worker"),
            (Some("general-purpose"), "Do it", "gentle-ai-worker"),
            (Some("self"), "Do it", "gentle-ai-worker"),
            (None, "Do it", "gentle-ai-worker"),
            // Only its first line says it, and only to a general agent.
            (None, "Say\nODD role: odd-verify", "gentle-ai-worker"),
            (Some("mine"), verify, "mine"),
            (Some("gentle-ai:review-risk"), "Review", "review-risk"),
            (Some("other:agent"), "Do it", "other:agent"),
            (Some("Plan"), "Plan it", "Plan"),
        ] {
            assert_eq!(role(kind, Some(prompt)), name, "{kind:?} {prompt:?}");
        }
    }
}
