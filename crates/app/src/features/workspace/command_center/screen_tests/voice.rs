//! S6: dictating the message. The voice is a session's, which tells the
//! screen what it hears; its agent is asked as Gentle Shell is.

use gentle_core::remote_machines::THIS_MACHINE;
use gpui_kit::component::WindowExt as _;
use pi_rpc::remote::plain;
use pi_rpc::remote::relay::{Activity, Agent};

use super::super::super::all_sessions::tests::{listed, serve};
use super::attaching::{UNREAD, images};
use super::traffic::FAR;
use super::*;
use crate::features::session::ToggleVoice;
use crate::features::session::view_tests::voice::{
    accepted, answered, event as told, final_event, partial_event, refused, status,
};

const NONE: &str = "To dictate, open a session on this computer that offers voice.";
const LOST: &str = "The dictation ended: the session it used stopped";

impl Home {
    /// `n`'s Gentle Shell offers dictation, with its model installed or not.
    pub(super) fn offers_voice(&mut self, n: usize, installed: bool) {
        let agent = self.agents[n].clone();
        self.cx
            .update(|_, cx| agent.update(cx, |agent, _| agent.offer_voice(installed)));
        self.voice_tells(n, told(2, status(installed, false, false)));
    }

    /// What `n`'s Gentle Shell was asked and hasn't answered.
    fn asked_voice(&mut self, n: usize) -> Option<(String, &'static str)> {
        let agent = self.agents[n].clone();
        self.cx
            .update(|_, cx| agent.update(cx, |agent, _| agent.asked_desktop()))
    }

    /// `n`'s Gentle Shell was asked `method`, and takes it.
    #[track_caller]
    pub(super) fn takes_voice(&mut self, n: usize, method: &str) {
        let (id, asked) = self.asked_voice(n).expect("a request");
        assert_eq!(asked, method);
        self.voice_tells(n, accepted(&id));
    }

    /// `n`'s Gentle Shell was asked `method`, refuses it with `code`, and
    /// tells what its voice is at, which it is asked next.
    #[track_caller]
    fn refuses_voice(&mut self, n: usize, method: &str, code: &str, then: Value) {
        let (id, asked) = self.asked_voice(n).expect("a request");
        assert_eq!(asked, method);
        self.voice_tells(n, refused(&id, code));
        let (id, asked) = self.asked_voice(n).expect("a request");
        assert_eq!(asked, "voice_status");
        self.voice_tells(n, answered(&id, then));
    }

    fn voice_tells(&mut self, n: usize, told: UiRequest) {
        self.feed(n, [Incoming::Ui(told)]);
        self.redraw();
    }

    pub(super) fn partial(&mut self, n: usize, seq: u64, text: &str) {
        self.voice_tells(n, partial_event(seq, text));
    }

    /// The whole text, which ends it.
    pub(super) fn whole(&mut self, n: usize, seq: u64, text: &str) {
        self.voice_tells(n, final_event(seq, text));
    }

    /// Press the button: `n`'s microphone opens, with its event `seq`.
    #[track_caller]
    pub(super) fn records(&mut self, n: usize, seq: u64) {
        self.click("voice-button");
        self.redraw();
        assert!(self.shows("voice-starting"));
        self.takes_voice(n, "voice_start");
        self.voice_tells(n, told(seq, status(true, true, false)));
        assert!(self.shows("voice-recording-pulse"));
    }

    fn unanswered_start(&mut self) -> String {
        self.click("voice-button");
        assert_eq!(self.asked_voice(ONE).unwrap().1, "voice_start");
        self.cx.executor().advance_clock(Duration::from_secs(11));
        self.cx.run_until_parked();
        let (id, method) = self.asked_voice(ONE).expect("reconcile after timeout");
        assert_eq!(method, "voice_status");
        id
    }

    #[track_caller]
    fn escape_during_start_recovery(&mut self) {
        self.types("mine");
        let id = self.unanswered_start();
        self.keys("escape");
        self.voice_tells(ONE, answered(&id, status(true, true, false)));
        self.takes_voice(ONE, "voice_cancel");
        assert_eq!(self.asked_voice(ONE), None);
        assert!(self.sent(ONE, 0).is_empty());
        assert!(self.sent(TWO, 0).is_empty());
    }

    fn native(&mut self, agent: Agent) {
        let session = self.agents[TWO].clone();
        self.cx
            .update(|_, cx| session.update(cx, |s, _| s.run_by(Some(agent))));
        self.cx.update(|window, cx| {
            window.activate_window();
            cx.bind_keys([gpui_kit::KeyBinding::new(
                "ctrl-shift-space",
                ToggleVoice,
                Some(crate::features::session::CONTEXT),
            )]);
        });
        self.at_tab(12);
        self.redraw();
    }

    fn dismiss_close_notice(&mut self) {
        // The two-line tab-close notification can cover the mic button.
        self.cx.update(|window, cx| window.clear_notifications(cx));
        self.cx.executor().advance_clock(Duration::from_secs(1));
        self.redraw();
    }

    fn composer(&self, n: usize) -> String {
        self.agents[n].read_with(&self.cx, |agent, cx| {
            agent.composer().read(cx).value().to_string()
        })
    }
}

