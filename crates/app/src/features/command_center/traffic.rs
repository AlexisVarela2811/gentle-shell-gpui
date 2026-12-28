//! What the sessions, their subagents and the user tell each other, over the
//! map: a light goes with each message, by the line that joins both ends;
//! arrows stay between the sessions that wrote to each other; and the last
//! message is written under it all.
//!
//! Which ones are messages, their turns and the ways they take are
//! `gentle_core::command_center`'s. A frame is asked for only while a light
//! moves, or something comes in or goes.

use std::collections::HashMap;
use std::time::Duration;

use gentle_core::command_center::{
    At, End, LETTER_MOST, Letter, Light, Message, Party, Place, Said, Spot, Tie, in_sight, length,
    one_line, stretch, two_lines, way_between, way_from_you, way_to_subagent, words_of,
};
use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use super::map::{placed, unit};
use super::{CommandCenter, Recipient};
use crate::features::session::SessionView;
use crate::features::workspace::SessionKey;
use crate::shared::{language, ui};

/// The light's head and what it leaves behind: how long, how wide and how
/// strong each part is, px at 100 %.
const HEAD: f32 = 7.;
const TRAIL: [(f32, f32, f32); 3] = [(70., 2., 0.25), (40., 3., 0.5), (16., 4., 0.85)];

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

/// The size of what an arrow says, in the room between two columns.
const LABEL: (f32, f32) = (52., 26.);
const LABEL_LETTERS: usize = 9;

/// An arrow's dashes and the room between them, and its head.
const DASH: (f32, f32) = (6., 5.);
const ARROW: f32 = 8.;

