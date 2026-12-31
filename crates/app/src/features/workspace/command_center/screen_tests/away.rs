//! S1, S6: a machine that drops out of reach keeps what was known of its
//! sessions, and nobody can answer them or write to them until it is back.

use gentle_core::remote_machines::{SshAddress, THIS_MACHINE};
use pi_rpc::remote::relay::{self, Activity, SessionInfo};
use pi_rpc::remote::{Connection, Stream, plain};

use super::super::super::all_sessions::tests::{Served, listed, opened, serve};
use super::traffic::FAR;
use super::*;
use crate::features::remote::{self, MachineState, SavedMachine, SessionRef};

impl Home {
    /// The machine of `served` drops out of reach.
    pub(super) fn loses(&mut self, served: &Served) {
        let machine = served.1.fingerprint.as_str();
        let why = MachineState::Unreachable("no route".into());
        self.cx.update(|_, cx| {
            remote::reconnect(machine, None, &plain::hello(), cx);
            remote::set_machine_state(machine, why, cx);
        });
        self.redraw();
    }

    /// How many sessions the sidebar's entry says need the user.
    fn counts(&mut self) -> String {
        super::super::tests::entry(&mut self.cx).0
    }
}

/// Its sessions stay in its box, which says that it is out of reach. None of
/// them needs the user, and none takes a message. Back, what it lists takes
/// their place, and once it is removed they go.
#[gpui::test]
fn a_machine_out_of_reach_keeps_its_sessions(cx: &mut TestAppContext) {
    let mut home = Home::pair(cx);
    let there = vec![
        listed("asks", Activity::Waiting, Some("/srv/app")),
        listed("works", Activity::Working, Some("/srv/app")),
    ];
    let served = serve(Vec::new(), there, &mut home.cx);
    home.redraw();
    home.says("5 sessions · 2 machines");
    assert_eq!(home.counts(), "Command center · 1 session needs you");

    home.loses(&served);
    home.says("5 sessions · 2 machines");
    let boxes = home.labels("command-center-machine");
    assert!(
        boxes
            .iter()
            .any(|label| label.ends_with("2 sessions, Not reachable")),
        "{boxes:?}"
    );
    assert_eq!(home.counts(), "Command center");
    home.says("No open session needs you");
    home.says("3 idle · 2 not reachable");
    home.quiet_about("not opened yet");
    home.quiet_about("aren't open");
    home.says("asks, not reachable, ");
    home.click("command-center-card-3");
    home.types("for far away");
    home.keys("enter");
    home.redraw();
    home.says("Its machine is out of reach. Your message is still here.");
    assert_eq!(home.message(), "for far away");
    home.quiet_about("This session closed");

    let machine = served.1.fingerprint.as_str();
    let (app, server) = std::os::unix::net::UnixStream::pair().unwrap();
    let app = Connection::plain(Stream::Unix(app), "server".into()).unwrap();
    let server = Connection::plain(Stream::Unix(server), "app".into()).unwrap();
    home.cx
        .update(|_, cx| remote::reconnect(machine, Some(app), &plain::hello(), cx));
    let now = [listed("asks", Activity::Idle, Some("/srv/app"))];
    server.send(&relay::sessions(&now)).unwrap();
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    while !home.heard().contains("4 sessions · 2 machines") {
        assert!(std::time::Instant::now() < deadline, "{}", home.heard());
        std::thread::sleep(Duration::from_millis(5));
        home.redraw();
    }
    home.quiet_about("ot reachable");

    home.loses(&served);
    home.says("4 sessions · 2 machines");
    home.cx.update(|_, cx| remote::remove_machine(machine, cx));
    home.redraw();
    home.says("3 sessions");
    home.quiet_about("machines\"");
}