#[gpui::test]
fn native_composers_borrow_only_the_microphone(cx: &mut TestAppContext) {
    for agent in [Agent::Claude, Agent::Antigravity] {
        let mut home = Home::new(cx);
        home.native(agent);
        assert!(!home.shows("voice-button"));
        home.offers_voice(ONE, true);
        home.back_home();
        home.target("command-center-target-1");
        home.records(ONE, 3);
        home.whole(ONE, 4, "center");
        assert_eq!(home.message(), "center");
        home.at_tab(12);
        home.types("mine ");
        assert_eq!(home.composer(TWO), "mine ");
        assert!(home.shows("voice-button"), "{agent:?} composer");
        home.records(ONE, 5);
        home.partial(ONE, 6, "hello");
        assert_eq!(home.composer(TWO), "mine hello");
        home.back_home();
        home.says("A session is already dictating.");
        home.click("voice-button");
        assert_eq!(home.asked_voice(ONE), None);
        home.whole(ONE, 7, "hello there");
        assert_eq!(home.message(), "center");
        assert_eq!(home.composer(TWO), "mine hello there");
        assert_eq!(home.composer(ONE), "");
        home.at_tab(12);
        home.records(ONE, 8);
        home.partial(ONE, 9, "oops");
        home.keys("escape");
        home.whole(ONE, 10, "oops!");
        home.takes_voice(ONE, "voice_cancel");
        assert_eq!(home.composer(TWO), "mine hello there");
        home.keys("ctrl-shift-space");
        home.takes_voice(ONE, "voice_start");
        home.voice_tells(ONE, told(11, status(true, true, false)));
        home.keys("enter");
        home.takes_voice(ONE, "voice_stop");
        home.whole(ONE, 12, "friend");
        assert_eq!(home.sent(TWO, 1), [json!("mine hello there friend")]);
        assert!(home.sent(ONE, 0).is_empty());
        assert_eq!(home.composer(ONE), "");
    }
}

#[gpui::test]
fn native_start_timeout_keeps_a_recovered_microphone_cancellable(cx: &mut TestAppContext) {
    for agent in [Agent::Claude, Agent::Antigravity] {
        let mut home = Home::new(cx);
        home.offers_voice(ONE, true);
        home.native(agent);
        home.types("mine ");
        let id = home.unanswered_start();
        if agent == Agent::Antigravity {
            // Another click while the outcome is unknown must not queue a start.
            home.click("voice-button");
        }
        home.voice_tells(ONE, answered(&id, status(true, true, false)));
        assert!(home.shows("voice-recording-pulse"));
        home.partial(ONE, 3, "heard");
        assert_eq!(home.composer(TWO), "mine heard");
        home.keys("escape");
        home.takes_voice(ONE, "voice_cancel");
        home.whole(ONE, 4, "late");
        assert_eq!(home.composer(TWO), "mine ");
        assert_eq!(home.composer(ONE), "");
        assert!(home.sent(TWO, 0).is_empty());
        assert!(home.sent(ONE, 0).is_empty());
    }
}

#[gpui::test]
fn native_escape_during_start_recovery(cx: &mut TestAppContext) {
    for agent in [Agent::Claude, Agent::Antigravity] {
        let mut home = Home::new(cx);
        home.offers_voice(ONE, true);
        home.native(agent);
        home.escape_during_start_recovery();
        home.whole(ONE, 3, "late");
        assert_eq!(home.composer(TWO), "mine");
        assert_eq!(home.composer(ONE), "");
    }
}

#[gpui::test]
fn own_escape_during_start_recovery(cx: &mut TestAppContext) {
    let mut home = Home::new(cx);
    home.offers_voice(ONE, true);
    home.at_tab(11);
    home.escape_during_start_recovery();
    assert_eq!(home.composer(ONE), "mine");
}

#[gpui::test]
fn center_escape_during_start_recovery(cx: &mut TestAppContext) {
    let mut home = Home::new(cx);
    home.offers_voice(ONE, true);
    home.target("command-center-target-1");
    let to = home.talks_to();
    home.escape_during_start_recovery();
    assert_eq!((home.message(), home.talks_to()), ("mine".into(), to));
    assert_eq!(home.composer(ONE), "");
}

#[gpui::test]
fn a_failed_start_read_keeps_the_native_destination(cx: &mut TestAppContext) {
    let mut home = Home::new(cx);
    home.offers_voice(ONE, true);
    home.native(Agent::Claude);
    home.types("mine ");
    let id = home.unanswered_start();
    home.voice_tells(ONE, refused(&id, "internal"));
    assert_eq!(home.asked_voice(ONE), None);
    home.keys("ctrl-shift-space");
    let (retry, method) = home.asked_voice(ONE).expect("manual retry");
    assert_eq!(method, "voice_status");
    home.voice_tells(ONE, answered(&retry, status(true, true, false)));
    home.whole(ONE, 3, "heard");
    assert_eq!(home.composer(TWO), "mine heard");
    assert_eq!(home.composer(ONE), "");
}

#[gpui::test]
fn an_idle_start_read_keeps_the_native_microphone_cancellable(cx: &mut TestAppContext) {
    let mut home = Home::new(cx);
    home.offers_voice(ONE, true);
    home.native(Agent::Antigravity);
    home.types("mine");
    let id = home.unanswered_start();
    home.voice_tells(ONE, answered(&id, status(true, false, false)));
    assert_eq!(home.asked_voice(ONE), None);
    home.keys("escape");
    home.takes_voice(ONE, "voice_cancel");
    home.whole(ONE, 3, "late");
    assert_eq!(home.composer(TWO), "mine");
    assert_eq!(home.composer(ONE), "");
}

