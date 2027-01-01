//! What is picked in the panel that "+ New session" → "Another folder or
//! machine…" opens is who the Command center talks to next, without leaving
//! it. The same panel opened any other way does what it always did.

use std::path::Path;

use gpui_kit::{AppContext as _, Focusable as _};
use pi_rpc::remote::relay::{self, Activity};

use super::super::super::all_sessions::tests::listed;
use super::super::super::{
    Invisible, OpenWorkspaces, PaletteAction, PaletteEvent, PaneFactories, PaneItem, PaneKind,
};
use super::new_session::NEW;
use super::*;
use crate::features::explorer::ExplorerEvent;
use crate::features::files::FileView;
use crate::features::remote::SessionRef;
use crate::features::terminal::TerminalView;

const ANOTHER: &str = "menu-gentle::OpenWorkspaces";
const IMAGE: &str = "composer-image-0";

impl Home {
    /// The panel, by the last row of the menu of "+ New session".
    fn opens_panel(&mut self) {
        self.click(NEW);
        self.redraw();
        self.click(ANOTHER);
        self.redraw();
    }

    /// Run a row of the panel that is open.
    fn runs_row(&mut self, action: PaletteAction) {
        act(&self.workspace, &mut self.cx, |ws, _, cx| {
            let Some((Overlay::Palette(view), _)) = &ws.overlay else {
                panic!("no panel");
            };
            view.update(cx, |_, cx| cx.emit(PaletteEvent::Run(action)));
        });
        self.redraw();
    }

    /// Open the panel from the Command center and run one of its rows.
    fn runs_there(&mut self, action: PaletteAction) {
        self.opens_panel();
        self.runs_row(action);
    }

    /// The Command center shows, talks to `to`, and what is typed goes after
    /// `text`, which it has.
    #[track_caller]
    fn writes_on(&mut self, text: &str, to: &str) {
        assert!(at_home(&self.workspace, &mut self.cx));
        assert!(!self.explorer(), "nothing is over it");
        assert_eq!(self.talks_to(), to);
        assert_eq!(self.message(), text);
        self.types("!");
        assert_eq!(self.message(), format!("{text}!"), "the keyboard is there");
        self.keys("backspace");
    }

    fn explorer(&self) -> bool {
        self.workspace.read_with(&self.cx, |ws, _| {
            matches!(ws.overlay, Some((Overlay::Explorer(_), _)))
        })
    }

    /// The name and the tabs of each workspace.
    fn spaces(&self) -> Vec<(String, usize)> {
        self.workspace.read_with(&self.cx, |ws, _| {
            let spaces = ws.spaces.iter();
            spaces.map(|it| (it.name.clone(), it.tabs.len())).collect()
        })
    }

    fn folder(&self, name: &str) -> PathBuf {
        let folder = self.dir.0.join(name);
        std::fs::create_dir(&folder).unwrap();
        folder
    }

    /// The agent of the last tab of the last workspace, as `home.agents`' last.
    fn last_agent(&mut self) -> usize {
        let agent = self.workspace.read_with(&self.cx, |ws, _| {
            let tab = ws.spaces.last().unwrap().tabs.last().unwrap();
            ws.panes[&tab.leaves()[0]].session.clone().unwrap()
        });
        self.agents.push(agent);
        self.agents.len() - 1
    }
}

fn far(machine: &str, session: &str) -> PaletteAction {
    PaletteAction::OpenRemoteSession(SessionRef {
        machine: machine.into(),
        machine_name: "box".into(),
        session: session.into(),
        title: session.into(),
    })
}

/// S1, S2: a workspace with tabs is where the new session goes. What was
/// written and attached stays, the keyboard is after it, nothing starts and
/// nothing is sent until the user does.
#[gpui::test]
fn a_workspace_is_where_the_new_session_goes(cx: &mut TestAppContext) {
    let mut home = Home::new(cx);
    home.target("command-center-target-0");
    home.pastes_image(1);
    home.types("fix");
    let text = home.message();
    home.opens_panel();
    home.types("B");
    home.keys("enter");
    home.redraw();
    home.writes_on(&text, "New session in B");
    assert!(home.shows(IMAGE), "what was attached");
    assert_eq!((home.tabs(), home.started.get()), (3, 0));
    assert!(home.sent(ONE, 0).is_empty() && home.sent(THREE, 0).is_empty());
    home.keys("enter");
    home.says("Sent to a new session in B");
    assert_eq!(home.spaces(), [("A".into(), 2), ("B".into(), 2)]);
}

