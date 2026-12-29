//! What a session was last asked, what it did and said since, and the model
//! and context it runs with: its card in the Command center. Taken from the
//! messages its agent writes, or from its conversation file for what was said
//! before this server heard it.

use gentle_core::command_center::one_line;
use gentle_core::sessions::branch;
use gentle_core::tools;
use gentle_core::transcript::is_agent_wake;
use serde_json::{Map, Value, json};

use super::details::{Told, said};

const ASKED_LETTERS: usize = 1000;
const SAID_LETTERS: usize = 2000;
const STEP_LETTERS: usize = 160;
const MODEL_LETTERS: usize = 120;
/// The latest steps told.
const STEPS: usize = 6;

/// What of it the file is read for.
const FIELDS: [&str; 6] = ["asked", "said", "steps", "model", "context", "todo"];

#[derive(Default)]
pub struct Recent {
    asked: Option<String>,
    said: Option<String>,
    /// The tools it used: the call, what it says and how it went.
    steps: Vec<(String, String, &'static str)>,
    model: Option<String>,
    effort: Option<String>,
    /// How much of its context is used, and how much there is.
    tokens: Option<u64>,
    window: Option<u64>,
    /// When its conversation was last compacted: what was used before says
    /// nothing of now.
    compacted: Option<u64>,
}

impl Recent {
    /// Take in the agent's next `event`.
    pub fn hears(&mut self, event: &Value) {
        match event["type"].as_str() {
            Some("message_end") => self.message(&event["message"]),
            Some("thinking_level_changed") => self.effort = said(&event["level"], MODEL_LETTERS),
            Some("compaction_end") => self.tokens = None,
            Some("response") if event["success"] == true => match event["command"].as_str() {
                Some("get_state") => self.state(&event["data"]),
                Some("set_model") => self.runs_on(&event["data"]),
                Some("get_session_stats") => {
                    let usage = &event["data"]["contextUsage"];
                    self.tokens = usage["tokens"].as_u64();
                    self.window = usage["contextWindow"].as_u64().or(self.window);
                }
                _ => {}
            },
            _ => {}
        }
    }

    /// What its agent's `get_state` answered.
    pub fn state(&mut self, state: &Value) {
        self.runs_on(&state["model"]);
        self.effort = said(&state["thinkingLevel"], MODEL_LETTERS).or(self.effort.take());
    }

    fn runs_on(&mut self, model: &Value) {
        if let Some(id) = said(&model["id"], MODEL_LETTERS) {
            self.model = Some(id);
            self.window = model["contextWindow"].as_u64();
        }
    }

    fn message(&mut self, message: &Value) {
        let content = &message["content"];
        let at = message["timestamp"].as_u64();
        match message["role"].as_str() {
            Some("user") => {
                let text = content.as_str().or_else(|| {
                    let mut blocks = content.as_array()?.iter();
                    blocks.find_map(|block| block["text"].as_str())
                });
                let text = text.filter(|text| !is_agent_wake(text)).unwrap_or_default();
                let text = gentle_core::attachments::summary(text);
                if let Some(asked) = said(&json!(text), ASKED_LETTERS) {
                    self.asked = Some(asked);
                }
            }
            Some("assistant") => {
                for block in content.as_array().into_iter().flatten() {
                    match block["type"].as_str() {
                        Some("text") => {
                            self.said = said(&block["text"], SAID_LETTERS).or(self.said.take());
                        }
                        Some("toolCall") => {
                            let name = block["name"].as_str().unwrap_or_default();
                            let step = tools::summarize(name, &block["arguments"], &Value::Null);
                            let step = format!("{} {}", step.title, step.subject);
                            let call = block["id"].as_str().unwrap_or_default().to_string();
                            self.steps
                                .push((call, one_line(&step, STEP_LETTERS), "running"));
                        }
                        _ => {}
                    }
                }
                self.steps.drain(..self.steps.len().saturating_sub(STEPS));
                // A turn cut short doesn't say what it used, as Pi counts it.
                if ["error", "aborted"]
                    .iter()
                    .any(|how| message["stopReason"] == *how)
                {
                    return;
                }
                if let Some(model) = said(&message["model"], MODEL_LETTERS)
                    && self.model.as_ref() != Some(&model)
                {
                    self.model = Some(model);
                    self.window = None;
                }
                let usage = &message["usage"];
                let parts = ["input", "output", "cacheRead", "cacheWrite"];
                let used = parts.iter().filter_map(|part| usage[*part].as_u64()).sum();
                if used > 0
                    && self
                        .compacted
                        .is_none_or(|then| at.is_some_and(|at| at > then))
                {
                    self.tokens = Some(used);
                }
            }
            Some("toolResult") => {
                let call = message["toolCallId"].as_str().unwrap_or_default();
                let done = if message["isError"] == true {
                    "failed"
                } else {
                    "done"
                };
                for step in self.steps.iter_mut().filter(|(of, ..)| of == call) {
                    step.2 = done;
                }
            }
            Some("compactionSummary") => self.compacted = at,
            _ => {}
        }
    }

