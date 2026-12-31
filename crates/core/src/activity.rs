//! `gentle-agents.activity/v1`: live subagent state that Gentle Shell pushes
//! to interactive RPC hosts through `setWidget("gentle-agents", [json])`.
//! Schema: gentle-pi `docs/gentle-agents-activity.md`.

use serde::Deserialize;

pub const SCHEMA: &str = "gentle-agents.activity/v1";

#[derive(Debug, Clone, Default, Deserialize, PartialEq)]
pub struct Activity {
    #[serde(default)]
    pub summary: Summary,
    #[serde(default)]
    pub tasks: Vec<AgentTask>,
}

#[derive(Debug, Clone, Copy, Default, Deserialize, PartialEq, Eq)]
pub struct Summary {
    #[serde(default)]
    pub running: u64,
    #[serde(default)]
    pub queued: u64,
    #[serde(default)]
    pub waiting: u64,
    #[serde(default)]
    pub finished: u64,
}

#[derive(Debug, Clone, Deserialize, PartialEq)]
pub struct AgentTask {
    pub summary: TaskSummary,
    #[serde(default)]
    pub thread: Thread,
}

#[derive(Debug, Clone, Default, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct TaskSummary {
    pub id: String,
    #[serde(default)]
    pub agent: String,
    #[serde(default)]
    pub label: Option<String>,
    #[serde(default)]
    pub prompt: Option<String>,
    #[serde(default)]
    pub status: String,
    pub created_at: Option<u64>,
    pub started_at: Option<u64>,
    pub ended_at: Option<u64>,
    pub last_step: Option<String>,
    pub last_activity_at: Option<u64>,
    #[serde(default)]
    pub turns: u64,
    #[serde(default)]
    pub tool_calls: u64,
    pub error: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize, PartialEq)]
pub struct Thread {
    #[serde(default)]
    pub dropped: u64,
    #[serde(default)]
    pub items: Vec<ThreadItem>,
}

#[derive(Debug, Clone, Deserialize, PartialEq)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum ThreadItem {
    Text {
        #[serde(default)]
        text: String,
    },
    Thinking {
        #[serde(default)]
        text: String,
    },
    Note {
        #[serde(default)]
        text: String,
    },
    #[serde(rename_all = "camelCase")]
    Tool {
        #[serde(default)]
        name: String,
        /// The tool arguments, `JSON.stringify`'d.
        #[serde(default)]
        args: String,
        #[serde(default)]
        running: bool,
        #[serde(default)]
        is_error: bool,
        #[serde(default)]
        output: Option<String>,
    },
    #[serde(other)]
    Other,
}

/// Parse the widget lines; `None` for a cleared widget or another schema.
pub fn parse(lines: &[String]) -> Option<Activity> {
    let value: serde_json::Value = serde_json::from_str(&lines.concat()).ok()?;
    if value["schema"] != SCHEMA {
        return None;
    }
    serde_json::from_value(value).ok()
}

/// Whether a helper with this status is still at work.
pub fn is_active_status(status: &str) -> bool {
    matches!(status, "running" | "queued" | "waiting")
}

impl TaskSummary {
    pub fn is_active(&self) -> bool {
        is_active_status(&self.status)
    }

    /// Run time so far, or the final duration once ended.
    pub fn elapsed_ms(&self, now_ms: u64) -> Option<u64> {
        let start = self.started_at?;
        Some(self.ended_at.unwrap_or(now_ms).saturating_sub(start))
    }
}

impl ThreadItem {
    /// The tool's most telling argument (`path`, `command`, …), for one-line rows.
    pub fn tool_subject(args: &str) -> String {
        let Ok(value) = serde_json::from_str::<serde_json::Value>(args) else {
            return args.to_string();
        };
        [
            "path", "command", "pattern", "query", "url", "task", "prompt",
        ]
        .iter()
        .find_map(|k| value[*k].as_str())
        .map(str::to_string)
        .unwrap_or_else(|| args.to_string())
    }
}

