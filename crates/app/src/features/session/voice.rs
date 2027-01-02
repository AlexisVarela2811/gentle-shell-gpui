//! The composer's dictation toggle: the mic button's and keybinding's
//! actions, the install confirmation's answer, Esc's cancel, the send-while-
//! recording cut and the error codes' notices. The recording/install rules
//! live in `gentle_core::voice` (pure, tested); the RPC state in
//! `state::desktop::voice`; the draft's provisional region in
//! `shared::dictation`, and the paste path in `submit`. Only a send the user
//! asked for while recording auto-submits, and only the recognized text they
//! saw.

use std::time::{Duration, Instant};

use gentle_core::voice::{VoiceError, VoicePhase, VoiceTranscript};
use gpui_kit::*;

use super::{SessionEvent, SessionView, ToggleVoice};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Borrower {
    Center,
    Composer(EntityId),
    /// The composer closed. Discard its audio until the microphone closes.
    Closed,
}

pub(super) type Peers = Box<dyn Fn(&App) -> Vec<Entity<SessionView>>>;

pub(super) struct Borrowed {
    pub(super) lender: WeakEntity<SessionView>,
    run: u64,
    owner: Borrower,
    dropped: bool,
    _subscriptions: [Subscription; 4],
}

/// Keys down this long are held to talk: letting go ends the dictation. Less
/// is a tap, which leaves it listening.
const HOLD: Duration = Duration::from_millis(500);

/// The dictation keys, from going down until they come up.
#[derive(Debug)]
pub(super) struct VoiceKeys {
    /// The key that started the press, known right after it (see
    /// [`SessionView::voice_key_pressed`]): other shortcuts may be bound too.
    key: Option<String>,
    down: Instant,
    /// This press started a dictation, so letting go of it may end it.
    started: bool,
}

/// What came of the voice a session lends, in the order it is to be taken.
pub(crate) struct Dictated {
    pub(crate) to: Borrower,
    /// A request that got no good answer: it may go on.
    pub(crate) report: Option<String>,
    /// Why it failed.
    pub(crate) error: Option<String>,
    /// It failed after hearing something: what was recognized stays.
    pub(crate) keeps: bool,
    /// What was recognized so far, instead of what was before.
    pub(crate) partial: Option<String>,
    /// The final text, once.
    pub(crate) transcript: Option<VoiceTranscript>,
    /// Nothing is recorded or transcribed any more.
    pub(crate) over: bool,
}

/// Whether a session can lend its voice.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum VoiceOffer {
    Free,
    /// Another field is using the microphone.
    Busy,
    /// Its agent doesn't run, sleeps, is out of reach or offers no voice.
    No,
}

/// The voice of a session, lent to another input. What it
/// hears is told with [`SessionEvent::Dictated`], and never reaches this
/// composer.
///
/// [`SessionEvent::Dictated`]: super::SessionEvent::Dictated
impl SessionView {
    /// A pending install, start or decode belongs to its original field across idle.
    fn voice_reserved(&self) -> bool {
        let voice = self.desktop.voice();
        voice.awaiting_decode() || voice.reconciling_start() || voice.install_requested()
    }

    pub(super) fn reconciling_loan(&self) -> bool {
        self.voice_lent.is_some() && self.voice_reserved()
    }

    /// Whether its voice can be lent now: asking starts and wakes nothing.
    pub(crate) fn voice_offer(&self, cx: &App) -> VoiceOffer {
        let voice = self.desktop.voice();
        let up = self.backend_up() && !self.listed_asleep(cx) && !self.out_of_reach(cx);
        if !up || !self.asks_on_its_own() || !voice.available() {
            VoiceOffer::No
        } else if voice.machine().phase() != VoicePhase::Idle
            || self.voice_reserved()
            || voice.confirming()
            || voice.machine().installing()
        {
            VoiceOffer::Busy
        } else {
            VoiceOffer::Free
        }
    }

    /// The mic toggle, pressed outside: as [`Self::toggle_voice`], for the
    /// one who asks.
    pub(crate) fn lend_voice(&mut self, to: Borrower, cx: &mut Context<Self>) {
        if !self.voice_reserved() {
            self.voice_goes(Some(to));
            self.press_voice(cx);
        }
    }

    /// Whether what it lends is still at something: a recording, its text,
    /// or the model's install.
    pub(crate) fn voice_in_use(&self, by: Borrower) -> bool {
        let voice = self.desktop.voice();
        let machine = voice.machine();
        let busy = machine.phase() != VoicePhase::Idle || machine.installing();
        self.voice_lent == Some(by) && (busy || voice.confirming() || self.reconciling_loan())
    }

