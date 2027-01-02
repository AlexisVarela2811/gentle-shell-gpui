//! What the sessions, their subagents and the user tell each other, over the
//! map: a light goes with each message, by the way that joins both ends. What
//! it says is in the panel beside the map while that has nobody chosen, else
//! over who got it, or over who wrote to several; and nothing stays. The
//! chosen session has a curve to each one it wrote to or heard from; and the
//! last message is written under it all.
//!
//! Which ones are messages, their turns and the ways they take are
//! `gentle_core::command_center`'s. A frame is asked for only while a light
//! moves, or something comes in or goes.

use std::collections::HashMap;
use std::time::Duration;

use gentle_core::command_center::{
    At, End, LETTER_MOST, Letter, Light, Message, Note, PANEL_WIDTH, Party, Place, Said,
    SessionEntry, Site, Spot, TRAVEL, arc_between, curve_between, curve_to_box, enters, in_sight,
    length, one_line, seen_at, shares, stretch, way_from_you, way_to_subagent,
};
use gentle_core::intercom::plain_machine;
use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use super::map::{placed, sessions_text, unit};
use super::view::{PANEL_PAD, PANEL_RIGHT};
use super::{CommandCenter, Recipient};
use crate::features::remote;
use crate::features::session::SessionView;
use crate::features::workspace::SessionKey;
use crate::shared::{language, ui};

/// The light's head, px at 100 %, and what it leaves behind: how much of the
/// way, in how many parts, and how wide and strong the one by the head is. The
/// ones before are less and less.
const HEAD: f32 = 8.;
const TRAIL: f32 = 0.45;
const PARTS: usize = 14;
const TAPER: (f32, f32) = (3.5, 0.85);

/// How wide and strong what stays where it went is, and in how many pieces.
const THREAD: (f32, f32) = (1.5, 0.5);
const PIECES: usize = 40;

/// What a message says over a card: how wide, how tall each line, the room
/// around them and how far over the card, px at 100 %. In a line it fits in
/// the box's head, over the first row.
const NOTE: f32 = 236.;
const NOTE_LINE: f32 = 16.;
const NOTE_PAD: (f32, f32) = (10., 8.);
const NOTE_OVER: f32 = 4.;
/// The lines at most of its message.
const NOTE_LINES: usize = 3;
/// How tall it is as it begins to come out of the card.
const NOTE_OUT: f32 = 16.;
/// A note in the panel: the room around its words and over it, px at 100 %.
const NOTED_PAD: (f32, f32) = (12., 16.);
const NOTED_GAP: f32 = 12.;

/// The last message under the map and the room over it, and how far its words
/// come from, px at 100 %.
const LATEST: f32 = 24.;
const LATEST_OVER: f32 = 16.;
const RISES: f32 = 6.;

/// How wide and how strong a curve is.
const CURVE: (f32, f32) = (2., 0.9);
/// A curve's head, and the room around its middle that says its message.
const ARROW: f32 = 8.;
const SAYS: f32 = 24.;

type Told = Message<SessionKey>;

/// Where the map is while its lights are drawn.
pub(super) struct Sight {
    pub(super) boxes: Vec<Place>,
    pub(super) across: usize,
    pub(super) width: f32,
    pub(super) top: f32,
    pub(super) bottom: f32,
    pub(super) now: u64,
    /// Nothing moves.
    pub(super) calm: bool,
}

fn color(said: Said) -> Hsla {
    match said {
        Said::Task | Said::Message => ui::petal(),
        Said::Reply => ui::info(),
        Said::Question => ui::warning(),
        Said::Result => ui::success(),
        Said::Failure => ui::danger(),
    }
}

/// Paints `way` as wide as `wide`; px at 100 % from `origin`.
fn paint(way: &[At], wide: f32, color: Hsla, origin: Point<Pixels>, window: &mut Window) {
    let unit = unit(window);
    let mut points = way
        .iter()
        .map(|(x, y)| origin + point(unit * *x, unit * *y));
    let (Some(first), true) = (points.next(), way.len() > 1) else {
        return;
    };
    let mut line = PathBuilder::stroke(unit * wide);
    line.move_to(first);
    points.for_each(|at| line.line_to(at));
    if let Ok(line) = line.build() {
        window.paint_path(line, color);
    }
}

/// How many lines the `words` of a note take in `wide` px at 100 %, inside the
/// line around it.
fn note_lines(words: &str, wide: f32, window: &Window) -> usize {
    let run = window.text_style().to_run(words.len());
    let size = rems(0.75).to_pixels(window.rem_size());
    let room = unit(window) * wide - px(2.);
    let text = window.text_system();
    let lines = text.shape_text(words.to_owned().into(), size, &[run], Some(room), None);
    let lines = lines.map_or(1, |lines| {
        let lines = lines.iter().map(|line| line.wrap_boundaries().len() + 1);
        lines.sum()
    });
    lines.max(1)
}

/// Something painted over all the map.
fn painted(paint: impl FnOnce(Point<Pixels>, &mut Window) + 'static) -> AnyElement {
    canvas(
        |_, _, _| {},
        move |bounds, _, window, _| paint(bounds.origin, window),
    )
    .absolute()
    .size_full()
    .into_any_element()
}

pub(super) fn session(party: &Party<SessionKey>) -> Option<&SessionKey> {
    match party {
        Party::Session(key) => Some(key),
        _ => None,
    }
}

impl CommandCenter {
    pub(super) fn now(&self, cx: &App) -> u64 {
        let now = cx.background_executor().now();
        now.saturating_duration_since(self.began).as_millis() as u64
    }

