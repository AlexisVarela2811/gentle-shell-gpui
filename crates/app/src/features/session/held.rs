//! Messages sent and not yet accepted. Each keeps its draft until the agent
//! takes it, so one refused or lost comes back to the composer with a notice.
//! It is never sent again on its own.
//!
//! A connection lost with a message in flight says nothing of its fate: the
//! message waits for the next snapshot and comes back only if the
//! conversation does not show it. Nothing in the protocol identifies it
//! there, so it is told by its text and by how many equal ones came before;
//! in doubt it comes back.

use anyhow::Result;
use gentle_core::attachments::is_sent;
use gentle_core::message_queue::{QueuedMessage, parse};
use gentle_core::transcript::Item;
use gpui_kit::component::notification::Notification;
use gpui_kit::*;
use pi_rpc::remote::RequestTooLarge;
use serde_json::{Value, json};

use super::SessionView;
use super::command_center::Refused;
use super::message::Message;
use super::state::{Link, WeakLink};
use crate::shared::language;

/// It was never sent: its line is over the connection's limit.
const TOO_LARGE: &str = "session.submit.too_large";
/// The agent refused it, or it could not be sent.
const NOT_DELIVERED: &str = "session.submit.not_delivered";
/// Nobody knows whether the agent got it.
const MAYBE_DELIVERED: &str = "session.submit.maybe_delivered";

/// A message sent whose answer has not come.
pub(super) struct HeldDraft {
    id: u64,
    /// As it was written.
    draft: Message,
    /// The message as sent.
    message: String,
    sent_to: WeakLink,
    conversation: u64,
    /// How many equal messages the conversation may show without this one;
    /// `None` when the tab did not know the conversation.
    before: Option<usize>,
    /// It waits in the agent's queue, and a `clear_queue` on its way may take
    /// it out.
    queued: bool,
    /// The connection was lost before the answer.
    lost: bool,
}

/// Whether `error` is a request sent whose answer can no longer come.
pub(super) fn unanswered(error: &anyhow::Error) -> bool {
    error
        .downcast_ref::<std::io::Error>()
        .is_some_and(|error| error.kind() == std::io::ErrorKind::ConnectionAborted)
}

impl SessionView {
    /// Keep `draft` until the agent answers for `message`, about to be sent.
    pub(super) fn hold(&mut self, message: &str, draft: Message) -> u64 {
        self.hold_as(message, draft, false)
    }

    /// Keep each of `rows`, the agent's queue as shown, until the agent
    /// answers the `clear_queue` about to be sent: once out of the queue they
    /// are nowhere else. One that an earlier `clear_queue` on its way already
    /// keeps is not kept twice.
    pub(super) fn hold_queue(&mut self, rows: &[QueuedMessage]) -> Vec<u64> {
        let queued = self.held.iter().filter(|held| held.queued);
        let mut kept: Vec<String> = queued.map(|held| held.message.clone()).collect();
        let mut ids = Vec::new();
        for row in rows {
            if let Some(at) = kept.iter().position(|kept| kept == row.text.trim()) {
                kept.swap_remove(at);
            } else {
                ids.push(self.hold_as(&row.text, Message::only_words(&row.text), true));
            }
        }
        ids
    }

    fn hold_as(&mut self, message: &str, draft: Message, queued: bool) -> u64 {
        self.held_seq += 1;
        if let Some(link) = self.link() {
            let before = self.equal_before(message, draft.attached.images.len(), queued);
            self.held.push(HeldDraft {
                id: self.held_seq,
                draft,
                message: message.trim().to_string(),
                sent_to: link.downgrade(),
                conversation: self.conversation(),
                before,
                queued,
                lost: false,
            });
        }
        self.held_seq
    }

    /// The answer to held message `id`: accepted, its draft goes; refused or
    /// never sent, it comes back now; lost, it waits for the snapshot. The
    /// response data, or `None` with the error reported as any request's.
    pub(super) fn held_answered(
        &mut self,
        id: u64,
        result: Result<Value>,
        cx: &mut Context<Self>,
    ) -> Option<Value> {
        match &result {
            Ok(_) => self.release(&[id]),
            Err(error) if unanswered(error) => self.lose(&[id], cx),
            Err(error) => {
                let too_large = error.is::<RequestTooLarge>();
                let notice = if too_large { TOO_LARGE } else { NOT_DELIVERED };
                let refused = self.held.extract_if(.., |held| held.id == id).collect();
                self.give_back(refused, notice, cx);
                if too_large {
                    return None;
                }
            }
        }
        self.report(result)
    }

