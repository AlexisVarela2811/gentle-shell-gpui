//! The subagents of a session, for the phone's Command center: their names,
//! order and state by `gentle_core::command_center`'s rules, and what one is
//! about. All of it comes from what its server already hears, the widget and
//! the Desktop event Gentle Shell tells them with: nothing is asked for.

use gentle_core::activity::{
    self, Activity, AgentTask, Progress, ProjectedProgress, ThreadItem, helper_progress,
    is_active_status, known_cost, model_effort,
};
use gentle_core::command_center::{AgentNumbers, Subagents, one_line, subagents_shown};
use gentle_core::tools;
use pi_rpc::desktop_rpc::{DesktopAgent, DesktopRecord, WIDGET_KEY, decode_payload};
use pi_rpc::extensions::{RUN_AGENTS_WIDGET, RunAgents};
use serde_json::{Value, json};

use super::details::said;
use super::recent::checked_steps;
use crate::host::now_ms;

/// Gentle Shell's widget with its subagents.
const WIDGET: &str = "gentle-agents";
/// The tool a subagent asks its session with.
const ASKS_SESSION: &str = "subagent_parent_message";

/// The most letters of each text, and the longest id: it names one, so it is
/// never cut.
const NAME_LETTERS: usize = 80;
const TASK_LETTERS: usize = 80;
const STEP_LETTERS: usize = 160;
const ASKED_LETTERS: usize = 1000;
const SAID_LETTERS: usize = 2000;
const WHY_LETTERS: usize = 500;
const ID_MOST: usize = 256;

/// The latest steps told of one, the ones given of a session, and the
/// launches remembered.
const STEPS: usize = 6;
const AGENTS_MOST: usize = 50;
const LAUNCHES_MOST: usize = 100;

const STATES: [&str; 5] = ["running", "waiting", "finished", "failed", "stopped"];
const NEEDS: [&str; 3] = ["nothing", "turn", "answer"];

/// What is known of the subagents of a conversation.
#[derive(Default)]
pub struct Agents {
    /// The ones the Desktop event lists. Once it came it says who there is, as
    /// in the app; until then the widget does.
    listed: Option<Vec<DesktopAgent>>,
    live: Option<Activity>,
    /// The ones of `run_agent`, which neither of those has.
    run: RunAgents,
    numbers: AgentNumbers,
    /// The tasks given to `subagent_run`: by call until it says which subagent
    /// it started, then by subagent. The widget has only their start.
    calls: Vec<(String, String)>,
    tasks: Vec<(String, String)>,
    /// What was last said of all of them.
    said: Vec<Value>,
}

struct Helper<'a> {
    id: &'a str,
    agent: &'a str,
    status: &'a str,
    live: Option<&'a AgentTask>,
    /// The model it runs on and what it spent: only the event says.
    listed: Option<&'a DesktopAgent>,
}

impl Agents {
    /// Take in `record`; whether what is said of them changed.
    pub fn hears(&mut self, record: &Value) -> bool {
        match record["type"].as_str() {
            Some("extension_ui_request") if record["widgetKey"] == RUN_AGENTS_WIDGET => {
                let Some(mut told) = RunAgents::parse(&lines_of(record)) else {
                    return false;
                };
                told.activity.tasks.iter_mut().for_each(trim);
                self.run = told;
            }
            Some("extension_ui_request") if record["widgetKey"] == WIDGET => {
                let Some(mut told) = activity::parse(&lines_of(record)) else {
                    return false;
                };
                told.tasks.iter_mut().for_each(trim);
                self.keep_threads(&mut told);
                self.stop_missing(&told);
                self.live = Some(activity::retain_finished(self.live.take(), Some(told)));
            }
            Some("extension_ui_request") if record["widgetKey"] == WIDGET_KEY => {
                let line = record["widgetLines"][0].as_str().unwrap_or_default();
                if !line.contains("agents_update") {
                    return false;
                }
                let Ok(DesktopRecord::Event(event)) = decode_payload(line) else {
                    return false;
                };
                let Ok(list) = event.agents_update() else {
                    return false;
                };
                self.listed = Some(list.agents);
            }
            Some("tool_execution_start") if record["toolName"] == "subagent_run" => {
                let task = ["prompt", "task"]
                    .iter()
                    .find_map(|name| said(&record["args"][*name], ASKED_LETTERS));
                if let (Some(call), Some(task)) = (record["toolCallId"].as_str(), task) {
                    keep(&mut self.calls, call, task);
                }
                return false;
            }
            Some("tool_execution_end") if record["toolName"] == "subagent_run" => {
                let call = self
                    .calls
                    .iter()
                    .position(|(call, _)| record["toolCallId"] == **call);
                let started = &record["result"]["details"]["gentleAgents"]["taskId"];
                if let Some(ix) = call {
                    let (_, task) = self.calls.remove(ix);
                    if let Some(id) = started.as_str() {
                        keep(&mut self.tasks, id, task);
                    }
                }
                return false;
            }
            _ => return false,
        }
        let seen: Vec<(String, String, Option<u64>)> = self
            .helpers()
            .iter()
            .map(|one| {
                let launched = one.live.and_then(|live| live.summary.created_at);
                (one.id.into(), one.agent.into(), launched)
            })
            .collect();
        let seen = seen.iter();
        self.numbers
            .see(seen.map(|(id, agent, at)| (id.as_str(), agent.as_str(), *at)));
        let now = self.all(true);
        let changed = now != self.said;
        self.said = now;
        changed
    }