/// The question of a session open here stays to be read: it says that its
/// machine is out of reach, nothing answers it, and what was written stays.
#[gpui::test]
fn a_question_out_of_reach_takes_no_answer(cx: &mut TestAppContext) {
    let mut home = Home::pair(cx);
    let there = vec![listed("far", Activity::Idle, Some("/srv/app"))];
    let served = serve(Vec::new(), there, &mut home.cx);
    let key = super::super::super::SessionKey::Detached {
        machine: served.1.fingerprint.clone(),
        session: "far".into(),
    };
    let far = opened(&key, &home.workspace, &mut home.cx);
    home.agents.push(far);
    for (id, method, option) in [
        ("yes", confirm(), "command-center-yes"),
        (
            "pick",
            select(&["Here", "Type something."]),
            "command-center-option-0",
        ),
    ] {
        home.attached_to(FAR, "s4", json!([]));
        home.ask(FAR, id, method);
        home.redraw();
        assert_eq!(home.counts(), "Command center · 1 session needs you");
        home.click("command-center-row-1");
        home.click("command-center-message");
        home.types("on the moon");
        home.feed(FAR, [event(json!({"type": pi_rpc::remote::RECONNECTING}))]);
        home.loses(&served);

        assert_eq!(home.counts(), "Command center", "{id}");
        let doing = home.workspace.read_with(&home.cx, |ws, cx| {
            let of = |space| ws.space_activity(space, cx).needs_you;
            ws.spaces.iter().map(of).sum::<usize>()
        });
        assert_eq!(doing, 0, "{id}: its tab says the same");
        home.says("Its machine is out of reach.\"");
        home.says("far, not reachable, ");
        // Pressed, it isn't even refused.
        home.click(option);
        home.redraw();
        home.quiet_about("couldn't take");
        home.quiet_about("Your message is still here");
        home.click("command-center-send");
        home.redraw();
        home.says("Its machine is out of reach. Your message is still here.");
        assert_eq!(home.message(), "on the moon");
        // The same question once it is back.
        let machine = served.1.fingerprint.as_str();
        home.cx
            .update(|_, cx| remote::set_machine_state(machine, MachineState::Connected, cx));
        home.keys(SELECT_ALL);
        home.keys("backspace");
        home.keys("escape");
    }
}

/// The sessions this computer's server has in these tests.
fn ours() -> Vec<SessionInfo> {
    vec![
        listed("asks", Activity::Waiting, Some("/srv/app")),
        listed("works", Activity::Working, Some("/srv/app")),
    ]
}

impl Home {
    /// The server of `machine` answers, in its run `instance`, and lists
    /// `sessions`: its end of the connection.
    pub(super) fn answers(
        &mut self,
        machine: &str,
        instance: Option<&str>,
        sessions: &[SessionInfo],
    ) -> Connection {
        let mut hello = plain::hello();
        hello["instance"] = json!(instance);
        self.answers_as(machine, hello, sessions)
    }

    /// The same, its `hello` saying what else it does.
    pub(super) fn answers_as(
        &mut self,
        machine: &str,
        mut hello: Value,
        sessions: &[SessionInfo],
    ) -> Connection {
        let (app, server) = std::os::unix::net::UnixStream::pair().unwrap();
        let app = Connection::plain(Stream::Unix(app), "server".into()).unwrap();
        let server = Connection::plain(Stream::Unix(server), "app".into()).unwrap();
        hello["answerListed"] = json!(true);
        self.cx
            .update(|_, cx| remote::reconnect(machine, Some(app), &hello, cx));
        server.send(&relay::sessions(sessions)).unwrap();
        let deadline = Instant::now() + Duration::from_secs(10);
        while !self.cx.update(|_, cx| {
            let mut machines = remote::get(cx).unwrap().machines().iter();
            let found = machines.find(|m| m.saved.fingerprint == machine).unwrap();
            found.sessions_known()
        }) {
            assert!(Instant::now() < deadline, "{machine} never listed");
            std::thread::sleep(Duration::from_millis(5));
            self.cx.run_until_parked();
        }
        self.redraw();
        server
    }

    /// The connection to `machine` ends.
    pub(super) fn drops(&mut self, machine: &str) {
        self.cx.update(|_, cx| {
            remote::reconnect(machine, None, &plain::hello(), cx);
            remote::set_machine_state(machine, MachineState::Connecting, cx);
        });
        self.redraw();
    }

    /// This computer's two sessions, once each, in its own box, and the tabs'.
    #[track_caller]
    fn one_box(&mut self) {
        self.says("\"5 sessions\"");
        assert_eq!(self.labels("command-center-machine").len(), 1);
        assert_eq!(self.counts(), "Command center · 1 session needs you");
    }
}

