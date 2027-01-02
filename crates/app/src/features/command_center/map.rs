//! The map: a box per machine, joined to the message field by a line, with
//! its open sessions as cards side by side and the smaller cards of their
//! subagents hanging from each one. The ones asleep and the ones that don't
//! fit fold in a line per machine that opens in pills. Choosing a card, a pill or a subagent
//! is choosing who gets what is written ([`CommandCenter::choose_or_leave`]);
//! the map itself sends nothing.
//!
//! Which ones show and where is [`Folds::boxes`] and [`lay_out`] in
//! `gentle_core::command_center`. It is known without drawing it, so only
//! what is in sight is drawn, and what something moves can be kept in its
//! place.

use std::collections::{BTreeMap, HashSet};
use std::ops::Range;

use gentle_core::command_center::{
    Before, CARD_HEAD, CARD_SAYS, Carries, Folds, HANG_GAP, HANG_TURN, Holds, Item, Layout, MORE,
    Party, Place, SPINE, SPINE_IN, SPINE_LINE, SUBAGENT, SessionEntry, SessionState, Site, Spot,
    Subagents, ToDo, columns, finds, keep_in_place, lay_out, next_row, one_line, subagent_line,
    subagent_lines, subagent_place, subagents_fold, subagents_shown,
};
use gpui_kit::assets::IconName;
use gpui_kit::component::input::{Input, InputEvent, InputState, MoveDown};
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{Icon, Selectable as _, Sizable as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use super::motion::Folding;
use super::traffic::Sight;
use super::view::{button, quiet, reached, subagent_words, text, waits};
use super::{CommandCenter, CommandCenterEvent, KEYS, LINE_MOST, Recipient};
use crate::features::remote;
use crate::features::session::command_center::{SessionSubagent, SubagentState};
use crate::features::workspace::SessionKey;
use crate::shared::button::ActionButton;
use crate::shared::{language, themes, ui};

/// How round the line from the message field to the boxes turns, px at 100 %.
const SPINE_TURN: f32 = 8.;
/// Between the dots behind the boxes, px at 100 %.
const DOTS: f32 = 20.;
/// The segments at most of a bar of tasks; past them it is one, continuous.
const SEGMENTS: usize = 12;
/// The part at most of a folded line for its dots, one a session, and what
/// each one takes, px at 100 %.
const FOLDED_DOTS: f32 = 0.4;
const FOLDED_DOT: f32 = 10.5;
/// The room on the right for the scrollbar.
const RIGHT: f32 = 14.;

/// The map's height at most in one column, over the screen's, and at least,
/// px at 100 %.
const COLUMN_HEIGHT: f32 = 0.7;
const COLUMN_MIN_HEIGHT: f32 = 240.;

/// The search and its line over the rows, px at 100 %.
const TOOLS: f32 = 44.;

/// Narrowest boxes (px at 100 %) under a button to load every session with its
/// words: below it, only its icon.
const LOAD_ALL_NAMED_MIN_WIDTH: f32 = 640.;

/// Key of the app's `settings.json`: whether the map is in its minimal view.
const MINIMAL: &str = "commandCenterMinimal";

pub(super) struct Map {
    pub(super) search: Entity<InputState>,
    _searched: Subscription,
    pub(super) focus: FocusHandle,
    pub(super) folds: Folds<SessionKey>,
    /// Each card is only its head, and no subagent hangs from it.
    pub(super) minimal: bool,
    /// What the arrows are on, and which line of its subagents.
    cursor: Option<RowLine>,
    /// The subagent on that line when it was last drawn, by its id: none on
    /// the line that folds them.
    on_agent: Option<String>,
    /// Whether it had the keyboard on the last frame.
    pub(super) had_focus: bool,
    /// The session chosen on the last frame, and the ones chosen or left since
    /// the pointer is on the map: each stays a card, or a pill, until it goes.
    chosen: Option<SessionKey>,
    passed: Vec<SessionKey>,
    /// Since when that one is: its arrows grow from then.
    pub(super) chosen_at: u64,
    /// Where the pointer was when it left the window, which goes on saying it
    /// is there, when the screen came back, or when it chose from the menu
    /// over the map.
    pub(super) left_at: Option<Point<Pixels>>,
    pub(super) scroll: ScrollHandle,
    /// Blank room over the rows, so the one under the pointer can stay there.
    /// It goes when the pointer does, or the wheel turns.
    pub(super) lead: f32,
    wheeled: bool,
    /// The height of it all.
    room: f32,
    /// What it shows and where, as last laid out.
    drawn: Vec<Drawn>,
    /// Its boxes, without the `lead`, how tall it is and how wide.
    boxes: Vec<Place>,
    tall: f32,
    wide: f32,
    /// What folds or unfolds, comes or leaves.
    pub(super) folding: Option<Folding>,
    /// Where the pointer was as that began, and on what: what goes by under
    /// it on the way isn't what it is on.
    pointed_at: Option<(Point<Pixels>, Option<Spot<SessionKey>>)>,
    /// The row to scroll to, or that line of its subagents.
    reveal: Option<RowLine>,
}

/// Something of the map, and a line of its subagents when it is that one.
pub(super) type RowLine = (Spot<SessionKey>, Option<usize>);

pub(super) struct Drawn {
    spot: Spot<SessionKey>,
    /// Its place in the map, without the `lead`.
    pub(super) place: Place,
    /// The one it goes to, for the arrows, and how far its subagents will hang.
    rests: (Place, f32),
    /// It is still coming in.
    new: bool,
    /// It is a session's card.
    pub(super) card: bool,
    /// How far under it its subagents hang.
    hangs: f32,
    /// The lines of its subagents the arrows go through.
    pub(super) stops: Range<usize>,
    /// Whether the last of them shows the rest, or folds them.
    pub(super) folds: bool,
}

impl Drawn {
    /// Whether `line` is the one that shows the rest of its subagents.
    pub(super) fn folds_at(&self, line: usize) -> bool {
        self.folds && line + 1 == self.stops.end
    }
}

impl Map {
    pub(super) fn new(window: &mut Window, cx: &mut Context<CommandCenter>) -> Self {
        let search = cx.new(|cx| {
            InputState::new(window, cx).placeholder(language::text(cx, "command_center.find"))
        });
        let searched = cx.subscribe_in(&search, window, |this, _, event, window, cx| {
            match event {
                InputEvent::Change => {
                    // Other rows: from the top.
                    this.map.drawn.clear();
                    this.map.scroll.set_offset(Point::default());
                    cx.notify();
                }
                InputEvent::PressEnter { .. } => this.choose_found(window, cx),
                _ => {}
            }
        });
        Self {
            search,
            _searched: searched,
            focus: cx.focus_handle().tab_index(0).tab_stop(true),
            folds: Folds::default(),
            minimal: themes::store_path()
                .and_then(|path| themes::read_key(&path, MINIMAL))
                .and_then(|minimal| minimal.as_bool())
                .unwrap_or(false),
            cursor: None,
            on_agent: None,
            had_focus: false,
            chosen: None,
            passed: Vec::new(),
            chosen_at: 0,
            left_at: None,
            scroll: ScrollHandle::new(),
            lead: 0.,
            wheeled: false,
            room: 0.,
            drawn: Vec::new(),
            boxes: Vec::new(),
            tall: 0.,
            wide: 0.,
            folding: None,
            pointed_at: None,
            reveal: None,
        }
    }

    /// Where everything is now, before `pressed` folds or unfolds.
    pub(super) fn before(&self, pressed: Option<Spot<SessionKey>>) -> Before<SessionKey> {
        let items = self.drawn.iter();
        let items = items.map(|row| (row.spot.clone(), row.place, row.hangs));
        Before {
            items: items.collect(),
            boxes: self.boxes.clone(),
            height: self.tall,
            pressed,
        }
    }

    /// How many subagents hang from each one, and whether a line folds the
    /// rest.
    pub(super) fn under(&self) -> Vec<(Spot<SessionKey>, usize, bool)> {
        let rows = self.drawn.iter().map(|row| {
            let agents = row.stops.len() - usize::from(row.folds);
            (row.spot.clone(), agents, row.folds)
        });
        rows.collect()
    }

    /// The screen comes back: from the first row, whatever the pointer rests
    /// on.
    pub(super) fn back_to_top(&mut self, window: &Window) {
        self.had_focus = false;
        self.left_at = Some(window.mouse_position());
        self.scroll.set_offset(Point::default());
        self.lead = 0.;
        self.drawn.clear();
        self.folding = None;
        self.reveal = None;
    }

    /// Whether the pointer hasn't moved since it left, or since the screen
    /// came back under it.
    pub(super) fn pointer_rests(&self, window: &Window) -> bool {
        self.left_at == Some(window.mouse_position())
    }

    /// Scroll to the card of `key`, or to that `line` of its subagents, the
    /// next time the map is drawn.
    pub(super) fn reveal(&mut self, key: &SessionKey, line: Option<usize>) {
        self.reveal = Some((Spot::Session(key.clone()), line));
    }

    pub(super) fn row(&self, spot: &Spot<SessionKey>) -> Option<&Drawn> {
        self.drawn.iter().find(|row| row.spot == *spot)
    }

    /// Where a session's card, or the one of a subagent, is in the map.
    /// What is painted over it all, such as what travels between two of them,
    /// goes by this, under the `lead`.
    pub(super) fn place_of(&self, (spot, line): &RowLine) -> Option<Place> {
        let row = self.row(spot)?;
        Some(line.map_or(row.place, |line| {
            subagent_place(row.place, line, row.folds_at(line))
        }))
    }

    /// The box of the machine `id`, under the `lead`.
    pub(super) fn box_of(&self, id: &str) -> Option<Place> {
        let mut heads = self.drawn.iter().filter_map(|row| match &row.spot {
            Spot::Machine(machine) => Some(machine),
            _ => None,
        });
        let ix = heads.position(|machine| machine.as_deref() == Some(id))?;
        let within = self.boxes.get(ix)?;
        Some(Place {
            top: within.top + self.lead,
            ..*within
        })
    }

    /// Where the pointer is in the map, seen from `top`, when it is on it.
    pub(super) fn pointer(&self, top: f32, window: &Window) -> Option<(f32, f32)> {
        let (view, pointer) = (self.scroll.bounds(), window.mouse_position());
        if !view.contains(&pointer) || self.pointer_rests(window) {
            return None;
        }
        let at = pointer - view.origin;
        Some((at.x / unit(window), at.y / unit(window) + top))
    }

    /// What is under the pointer: the thing it is on, else the last one over
    /// it.
    fn pointed(&self, window: &Window) -> Option<&Spot<SessionKey>> {
        let height = self.room - self.scroll.bounds().size.height / unit(window);
        let scrolled = (-self.scroll.offset().y / unit(window)).min(height).max(0.);
        let (x, y) = self.pointer(scrolled - self.lead, window)?;
        let on = |row: &&Drawn| {
            let Place {
                left,
                top,
                width,
                height,
            } = row.place;
            let bottom = top + height + row.hangs;
            (left..left + width).contains(&x) && (top..bottom).contains(&y)
        };
        let next = self.drawn.partition_point(|row| row.place.top <= y);
        let over = self.drawn[..next].iter().rev().filter(|row| !row.new);
        let row = over.clone().find(on).or(over.clone().next());
        row.map(|row| &row.spot)
    }

    /// What the arrows start from, and the line in it: where they were, else
    /// the chosen session, else the first one that does something.
    fn at_cursor(&self, chosen: Option<&SessionKey>) -> Option<(usize, Option<usize>)> {
        let at = |spot: &Spot<SessionKey>| self.drawn.iter().position(|row| row.spot == *spot);
        let cursor = self.cursor.as_ref().and_then(|(spot, line)| {
            let ix = at(spot)?;
            let stops = &self.drawn[ix].stops;
            let line = line.filter(|_| !stops.is_empty());
            Some((ix, line.map(|line| line.clamp(stops.start, stops.end - 1))))
        });
        let row = || {
            let chosen = chosen.and_then(|key| at(&Spot::Session(key.clone())));
            chosen.or_else(|| self.drawn.iter().position(|row| acts(&row.spot)))
        };
        cursor.or_else(|| Some((row()?, None)))
    }
}

/// Whether the arrows are on a row, and it shows: as any focus does, only
/// while the keyboard is what the user is using.
#[derive(Clone, Copy)]
struct Cursor {
    here: bool,
    /// The line of its subagents it is on, instead of its card.
    line: Option<usize>,
    seen: bool,
}

/// Whether it does something: what the arrows stop at.
fn acts(row: &Spot<SessionKey>) -> bool {
    matches!(row, Spot::Session(_) | Spot::Folded(_))
}

/// A px at 100 % now.
pub(super) fn unit(window: &Window) -> Pixels {
    window.rem_size() / 16.
}

/// Whether what `entry` does isn't known because its machine is out of reach.
pub(super) fn unreached(entry: &SessionEntry<SessionKey>) -> bool {
    entry.state == SessionState::Unopened && entry.machine.is_some()
}

/// What `entry` does in words, and its color.
pub(super) fn entry_words(entry: &SessionEntry<SessionKey>, cx: &App) -> (String, Hsla) {
    let far = entry.machine.is_some();
    state_words(entry.state, entry.running_subagents, far, cx)
}

/// A state in words, of a session with that many subagents `running`, and its
/// color; `far` when it is another machine's.
pub(super) fn state_words(
    state: SessionState,
    running: usize,
    far: bool,
    cx: &App,
) -> (String, Hsla) {
    let (key, color) = match state {
        SessionState::SubagentsWork if running == 1 => {
            ("command_center.state.subagent", ui::accent())
        }
        SessionState::SubagentsWork => ("command_center.state.subagents", ui::accent()),
        SessionState::Starting => ("bots.state.starting", ui::accent()),
        SessionState::NeedsYou => ("command_center.state.needs_you", ui::warning()),
        SessionState::Failed => ("command_center.state.failed", ui::danger()),
        SessionState::Working => ("command_center.state.working", ui::accent()),
        SessionState::DoneUnseen => ("command_center.state.done", ui::success()),
        SessionState::Idle => ("command_center.state.idle", ui::muted()),
        // Any other machine lists what its sessions do, while it is in reach.
        SessionState::Unopened if far => ("command_center.state.unreached", ui::faint()),
        SessionState::Unopened => ("command_center.state.unopened", ui::faint()),
        SessionState::Asleep => ("command_center.state.asleep", ui::faint()),
    };
    let words = language::text(cx, key).replace("{}", &running.to_string());
    (words, color)
}

/// How many sessions are in a state, as [`state_words`].
pub(super) fn count_words(
    count: usize,
    state: SessionState,
    far: bool,
    cx: &App,
) -> (String, Hsla) {
    let (words, color) = state_words(state, count, far, cx);
    let words = match state {
        SessionState::NeedsYou if count > 1 => language::text(cx, "command_center.state.need_you"),
        _ => words,
    };
    (format!("{count} {words}"), color)
}

/// Whether something goes on in a session in this state.
fn works(state: SessionState) -> bool {
    use SessionState::{Starting, SubagentsWork, Working};
    matches!(state, Working | SubagentsWork | Starting)
}

pub(super) fn sessions_text(count: usize, cx: &App) -> String {
    match count {
        1 => language::text(cx, "command_center.map.session"),
        _ => language::text(cx, "command_center.map.sessions").replace("{}", &count.to_string()),
    }
}

/// What a machine's system is called, by its name in Rust.
fn system(os: &str) -> Option<&'static str> {
    match os {
        "macos" => Some("macOS"),
        "linux" => Some("Linux"),
        "windows" => Some("Windows"),
        _ => None,
    }
}