    /// To fit its widget, Gentle Shell empties the threads of the ones that
    /// ended first: what was heard of one until then is still what it did.
    fn keep_threads(&mut self, told: &mut Activity) {
        for task in &mut told.tasks {
            let live = self.live.iter_mut().flat_map(|live| &mut live.tasks);
            let mut before = live.filter(|before| before.summary.id == task.summary.id);
            if task.thread.items.is_empty()
                && let Some(before) = before.next()
            {
                task.thread.dropped = before.thread.dropped;
                task.thread.items = std::mem::take(&mut before.thread.items);
                if !task.summary.is_active() {
                    // How a tool under way then went isn't known.
                    let under_way =
                        |item: &ThreadItem| matches!(item, ThreadItem::Tool { running: true, .. });
                    task.thread.items.retain(|item| !under_way(item));
                }
            }
        }
    }

    /// The ones at work that the widget no longer has were stopped: it leaves
    /// out only ended ones, until the extensions are reloaded. That cancels
    /// them after its last word, and starts with an empty list. How one ended
    /// that the event told already stays.
    fn stop_missing(&mut self, told: &Activity) {
        let live = self.live.iter_mut().flat_map(|live| &mut live.tasks);
        for task in live.filter(|task| task.summary.is_active()) {
            let id = &task.summary.id;
            if told.tasks.iter().any(|task| task.summary.id == *id) {
                continue;
            }
            let mut listed = self.listed.iter_mut().flatten();
            let ended = listed.find(|one| one.id == *id).map(|one| {
                if is_active_status(&one.status) {
                    one.status = "cancelled".into();
                }
                one.status.clone()
            });
            task.summary.status = ended.unwrap_or_else(|| "cancelled".into());
        }
    }

    /// The id and the agent of each one.
    pub fn there(&self) -> Vec<(String, String)> {
        let helpers = self.helpers().into_iter();
        helpers
            .map(|one| (one.id.into(), one.agent.into()))
            .collect()
    }

    /// What the one `id` is called.
    pub fn called(&self, id: &str) -> Option<String> {
        let one = self.helpers().into_iter().find(|one| one.id == id)?;
        Some(one_line(&self.numbers.name(id, one.agent), NAME_LETTERS))
    }

