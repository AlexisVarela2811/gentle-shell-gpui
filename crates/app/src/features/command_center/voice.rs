//! Dictating the message, as in a session's composer and with a session's
//! voice: the one talked to when it runs on this computer, else any other
//! that does. A machine elsewhere would listen with its own microphone.
//!
//! What is heard goes to this field and to nobody by itself. Who lends its
//! voice, and that this field gets the text, doesn't change until it ends.

use gentle_core::voice::VoicePhase;
use gpui_kit::component::WindowExt as _;
use gpui_kit::component::notification::Notification;
use gpui_kit::*;

use super::{CommandCenter, CommandCenterEvent, Note, Recipient, Talk};
use crate::features::session::command_center::SessionQuestion;
use crate::features::session::voice::{Borrower, Dictated, VoiceOffer};
use crate::features::session::{SessionEvent, SessionView, ToggleVoice};
use crate::shared::dictation::Provisional;
use crate::shared::language;

/// Who gets what is written, as it was when the user sent it.
pub(super) struct Destination {
    pub(super) to: Option<Recipient>,
    /// Where a new session goes, as [`CommandCenterEvent::NewSession`] says.
    pub(super) new_in: Option<String>,
    /// The question it answers.
    pub(super) answers: Option<(Talk, SessionQuestion)>,
}

/// The voice a session lends.
pub(super) struct Dictation {
    lender: WeakEntity<SessionView>,
    /// Of its voice when it began ([`SessionView::voice_run`]).
    run: u64,
    stage: Stage,
    /// The user sent the message while it was still being heard: it goes
    /// there once its text is whole.
    pub(super) sends: Option<Destination>,
    /// What was recognized so far, in the field.
    pub(super) text: Provisional,
    _told: [Subscription; 3],
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Stage {
    Idle,
    On,
    /// It was asked to stop: its text comes.
    Ending,
    /// The user dropped it: nothing more of it is taken.
    Dropped,
}

impl CommandCenter {
    /// The session whose voice is lent here, while it is at something.
    fn lent(&self, cx: &App) -> Option<Entity<SessionView>> {
        let agent = self.voice.as_ref()?.lender.upgrade()?;
        agent
            .read(cx)
            .voice_in_use(Borrower::Center)
            .then_some(agent)
    }

    /// The session whose voice the button uses, or why there is none.
    pub(super) fn lender(&self, cx: &App) -> Result<Entity<SessionView>, &'static str> {
        if let Some(agent) = self.lent(cx) {
            return Ok(agent);
        }
        let chosen = self.target().map(|talk| talk.key);
        let here = self.sessions.iter().filter(|entry| entry.machine.is_none());
        let (first, others): (Vec<_>, Vec<_>) =
            here.partition(|entry| Some(&entry.key) == chosen.as_ref());
        let mut why = "command_center.voice.none";
        for entry in first.into_iter().chain(others) {
            let Some(agent) = self.agent(&entry.key) else {
                continue;
            };
            match agent.read(cx).voice_offer(cx) {
                VoiceOffer::Free => return Ok(agent),
                VoiceOffer::Busy => why = "command_center.voice.busy",
                VoiceOffer::No => {}
            }
        }
        Err(why)
    }

    /// `ctrl-shift-space`, while the field has the keyboard.
    pub(super) fn on_toggle_voice(
        &mut self,
        _: &ToggleVoice,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.message_focused(window, cx) {
            self.toggle_voice(window, cx);
        } else {
            cx.propagate();
        }
    }