/// Whether a subagent shows however old it is: it works or asks.
fn matters(subagent: &SessionSubagent) -> bool {
    use SubagentState::{Running, Waiting};
    matches!(subagent.state, Running | Waiting)
}

/// What the button that hides a session's subagents, or shows them, says.
pub(super) fn fold_label(hidden: bool) -> &'static str {
    match hidden {
        true => "command_center.map.show_agents",
        false => "command_center.map.hide_agents",
    }
}

pub(super) fn fold_icon(hidden: bool) -> IconName {
    match hidden {
        true => IconName::ChevronRight,
        false => IconName::ChevronDown,
    }
}

/// The app's robot, an agent's, in the `color` of what it does; `size` in px
/// at 100 %.
fn robot(size: f32, color: Hsla) -> Div {
    div()
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .size(rems(size / 16.))
        .rounded(rems(size * 0.3 / 16.))
        .bg(color.opacity(0.16))
        .child(
            Icon::new(IconName::Bot)
                .size(rems(size * 0.6 / 16.))
                .text_color(color),
        )
}

/// How far a list of tasks got: a segment for each, or one line past a few.
fn task_bar(to_do: &ToDo) -> Div {
    let part = |color: Hsla| div().h_full().bg(color);
    let (done, now) = (ui::petal(), ui::petal().opacity(0.45));
    let left = ui::fg().opacity(0.12);
    let bar = h_flex().flex_none().w_full().h(rems(4. / 16.));
    let count = to_do.tasks.len();
    if count > SEGMENTS {
        let long = |tasks: usize| relative(tasks as f32 / count as f32);
        let under_way = usize::from(to_do.now.is_some());
        return bar
            .rounded_full()
            .overflow_hidden()
            .bg(left)
            .child(part(done).w(long(to_do.done)))
            .child(part(now).w(long(under_way)));
    }
    let tasks = to_do.tasks.iter().enumerate();
    bar.gap(rems(3. / 16.)).children(tasks.map(|(ix, task)| {
        let color = match task.status.as_str() {
            "done" => done,
            _ if to_do.now == Some(ix) => now,
            _ => left,
        };
        part(color).flex_1().rounded_full()
    }))
}

