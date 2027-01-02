//! Picking a past session in Sessions, over the servers the tabs run on: the
//! conversations open in the window stay as they are (#1991).

use std::collections::HashMap;
use std::time::{Duration, Instant};

use gentle_core::remote_machines::THIS_MACHINE;
use gpui_kit::{Entity, TestAppContext, VisualTestContext};
use pi_rpc::desktop_rpc::{DesktopMethod, PROMPT_COMMAND, SCHEMA, WIDGET_KEY};
use pi_rpc::remote::Connection;
use pi_rpc::remote::relay::{self, Activity};
use serde_json::{Value, json};

use super::all_sessions::tests::{listed, pair, serve};
use super::command_center::tests::{act, change_saved, restored};
use super::{Overlay, Workspace};
use crate::features::remote;
use crate::features::session::{InertTestBackend, ReadSupport};
use crate::features::sessions::SessionsView;

/// The number the played server tags its Desktop requests with.
const TAG: u64 = 3;

/// How long a played exchange may take before the test fails.
const DEADLINE: Duration = Duration::from_secs(60);

/// The conversations every played Shell lists; `lost` has no file here.
const SAVED: [&str; 5] = ["one", "two", "past", "later", "lost"];

/// A server whose agents are Gentle Shells that list the sessions of their
/// folder and switch between them.
struct Server {
    end: Connection,
    /// The folder its sessions run in.
    folder: String,
    /// Each session it runs, and the conversation in it.
    runs: Vec<(String, String)>,
    /// What runs all of them, when it isn't Gentle Shell.
    agent: Option<relay::Agent>,
    /// The Desktop switches asked of its agents: the session and the id.
    switches: Vec<(String, String)>,
    /// What it leaves unanswered for now, and what came of it so far.
    holds: Option<fn(&Value) -> bool>,
    held: Vec<Value>,
}

impl Server {
    /// Answer `message`, or keep it.
    fn takes(&mut self, message: Value) {
        if self.holds.is_some_and(|holds| holds(&message)) {
            self.held.push(message);
        } else {
            self.answer(&message);
        }
    }

    /// Answer all it kept, and what comes from now on.
    fn releases(&mut self) {
        self.holds = None;
        for message in std::mem::take(&mut self.held) {
            self.answer(&message);
        }
    }

    fn sessions(&self) -> Value {
        let runs = self.runs.iter();
        let list: Vec<_> = runs
            .map(|(id, _)| relay::SessionInfo {
                agent: self.agent,
                ..listed(id, Activity::Idle, Some(&self.folder))
            })
            .collect();
        relay::sessions(&list)
    }

    fn conversation(&mut self, session: &str) -> &mut String {
        let mut runs = self.runs.iter_mut();
        &mut runs.find(|(id, _)| id == session).expect(session).1
    }

    /// What was said in `conversation`: nothing, in one that isn't saved.
    fn said(conversation: &str) -> Value {
        if SAVED.contains(&conversation) {
            json!([{"role": "user", "content": format!("said in {conversation}")}])
        } else {
            json!([])
        }
    }

