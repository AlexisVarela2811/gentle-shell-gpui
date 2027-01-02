//! The Command center used as a person does: by its fields, its buttons and
//! the keyboard. What reached an agent is what its backend read.

mod another_place;
mod answering;
mod at_work;
mod attaching;
mod away;
mod closing;
mod glance;
mod keyboard;
mod load_all;
mod loading;
mod map;
mod minimal;
mod motion;
mod new_session;
mod notices;
mod one_input;
mod pages;
mod picked;
mod profile;
mod profile_models;
mod question;
mod refused;
mod reopened;
mod subagents;
mod there;
mod to_do;
mod traffic;
mod truth;
mod unopened;
mod voice;
mod welcome;

use std::cell::Cell;
use std::path::PathBuf;
use std::rc::Rc;
use std::time::{Duration, Instant};

use gpui_kit::{
    Entity, KeyUpEvent, Keystroke, Modifiers, TestAppContext, VisualTestContext, px, size,
};
use pi_rpc::desktop_rpc::PROMPT_COMMAND;
use pi_rpc::{Incoming, UiAnswer, UiMethod, UiRequest};
use serde_json::{Value, json};

use super::super::{Overlay, SessionView, Workspace};
use super::tests::{act, at_home, heard, launched, nodes};
use crate::features::session::InertTestBackend;
use crate::features::session::view_tests::command_center::{feed_asks, feed_event, past_the_grace};

/// The Command center over the agents of the tabs 11, 12 and 21, each with a
/// backend that writes down what it reads.
struct Home {
    workspace: Entity<Workspace>,
    cx: VisualTestContext,
    agents: Vec<Entity<SessionView>>,
    dir: crate::TestDir,
    started: Rc<Cell<usize>>,
    /// How many marks [`Self::sent`] wrote.
    marks: usize,
}

/// Tab 11's agent, tab 12's and tab 21's, which is in workspace B.
const ONE: usize = 0;
const TWO: usize = 1;
const THREE: usize = 2;

fn select(options: &[&str]) -> UiMethod {
    UiMethod::Select {
        title: "Deploy: Where to?".into(),
        options: options.iter().map(|option| (*option).into()).collect(),
    }
}

fn write(title: &str) -> UiMethod {
    UiMethod::Input {
        title: title.into(),
        placeholder: Some("Type your answer".into()),
    }
}

fn confirm() -> UiMethod {
    UiMethod::Confirm {
        title: "Push?".into(),
        message: "It goes to main".into(),
    }
}

const SELECT_ALL: &str = if cfg!(target_os = "macos") {
    "cmd-a"
} else {
    "ctrl-a"
};

/// Where the stand-in backends find `cat` and the like, also in a test that
/// runs in its own process.
fn tools() -> Vec<(String, std::ffi::OsString)> {
    vec![("PATH".into(), "/usr/bin:/bin".into())]
}

impl Home {
    fn new(cx: &mut TestAppContext) -> Self {
        let (workspace, mut cx, started) = launched(cx);
        cx.executor().allow_parking();
        cx.simulate_resize(size(px(1500.), px(1000.)));
        let agents = [11, 12, 21].map(|tab| {
            act(&workspace, &mut cx, |ws, window, cx| {
                ws.go_to_tab(tab, window, cx);
                ws.active_session().unwrap()
            })
        });
        let mut home = Self {
            workspace,
            cx,
            agents: agents.into(),
            dir: crate::TestDir::new(),
            started,
            marks: 0,
        };
        for (n, name) in ["One", "Two", "Three"].into_iter().enumerate() {
            home.back(n);
            let agent = home.agents[n].clone();
            home.cx.update(|_, cx| {
                agent.update(cx, |agent, cx| {
                    agent.set_restored_title(Some(name.into()), cx);
                })
            });
        }
        act(&home.workspace, &mut home.cx, |ws, window, cx| {
            // As the app's own window does.
            let watching = Workspace::watch_lost_focus(window, cx);
            ws._lifecycle.push(watching);
            ws.go_to_workspace(1, window, cx);
            ws.show_command_center(window, cx);
        });
        home.started.set(0);
        home
    }

    fn log(&self, n: usize) -> PathBuf {
        self.dir.0.join(format!("{n}.jsonl"))
    }

    /// Give agent `n` its backend.
    fn back(&mut self, n: usize) {
        let spec = pi_rpc::LaunchSpec {
            program: "/bin/sh".into(),
            args: vec![
                "-c".into(),
                // It keeps its stdout open, as an agent does: the app takes
                // its end for the agent's, and what it was asked until then
                // fails.
                "exec cat 3>&1 >> \"$1\"".into(),
                "sh".into(),
                self.log(n).to_string_lossy().into_owned(),
            ],
            cwd: self.dir.0.clone(),
            env: tools(),
            launcher: "/bin/sh".into(),
            bundled: None,
        };
        let agent = self.agents[n].clone();
        self.cx.update(|window, cx| {
            agent.update(cx, |agent, cx| agent.start_stand_in(&spec, window, cx))
        });
        self.cx.run_until_parked();
    }

    /// What `n`'s agent emits, and the window drawn after it.
    fn feed(&mut self, n: usize, incoming: impl IntoIterator<Item = Incoming>) {
        let agent = self.agents[n].clone();
        act(&self.workspace, &mut self.cx, |_, window, cx| {
            agent.update(cx, |agent, cx| agent.handle_batch(incoming, window, cx))
        });
    }

    fn ask(&mut self, n: usize, id: &str, method: UiMethod) {
        let question = UiRequest {
            id: id.into(),
            timeout: None,
            method,
        };
        self.feed(n, [Incoming::Ui(question)]);
        // The next one asked is a later one.
        std::thread::sleep(Duration::from_millis(3));
    }

    /// Answered from the session's own tab.
    fn answered_there(&mut self, n: usize, id: &str, answer: &str) {
        let agent = self.agents[n].clone();
        let answer = UiAnswer::Value(answer.into());
        let delivered = act(&self.workspace, &mut self.cx, |_, window, cx| {
            agent.update(cx, |agent, cx| {
                agent.answer_question(id, answer, window, cx)
            })
        });
        assert!(delivered);
    }

    fn shows(&mut self, selector: &'static str) -> bool {
        self.cx.debug_bounds(selector).is_some()
    }

    fn click(&mut self, selector: &'static str) {
        let bounds = self.cx.debug_bounds(selector);
        let at = bounds.unwrap_or_else(|| panic!("no {selector}")).center();
        self.cx.simulate_click(at, Modifiers::none());
        self.cx.run_until_parked();
    }

    fn keys(&mut self, keys: &'static str) {
        for key in keys.split(' ') {
            self.cx.simulate_keystrokes(key);
            let keystroke = Keystroke::parse(key).unwrap();
            self.cx.simulate_event(KeyUpEvent { keystroke });
        }
        self.cx.run_until_parked();
    }

    fn types(&mut self, text: &str) {
        self.cx.simulate_input(text);
        self.cx.run_until_parked();
    }

    /// Everything a screen reader finds, text typed in the fields included.
    fn heard(&mut self) -> String {
        heard(&mut self.cx)
    }

    #[track_caller]
    fn says(&mut self, text: &str) {
        let heard = self.heard();
        assert!(heard.contains(text), "no {text:?} in {heard}");
    }

    #[track_caller]
    fn quiet_about(&mut self, text: &str) {
        let heard = self.heard();
        assert!(!heard.contains(text), "{text:?} in {heard}");
    }