/// Gentle Agents forgets finished helpers once they are persisted, so the
/// host keeps the last state it saw of any task the new document drops
/// (the official desktop app does the same). A dropped task keeps the status
/// it last had: the publisher never drops an active task's summary, so a
/// running helper missing from a document is not evidence that it finished.
/// The retention bound trims finished history only, never active tasks.
/// Newest documents win per id.
pub fn retain_finished(previous: Option<Activity>, next: Option<Activity>) -> Activity {
    const KEEP: usize = 50;
    let mut next = next.unwrap_or_default();
    if let Some(previous) = previous {
        for task in previous.tasks {
            if next.tasks.iter().any(|t| t.summary.id == task.summary.id) {
                continue;
            }
            next.tasks.push(task);
        }
    }
    // A dropped active task survives even past KEEP finished tasks, and
    // more than KEEP active tasks are all kept.
    let mut finished = 0;
    next.tasks.retain(|task| {
        if task.summary.is_active() {
            return true;
        }
        finished += 1;
        finished <= KEEP
    });
    next
}

/// The task a `subagent_run` call for `agent` started: the one whose prompt
/// is the call's `prompt`, else the latest for that agent (the activity
/// feed carries no call id). Its id selects it in the Agents panel.
pub fn task_for_run<'a>(
    tasks: &'a [AgentTask],
    agent: &str,
    prompt: Option<&str>,
) -> Option<&'a str> {
    let mine = || tasks.iter().filter(|t| t.summary.agent == agent);
    let same_prompt = prompt.and_then(|prompt| {
        mine().find(|t| t.summary.prompt.as_deref().map(str::trim) == Some(prompt.trim()))
    });
    same_prompt
        .or_else(|| mine().max_by_key(|t| t.summary.created_at.unwrap_or(0)))
        .map(|t| t.summary.id.as_str())
}

/// A helper's in-run progress as the Desktop channel projects it
/// (`list_subagents` / `agents_update`). Gentle Shell 5.0.0 adds `turns`,
/// `toolCalls` and `activeTool`; an older owner sends none of them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProjectedProgress<'a> {
    pub active: bool,
    /// The closed step label (`running`, `answered`, `completed`…).
    pub step: &'a str,
    pub turns: Option<u64>,
    pub tool_calls: Option<u64>,
    pub active_tool: Option<&'a str>,
}

/// What the Agents panel shows of a helper's progress.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Progress {
    pub turns: Option<u64>,
    pub tool_calls: Option<u64>,
    pub step: Option<String>,
}

/// One source for a helper's progress: the structured projection when it
/// carries the counts (its `activeTool` is the step while a tool runs), and
/// the `gentle-agents` widget's entry for the same task only for an owner
/// that predates them. Once a helper ended, the closed terminal step is the
/// final word either way.
pub fn helper_progress(projected: ProjectedProgress<'_>, widget: Option<&TaskSummary>) -> Progress {
    if projected.turns.is_some() || projected.tool_calls.is_some() {
        let step = match projected.active_tool.filter(|_| projected.active) {
            Some(tool) => format!("running {tool}"),
            None => projected.step.to_string(),
        };
        return Progress {
            turns: projected.turns,
            tool_calls: projected.tool_calls,
            step: Some(step),
        };
    }
    Progress {
        turns: widget.map(|summary| summary.turns),
        tool_calls: widget.map(|summary| summary.tool_calls),
        step: widget
            .filter(|_| projected.active)
            .and_then(|summary| summary.last_step.clone())
            .or_else(|| Some(projected.step.to_string())),
    }
}

/// A billed cost as money; the protocol carries a fractional, non-negative
/// number.
pub fn format_cost(cost: f64) -> String {
    format!("${cost:.4}")
}

/// What a helper reports it spent, when the figure is real. `None` is one
/// that says it doesn't know, whatever its status. An in-flight
/// helper reports `0.0` until the runtime knows its cost (never a free run);
/// a settled helper's `0.0` is a real amount (a free or local model).
pub fn known_cost(status: &str, cost: Option<f64>) -> Option<f64> {
    cost.filter(|cost| !is_active_status(status) || *cost != 0.0)
}

/// The Agents dock's header: how many helpers are at work, how many ended,
/// and what the ones that carry a cost spent.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct AgentTally {
    pub active: usize,
    pub done: usize,
    /// `None` while no helper carries a cost (the legacy widget has none).
    pub cost: Option<f64>,
}

impl AgentTally {
    /// From each helper's status and cost.
    pub fn of<'a>(helpers: impl IntoIterator<Item = (&'a str, Option<f64>)>) -> Self {
        let mut tally = Self::default();
        for (status, cost) in helpers {
            if is_active_status(status) {
                tally.active += 1;
            } else {
                tally.done += 1;
            }
            if let Some(cost) = cost {
                tally.cost = Some(tally.cost.unwrap_or(0.) + cost);
            }
        }
        tally
    }

    /// `1 active · 1 done · $0.2700`, the cost only when one is known.
    pub fn summary(&self) -> String {
        let mut text = format!("{} active · {} done", self.active, self.done);
        if let Some(cost) = self.cost {
            text.push_str(&format!(" · {}", format_cost(cost)));
        }
        text
    }
}

