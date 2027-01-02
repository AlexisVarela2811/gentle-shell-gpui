//! What the phone's Command center draws, said in the machines' list: the
//! question each session waits on, and each one's state, number, card and
//! names by `gentle_core::command_center`'s rules. The phone only draws it.

use std::collections::HashMap;

use gentle_core::command_center::{
    Folds, ForYou, SessionEntry, SessionState, Site, own_words, session_state, tell_apart,
};
use gentle_core::paths;
use pi_rpc::remote::relay::{Activity, Question};
use serde_json::{Value, json};

use super::{THIS, agents, details};

/// How the options of a list that is asked again after each choice begin, and
/// whether each is marked.
const TOGGLES: [(&str, bool); 5] = [
    ("[x] ", true),
    ("[X] ", true),
    ("[ ] ", false),
    ("☑ ", true),
    ("☐ ", false),
];

/// `question` for the phone, with whether the list has all it takes to answer
/// it `here`, without its conversation.
pub fn for_phone(question: &Question) -> Value {
    let mut value = question.to_json();
    let whole = !question.cut && question.method != "editor";
    say_how(&mut value, &question.options, whole);
    value
}

/// A dialog that came whole with a session's details, as [`for_phone`].
pub fn dialog_for_phone(dialog: &mut Value) {
    let options = dialog["options"].as_array().into_iter().flatten();
    let options: Vec<String> = options
        .filter_map(|option| Some(option.as_str()?.to_string()))
        .collect();
    say_how(dialog, &options, true);
}

/// Adds how `question` is answered: `here` when it is `whole` and has an
/// option that ends it, the option that asks for the user's `own` words and,
/// for a list that takes several, the `marks` of its options, none for one
/// that ends it.
fn say_how(question: &mut Value, options: &[String], whole: bool) {
    let marks = options.iter().map(|option| {
        TOGGLES.iter().find_map(|(toggle, on)| {
            let label = option.strip_prefix(toggle)?;
            Some(json!({"on": on, "label": label}))
        })
    });
    let marks: Vec<Option<Value>> = marks.collect();
    let endless = question["method"] == "select" && marks.iter().all(Option::is_some);
    question["here"] = json!(whole && !endless);
    if let Some(own) = own_words(options) {
        question["own"] = json!(own);
    }
    if marks.iter().any(Option::is_some) {
        question["marks"] = json!(marks);
    }
}

/// The longest `nextModel` a list may say.
const MODEL_BYTES: usize = 512;

/// What a machine's list says of a session for the Command center.
#[derive(Debug, Clone, PartialEq)]
pub struct Listed {
    todo: Option<Value>,
    subagents: Option<Value>,
    failed: Option<String>,
    /// The model it goes on with once its work ends (`provider/id`).
    next_model: Option<String>,
}

impl Listed {
    pub fn next_model(&self) -> Option<&str> {
        self.next_model.as_deref()
    }

    /// Adds it to the phone's `entry` of a session doing `activity`.
    pub fn add_to(&self, entry: &mut Value, activity: Activity) {
        let at_work = matches!(activity, Activity::Working | Activity::Waiting);
        if let Some(todo) = self.todo.as_ref().filter(|_| at_work) {
            entry["todo"] = todo.clone();
        }
        // Asleep, its agent isn't there to have any.
        let asleep = entry["hibernated"] == true;
        if let Some(subagents) = self.subagents.as_ref().filter(|_| !asleep) {
            entry["subagents"] = subagents.clone();
        }
        if let Some(why) = self.failed.as_ref().filter(|_| activity == Activity::Idle) {
            entry["failed"] = json!(why);
        }
        if let Some(model) = &self.next_model {
            entry["nextModel"] = json!(model);
        }
    }
}

/// What a `sessions` message says for the Command center, by session, checked
/// and cut. A server from before it says nothing.
pub fn listed(message: &Value) -> HashMap<String, Listed> {
    let sessions = message["sessions"].as_array().into_iter().flatten();
    sessions
        .filter_map(|entry| {
            let listed = Listed {
                todo: details::checked_summary(&entry["todo"]),
                subagents: agents::checked_list(&entry["subagents"]),
                failed: details::checked_failure(&entry["failed"]),
                next_model: entry["nextModel"]
                    .as_str()
                    .filter(|model| model.len() <= MODEL_BYTES)
                    .map(str::to_string),
            };
            Some((entry["id"].as_str()?.to_string(), listed))
        })
        .collect()
}

/// The word the phone knows `state` by. What a machine out of reach does
/// isn't known.
fn word(state: SessionState) -> &'static str {
    match state {
        SessionState::NeedsYou => "needs_you",
        SessionState::Failed => "failed",
        SessionState::Working | SessionState::SubagentsWork | SessionState::Starting => "working",
        SessionState::DoneUnseen => "done",
        SessionState::Idle => "idle",
        SessionState::Unopened => "unknown",
        SessionState::Asleep => "asleep",
    }
}

