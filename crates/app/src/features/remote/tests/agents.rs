//! The switch that links two machines' agents, against servers that answer
//! as `gentle-shell-server` does.

use std::cell::RefCell;
use std::net::{IpAddr, Ipv4Addr};
use std::time::{Duration, Instant};

use gentle_core::intercom::{Failure, Link, Side};
use gentle_core::remote_machines::{Machine as Saved, SshAddress, THIS_MACHINE};
use gpui_kit::TestAppContext;
use pi_rpc::remote::intercom::{self as wire, Ask, LinkState, State};
use pi_rpc::remote::{Connection, Stream};
use serde_json::{Value, json};

use super::Scratch;
use crate::features::remote::agents::awaits;
use crate::features::remote::{
    Again, AgentsRow, Trouble, Why, Work, add_machine, agents_row, own_agents, reconnect,
    remove_machine, serve_machine, try_again, turn_agents_off, turn_agents_on,
};

/// One machine's server: its half, what it was asked and what it refuses.
struct Server {
    key: String,
    connection: Connection,
    state: State,
    asked: Vec<String>,
    /// The step it fails, and with which code.
    fails: Option<(&'static str, &'static str)>,
    /// The step it never answers.
    mute: Option<&'static str>,
    /// The last one it didn't answer.
    muted: Option<Value>,
}

const SECRET: &str = "gss_topsecret";

pub(super) fn pair() -> (Connection, Connection) {
    let listener = std::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let far = std::net::TcpStream::connect(listener.local_addr().unwrap()).unwrap();
    let (near, _) = listener.accept().unwrap();
    let plain = |socket, name: &str| Connection::plain(Stream::Tcp(socket), name.into()).unwrap();
    (plain(near, "server"), plain(far, "app"))
}

fn hello() -> Value {
    json!({"type": "hello", "version": 1, "exec": true, "intercom": true})
}

impl Server {
    fn new(saved: Saved, address: &str, cx: &mut TestAppContext) -> Self {
        let key = saved.fingerprint.clone();
        let (placeholder, _) = pair();
        cx.update(|cx| serve_machine(saved, placeholder, &hello(), Vec::new(), cx));
        let mut server = Self {
            key,
            connection: pair().0,
            state: State {
                address: Some(address.parse().unwrap()),
                port: 47473,
                name: address.replace('.', "-"),
                tailnet: Some("tail1.ts.net".into()),
                receives: true,
                ..State::default()
            },
            asked: Vec::new(),
            fails: None,
            mute: None,
            muted: None,
        };
        server.connect(&hello(), cx);
        server
    }

    fn connect(&mut self, hello: &Value, cx: &mut TestAppContext) {
        let (near, far) = pair();
        self.connection = far;
        cx.update(|cx| reconnect(&self.key, Some(near), hello, cx));
    }

    fn leave(&self, cx: &mut TestAppContext) {
        cx.update(|cx| reconnect(&self.key, None, &hello(), cx));
    }

    fn set(&mut self, address: IpAddr, state: Option<LinkState>) {
        self.state.links.retain(|link| link.address != address);
        let link = state.map(|state| wire::Link { address, state });
        self.state.links.extend(link);
    }

    /// Answer what arrived.
    fn answer(&mut self) {
        let incoming = self.connection.incoming();
        while let Ok(message) = incoming.try_recv() {
            if message["type"] != "intercom" {
                continue;
            }
            let id = message["id"].as_str().unwrap();
            let step = message["do"].as_str().unwrap().to_string();
            self.asked.push(step.clone());
            if self.mute == Some(step.as_str()) {
                self.muted = Some(message["id"].clone());
                continue;
            }
            if let Some((_, code)) = self.fails.filter(|(fails, _)| *fails == step) {
                self.connection
                    .send(&wire::failed(id, code, "why"))
                    .unwrap();
                continue;
            }
            let mut told = json!({});
            match Ask::parse(&message).unwrap() {
                Ask::State | Ask::Start => {}
                Ask::Invite { address, .. } => {
                    self.set(address, Some(LinkState::Unfinished));
                    told = json!({"token": SECRET, "fingerprint": "abc"});
                }
                Ask::Accept { address, token, .. } => {
                    assert_eq!(token.reveal(), SECRET);
                    self.set(address, Some(LinkState::Unfinished));
                }
                Ask::Finish { address } => self.set(address, Some(LinkState::On)),
                Ask::Stop { address } => self.set(address, None),
            }
            let mut answer = self.state.message();
            answer["id"] = json!(id);
            if told["token"].is_string() {
                answer["token"] = told["token"].clone();
                answer["fingerprint"] = told["fingerprint"].clone();
            }
            self.connection.send(&answer).unwrap();
        }
    }