    /// A borrower is still waiting for text when the microphone goes idle
    /// before the final decode. In particular, Send must not submit a partial.
    pub(crate) fn voice_phase(&self) -> VoicePhase {
        let voice = self.desktop.voice();
        match voice.machine().phase() {
            VoicePhase::Idle if self.voice_lent.is_some() && voice.awaiting_decode() => {
                VoicePhase::Transcribing
            }
            phase => phase,
        }
    }

    /// Whether it asks, for who borrows its voice, to install the model.
    pub(crate) fn lent_voice_confirms(&self) -> bool {
        self.voice_lent.is_some() && self.desktop.voice().confirming()
    }

    /// Which backend and conversation its voice is of: with another one, what
    /// it was recording never ends.
    pub(crate) fn voice_run(&self) -> u64 {
        self.desktop.voice().run()
    }

    /// Close the microphone and transcribe what it heard; whether it could.
    pub(crate) fn stop_voice(&mut self, cx: &mut Context<Self>) -> bool {
        let stops = self.desktop.voice_stop();
        if stops {
            self.sync_voice(cx);
        }
        cx.notify();
        stops
    }

    /// Voice is asked for by another input or by the composer:
    /// a confirmation the other one left open goes.
    fn voice_goes(&mut self, lent: Option<Borrower>) {
        if self.voice_lent != lent {
            self.desktop.voice_dismiss_install();
            self.voice_lent = lent;
        }
    }

    /// The tab goes, and its agent may not (a server runs it): it doesn't go
    /// on listening for another input.
    pub(crate) fn close_lent_voice(&mut self) {
        let Some(link) = self.link().filter(|_| self.voice_lent.is_some()) else {
            return;
        };
        for send in self.desktop.cancel_voice_on_close().sends {
            drop(link.request(send.request.prompt_command()));
        }
    }
}

impl SessionView {
    pub(crate) fn voice_peers(&mut self, peers: impl Fn(&App) -> Vec<Entity<Self>> + 'static) {
        self.voice_peers = Some(Box::new(peers));
    }

    /// Only look up peers from the button and shortcut, never during a
    /// workspace update. Don't read the composer currently being updated.
    pub(super) fn voice_provider(&self, cx: &Context<Self>) -> Option<Entity<Self>> {
        if let Some(voice) = &self.borrowed {
            return voice.lender.upgrade();
        }
        if self.agent.is_none() || self.desktop.voice().supported() {
            return None;
        }
        self.voice_peers.as_ref()?(cx).into_iter().find(|peer| {
            if peer.entity_id() == cx.entity_id() {
                return false;
            }
            let peer = peer.read(cx);
            peer.remote_session().is_none_or(|at| {
                at.machine == gentle_core::remote_machines::THIS_MACHINE
                    || crate::features::remote::is_this_computer(&at.machine, cx)
            }) && peer.voice_offer(cx) == VoiceOffer::Free
        })
    }

    fn borrow_voice(&mut self, peer: &Entity<Self>, cx: &mut Context<Self>) {
        let run = peer.read(cx).voice_run();
        let own_run = self.voice_run();
        let told = cx.subscribe(peer, move |this, peer, event, cx| {
            let SessionEvent::Dictated(told) = event else {
                return;
            };
            if told.to != Borrower::Composer(cx.entity_id())
                || this.voice_run() != own_run
                || peer.read(cx).voice_run() != run
            {
                return;
            }
            if this.borrowed.as_ref().is_some_and(|voice| !voice.dropped) {
                this.apply_dictated(told, cx);
            }
            if told.over && !peer.read(cx).voice_in_use(told.to) {
                if told.transcript.is_none() {
                    this.voice_send_pending = false;
                }
                this.borrowed = None;
            }
            cx.notify();
        });
        let changed = cx.observe(peer, move |this, peer, cx| {
            if peer.read(cx).voice_run() != run {
                this.lost_voice(cx);
            } else {
                cx.notify();
            }
        });
        let closed = cx.observe_release(peer, |this, _, cx| this.lost_voice(cx));
        let reset = cx.observe_self(move |this, cx| {
            if this.voice_run() != own_run {
                this.return_voice(cx);
            }
        });
        self.borrowed = Some(Borrowed {
            lender: peer.downgrade(),
            run,
            owner: Borrower::Composer(cx.entity_id()),
            dropped: false,
            _subscriptions: [told, changed, closed, reset],
        });
    }

    fn lost_voice(&mut self, cx: &mut Context<Self>) {
        self.borrowed = None;
        self.voice_detach();
        cx.notify();
    }

    pub(super) fn return_voice(&mut self, cx: &mut App) {
        let Some(voice) = self.borrowed.take() else {
            return;
        };
        self.voice_detach();
        let _ = voice.lender.update(cx, |peer, cx| {
            if peer.voice_run() == voice.run && peer.voice_in_use(voice.owner) {
                peer.voice_goes(Some(Borrower::Closed));
                peer.cancel_voice(cx);
            }
        });
    }