#[gpui::test]
fn a_native_composer_cannot_claim_an_unanswered_start(cx: &mut TestAppContext) {
    for center in [false, true] {
        let mut home = Home::new(cx);
        home.offers_voice(ONE, true);
        if !center {
            home.at_tab(11);
        }
        let id = home.unanswered_start();
        home.native(Agent::Claude);
        assert!(!home.shows("voice-button"));
        home.keys("ctrl-shift-space");
        // A hidden Center closes an open mic, but still takes its final.
        home.voice_tells(ONE, answered(&id, status(true, false, true)));
        home.whole(ONE, 3, "original");
        assert_eq!(home.composer(TWO), "");
        assert_eq!(home.composer(ONE), if center { "" } else { "original" });
        home.back_home();
        assert_eq!(home.message(), if center { "original" } else { "" });
    }
}

#[gpui::test]
fn a_refused_native_start_releases_the_microphone(cx: &mut TestAppContext) {
    let mut home = Home::new(cx);
    home.offers_voice(ONE, true);
    home.native(Agent::Claude);
    home.types("mine");
    home.click("voice-button");
    home.refuses_voice(ONE, "voice_start", "internal", status(true, false, false));
    assert_eq!(home.asked_voice(ONE), None);
    home.back_home();
    home.records(ONE, 3);
    home.whole(ONE, 4, "center");
    assert_eq!(home.message(), "center");
    assert_eq!(home.composer(TWO), "mine");
    assert_eq!(home.composer(ONE), "");
}

#[gpui::test]
fn center_cannot_repeat_a_native_install_awaiting_acknowledgement(cx: &mut TestAppContext) {
    let mut home = Home::new(cx);
    home.offers_voice(ONE, false);
    home.native(Agent::Claude);
    home.click("voice-button");
    home.redraw();
    home.click("voice-install-confirm");
    home.back_home();
    home.click("voice-button");
    home.redraw();
    assert!(!home.shows("voice-install-confirm"));
    let (id, method) = home.asked_voice(ONE).unwrap();
    assert_eq!(method, "voice_install");
    home.voice_tells(ONE, answered(&id, json!({"started": true})));
    home.voice_tells(ONE, told(3, status(true, false, false)));
    home.records(ONE, 4);
    home.whole(ONE, 5, "center");
    assert_eq!(home.message(), "center");
    assert_eq!(home.composer(TWO), "");
}

#[gpui::test]
fn native_composer_needs_consent_and_releases_voice_on_close(cx: &mut TestAppContext) {
    let mut home = Home::new(cx);
    home.offers_voice(ONE, false);
    home.native(Agent::Antigravity);
    home.click("voice-button");
    home.redraw();
    home.click("voice-install-cancel");
    assert_eq!(home.asked_voice(ONE), None);
    home.click("voice-button");
    home.redraw();
    home.click("voice-install-confirm");
    let (id, method) = home.asked_voice(ONE).unwrap();
    assert_eq!(method, "voice_install");
    home.voice_tells(ONE, answered(&id, json!({"started": true})));
    home.voice_tells(ONE, told(3, status(true, false, false)));
    home.records(ONE, 4);
    act(&home.workspace, &mut home.cx, |ws, window, cx| {
        ws.close_tab_now(1, window, cx);
    });
    home.takes_voice(ONE, "voice_cancel");
    home.back_home();
    home.dismiss_close_notice();
    home.records(ONE, 5);
    home.whole(ONE, 6, "here");
    assert_eq!(home.message(), "here");
    assert_eq!(home.composer(TWO), "");
}

#[gpui::test]
fn closing_during_start_reconciliation_cancels_even_a_silent_mic(cx: &mut TestAppContext) {
    let mut home = Home::new(cx);
    home.offers_voice(ONE, true);
    home.native(Agent::Claude);
    let id = home.unanswered_start();
    act(&home.workspace, &mut home.cx, |ws, window, cx| {
        ws.close_tab_now(1, window, cx);
    });
    home.voice_tells(ONE, answered(&id, status(true, true, false)));
    home.takes_voice(ONE, "voice_cancel");
    assert_eq!(home.asked_voice(ONE), None);
    assert_eq!(home.composer(ONE), "");
}

#[gpui::test]
fn closing_a_native_composer_keeps_a_refused_cancel_out_of_the_lender(cx: &mut TestAppContext) {
    let mut home = Home::new(cx);
    home.offers_voice(ONE, true);
    home.native(Agent::Claude);
    home.records(ONE, 3);
    act(&home.workspace, &mut home.cx, |ws, window, cx| {
        ws.close_tab_now(1, window, cx);
    });
    home.refuses_voice(ONE, "voice_cancel", "internal", status(true, true, false));
    assert_eq!(home.asked_voice(ONE), None);
    home.partial(ONE, 4, "still live");
    home.partial(ONE, 5, "still live here");
    assert_eq!(home.composer(ONE), "");
    home.takes_voice(ONE, "voice_cancel");
    assert_eq!(home.asked_voice(ONE), None);
    assert!(!home.shows("voice-recording-pulse"));
    assert_eq!(home.composer(ONE), "");
}

#[gpui::test]
fn native_stop_and_send_receive_the_final_after_idle(cx: &mut TestAppContext) {
    for agent in [Agent::Antigravity, Agent::Claude] {
        for send in [false, true] {
            let mut home = Home::new(cx);
            home.offers_voice(ONE, true);
            home.native(agent);
            home.types("mine ");
            home.records(ONE, 3);
            home.partial(ONE, 4, "hello");
            assert_eq!(home.composer(TWO), "mine hello");
            home.click(if send { "send" } else { "voice-button" });
            home.takes_voice(ONE, "voice_stop");
            home.voice_tells(ONE, told(5, status(true, false, true)));
            home.voice_tells(ONE, told(6, status(true, false, false)));
            if send {
                // Repeated send while the final decode is still outstanding.
                home.click("send");
            }
            assert_eq!(home.composer(TWO), "mine hello");
            assert!(home.sent(TWO, 0).is_empty());
            home.whole(ONE, 7, "hello there");
            assert_eq!(home.composer(ONE), "");
            assert!(home.sent(ONE, 0).is_empty());
            if send {
                assert_eq!(home.sent(TWO, 1), [json!("mine hello there")]);
                assert_eq!(home.composer(TWO), "");
            } else {
                assert_eq!(home.composer(TWO), "mine hello there");
                assert!(home.sent(TWO, 0).is_empty());
            }
        }
    }
}