    /// What `n`'s backend was sent that a person decided: messages and
    /// answers, once `count` came. All of it: a mark sent after them, the
    /// same way, has arrived too.
    #[track_caller]
    fn sent(&mut self, n: usize, count: usize) -> Vec<Value> {
        let log = |path: PathBuf| std::fs::read_to_string(path).unwrap_or_default();
        let read = |path: PathBuf| -> Vec<Value> {
            let log = log(path);
            let lines = log
                .lines()
                .filter_map(|line| serde_json::from_str(line).ok());
            lines
                .filter(|line: &Value| {
                    let id = line["id"].as_str().unwrap_or_default();
                    !id.starts_with("mark-")
                })
                .filter(|line: &Value| {
                    let message = line["message"].as_str().unwrap_or_default();
                    ["prompt", "steer", "extension_ui_response"]
                        .contains(&line["type"].as_str().unwrap_or_default())
                        // What the app asks on its own.
                        && !message.starts_with(PROMPT_COMMAND)
                })
                .map(|line| match line["type"].as_str() {
                    Some("extension_ui_response") => match &line["value"] {
                        Value::Null => json!([line["id"], line["confirmed"]]),
                        value => json!([line["id"], value]),
                    },
                    _ => line["message"].clone(),
                })
                .collect()
        };
        let deadline = Instant::now() + Duration::from_secs(10);
        while read(self.log(n)).len() < count && Instant::now() < deadline {
            self.cx.run_until_parked();
            std::thread::sleep(Duration::from_millis(5));
        }
        self.cx.run_until_parked();
        self.marks += 1;
        let mark = format!("mark-{}-", self.marks);
        let marked = self.agents[n].read_with(&self.cx, |agent, _| agent.mark(&mark));
        assert!(marked, "no backend reads what {n} is sent");
        while !log(self.log(n)).contains(&mark) {
            assert!(Instant::now() < deadline, "the mark never came");
            std::thread::sleep(Duration::from_millis(1));
        }
        read(self.log(n))
    }

    fn tabs(&self) -> usize {
        self.workspace.read_with(&self.cx, |ws, _| {
            ws.spaces.iter().map(|s| s.tabs.len()).sum()
        })
    }

    /// Choose `n`'s session as the one to talk to, from the menu.
    fn target(&mut self, choice: &'static str) {
        self.click("command-center-target");
        act(&self.workspace, &mut self.cx, |_, _, _| ());
        self.click(choice);
        act(&self.workspace, &mut self.cx, |_, _, _| ());
    }
}

/// S2: the field has the keyboard when the screen shows. Its new line key
/// adds a line, and Enter sends the text to a new session of the workspace
/// shown, without leaving the Command center, which says where it went and
/// opens it.
#[gpui::test]
fn a_message_goes_to_a_new_session_in_the_workspace(cx: &mut TestAppContext) {
    let mut home = Home::new(cx);
    home.says("New session in A");
    home.types("fix the build");
    home.keys("shift-enter");
    home.types("and test it");
    assert_eq!(home.tabs(), 3, "a new line sends nothing");
    home.keys("enter");
    assert!(at_home(&home.workspace, &mut home.cx));
    assert_eq!(home.tabs(), 4);
    assert_eq!(home.started.get(), 1, "one agent starts");
    home.quiet_about("fix the build\\nand");
    home.says("Sent to a new session in A");
    let agent = home.workspace.read_with(&home.cx, |ws, _| {
        assert_eq!(ws.spaces[0].tabs.len(), 3, "in the shown workspace");
        let tab = ws.spaces[0].tabs.last().unwrap();
        ws.panes[&tab.leaves()[0]].session.clone().unwrap()
    });
    home.agents.push(agent);
    home.back(3);
    assert_eq!(home.sent(3, 1), [json!("fix the build\nand test it")]);
    home.click("command-center-sent-open");
    act(&home.workspace, &mut home.cx, |_, _, _| ());
    assert!(!at_home(&home.workspace, &mut home.cx));
    let shown = home
        .workspace
        .read_with(&home.cx, |ws, _| ws.active_session());
    assert_eq!(shown.as_ref(), Some(&home.agents[3]));
}

/// L46: a session whose agent isn't up yet with a message for it says it is
/// starting, not that it is idle, on its card and in its context.
#[gpui::test]
fn a_session_with_a_message_on_its_way_says_it_starts(cx: &mut TestAppContext) {
    let mut home = Home::new(cx);
    home.types("fix the build");
    home.keys("enter");
    let starting = |home: &mut Home| {
        home.redraw();
        let cards = home.heard_of("command-center-card").into_iter();
        cards
            .filter(|(card, _)| card.contains(", starting, "))
            .count()
    };
    assert_eq!(starting(&mut home), 1);
    home.target("command-center-target-2");
    let says = home.heard().matches("\"starting\"").count();
    assert!(says > 0, "its context says it too");
    let agent = home.workspace.read_with(&home.cx, |ws, _| {
        let tab = ws.spaces[0].tabs.last().unwrap();
        ws.panes[&tab.leaves()[0]].session.clone().unwrap()
    });
    home.agents.push(agent);
    home.back(3);
    assert_eq!(home.sent(3, 1), [json!("fix the build")]);
    assert_eq!(starting(&mut home), 0, "it has it");
}

/// S2: nothing, or only spaces, sends nothing.
#[gpui::test]
fn a_blank_message_sends_nothing(cx: &mut TestAppContext) {
    let mut home = Home::new(cx);
    home.keys("enter");
    home.types("   ");
    home.keys("enter");
    home.click("command-center-send");
    assert_eq!(home.tabs(), 3);
    home.target("command-center-target-0");
    home.types("  ");
    home.keys("enter");
    assert!(home.sent(ONE, 0).is_empty());
    assert_eq!(home.started.get(), 0);
}

/// S2: a message that isn't taken stays in the field, and the screen says
/// why: a new session whose folder is gone, and one that stopped.
#[gpui::test]
fn a_message_that_is_not_taken_stays(cx: &mut TestAppContext) {
    let mut home = Home::new(cx);
    act(&home.workspace, &mut home.cx, |ws, _, cx| {
        cx.remove_global::<InertTestBackend>();
        ws.spaces[0].root = "/nowhere/at/all".into();
    });
    home.types("keep me");
    home.keys("enter");
    assert_eq!(home.tabs(), 3);
    home.says("keep me");
    home.says("couldn't start");

    home.target("command-center-target-0");
    home.keys(SELECT_ALL);
    home.keys("backspace");
    home.types("!");
    home.keys("enter");
    home.says("There is nothing to run");
    assert!(home.sent(ONE, 0).is_empty());
}

/// S2: with no workspace the app asks for one, and the text waits.
#[gpui::test]
fn without_a_workspace_a_message_asks_for_one(cx: &mut TestAppContext) {
    let mut home = Home::new(cx);
    act(&home.workspace, &mut home.cx, |ws, _, _| {
        ws.spaces.clear();
        ws.current = 0;
    });
    home.types("start here");
    home.keys("enter");
    act(&home.workspace, &mut home.cx, |ws, window, cx| {
        assert!(matches!(ws.overlay, Some((Overlay::Explorer(_), _))));
        assert!(ws.spaces.is_empty());
        ws.close_overlay(window, cx);
    });
    home.says("start here");
}