    /// Who the `end` of a message is on the map, seen from the session `key`,
    /// of `agent`, and what it is called.
    pub(super) fn party(
        &self,
        key: &SessionKey,
        agent: &Entity<SessionView>,
        end: &End,
        cx: &App,
    ) -> (Party<SessionKey>, String) {
        let called = |key: &SessionKey, agent: &Entity<SessionView>| {
            let entry = self.entry(key).map(|entry| entry.title.clone());
            entry.unwrap_or_else(|| agent.read(cx).title())
        };
        match end {
            End::Itself => (Party::Session(key.clone()), called(key, agent)),
            End::Subagent(id) => {
                let mut subagents = agent.read(cx).subagents().into_iter();
                let name = subagents.find(|subagent| subagent.id == *id);
                let name = name.map(|subagent| subagent.name);
                let name = name.unwrap_or_else(|| language::text(cx, "command_center.a_subagent"));
                (Party::Subagent(key.clone(), id.clone()), name)
            }
            End::Other { id, name } => {
                let mut agents = self.agents.iter();
                let found = agents.find_map(|(key, agent)| {
                    let agent = agent.upgrade()?;
                    agent.read(cx).answers_to(id).then_some((key, agent))
                });
                match found {
                    Some((key, agent)) => (Party::Session(key.clone()), called(key, &agent)),
                    None => {
                        let other = || language::text(cx, "command_center.another_session");
                        (Party::Away, name.clone().unwrap_or_else(other))
                    }
                }
            }
            End::Linked {
                machine,
                session,
                activation,
            } => {
                let there = remote::Machine::linked_as(machine, cx);
                let there = there.filter(|id| self.other_box(key, id).is_some());
                let exact = activation
                    .as_ref()
                    .and_then(|activation| self.activated(key, there.as_deref(), activation, cx));
                if let Some(entry) = exact {
                    return (Party::Session(entry.key.clone()), entry.title.clone());
                }
                let machine = plain_machine(machine);
                let name = match session {
                    Some(session) => format!("{session} · {machine}"),
                    None => language::text(cx, "command_center.agent_on").replace("{}", machine),
                };
                (there.map_or(Party::Away, Party::Machine), name)
            }
        }
    }

    /// The session of the map that linked machines call `activation`, as its
    /// server lists it: on the machine `there`, when that is known, and never
    /// the session `key`. None unless it is exactly one.
    fn activated(
        &self,
        key: &SessionKey,
        there: Option<&str>,
        activation: &str,
        cx: &App,
    ) -> Option<&SessionEntry<SessionKey>> {
        let mut found = self.sessions.iter().filter(|entry| {
            let machine = entry.machine.as_ref().map(|machine| machine.id.as_str());
            if entry.key == *key || there.is_some() && there != machine {
                return false;
            }
            self.served_at(&entry.key, cx)
                .is_some_and(|(machine, session)| {
                    remote::activation(&machine, &session, cx) == Some(activation)
                })
        });
        found.next().filter(|_| found.next().is_none())
    }

    /// The session `key`, of `agent`, wrote or got `letter` now.
    pub fn heard(
        &mut self,
        key: &SessionKey,
        agent: &Entity<SessionView>,
        letter: &Letter,
        cx: &mut Context<Self>,
    ) {
        let party = |end: &End| self.party(key, agent, end, cx);
        let linked = [&letter.from, &letter.to];
        let linked = linked.iter().any(|end| matches!(end, End::Linked { .. }));
        let ((from, writes), (to, gets)) = (party(&letter.from), party(&letter.to));
        let message = Message {
            from,
            to,
            names: (writes, gets),
            said: letter.said,
            text: letter.text.clone(),
        };
        let unsure = matches!(message.from, Party::Away) || matches!(message.to, Party::Away);
        if !linked && !unsure {
            return self.tell(message, letter.id.clone(), cx);
        }
        let (seen, now, id) = (self.shows, self.now(cx), letter.id.clone());
        if linked {
            self.traffic.tell_end(message, id, seen, now);
        } else {
            self.traffic.tell_unsure(message, id, seen, now);
        }
        cx.notify();
    }

    /// The session `key` runs an `ssh` to `destination` now, in a command that
    /// names these `sessions`. Only one to another machine of the map is told: it
    /// goes to its session that is named, else to its box.
    pub fn ran_ssh(
        &mut self,
        key: &SessionKey,
        destination: &str,
        sessions: &[String],
        cx: &mut Context<Self>,
    ) {
        let Some(entry) = self.entry(key) else {
            return;
        };
        let here = entry.machine.is_none();
        let machine = remote::Machine::reached_by_ssh(destination, here, cx);
        let Some(machine) = machine.and_then(|id| self.other_box(key, &id)) else {
            return;
        };
        let (to, gets) = match self.named_on(&machine.id, sessions, cx) {
            Some(there) => (Party::Session(there.key.clone()), &there.title),
            None => (Party::Machine(machine.id.clone()), &machine.name),
        };
        let message = Message {
            from: Party::Session(key.clone()),
            to,
            names: (entry.title.clone(), gets.clone()),
            said: Said::Message,
            text: one_line(&format!("ssh {destination}"), LETTER_MOST),
        };
        self.tell(message, None, cx);
    }

    /// The session of the map that is the only one of these `sessions`, by their
    /// ids, that the machine `machine` lists now.
    fn named_on(
        &self,
        machine: &str,
        sessions: &[String],
        cx: &App,
    ) -> Option<&SessionEntry<SessionKey>> {
        let lists = remote::Machine::connected(machine, cx)?;
        let lists = lists.sessions_known().then_some(&lists.sessions)?;
        let mut named = sessions
            .iter()
            .filter(|id| lists.iter().any(|listed| listed.id == **id));
        let (id, None) = (named.next()?, named.next()) else {
            return None;
        };
        self.sessions.iter().find(|entry| {
            let at = self.served_at(&entry.key, cx);
            at.is_some_and(|(on, session)| on == machine && session == *id)
        })
    }

    /// The machine `id` when the map has a box for it, and it isn't the one
    /// where the session `key` is.
    fn other_box(&self, key: &SessionKey, id: &str) -> Option<&Site> {
        let own = self.entry(key)?.machine.as_ref();
        let mut machines = self.sessions.iter().filter_map(|on| on.machine.as_ref());
        let found = machines.find(|machine| machine.id == id)?;
        own.is_none_or(|own| own.id != id).then_some(found)
    }

    /// The conversation of the session `key` has a new message of the user,
    /// wherever it was written: another exchange begins. The map doesn't say
    /// it: one sent from here was told then ([`Self::you_said`]).
    pub fn user_wrote(&mut self, key: &SessionKey, cx: &mut Context<Self>) {
        let now = self.now(cx);
        self.traffic.turn(&Party::Session(key.clone()), now);
        cx.notify();
    }

