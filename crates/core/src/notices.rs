//! What a session wrote to the other ones in one turn, as its own conversation
//! tells it: who got it, who couldn't, and what each one answered.

use std::sync::Arc;

use serde_json::Value;

use crate::command_center::{CLAUDE_SENDS, End, ORCHESTRATOR_MESSAGE, linked, other};
use crate::transcript::{Item, NESTED_CALLS, ToolStatus};

/// The tool that writes to another session.
const SENDS: &str = "orchestrator_send_message";

/// What an item of a conversation is for its notices.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Mark {
    /// The user wrote: what is sent from here on is another notice.
    Turn,
    Sent(Sent),
    Heard(Heard),
}

/// A message this session wrote to another one, or tried to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Sent {
    /// The call that did.
    pub call: String,
    /// The address it wrote to, which is the one an answer comes from.
    pub address: String,
    pub to: End,
    pub text: Arc<str>,
    pub failed: bool,
}

/// A message another session wrote to this one.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Heard {
    /// The address that answers it; none when it doesn't say.
    pub from: Option<String>,
    /// What the other machine calls this session, when it came from one.
    pub activation: Option<String>,
    pub text: Arc<str>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    Failed,
    Answered,
    /// It went, and nothing came back.
    Sent,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Recipient {
    pub address: String,
    pub to: End,
    /// All it was sent in that turn; of what failed, only the last one.
    pub text: Arc<str>,
    /// What of it went.
    got: Option<Arc<str>>,
    /// All it wrote back since.
    pub answer: Option<Arc<str>>,
    /// How many calls of the notice came before each answer.
    answers: Vec<usize>,
    failed: bool,
}

impl Recipient {
    pub fn state(&self) -> State {
        match (self.failed, &self.answer) {
            (true, _) => State::Failed,
            (_, Some(_)) => State::Answered,
            _ => State::Sent,
        }
    }

    /// What a machine calls it, when it is a session of another one.
    pub fn activation(&self) -> Option<&str> {
        self.address
            .split_once('/')
            .map(|(_, activation)| activation)
    }
}

/// All a session wrote to others since the last message the user sent it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Notice {
    calls: Vec<String>,
    /// Once each, in the order they were first written to.
    pub recipients: Vec<Recipient>,
}

/// What the user saw of a notice.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Seen {
    calls: Vec<String>,
    /// How many answers came after its last call.
    answers: usize,
    /// Who it couldn't be sent to.
    failed: Vec<String>,
}

impl Notice {
    pub fn count(&self, state: State) -> usize {
        let recipients = self.recipients.iter();
        recipients.filter(|one| one.state() == state).count()
    }

    /// How many got it.
    pub fn told(&self) -> usize {
        self.recipients.len() - self.count(State::Failed)
    }

    pub fn to_many(&self) -> bool {
        self.recipients.len() > 1
    }

    /// What it says, when it says the same to all.
    pub fn text(&self) -> Option<&Arc<str>> {
        let mut texts = self.recipients.iter().map(|one| &one.text);
        let text = texts.next()?;
        texts.all(|other| other == text).then_some(text)
    }

    pub fn seen(&self) -> Seen {
        let recipients = self.recipients.iter();
        let failed = recipients.filter(|one| one.state() == State::Failed);
        Seen {
            calls: self.calls.clone(),
            answers: self.answers_since(self.calls.last()),
            failed: failed.map(|one| one.address.clone()).collect(),
        }
    }

    /// The answers that came after `call`: older pages bring ones from before.
    fn answers_since(&self, call: Option<&String>) -> usize {
        let at = self.calls.iter().rposition(|one| Some(one) == call);
        let at = at.map_or(0, |ix| ix + 1);
        let answers = self.recipients.iter().flat_map(|one| &one.answers);
        answers.filter(|calls| **calls >= at).count()
    }

    /// Whether `seen` is of this one, which may have grown since. Loading
    /// older pages may change which call is its first one.
    pub fn is_the_one(&self, seen: &Seen) -> bool {
        self.calls.iter().any(|call| seen.calls.contains(call))
    }

    /// Whether it has something the user didn't see: all of it, or an answer
    /// or a failure since.
    pub fn is_news(&self, seen: Option<&Seen>) -> bool {
        let now = self.seen();
        seen.is_none_or(|seen| {
            let mut failed = now.failed.iter();
            let fails = failed.any(|address| !seen.failed.contains(address));
            let answers = self.answers_since(seen.calls.last());
            !self.is_the_one(seen) || answers > seen.answers || fails
        })
    }

