//! A message its agent refuses, as with no provider signed in, is the user's
//! again with the agent's reason, and nothing goes on saying that it was sent.

use super::*;

/// What Pi says with no provider signed in.
pub(super) const NO_KEY: &str =
    "No API key found for the selected model.\n\nUse /login to sign in to a provider.";
/// The same on the screen, in one line.
pub(super) const TOLD: &str = "Its agent didn't take your message, which is still here. \
    No API key found for the selected model. Use /login to sign in to a provider.";

/// Writes down what it reads, as [`Home::back`]'s, and answers each message
/// and `!command`:
/// the ones that have what `$1.no` says are refused with `$2`, and while
/// `$1.hold` is there, and the test runs, it answers none. One that says
/// "exit" ends it.
const ANSWERS: &str = r#"while IFS= read -r l; do printf '%s\n' "$l" >> "$1"
case "$l" in *'"type":"prompt"'*|*'"type":"bash"'*) ;; *) continue ;; esac
id=$(printf '%s' "$l" | sed -n 's/.*"id":"\([^"]*\)".*/\1/p')
while [ -e "$1.hold" ] && kill -0 $PPID 2>/dev/null; do sleep 0.01; done
no=$(cat "$1.no" 2>/dev/null || echo 'nothing at all')
case "$l" in
*'"message":"exit"'*) exit 3 ;;
*"$no"*) printf '{"type":"response","id":"%s","command":"prompt","success":false,"error":%s}\n' "$id" "$2" ;;
*) printf '{"type":"response","id":"%s","command":"prompt","success":true,"data":{}}\n' "$id" ;;
esac; done"#;

