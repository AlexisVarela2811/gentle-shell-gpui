//! What window screens read from this tab's Gentle Shell over the Desktop
//! channel (`state::desktop::reads`): whether to ask it at all, queueing a
//! read, and handing the screen its answer. The Sessions browser, Usage ›
//! Local stats and Configuration's update status ask the window's active
//! agent tab; with a Shell that does not advertise a method they keep their
//! own path.

use std::time::Duration;

use gentle_core::sessions::file_session_id;
use gpui_kit::*;
use pi_rpc::desktop_rpc::{DesktopMethod, SessionsScope};

use super::SessionView;
use super::state::BackendStatus;
use super::state::desktop::reads::{
    Applied, ReadFailure, ReadOutcome, ReadRequest, ReadSupport, ReadTicket,
};
use crate::shared::language;

/// How long a read answered `session_switching` waits before it is sent
/// again: the switch in flight answers first.
const RETRY_DELAY: Duration = Duration::from_millis(300);

/// How long a screen waits for a tab still probing its Shell before it takes
/// its own path: a starting backend must not keep a screen empty.
pub(crate) const READ_DECIDE_WAIT: Duration = Duration::from_secs(3);

/// How long a tab waits for its Shell to say what it offers, once it is up,
/// before it gives up the conversation it was opened for: a cold start takes
/// a while.
const OFFER_WAIT: Duration = Duration::from_secs(60);

/// The saved conversation a tab was opened for, when only its id is known:
/// its Shell goes to it once it is up.
pub(super) struct Awaited {
    id: String,
    /// Where the id is looked for (the project, when `None`).
    scope: Option<SessionsScope>,
    /// The switch asked of the Shell.
    ticket: Option<ReadTicket>,
    /// Ends the wait for a Shell that never says what it offers.
    limit: Option<Task<()>>,
    _changes: Subscription,
}

impl SessionView {
    /// Whether a screen asks this tab for `method`. A backend that failed or
    /// exited has nobody to ask: the screen's own path. A session asleep has
    /// an agent that only starts for a message, so the screen keeps its own
    /// path too rather than wake it for a read nobody asked of it.
    pub(crate) fn read_support(&self, method: DesktopMethod) -> ReadSupport {
        if !self.asks_on_its_own() {
            return ReadSupport::Legacy;
        }
        match self.backend.status {
            BackendStatus::Failed(_) | BackendStatus::FolderMissing | BackendStatus::Exited(_) => {
                ReadSupport::Legacy
            }
            BackendStatus::Starting | BackendStatus::Ready(_) => self.desktop.reads_support(method),
        }
    }

    /// Queue `request`; its answer arrives as an outcome for the returned
    /// ticket ([`Self::take_read`]), and the tab notifies its observers then.
    pub(crate) fn read(
        &mut self,
        request: ReadRequest,
        cx: &mut Context<Self>,
    ) -> Result<ReadTicket, ReadFailure> {
        let ticket = self.desktop.reads_enqueue(request)?;
        self.sync_config(cx);
        Ok(ticket)
    }

    /// The answer to `ticket`, once, if it arrived.
    pub(crate) fn take_read(&mut self, ticket: ReadTicket) -> Option<ReadOutcome> {
        self.desktop.reads_take(ticket)
    }

    /// Go to the saved conversation `id`, looked for in `scope`, as soon as
    /// this tab's Shell can: for a tab opened for a conversation whose file
    /// this computer doesn't have. Nothing is sent to the agent until then.
    pub(crate) fn resume_by_id(
        &mut self,
        id: String,
        scope: Option<SessionsScope>,
        cx: &mut Context<Self>,
    ) {
        self.awaited = Some(Awaited {
            id,
            scope,
            ticket: None,
            limit: None,
            _changes: cx.observe_self(Self::sync_awaited),
        });
        self.sync_awaited(cx);
        cx.notify();
    }

    /// The saved conversation picked for this tab and not here yet, by id:
    /// awaited until its Shell can go to it, or asked of the Shell.
    pub(super) fn going_to(&self) -> Option<&str> {
        let awaited = self.awaited.as_ref().map(|awaited| awaited.id.as_str());
        awaited.or_else(|| self.desktop.switching())
    }

    /// The Pi id of the conversation the tab is about to show, else of the
    /// one it shows: as its backend named it, or as its file is named until
    /// then. The one answer to "is this conversation open?" for an agent.
    pub(crate) fn conversation_id(&self) -> Option<&str> {
        self.going_to()
            .or_else(|| file_session_id(self.file_ahead()?))
            .or_else(|| file_session_id(self.launching_session()?))
            .or_else(|| self.pi_id())
            .or_else(|| file_session_id(self.session_file.as_ref()?))
    }

