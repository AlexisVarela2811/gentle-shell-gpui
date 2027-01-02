//! What the sessions, their subagents and the user tell each other: S28, a
//! light for each message, and S25, arrows between the sessions that wrote to
//! each other.

use gentle_core::intercom::Link;
use gentle_core::remote_machines::{Machine as SavedMachine, SshAddress, THIS_MACHINE};
use pi_rpc::remote::relay::Activity;
use pi_rpc::remote::{Connection, SNAPSHOT, Stream, intercom, plain};

use super::super::super::SessionKey;
use super::super::super::all_sessions::tests::{Served, listed, opened, serve};
use super::*;
use crate::features::remote;

/// The agent of the machine `box`'s session, after [`Home::apart`].
pub(super) const FAR: usize = 3;

/// What its machine calls the session [`Home::writes_away`] writes to.
const BACKEND: &str = "f39a7540-c744-4154-93b5-1621613b58b3";

/// The notes of the panel, the newest first.
const NOTED: [&str; 3] = [
    "command-center-noted-0",
    "command-center-noted-1",
    "command-center-noted-2",
];

/// Chooses THREE's session, which has nothing to do with what is told.
const THREE_CHOSEN: &str = "command-center-target-2";

impl Home {
    /// Things move, as without the reduced motion of these tests.
    pub(super) fn moving(&mut self) {
        self.cx.update(|_, cx| cx.set_reduce_motion(false));
        self.redraw();
        // Until what came on screen with the change settles.
        self.after(5000);
        self.frames();
    }

    pub(super) fn after(&mut self, millis: u64) {
        let executor = self.cx.executor();
        executor.advance_clock(Duration::from_millis(millis));
        self.cx.run_until_parked();
        self.redraw();
    }

    /// How many frames the window asks for as it is drawn now, once the ones
    /// asked for before came.
    pub(super) fn frames(&mut self) -> usize {
        let next = |home: &mut Self| home.cx.update(|window, cx| window.simulate_next_frame(cx));
        next(self);
        self.redraw();
        next(self)
    }

    /// `n`'s agent calls a tool, or gets what it gave back.
    fn calls(&mut self, n: usize, tool: &str, args: Value) {
        let call = json!({"type": "tool_execution_start", "toolCallId": tool, "toolName": tool,
            "args": args});
        self.feed(n, [event(call)]);
    }

    fn gets(&mut self, n: usize, tool: &str, about: Value) {
        let end = json!({"type": "tool_execution_end", "toolCallId": tool, "toolName": tool,
            "isError": false, "result": {"content": [{"type": "text", "text": "ok"}],
            "details": {"gentleAgents": about}}});
        self.feed(n, [event(end)]);
    }

    /// A message Gentle Shell puts in `n`'s conversation.
    pub(super) fn hears(&mut self, n: usize, kind: &str, text: &str, about: Value) {
        let message = json!({"role": "custom", "customType": kind, "content": text,
            "details": {"gentleAgents": about}});
        self.feed(
            n,
            [event(json!({"type": "message_end", "message": message}))],
        );
    }

    /// `n`'s conversation has a new message of the user.
    fn user_says(&mut self, n: usize, text: &str) {
        let message = json!({"role": "user", "content": [{"type": "text", "text": text}]});
        self.feed(
            n,
            [event(json!({"type": "message_end", "message": message}))],
        );
        self.redraw();
    }

    /// `n`'s conversation comes whole, as Pi's session `id`.
    pub(super) fn attached_to(&mut self, n: usize, id: &str, messages: Value) {
        let snapshot = json!({"type": SNAPSHOT, "messages": messages, "state": {"sessionId": id}});
        self.feed(n, [event(snapshot)]);
    }

    /// The last message, as a screen reader hears it.
    #[track_caller]
    fn latest(&mut self) -> String {
        self.redraw();
        self.labels("command-center-latest").remove(0)
    }

    /// ONE and TWO are Pi's sessions "s1" and "s2".
    pub(super) fn pair(cx: &mut TestAppContext) -> Self {
        let mut home = Self::new(cx);
        home.attached_to(ONE, "s1", json!([]));
        home.attached_to(TWO, "s2", json!([]));
        home.titled(ONE, "One");
        home.titled(TWO, "Two");
        home
    }

    /// The light goes on until who gets it shines: it is `card`, and the light
    /// just went into it.
    #[track_caller]
    fn shines(&mut self, card: &'static str) {
        let shine = "command-center-shine-0";
        for _ in 0..60 {
            if self.shows(shine) {
                let card = self.bounds(card);
                assert_eq!(self.bounds(shine), card);
                let light = self.bounds("command-center-light-0").center();
                assert!(card.dilate(px(3.)).contains(&light), "{light:?} {card:?}");
                return;
            }
            self.after(12);
        }
        panic!("nobody shines");
    }

    fn writes(&mut self, text: &str, to: &str, id: &str) {
        self.calls(ONE, "orchestrator_send_message", json!({"message": text}));
        let about = json!({"messageId": id, "senderSessionId": "s1", "recipientSessionId": to,
            "message": text, "recipientLabel": "Far away"});
        self.gets(ONE, "orchestrator_send_message", about);
        self.redraw();
    }
}

impl Home {
    /// [`Self::pair`] and FAR, a session of another machine, in its own tab.
    pub(super) fn apart(cx: &mut TestAppContext) -> (Self, Served) {
        let mut home = Self::pair(cx);
        let there = vec![listed("far", Activity::Idle, Some("/srv/app"))];
        let served = serve(Vec::new(), there, &mut home.cx);
        home.opens_far(&served);
        (home, served)
    }

    /// [`Self::apart`], with the agents of both machines let write to each
    /// other: the tailnet calls this one "laptop" and the other "box". The
    /// last ones are the servers' ends.
    fn linked(cx: &mut TestAppContext) -> (Self, (Served, [Connection; 2])) {
        let mut home = Self::pair(cx);
        let there = vec![listed("far", Activity::Idle, Some("/srv/app"))];
        let served = serve(Vec::new(), there, &mut home.cx);
        let machine = served.1.fingerprint.clone();
        let at = |n: u8| std::net::IpAddr::from([100, 64, 0, n]);
        let ends = [
            (THIS_MACHINE, "laptop", 1, 2),
            (machine.as_str(), "box", 2, 1),
        ];
        let servers = ends.map(|(key, name, own, other)| {
            let (app, server) = std::os::unix::net::UnixStream::pair().unwrap();
            let end = |end, name: &str| Connection::plain(Stream::Unix(end), name.into()).unwrap();
            let (app, server) = (end(app, "server"), end(server, "app"));
            let hello = json!({"type": "hello", "version": 1, "exec": true, "intercom": true});
            home.cx
                .update(|_, cx| remote::reconnect(key, Some(app), &hello, cx));
            let (address, state) = (at(other), intercom::LinkState::On);
            let state = intercom::State {
                address: Some(at(own)),
                name: name.into(),
                tailnet: Some("tail1.ts.net".into()),
                links: vec![intercom::Link { address, state }],
                ..Default::default()
            };
            server.send(&state.message()).unwrap();
            server
        });
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            let row = home.cx.update(|_, cx| remote::agents_row(&machine, cx));
            let on = remote::AgentsRow::Known {
                link: Link::On,
                now: true,
                open: true,
                work: None,
                trouble: None,
                first: true,
            };
            if row == Some(on) {
                break;
            }
            assert!(Instant::now() < deadline, "{row:?}");
            std::thread::sleep(Duration::from_millis(5));
            home.cx.run_until_parked();
        }
        home.opens_far(&served);
        (home, (served, servers))
    }

    fn opens_far(&mut self, served: &Served) {
        let home = self;
        let key = SessionKey::Detached {
            machine: served.1.fingerprint.clone(),
            session: "far".into(),
        };
        let far = opened(&key, &home.workspace, &mut home.cx);
        home.agents.push(far);
        home.attached_to(FAR, "s4", json!([]));
    }

    /// `n`'s agent runs `command`.
    fn bash(&mut self, n: usize, command: &str) {
        self.calls(n, "bash", json!({"command": command}));
        self.redraw();
    }

    /// The only curve there is goes between the card `card` and the edge of
    /// the other machine's box, by the room beside the card.
    #[track_caller]
    fn joins_the_box(&mut self, card: &'static str) {
        let (card, far) = (self.bounds(card), self.bounds("command-center-box-1"));
        let middle = self.bounds("command-center-arrow-0").center();
        assert!(middle.x > card.right() || middle.x < card.left());
        assert!(middle.y > card.top() && middle.y < far.top());
        assert!(!self.shows("command-center-arrow-1"));
    }

    /// The end of a message that `n`'s session writes to the machine
    /// `to`'s, as its Gentle Shell tells it: known by `id` there too, or not
    /// with an older one.
    pub(super) fn writes_away(&mut self, n: usize, to: &str, text: &str, id: Option<&str>) {
        self.writes_to(n, (to, BACKEND), text, id);
    }

    /// The same, to the session that machine calls `activation`.
    fn writes_to(&mut self, n: usize, to: (&str, &str), text: &str, id: Option<&str>) {
        let tool = "orchestrator_send_message";
        let (to, activation) = to;
        let recipient = format!("{to}/{activation}");
        let args = json!({"recipient_session_id": recipient, "message": text, "reason": "r"});
        self.calls(n, tool, args);
        let about = json!({"messageId": id.unwrap_or("only-here"), "senderSessionId": "s",
            "recipientSessionId": recipient, "state": "accepted", "message": text, "reason": "r",
            "senderLabel": "", "recipientLabel": format!("{to} / Backend"),
            "remote": {"messageId": id, "activationId": activation,
                "machine": to, "direction": "outgoing"}});
        self.gets(n, tool, about);
        self.redraw();
    }

    /// The other end of it, in the conversation of `n`'s session, which
    /// trusts the machine `from`.
    pub(super) fn hears_from(&mut self, n: usize, from: &str, text: &str, id: Option<&str>) {
        self.hears_by(n, (from, None), text, id);
    }

    /// The same, saying who wrote it: the session that machine calls that.
    fn hears_by(&mut self, n: usize, from: (&str, Option<&str>), text: &str, id: Option<&str>) {
        let (from, activation) = from;
        let mut about = json!({"recipientSessionId": "s", "recipientLabel": "",
            "direction": "incoming", "message": text, "senderLabel": format!("agent on {from}"),
            "remote": {"messageId": id, "activationId": BACKEND,
                "machine": from, "direction": "incoming", "deviceId": "dev_a1b0fe739d9b47a1"}});
        if let Some(activation) = activation {
            about["remote"]["replyTo"] = json!(format!("{from}/{activation}"));
        }
        let text = "Message from an agent on another of the user's machines, not the user: …";
        self.hears(n, "gentle-agents.orchestrator-message", text, about);
        self.redraw();
    }

    fn quiet_map(&mut self) {
        for part in [
            "command-center-light-0",
            "command-center-told-0",
            NOTED[0],
            "command-center-arrow-0",
        ] {
            assert!(!self.shows(part), "{part}");
        }
    }
}

