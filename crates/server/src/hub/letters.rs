//! What the sessions, their subagents and the user tell each other, for the
//! phone's Command center: which records are a message, from whom and to whom,
//! by `gentle_core::command_center`'s rules. Only what an agent says as it
//! happens is one: never its history, nor what comes with a snapshot. Each
//! goes once, in the next list its server sends, and the hub hands it to the
//! phones there then.

use std::collections::VecDeque;

use gentle_core::command_center::{End, LETTER_MOST, Launches, Letter, Said, one_line, writes};
use gentle_core::transcript::content_text;
use pi_rpc::desktop_rpc::PROMPT_COMMAND;
use pi_rpc::extensions::{RELOAD_MODELS, STOP_RUN_AGENT};
use serde_json::{Value, json};

use super::details::said;

const ID_MOST: usize = 256;
const NAME_LETTERS: usize = 80;

/// The most messages of a session in one list, the latest ones, and the most
/// calls and prompts under way whose words are remembered.
const LETTERS_MOST: usize = 8;
const CALLS_MOST: usize = 32;

/// The messages the hub keeps for phones that read slowly, and the ids it
/// remembers to know the ones that two sources tell.
const KEPT: usize = 64;

const KINDS: [&str; 6] = ["task", "message", "reply", "question", "result", "failure"];

/// The messages of a session that no list told yet.
#[derive(Default)]
pub struct Letters {
    launches: Launches,
    /// What the calls that write to somebody were given, by call.
    calls: Vec<(String, Value)>,
    /// What the user wrote, by the id its agent answers it with.
    wrote: Vec<(String, String)>,
    told: Vec<Value>,
}

impl Letters {
    /// Take in `record`, with the id and the agent of each subagent `there`
    /// now, and what each one is `called`; whether there is something to tell.
    pub fn hears(
        &mut self,
        record: &Value,
        there: impl Fn() -> Vec<(String, String)>,
        called: impl Fn(&str) -> Option<String>,
    ) -> bool {
        let part = |key: &str| record[key].as_str().unwrap_or_default();
        let (call, tool) = (part("toolCallId"), part("toolName"));
        let mut letters = match part("type") {
            "tool_execution_start" if writes(tool) => {
                let args = &record["args"];
                self.launches.started(call, tool, args, &there());
                keep(&mut self.calls, call, args.clone());
                Vec::new()
            }
            "tool_execution_end" if writes(tool) => {
                let args = taken(&mut self.calls, call).unwrap_or_default();
                let result = &record["result"];
                let text = content_text(&result["content"]);
                let failed = record["isError"] == true;
                self.launches
                    .ended(call, tool, &args, failed, &result["details"], &text)
            }
            "message_end" if record["message"]["role"] == "custom" => {
                let message = &record["message"];
                let kind = message["customType"].as_str().unwrap_or_default();
                let text = content_text(&message["content"]);
                let letter = Letter::received(kind, &message["details"], &text);
                letter.into_iter().collect()
            }
            "response" => {
                let wrote = taken(&mut self.wrote, part("id"));
                if let Some(text) = wrote.filter(|_| record["success"] == true) {
                    self.tell(json!({"from": {"you": true}, "to": {}, "said": "message",
                        "text": text}));
                    return true;
                }
                return false;
            }
            // Where the subagents are told.
            "extension_ui_request" => Vec::new(),
            _ => return false,
        };
        if !self.launches.is_empty() {
            letters.extend(self.launches.listed(&there()));
        }
        for letter in &letters {
            self.tell(entry(letter, &called));
        }
        !letters.is_empty()
    }

    /// The user's `text` ([`written`]) went to its agent, which answers it
    /// with `id`.
    pub fn wrote(&mut self, id: &str, text: String) {
        keep(&mut self.wrote, id, text);
    }

    fn tell(&mut self, letter: Value) {
        if self.told.len() == LETTERS_MOST {
            self.told.remove(0);
        }
        self.told.push(letter);
    }

    /// Whether there is something to tell.
    pub fn any(&self) -> bool {
        !self.told.is_empty()
    }