/// S5: the ones that need the user, oldest first and numbered. A digit opens
/// one unless the user is writing, and "Later" sends one to the end.
#[gpui::test]
fn the_list_is_numbered_and_later_goes_last(cx: &mut TestAppContext) {
    let mut home = Home::new(cx);
    home.says("No session needs you");
    home.ask(THREE, "t", confirm());
    home.ask(ONE, "o", select(&["Here", "There"]));
    home.says("2 sessions need you");
    let rows = |home: &mut Home| -> Vec<String> {
        let mut rows = nodes("command-center-row", &mut home.cx);
        rows.sort_by_key(|row| row["element_id"].as_str().unwrap().to_owned());
        let label = |row: &Value| row["aria"]["label"].as_str().unwrap().to_owned();
        rows.iter().map(label).collect()
    };
    let listed = rows(&mut home);
    assert!(
        listed[0].starts_with("1. Push?") && listed[0].contains("Three"),
        "{listed:?}"
    );
    assert!(listed[1].starts_with("2. Deploy: Where to?"), "{listed:?}");

    home.types("a 1");
    assert!(home.shows("command-center-row-1"), "writing: a 1 is text");
    home.keys("tab");
    home.keys("1");
    home.says("It goes to main");
    home.says("1 of 2 for you");
    home.click("command-center-later");
    let listed = rows(&mut home);
    assert!(listed[0].starts_with("1. Deploy: Where to?"), "{listed:?}");
    assert!(listed[1].starts_with("2. Push?"), "{listed:?}");
    home.keys("2");
    home.says("It goes to main");
}

/// S5, S6: an option answers the question, with its own id and words, and
/// the next session opens. After the last one the screen says none is left.
#[gpui::test]
fn an_answer_opens_the_next_one(cx: &mut TestAppContext) {
    let mut home = Home::new(cx);
    home.ask(ONE, "o", select(&["Here", "There", "Type something."]));
    home.ask(TWO, "t", confirm());
    home.ask(THREE, "w", write("Name it"));
    home.click("command-center-row-1");
    home.click("command-center-option-1");
    assert_eq!(home.sent(ONE, 1), [json!(["o", "There"])]);
    home.says("Sent to “One”: There");
    home.says("It goes to main");
    home.click("command-center-no");
    assert_eq!(home.sent(TWO, 1), [json!(["t", false])]);
    home.says("Name it");
    home.click("command-center-message");
    home.types("  ");
    home.keys("enter");
    assert!(home.sent(THREE, 0).is_empty(), "blank");
    home.types("Rosa");
    home.keys("enter");
    assert_eq!(home.sent(THREE, 1), [json!(["w", "Rosa"])]);
    home.says("Sent to “Three”: Rosa");
    home.says("No session needs you");
}

/// S6: a list takes the user's own words only where it offers to: choosing
/// that option first, then answering the question it asks next.
#[gpui::test]
fn own_words_go_to_the_question_that_asks_for_them(cx: &mut TestAppContext) {
    let mut home = Home::new(cx);
    home.ask(ONE, "o", select(&["Here", "There"]));
    home.click("command-center-row-1");
    home.click("command-center-option-0");

    home.feed(ONE, [Incoming::Event(json!({"type": "agent_start"}))]);
    home.ask(ONE, "s", select(&["Here", "Type something."]));
    home.click("command-center-row-1");
    home.click("command-center-message");
    home.types("on the moon");
    home.keys("enter");
    assert_eq!(home.sent(ONE, 2)[1..], [json!(["s", "Type something."])]);
    home.says("Passing on your words");
    home.says("on the moon");
    home.ask(ONE, "s2", write("Deploy: Where to?"));
    assert_eq!(home.sent(ONE, 3)[2..], [json!(["s2", "on the moon"])]);
    home.says("Sent to “One”: on the moon");
}

/// `ask_user_choice` ends its list with other words than `ask_user_question`.
#[gpui::test]
fn a_single_choice_takes_own_words_too(cx: &mut TestAppContext) {
    let mut home = Home::new(cx);
    home.ask(ONE, "s", select(&["Alba", "Brisa", "Type your answer"]));
    home.click("command-center-row-1");
    assert!(home.shows("command-center-option-1"));
    assert!(!home.shows("command-center-option-2"));
    home.click("command-center-message");
    home.types("Luna");
    home.keys("enter");
    assert_eq!(home.sent(ONE, 1), [json!(["s", "Type your answer"])]);
    home.ask(ONE, "s2", write("Deploy: Where to?"));
    assert_eq!(home.sent(ONE, 2)[1..], [json!(["s2", "Luna"])]);
}

/// L46: the agent's feed has the question on record until it is over. Between
/// its list and its field there is no dialog: that is no other question, and
/// the words arrive, once. Something else asked in the terminal is.
#[gpui::test]
fn own_words_wait_while_the_feed_still_asks(cx: &mut TestAppContext) {
    let mut home = Home::new(cx);
    for n in [ONE, TWO] {
        let agent = home.agents[n].clone();
        home.cx
            .update(|_, cx| agent.update(cx, |agent, _| agent.open_feed()));
        home.feed(n, [event(json!({"type": "agent_start"}))]);
        home.feed(n, [Incoming::Ui(feed_asks(2, "Where to?", "t1", false))]);
        home.ask(n, "s", select(&["Here", "Type something."]));
        home.click("command-center-row-1");
        home.click("command-center-message");
        home.types("on the moon");
        past_the_grace(&mut home.cx);
        home.keys("enter");
        assert_eq!(home.sent(n, 1), [json!(["s", "Type something."])]);
        home.says("Passing on your words");
        if n == ONE {
            home.ask(n, "s2", write("Deploy: Where to?"));
            let sent = home.sent(n, 2);
            assert_eq!(sent[1..], [json!(["s2", "on the moon"])]);
            home.says("Sent to “One”: on the moon");
            home.feed(n, [Incoming::Ui(feed_event(3, Value::Null))]);
            past_the_grace(&mut home.cx);
            home.quiet_about("One, needs you");
        } else {
            home.feed(n, [Incoming::Ui(feed_asks(3, "Push?", "t2", true))]);
            past_the_grace(&mut home.cx);
            home.says("didn't ask for your words");
            home.says("on the moon");
            assert_eq!(home.sent(n, 1).len(), 1);
        }
    }
}

/// S6: when that question doesn't come, for another came or the run ended,
/// the words stay and the panel says so. They answer nothing else.
#[gpui::test]
fn own_words_stay_when_nothing_asks_for_them(cx: &mut TestAppContext) {
    let mut home = Home::new(cx);
    for ended in [false, true] {
        let n = if ended { TWO } else { ONE };
        home.feed(n, [Incoming::Event(json!({"type": "agent_start"}))]);
        home.ask(n, "s", select(&["Here", "Type something."]));
        home.click("command-center-row-1");
        home.click("command-center-message");
        home.types("on the moon");
        home.keys("enter");
        if ended {
            let settled = json!({"type": "agent_settled", "aborted": false});
            home.feed(n, [Incoming::Event(settled)]);
        } else {
            home.ask(n, "other", write("Another thing"));
        }
        assert_eq!(home.sent(n, 1), [json!(["s", "Type something."])]);
        home.says("on the moon");
        home.says("didn't ask for your words");
        if !ended {
            home.answered_there(n, "other", "x");
        }
        home.click("command-center-see-all");
    }
}