/// S35: a message between two machines is one trip, from the card of who wrote
/// it to the card of who got it, once both ends told it: either comes first,
/// and one told again is the same one.
#[gpui::test]
fn a_light_goes_from_one_machine_to_another(cx: &mut TestAppContext) {
    let (mut home, _served) = Home::apart(cx);
    home.works(ONE);
    home.works(FAR);
    home.target("command-center-target-0");
    home.moving();
    let (one, far) = ("command-center-card-0", "command-center-card-2");
    let ways = [
        ((ONE, "One", one), (FAR, "far", far), "box.app"),
        ((FAR, "far", far), (ONE, "One", one), "laptop.app"),
    ];
    for (n, ((from, writes, leaves), (to, gets, arrives), machine)) in ways.into_iter().enumerate()
    {
        for sender_first in [true, false] {
            let text = format!("Message {n} {sender_first}");
            let id = Some(text.as_str());
            for sends in [sender_first, !sender_first] {
                assert!(!home.shows("command-center-light-0"), "one end only");
                match sends {
                    true => home.writes_away(from, machine, &text, id),
                    false => home.hears_from(to, "other.app", &text, id),
                }
            }
            let (one, other) = (home.bounds(leaves), home.bounds(arrives));
            let began = home.cx.executor().now();
            let light = home.bounds("command-center-light-0").center();
            let near =
                |card: &gpui_kit::Bounds<gpui_kit::Pixels>| card.dilate(px(3.)).contains(&light);
            assert!(near(&one) && !near(&other), "{light:?} {one:?} {other:?}");
            assert!(!home.shows("command-center-light-1"));
            home.shines(arrives);
            let went = home.cx.executor().now() - began;
            home.after(680 - went.as_millis() as u64);
            assert!(home.shows("command-center-light-0"));
            assert!(!home.shows("command-center-told-0"));
            home.after(30);
            assert!(!home.shows("command-center-light-0"));
            assert!(home.shows("command-center-told-0"));
            let says = format!("{writes} to {gets}: {text}");
            assert_eq!(home.latest(), says);
            assert_eq!(home.labels("command-center-arrow"), [says]);
            home.after(6000);
            // Told again, by either end, it is the same one.
            home.writes_away(from, machine, &text, id);
            home.hears_from(to, "other.app", &text, id);
            assert!(!home.shows("command-center-light-0"));
            home.after(500);
            assert!(!home.shows("command-center-told-0"));
        }
    }
    home.quiet_about("Backend");
}

/// S35: with reduced motion it is there at once, and nothing moves.
#[gpui::test]
fn a_message_from_another_machine_is_told_without_motion_too(cx: &mut TestAppContext) {
    let (mut home, _served) = Home::apart(cx);
    home.hears_from(ONE, "box.app", "Hi", Some("m"));
    home.quiet_map();
    home.writes_away(FAR, "laptop.app", "Hi", Some("m"));
    assert!(home.shows(NOTED[0]));
    assert!(!home.shows("command-center-light-0"));
    assert_eq!(home.frames(), 0);
}

/// S35: while one end is known, or when nothing joins both, its card says in
/// words who, with the machine's name, and nothing guesses the other: not by
/// the machine, the text or the title.
#[gpui::test]
fn one_end_alone_is_said_in_words(cx: &mut TestAppContext) {
    let (mut home, _served) = Home::apart(cx);
    home.works(ONE);
    home.works(TWO);
    home.works(FAR);
    home.writes_away(ONE, "box.app", "Hi", Some("m1"));
    home.quiet_map();
    home.says("One, working, A, → Backend · box: Hi");
    assert_eq!(home.latest(), "One to Backend · box: Hi");
    // The same words, and another message.
    home.hears_from(FAR, "laptop.app", "Hi", Some("m2"));
    home.quiet_map();
    home.says("← An agent on laptop: Hi");
    // An older one gives no id to either end.
    home.writes_away(TWO, "box.app", "Old", None);
    home.hears_from(FAR, "laptop.app", "Old", None);
    home.after(100);
    home.quiet_map();
    home.says("Two, working, A, → Backend · box: Old");
    home.says("← An agent on laptop: Old");
}

/// A message that only one end told goes between its card and the box of the
/// other machine, when it is known which one: with its light, its note and its
/// curve. The other end then says which card it was, and nothing is lit again.
#[gpui::test]
fn one_end_alone_goes_to_the_box_of_its_machine(cx: &mut TestAppContext) {
    let (one, far) = ("command-center-card-0", "command-center-card-2");
    for sends in [true, false] {
        let (mut home, _served) = Home::linked(cx);
        home.works(ONE);
        home.works(FAR);
        home.target("command-center-target-0");
        home.moving();
        let (id, says, whole) = match sends {
            true => ("m1", "One to Backend · box: m1", "One to far: m1"),
            false => ("m2", "An agent on box to One: m2", "far to One: m2"),
        };
        match sends {
            true => home.writes_away(ONE, "box.app", id, Some(id)),
            false => home.hears_from(ONE, "box.app", id, Some(id)),
        }
        let (card, there) = (home.bounds(one), home.bounds("command-center-box-1"));
        let light = home.bounds("command-center-light-0").center();
        match sends {
            true => assert!(card.dilate(px(3.)).contains(&light), "{light:?} {card:?}"),
            false => assert!(
                (light.y - there.top()).abs() < px(3.),
                "{light:?} {there:?}"
            ),
        }
        assert_eq!(home.labels("command-center-arrow"), [says]);
        home.joins_the_box(one);
        home.quiet_about(if sends { "→ Backend" } else { "← An agent" });
        home.after(710);
        let got = if sends { there } else { card };
        assert_eq!(home.bounds("command-center-shine-0"), got);
        assert!(home.shows("command-center-told-0"));
        assert_eq!(home.latest(), says);

        match sends {
            true => home.hears_from(FAR, "laptop.app", id, Some(id)),
            false => home.writes_away(FAR, "laptop.app", id, Some(id)),
        }
        assert_eq!(home.labels("command-center-arrow"), [whole]);
        assert!(!home.shows("command-center-light-0"));
        assert!(!home.shows("command-center-told-1"));
        home.after(230);
        let middle = home.bounds("command-center-arrow-0").center();
        let far = home.bounds(far);
        assert!(middle.y > card.top() && middle.y < far.bottom());
        home.after(6500);
        assert!(!home.shows("command-center-told-0"));
        assert_eq!(home.frames(), 0);
    }
    let (mut home, _served) = Home::linked(cx);
    home.works(ONE);
    home.works(FAR);
    // One linked by hand has that name alone, and may be any other; and what
    // the other machine's says of this computer goes to no box.
    home.writes_away(ONE, "box", "By hand", Some("m3"));
    home.says("One, working, A, → Backend · box: By hand");
    home.hears_from(FAR, "laptop.app", "Back", Some("m4"));
    home.says("← An agent on laptop: Back");
    home.quiet_map();
}

/// An `ssh` to a machine of the map goes from the card of the session that
/// runs it to the box of that machine, and says where it goes and nothing else
/// of the command. With reduced motion too, and in one column in words.
#[gpui::test]
fn an_ssh_goes_to_the_box_of_its_machine(cx: &mut TestAppContext) {
    let (mut home, _served) = Home::linked(cx);
    home.works(ONE);
    home.works(FAR);
    home.bash(ONE, "cd app && ssh -p 22 -i my-key me@box 'echo TOKEN'");
    assert!(!home.shows("command-center-arrow-0"), "nothing stays");
    assert!(home.shows(NOTED[0]));
    home.target("command-center-target-0");
    let says = "One to box: ssh me@box";
    assert_eq!(home.labels("command-center-arrow"), [says]);
    assert_eq!(home.latest(), says);
    home.quiet_about("TOKEN");
    home.quiet_about("my-key");
    home.joins_the_box("command-center-card-0");
    assert!(!home.shows("command-center-told-0"), "read in the panel");
    assert!(!home.shows("command-center-light-0"));
    assert_eq!(home.frames(), 0);

    // Again, by any of its exact names: the same line, one light at a time.
    home.moving();
    let names = ["BOX", "box.tail1.ts.net", "100.64.0.2"];
    for name in names {
        let args = json!({"command": format!("ssh {name}")});
        home.calls(ONE, "bash_background", args);
    }
    home.redraw();
    assert!(home.shows("command-center-light-0") && !home.shows("command-center-light-1"));
    let says = "One to box: ssh 100.64.0.2";
    assert_eq!(home.labels("command-center-arrow"), [says]);
    home.after(710);
    let there = home.bounds("command-center-box-1");
    assert_eq!(home.bounds("command-center-shine-0"), there);
    assert!(home.shows("command-center-told-0"));
    home.after(5000);
    home.after(5000);
    assert_eq!(home.frames(), 0);

    home.cx.simulate_resize(size(px(440.), px(2000.)));
    home.redraw();
    home.redraw();
    assert!(!home.shows("command-center-arrow-0"));
    home.says("One, working, A, → box: ssh 100.64.0.2");
}