#[gpui::test]
fn an_idle_status_read_does_not_end_a_native_decode(cx: &mut TestAppContext) {
    let mut home = Home::new(cx);
    home.offers_voice(ONE, true);
    home.native(Agent::Claude);
    home.types("mine ");
    home.records(ONE, 3);
    home.partial(ONE, 4, "hello");
    home.click("send");
    // The decode overtakes the stop reply and its reconciliation read.
    home.voice_tells(ONE, told(5, status(true, false, true)));
    home.refuses_voice(ONE, "voice_stop", "internal", status(true, false, false));
    assert_eq!(home.composer(TWO), "mine hello");
    assert!(home.sent(TWO, 0).is_empty());
    home.whole(ONE, 6, "hello there");
    assert_eq!(home.sent(TWO, 1), [json!("mine hello there")]);
    assert_eq!(home.composer(ONE), "");
    assert!(home.sent(ONE, 0).is_empty());
}

#[gpui::test]
fn center_send_waits_for_the_final_across_idle(cx: &mut TestAppContext) {
    let mut home = Home::new(cx);
    home.offers_voice(ONE, true);
    home.target("command-center-target-1");
    home.records(ONE, 3);
    home.partial(ONE, 4, "ship");
    home.keys("enter");
    home.takes_voice(ONE, "voice_stop");
    home.voice_tells(ONE, told(5, status(true, false, true)));
    home.voice_tells(ONE, told(6, status(true, false, false)));
    home.keys("enter");
    assert!(home.sent(TWO, 0).is_empty());
    assert_eq!(home.message(), "ship");
    home.whole(ONE, 7, "ship it");
    assert_eq!(home.sent(TWO, 1), [json!("ship it")]);
    assert!(home.message().is_empty());
    assert!(home.sent(ONE, 0).is_empty());
}

#[gpui::test]
fn a_native_composer_cannot_borrow_a_pending_decode(cx: &mut TestAppContext) {
    for center in [false, true] {
        let mut home = Home::new(cx);
        home.offers_voice(ONE, true);
        if !center {
            home.at_tab(11);
        }
        home.records(ONE, 3);
        home.click("voice-button");
        home.takes_voice(ONE, "voice_stop");
        home.voice_tells(ONE, told(4, status(true, false, true)));
        home.voice_tells(ONE, told(5, status(true, false, false)));
        home.native(Agent::Antigravity);
        home.keys("ctrl-shift-space");
        assert_eq!(home.asked_voice(ONE), None);
        home.whole(ONE, 6, "original");
        assert_eq!(home.composer(TWO), "");
        assert_eq!(home.composer(ONE), if center { "" } else { "original" });
        home.records(ONE, 7);
        home.whole(ONE, 8, "next");
        assert_eq!(home.composer(TWO), "next");
        home.back_home();
        assert_eq!(home.message(), if center { "original" } else { "" });
    }
}

#[gpui::test]
fn another_take_cannot_claim_a_native_decode_after_idle(cx: &mut TestAppContext) {
    let mut home = Home::new(cx);
    home.offers_voice(ONE, true);
    home.native(Agent::Antigravity);
    home.records(ONE, 3);
    home.partial(ONE, 4, "mine");
    home.click("voice-button");
    home.takes_voice(ONE, "voice_stop");
    home.voice_tells(ONE, told(5, status(true, false, true)));
    home.voice_tells(ONE, told(6, status(true, false, false)));
    home.at_tab(11);
    home.click("voice-button");
    home.whole(ONE, 7, "mine alone");
    assert_eq!(home.composer(ONE), "");
    assert_eq!(home.composer(TWO), "mine alone");
    assert_eq!(home.asked_voice(ONE), None);
}

#[gpui::test]
fn a_native_send_ends_with_the_take_even_without_a_transcript(cx: &mut TestAppContext) {
    let mut home = Home::new(cx);
    home.offers_voice(ONE, true);
    home.native(Agent::Claude);
    home.records(ONE, 3);
    home.keys("enter");
    home.takes_voice(ONE, "voice_stop");
    home.voice_tells(ONE, told(4, status(true, false, false)));
    home.records(ONE, 5);
    home.whole(ONE, 6, "not sent");
    assert!(home.sent(TWO, 0).is_empty());
    assert_eq!(home.composer(TWO), "not sent");
    assert_eq!(home.composer(ONE), "");
}

#[gpui::test]
fn native_composer_never_switches_a_take_to_another_machine(cx: &mut TestAppContext) {
    let (mut home, _served) = Home::apart(cx);
    home.back(FAR);
    home.offers_voice(FAR, true);
    home.native(Agent::Claude);
    assert!(!home.shows("voice-button"));
    home.cx.dispatch_action(ToggleVoice);
    assert_eq!(home.asked_voice(FAR), None);
    home.offers_voice(ONE, true);
    assert!(
        home.shows("voice-button"),
        "the local peer became available"
    );
    home.records(ONE, 3);
    home.partial(ONE, 4, "keep");
    home.keys("enter");
    home.takes_voice(ONE, "voice_stop");
    home.feed(ONE, [Incoming::Exited(Some(1))]);
    home.redraw();
    assert!(!home.shows("voice-button"));
    assert_eq!(home.composer(TWO), "keep");
    assert_eq!(home.asked_voice(FAR), None);
    assert!(home.sent(TWO, 0).is_empty());
}