/// "2 of 5".
pub(super) fn tasks_done(to_do: &ToDo, cx: &App) -> String {
    language::text(cx, "command_center.tasks.done")
        .replacen("{}", &to_do.done.to_string(), 1)
        .replacen("{}", &to_do.tasks.len().to_string(), 1)
}

/// A dot before what is in this state; it breathes while it `works`.
fn dot(color: Hsla, works: bool, cx: &App) -> Div {
    let dot = div()
        .flex_none()
        .size(rems(7. / 16.))
        .rounded_full()
        .bg(color);
    if works && !cx.reduce_motion() {
        ui::pulse(dot)
    } else {
        dot
    }
}

/// The dot of a folded session: hollow when nothing goes on in it.
fn state_dot(state: SessionState, cx: &App) -> Div {
    use SessionState::{Asleep, Idle, Unopened};
    let (_, color) = state_words(state, 0, false, cx);
    match state {
        Idle | Unopened | Asleep => dot(transparent_black(), false, cx)
            .border_1()
            .border_color(color),
        _ => dot(color, works(state), cx),
    }
}

/// The question's number in the list, as its card has it.
pub(super) fn number_badge(number: usize) -> Div {
    div()
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .h(rems(20. / 16.))
        .min_w(rems(20. / 16.))
        .px(rems(5. / 16.))
        .rounded_full()
        .bg(ui::warning())
        .text_color(ui::popover_bg())
        .text_xs()
        .font_weight(FontWeight::BOLD)
        .child(number.to_string())
}

/// A line that goes down and turns right at its end, to what hangs from it.
fn elbow(turn: f32) -> Div {
    div()
        .absolute()
        .border_l_1()
        .border_b_1()
        .border_color(ui::muted().opacity(0.6))
        .rounded_bl(rems(turn / 16.))
}

pub(super) fn placed(element: Div, place: Place) -> Div {
    element
        .absolute()
        .left(rems(place.left / 16.))
        .top(rems(place.top / 16.))
        .w(rems(place.width / 16.))
        .h(rems(place.height / 16.))
}

/// The dots behind the boxes, which go with them.
fn dots(scroll: ScrollHandle) -> impl IntoElement {
    canvas(
        |_, _, _| {},
        move |bounds, _, window, _| {
            let gap = DOTS * unit(window);
            let color = ui::border_strong();
            let mut y = scroll.offset().y % gap + gap;
            while y < bounds.size.height {
                let mut x = gap;
                while x < bounds.size.width {
                    let at = Bounds::new(bounds.origin + point(x, y), size(px(1.), px(1.)));
                    window.paint_quad(fill(at, color));
                    x += gap;
                }
                y += gap;
            }
        },
    )
    .absolute()
    .size_full()
}