/// S7: the click that arrives with the question already changed, before the
/// screen draws again.
#[gpui::test]
fn a_click_on_a_question_that_just_changed_sends_nothing(cx: &mut TestAppContext) {
    let mut home = Home::new(cx);
    home.ask(ONE, "o", select(&["Here", "There"]));
    home.click("command-center-row-1");
    let at = home.cx.debug_bounds("command-center-option-0").unwrap();
    let agent = home.agents[ONE].clone();
    home.cx.update(|window, cx| {
        agent.update(cx, |agent, cx| {
            let answer = UiAnswer::Value("There".into());
            assert!(agent.answer_question("o", answer, window, cx));
        });
        let button = gpui_kit::MouseButton::Left;
        let (position, modifiers) = (at.center(), Modifiers::none());
        let down = gpui_kit::MouseDownEvent {
            button,
            position,
            modifiers,
            click_count: 1,
            first_mouse: false,
        };
        let up = gpui_kit::MouseUpEvent {
            button,
            position,
            modifiers,
            click_count: 1,
        };
        window.dispatch_event(gpui_kit::PlatformInput::MouseDown(down), cx);
        window.dispatch_event(gpui_kit::PlatformInput::MouseUp(up), cx);
    });
    home.cx.run_until_parked();
    assert_eq!(home.sent(ONE, 1), [json!(["o", "There"])]);
    home.says("Nothing was sent");
}

/// S6: what only its tab can answer, and a session whose tab isn't built,
/// offer to open it.
#[gpui::test]
fn what_cannot_be_answered_here_offers_to_open(cx: &mut TestAppContext) {
    let mut home = Home::new(cx);
    let long = UiMethod::Editor {
        title: "Edit the plan".into(),
        prefill: None,
    };
    home.ask(ONE, "m", long);
    home.click("command-center-row-1");
    home.says("Only its own tab can take this answer");
    assert!(!home.shows("command-center-option-0"));
    home.click("command-center-open");
    act(&home.workspace, &mut home.cx, |_, _, _| ());
    let shown = home
        .workspace
        .read_with(&home.cx, |ws, _| ws.active_session());
    assert_eq!(shown.as_ref(), Some(&home.agents[ONE]));

    let cx = &mut home.cx.cx;
    let (workspace, mut cx, started) = launched(cx);
    cx.simulate_resize(size(px(1500.), px(1000.)));
    act(&workspace, &mut cx, |_, _, _| ());
    let mut home = Home {
        workspace,
        cx,
        started,
        ..home
    };
    home.target("command-center-target-0");
    home.says("Load it to read it here");
    assert!(home.shows("command-center-open"));
    home.types("hello");
    assert_eq!(home.started.get(), 0);
    assert!(
        home.workspace
            .read_with(&home.cx, |ws, _| ws.panes.is_empty())
    );
    home.click("command-center-open");
    act(&home.workspace, &mut home.cx, |_, _, _| ());
    assert_eq!(home.started.get(), 1);
    // Back, its draft is with the session its tab now has.
    act(&home.workspace, &mut home.cx, |ws, window, cx| {
        ws.show_command_center(window, cx)
    });
    home.says("hello");
    home.quiet_about("session closed");
}

/// S6, S8: the panel tells what a session is at; choosing and reading it
/// starts nothing and sends nothing.
#[gpui::test]
fn the_context_of_a_session(cx: &mut TestAppContext) {
    let mut home = Home::new(cx);
    let message = |kind: &str, content: Value| {
        let message = json!({"role": "assistant", "content": content});
        Incoming::Event(json!({"type": kind, "message": message}))
    };
    let text = json!([{"type": "text", "text": "The installer is ready"}]);
    let said = [
        message("message_start", json!([])),
        message("message_end", text),
    ];
    home.feed(ONE, said);
    let subagents = json!({"schema": "gentle-agents.activity/v1", "summary": {}, "tasks": [
        {"summary": {"id": "a", "agent": "explore", "label": "Map auth",
            "status": "running", "lastStep": "reading auth.ts"}},
    ]});
    let widget = UiMethod::SetWidget {
        key: "gentle-agents".into(),
        lines: Some(vec![subagents.to_string()]),
        placement: None,
    };
    home.ask(ONE, "a", widget);
    let agent = home.agents[ONE].clone();
    act(&home.workspace, &mut home.cx, |_, _, cx| {
        agent.update(cx, |agent, cx| {
            let task = |title: &str, status: &str| gentle_core::tools::TodoTask {
                title: title.into(),
                status: status.into(),
                note: None,
            };
            let tasks = vec![task("Build", "done"), task("Ship", "in_progress")];
            agent.apply_todo(tasks, cx);
        })
    });
    home.target("command-center-target-0");
    home.says("The installer is ready");
    home.says("1 of 2");
    home.says("Ship, doing now");
    home.says("Explore, Map auth, working, reading auth.ts");
    // Its own turn is over, its subagent's isn't.
    home.says("1 subagent working");
    assert_eq!(home.started.get(), 0);
    for n in [ONE, TWO, THREE] {
        assert!(home.sent(n, 0).is_empty());
    }
}

/// S6: a new question takes neither the keyboard nor what is being read, and
/// a session that closes leaves the panel saying so.
#[gpui::test]
fn what_is_being_read_stays(cx: &mut TestAppContext) {
    let mut home = Home::new(cx);
    home.target("command-center-target-0");
    home.types("half a");
    home.ask(TWO, "t", confirm());
    home.ask(ONE, "o", select(&["Here", "There"]));
    home.types(" thought");
    home.says("half a thought");
    home.quiet_about("It goes to main");
    assert!(
        !home.shows("command-center-option-0"),
        "it doesn't change alone"
    );
    home.click("command-center-see-question");
    assert!(home.shows("command-center-option-0"));

    act(&home.workspace, &mut home.cx, |ws, window, cx| {
        ws.close_tab_now(0, window, cx);
        ws.show_command_center(window, cx);
    });
    home.says("This session closed");
    home.says("half a thought");
    home.keys("enter");
    home.says("half a thought");
    assert_eq!(home.tabs(), 2, "it goes nowhere else");
    assert!(home.sent(TWO, 0).is_empty());

    // So does what was written for the question of one that closes.
    home.ask(THREE, "w", write("Name it"));
    home.target("command-center-target-1");
    home.click("command-center-message");
    home.types("Rosa");
    act(&home.workspace, &mut home.cx, |ws, window, cx| {
        ws.go_to_workspace(2, window, cx);
        ws.close_tab_now(0, window, cx);
        ws.show_command_center(window, cx);
    });
    home.says("This session closed");
    home.says("Rosa");
}

