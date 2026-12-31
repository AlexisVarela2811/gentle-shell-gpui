//! What a session's agent said that the phone's Command center shows beside
//! its question: its to-do, its subagents, whether its last turn failed, and what an ask tool
//! said about the question. Kept from the records its server already sees: a
//! few bounded words go in the list, the rest only when it is asked for.

use gentle_core::todo_view::{Progress, current};
use gentle_core::tools::{TodoTask, todo_tasks};
use pi_rpc::desktop_rpc::{PROMPT_COMMAND, WIDGET_KEY};
use pi_rpc::remote::relay::Question;
use pi_rpc::{UiMethod, UiRequest};
use serde_json::{Map, Value, json};

use super::agents::{self, Agents};
use super::letters::Letters;
use super::recent::{self, Recent};

/// The most letters of each text: the task under way and a failure go in the
/// list, to every client on each change; the rest only for one session.
const NOW_LETTERS: usize = 100;
const FAILURE_LETTERS: usize = 200;
const LINE_LETTERS: usize = 300;
const CONTEXT_LETTERS: usize = 500;

/// The most tasks, and options with a description, given of one session.
const TASKS_MOST: usize = 100;
const OPTIONS_MOST: usize = 10;

/// The most ask calls remembered at once: one asks, others wait their turn.
const ASKS_MOST: usize = 8;

const STATUSES: [&str; 4] = ["pending", "in_progress", "done", "blocked"];
const CONTEXT: [&str; 5] = [
    "happening",
    "done",
    "risk",
    "recommendation",
    "ifUnanswered",
];

fn clip(text: &str, most: usize) -> String {
    match text.char_indices().nth(most) {
        Some((end, _)) => format!("{}…", &text[..end]),
        None => text.into(),
    }
}

/// `value`'s text, cut; none when it isn't one or says nothing.
pub(super) fn said(value: &Value, most: usize) -> Option<String> {
    let text = value.as_str()?.trim();
    (!text.is_empty()).then(|| clip(text, most))
}

/// What the agent of a session said.
#[derive(Default)]
pub struct Told {
    /// Its to-do: what the list says of it, and its tasks.
    todo: Option<(Value, Value)>,
    /// How many times it was written: the list says it, so whoever reads the
    /// tasks knows they changed when no count did.
    rev: u64,
    /// Its subagents, and how many times what is said of them changed.
    agents: Agents,
    agents_rev: u64,
    /// What it, its subagents and the user told each other since the last list.
    letters: Letters,
    /// What it was last asked, did and said.
    recent: Recent,
    /// What its conversation file says of before it was heard, once read.
    past: Option<Value>,
    /// Why its last turn failed.
    failed: Option<String>,
    /// What linked machines call it while they reach it.
    activation: Option<String>,
    /// The ask tool calls under way, by call, with what they were given.
    asks: Vec<(String, Value)>,
    /// The `/resume`s asked of its agent, by the id their answer carries.
    switches: Vec<String>,
    /// It went to another conversation, whose file isn't known yet.
    moved: bool,
    /// It went to another conversation since [`Self::left`] was asked.
    left: bool,
    /// Something the list says may have changed since [`Self::changed`].
    news: bool,
}

impl Told {
    /// Take in the agent's next `record`: every one, in the order it wrote
    /// them, so nothing of a conversation it left follows the change.
    pub fn note(&mut self, record: &Value) {
        if self.leaves(record) {
            *self = Self {
                moved: true,
                left: true,
                news: true,
                // Never the same one twice: these are others.
                agents_rev: self.agents_rev,
                ..Self::default()
            };
        } else {
            if record["type"] == "compaction_end" {
                self.forgets("context");
            }
            self.recent.hears(record);
            self.news |= self.hears(record);
            self.news |= self.is_called(record);
            if self.agents.hears(record) {
                self.agents_rev += 1;
                self.news = true;
            }
            let agents = &self.agents;
            self.news |= self
                .letters
                .hears(record, || agents.there(), |id| agents.called(id));
        }
    }

    /// The user's `text` went to its agent, which answers it with `id`.
    pub fn wrote(&mut self, id: &str, text: String) {
        self.letters.wrote(id, text);
    }

    /// The messages the next list tells, once.
    pub fn letters(&mut self) -> Vec<Value> {
        self.letters.take()
    }

    /// Whether there is one to tell.
    pub fn has_letters(&self) -> bool {
        self.letters.any()
    }

    /// Whether something the list says may have changed since the last time.
    pub fn changed(&mut self) -> bool {
        std::mem::take(&mut self.news)
    }

