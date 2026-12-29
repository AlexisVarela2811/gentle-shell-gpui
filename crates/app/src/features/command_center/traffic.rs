//! What the sessions, their subagents and the user tell each other, over the
//! map: a light goes with each message, by the way that joins both ends, and
//! nothing stays; the chosen session has a curve to each one it wrote to or
//! heard from; and the last message is written under it all.
//!
//! Which ones are messages, their turns and the ways they take are
//! `gentle_core::command_center`'s. A frame is asked for only while a light
//! moves, or something comes in or goes.

use std::collections::HashMap;
use std::time::Duration;

use gentle_core::command_center::{
    At, End, LETTER_MOST, Letter, Light, Message, Party, Place, Said, Site, Spot, arc_between,
    curve_between, curve_to_box, in_sight, length, one_line, stretch, way_from_you,
    way_to_subagent,
};
use gentle_core::intercom::plain_machine;
use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use super::map::{placed, unit};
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

/// The size of what a message says by who gets it, and how far over them, px
/// at 100 %: over the first row it fits in the box's head.
const NOTE: (f32, f32) = (236., 40.);
const NOTE_OVER: f32 = 4.;
/// How tall it is as it begins to come out of the card.
const NOTE_OUT: f32 = 16.;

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
                    (agent.read(cx).pi_id() == Some(id)).then_some((key, agent))
                });
                match found {
                    Some((key, agent)) => (Party::Session(key.clone()), called(key, &agent)),
                    None => {
                        let other = || language::text(cx, "command_center.another_session");
                        (Party::Away, name.clone().unwrap_or_else(other))
                    }
                }
            }
            End::Linked { machine, session } => {
                let there = remote::Machine::linked_as(machine, cx);
                let there = there.filter(|id| self.other_box(key, id).is_some());
                let machine = plain_machine(machine);
                let name = match session {
                    Some(session) => format!("{session} · {machine}"),
                    None => language::text(cx, "command_center.agent_on").replace("{}", machine),
                };
                (there.map_or(Party::Away, Party::Machine), name)
            }
        }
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
        if !linked {
            return self.tell(message, letter.id.clone(), cx);
        }
        let (seen, now) = (self.shows, self.now(cx));
        self.traffic.tell_end(message, letter.id.clone(), seen, now);
        cx.notify();
    }

    /// The session `key` runs an `ssh` to `destination` now. Only one to
    /// another machine of the map is told.
    pub fn ran_ssh(&mut self, key: &SessionKey, destination: &str, cx: &mut Context<Self>) {
        let Some(entry) = self.entry(key) else {
            return;
        };
        let here = entry.machine.is_none();
        let machine = remote::Machine::reached_by_ssh(destination, here, cx);
        let Some(machine) = machine.and_then(|id| self.other_box(key, &id)) else {
            return;
        };
        let message = Message {
            from: Party::Session(key.clone()),
            to: Party::Machine(machine.id.clone()),
            names: (entry.title.clone(), machine.name.clone()),
            said: Said::Message,
            text: one_line(&format!("ssh {destination}"), LETTER_MOST),
        };
        self.tell(message, None, cx);
    }

    /// The machine `id` when the map has a box for it, and it isn't the one
    /// where the session `key` is.
    fn other_box(&self, key: &SessionKey, id: &str) -> Option<&Site> {
        let own = self.entry(key)?.machine.as_ref();
        let mut machines = self.sessions.iter().filter_map(|on| on.machine.as_ref());
        let found = machines.find(|machine| machine.id == id)?;
        own.is_none_or(|own| own.id != id).then_some(found)
    }

    /// The user's `text` reached the session `key`.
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
        self.traffic.tell(message, id, self.shows, now);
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

    /// The sessions of the map that wrote to each other, or to a machine.
    pub(super) fn tied(&self) -> Vec<SessionKey> {
        let between = self.traffic.between.iter().map(|tie| &tie.message);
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
        for told in self.traffic.between.iter().map(|tie| &tie.message) {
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
        let mut drawn = Vec::new();
        for (ix, light) in self.traffic.lights().iter().enumerate() {
            let way = self.way(&light.message, sight, cx);
            drawn.extend(self.render_light(ix, light, &way, sight, cx));
        }
        drawn
    }

    /// The curves between the `chosen` session and the ones it wrote to or heard
    /// from, or the box of their machine, as they come in, and the ones that
    /// go: under the cards. With none chosen the map has none.
    pub(super) fn render_curves(
        &self,
        chosen: Option<&SessionKey>,
        sight: &Sight,
        cx: &App,
    ) -> Vec<AnyElement> {
        let (now, calm) = (sight.now, sight.calm);
        let mut drawn = Vec::new();
        let Some(chosen) = chosen.filter(|_| sight.across > 1) else {
            return drawn;
        };
        let gone = self.traffic.gone.iter().filter(|_| !calm);
        let gone = gone.map(|tie| (tie, 1. - tie.passed(now), true));
        let stay = self.traffic.ties().into_iter().map(|tie| {
            let came = if calm { 1. } else { tie.passed(now) };
            (tie, ease_out_quint()(came), false)
        });
        let mut ix = 0_usize;
        for (tie, strong, goes) in gone.chain(stay) {
            let told = &tie.message;
            let its = [&told.from, &told.to].map(session).contains(&Some(chosen));
            let Some(way) = self.way_between(told, sight).filter(|_| its) else {
                continue;
            };
            let (x, y) = way[way.len() / 2];
            let middle = Place {
                left: x - SAYS / 2.,
                top: y - SAYS / 2.,
                width: SAYS,
                height: SAYS,
            };
            drawn.push(render_curve(
                way,
                CURVE.0,
                color(told.said).opacity(CURVE.1 * strong),
            ));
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
            ix += 1;
        }
        drawn
    }

    /// A message on its way, or who gets it and what it says once it is there.
    /// When `calm` it is there at once, and nothing moves.
    fn render_light(
        &self,
        ix: usize,
        light: &Light<SessionKey>,
        way: &[At],
        sight: &Sight,
        cx: &App,
    ) -> Vec<AnyElement> {
        let (now, calm) = (sight.now, sight.calm);
        let color = color(light.message.said);
        let mut drawn = Vec::new();
        let travelled = light.travelled(now);
        let way = in_sight(way, sight.top, sight.bottom);
        let whole = length(&way);
        // Once it is there, what it left behind goes in after it.
        let left = light.shine(now).filter(|_| travelled >= 1.);
        if calm && travelled < 1. && whole > 0. {
            drawn.push(painted(move |origin, window| {
                paint(&way, 2.5, color.opacity(0.9), origin, window);
            }));
        } else if !calm && whole > 0. && (travelled < 1. || left.is_some()) {
            let head = ease_in_out(travelled);
            let long = TRAIL * left.unwrap_or(1.);
            let at = stretch(&way, 0., head).last().copied();
            drawn.push(painted(move |origin, window| {
                for part in 0..PARTS {
                    let on =
                        |part: usize| (head - long * (1. - part as f32 / PARTS as f32)).max(0.);
                    let strong = (part + 1) as f32 / PARTS as f32;
                    let piece = stretch(&way, on(part), on(part + 1));
                    let color = color.opacity(TAPER.1 * strong * strong * left.unwrap_or(1.));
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
                    .shadow(vec![shine(color, 16., 3., false)]);
                drawn.push(head.into_any_element());
            }
        }
        let seen = |at: &Place| at.top < sight.bottom && at.top + at.height > sight.top;
        let Some(at) = self.stands(&light.message.to, cx).filter(seen) else {
            return drawn;
        };
        let came = light.comes(now).or(calm.then_some(1.));
        let Some(came) = came.filter(|_| !(calm && self.replaced(ix))) else {
            return drawn;
        };
        if let Some(strong) = light.shine(now).or(calm.then_some(1.)) {
            let ring = placed(div(), at)
                .debug_selector(move || format!("command-center-shine-{ix}"))
                .rounded_lg()
                .border_2()
                .border_color(color.opacity(strong))
                // Outside, it would show through what is there.
                .shadow(vec![shine(color.opacity(strong * 0.6), 24., 0., true)]);
            drawn.push(ring.into_any_element());
        }
        // Over who gets it, or under with no room there.
        let over = at.top - NOTE.1 - NOTE_OVER;
        let over = Some(over).filter(|over| *over >= sight.top);
        let wide = NOTE.0.min(sight.width);
        let middle = at.left + at.width / 2. - wide / 2.;
        let note = Place {
            left: middle.min(sight.width - wide).max(0.),
            // A box may go on past the end.
            top: over.unwrap_or((at.top + at.height + NOTE_OVER).min(sight.bottom - NOTE.1)),
            width: wide,
            height: NOTE.1,
        };
        // It grows out of the card, with its words, and goes back as it fades.
        let came = if calm { 1. } else { ease_out_quint()(came) };
        let left = if calm { 0. } else { light.goes(now) };
        let hidden = (NOTE.1 - NOTE_OUT) * (1. - came).max(ease_in_out(left));
        let note = Place {
            top: note.top + over.map_or(0., |_| hidden),
            height: note.height - hidden,
            ..note
        };
        let from = &light.message.from;
        let from = from_words(from, &self.names(&light.message, cx).0, cx);
        let from = match light.count {
            1 => from,
            count => format!("{from} ({count})"),
        };
        let says = v_flex()
            .absolute()
            .left_0()
            .w_full()
            .map(|says| match over {
                Some(_) => says.top_0(),
                None => says.bottom_0(),
            })
            // Inside the line around it.
            .h(rems((NOTE.1 - 2.) / 16.))
            .justify_center()
            .px(rems(10. / 16.))
            .text_xs()
            .line_height(rems(1.))
            .child(
                div()
                    .truncate()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(color)
                    .child(from),
            )
            .child(
                div()
                    .truncate()
                    .text_color(ui::fg())
                    .child(light.message.text.clone()),
            );
        let note = placed(div(), note)
            .debug_selector(move || format!("command-center-told-{ix}"))
            .overflow_hidden()
            .rounded_lg()
            .border_1()
            .border_color(color)
            .bg(ui::popover_bg())
            .shadow_lg()
            .opacity(came * (1. - left))
            .child(says);
        drawn.push(note.into_any_element());
        drawn
    }

    /// Whether another message goes to who got the one of the light `ix`.
    fn replaced(&self, ix: usize) -> bool {
        let lights = self.traffic.lights();
        let after = lights.iter().skip(ix + 1);
        let mut to = after.map(|light| &light.message.to);
        to.any(|to| *to == lights[ix].message.to)
    }

    /// What the last message said, and who to whom, with the room over it:
    /// choosing it chooses who got it. The first one makes its room little by
    /// little, and the next ones take the place of the one before.
    pub(super) fn render_latest(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let told = self.traffic.latest.as_ref()?;
        let to = [&told.to, &told.from].into_iter().find_map(|party| {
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
        });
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
        let line = stretch(&way, 0., 1. - ARROW / whole);
        paint(&line, wide, color, origin, window);
        let (Some(&end), Some(&neck)) = (way.last(), line.last()) else {
            return;
        };
        let unit = unit(window);
        let (x, y) = ((end.0 - neck.0) / ARROW, (end.1 - neck.1) / ARROW);
        let side = ARROW / 2.;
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

#[cfg(test)]
mod tests {
    use gpui_kit::TestAppContext;

    use super::{Party, SessionKey, from_words, language};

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