    /// The button: it starts, stops and transcribes, or asks to install the
    /// model, as in a session.
    pub(super) fn toggle_voice(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Ok(agent) = self.lender(cx) else {
            return;
        };
        let voice = self.voice.take();
        let voice = voice.filter(|voice| voice.lender == agent);
        let mut voice = voice.unwrap_or_else(|| self.borrow_voice(&agent, window, cx));
        let before = agent.read(cx).voice_phase();
        // Pressed again before it answers, it would be asked to stop twice.
        let ends = matches!(voice.stage, Stage::Ending | Stage::Dropped);
        if before == VoicePhase::Idle || !ends {
            agent.update(cx, |agent, cx| agent.lend_voice(Borrower::Center, cx));
        } else if before == VoicePhase::Recording && voice.stage == Stage::Dropped {
            // It goes on when it couldn't be dropped: that is asked again.
            agent.update(cx, |agent, cx| agent.cancel_voice(cx));
        }
        if before == VoicePhase::Idle {
            let agent = agent.read(cx);
            voice.run = agent.voice_run();
            voice.stage = Stage::Idle;
            if agent.voice_phase() != VoicePhase::Idle {
                voice.stage = Stage::On;
                self.note = None;
            }
        } else if before == VoicePhase::Recording && !ends {
            voice.stage = Stage::Ending;
        }
        self.voice = Some(voice);
        // To go on writing, and for Enter and Esc to be about it.
        self.focus_message(window, cx);
        cx.notify();
    }

