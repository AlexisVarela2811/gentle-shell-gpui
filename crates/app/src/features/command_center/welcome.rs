//! The welcome: what the screen is with nothing open anywhere. A question,
//! the box, where it works and with what, and three ideas, over the rose that
//! greets (`shared::rose`).
//!
//! The box is born in the heart of the rose: a line that widens and opens,
//! then what is in it, then the rest. It is only drawn: all of it is there,
//! with the keyboard in the box, from the first frame, and a key, a click or
//! something written shows it whole at once. With the first message the box
//! goes up to its place over the map.

use gpui_kit::prelude::FluentBuilder;
use std::time::Duration;

use gentle_core::rose::OPENS;
use gpui_kit::component::v_flex;
use gpui_kit::*;

use super::view::{GAP, at_100, choice, heading, quiet};
use super::{CommandCenter, CommandCenterEvent, Part};
use crate::features::session::message::{Attached, Message};
use crate::shared::{language, rose, ui};

/// The times of the greeting, in milliseconds since the rose began to open.
/// The box of before the welcome goes first.
const LEAVES: u64 = 300;
/// The line is born, is as wide as the box, and is the box.
const LINE: u64 = 1200;
const WIDENS: u64 = 450;
const UNFOLDS: u64 = 550;
/// What is in the box, the question and the ideas: from when, and how long.
const INSIDE: (u64, u64) = (1950, 450);
const QUESTION: (u64, u64) = (1900, 600);
const IDEAS: (u64, u64) = (2150, 600);
/// How far they rise, px at 100 %.
const RISES: f32 = 12.;
/// How long the box takes to go to another place.
const MOVES: u64 = 420;

/// As wide as the box gets, px at 100 %.
const WIDE: f32 = 672.;
/// The question's line and the room under it, px at 100 %.
const ASKS: f32 = 33.;
const UNDER: f32 = 16.;
/// The room for what is written, px at 100 %.
const WRITES: f32 = 72.;

const IDEA: [&str; 3] = [
    "command_center.welcome.explain",
    "command_center.welcome.review",
    "command_center.welcome.test",
];

/// The welcome shows, or is about to.
pub(super) struct Welcome {
    arrives: Arrives,
    /// The box of before it was on screen, and goes first.
    leaves: bool,
    /// Draws again when the line is to be born.
    waits: Option<Task<()>>,
}

#[derive(Clone, Copy, PartialEq)]
enum Arrives {
    /// The box is born as the rose opens.
    Born,
    /// It is in use: it is whole, and the rest comes around it.
    Around,
    /// All of it is there.
    Whole,
}

/// Where the box is in the screen, px at 100 %.
#[derive(Clone, Copy)]
pub(super) struct Placed {
    top: f32,
    width: f32,
}

/// The box goes to another place.
pub(super) struct Move {
    from: Placed,
    began: u64,
}

/// How far `t` got of what begins at `from` and takes `long`, 0 to 1.
fn part(t: u64, (from, long): (u64, u64)) -> f32 {
    (t.saturating_sub(from) as f32 / long as f32).min(1.)
}

fn between(from: f32, to: f32, went: f32) -> f32 {
    from + (to - from) * went
}

/// `it` came this far: it rises and gains strength.
fn arriving<E: Styled>(it: E, went: f32) -> E {
    if went >= 1. {
        return it;
    }
    let under = rems(RISES * (1. - went) / 16.);
    it.relative().top(under).opacity(went)
}

impl CommandCenter {
    /// Follows whether the workspace `welcomes`, with `nothing_open` anywhere,
    /// and whether a screen `covers` the window: the rose greets as the
    /// welcome comes in sight, once until something is open again, and closes
    /// as it ends. Whether it begins now.
    pub fn follow_welcomes(
        &mut self,
        welcomes: bool,
        nothing_open: bool,
        covers: bool,
        cx: &mut Context<Self>,
    ) -> bool {
        self.greeted &= nothing_open;
        if welcomes && self.chosen.is_some() && !self.written(cx) {
            // It closed, and nothing was written for it.
            self.set_chosen(None, cx);
        }
        if !welcomes || self.chosen.is_some() {
            rose::close(cx);
            if self.welcome.take().is_some() {
                self.moves_from_here(cx);
                self.page.set_offset(Point::default());
            }
            return false;
        }
        if self.welcome.is_some() || covers {
            return false;
        }
        match std::mem::replace(&mut self.greeted, true) {
            true => rose::at_rest(cx),
            false => rose::greet(cx),
        }
        let used = std::mem::take(&mut self.used) || self.written(cx) || !self.returned.is_empty();
        let arrives = match (self.greeting(cx) >= OPENS, used) {
            (true, _) => Arrives::Whole,
            (false, true) => Arrives::Around,
            (false, false) => Arrives::Born,
        };
        self.welcome = Some(Welcome {
            arrives,
            leaves: self.bare_drawn,
            waits: None,
        });
        if arrives != Arrives::Born {
            self.moves_from_here(cx);
        }
        true
    }