/// This computer, also saved as a machine by its tailnet address, is one box
/// with each session once, whichever connects first, and stays so while its
/// server is started again.
#[gpui::test]
fn this_computer_saved_as_a_machine_too_is_one_box(cx: &mut TestAppContext) {
    for here_first in [true, false] {
        let mut home = Home::pair(cx);
        let served = serve(ours(), ours(), &mut home.cx);
        let mac = served.1.fingerprint.as_str();
        let mut order = [THIS_MACHINE, mac];
        if !here_first {
            order.reverse();
        }
        let mut ends: Vec<_> = order
            .iter()
            .map(|machine| home.answers(machine, Some("run-1"), &ours()))
            .collect();
        home.one_box();

        // Its server starts again, in another run.
        home.drops(mac);
        home.one_box();
        ends.push(home.answers(mac, Some("run-1"), &ours()));
        home.drops(THIS_MACHINE);
        home.one_box();
        home.drops(mac);
        for machine in order {
            ends.push(home.answers(machine, Some("run-2"), &ours()));
            home.one_box();
        }
        // The end of the connection by its other address is seen late.
        ends.push(home.answers(THIS_MACHINE, Some("run-3"), &ours()));
        home.one_box();
        ends.push(home.answers(mac, Some("run-3"), &ours()));
        home.one_box();

        // Another server answers there now.
        ends.push(home.answers(mac, Some("another"), &ours()));
        home.says("7 sessions · 2 machines");
    }
}

/// This computer, saved as a machine too, leaves the sidebar's Machines, the
/// palette, the workspace menu and the Command center's boxes as soon as its
/// other address connects, drawn already or not (#1503). Another machine, and
/// one whose server is too old to say which it is, stay.
#[gpui::test]
fn this_computer_leaves_the_lists_of_other_machines(cx: &mut TestAppContext) {
    use crate::features::workspace::Category;

    let mut home = Home::pair(cx);
    let served = serve(ours(), ours(), &mut home.cx);
    let mac = served.1.fingerprint.as_str();
    let studio = SavedMachine::over_ssh(&SshAddress::parse("ssh://me@studio").unwrap());
    let key = studio.fingerprint.clone();
    let (app, _server) = std::os::unix::net::UnixStream::pair().unwrap();
    let app = Connection::plain(Stream::Unix(app), "server".into()).unwrap();
    home.cx
        .update(|_, cx| remote::serve_machine(studio, app, &plain::hello(), Vec::new(), cx));
    // How many times a screen reader finds each of the two machines' names:
    // on the sidebar alone, with the workspace menu, and with the palette.
    let named = |home: &mut Home| {
        let count = |home: &mut Home| {
            let heard = home.heard();
            ["\"box\"", "\"studio\""].map(|name| heard.matches(name).count())
        };
        let sidebar = count(home);
        act(&home.workspace, &mut home.cx, |ws, window, cx| {
            ws.open_workspace_selector(gpui_kit::point(px(300.), px(60.)), window, cx)
        });
        let menu = count(home);
        home.keys("escape");
        act(&home.workspace, &mut home.cx, |ws, window, cx| {
            ws.open_palette(Category::Workspaces, window, cx)
        });
        let palette = count(home);
        act(&home.workspace, &mut home.cx, |ws, window, cx| {
            ws.close_overlay(window, cx)
        });
        [sidebar, menu, palette]
    };
    let both = |named: [[usize; 2]; 3]| {
        let [[side, _], [menu, _], [palette, _]] = named;
        assert!(side > 0 && menu > side && palette > side, "{named:?}");
        for [this, other] in named {
            assert_eq!(this, other, "{named:?}");
        }
    };
    let _studio = home.answers(&key, Some("its own"), &[]);
    let _here = home.answers(THIS_MACHINE, Some("run"), &ours());
    both(named(&mut home));
    home.says("7 sessions · 2 machines");

    let _old = home.answers(mac, None, &ours());
    both(named(&mut home));

    let _mac = home.answers(mac, Some("run"), &ours());
    let now = named(&mut home);
    assert_eq!(now.map(|[this, _]| this), [0, 0, 0]);
    let [sidebar, menu, palette] = now.map(|[_, studio]| studio);
    assert!(
        sidebar > 0 && menu > sidebar && palette > sidebar,
        "{now:?}"
    );
    home.says("\"5 sessions\"");
}