/// Adds to `machines` (`/api/events`) what the Command center shows. To each
/// session, `center`: its state, its project's name, told apart from another
/// one called the same, and, when it needs the user, its number. To each
/// machine, `center`: its place among the boxes, its name, the sessions with a
/// card, in order, and the folded ones by state: the same as on the desktop.
pub fn arrange(machines: &mut [Value]) {
    let (mut entries, mut sites) = (Vec::new(), Vec::new());
    for (at, machine) in machines.iter().enumerate() {
        let id = machine["id"].as_str().unwrap_or_default();
        let site = Site {
            id: id.into(),
            name: machine["name"].as_str().unwrap_or_default().into(),
            at: id.split_once("://").map_or("", |(_, at)| at).into(),
            os: None,
        };
        let known = machine["sessionsKnown"] == true;
        for (ix, session) in machine["sessions"]
            .as_array()
            .into_iter()
            .flatten()
            .enumerate()
        {
            let activity = session["state"].as_str().and_then(Activity::parse);
            let is = |state| activity == Some(state);
            let cwd = session["cwd"].as_str().unwrap_or_default();
            let folder = paths::absolute_folder(cwd).unwrap_or_else(|| cwd.into());
            let asked = session["question"]["asked"].as_u64();
            entries.push(SessionEntry {
                key: (at, ix),
                title: String::new(),
                machine: (id != THIS).then(|| site.clone()),
                workspace: Site::folder(cwd.into(), paths::folder_name(&folder).into(), cwd),
                state: if known {
                    session_state(
                        is(Activity::Waiting),
                        is(Activity::Working),
                        is(Activity::Error) || session["failed"].is_string(),
                        false,
                        session["hibernated"] == true,
                        0,
                        false,
                    )
                } else {
                    SessionState::Unopened
                },
                failure: None,
                running_subagents: 0,
                subagents: 0,
                asked_at: asked,
                since: asked,
                about: Vec::new(),
            });
        }
        sites.push(site);
    }
    tell_apart(&mut entries, &mut []);
    tell_apart::<(usize, usize)>(&mut [], &mut sites);

    let mut for_you = ForYou::default();
    for_you.update(&entries);
    let mut folds = Folds::default();
    for site in &sites {
        // Unfolded, to name what each one folds.
        folds.toggle(&(site.id != THIS).then(|| site.id.clone()));
    }
    let boxes = folds.boxes(&entries, "", None, &[]);
    let ids: Vec<Vec<Value>> = machines
        .iter()
        .map(|machine| {
            let sessions = machine["sessions"].as_array().into_iter().flatten();
            sessions.map(|session| session["id"].clone()).collect()
        })
        .collect();
    let id = |entry: &SessionEntry<(usize, usize)>| ids[entry.key.0][entry.key.1].clone();
    for (at, (machine, site)) in machines.iter_mut().zip(&sites).enumerate() {
        // One with no sessions has no box yet: after the ones that do.
        machine["center"] = json!({"place": boxes.len() + at, "name": site.name,
            "cards": [], "folded": []});
    }
    for (place, group) in boxes.iter().enumerate() {
        let (cards, pills) = (group.cards.iter().flatten(), group.pills.iter().flatten());
        let Some(first) = cards.clone().chain(pills.clone()).next() else {
            continue;
        };
        let mut folded: Vec<(SessionState, Vec<Value>)> = Vec::new();
        for pill in pills {
            match folded.last_mut() {
                Some((state, sessions)) if *state == pill.state => sessions.push(id(pill)),
                _ => folded.push((pill.state, vec![id(pill)])),
            }
        }
        let folded = folded
            .into_iter()
            .map(|(state, sessions)| json!({"state": word(state), "sessions": sessions}));
        let center = &mut machines[first.key.0]["center"];
        center["place"] = json!(place);
        center["cards"] = cards.map(|card| id(card)).collect();
        center["folded"] = folded.collect();
    }
    for entry in &entries {
        let (at, ix) = entry.key;
        let mut center = json!({"state": word(entry.state), "project": entry.workspace.name});
        if let Some(number) = for_you.number(&entry.key) {
            center["number"] = json!(number);
        }
        machines[at]["sessions"][ix]["center"] = center;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn machine(id: &str, name: &str, sessions: Value) -> Value {
        json!({"id": id, "name": name, "sessionsKnown": true, "sessions": sessions})
    }

    fn arranged(machines: Value) -> Vec<Value> {
        let mut machines = machines.as_array().unwrap().clone();
        arrange(&mut machines);
        machines
    }

    fn asks(value: Value) -> Question {
        Question::parse(&value).unwrap()
    }

    #[test]
    fn who_needs_you_goes_oldest_first_across_machines_and_unknown_arrivals_last() {
        let waits = |id: &str, asked: Value| json!({"id": id, "state": "waiting", "question": {"asked": asked}});
        let machines = arranged(json!([
            machine(
                "this",
                "mac",
                json!([waits("late", json!(30)), {"id": "busy", "state": "working"}])
            ),
            // From before the question went in the list: only that it waits.
            machine(
                "ssh://me@old",
                "old",
                json!([{"id": "older", "state": "waiting", "since": 1}])
            ),
            machine("ssh://me@box", "box", json!([waits("early", json!(10))])),
        ]));
        let number = |at: usize, ix: usize| &machines[at]["sessions"][ix]["center"]["number"];
        assert_eq!(number(2, 0), 1);
        assert_eq!(number(0, 0), 2);
        assert_eq!(number(1, 0), 3);
        assert_eq!(*number(0, 1), Value::Null);
        assert_eq!(
            machines[1]["sessions"][0]["center"]["state"], "needs_you",
            "an older server still says who waits"
        );
    }

    #[test]
    fn each_machine_has_its_cards_in_order_and_folds_only_the_ones_asleep() {
        let machines = arranged(json!([
            machine(
                "this",
                "mac",
                json!([
                    {"id": "a", "state": "idle", "hibernated": true},
                    {"id": "b", "state": "working"},
                    {"id": "c", "state": "idle"},
                    {"id": "d", "state": "error"},
                    {"id": "e", "state": "working"},
                    {"id": "f", "state": "working"},
                    {"id": "g", "state": "idle"},
                ])
            ),
            machine("ssh://zed", "Zed", json!([{"id": "z", "state": "idle"}])),
            machine("ssh://empty", "empty", json!([])),
            machine("ssh://ant", "ant", json!([{"id": "y", "state": "working"}])),
        ]));
        assert_eq!(
            machines[0]["center"],
            json!({"place": 0, "name": "mac", "cards": ["b", "c", "d", "e", "f", "g"], "folded": [
                {"state": "asleep", "sessions": ["a"]},
            ]})
        );
        let place = |at: usize| machines[at]["center"]["place"].as_u64().unwrap();
        assert!(place(0) < place(3) && place(3) < place(1) && place(1) < place(2));
    }

    #[test]
    fn nothing_is_claimed_of_a_machine_out_of_reach() {
        let mut gone = machine(
            "ssh://me@box",
            "box",
            json!([
                {"id": "a", "state": "waiting", "question": {"asked": 1}},
                {"id": "b", "state": "idle"},
            ]),
        );
        gone["sessionsKnown"] = json!(false);
        let machines = arranged(json!([gone]));
        assert_eq!(machines[0]["center"]["cards"], json!(["a", "b"]));
        assert_eq!(machines[0]["center"]["folded"], json!([]));
        assert_eq!(
            machines[0]["sessions"][0]["center"],
            json!({"state": "unknown", "project": ""})
        );
    }

    #[test]
    fn machines_and_projects_that_share_a_name_say_what_tells_them_apart() {
        let at = |cwd: &str| json!([{"id": cwd, "state": "idle", "cwd": cwd}]);
        let machines = arranged(json!([
            machine(
                "this",
                "box",
                json!([
                    {"id": "1", "cwd": "/w/client-a/api"}, {"id": "2", "cwd": "/w/client-b/api"},
                    {"id": "3", "cwd": "/w/client-b/web"},
                ])
            ),
            machine("ssh://me@studio", "box", at("C:\\code\\api")),
        ]));
        let project = |m: usize, s: usize| &machines[m]["sessions"][s]["center"]["project"];
        assert_eq!(project(0, 0), "api (client-a)");
        assert_eq!(project(0, 1), "api (client-b)");
        assert_eq!(project(0, 2), "web");
        assert_eq!(project(1, 0), "api", "another machine's is no namesake");
        assert_eq!(machines[0]["center"]["name"], "box");
        assert_eq!(machines[1]["center"]["name"], "box (me@studio)");
    }

    #[test]
    fn a_question_is_answered_here_only_when_all_of_it_is() {
        let here = |value: Value| for_phone(&asks(value))["here"] == true;
        let select = |options: Value| json!({"id": "q", "method": "select", "title": "Which?", "options": options});
        assert!(here(select(json!(["A", "B"]))));
        assert!(here(
            json!({"id": "q", "method": "confirm", "title": "Go?"})
        ));
        assert!(here(
            json!({"id": "q", "method": "input", "title": "Name?"})
        ));
        assert!(!here(
            json!({"id": "q", "method": "editor", "title": "Edit"})
        ));
        assert!(!here(select(json!([]))));
        for (toggle, on) in [("[x] A", true), ("[ ] A", false), ("☐ A", false)] {
            let several = for_phone(&asks(select(json!([toggle, "Done"]))));
            assert_eq!(several["here"], true, "{toggle}");
            assert_eq!(several["marks"], json!([{"on": on, "label": "A"}, null]));
        }
        assert_eq!(for_phone(&asks(select(json!(["A"])))).get("marks"), None);
        // One that nothing ends can't be sent from there.
        assert_eq!(for_phone(&asks(select(json!(["[ ] A"]))))["here"], false);
        for row in gentle_core::command_center::OWN_WORDS {
            let own = for_phone(&asks(select(json!(["A", row]))));
            assert_eq!((&own["here"], &own["own"]), (&json!(true), &json!(row)));
        }
        assert_eq!(for_phone(&asks(select(json!(["A"])))).get("own"), None);
    }
}
