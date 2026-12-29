//! One kind of agent tab, whoever runs it: the + menu, what the server is
//! asked, and the agent a saved conversation keeps. The server is the other end of a
//! loopback connection, so these run on every system.

use std::net::{Ipv4Addr, TcpListener, TcpStream};
use std::time::{Duration, Instant};

use gpui_kit::{Entity, TestAppContext, VisualTestContext};
use pi_rpc::remote::relay::Agent;
use pi_rpc::remote::{Connection, Stream, plain};
use serde_json::Value;

use super::render::tests::drawn_workspaces;
use super::{PaneKind, SavedPane, Space, SplitAxis, Workspace};
use crate::features::remote::{self, SavedMachine};
use crate::features::session::InertTestBackend;

/// A window with one workspace whose agents never start, this computer's
/// server, and what it is sent.
fn served(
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
    let server = serve(&dir, &mut cx);
    (workspace, cx, dir, server)
}

/// This computer's server, which runs other agents too; its end.
fn serve(dir: &crate::TestDir, cx: &mut VisualTestContext) -> Connection {
    cx.executor().allow_parking();
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let app = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
    let (server, _) = listener.accept().unwrap();
    let plain = |socket, name: &str| Connection::plain(Stream::Tcp(socket), name.into()).unwrap();
    let mut hello = plain::hello();
    hello["agents"] = true.into();
    cx.update(|_, cx| {
        cx.set_global(InertTestBackend(Default::default()));
        remote::load(None, Some(dir.0.join("remote")), false, cx);
        let this = SavedMachine::this_machine();
        remote::serve_machine(this, plain(app, "server"), &hello, Vec::new(), cx);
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

/// S13: there is one kind of agent tab, whatever this computer has: the +
/// menu has it once, and the terminal after it.
#[gpui::test]
fn the_new_tab_menu_has_one_agent_tab(cx: &mut TestAppContext) {
    let (workspace, mut cx, _dir, _server) = served(cx);
    pick(&mut cx, "down enter");
    assert_eq!(shown(&workspace, &mut cx), None);
    pick(&mut cx, "down down enter");
    let kind = workspace.read_with(&cx, |ws, _| ws.panes[&ws.focused_pane().unwrap()].item.kind);
    assert_eq!(kind, PaneKind::Terminal);
}

/// S13: the conversation of a saved tab goes on in what ran it. A new tab, or
/// one beside it, is no agent's: its server chooses.
#[gpui::test]
fn only_a_conversation_keeps_its_agent(cx: &mut TestAppContext) {
    let (workspace, mut cx, dir, _server) = served(cx);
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
            assert_eq!(ws.saved_pane(pane, cx).unwrap().agent, saved.agent);
            ws.push_pane_tab(pane, window, cx);
        })
    });
    assert_eq!(shown(&workspace, &mut cx), Some(Agent::Antigravity));
    cx.update(|window, cx| {
        workspace.update(cx, |ws, cx| {
            ws.split(SplitAxis::Horizontal, None, false, window, cx);
        })
    });
    assert_eq!(shown(&workspace, &mut cx), None);
}

/// S13: the server is never told which agent to run, neither for a new
/// session nor for a conversation it goes on with: it knows.
#[gpui::test]
fn the_server_chooses_the_agent(cx: &mut TestAppContext) {
    let (_workspace, mut cx, _dir, server) = served(cx);
    let key = SavedMachine::this_machine().fingerprint;
    cx.update(|_, cx| {
        remote::open_session(&key, "/srv/app", cx).unwrap();
        let old = Some("/srv/claude.jsonl");
        remote::start_here(None, false, "/srv/app", &Default::default(), old, cx).unwrap();
    });
    let incoming = server.incoming();
    let deadline = Instant::now() + Duration::from_secs(10);
    let mut asked: Vec<Value> = Vec::new();
    while asked.len() < 2 {
        assert!(Instant::now() < deadline, "only {asked:?} came");
        match incoming.try_recv() {
            Ok(message) if message["type"] == "open" => asked.push(message),
            Ok(_) => {}
            Err(_) => std::thread::sleep(Duration::from_millis(5)),
        }
    }
    assert!(asked.iter().all(|open| open.get("agent").is_none()));
    assert_eq!(asked[1]["resume"], "/srv/claude.jsonl");
}