/// It writes where the caret is, each time instead of what it had written,
/// and sends nothing. The composer of the session that listens gets none.
#[gpui::test]
fn dictating_writes_the_message(cx: &mut TestAppContext) {
    let mut home = Home::new(cx);
    home.offers_voice(ONE, true);
    home.types("note: ");
    home.records(ONE, 3);
    home.partial(ONE, 4, "hello wor");
    assert_eq!(home.message(), "note: hello wor");
    home.partial(ONE, 5, "hello world and");
    assert_eq!(home.message(), "note: hello world and");
    home.click("voice-button");
    home.takes_voice(ONE, "voice_stop");
    assert!(!home.shows("voice-recording-pulse"));
    home.whole(ONE, 6, "Hello, world.");
    assert_eq!(home.message(), "note: Hello, world.");
    // The keyboard stayed in the field.
    home.types(" Bye");
    assert_eq!(home.message(), "note: Hello, world. Bye");
    assert_eq!(home.composer(ONE), "");
    assert!(home.sent(ONE, 0).is_empty());
    assert_eq!((home.tabs(), home.started.get()), (3, 0));
}

/// What the user corrects stays while it goes on, and what was recognized
/// stays when its whole text never comes.
#[gpui::test]
fn a_correction_and_a_failure_lose_nothing(cx: &mut TestAppContext) {
    let mut home = Home::new(cx);
    home.offers_voice(ONE, true);
    home.types("note:");
    home.records(ONE, 3);
    home.partial(ONE, 4, "hello");
    home.keys("backspace");
    home.types("a");
    home.partial(ONE, 5, "hello world");
    assert_eq!(home.message(), "note: hella world");
    home.click("voice-button");
    home.takes_voice(ONE, "voice_stop");
    let mut failed = status(true, false, false);
    failed["error"] = json!("decode_failed");
    home.voice_tells(ONE, told(6, failed));
    assert_eq!(home.message(), "note: hella world");
}

/// The shortcut does the same as the button.
#[gpui::test]
fn the_shortcut_dictates(cx: &mut TestAppContext) {
    let mut home = Home::new(cx);
    home.offers_voice(ONE, true);
    home.cx.dispatch_action(ToggleVoice);
    home.takes_voice(ONE, "voice_start");
    home.voice_tells(ONE, told(3, status(true, true, false)));
    home.cx.dispatch_action(ToggleVoice);
    home.takes_voice(ONE, "voice_stop");
    home.whole(ONE, 4, "hello");
    assert_eq!(home.message(), "hello");
}

/// Enter while it records closes the microphone, and the message goes once
/// its text is whole: to who was chosen then, whoever is by the time it is.
#[gpui::test]
fn enter_sends_what_is_being_dictated(cx: &mut TestAppContext) {
    let mut home = Home::new(cx);
    home.offers_voice(ONE, true);
    home.target("command-center-target-1");
    home.records(ONE, 3);
    home.partial(ONE, 4, "ship");
    home.keys("enter");
    assert!(home.sent(TWO, 0).is_empty(), "before it is whole");
    home.takes_voice(ONE, "voice_stop");
    home.target("command-center-target-2");
    home.whole(ONE, 5, "ship it");
    assert_eq!(home.sent(TWO, 1), [json!("ship it")]);
    assert!(home.sent(ONE, 0).is_empty() && home.sent(THREE, 0).is_empty());
    assert_eq!(home.message(), "");
    assert!(home.talks_to().contains("Three"), "{}", home.talks_to());
    home.says("Sent to “Two”");
}

/// The same with a question: the words answer the one that was read.
#[gpui::test]
fn enter_answers_with_what_is_being_dictated(cx: &mut TestAppContext) {
    let mut home = Home::new(cx);
    home.offers_voice(ONE, true);
    home.ask(TWO, "w", write("Name it"));
    home.click("command-center-row-1");
    home.records(ONE, 3);
    home.keys("enter");
    home.takes_voice(ONE, "voice_stop");
    home.target("command-center-target-2");
    home.whole(ONE, 4, "Rosa");
    assert_eq!(home.sent(TWO, 1), [json!(["w", "Rosa"])]);
    assert!(home.sent(THREE, 0).is_empty());
    assert!(home.talks_to().contains("Three"), "{}", home.talks_to());
}

/// Esc drops it before anything else it does: the chosen one stays, and what
/// the user wrote too.
#[gpui::test]
fn esc_drops_what_is_being_dictated(cx: &mut TestAppContext) {
    let mut home = Home::new(cx);
    home.offers_voice(ONE, true);
    home.target("command-center-target-1");
    let to = home.talks_to();
    home.types("mine ");
    home.records(ONE, 3);
    home.partial(ONE, 4, "hello");
    home.keys("escape");
    // It was over already, and its text on the way.
    home.whole(ONE, 5, "hello there");
    home.takes_voice(ONE, "voice_cancel");
    assert_eq!((home.message(), home.talks_to()), ("mine ".into(), to));
    assert!(!home.shows("voice-recording-pulse"));
    assert!(home.sent(TWO, 0).is_empty());
    // With nothing to drop, it is what it was.
    home.keys("escape");
    assert!(home.talks_to().contains("New session in"));
}