    fn composer_phase(&self, cx: &App) -> VoicePhase {
        self.borrowed
            .as_ref()
            .and_then(|v| v.lender.upgrade())
            .map_or_else(|| self.voice_phase(), |peer| peer.read(cx).voice_phase())
    }

    /// `ctrl-shift-space`: the mic toggle, only while the composer has the
    /// keyboard (any other focus keeps the keys for itself).
    pub(super) fn on_toggle_voice(
        &mut self,
        _: &ToggleVoice,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.composer_focused {
            cx.propagate();
            return;
        }
        // Held keys repeat the action: it is still the same press.
        if self
            .voice_keys
            .as_ref()
            .is_some_and(|keys| keys.key.is_some())
        {
            return;
        }
        let was_idle = self.composer_phase(cx) == VoicePhase::Idle;
        self.toggle_voice(cx);
        self.voice_keys = Some(VoiceKeys {
            key: None,
            down: cx.background_executor().now(),
            started: was_idle && self.dictating(cx),
        });
    }

    /// A key ran an action: the one that toggled dictation is what holds it.
    pub(super) fn voice_key_pressed(&mut self, event: &KeystrokeEvent) {
        if let Some(keys) = self.voice_keys.as_mut().filter(|keys| keys.key.is_none())
            && event
                .action
                .as_ref()
                .is_some_and(|action| action.partial_eq(&ToggleVoice))
        {
            keys.key = Some(event.keystroke.key.clone());
        }
    }

    /// Whether `key` is the one holding the dictation keys down.
    pub(super) fn is_voice_key(&self, key: &str) -> bool {
        self.voice_keys
            .as_ref()
            .is_some_and(|keys| keys.key.as_deref() == Some(key))
    }

    /// With the modifiers released first, the key still down would type.
    pub(super) fn on_voice_key_repeat(
        &mut self,
        event: &KeyDownEvent,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // As in the Command center, Enter has submitted but the draft
        // stays until the decode arrives. Don't type a newline into it.
        let cut = self.borrowed.is_some()
            && self.composer_focused
            && event.keystroke.key == "enter"
            && !event.keystroke.modifiers.shift
            && (self.dictating(cx) || self.voice_send_pending);
        if cut || event.is_held && self.is_voice_key(&event.keystroke.key) {
            cx.stop_propagation();
        }
    }

    /// The dictation keys came up: held to talk, the dictation ends there and
    /// is transcribed, or is dropped if the mic had not opened yet.
    pub(super) fn release_voice_keys(&mut self, cx: &mut Context<Self>) {
        let Some(keys) = self.voice_keys.take() else {
            return;
        };
        if !keys.started || cx.background_executor().now().duration_since(keys.down) < HOLD {
            return;
        }
        match self.composer_phase(cx) {
            VoicePhase::Recording => self.toggle_voice(cx),
            VoicePhase::Starting => self.cancel_voice(cx),
            VoicePhase::Idle | VoicePhase::Transcribing => {}
        }
    }

    /// The mic toggle: start when idle, stop and transcribe when the mic is
    /// open, the install confirmation on first use.
    pub(super) fn toggle_voice(&mut self, cx: &mut Context<Self>) {
        if let Some(peer) = self.voice_provider(cx) {
            if self.borrowed.is_none() {
                self.borrow_voice(&peer, cx);
            }
            let to = Borrower::Composer(cx.entity_id());
            if self.borrowed.as_ref().is_some_and(|voice| voice.dropped) {
                self.cancel_voice(cx);
                return;
            }
            peer.update(cx, |peer, cx| peer.lend_voice(to, cx));
            if !peer.read(cx).voice_in_use(to) {
                self.borrowed = None;
            }
            cx.notify();
            return;
        }
        if let Some(by) = self.voice_lent {
            if self.voice_in_use(by) {
                if by == Borrower::Closed {
                    self.cancel_voice(cx);
                }
                return;
            }
            self.voice_goes(None);
        }
        self.press_voice(cx);
    }

    fn press_voice(&mut self, cx: &mut Context<Self>) {
        if self.desktop.voice_toggle() {
            self.sync_voice(cx);
        }
        cx.notify();
    }

    /// The human approved the ~670 MB local download.
    pub(crate) fn confirm_voice_install(&mut self, cx: &mut Context<Self>) {
        if let Some(voice) = &self.borrowed {
            let _ = voice
                .lender
                .update(cx, |peer, cx| peer.confirm_voice_install(cx));
            return;
        }
        if self.desktop.voice_confirm_install() {
            self.sync_voice(cx);
        }
        cx.notify();
    }

    /// The human declined the download: nothing is sent.
    pub(crate) fn dismiss_voice_install(&mut self, cx: &mut Context<Self>) {
        if let Some(voice) = self.borrowed.take() {
            let _ = voice
                .lender
                .update(cx, |peer, cx| peer.dismiss_voice_install(cx));
        } else {
            self.desktop.voice_dismiss_install();
        }
        cx.notify();
    }