/// Every width and interface size keeps the field, the answers and the way
/// out in reach: beside the map's place, or in one column.
#[gpui::test]
fn the_field_and_the_answers_stay_in_reach(cx: &mut TestAppContext) {
    let mut home = Home::new(cx);
    home.ask(ONE, "o", select(&["Here", "Type something."]));
    home.click("command-center-row-1");
    for (width, scale, beside) in [
        (1500., 1., true),
        (1500., 0.8, true),
        (1000., 1., false),
        (1400., 1.5, false),
        (640., 1.5, false),
    ] {
        let what = format!("{width} px at {scale}");
        home.cx.simulate_resize(size(px(width), px(900.)));
        home.cx
            .update(|_, cx| gpui_kit::component::Theme::global_mut(cx).font_size = px(16. * scale));
        for _ in 0..3 {
            act(&home.workspace, &mut home.cx, |_, _, cx| cx.notify());
        }
        let screen = home.cx.debug_bounds("command-center").unwrap();
        for part in [
            "command-center-message",
            "command-center-send",
            "command-center-target",
            "command-center-option-0",
            "command-center-message",
            "command-center-send",
            "command-center-open",
        ] {
            let bounds = home.cx.debug_bounds(part).expect(part);
            assert!(
                bounds.left() >= screen.left() && bounds.right() <= screen.right(),
                "{what}: {part} {bounds:?} in {screen:?}"
            );
            assert!(bounds.size.width > px(20. * scale), "{what}: {part}");
        }
        let (map, panel) = (
            home.cx.debug_bounds("command-center-map").unwrap(),
            home.cx.debug_bounds("command-center-panel").unwrap(),
        );
        assert_eq!(map.right() <= panel.left(), beside, "{what}");
        home.says("Deploy: Where to?");
    }
}

/// The whole flow by keyboard: Tab leaves the field, reaches the list, the
/// answers and the way back.
#[gpui::test]
fn the_keyboard_reaches_everything(cx: &mut TestAppContext) {
    let mut home = Home::new(cx);
    home.ask(ONE, "o", select(&["Here", "There"]));
    home.ask(TWO, "t", select(&["Up", "Down"]));
    // Past the field: who it goes to, Attach, Send, a new session, the search, the
    // minimal view, the map, the list.
    home.keys("tab tab tab tab tab tab tab tab enter");
    home.says("1 of 2 for you");
    // From the panel: the way back to the list, then the first option.
    home.keys("tab tab enter");
    assert_eq!(home.sent(ONE, 1), [json!(["o", "Here"])]);
    // The keyboard is on the next one's panel: from the list again, a digit
    // still chooses.
    home.keys("tab enter");
    home.says("1 session needs you");
    assert!(!home.shows("command-center-option-0"));
    home.keys("1");
    home.says("1 of 1 for you");
    assert!(home.shows("command-center-option-0"));
    let written = home.message();
    assert_eq!(written, "", "the digit went to the message");
}

/// What the reviews of the screen found: presses that act twice, moves that
/// take the keyboard, and drafts that get lost.
impl Home {
    /// Two quick clicks at the same place, whatever comes under it.
    fn double_click(&mut self, selector: &'static str) {
        let position = self.cx.debug_bounds(selector).expect(selector).center();
        let (button, modifiers) = (gpui_kit::MouseButton::Left, Modifiers::none());
        for click_count in [1, 2] {
            self.cx.simulate_event(gpui_kit::MouseDownEvent {
                button,
                position,
                modifiers,
                click_count,
                first_mouse: false,
            });
            self.cx.simulate_event(gpui_kit::MouseUpEvent {
                button,
                position,
                modifiers,
                click_count,
            });
            self.cx.run_until_parked();
            act(&self.workspace, &mut self.cx, |_, _, _| ());
        }
    }

    /// A press from assistive technology: what GPUI makes of its Click
    /// action, with no other event before or after it.
    fn activate(&mut self, selector: &'static str) {
        let position = self.cx.debug_bounds(selector).expect(selector).center();
        let (button, modifiers) = (gpui_kit::MouseButton::Left, Modifiers::none());
        self.cx.update(|window, cx| {
            let down = gpui_kit::MouseDownEvent {
                button,
                position,
                modifiers,
                click_count: 1,
                first_mouse: false,
            };
            let up = gpui_kit::MouseUpEvent {
                button,
                position,
                modifiers,
                click_count: 1,
            };
            window.dispatch_event(gpui_kit::PlatformInput::MouseDown(down), cx);
            window.dispatch_event(gpui_kit::PlatformInput::MouseUp(up), cx);
        });
        self.cx.run_until_parked();
        act(&self.workspace, &mut self.cx, |_, _, _| ());
    }

    /// What the message field has written.
    fn message(&mut self) -> String {
        let tree: Value = serde_json::from_str(&self.heard()).unwrap();
        let mut nodes = tree["nodes"].as_object().unwrap().values();
        let field = nodes.find(|node| {
            let role = node["aria"]["role"].as_str().unwrap_or_default();
            let label = node["aria"]["label"].as_str().unwrap_or_default();
            let mut names = ["New session", "Write to ", "Answer ", "Tell "].iter();
            names.any(|name| label.starts_with(name)) && role.contains("Input")
        });
        let field = field.unwrap_or_else(|| panic!("no message field in {tree}"));
        field["aria"]["value"].as_str().unwrap_or_default().into()
    }

    /// Everybody asks `method`.
    fn all_ask(&mut self, method: impl Fn() -> UiMethod) {
        for n in [ONE, TWO, THREE] {
            self.ask(n, "q", method());
        }
    }

    /// `n`, first of the list, asks a list and gets "on the moon" for it,
    /// which waits for the question that takes it.
    fn passing(&mut self, n: usize, run: bool) {
        if run {
            self.feed(n, [event(json!({"type": "agent_start"}))]);
        }
        self.ask(n, "s", select(&["Here", "Type something."]));
        self.click("command-center-row-1");
        self.click("command-center-message");
        self.types("on the moon");
        self.keys("enter");
        assert_eq!(self.sent(n, 1), [json!(["s", "Type something."])]);
        self.says("Passing on your words");
    }

    /// The list, as a screen reader hears it.
    fn rows(&mut self) -> Vec<String> {
        let mut rows = nodes("command-center-row", &mut self.cx);
        rows.sort_by_key(|row| row["element_id"].as_str().unwrap().to_owned());
        let label = |row: &Value| row["aria"]["label"].as_str().unwrap().to_owned();
        rows.iter().map(label).collect()
    }

    /// `n` attached again to the conversation `id`, called `name`.
    fn attached(&mut self, n: usize, id: &str, name: &str, running: bool) {
        self.feed(
            n,
            [event(
                json!({"type": pi_rpc::remote::SNAPSHOT, "messages": [],
                "state": {"sessionId": id, "sessionName": name, "isStreaming": running}}),
            )],
        );
    }

    fn at_tab(&mut self, id: usize) {
        act(&self.workspace, &mut self.cx, |ws, window, cx| {
            ws.go_to_tab(id, window, cx)
        });
    }

    fn back_home(&mut self) {
        act(&self.workspace, &mut self.cx, |ws, window, cx| {
            ws.show_command_center(window, cx)
        });
    }
}

fn event(event: Value) -> Incoming {
    Incoming::Event(event)
}

/// S7, L24: the second click of a double one never answers, whatever the
/// first one brought under it.
#[gpui::test]
fn a_double_click_answers_only_what_was_read(cx: &mut TestAppContext) {
    let options = || select(&["Yes, go", "No", "Later on"]);
    for (part, method) in [
        ("command-center-option-1", options as fn() -> UiMethod),
        ("command-center-yes", confirm),
        ("command-center-no", confirm),
    ] {
        let mut home = Home::new(cx);
        home.all_ask(method);
        // Nor while what it brought is still coming in.
        home.moving();
        home.click("command-center-row-1");
        home.double_click(part);
        assert_eq!(home.sent(ONE, 1).len(), 1, "{part}");
        assert!(home.sent(TWO, 0).is_empty(), "{part}: answered unread");
        // A click after it is a new one, and so is the pair that follows.
        home.double_click(part);
        assert_eq!(home.sent(TWO, 1).len(), 1, "{part}");
        assert!(home.sent(THREE, 0).is_empty(), "{part}: answered unread");
    }
    for row in [
        "command-center-row-1",
        "command-center-row-2",
        "command-center-row-3",
    ] {
        let mut home = Home::new(cx);
        home.all_ask(options);
        home.moving();
        home.double_click(row);
        for n in [ONE, TWO, THREE] {
            assert!(home.sent(n, 0).is_empty(), "{row}: answered unread");
        }
    }
}