impl CommandCenter {
    /// The map, `width` wide; in one column with the rest when `column` gives
    /// the screen's height. Px at 100 %.
    pub(super) fn render_map(
        &mut self,
        width: f32,
        column: Option<f32>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let unit = unit(window);
        let width = width - RIGHT;
        let across = columns(width);
        let query = self.map.search.read(cx).value().to_string();
        if !query.trim().is_empty() {
            self.tell_about(cx);
        }
        let chosen = self.target().map(|talk| talk.key);
        let focused = self.map.focus.is_focused(window);
        let keys = focused && window.last_input_was_keyboard();
        let came = keys && !self.map.had_focus;
        self.map.had_focus = focused;

        // What stays where it is, whatever changed: the row under the pointer,
        // the one the keyboard is on, the chosen one, or the first in sight.
        // Only the first may leave blank room over the map for it.
        let view = self.map.scroll.bounds().size.height / unit;
        let offset = -self.map.scroll.offset().y / unit;
        // Not yet held to what there is to scroll.
        let scrolled = offset.min(self.map.room - view).max(0.);
        let on_screen = |top: f32| top + self.map.lead - scrolled;
        let pointer = window.mouse_position();
        let moving = self.map.folding.is_some() && !self.map.wheeled;
        let pointed = self.map.pointed_at.take();
        let pointed = pointed.filter(|(at, _)| moving && *at == pointer);
        let pointed = pointed.map_or_else(|| self.map.pointed(window).cloned(), |(_, on)| on);
        let mut held: Vec<SessionKey> = Vec::new();
        if let Some(Spot::Session(key)) = &pointed {
            held.push(key.clone());
        }
        // A card that folds or comes over what the pointer is on would push
        // the rest of the map.
        if self.map.chosen != chosen {
            self.map.chosen_at = self.now(cx);
            let before = std::mem::replace(&mut self.map.chosen, chosen.clone());
            self.map
                .passed
                .extend(before.into_iter().chain(chosen.clone()));
        }
        if pointed.is_none() {
            self.map.passed.clear();
        }
        held.extend(self.map.passed.iter().cloned());
        let drawn = &self.map.drawn;
        let cursor = self.map.at_cursor(chosen.as_ref()).filter(|_| focused);
        if let Some((ix, line)) = cursor {
            let spot = &drawn[ix].spot;
            if let Spot::Session(key) = spot {
                held.push(key.clone());
            }
            if came && self.map.reveal.is_none() {
                self.map.reveal = Some((spot.clone(), line));
            }
        }
        let was = self.map.at_cursor(chosen.as_ref()).filter(|(ix, _)| {
            let remembered = self.map.cursor.as_ref();
            focused || remembered.is_some_and(|(spot, _)| *spot == drawn[*ix].spot)
        });
        let at = |spot: &Spot<SessionKey>| drawn.iter().position(|row| row.spot == *spot);
        let first = drawn.partition_point(|row| on_screen(row.place.top) < 0.);
        let in_sight = |ix: &usize| (0. ..view).contains(&on_screen(drawn[*ix].place.top));
        let chosen_at = chosen.clone().and_then(|key| at(&Spot::Session(key)));
        let cursor = cursor.map(|(ix, _)| ix);
        let mut stay: Vec<usize> = cursor.into_iter().chain(chosen_at).collect();
        stay.retain(in_sight);
        stay.splice(0..0, pointed.as_ref().and_then(at));
        let stay_of = |rows: &[usize]| -> Vec<(Spot<SessionKey>, f32)> {
            let rows = rows.iter().map(|ix| &drawn[*ix]);
            rows.map(|row| (row.spot.clone(), on_screen(row.place.top)))
                .collect()
        };
        let stay = stay_of(&stay);
        // The one cut at the top when it takes all there is to see.
        let next = (first..drawn.len()).take(8).chain(first.checked_sub(1));
        let others = stay_of(&next.collect::<Vec<_>>());

        let minimal = self.map.minimal;
        let mut notices = self.notices_on_cards(cx);
        let mut folds = std::mem::take(&mut self.map.folds);
        folds.tie(self.tied(chosen.as_ref()));
        let boxes = folds.boxes(&self.sessions, &query, chosen.as_ref(), &held);
        let cards = boxes
            .iter()
            .flat_map(|within| within.cards.iter().flatten());
        let cards: HashSet<_> = cards.map(|entry| &entry.key).collect();
        let has = |party: &Party<SessionKey>| match party {
            Party::Session(key) => cards.contains(key),
            Party::Machine(id) => {
                let mut sites = boxes.iter().filter_map(|within| within.site);
                sites.any(|site| site.id == *id)
            }
            _ => false,
        };
        let mut told = self.told_in_words(across, has, cx);
        if minimal {
            notices.clear();
            told.clear();
        }
        let mut map = lay_out(&boxes, width, |entry| Carries {
            tasks: !minimal
                && self
                    .agent(&entry.key)
                    .is_some_and(|agent| agent.read(cx).to_do().is_some()),
            says: told.contains_key(&entry.key),
            notice: notices.contains_key(&entry.key),
            lines: subagent_lines(entry.subagents, self.showing(&folds, &entry.key, cx)),
            folds: subagents_fold(entry.subagents, self.showing(&folds, &entry.key, cx)),
        });
        let items = map.items.iter();
        let rests: Vec<_> = items.map(|item| (item.place, item.hangs)).collect();
        let now = self.now(cx);
        // Something came, left or takes another room, in a map as wide.
        let items = map.items.iter().map(|item| &item.spot);
        let before = self.map.drawn.iter().map(|row| (&row.spot, &row.rests));
        let changed = !before.eq(items.zip(&rests));
        let there = !self.map.drawn.is_empty() && self.map.wide == width;
        if changed && there && !cx.reduce_motion() {
            self.map.changed(now);
            window.request_animation_frame();
        }
        self.map.wide = width;
        self.map.pointed_at = Some((pointer, pointed.clone()));
        let folding = self.map.folding.as_ref();
        if let Some(folding) = folding {
            folding.place(&mut map, now);
        }
        let Layout {
            items,
            boxes,
            height: total,
        } = map;
        let stops = |holds: &Holds<SessionKey>| match holds {
            Holds::Card(entry) => {
                let showing = self.showing(&folds, &entry.key, cx);
                let lines = subagent_lines(entry.subagents, showing);
                (0..lines, subagents_fold(entry.subagents, showing))
            }
            _ => (0..0, false),
        };
        let drawn: Vec<_> = items
            .iter()
            .zip(rests)
            .map(|(item, rests)| {
                let (stops, folds) = stops(&item.holds);
                Drawn {
                    spot: item.spot.clone(),
                    place: item.place,
                    rests,
                    new: folding.is_some_and(|folding| !folding.had(&item.spot)),
                    card: matches!(item.holds, Holds::Card(_)),
                    hangs: item.hangs,
                    stops,
                    folds,
                }
            })
            .collect();
        if let Some((ix, line)) = was {
            let was = (self.map.drawn[ix].spot.clone(), line);
            if let Some((to, on_agent)) = self.follow_cursor(ix, line, &drawn, &folds, cx) {
                if keys && to != was {
                    self.map.reveal = Some(to.clone());
                }
                self.map.cursor = Some(to);
                self.map.on_agent = on_agent;
            }
        }
        // In a column the boxes get the room they take, up to a part of the
        // screen.
        let least = if items.is_empty() { TOOLS } else { total };
        let most = |height: f32| (height * COLUMN_HEIGHT).max(COLUMN_MIN_HEIGHT) - TOOLS;
        let column = column.map(|height| least.min(most(height)));
        let map = &mut self.map;
        map.drawn = drawn;
        map.boxes.clone_from(&boxes);
        map.tall = total;
        let place = |spot: &Spot<SessionKey>| {
            let row = map.drawn.iter().find(|row| row.spot == *spot);
            row.map(|row| row.place.top)
        };
        let mut top = scrolled;
        if view > 0. {
            let find = |rows: &[(Spot<SessionKey>, f32)]| {
                let mut rows = rows.iter();
                rows.find_map(|(spot, at)| Some(keep_in_place(*at, place(spot)?)))
            };
            let wheeled = std::mem::take(&mut map.wheeled);
            let under = pointed.as_ref().and_then(place).filter(|_| !wheeled);
            let most = (total - column.unwrap_or(view)).max(0.);
            (map.lead, top) = match find(&stay).or_else(|| find(&others)) {
                Some(stays) if under.is_some() => stays,
                Some((_, top)) => (0., top.min(most)),
                None => (0., 0.),
            };
            let reveal = map.reveal.take();
            if let Some(shows) = reveal.and_then(|row| map.place_of(&row)) {
                let from = map.lead + shows.top;
                let to = from + shows.height;
                top = top.max(to - view).min(from);
                // The only column has to show that part of the map too.
                if let Some(map_at) = self.map_at.get().filter(|_| column.is_some() && keys) {
                    let place = |y: f32| map_at.top() + (TOOLS + y - top) * unit;
                    let (page, at) = (self.page.bounds(), self.page.offset());
                    let y =
                        at.y.min(page.bottom() - place(to))
                            .max(page.top() - place(from));
                    self.page.set_offset(point(at.x, y.min(px(0.))));
                }
            }
            if (top - offset).abs() > 0.01 {
                map.scroll.set_offset(point(px(0.), -top * unit));
            }
        }
        // Room under the rows too, for the one that stays.
        let room = (map.lead + total).max(top + column.unwrap_or(view));
        map.room = room;
        let cursor = map.at_cursor(chosen.as_ref()).filter(|_| focused);
        // The height it had on the last frame isn't this one's yet.
        let tall = self.size.get().height.max(view);
        let lead = self.map.lead;
        let sight = |place: &Place| {
            let top_at = place.top + lead;
            top_at < top + tall && top_at + place.height > top
        };
        let place = |place: Place| Place {
            top: place.top + lead,
            ..place
        };
        let mut drawn: Vec<AnyElement> = Vec::new();
        let mut above = 0.;
        for (ix, machine) in boxes.iter().enumerate() {
            // Down from the field, or from the box over this one.
            let turn = machine.top + lead + SPINE_IN;
            if across > 1 {
                let line = Place {
                    left: SPINE_LINE,
                    top: above,
                    width: machine.left - SPINE_LINE,
                    height: turn - above,
                };
                let line = placed(elbow(SPINE_TURN), line);
                let line = line.debug_selector(move || format!("command-center-spine-{ix}"));
                drawn.push(line.into_any_element());
            }
            above = turn - SPINE_TURN;
            if sight(machine) {
                let machine = placed(div(), place(*machine))
                    .debug_selector(move || format!("command-center-box-{ix}"))
                    .rounded_xl()
                    .border_1()
                    .border_color(ui::border())
                    .bg(ui::panel());
                drawn.push(machine.into_any_element());
            }
        }
        let sight_of = Sight {
            boxes: boxes.iter().copied().map(place).collect(),
            across,
            width,
            top,
            bottom: top + tall,
            now,
            calm: cx.reduce_motion(),
        };
        drawn.extend(self.render_curves(chosen.as_ref(), &sight_of, window, cx));
        for (ix, item) in items.iter().enumerate() {
            // The session's card and what hangs from it, as one.
            let all = Place {
                height: item.place.height + item.hangs,
                ..item.place
            };
            if !sight(&all) {
                continue;
            }
            let here = cursor.filter(|(row, _)| *row == ix);
            let on = Cursor {
                here: here.is_some(),
                line: here.and_then(|(_, line)| line),
                seen: keys && here.is_some(),
            };
            let body = match (&item.holds, &item.spot) {
                (Holds::Card(entry), _) => {
                    let showing = self.showing(&folds, &entry.key, cx);
                    let says = [&told, &notices];
                    let says = says.map(|of| of.get(&entry.key).map(String::as_str));
                    self.render_card(entry, says, showing, on, item, cx)
                }
                (Holds::Pill(entry), _) => self.render_pill(entry, on, cx),
                (Holds::Folded { counts, expanded }, Spot::Folded(machine)) => {
                    let dots = item.place.width * FOLDED_DOTS / FOLDED_DOT;
                    self.render_fold(machine, counts, *expanded, dots as usize, on, cx)
                }
                (Holds::Machine { site, sessions }, _) => {
                    render_machine(ix, *site, *sessions, cx).into_any_element()
                }
                _ => continue,
            };
            // What wasn't there comes in, out of what was pressed if anything was.
            let folding = self.map.folding.as_ref();
            let new = folding.filter(|folding| !folding.had(&item.spot));
            let item = placed(div(), place(all)).child(body);
            let item = item.when_some(new, |item, folding| item.opacity(folding.at(now)));
            drawn.push(item.into_any_element());
        }
        let none = items.is_empty();
        // Both of all the sessions, whatever the search finds.
        let mut summary = sessions_text(self.sessions.len(), cx);
        let machines = self.sessions.iter().map(|session| &session.machine);
        let machines: HashSet<_> = machines.map(|m| m.as_ref().map(|m| &m.id)).collect();
        let machines = machines.len();
        if machines > 1 {
            let on = language::text(cx, "command_center.map.machines");
            summary = format!("{summary} · {}", on.replace("{}", &machines.to_string()));
        }
        drop(items);
        self.map.folds = folds;
        drawn.extend(self.render_traffic(&sight_of, window, cx));

        let area = div()
            .id("command-center-map-rows")
            .debug_selector(|| "command-center-map-rows".into())
            .role(Role::Tree)
            .aria_label(language::text(cx, "command_center.map"))
            .track_focus(&self.map.focus)
            .on_key_down(cx.listener(Self::on_map_key))
            // What the pointer held in its place is free once it leaves.
            .on_hover(cx.listener(|_, over: &bool, _, cx| {
                if !over {
                    cx.notify();
                }
            }))
            .on_mouse_exit(cx.listener(|this, _, window, cx| {
                this.map.left_at = Some(window.mouse_position());
                cx.notify();
            }))
            .size_full()
            .overflow_y_scroll()
            .track_scroll(&self.map.scroll)
            .on_scroll(cx.listener(move |this, event: &ScrollEvent, _, cx| {
                if this.map.lead > 0. {
                    this.map.wheeled = true;
                    cx.notify();
                }
                // At its end the wheel is the column's.
                let up = event.delta.pixel_delta(unit * 20.).y > px(0.);
                let more = if up {
                    scrolled > 0.5
                } else {
                    scrolled + view + 0.5 < room
                };
                if more {
                    cx.stop_propagation();
                }
            }))
            .child(
                div()
                    .relative()
                    .w_full()
                    .h(rems(room / 16.))
                    .children(drawn),
            );
        v_flex()
            .debug_selector(|| "command-center-map".into())
            .relative()
            .min_w_0()
            .min_h_0()
            .gap_2()
            .map(|map| match column {
                Some(rows) => map.flex_none().w_full().h(rems((TOOLS + rows) / 16.)),
                None => map.flex_1(),
            })
            .when(across > 1 && !none, |map| {
                // The line's way from the message field to the boxes. In a
                // column the panel is between them.
                let over = if column.is_some() { 0. } else { 16. };
                map.child(
                    div()
                        .absolute()
                        .left(rems(SPINE_LINE / 16.))
                        .top(rems(-over / 16.))
                        .h(rems((TOOLS + over) / 16.))
                        .border_l_1()
                        .border_color(ui::muted().opacity(0.6)),
                )
            })
            .child(
                self.render_find(summary, width, window, cx)
                    .when(across > 1, |find| find.pl(rems(SPINE / 16.)))
                    .pr(rems(RIGHT / 16.)),
            )
            .child(if none {
                self.render_nothing_found(&query, cx).into_any_element()
            } else {
                div()
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .child(dots(self.map.scroll.clone()))
                    .child(area)
                    .vertical_scrollbar(&self.map.scroll)
                    .into_any_element()
            })
    }