    /// The tab changed: ask its Shell for the awaited conversation once it
    /// can answer, and settle its answer. A tab whose backend stopped keeps
    /// waiting for the next one.
    fn sync_awaited(&mut self, cx: &mut Context<Self>) {
        while let Some(awaited) = &self.awaited {
            let outcome = if let Some(ticket) = awaited.ticket {
                match self.take_read(ticket) {
                    Some(outcome) => outcome,
                    None => return,
                }
            } else {
                if self.stopped() || !self.asks_on_its_own() {
                    return;
                }
                let request = ReadRequest::SwitchSession {
                    id: awaited.id.clone(),
                    scope: awaited.scope,
                };
                let asked = match self.read_support(DesktopMethod::SwitchSession) {
                    ReadSupport::NotReady if self.desktop.gave_up() => {
                        self.stop_awaiting(cx);
                        return;
                    }
                    ReadSupport::NotReady => {
                        self.limit_wait(cx);
                        return;
                    }
                    ReadSupport::Rpc => self.read(request, cx),
                    ReadSupport::Legacy => Err(ReadFailure::NotOffered),
                };
                match asked {
                    Ok(ticket) => {
                        if let Some(awaited) = &mut self.awaited {
                            awaited.ticket = Some(ticket);
                            awaited.limit = None;
                        }
                        continue;
                    }
                    Err(failure) => ReadOutcome::Failed(failure),
                }
            };
            let why = match outcome {
                // The channel started over before it answered: ask again.
                ReadOutcome::Failed(ReadFailure::Dropped) => {
                    if let Some(awaited) = &mut self.awaited {
                        awaited.ticket = None;
                    }
                    continue;
                }
                ReadOutcome::Failed(failure) => Some(failure.message(&ReadFailure::words(cx))),
                ReadOutcome::Switched(switched) if switched.cancelled => {
                    Some(language::text(cx, "sessions.error.switch_cancelled"))
                }
                _ => None,
            };
            self.awaited = None;
            if let Some(why) = why {
                self.note(why, cx);
            }
            cx.notify();
        }
    }

    /// Bound the wait for what the Shell offers while it is up; one out of
    /// reach says so by itself, and is waited for anew once it is back.
    fn limit_wait(&mut self, cx: &mut Context<Self>) {
        let up = self.link().is_some() && !self.reconnecting;
        let Some(awaited) = &mut self.awaited else {
            return;
        };
        if !up {
            awaited.limit = None;
        } else if awaited.limit.is_none() {
            awaited.limit = Some(cx.spawn(async move |this, cx| {
                cx.background_executor().timer(OFFER_WAIT).await;
                let _ = this.update(cx, |this, cx| this.stop_awaiting(cx));
            }));
        }
    }

    /// The Shell never said whether it can go to the awaited conversation:
    /// the tab says so and is one like any other.
    fn stop_awaiting(&mut self, cx: &mut Context<Self>) {
        self.awaited = None;
        self.note(language::text(cx, "sessions.error.not_opened"), cx);
    }

    /// Send the next queued read once the shared slot is free.
    pub(super) fn sync_reads(&mut self, cx: &mut Context<Self>) {
        if !self.asks_on_its_own() {
            return;
        }
        let applied = self.desktop.reads_pump();
        if !applied.sends.is_empty() {
            self.apply_reads(applied, cx);
        }
    }

    /// Act on a reads decision. A `switch_session` that changed the session
    /// replaced it under this tab, exactly as Pi's own `switch_session` does:
    /// the conversation is forgotten, the channel re-probed (its event
    /// sequence restarted at 1) and everything re-read, `sessionFile`
    /// included, so resume-on-restart follows the new session.
    pub(super) fn apply_reads(&mut self, applied: Applied, cx: &mut Context<Self>) {
        if let Some(id) = &applied.switched {
            let switched = self.identity.ask(false);
            self.identity.answered(switched, true);
            self.identity.identified(id);
            self.reset_conversation();
            self.reset_desktop_channel();
            self.refresh_state(cx);
        }
        self.send_desktop(applied.sends, cx);
        let resync = self.desktop.flush_resync();
        self.send_desktop(resync, cx);
        if applied.retry {
            cx.spawn(async move |this, cx| {
                cx.background_executor().timer(RETRY_DELAY).await;
                let _ = this.update(cx, |this, cx| {
                    this.desktop.reads_release();
                    this.sync_config(cx);
                });
            })
            .detach();
        }
        self.settle_credentials(cx);
        self.settle_models_reload(cx);
        cx.notify();
    }
}