/// A tab that follows a session of this computer by its other address lists
/// under its workspace once that is known, once, and nothing stays selected
/// that no list shows.
#[gpui::test]
fn a_tab_by_the_other_address_lists_under_its_workspace(cx: &mut TestAppContext) {
    let mut home = Home::pair(cx);
    act(&home.workspace, &mut home.cx, |ws, _, cx| {
        let following = Workspace::follow_machines(cx);
        ws._lifecycle.push(following);
    });
    let far = || [listed("far", Activity::Idle, Some("/srv/app"))];
    let served = serve(far().into(), far().into(), &mut home.cx);
    let mac = served.1.fingerprint.as_str();
    act(&home.workspace, &mut home.cx, |ws, window, cx| {
        let at = SessionRef {
            machine: mac.into(),
            machine_name: "box".into(),
            session: "far".into(),
            title: "far".into(),
        };
        ws.on_open_remote_session(&remote::OpenSession(at), window, cx);
    });
    let shown = |home: &Home| {
        home.workspace.read_with(&home.cx, |ws, cx| {
            let rows = ws.palette_tabs(cx).into_iter();
            let rows = rows.filter(|row| row.title.starts_with("far"));
            let rows: Vec<_> = rows.map(|row| row.detached.is_some()).collect();
            let count: usize = ws.sidebar_spaces(cx).iter().map(|space| space.tabs).sum();
            (rows, count, ws.selected_machine.clone())
        })
    };
    let _here = home.answers(THIS_MACHINE, Some("run"), &far());
    assert_eq!(shown(&home), (vec![true], 3, Some(mac.to_owned())));

    let _mac = home.answers(mac, Some("run"), &far());
    assert_eq!(shown(&home), (vec![false], 4, None));
}

/// What this computer's sidebar says it can open again, by its row's id.
fn left(home: &mut Home, kind: &str) -> Vec<String> {
    let mut rows: Vec<_> = nodes(kind, &mut home.cx)
        .iter()
        .map(|node| node["aria"]["label"].as_str().unwrap().to_owned())
        .collect();
    rows.sort();
    rows
}

/// With this computer's own connection cut, a session started since lists as
/// this computer's by its other address, in the sidebar and the palette, and
/// opens through it under the workspace that holds its folder (#1503).
#[gpui::test]
fn a_session_only_the_other_address_lists_is_not_lost(cx: &mut TestAppContext) {
    let mut home = Home::pair(cx);
    let inside = std::env::temp_dir().to_string_lossy().into_owned();
    let old = || listed("old", Activity::Idle, Some(&inside));
    let new = || listed("new", Activity::Idle, Some(&inside));
    let served = serve(vec![old()], vec![old()], &mut home.cx);
    let mac = served.1.fingerprint.as_str();
    let _both = [THIS_MACHINE, mac].map(|machine| home.answers(machine, Some("run"), &[old()]));
    home.drops(THIS_MACHINE);
    let _mac = home.answers(mac, Some("run"), &[old(), new()]);

    let rows = |home: &Home| {
        home.workspace.read_with(&home.cx, |ws, cx| {
            let rows = ws.palette_tabs(cx).into_iter();
            let rows = rows.filter(|row| row.title.starts_with("new"));
            rows.map(|row| (row.workspace, row.detached.map(|at| at.machine)))
                .collect::<Vec<_>>()
        })
    };
    let listed = rows(&home);
    assert_eq!(listed.len(), 1);
    let (space, machine) = listed.into_iter().next().unwrap();
    assert_eq!(machine.as_deref(), Some(mac));
    assert_eq!(
        left(&mut home, "\"sidebar-remote-session-here-"),
        ["new", "old"]
    );

    // Its row, with another workspace shown.
    act(&home.workspace, &mut home.cx, |ws, window, cx| {
        let other = ws.spaces.iter().position(|other| other.name != space);
        ws.switch_workspace(other.unwrap(), window, cx);
    });
    home.click("sidebar-remote-session-here-new");
    home.redraw();
    assert_eq!(rows(&home), [(space, None)]);
    let _here = home.answers(THIS_MACHINE, Some("run"), &[old(), new()]);
    assert_eq!(rows(&home).len(), 1);
    assert_eq!(left(&mut home, "\"sidebar-remote-session-here-"), ["old"]);
}