    /// How long the rose has been opening: all of it with nothing to move.
    fn greeting(&self, cx: &App) -> Duration {
        match rose::still(cx) {
            true => OPENS,
            false => rose::opened_for(cx).unwrap_or(OPENS),
        }
    }

    fn greeting_ms(&self, cx: &App) -> u64 {
        self.greeting(cx).as_millis() as u64
    }

    /// Whether the welcome is what is drawn: not while the box of before goes.
    pub fn draws_welcome(&self, cx: &App) -> bool {
        self.bare() && self.welcome.is_some() && self.leaving(cx).is_none()
    }

    /// How strong the box of before the welcome still is, while it goes.
    pub(super) fn leaving(&self, cx: &App) -> Option<f32> {
        let welcome = self.welcome.as_ref()?;
        let went = part(self.greeting_ms(cx), (0, LEAVES));
        (welcome.leaves && welcome.arrives == Arrives::Born && went < 1.).then_some(1. - went)
    }

    /// How far what comes with the rose, at these times, got.
    fn arrived_part(&self, times: (u64, u64), cx: &App) -> f32 {
        let t = self.greeting_ms(cx);
        ease_out_quint()(match self.welcome.as_ref().map(|it| it.arrives) {
            Some(Arrives::Born) => part(t, times),
            Some(Arrives::Around) => part(t, (0, times.1)),
            _ => 1.,
        })
    }

    /// The user is here: the box is whole from now on. Whether what they
    /// pressed couldn't be seen yet.
    pub(super) fn shows_whole(&mut self, cx: &mut Context<Self>) -> bool {
        if self.welcome.is_none() {
            self.used |= self.bare();
            return false;
        }
        let leaving = self.leaving(cx).is_some();
        let t = self.greeting_ms(cx);
        let Some(welcome) = self.welcome.as_mut() else {
            return false;
        };
        if welcome.arrives != Arrives::Born {
            return false;
        }
        cx.notify();
        if leaving {
            // It never went: it goes to its place, and the rest comes.
            welcome.arrives = Arrives::Around;
            self.moves_from_here(cx);
            return false;
        }
        welcome.arrives = Arrives::Whole;
        t < IDEAS.0
    }

    /// The box goes to its next place from where it was last drawn.
    fn moves_from_here(&mut self, cx: &App) {
        let from = self.boxed.get().filter(|_| !rose::still(cx));
        self.moving = from.map(|from| Move {
            from,
            began: self.now(cx),
        });
    }

    /// Asks for the next frame while something of the welcome moves, and
    /// forgets it once it is over.
    pub(super) fn follow_welcome(&mut self, window: &Window, cx: &mut Context<Self>) {
        let bare = self.bare();
        self.used &= bare;
        let (now, still) = (self.now(cx), rose::still(cx));
        // The box alone of today isn't a place it goes to.
        let nowhere = bare && self.welcome.is_none();
        self.moving
            .take_if(|it| still || nowhere || part(now, (it.began, MOVES)) >= 1.);
        let mut moves = self.moving.is_some();
        if moves {
            // The map isn't held where it was: all of it goes up.
            self.map_at.set(None);
        }
        let t = self.greeting_ms(cx);
        let view = cx.entity().downgrade();
        if let Some(welcome) = &mut self.welcome {
            let ends = match welcome.arrives {
                Arrives::Born => IDEAS.0 + IDEAS.1,
                Arrives::Around => IDEAS.1,
                Arrives::Whole => 0,
            };
            if t >= ends {
                welcome.arrives = Arrives::Whole;
            }
            let first = if welcome.leaves { LEAVES } else { 0 };
            if welcome.arrives == Arrives::Born && (first..LINE).contains(&t) {
                // Only the rose moves, which draws itself.
                welcome.waits.get_or_insert_with(|| {
                    cx.spawn(async move |_, cx| {
                        let left = Duration::from_millis(LINE - t);
                        cx.background_executor().timer(left).await;
                        let _ = view.update(cx, |_, cx| cx.notify());
                    })
                });
            } else {
                welcome.waits = None;
                moves |= welcome.arrives != Arrives::Whole;
            }
        }
        if moves {
            window.request_animation_frame();
        }
    }

    /// How much there is left of the box's way to `place`, 1 to 0, and from
    /// where it comes.
    fn way_left(&self, cx: &App) -> Option<(Placed, f32)> {
        let Move { from, began } = self.moving.as_ref()?;
        let went = ease_out_quint()(part(self.now(cx), (*began, MOVES)));
        Some((*from, 1. - went))
    }