    /// `message`, sent from outside the composer, didn't go, and nothing else
    /// gives it back. What its agent said is in the conversation already.
    pub(crate) fn not_taken(&mut self, message: Message, why: &Refused, cx: &mut Context<Self>) {
        if let Refused::Unfit(why) = why {
            self.report(Err(anyhow::anyhow!(why.clone())));
        }
        self.in_window(cx, move |this, window, cx| {
            this.put_ahead(message, window, cx);
            this.toast(Notification::warning(language::text(cx, NOT_DELIVERED)), cx);
        });
    }

    /// Held messages `ids` need their drafts no more.
    pub(super) fn release(&mut self, ids: &[u64]) {
        self.held.retain(|held| !ids.contains(&held.id));
    }

    /// The answer for held messages `ids` was lost: the last one shows as
    /// pending until the conversation tells.
    pub(super) fn lose(&mut self, ids: &[u64], cx: &mut Context<Self>) {
        for held in self.held.iter_mut().filter(|held| ids.contains(&held.id)) {
            held.lost = true;
            let shown = self.live.pending.as_ref();
            if shown.is_none_or(|pending| pending.text != held.message) {
                let images = held.draft.attached.images.iter();
                let images = images.map(|a| a.image.clone()).collect();
                let base = self.transcript.items.len();
                self.live.expect_reply(&held.message, images, base, false);
            }
        }
        self.settle_held(cx);
    }

    /// Whether the conversation shown is the current attachment's. A request
    /// lost was sent before that attachment, so its snapshot came after it.
    fn conversation_known(&self) -> bool {
        match (self.link(), self.shown_attachment) {
            (Some(Link::Remote(session)), Some(attachment)) => {
                session.current_snapshot(&json!({"attachment": attachment}))
            }
            _ => false,
        }
    }

    /// Settle the messages whose answer never comes, once the conversation
    /// after them is known: the ones it shows arrived, the others come back.
    /// The snapshot and the failed requests can come in either order, so both
    /// call this, and it runs after the failures already on their way.
    pub(super) fn settle_held(&mut self, cx: &mut Context<Self>) {
        if self.held.is_empty() {
            return;
        }
        self.in_window(cx, |this, _, cx| {
            let Some(link) = this.link().filter(|_| this.conversation_known()) else {
                return;
            };
            let settled: Vec<HeldDraft> = this
                .held
                .extract_if(.., |held| held.lost || !held.sent_to.is(&link))
                .collect();
            let (arrived, missing): (Vec<_>, Vec<_>) =
                settled.into_iter().partition(|held| this.arrived(held));
            for held in &arrived {
                this.drop_pending(&held.message);
            }
            this.give_back(missing, MAYBE_DELIVERED, cx);
            this.sync_view(cx);
            cx.notify();
        });
    }

    /// The agent is gone and nothing will tell what it got: every message
    /// held comes back.
    pub(super) fn give_back_held(&mut self, cx: &mut Context<Self>) {
        let held = std::mem::take(&mut self.held);
        self.give_back(held, MAYBE_DELIVERED, cx);
    }

    /// The turn not seen yet is over and its agent goes on, but nothing it
    /// sent says so: every such end comes here. What is `left` in its queue
    /// would go behind the next message, so it is taken out and comes back;
    /// then a restart that waited for the turn goes. What the agent no longer
    /// has either went with a turn since or, `after_a_gap` in what the tab
    /// heard, may be nowhere: then it comes back too.
    pub(super) fn unseen_turn_over(
        &mut self,
        left: Vec<QueuedMessage>,
        after_a_gap: bool,
        cx: &mut Context<Self>,
    ) {
        self.live.unseen = None;
        if !left.is_empty() {
            let rows = self.hold_queue(&left);
            self.request(
                json!({"type": "clear_queue"}),
                cx,
                move |this, result, cx| this.left_taken_out(&rows, left, after_a_gap, result, cx),
            );
        }
        // It does not wait for that answer: what is held comes back with it.
        if self.backend.restart_pending {
            self.in_window(cx, |this, window, cx| {
                this.restart_if_due(window, cx);
            });
        }
    }