/// A tab stands in for its session's row only while its own address is
/// connected: cut, what the other one lists shows beside it, until it is back
/// or neither lists it now (#1503).
#[gpui::test]
fn a_tab_whose_address_is_cut_hides_no_row(cx: &mut TestAppContext) {
    let far = || [listed("far", Activity::Idle, Some("/srv/app"))];
    for by_alias in [true, false] {
        let mut home = Home::pair(cx);
        let served = serve(far().into(), far().into(), &mut home.cx);
        let mac = served.1.fingerprint.as_str();
        let _both = [THIS_MACHINE, mac].map(|machine| home.answers(machine, Some("run"), &far()));
        if by_alias {
            act(&home.workspace, &mut home.cx, |ws, window, cx| {
                let at = SessionRef {
                    machine: mac.into(),
                    machine_name: "box".into(),
                    session: "far".into(),
                    title: "far".into(),
                };
                ws.on_open_remote_session(&remote::OpenSession(at), window, cx);
            });
        } else {
            let tab = home.agents[ONE].clone();
            home.cx
                .update(|_, cx| tab.update(cx, |tab, _| tab.follow_served(Some("far".into()))));
        }
        let (own, other) = match by_alias {
            true => (mac, THIS_MACHINE),
            false => (THIS_MACHINE, mac),
        };
        let detached = |home: &Home| {
            home.workspace.read_with(&home.cx, |ws, cx| {
                let rows = ws.palette_tabs(cx).into_iter();
                rows.filter_map(|row| Some(row.detached?.machine))
                    .collect::<Vec<_>>()
            })
        };
        let row = "\"sidebar-remote-session-here-";
        assert!(detached(&home).is_empty(), "the tab is it");
        home.drops(own);
        assert_eq!(detached(&home), [other], "by alias: {by_alias}");
        assert_eq!(left(&mut home, row), ["far"]);
        home.drops(other);
        assert!(detached(&home).is_empty(), "neither is reached");
        let _back = home.answers(own, Some("run"), &far());
        assert!(detached(&home).is_empty(), "the tab is it again");
        assert!(left(&mut home, row).is_empty());
    }
}

/// A terminal left running by this computer's other address, which no list of
/// machines shows any more, stays in the sidebar to be opened or ended: by
/// its folder, and only while no tab shows it (#1503).
#[gpui::test]
fn a_terminal_left_by_the_other_address_is_not_lost(cx: &mut TestAppContext) {
    let mut home = Home::pair(cx);
    let served = serve(Vec::new(), Vec::new(), &mut home.cx);
    let mac = served.1.fingerprint.as_str();
    let _both = [THIS_MACHINE, mac].map(|machine| home.answers(machine, Some("run"), &[]));
    let inside = std::env::temp_dir().to_string_lossy().into_owned();
    let shell = |id: &str, cwd: &str| remote::TerminalInfo {
        terminal: id.into(),
        cwd: cwd.into(),
    };
    let shells = vec![shell("in", &inside), shell("out", "/srv/box")];
    home.cx
        .update(|_, cx| remote::set_terminal_list(mac, shells, cx));
    home.redraw();
    let (inside, outside) = (format!("{inside} · in"), "/srv/box · out".to_owned());
    let row = format!("\"detached-relay-terminal-{mac}-");
    let mut both = [outside.clone(), inside];
    both.sort();
    assert_eq!(left(&mut home, &row), both);

    let (app, _shell) = std::os::unix::net::UnixStream::pair().unwrap();
    let app = Connection::plain(Stream::Unix(app), "server".into()).unwrap();
    act(&home.workspace, &mut home.cx, |ws, window, cx| {
        let relay = remote::RelayTerminal::for_test(app, "in");
        ws.show_relay_terminal(mac.into(), "in".into(), relay, None, window, cx);
    });
    assert_eq!(left(&mut home, &row), [outside]);
}