    /// Follow the voice of `agent`, which ends with its agent or its tab.
    fn borrow_voice(
        &self,
        agent: &Entity<SessionView>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Dictation {
        let told = cx.subscribe_in(agent, window, |this, _, event, window, cx| {
            if let SessionEvent::Dictated(told) = event
                && told.to == Borrower::Center
            {
                this.dictated(told, window, cx);
            }
        });
        let ends = cx.observe(agent, |this, agent, cx| {
            let run = agent.read(cx).voice_run();
            let voice = this.voice.as_mut();
            if let Some(voice) = voice.filter(|voice| voice.run != run) {
                voice.run = run;
                this.voice_lost(cx);
            }
        });
        let closes = cx.observe_release(agent, |this, _, cx| this.voice_lost(cx));
        Dictation {
            lender: agent.downgrade(),
            run: agent.read(cx).voice_run(),
            stage: Stage::Idle,
            sends: None,
            text: Provisional::default(),
            _told: [told, ends, closes],
        }
    }

    /// Install the model, or don't.
    pub(super) fn answer_install(
        &mut self,
        install: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(agent) = self.lent(cx) {
            agent.update(cx, |agent, cx| match install {
                true => agent.confirm_voice_install(cx),
                false => agent.dismiss_voice_install(cx),
            });
        }
        self.focus_message(window, cx);
        cx.notify();
    }

    /// Esc while the microphone opens or is open: what it heard is dropped,
    /// and what the user wrote stays. Whether there was something to drop.
    pub(super) fn drop_dictation(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some(agent) = self.lent(cx) else {
            return false;
        };
        if !agent.read(cx).can_cancel_voice() {
            return false;
        }
        if let Some(voice) = &mut self.voice {
            voice.stage = Stage::Dropped;
            voice.sends = None;
            voice.text.remove(&self.message, window, cx);
        }
        agent.update(cx, |agent, cx| agent.cancel_voice(cx));
        cx.notify();
        true
    }

    /// The user leaves the screen: the microphone closes, as with the button,
    /// and what it heard comes to the field all the same.
    pub(super) fn leave_dictation(&mut self, cx: &mut Context<Self>) {
        let Some((agent, voice)) = self.lent(cx).zip(self.voice.as_mut()) else {
            return;
        };
        match (agent.read(cx).voice_phase(), voice.stage) {
            (VoicePhase::Recording, Stage::On) => {
                if agent.update(cx, |agent, cx| agent.stop_voice(cx)) {
                    voice.stage = Stage::Ending;
                }
            }
            // It heard nothing yet, or nothing the user wants.
            (VoicePhase::Starting, Stage::On)
            | (VoicePhase::Starting | VoicePhase::Recording, Stage::Dropped) => {
                voice.stage = Stage::Dropped;
                agent.update(cx, |agent, cx| agent.cancel_voice(cx));
            }
            _ => {}
        }
    }

    /// What is written goes to who is chosen now once the voice is done with
    /// it, which stops here. False when nothing is being dictated.
    pub(super) fn sends_once_heard(&mut self, cx: &mut Context<Self>) -> bool {
        let to = Destination {
            to: self.recipient(),
            // The workspace shown now, whichever is by then.
            new_in: self.new_in().map(|site| site.id.clone()),
            answers: self.answering(),
        };
        let Some((agent, voice)) = self.lent(cx).zip(self.voice.as_mut()) else {
            return false;
        };
        match (agent.read(cx).voice_phase(), voice.stage) {
            // Nothing of what was dropped is waited for.
            (VoicePhase::Idle, _) | (_, Stage::Dropped) => return false,
            // As in a session: it isn't cut before it listens.
            (VoicePhase::Starting, _) => return true,
            (VoicePhase::Recording, Stage::On | Stage::Idle) => {
                if !agent.update(cx, |agent, cx| agent.stop_voice(cx)) {
                    return true;
                }
                voice.stage = Stage::Ending;
            }
            (VoicePhase::Recording, Stage::Ending) | (VoicePhase::Transcribing, _) => {}
        }
        // Sent twice, it goes once.
        voice.sends.get_or_insert(to);
        cx.notify();
        true
    }

    /// Take what the lender `told`.
    fn dictated(&mut self, told: &Dictated, window: &mut Window, cx: &mut Context<Self>) {
        let input = self.message.clone();
        let Some(voice) = &mut self.voice else {
            return;
        };
        cx.notify();
        let was = voice.stage;
        let dropped = was == Stage::Dropped;
        let failed = told.error.is_some() || told.report.is_some();
        if failed && !told.over && !dropped {
            // It didn't do what it was asked, which can be asked again.
            voice.stage = Stage::On;
        }
        if told.error.is_some() {
            voice.sends = None;
        }
        if let Some(partial) = told.partial.clone().filter(|_| !dropped) {
            // Also one found recording after it was given up for lost.
            if voice.stage == Stage::Idle {
                voice.stage = Stage::On;
            }
            voice.text.write(&input, partial, window, cx);
        }
        // Left behind, it didn't stop, and this came since: it goes on. It is
        // closed without its whole text, and what it heard is the user's.
        // What it still hears after that says that it wasn't closed either.
        if !self.shows
            && (was == Stage::On || dropped && told.partial.is_some())
            && let Some(agent) = voice.lender.upgrade()
            && agent.read(cx).voice_phase() == VoicePhase::Recording
        {
            voice.stage = Stage::Dropped;
            voice.sends = None;
            voice.text.detach();
            agent.update(cx, |agent, cx| agent.cancel_voice(cx));
            cx.emit(CommandCenterEvent::Unsent);
        }
        let heard = told.transcript.as_ref().filter(|_| !dropped);
        let (silent, truncated) = (
            heard.is_some_and(|heard| heard.text.is_empty()),
            heard.is_some_and(|heard| heard.truncated),
        );
        let mut sends = None;
        if told.over {
            voice.stage = Stage::Idle;
            sends = voice.sends.take();
            match heard.filter(|_| !silent) {
                Some(heard) => voice.text.confirm(&input, heard.text.clone(), window, cx),
                None => {
                    sends = None;
                    if told.keeps {
                        voice.text.detach();
                    } else {
                        voice.text.remove(&input, window, cx);
                    }
                }
            }
        }
        let silent = silent.then(|| language::text(cx, "session.voice.error.no_speech"));
        if let Some(why) = told.error.clone().or(told.report.clone()).or(silent) {
            self.note = Some(Note::refused(why));
        }
        if let Some(to) = sends {
            let message = self.composed(cx);
            self.send_to(to, message, window, cx);
        }
        if truncated {
            let note = language::text(cx, "session.voice.truncated");
            window.push_notification(Notification::warning(note), cx);
        }
    }

    /// Its lender stopped, or closed. What was recognized stays, as the
    /// user's own: nothing else will say it.
    fn voice_lost(&mut self, cx: &mut Context<Self>) {
        let Some(voice) = &mut self.voice else {
            return;
        };
        let was = std::mem::replace(&mut voice.stage, Stage::Idle);
        voice.sends = None;
        voice.text.detach();
        if matches!(was, Stage::On | Stage::Ending) {
            let why = language::text(cx, "command_center.voice.lost");
            self.note = Some(Note::refused(why));
            cx.emit(CommandCenterEvent::Unsent);
        }
        cx.notify();
    }

    /// The text of the field that is the user's: not what is still being
    /// recognized.
    pub(super) fn confirmed(&self, cx: &App) -> String {
        match &self.voice {
            Some(voice) => voice.text.without(&self.message, cx),
            None => self.message.read(cx).value().to_string(),
        }
    }
}