    fn send(&mut self, sent: &Sent) {
        self.calls.push(sent.call.clone());
        let went = |text: &Arc<str>| (!sent.failed).then(|| text.clone());
        let mut recipients = self.recipients.iter_mut();
        match recipients.find(|one| one.address == sent.address) {
            Some(one) => {
                if one.failed {
                    one.to = sent.to.clone();
                }
                one.text = match &one.got {
                    Some(got) => after(got, &sent.text),
                    None => sent.text.clone(),
                };
                one.got = went(&one.text).or(one.got.take());
                one.failed = sent.failed;
            }
            None => self.recipients.push(Recipient {
                address: sent.address.clone(),
                to: sent.to.clone(),
                text: sent.text.clone(),
                got: went(&sent.text),
                answer: None,
                answers: Vec::new(),
                failed: sent.failed,
            }),
        }
    }

    fn hear(&mut self, heard: &Heard) {
        let mut recipients = self.recipients.iter_mut();
        let from = recipients.find(|one| heard.from.as_ref() == Some(&one.address));
        if let Some(one) = from.filter(|one| one.got.is_some()) {
            one.answers.push(self.calls.len());
            one.answer = Some(match &one.answer {
                Some(before) => after(before, &heard.text),
                None => heard.text.clone(),
            });
        }
    }
}

fn after(before: &str, text: &str) -> Arc<str> {
    format!("{before}\n\n{text}").into()
}

/// What `item` tells of the messages between sessions.
pub fn marks(item: &Item) -> Vec<Mark> {
    match item {
        Item::User { .. } => vec![Mark::Turn],
        Item::Tool {
            call_id,
            name,
            args,
            status,
            details,
            ..
        } if *status != ToolStatus::Running => {
            if name == SENDS || name == CLAUDE_SENDS {
                let failed = *status == ToolStatus::Failed;
                return sent(call_id, args, failed, details).into_iter().collect();
            }
            // A script's calls, once its conversation is loaded again: only
            // that they were made, never what they gave back.
            let calls = details[NESTED_CALLS]["calls"].as_array();
            let calls = calls.into_iter().flatten();
            let calls = calls.filter(|call| call["name"] == SENDS);
            let calls = calls.filter_map(|call| {
                let id = call["id"].as_str()?;
                sent(id, &call["arguments"], call["status"] != "ok", &Value::Null)
            });
            calls.collect()
        }
        Item::Custom { kind, details, .. } if kind == ORCHESTRATOR_MESSAGE => {
            heard(&details["gentleAgents"]).into_iter().collect()
        }
        _ => Vec::new(),
    }
}

/// What the `call` with these `args` sent. None when it went to nobody.
fn sent(call: &str, args: &Value, failed: bool, details: &Value) -> Option<Mark> {
    let about = &details["gentleAgents"];
    let failed = failed || !details["error"].is_null();
    let address = about["recipientSessionId"].as_str();
    let address = address.or_else(|| args["recipient_session_id"].as_str())?;
    let to = linked(about, about["remote"]["activationId"].as_str());
    let to = to.or_else(|| other(about, "recipient"));
    let to = to.unwrap_or_else(|| match address.split_once('/') {
        Some((machine, activation)) => End::Linked {
            machine: machine.to_owned(),
            session: None,
            activation: Some(activation.to_owned()),
        },
        None => End::Other {
            id: address.to_owned(),
            name: None,
        },
    });
    let text = args["message"].as_str().or(about["message"].as_str())?;
    Some(Mark::Sent(Sent {
        call: call.to_owned(),
        address: address.to_owned(),
        to,
        text: text.into(),
        failed,
    }))
}

fn heard(about: &Value) -> Option<Mark> {
    let part = |value: &Value| value.as_str().map(str::to_owned);
    let remote = &about["remote"];
    let from = match remote.is_null() {
        true => &about["senderSessionId"],
        false => &remote["replyTo"],
    };
    Some(Mark::Heard(Heard {
        from: part(from),
        activation: part(&remote["activationId"]),
        text: about["message"].as_str()?.into(),
    }))
}