/// The palette and the workspace menu, open since before this computer was
/// known by its other address, still offer it: chosen then, nothing is
/// selected that no list shows (#1503).
#[gpui::test]
fn a_list_open_since_before_does_not_select_this_computer(cx: &mut TestAppContext) {
    use crate::features::workspace::Category;

    for menu in [false, true] {
        for known in [false, true] {
            let mut home = Home::pair(cx);
            let served = serve(Vec::new(), Vec::new(), &mut home.cx);
            let mac = served.1.fingerprint.as_str();
            let _here = home.answers(THIS_MACHINE, Some("run"), &[]);
            act(&home.workspace, &mut home.cx, |ws, window, cx| {
                if menu {
                    ws.open_workspace_selector(gpui_kit::point(px(300.), px(60.)), window, cx)
                } else {
                    ws.open_palette(Category::Workspaces, window, cx)
                }
            });
            if !menu {
                home.types("box");
            }
            let run = if known { "run" } else { "another" };
            let _mac = home.answers(mac, Some(run), &[]);
            // In the menu, past both workspaces, the search and the bots; in
            // the palette, past "Create" and "Open folder…".
            home.keys(match menu {
                true => "down down down down down enter",
                false => "down down enter",
            });
            let selected = home
                .workspace
                .read_with(&home.cx, |ws, _| ws.selected_machine.clone());
            let expected = (!known).then(|| mac.to_owned());
            assert_eq!(selected, expected, "menu: {menu}, known: {known}");
        }
    }
}

/// A machine whose server is another one shows apart, also when it is called
/// the same or its server is too old to say.
#[gpui::test]
fn another_machine_shows_apart(cx: &mut TestAppContext) {
    let mut home = Home::pair(cx);
    let served = serve(ours(), ours(), &mut home.cx);
    let mac = served.1.fingerprint.as_str();
    let _old = [THIS_MACHINE, mac].map(|machine| home.answers(machine, None, &ours()));
    home.says("7 sessions · 2 machines");

    let _same = [THIS_MACHINE, mac].map(|machine| home.answers(machine, Some("run"), &ours()));
    home.one_box();
    let mut other = SavedMachine::over_ssh(&SshAddress::parse("ssh://me@other").unwrap());
    other.name = served.1.name.clone();
    let key = other.fingerprint.clone();
    let (app, _server) = std::os::unix::net::UnixStream::pair().unwrap();
    let app = Connection::plain(Stream::Unix(app), "server".into()).unwrap();
    home.cx
        .update(|_, cx| remote::serve_machine(other, app, &plain::hello(), Vec::new(), cx));
    let _other = home.answers(&key, Some("its own"), &ours());
    home.says("7 sessions · 2 machines");
    assert_eq!(home.counts(), "Command center · 2 sessions need you");
}

/// A session of this computer open in a tab by its other address is one, in
/// this computer's box, and is answered there; with a tab of its own too.
#[gpui::test]
fn a_tab_by_the_other_address_is_this_computers_session(cx: &mut TestAppContext) {
    let mut home = Home::pair(cx);
    let far = || [listed("far", Activity::Waiting, Some("/srv/app"))];
    let served = serve(far().into(), far().into(), &mut home.cx);
    let mac = served.1.fingerprint.as_str();
    let at = |machine: &str| SessionRef {
        machine: machine.into(),
        machine_name: "box".into(),
        session: "far".into(),
        title: "far".into(),
    };
    let open = |home: &mut Home, machine: &str| {
        act(&home.workspace, &mut home.cx, |ws, window, cx| {
            ws.on_open_remote_session(&remote::OpenSession(at(machine)), window, cx);
            let opened = ws.active_session().unwrap();
            ws.show_command_center(window, cx);
            opened
        })
    };
    let tab = open(&mut home, mac);
    home.agents.push(tab);
    home.back(FAR);
    home.attached_to(FAR, "s4", json!([]));
    home.ask(FAR, "yes", confirm());
    let _ends = [mac, THIS_MACHINE].map(|machine| home.answers(machine, Some("run"), &far()));
    home.says("\"4 sessions\"");
    assert_eq!(home.labels("command-center-machine").len(), 1);
    assert_eq!(home.counts(), "Command center · 1 session needs you");

    let tabs = home.tabs();
    open(&mut home, THIS_MACHINE);
    assert_eq!(home.tabs(), tabs + 1, "a tab of its own");
    home.redraw();
    home.says("\"4 sessions\"");
    assert_eq!(home.counts(), "Command center · 1 session needs you");
    home.click("command-center-row-1");
    home.click("command-center-yes");
    home.click("command-center-send");
    assert_eq!(home.sent(FAR, 1), [json!(["yes", true])]);
}