/// An `ssh` to a machine that isn't known exactly, to the user's own computer
/// or to the one the session is on says nothing, and nor does one of the
/// history.
#[gpui::test]
fn an_ssh_elsewhere_says_nothing(cx: &mut TestAppContext) {
    let (mut home, _served) = Home::linked(cx);
    for to in [
        "bo",
        "box.example.com",
        "box2",
        "100.64.0.3",
        "laptop",
        "100.64.0.1",
        "localhost",
        "\"box\"",
    ] {
        home.bash(ONE, &format!("ssh {to}"));
        assert!(!home.shows("command-center-latest"), "{to}");
    }
    home.bash(FAR, "ssh box");
    assert!(!home.shows("command-center-latest"), "from there");
    home.calls(ONE, "read", json!({"command": "ssh box"}));
    let past = json!([{"role": "assistant", "content": [{"type": "toolCall", "id": "c",
        "name": "bash", "arguments": {"command": "ssh box"}}]}]);
    home.redraw();
    assert!(!home.shows("command-center-latest"), "another tool");
    home.attached_to(ONE, "s1", past);
    home.redraw();
    assert!(!home.shows("command-center-latest"));
    home.quiet_map();
}

/// The ids of sessions as a server gives them.
const NEAR_ID: &str = "e9c823d22aa64f3d";
const NEXT_ID: &str = "0123456789abcdef";

/// S1, S3: an `ssh` that runs something with a session of that machine goes to
/// its card, with a tab here or without one, as any message between the two, and
/// still says only where it goes.
#[gpui::test]
fn an_ssh_goes_to_the_session_it_talks_to(cx: &mut TestAppContext) {
    let (mut home, (served, servers)) = Home::linked(cx);
    home.works(ONE);
    home.works(FAR);
    home.box_lists(&servers[1], &[("far", None), (NEAR_ID, Some("act-near"))]);
    home.target("command-center-target-0");
    home.moving();
    let documented = format!("ssh me@box gentle-shell-server rpc {NEAR_ID}");
    let script = format!(
        "tailscale ssh me@box 'bash -s' <<'S'\npython3 - <<'P'\nimport subprocess\n\
        p = subprocess.Popen(['gentle-shell-server','rpc','{NEAR_ID}'], stdin=-1)\nP\nS"
    );
    let says = "One to far: ssh me@box";
    let goes = |home: &mut Home, command: &str, there: &'static str| {
        home.bash(ONE, command);
        home.shines(there);
        home.after(1000);
        assert!(home.shows("command-center-told-0"));
        home.only_arrow_to(there);
        assert_eq!(home.labels("command-center-arrow"), [says]);
        assert_eq!(home.latest(), says);
        for hidden in ["gentle-shell-server", "rpc", "Popen"] {
            home.quiet_about(hidden);
        }
        home.after(9000);
    };
    goes(&mut home, &documented, NEAR_CARD);
    goes(&mut home, &script, NEAR_CARD);
    // What it writes back answers it.
    home.hears_by(ONE, ("box.app", Some("act-near")), "Done", None);
    home.after(9000);
    home.only_arrow_to("command-center-card-0");
    assert_eq!(home.labels("command-center-arrow"), ["far to One: Done"]);
    home.user_says(ONE, "next");

    let key = SessionKey::Detached {
        machine: served.1.fingerprint.clone(),
        session: NEAR_ID.into(),
    };
    let near = opened(&key, &home.workspace, &mut home.cx);
    home.agents.push(near);
    home.attached_to(FAR + 1, "s5", json!([]));
    home.target("command-center-target-0");
    home.after(9000);
    goes(&mut home, &documented, NEAR_TAB_CARD);
    goes(&mut home, &script, NEAR_TAB_CARD);
}

/// S2: it goes to the box unless it names exactly one session that the machine
/// lists now.
#[gpui::test]
fn an_ssh_that_names_no_exact_session_goes_to_the_box(cx: &mut TestAppContext) {
    let (mut home, (served, servers)) = Home::linked(cx);
    home.works(ONE);
    home.works(FAR);
    home.target("command-center-target-0");
    let mine = json!({"id": NEXT_ID, "title": "Mine", "state": "idle"});
    let mine = json!({"type": "sessions", "sessions": [mine]});
    home.gets_list(&servers[0], &mine);
    let rpc = |id: &str| format!("ssh box gentle-shell-server rpc {id}");
    let boxed = |home: &mut Home, command: &str| {
        home.bash(ONE, command);
        assert_eq!(home.latest(), "One to box: ssh box", "{command}");
        home.joins_the_box("command-center-card-0");
        home.user_says(ONE, "next");
    };
    home.box_lists(&servers[1], &[("far", None), (NEAR_ID, None)]);
    boxed(&mut home, &rpc("ffffffffffffffff"));
    // One of this computer, and one with no `rpc`.
    boxed(&mut home, &rpc(NEXT_ID));
    boxed(&mut home, &format!("ssh box echo {NEAR_ID}"));
    // Two of that machine.
    home.box_lists(
        &servers[1],
        &[("far", None), (NEAR_ID, None), (NEXT_ID, None)],
    );
    let two = format!("{}; gentle-shell-server rpc {NEXT_ID}", rpc(NEAR_ID));
    boxed(&mut home, &two);
    // It closed, and then the machine is out of reach.
    home.box_lists(&servers[1], &[("far", None), (NEXT_ID, None)]);
    boxed(&mut home, &rpc(NEAR_ID));
    let machine = served.1.fingerprint.clone();
    home.cx
        .update(|_, cx| remote::reconnect(&machine, None, &json!({}), cx));
    home.redraw();
    boxed(&mut home, &rpc(NEXT_ID));
}

/// S2: with two in a command, each `ssh` looks only among the sessions of its
/// own machine.
#[gpui::test]
fn each_ssh_goes_to_a_session_of_its_own_machine(cx: &mut TestAppContext) {
    let (mut home, _served) = Home::linked(cx);
    let saved = SavedMachine::over_ssh(&SshAddress::parse("ssh://me@other").unwrap());
    let (app, _server) = std::os::unix::net::UnixStream::pair().unwrap();
    let there = vec![listed(NEAR_ID, Activity::Idle, Some("/srv/app"))];
    home.cx.update(|_, cx| {
        let end = Connection::plain(Stream::Unix(app), "server".into()).unwrap();
        remote::serve_machine(saved, end, &plain::hello(), there, cx);
    });
    home.redraw();
    home.works(ONE);
    home.target("command-center-target-0");
    home.bash(
        ONE,
        &format!("ssh box uptime; ssh other gentle-shell-server rpc {NEAR_ID}"),
    );
    let to_other = format!("One to {NEAR_ID}: ssh other");
    let arrows = home.labels("command-center-arrow");
    assert_eq!(arrows, ["One to box: ssh box", &to_other]);
}

/// Two machines that a destination names are none: it isn't known which.
#[gpui::test]
fn an_ssh_that_two_machines_answer_to_says_nothing(cx: &mut TestAppContext) {
    let (mut home, _served) = Home::linked(cx);
    let saved = SavedMachine::over_ssh(&SshAddress::parse("ssh://other@box").unwrap());
    let (app, _server) = std::os::unix::net::UnixStream::pair().unwrap();
    let there = vec![listed("other", Activity::Idle, Some("/srv/app"))];
    home.cx.update(|_, cx| {
        let end = Connection::plain(Stream::Unix(app), "server".into()).unwrap();
        remote::serve_machine(saved, end, &plain::hello(), there, cx);
    });
    home.redraw();
    assert!(home.shows("command-center-box-2"), "both have their box");
    home.bash(ONE, "ssh box");
    assert!(!home.shows("command-center-latest"));
    home.bash(ONE, "ssh 100.64.0.2");
    assert_eq!(home.latest(), "One to box (me@box): ssh 100.64.0.2");
}

/// A machine with no session has no box to go to.
#[gpui::test]
fn an_ssh_to_a_machine_with_no_box_says_nothing(cx: &mut TestAppContext) {
    let mut home = Home::pair(cx);
    let _served = serve(Vec::new(), Vec::new(), &mut home.cx);
    home.bash(ONE, "ssh me@box");
    assert!(!home.shows("command-center-latest"));
    home.quiet_map();
}

/// S35: what an agent reads later didn't arrive then, and what a conversation
/// brings when it is loaded or attached again is over.
#[gpui::test]
fn what_is_read_later_or_loaded_lights_nothing(cx: &mut TestAppContext) {
    let (mut home, _served) = Home::apart(cx);
    home.works(ONE);
    home.works(FAR);
    let remote = json!({"messageId": "m", "activationId": "a", "machine": "laptop.app",
        "direction": "incoming", "deviceId": "dev_a1b0fe739d9b47a1", "readLater": true});
    let read = json!({"messages": [{"direction": "incoming", "message": "Hi",
        "senderLabel": "agent on laptop.app", "remote": remote}]});
    home.calls(FAR, "intercom_read", json!({}));
    home.gets(FAR, "intercom_read", read);
    home.redraw();
    assert!(!home.shows("command-center-latest"));
    home.writes_away(ONE, "box.app", "Hi", Some("m"));
    home.after(100);
    home.quiet_map();
    let past = json!([{"role": "custom", "customType": "gentle-agents.orchestrator-message",
        "content": "Message", "display": true, "details": {"gentleAgents": {
            "direction": "incoming", "message": "Hi", "senderLabel": "agent on laptop.app",
            "remote": {"messageId": "m", "activationId": "a", "machine": "laptop.app",
                "direction": "incoming", "deviceId": "dev_a1b0fe739d9b47a1"}}}}]);
    home.attached_to(FAR, "s4", past);
    home.redraw();
    home.after(100);
    home.quiet_map();
    assert_eq!(home.latest(), "One to Backend · box: Hi");
}