/// The last notice of a conversation, by its `marks` in order.
pub fn latest<'a>(marks: impl Iterator<Item = &'a Mark>) -> Option<Notice> {
    let mut last: Option<Notice> = None;
    let mut over = true;
    for mark in marks {
        match mark {
            Mark::Turn => over = true,
            Mark::Sent(sent) => {
                if std::mem::take(&mut over) {
                    last = None;
                }
                last.get_or_insert_default().send(sent);
            }
            Mark::Heard(heard) => {
                if let Some(last) = &mut last {
                    last.hear(heard);
                }
            }
        }
    }
    last
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::transcript::Transcript;

    /// The call `id` that writes `text` to `to`, and what it gave back.
    fn call(id: &str, to: &str, text: &str, details: Value) -> [Value; 2] {
        let args = json!({"recipient_session_id": to, "message": text, "reason": "r"});
        [
            json!({"role": "assistant", "content": [{"type": "toolCall", "id": id,
                "name": SENDS, "arguments": args}]}),
            json!({"role": "toolResult", "toolCallId": id, "toolName": SENDS,
                "content": [{"type": "text", "text": "ok"}], "details": details}),
        ]
    }

    fn sent(id: &str, to: &str, text: &str) -> [Value; 2] {
        let about = json!({"messageId": id, "senderSessionId": "me", "recipientSessionId": to,
            "recipientLabel": format!("Called {to}"), "message": text});
        call(id, to, text, json!({"gentleAgents": about}))
    }

    fn failed(id: &str, to: &str, text: &str) -> [Value; 2] {
        call(id, to, text, json!({"error": "not accepted"}))
    }

    fn user(text: &str) -> [Value; 1] {
        [json!({"role": "user", "content": text})]
    }

    fn heard(from: &str, text: &str) -> [Value; 1] {
        let about = json!({"senderSessionId": from, "recipientSessionId": "me",
            "correlationId": "c", "message": text});
        [
            json!({"role": "custom", "customType": "gentle-agents.orchestrator-message",
            "content": format!("Session message from {from}"),
            "details": {"gentleAgents": about}}),
        ]
    }

    /// The last notice of the conversation of these `messages`, as loaded.
    fn notice(messages: &[&[Value]]) -> Option<Notice> {
        let mut transcript = Transcript::default();
        transcript.load_messages(&messages.concat());
        let marks: Vec<_> = transcript.items.iter().flat_map(marks).collect();
        latest(marks.iter())
    }

    /// Who, what it got, how it is and what it answered.
    fn told(notice: &Notice) -> Vec<(&str, &str, State, Option<&str>)> {
        let recipients = notice.recipients.iter();
        let told = recipients.map(|one| {
            let answer = one.answer.as_deref();
            (&one.address[..], &*one.text, one.state(), answer)
        });
        told.collect()
    }

    /// S1: what it wrote since the user's last message is one notice, with
    /// its whole texts, and the last one is told. What it told its subagents
    /// isn't of it, and one that wrote to nobody has none.
    #[test]
    fn a_notice_is_what_a_turn_wrote_to_other_sessions() {
        let long = "A long message. ".repeat(100);
        let subagent = [
            json!({"role": "assistant", "content": [{"type": "toolCall", "id": "s",
            "name": "subagent_send_message", "arguments": {"task_id": "a", "message": "Go"}}]}),
        ];
        assert_eq!(notice(&[&user("Hi"), &subagent]), None);
        let messages = [
            &user("Tell one")[..],
            &sent("1", "a", "Old"),
            &user("Tell them all"),
            &subagent,
            &sent("2", "b", &long),
            &sent("3", "c", &long),
        ];
        let last = notice(&messages).unwrap();
        let expected = [
            ("b", &long[..], State::Sent, None),
            ("c", &long, State::Sent, None),
        ];
        assert_eq!(told(&last), expected);
        let name = Some("Called b".to_owned());
        let id = "b".to_owned();
        assert_eq!(last.recipients[0].to, End::Other { id, name });
        // A turn that writes to nobody leaves the last one there was.
        let thanks = user("Thanks");
        let later = [&messages[..], &[&thanks]].concat();
        assert_eq!(notice(&later), Some(last));
    }

    /// S2: a message that didn't go says so, one that was answered since says
    /// what, and the others only went. What came before it, or from somebody
    /// else, answers nothing.
    #[test]
    fn each_recipient_says_what_came_of_it() {
        let notice = notice(&[
            &user("Tell them all"),
            &heard("a", "Before it"),
            &sent("1", "a", "Hi"),
            &sent("2", "b", "Hi"),
            &failed("3", "c", "Hi"),
            &heard("b", "On it"),
            &heard("z", "Not asked"),
            &heard("c", "Not of this"),
            &user("And now?"),
            &heard("b", "Done"),
        ])
        .unwrap();
        let expected = [
            ("a", "Hi", State::Sent, None),
            ("b", "Hi", State::Answered, Some("On it\n\nDone")),
            ("c", "Hi", State::Failed, None),
        ];
        assert_eq!(told(&notice), expected);
        assert_eq!((notice.told(), notice.count(State::Answered)), (2, 1));
    }

    /// One written to twice is there once, with both texts; a message sent
    /// again after it failed is the only one it got.
    #[test]
    fn a_recipient_is_there_once() {
        let notice = notice(&[
            &user("Go"),
            &failed("1", "a", "Hi"),
            &sent("2", "a", "Hi"),
            &sent("3", "b", "First"),
            &sent("4", "b", "Second"),
        ])
        .unwrap();
        let expected = [
            ("a", "Hi", State::Sent, None),
            ("b", "First\n\nSecond", State::Sent, None),
        ];
        assert_eq!(told(&notice), expected);
    }

    /// What it got stays when a later message fails: only the one that didn't
    /// go is replaced as it is sent again.
    #[test]
    fn what_a_recipient_got_outlives_a_failure() {
        let [first, second] = [sent("1", "a", "First"), failed("2", "a", "Second")];
        let after = |last: &[Value]| {
            let notice = notice(&[&first, &second, last]).unwrap();
            let [(_, text, state, _)] = told(&notice)[..] else {
                panic!("{notice:?}");
            };
            (text.to_owned(), state)
        };
        let all = "First\n\nSecond".to_owned();
        assert_eq!(after(&[]), (all.clone(), State::Failed));
        assert_eq!(after(&sent("3", "a", "Second")), (all.clone(), State::Sent));
        let third = "First\n\nThird".to_owned();
        assert_eq!(after(&sent("3", "a", "Third")), (third, State::Sent));
        assert_eq!(after(&failed("3", "a", "Second")), (all, State::Failed));
    }

    /// What still goes isn't told yet, nor what asked who to write to.
    #[test]
    fn what_did_not_end_is_not_told() {
        let mut going = Transcript::default();
        going.apply(
            &json!({"type": "tool_execution_start", "toolCallId": "1", "toolName": SENDS,
            "args": {"recipient_session_id": "a", "message": "Hi"}}),
        );
        assert_eq!(going.items.iter().flat_map(marks).count(), 0);
        let asks = json!({"gentleAgents": {"candidates": []}});
        let [mut asking, result] = call("1", "a", "Hi", asks);
        asking["content"][0]["arguments"] = json!({"message": "Hi"});
        assert_eq!(notice(&[&[asking, result]]), None);
    }

    /// Between two machines, the address of a session is its machine and what
    /// that one calls it: an answer says it, and so does a failed call.
    #[test]
    fn a_session_of_another_machine_is_known_by_its_address() {
        let away = |id: &str, to: &str| {
            let activation = to.split_once('/').unwrap().1;
            let about = json!({"messageId": "here", "recipientSessionId": to, "message": "Hi",
                "recipientLabel": "box.app / Backend",
                "remote": {"messageId": "m", "machine": "box.app", "activationId": activation}});
            call(id, to, "Hi", json!({"gentleAgents": about}))
        };
        let mut answer = heard("", "On it");
        answer[0]["details"]["gentleAgents"] = json!({"message": "On it",
            "remote": {"machine": "box.app", "activationId": "me-there", "replyTo": "box.app/x"}});
        let messages = [
            &away("1", "box.app/x")[..],
            &away("2", "box.app/y"),
            &failed("3", "box.app/z", "Hi"),
            &answer,
        ];
        let notice = notice(&messages).unwrap();
        let expected = [
            ("box.app/x", "Hi", State::Answered, Some("On it")),
            ("box.app/y", "Hi", State::Sent, None),
            ("box.app/z", "Hi", State::Failed, None),
        ];
        assert_eq!(told(&notice), expected);
        let linked = |session: Option<&str>, activation: &str| End::Linked {
            machine: "box.app".into(),
            session: session.map(str::to_owned),
            activation: Some(activation.into()),
        };
        assert_eq!(notice.recipients[0].to, linked(Some("Backend"), "x"));
        assert_eq!(notice.recipients[2].to, linked(None, "z"));
        assert_eq!(notice.recipients[0].activation(), Some("x"));
        let mut transcript = Transcript::default();
        transcript.load_messages(&answer);
        let marks = marks(&transcript.items[0]);
        let [Mark::Heard(heard)] = &marks[..] else {
            panic!("{marks:?}");
        };
        assert_eq!(heard.activation.as_deref(), Some("me-there"));
    }

    /// S1: after a restart, what a script sent is only in the record its call
    /// keeps of the ones it made.
    #[test]
    fn what_a_script_sent_holds_after_a_restart() {
        let nested = |id: &str, name: &str, to: &str, status: &str| {
            json!({"id": id, "name": name, "status": status,
                "arguments": {"recipient_session_id": to, "message": "Hi"}})
        };
        let calls = [
            nested("s/1", SENDS, "a", "ok"),
            nested("s/2", "orchestrator_list", "b", "ok"),
            nested("s/3", SENDS, "c", "error"),
        ];
        for details in [Value::Null, json!({"calls": []})] {
            let script = [
                json!({"role": "assistant", "content": [{"type": "toolCall", "id": "s",
                    "name": "codemode", "arguments": {"code": "…"}}]}),
                json!({"role": "toolResult", "toolCallId": "s", "toolName": "codemode",
                    "content": [], "details": details,
                    "nestedCalls": {"calls": calls, "complete": true}}),
            ];
            let notice = notice(&[&user("Go"), &script, &heard("a", "Yes")]).unwrap();
            let expected = [
                ("a", "Hi", State::Answered, Some("Yes")),
                ("c", "Hi", State::Failed, None),
            ];
            assert_eq!(told(&notice), expected);
        }
    }

    /// S3: a notice that says the same to all says it once.
    #[test]
    fn a_notice_has_one_text_when_all_got_the_same() {
        let same = [&sent("1", "a", "Hi")[..], &failed("2", "b", "Hi")];
        let text = notice(&same).unwrap().text().cloned();
        assert_eq!(text.as_deref(), Some("Hi"));
        let other = sent("3", "c", "Hello");
        let differ = [&same[..], &[&other]].concat();
        assert_eq!(notice(&differ).unwrap().text(), None);
    }

    /// S5: once seen it is no news until an answer or a failure comes, or
    /// another notice. More messages of it, or older pages that load, aren't.
    #[test]
    fn a_notice_is_news_until_it_is_seen() {
        let [first, second] = [sent("1", "a", "Hi"), sent("2", "b", "Hi")];
        let before = notice(&[&second]).unwrap();
        let seen = before.seen();
        assert!(before.is_news(None) && !before.is_news(Some(&seen)));
        let is_news = |more: &[&[Value]]| {
            let all = [&[&first[..], &second], more].concat();
            notice(&all).unwrap().is_news(Some(&seen))
        };
        assert!(!is_news(&[]));
        assert!(!is_news(&[&sent("3", "c", "Hi")]));
        assert!(is_news(&[&heard("a", "Yes")]));
        assert!(is_news(&[&failed("3", "c", "Hi")]));
        assert!(is_news(&[&user("Again"), &sent("4", "a", "Hi")]));
        let answered = notice(&[&first, &heard("a", "Yes")]).unwrap();
        let more = notice(&[&first, &heard("a", "Yes"), &heard("a", "Done")]).unwrap();
        assert!(more.is_news(Some(&answered.seen())));
    }

    /// S5: a failure is news by who it is of, not by how many there are.
    #[test]
    fn another_failure_is_news() {
        let start = [&failed("1", "a", "Hi")[..], &sent("2", "b", "Hi")];
        let seen = notice(&start).unwrap().seen();
        let is_news = |more: &[&[Value]]| {
            let all = [&start[..], more].concat();
            notice(&all).unwrap().is_news(Some(&seen))
        };
        let retried = sent("3", "a", "Hi");
        assert!(!is_news(&[&retried]), "it got it after all");
        assert!(!is_news(&[&failed("3", "a", "Hi")]), "the same one");
        assert!(is_news(&[&retried, &failed("4", "b", "More")]));
    }

    /// Who got something may answer it after another one failed.
    #[test]
    fn an_answer_to_what_went_outlives_a_failure() {
        let all = [
            &sent("1", "a", "First")[..],
            &failed("2", "a", "Second"),
            &heard("a", "Got it"),
        ];
        let notice = notice(&all).unwrap();
        let one = &notice.recipients[0];
        assert_eq!(one.state(), State::Failed);
        assert_eq!(one.answer.as_deref(), Some("Got it"));
    }

    /// An answer from before what was seen, once its page is loaded, isn't
    /// news; one that comes after is.
    #[test]
    fn an_older_answer_is_no_news() {
        let newer = sent("2", "a", "Second");
        let seen = notice(&[&newer]).unwrap().seen();
        let older = [&sent("1", "a", "First")[..], &heard("a", "Got it"), &newer].concat();
        assert!(!notice(&[&older]).unwrap().is_news(Some(&seen)));
        let answered = heard("a", "Also this");
        assert!(notice(&[&older, &answered]).unwrap().is_news(Some(&seen)));
    }
}