/// Its tab by the other address, once that is cut, doesn't hide what this
/// computer's own server still lists; back, the tab is the session again.
#[gpui::test]
fn a_tab_whose_address_is_cut_gives_way(cx: &mut TestAppContext) {
    let mut home = Home::pair(cx);
    let far = || [listed("far", Activity::Waiting, Some("/srv/app"))];
    let served = serve(far().into(), far().into(), &mut home.cx);
    let mac = served.1.fingerprint.as_str();
    let key = super::super::super::SessionKey::Detached {
        machine: mac.into(),
        session: "far".into(),
    };
    let tab = opened(&key, &home.workspace, &mut home.cx);
    home.agents.push(tab);
    home.attached_to(FAR, "s4", json!([]));
    home.ask(FAR, "yes", confirm());
    let _ends = [mac, THIS_MACHINE].map(|machine| home.answers(machine, Some("run"), &far()));
    assert_eq!(home.counts(), "Command center · 1 session needs you");
    home.click("command-center-row-1");
    home.click("command-center-message");
    home.types("go on");

    home.feed(FAR, [event(json!({"type": pi_rpc::remote::RECONNECTING}))]);
    home.drops(mac);
    home.says("\"4 sessions\"");
    assert_eq!(home.counts(), "Command center · 1 session needs you");
    home.quiet_about("not reachable");
    assert_eq!(home.message(), "go on");
    home.quiet_about("This session closed");
    home.quiet_about("out of reach");

    let _end = home.answers(mac, Some("run"), &far());
    home.attached_to(FAR, "s4", json!([]));
    home.redraw();
    home.says("\"4 sessions\"");
    assert_eq!(home.message(), "go on");
    home.quiet_about("This session closed");
}

/// So does the tab this computer's own server runs, once that connection is
/// cut and the other address lists its session.
#[gpui::test]
fn a_tab_of_this_computers_server_gives_way_too(cx: &mut TestAppContext) {
    let mut home = Home::pair(cx);
    let far = || [listed("far", Activity::Waiting, Some("/srv/app"))];
    let served = serve(far().into(), far().into(), &mut home.cx);
    let mac = served.1.fingerprint.as_str();
    let tab = home.agents[ONE].clone();
    home.cx
        .update(|_, cx| tab.update(cx, |tab, _| tab.follow_served(Some("far".into()))));
    home.ask(ONE, "yes", confirm());
    let _ends = [THIS_MACHINE, mac].map(|machine| home.answers(machine, Some("run"), &far()));
    home.says("\"3 sessions\"");
    assert_eq!(home.counts(), "Command center · 1 session needs you");
    home.click("command-center-row-1");
    home.click("command-center-message");
    home.types("go on");

    home.feed(ONE, [event(json!({"type": pi_rpc::remote::RECONNECTING}))]);
    home.redraw();
    assert_eq!(
        home.counts(),
        "Command center",
        "its own server lists it still: it attaches again"
    );
    home.drops(THIS_MACHINE);
    home.says("\"3 sessions\"");
    assert_eq!(home.counts(), "Command center · 1 session needs you");
    assert_eq!(home.message(), "go on");
    home.quiet_about("This session closed");
    home.quiet_about("out of reach");

    let _end = home.answers(THIS_MACHINE, Some("run"), &far());
    home.attached(ONE, "s1", "One", false);
    home.redraw();
    home.says("\"3 sessions\"");
    assert_eq!(
        (home.message(), home.talks_to()),
        ("go on".into(), "One".into())
    );
    home.quiet_about("This session closed");
}

/// The notice of a question answered elsewhere while its session was out of
/// reach goes once it is back; of one still asked, it stays.
#[gpui::test]
fn a_question_answered_while_away_leaves_no_notice(cx: &mut TestAppContext) {
    for still in [false, true] {
        let mut home = Home::pair(cx);
        home.at_tab(12);
        home.ask(ONE, "yes", confirm());
        let failed: UiRequest = serde_json::from_value(json!({"id": "n", "method": "notify",
            "message": "Push?", "notifyType": "error"}))
        .unwrap();
        home.feed(ONE, [Incoming::Ui(failed)]);
        let unread = |home: &Home| {
            home.workspace
                .read_with(&home.cx, |ws, cx| ws.notices.read(cx).unread())
        };
        assert_eq!(unread(&home), 1);
        home.feed(ONE, [event(json!({"type": pi_rpc::remote::RECONNECTING}))]);
        // The title poll.
        act(&home.workspace, &mut home.cx, |ws, _, cx| {
            ws.refresh_titles(cx)
        });
        assert_eq!(unread(&home), 1, "nothing is known of it");
        let back = event(json!({"type": pi_rpc::remote::SNAPSHOT, "messages": [],
            "state": {"sessionId": "s1", "sessionName": "One", "isStreaming": false}}));
        let question = UiRequest {
            id: "yes".into(),
            timeout: None,
            method: confirm(),
        };
        let question = still.then_some(Incoming::Ui(question));
        home.feed(ONE, std::iter::once(back).chain(question));
        assert_eq!(unread(&home), usize::from(still));
    }
}