    /// Whether it went to another conversation since the last time, whose
    /// file is then to be asked for.
    pub fn left(&mut self) -> bool {
        std::mem::take(&mut self.left)
    }

    /// Remember that `command`, tagged for its agent, asks it to go to
    /// another conversation, when it is a `/resume`: only its id tells the
    /// answer from another one's.
    pub fn asked(&mut self, command: &Value) {
        let payload = command["message"]
            .as_str()
            .and_then(|message| message.strip_prefix(PROMPT_COMMAND))
            .and_then(|payload| serde_json::from_str::<Value>(payload).ok());
        if let Some(payload) = payload.filter(|payload| payload["method"] == "switch_session")
            && let Some(id) = payload["requestId"].as_str()
        {
            if self.switches.len() == ASKS_MOST {
                self.switches.remove(0);
            }
            self.switches.push(id.into());
        }
    }

    /// Whether `record` confirms that its agent changed conversation; one
    /// refused or cancelled leaves it where it was.
    fn leaves(&mut self, record: &Value) -> bool {
        match record["type"].as_str() {
            Some("response") => {
                matches!(
                    record["command"].as_str(),
                    Some("new_session" | "switch_session" | "fork" | "clone")
                ) && record["success"] == true
                    && record["data"]["cancelled"] != true
            }
            Some("extension_ui_request") if record["widgetKey"] == WIDGET_KEY => {
                let line = record["widgetLines"][0].as_str().unwrap_or_default();
                let answer: Value = serde_json::from_str(line).unwrap_or_default();
                let asked = |id: &String| answer["requestId"] == id.as_str();
                let Some(ix) = self.switches.iter().position(asked) else {
                    return false;
                };
                self.switches.remove(ix);
                answer["ok"] == true && answer["data"]["changed"] == true
            }
            _ => false,
        }
    }

    /// Take in what linked machines call it, when `record` is its agent's
    /// answer to `session_intercom`, whoever asked; whether that changed.
    fn is_called(&mut self, record: &Value) -> bool {
        let line = record["widgetLines"][0].as_str().unwrap_or_default();
        if record["widgetKey"] != WIDGET_KEY || !line.contains("\"activationId\"") {
            return false;
        }
        let answer: Value = serde_json::from_str(line).unwrap_or_default();
        let activation = answer["data"].get("activationId");
        let Some(activation) = activation.filter(|_| answer["ok"] == true) else {
            return false;
        };
        let now = activation.as_str().map(str::to_owned);
        let before = std::mem::replace(&mut self.activation, now);
        before != self.activation
    }

    /// Its agent stops, as it goes to sleep: nobody reaches it until the next
    /// one says what it is called.
    pub fn sleeps(&mut self) {
        self.activation = None;
    }

    /// Take in `event`; whether something the list says may have changed.
    fn hears(&mut self, event: &Value) -> bool {
        let call = event["toolCallId"].as_str().unwrap_or_default();
        match event["type"].as_str() {
            Some("tool_execution_start")
                if matches!(
                    event["toolName"].as_str(),
                    Some("ask_user_question" | "ask_user_choice")
                ) && self.asks.len() < ASKS_MOST =>
            {
                self.asks.push((call.into(), event["args"].clone()));
                false
            }
            Some("tool_execution_end") => {
                self.asks.retain(|(asked, _)| asked != call);
                let todo = event["toolName"] == "todo";
                let Some(tasks) = todo
                    .then(|| todo_tasks(&event["result"]["details"]))
                    .flatten()
                else {
                    return false;
                };
                self.rev += 1;
                self.todo = todo_of(tasks, self.rev);
                self.forgets("todo");
                true
            }
            Some("message_end") => {
                let message = &event["message"];
                let failed = match message["role"].as_str() {
                    Some("assistant") if message["stopReason"] == "error" => Some(
                        said(&message["errorMessage"], FAILURE_LETTERS)
                            .unwrap_or_else(|| "The provider returned an error".into()),
                    ),
                    Some("assistant" | "user") => None,
                    _ => return false,
                };
                let changed = failed != self.failed;
                self.failed = failed;
                changed
            }
            Some("agent_settled") => {
                self.asks.clear();
                // The user stopped it, maybe between two tries.
                event["aborted"] == true && self.failed.take().is_some()
            }
            _ => false,
        }
    }

    /// The file of its conversation was read: `another` than the one known, or
    /// that one, or the first. Unless it said so itself, its to-do and its
    /// subagents were the other's. A change it said is over either way: it
    /// says nothing of a later one. Whether it forgot them.
    pub fn file(&mut self, another: bool) -> bool {
        let left = !std::mem::take(&mut self.moved) && another;
        if left {
            self.todo = None;
            self.agents = Agents::default();
            self.recent = Recent::default();
            self.past = None;
            self.activation = None;
        }
        left
    }