/// The chosen one listens when it runs on this computer. One on another
/// machine never does: that is another microphone.
#[gpui::test]
fn a_session_of_this_computer_listens(cx: &mut TestAppContext) {
    let mut home = Home::new(cx);
    home.offers_voice(ONE, true);
    home.offers_voice(TWO, true);
    home.target("command-center-target-1");
    home.records(TWO, 3);
    assert_eq!(home.asked_voice(ONE), None);

    let (mut home, _served) = Home::apart(cx);
    home.back(FAR);
    home.offers_voice(FAR, true);
    home.target("command-center-target-2");
    assert!(home.talks_to().contains("far"), "{}", home.talks_to());
    home.says(NONE);
    home.click("voice-button");
    assert_eq!(home.asked_voice(FAR), None, "it was asked to listen");
    home.offers_voice(TWO, true);
    home.quiet_about(NONE);
    home.records(TWO, 3);
    home.partial(TWO, 4, "hello");
    assert_eq!(home.message(), "hello");
    assert_eq!(home.asked_voice(FAR), None);
}

/// With no session that can listen the button is there, off, and says why.
/// Nothing starts for it, and one that dictates in its own tab isn't cut.
#[gpui::test]
fn with_no_voice_the_button_says_why(cx: &mut TestAppContext) {
    let mut home = Home::new(cx);
    home.says(NONE);
    home.click("voice-button");
    home.cx.dispatch_action(ToggleVoice);
    for n in [ONE, TWO, THREE] {
        assert_eq!(home.asked_voice(n), None);
    }
    assert_eq!(home.started.get(), 0);

    home.offers_voice(ONE, true);
    home.quiet_about(NONE);
    home.at_tab(11);
    home.records(ONE, 3);
    home.back_home();
    home.says("A session is already dictating.");
    home.click("voice-button");
    assert_eq!(home.asked_voice(ONE), None);
    home.partial(ONE, 4, "for the tab");
    assert_eq!(home.composer(ONE), "for the tab");
    assert_eq!(home.message(), "");
}

/// Its text is for this field from when it starts: whoever is chosen, and
/// with the tab of the one that listens on screen.
#[gpui::test]
fn what_is_dictated_stays_in_its_field(cx: &mut TestAppContext) {
    let mut home = Home::new(cx);
    home.offers_voice(ONE, true);
    home.offers_voice(TWO, true);
    home.target("command-center-target-0");
    home.records(ONE, 3);
    home.target("command-center-target-1");
    home.partial(ONE, 4, "one two");
    assert_eq!(home.message(), "one two");
    assert_eq!(home.asked_voice(TWO), None);
    home.click("voice-button");
    home.takes_voice(ONE, "voice_stop");
    home.at_tab(11);
    home.whole(ONE, 5, "one two three");
    assert_eq!(home.composer(ONE), "");
    // Its composer dictates for itself afterwards.
    home.records(ONE, 6);
    home.partial(ONE, 7, "mine");
    assert_eq!(home.composer(ONE), "mine");
    home.back_home();
    assert_eq!(home.message(), "one two three");
}

/// The one that listens stops, or its tab closes: the screen says so, what
/// is written stays, nothing is sent and another can listen. A server runs
/// the one whose tab closes, and may keep it for whoever else follows it: its
/// microphone closes first.
#[gpui::test]
fn the_dictation_ends_with_the_one_that_listens(cx: &mut TestAppContext) {
    for (closes, unanswered, gap) in [
        (false, false, false),
        (true, false, false),
        (true, true, false),
        (true, true, true),
    ] {
        let mut home = Home::new(cx);
        let here = [listed("one", Activity::Idle, None)];
        let _served = serve(here.to_vec(), Vec::new(), &mut home.cx);
        let mut hello = plain::hello();
        hello["closeUndo"] = json!(true);
        let server = home.answers_as(THIS_MACHINE, hello, &here);
        if closes {
            let one = home.agents[ONE].clone();
            home.cx.update(|window, cx| {
                one.update(cx, |one, cx| one.follow_stand_in("one", window, cx));
            });
        }
        home.offers_voice(ONE, true);
        home.target("command-center-target-1");
        home.types("mine ");
        if unanswered {
            home.unanswered_start();
            if gap {
                home.voice_tells(ONE, told(5, status(true, true, false)));
            }
        } else {
            home.records(ONE, 3);
            home.partial(ONE, 4, "hello");
        }
        if closes {
            // Nothing but its tab keeps it.
            home.agents[ONE] = home.agents[TWO].clone();
            act(&home.workspace, &mut home.cx, |ws, window, cx| {
                ws.close_tab_now(0, window, cx);
            });
            let mut told = Vec::new();
            while told.last() != Some(&json!("close")) {
                let next = plain::first_message(&server, Duration::from_secs(10));
                let next = next.unwrap_or_else(|| panic!("it wasn't closed: {told:?}"));
                let asks = next.to_string().contains("voice_cancel");
                told.push(if asks {
                    json!("voice_cancel")
                } else {
                    next["type"].clone()
                });
            }
            assert!(
                told.contains(&json!("voice_cancel")),
                "it goes on listening: {told:?}"
            );
            home.back_home();
            home.dismiss_close_notice();
        } else {
            home.keys("enter");
            home.feed(ONE, [Incoming::Exited(Some(1))]);
        }
        home.redraw();
        home.says(LOST);
        assert_eq!(
            home.message(),
            if unanswered { "mine " } else { "mine hello" }
        );
        assert!(!home.shows("voice-recording-pulse"));
        assert!(home.sent(TWO, 0).is_empty());
        home.offers_voice(TWO, true);
        home.records(TWO, 3);
        home.quiet_about(LOST);
    }
}

