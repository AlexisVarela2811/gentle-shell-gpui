//! Choosing the agent of a new session, and keeping it: the menus, what the
//! server is asked, and `workspaces.json`. The server is the other end of a
//! loopback connection, so these run on every system.

use std::net::{Ipv4Addr, TcpListener, TcpStream};
use std::time::{Duration, Instant};

use gpui_kit::{Entity, TestAppContext, VisualTestContext};
use pi_rpc::remote::relay::Agent;
use pi_rpc::remote::{Connection, Stream, plain};
use serde_json::{Value, json};

use super::command_center::tests::{act, launched, nodes};
use super::render::tests::drawn_workspaces;
use super::{NewTab, PaneKind, SavedPane, Space, SplitAxis, Workspace};
use crate::features::remote::{self, SavedMachine};
use crate::features::session::InertTestBackend;

/// A window with one workspace whose agents never start, this computer's
/// server answering that it has `agents`, and what the server is sent.
fn served(
    agents: &[Agent],
    cx: &mut TestAppContext,
) -> (
    Entity<Workspace>,
    VisualTestContext,
    crate::TestDir,
    Connection,
) {
    let dir = crate::TestDir::new();
    let space = Space::new("A".into(), dir.0.clone());
    let (workspace, mut cx) = drawn_workspaces(cx, vec![space], 0, 1000., 1.);
    let server = serve(agents, &dir, &mut cx);
    (workspace, cx, dir, server)
}

/// This computer's server, which answers that it has `agents`; its end.
fn serve(agents: &[Agent], dir: &crate::TestDir, cx: &mut VisualTestContext) -> Connection {
    cx.executor().allow_parking();
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let app = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
    let (server, _) = listener.accept().unwrap();
    let plain = |socket, name: &str| Connection::plain(Stream::Tcp(socket), name.into()).unwrap();
    let mut hello = plain::hello();
    hello["agents"] = (!agents.is_empty()).into();
    cx.update(|_, cx| {
        cx.set_global(InertTestBackend(Default::default()));
        remote::load(None, Some(dir.0.join("remote")), false, cx);
        let this = SavedMachine::this_machine();
        let key = this.fingerprint.clone();
        remote::serve_machine(this, plain(app, "server"), &hello, Vec::new(), cx);
        if !agents.is_empty() {
            remote::set_other_agents(&key, agents, cx);
        }
    });
    plain(server, "app")
}

/// The agent of the shown tab.
fn shown(workspace: &Entity<Workspace>, cx: &mut VisualTestContext) -> Option<Agent> {
    workspace.read_with(cx, |ws, cx| {
        ws.active_session().expect("an agent tab").read(cx).agent()
    })
}

/// Open the + menu of the title bar and pick with `keys`.
fn pick(cx: &mut VisualTestContext, keys: &str) {
    let draw = |cx: &mut VisualTestContext| {
        cx.run_until_parked();
        cx.update(|window, cx| {
            let _ = window.draw(cx);
        });
    };
    draw(cx);
    let plus = cx
        .debug_bounds("title-new-tab")
        .expect("the + is drawn")
        .center();
    cx.simulate_click(plus, gpui_kit::Modifiers::none());
    draw(cx);
    cx.simulate_keystrokes(keys);
    draw(cx);
}

/// S7: the + menu offers each other agent this computer has, after Gentle
/// Shell; a new tab with the shortcut is still Gentle Shell's.
#[gpui::test]
fn the_new_tab_menu_offers_the_agents_there_are(cx: &mut TestAppContext) {
    let (workspace, mut cx, _dir, _server) = served(&Agent::ALL, cx);
    for (keys, agent) in [
        ("down enter", None),
        ("down down enter", Some(Agent::Claude)),
        ("down down down enter", Some(Agent::Antigravity)),
    ] {
        pick(&mut cx, keys);
        assert_eq!(shown(&workspace, &mut cx), agent, "{keys}");
    }
    let shown_tabs = workspace.read_with(&cx, |ws, cx| ws.sidebar_tabs(0, cx).len());
    assert_eq!(shown_tabs, 3);
    cx.update(|window, cx| {
        workspace.update(cx, |ws, cx| ws.on_new_tab(&NewTab, window, cx));
    });
    assert_eq!(shown(&workspace, &mut cx), None);
}

/// Without another agent, or with a server too old to say, the menu is the
/// one there was: its second row is the terminal.
#[gpui::test]
fn with_gentle_shell_alone_the_menu_does_not_change(cx: &mut TestAppContext) {
    let (workspace, mut cx, _dir, _server) = served(&[], cx);
    pick(&mut cx, "down enter");
    assert_eq!(shown(&workspace, &mut cx), None);
    let here = std::env::temp_dir();
    cx.update(|_, cx| assert!(remote::agents_here(&here, cx).is_empty()));
    let key = SavedMachine::this_machine().fingerprint;
    cx.update(|_, cx| {
        let refused = remote::open_session(&key, "/srv", Some(Agent::Claude), cx);
        assert!(refused.unwrap_err().contains("too old to run Claude"));
    });
}