    /// Its agent's answer to `get_state`.
    pub fn state(&mut self, state: &Value) {
        self.recent.state(state);
    }

    /// Whether its conversation file is still to be read: never the one of a
    /// conversation it left.
    pub fn wants_past(&self) -> bool {
        self.past.is_none() && !self.moved
    }

    /// Its agent said how `field` is now: what its file said is over.
    fn forgets(&mut self, field: &str) {
        if let Some(Value::Object(past)) = &mut self.past {
            past.remove(field);
        }
    }

    /// What [`recent::past`] read.
    pub fn remember(&mut self, past: Value) {
        self.past = Some(past);
    }

    /// What the list says of it: its to-do while it is `running`, why it
    /// failed while it is `idle`, its subagents while it is `awake`, and what
    /// linked machines call it.
    pub fn listed(&self, running: bool, idle: bool, awake: bool) -> Map<String, Value> {
        let mut listed = Map::new();
        if let Some((summary, _)) = self.todo.as_ref().filter(|_| running) {
            listed.insert("todo".into(), summary.clone());
        }
        if let Some(why) = self.failed.as_ref().filter(|_| idle) {
            listed.insert("failed".into(), json!(why));
        }
        let agents = self.agents.listed(running, self.agents_rev);
        if let Some(agents) = agents.filter(|_| awake) {
            listed.insert("subagents".into(), agents);
        }
        if let Some(activation) = &self.activation {
            listed.insert("activationId".into(), json!(activation));
        }
        listed
    }

    /// All of it, also while it rests or sleeps, when nothing of it is at work
    /// (`running`): what it was asked, did and said, its tasks, its subagents,
    /// and what was said about the open question, the dialog `id` with that
    /// `title`.
    pub fn details(&self, running: bool, question: Option<(&str, &str)>) -> Value {
        let mut details = Value::Object(self.recent.details(running));
        // An older server leaves these out without saying so.
        details["card"] = json!(true);
        details["subagents"] = self.agents.all(running).into();
        if let Some((_, tasks)) = &self.todo {
            details["todo"] = tasks.clone();
        }
        if let Some(past) = &self.past {
            recent::fill(&mut details, past);
        }
        if let Some((id, title)) = question
            && let Some(about) = self.about(title)
        {
            details["question"] = about;
            details["question"]["id"] = json!(id);
        }
        checked(&details)
    }

    /// What its subagent `id` is about.
    pub fn subagent(&self, id: &str, running: bool) -> Value {
        let about = self.agents.about(id, running);
        about.map_or_else(|| json!({}), |about| checked(&json!({"subagent": about})))
    }

    /// What an ask call said of the question a dialog shows as `title`; none
    /// unless exactly one is asked with it.
    fn about(&self, title: &str) -> Option<Value> {
        let asked = self.asks.iter().flat_map(|(_, args)| {
            let questions = args["questions"].as_array().map(Vec::as_slice);
            let questions = questions.unwrap_or(std::slice::from_ref(args));
            let of = questions.len();
            questions
                .iter()
                .enumerate()
                .map(move |(ix, question)| (ix + 1, of, question))
        });
        let mut same = asked.filter(|(_, _, question)| {
            let text = question["question"].as_str().unwrap_or_default();
            // As `ask_user_question` titles its dialogs.
            let header = question["header"].as_str();
            title == text || header.is_some_and(|header| title == format!("{header}: {text}"))
        });
        let (number, of, question) = same.next().filter(|_| same.next().is_none())?;
        // Never an option's `value`: it is the token of the answer.
        let options = question["options"].as_array().into_iter().flatten();
        let descriptions: Map<String, Value> = options
            .filter_map(|option| {
                Some((
                    option["label"].as_str()?.into(),
                    option["description"].clone(),
                ))
            })
            .collect();
        Some(
            json!({"number": number, "of": of, "descriptions": descriptions,
            "context": question["context"]}),
        )
    }
}