/// S2: the keyboard goes to the message also when the map had it.
#[gpui::test]
fn the_keyboard_goes_to_the_message(cx: &mut TestAppContext) {
    let mut home = Home::new(cx);
    home.types("fix");
    home.keys("tab tab tab tab tab tab tab");
    home.runs_there(PaletteAction::SwitchWorkspace(1));
    home.writes_on("fix", "New session in B");
}

/// S1, S2: a workspace the pick creates, by its name or by a folder without
/// one, starts no agent today: it is where the new session goes. A folder
/// that has one creates no other.
#[gpui::test]
fn a_workspace_it_creates_is_where_the_new_session_goes(cx: &mut TestAppContext) {
    let mut home = Home::new(cx);
    home.types("fix");
    home.runs_there(PaletteAction::CreateWorkspace {
        name: "notes".into(),
    });
    home.writes_on("fix", "New session in notes");
    let folder = home.folder("lab");
    home.runs_there(PaletteAction::OpenFolder(folder.clone()));
    home.writes_on("fix", "New session in lab");
    home.runs_there(PaletteAction::SwitchWorkspace(0));
    home.writes_on("fix", "New session in A");
    home.runs_there(PaletteAction::OpenFolder(folder));
    home.writes_on("fix", "New session in lab");
    let spaces = [("A", 2), ("B", 1), ("notes", 0), ("lab", 0)];
    assert_eq!(home.spaces(), spaces.map(|(name, n)| (name.into(), n)));
    assert_eq!(home.started.get(), 0);
}

/// The first workspace too, with none open, before the welcome is known.
#[gpui::test]
fn the_first_workspace_is_created_behind(cx: &mut TestAppContext) {
    let mut home = Home::new(cx);
    home.says_nothing_yet();
    act(&home.workspace, &mut home.cx, |ws, _, cx| {
        ws.spaces.clear();
        ws.current = 0;
        cx.notify();
    });
    home.types("fix");
    let folder = home.folder("lab");
    home.runs_there(PaletteAction::OpenFolder(folder));
    home.writes_on("fix", "New session in lab");
    assert_eq!(home.spaces(), [("lab".into(), 0)]);
}

/// S1, S2: the explorer opens over the Command center. A folder whose
/// workspace has no agent starts one, in a tab behind, and it is the one
/// talked to; one that has an agent is where the new session goes.
#[gpui::test]
fn a_folder_of_the_explorer_opens_behind(cx: &mut TestAppContext) {
    let mut home = Home::new(cx);
    home.types("fix");
    let folder = home.folder("lab");
    home.runs_there(PaletteAction::OpenExplorer);
    assert!(home.explorer() && at_home(&home.workspace, &mut home.cx));
    home.picks(ExplorerEvent::OpenAgent(folder.clone()));
    assert_eq!((home.tabs(), home.started.get()), (4, 1));
    assert_eq!(home.spaces()[2], ("lab".into(), 1));
    let new = home.last_agent();
    home.back(new);
    assert!(home.sent(new, 0).is_empty(), "nothing is sent by picking");
    let agent = home.agents[new].clone();
    act(&home.workspace, &mut home.cx, |_, _, cx| {
        agent.update(cx, |agent, cx| {
            agent.set_restored_title(Some("Lab".into()), cx)
        })
    });
    home.redraw();
    home.writes_on("fix", "Lab");
    home.keys("enter");
    assert_eq!(home.sent(new, 1), [json!("fix")]);
    assert_eq!(home.tabs(), 4, "to that one");

    home.runs_there(PaletteAction::OpenExplorer);
    home.picks(ExplorerEvent::OpenAgent(folder));
    home.writes_on("", "New session in lab");
    assert_eq!((home.tabs(), home.started.get()), (4, 1));
}