/// Leaving closes the microphone, as the button does, and what it heard is
/// in the field all the same, unsent. Enter pressed before still sends.
#[gpui::test]
fn leaving_stops_the_dictation_and_keeps_it(cx: &mut TestAppContext) {
    let mut home = Home::new(cx);
    home.offers_voice(ONE, true);
    home.target("command-center-target-1");
    home.records(ONE, 3);
    home.partial(ONE, 4, "hello");
    home.at_tab(12);
    home.takes_voice(ONE, "voice_stop");
    home.whole(ONE, 5, "hello there");
    assert_eq!(home.composer(ONE) + &home.composer(TWO), "");
    home.back_home();
    assert_eq!(home.message(), "hello there");
    assert!(home.sent(TWO, 0).is_empty());

    home.records(ONE, 6);
    home.keys("enter");
    home.at_tab(21);
    home.takes_voice(ONE, "voice_stop");
    home.whole(ONE, 7, ", Two");
    assert_eq!(home.sent(TWO, 1), [json!("hello there, Two")]);

    // Not open yet, it has nothing to transcribe.
    home.back_home();
    home.click("voice-button");
    home.at_tab(12);
    home.takes_voice(ONE, "voice_start");
    home.takes_voice(ONE, "voice_cancel");
    home.back_home();
    assert!(!home.shows("voice-starting"));
    // What fails meanwhile is told on the way back.
    home.records(ONE, 8);
    home.at_tab(12);
    home.takes_voice(ONE, "voice_stop");
    let mut failed = status(true, false, false);
    failed["error"] = json!("no_speech");
    home.voice_tells(ONE, told(9, failed));
    home.back_home();
    home.says("No speech was heard");
    assert_eq!(home.message(), "");
}

/// Left while it records, the microphone closes also when it couldn't stop,
/// once it is known to go on. What it heard until then stays, unsent. One that
/// did stop gives its text as ever.
#[gpui::test]
fn leaving_closes_a_microphone_that_does_not_stop(cx: &mut TestAppContext) {
    // One is a voice error, the other is any failure of the request.
    for code in ["voice_unavailable", "internal"] {
        for enter in [false, true] {
            let mut home = Home::new(cx);
            home.offers_voice(ONE, true);
            home.target("command-center-target-1");
            home.types("mine ");
            home.records(ONE, 3);
            home.partial(ONE, 4, "hello");
            if enter {
                home.keys("enter");
            }
            home.at_tab(12);
            home.refuses_voice(ONE, "voice_stop", code, status(true, true, false));
            home.takes_voice(ONE, "voice_cancel");
            assert_eq!(home.asked_voice(ONE), None);
            home.back_home();
            assert!(!home.shows("voice-recording-pulse"));
            assert_eq!(home.message(), "mine hello", "{code} {enter}");
            assert!(home.sent(TWO, 0).is_empty());

            home.records(ONE, 5);
            home.partial(ONE, 6, " and");
            home.at_tab(12);
            home.refuses_voice(ONE, "voice_stop", code, status(true, false, true));
            assert_eq!(home.asked_voice(ONE), None, "it did stop");
            home.whole(ONE, 7, " and more");
            home.back_home();
            assert_eq!(home.message(), "mine hello and more");
        }
    }
}

/// Left behind with neither the stop nor the cancel taken, whatever it goes
/// on hearing asks for the cancel again, once at a time, and isn't written.
#[gpui::test]
fn left_behind_it_is_closed_while_it_goes_on_hearing(cx: &mut TestAppContext) {
    let mut home = Home::new(cx);
    home.offers_voice(ONE, true);
    home.target("command-center-target-1");
    home.records(ONE, 3);
    home.partial(ONE, 4, "hello");
    home.at_tab(12);
    let on = || status(true, true, false);
    home.refuses_voice(ONE, "voice_stop", "internal", on());
    home.refuses_voice(ONE, "voice_cancel", "internal", on());
    assert_eq!(home.asked_voice(ONE), None, "nothing says that it goes on");
    home.partial(ONE, 5, "hello there");
    home.partial(ONE, 6, "hello there you");
    home.takes_voice(ONE, "voice_cancel");
    assert_eq!(home.asked_voice(ONE), None, "once at a time");
    home.back_home();
    assert!(!home.shows("voice-recording-pulse"));
    assert_eq!(home.message(), "hello");
    assert!(home.sent(TWO, 0).is_empty());
}

/// What Esc dropped never comes back, also when the microphone couldn't
/// close. Esc, the button and leaving ask for it again, and what the user
/// wrote can be sent meanwhile.
#[gpui::test]
fn what_esc_dropped_stays_dropped(cx: &mut TestAppContext) {
    for code in ["voice_unavailable", "internal"] {
        for again in ["escape", "button", "leaving"] {
            let mut home = Home::new(cx);
            home.offers_voice(ONE, true);
            home.target("command-center-target-1");
            home.types("mine ");
            home.records(ONE, 3);
            home.partial(ONE, 4, "hello");
            home.keys("escape");
            home.refuses_voice(ONE, "voice_cancel", code, status(true, true, false));
            home.partial(ONE, 5, "hello there");
            assert_eq!(home.message(), "mine ", "{code}");
            assert!(home.shows("voice-recording-pulse"), "it goes on");
            match again {
                "escape" => home.keys("escape"),
                "button" => home.click("voice-button"),
                _ => home.at_tab(12),
            }
            home.takes_voice(ONE, "voice_cancel");
            home.back_home();
            assert!(!home.shows("voice-recording-pulse"), "{again}");
            assert_eq!(home.message(), "mine ");
            // Another one is heard as ever.
            home.records(ONE, 6);
            home.partial(ONE, 7, "bye");
            assert_eq!(home.message(), "mine bye");
        }
    }
    let mut home = Home::new(cx);
    home.offers_voice(ONE, true);
    home.target("command-center-target-1");
    home.types("mine");
    home.records(ONE, 3);
    home.keys("escape");
    home.refuses_voice(ONE, "voice_cancel", "internal", status(true, true, false));
    home.keys("enter");
    assert_eq!(home.sent(TWO, 1), [json!("mine")]);
    home.whole(ONE, 4, "hello there");
    assert_eq!(home.message(), "");
}