    /// The arrows were on the row `ix` of the last frame, and on that `line`
    /// of it: they stay on it, or go to what takes its place in `rows`. Where
    /// that is, and the subagent there; none when nothing changes.
    fn follow_cursor(
        &self,
        ix: usize,
        line: Option<usize>,
        rows: &[Drawn],
        folds: &Folds<SessionKey>,
        cx: &App,
    ) -> Option<(RowLine, Option<String>)> {
        let place = |spot: &Spot<SessionKey>| rows.iter().position(|row| row.spot == *spot);
        let old = &self.map.drawn[ix];
        match (place(&old.spot), line) {
            (Some(at), Some(line)) => {
                let Spot::Session(key) = &old.spot else {
                    return None;
                };
                let agents = self.subagents_on(key, self.showing(folds, key, cx), cx);
                let row = &rows[at];
                let line = row.stops.clone().last().map(|last| {
                    let on = self.map.on_agent.as_ref();
                    let now = on.and_then(|on| agents.iter().position(|agent| agent.id == *on));
                    let agents = last.saturating_sub(usize::from(row.folds));
                    match old.folds_at(line) && row.folds {
                        true => last,
                        false => now.unwrap_or(line.min(agents)),
                    }
                });
                let on = line.and_then(|line| agents.into_iter().nth(line));
                Some(((old.spot.clone(), line), on.map(|agent| agent.id)))
            }
            (Some(_), None) => None,
            (None, _) => {
                // After what is still there of the ones over it.
                let mut over = self.map.drawn[..ix].iter().rev();
                let from = over.find_map(|row| place(&row.spot));
                let (over, under) = rows.split_at(from.map_or(0, |at| at + 1));
                let mut next = under.iter().chain(over.iter().rev());
                let row = next.find(|row| acts(&row.spot))?;
                Some(((row.spot.clone(), None), None))
            }
        }
    }

    /// What each session is about, for the search to find it.
    fn tell_about(&mut self, cx: &App) {
        let mut sessions = std::mem::take(&mut self.sessions);
        for entry in &mut sessions {
            let asks = self
                .asks(&entry.key, cx)
                .map(|question| question.shown(cx).0);
            let agent = self.agent(&entry.key);
            let agents = agent.map_or_else(Vec::new, |agent| agent.read(cx).subagents());
            let agents = agents.into_iter();
            let agents = agents.flat_map(|agent| [Some(agent.name), agent.label]);
            entry.about = asks.into_iter().chain(agents.flatten()).collect();
        }
        self.sessions = sessions;
    }

    /// Whether the search finds the `subagent` itself.
    fn found(&self, subagent: &SessionSubagent, cx: &App) -> bool {
        let query = self.map.search.read(cx).value();
        let said = [Some(&subagent.name), subagent.label.as_ref()];
        !query.trim().is_empty() && said.into_iter().flatten().any(|said| finds(&query, said))
    }

    /// Choose the first one the search finds: a session, or the subagent it
    /// is found by.
    fn choose_found(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let query = self.map.search.read(cx).value();
        let mut rows = self.map.drawn.iter().filter(|row| row.card);
        let Some(Spot::Session(key)) = rows.next().map(|row| row.spot.clone()) else {
            return;
        };
        if query.trim().is_empty() || !self.pressed() {
            return;
        }
        // Also one the map doesn't show.
        let mut agents = self.subagents_on(&key, Subagents::All, cx).into_iter();
        let asks = self.asks(&key, cx).map(|question| question.shown(cx).0);
        let alone = self.entry(&key).map(|entry| SessionEntry {
            about: asks.into_iter().collect(),
            ..entry.clone()
        });
        let itself = alone.is_some_and(|entry| entry.found_by(&query));
        let to = Recipient {
            talk: self.talk(&key, cx),
            subagent: agents.find(|agent| !itself && self.found(agent, cx)),
        };
        self.choose_to(Some(to), window, cx);
    }

    /// How much of the subagents of `key` the map shows: nothing in its
    /// minimal view. A search looks for them, so it hides none.
    pub(super) fn showing(
        &self,
        folds: &Folds<SessionKey>,
        key: &SessionKey,
        cx: &App,
    ) -> Subagents {
        match folds.subagents(key) {
            _ if self.map.minimal => Subagents::Gone,
            Subagents::Hidden if self.searches(cx) => Subagents::Few,
            showing => showing,
        }
    }

    fn searches(&self, cx: &App) -> bool {
        !self.map.search.read(cx).value().trim().is_empty()
    }

    /// The subagents that hang from the card of `key`, the last launched
    /// first. In a search, the ones that matter are the ones it finds.
    pub(super) fn subagents_on(
        &self,
        key: &SessionKey,
        showing: Subagents,
        cx: &App,
    ) -> Vec<SessionSubagent> {
        let agent = self.agent(key);
        let agents = agent.map(|agent| agent.read(cx).subagents());
        let mut agents: Vec<_> = agents.into_iter().flatten().map(Some).collect();
        let found: Vec<_> = agents.iter().flatten().map(|a| self.found(a, cx)).collect();
        let matter = match found.contains(&true) {
            true => found,
            false => agents.iter().flatten().map(matters).collect(),
        };
        let shown = subagents_shown(&matter, showing).into_iter();
        shown.filter_map(|at| agents[at].take()).collect()
    }

    /// Bring what was chosen in sight: a subagent its card only counts is
    /// shown with the rest. The minimal view shows none, and what is folded
    /// stays so.
    pub(super) fn reveal_chosen(&mut self, cx: &App) {
        let Some(to) = self.recipient() else {
            return;
        };
        let key = &to.talk.key;
        let chosen = to.subagent.filter(|_| !self.map.minimal);
        let line = chosen.and_then(|chosen| {
            let line = |this: &Self, showing| {
                let mut agents = this.subagents_on(key, showing, cx).into_iter();
                agents.position(|agent| agent.id == chosen.id)
            };
            line(self, Subagents::All)?;
            // Out of what hides them, and then of the count.
            for _ in 0..2 {
                if line(self, self.map.folds.subagents(key)).is_none() {
                    self.map.folds.toggle_subagents(key);
                }
            }
            line(self, self.map.folds.subagents(key))
        });
        self.map.reveal(key, line);
    }

    /// What the machine `id` is called.
    fn machine_name(&self, id: &Option<String>) -> Option<String> {
        let mut machines = self
            .sessions
            .iter()
            .filter_map(|entry| entry.machine.as_ref());
        let machine = machines.find(|machine| Some(&machine.id) == id.as_ref());
        machine.map(|machine| machine.name.clone())
    }

    /// Every card as only its head, or whole again, with what was folded as it
    /// was. It is saved.
    fn toggle_minimal(&mut self, cx: &mut Context<Self>) {
        let minimal = !self.map.minimal;
        self.map.minimal = minimal;
        if minimal {
            self.traffic.without_subagents();
        }
        if let Some(path) = themes::store_path()
            && let Err(err) = themes::write_key(&path, MINIMAL, minimal.into())
        {
            eprintln!("gentle-shell-gpui: could not save the map's view: {err}");
        }
        cx.notify();
    }