    /// All of them, as launched.
    fn helpers(&self) -> Vec<Helper<'_>> {
        let live = self.live.iter().flat_map(|live| &live.tasks);
        let mut helpers: Vec<Helper> = match &self.listed {
            Some(listed) => listed
                .iter()
                .map(|one| Helper {
                    id: &one.id,
                    agent: &one.agent,
                    status: &one.status,
                    live: live.clone().find(|task| task.summary.id == one.id),
                    listed: Some(one),
                })
                .collect(),
            None => live
                .map(|task| Helper {
                    id: &task.summary.id,
                    agent: &task.summary.agent,
                    status: &task.summary.status,
                    live: Some(task),
                    listed: None,
                })
                .collect(),
        };
        helpers.extend(self.run.agents.iter().map(|one| Helper {
            id: &one.id,
            agent: &one.agent,
            status: &one.status,
            live: self.run.live(&one.id),
            listed: Some(one),
        }));
        helpers.retain(|one| !one.id.is_empty() && one.id.len() <= ID_MOST);
        helpers.sort_by_key(|one| self.numbers.place(one.id));
        helpers
    }

    /// What is said of each one, without what it is about. While its session
    /// is not `at_work` none of them can be, so one that would is left out.
    pub fn all(&self, at_work: bool) -> Vec<Value> {
        let helpers = self.helpers().into_iter();
        helpers
            .filter(|one| at_work || !is_active_status(one.status))
            .map(|one| self.entry(&one))
            .collect()
    }

    fn entry(&self, one: &Helper) -> Value {
        let live = one.live.map(|live| &live.summary);
        let label = live.and_then(|live| live.label.as_deref());
        let prompt = live.and_then(|live| live.prompt.as_deref());
        let task = [label, self.task(one.id), prompt].into_iter().flatten();
        let task = task.map(str::trim).find(|task| !task.is_empty());
        let mut entry = json!({"id": one.id, "state": state(one.status),
            "name": one_line(&self.numbers.name(one.id, one.agent), NAME_LETTERS),
            "agent": one_line(&self.numbers.real_name(one.id, one.agent), NAME_LETTERS)});
        if let Some(task) = task {
            entry["task"] = json!(one_line(task, TASK_LETTERS));
        }
        entry
    }

    fn task(&self, id: &str) -> Option<&str> {
        let mut tasks = self.tasks.iter();
        tasks
            .find(|(of, _)| of == id)
            .map(|(_, task)| task.as_str())
    }

    /// What the list says of them, as of the change `rev`: the few that show,
    /// the last launched first, and how many `more` there are; none without any.
    pub fn listed(&self, at_work: bool, rev: u64) -> Option<Value> {
        let all = self.all(at_work);
        let matter: Vec<bool> = all.iter().map(matters).collect();
        let shown = subagents_shown(&matter, Subagents::Few);
        let more = all.len() - shown.len();
        let shown: Vec<&Value> = shown.into_iter().map(|ix| &all[ix]).collect();
        (!all.is_empty()).then(|| json!({"shown": shown, "more": more, "rev": rev}))
    }

    /// What the subagent `id` is about; none once it isn't told.
    pub fn about(&self, id: &str, at_work: bool) -> Option<Value> {
        let one = self.helpers().into_iter().find(|one| one.id == id)?;
        let active = is_active_status(one.status);
        if active && !at_work {
            return None;
        }
        let mut about = self.entry(&one);
        let items = one.live.map(|live| &live.thread.items[..]);
        let latest = || items.unwrap_or_default().iter().rev();
        let question = latest().filter(|_| active).find_map(asks);
        about["needs"] = json!(match (one.status, &question) {
            (_, Some(_)) | ("waiting", _) => "answer",
            ("queued", _) => "turn",
            _ => "nothing",
        });
        if let Some(Some(question)) = question {
            about["question"] = json!(question);
        }
        let prompt = one.live.and_then(|live| live.summary.prompt.as_deref());
        if let Some(asked) = self.task(id).or(prompt) {
            about["asked"] = json!(asked);
        }
        if let Some(live) = one.live {
            let steps: Vec<Value> = live.thread.items.iter().filter_map(step).collect();
            // It used tools that aren't here: what it did isn't known, rather
            // than nothing.
            if !steps.is_empty() || live.summary.tool_calls == 0 {
                about["steps"] = steps.into();
            }
            if live.thread.dropped > 0 {
                about["cut"] = json!(true);
            }
            if let Some(why) = &live.summary.error {
                about["failure"] = json!(why);
            }
        }
        let text = latest().find_map(|item| match item {
            ThreadItem::Text { text } => Some(text),
            _ => None,
        });
        if let Some(text) = text {
            about["said"] = json!(text);
        }
        figures(&one, &mut about);
        Some(about)
    }
}

fn lines_of(widget: &Value) -> Vec<String> {
    let lines = widget["widgetLines"].as_array().into_iter().flatten();
    lines.filter_map(Value::as_str).map(String::from).collect()
}

/// Put in `about` the model, the spending, the time and the progress of
/// `one`, each only when it is known, by the app's rules.
fn figures(one: &Helper, about: &mut Value) {
    let live = one.live.map(|live| &live.summary);
    let progress = one.listed.map_or_else(
        || Progress {
            turns: live.map(|live| live.turns),
            tool_calls: live.map(|live| live.tool_calls),
            step: None,
        },
        |listed| {
            let projected = ProjectedProgress {
                active: is_active_status(one.status),
                step: "",
                turns: listed.turns,
                tool_calls: listed.tool_calls,
                active_tool: None,
            };
            helper_progress(projected, live)
        },
    );
    let listed = one.listed;
    let model = listed.and_then(|one| model_effort(one.model.as_deref(), one.thinking.as_deref()));
    let cost = listed.and_then(|listed| known_cost(one.status, listed.usage.cost));
    // The widget may leave them out, which reads as none.
    let told = |count: Option<u64>| count.filter(|count| *count > 0).map(Value::from);
    let known = [
        ("model", model.map(Value::from)),
        ("tokens", listed.map(|one| one.usage.total.into())),
        ("cost", cost.map(Value::from)),
        (
            "elapsed",
            live.and_then(|live| live.elapsed_ms(now_ms()))
                .map(Value::from),
        ),
        ("turns", told(progress.turns)),
        ("toolCalls", told(progress.tool_calls)),
    ];
    for (name, value) in known {
        if let Some(value) = value {
            about[name] = value;
        }
    }
}