    /// What there is to tell, which isn't told again.
    pub fn take(&mut self) -> Vec<Value> {
        std::mem::take(&mut self.told)
    }
}

/// What the user writes to a session with `command`, when it is a message.
pub fn written(command: &Value) -> Option<String> {
    let kind = command["type"].as_str()?;
    let text = command["message"].as_str()?;
    let of_the_app = [PROMPT_COMMAND, STOP_RUN_AGENT, RELOAD_MODELS]
        .iter()
        .any(|c| text.starts_with(c));
    if !["prompt", "steer", "follow_up"].contains(&kind) || of_the_app {
        return None;
    }
    let text = one_line(text, LETTER_MOST);
    (!text.is_empty()).then_some(text)
}

fn keep<T>(kept: &mut Vec<(String, T)>, id: &str, what: T) {
    if kept.len() == CALLS_MOST {
        kept.remove(0);
    }
    kept.push((id.into(), what));
}

fn taken<T>(kept: &mut Vec<(String, T)>, id: &str) -> Option<T> {
    let ix = kept.iter().position(|(of, _)| of == id)?;
    Some(kept.remove(ix).1)
}

fn entry(letter: &Letter, called: impl Fn(&str) -> Option<String>) -> Value {
    let end = |end: &End| match end {
        End::Itself => json!({}),
        End::Subagent(id) => json!({"subagent": id, "name": called(id)}),
        End::Other { id, name } => json!({"session": id, "name": name}),
        End::Linked {
            machine, session, ..
        } => {
            let machine = &gentle_core::intercom::plain_machine(machine).to_owned();
            let name = session.as_ref().map(|name| format!("{name} · {machine}"));
            json!({"linked": true, "name": name.as_ref().unwrap_or(machine)})
        }
    };
    let said = match letter.said {
        Said::Task => "task",
        Said::Message => "message",
        Said::Reply => "reply",
        Said::Question => "question",
        Said::Result => "result",
        Said::Failure => "failure",
    };
    json!({"id": letter.id, "from": end(&letter.from), "to": end(&letter.to), "said": said,
        "text": letter.text})
}

/// The messages the hub hands to the phones, in order.
#[derive(Default)]
pub struct Post {
    /// How many were ever told: a stream begins after them.
    count: u64,
    latest: VecDeque<Value>,
    known: VecDeque<String>,
    /// The messages between linked machines that one end told, by the id the
    /// other one tells them by: who told it, and whether it wrote it.
    halves: VecDeque<(String, Value, bool)>,
}

impl Post {
    pub fn count(&self) -> u64 {
        self.count
    }

    /// The ones told since `count` was `since`, but for those too old to be
    /// kept.
    pub fn since(&self, since: u64) -> Vec<Value> {
        let new = self.count.saturating_sub(since) as usize;
        let skipped = self.latest.len().saturating_sub(new);
        self.latest.iter().skip(skipped).cloned().collect()
    }

