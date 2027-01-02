//! Tool results in the shape Pi's cards read, for any agent.

use serde_json::{Value, json};

/// The name `run_agent` shows under: Gentle Shell's, which is what the app,
/// the hub and the phone know a subagent's start by.
pub(super) const RUN: &str = "subagent_run";

pub(super) const RUN_AGENT: &str = "run_agent";
pub(super) const WAIT_AGENT: &str = "wait_agent";
pub(super) const CANCEL_AGENT: &str = "cancel_agent";

/// Gentle's own tools, each with the name it shows under. These are the only
/// ones that need no permission.
///
/// The ones of the tools host show and ask the user by themselves. None runs a
/// program, and Gentle Design writes only under the project's `design`, which
/// can be a link to elsewhere: gentle-pi follows it.
const GENTLE: [(&str, &str); 12] = [
    (RUN_AGENT, RUN),
    (WAIT_AGENT, "subagent_result"),
    (CANCEL_AGENT, "subagent_cancel"),
    ("gentle_ui", "gentle_ui"),
    ("gentle_design", "gentle_design"),
    ("gentle_design_comments", "gentle_design_comments"),
    ("ask_user_choice", "ask_user_choice"),
    ("ask_user_question", "ask_user_question"),
    ("orchestrator_session_id", "orchestrator_session_id"),
    ("orchestrator_list", "orchestrator_list"),
    ("orchestrator_consult", "orchestrator_consult"),
    ("orchestrator_send_message", "orchestrator_send_message"),
];

/// The details of a `todo` result: `tasks`, each with the id that Gentle Shell
/// needs to go on with the list.
pub(super) fn todo_details(mut tasks: Vec<Value>) -> Value {
    for (at, task) in tasks.iter_mut().enumerate() {
        task["id"] = json!(at + 1);
    }
    json!({"gentleTodo": {"nextId": tasks.len() + 1, "tasks": tasks}})
}

/// What the card of a call says when the user stopped the turn.
pub(super) const STOPPED: &str = "The user stopped the turn.";

/// The server of the user's memory that the harness gives both agents.
pub(super) const ENGRAM: &str = "engram";
/// Its tools that need no permission: the ones that read, and those that keep
/// what the agent learns, among the ones `engram setup claude-code` (which
/// gentle-ai runs) allows. `mem_update` is one, and rewrites an older memory.
/// What deletes, joins or judges them asks.
const MEMORY: [&str; 15] = [
    "mem_capture_passive",
    "mem_context",
    "mem_current_project",
    "mem_doctor",
    "mem_get_observation",
    "mem_list_projects",
    "mem_save",
    "mem_save_prompt",
    "mem_search",
    "mem_search_prompts",
    "mem_session_end",
    "mem_session_start",
    "mem_session_summary",
    "mem_suggest_topic_key",
    "mem_update",
];

/// Whether `tool` of it, called with `args`, needs no permission.
/// `mem_review` lists memories, which only reads, or marks them.
pub(super) fn is_memory(tool: &str, args: &Value) -> bool {
    MEMORY.contains(&tool) || tool == "mem_review" && args["action"] == "list"
}

/// The name `tool` of Gentle's server shows under, when it is one of its own.
pub(super) fn gentle(tool: &str) -> Option<&'static str> {
    let known = GENTLE.iter().find(|(name, _)| *name == tool);
    known.map(|(_, shown)| *shown)
}

/// The arguments of one of them as Gentle Shell's.
pub(super) fn gentle_args(tool: &str, input: &Value) -> Value {
    match tool {
        RUN_AGENT => json!({"agent": input["role"], "prompt": input["task"]}),
        WAIT_AGENT | CANCEL_AGENT => json!({"task_id": input["id"]}),
        _ => input.clone(),
    }
}

/// A run of lines that changed: where it starts in the old and the new file,
/// and its lines, each after `-`, `+` or a space.
pub(super) struct Hunk<'a> {
    pub old_start: u64,
    pub new_start: u64,
    pub lines: Vec<&'a str>,
}

/// The hunks as Pi's edit diff: `+12 text`, `-3 text`, ` 4 text`, numbers
/// aligned, and `...` between hunks.
pub(super) fn diff(hunks: &[Hunk]) -> String {
    let last = hunks.iter().map(|hunk| {
        let lines = hunk.lines.len() as u64;
        (hunk.old_start.max(hunk.new_start) + lines).saturating_sub(1)
    });
    let width = last.max().unwrap_or_default().to_string().len();
    let mut out = Vec::new();
    for hunk in hunks {
        if !out.is_empty() {
            out.push(format!(" {:width$} ...", ""));
        }
        let (mut old, mut new) = (hunk.old_start, hunk.new_start);
        for line in &hunk.lines {
            let (sign, number) = match line.as_bytes().first() {
                Some(b'+') => ('+', new),
                Some(b'-') => ('-', old),
                Some(b' ') => (' ', old),
                // `\ No newline at end of file`.
                _ => continue,
            };
            old += u64::from(sign != '+');
            new += u64::from(sign != '-');
            out.push(format!("{sign}{number:width$} {}", &line[1..]));
        }
    }
    out.join("\n")
}

/// `text` as a tool's content.
pub(super) fn text(text: &str) -> Value {
    json!([{"type": "text", "text": text}])
}
