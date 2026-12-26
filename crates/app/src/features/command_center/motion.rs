//! What moves when the user goes somewhere (S29): what the panel says comes in
//! and goes, the next one and the one before from their side; and the map goes
//! from where it was when something of it folds, comes or leaves.
//!
//! It is only drawn. What is chosen, read and answered changes at once, and
//! the panel's options and buttons are in their place from the first frame.
//! Something else to do starts from where all of it is. A frame is asked for
//! only while something moves, and with reduced motion nothing does.

use gentle_core::command_center::{Before, Layout, Spot};
use gpui_kit::*;

use super::map::Map;
use super::{CommandCenter, Recipient};
use crate::features::workspace::SessionKey;

/// How long each part of the panel takes to come in, after the one over it, in
/// milliseconds, and all of them.
const ENTERS: u64 = 260;
const FIRST: u64 = 40;
const EACH: u64 = 20;
const PARTS: usize = 5;
const TURNS: u64 = FIRST + PARTS as u64 * EACH + ENTERS;
/// How far they come from: up or down, and from a side; px at 100 %.
const RISES: f32 = 14.;
const FALLS: f32 = -10.;
const ASIDE: f32 = 22.;
/// The options and the buttons are never less seen than this.
const SEEN: f32 = 0.4;
/// How long unfolding takes, and folding, in milliseconds.
const UNFOLDS: u64 = 340;
const FOLDS: u64 = 220;

/// The user went from one panel to another.
pub(super) struct Turn {
    began: u64,
    way: Way,
}

#[derive(Clone, Copy, PartialEq)]
enum Way {
    Opens,
    Closes,
    /// To the next one, or to one before.
    Aside {
        back: bool,
    },
}

/// Something of the map folded or unfolded, came or left.
pub(super) struct Folding {
    before: Before<SessionKey>,
    /// How many subagents each session had under it, and whether a line that
    /// folds the rest.
    under: Vec<(Spot<SessionKey>, usize, bool)>,
    /// It was pressed, and the map wasn't drawn since.
    pressed: bool,
    began: u64,
    long: u64,
}

/// The user unfolded the list of subagents, or folded it: from how much of the
/// rest of it was seen.
pub(super) struct Unfolding {
    from: f32,
    began: u64,
    opens: bool,
}

impl Unfolding {
    fn long(&self) -> u64 {
        if self.opens { UNFOLDS } else { FOLDS }
    }

    fn at(&self, now: u64) -> f32 {
        let to = if self.opens { 1. } else { 0. };
        self.from + (to - self.from) * ease_out_quint()(part(now, self.began, self.long()))
    }
}

/// How far it got at `now` of what takes `long` since `began`, 0 to 1.
fn part(now: u64, began: u64, long: u64) -> f32 {
    (now.saturating_sub(began) as f32 / long as f32).min(1.)
}

impl Folding {
    pub(super) fn had(&self, spot: &Spot<SessionKey>) -> bool {
        self.before.had(spot)
    }

    /// Whether that `line` under a card that was there wasn't; `folds` when it
    /// is the one of the rest.
    pub(super) fn new_line(&self, spot: &Spot<SessionKey>, line: usize, folds: bool) -> bool {
        let had = self.under.iter().find(|(was, ..)| was == spot);
        had.is_some_and(|(_, agents, rest)| if folds { !rest } else { line >= *agents })
    }

    pub(super) fn at(&self, now: u64) -> f32 {
        ease_out_quint()(part(now, self.began, self.long))
    }

    pub(super) fn place(&self, map: &mut Layout<SessionKey>, now: u64) {
        self.before.on_the_way(map, self.at(now));
    }
}

impl CommandCenter {
    /// Asks for the next frame while something moves, and forgets it once it
    /// is over.
    pub(super) fn follow_motion(&mut self, window: &Window, cx: &App) {
        let (now, calm) = (self.now(cx), cx.reduce_motion());
        let over = |began, long| calm || part(now, began, long) >= 1.;
        self.turn.take_if(|turn| over(turn.began, TURNS));
        let folding = &mut self.map.folding;
        folding.take_if(|folding| over(folding.began, folding.long));
        let unfolding = &mut self.unfolding;
        unfolding.take_if(|unfolding| over(unfolding.began, unfolding.long()));
        if self.turn.is_some() || self.map.folding.is_some() || self.unfolding.is_some() {
            window.request_animation_frame();
        }
    }