/// The same with the menu of sessions over the panel.
#[gpui::test]
fn a_double_click_in_the_menu_answers_nothing(cx: &mut TestAppContext) {
    for width in [1000., 640.] {
        let mut home = Home::new(cx);
        home.all_ask(|| select(&["Yes, go", "No", "Later on", "Fourth", "Fifth"]));
        home.cx.simulate_resize(size(px(width), px(900.)));
        act(&home.workspace, &mut home.cx, |_, _, cx| cx.notify());
        for item in [
            "command-center-target-0",
            "command-center-target-1",
            "command-center-target-2",
        ] {
            home.click("command-center-target");
            act(&home.workspace, &mut home.cx, |_, _, _| ());
            home.double_click(item);
        }
        for n in [ONE, TWO, THREE] {
            assert!(home.sent(n, 0).is_empty(), "{width}");
        }
    }
}

/// L24: a press that began on one question doesn't answer the one that took
/// its place before it ended.
#[gpui::test]
fn a_press_answers_the_question_it_began_on(cx: &mut TestAppContext) {
    let mut home = Home::new(cx);
    home.all_ask(|| select(&["Yes, go", "No"]));
    home.click("command-center-row-1");
    let position = home
        .cx
        .debug_bounds("command-center-option-0")
        .unwrap()
        .center();
    let (button, modifiers) = (gpui_kit::MouseButton::Left, Modifiers::none());
    home.cx.simulate_event(gpui_kit::MouseDownEvent {
        button,
        position,
        modifiers,
        click_count: 1,
        first_mouse: false,
    });
    home.keys("escape 2");
    home.says("2 of 3 for you");
    home.cx.simulate_event(gpui_kit::MouseUpEvent {
        button,
        position,
        modifiers,
        click_count: 1,
    });
    home.cx.run_until_parked();
    for n in [ONE, TWO, THREE] {
        assert!(home.sent(n, 0).is_empty());
    }
    home.click("command-center-option-0");
    assert_eq!(home.sent(TWO, 1), [json!(["q", "Yes, go"])]);
}

/// L24: Enter still held from before sends nothing; a press of its own does.
#[gpui::test]
fn a_held_enter_sends_nothing(cx: &mut TestAppContext) {
    let mut home = Home::new(cx);
    home.target("command-center-target-0");
    home.types("not yet");
    let held = |home: &mut Home| {
        for _ in 0..3 {
            home.cx.simulate_event(gpui_kit::KeyDownEvent {
                keystroke: Keystroke::parse("enter").unwrap(),
                is_held: true,
                prefer_character_input: false,
            });
        }
        home.cx.run_until_parked();
    };
    held(&mut home);
    assert!(home.sent(ONE, 0).is_empty());
    home.says("not yet");
    home.keys("enter");
    assert_eq!(home.sent(ONE, 1), [json!("not yet")]);

    // Held on an answer, it answers that one alone.
    home.all_ask(|| write("Name it"));
    home.target("command-center-target-0");
    home.click("command-center-message");
    home.types("Rosa");
    home.cx.simulate_keystrokes("enter");
    held(&mut home);
    let keystroke = Keystroke::parse("enter").unwrap();
    home.cx.simulate_event(KeyUpEvent { keystroke });
    assert_eq!(home.sent(ONE, 2)[1..], [json!(["q", "Rosa"])]);
    assert!(home.sent(TWO, 0).is_empty() && home.sent(THREE, 0).is_empty());
}

/// L24: the user's words reaching their question never take the keyboard, or
/// the session, from what is being typed: here, or in a tab's composer.
#[gpui::test]
fn words_that_arrive_leave_the_keyboard_alone(cx: &mut TestAppContext) {
    let mut home = Home::new(cx);
    home.passing(ONE, true);
    home.ask(TWO, "t", confirm());
    home.click("command-center-message");
    home.types("and another");
    home.ask(ONE, "s2", write("Deploy: Where to?"));
    home.types(" thing");
    assert_eq!(home.sent(ONE, 2)[1..], [json!(["s2", "on the moon"])]);
    home.says("and another thing");
    home.says("Sent to “One”: on the moon");
    assert!(!home.shows("command-center-yes"), "the session stays");
    home.keys("enter");
    assert_eq!(home.sent(ONE, 3)[2..], [json!("and another thing")]);

    let mut home = Home::new(cx);
    home.passing(ONE, true);
    home.at_tab(12);
    home.types("hel");
    home.ask(ONE, "s2", write("Deploy: Where to?"));
    home.types("lo");
    let composer = home.agents[TWO].read_with(&home.cx, |agent, cx| {
        agent.composer().read(cx).value().to_string()
    });
    assert_eq!(composer, "hello");
    assert_eq!(home.sent(ONE, 2)[1..], [json!(["s2", "on the moon"])]);
}

/// L24: the words stop waiting when their agent exits, also with no run
/// seen, and whenever the user cancels, who keeps the text to edit it.
#[gpui::test]
fn waiting_words_have_a_way_out(cx: &mut TestAppContext) {
    let mut home = Home::new(cx);
    home.passing(ONE, false);
    home.feed(ONE, [Incoming::Exited(Some(1))]);
    home.quiet_about("Passing on your words");
    home.says("on the moon");
    home.says("didn't ask for your words");

    let mut home = Home::new(cx);
    home.passing(ONE, false);
    home.feed(ONE, [event(json!({"type": "queue_update"}))]);
    home.says("Passing on your words");
    home.click("command-center-cancel-words");
    home.quiet_about("Passing on your words");
    home.keys("end");
    home.types(", tonight");
    home.says("on the moon, tonight");
    // Its question came after all: the words go on to it, for the user to send.
    home.ask(ONE, "s2", write("Deploy: Where to?"));
    assert_eq!(home.sent(ONE, 1).len(), 1, "cancelled");
    home.click("command-center-see-question");
    home.says("on the moon, tonight");
    home.click("command-center-send");
    assert_eq!(
        home.sent(ONE, 2)[1..],
        [json!(["s2", "on the moon, tonight"])]
    );
}

/// The same list again after a reconnection never got the choice: the words
/// stop waiting and can go again.
#[gpui::test]
fn a_list_that_comes_back_takes_the_words_again(cx: &mut TestAppContext) {
    let mut home = Home::new(cx);
    home.passing(ONE, true);
    home.attached(ONE, "s", "One", true);
    home.ask(ONE, "s", select(&["Here", "Type something."]));
    home.quiet_about("Passing on your words");
    home.says("on the moon");
    home.click("command-center-send");
    assert_eq!(home.sent(ONE, 2)[1..], [json!(["s", "Type something."])]);
    home.ask(ONE, "s2", write("Deploy: Where to?"));
    assert_eq!(home.sent(ONE, 3)[2..], [json!(["s2", "on the moon"])]);
}