/// S1: a terminal or a file of the explorer opens in a tab behind, which the
/// Command center says and goes to.
#[gpui::test]
fn a_terminal_or_a_file_opens_behind(cx: &mut TestAppContext) {
    let mut home = Home::new(cx);
    fn fake(
        kind: PaneKind,
    ) -> impl Fn(PathBuf, &mut gpui_kit::Window, &mut gpui_kit::App) -> PaneItem {
        move |_, _, cx| PaneItem {
            kind,
            view: cx.new(|_| Invisible).into(),
            focus: cx.focus_handle(),
            title: Rc::new(|_| "Pane".into()),
            unsaved: None,
        }
    }
    home.cx.update(|_, cx| {
        cx.set_global(PaneFactories {
            terminal: Some(Rc::new(fake(PaneKind::Terminal))),
            file: Some(Rc::new(fake(PaneKind::File))),
            ..Default::default()
        })
    });
    home.types("fix");
    let folder = home.folder("lab");
    home.runs_there(PaletteAction::OpenExplorer);
    home.picks(ExplorerEvent::OpenTerminal(folder.clone()));
    home.writes_on("fix", "New session in lab");
    assert_eq!(home.spaces()[2], ("lab".into(), 1));

    home.runs_there(PaletteAction::OpenExplorer);
    home.picks(ExplorerEvent::OpenFile(folder.join("notes.txt")));
    home.writes_on("fix", "New session in lab");
    assert_eq!(home.spaces()[0], ("A".into(), 3));
    assert_eq!(home.started.get(), 0);
    home.says("It is open in a tab");
    home.click("command-center-sent-open");
    home.redraw();
    assert!(!at_home(&home.workspace, &mut home.cx));
    let shown = home.workspace.read_with(&home.cx, |ws, _| {
        ws.panes[&ws.focused_pane().unwrap()].item.kind
    });
    assert_eq!(shown, PaneKind::File);
}

/// S3: a file that can't be read, and a terminal whose shell doesn't start,
/// add no tab and no workspace: the Command center says why. The explorer
/// opened another way still shows it in a tab.
#[gpui::test]
fn a_file_or_a_terminal_that_fails_is_said(cx: &mut TestAppContext) {
    let mut home = Home::new(cx);
    home.cx.update(|_, cx| {
        cx.set_global(PaneFactories {
            terminal: Some(Rc::new(|cwd, window, cx| {
                let shell = || ("/nowhere/a-shell".to_owned(), Vec::new());
                let view = cx.new(|cx| TerminalView::with_shell(cwd, shell, window, cx));
                PaneItem {
                    kind: PaneKind::Terminal,
                    focus: view.focus_handle(cx),
                    view: view.into(),
                    title: Rc::new(|_| "Terminal".into()),
                    unsaved: None,
                }
            })),
            file: Some(Rc::new(|path, window, cx| {
                let view = cx.new(|cx| FileView::open(path, window, cx));
                PaneItem {
                    kind: PaneKind::File,
                    focus: view.focus_handle(cx),
                    view: view.into(),
                    title: Rc::new(|_| "File".into()),
                    unsaved: None,
                }
            })),
            ..Default::default()
        })
    });
    home.target("command-center-target-0");
    home.types("fix");
    let folder = home.folder("lab");
    let binary = folder.join("a.bin");
    std::fs::write(&binary, [0, 1, 2]).unwrap();
    let (spaces, panes) = (home.spaces(), home.panes());
    let gone = folder.join("gone.txt");
    for (pick, why) in [
        (
            ExplorerEvent::OpenFile(gone.clone()),
            "Can't read this file: No such file",
        ),
        (
            ExplorerEvent::OpenFile(binary),
            "Binary file: This file isn't text.",
        ),
        (
            ExplorerEvent::OpenTerminal(folder.clone()),
            "Could not start the shell:",
        ),
    ] {
        home.runs_there(PaletteAction::OpenExplorer);
        home.picks(pick);
        home.says(why);
        home.quiet_about("It is open in a tab");
        home.writes_on("fix", "One");
        assert_eq!((home.spaces(), home.panes()), (spaces.clone(), panes));
    }

    // One that can be read opens.
    let notes = folder.join("notes.txt");
    std::fs::write(&notes, "notes").unwrap();
    home.runs_there(PaletteAction::OpenExplorer);
    home.picks(ExplorerEvent::OpenFile(notes));
    home.says("It is open in a tab");
    assert_eq!(home.tabs(), 4);

    for pick in [
        ExplorerEvent::OpenFile(gone),
        ExplorerEvent::OpenTerminal(folder),
    ] {
        let tabs = home.tabs();
        home.back_home();
        act(&home.workspace, &mut home.cx, |ws, window, cx| {
            ws.open_explorer(window, cx)
        });
        home.picks(pick);
        assert_eq!(home.tabs(), tabs + 1);
        assert!(!at_home(&home.workspace, &mut home.cx));
    }
}