    /// The session `key` was given the user's `text`. It may wait there for its
    /// turn, or be no message: by itself it begins no exchange.
    pub(super) fn you_said(
        &mut self,
        key: &SessionKey,
        said: Said,
        text: &str,
        cx: &mut Context<Self>,
    ) {
        let entry = self.entry(key).map(|entry| entry.title.clone());
        let name = entry.or_else(|| Some(self.agent(key)?.read(cx).title()));
        let name = name.unwrap_or_else(|| language::text(cx, "command_center.new_session"));
        let message = Message {
            from: Party::You,
            to: Party::Session(key.clone()),
            names: (language::text(cx, "command_center.you"), name),
            said,
            text: one_line(text, LETTER_MOST),
        };
        self.tell(message, None, cx);
    }

    /// The user's `text` didn't reach the session `key` after all: the map
    /// doesn't say so any more.
    pub(super) fn unsaid(&mut self, key: &SessionKey, text: &str, cx: &App) {
        let text = one_line(text, LETTER_MOST);
        let ours = |told: &Told| {
            told.from == Party::You && session(&told.to) == Some(key) && told.text == text
        };
        let now = self.now(cx);
        self.traffic.unsaid(ours, now);
    }

    fn tell(&mut self, message: Told, id: Option<String>, cx: &mut Context<Self>) {
        let now = self.now(cx);
        // The minimal view has no way to a subagent for a light to wait for.
        let seen = self.shows && !(self.map.minimal && message.with_a_subagent());
        self.traffic.tell(message, id, seen, now);
        cx.notify();
    }

    /// What who writes and who gets a message are called now, or were then when
    /// they are gone: a new session gets its name later.
    fn names(&self, told: &Told, cx: &App) -> (String, String) {
        let now = |party: &Party<SessionKey>, then: &String| {
            let now = match party {
                Party::Session(key) => self.entry(key).map(|entry| entry.title.clone()),
                Party::Subagent(key, id) => self.agent(key).and_then(|agent| {
                    let mut subagents = agent.read(cx).subagents().into_iter();
                    let subagent = subagents.find(|subagent| subagent.id == *id);
                    subagent.map(|subagent| subagent.name)
                }),
                Party::You | Party::Machine(_) | Party::Away => None,
            };
            now.unwrap_or_else(|| then.clone())
        };
        let (writes, gets) = &told.names;
        (now(&told.from, writes), now(&told.to, gets))
    }

    /// Who wrote to whom and what, as a screen reader hears it.
    fn says(&self, told: &Told, cx: &App) -> String {
        let (from, to) = self.names(told, cx);
        language::text(cx, "command_center.told")
            .replacen("{from}", &from, 1)
            .replacen("{to}", &to, 1)
            .replacen("{text}", &told.text, 1)
    }

    /// The last sessions of the map that wrote to each other, or to a machine,
    /// and all the ones the `chosen` one has an arrow with.
    pub(super) fn tied(&self, chosen: Option<&SessionKey>) -> Vec<SessionKey> {
        let chosen = chosen.map(|chosen| Party::Session(chosen.clone()));
        let its = chosen
            .iter()
            .flat_map(|chosen| self.traffic.exchange(chosen));
        let between = self.traffic.last_pairs().chain(its).map(|tie| &tie.message);
        let ends = between.map(|told| [&told.from, &told.to]);
        let here = ends.filter(|ends| {
            ends.iter().all(|party| match party {
                Party::Session(key) => self.entry(key).is_some(),
                party => matches!(party, Party::Machine(_)),
            })
        });
        here.flatten().filter_map(session).cloned().collect()
    }

    /// What each session's card says of who it wrote to, or who wrote to it,
    /// when no arrow does: in one column, and when the other isn't on the map.
    pub(super) fn told_in_words(
        &self,
        across: usize,
        on_map: impl Fn(&Party<SessionKey>) -> bool,
        cx: &App,
    ) -> HashMap<SessionKey, String> {
        let mut words = HashMap::new();
        for told in self.traffic.last_pairs().map(|tie| &tie.message) {
            let (writes, gets) = self.names(told, cx);
            for (me, other, way, name) in [
                (&told.from, &told.to, "→", gets),
                (&told.to, &told.from, "←", writes),
            ] {
                let arrow = across > 1 && on_map(other);
                if let Some(key) = session(me).filter(|_| !arrow) {
                    words.insert(key.clone(), format!("{way} {name}: {}", told.text));
                }
            }
        }
        words
    }

    /// Where the card of the session `key` is, under the map's `lead`.
    fn card_of(&self, key: &SessionKey) -> Option<Place> {
        let row = self.map.row(&Spot::Session(key.clone()))?;
        let place = row.place;
        row.card.then_some(Place {
            top: place.top + self.map.lead,
            ..place
        })
    }

    /// The curve that joins both ends of `told`.
    fn way_between(&self, told: &Told, sight: &Sight) -> Option<Vec<At>> {
        let card = |key| self.card_of(key);
        let to_box = |key, id| Some(curve_to_box(card(key)?, self.map.box_of(id)?, sight.width));
        match (&told.from, &told.to) {
            (Party::Session(from), Party::Session(to)) => {
                Some(curve_between(card(from)?, card(to)?, sight.width))
            }
            (Party::Session(key), Party::Machine(id)) => to_box(key, id),
            (Party::Machine(id), Party::Session(key)) => {
                let mut way = to_box(key, id)?;
                way.reverse();
                Some(way)
            }
            _ => None,
        }
    }