fn keep(kept: &mut Vec<(String, String)>, id: &str, text: String) {
    if kept.len() == LAUNCHES_MOST {
        kept.remove(0);
    }
    kept.push((id.into(), text));
}

/// The word the phone knows `status` by, as the app sorts them.
fn state(status: &str) -> &'static str {
    match status {
        "running" => "running",
        "queued" | "waiting" => "waiting",
        "failed" | "error" | "timed_out" | "interrupted" => "failed",
        "cancelled" | "stopped" | "aborted" => "stopped",
        _ => "finished",
    }
}

/// Whether it shows however old it is: it works or asks.
fn matters(entry: &Value) -> bool {
    ["running", "waiting"].contains(&entry["state"].as_str().unwrap_or_default())
}

/// The question `item` is, once its session was asked: its words, if they are
/// known. A notification waits for nobody.
fn asks(item: &ThreadItem) -> Option<Option<String>> {
    let ThreadItem::Tool {
        name,
        args,
        running: true,
        ..
    } = item
    else {
        return None;
    };
    let args: Value = serde_json::from_str(args).unwrap_or_default();
    (name == ASKS_SESSION && args["kind"] != "notification")
        .then(|| args["message"].as_str().map(str::to_string))
}

fn step(item: &ThreadItem) -> Option<Value> {
    let ThreadItem::Tool {
        name,
        args,
        running,
        is_error,
        ..
    } = item
    else {
        return None;
    };
    if name == ASKS_SESSION {
        return None;
    }
    // Long arguments come cut, and then only the tool is known.
    let args = serde_json::from_str(args).unwrap_or_default();
    let summary = tools::summarize(name, &args, &Value::Null);
    let text = format!("{} {}", summary.title, summary.subject);
    let state = match (running, is_error) {
        (true, _) => "running",
        (_, true) => "failed",
        _ => "done",
    };
    Some(json!({"text": one_line(&text, STEP_LETTERS), "state": state}))
}

/// Keep of `task` only what is told of it: its latest steps, the last thing
/// it said and what it asks.
fn trim(task: &mut AgentTask) {
    let mut kept = Vec::new();
    let (mut steps, mut said, mut asked) = (0, false, false);
    for mut item in std::mem::take(&mut task.thread.items).into_iter().rev() {
        let keeps = if step(&item).is_some() {
            steps += 1;
            steps <= STEPS
        } else if asks(&item).is_some() {
            !std::mem::replace(&mut asked, true)
        } else if let ThreadItem::Text { text } = &item {
            !text.trim().is_empty() && !std::mem::replace(&mut said, true)
        } else {
            false
        };
        if let ThreadItem::Tool { output, .. } = &mut item {
            *output = None;
        }
        if keeps {
            kept.push(item);
        }
    }
    if steps > STEPS {
        task.thread.dropped += 1;
    }
    kept.reverse();
    task.thread.items = kept;
}

/// One, from a server of any version: only what is known of it, cut.
fn checked_entry(entry: &Value) -> Option<Value> {
    let id = entry["id"]
        .as_str()
        .filter(|id| !id.is_empty() && id.len() <= ID_MOST)?;
    let state = entry["state"]
        .as_str()
        .filter(|state| STATES.contains(state))?;
    let mut checked = json!({"id": id, "state": state,
        "name": said(&entry["name"], NAME_LETTERS)?,
        "agent": said(&entry["agent"], NAME_LETTERS)?});
    if let Some(task) = said(&entry["task"], TASK_LETTERS) {
        checked["task"] = json!(task);
    }
    Some(checked)
}

/// What a list says of a session's subagents.
pub fn checked_list(list: &Value) -> Option<Value> {
    let shown = list["shown"].as_array().into_iter().flatten();
    let shown: Vec<Value> = shown.filter_map(checked_entry).collect();
    // As many as show, whatever that server's version thinks.
    let few = subagents_shown(&vec![false; shown.len()], Subagents::Few).len();
    let more = list["more"].as_u64().filter(|more| *more <= 10_000)?;
    let (rev, more) = (list["rev"].as_u64()?, more + (shown.len() - few) as u64);
    (!shown.is_empty()).then(|| json!({"shown": shown[..few], "more": more, "rev": rev}))
}