    /// Loads every session left to load, and says how many; none when there
    /// is none. `named`, with its words.
    fn load_all_button(&self, named: bool, cx: &mut Context<Self>) -> Option<ActionButton> {
        let count = self.to_load(cx).len();
        if count == 0 {
            return None;
        }
        let says = language::text(cx, "command_center.map.load_all");
        let says = says.replace("{}", &count.to_string());
        let button = reached(ActionButton::new("command-center-map-load"))
            .debug_selector(|| "command-center-map-load".into())
            .small()
            .ghost()
            .icon(IconName::Download)
            // Pressed with the mouse, whatever has the keyboard keeps it.
            .on_mouse_down(MouseButton::Left, |_, window, _| window.prevent_default())
            .on_click(cx.listener(|this, _, _, cx| {
                if this.pressed() {
                    cx.emit(CommandCenterEvent::LoadAll);
                }
            }));
        Some(match named {
            true => button.label(says),
            false => button.tooltip(says),
        })
    }

    /// The search over the rows, with how many sessions there are, which is
    /// what yields, and the buttons that load them all and of the minimal
    /// view. The boxes are `width` px wide at 100 %.
    fn render_find(
        &self,
        summary: String,
        width: f32,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let writes = self.map.search.read(cx).focus_handle(cx).is_focused(window);
        h_flex()
            .flex_none()
            .h(rems(36. / 16.))
            .min_w_0()
            .gap_3()
            .child(
                quiet("command-center-map-count", summary)
                    .debug_selector(|| "command-center-map-count".into())
                    .flex_1()
                    .truncate(),
            )
            .child(
                ui::field()
                    .debug_selector(|| "command-center-find".into())
                    .when(writes, |field| field.border_color(ui::petal()))
                    // Down goes on to the first row.
                    .capture_action(cx.listener(|this, _: &MoveDown, window, cx| {
                        let first = this.map.drawn.iter().find(|row| acts(&row.spot));
                        if let Some(first) = first.map(|row| (row.spot.clone(), None)) {
                            this.map.cursor = Some(first);
                            this.map.focus.focus(window, cx);
                            cx.notify();
                        }
                        cx.stop_propagation();
                    }))
                    .w(rems(240. / 16.))
                    .min_w(rems(120. / 16.))
                    .child(
                        Input::new(&self.map.search)
                            .appearance(false)
                            .small()
                            .cleanable(true)
                            .prefix(Icon::new(IconName::Search).xsmall().text_color(ui::faint()))
                            .aria_label(language::text(cx, "command_center.find")),
                    ),
            )
            .children(self.load_all_button(width >= LOAD_ALL_NAMED_MIN_WIDTH, cx))
            .child(
                reached(ActionButton::new("command-center-minimal"))
                    .debug_selector(|| "command-center-minimal".into())
                    .small()
                    .ghost()
                    .icon(IconName::Rows3)
                    .tooltip(language::text(cx, "command_center.map.minimal"))
                    .selected(self.map.minimal)
                    .on_click(cx.listener(|this, _, _, cx| {
                        if this.pressed() {
                            this.toggle_minimal(cx);
                        }
                    })),
            )
    }

    fn render_nothing_found(&self, query: &str, cx: &mut Context<Self>) -> Div {
        let none = language::text(cx, "command_center.find.none").replace("{}", query.trim());
        h_flex()
            .flex_wrap()
            .min_w_0()
            .gap_2()
            .child(
                text("command-center-find-none", Role::Status, none)
                    .text_sm()
                    .text_color(ui::muted()),
            )
            .child(
                button(
                    "command-center-find-clear",
                    language::text(cx, "command_center.find.clear"),
                )
                .on_click(cx.listener(|this, _, window, cx| this.clear_search(window, cx))),
            )
    }

