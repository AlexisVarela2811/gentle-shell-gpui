//! What a session wrote to the other ones in one turn, a notice: in its panel,
//! who got it and what came of each one, and on its card, in a line, until the
//! user chooses that session.
//!
//! It is worked out from its conversation (`gentle_core::notices`), so what is
//! asked here opens and starts nothing.

use std::collections::{HashMap, HashSet};

use gentle_core::command_center::{End, SessionEntry, SessionState, one_line, without_marks};
use gentle_core::notices::{Notice, Recipient, State};
use gpui_kit::component::text::TextViewState;
use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::*;

use super::traffic::session;
use super::view::{SAID_MOST, choice, cut, reached, section, text};
use super::{CommandCenter, Place};
use crate::features::session::{SessionView, prose};
use crate::features::workspace::SessionKey;
use crate::shared::button::ActionButton;
use crate::shared::{language, ui};

/// The lines shown at first of a message, or of an answer.
const TEXT_LINES: usize = 4;

/// The sessions that got nothing shown at first.
const MISSED_MOST: usize = 5;

/// The letters that tell apart two sessions with no name.
const ID_LETTERS: usize = 8;

/// A text of the notice being read.
pub(super) struct NoticeText {
    shown: String,
    drawn: Entity<TextViewState>,
    /// All of it shows, not only its first lines.
    open: bool,
}

/// `one`, or `many` with how many they are.
fn counted(count: usize, one: String, many: String) -> String {
    match count {
        1 => one,
        _ => many.replace("{}", &count.to_string()),
    }
}

/// How many answered, when any did.
fn answered(notice: &Notice, cx: &App) -> Option<String> {
    let count = notice.count(State::Answered);
    let one = language::text(cx, "command_center.notice.answered_one");
    let many = language::text(cx, "command_center.notice.answered");
    (count > 0).then(|| counted(count, one, many))
}

/// How many it couldn't be sent to, when there is any.
fn failed(notice: &Notice, cx: &App) -> Option<String> {
    let count = notice.count(State::Failed);
    let one = language::text(cx, "command_center.notice.failed_one");
    let many = language::text(cx, "command_center.notice.failed");
    (count > 0).then(|| counted(count, one, many))
}

fn joined(parts: impl IntoIterator<Item = Option<String>>) -> String {
    let parts: Vec<_> = parts.into_iter().flatten().collect();
    parts.join(" · ")
}

/// What a card says of a notice: what a narrow one cuts isn't the failure.
fn mark(notice: &Notice, cx: &App) -> String {
    let told = notice.told();
    let words = language::text(cx, "command_center.notice.told");
    let told = (told > 0).then(|| words.replace("{}", &told.to_string()));
    joined([told, failed(notice, cx), answered(notice, cx)])
}

/// What the panel says of it, when `missed` sessions got nothing.
fn headline(notice: &Notice, missed: usize, cx: &App) -> String {
    let told = notice.told();
    if told == 0 {
        return joined([failed(notice, cx)]);
    }
    let words = match notice.to_many() {
        true => language::text(cx, "command_center.notice.told_of")
            .replacen("{}", &told.to_string(), 1)
            .replacen("{}", &(notice.recipients.len() + missed).to_string(), 1),
        false => language::text(cx, "command_center.notice.told_one"),
    };
    joined([Some(words), answered(notice, cx)])
}

impl CommandCenter {
    /// Who got a message of the notice of the session `key`, of `agent`: the
    /// session of the map it is, when it is there, and its name.
    pub(super) fn notified(
        &self,
        key: &SessionKey,
        agent: &Entity<SessionView>,
        to: &Recipient,
        cx: &App,
    ) -> (Option<SessionKey>, String) {
        let (party, name) = self.party(key, agent, &to.to, cx);
        let here = session(&party).and_then(|key| self.entry(key));
        // One whose server doesn't say what linked machines call it may have
        // heard it from one of them.
        let linked = || {
            let activation = to.activation()?;
            self.sessions.iter().find(|entry| {
                let agent = self.agent(&entry.key).filter(|_| entry.key != *key);
                agent.is_some_and(|agent| agent.read(cx).activation() == Some(activation))
            })
        };
        match (here.or_else(linked), &to.to) {
            (Some(entry), _) => (Some(entry.key.clone()), self.called(entry)),
            (None, End::Other { id, name: None }) => {
                let id: String = id.chars().take(ID_LETTERS).collect();
                (None, format!("{name} · {id}"))
            }
            _ => (None, name),
        }
    }

    /// The open sessions that got nothing of the notice of the session `key`,
    /// which `told` got. The ones that may have got it aren't there: any whose
    /// id isn't known, and the ones of other machines while it isn't known
    /// which of them did (`unsure`).
    fn missed(
        &self,
        key: &SessionKey,
        told: &HashSet<&SessionKey>,
        unsure: bool,
        cx: &App,
    ) -> Vec<&SessionEntry<SessionKey>> {
        let machine = |entry: &SessionEntry<SessionKey>| {
            let machine = entry.machine.as_ref();
            machine.map(|machine| machine.id.clone())
        };
        let own = self.entry(key).and_then(machine);
        let sessions = self.sessions.iter().filter(|entry| {
            let open = !matches!(entry.state, SessionState::Asleep | SessionState::Unopened);
            let agent = self.agent(&entry.key);
            let known = agent.is_some_and(|agent| agent.read(cx).pi_id().is_some());
            let sure = !unsure || machine(entry) == own;
            entry.key != *key && !told.contains(&entry.key) && open && known && sure
        });
        sessions.collect()
    }