    /// How far under its place over the map the screen is, and how wide the
    /// box, px at 100 %, as it goes up from the welcome.
    pub(super) fn going_up(&self, full: f32, cx: &App) -> Option<(f32, f32)> {
        let (from, left) = self.way_left(cx)?;
        Some(((from.top - GAP) * left, between(full, from.width, left)))
    }

    /// Writes down where the box is, for when it goes to another place.
    /// `under` is how far the whole screen is under its place.
    pub(super) fn note_box(&self, under: f32) -> impl IntoElement + use<> {
        let (at, screen) = (self.boxed.clone(), self.screen_top.clone());
        canvas(
            move |bounds, window, _| {
                // Its border is around it.
                let bounds = bounds.dilate(px(1.));
                let from = size(px(0.), bounds.top() - screen.get());
                at.set(Some(Placed {
                    top: at_100(from, window).height + under,
                    width: at_100(bounds.size, window).width,
                }));
            },
            |_, _, _, _| {},
        )
        .absolute()
        .top_0()
        .left_0()
        .size_full()
    }

    /// The box, dressed as it is born: its own ground is painted under what
    /// is in it, which comes after.
    pub(super) fn born(&self, card: Div, cx: &App) -> Div {
        let card = card.bg(ui::popover_bg());
        let unfolded = LINE + WIDENS + UNFOLDS;
        let t = self.greeting_ms(cx);
        let born = self.welcome.as_ref().map(|it| it.arrives) == Some(Arrives::Born);
        if !born || t >= unfolded {
            return card;
        }
        let wide = ease_in_out(part(t, (LINE, WIDENS)));
        let open = ease_out_quint()(part(t, (LINE + WIDENS, UNFOLDS)));
        let (ground, line) = (ui::popover_bg(), ui::petal());
        let unfolds = canvas(
            |_, _, _| {},
            move |bounds, _, window, _| {
                if wide <= 0. {
                    return;
                }
                let whole = bounds.dilate(px(1.));
                let part = size(
                    whole.size.width * wide,
                    px(2.) + (whole.size.height - px(2.)) * open,
                );
                let at = Bounds::centered_at(whole.center(), part);
                let round = rems(12. / 16.).to_pixels(window.rem_size());
                let round = round.min(part.height / 2.).min(part.width / 2.);
                window.paint_quad(fill(at, ground).corner_radii(round));
                window.paint_quad(fill(at, line.opacity(1. - open)).corner_radii(round));
            },
        );
        card.bg(transparent_black())
            .border_color(transparent_black())
            .child(unfolds.absolute().inset_0())
    }

    /// How far what is in the box came.
    pub(super) fn inside(&self, inside: Div, cx: &App) -> Div {
        // In use, the box is whole.
        match self.welcome.as_ref().map(|it| it.arrives) {
            Some(Arrives::Born) if self.leaving(cx).is_none() => {
                arriving(inside, self.arrived_part(INSIDE, cx))
            }
            _ => inside,
        }
    }

    /// The room of what is written in the welcome, whose every place is a
    /// place to write.
    pub(super) fn room_to_write(&self, field: Div, cx: &mut Context<Self>) -> Div {
        field.min_h(rems(WRITES / 16.)).cursor_text().on_mouse_down(
            MouseButton::Left,
            cx.listener(|this, _, window, cx| {
                if !this.message_focused(window, cx) {
                    this.focus_message(window, cx);
                }
            }),
        )
    }

    /// The question, `card`, what is said of it, and the ideas.
    pub(super) fn render_welcome(
        &mut self,
        card: Div,
        available: Size<f32>,
        cx: &mut Context<Self>,
    ) -> Div {
        // The box's top is the same for any question of one line.
        let over = (available.height * 0.24).clamp(32., 224.) + ASKS + UNDER - GAP;
        let (under, wide) = match self.way_left(cx) {
            Some((from, left)) => (
                (from.top - over - GAP) * left,
                between(WIDE, from.width, left),
            ),
            None => (0., WIDE),
        };
        let question = heading(
            "command-center-question",
            language::text(cx, "command_center.welcome.question"),
        )
        .debug_selector(|| "command-center-question".into())
        .text_size(rems(26. / 16.))
        .line_height(rems(ASKS / 16.))
        .rounded_lg()
        .shadow(rose::veil());
        let told = self.render_outcome(cx);
        v_flex()
            .debug_selector(|| "command-center-talk".into())
            .w_full()
            .min_w_0()
            .max_w(rems(wide / 16.))
            .mx_auto()
            .relative()
            .top(rems(under / 16.))
            .child(
                v_flex()
                    .min_h(rems(over / 16.))
                    .justify_end()
                    // As wide as its words, so its veil is too.
                    .items_start()
                    .pb(rems(UNDER / 16.))
                    .child(arriving(question, self.arrived_part(QUESTION, cx))),
            )
            .child(card)
            .children(told.map(|told| ground().mt_3().p_3().gap_2().child(told)))
            .child(arriving(
                self.render_ideas(cx),
                self.arrived_part(IDEAS, cx),
            ))
    }