    /// Show every session again, with the keyboard still in the search.
    pub(super) fn clear_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.map.search.update(cx, |search, cx| {
            search.set_value("", window, cx);
            search.focus(window, cx);
        });
        self.map.drawn.clear();
        cx.notify();
    }

    /// What a screen reader hears of a session, and its number in the list.
    fn session_words(
        &self,
        entry: &SessionEntry<SessionKey>,
        cx: &App,
    ) -> (String, String, Hsla, Option<usize>) {
        let number = self.for_you.number(&entry.key);
        let (mut state, color) = entry_words(entry, cx);
        if let Some(waits) = waits(entry, cx) {
            state = format!("{state} · {waits}");
        }
        let heard = format!("{}, {state}, {}", entry.title, entry.workspace.name);
        // Past nine no key opens it.
        let number = number.filter(|number| *number <= KEYS);
        let heard = match number {
            Some(number) => format!("{number}. {heard}"),
            None => heard,
        };
        (heard, state, color, number)
    }

    /// What a card and a pill share: how they look chosen or with the arrows
    /// on them, and what a click does.
    fn render_choice(
        &self,
        kind: &'static str,
        entry: &SessionEntry<SessionKey>,
        heard: String,
        on: Cursor,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let key = entry.key.clone();
        let ix = self.sessions.iter().position(|other| other.key == key);
        let ix = ix.unwrap_or_default();
        // In the minimal view it stands for its subagents too.
        let chosen = self.recipient();
        let chosen = chosen.filter(|to| to.subagent.is_none() || self.map.minimal);
        let selected = chosen.is_some_and(|to| to.talk.key == key);
        let on_it = on.here && on.line.is_none();
        div()
            .id(SharedString::from(format!("{kind}-{key:?}")))
            .debug_selector(move || format!("{kind}-{ix}"))
            .role(Role::TreeItem)
            .aria_level(2)
            .aria_label(heard)
            .aria_selected(selected)
            .when(on_it, |choice| choice.aria_active_descendant())
            .size_full()
            .overflow_hidden()
            .border_1()
            .border_color(if selected || (on.seen && on_it) {
                ui::petal()
            } else if entry.state == SessionState::NeedsYou {
                ui::warning()
            } else {
                ui::border()
            })
            .when(selected, |choice| {
                choice.shadow(vec![BoxShadow {
                    color: ui::petal(),
                    offset: point(px(0.), px(0.)),
                    blur_radius: px(0.),
                    spread_radius: px(1.),
                    // Outside, it would show through the card too.
                    inset: true,
                }])
            })
            .bg(if selected {
                ui::raised()
            } else {
                ui::surface()
            })
            .cursor_pointer()
            .hover(|choice| choice.bg(ui::surface_hover()))
            .on_click(cx.listener(move |this, _, window, cx| this.choose_card(&key, window, cx)))
    }

    /// A session that is folded, once its machine's line is open.
    fn render_pill(
        &self,
        entry: &SessionEntry<SessionKey>,
        on: Cursor,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let (heard, ..) = self.session_words(entry, cx);
        self.render_choice("command-center-pill", entry, heard, on, cx)
            .flex()
            .items_center()
            .gap(rems(6. / 16.))
            .px(rems(10. / 16.))
            .rounded_full()
            .text_xs()
            .child(state_dot(entry.state, cx))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_color(ui::fg())
                    .child(entry.title.clone()),
            )
            .test_support()
            .into_any_element()
    }

    /// A session's card, which is `item`, and the ones of its subagents under
    /// it, no further than it hangs now.
    /// It `says` the last it told another session, or heard from it, and what
    /// came of its last notice.
    fn render_card(
        &self,
        entry: &SessionEntry<SessionKey>,
        says: [Option<&str>; 2],
        showing: Subagents,
        on: Cursor,
        item: &Item<SessionKey>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let key = entry.key.clone();
        let ix = self.sessions.iter().position(|other| other.key == key);
        let ix = ix.unwrap_or_default();
        let (mut heard, state, color, number) = self.session_words(entry, cx);
        let line = || h_flex().min_w_0().text_xs().line_height(rems(1.));
        let agent = self.agent(&key);
        // How far its tasks got, over the one it is on.
        let tasks = agent.as_ref().filter(|_| !self.map.minimal);
        let tasks = tasks.and_then(|agent| {
            let to_do = agent.read(cx).to_do()?;
            let count = tasks_done(&to_do, cx);
            let says = language::text(cx, "command_center.tasks.heard").replace("{}", &count);
            let now = to_do
                .now
                .map(|now| one_line(&to_do.tasks[now].title, LINE_MOST));
            heard = format!("{heard}, {says}");
            if let Some(now) = &now {
                heard = format!("{heard}, {now}");
            }
            let bar = task_bar(&to_do).debug_selector(move || format!("command-center-bar-{ix}"));
            let now = div().flex_1().min_w_0().truncate().children(now);
            let words = line()
                .gap_2()
                .child(now.text_color(ui::fg()))
                .child(div().flex_none().text_color(ui::muted()).child(count));
            let tasks = v_flex().flex_none().min_w_0().px(rems(10. / 16.));
            Some(tasks.gap(rems(4. / 16.)).child(bar).child(words))
        });
        let says = says.into_iter().flatten().map(|says| {
            heard = format!("{heard}, {says}");
            line()
                .flex_none()
                .h(rems(CARD_SAYS / 16.))
                .px(rems(10. / 16.))
                .text_color(ui::petal())
                .child(div().min_w_0().truncate().child(says.to_owned()))
        });
        let says: Vec<_> = says.collect();
        let title = div()
            .flex_1()
            .min_w_0()
            .truncate()
            .text_sm()
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(ui::fg())
            .child(entry.title.clone());
        let title = h_flex()
            .h(rems(20. / 16.))
            .min_w_0()
            .gap_2()
            .child(title)
            .children(number.map(number_badge));
        // The project is what yields.
        let project = div().min_w_0().truncate();
        let about = line()
            .gap_1()
            .text_color(ui::muted())
            .child(project.child(entry.workspace.name.clone()))
            .child("·")
            .child(div().flex_none().text_color(color).child(state));
        let count = agent.map_or(0, |agent| agent.read(cx).subagents().len());
        let folds = count > 0 && !self.searches(cx) && !self.map.minimal;
        let fold = folds.then(|| {
            let of = key.clone();
            let hidden = showing == Subagents::Hidden;
            let label = language::text(cx, fold_label(hidden));
            let tip = label.clone();
            h_flex()
                .id(SharedString::from(format!(
                    "command-center-agents-fold-{key:?}"
                )))
                .debug_selector(move || format!("command-center-agents-fold-{ix}"))
                .role(Role::Button)
                .aria_label(label)
                .aria_expanded(!hidden)
                .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
                .flex_none()
                .size(rems(24. / 16.))
                .justify_center()
                .rounded_md()
                .cursor_pointer()
                .text_color(ui::muted())
                .hover(|fold| fold.bg(ui::raised()).text_color(ui::fg()))
                .child(Icon::new(fold_icon(hidden)).xsmall())
                // The card under it finds no press left, so it isn't chosen.
                .on_click(cx.listener(move |this, _, _, cx| {
                    if this.pressed() {
                        this.hide_subagents(&of, cx);
                    }
                }))
                .test_support()
        });
        let head = h_flex()
            .flex_none()
            .h(rems((CARD_HEAD - 1.) / 16.))
            .min_w_0()
            .px(rems(10. / 16.))
            .gap_2()
            .child(robot(30., color))
            .child(v_flex().flex_1().min_w_0().child(title).child(about))
            .children(fold);

        let shown = self.subagents_on(&key, showing, cx);
        let chosen = self.recipient().filter(|to| to.talk.key == key);
        let chosen = chosen.and_then(|to| to.subagent);
        let card = Place {
            left: 0.,
            top: 0.,
            ..item.place
        };
        // What hangs from the session at that line, and the way to it.
        let (folding, spot) = (self.map.folding.as_ref(), Spot::Session(key.clone()));
        let unfolds = folding.map(|folding| folding.at(self.now(cx)));
        let rest = subagents_fold(count, showing);
        let hung = |line: usize, folds: bool, body: AnyElement| {
            let (mut way, mut place) = (
                subagent_line(card, line, folds),
                subagent_place(card, line, folds),
            );
            // Unfolding, there is no room for all of them yet: they wait over
            // the last line, and are seen as they get to their place.
            let last = if rest && !folds { HANG_GAP + MORE } else { 0. };
            let room = card.height + item.hangs - last;
            let under = (place.top + place.height - room).max(0.);
            let under = unfolds.map_or(0., |_| under);
            way.top -= under;
            place.top -= under;
            let new = folding.is_some_and(|folding| folding.new_line(&spot, line, folds));
            let new = unfolds.filter(|_| new);
            let new = new.map(|part| part * (1. - under / SUBAGENT).max(0.));
            let way = placed(elbow(HANG_TURN), way);
            let way = way.debug_selector(move || format!("command-center-line-agent-{ix}-{line}"));
            let way = way.when_some(new, |way, part| way.opacity(part));
            let body = placed(div(), place).child(body);
            let body = body.when_some(new, |body, part| body.opacity(part));
            [way.into_any_element(), body.into_any_element()]
        };
        let on_line = |line: usize, edge: Hsla, row: Stateful<Div>| {
            let here = on.line == Some(line);
            row.when(here, |row| row.aria_active_descendant())
                .size_full()
                .min_w_0()
                .overflow_hidden()
                .rounded_md()
                .border_1()
                .border_color(if here && on.seen { ui::petal() } else { edge })
                .px(rems(7. / 16.))
                .text_xs()
                .line_height(rems(1.))
                .cursor_pointer()
        };
        let mut rows: Vec<AnyElement> = Vec::new();
        let hidden = count - shown.len();
        for (line, subagent) in shown.into_iter().enumerate() {
            let words = subagent_words(&subagent, cx);
            let selected = chosen.as_ref().is_some_and(|to| to.id == subagent.id);
            let id = format!("command-center-map-agent-{key:?}-{}", subagent.id);
            let of = key.clone();
            let name = div()
                .truncate()
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(ui::fg())
                .child(words.name);
            let task = words
                .task
                .map(|task| div().truncate().text_color(ui::muted()).child(task));
            let edge = if selected { ui::petal() } else { ui::border() };
            let body = on_line(line, edge, h_flex().id(SharedString::from(id)))
                .debug_selector(move || format!("command-center-agent-{ix}-{line}"))
                .role(Role::TreeItem)
                .aria_level(3)
                .aria_label(words.heard)
                .aria_selected(selected)
                .bg(if selected {
                    ui::raised()
                } else {
                    ui::surface()
                })
                .hover(|row| row.bg(ui::surface_hover()))
                .gap(rems(7. / 16.))
                .child(robot(24., words.color))
                .child(v_flex().flex_1().min_w_0().child(name).children(task))
                .child(div().flex_none().text_color(words.color).child(words.state))
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.choose_agent(&of, line, &subagent, window, cx)
                }))
                .test_support();
            rows.extend(hung(line, false, body.into_any_element()));
        }
        if rest {
            let line = count - hidden;
            let label = match hidden {
                1 if showing == Subagents::Hidden => language::text(cx, "command_center.map.agent"),
                _ if showing == Subagents::Hidden => {
                    language::text(cx, "command_center.map.agents")
                        .replace("{}", &hidden.to_string())
                }
                0 => language::text(cx, "command_center.map.fewer"),
                1 => language::text(cx, "command_center.map.more_one"),
                _ => {
                    language::text(cx, "command_center.map.more").replace("{}", &hidden.to_string())
                }
            };
            let key = key.clone();
            let id = SharedString::from(format!("command-center-agents-more-{key:?}"));
            let body = on_line(line, transparent_black(), h_flex().id(id))
                .debug_selector(move || format!("command-center-agents-more-{ix}"))
                .role(Role::Button)
                .aria_label(label.clone())
                .aria_expanded(showing == Subagents::All)
                .text_color(ui::muted())
                .hover(|more| more.text_color(ui::fg()))
                .child(div().truncate().child(label))
                .on_click(cx.listener(move |this, _, _, cx| {
                    if this.pressed() {
                        this.toggle_subagents(&key, cx);
                    }
                }))
                .test_support();
            rows.extend(hung(line, true, body.into_any_element()));
        }
        let session = self
            .render_choice("command-center-card", entry, heard, on, cx)
            .flex()
            .flex_col()
            .rounded_lg()
            .child(head)
            .children(tasks)
            .children(says)
            .test_support();
        div()
            .child(placed(div(), card).child(session))
            .children(rows)
            .into_any_element()
    }

    /// Choose the session of a card, or leave it when it was, by a click or a
    /// key: once for each.
    fn choose_card(&mut self, key: &SessionKey, window: &mut Window, cx: &mut Context<Self>) {
        if self.pressed() {
            self.map.cursor = Some((Spot::Session(key.clone()), None));
            let to = Recipient {
                talk: self.talk(key, cx),
                subagent: None,
            };
            self.choose_or_leave(to, window, cx);
            // It is where the user pressed.
            self.map.reveal = None;
        }
    }

    /// The same with the subagent on that `line` under a card.
    fn choose_agent(
        &mut self,
        key: &SessionKey,
        line: usize,
        subagent: &SessionSubagent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.pressed() {
            self.map.cursor = Some((Spot::Session(key.clone()), Some(line)));
            self.map.on_agent = Some(subagent.id.clone());
            let to = Recipient {
                talk: self.talk(key, cx),
                subagent: Some(subagent.clone()),
            };
            self.choose_or_leave(to, window, cx);
            self.map.reveal = None;
        }
    }

    fn toggle_fold(&mut self, machine: &Option<String>, cx: &mut Context<Self>) {
        if self.pressed() {
            let line = Spot::Folded(machine.clone());
            self.folds(line.clone(), !self.map.folds.expanded(machine), cx);
            self.map.folds.toggle(machine);
            self.map.cursor = Some((line, None));
            cx.notify();
        }
    }

    fn toggle_subagents(&mut self, key: &SessionKey, cx: &mut Context<Self>) {
        let unfolds = self.map.folds.subagents(key) != Subagents::All;
        self.folds(Spot::Session(key.clone()), unfolds, cx);
        self.map.folds.toggle_subagents(key);
        cx.notify();
    }

    /// Hide the subagents of a session, in the map and in its panel, or show
    /// them again.
    pub(super) fn hide_subagents(&mut self, key: &SessionKey, cx: &mut Context<Self>) {
        let hidden = self.map.folds.subagents(key) == Subagents::Hidden;
        self.folds(Spot::Session(key.clone()), hidden, cx);
        self.map.folds.hide_subagents(key);
        cx.notify();
    }

    /// Up and down go to the nearest card, pill or line of the next row, and
    /// through the subagents of a card; right and left, to the one beside it,
    /// on to the next row at the end of one. Enter and Space choose a session
    /// or a subagent, or unfold a line, which right and left do too. Minus
    /// hides the subagents of a card, or shows them again.
    fn on_map_key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        if event.keystroke.modifiers.modified() {
            return;
        }
        let chosen = self.target().map(|talk| talk.key);
        let Some((at, line)) = self.map.at_cursor(chosen.as_ref()) else {
            return;
        };
        let drawn = &self.map.drawn[at];
        let (spot, stops) = (drawn.spot.clone(), drawn.stops.clone());
        let folds = line.is_some_and(|line| drawn.folds_at(line));
        let mut rows = self.map.drawn.iter().filter(|row| acts(&row.spot));
        let places: Vec<Place> = rows.clone().map(|row| row.rests.0).collect();
        let row = |ix: usize| rows.clone().nth(ix);
        let Some(here) = rows.clone().position(|row| row.spot == spot) else {
            return;
        };
        let on = |row: &Drawn| (row.spot.clone(), None);
        let inside = |line: usize| Some((spot.clone(), Some(line)));
        let key = event.keystroke.key.as_str();
        let to = match key {
            "down" => match line.map_or(stops.start, |line| line + 1) {
                next if stops.contains(&next) => inside(next),
                _ => next_row(&places, here, true).and_then(row).map(on),
            },
            "up" => match line {
                Some(line) if line > stops.start => inside(line - 1),
                Some(_) => Some((spot.clone(), None)),
                // Into the last line of the one over it.
                None => next_row(&places, here, false).and_then(row).map(|row| {
                    let last = row.stops.clone().last();
                    (row.spot.clone(), last)
                }),
            },
            "home" => rows.next().map(on),
            "end" => rows.next_back().map(on),
            "right" | "left" if matches!(spot, Spot::Session(_)) => match key {
                "right" => row(here + 1).map(on),
                _ => here.checked_sub(1).and_then(row).map(on),
            },
            "-" => {
                if let Spot::Session(session) = &spot
                    && !stops.is_empty()
                    && !self.searches(cx)
                    && self.pressed()
                {
                    self.hide_subagents(session, cx);
                    self.map.cursor = Some((spot.clone(), None));
                    self.map.reveal = self.map.cursor.clone();
                }
                None
            }
            "enter" | "space" | "right" | "left" => {
                match &spot {
                    // The last line shows the rest of them, or folds them.
                    Spot::Session(session) if folds => {
                        // Held, the key does nothing to what comes next.
                        if self.pressed() {
                            self.toggle_subagents(session, cx);
                            self.map.cursor = Some((spot.clone(), None));
                            self.map.reveal = self.map.cursor.clone();
                        }
                    }
                    Spot::Session(session) => {
                        let showing = self.showing(&self.map.folds, session, cx);
                        let agents = || self.subagents_on(session, showing, cx).into_iter();
                        match line.and_then(|line| Some((line, agents().nth(line)?))) {
                            Some((line, agent)) => {
                                self.choose_agent(session, line, &agent, window, cx)
                            }
                            None => self.choose_card(session, window, cx),
                        }
                    }
                    Spot::Folded(machine) => {
                        let goes = matches!(key, "enter" | "space");
                        if goes || self.map.folds.expanded(machine) != (key == "right") {
                            self.toggle_fold(machine, cx);
                        }
                    }
                    Spot::Machine(_) => {}
                }
                None
            }
            _ => return,
        };
        if to.is_some() {
            self.map.cursor = to.clone();
            self.map.on_agent = None;
            self.map.reveal = to;
        }
        cx.stop_propagation();
        cx.notify();
    }

    /// The line of what a machine folds: up to `dots` dots, one for each, how
    /// many are in each state, and what a click does.
    fn render_fold(
        &self,
        machine: &Option<String>,
        counts: &BTreeMap<SessionState, usize>,
        expanded: bool,
        dots: usize,
        on: Cursor,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let go = match expanded {
            true => language::text(cx, "command_center.map.fold"),
            false => language::text(cx, "command_center.map.show"),
        };
        let words = counts
            .iter()
            .map(|(state, count)| count_words(*count, *state, machine.is_some(), cx).0);
        let words = words.collect::<Vec<_>>().join(", ");
        let dots = counts
            .iter()
            .flat_map(|(state, count)| std::iter::repeat_n(*state, *count))
            .take(dots)
            .map(|state| state_dot(state, cx))
            .collect::<Vec<_>>();
        let id = SharedString::from(format!("command-center-fold-{machine:?}"));
        let name = self.machine_name(machine).unwrap_or("here".into());
        let machine = machine.clone();
        h_flex()
            .id(id)
            .debug_selector(move || format!("command-center-fold-{name}"))
            .role(Role::TreeItem)
            .aria_level(2)
            .aria_label(format!("{go} {words}"))
            .aria_expanded(expanded)
            .when(on.here, |fold| fold.aria_active_descendant())
            .h_full()
            .max_w_full()
            .w(auto())
            .px(rems(4. / 16.))
            .gap(rems(10. / 16.))
            .overflow_hidden()
            .rounded_md()
            .border_1()
            .border_color(if on.seen {
                ui::petal()
            } else {
                transparent_black()
            })
            .text_xs()
            .text_color(ui::muted())
            .cursor_pointer()
            .hover(|fold| fold.bg(ui::surface_hover()))
            .child(h_flex().flex_none().gap(rems(3.5 / 16.)).children(dots))
            .child(div().min_w_0().truncate().child(words))
            .child(div().flex_none().underline().text_color(ui::fg()).child(go))
            .on_click(cx.listener(move |this, _, _, cx| this.toggle_fold(&machine, cx)))
            .test_support()
            .into_any_element()
    }
}