    /// The way of a message on the map, when both ends are there.
    fn way(&self, told: &Told, sight: &Sight, cx: &App) -> Vec<At> {
        let way = match (&told.from, &told.to) {
            (Party::You, to @ Party::Session(_)) => self.stands(to, cx).and_then(|to| {
                let within = sight.boxes.iter().find(|within| holds(within, &to))?;
                Some(way_from_you(*within, to))
            }),
            (Party::Session(from), Party::Session(to)) => {
                let ends = self.card_of(from).zip(self.card_of(to));
                ends.map(|(from, to)| arc_between(from, to, sight.width))
            }
            (Party::Session(_), Party::Machine(_)) | (Party::Machine(_), Party::Session(_)) => {
                self.way_between(told, sight)
            }
            (Party::Session(_), to @ Party::Subagent(..)) => self.way_to(to, cx),
            (from @ Party::Subagent(..), Party::Session(_)) => {
                let mut way = self.way_to(from, cx).unwrap_or_default();
                way.reverse();
                Some(way)
            }
            _ => None,
        };
        way.unwrap_or_default()
    }

    /// The line of its session's card a subagent is on, or the one that counts
    /// it with the rest.
    pub(super) fn line_of(&self, key: &SessionKey, id: &str, cx: &App) -> Option<usize> {
        let row = self.map.row(&Spot::Session(key.clone()))?;
        let last = row.stops.clone().last()?;
        let showing = self.showing(&self.map.folds, key, cx);
        let mut agents = self.subagents_on(key, showing, cx).into_iter();
        let line = agents.position(|agent| agent.id == id);
        line.or(row.folds.then_some(last))
    }

    fn way_to(&self, subagent: &Party<SessionKey>, cx: &App) -> Option<Vec<At>> {
        let Party::Subagent(key, id) = subagent else {
            return None;
        };
        let line = self.line_of(key, id, cx)?;
        let row = self.map.row(&Spot::Session(key.clone()))?;
        let mut card = row.place;
        card.top += self.map.lead;
        Some(way_to_subagent(card, line, row.folds_at(line)))
    }

    /// Where somebody is in the map, under its `lead`.
    fn stands(&self, party: &Party<SessionKey>, cx: &App) -> Option<Place> {
        let at = match party {
            Party::Session(key) => (Spot::Session(key.clone()), None),
            Party::Subagent(key, id) => {
                let line = self.line_of(key, id, cx)?;
                (Spot::Session(key.clone()), Some(line))
            }
            Party::Machine(id) => return self.map.box_of(id),
            Party::You | Party::Away => return None,
        };
        let mut place = self.map.place_of(&at)?;
        place.top += self.map.lead;
        Some(place)
    }

    /// The lights, over the map.
    pub(super) fn render_traffic(
        &mut self,
        sight: &Sight,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let (now, calm) = (sight.now, sight.calm);
        let mut traffic = std::mem::take(&mut self.traffic);
        traffic.step(now, |told| !self.way(told, sight, cx).is_empty());
        self.traffic = traffic;
        // The ones read where they were don't go on elsewhere: without motion
        // they were there before they arrive.
        let beside = self.notes_beside();
        if std::mem::replace(&mut self.noted_beside, beside) != beside {
            self.noted_on = None;
            self.traffic.quiet(now + if calm { TRAVEL } else { 0 });
        }
        let mut notes = Vec::new();
        match beside {
            true => self.traffic.hold(self.noted_on, now),
            false => self.render_notes(sight, &mut notes, window, cx),
        }
        self.lighting = None;
        if self.traffic.moves(now) && !calm {
            window.request_animation_frame();
        } else if let Some(next) = self.traffic.next(now) {
            self.lighting = Some(cx.spawn(async move |this, cx| {
                let timer = cx.background_executor().timer(Duration::from_millis(next));
                timer.await;
                let _ = this.update(cx, |_, cx| cx.notify());
            }));
        }
        let (goes, stays): (Vec<_>, Vec<_>) = {
            let lights = self.traffic.lights().iter();
            lights.partition(|light| light.moves(now))
        };
        let mut drawn = Vec::new();
        for (ix, light) in goes.into_iter().chain(stays).enumerate() {
            drawn.extend(self.render_light(ix, light, sight, cx));
        }
        drawn.extend(notes);
        drawn
    }

    /// The curves of the last exchange of the `chosen` session, between it and
    /// the others, or the box of their machine, as they grow from who wrote, and
    /// the ones that go: under the cards. With none chosen the map has none.
    pub(super) fn render_curves(
        &self,
        chosen: Option<&SessionKey>,
        sight: &Sight,
        window: &Window,
        cx: &App,
    ) -> Vec<AnyElement> {
        let (now, calm) = (sight.now, sight.calm);
        let mut drawn = Vec::new();
        let Some(chosen) = chosen.filter(|_| sight.across > 1) else {
            return drawn;
        };
        let chosen = Party::Session(chosen.clone());
        let gone = self.traffic.leaves(&chosen, now).into_iter();
        let gone = gone.filter(|_| !calm);
        let gone = gone.map(|(tie, gone)| (tie, 1., 1. - gone, true));
        let stay = self.traffic.exchange(&chosen).into_iter().map(|tie| {
            let grown = if calm {
                1.
            } else {
                tie.grown(&chosen, self.map.chosen_at, now)
            };
            (tie, grown, 1., false)
        });
        let mut ix = 0_usize;
        let mut moves = false;
        for (tie, grown, strong, goes) in gone.chain(stay) {
            let told = &tie.message;
            let Some(way) = self.way_between(told, sight) else {
                continue;
            };
            moves |= goes || grown < 1.;
            let (x, y) = way[way.len() / 2];
            let middle = Place {
                left: x - SAYS / 2.,
                top: y - SAYS / 2.,
                width: SAYS,
                height: SAYS,
            };
            let way = stretch(&way, 0., ease_out_quint()(grown));
            let tip = way.last().copied();
            let color = color(told.said).opacity(CURVE.1 * strong);
            drawn.push(render_curve(way, CURVE.0, color));
            let middle = placed(div(), middle);
            if goes {
                let gone = middle.debug_selector(|| "command-center-arrow-gone".into());
                drawn.push(gone.into_any_element());
                continue;
            }
            let says = self.says(told, cx);
            let says = middle
                .id(("command-center-arrow", ix))
                .debug_selector(move || format!("command-center-arrow-{ix}"))
                .role(Role::Label)
                .aria_label(says.clone())
                .tooltip(move |window, cx| ui::tooltip(says.clone()).build(window, cx));
            drawn.push(says.into_any_element());
            // Where its head is, for the tests.
            drawn.extend(tip.map(|(left, top)| {
                let tip = div().absolute().left(rems(left / 16.)).top(rems(top / 16.));
                let tip = tip.debug_selector(move || format!("command-center-arrow-tip-{ix}"));
                tip.size(px(1.)).into_any_element()
            }));
            ix += 1;
        }
        if moves {
            window.request_animation_frame();
        }
        drawn
    }