    /// Why something wasn't sent, what came back and what the voice asks.
    fn render_outcome(&self, cx: &mut Context<Self>) -> Option<Div> {
        let install = self.render_install(cx);
        let note = self.note.as_ref().map(|note| self.render_note(note, cx));
        let returned = self.render_returned(cx);
        let local = !self.new_in().is_some_and(|site| self.is_machine(site));
        let guide = local && self.connected == Some(false);
        let choose = local && self.connected == Some(true) && self.model.is_none();
        let told = guide || choose || install.is_some() || note.is_some() || !returned.is_empty();
        told.then(|| {
            let action = |id: &'static str, key, event: fn() -> CommandCenterEvent| {
                let label = language::text(cx, key);
                choice(id, label.clone())
                    .debug_selector(move || id.into())
                    .text_sm()
                    .child(div().min_w_0().child(label))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if this.pressed() {
                            cx.emit(event());
                        }
                    }))
                    .test_support()
            };
            v_flex()
                .min_w_0()
                .gap_2()
                .children(install)
                .children(note)
                .children(returned)
                .when(guide, |panel| {
                    panel.child(action(
                        "command-center-providers",
                        "command_center.welcome.providers",
                        || CommandCenterEvent::Providers,
                    ))
                })
                .when(choose, |panel| {
                    panel.child(action(
                        "command-center-choose-model",
                        "command_center.welcome.choose",
                        || CommandCenterEvent::ChooseModel,
                    ))
                })
        })
    }

    fn render_ideas(&self, cx: &mut Context<Self>) -> Div {
        let ideas = IDEA.into_iter().enumerate().map(|(ix, idea)| {
            let idea = language::text(cx, idea);
            choice(("command-center-idea", ix), idea.clone())
                .debug_selector(move || format!("command-center-idea-{ix}"))
                .text_sm()
                .child(div().min_w_0().child(idea.clone()))
                .on_click(cx.listener(move |this, _, window, cx| {
                    if this.pressed() {
                        this.take_idea(&idea, window, cx);
                    }
                }))
                .test_support()
        });
        let ideas: Vec<_> = ideas.collect();
        let or = language::text(cx, "command_center.welcome.ideas");
        let card = ground()
            .debug_selector(|| "command-center-ideas".into())
            .mt_3()
            .p_2()
            .child(quiet("command-center-ideas-title", or).px_3().py_1())
            .children(ideas);
        self.part(Part::Ideas, card, cx)
    }

    /// `idea` is what is written, in the place of another one or after what
    /// the user wrote. Nothing is sent.
    fn take_idea(&mut self, idea: &str, window: &mut Window, cx: &mut Context<Self>) {
        let mut written = self.message.read(cx).value().to_string();
        if IDEA.iter().any(|it| language::text(cx, it) == written) {
            written.clear();
        }
        let there = std::mem::take(&mut self.attached);
        let idea = Message::new(idea.to_owned(), Attached::default());
        self.fill(idea.after(&written, there), window, cx);
        self.focus_message(window, cx);
    }

    /// The id of the workspace or machine a new session goes to.
    pub fn new_session_in(&self) -> Option<&str> {
        self.new_in().map(|site| site.id.as_str())
    }

    pub fn set_connected(&mut self, connected: Option<bool>, cx: &mut Context<Self>) {
        if self.connected != connected {
            self.connected = connected;
            cx.notify();
        }
    }

    /// The default model a new session starts on, once it was read.
    pub fn set_model(&mut self, model: Option<String>, cx: &mut Context<Self>) {
        if self.model != model {
            self.model = model;
            cx.notify();
        }
    }

    /// With what it works, which opens Profiles. Another machine has its own.
    pub(super) fn render_model(&self, cx: &mut Context<Self>) -> Option<impl IntoElement + use<>> {
        let model = self.model.as_ref()?;
        if self.new_in().is_some_and(|site| self.is_machine(site)) {
            return None;
        }
        let with = language::text(cx, "command_center.welcome.with").replace("{}", model);
        Some(
            super::view::button("command-center-model", with)
                .ghost()
                .text_color(ui::fg())
                .max_w_full()
                .min_w_0()
                .overflow_hidden()
                .dropdown_caret(true)
                .on_click(cx.listener(|this, _, _, cx| {
                    if this.pressed() {
                        cx.emit(CommandCenterEvent::Profiles);
                    }
                })),
        )
    }
}

/// A card that covers the rose.
fn ground() -> Div {
    ui::card().min_w_0().bg(ui::popover_bg())
}