/// S1, S2: a machine is where the new session goes: its folder is asked for
/// as the message is sent.
#[gpui::test]
fn a_machine_is_where_the_new_session_goes(cx: &mut TestAppContext) {
    let (mut home, served, end) = Home::with_box(cx);
    let tabs = home.tabs();
    home.types("fix");
    home.runs_there(PaletteAction::SelectMachine(served.1.fingerprint.clone()));
    home.writes_on("fix", "New session on box, in a folder you choose");
    assert_eq!(home.tabs(), tabs);
    assert!(home.asked_all(&end, "open", 0).is_empty());
}

/// S1, S2: a session of a machine gets its tab behind, attached, and is the
/// one talked to. Picked again, it has that tab already.
#[gpui::test]
fn a_session_of_a_machine_opens_behind(cx: &mut TestAppContext) {
    let (mut home, served, end) = Home::with_box(cx);
    let tabs = home.tabs();
    home.types("fix");
    home.runs_there(far(&served.1.fingerprint, "other"));
    home.writes_on("fix", "other");
    assert_eq!(home.tabs(), tabs + 1);
    assert_eq!(home.asked_all(&end, "attach", 1)[0]["session"], "other");
    home.target("command-center-target-0");
    home.runs_there(far(&served.1.fingerprint, "other"));
    home.writes_on("fix", "other");
    assert_eq!(home.tabs(), tabs + 1);
    let asked = home.asked_all(&end, "request", 0);
    assert!(asked.iter().all(|it| !it.to_string().contains("fix")));
}

/// S1, S2: a new session on a machine asks for its folder there, over the
/// Command center, and once it started it has its tab behind and is the one
/// talked to.
#[gpui::test]
fn a_new_session_on_a_machine_opens_behind(cx: &mut TestAppContext) {
    let (mut home, served, end) = Home::with_box(cx);
    let tabs = home.tabs();
    home.types("fix");
    home.asks_there(&served.1.fingerprint);
    let open = home.asked_all(&end, "open", 1);
    assert_eq!(open[0]["cwd"], "/srv/app");
    home.says("Starting a session on box…");
    home.writes_on("fix", "New session in A");
    home.starts_new(&end, &open[0]);
    home.until("it has its tab", |home| home.tabs() == tabs + 1);
    home.writes_on("fix", "new");
    assert_eq!(home.asked_all(&end, "attach", 1)[0]["session"], "new");
    let asked = home.asked_all(&end, "request", 0);
    assert!(asked.iter().all(|it| !it.to_string().contains("fix")));
}

/// Who the user chose while it started stays chosen: what they write isn't for
/// the new one. It has its tab, and the screen goes to it.
#[gpui::test]
fn a_choice_made_meanwhile_stays(cx: &mut TestAppContext) {
    let (mut home, served, end) = Home::with_box(cx);
    let tabs = home.tabs();
    home.asks_there(&served.1.fingerprint);
    let open = home.asked_all(&end, "open", 1);
    home.target("command-center-target-0");
    home.types("fix");
    let to = home.talks_to();
    home.starts_new(&end, &open[0]);
    home.until("it has its tab", |home| home.tabs() == tabs + 1);
    home.writes_on("fix", &to);
    home.says("It is open in a tab");
    assert!(home.shows("command-center-sent-open"));
}