fn todo_of(mut tasks: Vec<TodoTask>, rev: u64) -> Option<(Value, Value)> {
    // Dropped ones aren't counted (S31).
    tasks.retain(|task| task.status != "dropped");
    if tasks.is_empty() {
        return None;
    }
    let progress = Progress::of(&tasks);
    let doing = tasks.iter().filter(|task| task.status == "in_progress");
    let mut summary = json!({"done": progress.done, "doing": doing.count(),
        "blocked": progress.blocked, "total": progress.total, "rev": rev});
    if let Some(task) = current(&tasks).filter(|task| task.status == "in_progress") {
        summary["now"] = json!(clip(&task.title, NOW_LETTERS));
    }
    let tasks: Vec<Value> = tasks
        .iter()
        .take(TASKS_MOST)
        .map(|task| {
            json!({"title": clip(&task.title, LINE_LETTERS), "status": task.status,
                "note": task.note.as_deref().map(|note| clip(note, LINE_LETTERS))})
        })
        .collect();
    Some((summary, tasks.into()))
}

/// What a list says of a session's to-do (`todo`), from a server of any
/// version: only its counts and the task under way, cut.
pub fn checked_summary(todo: &Value) -> Option<Value> {
    let count = |field: &str| todo[field].as_u64().filter(|n| *n <= 10_000);
    let (done, doing, blocked) = (count("done")?, count("doing")?, count("blocked")?);
    let total = count("total").filter(|total| *total > 0 && done + doing + blocked <= *total)?;
    let mut summary = json!({"done": done, "doing": doing, "blocked": blocked, "total": total,
        "rev": todo["rev"].as_u64()?});
    if let Some(now) = said(&todo["now"], NOW_LETTERS) {
        summary["now"] = json!(now);
    }
    Some(summary)
}

/// Why a list says a session's last turn failed, cut.
pub fn checked_failure(failed: &Value) -> Option<String> {
    said(failed, FAILURE_LETTERS)
}

/// The dialog `request` whole, when the list has no room for all of it.
pub fn dialog(request: &UiRequest) -> Option<Value> {
    let (method, mut dialog) = match &request.method {
        UiMethod::Select { title, options } => {
            ("select", json!({"title": title, "options": options}))
        }
        UiMethod::Confirm { title, message } => {
            ("confirm", json!({"title": title, "message": message}))
        }
        UiMethod::Input { title, placeholder } => {
            ("input", json!({"title": title, "placeholder": placeholder}))
        }
        UiMethod::Editor { title, prefill } => {
            ("editor", json!({"title": title, "prefill": prefill}))
        }
        _ => return None,
    };
    let listed = Question::of(request, 0);
    if method != "editor" && listed.is_some_and(|question| !question.cut) {
        return None;
    }
    dialog["id"] = json!(request.id);
    dialog["method"] = json!(method);
    Some(dialog)
}

/// A dialog from a server of any version, only what is known of it. It is
/// never cut: nobody answers what they can't read whole.
fn checked_dialog(dialog: &Value) -> Option<Value> {
    let method = dialog["method"].as_str()?;
    if !["select", "confirm", "input", "editor"].contains(&method) {
        return None;
    }
    let mut checked = json!({"id": dialog["id"].as_str()?, "method": method});
    for field in ["title", "message", "placeholder", "prefill"] {
        if let Some(text) = dialog[field].as_str() {
            checked[field] = json!(text);
        }
    }
    if method == "select" {
        let options = dialog["options"].as_array()?;
        if !options.iter().all(Value::is_string) {
            return None;
        }
        checked["options"] = json!(options);
    }
    Some(checked)
}