    /// A message on its way, the trail it leaves and the shine of who gets it.
    /// When `calm` all of it is there at once, and nothing moves.
    fn render_light(
        &self,
        ix: usize,
        light: &Light<SessionKey>,
        sight: &Sight,
        cx: &App,
    ) -> Vec<AnyElement> {
        let (now, calm) = (sight.now, sight.calm);
        let color = color(light.message.said);
        let mut drawn = Vec::new();
        let to = self.stands(&light.message.to, cx);
        let ends = [self.stands(&light.message.from, cx), to];
        let ends: Vec<Place> = ends.into_iter().flatten().collect();
        let way = self.way(&light.message, sight, cx);
        let way = in_sight(&way, sight.top, sight.bottom);
        let there = length(&way) > 0.;
        let enters = to.map_or(1., |to| enters(&way, &to));
        // How strong each piece of what stays is, from its middle.
        let pieces = (0..PIECES).map(|piece| {
            let on = (piece as f32 + 0.5) / PIECES as f32;
            let at = stretch(&way, on, on).first().copied();
            let strong = match calm {
                true => 1.,
                false => light.trail(now, on),
            };
            at.map_or(0., |at| strong * seen_at(at, &ends))
        });
        let pieces: Vec<f32> = pieces.collect();
        if there && (!calm || light.lingers(now)) && pieces.iter().any(|strong| *strong > 0.) {
            let (wide, most) = if calm { (2.5, 0.9) } else { THREAD };
            let way = way.clone();
            let trail = painted(move |origin, window| {
                let mut from = 0;
                // The ones as strong are one.
                for same in pieces.chunk_by(|one, other| one == other) {
                    let to = from + same.len();
                    let part = [from, to].map(|piece| piece as f32 / PIECES as f32);
                    if same[0] > 0. {
                        let color = color.opacity(most * same[0]);
                        paint(
                            &stretch(&way, part[0], part[1]),
                            wide,
                            color,
                            origin,
                            window,
                        );
                    }
                    from = to;
                }
            });
            let trail = div().absolute().size_full().child(trail);
            let trail = trail.debug_selector(move || format!("command-center-trail-{ix}"));
            drawn.push(trail.into_any_element());
        }
        let (travelled, head) = (light.travelled(now), light.went(now));
        // Once it is there, its tail goes in after it.
        let left = light.shine(now, 1.).filter(|_| travelled >= 1.);
        if !calm && there && (travelled < 1. || left.is_some()) {
            let long = TRAIL * left.unwrap_or(1.);
            let at = stretch(&way, 0., head).last().copied();
            let seen = at.map_or(0., |at| seen_at(at, &ends));
            drawn.push(painted(move |origin, window| {
                for part in 0..PARTS {
                    let on =
                        |part: usize| (head - long * (1. - part as f32 / PARTS as f32)).max(0.);
                    let strong = (part + 1) as f32 / PARTS as f32;
                    let piece = stretch(&way, on(part), on(part + 1));
                    let seen = piece.last().map_or(0., |at| seen_at(*at, &ends));
                    let seen = seen * left.unwrap_or(1.);
                    let color = color.opacity(TAPER.1 * strong * strong * seen);
                    paint(&piece, TAPER.0 * strong, color, origin, window);
                }
            }));
            if let Some((x, y)) = at.filter(|_| travelled < 1.) {
                let head = Place {
                    left: x - HEAD / 2.,
                    top: y - HEAD / 2.,
                    width: HEAD,
                    height: HEAD,
                };
                let head = placed(div(), head)
                    .debug_selector(move || format!("command-center-light-{ix}"))
                    .rounded_full()
                    .bg(color)
                    .shadow(vec![shine(color, 16., 3., false)])
                    .opacity(seen);
                drawn.push(head.into_any_element());
            }
        }
        let shines = match calm {
            true => light.lingers(now).then_some(1.),
            false => light.shine(now, enters),
        };
        if let Some((at, strong)) = to.filter(|at| in_view(at, sight)).zip(shines) {
            let ring = placed(div(), at)
                .debug_selector(move || format!("command-center-shine-{ix}"))
                .rounded_lg()
                .border_2()
                .border_color(color.opacity(strong))
                // Outside, it would show through what is there.
                .shadow(vec![shine(color.opacity(strong * 0.6), 24., 0., true)]);
            drawn.push(ring.into_any_element());
        }
        drawn
    }

    /// Whether what they say goes in the panel, which shows no session, and not
    /// over the cards.
    fn notes_beside(&self) -> bool {
        self.beside == Some(true) && self.chosen.is_none()
    }