/// S28: the light goes down the line that joins a session and its subagent,
/// and there it says who and what. Then nothing asks for a frame, and the last
/// message stays written.
#[gpui::test]
fn a_light_goes_with_what_a_session_tells_its_subagent(cx: &mut TestAppContext) {
    let mut home = Home::new(cx);
    home.moving();
    assert_eq!(home.frames(), 0);
    home.calls(
        THREE,
        "subagent_run",
        json!({"agent": "explore", "task": "Look at the parser"}),
    );
    home.redraw();
    assert!(!home.shows("command-center-light-0"), "nobody has it yet");
    home.subagents(THREE, &[("a", "Parser", "completed")]);
    // Its session is a card for it: choosing it.
    home.target("command-center-target-2");
    home.redraw();
    let from = home.bounds("command-center-light-0").center();
    let card = home.bounds("command-center-card-2");
    assert!(
        (from.y - card.bottom()).abs() <= px(1.),
        "{from:?} {card:?}"
    );
    assert!(home.frames() > 0);
    home.after(500);
    let there = home.bounds("command-center-light-0").center();
    let agent = home.bounds("command-center-agent-2-0");
    assert!(there.y > from.y && there.y <= agent.center().y + px(1.));
    assert!(!home.shows("command-center-told-0"));
    home.after(210);
    assert!(!home.shows("command-center-light-0"));
    let shines = home.bounds("command-center-shine-0");
    assert_eq!(shines, home.bounds("command-center-agent-2-0"));
    assert!(home.shows("command-center-told-0"));
    assert_eq!(home.latest(), "Three to Explore: Look at the parser");
    home.after(230);
    assert!(!home.shows("command-center-shine-0"));
    assert!(home.shows("command-center-told-0"), "to be read");
    assert_eq!(home.frames(), 0, "and nothing moves");
    home.after(6000);
    assert!(!home.shows("command-center-told-0"));
    assert_eq!(home.latest(), "Three to Explore: Look at the parser");
    // The last one leads to who got it.
    home.click("command-center-latest");
    home.redraw();
    assert_eq!(home.talks_to(), "Three ↳ Explore");
}

/// Every direction: what the user sends or answers, and what a subagent asks
/// and ends with. With reduced motion it says the same at once, and nothing
/// moves.
#[gpui::test]
fn every_message_is_told_without_motion_too(cx: &mut TestAppContext) {
    let mut home = Home::new(cx);
    home.target("command-center-target-0");
    home.types("fix the build");
    home.keys("enter");
    assert_eq!(home.latest(), "You to One: fix the build");
    assert!(home.shows("command-center-told-0"));
    assert!(!home.shows("command-center-light-0"));
    assert_eq!(home.frames(), 0);

    home.ask(ONE, "o", select(&["Here", "There"]));
    home.keys("escape");
    home.click("command-center-row-1");
    home.click("command-center-option-0");
    assert_eq!(home.latest(), "You to One: Here");

    home.works(THREE);
    home.subagents(THREE, &[("a", "Parser", "running")]);
    let asks = json!({"taskId": "a", "agent": "explore", "kind": "query", "requestId": "q"});
    let text = "Subagent explore asks:\nTask ID: a\nRequest ID: q\nQuestion: Which parser?";
    home.hears(THREE, "gentle-agents.message", text, asks);
    assert_eq!(home.latest(), "Explore to Three: Which parser?");
    home.calls(
        THREE,
        "subagent_reply",
        json!({"task_id": "a", "request_id": "q", "message": "The new one"}),
    );
    home.gets(THREE, "subagent_reply", json!(null));
    assert_eq!(home.latest(), "Three to Explore: The new one");
    let ends = |status: &str| json!({"taskId": "a", "agent": "explore", "status": status});
    let text = "Subagent explore (task a, \"Parser\") finished.\n\nAll 12 pass";
    home.hears(THREE, "gentle-agents.result", text, ends("completed"));
    assert_eq!(home.latest(), "Explore to Three: All 12 pass");
}

/// Nothing comes from a conversation that is loaded, nor again once it
/// reconnects, and a session that only read another told it nothing.
#[gpui::test]
fn history_lights_nothing(cx: &mut TestAppContext) {
    let mut home = Home::pair(cx);
    let args = json!({"task_id": "a", "message": "Go on"});
    let past = json!([
        {"role": "assistant", "content": [{"type": "toolCall", "id": "c",
            "name": "subagent_send_message", "arguments": args}]},
        {"role": "toolResult", "toolCallId": "c", "toolName": "subagent_send_message",
            "content": [{"type": "text", "text": "ok"}]},
        {"role": "custom", "customType": "gentle-agents.result", "content": "All pass",
            "details": {"gentleAgents": {"taskId": "a", "status": "completed"}}},
    ]);
    home.attached_to(THREE, "s3", past);
    home.subagents(THREE, &[("a", "Parser", "completed")]);
    home.calls(
        ONE,
        "orchestrator_consult",
        json!({"recipient_session_id": "s2"}),
    );
    home.gets(
        ONE,
        "orchestrator_consult",
        json!({"senderSessionId": "s1"}),
    );
    // Launched before the connection went, and there after it.
    home.calls(
        TWO,
        "subagent_run",
        json!({"agent": "explore", "task": "Look"}),
    );
    home.attached_to(TWO, "s2", json!([]));
    home.subagents(TWO, &[("b", "Look", "running")]);
    home.redraw();
    assert!(!home.shows("command-center-latest"));
    assert!(!home.shows(NOTED[0]));
}

/// S25: a curve joins the cards of two sessions that wrote to each other while
/// one of them is chosen, and says what. In one column their cards say it.
#[gpui::test]
fn an_arrow_joins_two_sessions_that_wrote(cx: &mut TestAppContext) {
    let mut home = Home::pair(cx);
    assert!(!home.shows("command-center-arrow-0"), "nothing yet");
    home.writes("The memory code is yours", "s2", "m");
    // The other end tells the same.
    let about = json!({"senderSessionId": "s1", "recipientSessionId": "s2",
        "correlationId": "m", "message": "The memory code is yours"});
    home.hears(
        TWO,
        "gentle-agents.orchestrator-message",
        "Session message",
        about,
    );
    home.redraw();
    assert!(!home.shows("command-center-arrow-0"), "nothing stays");
    let notes = [NOTED[0], NOTED[1]].map(|note| home.shows(note));
    assert_eq!(notes, [true, false], "it was one message");
    home.target("command-center-target-2");
    assert!(!home.shows("command-center-arrow-0"), "it isn't Three's");
    home.target("command-center-target-0");
    let (one, two) = (
        home.bounds("command-center-card-0"),
        home.bounds("command-center-card-1"),
    );
    let arrow = home.bounds("command-center-arrow-0");
    assert!(arrow.left() >= one.right() && arrow.right() <= two.left());
    assert!(!home.shows("command-center-arrow-1"));
    assert_eq!(
        home.labels("command-center-arrow"),
        ["One to Two: The memory code is yours"]
    );
    home.after(7000);
    assert!(home.shows("command-center-arrow-0"), "it stays");
    // A new session gets its name later.
    home.titled(ONE, "First");
    assert_eq!(home.latest(), "First to Two: The memory code is yours");
    home.titled(ONE, "One");

    home.cx.simulate_resize(size(px(440.), px(2000.)));
    home.redraw();
    home.redraw();
    assert!(!home.shows("command-center-arrow-0"));
    home.says("One, idle, A, → Two: The memory code is yours");
    home.says("Two, idle, A, ← One: The memory code is yours");
}

/// The head of an arrow, where it is drawn up to.
const TIPS: [&str; 2] = ["command-center-arrow-tip-0", "command-center-arrow-tip-1"];

impl Home {
    /// The head of the arrow `n` is at the edge of the card `card`.
    #[track_caller]
    fn tip_at(&mut self, n: usize, card: &'static str) {
        let (tip, card) = (self.bounds(TIPS[n]).origin, self.bounds(card));
        assert!(card.dilate(px(3.)).contains(&tip), "{tip:?} {card:?}");
    }
}

/// S2: as a session is chosen its arrows grow together from who wrote to who
/// got it, and then nothing asks for a frame. Drawing the map again, or
/// choosing that one again, begins nothing; choosing another one does.
#[gpui::test]
fn arrows_grow_as_their_session_is_chosen(cx: &mut TestAppContext) {
    let mut home = Home::all(cx);
    let (one, two) = ("command-center-card-0", "command-center-card-1");
    home.writes("Main is green", "s2", "m1");
    home.writes("Main is green", "s3", "m2");
    home.after(9000);
    home.target("command-center-target-0");
    home.tip_at(0, one);
    home.tip_at(1, one);
    let mut says = home.labels("command-center-arrow");
    says.sort();
    let all = ["One to Three: Main is green", "One to Two: Main is green"];
    assert_eq!(says, all, "from the start");
    let mut was = TIPS.map(|tip| home.bounds(tip).left());
    for _ in 0..3 {
        home.after(40);
        let now = TIPS.map(|tip| home.bounds(tip).left());
        assert!(now[0] > was[0] && now[1] > was[1], "{was:?} {now:?}");
        was = now;
    }
    home.after(200);
    home.tip_at(0, two);
    home.tip_at(1, "command-center-card-2");
    home.after(500);
    assert_eq!(home.frames(), 0);

    home.target("command-center-target-0");
    home.tip_at(0, two);
    home.wheel("command-center-map-rows", -30.);
    home.tip_at(0, two);
    home.target("command-center-target-1");
    home.tip_at(0, one);
    assert!(!home.shows(TIPS[1]));
    home.after(330);
    home.tip_at(0, two);
    home.after(500);
    assert_eq!(home.frames(), 0);
}