/// The head of a box: its machine (none is this computer), its system and how
/// many sessions it has.
fn render_machine(ix: usize, site: Option<&Site>, sessions: usize, cx: &App) -> impl IntoElement {
    let (name, os) = match site {
        Some(site) => (site.name.clone(), site.os.as_deref()),
        None => {
            let here = language::text(cx, "command_center.map.this_computer");
            (here, Some(std::env::consts::OS))
        }
    };
    let mut about = sessions_text(sessions, cx);
    if let Some(os) = os.and_then(system) {
        about = format!("{os}, {about}");
    }
    let away = site.is_some_and(|site| remote::out_of_reach(&site.id, cx));
    let away = away.then(|| language::text(cx, "phone.ui.not_reachable"));
    let heard = match &away {
        Some(away) => format!("{name}, {about}, {away}"),
        None => format!("{name}, {about}"),
    };
    h_flex()
        .id(("command-center-machine", ix))
        .role(Role::TreeItem)
        .aria_level(1)
        .aria_label(heard)
        .size_full()
        .gap(rems(10. / 16.))
        .child(
            div()
                .min_w_0()
                .truncate()
                .text_base()
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(ui::fg())
                .child(name),
        )
        .child(
            div()
                .flex_none()
                .text_xs()
                .text_color(ui::muted())
                .child(about),
        )
        .children(away.map(|away| {
            div()
                .flex_none()
                .text_xs()
                .text_color(ui::warning())
                .child(away)
        }))
}