    /// What each message says, under all the panel has: the newest on top, as
    /// many as fit. None moves what is over them. A screen reader and the
    /// keyboard have the last message under the map instead.
    pub(super) fn render_noted(&self, window: &Window, cx: &mut Context<Self>) -> Option<Div> {
        if !self.notes_beside() {
            return None;
        }
        let (now, calm) = (self.now(cx), cx.reduce_motion());
        // Inside the panel's line, 1 px on each side.
        let wide = PANEL_WIDTH - 2. - PANEL_PAD - PANEL_RIGHT - 2. * NOTED_PAD.0;
        let there = self.traffic.listed().into_iter().filter_map(|note| {
            let (came, went) = match calm {
                true => (1., 0.),
                false => (
                    ease_out_quint()(note.comes(now)?),
                    ease_in_out(note.goes(now)),
                ),
            };
            let lines = 1 + note_lines(&note.message.text, wide, window);
            let tall = lines as f32 * NOTE_LINE + NOTED_PAD.1;
            Some((note.clone(), (tall, came, went)))
        });
        let there: Vec<_> = there.collect();
        let sizes = there
            .iter()
            .map(|(_, (tall, came, went))| (tall + NOTED_GAP, *came, *went));
        let view = self.panel_scroll.bounds().size.height / unit(window);
        // The panel's box ends under them.
        let room = view - self.noted_at.get() - PANEL_PAD - 1.;
        let shares = shares(&sizes.collect::<Vec<_>>(), room);
        let shown = there.into_iter().zip(shares).enumerate();
        let shown = shown.filter(|(_, (_, share))| *share > 0.);
        let shown = shown.map(|(ix, ((note, (tall, came, went)), share))| {
            let there = came * (1. - went) * share;
            self.render_noted_one(ix, note, tall, there, cx)
        });
        let shown: Vec<_> = shown.collect();
        let (at, scroll) = (self.noted_at.clone(), self.panel_scroll.clone());
        let view = cx.entity().downgrade();
        let measure = canvas(
            move |bounds, window, cx| {
                let top = bounds.top() - scroll.bounds().top() - scroll.offset().y;
                let top = top / unit(window);
                if (at.replace(top) - top).abs() >= 0.5 {
                    let _ = view.update(cx, |_, cx| cx.notify());
                }
            },
            |_, _, _, _| {},
        );
        // Each has its own room over it, which comes with it.
        let notes = v_flex().relative().w_full().min_w_0();
        let notes = notes.mt(rems(-NOTED_GAP / 16.)).children(shown);
        Some(notes.child(measure.absolute().top_0().left_0().size_full()))
    }

    /// A `note` of the panel, `tall` when all of it is `there`.
    fn render_noted_one(
        &self,
        ix: usize,
        note: Note<SessionKey>,
        tall: f32,
        there: f32,
        cx: &mut Context<Self>,
    ) -> Div {
        let (from, to) = who_words(&note, self.names(&note.message, cx), cx);
        let color = color(note.message.said);
        let id = note.id;
        // From its top, which stays where it is.
        let shown = (tall + NOTED_GAP) * there;
        let says = v_flex()
            .px(rems(NOTED_PAD.0 / 16.))
            .text_xs()
            .line_height(rems(NOTE_LINE / 16.))
            // Inside the line around it.
            .h(rems((tall - 2.) / 16.))
            .justify_center()
            .child(
                h_flex()
                    .min_w_0()
                    .gap_1()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(color)
                    .child(div().min_w_0().truncate().child(from))
                    .child(div().flex_none().max_w(relative(0.6)).truncate().child(to)),
            )
            .child(
                div()
                    .debug_selector(move || format!("command-center-noted-text-{ix}"))
                    .w_full()
                    .text_color(ui::fg())
                    .child(note.message.text.clone()),
            );
        let card = ui::card()
            .id(("command-center-noted", id))
            .debug_selector(move || format!("command-center-noted-{ix}"))
            .w_full()
            .h(rems((shown - NOTED_GAP).max(0.) / 16.))
            .overflow_hidden()
            .border_color(color.opacity(0.45))
            .opacity(there)
            .on_hover(cx.listener(move |this, over: &bool, _, cx| {
                if *over {
                    this.noted_on = Some(id);
                } else {
                    this.noted_on.take_if(|on| *on == id);
                }
                cx.notify();
            }))
            .on_mouse_exit(cx.listener(|this, _, _, cx| {
                this.noted_on = None;
                cx.notify();
            }))
            .child(says);
        let card = match self.told_whole_by(&note, cx) {
            Some(_) => card
                .cursor_pointer()
                .hover(|card| card.bg(ui::surface_hover()))
                .on_click(self.choose_told(note, cx)),
            None => card,
        };
        div()
            .w_full()
            .h(rems(shown / 16.))
            .overflow_hidden()
            .pt(rems(NOTED_GAP / 16.))
            .child(card)
    }