    /// Answer one message of the app.
    fn answer(&mut self, message: &Value) {
        let session = message["session"].as_str().unwrap_or_default().to_owned();
        let id = message["id"].as_str().unwrap_or_default();
        let done = |command: &str, data: Value| {
            let record =
                json!({"type": "response", "command": command, "success": true, "data": data});
            relay::response(&session, id, record)
        };
        let replies = match message["type"].as_str() {
            Some("open") => {
                let n = self.runs.len();
                let resumed = message["resume"].as_str().and_then(|file| {
                    gentle_core::sessions::file_session_id(file.as_ref()).map(str::to_owned)
                });
                let conversation = resumed.unwrap_or_else(|| format!("blank{n}"));
                self.runs.push((format!("run{n}"), conversation));
                vec![self.sessions(), relay::opened(id, &format!("run{n}"))]
            }
            Some("attach") => {
                let shown = self.conversation(&session).clone();
                let state =
                    json!({"sessionId": shown, "sessionFile": format!("/s/t_{shown}.jsonl")});
                vec![relay::snapshot(
                    &session,
                    Self::said(&shown),
                    state,
                    Vec::new(),
                )]
            }
            Some("request") => {
                let shown = self.conversation(&session).clone();
                let command = message["command"]["type"].as_str().unwrap_or_default();
                vec![match command {
                    "get_commands" => done(
                        command,
                        json!({"commands": [{"name": "gentle:desktop", "source": "extension",
                            "description": "Handle a versioned Gentle Desktop RPC request"}]}),
                    ),
                    "get_state" => done(
                        command,
                        json!({"sessionId": shown, "sessionFile": format!("/s/t_{shown}.jsonl")}),
                    ),
                    "get_messages" => done(command, json!({"messages": Self::said(&shown)})),
                    "switch_session" => {
                        let file = message["command"]["sessionPath"].as_str().unwrap();
                        let id = gentle_core::sessions::file_session_id(file.as_ref());
                        *self.conversation(&session) = id.unwrap().into();
                        done(command, json!({"cancelled": false}))
                    }
                    _ => done(command, json!({})),
                }]
            }
            Some("desktop") => {
                let payload = message["payload"].as_str().unwrap();
                let tagged = relay::desktop_command(payload, TAG).unwrap();
                let document = tagged["message"].as_str().unwrap();
                let document = document
                    .strip_prefix(&format!("{PROMPT_COMMAND} "))
                    .unwrap();
                let document: Value = serde_json::from_str(document).unwrap();
                let handled = done("prompt", json!({"disposition": "handled"}));
                match self.desktop(&session, &document) {
                    Some(data) => {
                        let line = json!({"schema": SCHEMA, "kind": "response", "ok": true,
                            "requestId": document["requestId"], "data": data});
                        let widget = json!({"type": "extension_ui_request", "id": "w",
                            "method": "setWidget", "widgetKey": WIDGET_KEY,
                            "widgetLines": [line.to_string()]});
                        let record = relay::desktop_record(widget, TAG).unwrap();
                        vec![handled, relay::event(&session, record)]
                    }
                    None => vec![handled],
                }
            }
            _ => Vec::new(),
        };
        for reply in replies {
            self.end.send(&reply).unwrap();
        }
    }

    /// What the Shell of `session` answers to a Desktop request.
    fn desktop(&mut self, session: &str, document: &Value) -> Option<Value> {
        Some(match document["method"].as_str()? {
            "capabilities" => json!({
                "schema": SCHEMA, "command": PROMPT_COMMAND, "widget": WIDGET_KEY, "events": [],
                "methods": ["capabilities", "get_snapshot", "list_sessions", "switch_session"],
            }),
            "get_snapshot" => json!({"schema": SCHEMA, "sequence": 1, "state": {}}),
            "list_sessions" => {
                let shown = self.conversation(session).clone();
                let list: Vec<_> = SAVED
                    .iter()
                    .map(|id| {
                        json!({"id": id, "name": null, "modified": 1_793_577_600_000u64,
                            "messageCount": 3, "firstMessage": id, "project": "app",
                            "current": *id == shown})
                    })
                    .collect();
                json!({"sessions": list, "nextCursor": null})
            }
            "switch_session" => {
                let id = document["params"]["id"].as_str()?;
                self.switches.push((session.into(), id.into()));
                *self.conversation(session) = id.into();
                json!({"id": id, "changed": true, "cancelled": false})
            }
            _ => return None,
        })
    }
}

/// The window, and the servers its tabs run on: this computer's, then `box`'s.
struct Played {
    workspace: Entity<Workspace>,
    cx: VisualTestContext,
    servers: Vec<Server>,
    /// The key of `box`.
    machine: String,
    _dir: crate::TestDir,
}

impl Played {
    /// Workspace A with two saved agent tabs, B with one, none built, and
    /// both servers connected. `box` runs a session in its `/srv/app`.
    fn new(cx: &mut TestAppContext) -> Self {
        Self::on(cx, None)
    }