    /// What is known of it. Without a turn `running` no step is under way: one
    /// that never ended isn't told, as how it went isn't known.
    pub fn details(&self, running: bool) -> Map<String, Value> {
        let mut details = Map::new();
        let steps = self.steps.iter();
        let steps: Vec<Value> = steps
            .filter(|(.., state)| running || *state != "running")
            .map(|(_, text, state)| json!({"text": text, "state": state}))
            .collect();
        let context = self.tokens.map(|used| match self.window {
            Some(window) => json!({"tokens": used, "window": window}),
            None => json!({"tokens": used}),
        });
        for (name, value) in [
            ("asked", self.asked.as_ref().map(|text| json!(text))),
            ("said", self.said.as_ref().map(|text| json!(text))),
            ("steps", (!steps.is_empty()).then(|| steps.into())),
            ("model", self.model.as_ref().map(|text| json!(text))),
            ("effort", self.effort.as_ref().map(|text| json!(text))),
            ("context", context),
        ] {
            if let Some(value) = value {
                details.insert(name.into(), value);
            }
        }
        details
    }
}

/// What the conversation in `file` says of its session; none when it isn't
/// there or can't be read here.
pub fn past(file: &str) -> Option<Value> {
    let messages = branch::messages(&std::fs::read_to_string(file).ok()?)?;
    let mut told = Told::default();
    for message in messages {
        // A to-do is told by the end of its call, whose result this is.
        if message["role"] == "toolResult" {
            told.note(
                &json!({"type": "tool_execution_end", "toolName": message["toolName"],
                "toolCallId": message["toolCallId"], "result": {"details": message["details"]}}),
            );
        }
        told.note(&json!({"type": "message_end", "message": message}));
    }
    Some(told.details(false, None))
}

/// Put in `details` what only `past` has.
pub fn fill(details: &mut Value, past: &Value) {
    for name in FIELDS {
        if details[name].is_null() && !past[name].is_null() {
            details[name] = past[name].clone();
        }
    }
}

/// The same from a server of any version, cut and only what is known of it.
pub fn checked(details: &Value) -> Map<String, Value> {
    let mut checked = Map::new();
    for (name, most) in [
        ("asked", ASKED_LETTERS),
        ("said", SAID_LETTERS),
        ("model", MODEL_LETTERS),
        ("effort", MODEL_LETTERS),
    ] {
        if let Some(text) = said(&details[name], most) {
            checked.insert(name.into(), json!(text));
        }
    }
    let steps = checked_steps(&details["steps"]);
    if !steps.is_empty() {
        checked.insert("steps".into(), steps.into());
    }
    let context = &details["context"];
    if let Some(tokens) = context["tokens"].as_u64() {
        let mut used = json!({"tokens": tokens});
        if let Some(window) = context["window"].as_u64().filter(|window| *window > 0) {
            used["window"] = json!(window);
        }
        checked.insert("context".into(), used);
    }
    checked
}

pub fn checked_steps(steps: &Value) -> Vec<Value> {
    let steps = steps.as_array().into_iter().flatten().take(STEPS);
    let steps = steps.filter_map(|step| {
        let state = step["state"].as_str();
        let state = state.filter(|state| ["running", "failed", "done"].contains(state))?;
        Some(json!({"text": said(&step["text"], STEP_LETTERS)?, "state": state}))
    });
    steps.collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_card_from_any_server_is_cut_and_only_what_is_known() {
        let long = "é".repeat(5000);
        let step = json!({"text": long, "state": "done"});
        let card = json!({"asked": long, "said": long, "model": long, "effort": long, "x": long,
            "steps": vec![step; 100], "context": {"tokens": 5, "window": 0, "x": long}});
        let card = Value::Object(checked(&card));
        assert!(card.to_string().chars().count() < 5000);
        assert_eq!(card["context"], json!({"tokens": 5}));
        assert_eq!(Value::Object(checked(&card)), card, "checked again");
        let odd = json!({"asked": 1, "said": " ", "steps": {}, "context": 3, "model": null});
        assert!(checked(&odd).is_empty());
    }

    /// Its agent's own count wins, and a model of another size leaves the old
    /// one behind.
    #[test]
    fn the_context_is_the_one_of_the_model_it_runs_on() {
        let mut recent = Recent::default();
        let answers = |command: &str, data: Value| json!({"type": "response", "command": command, "success": true, "data": data});
        recent.state(&json!({"model": {"id": "a", "contextWindow": 200}, "thinkingLevel": "low"}));
        let usage = json!({"tokens": 50, "contextWindow": 200});
        recent.hears(&answers(
            "get_session_stats",
            json!({"contextUsage": usage}),
        ));
        let context = |recent: &Recent| recent.details(false)["context"].clone();
        assert_eq!(context(&recent), json!({"tokens": 50, "window": 200}));
        recent.hears(&answers(
            "set_model",
            json!({"id": "b", "contextWindow": 1000}),
        ));
        assert_eq!(context(&recent), json!({"tokens": 50, "window": 1000}));
        let said = json!({"role": "assistant", "model": "c", "content": [], "usage": {"input": 7}});
        recent.hears(&json!({"type": "message_end", "message": said}));
        assert_eq!(
            context(&recent),
            json!({"tokens": 7}),
            "how much c holds isn't known"
        );
    }
}