    /// Choosing a `note` chooses who has its whole message.
    fn choose_told(
        &self,
        note: Note<SessionKey>,
        cx: &mut Context<Self>,
    ) -> impl Fn(&ClickEvent, &mut Window, &mut App) + 'static {
        cx.listener(move |this, _, window, cx| {
            if this.pressed()
                && let Some(to) = this.told_whole_by(&note, cx)
            {
                this.choose_to(Some(to), window, cx);
            }
        })
    }

    /// What each message says, over the lights. The one under the pointer
    /// stays while it is there.
    fn render_notes(
        &mut self,
        sight: &Sight,
        drawn: &mut Vec<AnyElement>,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        let (now, calm) = (sight.now, sight.calm);
        let mut there = Vec::new();
        let over_cards = self.traffic.over_cards();
        for (ix, note) in over_cards.iter().enumerate() {
            let came = note.comes_over(now).or(calm.then_some(1.));
            let mut after = over_cards[ix + 1..].iter();
            let replaced = calm && after.any(|after| after.on() == note.on());
            let at = self.stands(note.on(), cx).filter(|at| in_view(at, sight));
            if let Some((came, at)) = came.zip(at).filter(|_| !replaced) {
                // It grows out of the card, with its words.
                let came = if calm { 1. } else { ease_out_quint()(came) };
                let place = note_place(note, &at, sight, window);
                there.push((ix, (*note).clone(), came, place));
            }
        }
        let pointer = self.map.pointer(sight.top, window);
        let on = pointer.and_then(|(x, y)| {
            let mut there = there.iter().rev();
            let (_, note, ..) = there.find(|(.., (at, _))| {
                (at.left..at.left + at.width).contains(&x)
                    && (at.top..at.top + at.height).contains(&y)
            })?;
            Some(note.id)
        });
        self.traffic.hold(on, now);
        for (ix, note, came, place) in there {
            drawn.push(self.render_told(ix, note, came, place, sight, cx));
        }
    }

    /// A `note` that `came` in that much, at its place, `over` its card or
    /// under it. Choosing it chooses who has its whole message. A screen reader
    /// and the keyboard have the last message under the map instead.
    fn render_told(
        &self,
        ix: usize,
        note: Note<SessionKey>,
        came: f32,
        (place, over): (Place, bool),
        sight: &Sight,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let told = &note.message;
        let color = color(told.said);
        // It goes back as it fades.
        let left = if sight.calm { 0. } else { note.goes(sight.now) };
        let hidden = (place.height - NOTE_OUT) * (1. - came).max(ease_in_out(left));
        let at = Place {
            top: place.top + if over { hidden } else { 0. },
            height: place.height - hidden,
            ..place
        };
        let head = head_words(&note, &self.names(told, cx).0, cx);
        let says = v_flex()
            .absolute()
            .left_0()
            .w_full()
            .map(|says| match over {
                true => says.top_0(),
                false => says.bottom_0(),
            })
            // Inside the line around it.
            .h(rems((place.height - 2.) / 16.))
            .justify_center()
            .px(rems(NOTE_PAD.0 / 16.))
            .text_xs()
            .line_height(rems(NOTE_LINE / 16.))
            .child(
                div()
                    .truncate()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(color)
                    .child(head),
            )
            .child(
                div()
                    .debug_selector(move || format!("command-center-told-text-{ix}"))
                    .w_full()
                    .line_clamp(NOTE_LINES)
                    .text_ellipsis()
                    .text_color(ui::fg())
                    .child(told.text.clone()),
            );
        let id = format!("command-center-told-{:?}", note.on());
        let body = placed(div(), at)
            .id(SharedString::from(id))
            .debug_selector(move || format!("command-center-told-{ix}"))
            // The map under it still turns with the wheel.
            .block_mouse_except_scroll()
            .on_hover(cx.listener(|_, _, _, cx| cx.notify()))
            .overflow_hidden()
            .rounded_lg()
            .border_1()
            .border_color(color)
            .bg(ui::popover_bg())
            .shadow_lg()
            .opacity(came * (1. - left))
            .child(says);
        if self.told_whole_by(&note, cx).is_none() {
            return body.into_any_element();
        }
        body.cursor_pointer()
            // What is under it, the screen too, doesn't get the press.
            .capture_any_mouse_down(
                cx.listener(|this, event, _, cx| this.on_mouse_press(event, cx)),
            )
            .on_click(self.choose_told(note, cx))
            .into_any_element()
    }

    /// Whose panel has the whole message of a `note`: the notice of who wrote
    /// it, or of who got it when it answers that one; else who got it.
    fn told_whole_by(&self, note: &Note<SessionKey>, cx: &App) -> Option<Recipient> {
        let (from, to) = (&note.message.from, &note.message.to);
        let Some(writes) = session(from).filter(|_| !matches!(to, Party::Subagent(..))) else {
            return self.leads_to([to, from], cx);
        };
        let answers = session(to).is_some_and(|key| {
            let agent = self.agent(key);
            let notice = agent.and_then(|agent| Some((agent.read(cx).notice()?, agent)));
            notice.is_some_and(|(notice, agent)| {
                let mut answered = notice.recipients.iter().filter(|one| one.answer.is_some());
                answered.any(|one| self.notified(key, &agent, one, cx).0.as_ref() == Some(writes))
            })
        });
        let ends = if answers { [to, from] } else { [from, to] };
        self.leads_to(ends, cx)
    }

    /// The first of the `ends` of a message that can be chosen.
    fn leads_to(&self, ends: [&Party<SessionKey>; 2], cx: &App) -> Option<Recipient> {
        ends.into_iter().find_map(|party| {
            let (key, id) = match party {
                Party::Session(key) => (key, None),
                Party::Subagent(key, id) => (key, Some(id)),
                Party::You | Party::Machine(_) | Party::Away => return None,
            };
            self.entry(key)?;
            let mut agents = self.agent(key).map(|agent| agent.read(cx).subagents());
            let subagent = id.and_then(|id| {
                let agents = agents.take()?;
                agents.into_iter().find(|agent| agent.id == *id)
            });
            Some(Recipient {
                talk: self.talk(key, cx),
                subagent,
            })
        })
    }

    /// What the last message said, and who to whom, with the room over it:
    /// choosing it chooses who got it. The first one makes its room little by
    /// little, and the next ones take the place of the one before.
    pub(super) fn render_latest(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let told = self.traffic.latest.as_ref()?;
        let to = self.leads_to([&told.to, &told.from], cx);
        let (before, came) = self.traffic.told(self.now(cx));
        let came = match cx.reduce_motion() {
            true => 1.,
            false => ease_out_quint()(came),
        };
        let words = |told: &Told| {
            let (from, gets) = self.names(told, cx);
            h_flex()
                .size_full()
                .min_w_0()
                .gap_2()
                .child(
                    div()
                        .flex_none()
                        .max_w(relative(0.6))
                        .truncate()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(ui::fg())
                        .child(format!("{from} → {gets}")),
                )
                .child(div().min_w_0().truncate().child(told.text.clone()))
        };
        let before = before.filter(|_| came < 1.);
        let room = if before.is_some() { 1. } else { came };
        let line = div()
            .id("command-center-latest")
            .debug_selector(|| "command-center-latest".into())
            .aria_label(self.says(told, cx))
            .relative()
            .w_full()
            .min_w_0()
            .h(rems(LATEST / 16.))
            .overflow_hidden()
            .px_2()
            .rounded_md()
            .text_xs()
            .text_color(ui::muted())
            .children(before.map(|before| {
                let before = words(before).absolute().left_0().px_2();
                before.top(rems(-RISES * came / 16.)).opacity(1. - came)
            }))
            .child(
                words(told)
                    .relative()
                    .top(rems(RISES * (1. - came) / 16.))
                    .opacity(came),
            );
        let room = div()
            .flex_none()
            .w_full()
            .h(rems((LATEST_OVER + LATEST) * room / 16.))
            .overflow_hidden();
        let under = div().pt(rems(LATEST_OVER / 16.));
        let Some(to) = to else {
            return Some(
                room.child(under.child(line.role(Role::Status)))
                    .into_any_element(),
            );
        };
        let line = ui::tab_stop(line.role(Role::Button))
            .cursor_pointer()
            .hover(|line| line.bg(ui::surface_hover()))
            .on_click(cx.listener(move |this, _, window, cx| {
                if this.pressed() {
                    this.choose_to(Some(to.clone()), window, cx);
                }
            }));
        Some(
            room.child(under.child(line.test_support()))
                .into_any_element(),
        )
    }
}