/// Two sessions' words wait at once, each for its own question.
#[gpui::test]
fn two_sessions_wait_for_their_own_words(cx: &mut TestAppContext) {
    let mut home = Home::new(cx);
    home.passing(ONE, true);
    home.feed(TWO, [event(json!({"type": "agent_start"}))]);
    home.ask(TWO, "u", select(&["Up", "Type something."]));
    home.click("command-center-see-all");
    home.click("command-center-row-1");
    home.click("command-center-message");
    home.types("to mars");
    home.keys("enter");
    home.target("command-center-target-0");
    home.says("Passing on your words");
    home.ask(TWO, "u2", write("Deploy: Where to?"));
    home.ask(ONE, "s2", write("Deploy: Where to?"));
    assert_eq!(home.sent(ONE, 2)[1..], [json!(["s2", "on the moon"])]);
    assert_eq!(home.sent(TWO, 2)[1..], [json!(["u2", "to mars"])]);
    home.target("command-center-target-0");
    // Only the last message has them.
    assert_eq!(home.message(), "");
    assert_eq!(home.heard().matches("on the moon").count(), 1);
}

/// S5: after words of its own, the next session is the one behind the
/// answered one, as after any answer.
#[gpui::test]
fn after_own_words_comes_the_one_behind(cx: &mut TestAppContext) {
    let mut home = Home::new(cx);
    home.ask(ONE, "a", confirm());
    home.feed(TWO, [event(json!({"type": "agent_start"}))]);
    home.ask(TWO, "s", select(&["Here", "Type something."]));
    home.ask(THREE, "w", write("Name it"));
    home.click("command-center-row-2");
    home.click("command-center-message");
    home.types("on the moon");
    home.keys("enter");
    home.ask(TWO, "s2", write("Deploy: Where to?"));
    assert_eq!(home.sent(TWO, 2)[1..], [json!(["s2", "on the moon"])]);
    home.says("Name it");
    assert!(!home.shows("command-center-yes"), "the first of the list");
}

/// L24: what is written is for the conversation chosen: when its tab goes on
/// to another it isn't sent there until the user chooses that one.
#[gpui::test]
fn what_is_written_is_for_the_conversation_chosen(cx: &mut TestAppContext) {
    let mut home = Home::new(cx);
    home.attached(ONE, "one", "One", false);
    home.target("command-center-target-0");
    home.types("only for one");
    // Attached again to the same one: still it.
    home.attached(ONE, "one", "One", false);
    home.quiet_about("another conversation");
    home.attached(ONE, "other", "Something else", false);
    home.says("another conversation");
    home.keys("enter");
    assert!(home.sent(ONE, 0).is_empty(), "{:?}", home.sent(ONE, 0));
    assert_eq!(home.message(), "only for one");
    home.target("command-center-target-0");
    home.quiet_about("another conversation");
    home.keys("enter");
    assert_eq!(home.sent(ONE, 1), [json!("only for one")]);
}

/// Nothing written for it: the panel goes on with the tab.
#[gpui::test]
fn with_no_draft_the_panel_follows_the_tab(cx: &mut TestAppContext) {
    let mut home = Home::new(cx);
    home.attached(ONE, "one", "One", false);
    home.target("command-center-target-0");
    home.attached(ONE, "other", "Something else", false);
    home.quiet_about("another conversation");
    home.types("hello");
    home.keys("enter");
    assert_eq!(home.sent(ONE, 1), [json!("hello")]);
}

/// While the tab switches conversation nothing is sent behind the switch;
/// once it did, the message is still the old one's.
#[gpui::test]
fn a_message_during_a_switch_waits_with_the_user(cx: &mut TestAppContext) {
    let mut home = Home::new(cx);
    // It waits only while the test runs, however that ends.
    let script = r#"while IFS= read -r l; do printf '%s\n' "$l" >> "$1"
raw=$(printf '%s' "$l" | sed -n 's/.*"id":\("\{0,1\}[^",}]*"\{0,1\}\).*/\1/p')
case "$l" in
*'"switch_session"'*) while [ ! -e "$1.go" ] && kill -0 $PPID 2>/dev/null; do sleep 0.01; done
printf '{"type":"response","id":%s,"command":"switch_session","success":true,"data":{"cancelled":false}}\n' "$raw";;
*'"get_state"'*) printf '{"type":"response","id":%s,"command":"get_state","success":true,"data":{"sessionId":"other","sessionName":"Something else"}}\n' "$raw";;
esac; done"#;
    let spec = pi_rpc::LaunchSpec {
        program: "/bin/sh".into(),
        args: vec![
            "-c".into(),
            script.into(),
            "sh".into(),
            home.log(ONE).to_string_lossy().into_owned(),
        ],
        cwd: home.dir.0.clone(),
        env: Vec::new(),
        launcher: "/bin/sh".into(),
        bundled: None,
    };
    let agent = home.agents[ONE].clone();
    act(&home.workspace, &mut home.cx, |_, window, cx| {
        agent.update(cx, |agent, cx| agent.start_stand_in(&spec, window, cx))
    });
    home.target("command-center-target-0");
    home.types("only for one");
    act(&home.workspace, &mut home.cx, |_, _, cx| {
        agent.update(cx, |agent, cx| {
            agent.open_session("/tmp/another.jsonl".into(), cx)
        });
    });
    home.keys("enter");
    home.says("opening another conversation");
    home.says("only for one");
    std::fs::write(home.dir.0.join("0.jsonl.go"), "").unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    while !agent.read_with(&home.cx, |agent, _| agent.title().contains("Something")) {
        assert!(Instant::now() < deadline, "never switched");
        act(&home.workspace, &mut home.cx, |_, _, _| ());
        std::thread::sleep(Duration::from_millis(5));
    }
    home.keys("enter");
    home.says("only for one");
    assert!(home.sent(ONE, 0).is_empty(), "{:?}", home.sent(ONE, 0));
}

/// A screen that opens over it and closes gives the keyboard back to the
/// field that had it.
#[gpui::test]
fn a_closed_screen_gives_the_keyboard_back(cx: &mut TestAppContext) {
    let mut home = Home::new(cx);
    home.ask(ONE, "w", write("Name it"));
    home.click("command-center-row-1");
    home.click("command-center-message");
    home.types("Ro");
    let over = |home: &mut Home| {
        act(&home.workspace, &mut home.cx, |ws, window, cx| {
            ws.open_explorer(window, cx)
        });
        act(&home.workspace, &mut home.cx, |ws, window, cx| {
            ws.close_overlay(window, cx)
        });
    };
    over(&mut home);
    home.types("sa");
    home.keys("enter");
    assert_eq!(home.sent(ONE, 1), [json!(["w", "Rosa"])]);
    // The map had it: a digit still chooses.
    home.ask(TWO, "t", confirm());
    home.keys("tab tab tab tab tab tab tab");
    over(&mut home);
    home.keys("1");
    home.says("It goes to main");
}

/// S6: it takes the keyboard from no one else: a message being written, an
/// answer with something in it, or a tab.
#[gpui::test]
fn a_field_that_goes_takes_the_keyboard_from_no_one(cx: &mut TestAppContext) {
    let mut home = Home::new(cx);
    home.ask(ONE, "w", write("Name it"));
    home.click("command-center-row-1");
    home.click("command-center-message");
    home.click("command-center-message");
    home.types("half");
    home.answered_there(ONE, "w", "x");
    home.types(" done");
    home.says("half done");

    home.ask(TWO, "w", write("Name it"));
    home.target("command-center-target-1");
    home.click("command-center-message");
    home.types("Ro");
    home.answered_there(TWO, "w", "x");
    home.types("sa");
    home.says("Rosa");

    let mut home = Home::new(cx);
    home.ask(ONE, "w", write("Name it"));
    home.click("command-center-row-1");
    home.click("command-center-message");
    home.at_tab(12);
    home.types("hel");
    home.answered_there(ONE, "w", "x");
    home.types("lo");
    let composer = home.agents[TWO].read_with(&home.cx, |agent, cx| {
        agent.composer().read(cx).value().to_string()
    });
    assert_eq!(composer, "hello");
}