    /// The same; with `run`, both are the one server of this computer, which
    /// `box` reaches by another address.
    fn on(cx: &mut TestAppContext, run: Option<&str>) -> Self {
        let (workspace, mut cx, _) = restored(cx);
        let (dir, saved, _) = serve(Vec::new(), Vec::new(), &mut cx);
        cx.update(|_, cx| cx.remove_global::<InertTestBackend>());
        let folder = std::env::temp_dir().to_string_lossy().into_owned();
        let mut servers = Vec::new();
        for (key, folder, runs) in [
            (THIS_MACHINE, folder.as_str(), Vec::new()),
            (
                saved.fingerprint.as_str(),
                "/srv/app",
                vec![("run0".to_owned(), "one".to_owned())],
            ),
        ] {
            let (app, end) = pair();
            let mut hello = pi_rpc::remote::plain::hello();
            hello["instance"] = json!(run);
            cx.update(|_, cx| remote::reconnect(key, Some(app), &hello, cx));
            let server = Server {
                end,
                folder: folder.into(),
                runs,
                agent: None,
                switches: Vec::new(),
                holds: None,
                held: Vec::new(),
            };
            server.end.send(&server.sessions()).unwrap();
            servers.push(server);
        }
        Self {
            workspace,
            cx,
            servers,
            machine: saved.fingerprint,
            _dir: dir,
        }
    }

    /// Answer what the app asks until `done`.
    #[track_caller]
    fn until(&mut self, what: &str, done: impl Fn(&Workspace, &gpui_kit::App) -> bool) {
        self.until_all(what, |played| {
            played
                .workspace
                .read_with(&played.cx, |ws, cx| done(ws, cx))
        });
    }

    /// The same, looking at the servers too.
    #[track_caller]
    fn until_all(&mut self, what: &str, done: impl Fn(&Self) -> bool) {
        let deadline = Instant::now() + DEADLINE;
        loop {
            self.cx.run_until_parked();
            let mut moved = false;
            for server in &mut self.servers {
                let incoming = server.end.incoming();
                while let Ok(message) = incoming.try_recv() {
                    moved = true;
                    server.takes(message);
                }
            }
            if !moved && done(self) {
                return;
            }
            assert!(Instant::now() < deadline, "never: {what}");
            if !moved {
                std::thread::sleep(Duration::from_millis(5));
                // What waits for a moment (a timer) comes too.
                self.cx.executor().advance_clock(Duration::from_millis(5));
            }
        }
    }

    fn act<R>(
        &mut self,
        change: impl FnOnce(
            &mut Workspace,
            &mut gpui_kit::Window,
            &mut gpui_kit::Context<Workspace>,
        ) -> R,
    ) -> R {
        act(&self.workspace, &mut self.cx, change)
    }

    /// Until the tab in front has said it all: its conversation, `None` for a
    /// blank one, and that its Shell lists and switches.
    #[track_caller]
    fn front_shows(&mut self, conversation: Option<&str>) {
        let what = format!("{conversation:?} in front");
        self.until(&what, |ws, cx| {
            let Some(agent) = ws.active_session() else {
                return false;
            };
            let agent = agent.read(cx);
            let shows = match conversation {
                Some(id) => agent.has_conversation() && agent.pi_id() == Some(id),
                None => agent.is_blank() && agent.pi_id().is_some(),
            };
            shows && agent.read_support(DesktopMethod::SwitchSession) == ReadSupport::Rpc
        });
    }

    /// Open Sessions on the tab in front and pick `id`.
    #[track_caller]
    fn pick(&mut self, id: &str) {
        self.act(|ws, window, cx| ws.open_sessions(window, cx));
        fn sessions(ws: &Workspace) -> Entity<SessionsView> {
            match &ws.overlay {
                Some((Overlay::Sessions(view), _)) => view.clone(),
                _ => panic!("no Sessions screen"),
            }
        }
        self.until("the sessions listed", |ws, cx| {
            sessions(ws).read(cx).listed_ids().len() == SAVED.len()
        });
        let view = self.workspace.read_with(&self.cx, |ws, _| sessions(ws));
        view.update(&mut self.cx, |view, cx| view.press_open(id, cx));
        self.until("Sessions closed", |ws, _| ws.overlay.is_none());
    }