/// S2: one that comes while its session is chosen grows the same way, and
/// another message that way leaves it as it is.
#[gpui::test]
fn an_arrow_grows_as_its_message_comes(cx: &mut TestAppContext) {
    let mut home = Home::all(cx).with_one_chosen("command-center-target-0");
    let (one, two) = ("command-center-card-0", "command-center-card-1");
    home.is_told(ONE, "s2", "Ready?");
    home.tip_at(0, two);
    home.after(60);
    let tip = home.bounds(TIPS[0]).left();
    assert!(tip > home.bounds(one).right() && tip < home.bounds(two).left());
    home.after(270);
    home.tip_at(0, one);
    home.writes("Yes", "s2", "m1");
    home.tip_at(0, one);
    home.after(330);
    home.tip_at(0, two);
    home.writes("Go on", "s2", "m2");
    home.tip_at(0, two);
    home.after(9000);
    home.after(500);
    assert_eq!(home.frames(), 0);
}

/// S2: with reduced motion they are whole at once.
#[gpui::test]
fn arrows_are_whole_at_once_without_motion(cx: &mut TestAppContext) {
    let mut home = Home::pair(cx);
    home.writes("Hi", "s2", "m1");
    home.target("command-center-target-0");
    home.tip_at(0, "command-center-card-1");
    assert_eq!(home.frames(), 0);
}

/// S3: a message of the user begins another exchange as the conversation of the
/// session has it, wherever it was written, and not as it is sent from here.
#[gpui::test]
fn a_message_begins_an_exchange_as_its_conversation_has_it(cx: &mut TestAppContext) {
    let mut home = Home::pair(cx);
    let hears = |home: &mut Home, text: &str| home.user_says(ONE, text);
    let arrow = "command-center-arrow-0";
    home.target("command-center-target-0");
    home.writes("Before", "s2", "m1");
    home.types("tell Two");
    home.keys("enter");
    home.redraw();
    assert_eq!(home.latest(), "You to One: tell Two");
    assert!(home.shows(arrow), "it may wait for its turn");
    hears(&mut home, "tell Two");
    assert!(!home.shows(arrow));
    home.writes("Hi", "s2", "m2");
    assert!(home.shows(arrow));
    // It wakes itself, and its history comes again.
    let wakes = "[System-generated Gentle Agents notification, not written by the user] \
        Subagent output was delivered to this session above. Review it and continue.";
    assert!(gentle_core::transcript::is_agent_wake(wakes));
    hears(&mut home, wakes);
    let past = json!([{"role": "user", "content": "before"}]);
    home.attached_to(ONE, "s1", past);
    home.redraw();
    assert!(home.shows(arrow));

    hears(&mut home, "tell Two");
    assert!(!home.shows(arrow), "the same words, there");
    assert_eq!(home.latest(), "One to Two: Hi");
    home.target("command-center-target-1");
    assert!(home.shows(arrow), "it is still the last one of Two");
}

/// S3: a command that is no message begins no exchange, and two that waited and
/// enter as one begin one.
#[gpui::test]
fn only_what_enters_the_conversation_begins_an_exchange(cx: &mut TestAppContext) {
    let mut home = Home::pair(cx);
    let arrow = "command-center-arrow-0";
    home.target("command-center-target-0");
    home.writes("Before", "s2", "m1");
    for text in ["/history extra", "look at this", "ok"] {
        home.types(text);
        home.keys("enter");
        home.redraw();
        assert_eq!(home.message(), "", "it was sent");
        assert!(home.shows(arrow), "{text}");
    }
    home.user_says(ONE, "look at this\n\nok");
    assert!(!home.shows(arrow));
    home.writes("Hi", "s2", "m2");
    assert!(home.shows(arrow));
    home.user_says(ONE, "ok");
    assert!(!home.shows(arrow), "nothing is left of the two");
}

impl Home {
    /// The machine `box` lists these sessions, by their id, with what linked
    /// machines call each one, when its server says it.
    fn box_lists(&mut self, server: &Connection, sessions: &[(&str, Option<&str>)]) {
        let sessions = sessions.iter().map(|(id, activation)| {
            // All called the same.
            let mut listed = json!({"id": id, "title": "far", "cwd": "/srv/app", "state": "idle"});
            if let Some(activation) = activation {
                listed["activationId"] = json!(activation);
            }
            listed
        });
        let sessions: Vec<Value> = sessions.collect();
        self.gets_list(server, &json!({"type": "sessions", "sessions": sessions}));
        self.redraw();
    }

    /// The only arrow goes to the edge of the card `card`.
    #[track_caller]
    fn only_arrow_to(&mut self, card: &'static str) {
        self.tip_at(0, card);
        assert!(!self.shows("command-center-arrow-1"));
    }
}

/// The cards of the machine `box`'s sessions, in [`Home::linked`]; the second
/// one has no tab, after THREE's, and then it does.
const FAR_CARD: &str = "command-center-card-2";
const NEAR_CARD: &str = "command-center-card-4";
const NEAR_TAB_CARD: &str = "command-center-card-3";

/// S1: a message to a session of another machine goes to its card, loaded or
/// not, as soon as one end tells it, and one from there comes from its card:
/// by what its machine calls it, never by its title.
#[gpui::test]
fn a_message_goes_to_the_exact_session_of_its_machine(cx: &mut TestAppContext) {
    let (mut home, (_served, servers)) = Home::linked(cx);
    home.works(ONE);
    home.works(FAR);
    home.box_lists(
        &servers[1],
        &[("far", Some("act-far")), ("near", Some("act-near"))],
    );
    home.target("command-center-target-0");
    home.moving();
    let one = "command-center-card-0";
    for (activation, there) in [("act-near", NEAR_CARD), ("act-far", FAR_CARD)] {
        let id = Some(activation);
        home.writes_to(ONE, ("box.app", activation), "Go", id);
        home.shines(there);
        home.after(1000);
        home.only_arrow_to(there);
        assert_eq!(home.labels("command-center-arrow"), ["One to far: Go"]);
        // The other end tells the same one.
        home.after(9000);
        if there == FAR_CARD {
            home.hears_from(FAR, "laptop.app", "Go", id);
            assert!(!home.shows("command-center-light-0"));
            home.only_arrow_to(there);
        }
        home.after(500);
        home.hears_by(ONE, ("box.app", Some(activation)), "Done", None);
        let (light, card) = (home.bounds("command-center-light-0"), home.bounds(there));
        assert!(card.dilate(px(3.)).contains(&light.center()));
        home.shines(one);
        home.after(1000);
        home.only_arrow_to(one);
        assert_eq!(home.labels("command-center-arrow"), ["far to One: Done"]);
        home.after(9000);
        home.user_says(ONE, "next");
    }
    // One of this computer too, which its own server lists.
    let mine = json!({"id": "mine", "title": "Mine", "state": "idle", "activationId": "act-mine"});
    home.gets_list(
        &servers[0],
        &json!({"type": "sessions", "sessions": [mine]}),
    );
    home.redraw();
    home.writes_to(FAR, ("laptop.app", "act-mine"), "Back", Some("back"));
    assert!(home.shows("command-center-light-0"));
    assert_eq!(home.latest(), "far to Mine: Back");
}

/// S1: the box stands for one that can't be told: its server says nothing of
/// it, as an older one, or it isn't there, or calls it another thing since it
/// restarted.
#[gpui::test]
fn a_session_that_cannot_be_told_is_its_box(cx: &mut TestAppContext) {
    let (mut home, (_served, servers)) = Home::linked(cx);
    home.works(ONE);
    home.works(FAR);
    home.target("command-center-target-0");
    let one = "command-center-card-0";
    let boxed = |home: &mut Home, activation: &str| {
        home.writes_to(ONE, ("box.app", activation), "Go", None);
        home.joins_the_box(one);
        home.user_says(ONE, "next");
        home.hears_by(ONE, ("box.app", Some(activation)), "Go", None);
        home.joins_the_box(one);
        home.user_says(ONE, "next");
    };
    home.box_lists(&servers[1], &[("far", None), ("near", None)]);
    boxed(&mut home, "act-far");
    home.box_lists(&servers[1], &[("far", Some("act-far")), ("near", None)]);
    boxed(&mut home, "act-near");
    home.hears_by(ONE, ("box.app", None), "Go", None);
    home.joins_the_box(one);
    home.user_says(ONE, "next");
    home.writes_to(ONE, ("box.app", "act-far"), "Go", None);
    home.only_arrow_to(FAR_CARD);
    home.user_says(ONE, "next");
    // It restarted.
    home.box_lists(&servers[1], &[("far", Some("act-new")), ("near", None)]);
    boxed(&mut home, "act-far");
    home.writes_to(ONE, ("box.app", "act-new"), "Go", None);
    home.only_arrow_to(FAR_CARD);
    home.user_says(ONE, "next");
    // It closed.
    home.box_lists(&servers[1], &[("near", None)]);
    boxed(&mut home, "act-new");
}

/// S1: one with no tab that gets one keeps its arrows.
#[gpui::test]
fn arrows_follow_a_session_to_its_new_tab(cx: &mut TestAppContext) {
    let (mut home, (served, servers)) = Home::linked(cx);
    home.works(ONE);
    home.works(FAR);
    home.box_lists(&servers[1], &[("far", None), ("near", Some("act-near"))]);
    home.writes_to(ONE, ("box.app", "act-near"), "Go", Some("m"));
    let key = SessionKey::Detached {
        machine: served.1.fingerprint.clone(),
        session: "near".into(),
    };
    let near = opened(&key, &home.workspace, &mut home.cx);
    home.agents.push(near);
    home.attached_to(FAR + 1, "s5", json!([]));
    home.target("command-center-target-0");
    home.only_arrow_to(NEAR_TAB_CARD);
    home.target("command-center-target-3");
    home.only_arrow_to(NEAR_TAB_CARD);
    // Its own end is the same message.
    home.hears_from(FAR + 1, "laptop.app", "Go", Some("m"));
    home.only_arrow_to(NEAR_TAB_CARD);
    assert_eq!(home.labels("command-center-arrow"), ["One to far: Go"]);
}