impl Home {
    /// Give agent `n` a backend that answers its messages, and refuses the
    /// ones with `no` in them.
    pub(super) fn answering(&mut self, n: usize, no: &str) {
        self.refuses(n, no);
        let spec = pi_rpc::LaunchSpec {
            program: "/bin/sh".into(),
            args: vec![
                "-c".into(),
                ANSWERS.into(),
                "sh".into(),
                self.log(n).to_string_lossy().into_owned(),
                json!(NO_KEY).to_string(),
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

    /// What `n`'s own composer holds.
    fn written(&self, n: usize) -> String {
        self.agents[n].read_with(&self.cx, |agent, cx| agent.written(cx))
    }

    fn refuses(&mut self, n: usize, no: &str) {
        std::fs::write(self.dir.0.join(format!("{n}.jsonl.no")), no).unwrap();
    }

    /// `n`'s backend reads, and answers nothing until it isn't held.
    pub(super) fn holds(&mut self, n: usize, holds: bool) {
        let hold = self.dir.0.join(format!("{n}.jsonl.hold"));
        match holds {
            true => std::fs::write(hold, "").unwrap(),
            false => std::fs::remove_file(hold).unwrap(),
        }
    }

    /// Until each message sent from here was answered, or never will be.
    #[track_caller]
    pub(super) fn settles(&mut self) {
        self.until("every message was answered", |home| {
            home.workspace.read_with(&home.cx, |ws, cx| {
                let (view, _) = ws.command_center.as_ref().unwrap();
                view.read(cx).all_settled()
            })
        });
    }

    /// Until `n`'s backend, which may be held, was given `text`.
    #[track_caller]
    pub(super) fn has_read(&mut self, n: usize, text: &str) {
        self.until("it was given the message", |home| {
            std::fs::read_to_string(home.log(n)).is_ok_and(|log| log.contains(text))
        });
    }

    /// Until `n`'s tab says why its agent refused a message.
    #[track_caller]
    fn refused_there(&mut self, n: usize) {
        self.until("its tab said why", |home| {
            home.agents[n].read_with(&home.cx, |agent, _| !agent.notices().is_empty())
        });
    }

    /// Draw the window until `holds`.
    #[track_caller]
    pub(super) fn until(&mut self, what: &str, holds: impl Fn(&mut Self) -> bool) {
        let deadline = Instant::now() + Duration::from_secs(10);
        self.redraw();
        while !holds(self) {
            assert!(Instant::now() < deadline, "never: {what}");
            std::thread::sleep(Duration::from_millis(5));
            self.redraw();
        }
    }
}

/// The report: with no provider, a message to a new session said that it was
/// sent, and was lost. It is in the field again, for the session that was
/// created, which gets it when it is sent again.
#[gpui::test]
fn a_new_session_that_refuses_gives_the_message_back(cx: &mut TestAppContext) {
    let mut home = Home::new(cx);
    home.types("fix the build");
    home.keys("enter");
    home.redraw();
    home.says("Sent to a new session in A");
    assert_eq!(home.message(), "");
    let new = home.newest();
    home.answering(new, "fix the build");
    home.comes_to_say(TOLD);
    assert_eq!(home.message(), "fix the build");
    home.quiet_about("Sent to");
    assert!(!home.shows("command-center-latest"), "it says that it went");
    assert!(!home.talks_to().contains("New session in"));
    assert_eq!(home.tabs(), 4);
    // Nothing goes by itself, and sent again it starts no other session.
    assert_eq!(home.sent(new, 1), [json!("fix the build")]);
    home.refuses(new, "nothing at all");
    home.keys("enter");
    assert_eq!(home.sent(new, 2).len(), 2);
    home.settles();
    assert_eq!((home.tabs(), home.message()), (4, String::new()));
    home.says("Sent to");
    home.quiet_about("No API key");
}

/// A prompt the session started with (`-p`) wasn't written in the Command
/// center: refused, it goes to its tab's composer.
#[gpui::test]
fn a_first_prompt_that_is_refused_goes_to_its_tab(cx: &mut TestAppContext) {
    let mut home = Home::new(cx);
    home.agents[ONE].update(&mut home.cx, |agent, _| agent.starts_with("go on"));
    home.answering(ONE, "go on");
    home.until("its tab has it", |home| home.written(ONE) == "go on");
    assert_eq!(home.message(), "");
}

/// A session that was open gives it back as the user wrote it, also when the
/// message named one of its subagents.
#[gpui::test]
fn a_session_that_refuses_gives_the_message_back(cx: &mut TestAppContext) {
    let mut home = Home::new(cx);
    home.answering(ONE, "go on");
    home.target("command-center-target-0");
    home.types("go on");
    home.keys("enter");
    home.comes_to_say(TOLD);
    assert_eq!(
        (home.message(), home.talks_to()),
        ("go on".into(), "One".into())
    );
    home.quiet_about("Sent to “One”");
    assert!(!home.shows("command-center-latest"));
    assert_eq!(home.written(ONE), "", "it comes back to one place");

    let mut home = Home::new(cx);
    home.answering(ONE, "About your subagent");
    home.subagents(ONE, &[("a", "Look around", "running")]);
    home.click("command-center-agent-0-0");
    home.redraw();
    home.types("look twice");
    home.keys("enter");
    home.comes_to_say(TOLD);
    assert_eq!(home.message(), "look twice");
    home.says("Tell “One” something about this subagent");
    home.quiet_about("Sent to “One”");
}

/// So does a `!command` that wasn't run.
#[gpui::test]
fn a_command_that_is_refused_comes_back(cx: &mut TestAppContext) {
    let mut home = Home::new(cx);
    home.answering(ONE, "deploy it");
    home.target("command-center-target-0");
    home.types("!deploy it");
    home.keys("enter");
    home.comes_to_say(TOLD);
    assert_eq!(
        (home.message(), home.talks_to()),
        ("!deploy it".into(), "One".into())
    );
    home.quiet_about("Sent to “One”");
}

/// Of several messages on their way to one agent only the refused one comes
/// back, says whose it is, and leaves alone what the user is writing.
#[gpui::test]
fn only_the_refused_one_comes_back_and_the_draft_stays(cx: &mut TestAppContext) {
    let mut home = Home::new(cx);
    home.answering(ONE, "second");
    home.holds(ONE, true);
    home.target("command-center-target-0");
    for text in ["the first", "the second", "the third"] {
        home.types(text);
        home.keys("enter");
    }
    home.types("something else");
    home.holds(ONE, false);
    home.comes_to_say(&format!("One: {TOLD} the second"));
    home.settles();
    assert_eq!(home.message(), "something else");
    assert_eq!(home.heard_of("command-center-put-back").len(), 1);
    assert!(home.shows("command-center-latest"), "the third one went");
    assert_eq!(home.sent(ONE, 3).len(), 3, "nothing goes by itself");
    home.click("command-center-put-back");
    home.redraw();
    assert_eq!(home.message(), "something else\nthe second");

    // The same for a new session: put back, it is for the one created.
    let mut home = Home::new(cx);
    home.types("fix the build");
    home.keys("enter");
    home.types("something else");
    let new = home.newest();
    home.answering(new, "fix the build");
    home.comes_to_say(TOLD);
    assert_eq!(home.message(), "something else");
    assert_eq!(home.talks_to(), "New session in A");
    home.quiet_about("\": Its agent");
    home.click("command-center-put-back");
    home.redraw();
    assert_eq!(home.message(), "something else\nfix the build");
    home.refuses(new, "nothing at all");
    home.keys("enter");
    assert_eq!(home.sent(new, 2).len(), 2);
    assert_eq!(home.tabs(), 4);
}

/// A refusal takes from the map only the message it is of, not another one with
/// the same words that arrived: before it, or right after.
#[gpui::test]
fn a_refusal_takes_no_other_message_from_the_map(cx: &mut TestAppContext) {
    use base64::Engine as _;
    let mut home = Home::new(cx);
    home.answering(ONE, "nothing at all");
    home.target("command-center-target-0");
    home.types("go on");
    home.keys("enter");
    home.settles();
    home.redraw();
    assert!(home.shows("command-center-latest"));
    home.types("go on");
    home.attaches("notes.txt");
    std::fs::remove_file(home.dir.0.join("notes.txt")).unwrap();
    home.keys("enter");
    home.comes_to_say("notes.txt is no longer there");
    assert!(home.shows("command-center-latest"), "the first one arrived");

    let mut home = Home::new(cx);
    let first = base64::engine::general_purpose::STANDARD.encode(super::attaching::png(1));
    home.answering(ONE, &first);
    home.holds(ONE, true);
    home.target("command-center-target-0");
    for n in [1, 2] {
        home.pastes_image(n);
        home.keys("enter");
    }
    home.holds(ONE, false);
    home.comes_to_say(TOLD);
    home.settles();
    home.redraw();
    assert!(
        home.shows("command-center-latest"),
        "the second one arrived"
    );
}

/// Its session closed since: put back, it is still for that one, and sent it
/// goes to nobody, not to the one that was chosen.
#[gpui::test]
fn put_back_with_its_session_closed_it_is_for_no_other(cx: &mut TestAppContext) {
    let mut home = Home::new(cx);
    home.answering(ONE, "go on");
    home.holds(ONE, true);
    home.target("command-center-target-0");
    home.types("go on");
    home.keys("enter");
    home.target("command-center-target-1");
    home.types("something else");
    home.holds(ONE, false);
    home.comes_to_say(&format!("One: {TOLD} go on"));
    home.agents.remove(ONE);
    act(&home.workspace, &mut home.cx, |ws, window, cx| {
        ws.close_tab_now(0, window, cx);
        ws.show_command_center(window, cx);
    });
    assert_eq!(home.talks_to(), "Two");
    home.keys(SELECT_ALL);
    home.keys("backspace");
    home.click("command-center-put-back");
    home.redraw();
    assert_eq!(
        (home.message(), home.talks_to()),
        ("go on".into(), "One".into())
    );
    home.says("This session closed");
    home.keys("enter");
    home.redraw();
    assert_eq!(home.message(), "go on");
    assert_eq!(home.tabs(), 2);
    // Its log is still named by its first place.
    let log = home.dir.0.join("1.jsonl");
    let log = std::fs::read_to_string(log).unwrap_or_default();
    assert!(!log.contains("go on"), "{log}");
    // A closed destination can be replaced without sending or losing the draft.
    home.click("command-center-reuse-draft");
    home.redraw();
    home.quiet_about("This session closed");
    assert_eq!(home.message(), "go on");
    assert_eq!(home.tabs(), 2);
    assert!(home.talks_to().contains("New session in"));
    // For another one, once the user says so.
    home.target("command-center-target-0");
    home.keys("enter");
    home.redraw();
    assert_eq!(home.message(), "");
    home.says("Sent to “Two”");
}

/// Taken, it still says that it was sent and nothing comes back. Neither does
/// the same text refused later in the session's own tab, nor the one of a
/// `!command` or a command of the app, which are no messages.
#[gpui::test]
fn what_was_taken_does_not_come_back(cx: &mut TestAppContext) {
    let mut home = Home::new(cx);
    home.answering(ONE, "nothing at all");
    home.target("command-center-target-0");
    for text in ["go on", "/name One", "!true"] {
        home.types(text);
        home.keys("enter");
        home.settles();
        home.says("Sent to “One”");
        assert_eq!(home.message(), "", "{text}");
    }
    home.refuses(ONE, "go on");
    home.at_tab(11);
    home.types("go on");
    home.keys("enter");
    assert_eq!(home.sent(ONE, 2), [json!("go on"), json!("go on")]);
    home.refused_there(ONE);
    home.back_home();
    home.quiet_about("didn't take your message");
    home.says("Sent to “One”");
    assert!(home.shows("command-center-latest"));
    assert_eq!(home.message(), "");
}

/// It isn't known whether the agent had it when its tab closes or it ends
/// before it answers: nothing says that it didn't arrive.
#[gpui::test]
fn what_was_not_answered_does_not_come_back(cx: &mut TestAppContext) {
    for closed in [true, false] {
        let mut home = Home::new(cx);
        home.answering(ONE, "go on");
        home.target("command-center-target-0");
        if closed {
            home.holds(ONE, true);
            home.types("go on");
            home.keys("enter");
            home.has_read(ONE, "go on");
            home.agents.remove(ONE);
            act(&home.workspace, &mut home.cx, |ws, window, cx| {
                ws.close_tab_now(0, window, cx);
                ws.show_command_center(window, cx);
            });
            std::fs::remove_file(home.dir.0.join("0.jsonl.hold")).unwrap();
        } else {
            home.types("exit");
            home.keys("enter");
        }
        home.settles();
        home.quiet_about("still here");
        assert_eq!(home.message(), "");
        if !closed {
            let back = |home: &mut Home| home.written(ONE) == "exit";
            home.until("its own tab has it", back);
        }
        assert_eq!(home.heard_of("command-center-put-back").len(), 0);
    }
}

/// Refused while the user writes in a tab, it takes neither the keyboard nor
/// their words, and is there when they come back.
#[gpui::test]
fn a_refusal_takes_no_keyboard(cx: &mut TestAppContext) {
    let mut home = Home::new(cx);
    home.types("fix the build");
    home.keys("enter");
    let new = home.newest();
    home.holds(new, true);
    home.answering(new, "fix the build");
    home.at_tab(12);
    home.types("hel");
    home.holds(new, false);
    home.refused_there(new);
    home.types("lo");
    let composer = home.agents[TWO].read_with(&home.cx, |agent, cx| {
        agent.composer().read(cx).value().to_string()
    });
    assert_eq!(composer, "hello");
    home.back_home();
    home.redraw();
    home.says(TOLD);
    assert_eq!(home.message(), "fix the build");
}

/// The light that goes with a message doesn't go on to who refused it.
#[gpui::test]
fn no_light_takes_a_refused_message(cx: &mut TestAppContext) {
    let mut home = Home::new(cx);
    home.moving();
    home.answering(ONE, "go on");
    home.holds(ONE, true);
    home.target("command-center-target-0");
    home.types("go on");
    home.keys("enter");
    home.redraw();
    assert!(home.shows("command-center-light-0"), "it goes");
    home.holds(ONE, false);
    home.comes_to_say(TOLD);
    home.redraw();
    assert!(!home.shows("command-center-light-0"), "it was refused");
    home.after(500);
    assert!(
        !home.shows("command-center-told-0"),
        "it says that it got it"
    );
}

/// What came back goes on where it ended, also under what was being written.
#[gpui::test]
fn typing_goes_on_after_what_came_back(cx: &mut TestAppContext) {
    let mut home = Home::new(cx);
    home.answering(ONE, "go on");
    home.target("command-center-target-0");
    home.types("go on\nñ 🌹");
    home.keys("enter");
    home.comes_to_say(TOLD);
    home.types(" now");
    assert_eq!(home.message(), "go on\nñ 🌹 now");
}