/// A helper's model and effort (`anthropic/claude-sonnet-4 · high`); none
/// without a model.
pub fn model_effort(model: Option<&str>, effort: Option<&str>) -> Option<String> {
    model.map(|model| match effort {
        Some(effort) => format!("{model} · {effort}"),
        None => model.to_string(),
    })
}

/// A helper's figures, as Gentle Shell's agents card shows them: tokens,
/// cost and run time (`34k · $0.2700 · 25.0s`). What the helper does not
/// carry is left out.
pub fn agent_figures(tokens: Option<u64>, cost: Option<f64>, elapsed: Option<&str>) -> String {
    [
        tokens.map(crate::transcript::format_tokens),
        cost.map(format_cost),
        elapsed.map(str::to_string),
    ]
    .into_iter()
    .flatten()
    .collect::<Vec<_>>()
    .join(" · ")
}

/// A helper's activity thread's auto-follow: the desktop app's docked Agents
/// panel and Agents window keep the view at the thread's end while new
/// content arrives (a running helper produces it), pause when the user
/// scrolls up looking through a longer thread, and resume once they return
/// to the bottom. Stateful between renders only: each render decides again
/// from [`ThreadFollow::frame`] what the view then sees of the thread.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ThreadFollow {
    /// The thread shows again: reach its end once, however the last one was
    /// left scrolled.
    fresh: bool,
}

impl Default for ThreadFollow {
    /// A thread just opened: reach its end and follow it from there.
    fn default() -> Self {
        Self { fresh: true }
    }
}