/// Dictated for a new session whose workspace, or machine, is gone by the time
/// its text is whole, it goes to no other place: it stays, and the screen says
/// why. Sent again, it goes where the screen says.
#[gpui::test]
fn what_is_dictated_for_a_place_that_is_gone_stays(cx: &mut TestAppContext) {
    const GONE: &str = "The workspace or machine for this new session is gone. \
        Your message is still here.";
    let mut home = Home::new(cx);
    home.offers_voice(THREE, true);
    assert!(home.talks_to().contains("New session in A"));
    home.records(THREE, 3);
    home.keys("enter");
    home.takes_voice(THREE, "voice_stop");
    act(&home.workspace, &mut home.cx, |ws, window, cx| {
        ws.delete_workspace(0, window, cx)
    });
    home.whole(THREE, 4, "ship it");
    home.redraw();
    assert_eq!((home.tabs(), home.started.get()), (1, 0));
    assert_eq!(home.message(), "ship it");
    home.says(GONE);
    assert!(home.sent(THREE, 0).is_empty());
    assert!(home.talks_to().contains("New session in B"));
    home.keys("enter");
    assert_eq!((home.tabs(), home.message()), (2, String::new()));

    let (mut home, served) = Home::apart(cx);
    let tabs = home.tabs();
    home.offers_voice(ONE, true);
    home.target("command-center-target-new-on-0");
    home.records(ONE, 3);
    home.keys("enter");
    home.takes_voice(ONE, "voice_stop");
    let machine = served.1.fingerprint.as_str();
    home.cx
        .update(|_, cx| crate::features::remote::remove_machine(machine, cx));
    home.whole(ONE, 4, "ship it");
    home.redraw();
    assert!(home.tabs() <= tabs, "nothing starts elsewhere");
    assert_eq!(home.message(), "ship it");
    home.says(GONE);
}

/// Leaving the tab of a session that dictates in its own composer changes
/// nothing there.
#[gpui::test]
fn a_session_goes_on_dictating_behind(cx: &mut TestAppContext) {
    let mut home = Home::new(cx);
    home.offers_voice(ONE, true);
    home.at_tab(11);
    home.records(ONE, 3);
    home.back_home();
    home.at_tab(12);
    assert_eq!(home.asked_voice(ONE), None);
    home.partial(ONE, 4, "hello");
    assert_eq!(home.composer(ONE), "hello");
    home.at_tab(11);
    assert!(home.shows("voice-recording-pulse"));
}

/// The text is whole while an image pasted since is still being read: nothing
/// goes without it, and both stay to be sent.
#[gpui::test]
fn a_dictated_message_does_not_go_without_what_is_being_read(cx: &mut TestAppContext) {
    let mut home = Home::new(cx);
    home.offers_voice(ONE, true);
    home.target("command-center-target-0");
    home.records(ONE, 3);
    home.keys("enter");
    home.takes_voice(ONE, "voice_stop");
    let agent = home.agents[ONE].clone();
    home.pastes_image_and(1, |window, cx| {
        let whole = Incoming::Ui(final_event(4, "Hello world."));
        agent.update(cx, |agent, cx| agent.handle_batch([whole], window, cx));
    });
    assert!(home.sent(ONE, 0).is_empty());
    home.says(UNREAD);
    let message = home.message();
    assert!(message.contains("Hello world."), "{message}");
    assert!(message.contains("[Image #1]"), "{message}");
    home.keys("enter");
    assert_eq!(images(&home.prompts(ONE, 1)[0]), ["#1"]);
}

/// Without the model, the same card as in a session asks before anything is
/// downloaded, and only here.
#[gpui::test]
fn the_model_is_installed_from_here(cx: &mut TestAppContext) {
    let mut home = Home::new(cx);
    home.offers_voice(ONE, false);
    home.click("voice-button");
    home.redraw();
    home.click("voice-install-cancel");
    home.redraw();
    assert!(!home.shows("voice-install-confirm"));
    assert_eq!(home.asked_voice(ONE), None);
    home.click("voice-button");
    home.at_tab(11);
    assert!(!home.shows("voice-install-confirm"), "it is asked here");
    home.back_home();
    home.click("voice-install-confirm");
    assert_eq!(home.asked_voice(ONE).unwrap().1, "voice_install");
}

/// The button is beside Send, whole, at every width and size.
#[gpui::test]
fn the_button_fits_beside_send(cx: &mut TestAppContext) {
    let mut home = Home::new(cx);
    home.offers_voice(ONE, false);
    home.click("voice-button");
    for (width, scale) in [(1440., 1.), (760., 1.), (1440., 1.5), (640., 1.5)] {
        home.resized(width, 900., scale);
        let panel = home.bounds("command-center");
        let voice = home.bounds("voice-button");
        let send = home.bounds("command-center-send");
        let what = format!("{width} at {scale}: {voice:?} {send:?} in {panel:?}");
        assert!(voice.right() <= send.left(), "{what}");
        assert!(voice.size.width >= px(20. * scale), "{what}");
        for part in [voice, send, home.bounds("voice-install-confirm")] {
            let inside = part.left() >= panel.left() && part.right() <= panel.right();
            assert!(inside, "{what}: {part:?}");
        }
    }
}