    /// What each card says of its session's last notice, when it went to
    /// several and has something the user didn't see. Choosing the session is
    /// seeing it, while the panel shows its conversation; its card gets or loses
    /// that line only once the user leaves it, so the map doesn't move under its
    /// arrows: with no such notice any more, it says the last one.
    pub(super) fn notices_on_cards(&mut self, cx: &App) -> HashMap<SessionKey, String> {
        let chosen = self.recipient().filter(|to| to.subagent.is_none());
        let chosen = chosen.filter(|to| self.place(&to.talk, cx) == Place::Here);
        let chosen = chosen.map(|to| to.talk.key);
        self.marked.take_if(|(key, _)| chosen.as_ref() != Some(key));
        let mut marks = HashMap::new();
        for entry in &self.sessions {
            let agent = self.agent(&entry.key);
            let notice = agent.and_then(|agent| agent.read(cx).notice());
            let notice = notice.filter(Notice::to_many);
            let seen = self.seen_notices.get(&entry.key);
            let news = notice.as_ref().is_some_and(|notice| notice.is_news(seen));
            let mut says = notice.as_ref().map(|notice| mark(notice, cx));
            if chosen.as_ref() == Some(&entry.key) {
                let first = says.clone().filter(|_| news);
                let (_, held) = self.marked.get_or_insert((entry.key.clone(), first));
                if held.is_some() && says.is_some() {
                    *held = says;
                }
                says = held.clone();
                if let Some(notice) = notice {
                    self.seen_notices.insert(entry.key.clone(), notice.seen());
                }
            } else {
                says = says.filter(|_| news);
            }
            if let Some(says) = says {
                marks.insert(entry.key.clone(), says);
            }
        }
        marks
    }

    /// The last notice of the session `key`, of `agent`: what it says, who got
    /// it and what came of each one, and the sessions that got nothing.
    pub(super) fn render_notice(
        &mut self,
        key: &SessionKey,
        agent: &Entity<SessionView>,
        cx: &mut Context<Self>,
    ) -> Option<Div> {
        let notice = agent.read(cx).notice()?;
        // Another one comes folded.
        let read = self.notice_read.replace(notice.seen());
        if !read.is_some_and(|read| notice.is_the_one(&read)) {
            self.all_missed = false;
            self.notice_texts.clear();
        }
        let recipients = notice.recipients.iter();
        let who: Vec<_> = recipients
            .map(|one| self.notified(key, agent, one, cx))
            .collect();
        let mut missed = Vec::new();
        if notice.to_many() {
            let told = who.iter().filter_map(|(key, _)| key.as_ref()).collect();
            let mut both = notice.recipients.iter().zip(&who);
            let unsure = both.any(|(one, (key, _))| key.is_none() && one.activation().is_some());
            let sessions = self.missed(key, &told, unsure, cx).into_iter();
            missed.extend(sessions.map(|entry| (entry.key.clone(), self.called(entry))));
        }
        let told = headline(&notice, missed.len(), cx);
        let told = text("command-center-notice-told", Role::Paragraph, told);
        let same = notice.text();
        let whole = same.map(|text| self.render_notice_text("all".into(), text, agent, cx));
        let mut rows = Vec::new();
        for (ix, (one, (goes, name))) in notice.recipients.iter().zip(who).enumerate() {
            let (state, color) = match one.state() {
                State::Failed => ("command_center.notice.state.failed", ui::danger()),
                State::Answered => ("command_center.notice.state.answered", ui::success()),
                State::Sent => ("command_center.notice.state.sent", ui::muted()),
            };
            let state = language::text(cx, state);
            let id = format!("command-center-notice-to-{}", one.address);
            let row = self.notice_row(id, goes, name, Some(&state), cx);
            let row = row
                .debug_selector(move || format!("command-center-notice-to-{ix}"))
                .child(ui::chip(state, color).flex_none())
                .test_support();
            let own = same.is_none().then(|| {
                self.render_notice_text(format!("to-{}", one.address), &one.text, agent, cx)
            });
            let answer = one.answer.as_ref().map(|answer| {
                self.render_notice_text(format!("answer-{}", one.address), answer, agent, cx)
            });
            rows.push(v_flex().min_w_0().child(row).children(own).children(answer));
        }
        let missed = (!missed.is_empty()).then(|| self.render_missed(missed, cx));
        let title = language::text(cx, "command_center.notices");
        Some(
            section("command-center-notices", title)
                .debug_selector(|| "command-center-notice".into())
                .child(told)
                .children(whole)
                .children(rows)
                .children(missed),
        )
    }