/// S3: a notice to nine has nine arrows while who sent it is chosen, also to
/// the ones that only have a card for it. For another one, only the last six
/// pairs keep theirs.
#[gpui::test]
fn a_notice_to_nine_has_nine_arrows(cx: &mut TestAppContext) {
    let (mut home, (_served, servers)) = Home::linked(cx);
    let nine: Vec<_> = (0..9)
        .map(|n| (format!("s{n}"), format!("act-{n}")))
        .collect();
    let asleep = nine.iter().map(|(id, activation)| {
        json!({"id": id, "title": id, "cwd": "/srv/app", "state": "idle", "hibernated": true,
            "activationId": activation})
    });
    let list = json!({"type": "sessions", "sessions": asleep.collect::<Vec<_>>()});
    home.gets_list(&servers[1], &list);
    home.redraw();
    for (id, activation) in &nine {
        home.writes_to(ONE, ("box.app", activation), "Main is green", Some(id));
    }
    home.target("command-center-target-0");
    let mut says = home.labels("command-center-arrow");
    says.sort();
    let all = nine
        .iter()
        .map(|(id, _)| format!("One to {id}: Main is green"));
    assert_eq!(says, all.collect::<Vec<_>>());
    home.after(9000);
    let cards = |home: &mut Home| home.heard().matches(", asleep, ").count();
    let with_one = cards(&mut home);
    home.target("command-center-target-1");
    home.after(9000);
    assert_eq!(with_one - cards(&mut home), 3);
    assert!(!home.shows("command-center-arrow-0"));
}

/// S3: what was sent from here to a session begins its exchange in its next tab
/// too, chosen or not as it opens, when the one it had closed with its agent
/// running.
#[gpui::test]
fn a_message_enters_in_the_next_tab_of_its_session(cx: &mut TestAppContext) {
    for chosen in [true, false] {
        let (mut home, served) = Home::apart(cx);
        home.works(ONE);
        home.back(FAR);
        home.attached_to(FAR, "s4", json!([]));
        let writes = |home: &mut Home, id: &str| {
            home.writes_away(FAR, "laptop.app", "Hi", Some(id));
            home.hears_from(ONE, "box.app", "Hi", Some(id));
        };
        writes(&mut home, "m1");
        home.chooses("far");
        home.types("tell One");
        home.keys("enter");
        home.redraw();
        let arrow = "command-center-arrow-0";
        assert!(home.shows(arrow), "it waits for its turn");

        home.click("command-center-close-session");
        home.answered(|home| home.click("remote-close-leave"));
        home.agents.pop();
        if !chosen {
            home.chooses("One");
        }
        home.opens_far(&served);
        home.chooses("far");
        assert!(home.shows(arrow), "{chosen}");
        home.user_says(FAR, "tell One");
        assert!(!home.shows(arrow), "{chosen}");
        writes(&mut home, "m2");
        assert!(home.shows(arrow), "{chosen}");
    }
}

/// S3: a message that its agent refuses begins no exchange, and one it takes
/// begins one.
#[gpui::test]
fn a_refused_message_begins_no_exchange(cx: &mut TestAppContext) {
    let mut home = Home::pair(cx);
    home.answering(ONE, "go on with the tests");
    home.target("command-center-target-0");
    home.types("go on");
    home.keys("enter");
    home.settles();
    home.user_says(ONE, "go on");
    home.writes("Hi", "s2", "m1");
    let arrow = "command-center-arrow-0";
    assert!(home.shows(arrow));
    home.types("go on with the tests");
    home.keys("enter");
    home.settles();
    assert_eq!(home.message(), "go on with the tests", "it came back");
    assert!(home.shows(arrow));
    home.user_says(ONE, "go on");
    assert!(!home.shows(arrow));
}

/// Who isn't on the map gets no arrow and no light: the one that is says it.
#[gpui::test]
fn a_session_says_what_it_told_one_that_is_not_here(cx: &mut TestAppContext) {
    let mut home = Home::pair(cx);
    home.works(ONE);
    home.writes("Tell me when it ends", "s9", "m");
    assert!(!home.shows("command-center-arrow-0"));
    assert!(!home.shows(NOTED[0]));
    home.says("One, working, A, → Far away: Tell me when it ends");
    assert_eq!(home.latest(), "One to Far away: Tell me when it ends");
}

/// With 40 quiet sessions and nothing told, the screen asks for no frame, and
/// a light moves nothing the user looks at.
#[gpui::test]
fn a_quiet_map_asks_for_no_frames(cx: &mut TestAppContext) {
    let mut home = Home::with_quiet(cx, 40);
    home.moving();
    let line = home.bounds("command-center-fold-here");
    home.unfold();
    // Even when the frames of what unfolds don't come.
    home.after(5000);
    assert_eq!(home.bounds("command-center-fold-here"), line);
    home.frames();
    assert_eq!(home.frames(), 0);
    home.cx.simulate_resize(size(px(1500.), px(600.)));
    home.wheel("command-center-map-rows", -200.);
    let at = home.bounds("command-center-pill-30");
    home.hears(
        THREE,
        "gentle-agents.orchestrator-message",
        "Session message",
        json!({"senderSessionId": "s9", "correlationId": "m", "message": "Hi"}),
    );
    home.after(100);
    assert_eq!(home.bounds("command-center-pill-30"), at);
}

/// S42: the note grows out of who gets the message as the light arrives, is
/// read as long as before, and only then leaves, little by little.
#[gpui::test]
fn a_note_comes_in_and_goes_out(cx: &mut TestAppContext) {
    let mut home = Home::pair(cx);
    home.works(ONE);
    home.works(TWO);
    home.moving();
    home = home.with_one_chosen(THREE_CHOSEN);
    let note = "command-center-told-0";
    home.writes("Take the memory code", "s2", "m");
    home.after(710);
    let (card, comes) = (home.bounds("command-center-card-1"), home.bounds(note));
    assert!(comes.bottom() <= card.top());
    home.after(60);
    let grows = home.bounds(note);
    assert!(grows.size.height > comes.size.height);
    assert_eq!(grows.bottom(), comes.bottom(), "out of the card");
    home.after(200);
    let whole = home.bounds(note);
    assert!(whole.size.height > grows.size.height);
    assert_eq!(home.frames(), 0, "to be read");
    // The trail is over, and STAYS isn't.
    home.after(5700);
    assert_eq!((home.bounds(note), home.frames()), (whole, 0));
    home.after(100);
    assert!(home.frames() > 0, "it goes");
    let goes = home.bounds(note);
    assert!(goes.size.height < whole.size.height && goes.bottom() == whole.bottom());
    home.after(230);
    assert!(!home.shows(note));
    assert_eq!(home.frames(), 0);
}

/// S42: another message for the same one changes what the note says, which
/// neither goes nor comes again, even when its time was over on the way.
#[gpui::test]
fn a_note_that_is_replaced_does_not_blink(cx: &mut TestAppContext) {
    for wait in [980, 6200] {
        let mut home = Home::pair(cx);
        home.works(ONE);
        home.works(TWO);
        home.moving();
        home = home.with_one_chosen(THREE_CHOSEN);
        home.writes("First", "s2", "m1");
        home.after(wait);
        let note = home.bounds("command-center-told-0");
        home.writes("Second", "s2", "m2");
        for _ in 0..18 {
            home.after(40);
            assert_eq!(home.bounds("command-center-told-0"), note, "{wait}");
            assert!(!home.shows("command-center-told-1"), "{wait}");
        }
        home.after(5900);
        assert!(home.shows("command-center-told-0"), "{wait}: to be read");
        home.after(400);
        assert!(!home.shows("command-center-told-0"), "{wait}");
        assert_eq!(home.frames(), 0);
    }
}

/// S42: what a message brings makes its room little by little: the cards of
/// who wrote it and who got it, and the line under the map. The arrow it
/// takes the place of leaves as the new one comes. With reduced motion all
/// of it is there at once.
#[gpui::test]
fn what_a_message_brings_does_not_jump(cx: &mut TestAppContext) {
    for calm in [true, false] {
        let mut home = Home::pair(cx);
        // Both are folded until then.
        let _served = home.no_room();
        if !calm {
            home.moving();
        }
        let parts = ["command-center-box-0", "command-center-map-rows"];
        let tall = |home: &mut Home| parts.map(|part| home.bounds(part).size.height);
        home.point_at("command-center-message");
        let before = tall(&mut home);
        home.writes("The memory code is yours", "s2", "m1");
        let at_first = tall(&mut home);
        assert_eq!(home.frames() == 0, calm);
        home.after(60);
        let going = tall(&mut home);
        home.after(5000);
        let after = tall(&mut home);
        assert!(after[0] > before[0] && after[1] < before[1]);
        if calm {
            assert_eq!((at_first, going), (after, after));
        } else {
            assert_eq!(at_first, before);
            assert!(before[0] < going[0] && going[0] < after[0]);
            assert!(before[1] > going[1] && going[1] > after[1]);
        }
        home.target("command-center-target-0");
        home.after(5000);
        let gone = "command-center-arrow-gone";
        assert!(!home.shows(gone));
        let about = json!({"messageId": "m2", "senderSessionId": "s2",
            "recipientSessionId": "s1", "message": "Thanks"});
        home.calls(
            TWO,
            "orchestrator_send_message",
            json!({"message": "Thanks"}),
        );
        home.gets(TWO, "orchestrator_send_message", about);
        home.redraw();
        assert_eq!(home.shows(gone), !calm);
        assert!(home.shows("command-center-arrow-0"));
        home.after(230);
        assert!(!home.shows(gone) && home.shows("command-center-arrow-0"));
        home.after(5000);
        assert_eq!(home.frames(), 0);
    }
}