    /// Take in what a list of `machine` says that its `session` wrote or got;
    /// `find` says which listed session has a Pi id. That server may be of any
    /// version: what isn't whole is left out, and each text cut again.
    pub fn take(
        &mut self,
        machine: &str,
        session: &str,
        letters: &Value,
        find: impl Fn(&str) -> Option<(String, String)>,
    ) {
        let here = |agent: Option<&str>| {
            let mut party = json!({"machine": machine, "session": session});
            if let Some(agent) = agent {
                party["agent"] = json!(agent);
            }
            party
        };
        let id = |value: &Value| -> Option<String> {
            let id = value.as_str()?;
            (!id.is_empty() && id.len() <= ID_MOST).then(|| id.into())
        };
        let party = |end: &Value| {
            let named = |mut party: Value| {
                if let Some(name) = said(&end["name"], NAME_LETTERS) {
                    party["name"] = json!(name);
                }
                party
            };
            if end["you"] == true {
                Some(json!({"you": true}))
            } else if !end["subagent"].is_null() {
                Some(named(here(Some(&id(&end["subagent"])?))))
            } else if end["linked"] == true {
                Some(named(json!({})))
            } else if !end["session"].is_null() {
                let found = find(&id(&end["session"])?);
                Some(match found {
                    Some((machine, session)) => json!({"machine": machine, "session": session}),
                    None => named(json!({})),
                })
            } else {
                end.is_object().then(|| here(None))
            }
        };
        let letters = letters.as_array().into_iter().flatten().take(LETTERS_MOST);
        for letter in letters {
            let kind = letter["said"].as_str().filter(|kind| KINDS.contains(kind));
            let (Some(kind), Some(text)) = (kind, said(&letter["text"], LETTER_MOST)) else {
                continue;
            };
            let (Some(mut from), Some(mut to)) = (party(&letter["from"]), party(&letter["to"]))
            else {
                continue;
            };
            if let Some(id) = id(&letter["id"]) {
                // Between two sessions both ends tell it, by the same id; a
                // subagent's is only of its session.
                let ends = [&letter["from"], &letter["to"]];
                let wrote = letter["to"]["linked"] == true;
                let linked = ends.iter().any(|end| end["linked"] == true);
                let between = linked || ends.iter().any(|end| end["session"].is_string());
                let id = match between {
                    true => id,
                    false => format!("{machine}\n{session}\n{id}"),
                };
                if self.known.contains(&id) {
                    continue;
                }
                if linked {
                    let before = self.halves.iter().position(|(known, ..)| *known == id);
                    let Some(ix) = before else {
                        if self.halves.len() == KEPT {
                            self.halves.pop_front();
                        }
                        let own = if wrote { &from } else { &to };
                        self.halves.push_back((id, own.clone(), wrote));
                        self.hand(json!({"from": from, "to": to, "said": kind, "text": text}));
                        continue;
                    };
                    if self.halves[ix].2 == wrote {
                        continue;
                    }
                    if let Some((_, other, _)) = self.halves.remove(ix) {
                        *(if wrote { &mut to } else { &mut from }) = other;
                    }
                }
                if self.known.len() == KEPT {
                    self.known.pop_front();
                }
                self.known.push_back(id);
            }
            self.hand(json!({"from": from, "to": to, "said": kind, "text": text}));
        }
    }

    fn hand(&mut self, letter: Value) {
        if self.latest.len() == KEPT {
            self.latest.pop_front();
        }
        self.latest.push_back(letter);
        self.count += 1;
    }
}