    /// The ids of the tabs of workspace A, in their order.
    fn tabs(&self) -> Vec<usize> {
        self.workspace.read_with(&self.cx, |ws, _| {
            ws.spaces[0].tabs.iter().map(|tab| tab.id).collect()
        })
    }

    /// The id of the tab in front.
    fn front(&self) -> usize {
        self.workspace
            .read_with(&self.cx, |ws, _| ws.tab().unwrap().id)
    }

    /// The conversation each built agent tab of A shows.
    fn shown(&self) -> HashMap<usize, String> {
        self.workspace.read_with(&self.cx, |ws, cx| {
            let tabs = ws.spaces[0].tabs.iter();
            tabs.filter_map(|tab| {
                let agent = ws.panes.get(&tab.focused()?)?.session.as_ref()?;
                Some((tab.id, agent.read(cx).pi_id()?.to_owned()))
            })
            .collect()
        })
    }
}

impl Played {
    /// Follow the session `run` of `box` in a tab of its own, in front.
    fn follows(&mut self, run: &'static str) {
        self.servers[1]
            .end
            .send(&self.servers[1].sessions())
            .unwrap();
        let machine = self.machine.clone();
        self.until("its session listed", |_, cx| {
            super::all_sessions::session_ref(&machine, run, cx).is_some()
        });
        self.act(|ws, window, cx| {
            let at = super::all_sessions::session_ref(&machine, run, cx).unwrap();
            ws.open_relay_session(at, false, window, cx);
        });
    }
}

/// Agents on an older Gentle Shell than the terminal's are told in the bell,
/// with both versions.
#[gpui::test]
fn an_older_gentle_shell_than_the_terminals_is_told_in_the_bell(cx: &mut TestAppContext) {
    let (workspace, mut cx, _) = restored(cx);
    let versions = ("5.1.0".to_owned(), "5.8.0-main.d2c64e0".to_owned());
    act(&workspace, &mut cx, |ws, _, cx| {
        ws.notice_older_shell(&versions, false, cx)
    });
    workspace.read_with(&cx, |ws, cx| {
        let notices = ws.notices.read(cx);
        assert_eq!(notices.unread(), 1);
        let message = &notices.iter().next().unwrap().message;
        assert!(message.contains("5.1.0"), "{message}");
        assert!(message.contains("5.8.0-main.d2c64e0"), "{message}");
    });
}

/// Save the conversation `id` of `cwd` in the agent home of this (isolated)
/// process, as Pi names it.
fn save(id: &str, cwd: &std::path::Path) -> std::path::PathBuf {
    let name = gentle_core::sessions::session_dir_name(cwd);
    let dir = pi_rpc::resolve_homes().agent.join("sessions").join(name);
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join(format!("2026-12-30T10-00-00-000Z_{id}.jsonl"));
    let header = json!({"type": "session", "version": 3, "id": id, "cwd": cwd,
        "timestamp": "2026-12-30T10:00:00.000Z"});
    let said = json!({"type": "message", "id": "m", "parentId": null,
        "timestamp": "2026-12-30T10:00:01.000Z",
        "message": {"role": "user", "content": format!("said in {id}"), "timestamp": 1}});
    std::fs::write(&file, format!("{header}\n{said}\n")).unwrap();
    file
}