/// ONE writes `text` to TWO, to THREE and to one that isn't there.
fn to_all(home: &mut Home, text: &str) {
    for to in ["s2", "s3", "s9"] {
        home.writes(text, to, &format!("{text} {to}"));
    }
}

impl Home {
    /// [`Self::pair`] with THREE as "s3", all at work.
    fn all(cx: &mut TestAppContext) -> Self {
        let mut home = Self::pair(cx);
        home.attached_to(THREE, "s3", json!([]));
        home.titled(THREE, "Three");
        for n in [ONE, TWO, THREE] {
            home.works(n);
        }
        home.moving();
        home
    }

    /// The panel has a session, so what they say goes over the cards.
    fn with_one_chosen(mut self, choice: &'static str) -> Self {
        self.target(choice);
        self.after(5000);
        self
    }

    /// `n`'s session hears `text` from the one with that id.
    fn is_told(&mut self, n: usize, from: &str, text: &str) {
        let about = json!({"senderSessionId": from, "recipientSessionId": "s1",
            "correlationId": text, "message": text});
        let kind = "gentle-agents.orchestrator-message";
        self.hears(n, kind, "Session message", about);
        self.redraw();
    }

    /// The first note is over the card `card`.
    #[track_caller]
    fn note_over(&mut self, card: &'static str) {
        let (note, card) = (self.bounds("command-center-told-0"), self.bounds(card));
        let apart = note.center().x - card.center().x;
        assert!(apart.abs() < px(1.), "{note:?} {card:?}");
        assert!(note.bottom() <= card.top() && note.bottom() > card.top() - px(6.));
    }
}

/// S6: the trail stays where the light went with nothing moving, and then
/// clears; with reduced motion it is there and goes at once.
#[gpui::test]
fn a_light_leaves_a_trail(cx: &mut TestAppContext) {
    let mut home = Home::all(cx).with_one_chosen(THREE_CHOSEN);
    let trail = "command-center-trail-0";
    assert!(!home.shows(trail));
    home.writes("Hi", "s2", "m1");
    home.after(400);
    assert!(home.shows(trail) && home.shows("command-center-light-0"));
    home.after(600);
    assert!(home.shows(trail) && !home.shows("command-center-light-0"));
    assert_eq!(home.frames(), 0, "it only stays");
    home.after(1050);
    assert_eq!(home.frames(), 0);
    home.after(100);
    assert!(home.frames() > 0 && home.shows(trail), "it clears");
    home.after(900);
    assert!(!home.shows(trail));
    assert_eq!(home.frames(), 0);

    home.cx.update(|_, cx| cx.set_reduce_motion(true));
    home.after(9000);
    home.writes("Again", "s2", "m2");
    assert!(home.shows(trail) && !home.shows("command-center-light-0"));
    assert_eq!(home.frames(), 0);
    home.after(2090);
    assert!(home.shows(trail));
    home.after(20);
    assert!(!home.shows(trail) && home.shows("command-center-told-0"));
    assert_eq!(home.frames(), 0);
}

/// S7: a note has up to three lines of its message, also with nothing to break
/// it by.
#[gpui::test]
fn a_note_has_three_lines_at_most(cx: &mut TestAppContext) {
    let mut home = Home::all(cx).with_one_chosen(THREE_CHOSEN);
    let note = "command-center-told-0";
    let words = "The memory code is yours ".repeat(12);
    let whole = "x".repeat(400);
    for (n, (text, tall)) in [("Hi", 40.), (&words, 72.), (&whole, 72.)]
        .into_iter()
        .enumerate()
    {
        home.writes(text, "s2", &format!("m{n}"));
        home.after(1000);
        if tall == 40. {
            home.note_over("command-center-card-1");
        } else {
            // Over the first row there is only room for a line.
            let card = home.bounds("command-center-card-1");
            assert_eq!(home.bounds(note).top(), card.bottom() + px(4.));
        }
        let (at, says) = (home.bounds(note), home.bounds("command-center-told-text-0"));
        assert_eq!(at.size, size(px(236.), px(tall)), "{text}");
        assert!(says.left() >= at.left() && says.right() <= at.right());
        assert!(says.top() >= at.top() && says.bottom() <= at.bottom());
        assert_eq!(says.size.height, px(tall - 24.), "{text}");
        home.after(8000);
        assert!(!home.shows(note));
    }
}

/// S7: the note stays while the pointer is on it, and asks for nothing. The
/// map under it still turns, and nothing under it is chosen.
#[gpui::test]
fn a_note_stays_under_the_pointer(cx: &mut TestAppContext) {
    let mut home = Home::all(cx).with_one_chosen(THREE_CHOSEN);
    let note = "command-center-told-0";
    home.writes("Hi", "s2", "m1");
    home.after(1000);
    home.point_at(note);
    home.after(20_000);
    assert!(home.shows(note));
    assert_eq!(home.frames(), 0);
    home.point_at("command-center-message");
    assert!(home.shows(note) && home.frames() > 0, "it goes");
    home.after(230);
    assert!(!home.shows(note));
    assert_eq!(home.frames(), 0);

    // Over the map's rows, the wheel is still the map's.
    home.cx.simulate_resize(size(px(1500.), px(330.)));
    home.after(1000);
    home.writes("Again", "s2", "m2");
    home.after(1000);
    let card = home.bounds("command-center-card-1").top();
    home.wheel(note, -30.);
    assert!(home.bounds("command-center-card-1").top() < card);
}

/// S7: choosing a note chooses whose panel has its whole message: who wrote
/// it, or who got it when it is an answer.
#[gpui::test]
fn a_note_leads_to_its_whole_message(cx: &mut TestAppContext) {
    let mut home = Home::all(cx).with_one_chosen(THREE_CHOSEN);
    let note = "command-center-told-0";
    let call = |id: &str, to: &str| {
        let args = json!({"recipient_session_id": to, "message": "Main is green", "reason": "r"});
        let about = json!({"messageId": id, "senderSessionId": "s1", "recipientSessionId": to,
            "message": "Main is green"});
        [
            json!({"role": "assistant", "content": [{"type": "toolCall", "id": id,
                "name": "orchestrator_send_message", "arguments": args}]}),
            json!({"role": "toolResult", "toolCallId": id,
                "toolName": "orchestrator_send_message",
                "content": [{"type": "text", "text": "ok"}],
                "details": {"gentleAgents": about}}),
        ]
    };
    home.attached_to(ONE, "s1", call("c", "s2").to_vec().into());
    home.titled(ONE, "One");
    home.works(ONE);
    home.writes("Main is green", "s2", "m");
    home.after(1000);
    home.note_over("command-center-card-1");
    home.click(note);
    home.redraw();
    assert_eq!(home.talks_to(), "One");
    home.says("Main is green");
    home.target("command-center-target-2");
    home.is_told(ONE, "s2", "On it");
    home.after(8000);
    home.is_told(ONE, "s2", "Done");
    home.after(1000);
    home.note_over("command-center-card-0");
    home.click(note);
    home.redraw();
    assert_eq!(home.talks_to(), "One");
    home.says("Done");
}

/// S8: what goes to many has a light for each one at once, and one note, over
/// who wrote it, that says how many got it; each answer takes its place.
#[gpui::test]
fn a_notice_to_many_has_one_note(cx: &mut TestAppContext) {
    let mut home = Home::all(cx).with_one_chosen(THREE_CHOSEN);
    let note = "command-center-told-0";
    to_all(&mut home, "Main is green");
    for light in ["command-center-light-0", "command-center-light-1"] {
        assert!(home.shows(light), "{light}");
    }
    home.after(100);
    home.note_over("command-center-card-0");
    home.after(650);
    assert!(
        !home.shows("command-center-told-1"),
        "the others only shine"
    );
    let told = home.bounds(note);
    home.after(4000);
    assert_eq!(home.bounds(note), told);

    home.is_told(ONE, "s2", "On it");
    home.after(1000);
    home.note_over("command-center-card-0");
    assert!(!home.shows("command-center-told-1"));
    assert_eq!(home.latest(), "Two to One: On it");
    home.after(8000);
    assert!(!home.shows(note));
    assert_eq!(home.frames(), 0);
}

/// S8: seconds apart too: the first one has its note over who gets it, and the
/// next one takes it to who writes.
#[gpui::test]
fn a_note_goes_to_who_writes_with_the_second_one(cx: &mut TestAppContext) {
    let mut home = Home::all(cx).with_one_chosen(THREE_CHOSEN);
    home.writes("Main is green", "s2", "m1");
    home.after(3000);
    home.note_over("command-center-card-1");
    home.writes("Main is green", "s3", "m2");
    assert!(home.shows("command-center-light-0"), "it leaves at once");
    home.after(1000);
    home.note_over("command-center-card-0");
    assert!(!home.shows("command-center-told-1"));
}