impl ThreadFollow {
    /// Decide one render of the thread's surface: `at_bottom` — the scroll
    /// sits at (within a little tolerance of) the end of what the last draw
    /// laid out, the same read the session's transcript makes. Returns
    /// whether the caller must pin the scroll to the thread's end this
    /// render, and the state the next render decides with.
    ///
    /// The pin lands as the frame draws, so it fights no scroll of the view
    /// anyone reads: scrolling back to the end reaches the end of what that
    /// draw shows, arriving output holds the view there once it was, and a
    /// read off the end means the user scrolled there — hold that view until
    /// they read the end again.
    pub fn frame(&self, at_bottom: bool) -> (bool, Self) {
        (self.fresh || at_bottom, Self { fresh: false })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PAYLOAD: &str = r#"{"schema":"gentle-agents.activity/v1","summary":{"running":1,"queued":0,"waiting":0,"finished":2},"tasks":[{"summary":{"id":"t_abc123","agent":"explore","label":"Map the auth module","prompt":"Explore how authentication works","status":"running","createdAt":1732000000000,"startedAt":1732000000100,"endedAt":null,"lastStep":"reading lib/auth.ts","lastActivityAt":1732000005000,"turns":2,"toolCalls":3,"error":null},"thread":{"version":7,"dropped":0,"items":[{"kind":"text","text":"Looking at the auth flow first."},{"kind":"tool","name":"read","args":"{\"path\":\"lib/auth.ts\"}","running":false,"isError":false,"output":"contents"},{"kind":"future"}]}}]}"#;

    #[test]
    fn documented_payload_parses() {
        let activity = parse(&[PAYLOAD.to_string()]).unwrap();
        assert_eq!(activity.summary.running, 1);
        let task = &activity.tasks[0];
        assert_eq!(task.summary.agent, "explore");
        assert!(task.summary.is_active());
        assert_eq!(task.summary.elapsed_ms(1732000001100), Some(1000));
        assert_eq!(task.thread.items.len(), 3);
        match &task.thread.items[1] {
            ThreadItem::Tool {
                name,
                args,
                is_error,
                ..
            } => {
                assert_eq!(name, "read");
                assert!(!is_error);
                assert_eq!(ThreadItem::tool_subject(args), "lib/auth.ts");
            }
            other => panic!("unexpected {other:?}"),
        }
        assert_eq!(task.thread.items[2], ThreadItem::Other);
    }

    #[test]
    fn a_run_call_finds_its_task_by_prompt_else_the_latest() {
        let task = |id: &str, agent: &str, prompt: &str, at: u64| AgentTask {
            summary: TaskSummary {
                id: id.into(),
                agent: agent.into(),
                prompt: Some(prompt.into()),
                created_at: Some(at),
                ..TaskSummary::default()
            },
            thread: Thread::default(),
        };
        let tasks = [
            task("a", "explore", "Map auth", 1),
            task("b", "explore", "Review words.py", 2),
            task("c", "review", "Review words.py", 3),
        ];
        assert_eq!(
            task_for_run(&tasks, "explore", Some(" Map auth ")),
            Some("a")
        );
        assert_eq!(task_for_run(&tasks, "explore", Some("other")), Some("b"));
        assert_eq!(task_for_run(&tasks, "explore", None), Some("b"));
        assert_eq!(task_for_run(&tasks, "missing", Some("Map auth")), None);
    }

    #[test]
    fn dropped_tasks_keep_the_last_status_seen() {
        let running = parse(&[PAYLOAD.to_string()]);
        let empty = parse(&[
            r#"{"schema":"gentle-agents.activity/v1","summary":{},"tasks":[]}"#.to_string(),
        ]);
        // The publisher never drops an active summary, so a task that vanishes
        // while running is still running: no final frame says otherwise.
        let merged = retain_finished(running, empty.clone());
        assert_eq!(merged.tasks.len(), 1);
        assert_eq!(merged.tasks[0].summary.status, "running");
        assert_eq!(merged.tasks[0].summary.ended_at, None);
        // A cleared widget keeps history too, with the status it last had.
        let cleared = retain_finished(Some(merged), None);
        assert_eq!(cleared.tasks.len(), 1);
        assert_eq!(cleared.tasks[0].summary.status, "running");
        assert_eq!(cleared.tasks[0].summary.ended_at, None);

        // A finished helper the publisher forgot once persisted stays finished.
        let finished = parse(&[
            r#"{"schema":"gentle-agents.activity/v1","summary":{"finished":1},"tasks":[{"summary":{"id":"t_done","agent":"explore","status":"completed","createdAt":1732000000000,"startedAt":1732000000100,"endedAt":1732000000400,"turns":1,"toolCalls":1}}]}"#.to_string(),
        ]);
        let merged = retain_finished(finished, empty);
        assert_eq!(merged.tasks.len(), 1);
        assert_eq!(merged.tasks[0].summary.status, "completed");
        assert_eq!(merged.tasks[0].summary.ended_at, Some(1732000000400));
    }

    /// A helper first seen running, missed through an empty and an unparseable
    /// document, and later reported completed with the same id: the newest
    /// document wins, keeping its own `ended_at` instead of an invented one.
    #[test]
    fn a_completed_document_after_missed_ones_wins_with_its_ended_at() {
        let running = parse(&[PAYLOAD.to_string()]);
        let empty = parse(&[
            r#"{"schema":"gentle-agents.activity/v1","summary":{},"tasks":[]}"#.to_string(),
        ]);
        let merged = retain_finished(running, empty);
        let merged = retain_finished(Some(merged), parse(&["not json".to_string()]));
        assert_eq!(merged.tasks.len(), 1);
        assert_eq!(merged.tasks[0].summary.status, "running");

        // The final document lists the same id as completed with its real
        // endedAt (older than the last activity seen while running).
        let completed = parse(&[
            r#"{"schema":"gentle-agents.activity/v1","summary":{"finished":1},"tasks":[{"summary":{"id":"t_abc123","agent":"explore","status":"completed","createdAt":1732000000000,"startedAt":1732000000100,"endedAt":1732000004200,"lastActivityAt":1732000005000,"turns":2,"toolCalls":3}}]}"#.to_string(),
        ]);
        let merged = retain_finished(Some(merged), completed);
        assert_eq!(merged.tasks.len(), 1);
        assert_eq!(merged.tasks[0].summary.status, "completed");
        assert_eq!(merged.tasks[0].summary.ended_at, Some(1732000004200));
    }

    /// The retention bound trims finished history only: a running helper the
    /// newest document omits survives even when that document already lists
    /// KEEP finished tasks, and active tasks are never evicted past KEEP.
    #[test]
    fn the_keep_bound_trims_only_finished_history() {
        let running = parse(&[PAYLOAD.to_string()]);
        let finished: Vec<serde_json::Value> = (0..50)
            .map(|i| {
                serde_json::json!({"summary": {
                    "id": format!("t_done_{i}"),
                    "agent": "explore",
                    "status": "completed",
                    "endedAt": 1732000000400u64
                }})
            })
            .collect();
        let next = parse(&[serde_json::json!({
            "schema": SCHEMA,
            "summary": {"finished": 50},
            "tasks": finished,
        })
        .to_string()]);
        let merged = retain_finished(running, next);
        assert_eq!(merged.tasks.len(), 51);
        let kept = merged
            .tasks
            .iter()
            .find(|t| t.summary.id == "t_abc123")
            .expect("a retained running task survives the bound");
        assert_eq!(kept.summary.status, "running");
        assert_eq!(
            merged
                .tasks
                .iter()
                .filter(|t| !t.summary.is_active())
                .count(),
            50
        );

        // More than KEEP active tasks are all kept too.
        let running = parse(&[PAYLOAD.to_string()]);
        let active: Vec<serde_json::Value> = (0..60)
            .map(|i| {
                serde_json::json!({"summary": {
                    "id": format!("t_run_{i}"),
                    "agent": "worker",
                    "status": "running"
                }})
            })
            .collect();
        let next = parse(&[serde_json::json!({
            "schema": SCHEMA,
            "summary": {"running": 60},
            "tasks": active,
        })
        .to_string()]);
        let merged = retain_finished(running, next);
        assert_eq!(merged.tasks.len(), 61);
        assert!(merged.tasks.iter().all(|t| t.summary.status == "running"));
    }

    /// A widget frame that never arrived (dropped, cleared or unparseable)
    /// loses nothing, and the next document that lists the helper again is
    /// the newest word on it; a helper first seen there keeps its own status.
    #[test]
    fn a_missed_document_keeps_and_admits_running_tasks() {
        let running = parse(&[PAYLOAD.to_string()]);
        let missed = retain_finished(running, parse(&["not json".to_string()]));
        assert_eq!(missed.tasks.len(), 1);
        assert_eq!(missed.tasks[0].summary.status, "running");

        let next = parse(&[
            r#"{"schema":"gentle-agents.activity/v1","summary":{"running":2},"tasks":[{"summary":{"id":"t_abc123","agent":"explore","status":"running","createdAt":1732000000000,"startedAt":1732000000100,"turns":3,"toolCalls":4}},{"summary":{"id":"t_new","agent":"worker","status":"running"}}]}"#.to_string(),
        ]);
        let merged = retain_finished(Some(missed), next);
        let status = |id: &str| {
            merged
                .tasks
                .iter()
                .find(|t| t.summary.id == id)
                .map(|t| t.summary.status.clone())
        };
        assert_eq!(status("t_abc123"), Some("running".into()));
        assert_eq!(status("t_new"), Some("running".into()));
    }

    #[test]
    fn split_lines_and_other_schemas() {
        let (a, b) = PAYLOAD.split_at(40);
        assert!(parse(&[a.to_string(), b.to_string()]).is_some());
        assert!(parse(&[r#"{"schema":"other/v1","tasks":[]}"#.to_string()]).is_none());
    }

    /// The 5.0.0 `agents_update` entry of a running helper, from the spec.
    fn running(
        turns: Option<u64>,
        tool_calls: Option<u64>,
        tool: Option<&str>,
    ) -> ProjectedProgress<'_> {
        ProjectedProgress {
            active: true,
            step: "running",
            turns,
            tool_calls,
            active_tool: tool,
        }
    }

    #[test]
    fn structured_progress_leads_and_the_widget_is_only_the_fallback() {
        let widget = parse(&[PAYLOAD.to_string()]).unwrap().tasks[0]
            .summary
            .clone();

        // 5.0.0: the projection's counts and running tool, even with a widget.
        assert_eq!(
            helper_progress(running(Some(4), Some(9), Some("grep")), Some(&widget)),
            Progress {
                turns: Some(4),
                tool_calls: Some(9),
                step: Some("running grep".into()),
            }
        );
        // Between tools the closed step stands.
        assert_eq!(
            helper_progress(running(Some(4), Some(9), None), None)
                .step
                .as_deref(),
            Some("running")
        );
        // A finished helper's terminal reason is final, whatever tool lingers.
        let done = ProjectedProgress {
            active: false,
            step: "completed",
            ..running(Some(6), Some(12), Some("read"))
        };
        assert_eq!(
            helper_progress(done, Some(&widget)).step.as_deref(),
            Some("completed")
        );

        // An older owner: the widget's counts and live step, as before.
        assert_eq!(
            helper_progress(running(None, None, None), Some(&widget)),
            Progress {
                turns: Some(2),
                tool_calls: Some(3),
                step: Some("reading lib/auth.ts".into()),
            }
        );
        // Neither source has counts: none are invented.
        assert_eq!(
            helper_progress(running(None, None, None), None),
            Progress {
                turns: None,
                tool_calls: None,
                step: Some("running".into()),
            }
        );
    }

    #[test]
    fn the_tally_counts_working_and_ended_helpers_and_what_they_spent() {
        let tally = AgentTally::of([
            ("running", Some(0.27)),
            ("waiting", None),
            ("queued", Some(0.0)),
            ("completed", Some(0.03)),
            ("failed", None),
        ]);
        assert_eq!(tally.active, 3);
        assert_eq!(tally.done, 2);
        assert!((tally.cost.unwrap() - 0.30).abs() < 1e-9);
        assert_eq!(tally.summary(), "3 active · 2 done · $0.3000");

        // The legacy widget carries no cost: none is invented.
        let unpriced = AgentTally::of([("running", None), ("done", None)]);
        assert_eq!(unpriced.cost, None);
        assert_eq!(unpriced.summary(), "1 active · 1 done");

        let empty = AgentTally::of([]);
        assert_eq!(empty, AgentTally::default());
        assert_eq!(empty.summary(), "0 active · 0 done");
    }

    #[test]
    fn active_statuses_are_the_ones_still_at_work() {
        for status in ["running", "queued", "waiting"] {
            assert!(is_active_status(status), "{status}");
        }
        for status in ["done", "completed", "failed", "cancelled", ""] {
            assert!(!is_active_status(status), "{status}");
        }
    }

    #[test]
    fn a_helper_row_names_its_model_and_effort_then_its_figures() {
        assert_eq!(
            model_effort(Some("anthropic/claude-sonnet-4"), Some("high")).as_deref(),
            Some("anthropic/claude-sonnet-4 · high")
        );
        assert_eq!(
            model_effort(Some("openai/gpt-5"), None).as_deref(),
            Some("openai/gpt-5")
        );
        // No model: the effort alone says nothing.
        assert_eq!(model_effort(None, Some("high")), None);

        assert_eq!(
            agent_figures(Some(34_000), Some(0.27), Some("25.0s")),
            "34k · $0.2700 · 25.0s"
        );
        // What the helper doesn't carry is left out, never zeroed.
        assert_eq!(agent_figures(None, None, Some("3.0s")), "3.0s");
        assert_eq!(agent_figures(Some(900), None, None), "900");
        assert_eq!(agent_figures(None, None, None), "");
    }

    #[test]
    fn cost_is_money() {
        assert_eq!(format_cost(0.0421), "$0.0421");
        assert_eq!(format_cost(0.0), "$0.0000");
        assert_eq!(format_cost(1.5), "$1.5000");
    }

    #[test]
    fn a_cost_is_unknown_when_told_so_or_while_an_active_helper_reports_zero() {
        // In flight with 0.0: the runtime does not know the cost yet.
        for status in ["running", "queued", "waiting"] {
            assert_eq!(known_cost(status, Some(0.0)), None, "{status}");
            assert_eq!(known_cost(status, Some(0.27)), Some(0.27), "{status}");
            assert_eq!(known_cost(status, None), None, "{status}");
        }
        // Settled: the reported cost is final, even a real $0.0000.
        for status in ["completed", "failed", "cancelled", "done", ""] {
            assert_eq!(known_cost(status, Some(0.0)), Some(0.0), "{status}");
            assert_eq!(known_cost(status, Some(0.27)), Some(0.27), "{status}");
            assert_eq!(known_cost(status, None), None, "{status}");
        }
        // In the figures line the unknown cost is left out, never zeroed.
        assert_eq!(
            agent_figures(
                Some(188_000),
                known_cost("running", Some(0.0)),
                Some("25.0s")
            ),
            "188k · 25.0s"
        );
    }

    #[test]
    fn auto_follow_reaches_the_end_holds_it_and_pauses_when_scrolled_away() {
        // A thread just opened: reach its end, however the not-yet-laid-out
        // scroll reads.
        let (pin, shown) = ThreadFollow::default().frame(true);
        assert!(pin);
        let (pin, shown) = shown.frame(true);
        assert!(pin, "at the end, the next render follows whatever arrives");

        // The user scrolled away: the view holds there while they read, and
        // nothing arrives under it moves it.
        let (pin, paused) = shown.frame(false);
        assert!(!pin);
        let (pin, paused) = paused.frame(false);
        assert!(!pin);

        // Back at the end: follow again, and the pin reaches it.
        let (pin, _resumed) = paused.frame(true);
        assert!(pin);
    }
}