/// Whether `file`, a session's conversation file, is the one of the Pi id
/// `id`: its name ends in it.
pub fn is_of(file: &str, id: &str) -> bool {
    let name = file.rsplit(['/', '\\']).next().unwrap_or_default();
    let name = name.strip_suffix(".jsonl").unwrap_or(name);
    name.rsplit('_').next() == Some(id)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_command_of_the_app_is_nothing_the_user_wrote() {
        let prompt = |text: &str| written(&json!({"type": "prompt", "message": text}));
        assert_eq!(prompt("Fix it"), Some("Fix it".into()));
        assert_eq!(prompt("/gentle:desktop {}"), None);
        assert_eq!(prompt("/gentle-run-agents:stop agent-1"), None);
        assert_eq!(prompt("/gentle-run-agents:reload-models 7"), None);
    }

    #[test]
    fn a_message_between_sessions_is_handed_once_whichever_end_tells_it() {
        let find = |id: &str| {
            ["/s/2026_a-1.jsonl", r"C:\s\2026_b-2.jsonl"]
                .into_iter()
                .zip([("this", "s1"), ("box", "s2")])
                .find(|(file, _)| is_of(file, id))
                .map(|(_, (machine, session))| (machine.to_string(), session.to_string()))
        };
        let mut post = Post::default();
        let (me, there) = (json!({}), |id: &str| json!({"session": id, "name": "Api"}));
        let sent = |from: &Value, to: &Value| json!([{"id": "m1", "from": from, "to": to, "said": "message", "text": "Hi"}]);
        post.take("this", "s1", &sent(&me, &there("b-2")), find);
        post.take("box", "s2", &sent(&there("a-1"), &me), find);
        assert_eq!(
            post.since(0),
            [json!({"from": {"machine": "this", "session": "s1"},
                "to": {"machine": "box", "session": "s2"}, "said": "message", "text": "Hi"})]
        );
        // One that isn't listed has only the name it came with.
        let away = json!([{"from": there("-2"), "to": me, "said": "message", "text": "Hi"}]);
        post.take("this", "s1", &away, find);
        assert_eq!(post.since(1)[0]["from"], json!({"name": "Api"}));
        assert_eq!(post.since(post.count()), [json!(null); 0]);
    }

    /// The phone reads what people call the machine, not the intercom.
    #[test]
    fn a_linked_machine_is_called_by_its_plain_name() {
        let named = |machine: &str, session: Option<&str>| {
            let away = End::Linked {
                machine: machine.into(),
                session: session.map(str::to_owned),
                activation: None,
            };
            let letter = Letter {
                id: None,
                from: End::Itself,
                to: away,
                said: Said::Message,
                text: "Hi".into(),
            };
            entry(&letter, |_| None)["to"]["name"].clone()
        };
        assert_eq!(named("box.app", Some("Api")), "Api · box");
        assert_eq!(named("box.app", None), "box");
        assert_eq!(named("workbox", None), "workbox");
    }

    #[test]
    fn a_message_between_linked_machines_is_whole_with_both_ends_in_any_order() {
        let session = Some("Api".to_string());
        let away = End::Linked {
            machine: "box".into(),
            session,
            activation: None,
        };
        let told = |from: &End, to: &End, id: Option<&str>| {
            let letter = Letter {
                id: id.map(str::to_owned),
                from: from.clone(),
                to: to.clone(),
                said: Said::Message,
                text: "Hi".into(),
            };
            json!([entry(&letter, |_| None)])
        };
        let (one, two) = (
            json!({"machine": "this", "session": "s1"}),
            json!({"machine": "box", "session": "s2"}),
        );
        for first in [true, false] {
            let mut post = Post::default();
            let wrote = |post: &mut Post| {
                let sent = told(&End::Itself, &away, Some("m1"));
                post.take("this", "s1", &sent, |_| None);
            };
            if first {
                wrote(&mut post);
                // Told again, it is no more than that end.
                wrote(&mut post);
                let half = json!({"from": one, "to": {"name": "Api · box"}, "said": "message", "text": "Hi"});
                assert_eq!(post.since(0), [half]);
            }
            let got = told(&away, &End::Itself, Some("m1"));
            post.take("box", "s2", &got, |_| None);
            if !first {
                wrote(&mut post);
            }
            wrote(&mut post);
            let whole = json!({"from": one, "to": two, "said": "message", "text": "Hi"});
            assert_eq!(post.since(1), [whole], "{first}");
        }
        // Without an id nothing says they are the same.
        let mut post = Post::default();
        let sent = told(&End::Itself, &away, None);
        post.take("this", "s1", &sent, |_| None);
        assert_eq!(post.since(0)[0]["to"], json!({"name": "Api · box"}));
    }

    #[test]
    fn messages_from_any_server_are_cut_and_only_what_is_known() {
        let long = "é".repeat(5000);
        let good = json!({"id": long, "from": {"subagent": "a", "name": long, "x": 1}, "to": {},
            "said": "result", "text": long, "x": long});
        let mut odd = vec![json!(null), json!({"text": "Hi"})];
        for (field, value) in [
            ("said", json!("shout")),
            ("text", json!(" ")),
            ("from", json!({"subagent": long})),
            ("to", json!(7)),
        ] {
            let mut letter = good.clone();
            letter[field] = value;
            odd.push(letter);
        }
        let mut post = Post::default();
        post.take("this", "s", &json!(odd), |_| None);
        assert_eq!(post.count(), 0);
        post.take("this", "s", &vec![good; 100].into(), |_| None);
        assert_eq!(post.count(), LETTERS_MOST as u64);
        let one = &post.since(0)[0];
        assert!(one.to_string().chars().count() < 400, "{one}");
        for _ in 0..KEPT {
            post.take(
                "this",
                "s",
                &json!([{"from": {"you": true}, "to": {},
                "said": "message", "text": "Hi"}]),
                |_| None,
            );
        }
        assert_eq!(post.since(0).len(), KEPT);
    }
}