/// S7: a split beside an agent runs the same agent; the restored tab and the
/// saved one keep it.
#[gpui::test]
fn the_agent_is_kept_in_splits_and_in_the_saved_tab(cx: &mut TestAppContext) {
    let (workspace, mut cx, dir, _server) = served(&Agent::ALL, cx);
    cx.update(|window, cx| {
        workspace.update(cx, |ws, cx| {
            ws.new_tab_running(Agent::Claude, window, cx);
            // The same beside it, as the split shortcuts do.
            ws.split(SplitAxis::Horizontal, None, false, window, cx);
        })
    });
    assert_eq!(shown(&workspace, &mut cx), Some(Agent::Claude));
    let agents = |ws: &Workspace, cx: &gpui_kit::App| {
        let panes = ws.tab().unwrap().leaves();
        panes
            .into_iter()
            .map(|pane| ws.saved_pane(pane, cx).unwrap().agent)
            .collect::<Vec<_>>()
    };
    workspace.read_with(&cx, |ws, cx| {
        assert_eq!(agents(ws, cx), [Some(Agent::Claude); 2]);
    });
    let saved = SavedPane {
        kind: PaneKind::Agent,
        cwd: dir.0.clone(),
        path: None,
        session: None,
        title: None,
        served: None,
        agent: Some(Agent::Antigravity),
    };
    cx.update(|window, cx| {
        workspace.update(cx, |ws, cx| {
            let pane = ws.restore_pane_in_space(0, &saved, window, cx).unwrap();
            ws.push_pane_tab(pane, window, cx);
        })
    });
    assert_eq!(shown(&workspace, &mut cx), Some(Agent::Antigravity));
}

/// S7: the server is asked for the agent, and for nothing new when it is
/// Gentle Shell.
#[gpui::test]
fn the_server_is_asked_for_the_agent_chosen(cx: &mut TestAppContext) {
    let (_workspace, mut cx, _dir, server) = served(&Agent::ALL, cx);
    let key = SavedMachine::this_machine().fingerprint;
    cx.update(|_, cx| {
        for agent in [None, Some(Agent::Claude), Some(Agent::Antigravity)] {
            remote::open_session(&key, "/srv/app", agent, cx).unwrap();
        }
    });
    let incoming = server.incoming();
    let deadline = Instant::now() + Duration::from_secs(10);
    let mut asked: Vec<Value> = Vec::new();
    while asked.len() < 3 {
        assert!(Instant::now() < deadline, "only {asked:?} came");
        match incoming.try_recv() {
            Ok(message) if message["type"] == "open" => asked.push(message),
            Ok(_) => {}
            Err(_) => std::thread::sleep(Duration::from_millis(5)),
        }
    }
    let agents: Vec<_> = asked.iter().map(|open| open.get("agent")).collect();
    let (claude, antigravity) = (json!("claude"), json!("antigravity"));
    assert_eq!(agents, [None, Some(&claude), Some(&antigravity)]);
}

/// S7: a message to a new session from the Command center can go to another
/// agent, and its card there says which one it is.
#[gpui::test]
fn the_command_center_starts_a_session_on_another_agent(cx: &mut TestAppContext) {
    let (workspace, mut cx, _started) = launched(cx);
    let dir = crate::TestDir::new();
    let _server = serve(&[Agent::Claude], &dir, &mut cx);
    act(&workspace, &mut cx, |ws, window, cx| {
        ws.show_command_center(window, cx)
    });
    let click = |cx: &mut VisualTestContext, selector: &'static str| {
        let at = cx.debug_bounds(selector).expect(selector).center();
        cx.simulate_click(at, gpui_kit::Modifiers::none());
        act(&workspace, cx, |_, _, _| ());
    };
    click(&mut cx, "command-center-target");
    assert!(cx.debug_bounds("command-center-target-new").is_some());
    click(&mut cx, "command-center-target-new-claude");
    cx.simulate_input("fix the build");
    cx.simulate_keystrokes("enter");
    act(&workspace, &mut cx, |_, _, _| ());
    workspace.read_with(&cx, |ws, cx| {
        let tab = ws.spaces[ws.current].tabs.last().unwrap();
        let pane = &ws.panes[&tab.leaves()[0]];
        let agent = pane.session.as_ref().unwrap().read(cx).agent();
        assert_eq!(agent, Some(Agent::Claude));
    });
    let said = format!("{:?}", nodes("command-center", &mut cx));
    assert!(said.contains(" · Claude"), "{said}");
}