/// With a conversation in front, a past one opens in a tab of its own, and
/// one that a tab already shows brings that tab; only a blank tab takes it in
/// place. Whatever is picked, the other tabs stay, with what they show.
#[gpui::test]
fn a_pick_leaves_every_open_conversation_alone(cx: &mut TestAppContext) {
    if super::isolate_test_homes(
        "features::workspace::picked_session_tests::a_pick_leaves_every_open_conversation_alone",
    ) {
        return;
    }
    let mut played = Played::new(cx);
    let cwd = std::env::temp_dir();
    let [one, two, ..] = ["one", "two", "past", "later"].map(|id| save(id, &cwd));
    played.act(|ws, window, cx| {
        change_saved(ws, 11, |pane| pane.session = Some(one));
        change_saved(ws, 12, |pane| pane.session = Some(two));
        ws.go_to_tab(11, window, cx);
    });
    played.front_shows(Some("one"));
    played.act(|ws, window, cx| ws.go_to_tab(12, window, cx));
    played.front_shows(Some("two"));

    // A conversation in front: a new tab, launched on the file.
    played.pick("past");
    played.front_shows(Some("past"));
    let tabs = played.tabs();
    assert_eq!(tabs.len(), 3, "a new tab: {tabs:?}");
    assert_eq!(tabs[..2], [11, 12]);
    assert_eq!(played.front(), tabs[2]);
    let kept = [(11, "one"), (12, "two"), (tabs[2], "past")];
    let kept = HashMap::from(kept.map(|(tab, id)| (tab, id.to_owned())));
    assert_eq!(played.shown(), kept);

    // One a tab shows: that tab, from one with a conversation.
    played.pick("one");
    played.front_shows(Some("one"));
    assert_eq!(played.front(), 11);
    assert_eq!(
        (played.tabs(), played.shown()),
        (tabs.clone(), kept.clone())
    );
    let switches = &played.servers[0].switches;
    assert!(switches.is_empty(), "no agent was switched: {switches:?}");

    // And from a blank one, which stays blank.
    played.act(|ws, window, cx| ws.on_new_tab(&super::NewTab, window, cx));
    played.front_shows(None);
    let blank = played.front();
    played.pick("two");
    played.front_shows(Some("two"));
    assert_eq!(played.front(), 12);
    assert!(played.servers[0].switches.is_empty());

    // The blank one takes one no tab shows, in place.
    played.act(|ws, window, cx| ws.go_to_tab(blank, window, cx));
    played.front_shows(None);
    played.pick("later");
    played.front_shows(Some("later"));
    assert_eq!((played.front(), played.tabs().len()), (blank, 4));
    let switches = played.servers[0].switches.clone();
    assert_eq!(switches.len(), 1, "{switches:?}");
    assert_eq!(switches[0].1, "later");

    // One this computer has no file of opens by its id, in a new tab too.
    played.pick("lost");
    played.front_shows(Some("lost"));
    assert_eq!(played.tabs().len(), 5);
    let mut all = kept;
    all.extend([(blank, "later".into()), (played.front(), "lost".into())]);
    assert_eq!(played.shown(), all);

    // The other workspace wasn't touched.
    played.workspace.read_with(&played.cx, |ws, _| {
        assert_eq!(ws.current, 0);
        let tabs: Vec<_> = ws.spaces[1].tabs.iter().map(|tab| tab.id).collect();
        assert_eq!(tabs, [21]);
    });
}

/// A tab whose session closed on its machine can't go on with it: picking its
/// conversation in a new agent there opens it in that one. While the machine
/// still lists the session, a pick brings the stopped tab, which can restart.
#[gpui::test]
fn a_pick_passes_over_a_tab_whose_session_closed_on_its_machine(cx: &mut TestAppContext) {
    if super::isolate_test_homes(
        "features::workspace::picked_session_tests::a_pick_passes_over_a_tab_whose_session_closed_on_its_machine",
    ) {
        return;
    }
    let mut played = Played::new(cx);
    played.servers[1]
        .runs
        .push(("run1".into(), "blank1".into()));
    played.follows("run0");
    played.front_shows(Some("one"));
    let stopped = played.front();
    played.follows("run1");
    played.front_shows(None);
    let fresh = played.front();

    let refused = json!({"type": "error", "session": "run0",
        "message": "there is no such session"});
    played.servers[1].end.send(&refused).unwrap();
    played.until("the first one stopped", |ws, cx| {
        let mut agents = ws.panes.values().filter_map(|pane| pane.session.as_ref());
        agents.any(|agent| agent.read(cx).stopped())
    });
    played.pick("one");
    assert_eq!(played.front(), stopped, "its machine still lists it");

    played.act(|ws, window, cx| ws.go_to_tab(fresh, window, cx));
    played.servers[1].runs.retain(|(run, _)| run != "run0");
    let sessions = played.servers[1].sessions();
    played.servers[1].end.send(&sessions).unwrap();
    let machine = played.machine.clone();
    played.until("its session gone", |_, cx| {
        super::all_sessions::session_ref(&machine, "run0", cx).is_none()
    });
    played.pick("one");
    assert_eq!(played.front(), fresh);
    played.front_shows(Some("one"));
    let switched = [("run1".to_owned(), "one".to_owned())];
    assert_eq!(played.servers[1].switches, switched);
}