    /// The user went from `was` to who is chosen now.
    pub(super) fn turn(&mut self, was: Option<Recipient>, cx: &App) {
        let now = self.recipient();
        if was.as_ref().map(Recipient::id) == now.as_ref().map(Recipient::id) {
            return;
        }
        // Back to where the only column was, unless it was left by the map.
        match (&was, &now) {
            (None, Some(_)) => self.back = Some(self.page.offset()),
            (Some(_), None) => {
                if let Some(back) = self.back.take() {
                    self.page.set_offset(back);
                    self.map_at.set(None);
                }
            }
            _ => {}
        }
        if cx.reduce_motion() || self.size.get().width <= 0. {
            self.turn = None;
            return;
        }
        let number = |to: &Option<Recipient>| self.for_you.number(&to.as_ref()?.talk.key);
        let way = match (&was, &now) {
            (_, None) => Way::Closes,
            (None, _) => Way::Opens,
            _ => Way::Aside {
                back: number(&now)
                    .zip(number(&was))
                    .is_some_and(|(to, from)| to < from),
            },
        };
        self.turn = Some(Turn {
            began: self.now(cx),
            way,
        });
    }

    /// The `n`th part of the panel, words alone, coming in.
    pub(super) fn enters<E: Styled>(&self, n: usize, words: E, cx: &App) -> E {
        let Some(turn) = &self.turn else {
            return words;
        };
        let after = turn.began + FIRST + n.min(PARTS) as u64 * EACH;
        let went = ease_out_quint()(part(self.now(cx), after, ENTERS));
        let (x, y) = match turn.way {
            Way::Opens => (0., RISES),
            Way::Closes => (0., FALLS),
            Way::Aside { back: false } => (ASIDE, 0.),
            Way::Aside { back: true } => (-ASIDE, 0.),
        };
        let far = |far: f32| rems(far * (1. - went) / 16.);
        words.relative().left(far(x)).top(far(y)).opacity(went)
    }

    /// A part of the panel that is pressed, or holds what is: it comes in
    /// where it stays.
    pub(super) fn settles<E: Styled>(&self, held: E, cx: &App) -> E {
        let Some(turn) = &self.turn else {
            return held;
        };
        let went = part(self.now(cx), turn.began, ENTERS);
        held.opacity(SEEN + (1. - SEEN) * went)
    }

    /// The list of subagents unfolds, or folds, from where it is.
    pub(super) fn toggle_list(&mut self, cx: &App) {
        let from = self.rest_seen(cx);
        self.all_subagents = !self.all_subagents;
        self.unfolding = Some(Unfolding {
            from,
            began: self.now(cx),
            opens: self.all_subagents,
        });
    }

    /// How much of the list of subagents past the first ones is seen, from 0
    /// to 1.
    pub(super) fn rest_seen(&self, cx: &App) -> f32 {
        match &self.unfolding {
            Some(unfolding) if !cx.reduce_motion() => unfolding.at(self.now(cx)),
            _ if self.all_subagents => 1.,
            _ => 0.,
        }
    }

    /// `pressed` is about to unfold, or to fold: the map goes from where it
    /// is now.
    pub(super) fn folds(&mut self, pressed: Spot<SessionKey>, unfolds: bool, cx: &App) {
        let long = if unfolds { UNFOLDS } else { FOLDS };
        let now = self.now(cx);
        if !cx.reduce_motion() {
            self.map.goes_from_here(Some(pressed), long, now);
        }
    }
}

impl Map {
    /// Something of the map changed since it was last drawn: it goes from
    /// there, unless it is what the user just pressed.
    pub(super) fn changed(&mut self, now: u64) {
        let pressed = self.folding.as_mut();
        if !pressed.is_some_and(|folding| std::mem::take(&mut folding.pressed)) {
            self.goes_from_here(None, UNFOLDS, now);
        }
    }

    fn goes_from_here(&mut self, pressed: Option<Spot<SessionKey>>, long: u64, now: u64) {
        self.folding = Some(Folding {
            pressed: pressed.is_some(),
            before: self.before(pressed),
            under: self.under(),
            began: now,
            long,
        });
    }
}