/// S10: with nobody chosen the notes are in the panel, under all it says and
/// not over the cards, the newest on top: one for the notice and one for each
/// answer. None moves what is over it.
#[gpui::test]
fn notes_go_to_the_panel_with_nobody_chosen(cx: &mut TestAppContext) {
    let mut home = Home::all(cx);
    home.ask(THREE, "o", select(&["Here", "There"]));
    home.after(1000);
    let above = ["command-center-row-1", "command-center-hint"];
    let there = |home: &mut Home| above.map(|part| home.bounds(part));
    let before = there(&mut home);
    home.writes("Main is green", "s2", "m1");
    home.after(720);
    assert_eq!(there(&mut home), before);
    let comes = home.bounds(NOTED[0]);
    home.after(400);
    let first = home.bounds(NOTED[0]);
    assert!(comes.size.height < first.size.height, "little by little");
    assert_eq!(comes.top(), first.top());
    assert!(first.top() >= before[1].bottom());
    let panel = home.bounds("command-center-panel");
    assert!(first.bottom() < panel.bottom(), "inside its box");
    assert_eq!(
        (first.left(), first.right()),
        (panel.left() + px(13.), panel.right() - px(15.))
    );

    home.writes("Main is green", "s3", "m2");
    home.after(1000);
    assert_eq!(home.bounds(NOTED[0]), first, "the same one counts them");
    assert!(!home.shows(NOTED[1]));
    home.is_told(ONE, "s2", "On it");
    home.is_told(ONE, "s3", "Me too");
    home.after(1000);
    let all = NOTED.map(|note| home.bounds(note));
    assert_eq!(all[0].top(), first.top());
    assert!(all[0].bottom() <= all[1].top() && all[1].bottom() <= all[2].top());
    assert!(!home.shows("command-center-told-0"));
    assert_eq!(there(&mut home), before);
    // The notice is read first, and the ones over it stay.
    home.after(5100);
    home.after(230);
    assert_eq!(home.bounds(NOTED[1]), all[1]);
    assert!(!home.shows(NOTED[2]));
    home.after(8000);
    assert!(!home.shows(NOTED[0]));
    assert_eq!(home.frames(), 0);
    assert_eq!(there(&mut home), before);
}

/// S10: a note in the panel has all the text of its letter, also with nothing
/// to break it by.
#[gpui::test]
fn a_note_in_the_panel_has_all_its_text(cx: &mut TestAppContext) {
    let mut home = Home::all(cx);
    let mut tall = Vec::new();
    for (n, text) in ["Hi".into(), "The code is yours ".repeat(8), "x".repeat(400)]
        .iter()
        .enumerate()
    {
        home.writes(text, "s2", &format!("m{n}"));
        home.after(1200);
        let (at, says) = (
            home.bounds(NOTED[0]),
            home.bounds("command-center-noted-text-0"),
        );
        assert!(says.left() >= at.left() && says.right() <= at.right());
        assert!(
            says.top() >= at.top() && says.bottom() <= at.bottom(),
            "{says:?} {at:?}"
        );
        tall.push(says.size.height);
        home.after(8000);
    }
    assert!(tall[0] < tall[1] && tall[0] < tall[2], "{tall:?}");
}

/// S10: a note in the panel stays while the pointer is on it, and goes as the
/// pointer leaves with nothing else asking for it.
#[gpui::test]
fn a_note_in_the_panel_stays_under_the_pointer(cx: &mut TestAppContext) {
    let mut home = Home::all(cx);
    home.writes("Hi", "s2", "m1");
    home.after(1200);
    home.point_at(NOTED[0]);
    home.after(20_000);
    assert!(home.shows(NOTED[0]));
    assert_eq!(home.frames(), 0);
    let away = home.bounds("command-center-message").center();
    home.cx.update(|window, cx| window.simulate_next_frame(cx));
    home.cx
        .simulate_mouse_move(away, None::<gpui_kit::MouseButton>, Modifiers::none());
    let asked = home.cx.update(|window, cx| window.simulate_next_frame(cx));
    assert!(asked > 0, "it goes by itself");
    home.after(230);
    assert!(!home.shows(NOTED[0]));
    assert_eq!(home.frames(), 0);
}

/// S10: choosing a note in the panel chooses whose panel has its message.
/// The panel is that one's then, and what was there isn't said again over the
/// cards; what comes next is.
#[gpui::test]
fn choosing_a_note_in_the_panel_opens_its_session(cx: &mut TestAppContext) {
    let mut home = Home::all(cx);
    home.writes("Hi", "s2", "m1");
    home.after(1200);
    home.click(NOTED[0]);
    home.redraw();
    assert_eq!(home.talks_to(), "One");
    assert!(!home.shows(NOTED[0]) && !home.shows("command-center-told-0"));
    home.writes("Again", "s2", "m2");
    home.after(1000);
    assert!(!home.shows(NOTED[0]));
    home.note_over("command-center-card-1");
    home.click("command-center-see-all");
    home.redraw();
    assert!(!home.shows(NOTED[0]) && !home.shows("command-center-told-0"));
}

/// S10: with no panel beside the map the note is over the card.
#[gpui::test]
fn in_one_column_a_note_is_over_its_card(cx: &mut TestAppContext) {
    let mut home = Home::all(cx);
    home.cx.simulate_resize(size(px(800.), px(1600.)));
    home.after(1000);
    home.writes("Hi", "s2", "m1");
    home.after(1200);
    assert!(home.shows("command-center-told-0") && !home.shows(NOTED[0]));
}

/// S10: the notes there is no room for in the panel leave, the oldest first,
/// and the newest one is always there. With reduced motion all is at once.
#[gpui::test]
fn the_panel_has_the_notes_that_fit(cx: &mut TestAppContext) {
    let mut home = Home::all(cx);
    home.cx.update(|_, cx| cx.set_reduce_motion(true));
    home.cx.simulate_resize(size(px(1500.), px(506.)));
    home.redraw();
    home.redraw();
    let hint = home.bounds("command-center-hint");
    for (n, from) in ["s2", "s3", "s2", "s3", "s2", "s3"].iter().enumerate() {
        home.is_told(ONE, from, &format!("Answer {n}"));
        home.after(950);
    }
    let bottom = home.bounds("command-center").bottom();
    assert!(home.shows(NOTED[0]) && home.shows(NOTED[1]));
    let mut shown = Vec::new();
    for note in [
        NOTED[0],
        NOTED[1],
        NOTED[2],
        "command-center-noted-3",
        "command-center-noted-4",
    ] {
        if home.shows(note) {
            shown.push(home.bounds(note));
        }
    }
    assert!(shown.len() < 5, "{shown:?}");
    assert!(shown.iter().all(|at| at.bottom() <= bottom), "{shown:?}");
    assert_eq!(home.bounds("command-center-hint"), hint);
    assert_eq!(home.frames(), 0);
}

/// A session of Claude is written to by the id Claude knows it by, until its
/// tab shows another one.
#[gpui::test]
fn claudes_sessions_are_known_by_claudes_own_id(cx: &mut TestAppContext) {
    let mut home = Home::pair(cx);
    let state = json!({"sessionId": "s2", "nativeSessionId": "n2"});
    let snapshot = json!({"type": SNAPSHOT, "messages": [], "state": state});
    home.feed(TWO, [event(snapshot)]);
    let mut writes = |id: &str| {
        let args = json!({"to": "Two", "message": "Go on"});
        home.calls(ONE, "SendMessage", args);
        let about = json!({"messageId": id, "recipientSessionId": "n2", "recipientLabel": "Far"});
        home.gets(ONE, "SendMessage", about);
        let last = home.latest();
        home.attached_to(TWO, "s7", json!([]));
        last
    };
    let (known, gone) = (writes("m1"), writes("m2"));
    assert!(known.contains("Two") && !known.contains("Far"), "{known}");
    assert!(gone.contains("Far"), "{gone}");
}

/// Two of Claude's sessions have the same name, so who wrote can't tell which
/// one got it: that one does, whichever tells it first.
#[gpui::test]
fn who_got_it_says_what_who_wrote_could_not(cx: &mut TestAppContext) {
    let mut home = Home::pair(cx);
    // The line is drawn for the one chosen.
    home.target("command-center-target-0");
    for (n, (id, writes_first)) in [("m1", true), ("m2", false)].into_iter().enumerate() {
        let text = format!("Go on {n}");
        let wrote = |home: &mut Home| {
            home.calls(ONE, "SendMessage", json!({"to": "Twins", "message": text}));
            let about = json!({"messageId": id, "recipientSessionId": "Twins",
                "recipientLabel": "Twins"});
            home.gets(ONE, "SendMessage", about);
        };
        let got = |home: &mut Home| {
            let about = json!({"correlationId": id, "senderSessionId": "s1", "message": text});
            home.hears(TWO, "gentle-agents.orchestrator-message", &text, about);
        };
        if writes_first {
            wrote(&mut home);
            let last = home.latest();
            assert!(last.contains("Twins"), "{last}");
            got(&mut home);
        } else {
            got(&mut home);
            wrote(&mut home);
        }
        let last = home.latest();
        assert!(last.contains("Two") && last.contains(&text), "{last}");
        assert!(!last.contains("Twins"), "{last}");
        assert!(home.shows("command-center-arrow-0"));
        assert!(!home.shows("command-center-arrow-1"));
    }
}

/// An app opened on a folder shows a tab first: what its sessions told each
/// other before the Command center was ever opened is there when it is. So is
/// what one that came after the first message got.
#[gpui::test]
fn what_was_told_before_it_was_ever_opened_has_its_arrow(cx: &mut TestAppContext) {
    let mut home = Home::pair(cx);
    home.at_tab(11);
    home.workspace
        .update(&mut home.cx, |ws, _| ws.command_center = None);
    home.writes("The memory code is yours", "s2", "m1");
    let there = vec![listed("far", Activity::Idle, Some("/srv/app"))];
    let served = serve(Vec::new(), there, &mut home.cx);
    let key = SessionKey::Detached {
        machine: served.1.fingerprint.clone(),
        session: "far".into(),
    };
    let far = act(&home.workspace, &mut home.cx, |ws, window, cx| {
        ws.open_by_key(&key, window, cx);
        ws.active_session().unwrap()
    });
    home.agents.push(far);
    home.attached_to(FAR, "s4", json!([]));
    home.writes("The docs are yours", "s4", "m2");
    let shown = home
        .workspace
        .read_with(&home.cx, |ws, _| ws.home.is_some());
    assert!(!shown, "the tab is still shown");
    home.back_home();
    home.target("command-center-target-0");
    assert_eq!(home.latest(), "One to far: The docs are yours");
    assert!(home.shows("command-center-arrow-0"));
    assert!(home.shows("command-center-arrow-1"));
}