/// The same on another machine: the tab that follows a session there keeps
/// its conversation, and the one picked opens in a new session of that
/// machine, in the same folder. No agent of this computer is started for it.
#[gpui::test]
fn a_pick_on_another_machine_opens_there_beside_the_conversation(cx: &mut TestAppContext) {
    if super::isolate_test_homes(
        "features::workspace::picked_session_tests::a_pick_on_another_machine_opens_there_beside_the_conversation",
    ) {
        return;
    }
    let mut played = Played::new(cx);
    played.follows("run0");
    played.front_shows(Some("one"));
    let first = played.front();

    played.pick("past");
    played.front_shows(Some("past"));
    let second = played.front();
    assert_eq!(played.tabs(), [11, 12, first, second]);
    let there = |played: &Played| {
        let on = |tab: usize, id: &str| (tab, id.to_owned());
        assert_eq!(
            played.shown(),
            HashMap::from([on(first, "one"), on(second, "past")])
        );
        assert_eq!(
            played.servers[1].switches,
            [("run1".to_owned(), "past".to_owned())],
            "only the new session was switched"
        );
        assert!(played.servers[0].runs.is_empty(), "nothing started here");
    };
    there(&played);

    // Both are in a tab now: a pick brings it.
    played.pick("one");
    played.front_shows(Some("one"));
    assert_eq!(played.front(), first);
    there(&played);
    assert_eq!(played.servers[1].runs.len(), 2);
}

/// A tab of Claude lists Claude's conversations, which only Claude can open:
/// the new session there is Claude's too, whatever a new one begins with.
#[gpui::test]
fn a_pick_on_another_machine_keeps_what_runs_it(cx: &mut TestAppContext) {
    if super::isolate_test_homes(
        "features::workspace::picked_session_tests::a_pick_on_another_machine_keeps_what_runs_it",
    ) {
        return;
    }
    for agent in [None, Some(relay::Agent::Claude)] {
        let mut played = Played::new(cx);
        played.servers[1].agent = agent;
        played.follows("run0");
        played.front_shows(Some("one"));
        played.servers[1].holds = Some(|message| message["type"] == "open");
        played.pick("past");
        played.until_all("a session asked for", |played| {
            !played.servers[1].held.is_empty()
        });
        assert_eq!(relay::agent(&played.servers[1].held[0]), Ok(agent));
        played.servers[1].releases();
        played.front_shows(Some("past"));
    }
}

/// A tab still waiting for the conversation picked has it already: picked
/// again from a blank tab, it comes to the front, and the blank one stays so.
#[gpui::test]
fn a_pick_finds_the_tab_that_waits_for_the_conversation(cx: &mut TestAppContext) {
    if super::isolate_test_homes(
        "features::workspace::picked_session_tests::a_pick_finds_the_tab_that_waits_for_the_conversation",
    ) {
        return;
    }
    let mut played = Played::new(cx);
    let two = save("two", &std::env::temp_dir());
    played.act(|ws, window, cx| {
        change_saved(ws, 12, |pane| pane.session = Some(two));
        ws.go_to_tab(11, window, cx);
    });
    played.front_shows(None);
    played.act(|ws, window, cx| ws.go_to_tab(12, window, cx));
    played.front_shows(Some("two"));

    // The Shell of the next session doesn't answer yet.
    assert_eq!(played.servers[0].runs.len(), 2);
    played.servers[0].holds =
        Some(|message| message["type"] == "desktop" && message["session"] == "run2");
    played.pick("lost");
    played.until_all("its Shell asked", |played| {
        !played.servers[0].held.is_empty()
    });
    let waiting = played.front();
    assert_eq!(played.tabs(), [11, 12, waiting]);
    played.act(|ws, window, cx| ws.go_to_tab(11, window, cx));
    played.pick("lost");
    assert_eq!(played.front(), waiting);
    played.servers[0].releases();
    played.front_shows(Some("lost"));
    assert_eq!(played.tabs(), [11, 12, waiting]);
    let only = [("run2".to_owned(), "lost".to_owned())];
    assert_eq!(played.servers[0].switches, only);
}