/// A reconnection asks the same questions again: their order and "Later"
/// stay.
#[gpui::test]
fn a_reconnection_keeps_the_order_and_later(cx: &mut TestAppContext) {
    let mut home = Home::new(cx);
    home.ask(ONE, "a", confirm());
    home.ask(TWO, "b", confirm());
    let before = home.rows();
    assert!(before[0].contains("One"), "{before:?}");
    home.attached(ONE, "s", "One", false);
    home.ask(ONE, "a", confirm());
    assert_eq!(home.rows(), before);

    home.click("command-center-row-1");
    home.click("command-center-later");
    let before = home.rows();
    assert!(before[0].contains("Two"), "{before:?}");
    home.ask(THREE, "c", confirm());
    home.attached(ONE, "s", "One", false);
    home.ask(ONE, "a", confirm());
    let after = home.rows();
    assert!(after[2].contains("One"), "{after:?}");
}

/// A draft follows its session when its tab gets built, chosen or not.
#[gpui::test]
fn a_draft_follows_the_session_whose_tab_is_built(cx: &mut TestAppContext) {
    let home = Home::new(cx);
    let (workspace, mut cx, started) = launched(cx);
    cx.simulate_resize(size(px(1500.), px(1000.)));
    act(&workspace, &mut cx, |_, _, _| ());
    let mut home = Home {
        workspace,
        cx,
        started,
        ..home
    };
    home.target("command-center-target-0");
    home.types("for eleven");
    home.target("command-center-target-1");
    home.types("for twelve");
    home.at_tab(11);
    home.at_tab(12);
    home.back_home();
    home.says("for twelve");
    home.target("command-center-target-0");
    home.says("for eleven");
    home.quiet_about("closed");
}

/// Why a message wasn't taken, each in its words, and the text stays.
#[gpui::test]
fn each_refusal_says_why(cx: &mut TestAppContext) {
    let mut home = Home::new(cx);
    home.target("command-center-target-0");
    home.feed(ONE, [Incoming::Exited(Some(1))]);
    home.types("text one");
    home.keys("enter");
    home.says("Its agent isn't running");
    home.says("text one");

    home.target("command-center-target-1");
    home.feed(TWO, [event(json!({"type": pi_rpc::remote::RECONNECTING}))]);
    home.types("text two");
    home.keys("enter");
    home.says("Its machine is out of reach");
    home.says("text two");

    // One that hasn't started: it holds one message, and takes no answer.
    home.target("command-center-target-new");
    home.types("first");
    home.keys("enter");
    home.says("Sent to a new session");
    home.target("command-center-target-2");
    home.types("second");
    home.keys("enter");
    home.says("Another message still waits");
    home.says("second");
    let starting = home.workspace.read_with(&home.cx, |ws, _| {
        let tab = ws.spaces[0].tabs.last().unwrap();
        ws.panes[&tab.leaves()[0]].session.clone().unwrap()
    });
    home.agents.push(starting);
    home.ask(3, "c", confirm());
    home.click("command-center-see-question");
    home.click("command-center-yes");
    home.says("Its agent couldn't take the answer");
    home.says("It goes to main");
}

/// A press from assistive technology answers, sends and discards once, like
/// any other.
#[gpui::test]
fn assistive_technology_presses_once(cx: &mut TestAppContext) {
    let mut home = Home::new(cx);
    home.all_ask(|| select(&["Yes, go", "No"]));
    home.activate("command-center-row-1");
    home.activate("command-center-option-1");
    assert_eq!(home.sent(ONE, 1), [json!(["q", "No"])]);
    assert!(home.sent(TWO, 0).is_empty() && home.sent(THREE, 0).is_empty());
    home.activate("command-center-option-0");
    assert_eq!(home.sent(TWO, 1), [json!(["q", "Yes, go"])]);
    assert!(home.sent(THREE, 0).is_empty());

    home.target("command-center-target-0");
    home.types("go on");
    home.activate("command-center-send");
    assert_eq!(home.sent(ONE, 2)[1..], [json!("go on")]);
    home.ask(ONE, "w", write("Name it"));
    home.activate("command-center-see-question");
    home.click("command-center-message");
    home.types("Rosa");
    home.activate("command-center-send");
    assert_eq!(home.sent(ONE, 3)[2..], [json!(["w", "Rosa"])]);
}

/// Own words that couldn't be passed on while another session is read say
/// whose they were.
#[gpui::test]
fn words_that_fail_say_whose_they_were(cx: &mut TestAppContext) {
    let mut home = Home::new(cx);
    home.passing(ONE, true);
    home.target("command-center-target-1");
    let agent = home.agents[ONE].clone();
    let spec = pi_rpc::LaunchSpec {
        program: "/usr/bin/true".into(),
        args: Vec::new(),
        cwd: home.dir.0.clone(),
        env: Vec::new(),
        launcher: "/usr/bin/true".into(),
        bundled: None,
    };
    let question = UiRequest {
        id: "s2".into(),
        timeout: None,
        method: write("Deploy: Where to?"),
    };
    // Its backend is gone, and the tab doesn't know yet.
    home.cx.update(|window, cx| {
        agent.update(cx, |agent, cx| {
            agent.start_stand_in(&spec, window, cx);
            let deadline = Instant::now() + Duration::from_secs(10);
            while agent.mark("mark-0-") {
                assert!(Instant::now() < deadline, "it still reads");
                std::thread::sleep(Duration::from_millis(1));
            }
            agent.handle_batch([Incoming::Ui(question)], window, cx);
        })
    });
    act(&home.workspace, &mut home.cx, |_, _, cx| cx.notify());
    home.says("One: Its agent couldn't take the answer");
    home.target("command-center-target-0");
    home.says("on the moon");
}

/// The field and what is under it share both edges.
#[gpui::test]
fn the_edges_line_up(cx: &mut TestAppContext) {
    let mut home = Home::new(cx);
    home.ask(ONE, "w", write("Name it"));
    home.click("command-center-row-1");
    for (width, scale) in [
        (1500., 1.),
        (1900., 1.),
        (1000., 1.),
        (1400., 1.5),
        (640., 0.8),
    ] {
        let what = format!("{width} px at {scale}");
        home.cx.simulate_resize(size(px(width), px(900.)));
        home.cx
            .update(|_, cx| gpui_kit::component::Theme::global_mut(cx).font_size = px(16. * scale));
        for _ in 0..3 {
            act(&home.workspace, &mut home.cx, |_, _, cx| cx.notify());
        }
        let mut bounds = |part: &'static str| home.cx.debug_bounds(part).expect(part);
        let near = |a: gpui_kit::Pixels, b: gpui_kit::Pixels| (a - b).abs() < px(1.);
        let (talk, panel) = (
            bounds("command-center-talk"),
            bounds("command-center-panel"),
        );
        assert!(
            near(talk.right(), panel.right()),
            "{what}: {talk:?} {panel:?}"
        );
    }
}