    fn stops(&self) -> usize {
        self.asked.iter().filter(|step| *step == "stop").count()
    }

    fn say(&self) {
        self.connection.send(&self.state.message()).unwrap();
    }
}

/// This computer and another machine, both with their servers.
struct Two {
    scratch: Scratch,
    here: RefCell<Server>,
    there: RefCell<Server>,
    key: String,
}

fn studio() -> Saved {
    Saved::over_ssh(&SshAddress::parse("me@studio").unwrap())
}

impl Two {
    fn new(test: &str, cx: &mut TestAppContext) -> Self {
        Self::with(test, studio(), cx)
    }

    fn with(test: &str, other: Saved, cx: &mut TestAppContext) -> Self {
        cx.executor().allow_parking();
        let scratch = Scratch::new(&format!("agents-{test}"));
        scratch.start(cx);
        let here = Server::new(Saved::this_machine(), "100.64.0.1", cx);
        let there = Server::new(other, "100.64.0.2", cx);
        let key = there.key.clone();
        Self {
            scratch,
            here: RefCell::new(here),
            there: RefCell::new(there),
            key,
        }
    }

    fn until(
        &self,
        what: &str,
        cx: &mut TestAppContext,
        holds: impl Fn(&mut TestAppContext) -> bool,
    ) {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            cx.run_until_parked();
            self.here.borrow_mut().answer();
            self.there.borrow_mut().answer();
            if holds(cx) {
                return;
            }
            assert!(Instant::now() < deadline, "{what}: {:?}", self.row(cx));
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    fn row(&self, cx: &mut TestAppContext) -> Option<AgentsRow> {
        cx.update(|cx| agents_row(&self.key, cx))
    }

    /// The link once nothing is under way, both servers saying it.
    fn settles(&self, wanted: Link, cx: &mut TestAppContext) {
        self.until("settles", cx, |cx| {
            matches!(self.row(cx), Some(AgentsRow::Known { link, now: true, work: None, .. })
                if link == wanted)
        });
    }

    fn turn_on(&self, cx: &mut TestAppContext) {
        self.settles(Link::Off, cx);
        cx.update(|cx| turn_agents_on(&self.key, cx));
    }

    fn trouble(&self, cx: &mut TestAppContext) -> Option<Trouble> {
        match self.row(cx) {
            Some(AgentsRow::Known { trouble, .. }) => trouble,
            _ => None,
        }
    }
}

#[gpui::test]
fn both_servers_are_asked_in_order_and_neither_keeps_the_credential(cx: &mut TestAppContext) {
    let two = Two::new("on", cx);
    two.settles(Link::Off, cx);
    assert!(matches!(
        two.row(cx),
        Some(AgentsRow::Known {
            first: true,
            open: true,
            ..
        })
    ));
    for server in [&two.here, &two.there] {
        assert_eq!(
            server.borrow().asked,
            ["state"],
            "looking asks nothing more"
        );
        server.borrow_mut().asked.clear();
    }
    cx.update(|cx| turn_agents_on(&two.key, cx));
    assert!(matches!(
        two.row(cx),
        Some(AgentsRow::Known {
            work: Some(Work::Preparing(Side::Here)),
            open: false,
            ..
        })
    ));
    two.settles(Link::On, cx);
    assert_eq!(
        two.here.borrow().asked,
        ["start", "accept", "invite", "finish"]
    );
    assert_eq!(
        two.there.borrow().asked,
        ["start", "invite", "accept", "finish"]
    );
    let kept = std::fs::read_dir(two.scratch.0.join("remote")).unwrap();
    for file in kept
        .map(|file| file.unwrap().path())
        .filter(|path| path.is_file())
    {
        let kept = std::fs::read(&file).unwrap();
        assert!(
            !String::from_utf8_lossy(&kept).contains("topsecret"),
            "{file:?}"
        );
    }
    // Off in both, and it isn't the first time any more.
    cx.update(|cx| turn_agents_off(&two.key, cx));
    two.settles(Link::Off, cx);
    assert!(matches!(
        two.row(cx),
        Some(AgentsRow::Known { first: false, .. })
    ));
}

#[gpui::test]
fn a_step_that_fails_leaves_both_off_and_says_where(cx: &mut TestAppContext) {
    let two = Two::new("fails", cx);
    // Nothing gets to the other machine: the one to look at is that one.
    two.here.borrow_mut().fails = Some(("accept", "firewall"));
    two.turn_on(cx);
    two.until("fails", cx, |cx| two.trouble(cx).is_some());
    assert_eq!(
        two.trouble(cx),
        Some(Trouble {
            on: Side::There,
            why: Why::Failed(Failure::Firewall),
            again: Again::TurnOn
        })
    );
    two.settles(Link::Off, cx);
    for server in [&two.here, &two.there] {
        assert_eq!(server.borrow().asked.last().unwrap(), "stop");
        assert!(server.borrow().state.links.is_empty());
    }
    two.here.borrow_mut().fails = None;
    cx.update(|cx| try_again(&two.key, Again::TurnOn, cx));
    two.settles(Link::On, cx);
    assert_eq!(two.trouble(cx), None);
}

#[gpui::test]
fn what_one_side_started_stops_when_the_other_cannot(cx: &mut TestAppContext) {
    let two = Two::new("no-tailnet", cx);
    two.there.borrow_mut().state.address = None;
    two.there.borrow_mut().fails = Some(("start", "no_tailnet"));
    two.turn_on(cx);
    two.until("fails", cx, |cx| two.trouble(cx).is_some());
    let trouble = two.trouble(cx).unwrap();
    assert_eq!(
        (trouble.on, trouble.why),
        (Side::There, Why::Failed(Failure::NoTailnet))
    );
    assert_eq!(two.here.borrow().asked, ["state", "start", "stop"]);
}

#[gpui::test]
fn machines_on_two_tailnets_are_not_linked(cx: &mut TestAppContext) {
    let two = Two::new("tailnets", cx);
    two.there.borrow_mut().state.tailnet = Some("other.ts.net".into());
    two.turn_on(cx);
    two.until("fails", cx, |cx| two.trouble(cx).is_some());
    assert_eq!(two.trouble(cx).unwrap().why, Why::OtherTailnet);
    assert!(!two.there.borrow().asked.contains(&"invite".to_string()));
}

#[gpui::test]
fn windows_is_linked_to_write_and_not_to_be_written_to(cx: &mut TestAppContext) {
    let two = Two::new("windows", cx);
    two.there.borrow_mut().state.receives = false;
    two.turn_on(cx);
    two.settles(Link::On, cx);
    assert_eq!(
        two.here.borrow().asked,
        ["state", "start", "invite", "finish"]
    );
    assert_eq!(
        two.there.borrow().asked,
        ["state", "start", "accept", "finish"]
    );
}

#[gpui::test]
fn off_while_the_other_is_away_closes_this_side_and_the_other_once_back(cx: &mut TestAppContext) {
    let two = Two::new("away", cx);
    two.turn_on(cx);
    two.settles(Link::On, cx);
    two.there.borrow().leave(cx);
    // As last known, and still to be turned off.
    assert!(matches!(
        two.row(cx),
        Some(AgentsRow::Known {
            link: Link::On,
            now: false,
            open: true,
            ..
        })
    ));
    cx.update(|cx| turn_agents_off(&two.key, cx));
    two.until("here", cx, |cx| {
        matches!(
            two.row(cx),
            Some(AgentsRow::Known {
                link: Link::OnlyOn(Side::There),
                work: None,
                trouble: None,
                ..
            })
        )
    });
    assert!(two.here.borrow().state.links.is_empty());
    assert_eq!(two.there.borrow().state.links.len(), 1);
    two.there.borrow_mut().connect(&hello(), cx);
    two.settles(Link::Off, cx);
    assert!(two.there.borrow().state.links.is_empty());
}

/// This computer goes too before its server confirmed anything: neither was
/// told, so both still are, once they are back.
#[gpui::test]
fn off_that_reached_nobody_is_asked_again_once_both_are_back(cx: &mut TestAppContext) {
    for sent in [false, true] {
        let two = Two::new(&format!("nobody-{sent}"), cx);
        two.turn_on(cx);
        two.settles(Link::On, cx);
        two.there.borrow().leave(cx);
        two.here.borrow_mut().mute = Some("stop");
        cx.update(|cx| turn_agents_off(&two.key, cx));
        if sent {
            two.until("asked", cx, |_| two.here.borrow().stops() == 1);
        }
        two.here.borrow().leave(cx);
        cx.run_until_parked();
        assert_eq!(two.here.borrow().stops(), usize::from(sent));
        assert!(
            !matches!(
                two.row(cx),
                Some(AgentsRow::Known { link: Link::On, .. }) | None
            ),
            "{sent}: still to be turned off"
        );
        two.here.borrow_mut().mute = None;
        two.here.borrow_mut().connect(&hello(), cx);
        two.there.borrow_mut().connect(&hello(), cx);
        two.settles(Link::Off, cx);
        assert!(two.here.borrow().state.links.is_empty(), "{sent}");
        assert!(two.there.borrow().state.links.is_empty(), "{sent}");
    }
}

#[gpui::test]
fn a_try_that_failed_while_it_was_away_does_not_keep_the_other_side_on(cx: &mut TestAppContext) {
    let two = Two::new("away-try", cx);
    two.turn_on(cx);
    two.settles(Link::On, cx);
    two.there.borrow().leave(cx);
    cx.update(|cx| turn_agents_off(&two.key, cx));
    two.until("here", cx, |_| two.here.borrow().state.links.is_empty());
    two.until("ended", cx, |cx| {
        matches!(two.row(cx), Some(AgentsRow::Known { work: None, .. }))
    });
    cx.update(|cx| turn_agents_on(&two.key, cx));
    two.until("fails", cx, |cx| two.trouble(cx).is_some());
    let trouble = two.trouble(cx).unwrap();
    assert_eq!((trouble.why, trouble.again), (Why::Silent, Again::TurnOn));
    assert_eq!(two.there.borrow().state.links.len(), 1);
    two.there.borrow_mut().connect(&hello(), cx);
    two.settles(Link::Off, cx);
    assert!(two.there.borrow().state.links.is_empty());
}

#[gpui::test]
fn a_restarted_app_can_turn_off_what_it_cannot_reach(cx: &mut TestAppContext) {
    let two = Two::new("restart", cx);
    two.turn_on(cx);
    two.settles(Link::On, cx);
    // The app starts again and only this computer's server answers.
    two.scratch.start(cx);
    let (near, _) = pair();
    cx.update(|cx| {
        serve_machine(Saved::this_machine(), pair().0, &hello(), Vec::new(), cx);
        serve_machine(studio(), near, &hello(), Vec::new(), cx);
    });
    two.there.borrow().leave(cx);
    two.here.borrow_mut().connect(&hello(), cx);
    two.until("known", cx, |cx| {
        matches!(
            two.row(cx),
            Some(AgentsRow::Known {
                link: Link::On,
                now: false,
                open: true,
                ..
            })
        )
    });
    cx.update(|cx| turn_agents_off(&two.key, cx));
    two.until("off", cx, |_| two.here.borrow().state.links.is_empty());
}

#[gpui::test]
fn a_link_another_computer_is_making_is_left_alone(cx: &mut TestAppContext) {
    let two = Two::new("other-app", cx);
    two.settles(Link::Off, cx);
    let (here, there) = ("100.64.0.1".parse().unwrap(), "100.64.0.2".parse().unwrap());
    two.there
        .borrow_mut()
        .set(here, Some(LinkState::Unfinished));
    two.here.borrow_mut().set(there, Some(LinkState::On));
    two.there.borrow().say();
    two.settles(Link::Unfinished, cx);
    two.here.borrow().say();
    std::thread::sleep(Duration::from_millis(50));
    two.settles(Link::Unfinished, cx);
    assert!(!two.here.borrow().asked.contains(&"stop".to_string()));
    // It finishes there too: this app sees it on.
    two.there.borrow_mut().set(here, Some(LinkState::On));
    two.there.borrow().say();
    two.settles(Link::On, cx);
}

#[gpui::test]
fn a_server_that_leaves_midway_is_said_and_leaves_nothing_here(cx: &mut TestAppContext) {
    let two = Two::new("midway", cx);
    two.there.borrow_mut().mute = Some("invite");
    two.turn_on(cx);
    two.until("invited", cx, |_| {
        two.there.borrow().asked.contains(&"invite".to_string())
    });
    two.there.borrow().leave(cx);
    two.until("said", cx, |cx| two.trouble(cx).is_some());
    let trouble = two.trouble(cx).unwrap();
    assert_eq!((trouble.on, trouble.why), (Side::There, Why::Silent));
    assert_eq!(two.here.borrow().asked.last().unwrap(), "stop");
}

#[gpui::test]
fn a_machine_removed_from_the_list_is_unlinked_first(cx: &mut TestAppContext) {
    let two = Two::new("removed", cx);
    two.turn_on(cx);
    two.settles(Link::On, cx);
    cx.update(|cx| remove_machine(&two.key, cx));
    two.until("unlinked", cx, |_| {
        two.here.borrow().state.links.is_empty() && two.there.borrow().state.links.is_empty()
    });
    two.until("forgotten", cx, |_| !kept(&two.scratch).contains(&two.key));
}

/// What the app keeps of the machines' agents.
fn kept(scratch: &Scratch) -> String {
    let file = scratch.0.join("remote/machines-agents.json");
    std::fs::read_to_string(file).unwrap_or_default()
}

#[gpui::test]
fn what_a_removed_machine_left_here_is_undone_after_a_restart(cx: &mut TestAppContext) {
    let two = Two::new("removed-here", cx);
    two.turn_on(cx);
    two.settles(Link::On, cx);
    two.here.borrow().leave(cx);
    cx.update(|cx| remove_machine(&two.key, cx));
    two.until("there", cx, |_| two.there.borrow().state.links.is_empty());
    two.until("told", cx, |_| {
        !kept(&two.scratch).contains("\"here\":false")
    });
    assert_eq!(two.here.borrow().state.links.len(), 1);
    two.scratch.start(cx);
    let near = pair().0;
    cx.update(|cx| serve_machine(Saved::this_machine(), near, &hello(), Vec::new(), cx));
    // The first time it can't, and it is asked again.
    two.here.borrow_mut().fails = Some(("stop", "broken"));
    two.here.borrow_mut().asked.clear();
    two.here.borrow_mut().connect(&hello(), cx);
    two.until("asked", cx, |_| {
        two.here.borrow().asked.contains(&"stop".to_string())
    });
    assert!(kept(&two.scratch).contains(&two.key));
    two.here.borrow_mut().fails = None;
    two.until("here", cx, |cx| {
        // An answer on its way isn't given up by the clock.
        if !cx.update(|cx| awaits(cx)) {
            cx.executor().advance_clock(Duration::from_secs(10));
        }
        two.here.borrow().state.links.is_empty()
    });
    two.until("forgotten", cx, |_| !kept(&two.scratch).contains(&two.key));
}

#[gpui::test]
fn a_removed_machine_that_was_away_is_told_once_it_is_back(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    let scratch = Scratch::new("agents-removed-there");
    scratch.start(cx);
    let mut here = Server::new(Saved::this_machine(), "100.64.0.1", cx);
    let mut other = super::machines::Other::new(&scratch, "studio");
    cx.update(|cx| add_machine(&other.link(), "laptop", cx));
    let connection = other.admitted(cx);
    let key = other.host.identity().fingerprint();
    let (one, two) = ("100.64.0.1".parse().unwrap(), "100.64.0.2".parse().unwrap());
    here.set(two, Some(LinkState::On));
    here.say();
    let link = wire::Link {
        address: one,
        state: LinkState::On,
    };
    let there = State {
        address: Some(two),
        receives: true,
        links: vec![link],
        ..State::default()
    };
    let deadline = Instant::now() + Duration::from_secs(10);
    let mut wait = |what: &str, cx: &mut TestAppContext, done: &mut dyn FnMut() -> bool| {
        while !done() {
            assert!(Instant::now() < deadline, "{what}");
            cx.run_until_parked();
            here.answer();
            std::thread::sleep(Duration::from_millis(5));
        }
        here.state.links.len()
    };
    wait("both machines", cx, &mut || {
        let _ = connection.send(&there.message());
        let kept = kept(&scratch);
        kept.contains("100.64.0.1") && kept.contains("100.64.0.2")
    });
    other.stop();
    drop(connection);
    cx.update(|cx| remove_machine(&key, cx));
    assert!(kept(&scratch).contains(&key));
    let links = wait("this side", cx, &mut || {
        !kept(&scratch).contains("\"here\":true")
    });
    assert_eq!(links, 0, "this side goes first");
    assert!(kept(&scratch).contains(&key), "the other one is still owed");
    other.listen();
    let connection = other.admitted(cx);
    let incoming = connection.incoming();
    let mut stop = None;
    wait("the stop", cx, &mut || {
        stop = stop.take().or(incoming.try_recv().ok());
        stop.is_some()
    });
    let stop = stop.unwrap();
    assert_eq!(Ask::parse(&stop), Ok(Ask::Stop { address: one }));
    let mut answer = State::default().message();
    answer["id"] = stop["id"].clone();
    connection.send(&answer).unwrap();
    wait("forgotten", cx, &mut || !kept(&scratch).contains(&key));
}

/// This computer's side is asked every minute; one that never comes back,
/// less and less, up to once an hour, until one of the two connects.
#[gpui::test]
fn a_removed_machine_that_stays_away_is_tried_less_and_less(cx: &mut TestAppContext) {
    let listener = std::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    listener.set_nonblocking(true).unwrap();
    let away = Saved {
        name: "laptop".into(),
        host: "127.0.0.1".into(),
        port: listener.local_addr().unwrap().port(),
        fingerprint: "ab".repeat(32),
    };
    let two = Two::with("stays-away", away, cx);
    two.turn_on(cx);
    two.settles(Link::On, cx);
    two.there.borrow().leave(cx);
    two.here.borrow_mut().fails = Some(("stop", "broken"));
    cx.update(|cx| remove_machine(&two.key, cx));
    // How often this computer was asked until the other was tried again.
    let tried = |clock: bool, cx: &mut TestAppContext| {
        two.here.borrow_mut().asked.clear();
        two.until("tried", cx, |cx| {
            // The connection is closed at once: it can't be reached.
            let tried = listener.accept().is_ok();
            if !tried && clock && !cx.update(|cx| awaits(cx)) {
                cx.executor().advance_clock(Duration::from_secs(60));
            }
            tried
        });
        two.here.borrow().stops()
    };
    assert_eq!(tried(false, cx), 1);
    let minutes: Vec<usize> = (0..8).map(|_| tried(true, cx)).collect();
    assert_eq!(minutes, [1, 2, 4, 8, 16, 32, 60, 60]);
    two.here.borrow_mut().connect(&hello(), cx);
    tried(false, cx);
    assert_eq!([tried(true, cx), tried(true, cx)], [1, 2]);
    // Back in the list by another way, it is known by its address.
    let back = Server::new(studio(), "100.64.0.2", cx);
    *two.there.borrow_mut() = back;
    two.until("back", cx, |_| two.there.borrow().stops() == 1);
}

#[gpui::test]
fn a_stop_already_confirmed_is_not_sent_again(cx: &mut TestAppContext) {
    let two = Two::new("confirmed", cx);
    two.turn_on(cx);
    two.settles(Link::On, cx);
    two.here.borrow_mut().mute = Some("stop");
    two.there.borrow_mut().state.address = Some("100.64.0.9".parse().unwrap());
    two.there.borrow().say();
    two.until("owed", cx, |_| two.here.borrow().stops() == 1);
    // Turning it on waits for this side, and meanwhile both confirm.
    cx.update(|cx| turn_agents_on(&two.key, cx));
    two.until("first", cx, |_| two.here.borrow().stops() == 2);
    two.here.borrow_mut().mute = None;
    two.there.borrow_mut().connect(&hello(), cx);
    two.until("confirmed", cx, |_| !kept(&two.scratch).contains("owed"));
    assert_eq!(two.there.borrow().stops(), 1);
    // Its own answer comes late, and the new link is made.
    {
        let here = two.here.borrow();
        let mut answer = here.state.message();
        answer["id"] = here.muted.clone().unwrap();
        here.connection.send(&answer).unwrap();
    }
    two.settles(Link::On, cx);
    assert_eq!(two.there.borrow().stops(), 1);
}

#[gpui::test]
fn an_old_pending_stop_does_not_undo_a_machine_added_again(cx: &mut TestAppContext) {
    let two = Two::new("added-again", cx);
    two.turn_on(cx);
    two.settles(Link::On, cx);
    two.here.borrow().leave(cx);
    cx.update(|cx| remove_machine(&two.key, cx));
    two.until("there", cx, |_| two.there.borrow().state.links.is_empty());
    let near = pair().0;
    cx.update(|cx| serve_machine(studio(), near, &hello(), Vec::new(), cx));
    two.there.borrow_mut().connect(&hello(), cx);
    // What was pending goes first, or it stays off.
    two.here.borrow_mut().fails = Some(("stop", "broken"));
    two.here.borrow_mut().connect(&hello(), cx);
    two.until("said", cx, |cx| two.trouble(cx).is_some());
    cx.update(|cx| turn_agents_on(&two.key, cx));
    two.until("refused", cx, |cx| {
        two.trouble(cx).is_some_and(|it| it.again == Again::TurnOn)
    });
    assert!(two.there.borrow().state.links.is_empty());
    two.here.borrow_mut().fails = None;
    cx.update(|cx| turn_agents_on(&two.key, cx));
    two.settles(Link::On, cx);
    for server in [&two.here, &two.there] {
        server.borrow_mut().asked.clear();
    }
    for _ in 0..30 {
        cx.executor().advance_clock(Duration::from_secs(10));
        cx.run_until_parked();
        std::thread::sleep(Duration::from_millis(2));
        two.here.borrow_mut().answer();
        two.there.borrow_mut().answer();
    }
    for server in [&two.here, &two.there] {
        assert!(!server.borrow().asked.contains(&"stop".to_string()));
    }
    two.settles(Link::On, cx);
}

/// The link was made with the address a machine had: with another one it is
/// taken back from both, and never shows as on.
#[gpui::test]
fn a_new_address_undoes_the_link_of_the_old_one(cx: &mut TestAppContext) {
    for (test, moves_here) in [("moved-there", false), ("moved-here", true)] {
        let two = Two::new(test, cx);
        two.turn_on(cx);
        two.settles(Link::On, cx);
        let moved = if moves_here { &two.here } else { &two.there };
        moved.borrow_mut().state.address = Some("100.64.0.9".parse().unwrap());
        moved.borrow().say();
        two.until("heard", cx, |_| kept(&two.scratch).contains("100.64.0.9"));
        two.until("undone", cx, |cx| {
            let on = matches!(two.row(cx), Some(AgentsRow::Known { link: Link::On, .. }));
            assert!(!on, "{:?}", two.row(cx));
            two.here.borrow().state.links.is_empty() && two.there.borrow().state.links.is_empty()
        });
        two.settles(Link::Off, cx);
        // It can be turned on again with the new one.
        cx.update(|cx| turn_agents_on(&two.key, cx));
        two.settles(Link::On, cx);
    }
}

#[gpui::test]
fn starting_an_intercom_again_is_asked_once_at_a_time(cx: &mut TestAppContext) {
    let two = Two::new("start-once", cx);
    two.settles(Link::Off, cx);
    two.here.borrow_mut().mute = Some("start");
    for _ in 0..3 {
        cx.update(|cx| try_again(THIS_MACHINE, Again::Start, cx));
    }
    let starts = || {
        let here = two.here.borrow();
        here.asked.iter().filter(|step| *step == "start").count()
    };
    two.until("asked", cx, |_| starts() > 0);
    std::thread::sleep(Duration::from_millis(50));
    two.until("quiet", cx, |_| true);
    assert_eq!(starts(), 1);
}

#[gpui::test]
fn an_old_server_a_device_and_an_intercom_that_stopped_are_told_apart(cx: &mut TestAppContext) {
    let two = Two::new("says", cx);
    two.settles(Link::Off, cx);
    let old = json!({"type": "hello", "version": 1, "exec": true});
    two.there.borrow_mut().connect(&old, cx);
    assert_eq!(two.row(cx), Some(AgentsRow::Old(Side::There)));
    let device = json!({"type": "hello", "version": 1});
    two.there.borrow_mut().connect(&device, cx);
    assert_eq!(two.row(cx), None);

    two.here.borrow_mut().state.failed = Some("not_running".into());
    two.here.borrow().say();
    let own = |cx: &mut TestAppContext| cx.update(|cx| own_agents(THIS_MACHINE, cx)).unwrap();
    two.until("said", cx, |cx| own(cx).0.failed.is_some());
    // Starting it fails for another reason, which replaces the first.
    two.here.borrow_mut().fails = Some(("start", "port_taken"));
    cx.update(|cx| try_again(THIS_MACHINE, Again::Start, cx));
    two.until("fails", cx, |cx| own(cx).1.is_some());
    assert_eq!(own(cx).1.unwrap().why, Why::Failed(Failure::PortTaken));
    two.here.borrow_mut().fails = None;
    two.here.borrow_mut().state.failed = None;
    cx.update(|cx| try_again(THIS_MACHINE, Again::Start, cx));
    two.until("runs", cx, |cx| {
        own(cx) == (two.here.borrow().state.clone(), None, false)
    });
}

/// Another entry of this same computer has no switch; what was on is turned
/// off on both sides, and a failure can be tried again.
#[gpui::test]
fn this_same_computer_is_not_linked_with_itself(cx: &mut TestAppContext) {
    let two = Two::new("itself", cx);
    two.turn_on(cx);
    two.settles(Link::On, cx);
    let run = |instance: &str| {
        let mut hello = hello();
        hello["instance"] = json!(instance);
        hello
    };
    two.here.borrow_mut().connect(&run("this"), cx);
    two.there.borrow_mut().connect(&run("other"), cx);
    two.settles(Link::On, cx);

    two.there.borrow_mut().fails = Some(("stop", "broken"));
    two.there.borrow_mut().connect(&run("this"), cx);
    two.until("fails", cx, |cx| two.trouble(cx).is_some());
    assert_eq!(two.trouble(cx).unwrap().again, Again::TurnOff);
    two.there.borrow_mut().fails = None;
    cx.update(|cx| try_again(&two.key, Again::TurnOff, cx));
    two.until("hidden", cx, |cx| two.row(cx).is_none());
    for server in [&two.here, &two.there] {
        assert!(server.borrow().state.links.is_empty());
        server.borrow_mut().asked.clear();
    }
    cx.update(|cx| turn_agents_on(&two.key, cx));
    two.until("nothing", cx, |_| true);
    assert!(two.here.borrow().asked.is_empty(), "nothing is started");

    two.there.borrow_mut().connect(&run("other"), cx);
    two.settles(Link::Off, cx);
}