/// Picked again while its session is still starting on the other machine,
/// from the same tab or a blank one, a conversation gets one session and one
/// tab.
#[gpui::test]
fn a_pick_starts_one_session_on_another_machine(cx: &mut TestAppContext) {
    if super::isolate_test_homes(
        "features::workspace::picked_session_tests::a_pick_starts_one_session_on_another_machine",
    ) {
        return;
    }
    let mut played = Played::new(cx);
    played.servers[1]
        .runs
        .push(("run1".into(), "blank1".into()));
    played.follows("run1");
    played.front_shows(None);
    let blank = played.front();
    played.follows("run0");
    played.front_shows(Some("one"));
    let first = played.front();

    played.servers[1].holds = Some(|message| message["type"] == "open");
    played.pick("past");
    played.until_all("a session asked for", |played| {
        !played.servers[1].held.is_empty()
    });
    played.pick("past");
    played.act(|ws, window, cx| ws.go_to_tab(blank, window, cx));
    played.pick("past");
    assert_eq!(played.front(), blank);
    played.servers[1].releases();
    played.front_shows(Some("past"));
    let new = played.front();
    assert_eq!(played.tabs(), [11, 12, blank, first, new]);
    assert_eq!(played.servers[1].runs.len(), 3);
    let only = [("run2".to_owned(), "past".to_owned())];
    assert_eq!(played.servers[1].switches, only);
}

/// The same conversation can be saved on two machines: a tab of the other one
/// isn't the one picked on this computer.
#[gpui::test]
fn a_pick_here_ignores_the_tabs_of_another_machine(cx: &mut TestAppContext) {
    if super::isolate_test_homes(
        "features::workspace::picked_session_tests::a_pick_here_ignores_the_tabs_of_another_machine",
    ) {
        return;
    }
    let mut played = Played::new(cx);
    played.servers[1].runs = vec![("run1".into(), "blank1".into())];
    played.follows("run1");
    played.front_shows(None);
    // Gone to there, its state names the file.
    played.pick("one");
    played.front_shows(Some("one"));
    let there = played.front();
    played.act(|ws, window, cx| ws.go_to_tab(11, window, cx));
    played.front_shows(None);
    played.pick("one");
    played.front_shows(Some("one"));
    assert_eq!(played.front(), 11, "in the blank tab, in place");
    assert_eq!(played.tabs(), [11, 12, there]);
    assert_eq!(played.servers[1].switches.len(), 1);
    // Nor is its file one of this computer's.
    let open = played
        .workspace
        .read_with(&played.cx, |ws, cx| ws.open_conversations(cx));
    let file = std::path::Path::new("/s/t_one.jsonl");
    assert_eq!(open.iter().filter(|tab| tab.file == file).count(), 1);
}

/// A tab that follows a session of this computer by another of its addresses
/// is this computer's: the conversation it shows is found there.
#[gpui::test]
fn a_pick_finds_the_tab_on_this_computers_other_address(cx: &mut TestAppContext) {
    if super::isolate_test_homes(
        "features::workspace::picked_session_tests::a_pick_finds_the_tab_on_this_computers_other_address",
    ) {
        return;
    }
    let mut played = Played::on(cx, Some("run"));
    let machine = played.machine.clone();
    played.until("both are this computer", |_, cx| {
        let mut machines = remote::get(cx).unwrap().machines().iter();
        machines.all(|machine| machine.is_this_computer())
    });
    played.act(|ws, window, cx| {
        let at = remote::SessionRef {
            machine,
            machine_name: "box".into(),
            session: "run0".into(),
            title: "one".into(),
        };
        ws.open_relay_session(at, false, window, cx);
    });
    played.front_shows(Some("one"));
    let there = played.front();
    played.act(|ws, window, cx| ws.go_to_tab(11, window, cx));
    played.front_shows(None);
    played.pick("one");
    assert_eq!(played.front(), there);
    assert_eq!(played.tabs(), [11, 12, there]);
    assert!(played.servers[0].switches.is_empty());
}