/// A session's details from a server of any version: only what is known of
/// them, each text cut but its dialog's, and nothing in place of what doesn't
/// come.
pub fn checked(details: &Value) -> Value {
    let mut checked = Value::Object(recent::checked(details));
    if details["card"] == true {
        checked["card"] = json!(true);
    }
    let tasks = details["todo"].as_array().into_iter().flatten();
    let tasks: Vec<Value> = tasks
        .filter_map(|task| {
            let title = said(&task["title"], LINE_LETTERS)?;
            let status = task["status"].as_str().filter(|s| STATUSES.contains(s));
            let mut line = json!({"title": title, "status": status.unwrap_or("pending")});
            if let Some(note) = said(&task["note"], LINE_LETTERS) {
                line["note"] = json!(note);
            }
            Some(line)
        })
        .take(TASKS_MOST)
        .collect();
    if !tasks.is_empty() {
        checked["todo"] = tasks.into();
    }
    let all = agents::checked_all(&details["subagents"]);
    if !all.is_empty() {
        checked["subagents"] = all.into();
    }
    if let Some(about) = agents::checked_about(&details["subagent"]) {
        checked["subagent"] = about;
    }
    if let Some(dialog) = checked_dialog(&details["dialog"]) {
        checked["dialog"] = dialog;
    }
    let question = &details["question"];
    if let (Some(id), Some(number), Some(of)) = (
        question["id"].as_str(),
        question["number"].as_u64(),
        question["of"].as_u64(),
    ) {
        checked["question"] = json!({"id": id, "number": number, "of": of});
        // With `bare`, a name stays though nothing is said of it.
        let texts = |from: &Value, most: usize, bare: bool, wanted: &dyn Fn(&str) -> bool| {
            let texts = from.as_object().into_iter().flatten();
            let texts: Map<String, Value> = texts
                .filter(|(name, _)| wanted(name))
                .filter_map(|(name, text)| {
                    let text = said(text, most).or(bare.then(String::new))?;
                    Some((name.clone(), json!(text)))
                })
                .take(OPTIONS_MOST)
                .collect();
            (!texts.is_empty()).then_some(texts)
        };
        let short = |label: &str| label.len() <= 4 * LINE_LETTERS;
        if let Some(found) = texts(&question["descriptions"], LINE_LETTERS, true, &short) {
            checked["question"]["descriptions"] = found.into();
        }
        let known = |name: &str| CONTEXT.contains(&name);
        if let Some(found) = texts(&question["context"], CONTEXT_LETTERS, false, &known) {
            checked["question"]["context"] = found.into();
        }
    }
    checked
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn details_from_any_server_are_cut_and_only_what_is_known() {
        let long = "é".repeat(5000);
        let tasks: Vec<Value> = (0..500)
            .map(|_| json!({"title": long, "status": "odd", "note": long, "x": long}))
            .collect();
        let descriptions: Map<String, Value> =
            (0..500).map(|ix| (ix.to_string(), json!(long))).collect();
        let context: Map<String, Value> = CONTEXT
            .into_iter()
            .chain(["x"])
            .map(|name| (name.into(), json!(long)))
            .collect();
        let whole = checked(&json!({"todo": tasks, "x": long, "question": {"id": "q",
            "number": 1, "of": 2, "x": long, "descriptions": descriptions, "context": context}}));
        assert_eq!(whole["todo"].as_array().unwrap().len(), TASKS_MOST);
        assert_eq!(whole["todo"][0]["status"], "pending");
        assert_eq!(whole["question"]["context"].as_object().unwrap().len(), 5);
        let letters = whole.to_string().chars().count();
        assert!(letters < 80_000, "{letters}");
        assert_eq!(checked(&whole), whole, "checked again by the host");
        for odd in [
            json!(null),
            json!([1]),
            json!({"todo": 1, "question": {"id": 1}}),
            json!({"dialog": {"id": "q", "method": "notify"}}),
            json!({"dialog": {"id": "q", "method": "select", "options": ["A", 1]}}),
        ] {
            assert_eq!(checked(&odd), json!({}));
        }
    }

    #[test]
    fn an_option_nobody_described_is_still_said() {
        let question = json!({"id": "q", "number": 1, "of": 1,
            "descriptions": {"The guide": "5 pages", "The website": ""}});
        assert_eq!(
            checked(&json!({"question": question}))["question"]["descriptions"],
            json!({"The guide": "5 pages", "The website": ""})
        );
    }

    /// What its file said doesn't come back once its agent says it is over.
    #[test]
    fn what_its_agent_cleared_is_not_told_from_its_file() {
        let mut told = Told::default();
        told.remember(json!({"asked": "Fix it", "context": {"tokens": 5},
            "todo": [{"title": "Find it", "status": "done"}]}));
        assert_eq!(told.details(false, None)["context"], json!({"tokens": 5}));
        told.note(&json!({"type": "compaction_end"}));
        told.note(
            &json!({"type": "tool_execution_end", "toolName": "todo", "toolCallId": "t",
            "result": {"details": {"gentleTodo": {"tasks": []}}}}),
        );
        let details = told.details(false, None);
        assert_eq!(details.get("context"), None);
        assert_eq!(details.get("todo"), None);
        assert_eq!(details["asked"], "Fix it");
    }

    #[test]
    fn a_lists_todo_from_any_server_must_add_up() {
        let todo =
            json!({"done": 1, "doing": 1, "blocked": 0, "total": 3, "rev": 7, "now": "Do", "x": 1});
        let good = json!({"done": 1, "doing": 1, "blocked": 0, "total": 3, "rev": 7, "now": "Do"});
        assert_eq!(checked_summary(&todo), Some(good));
        for (field, odd) in [
            ("total", json!(1)),
            ("total", json!(1e9)),
            ("done", json!("1")),
        ] {
            let mut todo = todo.clone();
            todo[field] = odd;
            assert_eq!(checked_summary(&todo), None, "{todo}");
        }
    }
}