/// While only its other address is connected, this computer's sessions stay,
/// with what was being written to them, and are written to through it.
#[gpui::test]
fn this_computers_sessions_stay_by_its_other_address(cx: &mut TestAppContext) {
    let mut home = Home::pair(cx);
    let served = serve(ours(), ours(), &mut home.cx);
    let mac = served.1.fingerprint.as_str();
    let _ends = [THIS_MACHINE, mac].map(|machine| home.answers(machine, Some("run"), &ours()));
    home.click("command-center-row-1");
    home.click("command-center-message");
    home.types("go on");
    home.drops(THIS_MACHINE);
    home.one_box();
    assert_eq!(home.message(), "go on");
    home.quiet_about("out of reach");
    home.quiet_about("This session closed");

    let tabs = home.tabs();
    home.keys("enter");
    home.redraw();
    assert_eq!(home.tabs(), tabs + 1);
    let through = home.workspace.read_with(&home.cx, |ws, cx| {
        let mut panes = ws.panes.values().filter_map(|pane| pane.session.as_ref());
        panes.find_map(|agent| Some(agent.read(cx).remote_session()?.machine.clone()))
    });
    assert_eq!(through.as_deref(), Some(mac));
    home.quiet_about("Your message is still here");
    home.quiet_about("This session closed");
    home.says("\"5 sessions\"");
}

/// S43: a session closed on its machine goes from the map, the count and the
/// menu, with its subagents, though its tab is still open here. What was
/// written to it stays, and nobody gets it. While its machine is out of reach
/// it was still there: that is no closing.
#[gpui::test]
fn a_session_closed_on_its_machine_goes(cx: &mut TestAppContext) {
    let mut home = Home::pair(cx);
    let far = || listed("far", Activity::Waiting, Some("/srv/app"));
    let other = || listed("other", Activity::Idle, Some("/srv/app"));
    let served = serve(Vec::new(), vec![far(), other()], &mut home.cx);
    let machine = served.1.fingerprint.as_str();
    let key = super::super::super::SessionKey::Detached {
        machine: machine.into(),
        session: "far".into(),
    };
    let tab = opened(&key, &home.workspace, &mut home.cx);
    home.agents.push(tab);
    home.attached_to(FAR, "s4", json!([]));
    home.subagents(FAR, &[("a", "Look around", "running")]);
    home.ask(FAR, "yes", confirm());
    home.redraw();
    home.says("5 sessions · 2 machines");
    assert_eq!(home.counts(), "Command center · 1 session needs you");
    home.click("command-center-row-1");
    home.click("command-center-message");
    home.types("on the moon");

    // As when it closes there: its tab tries to attach again.
    home.feed(FAR, [event(json!({"type": pi_rpc::remote::RECONNECTING}))]);
    home.loses(&served);
    home.says("5 sessions · 2 machines");
    home.says("far, not reachable, ");
    let _end = home.answers(machine, None, &[other()]);
    home.feed(FAR, [Incoming::Exited(None)]);
    home.redraw();
    home.says("4 sessions · 2 machines");
    assert_eq!(home.counts(), "Command center");
    home.quiet_about("not reachable");
    home.quiet_about("Look around");
    home.says("This session closed.");
    let tabs = home.tabs();
    home.click("command-center-send");
    home.redraw();
    assert_eq!(home.message(), "on the moon");
    home.click("command-center-target");
    home.redraw();
    home.quiet_about("far · box");
    home.says("other · box");
    home.keys("escape");
    assert_eq!(home.tabs(), tabs);
    assert!(home.sent(ONE, 0).is_empty() && home.sent(TWO, 0).is_empty());
}