    /// The sessions that got nothing: the first ones, or all of them.
    fn render_missed(&mut self, missed: Vec<(SessionKey, String)>, cx: &mut Context<Self>) -> Div {
        let count = missed.len();
        let one = language::text(cx, "command_center.notice.missed_one");
        let many = language::text(cx, "command_center.notice.missed");
        let title = counted(count, one, many);
        let shown = match self.all_missed {
            true => count,
            false => MISSED_MOST,
        };
        let rows = missed.into_iter().take(shown).enumerate();
        let rows: Vec<_> = rows
            .map(|(ix, (key, name))| {
                let id = format!("command-center-notice-missed-{key:?}");
                self.notice_row(id, Some(key), name, None, cx)
                    .debug_selector(move || format!("command-center-notice-missed-{ix}"))
                    .test_support()
            })
            .collect();
        let list = section("command-center-notice-left-out", title);
        let list = list.mt_1().children(rows);
        if count <= MISSED_MOST {
            return list;
        }
        let label = match self.all_missed {
            true => language::text(cx, "command_center.map.fewer"),
            false => language::text(cx, "command_center.tasks.more")
                .replace("{}", &(count - MISSED_MOST).to_string()),
        };
        let more = "command-center-notice-more-missed".to_owned();
        list.child(self.notice_button(more, label, cx, |this| {
            this.all_missed = !this.all_missed;
        }))
    }

    /// The row of the session called `name`, which chooses it when it `goes`
    /// to one of the map.
    fn notice_row(
        &mut self,
        id: String,
        goes: Option<SessionKey>,
        name: String,
        state: Option<&str>,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let heard = match state {
            Some(state) => format!("{name}, {state}"),
            None => name.clone(),
        };
        let row = match goes {
            Some(key) => {
                let focus = self.agent_focus.entry(id.clone());
                let focus = focus.or_insert_with(|| cx.focus_handle()).clone();
                self.follows(choice(SharedString::from(id), heard), &focus, cx)
                    .track_focus(&focus.tab_index(0).tab_stop(true))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        if this.pressed() {
                            this.choose(Some(key.clone()), window, cx);
                        }
                    }))
            }
            // As the others, with nothing to choose.
            None => h_flex()
                .id(SharedString::from(id))
                .role(Role::ListItem)
                .aria_label(heard)
                .w_full()
                .gap_3()
                .px_3()
                .py_1()
                .text_size(rems(13. / 16.)),
        };
        row.child(div().flex_1().min_w_0().truncate().child(name))
    }

    /// A small button under what it opens, brought in sight with the keyboard.
    fn notice_button(
        &mut self,
        id: String,
        label: String,
        cx: &mut Context<Self>,
        does: impl Fn(&mut Self) + 'static,
    ) -> Div {
        let focus = self.agent_focus.entry(id.clone());
        let focus = focus.or_insert_with(|| cx.focus_handle()).clone();
        let button = reached(ActionButton::new(SharedString::from(id.clone())))
            .debug_selector(move || id.clone())
            .xsmall()
            .ghost()
            .label(label)
            .on_click(cx.listener(move |this, _, _, cx| {
                if this.pressed() {
                    does(this);
                    cx.notify();
                }
            }));
        self.follows(h_flex().track_focus(&focus), &focus, cx)
            .child(button)
    }

    /// The `words` of a notice, known by `id` there: their first lines, or all
    /// of them.
    fn render_notice_text(
        &mut self,
        id: String,
        words: &str,
        agent: &Entity<SessionView>,
        cx: &mut Context<Self>,
    ) -> Div {
        let words = words.trim();
        let of = self.notice_texts.entry(id.clone());
        let of = of.or_insert_with(|| NoticeText {
            shown: String::new(),
            drawn: cx.new(|cx| TextViewState::markdown("", cx)),
            open: false,
        });
        let shown = match of.open {
            true => words.to_owned(),
            false => cut(words),
        };
        if of.shown != shown {
            of.drawn.update(cx, |drawn, cx| drawn.set_text(&shown, cx));
            of.shown.clone_from(&shown);
        }
        let open = of.open;
        let more = open || shown != words || of.drawn.read(cx).is_clamped();
        let markdown = prose(agent.downgrade(), &of.drawn);
        let markdown = match open {
            true => markdown,
            false => markdown.max_lines(TEXT_LINES),
        };
        let most = if open { usize::MAX } else { SAID_MOST };
        let name = format!("command-center-notice-text-{id}");
        let more = more.then(|| {
            let label = match open {
                true => language::text(cx, "command_center.said.less"),
                false => language::text(cx, "command_center.notice.more"),
            };
            let button = format!("command-center-notice-more-{id}");
            self.notice_button(button, label, cx, move |this| {
                if let Some(of) = this.notice_texts.get_mut(&id) {
                    of.open = !of.open;
                }
            })
        });
        v_flex()
            .min_w_0()
            .px_3()
            .pb_1()
            .gap_1()
            .child(
                div()
                    .id(SharedString::from(name.clone()))
                    .debug_selector(move || name.clone())
                    .role(Role::Paragraph)
                    .aria_label(one_line(&without_marks(&shown), most))
                    .min_w_0()
                    .child(markdown),
            )
            .children(more)
    }
}