/// So does a subagent chosen meanwhile, of the session that was talked to.
#[gpui::test]
fn a_subagent_chosen_meanwhile_stays(cx: &mut TestAppContext) {
    let (mut home, served, end) = Home::with_box(cx);
    let tabs = home.tabs();
    home.subagents(ONE, &[("a", "Look around", "running")]);
    home.target("command-center-target-0");
    home.asks_there(&served.1.fingerprint);
    let open = home.asked_all(&end, "open", 1);
    home.click("command-center-agent-0-0");
    home.redraw();
    let to = home.talks_to();
    assert!(to.contains('↳'), "{to}");
    home.starts_new(&end, &open[0]);
    home.until("it has its tab", |home| home.tabs() == tabs + 1);
    assert_eq!(home.talks_to(), to);
    home.says("It is open in a tab");
}

/// S3: a session that started there with no place for its tab here is told as
/// such: another one would be a second one.
#[gpui::test]
fn a_session_that_started_there_without_a_tab_is_said(cx: &mut TestAppContext) {
    let (mut home, served, end) = Home::with_box(cx);
    home.types("fix");
    home.asks_there(&served.1.fingerprint);
    let open = home.asked_all(&end, "open", 1);
    act(&home.workspace, &mut home.cx, |ws, _, cx| {
        ws.spaces.clear();
        ws.current = 0;
        cx.notify();
    });
    home.starts_new(&end, &open[0]);
    home.comes_to_say(
        "The session did start on box, but it isn't open here. Open a workspace first",
    );
    home.writes_on("fix", "New session");
}

impl Home {
    fn panes(&self) -> usize {
        self.workspace.read_with(&self.cx, |ws, _| ws.panes.len())
    }

    /// Pick a new session on `machine`, in /srv/app.
    fn asks_there(&mut self, machine: &str) {
        self.runs_there(PaletteAction::NewRemoteSession(machine.into()));
        assert!(self.explorer() && at_home(&self.workspace, &mut self.cx));
        self.picks(ExplorerEvent::OpenAgent("/srv/app".into()));
    }

    /// The machine at `end` started the session "new" that `open` asked for.
    fn starts_new(&mut self, end: &pi_rpc::remote::Connection, open: &Value) {
        let there = ["other", "new"].map(|id| listed(id, Activity::Idle, Some("/srv/app")));
        end.send(&relay::sessions(&there)).unwrap();
        end.send(&relay::opened(open["id"].as_str().unwrap(), "new"))
            .unwrap();
    }
}

/// S3: a pick that is refused or fails leaves who is talked to, the text and
/// the tabs as they were, and the Command center says why.
#[gpui::test]
fn a_pick_that_fails_leaves_everything(cx: &mut TestAppContext) {
    let (mut home, served, end) = Home::with_box(cx);
    let machine = served.1.fingerprint.clone();
    let (spaces, tabs) = (home.spaces(), home.tabs());
    home.target("command-center-target-0");
    home.types("fix");
    let to = home.talks_to();
    let stays = |home: &mut Home, why: &str| {
        home.comes_to_say(why);
        home.writes_on("fix", &to);
        assert_eq!((home.spaces(), home.tabs()), (spaces.clone(), tabs));
    };

    // An agent that can't start in its folder.
    home.runs_there(PaletteAction::OpenExplorer);
    let gone = Path::new("/nowhere/at/all").to_owned();
    home.picks(ExplorerEvent::OpenAgent(gone));
    stays(&mut home, "A session couldn't start in that folder.");

    // One closed on its machine since it was listed.
    home.runs_there(far(&machine, "closed"));
    stays(&mut home, "This session closed.");

    // The machine refuses the folder.
    home.asks_there(&machine);
    let open = home.asked_all(&end, "open", 1);
    let no = json!({"type": "error", "id": open[0]["id"], "message": "/srv/app is not a folder"});
    end.send(&no).unwrap();
    let why = "The session couldn't start on box. /srv/app is not a folder";
    stays(&mut home, why);

    // Its connection ends before it says.
    home.asks_there(&machine);
    home.asked_all(&end, "open", 1);
    home.loses(&served);
    let why = "The connection to box ended before it said whether the session started.";
    stays(&mut home, why);

    // Out of reach, each of its rows.
    for row in [
        PaletteAction::SelectMachine(machine.clone()),
        far(&machine, "other"),
        PaletteAction::NewRemoteSession(machine.clone()),
    ] {
        home.click("command-center-target");
        home.redraw();
        home.click("command-center-target-0");
        home.redraw();
        home.quiet_about("isn't connected");
        home.runs_there(row);
        stays(&mut home, "box isn't connected right now.");
    }
}

