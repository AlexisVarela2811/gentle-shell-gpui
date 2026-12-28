//! Tool results in the shape Pi's cards read, for any agent.

use serde_json::{Value, json};

/// The name `run_agent` shows under: Gentle Shell's, which is what the app,
/// the hub and the phone know a subagent's start by.
pub(super) const RUN: &str = "subagent_run";

/// The name one of Gentle's own tools shows under.
pub(super) fn gentle(tool: &str) -> &str {
    match tool {
        "run_agent" => RUN,
        "wait_agent" => "subagent_result",
        "cancel_agent" => "subagent_cancel",
        _ => tool,
    }
}

/// The arguments of one of them as Gentle Shell's.
pub(super) fn gentle_args(tool: &str, input: &Value) -> Value {
    match tool {
        "run_agent" => json!({"agent": input["role"], "prompt": input["task"]}),
        "wait_agent" | "cancel_agent" => json!({"task_id": input["id"]}),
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