    /// Discard the recording without transcribing.
    pub(crate) fn cancel_voice(&mut self, cx: &mut Context<Self>) {
        if let Some(voice) = &mut self.borrowed {
            voice.dropped = true;
            let still_open = voice.lender.update(cx, |peer, cx| {
                peer.cancel_voice(cx);
                peer.voice_in_use(voice.owner)
            });
            // A start still queued cancels without a reply.
            if !still_open.unwrap_or(false) {
                self.borrowed = None;
            }
        } else if self.desktop.voice_cancel() {
            self.sync_voice(cx);
        }
        cx.notify();
    }

    /// Whether the mic is opening or open for this composer.
    pub(super) fn dictating(&self, cx: &App) -> bool {
        if self.borrowed.is_some() {
            return matches!(
                self.composer_phase(cx),
                VoicePhase::Starting | VoicePhase::Recording
            );
        }
        self.voice_lent.is_none() && self.desktop.voice().recording()
    }

    pub(crate) fn can_cancel_voice(&self) -> bool {
        self.desktop.voice().can_cancel()
    }

    /// Esc while the mic is opening or open: the recording closes before
    /// anything else Esc would stop (the abort chain's close step). The
    /// provisional region leaves with it; the user's draft stays.
    pub(super) fn voice_escape(&mut self, cx: &mut Context<Self>) -> bool {
        let can_cancel = match &self.borrowed {
            Some(voice) => voice
                .lender
                .upgrade()
                .is_some_and(|peer| peer.read(cx).can_cancel_voice()),
            None => self.voice_lent.is_none() && self.can_cancel_voice(),
        };
        if can_cancel {
            self.voice_send_pending = false;
            self.in_window(cx, |this, window, cx| {
                this.voice_remove_provisional(window, cx);
            });
            self.cancel_voice(cx);
            true
        } else {
            false
        }
    }

    /// Enter or send while recording: cut the transcription; its final text
    /// commits over the provisional region and submits once. A second send
    /// while the cut is awaiting its transcript starts nothing.
    pub(super) fn voice_send_cut(&mut self, cx: &mut Context<Self>) {
        if let Some(voice) = &self.borrowed {
            if !voice.dropped
                && let Some(peer) = voice.lender.upgrade()
                && peer.update(cx, |peer, cx| peer.stop_voice(cx))
            {
                self.voice_send_pending = true;
            }
        } else if self.desktop.voice_stop() {
            self.voice_send_pending = true;
            self.sync_voice(cx);
        }
        cx.notify();
    }

    /// The backend or conversation was replaced: voice owns nothing any
    /// more. The tracking detaches and any recognized text stays in the
    /// draft as plain text — never clobbered on a reset.
    pub(super) fn voice_detach(&mut self) {
        self.voice_provisional.detach();
        self.voice_send_pending = false;
    }

    /// Voice finished writing the composer. Its Change events arrive after
    /// this (once the outermost update ends), so the length the composer
    /// now has is recorded as already seen: the text voice wrote is not
    /// typing and blows no kiss (a kiss per partial kept the frame loop
    /// busy for the whole dictation).
    pub(super) fn voice_done_writing(&mut self, cx: &App) {
        self.voice_writing = false;
        self.composer_len = self.composer.read(cx).value().len();
    }

    /// A composer change: keep the provisional region where the user's edit
    /// left it. Voice's own writes are guarded by `voice_writing`.
    pub(super) fn voice_provisional_check(&mut self, cx: &App) {
        if self.voice_writing {
            return;
        }
        self.voice_provisional.check(&self.composer, cx);
    }
}

/// The notice a voice error code is shown with: one locale key per code,
/// never the server's raw message.
pub(super) fn error_key(code: VoiceError) -> &'static str {
    match code {
        VoiceError::InvalidRequest => "session.voice.error.invalid_request",
        VoiceError::VoiceUnavailable => "session.voice.error.voice_unavailable",
        VoiceError::NotInstalled => "session.voice.error.not_installed",
        VoiceError::AlreadyInstalled => "session.voice.error.already_installed",
        VoiceError::AlreadyInstalling => "session.voice.error.already_installing",
        VoiceError::AlreadyRecording => "session.voice.error.already_recording",
        VoiceError::NotRecording => "session.voice.error.not_recording",
        VoiceError::CaptureFailed => "session.voice.error.capture_failed",
        VoiceError::MicrophoneMissing => "session.voice.error.microphone_missing",
        VoiceError::NoSpeech => "session.voice.error.no_speech",
        VoiceError::DecodeFailed => "session.voice.error.decode_failed",
        VoiceError::InstallFailed => "session.voice.error.install_failed",
    }
}