type Told = Message<SessionKey>;
/// An arrow and its way.
type Arrow<'a> = (&'a Tie<SessionKey>, Vec<At>);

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
    for ends in way.windows(2) {
        let (one, other) = (ends[0], ends[1]);
        let from = point(one.0.min(other.0), one.1.min(other.1));
        let long = size((one.0 - other.0).abs(), (one.1 - other.1).abs());
        let at = point(from.x - wide / 2., from.y - wide / 2.).map(|at| at * unit);
        let size = long.map(|side| (side + wide) * unit);
        window
            .paint_quad(fill(Bounds::new(origin + at, size), color).corner_radii(unit * wide / 2.));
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

fn session(party: &Party<SessionKey>) -> Option<&SessionKey> {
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

    /// The session `key`, of `agent`, wrote or got `letter` now.
    pub fn heard(
        &mut self,
        key: &SessionKey,
        agent: &Entity<SessionView>,
        letter: &Letter,
        cx: &mut Context<Self>,
    ) {
        let called = |key: &SessionKey, agent: &Entity<SessionView>| {
            let entry = self.entry(key).map(|entry| entry.title.clone());
            entry.unwrap_or_else(|| agent.read(cx).title())
        };
        let party = |end: &End| match end {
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
                let name = match session {
                    Some(session) => format!("{session} · {machine}"),
                    None => language::text(cx, "command_center.agent_on").replace("{}", machine),
                };
                (Party::Away, name)
            }
        };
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
                Party::You | Party::Away => None,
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

    /// The sessions of the map that wrote to each other.
    pub(super) fn tied(&self) -> Vec<SessionKey> {
        let between = self.traffic.between.iter().map(|tie| &tie.message);
        let ends = between.filter_map(|told| Some([session(&told.from)?, session(&told.to)?]));
        let here = ends.filter(|ends| ends.iter().all(|key| self.entry(key).is_some()));
        here.flatten().cloned().collect()
    }

    /// What each session's card says of who it wrote to, or who wrote to it,
    /// when no arrow does: in one column, and when the other isn't on the map.
    pub(super) fn told_in_words(
        &self,
        across: usize,
        on_map: impl Fn(&SessionKey) -> bool,
        cx: &App,
    ) -> HashMap<SessionKey, String> {
        let mut words = HashMap::new();
        for told in self.traffic.between.iter().map(|tie| &tie.message) {
            let (writes, gets) = self.names(told, cx);
            for (me, other, way, name) in [
                (&told.from, &told.to, "→", gets),
                (&told.to, &told.from, "←", writes),
            ] {
                let arrow = across > 1 && session(other).is_some_and(&on_map);
                if let Some(key) = session(me).filter(|_| !arrow) {
                    words.insert(key.clone(), format!("{way} {name}: {}", told.text));
                }
            }
        }
        words
    }

    /// The arrows of the map and the way of each, the first ones joined first:
    /// writing again moves none.
    fn arrows(&self, sight: &Sight) -> Vec<Arrow<'_>> {
        let mut ways: Vec<Vec<At>> = Vec::new();
        let mut arrows = Vec::new();
        for tie in self.traffic.ties().into_iter().filter(|_| sight.across > 1) {
            if let Some(way) = self.way_between(&tie.message, sight, &ways) {
                ways.push(way.clone());
                arrows.push((tie, way));
            }
        }
        arrows
    }

    fn way_between(&self, told: &Told, sight: &Sight, others: &[Vec<At>]) -> Option<Vec<At>> {
        let card = |party| {
            let row = self.map.row(&Spot::Session(session(party)?.clone()))?;
            let place = row.place;
            row.card.then_some(Place {
                top: place.top + self.map.lead,
                ..place
            })
        };
        let (from, to) = (card(&told.from)?, card(&told.to)?);
        let within = |at: &Place| sight.boxes.iter().position(|within| holds(within, at));
        let apart = within(&from) != within(&to);
        Some(way_between(from, to, apart, sight.width, others))
    }

    /// The way of a message on the map, when both ends are there.
    fn way(&self, told: &Told, sight: &Sight, arrows: &[Arrow], cx: &App) -> Vec<At> {
        let way = match (&told.from, &told.to) {
            (Party::You, to @ Party::Session(_)) => self.stands(to, cx).and_then(|to| {
                let within = sight.boxes.iter().find(|within| holds(within, &to))?;
                Some(way_from_you(*within, to))
            }),
            (Party::Session(_), Party::Session(_)) => {
                let arrow = arrows.iter().find(|(tie, _)| tie.message.along(told));
                match arrow {
                    Some((tie, way)) if tie.message.from == told.from => Some(way.clone()),
                    Some((_, way)) => Some(way.iter().rev().copied().collect()),
                    None => self.way_between(told, sight, &[]),
                }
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
        let every = self.map.folds.every_subagent(key);
        let mut agents = self.subagents_on(key, every, cx).into_iter();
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
            Party::You | Party::Away => return None,
        };
        let mut place = self.map.place_of(&at)?;
        place.top += self.map.lead;
        Some(place)
    }

    /// The arrows and the lights, over the map.
    pub(super) fn render_traffic(
        &mut self,
        sight: &Sight,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let (now, calm) = (sight.now, sight.calm);
        let mut traffic = std::mem::take(&mut self.traffic);
        traffic.step(now, |told| !self.way(told, sight, &[], cx).is_empty());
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
        let arrows = self.arrows(sight);
        let mut drawn = self.render_arrows(&arrows, sight, cx);
        for (ix, light) in self.traffic.lights().iter().enumerate() {
            let way = self.way(&light.message, sight, &arrows, cx);
            drawn.extend(self.render_light(ix, light, &way, sight, cx));
        }
        drawn
    }

    /// The arrows as they come in and, under them, the ones that go.
    fn render_arrows(&self, arrows: &[Arrow], sight: &Sight, cx: &App) -> Vec<AnyElement> {
        let (now, calm) = (sight.now, sight.calm);
        let mut drawn = Vec::new();
        let gone = self.traffic.gone.iter();
        for tie in gone.filter(|_| !calm && sight.across > 1) {
            let told = &tie.message;
            // Where it was: the one that takes its place isn't beside it.
            let others = arrows.iter().filter(|(tie, _)| !tie.message.along(told));
            let mut ways: Vec<_> = others.map(|(_, way)| way.clone()).collect();
            let Some(way) = self.way_between(told, sight, &ways) else {
                continue;
            };
            let color = color(told.said).opacity(1. - tie.passed(now));
            drawn.extend(render_arrow(&way, color));
            ways.push(way);
            let label = words_of(&ways, ways.len() - 1, LABEL, &[]);
            drawn.extend(label.map(|label| {
                arrow_words(told, label, ways.last(), color)
                    .debug_selector(|| "command-center-arrow-gone".into())
                    .into_any_element()
            }));
        }
        let mut labels: Vec<Place> = Vec::new();
        let ways: Vec<Vec<At>> = arrows.iter().map(|(_, way)| way.clone()).collect();
        for (at, (tie, way)) in arrows.iter().enumerate() {
            let told = &tie.message;
            let came = if calm { 1. } else { tie.passed(now) };
            let color = color(told.said).opacity(ease_out_quint()(came));
            drawn.extend(render_arrow(way, color));
            if let Some(label) = words_of(&ways, at, LABEL, &labels) {
                labels.push(label);
                let ix = labels.len() - 1;
                let label = arrow_words(told, label, Some(way), color)
                    .id(("command-center-arrow", ix))
                    .debug_selector(move || format!("command-center-arrow-{ix}"))
                    .role(Role::Label)
                    .aria_label(self.says(told, cx));
                drawn.push(label.into_any_element());
            }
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
        let goes = travelled < 1. && whole > 0.;
        if goes {
            let head = ease_in_out(travelled) * whole;
            let at = stretch(&way, 0., head / whole).last().copied();
            let line = if calm { (2.5, 0.9) } else { (1.5, 0.35) };
            drawn.push(painted(move |origin, window| {
                paint(&way, line.0, color.opacity(line.1), origin, window);
                for (long, wide, strong) in TRAIL.into_iter().filter(|_| !calm) {
                    let from = (head - long).max(0.);
                    let part = stretch(&way, from / whole, head / whole);
                    paint(&part, wide, color.opacity(strong), origin, window);
                }
            }));
            if let Some((x, y)) = at.filter(|_| !calm) {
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
                    .shadow(vec![shine(color, 10., 2., false)]);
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
            top: over.unwrap_or(at.top + at.height + NOTE_OVER),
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
                Party::You | Party::Away => return None,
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

/// The dashes and the head of the arrow that goes by `way`.
fn render_arrow(way: &[At], color: Hsla) -> Option<AnyElement> {
    let (&end, &before) = (way.last()?, way.iter().rev().nth(1)?);
    // It enters by a side of the card, from the room between columns.
    let sign = if end.0 > before.0 { 1. } else { -1. };
    let whole = length(way);
    let way = way.to_vec();
    Some(painted(move |origin, window| {
        let mut at = 0.;
        while at < whole - ARROW {
            let to = (at + DASH.0).min(whole - ARROW);
            let dash = stretch(&way, at / whole, to / whole);
            paint(&dash, 2., color, origin, window);
            at += DASH.0 + DASH.1;
        }
        let unit = unit(window);
        let corner =
            |x: f32, y: f32| origin + point(end.0 - sign * x, end.1 + y).map(|at| at * unit);
        let ends = [(0., 0.), (ARROW, -ARROW / 2.), (ARROW, ARROW / 2.)];
        let mut head = PathBuilder::fill();
        head.add_polygon(&ends.map(|(x, y)| corner(x, y)), true);
        if let Ok(head) = head.build() {
            window.paint_path(head, color);
        }
    }))
}

/// The start of what an arrow says, at `label`: next to its end, over it or
/// under it.
fn arrow_words(told: &Told, label: Place, way: Option<&Vec<At>>, color: Hsla) -> Div {
    let end = way.and_then(|way| way.last());
    let over = end.is_some_and(|end| label.top < end.1);
    placed(div(), label)
        .flex()
        .flex_col()
        .when(over, |label| label.justify_end())
        .overflow_hidden()
        .text_center()
        .text_size(rems(10. / 16.))
        .line_height(rems(13. / 16.))
        .text_color(color)
        .children(two_lines(&told.text, LABEL_LETTERS).map(|line| {
            // One line over the arrow when it is enough.
            div()
                .whitespace_nowrap()
                .when(line.is_empty(), |line| line.hidden())
                .child(line)
        }))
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