/// What was picked and never came is no longer open: its tab was closed, or
/// its session didn't start on the other machine. Picked again, it opens.
#[gpui::test]
fn a_conversation_that_never_came_opens_when_picked_again(cx: &mut TestAppContext) {
    if super::isolate_test_homes(
        "features::workspace::picked_session_tests::a_conversation_that_never_came_opens_when_picked_again",
    ) {
        return;
    }
    let mut played = Played::new(cx);
    played.follows("run0");
    played.front_shows(Some("one"));
    let first = played.front();

    played.servers[1].holds = Some(|message| message["type"] == "open");
    played.pick("past");
    played.until_all("a session asked for", |played| {
        !played.servers[1].held.is_empty()
    });
    let asked = played.servers[1].held.remove(0);
    let refused = json!({"type": "error", "id": asked["id"], "message": "no room"});
    played.servers[1].end.send(&refused).unwrap();
    played.until("the start given up", |ws, _| ws.resuming_there.is_empty());
    assert_eq!(played.tabs(), [11, 12, first]);

    // Again, and its tab goes before its Shell answers.
    played.servers[1].holds =
        Some(|message| message["type"] == "desktop" && message["session"] == "run1");
    played.pick("past");
    played.until_all("its Shell asked", |played| {
        !played.servers[1].held.is_empty()
    });
    assert_eq!(played.tabs().len(), 4);
    played.act(|ws, window, cx| {
        let index = ws.space().unwrap().active;
        ws.close_tab_now(index, window, cx);
        ws.go_to_tab(first, window, cx);
    });
    played.servers[1].holds = None;
    played.servers[1].held.clear();
    played.pick("past");
    played.front_shows(Some("past"));
    assert_eq!(played.tabs().len(), 4);
    let only = [("run2".to_owned(), "past".to_owned())];
    assert_eq!(played.servers[1].switches, only);
}

/// A file picked again before the agent of the blank tab that takes it
/// answered is that tab's already, from it or from another one.
#[gpui::test]
fn a_file_picked_twice_opens_once(cx: &mut TestAppContext) {
    if super::isolate_test_homes(
        "features::workspace::picked_session_tests::a_file_picked_twice_opens_once",
    ) {
        return;
    }
    let mut played = Played::new(cx);
    let cwd = std::env::temp_dir();
    let past = save("past", &cwd);
    played.act(|ws, window, cx| ws.go_to_tab(11, window, cx));
    played.front_shows(None);
    played.act(|ws, window, cx| ws.go_to_tab(12, window, cx));
    played.front_shows(None);

    played.servers[0].holds = Some(|message| message["command"]["type"] == "switch_session");
    let pick = |played: &mut Played| {
        let (past, cwd) = (past.clone(), cwd.clone());
        played.act(|ws, window, cx| ws.open_conversation(past, cwd, window, cx));
    };
    pick(&mut played);
    played.until_all("the agent asked", |played| {
        !played.servers[0].held.is_empty()
    });
    pick(&mut played);
    played.until("the second pick settled", |_, _| true);
    assert_eq!((played.tabs(), played.front()), (vec![11, 12], 12));
    played.act(|ws, window, cx| ws.go_to_tab(11, window, cx));
    pick(&mut played);
    played.until("the third pick settled", |_, _| true);
    assert_eq!((played.tabs(), played.front()), (vec![11, 12], 12));
    assert_eq!(played.servers[0].held.len(), 1, "asked once");
    played.servers[0].releases();
    played.front_shows(Some("past"));
    assert_eq!(played.tabs(), [11, 12]);
}