/// The curve that goes by `way` and its head, on the side of who got it.
fn render_curve(way: Vec<At>, wide: f32, color: Hsla) -> AnyElement {
    painted(move |origin, window| {
        let whole = length(&way);
        if whole <= 0. {
            return;
        }
        // One that just began is all head.
        let arrow = ARROW.min(whole);
        let line = stretch(&way, 0., 1. - arrow / whole);
        paint(&line, wide, color, origin, window);
        let (Some(&end), Some(&neck)) = (way.last(), line.last()) else {
            return;
        };
        let unit = unit(window);
        let (x, y) = ((end.0 - neck.0) / arrow, (end.1 - neck.1) / arrow);
        let side = arrow / 2.;
        let ends = [
            end,
            (neck.0 - y * side, neck.1 + x * side),
            (neck.0 + y * side, neck.1 - x * side),
        ];
        let ends = ends.map(|(x, y)| origin + point(unit * x, unit * y));
        let mut head = PathBuilder::fill();
        head.add_polygon(&ends, true);
        if let Ok(head) = head.build() {
            window.paint_path(head, color);
        }
    })
}

/// Where a `note` goes, whole: over the card `at`, or under it (false) with no
/// room there.
fn note_place(
    note: &Note<SessionKey>,
    at: &Place,
    sight: &Sight,
    window: &Window,
) -> (Place, bool) {
    let wide = NOTE.min(sight.width);
    let lines = 1 + note_lines(&note.message.text, wide - 2. * NOTE_PAD.0, window);
    let lines = lines.min(1 + NOTE_LINES);
    let tall = lines as f32 * NOTE_LINE + NOTE_PAD.1;
    let over = Some(at.top - tall - NOTE_OVER).filter(|over| *over >= sight.top);
    let middle = at.left + at.width / 2. - wide / 2.;
    let place = Place {
        left: middle.min(sight.width - wide).max(0.),
        // A box may go on past the end.
        top: over.unwrap_or((at.top + at.height + NOTE_OVER).min(sight.bottom - tall)),
        width: wide,
        height: tall,
    };
    (place, over.is_some())
}

fn in_view(at: &Place, sight: &Sight) -> bool {
    at.top < sight.bottom && at.top + at.height > sight.top
}

fn holds(within: &Place, at: &Place) -> bool {
    (within.top..within.top + within.height).contains(&at.top)
}

fn shine(color: Hsla, blur: f32, spread: f32, inset: bool) -> BoxShadow {
    BoxShadow {
        color,
        offset: point(px(0.), px(0.)),
        blur_radius: px(blur),
        spread_radius: px(spread),
        inset,
    }
}

/// Who a message is from, who is called `name`.
fn from_words(from: &Party<SessionKey>, name: &str, cx: &App) -> String {
    match from {
        Party::You => language::text(cx, "command_center.from_you"),
        _ => language::text(cx, "command_center.from").replace("{}", name),
    }
}

/// Who wrote and to whom, of a `note` in the panel, by their `names`: a notice
/// to many, to how many.
fn who_words(note: &Note<SessionKey>, (from, to): (String, String), cx: &App) -> (String, String) {
    let to = match (note.told, note.count) {
        (1, 1) => to,
        (1, count) => format!("{to} ({count})"),
        (told, _) => sessions_text(told, cx),
    };
    (from, format!("→ {to}"))
}

/// What a `note` says over its message: how many got it, or who wrote, called
/// `name`, and how many came together.
fn head_words(note: &Note<SessionKey>, name: &str, cx: &App) -> String {
    if note.told > 1 {
        let many = language::text(cx, "command_center.to_many");
        return many.replace("{}", &note.told.to_string());
    }
    let from = from_words(&note.message.from, name, cx);
    match note.count {
        1 => from,
        count => format!("{from} ({count})"),
    }
}

#[cfg(test)]
mod tests {
    use gpui_kit::TestAppContext;

    use gentle_core::command_center::{Message, Said, Traffic};

    use super::{Party, SessionKey, from_words, head_words, language, who_words};

    /// S8, S10: "A 6 sesiones" once it went to several, and "Uno → 6 sesiones"
    /// in the panel.
    #[gpui::test]
    fn a_note_says_how_many_got_it(cx: &mut TestAppContext) {
        let says = |language: &str, count: usize, cx: &mut TestAppContext| {
            let mut traffic = Traffic::default();
            for to in 1..=count {
                let message = Message {
                    from: Party::Session(SessionKey::Pane(100)),
                    to: Party::Session(SessionKey::Pane(to)),
                    names: ("Uno".into(), to.to_string()),
                    said: Said::Message,
                    text: "Hola".into(),
                };
                traffic.tell(message, None, true, 0);
            }
            traffic.step(0, |_| true);
            cx.update(|cx| {
                language::use_for_test(language, cx);
                let note = traffic.over_cards()[0];
                let (from, to) = who_words(note, note.message.names.clone(), cx);
                (head_words(note, "Uno", cx), format!("{from} {to}"))
            })
        };
        assert_eq!(says("es", 1, cx), ("De Uno".into(), "Uno → 1".into()));
        assert_eq!(
            says("es", 2, cx),
            ("A 2 sesiones".into(), "Uno → 2 sesiones".into())
        );
        assert_eq!(
            says("es", 6, cx),
            ("A 6 sesiones".into(), "Uno → 6 sesiones".into())
        );
        assert_eq!(
            says("en", 6, cx),
            ("To 6 sessions".into(), "Uno → 6 sessions".into())
        );
    }

    #[gpui::test]
    fn a_message_says_who_it_is_from(cx: &mut TestAppContext) {
        let said = |language: &str, from: Party<SessionKey>, cx: &mut TestAppContext| {
            cx.update(|cx| {
                language::use_for_test(language, cx);
                let you = language::text(cx, "command_center.you");
                let name = match from {
                    Party::You => you,
                    _ => "Uno".into(),
                };
                from_words(&from, &name, cx)
            })
        };
        assert_eq!(said("en", Party::You, cx), "From you");
        assert_eq!(said("es", Party::You, cx), "De ti");
        assert_eq!(said("es", Party::Away, cx), "De Uno");
    }
}