/// All of a session's, the latest ones when they are too many.
pub fn checked_all(all: &Value) -> Vec<Value> {
    let all = all.as_array().map(Vec::as_slice).unwrap_or_default();
    let latest = all.len().saturating_sub(AGENTS_MOST);
    all[latest..].iter().filter_map(checked_entry).collect()
}

/// What one is about.
pub fn checked_about(about: &Value) -> Option<Value> {
    let mut checked = checked_entry(about)?;
    let needs = about["needs"]
        .as_str()
        .filter(|needs| NEEDS.contains(needs));
    checked["needs"] = json!(needs?);
    for (name, most) in [
        ("question", WHY_LETTERS),
        ("asked", ASKED_LETTERS),
        ("said", SAID_LETTERS),
        ("failure", WHY_LETTERS),
        ("model", NAME_LETTERS),
    ] {
        if let Some(text) = said(&about[name], most) {
            checked[name] = json!(text);
        }
    }
    let steps = &about["steps"];
    if steps.is_array() {
        checked["steps"] = checked_steps(steps).into();
        if about["cut"] == true {
            checked["cut"] = json!(true);
        }
    }
    for name in ["tokens", "elapsed", "turns", "toolCalls"] {
        if let Some(count) = about[name].as_u64() {
            checked[name] = json!(count);
        }
    }
    if let Some(cost) = about["cost"].as_f64().filter(|cost| *cost >= 0.) {
        checked["cost"] = json!(cost);
    }
    Some(checked)
}

#[cfg(test)]
mod tests {
    use pi_rpc::desktop_rpc::{DesktopAgentStep, DesktopAgentUsage};

    use super::*;

    #[test]
    fn a_subagents_cost_is_left_out_when_nobody_knows_it() {
        for (cost, shown) in [(None, None), (Some(0.), Some(json!(0.)))] {
            let one = DesktopAgent {
                id: "a".into(),
                agent: "worker".into(),
                status: "completed".into(),
                model: None,
                model_source: None,
                fallback_from: None,
                thinking: None,
                last_step: DesktopAgentStep::Completed,
                turns: None,
                tool_calls: None,
                active_tool: None,
                usage: DesktopAgentUsage {
                    total: 5,
                    cost,
                    input: None,
                    output: None,
                    cache: None,
                    reasoning: None,
                },
            };
            let helper = Helper {
                id: &one.id,
                agent: &one.agent,
                status: &one.status,
                live: None,
                listed: Some(&one),
            };
            let mut about = json!({});
            figures(&helper, &mut about);
            assert_eq!(about.get("cost"), shown.as_ref());
        }
    }

    #[test]
    fn subagents_from_any_server_are_cut_and_only_what_is_known() {
        let long = "é".repeat(5000);
        let one = |id: &str, state: &str| json!({"id": id, "state": state, "name": long, "agent": long, "task": long, "x": long});
        let shown: Vec<Value> = (0..9).map(|ix| one(&ix.to_string(), "running")).collect();
        let list = checked_list(&json!({"shown": shown, "more": 2, "rev": 1, "x": long})).unwrap();
        assert_eq!(list["shown"].as_array().unwrap().len(), 3);
        assert_eq!(list["more"], 8, "the ones left out are counted");
        assert!(list.to_string().chars().count() < 1000, "{list}");
        assert_eq!(checked_list(&list).as_ref(), Some(&list), "checked again");
        for odd in [
            json!(null),
            json!({"shown": [], "more": 1, "rev": 1}),
            json!({"shown": [one("a", "odd"), one(&long, "running")], "more": 0, "rev": 1}),
            json!({"shown": [one("a", "running")], "more": -1, "rev": 1}),
        ] {
            assert_eq!(checked_list(&odd), None);
        }

        let mut about = one("a", "running");
        for field in ["question", "asked", "said", "failure"] {
            about[field] = json!(long);
        }
        about["needs"] = json!("answer");
        about["steps"] = vec![json!({"text": long, "state": "done"}); 100].into();
        let about = checked_about(&about).unwrap();
        assert!(about.to_string().chars().count() < 6000);
        assert_eq!(checked_about(&about).as_ref(), Some(&about));
        assert_eq!(checked_about(&one("a", "running")), None);
        let many: Vec<Value> = (0..60).map(|ix| one(&ix.to_string(), "failed")).collect();
        let all = checked_all(&json!(many));
        assert_eq!((all.len(), &all[0]["id"]), (AGENTS_MOST, &json!("10")));
    }
}