    /// The answer to [`Self::unseen_turn_over`]'s `clear_queue`, for the
    /// messages `left`, held as `rows`.
    fn left_taken_out(
        &mut self,
        rows: &[u64],
        left: Vec<QueuedMessage>,
        after_a_gap: bool,
        result: Result<Value>,
        cx: &mut Context<Self>,
    ) {
        if result.as_ref().is_err_and(unanswered) {
            return self.lose(rows, cx);
        }
        let ours = |held: &mut HeldDraft| rows.contains(&held.id);
        let held: Vec<HeldDraft> = self.held.extract_if(.., ours).collect();
        let Some(data) = self.report(result) else {
            // They are still in the agent's queue.
            if self.activity.queue.is_empty() {
                self.activity.queue = left;
            }
            return;
        };
        let mut returned = parse(&data);
        let (mut taken, gone): (Vec<_>, Vec<_>) = held.into_iter().partition(|held| {
            let at = returned
                .iter()
                .position(|it| it.text.trim() == held.message);
            at.map(|at| returned.remove(at)).is_some()
        });
        // Queued meanwhile, from another client or this one: out of the queue
        // too, they are nowhere else.
        for other in returned {
            let id = self.hold(&other.text, Message::only_words(&other.text));
            taken.extend(self.held.extract_if(.., |held| held.id == id));
        }
        if after_a_gap {
            self.give_back(gone, MAYBE_DELIVERED, cx);
        }
        self.give_back(taken, NOT_DELIVERED, cx);
    }

    /// The agent goes, or its conversation does, in a turn not seen yet: what
    /// it had queued goes along, so it is held to come back.
    pub(super) fn hold_unseen_queue(&mut self) -> Vec<u64> {
        if self.live.unseen.take().is_none() {
            return Vec::new();
        }
        let left = std::mem::take(&mut self.activity.queue);
        self.hold_queue(&left)
    }

    /// Held messages `ids` come back: nobody knows whether they arrived.
    pub(super) fn give_back_ids(&mut self, ids: &[u64], cx: &mut Context<Self>) {
        let ours = |held: &mut HeldDraft| ids.contains(&held.id);
        let held = self.held.extract_if(.., ours).collect();
        self.give_back(held, MAYBE_DELIVERED, cx);
    }

    /// How many user messages shown say `text`, whatever their images: a
    /// queued one is known by its text only.
    pub(super) fn times_shown(&self, text: &str) -> usize {
        let equal = |item: &&Item| {
            matches!(item, Item::User { text: shown, images }
                if is_sent(shown, images.len(), text, images.len()))
        };
        self.transcript.items.iter().filter(equal).count()
    }

    /// Put `held`, in the order sent, back in the composer, and say why.
    fn give_back(&mut self, held: Vec<HeldDraft>, notice: &'static str, cx: &mut Context<Self>) {
        if held.is_empty() {
            return;
        }
        for held in &held {
            self.drop_pending(&held.message);
        }
        self.in_window(cx, move |this, window, cx| {
            // Each goes ahead of what is there: the last one first.
            for held in held.into_iter().rev() {
                this.put_ahead(held.draft, window, cx);
            }
            this.toast(Notification::warning(language::text(cx, notice)), cx);
        });
    }

    /// Stop showing `message` as pending.
    pub(super) fn drop_pending(&mut self, message: &str) {
        let shown = self.live.pending.as_ref();
        if shown.is_some_and(|pending| pending.text == message.trim()) {
            self.live.reply_failed();
        }
    }

    fn arrived(&self, held: &HeldDraft) -> bool {
        held.conversation == self.conversation()
            && held.before.is_some_and(|before| {
                self.equal_shown(&held.message, held.draft.attached.images.len()) > before
            })
    }

    /// The user messages shown that say `message` with its images, `count`.
    fn equal_shown(&self, message: &str, count: usize) -> usize {
        let equal = |item: &&Item| {
            matches!(item, Item::User { text, images }
                if is_sent(text, images.len(), message, count))
        };
        self.transcript.items.iter().filter(equal).count()
    }

    /// How many messages equal to `message` the conversation shows or is
    /// about to: queued, in flight, or accepted and not shown yet. One that
    /// is itself `queued` counts only those held before it. `None` when what
    /// the tab shows is not all of its live end, or not read yet.
    fn equal_before(&self, message: &str, images: usize, queued: bool) -> Option<usize> {
        if !self.conversation_known() || !self.conversation_read || self.history.is_detached() {
            return None;
        }
        let equal = |text: &str| text.trim() == message.trim();
        let queue: &[_] = if queued { &[] } else { &self.activity.queue };
        let accepted = self.live.accepted_unseen(&self.transcript.items);
        Some(
            self.equal_shown(message, images)
                + queue.iter().filter(|queued| equal(&queued.text)).count()
                + self.held.iter().filter(|held| equal(&held.message)).count()
                + usize::from(accepted.is_some_and(equal)),
        )
    }
}
