//! What the sessions, their subagents and the user tell each other: S28, a
//! light for each message, and S25, arrows between the sessions that wrote to
//! each other.

use pi_rpc::remote::SNAPSHOT;
use pi_rpc::remote::relay::Activity;

use super::super::super::SessionKey;
use super::super::super::all_sessions::tests::{Served, listed, opened, serve};
use super::*;

/// The agent of the machine `box`'s session, after [`Home::apart`].
pub(super) const FAR: usize = 3;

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
    fn hears(&mut self, n: usize, kind: &str, text: &str, about: Value) {
        let message = json!({"role": "custom", "customType": kind, "content": text,
            "details": {"gentleAgents": about}});
        self.feed(
            n,
            [event(json!({"type": "message_end", "message": message}))],
        );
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
        let key = SessionKey::Detached {
            machine: served.1.fingerprint.clone(),
            session: "far".into(),
        };
        let far = opened(&key, &home.workspace, &mut home.cx);
        home.agents.push(far);
        home.attached_to(FAR, "s4", json!([]));
        (home, served)
    }

    /// The end of a message that `n`'s session writes to the machine
    /// `to`'s, as its Gentle Shell tells it: known by `id` there too, or not
    /// with an older one.
    fn writes_away(&mut self, n: usize, to: &str, text: &str, id: Option<&str>) {
        let tool = "orchestrator_send_message";
        let recipient = format!("{to}/f39a7540-c744-4154-93b5-1621613b58b3");
        let args = json!({"recipient_session_id": recipient, "message": text, "reason": "r"});
        self.calls(n, tool, args);
        let about = json!({"messageId": id.unwrap_or("only-here"), "senderSessionId": "s",
            "recipientSessionId": recipient, "state": "accepted", "message": text, "reason": "r",
            "senderLabel": "", "recipientLabel": format!("{to} / Backend"),
            "remote": {"messageId": id, "activationId": "f39a7540-c744-4154-93b5-1621613b58b3",
                "machine": to, "direction": "outgoing"}});
        self.gets(n, tool, about);
        self.redraw();
    }

    /// The other end of it, in the conversation of `n`'s session, which
    /// trusts the machine `from`.
    fn hears_from(&mut self, n: usize, from: &str, text: &str, id: Option<&str>) {
        let about = json!({"recipientSessionId": "s", "recipientLabel": "",
            "direction": "incoming", "message": text, "senderLabel": format!("agent on {from}"),
            "remote": {"messageId": id, "activationId": "f39a7540-c744-4154-93b5-1621613b58b3",
                "machine": from, "direction": "incoming", "deviceId": "dev_a1b0fe739d9b47a1"}});
        let text = "Message from an agent on another of the user's machines, not the user: …";
        self.hears(n, "gentle-agents.orchestrator-message", text, about);
        self.redraw();
    }

    fn quiet_map(&mut self) {
        for part in [
            "command-center-light-0",
            "command-center-told-0",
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
            let light = home.bounds("command-center-light-0").center();
            let near =
                |card: &gpui_kit::Bounds<gpui_kit::Pixels>| card.dilate(px(3.)).contains(&light);
            assert!(near(&one) && !near(&other), "{light:?} {one:?} {other:?}");
            assert!(!home.shows("command-center-light-1"));
            home.after(400);
            assert!(home.shows("command-center-light-0"));
            assert!(!home.shows("command-center-told-0"));
            home.after(30);
            assert!(!home.shows("command-center-light-0"));
            assert_eq!(home.bounds("command-center-shine-0"), other);
            assert!(home.shows("command-center-told-0"));
            let says = format!("{writes} to {gets}: {text}");
            assert_eq!(home.latest(), says);
            assert_eq!(home.labels("command-center-arrow"), [says]);
            home.after(3000);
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
    assert!(home.shows("command-center-told-0"));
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
    home.after(300);
    let there = home.bounds("command-center-light-0").center();
    let agent = home.bounds("command-center-agent-2-0");
    assert!(there.y > from.y && there.y <= agent.center().y + px(1.));
    assert!(!home.shows("command-center-told-0"));
    home.after(130);
    assert!(!home.shows("command-center-light-0"));
    let shines = home.bounds("command-center-shine-0");
    assert_eq!(shines, home.bounds("command-center-agent-2-0"));
    assert!(home.shows("command-center-told-0"));
    assert_eq!(home.latest(), "Three to Explore: Look at the parser");
    home.after(230);
    assert!(!home.shows("command-center-shine-0"));
    assert!(home.shows("command-center-told-0"), "to be read");
    assert_eq!(home.frames(), 0, "and nothing moves");
    home.after(2400);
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
    assert!(!home.shows("command-center-told-0"));
}

/// S25: an arrow joins the cards of two sessions that wrote to each other, and
/// says what. In one column their cards say it.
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
    assert!(home.bounds("command-center-told-0").bottom() <= two.top());
    home.after(3000);
    assert!(!home.shows("command-center-told-0"), "it was one message");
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

/// Who isn't on the map gets no arrow and no light: the one that is says it.
#[gpui::test]
fn a_session_says_what_it_told_one_that_is_not_here(cx: &mut TestAppContext) {
    let mut home = Home::pair(cx);
    home.works(ONE);
    home.writes("Tell me when it ends", "s9", "m");
    assert!(!home.shows("command-center-arrow-0"));
    assert!(!home.shows("command-center-told-0"));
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
    let note = "command-center-told-0";
    home.writes("Take the memory code", "s2", "m");
    home.after(430);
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
    // SHOWN after it left.
    home.after(2000);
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
    for wait in [700, 2500] {
        let mut home = Home::pair(cx);
        home.works(ONE);
        home.works(TWO);
        home.moving();
        home.writes("First", "s2", "m1");
        home.after(wait);
        let note = home.bounds("command-center-told-0");
        home.writes("Second", "s2", "m2");
        for _ in 0..18 {
            home.after(40);
            assert_eq!(home.bounds("command-center-told-0"), note, "{wait}");
            assert!(!home.shows("command-center-told-1"), "{wait}");
        }
        home.after(1900);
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