/// S3: with no workspace for its tab, a session of a machine doesn't open.
#[gpui::test]
fn a_session_with_nowhere_to_go_is_refused(cx: &mut TestAppContext) {
    let (mut home, served, end) = Home::with_box(cx);
    act(&home.workspace, &mut home.cx, |ws, _, cx| {
        ws.spaces.clear();
        ws.current = 0;
        cx.notify();
    });
    home.types("fix");
    let machine = served.1.fingerprint.clone();
    for row in [
        far(&machine, "other"),
        PaletteAction::NewRemoteSession(machine.clone()),
    ] {
        home.runs_there(row);
        home.says("Open a workspace first: the session's tab goes in one.");
        home.writes_on("fix", "New session");
    }
    assert!(home.asked_all(&end, "attach", 0).is_empty());
}

/// S3, S4: Esc in the explorer leaves everything as it was. Then, and after a
/// pick or a refused one, the same panel and the explorer opened another way
/// over the Command center do what they always did.
#[gpui::test]
fn the_next_panel_is_not_affected(cx: &mut TestAppContext) {
    type Before = fn(&mut Home);
    let befores: [(&str, Before); 4] = [
        ("Esc in the panel", |home| {
            home.opens_panel();
            home.keys("escape");
        }),
        ("Esc in the explorer", |home| {
            home.runs_there(PaletteAction::OpenExplorer);
            assert!(home.explorer());
            home.keys("escape");
        }),
        ("a refused pick", |home| {
            home.runs_there(far("SHA256:gone", "gone"));
        }),
        (
            "the explorer opened by its shortcut over the panel",
            |home| {
                home.opens_panel();
                act(&home.workspace, &mut home.cx, |ws, window, cx| {
                    ws.open_explorer(window, cx)
                });
                home.keys("escape");
            },
        ),
    ];
    for (what, before) in befores {
        let mut home = Home::new(cx);
        home.target("command-center-target-0");
        home.types("fix");
        before(&mut home);
        home.redraw();
        home.writes_on("fix", "One");
        assert_eq!(home.tabs(), 3, "{what}");

        home.by_its_shortcut(PaletteAction::SwitchWorkspace(1));
        assert!(!at_home(&home.workspace, &mut home.cx), "{what}");
        assert_eq!(home.current(), 1, "{what}");
        home.back_home();
        act(&home.workspace, &mut home.cx, |ws, window, cx| {
            ws.open_explorer(window, cx)
        });
        let folder = home.folder("lab");
        home.picks(ExplorerEvent::OpenAgent(folder));
        assert!(!at_home(&home.workspace, &mut home.cx), "{what}");
        assert_eq!((home.current(), home.tabs()), (2, 4), "{what}");
    }
}

/// S4: from a tab, the panel goes to what is picked, as always, and the
/// Command center goes on talking to who it did.
#[gpui::test]
fn from_a_tab_the_panel_goes_there(cx: &mut TestAppContext) {
    let mut home = Home::new(cx);
    home.target("command-center-target-0");
    act(&home.workspace, &mut home.cx, |ws, window, cx| {
        ws.go_to_tab(11, window, cx)
    });
    home.by_its_shortcut(PaletteAction::SwitchWorkspace(1));
    assert!(!at_home(&home.workspace, &mut home.cx));
    assert_eq!(home.current(), 1);
    home.back_home();
    assert_eq!(home.talks_to(), "One");
}

impl Home {
    fn by_its_shortcut(&mut self, action: PaletteAction) {
        act(&self.workspace, &mut self.cx, |ws, window, cx| {
            ws.on_open_workspaces(&OpenWorkspaces, window, cx)
        });
        self.runs_row(action);
    }

    fn current(&self) -> usize {
        self.workspace.read_with(&self.cx, |ws, _| ws.current)
    }
}
